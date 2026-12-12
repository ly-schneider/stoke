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
mod journal;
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

/// Opens an existing database. Never creates one: a missing file means Stoke was not set up
/// yet, or the path is wrong.
pub fn open_store(path: &Path) -> Result<Arc<Store>, SetupError> {
    if !path.is_file() {
        return Err(SetupError::Missing(path.to_path_buf()));
    }
    Store::open(path)
        .map(Arc::new)
        .map_err(|source| SetupError::Open {
            path: path.to_path_buf(),
            source,
        })
}
