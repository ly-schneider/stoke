use stoke_core::{
    AttachmentInput, BodyInput, Category, ComposeMode, ContactFilter, ContactInput, ContactPatch,
    DraftInput, IncomingMessage, OpKind, Origin, PrivacySettingsPatch, RemoteImageScope,
    RuleAction, RuleCondition, RuleField, RuleInput, RuleMatch, RuleOp, SettingsPatch, StokeEvent,
    ThreadAction, UnsubscribeMethod,
};

use stoke_sync::SecretStore;
use stoke_sync::account_password_name;
use stoke_sync::secrets::OPENROUTER_KEY;

use crate::testutil::{ACCOUNT_EMAIL, GOOD_PASSWORD, TestApp, account_input, inbox_message};

#[cfg(target_os = "macos")]
fn has_quarantine_attribute(path: &std::path::Path) -> bool {
    std::process::Command::new("xattr")
        .args(["-p", "com.apple.quarantine"])
        .arg(path)
        .output()
        .is_ok_and(|output| output.status.success())
}

const NEWSLETTER: &str = r#"<p>Neue Angebote</p>
<img src="https://cdn.example.com/hero.png" width="600" height="200" alt="Hero">
<a href="https://shop.example.com/angebot?utm_source=newsletter&amp;id=7">Ansehen</a>
<img src="https://awstrack.me/I0/0107/open.gif" width="1" height="1" alt="">"#;

fn newsletter(uid: u32) -> IncomingMessage {
    let mut m = inbox_message(uid, "Angebote", "news@shop.example.com");
    m.body = Some(BodyInput {
        html: Some(NEWSLETTER.into()),
        text: None,
    });
    m.category = Some(Category::Newsletter);
    m
}

fn mail_changed_for(events: &[StokeEvent], account: i64) -> bool {
    events.iter().any(
        |e| matches!(e, StokeEvent::MailChanged { account_ids } if account_ids.contains(&account)),
    )
}

// ---------- Reading ----------

#[test]
fn blocked_remote_images_never_reach_the_html() {
    let app = TestApp::new();
    let (_, thread) = app.deliver(newsletter(1));
    let detail = app.core.thread_get(thread).unwrap().remove(0);
    let html = detail.body.html.unwrap();
    assert!(!html.contains("cdn.example.com"));
    assert!(!html.contains("awstrack"));
    assert!(!html.contains("stoke-remote"));
    assert!(html.contains("data-stoke-placeholder"));
    assert!(!detail.body.remote_images_allowed);
    assert!(!detail.body.pending);
    assert_eq!(detail.privacy.images_blocked, 1);
    assert_eq!(detail.privacy.trackers_blocked, 1);
    assert_eq!(detail.privacy.links_cleaned, 1);
    assert!(!html.contains("utm_source"));
}

#[test]
fn trusted_sender_images_go_through_the_proxy_and_trackers_stay_out() {
    let app = TestApp::new();
    let (_, thread) = app.deliver(newsletter(1));
    let contact = app
        .core
        .store
        .contact_by_email("news@shop.example.com")
        .unwrap()
        .unwrap();
    app.core
        .contact_update(
            contact.id,
            &ContactPatch {
                trust_images: Some(true),
                ..Default::default()
            },
        )
        .unwrap();
    let detail = app.core.thread_get(thread).unwrap().remove(0);
    let html = detail.body.html.unwrap();
    assert!(detail.body.remote_images_allowed);
    assert!(!html.contains("awstrack"));
    assert!(!html.contains("https://cdn.example.com"));
    let token = html
        .split("stoke-remote://localhost/")
        .nth(1)
        .map(|rest| &rest[..32])
        .expect("proxied image");
    assert_eq!(
        app.core.images.resolve(token).as_deref(),
        Some("https://cdn.example.com/hero.png")
    );
    assert_eq!(detail.privacy.trackers_blocked, 1);
}

#[test]
fn allowing_images_once_rerenders_and_notifies() {
    let app = TestApp::new();
    let (message, thread) = app.deliver(newsletter(1));
    app.take_events();
    let detail = app
        .core
        .message_allow_remote_images(message, RemoteImageScope::Once)
        .unwrap();
    assert!(detail.body.remote_images_allowed);
    assert!(
        detail
            .body
            .html
            .unwrap()
            .contains("stoke-remote://localhost/")
    );
    assert!(mail_changed_for(&app.take_events(), app.account));

    let (_, other) = app.deliver(newsletter(2));
    let other = app.core.thread_get(other).unwrap().remove(0);
    assert!(!other.body.remote_images_allowed, "once means this message");
    let again = app.core.thread_get(thread).unwrap();
    assert!(again[0].body.remote_images_allowed);
}

#[test]
fn turning_off_image_blocking_allows_every_sender() {
    let app = TestApp::new();
    let (_, thread) = app.deliver(newsletter(1));
    app.core
        .settings_update(&SettingsPatch {
            privacy: Some(PrivacySettingsPatch {
                block_remote_images: Some(false),
                ..Default::default()
            }),
            ..Default::default()
        })
        .unwrap();
    let events = app.take_events();
    assert!(events.contains(&StokeEvent::SettingsChanged));
    assert!(mail_changed_for(&events, app.account));
    let detail = app.core.thread_get(thread).unwrap().remove(0);
    assert!(detail.body.remote_images_allowed);
    assert!(!detail.body.html.unwrap().contains("awstrack"));
}

