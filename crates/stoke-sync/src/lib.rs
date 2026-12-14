//! Stoke's mail engine: IMAP sync, IDLE, SMTP send, MIME, the Keychain, and draining the ops
//! queue of `stoke-core`.
//!
//! The app creates one [`Engine`] with the store and a cache directory, subscribes to its
//! [`SyncEvent`]s and calls [`Engine::start`] inside the Tokio runtime:
//!
//! ```no_run
//! # async fn run(store: std::sync::Arc<stoke_core::Store>) -> stoke_sync::Result<()> {
//! let engine = stoke_sync::Engine::new(store, "/path/to/cache");
//! let mut events = engine.subscribe();
//! engine.start().await?;
//! while let Ok(event) = events.recv().await {
//!     // map to StokeEvent, run rules/AI on NewMessages, ...
//! #   let _ = event;
//! }
//! # Ok(()) }
//! ```
//!
//! After local changes the app calls [`Engine::ops_changed`]; after adding, editing or removing
//! an account [`Engine::reload_accounts`]; after storing a new password [`Engine::sync_now`].
//! Opening a message whose body is missing calls [`Engine::fetch_body`]; serving an attachment
//! calls [`Engine::fetch_attachment`].
//!
//! This crate drains `send` ops but offers no way to enqueue one.

mod config;
mod engine;
mod error;
mod events;
mod folders;
pub mod imap;
pub mod mime;
mod quarantine;
pub mod secrets;
pub mod smtp;
mod sync;
mod utf7;

#[cfg(test)]
mod engine_tests;
#[cfg(test)]
mod testutil;

pub use config::EngineConfig;
pub use engine::{AccountTestError, Engine, test_account};
pub use error::{Error, Result, Server};
pub use events::SyncEvent;
pub use folders::plan_folders;
pub use mime::build::OutgoingEnvelope;
pub use quarantine::quarantine_attachment;
pub use secrets::{Keychain, MemorySecrets, Secret, SecretStore, account_password_name};
