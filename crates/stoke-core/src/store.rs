use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, Transaction, TransactionBehavior};

use crate::activity;
use crate::error::{Error, Result};
use crate::schema;
use crate::util::now_ms;

const BUSY_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_IDLE_READERS: usize = 8;

/// The Stoke database. Cheap to share: wrap it in an `Arc` and call it from any thread.
///
/// All writes go through one connection under a mutex, each in a `BEGIN IMMEDIATE`
/// transaction. Reads use a pool of separate connections, so in WAL mode they see the last
/// committed state and are never blocked by a long write. Another process (the `stoke` CLI)
/// may write to the same file; SQLite's busy timeout serialises the writers.
///
/// The API is synchronous. Async callers wrap calls in `spawn_blocking`.
pub struct Store {
    writer: Mutex<Connection>,
    readers: Option<ReaderPool>,
    clock: AtomicI64,
}

struct ReaderPool {
    path: PathBuf,
    idle: Mutex<Vec<Connection>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    // A panic inside a closure drops its transaction, which rolls back, so the connection
    // behind a poisoned mutex is still consistent.
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Store {
    /// Opens (or creates) the database file and runs pending migrations.
    pub fn open(path: impl AsRef<Path>) -> Result<Store> {
        let path = path.as_ref().to_path_buf();
        let mut writer = Connection::open(&path)?;
        configure_writer(&writer)?;
        writer.pragma_update_and_check(None, "journal_mode", "WAL", |r| r.get::<_, String>(0))?;
        writer.pragma_update(None, "synchronous", "NORMAL")?;
        schema::migrate(&mut writer)?;
        Ok(Store {
            writer: Mutex::new(writer),
            readers: Some(ReaderPool {
                path,
                idle: Mutex::new(Vec::new()),
            }),
            clock: AtomicI64::new(0),
        })
    }

    /// Opens an existing database without creating or migrating it, for the `stoke` CLI.
    /// Fails with [`Error::DatabaseMissing`] when there is no file, [`Error::SchemaTooOld`]
    /// when the app has not migrated it to this binary's schema yet, and
    /// [`Error::SchemaTooNew`] when it belongs to a newer app.
    pub fn open_existing(path: impl AsRef<Path>) -> Result<Store> {
        let path = path.as_ref().to_path_buf();
        let missing = || Error::DatabaseMissing { path: path.clone() };
        if !path.is_file() {
            return Err(missing());
        }
        let writer = Connection::open_with_flags(
            &path,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX
                | OpenFlags::SQLITE_OPEN_URI,
        )
        .map_err(|e| match e.sqlite_error_code() {
            Some(rusqlite::ErrorCode::CannotOpen) => missing(),
            _ => e.into(),
        })?;
        configure_writer(&writer)?;
        writer.pragma_update(None, "synchronous", "NORMAL")?;
        let found: i64 = writer.pragma_query_value(None, "user_version", |r| r.get(0))?;
        match found.cmp(&schema::SCHEMA_VERSION) {
            std::cmp::Ordering::Less => {
                return Err(Error::SchemaTooOld {
                    found,
                    expected: schema::SCHEMA_VERSION,
                });
            }
            std::cmp::Ordering::Greater => {
                return Err(Error::SchemaTooNew {
                    found,
                    supported: schema::SCHEMA_VERSION,
                });
            }
            std::cmp::Ordering::Equal => {}
        }
        Ok(Store {
            writer: Mutex::new(writer),
            readers: Some(ReaderPool {
                path,
                idle: Mutex::new(Vec::new()),
            }),
            clock: AtomicI64::new(0),
        })
    }

    /// A private in-memory database for tests. Reads share the writer connection.
    pub fn open_in_memory() -> Result<Store> {
        let mut writer = Connection::open_in_memory()?;
        configure_writer(&writer)?;
        schema::migrate(&mut writer)?;
        Ok(Store {
            writer: Mutex::new(writer),
            readers: None,
            clock: AtomicI64::new(0),
        })
    }

    /// Number of applied migrations.
    pub fn schema_version(&self) -> Result<i64> {
        self.read(|c| Ok(c.pragma_query_value(None, "user_version", |r| r.get(0))?))
    }

    /// `PRAGMA data_version` of the writer connection. It changes when another connection
    /// (in practice: the other process) commits, and not for writes made through this store.
    /// Poll it to notice changes made by the `stoke` CLI.
    pub fn data_version(&self) -> Result<i64> {
        let conn = lock(&self.writer);
        Ok(conn.pragma_query_value(None, "data_version", |r| r.get(0))?)
    }

    /// Pins "now" for snooze and retry logic; `None` returns to the system clock. For tests.
    #[doc(hidden)]
    pub fn set_clock(&self, now: Option<i64>) {
        self.clock.store(now.unwrap_or(0), Ordering::Relaxed);
    }

    pub(crate) fn now(&self) -> i64 {
        match self.clock.load(Ordering::Relaxed) {
            0 => now_ms(),
            fixed => fixed,
        }
    }

    /// Runs `f` in a read transaction (a consistent snapshot).
    pub(crate) fn read<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let Some(pool) = &self.readers else {
            let conn = lock(&self.writer);
            return f(&conn);
        };
        let conn = match lock(&pool.idle).pop() {
            Some(c) => c,
            None => open_reader(&pool.path)?,
        };
        let result = (|| {
            let tx = Transaction::new_unchecked(&conn, TransactionBehavior::Deferred)?;
            let value = f(&tx)?;
            tx.commit()?;
            Ok(value)
        })();
        if conn.is_autocommit() {
            let mut idle = lock(&pool.idle);
            if idle.len() < MAX_IDLE_READERS {
                idle.push(conn);
            }
        }
        result
    }

