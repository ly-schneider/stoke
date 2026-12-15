//! The activity log: every change made by MCP or a rule, with the state needed to undo it.

use std::cell::RefCell;

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::actions::{self, ActionOutcome, MessageChange, SnoozeChange};
use crate::contacts;
use crate::drafts::{self, DraftSnapshot};
use crate::error::{Error, OrNotFound, Result};
use crate::ops::mask;
use crate::rules;
use crate::sift::{self, ContactFlags, KeptChange};
use crate::store::Store;
use crate::types::{ActivityEntry, Actor, ContactPatch, Id, Origin, Rule};

/// What an entry changed, stored as JSON in `activity.change`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub(crate) enum Change {
    Mail {
        messages: Vec<MessageChange>,
        snoozes: Vec<SnoozeChange>,
        #[serde(default)]
        move_op_ids: Vec<Id>,
    },
    DraftCreated {
        draft_id: Id,
    },
    DraftUpdated {
        before: DraftSnapshot,
    },
    DraftDeleted {
        before: DraftSnapshot,
    },
    ContactUpdated {
        contact_id: Id,
        before: ContactPatch,
    },
    ContactCreated {
        contact_id: Id,
    },
    RuleSaved {
        rule_id: Id,
        before: Option<Rule>,
    },
    RuleDeleted {
        before: Rule,
    },
    /// An undo made by MCP or a rule. Not undoable itself.
    Undo {
        entry_id: Id,
    },
    /// One Sichten decision: mail, the sender's flags, a rule for future mail and kept
    /// threads. Undone in reverse order.
    Sift {
        #[serde(default)]
        messages: Vec<MessageChange>,
        #[serde(default)]
        snoozes: Vec<SnoozeChange>,
        #[serde(default)]
        move_op_ids: Vec<Id>,
        #[serde(default)]
        contacts: Vec<ContactFlags>,
        #[serde(default)]
        rule_id: Option<Id>,
        #[serde(default)]
        kept: Vec<KeptChange>,
    },
}

impl Change {
    fn undoable(&self) -> bool {
        !matches!(self, Change::Undo { .. })
    }

    fn kind(&self) -> ActivityKind {
        match self {
            Change::Mail { .. } | Change::Sift { .. } => ActivityKind::Mail,
            Change::DraftCreated { .. }
            | Change::DraftUpdated { .. }
            | Change::DraftDeleted { .. } => ActivityKind::Draft,
            Change::ContactUpdated { .. } | Change::ContactCreated { .. } => ActivityKind::Contact,
            Change::RuleSaved { .. } | Change::RuleDeleted { .. } => ActivityKind::Rule,
            Change::Undo { .. } => ActivityKind::Undo,
        }
    }

    /// Every account the change touched; empty for contacts and rules without an account.
    fn accounts(&self, account_id: Option<Id>) -> Vec<Id> {
        let mut ids: Vec<Id> = match self {
            Change::Mail {
                messages, snoozes, ..
            }
            | Change::Sift {
                messages, snoozes, ..
            } => messages
                .iter()
                .map(|m| m.account_id)
                .chain(snoozes.iter().map(|s| s.account_id))
                .collect(),
            _ => account_id.into_iter().collect(),
        };
        ids.sort_unstable();
        ids.dedup();
        ids
    }
}

fn add_scope_account(accounts: &mut Vec<Id>, account_id: Option<Id>) {
    if let Some(account_id) = account_id
        && !accounts.contains(&account_id)
    {
        accounts.push(account_id);
    }
}

fn current_account(conn: &Connection, table: &str, id: Id) -> Result<Option<Id>> {
    let sql = format!("SELECT account_id FROM {table} WHERE id = ?1");
    Ok(conn
        .prepare_cached(&sql)?
        .query_row([id], |row| row.get(0))
        .optional()?)
}

