//! The engine the app starts once: one worker per account (sync, ops, prefetch), one IDLE
//! connection per account, and an on-demand connection for bodies and attachments.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use stoke_core::types::{
    Account, AccountInput, AccountState, Folder, FolderRole, Id, ServerConfig,
};
use stoke_core::{AttachmentRecord, FailOutcome, MessageLocation, OpKind, OpStatus, Store};
use tokio::sync::{broadcast, mpsc};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::config::EngineConfig;
use crate::error::{Error, Result, Server};
use crate::events::SyncEvent;
use crate::folders::plan_folders;
use crate::imap::real::ImapConnector;
use crate::imap::{Connector, IdleEvent, ImapSession};
use crate::secrets::{Keychain, Secret, SecretStore, account_password_name};
use crate::smtp::{Mailer, SmtpMailer};
use crate::sync::ops::{OpEnv, execute};
use crate::sync::{Ctx, body, db, folder, now_ms, prefetch_role};

const EVENT_CAPACITY: usize = 1024;
/// A folder that failed with a server error is left alone this long.
const FOLDER_QUARANTINE: Duration = Duration::from_secs(30 * 60);
const STOP_GRACE: Duration = Duration::from_secs(5);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn backoff(failures: u32, max: Duration) -> Duration {
    let secs = 5u64.saturating_mul(1 << failures.clamp(1, 10).saturating_sub(1));
    Duration::from_secs(secs).min(max)
}

