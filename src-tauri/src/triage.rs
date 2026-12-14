//! The incoming-mail worker: sorts every new message once, applies the owner's rules and block
//! list to mail that just arrived, asks the AI about what the heuristics cannot place, and
//! notifies. Its state lives in the store (`triage` column), so it resumes after a restart.
//!
//! Order per message: heuristics → (unsure, AI on, recent inbox mail) the AI → rules and block
//! list (only `arrived_new`) → notification (only `arrived_new`).

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use stoke_ai::{AiError, Certainty, Classification, Classified, HeuristicInput, heuristics};
use stoke_core::{
    Category, Decider, FolderRole, Id, Rule, RuleAction, RuleHit, Settings, StokeEvent, TriageItem,
    TriageReport, TriageResult, TriageState, evaluate_rules,
};
use stoke_privacy::strip_invisible;
use tokio::sync::{Notify, Semaphore};

use crate::ai::{mail_for_ai, visible_body};
use crate::core::{Core, now_ms};
use crate::error::AppResult;

// ---------- Limits, in one place ----------

/// Messages sorted by heuristics per pass.
pub const PENDING_BATCH: u32 = 200;
/// Messages handed to the AI per pass.
pub const AI_BATCH: u32 = 24;
/// Requests to OpenRouter at the same time.
pub const AI_CONCURRENCY: usize = 3;
/// Only inbox mail younger than this (or that just arrived) goes to the AI.
pub const AI_MAX_AGE_MS: i64 = 14 * 24 * 3600 * 1000;
/// Classification requests per UTC day; beyond it the heuristics decide alone.
pub const AI_DAILY_CAP: u32 = 300;
/// How long the AI waits for a body that is being downloaded before it classifies from
/// sender and subject alone.
pub const BODY_WAIT: Duration = Duration::from_secs(30);
/// The longest a mail waits for the AI, counted from when the worker first saw it waiting.
/// After that it is settled with the heuristic guess, so rules, the block list and the
/// notification never depend on OpenRouter being reachable. Includes [`BODY_WAIT`].
pub const AI_MAX_WAIT: Duration = Duration::from_secs(120);
/// How often the worker looks again while bodies are on their way.
const BODY_RECHECK: Duration = Duration::from_secs(3);
/// The slow timer that catches anything no event announced.
pub const IDLE_WAKE: Duration = Duration::from_secs(5 * 60);
pub const NO_CREDIT_PAUSE: Duration = Duration::from_secs(30 * 60);
/// When a 429 comes without `Retry-After`.
pub const RATE_LIMIT_PAUSE: Duration = Duration::from_secs(60);
pub const BACKOFF_START: Duration = Duration::from_secs(30);
pub const BACKOFF_MAX: Duration = Duration::from_secs(15 * 60);

/// Log names of the two block lists (they appear in the activity log as "Regel «…»").
pub const BLOCKED_LIST: &str = "Blockierte Absender";
pub const SPAM_LIST: &str = "Spam-Absender";

/// Wakes the worker; cheap to call from anywhere.
#[derive(Default)]
pub struct TriageHandle(Notify);

impl TriageHandle {
    pub fn wake(&self) {
        self.0.notify_one();
    }

    async fn woken(&self) {
        self.0.notified().await;
    }
}

fn heuristic(item: &TriageItem) -> Classification {
    heuristics::classify(&HeuristicInput {
        from: item.from.clone(),
        subject: item.subject.clone(),
        list_id: item.list_id.clone(),
        list_unsubscribe: item.list_unsubscribe.clone(),
        auto_submitted: item.auto_submitted.clone(),
        precedence: item.precedence.clone(),
        written_to: item.written_to,
        has_calendar_part: item.has_calendar_part,
    })
}

fn blocked_or_spam(item: &TriageItem) -> bool {
    item.sender_blocked || item.sender_spam
}

