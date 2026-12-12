//! The seam between the command logic and whatever talks to mail servers: [`crate::sync`]'s
//! adapter over `stoke-sync` in normal use, [`crate::demo::DemoEngine`] with `STOKE_DEMO=1`,
//! a fake in tests.
//!
//! Passwords are not part of it: `Core` keeps them in the Keychain under the names of
//! `stoke_sync::secrets`, where the engine reads them.

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;

use stoke_core::{AccountInput, Id};

pub type EngineFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, EngineError>> + Send + 'a>>;

/// A short German message fit to show to the user. Never contains a password.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct EngineError(pub String);

impl EngineError {
    pub fn from_display(e: impl std::fmt::Display) -> Self {
        EngineError(e.to_string())
    }
}

pub trait MailEngine: Send + Sync + 'static {
    /// Logs in to IMAP and SMTP with these settings and this password. Stores nothing.
    fn test_account<'a>(
        &'a self,
        input: &'a AccountInput,
        password: &'a str,
    ) -> EngineFuture<'a, ()>;

    /// Accounts were added, edited or removed: start, restart or stop their workers.
    fn accounts_changed(&self) -> EngineFuture<'_, ()>;

    /// Syncs one account (or all) soon; also retries one that waited for its password.
    fn sync_now(&self, account_id: Option<Id>);

    /// Wakes the ops drain after ops were queued, here or by the `stoke` CLI.
    fn ops_changed(&self, account_id: Option<Id>);

    /// Downloads the body of a message and stores it.
    fn fetch_body(&self, message_id: Id) -> EngineFuture<'_, ()>;

    /// Makes an attachment available under the attachment cache and returns its path.
    fn fetch_attachment(&self, attachment_id: Id) -> EngineFuture<'_, PathBuf>;

    /// Closes all connections; called once when the app quits.
    fn stop(&self) -> EngineFuture<'_, ()>;
}
