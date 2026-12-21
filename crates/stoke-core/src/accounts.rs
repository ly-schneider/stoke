//! Accounts, folder lists and per-folder sync state.

use std::collections::{HashMap, HashSet};

use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};

use crate::error::{Error, OrNotFound, Result};
use crate::ops::{OpPayload, OpStatus};
use crate::store::Store;
use crate::threading;
use crate::types::{
    Account, AccountInput, AccountState, Folder, FolderRole, Id, McpAccess, ServerConfig, UnixMs,
};

/// One folder as the sync engine sees it on the server. Role detection (SPECIAL-USE, names)
/// is the caller's job; the store keeps what it is given.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderInput {
    /// Full IMAP path, the folder's identity within the account.
    pub path: String,
    /// Display name (usually the last path segment, decoded).
    pub name: String,
    pub parent_path: Option<String>,
    pub delimiter: Option<String>,
    pub role: FolderRole,
    pub sort_order: i64,
}

/// What the sync engine remembers about a folder between syncs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderSyncState {
    pub uidvalidity: Option<u32>,
    pub uidnext: Option<u32>,
    pub highestmodseq: Option<i64>,
    pub synced_at: Option<UnixMs>,
}

pub const MAX_SIGNATURE_CHARS: usize = 2000;

const ACCOUNT_COLS: &str = "a.id, a.name, a.email, a.display_name, a.imap_host, a.imap_port, \
     a.imap_security, a.imap_username, a.smtp_host, a.smtp_port, a.smtp_security, \
     a.smtp_username, a.sort_order, a.mcp_access, a.state, a.last_sync_at, \
     coalesce((SELECT f.unread_count FROM folders f WHERE f.account_id = a.id AND f.role = 'inbox'), 0), \
     a.signature";

fn account_from_row(row: &Row<'_>) -> rusqlite::Result<(Account, String)> {
    let state_json: String = row.get(14)?;
    Ok((
        Account {
            id: row.get(0)?,
            name: row.get(1)?,
            email: row.get(2)?,
            display_name: row.get(3)?,
            imap: ServerConfig {
                host: row.get(4)?,
                port: row.get(5)?,
                security: row.get(6)?,
                username: row.get(7)?,
            },
            smtp: ServerConfig {
                host: row.get(8)?,
                port: row.get(9)?,
                security: row.get(10)?,
                username: row.get(11)?,
            },
            sort_order: row.get(12)?,
            mcp_access: row.get(13)?,
            state: AccountState::Ok,
            last_sync_at: row.get(15)?,
            unread_count: row.get(16)?,
            signature: row.get(17)?,
        },
        state_json,
    ))
}

fn finish_account((mut account, state_json): (Account, String)) -> Account {
    account.state = serde_json::from_str(&state_json).unwrap_or_default();
    account
}

pub(crate) fn account_get(conn: &Connection, id: Id) -> Result<Account> {
    let sql = format!("SELECT {ACCOUNT_COLS} FROM accounts a WHERE a.id = ?1");
    conn.prepare_cached(&sql)?
        .query_row([id], account_from_row)
        .or_not_found("Konto", id)
        .map(finish_account)
}

pub(crate) fn account_signature(conn: &Connection, id: Id) -> Result<String> {
    conn.prepare_cached("SELECT signature FROM accounts WHERE id = ?1")?
        .query_row([id], |r| r.get(0))
        .or_not_found("Konto", id)
}

pub(crate) fn account_email(conn: &Connection, id: Id) -> Result<String> {
    conn.prepare_cached("SELECT email FROM accounts WHERE id = ?1")?
        .query_row([id], |r| r.get(0))
        .or_not_found("Konto", id)
}

const FOLDER_COLS: &str =
    "id, account_id, parent_id, name, path, role, unread_count, total_count, sort_order";

fn folder_from_row(row: &Row<'_>) -> rusqlite::Result<Folder> {
    Ok(Folder {
        id: row.get(0)?,
        account_id: row.get(1)?,
        parent_id: row.get(2)?,
        name: row.get(3)?,
        path: row.get(4)?,
        role: row.get(5)?,
        unread_count: row.get(6)?,
        total_count: row.get(7)?,
        sort_order: row.get(8)?,
    })
}

