//! Stoke's data layer: types, the SQLite store, threading, queries, search, the ops queue,
//! the activity log, drafts, contacts, rules, settings and the triage state. No network.
//!
//! Everything goes through [`Store`]. The app opens it with `Store::open` (creates and
//! migrates); the `stoke` CLI uses `Store::open_existing` (neither). Share it in an `Arc` and
//! call its methods from any thread; they are synchronous. The methods are grouped by module:
//!
//! - [`accounts`]: accounts, folder lists (`folders_sync`), per-folder sync state.
//! - [`ingest`]: what the sync engine writes (`messages_upsert`, `messages_remove_uids`,
//!   `messages_apply_remote_flags`, `message_store_body`) and reads back (`folder_uids`,
//!   `message_locations`, `messages_missing_body`, `folder_pending_uids`).
//! - [`queries`]: `threads_list`, `thread_get`, `thread_summary`, `search`, attachments.
//! - [`actions`]: `apply_thread_action`, `apply_rule`, `snooze_wake_due`.
//! - [`ops`]: the queue the sync engine drains (`ops_claim_next`, `ops_mark_done`, ...).
//! - [`activity`]: the log of MCP and rule changes, `activity_undo`, and
//!   `capture_activity` to learn which entries a write produced.
//! - [`triage`]: sorting incoming mail once (`triage_next`, `triage_record`).
//! - [`sift`]: Sichten, the inbox as cards with sender history, and one undoable step per
//!   decision (`sift_queue_facts`, `sift_apply`).
//! - [`drafts`], [`contacts`], [`rules`], [`settings`].
//!
//! Callers that may see only some accounts (MCP) use the `_scoped` variants
//! (`threads_list_scoped`, `search_scoped`, `activity_list_scoped`, `contacts_list_scoped`,
//! `contact_get_scoped`); their pages and counts never include the other accounts.
//!
//! Changes with origin `mcp` or `rule` are always written to the activity log with the
//! state needed to undo them. The `send` op can only be enqueued with the `send` feature.

/// Generates `as_str`, `parse`, `ALL` and the SQLite conversions for an enum stored as TEXT.
/// The strings must match the serde names; unit tests check that for every such enum.
macro_rules! text_enum {
    ($ty:ident { $($variant:ident => $s:literal),+ $(,)? }) => {
        impl $ty {
            pub const ALL: &'static [$ty] = &[$($ty::$variant),+];

            pub fn as_str(self) -> &'static str {
                match self { $($ty::$variant => $s),+ }
            }

            pub fn parse(s: &str) -> Option<Self> {
                match s { $($s => Some($ty::$variant),)+ _ => None }
            }
        }

        impl ::rusqlite::types::ToSql for $ty {
            fn to_sql(&self, a: ::rusqlite::types::Assign) -> ::rusqlite::Result<()> {
                a.assign_transient_text(self.as_str())
            }
        }

        impl ::rusqlite::types::FromSql for $ty {
            fn column_result(
                value: ::rusqlite::types::ValueRef<'_>,
            ) -> ::rusqlite::types::FromSqlResult<Self> {
                let s = value.as_str()?;
                $ty::parse(s).ok_or_else(|| {
                    ::rusqlite::types::FromSqlError::Other(
                        format!("unknown {} value {s:?}", stringify!($ty)).into(),
                    )
                })
            }
        }
    };
}

pub mod accounts;
pub mod actions;
pub mod activity;
pub mod contacts;
pub mod drafts;
mod error;
pub mod ingest;
pub mod ops;
pub mod queries;
pub mod rules;
mod schema;
mod search;
pub mod settings;
pub mod sift;
mod store;
mod threading;
pub mod triage;
pub mod types;
pub mod util;

#[cfg(test)]
mod testutil;

#[cfg(test)]
mod bench;

pub use accounts::{FolderInput, FolderSyncState};
pub use actions::ActionOutcome;
pub use activity::{ActivityInfo, ActivityKind, ActivityRef};
pub use drafts::{DraftAttachmentRecord, DraftFields, DraftRecord, NewDraftAttachment};
pub use error::{Error, Result};
pub use ingest::{
    AttachmentInput, BodyInput, IncomingMessage, IngestReport, InsertedMessage, MessageFacts,
    MessageHeaders, MessageLocation, RemoteFlags,
};
pub use ops::{FailOutcome, ImapFlag, MAX_ATTEMPTS, Op, OpKind, OpPayload, OpResult, OpStatus};
pub use queries::{AttachmentRecord, MAX_PAGE, MessageRecord};
pub use rules::{RuleHit, evaluate as evaluate_rules};
pub use schema::SCHEMA_VERSION;
pub use settings::{
    DEFAULT_AI_MODEL, DEFAULT_MCP_COMMAND, SettingsRuntime, UNDO_SEND_CHOICES, default_settings,
};
pub use sift::{
    FiledFolderInfo, SIFT_MAX_TARGETS, SiftAssessFacts, SiftCardFacts, SiftCheck, SiftOutcome,
    SiftQueueFacts, UnsubscribeSource,
};
pub use store::Store;
pub use triage::{
    Decider, TRIAGE_TEXT_CHARS, TriageCounts, TriageItem, TriageReport, TriageResult, TriageState,
};
pub use types::*;
