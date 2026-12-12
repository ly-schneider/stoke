//! Settings, rules, the activity log, and the features of the next wave.

use std::sync::atomic::Ordering;
use std::time::{Duration, SystemTime};

use crate::core::now_ms;
use stoke_core::{
    ActivityEntry, AiModel, Id, Origin, RewriteRequest, Rule, RuleInput, Settings, SettingsPatch,
    SettingsRuntime, SparkImportPreview, SparkImportResult, SparkImportSelection, StokeEvent,
};

use crate::core::Core;
use crate::error::{AppError, AppResult};
use crate::secrets::OPENROUTER_KEY;

/// How long after its last sign of life an MCP client counts as connected.
const MCP_CONNECTED_FOR: Duration = Duration::from_secs(5 * 60);
const MAX_ACTIVITY: u32 = 500;

impl Core {
    /// Last four characters of the stored OpenRouter key, `None` without a key.
    fn api_key_hint(&self) -> Option<String> {
        let mut cached = self
            .api_key_hint
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(hint) = &*cached {
            return hint.clone();
        }
        // Read once: every Keychain read of an unsigned dev build can prompt the user.
        match self.secrets.get(OPENROUTER_KEY) {
            Ok(key) => {
                let hint = key.as_deref().map(key_hint);
                *cached = Some(hint.clone());
                hint
            }
            Err(_) => None,
        }
    }

    fn mcp_connected(&self) -> bool {
        let window = MCP_CONNECTED_FOR.as_millis() as i64;
        let heartbeat = std::fs::metadata(self.paths.mcp_heartbeat())
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| SystemTime::now().duration_since(t).ok())
            .is_some_and(|age| age < MCP_CONNECTED_FOR);
        let wrote = now_ms() - self.last_external_write.load(Ordering::Relaxed) < window;
        heartbeat || wrote
    }

    /// Fills what the store cannot know and derives the `enabled` flags.
    fn with_runtime(&self, settings: Settings) -> Settings {
        let hint = self.api_key_hint();
        settings.with_runtime(&SettingsRuntime {
            has_api_key: hint.is_some(),
            api_key_hint: hint,
            mcp_connected: self.mcp_connected(),
            mcp_command: self.mcp_command.clone(),
        })
    }

    pub fn settings_get(&self) -> AppResult<Settings> {
        Ok(self.with_runtime(self.store.settings_get()?))
    }

    pub fn settings_update(&self, patch: &SettingsPatch) -> AppResult<Settings> {
        let settings = self.with_runtime(self.store.settings_update(patch)?);
        self.emit(StokeEvent::SettingsChanged);
        if patch.privacy.is_some() {
            // Bodies render differently now.
            self.mail_changed(Vec::new());
        }
        Ok(settings)
    }

    pub fn settings_set_open_router_key(&self, key: Option<&str>) -> AppResult<Settings> {
        let key = key.map(str::trim);
        match key {
            Some(k) => {
                if k.is_empty()
                    || k.len() > 400
                    || k.chars().any(|c| c.is_whitespace() || c.is_control())
                {
                    return Err(AppError::invalid("Dieser Schlüssel ist ungültig."));
                }
                self.secrets.set(OPENROUTER_KEY, k)?;
            }
            None => self.secrets.delete(OPENROUTER_KEY)?,
        }
        *self
            .api_key_hint
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(key.map(key_hint));
        // A new key has not been checked against OpenRouter yet.
        let settings = self.with_runtime(self.store.settings_set_api_key_valid(None)?);
        self.emit(StokeEvent::SettingsChanged);
        Ok(settings)
    }

    pub fn rules_list(&self) -> AppResult<Vec<Rule>> {
        Ok(self.store.rules_list()?)
    }

    pub fn rule_save(&self, input: &RuleInput) -> AppResult<Rule> {
        if input.name.trim().is_empty() {
            return Err(AppError::invalid("Bitte der Regel einen Namen geben."));
        }
        Ok(self.store.rule_save(input, Origin::User)?)
    }

    pub fn rule_delete(&self, id: Id) -> AppResult<()> {
        Ok(self.store.rule_delete(id, Origin::User)?)
    }

    pub fn activity_list(&self, limit: u32) -> AppResult<Vec<ActivityEntry>> {
        Ok(self.store.activity_list(limit.clamp(1, MAX_ACTIVITY))?)
    }

    pub fn activity_undo(&self, id: Id) -> AppResult<()> {
        let outcome = self.store.activity_undo(id, Origin::User)?;
        self.mail_changed(outcome.account_ids.clone());
        self.kick(&outcome.account_ids);
        let entry = self.store.activity_get(id)?;
        // The user's own undo entries stay out of the activity list, so no event for them.
        if entry.actor != stoke_core::Actor::User {
            self.emit(StokeEvent::Activity { entry });
        }
        Ok(())
    }

    /// The AI crate comes in the next wave; until then there is nothing to pick.
    pub fn ai_models(&self) -> AppResult<Vec<AiModel>> {
        Ok(Vec::new())
    }

    pub fn ai_rewrite(&self, _request: &RewriteRequest) -> AppResult<String> {
        Err(AppError::NotYet("Die Schreibhilfe"))
    }

    pub fn spark_import_preview(&self) -> AppResult<SparkImportPreview> {
        Err(AppError::NotYet("Der Import aus Spark"))
    }

    pub fn spark_import_run(
        &self,
        _selections: &[SparkImportSelection],
    ) -> AppResult<Vec<SparkImportResult>> {
        Err(AppError::NotYet("Der Import aus Spark"))
    }
}

/// The last four characters, for "sk-…abcd" in the settings.
fn key_hint(key: &str) -> String {
    let chars: Vec<char> = key.chars().collect();
    chars[chars.len().saturating_sub(4)..].iter().collect()
}
