//! Read queries for the UI and MCP: thread lists, thread detail, search.

use std::collections::HashMap;

use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, Row, params, params_from_iter};
use serde::{Deserialize, Serialize};

use crate::accounts::folder_get;
use crate::error::{Error, OrNotFound, Result};
use crate::store::Store;
use crate::types::{
    Address, Attachment, Category, FolderRole, Id, MailboxView, MessageBody, MessageDetail,
    MessageFlags, PrivacyReport, RemoteImageScope, ThreadFilter, ThreadPage, ThreadQuery,
    ThreadSummary, UnifiedRole, UnixMs, UnsubscribeInfo,
};
use crate::util::{auth_results_pass, logo_domain};

pub const MAX_PAGE: u32 = 500;

/// Everything the app needs to build a [`MessageDetail`]: the raw (unsanitised) bodies, the
/// raw unsubscribe headers and the trust settings. Pass `html` through `stoke-privacy` first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageRecord {
    pub id: Id,
    pub thread_id: Id,
    pub account_id: Id,
    pub folder_id: Id,
    pub folder_role: FolderRole,
    pub uid: Option<u32>,
    pub message_id_header: Option<String>,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    pub from: Address,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub bcc: Vec<Address>,
    pub reply_to: Option<Address>,
    pub subject: String,
    pub date: UnixMs,
    pub flags: MessageFlags,
    pub category: Category,
    pub important: bool,
    pub summary: Option<String>,
    pub snippet: String,
    pub logo_domain: Option<String>,
    pub sender_verified: bool,
    /// False until the sync engine stored the body; fetch it on demand then.
    pub body_fetched: bool,
    /// Raw HTML as received. Untrusted.
    pub html: Option<String>,
    pub text: Option<String>,
    /// Remote images were allowed for this message ("once").
    pub remote_images_message: bool,
    /// The sender is trusted for remote images ("sender").
    pub remote_images_sender: bool,
    pub attachments: Vec<AttachmentRecord>,
    pub list_unsubscribe: Option<String>,
    pub list_unsubscribe_post: Option<String>,
    pub list_id: Option<String>,
    /// Raw `Authentication-Results` header as received, for callers that verify the sender themselves.
    pub authentication_results: Option<String>,
    /// The local draft this server copy belongs to, when the message is an editable draft.
    #[serde(default)]
    pub draft_id: Option<Id>,
}

impl MessageRecord {
    pub fn remote_images_allowed(&self) -> bool {
        self.remote_images_message || self.remote_images_sender
    }

    /// Builds the IPC type from the sanitised body and the privacy report. `body.pending` is
    /// set from `body_fetched`, whatever the caller passed.
    pub fn into_detail(
        self,
        body: MessageBody,
        privacy: PrivacyReport,
        unsubscribe: Option<UnsubscribeInfo>,
    ) -> MessageDetail {
        let body = MessageBody {
            pending: !self.body_fetched,
            ..body
        };
        MessageDetail {
            id: self.id,
            thread_id: self.thread_id,
            account_id: self.account_id,
            folder_id: self.folder_id,
            from: self.from,
            to: self.to,
            cc: self.cc,
            bcc: self.bcc,
            reply_to: self.reply_to,
            subject: self.subject,
            date: self.date,
            flags: self.flags,
            category: self.category,
            important: self.important,
            summary: self.summary,
            logo_domain: self.logo_domain,
            sender_verified: self.sender_verified,
            draft_id: self.draft_id,
            body,
            privacy,
            attachments: self.attachments.into_iter().map(|a| a.attachment).collect(),
            unsubscribe,
        }
    }
}

/// Attachment metadata plus what the app needs to fetch and serve it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentRecord {
    #[serde(flatten)]
    pub attachment: Attachment,
    pub message_id: Id,
    pub part_id: Option<String>,
    /// Without angle brackets, for `cid:` references.
    pub content_id: Option<String>,
    /// Cached file on disk, once downloaded.
    pub local_path: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Cursor {
    date: i64,
    id: Id,
}

impl Cursor {
    fn encode(self) -> String {
        format!("{}:{}", self.date, self.id)
    }

    fn decode(s: &str) -> Result<Cursor> {
        let bad = || Error::invalid("Ungültige Seitenmarke.");
        let (d, i) = s.split_once(':').ok_or_else(bad)?;
        Ok(Cursor {
            date: d.parse().map_err(|_| bad())?,
            id: i.parse().map_err(|_| bad())?,
        })
    }
}

/// Columns read by [`summary_from_row`], `t` being `threads`.
const SUMMARY_COLS: &str = "t.id, t.account_id, t.subject, t.snippet, t.sender_name, \
     t.sender_email, t.participants, t.logo_domain, t.message_count, t.important, t.starred, \
     t.has_attachments, t.category, t.has_draft, t.snoozed_until";

/// Reads [`SUMMARY_COLS`] followed by the date and unread count to show.
fn summary_from_row(r: &Row<'_>) -> rusqlite::Result<ThreadSummary> {
    let participants: String = r.get(6)?;
    let unread: i64 = r.get(16)?;
    Ok(ThreadSummary {
        id: r.get(0)?,
        draft_id: None,
        account_id: r.get(1)?,
        subject: r.get(2)?,
        snippet: r.get(3)?,
        sender: Address {
            name: r.get(4)?,
            email: r.get(5)?,
        },
        participants: serde_json::from_str(&participants).unwrap_or_default(),
        logo_domain: r.get(7)?,
        message_count: r.get(8)?,
        important: r.get(9)?,
        starred: r.get(10)?,
        has_attachments: r.get(11)?,
        category: r.get(12)?,
        is_draft: r.get(13)?,
        snoozed_until: r.get(14)?,
        date: r.get(15)?,
        unread: unread > 0,
    })
}

pub(crate) fn summaries_by_id(conn: &Connection, ids: &[Id]) -> Result<Vec<ThreadSummary>> {
    let sql = format!(
        "SELECT {SUMMARY_COLS}, t.last_date, t.unread_count FROM threads t WHERE t.id = ?1"
    );
    let mut stmt = conn.prepare_cached(&sql)?;
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        if let Some(s) = stmt.query_row([id], summary_from_row).optional()? {
            out.push(s);
        }
    }
    Ok(out)
}

