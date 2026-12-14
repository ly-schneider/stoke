//! The real engine: `stoke_sync::Engine` behind [`MailEngine`], and the task that turns its
//! [`SyncEvent`]s into [`StokeEvent`]s for the webview.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use stoke_core::{AccountInput, AccountState, Id, OpKind, StokeEvent};
use stoke_sync::{Engine, SyncEvent};
use tokio::sync::broadcast::error::RecvError;
use tokio::time::Instant;

use crate::core::Core;
use crate::engine::{EngineError, EngineFuture, MailEngine};
use crate::ingest::{NewMessages, on_new_messages};

pub struct SyncEngine(Engine);

impl SyncEngine {
    pub fn new(engine: Engine) -> Self {
        SyncEngine(engine)
    }
}

impl MailEngine for SyncEngine {
    fn test_account<'a>(
        &'a self,
        input: &'a AccountInput,
        password: &'a str,
    ) -> EngineFuture<'a, ()> {
        Box::pin(async move {
            self.0
                .test_account(input, password)
                .await
                .map_err(EngineError::from_display)
        })
    }

    fn accounts_changed(&self) -> EngineFuture<'_, ()> {
        Box::pin(async move {
            self.0
                .reload_accounts()
                .await
                .map_err(EngineError::from_display)
        })
    }

    fn sync_now(&self, account_id: Option<Id>) {
        self.0.sync_now(account_id);
    }

    fn ops_changed(&self, account_id: Option<Id>) {
        self.0.ops_changed(account_id);
    }

    fn fetch_body(&self, message_id: Id) -> EngineFuture<'_, ()> {
        Box::pin(async move {
            self.0
                .fetch_body(message_id)
                .await
                .map_err(EngineError::from_display)
        })
    }

    fn fetch_attachment(&self, attachment_id: Id) -> EngineFuture<'_, PathBuf> {
        Box::pin(async move {
            self.0
                .fetch_attachment(attachment_id)
                .await
                .map_err(EngineError::from_display)
        })
    }

    fn stop(&self) -> EngineFuture<'_, ()> {
        Box::pin(async move {
            self.0.stop().await;
            Ok(())
        })
    }
}

/// The first `mailChanged` of a burst waits this long for company.
const GATHER: Duration = Duration::from_millis(250);
/// During a long burst (a first sync) the UI hears at most this often.
const MIN_INTERVAL: Duration = Duration::from_secs(1);

/// Collects engine events and hands them out coalesced: one `mailChanged` for all accounts
/// touched in a window and the latest `syncState` per account. Failures pass at once.
#[derive(Debug, Default)]
pub struct EventPump {
    mail: BTreeSet<Id>,
    states: BTreeMap<Id, AccountState>,
    /// Events were lost (the receiver lagged): refresh everything.
    everything: bool,
    since: Option<Instant>,
    last_flush: Option<Instant>,
}

impl EventPump {
    /// Takes one engine event. Returns what must go out at once; new mail is handed to the
    /// ingest hook through `new_mail`.
    pub fn take(
        &mut self,
        event: SyncEvent,
        now: Instant,
        new_mail: &mut Vec<NewMessages>,
    ) -> Option<StokeEvent> {
        match event {
            SyncEvent::OpFailed {
                account_id,
                kind,
                error,
                ..
            } => {
                self.mark(now);
                self.mail.insert(account_id);
                return Some(StokeEvent::OpFailed {
                    account_id,
                    message: op_failed_message(kind, &error),
                });
            }
            SyncEvent::AccountState { account_id, state } => {
                self.states.insert(account_id, state);
            }
            SyncEvent::FoldersChanged { account_id }
            | SyncEvent::MailChanged { account_id, .. }
            | SyncEvent::MessageSent { account_id, .. } => {
                self.mail.insert(account_id);
            }
            SyncEvent::NewMessages {
                account_id,
                folder_id,
                role,
                message_ids,
            } => {
                self.mail.insert(account_id);
                new_mail.push(NewMessages {
                    account_id,
                    folder_id,
                    role,
                    message_ids,
                });
            }
        }
        self.mark(now);
        None
    }

    pub fn lagged(&mut self, now: Instant) {
        self.everything = true;
        self.mark(now);
    }

    fn mark(&mut self, now: Instant) {
        self.since.get_or_insert(now);
    }

    /// When the collected events should go out, if any are waiting.
    pub fn due(&self) -> Option<Instant> {
        let since = self.since?;
        let after_gather = since + GATHER;
        Some(match self.last_flush {
            Some(last) => after_gather.max(last + MIN_INTERVAL),
            None => after_gather,
        })
    }

