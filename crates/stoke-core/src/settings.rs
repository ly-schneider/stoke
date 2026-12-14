//! Settings, stored as JSON values under dotted keys (`ai.model`). Runtime fields
//! (`ai.hasApiKey`, `ai.apiKeyHint`, `mcp.connected`, `mcp.command`) are not stored; the app
//! fills them in with [`Settings::with_runtime`], which also derives `ai.enabled`.
//! `mcp.enabled` is derived from the permissions.

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value};

use crate::error::{Error, Result};
use crate::store::Store;
use crate::types::{
    AiSettings, GeneralSettings, McpSettings, PrivacySettings, Settings, SettingsPatch,
};

/// What only the app knows: Keychain state and MCP liveness.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SettingsRuntime {
    pub has_api_key: bool,
    /// Last four characters of the stored key.
    pub api_key_hint: Option<String>,
    pub mcp_connected: bool,
    /// `None` keeps [`DEFAULT_MCP_COMMAND`].
    pub mcp_command: Option<String>,
}

impl Settings {
    /// Fills the runtime fields and derives `ai.enabled` (key stored, a feature on, region
    /// requirement met) and `mcp.enabled` (a permission on).
    pub fn with_runtime(mut self, rt: &SettingsRuntime) -> Settings {
        self.ai.has_api_key = rt.has_api_key;
        self.ai.api_key_hint = rt.api_key_hint.clone();
        self.ai.enabled = rt.has_api_key && self.ai.any_feature_on() && self.ai.region_ok();
        self.mcp.connected = rt.mcp_connected;
        if let Some(cmd) = &rt.mcp_command {
            self.mcp.command = cmd.clone();
        }
        self.mcp.enabled = self.mcp.any_permission_on();
        self
    }
}
use crate::util::month_key;

/// OpenRouter model id used until the user picks another. Checked on 2026-12-12: served in the
/// EU region and by zero-retention endpoints.
pub const DEFAULT_AI_MODEL: &str = "anthropic/claude-haiku-5.5";
pub const DEFAULT_MCP_COMMAND: &str = "stoke mcp";
/// The undo windows for sending the settings offer, in seconds.
pub const UNDO_SEND_CHOICES: &[u32] = &[0, 5, 10, 20, 30];

pub fn default_settings() -> Settings {
    Settings {
        ai: AiSettings {
            enabled: false,
            has_api_key: false,
            api_key_hint: None,
            api_key_valid: None,
            eu_only: true,
            eu_available: None,
            model: DEFAULT_AI_MODEL.into(),
            detect_importance: true,
            categorize: true,
            summaries: false,
            writing_help: true,
            classified_this_month: 0,
            cost_this_month_usd: 0.0,
        },
        // MCP is off until the user grants a permission (`enabled` is derived from them).
        mcp: McpSettings {
            enabled: false,
            allow_read: false,
            allow_drafts: false,
            allow_organize: false,
            allow_contacts: false,
            allow_rules: false,
            connected: false,
            command: DEFAULT_MCP_COMMAND.into(),
        },
        privacy: PrivacySettings {
            block_trackers: true,
            block_remote_images: true,
            clean_links: true,
        },
        general: GeneralSettings {
            notifications: true,
            mark_read_on_open: true,
            undo_send_seconds: 5,
        },
    }
}

const API_KEY_VALID: &str = "ai.apiKeyValid";
const EU_AVAILABLE: &str = "ai.euAvailable";
const UTC_DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// Keys that are derived, runtime-only or read separately; stored values are ignored.
const NOT_OVERLAID: &[&str] = &[
    "ai.enabled",
    "ai.hasApiKey",
    "ai.apiKeyHint",
    API_KEY_VALID,
    EU_AVAILABLE,
    "ai.classifiedThisMonth",
    "ai.costThisMonthUsd",
    "mcp.enabled",
    "mcp.connected",
    "mcp.command",
];

