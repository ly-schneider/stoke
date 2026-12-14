//! Writing server state into the store: message batches, bodies, vanished messages, remote
//! flag changes. Messages with unfinished ops keep their local state for the fields those ops
//! touch, so a sync that races the ops queue never reverts what the user just did.

use std::collections::HashSet;

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::accounts::{account_email, folder_get};
use crate::contacts;
use crate::drafts;
use crate::error::Result;
use crate::ops::mask;
use crate::store::Store;
use crate::threading::{self, ThreadKeys};
use crate::triage::{Decider, TriageState};
use crate::types::{Address, Category, FolderRole, Id, MessageFlags, UnixMs};
use crate::util::{
    html_to_text, make_snippet, normalize_email, parse_message_id, parse_message_ids,
    strip_subject_prefixes,
};

const SNIPPET_CHARS: usize = 200;

/// Served by the partial index `messages_missing_body` (schema V2); a test checks the plan.
pub(crate) const MISSING_BODY_SQL: &str =
    "SELECT m.id, m.account_id, m.remote_folder_id, f.path, m.uid
     FROM messages m JOIN folders f ON f.id = m.remote_folder_id
     WHERE m.account_id = ?1 AND m.uid IS NOT NULL AND m.has_body = 0
     ORDER BY m.seen, m.date DESC LIMIT ?2";

/// The headers the store keeps. Pass raw header values; the store parses Message-IDs.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageHeaders {
    pub message_id: Option<String>,
    pub in_reply_to: Option<String>,
    pub references: Option<String>,
    pub list_unsubscribe: Option<String>,
    pub list_unsubscribe_post: Option<String>,
    pub list_id: Option<String>,
    /// Only the header added by the receiving server; it decides `senderVerified`.
    pub authentication_results: Option<String>,
    pub auto_submitted: Option<String>,
    pub precedence: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentInput {
    /// IMAP body section ("2", "1.3") for fetching the part later.
    pub part_id: Option<String>,
    pub filename: String,
    pub mime: String,
    pub size: i64,
    pub inline: bool,
    pub content_id: Option<String>,
}

/// Raw bodies as fetched. HTML is stored unsanitised; sanitising happens on display.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BodyInput {
    pub html: Option<String>,
    pub text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingHtmlSnippet {
    pub message_id: Id,
    pub fetched_at: UnixMs,
    pub html: String,
}

/// One message as fetched from a folder. `None` in an optional field means "not fetched":
/// on update the stored value is kept.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IncomingMessage {
    pub uid: u32,
    pub flags: MessageFlags,
    pub modseq: Option<i64>,
    /// The Date header, or the internal date when it is missing or unparsable.
    pub date: UnixMs,
    pub internal_date: Option<UnixMs>,
    pub size: Option<i64>,
    pub subject: String,
    pub from: Address,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub bcc: Vec<Address>,
    pub reply_to: Option<Address>,
    pub headers: MessageHeaders,
    pub snippet: Option<String>,
    pub attachments: Option<Vec<AttachmentInput>>,
    pub category: Option<Category>,
    pub important: Option<bool>,
    pub body: Option<BodyInput>,
    /// Whether the MIME structure holds a `text/calendar` part; `None` when it is unknown.
    pub has_calendar_part: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsertedMessage {
    pub id: Id,
    pub uid: u32,
    pub thread_id: Id,
    /// First copy of this Message-ID in the account (not a second folder copy). Run the
    /// ingest pipeline (rules, AI, notifications) only for these.
    pub first_copy: bool,
    pub arrived_new: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IngestReport {
    pub account_id: Id,
    pub inserted: Vec<InsertedMessage>,
    pub updated: usize,
    /// Every thread whose aggregates changed.
    pub thread_ids: Vec<Id>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteFlags {
    pub uid: u32,
    pub flags: MessageFlags,
    pub modseq: Option<i64>,
}

/// Where a message is on the server, for draining ops and fetching bodies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageLocation {
    pub message_id: Id,
    pub account_id: Id,
    pub folder_id: Id,
    pub folder_path: String,
    /// `None` while the server location is unknown (a move without COPYUID); skip it.
    pub uid: Option<u32>,
}

/// Inputs to `rules::evaluate` for one stored message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageFacts {
    pub message_id: Id,
    pub account_id: Id,
    pub from: Address,
    /// To and Cc.
    pub to: Vec<Address>,
    pub subject: String,
    pub list_id: Option<String>,
    pub has_attachment: bool,
    pub category: Category,
}

fn addresses_json(list: &[Address]) -> Result<String> {
    Ok(serde_json::to_string(list)?)
}

fn has_real_attachments(list: &[AttachmentInput]) -> bool {
    list.iter().any(|a| !a.inline)
}

fn pending_mask(conn: &Connection, message_id: Id) -> Result<i64> {
    let mut stmt = conn.prepare_cached("SELECT mask FROM op_targets WHERE message_id = ?1")?;
    let rows = stmt.query_map([message_id], |r| r.get::<_, i64>(0))?;
    let mut m = 0;
    for r in rows {
        m |= r?;
    }
    Ok(m)
}

struct LocalFlags {
    seen: bool,
    starred: bool,
    answered: bool,
    draft: bool,
}

