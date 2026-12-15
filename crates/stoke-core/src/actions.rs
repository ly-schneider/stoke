//! Local-first changes: apply a [`ThreadAction`] (or a rule's actions) to the local data at
//! once, enqueue the matching server ops, and log the change with its before-state when it
//! came from MCP or a rule.
//!
//! What each action touches:
//! - `archive`: messages in the inbox or custom folders move to the account's archive folder.
//! - `trash`: every message not already in the trash moves to the trash folder.
//! - `spam`: messages in the inbox, archive or custom folders move to the spam folder.
//! - `notSpam`: messages in spam move to the inbox.
//! - `move`: messages move to the folder, except those in Sent or Drafts (unless that is the
//!   target). All threads must belong to the folder's account.
//! - `markRead` marks all messages read; `markUnread` the latest incoming one.
//! - `star` stars the latest message if none is starred; `unstar` clears all stars.
//! - `setImportant`, `snooze` and `unsnooze` are local only and enqueue nothing.

use std::collections::{BTreeMap, HashMap, HashSet};

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::accounts::{folder_get, require_folder};
use crate::activity::{self, Change};
use crate::error::{Error, Result};
use crate::ops::{self, ImapFlag, OpKind, OpPayload, Rollback, mask};
use crate::rules::{self, RuleHit};
use crate::store::Store;
use crate::threading;
use crate::triage::Decider;
use crate::types::{ActionResult, Category, FolderRole, Id, Origin, RuleAction, ThreadAction};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MsgState {
    pub folder_id: Id,
    pub seen: bool,
    pub starred: bool,
    pub important: bool,
    pub category: Category,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MessageChange {
    pub message_id: Id,
    pub account_id: Id,
    pub before: MsgState,
    pub after: MsgState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SnoozeChange {
    pub thread_id: Id,
    pub account_id: Id,
    pub before: Option<i64>,
    pub after: Option<i64>,
}

/// The result of a local change.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionOutcome {
    /// Set when the change was logged (origin `mcp` or `rule`) and something changed.
    pub activity_id: Option<Id>,
    pub account_ids: Vec<Id>,
    pub thread_ids: Vec<Id>,
    pub messages_changed: usize,
    pub op_ids: Vec<Id>,
    /// Entry to pass to `activity_undo`, whatever the origin; `None` when nothing changed.
    /// For origin `user` the entry is hidden from `activity_list`.
    #[serde(default)]
    pub undo_id: Option<Id>,
}

pub type InboxReviewMessage = (Id, Id, bool, bool);
pub type InboxReviewSnapshot = Vec<InboxReviewMessage>;

impl ActionOutcome {
    /// The IPC result of `threadsAction`.
    pub fn result(&self) -> ActionResult {
        ActionResult {
            undo_id: self.undo_id,
        }
    }
}

struct Row {
    id: Id,
    account_id: Id,
    thread_id: Id,
    role: FolderRole,
    date: i64,
    draft: bool,
    outgoing: bool,
    original: MsgState,
    state: MsgState,
}

impl Row {
    fn is_junk(&self) -> bool {
        matches!(self.role, FolderRole::Trash | FolderRole::Spam)
    }

    fn review_state(&self) -> (Id, Id, bool, bool) {
        (
            self.id,
            self.state.folder_id,
            self.state.starred,
            self.state.important,
        )
    }
}

const ROW_SELECT: &str = "SELECT m.id, m.account_id, m.thread_id, f.role, m.date, m.draft, \
     m.outgoing, m.folder_id, m.seen, m.starred, m.important, m.category \
     FROM messages m JOIN folders f ON f.id = m.folder_id";

fn row_from(r: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    let state = MsgState {
        folder_id: r.get(7)?,
        seen: r.get(8)?,
        starred: r.get(9)?,
        important: r.get(10)?,
        category: r.get(11)?,
    };
    Ok(Row {
        id: r.get(0)?,
        account_id: r.get(1)?,
        thread_id: r.get(2)?,
        role: r.get(3)?,
        date: r.get(4)?,
        draft: r.get(5)?,
        outgoing: r.get(6)?,
        original: state,
        state,
    })
}

fn load_rows(conn: &Connection, filter: &str, ids: &[Id]) -> Result<Vec<Row>> {
    let sql = format!("{ROW_SELECT} WHERE {filter} = ?1 ORDER BY m.date, m.id");
    let mut stmt = conn.prepare_cached(&sql)?;
    let mut out = Vec::new();
    for id in ids {
        for row in stmt.query_map([id], row_from)? {
            out.push(row?);
        }
    }
    Ok(out)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    Threads,
    Messages,
}

struct Planner<'a> {
    conn: &'a Connection,
    folders: HashMap<(Id, FolderRole), Id>,
}

impl Planner<'_> {
    fn role_folder(&mut self, account_id: Id, role: FolderRole) -> Result<Id> {
        if let Some(&id) = self.folders.get(&(account_id, role)) {
            return Ok(id);
        }
        let id = require_folder(self.conn, account_id, role)?.id;
        self.folders.insert((account_id, role), id);
        Ok(id)
    }

    fn move_where(
        &mut self,
        rows: &mut [Row],
        target: FolderRole,
        from: &[FolderRole],
    ) -> Result<()> {
        for r in rows.iter_mut().filter(|r| from.contains(&r.role)) {
            r.state.folder_id = self.role_folder(r.account_id, target)?;
            r.role = target;
        }
        Ok(())
    }

    fn plan(&mut self, rows: &mut [Row], action: &ThreadAction, scope: Scope) -> Result<()> {
        use FolderRole::*;
        match *action {
            ThreadAction::Archive => self.move_where(rows, Archive, &[Inbox, Custom])?,
            ThreadAction::Trash => {
                self.move_where(rows, Trash, &[Inbox, Custom, Archive, Sent, Drafts, Spam])?
            }
            ThreadAction::Spam => self.move_where(rows, Spam, &[Inbox, Archive, Custom])?,
            ThreadAction::NotSpam => self.move_where(rows, Inbox, &[Spam])?,
            ThreadAction::Move { folder_id } => {
                let folder = folder_get(self.conn, folder_id)?;
                for r in rows.iter_mut() {
                    if r.account_id != folder.account_id {
                        return Err(Error::invalid(
                            "Der Zielordner gehört zu einem anderen Konto.",
                        ));
                    }
                    let keep = matches!(r.role, Sent | Drafts) && r.role != folder.role;
                    if !keep {
                        r.state.folder_id = folder_id;
                        r.role = folder.role;
                    }
                }
            }
            ThreadAction::MarkRead => rows.iter_mut().for_each(|r| r.state.seen = true),
            ThreadAction::MarkUnread => match scope {
                Scope::Messages => rows.iter_mut().for_each(|r| r.state.seen = false),
                Scope::Threads => {
                    for idx in latest_per_thread(rows, |r| !r.outgoing && !r.draft) {
                        rows[idx].state.seen = false;
                    }
                }
            },
            ThreadAction::Star => match scope {
                Scope::Messages => rows.iter_mut().for_each(|r| r.state.starred = true),
                Scope::Threads => {
                    let starred: HashSet<Id> = rows
                        .iter()
                        .filter(|r| r.state.starred && !r.is_junk())
                        .map(|r| r.thread_id)
                        .collect();
                    for idx in latest_per_thread(rows, |r| !r.draft) {
                        if !starred.contains(&rows[idx].thread_id) {
                            rows[idx].state.starred = true;
                        }
                    }
                }
            },
            ThreadAction::Unstar => rows.iter_mut().for_each(|r| r.state.starred = false),
            ThreadAction::SetImportant { value } => {
                rows.iter_mut().for_each(|r| r.state.important = value)
            }
            ThreadAction::Snooze { .. } | ThreadAction::Unsnooze => {}
        }
        Ok(())
    }
}

