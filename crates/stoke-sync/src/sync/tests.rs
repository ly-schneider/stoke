//! The sync algorithm against the fake server.

use std::collections::HashSet;

use stoke_core::types::{Actor, ComposeMode, DraftInput, FolderRole, ThreadAction};
use stoke_core::{OpKind, OpPayload};

use super::body::{fetch_attachment, fetch_body};
use super::folder::{backfill, sync_folder};
use super::ops::{Executed, OpEnv, execute};
use crate::error::Error;
use crate::imap::ImapSession;
use crate::imap::fake::{ALL_CAPS, FakeSession, PASSWORD};
use crate::mime::fixtures::{NESTED, simple};
use crate::secrets::Secret;
use crate::testutil::{FakeMailer, Harness};

const NO_EXTENSIONS: &[&str] = &["IMAP4rev1"];

async fn first_sync(h: &Harness, s: &mut FakeSession, path: &str) {
    let f = h.folder(path);
    let mut r = sync_folder(&h.cx(), s, &f, 10_000, &[]).await.unwrap();
    while !r.backfill.is_empty() {
        backfill(&h.cx(), s, &f, &mut r.backfill).await.unwrap();
    }
}

/// Claims and runs every due op like the worker does; returns what ran.
async fn drain(
    h: &Harness,
    s: &mut FakeSession,
    mailer: &FakeMailer,
) -> Vec<(OpKind, Result<Executed, String>)> {
    let password = Secret::new(PASSWORD);
    let cache = tempfile::tempdir().unwrap();
    let cx = h.cx();
    let env = OpEnv {
        cx: &cx,
        mailer,
        account: &h.account,
        password: &password,
        cache_dir: cache.path(),
    };
    let mut ran = Vec::new();
    while let Some(op) = h.store.ops_claim_next(h.account.id).unwrap() {
        match execute(&env, s, &op).await {
            Ok(done) => {
                h.store.ops_mark_done(op.id, &done.result).unwrap();
                ran.push((op.kind(), Ok(done)));
            }
            Err(e) => {
                h.store
                    .ops_mark_failed(op.id, &e.to_string(), e.is_permanent())
                    .unwrap();
                ran.push((op.kind(), Err(e.to_string())));
                if e.is_connection() {
                    break;
                }
            }
        }
    }
    ran
}

#[tokio::test]
async fn first_sync_fetches_newest_window_then_backfills() {
    let h = Harness::new(ALL_CAPS);
    let uids = h.deliver_many("INBOX", 250);
    let mut s = h.session().await;
    let folders = h.sync_folder_list(&mut s).await;
    assert_eq!(folders.len(), 7);
    let inbox = h.folder("INBOX");
    assert_eq!(inbox.role, FolderRole::Inbox);
    assert_eq!(h.folder("Entw&APw-rfe").name, "Entwürfe");
    let mut events = h.events.subscribe();

    let mut r = sync_folder(&h.cx(), &mut s, &inbox, 100, &[])
        .await
        .unwrap();
    assert!(r.first_sync);
    assert!(r.arrived.is_empty(), "nothing is new on a first sync");
    assert_eq!(r.inserted.len(), 100);
    let local = h.store.folder_uids(inbox.id).unwrap();
    assert_eq!(local, uids[150..].to_vec(), "the newest 100 first");
    assert_eq!(r.backfill.len(), 150);
    assert_eq!(r.backfill[0], 150, "back-fill goes newest first");
    assert!(matches!(
        events.try_recv(),
        Ok(crate::events::SyncEvent::MailChanged { .. })
    ));
    let state = h.store.folder_sync_state(inbox.id).unwrap();
    assert_eq!(state.uidvalidity, Some(1000));
    assert_eq!(state.uidnext, Some(251));

    let mut rounds = 0;
    while !r.backfill.is_empty() {
        let n = backfill(&h.cx(), &mut s, &inbox, &mut r.backfill)
            .await
            .unwrap();
        assert_eq!(n, 50);
        rounds += 1;
    }
    assert_eq!(rounds, 3);
    assert_eq!(h.store.folder_uids(inbox.id).unwrap(), uids);
    let rec = h.message_for("INBOX", 7);
    assert_eq!(rec.subject, "Nachricht 7");
    assert_eq!(rec.message_id_header.as_deref(), Some("m7@example.org"));

    // A later sync with nothing new costs no fetch.
    let calls = h.server.state().fetch_calls;
    let r = sync_folder(&h.cx(), &mut s, &inbox, 100, &[])
        .await
        .unwrap();
    assert!(r.inserted.is_empty() && r.backfill.is_empty());
    assert_eq!(h.server.state().fetch_calls, calls);
}

#[tokio::test]
async fn restart_in_the_middle_of_backfill_finds_the_gap() {
    let h = Harness::new(ALL_CAPS);
    let uids = h.deliver_many("INBOX", 120);
    let mut s = h.session().await;
    h.sync_folder_list(&mut s).await;
    let inbox = h.folder("INBOX");
    let r = sync_folder(&h.cx(), &mut s, &inbox, 100, &[])
        .await
        .unwrap();
    assert_eq!(r.backfill.len(), 20);
    // The app quits: the in-memory queue is gone.
    let mut s = h.session().await;
    let r = sync_folder(&h.cx(), &mut s, &inbox, 5, &[]).await.unwrap();
    assert!(!r.first_sync);
    assert!(r.arrived.is_empty(), "old mail is no arrival");
    assert_eq!(r.backfill.len(), 15);
    let mut q = r.backfill;
    while !q.is_empty() {
        backfill(&h.cx(), &mut s, &inbox, &mut q).await.unwrap();
    }
    assert_eq!(h.store.folder_uids(inbox.id).unwrap(), uids);
}

