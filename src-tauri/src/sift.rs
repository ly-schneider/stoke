//! Sichten in the app: cards with local suggestions and a verified unsubscribe, the AI's
//! opinion on a few threads at a time, and applying one decision.

use stoke_ai::sift::suggest;
use stoke_ai::{AiSiftDecision, AiSiftVerdict, MailForAi, SIFT_BATCH_SIZE};
use stoke_core::{
    Category, Id, SiftApplyInput, SiftApplyResult, SiftAssessFacts, SiftAssessment, SiftCard,
    SiftDecision, SiftQueue, SiftSource, SiftSuggestion, UnsubscribeResult,
};

use crate::ai::{mail_for_ai, visible_body};
use crate::core::{Core, now_ms};
use crate::error::{AppError, AppResult};
use crate::render::{ipc_unsubscribe, unsubscribe_from_source};
use crate::triage::AI_DAILY_CAP;

/// The model may suggest trash and spam, but only where a mistake costs little: never for
/// people the owner writes to, protected threads, or (for trash) receipts, personal mail and
/// mail with attachments.
fn guarded(facts: &SiftAssessFacts, verdict: AiSiftVerdict) -> SiftSuggestion {
    let thread = &facts.thread;
    let protected = thread.starred || thread.important || facts.sender_important;
    let allowed = match verdict.decision {
        AiSiftDecision::Trash => {
            matches!(
                thread.category,
                Category::Newsletter | Category::Notification | Category::Other
            ) && !facts.written_to
                && !protected
                && !thread.has_attachments
        }
        AiSiftDecision::Spam => !facts.written_to && !protected,
        _ => true,
    };
    if !allowed {
        return SiftSuggestion {
            decision: SiftDecision::Keep,
            reason: "Lieber selbst prüfen".into(),
            source: SiftSource::Ai,
            sure: false,
        };
    }
    SiftSuggestion {
        decision: verdict.decision.decision(),
        reason: verdict.reason,
        source: SiftSource::Ai,
        sure: !matches!(
            verdict.decision,
            AiSiftDecision::Trash | AiSiftDecision::Spam
        ),
    }
}

impl Core {
    /// The inbox as Sichten cards with local suggestions. Reads only the database.
    pub fn sift_queue(&self, account_id: Option<Id>) -> AppResult<SiftQueue> {
        if let Some(id) = account_id {
            self.store.account_get(id)?;
        }
        let facts = self.store.sift_queue_facts(account_id)?;
        let now = now_ms();
        let cards = facts
            .cards
            .into_iter()
            .map(|card| {
                let unsubscribe = card
                    .unsubscribe_sources
                    .iter()
                    .find_map(unsubscribe_from_source);
                let suggestion = suggest(&card, unsubscribe.is_some(), now);
                SiftCard {
                    key: card.key,
                    section: card.section,
                    sender: card.sender,
                    contact_id: card.contact_id,
                    logo_domain: card.logo_domain,
                    sender_important: card.sender_important,
                    threads: card.threads,
                    history: card.history,
                    unsubscribe: unsubscribe.as_ref().map(ipc_unsubscribe),
                    suggestion,
                }
            })
            .collect();
        Ok(SiftQueue {
            cards,
            thread_count: facts.thread_count,
        })
    }

    /// One request about the newest inbound inbox mail of up to [`SIFT_BATCH_SIZE`] threads.
    /// Threads without such mail are left out of the answer.
    pub fn sift_assess(&self, thread_ids: &[Id]) -> AppResult<Vec<SiftAssessment>> {
        if thread_ids.len() > SIFT_BATCH_SIZE {
            return Err(AppError::invalid(format!(
                "Höchstens {SIFT_BATCH_SIZE} Unterhaltungen auf einmal."
            )));
        }
        if thread_ids.is_empty() {
            return Ok(Vec::new());
        }
        let settings = self.settings_get()?;
        let client = self.manual_ai_client(
            &settings,
            "Für KI-Vorschläge fehlt der OpenRouter-Schlüssel.",
        )?;
        let facts = self.store.sift_assess_facts(thread_ids)?;
        if facts.is_empty() {
            return Ok(Vec::new());
        }
        let mut missing = Vec::new();
        let mails: Vec<MailForAi> = facts
            .iter()
            .map(|f| {
                let text = if f.message.body_fetched {
                    visible_body(&f.message)
                } else {
                    missing.push((f.message.id, f.message.account_id));
                    String::new()
                };
                mail_for_ai(&f.message.from, &f.message.subject, text)
            })
            .collect();
        self.fetch_bodies_later(missing);
        if self.store.ai_attempts_reserve(1, AI_DAILY_CAP)? == 0 {
            return Err(AppError::invalid("Das KI-Tageslimit ist erreicht."));
        }
        let (verdicts, usage) = tauri::async_runtime::block_on(client.sift_mail(&mails))
            .inspect_err(|error| self.note_ai_error(error))?;
        self.store.ai_usage_add(0, usage.cost_usd)?;
        Ok(facts
            .iter()
            .zip(verdicts)
            .map(|(f, verdict)| SiftAssessment {
                thread_id: f.thread.id,
                suggestion: guarded(f, verdict),
            })
            .collect())
    }

    /// Checks the input, unsubscribes first when asked to (outside the transaction), then
    /// applies everything else in one undoable step.
    pub fn sift_apply(&self, input: &SiftApplyInput) -> AppResult<SiftApplyResult> {
        let check = self.store.sift_check(input)?;
        let unsubscribe =
            if input.decision == SiftDecision::Unsubscribe && !check.remaining.is_empty() {
                let sender = input.sender_email.as_deref().unwrap_or_default();
                Some(self.sift_unsubscribe(&check.remaining, sender)?)
            } else {
                None
            };
        let outcome = self.store.sift_apply(input)?;
        if outcome.undo_id.is_some() {
            self.mail_changed(outcome.account_ids.clone());
        }
        if !outcome.op_ids.is_empty() {
            self.kick(&outcome.account_ids);
        }
        Ok(SiftApplyResult {
            undo_id: outcome.undo_id,
            skipped: outcome.skipped,
            unsubscribe,
            rule_id: outcome.rule_id,
        })
    }

    /// The newest of the sender's mail in these threads that offers an unsubscribe, through
    /// the same path as the reader's button. A failure is an outcome, not an error: the
    /// threads are trashed either way.
    fn sift_unsubscribe(&self, thread_ids: &[Id], sender: &str) -> AppResult<UnsubscribeResult> {
        let message_id = self
            .store
            .sift_unsubscribe_sources(thread_ids, sender)?
            .iter()
            .find(|source| unsubscribe_from_source(source).is_some())
            .map(|source| source.message_id)
            .ok_or_else(|| AppError::invalid("Dieser Absender bietet keine Abmeldung an."))?;
        Ok(self
            .message_unsubscribe(message_id)
            .unwrap_or_else(|error| UnsubscribeResult {
                ok: false,
                message: error.to_string(),
            }))
    }
}

#[cfg(test)]
#[path = "sift_tests.rs"]
mod tests;