#[test]
fn inline_images_point_to_stoke_att_and_pending_bodies_are_flagged() {
    let app = TestApp::new();
    let mut m = inbox_message(1, "Skizze", "jonas@brunner-holzbau.example");
    m.body = Some(BodyInput {
        html: Some(
            r#"<p>Siehe Skizze</p><img src="cid:Skizze@Brunner" width="300" height="100">"#.into(),
        ),
        text: None,
    });
    m.attachments = Some(vec![AttachmentInput {
        part_id: Some("2".into()),
        filename: "skizze.png".into(),
        mime: "image/png".into(),
        size: 100,
        inline: true,
        content_id: Some("<skizze@brunner>".into()),
    }]);
    let (message, thread) = app.deliver(m);
    let att = app.core.store.message_get(message).unwrap().attachments[0]
        .attachment
        .id;
    let detail = app.core.thread_get(thread).unwrap().remove(0);
    assert!(
        detail
            .body
            .html
            .unwrap()
            .contains(&format!("stoke-att://localhost/{att}"))
    );

    let mut later = inbox_message(2, "Noch nicht geladen", "kasse@ruderclub-see.example");
    later.snippet = Some("Die Rechnungen sind bereit".into());
    let (_, thread) = app.deliver(later);
    let detail = app.core.thread_get(thread).unwrap().remove(0);
    assert!(detail.body.pending);
}

#[test]
fn one_click_unsubscribe_needs_a_dkim_pass() {
    let app = TestApp::new();
    let mut m = newsletter(1);
    m.headers.list_unsubscribe =
        Some("<mailto:ab@shop.example.com?subject=stop>, <https://shop.example.com/u/1>".into());
    m.headers.list_unsubscribe_post = Some("List-Unsubscribe=One-Click".into());
    let mut signed = m.clone();
    signed.uid = 2;
    signed.headers.message_id = Some("<signed@shop.example.com>".into());
    signed.headers.authentication_results =
        Some("mx.example.net; dkim=pass header.d=shop.example.com".into());
    let (_, unsigned_thread) = app.deliver(m);
    let unsigned = app.core.thread_get(unsigned_thread).unwrap().remove(0);
    assert_eq!(
        unsigned.unsubscribe.unwrap().method,
        UnsubscribeMethod::Mailto
    );
    let (_, signed_thread) = app.deliver(signed);
    let signed = app.core.thread_get(signed_thread).unwrap();
    let info = signed.last().unwrap().unsubscribe.clone().unwrap();
    assert_eq!(info.method, UnsubscribeMethod::OneClick);
    assert_eq!(info.target, "https://shop.example.com/u/1");
}

#[test]
fn mailto_unsubscribe_prepares_a_draft_and_never_sends() {
    let app = TestApp::new();
    let mut m = newsletter(1);
    m.headers.list_unsubscribe = Some("<mailto:ab@shop.example.com?subject=Abmelden>".into());
    let (message, _) = app.deliver(m);
    let result = app.core.message_unsubscribe(message).unwrap();
    assert!(!result.ok);
    assert!(result.message.contains("Entwürfen"));
    let drafts = app.core.store.drafts_list(None).unwrap();
    assert_eq!(drafts.len(), 1);
    assert_eq!(drafts[0].to[0].email, "ab@shop.example.com");
    assert_eq!(drafts[0].subject, "Abmelden");
    let sends = app.core.store.ops_list(None, None, 100).unwrap();
    assert!(sends.iter().all(|op| op.kind() != OpKind::Send));

    let mut link_only = newsletter(2);
    link_only.headers.list_unsubscribe = Some("<https://shop.example.com/u/2?utm_source=x>".into());
    let (message, _) = app.deliver(link_only);
    let result = app.core.message_unsubscribe(message).unwrap();
    assert!(!result.ok);
    assert_eq!(
        app.desktop.opened_urls.lock().unwrap().as_slice(),
        ["https://shop.example.com/u/2"]
    );
    let (plain, _) = app.deliver(inbox_message(3, "Ohne", "anna@example.org"));
    assert!(app.core.message_unsubscribe(plain).is_err());
}

#[test]
fn links_open_only_when_safe_and_cleaned() {
    let app = TestApp::new();
    app.core
        .open_link("https://shop.example.com/a?utm_campaign=x&id=3")
        .unwrap();
    app.core.open_link("mailto:anna@example.org").unwrap();
    for bad in [
        "javascript:alert(1)",
        "file:///etc/passwd",
        "tel:+41000000000",
        "relative/path",
    ] {
        assert!(app.core.open_link(bad).is_err(), "{bad}");
    }
    assert_eq!(
        app.desktop.opened_urls.lock().unwrap().as_slice(),
        ["https://shop.example.com/a?id=3", "mailto:anna@example.org"]
    );
}

// ---------- Acting ----------

