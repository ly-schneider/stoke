//! Triage state for incoming mail: every message is sorted once after it arrives.
//!
//! Ingest marks each new message `pending`, except copies that need no sorting (Sent, Drafts,
//! mail from the account itself, and second copies of a Message-ID, which follow the first).
//! The app's worker reads batches with [`Store::triage_next`], decides (heuristics, then the
//! AI for the unsure ones, then rules and the block list for new mail) and stores the outcome
//! with [`Store::triage_record`]. The state lives in the database, so the worker resumes where
//! it stopped after a restart.
//!
//! `arrived_new` tells mail that came in after a folder's first completed sync from mail that
//! was already there: ingest compares the UID with the folder's UIDNEXT from the last sync and
//! treats everything fetched before a folder ever finished a sync as old.

use std::collections::BTreeSet;

use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};

use crate::actions;
use crate::error::{Error, Result};
use crate::ingest::MessageFacts;
use crate::rules::{self, RuleHit};
use crate::store::Store;
use crate::threading;
use crate::types::{Address, Category, FolderRole, Id, UnixMs};
use crate::util::{html_to_text, make_snippet};

/// Longest `TriageItem::text`, in characters.
pub const TRIAGE_TEXT_CHARS: usize = 4_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TriageState {
    /// Not looked at yet.
    Pending,
    /// The heuristics were unsure; waiting for the AI step.
    WaitingAi,
    Done,
    /// Needs no sorting (Sent, Drafts, own mail, second copies).
    Skipped,
}
text_enum!(TriageState {
    Pending => "pending",
    WaitingAi => "waitingAi",
    Done => "done",
    Skipped => "skipped",
});

/// Who set a message's category or importance. Later triage results only replace a value set
/// by the same or a lower kind of decider: heuristic < AI < rule < manual (owner or Claude).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Decider {
    Heuristic,
    Ai,
    Rule,
    Manual,
}
text_enum!(Decider {
    Heuristic => "heuristic",
    Ai => "ai",
    Rule => "rule",
    Manual => "manual",
});

/// Everything the worker needs about one message, read in one query.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriageItem {
    pub message_id: Id,
    pub account_id: Id,
    pub thread_id: Id,
    pub folder_id: Id,
    pub folder_role: FolderRole,
    pub state: TriageState,
    pub date: UnixMs,
    /// Arrived after the folder's first completed sync. False for mail that was already in
    /// the mailbox when the account was set up; run the block list and rules only when true.
    pub arrived_new: bool,
    pub from: Address,
    /// To and Cc.
    pub to: Vec<Address>,
    pub subject: String,
    pub list_id: Option<String>,
    pub list_unsubscribe: Option<String>,
    pub list_unsubscribe_post: Option<String>,
    pub auto_submitted: Option<String>,
    pub precedence: Option<String>,
    pub has_calendar_part: bool,
    pub has_attachment: bool,
    pub category: Category,
    pub important: bool,
    pub category_by: Option<Decider>,
    pub importance_by: Option<Decider>,
    /// The owner has sent mail to the sender.
    pub written_to: bool,
    pub sender_blocked: bool,
    pub sender_spam: bool,
    pub sender_important: bool,
    pub body_fetched: bool,
    /// The body as plain text when fetched, otherwise the snippet; at most
    /// [`TRIAGE_TEXT_CHARS`] characters.
    pub text: String,
}

impl TriageItem {
    /// The rule inputs for `rules::evaluate`.
    pub fn facts(&self) -> MessageFacts {
        MessageFacts {
            message_id: self.message_id,
            account_id: self.account_id,
            from: self.from.clone(),
            to: self.to.clone(),
            subject: self.subject.clone(),
            list_id: self.list_id.clone(),
            has_attachment: self.has_attachment,
            category: self.category,
        }
    }
}

/// The worker's decision for one message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriageResult {
    pub message_id: Id,
    /// `None` leaves the category as it is.
    pub category: Option<Category>,
    pub important: Option<bool>,
    pub decided_by: Decider,
    /// Keep the message for the AI step instead of finishing it.
    pub waiting_for_ai: bool,
    /// Matched rules to apply in the same write, after the category above is stored. The
    /// block list can be passed as a hit too; its name appears in the log entry.
    pub rules: Vec<RuleHit>,
}