/// Errors after which the IMAP session cannot be used any more.
fn breaks_session(e: &Error) -> bool {
    e.is_connection() || matches!(e, Error::Auth(Server::Imap) | Error::NoPassword)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Command {
    SyncNow,
    InboxChanged,
    OpsChanged,
}

/// What makes a running worker obsolete when it changes.
type Servers = (ServerConfig, ServerConfig, String);

fn servers_of(a: &Account) -> Servers {
    (a.imap.clone(), a.smtp.clone(), a.email.clone())
}

struct WorkerHandle {
    servers: Servers,
    tx: mpsc::UnboundedSender<Command>,
    cancel: CancellationToken,
    task: JoinHandle<()>,
}

type FetchSlots<S> = HashMap<Id, Arc<tokio::sync::Mutex<FetchSlot<S>>>>;

struct FetchSlot<S> {
    session: Option<S>,
    last_used: Instant,
}

struct Inner<C: Connector, M: Mailer> {
    store: Arc<Store>,
    cache_dir: PathBuf,
    secrets: Arc<dyn SecretStore>,
    connector: C,
    mailer: M,
    config: EngineConfig,
    events: broadcast::Sender<SyncEvent>,
    workers: Mutex<HashMap<Id, WorkerHandle>>,
    fetchers: Mutex<FetchSlots<C::Session>>,
    reload: tokio::sync::Mutex<()>,
}

impl<C: Connector, M: Mailer> Inner<C, M> {
    fn emit(&self, event: SyncEvent) {
        let _ = self.events.send(event);
    }

    async fn password(&self, account_id: Id) -> Result<Secret> {
        let secrets = Arc::clone(&self.secrets);
        let name = account_password_name(account_id);
        tokio::task::spawn_blocking(move || secrets.get(&name))
            .await
            .map_err(Error::internal)??
            .ok_or(Error::NoPassword)
    }

    fn fetch_slot(&self, account_id: Id) -> Arc<tokio::sync::Mutex<FetchSlot<C::Session>>> {
        Arc::clone(lock(&self.fetchers).entry(account_id).or_insert_with(|| {
            Arc::new(tokio::sync::Mutex::new(FetchSlot {
                session: None,
                last_used: Instant::now(),
            }))
        }))
    }

    /// Closes the on-demand connection when it has not been used for a while.
    async fn reap_fetcher(&self, account_id: Id) {
        let slot = lock(&self.fetchers).get(&account_id).cloned();
        let Some(slot) = slot else { return };
        let Ok(mut guard) = slot.try_lock() else {
            return;
        };
        if guard.last_used.elapsed() >= self.config.fetch_idle_close
            && let Some(mut s) = guard.session.take()
        {
            s.logout().await;
        }
    }

    async fn close_fetcher(&self, account_id: Id) {
        let slot = lock(&self.fetchers).remove(&account_id);
        if let Some(slot) = slot
            && let Some(mut s) = slot.lock().await.session.take()
        {
            s.logout().await;
        }
    }
}

/// The sync engine. Cheap to clone; all clones drive the same workers.
pub struct Engine<C: Connector = ImapConnector, M: Mailer = SmtpMailer> {
    inner: Arc<Inner<C, M>>,
}

impl<C: Connector, M: Mailer> Clone for Engine<C, M> {
    fn clone(&self) -> Self {
        Engine {
            inner: Arc::clone(&self.inner),
        }
    }
}

impl Engine {
    /// The engine with real IMAP and SMTP connections and passwords from the Keychain.
    /// `cache_dir` holds attachment files and the outbox markers that prevent double sends.
    pub fn new(store: Arc<Store>, cache_dir: impl Into<PathBuf>) -> Self {
        Engine::with_parts(
            store,
            cache_dir,
            Arc::new(Keychain::default()),
            ImapConnector,
            SmtpMailer,
            EngineConfig::default(),
        )
    }
}

impl<C: Connector, M: Mailer> Engine<C, M> {
    pub fn with_parts(
        store: Arc<Store>,
        cache_dir: impl Into<PathBuf>,
        secrets: Arc<dyn SecretStore>,
        connector: C,
        mailer: M,
        config: EngineConfig,
    ) -> Self {
        let (events, _) = broadcast::channel(EVENT_CAPACITY);
        Engine {
            inner: Arc::new(Inner {
                store,
                cache_dir: cache_dir.into(),
                secrets,
                connector,
                mailer,
                config,
                events,
                workers: Mutex::new(HashMap::new()),
                fetchers: Mutex::new(HashMap::new()),
                reload: tokio::sync::Mutex::new(()),
            }),
        }
    }

    /// Events from now on. A receiver that falls behind by more than 1024 events gets
    /// `RecvError::Lagged`; treat that as "everything changed".
    pub fn subscribe(&self) -> broadcast::Receiver<SyncEvent> {
        self.inner.events.subscribe()
    }

    /// The secret store the engine reads passwords from.
    pub fn secrets(&self) -> Arc<dyn SecretStore> {
        Arc::clone(&self.inner.secrets)
    }

    /// Puts ops left running by a crash back into the queue and starts a worker per account.
    /// Call once, inside the Tokio runtime.
    pub async fn start(&self) -> Result<()> {
        // Running workers own their running ops; only reset when none is alive.
        if lock(&self.inner.workers).is_empty() {
            db(&self.inner.store, |s| s.ops_reset_running()).await?;
        }
        self.reload_accounts().await
    }

    /// Stops every worker and closes all connections.
    pub async fn stop(&self) {
        let _guard = self.inner.reload.lock().await;
        let handles: Vec<(Id, WorkerHandle)> = lock(&self.inner.workers).drain().collect();
        for (_, h) in &handles {
            h.cancel.cancel();
        }
        for (id, mut h) in handles {
            if tokio::time::timeout(STOP_GRACE, &mut h.task).await.is_err() {
                h.task.abort();
            }
            self.inner.close_fetcher(id).await;
        }
        let rest: Vec<Id> = lock(&self.inner.fetchers).keys().copied().collect();
        for id in rest {
            self.inner.close_fetcher(id).await;
        }
    }

    /// Matches the workers to the accounts in the store: starts new ones, stops removed ones
    /// and restarts those whose server settings changed. After a password change, call
    /// [`Engine::sync_now`] instead; a worker waiting for a password retries at once.
    pub async fn reload_accounts(&self) -> Result<()> {
        let _guard = self.inner.reload.lock().await;
        let accounts = db(&self.inner.store, |s| s.accounts_list()).await?;
        let stopping: Vec<(Id, WorkerHandle)> = {
            let mut workers = lock(&self.inner.workers);
            let wanted: HashMap<Id, Servers> =
                accounts.iter().map(|a| (a.id, servers_of(a))).collect();
            let obsolete: Vec<Id> = workers
                .iter()
                .filter(|(id, h)| wanted.get(id) != Some(&h.servers))
                .map(|(id, _)| *id)
                .collect();
            obsolete
                .into_iter()
                .filter_map(|id| workers.remove(&id).map(|h| (id, h)))
                .collect()
        };
        for (_, h) in &stopping {
            h.cancel.cancel();
        }
        for (id, mut h) in stopping {
            if tokio::time::timeout(STOP_GRACE, &mut h.task).await.is_err() {
                h.task.abort();
            }
            self.inner.close_fetcher(id).await;
        }
        let mut workers = lock(&self.inner.workers);
        for account in accounts {
            if !workers.contains_key(&account.id) {
                let id = account.id;
                workers.insert(id, self.spawn_worker(account));
            }
        }
        Ok(())
    }

    fn spawn_worker(&self, account: Account) -> WorkerHandle {
        let (tx, rx) = mpsc::unbounded_channel();
        let cancel = CancellationToken::new();
        let servers = servers_of(&account);
        let worker = Worker::new(
            Arc::clone(&self.inner),
            account,
            rx,
            tx.clone(),
            cancel.clone(),
        );
        WorkerHandle {
            servers,
            tx,
            cancel,
            task: tokio::spawn(worker.run()),
        }
    }

    fn send(&self, account_id: Option<Id>, cmd: Command) {
        for (id, h) in lock(&self.inner.workers).iter() {
            if account_id.is_none_or(|a| a == *id) {
                let _ = h.tx.send(cmd);
            }
        }
    }

    /// Syncs all folders of one account (or all accounts) now. Also makes a worker that
    /// waits for a password or for the network try again at once.
    pub fn sync_now(&self, account_id: Option<Id>) {
        self.send(account_id, Command::SyncNow);
    }

    /// Wakes the ops drain; call after enqueueing ops (or noticing that the CLI did).
    pub fn ops_changed(&self, account_id: Option<Id>) {
        self.send(account_id, Command::OpsChanged);
    }

    /// Accounts with a running worker.
    pub fn running_accounts(&self) -> Vec<Id> {
        let mut ids: Vec<Id> = lock(&self.inner.workers).keys().copied().collect();
        ids.sort_unstable();
        ids
    }

    /// Fetches the body of a message now and stores it; returns at once when it is stored.
    pub async fn fetch_body(&self, message_id: Id) -> Result<()> {
        let rec = db(&self.inner.store, move |s| s.message_get(message_id)).await?;
        if rec.body_fetched {
            return Ok(());
        }
        let loc = db(&self.inner.store, move |s| {
            s.message_locations(&[message_id])
        })
        .await?
        .pop()
        .ok_or(Error::MessageGone)?;
        self.run_fetch(loc.account_id, Fetch::Body(loc)).await?;
        self.inner.emit(SyncEvent::MailChanged {
            account_id: rec.account_id,
            thread_ids: vec![rec.thread_id],
        });
        Ok(())
    }

    /// Makes an attachment or inline image available as a file in the cache directory.
    pub async fn fetch_attachment(&self, attachment_id: Id) -> Result<PathBuf> {
        let rec = db(&self.inner.store, move |s| s.attachment_get(attachment_id)).await?;
        if let Some(p) = &rec.local_path
            && tokio::fs::try_exists(p).await.unwrap_or(false)
        {
            crate::quarantine_attachment(Path::new(p)).map_err(Error::internal)?;
            return Ok(PathBuf::from(p));
        }
        let mid = rec.message_id;
        let account_id = db(&self.inner.store, move |s| s.message_get(mid))
            .await?
            .account_id;
        match self.run_fetch(account_id, Fetch::Attachment(rec)).await? {
            Fetched::Attachment(path) => Ok(path),
            Fetched::Body => Err(Error::internal("unexpected fetch result")),
        }
    }

    async fn run_fetch(&self, account_id: Id, job: Fetch) -> Result<Fetched> {
        let inner = &self.inner;
        let slot = inner.fetch_slot(account_id);
        let mut guard = slot.lock().await;
        let account = db(&inner.store, move |s| s.account_get(account_id)).await?;
        let cx = Ctx {
            store: &inner.store,
            account_id,
            events: &inner.events,
            config: &inner.config,
        };
        for attempt in 0..2 {
            if guard.session.is_none() {
                let password = inner.password(account_id).await?;
                guard.session = Some(inner.connector.connect(&account.imap, &password).await?);
            }
            let Some(session) = guard.session.as_mut() else {
                continue;
            };
            let result = match &job {
                Fetch::Body(loc) => body::fetch_body(&cx, session, loc)
                    .await
                    .map(|()| Fetched::Body),
                Fetch::Attachment(rec) => {
                    body::fetch_attachment(&cx, session, rec, &inner.cache_dir)
                        .await
                        .map(Fetched::Attachment)
                }
            };
            guard.last_used = Instant::now();
            match result {
                Err(e) if e.is_connection() => {
                    guard.session = None;
                    if attempt == 1 {
                        return Err(e);
                    }
                }
                other => return other,
            }
        }
        Err(Error::ConnectionLost)
    }

    /// Checks IMAP login and SMTP authentication with these settings, using this engine's
    /// connections. The error text is German and fit for the UI.
    pub async fn test_account(
        &self,
        input: &AccountInput,
        password: &str,
    ) -> std::result::Result<(), AccountTestError> {
        test_with(&self.inner.connector, &self.inner.mailer, input, password).await
    }
}

enum Fetch {
    Body(MessageLocation),
    Attachment(AttachmentRecord),
}

enum Fetched {
    Body,
    Attachment(PathBuf),
}

/// Why an account test failed. `Display` is the German message for the UI.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct AccountTestError {
    pub server: Server,
    pub message: String,
}

