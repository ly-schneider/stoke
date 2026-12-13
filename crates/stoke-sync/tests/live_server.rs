//! The real IMAP connector and SMTP mailer against a real mail server. Ignored by default.
//!
//! With GreenMail (plain IMAP and SMTP on 127.0.0.1, users `t01`..`t16@example.org`):
//!
//! ```text
//! crates/stoke-sync/tests/live/greenmail.sh start
//! STOKE_LIVE_IMAP=127.0.0.1:3143 STOKE_LIVE_SMTP=127.0.0.1:3025 \
//!     cargo test -p stoke-sync --test live_server -- --ignored
//! crates/stoke-sync/tests/live/greenmail.sh stop
//! ```
//!
//! With Apache James (CONDSTORE, SPECIAL-USE; one test at a time, its embedded Derby database
//! runs into lock timeouts under parallel load):
//!
//! ```text
//! crates/stoke-sync/tests/live/james.sh start
//! STOKE_LIVE_IMAP=127.0.0.1:2143 STOKE_LIVE_SMTP=127.0.0.1:2025 \
//!     cargo test -p stoke-sync --test live_server -- --ignored --test-threads=1
//! crates/stoke-sync/tests/live/james.sh stop
//! ```
//!
//! Every test logs in as its own user and first empties that mailbox, so the suite can run
//! again against a server that is still up. The server is read back through a second, plain
//! IMAP connection (`Admin`). All addresses and mail are fictional.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::TryStreamExt;
use stoke_core::Store;
use stoke_core::types::{
    Account, AccountInput, AccountState, Actor, Address, ComposeMode, DraftInput, Folder,
    FolderRole, Security, ServerConfig, ThreadAction,
};
use stoke_sync::imap::real::ImapConnector;
use stoke_sync::imap::{Connector, ImapSession, Search};
use stoke_sync::smtp::SmtpMailer;
use stoke_sync::{
    Engine, EngineConfig, MemorySecrets, Secret, SecretStore, SyncEvent, account_password_name,
    test_account,
};
use tokio::io::copy_bidirectional;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::broadcast;
use tokio::task::AbortHandle;

const PASSWORD: &str = "geheim";
const WAIT: Duration = Duration::from_secs(30);

fn addr(var: &str) -> (String, u16) {
    let v = std::env::var(var)
        .unwrap_or_else(|_| panic!("{var} is not set; see the docs of tests/live_server.rs"));
    let (h, p) = v.rsplit_once(':').expect("host:port");
    (h.to_owned(), p.parse().expect("port"))
}

fn imap_addr() -> (String, u16) {
    addr("STOKE_LIVE_IMAP")
}

fn smtp_addr() -> (String, u16) {
    addr("STOKE_LIVE_SMTP")
}

fn user(n: u32) -> String {
    format!("t{n:02}@example.org")
}

fn server(user: &str, (host, port): (String, u16)) -> ServerConfig {
    ServerConfig {
        host,
        port,
        security: Security::None,
        username: user.into(),
    }
}

fn input(user: &str, imap: (String, u16)) -> AccountInput {
    AccountInput {
        name: "Test".into(),
        email: user.into(),
        display_name: "Anna Beispiel".into(),
        imap: server(user, imap),
        smtp: server(user, smtp_addr()),
    }
}

fn crlf(s: &str) -> Vec<u8> {
    s.replace("\r\n", "\n").replace('\n', "\r\n").into_bytes()
}

fn plain(id: &str, subject: &str, day: u32) -> Vec<u8> {
    crlf(&format!(
        "From: Beat Beispiel <beat@example.com>\nTo: Anna <anna@example.org>\n\
         Subject: {subject}\nDate: {} Nov 2026 10:00:00 +0100\nMessage-ID: <{id}>\n\
         MIME-Version: 1.0\nContent-Type: text/plain; charset=utf-8\n\nText zu {subject}\n",
        1 + day % 28
    ))
}

/// mixed > (related > (alternative > text, html), inline png), pdf with an RFC 2231 name,
/// docx with an RFC 2047 name.
const MULTIPART: &str = "From: Beat Beispiel <beat@example.com>
To: Anna Beispiel <anna@example.net>
Subject: =?UTF-8?Q?Gr=C3=BCsse_und_Rechnung?=
Date: Fri, 2 Jan 2026 08:30:00 +0100
Message-ID: <multipart-1@example.com>
MIME-Version: 1.0
Content-Type: multipart/mixed; boundary=\"outer\"

--outer
Content-Type: multipart/related; boundary=\"rel\"

--rel
Content-Type: multipart/alternative; boundary=\"alt\"

--alt
Content-Type: text/plain; charset=utf-8
Content-Transfer-Encoding: quoted-printable

Gr=C3=BCessli aus Bern
--alt
Content-Type: text/html; charset=utf-8
Content-Transfer-Encoding: base64

PHA+R3LDvGVzc2xpIGF1cyBCZXJuIDxpbWcgc3JjPSJjaWQ6bG9nb0BzdG9rZS50ZXN0Ij48L3A+
--alt--
--rel
Content-Type: image/png; name=\"logo.png\"
Content-Transfer-Encoding: base64
Content-ID: <logo@stoke.test>
Content-Disposition: inline; filename=\"logo.png\"

