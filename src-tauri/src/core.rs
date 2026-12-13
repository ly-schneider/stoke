//! The app's command logic, independent of Tauri windows so it can be tested against an
//! in-memory store. Commands in `commands.rs` only move arguments in and results out.
//!
//! Every method is blocking (store calls, and engine calls waited on with `block_on`), so
//! commands run them on the blocking thread pool, never on the main thread or inside an
//! async task.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use stoke_core::{Id, StokeEvent, Store};
use stoke_sync::SecretStore;

use crate::ai::{AiConfig, AiState};
use crate::desktop::Desktop;
use crate::engine::{EngineError, EngineFuture, MailEngine};
use crate::events::EventSink;
use crate::paths::Paths;
use crate::render::RemoteImages;
use crate::triage::TriageHandle;

pub struct Core {
    pub store: Arc<Store>,
    pub engine: Arc<dyn MailEngine>,
    /// The Keychain (names from `stoke_sync::secrets`); blocking calls.
    pub secrets: Arc<dyn SecretStore>,
    pub desktop: Arc<dyn Desktop>,
    pub events: Arc<dyn EventSink>,
    pub images: RemoteImages,
    pub paths: Paths,
    /// For one-click unsubscribe; see `net::client`.
    pub http: reqwest::Client,
    /// `None` keeps the default command.
    pub(crate) mcp_command: Option<String>,
    pub(crate) ai: AiState,
    pub triage: TriageHandle,
    /// Body downloads by message: running, or failed at a time. A render asks once per
    /// message, not once per render.
    pub(crate) fetching: Arc<Mutex<HashMap<Id, BodyFetch>>>,
    /// Where Spark keeps its data, looked up when the import screen asks.
    pub(crate) spark_dir: fn() -> Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BodyFetch {
    Running,
    Failed(Instant),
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
    pub spark_dir: fn() -> Option<PathBuf>,
    pub ai: AiConfig,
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
            ai: AiState::new(parts.ai),
            triage: TriageHandle::default(),
            fetching: Arc::default(),
            spark_dir: parts.spark_dir,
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
        let mut ids = account_ids.to_vec();
        ids.sort_unstable();
        ids.dedup();
        for id in ids {
            self.engine.ops_changed(Some(id));
        }
    }
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}