/// Which rows of `thread_folders` a view covers.
enum Scope {
    Role(FolderRole),
    Folder(Id, FolderRole),
}

fn filter_sql(filter: ThreadFilter, alias: &str) -> String {
    match filter {
        ThreadFilter::All => String::new(),
        ThreadFilter::Important => format!(" AND {alias}.important = 1"),
        ThreadFilter::People => format!(" AND {alias}.category = 'person'"),
        ThreadFilter::Newsletters => format!(" AND {alias}.category = 'newsletter'"),
        ThreadFilter::Unread => format!(" AND {alias}.unread_count > 0"),
    }
}

impl Store {
    /// One page of a mailbox view. `total`, `unread` and `importantUnread` count threads in the
    /// view with the filter applied. Snoozed threads stay out of inbox views until due and are
    /// listed in the `snoozed` view meanwhile.
    pub fn threads_list(&self, query: &ThreadQuery) -> Result<ThreadPage> {
        self.threads_list_in(query, None)
    }

    /// Like `threads_list`, limited to threads of the given accounts. Pages are full and the
    /// counts cover only these accounts. A folder view of another account is "not found".
    pub fn threads_list_scoped(&self, query: &ThreadQuery, accounts: &[Id]) -> Result<ThreadPage> {
        self.threads_list_in(query, Some(accounts))
    }

    fn threads_list_in(&self, query: &ThreadQuery, accounts: Option<&[Id]>) -> Result<ThreadPage> {
        let now = self.now();
        let limit = query.limit.clamp(1, MAX_PAGE);
        let cursor = query.cursor.as_deref().map(Cursor::decode).transpose()?;
        let scope = accounts.map(serde_json::to_string).transpose()?;
        let scope = scope.as_deref();
        let role_view = |c: &Connection, role| {
            list_membership(
                c,
                Scope::Role(role),
                query.filter,
                limit,
                cursor,
                now,
                scope,
            )
        };
        self.read(|c| match query.view {
            MailboxView::Unified { role } => match role {
                UnifiedRole::Starred => list_threads_where(
                    c,
                    "t.starred = 1 AND ?1 IS NOT NULL",
                    now,
                    query.filter,
                    limit,
                    cursor,
                    scope,
                ),
                UnifiedRole::Snoozed => list_threads_where(
                    c,
                    "t.snoozed_until > ?1",
                    now,
                    query.filter,
                    limit,
                    cursor,
                    scope,
                ),
                UnifiedRole::Drafts => list_drafts(c, query.filter, limit, cursor, scope),
                UnifiedRole::Inbox => role_view(c, FolderRole::Inbox),
                UnifiedRole::Sent => role_view(c, FolderRole::Sent),
                UnifiedRole::Archive => role_view(c, FolderRole::Archive),
                UnifiedRole::Spam => role_view(c, FolderRole::Spam),
                UnifiedRole::Trash => role_view(c, FolderRole::Trash),
            },
            MailboxView::Folder { folder_id } => {
                let folder = folder_get(c, folder_id)?;
                if accounts.is_some_and(|a| !a.contains(&folder.account_id)) {
                    return Err(Error::not_found("Ordner", folder_id));
                }
                list_membership(
                    c,
                    Scope::Folder(folder_id, folder.role),
                    query.filter,
                    limit,
                    cursor,
                    now,
                    None,
                )
            }
        })
    }

    pub fn thread_summary(&self, thread_id: Id) -> Result<ThreadSummary> {
        self.read(|c| {
            summaries_by_id(c, &[thread_id])?
                .pop()
                .ok_or(Error::not_found("Konversation", thread_id))
        })
    }

    /// The messages of a thread, oldest first, with raw bodies and attachments. A message that
    /// exists in several folders (same Message-ID) appears once.
    pub fn thread_get(&self, thread_id: Id) -> Result<Vec<MessageRecord>> {
        self.read(|c| {
            let exists: bool = c
                .prepare_cached("SELECT EXISTS (SELECT 1 FROM threads WHERE id = ?1)")?
                .query_row([thread_id], |r| r.get(0))?;
            if !exists {
                return Err(Error::not_found("Konversation", thread_id));
            }
            let sql = format!("{RECORD_SELECT} WHERE m.thread_id = ?1 ORDER BY m.date, m.id");
            let mut stmt = c.prepare_cached(&sql)?;
            let rows: Vec<MessageRecord> = stmt
                .query_map([thread_id], record_from_row)?
                .collect::<rusqlite::Result<_>>()?;
            let mut best: HashMap<String, usize> = HashMap::new();
            let mut keep = vec![true; rows.len()];
            for (i, m) in rows.iter().enumerate() {
                let Some(key) = &m.message_id_header else {
                    continue;
                };
                match best.get(key) {
                    Some(&j) if copy_rank(&rows[j]) <= copy_rank(m) => keep[i] = false,
                    Some(&j) => {
                        keep[j] = false;
                        best.insert(key.clone(), i);
                    }
                    None => {
                        best.insert(key.clone(), i);
                    }
                }
            }
            let mut out: Vec<MessageRecord> = rows
                .into_iter()
                .zip(keep)
                .filter_map(|(m, k)| k.then_some(m))
                .collect();
            for m in &mut out {
                m.attachments = attachments_of(c, m.id)?;
            }
            Ok(out)
        })
    }

    pub fn message_get(&self, message_id: Id) -> Result<MessageRecord> {
        self.read(|c| message_get(c, message_id))
    }

    /// The inbox review needs one message body per thread and never reads attachment data.
    pub fn latest_inbox_message(&self, thread_id: Id) -> Result<Option<MessageRecord>> {
        self.read(|c| {
            let sql = format!(
                "{RECORD_SELECT} WHERE m.thread_id = ?1 AND f.role = 'inbox' AND m.draft = 0
                 ORDER BY m.date DESC, m.id DESC LIMIT 1"
            );
            Ok(c.prepare_cached(&sql)?
                .query_row([thread_id], record_from_row)
                .optional()?)
        })
    }

