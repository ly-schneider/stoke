//! Timers: wake snoozed threads, and notice what the `stoke` CLI (MCP) wrote to the database.

use std::sync::Arc;
use std::time::Duration;

use stoke_core::{Id, StokeEvent};

use crate::core::{Core, now_ms};
use crate::error::AppResult;

const SNOOZE_EVERY: Duration = Duration::from_secs(30);
const WATCH_EVERY: Duration = Duration::from_millis(1500);
const KEEP_FINISHED_OPS_MS: i64 = 7 * 24 * 3600 * 1000;

/// What the watcher saw last.
#[derive(Debug, Default, Clone, Copy)]
pub struct WatchState {
    data_version: Option<i64>,
    last_activity: Id,
}

impl Core {
    /// Ends due snoozes and tells the UI about the threads that came back.
    pub fn wake_snoozed(&self) -> AppResult<Vec<Id>> {
        let woken = self.store.snooze_wake_due()?;
        if !woken.is_empty() {
            let accounts = woken
                .iter()
                .filter_map(|t| self.store.thread_summary(*t).ok())
                .map(|s| s.account_id)
                .collect();
            self.mail_changed(accounts);
        }
        Ok(woken)
    }

    /// Checks `PRAGMA data_version`. When another process committed, refreshes every view,
    /// reports new MCP activity and wakes the engine for the ops MCP queued.
    pub fn check_external_writes(&self, state: &mut WatchState) -> AppResult<bool> {
        let version = self.store.data_version()?;
        let first = state.data_version.is_none();
        let changed = state.data_version.is_some_and(|v| v != version);
        state.data_version = Some(version);
        if first {
            state.last_activity = self.store.activity_list(1)?.first().map_or(0, |e| e.id);
            return Ok(false);
        }
        if !changed {
            return Ok(false);
        }
        self.note_external_write(now_ms());
        let accounts = self.all_account_ids();
        self.emit(StokeEvent::MailChanged {
            account_ids: accounts.clone(),
        });
        let mut fresh: Vec<_> = self
            .store
            .activity_list(50)?
            .into_iter()
            .filter(|e| e.id > state.last_activity)
            .collect();
        fresh.sort_by_key(|e| e.id);
        for entry in fresh {
            state.last_activity = state.last_activity.max(entry.id);
            self.emit(StokeEvent::Activity { entry });
        }
        self.kick(&accounts);
        Ok(true)
    }

    /// Housekeeping once per start.
    pub fn startup_cleanup(&self) {
        if let Err(e) = self.store.ops_prune(now_ms() - KEEP_FINISHED_OPS_MS) {
            tracing::warn!(error = %e, "prune ops");
        }
    }
}

async fn blocking<T: Send + 'static>(
    core: &Arc<Core>,
    f: impl FnOnce(&Core) -> T + Send + 'static,
) -> Option<T> {
    let core = Arc::clone(core);
    tauri::async_runtime::spawn_blocking(move || f(&core))
        .await
        .ok()
}

pub fn start(core: Arc<Core>) {
    let snooze = Arc::clone(&core);
    tauri::async_runtime::spawn(async move {
        let mut tick = tokio::time::interval(SNOOZE_EVERY);
        loop {
            tick.tick().await;
            if let Some(Err(e)) = blocking(&snooze, |c| c.wake_snoozed()).await {
                tracing::warn!(error = %e, "wake snoozed");
            }
        }
    });
    tauri::async_runtime::spawn(async move {
        let mut state = WatchState::default();
        let mut tick = tokio::time::interval(WATCH_EVERY);
        loop {
            tick.tick().await;
            let result = blocking(&core, move |c| {
                let r = c.check_external_writes(&mut state);
                (r, state)
            })
            .await;
            if let Some((r, next)) = result {
                state = next;
                if let Err(e) = r {
                    tracing::warn!(error = %e, "watch data_version");
                }
            }
        }
    });
}
