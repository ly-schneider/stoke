//! End-to-end compose tests through the app Core and the real sync Engine.
//!
//! Run with GreenMail on 127.0.0.1:3143/3025:
//!
//! ```text
//! crates/stoke-sync/tests/live/greenmail.sh start
//! STOKE_LIVE_IMAP=127.0.0.1:3143 STOKE_LIVE_SMTP=127.0.0.1:3025 \
//!     cargo test -p stoke-app --lib live_tests -- --ignored --test-threads=1
//! ```

use std::sync::Arc;
use std::time::Duration;

use futures::TryStreamExt;
use stoke_core::{
    AccountInput, AccountState, Address, ComposeMode, DraftInput, GeneralSettingsPatch, Security,
    ServerConfig, SettingsPatch, Store,
};
use stoke_sync::imap::real::ImapConnector;
use stoke_sync::smtp::SmtpMailer;
use stoke_sync::{
    Engine, EngineConfig, MemorySecrets, SecretStore, SyncEvent, account_password_name,
};
use tokio::net::TcpStream;

use crate::core::{Core, CoreParts, now_ms};
use crate::engine::MailEngine;
use crate::events::RecordedEvents;
use crate::paths::Paths;
use crate::sync::{SyncEngine, forward_events};

const PASSWORD: &str = "geheim";
const ME: &str = "t13@example.org";
const SENDER: &str = "t14@example.org";
const COPY: &str = "t15@example.org";
const BLIND: &str = "t16@example.org";

fn endpoint(var: &str) -> (String, u16) {
    let value = std::env::var(var).unwrap_or_else(|_| {
        panic!("{var} is not set; see the module docs in src-tauri/src/live_tests.rs")
    });
    let (host, port) = value.rsplit_once(':').expect("host:port");
    assert!(
        host == "localhost"
            || host
                .parse::<std::net::IpAddr>()
                .is_ok_and(|address| address.is_loopback()),
        "{var} must point to a loopback test server"
    );
    (host.to_owned(), port.parse().expect("port"))
}

fn imap_endpoint() -> (String, u16) {
    endpoint("STOKE_LIVE_IMAP")
}

fn smtp_endpoint() -> (String, u16) {
    endpoint("STOKE_LIVE_SMTP")
}

fn server(user: &str, (host, port): (String, u16)) -> ServerConfig {
    ServerConfig {
        host,
        port,
        security: Security::None,
        username: user.to_owned(),
    }
}

fn input(user: &str) -> AccountInput {
    AccountInput {
        name: "Testkonto".into(),
        email: user.to_owned(),
        display_name: "Anna Beispiel".into(),
        imap: server(user, imap_endpoint()),
        smtp: server(user, smtp_endpoint()),
    }
}

fn crlf(value: &str) -> Vec<u8> {
    value
        .replace("\r\n", "\n")
        .replace('\n', "\r\n")
        .into_bytes()
}

fn source_mail() -> Vec<u8> {
    crlf(&format!(
        "From: Beat Beispiel <{SENDER}>\nTo: Anna Beispiel <{ME}>\nCc: Kopie <{COPY}>\n\
         Subject: Frage mit Datei\nDate: Tue, 1 Dec 2026 08:00:00 +0100\n\
         Message-ID: <frage-live@example.org>\nMIME-Version: 1.0\n\
         Content-Type: multipart/mixed; boundary=\"mix\"\n\n\
         --mix\nContent-Type: text/plain; charset=utf-8\n\nKommst du?\n\
         --mix\nContent-Type: application/pdf\nContent-Transfer-Encoding: base64\n\
         Content-Disposition: attachment; filename=\"einladung.pdf\"\n\n\
         U3Rva2UgVGVzdGRhdGVp\n--mix--\n"
    ))
}

struct Admin(async_imap::Session<TcpStream>);

impl Admin {
    async fn login(user: &str) -> Admin {
        let (host, port) = imap_endpoint();
        let tcp = TcpStream::connect((host.as_str(), port)).await.unwrap();
        let mut client = async_imap::Client::new(tcp);
        client.read_response().await.unwrap().unwrap();
        Admin(
            client
                .login(user, PASSWORD)
                .await
                .map_err(|(error, _)| error)
                .unwrap(),
        )
    }