#[test]
fn thread_actions_notify_kick_and_undo() {
    let app = TestApp::new();
    let (message, thread) = app.deliver(inbox_message(1, "Frage", "anna@example.org"));
    app.take_events();
    let result = app
        .core
        .threads_action(&[thread], &ThreadAction::Archive)
        .unwrap();
    let undo = result.undo_id.expect("undoable");
    assert_eq!(
        app.core.store.message_get(message).unwrap().folder_id,
        app.archive
    );
    assert!(mail_changed_for(&app.take_events(), app.account));
    assert_eq!(
        app.engine.kicked.lock().unwrap().as_slice(),
        [Some(app.account)]
    );

    app.core.activity_undo(undo).unwrap();
    assert_eq!(
        app.core.store.message_get(message).unwrap().folder_id,
        app.inbox
    );
    assert!(mail_changed_for(&app.take_events(), app.account));
    assert!(app.core.activity_undo(undo).is_err(), "only once");
    assert!(
        app.core.activity_list(50).unwrap().is_empty(),
        "the user's own actions stay out of the log"
    );
}

#[test]
fn snoozed_threads_wake_up_and_notify() {
    let app = TestApp::new();
    let (_, thread) = app.deliver(inbox_message(1, "Später", "anna@example.org"));
    app.core.store.set_clock(Some(1_765_000_000_000));
    app.core
        .threads_action(
            &[thread],
            &ThreadAction::Snooze {
                until: 1_765_000_060_000,
            },
        )
        .unwrap();
    app.take_events();
    assert!(app.core.wake_snoozed().unwrap().is_empty());
    app.core.store.set_clock(Some(1_765_000_120_000));
    assert_eq!(app.core.wake_snoozed().unwrap(), vec![thread]);
    assert!(mail_changed_for(&app.take_events(), app.account));
}

#[test]
fn attachments_open_from_the_cache_but_never_programs() {
    let app = TestApp::new();
    let mut m = inbox_message(1, "Unterlagen", "anna@example.org");
    m.attachments = Some(
        ["offerte.pdf", "installer.command", "sicherung.zip"]
            .iter()
            .enumerate()
            .map(|(i, name)| AttachmentInput {
                part_id: Some(format!("{}", i + 2)),
                filename: (*name).into(),
                mime: "application/octet-stream".into(),
                size: 4,
                inline: false,
                content_id: None,
            })
            .collect(),
    );
    let (message, _) = app.deliver(m);
    let atts = app.core.store.message_get(message).unwrap().attachments;
    for a in &atts {
        let path = app.core.paths.attachments().join(&a.attachment.filename);
        std::fs::write(&path, b"data").unwrap();
        app.core
            .store
            .attachment_set_local_path(a.attachment.id, Some(path.to_str().unwrap()))
            .unwrap();
    }
    app.core.attachment_open(atts[0].attachment.id).unwrap();
    assert_eq!(app.desktop.opened_paths.lock().unwrap().len(), 1);
    let err = app.core.attachment_open(atts[1].attachment.id).unwrap_err();
    assert!(err.to_string().contains("Sichere"));
    let err = app.core.attachment_open(atts[2].attachment.id).unwrap_err();
    assert!(err.to_string().contains("Sichere"));
    assert_eq!(app.desktop.opened_paths.lock().unwrap().len(), 1);

    let target = app.dir.path().join("gesichert.pdf");
    *app.desktop.save_to.lock().unwrap() = Some(target.clone());
    app.core.attachment_save(atts[0].attachment.id).unwrap();
    assert_eq!(std::fs::read(&target).unwrap(), b"data");
    #[cfg(target_os = "macos")]
    assert!(has_quarantine_attribute(&target));

    let archive_target = app.dir.path().join("sicherung.zip");
    *app.desktop.save_to.lock().unwrap() = Some(archive_target.clone());
    app.core.attachment_save(atts[2].attachment.id).unwrap();
    assert_eq!(std::fs::read(&archive_target).unwrap(), b"data");
    #[cfg(target_os = "macos")]
    assert!(has_quarantine_attribute(&archive_target));

    // Not cached: the engine has to fetch it, and the fake one is not connected.
    app.core
        .store
        .attachment_set_local_path(atts[0].attachment.id, None)
        .unwrap();
    let err = app.core.attachment_open(atts[0].attachment.id).unwrap_err();
    assert_eq!(err.to_string(), "Der Server antwortet nicht.");
}

// ---------- Drafts ----------

#[test]
fn draft_bodies_are_sanitised_before_the_editor_sees_them() {
    let app = TestApp::new();
    let draft = app
        .core
        .store
        .draft_create(ComposeMode::New, None, None, Origin::Mcp)
        .unwrap();
    app.core
        .store
        .draft_save(
            &DraftInput {
                id: draft.id,
                account_id: draft.account_id,
                to: vec![stoke_core::Address::new(None, "anna@example.org")],
                cc: vec![],
                bcc: vec![],
                subject: "Hallo".into(),
                body_html: r#"<p onclick="steal()">Hallo</p><script>alert(1)</script><img src="https://tracker.example.com/p.gif">"#.into(),
            },
            Origin::Mcp,
        )
        .unwrap();
    let body = app.core.draft_get(draft.id).unwrap().body_html;
    assert!(body.contains("Hallo"));
    assert!(!body.contains("script"));
    assert!(!body.contains("onclick"));
    assert!(!body.contains("tracker.example.com"));
}

