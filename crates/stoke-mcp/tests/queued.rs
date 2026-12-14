//! A draft the owner queued in the app is frozen for Claude, and the guarantee lives in the
//! store, not only in the MCP gate.

mod common;

use common::Fixture;
use serde_json::json;
use stoke_core::{Id, Origin};

/// Queues a send the way the app does (`ops_enqueue_send`, which this crate cannot call: it
/// builds stoke-core without the `send` feature).
fn queue_like_the_app(fx: &Fixture, account: Id, draft: Id) {
    let conn = rusqlite::Connection::open(&fx.path).unwrap();
    conn.execute(
        "INSERT INTO ops (account_id, kind, payload, origin, not_before, created_at, updated_at)
         VALUES (?1, 'send', ?2, 'user', 4102444800000, 1, 1)",
        rusqlite::params![account, format!(r#"{{"kind":"send","draftId":{draft}}}"#)],
    )
    .unwrap();
    conn.execute(
        "UPDATE drafts SET send_at = 4102444800000 WHERE id = ?1",
        [draft],
    )
    .unwrap();
}

#[test]
fn a_queued_draft_cannot_be_changed_deleted_or_undone_by_claude() {
    let fx = Fixture::new();
    let created = fx.ok(
        "create_draft",
        json!({ "accountId": fx.atelier.id, "to": ["anna@example.org"], "subject": "Offerte", "body": "Erste Fassung" }),
    );
    let id = created["draftId"].as_i64().unwrap();
    let edited = fx.ok(
        "update_draft",
        json!({ "draftId": id, "body": "Zweite Fassung" }),
    );
    let entries = [
        created["activityId"].as_i64().unwrap(),
        edited["activityId"].as_i64().unwrap(),
    ];
    queue_like_the_app(&fx, fx.atelier.id, id);
    let queued = fx.store.draft_record(id).unwrap();

    // Through the tools, the gate answers first with its friendly message.
    for (tool, args) in [
        (
            "update_draft",
            json!({ "draftId": id, "body": "Dritte Fassung" }),
        ),
        ("delete_draft", json!({ "draftId": id })),
        ("undo_activity", json!({ "activityId": entries[0] })),
        ("undo_activity", json!({ "activityId": entries[1] })),
    ] {
        let err = fx.err(tool, args);
        assert!(!err.to_string().is_empty(), "{tool}");
    }

    // Past the gate, the store refuses on its own.
    let input = stoke_core::DraftInput {
        id,
        account_id: queued.draft.account_id,
        to: queued.draft.to.clone(),
        cc: vec![],
        bcc: vec![],
        subject: "Anders".into(),
        body_html: "<p>Anders</p>".into(),
    };
    assert!(fx.store.draft_save(&input, Origin::Mcp).is_err());
    assert!(fx.store.draft_delete(id, Origin::Mcp).is_err());
    for e in entries {
        let err = fx.store.activity_undo(e, Origin::Mcp).unwrap_err();
        assert!(err.to_string().contains("wird gesendet"), "{err}");
    }

    let after = fx.store.draft_record(id).unwrap();
    assert_eq!(after.draft.body_html, queued.draft.body_html);
    assert_eq!(after.draft.subject, queued.draft.subject);
    assert_eq!(after.draft.to, queued.draft.to);
    assert_eq!(after.attachments, queued.attachments);
    assert_eq!(after.message_id_header, queued.message_id_header);
    for e in entries {
        assert!(!fx.store.activity_get(e).unwrap().undone);
    }
}

#[test]
fn taking_back_a_send_is_not_offered_to_claude() {
    for def in stoke_mcp::tools::definitions() {
        let text = format!(
            "{} {} {}",
            def.name,
            def.description.clone().unwrap_or_default(),
            serde_json::to_string(&def.input_schema).unwrap()
        )
        .to_ascii_lowercase();
        for word in ["cancel", "unqueue", "take back", "zurücknehmen"] {
            assert!(!text.contains(word), "{} mentions {word}", def.name);
        }
    }
    // `Store::draft_cancel_send` exists only with stoke-core's `send` feature, which this
    // crate never enables (see no_send.rs), so it cannot even be called from here.
}