const TEST_TIMEOUT: Duration = Duration::from_secs(45);

/// Checks IMAP login and SMTP authentication for the given settings over real connections.
pub async fn test_account(
    input: &AccountInput,
    password: &str,
) -> std::result::Result<(), AccountTestError> {
    test_with(&ImapConnector, &SmtpMailer, input, password).await
}

fn test_error(server: Server, e: Error) -> AccountTestError {
    let message = match e {
        Error::Auth(_) => Error::Auth(server).to_string(),
        other => {
            let label = match server {
                Server::Imap => "Posteingangsserver (IMAP)",
                Server::Smtp => "Postausgangsserver (SMTP)",
            };
            format!("{label}: {other}")
        }
    };
    AccountTestError { server, message }
}

async fn test_with<C: Connector, M: Mailer>(
    connector: &C,
    mailer: &M,
    input: &AccountInput,
    password: &str,
) -> std::result::Result<(), AccountTestError> {
    let password = Secret::new(password);
    let mut session = tokio::time::timeout(TEST_TIMEOUT, connector.connect(&input.imap, &password))
        .await
        .map_err(|_| test_error(Server::Imap, Error::Timeout))?
        .map_err(|e| test_error(Server::Imap, e))?;
    session.logout().await;
    tokio::time::timeout(TEST_TIMEOUT, mailer.test(&input.smtp, &password))
        .await
        .map_err(|_| test_error(Server::Smtp, Error::Timeout))?
        .map_err(|e| test_error(Server::Smtp, e))
}

