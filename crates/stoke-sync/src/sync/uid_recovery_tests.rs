use std::path::Path;
use std::sync::Arc;

use stoke_core::types::{Actor, Category, ThreadAction};
use stoke_core::{Decider, Id, OpPayload, OpStatus, Store, TriageResult};
use tokio::sync::broadcast;

use super::folder::sync_folder;
use super::ops::{Executed, OpEnv, execute};
use crate::config::EngineConfig;
use crate::imap::fake::{ALL_CAPS, FakeServer, FakeSession};
use crate::mime::fixtures::simple;
use crate::secrets::Secret;
use crate::testutil::{FakeMailer, Harness, account_input};

fn disk_harness(path: &Path, server: FakeServer, account_id: Option<Id>) -> Harness {
    let store = Arc::new(Store::open(path).unwrap());
    let account = match account_id {
        Some(id) => store.account_get(id).unwrap(),
        None => store.account_add(&account_input()).unwrap(),
    };
    let (events, _) = broadcast::channel(4096);
    Harness {
        store,
        server,
        account,
        events,
        config: EngineConfig::default(),
    }
}

async fn complete_sync(h: &Harness, s: &mut FakeSession, path: &str, window: usize) {
    let folder = h.folder(path);
    let mut report = sync_folder(&h.cx(), s, &folder, window, &[]).await.unwrap();
    while !report.backfill.is_empty() {
        super::folder::backfill(&h.cx(), s, &folder, &mut report.backfill)
            .await
            .unwrap();
    }
}

fn set_internal_date(h: &Harness, uid: u32, date: i64) {
    h.server
        .state()
        .folders
        .get_mut("INBOX")
        .unwrap()
        .messages
        .get_mut(&uid)
        .unwrap()
        .internal_date = date;
}

async fn drain(h: &Harness, s: &mut FakeSession) -> Vec<Result<Executed, String>> {
    let password = Secret::new(crate::imap::fake::PASSWORD);
    let cache = tempfile::tempdir().unwrap();
    let mailer = FakeMailer::default();
    let cx = h.cx();
    let env = OpEnv {
        cx: &cx,
        mailer: &mailer,
        account: &h.account,
        password: &password,
        cache_dir: cache.path(),
    };
    let mut ran = Vec::new();
    while let Some(op) = h.store.ops_claim_next(h.account.id).unwrap() {
        match execute(&env, s, &op).await {
            Ok(done) => {
                h.store.ops_mark_done(op.id, &done.result).unwrap();
                ran.push(Ok(done));
            }
            Err(error) => {
                h.store
                    .ops_mark_failed(op.id, &error.to_string(), error.is_permanent())
                    .unwrap();
                ran.push(Err(error.to_string()));
            }
        }
    }
    ran
}

