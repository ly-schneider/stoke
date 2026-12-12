use crate::engine::EngineError;
use crate::secrets::SecretError;

/// Errors of the command layer. `Display` is a short German message for the user; commands
/// return it as their error string.
#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("{0}")]
    Store(#[from] stoke_core::Error),

    #[error("{0}")]
    Engine(#[from] EngineError),

    #[error("{0}")]
    Secret(#[from] SecretError),

    #[error("{0}")]
    Invalid(String),

    /// The OS message is English and may contain paths, so it stays in the log.
    #[error("Dateizugriff fehlgeschlagen.")]
    Io(#[from] std::io::Error),

    #[error("{0} ist noch nicht verfügbar.")]
    NotYet(&'static str),
}

impl AppError {
    pub fn invalid(msg: impl Into<String>) -> Self {
        AppError::Invalid(msg.into())
    }
}

pub type AppResult<T> = Result<T, AppError>;

/// Shown when a background task died instead of returning.
pub const INTERNAL: &str = "Interner Fehler. Bitte versuche es nochmals.";
