//! Settings, stored as JSON values under dotted keys (`ai.enabled`). Runtime fields
//! (`ai.hasApiKey`, `mcp.connected`, `mcp.command`) are not stored; the app fills them in.

use rusqlite::{Connection, params};
use serde_json::{Map, Value};

use crate::error::{Error, Result};
use crate::store::Store;
use crate::types::{
    AiSettings, GeneralSettings, McpSettings, PrivacySettings, Settings, SettingsPatch,
};
use crate::util::month_key;

/// OpenRouter model id used until the user picks another. WP-07 should confirm it.
pub const DEFAULT_AI_MODEL: &str = "anthropic/claude-haiku-5.5";
pub const DEFAULT_MCP_COMMAND: &str = "stoke mcp";

pub fn default_settings() -> Settings {
    Settings {
        ai: AiSettings {
            enabled: false,
            has_api_key: false,
            model: DEFAULT_AI_MODEL.into(),
            detect_importance: true,
            categorize: true,
            summaries: false,
            writing_help: true,
            classified_this_month: 0,
            cost_this_month_usd: 0.0,
        },
        mcp: McpSettings {
            enabled: false,
            allow_read: true,
            allow_drafts: true,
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
        },
    }
}

const RUNTIME_KEYS: &[&str] = &[
    "ai.hasApiKey",
    "ai.classifiedThisMonth",
    "ai.costThisMonthUsd",
    "mcp.connected",
    "mcp.command",
];

fn load(conn: &Connection, now: i64) -> Result<Settings> {
    let mut root = serde_json::to_value(default_settings())?;
    let mut stmt = conn.prepare_cached("SELECT key, value FROM settings")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    for row in rows {
        let (key, raw) = row?;
        if RUNTIME_KEYS.contains(&key.as_str()) {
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
    Ok(settings)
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
    /// Stored settings over the defaults, with this month's AI usage. `hasApiKey` and
    /// `connected` are always false here and `command` is the default; the app overrides them.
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::*;

    #[test]
    fn defaults_patch_and_usage() {
        let store = Store::open_in_memory().unwrap();
        assert_eq!(store.settings_get().unwrap(), default_settings());
        let patch: SettingsPatch = serde_json::from_value(serde_json::json!({
            "ai": {"enabled": true, "model": " openai/x "},
            "mcp": {"allowOrganize": true},
            "general": {"markReadOnOpen": false}
        }))
        .unwrap();
        let s = store.settings_update(&patch).unwrap();
        assert!(s.ai.enabled);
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
}