    /// Runs `f` in an immediate write transaction and commits if it returns `Ok`.
    pub(crate) fn write<T>(&self, f: impl FnOnce(&Transaction<'_>) -> Result<T>) -> Result<T> {
        let mut conn = lock(&self.writer);
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        activity::capture_tx_begin();
        let result = f(&tx).and_then(|value| {
            tx.commit()?;
            Ok(value)
        });
        // Entries only reach `capture_activity` once their transaction is committed.
        activity::capture_tx_end(result.is_ok());
        result
    }
}

fn configure_writer(conn: &Connection) -> Result<()> {
    conn.busy_timeout(BUSY_TIMEOUT)?;
    conn.pragma_update(None, "foreign_keys", true)?;
    conn.pragma_update(None, "temp_store", "MEMORY")?;
    conn.pragma_update(None, "cache_size", -16_000)?;
    Ok(())
}

fn open_reader(path: &Path) -> Result<Connection> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_URI,
    )?;
    conn.busy_timeout(BUSY_TIMEOUT)?;
    conn.pragma_update(None, "query_only", true)?;
    conn.pragma_update(None, "temp_store", "MEMORY")?;
    conn.pragma_update(None, "cache_size", -16_000)?;
    Ok(conn)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn assert_send_sync<T: Send + Sync>() {}

    #[test]
    fn store_is_send_and_sync() {
        assert_send_sync::<Store>();
    }

    #[test]
    fn migrates_empty_file_and_reopens() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stoke.db");
        let store = Store::open(&path).unwrap();
        assert_eq!(store.schema_version().unwrap(), schema::SCHEMA_VERSION);
        let mode: String = lock(&store.writer)
            .pragma_query_value(None, "journal_mode", |r| r.get(0))
            .unwrap();
        assert_eq!(mode, "wal");
        let fk: i64 = lock(&store.writer)
            .pragma_query_value(None, "foreign_keys", |r| r.get(0))
            .unwrap();
        assert_eq!(fk, 1);
        drop(store);
        let store = Store::open(&path).unwrap();
        assert_eq!(store.schema_version().unwrap(), schema::SCHEMA_VERSION);
    }

    #[test]
    fn refuses_newer_schema() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stoke.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.pragma_update(None, "user_version", 999).unwrap();
        }
        assert!(matches!(
            Store::open(&path),
            Err(crate::Error::SchemaTooNew { found: 999, .. })
        ));
    }

    #[test]
    fn readers_are_not_blocked_by_a_write_and_data_version_sees_other_process() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stoke.db");
        let store = Arc::new(Store::open(&path).unwrap());
        store
            .write(|tx| {
                tx.execute("INSERT INTO settings(key, value) VALUES ('a', '1')", [])?;
                Ok(())
            })
            .unwrap();

        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let writer_store = Arc::clone(&store);
        let handle = std::thread::spawn(move || {
            writer_store
                .write(|tx| {
                    tx.execute("UPDATE settings SET value = '2' WHERE key = 'a'", [])?;
                    started_tx.send(()).unwrap();
                    release_rx.recv().unwrap();
                    Ok(())
                })
                .unwrap();
        });
        started_rx.recv().unwrap();
        let during: String = store
            .read(
                |c| Ok(c.query_row("SELECT value FROM settings WHERE key='a'", [], |r| r.get(0))?),
            )
            .unwrap();
        assert_eq!(during, "1");
        release_tx.send(()).unwrap();
        handle.join().unwrap();
        let after: String = store
            .read(
                |c| Ok(c.query_row("SELECT value FROM settings WHERE key='a'", [], |r| r.get(0))?),
            )
            .unwrap();
        assert_eq!(after, "2");

        let before = store.data_version().unwrap();
        store
            .write(|tx| {
                tx.execute("UPDATE settings SET value = '3'", [])?;
                Ok(())
            })
            .unwrap();
        assert_eq!(
            store.data_version().unwrap(),
            before,
            "own writes do not count"
        );
        let other = Store::open(&path).unwrap();
        other
            .write(|tx| {
                tx.execute("UPDATE settings SET value = '4'", [])?;
                Ok(())
            })
            .unwrap();
        assert_ne!(store.data_version().unwrap(), before);
    }

    #[test]
    fn open_existing_never_creates_or_migrates() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stoke.db");
        assert!(matches!(
            Store::open_existing(&path),
            Err(crate::Error::DatabaseMissing { .. })
        ));
        assert!(!path.exists(), "nothing was created");

        drop(Store::open(&path).unwrap());
        let store = Store::open_existing(&path).unwrap();
        assert_eq!(store.schema_version().unwrap(), schema::SCHEMA_VERSION);
        store.settings_get().unwrap();
        drop(store);

        let set_version = |v: i64| {
            let conn = Connection::open(&path).unwrap();
            conn.pragma_update(None, "user_version", v).unwrap();
        };
        let version = || -> i64 {
            Connection::open(&path)
                .unwrap()
                .pragma_query_value(None, "user_version", |r| r.get(0))
                .unwrap()
        };
        set_version(schema::SCHEMA_VERSION - 1);
        match Store::open_existing(&path) {
            Err(crate::Error::SchemaTooOld { found, expected }) => {
                assert_eq!(
                    (found, expected),
                    (schema::SCHEMA_VERSION - 1, schema::SCHEMA_VERSION)
                );
            }
            other => panic!("{:?}", other.map(|_| ())),
        }
        assert_eq!(version(), schema::SCHEMA_VERSION - 1, "not migrated");

        set_version(schema::SCHEMA_VERSION + 1);
        assert!(matches!(
            Store::open_existing(&path),
            Err(crate::Error::SchemaTooNew { .. })
        ));
        assert_eq!(version(), schema::SCHEMA_VERSION + 1);
        let msg = Store::open_existing(&path)
            .err()
            .map(|e| e.to_string())
            .unwrap();
        assert!(msg.contains("neueren Stoke-Version"), "{msg}");
    }
}