#[tokio::test]
async fn reset_preserves_known_triage_and_reports_new_mail_across_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("stoke.db");
    let server = FakeServer::new(ALL_CAPS);
    let h = disk_harness(&path, server.clone(), None);
    let original_uids = h.deliver_many("INBOX", 5);
    let mut s = h.session().await;
    h.sync_folder_list(&mut s).await;
    complete_sync(&h, &mut s, "INBOX", 100).await;
    let inbox = h.folder("INBOX");
    let previous_sync = h
        .store
        .folder_sync_state(inbox.id)
        .unwrap()
        .synced_at
        .unwrap();
    let known: Vec<_> = original_uids
        .iter()
        .map(|uid| h.message_for("INBOX", *uid))
        .collect();
    h.store
        .triage_record(
            &known
                .iter()
                .map(|message| TriageResult {
                    message_id: message.id,
                    category: Some(Category::Receipt),
                    important: Some(true),
                    decided_by: Decider::Manual,
                    waiting_for_ai: false,
                    rules: Vec::new(),
                })
                .collect::<Vec<_>>(),
        )
        .unwrap();

    h.server.renumber("INBOX");
    let first_new_uid = h.server.deliver(
        "INBOX",
        &simple(
            "during-reset@example.org",
            "Während Wiederaufbau",
            "carla@example.org",
            "14 Dec 2026 12:00:00 +0100",
        ),
    );
    set_internal_date(&h, first_new_uid, previous_sync + 1_000);
    let first_report = sync_folder(&h.cx(), &mut s, &inbox, 2, &[]).await.unwrap();
    assert!(first_report.reset);
    assert_eq!(first_report.arrived.len(), 1);
    assert!(!first_report.backfill.is_empty());
    assert!(
        h.store
            .folder_uid_recovery_started_at(inbox.id)
            .unwrap()
            .is_some()
    );

    let second_new_uid = h.server.deliver(
        "INBOX",
        &simple(
            "after-restart@example.org",
            "Nach Neustart",
            "carla@example.org",
            "14 Dec 2026 13:00:00 +0100",
        ),
    );
    set_internal_date(&h, second_new_uid, previous_sync + 2_000);
    let account_id = h.account.id;
    drop(s);
    drop(h);
    let h = disk_harness(&path, server, Some(account_id));
    let mut restarted = h.session().await;
    h.sync_folder_list(&mut restarted).await;
    let inbox = h.folder("INBOX");
    let mut report = sync_folder(&h.cx(), &mut restarted, &inbox, 100, &[])
        .await
        .unwrap();
    let mut arrivals = first_report.arrived;
    arrivals.extend(report.arrived.iter().copied());
    while !report.backfill.is_empty() {
        super::folder::backfill(&h.cx(), &mut restarted, &inbox, &mut report.backfill)
            .await
            .unwrap();
    }

    assert_eq!(arrivals.len(), 2);
    assert!(
        h.store
            .folder_uid_recovery_started_at(inbox.id)
            .unwrap()
            .is_none()
    );
    for previous in known {
        let replacement = h.message_for(
            "INBOX",
            h.store
                .folder_uids(inbox.id)
                .unwrap()
                .into_iter()
                .find(|uid| {
                    h.message_for("INBOX", *uid).message_id_header.as_deref()
                        == previous.message_id_header.as_deref()
                })
                .unwrap(),
        );
        assert_eq!(
            replacement.id, previous.id,
            "stable identity reuses the row"
        );
        assert_eq!(replacement.category, Category::Receipt);
        assert!(replacement.important);
    }
    assert!(
        h.store
            .triage_next(stoke_core::TriageState::Pending, 100)
            .unwrap()
            .iter()
            .all(|item| arrivals.contains(&item.message_id))
    );
}

#[tokio::test]
async fn ambiguous_message_ids_do_not_transfer_prior_decisions() {
    let h = Harness::new(ALL_CAPS);
    let duplicate = simple(
        "collision@example.org",
        "Gleiche ID",
        "carla@example.org",
        "14 Dec 2026 10:00:00 +0100",
    );
    h.server.deliver("INBOX", &duplicate);
    h.server.deliver("INBOX", &duplicate);
    let mut s = h.session().await;
    h.sync_folder_list(&mut s).await;
    complete_sync(&h, &mut s, "INBOX", 100).await;
    let inbox = h.folder("INBOX");
    let previous_id = h.message_for("INBOX", 1).id;
    h.store
        .triage_record(&[TriageResult {
            message_id: previous_id,
            category: Some(Category::Receipt),
            important: Some(true),
            decided_by: Decider::Manual,
            waiting_for_ai: false,
            rules: Vec::new(),
        }])
        .unwrap();

    h.server.renumber("INBOX");
    sync_folder(&h.cx(), &mut s, &inbox, 100, &[])
        .await
        .unwrap();
    let replacement = h.message_for("INBOX", 1);
    assert_ne!(replacement.id, previous_id);
    assert_eq!(replacement.category, Category::Other);
    assert!(!replacement.important);
    assert_eq!(h.store.folder_uids(inbox.id).unwrap(), vec![1, 2]);
}

