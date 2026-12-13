//! The engine end to end: workers, IDLE, ops drain, state reporting, on-demand fetch.

use std::sync::Arc;
use std::time::Duration;

use stoke_core::types::{AccountState, Actor, FolderRole, ThreadAction};

use crate::config::EngineConfig;
use crate::engine::Engine;
use crate::events::SyncEvent;
use crate::imap::fake::{ALL_CAPS, FakeConnector, PASSWORD};
use crate::mime::fixtures::{NESTED, simple};
use crate::secrets::{MemorySecrets, SecretStore, account_password_name};
use crate::testutil::{FakeMailer, Harness, account_input, eventually, wait_for};

struct Running {
    engine: Engine<FakeConnector, FakeMailer>,
    secrets: Arc<MemorySecrets>,
    _cache: tempfile::TempDir,
}

fn engine(h: &Harness, password: &str) -> Running {
    engine_with(
        h,
        password,
        EngineConfig {
            idle_timeout: Duration::from_millis(500),
            max_backoff: Duration::from_secs(1),
            ..EngineConfig::default()
        },
    )
}

fn engine_with(h: &Harness, password: &str, config: EngineConfig) -> Running {
    let secrets = Arc::new(MemorySecrets::default());
    secrets
        .set(&account_password_name(h.account.id), password)
        .unwrap();
    let cache = tempfile::tempdir().unwrap();
    let engine = Engine::with_parts(
        Arc::clone(&h.store),
        cache.path(),
        Arc::clone(&secrets) as Arc<dyn SecretStore>,
        FakeConnector(h.server.clone()),
        FakeMailer::default(),
        config,
    );
    Running {
        engine,
        secrets,
        _cache: cache,
    }
}

fn is_state(account_id: i64, state: AccountState) -> impl Fn(&SyncEvent) -> bool {
    move |e| matches!(e, SyncEvent::AccountState { account_id: a, state: s } if *a == account_id && *s == state)
}