/// Index of the latest live message per thread, preferring rows that match `prefer`.
fn latest_per_thread(rows: &[Row], prefer: impl Fn(&Row) -> bool) -> Vec<usize> {
    let mut by_thread: BTreeMap<Id, Vec<usize>> = BTreeMap::new();
    for (i, r) in rows.iter().enumerate() {
        by_thread.entry(r.thread_id).or_default().push(i);
    }
    let mut out = Vec::new();
    for idxs in by_thread.values() {
        let live: Vec<usize> = if idxs.iter().all(|&i| rows[i].is_junk()) {
            idxs.clone()
        } else {
            idxs.iter()
                .copied()
                .filter(|&i| !rows[i].is_junk())
                .collect()
        };
        let pick = live
            .iter()
            .copied()
            .filter(|&i| prefer(&rows[i]))
            .max_by_key(|&i| (rows[i].date, rows[i].id))
            .or_else(|| {
                live.iter()
                    .copied()
                    .max_by_key(|&i| (rows[i].date, rows[i].id))
            });
        out.extend(pick);
    }
    out
}

fn changes_of(rows: &[Row]) -> Vec<MessageChange> {
    rows.iter()
        .filter(|r| r.state != r.original)
        .map(|r| MessageChange {
            message_id: r.id,
            account_id: r.account_id,
            before: r.original,
            after: r.state,
        })
        .collect()
}

/// Writes message and snooze changes, optionally enqueues the server ops, and recomputes the
/// affected threads. Returns the op ids.
pub(crate) fn commit(
    conn: &Connection,
    changes: &[MessageChange],
    snoozes: &[SnoozeChange],
    origin: Origin,
    enqueue: bool,
    now: i64,
) -> Result<Vec<Id>> {
    let mut stmt = conn.prepare_cached(
        "UPDATE messages SET folder_id = ?2, seen = ?3, starred = ?4, important = ?5, category = ?6
         WHERE id = ?1",
    )?;
    for c in changes {
        stmt.execute(params![
            c.message_id,
            c.after.folder_id,
            c.after.seen,
            c.after.starred,
            c.after.important,
            c.after.category
        ])?;
    }
    let mut snooze_stmt = conn.prepare_cached(
        "UPDATE threads SET snoozed_until = ?2,
           woke_at = CASE WHEN ?2 IS NULL THEN woke_at ELSE NULL END
         WHERE id = ?1",
    )?;
    for s in snoozes {
        snooze_stmt.execute(params![s.thread_id, s.after])?;
    }
    let op_ids = if enqueue {
        enqueue_ops(conn, changes, origin, now)?
    } else {
        Vec::new()
    };
    let ids: Vec<Id> = changes.iter().map(|c| c.message_id).collect();
    let mut threads = threading::threads_of_messages(conn, &ids)?;
    threads.extend(snoozes.iter().map(|s| s.thread_id));
    threading::recompute_threads(conn, &threads)?;
    Ok(op_ids)
}

fn enqueue_ops(
    conn: &Connection,
    changes: &[MessageChange],
    origin: Origin,
    now: i64,
) -> Result<Vec<Id>> {
    type FlagKey = (Id, Vec<ImapFlag>, Vec<ImapFlag>);
    let mut flag_groups: BTreeMap<FlagKey, Vec<MessageChange>> = BTreeMap::new();
    let mut move_groups: BTreeMap<(Id, Id), Vec<MessageChange>> = BTreeMap::new();
    for c in changes {
        let mut add = Vec::new();
        let mut remove = Vec::new();
        for (flag, before, after) in [
            (ImapFlag::Seen, c.before.seen, c.after.seen),
            (ImapFlag::Flagged, c.before.starred, c.after.starred),
        ] {
            match (before, after) {
                (false, true) => add.push(flag),
                (true, false) => remove.push(flag),
                _ => {}
            }
        }
        if !add.is_empty() || !remove.is_empty() {
            flag_groups
                .entry((c.account_id, add, remove))
                .or_default()
                .push(c.clone());
        }
        if c.before.folder_id != c.after.folder_id {
            move_groups
                .entry((c.account_id, c.after.folder_id))
                .or_default()
                .push(c.clone());
        }
    }
    let mut op_ids = Vec::new();
    // Flags before moves: a move can leave the UID unknown until the next sync.
    for ((account_id, add, remove), group) in flag_groups {
        let fields = add.iter().chain(&remove).fold(0, |m, f| m | f.mask());
        let targets: Vec<(Id, i64)> = group.iter().map(|c| (c.message_id, fields)).collect();
        let payload = OpPayload::SetFlags {
            message_ids: group.iter().map(|c| c.message_id).collect(),
            add,
            remove,
        };
        let rollback = Rollback {
            fields,
            changes: group,
        };
        op_ids.push(ops::enqueue(
            conn,
            &ops::NewOp {
                account_id,
                payload: &payload,
                origin,
                rollback: &rollback,
                targets: &targets,
                not_before: None,
            },
            now,
        )?);
    }
    for ((account_id, to_folder_id), group) in move_groups {
        let targets: Vec<(Id, i64)> = group
            .iter()
            .map(|c| (c.message_id, mask::LOCATION))
            .collect();
        let payload = OpPayload::Move {
            message_ids: group.iter().map(|c| c.message_id).collect(),
            to_folder_id,
        };
        let rollback = Rollback {
            fields: mask::LOCATION,
            changes: group,
        };
        op_ids.push(ops::enqueue(
            conn,
            &ops::NewOp {
                account_id,
                payload: &payload,
                origin,
                rollback: &rollback,
                targets: &targets,
                not_before: None,
            },
            now,
        )?);
    }
    Ok(op_ids)
}

