//! Sichten: the inbox as cards (per sender, or per thread for people), what the owner did
//! with each sender's earlier mail, and one undoable step per decision.
//!
//! The store only provides facts. Suggestions (`stoke-ai`) and the parsing and verification
//! of unsubscribe headers (`stoke-privacy`) are composed by the app.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::accounts::folder_get;
use crate::actions;
use crate::activity::{self, Change};
use crate::contacts;
use crate::error::{Error, Result};
use crate::queries::{
    MessageRecord, RECORD_SELECT, SUMMARY_COLS, record_from_row, role_rank, summaries_by_id,
    summary_from_row,
};
use crate::rules;
use crate::store::Store;
use crate::types::{
    Address, ContactPatch, FiledFolder, FolderRole, Id, Origin, ReviewSnapshot, RuleAction,
    RuleCondition, RuleField, RuleInput, RuleMatch, RuleOp, SenderHistory, SiftApplyInput,
    SiftDecision, SiftSection, SiftTarget, SiftThread, ThreadAction, ThreadSummary, UnixMs,
};
use crate::util::normalize_email;

pub const SIFT_MAX_TARGETS: usize = 2_000;
const NEW_SENDER_WINDOW_MS: i64 = 90 * 86_400_000;

/// A message whose `List-Unsubscribe` header the app may parse and verify.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsubscribeSource {
    pub message_id: Id,
    pub date: UnixMs,
    pub from_email: String,
    pub list_unsubscribe: String,
    pub list_unsubscribe_post: Option<String>,
    /// Raw `Authentication-Results`, for the DKIM check of one-click unsubscribe.
    pub authentication_results: Option<String>,
}

/// The folder `SenderHistory::filed` points at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FiledFolderInfo {
    pub account_id: Id,
    pub name: String,
}

/// A card without its suggestion and parsed unsubscribe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiftCardFacts {
    pub key: String,
    pub section: SiftSection,
    /// The email is lower case.
    pub sender: Address,
    pub contact_id: Option<Id>,
    pub logo_domain: Option<String>,
    pub sender_important: bool,
    pub sender_blocked: bool,
    pub sender_spam: bool,
    /// Newest first.
    pub threads: Vec<SiftThread>,
    pub history: SenderHistory,
    pub filed_folder: Option<FiledFolderInfo>,
    /// Mail from the sender in these threads with an unsubscribe header, newest first.
    pub unsubscribe_sources: Vec<UnsubscribeSource>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SiftQueueFacts {
    /// In section order, then in card order within each section.
    pub cards: Vec<SiftCardFacts>,
    pub thread_count: i64,
}

/// What the AI safety check needs about one thread, with the mail that goes to the model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiftAssessFacts {
    pub thread: ThreadSummary,
    /// The newest inbound message in the inbox.
    pub message: MessageRecord,
    pub sender_important: bool,
    /// The owner has written to the sender.
    pub written_to: bool,
}

