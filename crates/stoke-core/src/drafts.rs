//! Local drafts and their server copies.
//!
//! A draft lives in the `drafts` table. Saving it enqueues `appendDraft`; when that op is
//! done, older server copies are deleted. Server drafts written by other mail apps are
//! mirrored into the table on ingest (`dirty = 0`), so the drafts view lists the table alone
//! and nothing appears twice. Each draft has a Message-ID (stored without angle brackets) that
//! the sync engine must put in the MIME it appends; that is how server copies are matched.
//!
//! From `ops_enqueue_send` until the mail left or the send was taken back, a draft is frozen:
//! every change to it is refused for every origin, in the same transaction that looks at the
//! queue. What leaves is what the owner saw when pressing "Senden".

use std::sync::atomic::{AtomicU64, Ordering};

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::activity::{self, Change};
use crate::error::{Error, OrNotFound, Result};
use crate::ingest::{self, BodyInput, IncomingMessage, MessageLocation};
use crate::ops::{self, OpPayload, Rollback, mask};
use crate::queries;
use crate::store::Store;
use crate::threading;
use crate::types::{
    Address, ComposeMode, Draft, DraftAttachment, DraftInput, DraftOrigin, Id, Origin,
};
use crate::util::{
    email_domain, normalize_email, parse_message_id, strip_subject_prefixes, text_to_html,
};

/// A file to attach. The app copies it somewhere stable first; the store keeps the path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewDraftAttachment {
    pub path: String,
    pub filename: String,
    pub mime: String,
    pub size: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftAttachmentRecord {
    #[serde(flatten)]
    pub attachment: DraftAttachment,
    pub path: String,
}

/// Everything needed to build the MIME message for a draft.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftRecord {
    pub draft: Draft,
    pub from: Address,
    /// Without angle brackets.
    pub message_id_header: String,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    pub attachments: Vec<DraftAttachmentRecord>,
    /// The current server copy, if one is known.
    pub server_copy: Option<MessageLocation>,
    /// Local changes not yet appended to the server.
    pub dirty: bool,
}

/// Draft state for undo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DraftSnapshot {
    pub id: Id,
    pub account_id: Id,
    pub mode: ComposeMode,
    pub source_message_id: Option<Id>,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub bcc: Vec<Address>,
    pub subject: String,
    pub body_html: String,
    pub origin: DraftOrigin,
    pub message_id_header: String,
    pub in_reply_to: Option<String>,
    pub refs: String,
    pub attachments: Vec<NewDraftAttachment>,
}

/// SQL for "a send op for this draft is waiting or running"; `{draft}` is the id expression.
fn sending_sql(draft: &str) -> String {
    format!(
        "EXISTS (SELECT 1 FROM ops WHERE kind = 'send' AND status IN ('pending', 'running')
           AND json_extract(payload, '$.draftId') = {draft})"
    )
}

pub(crate) fn is_sending(conn: &Connection, draft_id: Id) -> Result<bool> {
    Ok(conn
        .prepare_cached(&format!("SELECT {}", sending_sql("?1")))?
        .query_row([draft_id], |r| r.get(0))?)
}

/// Refuses changes to a draft that is queued for sending.
pub(crate) fn ensure_editable(conn: &Connection, draft_id: Id) -> Result<()> {
    if is_sending(conn, draft_id)? {
        return Err(Error::invalid(
            "Dieser Entwurf wird gesendet und lässt sich nicht mehr ändern. Nimm das Senden zuerst zurück.",
        ));
    }
    Ok(())
}

const DRAFT_COLS: &str = "id, account_id, mode, source_message_id, to_json, cc_json, bcc_json, \
     subject, body_html, origin, updated_at, send_at, send_error";

fn json_addrs(s: &str) -> Vec<Address> {
    serde_json::from_str(s).unwrap_or_default()
}

pub(crate) fn draft_get(conn: &Connection, id: Id) -> Result<Draft> {
    let sql = format!("SELECT {DRAFT_COLS} FROM drafts WHERE id = ?1");
    let mut draft = conn
        .prepare_cached(&sql)?
        .query_row([id], |r| {
            Ok(Draft {
                id: r.get(0)?,
                account_id: r.get(1)?,
                mode: r.get(2)?,
                source_message_id: r.get(3)?,
                to: json_addrs(&r.get::<_, String>(4)?),
                cc: json_addrs(&r.get::<_, String>(5)?),
                bcc: json_addrs(&r.get::<_, String>(6)?),
                subject: r.get(7)?,
                body_html: r.get(8)?,
                origin: r.get(9)?,
                attachments: Vec::new(),
                updated_at: r.get(10)?,
                send_at: r.get(11)?,
                send_error: r.get(12)?,
            })
        })
        .or_not_found("Entwurf", id)?;
    draft.attachments = attachment_records(conn, id)?
        .into_iter()
        .map(|a| a.attachment)
        .collect();
    Ok(draft)
}