fn move_op_ids(conn: &Connection, op_ids: &[Id]) -> Result<Vec<Id>> {
    op_ids
        .iter()
        .filter_map(|id| match ops::op_get(conn, *id) {
            Ok(op) if op.kind() == OpKind::Move => Some(Ok(*id)),
            Ok(_) => None,
            Err(error) => Some(Err(error)),
        })
        .collect()
}

/// Puts fields back to their before-state where they still hold the after-state (a newer
/// change wins). Returns the changes it made.
pub(crate) fn revert(
    conn: &Connection,
    changes: &[MessageChange],
    fields: i64,
    origin: Origin,
    enqueue: bool,
    now: i64,
) -> Result<Vec<MessageChange>> {
    let inverse = inverse_changes(conn, changes, fields)?;
    commit(conn, &inverse, &[], origin, enqueue, now)?;
    Ok(inverse)
}

/// Undoes a mail activity entry and folds its move into an unstarted move op when safe.
pub(crate) fn revert_activity(
    conn: &Connection,
    changes: &[MessageChange],
    fields: i64,
    move_op_ids: &[Id],
    origin: Origin,
    now: i64,
) -> Result<Vec<MessageChange>> {
    let inverse = inverse_changes(conn, changes, fields)?;
    let lineage = ops::cancel_unstarted_moves(conn, &inverse, move_op_ids)?;
    let mut applied_inverse = inverse.clone();
    for change in &mut applied_inverse {
        if lineage.superseded.contains(&change.message_id) {
            change.after.folder_id = change.before.folder_id;
        }
    }
    applied_inverse.retain(|change| change.before != change.after);
    let mut server_changes = applied_inverse.clone();
    for change in &mut server_changes {
        if lineage.canceled.contains(&change.message_id) {
            change.after.folder_id = change.before.folder_id;
        }
    }
    commit(conn, &applied_inverse, &[], origin, false, now)?;
    enqueue_ops(conn, &server_changes, origin, now)?;
    Ok(applied_inverse)
}

fn inverse_changes(
    conn: &Connection,
    changes: &[MessageChange],
    fields: i64,
) -> Result<Vec<MessageChange>> {
    let ids: Vec<Id> = changes.iter().map(|c| c.message_id).collect();
    let current: HashMap<Id, Row> = load_rows(conn, "m.id", &ids)?
        .into_iter()
        .map(|r| (r.id, r))
        .collect();
    let mut folder_exists =
        conn.prepare_cached("SELECT EXISTS (SELECT 1 FROM folders WHERE id = ?1)")?;
    let mut inverse = Vec::new();
    for c in changes {
        let Some(row) = current.get(&c.message_id) else {
            continue;
        };
        let cur = row.state;
        let mut target = cur;
        let field = |bit: i64| fields & bit != 0;
        if field(mask::LOCATION)
            && c.before.folder_id != c.after.folder_id
            && cur.folder_id == c.after.folder_id
            && folder_exists.query_row([c.before.folder_id], |r| r.get::<_, bool>(0))?
        {
            target.folder_id = c.before.folder_id;
        }
        if field(mask::SEEN) && c.before.seen != c.after.seen && cur.seen == c.after.seen {
            target.seen = c.before.seen;
        }
        if field(mask::STARRED)
            && c.before.starred != c.after.starred
            && cur.starred == c.after.starred
        {
            target.starred = c.before.starred;
        }
        if field(mask::IMPORTANT)
            && c.before.important != c.after.important
            && cur.important == c.after.important
        {
            target.important = c.before.important;
        }
        if field(mask::CATEGORY)
            && c.before.category != c.after.category
            && cur.category == c.after.category
        {
            target.category = c.before.category;
        }
        if target != cur {
            inverse.push(MessageChange {
                message_id: c.message_id,
                account_id: c.account_id,
                before: cur,
                after: target,
            });
        }
    }
    Ok(inverse)
}

pub(crate) fn revert_snoozes(
    conn: &Connection,
    snoozes: &[SnoozeChange],
    origin: Origin,
    now: i64,
) -> Result<Vec<SnoozeChange>> {
    let mut inverse = Vec::new();
    let mut stmt = conn.prepare_cached("SELECT snoozed_until FROM threads WHERE id = ?1")?;
    for s in snoozes {
        let Some(cur) = stmt
            .query_row([s.thread_id], |r| r.get::<_, Option<i64>>(0))
            .optional()?
        else {
            continue;
        };
        if cur == s.after && s.before != s.after {
            inverse.push(SnoozeChange {
                thread_id: s.thread_id,
                account_id: s.account_id,
                before: cur,
                after: s.before,
            });
        }
    }
    commit(conn, &[], &inverse, origin, false, now)?;
    Ok(inverse)
}

/// Records the server location after a move op finished.
pub(crate) fn record_moved(
    conn: &Connection,
    message_ids: &[Id],
    to_folder_id: Id,
    moved_uids: &[(Id, u32)],
) -> Result<()> {
    let uids: HashMap<Id, u32> = moved_uids.iter().copied().collect();
    let mut affected = Vec::new();
    for &id in message_ids {
        let Some((account_id, message_id)): Option<(Id, Option<String>)> = conn
            .prepare_cached("SELECT account_id, message_id FROM messages WHERE id = ?1")?
            .query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?
        else {
            continue;
        };
        // The sync may already have fetched the moved copy as a new row; fold it into ours.
        let twin: Option<(Id, u32)> = match uids.get(&id) {
            Some(&uid) => conn
                .prepare_cached(
                    "SELECT id, uid FROM messages WHERE remote_folder_id = ?1 AND uid = ?2 AND id <> ?3",
                )?
                .query_row(params![to_folder_id, uid, id], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?,
            None => match &message_id {
                Some(mid) => conn
                    .prepare_cached(
                        "SELECT id, uid FROM messages WHERE account_id = ?1 AND message_id = ?2
                           AND remote_folder_id = ?3 AND uid IS NOT NULL AND id <> ?4 LIMIT 1",
                    )?
                    .query_row(params![account_id, mid, to_folder_id, id], |r| {
                        Ok((r.get(0)?, r.get(1)?))
                    })
                    .optional()?,
                None => None,
            },
        };
        let uid = match twin {
            Some((twin_id, twin_uid)) => {
                affected.extend(crate::ingest::delete_messages(conn, &[twin_id])?);
                Some(twin_uid)
            }
            None => uids.get(&id).copied(),
        };
        conn.prepare_cached("UPDATE messages SET remote_folder_id = ?2, uid = ?3 WHERE id = ?1")?
            .execute(params![id, to_folder_id, uid])?;
    }
    threading::recompute_threads(conn, &affected)
}

pub(crate) fn category_label(c: Category) -> &'static str {
    match c {
        Category::Person => "Person",
        Category::Notification => "Benachrichtigung",
        Category::Newsletter => "Newsletter",
        Category::Receipt => "Beleg",
        Category::Other => "Sonstiges",
    }
}