fn load(conn: &Connection, now: i64) -> Result<Settings> {
    let mut root = serde_json::to_value(default_settings())?;
    let mut stmt = conn.prepare_cached("SELECT key, value FROM settings")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    let mut settings_valid = None;
    let mut eu_available = None;
    for row in rows {
        let (key, raw) = row?;
        if key == API_KEY_VALID {
            settings_valid = serde_json::from_str::<Option<bool>>(&raw).ok().flatten();
            continue;
        }
        if key == EU_AVAILABLE {
            eu_available = serde_json::from_str::<Option<bool>>(&raw).ok().flatten();
            continue;
        }
        if NOT_OVERLAID.contains(&key.as_str()) {
            continue;
        }
        let Some((section, field)) = key.split_once('.') else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        if let Some(Value::Object(obj)) = root.get_mut(section) {
            // Only overwrite known fields with a value of the same JSON type.
            if let Some(slot) = obj.get_mut(field)
                && std::mem::discriminant(slot) == std::mem::discriminant(&value)
            {
                *slot = value;
            }
        }
    }
    let mut settings: Settings = serde_json::from_value(root)?;
    let (classified, cost): (i64, f64) = conn
        .prepare_cached("SELECT classified, cost_usd FROM ai_usage WHERE month = ?1")?
        .query_row([month_key(now)], |r| Ok((r.get(0)?, r.get(1)?)))
        .or_else(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => Ok((0, 0.0)),
            e => Err(e),
        })?;
    settings.ai.classified_this_month = classified;
    settings.ai.cost_this_month_usd = cost;
    settings.ai.api_key_valid = settings_valid;
    settings.ai.eu_available = eu_available;
    Ok(settings.with_runtime(&SettingsRuntime::default()))
}

fn set_flag(conn: &Connection, key: &str, value: Option<bool>) -> Result<()> {
    conn.execute(
        "INSERT INTO settings (key, value) VALUES (?1, ?2)
         ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        params![key, serde_json::to_string(&value)?],
    )?;
    Ok(())
}

fn flatten(patch: &SettingsPatch) -> Result<Vec<(String, Value)>> {
    let value = serde_json::to_value(patch)?;
    let mut out = Vec::new();
    if let Value::Object(sections) = value {
        for (section, fields) in sections {
            if let Value::Object(fields) = fields {
                let fields: Map<String, Value> = fields;
                for (field, v) in fields {
                    out.push((format!("{section}.{field}"), v));
                }
            }
        }
    }
    Ok(out)
}

impl Store {
    /// Stored settings over the defaults, with this month's AI usage and `mcp.enabled` derived.
    /// Runtime fields are empty and `ai.enabled` is false here; the app finishes them with
    /// [`Settings::with_runtime`].
    pub fn settings_get(&self) -> Result<Settings> {
        let now = self.now();
        self.read(|c| load(c, now))
    }

