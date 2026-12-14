//! The ops queue: local changes waiting to be applied on the server.
//!
//! Ops of one account run strictly in order, one at a time: `ops_claim_next` hands out the
//! oldest pending op only when none is running. Scheduled `send` ops are the exception; they
//! do not block the queue while they wait for their time. Message ops carry local message ids
//! and are resolved to (folder, UID) at drain time with `message_locations`, so an op still
//! works after an earlier move changed the UID.

use std::collections::{HashMap, HashSet};

use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};

use crate::actions::{self, MessageChange};
use crate::drafts;
use crate::error::{Error, OrNotFound, Result};
use crate::store::Store;
use crate::types::{FolderRole, Id, Origin, UnixMs};

/// Retries after a transient failure before the op fails for good.
pub const MAX_ATTEMPTS: i64 = 5;
const BACKOFF_BASE_MS: i64 = 5_000;
const BACKOFF_MAX_MS: i64 = 10 * 60_000;
const MAX_ERROR_CHARS: usize = 512;

fn bounded_error(error: &str) -> String {
    error
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(MAX_ERROR_CHARS)
        .collect()
}

/// Field bits. Ops protect the first five on their target messages; undo also uses the rest.
pub(crate) mod mask {
    pub const SEEN: i64 = 1;
    pub const STARRED: i64 = 2;
    pub const ANSWERED: i64 = 4;
    pub const DRAFT: i64 = 8;
    pub const LOCATION: i64 = 16;
    pub const IMPORTANT: i64 = 32;
    pub const CATEGORY: i64 = 64;
    pub const ALL: i64 = SEEN | STARRED | ANSWERED | DRAFT | LOCATION | IMPORTANT | CATEGORY;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OpKind {
    SetFlags,
    Move,
    Delete,
    AppendDraft,
    DeleteDraft,
    Send,
}
text_enum!(OpKind {
    SetFlags => "setFlags",
    Move => "move",
    Delete => "delete",
    AppendDraft => "appendDraft",
    DeleteDraft => "deleteDraft",
    Send => "send",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OpStatus {
    Pending,
    Running,
    Done,
    Failed,
}
text_enum!(OpStatus {
    Pending => "pending",
    Running => "running",
    Done => "done",
    Failed => "failed",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ImapFlag {
    Seen,
    Flagged,
    Answered,
    Draft,
    Deleted,
}

impl ImapFlag {
    /// The system flag as written in IMAP commands.
    pub fn imap_name(self) -> &'static str {
        match self {
            ImapFlag::Seen => "\\Seen",
            ImapFlag::Flagged => "\\Flagged",
            ImapFlag::Answered => "\\Answered",
            ImapFlag::Draft => "\\Draft",
            ImapFlag::Deleted => "\\Deleted",
        }
    }

    pub(crate) fn mask(self) -> i64 {
        match self {
            ImapFlag::Seen => mask::SEEN,
            ImapFlag::Flagged => mask::STARRED,
            ImapFlag::Answered => mask::ANSWERED,
            ImapFlag::Draft => mask::DRAFT,
            ImapFlag::Deleted => 0,
        }
    }
}

/// What an op does. Message ids are local ids; resolve them with `Store::message_locations`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum OpPayload {
    SetFlags {
        message_ids: Vec<Id>,
        add: Vec<ImapFlag>,
        remove: Vec<ImapFlag>,
    },
    /// MOVE (or COPY + delete) to the target folder. Report new UIDs in `OpResult`.
    Move {
        message_ids: Vec<Id>,
        to_folder_id: Id,
    },
    /// Permanent delete (\Deleted + UID EXPUNGE). The local rows are already gone.
    Delete { folder_id: Id, uids: Vec<u32> },
    /// APPEND the current state of the draft (build MIME from `Store::draft_record`).
    AppendDraft { draft_id: Id },
    /// Permanent delete of a server draft copy. The local row is already gone.
    DeleteDraft { folder_id: Id, uid: u32 },
    /// Send the draft via SMTP and file it in Sent. Only `stoke-app` can enqueue this.
    Send { draft_id: Id },
}

impl OpPayload {
    pub fn kind(&self) -> OpKind {
        match self {
            OpPayload::SetFlags { .. } => OpKind::SetFlags,
            OpPayload::Move { .. } => OpKind::Move,
            OpPayload::Delete { .. } => OpKind::Delete,
            OpPayload::AppendDraft { .. } => OpKind::AppendDraft,
            OpPayload::DeleteDraft { .. } => OpKind::DeleteDraft,
            OpPayload::Send { .. } => OpKind::Send,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Op {
    pub id: Id,
    pub account_id: Id,
    pub payload: OpPayload,
    pub origin: Origin,
    pub status: OpStatus,
    pub attempts: i64,
    pub error: Option<String>,
    pub not_before: Option<UnixMs>,
    pub created_at: UnixMs,
    pub updated_at: UnixMs,
}

impl Op {
    pub fn kind(&self) -> OpKind {
        self.payload.kind()
    }
}

/// What the sync engine learned while running an op.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpResult {
    /// `move`: (local message id, new UID in the target folder) from COPYUID. Messages left
    /// out wait with an unknown UID until the target folder is synced.
    pub moved_uids: Vec<(Id, u32)>,
    /// `appendDraft`: UID of the new copy from APPENDUID, when known.
    pub appended_uid: Option<u32>,
}

/// How a failure was handled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FailOutcome {
    /// Back in the queue; it runs again after a backoff.
    WillRetry { attempt: i64, not_before: UnixMs },
    /// Failed for good; the local change was rolled back where nothing newer replaced it.
    RolledBack { messages_restored: usize },
}

/// Local state an op changed, so a permanent failure can put it back.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct Rollback {
    #[serde(default)]
    pub fields: i64,
    #[serde(default)]
    pub changes: Vec<MessageChange>,
}

#[derive(Default)]
pub(crate) struct MoveUndoOps {
    pub canceled: HashSet<Id>,
    pub superseded: HashSet<Id>,
}

const OP_COLS: &str =
    "id, account_id, payload, origin, status, attempts, error, not_before, created_at, updated_at";

fn op_from_row(r: &Row<'_>) -> rusqlite::Result<Op> {
    let payload: String = r.get(2)?;
    let payload = serde_json::from_str(&payload).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(2, rusqlite::types::Type::Text, Box::new(e))
    })?;
    Ok(Op {
        id: r.get(0)?,
        account_id: r.get(1)?,
        payload,
        origin: r.get(3)?,
        status: r.get(4)?,
        attempts: r.get(5)?,
        error: r.get(6)?,
        not_before: r.get(7)?,
        created_at: r.get(8)?,
        updated_at: r.get(9)?,
    })
}

pub(crate) fn op_get(conn: &Connection, id: Id) -> Result<Op> {
    let sql = format!("SELECT {OP_COLS} FROM ops WHERE id = ?1");
    conn.prepare_cached(&sql)?
        .query_row([id], op_from_row)
        .or_not_found("Vorgang", id)
}

pub(crate) struct NewOp<'a> {
    pub account_id: Id,
    pub payload: &'a OpPayload,
    pub origin: Origin,
    pub rollback: &'a Rollback,
    /// (message id, protected fields) for messages whose local state the op must keep.
    pub targets: &'a [(Id, i64)],
    pub not_before: Option<UnixMs>,
}

