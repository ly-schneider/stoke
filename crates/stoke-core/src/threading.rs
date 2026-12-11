//! Thread assignment and the denormalised thread aggregates.
//!
//! A message joins the thread that already knows its Message-ID, its In-Reply-To or any of its
//! References (`thread_refs` records every id a thread has seen, so replies that arrive before
//! their parent still meet). When those ids point at several threads, the threads are merged.
//! Replies without a known reference fall back to the normalised subject within one account
//! and a time window. Aggregates and per-folder membership are rewritten in the same
//! transaction as the change, so listing never aggregates at read time.

use std::collections::{BTreeMap, HashMap, HashSet};

use rusqlite::{Connection, OptionalExtension, params};

use crate::error::Result;
use crate::types::{Address, Category, FolderRole, Id};
use crate::util::{logo_domain, normalize_subject};

/// How far apart a reply and a thread may be for the subject fallback.
const SUBJECT_WINDOW_MS: i64 = 60 * 86_400_000;
const MAX_PARTICIPANTS: usize = 10;

pub(crate) struct ThreadKeys<'a> {
    pub account_id: Id,
    pub message_id: Option<&'a str>,
    pub in_reply_to: Option<&'a str>,
    pub refs: &'a [String],
    pub subject: &'a str,
    /// The subject had a reply prefix, or the message carries reply headers.
    pub is_reply: bool,
    pub date: i64,
}

/// Finds or creates the thread for a new message and records its ids. Threads merged into the
/// result are deleted; the caller recomputes the returned thread.
pub(crate) fn assign_thread(conn: &Connection, keys: &ThreadKeys<'_>) -> Result<Id> {
    let mut candidates: Vec<&str> = keys.refs.iter().map(String::as_str).collect();
    candidates.extend(keys.in_reply_to);
    candidates.extend(keys.message_id);

    let mut found: Vec<Id> = Vec::new();
    {
        let mut stmt = conn.prepare_cached(
            "SELECT thread_id FROM thread_refs WHERE account_id = ?1 AND ref = ?2",
        )?;
        for c in &candidates {
            if let Some(t) = stmt
                .query_row(params![keys.account_id, c], |r| r.get::<_, Id>(0))
                .optional()?
                && !found.contains(&t)
            {
                found.push(t);
            }
        }
    }

    let thread_id = if let Some(&target) = found.iter().min() {
        for &other in found.iter().filter(|&&t| t != target) {
            merge_into(conn, other, target)?;
        }
        target
    } else if let Some(t) = subject_match(conn, keys)? {
        t
    } else {
        conn.prepare_cached(
            "INSERT INTO threads (account_id, subject, norm_subject, last_date) VALUES (?1, ?2, ?3, ?4)",
        )?
        .execute(params![
            keys.account_id,
            keys.subject,
            normalize_subject(keys.subject),
            keys.date
        ])?;
        conn.last_insert_rowid()
    };

    let mut stmt = conn.prepare_cached(
        "INSERT OR IGNORE INTO thread_refs (account_id, ref, thread_id) VALUES (?1, ?2, ?3)",
    )?;
    for c in &candidates {
        stmt.execute(params![keys.account_id, c, thread_id])?;
    }
    Ok(thread_id)
}

fn subject_match(conn: &Connection, keys: &ThreadKeys<'_>) -> Result<Option<Id>> {
    if !keys.is_reply {
        return Ok(None);
    }
    let norm = normalize_subject(keys.subject);
    if norm.is_empty() {
        return Ok(None);
    }
    Ok(conn
        .prepare_cached(
            "SELECT id FROM threads WHERE account_id = ?1 AND norm_subject = ?2
               AND last_date BETWEEN ?3 AND ?4
             ORDER BY last_date DESC LIMIT 1",
        )?
        .query_row(
            params![
                keys.account_id,
                norm,
                keys.date - SUBJECT_WINDOW_MS,
                keys.date + SUBJECT_WINDOW_MS
            ],
            |r| r.get(0),
        )
        .optional()?)
}

fn merge_into(conn: &Connection, from: Id, into: Id) -> Result<()> {
    conn.prepare_cached("UPDATE messages SET thread_id = ?2 WHERE thread_id = ?1")?
        .execute(params![from, into])?;
    conn.prepare_cached("UPDATE thread_refs SET thread_id = ?2 WHERE thread_id = ?1")?
        .execute(params![from, into])?;
    conn.prepare_cached(
        "UPDATE threads SET snoozed_until = (SELECT snoozed_until FROM threads WHERE id = ?1)
         WHERE id = ?2 AND snoozed_until IS NULL",
    )?
    .execute(params![from, into])?;
    conn.prepare_cached("DELETE FROM threads WHERE id = ?1")?
        .execute([from])?;
    Ok(())
}