#[tokio::test]
async fn new_mail_is_reported_as_arrival() {
    let h = Harness::new(ALL_CAPS);
    h.deliver_many("INBOX", 5);
    let mut s = h.session().await;
    h.sync_folder_list(&mut s).await;
    first_sync(&h, &mut s, "INBOX").await;
    let inbox = h.folder("INBOX");
    let a = h.server.deliver(
        "INBOX",
        &simple(
            "neu-1@example.org",
            "Neu 1",
            "carla@example.org",
            "1 Dec 2026 08:00:00 +0100",
        ),
    );
    let b = h.server.deliver(
        "INBOX",
        &simple(
            "neu-2@example.org",
            "Neu 2",
            "carla@example.org",
            "1 Dec 2026 09:00:00 +0100",
        ),
    );
    let r = sync_folder(&h.cx(), &mut s, &inbox, 100, &[])
        .await
        .unwrap();
    assert_eq!(r.arrived.len(), 2);
    let ids: HashSet<_> = r.arrived.iter().copied().collect();
    assert!(ids.contains(&h.message_for("INBOX", a).id));
    assert!(ids.contains(&h.message_for("INBOX", b).id));
    assert_eq!(h.store.folder_uids(inbox.id).unwrap().len(), 7);
}

#[tokio::test]
async fn mail_a_lagging_search_misses_is_still_reported_as_new() {
    let h = Harness::new(ALL_CAPS);
    h.deliver_many("INBOX", 2);
    let mut s = h.session().await;
    h.sync_folder_list(&mut s).await;
    first_sync(&h, &mut s, "INBOX").await;
    let inbox = h.folder("INBOX");
    let uid = h.server.deliver(
        "INBOX",
        &simple(
            "spaet@example.org",
            "Spät",
            "carla@example.org",
            "1 Dec 2026 08:00:00 +0100",
        ),
    );
    h.server.state().hidden_from_search = vec![uid];
    let r = sync_folder(&h.cx(), &mut s, &inbox, 100, &[])
        .await
        .unwrap();
    assert!(r.arrived.is_empty(), "not visible yet");
    assert_eq!(
        h.store.folder_sync_state(inbox.id).unwrap().uidnext,
        Some(uid),
        "UIDNEXT held back"
    );
    h.server.state().hidden_from_search.clear();
    let r = sync_folder(&h.cx(), &mut s, &inbox, 100, &[])
        .await
        .unwrap();
    assert_eq!(r.arrived, vec![h.message_for("INBOX", uid).id]);
    assert_eq!(
        h.store.folder_sync_state(inbox.id).unwrap().uidnext,
        Some(uid + 1)
    );
}

#[tokio::test]
async fn deletions_on_the_server_are_mirrored() {
    for caps in [ALL_CAPS, NO_EXTENSIONS] {
        let h = Harness::new(caps);
        let uids = h.deliver_many("INBOX", 6);
        let mut s = h.session().await;
        h.sync_folder_list(&mut s).await;
        first_sync(&h, &mut s, "INBOX").await;
        let inbox = h.folder("INBOX");
        h.server.expunge_uid("INBOX", uids[1]);
        h.server.expunge_uid("INBOX", uids[4]);
        // Flagged \Deleted by another client but not expunged yet.
        h.server.set_flags("INBOX", uids[0], |_| {});
        h.server
            .state()
            .folders
            .get_mut("INBOX")
            .unwrap()
            .messages
            .get_mut(&uids[0])
            .unwrap()
            .deleted = true;
        sync_folder(&h.cx(), &mut s, &inbox, 100, &[])
            .await
            .unwrap();
        assert_eq!(
            h.store.folder_uids(inbox.id).unwrap(),
            vec![uids[2], uids[3], uids[5]],
            "caps {caps:?}"
        );
    }
}

#[tokio::test]
async fn flag_changes_with_and_without_condstore() {
    for caps in [ALL_CAPS, NO_EXTENSIONS] {
        let h = Harness::new(caps);
        let uids = h.deliver_many("INBOX", 3);
        let mut s = h.session().await;
        h.sync_folder_list(&mut s).await;
        first_sync(&h, &mut s, "INBOX").await;
        let inbox = h.folder("INBOX");
        assert!(!h.message_for("INBOX", uids[0]).flags.seen);
        h.server.set_flags("INBOX", uids[0], |f| f.seen = true);
        h.server.set_flags("INBOX", uids[2], |f| f.starred = true);
        sync_folder(&h.cx(), &mut s, &inbox, 100, &[])
            .await
            .unwrap();
        assert!(h.message_for("INBOX", uids[0]).flags.seen, "caps {caps:?}");
        assert!(
            h.message_for("INBOX", uids[2]).flags.starred,
            "caps {caps:?}"
        );
        assert!(!h.message_for("INBOX", uids[1]).flags.seen);
    }
}

#[tokio::test]
async fn pending_local_change_beats_stale_server_flags() {
    let h = Harness::new(ALL_CAPS);
    let uids = h.deliver_many("INBOX", 1);
    let mut s = h.session().await;
    h.sync_folder_list(&mut s).await;
    first_sync(&h, &mut s, "INBOX").await;
    let rec = h.message_for("INBOX", uids[0]);
    h.store
        .apply_thread_action(&[rec.thread_id], &ThreadAction::MarkRead, Actor::User)
        .unwrap();
    // Another flag changes on the server before our op ran.
    h.server.set_flags("INBOX", uids[0], |f| f.starred = true);
    sync_folder(&h.cx(), &mut s, &h.folder("INBOX"), 100, &[])
        .await
        .unwrap();
    let now = h.message_for("INBOX", uids[0]);
    assert!(now.flags.seen, "local markRead survives");
    assert!(now.flags.starred, "server change arrives");
}

