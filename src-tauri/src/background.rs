//! Timers: wake snoozed threads, notice what the `stoke` CLI (MCP) wrote to the database, and
//! follow its heartbeat.

use std::sync::Arc;
use std::time::{Duration, Instant};

use stoke_core::{Id, MailboxView, StokeEvent, ThreadFilter, ThreadQuery, UnifiedRole};
use stoke_privacy::{PREVIEW_CHARS, visible_preview};

use crate::core::{Core, now_ms};
use crate::error::AppResult;

const SNOOZE_EVERY: Duration = Duration::from_secs(30);
const WATCH_EVERY: Duration = Duration::from_millis(1500);
const KEEP_FINISHED_OPS_MS: i64 = 7 * 24 * 3600 * 1000;
const SNIPPET_REPAIR_IDLE: Duration = Duration::from_secs(30);
const SNIPPET_REPAIR_PAUSE: Duration = Duration::from_millis(200);
const SNIPPET_REPAIR_NOTIFY: Duration = Duration::from_secs(1);
const SNIPPET_REPAIR_BATCH: u32 = 16;

/// What the watcher saw last.
#[derive(Debug, Default, Clone, Copy)]
pub struct WatchState {
    data_version: Option<i64>,
    last_activity: Id,
    mcp_connected: Option<bool>,
    badge: Option<i64>,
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
        self.emit(StokeEvent::MailChanged {
            account_ids: self.all_account_ids(),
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
        self.engine.ops_changed(None);
        Ok(true)
    }

    /// Emits `settingsChanged` when an MCP client comes or goes (`mcp.connected`). The first
    /// look only sets the baseline: the UI reads the settings when it starts.
    pub fn check_mcp_presence(&self, state: &mut WatchState) -> bool {
        let connected = self.mcp_connected();
        let flipped = state
            .mcp_connected
            .is_some_and(|before| before != connected);
        state.mcp_connected = Some(connected);
        if flipped {
            self.emit(StokeEvent::SettingsChanged);
        }
        flipped
    }

    /// The Dock badge shows the unread threads of the unified inbox.
    pub fn update_badge(&self, state: &mut WatchState) {
        let query = ThreadQuery {
            view: MailboxView::Unified {
                role: UnifiedRole::Inbox,
            },
            filter: ThreadFilter::All,
            limit: 1,
            cursor: None,
        };
        let Ok(page) = self.store.threads_list(&query) else {
            return;
        };
        if state.badge != Some(page.unread) {
            state.badge = Some(page.unread);
            self.desktop
                .set_badge((page.unread > 0).then_some(page.unread));
        }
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
    let snippets = Arc::clone(&core);
    tauri::async_runtime::spawn(async move {
        let mut last_notification = Instant::now();
        loop {
            let repaired = blocking(&snippets, |c| {
                let pending = match c.store.message_html_snippets_pending(SNIPPET_REPAIR_BATCH) {
                    Ok(pending) => pending,
                    Err(error) => {
                        tracing::warn!(%error, "load pending HTML snippets");
                        return (false, false);
                    }
                };
                let has_pending = !pending.is_empty();
                let mut changed = false;
                for item in pending {
                    let preview = visible_preview(&item.html, PREVIEW_CHARS);
                    match c.store.message_set_html_snippet(&item, &preview) {
                        Ok(updated) => changed |= updated,
                        Err(error) => tracing::warn!(%error, message_id = item.message_id, "repair HTML snippet"),
                    }
                }
                (has_pending, changed)
            })
            .await;
            let (has_pending, changed) = repaired.unwrap_or((false, false));
            let mut notified = false;
            if changed && last_notification.elapsed() >= SNIPPET_REPAIR_NOTIFY {
                snippets.mail_changed(Vec::new());
                last_notification = Instant::now();
                notified = true;
            }
            if !has_pending {
                if changed && !notified {
                    snippets.mail_changed(Vec::new());
                    last_notification = Instant::now();
                }
                tokio::time::sleep(SNIPPET_REPAIR_IDLE).await;
            } else {
                tokio::time::sleep(SNIPPET_REPAIR_PAUSE).await;
            }
        }
    });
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
                c.check_mcp_presence(&mut state);
                c.update_badge(&mut state);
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