fn recent_message(id: &str, subject: &str) -> String {
    let now = mail_parser::DateTime::from_timestamp(crate::sync::now_ms() / 1000).to_rfc822();
    simple(id, subject, "Carla Beispiel <carla@example.org>", &now)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn syncs_pushes_new_mail_and_drains_ops() {
    let h = Harness::new(ALL_CAPS);
    h.deliver_many("INBOX", 3);
    let r = engine(&h, PASSWORD);
    let mut events = r.engine.subscribe();
    r.engine.start().await.unwrap();
    wait_for(&mut events, is_state(h.account.id, AccountState::Ok)).await;
    assert_eq!(h.store.folder_uids(h.folder("INBOX").id).unwrap().len(), 3);
    assert_eq!(
        h.store.account_get(h.account.id).unwrap().state,
        AccountState::Ok
    );
    assert!(
        h.store
            .account_get(h.account.id)
            .unwrap()
            .last_sync_at
            .is_some()
    );
    assert_eq!(r.engine.running_accounts(), vec![h.account.id]);

    let uid = h
        .server
        .deliver("INBOX", &recent_message("neu@example.org", "Neu"));
    let e = wait_for(&mut events, |e| matches!(e, SyncEvent::NewMessages { .. })).await;
    let SyncEvent::NewMessages {
        role, message_ids, ..
    } = e
    else {
        unreachable!()
    };
    assert_eq!(role, FolderRole::Inbox);
    let rec = h.message_for("INBOX", uid);
    assert_eq!(message_ids, vec![rec.id]);
    // Recent mail gets its body without being opened.
    eventually("prefetch", || {
        h.store.message_get(rec.id).unwrap().body_fetched
    })
    .await;

    h.store
        .apply_thread_action(&[rec.thread_id], &ThreadAction::Archive, Actor::User)
        .unwrap();
    r.engine.ops_changed(Some(h.account.id));
    eventually("archived on the server", || {
        h.server.uids("Archiv").len() == 1
    })
    .await;
    assert_eq!(h.server.uids("INBOX").len(), 3);

    tokio::time::timeout(Duration::from_secs(8), r.engine.stop())
        .await
        .expect("stop is prompt");
    assert!(r.engine.running_accounts().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wrong_password_waits_for_a_new_one() {
    let h = Harness::new(ALL_CAPS);
    let r = engine(&h, "falsch");
    let mut events = r.engine.subscribe();
    r.engine.start().await.unwrap();
    wait_for(
        &mut events,
        is_state(h.account.id, AccountState::NeedsPassword),
    )
    .await;
    assert_eq!(
        h.store.account_get(h.account.id).unwrap().state,
        AccountState::NeedsPassword
    );
    r.secrets
        .set(&account_password_name(h.account.id), PASSWORD)
        .unwrap();
    r.engine.sync_now(Some(h.account.id));
    wait_for(&mut events, is_state(h.account.id, AccountState::Ok)).await;
    r.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unreachable_server_is_offline_then_recovers() {
    let h = Harness::new(ALL_CAPS);
    h.server.state().offline = true;
    let r = engine(&h, PASSWORD);
    let mut events = r.engine.subscribe();
    r.engine.start().await.unwrap();
    wait_for(&mut events, is_state(h.account.id, AccountState::Offline)).await;
    h.server.state().offline = false;
    wait_for(&mut events, is_state(h.account.id, AccountState::Ok)).await;
    r.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bodies_and_attachments_on_demand() {
    let h = Harness::new(ALL_CAPS);
    let uid = h.server.deliver("INBOX", NESTED);
    let r = engine(&h, PASSWORD);
    let mut events = r.engine.subscribe();
    r.engine.start().await.unwrap();
    wait_for(&mut events, is_state(h.account.id, AccountState::Ok)).await;
    let rec = h.message_for("INBOX", uid);
    assert!(!rec.body_fetched, "old mail is not prefetched");
    r.engine.fetch_body(rec.id).await.unwrap();
    wait_for(&mut events, |e| {
        matches!(e, SyncEvent::MailChanged { thread_ids, .. } if thread_ids == &vec![rec.thread_id])
    })
    .await;
    assert!(h.store.message_get(rec.id).unwrap().body_fetched);
    let pdf = rec
        .attachments
        .iter()
        .find(|a| a.attachment.mime == "application/pdf")
        .unwrap();
    let path = r.engine.fetch_attachment(pdf.attachment.id).await.unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"%PDF-1.4 Rechnung");
    let again = r.engine.fetch_attachment(pdf.attachment.id).await.unwrap();
    assert_eq!(again, path, "served from the cache");
    r.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reload_follows_the_account_list() {
    let h = Harness::new(ALL_CAPS);
    let r = engine(&h, PASSWORD);
    r.engine.start().await.unwrap();
    let mut second = account_input();
    second.email = "zweit@example.net".into();
    let b = h.store.account_add(&second).unwrap();
    r.engine.reload_accounts().await.unwrap();
    assert_eq!(r.engine.running_accounts(), vec![h.account.id, b.id]);
    h.store.account_remove(b.id).unwrap();
    r.engine.reload_accounts().await.unwrap();
    assert_eq!(r.engine.running_accounts(), vec![h.account.id]);
    r.engine.stop().await;
}

#[tokio::test]
async fn account_test_messages_are_german_and_name_the_server() {
    let h = Harness::new(ALL_CAPS);
    let r = engine(&h, PASSWORD);
    let input = account_input();
    r.engine.test_account(&input, PASSWORD).await.unwrap();

    let err = r.engine.test_account(&input, "falsch").await.unwrap_err();
    assert_eq!(
        err.to_string(),
        "Anmeldung am Posteingangsserver (IMAP) fehlgeschlagen. Benutzername und Passwort prüfen."
    );
    assert!(!err.to_string().contains("falsch"));

    let mut bad_smtp = input.clone();
    bad_smtp.smtp.host = "nirgends.example.org".into();
    let err = r
        .engine
        .test_account(&bad_smtp, PASSWORD)
        .await
        .unwrap_err();
    assert_eq!(err.server, crate::error::Server::Smtp);
    assert_eq!(
        err.to_string(),
        "Postausgangsserver (SMTP): Der Server «nirgends.example.org» wurde nicht gefunden."
    );

    h.server.state().offline = true;
    let err = r.engine.test_account(&input, PASSWORD).await.unwrap_err();
    assert_eq!(
        err.to_string(),
        "Posteingangsserver (IMAP): Keine Verbindung zu imap.example.org:993. Server und Port prüfen."
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_broken_folder_does_not_block_the_account() {
    let h = Harness::new(ALL_CAPS);
    h.deliver_many("Projekte", 2);
    h.server.state().broken.push("Projekte".into());
    let r = engine(&h, PASSWORD);
    let mut events = r.engine.subscribe();
    r.engine.start().await.unwrap();
    wait_for(&mut events, is_state(h.account.id, AccountState::Ok)).await;
    let uid = h
        .server
        .deliver("INBOX", &recent_message("trotzdem@example.org", "Trotzdem"));
    wait_for(&mut events, |e| matches!(e, SyncEvent::NewMessages { .. })).await;
    assert_eq!(
        h.store.folder_uids(h.folder("INBOX").id).unwrap(),
        vec![uid]
    );
    assert!(
        h.store
            .folder_uids(h.folder("Projekte").id)
            .unwrap()
            .is_empty()
    );
    r.engine.stop().await;
}

#[test]
fn engine_can_be_shared_across_threads() {
    fn shared<T: Send + Sync + Clone + 'static>() {}
    shared::<Engine>();
    shared::<Engine<FakeConnector, FakeMailer>>();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_folder_list_without_inbox_is_not_trusted() {
    let h = Harness::new(ALL_CAPS);
    h.deliver_many("INBOX", 2);
    let r = engine_with(
        &h,
        PASSWORD,
        EngineConfig {
            folder_list_interval: Duration::ZERO,
            max_backoff: Duration::from_secs(1),
            ..EngineConfig::default()
        },
    );
    let mut events = r.engine.subscribe();
    r.engine.start().await.unwrap();
    wait_for(&mut events, is_state(h.account.id, AccountState::Ok)).await;
    let before = h.store.folders_for_account(h.account.id).unwrap();
    h.server.state().folders.remove("INBOX");
    r.engine.sync_now(Some(h.account.id));
    wait_for(&mut events, |e| {
        matches!(
            e,
            SyncEvent::AccountState {
                state: AccountState::Error { .. },
                ..
            }
        )
    })
    .await;
    assert_eq!(h.store.folders_for_account(h.account.id).unwrap(), before);
    assert_eq!(h.store.folder_uids(h.folder("INBOX").id).unwrap().len(), 2);
    r.engine.stop().await;
}