fn mcp_undo_scope(
    conn: &Connection,
    entry: &ActivityEntry,
    change: &Change,
) -> Result<(bool, Vec<Id>)> {
    let mut global = false;
    let mut accounts = change.accounts(entry.account_id);
    match change {
        Change::Mail {
            messages, snoozes, ..
        }
        | Change::Sift {
            messages, snoozes, ..
        } => {
            global |= matches!(change, Change::Sift { .. });
            for message in messages {
                add_scope_account(
                    &mut accounts,
                    current_account(conn, "messages", message.message_id)?,
                );
            }
            for snooze in snoozes {
                add_scope_account(
                    &mut accounts,
                    current_account(conn, "threads", snooze.thread_id)?,
                );
            }
        }
        Change::DraftCreated { draft_id } => {
            accounts.clear();
            add_scope_account(&mut accounts, current_account(conn, "drafts", *draft_id)?);
        }
        Change::DraftUpdated { before } => {
            accounts.clear();
            add_scope_account(
                &mut accounts,
                Some(current_account(conn, "drafts", before.id)?.unwrap_or(before.account_id)),
            );
        }
        Change::DraftDeleted { before } => {
            accounts.clear();
            add_scope_account(&mut accounts, Some(before.account_id));
        }
        Change::ContactUpdated { .. } | Change::ContactCreated { .. } => global = true,
        Change::RuleSaved { rule_id, before } => {
            accounts.clear();
            let current: Option<Option<Id>> = conn
                .prepare_cached("SELECT account_id FROM rules WHERE id = ?1")?
                .query_row([rule_id], |row| row.get(0))
                .optional()?;
            global |= current.is_some_and(|account| account.is_none());
            add_scope_account(&mut accounts, current.flatten());
            if let Some(rule) = before {
                global |= rule.account_id.is_none();
                add_scope_account(&mut accounts, rule.account_id);
            }
        }
        Change::RuleDeleted { before } => {
            accounts.clear();
            let current: Option<Option<Id>> = conn
                .prepare_cached("SELECT account_id FROM rules WHERE id = ?1")?
                .query_row([before.id], |row| row.get(0))
                .optional()?;
            global |=
                before.account_id.is_none() || current.is_some_and(|account| account.is_none());
            add_scope_account(&mut accounts, current.flatten());
            add_scope_account(&mut accounts, before.account_id);
        }
        Change::Undo { .. } => {}
    }
    accounts.sort_unstable();
    Ok((global, accounts))
}

fn require_mcp_undo_scope(conn: &Connection, change: &Change, entry: &ActivityEntry) -> Result<()> {
    let (global, accounts) = mcp_undo_scope(conn, entry, change)?;
    if global {
        let limited: bool = conn
            .prepare_cached("SELECT EXISTS (SELECT 1 FROM accounts WHERE mcp_access <> 'triage')")?
            .query_row([], |row| row.get(0))?;
        if limited {
            return Err(Error::invalid(
                "Undoing this change would affect every account, which Claude may only do when every account is set to «Sortieren». Give an accountId instead.",
            ));
        }
    } else {
        for account_id in accounts {
            let (name, email, access): (String, String, crate::types::McpAccess) = conn
                .prepare_cached("SELECT name, email, mcp_access FROM accounts WHERE id = ?1")?
                .query_row([account_id], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?))
                })
                .optional()?
                .ok_or_else(|| Error::not_found("account", account_id))?;
            match access {
                crate::types::McpAccess::Triage => {}
                crate::types::McpAccess::None => {
                    return Err(Error::not_found("account", account_id));
                }
                level => {
                    let label = match level {
                        crate::types::McpAccess::Read => "Lesen",
                        crate::types::McpAccess::Triage => "Sortieren",
                        crate::types::McpAccess::None => {
                            return Err(Error::not_found("account", account_id));
                        }
                    };
                    return Err(Error::invalid(format!(
                        "The account «{name}» ({email}) is set to «{label}» for Claude, so Claude can read it but not change it. The owner can set it to «Sortieren» in the Stoke app under Einstellungen > Konten."
                    )));
                }
            }
        }
    }
    Ok(())
}