fn merge_flags(local: &LocalFlags, remote: &MessageFlags, pending: i64) -> MessageFlags {
    let pick = |bit: i64, l: bool, r: bool| if pending & bit != 0 { l } else { r };
    MessageFlags {
        seen: pick(mask::SEEN, local.seen, remote.seen),
        starred: pick(mask::STARRED, local.starred, remote.starred),
        answered: pick(mask::ANSWERED, local.answered, remote.answered),
        draft: pick(mask::DRAFT, local.draft, remote.draft),
    }
}

struct FolderCtx {
    folder_id: Id,
    account_id: Id,
    role: FolderRole,
    account_email: String,
    /// The folder has never finished a sync, so everything in it was already there.
    first_sync: bool,
    /// UIDNEXT at the end of the last completed sync.
    uidnext: Option<u32>,
    recovery_active: bool,
    recovery_synced_at: Option<i64>,
}

struct TriageHeaders {
    auto_submitted: Option<String>,
    precedence: Option<String>,
    has_calendar: Option<bool>,
}

fn triage_headers(msg: &IncomingMessage) -> TriageHeaders {
    TriageHeaders {
        auto_submitted: msg.headers.auto_submitted.clone(),
        precedence: msg.headers.precedence.clone(),
        has_calendar: msg.has_calendar_part,
    }
}

