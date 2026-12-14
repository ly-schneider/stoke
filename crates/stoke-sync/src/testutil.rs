//! Shared test setup: a store with one fictional account, the fake server, a fake mailer.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use stoke_core::Store;
use stoke_core::types::{Account, AccountInput, Folder, Security, ServerConfig};
use tokio::sync::broadcast;

use crate::config::EngineConfig;
use crate::error::{Error, Result, Server};
use crate::events::SyncEvent;
use crate::folders::plan_folders;
use crate::imap::fake::{FakeConnector, FakeServer, FakeSession, PASSWORD};
use crate::imap::{Connector, ImapSession};
use crate::mime::build::OutgoingEnvelope;
use crate::mime::fixtures::simple;
use crate::secrets::Secret;
use crate::smtp::Mailer;
use crate::sync::Ctx;

pub(crate) fn account_input() -> AccountInput {
    let server = |host: &str, port: u16| ServerConfig {
        host: host.into(),
        port,
        security: Security::Tls,
        username: "acc@example.org".into(),
    };
    AccountInput {
        name: "Arbeit".into(),
        email: "acc@example.org".into(),
        display_name: "Anna Beispiel".into(),
        imap: server("imap.example.org", 993),
        smtp: server("smtp.example.org", 465),
    }
}

type Sent = Arc<Mutex<Vec<(OutgoingEnvelope, Vec<u8>)>>>;

#[derive(Clone, Default)]
pub(crate) struct FakeMailer {
    pub sent: Sent,
    /// When set, every send is rejected permanently with this text.
    pub reject: Arc<Mutex<Option<String>>>,
    /// When set, the connection breaks after the message was handed over: the server got
    /// it (it counts as sent here) but the answer never arrives.
    pub lose_answer: Arc<Mutex<bool>>,
}

impl FakeMailer {
    pub fn sent(&self) -> Vec<(OutgoingEnvelope, Vec<u8>)> {
        self.sent.lock().unwrap().clone()
    }
}

impl Mailer for FakeMailer {
    async fn send(
        &self,
        _server: &ServerConfig,
        password: &Secret,
        envelope: &OutgoingEnvelope,
        raw: &[u8],
    ) -> Result<()> {
        if password.expose() != PASSWORD {
            return Err(Error::Auth(Server::Smtp));
        }
        if let Some(text) = self.reject.lock().unwrap().clone() {
            return Err(Error::Rejected(text));
        }
        self.sent
            .lock()
            .unwrap()
            .push((envelope.clone(), raw.to_vec()));
        if *self.lose_answer.lock().unwrap() {
            return Err(Error::SendUnclear);
        }
        Ok(())
    }

    async fn test(&self, server: &ServerConfig, password: &Secret) -> Result<()> {
        if server.host == "nirgends.example.org" {
            return Err(Error::Dns {
                host: server.host.clone(),
            });
        }
        if password.expose() != PASSWORD {
            return Err(Error::Auth(Server::Smtp));
        }
        Ok(())
    }
}

pub(crate) struct Harness {
    pub store: Arc<Store>,
    pub server: FakeServer,
    pub account: Account,
    pub events: broadcast::Sender<SyncEvent>,
    pub config: EngineConfig,
}

impl Harness {
    pub fn new(caps: &[&str]) -> Self {
        let store = Arc::new(Store::open_in_memory().unwrap());
        let account = store.account_add(&account_input()).unwrap();
        let (events, _) = broadcast::channel(4096);
        Harness {
            store,
            server: FakeServer::new(caps),
            account,
            events,
            config: EngineConfig {
                batch_size: 50,
                first_window: 100,
                folder_window: 20,
                ..EngineConfig::default()
            },
        }
    }

    pub fn cx(&self) -> Ctx<'_> {
        Ctx {
            store: &self.store,
            account_id: self.account.id,
            events: &self.events,
            config: &self.config,
        }
    }

    pub async fn session(&self) -> FakeSession {
        FakeConnector(self.server.clone())
            .connect(&self.account.imap, &Secret::new(PASSWORD))
            .await
            .unwrap()
    }

    /// Lists the server's folders into the store, as the worker does.
    pub async fn sync_folder_list(&self, session: &mut FakeSession) -> Vec<Folder> {
        let plan = plan_folders(&session.list_folders().await.unwrap());
        self.store.folders_sync(self.account.id, &plan).unwrap()
    }

    pub fn folder(&self, path: &str) -> Folder {
        self.store
            .folder_by_path(self.account.id, path)
            .unwrap()
            .unwrap()
    }

    /// Delivers `n` plain messages with ids `m1@example.org`..; returns their UIDs.
    pub fn deliver_many(&self, path: &str, n: u32) -> Vec<u32> {
        (1..=n)
            .map(|i| {
                let day = 1 + i % 28;
                let hour = i % 24;
                self.server.deliver(
                    path,
                    &simple(
                        &format!("m{i}@example.org"),
                        &format!("Nachricht {i}"),
                        &format!("Beat Beispiel <beat{}@example.com>", i % 7),
                        &format!("{day} Nov 2026 {hour:02}:00:00 +0100"),
                    ),
                )
            })
            .collect()
    }

    pub fn message_for(&self, path: &str, uid: u32) -> stoke_core::MessageRecord {
        let folder = self.folder(path).id;
        let id = self.store.message_id_for_uid(folder, uid).unwrap().unwrap();
        self.store.message_get(id).unwrap()
    }
}

/// Waits for an event that matches, failing the test after a few seconds.
pub(crate) async fn wait_for(
    rx: &mut broadcast::Receiver<SyncEvent>,
    what: impl Fn(&SyncEvent) -> bool,
) -> SyncEvent {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match rx.recv().await {
                Ok(e) if what(&e) => return e,
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => panic!("event channel closed"),
            }
        }
    })
    .await
    .expect("expected event did not arrive")
}

/// Polls a condition, failing the test after a few seconds.
pub(crate) async fn eventually(what: &str, mut check: impl FnMut() -> bool) {
    for _ in 0..200 {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting for: {what}");
}