    /// Allows remote images for one message (`once`) or for its sender (`sender`).
    pub fn message_allow_remote_images(
        &self,
        message_id: Id,
        scope: RemoteImageScope,
    ) -> Result<MessageRecord> {
        self.write(|tx| {
            let rec = message_get(tx, message_id)?;
            match scope {
                RemoteImageScope::Once => {
                    tx.execute("UPDATE messages SET remote_images = 1 WHERE id = ?1", [message_id])?;
                }
                RemoteImageScope::Sender => {
                    tx.execute(
                        "INSERT INTO contacts (email, name, logo_domain, first_seen, last_seen, trust_images)
                         VALUES (?1, coalesce(?2, ''), ?3, ?4, ?4, 1)
                         ON CONFLICT (email) DO UPDATE SET trust_images = 1",
                        params![rec.from.email, rec.from.name, logo_domain(&rec.from.email), rec.date],
                    )?;
                }
            }
            message_get(tx, message_id)
        })
    }

    pub fn attachment_get(&self, attachment_id: Id) -> Result<AttachmentRecord> {
        self.read(|c| {
            let sql = format!("{ATTACHMENT_SELECT} WHERE id = ?1");
            c.prepare_cached(&sql)?
                .query_row([attachment_id], attachment_from_row)
                .or_not_found("Anhang", attachment_id)
        })
    }

    /// The attachment of a message with this Content-ID, for serving `cid:` images.
    pub fn attachment_by_content_id(
        &self,
        message_id: Id,
        content_id: &str,
    ) -> Result<Option<AttachmentRecord>> {
        self.read(|c| {
            let sql = format!("{ATTACHMENT_SELECT} WHERE message_id = ?1 AND content_id = ?2");
            Ok(c.prepare_cached(&sql)?
                .query_row(
                    params![message_id, content_id.trim_matches(['<', '>'])],
                    attachment_from_row,
                )
                .optional()?)
        })
    }

    pub fn attachment_set_local_path(&self, attachment_id: Id, path: Option<&str>) -> Result<()> {
        self.write(|tx| {
            let n = tx.execute(
                "UPDATE attachments SET local_path = ?2 WHERE id = ?1",
                params![attachment_id, path],
            )?;
            if n == 0 {
                return Err(Error::not_found("Anhang", attachment_id));
            }
            Ok(())
        })
    }

    /// Full-text search over subject, sender, recipients and body. Returns threads, newest
    /// match first. The input is plain user text: quotes group words, `from:`, `to:` and
    /// `subject:` (also `von:`, `an:`, `betreff:`) narrow a word to one field, and the last
    /// word matches as a prefix. FTS syntax in the input is never interpreted.
    pub fn search(&self, query: &str, limit: u32) -> Result<Vec<ThreadSummary>> {
        self.search_in(query, limit, None)
    }

    /// Like `search`, but only matches in the given accounts are considered, so the result is
    /// as long as it would be without the hidden accounts.
    pub fn search_scoped(
        &self,
        query: &str,
        limit: u32,
        accounts: &[Id],
    ) -> Result<Vec<ThreadSummary>> {
        self.search_in(query, limit, Some(accounts))
    }

    fn search_in(
        &self,
        query: &str,
        limit: u32,
        accounts: Option<&[Id]>,
    ) -> Result<Vec<ThreadSummary>> {
        let Some(fts) = crate::search::to_fts_query(query) else {
            return Ok(Vec::new());
        };
        let limit = limit.clamp(1, MAX_PAGE);
        let scope = accounts.map(serde_json::to_string).transpose()?;
        self.read(|c| {
            let scope_sql = if scope.is_some() {
                " AND m.account_id IN (SELECT value FROM json_each(?3))"
            } else {
                ""
            };
            let sql = format!(
                "WITH hits AS (
                   SELECT m.thread_id AS tid, max(m.date) AS d
                   FROM messages_fts JOIN messages m ON m.id = messages_fts.rowid
                   WHERE messages_fts MATCH ?1{scope_sql}
                   GROUP BY m.thread_id ORDER BY d DESC LIMIT ?2)
                 SELECT {SUMMARY_COLS}, t.last_date, t.unread_count
                 FROM hits JOIN threads t ON t.id = hits.tid ORDER BY hits.d DESC"
            );
            let mut stmt = c.prepare_cached(&sql)?;
            let values = with_scope(
                vec![Value::from(fts.clone()), Value::from(i64::from(limit))],
                scope.as_deref(),
            );
            let rows = stmt.query_map(params_from_iter(values), summary_from_row)?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }
}

/// Lower is preferred when the same message exists in several folders.
fn copy_rank(m: &MessageRecord) -> u8 {
    match m.folder_role {
        FolderRole::Inbox => 0,
        FolderRole::Custom => 1,
        FolderRole::Sent => 2,
        FolderRole::Archive => 3,
        FolderRole::Drafts => 4,
        FolderRole::Spam => 5,
        FolderRole::Trash => 6,
    }
}

/// Appends the JSON array of visible account ids as the last parameter, when scoped.
fn with_scope(mut values: Vec<Value>, accounts: Option<&str>) -> Vec<Value> {
    if let Some(a) = accounts {
        values.push(Value::from(a.to_owned()));
    }
    values
}

fn list_membership(
    c: &Connection,
    scope: Scope,
    filter: ThreadFilter,
    limit: u32,
    cursor: Option<Cursor>,
    now: i64,
    accounts: Option<&str>,
) -> Result<ThreadPage> {
    let (scope_sql, scope_value, role) = match scope {
        Scope::Role(role) => (
            "tf.role = ?1",
            rusqlite::types::Value::Text(role.as_str().to_owned()),
            role,
        ),
        Scope::Folder(id, role) => (
            "tf.folder_id = ?1",
            rusqlite::types::Value::Integer(id),
            role,
        ),
    };
    let snooze_sql = if role == FolderRole::Inbox {
        " AND (tf.snoozed_until IS NULL OR tf.snoozed_until <= ?2)"
    } else {
        " AND ?2 = ?2"
    };
    let filter_sql = filter_sql(filter, "tf");
    let (c_date, c_id) = cursor.map_or((i64::MAX, i64::MAX), |c| (c.date, c.id));
    // The unary `+` keeps SQLite on the role index (already in date order) instead of
    // turning the folder list into index lookups that need a sort.
    let accounts_sql = |param: u8| {
        if accounts.is_some() {
            format!(
                " AND +tf.folder_id IN (SELECT id FROM folders
                   WHERE account_id IN (SELECT value FROM json_each(?{param})))"
            )
        } else {
            String::new()
        }
    };