/// What a `triage_record` call changed, for events.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriageReport {
    pub recorded: usize,
    pub account_ids: Vec<Id>,
    pub thread_ids: Vec<Id>,
    /// Entries written by the rules.
    pub activity_ids: Vec<Id>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriageCounts {
    pub pending: i64,
    pub waiting_ai: i64,
}

fn queue_sql(state: TriageState) -> String {
    // The state is a literal (not a parameter) so SQLite can use the partial index.
    format!(
        "SELECT m.id, m.account_id, m.thread_id, m.folder_id, f.role, m.triage, m.date,
                m.arrived_new, m.from_name, m.from_email, m.to_json, m.cc_json, m.subject,
                m.list_id, m.list_unsubscribe, m.list_unsubscribe_post, m.auto_submitted,
                m.precedence, m.has_calendar, m.has_attachments, m.category, m.important,
                m.category_by, m.importance_by, coalesce(c.sent_count, 0) > 0,
                coalesce(c.blocked, 0), coalesce(c.spam, 0), coalesce(c.important, 0),
                b.message_id IS NOT NULL, b.text, b.html, m.snippet
         FROM messages m JOIN folders f ON f.id = m.folder_id
         LEFT JOIN message_bodies b ON b.message_id = m.id
         LEFT JOIN contacts c ON c.email = m.from_email
         WHERE m.triage = '{}'
         ORDER BY m.date DESC, m.id DESC LIMIT ?1",
        state.as_str()
    )
}

fn best_text(text: Option<String>, html: Option<String>, snippet: String) -> String {
    let body = match (text, html) {
        (Some(t), _) if !t.trim().is_empty() => t,
        (_, Some(h)) => html_to_text(&h),
        _ => String::new(),
    };
    let chosen = if body.trim().is_empty() {
        snippet
    } else {
        body
    };
    if chosen.chars().count() > TRIAGE_TEXT_CHARS {
        make_snippet(&chosen, TRIAGE_TEXT_CHARS)
    } else {
        chosen
    }
}

fn item_from_row(r: &Row<'_>) -> rusqlite::Result<TriageItem> {
    let to: String = r.get(10)?;
    let cc: String = r.get(11)?;
    let mut recipients: Vec<Address> = serde_json::from_str(&to).unwrap_or_default();
    recipients.extend(serde_json::from_str::<Vec<Address>>(&cc).unwrap_or_default());
    Ok(TriageItem {
        message_id: r.get(0)?,
        account_id: r.get(1)?,
        thread_id: r.get(2)?,
        folder_id: r.get(3)?,
        folder_role: r.get(4)?,
        state: r.get(5)?,
        date: r.get(6)?,
        arrived_new: r.get(7)?,
        from: Address {
            name: r.get(8)?,
            email: r.get(9)?,
        },
        to: recipients,
        subject: r.get(12)?,
        list_id: r.get(13)?,
        list_unsubscribe: r.get(14)?,
        list_unsubscribe_post: r.get(15)?,
        auto_submitted: r.get(16)?,
        precedence: r.get(17)?,
        has_calendar_part: r.get(18)?,
        has_attachment: r.get(19)?,
        category: r.get(20)?,
        important: r.get(21)?,
        category_by: r.get(22)?,
        importance_by: r.get(23)?,
        written_to: r.get(24)?,
        sender_blocked: r.get(25)?,
        sender_spam: r.get(26)?,
        sender_important: r.get(27)?,
        body_fetched: r.get(28)?,
        text: best_text(r.get(29)?, r.get(30)?, r.get(31)?),
    })
}

/// May a decision by `new` replace a value last set by `current`?
fn outranks(new: Decider, current: Option<Decider>) -> bool {
    current.is_none_or(|c| new >= c)
}

struct Stored {
    account_id: Id,
    message_id_header: Option<String>,
}

