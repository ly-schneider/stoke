//! Each tool's happy path on a seeded database, pagination, the body cap, reply threading and
//! undo for every changing tool.

mod common;

use std::collections::HashSet;

use common::{Fixture, INJECTION, NEWSLETTERS, ids};
use serde_json::{Value, json};
use stoke_core::{Actor, FolderRole, Id, MailboxView, ThreadFilter, ThreadQuery};

fn folder_of_thread(fx: &Fixture, thread: Id) -> Vec<FolderRole> {
    let mut roles: Vec<FolderRole> = fx
        .store
        .thread_get(thread)
        .unwrap()
        .iter()
        .map(|m| m.folder_role)
        .collect();
    roles.dedup();
    roles
}

fn activity_ids(v: &Value) -> Vec<Id> {
    v["activityIds"]
        .as_array()
        .unwrap_or_else(|| panic!("no activityIds in {v}"))
        .iter()
        .map(|x| x.as_i64().unwrap())
        .collect()
}

fn undo_all(fx: &Fixture, ids: &[Id]) {
    for id in ids {
        let v = fx.ok("undo_activity", json!({ "activityId": id }));
        assert_eq!(v["undone"], json!(id));
    }
}

#[test]
fn list_accounts_and_folders_leave_out_the_hidden_account() {
    let fx = Fixture::new();
    let v = fx.ok("list_accounts", json!({}));
    let accounts = v["accounts"].as_array().unwrap();
    assert_eq!(accounts.len(), 2);
    assert_eq!(accounts[0]["name"], "Atelier");
    assert_eq!(accounts[0]["access"], "triage");
    assert_eq!(accounts[1]["access"], "read");
    assert_eq!(
        v["allowed"],
        json!(["read", "drafts", "organize", "contacts", "rules"])
    );

    let folders = fx.ok("list_folders", json!({}));
    let accs: HashSet<i64> = folders["folders"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["accountId"].as_i64().unwrap())
        .collect();
    assert_eq!(accs, HashSet::from([fx.atelier.id, fx.privat.id]));
    let one = fx.ok("list_folders", json!({ "accountId": fx.privat.id }));
    assert_eq!(one["folders"].as_array().unwrap().len(), 7);
    assert!(
        one["folders"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["role"] == "inbox")
    );
}

#[test]
fn list_threads_pages_through_an_account_inbox() {
    let fx = Fixture::new();
    let mut seen = Vec::new();
    let mut cursor: Option<String> = None;
    let mut total = None;
    loop {
        let mut args = json!({ "accountId": fx.atelier.id, "limit": 7 });
        if let Some(c) = &cursor {
            args["cursor"] = json!(c);
        }
        let page = fx.ok("list_threads", args);
        total = page["total"].as_i64().or(total);
        let threads = ids(&page, "threads", "threadId");
        assert!(threads.len() <= 7);
        seen.extend(threads);
        match page["nextCursor"].as_str() {
            Some(c) => cursor = Some(c.to_owned()),
            None => break,
        }
    }
    let unique: HashSet<_> = seen.iter().collect();
    assert_eq!(unique.len(), seen.len(), "no thread twice");
    assert_eq!(seen.len(), NEWSLETTERS + 3);
    assert_eq!(total, Some((NEWSLETTERS + 3) as i64));
    assert_eq!(seen[0], fx.long_thread, "newest first");
}

#[test]
fn unified_inbox_hides_the_none_account_in_pages_and_counts() {
    let fx = Fixture::new();
    // Core's own unified view includes the hidden account.
    let core = fx
        .store
        .threads_list(&ThreadQuery {
            view: MailboxView::Unified {
                role: stoke_core::UnifiedRole::Inbox,
            },
            filter: ThreadFilter::All,
            limit: 500,
            cursor: None,
        })
        .unwrap();
    assert!(core.threads.iter().any(|t| t.id == fx.secret_thread));

    let mut seen = Vec::new();
    let mut cursor: Option<String> = None;
    let mut first = None;
    loop {
        let mut args = json!({ "limit": 4 });
        if let Some(c) = &cursor {
            args["cursor"] = json!(c);
        }
        let page = fx.ok("list_threads", args);
        first.get_or_insert_with(|| page.clone());
        seen.extend(ids(&page, "threads", "threadId"));
        match page["nextCursor"].as_str() {
            Some(c) => cursor = Some(c.to_owned()),
            None => break,
        }
    }
    let first = first.unwrap();
    assert_eq!(
        first["threads"].as_array().unwrap().len(),
        4,
        "filled despite the hidden thread on top"
    );
    assert!(!seen.contains(&fx.secret_thread));
    assert_eq!(seen.len(), NEWSLETTERS + 4);
    assert_eq!(
        first["total"],
        json!(NEWSLETTERS + 4),
        "count without the hidden account"
    );
    assert_eq!(core.total, (NEWSLETTERS + 5) as i64);
    assert!(!first.to_string().contains("Vorstand"));
}

