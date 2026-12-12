//! Secrets in the macOS Keychain (invariant 3: never in SQLite, logs or error messages).

use std::collections::HashMap;
use std::sync::Mutex;

/// Keychain service name. The names below match `stoke-sync`'s, so the engine finds what the
/// app stored and the other way round.
pub const KEYCHAIN_SERVICE: &str = "app.stokemail.desktop";
pub const OPENROUTER_KEY: &str = "openrouter-api-key";

/// Keychain account of an IMAP/SMTP password.
pub fn account_password_key(account_id: i64) -> String {
    format!("account-{account_id}")
}

#[derive(Debug, thiserror::Error)]
#[error("Der Schlüsselbund ist nicht erreichbar.")]
pub struct SecretError;

pub trait SecretStore: Send + Sync {
    fn get(&self, key: &str) -> Result<Option<String>, SecretError>;
    fn set(&self, key: &str, value: &str) -> Result<(), SecretError>;
    /// Deleting a missing entry is not an error.
    fn delete(&self, key: &str) -> Result<(), SecretError>;
}

pub struct Keychain;

impl Keychain {
    fn entry(key: &str) -> Result<keyring::Entry, SecretError> {
        keyring::Entry::new(KEYCHAIN_SERVICE, key).map_err(|e| {
            tracing::warn!(error = %e, "keychain entry");
            SecretError
        })
    }
}

impl SecretStore for Keychain {
    fn get(&self, key: &str) -> Result<Option<String>, SecretError> {
        match Self::entry(key)?.get_password() {
            Ok(v) => Ok(Some(v)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => {
                tracing::warn!(error = %e, "keychain read");
                Err(SecretError)
            }
        }
    }

    fn set(&self, key: &str, value: &str) -> Result<(), SecretError> {
        Self::entry(key)?.set_password(value).map_err(|e| {
            tracing::warn!(error = %e, "keychain write");
            SecretError
        })
    }

    fn delete(&self, key: &str) -> Result<(), SecretError> {
        match Self::entry(key)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => {
                tracing::warn!(error = %e, "keychain delete");
                Err(SecretError)
            }
        }
    }
}

/// For tests and demo mode, so neither touches the real Keychain.
#[derive(Default)]
pub struct MemorySecrets(Mutex<HashMap<String, String>>);

impl SecretStore for MemorySecrets {
    fn get(&self, key: &str) -> Result<Option<String>, SecretError> {
        Ok(self.lock().get(key).cloned())
    }

    fn set(&self, key: &str, value: &str) -> Result<(), SecretError> {
        self.lock().insert(key.to_owned(), value.to_owned());
        Ok(())
    }

    fn delete(&self, key: &str) -> Result<(), SecretError> {
        self.lock().remove(key);
        Ok(())
    }
}

impl MemorySecrets {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, String>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}
