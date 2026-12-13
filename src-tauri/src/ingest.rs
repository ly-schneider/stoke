//! Where new mail arrives in the app: it wakes the triage worker, which sorts it, runs the
//! rules and the block list, asks the AI and notifies (see `triage`).

use stoke_core::{FolderRole, Id};

use crate::core::Core;

/// Messages that arrived since the last sync, first copies only (`SyncEvent::NewMessages`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewMessages {
    pub account_id: Id,
    pub folder_id: Id,
    pub role: FolderRole,
    pub message_ids: Vec<Id>,
}

/// Called for every batch of new mail. Cheap: the work happens in the triage worker, which
/// reads the messages from the store (their triage state is `pending`).
pub fn on_new_messages(core: &Core, batch: NewMessages) {
    tracing::debug!(
        account_id = batch.account_id,
        folder_id = batch.folder_id,
        count = batch.message_ids.len(),
        "new messages"
    );
    core.triage.wake();
}