#[tokio::test]
async fn recovery_does_not_retriage_historical_messages_without_stable_ids() {
    let h = Harness::new(ALL_CAPS);
    let raw = simple(
        "unused@example.org",
        "Historisch",
        "carla@example.org",
        "1 Jan 2026 10:00:00 +0100",
    )
    .replace("Message-ID: <unused@example.org>\r\n", "");
    h.server.deliver("INBOX", &raw);
    let mut s = h.session().await;
    h.sync_folder_list(&mut s).await;
    complete_sync(&h, &mut s, "INBOX", 100).await;
    let inbox = h.folder("INBOX");
    let old = h.message_for("INBOX", 1);
    assert!(old.message_id_header.is_none());
    let previous_sync = h
        .store
        .folder_sync_state(inbox.id)
        .unwrap()
        .synced_at
        .unwrap();
    h.store
        .triage_record(&[TriageResult {
            message_id: old.id,
            category: Some(Category::Receipt),
            important: None,
            decided_by: Decider::Manual,
            waiting_for_ai: false,
            rules: Vec::new(),
        }])
        .unwrap();

    h.server.renumber("INBOX");
    let report = sync_folder(&h.cx(), &mut s, &inbox, 100, &[])
        .await
        .unwrap();
    assert!(report.reset);
    assert!(report.arrived.is_empty());
    assert!(
        h.store
            .triage_next(stoke_core::TriageState::Pending, 100)
            .unwrap()
            .is_empty()
    );
    let rebuilt = h.message_for("INBOX", 1);
    assert_ne!(rebuilt.id, old.id, "no stable identity is transferred");
    assert_eq!(rebuilt.category, Category::Other);
    assert!(
        h.store
            .folder_sync_state(inbox.id)
            .unwrap()
            .synced_at
            .unwrap()
            >= previous_sync
    );
}

#[tokio::test]
async fn reset_invalidates_pending_raw_uid_deletes_before_reused_uids_can_run() {
    let h = Harness::new(ALL_CAPS);
    h.deliver_many("INBOX", 2);
    let draft_uids = h.deliver_many("Entw&APw-rfe", 2);
    let mut s = h.session().await;
    h.sync_folder_list(&mut s).await;
    complete_sync(&h, &mut s, "INBOX", 100).await;
    complete_sync(&h, &mut s, "Entw&APw-rfe", 100).await;
    let inbox = h.folder("INBOX");
    let drafts = h.folder("Entw&APw-rfe");
    let delete = h
        .store
        .ops_enqueue(
            h.account.id,
            &OpPayload::Delete {
                folder_id: inbox.id,
                uids: vec![1],
            },
            Actor::User,
        )
        .unwrap();
    let delete_draft = h
        .store
        .ops_enqueue(
            h.account.id,
            &OpPayload::DeleteDraft {
                folder_id: drafts.id,
                uid: draft_uids[0],
            },
            Actor::User,
        )
        .unwrap();

    h.server.expunge_uid("INBOX", 1);
    h.server.renumber("INBOX");
    h.server.expunge_uid("Entw&APw-rfe", draft_uids[0]);
    h.server.renumber("Entw&APw-rfe");
    sync_folder(&h.cx(), &mut s, &inbox, 100, &[])
        .await
        .unwrap();
    sync_folder(&h.cx(), &mut s, &drafts, 100, &[])
        .await
        .unwrap();

    for id in [delete, delete_draft] {
        let op = h.store.op_get(id).unwrap();
        assert_eq!(op.status, OpStatus::Failed);
        assert!(op.error.unwrap().contains("UIDs wurden neu vergeben"));
    }
    assert_eq!(h.server.uids("INBOX"), vec![1]);
    assert_eq!(h.server.uids("Entw&APw-rfe"), vec![1]);
    assert!(h.store.ops_claim_next(h.account.id).unwrap().is_none());
}

#[tokio::test]
async fn id_based_flag_ops_wait_until_uid_generation_is_checked() {
    let h = Harness::new(ALL_CAPS);
    h.deliver_many("INBOX", 2);
    let mut s = h.session().await;
    h.sync_folder_list(&mut s).await;
    complete_sync(&h, &mut s, "INBOX", 100).await;
    let message = h.message_for("INBOX", 1);
    h.store
        .apply_thread_action(&[message.thread_id], &ThreadAction::MarkRead, Actor::User)
        .unwrap();
    h.server.expunge_uid("INBOX", 1);
    h.server.renumber("INBOX");

    let ran = drain(&h, &mut s).await;
    assert!(ran[0].is_err());
    assert_eq!(h.store.ops_claim_next(h.account.id).unwrap(), None);
    assert!(!h.server.message("INBOX", 1).unwrap().flags.seen);
}