/// Recent inbox mail: the only mail worth paying for.
pub fn ai_eligible(item: &TriageItem, now: i64) -> bool {
    item.folder_role == FolderRole::Inbox
        && !blocked_or_spam(item)
        && (item.arrived_new || now - item.date <= AI_MAX_AGE_MS)
}

/// What the owner asked for: a blocked sender's new mail is marked read and goes to the
/// trash; a spam sender's new mail goes to the spam folder (which also teaches the server's
/// filter). Both only for mail that just arrived.
pub fn block_list_hit(item: &TriageItem) -> Option<RuleHit> {
    if item.sender_blocked {
        Some(RuleHit {
            rule_id: 0,
            rule_name: BLOCKED_LIST.into(),
            actions: vec![RuleAction::MarkRead, RuleAction::Trash],
        })
    } else if item.sender_spam {
        Some(RuleHit {
            rule_id: 0,
            rule_name: SPAM_LIST.into(),
            actions: vec![RuleAction::Spam],
        })
    } else {
        None
    }
}

/// Rule hits for one message with its final category: the block list, or the account's rules.
fn rule_hits(item: &TriageItem, category: Category, rules: &[Rule]) -> Vec<RuleHit> {
    if !item.arrived_new {
        return Vec::new();
    }
    if let Some(hit) = block_list_hit(item) {
        return vec![hit];
    }
    let mut facts = item.facts();
    facts.category = category;
    evaluate_rules(rules, &facts)
}

/// Is the built-in AI on for sorting?
pub fn ai_sorting_on(settings: &Settings) -> bool {
    let ai = &settings.ai;
    (ai.categorize || ai.detect_importance)
        && ai.has_api_key
        && ai.region_ok()
        && ai.api_key_valid != Some(false)
}

/// Everything about a just-arrived message that decides whether it is announced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotifyFacts {
    pub notifications_on: bool,
    pub arrived_new: bool,
    pub seen: bool,
    /// Where the message is now, after rules and the block list.
    pub folder_role: FolderRole,
    pub category: Category,
    pub important: bool,
}

/// Announce new, unread inbox mail from a person or marked important.
pub fn should_notify(f: &NotifyFacts) -> bool {
    f.notifications_on
        && f.arrived_new
        && !f.seen
        && f.folder_role == FolderRole::Inbox
        && (f.category == Category::Person || f.important)
}

const NOTIFY_SUBJECT_CHARS: usize = 120;

fn shorten(s: &str, max: usize) -> String {
    let s: String = strip_invisible(s)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if s.chars().count() <= max {
        s
    } else {
        let cut: String = s.chars().take(max.saturating_sub(1)).collect();
        format!("{}…", cut.trim_end())
    }
}

/// Title and body of the one notification for a burst: sender and subject for a single
/// message, a count and the senders for several. Never body text.
pub fn notification_text(mails: &[(String, String)]) -> Option<(String, String)> {
    match mails {
        [] => None,
        [(sender, subject)] => {
            let subject = shorten(subject, NOTIFY_SUBJECT_CHARS);
            Some((
                shorten(sender, 80),
                if subject.is_empty() {
                    "(Kein Betreff)".into()
                } else {
                    subject
                },
            ))
        }
        many => {
            let mut senders: Vec<String> = Vec::new();
            for (s, _) in many {
                let s = shorten(s, 40);
                if !senders.contains(&s) {
                    senders.push(s);
                }
            }
            let shown = senders.len().min(3);
            let mut body = senders[..shown].join(", ");
            if senders.len() > shown {
                body.push_str(" und weitere");
            }
            Some((format!("{} neue Nachrichten", many.len()), body))
        }
    }
}