    async fn reset(user: &str) -> Admin {
        let mut admin = Self::login(user).await;
        let mut names: Vec<String> = admin
            .0
            .list(Some(""), Some("*"))
            .await
            .unwrap()
            .map_ok(|mailbox| mailbox.name().to_owned())
            .try_collect()
            .await
            .unwrap();
        names.retain(|name| !name.eq_ignore_ascii_case("INBOX"));
        names.sort_by_key(|name| std::cmp::Reverse(name.len()));
        for name in names {
            let _ = admin
                .0
                .run_command_and_check_ok(format!("DELETE {}", quote(&name)))
                .await;
        }
        let inbox = admin.0.select("INBOX").await.unwrap();
        if inbox.exists > 0 {
            admin
                .0
                .store("1:*", "+FLAGS.SILENT (\\Deleted)")
                .await
                .unwrap()
                .try_collect::<Vec<_>>()
                .await
                .unwrap();
            admin
                .0
                .expunge()
                .await
                .unwrap()
                .try_collect::<Vec<_>>()
                .await
                .unwrap();
        }
        admin
    }

    async fn create(&mut self, path: &str) {
        self.0
            .run_command_and_check_ok(format!("CREATE {}", quote(path)))
            .await
            .unwrap();
    }

    async fn append(&mut self, path: &str, raw: &[u8]) {
        self.0.append(path, None, None, raw).await.unwrap();
    }

    async fn uids(&mut self, path: &str) -> Vec<u32> {
        let mailbox = self.0.select(path).await.unwrap();
        if mailbox.exists == 0 {
            return Vec::new();
        }
        let fetches: Vec<_> = self
            .0
            .uid_fetch("1:*", "(UID FLAGS)")
            .await
            .unwrap()
            .try_collect()
            .await
            .unwrap();
        let mut uids: Vec<_> = fetches
            .iter()
            .filter(|message| {
                !message
                    .flags()
                    .any(|flag| matches!(flag, async_imap::types::Flag::Deleted))
            })
            .filter_map(|message| message.uid)
            .collect();
        uids.sort_unstable();
        uids
    }

    async fn raw(&mut self, path: &str, uid: u32) -> String {
        self.0.select(path).await.unwrap();
        let fetches: Vec<_> = self
            .0
            .uid_fetch(uid.to_string(), "BODY.PEEK[]")
            .await
            .unwrap()
            .try_collect()
            .await
            .unwrap();
        String::from_utf8_lossy(fetches[0].body().unwrap()).into_owned()
    }
}

fn quote(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

struct LiveApp {
    core: Arc<Core>,
    engine: Engine,
    account_id: i64,
    dir: tempfile::TempDir,
    events_task: tokio::task::JoinHandle<()>,
    receiver: tokio::sync::broadcast::Receiver<SyncEvent>,
}

impl LiveApp {
    async fn start(user: &str) -> LiveApp {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(dir.path().join("stoke.db")).unwrap());
        let account = store.account_add(&input(user)).unwrap();
        let secrets = Arc::new(MemorySecrets::default());
        secrets
            .set(&account_password_name(account.id), PASSWORD)
            .unwrap();
        let paths = Paths::new(dir.path().join("data"), dir.path().join("cache"));
        paths.create_all().unwrap();
        let engine = Engine::with_parts(
            Arc::clone(&store),
            paths.cache_dir.clone(),
            secrets.clone(),
            ImapConnector,
            SmtpMailer,
            EngineConfig {
                poll_interval: Duration::from_secs(120),
                idle_timeout: Duration::from_secs(120),
                max_backoff: Duration::from_secs(2),
                ..EngineConfig::default()
            },
        );
        let receiver = engine.subscribe();
        let events = Arc::new(RecordedEvents::default());
        let core = Arc::new(Core::new(CoreParts {
            store,
            engine: Arc::new(SyncEngine::new(engine.clone())) as Arc<dyn MailEngine>,
            secrets,
            desktop: Arc::new(crate::testutil::FakeDesktop::default()),
            events,
            paths,
            http: crate::net::client(crate::net::UNSUBSCRIBE_TIMEOUT).unwrap(),
            mcp_command: None,
            spark_dir: || None,
            ai: crate::fake_openrouter::dead_config(),
        }));
        let events_task = tokio::spawn(forward_events(engine.subscribe(), Arc::clone(&core)));
        engine.start().await.unwrap();
        let mut app = LiveApp {
            core,
            engine,
            account_id: account.id,
            dir,
            events_task,
            receiver,
        };
        app.wait_state(AccountState::Ok).await;
        app
    }

    async fn wait_state(&mut self, expected: AccountState) {
        tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                if let Ok(SyncEvent::AccountState { state, .. }) = self.receiver.recv().await
                    && state == expected
                {
                    return;
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("account state did not become {expected:?}"));
    }

    async fn stop(self) {
        self.engine.stop().await;
        self.events_task.abort();
        let _ = self.events_task.await;
        let _ = self.dir;
    }

    fn inbox_uids(&self) -> Vec<u32> {
        let folder = self
            .core
            .store
            .folder_by_path(self.account_id, "INBOX")
            .unwrap()
            .unwrap();
        self.core.store.folder_uids(folder.id).unwrap()
    }

    fn record(&self, path: &str, uid: u32) -> stoke_core::MessageRecord {
        let folder = self
            .core
            .store
            .folder_by_path(self.account_id, path)
            .unwrap()
            .unwrap();
        let id = self
            .core
            .store
            .message_id_for_uid(folder.id, uid)
            .unwrap()
            .unwrap();
        self.core.store.message_get(id).unwrap()
    }

    fn record_if_present(&self, path: &str, uid: u32) -> Option<stoke_core::MessageRecord> {
        let folder = self
            .core
            .store
            .folder_by_path(self.account_id, path)
            .ok()??;
        let id = self.core.store.message_id_for_uid(folder.id, uid).ok()??;
        self.core.store.message_get(id).ok()
    }
}