#[tokio::test]
async fn uidvalidity_change_refetches_without_duplicates() {
    let h = Harness::new(ALL_CAPS);
    h.deliver_many("INBOX", 4);
    let mut s = h.session().await;
    h.sync_folder_list(&mut s).await;
    first_sync(&h, &mut s, "INBOX").await;
    let inbox = h.folder("INBOX");
    h.server.expunge_uid("INBOX", 1);
    h.server.renumber("INBOX");
    let r = sync_folder(&h.cx(), &mut s, &inbox, 100, &[])
        .await
        .unwrap();
    assert!(r.reset && r.first_sync);
    assert!(r.arrived.is_empty());
    assert_eq!(h.store.folder_uids(inbox.id).unwrap(), vec![1, 2, 3]);
    assert_eq!(h.store.folder_get(inbox.id).unwrap().total_count, 3);
    assert_eq!(
        h.store.folder_sync_state(inbox.id).unwrap().uidvalidity,
        Some(1001)
    );
    assert_eq!(h.message_for("INBOX", 1).subject, "Nachricht 2");
}

#[tokio::test]
async fn reused_uidvalidity_is_caught_by_uidnext_going_back() {
    let h = Harness::new(ALL_CAPS);
    h.deliver_many("INBOX", 4);
    let mut s = h.session().await;
    h.sync_folder_list(&mut s).await;
    first_sync(&h, &mut s, "INBOX").await;
    let inbox = h.folder("INBOX");
    h.server.expunge_uid("INBOX", 1);
    h.server.expunge_uid("INBOX", 2);
    h.server.renumber_keeping_uidvalidity("INBOX");
    let r = sync_folder(&h.cx(), &mut s, &inbox, 100, &[])
        .await
        .unwrap();
    assert!(r.reset);
    assert_eq!(h.store.folder_uids(inbox.id).unwrap(), vec![1, 2]);
    assert_eq!(
        h.message_for("INBOX", 1).subject,
        "Nachricht 3",
        "not the old uid 1"
    );
}

#[tokio::test]
async fn connection_loss_in_the_middle_of_a_batch_loses_nothing() {
    let h = Harness::new(ALL_CAPS);
    let uids = h.deliver_many("INBOX", 230);
    let mut s = h.session().await;
    h.sync_folder_list(&mut s).await;
    let inbox = h.folder("INBOX");
    // The second FETCH of the first window dies.
    h.server.state().fail_fetch_after = Some(1);
    let err = sync_folder(&h.cx(), &mut s, &inbox, 100, &[])
        .await
        .unwrap_err();
    assert!(err.is_connection());
    assert_eq!(
        h.store.folder_uids(inbox.id).unwrap().len(),
        50,
        "first batch kept"
    );
    assert!(s.noop().await.is_err(), "session is dead");

    let mut s = h.session().await;
    let mut r = sync_folder(&h.cx(), &mut s, &inbox, 100, &[])
        .await
        .unwrap();
    assert!(
        r.first_sync,
        "no state was saved, so it is still the first sync"
    );
    let calls = h.server.state().fetch_calls;
    h.server.state().fail_fetch_after = Some(calls);
    let err = backfill(&h.cx(), &mut s, &inbox, &mut r.backfill)
        .await
        .unwrap_err();
    assert!(err.is_connection());
    assert_eq!(r.backfill.len(), 80, "the failed batch stays queued");
    let mut s = h.session().await;
    while !r.backfill.is_empty() {
        backfill(&h.cx(), &mut s, &inbox, &mut r.backfill)
            .await
            .unwrap();
    }
    let local = h.store.folder_uids(inbox.id).unwrap();
    assert_eq!(local, uids);
    assert_eq!(h.store.folder_get(inbox.id).unwrap().total_count, 230);
}

#[tokio::test]
async fn set_flags_op_reaches_the_server() {
    let h = Harness::new(ALL_CAPS);
    let uids = h.deliver_many("INBOX", 2);
    let mut s = h.session().await;
    h.sync_folder_list(&mut s).await;
    first_sync(&h, &mut s, "INBOX").await;
    let t = h.message_for("INBOX", uids[1]).thread_id;
    h.store
        .apply_thread_action(&[t], &ThreadAction::MarkRead, Actor::User)
        .unwrap();
    h.store
        .apply_thread_action(&[t], &ThreadAction::Star, Actor::User)
        .unwrap();
    let ran = drain(&h, &mut s, &FakeMailer::default()).await;
    assert_eq!(ran.len(), 2);
    assert!(ran.iter().all(|(_, r)| r.is_ok()));
    let m = h.server.message("INBOX", uids[1]).unwrap();
    assert!(m.flags.seen && m.flags.starred);
    assert!(!h.server.message("INBOX", uids[0]).unwrap().flags.seen);
}

#[tokio::test]
async fn move_with_move_and_uidplus_records_new_uid() {
    let h = Harness::new(ALL_CAPS);
    let uids = h.deliver_many("INBOX", 2);
    let mut s = h.session().await;
    h.sync_folder_list(&mut s).await;
    first_sync(&h, &mut s, "INBOX").await;
    let rec = h.message_for("INBOX", uids[0]);
    h.store
        .apply_thread_action(&[rec.thread_id], &ThreadAction::Archive, Actor::User)
        .unwrap();
    let ran = drain(&h, &mut s, &FakeMailer::default()).await;
    let Ok(done) = &ran[0].1 else {
        panic!("{ran:?}")
    };
    assert!(done.sync_folders.is_empty());
    assert_eq!(h.server.uids("INBOX"), vec![uids[1]]);
    assert_eq!(h.server.uids("Archiv"), vec![1]);
    assert!(h.server.log().iter().any(|l| l.starts_with("MOVE INBOX")));
    let loc = &h.store.message_locations(&[rec.id]).unwrap()[0];
    assert_eq!((loc.folder_id, loc.uid), (h.folder("Archiv").id, Some(1)));
    // The next sync of the archive knows the message already.
    let r = sync_folder(&h.cx(), &mut s, &h.folder("Archiv"), 100, &[])
        .await
        .unwrap();
    assert!(r.inserted.is_empty());
}