impl Core {
    /// After a batch was recorded: refresh the lists and report what the rules did.
    fn after_record(&self, report: &TriageReport) {
        if report.recorded == 0 {
            return;
        }
        if !report.account_ids.is_empty() {
            self.emit(StokeEvent::MailChanged {
                account_ids: report.account_ids.clone(),
            });
        }
        for id in &report.activity_ids {
            match self.store.activity_get(*id) {
                Ok(entry) => self.emit(StokeEvent::Activity { entry }),
                Err(e) => tracing::warn!(error = %e, "read activity"),
            }
        }
        if !report.activity_ids.is_empty() {
            // Ops from rules and the block list (moves, flags) should reach the server soon.
            self.kick(&report.account_ids);
        }
    }

    fn rules_cached<'a>(&self, cache: &'a mut HashMap<Id, Vec<Rule>>, account: Id) -> &'a [Rule] {
        cache.entry(account).or_insert_with(|| {
            self.store.rules_for_account(account).unwrap_or_else(|e| {
                tracing::warn!(error = %e, "read rules");
                Vec::new()
            })
        })
    }

    /// Posts one notification for the messages that just arrived and deserve one.
    fn announce(&self, items: &[&TriageItem]) {
        let arrived: Vec<&&TriageItem> = items.iter().filter(|i| i.arrived_new).collect();
        if arrived.is_empty() {
            return;
        }
        let Ok(settings) = self.store.settings_get() else {
            return;
        };
        let mut mails = Vec::new();
        for item in arrived {
            let Ok(now) = self.store.message_get(item.message_id) else {
                continue;
            };
            let facts = NotifyFacts {
                notifications_on: settings.general.notifications,
                arrived_new: item.arrived_new,
                seen: now.flags.seen,
                folder_role: now.folder_role,
                category: now.category,
                important: now.important,
            };
            if should_notify(&facts) {
                let sender = now
                    .from
                    .name
                    .clone()
                    .unwrap_or_else(|| now.from.email.clone());
                mails.push((sender, now.subject.clone()));
            }
        }
        if let Some((title, body)) = notification_text(&mails) {
            self.desktop.notify(&title, &body);
        }
    }

    /// One pass over pending mail: heuristics, and for mail that is done, rules and the block
    /// list. Unsure recent inbox mail waits for the AI when it is on. Returns how many it
    /// recorded.
    pub fn triage_pending(&self) -> AppResult<usize> {
        let items = self
            .store
            .triage_next(TriageState::Pending, PENDING_BATCH)?;
        if items.is_empty() {
            return Ok(0);
        }
        let settings = self.settings_get()?;
        let ai_on = ai_sorting_on(&settings);
        let now = now_ms();
        let mut rules = HashMap::new();
        let mut done = Vec::new();
        let results: Vec<TriageResult> = items
            .iter()
            .map(|item| {
                let h = heuristic(item);
                let to_ai = ai_on && h.certainty == Certainty::Unsure && ai_eligible(item, now);
                let hits = if to_ai {
                    Vec::new()
                } else {
                    done.push(item);
                    rule_hits(
                        item,
                        h.category,
                        self.rules_cached(&mut rules, item.account_id),
                    )
                };
                TriageResult {
                    message_id: item.message_id,
                    category: Some(h.category),
                    important: Some(h.important || item.sender_important),
                    decided_by: Decider::Heuristic,
                    waiting_for_ai: to_ai,
                    rules: hits,
                }
            })
            .collect();
        let report = self.store.triage_record(&results)?;
        self.after_record(&report);
        self.announce(&done);
        Ok(report.recorded)
    }

    /// Finishes waiting messages with what is stored (the heuristic guess) plus rules.
    fn settle(&self, items: &[TriageItem]) -> AppResult<usize> {
        if items.is_empty() {
            return Ok(0);
        }
        let mut rules = HashMap::new();
        let results: Vec<TriageResult> = items
            .iter()
            .map(|item| TriageResult {
                message_id: item.message_id,
                category: None,
                important: None,
                decided_by: Decider::Heuristic,
                waiting_for_ai: false,
                rules: rule_hits(
                    item,
                    item.category,
                    self.rules_cached(&mut rules, item.account_id),
                ),
            })
            .collect();
        let report = self.store.triage_record(&results)?;
        self.after_record(&report);
        self.announce(&items.iter().collect::<Vec<_>>());
        Ok(report.recorded)
    }

    /// Records the AI's answers, with rules on the final category.
    fn record_ai(
        &self,
        answered: &[(TriageItem, Classified)],
        settings: &Settings,
    ) -> AppResult<usize> {
        if answered.is_empty() {
            return Ok(0);
        }
        let mut rules = HashMap::new();
        let results: Vec<TriageResult> = answered
            .iter()
            .map(|(item, c)| {
                let category = if settings.ai.categorize {
                    c.classification.category
                } else {
                    item.category
                };
                TriageResult {
                    message_id: item.message_id,
                    category: settings.ai.categorize.then_some(category),
                    important: settings
                        .ai
                        .detect_importance
                        .then_some(c.classification.important || item.sender_important),
                    decided_by: Decider::Ai,
                    waiting_for_ai: false,
                    rules: rule_hits(
                        item,
                        category,
                        self.rules_cached(&mut rules, item.account_id),
                    ),
                }
            })
            .collect();
        let cost: f64 = answered.iter().map(|(_, c)| c.usage.cost_usd).sum();
        self.store.ai_usage_add(answered.len() as i64, cost)?;
        let report = self.store.triage_record(&results)?;
        self.after_record(&report);
        let items: Vec<&TriageItem> = answered.iter().map(|(i, _)| i).collect();
        self.announce(&items);
        Ok(report.recorded)
    }
}