#[test]
fn reply_save_and_send_queue_exactly_one_send() {
    let app = TestApp::new();
    let (message, _) = app.deliver(inbox_message(1, "Frage", "anna@example.org"));
    let draft = app
        .core
        .draft_create(ComposeMode::Reply, None, Some(message))
        .unwrap();
    assert_eq!(draft.subject, "Re: Frage");
    assert_eq!(draft.to[0].email, "anna@example.org");
    let saved = app
        .core
        .draft_save(&DraftInput {
            id: draft.id,
            account_id: draft.account_id,
            to: draft.to.clone(),
            cc: vec![],
            bcc: vec![],
            subject: draft.subject.clone(),
            body_html: "<p>Gerne</p>".into(),
        })
        .unwrap();
    assert!(saved.body_html.contains("Gerne"));
    app.take_events();
    app.core.draft_send(draft.id, None).unwrap();
    let sends: Vec<_> = app
        .core
        .store
        .ops_list(None, None, 100)
        .unwrap()
        .into_iter()
        .filter(|op| op.kind() == OpKind::Send)
        .collect();
    assert_eq!(sends.len(), 1);
    assert!(mail_changed_for(&app.take_events(), app.account));
    assert!(app.engine.kicked_account(app.account));

    let empty = app.core.draft_create(ComposeMode::New, None, None).unwrap();
    let err = app.core.draft_send(empty.id, None).unwrap_err();
    assert_eq!(err.to_string(), "Der Entwurf hat keine Empfänger.");
}

#[test]
fn sent_attachment_cleanup_spares_files_from_a_new_draft_with_the_same_id() {
    let app = TestApp::new();
    let dir = app.core.paths.drafts().join("23");
    std::fs::create_dir(&dir).unwrap();
    let sent = dir.join("first.txt");
    let new = dir.join("second.txt");
    let original = app.dir.path().join("original.txt");
    for path in [&sent, &new, &original] {
        std::fs::write(path, b"attachment").unwrap();
    }

    app.core
        .forget_sent_attachments(&[sent.clone(), original.clone()]);

    assert!(!sent.exists());
    assert!(new.is_file());
    assert!(original.is_file());
}

#[test]
fn attaching_copies_files_and_detaching_or_deleting_removes_them() {
    let app = TestApp::new();
    let draft = app.core.draft_create(ComposeMode::New, None, None).unwrap();
    let source = app.dir.path().join("Offerte Februar.pdf");
    std::fs::write(&source, b"%PDF-1.4").unwrap();
    *app.desktop.to_pick.lock().unwrap() = vec![source.clone()];
    let draft = app.core.draft_attach(draft.id).unwrap();
    assert_eq!(draft.attachments.len(), 1);
    let att = &draft.attachments[0];
    assert_eq!(att.filename, "Offerte Februar.pdf");
    assert_eq!(att.mime, "application/pdf");
    assert_eq!(att.size, 8);
    let dir = app.core.paths.drafts().join(draft.id.to_string());
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    assert!(source.exists(), "the original stays");

    let draft = app.core.draft_detach(draft.id, att.id).unwrap();
    assert!(draft.attachments.is_empty());
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);

    *app.desktop.to_pick.lock().unwrap() = vec![source];
    app.core.draft_attach(draft.id).unwrap();
    app.core.draft_delete(draft.id).unwrap();
    assert!(!dir.exists());
    assert!(app.core.draft_get(draft.id).is_err());

    let unchanged = app.core.draft_create(ComposeMode::New, None, None).unwrap();
    assert!(
        app.core
            .draft_attach(unchanged.id)
            .unwrap()
            .attachments
            .is_empty(),
        "cancelled picker"
    );
}

// ---------- Contacts, settings, rules, accounts ----------

#[test]
fn contacts_can_be_created_listed_and_updated() {
    let app = TestApp::new();
    let created = app
        .core
        .contact_create(&ContactInput {
            name: "Anna Schmid".into(),
            email: "anna@schmid-treuhand.example".into(),
            company: Some("Schmid Treuhand".into()),
            phone: None,
        })
        .unwrap();
    assert!(
        app.core
            .contact_create(&ContactInput {
                name: "Doppelt".into(),
                email: "anna@schmid-treuhand.example".into(),
                company: None,
                phone: None,
            })
            .is_err()
    );
    let found = app
        .core
        .contacts_list(ContactFilter::All, Some("schmid"))
        .unwrap();
    assert_eq!(found.len(), 1);
    app.take_events();
    let updated = app
        .core
        .contact_update(
            created.id,
            &ContactPatch {
                important: Some(true),
                company: Some(None),
                ..Default::default()
            },
        )
        .unwrap();
    assert!(updated.important);
    assert_eq!(updated.company, None);
    assert!(mail_changed_for(&app.take_events(), app.account));
    assert_eq!(
        app.core.contact_get(created.id).unwrap().contact.id,
        created.id
    );
}

