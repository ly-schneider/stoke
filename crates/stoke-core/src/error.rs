use crate::types::{FolderRole, Id};

/// Errors from the store. `Display` is German and short enough to show to the user; the Tauri
/// layer can pass `to_string()` straight through.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Datenbankfehler: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error("Gespeicherte Daten sind ungültig: {0}")]
    Json(#[from] serde_json::Error),

    #[error("{what} nicht gefunden.")]
    NotFound { what: &'static str, id: Id },

    #[error("Für dieses Konto ist kein Ordner «{}» festgelegt.", role.label_de())]
    MissingFolder { account_id: Id, role: FolderRole },

    #[error("{0}")]
    Invalid(String),

    #[error(
        "Die Datenbank stammt von einer neueren Stoke-Version (Schema {found}, unterstützt bis {supported})."
    )]
    SchemaTooNew { found: i64, supported: i64 },

    /// `Store::open_existing` found no database file.
    #[error("Keine Stoke-Datenbank unter {}. Stoke wurde hier noch nicht eingerichtet.", path.display())]
    DatabaseMissing { path: std::path::PathBuf },

    /// `Store::open_existing` found a database an older Stoke has not migrated yet.
    #[error(
        "Die Datenbank stammt von einer älteren Stoke-Version (Schema {found}, erwartet {expected}). Bitte zuerst die Stoke-App starten."
    )]
    SchemaTooOld { found: i64, expected: i64 },
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

impl Error {
    pub(crate) fn not_found(what: &'static str, id: Id) -> Self {
        Error::NotFound { what, id }
    }

    pub(crate) fn invalid(msg: impl Into<String>) -> Self {
        Error::Invalid(msg.into())
    }
}

/// Maps `QueryReturnedNoRows` to [`Error::NotFound`].
pub(crate) trait OrNotFound<T> {
    fn or_not_found(self, what: &'static str, id: Id) -> Result<T>;
}

impl<T> OrNotFound<T> for rusqlite::Result<T> {
    fn or_not_found(self, what: &'static str, id: Id) -> Result<T> {
        match self {
            Ok(v) => Ok(v),
            Err(rusqlite::Error::QueryReturnedNoRows) => Err(Error::not_found(what, id)),
            Err(e) => Err(e.into()),
        }
    }
}
