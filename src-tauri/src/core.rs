//! The app's command logic, independent of Tauri windows so it can be tested against an
//! in-memory store. Commands in `commands.rs` only move arguments in and results out.
//!
//! Every method is blocking (store calls, and engine calls waited on with `block_on`), so
//! commands run them on the blocking thread pool, never on the main thread or inside an
//! async task.

use std::collections::HashSet;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use stoke_core::{Id, StokeEvent, Store};

use crate::desktop::Desktop;
use crate::engine::{EngineError, EngineFuture, MailEngine};
use crate::events::EventSink;
use crate::paths::Paths;
use crate::render::RemoteImages;
use crate::secrets::SecretStore;

pub struct Core {
    pub store: Arc<Store>,
    pub engine: Arc<dyn MailEngine>,
    pub secrets: Arc<dyn SecretStore>,
    pub desktop: Arc<dyn Desktop>,
    pub events: Arc<dyn EventSink>,
    pub images: RemoteImages,
    pub paths: Paths,
    /// For one-click unsubscribe; see `net::client`.
    pub http: reqwest::Client,
    /// `None` keeps the default command.
    pub(crate) mcp_command: Option<String>,
    /// Cached hint of the OpenRouter key: outer `None` until the Keychain was read.
    pub(crate) api_key_hint: Mutex<Option<Option<String>>>,
    /// When the poller last saw a write by another process (the `stoke` CLI), Unix ms.
    pub(crate) last_external_write: AtomicI64,
    /// Messages whose body is being downloaded, so a re-render does not ask twice.
    pub(crate) fetching: Arc<Mutex<HashSet<Id>>>,
}

pub struct CoreParts {
    pub store: Arc<Store>,
    pub engine: Arc<dyn MailEngine>,
    pub secrets: Arc<dyn SecretStore>,
    pub desktop: Arc<dyn Desktop>,
    pub events: Arc<dyn EventSink>,
    pub paths: Paths,
    pub http: reqwest::Client,
    pub mcp_command: Option<String>,
}

impl Core {
    pub fn new(parts: CoreParts) -> Self {
        Core {
            store: parts.store,
            engine: parts.engine,
            secrets: parts.secrets,
            desktop: parts.desktop,
            events: parts.events,
            images: RemoteImages::default(),
            paths: parts.paths,
            http: parts.http,
            mcp_command: parts.mcp_command,
            api_key_hint: Mutex::new(None),
            last_external_write: AtomicI64::new(0),
            fetching: Arc::default(),
        }
    }

    /// Waits for an engine call. Only from blocking threads (see the module docs).
    pub(crate) fn wait<T>(&self, fut: EngineFuture<'_, T>) -> Result<T, EngineError> {
        tauri::async_runtime::block_on(fut)
    }

    pub(crate) fn emit(&self, event: StokeEvent) {
        self.events.emit(event);
    }

    /// `mailChanged` for these accounts; for all accounts when the list is empty, because a
    /// change without an account (a rule, a contact) can show up anywhere.
    pub(crate) fn mail_changed(&self, mut account_ids: Vec<Id>) {
        if account_ids.is_empty() {
            account_ids = self.all_account_ids();
        }
        account_ids.sort_unstable();
        account_ids.dedup();
        self.emit(StokeEvent::MailChanged { account_ids });
    }

    pub(crate) fn all_account_ids(&self) -> Vec<Id> {
        match self.store.accounts_list() {
            Ok(accounts) => accounts.into_iter().map(|a| a.id).collect(),
            Err(e) => {
                tracing::warn!(error = %e, "list accounts");
                Vec::new()
            }
        }
    }

    /// Tells the engine that ops are waiting.
    pub(crate) fn kick(&self, account_ids: &[Id]) {
        for &id in account_ids {
            self.engine.ops_enqueued(id);
        }
    }

    pub(crate) fn note_external_write(&self, at: i64) {
        self.last_external_write.store(at, Ordering::Relaxed);
    }
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}