async fn sleep_or_stop(stop: &CancellationToken, d: Duration) -> bool {
    tokio::select! {
        _ = stop.cancelled() => false,
        _ = tokio::time::sleep(d) => true,
    }
}

/// Keeps a second connection in IDLE on the inbox and tells the worker when it changes.
async fn idle_loop<C: Connector, M: Mailer>(
    inner: Arc<Inner<C, M>>,
    account: Account,
    tx: mpsc::UnboundedSender<Command>,
    stop: CancellationToken,
) {
    let mut failures = 0u32;
    while !stop.is_cancelled() {
        let session = match inner.password(account.id).await {
            Ok(pw) => inner.connector.connect(&account.imap, &pw).await,
            Err(e) => Err(e),
        };
        let mut session = match session {
            Ok(s) => s,
            // The worker reports it and restarts IDLE after the next login.
            Err(e) if e.is_auth() => return,
            Err(_) => {
                failures += 1;
                if !sleep_or_stop(&stop, backoff(failures, inner.config.max_backoff)).await {
                    return;
                }
                continue;
            }
        };
        if session.select("INBOX").await.is_ok() {
            tracing::debug!(account = account.id, "idle: watching the inbox");
            failures = 0;
            // IDLE only reports what happens from now on; anything that arrived while this
            // connection was down needs a sync.
            let _ = tx.send(Command::InboxChanged);
            loop {
                match session.idle(inner.config.idle_timeout, stop.clone()).await {
                    Ok(IdleEvent::Changed) => {
                        tracing::debug!(account = account.id, "idle: inbox changed");
                        let _ = tx.send(Command::InboxChanged);
                    }
                    // A change between DONE and the next IDLE would go unnoticed otherwise.
                    Ok(IdleEvent::Timeout) => {
                        let _ = tx.send(Command::InboxChanged);
                    }
                    Ok(IdleEvent::Stopped) => {
                        session.logout().await;
                        return;
                    }
                    Err(e) => {
                        tracing::debug!(account = account.id, error = %e, "idle connection lost");
                        break;
                    }
                }
            }
        } else {
            session.logout().await;
            failures += 1;
        }
        if !sleep_or_stop(&stop, backoff(failures.max(1), inner.config.max_backoff)).await {
            return;
        }
    }
}

struct Worker<C: Connector, M: Mailer> {
    inner: Arc<Inner<C, M>>,
    account: Account,
    rx: mpsc::UnboundedReceiver<Command>,
    tx: mpsc::UnboundedSender<Command>,
    cancel: CancellationToken,
    session: Option<C::Session>,
    password: Option<Secret>,
    /// Folders with whether they can be selected.
    folders: Vec<(Folder, bool)>,
    backfill: HashMap<Id, Vec<u32>>,
    backfill_done: usize,
    prefetch: VecDeque<Id>,
    prefetch_seeded: bool,
    sync_soon: HashSet<Id>,
    quarantine: HashMap<Id, Instant>,
    full_due: bool,
    inbox_due: bool,
    last_full: Option<Instant>,
    last_inbox: Option<Instant>,
    last_folder_list: Option<Instant>,
    state: Option<AccountState>,
    failures: u32,
    last_quick_retry: Option<Instant>,
    idle: Option<(CancellationToken, JoinHandle<()>)>,
}

impl<C: Connector, M: Mailer> Worker<C, M> {
    fn new(
        inner: Arc<Inner<C, M>>,
        account: Account,
        rx: mpsc::UnboundedReceiver<Command>,
        tx: mpsc::UnboundedSender<Command>,
        cancel: CancellationToken,
    ) -> Self {
        Worker {
            inner,
            account,
            rx,
            tx,
            cancel,
            session: None,
            password: None,
            folders: Vec::new(),
            backfill: HashMap::new(),
            backfill_done: 0,
            prefetch: VecDeque::new(),
            prefetch_seeded: false,
            sync_soon: HashSet::new(),
            quarantine: HashMap::new(),
            full_due: true,
            inbox_due: false,
            last_full: None,
            last_inbox: None,
            last_folder_list: None,
            state: None,
            failures: 0,
            last_quick_retry: None,
            idle: None,
        }
    }