impl Store {
    /// Inserts or updates a batch of messages from one folder in one transaction: thread
    /// assignment, contacts, search index, aggregates and draft links included.
    pub fn messages_upsert(
        &self,
        folder_id: Id,
        batch: &[IncomingMessage],
    ) -> Result<IngestReport> {
        let now = self.now();
        self.write(|tx| {
            let folder = folder_get(tx, folder_id)?;
            let (first_sync, uidnext, recovery_active, recovery_synced_at): (
                bool,
                Option<u32>,
                bool,
                Option<i64>,
            ) = tx
                .prepare_cached(
                    "SELECT f.synced_at IS NULL, f.uidnext, r.folder_id IS NOT NULL, r.synced_at FROM folders f
                     LEFT JOIN folder_uid_recovery r ON r.folder_id = f.id WHERE f.id = ?1",
                )?
                .query_row([folder_id], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })?;
            let ctx = FolderCtx {
                folder_id,
                account_id: folder.account_id,
                role: folder.role,
                account_email: normalize_email(&account_email(tx, folder.account_id)?),
                first_sync,
                uidnext,
                recovery_active,
                recovery_synced_at,
            };
            let mut report = IngestReport {
                account_id: ctx.account_id,
                ..IngestReport::default()
            };
            let mut touched = Vec::with_capacity(batch.len());
            for msg in batch {
                let existing: Option<(Id, Id)> = tx
                    .prepare_cached(
                        "SELECT id, thread_id FROM messages WHERE remote_folder_id = ?1 AND uid = ?2",
                    )?
                    .query_row(params![folder_id, msg.uid], |r| Ok((r.get(0)?, r.get(1)?)))
                    .optional()?;
                let existing = match existing {
                    Some(e) => Some(e),
                    None => adopt_orphan(tx, &ctx, msg)?,
                };
                if let Some((id, thread_id)) = existing {
                    update_message(tx, &ctx, id, msg, now)?;
                    touched.push(thread_id);
                    report.updated += 1;
                } else {
                    let inserted = insert_message(tx, &ctx, msg, now)?;
                    touched.push(inserted.thread_id);
                    report.inserted.push(inserted);
                }
            }
            threading::recompute_threads(tx, &touched)?;
            // A later message in the batch may have merged an earlier thread away.
            let mut current = tx.prepare_cached("SELECT thread_id FROM messages WHERE id = ?1")?;
            for m in &mut report.inserted {
                m.thread_id = current.query_row([m.id], |r| r.get(0))?;
            }
            let mut exists = tx.prepare_cached("SELECT EXISTS (SELECT 1 FROM threads WHERE id = ?1)")?;
            let mut seen = HashSet::new();
            let mut thread_ids = Vec::with_capacity(touched.len());
            for t in touched {
                if seen.insert(t) && exists.query_row([t], |r| r.get::<_, bool>(0))? {
                    thread_ids.push(t);
                }
            }
            report.thread_ids = thread_ids;
            Ok(report)
        })
    }

    /// Removes messages that vanished from the server folder. Returns the affected threads.
    pub fn messages_remove_uids(&self, folder_id: Id, uids: &[u32]) -> Result<Vec<Id>> {
        self.write(|tx| {
            let mut ids = Vec::with_capacity(uids.len());
            let mut stmt = tx.prepare_cached(
                "SELECT id FROM messages WHERE remote_folder_id = ?1 AND uid = ?2",
            )?;
            for uid in uids {
                if let Some(id) = stmt
                    .query_row(params![folder_id, uid], |r| r.get::<_, Id>(0))
                    .optional()?
                {
                    ids.push(id);
                }
            }
            delete_messages(tx, &ids)
        })
    }

    /// Applies flag changes reported by the server (FETCH FLAGS, CONDSTORE). Flags with an
    /// unfinished local op keep their local value. Returns the affected threads.
    pub fn messages_apply_remote_flags(
        &self,
        folder_id: Id,
        updates: &[RemoteFlags],
    ) -> Result<Vec<Id>> {
        self.write(|tx| {
            let mut touched = Vec::new();
            for u in updates {
                let row = tx
                    .prepare_cached(
                        "SELECT id, thread_id, seen, starred, answered, draft FROM messages
                         WHERE remote_folder_id = ?1 AND uid = ?2",
                    )?
                    .query_row(params![folder_id, u.uid], |r| {
                        Ok((
                            r.get::<_, Id>(0)?,
                            r.get::<_, Id>(1)?,
                            LocalFlags {
                                seen: r.get(2)?,
                                starred: r.get(3)?,
                                answered: r.get(4)?,
                                draft: r.get(5)?,
                            },
                        ))
                    })
                    .optional()?;
                let Some((id, thread_id, local)) = row else {
                    continue;
                };
                let flags = merge_flags(&local, &u.flags, pending_mask(tx, id)?);
                let changed = flags.seen != local.seen
                    || flags.starred != local.starred
                    || flags.answered != local.answered
                    || flags.draft != local.draft;
                tx.prepare_cached(
                    "UPDATE messages SET seen = ?2, starred = ?3, answered = ?4, draft = ?5,
                       modseq = coalesce(?6, modseq) WHERE id = ?1",
                )?
                .execute(params![
                    id,
                    flags.seen,
                    flags.starred,
                    flags.answered,
                    flags.draft,
                    u.modseq
                ])?;
                if changed {
                    touched.push(thread_id);
                }
            }
            threading::recompute_threads(tx, &touched)?;
            touched.sort_unstable();
            touched.dedup();
            Ok(touched)
        })
    }

    /// Stores the raw bodies of a message, indexes the text for search and fills the snippet
    /// if it was empty.
    pub fn message_store_body(&self, message_id: Id, body: &BodyInput) -> Result<()> {
        let now = self.now();
        self.write(|tx| store_body(tx, message_id, body, now, None))
    }

    /// Stores a body with a preview already extracted from what the HTML renderer shows.
    pub fn message_store_body_with_preview(
        &self,
        message_id: Id,
        body: &BodyInput,
        preview: &str,
    ) -> Result<()> {
        let now = self.now();
        self.write(|tx| store_body(tx, message_id, body, now, Some(preview)))
    }

    /// Cached HTML bodies whose snippet still needs the privacy extractor.
    pub fn message_html_snippets_pending(&self, limit: u32) -> Result<Vec<PendingHtmlSnippet>> {
        self.read(|conn| {
            let mut stmt = conn.prepare_cached(
                "SELECT m.id, b.fetched_at, b.html FROM messages m
                 JOIN message_bodies b ON b.message_id = m.id
                 WHERE m.snippet_pending = 1 AND b.html IS NOT NULL
                 ORDER BY m.id LIMIT ?1",
            )?;
            let rows = stmt.query_map([limit], |row| {
                Ok(PendingHtmlSnippet {
                    message_id: row.get(0)?,
                    fetched_at: row.get(1)?,
                    html: row.get(2)?,
                })
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// Saves a repaired preview only if the cached body is still the one inspected.
    pub fn message_set_html_snippet(
        &self,
        pending: &PendingHtmlSnippet,
        preview: &str,
    ) -> Result<bool> {
        self.write(|tx| {
            let thread_id: Option<Id> = tx
                .prepare_cached(
                    "UPDATE messages SET snippet = ?4, snippet_pending = 0
                     WHERE id = ?1 AND snippet_pending = 1
                       AND EXISTS (SELECT 1 FROM message_bodies b WHERE b.message_id = ?1
                                   AND b.fetched_at = ?2 AND b.html = ?3)
                     RETURNING thread_id",
                )?
                .query_row(
                    params![
                        pending.message_id,
                        pending.fetched_at,
                        pending.html,
                        make_snippet(preview, SNIPPET_CHARS)
                    ],
                    |row| row.get(0),
                )
                .optional()?;
            if let Some(thread_id) = thread_id {
                threading::recompute_thread(tx, thread_id)?;
                Ok(true)
            } else {
                Ok(false)
            }
        })
    }

    /// UIDs in this folder (server side) that the store knows, ascending.
    pub fn folder_uids(&self, folder_id: Id) -> Result<Vec<u32>> {
        self.read(|c| {
            let mut stmt = c.prepare_cached(
                "SELECT uid FROM messages WHERE remote_folder_id = ?1 AND uid IS NOT NULL ORDER BY uid",
            )?;
            let rows = stmt.query_map([folder_id], |r| r.get(0))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn message_id_for_uid(&self, folder_id: Id, uid: u32) -> Result<Option<Id>> {
        self.read(|c| {
            Ok(c.prepare_cached(
                "SELECT id FROM messages WHERE remote_folder_id = ?1 AND uid = ?2",
            )?
            .query_row(params![folder_id, uid], |r| r.get(0))
            .optional()?)
        })
    }

    /// UIDs in this server folder whose messages have unfinished ops.
    pub fn folder_pending_uids(&self, folder_id: Id) -> Result<Vec<u32>> {
        self.read(|c| {
            let mut stmt = c.prepare_cached(
                "SELECT DISTINCT m.uid FROM messages m JOIN op_targets t ON t.message_id = m.id
                 WHERE m.remote_folder_id = ?1 AND m.uid IS NOT NULL ORDER BY m.uid",
            )?;
            let rows = stmt.query_map([folder_id], |r| r.get(0))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn message_has_pending_ops(&self, message_id: Id) -> Result<bool> {
        self.read(|c| Ok(pending_mask(c, message_id)? != 0))
    }

    /// Server locations of messages, for draining ops. Missing ids are skipped.
    pub fn message_locations(&self, message_ids: &[Id]) -> Result<Vec<MessageLocation>> {
        self.read(|c| message_locations(c, message_ids))
    }

    /// Messages without a stored body, unread first, then newest first.
    pub fn messages_missing_body(
        &self,
        account_id: Id,
        limit: u32,
    ) -> Result<Vec<MessageLocation>> {
        self.read(|c| {
            let mut stmt = c.prepare_cached(MISSING_BODY_SQL)?;
            let rows = stmt.query_map(params![account_id, limit], location_from_row)?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn message_facts(&self, message_id: Id) -> Result<MessageFacts> {
        self.read(|c| message_facts(c, message_id))
    }

    /// Category from the heuristics or the AI. Not logged.
    pub fn message_set_category(&self, message_id: Id, category: Category) -> Result<()> {
        self.write(|tx| set_message_column(tx, message_id, "category", &category))
    }

    /// Importance from the AI. Not logged.
    pub fn message_set_importance(&self, message_id: Id, important: bool) -> Result<()> {
        self.write(|tx| set_message_column(tx, message_id, "important", &important))
    }

    pub fn message_set_summary(&self, message_id: Id, summary: Option<&str>) -> Result<()> {
        self.write(|tx| {
            let n = tx.execute(
                "UPDATE messages SET summary = ?2 WHERE id = ?1",
                params![message_id, summary],
            )?;
            if n == 0 {
                return Err(crate::Error::not_found("Nachricht", message_id));
            }
            Ok(())
        })
    }
}

fn set_message_column(
    conn: &Connection,
    message_id: Id,
    column: &str,
    value: &dyn rusqlite::ToSql,
) -> Result<()> {
    let sql = format!("UPDATE messages SET {column} = ?2 WHERE id = ?1");
    let n = conn
        .prepare_cached(&sql)?
        .execute(params![message_id, value])?;
    if n == 0 {
        return Err(crate::Error::not_found("Nachricht", message_id));
    }
    let threads = threading::threads_of_messages(conn, &[message_id])?;
    threading::recompute_threads(conn, &threads)
}

fn location_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<MessageLocation> {
    Ok(MessageLocation {
        message_id: r.get(0)?,
        account_id: r.get(1)?,
        folder_id: r.get(2)?,
        folder_path: r.get(3)?,
        uid: r.get(4)?,
    })
}

pub(crate) fn message_locations(
    conn: &Connection,
    message_ids: &[Id],
) -> Result<Vec<MessageLocation>> {
    let mut stmt = conn.prepare_cached(
        "SELECT m.id, m.account_id, m.remote_folder_id, f.path, m.uid
         FROM messages m JOIN folders f ON f.id = m.remote_folder_id WHERE m.id = ?1",
    )?;
    let mut out = Vec::with_capacity(message_ids.len());
    for id in message_ids {
        if let Some(loc) = stmt.query_row([id], location_from_row).optional()? {
            out.push(loc);
        }
    }
    Ok(out)
}

pub(crate) fn message_facts(conn: &Connection, message_id: Id) -> Result<MessageFacts> {
    use crate::error::OrNotFound;
    conn.prepare_cached(
        "SELECT account_id, from_name, from_email, to_json, cc_json, subject, list_id,
                has_attachments, category
         FROM messages WHERE id = ?1",
    )?
    .query_row([message_id], |r| {
        let to: String = r.get(3)?;
        let cc: String = r.get(4)?;
        let mut all: Vec<Address> = serde_json::from_str(&to).unwrap_or_default();
        all.extend(serde_json::from_str::<Vec<Address>>(&cc).unwrap_or_default());
        Ok(MessageFacts {
            message_id,
            account_id: r.get(0)?,
            from: Address {
                name: r.get(1)?,
                email: r.get(2)?,
            },
            to: all,
            subject: r.get(5)?,
            list_id: r.get(6)?,
            has_attachment: r.get(7)?,
            category: r.get(8)?,
        })
    })
    .or_not_found("Nachricht", message_id)
}

/// A message moved without a known new UID waits in its target folder with `uid = NULL`.
/// When the same Message-ID shows up there, the waiting row takes the UID instead of a
/// duplicate being inserted.
fn adopt_orphan(
    conn: &Connection,
    ctx: &FolderCtx,
    msg: &IncomingMessage,
) -> Result<Option<(Id, Id)>> {
    let Some(mid) = msg.headers.message_id.as_deref().and_then(parse_message_id) else {
        return Ok(None);
    };
    let found = if ctx.recovery_active {
        let recovery: Vec<(Id, Id)> = {
            let mut stmt = conn.prepare_cached(
                "SELECT m.id, m.thread_id FROM folder_uid_recovery_messages r
                 JOIN messages m ON m.id = r.message_id
                 WHERE r.folder_id = ?1 AND m.message_id = ?2 AND m.uid IS NULL LIMIT 2",
            )?;
            let rows =
                stmt.query_map(params![ctx.folder_id, mid], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        match recovery.as_slice() {
            [one] => Some(*one),
            [] => unique_orphan(conn, ctx, &mid, true)?,
            _ => None,
        }
    } else {
        unique_orphan(conn, ctx, &mid, false)?
    };
    if let Some((id, _)) = found {
        conn.prepare_cached("UPDATE messages SET uid = ?2 WHERE id = ?1")?
            .execute(params![id, msg.uid])?;
        conn.prepare_cached(
            "DELETE FROM folder_uid_recovery_messages WHERE folder_id = ?1 AND message_id = ?2",
        )?
        .execute(params![ctx.folder_id, id])?;
    }
    Ok(found)
}

fn unique_orphan(
    conn: &Connection,
    ctx: &FolderCtx,
    mid: &str,
    recovery_active: bool,
) -> Result<Option<(Id, Id)>> {
    let sql = if recovery_active {
        "SELECT id, thread_id FROM messages
         WHERE account_id = ?1 AND message_id = ?2 AND remote_folder_id = ?3 AND uid IS NULL
           AND NOT EXISTS (SELECT 1 FROM folder_uid_recovery_messages r WHERE r.message_id = messages.id)
         LIMIT 2"
    } else {
        "SELECT id, thread_id FROM messages
         WHERE account_id = ?1 AND message_id = ?2 AND remote_folder_id = ?3 AND uid IS NULL
         LIMIT 2"
    };
    let mut stmt = conn.prepare_cached(sql)?;
    let rows = stmt.query_map(params![ctx.account_id, mid, ctx.folder_id], |r| {
        Ok((r.get(0)?, r.get(1)?))
    })?;
    let matches = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(match matches.as_slice() {
        [one] => Some(*one),
        _ => None,
    })
}

fn update_message(
    conn: &Connection,
    ctx: &FolderCtx,
    id: Id,
    msg: &IncomingMessage,
    now: i64,
) -> Result<()> {
    let extra = triage_headers(msg);
    let (local, folder_id): (LocalFlags, Id) = conn
        .prepare_cached(
            "SELECT seen, starred, answered, draft, folder_id FROM messages WHERE id = ?1",
        )?
        .query_row([id], |r| {
            Ok((
                LocalFlags {
                    seen: r.get(0)?,
                    starred: r.get(1)?,
                    answered: r.get(2)?,
                    draft: r.get(3)?,
                },
                r.get(4)?,
            ))
        })?;
    let pending = pending_mask(conn, id)?;
    let flags = merge_flags(&local, &msg.flags, pending);
    // Without a pending op the local folder must match the server; heal any drift.
    let folder_id = if pending & mask::LOCATION == 0 {
        ctx.folder_id
    } else {
        folder_id
    };
    conn.prepare_cached(
        "UPDATE messages SET folder_id = ?2, seen = ?3, starred = ?4, answered = ?5, draft = ?6,
           modseq = coalesce(?7, modseq), size = coalesce(?8, size),
           list_unsubscribe = coalesce(?9, list_unsubscribe),
           list_unsubscribe_post = coalesce(?10, list_unsubscribe_post),
           list_id = coalesce(?11, list_id), auth_results = coalesce(?12, auth_results),
           snippet = coalesce(?13, snippet),
           category = CASE WHEN ?14 IS NOT NULL AND coalesce(category_by, 'heuristic') = 'heuristic'
                      THEN ?14 ELSE category END,
           category_by = CASE WHEN ?14 IS NOT NULL AND category_by IS NULL
                         THEN 'heuristic' ELSE category_by END,
           important = CASE WHEN ?15 IS NOT NULL AND coalesce(importance_by, 'heuristic') = 'heuristic'
                       THEN ?15 ELSE important END,
           importance_by = CASE WHEN ?15 IS NOT NULL AND importance_by IS NULL
                           THEN 'heuristic' ELSE importance_by END,
           auto_submitted = coalesce(?16, auto_submitted), precedence = coalesce(?17, precedence),
           has_calendar = coalesce(?18, has_calendar)
         WHERE id = ?1",
    )?
    .execute(params![
        id,
        folder_id,
        flags.seen,
        flags.starred,
        flags.answered,
        flags.draft,
        msg.modseq,
        msg.size,
        msg.headers.list_unsubscribe,
        msg.headers.list_unsubscribe_post,
        msg.headers.list_id,
        msg.headers.authentication_results,
        msg.snippet
            .as_deref()
            .map(|s| make_snippet(s, SNIPPET_CHARS)),
        msg.category,
        msg.important,
        extra.auto_submitted,
        extra.precedence,
        extra.has_calendar,
    ])?;
    if let Some(list) = &msg.attachments {
        replace_attachments(conn, id, list)?;
        conn.prepare_cached("UPDATE messages SET has_attachments = ?2 WHERE id = ?1")?
            .execute(params![id, has_real_attachments(list)])?;
    }
    if let Some(body) = &msg.body {
        store_body(conn, id, body, now, None)?;
    }
    Ok(())
}

fn insert_message(
    conn: &Connection,
    ctx: &FolderCtx,
    msg: &IncomingMessage,
    now: i64,
) -> Result<InsertedMessage> {
    let message_id = msg.headers.message_id.as_deref().and_then(parse_message_id);
    let in_reply_to = msg
        .headers
        .in_reply_to
        .as_deref()
        .and_then(parse_message_id);
    let refs = msg
        .headers
        .references
        .as_deref()
        .map(parse_message_ids)
        .unwrap_or_default();
    let (_, had_prefix) = strip_subject_prefixes(&msg.subject);
    let from_email = normalize_email(&msg.from.email);
    let outgoing =
        ctx.role == FolderRole::Sent || (!from_email.is_empty() && from_email == ctx.account_email);

    let first_copy = match &message_id {
        Some(mid) => !conn
            .prepare_cached(
                "SELECT EXISTS (SELECT 1 FROM messages WHERE account_id = ?1 AND message_id = ?2)",
            )?
            .query_row(params![ctx.account_id, mid], |r| r.get::<_, bool>(0))?,
        None => true,
    };

    let thread_id = threading::assign_thread(
        conn,
        &ThreadKeys {
            account_id: ctx.account_id,
            message_id: message_id.as_deref(),
            in_reply_to: in_reply_to.as_deref(),
            refs: &refs,
            subject: &msg.subject,
            is_reply: had_prefix || in_reply_to.is_some() || !refs.is_empty(),
            date: msg.date,
        },
    )?;

    let snippet = match (&msg.snippet, &msg.body) {
        (Some(s), _) => make_snippet(s, SNIPPET_CHARS),
        (None, Some(b)) => snippet_from_body(b),
        (None, None) => String::new(),
    };
    let has_attachments = msg.attachments.as_deref().is_some_and(has_real_attachments);
    let extra = triage_headers(msg);
    let received_at = msg.internal_date.unwrap_or(msg.date);
    let recovery_historical = ctx.recovery_active
        && ctx
            .recovery_synced_at
            .is_some_and(|synced_at| received_at <= synced_at);
    let arrived_new = if ctx.recovery_active {
        ctx.recovery_synced_at
            .is_some_and(|synced_at| received_at > synced_at)
    } else {
        !ctx.first_sync && ctx.uidnext.is_some_and(|next| msg.uid >= next)
    };
    let triage = if !first_copy
        || outgoing
        || recovery_historical
        || matches!(ctx.role, FolderRole::Sent | FolderRole::Drafts)
    {
        TriageState::Skipped
    } else {
        TriageState::Pending
    };
    conn.prepare_cached(
        "INSERT INTO messages (account_id, folder_id, remote_folder_id, uid, thread_id, message_id,
           in_reply_to, refs, subject, from_name, from_email, to_json, cc_json, bcc_json,
           reply_to_json, date, internal_date, size, modseq, seen, starred, answered, draft,
           outgoing, snippet, has_attachments, list_unsubscribe, list_unsubscribe_post, list_id,
           auth_results, category, important, created_at, auto_submitted, precedence,
           has_calendar, arrived_new, triage, category_by, importance_by)
         VALUES (?1, ?2, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
           ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28, ?29, ?30, ?31, ?32, ?33, ?34,
           ?35, ?36, ?37, ?38, ?39)",
    )?
    .execute(params![
        ctx.account_id,
        ctx.folder_id,
        msg.uid,
        thread_id,
        message_id,
        in_reply_to,
        refs.join(" "),
        msg.subject,
        msg.from.name.as_deref().filter(|n| !n.trim().is_empty()),
        from_email,
        addresses_json(&msg.to)?,
        addresses_json(&msg.cc)?,
        addresses_json(&msg.bcc)?,
        msg.reply_to
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?,
        msg.date,
        msg.internal_date,
        msg.size,
        msg.modseq,
        msg.flags.seen,
        msg.flags.starred,
        msg.flags.answered,
        msg.flags.draft,
        outgoing,
        snippet,
        has_attachments,
        msg.headers.list_unsubscribe,
        msg.headers.list_unsubscribe_post,
        msg.headers.list_id,
        msg.headers.authentication_results,
        msg.category.unwrap_or_default(),
        msg.important.unwrap_or(false),
        now,
        extra.auto_submitted,
        extra.precedence,
        extra.has_calendar.unwrap_or(false),
        arrived_new,
        triage,
        msg.category.map(|_| Decider::Heuristic),
        msg.important.map(|_| Decider::Heuristic),
    ])?;
    let id = conn.last_insert_rowid();

    index_message(conn, id, None)?;
    if let Some(list) = &msg.attachments {
        replace_attachments(conn, id, list)?;
    }
    if let Some(body) = &msg.body {
        store_body(conn, id, body, now, None)?;
    }
    let list_mail = msg.headers.list_id.is_some() || msg.headers.list_unsubscribe.is_some();
    contacts::record_message(
        conn,
        ctx.account_id,
        id,
        message_id.as_deref(),
        msg,
        outgoing,
        list_mail,
    )?;
    if ctx.role == FolderRole::Drafts {
        drafts::link_server_draft(conn, ctx.account_id, id, msg, message_id.as_deref(), now)?;
    }
    Ok(InsertedMessage {
        id,
        uid: msg.uid,
        thread_id,
        first_copy,
        arrived_new,
    })
}

fn snippet_from_body(body: &BodyInput) -> String {
    if body
        .html
        .as_deref()
        .is_some_and(|html| !html.trim().is_empty())
    {
        return String::new();
    }
    body.text
        .as_deref()
        .filter(|text| !text.trim().is_empty())
        .map(|text| make_snippet(text, SNIPPET_CHARS))
        .unwrap_or_default()
}

fn replace_attachments(conn: &Connection, message_id: Id, list: &[AttachmentInput]) -> Result<()> {
    conn.prepare_cached("DELETE FROM attachments WHERE message_id = ?1")?
        .execute([message_id])?;
    let mut stmt = conn.prepare_cached(
        "INSERT INTO attachments (message_id, part_id, filename, mime, size, inline, content_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
    )?;
    for a in list {
        stmt.execute(params![
            message_id,
            a.part_id,
            a.filename,
            a.mime,
            a.size,
            a.inline,
            a.content_id.as_deref().map(|c| c.trim_matches(['<', '>']))
        ])?;
    }
    Ok(())
}

/// (Re)writes the search index row of a message; `body_text` `None` keeps the body column empty.
fn index_message(conn: &Connection, id: Id, body_text: Option<&str>) -> Result<()> {
    let (subject, from_name, from_email, to, cc): (String, Option<String>, String, String, String) =
        conn.prepare_cached(
            "SELECT subject, from_name, from_email, to_json, cc_json FROM messages WHERE id = ?1",
        )?
        .query_row([id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?;
    let sender = format!("{} {}", from_name.unwrap_or_default(), from_email);
    let mut recipients = String::new();
    for json in [&to, &cc] {
        for a in serde_json::from_str::<Vec<Address>>(json).unwrap_or_default() {
            recipients.push_str(a.name.as_deref().unwrap_or(""));
            recipients.push(' ');
            recipients.push_str(&a.email);
            recipients.push(' ');
        }
    }
    conn.prepare_cached("DELETE FROM messages_fts WHERE rowid = ?1")?
        .execute([id])?;
    conn.prepare_cached(
        "INSERT INTO messages_fts (rowid, subject, sender, recipients, body) VALUES (?1, ?2, ?3, ?4, ?5)",
    )?
    .execute(params![id, subject, sender, recipients, body_text.unwrap_or("")])?;
    Ok(())
}

pub(crate) fn store_body(
    conn: &Connection,
    message_id: Id,
    body: &BodyInput,
    now: i64,
    safe_preview: Option<&str>,
) -> Result<()> {
    let (snippet, thread_id): (String, Id) = conn
        .prepare_cached("SELECT snippet, thread_id FROM messages WHERE id = ?1")?
        .query_row([message_id], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => {
                crate::Error::not_found("Nachricht", message_id)
            }
            e => e.into(),
        })?;
    conn.prepare_cached(
        "INSERT INTO message_bodies (message_id, html, text, fetched_at) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (message_id) DO UPDATE SET html = excluded.html, text = excluded.text,
           fetched_at = excluded.fetched_at",
    )?
    .execute(params![message_id, body.html, body.text, now])?;
    let text = match (&body.text, &body.html) {
        (Some(t), _) if !t.trim().is_empty() => t.clone(),
        (_, Some(h)) => html_to_text(h),
        _ => String::new(),
    };
    index_message(conn, message_id, Some(&text))?;
    let (new_snippet, pending) = if body
        .html
        .as_deref()
        .is_some_and(|html| !html.trim().is_empty())
    {
        match safe_preview {
            Some(preview) => (make_snippet(preview, SNIPPET_CHARS), false),
            None => (String::new(), true),
        }
    } else if body
        .text
        .as_deref()
        .is_some_and(|text| !text.trim().is_empty())
    {
        (
            make_snippet(body.text.as_deref().unwrap_or_default(), SNIPPET_CHARS),
            false,
        )
    } else {
        (String::new(), false)
    };
    if snippet != new_snippet || pending {
        conn.prepare_cached(
            "UPDATE messages SET snippet = ?2, snippet_pending = ?3 WHERE id = ?1",
        )?
        .execute(params![message_id, new_snippet, pending])?;
        threading::recompute_thread(conn, thread_id)?;
    } else if snippet.is_empty() {
        conn.prepare_cached("UPDATE messages SET snippet_pending = 0 WHERE id = ?1")?
            .execute([message_id])?;
    }
    drafts::refresh_server_draft_body(conn, message_id, body)?;
    Ok(())
}

/// Deletes messages and everything hanging off them, drops drafts whose only copy they were,
/// and recomputes the affected threads. Returns the affected thread ids.
pub(crate) fn delete_messages(conn: &Connection, ids: &[Id]) -> Result<Vec<Id>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut threads = threading::threads_of_messages(conn, ids)?;
    threads.extend(drafts::on_server_copies_deleted(conn, ids)?);
    let mut stmt = conn.prepare_cached("DELETE FROM messages WHERE id = ?1")?;
    for id in ids {
        stmt.execute([id])?;
    }
    threading::recompute_threads(conn, &threads)?;
    threads.sort_unstable();
    threads.dedup();
    Ok(threads)
}

#[cfg(test)]
mod tests {
    use crate::testutil::*;
    use crate::types::*;
    use crate::{BodyInput, RemoteFlags};

    #[test]
    fn upsert_is_idempotent_and_updates_flags() {
        let (store, acc) = store_with_account();
        let m = msg(7, "Hallo", "a@example.org", 1_000);
        let r1 = store
            .messages_upsert(acc.inbox, std::slice::from_ref(&m))
            .unwrap();
        assert_eq!(r1.inserted.len(), 1);
        assert!(r1.inserted[0].first_copy);
        let mut m2 = m.clone();
        m2.flags.seen = true;
        let r2 = store.messages_upsert(acc.inbox, &[m2]).unwrap();
        assert_eq!(r2.inserted.len(), 0);
        assert_eq!(r2.updated, 1);
        let folder = store.folder_get(acc.inbox).unwrap();
        assert_eq!(folder.total_count, 1);
        assert_eq!(folder.unread_count, 0);
        assert_eq!(store.folder_uids(acc.inbox).unwrap(), vec![7]);
    }

    #[test]
    fn remote_flags_do_not_override_pending_local_change() {
        let (store, acc) = store_with_account();
        let r = store
            .messages_upsert(acc.inbox, &[msg(1, "Hallo", "a@example.org", 1_000)])
            .unwrap();
        let tid = r.inserted[0].thread_id;
        store
            .apply_thread_action(&[tid], &ThreadAction::MarkRead, Actor::User)
            .unwrap();
        assert_eq!(store.folder_pending_uids(acc.inbox).unwrap(), vec![1]);
        // Stale server state: still unseen, but now starred elsewhere.
        store
            .messages_apply_remote_flags(
                acc.inbox,
                &[RemoteFlags {
                    uid: 1,
                    flags: MessageFlags {
                        seen: false,
                        starred: true,
                        ..Default::default()
                    },
                    modseq: Some(5),
                }],
            )
            .unwrap();
        let m = &store.thread_get(tid).unwrap()[0];
        assert!(m.flags.seen, "pending markRead wins");
        assert!(m.flags.starred, "untouched flag follows the server");
        // A stale re-fetch of the envelope does not undo it either.
        store
            .messages_upsert(acc.inbox, &[msg(1, "Hallo", "a@example.org", 1_000)])
            .unwrap();
        assert!(store.thread_get(tid).unwrap()[0].flags.seen);
    }

    #[test]
    fn vanished_messages_are_removed_with_empty_threads() {
        let (store, acc) = store_with_account();
        let r = store
            .messages_upsert(
                acc.inbox,
                &[
                    msg(1, "A", "a@example.org", 1_000),
                    msg(2, "B", "b@example.org", 2_000),
                ],
            )
            .unwrap();
        let affected = store.messages_remove_uids(acc.inbox, &[1, 99]).unwrap();
        assert_eq!(affected, vec![r.inserted[0].thread_id]);
        assert!(store.thread_summary(r.inserted[0].thread_id).is_err());
        assert_eq!(store.folder_get(acc.inbox).unwrap().total_count, 1);
    }

    #[test]
    fn body_fills_snippet_and_search() {
        let (store, acc) = store_with_account();
        let mut m = msg(1, "Termin", "a@example.org", 1_000);
        m.snippet = None;
        let r = store.messages_upsert(acc.inbox, &[m]).unwrap();
        let id = r.inserted[0].id;
        assert_eq!(
            store
                .thread_summary(r.inserted[0].thread_id)
                .unwrap()
                .snippet,
            ""
        );
        assert!(store.search("Zwetschgenkuchen", 10).unwrap().is_empty());
        store
            .message_store_body_with_preview(
                id,
                &BodyInput {
                    html: Some("<p>Bringst du den <b>Zwetschgenkuchen</b> mit?</p>".into()),
                    text: None,
                },
                "Bringst du den Zwetschgenkuchen mit?",
            )
            .unwrap();
        let hits = store.search("zwetschgen", 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].snippet, "Bringst du den Zwetschgenkuchen mit?");
        let rec = store.message_get(id).unwrap();
        assert!(rec.html.as_deref().unwrap().contains("<b>"));
    }

    #[test]
    fn html_snippets_stay_blank_until_current_body_is_repaired() {
        let (store, acc) = store_with_account();
        let r = store
            .messages_upsert(acc.inbox, &[msg(1, "Fictional", "a@example.org", 1_000)])
            .unwrap();
        let id = r.inserted[0].id;
        let thread = r.inserted[0].thread_id;
        let stale = BodyInput {
            html: Some("<div style=\"display:none\">Fictional hidden phrase</div><p>Fictional old text</p>".into()),
            text: None,
        };
        store.message_store_body(id, &stale).unwrap();

        assert_eq!(store.thread_summary(thread).unwrap().snippet, "");
        assert_eq!(store.search("hidden", 10).unwrap()[0].snippet, "");
        let pending = store.message_html_snippets_pending(8).unwrap().remove(0);

        let current = BodyInput {
            html: Some("<div style=\"display:none\">Fictional newer hidden phrase</div><p>Fictional current text</p>".into()),
            text: None,
        };
        store.message_store_body(id, &current).unwrap();
        assert!(
            !store
                .message_set_html_snippet(&pending, "Fictional old text")
                .unwrap()
        );

        let pending = store.message_html_snippets_pending(8).unwrap().remove(0);
        assert!(
            store
                .message_set_html_snippet(&pending, "Fictional current text")
                .unwrap()
        );
        assert_eq!(
            store.thread_summary(thread).unwrap().snippet,
            "Fictional current text"
        );
        assert_eq!(
            store.search("hidden", 10).unwrap()[0].snippet,
            "Fictional current text"
        );
        assert!(store.search("newer", 10).unwrap().len() == 1);
    }

    #[test]
    fn whitespace_html_keeps_plain_text_preview() {
        let (store, acc) = store_with_account();
        let r = store
            .messages_upsert(acc.inbox, &[msg(1, "Fictional", "a@example.org", 1_000)])
            .unwrap();
        store
            .message_store_body(
                r.inserted[0].id,
                &BodyInput {
                    html: Some(" \n  ".into()),
                    text: Some("Fictional plain text".into()),
                },
            )
            .unwrap();
        assert_eq!(
            store
                .thread_summary(r.inserted[0].thread_id)
                .unwrap()
                .snippet,
            "Fictional plain text"
        );
        assert!(store.message_html_snippets_pending(8).unwrap().is_empty());
    }

    #[test]
    fn folder_reset_drops_server_copies() {
        let (store, acc) = store_with_account();
        store
            .messages_upsert(acc.inbox, &[msg(1, "A", "a@example.org", 1_000)])
            .unwrap();
        store.folder_reset(acc.inbox).unwrap();
        assert!(store.folder_uids(acc.inbox).unwrap().is_empty());
        assert_eq!(store.folder_get(acc.inbox).unwrap().total_count, 0);
    }
}
