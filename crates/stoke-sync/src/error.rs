use std::io;

/// Which server an error came from, for the wording of authentication failures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Server {
    Imap,
    Smtp,
}

/// Errors of the sync engine. `Display` is short German text fit for the UI. No variant ever
/// carries a password: server responses are kept, the commands we sent are not.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{}", auth_message(*.0))]
    Auth(Server),

    #[error("Für dieses Konto ist kein Passwort gespeichert.")]
    NoPassword,

    #[error("Der Server «{host}» wurde nicht gefunden.")]
    Dns { host: String },

    #[error("Keine Verbindung zu {host}:{port}. Server und Port prüfen.")]
    Connect { host: String, port: u16 },

    #[error(
        "Die sichere Verbindung zu «{host}» ist fehlgeschlagen. Port und Verschlüsselung prüfen."
    )]
    Tls { host: String },

    #[error("Der Server antwortet nicht.")]
    Timeout,

    #[error("Die Verbindung zum Server wurde unterbrochen.")]
    ConnectionLost,

    #[error("Der Server hat abgelehnt: {0}")]
    Rejected(String),

    #[error("Der Server ist vorübergehend nicht verfügbar: {0}")]
    Unavailable(String),

    #[error("Unerwartete Antwort vom Server: {0}")]
    Protocol(String),

    #[error("Schlüsselbund: {0}")]
    Keychain(String),

    #[error("{0}")]
    Store(#[from] stoke_core::Error),

    #[error("{0}")]
    Invalid(String),

    #[error("Die Nachricht ist nicht mehr auf dem Server.")]
    MessageGone,

    /// The connection broke after the message was handed over, before the server answered:
    /// it may have been accepted. Never retried, so no one gets it twice.
    #[error(
        "Die Verbindung brach beim Senden ab. Ob die Nachricht angekommen ist, ist unklar. Frag beim Empfänger nach, bevor du sie nochmals sendest."
    )]
    SendUnclear,

    #[error("Die Synchronisation für dieses Konto läuft nicht.")]
    NotRunning,

    #[error("Interner Fehler: {0}")]
    Internal(String),
}