/// What kind of change an entry records, so a caller can check the matching permission
/// before undoing it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ActivityKind {
    /// Thread and message changes (move, flags, snooze, rules acting on mail).
    Mail,
    Draft,
    Rule,
    Contact,
    /// The record of an undo; not undoable itself.
    Undo,
}
text_enum!(ActivityKind {
    Mail => "mail",
    Draft => "draft",
    Rule => "rule",
    Contact => "contact",
    Undo => "undo",
});

/// An entry written by a write, as returned by `Store::capture_activity`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityRef {
    pub id: Id,
    pub kind: ActivityKind,
}

/// An entry with what `ActivityEntry` leaves out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityInfo {
    pub entry: ActivityEntry,
    pub kind: ActivityKind,
    /// Every account the change touched; empty for contacts and global rules.
    pub account_ids: Vec<Id>,
}

thread_local! {
    /// Open `capture_activity` frames on this thread, innermost last.
    static CAPTURES: RefCell<Vec<Vec<ActivityRef>>> = const { RefCell::new(Vec::new()) };
    /// Entries recorded in the write transaction running on this thread.
    static IN_TX: RefCell<Vec<ActivityRef>> = const { RefCell::new(Vec::new()) };
}

pub(crate) fn capture_tx_begin() {
    IN_TX.with(|t| t.borrow_mut().clear());
}

pub(crate) fn capture_tx_end(committed: bool) {
    let written = IN_TX.with(|t| std::mem::take(&mut *t.borrow_mut()));
    if committed && !written.is_empty() {
        CAPTURES.with(|c| {
            for frame in c.borrow_mut().iter_mut() {
                frame.extend_from_slice(&written);
            }
        });
    }
}

/// Pops the frame even when the closure panics.
struct CaptureFrame;

impl Drop for CaptureFrame {
    fn drop(&mut self) {
        CAPTURES.with(|c| {
            c.borrow_mut().pop();
        });
    }
}

fn revert_mail(
    tx: &Connection,
    messages: &[MessageChange],
    snoozes: &[SnoozeChange],
    move_op_ids: &[Id],
    origin: Origin,
    now: i64,
    outcome: &mut ActionOutcome,
) -> Result<()> {
    let inverse = actions::revert_activity(tx, messages, mask::ALL, move_op_ids, origin, now)?;
    let snooze_inverse = actions::revert_snoozes(tx, snoozes, origin, now)?;
    outcome.messages_changed = inverse.len();
    let mut accounts: Vec<Id> = inverse
        .iter()
        .map(|c| c.account_id)
        .chain(snooze_inverse.iter().map(|s| s.account_id))
        .collect();
    accounts.sort_unstable();
    accounts.dedup();
    outcome.account_ids = accounts;
    let ids: Vec<Id> = inverse.iter().map(|c| c.message_id).collect();
    let mut threads = crate::threading::threads_of_messages(tx, &ids)?;
    threads.extend(snooze_inverse.iter().map(|s| s.thread_id));
    threads.sort_unstable();
    threads.dedup();
    outcome.thread_ids = threads;
    Ok(())
}

/// The user's own undo entries kept; older ones are deleted as new ones arrive.
pub const USER_UNDO_KEEP: i64 = 200;

pub(crate) fn prune_user_entries(conn: &Connection) -> Result<()> {
    conn.prepare_cached(
        "DELETE FROM activity WHERE actor = 'user' AND id < coalesce(
           (SELECT id FROM activity WHERE actor = 'user' ORDER BY id DESC LIMIT 1 OFFSET ?1), 0)",
    )?
    .execute([USER_UNDO_KEEP - 1])?;
    Ok(())
}

pub(crate) fn record(
    conn: &Connection,
    actor: Actor,
    summary: &str,
    account_id: Option<Id>,
    at: i64,
    change: &Change,
) -> Result<Id> {
    let kind = change.kind();
    conn.prepare_cached(
        "INSERT INTO activity (actor, summary, account_id, at, undoable, change, kind, accounts)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
    )?
    .execute(params![
        actor,
        summary,
        account_id,
        at,
        change.undoable(),
        serde_json::to_string(change)?,
        kind,
        serde_json::to_string(&change.accounts(account_id))?
    ])?;
    let id = conn.last_insert_rowid();
    IN_TX.with(|t| t.borrow_mut().push(ActivityRef { id, kind }));
    Ok(id)
}