    async fn run(mut self) {
        while !self.cancel.is_cancelled() {
            if self.session.is_none() {
                match self.connect().await {
                    Ok(()) => {
                        if self.last_full.is_some() {
                            // Changes may have been missed while disconnected.
                            self.full_due = true;
                        }
                        self.failures = 0;
                        self.start_idle();
                    }
                    Err(e) => {
                        tracing::warn!(account = self.account.id, error = %e, "connect failed");
                        let wait = self.on_error(&e).await;
                        if !self.wait_retry(wait).await {
                            break;
                        }
                        continue;
                    }
                }
            }
            match self.cycle().await {
                Ok(wait) => {
                    if !self.wait(wait).await {
                        break;
                    }
                }
                Err(e) => {
                    tracing::warn!(account = self.account.id, error = %e, "sync failed");
                    let broken = e.is_connection();
                    if let Some(mut s) = self.session.take()
                        && !broken
                    {
                        s.logout().await;
                    }
                    self.password = None;
                    // Servers and NAT routers close connections that sat idle between polls.
                    // Reconnect at once instead of reporting the account offline, but not
                    // in a loop when the server keeps dropping us.
                    if broken
                        && self.failures == 0
                        && self
                            .last_quick_retry
                            .is_none_or(|t| t.elapsed() >= Duration::from_secs(60))
                    {
                        self.last_quick_retry = Some(Instant::now());
                        continue;
                    }
                    let wait = self.on_error(&e).await;
                    if !self.wait_retry(wait).await {
                        break;
                    }
                }
            }
        }
        self.shutdown().await;
    }

    /// Reports an error as account state and returns how long to wait before retrying.
    async fn on_error(&mut self, e: &Error) -> Duration {
        if e.is_auth() {
            self.set_state(AccountState::NeedsPassword).await;
            return self.inner.config.auth_retry;
        }
        self.failures += 1;
        let wait = backoff(self.failures, self.inner.config.max_backoff);
        if e.is_connection() {
            self.set_state(AccountState::Offline).await;
        } else {
            self.set_state(AccountState::Error {
                message: e.to_string(),
            })
            .await;
        }
        wait
    }

    async fn connect(&mut self) -> Result<()> {
        let password = self.inner.password(self.account.id).await?;
        let session = self
            .inner
            .connector
            .connect(&self.account.imap, &password)
            .await?;
        self.session = Some(session);
        self.password = Some(password);
        if self.last_full.is_none() {
            self.set_state(AccountState::Syncing { done: 0, total: 0 })
                .await;
        }
        Ok(())
    }

    fn idle_running(&self) -> bool {
        self.idle.as_ref().is_some_and(|(_, t)| !t.is_finished())
    }

    fn start_idle(&mut self) {
        if self.idle_running() {
            return;
        }
        if !self
            .session
            .as_ref()
            .is_some_and(|s| s.capabilities().idle())
        {
            return;
        }
        let token = self.cancel.child_token();
        let task = tokio::spawn(idle_loop(
            Arc::clone(&self.inner),
            self.account.clone(),
            self.tx.clone(),
            token.clone(),
        ));
        self.idle = Some((token, task));
    }

    async fn shutdown(&mut self) {
        if let Some((token, mut task)) = self.idle.take() {
            token.cancel();
            if tokio::time::timeout(Duration::from_secs(3), &mut task)
                .await
                .is_err()
            {
                task.abort();
            }
        }
        if let Some(mut s) = self.session.take() {
            s.logout().await;
        }
    }

    async fn set_state(&mut self, state: AccountState) {
        if self.state.as_ref() == Some(&state) {
            return;
        }
        let id = self.account.id;
        let stored = state.clone();
        if let Err(e) = db(&self.inner.store, move |s| s.account_set_state(id, &stored)).await {
            tracing::warn!(account = id, error = %e, "could not store account state");
        }
        self.inner.emit(SyncEvent::AccountState {
            account_id: id,
            state: state.clone(),
        });
        self.state = Some(state);
    }

    fn apply(&mut self, cmd: Command) {
        match cmd {
            Command::SyncNow => self.full_due = true,
            Command::InboxChanged => self.inbox_due = true,
            Command::OpsChanged => {}
        }
    }

    fn drain_commands(&mut self) {
        while let Ok(cmd) = self.rx.try_recv() {
            self.apply(cmd);
        }
    }

    /// Waits while connected; any command ends the wait.
    async fn wait(&mut self, d: Duration) -> bool {
        if d.is_zero() {
            self.drain_commands();
            tokio::task::yield_now().await;
            return !self.cancel.is_cancelled();
        }
        tokio::select! {
            _ = self.cancel.cancelled() => false,
            _ = tokio::time::sleep(d) => true,
            cmd = self.rx.recv() => match cmd {
                Some(cmd) => {
                    self.apply(cmd);
                    true
                }
                None => false,
            },
        }
    }

    /// Waits while disconnected; only "sync now" cuts the wait short.
    async fn wait_retry(&mut self, d: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + d;
        loop {
            tokio::select! {
                _ = self.cancel.cancelled() => return false,
                _ = tokio::time::sleep_until(deadline) => return true,
                cmd = self.rx.recv() => match cmd {
                    Some(Command::SyncNow) => {
                        self.full_due = true;
                        return true;
                    }
                    Some(_) => {}
                    None => return false,
                },
            }
        }
    }

