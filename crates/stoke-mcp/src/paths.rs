use std::path::{Path, PathBuf};

use crate::error::SetupError;

/// Overrides the database location (tests, or a second Stoke profile).
pub const DB_ENV: &str = "STOKE_DB";

const APP_SUPPORT: &str = "Library/Application Support/app.stokemail.desktop";
const DB_FILE: &str = "stoke.db";
pub const HEARTBEAT_FILE: &str = "mcp.heartbeat";

pub fn database_path() -> Result<PathBuf, SetupError> {
    if let Some(p) = std::env::var_os(DB_ENV).filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(p));
    }
    let home = std::env::home_dir().ok_or(SetupError::NoHome)?;
    Ok(home.join(APP_SUPPORT).join(DB_FILE))
}

/// Next to the database, so the app finds it for whichever database it opened.
pub fn heartbeat_path(db: &Path) -> PathBuf {
    db.with_file_name(HEARTBEAT_FILE)
}
