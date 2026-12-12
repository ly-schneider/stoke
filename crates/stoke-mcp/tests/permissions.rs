//! The permission matrix: each switch off, each account level, the hidden account through
//! every kind of id, and undo.

mod common;

use std::sync::Arc;

use common::{Fixture, ids};
use serde_json::{Value, json};
use stoke_core::{McpAccess, McpSettingsPatch, Origin, RuleAction, RuleHit, ThreadAction};
use stoke_mcp::access::Permission;
use stoke_mcp::tools::TOOLS;
use stoke_mcp::{Service, ToolError};

fn denied(e: &ToolError) -> &str {
    match e {
        ToolError::Denied(msg) => msg,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[track_caller]
fn assert_not_found(e: ToolError, what: &str, id: i64) {
    assert_eq!(e.to_string(), format!("No {what} with id {id}."), "{e:?}");
}

#[test]
fn each_switch_off_refuses_exactly_its_tools() {
    for p in Permission::ALL {
        let fx = Fixture::new();
        fx.set(fx.all_but(p));
        for spec in TOOLS {
            let args = fx.sample_args(spec.name);
            let result = fx.call(spec.name, args);
            if spec.permission == Some(p) {
                let e = result.expect_err(spec.name);
                let msg = denied(&e);
                assert!(
                    msg.contains(&format!("«{}»", p.label_de())),
                    "{}: {msg}",
                    spec.name
                );
                assert!(msg.contains("Einstellungen > KI & Claude"), "{msg}");
            } else if spec.permission.is_some() {
                assert!(
                    result.is_ok(),
                    "{} refused with {p:?} off: {result:?}",
                    spec.name
                );
            }
        }
    }
}

#[test]
fn each_switch_alone_is_enough_for_its_tools() {
    for p in Permission::ALL {
        let fx = Fixture::new();
        fx.set(fx.only(p));
        for spec in TOOLS.iter().filter(|s| s.permission == Some(p)) {
            let args = fx.sample_args(spec.name);
            if let Err(e) = fx.call(spec.name, args) {
                panic!("{} failed with only {p:?} on: {e}", spec.name);
            }
        }
    }
}

#[test]
fn all_switches_off_refuses_everything() {
    let fx = Fixture::new();
    fx.set(McpSettingsPatch {
        allow_read: Some(false),
        allow_drafts: Some(false),
        allow_organize: Some(false),
        allow_contacts: Some(false),
        allow_rules: Some(false),
    });
    for spec in TOOLS {
        let e = fx
            .call(spec.name, fx.sample_args(spec.name))
            .expect_err(spec.name);
        denied(&e);
    }
}

#[test]
fn switches_and_levels_are_read_on_every_call() {
    let fx = Fixture::new();
    fx.ok("list_accounts", json!({}));
    fx.set(McpSettingsPatch {
        allow_read: Some(false),
        ..McpSettingsPatch::default()
    });
    denied(&fx.err("list_accounts", json!({})));
    fx.set(McpSettingsPatch {
        allow_read: Some(true),
        ..McpSettingsPatch::default()
    });
    fx.ok("list_accounts", json!({}));

    let t = fx.newsletter(20);
    fx.store
        .account_set_mcp_access(fx.atelier.id, McpAccess::Read)
        .unwrap();
    denied(&fx.err("archive_threads", json!({ "threadIds": [t] })));
    fx.store
        .account_set_mcp_access(fx.atelier.id, McpAccess::None)
        .unwrap();
    assert_not_found(
        fx.err("archive_threads", json!({ "threadIds": [t] })),
        "thread",
        t,
    );
    fx.store
        .account_set_mcp_access(fx.atelier.id, McpAccess::Triage)
        .unwrap();
    fx.ok("archive_threads", json!({ "threadIds": [t] }));
}

#[test]
fn read_account_can_be_read_but_not_changed() {
    let fx = Fixture::new();
    let v = fx.ok("get_thread", json!({ "threadId": fx.velo_thread }));
    assert_eq!(v["subject"], "Velotour am Samstag");
    fx.ok("get_draft", json!({ "draftId": fx.privat_draft }));

    let refusals = [
        fx.err("archive_threads", json!({ "threadIds": [fx.velo_thread] })),
        fx.err(
            "mark_threads",
            json!({ "threadIds": [fx.velo_thread], "read": true }),
        ),
        fx.err(
            "snooze_threads",
            json!({ "threadIds": [fx.velo_thread], "until": "2099-01-01T08:00:00Z" }),
        ),
        fx.err(
            "move_threads",
            json!({ "threadIds": [fx.velo_thread], "folderId": fx.privat.archive }),
        ),
        fx.err(
            "create_draft",
            json!({ "mode": "reply", "sourceMessageId": fx.velo_message }),
        ),
        fx.err(
            "create_draft",
            json!({ "accountId": fx.privat.id, "subject": "Hallo" }),
        ),
        fx.err(
            "update_draft",
            json!({ "draftId": fx.privat_draft, "subject": "Neu" }),
        ),
        fx.err("delete_draft", json!({ "draftId": fx.privat_draft })),
        fx.err(
            "save_rule",
            json!({
                "name": "Velo",
                "accountId": fx.privat.id,
                "conditions": [{ "field": "subject", "op": "contains", "value": "Velo" }],
                "actions": [{ "kind": "star" }],
            }),
        ),
    ];
    for e in &refusals {
        let msg = denied(e);
        assert!(msg.contains("«Privat»"), "{msg}");
        assert!(
            msg.contains("«Lesen»") && msg.contains("«Sortieren»"),
            "{msg}"
        );
        assert!(msg.contains("Einstellungen > Konten"), "{msg}");
        assert!(!msg.contains("Velotour"), "no mail text in errors: {msg}");
    }

    // All or nothing: the Atelier thread in the same call stays where it was.
    let t = fx.newsletter(21);
    denied(&fx.err(
        "archive_threads",
        json!({ "threadIds": [t, fx.velo_thread] }),
    ));
    let roles: Vec<_> = fx
        .store
        .thread_get(t)
        .unwrap()
        .iter()
        .map(|m| m.folder_role)
        .collect();
    assert_eq!(roles, vec![stoke_core::FolderRole::Inbox]);

    // A rule for every account would reach the read-only and the hidden account.
    let global = fx.err(
        "save_rule",
        json!({
            "name": "Alles",
            "conditions": [{ "field": "subject", "op": "contains", "value": "x" }],
            "actions": [{ "kind": "markRead" }],
        }),
    );
    let msg = denied(&global);
    assert!(
        msg.contains("every account") && msg.contains("accountId"),
        "{msg}"
    );
    assert!(
        !msg.contains("Verein"),
        "the hidden account is not named: {msg}"
    );
    assert!(
        fx.store
            .rules_list()
            .unwrap()
            .iter()
            .all(|r| r.account_id.is_some())
    );
}

#[test]
fn triage_everywhere_allows_a_global_rule() {
    let fx = Fixture::new();
    fx.store
        .account_set_mcp_access(fx.privat.id, McpAccess::Triage)
        .unwrap();
    fx.store
        .account_set_mcp_access(fx.verein.id, McpAccess::Triage)
        .unwrap();
    let rule = fx.ok(
        "save_rule",
        json!({
            "name": "Alles lesen",
            "conditions": [{ "field": "subject", "op": "contains", "value": "Info" }],
            "actions": [{ "kind": "markRead" }],
        }),
    );
    assert!(rule["accountId"].is_null());
}

#[test]
fn hidden_account_is_unreachable_by_any_id() {
    let fx = Fixture::new();
    let missing = 999_999;
    assert_not_found(
        fx.err("get_thread", json!({ "threadId": fx.secret_thread })),
        "thread",
        fx.secret_thread,
    );
    assert_not_found(
        fx.err("get_thread", json!({ "threadId": missing })),
        "thread",
        missing,
    );
    for tool in ["archive_threads", "trash_threads", "mark_spam"] {
        assert_not_found(
            fx.err(tool, json!({ "threadIds": [fx.secret_thread] })),
            "thread",
            fx.secret_thread,
        );
    }
    assert_not_found(
        fx.err(
            "mark_threads",
            json!({ "threadIds": [fx.secret_thread], "read": true }),
        ),
        "thread",
        fx.secret_thread,
    );
    assert_not_found(
        fx.err(
            "create_draft",
            json!({ "mode": "reply", "sourceMessageId": fx.secret_message }),
        ),
        "message",
        fx.secret_message,
    );
    assert_not_found(
        fx.err("create_draft", json!({ "accountId": fx.verein.id })),
        "account",
        fx.verein.id,
    );
    for tool in ["get_draft", "delete_draft"] {
        assert_not_found(
            fx.err(tool, json!({ "draftId": fx.secret_draft })),
            "draft",
            fx.secret_draft,
        );
    }
    assert_not_found(
        fx.err(
            "update_draft",
            json!({ "draftId": fx.secret_draft, "subject": "x" }),
        ),
        "draft",
        fx.secret_draft,
    );
    assert_not_found(
        fx.err("list_threads", json!({ "accountId": fx.verein.id })),
        "account",
        fx.verein.id,
    );
    assert_not_found(
        fx.err("list_threads", json!({ "folderId": fx.verein.inbox })),
        "folder",
        fx.verein.inbox,
    );
    assert_not_found(
        fx.err("list_folders", json!({ "accountId": fx.verein.id })),
        "account",
        fx.verein.id,
    );
    assert_not_found(
        fx.err("list_drafts", json!({ "accountId": fx.verein.id })),
        "account",
        fx.verein.id,
    );
    assert_not_found(
        fx.err("search", json!({ "query": "x", "accountId": fx.verein.id })),
        "account",
        fx.verein.id,
    );
    assert_not_found(
        fx.err(
            "move_threads",
            json!({ "threadIds": [fx.newsletter(22)], "folderId": fx.verein.archive }),
        ),
        "folder",
        fx.verein.archive,
    );
    assert_not_found(
        fx.err("delete_rule", json!({ "ruleId": fx.secret_rule })),
        "rule",
        fx.secret_rule,
    );
    assert_not_found(
        fx.err(
            "save_rule",
            json!({
                "ruleId": fx.secret_rule,
                "name": "x",
                "accountId": fx.atelier.id,
                "conditions": [{ "field": "from", "op": "contains", "value": "x" }],
                "actions": [{ "kind": "star" }],
            }),
        ),
        "rule",
        fx.secret_rule,
    );
    // A hidden contact answers exactly like an unknown one.
    assert_eq!(
        fx.err(
            "get_contact",
            json!({ "email": "vorstand@verein.example.com" })
        )
        .to_string(),
        fx.err("get_contact", json!({ "email": "niemand@example.org" }))
            .to_string()
    );
    let hidden_contact = fx
        .store
        .contact_by_email("vorstand@verein.example.com")
        .unwrap()
        .unwrap()
        .id;
    assert_not_found(
        fx.err("get_contact", json!({ "contactId": hidden_contact })),
        "contact",
        hidden_contact,
    );
    denied(&fx.err(
        "block_sender",
        json!({ "email": "vorstand@verein.example.com" }),
    ));
    assert!(
        !fx.store
            .contact_get(hidden_contact)
            .unwrap()
            .contact
            .blocked
    );

    // Searches and lists never show it.
    for q in ["Zauberwort", "Vorstandssitzung", "Kerzenlicht", "vorstand"] {
        let v = fx.ok("search", json!({ "query": q }));
        assert!(v["threads"].as_array().unwrap().is_empty(), "{q}: {v}");
    }

    // The star Claude gave it before the account was hidden: not listed, not undoable.
    let entry = fx
        .store
        .activity_list(50)
        .unwrap()
        .into_iter()
        .find(|e| e.account_id == Some(fx.verein.id))
        .unwrap();
    let log = fx.ok("list_activity", json!({ "limit": 100 }));
    assert!(!ids(&log, "entries", "activityId").contains(&entry.id));
    assert_not_found(
        fx.err("undo_activity", json!({ "activityId": entry.id })),
        "activity entry",
        entry.id,
    );
    assert!(
        fx.store.thread_summary(fx.secret_thread).unwrap().starred,
        "undo did not run"
    );

    // Nothing anywhere mentions it.
    let mut everything = Vec::<Value>::new();
    for spec in TOOLS
        .iter()
        .filter(|s| s.effect == stoke_mcp::tools::Effect::ReadOnly)
    {
        everything.push(fx.ok(spec.name, fx.sample_args(spec.name)));
    }
    everything.push(fx.ok("list_threads", json!({ "limit": 100 })));
    everything.push(fx.ok("list_threads", json!({ "mailbox": "starred" })));
    everything.push(fx.ok("list_drafts", json!({ "limit": 100 })));
    everything.push(fx.ok("list_contacts", json!({ "limit": 100 })));
    everything.push(fx.ok("list_activity", json!({ "limit": 100 })));
    let text = serde_json::to_string(&everything).unwrap();
    for needle in ["Verein", "verein", "Vorstand", "Zauberwort"] {
        assert!(!text.contains(needle), "«{needle}» leaked");
    }
}

#[test]
fn undo_needs_the_switch_of_the_change_it_reverts() {
    let fx = Fixture::new();
    let draft = fx.ok(
        "create_draft",
        json!({ "accountId": fx.atelier.id, "subject": "Notiz" }),
    );
    let draft_entry = draft["activityId"].as_i64().unwrap();
    let archived = fx.ok(
        "archive_threads",
        json!({ "threadIds": [fx.newsletter(23)] }),
    );
    let mail_entry = archived["activityIds"][0].as_i64().unwrap();

    fx.set(fx.all_but(Permission::Drafts));
    let msg = fx
        .err("undo_activity", json!({ "activityId": draft_entry }))
        .to_string();
    assert!(msg.contains("«Entwürfe schreiben»"), "{msg}");
    fx.set(fx.all_but(Permission::Organize));
    let msg = fx
        .err("undo_activity", json!({ "activityId": mail_entry }))
        .to_string();
    assert!(
        msg.contains("«Verschieben, archivieren, markieren»"),
        "{msg}"
    );

    // Another server on its own connection reads the kind from the database: the drafts
    // switch alone is enough to undo a draft entry it did not write.
    let other = Service::new(Arc::new(
        stoke_core::Store::open_existing(&fx.path).unwrap(),
    ));
    fx.set(fx.only(Permission::Drafts));
    other
        .call("undo_activity", json!({ "activityId": draft_entry }))
        .unwrap();
    fx.set(common::all_on());

    // The record of an undo is not undoable itself.
    let log = fx.ok("list_activity", json!({ "limit": 1 }));
    let undo_record = log["entries"][0]["activityId"].as_i64().unwrap();
    let msg = fx
        .err("undo_activity", json!({ "activityId": undo_record }))
        .to_string();
    assert!(msg.contains("records an undo"), "{msg}");

    // An account set to read since: the change can no longer be undone by Claude.
    fx.store
        .account_set_mcp_access(fx.atelier.id, McpAccess::Read)
        .unwrap();
    let msg = fx
        .err("undo_activity", json!({ "activityId": mail_entry }))
        .to_string();
    assert!(msg.contains("«Lesen»"), "{msg}");
}

#[test]
fn rule_entries_are_undone_as_mail_changes() {
    let fx = Fixture::new();
    let t = fx.newsletter(24);
    let message = fx.store.thread_get(t).unwrap()[0].id;
    let outcome = fx
        .store
        .apply_rule(
            message,
            &RuleHit {
                rule_id: 1,
                rule_name: "Wochenpost".into(),
                actions: vec![RuleAction::Archive],
            },
        )
        .unwrap();
    let entry = outcome.activity_id.unwrap();
    let log = fx.ok("list_activity", json!({}));
    assert_eq!(log["entries"][0]["by"], "rule");

    fx.set(fx.all_but(Permission::Organize));
    denied(&fx.err("undo_activity", json!({ "activityId": entry })));
    fx.set(fx.only(Permission::Organize));
    fx.ok("undo_activity", json!({ "activityId": entry }));
    let roles: Vec<_> = fx
        .store
        .thread_get(t)
        .unwrap()
        .iter()
        .map(|m| m.folder_role)
        .collect();
    assert_eq!(roles, vec![stoke_core::FolderRole::Inbox]);
}

#[test]
fn contacts_need_their_own_switch_and_hide_threads_without_read() {
    let fx = Fixture::new();
    fx.set(fx.only(Permission::Contacts));
    let anna = fx.ok("get_contact", json!({ "email": "anna.muster@example.org" }));
    assert!(
        anna.get("recentThreads").is_none(),
        "no mail without «Lesen und suchen»"
    );
    fx.set(common::all_on());
    let anna = fx.ok("get_contact", json!({ "email": "anna.muster@example.org" }));
    assert!(anna["recentThreads"].is_array());
}

#[test]
fn the_owners_actions_cannot_be_undone_through_mcp() {
    let fx = Fixture::new();
    let outcome = fx
        .store
        .apply_thread_action(&[fx.newsletter(25)], &ThreadAction::Archive, Origin::User)
        .unwrap();
    let own = outcome.undo_id.unwrap();
    assert_not_found(
        fx.err("undo_activity", json!({ "activityId": own })),
        "activity entry",
        own,
    );
}