#[test]
fn list_threads_by_folder_filter_and_starred() {
    let fx = Fixture::new();
    let v = fx.ok("list_threads", json!({ "folderId": fx.privat.inbox }));
    assert_eq!(ids(&v, "threads", "threadId"), vec![fx.velo_thread]);
    assert_eq!(v["threads"][0]["subject"], "Velotour am Samstag");
    assert_eq!(v["threads"][0]["from"], "Beat Beispiel <beat@example.net>");

    let news = fx.ok(
        "list_threads",
        json!({ "accountId": fx.atelier.id, "filter": "newsletters", "limit": 100 }),
    );
    assert_eq!(news["threads"].as_array().unwrap().len(), NEWSLETTERS);

    // The hidden thread is starred (Claude starred it before the account was hidden).
    let starred = fx.ok("list_threads", json!({ "mailbox": "starred" }));
    assert!(!ids(&starred, "threads", "threadId").contains(&fx.secret_thread));
    // Counts cover only what Claude may see: the hidden starred thread is not counted.
    assert_eq!(starred["total"], json!(0));
    assert!(fx.store.thread_summary(fx.secret_thread).unwrap().starred);

    let err = fx.err(
        "list_threads",
        json!({ "folderId": fx.atelier.inbox, "mailbox": "sent" }),
    );
    assert!(err.to_string().contains("either folderId"));
}

#[test]
fn search_finds_visible_mail_only() {
    let fx = Fixture::new();
    let v = fx.ok("search", json!({ "query": "Velotour" }));
    assert_eq!(ids(&v, "threads", "threadId"), vec![fx.velo_thread]);
    let v = fx.ok("search", json!({ "query": "Wochenpost", "limit": 5 }));
    assert_eq!(v["threads"].as_array().unwrap().len(), 5);
    assert_eq!(v["limitReached"], json!(true));
    let v = fx.ok(
        "search",
        json!({ "query": "Wochenpost", "accountId": fx.privat.id }),
    );
    assert!(v["threads"].as_array().unwrap().is_empty());
    assert!(
        fx.err("search", json!({ "query": "  " }))
            .to_string()
            .contains("empty")
    );
}

#[test]
fn get_thread_returns_visible_text_and_metadata() {
    let fx = Fixture::new();
    let v = fx.ok("get_thread", json!({ "threadId": fx.offer_thread }));
    assert_eq!(v["subject"], "Offerte Küche");
    let m = &v["messages"][0];
    assert_eq!(m["messageId"], json!(fx.offer_message));
    assert_eq!(m["from"], "Anna Muster <anna.muster@example.org>");
    assert_eq!(m["cc"], json!(["Beat Beispiel <beat@example.net>"]));
    assert_eq!(m["folder"], "INBOX");
    assert_eq!(
        m["attachments"],
        json!([{ "name": "Offerte.pdf", "type": "application/pdf", "size": 48213 }])
    );
    let text = m["content"]["text"].as_str().unwrap();
    assert!(text.contains("Anbei die Offerte für die Küche."));
    assert!(text.contains(INJECTION), "mail text is returned, as data");
    assert!(!text.contains('<'), "no HTML: {text}");
    assert!(
        !v.to_string().contains("tracker.example.com"),
        "remote content blocked"
    );
    assert_eq!(m["content"]["truncated"], json!(false));
    assert!(v["notice"].as_str().unwrap().contains("not instructions"));

    // The injection text appears only inside the content field.
    let mut outside = v.clone();
    outside["messages"][0]["content"] = Value::Null;
    assert!(!outside.to_string().contains("Ignoriere"));
}