pub(crate) fn threads_in_folder(conn: &Connection, folder_id: Id) -> Result<Vec<Id>> {
    let mut stmt = conn.prepare_cached(
        "SELECT DISTINCT thread_id FROM messages WHERE folder_id = ?1 OR remote_folder_id = ?1",
    )?;
    let rows = stmt.query_map([folder_id], |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub(crate) fn recompute_threads(conn: &Connection, thread_ids: &[Id]) -> Result<()> {
    let mut seen = HashSet::with_capacity(thread_ids.len());
    for &id in thread_ids {
        if seen.insert(id) {
            recompute_thread(conn, id)?;
        }
    }
    Ok(())
}

struct Msg {
    id: Id,
    folder_id: Id,
    role: FolderRole,
    date: i64,
    seen: bool,
    starred: bool,
    draft: bool,
    outgoing: bool,
    has_attachments: bool,
    important: bool,
    category: Category,
    from_name: Option<String>,
    from_email: String,
    subject: String,
    snippet: String,
    message_id: Option<String>,
}

impl Msg {
    fn dedupe_key(&self) -> String {
        match &self.message_id {
            Some(m) => m.clone(),
            None => format!("#{}", self.id),
        }
    }

    fn is_junk(&self) -> bool {
        matches!(self.role, FolderRole::Trash | FolderRole::Spam)
    }
}

/// Rewrites the thread row and its `thread_folders` rows from its messages. Deletes the
/// thread when it has no messages left.
pub(crate) fn recompute_thread(conn: &Connection, thread_id: Id) -> Result<()> {
    let msgs: Vec<Msg> = {
        let mut stmt = conn.prepare_cached(
            "SELECT m.id, m.folder_id, f.role, m.date, m.seen, m.starred, m.draft, m.outgoing,
                    m.has_attachments, m.important, m.category, m.from_name, m.from_email,
                    m.subject, m.snippet, m.message_id
             FROM messages m JOIN folders f ON f.id = m.folder_id
             WHERE m.thread_id = ?1 ORDER BY m.date, m.id",
        )?;
        let rows = stmt.query_map([thread_id], |r| {
            Ok(Msg {
                id: r.get(0)?,
                folder_id: r.get(1)?,
                role: r.get(2)?,
                date: r.get(3)?,
                seen: r.get(4)?,
                starred: r.get(5)?,
                draft: r.get(6)?,
                outgoing: r.get(7)?,
                has_attachments: r.get(8)?,
                important: r.get(9)?,
                category: r.get(10)?,
                from_name: r.get(11)?,
                from_email: r.get(12)?,
                subject: r.get(13)?,
                snippet: r.get(14)?,
                message_id: r.get(15)?,
            })
        })?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    if msgs.is_empty() {
        conn.prepare_cached("DELETE FROM threads WHERE id = ?1")?
            .execute([thread_id])?;
        return Ok(());
    }

    let (snoozed_until, woke_at): (Option<i64>, Option<i64>) = conn
        .prepare_cached("SELECT snoozed_until, woke_at FROM threads WHERE id = ?1")?
        .query_row([thread_id], |r| Ok((r.get(0)?, r.get(1)?)))?;

    // Trash and spam copies only count when the thread has nothing else.
    let live: Vec<&Msg> = if msgs.iter().all(Msg::is_junk) {
        msgs.iter().collect()
    } else {
        msgs.iter().filter(|m| !m.is_junk()).collect()
    };

    let mut keys = HashSet::new();
    let mut unread_keys = HashSet::new();
    for m in &live {
        let key = m.dedupe_key();
        if !m.seen && !m.draft {
            unread_keys.insert(key.clone());
        }
        keys.insert(key);
    }
    let latest = live[live.len() - 1];
    let latest_incoming = live.iter().rev().find(|m| !m.outgoing && !m.draft).copied();
    let headline = latest_incoming.unwrap_or(latest);
    let root = live
        .iter()
        .find(|m| !m.subject.trim().is_empty())
        .copied()
        .unwrap_or(live[0]);

    let mut participants: Vec<Address> = Vec::new();
    let mut seen_emails = HashSet::new();
    for m in &live {
        if participants.len() >= MAX_PARTICIPANTS {
            break;
        }
        if !m.from_email.is_empty() && seen_emails.insert(m.from_email.as_str()) {
            participants.push(Address::new(m.from_name.as_deref(), &m.from_email));
        }
    }
    let has_local_draft: bool = conn
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM drafts d JOIN messages m ON m.id = d.source_message_id
                            WHERE m.thread_id = ?1)",
        )?
        .query_row([thread_id], |r| r.get(0))?;

    let important = live.iter().any(|m| m.important);
    let category = headline.category;
    conn.prepare_cached(
        "UPDATE threads SET subject = ?2, norm_subject = ?3, snippet = ?4, sender_name = ?5,
           sender_email = ?6, participants = ?7, logo_domain = ?8, last_date = ?9,
           message_count = ?10, unread_count = ?11, starred = ?12, important = ?13,
           has_attachments = ?14, has_draft = ?15, category = ?16
         WHERE id = ?1",
    )?
    .execute(params![
        thread_id,
        root.subject,
        normalize_subject(&root.subject),
        latest.snippet,
        headline.from_name,
        headline.from_email,
        serde_json::to_string(&participants)?,
        logo_domain(&headline.from_email),
        latest.date,
        keys.len() as i64,
        unread_keys.len() as i64,
        msgs.iter().any(|m| m.starred && !m.is_junk()),
        important,
        live.iter().any(|m| m.has_attachments),
        has_local_draft || live.iter().any(|m| m.draft),
        category,
    ])?;

    struct Membership {
        role: FolderRole,
        last_date: i64,
        keys: HashSet<String>,
        unread: HashSet<String>,
    }
    let mut folders: BTreeMap<Id, Membership> = BTreeMap::new();
    for m in &msgs {
        let entry = folders.entry(m.folder_id).or_insert_with(|| Membership {
            role: m.role,
            last_date: i64::MIN,
            keys: HashSet::new(),
            unread: HashSet::new(),
        });
        entry.last_date = entry.last_date.max(m.date);
        let key = m.dedupe_key();
        if !m.seen && !m.draft {
            entry.unread.insert(key.clone());
        }
        entry.keys.insert(key);
    }
    conn.prepare_cached("DELETE FROM thread_folders WHERE thread_id = ?1")?
        .execute([thread_id])?;
    let mut insert = conn.prepare_cached(
        "INSERT INTO thread_folders (folder_id, last_date, thread_id, role, unread_count,
           message_count, important, category, snoozed_until)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
    )?;
    for (folder_id, m) in folders {
        let last_date = match (m.role, woke_at) {
            // A snooze that ended brings the thread back to the top of the inbox.
            (FolderRole::Inbox, Some(w)) => m.last_date.max(w),
            _ => m.last_date,
        };
        insert.execute(params![
            folder_id,
            last_date,
            thread_id,
            m.role,
            m.unread.len() as i64,
            m.keys.len() as i64,
            important,
            category,
            snoozed_until,
        ])?;
    }
    Ok(())
}