    async fn cycle(&mut self) -> Result<Duration> {
        self.drain_commands();
        let Some(mut session) = self.session.take() else {
            return Err(Error::ConnectionLost);
        };
        let inner = Arc::clone(&self.inner);
        let cx = Ctx {
            store: &inner.store,
            account_id: self.account.id,
            events: &inner.events,
            config: &inner.config,
        };
        let result = self.cycle_with(&cx, &mut session).await;
        self.session = Some(session);
        result
    }

    async fn cycle_with(&mut self, cx: &Ctx<'_>, session: &mut C::Session) -> Result<Duration> {
        let cfg = cx.config;
        self.drain_ops(cx, session).await?;
        let list_age = self.last_folder_list.map(|t| t.elapsed());
        if self.folders.is_empty()
            || list_age.is_none_or(|a| a >= cfg.folder_list_interval)
            || (self.full_due && list_age.is_none_or(|a| a >= Duration::from_secs(60)))
        {
            self.sync_folder_list(cx, session).await?;
        }
        if !self.prefetch_seeded {
            self.seed_prefetch(cx).await?;
        }

        let full = self.full_due
            || self
                .last_full
                .is_none_or(|t| t.elapsed() >= cfg.poll_interval);
        let inbox = self.inbox_due
            || (!self.idle_running()
                && self
                    .last_inbox
                    .is_none_or(|t| t.elapsed() >= cfg.inbox_poll_interval));
        if full {
            self.full_due = false;
            self.inbox_due = false;
            for f in self.sync_order() {
                if self.cancel.is_cancelled() {
                    return Ok(Duration::ZERO);
                }
                self.sync_one(cx, session, &f).await?;
                if f.role == FolderRole::Inbox {
                    self.prefetch_pass(cx, session).await?;
                }
                self.drain_commands();
                self.drain_ops(cx, session).await?;
            }
            let now = Instant::now();
            self.last_full = Some(now);
            self.last_inbox = Some(now);
            let (id, at) = (self.account.id, now_ms());
            db(cx.store, move |s| s.account_set_last_sync(id, at)).await?;
        } else if inbox {
            self.inbox_due = false;
            if let Some(f) = self.folder_with_role(FolderRole::Inbox) {
                self.sync_one(cx, session, &f).await?;
            }
            self.last_inbox = Some(Instant::now());
        }
        for id in std::mem::take(&mut self.sync_soon) {
            if let Some(f) = self.folder(id) {
                self.sync_one(cx, session, &f).await?;
            }
        }
        self.drain_ops(cx, session).await?;

        // Background work goes in slices so that ops and new mail never wait long.
        if self.prefetch_pass(cx, session).await? > 0 {
            self.report_progress().await;
            return Ok(Duration::ZERO);
        }
        if self.backfill_pass(cx, session).await? {
            self.report_progress().await;
            return Ok(Duration::ZERO);
        }
        self.backfill_done = 0;
        self.set_state(AccountState::Ok).await;
        self.inner.reap_fetcher(self.account.id).await;
        self.next_wake(cx).await
    }

    async fn report_progress(&mut self) {
        let remaining: usize = self.backfill.values().map(Vec::len).sum();
        if remaining > 0 {
            let done = u32::try_from(self.backfill_done).unwrap_or(u32::MAX);
            let total = u32::try_from(self.backfill_done + remaining).unwrap_or(u32::MAX);
            self.set_state(AccountState::Syncing { done, total }).await;
        }
    }

    // `&mut self` although nothing changes: a `&self` held across an await would require the
    // session type to be `Sync` for the worker future to be `Send`.
    async fn next_wake(&mut self, cx: &Ctx<'_>) -> Result<Duration> {
        let cfg = cx.config;
        let since = |t: Option<Instant>| t.map_or(Duration::MAX, |t| t.elapsed());
        let mut wait = cfg.poll_interval.saturating_sub(since(self.last_full));
        if !self.idle_running() {
            wait = wait.min(
                cfg.inbox_poll_interval
                    .saturating_sub(since(self.last_inbox)),
            );
        }
        let acc = self.account.id;
        let pending = db(cx.store, move |s| {
            s.ops_list(Some(acc), Some(OpStatus::Pending), 200)
        })
        .await?;
        let now = now_ms();
        // Only the head op and scheduled sends can become due; later ops wait for the head.
        let head = pending.iter().find(|o| o.kind() != OpKind::Send);
        let sends = pending.iter().filter(|o| o.kind() == OpKind::Send);
        for op in head.into_iter().chain(sends) {
            let ms = (op.not_before.unwrap_or(now) - now).max(0);
            wait = wait.min(Duration::from_millis(u64::try_from(ms).unwrap_or(0)));
        }
        Ok(wait.max(Duration::from_millis(500)))
    }

    fn folder(&self, id: Id) -> Option<Folder> {
        self.folders
            .iter()
            .find(|(f, sel)| f.id == id && *sel)
            .map(|(f, _)| f.clone())
    }

