use std::time::Duration;

/// Messages are short German sentences for the UI. They never contain the key, mail text or
/// anything the server sent back (error bodies from providers can echo the prompt).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AiError {
    #[error("Der OpenRouter-Schlüssel ist ungültig.")]
    InvalidKey,
    #[error("Das OpenRouter-Guthaben ist aufgebraucht.")]
    NoCredit,
    #[error("OpenRouter hat die Anfrage abgelehnt.")]
    Forbidden,
    #[error("Die EU-Region ist mit diesem Schlüssel nicht verfügbar.")]
    EuRegionUnavailable,
    #[error("Das Modell ist mit Nullspeicherung nicht verfügbar.")]
    ModelUnavailable,
    #[error("OpenRouter hat die Anfrage nicht angenommen.")]
    BadRequest,
    #[error("OpenRouter hat die Anfrage nicht rechtzeitig beantwortet.")]
    Timeout,
    #[error("Zu viele Anfragen an OpenRouter. Bitte später erneut versuchen.")]
    RateLimited { retry_after: Option<Duration> },
    #[error("OpenRouter ist gerade nicht erreichbar (Fehler {status}).")]
    Server { status: u16 },
    #[error("OpenRouter ist nicht erreichbar.")]
    Network,
    #[error("Die Antwort des Modells war nicht verwertbar.")]
    InvalidResponse,
    #[error("Unerwartete Antwort von OpenRouter (Status {status}).")]
    Unexpected { status: u16 },
    #[error("Es gibt keinen Text zum Verarbeiten.")]
    EmptyInput,
    #[error("Der Text ist zu lang für diese Funktion.")]
    InputTooLong,
    #[error("Für die Übersetzung fehlt die Zielsprache.")]
    InvalidLanguage,
}

pub type Result<T> = std::result::Result<T, AiError>;