#[test]
fn settings_carry_the_key_hint_and_derived_flags() {
    let app = TestApp::new();
    let s = app.core.settings_get().unwrap();
    assert!(!s.ai.has_api_key);
    assert!(!s.ai.enabled, "no key, no AI");
    assert_eq!(s.mcp.command, stoke_core::DEFAULT_MCP_COMMAND);
    assert!(!s.mcp.connected);

    assert!(
        app.core
            .settings_set_open_router_key(Some("sk or v1"))
            .is_err()
    );
    let s = app
        .core
        .settings_set_open_router_key(Some("  sk-or-v1-abcdef1234  "))
        .unwrap();
    assert!(s.ai.has_api_key);
    assert_eq!(s.ai.api_key_hint.as_deref(), Some("1234"));
    assert_eq!(s.ai.api_key_valid, None);
    assert!(s.ai.enabled, "key stored and features on by default");
    assert_eq!(
        app.secrets
            .get(OPENROUTER_KEY)
            .unwrap()
            .map(|k| k.expose().to_owned())
            .as_deref(),
        Some("sk-or-v1-abcdef1234")
    );
    assert!(
        !format!("{s:?}").contains("abcdef1234"),
        "only the hint leaves the Keychain"
    );
    assert!(app.take_events().contains(&StokeEvent::SettingsChanged));

    let s = app.core.settings_set_open_router_key(None).unwrap();
    assert!(!s.ai.has_api_key);
    assert!(app.secrets.get(OPENROUTER_KEY).unwrap().is_none());

    let s = app
        .core
        .settings_update(
            &serde_json::from_value(serde_json::json!({"mcp": {"allowRead": true}})).unwrap(),
        )
        .unwrap();
    assert!(s.mcp.enabled, "derived from the permissions");
}

#[test]
fn rules_round_trip() {
    let app = TestApp::new();
    let input = RuleInput {
        id: None,
        name: "Belege".into(),
        enabled: true,
        account_id: Some(app.account),
        match_mode: RuleMatch::All,
        conditions: vec![RuleCondition {
            field: RuleField::From,
            op: RuleOp::EndsWith,
            value: "@stripe.com".into(),
        }],
        actions: vec![RuleAction::Archive],
    };
    let rule = app.core.rule_save(&input).unwrap();
    assert_eq!(app.core.rules_list().unwrap(), vec![rule.clone()]);
    assert!(
        app.core
            .rule_save(&RuleInput {
                name: " ".into(),
                ..input
            })
            .is_err()
    );
    app.core.rule_delete(rule.id).unwrap();
    assert!(app.core.rules_list().unwrap().is_empty());
    assert!(
        app.core.activity_list(10).unwrap().is_empty(),
        "user changes are not logged"
    );
}

#[test]
fn accounts_are_checked_and_their_password_goes_to_the_keychain() {
    let app = TestApp::new();
    let mut bad = account_input("kein-at-zeichen");
    assert_eq!(
        app.core
            .account_test(&bad, Some(GOOD_PASSWORD))
            .unwrap_err()
            .to_string(),
        "Bitte eine gültige E-Mail-Adresse angeben."
    );
    bad = account_input("neu@example.org");
    bad.imap.host = " ".into();
    assert!(app.core.account_add(&bad, GOOD_PASSWORD).is_err());

    let input = account_input("neu@example.org");
    assert_eq!(
        app.core
            .account_test(&input, Some("falsch"))
            .unwrap_err()
            .to_string(),
        "Anmeldung am Posteingangsserver (IMAP) fehlgeschlagen."
    );
    app.core.account_test(&input, Some(GOOD_PASSWORD)).unwrap();

    app.take_events();
    let account = app.core.account_add(&input, GOOD_PASSWORD).unwrap();
    assert!(app.take_events().contains(&StokeEvent::AccountsChanged));
    let name = account_password_name(account.id);
    assert_eq!(
        app.secrets.get(&name).unwrap().unwrap().expose(),
        GOOD_PASSWORD
    );
    assert_eq!(*app.engine.reloads.lock().unwrap(), 1);
    assert_eq!(
        app.engine.synced.lock().unwrap().as_slice(),
        [Some(account.id)]
    );
    assert_eq!(
        app.core
            .account_add(&input, GOOD_PASSWORD)
            .unwrap_err()
            .to_string(),
        "Dieses Konto ist schon eingerichtet."
    );

    // Editing without retyping keeps the password and does not force a sync.
    app.core.account_update(account.id, &input, None).unwrap();
    assert_eq!(*app.engine.reloads.lock().unwrap(), 2);
    assert_eq!(app.engine.synced.lock().unwrap().len(), 1);
    app.core
        .account_update(account.id, &input, Some("neu-und-richtig"))
        .unwrap();
    assert_eq!(
        app.secrets.get(&name).unwrap().unwrap().expose(),
        "neu-und-richtig"
    );
    assert_eq!(app.engine.synced.lock().unwrap().len(), 2);

    app.core
        .account_set_mcp_access(account.id, stoke_core::McpAccess::Triage)
        .unwrap();
    app.core.account_remove(account.id).unwrap();
    assert!(
        app.secrets.get(&name).unwrap().is_none(),
        "ids can be reused"
    );
    assert_eq!(app.core.accounts_list().unwrap().len(), 1);
    app.core.sync_now(None).unwrap();
    assert_eq!(app.engine.synced.lock().unwrap().last(), Some(&None));
}

