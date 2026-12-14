use std::path::PathBuf;

use stoke_core::OpKind;
use stoke_core::types::{AccountState, FolderRole, Id};

/// What the engine tells the app. Subscribe with `Engine::subscribe`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncEvent {
    /// The account's connection state changed (also written to the store).
    AccountState { account_id: Id, state: AccountState },
    /// The folder list of the account changed.
    FoldersChanged { account_id: Id },
    /// Mail of the account changed; `thread_ids` are the affected threads (may be empty when
    /// the change cannot be narrowed down, for example after a folder reset).
    MailChanged { account_id: Id, thread_ids: Vec<Id> },
    /// Messages that arrived since the last sync (not the first sync or a back-fill), first
    /// copies only. Run rules, AI and notifications on these.
    NewMessages {
        account_id: Id,
        folder_id: Id,
        role: FolderRole,
        message_ids: Vec<Id>,
    },
    /// An op failed for good and its local change was rolled back. `error` is the engine's
    /// German message; the app may phrase its own.
    OpFailed {
        account_id: Id,
        op_id: Id,
        kind: OpKind,
        error: String,
    },
    /// A draft went out over SMTP.
    MessageSent {
        account_id: Id,
        draft_id: Id,
        attachment_paths: Vec<PathBuf>,
    },
}