    let sql = format!(
        "SELECT {SUMMARY_COLS}, tf.last_date, tf.unread_count
         FROM thread_folders tf JOIN threads t ON t.id = tf.thread_id
         WHERE {scope_sql}{snooze_sql}{filter_sql}{} AND (tf.last_date, tf.thread_id) < (?3, ?4)
         ORDER BY tf.last_date DESC, tf.thread_id DESC LIMIT ?5",
        accounts_sql(6)
    );
    let mut stmt = c.prepare_cached(&sql)?;
    let values = with_scope(
        vec![
            scope_value.clone(),
            Value::from(now),
            Value::from(c_date),
            Value::from(c_id),
            Value::from(i64::from(limit) + 1),
        ],
        accounts,
    );
    let mut threads: Vec<ThreadSummary> = stmt
        .query_map(params_from_iter(values), summary_from_row)?
        .collect::<rusqlite::Result<_>>()?;
    let next_cursor = page_cursor(&mut threads, limit);

    let count_sql = format!(
        "SELECT count(*) FROM thread_folders tf WHERE {scope_sql}{snooze_sql}{filter_sql}{}",
        accounts_sql(3)
    );
    let count = |extra: &str| -> Result<i64> {
        let values = with_scope(vec![scope_value.clone(), Value::from(now)], accounts);
        Ok(c.prepare_cached(&format!("{count_sql}{extra}"))?
            .query_row(params_from_iter(values), |r| r.get(0))?)
    };
    let total = count("")?;
    let unread = count(" AND tf.unread_count > 0")?;
    let important_unread = count(" AND tf.unread_count > 0 AND tf.important = 1")?;
    Ok(ThreadPage {
        threads,
        next_cursor,
        total,
        unread,
        important_unread,
    })
}

fn page_cursor(threads: &mut Vec<ThreadSummary>, limit: u32) -> Option<String> {
    if threads.len() > limit as usize {
        threads.truncate(limit as usize);
        threads.last().map(|t| {
            Cursor {
                date: t.date,
                id: t.id,
            }
            .encode()
        })
    } else {
        None
    }
}

/// Thread-level views (starred, snoozed) read `threads` directly. `base` may use `?1`, which
/// is bound to `now`.
fn list_threads_where(
    c: &Connection,
    base: &str,
    now: i64,
    filter: ThreadFilter,
    limit: u32,
    cursor: Option<Cursor>,
    accounts: Option<&str>,
) -> Result<ThreadPage> {
    let filter_sql = filter_sql(filter, "t");
    let (c_date, c_id) = cursor.map_or((i64::MAX, i64::MAX), |c| (c.date, c.id));
    let accounts_sql = |param: u8| {
        if accounts.is_some() {
            format!(" AND t.account_id IN (SELECT value FROM json_each(?{param}))")
        } else {
            String::new()
        }
    };
    let sql = format!(
        "SELECT {SUMMARY_COLS}, t.last_date, t.unread_count FROM threads t
         WHERE {base}{filter_sql}{} AND (t.last_date, t.id) < (?2, ?3)
         ORDER BY t.last_date DESC, t.id DESC LIMIT ?4",
        accounts_sql(5)
    );
    let values = with_scope(
        vec![
            Value::from(now),
            Value::from(c_date),
            Value::from(c_id),
            Value::from(i64::from(limit) + 1),
        ],
        accounts,
    );
    let mut threads: Vec<ThreadSummary> = c
        .prepare_cached(&sql)?
        .query_map(params_from_iter(values), summary_from_row)?
        .collect::<rusqlite::Result<_>>()?;
    let next_cursor = page_cursor(&mut threads, limit);
    let count_sql = format!(
        "SELECT count(*) FROM threads t WHERE {base}{filter_sql}{}",
        accounts_sql(2)
    );
    let count = |extra: &str| -> Result<i64> {
        let values = with_scope(vec![Value::from(now)], accounts);
        Ok(c.prepare_cached(&format!("{count_sql}{extra}"))?
            .query_row(params_from_iter(values), |r| r.get(0))?)
    };
    let total = count("")?;
    let unread = count(" AND t.unread_count > 0")?;
    let important_unread = count(" AND t.unread_count > 0 AND t.important = 1")?;
    Ok(ThreadPage {
        threads,
        next_cursor,
        total,
        unread,
        important_unread,
    })
}