fn verb(conn: &Connection, action: &ThreadAction) -> Result<String> {
    Ok(match *action {
        ThreadAction::Archive => "archiviert".into(),
        ThreadAction::Trash => "in den Papierkorb gelegt".into(),
        ThreadAction::Spam => "als Spam markiert".into(),
        ThreadAction::NotSpam => "als kein Spam markiert".into(),
        ThreadAction::MarkRead => "als gelesen markiert".into(),
        ThreadAction::MarkUnread => "als ungelesen markiert".into(),
        ThreadAction::Star => "mit Stern markiert".into(),
        ThreadAction::Unstar => "ohne Stern markiert".into(),
        ThreadAction::SetImportant { value: true } => "als wichtig markiert".into(),
        ThreadAction::SetImportant { value: false } => "als nicht wichtig markiert".into(),
        ThreadAction::Move { folder_id } => {
            format!("nach «{}» verschoben", folder_get(conn, folder_id)?.name)
        }
        ThreadAction::Snooze { .. } => "zurückgestellt".into(),
        ThreadAction::Unsnooze => "wieder in den Posteingang geholt".into(),
    })
}

fn thread_label(conn: &Connection, thread_ids: &[Id]) -> Result<String> {
    if let [only] = thread_ids {
        let subject: Option<String> = conn
            .prepare_cached("SELECT subject FROM threads WHERE id = ?1")?
            .query_row([only], |r| r.get(0))
            .optional()?;
        if let Some(s) = subject.filter(|s| !s.trim().is_empty()) {
            return Ok(format!("«{}»", s.trim()));
        }
        return Ok("1 Konversation".into());
    }
    Ok(format!("{} Konversationen", thread_ids.len()))
}

fn rule_action_as_thread_action(a: &RuleAction) -> Option<ThreadAction> {
    Some(match *a {
        RuleAction::Move { folder_id } => ThreadAction::Move { folder_id },
        RuleAction::Archive => ThreadAction::Archive,
        RuleAction::Trash => ThreadAction::Trash,
        RuleAction::Spam => ThreadAction::Spam,
        RuleAction::MarkRead => ThreadAction::MarkRead,
        RuleAction::Star => ThreadAction::Star,
        RuleAction::SetImportant { value } => ThreadAction::SetImportant { value },
        RuleAction::SetCategory { .. } => return None,
    })
}

fn outcome(
    changes: &[MessageChange],
    snoozes: &[SnoozeChange],
    conn: &Connection,
    op_ids: Vec<Id>,
    activity_id: Option<Id>,
    undo_id: Option<Id>,
) -> Result<ActionOutcome> {
    let mut accounts: Vec<Id> = changes
        .iter()
        .map(|c| c.account_id)
        .chain(snoozes.iter().map(|s| s.account_id))
        .collect();
    accounts.sort_unstable();
    accounts.dedup();
    let ids: Vec<Id> = changes.iter().map(|c| c.message_id).collect();
    let mut threads = threading::threads_of_messages(conn, &ids)?;
    threads.extend(snoozes.iter().map(|s| s.thread_id));
    threads.sort_unstable();
    threads.dedup();
    Ok(ActionOutcome {
        activity_id,
        account_ids: accounts,
        thread_ids: threads,
        messages_changed: changes.len(),
        op_ids,
        undo_id,
    })
}

fn single_account(changes: &[MessageChange], snoozes: &[SnoozeChange]) -> Option<Id> {
    let mut ids = changes
        .iter()
        .map(|c| c.account_id)
        .chain(snoozes.iter().map(|s| s.account_id));
    let first = ids.next()?;
    ids.all(|a| a == first).then_some(first)
}

pub(crate) fn apply_rule_in(
    tx: &Connection,
    message_id: Id,
    hit: &RuleHit,
    now: i64,
) -> Result<ActionOutcome> {
    let mut rows = load_rows(tx, "m.id", &[message_id])?;
    if rows.is_empty() {
        return Err(Error::not_found("Nachricht", message_id));
    }
    rules::validate_rule_actions(tx, rows[0].account_id, &hit.actions)?;
    let mut planner = Planner {
        conn: tx,
        folders: HashMap::new(),
    };
    let mut verbs = Vec::new();
    for a in &hit.actions {
        match rule_action_as_thread_action(a) {
            Some(ta) => {
                planner.plan(&mut rows, &ta, Scope::Messages)?;
                verbs.push(verb(tx, &ta)?);
            }
            None => {
                if let RuleAction::SetCategory { category } = *a {
                    rows.iter_mut().for_each(|r| r.state.category = category);
                    verbs.push(format!("als «{}» eingeordnet", category_label(category)));
                }
            }
        }
    }
    let changes = changes_of(&rows);
    let op_ids = commit(tx, &changes, &[], Origin::Rule, true, now)?;
    let move_op_ids = move_op_ids(tx, &op_ids)?;
    mark_decided(tx, &changes, Decider::Rule)?;
    let activity_id = if changes.is_empty() {
        None
    } else {
        let subject: String = tx.query_row(
            "SELECT subject FROM messages WHERE id = ?1",
            [message_id],
            |r| r.get(0),
        )?;
        Some(activity::record(
            tx,
            Origin::Rule,
            &format!(
                "Regel «{}»: «{}» {}",
                hit.rule_name,
                subject.trim(),
                verbs.join(", ")
            ),
            single_account(&changes, &[]),
            now,
            &Change::Mail {
                messages: changes.clone(),
                snoozes: Vec::new(),
                move_op_ids,
            },
        )?)
    };
    outcome(&changes, &[], tx, op_ids, activity_id, activity_id)
}

/// Notes who set category and importance, so the triage never overwrites a choice made by
/// hand or by a rule.
fn mark_decided(conn: &Connection, changes: &[MessageChange], by: Decider) -> Result<()> {
    let mut category = conn.prepare_cached("UPDATE messages SET category_by = ?2 WHERE id = ?1")?;
    let mut importance =
        conn.prepare_cached("UPDATE messages SET importance_by = ?2 WHERE id = ?1")?;
    for c in changes {
        if c.before.category != c.after.category {
            category.execute(params![c.message_id, by])?;
        }
        if c.before.important != c.after.important {
            importance.execute(params![c.message_id, by])?;
        }
    }
    Ok(())
}

impl Store {
    /// Applies a thread action locally, enqueues the server ops and, for origin `mcp` or
    /// `rule`, writes an undoable activity entry. Unknown thread ids are ignored.
    pub fn apply_thread_action(
        &self,
        thread_ids: &[Id],
        action: &ThreadAction,
        origin: Origin,
    ) -> Result<ActionOutcome> {
        self.apply_thread_action_checked(thread_ids, action, origin, None)
    }

    pub fn inbox_review_snapshot(&self, thread_id: Id) -> Result<InboxReviewSnapshot> {
        self.read(|conn| {
            Ok(load_rows(conn, "m.thread_id", &[thread_id])?
                .iter()
                .map(Row::review_state)
                .collect())
        })
    }