/// Targets split by their snapshot: unchanged ones go ahead, the rest are skipped.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SiftCheck {
    pub remaining: Vec<Id>,
    pub skipped: Vec<Id>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SiftOutcome {
    /// Reverts the whole step; `None` when nothing changed.
    pub undo_id: Option<Id>,
    pub skipped: Vec<Id>,
    pub rule_id: Option<Id>,
    /// Accounts of the threads that went ahead.
    pub account_ids: Vec<Id>,
    pub op_ids: Vec<Id>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ContactFlags {
    pub contact_id: Id,
    /// Only the flags Sichten changed.
    pub before: ContactPatch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct KeptChange {
    pub thread_id: Id,
    pub before: Option<UnixMs>,
    pub after: UnixMs,
}

// ---------- Queue ----------

struct MsgRow {
    thread_id: Id,
    id: Id,
    folder_id: Id,
    role: FolderRole,
    starred: bool,
    important: bool,
    date: i64,
    outgoing: bool,
    draft: bool,
    answered: bool,
    from_name: Option<String>,
    from_email: String,
    list_unsubscribe: Option<String>,
    list_unsubscribe_post: Option<String>,
    auth_results: Option<String>,
}

struct ThreadFacts {
    thread: SiftThread,
    sender: Address,
    unsubscribe: Vec<UnsubscribeSource>,
}

#[derive(Default)]
struct ContactFacts {
    id: Id,
    important: bool,
    blocked: bool,
    spam: bool,
    sent: i64,
    first_seen: Option<i64>,
    last_sent_at: Option<i64>,
}

#[derive(Default)]
struct Tally {
    history: SenderHistory,
    in_inbox: i64,
    /// Per custom folder: message count and newest date.
    custom: HashMap<Id, (i64, i64)>,
}

/// The inbox threads `threads_list` shows for the unified inbox, optionally one account.
const INBOX_THREADS: &str = "FROM thread_folders tf JOIN threads t ON t.id = tf.thread_id
     WHERE tf.role = 'inbox' AND (tf.snoozed_until IS NULL OR tf.snoozed_until <= ?1)
       AND (?2 IS NULL OR t.account_id = ?2)";

fn inbox_threads(
    c: &Connection,
    account_id: Option<Id>,
    now: i64,
) -> Result<Vec<(ThreadSummary, Option<i64>)>> {
    let sql = format!(
        "SELECT {SUMMARY_COLS}, tf.last_date, tf.unread_count,
           (SELECT k.through FROM sift_kept k WHERE k.thread_id = t.id)
         {INBOX_THREADS}"
    );
    let mut stmt = c.prepare_cached(&sql)?;
    let rows = stmt.query_map(params![now, account_id], |r| {
        Ok((summary_from_row(r)?, r.get(17)?))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn inbox_thread_messages(
    c: &Connection,
    account_id: Option<Id>,
    now: i64,
) -> Result<HashMap<Id, Vec<MsgRow>>> {
    let sql = format!(
        "SELECT m.thread_id, m.id, m.folder_id, f.role, m.starred, m.important, m.date,
                m.outgoing, m.draft, m.answered, m.from_name, m.from_email, m.list_unsubscribe,
                m.list_unsubscribe_post, m.auth_results
         FROM messages m JOIN folders f ON f.id = m.folder_id
         WHERE m.thread_id IN (SELECT tf.thread_id {INBOX_THREADS})"
    );
    let mut stmt = c.prepare_cached(&sql)?;
    let rows = stmt.query_map(params![now, account_id], |r| {
        Ok(MsgRow {
            thread_id: r.get(0)?,
            id: r.get(1)?,
            folder_id: r.get(2)?,
            role: r.get(3)?,
            starred: r.get(4)?,
            important: r.get(5)?,
            date: r.get(6)?,
            outgoing: r.get(7)?,
            draft: r.get(8)?,
            answered: r.get(9)?,
            from_name: r.get(10)?,
            from_email: r.get(11)?,
            list_unsubscribe: r.get(12)?,
            list_unsubscribe_post: r.get(13)?,
            auth_results: r.get(14)?,
        })
    })?;
    let mut by_thread: HashMap<Id, Vec<MsgRow>> = HashMap::new();
    for row in rows {
        let row = row?;
        by_thread.entry(row.thread_id).or_default().push(row);
    }
    for rows in by_thread.values_mut() {
        rows.sort_by_key(|m| (m.date, m.id));
    }
    Ok(by_thread)
}

/// `None` while the thread is kept, or when it has no inbox mail.
fn thread_facts(
    summary: ThreadSummary,
    through: Option<i64>,
    rows: &[MsgRow],
) -> Option<ThreadFacts> {
    let newest_inbox = rows
        .iter()
        .filter(|m| m.role == FolderRole::Inbox)
        .map(|m| m.date)
        .max()?;
    if through.is_some_and(|t| t >= newest_inbox) {
        return None;
    }
    let inbox = || rows.iter().rev().filter(|m| m.role == FolderRole::Inbox);
    let from = inbox()
        .find(|m| !m.outgoing && !m.draft)
        .or_else(|| inbox().next())?;
    let sender_email = normalize_email(&from.from_email);
    let sender = Address::new(from.from_name.as_deref(), &sender_email);
    let awaiting_reply = rows
        .iter()
        .rev()
        .find(|m| !m.draft)
        .is_some_and(|m| !m.outgoing && !m.answered);
    let unsubscribe = rows
        .iter()
        .rev()
        .filter(|m| !m.outgoing && !m.draft && normalize_email(&m.from_email) == sender_email)
        .filter_map(|m| {
            Some(UnsubscribeSource {
                message_id: m.id,
                date: m.date,
                from_email: m.from_email.clone(),
                list_unsubscribe: m.list_unsubscribe.clone()?,
                list_unsubscribe_post: m.list_unsubscribe_post.clone(),
                authentication_results: m.auth_results.clone(),
            })
        })
        .collect();
    let snapshot: ReviewSnapshot = rows
        .iter()
        .map(|m| (m.id, m.folder_id, m.starred, m.important))
        .collect();
    Some(ThreadFacts {
        thread: SiftThread {
            thread: summary,
            snapshot,
            awaiting_reply,
        },
        sender,
        unsubscribe,
    })
}

fn contact_facts(c: &Connection, emails: &str) -> Result<HashMap<String, ContactFacts>> {
    let mut stmt = c.prepare_cached(
        "SELECT c.email, c.id, c.important, c.blocked, c.spam, c.sent_count, c.first_seen,
           (SELECT max(co.observed_at) FROM contact_observations co
             WHERE co.contact_id = c.id AND co.direction = 'sent')
         FROM contacts c WHERE c.email IN (SELECT value FROM json_each(?1))",
    )?;
    let rows = stmt.query_map([emails], |r| {
        Ok((
            r.get::<_, String>(0)?,
            ContactFacts {
                id: r.get(1)?,
                important: r.get(2)?,
                blocked: r.get(3)?,
                spam: r.get(4)?,
                sent: r.get(5)?,
                first_seen: r.get(6)?,
                last_sent_at: r.get(7)?,
            },
        ))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Counts each message once: a message kept in several folders of one account (an "All Mail"
/// archive next to the inbox, say) counts where it is most visible.
fn sender_tallies(
    c: &Connection,
    emails: &str,
    roles: &HashMap<Id, FolderRole>,
) -> Result<HashMap<String, Tally>> {
    struct Placed {
        folder_id: Id,
        rank: u8,
        seen: bool,
        date: i64,
    }
    let mut stmt = c.prepare_cached(
        "SELECT m.from_email, m.account_id, coalesce(m.message_id, '#' || m.id), m.folder_id,
                m.seen, m.date
         FROM messages m
         WHERE m.from_email IN (SELECT value FROM json_each(?1)) AND m.outgoing = 0 AND m.draft = 0",
    )?;
    let mut logical: HashMap<(String, Id, String), Placed> = HashMap::new();
    let rows = stmt.query_map([emails], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, Id>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, Id>(3)?,
            r.get::<_, bool>(4)?,
            r.get::<_, i64>(5)?,
        ))
    })?;
    for row in rows {
        let (email, account_id, key, folder_id, seen, date) = row?;
        let rank = roles.get(&folder_id).copied().map_or(u8::MAX, role_rank);
        let copy = logical.entry((email, account_id, key)).or_insert(Placed {
            folder_id,
            rank,
            seen,
            date,
        });
        copy.seen |= seen;
        copy.date = copy.date.max(date);
        if (rank, folder_id) < (copy.rank, copy.folder_id) {
            copy.rank = rank;
            copy.folder_id = folder_id;
        }
    }
    let mut tallies: HashMap<String, Tally> = HashMap::new();
    for ((email, _, _), copy) in logical {
        let tally = tallies.entry(email).or_default();
        let h = &mut tally.history;
        h.received += 1;
        h.opened += i64::from(copy.seen);
        match roles.get(&copy.folder_id) {
            Some(FolderRole::Inbox) => tally.in_inbox += 1,
            Some(FolderRole::Trash) => h.trashed += 1,
            Some(FolderRole::Archive) => h.archived += 1,
            Some(FolderRole::Spam) => h.spammed += 1,
            Some(FolderRole::Custom) => {
                let entry = tally.custom.entry(copy.folder_id).or_insert((0, i64::MIN));
                entry.0 += 1;
                entry.1 = entry.1.max(copy.date);
            }
            _ => {}
        }
    }
    for tally in tallies.values_mut() {
        tally.history.filed = tally
            .custom
            .iter()
            .max_by_key(|(id, (count, newest))| (*count, *newest, Reverse(**id)))
            .map(|(id, (count, _))| FiledFolder {
                folder_id: *id,
                count: *count,
            });
    }
    Ok(tallies)
}

fn is_new_sender(contact: Option<&ContactFacts>, tally: Option<&Tally>, now: i64) -> bool {
    let Some(contact) = contact else {
        return false;
    };
    let (received, in_inbox) = tally.map_or((0, 0), |t| (t.history.received, t.in_inbox));
    contact.sent == 0
        && !contact.important
        && in_inbox == received
        && contact
            .first_seen
            .is_some_and(|f| f >= now - NEW_SENDER_WINDOW_MS)
}

fn queue_facts(c: &Connection, account_id: Option<Id>, now: i64) -> Result<SiftQueueFacts> {
    let mut messages = inbox_thread_messages(c, account_id, now)?;
    let mut threads: Vec<ThreadFacts> = inbox_threads(c, account_id, now)?
        .into_iter()
        .filter_map(|(summary, through)| {
            let rows = messages.remove(&summary.id)?;
            thread_facts(summary, through, &rows)
        })
        .collect();
    threads.sort_by_key(|t| Reverse((t.thread.thread.date, t.thread.thread.id)));

    let senders: HashSet<&str> = threads
        .iter()
        .map(|t| t.sender.email.as_str())
        .filter(|e| !e.is_empty())
        .collect();
    let emails = serde_json::to_string(&senders)?;
    let roles: HashMap<Id, FolderRole> = {
        let mut stmt = c.prepare_cached("SELECT id, role FROM folders")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let contacts = contact_facts(c, &emails)?;
    let tallies = sender_tallies(c, &emails, &roles)?;

    let mut cards: Vec<SiftCardFacts> = Vec::new();
    let mut by_key: HashMap<String, usize> = HashMap::new();
    for t in threads {
        let email = t.sender.email.clone();
        let contact = contacts.get(&email);
        let tally = tallies.get(&email);
        let mut section = SiftSection::of(t.thread.thread.category);
        if matches!(section, SiftSection::Person | SiftSection::Other)
            && is_new_sender(contact, tally, now)
        {
            section = SiftSection::NewSender;
        }
        let key = match section {
            SiftSection::Person => format!("thread:{}", t.thread.thread.id),
            _ => format!("sender:{}:{email}", section.as_str()),
        };
        if let Some(&i) = by_key.get(&key) {
            let card = &mut cards[i];
            card.threads.push(t.thread);
            card.unsubscribe_sources.extend(t.unsubscribe);
            continue;
        }
        let mut history = tally.map(|t| t.history).unwrap_or_default();
        if let Some(contact) = contact {
            history.sent = contact.sent;
            history.first_seen = contact.first_seen;
            history.last_sent_at = contact.last_sent_at;
        }
        let filed_folder = match history.filed {
            Some(filed) => Some(folder_get(c, filed.folder_id).map(|f| FiledFolderInfo {
                account_id: f.account_id,
                name: f.name,
            })?),
            None => None,
        };
        by_key.insert(key.clone(), cards.len());
        cards.push(SiftCardFacts {
            key,
            section,
            sender: t.sender,
            contact_id: contact.map(|c| c.id),
            logo_domain: t.thread.thread.logo_domain.clone(),
            sender_important: contact.is_some_and(|c| c.important),
            sender_blocked: contact.is_some_and(|c| c.blocked),
            sender_spam: contact.is_some_and(|c| c.spam),
            threads: vec![t.thread],
            history,
            filed_folder,
            unsubscribe_sources: t.unsubscribe,
        });
    }
    for card in &mut cards {
        card.unsubscribe_sources
            .sort_by_key(|s| Reverse((s.date, s.message_id)));
    }
    let bulk = |s: SiftSection| {
        matches!(
            s,
            SiftSection::Newsletter
                | SiftSection::Notification
                | SiftSection::Receipt
                | SiftSection::Other
        )
    };
    cards.sort_by(|a, b| {
        let newest = |c: &SiftCardFacts| {
            c.threads
                .first()
                .map_or((0, 0), |t| (t.thread.date, t.thread.id))
        };
        a.section
            .cmp(&b.section)
            .then_with(|| {
                if bulk(a.section) {
                    b.threads.len().cmp(&a.threads.len())
                } else {
                    std::cmp::Ordering::Equal
                }
            })
            .then_with(|| newest(b).cmp(&newest(a)))
            .then_with(|| a.key.cmp(&b.key))
    });
    let thread_count = cards.iter().map(|c| c.threads.len() as i64).sum();
    Ok(SiftQueueFacts {
        cards,
        thread_count,
    })
}

// ---------- Apply ----------

fn sender_of(input: &SiftApplyInput) -> Option<String> {
    input
        .sender_email
        .as_deref()
        .map(normalize_email)
        .filter(|e| !e.is_empty())
}

/// archive, move and important are the decisions `future` changes.
fn future_applies(input: &SiftApplyInput) -> bool {
    input.future
        && matches!(
            input.decision,
            SiftDecision::Archive | SiftDecision::Move { .. } | SiftDecision::Important
        )
}

/// The checks that reject the whole call before anything changes. Returns the sender's
/// contact when the decision changes it.
fn check_input(
    c: &Connection,
    input: &SiftApplyInput,
    now: i64,
) -> Result<Option<crate::types::Contact>> {
    if input.targets.is_empty() {
        return Err(Error::invalid("Keine Konversation ausgewählt."));
    }
    if input.targets.len() > SIFT_MAX_TARGETS {
        return Err(Error::invalid(format!(
            "Höchstens {SIFT_MAX_TARGETS} Konversationen auf einmal."
        )));
    }
    match input.decision {
        SiftDecision::Move { folder_id } => {
            let folder = folder_get(c, folder_id)?;
            if !matches!(folder.role, FolderRole::Custom | FolderRole::Archive) {
                return Err(Error::invalid(
                    "In diesen Ordner kann Sichten nicht verschieben.",
                ));
            }
            let mut stmt = c.prepare_cached("SELECT account_id FROM threads WHERE id = ?1")?;
            for target in &input.targets {
                let account: Option<Id> = stmt
                    .query_row([target.thread_id], |r| r.get(0))
                    .optional()?;
                if account.is_some_and(|a| a != folder.account_id) {
                    return Err(Error::invalid("Der Ordner gehört zu einem anderen Konto."));
                }
            }
        }
        SiftDecision::Snooze { until } if until <= now => {
            return Err(Error::invalid("«Später» braucht eine Zeit in der Zukunft."));
        }
        _ => {}
    }
    let needs_sender = matches!(
        input.decision,
        SiftDecision::Block | SiftDecision::Spam | SiftDecision::Unsubscribe
    ) || future_applies(input);
    let sender = sender_of(input);
    let Some(email) = sender.filter(|_| needs_sender) else {
        if needs_sender {
            return Err(Error::invalid("Für diese Entscheidung fehlt der Absender."));
        }
        return Ok(None);
    };
    let needs_contact = matches!(input.decision, SiftDecision::Block | SiftDecision::Spam)
        || (input.decision == SiftDecision::Important && input.future);
    let contact = contacts::contact_by_email(c, &email)?;
    if needs_contact && contact.is_none() {
        return Err(Error::invalid("Absender unbekannt."));
    }
    Ok(contact)
}

/// A target goes ahead only while its thread still has inbox mail and matches its snapshot.
fn partition(c: &Connection, targets: &[SiftTarget]) -> Result<SiftCheck> {
    let mut check = SiftCheck::default();
    let mut seen = HashSet::new();
    for target in targets {
        if !seen.insert(target.thread_id) {
            continue;
        }
        let (snapshot, in_inbox) = actions::thread_snapshot(c, target.thread_id)?;
        if in_inbox && snapshot == target.snapshot {
            check.remaining.push(target.thread_id);
        } else {
            check.skipped.push(target.thread_id);
        }
    }
    Ok(check)
}

fn thread_actions(decision: SiftDecision) -> Vec<ThreadAction> {
    match decision {
        SiftDecision::Keep => Vec::new(),
        SiftDecision::Important => vec![ThreadAction::SetImportant { value: true }],
        SiftDecision::Archive => vec![ThreadAction::Archive],
        SiftDecision::Trash | SiftDecision::Unsubscribe => vec![ThreadAction::Trash],
        SiftDecision::Spam => vec![ThreadAction::Spam],
        SiftDecision::Block => vec![ThreadAction::MarkRead, ThreadAction::Trash],
        SiftDecision::Move { folder_id } => vec![ThreadAction::Move { folder_id }],
        SiftDecision::Snooze { until } => vec![ThreadAction::Snooze { until }],
    }
}

fn set_contact_flag(
    c: &Connection,
    input: &SiftApplyInput,
    contact: Option<&crate::types::Contact>,
) -> Result<Vec<ContactFlags>> {
    let Some(contact) = contact else {
        return Ok(Vec::new());
    };
    let (before, after) = match input.decision {
        SiftDecision::Spam if !contact.spam => (
            ContactPatch {
                spam: Some(false),
                ..Default::default()
            },
            ContactPatch {
                spam: Some(true),
                ..Default::default()
            },
        ),
        SiftDecision::Block if !contact.blocked => (
            ContactPatch {
                blocked: Some(false),
                ..Default::default()
            },
            ContactPatch {
                blocked: Some(true),
                ..Default::default()
            },
        ),
        SiftDecision::Important if input.future && !contact.important => (
            ContactPatch {
                important: Some(false),
                ..Default::default()
            },
            ContactPatch {
                important: Some(true),
                ..Default::default()
            },
        ),
        _ => return Ok(Vec::new()),
    };
    contacts::apply_patch(c, contact.id, &after)?;
    Ok(vec![ContactFlags {
        contact_id: contact.id,
        before,
    }])
}

fn create_rule(
    c: &Connection,
    input: &SiftApplyInput,
    contact: Option<&crate::types::Contact>,
    now: i64,
) -> Result<Option<Id>> {
    if !future_applies(input) {
        return Ok(None);
    }
    let (account_id, action) = match input.decision {
        SiftDecision::Archive => (None, RuleAction::Archive),
        SiftDecision::Move { folder_id } => (
            Some(folder_get(c, folder_id)?.account_id),
            RuleAction::Move { folder_id },
        ),
        _ => return Ok(None),
    };
    let Some(email) = sender_of(input) else {
        return Ok(None);
    };
    let name = contact
        .map(|c| c.name.trim())
        .filter(|n| !n.is_empty())
        .unwrap_or(&email);
    let rule = RuleInput {
        id: None,
        name: format!("Sichten: {name}"),
        enabled: true,
        account_id,
        match_mode: RuleMatch::All,
        conditions: vec![RuleCondition {
            field: RuleField::From,
            op: RuleOp::Equals,
            value: email.clone(),
        }],
        actions: vec![action],
    };
    rules::create(c, &rule, now).map(Some)
}

fn keep_threads(c: &Connection, threads: &[Id]) -> Result<Vec<KeptChange>> {
    let mut newest = c.prepare_cached(
        "SELECT max(m.date) FROM messages m JOIN folders f ON f.id = m.folder_id
         WHERE m.thread_id = ?1 AND f.role = 'inbox'",
    )?;
    let mut current = c.prepare_cached("SELECT through FROM sift_kept WHERE thread_id = ?1")?;
    let mut upsert = c.prepare_cached(
        "INSERT INTO sift_kept (thread_id, through) VALUES (?1, ?2)
         ON CONFLICT (thread_id) DO UPDATE SET through = excluded.through",
    )?;
    let mut kept = Vec::new();
    for &thread_id in threads {
        let Some(after) = newest.query_row([thread_id], |r| r.get::<_, Option<i64>>(0))? else {
            continue;
        };
        let before: Option<i64> = current.query_row([thread_id], |r| r.get(0)).optional()?;
        if before == Some(after) {
            continue;
        }
        upsert.execute(params![thread_id, after])?;
        kept.push(KeptChange {
            thread_id,
            before,
            after,
        });
    }
    Ok(kept)
}

/// Puts kept rows back, newest change first; a row kept again since is left alone.
pub(crate) fn revert_kept(c: &Connection, kept: &[KeptChange]) -> Result<()> {
    let mut current = c.prepare_cached("SELECT through FROM sift_kept WHERE thread_id = ?1")?;
    for k in kept.iter().rev() {
        let now: Option<i64> = current.query_row([k.thread_id], |r| r.get(0)).optional()?;
        if now != Some(k.after) {
            continue;
        }
        match k.before {
            Some(before) => c.execute(
                "UPDATE sift_kept SET through = ?2 WHERE thread_id = ?1",
                params![k.thread_id, before],
            )?,
            None => c.execute("DELETE FROM sift_kept WHERE thread_id = ?1", [k.thread_id])?,
        };
    }
    Ok(())
}

/// Restores the contact flags Sichten changed, newest change first.
pub(crate) fn revert_contacts(c: &Connection, flags: &[ContactFlags]) -> Result<()> {
    for f in flags.iter().rev() {
        let exists = c
            .query_row(
                "SELECT 1 FROM contacts WHERE id = ?1",
                [f.contact_id],
                |_| Ok(()),
            )
            .optional()?
            .is_some();
        if exists {
            contacts::apply_patch(c, f.contact_id, &f.before)?;
        }
    }
    Ok(())
}

fn decision_verb(c: &Connection, decision: SiftDecision) -> Result<String> {
    Ok(match decision {
        SiftDecision::Keep => "behalten".into(),
        SiftDecision::Important => "als wichtig markiert".into(),
        SiftDecision::Archive => "archiviert".into(),
        SiftDecision::Trash => "in den Papierkorb gelegt".into(),
        SiftDecision::Spam => "als Spam markiert".into(),
        SiftDecision::Block => "blockiert".into(),
        SiftDecision::Unsubscribe => "abgemeldet und gelöscht".into(),
        SiftDecision::Move { folder_id } => {
            format!("nach «{}» verschoben", folder_get(c, folder_id)?.name)
        }
        SiftDecision::Snooze { .. } => "zurückgestellt".into(),
    })
}

fn thread_accounts(c: &Connection, threads: &[Id]) -> Result<Vec<Id>> {
    let mut stmt = c.prepare_cached("SELECT account_id FROM threads WHERE id = ?1")?;
    let mut accounts = Vec::new();
    for &t in threads {
        if let Some(a) = stmt.query_row([t], |r| r.get::<_, Id>(0)).optional()? {
            accounts.push(a);
        }
    }
    accounts.sort_unstable();
    accounts.dedup();
    Ok(accounts)
}

impl Store {
    /// The inbox (the unified one, or one account's) as Sichten cards without suggestions.
    /// Kept threads stay out until newer mail reaches their inbox.
    pub fn sift_queue_facts(&self, account_id: Option<Id>) -> Result<SiftQueueFacts> {
        let now = self.now();
        self.read(|c| queue_facts(c, account_id, now))
    }

    /// Mail from `sender` in these threads that carries an unsubscribe header, newest first.
    pub fn sift_unsubscribe_sources(
        &self,
        thread_ids: &[Id],
        sender: &str,
    ) -> Result<Vec<UnsubscribeSource>> {
        let sender = normalize_email(sender);
        self.read(|c| {
            let mut stmt = c.prepare_cached(
                "SELECT id, date, from_email, list_unsubscribe, list_unsubscribe_post, auth_results
                 FROM messages
                 WHERE thread_id = ?1 AND from_email = ?2 AND outgoing = 0 AND draft = 0
                   AND list_unsubscribe IS NOT NULL",
            )?;
            let mut out = Vec::new();
            for &t in thread_ids {
                let rows = stmt.query_map(params![t, sender], |r| {
                    Ok(UnsubscribeSource {
                        message_id: r.get(0)?,
                        date: r.get(1)?,
                        from_email: r.get(2)?,
                        list_unsubscribe: r.get(3)?,
                        list_unsubscribe_post: r.get(4)?,
                        authentication_results: r.get(5)?,
                    })
                })?;
                for row in rows {
                    out.push(row?);
                }
            }
            out.sort_by_key(|s| Reverse((s.date, s.message_id)));
            Ok(out)
        })
    }

    /// For each thread that exists and has inbound inbox mail: what the AI may see and what
    /// its answer is checked against. Other ids are left out.
    pub fn sift_assess_facts(&self, thread_ids: &[Id]) -> Result<Vec<SiftAssessFacts>> {
        self.read(|c| {
            let sql = format!(
                "{RECORD_SELECT} WHERE m.thread_id = ?1 AND f.role = 'inbox' AND m.outgoing = 0
                   AND m.draft = 0
                 ORDER BY m.date DESC, m.id DESC LIMIT 1"
            );
            let mut newest = c.prepare_cached(&sql)?;
            let mut sender = c.prepare_cached(
                "SELECT important, sent_count > 0 FROM contacts WHERE email = ?1",
            )?;
            let mut out = Vec::new();
            let mut seen = HashSet::new();
            for &id in thread_ids {
                if !seen.insert(id) {
                    continue;
                }
                let Some(thread) = summaries_by_id(c, &[id])?.pop() else {
                    continue;
                };
                let Some(message) = newest.query_row([id], record_from_row).optional()? else {
                    continue;
                };
                let (sender_important, written_to) = sender
                    .query_row([normalize_email(&message.from.email)], |r| {
                        Ok((r.get(0)?, r.get(1)?))
                    })
                    .optional()?
                    .unwrap_or((false, false));
                out.push(SiftAssessFacts {
                    thread,
                    message,
                    sender_important,
                    written_to,
                });
            }
            Ok(out)
        })
    }

    /// Checks the input like `sift_apply` and splits the targets by their snapshots, without
    /// changing anything. A failed check is an error.
    pub fn sift_check(&self, input: &SiftApplyInput) -> Result<SiftCheck> {
        let now = self.now();
        self.read(|c| {
            check_input(c, input, now)?;
            partition(c, &input.targets)
        })
    }

    /// Applies one Sichten decision in one transaction: mail changes, the sender's contact
    /// flag, the rule for future mail and kept threads, with one hidden undo entry for all
    /// of it. Threads that changed since their snapshot are skipped; when none is left,
    /// nothing changes.
    pub fn sift_apply(&self, input: &SiftApplyInput) -> Result<SiftOutcome> {
        let now = self.now();
        self.write(|tx| {
            let contact = check_input(tx, input, now)?;
            let SiftCheck { remaining, skipped } = partition(tx, &input.targets)?;
            if remaining.is_empty() {
                return Ok(SiftOutcome {
                    skipped,
                    ..Default::default()
                });
            }
            let staged = actions::stage(tx, &remaining, &thread_actions(input.decision))?;
            let label = actions::thread_label(tx, &remaining)?;
            let committed = staged.commit(tx, Origin::User, now)?;
            let contacts = set_contact_flag(tx, input, contact.as_ref())?;
            let rule_id = create_rule(tx, input, contact.as_ref(), now)?;
            let kept = match input.decision {
                SiftDecision::Keep | SiftDecision::Important => keep_threads(tx, &remaining)?,
                _ => Vec::new(),
            };
            let changed =
                !staged.is_empty() || !contacts.is_empty() || rule_id.is_some() || !kept.is_empty();
            let undo_id = if changed {
                let summary = format!("Sichten: {label} {}", decision_verb(tx, input.decision)?);
                Some(activity::record(
                    tx,
                    Origin::User,
                    &summary,
                    staged.account(),
                    now,
                    &Change::Sift {
                        messages: staged.changes.clone(),
                        snoozes: staged.snoozes.clone(),
                        move_op_ids: committed.move_op_ids,
                        contacts,
                        rule_id,
                        kept,
                    },
                )?)
            } else {
                None
            };
            activity::prune_user_entries(tx)?;
            Ok(SiftOutcome {
                undo_id,
                skipped,
                rule_id,
                account_ids: thread_accounts(tx, &remaining)?,
                op_ids: committed.op_ids,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ingest::IncomingMessage;
    use crate::testutil::*;
    use crate::types::*;

    const NOW: i64 = 1_800_000_000_000;
    const DAY: i64 = 86_400_000;

    fn mail(uid: u32, subject: &str, from: &str, date: i64, category: Category) -> IncomingMessage {
        let mut m = msg(uid, subject, from, date).with_id(&format!("m{uid}@x"));
        m.category = Some(category);
        m
    }

    fn seen(mut m: IncomingMessage) -> IncomingMessage {
        m.flags.seen = true;
        m
    }

    fn put(store: &Store, folder: Id, m: IncomingMessage) -> (Id, Id) {
        let r = store.messages_upsert(folder, &[m]).unwrap();
        (r.inserted[0].id, r.inserted[0].thread_id)
    }

    struct Inbox {
        store: Store,
        acc: TestAccount,
        news: [Id; 3],
        bulk: Id,
        alert: Id,
        offer: Id,
        meeting: Id,
        stranger: Id,
        lea: Id,
        old: Id,
    }

    fn inbox() -> Inbox {
        let (store, acc) = store_with_account();
        store.set_clock(Some(NOW));
        let news_from = "news@shop.example.com";
        let mut news = [0; 3];
        for (i, slot) in news.iter_mut().enumerate() {
            let mut m = mail(
                10 + i as u32,
                &format!("Angebot {i}"),
                news_from,
                NOW - (i as i64 + 1) * DAY,
                Category::Newsletter,
            );
            if i == 0 {
                m.headers.list_unsubscribe = Some("<mailto:off@shop.example.com>".into());
            }
            *slot = put(&store, acc.inbox, m).1;
        }
        put(
            &store,
            acc.trash,
            seen(mail(
                20,
                "Alt 1",
                news_from,
                NOW - 300 * DAY,
                Category::Newsletter,
            )),
        );
        put(
            &store,
            acc.trash,
            seen(mail(
                21,
                "Alt 2",
                news_from,
                NOW - 290 * DAY,
                Category::Newsletter,
            )),
        );
        put(
            &store,
            acc.archive,
            seen(mail(
                22,
                "Alt 3",
                news_from,
                NOW - 280 * DAY,
                Category::Newsletter,
            )),
        );
        put(
            &store,
            acc.spam,
            mail(
                23,
                "Alt 4",
                news_from,
                NOW - 270 * DAY,
                Category::Newsletter,
            ),
        );

        // A second copy of the same message in the archive, as an "All Mail" folder keeps it.
        let bulk_mail = mail(
            30,
            "Woche",
            "info@bulk.example.com",
            NOW - DAY / 2,
            Category::Newsletter,
        );
        let bulk = put(&store, acc.inbox, bulk_mail.clone()).1;
        put(&store, acc.archive, bulk_mail);

        let alert = put(
            &store,
            acc.inbox,
            mail(
                40,
                "Login",
                "alerts@bank.example.com",
                NOW - 2 * DAY,
                Category::Notification,
            ),
        )
        .1;

        let anna = "anna@example.org";
        let offer_q = mail(50, "Offerte", anna, NOW - 3 * DAY, Category::Person);
        let offer = put(&store, acc.inbox, offer_q).1;
        let mut reply = msg(51, "Re: Offerte", "acc@example.org", NOW - 2 * DAY)
            .with_id("reply@x")
            .reply_to_ids("m50@x", &["m50@x"]);
        reply.to = vec![Address::new(Some("Anna"), anna)];
        reply.flags.seen = true;
        assert_eq!(put(&store, acc.sent, reply).1, offer);
        let meeting = put(
            &store,
            acc.inbox,
            mail(52, "Treffen", anna, NOW - DAY, Category::Person),
        )
        .1;
        put(
            &store,
            acc.custom,
            seen(mail(53, "Plan A", anna, NOW - 100 * DAY, Category::Person)),
        );
        put(
            &store,
            acc.custom,
            seen(mail(54, "Plan B", anna, NOW - 95 * DAY, Category::Person)),
        );
        put(
            &store,
            acc.archive,
            seen(mail(55, "Plan C", anna, NOW - 90 * DAY, Category::Person)),
        );

        let stranger = put(
            &store,
            acc.inbox,
            mail(
                60,
                "Anfrage",
                "new@stranger.example.net",
                NOW - DAY,
                Category::Other,
            ),
        )
        .1;
        let lea = put(
            &store,
            acc.inbox,
            mail(
                61,
                "Hallo",
                "lea@example.org",
                NOW - DAY / 5,
                Category::Person,
            ),
        )
        .1;
        let old = put(
            &store,
            acc.inbox,
            mail(
                62,
                "Uralt",
                "old@stranger.example.net",
                NOW - 200 * DAY,
                Category::Other,
            ),
        )
        .1;
        Inbox {
            store,
            acc,
            news,
            bulk,
            alert,
            offer,
            meeting,
            stranger,
            lea,
            old,
        }
    }

    fn keys(facts: &SiftQueueFacts) -> Vec<&str> {
        facts.cards.iter().map(|c| c.key.as_str()).collect()
    }

    fn card<'a>(facts: &'a SiftQueueFacts, key: &str) -> &'a SiftCardFacts {
        facts.cards.iter().find(|c| c.key == key).unwrap()
    }

    fn thread_ids(card: &SiftCardFacts) -> Vec<Id> {
        card.threads.iter().map(|t| t.thread.id).collect()
    }

    fn target(store: &Store, thread_id: Id) -> SiftTarget {
        let snapshot = store
            .read(|c| actions::thread_snapshot(c, thread_id))
            .unwrap()
            .0;
        SiftTarget {
            thread_id,
            snapshot,
        }
    }

    fn input(store: &Store, threads: &[Id], decision: SiftDecision) -> SiftApplyInput {
        SiftApplyInput {
            targets: threads.iter().map(|&t| target(store, t)).collect(),
            decision,
            sender_email: None,
            future: false,
        }
    }

    /// The folder of every copy in the thread, oldest first.
    fn folder_of_thread(store: &Store, thread_id: Id) -> Vec<Id> {
        store
            .read(|c| {
                let mut s = c.prepare(
                    "SELECT folder_id FROM messages WHERE thread_id = ?1 ORDER BY date, id",
                )?;
                let rows = s.query_map([thread_id], |r| r.get(0))?;
                Ok(rows.collect::<rusqlite::Result<_>>()?)
            })
            .unwrap()
    }

    fn user_entries(store: &Store) -> i64 {
        store
            .read(|c| {
                Ok(c.query_row(
                    "SELECT count(*) FROM activity WHERE actor = 'user'",
                    [],
                    |r| r.get(0),
                )?)
            })
            .unwrap()
    }

    #[test]
    fn queue_groups_by_section_and_sender_in_order() {
        let f = inbox();
        let facts = f.store.sift_queue_facts(None).unwrap();
        assert_eq!(
            keys(&facts),
            vec![
                "sender:newsletter:news@shop.example.com",
                "sender:newsletter:info@bulk.example.com",
                "sender:notification:alerts@bank.example.com",
                "sender:other:old@stranger.example.net",
                "sender:newSender:lea@example.org",
                "sender:newSender:new@stranger.example.net",
                format!("thread:{}", f.meeting).as_str(),
                format!("thread:{}", f.offer).as_str(),
            ],
            "bulk sections by size then date, people and new senders newest first"
        );
        assert_eq!(facts.thread_count, 10);
        let news = card(&facts, "sender:newsletter:news@shop.example.com");
        assert_eq!(news.section, SiftSection::Newsletter);
        assert_eq!(thread_ids(news), f.news.to_vec(), "newest first");
        assert_eq!(news.sender.email, "news@shop.example.com");
        assert_eq!(news.logo_domain.as_deref(), Some("example.com"));
        assert_eq!(news.unsubscribe_sources.len(), 1);
        assert_eq!(
            news.unsubscribe_sources[0].list_unsubscribe,
            "<mailto:off@shop.example.com>"
        );
        let alert = card(&facts, "sender:notification:alerts@bank.example.com");
        assert_eq!(thread_ids(alert), vec![f.alert]);
        assert_eq!(
            thread_ids(card(&facts, "sender:newSender:lea@example.org")),
            vec![f.lea]
        );
        assert_eq!(
            thread_ids(card(&facts, "sender:newSender:new@stranger.example.net")),
            vec![f.stranger]
        );
        assert_eq!(
            thread_ids(card(&facts, "sender:other:old@stranger.example.net")),
            vec![f.old],
            "first seen more than 90 days ago"
        );
        assert_eq!(
            thread_ids(card(&facts, "sender:newsletter:info@bulk.example.com")),
            vec![f.bulk]
        );
        assert!(
            card(&facts, &format!("thread:{}", f.meeting))
                .contact_id
                .is_some()
        );

        let one_account = f.store.sift_queue_facts(Some(f.acc.id)).unwrap();
        assert_eq!(one_account.thread_count, 10);
        let other = add_account(&f.store, "other@example.net");
        assert_eq!(
            f.store
                .sift_queue_facts(Some(other.id))
                .unwrap()
                .thread_count,
            0
        );
    }

    #[test]
    fn sender_history_counts_every_number() {
        let f = inbox();
        let facts = f.store.sift_queue_facts(None).unwrap();
        let news = card(&facts, "sender:newsletter:news@shop.example.com").history;
        assert_eq!(
            news,
            SenderHistory {
                received: 7,
                opened: 3,
                sent: 0,
                last_sent_at: None,
                first_seen: Some(NOW - 300 * DAY),
                trashed: 2,
                archived: 1,
                spammed: 1,
                filed: None,
            }
        );
        let bulk = card(&facts, "sender:newsletter:info@bulk.example.com").history;
        assert_eq!(
            (bulk.received, bulk.archived),
            (1, 0),
            "the archive copy of an inbox message counts once, as inbox mail"
        );
        let anna = card(&facts, &format!("thread:{}", f.meeting)).history;
        assert_eq!(
            anna,
            SenderHistory {
                received: 5,
                opened: 3,
                sent: 1,
                last_sent_at: Some(NOW - 2 * DAY),
                first_seen: Some(NOW - 100 * DAY),
                trashed: 0,
                archived: 1,
                spammed: 0,
                filed: Some(FiledFolder {
                    folder_id: f.acc.custom,
                    count: 2
                }),
            }
        );
        let filed = card(&facts, &format!("thread:{}", f.meeting))
            .filed_folder
            .clone()
            .unwrap();
        assert_eq!(
            filed,
            FiledFolderInfo {
                account_id: f.acc.id,
                name: "Projekte".into()
            }
        );
    }

    #[test]
    fn filed_ties_go_to_the_folder_with_the_newest_mail() {
        let (store, acc) = store_with_account();
        store.set_clock(Some(NOW));
        let second = store
            .folders_sync(
                acc.id,
                &[
                    folder_input("INBOX", FolderRole::Inbox),
                    folder_input("Archive", FolderRole::Archive),
                    folder_input("Sent", FolderRole::Sent),
                    folder_input("Drafts", FolderRole::Drafts),
                    folder_input("Junk", FolderRole::Spam),
                    folder_input("Trash", FolderRole::Trash),
                    folder_input("Projekte", FolderRole::Custom),
                    folder_input("Kunden", FolderRole::Custom),
                ],
            )
            .unwrap()
            .into_iter()
            .find(|f| f.path == "Kunden")
            .unwrap()
            .id;
        let from = "kunde@example.org";
        put(
            &store,
            acc.custom,
            mail(1, "Eins", from, NOW - 50 * DAY, Category::Person),
        );
        put(
            &store,
            second,
            mail(2, "Zwei", from, NOW - 40 * DAY, Category::Person),
        );
        let t = put(
            &store,
            acc.inbox,
            mail(3, "Drei", from, NOW - DAY, Category::Person),
        )
        .1;
        let facts = store.sift_queue_facts(None).unwrap();
        let history = card(&facts, &format!("thread:{t}")).history;
        assert_eq!(
            history.filed,
            Some(FiledFolder {
                folder_id: second,
                count: 1
            })
        );
    }

    #[test]
    fn awaiting_reply_follows_the_newest_message() {
        let f = inbox();
        let facts = f.store.sift_queue_facts(None).unwrap();
        let awaiting = |t: Id| card(&facts, &format!("thread:{t}")).threads[0].awaiting_reply;
        assert!(awaiting(f.meeting), "Anna wrote last, unanswered");
        assert!(!awaiting(f.offer), "the owner answered last");

        let mut answered = mail(
            70,
            "Beantwortet",
            "eva@example.org",
            NOW - DAY,
            Category::Person,
        );
        answered.flags.answered = true;
        let t = put(&f.store, f.acc.inbox, answered).1;
        let facts = f.store.sift_queue_facts(None).unwrap();
        let card = facts
            .cards
            .iter()
            .find(|c| c.threads.iter().any(|x| x.thread.id == t))
            .unwrap();
        assert!(!card.threads[0].awaiting_reply);
        assert_eq!(card.threads[0].snapshot.len(), 1);
    }

    #[test]
    fn new_sender_needs_all_four_conditions() {
        let f = inbox();
        let key = "sender:newSender:new@stranger.example.net";
        assert!(keys(&f.store.sift_queue_facts(None).unwrap()).contains(&key));

        // Earlier mail of theirs outside the inbox: no longer new.
        put(
            &f.store,
            f.acc.archive,
            mail(
                80,
                "Frueher",
                "new@stranger.example.net",
                NOW - 2 * DAY,
                Category::Other,
            ),
        );
        let facts = f.store.sift_queue_facts(None).unwrap();
        assert!(keys(&facts).contains(&"sender:other:new@stranger.example.net"));

        // Marked important: a person card again.
        let lea = f
            .store
            .contact_by_email("lea@example.org")
            .unwrap()
            .unwrap();
        f.store
            .contact_update(
                lea.id,
                &ContactPatch {
                    important: Some(true),
                    ..Default::default()
                },
                Origin::User,
            )
            .unwrap();
        let facts = f.store.sift_queue_facts(None).unwrap();
        let lea_card = card(&facts, &format!("thread:{}", f.lea));
        assert_eq!(lea_card.section, SiftSection::Person);
        assert!(lea_card.sender_important);
    }

    #[test]
    fn kept_threads_return_with_newer_inbox_mail_only() {
        let f = inbox();
        let out = f
            .store
            .sift_apply(&input(&f.store, &[f.meeting], SiftDecision::Keep))
            .unwrap();
        assert!(out.undo_id.is_some());
        assert!(out.op_ids.is_empty());
        let has = |store: &Store, t: Id| {
            store
                .sift_queue_facts(None)
                .unwrap()
                .cards
                .iter()
                .any(|c| c.threads.iter().any(|x| x.thread.id == t))
        };
        assert!(!has(&f.store, f.meeting));

        let mut own = msg(90, "Re: Treffen", "acc@example.org", NOW - DAY / 2)
            .with_id("own@x")
            .reply_to_ids("m52@x", &["m52@x"]);
        own.to = vec![Address::new(None, "anna@example.org")];
        assert_eq!(put(&f.store, f.acc.sent, own).1, f.meeting);
        assert!(
            !has(&f.store, f.meeting),
            "a reply in Sent is not new inbox mail"
        );

        let again = msg(91, "Re: Treffen", "anna@example.org", NOW - DAY / 4)
            .with_id("again@x")
            .reply_to_ids("own@x", &["m52@x", "own@x"]);
        assert_eq!(put(&f.store, f.acc.inbox, again).1, f.meeting);
        assert!(has(&f.store, f.meeting), "newer inbox mail brings it back");
    }

    #[test]
    fn apply_archive_for_future_mail_creates_a_rule_and_undo_reverts_all() {
        let f = inbox();
        let before = user_entries(&f.store);
        let mut apply = input(&f.store, &f.news, SiftDecision::Archive);
        apply.sender_email = Some("News@Shop.example.com".into());
        apply.future = true;
        let out = f.store.sift_apply(&apply).unwrap();
        assert!(out.skipped.is_empty());
        assert_eq!(out.account_ids, vec![f.acc.id]);
        assert!(!out.op_ids.is_empty());
        for t in f.news {
            assert_eq!(folder_of_thread(&f.store, t), vec![f.acc.archive]);
        }
        let rule = f
            .store
            .rules_list()
            .unwrap()
            .into_iter()
            .find(|r| Some(r.id) == out.rule_id)
            .unwrap();
        assert_eq!(rule.name, "Sichten: News");
        assert_eq!(rule.account_id, None);
        assert_eq!(rule.match_mode, RuleMatch::All);
        assert_eq!(
            rule.conditions,
            vec![RuleCondition {
                field: RuleField::From,
                op: RuleOp::Equals,
                value: "news@shop.example.com".into()
            }]
        );
        assert_eq!(rule.actions, vec![RuleAction::Archive]);
        assert_eq!(user_entries(&f.store), before + 1, "one entry for the step");
        assert!(f.store.activity_list(10).unwrap().is_empty(), "hidden");

        f.store
            .activity_undo(out.undo_id.unwrap(), Origin::User)
            .unwrap();
        for t in f.news {
            assert_eq!(folder_of_thread(&f.store, t), vec![f.acc.inbox]);
        }
        assert!(f.store.rules_list().unwrap().is_empty());
        assert!(
            f.store
                .ops_list(Some(f.acc.id), None, 10)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn apply_move_checks_the_folder_and_makes_an_account_rule() {
        let f = inbox();
        let mut apply = input(
            &f.store,
            &[f.meeting],
            SiftDecision::Move {
                folder_id: f.acc.custom,
            },
        );
        apply.sender_email = Some("anna@example.org".into());
        apply.future = true;
        let out = f.store.sift_apply(&apply).unwrap();
        assert_eq!(folder_of_thread(&f.store, f.meeting), vec![f.acc.custom]);
        let rule = &f.store.rules_list().unwrap()[0];
        assert_eq!(Some(rule.id), out.rule_id);
        assert_eq!(rule.account_id, Some(f.acc.id));
        assert_eq!(
            rule.actions,
            vec![RuleAction::Move {
                folder_id: f.acc.custom
            }]
        );
        f.store
            .activity_undo(out.undo_id.unwrap(), Origin::User)
            .unwrap();
        assert_eq!(folder_of_thread(&f.store, f.meeting), vec![f.acc.inbox]);
        assert!(f.store.rules_list().unwrap().is_empty());

        let other = add_account(&f.store, "other@example.net");
        let err = f
            .store
            .sift_apply(&input(
                &f.store,
                &[f.meeting],
                SiftDecision::Move {
                    folder_id: other.custom,
                },
            ))
            .unwrap_err();
        assert_eq!(err.to_string(), "Der Ordner gehört zu einem anderen Konto.");
        let err = f
            .store
            .sift_apply(&input(
                &f.store,
                &[f.meeting],
                SiftDecision::Move {
                    folder_id: f.acc.sent,
                },
            ))
            .unwrap_err();
        assert!(matches!(err, Error::Invalid(_)));
        assert!(
            f.store
                .sift_apply(&input(
                    &f.store,
                    &[f.meeting],
                    SiftDecision::Move {
                        folder_id: f.acc.archive,
                    }
                ))
                .is_ok(),
            "the archive is a valid target"
        );
    }

    #[test]
    fn apply_spam_and_block_flag_the_sender_until_undone() {
        let f = inbox();
        let mut spam = input(&f.store, &[f.stranger], SiftDecision::Spam);
        spam.sender_email = Some("new@stranger.example.net".into());
        let out = f.store.sift_apply(&spam).unwrap();
        assert_eq!(folder_of_thread(&f.store, f.stranger), vec![f.acc.spam]);
        let contact = |email: &str| f.store.contact_by_email(email).unwrap().unwrap();
        assert!(contact("new@stranger.example.net").spam);
        assert_eq!(out.rule_id, None);
        f.store
            .activity_undo(out.undo_id.unwrap(), Origin::User)
            .unwrap();
        assert!(!contact("new@stranger.example.net").spam);
        assert_eq!(folder_of_thread(&f.store, f.stranger), vec![f.acc.inbox]);

        let mut block = input(&f.store, &[f.alert], SiftDecision::Block);
        block.sender_email = Some("alerts@bank.example.com".into());
        let out = f.store.sift_apply(&block).unwrap();
        let record = &f.store.thread_get(f.alert).unwrap()[0];
        assert!(record.flags.seen, "marked read");
        assert_eq!(record.folder_id, f.acc.trash);
        assert!(contact("alerts@bank.example.com").blocked);
        f.store
            .activity_undo(out.undo_id.unwrap(), Origin::User)
            .unwrap();
        let record = &f.store.thread_get(f.alert).unwrap()[0];
        assert!(!record.flags.seen);
        assert_eq!(record.folder_id, f.acc.inbox);
        assert!(!contact("alerts@bank.example.com").blocked);
    }

    #[test]
    fn apply_important_for_future_mail_marks_keeps_and_undoes_everything() {
        let f = inbox();
        let mut apply = input(&f.store, &[f.meeting], SiftDecision::Important);
        apply.sender_email = Some("anna@example.org".into());
        apply.future = true;
        let out = f.store.sift_apply(&apply).unwrap();
        assert!(f.store.thread_summary(f.meeting).unwrap().important);
        assert!(
            f.store
                .contact_by_email("anna@example.org")
                .unwrap()
                .unwrap()
                .important
        );
        assert!(
            !keys(&f.store.sift_queue_facts(None).unwrap())
                .contains(&format!("thread:{}", f.meeting).as_str()),
            "important threads are kept"
        );
        f.store
            .activity_undo(out.undo_id.unwrap(), Origin::User)
            .unwrap();
        assert!(!f.store.thread_summary(f.meeting).unwrap().important);
        assert!(
            !f.store
                .contact_by_email("anna@example.org")
                .unwrap()
                .unwrap()
                .important
        );
        assert!(
            keys(&f.store.sift_queue_facts(None).unwrap())
                .contains(&format!("thread:{}", f.meeting).as_str())
        );
        assert!(
            f.store
                .activity_undo(out.undo_id.unwrap(), Origin::User)
                .is_err()
        );
    }

    #[test]
    fn apply_trash_unsubscribe_and_snooze() {
        let f = inbox();
        let out = f
            .store
            .sift_apply(&input(&f.store, &[f.bulk], SiftDecision::Trash))
            .unwrap();
        assert_eq!(
            folder_of_thread(&f.store, f.bulk),
            vec![f.acc.trash, f.acc.trash]
        );
        f.store
            .activity_undo(out.undo_id.unwrap(), Origin::User)
            .unwrap();

        let mut unsubscribe = input(&f.store, &f.news[..1], SiftDecision::Unsubscribe);
        assert_eq!(
            f.store.sift_apply(&unsubscribe).unwrap_err().to_string(),
            "Für diese Entscheidung fehlt der Absender."
        );
        unsubscribe.sender_email = Some("news@shop.example.com".into());
        f.store.sift_apply(&unsubscribe).unwrap();
        assert_eq!(folder_of_thread(&f.store, f.news[0]), vec![f.acc.trash]);

        let err = f
            .store
            .sift_apply(&input(
                &f.store,
                &[f.old],
                SiftDecision::Snooze { until: NOW },
            ))
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            "«Später» braucht eine Zeit in der Zukunft."
        );
        let out = f
            .store
            .sift_apply(&input(
                &f.store,
                &[f.old],
                SiftDecision::Snooze { until: NOW + DAY },
            ))
            .unwrap();
        assert_eq!(
            f.store.thread_summary(f.old).unwrap().snoozed_until,
            Some(NOW + DAY)
        );
        assert!(
            !keys(&f.store.sift_queue_facts(None).unwrap())
                .contains(&"sender:other:old@stranger.example.net"),
            "snoozed threads leave the inbox"
        );
        f.store
            .activity_undo(out.undo_id.unwrap(), Origin::User)
            .unwrap();
        assert_eq!(f.store.thread_summary(f.old).unwrap().snoozed_until, None);
    }

    #[test]
    fn changed_threads_are_skipped_and_the_rest_go_ahead() {
        let f = inbox();
        let apply = input(&f.store, &f.news, SiftDecision::Trash);
        f.store
            .apply_thread_action(&[f.news[1]], &ThreadAction::Star, Origin::User)
            .unwrap();
        f.store
            .apply_thread_action(&[f.news[2]], &ThreadAction::Archive, Origin::User)
            .unwrap();
        let check = f.store.sift_check(&apply).unwrap();
        assert_eq!(check.remaining, vec![f.news[0]]);
        assert_eq!(check.skipped, vec![f.news[1], f.news[2]]);
        let out = f.store.sift_apply(&apply).unwrap();
        assert_eq!(out.skipped, vec![f.news[1], f.news[2]]);
        assert_eq!(folder_of_thread(&f.store, f.news[0]), vec![f.acc.trash]);
        assert_eq!(folder_of_thread(&f.store, f.news[1]), vec![f.acc.inbox]);

        // Nothing left: nothing changes, not even the sender.
        let mut spam = input(&f.store, &[f.stranger], SiftDecision::Spam);
        spam.sender_email = Some("new@stranger.example.net".into());
        f.store
            .apply_thread_action(&[f.stranger], &ThreadAction::Star, Origin::User)
            .unwrap();
        let out = f.store.sift_apply(&spam).unwrap();
        assert_eq!(out.undo_id, None);
        assert_eq!(out.skipped, vec![f.stranger]);
        assert!(
            !f.store
                .contact_by_email("new@stranger.example.net")
                .unwrap()
                .unwrap()
                .spam
        );
    }

    #[test]
    fn invalid_input_changes_nothing() {
        let f = inbox();
        let err = f
            .store
            .sift_apply(&input(&f.store, &[], SiftDecision::Trash))
            .unwrap_err();
        assert_eq!(err.to_string(), "Keine Konversation ausgewählt.");
        let mut too_many = input(&f.store, &[f.old], SiftDecision::Trash);
        too_many.targets = vec![too_many.targets[0].clone(); SIFT_MAX_TARGETS + 1];
        assert!(f.store.sift_apply(&too_many).is_err());

        let mut block = input(&f.store, &[f.old], SiftDecision::Block);
        assert!(f.store.sift_check(&block).is_err());
        block.sender_email = Some("unbekannt@example.net".into());
        assert_eq!(
            f.store.sift_apply(&block).unwrap_err().to_string(),
            "Absender unbekannt."
        );
        let mut important = input(&f.store, &[f.old], SiftDecision::Important);
        important.future = true;
        important.sender_email = Some("unbekannt@example.net".into());
        assert_eq!(
            f.store.sift_apply(&important).unwrap_err().to_string(),
            "Absender unbekannt."
        );
        let mut archive = input(&f.store, &[f.old], SiftDecision::Archive);
        archive.future = true;
        assert!(
            f.store.sift_apply(&archive).is_err(),
            "future needs the sender"
        );
        assert_eq!(folder_of_thread(&f.store, f.old), vec![f.acc.inbox]);
        assert_eq!(user_entries(&f.store), 0);
    }

    #[test]
    fn legacy_entries_still_load_next_to_sift_entries() {
        let change: Change = serde_json::from_value(serde_json::json!({
            "type": "sift",
            "messages": [],
            "snoozes": []
        }))
        .unwrap();
        assert!(matches!(change, Change::Sift { rule_id: None, .. }));
    }
}