    pub fn flush(
        &mut self,
        now: Instant,
        all_accounts: impl FnOnce() -> Vec<Id>,
    ) -> Vec<StokeEvent> {
        let mut out: Vec<StokeEvent> = std::mem::take(&mut self.states)
            .into_iter()
            .map(|(account_id, state)| StokeEvent::SyncState { account_id, state })
            .collect();
        let mut accounts: Vec<Id> = std::mem::take(&mut self.mail).into_iter().collect();
        if std::mem::take(&mut self.everything) {
            out.push(StokeEvent::AccountsChanged);
            accounts = all_accounts();
        }
        if !accounts.is_empty() {
            out.push(StokeEvent::MailChanged {
                account_ids: accounts,
            });
        }
        self.since = None;
        self.last_flush = Some(now);
        out
    }
}

/// What could not be done, for the toast. The engine's own reason follows when it has one.
pub fn op_failed_message(kind: OpKind, error: &str) -> String {
    let what = match kind {
        OpKind::SetFlags => "Markierung auf dem Server fehlgeschlagen",
        OpKind::Move => "Verschieben auf dem Server fehlgeschlagen",
        OpKind::Delete => "Endgültiges Löschen auf dem Server fehlgeschlagen",
        OpKind::AppendDraft => "Entwurf konnte nicht auf dem Server gespeichert werden",
        OpKind::DeleteDraft => "Entwurf konnte nicht vom Server gelöscht werden",
        OpKind::Send => "Senden fehlgeschlagen, die Nachricht liegt wieder bei den Entwürfen",
    };
    let flattened = error.split_whitespace().collect::<Vec<_>>().join(" ");
    if flattened.is_empty() {
        return format!("{what}.");
    }
    let truncated = flattened.chars().count() > 157;
    let mut reason: String = flattened.chars().take(157).collect();
    if truncated {
        reason.push('…');
    }
    format!("{what}: {reason}")
}

/// Forwards engine events to the webview until the engine is dropped. Spawn it before
/// `start`, so no event of the first sync is missed.
pub async fn forward_events(mut rx: tokio::sync::broadcast::Receiver<SyncEvent>, core: Arc<Core>) {
    let mut pump = EventPump::default();
    loop {
        let deadline = pump.due();
        let flush_at = tokio::time::sleep_until(
            deadline.unwrap_or_else(|| Instant::now() + Duration::from_secs(3600)),
        );
        tokio::select! {
            received = rx.recv() => {
                let mut new_mail = Vec::new();
                match received {
                    Ok(event) => {
                        if let SyncEvent::MessageSent { attachment_paths, .. } = &event {
                            core.forget_sent_attachments(attachment_paths);
                        }
                        if let Some(urgent) = pump.take(event, Instant::now(), &mut new_mail) {
                            core.emit(urgent);
                        }
                    }
                    Err(RecvError::Lagged(missed)) => {
                        tracing::warn!(missed, "engine events lost; refreshing everything");
                        pump.lagged(Instant::now());
                    }
                    Err(RecvError::Closed) => break,
                }
                for batch in new_mail {
                    on_new_messages(&core, batch);
                }
            }
            () = flush_at, if deadline.is_some() => {
                let c = Arc::clone(&core);
                for event in pump.flush(Instant::now(), move || c.all_account_ids()) {
                    if matches!(event, StokeEvent::MailChanged { .. }) {
                        // Sync activity: new or changed mail may wait for sorting.
                        core.triage.wake();
                    }
                    core.emit(event);
                }
            }
        }
    }
}