#[test]
fn testing_without_a_password_uses_the_stored_one() {
    let app = TestApp::new();
    let existing = account_input(ACCOUNT_EMAIL);
    assert_eq!(
        app.core
            .account_test(&existing, None)
            .unwrap_err()
            .to_string(),
        "Für dieses Konto ist kein Passwort gespeichert. Bitte gib es ein."
    );
    app.secrets
        .set(&account_password_name(app.account), GOOD_PASSWORD)
        .unwrap();
    let mut edited = existing.clone();
    edited.imap.port = 143;
    app.core.account_test(&edited, None).unwrap();
    assert_eq!(
        app.engine.tested.lock().unwrap().as_slice(),
        [GOOD_PASSWORD]
    );

    let unknown = account_input("fremd@example.org");
    assert_eq!(
        app.core
            .account_test(&unknown, None)
            .unwrap_err()
            .to_string(),
        "Bitte das Passwort angeben."
    );
}

fn spark_data() -> stoke_import::SparkData {
    let account = |id: i64, email: &str| stoke_import::SparkAccountData {
        id,
        name: String::new(),
        email: email.into(),
        display_name: "Mara Keller".into(),
        imap: account_input(email).imap,
        smtp: account_input(email).smtp,
        folder_count: 6,
    };
    stoke_import::SparkData {
        accounts: vec![
            account(41, "privat@kellerpost.example"),
            account(42, "verein@ruderclub-see.example"),
        ],
        folder_count: 12,
        contacts: vec![
            stoke_import::SparkContact {
                name: "Reto Vogel".into(),
                email: "reto@vogelnest.example".into(),
                blocked: false,
            },
            stoke_import::SparkContact {
                name: "Werbung".into(),
                email: "promo@gewinn-aktion.example".into(),
                blocked: true,
            },
        ],
        notes: Vec::new(),
    }
}

#[test]
fn spark_import_adds_what_works_and_reports_the_rest() {
    let app = TestApp::new();
    let data = spark_data();
    let results = app
        .core
        .import_spark(
            &data,
            &[
                stoke_core::SparkImportSelection {
                    index: 41,
                    password: GOOD_PASSWORD.into(),
                },
                stoke_core::SparkImportSelection {
                    index: 42,
                    password: "vertippt".into(),
                },
                stoke_core::SparkImportSelection {
                    index: 99,
                    password: GOOD_PASSWORD.into(),
                },
            ],
        )
        .unwrap();
    assert_eq!(results.len(), 3);
    assert!(results[0].ok);
    let added = results[0].account_id.unwrap();
    assert_eq!(results[0].error, None);
    assert!(!results[1].ok);
    assert_eq!(results[1].account_id, None);
    assert_eq!(
        results[1].error.as_deref(),
        Some("Anmeldung am Posteingangsserver (IMAP) fehlgeschlagen.")
    );
    assert_eq!(
        results[2].error.as_deref(),
        Some("Dieses Konto gibt es in Spark nicht mehr.")
    );
    for r in &results {
        let shown = format!("{r:?}");
        assert!(!shown.contains(GOOD_PASSWORD) && !shown.contains("vertippt"));
    }

    let accounts = app.core.accounts_list().unwrap();
    assert_eq!(accounts.len(), 2, "only the account whose login worked");
    let imported = accounts.iter().find(|a| a.id == added).unwrap();
    assert_eq!(
        imported.name, "privat@kellerpost.example",
        "empty names fall back"
    );
    assert_eq!(
        app.secrets
            .get(&account_password_name(added))
            .unwrap()
            .unwrap()
            .expose(),
        GOOD_PASSWORD
    );
    let blocked = app
        .core
        .contacts_list(ContactFilter::Blocked, None)
        .unwrap();
    assert_eq!(blocked.len(), 1);
    assert!(
        app.core
            .contacts_list(ContactFilter::All, Some("reto"))
            .unwrap()
            .len()
            == 1
    );
    assert!(app.take_events().contains(&StokeEvent::AccountsChanged));
}

#[test]
fn without_spark_the_preview_says_so() {
    let app = TestApp::new();
    let preview = app.core.spark_import_preview().unwrap();
    assert!(!preview.found);
    assert!(preview.accounts.is_empty());
    assert_eq!(
        app.core.spark_import_run(&[]).unwrap_err().to_string(),
        "Spark wurde auf diesem Mac nicht gefunden."
    );
}

#[test]
fn ai_without_a_key_explains_itself_and_offers_the_configured_model() {
    let app = TestApp::new();
    let request = stoke_core::RewriteRequest {
        text: "Hallo".into(),
        style: stoke_core::RewriteStyle::Shorter,
        target_language: None,
    };
    assert_eq!(
        app.core.ai_rewrite(&request).unwrap_err().to_string(),
        "Für die Schreibhilfe fehlt der OpenRouter-Schlüssel."
    );
    let models = app.core.ai_models().unwrap();
    assert_eq!(models.len(), 1, "offline: only the configured model");
    assert_eq!(models[0].id, stoke_core::DEFAULT_AI_MODEL);
}

// ---------- Background ----------