/// The SQL condition "every account the entry touched is in the JSON array `?{param}`".
fn entry_in_scope(param: u8) -> String {
    format!(
        "NOT EXISTS (SELECT 1 FROM json_each(activity.accounts) j
                     WHERE j.value NOT IN (SELECT value FROM json_each(?{param})))"
    )
}

const ENTRY_COLS: &str = "id, actor, summary, account_id, at, undoable, undone";

fn entry_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ActivityEntry> {
    Ok(ActivityEntry {
        id: r.get(0)?,
        actor: r.get(1)?,
        summary: r.get(2)?,
        account_id: r.get(3)?,
        at: r.get(4)?,
        undoable: r.get(5)?,
        undone: r.get(6)?,
    })
}

pub(crate) fn entry_get(conn: &Connection, id: Id) -> Result<ActivityEntry> {
    let sql = format!("SELECT {ENTRY_COLS} FROM activity WHERE id = ?1");
    conn.prepare_cached(&sql)?
        .query_row([id], entry_from_row)
        .or_not_found("Eintrag", id)
}

impl Store {
    /// Changes made by MCP and rules, newest first. The user's own undo entries are left out.
    pub fn activity_list(&self, limit: u32) -> Result<Vec<ActivityEntry>> {
        self.read(|c| {
            let sql = format!(
                "SELECT {ENTRY_COLS} FROM activity WHERE actor <> 'user'
                 ORDER BY at DESC, id DESC LIMIT ?1"
            );
            let mut stmt = c.prepare_cached(&sql)?;
            let rows = stmt.query_map([limit], entry_from_row)?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// Like `activity_list`, but only entries whose every touched account is in `accounts`.
    /// Entries that touch no account (contacts, global rules) are always included.
    pub fn activity_list_scoped(&self, limit: u32, accounts: &[Id]) -> Result<Vec<ActivityEntry>> {
        let scope = serde_json::to_string(accounts)?;
        self.read(|c| {
            let sql = format!(
                "SELECT {ENTRY_COLS} FROM activity WHERE actor <> 'user' AND {}
                 ORDER BY at DESC, id DESC LIMIT ?1",
                entry_in_scope(2)
            );
            let mut stmt = c.prepare_cached(&sql)?;
            let rows = stmt.query_map(params![limit, scope], entry_from_row)?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// The entry with its kind and the accounts it touched.
    pub fn activity_info(&self, id: Id) -> Result<ActivityInfo> {
        self.read(|c| {
            let entry = entry_get(c, id)?;
            let (kind, accounts): (ActivityKind, String) = c
                .prepare_cached("SELECT kind, accounts FROM activity WHERE id = ?1")?
                .query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))?;
            Ok(ActivityInfo {
                entry,
                kind,
                account_ids: serde_json::from_str(&accounts)?,
            })
        })
    }

    /// Runs `f` and returns the activity entries that writes on this thread committed while
    /// it ran, oldest first. Writes by other threads or processes are never included, so this
    /// is exact even when several writers interleave. Entries of a write that failed or rolled
    /// back are not reported. Captures nest: an outer capture also sees inner ones.
    pub fn capture_activity<T, E>(
        &self,
        f: impl FnOnce() -> std::result::Result<T, E>,
    ) -> std::result::Result<(T, Vec<ActivityRef>), E> {
        CAPTURES.with(|c| c.borrow_mut().push(Vec::new()));
        let frame = CaptureFrame;
        let result = f();
        let captured = CAPTURES.with(|c| c.borrow_mut().last_mut().map(std::mem::take));
        drop(frame);
        result.map(|v| (v, captured.unwrap_or_default()))
    }

    pub fn activity_get(&self, id: Id) -> Result<ActivityEntry> {
        self.read(|c| entry_get(c, id))
    }

    /// Undoes an entry: applies the inverse locally (only where nothing newer changed the same
    /// field) and enqueues the inverse server ops. An undo by MCP or a rule is logged itself.
    pub fn activity_undo(&self, entry_id: Id, origin: Origin) -> Result<ActionOutcome> {
        self.activity_undo_inner(entry_id, origin, false)
    }

    /// MCP undo rechecks the current object scope in the same transaction as applying it.
    pub fn activity_undo_scoped(&self, entry_id: Id) -> Result<ActionOutcome> {
        self.activity_undo_inner(entry_id, Origin::Mcp, true)
    }

    fn activity_undo_inner(
        &self,
        entry_id: Id,
        origin: Origin,
        check_mcp_scope: bool,
    ) -> Result<ActionOutcome> {
        let now = self.now();
        self.write(|tx| {
            let entry = entry_get(tx, entry_id)?;
            if !entry.undoable {
                return Err(Error::invalid(
                    "Diese Änderung lässt sich nicht rückgängig machen.",
                ));
            }
            if entry.undone {
                return Err(Error::invalid(
                    "Diese Änderung wurde bereits rückgängig gemacht.",
                ));
            }
            let change: Change = tx
                .query_row(
                    "SELECT change FROM activity WHERE id = ?1",
                    [entry_id],
                    |r| r.get::<_, String>(0),
                )
                .map(|s| serde_json::from_str(&s))??;
            if check_mcp_scope {
                require_mcp_undo_scope(tx, &change, &entry)?;
            }
            let mut outcome = ActionOutcome::default();
            match &change {
                Change::Mail {
                    messages,
                    snoozes,
                    move_op_ids,
                } => {
                    revert_mail(
                        tx,
                        messages,
                        snoozes,
                        move_op_ids,
                        origin,
                        now,
                        &mut outcome,
                    )?;
                }
                Change::Sift {
                    messages,
                    snoozes,
                    move_op_ids,
                    contacts,
                    rule_id,
                    kept,
                } => {
                    sift::revert_kept(tx, kept)?;
                    if let Some(rule_id) = rule_id {
                        rules::delete_row(tx, *rule_id)?;
                    }
                    sift::revert_contacts(tx, contacts)?;
                    revert_mail(
                        tx,
                        messages,
                        snoozes,
                        move_op_ids,
                        origin,
                        now,
                        &mut outcome,
                    )?;
                }
                Change::DraftCreated { draft_id } => {
                    drafts::ensure_editable(tx, *draft_id)?;
                    if let Some(account) = drafts::delete_local(tx, *draft_id, now)? {
                        outcome.account_ids = vec![account];
                    }
                }
                Change::DraftUpdated { before } => {
                    drafts::ensure_editable(tx, before.id)?;
                    outcome.account_ids = vec![drafts::restore(tx, before, now)?];
                }
                Change::DraftDeleted { before } => {
                    drafts::recreate(tx, before, now)?;
                    outcome.account_ids = vec![before.account_id];
                }
                Change::ContactUpdated { contact_id, before } => {
                    if tx
                        .query_row("SELECT 1 FROM contacts WHERE id = ?1", [contact_id], |_| {
                            Ok(())
                        })
                        .optional()?
                        .is_some()
                    {
                        contacts::apply_patch(tx, *contact_id, before)?;
                    }
                }
                Change::ContactCreated { contact_id } => {
                    tx.execute("DELETE FROM contacts WHERE id = ?1", [contact_id])?;
                }
                Change::RuleSaved { rule_id, before } => match before {
                    Some(rule) => rules::restore(tx, rule, now)?,
                    None => rules::delete_row(tx, *rule_id)?,
                },
                Change::RuleDeleted { before } => rules::restore(tx, before, now)?,
                Change::Undo { .. } => {}
            }
            tx.execute("UPDATE activity SET undone = 1 WHERE id = ?1", [entry_id])?;
            if origin.is_logged() {
                outcome.activity_id = Some(record(
                    tx,
                    origin,
                    &format!("Rückgängig: {}", entry.summary),
                    entry.account_id,
                    now,
                    &Change::Undo { entry_id },
                )?);
            }
            Ok(outcome)
        })
    }

    /// Deletes entries older than `before`.
    pub fn activity_prune(&self, before: i64) -> Result<usize> {
        self.write(|tx| Ok(tx.execute("DELETE FROM activity WHERE at < ?1", [before])?))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::testutil::*;
    use crate::types::*;
    use crate::{DraftFields, RuleAction, RuleCondition, RuleField, RuleInput, RuleMatch, RuleOp};

    #[test]
    fn legacy_mail_change_has_no_move_lineage() {
        let change: Change = serde_json::from_value(serde_json::json!({
            "type": "mail",
            "messages": [],
            "snoozes": []
        }))
        .unwrap();
        assert!(matches!(change, Change::Mail { move_op_ids, .. } if move_op_ids.is_empty()));
    }

    #[test]
    fn scoped_activity_hides_entries_touching_hidden_accounts() {
        let (store, acc) = store_with_account();
        let hidden = add_account(&store, "geheim@example.net");
        let a = store
            .messages_upsert(acc.inbox, &[msg(1, "Sichtbar", "a@example.org", 1)])
            .unwrap();
        let h = store
            .messages_upsert(hidden.inbox, &[msg(1, "Geheim", "b@example.org", 2)])
            .unwrap();
        let (ta, th) = (a.inserted[0].thread_id, h.inserted[0].thread_id);
        store
            .apply_thread_action(&[ta], &ThreadAction::MarkRead, Actor::Mcp)
            .unwrap();
        store
            .apply_thread_action(&[th], &ThreadAction::MarkRead, Actor::Mcp)
            .unwrap();
        let both = store
            .apply_thread_action(&[ta, th], &ThreadAction::Star, Actor::Mcp)
            .unwrap();
        store
            .contact_create(
                &ContactInput {
                    name: String::new(),
                    email: "c@example.org".into(),
                    company: None,
                    phone: None,
                },
                Actor::Mcp,
            )
            .unwrap();
        assert_eq!(store.activity_list(10).unwrap().len(), 4);
        let scoped = store.activity_list_scoped(10, &[acc.id]).unwrap();
        let summaries: Vec<&str> = scoped.iter().map(|e| e.summary.as_str()).collect();
        assert_eq!(
            summaries,
            vec![
                "Kontakt «c@example.org» erstellt",
                "«Sichtbar» als gelesen markiert"
            ]
        );
        let info = store.activity_info(both.activity_id.unwrap()).unwrap();
        assert_eq!(info.kind, ActivityKind::Mail);
        assert_eq!(info.account_ids, vec![acc.id, hidden.id]);
        assert_eq!(info.entry.account_id, None);
    }

    #[test]
    fn capture_reports_exactly_the_entries_of_a_write() {
        let (store, acc) = store_with_account();
        let (draft, created) = store
            .capture_activity(|| {
                store.draft_create(ComposeMode::New, Some(acc.id), None, Actor::Mcp)
            })
            .unwrap();
        assert_eq!(created.len(), 1);
        assert_eq!(created[0].kind, ActivityKind::Draft);
        let ((), deleted) = store
            .capture_activity(|| store.draft_delete(draft.id, Actor::Mcp))
            .unwrap();
        assert_eq!(deleted.len(), 1);
        assert_ne!(deleted[0].id, created[0].id);

        let rule = RuleInput {
            id: None,
            name: "Shop".into(),
            enabled: true,
            account_id: Some(acc.id),
            match_mode: RuleMatch::All,
            conditions: vec![RuleCondition {
                field: RuleField::From,
                op: RuleOp::Contains,
                value: "shop".into(),
            }],
            actions: vec![RuleAction::Archive],
        };
        let (saved, refs) = store
            .capture_activity(|| store.rule_save(&rule, Actor::Mcp))
            .unwrap();
        assert_eq!(
            refs.iter().map(|r| r.kind).collect::<Vec<_>>(),
            vec![ActivityKind::Rule]
        );
        assert_eq!(
            store.activity_info(refs[0].id).unwrap().kind,
            ActivityKind::Rule
        );
        let ((), refs) = store
            .capture_activity(|| store.rule_delete(saved.id, Actor::Mcp))
            .unwrap();
        assert_eq!(refs.len(), 1);

        // User changes to drafts write nothing; a failed write reports nothing.
        let (_, none) = store
            .capture_activity(|| {
                store.draft_create(ComposeMode::New, Some(acc.id), None, Actor::User)
            })
            .unwrap();
        assert!(none.is_empty());
        let failed = store.capture_activity(|| store.draft_delete(9_999, Actor::Mcp));
        assert!(failed.is_err());

        // Nested captures: the outer one sees both writes, the inner one only its own.
        let ((_, inner), outer) = store
            .capture_activity(|| {
                store.draft_create(ComposeMode::New, Some(acc.id), None, Actor::Mcp)?;
                store.capture_activity(|| {
                    store.draft_create_with(
                        ComposeMode::New,
                        Some(acc.id),
                        None,
                        &DraftFields {
                            subject: Some("Innen".into()),
                            ..Default::default()
                        },
                        Actor::Mcp,
                    )
                })
            })
            .unwrap();
        assert_eq!(inner.len(), 1);
        assert_eq!(outer.len(), 2);
        assert_eq!(outer[1], inner[0]);
    }

    #[test]
    fn capture_is_exact_under_interleaved_writers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stoke.db");
        let store = Arc::new(crate::Store::open(&path).unwrap());
        let acc = add_account(&store, "acc@example.org");
        let r = store
            .messages_upsert(acc.inbox, &[msg(1, "Hallo", "anna@example.org", 1)])
            .unwrap();
        let thread = r.inserted[0].thread_id;
        let contact = store.contact_by_email("anna@example.org").unwrap().unwrap();

        const ROUNDS: usize = 40;
        // Another thread of this process and a second connection (like the CLI) keep logging
        // MCP changes while the main thread captures its own.
        let noisy = Arc::clone(&store);
        let same_process = std::thread::spawn(move || {
            for i in 0..ROUNDS {
                let action = if i % 2 == 0 {
                    ThreadAction::Star
                } else {
                    ThreadAction::Unstar
                };
                noisy
                    .apply_thread_action(&[thread], &action, Actor::Mcp)
                    .unwrap();
            }
        });
        let other_path = path.clone();
        let other_process = std::thread::spawn(move || {
            let other = crate::Store::open(&other_path).unwrap();
            for i in 0..ROUNDS {
                let patch = ContactPatch {
                    important: Some(i % 2 == 0),
                    ..Default::default()
                };
                other
                    .contact_update(contact.id, &patch, Actor::Mcp)
                    .unwrap();
            }
        });
        let mut mine = Vec::new();
        for _ in 0..ROUNDS {
            let (_, refs) = store
                .capture_activity(|| {
                    store.draft_create_with(
                        ComposeMode::New,
                        Some(acc.id),
                        None,
                        &DraftFields {
                            subject: Some("Eigener Entwurf".into()),
                            ..Default::default()
                        },
                        Actor::Mcp,
                    )
                })
                .unwrap();
            assert_eq!(refs.len(), 1);
            mine.push(refs[0]);
        }
        same_process.join().unwrap();
        other_process.join().unwrap();
        for r in &mine {
            let info = store.activity_info(r.id).unwrap();
            assert_eq!(info.kind, ActivityKind::Draft);
            assert_eq!(info.entry.summary, "Entwurf «Eigener Entwurf» erstellt");
        }
        let drafts_logged = store
            .activity_list(1_000)
            .unwrap()
            .into_iter()
            .filter(|e| e.summary.starts_with("Entwurf"))
            .count();
        assert_eq!(drafts_logged, ROUNDS);
        assert_eq!(store.activity_list(1_000).unwrap().len(), 3 * ROUNDS);
    }
}