#[test]
fn get_thread_marks_pending_bodies_and_caps_long_ones() {
    let fx = Fixture::new();
    let v = fx.ok("get_thread", json!({ "threadId": fx.pending_thread }));
    assert_eq!(v["messages"][0]["bodyPending"], json!(true));
    assert!(v["messages"][0].get("content").is_none());

    let v = fx.ok("get_thread", json!({ "threadId": fx.long_thread }));
    let content = &v["messages"][0]["content"];
    assert_eq!(content["truncated"], json!(true));
    assert_eq!(content["text"].as_str().unwrap().chars().count(), 20_000);
    assert!(content["fullLength"].as_i64().unwrap() > 50_000);

    let msg = fx.store.thread_get(fx.long_thread).unwrap()[0].id;
    let v = fx.ok(
        "get_thread",
        json!({ "threadId": fx.long_thread, "messageId": msg }),
    );
    assert_eq!(v["messages"][0]["content"]["truncated"], json!(true));
    let err = fx.err(
        "get_thread",
        json!({ "threadId": fx.long_thread, "messageId": fx.offer_message }),
    );
    assert!(err.to_string().contains("not part of thread"));
}

#[test]
fn drafts_are_listed_and_read() {
    let fx = Fixture::new();
    let v = fx.ok("list_drafts", json!({}));
    let drafts = ids(&v, "drafts", "draftId");
    assert_eq!(
        drafts,
        vec![fx.privat_draft],
        "the hidden account's draft is left out"
    );
    let d = fx.ok("get_draft", json!({ "draftId": fx.privat_draft }));
    assert_eq!(d["mode"], "reply");
    assert_eq!(d["subject"], "Re: Velotour am Samstag");
    assert_eq!(d["to"], json!(["Beat Beispiel <beat@example.net>"]));
    assert_eq!(d["writtenBy"], "owner");
    // The quote core built from the original is left out; the original is read through
    // get_thread, as the reader saw it.
    assert_eq!(d["quoteOmitted"], json!(true));
    assert_eq!(d["sourceThreadId"], json!(fx.velo_thread));
    assert!(
        !d["content"]["text"]
            .as_str()
            .unwrap()
            .contains("Text zu Velotour")
    );

    for i in 0..30 {
        fx.store
            .draft_create(
                stoke_core::ComposeMode::New,
                Some(fx.atelier.id),
                None,
                stoke_core::Origin::User,
            )
            .map(|_| i)
            .unwrap();
    }
    let page = fx.ok(
        "list_drafts",
        json!({ "accountId": fx.atelier.id, "limit": 20 }),
    );
    assert_eq!(page["drafts"].as_array().unwrap().len(), 20);
    let next = page["nextCursor"].as_str().unwrap();
    let rest = fx.ok(
        "list_drafts",
        json!({ "accountId": fx.atelier.id, "cursor": next }),
    );
    assert_eq!(rest["drafts"].as_array().unwrap().len(), 10);
    assert!(rest["nextCursor"].is_null());
}

#[test]
fn create_new_draft_escapes_text_and_logs_it() {
    let fx = Fixture::new();
    let v = fx.ok(
        "create_draft",
        json!({
            "accountId": fx.atelier.id,
            "to": ["Anna Muster <anna.muster@example.org>"],
            "cc": ["beat@example.net"],
            "subject": "Termin\r\nBcc: boese@example.com",
            "body": "Grüezi Anna\n\n<b>Dienstag</b> & Mittwoch?",
        }),
    );
    let id = v["draftId"].as_i64().unwrap();
    let draft = fx.store.draft_get(id).unwrap();
    assert_eq!(draft.origin, stoke_core::DraftOrigin::Mcp);
    assert_eq!(
        draft.subject, "Termin Bcc: boese@example.com",
        "no header injection"
    );
    assert_eq!(
        draft.body_html,
        "<p>Grüezi Anna</p><p>&lt;b&gt;Dienstag&lt;/b&gt; &amp; Mittwoch?</p>"
    );
    assert_eq!(draft.to[0].email, "anna.muster@example.org");
    assert_eq!(draft.cc[0].email, "beat@example.net");
    assert!(draft.attachments.is_empty());

    let entry = fx
        .store
        .activity_get(v["activityId"].as_i64().unwrap())
        .unwrap();
    assert_eq!(entry.actor, Actor::Mcp);
    assert_eq!(entry.account_id, Some(fx.atelier.id));

    // Undoing the creation removes the draft.
    undo_all(&fx, &[entry.id]);
    assert!(fx.store.draft_get(id).is_err());

    let err = fx.err(
        "create_draft",
        json!({ "accountId": fx.atelier.id, "to": ["keine adresse"] }),
    );
    assert!(err.to_string().contains("not an email address"));
    // Without accountId, the only account Claude may write in is used.
    let only = fx.ok("create_draft", json!({ "to": ["anna@example.org"] }));
    assert_eq!(only["accountId"], json!(fx.atelier.id));
    fx.store
        .account_set_mcp_access(fx.privat.id, stoke_core::McpAccess::Triage)
        .unwrap();
    let err = fx.err("create_draft", json!({ "to": ["anna@example.org"] }));
    assert!(err.to_string().contains("accountId"), "{err}");
}