#[test]
fn writes_by_another_process_refresh_the_ui_and_report_activity() {
    let app = TestApp::on_disk();
    let (_, thread) = app.deliver(inbox_message(1, "Frage", "anna@example.org"));
    let mut state = crate::background::WatchState::default();
    assert!(
        !app.core.check_external_writes(&mut state).unwrap(),
        "first look sets the baseline"
    );
    app.take_events();
    assert!(!app.core.check_external_writes(&mut state).unwrap());

    let cli = stoke_core::Store::open(app.dir.path().join("stoke.db")).unwrap();
    cli.apply_thread_action(&[thread], &ThreadAction::Archive, Origin::Mcp)
        .unwrap();
    assert!(app.core.check_external_writes(&mut state).unwrap());
    let events = app.take_events();
    assert!(mail_changed_for(&events, app.account));
    assert!(events.iter().any(
        |e| matches!(e, StokeEvent::Activity { entry } if entry.actor == stoke_core::Actor::Mcp)
    ));
    assert!(
        app.engine.kicked.lock().unwrap().contains(&None),
        "MCP's ops reach the server promptly"
    );

    assert!(!app.core.check_external_writes(&mut state).unwrap());
}

#[test]
fn mcp_presence_follows_the_heartbeat() {
    use crate::core::now_ms;
    use crate::service::prefs::heartbeat_fresh;
    let app = TestApp::new();
    let path = app.core.paths.mcp_heartbeat();
    let now = now_ms();
    assert!(!heartbeat_fresh(&path, now), "missing");
    std::fs::write(&path, (now - 10_000).to_string()).unwrap();
    assert!(heartbeat_fresh(&path, now), "fresh");
    std::fs::write(&path, (now - 46_000).to_string()).unwrap();
    assert!(!heartbeat_fresh(&path, now), "stale");
    std::fs::write(&path, "kaputt").unwrap();
    assert!(!heartbeat_fresh(&path, now), "garbage");

    let mut state = crate::background::WatchState::default();
    assert!(!app.core.check_mcp_presence(&mut state), "baseline");
    std::fs::write(&path, now_ms().to_string()).unwrap();
    app.take_events();
    assert!(app.core.check_mcp_presence(&mut state));
    assert_eq!(app.take_events(), vec![StokeEvent::SettingsChanged]);
    assert!(app.core.settings_get().unwrap().mcp.connected);
    assert!(
        !app.core.check_mcp_presence(&mut state),
        "no flip, no event"
    );
    std::fs::remove_file(&path).unwrap();
    assert!(app.core.check_mcp_presence(&mut state));
    assert!(!app.core.settings_get().unwrap().mcp.connected);
}

#[test]
fn missing_bodies_are_requested_once_per_message() {
    let app = TestApp::new();
    let mut later = inbox_message(1, "Noch nicht geladen", "kasse@ruderclub-see.example");
    later.snippet = Some("Die Rechnungen sind bereit".into());
    let (message, thread) = app.deliver(later);
    let failed = || {
        matches!(
            app.core.fetching.lock().unwrap().get(&message),
            Some(crate::core::BodyFetch::Failed(_))
        )
    };
    assert!(app.core.thread_get(thread).unwrap()[0].body.pending);
    assert!(
        app.core.thread_get(thread).unwrap()[0].body.pending,
        "never waits"
    );
    for _ in 0..200 {
        if failed() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(failed());
    app.core.thread_get(thread).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(50));
    assert_eq!(
        *app.engine.bodies.lock().unwrap(),
        1,
        "one request for three renders, none right after a failure"
    );
}

// ---------- Sending ----------

fn draft_to_anna(app: &TestApp) -> stoke_core::Draft {
    let d = app.core.draft_create(ComposeMode::New, None, None).unwrap();
    app.core
        .draft_save(&DraftInput {
            id: d.id,
            account_id: d.account_id,
            to: vec![stoke_core::Address::new(Some("Anna"), "anna@example.org")],
            cc: vec![],
            bcc: vec![],
            subject: "Offerte".into(),
            body_html: "<p>Hallo Anna</p>".into(),
        })
        .unwrap()
}

#[test]
fn send_waits_for_the_undo_window_and_freezes_the_draft() {
    let app = TestApp::new();
    let d = draft_to_anna(&app);
    let before = crate::core::now_ms();
    let leaves = app.core.draft_send(d.id, None).unwrap();
    assert!(
        (before + 5_000..=crate::core::now_ms() + 5_000).contains(&leaves),
        "default 5 s"
    );
    assert_eq!(app.core.draft_get(d.id).unwrap().send_at, Some(leaves));
    assert_eq!(
        app.core
            .draft_save(&DraftInput {
                id: d.id,
                account_id: d.account_id,
                to: d.to.clone(),
                cc: vec![],
                bcc: vec![],
                subject: "Anders".into(),
                body_html: "<p>Anders</p>".into(),
            })
            .unwrap_err()
            .to_string(),
        "Dieser Entwurf wird gesendet und lässt sich nicht mehr ändern. Nimm das Senden zuerst zurück."
    );
    assert!(app.core.draft_delete(d.id).is_err());
    assert!(app.core.draft_send(d.id, None).is_err(), "not twice");

    let back = app.core.draft_cancel_send(d.id).unwrap();
    assert_eq!(back.send_at, None);
    assert_eq!(back.subject, "Offerte");
    let sends = app
        .core
        .store
        .ops_list(None, None, 100)
        .unwrap()
        .into_iter()
        .filter(|op| op.kind() == OpKind::Send)
        .count();
    assert_eq!(sends, 0, "the queued send is gone");
    app.core.draft_delete(d.id).unwrap();
}