fn attachment_records(conn: &Connection, draft_id: Id) -> Result<Vec<DraftAttachmentRecord>> {
    let mut stmt = conn.prepare_cached(
        "SELECT id, filename, mime, size, path FROM draft_attachments WHERE draft_id = ?1 ORDER BY id",
    )?;
    let rows = stmt.query_map([draft_id], |r| {
        Ok(DraftAttachmentRecord {
            attachment: DraftAttachment {
                id: r.get(0)?,
                filename: r.get(1)?,
                mime: r.get(2)?,
                size: r.get(3)?,
            },
            path: r.get(4)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn snapshot(conn: &Connection, id: Id) -> Result<DraftSnapshot> {
    let d = draft_get(conn, id)?;
    let (message_id_header, in_reply_to, refs): (String, Option<String>, String) = conn
        .prepare_cached("SELECT message_id_header, in_reply_to, refs FROM drafts WHERE id = ?1")?
        .query_row([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    let attachments = attachment_records(conn, id)?
        .into_iter()
        .map(|a| NewDraftAttachment {
            path: a.path,
            filename: a.attachment.filename,
            mime: a.attachment.mime,
            size: a.attachment.size,
        })
        .collect();
    Ok(DraftSnapshot {
        id,
        account_id: d.account_id,
        mode: d.mode,
        source_message_id: d.source_message_id,
        to: d.to,
        cc: d.cc,
        bcc: d.bcc,
        subject: d.subject,
        body_html: d.body_html,
        origin: d.origin,
        message_id_header,
        in_reply_to,
        refs,
        attachments,
    })
}

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn new_message_id(account_email: &str, now: i64) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let domain = email_domain(account_email).unwrap_or_else(|| "stoke.local".into());
    format!(
        "stoke.{now:x}.{nanos:x}.{n:x}.{}@{domain}",
        std::process::id()
    )
}

fn draft_origin(origin: Origin) -> DraftOrigin {
    match origin {
        Origin::Mcp => DraftOrigin::Mcp,
        Origin::User | Origin::Rule => DraftOrigin::User,
    }
}

fn source_thread(conn: &Connection, draft_id: Id) -> Result<Option<Id>> {
    Ok(conn
        .prepare_cached(
            "SELECT m.thread_id FROM drafts d JOIN messages m ON m.id = d.source_message_id
             WHERE d.id = ?1",
        )?
        .query_row([draft_id], |r| r.get(0))
        .optional()?
        .flatten())
}

fn label(subject: &str) -> String {
    let s = subject.trim();
    if s.is_empty() {
        "Entwurf".into()
    } else {
        format!("Entwurf «{s}»")
    }
}

/// Queues an append unless one is already waiting; skips accounts without a drafts folder.
fn queue_append(
    conn: &Connection,
    account_id: Id,
    draft_id: Id,
    origin: Origin,
    now: i64,
) -> Result<()> {
    if ops::drafts_folder(conn, account_id)?.is_none() || ops::has_pending_append(conn, draft_id)? {
        return Ok(());
    }
    ops::enqueue_plain(
        conn,
        account_id,
        &OpPayload::AppendDraft { draft_id },
        origin,
        None,
        now,
    )?;
    Ok(())
}

/// Server copies of a draft in its account's drafts folder: by Message-ID, plus the linked
/// copy (server drafts from other apps may lack a Message-ID).
fn server_copies(conn: &Connection, draft_id: Id) -> Result<Vec<(Id, Option<u32>, i64)>> {
    let (account_id, header, linked): (Id, String, Option<Id>) = conn
        .prepare_cached(
            "SELECT account_id, message_id_header, server_message_id FROM drafts WHERE id = ?1",
        )?
        .query_row([draft_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    let Some(folder) = ops::drafts_folder(conn, account_id)? else {
        return Ok(Vec::new());
    };
    let mut stmt = conn.prepare_cached(
        "SELECT id, uid, created_at FROM messages
         WHERE remote_folder_id = ?1 AND (message_id = ?2 OR id = ?3) ORDER BY uid",
    )?;
    let rows = stmt.query_map(params![folder, header, linked], |r| {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Deletes server copies locally and queues their deletion on the server.
fn drop_copies(
    conn: &Connection,
    draft_id: Id,
    account_id: Id,
    copies: &[(Id, Option<u32>, i64)],
    origin: Origin,
    now: i64,
) -> Result<()> {
    let Some(folder) = ops::drafts_folder(conn, account_id)? else {
        return Ok(());
    };
    let ids: Vec<Id> = copies.iter().map(|c| c.0).collect();
    for (id, uid, _) in copies {
        if let Some(uid) = uid {
            ops::enqueue_plain(
                conn,
                account_id,
                &OpPayload::DeleteDraft {
                    folder_id: folder,
                    uid: *uid,
                },
                origin,
                None,
                now,
            )?;
        }
        conn.prepare_cached(
            "UPDATE drafts SET server_message_id = NULL WHERE id = ?1 AND server_message_id = ?2",
        )?
        .execute(params![draft_id, id])?;
    }
    ingest::delete_messages(conn, &ids)?;
    Ok(())
}

fn cancel_waiting_ops(conn: &Connection, draft_id: Id) -> Result<()> {
    let ids: Vec<(Id, String)> = {
        let mut stmt = conn.prepare_cached(
            "SELECT id, payload FROM ops WHERE status = 'pending' AND kind IN ('appendDraft', 'send')",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    for (id, payload) in ids {
        let hit = match serde_json::from_str::<OpPayload>(&payload) {
            Ok(OpPayload::AppendDraft { draft_id: d }) | Ok(OpPayload::Send { draft_id: d }) => {
                d == draft_id
            }
            _ => false,
        };
        if hit {
            conn.execute("DELETE FROM ops WHERE id = ?1", [id])?;
        }
    }
    Ok(())
}

/// Deletes a draft with its server copies. Returns its account, or `None` if it was gone.
pub(crate) fn delete_local(conn: &Connection, draft_id: Id, now: i64) -> Result<Option<Id>> {
    let Some(account_id): Option<Id> = conn
        .prepare_cached("SELECT account_id FROM drafts WHERE id = ?1")?
        .query_row([draft_id], |r| r.get(0))
        .optional()?
    else {
        return Ok(None);
    };
    let copies = server_copies(conn, draft_id)?;
    drop_copies(conn, draft_id, account_id, &copies, Origin::User, now)?;
    cancel_waiting_ops(conn, draft_id)?;
    let thread = source_thread(conn, draft_id)?;
    conn.execute("DELETE FROM drafts WHERE id = ?1", [draft_id])?;
    if let Some(t) = thread {
        threading::recompute_thread(conn, t)?;
    }
    Ok(Some(account_id))
}

pub(crate) fn restore(conn: &Connection, s: &DraftSnapshot, now: i64) -> Result<Id> {
    let account_id: Option<Id> = conn
        .prepare_cached("SELECT account_id FROM drafts WHERE id = ?1")?
        .query_row([s.id], |row| row.get(0))
        .optional()?;
    let Some(account_id) = account_id else {
        recreate(conn, s, now)?;
        return Ok(s.account_id);
    };
    conn.execute(
        "UPDATE drafts SET to_json = ?2, cc_json = ?3, bcc_json = ?4, subject = ?5,
           body_html = ?6, dirty = 1, updated_at = ?7 WHERE id = ?1",
        params![
            s.id,
            serde_json::to_string(&s.to)?,
            serde_json::to_string(&s.cc)?,
            serde_json::to_string(&s.bcc)?,
            s.subject,
            s.body_html,
            now
        ],
    )?;
    queue_append(conn, account_id, s.id, Origin::User, now)?;
    Ok(account_id)
}

pub(crate) fn recreate(conn: &Connection, s: &DraftSnapshot, now: i64) -> Result<()> {
    let taken: bool = conn
        .prepare_cached("SELECT EXISTS (SELECT 1 FROM drafts WHERE id = ?1)")?
        .query_row([s.id], |r| r.get(0))?;
    let source_exists = match s.source_message_id {
        Some(m) => conn
            .prepare_cached("SELECT EXISTS (SELECT 1 FROM messages WHERE id = ?1)")?
            .query_row([m], |r| r.get::<_, bool>(0))?,
        None => false,
    };
    conn.execute(
        "INSERT INTO drafts (id, account_id, mode, source_message_id, to_json, cc_json, bcc_json,
           subject, body_html, origin, message_id_header, in_reply_to, refs, dirty, created_at,
           updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, 1, ?14, ?14)",
        params![
            (!taken).then_some(s.id),
            s.account_id,
            s.mode,
            s.source_message_id.filter(|_| source_exists),
            serde_json::to_string(&s.to)?,
            serde_json::to_string(&s.cc)?,
            serde_json::to_string(&s.bcc)?,
            s.subject,
            s.body_html,
            s.origin,
            s.message_id_header,
            s.in_reply_to,
            s.refs,
            now
        ],
    )?;
    let id = conn.last_insert_rowid();
    let mut stmt = conn.prepare_cached(
        "INSERT INTO draft_attachments (draft_id, filename, mime, size, path) VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    for a in &s.attachments {
        stmt.execute(params![id, a.filename, a.mime, a.size, a.path])?;
    }
    if let Some(t) = source_thread(conn, id)? {
        threading::recompute_thread(conn, t)?;
    }
    queue_append(conn, s.account_id, id, Origin::User, now)
}

/// Called on ingest for a new message in a drafts folder: links it to the local draft with the
/// same Message-ID, or mirrors it as a new local draft.
pub(crate) fn link_server_draft(
    conn: &Connection,
    account_id: Id,
    message_row: Id,
    msg: &IncomingMessage,
    header: Option<&str>,
    now: i64,
) -> Result<()> {
    if let Some(h) = header {
        let n = conn
            .prepare_cached(
                "UPDATE drafts SET server_message_id = ?3 WHERE account_id = ?1 AND message_id_header = ?2",
            )?
            .execute(params![account_id, h, message_row])?;
        if n > 0 {
            return Ok(());
        }
    }
    let in_reply_to = msg
        .headers
        .in_reply_to
        .as_deref()
        .and_then(parse_message_id);
    let source: Option<Id> = match &in_reply_to {
        Some(irt) => conn
            .prepare_cached(
                "SELECT id FROM messages WHERE account_id = ?1 AND message_id = ?2 AND id <> ?3 LIMIT 1",
            )?
            .query_row(params![account_id, irt, message_row], |r| r.get(0))
            .optional()?,
        None => None,
    };
    let body = msg.body.as_ref().map(body_as_html).unwrap_or_default();
    let header = match header {
        Some(h) => h.to_owned(),
        None => new_message_id(&crate::accounts::account_email(conn, account_id)?, now),
    };
    conn.prepare_cached(
        "INSERT INTO drafts (account_id, mode, source_message_id, to_json, cc_json, bcc_json, subject,
           body_html, origin, message_id_header, in_reply_to, refs, server_message_id, dirty,
           created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'user', ?9, ?10, ?11, ?12, 0, ?13, ?14)",
    )?
    .execute(params![
        account_id,
        if in_reply_to.is_some() { ComposeMode::Reply } else { ComposeMode::New },
        source,
        serde_json::to_string(&msg.to)?,
        serde_json::to_string(&msg.cc)?,
        serde_json::to_string(&msg.bcc)?,
        msg.subject,
        body,
        header,
        in_reply_to,
        msg.headers.references.as_deref().map(|r| crate::util::parse_message_ids(r).join(" ")).unwrap_or_default(),
        message_row,
        now,
        msg.date
    ])?;
    if let Some(src) = source {
        let t: Id = conn.query_row("SELECT thread_id FROM messages WHERE id = ?1", [src], |r| {
            r.get(0)
        })?;
        threading::recompute_thread(conn, t)?;
    }
    Ok(())
}

fn body_as_html(b: &BodyInput) -> String {
    match (&b.html, &b.text) {
        (Some(h), _) => h.clone(),
        (None, Some(t)) => text_to_html(t),
        (None, None) => String::new(),
    }
}

pub(crate) fn refresh_server_draft_body(
    conn: &Connection,
    message_id: Id,
    body: &BodyInput,
) -> Result<()> {
    let sql = format!(
        "UPDATE drafts SET body_html = ?2 WHERE server_message_id = ?1 AND dirty = 0
           AND NOT {}",
        sending_sql("drafts.id")
    );
    conn.prepare_cached(&sql)?
        .execute(params![message_id, body_as_html(body)])?;
    Ok(())
}

/// Before server copies are deleted: drafts that only mirrored them go too. Returns the
/// threads whose draft marker may change.
pub(crate) fn on_server_copies_deleted(conn: &Connection, message_ids: &[Id]) -> Result<Vec<Id>> {
    let mut threads = Vec::new();
    let sql = format!(
        "SELECT id FROM drafts WHERE server_message_id = ?1 AND dirty = 0 AND NOT {}",
        sending_sql("drafts.id")
    );
    let mut find = conn.prepare_cached(&sql)?;
    for m in message_ids {
        let ids: Vec<Id> = find
            .query_map([m], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for d in ids {
            threads.extend(source_thread(conn, d)?);
            conn.execute("DELETE FROM drafts WHERE id = ?1", [d])?;
        }
    }
    Ok(threads)
}

/// After `appendDraft` finished: older server copies go, the newest one is linked.
/// `op_account` is the account the op ran against.
pub(crate) fn on_appended(
    conn: &Connection,
    op_account: Id,
    draft_id: Id,
    appended_uid: Option<u32>,
    claimed_at: i64,
    origin: Origin,
    now: i64,
) -> Result<()> {
    let account: Option<Id> = conn
        .prepare_cached("SELECT account_id FROM drafts WHERE id = ?1")?
        .query_row([draft_id], |r| r.get(0))
        .optional()?;
    let Some(account_id) = account else {
        // Deleted while the append ran: remove the copy just made.
        if let (Some(uid), Some(folder)) = (appended_uid, ops::drafts_folder(conn, op_account)?) {
            ops::enqueue_plain(
                conn,
                op_account,
                &OpPayload::DeleteDraft {
                    folder_id: folder,
                    uid,
                },
                origin,
                None,
                now,
            )?;
        }
        return Ok(());
    };
    let copies = server_copies(conn, draft_id)?;
    let (old, newer): (Vec<_>, Vec<_>) =
        copies
            .into_iter()
            .partition(|(_, uid, created)| match (appended_uid, uid) {
                (Some(new), Some(u)) => *u < new,
                _ => *created < claimed_at,
            });
    drop_copies(conn, draft_id, account_id, &old, origin, now)?;
    if let Some((newest, _, _)) = newer.last() {
        conn.execute(
            "UPDATE drafts SET server_message_id = ?2 WHERE id = ?1",
            params![draft_id, newest],
        )?;
    }
    if !ops::has_pending_append(conn, draft_id)? {
        conn.execute("UPDATE drafts SET dirty = 0 WHERE id = ?1", [draft_id])?;
    }
    Ok(())
}

pub(crate) fn on_sent(conn: &Connection, draft_id: Id, origin: Origin, now: i64) -> Result<()> {
    let row: Option<(ComposeMode, Option<Id>)> = conn
        .prepare_cached("SELECT mode, source_message_id FROM drafts WHERE id = ?1")?
        .query_row([draft_id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    let Some((mode, source)) = row else {
        return Ok(());
    };
    if let (ComposeMode::Reply | ComposeMode::ReplyAll, Some(src)) = (mode, source) {
        let answered: Option<bool> = conn
            .prepare_cached("SELECT answered FROM messages WHERE id = ?1")?
            .query_row([src], |r| r.get(0))
            .optional()?;
        if answered == Some(false) {
            conn.execute("UPDATE messages SET answered = 1 WHERE id = ?1", [src])?;
            let src_account: Id = conn.query_row(
                "SELECT account_id FROM messages WHERE id = ?1",
                [src],
                |r| r.get(0),
            )?;
            ops::enqueue(
                conn,
                &ops::NewOp {
                    account_id: src_account,
                    payload: &OpPayload::SetFlags {
                        message_ids: vec![src],
                        add: vec![ops::ImapFlag::Answered],
                        remove: vec![],
                    },
                    origin,
                    rollback: &Rollback::default(),
                    targets: &[(src, mask::ANSWERED)],
                    not_before: None,
                },
                now,
            )?;
        }
    }
    delete_local(conn, draft_id, now)?;
    Ok(())
}

/// Marks the signature block so the composer can swap it when the sender changes and MCP
/// keeps it when it rewrites the text above.
pub const SIGNATURE_CLASS: &str = "stoke-signature";

fn signature_html(text: &str) -> String {
    let inner = text_to_html(text);
    if inner.is_empty() {
        return inner;
    }
    format!("<div class=\"{SIGNATURE_CLASS}\">{inner}</div>")
}

fn display(a: &Address) -> String {
    match &a.name {
        Some(n) => format!("{n} <{}>", a.email),
        None => a.email.clone(),
    }
}

fn dedupe(list: Vec<Address>, own: &str) -> Vec<Address> {
    let mut seen = std::collections::HashSet::new();
    list.into_iter()
        .filter(|a| {
            let e = normalize_email(&a.email);
            e != own && !e.is_empty() && seen.insert(e)
        })
        .collect()
}

/// Content for `Store::draft_create_with`. Fields left `None` keep the prefill; build it with
/// `..Default::default()` so new fields do not break callers.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftFields {
    pub to: Option<Vec<Address>>,
    pub cc: Option<Vec<Address>>,
    pub bcc: Option<Vec<Address>>,
    pub subject: Option<String>,
    /// The text the writer adds. It goes above the prefilled quote (reply) or forwarded
    /// message (forward); for new mail it is the whole body. Untrusted like every draft body.
    pub body_html: Option<String>,
    /// Leaves out the prefilled quote or forwarded message.
    pub drop_quote: bool,
    /// What a reader sees of the source message (`stoke_privacy::visible_text`), for the quote
    /// of a reply and the body of a forward. Without it they stay empty: the store never
    /// quotes stored mail itself, which may hold text hidden from the reader.
    pub source_text: Option<String>,
}

impl DraftFields {
    fn is_empty(&self) -> bool {
        self.to.is_none()
            && self.cc.is_none()
            && self.bcc.is_none()
            && self.subject.is_none()
            && self.body_html.is_none()
            && !self.drop_quote
    }
}

fn create(
    tx: &Connection,
    mode: ComposeMode,
    account_id: Option<Id>,
    source_message_id: Option<Id>,
    fields: Option<&DraftFields>,
    origin: Origin,
    now: i64,
) -> Result<Draft> {
    let source = source_message_id
        .map(|id| queries::message_get(tx, id))
        .transpose()?;
    if mode != ComposeMode::New && source.is_none() {
        return Err(Error::invalid(
            "Für Antworten und Weiterleiten fehlt die Nachricht.",
        ));
    }
    let account_id = match (&source, account_id) {
        (Some(s), _) => s.account_id,
        (None, Some(a)) => a,
        (None, None) => tx
            .query_row(
                "SELECT id FROM accounts ORDER BY sort_order, id LIMIT 1",
                [],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| Error::invalid("Es ist noch kein Konto eingerichtet."))?,
    };
    let own = normalize_email(&crate::accounts::account_email(tx, account_id)?);
    let mut to = Vec::new();
    let mut cc = Vec::new();
    let mut subject = String::new();
    let mut quote = String::new();
    let mut in_reply_to = None;
    let mut refs = Vec::new();
    let quoted = fields
        .and_then(|f| f.source_text.as_deref())
        .filter(|t| !t.trim().is_empty())
        .map(text_to_html)
        .unwrap_or_default();
    if let Some(src) = &source {
        let base = strip_subject_prefixes(&src.subject).0.to_owned();
        let from_me = normalize_email(&src.from.email) == own;
        let primary = if from_me {
            src.to.clone()
        } else {
            vec![src.reply_to.clone().unwrap_or_else(|| src.from.clone())]
        };
        match mode {
            ComposeMode::Reply | ComposeMode::ReplyAll => {
                subject = format!("Re: {base}");
                to = primary;
                if mode == ComposeMode::ReplyAll {
                    to.extend(src.to.iter().cloned());
                    cc = src.cc.clone();
                }
                in_reply_to = src.message_id_header.clone();
                refs = src.references.clone();
                refs.extend(src.message_id_header.clone());
                if !quoted.is_empty() {
                    quote = format!(
                        "<blockquote type=\"cite\"><p>{} schrieb:</p>{quoted}</blockquote>",
                        crate::util::escape_html(
                            src.from.name.as_deref().unwrap_or(&src.from.email)
                        )
                    );
                }
            }
            ComposeMode::Forward => {
                subject = format!("Fwd: {base}");
                let recipients: Vec<String> = src.to.iter().map(display).collect();
                quote = format!(
                    "<p>---------- Weitergeleitete Nachricht ----------<br>Von: {}<br>Betreff: {}<br>An: {}</p>{}",
                    crate::util::escape_html(&display(&src.from)),
                    crate::util::escape_html(&src.subject),
                    crate::util::escape_html(&recipients.join(", ")),
                    quoted
                );
            }
            ComposeMode::New => {}
        }
    }
    let mut to = dedupe(to, &own);
    let mut cc: Vec<Address> = dedupe(cc, &own)
        .into_iter()
        .filter(|a| {
            !to.iter()
                .any(|t| normalize_email(&t.email) == normalize_email(&a.email))
        })
        .collect();
    let signature = signature_html(&crate::accounts::account_signature(tx, account_id)?);
    let drop_quote = fields.is_some_and(|f| f.drop_quote);
    let below = format!("{signature}{}", if drop_quote { "" } else { &quote });
    let mut body = if below.is_empty() {
        String::new()
    } else {
        format!("<p><br></p>{below}")
    };
    let mut bcc = Vec::new();
    if let Some(f) = fields {
        if let Some(v) = &f.to {
            to = v.clone();
        }
        if let Some(v) = &f.cc {
            cc = v.clone();
        }
        if let Some(v) = &f.bcc {
            bcc = v.clone();
        }
        if let Some(v) = &f.subject {
            subject = v.trim().to_owned();
        }
        body = format!("{}{body}", f.body_html.as_deref().unwrap_or(""));
    }
    tx.execute(
        "INSERT INTO drafts (account_id, mode, source_message_id, to_json, cc_json, bcc_json,
           subject, body_html, origin, message_id_header, in_reply_to, refs, created_at,
           updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?13)",
        params![
            account_id,
            mode,
            source_message_id,
            serde_json::to_string(&to)?,
            serde_json::to_string(&cc)?,
            serde_json::to_string(&bcc)?,
            subject,
            body,
            draft_origin(origin),
            new_message_id(&own, now),
            in_reply_to,
            refs.join(" "),
            now
        ],
    )?;
    let id = tx.last_insert_rowid();
    if let Some(t) = source_thread(tx, id)? {
        threading::recompute_thread(tx, t)?;
    }
    if fields.is_some_and(|f| !f.is_empty()) {
        queue_append(tx, account_id, id, origin, now)?;
    }
    if origin.is_logged() {
        activity::record(
            tx,
            origin,
            &format!("{} erstellt", label(&subject)),
            Some(account_id),
            now,
            &Change::DraftCreated { draft_id: id },
        )?;
    }
    draft_get(tx, id)
}

impl Store {
    /// Creates a draft, prefilled for reply, reply-all and forward from the source message.
    /// The quote is built from the plain text (escaped), never from the raw HTML. With origin
    /// `mcp` the creation is logged.
    pub fn draft_create(
        &self,
        mode: ComposeMode,
        account_id: Option<Id>,
        source_message_id: Option<Id>,
        origin: Origin,
    ) -> Result<Draft> {
        let now = self.now();
        self.write(|tx| create(tx, mode, account_id, source_message_id, None, origin, now))
    }

    /// Creates a draft with its content in one change: the prefill of `draft_create`, then
    /// `fields` on top, queued for the server's drafts folder. With origin `mcp` this writes a
    /// single activity entry whose undo removes the draft.
    pub fn draft_create_with(
        &self,
        mode: ComposeMode,
        account_id: Option<Id>,
        source_message_id: Option<Id>,
        fields: &DraftFields,
        origin: Origin,
    ) -> Result<Draft> {
        let now = self.now();
        self.write(|tx| {
            create(
                tx,
                mode,
                account_id,
                source_message_id,
                Some(fields),
                origin,
                now,
            )
        })
    }

    pub fn draft_get(&self, id: Id) -> Result<Draft> {
        self.read(|c| draft_get(c, id))
    }

    /// The draft plus what the sync engine needs to build and append its MIME.
    pub fn draft_record(&self, id: Id) -> Result<DraftRecord> {
        self.read(|c| {
            let draft = draft_get(c, id)?;
            let (header, in_reply_to, refs, server, dirty): (String, Option<String>, String, Option<Id>, bool) = c
                .prepare_cached(
                    "SELECT message_id_header, in_reply_to, refs, server_message_id, dirty FROM drafts WHERE id = ?1",
                )?
                .query_row([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?;
            let (name, email): (String, String) = c.query_row(
                "SELECT display_name, email FROM accounts WHERE id = ?1",
                [draft.account_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            let server_copy = match server {
                Some(m) => ingest::message_locations(c, &[m])?.pop(),
                None => None,
            };
            Ok(DraftRecord {
                from: Address::new(Some(&name), &email),
                message_id_header: header,
                in_reply_to,
                references: refs.split_whitespace().map(str::to_owned).collect(),
                attachments: attachment_records(c, id)?,
                server_copy,
                dirty,
                draft,
            })
        })
    }

    /// All drafts, newest first; `account_id` narrows to one account.
    pub fn drafts_list(&self, account_id: Option<Id>) -> Result<Vec<Draft>> {
        self.read(|c| {
            let ids: Vec<Id> = {
                let mut stmt = c.prepare_cached(
                    "SELECT id FROM drafts WHERE (?1 IS NULL OR account_id = ?1) ORDER BY updated_at DESC, id DESC",
                )?;
                let rows = stmt.query_map([account_id], |r| r.get(0))?;
                rows.collect::<rusqlite::Result<_>>()?
            };
            ids.into_iter().map(|id| draft_get(c, id)).collect()
        })
    }

    /// Saves the editor state and queues an append to the server's drafts folder.
    pub fn draft_save(&self, input: &DraftInput, origin: Origin) -> Result<Draft> {
        let now = self.now();
        self.write(|tx| {
            ensure_editable(tx, input.id)?;
            let before = snapshot(tx, input.id)?;
            if input.account_id != before.account_id {
                crate::accounts::account_get(tx, input.account_id)?;
                let copies = server_copies(tx, input.id)?;
                drop_copies(tx, input.id, before.account_id, &copies, origin, now)?;
                cancel_waiting_ops(tx, input.id)?;
                tx.execute(
                    "UPDATE drafts SET account_id = ?2, server_message_id = NULL WHERE id = ?1",
                    params![input.id, input.account_id],
                )?;
            }
            tx.execute(
                "UPDATE drafts SET to_json = ?2, cc_json = ?3, bcc_json = ?4, subject = ?5,
                   body_html = ?6, dirty = 1, updated_at = ?7, send_error = NULL WHERE id = ?1",
                params![
                    input.id,
                    serde_json::to_string(&input.to)?,
                    serde_json::to_string(&input.cc)?,
                    serde_json::to_string(&input.bcc)?,
                    input.subject,
                    input.body_html,
                    now
                ],
            )?;
            queue_append(tx, input.account_id, input.id, origin, now)?;
            if origin.is_logged() {
                activity::record(
                    tx,
                    origin,
                    &format!("{} bearbeitet", label(&input.subject)),
                    Some(input.account_id),
                    now,
                    &Change::DraftUpdated { before },
                )?;
            }
            draft_get(tx, input.id)
        })
    }

    /// Deletes a draft locally and its server copies. Attachment files stay on disk (an undo
    /// may need them); the app cleans up its attachment folder.
    pub fn draft_delete(&self, id: Id, origin: Origin) -> Result<()> {
        let now = self.now();
        self.write(|tx| {
            ensure_editable(tx, id)?;
            let before = snapshot(tx, id)?;
            delete_local(tx, id, now)?;
            if origin.is_logged() {
                activity::record(
                    tx,
                    origin,
                    &format!("{} gelöscht", label(&before.subject)),
                    Some(before.account_id),
                    now,
                    &Change::DraftDeleted { before },
                )?;
            }
            Ok(())
        })
    }

    /// Attaches files. Only the app may do this: a file path from MCP could leak local files.
    pub fn draft_attach(
        &self,
        id: Id,
        files: &[NewDraftAttachment],
        origin: Origin,
    ) -> Result<Draft> {
        if origin != Origin::User {
            return Err(Error::invalid("Anhänge kann nur die App hinzufügen."));
        }
        let now = self.now();
        self.write(|tx| {
            let draft = draft_get(tx, id)?;
            ensure_editable(tx, id)?;
            let mut stmt = tx.prepare_cached(
                "INSERT INTO draft_attachments (draft_id, filename, mime, size, path) VALUES (?1, ?2, ?3, ?4, ?5)",
            )?;
            for f in files {
                stmt.execute(params![id, f.filename, f.mime, f.size, f.path])?;
            }
            tx.execute("UPDATE drafts SET dirty = 1, updated_at = ?2 WHERE id = ?1", params![id, now])?;
            queue_append(tx, draft.account_id, id, origin, now)?;
            draft_get(tx, id)
        })
    }

    /// Removes an attachment and returns the draft. The file on disk is the app's to delete.
    pub fn draft_detach(&self, id: Id, attachment_id: Id, origin: Origin) -> Result<Draft> {
        let now = self.now();
        self.write(|tx| {
            let draft = draft_get(tx, id)?;
            ensure_editable(tx, id)?;
            let n = tx.execute(
                "DELETE FROM draft_attachments WHERE id = ?1 AND draft_id = ?2",
                params![attachment_id, id],
            )?;
            if n == 0 {
                return Err(Error::not_found("Anhang", attachment_id));
            }
            tx.execute(
                "UPDATE drafts SET dirty = 1, updated_at = ?2 WHERE id = ?1",
                params![id, now],
            )?;
            queue_append(tx, draft.account_id, id, origin, now)?;
            draft_get(tx, id)
        })
    }

    /// Takes back a send that has not started (undo window or scheduled) and unfreezes the
    /// draft. Only the app can call it: MCP builds stoke-core without `send`.
    #[cfg(feature = "send")]
    pub fn draft_cancel_send(&self, id: Id) -> Result<Draft> {
        self.write(|tx| {
            if let Err(Error::NotFound { .. }) = draft_get(tx, id) {
                // Sending removes the draft.
                return Err(Error::invalid("Die Nachricht ist bereits gesendet."));
            }
            let ops: Vec<(Id, String)> = {
                let sql = "SELECT id, status FROM ops WHERE kind = 'send'
                   AND status IN ('pending', 'running') AND json_extract(payload, '$.draftId') = ?1";
                let mut stmt = tx.prepare_cached(sql)?;
                let rows = stmt.query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?;
                rows.collect::<rusqlite::Result<_>>()?
            };
            if ops.iter().any(|(_, status)| status == "running") {
                return Err(Error::invalid(
                    "Die Nachricht ist bereits unterwegs und lässt sich nicht mehr zurücknehmen.",
                ));
            }
            for (op, _) in ops {
                tx.execute("DELETE FROM ops WHERE id = ?1", [op])?;
            }
            tx.execute("UPDATE drafts SET send_at = NULL WHERE id = ?1", [id])?;
            draft_get(tx, id)
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::ops::{OpPayload, OpResult};
    use crate::testutil::*;
    use crate::types::*;
    use crate::{BodyInput, NewDraftAttachment};

    fn input_from(d: &Draft) -> DraftInput {
        DraftInput {
            id: d.id,
            account_id: d.account_id,
            to: d.to.clone(),
            cc: d.cc.clone(),
            bcc: d.bcc.clone(),
            subject: d.subject.clone(),
            body_html: d.body_html.clone(),
        }
    }

    const DRAFTS: MailboxView = MailboxView::Unified {
        role: UnifiedRole::Drafts,
    };

    fn drafts_view(store: &crate::Store) -> ThreadPage {
        store
            .threads_list(&ThreadQuery {
                view: DRAFTS,
                filter: ThreadFilter::All,
                limit: 50,
                cursor: None,
            })
            .unwrap()
    }

    #[test]
    fn signature_goes_between_the_text_and_the_quote() {
        let (store, acc) = store_with_account();
        let mut m = msg(1, "Offerte", "anna@example.org", 1_000).with_id("s@x");
        m.to = vec![Address::new(None, "acc@example.org")];
        let r = store.messages_upsert(acc.inbox, &[m]).unwrap();
        let src = r.inserted[0].id;
        let quoted = crate::DraftFields {
            source_text: Some("Hallo,\n\nkommst du?\nGruss".into()),
            ..Default::default()
        };

        let plain = store
            .draft_create_with(ComposeMode::Reply, None, Some(src), &quoted, Actor::User)
            .unwrap();
        assert_eq!(
            plain.body_html,
            "<p><br></p><blockquote type=\"cite\"><p>Anna schrieb:</p>\
             <p>Hallo,</p><p>kommst du?<br>Gruss</p></blockquote>",
            "one blank line in the original stays one paragraph break"
        );
        let new = store
            .draft_create(ComposeMode::New, Some(acc.id), None, Actor::User)
            .unwrap();
        assert_eq!(new.body_html, "");

        store
            .account_set_signature(acc.id, "Gruss\nNora <Beispiel>")
            .unwrap();
        let sig = "<div class=\"stoke-signature\"><p>Gruss<br>Nora &lt;Beispiel&gt;</p></div>";
        let new = store
            .draft_create(ComposeMode::New, Some(acc.id), None, Actor::User)
            .unwrap();
        assert_eq!(new.body_html, format!("<p><br></p>{sig}"));
        let reply = store
            .draft_create_with(ComposeMode::Reply, None, Some(src), &quoted, Actor::User)
            .unwrap();
        assert!(
            reply
                .body_html
                .starts_with(&format!("<p><br></p>{sig}<blockquote type=\"cite\">")),
            "{}",
            reply.body_html
        );
        let forward = store
            .draft_create_with(ComposeMode::Forward, None, Some(src), &quoted, Actor::User)
            .unwrap();
        assert!(
            forward
                .body_html
                .starts_with(&format!("<p><br></p>{sig}<p>---------- Weitergeleitete")),
            "{}",
            forward.body_html
        );
        let written = store
            .draft_create_with(
                ComposeMode::Reply,
                None,
                Some(src),
                &crate::DraftFields {
                    body_html: Some("<p>Ja.</p>".into()),
                    drop_quote: true,
                    ..quoted.clone()
                },
                Actor::Mcp,
            )
            .unwrap();
        assert_eq!(
            written.body_html,
            format!("<p>Ja.</p><p><br></p>{sig}"),
            "dropping the quote keeps the signature"
        );
    }

    #[test]
    fn reply_all_prefills_and_marks_thread() {
        let (store, acc) = store_with_account();
        let mut m = msg(1, "Re: Apéro", "anna@example.org", 1_000).with_id("m@x");
        m.to = vec![
            Address::new(None, "acc@example.org"),
            Address::new(Some("Beat"), "beat@example.org"),
        ];
        m.cc = vec![
            Address::new(None, "carla@example.org"),
            Address::new(None, "anna@example.org"),
        ];
        m.body = Some(BodyInput {
            html: Some("<p>Kommst du?<img src=\"https://tracker.example/p.gif\"></p>".into()),
            text: None,
        });
        let r = store.messages_upsert(acc.inbox, &[m]).unwrap();
        let src = r.inserted[0].id;
        let bare = store
            .draft_create(ComposeMode::ReplyAll, None, Some(src), Actor::User)
            .unwrap();
        assert!(
            !bare.body_html.contains("Kommst du?"),
            "the store never quotes stored mail on its own"
        );
        store.draft_delete(bare.id, Actor::User).unwrap();
        let visible = crate::DraftFields {
            source_text: Some("Kommst du?".into()),
            ..Default::default()
        };
        let d = store
            .draft_create_with(
                ComposeMode::ReplyAll,
                None,
                Some(src),
                &visible,
                Actor::User,
            )
            .unwrap();
        assert!(
            store.ops_list(Some(acc.id), None, 10).unwrap().is_empty(),
            "the quote alone is no content to upload"
        );
        assert_eq!(d.account_id, acc.id);
        assert_eq!(d.subject, "Re: Apéro");
        let to: Vec<&str> = d.to.iter().map(|a| a.email.as_str()).collect();
        assert_eq!(to, vec!["anna@example.org", "beat@example.org"]);
        let cc: Vec<&str> = d.cc.iter().map(|a| a.email.as_str()).collect();
        assert_eq!(cc, vec!["carla@example.org"]);
        assert!(d.body_html.contains("Kommst du?"));
        assert!(
            !d.body_html.contains("<img"),
            "quote never carries raw HTML"
        );
        assert!(
            store
                .thread_summary(r.inserted[0].thread_id)
                .unwrap()
                .is_draft
        );
        let rec = store.draft_record(d.id).unwrap();
        assert_eq!(rec.in_reply_to.as_deref(), Some("m@x"));
        assert_eq!(rec.references, vec!["m@x".to_owned()]);
        assert!(rec.message_id_header.ends_with("@example.org"));

        store.draft_delete(d.id, Actor::User).unwrap();
        assert!(
            !store
                .thread_summary(r.inserted[0].thread_id)
                .unwrap()
                .is_draft
        );
    }

    #[test]
    fn save_append_link_and_replace_server_copy() {
        let (store, acc) = store_with_account();
        let d = store
            .draft_create(ComposeMode::New, Some(acc.id), None, Actor::User)
            .unwrap();
        let mut input = input_from(&d);
        input.subject = "Offerte".into();
        input.to = vec![Address::new(None, "kunde@example.com")];
        store.draft_save(&input, Actor::User).unwrap();
        store.draft_save(&input, Actor::User).unwrap();
        let ops = store.ops_list(Some(acc.id), None, 10).unwrap();
        assert_eq!(ops.len(), 1, "appends coalesce while pending");

        // The sync engine appends, reports the UID, and later fetches the copy.
        let op = store.ops_claim_next(acc.id).unwrap().unwrap();
        assert_eq!(op.payload, OpPayload::AppendDraft { draft_id: d.id });
        let header = store.draft_record(d.id).unwrap().message_id_header;
        store
            .ops_mark_done(
                op.id,
                &OpResult {
                    appended_uid: Some(10),
                    ..Default::default()
                },
            )
            .unwrap();
        let mut copy = msg(10, "Offerte", "acc@example.org", 2_000).with_id(&header);
        copy.flags.draft = true;
        copy.flags.seen = true;
        store.messages_upsert(acc.drafts, &[copy.clone()]).unwrap();
        let rec = store.draft_record(d.id).unwrap();
        assert_eq!(rec.server_copy.as_ref().and_then(|l| l.uid), Some(10));
        assert!(!rec.dirty);
        assert_eq!(
            drafts_view(&store).total,
            1,
            "no duplicate for the server copy"
        );

        // Edit again: the new append replaces the old copy.
        input.subject = "Offerte v2".into();
        store.draft_save(&input, Actor::User).unwrap();
        let op = store.ops_claim_next(acc.id).unwrap().unwrap();
        store
            .ops_mark_done(
                op.id,
                &OpResult {
                    appended_uid: Some(11),
                    ..Default::default()
                },
            )
            .unwrap();
        let next = store.ops_claim_next(acc.id).unwrap().unwrap();
        assert_eq!(
            next.payload,
            OpPayload::DeleteDraft {
                folder_id: acc.drafts,
                uid: 10
            }
        );
        assert_eq!(store.folder_uids(acc.drafts).unwrap(), Vec::<u32>::new());
        assert_eq!(store.draft_get(d.id).unwrap().subject, "Offerte v2");
    }

    #[test]
    fn server_drafts_from_other_apps_are_mirrored_once() {
        let (store, acc) = store_with_account();
        let mut other = msg(5, "Notiz vom Handy", "acc@example.org", 3_000).with_id("phone@x");
        other.flags.draft = true;
        other.body = Some(BodyInput {
            html: None,
            text: Some("Milch kaufen".into()),
        });
        store.messages_upsert(acc.drafts, &[other.clone()]).unwrap();
        store.messages_upsert(acc.drafts, &[other]).unwrap();
        let view = drafts_view(&store);
        assert_eq!(view.total, 1);
        assert_eq!(view.threads[0].draft_id, Some(view.threads[0].id));
        assert!(view.threads[0].is_draft);
        let d = store.draft_get(view.threads[0].draft_id.unwrap()).unwrap();
        assert_eq!(d.subject, "Notiz vom Handy");
        assert_eq!(d.body_html, "<p>Milch kaufen</p>");
        assert_eq!(view.threads[0].snippet, "Milch kaufen");

        // The reader learns that the message is an editable draft.
        let copy = store.message_id_for_uid(acc.drafts, 5).unwrap().unwrap();
        let rec = store.message_get(copy).unwrap();
        assert_eq!(rec.draft_id, Some(d.id));
        let in_thread = store.thread_get(rec.thread_id).unwrap();
        assert_eq!(in_thread[0].draft_id, Some(d.id));
        let detail = rec.into_detail(
            MessageBody {
                html: None,
                text: None,
                remote_images_allowed: false,
                pending: false,
            },
            PrivacyReport::default(),
            None,
        );
        assert_eq!(detail.draft_id, Some(d.id));
        let r = store
            .messages_upsert(acc.inbox, &[msg(1, "Normal", "a@example.org", 1)])
            .unwrap();
        assert_eq!(store.message_get(r.inserted[0].id).unwrap().draft_id, None);

        // Deleted on the phone: the mirror goes too.
        store.messages_remove_uids(acc.drafts, &[5]).unwrap();
        assert_eq!(drafts_view(&store).total, 0);
    }

    #[test]
    fn mcp_draft_changes_are_logged_and_undoable() {
        let (store, acc) = store_with_account();
        let d = store
            .draft_create(ComposeMode::New, Some(acc.id), None, Actor::Mcp)
            .unwrap();
        assert_eq!(d.origin, DraftOrigin::Mcp);
        let mut input = input_from(&d);
        input.subject = "Vorschlag".into();
        input.body_html = "<p>Hallo</p>".into();
        store.draft_save(&input, Actor::Mcp).unwrap();
        input.body_html = "<p>Hallo zusammen</p>".into();
        store.draft_save(&input, Actor::Mcp).unwrap();
        let entries = store.activity_list(10).unwrap();
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].summary, "Entwurf «Vorschlag» bearbeitet");
        store.activity_undo(entries[0].id, Actor::User).unwrap();
        assert_eq!(store.draft_get(d.id).unwrap().body_html, "<p>Hallo</p>");

        store.draft_delete(d.id, Actor::Mcp).unwrap();
        assert!(store.draft_get(d.id).is_err());
        let del = store.activity_list(1).unwrap().remove(0);
        assert_eq!(del.summary, "Entwurf «Vorschlag» gelöscht");
        store.activity_undo(del.id, Actor::User).unwrap();
        let back = store.draft_get(d.id).unwrap();
        assert_eq!(back.body_html, "<p>Hallo</p>");

        let created = store
            .activity_list(10)
            .unwrap()
            .into_iter()
            .find(|e| e.summary == "Entwurf erstellt")
            .unwrap();
        store.activity_undo(created.id, Actor::User).unwrap();
        assert!(store.draft_get(d.id).is_err());
    }

    #[test]
    fn attachments_are_app_only() {
        let (store, acc) = store_with_account();
        let d = store
            .draft_create(ComposeMode::New, Some(acc.id), None, Actor::User)
            .unwrap();
        let file = NewDraftAttachment {
            path: "/tmp/stoke-test/plan.pdf".into(),
            filename: "plan.pdf".into(),
            mime: "application/pdf".into(),
            size: 42,
        };
        assert!(
            store
                .draft_attach(d.id, std::slice::from_ref(&file), Actor::Mcp)
                .is_err()
        );
        let d2 = store.draft_attach(d.id, &[file], Actor::User).unwrap();
        assert_eq!(d2.attachments.len(), 1);
        let d3 = store
            .draft_detach(d.id, d2.attachments[0].id, Actor::User)
            .unwrap();
        assert!(d3.attachments.is_empty());
    }

    #[cfg(feature = "send")]
    #[test]
    fn send_marks_source_answered_and_removes_draft() {
        let (store, acc) = store_with_account();
        let r = store
            .messages_upsert(
                acc.inbox,
                &[msg(1, "Frage", "anna@example.org", 1_000).with_id("q@x")],
            )
            .unwrap();
        let d = store
            .draft_create(
                ComposeMode::Reply,
                None,
                Some(r.inserted[0].id),
                Actor::User,
            )
            .unwrap();
        let op_id = store.ops_enqueue_send(d.id, None).unwrap();
        let op = store.ops_claim_next(acc.id).unwrap().unwrap();
        assert_eq!(op.id, op_id);
        store.ops_mark_done(op.id, &OpResult::default()).unwrap();
        assert!(store.draft_get(d.id).is_err());
        assert!(store.message_get(r.inserted[0].id).unwrap().flags.answered);
    }

    #[cfg(feature = "send")]
    #[test]
    fn a_queued_draft_is_frozen_for_every_origin_until_it_left_or_was_taken_back() {
        let (store, acc) = store_with_account();
        let d = store
            .draft_create(ComposeMode::New, Some(acc.id), None, Actor::Mcp)
            .unwrap();
        let mut input = input_from(&d);
        input.to = vec![Address::new(Some("Anna"), "anna@example.org")];
        input.subject = "Offerte".into();
        input.body_html = "<p>Version 1</p>".into();
        store.draft_save(&input, Actor::Mcp).unwrap();
        input.body_html = "<p>Version 2</p>".into();
        store.draft_save(&input, Actor::Mcp).unwrap();
        let entries = store.activity_list(10).unwrap();
        assert_eq!(entries.len(), 3, "created, two edits");
        let queued = store.draft_record(d.id).unwrap();

        store.ops_enqueue_send(d.id, Some(9_000_000)).unwrap();
        assert!(store.ops_enqueue_send(d.id, None).is_err(), "only once");
        let mut changed = input.clone();
        changed.body_html = "<p>Geändert</p>".into();
        for origin in [Actor::User, Actor::Mcp, Actor::Rule] {
            assert!(store.draft_save(&changed, origin).is_err(), "{origin:?}");
            assert!(store.draft_delete(d.id, origin).is_err(), "{origin:?}");
            assert!(store.draft_detach(d.id, 1, origin).is_err(), "{origin:?}");
        }
        let file = NewDraftAttachment {
            path: "/tmp/x.pdf".into(),
            filename: "x.pdf".into(),
            mime: "application/pdf".into(),
            size: 1,
        };
        assert!(store.draft_attach(d.id, &[file], Actor::User).is_err());
        for e in &entries {
            for origin in [Actor::Mcp, Actor::User] {
                assert!(store.activity_undo(e.id, origin).is_err(), "{}", e.summary);
            }
        }
        let still = store.draft_record(d.id).unwrap();
        assert_eq!(still.draft.body_html, queued.draft.body_html);
        assert_eq!(still.draft.to, queued.draft.to);
        assert_eq!(still.draft.subject, queued.draft.subject);
        assert_eq!(still.attachments, queued.attachments);
        assert_eq!(still.message_id_header, queued.message_id_header);
        assert_eq!(still.draft.send_at, Some(9_000_000));

        let back = store.draft_cancel_send(d.id).unwrap();
        assert_eq!(back.send_at, None);
        store.draft_save(&changed, Actor::Mcp).unwrap();

        store.ops_enqueue_send(d.id, None).unwrap();
        let op = loop {
            let op = store.ops_claim_next(acc.id).unwrap().unwrap();
            if op.kind() == crate::OpKind::Send {
                break op;
            }
            store.ops_mark_done(op.id, &OpResult::default()).unwrap();
        };
        assert_eq!(
            store.draft_cancel_send(d.id).unwrap_err().to_string(),
            "Die Nachricht ist bereits unterwegs und lässt sich nicht mehr zurücknehmen."
        );
        assert!(
            store.draft_save(&changed, Actor::User).is_err(),
            "running counts too"
        );
        store
            .ops_mark_failed(op.id, "550 Empfänger\n unbekannt", true)
            .unwrap();
        let failed = store.draft_get(d.id).unwrap();
        assert_eq!(failed.send_at, None, "back, unfrozen");
        assert_eq!(
            failed.send_error.as_deref(),
            Some("550 Empfänger unbekannt")
        );
        store.ops_enqueue_send(d.id, None).unwrap();
        assert_eq!(store.draft_get(d.id).unwrap().send_error, None);
        store.draft_cancel_send(d.id).unwrap();
        store.draft_save(&changed, Actor::User).unwrap();
        assert_eq!(store.draft_get(d.id).unwrap().send_error, None);
    }

    #[cfg(feature = "send")]
    #[test]
    fn a_failed_send_reason_survives_reopening_the_store() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stoke.db");
        let draft_id = {
            let store = crate::Store::open(&path).unwrap();
            let acc = add_account(&store, "acc@example.org");
            let draft = store
                .draft_create(ComposeMode::New, Some(acc.id), None, Actor::User)
                .unwrap();
            let mut input = input_from(&draft);
            input.to = vec![Address::new(None, "anna@example.org")];
            store.draft_save(&input, Actor::User).unwrap();
            store.ops_enqueue_send(draft.id, None).unwrap();
            let op = loop {
                let op = store.ops_claim_next(acc.id).unwrap().unwrap();
                if matches!(op.payload, OpPayload::Send { .. }) {
                    break op;
                }
                store.ops_mark_done(op.id, &OpResult::default()).unwrap();
            };
            store
                .ops_mark_failed(
                    op.id,
                    "Der Server hat abgelehnt: 550 Mailbox unavailable",
                    true,
                )
                .unwrap();
            draft.id
        };
        let reopened = crate::Store::open(&path).unwrap();
        assert_eq!(
            reopened.draft_get(draft_id).unwrap().send_error.as_deref(),
            Some("Der Server hat abgelehnt: 550 Mailbox unavailable")
        );
    }

    #[test]
    fn create_with_content_is_one_change() {
        let (store, acc) = store_with_account();
        let mut src = msg(1, "Frage zum Apéro", "anna@example.org", 1_000).with_id("q@x");
        src.body = Some(BodyInput {
            html: None,
            text: Some("Kommst du?".into()),
        });
        let r = store.messages_upsert(acc.inbox, &[src]).unwrap();
        let fields = crate::DraftFields {
            body_html: Some("<p>Ja, gerne.</p>".into()),
            cc: Some(vec![Address::new(None, "beat@example.org")]),
            source_text: Some("Kommst du?".into()),
            ..Default::default()
        };
        let (d, refs) = store
            .capture_activity(|| {
                store.draft_create_with(
                    ComposeMode::Reply,
                    None,
                    Some(r.inserted[0].id),
                    &fields,
                    Actor::Mcp,
                )
            })
            .unwrap();
        assert_eq!(refs.len(), 1, "one entry for create and content");
        assert_eq!(d.subject, "Re: Frage zum Apéro");
        assert_eq!(d.to[0].email, "anna@example.org");
        assert_eq!(d.cc[0].email, "beat@example.org");
        assert!(
            d.body_html
                .starts_with("<p>Ja, gerne.</p><p><br></p><blockquote")
        );
        assert!(d.body_html.contains("Kommst du?"));
        let ops = store.ops_list(Some(acc.id), None, 10).unwrap();
        assert_eq!(ops.len(), 1, "content is queued for the server");
        assert!(
            store
                .thread_summary(r.inserted[0].thread_id)
                .unwrap()
                .is_draft
        );

        store.activity_undo(refs[0].id, Actor::User).unwrap();
        assert!(
            store.draft_get(d.id).is_err(),
            "undo removes the whole draft"
        );

        let plain = store
            .draft_create_with(
                ComposeMode::Reply,
                None,
                Some(r.inserted[0].id),
                &crate::DraftFields {
                    body_html: Some("<p>Kurz.</p>".into()),
                    drop_quote: true,
                    subject: Some("  Andere Betreffzeile ".into()),
                    ..Default::default()
                },
                Actor::User,
            )
            .unwrap();
        assert_eq!(plain.body_html, "<p>Kurz.</p>");
        assert_eq!(plain.subject, "Andere Betreffzeile");
        let rec = store.draft_record(plain.id).unwrap();
        assert_eq!(
            rec.in_reply_to.as_deref(),
            Some("q@x"),
            "threading headers stay"
        );

        let new = store
            .draft_create_with(
                ComposeMode::New,
                Some(acc.id),
                None,
                &crate::DraftFields {
                    to: Some(vec![Address::new(Some("Kundin"), "kundin@example.com")]),
                    bcc: Some(vec![Address::new(None, "archiv@example.org")]),
                    subject: Some("Offerte".into()),
                    body_html: Some("<p>Anbei.</p>".into()),
                    ..Default::default()
                },
                Actor::User,
            )
            .unwrap();
        assert_eq!(new.bcc.len(), 1);
        assert_eq!(new.body_html, "<p>Anbei.</p>");
    }
}