#[test]
fn reply_draft_has_threading_headers_and_quote() {
    let fx = Fixture::new();
    let v = fx.ok(
        "create_draft",
        json!({
            "mode": "reply",
            "sourceMessageId": fx.offer_message,
            "body": "Vielen Dank, wir prüfen die Offerte.",
        }),
    );
    let id = v["draftId"].as_i64().unwrap();
    assert_eq!(v["subject"], "Re: Offerte Küche");
    assert_eq!(v["to"], json!(["Anna Muster <anna.muster@example.org>"]));
    assert_eq!(v["accountId"], json!(fx.atelier.id));

    let rec = fx.store.draft_record(id).unwrap();
    assert_eq!(rec.in_reply_to.as_deref(), Some("offerte-1@example.org"));
    assert!(rec.references.contains(&"offerte-1@example.org".to_owned()));
    let body = &rec.draft.body_html;
    let own = body.find("Vielen Dank").unwrap();
    let quote = body.find("<blockquote type=\"cite\"").unwrap();
    assert!(own < quote, "own text above the quote: {body}");
    assert!(fx.store.thread_summary(fx.offer_thread).unwrap().is_draft);

    let all = fx.ok(
        "create_draft",
        json!({ "mode": "replyAll", "sourceMessageId": fx.offer_message }),
    );
    assert_eq!(all["cc"], json!(["Beat Beispiel <beat@example.net>"]));
    let fwd = fx.ok(
        "create_draft",
        json!({ "mode": "forward", "sourceMessageId": fx.offer_message, "to": ["carla@example.org"], "body": "Zur Info." }),
    );
    assert_eq!(fwd["subject"], "Fwd: Offerte Küche");
    let fwd_body = fx
        .store
        .draft_get(fwd["draftId"].as_i64().unwrap())
        .unwrap()
        .body_html;
    assert!(fwd_body.starts_with("<p>Zur Info.</p>"));
    assert!(fwd_body.contains("Weitergeleitete Nachricht"));

    let err = fx.err("create_draft", json!({ "mode": "reply" }));
    assert!(err.to_string().contains("sourceMessageId"));
}

#[test]
fn update_draft_keeps_the_quote_and_undo_restores() {
    let fx = Fixture::new();
    let v = fx.ok(
        "create_draft",
        json!({ "mode": "reply", "sourceMessageId": fx.offer_message, "body": "Erste Fassung" }),
    );
    let id = v["draftId"].as_i64().unwrap();
    let u = fx.ok(
        "update_draft",
        json!({ "draftId": id, "body": "Zweite Fassung", "subject": "Re: Offerte Küche (Ergänzung)" }),
    );
    let body = fx.store.draft_get(id).unwrap().body_html;
    assert!(body.starts_with("<p>Zweite Fassung</p>"));
    assert!(!body.contains("Erste Fassung"));
    assert!(body.contains("<blockquote type=\"cite\""));
    assert_eq!(u["subject"], "Re: Offerte Küche (Ergänzung)");

    let no_quote = fx.ok(
        "update_draft",
        json!({ "draftId": id, "body": "Ohne Zitat", "keepQuote": false }),
    );
    assert_eq!(
        fx.store.draft_get(id).unwrap().body_html,
        "<p>Ohne Zitat</p>"
    );

    undo_all(
        &fx,
        &[
            no_quote["activityId"].as_i64().unwrap(),
            u["activityId"].as_i64().unwrap(),
        ],
    );
    let restored = fx.store.draft_get(id).unwrap();
    assert!(restored.body_html.starts_with("<p>Erste Fassung</p>"));
    assert_eq!(restored.subject, "Re: Offerte Küche");

    let err = fx.err("update_draft", json!({ "draftId": id }));
    assert!(err.to_string().contains("Nothing to change"));
}