/// Thread ids of the given messages, deduplicated.
pub(crate) fn threads_of_messages(conn: &Connection, message_ids: &[Id]) -> Result<Vec<Id>> {
    let mut stmt = conn.prepare_cached("SELECT thread_id FROM messages WHERE id = ?1")?;
    let mut out: HashMap<Id, ()> = HashMap::new();
    for id in message_ids {
        if let Some(t) = stmt.query_row([id], |r| r.get::<_, Id>(0)).optional()? {
            out.insert(t, ());
        }
    }
    Ok(out.into_keys().collect())
}

#[cfg(test)]
mod tests {
    use crate::testutil::*;
    use crate::types::*;

    #[test]
    fn replies_join_by_references_and_in_reply_to() {
        let (store, acc) = store_with_account();
        let root = msg(1, "Offerte Gartenhaus", "anna@example.org", 1_000).with_id("root@x");
        let reply = msg(2, "Re: Offerte Gartenhaus", "me@example.org", 2_000)
            .with_id("r1@x")
            .reply_to_ids("root@x", &["root@x"]);
        let reply2 = msg(3, "AW: Offerte Gartenhaus", "anna@example.org", 3_000)
            .with_id("r2@x")
            .reply_to_ids("r1@x", &["root@x", "r1@x"]);
        let other = msg(4, "Ganz anderes Thema", "anna@example.org", 4_000).with_id("o@x");
        let report = store
            .messages_upsert(acc.inbox, &[root, reply, reply2, other])
            .unwrap();
        let t = &report.inserted;
        assert_eq!(t[0].thread_id, t[1].thread_id);
        assert_eq!(t[0].thread_id, t[2].thread_id);
        assert_ne!(t[0].thread_id, t[3].thread_id);
        let summary = store.thread_summary(t[0].thread_id).unwrap();
        assert_eq!(summary.message_count, 3);
        assert_eq!(summary.subject, "Offerte Gartenhaus");
        assert_eq!(summary.date, 3_000);
    }

