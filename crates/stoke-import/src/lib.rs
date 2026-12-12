//! Reads the local data of Spark Desktop so its IMAP accounts and address book can be brought
//! into Stoke. Read-only, synchronous, no network and no Keychain access. Passwords are never
//! read: the user types them once in the import screen.

mod contacts;
mod error;
mod read;

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use stoke_core::{AccountInput, ServerConfig, SparkAccount, SparkImportPreview, Store};

pub use contacts::{ContactImportReport, import_contacts};
pub use error::ImportError;

pub const SPARK_DIR_ENV: &str = "STOKE_SPARK_DIR";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SparkAccountData {
    /// Spark's own account key. Used as `SparkAccount::index` so a selection stays valid even if
    /// Spark's account list changes between preview and run.
    pub id: i64,
    pub name: String,
    pub email: String,
    pub display_name: String,
    pub imap: ServerConfig,
    pub smtp: ServerConfig,
    pub folder_count: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SparkContact {
    pub name: String,
    /// Lowercase and validated.
    pub email: String,
    pub blocked: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SparkData {
    pub accounts: Vec<SparkAccountData>,
    pub folder_count: i64,
    pub contacts: Vec<SparkContact>,
    /// German, human-readable: what could not be read or was skipped, and why.
    pub notes: Vec<String>,
}

/// `$STOKE_SPARK_DIR` if set, otherwise `~/Library/Application Support/Spark Desktop/core-data`.
pub fn locate() -> Option<PathBuf> {
    let dir = match std::env::var_os(SPARK_DIR_ENV) {
        Some(dir) => PathBuf::from(dir),
        None => PathBuf::from(std::env::var_os("HOME")?)
            .join("Library/Application Support/Spark Desktop/core-data"),
    };
    dir.is_dir().then_some(dir)
}

pub fn read(dir: &Path) -> Result<SparkData, ImportError> {
    read::read(dir)
}

pub fn not_found_preview() -> SparkImportPreview {
    SparkImportPreview {
        found: false,
        accounts: Vec::new(),
        folder_count: 0,
        contact_count: 0,
        blocked_count: 0,
        notes: Vec::new(),
    }
}

pub fn preview(data: &SparkData, store: &Store) -> Result<SparkImportPreview, ImportError> {
    let existing: HashSet<String> = store
        .accounts_list()?
        .iter()
        .map(|a| a.email.trim().to_lowercase())
        .collect();
    Ok(SparkImportPreview {
        found: true,
        accounts: data
            .accounts
            .iter()
            .map(|a| SparkAccount {
                index: index_of(a),
                name: a.name.clone(),
                email: a.email.clone(),
                display_name: a.display_name.clone(),
                imap: a.imap.clone(),
                smtp: a.smtp.clone(),
                already_added: existing.contains(&a.email.trim().to_lowercase()),
            })
            .collect(),
        folder_count: data.folder_count,
        contact_count: len_i64(data.contacts.len()),
        blocked_count: len_i64(data.contacts.iter().filter(|c| c.blocked).count()),
        notes: data.notes.clone(),
    })
}

/// `index` is `SparkAccount::index` from the preview.
pub fn account_input(data: &SparkData, index: u32) -> Option<AccountInput> {
    data.accounts
        .iter()
        .find(|a| index_of(a) == index)
        .map(|a| AccountInput {
            name: a.name.clone(),
            email: a.email.clone(),
            display_name: a.display_name.clone(),
            imap: a.imap.clone(),
            smtp: a.smtp.clone(),
        })
}

fn index_of(account: &SparkAccountData) -> u32 {
    u32::try_from(account.id).unwrap_or(0)
}

fn len_i64(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}