fn auth_message(server: Server) -> &'static str {
    match server {
        Server::Imap => {
            "Anmeldung am Posteingangsserver (IMAP) fehlgeschlagen. Benutzername und Passwort prüfen."
        }
        Server::Smtp => {
            "Anmeldung am Postausgangsserver (SMTP) fehlgeschlagen. Benutzername und Passwort prüfen."
        }
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

impl Error {
    /// The account needs a (new) password before anything else can work.
    pub fn is_auth(&self) -> bool {
        matches!(self, Error::Auth(_) | Error::NoPassword)
    }

    /// The connection is gone or unusable; drop the session and reconnect later.
    pub fn is_connection(&self) -> bool {
        matches!(
            self,
            Error::Dns { .. }
                | Error::Connect { .. }
                | Error::Tls { .. }
                | Error::Timeout
                | Error::ConnectionLost
        )
    }

    /// Retrying an op that failed with this error cannot succeed.
    pub fn is_permanent(&self) -> bool {
        match self {
            Error::Rejected(_)
            | Error::Protocol(_)
            | Error::Invalid(_)
            | Error::MessageGone
            | Error::SendUnclear
            | Error::Auth(Server::Smtp) => true,
            Error::Store(e) => !matches!(e, stoke_core::Error::Sqlite(_)),
            _ => false,
        }
    }

    pub(crate) fn internal(e: impl std::fmt::Display) -> Self {
        Error::Internal(e.to_string())
    }

    pub(crate) fn from_io(e: &io::Error) -> Self {
        match e.kind() {
            io::ErrorKind::TimedOut => Error::Timeout,
            _ => Error::ConnectionLost,
        }
    }

    pub(crate) fn from_imap(e: async_imap::error::Error) -> Self {
        use async_imap::error::Error as E;
        match e {
            E::Io(io) => Error::from_io(&io),
            E::ConnectionLost => Error::ConnectionLost,
            E::Bad(s) => Error::Protocol(server_text(&s)),
            E::No(s) => {
                let text = server_text(&s);
                if is_permanent_no(&s) {
                    Error::Rejected(text)
                } else {
                    Error::Unavailable(text)
                }
            }
            E::Parse(p) => Error::Protocol(p.to_string()),
            E::Validate(_) => Error::Invalid("Ungültiges Zeichen im Befehl.".into()),
            E::Append => Error::Rejected("Die Nachricht konnte nicht abgelegt werden.".into()),
            other => Error::Protocol(other.to_string()),
        }
    }
}

/// A NO that retrying cannot fix: a response code that says so (RFC 5530; async-imap writes
/// `TryCreate` for `[TRYCREATE]`), or, without a code, a missing mailbox. Any other NO is
/// retried: Apache James, for one, answers a database lock timeout with a plain NO.
fn is_permanent_no(raw: &str) -> bool {
    let upper = raw.to_ascii_uppercase();
    let code = [
        "TRYCREATE",
        "NONEXISTENT",
        "OVERQUOTA",
        "NOPERM",
        "CANNOT",
        "ALREADYEXISTS",
        "LIMIT",
        "AUTHORIZATIONFAILED",
        "PRIVACYREQUIRED",
        "CONTACTADMIN",
        "EXPIRED",
    ]
    .iter()
    .any(|c| upper.contains(c));
    let missing = [
        "NO SUCH MAILBOX",
        "NO SUCH FOLDER",
        "DOES NOT EXIST",
        "DOESN'T EXIST",
    ]
    .iter()
    .any(|t| upper.contains(t));
    code || missing
}

/// async-imap formats NO/BAD as `code: Some(..), info: Some("text")`; keep the server's text.
pub(crate) fn server_text(raw: &str) -> String {
    if let Some(start) = raw.find("info: Some(\"") {
        let rest = &raw[start + 12..];
        if let Some(end) = rest.rfind("\")") {
            return rest[..end].replace("\\\"", "\"");
        }
    }
    raw.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classification() {
        assert!(Error::Auth(Server::Imap).is_auth());
        assert!(Error::NoPassword.is_auth());
        assert!(Error::Timeout.is_connection());
        assert!(!Error::Timeout.is_permanent());
        assert!(Error::Rejected("x".into()).is_permanent());
        assert!(!Error::Unavailable("x".into()).is_permanent());
        assert!(Error::Store(stoke_core::Error::Invalid("x".into())).is_permanent());
    }

    #[test]
    fn imap_no_keeps_server_text() {
        let e = Error::from_imap(async_imap::error::Error::No(
            "code: Some(TryCreate), info: Some(\"Mailbox doesn't exist: Foo\")".into(),
        ));
        assert_eq!(
            e.to_string(),
            "Der Server hat abgelehnt: Mailbox doesn't exist: Foo"
        );
        let e = Error::from_imap(async_imap::error::Error::No(
            "code: None, info: Some(\"[UNAVAILABLE] try later\")".into(),
        ));
        assert!(matches!(e, Error::Unavailable(_)));
        // Apache James on a database lock timeout: no code, worth a retry.
        let e = Error::from_imap(async_imap::error::Error::No(
            "code: None, info: Some(\"STORE failed. Save failed.\")".into(),
        ));
        assert!(!e.is_permanent());
        // GreenMail and James on SELECT of a missing folder: no code, but final.
        let e = Error::from_imap(async_imap::error::Error::No(
            "code: None, info: Some(\"SELECT failed. No such mailbox.\")".into(),
        ));
        assert!(e.is_permanent());
    }

    #[test]
    fn messages_are_german_without_eszett() {
        for e in [
            Error::Auth(Server::Imap),
            Error::Auth(Server::Smtp),
            Error::Dns {
                host: "imap.example.org".into(),
            },
            Error::Tls {
                host: "imap.example.org".into(),
            },
            Error::MessageGone,
        ] {
            let s = e.to_string();
            assert!(!s.contains('ß'), "{s}");
            assert!(!s.is_empty());
        }
    }
}
