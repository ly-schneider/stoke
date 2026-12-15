//! Mail rules: storage and a pure matcher.
//!
//! Matching is case-insensitive. `from` and `to` compare against both the address and the
//! display name; `to` covers To and Cc. `hasAttachment` takes "true"/"false" and `category` a
//! category name, with the `is` or `equals` operator.

use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};

use crate::accounts::folder_get;
use crate::activity::{self, Change};
use crate::error::{Error, OrNotFound, Result};
use crate::ingest::MessageFacts;
use crate::store::Store;
use crate::types::{
    Address, Category, FolderRole, Id, Origin, Rule, RuleAction, RuleCondition, RuleField,
    RuleInput, RuleOp,
};

/// A rule that matched, with the actions to run (see `Store::apply_rule`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleHit {
    pub rule_id: Id,
    pub rule_name: String,
    pub actions: Vec<RuleAction>,
}

/// Evaluates rules against one message, in the given order. Disabled rules, rules for
/// another account and rules without conditions never match.
pub fn evaluate(rules: &[Rule], facts: &MessageFacts) -> Vec<RuleHit> {
    rules
        .iter()
        .filter(|r| r.enabled && !r.conditions.is_empty())
        .filter(|r| r.account_id.is_none_or(|a| a == facts.account_id))
        .filter(|r| match r.match_mode {
            crate::types::RuleMatch::All => {
                r.conditions.iter().all(|c| condition_matches(c, facts))
            }
            crate::types::RuleMatch::Any => {
                r.conditions.iter().any(|c| condition_matches(c, facts))
            }
        })
        .map(|r| RuleHit {
            rule_id: r.id,
            rule_name: r.name.clone(),
            actions: r.actions.clone(),
        })
        .collect()
}

pub fn condition_matches(c: &RuleCondition, facts: &MessageFacts) -> bool {
    let needle = c.value.trim().to_lowercase();
    match c.field {
        RuleField::From => address_matches(c.op, &facts.from, &needle),
        RuleField::To => facts.to.iter().any(|a| address_matches(c.op, a, &needle)),
        RuleField::Subject => text_matches(c.op, &facts.subject, &needle),
        RuleField::ListId => facts.list_id.as_deref().is_some_and(|l| {
            let l = l.trim();
            let inner = match (l.rfind('<'), l.rfind('>')) {
                (Some(s), Some(e)) if s < e => &l[s + 1..e],
                _ => l,
            };
            text_matches(c.op, inner, needle.trim_matches(['<', '>']))
        }),
        RuleField::HasAttachment => match needle.as_str() {
            "true" | "ja" | "1" | "yes" => facts.has_attachment,
            "false" | "nein" | "0" | "no" => !facts.has_attachment,
            _ => false,
        },
        RuleField::Category => Category::parse(&needle) == Some(facts.category),
    }
}

fn address_matches(op: RuleOp, a: &Address, needle: &str) -> bool {
    text_matches(op, &a.email, needle)
        || a.name
            .as_deref()
            .is_some_and(|n| text_matches(op, n, needle))
}

fn text_matches(op: RuleOp, hay: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let hay = hay.trim().to_lowercase();
    match op {
        RuleOp::Contains => hay.contains(needle),
        RuleOp::Equals | RuleOp::Is => hay == needle,
        RuleOp::EndsWith => hay.ends_with(needle),
    }
}

const RULE_COLS: &str = "id, name, enabled, account_id, match_mode, conditions, actions";

fn rule_from_row(r: &Row<'_>) -> rusqlite::Result<Rule> {
    let conditions: String = r.get(5)?;
    let actions: String = r.get(6)?;
    Ok(Rule {
        id: r.get(0)?,
        name: r.get(1)?,
        enabled: r.get(2)?,
        account_id: r.get(3)?,
        match_mode: r.get(4)?,
        conditions: serde_json::from_str(&conditions).unwrap_or_default(),
        actions: serde_json::from_str(&actions).unwrap_or_default(),
    })
}

fn rule_get(conn: &Connection, id: Id) -> Result<Rule> {
    let sql = format!("SELECT {RULE_COLS} FROM rules WHERE id = ?1");
    conn.prepare_cached(&sql)?
        .query_row([id], rule_from_row)
        .or_not_found("Regel", id)
}