iVBORw0KGgoAAAANSUhEUg==
--rel--
--outer
Content-Type: application/pdf
Content-Transfer-Encoding: base64
Content-Disposition: attachment; filename*=utf-8''Rechnung%20M%C3%A4rz%202026.pdf

JVBERi0xLjQgUmVjaG51bmc=
--outer
Content-Type: application/vnd.openxmlformats-officedocument.wordprocessingml.document;
 name=\"=?UTF-8?Q?Offerte_K=C3=BCche.docx?=\"
Content-Transfer-Encoding: base64
Content-Disposition: attachment

UEsDBE9mZmVydGU=
--outer--
";

fn q(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// A plain IMAP connection for setting up the server and reading it back.
struct Admin(async_imap::Session<TcpStream>);

impl Admin {
    async fn login(user: &str) -> Admin {
        let (host, port) = imap_addr();
        let tcp = TcpStream::connect((host.as_str(), port)).await.unwrap();
        let mut client = async_imap::Client::new(tcp);
        client.read_response().await.unwrap().unwrap();
        Admin(
            client
                .login(user, PASSWORD)
                .await
                .map_err(|(e, _)| e)
                .unwrap(),
        )
    }

    /// Deletes every folder but INBOX and empties INBOX.
    async fn reset(user: &str) -> Admin {
        let mut a = Admin::login(user).await;
        let mut names: Vec<String> =
            a.0.list(Some(""), Some("*"))
                .await
                .unwrap()
                .map_ok(|n| n.name().to_owned())
                .try_collect()
                .await
                .unwrap();
        names.retain(|n| !n.eq_ignore_ascii_case("INBOX"));
        names.sort_by_key(|n| std::cmp::Reverse(n.len()));
        for n in names {
            a.0.run_command_and_check_ok(format!("DELETE {}", q(&n)))
                .await
                .ok();
        }
        let inbox = a.0.select("INBOX").await.unwrap();
        if inbox.exists > 0 {
            a.0.store("1:*", "+FLAGS.SILENT (\\Deleted)")
                .await
                .unwrap()
                .try_collect::<Vec<_>>()
                .await
                .unwrap();
            a.0.expunge()
                .await
                .unwrap()
                .try_collect::<Vec<_>>()
                .await
                .unwrap();
        }
        a
    }

    async fn create(&mut self, path: &str) {
        self.0
            .run_command_and_check_ok(format!("CREATE {}", q(path)))
            .await
            .unwrap();
    }

    async fn delete(&mut self, path: &str) {
        self.0.run_command_and_check_ok("UNSELECT").await.ok();
        self.0.select("INBOX").await.unwrap();
        self.0
            .run_command_and_check_ok(format!("DELETE {}", q(path)))
            .await
            .unwrap();
    }

    async fn append(&mut self, path: &str, raw: &[u8]) {
        self.0.append(path, None, None, raw).await.unwrap();
    }

    /// UIDs not flagged \Deleted, read from FETCH FLAGS: Apache James answers UID SEARCH
    /// UNDELETED wrongly after a MOVE.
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
        let mut v: Vec<u32> = fetches
            .iter()
            .filter(|f| {
                !f.flags()
                    .any(|f| matches!(f, async_imap::types::Flag::Deleted))
            })
            .filter_map(|f| f.uid)
            .collect();
        v.sort_unstable();
        v
    }

    async fn uidvalidity(&mut self, path: &str) -> u32 {
        self.0.select(path).await.unwrap().uid_validity.unwrap()
    }

    async fn flags(&mut self, path: &str, uid: u32) -> Vec<String> {
        self.0.select(path).await.unwrap();
        let fetches: Vec<_> = self
            .0
            .uid_fetch(uid.to_string(), "FLAGS")
            .await
            .unwrap()
            .try_collect()
            .await
            .unwrap();
        fetches
            .iter()
            .flat_map(|f| f.flags().map(|f| format!("{f:?}")))
            .collect()
    }

    async fn store(&mut self, path: &str, uid: u32, query: &str) {
        self.0.select(path).await.unwrap();
        self.0
            .uid_store(uid.to_string(), query)
            .await
            .unwrap()
            .try_collect::<Vec<_>>()
            .await
            .unwrap();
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

/// Polls an async condition until it holds or the test times out.
macro_rules! eventually {
    ($what:expr, $cond:expr) => {{
        let mut ok = false;
        for _ in 0..150 {
            if $cond {
                ok = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        assert!(ok, "timed out waiting for: {}", $what);
    }};
}

fn config() -> EngineConfig {
    EngineConfig {
        poll_interval: Duration::from_secs(120),
        idle_timeout: Duration::from_secs(120),
        max_backoff: Duration::from_secs(2),
        ..EngineConfig::default()
    }
}

struct Running {
    engine: Engine,
    store: Arc<Store>,
    account: Account,
    events: broadcast::Receiver<SyncEvent>,
    _dir: tempfile::TempDir,
}

impl Running {
    async fn start(user: &str, imap: (String, u16), config: EngineConfig) -> Running {
        let mut r = Running::new(user, imap, config).await;
        r.wait_state(AccountState::Ok).await;
        r
    }

    async fn new(user: &str, imap: (String, u16), config: EngineConfig) -> Running {
        let _ = tracing_subscriber::fmt()
            .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
            .with_test_writer()
            .try_init();
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(dir.path().join("stoke.db")).unwrap());
        let account = store.account_add(&input(user, imap)).unwrap();
        let secrets = Arc::new(MemorySecrets::default());
        secrets
            .set(&account_password_name(account.id), PASSWORD)
            .unwrap();
        let engine = Engine::with_parts(
            Arc::clone(&store),
            dir.path().join("cache"),
            secrets,
            ImapConnector,
            SmtpMailer,
            config,
        );
        let events = engine.subscribe();
        engine.start().await.unwrap();
        Running {
            engine,
            store,
            account,
            events,
            _dir: dir,
        }
    }

    async fn wait(&mut self, what: &str, f: impl Fn(&SyncEvent) -> bool) -> SyncEvent {
        let events = &mut self.events;
        tokio::time::timeout(WAIT, async {
            loop {
                match events.recv().await {
                    Ok(e) if f(&e) => return e,
                    Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => panic!("events closed"),
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("no event: {what}"))
    }

    async fn wait_state(&mut self, state: AccountState) {
        let id = self.account.id;
        let label = format!("{state:?}");
        self.wait(&label, move |e| {
            matches!(e, SyncEvent::AccountState { account_id, state: s } if *account_id == id && *s == state)
        })
        .await;
    }

    fn folder(&self, path: &str) -> Folder {
        self.store
            .folder_by_path(self.account.id, path)
            .unwrap()
            .unwrap_or_else(|| panic!("no folder {path}"))
    }

    fn uids(&self, path: &str) -> Vec<u32> {
        self.store.folder_uids(self.folder(path).id).unwrap()
    }

    fn record(&self, path: &str, uid: u32) -> stoke_core::MessageRecord {
        let id = self
            .store
            .message_id_for_uid(self.folder(path).id, uid)
            .unwrap()
            .unwrap_or_else(|| panic!("uid {uid} not in {path}"));
        self.store.message_get(id).unwrap()
    }
}

/// A TCP proxy in front of the IMAP server whose connections the test can cut.
struct Proxy {
    port: u16,
    conns: Arc<Mutex<Vec<AbortHandle>>>,
    refuse: Arc<AtomicBool>,
}

impl Proxy {
    async fn start(target: (String, u16)) -> Proxy {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let target: SocketAddr = format!("{}:{}", target.0, target.1).parse().unwrap();
        let conns: Arc<Mutex<Vec<AbortHandle>>> = Arc::default();
        let refuse = Arc::new(AtomicBool::new(false));
        let (c, r) = (Arc::clone(&conns), Arc::clone(&refuse));
        tokio::spawn(async move {
            while let Ok((mut inbound, _)) = listener.accept().await {
                if r.load(Ordering::SeqCst) {
                    continue;
                }
                let task = tokio::spawn(async move {
                    if let Ok(mut out) = TcpStream::connect(target).await {
                        let _ = copy_bidirectional(&mut inbound, &mut out).await;
                    }
                });
                c.lock().unwrap().push(task.abort_handle());
            }
        });
        Proxy {
            port,
            conns,
            refuse,
        }
    }

    fn addr(&self) -> (String, u16) {
        ("127.0.0.1".into(), self.port)
    }

    /// Drops every proxied connection, as a server restart or a NAT timeout would.
    fn cut(&self) {
        for c in self.conns.lock().unwrap().drain(..) {
            c.abort();
        }
    }

    fn refuse(&self, on: bool) {
        self.refuse.store(on, Ordering::SeqCst);
    }
}

#[tokio::test]
#[ignore = "needs a local mail server, see the module docs"]
async fn account_test_succeeds_and_explains_failures() {
    let u = user(1);
    Admin::reset(&u).await;
    let ok = input(&u, imap_addr());
    test_account(&ok, PASSWORD).await.unwrap();

    let e = test_account(&ok, "falsch").await.unwrap_err();
    assert_eq!(
        e.to_string(),
        "Anmeldung am Posteingangsserver (IMAP) fehlgeschlagen. Benutzername und Passwort prüfen."
    );
    assert!(!e.to_string().contains("falsch"));

    let mut wrong_port = ok.clone();
    wrong_port.imap.port = 1;
    assert_eq!(
        test_account(&wrong_port, PASSWORD)
            .await
            .unwrap_err()
            .to_string(),
        "Posteingangsserver (IMAP): Keine Verbindung zu 127.0.0.1:1. Server und Port prüfen."
    );

    let mut unknown = ok.clone();
    unknown.imap.host = "nirgends.invalid".into();
    assert_eq!(
        test_account(&unknown, PASSWORD)
            .await
            .unwrap_err()
            .to_string(),
        "Posteingangsserver (IMAP): Der Server «nirgends.invalid» wurde nicht gefunden."
    );

    let mut smtp_user = ok.clone();
    smtp_user.smtp.username = "niemand@example.org".into();
    assert_eq!(
        test_account(&smtp_user, PASSWORD)
            .await
            .unwrap_err()
            .to_string(),
        "Anmeldung am Postausgangsserver (SMTP) fehlgeschlagen. Benutzername und Passwort prüfen."
    );

    let mut smtp_port = ok.clone();
    smtp_port.smtp.port = 1;
    assert_eq!(
        test_account(&smtp_port, PASSWORD)
            .await
            .unwrap_err()
            .to_string(),
        "Postausgangsserver (SMTP): Keine Verbindung zu 127.0.0.1:1. Server und Port prüfen."
    );

    let mut smtp_host = ok.clone();
    smtp_host.smtp.host = "nirgends.invalid".into();
    assert_eq!(
        test_account(&smtp_host, PASSWORD)
            .await
            .unwrap_err()
            .to_string(),
        "Postausgangsserver (SMTP): Der Server «nirgends.invalid» wurde nicht gefunden."
    );

    // TLS on a plain port, and STARTTLS to a self-signed certificate: both must fail.
    let tls_msg = "Posteingangsserver (IMAP): Die sichere Verbindung zu «127.0.0.1» ist fehlgeschlagen. Port und Verschlüsselung prüfen.";
    let mut tls = ok.clone();
    tls.imap.security = Security::Tls;
    assert_eq!(
        test_account(&tls, PASSWORD).await.unwrap_err().to_string(),
        tls_msg
    );
    let mut starttls = ok.clone();
    starttls.imap.security = Security::Starttls;
    assert_eq!(
        test_account(&starttls, PASSWORD)
            .await
            .unwrap_err()
            .to_string(),
        tls_msg
    );
    let mut smtp_tls = ok.clone();
    smtp_tls.smtp.security = Security::Starttls;
    let e = test_account(&smtp_tls, PASSWORD).await.unwrap_err();
    assert_eq!(
        e.to_string(),
        "Postausgangsserver (SMTP): Die sichere Verbindung zu «127.0.0.1» ist fehlgeschlagen. Port und Verschlüsselung prüfen."
    );
}

#[tokio::test]
#[ignore = "needs a local mail server, see the module docs"]
async fn folders_get_roles_and_decoded_names() {
    let u = user(2);
    let mut admin = Admin::reset(&u).await;
    let mut session = ImapConnector
        .connect(&server(&u, imap_addr()), &Secret::new(PASSWORD))
        .await
        .unwrap();
    let delim = session
        .list_folders()
        .await
        .unwrap()
        .into_iter()
        .find(|f| f.path.eq_ignore_ascii_case("INBOX"))
        .and_then(|f| f.delimiter)
        .unwrap_or_else(|| ".".into());
    session.logout().await;
    let projekte = "Projekte".to_owned();
    let kueche = format!("Projekte{delim}K&APw-che");
    for f in [
        "Entw&APw-rfe",
        "Gesendet",
        "Papierkorb",
        "Archiv",
        "Spam",
        &projekte,
        &kueche,
    ] {
        admin.create(f).await;
    }
    let r = Running::start(&u, imap_addr(), config()).await;
    let folders = r.store.folders_for_account(r.account.id).unwrap();
    let role = |role: FolderRole| {
        folders
            .iter()
            .find(|f| f.role == role)
            .map(|f| f.path.clone())
            .unwrap_or_else(|| panic!("no folder for {role:?}: {folders:#?}"))
    };
    assert_eq!(role(FolderRole::Inbox).to_uppercase(), "INBOX");
    assert_eq!(role(FolderRole::Drafts), "Entw&APw-rfe");
    assert_eq!(role(FolderRole::Sent), "Gesendet");
    assert_eq!(role(FolderRole::Trash), "Papierkorb");
    assert_eq!(role(FolderRole::Archive), "Archiv");
    assert_eq!(role(FolderRole::Spam), "Spam");
    assert_eq!(r.folder("Entw&APw-rfe").name, "Entwürfe");
    let k = r.folder(&kueche);
    assert_eq!(k.name, "Küche");
    assert_eq!(k.role, FolderRole::Custom);
    assert_eq!(k.parent_id, Some(r.folder(&projekte).id));
    r.engine.stop().await;

    // Where the server has SPECIAL-USE, its attributes reach the folder list. James marks
    // folders by name, so creating "Archive" is enough there.
    admin.create("Archive").await;
    let mut session = ImapConnector
        .connect(&server(&u, imap_addr()), &Secret::new(PASSWORD))
        .await
        .unwrap();
    if session.capabilities().has("SPECIAL-USE") {
        let folders = session.list_folders().await.unwrap();
        let archive = folders.iter().find(|f| f.path == "Archive").unwrap();
        assert!(archive.has_attribute("\\archive"), "{archive:?}");
    } else {
        eprintln!("server without SPECIAL-USE: roles came from names only");
    }
    session.logout().await;
}

#[tokio::test]
#[ignore = "needs a local mail server, see the module docs"]
async fn first_sync_of_a_large_folder() {
    let u = user(3);
    let mut admin = Admin::reset(&u).await;
    for i in 0..300 {
        admin
            .append(
                "INBOX",
                &plain(
                    &format!("gross-{i}@example.org"),
                    &format!("Nachricht {i}"),
                    i,
                ),
            )
            .await;
    }
    let server_uids = admin.uids("INBOX").await;
    assert_eq!(server_uids.len(), 300);
    let mut r = Running::new(&u, imap_addr(), config()).await;
    let progress = r
        .wait("syncing with a total", |e| {
            matches!(e, SyncEvent::AccountState { state: AccountState::Syncing { total, .. }, .. } if *total > 0)
        })
        .await;
    let SyncEvent::AccountState {
        state: AccountState::Syncing { done, total },
        ..
    } = progress
    else {
        unreachable!()
    };
    assert!(done < total, "{done}/{total}");
    r.wait_state(AccountState::Ok).await;
    assert_eq!(r.uids("INBOX"), server_uids);
    assert_eq!(r.folder("INBOX").total_count, 300);
    let last = *server_uids.last().unwrap();
    assert_eq!(r.record("INBOX", last).subject, "Nachricht 299");
    assert_eq!(
        r.record("INBOX", last).message_id_header.as_deref(),
        Some("gross-299@example.org")
    );
    r.engine.stop().await;
}

#[tokio::test]
#[ignore = "needs a local mail server, see the module docs"]
async fn new_mail_arrives_by_idle_and_by_poll() {
    let u = user(4);
    let mut admin = Admin::reset(&u).await;
    admin.create("Projekte").await;
    admin
        .append("INBOX", &plain("alt-1@example.org", "Alt", 1))
        .await;
    let mut r = Running::start(&u, imap_addr(), config()).await;

    // IDLE: the poll interval is two minutes, so only push can be this fast. The pause lets
    // the sync that a fresh IDLE connection asks for pass first.
    tokio::time::sleep(Duration::from_secs(2)).await;
    admin
        .append("INBOX", &plain("neu-1@example.org", "Neu per IDLE", 2))
        .await;
    let e = r
        .wait("NewMessages in INBOX", |e| {
            matches!(
                e,
                SyncEvent::NewMessages {
                    role: FolderRole::Inbox,
                    ..
                }
            )
        })
        .await;
    let SyncEvent::NewMessages { message_ids, .. } = e else {
        unreachable!()
    };
    assert_eq!(message_ids.len(), 1);
    assert_eq!(
        r.store.message_get(message_ids[0]).unwrap().subject,
        "Neu per IDLE"
    );
    r.engine.stop().await;

    // Polling of the other folders.
    let mut r = Running::start(
        &u,
        imap_addr(),
        EngineConfig {
            poll_interval: Duration::from_secs(2),
            ..config()
        },
    )
    .await;
    admin
        .append(
            "Projekte",
            &plain("neu-2@example.org", "Neu per Abfrage", 3),
        )
        .await;
    let e = r
        .wait("NewMessages in Projekte", |e| {
            matches!(
                e,
                SyncEvent::NewMessages {
                    role: FolderRole::Custom,
                    ..
                }
            )
        })
        .await;
    let SyncEvent::NewMessages { message_ids, .. } = e else {
        unreachable!()
    };
    assert_eq!(
        r.store.message_get(message_ids[0]).unwrap().subject,
        "Neu per Abfrage"
    );
    r.engine.stop().await;
}

#[tokio::test]
#[ignore = "needs a local mail server, see the module docs"]
async fn flags_travel_both_ways() {
    let u = user(5);
    let mut admin = Admin::reset(&u).await;
    admin
        .append("INBOX", &plain("f-1@example.org", "Eins", 1))
        .await;
    admin
        .append("INBOX", &plain("f-2@example.org", "Zwei", 2))
        .await;
    let uids = admin.uids("INBOX").await;
    let r = Running::start(&u, imap_addr(), config()).await;

    admin
        .store("INBOX", uids[0], "+FLAGS (\\Seen \\Flagged)")
        .await;
    r.engine.sync_now(None);
    eventually!("server flags in the store", {
        let f = r.record("INBOX", uids[0]).flags;
        f.seen && f.starred
    });
    admin.store("INBOX", uids[0], "-FLAGS (\\Seen)").await;
    r.engine.sync_now(None);
    eventually!(
        "server unflag in the store",
        !r.record("INBOX", uids[0]).flags.seen
    );

    let t = r.record("INBOX", uids[1]).thread_id;
    r.store
        .apply_thread_action(&[t], &ThreadAction::MarkRead, Actor::User)
        .unwrap();
    r.store
        .apply_thread_action(&[t], &ThreadAction::Star, Actor::User)
        .unwrap();
    r.engine.ops_changed(None);
    eventually!("local flags on the server", {
        let f = admin.flags("INBOX", uids[1]).await;
        f.iter().any(|f| f == "Seen") && f.iter().any(|f| f == "Flagged")
    });
    r.store
        .apply_thread_action(&[t], &ThreadAction::MarkUnread, Actor::User)
        .unwrap();
    r.engine.ops_changed(None);
    eventually!(
        "local unflag on the server",
        !admin
            .flags("INBOX", uids[1])
            .await
            .iter()
            .any(|f| f == "Seen")
    );
    eventually!(
        "ops marked done",
        r.store.ops_unfinished_count(None).unwrap() == 0
    );
    r.engine.stop().await;
}

#[tokio::test]
#[ignore = "needs a local mail server, see the module docs"]
async fn move_and_delete_forever() {
    let u = user(6);
    let mut admin = Admin::reset(&u).await;
    admin.create("Archiv").await;
    admin.create("Papierkorb").await;
    admin
        .append("INBOX", &plain("m-1@example.org", "Archivieren", 1))
        .await;
    admin
        .append("INBOX", &plain("m-2@example.org", "Wegwerfen", 2))
        .await;
    let uids = admin.uids("INBOX").await;
    let r = Running::start(&u, imap_addr(), config()).await;

    let first = r.record("INBOX", uids[0]);
    r.store
        .apply_thread_action(&[first.thread_id], &ThreadAction::Archive, Actor::User)
        .unwrap();
    r.engine.ops_changed(None);
    eventually!("moved on the server", admin.uids("Archiv").await.len() == 1);
    assert_eq!(admin.uids("INBOX").await, vec![uids[1]]);
    let archived = admin.uids("Archiv").await[0];
    eventually!("new uid known", {
        let loc = &r.store.message_locations(&[first.id]).unwrap()[0];
        loc.folder_id == r.folder("Archiv").id && loc.uid == Some(archived)
    });

    let second = r.record("INBOX", uids[1]);
    r.store
        .apply_thread_action(&[second.thread_id], &ThreadAction::Trash, Actor::User)
        .unwrap();
    r.engine.ops_changed(None);
    eventually!("in the trash", admin.uids("Papierkorb").await.len() == 1);
    eventually!(
        "trash uid known",
        r.store.message_locations(&[second.id]).unwrap()[0]
            .uid
            .is_some()
    );
    r.store
        .threads_delete_forever(&[second.thread_id], Actor::User)
        .unwrap();
    r.engine.ops_changed(None);
    eventually!("expunged", admin.uids("Papierkorb").await.is_empty());
    assert_eq!(admin.uids("INBOX").await, Vec::<u32>::new());
    r.engine.stop().await;
}

#[tokio::test]
#[ignore = "needs a local mail server, see the module docs"]
async fn drafts_are_appended_and_replaced() {
    let u = user(7);
    let mut admin = Admin::reset(&u).await;
    admin.create("Entw&APw-rfe").await;
    let r = Running::start(&u, imap_addr(), config()).await;
    let d = r
        .store
        .draft_create(ComposeMode::New, Some(r.account.id), None, Actor::User)
        .unwrap();
    let mut input = DraftInput {
        id: d.id,
        account_id: r.account.id,
        to: vec![Address::new(Some("Jürg Müller"), "juerg@example.org")],
        cc: vec![],
        bcc: vec![Address::new(None, "archiv@example.net")],
        subject: "Offerte für die Küche".into(),
        body_html: "<p>Grüezi Jürg</p>".into(),
    };
    r.store.draft_save(&input, Actor::User).unwrap();
    r.engine.ops_changed(None);
    eventually!(
        "draft on the server",
        admin.uids("Entw&APw-rfe").await.len() == 1
    );
    let uid = admin.uids("Entw&APw-rfe").await[0];
    let raw = admin.raw("Entw&APw-rfe", uid).await;
    let rec = r.store.draft_record(d.id).unwrap();
    assert!(
        raw.contains(&format!("<{}>", rec.message_id_header)),
        "{raw}"
    );
    assert!(raw.contains("Bcc: archiv@example.net"));
    let flags = admin.flags("Entw&APw-rfe", uid).await;
    assert!(flags.iter().any(|f| f == "Draft"), "{flags:?}");
    eventually!(
        "server copy linked",
        r.store
            .draft_record(d.id)
            .unwrap()
            .server_copy
            .and_then(|c| c.uid)
            == Some(uid)
    );

    input.subject = "Offerte v2".into();
    r.store.draft_save(&input, Actor::User).unwrap();
    r.engine.ops_changed(None);
    eventually!("replaced", {
        let uids = admin.uids("Entw&APw-rfe").await;
        uids.len() == 1 && uids[0] != uid
    });
    let uid2 = admin.uids("Entw&APw-rfe").await[0];
    assert!(
        admin
            .raw("Entw&APw-rfe", uid2)
            .await
            .contains("Subject: Offerte v2")
    );
    assert_eq!(r.store.drafts_list(None).unwrap().len(), 1);
    r.engine.stop().await;
}

#[tokio::test]
#[ignore = "needs a local mail server, see the module docs"]
async fn bodies_and_attachments_whole_and_by_section() {
    let u = user(8);
    let mut admin = Admin::reset(&u).await;
    admin.append("INBOX", &crlf(MULTIPART)).await;
    let uid = admin.uids("INBOX").await[0];
    for full_fetch_max in [1024 * 1024, 10] {
        let r = Running::start(
            &u,
            imap_addr(),
            EngineConfig {
                full_fetch_max,
                ..config()
            },
        )
        .await;
        let rec = r.record("INBOX", uid);
        assert_eq!(rec.subject, "Grüsse und Rechnung");
        let names: Vec<&str> = rec
            .attachments
            .iter()
            .map(|a| a.attachment.filename.as_str())
            .collect();
        assert_eq!(
            names,
            vec!["logo.png", "Rechnung März 2026.pdf", "Offerte Küche.docx"],
            "BODYSTRUCTURE of the server, max {full_fetch_max}"
        );
        assert!(rec.attachments[0].attachment.inline);
        r.engine.fetch_body(rec.id).await.unwrap();
        let rec = r.store.message_get(rec.id).unwrap();
        assert!(
            rec.html.as_deref().unwrap().contains("Grüessli aus Bern"),
            "max {full_fetch_max}"
        );
        assert!(rec.html.as_deref().unwrap().contains("cid:logo@stoke.test"));
        assert!(rec.text.as_deref().unwrap().contains("Grüessli aus Bern"));

        let pdf = r
            .engine
            .fetch_attachment(rec.attachments[1].attachment.id)
            .await
            .unwrap();
        assert_eq!(std::fs::read(pdf).unwrap(), b"%PDF-1.4 Rechnung");
        let docx = r
            .engine
            .fetch_attachment(rec.attachments[2].attachment.id)
            .await
            .unwrap();
        assert_eq!(std::fs::read(&docx).unwrap(), b"PK\x03\x04Offerte");
        assert!(docx.to_string_lossy().ends_with("Offerte Küche.docx"));
        let logo = r
            .store
            .attachment_by_content_id(rec.id, "logo@stoke.test")
            .unwrap()
            .unwrap();
        let png = r.engine.fetch_attachment(logo.attachment.id).await.unwrap();
        assert!(std::fs::read(png).unwrap().starts_with(b"\x89PNG"));
        r.engine.stop().await;
    }
}

#[tokio::test]
#[ignore = "needs a local mail server, see the module docs"]
async fn a_recreated_folder_is_fetched_again() {
    let u = user(9);
    let mut admin = Admin::reset(&u).await;
    admin.create("Projekte").await;
    for i in 0..3 {
        admin
            .append(
                "Projekte",
                &plain(&format!("alt-{i}@example.org"), &format!("Alt {i}"), i),
            )
            .await;
    }
    let r = Running::start(&u, imap_addr(), config()).await;
    let folder_id = r.folder("Projekte").id;
    assert_eq!(r.uids("Projekte").len(), 3);

    // Round 1 recreates at once (GreenMail then keeps the UIDVALIDITY and numbers from 1
    // again); round 2 waits so that the server hands out a new UIDVALIDITY.
    for (round, pause) in [(1, Duration::ZERO), (2, Duration::from_millis(1100))] {
        let before = admin.uidvalidity("Projekte").await;
        admin.delete("Projekte").await;
        tokio::time::sleep(pause).await;
        admin.create("Projekte").await;
        let subjects: Vec<String> = (0..2).map(|i| format!("Runde {round} / {i}")).collect();
        for (i, subject) in subjects.iter().enumerate() {
            let id = format!("r{round}-{i}@example.org");
            admin.append("Projekte", &plain(&id, subject, 1)).await;
        }
        let after = admin.uidvalidity("Projekte").await;
        eprintln!("round {round}: UIDVALIDITY {before} -> {after}");
        let server_uids = admin.uids("Projekte").await;
        r.engine.sync_now(None);
        eventually!(format!("round {round} refetched"), {
            r.uids("Projekte") == server_uids
                && server_uids
                    .iter()
                    .map(|u| r.record("Projekte", *u).subject)
                    .collect::<Vec<_>>()
                    == subjects
        });
        assert_eq!(
            r.folder("Projekte").id,
            folder_id,
            "same folder, reset in place"
        );
        assert_eq!(r.folder("Projekte").total_count, 2);
        assert_eq!(
            r.store.folder_sync_state(folder_id).unwrap().uidvalidity,
            Some(after)
        );
    }
    r.engine.stop().await;
}

#[tokio::test]
#[ignore = "needs a local mail server, see the module docs"]
async fn reconnects_after_the_connection_drops() {
    let u = user(10);
    let mut admin = Admin::reset(&u).await;
    admin.create("Archiv").await;
    let proxy = Proxy::start(imap_addr()).await;
    let mut r = Running::start(&u, proxy.addr(), config()).await;

    proxy.cut();
    admin
        .append("INBOX", &plain("nach-1@example.org", "Nach dem Abbruch", 1))
        .await;
    r.wait("mail after a dropped connection", |e| {
        matches!(e, SyncEvent::NewMessages { .. })
    })
    .await;

    proxy.refuse(true);
    proxy.cut();
    r.engine.sync_now(None);
    r.wait_state(AccountState::Offline).await;
    proxy.refuse(false);
    r.engine.sync_now(None);
    r.wait_state(AccountState::Ok).await;

    let uid = admin.uids("INBOX").await[0];
    let t = r.record("INBOX", uid).thread_id;
    r.store
        .apply_thread_action(&[t], &ThreadAction::Archive, Actor::User)
        .unwrap();
    r.engine.ops_changed(None);
    eventually!("op after reconnect", admin.uids("Archiv").await.len() == 1);
    r.engine.stop().await;
}

#[tokio::test]
#[ignore = "needs a local mail server, see the module docs"]
async fn sends_a_reply_and_files_the_sent_copy() {
    let (me, to, bcc) = (user(11), user(12), user(13));
    let mut admin = Admin::reset(&me).await;
    let mut to_admin = Admin::reset(&to).await;
    let mut bcc_admin = Admin::reset(&bcc).await;
    admin.create("Gesendet").await;
    admin.create("Entw&APw-rfe").await;
    admin
        .append(
            "INBOX",
            &crlf(&format!(
                "From: Jürg <{to}>\nTo: <{me}>\nSubject: Frage\nDate: Tue, 1 Dec 2026 08:00:00 +0100\n\
                 Message-ID: <frage@example.org>\nContent-Type: text/plain; charset=utf-8\n\nKommst du?\n"
            )),
        )
        .await;
    let source_uid = admin.uids("INBOX").await[0];
    let mut r = Running::start(&me, imap_addr(), config()).await;
    let source = r.record("INBOX", source_uid);
    let d = r
        .store
        .draft_create(ComposeMode::Reply, None, Some(source.id), Actor::User)
        .unwrap();
    assert_eq!(d.to[0].email, to);
    r.store
        .draft_save(
            &DraftInput {
                id: d.id,
                account_id: d.account_id,
                to: d.to.clone(),
                cc: vec![],
                bcc: vec![Address::new(None, &bcc)],
                subject: d.subject.clone(),
                body_html: "<p>Ja, gerne. Bis Freitag!</p>".into(),
            },
            Actor::User,
        )
        .unwrap();
    r.store.ops_enqueue_send(d.id, None).unwrap();
    r.engine.ops_changed(None);
    r.wait("sent", |e| matches!(e, SyncEvent::MessageSent { .. }))
        .await;

    eventually!("delivered", to_admin.uids("INBOX").await.len() == 1);
    let got_uid = to_admin.uids("INBOX").await[0];
    let got = to_admin.raw("INBOX", got_uid).await;
    assert!(got.contains("Subject: Re: Frage"), "{got}");
    assert!(got.contains("In-Reply-To: <frage@example.org>"));
    assert!(!got.contains("Bcc:"), "Bcc must not reach the recipient");
    assert!(got.contains("Bis Freitag!"));
    eventually!("Bcc delivered", bcc_admin.uids("INBOX").await.len() == 1);

    let sent = admin.uids("Gesendet").await;
    assert_eq!(sent.len(), 1, "exactly one copy in Sent");
    let copy = admin.raw("Gesendet", sent[0]).await;
    assert!(copy.contains(&format!("Bcc: {bcc}")));
    assert!(
        admin
            .flags("Gesendet", sent[0])
            .await
            .iter()
            .any(|f| f == "Seen")
    );
    eventually!(
        "source answered",
        admin
            .flags("INBOX", source_uid)
            .await
            .iter()
            .any(|f| f == "Answered")
    );
    eventually!(
        "draft copy removed",
        admin.uids("Entw&APw-rfe").await.is_empty()
    );
    assert!(r.store.draft_get(d.id).is_err());
    eventually!("copy in the local Sent folder", r.uids("Gesendet") == sent);
    r.engine.stop().await;
}

/// The session commands one by one, with the server's answers checked over the admin link.
#[tokio::test]
#[ignore = "needs a local mail server, see the module docs"]
async fn session_commands_report_new_uids() {
    let u = user(14);
    let mut admin = Admin::reset(&u).await;
    admin.create("Ziel").await;
    admin.create("Kopie").await;
    for i in 0..3 {
        admin
            .append(
                "INBOX",
                &plain(&format!("s-{i}@example.org"), &format!("S {i}"), i),
            )
            .await;
    }
    let mut s = ImapConnector
        .connect(&server(&u, imap_addr()), &Secret::new(PASSWORD))
        .await
        .unwrap();
    let caps = s.capabilities().clone();
    let status = s.select("INBOX").await.unwrap();
    assert_eq!(status.exists, 3);
    let uids = s.search(&Search::All).await.unwrap();
    assert_eq!(uids, admin.uids("INBOX").await);
    assert_eq!(
        s.search(&Search::MessageId("s-1@example.org".into()))
            .await
            .unwrap(),
        vec![uids[1]]
    );

    let appended = s
        .append(
            "Ziel",
            &[stoke_core::ImapFlag::Seen],
            &plain("a@example.org", "A", 1),
        )
        .await
        .unwrap();
    let ziel = admin.uids("Ziel").await;
    assert_eq!(ziel.len(), 1);
    if caps.uidplus() {
        assert_eq!(appended, Some(ziel[0]), "APPENDUID");
    }

    let copied = s.copy_messages(&[uids[0]], "Kopie").await.unwrap();
    let kopie = admin.uids("Kopie").await;
    if caps.uidplus() {
        assert_eq!(copied, vec![(uids[0], kopie[0])], "COPYUID of COPY");
    }
    if caps.move_command() {
        let moved = s.move_messages(&[uids[1], uids[2]], "Ziel").await.unwrap();
        let ziel = admin.uids("Ziel").await;
        assert_eq!(ziel.len(), 3);
        if caps.uidplus() {
            assert_eq!(
                moved,
                vec![(uids[1], ziel[1]), (uids[2], ziel[2])],
                "COPYUID of MOVE"
            );
        }
    }

    if caps.condstore() {
        let before = s
            .select("INBOX")
            .await
            .unwrap()
            .highestmodseq
            .expect("HIGHESTMODSEQ");
        let first = admin.uids("INBOX").await[0];
        admin.store("INBOX", first, "+FLAGS (\\Flagged)").await;
        s.select("INBOX").await.unwrap();
        let changed = s
            .fetch_flags(&stoke_sync::imap::FlagScope::All, Some(before))
            .await
            .unwrap();
        assert_eq!(changed.len(), 1, "CHANGEDSINCE: {changed:?}");
        assert_eq!(changed[0].uid, first);
        assert!(changed[0].flags.starred);
    } else {
        eprintln!("server without CONDSTORE: flags are rechecked instead");
    }

    s.select("Kopie").await.unwrap();
    s.store_flags(&kopie, &[stoke_core::ImapFlag::Deleted], &[])
        .await
        .unwrap();
    s.expunge(&kopie).await.unwrap();
    assert!(admin.uids("Kopie").await.is_empty());
    let flags = s.fetch_flags(&stoke_sync::imap::FlagScope::All, None).await;
    assert!(flags.unwrap().is_empty(), "empty folder, no flags");
    s.select("Ziel").await.unwrap();
    let envs = s.fetch_envelopes(&admin.uids("Ziel").await).await.unwrap();
    assert!(envs.iter().any(|e| e.flags.seen), "appended with \\Seen");
    s.logout().await;
}
