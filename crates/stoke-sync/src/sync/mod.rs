//! The sync algorithm, written against [`ImapSession`] so tests can run it on a fake server.

pub(crate) mod body;
pub(crate) mod folder;
pub(crate) mod ops;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use stoke_core::types::{FolderRole, Id};
use stoke_core::{IngestReport, Store};
use tokio::sync::broadcast;

use crate::config::EngineConfig;
use crate::error::{Error, Result};
use crate::events::SyncEvent;
use crate::imap::ImapSession;
use crate::mime::parse::envelope_to_incoming;

/// What every sync step needs besides the session.
pub(crate) struct Ctx<'a> {
    pub store: &'a Arc<Store>,
    pub account_id: Id,
    pub events: &'a broadcast::Sender<SyncEvent>,
    pub config: &'a EngineConfig,
}

impl Ctx<'_> {
    pub fn emit(&self, event: SyncEvent) {
        // No subscriber is fine.
        let _ = self.events.send(event);
    }

    pub fn mail_changed(&self, thread_ids: Vec<Id>) {
        self.emit(SyncEvent::MailChanged {
            account_id: self.account_id,
            thread_ids,
        });
    }
}

/// Runs a synchronous store call on the blocking pool.
pub(crate) async fn db<T, F>(store: &Arc<Store>, f: F) -> Result<T>
where
    F: FnOnce(&Store) -> stoke_core::Result<T> + Send + 'static,
    T: Send + 'static,
{
    let store = Arc::clone(store);
    tokio::task::spawn_blocking(move || f(&store))
        .await
        .map_err(Error::internal)?
        .map_err(Error::from)
}

pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// Selects `path` unless it is already selected.
pub(crate) async fn ensure_selected<S: ImapSession>(session: &mut S, path: &str) -> Result<()> {
    if session.selected() != Some(path) {
        session.select(path).await?;
    }
    Ok(())
}

/// Fetches envelopes for `uids` of the selected folder and writes them to the store in one
/// transaction. Messages flagged `\Deleted` are skipped.
pub(crate) async fn fetch_and_store<S: ImapSession>(
    cx: &Ctx<'_>,
    session: &mut S,
    folder_id: Id,
    uids: &[u32],
) -> Result<IngestReport> {
    if uids.is_empty() {
        return Ok(IngestReport::default());
    }
    let envelopes = session.fetch_envelopes(uids).await?;
    let now = now_ms();
    let incoming: Vec<_> = envelopes
        .iter()
        .filter(|e| !e.deleted)
        .map(|e| envelope_to_incoming(e, now))
        .collect();
    if incoming.is_empty() {
        return Ok(IngestReport::default());
    }
    let report = db(cx.store, move |s| s.messages_upsert(folder_id, &incoming)).await?;
    if !report.thread_ids.is_empty() {
        cx.mail_changed(report.thread_ids.clone());
    }
    Ok(report)
}

/// Roles whose new mail is offered for body prefetch.
pub(crate) fn prefetch_role(role: FolderRole) -> bool {
    matches!(
        role,
        FolderRole::Inbox | FolderRole::Custom | FolderRole::Sent | FolderRole::Archive
    )
}