    fn folder_with_role(&self, role: FolderRole) -> Option<Folder> {
        self.folders
            .iter()
            .find(|(f, sel)| f.role == role && *sel)
            .map(|(f, _)| f.clone())
    }

    /// Inbox first, then the folders that make threads complete, junk last.
    fn sync_order(&self) -> Vec<Folder> {
        let rank = |r: FolderRole| match r {
            FolderRole::Inbox => 0,
            FolderRole::Drafts => 1,
            FolderRole::Sent => 2,
            FolderRole::Archive => 3,
            FolderRole::Custom => 4,
            FolderRole::Spam => 5,
            FolderRole::Trash => 6,
        };
        let mut v: Vec<Folder> = self
            .folders
            .iter()
            .filter(|(f, sel)| {
                *sel && self
                    .quarantine
                    .get(&f.id)
                    .is_none_or(|t| t.elapsed() >= FOLDER_QUARANTINE)
            })
            .map(|(f, _)| f.clone())
            .collect();
        v.sort_by(|a, b| {
            (rank(a.role), a.sort_order, &a.path).cmp(&(rank(b.role), b.sort_order, &b.path))
        });
        v
    }

    async fn sync_folder_list(&mut self, cx: &Ctx<'_>, session: &mut C::Session) -> Result<()> {
        let remote = session.list_folders().await?;
        // Folders missing from the list are deleted locally with their mail, so an answer
        // without INBOX (every server lists it) is not trusted.
        if !remote.iter().any(|f| f.path.eq_ignore_ascii_case("INBOX")) {
            return Err(Error::Protocol(
                "Die Ordnerliste des Servers ist unvollständig.".into(),
            ));
        }
        let plan = plan_folders(&remote);
        let selectable: HashSet<String> = remote
            .iter()
            .filter(|f| f.selectable())
            .map(|f| f.path.clone())
            .collect();
        let acc = self.account.id;
        let folders = db(cx.store, move |s| s.folders_sync(acc, &plan)).await?;
        let key = |v: &Vec<(Folder, bool)>| -> Vec<(Id, String, FolderRole, Option<Id>)> {
            v.iter()
                .map(|(f, _)| (f.id, f.path.clone(), f.role, f.parent_id))
                .collect()
        };
        let before = key(&self.folders);
        self.folders = folders
            .into_iter()
            .map(|f| {
                let sel = selectable.contains(&f.path);
                (f, sel)
            })
            .collect();
        let ids: HashSet<Id> = self.folders.iter().map(|(f, _)| f.id).collect();
        self.backfill.retain(|id, _| ids.contains(id));
        if key(&self.folders) != before {
            cx.emit(SyncEvent::FoldersChanged { account_id: acc });
        }
        self.last_folder_list = Some(Instant::now());
        Ok(())
    }

    async fn sync_one(&mut self, cx: &Ctx<'_>, session: &mut C::Session, f: &Folder) -> Result<()> {
        let queued = self.backfill.get(&f.id).cloned().unwrap_or_default();
        let window = if f.role == FolderRole::Inbox {
            cx.config.first_window
        } else {
            cx.config.folder_window
        };
        let r = match folder::sync_folder(cx, session, f, window, &queued).await {
            Ok(r) => r,
            Err(e) => return self.folder_failed(f, e),
        };
        self.quarantine.remove(&f.id);
        if r.backfill.is_empty() {
            self.backfill.remove(&f.id);
        } else {
            self.backfill.insert(f.id, r.backfill);
        }
        if prefetch_role(f.role) {
            self.prefetch.extend(r.inserted);
        }
        if !r.arrived.is_empty() {
            cx.emit(SyncEvent::NewMessages {
                account_id: self.account.id,
                folder_id: f.id,
                role: f.role,
                message_ids: r.arrived,
            });
        }
        Ok(())
    }

    /// A server error in one folder must not stop the others: the folder is skipped for a
    /// while. A protocol error still ends the session, which may be out of step.
    fn folder_failed(&mut self, f: &Folder, e: Error) -> Result<()> {
        if breaks_session(&e) || matches!(e, Error::Store(_) | Error::Internal(_)) {
            return Err(e);
        }
        tracing::warn!(folder = %f.path, error = %e, "folder skipped for now");
        self.quarantine.insert(f.id, Instant::now());
        self.backfill.remove(&f.id);
        match e {
            Error::Protocol(_) => Err(e),
            _ => Ok(()),
        }
    }

    /// Recent mail still without a body, for example from a sync cut short last time.
    async fn seed_prefetch(&mut self, cx: &Ctx<'_>) -> Result<()> {
        let acc = self.account.id;
        let cutoff = self.prefetch_cutoff();
        let ids = db(cx.store, move |s| {
            let mut out = Vec::new();
            for loc in s.messages_missing_body(acc, 200)? {
                if s.message_get(loc.message_id)?.date >= cutoff {
                    out.push(loc.message_id);
                }
            }
            Ok(out)
        })
        .await?;
        self.prefetch.extend(ids);
        self.prefetch_seeded = true;
        Ok(())
    }

