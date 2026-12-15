//! Settings, rules and the activity log.

use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::Duration;

use stoke_core::{
    ActivityEntry, Id, Origin, Rule, RuleInput, Settings, SettingsPatch, SettingsRuntime,
    StokeEvent,
};
use stoke_sync::secrets::OPENROUTER_KEY;

use crate::core::{Core, now_ms};
use crate::error::{AppError, AppResult};

/// `stoke mcp` beats every 15 s; three missed beats mean it is gone.
const MCP_STALE_AFTER: Duration = Duration::from_secs(45);
const MAX_ACTIVITY: u32 = 500;

impl Core {
    pub(crate) fn mcp_connected(&self) -> bool {
        heartbeat_fresh(&self.paths.mcp_heartbeat(), now_ms())
    }

    /// Fills what the store cannot know and derives the `enabled` flags.
    fn with_runtime(&self, settings: Settings) -> Settings {
        let hint = self.openrouter_key().as_deref().map(key_hint);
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
        if patch.ai.is_some() {
            self.ai.settings_gen.fetch_add(1, Ordering::Relaxed);
            self.triage.wake();
        }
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
        self.remember_openrouter_key(key)?;
        if key.is_some() {
            match self.check_openrouter_key() {
                Ok(settings) => return Ok(settings),
                Err(e @ (AppError::Ai(_) | AppError::Invalid(_))) => {
                    tracing::info!(error = %e, "openrouter key check incomplete");
                }
                Err(e) => return Err(e),
            }
        }
        self.emit(StokeEvent::SettingsChanged);
        self.triage.wake();
        self.settings_get()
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
}

/// The last four characters, for "sk-…abcd" in the settings.
fn key_hint(key: &str) -> String {
    let chars: Vec<char> = key.chars().collect();
    chars[chars.len().saturating_sub(4)..].iter().collect()
}

/// True while `mcp.heartbeat` holds a Unix ms timestamp younger than [`MCP_STALE_AFTER`]. A
/// clock that jumped back by less than that still counts.
pub(crate) fn heartbeat_fresh(path: &Path, now: i64) -> bool {
    let limit = MCP_STALE_AFTER.as_millis() as i64;
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| s.trim().parse::<i64>().ok())
        .is_some_and(|beat| (-limit..=limit).contains(&(now - beat)))
}
