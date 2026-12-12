//! A `Core` over an in-memory store with fakes for the engine and the desktop. All addresses
//! are fictional.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use stoke_sync::MemorySecrets;

use stoke_core::{
    AccountInput, Address, FolderInput, FolderRole, Id, IncomingMessage, Security, ServerConfig,
    StokeEvent, Store,
};

use crate::core::{Core, CoreParts};
use crate::desktop::Desktop;
use crate::engine::{EngineError, EngineFuture, MailEngine};
use crate::events::RecordedEvents;
use crate::paths::Paths;

pub const GOOD_PASSWORD: &str = "richtig";

#[derive(Default)]
pub struct FakeEngine {
    /// `ops_changed` calls; `None` means all accounts.
    pub kicked: Mutex<Vec<Option<Id>>>,
    pub synced: Mutex<Vec<Option<Id>>>,
    pub reloads: Mutex<usize>,
    /// Passwords `test_account` was called with (fake only; the real one never keeps them).
    pub tested: Mutex<Vec<String>>,
    pub bodies: Mutex<usize>,
}

impl FakeEngine {
    pub fn kicked_account(&self, id: Id) -> bool {
        self.kicked.lock().unwrap().contains(&Some(id))
    }
}

impl MailEngine for FakeEngine {
    fn test_account<'a>(
        &'a self,
        _input: &'a AccountInput,
        password: &'a str,
    ) -> EngineFuture<'a, ()> {
        Box::pin(async move {
            self.tested.lock().unwrap().push(password.to_owned());
            if password == GOOD_PASSWORD {
                Ok(())
            } else {
                Err(EngineError(
                    "Anmeldung am Posteingangsserver (IMAP) fehlgeschlagen.".into(),
                ))
            }
        })
    }

    fn accounts_changed(&self) -> EngineFuture<'_, ()> {
        Box::pin(async move {
            *self.reloads.lock().unwrap() += 1;
            Ok(())
        })
    }

    fn sync_now(&self, account_id: Option<Id>) {
        self.synced.lock().unwrap().push(account_id);
    }

    fn ops_changed(&self, account_id: Option<Id>) {
        self.kicked.lock().unwrap().push(account_id);
    }

    fn fetch_body(&self, _message_id: Id) -> EngineFuture<'_, ()> {
        *self.bodies.lock().unwrap() += 1;
        Box::pin(async { Err(EngineError("Der Server antwortet nicht.".into())) })
    }

    fn fetch_attachment(&self, _attachment_id: Id) -> EngineFuture<'_, PathBuf> {
        Box::pin(async { Err(EngineError("Der Server antwortet nicht.".into())) })
    }

    fn stop(&self) -> EngineFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }
}

#[derive(Default)]
pub struct FakeDesktop {
    pub opened_urls: Mutex<Vec<String>>,
    pub opened_paths: Mutex<Vec<PathBuf>>,
    pub to_pick: Mutex<Vec<PathBuf>>,
    pub save_to: Mutex<Option<PathBuf>>,
}

impl Desktop for FakeDesktop {
    fn open_url(&self, url: &str) -> Result<(), String> {
        self.opened_urls.lock().unwrap().push(url.to_owned());
        Ok(())
    }

    fn open_path(&self, path: &Path) -> Result<(), String> {
        self.opened_paths.lock().unwrap().push(path.to_owned());
        Ok(())
    }

    fn pick_files(&self) -> Vec<PathBuf> {
        std::mem::take(&mut *self.to_pick.lock().unwrap())
    }

    fn save_file(&self, _suggested_name: &str) -> Option<PathBuf> {
        self.save_to.lock().unwrap().clone()
    }
}

pub struct TestApp {
    pub core: Core,
    pub dir: tempfile::TempDir,
    pub events: Arc<RecordedEvents>,
    pub engine: Arc<FakeEngine>,
    pub desktop: Arc<FakeDesktop>,
    pub secrets: Arc<MemorySecrets>,
    pub account: Id,
    pub inbox: Id,
    pub archive: Id,
}

pub const ACCOUNT_EMAIL: &str = "mara@atelier-nord.example";

pub fn account_input(email: &str) -> AccountInput {
    let server = |host: &str, port: u16| ServerConfig {
        host: host.into(),
        port,
        security: Security::Tls,
        username: email.into(),
    };
    AccountInput {
        name: "Atelier".into(),
        email: email.into(),
        display_name: "Mara Keller".into(),
        imap: server("imap.atelier-nord.example", 993),
        smtp: server("smtp.atelier-nord.example", 465),
    }
}

impl TestApp {
    pub fn new() -> TestApp {
        Self::with_store(
            Store::open_in_memory().unwrap(),
            tempfile::tempdir().unwrap(),
        )
    }

    /// A file database, for tests that need a second connection.
    pub fn on_disk() -> TestApp {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().join("stoke.db")).unwrap();
        Self::with_store(store, dir)
    }

    fn with_store(store: Store, dir: tempfile::TempDir) -> TestApp {
        let store = Arc::new(store);
        let paths = Paths::new(dir.path().join("data"), dir.path().join("cache"));
        paths.create_all().unwrap();
        let events = Arc::new(RecordedEvents::default());
        let engine = Arc::new(FakeEngine::default());
        let desktop = Arc::new(FakeDesktop::default());
        let secrets = Arc::new(MemorySecrets::default());
        let account = store.account_add(&account_input(ACCOUNT_EMAIL)).unwrap();
        let folder = |path: &str, role: FolderRole| FolderInput {
            path: path.into(),
            name: path.into(),
            parent_path: None,
            delimiter: Some("/".into()),
            role,
            sort_order: 0,
        };
        let folders = store
            .folders_sync(
                account.id,
                &[
                    folder("INBOX", FolderRole::Inbox),
                    folder("Archiv", FolderRole::Archive),
                    folder("Gesendet", FolderRole::Sent),
                    folder("Entwürfe", FolderRole::Drafts),
                    folder("Spam", FolderRole::Spam),
                    folder("Papierkorb", FolderRole::Trash),
                ],
            )
            .unwrap();
        let by = |role: FolderRole| folders.iter().find(|f| f.role == role).unwrap().id;
        let core = Core::new(CoreParts {
            store,
            engine: engine.clone(),
            secrets: secrets.clone(),
            desktop: desktop.clone(),
            events: events.clone(),
            paths,
            http: crate::net::client(crate::net::UNSUBSCRIBE_TIMEOUT).unwrap(),
            mcp_command: None,
            spark_dir: || None,
        });
        TestApp {
            core,
            dir,
            events,
            engine,
            desktop,
            secrets,
            account: account.id,
            inbox: by(FolderRole::Inbox),
            archive: by(FolderRole::Archive),
        }
    }

    pub fn take_events(&self) -> Vec<StokeEvent> {
        self.events.take()
    }

    /// Stores one message in the inbox and returns (message id, thread id).
    pub fn deliver(&self, msg: IncomingMessage) -> (Id, Id) {
        let report = self.core.store.messages_upsert(self.inbox, &[msg]).unwrap();
        (report.inserted[0].id, report.inserted[0].thread_id)
    }
}

pub fn inbox_message(uid: u32, subject: &str, from: &str) -> IncomingMessage {
    IncomingMessage {
        uid,
        date: 1_765_000_000_000 + i64::from(uid) * 60_000,
        subject: subject.into(),
        from: Address::new(Some("Anna Muster"), from),
        to: vec![Address::new(None, ACCOUNT_EMAIL)],
        ..Default::default()
    }
}
