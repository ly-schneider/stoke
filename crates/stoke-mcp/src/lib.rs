//! The `stoke` CLI. `stoke mcp` is a stdio MCP server that lets Claude read and organise the
//! owner's mail in Stoke's local database and write drafts.
//!
//! It cannot send mail, by construction: `stoke-core` is used without its `send` feature (so
//! the one function that queues a `send` op does not exist here), the crate depends on neither
//! `stoke-sync` nor any mail-transport or HTTP client crate, and the server opens no network
//! connection. `tests/no_send.rs` checks all of this.
//!
//! Every tool goes through [`gate`], which reads the owner's permission switches and each
//! account's access level fresh for every call.

pub mod access;
pub mod error;
mod gate;
pub mod heartbeat;
pub mod paths;
pub mod server;
mod service;
mod text;
pub mod tools;

pub use error::{SetupError, ToolError};
pub use service::Service;

use std::path::Path;
use std::sync::Arc;

use stoke_core::Store;

/// Opens an existing database without creating or migrating it: the app owns the schema.
pub fn open_store(path: &Path) -> Result<Arc<Store>, SetupError> {
    Store::open_existing(path)
        .map(Arc::new)
        .map_err(|source| match source {
            stoke_core::Error::DatabaseMissing { path } => SetupError::Missing(path),
            stoke_core::Error::SchemaTooOld { found, expected } => SetupError::AppBehind {
                path: path.to_path_buf(),
                found,
                expected,
            },
            stoke_core::Error::SchemaTooNew { found, supported } => SetupError::CliBehind {
                path: path.to_path_buf(),
                found,
                supported,
            },
            source => SetupError::Open {
                path: path.to_path_buf(),
                source,
            },
        })
}