#[tokio::test]
async fn move_without_move_or_uidplus_uses_copy_and_adopts_later() {
    let h = Harness::new(NO_EXTENSIONS);
    let uids = h.deliver_many("INBOX", 2);
    let mut s = h.session().await;
    h.sync_folder_list(&mut s).await;
    first_sync(&h, &mut s, "INBOX").await;
    first_sync(&h, &mut s, "Archiv").await;
    let rec = h.message_for("INBOX", uids[0]);
    h.store
        .apply_thread_action(&[rec.thread_id], &ThreadAction::Archive, Actor::User)
        .unwrap();
    let ran = drain(&h, &mut s, &FakeMailer::default()).await;
    let Ok(done) = &ran[0].1 else {
        panic!("{ran:?}")
    };
    let archive = h.folder("Archiv");
    assert_eq!(done.sync_folders, vec![archive.id]);
    let log = h.server.log();
    assert!(log.iter().any(|l| l.starts_with("COPY INBOX")));
    assert!(log.iter().any(|l| l.contains("+[Deleted]")));
    assert!(!log.iter().any(|l| l.starts_with("EXPUNGE")), "{log:?}");
    assert!(!log.iter().any(|l| l.starts_with("MOVE")));
    assert_eq!(h.server.uids("INBOX"), uids);
    assert!(h.server.message("INBOX", uids[0]).unwrap().deleted);
    assert!(!h.server.message("INBOX", uids[1]).unwrap().deleted);
    assert_eq!(h.server.uids("Archiv"), vec![1]);
    let loc = &h.store.message_locations(&[rec.id]).unwrap()[0];
    assert_eq!((loc.folder_id, loc.uid), (archive.id, None));

    let r = sync_folder(&h.cx(), &mut s, &archive, 100, &[])
        .await
        .unwrap();
    assert!(r.inserted.is_empty(), "adopted, not duplicated");
    assert!(r.arrived.is_empty());
    let loc = &h.store.message_locations(&[rec.id]).unwrap()[0];
    assert_eq!(loc.uid, Some(1));
}

#[tokio::test]
async fn flag_op_after_move_without_uid_finds_the_message() {
    let h = Harness::new(NO_EXTENSIONS);
    let uids = h.deliver_many("INBOX", 1);
    let mut s = h.session().await;
    h.sync_folder_list(&mut s).await;
    first_sync(&h, &mut s, "INBOX").await;
    first_sync(&h, &mut s, "Archiv").await;
    let rec = h.message_for("INBOX", uids[0]);
    h.store
        .apply_thread_action(&[rec.thread_id], &ThreadAction::Archive, Actor::User)
        .unwrap();
    drain(&h, &mut s, &FakeMailer::default()).await;
    h.store
        .apply_thread_action(&[rec.thread_id], &ThreadAction::Star, Actor::User)
        .unwrap();
    let ran = drain(&h, &mut s, &FakeMailer::default()).await;
    assert!(ran[0].1.is_ok());
    assert!(h.server.message("Archiv", 1).unwrap().flags.starred);
}

#[tokio::test]
async fn delete_forever_expunges_on_the_server() {
    let h = Harness::new(ALL_CAPS);
    let uids = h.deliver_many("INBOX", 2);
    let mut s = h.session().await;
    h.sync_folder_list(&mut s).await;
    first_sync(&h, &mut s, "INBOX").await;
    let rec = h.message_for("INBOX", uids[0]);
    h.store
        .apply_thread_action(&[rec.thread_id], &ThreadAction::Trash, Actor::User)
        .unwrap();
    drain(&h, &mut s, &FakeMailer::default()).await;
    assert_eq!(h.server.uids("Papierkorb"), vec![1]);
    h.store
        .threads_delete_forever(&[rec.thread_id], Actor::User)
        .unwrap();
    let ran = drain(&h, &mut s, &FakeMailer::default()).await;
    assert_eq!(ran[0].0, OpKind::Delete);
    assert!(h.server.uids("Papierkorb").is_empty());
    assert!(
        h.server
            .log()
            .iter()
            .any(|l| l.starts_with("UID EXPUNGE Papierkorb"))
    );
}

#[tokio::test]
async fn delete_forever_on_legacy_server_marks_only_the_selected_message() {
    let h = Harness::new(NO_EXTENSIONS);
    let uids = h.deliver_many("Papierkorb", 2);
    h.server.set_deleted("Papierkorb", uids[1], true);
    let mut s = h.session().await;
    h.sync_folder_list(&mut s).await;
    first_sync(&h, &mut s, "Papierkorb").await;
    let rec = h.message_for("Papierkorb", uids[0]);
    h.store
        .threads_delete_forever(&[rec.thread_id], Actor::User)
        .unwrap();

    let ran = drain(&h, &mut s, &FakeMailer::default()).await;

    assert_eq!(ran[0].0, OpKind::Delete);
    let Err(error) = &ran[0].1 else {
        panic!("legacy server reported permanent delete as successful: {ran:?}");
    };
    assert!(
        error.contains("kein gezieltes endgültiges Löschen"),
        "{error}"
    );
    assert_eq!(h.server.uids("Papierkorb"), uids);
    assert!(h.server.message("Papierkorb", uids[0]).unwrap().deleted);
    assert!(h.server.message("Papierkorb", uids[1]).unwrap().deleted);
    assert!(
        !h.server
            .log()
            .iter()
            .any(|line| line.starts_with("EXPUNGE")),
        "{:?}",
        h.server.log()
    );
}

async fn draft_with(h: &Harness, subject: &str) -> i64 {
    let d = h
        .store
        .draft_create(ComposeMode::New, Some(h.account.id), None, Actor::User)
        .unwrap();
    h.store
        .draft_save(
            &DraftInput {
                id: d.id,
                account_id: h.account.id,
                to: vec![stoke_core::types::Address::new(
                    Some("Jürg Müller"),
                    "juerg@example.org",
                )],
                cc: vec![],
                bcc: vec![stoke_core::types::Address::new(None, "archiv@example.net")],
                subject: subject.into(),
                body_html: "<p>Grüezi Jürg</p>".into(),
            },
            Actor::User,
        )
        .unwrap();
    d.id
}