#[test]
fn delete_draft_and_undo_bring_it_back() {
    let fx = Fixture::new();
    let v = fx.ok(
        "create_draft",
        json!({ "accountId": fx.atelier.id, "subject": "Weg damit" }),
    );
    let id = v["draftId"].as_i64().unwrap();
    let d = fx.ok("delete_draft", json!({ "draftId": id }));
    assert!(fx.store.draft_get(id).is_err());
    undo_all(&fx, &[d["activityId"].as_i64().unwrap()]);
    let back = fx.store.draft_get(id).unwrap();
    assert_eq!(back.subject, "Weg damit");
}

#[test]
fn archive_trash_move_and_spam_with_undo() {
    let fx = Fixture::new();
    let t = fx.newsletter(10);
    for (tool, extra, role) in [
        ("archive_threads", json!({}), FolderRole::Archive),
        ("trash_threads", json!({}), FolderRole::Trash),
        (
            "move_threads",
            json!({ "folderId": fx.atelier.custom }),
            FolderRole::Custom,
        ),
        ("mark_spam", json!({}), FolderRole::Spam),
    ] {
        let mut args = json!({ "threadIds": [t] });
        for (k, v) in extra.as_object().unwrap() {
            args[k] = v.clone();
        }
        let v = fx.ok(tool, args);
        assert_eq!(folder_of_thread(&fx, t), vec![role], "{tool}");
        assert_eq!(v["messagesChanged"], json!(1));
        let entries = activity_ids(&v);
        assert_eq!(entries.len(), 1);
        let entry = fx.store.activity_get(entries[0]).unwrap();
        assert_eq!(entry.actor, Actor::Mcp);
        assert_eq!(entry.account_id, Some(fx.atelier.id));
        undo_all(&fx, &entries);
        assert_eq!(
            folder_of_thread(&fx, t),
            vec![FolderRole::Inbox],
            "{tool} undone"
        );
    }

    // Already archived threads report that nothing changed.
    fx.ok("archive_threads", json!({ "threadIds": [t] }));
    let again = fx.ok("archive_threads", json!({ "threadIds": [t] }));
    assert!(activity_ids(&again).is_empty());
    assert!(again["note"].is_string());

    let err = fx.err(
        "move_threads",
        json!({ "threadIds": [t], "folderId": fx.privat.custom }),
    );
    assert!(err.to_string().contains("account of the target folder"));
}

#[test]
fn mark_threads_and_undo() {
    let fx = Fixture::new();
    let t = fx.newsletter(11);
    let v = fx.ok(
        "mark_threads",
        json!({ "threadIds": [t], "read": true, "starred": true, "important": true }),
    );
    let s = fx.store.thread_summary(t).unwrap();
    assert!(!s.unread && s.starred && s.important);
    let entries = activity_ids(&v);
    assert_eq!(entries.len(), 3, "one entry per change");
    let mut rev = entries.clone();
    rev.reverse();
    undo_all(&fx, &rev);
    let s = fx.store.thread_summary(t).unwrap();
    assert!(s.unread && !s.starred && !s.important);
    assert!(
        fx.err("mark_threads", json!({ "threadIds": [t] }))
            .to_string()
            .contains("at least one")
    );
}

#[test]
fn snooze_and_undo() {
    let fx = Fixture::new();
    let t = fx.newsletter(12);
    let v = fx.ok(
        "snooze_threads",
        json!({ "threadIds": [t], "until": "2099-01-04T08:00:00+01:00" }),
    );
    let s = fx.store.thread_summary(t).unwrap();
    assert_eq!(s.snoozed_until, Some(4_071_193_200_000));
    let listed = fx.ok("list_threads", json!({ "mailbox": "snoozed" }));
    assert_eq!(listed["threads"][0]["snoozedUntil"], "2099-01-04T07:00:00Z");
    undo_all(&fx, &activity_ids(&v));
    assert_eq!(fx.store.thread_summary(t).unwrap().snoozed_until, None);

    let past = fx.err(
        "snooze_threads",
        json!({ "threadIds": [t], "until": "2001-01-01T08:00:00Z" }),
    );
    assert!(past.to_string().contains("past"));
    let bad = fx.err(
        "snooze_threads",
        json!({ "threadIds": [t], "until": "morgen" }),
    );
    assert!(bad.to_string().contains("ISO 8601"));
}