/// What the AI step remembers between passes.
#[derive(Debug)]
pub struct AiGate {
    paused_until: Option<Instant>,
    /// Key generation that was rejected as invalid: no requests until the key changes.
    key_blocked: Option<u64>,
    /// Settings generation whose model is not available: none until the settings change.
    model_blocked: Option<u64>,
    backoff: Duration,
    body_requested: HashMap<Id, Instant>,
    /// When the worker first saw each mail waiting for the AI.
    first_seen: HashMap<Id, Instant>,
    pub body_wait: Duration,
    pub max_wait: Duration,
    pub daily_cap: u32,
}

impl Default for AiGate {
    fn default() -> Self {
        AiGate {
            paused_until: None,
            key_blocked: None,
            model_blocked: None,
            backoff: BACKOFF_START,
            body_requested: HashMap::new(),
            first_seen: HashMap::new(),
            body_wait: BODY_WAIT,
            max_wait: AI_MAX_WAIT,
            daily_cap: AI_DAILY_CAP,
        }
    }
}

/// What the AI pass did, for scheduling the next one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiPass {
    /// Nothing waits for the AI.
    Idle,
    /// Messages were recorded; look again at once.
    Progress(usize),
    /// Requests are paused until then.
    Paused(Instant),
    /// Bodies are on their way.
    WaitingForBodies,
}

async fn blocking<T: Send + 'static>(
    core: &Arc<Core>,
    f: impl FnOnce(&Core) -> T + Send + 'static,
) -> Option<T> {
    let core = Arc::clone(core);
    tokio::task::spawn_blocking(move || f(&core)).await.ok()
}

/// What a failed classification means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// The key was rejected: store it as invalid, ask nothing until it changes.
    KeyInvalid,
    /// Out of credit or rate limited: wait this long, the message stays waiting.
    Pause(Duration),
    /// Network, timeout or server trouble: back off, the message stays waiting.
    Backoff,
    /// A 403 in EU mode: the plan or a refusal of this mail. Check the key, settle the mail.
    CheckRegion,
    /// The model has no zero-retention endpoint: settle, and ask nothing until the settings
    /// change.
    ModelGone,
    /// This mail cannot be classified (refused, unusable answer): settle it with the guess.
    Settle,
}