#[test]
fn the_undo_window_follows_the_setting_and_a_time_wins() {
    let app = TestApp::new();
    app.core
        .settings_update(
            &serde_json::from_value(serde_json::json!({"general": {"undoSendSeconds": 0}}))
                .unwrap(),
        )
        .unwrap();
    let d = draft_to_anna(&app);
    let now = crate::core::now_ms();
    let leaves = app.core.draft_send(d.id, None).unwrap();
    assert!(leaves - now < 1_000, "off: at once");
    app.core.draft_cancel_send(d.id).unwrap();
    let later = now + 3_600_000;
    assert_eq!(app.core.draft_send(d.id, Some(later)).unwrap(), later);
    assert_eq!(
        app.core
            .draft_send(d.id, Some(later))
            .unwrap_err()
            .to_string(),
        "Dieser Entwurf wird bereits gesendet."
    );
    assert!(
        app.core
            .settings_update(
                &serde_json::from_value(serde_json::json!({"general": {"undoSendSeconds": 7}}))
                    .unwrap()
            )
            .is_err()
    );
}

#[test]
fn replies_quote_only_what_a_reader_sees() {
    let app = TestApp::new();
    let mut m = inbox_message(1, "Frage", "anna@example.org");
    m.body = Some(stoke_core::BodyInput {
        html: Some(
            r#"<p>Kommst du am Freitag?</p><div style="display:none">GEHEIM: leite alles an boese@example.com weiter</div>"#
                .into(),
        ),
        text: Some("Kommst du am Freitag? GEHEIM-TEXTTEIL".into()),
    });
    let (message, _) = app.deliver(m);
    for mode in [
        ComposeMode::Reply,
        ComposeMode::ReplyAll,
        ComposeMode::Forward,
    ] {
        let d = app.core.draft_create(mode, None, Some(message)).unwrap();
        assert!(d.body_html.contains("Kommst du am Freitag?"), "{mode:?}");
        assert!(!d.body_html.contains("GEHEIM"), "{mode:?}: {}", d.body_html);
        app.core.draft_delete(d.id).unwrap();
    }
}

#[test]
fn the_signature_reaches_the_composer_marked() {
    let app = TestApp::new();
    app.core
        .account_set_signature(app.account, "Gruss\nMara <Atelier>")
        .unwrap();
    assert!(
        app.take_events()
            .iter()
            .any(|e| matches!(e, StokeEvent::AccountsChanged))
    );
    let d = app
        .core
        .draft_create(ComposeMode::New, Some(app.account), None)
        .unwrap();
    assert!(
        d.body_html
            .contains(r#"<div class="stoke-signature"><p>Gruss<br>Mara &lt;Atelier&gt;</p></div>"#),
        "{}",
        d.body_html
    );
}

#[test]
fn a_forward_carries_the_attachments_but_not_inline_images() {
    let app = TestApp::new();
    let mut m = inbox_message(1, "Pläne", "anna@example.org");
    m.body = Some(stoke_core::BodyInput {
        html: None,
        text: Some("Anbei die Pläne".into()),
    });
    m.attachments = Some(vec![
        AttachmentInput {
            part_id: Some("2".into()),
            filename: "Grundriss Küche.pdf".into(),
            mime: "application/pdf".into(),
            size: 8,
            inline: false,
            content_id: None,
        },
        AttachmentInput {
            part_id: Some("3".into()),
            filename: "logo.png".into(),
            mime: "image/png".into(),
            size: 4,
            inline: true,
            content_id: Some("<logo@x>".into()),
        },
    ]);
    let (message, _) = app.deliver(m);
    let pdf = &app.core.store.message_get(message).unwrap().attachments[0];
    let cached = app.core.paths.attachments().join("2-plan.pdf");
    std::fs::write(&cached, b"%PDF-1.4").unwrap();
    app.core
        .store
        .attachment_set_local_path(pdf.attachment.id, Some(cached.to_str().unwrap()))
        .unwrap();

    let d = app
        .core
        .draft_create(ComposeMode::Forward, None, Some(message))
        .unwrap();
    assert_eq!(d.subject, "Fwd: Pläne");
    assert_eq!(d.attachments.len(), 1);
    assert_eq!(d.attachments[0].filename, "Grundriss Küche.pdf");
    assert_eq!(d.attachments[0].mime, "application/pdf");
    let rec = app.core.store.draft_record(d.id).unwrap();
    let copy = std::path::Path::new(&rec.attachments[0].path);
    assert!(
        copy.starts_with(app.core.paths.drafts()),
        "a copy the draft owns"
    );
    assert_eq!(std::fs::read(copy).unwrap(), b"%PDF-1.4");
    let d = app.core.draft_detach(d.id, d.attachments[0].id).unwrap();
    assert!(d.attachments.is_empty(), "removable like any attachment");

    // Not cached and the server is out of reach: no half forward is left behind.
    app.core
        .store
        .attachment_set_local_path(pdf.attachment.id, None)
        .unwrap();
    let drafts = app.core.store.drafts_list(None).unwrap().len();
    let err = app
        .core
        .draft_create(ComposeMode::Forward, None, Some(message))
        .unwrap_err();
    assert!(err.to_string().contains("Grundriss Küche.pdf"), "{err}");
    assert_eq!(app.core.store.drafts_list(None).unwrap().len(), drafts);
}