/// Inserts an op and the protection rows for its target messages.
pub(crate) fn enqueue(conn: &Connection, op: &NewOp<'_>, now: i64) -> Result<Id> {
    conn.prepare_cached(
        "INSERT INTO ops (account_id, kind, payload, origin, rollback, not_before, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)",
    )?
    .execute(params![
        op.account_id,
        op.payload.kind().as_str(),
        serde_json::to_string(op.payload)?,
        op.origin,
        serde_json::to_string(op.rollback)?,
        op.not_before,
        now
    ])?;
    let op_id = conn.last_insert_rowid();
    let mut stmt = conn.prepare_cached(
        "INSERT OR IGNORE INTO op_targets (op_id, message_id, mask) VALUES (?1, ?2, ?3)",
    )?;
    for (message_id, m) in op.targets {
        stmt.execute(params![op_id, message_id, m])?;
    }
    Ok(op_id)
}

/// Shorthand for ops without targets or rollback state.
pub(crate) fn enqueue_plain(
    conn: &Connection,
    account_id: Id,
    payload: &OpPayload,
    origin: Origin,
    not_before: Option<UnixMs>,
    now: i64,
) -> Result<Id> {
    enqueue(
        conn,
        &NewOp {
            account_id,
            payload,
            origin,
            rollback: &Rollback::default(),
            targets: &[],
            not_before,
        },
        now,
    )
}