#[tokio::test]
async fn drafts_are_appended_and_replaced() {
    for caps in [ALL_CAPS, NO_EXTENSIONS] {
        let h = Harness::new(caps);
        let mut s = h.session().await;
        h.sync_folder_list(&mut s).await;
        first_sync(&h, &mut s, "Entw&APw-rfe").await;
        let id = draft_with(&h, "Offerte").await;
        let ran = drain(&h, &mut s, &FakeMailer::default()).await;
        assert_eq!(ran.len(), 1, "caps {caps:?}");
        let Ok(done) = &ran[0].1 else {
            panic!("{ran:?}")
        };
        assert_eq!(done.result.appended_uid, Some(1), "caps {caps:?}");
        let rec = h.store.draft_record(id).unwrap();
        assert_eq!(rec.server_copy.and_then(|c| c.uid), Some(1));
        assert!(!rec.dirty);
        let raw = String::from_utf8(h.server.message("Entw&APw-rfe", 1).unwrap().raw).unwrap();
        assert!(raw.contains(&format!("Message-ID: <{}>", rec.message_id_header)));
        assert!(raw.contains("Bcc: archiv@example.net"));
        assert!(h.server.message("Entw&APw-rfe", 1).unwrap().flags.draft);

        let input = DraftInput {
            id,
            account_id: h.account.id,
            to: rec.draft.to.clone(),
            cc: vec![],
            bcc: vec![],
            subject: "Offerte v2".into(),
            body_html: rec.draft.body_html.clone(),
        };
        h.store.draft_save(&input, Actor::User).unwrap();
        let ran = drain(&h, &mut s, &FakeMailer::default()).await;
        let kinds: Vec<OpKind> = ran.iter().map(|(k, _)| *k).collect();
        assert_eq!(
            kinds,
            vec![OpKind::AppendDraft, OpKind::DeleteDraft],
            "caps {caps:?}"
        );
        let draft_uids = h.server.uids("Entw&APw-rfe");
        if caps == NO_EXTENSIONS {
            assert_eq!(draft_uids, vec![1, 2], "old copy retained, caps {caps:?}");
            assert!(h.server.message("Entw&APw-rfe", 1).unwrap().deleted);
        } else {
            assert_eq!(draft_uids, vec![2], "old copy gone, caps {caps:?}");
        }
        assert_eq!(h.store.drafts_list(None).unwrap().len(), 1);
    }
}

#[tokio::test]
async fn send_goes_out_once_and_files_a_copy() {
    let h = Harness::new(ALL_CAPS);
    let uid = h.server.deliver(
        "INBOX",
        &simple(
            "frage@example.org",
            "Frage",
            "Jürg <juerg@example.org>",
            "1 Dec 2026 08:00:00 +0100",
        ),
    );
    let mut s = h.session().await;
    h.sync_folder_list(&mut s).await;
    first_sync(&h, &mut s, "INBOX").await;
    let source = h.message_for("INBOX", uid);
    let d = h
        .store
        .draft_create(ComposeMode::Reply, None, Some(source.id), Actor::User)
        .unwrap();
    let input = DraftInput {
        id: d.id,
        account_id: d.account_id,
        to: d.to.clone(),
        cc: vec![],
        bcc: vec![stoke_core::types::Address::new(None, "archiv@example.net")],
        subject: d.subject.clone(),
        body_html: "<p>Ja, gerne.</p>".into(),
    };
    h.store.draft_save(&input, Actor::User).unwrap();
    h.store.ops_enqueue_send(d.id, None).unwrap();
    let mailer = FakeMailer::default();
    let ran = drain(&h, &mut s, &mailer).await;
    let kinds: Vec<OpKind> = ran.iter().map(|(k, _)| *k).collect();
    assert!(kinds.contains(&OpKind::Send), "{kinds:?}");
    assert!(ran.iter().all(|(_, r)| r.is_ok()), "{ran:?}");

    let sent = mailer.sent();
    assert_eq!(sent.len(), 1);
    let (env, raw) = &sent[0];
    assert_eq!(env.from, "acc@example.org");
    assert_eq!(
        env.recipients,
        vec!["juerg@example.org", "archiv@example.net"]
    );
    let raw = String::from_utf8_lossy(raw);
    assert!(!raw.contains("Bcc:"), "no Bcc over SMTP");
    assert!(raw.contains("In-Reply-To: <frage@example.org>"));

    let copy = h.server.message("Gesendet", 1).expect("copy in Sent");
    assert!(copy.flags.seen);
    assert!(String::from_utf8_lossy(&copy.raw).contains("Bcc: archiv@example.net"));
    assert!(h.store.draft_get(d.id).is_err(), "draft is gone");
    assert!(h.server.message("INBOX", uid).unwrap().flags.answered);
    assert!(
        h.server.uids("Entw&APw-rfe").is_empty(),
        "draft copy deleted"
    );
    let sent_folder = h.folder("Gesendet");
    assert_eq!(h.store.folder_uids(sent_folder.id).unwrap(), vec![1]);
}

