//! The built-in AI in the app: the OpenRouter key, model list, rewrite, thread summaries, and
//! what a model may see of a mail.
//!
//! A model only ever gets [`MailForAi`]: sender and subject through `strip_invisible`, and the
//! text a reader sees (`visible_text` of the stored body). Snippets, search text and the
//! triage text can hold hidden content and never go out. Nothing about the owner or the
//! account does either; in a summary, the owner's own messages are sent as "Ich".

use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;
use stoke_ai::{
    AiError, Client, ClientConfig, Endpoints, KeyCheck, MailForAi, MailReview, ModelCatalog,
    REVIEW_BATCH_SIZE, ReviewDisposition,
};
use stoke_core::{
    ActionResult, Address, AiModel, Category, FolderRole, Id, InboxReviewMessage,
    InboxReviewSnapshot, MailboxView, MessageRecord, RewriteRequest, Settings, StokeEvent,
    ThreadAction, ThreadFilter, ThreadQuery, ThreadSummary, UnifiedRole,
};
use stoke_privacy::{strip_invisible, visible_text};
use stoke_sync::secrets::OPENROUTER_KEY;

use crate::core::Core;
use crate::error::{AppError, AppResult};

/// How long saving a key may wait for OpenRouter's answer before it is stored as unchecked.
pub const KEY_CHECK_TIMEOUT: Duration = Duration::from_secs(15);
/// A thread is summarised when its messages together show at least this much text; shorter
/// threads read faster than a summary.
pub const SUMMARY_MIN_CHARS: usize = 1_200;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InboxReviewRow {
    thread: ThreadSummary,
    snapshot: InboxReviewSnapshot,
    review: MailReview,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InboxReviewPage {
    rows: Vec<InboxReviewRow>,
    next_cursor: Option<String>,
    total: i64,
}

struct ReviewInput {
    row: usize,
    protected: bool,
    mail: MailForAi,
}

/// Where the client talks to; tests point it at a local server.
#[derive(Debug, Clone)]
pub struct AiConfig {
    pub endpoints: Endpoints,
    pub timeout: Duration,
    pub retry_backoff: Duration,
}

impl Default for AiConfig {
    fn default() -> Self {
        let base = ClientConfig::new("", true);
        AiConfig {
            endpoints: base.endpoints,
            timeout: base.timeout,
            retry_backoff: base.retry_backoff,
        }
    }
}

pub struct AiState {
    pub config: AiConfig,
    catalog: ModelCatalog,
    /// Bumped when the key is stored or removed: a pause for an invalid key ends with it.
    pub key_gen: AtomicU64,
    /// Bumped when the AI settings change: a pause for an unusable model ends with it.
    pub settings_gen: AtomicU64,
    /// The key as last read from the Keychain; outer `None` until read.
    key: Mutex<Option<Option<String>>>,
    /// (thread, newest message) pairs already summarised or being summarised.
    summarised: Arc<Mutex<HashSet<(Id, Id)>>>,
}

impl AiState {
    pub fn new(config: AiConfig) -> Self {
        let catalog = ModelCatalog::with_base_urls(
            config.endpoints.eu.clone(),
            config.endpoints.global.clone(),
        );
        AiState {
            config,
            catalog,
            key_gen: AtomicU64::new(0),
            settings_gen: AtomicU64::new(0),
            key: Mutex::new(None),
            summarised: Arc::default(),
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// What a reader sees of a stored body; empty when it is not downloaded.
pub fn visible_body(record: &MessageRecord) -> String {
    match (&record.html, &record.text) {
        (Some(html), _) if !html.trim().is_empty() => visible_text(html),
        (_, Some(text)) => strip_invisible(text),
        _ => String::new(),
    }
}

/// Sender and subject as a reader sees them.
pub fn visible_sender(from: &Address) -> Address {
    Address {
        name: from
            .name
            .as_deref()
            .map(|n| strip_invisible(n).trim().to_owned())
            .filter(|n| !n.is_empty()),
        email: strip_invisible(&from.email).trim().to_owned(),
    }
}

/// The one way mail turns into model input.
pub fn mail_for_ai(from: &Address, subject: &str, text: String) -> MailForAi {
    MailForAi {
        from: visible_sender(from),
        subject: strip_invisible(subject).trim().to_owned(),
        text,
    }
}

impl Core {
    /// The stored OpenRouter key, read from the Keychain once per change.
    pub(crate) fn openrouter_key(&self) -> Option<String> {
        let mut cached = lock(&self.ai.key);
        if let Some(key) = &*cached {
            return key.clone();
        }
        match self.secrets.get(OPENROUTER_KEY) {
            Ok(key) => {
                let key = key.map(|k| k.expose().to_owned());
                *cached = Some(key.clone());
                key
            }
            Err(e) => {
                tracing::warn!(error = %e, "read openrouter key");
                None
            }
        }
    }

    pub(crate) fn remember_openrouter_key(&self, key: Option<&str>) -> AppResult<()> {
        let mut cached = lock(&self.ai.key);
        self.store.settings_set_api_key_valid(None)?;
        *cached = Some(key.map(str::to_owned));
        self.ai.key_gen.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    /// A client for the current settings, `None` without a key. Fails closed like
    /// `Client::from_settings`: EU-only with a key known not to reach the EU gives no client.
    pub(crate) fn ai_client(&self, settings: &Settings) -> Result<Option<Client>, AiError> {
        let Some(key) = self.openrouter_key() else {
            return Ok(None);
        };
        if !settings.ai.region_ok() {
            return Err(AiError::EuRegionUnavailable);
        }
        let cfg = ClientConfig {
            endpoints: self.ai.config.endpoints.clone(),
            eu_only: settings.ai.eu_only,
            model: settings.ai.model.clone(),
            timeout: self.ai.config.timeout,
            retry_backoff: self.ai.config.retry_backoff,
        };
        Client::new(key, cfg).map(Some)
    }

    fn manual_ai_client(&self, settings: &Settings, missing_key: &str) -> AppResult<Client> {
        if settings.ai.has_api_key && settings.ai.api_key_valid == Some(false) {
            return Err(AiError::InvalidKey.into());
        }
        self.ai_client(settings)?
            .ok_or_else(|| AppError::invalid(missing_key))
    }

    /// Reacts to errors every AI call shares: an invalid key is stored as invalid.
    pub(crate) fn note_ai_error(&self, e: &AiError) {
        if matches!(e, AiError::InvalidKey) {
            match self.store.settings_set_api_key_valid(Some(false)) {
                Ok(_) => self.emit(StokeEvent::SettingsChanged),
                Err(err) => tracing::warn!(error = %err, "store key validity"),
            }
        }
    }

    /// Checks the stored key against OpenRouter and stores validity and EU access separately.
    /// A transient error preserves the last known EU access result.
    pub fn check_openrouter_key(&self) -> AppResult<Settings> {
        let key_gen = self.ai.key_gen.load(Ordering::Relaxed);
        let Some(key) = self.openrouter_key() else {
            return self.settings_get();
        };
        let settings = self.store.settings_get()?;
        let cfg = ClientConfig {
            endpoints: self.ai.config.endpoints.clone(),
            eu_only: settings.ai.eu_only,
            model: settings.ai.model.clone(),
            timeout: KEY_CHECK_TIMEOUT,
            retry_backoff: self.ai.config.retry_backoff,
        };
        let client = Client::new(key, cfg)?;
        let checked = tauri::async_runtime::block_on(async {
            tokio::time::timeout(KEY_CHECK_TIMEOUT, client.check_key())
                .await
                .unwrap_or(Err(AiError::Timeout))
        });
        let check = checked?;
        let eu = check.eu_available();
        {
            let cached = lock(&self.ai.key);
            if key_gen != self.ai.key_gen.load(Ordering::Relaxed) {
                drop(cached);
                return self.settings_get();
            }
            self.store
                .settings_set_api_key_valid(Some(check.key_valid()))?;
            if eu.is_some() || !check.key_valid() {
                self.store.settings_set_eu_available(eu)?;
            }
        }
        if let KeyCheck::Valid { credit, .. } = check {
            tracing::info!(?credit, "openrouter key checked");
        }
        self.emit(StokeEvent::SettingsChanged);
        self.triage.wake();
        if check.key_valid() && settings.ai.eu_only && eu.is_none() {
            return Err(AppError::invalid(
                "OpenRouter hat den EU-Zugang gerade nicht bestätigt.",
            ));
        }
        self.settings_get()
    }

    /// At startup: a stored key whose state is unknown gets checked once.
    pub fn recheck_key_if_unknown(&self) {
        let unknown = self
            .store
            .settings_get()
            .is_ok_and(|s| s.ai.api_key_valid.is_none());
        if unknown
            && self.openrouter_key().is_some()
            && let Err(e) = self.check_openrouter_key()
        {
            tracing::warn!(error = %e, "check openrouter key");
        }
    }

    pub fn ai_models(&self) -> AppResult<Vec<AiModel>> {
        let ai = self.store.settings_get()?.ai;
        let list = tauri::async_runtime::block_on(self.ai.catalog.models(ai.eu_only, &ai.model));
        Ok(list.models)
    }

    /// The owner's own draft, rewritten. Only when writing help is on.
    pub fn ai_rewrite(&self, request: &RewriteRequest) -> AppResult<String> {
        let settings = self.settings_get()?;
        if !settings.ai.writing_help {
            return Err(AppError::invalid("Die Schreibhilfe ist ausgeschaltet."));
        }
        let client = self.manual_ai_client(
            &settings,
            "Für die Schreibhilfe fehlt der OpenRouter-Schlüssel.",
        )?;
        let result = tauri::async_runtime::block_on(client.rewrite(request));
        match result {
            Ok(rewritten) => {
                self.store.ai_usage_add(0, rewritten.usage.cost_usd)?;
                Ok(rewritten.text)
            }
            Err(e) => {
                self.note_ai_error(&e);
                Err(e.into())
            }
        }
    }

    pub fn ai_write_draft(&self, draft_id: Id, brief: &str) -> AppResult<String> {
        let settings = self.settings_get()?;
        if !settings.ai.writing_help {
            return Err(AppError::invalid(
                "Aktiviere die Schreibhilfe unter Einstellungen → KI.",
            ));
        }
        let client = self.manual_ai_client(
            &settings,
            "Für die Schreibhilfe fehlt der OpenRouter-Schlüssel.",
        )?;
        let draft = self.store.draft_get(draft_id)?;
        if draft.send_at.is_some() {
            return Err(AppError::invalid(
                "Nimm die geplante Nachricht zuerst zurück.",
            ));
        }
        let source = if let Some(id) = draft.source_message_id {
            let message = self.store.message_get(id)?;
            if !message.body_fetched {
                self.fetch_bodies_later(vec![(message.id, message.account_id)]);
                return Err(AppError::invalid(
                    "Die ursprüngliche Nachricht wird noch geladen.",
                ));
            }
            Some(mail_for_ai(
                &message.from,
                &message.subject,
                visible_body(&message),
            ))
        } else {
            None
        };
        let result = tauri::async_runtime::block_on(client.write_draft(brief, source.as_ref()));
        let draft = result.inspect_err(|error| self.note_ai_error(error))?;
        self.store.ai_usage_add(0, draft.usage.cost_usd)?;
        Ok(draft.text)
    }

    pub fn ai_review_inbox(
        &self,
        account_id: Option<Id>,
        cursor: Option<String>,
        limit: u32,
    ) -> AppResult<InboxReviewPage> {
        let settings = self.settings_get()?;
        let client = self.manual_ai_client(&settings, "Der OpenRouter-Schlüssel fehlt.")?;
        let query = ThreadQuery {
            view: MailboxView::Unified {
                role: UnifiedRole::Inbox,
            },
            filter: ThreadFilter::All,
            limit: limit.clamp(1, (2 * REVIEW_BATCH_SIZE) as u32),
            cursor,
        };
        let page = if let Some(id) = account_id {
            self.store.account_get(id)?;
            self.store.threads_list_scoped(&query, &[id])?
        } else {
            self.store.threads_list(&query)?
        };
        let mut rows = Vec::new();
        let mut ready = Vec::new();
        let mut missing = Vec::new();
        for thread in page.threads {
            let snapshot = self.store.inbox_review_snapshot(thread.id)?;
            let latest = self.store.latest_inbox_message(thread.id)?;
            let protected = snapshot.len() != 1
                || snapshot
                    .iter()
                    .any(|(_, _, starred, important)| *starred || *important)
                || thread.important
                || thread.starred
                || thread.has_attachments
                || matches!(thread.category, Category::Receipt | Category::Person);
            let unavailable = MailReview {
                disposition: ReviewDisposition::Review,
                important: thread.important,
                category: thread.category,
                reason: "Nachrichtentext hier noch nicht verfügbar.".into(),
            };
            if let Some(message) = &latest {
                if message.body_fetched {
                    let text = visible_body(message);
                    if !text.trim().is_empty() {
                        ready.push(ReviewInput {
                            row: rows.len(),
                            protected,
                            mail: mail_for_ai(&message.from, &message.subject, text),
                        });
                    }
                } else {
                    missing.push((message.id, message.account_id));
                }
            }
            rows.push(InboxReviewRow {
                thread,
                snapshot,
                review: unavailable,
            });
        }
        self.fetch_bodies_later(missing);
        let (first, second) = ready.split_at(ready.len().min(REVIEW_BATCH_SIZE));
        let (first_reviews, second_reviews) = tauri::async_runtime::block_on(async {
            tokio::join!(
                self.review_inbox_batch(&client, first),
                self.review_inbox_batch(&client, second),
            )
        });
        for (input, mut review) in ready
            .into_iter()
            .zip(first_reviews?.into_iter().chain(second_reviews?))
        {
            if review.disposition == ReviewDisposition::TrashCandidate
                && (input.protected || review.important || review.category != Category::Newsletter)
            {
                review.disposition = ReviewDisposition::Review;
                review.reason = "Vor dem Löschen bitte persönlich prüfen.".into();
            }
            rows[input.row].review = review;
        }
        Ok(InboxReviewPage {
            rows,
            next_cursor: page.next_cursor,
            total: page.total,
        })
    }

    async fn review_inbox_batch(
        &self,
        client: &Client,
        batch: &[ReviewInput],
    ) -> AppResult<Vec<MailReview>> {
        if batch.is_empty() {
            return Ok(Vec::new());
        }
        if self
            .store
            .ai_attempts_reserve(1, crate::triage::AI_DAILY_CAP)?
            == 0
        {
            return Err(AppError::invalid("Das KI-Tageslimit ist erreicht."));
        }
        let mails: Vec<_> = batch.iter().map(|input| input.mail.clone()).collect();
        let (reviews, usage) = client
            .review_mail(&mails)
            .await
            .inspect_err(|error| self.note_ai_error(error))?;
        self.store.ai_usage_add(0, usage.cost_usd)?;
        Ok(reviews)
    }

    pub fn ai_apply_inbox_action(
        &self,
        thread_id: Id,
        snapshot: &[InboxReviewMessage],
        action: &ThreadAction,
    ) -> AppResult<ActionResult> {
        match action {
            ThreadAction::Archive
            | ThreadAction::Trash
            | ThreadAction::SetImportant { value: true } => {}
            ThreadAction::Move { folder_id }
                if matches!(
                    self.store.folder_get(*folder_id)?.role,
                    FolderRole::Custom | FolderRole::Archive
                ) => {}
            _ => {
                return Err(AppError::invalid(
                    "Diese Aktion ist in der Posteingangsprüfung nicht verfügbar.",
                ));
            }
        }
        let outcome = self
            .store
            .apply_reviewed_thread_action(thread_id, snapshot, action)?;
        if outcome.messages_changed > 0 {
            self.mail_changed(outcome.account_ids.clone());
        }
        if !outcome.op_ids.is_empty() {
            self.kick(&outcome.account_ids);
        }
        Ok(outcome.result())
    }

    /// When a thread is opened: summarise it once in the background if summaries are on and
    /// it shows enough text. Never on the read path, never twice for the same newest message.
    pub(crate) fn summarise_later(&self, records: &[MessageRecord]) {
        let Some(newest) = records.last() else {
            return;
        };
        if newest.summary.is_some() {
            return;
        }
        let Ok(settings) = self.settings_get() else {
            return;
        };
        if !settings.ai.summaries || !settings.ai.enabled {
            return;
        }
        let own = self
            .store
            .account_get(newest.account_id)
            .map(|a| a.email.trim().to_lowercase())
            .unwrap_or_default();
        let thread: Vec<MailForAi> = records
            .iter()
            .filter(|r| r.body_fetched && !r.flags.draft)
            .map(|r| {
                let mine = r.folder_role == FolderRole::Sent
                    || r.from.email.trim().eq_ignore_ascii_case(&own);
                let from = if mine {
                    Address::new(Some("Ich"), "")
                } else {
                    r.from.clone()
                };
                mail_for_ai(&from, &r.subject, visible_body(r))
            })
            .collect();
        let shown: usize = thread.iter().map(|m| m.text.chars().count()).sum();
        if shown < SUMMARY_MIN_CHARS {
            return;
        }
        let key = (newest.thread_id, newest.id);
        if !lock(&self.ai.summarised).insert(key) {
            return;
        }
        let client = match self.ai_client(&settings) {
            Ok(Some(c)) => c,
            _ => return,
        };
        let store = Arc::clone(&self.store);
        let events = Arc::clone(&self.events);
        let message_id = newest.id;
        let account_id = newest.account_id;
        tauri::async_runtime::spawn(async move {
            match client.summarise(&thread).await {
                Ok(summary) => {
                    let saved = tokio::task::spawn_blocking(move || {
                        store.message_set_summary(message_id, Some(&summary.text))?;
                        store.ai_usage_add(0, summary.usage.cost_usd)
                    })
                    .await;
                    if matches!(saved, Ok(Ok(()))) {
                        events.emit(StokeEvent::MailChanged {
                            account_ids: vec![account_id],
                        });
                    }
                }
                Err(e) => tracing::info!(error = %e, "summary"),
            }
        });
    }
}