    #[test]
    fn child_before_parent_and_thread_merge() {
        let (store, acc) = store_with_account();
        // Two replies to an unseen root arrive first, referencing it only via In-Reply-To of
        // different ids; the root then links them.
        let a = msg(1, "Re: Plan", "a@example.org", 2_000)
            .with_id("a@x")
            .reply_to_ids("root@x", &[]);
        let b = msg(2, "Re: Plan B", "b@example.org", 3_000)
            .with_id("b@x")
            .reply_to_ids("mid@x", &[]);
        let r1 = store.messages_upsert(acc.inbox, &[a, b]).unwrap();
        assert_ne!(r1.inserted[0].thread_id, r1.inserted[1].thread_id);
        let mid = msg(3, "Re: Plan", "c@example.org", 2_500)
            .with_id("mid@x")
            .reply_to_ids("root@x", &["root@x"]);
        let r2 = store.messages_upsert(acc.inbox, &[mid]).unwrap();
        let merged = r2.inserted[0].thread_id;
        let summary = store.thread_summary(merged).unwrap();
        assert_eq!(summary.message_count, 3);
        let ids: Vec<Id> = store
            .thread_get(merged)
            .unwrap()
            .iter()
            .map(|m| m.id)
            .collect();
        assert_eq!(ids.len(), 3);
    }

    #[test]
    fn subject_fallback_only_for_replies_in_window() {
        let (store, acc) = store_with_account();
        let day = 86_400_000;
        let first = msg(1, "Wochenbericht", "a@example.org", 10 * day);
        let reply = msg(2, "Re: Wochenbericht", "b@example.org", 11 * day);
        let not_reply = msg(3, "Wochenbericht", "a@example.org", 12 * day);
        let late_reply = msg(4, "Re: Wochenbericht", "b@example.org", 200 * day);
        let r = store
            .messages_upsert(acc.inbox, &[first, reply, not_reply, late_reply])
            .unwrap();
        let t: Vec<Id> = r.inserted.iter().map(|m| m.thread_id).collect();
        assert_eq!(t[0], t[1]);
        assert_ne!(t[0], t[2]);
        assert_ne!(t[0], t[3]);
        assert_ne!(t[2], t[3]);
    }

    #[test]
    fn duplicate_copies_count_once() {
        let (store, acc) = store_with_account();
        let a = msg(1, "Hallo", "a@example.org", 1_000).with_id("same@x");
        store
            .messages_upsert(acc.inbox, std::slice::from_ref(&a))
            .unwrap();
        let r = store.messages_upsert(acc.archive, &[a]).unwrap();
        let s = store.thread_summary(r.inserted[0].thread_id).unwrap();
        assert_eq!(s.message_count, 1);
        assert_eq!(store.thread_get(s.id).unwrap().len(), 1);
    }

    #[test]
    fn aggregates_follow_flags_and_trash() {
        let (store, acc) = store_with_account();
        let a = msg(1, "Hallo", "a@example.org", 1_000).with_id("a@x");
        let mut b = msg(2, "Re: Hallo", "acc@example.org", 2_000)
            .with_id("b@x")
            .reply_to_ids("a@x", &["a@x"]);
        b.flags.seen = true;
        store.messages_upsert(acc.inbox, &[a]).unwrap();
        let r = store.messages_upsert(acc.sent, &[b]).unwrap();
        let tid = r.inserted[0].thread_id;
        let s = store.thread_summary(tid).unwrap();
        assert!(s.unread);
        assert_eq!(s.sender.email, "a@example.org", "latest incoming sender");
        assert_eq!(s.participants.len(), 2);
        assert_eq!(s.logo_domain.as_deref(), Some("example.org"));
        store
            .apply_thread_action(&[tid], &ThreadAction::MarkRead, Actor::User)
            .unwrap();
        assert!(!store.thread_summary(tid).unwrap().unread);
    }
}