pub fn failure(e: &AiError) -> Failure {
    match e {
        AiError::InvalidKey => Failure::KeyInvalid,
        AiError::NoCredit => Failure::Pause(NO_CREDIT_PAUSE),
        AiError::RateLimited { retry_after } => {
            Failure::Pause(retry_after.unwrap_or(RATE_LIMIT_PAUSE))
        }
        AiError::Network | AiError::Timeout | AiError::Server { .. } => Failure::Backoff,
        AiError::EuRegionUnavailable => Failure::CheckRegion,
        AiError::ModelUnavailable => Failure::ModelGone,
        AiError::Forbidden
        | AiError::BadRequest
        | AiError::InvalidResponse
        | AiError::Unexpected { .. }
        | AiError::EmptyInput
        | AiError::InputTooLong
        | AiError::InvalidLanguage => Failure::Settle,
    }
}

impl AiGate {
    fn pause(&mut self, d: Duration) {
        let until = Instant::now() + d;
        self.paused_until = Some(self.paused_until.map_or(until, |u| u.max(until)));
    }

    /// A pause that outlasts the longest a mail may wait: nothing is held for it.
    fn long_pause(&self) -> bool {
        self.paused_until
            .is_some_and(|until| until.saturating_duration_since(Instant::now()) > self.max_wait)
    }

    fn overdue(&self, id: Id) -> bool {
        self.first_seen
            .get(&id)
            .is_some_and(|seen| seen.elapsed() >= self.max_wait)
    }

    fn forget(&mut self, id: Id) {
        self.first_seen.remove(&id);
        self.body_requested.remove(&id);
    }
}

