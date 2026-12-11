//! The activity log: every change made by MCP or a rule, with the state needed to undo it.

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::actions::{self, ActionOutcome, MessageChange, SnoozeChange};
use crate::contacts;
use crate::drafts::{self, DraftSnapshot};
use crate::error::{Error, OrNotFound, Result};
use crate::ops::mask;
use crate::rules;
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
}

impl Change {
    fn undoable(&self) -> bool {
        !matches!(self, Change::Undo { .. })
    }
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
    conn.prepare_cached(
        "INSERT INTO activity (actor, summary, account_id, at, undoable, change)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?
    .execute(params![
        actor,
        summary,
        account_id,
        at,
        change.undoable(),
        serde_json::to_string(change)?
    ])?;
    Ok(conn.last_insert_rowid())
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

    pub fn activity_get(&self, id: Id) -> Result<ActivityEntry> {
        self.read(|c| entry_get(c, id))
    }

    /// Undoes an entry: applies the inverse locally (only where nothing newer changed the same
    /// field) and enqueues the inverse server ops. An undo by MCP or a rule is logged itself.
    pub fn activity_undo(&self, entry_id: Id, origin: Origin) -> Result<ActionOutcome> {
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
            let mut outcome = ActionOutcome::default();
            match &change {
                Change::Mail { messages, snoozes } => {
                    let inverse = actions::revert(tx, messages, mask::ALL, origin, true, now)?;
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
                }
                Change::DraftCreated { draft_id } => {
                    if let Some(account) = drafts::delete_local(tx, *draft_id, now)? {
                        outcome.account_ids = vec![account];
                    }
                }
                Change::DraftUpdated { before } => {
                    drafts::restore(tx, before, now)?;
                    outcome.account_ids = vec![before.account_id];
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