    fn prefetch_cutoff(&self) -> i64 {
        let age = i64::try_from(self.inner.config.prefetch_max_age.as_millis()).unwrap_or(i64::MAX);
        now_ms().saturating_sub(age)
    }

    async fn prefetch_pass(&mut self, cx: &Ctx<'_>, session: &mut C::Session) -> Result<usize> {
        let cutoff = self.prefetch_cutoff();
        let mut fetched = 0;
        while fetched < cx.config.prefetch_per_pass {
            let Some(id) = self.prefetch.pop_front() else {
                break;
            };
            let Ok(rec) = db(cx.store, move |s| s.message_get(id)).await else {
                continue;
            };
            if rec.body_fetched || rec.date < cutoff {
                continue;
            }
            let Some(loc) = db(cx.store, move |s| s.message_locations(&[id]))
                .await?
                .pop()
            else {
                continue;
            };
            match body::fetch_body(cx, session, &loc).await {
                Ok(()) => {
                    fetched += 1;
                    cx.mail_changed(vec![rec.thread_id]);
                }
                Err(e) if breaks_session(&e) => {
                    self.prefetch.push_front(id);
                    return Err(e);
                }
                Err(e) => tracing::debug!(message = id, error = %e, "prefetch skipped"),
            }
        }
        Ok(fetched)
    }

    /// One batch of older mail; `true` when there was something to do.
    async fn backfill_pass(&mut self, cx: &Ctx<'_>, session: &mut C::Session) -> Result<bool> {
        for f in self.sync_order() {
            let Some(queue) = self.backfill.get_mut(&f.id) else {
                continue;
            };
            match folder::backfill(cx, session, &f, queue).await {
                Ok(n) => {
                    if queue.is_empty() {
                        self.backfill.remove(&f.id);
                    }
                    self.backfill_done += n;
                }
                Err(e) => self.folder_failed(&f, e)?,
            }
            return Ok(true);
        }
        Ok(false)
    }

    async fn drain_ops(&mut self, cx: &Ctx<'_>, session: &mut C::Session) -> Result<()> {
        let Some(password) = self.password.clone() else {
            return Err(Error::NoPassword);
        };
        let inner = Arc::clone(&self.inner);
        let acc = self.account.id;
        loop {
            if self.cancel.is_cancelled() {
                return Ok(());
            }
            let Some(op) = db(cx.store, move |s| s.ops_claim_next(acc)).await? else {
                return Ok(());
            };
            let env = OpEnv {
                cx,
                mailer: &inner.mailer,
                account: &self.account,
                password: &password,
                cache_dir: &inner.cache_dir,
            };
            let op_id = op.id;
            match execute(&env, session, &op).await {
                Ok(done) => {
                    let result = done.result;
                    db(cx.store, move |s| s.ops_mark_done(op_id, &result)).await?;
                    if let Some(marker) = done.sent_marker {
                        let _ = tokio::fs::remove_file(marker).await;
                    }
                    if let Some((draft_id, attachment_paths)) = done.sent_draft {
                        cx.emit(SyncEvent::MessageSent {
                            account_id: acc,
                            draft_id,
                            attachment_paths,
                        });
                    }
                    self.sync_soon.extend(done.sync_folders);
                    cx.mail_changed(Vec::new());
                }
                Err(e) => {
                    tracing::warn!(op = op_id, kind = ?op.kind(), error = %e, "op failed");
                    let permanent = e.is_permanent();
                    let text = e.to_string();
                    let outcome = db(cx.store, move |s| {
                        s.ops_mark_failed(op_id, &text, permanent)
                    })
                    .await?;
                    if let FailOutcome::RolledBack { .. } = outcome {
                        if op.kind() == OpKind::Send {
                            // The op is over; a new send of the draft is a new op.
                            let marker = crate::sync::ops::sending_marker(
                                &inner.cache_dir,
                                op_id,
                                op.created_at,
                            );
                            let _ = tokio::fs::remove_file(marker).await;
                            let temporary = crate::sync::ops::sent_marker_temp(
                                &inner.cache_dir,
                                op_id,
                                op.created_at,
                            );
                            let _ = tokio::fs::remove_file(temporary).await;
                        }
                        cx.emit(SyncEvent::OpFailed {
                            account_id: acc,
                            op_id,
                            kind: op.kind(),
                            error: e.to_string(),
                        });
                        cx.mail_changed(Vec::new());
                    }
                    if breaks_session(&e) {
                        return Err(e);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::backoff;
    use std::time::Duration;

    #[test]
    fn backoff_grows_and_caps() {
        let max = Duration::from_secs(300);
        assert_eq!(backoff(1, max), Duration::from_secs(5));
        assert_eq!(backoff(2, max), Duration::from_secs(10));
        assert_eq!(backoff(4, max), Duration::from_secs(40));
        assert_eq!(backoff(30, max), max);
    }
}