fn all_rules(conn: &Connection) -> Result<Vec<Rule>> {
    let sql = format!("SELECT {RULE_COLS} FROM rules ORDER BY id");
    let mut stmt = conn.prepare_cached(&sql)?;
    let rows = stmt.query_map([], rule_from_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Ids of rules with a `from` or `to` condition that matches this address.
pub(crate) fn rules_mentioning(conn: &Connection, email: &str) -> Result<Vec<Id>> {
    let addr = Address::new(None, email);
    Ok(all_rules(conn)?
        .into_iter()
        .filter(|r| {
            r.conditions.iter().any(|c| {
                matches!(c.field, RuleField::From | RuleField::To)
                    && address_matches(c.op, &addr, &c.value.trim().to_lowercase())
            })
        })
        .map(|r| r.id)
        .collect())
}

pub(crate) fn targets_protected_folder(conn: &Connection, actions: &[RuleAction]) -> Result<bool> {
    for action in actions {
        if let RuleAction::Move { folder_id } = action {
            let folder = folder_get(conn, *folder_id)?;
            if matches!(folder.role, FolderRole::Drafts | FolderRole::Sent) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

pub(crate) fn validate_rule_actions(
    conn: &Connection,
    account_id: Id,
    actions: &[RuleAction],
) -> Result<()> {
    if targets_protected_folder(conn, actions)? {
        return Err(Error::invalid(
            "Eine Regel darf normale Nachrichten nicht in Gesendet oder Entwürfe verschieben.",
        ));
    }
    for action in actions {
        if let RuleAction::Move { folder_id } = action {
            let folder = folder_get(conn, *folder_id)?;
            if account_id != folder.account_id {
                return Err(Error::invalid(
                    "Eine Regel, die verschiebt, muss für das Konto des Zielordners gelten.",
                ));
            }
        }
    }
    Ok(())
}

fn validate(conn: &Connection, input: &RuleInput) -> Result<()> {
    if input.name.trim().is_empty() {
        return Err(Error::invalid("Die Regel braucht einen Namen."));
    }
    if input.conditions.is_empty() {
        return Err(Error::invalid(
            "Die Regel braucht mindestens eine Bedingung.",
        ));
    }
    if input.actions.is_empty() {
        return Err(Error::invalid("Die Regel braucht mindestens eine Aktion."));
    }
    if let Some(a) = input.account_id {
        crate::accounts::account_get(conn, a)?;
    }
    if let Some(account_id) = input.account_id {
        validate_rule_actions(conn, account_id, &input.actions)?;
    } else if input
        .actions
        .iter()
        .any(|action| matches!(action, RuleAction::Move { .. }))
    {
        return Err(Error::invalid(
            "Eine Regel, die verschiebt, muss für das Konto des Zielordners gelten.",
        ));
    }
    Ok(())
}

fn write_rule(conn: &Connection, id: Option<Id>, input: &RuleInput, now: i64) -> Result<Id> {
    conn.execute(
        "INSERT INTO rules (id, name, enabled, account_id, match_mode, conditions, actions, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)
         ON CONFLICT (id) DO UPDATE SET name = excluded.name, enabled = excluded.enabled,
           account_id = excluded.account_id, match_mode = excluded.match_mode,
           conditions = excluded.conditions, actions = excluded.actions, updated_at = excluded.updated_at",
        params![
            id,
            input.name.trim(),
            input.enabled,
            input.account_id,
            input.match_mode,
            serde_json::to_string(&input.conditions)?,
            serde_json::to_string(&input.actions)?,
            now
        ],
    )?;
    Ok(id.unwrap_or_else(|| conn.last_insert_rowid()))
}

/// Writes a rule back as it was (undo). Skips it when its account is gone.
pub(crate) fn restore(conn: &Connection, rule: &Rule, now: i64) -> Result<()> {
    if let Some(a) = rule.account_id
        && conn
            .query_row("SELECT 1 FROM accounts WHERE id = ?1", [a], |_| Ok(()))
            .optional()?
            .is_none()
    {
        return Ok(());
    }
    let input = RuleInput {
        id: Some(rule.id),
        name: rule.name.clone(),
        enabled: rule.enabled,
        account_id: rule.account_id,
        match_mode: rule.match_mode,
        conditions: rule.conditions.clone(),
        actions: rule.actions.clone(),
    };
    validate(conn, &input)?;
    write_rule(conn, Some(rule.id), &input, now)?;
    Ok(())
}

pub(crate) fn delete_row(conn: &Connection, id: Id) -> Result<()> {
    conn.execute("DELETE FROM rules WHERE id = ?1", [id])?;
    Ok(())
}

/// Creates a rule with the same validation as `rule_save`, without logging it.
pub(crate) fn create(conn: &Connection, input: &RuleInput, now: i64) -> Result<Id> {
    validate(conn, input)?;
    write_rule(conn, None, input, now)
}

impl Store {
    pub fn rules_list(&self) -> Result<Vec<Rule>> {
        self.read(all_rules)
    }

    /// Enabled rules that apply to this account, in evaluation order.
    pub fn rules_for_account(&self, account_id: Id) -> Result<Vec<Rule>> {
        Ok(self
            .rules_list()?
            .into_iter()
            .filter(|r| r.enabled && r.account_id.is_none_or(|a| a == account_id))
            .collect())
    }

    /// Creates (`id: None`) or replaces a rule. With origin `mcp` the change is logged.
    pub fn rule_save(&self, input: &RuleInput, origin: Origin) -> Result<Rule> {
        let now = self.now();
        self.write(|tx| {
            validate(tx, input)?;
            let before = input.id.map(|id| rule_get(tx, id)).transpose()?;
            let id = write_rule(tx, input.id, input, now)?;
            let rule = rule_get(tx, id)?;
            if origin.is_logged() {
                let verb = if before.is_some() {
                    "geändert"
                } else {
                    "erstellt"
                };
                activity::record(
                    tx,
                    origin,
                    &format!("Regel «{}» {verb}", rule.name),
                    rule.account_id,
                    now,
                    &Change::RuleSaved {
                        rule_id: id,
                        before,
                    },
                )?;
            }
            Ok(rule)
        })
    }

    pub fn rule_delete(&self, id: Id, origin: Origin) -> Result<()> {
        let now = self.now();
        self.write(|tx| {
            let before = rule_get(tx, id)?;
            delete_row(tx, id)?;
            if origin.is_logged() {
                activity::record(
                    tx,
                    origin,
                    &format!("Regel «{}» gelöscht", before.name),
                    before.account_id,
                    now,
                    &Change::RuleDeleted { before },
                )?;
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::*;
    use crate::types::*;

    fn facts() -> MessageFacts {
        MessageFacts {
            message_id: 1,
            account_id: 1,
            from: Address::new(Some("Shop Beispiel"), "news@shop.example.com"),
            to: vec![Address::new(Some("Ich"), "acc@example.org")],
            subject: "Ihre Bestellung 123".into(),
            list_id: Some("Beispiel Shop <news.shop.example.com>".into()),
            has_attachment: true,
            category: Category::Receipt,
        }
    }

    fn cond(field: RuleField, op: RuleOp, value: &str) -> RuleCondition {
        RuleCondition {
            field,
            op,
            value: value.into(),
        }
    }

    fn rule(id: Id, match_mode: RuleMatch, conditions: Vec<RuleCondition>) -> Rule {
        Rule {
            id,
            name: format!("r{id}"),
            enabled: true,
            account_id: None,
            match_mode,
            conditions,
            actions: vec![RuleAction::Archive],
        }
    }

    #[test]
    fn conditions() {
        let f = facts();
        let yes = [
            cond(RuleField::From, RuleOp::EndsWith, "@SHOP.example.com"),
            cond(RuleField::From, RuleOp::Contains, "shop beispiel"),
            cond(RuleField::From, RuleOp::Equals, "news@shop.example.com"),
            cond(RuleField::To, RuleOp::Is, "acc@example.org"),
            cond(RuleField::Subject, RuleOp::Contains, "bestellung"),
            cond(RuleField::ListId, RuleOp::Equals, "<news.shop.example.com>"),
            cond(RuleField::HasAttachment, RuleOp::Is, "true"),
            cond(RuleField::Category, RuleOp::Is, "receipt"),
        ];
        for c in &yes {
            assert!(condition_matches(c, &f), "{c:?}");
        }
        let no = [
            cond(RuleField::From, RuleOp::Equals, "shop"),
            cond(RuleField::Subject, RuleOp::Contains, ""),
            cond(RuleField::HasAttachment, RuleOp::Is, "false"),
            cond(RuleField::Category, RuleOp::Is, "newsletter"),
            cond(RuleField::ListId, RuleOp::Contains, "other"),
        ];
        for c in &no {
            assert!(!condition_matches(c, &f), "{c:?}");
        }
    }

    #[test]
    fn all_any_enabled_account() {
        let f = facts();
        let hit = cond(RuleField::Subject, RuleOp::Contains, "bestellung");
        let miss = cond(RuleField::Subject, RuleOp::Contains, "rechnung");
        let mut disabled = rule(3, RuleMatch::All, vec![hit.clone()]);
        disabled.enabled = false;
        let mut other_account = rule(4, RuleMatch::All, vec![hit.clone()]);
        other_account.account_id = Some(2);
        let rules = vec![
            rule(1, RuleMatch::All, vec![hit.clone(), miss.clone()]),
            rule(2, RuleMatch::Any, vec![hit.clone(), miss.clone()]),
            disabled,
            other_account,
            rule(5, RuleMatch::All, vec![]),
            rule(6, RuleMatch::All, vec![hit]),
        ];
        let ids: Vec<Id> = evaluate(&rules, &f).iter().map(|h| h.rule_id).collect();
        assert_eq!(ids, vec![2, 6]);
    }

    #[test]
    fn crud_validation_and_undo() {
        let (store, acc) = store_with_account();
        let input = RuleInput {
            id: None,
            name: "Newsletter".into(),
            enabled: true,
            account_id: None,
            match_mode: RuleMatch::All,
            conditions: vec![cond(RuleField::From, RuleOp::EndsWith, "@shop.example.com")],
            actions: vec![RuleAction::Move {
                folder_id: acc.custom,
            }],
        };
        assert!(
            store.rule_save(&input, Actor::User).is_err(),
            "move needs an account"
        );
        let input = RuleInput {
            account_id: Some(acc.id),
            ..input
        };
        let saved = store.rule_save(&input, Actor::Mcp).unwrap();
        assert_eq!(store.rules_list().unwrap().len(), 1);
        assert_eq!(store.rules_for_account(acc.id).unwrap().len(), 1);

        let renamed = store
            .rule_save(
                &RuleInput {
                    id: Some(saved.id),
                    name: "Shop".into(),
                    ..input.clone()
                },
                Actor::Mcp,
            )
            .unwrap();
        assert_eq!(renamed.name, "Shop");
        let entries = store.activity_list(10).unwrap();
        assert_eq!(entries[0].summary, "Regel «Shop» geändert");
        store.activity_undo(entries[0].id, Actor::User).unwrap();
        assert_eq!(store.rules_list().unwrap()[0].name, "Newsletter");

        store.rule_delete(saved.id, Actor::Mcp).unwrap();
        assert!(store.rules_list().unwrap().is_empty());
        let del = store.activity_list(1).unwrap().remove(0);
        store.activity_undo(del.id, Actor::User).unwrap();
        assert_eq!(store.rules_list().unwrap()[0].id, saved.id);

        let created = store
            .activity_list(10)
            .unwrap()
            .into_iter()
            .find(|e| e.summary == "Regel «Newsletter» erstellt")
            .unwrap();
        store.activity_undo(created.id, Actor::User).unwrap();
        assert!(store.rules_list().unwrap().is_empty());

        store
            .messages_upsert(acc.inbox, &[msg(1, "Hallo", "news@shop.example.com", 1)])
            .unwrap();
        let again = store.rule_save(&input, Actor::User).unwrap();
        let contact = store
            .contact_by_email("news@shop.example.com")
            .unwrap()
            .unwrap();
        assert_eq!(
            store.contact_get(contact.id).unwrap().rule_ids,
            vec![again.id]
        );
    }

    #[test]
    fn rules_cannot_target_sent_or_drafts_even_when_already_stored() {
        let (store, acc) = store_with_account();
        let message = store
            .messages_upsert(
                acc.inbox,
                &[msg(91, "Ihre Bestellung 91", "news@shop.example.com", 91)],
            )
            .unwrap()
            .inserted[0]
            .id;
        let base = RuleInput {
            id: None,
            name: "Shop".into(),
            enabled: true,
            account_id: Some(acc.id),
            match_mode: RuleMatch::All,
            conditions: vec![cond(RuleField::Subject, RuleOp::Contains, "Bestellung")],
            actions: vec![RuleAction::Archive],
        };

        for folder_id in [acc.drafts, acc.sent] {
            let mut unsafe_rule = base.clone();
            unsafe_rule.actions = vec![RuleAction::Move { folder_id }];
            assert!(store.rule_save(&unsafe_rule, Origin::User).is_err());

            let saved = store.rule_save(&base, Origin::User).unwrap();
            let unsafe_actions = serde_json::to_string(&unsafe_rule.actions).unwrap();
            store
                .write(|tx| {
                    tx.execute(
                        "UPDATE rules SET actions = ?2 WHERE id = ?1",
                        rusqlite::params![saved.id, unsafe_actions],
                    )?;
                    Ok(())
                })
                .unwrap();
            let stored = store.rules_for_account(acc.id).unwrap();
            let mut facts = facts();
            facts.message_id = message;
            facts.account_id = acc.id;
            let hit = evaluate(&stored, &facts).remove(0);
            let before = store.message_get(message).unwrap();
            assert!(store.apply_rule(message, &hit).is_err());
            assert_eq!(
                store.message_get(message).unwrap().folder_id,
                before.folder_id
            );
            store.rule_delete(saved.id, Origin::User).unwrap();
        }
    }
}