/// The unified drafts view lists local drafts (server drafts are mirrored into the drafts
/// table on ingest, so nothing appears twice). Here `id` and `draft_id` are the draft id.
fn list_drafts(
    c: &Connection,
    filter: ThreadFilter,
    limit: u32,
    cursor: Option<Cursor>,
    accounts: Option<&str>,
) -> Result<ThreadPage> {
    if !matches!(filter, ThreadFilter::All | ThreadFilter::People) {
        return Ok(ThreadPage {
            threads: Vec::new(),
            next_cursor: None,
            total: 0,
            unread: 0,
            important_unread: 0,
        });
    }
    let (c_date, c_id) = cursor.map_or((i64::MAX, i64::MAX), |c| (c.date, c.id));
    let accounts_sql = |param: u8| {
        if accounts.is_some() {
            format!(" AND d.account_id IN (SELECT value FROM json_each(?{param}))")
        } else {
            String::new()
        }
    };
    let mut stmt = c.prepare_cached(&format!(
        "SELECT d.id, d.account_id, d.subject, d.body_html, a.display_name, a.email, d.to_json,
                d.cc_json, d.updated_at,
                EXISTS (SELECT 1 FROM draft_attachments x WHERE x.draft_id = d.id)
         FROM drafts d JOIN accounts a ON a.id = d.account_id
         WHERE (d.updated_at, d.id) < (?1, ?2){}
         ORDER BY d.updated_at DESC, d.id DESC LIMIT ?3",
        accounts_sql(4)
    ))?;
    let values = with_scope(
        vec![
            Value::from(c_date),
            Value::from(c_id),
            Value::from(i64::from(limit) + 1),
        ],
        accounts,
    );
    let mut threads: Vec<ThreadSummary> = stmt
        .query_map(params_from_iter(values), |r| {
            let body: String = r.get(3)?;
            let to: String = r.get(6)?;
            let cc: String = r.get(7)?;
            let mut participants: Vec<Address> = serde_json::from_str(&to).unwrap_or_default();
            participants.extend(serde_json::from_str::<Vec<Address>>(&cc).unwrap_or_default());
            let display: String = r.get(4)?;
            let id: Id = r.get(0)?;
            Ok(ThreadSummary {
                id,
                draft_id: Some(id),
                account_id: r.get(1)?,
                subject: r.get(2)?,
                snippet: crate::util::make_snippet(&crate::util::html_to_text(&body), 200),
                sender: Address::new(Some(&display), &r.get::<_, String>(5)?),
                logo_domain: participants.first().and_then(|a| logo_domain(&a.email)),
                participants,
                date: r.get(8)?,
                message_count: 1,
                unread: false,
                important: false,
                starred: false,
                has_attachments: r.get(9)?,
                category: Category::Person,
                is_draft: true,
                snoozed_until: None,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    let next_cursor = page_cursor(&mut threads, limit);
    let total: i64 = c.query_row(
        &format!(
            "SELECT count(*) FROM drafts d WHERE 1 = 1{}",
            accounts_sql(1)
        ),
        params_from_iter(with_scope(Vec::new(), accounts)),
        |r| r.get(0),
    )?;
    Ok(ThreadPage {
        threads,
        next_cursor,
        total,
        unread: 0,
        important_unread: 0,
    })
}

const RECORD_SELECT: &str = "SELECT m.id, m.thread_id, m.account_id, m.folder_id, f.role, m.uid, \
     m.message_id, m.in_reply_to, m.refs, m.from_name, m.from_email, m.to_json, m.cc_json, \
     m.bcc_json, m.reply_to_json, m.subject, m.date, m.seen, m.starred, m.answered, m.draft, \
     m.category, m.important, m.summary, m.snippet, m.auth_results, b.message_id IS NOT NULL, \
     b.html, b.text, m.remote_images, coalesce(c.trust_images, 0), m.list_unsubscribe, \
     m.list_unsubscribe_post, m.list_id, \
     (SELECT d.id FROM drafts d WHERE d.server_message_id = m.id ORDER BY d.id LIMIT 1) \
     FROM messages m JOIN folders f ON f.id = m.folder_id \
     LEFT JOIN message_bodies b ON b.message_id = m.id \
     LEFT JOIN contacts c ON c.email = m.from_email";

fn record_from_row(r: &Row<'_>) -> rusqlite::Result<MessageRecord> {
    let json_list = |i: usize| -> rusqlite::Result<Vec<Address>> {
        let s: String = r.get(i)?;
        Ok(serde_json::from_str(&s).unwrap_or_default())
    };
    let refs: String = r.get(8)?;
    let reply_to: Option<String> = r.get(14)?;
    let from_email: String = r.get(10)?;
    let auth: Option<String> = r.get(25)?;
    Ok(MessageRecord {
        id: r.get(0)?,
        thread_id: r.get(1)?,
        account_id: r.get(2)?,
        folder_id: r.get(3)?,
        folder_role: r.get(4)?,
        uid: r.get(5)?,
        message_id_header: r.get(6)?,
        in_reply_to: r.get(7)?,
        references: refs.split_whitespace().map(str::to_owned).collect(),
        from: Address {
            name: r.get(9)?,
            email: from_email.clone(),
        },
        to: json_list(11)?,
        cc: json_list(12)?,
        bcc: json_list(13)?,
        reply_to: reply_to.and_then(|s| serde_json::from_str(&s).ok()),
        subject: r.get(15)?,
        date: r.get(16)?,
        flags: MessageFlags {
            seen: r.get(17)?,
            starred: r.get(18)?,
            answered: r.get(19)?,
            draft: r.get(20)?,
        },
        category: r.get(21)?,
        important: r.get(22)?,
        summary: r.get(23)?,
        snippet: r.get(24)?,
        logo_domain: logo_domain(&from_email),
        sender_verified: auth.as_deref().is_some_and(auth_results_pass),
        body_fetched: r.get(26)?,
        html: r.get(27)?,
        text: r.get(28)?,
        remote_images_message: r.get(29)?,
        remote_images_sender: r.get(30)?,
        attachments: Vec::new(),
        list_unsubscribe: r.get(31)?,
        list_unsubscribe_post: r.get(32)?,
        list_id: r.get(33)?,
        authentication_results: auth,
        draft_id: r.get(34)?,
    })
}

pub(crate) fn message_get(c: &Connection, message_id: Id) -> Result<MessageRecord> {
    let sql = format!("{RECORD_SELECT} WHERE m.id = ?1");
    let mut rec = c
        .prepare_cached(&sql)?
        .query_row([message_id], record_from_row)
        .or_not_found("Nachricht", message_id)?;
    rec.attachments = attachments_of(c, message_id)?;
    Ok(rec)
}

const ATTACHMENT_SELECT: &str = "SELECT id, filename, mime, size, inline, message_id, part_id, \
     content_id, local_path FROM attachments";

fn attachment_from_row(r: &Row<'_>) -> rusqlite::Result<AttachmentRecord> {
    Ok(AttachmentRecord {
        attachment: Attachment {
            id: r.get(0)?,
            filename: r.get(1)?,
            mime: r.get(2)?,
            size: r.get(3)?,
            inline: r.get(4)?,
        },
        message_id: r.get(5)?,
        part_id: r.get(6)?,
        content_id: r.get(7)?,
        local_path: r.get(8)?,
    })
}

fn attachments_of(c: &Connection, message_id: Id) -> Result<Vec<AttachmentRecord>> {
    let sql = format!("{ATTACHMENT_SELECT} WHERE message_id = ?1 ORDER BY id");
    let mut stmt = c.prepare_cached(&sql)?;
    let rows = stmt.query_map([message_id], attachment_from_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

#[cfg(test)]
mod tests {
    use crate::testutil::*;
    use crate::types::*;

    fn page(
        store: &crate::Store,
        view: MailboxView,
        filter: ThreadFilter,
        limit: u32,
        cursor: Option<String>,
    ) -> ThreadPage {
        store
            .threads_list(&ThreadQuery {
                view,
                filter,
                limit,
                cursor,
            })
            .unwrap()
    }

    const INBOX: MailboxView = MailboxView::Unified {
        role: UnifiedRole::Inbox,
    };

    #[test]
    fn keyset_pagination_visits_every_thread_once() {
        let (store, acc) = store_with_account();
        let acc2 = add_account(&store, "second@example.net");
        let mut batch = Vec::new();
        for i in 0..25u32 {
            // Equal dates exercise the id tie-breaker.
            batch.push(msg(
                i + 1,
                &format!("Betreff {i}"),
                "a@example.org",
                1_000 + i64::from(i / 3),
            ));
        }
        store.messages_upsert(acc.inbox, &batch).unwrap();
        store
            .messages_upsert(
                acc2.inbox,
                &[msg(1, "Zweites Konto", "b@example.org", 5_000)],
            )
            .unwrap();

        let mut seen = Vec::new();
        let mut cursor = None;
        loop {
            let p = page(&store, INBOX, ThreadFilter::All, 7, cursor.clone());
            assert_eq!(p.total, 26);
            assert_eq!(p.unread, 26);
            seen.extend(p.threads.iter().map(|t| (t.date, t.id)));
            cursor = p.next_cursor;
            if cursor.is_none() {
                break;
            }
        }
        assert_eq!(seen.len(), 26);
        let mut sorted = seen.clone();
        sorted.sort_by(|a, b| b.cmp(a));
        assert_eq!(seen, sorted, "strictly newest first");
        sorted.dedup();
        assert_eq!(sorted.len(), 26);

        let folder_page = page(
            &store,
            MailboxView::Folder {
                folder_id: acc2.inbox,
            },
            ThreadFilter::All,
            50,
            None,
        );
        assert_eq!(folder_page.total, 1);
        assert_eq!(folder_page.threads[0].subject, "Zweites Konto");
        assert!(matches!(
            store.threads_list(&ThreadQuery {
                view: INBOX,
                filter: ThreadFilter::All,
                limit: 5,
                cursor: Some("garbage".into()),
            }),
            Err(crate::Error::Invalid(_))
        ));
    }

    #[test]
    fn filters_and_counts() {
        let (store, acc) = store_with_account();
        let mut news = msg(1, "Newsletter", "news@shop.example.com", 1_000);
        news.category = Some(Category::Newsletter);
        let mut person = msg(2, "Hallo", "anna@example.org", 2_000);
        person.category = Some(Category::Person);
        person.important = Some(true);
        let mut read = msg(3, "Gelesen", "beat@example.org", 3_000);
        read.flags.seen = true;
        read.category = Some(Category::Person);
        store
            .messages_upsert(acc.inbox, &[news, person, read])
            .unwrap();

        let all = page(&store, INBOX, ThreadFilter::All, 50, None);
        assert_eq!((all.total, all.unread, all.important_unread), (3, 2, 1));
        let people = page(&store, INBOX, ThreadFilter::People, 50, None);
        assert_eq!(people.total, 2);
        let news = page(&store, INBOX, ThreadFilter::Newsletters, 50, None);
        assert_eq!(news.total, 1);
        assert_eq!(news.threads[0].category, Category::Newsletter);
        let important = page(&store, INBOX, ThreadFilter::Important, 50, None);
        assert_eq!(important.threads.len(), 1);
        let unread = page(&store, INBOX, ThreadFilter::Unread, 50, None);
        assert_eq!(unread.total, 2);
        assert!(unread.threads.iter().all(|t| t.unread));
    }

    #[test]
    fn snoozed_threads_leave_inbox_until_due() {
        let (store, acc) = store_with_account();
        store.set_clock(Some(10_000));
        let r = store
            .messages_upsert(
                acc.inbox,
                &[
                    msg(1, "Später", "a@example.org", 1_000),
                    msg(2, "Jetzt", "b@example.org", 2_000),
                ],
            )
            .unwrap();
        let later = r.inserted[0].thread_id;
        store
            .apply_thread_action(
                &[later],
                &ThreadAction::Snooze { until: 20_000 },
                Actor::User,
            )
            .unwrap();
        let p = page(&store, INBOX, ThreadFilter::All, 50, None);
        assert_eq!(p.total, 1);
        assert_eq!(p.threads[0].subject, "Jetzt");
        let snoozed = MailboxView::Unified {
            role: UnifiedRole::Snoozed,
        };
        let s = page(&store, snoozed, ThreadFilter::All, 50, None);
        assert_eq!((s.total, s.unread), (1, 1));
        assert_eq!(s.threads[0].id, later);
        assert_eq!(s.threads[0].snoozed_until, Some(20_000));
        assert_eq!(s.threads[0].draft_id, None);
        assert_eq!(
            page(&store, snoozed, ThreadFilter::Newsletters, 50, None).total,
            0
        );
        store.set_clock(Some(20_000));
        assert_eq!(
            page(&store, snoozed, ThreadFilter::All, 50, None).total,
            0,
            "due threads leave the snoozed view"
        );
        let p = page(&store, INBOX, ThreadFilter::All, 50, None);
        assert_eq!(
            p.total, 2,
            "due snooze is visible even before the waker runs"
        );
        assert_eq!(store.snooze_wake_due().unwrap(), vec![later]);
        let p = page(&store, INBOX, ThreadFilter::All, 50, None);
        assert_eq!(p.threads[0].id, later, "woken thread moves to the top");
        assert_eq!(p.threads[0].date, 20_000);
        assert_eq!(p.threads[0].snoozed_until, None);
    }

    #[test]
    fn snoozed_view_paginates() {
        let (store, acc) = store_with_account();
        store.set_clock(Some(1_000));
        let batch: Vec<_> = (0..5u32)
            .map(|i| msg(i + 1, &format!("T{i}"), "a@example.org", 100))
            .collect();
        let r = store.messages_upsert(acc.inbox, &batch).unwrap();
        let ids: Vec<Id> = r.inserted.iter().map(|m| m.thread_id).collect();
        store
            .apply_thread_action(&ids, &ThreadAction::Snooze { until: 5_000 }, Actor::User)
            .unwrap();
        let view = MailboxView::Unified {
            role: UnifiedRole::Snoozed,
        };
        let mut seen = Vec::new();
        let mut cursor = None;
        loop {
            let p = page(&store, view, ThreadFilter::All, 2, cursor);
            assert_eq!(p.total, 5);
            seen.extend(p.threads.iter().map(|t| t.id));
            cursor = p.next_cursor;
            if cursor.is_none() {
                break;
            }
        }
        seen.sort_unstable();
        let mut expected = ids.clone();
        expected.sort_unstable();
        assert_eq!(seen, expected);
        assert_eq!(page(&store, INBOX, ThreadFilter::All, 50, None).total, 0);
    }

    #[test]
    fn starred_and_role_views() {
        let (store, acc) = store_with_account();
        let mut a = msg(1, "Stern", "a@example.org", 1_000);
        a.flags.starred = true;
        store.messages_upsert(acc.inbox, &[a]).unwrap();
        store
            .messages_upsert(acc.sent, &[msg(1, "Gesendet", "acc@example.org", 2_000)])
            .unwrap();
        let starred = page(
            &store,
            MailboxView::Unified {
                role: UnifiedRole::Starred,
            },
            ThreadFilter::All,
            50,
            None,
        );
        assert_eq!(starred.total, 1);
        assert!(starred.threads[0].starred);
        let sent = page(
            &store,
            MailboxView::Unified {
                role: UnifiedRole::Sent,
            },
            ThreadFilter::All,
            50,
            None,
        );
        assert_eq!(sent.total, 1);
        assert_eq!(sent.threads[0].subject, "Gesendet");
    }

    #[test]
    fn search_is_safe_and_finds_fields() {
        let (store, acc) = store_with_account();
        let mut m = msg(1, "Offerte für Küche", "anna@example.org", 1_000);
        m.to = vec![Address::new(Some("Beat Beispiel"), "beat@example.net")];
        store.messages_upsert(acc.inbox, &[m]).unwrap();
        store
            .messages_upsert(acc.inbox, &[msg(2, "Anderes", "carla@example.com", 2_000)])
            .unwrap();
        assert_eq!(store.search("offerte", 10).unwrap().len(), 1);
        assert_eq!(
            store.search("kuche", 10).unwrap().len(),
            1,
            "diacritics folded"
        );
        assert_eq!(
            store.search("Offe", 10).unwrap().len(),
            1,
            "prefix on last word"
        );
        assert_eq!(store.search("from:anna", 10).unwrap().len(), 1);
        assert_eq!(store.search("von:beat", 10).unwrap().len(), 0);
        assert_eq!(store.search("an:beat", 10).unwrap().len(), 1);
        assert_eq!(store.search("anna@example.org", 10).unwrap().len(), 1);
        assert_eq!(store.search("\"für Küche\"", 10).unwrap().len(), 1);
        for nasty in [
            "\"", "*", "a OR", "NEAR(", "subject:", "-", "AND", "col:x \"", "''", "^x", "((",
        ] {
            store.search(nasty, 10).unwrap();
        }
        assert!(store.search("   ", 10).unwrap().is_empty());
    }

    #[test]
    fn thread_get_returns_records_with_attachments() {
        let (store, acc) = store_with_account();
        let mut m = msg(1, "Mit Anhang", "anna@example.org", 1_000);
        m.headers.authentication_results = Some("mx.example; dkim=pass".into());
        m.headers.list_unsubscribe = Some("<https://example.org/u>".into());
        m.attachments = Some(vec![
            crate::AttachmentInput {
                part_id: Some("2".into()),
                filename: "plan.pdf".into(),
                mime: "application/pdf".into(),
                size: 1234,
                inline: false,
                content_id: None,
            },
            crate::AttachmentInput {
                part_id: Some("3".into()),
                filename: "logo.png".into(),
                mime: "image/png".into(),
                size: 10,
                inline: true,
                content_id: Some("<logo@x>".into()),
            },
        ]);
        let r = store.messages_upsert(acc.inbox, &[m]).unwrap();
        let recs = store.thread_get(r.inserted[0].thread_id).unwrap();
        assert_eq!(recs.len(), 1);
        let rec = &recs[0];
        assert!(rec.sender_verified);
        assert!(!rec.body_fetched);
        assert_eq!(rec.attachments.len(), 2);
        assert!(store.thread_summary(rec.thread_id).unwrap().has_attachments);
        let cid = store
            .attachment_by_content_id(rec.id, "<logo@x>")
            .unwrap()
            .unwrap();
        assert_eq!(cid.attachment.filename, "logo.png");
        let detail = rec.clone().into_detail(
            MessageBody {
                html: None,
                text: Some("x".into()),
                remote_images_allowed: rec.remote_images_allowed(),
                pending: false,
            },
            PrivacyReport::default(),
            None,
        );
        assert_eq!(detail.attachments.len(), 2);
        assert!(detail.body.pending, "no body fetched yet");

        store
            .message_store_body(
                rec.id,
                &crate::BodyInput {
                    html: None,
                    text: Some("Hallo".into()),
                },
            )
            .unwrap();
        let fetched = store.message_get(rec.id).unwrap();
        let body = MessageBody {
            html: None,
            text: fetched.text.clone(),
            remote_images_allowed: false,
            pending: true,
        };
        let detail = fetched.into_detail(body, PrivacyReport::default(), None);
        assert!(!detail.body.pending);
        let json = serde_json::to_value(&detail.body).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"html": null, "text": "Hallo", "remoteImagesAllowed": false, "pending": false})
        );

        let rec2 = store
            .message_allow_remote_images(rec.id, RemoteImageScope::Sender)
            .unwrap();
        assert!(rec2.remote_images_sender);
        assert!(
            store
                .contact_by_email("anna@example.org")
                .unwrap()
                .unwrap()
                .trust_images
        );
    }

    /// Two accounts with interleaved mail; the second is hidden from the caller.
    fn two_accounts() -> (crate::Store, TestAccount, TestAccount) {
        let (store, acc) = store_with_account();
        let hidden = add_account(&store, "geheim@example.net");
        for i in 0..10u32 {
            let mut v = msg(
                i + 1,
                &format!("Projekt sichtbar {i}"),
                "anna@example.org",
                1_000 + i64::from(i) * 10,
            );
            v.flags.seen = i % 2 == 0;
            v.flags.starred = i < 3;
            store.messages_upsert(acc.inbox, &[v]).unwrap();
            // Hidden mail is always newer, so filtering after the fact would starve pages.
            let mut h = msg(
                i + 1,
                &format!("Projekt geheim {i}"),
                "beat@example.com",
                1_005 + i64::from(i) * 10,
            );
            h.flags.starred = true;
            store.messages_upsert(hidden.inbox, &[h]).unwrap();
        }
        (store, acc, hidden)
    }

    fn scoped(
        store: &crate::Store,
        view: MailboxView,
        filter: ThreadFilter,
        limit: u32,
        cursor: Option<String>,
        accounts: &[Id],
    ) -> ThreadPage {
        store
            .threads_list_scoped(
                &ThreadQuery {
                    view,
                    filter,
                    limit,
                    cursor,
                },
                accounts,
            )
            .unwrap()
    }

    #[test]
    fn scoped_lists_fill_pages_and_count_only_visible_accounts() {
        let (store, acc, hidden) = two_accounts();
        let visible = [acc.id];
        let all = page(&store, INBOX, ThreadFilter::All, 50, None);
        assert_eq!(all.total, 20);

        let mut seen = Vec::new();
        let mut sizes = Vec::new();
        let mut cursor = None;
        loop {
            let p = scoped(&store, INBOX, ThreadFilter::All, 4, cursor, &visible);
            assert_eq!((p.total, p.unread), (10, 5));
            assert!(p.threads.iter().all(|t| t.account_id == acc.id));
            sizes.push(p.threads.len());
            seen.extend(p.threads.iter().map(|t| t.id));
            cursor = p.next_cursor;
            if cursor.is_none() {
                break;
            }
        }
        assert_eq!(sizes, vec![4, 4, 2], "pages are full");
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), 10);

        let unread = scoped(&store, INBOX, ThreadFilter::Unread, 50, None, &visible);
        assert_eq!((unread.total, unread.threads.len()), (5, 5));

        let starred = MailboxView::Unified {
            role: UnifiedRole::Starred,
        };
        let s = scoped(&store, starred, ThreadFilter::All, 2, None, &visible);
        assert_eq!((s.total, s.threads.len()), (3, 2));
        assert!(s.threads.iter().all(|t| t.account_id == acc.id));

        let hidden_folder = MailboxView::Folder {
            folder_id: hidden.inbox,
        };
        let err = store
            .threads_list_scoped(
                &ThreadQuery {
                    view: hidden_folder,
                    filter: ThreadFilter::All,
                    limit: 5,
                    cursor: None,
                },
                &visible,
            )
            .unwrap_err();
        assert!(matches!(err, crate::Error::NotFound { .. }));
        let own_folder = MailboxView::Folder {
            folder_id: acc.inbox,
        };
        assert_eq!(
            scoped(&store, own_folder, ThreadFilter::All, 50, None, &visible).total,
            10
        );

        let none = scoped(&store, INBOX, ThreadFilter::All, 50, None, &[]);
        assert_eq!((none.total, none.threads.len()), (0, 0));

        store
            .draft_create(ComposeMode::New, Some(hidden.id), None, Actor::User)
            .unwrap();
        store
            .draft_create(ComposeMode::New, Some(acc.id), None, Actor::User)
            .unwrap();
        let drafts = MailboxView::Unified {
            role: UnifiedRole::Drafts,
        };
        let d = scoped(&store, drafts, ThreadFilter::All, 50, None, &visible);
        assert_eq!((d.total, d.threads.len()), (1, 1));
        assert_eq!(d.threads[0].account_id, acc.id);
    }

    #[test]
    fn scoped_role_list_keeps_the_date_index() {
        let (store, acc, _) = two_accounts();
        let plan: Vec<String> = store
            .read(|c| {
                let sql = "EXPLAIN QUERY PLAN SELECT tf.thread_id FROM thread_folders tf
                     WHERE tf.role = 'inbox' AND +tf.folder_id IN (SELECT id FROM folders
                       WHERE account_id IN (SELECT value FROM json_each(?1)))
                     ORDER BY tf.last_date DESC, tf.thread_id DESC LIMIT 5";
                let mut s = c.prepare(sql)?;
                let rows = s.query_map([format!("[{}]", acc.id)], |r| r.get::<_, String>(3))?;
                Ok(rows.collect::<rusqlite::Result<_>>()?)
            })
            .unwrap();
        let plan = plan.join(" | ");
        assert!(plan.contains("thread_folders_role"), "{plan}");
        assert!(!plan.contains("TEMP B-TREE FOR ORDER BY"), "{plan}");
    }

    #[test]
    fn scoped_search_never_returns_hidden_hits() {
        let (store, acc, _) = two_accounts();
        let everything = store.search("projekt", 50).unwrap();
        assert_eq!(everything.len(), 20);
        let hits = store.search_scoped("projekt", 3, &[acc.id]).unwrap();
        assert_eq!(hits.len(), 3, "the limit is filled from visible matches");
        assert!(hits.iter().all(|t| t.account_id == acc.id));
        assert!(
            store
                .search_scoped("geheim", 10, &[acc.id])
                .unwrap()
                .is_empty()
        );
        assert!(store.search_scoped("projekt", 10, &[]).unwrap().is_empty());
        assert_eq!(store.search_scoped("geheim", 10, &[]).unwrap().len(), 0);
    }
}
