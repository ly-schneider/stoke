//! Secrets by name: account passwords and the OpenRouter key. In the app they live in the
//! macOS Keychain ([`Keychain`]); tests use [`MemorySecrets`].
//!
//! The calls are blocking (the Keychain may even show a prompt), so async callers wrap them
//! in `spawn_blocking`.

use std::collections::HashMap;
use std::fmt;
use std::sync::Mutex;

use stoke_core::Id;

use crate::error::{Error, Result};

/// Keychain service name of every Stoke secret.
pub const KEYCHAIN_SERVICE: &str = "app.stokemail.desktop";

/// Name of the OpenRouter API key.
pub const OPENROUTER_KEY: &str = "openrouter-api-key";

/// Name of an account's password (used for both IMAP and SMTP). Delete it when the account
/// is removed: SQLite may hand the same id to a later account.
pub fn account_password_name(account_id: Id) -> String {
    format!("account-{account_id}")
}

/// A secret value. `Debug` hides it and there is no `Display`, so it cannot end up in a log
/// line or an error message by accident.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Secret(value.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(***)")
    }
}

pub trait SecretStore: Send + Sync + 'static {
    fn get(&self, name: &str) -> Result<Option<Secret>>;
    fn set(&self, name: &str, value: &str) -> Result<()>;
    /// Removes the secret; succeeds when it did not exist.
    fn delete(&self, name: &str) -> Result<()>;
}

/// The macOS Keychain (generic passwords under [`KEYCHAIN_SERVICE`]).
#[derive(Debug, Clone)]
pub struct Keychain {
    service: String,
}

impl Default for Keychain {
    fn default() -> Self {
        Keychain {
            service: KEYCHAIN_SERVICE.to_owned(),
        }
    }
}

impl Keychain {
    pub fn with_service(service: impl Into<String>) -> Self {
        Keychain {
            service: service.into(),
        }
    }

    fn entry(&self, name: &str) -> Result<keyring::Entry> {
        keyring::Entry::new(&self.service, name).map_err(keychain_error)
    }
}

/// Never formats the keyring error itself: `BadEncoding` carries the secret's bytes.
fn keychain_error(e: keyring::Error) -> Error {
    let msg = match e {
        keyring::Error::NoStorageAccess(_) => "Kein Zugriff auf den Schlüsselbund.",
        keyring::Error::PlatformFailure(_) => "Der Schlüsselbund meldet einen Fehler.",
        keyring::Error::BadEncoding(_) => "Der gespeicherte Eintrag ist ungültig.",
        keyring::Error::TooLong(..) | keyring::Error::Invalid(..) => {
            "Der Eintrag kann nicht gespeichert werden."
        }
        keyring::Error::Ambiguous(_) => "Der Eintrag ist mehrfach vorhanden.",
        _ => "Unbekannter Fehler.",
    };
    Error::Keychain(msg.to_owned())
}

impl SecretStore for Keychain {
    fn get(&self, name: &str) -> Result<Option<Secret>> {
        match self.entry(name)?.get_password() {
            Ok(v) => Ok(Some(Secret(v))),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(keychain_error(e)),
        }
    }

    fn set(&self, name: &str, value: &str) -> Result<()> {
        self.entry(name)?
            .set_password(value)
            .map_err(keychain_error)
    }

    fn delete(&self, name: &str) -> Result<()> {
        match self.entry(name)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(keychain_error(e)),
        }
    }
}

/// In-memory secrets for tests and previews.
#[derive(Debug, Default)]
pub struct MemorySecrets {
    map: Mutex<HashMap<String, String>>,
}

impl MemorySecrets {
    fn map(&self) -> std::sync::MutexGuard<'_, HashMap<String, String>> {
        self.map
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl SecretStore for MemorySecrets {
    fn get(&self, name: &str) -> Result<Option<Secret>> {
        Ok(self.map().get(name).cloned().map(Secret))
    }

    fn set(&self, name: &str, value: &str) -> Result<()> {
        self.map().insert(name.to_owned(), value.to_owned());
        Ok(())
    }

    fn delete(&self, name: &str) -> Result<()> {
        self.map().remove(name);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_debug_is_redacted() {
        let s = Secret::new("hunter2");
        assert_eq!(format!("{s:?}"), "Secret(***)");
        assert_eq!(s.expose(), "hunter2");
    }

    #[test]
    fn memory_roundtrip() {
        let m = MemorySecrets::default();
        let name = account_password_name(3);
        assert_eq!(name, "account-3");
        assert!(m.get(&name).unwrap().is_none());
        m.set(&name, "geheim").unwrap();
        assert_eq!(m.get(&name).unwrap().unwrap().expose(), "geheim");
        m.delete(&name).unwrap();
        m.delete(&name).unwrap();
        assert!(m.get(&name).unwrap().is_none());
    }

    /// Writes to the real login Keychain; run by hand with `--ignored`.
    #[test]
    #[ignore]
    fn keychain_roundtrip() {
        let k = Keychain::with_service("app.stokemail.desktop.test");
        k.set("roundtrip", "Grüezi 123").unwrap();
        assert_eq!(k.get("roundtrip").unwrap().unwrap().expose(), "Grüezi 123");
        k.delete("roundtrip").unwrap();
        assert!(k.get("roundtrip").unwrap().is_none());
    }
}
