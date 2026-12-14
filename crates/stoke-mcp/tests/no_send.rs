//! Proofs that mail cannot be sent through `stoke mcp`.

mod common;

use std::path::Path;
use std::process::Command;

use common::Fixture;
use stoke_core::{OpKind, OpPayload};
use stoke_mcp::tools::TOOLS;

/// Changing this list is a review point: a new tool must not offer sending.
const EXPECTED_TOOLS: &[&str] = &[
    "list_accounts",
    "list_folders",
    "list_threads",
    "search",
    "get_thread",
    "list_drafts",
    "get_draft",
    "list_contacts",
    "get_contact",
    "create_draft",
    "update_draft",
    "delete_draft",
    "archive_threads",
    "trash_threads",
    "move_threads",
    "mark_threads",
    "mark_spam",
    "snooze_threads",
    "list_rules",
    "save_rule",
    "delete_rule",
    "block_sender",
    "list_activity",
    "undo_activity",
];

/// Words that would offer to get mail out of the house.
const SENDING_WORDS: &[&str] = &[
    "send",
    "sends",
    "sending",
    "resend",
    "smtp",
    "deliver",
    "delivers",
    "delivery",
    "dispatch",
    "outbox",
    "submit",
    "transmit",
    "schedule",
    "scheduled",
    "mailto",
];

fn words(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_ascii_lowercase)
}

#[test]
fn tool_list_is_exactly_the_reviewed_one() {
    let names: Vec<&str> = TOOLS.iter().map(|t| t.name).collect();
    assert_eq!(names, EXPECTED_TOOLS);
    let defs = stoke_mcp::tools::definitions();
    assert_eq!(defs.len(), EXPECTED_TOOLS.len());
}

#[test]
fn no_tool_offers_sending() {
    for def in stoke_mcp::tools::definitions() {
        let schema = serde_json::to_string(&def.input_schema).unwrap();
        let texts = [
            def.name.to_string(),
            def.title.clone().unwrap_or_default(),
            def.description.clone().unwrap_or_default().to_string(),
            schema,
        ];
        for text in &texts {
            for w in words(text) {
                assert!(
                    !SENDING_WORDS.contains(&w.as_str()),
                    "tool {} mentions «{w}»: {text}",
                    def.name
                );
            }
        }
        // Rule 4: nothing takes a filesystem path.
        let props = def
            .input_schema
            .get("properties")
            .cloned()
            .unwrap_or_default();
        for key in props
            .as_object()
            .map(|o| o.keys().cloned().collect::<Vec<_>>())
            .unwrap_or_default()
        {
            let k = key.to_ascii_lowercase();
            assert!(
                ![
                    "path",
                    "file",
                    "files",
                    "attachment",
                    "attachments",
                    "filename"
                ]
                .contains(&k.as_str()),
                "tool {} takes «{key}»",
                def.name
            );
        }
    }
}

#[test]
fn calling_every_tool_queues_no_send_op() {
    let fx = Fixture::new();
    for account in [fx.atelier, fx.privat, fx.verein] {
        fx.store
            .account_set_mcp_access(account.id, stoke_core::McpAccess::Triage)
            .unwrap();
    }
    for spec in TOOLS {
        let args = fx.sample_args(spec.name);
        fx.ok(spec.name, args);
    }
    let ops = fx.store.ops_list(None, None, u32::MAX).unwrap();
    assert!(!ops.is_empty(), "the changes queued IMAP ops");
    let mut kinds: Vec<&str> = ops.iter().map(|op| op.kind().as_str()).collect();
    kinds.sort_unstable();
    eprintln!(
        "{} ops queued after calling every tool: {kinds:?}",
        ops.len()
    );
    for op in &ops {
        assert_ne!(op.kind(), OpKind::Send, "op {op:?}");
        assert!(!matches!(op.payload, OpPayload::Send { .. }));
    }
    let drafts = fx.store.drafts_list(None).unwrap();
    assert!(
        drafts.iter().all(|d| d.send_at.is_none()),
        "no draft was queued"
    );
}

fn cargo_tree(args: &[&str]) -> String {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let out = Command::new(env!("CARGO"))
        .args(["tree", "-p", "stoke-mcp"])
        .args(args)
        .current_dir(&root)
        .output()
        .expect("run cargo tree");
    assert!(
        out.status.success(),
        "cargo tree failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn stoke_core_is_built_without_the_send_feature() {
    let tree = cargo_tree(&["-e", "features", "-i", "stoke-core"]);
    assert!(tree.contains("stoke-core"), "{tree}");
    assert!(
        !tree.contains("feature \"send\""),
        "stoke-core is built with `send` for stoke-mcp:\n{tree}"
    );
}

#[test]
fn no_sync_or_mail_or_http_client_crate_in_the_tree() {
    // All edge kinds, dev-dependencies included.
    let tree = cargo_tree(&["--prefix", "none"]);
    let crates: Vec<&str> = tree
        .lines()
        .filter_map(|l| l.split_whitespace().next())
        .collect();
    assert!(crates.contains(&"stoke-core"), "{tree}");
    for banned in [
        "stoke-sync",
        "lettre",
        "async-imap",
        "imap",
        "reqwest",
        "hyper",
        "hyper-util",
        "ureq",
        "isahc",
        "curl",
        "native-tls",
        "rustls",
        "openssl",
        "mail-send",
        "async-smtp",
    ] {
        assert!(
            !crates.contains(&banned),
            "stoke-mcp depends on {banned}:\n{tree}"
        );
    }
}