/// Starts the engine's workers; a failure is logged and the app keeps working offline.
pub fn start(engine: Engine) {
    tauri::async_runtime::spawn(async move {
        if let Err(e) = engine.start().await {
            tracing::error!(error = %e, "sync engine did not start");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use stoke_core::FolderRole;

    fn mail(account_id: Id) -> SyncEvent {
        SyncEvent::MailChanged {
            account_id,
            thread_ids: vec![1],
        }
    }

    #[test]
    fn a_burst_becomes_one_mail_changed_and_the_latest_state() {
        let t0 = Instant::now();
        let mut pump = EventPump::default();
        let mut new_mail = Vec::new();
        assert_eq!(pump.due(), None);
        for i in 0..5_000 {
            assert!(pump.take(mail(1 + i % 2), t0, &mut new_mail).is_none());
        }
        for done in [10, 500, 900] {
            pump.take(
                SyncEvent::AccountState {
                    account_id: 1,
                    state: AccountState::Syncing { done, total: 900 },
                },
                t0,
                &mut new_mail,
            );
        }
        pump.take(
            SyncEvent::FoldersChanged { account_id: 3 },
            t0,
            &mut new_mail,
        );
        pump.take(
            SyncEvent::MessageSent {
                account_id: 4,
                draft_id: 9,
                attachment_paths: Vec::new(),
            },
            t0,
            &mut new_mail,
        );
        assert_eq!(pump.due(), Some(t0 + GATHER));
        let out = pump.flush(t0 + GATHER, Vec::new);
        assert_eq!(
            out,
            vec![
                StokeEvent::SyncState {
                    account_id: 1,
                    state: AccountState::Syncing {
                        done: 900,
                        total: 900
                    }
                },
                StokeEvent::MailChanged {
                    account_ids: vec![1, 2, 3, 4]
                },
            ]
        );
        assert_eq!(pump.due(), None);
        assert!(new_mail.is_empty());
    }

    #[test]
    fn during_a_long_burst_the_ui_hears_at_most_once_a_second() {
        let t0 = Instant::now();
        let mut pump = EventPump::default();
        let mut sink = Vec::new();
        pump.take(mail(1), t0, &mut sink);
        let first = t0 + GATHER;
        pump.flush(first, Vec::new);
        pump.take(mail(1), first, &mut sink);
        assert_eq!(pump.due(), Some(first + MIN_INTERVAL));
    }

    #[test]
    fn failures_go_out_at_once_and_new_mail_reaches_the_hook() {
        let t0 = Instant::now();
        let mut pump = EventPump::default();
        let mut new_mail = Vec::new();
        let now = pump.take(
            SyncEvent::OpFailed {
                account_id: 2,
                op_id: 7,
                kind: OpKind::Move,
                error: "Der Server hat abgelehnt: NO [TRYCREATE]".into(),
            },
            t0,
            &mut new_mail,
        );
        assert_eq!(
            now,
            Some(StokeEvent::OpFailed {
                account_id: 2,
                message: "Verschieben auf dem Server fehlgeschlagen: Der Server hat abgelehnt: NO [TRYCREATE]".into()
            })
        );
        pump.take(
            SyncEvent::NewMessages {
                account_id: 2,
                folder_id: 5,
                role: FolderRole::Inbox,
                message_ids: vec![11, 12],
            },
            t0,
            &mut new_mail,
        );
        assert_eq!(new_mail.len(), 1);
        assert_eq!(new_mail[0].message_ids, vec![11, 12]);
        assert_eq!(
            pump.flush(t0, Vec::new),
            vec![StokeEvent::MailChanged {
                account_ids: vec![2]
            }],
            "the rollback shows up in the lists"
        );
    }

    #[test]
    fn a_rejected_send_announces_the_smtp_reason_and_refreshes_drafts() {
        let t0 = Instant::now();
        let mut pump = EventPump::default();
        let mut new_mail = Vec::new();
        assert_eq!(
            pump.take(
                SyncEvent::OpFailed {
                    account_id: 2,
                    op_id: 7,
                    kind: OpKind::Send,
                    error: "Der Server hat abgelehnt: 550 Mailbox unavailable".into(),
                },
                t0,
                &mut new_mail,
            ),
            Some(StokeEvent::OpFailed {
                account_id: 2,
                message: "Senden fehlgeschlagen, die Nachricht liegt wieder bei den Entwürfen: Der Server hat abgelehnt: 550 Mailbox unavailable".into(),
            })
        );
        assert_eq!(
            pump.flush(t0, Vec::new),
            vec![StokeEvent::MailChanged {
                account_ids: vec![2]
            }],
            "draft queries refresh after rollback"
        );
    }

    #[test]
    fn lost_events_refresh_everything() {
        let t0 = Instant::now();
        let mut pump = EventPump::default();
        pump.lagged(t0);
        assert_eq!(
            pump.flush(t0, || vec![1, 2, 3]),
            vec![
                StokeEvent::AccountsChanged,
                StokeEvent::MailChanged {
                    account_ids: vec![1, 2, 3]
                }
            ]
        );
    }

    #[test]
    fn op_failure_messages_name_the_action() {
        assert_eq!(
            op_failed_message(OpKind::Send, "Der Server antwortet nicht."),
            "Senden fehlgeschlagen, die Nachricht liegt wieder bei den Entwürfen: Der Server antwortet nicht."
        );
        assert_eq!(
            op_failed_message(OpKind::SetFlags, ""),
            "Markierung auf dem Server fehlgeschlagen."
        );
        assert_eq!(
            op_failed_message(OpKind::Delete, &"x".repeat(500)),
            format!(
                "Endgültiges Löschen auf dem Server fehlgeschlagen: {}…",
                "x".repeat(157)
            )
        );
        let line = op_failed_message(OpKind::Send, "550 Mailbox\nunavailable");
        assert_eq!(
            line,
            "Senden fehlgeschlagen, die Nachricht liegt wieder bei den Entwürfen: 550 Mailbox unavailable"
        );
        assert!(!line.contains('\n'));
    }

    #[tokio::test(start_paused = true)]
    async fn forwarding_coalesces_over_time() {
        let app = crate::testutil::TestApp::new();
        let core = Arc::clone(&app.core);
        let (tx, rx) = tokio::sync::broadcast::channel(16);
        tokio::spawn(forward_events(rx, Arc::clone(&core)));
        for _ in 0..10 {
            tx.send(mail(app.account)).unwrap();
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(app.events.take().is_empty(), "still gathering");
        tokio::time::sleep(GATHER).await;
        assert_eq!(
            app.events.take(),
            vec![StokeEvent::MailChanged {
                account_ids: vec![app.account]
            }]
        );
    }
}
