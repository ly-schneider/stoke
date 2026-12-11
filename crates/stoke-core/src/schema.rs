//! Versioned migrations. `PRAGMA user_version` holds the number of applied migrations.
//! Append new migrations; never edit one that has shipped.

use rusqlite::{Connection, TransactionBehavior};

use crate::error::{Error, Result};

const MIGRATIONS: &[&str] = &[V1];

pub const SCHEMA_VERSION: i64 = MIGRATIONS.len() as i64;

pub(crate) fn migrate(conn: &mut Connection) -> Result<()> {
    let current: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if current > SCHEMA_VERSION {
        return Err(Error::SchemaTooNew {
            found: current,
            supported: SCHEMA_VERSION,
        });
    }
    for (index, sql) in MIGRATIONS.iter().enumerate().skip(current as usize) {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        // Another process may have migrated between our read and the write lock.
        let now: i64 = tx.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if now > index as i64 {
            tx.commit()?;
            continue;
        }
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", index as i64 + 1)?;
        tx.commit()?;
    }
    Ok(())
}

const V1: &str = r#"
CREATE TABLE accounts (
  id            INTEGER PRIMARY KEY,
  name          TEXT NOT NULL,
  email         TEXT NOT NULL,
  display_name  TEXT NOT NULL,
  imap_host     TEXT NOT NULL,
  imap_port     INTEGER NOT NULL,
  imap_security TEXT NOT NULL,
  imap_username TEXT NOT NULL,
  smtp_host     TEXT NOT NULL,
  smtp_port     INTEGER NOT NULL,
  smtp_security TEXT NOT NULL,
  smtp_username TEXT NOT NULL,
  sort_order    INTEGER NOT NULL DEFAULT 0,
  mcp_access    TEXT NOT NULL DEFAULT 'read',
  state         TEXT NOT NULL DEFAULT '{"kind":"ok"}',
  last_sync_at  INTEGER,
  created_at    INTEGER NOT NULL
);

CREATE TABLE folders (
  id            INTEGER PRIMARY KEY,
  account_id    INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  parent_id     INTEGER REFERENCES folders(id) ON DELETE SET NULL,
  name          TEXT NOT NULL,
  path          TEXT NOT NULL,
  delimiter     TEXT,
  role          TEXT NOT NULL DEFAULT 'custom',
  sort_order    INTEGER NOT NULL DEFAULT 0,
  unread_count  INTEGER NOT NULL DEFAULT 0,
  total_count   INTEGER NOT NULL DEFAULT 0,
  uidvalidity   INTEGER,
  uidnext       INTEGER,
  highestmodseq INTEGER,
  synced_at     INTEGER,
  UNIQUE (account_id, path)
);
-- At most one folder per role and account, so unified views never show a thread twice.
CREATE UNIQUE INDEX folders_role ON folders(account_id, role) WHERE role <> 'custom';

CREATE TABLE threads (
  id              INTEGER PRIMARY KEY,
  account_id      INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  subject         TEXT NOT NULL DEFAULT '',
  norm_subject    TEXT NOT NULL DEFAULT '',
  snippet         TEXT NOT NULL DEFAULT '',
  sender_name     TEXT,
  sender_email    TEXT NOT NULL DEFAULT '',
  participants    TEXT NOT NULL DEFAULT '[]',
  logo_domain     TEXT,
  last_date       INTEGER NOT NULL DEFAULT 0,
  message_count   INTEGER NOT NULL DEFAULT 0,
  unread_count    INTEGER NOT NULL DEFAULT 0,
  starred         INTEGER NOT NULL DEFAULT 0,
  important       INTEGER NOT NULL DEFAULT 0,
  has_attachments INTEGER NOT NULL DEFAULT 0,
  has_draft       INTEGER NOT NULL DEFAULT 0,
  category        TEXT NOT NULL DEFAULT 'other',
  snoozed_until   INTEGER,
  woke_at         INTEGER
);
CREATE INDEX threads_subject ON threads(account_id, norm_subject, last_date);
CREATE INDEX threads_starred ON threads(last_date, id) WHERE starred = 1;
CREATE INDEX threads_snoozed ON threads(snoozed_until) WHERE snoozed_until IS NOT NULL;