/// One pass over messages waiting for the AI.
pub async fn triage_ai(core: &Arc<Core>, gate: &mut AiGate) -> AppResult<AiPass> {
    let Some(read) = blocking(core, |c| -> AppResult<(Vec<TriageItem>, Settings)> {
        Ok((
            c.store.triage_next(TriageState::WaitingAi, AI_BATCH)?,
            c.settings_get()?,
        ))
    })
    .await
    else {
        return Ok(AiPass::Idle);
    };
    let (items, settings) = read?;
    if items.is_empty() {
        return Ok(AiPass::Idle);
    }
    let key_gen = core.ai.key_gen.load(Ordering::Relaxed);
    let settings_gen = core.ai.settings_gen.load(Ordering::Relaxed);
    let usable = ai_sorting_on(&settings)
        && gate.key_blocked != Some(key_gen)
        && gate.model_blocked != Some(settings_gen);
    let now = now_ms();
    if !usable {
        let n = blocking(core, move |c| c.settle(&items))
            .await
            .unwrap_or(Ok(0))?;
        return Ok(AiPass::Progress(n));
    }
    let attempts_today = match blocking(core, |c| c.store.ai_attempts_today()).await {
        Some(Ok(attempts)) => attempts,
        result => {
            if let Some(Err(error)) = result {
                tracing::warn!(error = %error, "read daily AI attempt count");
            } else {
                tracing::warn!("worker failed to read daily AI attempt count");
            }
            for item in &items {
                gate.forget(item.message_id);
            }
            let n = blocking(core, move |c| c.settle(&items))
                .await
                .unwrap_or(Ok(0))?;
            return Ok(AiPass::Progress(n));
        }
    };
    // Forget what nobody will look at again (the message was settled or removed).
    let hour = Duration::from_secs(3600);
    gate.body_requested.retain(|_, at| at.elapsed() < hour);
    gate.first_seen.retain(|_, at| at.elapsed() < hour);
    let seen_now = Instant::now();
    for item in &items {
        gate.first_seen.entry(item.message_id).or_insert(seen_now);
    }
    // Mail that waited long enough, or all of it while requests stay paused longer than a
    // mail may wait, is settled now: the AI is an extra, not a gate for rules or notices.
    let long_pause = gate.long_pause();
    let (mut settle, items): (Vec<TriageItem>, Vec<TriageItem>) = items
        .into_iter()
        .partition(|item| long_pause || gate.overdue(item.message_id));
    if let Some(until) = gate.paused_until {
        if Instant::now() < until {
            if settle.is_empty() {
                return Ok(AiPass::Paused(until));
            }
            for item in &settle {
                gate.forget(item.message_id);
            }
            let n = blocking(core, move |c| c.settle(&settle))
                .await
                .unwrap_or(Ok(0))?;
            return Ok(AiPass::Progress(n));
        }
        gate.paused_until = None;
    }
    let mut ask = Vec::new();
    let mut fetch = Vec::new();
    for item in items {
        if !ai_eligible(&item, now)
            || attempts_today as usize + ask.len() >= gate.daily_cap as usize
        {
            settle.push(item);
        } else if item.body_fetched {
            ask.push(item);
        } else {
            match gate.body_requested.get(&item.message_id) {
                None => {
                    gate.body_requested.insert(item.message_id, Instant::now());
                    fetch.push((item.message_id, item.account_id));
                }
                Some(at) if at.elapsed() >= gate.body_wait => ask.push(item),
                Some(_) => {}
            }
        }
    }
    let waiting_for_bodies = !fetch.is_empty()
        || gate
            .body_requested
            .values()
            .any(|at| at.elapsed() < gate.body_wait);
    if !fetch.is_empty() {
        core.fetch_bodies_later(fetch);
    }

    let client = {
        let s = settings.clone();
        blocking(core, move |c| c.ai_client(&s)).await
    };
    let client = match client {
        Some(Ok(Some(client))) => Arc::new(client),
        _ => {
            // No key any more, or the EU region is known to be out of reach: no AI.
            settle.extend(ask);
            let n = blocking(core, move |c| c.settle(&settle))
                .await
                .unwrap_or(Ok(0))?;
            return Ok(AiPass::Progress(n));
        }
    };

    // What the model sees: visible sender, subject and body, nothing else.
    let prepared = blocking(core, move |c| {
        ask.into_iter()
            .enumerate()
            .map(|(index, item)| {
                let text = if item.body_fetched {
                    c.store
                        .message_get(item.message_id)
                        .map(|r| visible_body(&r))
                        .unwrap_or_default()
                } else {
                    String::new()
                };
                let mail = mail_for_ai(&item.from, &item.subject, text);
                (index, item, mail)
            })
            .collect::<Vec<_>>()
    })
    .await
    .unwrap_or_default();

    let requested = u32::try_from(prepared.len()).unwrap_or(u32::MAX);
    let daily_cap = gate.daily_cap;
    let reservation = blocking(core, move |c| {
        c.store.ai_attempts_reserve(requested, daily_cap)
    })
    .await;
    let reserved = match reservation {
        Some(Ok(reserved)) => reserved as usize,
        result => {
            if let Some(Err(error)) = result {
                tracing::warn!(error = %error, "reserve daily AI attempts");
            } else {
                tracing::warn!("worker failed to reserve daily AI attempts");
            }
            settle.extend(prepared.into_iter().map(|(_, item, _)| item));
            for item in &settle {
                gate.forget(item.message_id);
            }
            let n = blocking(core, move |c| c.settle(&settle))
                .await
                .unwrap_or(Ok(0))?;
            return Ok(AiPass::Progress(n));
        }
    };
    let mut dispatch = Vec::with_capacity(reserved);
    for (index, item, mail) in prepared {
        if index < reserved {
            dispatch.push((index, (item, mail)));
        } else {
            settle.push(item);
        }
    }

    let slots = Arc::new(Semaphore::new(AI_CONCURRENCY));
    let mut tasks = tokio::task::JoinSet::new();
    for (index, (item, mail)) in dispatch {
        let client = Arc::clone(&client);
        let slots = Arc::clone(&slots);
        tasks.spawn(async move {
            let _slot = slots.acquire_owned().await;
            let result = client.classify(&mail).await;
            (index, item, result)
        });
    }
    let mut outcomes = Vec::new();
    while let Some(done) = tasks.join_next().await {
        if let Ok(o) = done {
            outcomes.push(o);
        }
    }
    outcomes.sort_by_key(|(i, _, _)| *i);

    let mut answered = Vec::new();
    let mut kept = Vec::new();
    let mut backed_off = false;
    let mut key_invalid = false;
    let mut check_region = false;
    for (_, item, result) in outcomes {
        let e = match result {
            Ok(c) => {
                gate.forget(item.message_id);
                answered.push((item, c));
                continue;
            }
            Err(e) => e,
        };
        tracing::info!(error = %e, "classify");
        let settle_it = match failure(&e) {
            Failure::KeyInvalid => {
                key_invalid = true;
                gate.key_blocked = Some(key_gen);
                false
            }
            Failure::Pause(d) => {
                gate.pause(d);
                false
            }
            Failure::Backoff => {
                if !backed_off {
                    backed_off = true;
                    gate.pause(gate.backoff);
                    gate.backoff = (gate.backoff * 2).min(BACKOFF_MAX);
                }
                false
            }
            Failure::CheckRegion => {
                check_region = settings.ai.eu_only;
                true
            }
            Failure::ModelGone => {
                gate.model_blocked = Some(settings_gen);
                true
            }
            Failure::Settle => true,
        };
        if settle_it {
            settle.push(item);
        } else {
            kept.push(item);
        }
    }
    // A rejected key or a pause longer than a mail may wait: settle instead of holding.
    if key_invalid || gate.long_pause() {
        settle.append(&mut kept);
    }
    for item in &settle {
        gate.forget(item.message_id);
    }
    if key_invalid {
        blocking(core, |c| c.note_ai_error(&AiError::InvalidKey)).await;
    }
    if check_region {
        // Stores what the key endpoint says about the EU; a known "no" turns the AI off.
        if let Some(Err(e)) = blocking(core, |c| c.check_openrouter_key()).await {
            tracing::warn!(error = %e, "check key after 403");
        }
    }
    if !answered.is_empty() {
        gate.backoff = BACKOFF_START;
    }
    let recorded = blocking(core, move |c| -> AppResult<usize> {
        Ok(c.record_ai(&answered, &settings)? + c.settle(&settle)?)
    })
    .await
    .unwrap_or(Ok(0))?;
    if recorded > 0 {
        return Ok(AiPass::Progress(recorded));
    }
    if let Some(until) = gate.paused_until {
        return Ok(AiPass::Paused(until));
    }
    if waiting_for_bodies {
        return Ok(AiPass::WaitingForBodies);
    }
    Ok(AiPass::Idle)
}

/// The worker: runs until the app quits.
pub async fn run(core: Arc<Core>) {
    let mut gate = AiGate::default();
    loop {
        let pending = blocking(&core, |c| c.triage_pending()).await;
        let more_pending = match pending {
            Some(Ok(n)) => n as u32 >= PENDING_BATCH,
            Some(Err(e)) => {
                tracing::warn!(error = %e, "triage");
                false
            }
            None => false,
        };
        let ai = match triage_ai(&core, &mut gate).await {
            Ok(pass) => pass,
            Err(e) => {
                tracing::warn!(error = %e, "triage ai");
                AiPass::Idle
            }
        };
        if more_pending || matches!(ai, AiPass::Progress(_)) {
            tokio::task::yield_now().await;
            continue;
        }
        let wait = match ai {
            AiPass::Paused(until) => until
                .saturating_duration_since(Instant::now())
                .min(IDLE_WAKE),
            AiPass::WaitingForBodies => BODY_RECHECK,
            _ => IDLE_WAKE,
        };
        tokio::select! {
            () = core.triage.woken() => {}
            () = tokio::time::sleep(wait) => {}
        }
    }
}

#[cfg(test)]
#[path = "triage_tests.rs"]
mod tests;