    pub fn settings_update(&self, patch: &SettingsPatch) -> Result<Settings> {
        if let Some(model) = patch.ai.as_ref().and_then(|a| a.model.as_deref())
            && model.trim().is_empty()
        {
            return Err(Error::invalid("Bitte ein Modell angeben."));
        }
        if let Some(seconds) = patch.general.as_ref().and_then(|g| g.undo_send_seconds)
            && !UNDO_SEND_CHOICES.contains(&seconds)
        {
            return Err(Error::invalid(
                "Senden lässt sich 0, 5, 10, 20 oder 30 Sekunden lang zurücknehmen.",
            ));
        }
        let now = self.now();
        self.write(|tx| {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO settings (key, value) VALUES (?1, ?2)
                 ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            )?;
            for (key, value) in flatten(patch)? {
                let value = match value {
                    Value::String(s) => Value::String(s.trim().to_owned()),
                    v => v,
                };
                stmt.execute(params![key, value.to_string()])?;
            }
            load(tx, now)
        })
    }

    /// Stores the result of the last OpenRouter key check; `None` when the key changed or was
    /// removed and has not been checked yet, which also forgets what was known about the EU
    /// region.
    pub fn settings_set_api_key_valid(&self, valid: Option<bool>) -> Result<Settings> {
        let now = self.now();
        self.write(|tx| {
            set_flag(tx, API_KEY_VALID, valid)?;
            if valid.is_none() {
                set_flag(tx, EU_AVAILABLE, None)?;
            }
            load(tx, now)
        })
    }

    /// Stores whether the key may use OpenRouter's EU region; `None` when not checked.
    pub fn settings_set_eu_available(&self, available: Option<bool>) -> Result<Settings> {
        let now = self.now();
        self.write(|tx| {
            set_flag(tx, EU_AVAILABLE, available)?;
            load(tx, now)
        })
    }

    /// Adds to this month's AI usage counters (UTC months).
    pub fn ai_usage_add(&self, classified: i64, cost_usd: f64) -> Result<()> {
        let month = month_key(self.now());
        self.write(|tx| {
            tx.execute(
                "INSERT INTO ai_usage (month, classified, cost_usd) VALUES (?1, ?2, ?3)
                 ON CONFLICT (month) DO UPDATE SET classified = classified + excluded.classified,
                   cost_usd = cost_usd + excluded.cost_usd",
                params![month, classified, cost_usd],
            )?;
            Ok(())
        })
    }

    /// Number of automatic classification attempts reserved today (UTC).
    pub fn ai_attempts_today(&self) -> Result<u32> {
        let day = self.now().div_euclid(UTC_DAY_MS);
        self.read(|conn| {
            let attempts: Option<i64> = conn
                .query_row(
                    "SELECT attempts FROM ai_daily_attempts WHERE day = ?1",
                    [day],
                    |row| row.get(0),
                )
                .optional()?;
            Ok(attempts.unwrap_or_default().clamp(0, i64::from(u32::MAX)) as u32)
        })
    }

    /// Atomically reserves daily automatic classification attempts before any request starts.
    /// The returned count may be smaller than requested when concurrent workers use the cap.
    pub fn ai_attempts_reserve(&self, requested: u32, cap: u32) -> Result<u32> {
        if requested == 0 || cap == 0 {
            return Ok(0);
        }
        let day = self.now().div_euclid(UTC_DAY_MS);
        self.write(|tx| {
            let used: Option<i64> = tx
                .query_row(
                    "SELECT attempts FROM ai_daily_attempts WHERE day = ?1",
                    [day],
                    |row| row.get(0),
                )
                .optional()?;
            let available = i64::from(cap) - used.unwrap_or_default();
            let reserved = i64::from(requested).min(available.max(0)) as u32;
            if reserved > 0 {
                tx.execute(
                    "INSERT INTO ai_daily_attempts (day, attempts) VALUES (?1, ?2)
                     ON CONFLICT (day) DO UPDATE SET attempts = attempts + excluded.attempts",
                    params![day, reserved],
                )?;
            }
            Ok(reserved)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::*;
    use std::sync::{Arc, Barrier};

    #[test]
    fn defaults_patch_and_usage() {
        let store = Store::open_in_memory().unwrap();
        assert_eq!(store.settings_get().unwrap(), default_settings());
        let defaults = store.settings_get().unwrap();
        assert!(!defaults.mcp.enabled, "MCP is off by default");
        assert!(!defaults.ai.enabled);
        // `enabled` is no longer patchable; an old client sending it is ignored.
        let patch: SettingsPatch = serde_json::from_value(serde_json::json!({
            "ai": {"enabled": true, "model": " openai/x "},
            "mcp": {"enabled": false, "allowOrganize": true},
            "general": {"markReadOnOpen": false}
        }))
        .unwrap();
        let s = store.settings_update(&patch).unwrap();
        assert!(!s.ai.enabled, "derived: no key yet");
        assert!(s.mcp.enabled, "derived from allowOrganize");
        assert_eq!(s.ai.model, "openai/x");
        assert!(s.mcp.allow_organize);
        assert!(!s.general.mark_read_on_open);
        assert!(s.privacy.block_trackers, "untouched");
        assert!(!s.ai.has_api_key);

        store.set_clock(Some(1_733_875_200_000));
        store.ai_usage_add(3, 0.002).unwrap();
        store.ai_usage_add(2, 0.001).unwrap();
        let s = store.settings_get().unwrap();
        assert_eq!(s.ai.classified_this_month, 5);
        assert!((s.ai.cost_this_month_usd - 0.003).abs() < 1e-9);
        store.set_clock(Some(1_733_875_200_000 + 40 * 86_400_000));
        assert_eq!(
            store.settings_get().unwrap().ai.classified_this_month,
            0,
            "new month"
        );

        let bad = SettingsPatch {
            ai: Some(AiSettingsPatch {
                model: Some("  ".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(store.settings_update(&bad).is_err());
    }

    #[test]
    fn daily_ai_attempts_persist_across_reopen_and_reset_at_utc_midnight() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stoke.db");
        let day = 1_733_875_200_000i64;
        {
            let store = Store::open(&path).unwrap();
            store.set_clock(Some(day));
            assert_eq!(store.ai_attempts_today().unwrap(), 0);
            assert_eq!(store.ai_attempts_reserve(2, 3).unwrap(), 2);
            assert_eq!(store.ai_attempts_reserve(2, 3).unwrap(), 1);
            assert_eq!(store.ai_attempts_today().unwrap(), 3);
        }
        let reopened = Store::open(&path).unwrap();
        reopened.set_clock(Some(day));
        assert_eq!(reopened.ai_attempts_today().unwrap(), 3);
        assert_eq!(reopened.ai_attempts_reserve(1, 3).unwrap(), 0);
        reopened.set_clock(Some(day + UTC_DAY_MS));
        assert_eq!(reopened.ai_attempts_today().unwrap(), 0);
        assert_eq!(reopened.ai_attempts_reserve(2, 3).unwrap(), 2);
    }

    #[test]
    fn concurrent_daily_ai_reservations_never_exceed_the_cap() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stoke.db");
        let first = Arc::new(Store::open(&path).unwrap());
        let second = Arc::new(Store::open(&path).unwrap());
        first.set_clock(Some(1_733_875_200_000));
        second.set_clock(Some(1_733_875_200_000));
        let workers = 32;
        let barrier = Arc::new(Barrier::new(workers));
        let reserved: u32 = std::thread::scope(|scope| {
            let joins: Vec<_> = (0..workers)
                .map(|index| {
                    let store = Arc::clone(if index % 2 == 0 { &first } else { &second });
                    let barrier = Arc::clone(&barrier);
                    scope.spawn(move || {
                        barrier.wait();
                        store.ai_attempts_reserve(1, 11).unwrap()
                    })
                })
                .collect();
            joins.into_iter().map(|join| join.join().unwrap()).sum()
        });
        assert_eq!(reserved, 11);
        assert_eq!(first.ai_attempts_today().unwrap(), 11);
        assert_eq!(second.ai_attempts_today().unwrap(), 11);
    }

    #[test]
    fn runtime_fields_and_key_check() {
        let store = Store::open_in_memory().unwrap();
        assert_eq!(store.settings_get().unwrap().ai.api_key_valid, None);
        let s = store.settings_set_api_key_valid(Some(false)).unwrap();
        assert_eq!(s.ai.api_key_valid, Some(false));
        assert_eq!(store.settings_get().unwrap().ai.api_key_valid, Some(false));
        store.settings_set_api_key_valid(None).unwrap();
        assert_eq!(store.settings_get().unwrap().ai.api_key_valid, None);

        let rt = SettingsRuntime {
            has_api_key: true,
            api_key_hint: Some("a1b2".into()),
            mcp_connected: true,
            mcp_command: Some("/Applications/Stoke.app/Contents/MacOS/stoke mcp".into()),
        };
        let s = store.settings_get().unwrap().with_runtime(&rt);
        assert!(s.ai.enabled, "key stored and default features on");
        assert_eq!(s.ai.api_key_hint.as_deref(), Some("a1b2"));
        assert!(s.mcp.connected);
        assert!(s.mcp.command.ends_with("stoke mcp"));

        let off: SettingsPatch = serde_json::from_value(serde_json::json!({"ai": {
            "detectImportance": false, "categorize": false, "summaries": false, "writingHelp": false
        }}))
        .unwrap();
        let s = store.settings_update(&off).unwrap().with_runtime(&rt);
        assert!(!s.ai.enabled, "no feature on");
    }

    #[test]
    fn eu_region_gates_ai() {
        let store = Store::open_in_memory().unwrap();
        let rt = SettingsRuntime {
            has_api_key: true,
            ..Default::default()
        };
        let s = store.settings_get().unwrap();
        assert!(s.ai.eu_only, "EU-only is the default");
        assert_eq!(s.ai.eu_available, None);
        assert!(s.with_runtime(&rt).ai.enabled, "not checked yet: allowed");

        store.settings_set_api_key_valid(Some(true)).unwrap();
        let s = store.settings_set_eu_available(Some(false)).unwrap();
        assert_eq!(s.ai.eu_available, Some(false));
        assert!(!s.with_runtime(&rt).ai.enabled, "EU-only without EU access");

        let patch: SettingsPatch =
            serde_json::from_value(serde_json::json!({"ai": {"euOnly": false}})).unwrap();
        let s = store.settings_update(&patch).unwrap();
        assert!(!s.ai.eu_only);
        assert_eq!(
            s.ai.eu_available,
            Some(false),
            "a patch cannot change the check result"
        );
        assert!(s.with_runtime(&rt).ai.enabled);

        let s = store.settings_set_api_key_valid(None).unwrap();
        assert_eq!(s.ai.eu_available, None, "a new key forgets the old check");
    }

    #[test]
    fn undo_send_window_takes_only_the_offered_values() {
        let store = Store::open_in_memory().unwrap();
        assert_eq!(store.settings_get().unwrap().general.undo_send_seconds, 5);
        let patch = |n: u32| SettingsPatch {
            general: Some(GeneralSettingsPatch {
                undo_send_seconds: Some(n),
                ..Default::default()
            }),
            ..Default::default()
        };
        for n in UNDO_SEND_CHOICES {
            assert_eq!(
                store
                    .settings_update(&patch(*n))
                    .unwrap()
                    .general
                    .undo_send_seconds,
                *n
            );
        }
        assert!(store.settings_update(&patch(7)).is_err());
        assert_eq!(store.settings_get().unwrap().general.undo_send_seconds, 30);
    }
}