-- One row per server copy. folder_id is where the user sees the message (local truth);
-- remote_folder_id + uid is where it is on the server as far as we know. They differ while a
-- move op is pending. uid is NULL when the server location is not known yet.
CREATE TABLE messages (
  id                    INTEGER PRIMARY KEY,
  account_id            INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  folder_id             INTEGER NOT NULL REFERENCES folders(id) ON DELETE CASCADE,
  remote_folder_id      INTEGER NOT NULL REFERENCES folders(id) ON DELETE CASCADE,
  uid                   INTEGER,
  thread_id             INTEGER NOT NULL REFERENCES threads(id),
  message_id            TEXT,
  in_reply_to           TEXT,
  refs                  TEXT NOT NULL DEFAULT '',
  subject               TEXT NOT NULL DEFAULT '',
  from_name             TEXT,
  from_email            TEXT NOT NULL DEFAULT '',
  to_json               TEXT NOT NULL DEFAULT '[]',
  cc_json               TEXT NOT NULL DEFAULT '[]',
  bcc_json              TEXT NOT NULL DEFAULT '[]',
  reply_to_json         TEXT,
  date                  INTEGER NOT NULL,
  internal_date         INTEGER,
  size                  INTEGER,
  modseq                INTEGER,
  seen                  INTEGER NOT NULL DEFAULT 0,
  starred               INTEGER NOT NULL DEFAULT 0,
  answered              INTEGER NOT NULL DEFAULT 0,
  draft                 INTEGER NOT NULL DEFAULT 0,
  outgoing              INTEGER NOT NULL DEFAULT 0,
  snippet               TEXT NOT NULL DEFAULT '',
  has_attachments       INTEGER NOT NULL DEFAULT 0,
  list_unsubscribe      TEXT,
  list_unsubscribe_post TEXT,
  list_id               TEXT,
  auth_results          TEXT,
  category              TEXT NOT NULL DEFAULT 'other',
  important             INTEGER NOT NULL DEFAULT 0,
  summary               TEXT,
  remote_images         INTEGER NOT NULL DEFAULT 0,
  created_at            INTEGER NOT NULL
);
CREATE UNIQUE INDEX messages_remote ON messages(remote_folder_id, uid);
CREATE INDEX messages_thread ON messages(thread_id, date);
CREATE INDEX messages_folder ON messages(folder_id, date);
CREATE INDEX messages_msgid ON messages(account_id, message_id) WHERE message_id IS NOT NULL;
CREATE INDEX messages_from ON messages(from_email, date);

CREATE TABLE message_bodies (
  message_id INTEGER PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE,
  html       TEXT,
  text       TEXT,
  fetched_at INTEGER NOT NULL
);

CREATE TABLE attachments (
  id         INTEGER PRIMARY KEY,
  message_id INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
  part_id    TEXT,
  filename   TEXT NOT NULL,
  mime       TEXT NOT NULL,
  size       INTEGER NOT NULL DEFAULT 0,
  inline     INTEGER NOT NULL DEFAULT 0,
  content_id TEXT,
  local_path TEXT
);
CREATE INDEX attachments_message ON attachments(message_id);

-- Every Message-ID a thread has seen (own ids and referenced ids), for threading out of order.
CREATE TABLE thread_refs (
  account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  ref        TEXT NOT NULL,
  thread_id  INTEGER NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
  PRIMARY KEY (account_id, ref)
) WITHOUT ROWID;
CREATE INDEX thread_refs_thread ON thread_refs(thread_id);

-- Denormalised per-folder membership, maintained with the thread aggregates. The primary key
-- is the folder sort order, so folder listings are a single index range scan.
CREATE TABLE thread_folders (
  folder_id     INTEGER NOT NULL REFERENCES folders(id) ON DELETE CASCADE,
  last_date     INTEGER NOT NULL,
  thread_id     INTEGER NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
  role          TEXT NOT NULL,
  unread_count  INTEGER NOT NULL,
  message_count INTEGER NOT NULL,
  important     INTEGER NOT NULL,
  category      TEXT NOT NULL,
  snoozed_until INTEGER,
  PRIMARY KEY (folder_id, last_date, thread_id)
) WITHOUT ROWID;
CREATE INDEX thread_folders_thread ON thread_folders(thread_id);
CREATE INDEX thread_folders_role
  ON thread_folders(role, last_date, thread_id, snoozed_until, unread_count, important, category);
CREATE INDEX thread_folders_role_unread
  ON thread_folders(role, important, category, snoozed_until) WHERE unread_count > 0;
CREATE INDEX thread_folders_folder_unread
  ON thread_folders(folder_id, important, category, snoozed_until) WHERE unread_count > 0;

CREATE VIRTUAL TABLE messages_fts USING fts5(
  subject, sender, recipients, body,
  content = '', contentless_delete = 1,
  tokenize = 'unicode61 remove_diacritics 2'
);

CREATE TRIGGER messages_ai AFTER INSERT ON messages BEGIN
  UPDATE folders SET total_count = total_count + 1, unread_count = unread_count + (NEW.seen = 0)
  WHERE id = NEW.folder_id;
END;
CREATE TRIGGER messages_ad AFTER DELETE ON messages BEGIN
  UPDATE folders SET total_count = total_count - 1, unread_count = unread_count - (OLD.seen = 0)
  WHERE id = OLD.folder_id;
  DELETE FROM messages_fts WHERE rowid = OLD.id;
END;
CREATE TRIGGER messages_au AFTER UPDATE OF folder_id, seen ON messages
WHEN OLD.folder_id <> NEW.folder_id OR OLD.seen <> NEW.seen BEGIN
  UPDATE folders SET total_count = total_count - 1, unread_count = unread_count - (OLD.seen = 0)
  WHERE id = OLD.folder_id;
  UPDATE folders SET total_count = total_count + 1, unread_count = unread_count + (NEW.seen = 0)
  WHERE id = NEW.folder_id;
END;