/// True if an appendDraft op for this draft is waiting (so another one is redundant).
pub(crate) fn has_pending_append(conn: &Connection, draft_id: Id) -> Result<bool> {
    let mut stmt = conn.prepare_cached(
        "SELECT payload FROM ops WHERE kind = 'appendDraft' AND status = 'pending'",
    )?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
    for p in rows {
        if let Ok(OpPayload::AppendDraft { draft_id: d }) = serde_json::from_str(&p?)
            && d == draft_id
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn release_targets(conn: &Connection, op_id: Id) -> Result<()> {
    conn.prepare_cached("DELETE FROM op_targets WHERE op_id = ?1")?
        .execute([op_id])?;
    Ok(())
}

/// Classifies which inverse moves can be canceled and which later moves supersede.
pub(crate) fn cancel_unstarted_moves(
    conn: &Connection,
    inverse: &[MessageChange],
    move_op_ids: &[Id],
) -> Result<MoveUndoOps> {
    let mut candidates = HashMap::new();
    for change in inverse {
        if change.before.folder_id != change.after.folder_id {
            candidates.insert(change.message_id, change);
        }
    }
    if candidates.is_empty() || move_op_ids.is_empty() {
        return Ok(MoveUndoOps::default());
    }

    let mut result = MoveUndoOps::default();
    for &op_id in move_op_ids {
        let record: Option<(String, String, String, i64)> = conn
            .query_row(
                "SELECT payload, rollback, status, attempts FROM ops
                 WHERE id = ?1 AND kind = 'move' AND status IN ('pending', 'running', 'done')",
                [op_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()?;
        let Some((payload, rollback, status, attempts)) = record else {
            continue;
        };
        let payload: OpPayload = serde_json::from_str(&payload)?;
        let rollback: Rollback = serde_json::from_str(&rollback)?;
        let OpPayload::Move {
            message_ids,
            to_folder_id,
        } = payload
        else {
            continue;
        };
        let rollback_by_id: HashMap<Id, &MessageChange> = rollback
            .changes
            .iter()
            .map(|change| (change.message_id, change))
            .collect();
        let mut remove = HashSet::new();
        for id in &message_ids {
            let (Some(requested), Some(applied)) = (candidates.get(id), rollback_by_id.get(id))
            else {
                continue;
            };
            let matches_lineage = to_folder_id == requested.before.folder_id
                && applied.after.folder_id == requested.before.folder_id
                && applied.before.folder_id == requested.after.folder_id;
            if !matches_lineage {
                continue;
            }
            let has_later_move: bool = conn.query_row(
                "SELECT EXISTS (
                    SELECT 1 FROM op_targets t
                    JOIN ops later ON later.id = t.op_id
                    WHERE t.message_id = ?1 AND later.id > ?2
                      AND later.kind = 'move'
                      AND later.status IN ('pending', 'running')
                 )",
                params![id, op_id],
                |row| row.get(0),
            )?;
            if !has_later_move {
                if status == "pending" && attempts == 0 {
                    remove.insert(*id);
                }
            } else {
                result.superseded.insert(*id);
            }
        }
        if remove.is_empty() {
            continue;
        }

        result.canceled.extend(remove.iter().copied());
        let remaining: Vec<Id> = message_ids
            .into_iter()
            .filter(|id| !remove.contains(id))
            .collect();
        if remaining.is_empty() {
            conn.execute("DELETE FROM ops WHERE id = ?1", [op_id])?;
        } else {
            let payload = OpPayload::Move {
                message_ids: remaining.clone(),
                to_folder_id,
            };
            let mut rollback = rollback;
            rollback
                .changes
                .retain(|change| !remove.contains(&change.message_id));
            conn.execute(
                "UPDATE ops SET payload = ?2, rollback = ?3 WHERE id = ?1",
                params![
                    op_id,
                    serde_json::to_string(&payload)?,
                    serde_json::to_string(&rollback)?
                ],
            )?;
            for id in remove {
                conn.execute(
                    "DELETE FROM op_targets WHERE op_id = ?1 AND message_id = ?2",
                    params![op_id, id],
                )?;
            }
        }
    }
    Ok(result)
}

fn backoff_ms(attempt: i64) -> i64 {
    let exp = attempt.clamp(1, 16) - 1;
    (BACKOFF_BASE_MS << exp).min(BACKOFF_MAX_MS)
}

impl Store {
    /// Enqueues an op that is not tied to a local change made through the store (for
    /// example a repair the sync engine decides on). `send` is refused here.
    pub fn ops_enqueue(&self, account_id: Id, payload: &OpPayload, origin: Origin) -> Result<Id> {
        if matches!(payload, OpPayload::Send { .. }) {
            return Err(Error::invalid("Senden ist hier nicht erlaubt."));
        }
        let now = self.now();
        self.write(|tx| {
            crate::accounts::account_get(tx, account_id)?;
            enqueue_plain(tx, account_id, payload, origin, None, now)
        })
    }

    /// Enqueues sending a draft, at `send_at` (the end of the undo window, or a scheduled
    /// time) or at once. From here until it left or `draft_cancel_send`, the draft is frozen.
    #[cfg(feature = "send")]
    pub fn ops_enqueue_send(&self, draft_id: Id, send_at: Option<UnixMs>) -> Result<Id> {
        let now = self.now();
        self.write(|tx| {
            let draft = drafts::draft_get(tx, draft_id)?;
            if drafts::is_sending(tx, draft_id)? {
                return Err(Error::invalid("Dieser Entwurf wird bereits gesendet."));
            }
            if draft.to.is_empty() && draft.cc.is_empty() && draft.bcc.is_empty() {
                return Err(Error::invalid("Der Entwurf hat keine Empfänger."));
            }
            tx.execute(
                "UPDATE drafts SET send_at = ?2, send_error = NULL WHERE id = ?1",
                params![draft_id, send_at.unwrap_or(now)],
            )?;
            enqueue_plain(
                tx,
                draft.account_id,
                &OpPayload::Send { draft_id },
                Origin::User,
                send_at,
                now,
            )
        })
    }

    /// Hands out the next op of an account and marks it running, or `None` when an op is
    /// already running or nothing is due.
    pub fn ops_claim_next(&self, account_id: Id) -> Result<Option<Op>> {
        let now = self.now();
        self.write(|tx| {
            let running: bool = tx
                .prepare_cached(
                    "SELECT EXISTS (SELECT 1 FROM ops WHERE account_id = ?1 AND status = 'running')",
                )?
                .query_row([account_id], |r| r.get(0))?;
            if running {
                return Ok(None);
            }
            let head: Option<(Id, Option<i64>)> = tx
                .prepare_cached(
                    "SELECT id, not_before FROM ops
                     WHERE account_id = ?1 AND status = 'pending' AND kind <> 'send'
                     ORDER BY id LIMIT 1",
                )?
                .query_row([account_id], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?;
            let next = match head {
                Some((id, nb)) if nb.is_none_or(|t| t <= now) => Some(id),
                _ => tx
                    .prepare_cached(
                        "SELECT id FROM ops WHERE account_id = ?1 AND status = 'pending'
                           AND kind = 'send' AND coalesce(not_before, 0) <= ?2
                         ORDER BY id LIMIT 1",
                    )?
                    .query_row(params![account_id, now], |r| r.get(0))
                    .optional()?,
            };
            let Some(id) = next else { return Ok(None) };
            tx.prepare_cached(
                "UPDATE ops SET status = 'running', attempts = attempts + 1, updated_at = ?2
                 WHERE id = ?1",
            )?
            .execute(params![id, now])?;
            op_get(tx, id).map(Some)
        })
    }

    /// Marks a running op done and applies what the server reported.
    pub fn ops_mark_done(&self, op_id: Id, result: &OpResult) -> Result<()> {
        let now = self.now();
        self.write(|tx| {
            let op = op_get(tx, op_id)?;
            let claimed_at = op.updated_at;
            tx.execute(
                "UPDATE ops SET status = 'done', error = NULL, updated_at = ?2 WHERE id = ?1",
                params![op_id, now],
            )?;
            release_targets(tx, op_id)?;
            match &op.payload {
                OpPayload::Move {
                    message_ids,
                    to_folder_id,
                } => actions::record_moved(tx, message_ids, *to_folder_id, &result.moved_uids)?,
                OpPayload::AppendDraft { draft_id } => drafts::on_appended(
                    tx,
                    op.account_id,
                    *draft_id,
                    result.appended_uid,
                    claimed_at,
                    op.origin,
                    now,
                )?,
                OpPayload::Send { draft_id } => drafts::on_sent(tx, *draft_id, op.origin, now)?,
                OpPayload::SetFlags { .. }
                | OpPayload::Delete { .. }
                | OpPayload::DeleteDraft { .. } => {}
            }
            Ok(())
        })
    }

    /// Records a failure. With `permanent == false` the op is retried after a backoff until
    /// `MAX_ATTEMPTS`; after that, or with `permanent == true`, it fails and its local change
    /// is rolled back.
    pub fn ops_mark_failed(&self, op_id: Id, error: &str, permanent: bool) -> Result<FailOutcome> {
        let now = self.now();
        let error = bounded_error(error);
        self.write(|tx| {
            let op = op_get(tx, op_id)?;
            if !permanent && op.attempts < MAX_ATTEMPTS {
                let not_before = now + backoff_ms(op.attempts);
                tx.execute(
                    "UPDATE ops SET status = 'pending', error = ?2, not_before = ?3, updated_at = ?4
                     WHERE id = ?1",
                    params![op_id, error, not_before, now],
                )?;
                return Ok(FailOutcome::WillRetry {
                    attempt: op.attempts,
                    not_before,
                });
            }
            tx.execute(
                "UPDATE ops SET status = 'failed', error = ?2, updated_at = ?3 WHERE id = ?1",
                params![op_id, error, now],
            )?;
            release_targets(tx, op_id)?;
            let rollback: Rollback = tx
                .query_row("SELECT rollback FROM ops WHERE id = ?1", [op_id], |r| {
                    r.get::<_, String>(0)
                })
                .map(|s| serde_json::from_str(&s).unwrap_or_default())?;
            let restored = actions::revert(
                tx,
                &rollback.changes,
                rollback.fields,
                op.origin,
                false,
                now,
            )?;
            if let OpPayload::Send { draft_id } = op.payload {
                tx.execute(
                    "UPDATE drafts SET send_at = NULL, send_error = ?2 WHERE id = ?1",
                    params![draft_id, error],
                )?;
            }
            Ok(FailOutcome::RolledBack {
                messages_restored: restored.len(),
            })
        })
    }

    /// Puts ops left `running` by a crash back into the queue. Call once at startup.
    pub fn ops_reset_running(&self) -> Result<usize> {
        let now = self.now();
        self.write(|tx| {
            Ok(tx.execute(
                "UPDATE ops SET status = 'pending', updated_at = ?1 WHERE status = 'running'",
                [now],
            )?)
        })
    }

    /// Ops by status, oldest first. `account_id` `None` lists all accounts.
    pub fn ops_list(
        &self,
        account_id: Option<Id>,
        status: Option<OpStatus>,
        limit: u32,
    ) -> Result<Vec<Op>> {
        self.read(|c| {
            let sql = format!(
                "SELECT {OP_COLS} FROM ops WHERE (?1 IS NULL OR account_id = ?1)
                   AND (?2 IS NULL OR status = ?2) ORDER BY id LIMIT ?3"
            );
            let mut stmt = c.prepare_cached(&sql)?;
            let rows = stmt.query_map(params![account_id, status, limit], op_from_row)?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn op_get(&self, op_id: Id) -> Result<Op> {
        self.read(|c| op_get(c, op_id))
    }

    /// Pending and running ops, for a badge or to decide whether a sync is needed.
    pub fn ops_unfinished_count(&self, account_id: Option<Id>) -> Result<i64> {
        self.read(|c| {
            Ok(c.query_row(
                "SELECT count(*) FROM ops WHERE status IN ('pending', 'running')
                   AND (?1 IS NULL OR account_id = ?1)",
                [account_id],
                |r| r.get(0),
            )?)
        })
    }

    /// Deletes finished ops (done or failed) last updated before `before`.
    pub fn ops_prune(&self, before: UnixMs) -> Result<usize> {
        self.write(|tx| {
            Ok(tx.execute(
                "DELETE FROM ops WHERE status IN ('done', 'failed') AND updated_at < ?1",
                [before],
            )?)
        })
    }
}

/// The drafts folder of an account, if it has one.
pub(crate) fn drafts_folder(conn: &Connection, account_id: Id) -> Result<Option<Id>> {
    Ok(crate::accounts::folder_by_role(conn, account_id, FolderRole::Drafts)?.map(|f| f.id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::*;
    use crate::types::*;

    #[test]
    fn payload_shapes() {
        let p = OpPayload::SetFlags {
            message_ids: vec![1],
            add: vec![ImapFlag::Seen],
            remove: vec![],
        };
        assert_eq!(
            serde_json::to_value(&p).unwrap(),
            serde_json::json!({"kind": "setFlags", "messageIds": [1], "add": ["seen"], "remove": []})
        );
        for k in OpKind::ALL {
            assert_eq!(
                serde_json::to_value(k).unwrap(),
                serde_json::json!(k.as_str())
            );
        }
        for s in OpStatus::ALL {
            assert_eq!(
                serde_json::to_value(s).unwrap(),
                serde_json::json!(s.as_str())
            );
        }
    }

    #[test]
    fn lifecycle_claim_done_in_order() {
        let (store, acc) = store_with_account();
        let r = store
            .messages_upsert(acc.inbox, &[msg(1, "A", "a@example.org", 1_000)])
            .unwrap();
        let tid = r.inserted[0].thread_id;
        store
            .apply_thread_action(&[tid], &ThreadAction::MarkRead, Actor::User)
            .unwrap();
        store
            .apply_thread_action(&[tid], &ThreadAction::Archive, Actor::User)
            .unwrap();
        assert_eq!(store.ops_unfinished_count(Some(acc.id)).unwrap(), 2);

        let first = store.ops_claim_next(acc.id).unwrap().unwrap();
        assert_eq!(first.kind(), OpKind::SetFlags);
        assert_eq!(first.status, OpStatus::Running);
        assert_eq!(first.attempts, 1);
        assert!(
            store.ops_claim_next(acc.id).unwrap().is_none(),
            "one at a time"
        );
        let locs = match &first.payload {
            OpPayload::SetFlags { message_ids, .. } => {
                store.message_locations(message_ids).unwrap()
            }
            other => panic!("{other:?}"),
        };
        assert_eq!(locs[0].uid, Some(1));
        assert_eq!(locs[0].folder_id, acc.inbox);
        store.ops_mark_done(first.id, &OpResult::default()).unwrap();

        let second = store.ops_claim_next(acc.id).unwrap().unwrap();
        let OpPayload::Move {
            message_ids,
            to_folder_id,
        } = &second.payload
        else {
            panic!("expected move");
        };
        assert_eq!(*to_folder_id, acc.archive);
        let mid = message_ids[0];
        store
            .ops_mark_done(
                second.id,
                &OpResult {
                    moved_uids: vec![(mid, 77)],
                    ..Default::default()
                },
            )
            .unwrap();
        let loc = &store.message_locations(&[mid]).unwrap()[0];
        assert_eq!((loc.folder_id, loc.uid), (acc.archive, Some(77)));
        assert!(!store.message_has_pending_ops(mid).unwrap());
        assert!(store.ops_claim_next(acc.id).unwrap().is_none());
        assert_eq!(
            store
                .ops_list(Some(acc.id), Some(OpStatus::Done), 10)
                .unwrap()
                .len(),
            2
        );
        assert_eq!(store.ops_prune(i64::MAX).unwrap(), 2);
    }

    #[test]
    fn move_without_uid_is_adopted_on_next_sync() {
        let (store, acc) = store_with_account();
        let m = msg(1, "A", "a@example.org", 1_000).with_id("a@x");
        let r = store
            .messages_upsert(acc.inbox, std::slice::from_ref(&m))
            .unwrap();
        store
            .apply_thread_action(
                &[r.inserted[0].thread_id],
                &ThreadAction::Archive,
                Actor::User,
            )
            .unwrap();
        let op = store.ops_claim_next(acc.id).unwrap().unwrap();
        store.ops_mark_done(op.id, &OpResult::default()).unwrap();
        let mid = r.inserted[0].id;
        assert_eq!(store.message_locations(&[mid]).unwrap()[0].uid, None);
        let mut in_archive = m;
        in_archive.uid = 500;
        let r2 = store.messages_upsert(acc.archive, &[in_archive]).unwrap();
        assert!(r2.inserted.is_empty(), "adopted, not duplicated");
        assert_eq!(store.message_locations(&[mid]).unwrap()[0].uid, Some(500));
    }

    #[test]
    fn retry_then_permanent_failure_rolls_back() {
        let (store, acc) = store_with_account();
        store.set_clock(Some(1_000_000));
        let r = store
            .messages_upsert(acc.inbox, &[msg(1, "A", "a@example.org", 1_000)])
            .unwrap();
        let tid = r.inserted[0].thread_id;
        store
            .apply_thread_action(&[tid], &ThreadAction::Archive, Actor::User)
            .unwrap();
        assert_eq!(store.folder_get(acc.archive).unwrap().total_count, 1);

        let op = store.ops_claim_next(acc.id).unwrap().unwrap();
        let out = store.ops_mark_failed(op.id, "timeout", false).unwrap();
        let FailOutcome::WillRetry {
            attempt: 1,
            not_before,
        } = out
        else {
            panic!("{out:?}");
        };
        assert!(store.ops_claim_next(acc.id).unwrap().is_none(), "backoff");
        store.set_clock(Some(not_before));
        let op = store.ops_claim_next(acc.id).unwrap().unwrap();
        assert_eq!(op.attempts, 2);
        assert_eq!(op.error.as_deref(), Some("timeout"));
        let out = store.ops_mark_failed(op.id, "Ordner fehlt", true).unwrap();
        assert_eq!(
            out,
            FailOutcome::RolledBack {
                messages_restored: 1
            }
        );
        assert_eq!(store.folder_get(acc.inbox).unwrap().total_count, 1);
        assert_eq!(store.folder_get(acc.archive).unwrap().total_count, 0);
        assert_eq!(store.op_get(op.id).unwrap().status, OpStatus::Failed);
    }

    #[test]
    fn rollback_skips_fields_changed_again() {
        let (store, acc) = store_with_account();
        let r = store
            .messages_upsert(acc.inbox, &[msg(1, "A", "a@example.org", 1_000)])
            .unwrap();
        let tid = r.inserted[0].thread_id;
        store
            .apply_thread_action(&[tid], &ThreadAction::Archive, Actor::User)
            .unwrap();
        store
            .apply_thread_action(
                &[tid],
                &ThreadAction::Move {
                    folder_id: acc.custom,
                },
                Actor::User,
            )
            .unwrap();
        let op = store.ops_claim_next(acc.id).unwrap().unwrap();
        let out = store.ops_mark_failed(op.id, "x", true).unwrap();
        assert_eq!(
            out,
            FailOutcome::RolledBack {
                messages_restored: 0
            }
        );
        assert_eq!(store.folder_get(acc.custom).unwrap().total_count, 1);
    }

    #[test]
    fn reset_running_and_enqueue_guard() {
        let (store, acc) = store_with_account();
        let id = store
            .ops_enqueue(
                acc.id,
                &OpPayload::Delete {
                    folder_id: acc.trash,
                    uids: vec![3],
                },
                Actor::User,
            )
            .unwrap();
        assert!(
            store
                .ops_enqueue(acc.id, &OpPayload::Send { draft_id: 1 }, Actor::Mcp)
                .is_err()
        );
        let op = store.ops_claim_next(acc.id).unwrap().unwrap();
        assert_eq!(op.id, id);
        assert_eq!(store.ops_reset_running().unwrap(), 1);
        assert_eq!(store.op_get(id).unwrap().status, OpStatus::Pending);
    }
}