    pub fn apply_reviewed_thread_action(
        &self,
        thread_id: Id,
        snapshot: &[InboxReviewMessage],
        action: &ThreadAction,
    ) -> Result<ActionOutcome> {
        self.apply_thread_action_checked(&[thread_id], action, Origin::User, Some(snapshot))
    }

    fn apply_thread_action_checked(
        &self,
        thread_ids: &[Id],
        action: &ThreadAction,
        origin: Origin,
        snapshot: Option<&[InboxReviewMessage]>,
    ) -> Result<ActionOutcome> {
        let now = self.now();
        self.write(|tx| {
            let mut rows = load_rows(tx, "m.thread_id", thread_ids)?;
            // A proposal must never move replies that arrived after the user reviewed it.
            if let Some(snapshot) = snapshot
                && (!rows.iter().any(|row| row.role == FolderRole::Inbox)
                    || !rows
                        .iter()
                        .map(Row::review_state)
                        .eq(snapshot.iter().copied()))
            {
                return Err(Error::invalid(
                    "Diese Unterhaltung hat sich geändert. Prüfe sie erneut.",
                ));
            }
            let existing: Vec<Id> = {
                let mut seen = HashSet::new();
                rows.iter()
                    .map(|r| r.thread_id)
                    .filter(|t| seen.insert(*t))
                    .collect()
            };
            let mut planner = Planner {
                conn: tx,
                folders: HashMap::new(),
            };
            planner.plan(&mut rows, action, Scope::Threads)?;
            let changes = changes_of(&rows);

            let mut snoozes = Vec::new();
            let target = match *action {
                ThreadAction::Snooze { until } => Some(Some(until)),
                ThreadAction::Unsnooze => Some(None),
                _ => None,
            };
            if let Some(after) = target {
                let mut stmt = tx.prepare_cached(
                    "SELECT account_id, snoozed_until FROM threads WHERE id = ?1",
                )?;
                for &t in &existing {
                    let (account_id, before): (Id, Option<i64>) =
                        stmt.query_row([t], |r| Ok((r.get(0)?, r.get(1)?)))?;
                    if before != after {
                        snoozes.push(SnoozeChange {
                            thread_id: t,
                            account_id,
                            before,
                            after,
                        });
                    }
                }
            }

            let label = thread_label(tx, &existing)?;
            let op_ids = commit(tx, &changes, &snoozes, origin, true, now)?;
            let move_op_ids = move_op_ids(tx, &op_ids)?;
            let by = if origin == Origin::Rule {
                Decider::Rule
            } else {
                Decider::Manual
            };
            mark_decided(tx, &changes, by)?;
            // Every origin gets an undo entry; the user's own are hidden from the log.
            let entry_id = if !changes.is_empty() || !snoozes.is_empty() {
                let summary = match action {
                    ThreadAction::Unstar => format!("Stern bei {label} entfernt"),
                    _ => format!("{label} {}", verb(tx, action)?),
                };
                Some(activity::record(
                    tx,
                    origin,
                    &summary,
                    single_account(&changes, &snoozes),
                    now,
                    &Change::Mail {
                        messages: changes.clone(),
                        snoozes: snoozes.clone(),
                        move_op_ids,
                    },
                )?)
            } else {
                None
            };
            if origin == Origin::User {
                activity::prune_user_entries(tx)?;
            }
            let activity_id = entry_id.filter(|_| origin.is_logged());
            outcome(&changes, &snoozes, tx, op_ids, activity_id, entry_id)
        })
    }

    /// Applies the actions of one matched rule to one message (not its whole thread) and logs
    /// a single undoable activity entry for them.
    pub fn apply_rule(&self, message_id: Id, hit: &RuleHit) -> Result<ActionOutcome> {
        let now = self.now();
        self.write(|tx| apply_rule_in(tx, message_id, hit, now))
    }

    /// Deletes the trash and spam copies of these threads for good (empty trash). User only:
    /// it cannot be undone, so MCP and rules may not call it.
    pub fn threads_delete_forever(
        &self,
        thread_ids: &[Id],
        origin: Origin,
    ) -> Result<ActionOutcome> {
        if origin != Origin::User {
            return Err(Error::invalid(
                "Endgültiges Löschen ist nur in der App möglich.",
            ));
        }
        let now = self.now();
        self.write(|tx| {
            let rows = load_rows(tx, "m.thread_id", thread_ids)?;
            let doomed: Vec<&Row> = rows.iter().filter(|r| r.is_junk()).collect();
            let mut by_folder: BTreeMap<(Id, Id), Vec<u32>> = BTreeMap::new();
            let mut stmt =
                tx.prepare_cached("SELECT remote_folder_id, uid FROM messages WHERE id = ?1")?;
            for r in &doomed {
                let (folder, uid): (Id, Option<u32>) =
                    stmt.query_row([r.id], |x| Ok((x.get(0)?, x.get(1)?)))?;
                if let Some(uid) = uid {
                    by_folder
                        .entry((r.account_id, folder))
                        .or_default()
                        .push(uid);
                }
            }
            let mut op_ids = Vec::new();
            for ((account_id, folder_id), uids) in by_folder {
                op_ids.push(ops::enqueue(
                    tx,
                    &ops::NewOp {
                        account_id,
                        payload: &OpPayload::Delete { folder_id, uids },
                        origin,
                        rollback: &Rollback::default(),
                        targets: &[],
                        not_before: None,
                    },
                    now,
                )?);
            }
            let ids: Vec<Id> = doomed.iter().map(|r| r.id).collect();
            let mut accounts: Vec<Id> = doomed.iter().map(|r| r.account_id).collect();
            accounts.sort_unstable();
            accounts.dedup();
            let threads = crate::ingest::delete_messages(tx, &ids)?;
            Ok(ActionOutcome {
                activity_id: None,
                account_ids: accounts,
                thread_ids: threads,
                messages_changed: ids.len(),
                op_ids,
                undo_id: None,
            })
        })
    }