async fn eventually(what: &str, mut predicate: impl AsyncFnMut() -> bool) {
    for _ in 0..150 {
        if predicate().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    panic!("timed out waiting for {what}");
}

async fn on_core<T: Send + 'static>(
    core: Arc<Core>,
    operation: impl FnOnce(&Core) -> T + Send + 'static,
) -> T {
    tokio::task::spawn_blocking(move || operation(&core))
        .await
        .unwrap()
}

fn draft_input(
    draft: &stoke_core::Draft,
    account_id: i64,
    to: Vec<Address>,
    cc: Vec<Address>,
    bcc: Vec<Address>,
    subject: &str,
) -> DraftInput {
    DraftInput {
        id: draft.id,
        account_id,
        to,
        cc,
        bcc,
        subject: subject.to_owned(),
        body_html: "<p>Grüezi und danke.</p>".into(),
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a local GreenMail server, see the module docs"]
async fn core_compose_and_send_round_trip() {
    let mut me_admin = Admin::reset(ME).await;
    let mut sender_admin = Admin::reset(SENDER).await;
    let mut copy_admin = Admin::reset(COPY).await;
    let mut blind_admin = Admin::reset(BLIND).await;
    me_admin.create("Gesendet").await;
    me_admin.create("Entw&APw-rfe").await;

    let app = LiveApp::start(ME).await;
    me_admin.append("INBOX", &source_mail()).await;
    app.engine.sync_now(Some(app.account_id));
    let source_uid = me_admin.uids("INBOX").await[0];
    eventually("incoming mail in Core", async || {
        app.inbox_uids().contains(&source_uid)
    })
    .await;
    let source = app.record("INBOX", source_uid);
    assert_eq!(
        source.message_id_header.as_deref(),
        Some("frage-live@example.org")
    );
    assert_eq!(source.subject, "Frage mit Datei");

    let reply = on_core(Arc::clone(&app.core), move |core| {
        core.draft_create(ComposeMode::ReplyAll, None, Some(source.id))
            .unwrap()
    })
    .await;
    assert_eq!(reply.to, vec![Address::new(Some("Beat Beispiel"), SENDER)]);
    assert_eq!(reply.cc, vec![Address::new(Some("Kopie"), COPY)]);
    assert!(!reply.to.iter().chain(&reply.cc).any(|a| a.email == ME));
    let reply_input = draft_input(
        &reply,
        app.account_id,
        reply.to.clone(),
        reply.cc.clone(),
        vec![Address::new(None, BLIND)],
        &reply.subject,
    );
    on_core(Arc::clone(&app.core), move |core| {
        core.draft_save(&reply_input).unwrap()
    })
    .await;
    eventually("reply draft in server Drafts", async || {
        !me_admin.uids("Entw&APw-rfe").await.is_empty()
    })
    .await;
    let first_draft_uid = me_admin.uids("Entw&APw-rfe").await[0];
    let edited_reply = stoke_core::Draft {
        subject: "Re: Frage mit Datei (aktualisiert)".into(),
        ..reply.clone()
    };
    let edited_input = draft_input(
        &edited_reply,
        app.account_id,
        reply.to.clone(),
        reply.cc.clone(),
        vec![Address::new(None, BLIND)],
        &edited_reply.subject,
    );
    on_core(Arc::clone(&app.core), move |core| {
        core.draft_save(&edited_input).unwrap()
    })
    .await;
    eventually("server draft replacement", async || {
        let uids = me_admin.uids("Entw&APw-rfe").await;
        uids.len() == 1 && uids[0] != first_draft_uid
    })
    .await;
    let settings = SettingsPatch {
        general: Some(GeneralSettingsPatch {
            undo_send_seconds: Some(0),
            ..Default::default()
        }),
        ..Default::default()
    };
    app.core.store.settings_update(&settings).unwrap();
    on_core(Arc::clone(&app.core), move |core| {
        core.draft_send(reply.id, None).unwrap()
    })
    .await;
    eventually("reply delivered to primary recipient", async || {
        !sender_admin.uids("INBOX").await.is_empty()
    })
    .await;
    eventually("reply delivered to Cc", async || {
        !copy_admin.uids("INBOX").await.is_empty()
    })
    .await;
    eventually("reply delivered to Bcc", async || {
        !blind_admin.uids("INBOX").await.is_empty()
    })
    .await;
    eventually("reply filed in server Sent", async || {
        !me_admin.uids("Gesendet").await.is_empty()
    })
    .await;
    let sender_uid = sender_admin.uids("INBOX").await[0];
    let copy_uid = copy_admin.uids("INBOX").await[0];
    let blind_uid = blind_admin.uids("INBOX").await[0];
    let sender_raw = sender_admin.raw("INBOX", sender_uid).await;
    let copy_raw = copy_admin.raw("INBOX", copy_uid).await;
    let blind_raw = blind_admin.raw("INBOX", blind_uid).await;
    assert!(
        sender_raw.contains("Subject: Re: Frage mit Datei (aktualisiert)"),
        "{sender_raw}"
    );
    assert!(
        sender_raw.contains("In-Reply-To: <frage-live@example.org>"),
        "{sender_raw}"
    );
    assert!(
        sender_raw.contains("References: <frage-live@example.org>"),
        "{sender_raw}"
    );
    assert!(
        !sender_raw.to_ascii_lowercase().contains("bcc:"),
        "{sender_raw}"
    );
    assert!(
        !copy_raw.to_ascii_lowercase().contains("bcc:"),
        "{copy_raw}"
    );
    assert!(
        !blind_raw.to_ascii_lowercase().contains("bcc:"),
        "{blind_raw}"
    );
    let sent_uid = me_admin.uids("Gesendet").await[0];
    let sent_raw = me_admin.raw("Gesendet", sent_uid).await;
    assert!(sent_raw.contains(&format!("Bcc: {BLIND}")), "{sent_raw}");
    eventually("reply thread in local Sent", async || {
        app.record_if_present("Gesendet", sent_uid)
            .is_some_and(|record| record.thread_id == source.thread_id)
    })
    .await;
    eventually("server draft removed after send", async || {
        me_admin.uids("Entw&APw-rfe").await.is_empty()
    })
    .await;

    let account_id = app.account_id;
    let forward = on_core(Arc::clone(&app.core), move |core| {
        core.draft_create(ComposeMode::Forward, Some(account_id), Some(source.id))
            .unwrap()
    })
    .await;
    assert_eq!(forward.attachments.len(), 1);
    let forward_input = draft_input(
        &forward,
        app.account_id,
        vec![Address::new(None, SENDER)],
        vec![],
        vec![],
        "Fwd: Frage mit Datei",
    );
    on_core(Arc::clone(&app.core), move |core| {
        core.draft_save(&forward_input).unwrap()
    })
    .await;
    on_core(Arc::clone(&app.core), move |core| {
        core.draft_send(forward.id, None).unwrap()
    })
    .await;
    eventually("forward delivered", async || {
        sender_admin.uids("INBOX").await.len() == 2
    })
    .await;
    let sender_uids = sender_admin.uids("INBOX").await;
    let forwarded = sender_admin.raw("INBOX", sender_uids[1]).await;
    assert!(forwarded.contains("einladung.pdf"), "{forwarded}");
    assert!(forwarded.contains("Stoke Testdatei"), "{forwarded}");

    let account_id = app.account_id;
    let undo = on_core(Arc::clone(&app.core), move |core| {
        core.draft_create(ComposeMode::New, Some(account_id), None)
            .unwrap()
    })
    .await;
    let undo_input = draft_input(
        &undo,
        app.account_id,
        vec![Address::new(None, SENDER)],
        vec![],
        vec![],
        "Zurückgenommen",
    );
    on_core(Arc::clone(&app.core), move |core| {
        core.draft_save(&undo_input).unwrap()
    })
    .await;
    app.core
        .store
        .settings_update(&SettingsPatch {
            general: Some(GeneralSettingsPatch {
                undo_send_seconds: Some(5),
                ..Default::default()
            }),
            ..Default::default()
        })
        .unwrap();
    let undo_leaves = on_core(Arc::clone(&app.core), move |core| {
        core.draft_send(undo.id, None).unwrap()
    })
    .await;
    on_core(Arc::clone(&app.core), move |core| {
        core.draft_cancel_send(undo.id).unwrap()
    })
    .await;
    tokio::time::sleep(Duration::from_millis(
        (undo_leaves - now_ms()).max(0) as u64 + 200,
    ))
    .await;
    assert_eq!(sender_admin.uids("INBOX").await.len(), 2);

    app.core
        .store
        .settings_update(&SettingsPatch {
            general: Some(GeneralSettingsPatch {
                undo_send_seconds: Some(0),
                ..Default::default()
            }),
            ..Default::default()
        })
        .unwrap();
    let account_id = app.account_id;
    let scheduled = on_core(Arc::clone(&app.core), move |core| {
        core.draft_create(ComposeMode::New, Some(account_id), None)
            .unwrap()
    })
    .await;
    let scheduled_input = draft_input(
        &scheduled,
        app.account_id,
        vec![Address::new(None, SENDER)],
        vec![],
        vec![],
        "Zeitversand",
    );
    on_core(Arc::clone(&app.core), move |core| {
        core.draft_save(&scheduled_input).unwrap()
    })
    .await;
    let leaves = now_ms() + 2_000;
    on_core(Arc::clone(&app.core), move |core| {
        core.draft_send(scheduled.id, Some(leaves)).unwrap()
    })
    .await;
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_eq!(
        sender_admin.uids("INBOX").await.len(),
        2,
        "sent before scheduled time"
    );
    eventually("scheduled send", async || {
        sender_admin.uids("INBOX").await.len() == 3
    })
    .await;

    let account_id = app.account_id;
    let frozen = on_core(Arc::clone(&app.core), move |core| {
        core.draft_create(ComposeMode::New, Some(account_id), None)
            .unwrap()
    })
    .await;
    let frozen_input = draft_input(
        &frozen,
        app.account_id,
        vec![Address::new(None, SENDER)],
        vec![],
        vec![],
        "Eingefroren",
    );
    let saved_frozen_input = frozen_input.clone();
    on_core(Arc::clone(&app.core), move |core| {
        core.draft_save(&saved_frozen_input).unwrap()
    })
    .await;
    on_core(Arc::clone(&app.core), move |core| {
        core.draft_send(frozen.id, Some(now_ms() + 60_000)).unwrap()
    })
    .await;
    let mut altered = frozen_input;
    altered.subject = "Verändert".into();
    assert!(
        on_core(Arc::clone(&app.core), move |core| core.draft_save(&altered))
            .await
            .is_err()
    );
    on_core(Arc::clone(&app.core), move |core| {
        core.draft_cancel_send(frozen.id).unwrap()
    })
    .await;
    assert_eq!(sender_admin.uids("INBOX").await.len(), 3);
    app.stop().await;
}
