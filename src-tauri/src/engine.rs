//! The seam between the app and the sync engine (`stoke-sync`, not finished yet).
//!
//! The app calls [`MailEngine`] only for what needs a mail server. Everything else goes
//! straight to the store. Until the real engine exists, [`OfflineEngine`] does the local part
//! (Keychain, account state) and answers [`EngineError::NotConnected`] otherwise.
//!
//! The engine reports back through the store (bodies, attachment paths, op results) and
//! through the event callback the app gives it when it is constructed.

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;

use stoke_core::{Account, AccountInput, AccountState, Id, Store};

use crate::secrets::{SecretStore, account_password_key};

pub type EngineFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, EngineError>> + Send + 'a>>;

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("Noch nicht verbunden: Der Abgleich mit dem Mailserver ist noch nicht verfügbar.")]
    NotConnected,
    /// A short German message fit to show to the user. Never include passwords.
    #[error("{0}")]
    Failed(String),
}

/// Operations that need a mail server. Implementations must be cheap to call from any thread.
pub trait MailEngine: Send + Sync + 'static {
    /// Logs in to IMAP and SMTP with these settings. Stores nothing. Without a password, use
    /// the one stored for the existing account with this address (editing an account).
    fn test_account<'a>(
        &'a self,
        input: &'a AccountInput,
        password: Option<&'a str>,
    ) -> EngineFuture<'a, ()>;

    /// The account row was added or updated. Store the password in the Keychain when one is
    /// given, then (re)connect and start syncing.
    fn connect_account<'a>(
        &'a self,
        account: &'a Account,
        password: Option<&'a str>,
    ) -> EngineFuture<'a, ()>;

    /// The account is about to be removed: disconnect and delete its Keychain entry.
    fn disconnect_account(&self, account_id: Id) -> EngineFuture<'_, ()>;

    /// Syncs one account now, or every account with `None`.
    fn sync_now(&self, account_id: Option<Id>) -> EngineFuture<'_, ()>;

    /// Downloads the body of a message and stores it with `Store::message_store_body`.
    /// The app emits `mailChanged` when this resolves.
    fn fetch_body(&self, message_id: Id) -> EngineFuture<'_, ()>;

    /// Downloads an attachment into the attachment cache directory, records it with
    /// `Store::attachment_set_local_path` and returns the file path.
    fn fetch_attachment(&self, attachment_id: Id) -> EngineFuture<'_, PathBuf>;

    /// Ops were enqueued for this account (a send included): drain the queue soon. Must not
    /// block.
    fn ops_enqueued(&self, account_id: Id);
}

/// Stand-in until `stoke-sync` is wired in.
pub struct OfflineEngine {
    store: Arc<Store>,
    secrets: Arc<dyn SecretStore>,
}

impl OfflineEngine {
    pub fn new(store: Arc<Store>, secrets: Arc<dyn SecretStore>) -> Self {
        OfflineEngine { store, secrets }
    }
}

impl MailEngine for OfflineEngine {
    fn test_account<'a>(
        &'a self,
        _input: &'a AccountInput,
        _password: Option<&'a str>,
    ) -> EngineFuture<'a, ()> {
        Box::pin(async { Err(EngineError::NotConnected) })
    }

    fn connect_account<'a>(
        &'a self,
        account: &'a Account,
        password: Option<&'a str>,
    ) -> EngineFuture<'a, ()> {
        Box::pin(async move {
            if let Some(password) = password {
                self.secrets
                    .set(&account_password_key(account.id), password)
                    .map_err(|e| EngineError::Failed(e.to_string()))?;
            }
            self.store
                .account_set_state(account.id, &AccountState::Offline)
                .map_err(|e| EngineError::Failed(e.to_string()))
        })
    }

    fn disconnect_account(&self, account_id: Id) -> EngineFuture<'_, ()> {
        Box::pin(async move {
            self.secrets
                .delete(&account_password_key(account_id))
                .map_err(|e| EngineError::Failed(e.to_string()))
        })
    }

    fn sync_now(&self, _account_id: Option<Id>) -> EngineFuture<'_, ()> {
        Box::pin(async { Err(EngineError::NotConnected) })
    }

    fn fetch_body(&self, _message_id: Id) -> EngineFuture<'_, ()> {
        Box::pin(async { Err(EngineError::NotConnected) })
    }

    fn fetch_attachment(&self, _attachment_id: Id) -> EngineFuture<'_, PathBuf> {
        Box::pin(async { Err(EngineError::NotConnected) })
    }

    fn ops_enqueued(&self, _account_id: Id) {}
}
