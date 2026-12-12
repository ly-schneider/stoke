//! Where new mail arrives in the app. Rules, AI classification and notifications hook in
//! here (a later package); today it only logs.

use stoke_core::{FolderRole, Id, Store};

/// Messages that arrived since the last sync, first copies only (`SyncEvent::NewMessages`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewMessages {
    pub account_id: Id,
    pub folder_id: Id,
    pub role: FolderRole,
    pub message_ids: Vec<Id>,
}

/// Runs on a blocking thread for every batch of new mail. The UI already got `mailChanged`
/// for the account; anything this changes must emit its own events.
pub fn on_new_messages(_store: &Store, batch: NewMessages) {
    tracing::debug!(
        account_id = batch.account_id,
        folder_id = batch.folder_id,
        count = batch.message_ids.len(),
        "new messages"
    );
}