CREATE TABLE contacts (
  id            INTEGER PRIMARY KEY,
  email         TEXT NOT NULL UNIQUE,
  name          TEXT NOT NULL DEFAULT '',
  name_locked   INTEGER NOT NULL DEFAULT 0,
  kind          TEXT NOT NULL DEFAULT 'person',
  company       TEXT,
  phone         TEXT,
  logo_domain   TEXT,
  important     INTEGER NOT NULL DEFAULT 0,
  blocked       INTEGER NOT NULL DEFAULT 0,
  spam          INTEGER NOT NULL DEFAULT 0,
  trust_images  INTEGER NOT NULL DEFAULT 0,
  received_count INTEGER NOT NULL DEFAULT 0,
  sent_count    INTEGER NOT NULL DEFAULT 0,
  first_seen    INTEGER,
  last_seen     INTEGER
);
CREATE INDEX contacts_name ON contacts(name COLLATE NOCASE);

CREATE TABLE contact_accounts (
  contact_id INTEGER NOT NULL REFERENCES contacts(id) ON DELETE CASCADE,
  account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  PRIMARY KEY (contact_id, account_id)
) WITHOUT ROWID;

CREATE TABLE drafts (
  id                INTEGER PRIMARY KEY,
  account_id        INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  mode              TEXT NOT NULL,
  source_message_id INTEGER REFERENCES messages(id) ON DELETE SET NULL,
  to_json           TEXT NOT NULL DEFAULT '[]',
  cc_json           TEXT NOT NULL DEFAULT '[]',
  bcc_json          TEXT NOT NULL DEFAULT '[]',
  subject           TEXT NOT NULL DEFAULT '',
  body_html         TEXT NOT NULL DEFAULT '',
  origin            TEXT NOT NULL,
  message_id_header TEXT NOT NULL,
  in_reply_to       TEXT,
  refs              TEXT NOT NULL DEFAULT '',
  server_message_id INTEGER REFERENCES messages(id) ON DELETE SET NULL,
  dirty             INTEGER NOT NULL DEFAULT 1,
  send_at           INTEGER,
  created_at        INTEGER NOT NULL,
  updated_at        INTEGER NOT NULL
);
CREATE INDEX drafts_updated ON drafts(updated_at, id);
CREATE INDEX drafts_source ON drafts(source_message_id) WHERE source_message_id IS NOT NULL;
CREATE INDEX drafts_server ON drafts(server_message_id) WHERE server_message_id IS NOT NULL;
CREATE INDEX drafts_msgid ON drafts(account_id, message_id_header);

CREATE TABLE draft_attachments (
  id       INTEGER PRIMARY KEY,
  draft_id INTEGER NOT NULL REFERENCES drafts(id) ON DELETE CASCADE,
  filename TEXT NOT NULL,
  mime     TEXT NOT NULL,
  size     INTEGER NOT NULL DEFAULT 0,
  path     TEXT NOT NULL
);
CREATE INDEX draft_attachments_draft ON draft_attachments(draft_id);

CREATE TABLE rules (
  id         INTEGER PRIMARY KEY,
  name       TEXT NOT NULL,
  enabled    INTEGER NOT NULL DEFAULT 1,
  account_id INTEGER REFERENCES accounts(id) ON DELETE CASCADE,
  match_mode TEXT NOT NULL DEFAULT 'all',
  conditions TEXT NOT NULL DEFAULT '[]',
  actions    TEXT NOT NULL DEFAULT '[]',
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);

CREATE TABLE settings (
  key   TEXT PRIMARY KEY,
  value TEXT NOT NULL
) WITHOUT ROWID;

CREATE TABLE ai_usage (
  month      TEXT PRIMARY KEY,
  classified INTEGER NOT NULL DEFAULT 0,
  cost_usd   REAL NOT NULL DEFAULT 0
) WITHOUT ROWID;

CREATE TABLE activity (
  id         INTEGER PRIMARY KEY,
  actor      TEXT NOT NULL,
  summary    TEXT NOT NULL,
  account_id INTEGER REFERENCES accounts(id) ON DELETE SET NULL,
  at         INTEGER NOT NULL,
  undoable   INTEGER NOT NULL,
  undone     INTEGER NOT NULL DEFAULT 0,
  change     TEXT NOT NULL
);
CREATE INDEX activity_at ON activity(at, id);

CREATE TABLE ops (
  id         INTEGER PRIMARY KEY,
  account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  kind       TEXT NOT NULL,
  payload    TEXT NOT NULL,
  origin     TEXT NOT NULL,
  status     TEXT NOT NULL DEFAULT 'pending',
  attempts   INTEGER NOT NULL DEFAULT 0,
  error      TEXT,
  rollback   TEXT NOT NULL DEFAULT '{}',
  not_before INTEGER,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);
CREATE INDEX ops_queue ON ops(account_id, status, id);

-- Messages an unfinished op touches, with the fields it protects (see ops::mask).
CREATE TABLE op_targets (
  op_id      INTEGER NOT NULL REFERENCES ops(id) ON DELETE CASCADE,
  message_id INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
  mask       INTEGER NOT NULL,
  PRIMARY KEY (op_id, message_id)
) WITHOUT ROWID;
CREATE INDEX op_targets_message ON op_targets(message_id);
"#;