pub(crate) fn folder_get(conn: &Connection, id: Id) -> Result<Folder> {
    let sql = format!("SELECT {FOLDER_COLS} FROM folders WHERE id = ?1");
    conn.prepare_cached(&sql)?
        .query_row([id], folder_from_row)
        .or_not_found("Ordner", id)
}

pub(crate) fn folder_by_role(
    conn: &Connection,
    account_id: Id,
    role: FolderRole,
) -> Result<Option<Folder>> {
    let sql = format!("SELECT {FOLDER_COLS} FROM folders WHERE account_id = ?1 AND role = ?2");
    Ok(conn
        .prepare_cached(&sql)?
        .query_row(params![account_id, role], folder_from_row)
        .optional()?)
}

pub(crate) fn require_folder(
    conn: &Connection,
    account_id: Id,
    role: FolderRole,
) -> Result<Folder> {
    folder_by_role(conn, account_id, role)?.ok_or(Error::MissingFolder { account_id, role })
}

impl Store {
    pub fn accounts_list(&self) -> Result<Vec<Account>> {
        self.read(|c| {
            let sql = format!("SELECT {ACCOUNT_COLS} FROM accounts a ORDER BY a.sort_order, a.id");
            let mut stmt = c.prepare_cached(&sql)?;
            let rows = stmt.query_map([], account_from_row)?;
            Ok(rows
                .map(|r| r.map(finish_account))
                .collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn account_get(&self, id: Id) -> Result<Account> {
        self.read(|c| account_get(c, id))
    }

    /// The account with the lowest sort order, used when a draft names no account.
    pub fn default_account_id(&self) -> Result<Option<Id>> {
        self.read(|c| {
            Ok(c.query_row(
                "SELECT id FROM accounts ORDER BY sort_order, id LIMIT 1",
                [],
                |r| r.get(0),
            )
            .optional()?)
        })
    }

    /// Adds an account at the end of the sort order. The password goes to the Keychain, not here.
    pub fn account_add(&self, input: &AccountInput) -> Result<Account> {
        let now = self.now();
        self.write(|tx| {
            let order: i64 = tx.query_row(
                "SELECT coalesce(max(sort_order), -1) + 1 FROM accounts",
                [],
                |r| r.get(0),
            )?;
            tx.execute(
                "INSERT INTO accounts (name, email, display_name, imap_host, imap_port, imap_security,
                   imap_username, smtp_host, smtp_port, smtp_security, smtp_username, sort_order,
                   mcp_access, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
                params![
                    input.name,
                    input.email.trim(),
                    input.display_name,
                    input.imap.host,
                    input.imap.port,
                    input.imap.security,
                    input.imap.username,
                    input.smtp.host,
                    input.smtp.port,
                    input.smtp.security,
                    input.smtp.username,
                    order,
                    McpAccess::default(),
                    now
                ],
            )?;
            account_get(tx, tx.last_insert_rowid())
        })
    }

    pub fn account_update(&self, id: Id, input: &AccountInput) -> Result<Account> {
        self.write(|tx| {
            let n = tx.execute(
                "UPDATE accounts SET name = ?2, email = ?3, display_name = ?4, imap_host = ?5,
                   imap_port = ?6, imap_security = ?7, imap_username = ?8, smtp_host = ?9,
                   smtp_port = ?10, smtp_security = ?11, smtp_username = ?12
                 WHERE id = ?1",
                params![
                    id,
                    input.name,
                    input.email.trim(),
                    input.display_name,
                    input.imap.host,
                    input.imap.port,
                    input.imap.security,
                    input.imap.username,
                    input.smtp.host,
                    input.smtp.port,
                    input.smtp.security,
                    input.smtp.username
                ],
            )?;
            if n == 0 {
                return Err(Error::not_found("Konto", id));
            }
            account_get(tx, id)
        })
    }

    /// Removes the account and everything that belongs to it (folders, mail, drafts, ops).
    pub fn account_remove(&self, id: Id) -> Result<()> {
        self.write(|tx| {
            if tx.execute("DELETE FROM accounts WHERE id = ?1", [id])? == 0 {
                return Err(Error::not_found("Konto", id));
            }
            Ok(())
        })
    }

    pub fn account_set_mcp_access(&self, id: Id, access: McpAccess) -> Result<()> {
        self.write(|tx| {
            if tx.execute(
                "UPDATE accounts SET mcp_access = ?2 WHERE id = ?1",
                params![id, access],
            )? == 0
            {
                return Err(Error::not_found("Konto", id));
            }
            Ok(())
        })
    }

    /// Stores the signature as plain text, trimmed. An empty one turns it off.
    pub fn account_set_signature(&self, id: Id, signature: &str) -> Result<()> {
        let signature = signature.replace("\r\n", "\n");
        let signature = signature.trim();
        if signature.chars().count() > MAX_SIGNATURE_CHARS {
            return Err(Error::invalid(format!(
                "Die Signatur darf höchstens {MAX_SIGNATURE_CHARS} Zeichen lang sein."
            )));
        }
        self.write(|tx| {
            if tx.execute(
                "UPDATE accounts SET signature = ?2 WHERE id = ?1",
                params![id, signature],
            )? == 0
            {
                return Err(Error::not_found("Konto", id));
            }
            Ok(())
        })
    }

    pub fn account_set_state(&self, id: Id, state: &AccountState) -> Result<()> {
        let json = serde_json::to_string(state)?;
        self.write(|tx| {
            tx.execute(
                "UPDATE accounts SET state = ?2 WHERE id = ?1",
                params![id, json],
            )?;
            Ok(())
        })
    }

    pub fn account_set_last_sync(&self, id: Id, at: UnixMs) -> Result<()> {
        self.write(|tx| {
            tx.execute(
                "UPDATE accounts SET last_sync_at = ?2 WHERE id = ?1",
                params![id, at],
            )?;
            Ok(())
        })
    }

    /// Sets the sort order to the position of each id in `ids`.
    pub fn accounts_reorder(&self, ids: &[Id]) -> Result<()> {
        self.write(|tx| {
            let mut stmt =
                tx.prepare_cached("UPDATE accounts SET sort_order = ?2 WHERE id = ?1")?;
            for (pos, id) in ids.iter().enumerate() {
                stmt.execute(params![id, pos as i64])?;
            }
            Ok(())
        })
    }

    // ---------- Folders ----------

    /// All folders of all accounts, ordered by account and folder sort order.
    pub fn folders_list(&self) -> Result<Vec<Folder>> {
        self.read(|c| {
            let sql = format!(
                "SELECT f.{} FROM folders f JOIN accounts a ON a.id = f.account_id
                 ORDER BY a.sort_order, a.id, f.sort_order, f.path",
                FOLDER_COLS.replace(", ", ", f.")
            );
            let mut stmt = c.prepare_cached(&sql)?;
            let rows = stmt.query_map([], folder_from_row)?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn folders_for_account(&self, account_id: Id) -> Result<Vec<Folder>> {
        self.read(|c| {
            let sql = format!(
                "SELECT {FOLDER_COLS} FROM folders WHERE account_id = ?1 ORDER BY sort_order, path"
            );
            let mut stmt = c.prepare_cached(&sql)?;
            let rows = stmt.query_map([account_id], folder_from_row)?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn folder_get(&self, id: Id) -> Result<Folder> {
        self.read(|c| folder_get(c, id))
    }

    pub fn folder_by_role(&self, account_id: Id, role: FolderRole) -> Result<Option<Folder>> {
        self.read(|c| folder_by_role(c, account_id, role))
    }

    pub fn folder_by_path(&self, account_id: Id, path: &str) -> Result<Option<Folder>> {
        self.read(|c| {
            let sql =
                format!("SELECT {FOLDER_COLS} FROM folders WHERE account_id = ?1 AND path = ?2");
            Ok(c.prepare_cached(&sql)?
                .query_row(params![account_id, path], folder_from_row)
                .optional()?)
        })
    }

    /// Replaces the account's folder list with `folders` (the full server list). Folders that
    /// are no longer listed are deleted with their messages. If two folders claim the same
    /// non-custom role, the first keeps it and the others become `custom`.
    pub fn folders_sync(&self, account_id: Id, folders: &[FolderInput]) -> Result<Vec<Folder>> {
        self.write(|tx| {
            account_get(tx, account_id)?;
            let mut seen_roles = HashSet::new();
            let mut wanted: Vec<(&FolderInput, FolderRole)> = Vec::with_capacity(folders.len());
            for f in folders {
                let role = if f.role != FolderRole::Custom && !seen_roles.insert(f.role) {
                    FolderRole::Custom
                } else {
                    f.role
                };
                wanted.push((f, role));
            }
            let keep: HashSet<&str> = wanted.iter().map(|(f, _)| f.path.as_str()).collect();

            let existing: Vec<(Id, String, FolderRole)> = {
                let mut stmt =
                    tx.prepare_cached("SELECT id, path, role FROM folders WHERE account_id = ?1")?;
                let rows =
                    stmt.query_map([account_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
                rows.collect::<rusqlite::Result<_>>()?
            };
            let mut affected_threads = Vec::new();
            for (id, path, _) in &existing {
                if !keep.contains(path.as_str()) {
                    affected_threads.extend(threading::threads_in_folder(tx, *id)?);
                    tx.execute("DELETE FROM folders WHERE id = ?1", [id])?;
                }
            }
            let old_roles: HashMap<&str, (Id, FolderRole)> = existing
                .iter()
                .map(|(id, path, role)| (path.as_str(), (*id, *role)))
                .collect();
            // Clear roles first so the unique (account, role) index never sees two holders.
            tx.execute(
                "UPDATE folders SET role = 'custom' WHERE account_id = ?1",
                [account_id],
            )?;
            let mut ids: HashMap<String, Id> = HashMap::new();
            for (f, role) in &wanted {
                let id: Id = tx.query_row(
                    "INSERT INTO folders (account_id, name, path, delimiter, role, sort_order)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                     ON CONFLICT (account_id, path) DO UPDATE SET
                       name = excluded.name, delimiter = excluded.delimiter,
                       role = excluded.role, sort_order = excluded.sort_order
                     RETURNING id",
                    params![account_id, f.name, f.path, f.delimiter, role, f.sort_order],
                    |r| r.get(0),
                )?;
                ids.insert(f.path.clone(), id);
            }
            for (f, role) in &wanted {
                let Some(&id) = ids.get(&f.path) else {
                    continue;
                };
                let parent = f.parent_path.as_ref().and_then(|p| ids.get(p)).copied();
                tx.execute(
                    "UPDATE folders SET parent_id = ?2 WHERE id = ?1",
                    params![id, parent],
                )?;
                // Roles feed the thread aggregates and the membership rows.
                if old_roles
                    .get(f.path.as_str())
                    .is_some_and(|(_, old)| old != role)
                {
                    affected_threads.extend(threading::threads_in_folder(tx, id)?);
                }
            }
            threading::recompute_threads(tx, &affected_threads)?;

            let sql = format!(
                "SELECT {FOLDER_COLS} FROM folders WHERE account_id = ?1 ORDER BY sort_order, path"
            );
            let mut stmt = tx.prepare_cached(&sql)?;
            let rows = stmt.query_map([account_id], folder_from_row)?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn folder_sync_state(&self, folder_id: Id) -> Result<FolderSyncState> {
        self.read(|c| {
            c.prepare_cached(
                "SELECT uidvalidity, uidnext, highestmodseq, synced_at FROM folders WHERE id = ?1",
            )?
            .query_row([folder_id], |r| {
                Ok(FolderSyncState {
                    uidvalidity: r.get(0)?,
                    uidnext: r.get(1)?,
                    highestmodseq: r.get(2)?,
                    synced_at: r.get(3)?,
                })
            })
            .or_not_found("Ordner", folder_id)
        })
    }

    pub fn folder_set_sync_state(&self, folder_id: Id, state: &FolderSyncState) -> Result<()> {
        self.write(|tx| {
            let n = tx.execute(
                "UPDATE folders SET uidvalidity = ?2, uidnext = ?3, highestmodseq = ?4, synced_at = ?5
                 WHERE id = ?1",
                params![
                    folder_id,
                    state.uidvalidity,
                    state.uidnext,
                    state.highestmodseq,
                    state.synced_at
                ],
            )?;
            if n == 0 {
                return Err(Error::not_found("Ordner", folder_id));
            }
            Ok(())
        })
    }

    /// Drops every message whose server copy is in this folder and clears the sync state.
    /// Call it when UIDVALIDITY changed. Local drafts survive; their server link is cleared.
    pub fn folder_reset(&self, folder_id: Id) -> Result<()> {
        self.write(|tx| {
            folder_get(tx, folder_id)?;
            let ids: Vec<Id> = {
                let mut stmt =
                    tx.prepare_cached("SELECT id FROM messages WHERE remote_folder_id = ?1")?;
                let rows = stmt.query_map([folder_id], |r| r.get(0))?;
                rows.collect::<rusqlite::Result<_>>()?
            };
            crate::ingest::delete_messages(tx, &ids)?;
            tx.execute(
                "UPDATE folders SET uidvalidity = NULL, uidnext = NULL, highestmodseq = NULL,
                   synced_at = NULL WHERE id = ?1",
                [folder_id],
            )?;
            Ok(())
        })
    }

    /// Keeps local message rows while detaching their old UIDs for a persistent rebuild.
    pub fn folder_uid_recovery_begin(&self, folder_id: Id) -> Result<()> {
        const STALE_UID_ERROR: &str =
            "UIDs wurden neu vergeben; der alte Löschauftrag wurde verworfen.";
        self.write(|tx| {
            let folder = folder_get(tx, folder_id)?;
            let prior_sync: Option<i64> = tx
                .prepare_cached("SELECT synced_at FROM folders WHERE id = ?1")?
                .query_row([folder_id], |r| r.get(0))?;
            tx.execute(
                "INSERT OR IGNORE INTO folder_uid_recovery (folder_id, synced_at) VALUES (?1, ?2)",
                params![folder_id, prior_sync],
            )?;
            tx.execute(
                "INSERT OR IGNORE INTO folder_uid_recovery_messages (folder_id, message_id)
                 SELECT ?1, id FROM messages WHERE remote_folder_id = ?1 AND uid IS NOT NULL",
                [folder_id],
            )?;
            tx.execute(
                "UPDATE messages SET uid = NULL, modseq = NULL WHERE remote_folder_id = ?1",
                [folder_id],
            )?;
            tx.execute(
                "UPDATE folders SET uidvalidity = NULL, uidnext = NULL, highestmodseq = NULL,
                   synced_at = NULL WHERE id = ?1",
                [folder_id],
            )?;

            let queued: Vec<(Id, String)> = {
                let mut stmt = tx.prepare_cached(
                    "SELECT id, payload FROM ops WHERE account_id = ?1
                     AND status IN ('pending', 'running') AND kind IN ('delete', 'deleteDraft')",
                )?;
                let rows = stmt.query_map([folder.account_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
                rows.collect::<rusqlite::Result<_>>()?
            };
            for (op_id, raw) in queued {
                let payload: OpPayload = serde_json::from_str(&raw)?;
                let uses_folder = match payload {
                    OpPayload::Delete { folder_id: id, .. }
                    | OpPayload::DeleteDraft { folder_id: id, .. } => id == folder_id,
                    _ => false,
                };
                if uses_folder {
                    tx.execute(
                        "UPDATE ops SET status = ?2, error = ?3, updated_at = ?4 WHERE id = ?1",
                        params![op_id, OpStatus::Failed, STALE_UID_ERROR, self.now()],
                    )?;
                }
            }
            Ok(())
        })
    }

    pub fn folder_uid_recovery_started_at(&self, folder_id: Id) -> Result<Option<Option<UnixMs>>> {
        self.read(|conn| {
            Ok(conn
                .prepare_cached("SELECT synced_at FROM folder_uid_recovery WHERE folder_id = ?1")?
                .query_row([folder_id], |r| r.get(0))
                .optional()?)
        })
    }

    /// Removes only rows detached by this recovery once the replacement UID set is complete.
    pub fn folder_uid_recovery_finish(&self, folder_id: Id) -> Result<Vec<Id>> {
        self.write(|tx| {
            folder_get(tx, folder_id)?;
            let ids: Vec<Id> = {
                let mut stmt = tx.prepare_cached(
                    "SELECT r.message_id FROM folder_uid_recovery_messages r
                     JOIN messages m ON m.id = r.message_id
                     WHERE r.folder_id = ?1 AND m.uid IS NULL",
                )?;
                let rows = stmt.query_map([folder_id], |r| r.get(0))?;
                rows.collect::<rusqlite::Result<_>>()?
            };
            let threads = crate::ingest::delete_messages(tx, &ids)?;
            tx.execute(
                "DELETE FROM folder_uid_recovery WHERE folder_id = ?1",
                [folder_id],
            )?;
            Ok(threads)
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::testutil::*;
    use crate::types::*;

    #[test]
    fn signature_is_stored_trimmed_and_capped() {
        let store = store();
        let a = store
            .account_add(&account_input("work@example.org"))
            .unwrap();
        assert_eq!(a.signature, "");
        store
            .account_set_signature(a.id, "\r\nFreundliche Grüsse\r\nNora Beispiel\n\n")
            .unwrap();
        assert_eq!(
            store.account_get(a.id).unwrap().signature,
            "Freundliche Grüsse\nNora Beispiel"
        );
        let long = "x".repeat(super::MAX_SIGNATURE_CHARS + 1);
        assert!(store.account_set_signature(a.id, &long).is_err());
        assert!(store.account_set_signature(9999, "x").is_err());
        store.account_set_signature(a.id, "  ").unwrap();
        assert_eq!(store.account_get(a.id).unwrap().signature, "");
    }

    #[test]
    fn account_crud() {
        let store = store();
        let a = store
            .account_add(&account_input("work@example.org"))
            .unwrap();
        let b = store
            .account_add(&account_input("home@example.net"))
            .unwrap();
        assert_eq!(a.sort_order, 0);
        assert_eq!(b.sort_order, 1);
        assert_eq!(a.mcp_access, McpAccess::Read);
        assert_eq!(a.state, AccountState::Ok);
        store
            .account_set_state(
                a.id,
                &AccountState::Error {
                    message: "x".into(),
                },
            )
            .unwrap();
        store
            .account_set_mcp_access(a.id, McpAccess::Triage)
            .unwrap();
        let a2 = store.account_get(a.id).unwrap();
        assert_eq!(
            a2.state,
            AccountState::Error {
                message: "x".into()
            }
        );
        assert_eq!(a2.mcp_access, McpAccess::Triage);
        store.accounts_reorder(&[b.id, a.id]).unwrap();
        let list = store.accounts_list().unwrap();
        assert_eq!(list[0].id, b.id);
        assert_eq!(store.default_account_id().unwrap(), Some(b.id));
        store.account_remove(b.id).unwrap();
        assert_eq!(store.accounts_list().unwrap().len(), 1);
        assert!(matches!(
            store.account_get(b.id),
            Err(crate::Error::NotFound { .. })
        ));
    }

    #[test]
    fn folder_sync_replaces_list_and_dedupes_roles() {
        let store = store();
        let a = store
            .account_add(&account_input("work@example.org"))
            .unwrap();
        let folders = store
            .folders_sync(
                a.id,
                &[
                    folder_input("INBOX", FolderRole::Inbox),
                    folder_input("Archive", FolderRole::Archive),
                    folder_input("All Mail", FolderRole::Archive),
                    folder_input("Projects", FolderRole::Custom),
                    folder_input("Projects/Alpha", FolderRole::Custom),
                ],
            )
            .unwrap();
        assert_eq!(folders.len(), 5);
        let all_mail = folders.iter().find(|f| f.path == "All Mail").unwrap();
        assert_eq!(all_mail.role, FolderRole::Custom);
        let alpha = folders.iter().find(|f| f.path == "Projects/Alpha").unwrap();
        let projects = folders.iter().find(|f| f.path == "Projects").unwrap();
        assert_eq!(alpha.parent_id, Some(projects.id));

        let inbox = folders.iter().find(|f| f.path == "INBOX").unwrap().id;
        let again = store
            .folders_sync(
                a.id,
                &[
                    folder_input("INBOX", FolderRole::Inbox),
                    folder_input("Archive", FolderRole::Archive),
                ],
            )
            .unwrap();
        assert_eq!(again.len(), 2);
        assert_eq!(again.iter().find(|f| f.path == "INBOX").unwrap().id, inbox);
        assert!(
            store
                .folder_by_role(a.id, FolderRole::Archive)
                .unwrap()
                .is_some()
        );
        assert!(
            store
                .folder_by_role(a.id, FolderRole::Trash)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn sync_state_roundtrip() {
        let (store, acc) = store_with_account();
        let state = crate::FolderSyncState {
            uidvalidity: Some(42),
            uidnext: Some(100),
            highestmodseq: Some(9000),
            synced_at: Some(1),
        };
        store.folder_set_sync_state(acc.inbox, &state).unwrap();
        assert_eq!(store.folder_sync_state(acc.inbox).unwrap(), state);
    }

    #[test]
    fn removing_folders_and_accounts_with_mail() {
        let (store, acc) = store_with_account();
        let r = store
            .messages_upsert(acc.custom, &[msg(1, "Projekt", "a@example.org", 1_000)])
            .unwrap();
        store
            .messages_upsert(acc.inbox, &[msg(1, "Hallo", "b@example.org", 2_000)])
            .unwrap();
        let tid = r.inserted[0].thread_id;
        // The server no longer lists "Projekte".
        store
            .folders_sync(
                acc.id,
                &[
                    folder_input("INBOX", FolderRole::Inbox),
                    folder_input("Archive", FolderRole::Archive),
                ],
            )
            .unwrap();
        assert!(store.thread_summary(tid).is_err());
        assert_eq!(store.folder_get(acc.inbox).unwrap().total_count, 1);

        // A role change rebuilds membership rows.
        store
            .folders_sync(
                acc.id,
                &[
                    folder_input("INBOX", FolderRole::Inbox),
                    folder_input("Archive", FolderRole::Trash),
                ],
            )
            .unwrap();
        store.account_remove(acc.id).unwrap();
        assert!(store.accounts_list().unwrap().is_empty());
        assert!(store.folders_list().unwrap().is_empty());
        let left: i64 = store
            .read(|c| {
                Ok(c.query_row(
                    "SELECT (SELECT count(*) FROM messages) + (SELECT count(*) FROM threads)
                       + (SELECT count(*) FROM thread_folders) + (SELECT count(*) FROM thread_refs)",
                    [],
                    |r| r.get(0),
                )?)
            })
            .unwrap();
        assert_eq!(left, 0);
    }

    #[test]
    fn batch_reports_current_thread_after_merge() {
        let (store, acc) = store_with_account();
        // a and b start separate threads; c references both and merges them.
        let a = msg(1, "Re: X", "a@example.org", 1)
            .with_id("a@x")
            .reply_to_ids("p@x", &[]);
        let b = msg(2, "Re: Y", "b@example.org", 2)
            .with_id("b@x")
            .reply_to_ids("q@x", &[]);
        let c = msg(3, "Re: X", "c@example.org", 3)
            .with_id("c@x")
            .reply_to_ids("a@x", &["p@x", "q@x", "a@x"]);
        let r = store.messages_upsert(acc.inbox, &[a, b, c]).unwrap();
        let t: Vec<Id> = r.inserted.iter().map(|m| m.thread_id).collect();
        assert!(t.iter().all(|&x| x == t[0]));
        assert_eq!(r.thread_ids, vec![t[0]]);
    }
}