    /// Ends snoozes that are due: clears them and lifts the threads to the top of the inbox.
    /// Call it on a timer; returns the woken threads.
    pub fn snooze_wake_due(&self) -> Result<Vec<Id>> {
        let now = self.now();
        self.write(|tx| {
            let due: Vec<Id> = {
                let mut stmt = tx.prepare_cached(
                    "SELECT id FROM threads WHERE snoozed_until IS NOT NULL AND snoozed_until <= ?1",
                )?;
                let rows = stmt.query_map([now], |r| r.get(0))?;
                rows.collect::<rusqlite::Result<_>>()?
            };
            tx.execute(
                "UPDATE threads SET woke_at = snoozed_until, snoozed_until = NULL
                 WHERE snoozed_until IS NOT NULL AND snoozed_until <= ?1",
                [now],
            )?;
            threading::recompute_threads(tx, &due)?;
            Ok(due)
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::ops::{OpKind, OpPayload};
    use crate::rules::RuleHit;
    use crate::testutil::*;
    use crate::types::*;

    /// A thread with an incoming message in the inbox and our reply in Sent.
    fn conversation(store: &crate::Store, acc: &TestAccount) -> (Id, Id, Id) {
        let a = msg(1, "Frage", "anna@example.org", 1_000).with_id("q@x");
        let mut b = msg(1, "Re: Frage", "acc@example.org", 2_000)
            .with_id("a@x")
            .reply_to_ids("q@x", &["q@x"]);
        b.flags.seen = true;
        let r1 = store.messages_upsert(acc.inbox, &[a]).unwrap();
        let r2 = store.messages_upsert(acc.sent, &[b]).unwrap();
        assert_eq!(r1.inserted[0].thread_id, r2.inserted[0].thread_id);
        (
            r1.inserted[0].thread_id,
            r1.inserted[0].id,
            r2.inserted[0].id,
        )
    }

    fn folder_of(store: &crate::Store, message_id: Id) -> Id {
        store.message_get(message_id).unwrap().folder_id
    }

    #[test]
    fn inbox_review_rejects_changes_to_flags_or_new_replies() {
        let (store, acc) = store_with_account();
        let (tid, inbox_msg, _) = conversation(&store, &acc);
        let snapshot = store.inbox_review_snapshot(tid).unwrap();
        store
            .apply_thread_action(
                &[tid],
                &ThreadAction::SetImportant { value: true },
                Actor::User,
            )
            .unwrap();
        assert!(
            store
                .apply_reviewed_thread_action(tid, &snapshot, &ThreadAction::Trash)
                .is_err()
        );

        let snapshot = store.inbox_review_snapshot(tid).unwrap();
        let reply = msg(2, "Re: Frage", "anna@example.org", 3_000)
            .with_id("r@x")
            .reply_to_ids("a@x", &["q@x", "a@x"]);
        let new = store.messages_upsert(acc.inbox, &[reply]).unwrap().inserted[0];
        assert_eq!(new.thread_id, tid);
        assert!(
            store
                .apply_reviewed_thread_action(tid, &snapshot, &ThreadAction::Trash)
                .is_err()
        );
        assert_eq!(folder_of(&store, inbox_msg), acc.inbox);
        assert_eq!(folder_of(&store, new.id), acc.inbox);

        let snapshot = store.inbox_review_snapshot(tid).unwrap();
        let action = store
            .apply_reviewed_thread_action(tid, &snapshot, &ThreadAction::Archive)
            .unwrap();
        assert!(action.undo_id.is_some());
        assert_eq!(folder_of(&store, new.id), acc.archive);
    }

    #[test]
    fn archive_moves_only_inbox_copies_and_undo_restores() {
        let (store, acc) = store_with_account();
        let (tid, inbox_msg, sent_msg) = conversation(&store, &acc);
        let out = store
            .apply_thread_action(&[tid], &ThreadAction::Archive, Actor::Mcp)
            .unwrap();
        assert_eq!(out.messages_changed, 1);
        assert_eq!(out.op_ids.len(), 1);
        assert_eq!(folder_of(&store, inbox_msg), acc.archive);
        assert_eq!(folder_of(&store, sent_msg), acc.sent);
        let entry = store.activity_list(10).unwrap().remove(0);
        assert_eq!(entry.actor, Actor::Mcp);
        assert_eq!(entry.summary, "«Frage» archiviert");
        assert!(entry.undoable);
        assert_eq!(Some(entry.id), out.activity_id);

        store.activity_undo(entry.id, Actor::User).unwrap();
        assert_eq!(folder_of(&store, inbox_msg), acc.inbox);
        assert!(store.activity_list(10).unwrap()[0].undone);
        let ops = store.ops_list(Some(acc.id), None, 10).unwrap();
        assert_eq!(ops.len(), 0, "undo cancels the unstarted move");
        assert!(
            store.activity_undo(entry.id, Actor::User).is_err(),
            "only once"
        );
    }

    #[test]
    fn user_actions_are_undoable_but_not_listed() {
        let (store, acc) = store_with_account();
        let (tid, inbox_msg, _) = conversation(&store, &acc);
        let out = store
            .apply_thread_action(&[tid], &ThreadAction::Archive, Actor::User)
            .unwrap();
        assert_eq!(out.activity_id, None);
        let undo_id = out.undo_id.expect("undo entry");
        assert_eq!(
            out.result(),
            ActionResult {
                undo_id: Some(undo_id)
            }
        );
        assert!(store.activity_list(10).unwrap().is_empty());
        assert_eq!(folder_of(&store, inbox_msg), acc.archive);

        let undo = store.activity_undo(undo_id, Actor::User).unwrap();
        assert_eq!(undo.account_ids, vec![acc.id]);
        assert_eq!(folder_of(&store, inbox_msg), acc.inbox);
        assert!(store.activity_get(undo_id).unwrap().undone);
        assert!(store.activity_list(10).unwrap().is_empty());

        // No change, nothing to undo.
        let out = store
            .apply_thread_action(&[tid], &ThreadAction::NotSpam, Actor::User)
            .unwrap();
        assert_eq!(out.undo_id, None);

        // MCP entries carry the same id in both fields.
        let out = store
            .apply_thread_action(&[tid], &ThreadAction::Archive, Actor::Mcp)
            .unwrap();
        assert!(out.activity_id.is_some());
        assert_eq!(out.undo_id, out.activity_id);
    }

    #[test]
    fn undo_cancels_a_move_that_has_never_been_claimed() {
        let (store, acc) = store_with_account();
        let message = msg(1, "A", "a@example.org", 1_000);
        let inserted = store.messages_upsert(acc.inbox, &[message]).unwrap();
        let mid = inserted.inserted[0].id;
        let tid = inserted.inserted[0].thread_id;
        let action = store
            .apply_thread_action(
                &[tid],
                &ThreadAction::Move {
                    folder_id: acc.archive,
                },
                Actor::User,
            )
            .unwrap();

        store
            .activity_undo(action.undo_id.unwrap(), Actor::User)
            .unwrap();

        assert_eq!(folder_of(&store, mid), acc.inbox);
        assert!(store.ops_list(Some(acc.id), None, 10).unwrap().is_empty());
    }

    #[test]
    fn undo_keeps_a_move_that_has_already_been_attempted() {
        let (store, acc) = store_with_account();
        store.set_clock(Some(1_000_000));
        let inserted = store
            .messages_upsert(acc.inbox, &[msg(1, "A", "a@example.org", 1_000)])
            .unwrap();
        let tid = inserted.inserted[0].thread_id;
        let action = store
            .apply_thread_action(
                &[tid],
                &ThreadAction::Move {
                    folder_id: acc.archive,
                },
                Actor::User,
            )
            .unwrap();
        let attempted = store.ops_claim_next(acc.id).unwrap().unwrap();
        store
            .ops_mark_failed(attempted.id, "temporary", false)
            .unwrap();

        store
            .activity_undo(action.undo_id.unwrap(), Actor::User)
            .unwrap();

        let ops = store.ops_list(Some(acc.id), None, 10).unwrap();
        assert_eq!(ops.len(), 2);
        assert_eq!(ops[0].id, attempted.id);
        assert_eq!(ops[0].attempts, 1);
        assert_eq!(ops[0].status, crate::ops::OpStatus::Pending);
        assert!(
            matches!(ops[1].payload, OpPayload::Move { to_folder_id, .. } if to_folder_id == acc.inbox)
        );
    }

    #[test]
    fn undo_shrinks_a_batched_move_around_a_later_edit() {
        let (store, acc) = store_with_account();
        let first = store
            .messages_upsert(acc.inbox, &[msg(1, "A", "a@example.org", 1_000)])
            .unwrap()
            .inserted[0];
        let second = store
            .messages_upsert(acc.inbox, &[msg(2, "B", "b@example.org", 2_000)])
            .unwrap()
            .inserted[0];
        let action = store
            .apply_thread_action(
                &[first.thread_id, second.thread_id],
                &ThreadAction::Move {
                    folder_id: acc.archive,
                },
                Actor::User,
            )
            .unwrap();
        store
            .apply_thread_action(
                &[second.thread_id],
                &ThreadAction::Move {
                    folder_id: acc.custom,
                },
                Actor::User,
            )
            .unwrap();

        store
            .activity_undo(action.undo_id.unwrap(), Actor::User)
            .unwrap();

        let ops = store.ops_list(Some(acc.id), None, 10).unwrap();
        assert_eq!(ops.len(), 2);
        assert!(
            matches!(&ops[0].payload, OpPayload::Move { message_ids, to_folder_id }
            if message_ids == &vec![second.id] && *to_folder_id == acc.archive)
        );
        assert!(
            matches!(&ops[1].payload, OpPayload::Move { message_ids, to_folder_id }
            if message_ids == &vec![second.id] && *to_folder_id == acc.custom)
        );
        assert_eq!(folder_of(&store, first.id), acc.inbox);
        assert_eq!(folder_of(&store, second.id), acc.custom);
    }

    #[test]
    fn undo_keeps_the_newer_move_choice_in_a_returning_lineage() {
        let (store, acc) = store_with_account();
        let inserted = store
            .messages_upsert(acc.inbox, &[msg(1, "A", "a@example.org", 1_000)])
            .unwrap();
        let mid = inserted.inserted[0].id;
        let tid = inserted.inserted[0].thread_id;
        let first = store
            .apply_rule(
                mid,
                &RuleHit {
                    rule_id: 1,
                    rule_name: "Move and read".into(),
                    actions: vec![
                        RuleAction::MarkRead,
                        RuleAction::Move {
                            folder_id: acc.archive,
                        },
                    ],
                },
            )
            .unwrap();
        store
            .apply_thread_action(
                &[tid],
                &ThreadAction::Move {
                    folder_id: acc.inbox,
                },
                Actor::User,
            )
            .unwrap();
        store
            .apply_thread_action(
                &[tid],
                &ThreadAction::Move {
                    folder_id: acc.archive,
                },
                Actor::User,
            )
            .unwrap();

        store
            .activity_undo(first.undo_id.unwrap(), Actor::User)
            .unwrap();

        let current = store.message_get(mid).unwrap();
        assert_eq!(current.folder_id, acc.archive);
        assert!(!current.flags.seen, "unrelated flag undo still applies");
        let ops = store.ops_list(Some(acc.id), None, 10).unwrap();
        let moves: Vec<Id> = ops
            .iter()
            .filter_map(|op| match &op.payload {
                OpPayload::Move { to_folder_id, .. } => Some(*to_folder_id),
                _ => None,
            })
            .collect();
        assert_eq!(moves, vec![acc.archive, acc.inbox, acc.archive]);
    }

    #[test]
    fn user_undo_entries_are_pruned() {
        let (store, acc) = store_with_account();
        let (tid, _, _) = conversation(&store, &acc);
        store
            .apply_thread_action(&[tid], &ThreadAction::Archive, Actor::Mcp)
            .unwrap();
        let mut last = None;
        let runs = crate::activity::USER_UNDO_KEEP + 30;
        for i in 0..runs {
            let action = if i % 2 == 0 {
                ThreadAction::Star
            } else {
                ThreadAction::Unstar
            };
            last = store
                .apply_thread_action(&[tid], &action, Actor::User)
                .unwrap()
                .undo_id;
        }
        let (users, others): (i64, i64) = store
            .read(|c| {
                Ok(c.query_row(
                    "SELECT sum(actor = 'user'), sum(actor <> 'user') FROM activity",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )?)
            })
            .unwrap();
        assert_eq!(users, crate::activity::USER_UNDO_KEEP);
        assert_eq!(others, 1, "MCP entries are never pruned this way");
        assert!(store.activity_get(last.unwrap()).is_ok());
    }

    #[test]
    fn trash_spam_notspam_move() {
        let (store, acc) = store_with_account();
        let (tid, inbox_msg, sent_msg) = conversation(&store, &acc);
        store
            .apply_thread_action(&[tid], &ThreadAction::Trash, Actor::Rule)
            .unwrap();
        assert_eq!(folder_of(&store, inbox_msg), acc.trash);
        assert_eq!(folder_of(&store, sent_msg), acc.trash);
        let e = store.activity_list(1).unwrap().remove(0);
        store.activity_undo(e.id, Actor::User).unwrap();
        assert_eq!(folder_of(&store, inbox_msg), acc.inbox);
        assert_eq!(folder_of(&store, sent_msg), acc.sent);

        store
            .apply_thread_action(&[tid], &ThreadAction::Spam, Actor::Mcp)
            .unwrap();
        assert_eq!(folder_of(&store, inbox_msg), acc.spam);
        assert_eq!(folder_of(&store, sent_msg), acc.sent);
        store
            .apply_thread_action(&[tid], &ThreadAction::NotSpam, Actor::Mcp)
            .unwrap();
        assert_eq!(folder_of(&store, inbox_msg), acc.inbox);

        store
            .apply_thread_action(
                &[tid],
                &ThreadAction::Move {
                    folder_id: acc.custom,
                },
                Actor::Mcp,
            )
            .unwrap();
        assert_eq!(folder_of(&store, inbox_msg), acc.custom);
        assert_eq!(folder_of(&store, sent_msg), acc.sent);
        let summary = &store.activity_list(1).unwrap()[0].summary;
        assert_eq!(summary, "«Frage» nach «Projekte» verschoben");
        let e = store.activity_list(1).unwrap().remove(0);
        store.activity_undo(e.id, Actor::Mcp).unwrap();
        assert_eq!(folder_of(&store, inbox_msg), acc.inbox);
        assert!(
            store.activity_list(1).unwrap()[0]
                .summary
                .starts_with("Rückgängig")
        );

        let other = add_account(&store, "other@example.net");
        let err = store
            .apply_thread_action(
                &[tid],
                &ThreadAction::Move {
                    folder_id: other.inbox,
                },
                Actor::User,
            )
            .unwrap_err();
        assert!(matches!(err, crate::Error::Invalid(_)));
    }

    #[test]
    fn read_unread_star_unstar_important() {
        let (store, acc) = store_with_account();
        let (tid, inbox_msg, sent_msg) = conversation(&store, &acc);
        store
            .apply_thread_action(&[tid], &ThreadAction::MarkRead, Actor::Mcp)
            .unwrap();
        assert!(!store.thread_summary(tid).unwrap().unread);
        store
            .apply_thread_action(&[tid], &ThreadAction::MarkUnread, Actor::Mcp)
            .unwrap();
        assert!(
            !store.message_get(inbox_msg).unwrap().flags.seen,
            "latest incoming"
        );
        assert!(store.message_get(sent_msg).unwrap().flags.seen);
        store
            .apply_thread_action(&[tid], &ThreadAction::Star, Actor::Mcp)
            .unwrap();
        assert!(
            store.message_get(sent_msg).unwrap().flags.starred,
            "latest message"
        );
        assert!(store.thread_summary(tid).unwrap().starred);
        store
            .apply_thread_action(&[tid], &ThreadAction::Unstar, Actor::Mcp)
            .unwrap();
        assert!(!store.thread_summary(tid).unwrap().starred);
        store
            .apply_thread_action(
                &[tid],
                &ThreadAction::SetImportant { value: true },
                Actor::Mcp,
            )
            .unwrap();
        assert!(store.thread_summary(tid).unwrap().important);
        let ops_before = store.ops_list(Some(acc.id), None, 100).unwrap().len();

        // Undo everything, newest first.
        let entries = store.activity_list(10).unwrap();
        assert_eq!(entries.len(), 5);
        for e in &entries {
            store.activity_undo(e.id, Actor::User).unwrap();
        }
        let s = store.thread_summary(tid).unwrap();
        assert!(s.unread);
        assert!(!s.starred);
        assert!(!s.important);
        let ops = store.ops_list(Some(acc.id), None, 100).unwrap();
        assert!(ops.len() > ops_before);
        assert!(ops.iter().all(|o| o.kind() == OpKind::SetFlags));
    }

    #[test]
    fn snooze_and_undo() {
        let (store, acc) = store_with_account();
        store.set_clock(Some(5_000));
        let (tid, _, _) = conversation(&store, &acc);
        let out = store
            .apply_thread_action(&[tid], &ThreadAction::Snooze { until: 9_000 }, Actor::Mcp)
            .unwrap();
        assert!(out.op_ids.is_empty(), "local only");
        assert_eq!(
            store.thread_summary(tid).unwrap().snoozed_until,
            Some(9_000)
        );
        let e = store.activity_list(1).unwrap().remove(0);
        assert_eq!(e.summary, "«Frage» zurückgestellt");
        store.activity_undo(e.id, Actor::User).unwrap();
        assert_eq!(store.thread_summary(tid).unwrap().snoozed_until, None);
        store
            .apply_thread_action(&[tid], &ThreadAction::Snooze { until: 9_000 }, Actor::User)
            .unwrap();
        store
            .apply_thread_action(&[tid], &ThreadAction::Unsnooze, Actor::User)
            .unwrap();
        assert_eq!(store.thread_summary(tid).unwrap().snoozed_until, None);
    }

    #[test]
    fn missing_role_folder_is_an_error() {
        let store = store();
        let a = store
            .account_add(&account_input("acc@example.org"))
            .unwrap();
        let folders = store
            .folders_sync(a.id, &[folder_input("INBOX", FolderRole::Inbox)])
            .unwrap();
        let r = store
            .messages_upsert(folders[0].id, &[msg(1, "x", "a@example.org", 1)])
            .unwrap();
        let err = store
            .apply_thread_action(
                &[r.inserted[0].thread_id],
                &ThreadAction::Archive,
                Actor::User,
            )
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            "Für dieses Konto ist kein Ordner «Archiv» festgelegt."
        );
    }

    #[test]
    fn rule_applies_to_one_message_and_logs_once() {
        let (store, acc) = store_with_account();
        let (tid, inbox_msg, _) = conversation(&store, &acc);
        let hit = RuleHit {
            rule_id: 1,
            rule_name: "Fragen".into(),
            actions: vec![
                RuleAction::MarkRead,
                RuleAction::Archive,
                RuleAction::SetCategory {
                    category: Category::Receipt,
                },
            ],
        };
        let out = store.apply_rule(inbox_msg, &hit).unwrap();
        assert_eq!(out.messages_changed, 1);
        let rec = store.message_get(inbox_msg).unwrap();
        assert!(rec.flags.seen);
        assert_eq!(rec.folder_id, acc.archive);
        assert_eq!(rec.category, Category::Receipt);
        let entries = store.activity_list(10).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].actor, Actor::Rule);
        assert_eq!(
            entries[0].summary,
            "Regel «Fragen»: «Frage» als gelesen markiert, archiviert, als «Beleg» eingeordnet"
        );
        store.activity_undo(entries[0].id, Actor::User).unwrap();
        let rec = store.message_get(inbox_msg).unwrap();
        assert!(!rec.flags.seen);
        assert_eq!(rec.folder_id, acc.inbox);
        assert_eq!(rec.category, Category::Other);
        assert_eq!(store.thread_summary(tid).unwrap().category, Category::Other);
    }

    #[test]
    fn delete_forever_only_for_user_and_junk() {
        let (store, acc) = store_with_account();
        let (tid, inbox_msg, _) = conversation(&store, &acc);
        assert!(store.threads_delete_forever(&[tid], Actor::Mcp).is_err());
        let out = store.threads_delete_forever(&[tid], Actor::User).unwrap();
        assert_eq!(out.messages_changed, 0, "nothing in trash yet");
        store
            .apply_thread_action(&[tid], &ThreadAction::Trash, Actor::User)
            .unwrap();
        let out = store.threads_delete_forever(&[tid], Actor::User).unwrap();
        assert_eq!(out.messages_changed, 2);
        assert!(store.message_get(inbox_msg).is_err());
        assert!(store.thread_summary(tid).is_err());
        let ops = store.ops_list(Some(acc.id), None, 10).unwrap();
        assert!(ops.iter().any(|o| o.kind() == OpKind::Delete));
    }
}