#[tokio::test]
async fn rejected_send_rolls_back_and_keeps_the_draft() {
    let h = Harness::new(ALL_CAPS);
    let mut s = h.session().await;
    h.sync_folder_list(&mut s).await;
    let id = draft_with(&h, "Bewerbung").await;
    drain(&h, &mut s, &FakeMailer::default()).await;
    h.store.ops_enqueue_send(id, Some(0)).unwrap();
    let mailer = FakeMailer::default();
    *mailer.reject.lock().unwrap() = Some("550 Mailbox unavailable".into());
    let ran = drain(&h, &mut s, &mailer).await;
    assert_eq!(ran.len(), 1);
    assert!(ran[0].1.is_err());
    let op = h.store.ops_list(Some(h.account.id), None, 10).unwrap();
    let failed = op
        .iter()
        .find(|o| o.kind() == OpKind::Send)
        .expect("send op retained for its failure reason");
    assert_eq!(failed.status, stoke_core::OpStatus::Failed);
    assert!(
        failed
            .error
            .as_deref()
            .unwrap()
            .contains("550 Mailbox unavailable")
    );
    let draft = h.store.draft_get(id).unwrap();
    assert_eq!(draft.send_at, None);
    assert_eq!(draft.subject, "Bewerbung");
    h.store
        .draft_save(
            &DraftInput {
                id,
                account_id: draft.account_id,
                to: draft.to,
                cc: draft.cc,
                bcc: draft.bcc,
                subject: "Bewerbung aktualisiert".into(),
                body_html: draft.body_html,
            },
            stoke_core::types::Actor::User,
        )
        .unwrap();
    assert_eq!(
        h.store.draft_get(id).unwrap().subject,
        "Bewerbung aktualisiert"
    );
    assert!(
        mailer.sent().is_empty(),
        "a refusal delivered to no recipients"
    );
    assert!(h.server.uids("Gesendet").is_empty());
}

#[tokio::test]
async fn a_send_marker_prevents_a_second_smtp_delivery() {
    let h = Harness::new(ALL_CAPS);
    let mut s = h.session().await;
    h.sync_folder_list(&mut s).await;
    let id = draft_with(&h, "Einmal").await;
    drain(&h, &mut s, &FakeMailer::default()).await;
    let op_id = h.store.ops_enqueue_send(id, None).unwrap();
    let op = h.store.ops_claim_next(h.account.id).unwrap().unwrap();
    assert_eq!(op.id, op_id);
    let cache = tempfile::tempdir().unwrap();
    let marker = super::ops::sent_marker(cache.path(), op_id, op.created_at);
    std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
    std::fs::write(
        &marker,
        b"Message-ID: <x@example.org>\r\n\r\nschon gesendet\r\n",
    )
    .unwrap();
    let mailer = FakeMailer::default();
    let password = Secret::new(PASSWORD);
    let cx = h.cx();
    let env = OpEnv {
        cx: &cx,
        mailer: &mailer,
        account: &h.account,
        password: &password,
        cache_dir: cache.path(),
    };
    let done = execute(&env, &mut s, &op).await.unwrap();
    assert!(mailer.sent().is_empty(), "not sent again");
    assert_eq!(done.sent_draft, Some((id, Vec::new())));
    assert_eq!(done.sent_marker.as_deref(), Some(marker.as_path()));
    assert_eq!(h.server.uids("Gesendet"), vec![1]);
}

#[tokio::test]
async fn a_stale_marker_for_a_reused_op_id_does_not_block_a_new_send() {
    let h = Harness::new(ALL_CAPS);
    let mut s = h.session().await;
    h.sync_folder_list(&mut s).await;
    let id = draft_with(&h, "Neuer Vorgang").await;
    drain(&h, &mut s, &FakeMailer::default()).await;
    let op_id = h.store.ops_enqueue_send(id, None).unwrap();
    let op = h.store.ops_claim_next(h.account.id).unwrap().unwrap();
    assert_eq!(op.id, op_id);
    let cache = tempfile::tempdir().unwrap();
    let stale = super::ops::sent_marker(cache.path(), op_id, op.created_at - 1);
    std::fs::create_dir_all(stale.parent().unwrap()).unwrap();
    std::fs::write(stale, b"old send marker").unwrap();
    let mailer = FakeMailer::default();
    let password = Secret::new(PASSWORD);
    let cx = h.cx();
    let env = OpEnv {
        cx: &cx,
        mailer: &mailer,
        account: &h.account,
        password: &password,
        cache_dir: cache.path(),
    };
    let done = execute(&env, &mut s, &op).await.unwrap();
    assert_eq!(mailer.sent().len(), 1);
    assert_eq!(done.sent_draft.as_ref().map(|(draft, _)| *draft), Some(id));
}

#[tokio::test]
async fn a_legacy_sent_marker_for_the_same_message_is_filed_without_resending() {
    let h = Harness::new(ALL_CAPS);
    let mut s = h.session().await;
    h.sync_folder_list(&mut s).await;
    let id = draft_with(&h, "Legacy").await;
    drain(&h, &mut s, &FakeMailer::default()).await;
    let op_id = h.store.ops_enqueue_send(id, None).unwrap();
    let op = h.store.ops_claim_next(h.account.id).unwrap().unwrap();
    assert_eq!(op.id, op_id);
    let cache = tempfile::tempdir().unwrap();
    let rec = h.store.draft_record(id).unwrap();
    let legacy = cache.path().join("outbox").join(format!("op-{op_id}.eml"));
    std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
    std::fs::write(
        &legacy,
        format!(
            "From: acc@example.org\r\nTo: juerg@example.org\r\nMessage-ID: <{}>\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nGrüezi\r\n",
            rec.message_id_header
        ),
    )
    .unwrap();
    let mailer = FakeMailer::default();
    let password = Secret::new(PASSWORD);
    let cx = h.cx();
    let env = OpEnv {
        cx: &cx,
        mailer: &mailer,
        account: &h.account,
        password: &password,
        cache_dir: cache.path(),
    };
    let done = execute(&env, &mut s, &op).await.unwrap();
    assert!(
        mailer.sent().is_empty(),
        "the old accepted send is not repeated"
    );
    assert_eq!(done.sent_draft.as_ref().map(|(draft, _)| *draft), Some(id));
    assert_eq!(done.sent_marker.as_deref(), Some(legacy.as_path()));
}