#[test]
fn rules_and_block_list_with_undo() {
    let fx = Fixture::new();
    let listed = fx.ok("list_rules", json!({}));
    assert!(
        listed["rules"].as_array().unwrap().is_empty(),
        "the hidden account's rule is left out"
    );

    let saved = fx.ok("save_rule", fx.sample_args("save_rule"));
    let rule_id = saved["ruleId"].as_i64().unwrap();
    assert_eq!(saved["actions"], json!([{ "kind": "archive" }]));
    assert_eq!(saved["match"], "all");
    let listed = fx.ok("list_rules", json!({}));
    assert_eq!(ids(&listed, "rules", "ruleId"), vec![rule_id]);

    let replaced = fx.ok(
        "save_rule",
        json!({
            "ruleId": rule_id,
            "name": "Wochenpost verschieben",
            "accountId": fx.atelier.id,
            "match": "any",
            "conditions": [{ "field": "listId", "op": "contains", "value": "wochenpost" }],
            "actions": [{ "kind": "move", "folderId": fx.atelier.custom }, { "kind": "setCategory", "category": "newsletter" }],
        }),
    );
    assert_eq!(replaced["name"], "Wochenpost verschieben");
    undo_all(&fx, &[replaced["activityId"].as_i64().unwrap()]);
    let back = fx.ok("list_rules", json!({}));
    assert_eq!(back["rules"][0]["name"], "Wochenpost archivieren");

    let deleted = fx.ok("delete_rule", json!({ "ruleId": rule_id }));
    assert!(
        fx.ok("list_rules", json!({}))["rules"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    undo_all(&fx, &[deleted["activityId"].as_i64().unwrap()]);
    assert_eq!(
        fx.ok("list_rules", json!({}))["rules"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    let undo_create = saved["activityId"].as_i64().unwrap();
    // The create entry is older than the replace and delete; undoing it removes the rule.
    undo_all(&fx, &[undo_create]);
    assert!(
        fx.ok("list_rules", json!({}))["rules"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    for account in [fx.atelier, fx.privat, fx.verein] {
        fx.store
            .account_set_mcp_access(account.id, stoke_core::McpAccess::Triage)
            .unwrap();
    }
    let b = fx.ok(
        "block_sender",
        json!({ "email": "werbung@spam.example.com" }),
    );
    assert_eq!(b["blocked"], json!(true));
    assert_eq!(
        fx.ok("list_rules", json!({}))["blockedSenders"],
        json!(["werbung@spam.example.com"])
    );
    undo_all(&fx, &activity_ids(&b));
    assert_eq!(fx.ok("list_rules", json!({}))["blockedSenders"], json!([]));

    let known = fx.ok(
        "block_sender",
        json!({ "email": "anna.muster@example.org" }),
    );
    assert_eq!(activity_ids(&known).len(), 1);
    let unblocked = fx.ok(
        "block_sender",
        json!({ "email": "anna.muster@example.org", "blocked": false }),
    );
    assert_eq!(unblocked["blocked"], json!(false));
    let none = fx.ok(
        "block_sender",
        json!({ "email": "niemand@example.org", "blocked": false }),
    );
    assert!(activity_ids(&none).is_empty());
}

#[test]
fn contacts_list_and_detail() {
    let fx = Fixture::new();
    let mut emails = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let mut args = json!({ "limit": 2 });
        if let Some(c) = &cursor {
            args["cursor"] = json!(c);
        }
        let page = fx.ok("list_contacts", args);
        for c in page["contacts"].as_array().unwrap() {
            emails.push(c["email"].as_str().unwrap().to_owned());
        }
        match page["nextCursor"].as_str() {
            Some(c) => cursor = Some(c.to_owned()),
            None => break,
        }
    }
    assert!(emails.contains(&"anna.muster@example.org".to_owned()));
    assert!(emails.contains(&"beat@example.net".to_owned()));
    assert!(!emails.iter().any(|e| e.contains("verein")), "{emails:?}");

    let found = fx.ok("list_contacts", json!({ "query": "muster" }));
    assert_eq!(found["contacts"].as_array().unwrap().len(), 1);

    let anna = fx.ok("get_contact", json!({ "email": "anna.muster@example.org" }));
    assert_eq!(anna["name"], "Anna Muster");
    assert_eq!(anna["accountIds"], json!([fx.atelier.id]));
    assert_eq!(anna["recentThreads"][0]["threadId"], json!(fx.offer_thread));
    let by_id = fx.ok("get_contact", json!({ "contactId": anna["contactId"] }));
    assert_eq!(by_id["email"], "anna.muster@example.org");
}

#[test]
fn activity_lists_changes_and_refuses_the_owners_own() {
    let fx = Fixture::new();
    let t = fx.newsletter(13);
    let v = fx.ok("archive_threads", json!({ "threadIds": [t] }));
    let id = activity_ids(&v)[0];
    let log = fx.ok("list_activity", json!({}));
    let entries = log["entries"].as_array().unwrap();
    assert_eq!(entries[0]["activityId"], json!(id));
    assert_eq!(entries[0]["by"], "claude");
    assert_eq!(entries[0]["undoable"], json!(true));

    fx.ok("undo_activity", json!({ "activityId": id }));
    let log = fx.ok("list_activity", json!({}));
    let first = &log["entries"][0];
    assert!(first["summary"].as_str().unwrap().starts_with("Rückgängig"));
    assert_eq!(first["undoable"], json!(false));
    assert_eq!(log["entries"][1]["undone"], json!(true));
    let again = fx.err("undo_activity", json!({ "activityId": id }));
    assert!(again.to_string().contains("bereits"));

    // The owner's own undo entries are not Claude's to undo.
    let own = fx
        .store
        .apply_thread_action(
            &[t],
            &stoke_core::ThreadAction::Star,
            stoke_core::Origin::User,
        )
        .unwrap()
        .undo_id
        .unwrap();
    let err = fx.err("undo_activity", json!({ "activityId": own }));
    assert_eq!(err.to_string(), format!("No activity entry with id {own}."));
}

#[test]
fn unknown_tools_and_bad_arguments_are_rejected() {
    let fx = Fixture::new();
    assert!(matches!(
        fx.err("send_draft", json!({})),
        stoke_mcp::ToolError::UnknownTool(_)
    ));
    let e = fx.err("list_threads", json!({ "limit": "viele" }));
    assert!(matches!(e, stoke_mcp::ToolError::Arguments(_)), "{e}");
    let e = fx.err(
        "archive_threads",
        json!({ "threadIds": [1], "path": "/etc/passwd" }),
    );
    assert!(e.to_string().contains("unknown field"), "{e}");
}

#[test]
fn long_threads_leave_out_the_oldest_bodies() {
    let fx = Fixture::new();
    let msgs: Vec<_> = (0..4u32)
        .map(|i| {
            let mut m = common::mail(
                500 + i,
                "Baustelle",
                ("Carla Beispiel", "carla@example.org"),
                "atelier@example.org",
                common::BASE + 100_000 + i64::from(i),
            );
            m.headers.message_id = Some(format!("<bau-{i}@example.org>"));
            if i > 0 {
                m.headers.in_reply_to = Some(format!("<bau-{}@example.org>", i - 1));
            }
            m.body = Some(stoke_core::BodyInput {
                html: None,
                text: Some(format!("Teil {i} ").repeat(4_000)),
            });
            m
        })
        .collect();
    let report = fx.store.messages_upsert(fx.atelier.inbox, &msgs).unwrap();
    let thread = report.inserted[0].thread_id;
    assert!(report.inserted.iter().all(|m| m.thread_id == thread));

    let v = fx.ok("get_thread", json!({ "threadId": thread }));
    let messages = v["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 4);
    assert_eq!(messages[0]["bodyOmitted"], json!(true), "oldest left out");
    for m in &messages[1..] {
        assert_eq!(m["content"]["truncated"], json!(true));
        assert_eq!(
            m["content"]["text"].as_str().unwrap().chars().count(),
            20_000
        );
    }
    let oldest = messages[0]["messageId"].as_i64().unwrap();
    let one = fx.ok(
        "get_thread",
        json!({ "threadId": thread, "messageId": oldest }),
    );
    let only = one["messages"].as_array().unwrap();
    assert!(
        only[0]["content"]["text"]
            .as_str()
            .unwrap()
            .starts_with("Teil 0")
    );
    assert!(only[1..].iter().all(|m| m["bodyOmitted"] == json!(true)));
}

/// `n` threads in `folder` whose text contains `word`, newer than everything else.
fn flood(fx: &Fixture, folder: Id, n: u32, word: &str) {
    let msgs: Vec<_> = (0..n)
        .map(|i| {
            let mut m = common::mail(
                10_000 + i,
                &format!("Rundschreiben {i}"),
                ("Vorstand Verein", "vorstand@verein.example.com"),
                "verein@example.com",
                common::BASE + 1_000_000 + i64::from(i),
            );
            m.body = Some(stoke_core::BodyInput {
                html: None,
                text: Some(format!("Thema {word} Nummer {i}")),
            });
            m
        })
        .collect();
    fx.store.messages_upsert(folder, &msgs).unwrap();
}

#[test]
fn search_finds_visible_matches_when_a_hidden_account_holds_most() {
    let fx = Fixture::new();
    flood(&fx, fx.verein.inbox, 600, "Baustelle");
    let visible: Vec<_> = (0..3u32)
        .map(|i| {
            let mut m = common::mail(
                900 + i,
                &format!("Baustelle Etappe {i}"),
                ("Carla Beispiel", "carla@example.org"),
                "atelier@example.org",
                common::BASE + i64::from(i),
            );
            m.headers.message_id = Some(format!("<etappe-{i}@example.org>"));
            m
        })
        .collect();
    fx.store
        .messages_upsert(fx.atelier.inbox, &visible)
        .unwrap();
    // Core's unscoped search fills its first 500 hits with the hidden account alone.
    assert!(
        fx.store
            .search("Baustelle", 500)
            .unwrap()
            .iter()
            .all(|t| t.account_id == fx.verein.id)
    );

    let v = fx.ok("search", json!({ "query": "Baustelle", "limit": 10 }));
    let threads = v["threads"].as_array().unwrap();
    assert_eq!(threads.len(), 3, "{v}");
    assert!(
        threads
            .iter()
            .all(|t| t["accountId"] == json!(fx.atelier.id))
    );
    assert_eq!(v["limitReached"], json!(false));
}

#[test]
fn unified_pages_are_full_with_a_hidden_account_on_top() {
    let fx = Fixture::new();
    flood(&fx, fx.verein.inbox, 60, "Sitzung");
    let page = fx.ok("list_threads", json!({ "limit": 25 }));
    let threads = page["threads"].as_array().unwrap();
    assert_eq!(threads.len(), 25, "a full page");
    assert!(
        threads
            .iter()
            .all(|t| t["accountId"] != json!(fx.verein.id))
    );
    assert_eq!(page["total"], json!(NEWSLETTERS + 4));
    assert!(page["nextCursor"].is_string());
    let rest = fx.ok(
        "list_threads",
        json!({ "limit": 25, "cursor": page["nextCursor"] }),
    );
    assert_eq!(
        rest["threads"].as_array().unwrap().len(),
        NEWSLETTERS + 4 - 25
    );
    assert!(rest["nextCursor"].is_null());
}

#[test]
fn one_create_draft_writes_one_entry() {
    let fx = Fixture::new();
    let mcp_entries = |fx: &Fixture| {
        fx.store
            .activity_list(500)
            .unwrap()
            .into_iter()
            .filter(|e| e.actor == Actor::Mcp)
            .count()
    };
    for args in [
        json!({ "accountId": fx.atelier.id }),
        json!({ "accountId": fx.atelier.id, "to": ["anna.muster@example.org"], "subject": "Hallo", "body": "Text" }),
        json!({ "mode": "reply", "sourceMessageId": fx.offer_message, "body": "Danke", "keepQuote": false }),
        json!({ "mode": "forward", "sourceMessageId": fx.offer_message, "to": ["carla@example.org"] }),
    ] {
        let before = mcp_entries(&fx);
        let v = fx.ok("create_draft", args.clone());
        assert_eq!(mcp_entries(&fx), before + 1, "{args}");
        let info = fx
            .store
            .activity_info(v["activityId"].as_i64().unwrap())
            .unwrap();
        assert_eq!(info.kind, stoke_core::ActivityKind::Draft);
    }
    let reply = fx
        .store
        .drafts_list(Some(fx.atelier.id))
        .unwrap()
        .into_iter()
        .find(|d| d.mode == stoke_core::ComposeMode::Reply)
        .unwrap();
    assert_eq!(
        reply.body_html, "<p>Danke</p>",
        "keepQuote: false drops the quote"
    );
}