fn record_one(
    conn: &Connection,
    r: &TriageResult,
    now: i64,
    report: &mut TriageReport,
) -> Result<()> {
    let Some(stored) = conn
        .prepare_cached("SELECT account_id, message_id FROM messages WHERE id = ?1")?
        .query_row([r.message_id], |row| {
            Ok(Stored {
                account_id: row.get(0)?,
                message_id_header: row.get(1)?,
            })
        })
        .optional()?
    else {
        // Gone since it was read (vanished on the server); nothing to sort.
        return Ok(());
    };
    // Other copies of the same message share the decision; they are never triaged themselves.
    let mut targets = vec![r.message_id];
    if let Some(header) = &stored.message_id_header {
        let mut stmt = conn.prepare_cached(
            "SELECT id FROM messages WHERE account_id = ?1 AND message_id = ?2 AND id <> ?3",
        )?;
        let copies = stmt.query_map(params![stored.account_id, header, r.message_id], |row| {
            row.get::<_, Id>(0)
        })?;
        for c in copies {
            targets.push(c?);
        }
    }
    let mut current = conn.prepare_cached(
        "SELECT category_by, importance_by, thread_id FROM messages WHERE id = ?1",
    )?;
    let mut set_category =
        conn.prepare_cached("UPDATE messages SET category = ?2, category_by = ?3 WHERE id = ?1")?;
    let mut set_important = conn
        .prepare_cached("UPDATE messages SET important = ?2, importance_by = ?3 WHERE id = ?1")?;
    for id in &targets {
        let (category_by, importance_by, thread_id): (Option<Decider>, Option<Decider>, Id) =
            current.query_row([id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
        if let Some(category) = r.category
            && outranks(r.decided_by, category_by)
        {
            set_category.execute(params![id, category, r.decided_by])?;
        }
        if let Some(important) = r.important
            && outranks(r.decided_by, importance_by)
        {
            set_important.execute(params![id, important, r.decided_by])?;
        }
        report.thread_ids.push(thread_id);
    }
    let state = if r.waiting_for_ai {
        TriageState::WaitingAi
    } else {
        TriageState::Done
    };
    conn.prepare_cached("UPDATE messages SET triage = ?2 WHERE id = ?1")?
        .execute(params![r.message_id, state])?;
    report.account_ids.push(stored.account_id);
    for hit in &r.rules {
        if rules::targets_protected_folder(conn, &hit.actions)? {
            continue;
        }
        let out = actions::apply_rule_in(conn, r.message_id, hit, now)?;
        report.activity_ids.extend(out.activity_id);
        report.thread_ids.extend(out.thread_ids);
        report.account_ids.extend(out.account_ids);
    }
    report.recorded += 1;
    Ok(())
}

impl Store {
    /// The next messages in `state` (`Pending` or `WaitingAi`), newest first.
    pub fn triage_next(&self, state: TriageState, limit: u32) -> Result<Vec<TriageItem>> {
        if !matches!(state, TriageState::Pending | TriageState::WaitingAi) {
            return Err(Error::invalid(
                "Nur offene Nachrichten lassen sich abrufen.",
            ));
        }
        self.read(|c| {
            let mut stmt = c.prepare_cached(&queue_sql(state))?;
            let rows = stmt.query_map([limit], item_from_row)?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// Stores a batch of decisions in one write: category and importance (never over a value
    /// a higher decider set, see [`Decider`]), the new state, and the rule hits. Messages that
    /// vanished meanwhile are skipped.
    pub fn triage_record(&self, results: &[TriageResult]) -> Result<TriageReport> {
        let now = self.now();
        self.write(|tx| {
            let mut report = TriageReport::default();
            for r in results {
                record_one(tx, r, now, &mut report)?;
            }
            let threads: BTreeSet<Id> = report.thread_ids.iter().copied().collect();
            report.thread_ids = threads.into_iter().collect();
            threading::recompute_threads(tx, &report.thread_ids)?;
            report.thread_ids.retain(|t| {
                tx.query_row("SELECT 1 FROM threads WHERE id = ?1", [t], |_| Ok(()))
                    .is_ok()
            });
            let accounts: BTreeSet<Id> = report.account_ids.iter().copied().collect();
            report.account_ids = accounts.into_iter().collect();
            Ok(report)
        })
    }

    /// How many messages wait for the worker.
    pub fn triage_counts(&self) -> Result<TriageCounts> {
        self.read(|c| {
            let count = |state: TriageState| -> Result<i64> {
                Ok(c.query_row(
                    &format!(
                        "SELECT count(*) FROM messages WHERE triage = '{}'",
                        state.as_str()
                    ),
                    [],
                    |r| r.get(0),
                )?)
            };
            Ok(TriageCounts {
                pending: count(TriageState::Pending)?,
                waiting_ai: count(TriageState::WaitingAi)?,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::*;
    use crate::types::*;
    use crate::{BodyInput, ContactPatch, FolderSyncState, RuleAction};

    fn state_of(store: &Store, id: Id) -> TriageState {
        store
            .read(|c| {
                Ok(
                    c.query_row("SELECT triage FROM messages WHERE id = ?1", [id], |r| {
                        r.get(0)
                    })?,
                )
            })
            .unwrap()
    }

    #[test]
    fn ingest_sets_state_and_tells_new_from_old_mail() {
        let (store, acc) = store_with_account();
        let r = store
            .messages_upsert(acc.inbox, &[msg(1, "Alt", "anna@example.org", 1_000)])
            .unwrap();
        let old = r.inserted[0].id;
        store
            .folder_set_sync_state(
                acc.inbox,
                &FolderSyncState {
                    uidvalidity: Some(1),
                    uidnext: Some(10),
                    highestmodseq: None,
                    synced_at: Some(5_000),
                },
            )
            .unwrap();
        let r = store
            .messages_upsert(
                acc.inbox,
                &[
                    msg(12, "Neu", "anna@example.org", 9_000).with_id("neu@x"),
                    msg(5, "Nachgeladen", "anna@example.org", 2_000),
                    msg(13, "Von mir", "acc@example.org", 9_500),
                ],
            )
            .unwrap();
        let (new, backfill, own) = (r.inserted[0].id, r.inserted[1].id, r.inserted[2].id);
        let sent = store
            .messages_upsert(acc.sent, &[msg(1, "Gesendet", "acc@example.org", 3_000)])
            .unwrap()
            .inserted[0]
            .id;
        let copy = store
            .messages_upsert(
                acc.archive,
                &[msg(1, "Neu", "anna@example.org", 9_000).with_id("neu@x")],
            )
            .unwrap()
            .inserted[0]
            .id;

        for id in [old, new, backfill] {
            assert_eq!(state_of(&store, id), TriageState::Pending);
        }
        for id in [own, sent, copy] {
            assert_eq!(state_of(&store, id), TriageState::Skipped);
        }
        let queue = store.triage_next(TriageState::Pending, 10).unwrap();
        let ids: Vec<Id> = queue.iter().map(|i| i.message_id).collect();
        assert_eq!(ids, vec![new, backfill, old], "newest first");
        assert!(queue[0].arrived_new);
        assert!(!queue[1].arrived_new, "older UID fetched later is not new");
        assert!(!queue[2].arrived_new, "found on the first sync");
        assert_eq!(
            store.triage_counts().unwrap(),
            TriageCounts {
                pending: 3,
                waiting_ai: 0
            }
        );
        assert!(store.triage_next(TriageState::Done, 10).is_err());
    }

    #[test]
    fn next_reads_everything_the_worker_needs() {
        let (store, acc) = store_with_account();
        let mut news = msg(1, "Angebote", "news@shop.example.com", 2_000);
        news.headers.list_id = Some("<news.shop.example.com>".into());
        news.headers.list_unsubscribe = Some("<https://shop.example.com/u>".into());
        news.headers.auto_submitted = Some("auto-generated".into());
        news.headers.precedence = Some("bulk".into());
        news.body = Some(BodyInput {
            html: Some(format!("<p>{}</p>", "Rabatt ".repeat(2_000))),
            text: None,
        });
        let mut friend = msg(2, "Treffen?", "anna@example.org", 3_000);
        friend.cc = vec![Address::new(None, "beat@example.org")];
        friend.has_calendar_part = Some(true);
        store.messages_upsert(acc.inbox, &[news, friend]).unwrap();
        let mut sent = msg(1, "Re: Treffen?", "acc@example.org", 4_000);
        sent.to = vec![Address::new(None, "anna@example.org")];
        store.messages_upsert(acc.sent, &[sent]).unwrap();
        let shop = store
            .contact_by_email("news@shop.example.com")
            .unwrap()
            .unwrap();
        store
            .contact_update(
                shop.id,
                &ContactPatch {
                    blocked: Some(true),
                    ..Default::default()
                },
                Actor::User,
            )
            .unwrap();

        let items = store.triage_next(TriageState::Pending, 10).unwrap();
        assert_eq!(items.len(), 2);
        let (friend, news) = (&items[0], &items[1]);
        assert_eq!(friend.subject, "Treffen?");
        assert!(friend.written_to);
        assert!(!friend.sender_blocked);
        assert!(!friend.body_fetched);
        assert_eq!(friend.text, "Text zu Treffen?", "snippet without a body");
        assert_eq!(friend.to.len(), 2, "To and Cc");
        assert_eq!(friend.folder_role, FolderRole::Inbox);
        assert_eq!(friend.facts().to.len(), 2);
        assert!(news.sender_blocked);
        assert!(!news.written_to);
        assert!(news.body_fetched);
        assert!(news.text.starts_with("Rabatt Rabatt"));
        assert!(news.text.chars().count() <= TRIAGE_TEXT_CHARS + 1);
        assert_eq!(news.list_id.as_deref(), Some("<news.shop.example.com>"));
        assert_eq!(news.auto_submitted.as_deref(), Some("auto-generated"));
        assert_eq!(news.precedence.as_deref(), Some("bulk"));
        assert!(!news.has_calendar_part);
        assert_eq!(friend.auto_submitted, None);
        assert!(friend.has_calendar_part);

        let plan: Vec<String> = store
            .read(|c| {
                let mut s = c.prepare(&format!(
                    "EXPLAIN QUERY PLAN {}",
                    queue_sql(TriageState::Pending)
                ))?;
                let rows = s.query_map([10], |r| r.get::<_, String>(3))?;
                Ok(rows.collect::<rusqlite::Result<_>>()?)
            })
            .unwrap();
        let plan = plan.join(" | ");
        assert!(plan.contains("messages_triage_pending"), "{plan}");
        assert!(!plan.contains("TEMP B-TREE"), "{plan}");
    }

    #[test]
    fn triage_skips_a_legacy_rule_that_targets_sent_or_drafts() {
        let (store, acc) = store_with_account();
        let message = store
            .messages_upsert(
                acc.inbox,
                &[msg(94, "Ihre Bestellung", "shop@example.com", 1_000)],
            )
            .unwrap()
            .inserted[0]
            .id;
        let report = store
            .triage_record(&[TriageResult {
                message_id: message,
                category: None,
                important: None,
                decided_by: Decider::Heuristic,
                waiting_for_ai: false,
                rules: vec![RuleHit {
                    rule_id: 9,
                    rule_name: "Altregel".into(),
                    actions: vec![
                        RuleAction::MarkRead,
                        RuleAction::Move {
                            folder_id: acc.drafts,
                        },
                    ],
                }],
            }])
            .unwrap();
        assert_eq!(report.recorded, 1);
        let stored = store.message_get(message).unwrap();
        assert_eq!(stored.folder_role, FolderRole::Inbox);
        assert!(!stored.flags.seen, "the unsafe rule is skipped as a whole");
        assert_eq!(state_of(&store, message), TriageState::Done);
    }

    #[test]
    fn record_respects_who_decided_and_applies_rules_in_the_same_write() {
        let (store, acc) = store_with_account();
        let r = store
            .messages_upsert(
                acc.inbox,
                &[msg(1, "Ihre Bestellung", "shop@example.com", 1_000).with_id("o@x")],
            )
            .unwrap();
        let (id, thread) = (r.inserted[0].id, r.inserted[0].thread_id);
        let copy = store
            .messages_upsert(
                acc.custom,
                &[msg(1, "Ihre Bestellung", "shop@example.com", 1_000).with_id("o@x")],
            )
            .unwrap()
            .inserted[0]
            .id;

        let heuristic = TriageResult {
            message_id: id,
            category: Some(Category::Newsletter),
            important: Some(false),
            decided_by: Decider::Heuristic,
            waiting_for_ai: true,
            rules: vec![],
        };
        store
            .triage_record(std::slice::from_ref(&heuristic))
            .unwrap();
        assert_eq!(state_of(&store, id), TriageState::WaitingAi);
        assert!(
            store
                .triage_next(TriageState::Pending, 10)
                .unwrap()
                .is_empty()
        );
        let waiting = store.triage_next(TriageState::WaitingAi, 10).unwrap();
        assert_eq!(waiting[0].category_by, Some(Decider::Heuristic));

        // The owner marks it important by hand before the AI answers.
        store
            .apply_thread_action(
                &[thread],
                &ThreadAction::SetImportant { value: true },
                Actor::User,
            )
            .unwrap();
        let ai = TriageResult {
            message_id: id,
            category: Some(Category::Receipt),
            important: Some(false),
            decided_by: Decider::Ai,
            waiting_for_ai: false,
            rules: vec![RuleHit {
                rule_id: 7,
                rule_name: "Belege".into(),
                actions: vec![RuleAction::Archive],
            }],
        };
        let report = store.triage_record(&[ai]).unwrap();
        assert_eq!(report.recorded, 1);
        assert_eq!(report.activity_ids.len(), 1);
        assert_eq!(report.account_ids, vec![acc.id]);
        let rec = store.message_get(id).unwrap();
        assert_eq!(rec.category, Category::Receipt, "AI replaces the heuristic");
        assert!(rec.important, "a choice made by hand stays");
        assert_eq!(rec.folder_id, acc.archive, "the rule ran");
        assert_eq!(state_of(&store, id), TriageState::Done);
        assert_eq!(
            store.message_get(copy).unwrap().category,
            Category::Receipt,
            "copies follow"
        );
        assert_eq!(
            store.thread_summary(thread).unwrap().category,
            Category::Receipt
        );
        let entry = store.activity_get(report.activity_ids[0]).unwrap();
        assert_eq!(entry.actor, Actor::Rule);

        // A late heuristic result cannot undo the AI's answer; a rule outranks the AI.
        store.triage_record(&[heuristic]).unwrap();
        assert_eq!(store.message_get(id).unwrap().category, Category::Receipt);
        store
            .apply_rule(
                id,
                &RuleHit {
                    rule_id: 8,
                    rule_name: "Person".into(),
                    actions: vec![RuleAction::SetCategory {
                        category: Category::Person,
                    }],
                },
            )
            .unwrap();
        store
            .triage_record(&[TriageResult {
                message_id: id,
                category: Some(Category::Notification),
                important: None,
                decided_by: Decider::Ai,
                waiting_for_ai: false,
                rules: vec![],
            }])
            .unwrap();
        assert_eq!(store.message_get(id).unwrap().category, Category::Person);

        // Vanished messages are skipped, not an error.
        let report = store
            .triage_record(&[TriageResult {
                message_id: 9_999,
                category: Some(Category::Other),
                important: None,
                decided_by: Decider::Heuristic,
                waiting_for_ai: false,
                rules: vec![],
            }])
            .unwrap();
        assert_eq!(report.recorded, 0);
    }

    #[test]
    fn worker_resumes_after_reopening_the_store() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stoke.db");
        let ids: Vec<Id> = {
            let store = Store::open(&path).unwrap();
            let acc = add_account(&store, "acc@example.org");
            let batch: Vec<_> = (0..5u32)
                .map(|i| {
                    msg(
                        i + 1,
                        &format!("Mail {i}"),
                        "anna@example.org",
                        1_000 + i64::from(i),
                    )
                })
                .collect();
            let r = store.messages_upsert(acc.inbox, &batch).unwrap();
            let first_two: Vec<TriageResult> = store
                .triage_next(TriageState::Pending, 2)
                .unwrap()
                .into_iter()
                .map(|item| TriageResult {
                    message_id: item.message_id,
                    category: Some(Category::Person),
                    important: None,
                    decided_by: Decider::Heuristic,
                    waiting_for_ai: false,
                    rules: vec![],
                })
                .collect();
            store.triage_record(&first_two).unwrap();
            r.inserted.iter().map(|m| m.id).collect()
        };
        let store = Store::open_existing(&path).unwrap();
        assert_eq!(store.triage_counts().unwrap().pending, 3);
        let rest: Vec<Id> = store
            .triage_next(TriageState::Pending, 10)
            .unwrap()
            .iter()
            .map(|i| i.message_id)
            .collect();
        assert_eq!(
            rest,
            vec![ids[2], ids[1], ids[0]],
            "the two newest were done before"
        );
    }
}