#[tokio::test]
async fn a_lost_answer_after_the_handover_is_never_retried() {
    let h = Harness::new(ALL_CAPS);
    let mut s = h.session().await;
    h.sync_folder_list(&mut s).await;
    let id = draft_with(&h, "Vielleicht").await;
    drain(&h, &mut s, &FakeMailer::default()).await;
    h.store.ops_enqueue_send(id, None).unwrap();
    let mailer = FakeMailer::default();
    *mailer.lose_answer.lock().unwrap() = true;
    let ran = drain(&h, &mut s, &mailer).await;
    assert_eq!(ran.len(), 1, "one attempt, no retry: {ran:?}");
    let err = ran[0].1.as_ref().unwrap_err();
    assert!(err.contains("unklar"), "{err}");
    assert_eq!(mailer.sent().len(), 1);
    let op = h.store.ops_list(Some(h.account.id), None, 10).unwrap();
    assert!(
        op.iter()
            .any(|o| o.kind() == OpKind::Send && o.status == stoke_core::OpStatus::Failed)
    );
    let failed = op.iter().find(|o| o.kind() == OpKind::Send).unwrap();
    assert!(failed.error.as_deref().unwrap().contains("unklar"));
    assert_eq!(
        h.store.draft_get(id).unwrap().send_at,
        None,
        "back in Drafts"
    );
    assert!(h.server.uids("Gesendet").is_empty());
    let ran_again = drain(&h, &mut s, &mailer).await;
    assert!(ran_again.is_empty(), "the permanent failure is not retried");
    assert_eq!(
        mailer.sent().len(),
        1,
        "the uncertain handover is not duplicated"
    );
}

#[tokio::test]
async fn a_handover_cut_short_by_a_restart_is_not_sent_again() {
    let h = Harness::new(ALL_CAPS);
    let mut s = h.session().await;
    h.sync_folder_list(&mut s).await;
    let id = draft_with(&h, "Neustart").await;
    drain(&h, &mut s, &FakeMailer::default()).await;
    let op_id = h.store.ops_enqueue_send(id, None).unwrap();
    let op = h.store.ops_claim_next(h.account.id).unwrap().unwrap();
    assert_eq!(op.id, op_id);
    let cache = tempfile::tempdir().unwrap();
    let sending = cache
        .path()
        .join("outbox")
        .join(format!("op-{op_id}.sending"));
    std::fs::create_dir_all(sending.parent().unwrap()).unwrap();
    std::fs::write(&sending, b"").unwrap();
    let mailer = FakeMailer::default();
    let password = Secret::new(PASSWORD);
    let cx = h.cx();
    let env = OpEnv {
        cx: &cx,
        mailer: &mailer,
        account: &h.account,
        password: &password,
        cache_dir: cache.path(),
    };
    let err = execute(&env, &mut s, &op).await.unwrap_err();
    assert!(matches!(err, Error::SendUnclear));
    assert!(err.is_permanent());
    assert!(mailer.sent().is_empty(), "not handed over a second time");
}

#[tokio::test]
async fn a_failed_attempt_before_the_handover_leaves_no_marker() {
    let h = Harness::new(ALL_CAPS);
    let mut s = h.session().await;
    h.sync_folder_list(&mut s).await;
    let id = draft_with(&h, "Abgelehnt").await;
    drain(&h, &mut s, &FakeMailer::default()).await;
    let op_id = h.store.ops_enqueue_send(id, None).unwrap();
    let op = h.store.ops_claim_next(h.account.id).unwrap().unwrap();
    let cache = tempfile::tempdir().unwrap();
    let mailer = FakeMailer::default();
    *mailer.reject.lock().unwrap() = Some("550 Unbekannter Empfänger".into());
    let password = Secret::new(PASSWORD);
    let cx = h.cx();
    let env = OpEnv {
        cx: &cx,
        mailer: &mailer,
        account: &h.account,
        password: &password,
        cache_dir: cache.path(),
    };
    let err = execute(&env, &mut s, &op).await.unwrap_err();
    assert!(
        err.to_string().contains("550 Unbekannter Empfänger"),
        "{err}"
    );
    assert!(!super::ops::sending_marker(cache.path(), op_id, op.created_at).exists());
}

#[tokio::test]
async fn ops_on_a_dead_connection_are_retried() {
    let h = Harness::new(ALL_CAPS);
    let uids = h.deliver_many("INBOX", 1);
    let mut s = h.session().await;
    h.sync_folder_list(&mut s).await;
    first_sync(&h, &mut s, "INBOX").await;
    let rec = h.message_for("INBOX", uids[0]);
    h.store
        .apply_thread_action(&[rec.thread_id], &ThreadAction::Archive, Actor::User)
        .unwrap();
    h.server.state().offline = true;
    let ran = drain(&h, &mut s, &FakeMailer::default()).await;
    assert!(ran[0].1.is_err());
    let op = &h.store.ops_list(Some(h.account.id), None, 10).unwrap()[0];
    assert_eq!(
        op.status,
        stoke_core::OpStatus::Pending,
        "transient: back in the queue"
    );
    assert!(op.not_before.is_some(), "after a backoff");
    assert_eq!(
        h.message_for("INBOX", uids[0]).folder_id,
        h.folder("Archiv").id,
        "not rolled back"
    );
}

#[tokio::test]
async fn move_to_a_vanished_folder_fails_for_good() {
    let h = Harness::new(ALL_CAPS);
    let uids = h.deliver_many("INBOX", 1);
    let mut s = h.session().await;
    h.sync_folder_list(&mut s).await;
    first_sync(&h, &mut s, "INBOX").await;
    let rec = h.message_for("INBOX", uids[0]);
    let projekte = h.folder("Projekte");
    h.store
        .apply_thread_action(
            &[rec.thread_id],
            &ThreadAction::Move {
                folder_id: projekte.id,
            },
            Actor::User,
        )
        .unwrap();
    h.server.state().folders.remove("Projekte");
    let ran = drain(&h, &mut s, &FakeMailer::default()).await;
    let Err(e) = &ran[0].1 else { panic!("{ran:?}") };
    assert!(e.contains("TRYCREATE"), "{e}");
    let loc = &h.store.message_locations(&[rec.id]).unwrap()[0];
    assert_eq!(loc.folder_id, h.folder("INBOX").id);
    assert_eq!(
        h.message_for("INBOX", uids[0]).folder_id,
        h.folder("INBOX").id,
        "rolled back"
    );
}

#[tokio::test]
async fn bodies_small_whole_and_large_by_section() {
    for full_max in [1024 * 1024, 10] {
        let mut h = Harness::new(ALL_CAPS);
        h.config.full_fetch_max = full_max;
        let uid = h.server.deliver("INBOX", NESTED);
        let mut s = h.session().await;
        h.sync_folder_list(&mut s).await;
        first_sync(&h, &mut s, "INBOX").await;
        let rec = h.message_for("INBOX", uid);
        assert!(!rec.body_fetched);
        assert_eq!(rec.attachments.len(), 3);
        assert!(
            h.store
                .thread_summary(rec.thread_id)
                .unwrap()
                .has_attachments
        );
        let loc = h.store.message_locations(&[rec.id]).unwrap().remove(0);
        fetch_body(&h.cx(), &mut s, &loc).await.unwrap();
        let rec = h.store.message_get(rec.id).unwrap();
        assert!(rec.body_fetched);
        assert!(
            rec.html.as_deref().unwrap().contains("Grüessli aus Bern"),
            "max {full_max}"
        );
        assert!(rec.text.as_deref().unwrap().contains("Grüessli aus Bern"));
        assert_eq!(rec.snippet, "Grüessli aus Bern");
        let by_section = h.server.log().iter().any(|l| l.starts_with("SECTION"));
        assert_eq!(by_section, full_max == 10);
    }
}

#[tokio::test]
async fn file_names_mangled_by_the_server_are_read_again() {
    let h = Harness::new(ALL_CAPS);
    h.server.state().mangle_names = true;
    let uid = h.server.deliver("INBOX", NESTED);
    let plain = h.server.deliver(
        "INBOX",
        &simple(
            "p@example.org",
            "Ohne",
            "a@example.org",
            "1 Dec 2026 08:00:00 +0100",
        ),
    );
    let mut s = h.session().await;
    h.sync_folder_list(&mut s).await;
    first_sync(&h, &mut s, "INBOX").await;
    let names: Vec<String> = h
        .message_for("INBOX", uid)
        .attachments
        .iter()
        .map(|a| a.attachment.filename.clone())
        .collect();
    assert_eq!(
        names,
        vec!["logo.png", "Rechnung März 2026.pdf", "Nachricht.eml"]
    );
    let asked: Vec<String> = h
        .server
        .log()
        .into_iter()
        .filter(|l| l.starts_with("PART HEADERS"))
        .collect();
    assert_eq!(
        asked,
        vec![format!("PART HEADERS {uid} [\"2\"]")],
        "only the mangled part, only once"
    );
    assert!(h.message_for("INBOX", plain).attachments.is_empty());
}

#[tokio::test]
async fn attachments_become_files() {
    let h = Harness::new(ALL_CAPS);
    let uid = h.server.deliver("INBOX", NESTED);
    let mut s = h.session().await;
    h.sync_folder_list(&mut s).await;
    first_sync(&h, &mut s, "INBOX").await;
    let rec = h.message_for("INBOX", uid);
    let cache = tempfile::tempdir().unwrap();
    let by_name = |name: &str| {
        rec.attachments
            .iter()
            .find(|a| a.attachment.filename == name)
            .unwrap()
            .clone()
    };
    let pdf = by_name("Rechnung März 2026.pdf");
    let path = fetch_attachment(&h.cx(), &mut s, &pdf, cache.path())
        .await
        .unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"%PDF-1.4 Rechnung");
    #[cfg(target_os = "macos")]
    assert!(xattr::get(&path, "com.apple.quarantine").unwrap().is_some());
    assert!(path.starts_with(cache.path()));
    assert_eq!(
        h.store
            .attachment_get(pdf.attachment.id)
            .unwrap()
            .local_path
            .as_deref(),
        Some(path.to_str().unwrap())
    );
    let logo = h
        .store
        .attachment_by_content_id(rec.id, "logo@stoke.test")
        .unwrap()
        .unwrap();
    assert!(logo.attachment.inline);
    let path = fetch_attachment(&h.cx(), &mut s, &logo, cache.path())
        .await
        .unwrap();
    assert!(std::fs::read(path).unwrap().starts_with(b"\x89PNG"));
    let eml = by_name("Nachricht.eml");
    let path = fetch_attachment(&h.cx(), &mut s, &eml, cache.path())
        .await
        .unwrap();
    let text = String::from_utf8(std::fs::read(path).unwrap()).unwrap();
    assert!(text.contains("Subject: Weitergeleitet"), "{text}");

    h.server.expunge_uid("INBOX", uid);
    let gone = h.store.attachment_get(pdf.attachment.id).unwrap();
    std::fs::remove_file(gone.local_path.as_deref().unwrap()).unwrap();
    let err = fetch_attachment(&h.cx(), &mut s, &gone, cache.path())
        .await
        .unwrap_err();
    assert!(matches!(err, Error::MessageGone), "{err:?}");
}

#[test]
fn every_op_kind_is_handled() {
    // `execute` matches on the payload; this fails when stoke-core adds a kind.
    let all = [
        OpPayload::SetFlags {
            message_ids: vec![],
            add: vec![],
            remove: vec![],
        }
        .kind(),
        OpPayload::Move {
            message_ids: vec![],
            to_folder_id: 0,
        }
        .kind(),
        OpPayload::Delete {
            folder_id: 0,
            uids: vec![],
        }
        .kind(),
        OpPayload::AppendDraft { draft_id: 0 }.kind(),
        OpPayload::DeleteDraft {
            folder_id: 0,
            uid: 0,
        }
        .kind(),
        OpPayload::Send { draft_id: 0 }.kind(),
    ];
    assert_eq!(all.len(), OpKind::ALL.len());
}
