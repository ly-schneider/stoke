//! Versioned migrations. `PRAGMA user_version` holds the number of applied migrations.
//! Append new migrations; never edit one that has shipped.

use rusqlite::{Connection, TransactionBehavior};

use crate::error::{Error, Result};

const MIGRATIONS: &[&str] = &[V1, V2, V3, V4, V5, V6, V7, V8, V9, V10];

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

const V2: &str = r#"
-- Kept by triggers so the body-fetch queue is an index range instead of an anti-join.
ALTER TABLE messages ADD COLUMN has_body INTEGER NOT NULL DEFAULT 0;
UPDATE messages SET has_body = 1 WHERE id IN (SELECT message_id FROM message_bodies);
CREATE TRIGGER message_bodies_ai AFTER INSERT ON message_bodies BEGIN
  UPDATE messages SET has_body = 1 WHERE id = NEW.message_id;
END;
CREATE TRIGGER message_bodies_ad AFTER DELETE ON message_bodies BEGIN
  UPDATE messages SET has_body = 0 WHERE id = OLD.message_id;
END;
CREATE INDEX messages_missing_body ON messages(account_id, seen, date DESC)
  WHERE has_body = 0 AND uid IS NOT NULL;

CREATE INDEX activity_actor ON activity(actor, id);
"#;

const V3: &str = r#"
-- Facts for the incoming-mail triage. Empty until ingest receives them.
ALTER TABLE messages ADD COLUMN auto_submitted TEXT;
ALTER TABLE messages ADD COLUMN precedence TEXT;
ALTER TABLE messages ADD COLUMN has_calendar INTEGER NOT NULL DEFAULT 0;
-- 1 when the message reached a folder after that folder's first completed sync.
ALTER TABLE messages ADD COLUMN arrived_new INTEGER NOT NULL DEFAULT 0;
-- pending | waitingAi | done | skipped
ALTER TABLE messages ADD COLUMN triage TEXT NOT NULL DEFAULT 'pending';
-- Who set category / importance last: heuristic | ai | rule | manual (NULL: nobody yet).
ALTER TABLE messages ADD COLUMN category_by TEXT;
ALTER TABLE messages ADD COLUMN importance_by TEXT;
UPDATE messages SET triage = 'skipped'
 WHERE outgoing = 1
    OR folder_id IN (SELECT id FROM folders WHERE role IN ('sent', 'drafts'))
    OR (message_id IS NOT NULL AND EXISTS (
          SELECT 1 FROM messages o
          WHERE o.account_id = messages.account_id AND o.message_id = messages.message_id
            AND o.id < messages.id));
-- One index per open state: SQLite only uses a partial index whose condition appears in the
-- query as written.
CREATE INDEX messages_triage_pending ON messages(date DESC, id DESC) WHERE triage = 'pending';
CREATE INDEX messages_triage_waiting ON messages(date DESC, id DESC) WHERE triage = 'waitingAi';

-- What kind of change an entry records, and every account it touched (JSON array).
ALTER TABLE activity ADD COLUMN kind TEXT NOT NULL DEFAULT 'mail';
ALTER TABLE activity ADD COLUMN accounts TEXT NOT NULL DEFAULT '[]';
UPDATE activity SET kind = CASE json_extract(change, '$.type')
    WHEN 'mail' THEN 'mail'
    WHEN 'draftCreated' THEN 'draft' WHEN 'draftUpdated' THEN 'draft' WHEN 'draftDeleted' THEN 'draft'
    WHEN 'contactCreated' THEN 'contact' WHEN 'contactUpdated' THEN 'contact'
    WHEN 'ruleSaved' THEN 'rule' WHEN 'ruleDeleted' THEN 'rule'
    ELSE 'undo' END;
UPDATE activity SET accounts = coalesce((
    SELECT json_group_array(a) FROM (
      SELECT json_extract(value, '$.accountId') AS a FROM json_each(activity.change, '$.messages')
      UNION
      SELECT json_extract(value, '$.accountId') FROM json_each(activity.change, '$.snoozes'))),
    '[]')
  WHERE kind = 'mail';
UPDATE activity SET accounts = json_array(account_id)
  WHERE kind <> 'mail' AND account_id IS NOT NULL;
"#;

const V4: &str = r#"
ALTER TABLE drafts ADD COLUMN send_error TEXT;
"#;

const V5: &str = r#"
CREATE TABLE ai_daily_attempts (
  day      INTEGER PRIMARY KEY,
  attempts INTEGER NOT NULL DEFAULT 0 CHECK (attempts >= 0)
) WITHOUT ROWID;
"#;

const V6: &str = r#"
ALTER TABLE contacts ADD COLUMN manual INTEGER NOT NULL DEFAULT 0;
UPDATE contacts SET manual = 1
WHERE received_count = 0 AND sent_count = 0
  AND NOT EXISTS (SELECT 1 FROM contact_accounts ca WHERE ca.contact_id = contacts.id);

CREATE TABLE contact_observations (
  id          INTEGER PRIMARY KEY,
  account_id  INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  logical_key TEXT NOT NULL,
  contact_id  INTEGER NOT NULL REFERENCES contacts(id) ON DELETE CASCADE,
  direction   TEXT NOT NULL CHECK (direction IN ('received', 'sent')),
  observed_at INTEGER NOT NULL,
  UNIQUE (account_id, logical_key, contact_id, direction)
);
CREATE INDEX contact_observations_contact ON contact_observations(contact_id, direction, observed_at);
CREATE INDEX contact_observations_contact_account ON contact_observations(contact_id, account_id);
CREATE INDEX contact_observations_dates ON contact_observations(contact_id, observed_at);
CREATE INDEX contact_observations_account ON contact_observations(account_id, contact_id);

CREATE TABLE message_contact_observations (
  message_id     INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
  observation_id INTEGER NOT NULL REFERENCES contact_observations(id) ON DELETE CASCADE,
  PRIMARY KEY (message_id, observation_id)
) WITHOUT ROWID;
CREATE INDEX message_contact_observations_observation
  ON message_contact_observations(observation_id);

CREATE TRIGGER contact_observations_ai AFTER INSERT ON contact_observations BEGIN
  UPDATE contacts SET
    received_count = received_count + (NEW.direction = 'received'),
    sent_count = sent_count + (NEW.direction = 'sent'),
    first_seen = CASE WHEN first_seen IS NULL THEN NEW.observed_at ELSE min(first_seen, NEW.observed_at) END,
    last_seen = CASE WHEN last_seen IS NULL THEN NEW.observed_at ELSE max(last_seen, NEW.observed_at) END
  WHERE id = NEW.contact_id;
END;

CREATE TRIGGER contact_observations_ad AFTER DELETE ON contact_observations BEGIN
  UPDATE contacts SET
    received_count = max(0, received_count - (OLD.direction = 'received')),
    sent_count = max(0, sent_count - (OLD.direction = 'sent')),
    first_seen = CASE WHEN first_seen = OLD.observed_at
                      THEN (SELECT min(observed_at) FROM contact_observations WHERE contact_id = OLD.contact_id)
                      ELSE first_seen END,
    last_seen = CASE WHEN last_seen = OLD.observed_at
                     THEN (SELECT max(observed_at) FROM contact_observations WHERE contact_id = OLD.contact_id)
                     ELSE last_seen END
  WHERE id = OLD.contact_id;
END;

CREATE TRIGGER message_contact_observations_ad AFTER DELETE ON message_contact_observations BEGIN
  DELETE FROM contact_observations WHERE id = OLD.observation_id
    AND NOT EXISTS (SELECT 1 FROM message_contact_observations WHERE observation_id = OLD.observation_id);
END;

WITH candidates(account_id, logical_key, contact_id, direction, observed_at) AS (
  SELECT m.account_id, coalesce('mid:' || m.message_id, 'row:' || m.id), c.id, 'received', m.date
  FROM messages m JOIN contacts c ON c.email = lower(trim(m.from_email))
  WHERE m.outgoing = 0 AND m.from_email <> ''
  UNION ALL
  SELECT m.account_id, coalesce('mid:' || m.message_id, 'row:' || m.id), c.id, 'sent', m.date
  FROM messages m
  JOIN json_each(m.to_json || '') recipient
  JOIN contacts c ON c.email = lower(trim(json_extract(recipient.value, '$.email')))
  WHERE m.outgoing = 1
  UNION ALL
  SELECT m.account_id, coalesce('mid:' || m.message_id, 'row:' || m.id), c.id, 'sent', m.date
  FROM messages m
  JOIN json_each(m.cc_json || '') recipient
  JOIN contacts c ON c.email = lower(trim(json_extract(recipient.value, '$.email')))
  WHERE m.outgoing = 1
  UNION ALL
  SELECT m.account_id, coalesce('mid:' || m.message_id, 'row:' || m.id), c.id, 'sent', m.date
  FROM messages m
  JOIN json_each(m.bcc_json || '') recipient
  JOIN contacts c ON c.email = lower(trim(json_extract(recipient.value, '$.email')))
  WHERE m.outgoing = 1
), observations AS (
  SELECT account_id, logical_key, contact_id, direction, min(observed_at) AS observed_at
  FROM candidates GROUP BY account_id, logical_key, contact_id, direction
)
INSERT INTO contact_observations (account_id, logical_key, contact_id, direction, observed_at)
SELECT account_id, logical_key, contact_id, direction, observed_at FROM observations;

INSERT OR IGNORE INTO contact_accounts (contact_id, account_id)
SELECT contact_id, account_id FROM contact_observations;

INSERT OR IGNORE INTO message_contact_observations (message_id, observation_id)
SELECT m.id, o.id
FROM messages m JOIN contact_observations o
  ON o.account_id = m.account_id
 AND o.logical_key = coalesce('mid:' || m.message_id, 'row:' || m.id)
JOIN contacts c ON c.id = o.contact_id
WHERE (m.outgoing = 0 AND o.direction = 'received' AND c.email = lower(trim(m.from_email)))
   OR (m.outgoing = 1 AND o.direction = 'sent' AND (
     EXISTS (SELECT 1 FROM json_each(m.to_json) r WHERE lower(trim(json_extract(r.value, '$.email'))) = c.email)
     OR EXISTS (SELECT 1 FROM json_each(m.cc_json) r WHERE lower(trim(json_extract(r.value, '$.email'))) = c.email)
     OR EXISTS (SELECT 1 FROM json_each(m.bcc_json) r WHERE lower(trim(json_extract(r.value, '$.email'))) = c.email)
   ));

DELETE FROM contact_accounts
WHERE NOT EXISTS (SELECT 1 FROM contact_observations o
                  WHERE o.contact_id = contact_accounts.contact_id
                    AND o.account_id = contact_accounts.account_id);

UPDATE contacts SET
  received_count = (SELECT count(*) FROM contact_observations o WHERE o.contact_id = contacts.id AND o.direction = 'received'),
  sent_count = (SELECT count(*) FROM contact_observations o WHERE o.contact_id = contacts.id AND o.direction = 'sent'),
  first_seen = (SELECT min(observed_at) FROM contact_observations o WHERE o.contact_id = contacts.id),
  last_seen = (SELECT max(observed_at) FROM contact_observations o WHERE o.contact_id = contacts.id);
"#;

const V7: &str = r#"
CREATE TABLE folder_uid_recovery (
  folder_id INTEGER PRIMARY KEY REFERENCES folders(id) ON DELETE CASCADE,
  synced_at INTEGER
);

CREATE TABLE folder_uid_recovery_messages (
  folder_id  INTEGER NOT NULL REFERENCES folder_uid_recovery(folder_id) ON DELETE CASCADE,
  message_id INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
  PRIMARY KEY (folder_id, message_id)
) WITHOUT ROWID;
"#;

const V8: &str = r#"
ALTER TABLE messages ADD COLUMN snippet_pending INTEGER NOT NULL DEFAULT 0;
UPDATE messages SET snippet = '', snippet_pending = 1
WHERE id IN (SELECT message_id FROM message_bodies WHERE html IS NOT NULL AND trim(html) <> '');
CREATE INDEX messages_snippet_pending ON messages(id) WHERE snippet_pending = 1;
UPDATE threads SET snippet = ''
WHERE EXISTS (SELECT 1 FROM messages m WHERE m.thread_id = threads.id AND m.snippet_pending = 1);
"#;

const V9: &str = r#"
-- Threads kept in Sichten. Sichten skips a thread until inbox mail newer than `through` arrives.
CREATE TABLE sift_kept (
  thread_id INTEGER PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
  through   INTEGER NOT NULL
);
"#;

const V10: &str = r#"
ALTER TABLE accounts ADD COLUMN signature TEXT NOT NULL DEFAULT '';
"#;

#[cfg(test)]
mod tests {
    use rusqlite::Connection;

    use crate::Store;
    use crate::ingest::{BodyInput, MISSING_BODY_SQL};
    use crate::testutil::*;

    #[test]
    fn v2_backfills_has_body_on_an_existing_v1_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stoke.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(super::V1).unwrap();
            conn.pragma_update(None, "user_version", 1).unwrap();
            conn.execute_batch(
                "INSERT INTO accounts (id, name, email, display_name, imap_host, imap_port,
                   imap_security, imap_username, smtp_host, smtp_port, smtp_security,
                   smtp_username, created_at)
                 VALUES (1, 'a', 'a@example.org', 'A', 'h', 993, 'tls', 'u', 'h', 465, 'tls', 'u', 0);
                 INSERT INTO folders (id, account_id, name, path, role) VALUES (1, 1, 'INBOX', 'INBOX', 'inbox');
                 INSERT INTO threads (id, account_id) VALUES (1, 1);
                 INSERT INTO messages (id, account_id, folder_id, remote_folder_id, uid, thread_id, date, created_at)
                 VALUES (1, 1, 1, 1, 1, 1, 0, 0), (2, 1, 1, 1, 2, 1, 0, 0);
                 INSERT INTO message_bodies (message_id, text, fetched_at) VALUES (1, 'x', 0);",
            )
            .unwrap();
        }
        let store = Store::open(&path).unwrap();
        assert_eq!(store.schema_version().unwrap(), super::SCHEMA_VERSION);
        let missing: Vec<i64> = store
            .messages_missing_body(1, 10)
            .unwrap()
            .iter()
            .map(|l| l.message_id)
            .collect();
        assert_eq!(missing, vec![2]);
    }

    #[test]
    fn missing_body_queue_uses_its_index_and_follows_bodies() {
        let (store, acc) = store_with_account();
        let mut seen_old = msg(1, "alt gelesen", "a@example.org", 1_000);
        seen_old.flags.seen = true;
        let unseen_old = msg(2, "alt", "a@example.org", 2_000);
        let unseen_new = msg(3, "neu", "a@example.org", 3_000);
        let with_body = msg(4, "mit Text", "a@example.org", 4_000);
        let r = store
            .messages_upsert(acc.inbox, &[seen_old, unseen_old, unseen_new, with_body])
            .unwrap();
        store
            .message_store_body(
                r.inserted[3].id,
                &BodyInput {
                    html: None,
                    text: Some("Hallo".into()),
                },
            )
            .unwrap();
        let order: Vec<Option<u32>> = store
            .messages_missing_body(acc.id, 10)
            .unwrap()
            .iter()
            .map(|l| l.uid)
            .collect();
        assert_eq!(
            order,
            vec![Some(3), Some(2), Some(1)],
            "unread first, newest first"
        );

        let plan: Vec<String> = store
            .read(|c| {
                let mut s = c.prepare(&format!("EXPLAIN QUERY PLAN {MISSING_BODY_SQL}"))?;
                let rows = s.query_map([1, 10], |r| r.get::<_, String>(3))?;
                Ok(rows.collect::<rusqlite::Result<_>>()?)
            })
            .unwrap();
        let plan = plan.join(" | ");
        assert!(plan.contains("messages_missing_body"), "{plan}");
        assert!(!plan.contains("TEMP B-TREE"), "{plan}");
    }

    #[test]
    fn v3_backfills_triage_and_activity_on_an_existing_v2_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stoke.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(super::V1).unwrap();
            conn.execute_batch(super::V2).unwrap();
            conn.pragma_update(None, "user_version", 2).unwrap();
            conn.execute_batch(
                r#"INSERT INTO accounts (id, name, email, display_name, imap_host, imap_port,
                   imap_security, imap_username, smtp_host, smtp_port, smtp_security,
                   smtp_username, created_at)
                 VALUES (1, 'a', 'a@example.org', 'A', 'h', 993, 'tls', 'u', 'h', 465, 'tls', 'u', 0),
                        (2, 'b', 'b@example.org', 'B', 'h', 993, 'tls', 'u', 'h', 465, 'tls', 'u', 0);
                 INSERT INTO folders (id, account_id, name, path, role)
                 VALUES (1, 1, 'INBOX', 'INBOX', 'inbox'), (2, 1, 'Sent', 'Sent', 'sent'),
                        (3, 1, 'Archive', 'Archive', 'archive');
                 INSERT INTO threads (id, account_id) VALUES (1, 1);
                 INSERT INTO messages (id, account_id, folder_id, remote_folder_id, uid, thread_id,
                   message_id, date, created_at)
                 VALUES (1, 1, 1, 1, 1, 1, 'x@y', 0, 0), (2, 1, 2, 2, 1, 1, 's@y', 0, 0),
                        (3, 1, 3, 3, 1, 1, 'x@y', 0, 0);
                 INSERT INTO activity (id, actor, summary, account_id, at, undoable, change)
                 VALUES (1, 'mcp', 'm', NULL, 0, 1,
                   '{"type":"mail","messages":[{"messageId":1,"accountId":1},{"messageId":9,"accountId":2}],"snoozes":[]}'),
                        (2, 'mcp', 'd', 1, 0, 1, '{"type":"draftCreated","draftId":4}'),
                        (3, 'mcp', 'c', NULL, 0, 1, '{"type":"contactCreated","contactId":5}');"#,
            )
            .unwrap();
        }
        let store = Store::open(&path).unwrap();
        let states: Vec<String> = store
            .read(|c| {
                let mut s = c.prepare("SELECT triage FROM messages ORDER BY id")?;
                let rows = s.query_map([], |r| r.get(0))?;
                Ok(rows.collect::<rusqlite::Result<_>>()?)
            })
            .unwrap();
        assert_eq!(
            states,
            vec!["pending", "skipped", "skipped"],
            "inbox, sent, second copy"
        );
        let mail = store.activity_info(1).unwrap();
        assert_eq!(mail.kind, crate::ActivityKind::Mail);
        assert_eq!(mail.account_ids, vec![1, 2]);
        let draft = store.activity_info(2).unwrap();
        assert_eq!(draft.kind, crate::ActivityKind::Draft);
        assert_eq!(draft.account_ids, vec![1]);
        let contact = store.activity_info(3).unwrap();
        assert_eq!(contact.kind, crate::ActivityKind::Contact);
        assert!(contact.account_ids.is_empty());
        assert_eq!(store.activity_list_scoped(10, &[1]).unwrap().len(), 2);
    }

    #[test]
    fn v4_adds_a_nullable_send_error_to_existing_drafts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stoke.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(super::V1).unwrap();
            conn.execute_batch(super::V2).unwrap();
            conn.execute_batch(super::V3).unwrap();
            conn.pragma_update(None, "user_version", 3).unwrap();
            conn.execute_batch(
                "INSERT INTO accounts (id, name, email, display_name, imap_host, imap_port,
                   imap_security, imap_username, smtp_host, smtp_port, smtp_security,
                   smtp_username, created_at)
                 VALUES (1, 'a', 'a@example.org', 'A', 'h', 993, 'tls', 'u', 'h', 465, 'tls', 'u', 0);
                 INSERT INTO drafts (id, account_id, mode, origin, message_id_header, created_at, updated_at)
                 VALUES (1, 1, 'new', 'user', '<x@example.org>', 0, 0);",
            )
            .unwrap();
        }
        let store = Store::open(&path).unwrap();
        assert_eq!(store.schema_version().unwrap(), super::SCHEMA_VERSION);
        assert_eq!(store.draft_get(1).unwrap().send_error, None);
    }

    #[test]
    fn v10_gives_existing_accounts_an_empty_signature() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stoke.db");
        {
            let conn = Connection::open(&path).unwrap();
            for (i, m) in super::MIGRATIONS[..9].iter().enumerate() {
                conn.execute_batch(m).unwrap();
                conn.pragma_update(None, "user_version", i as i64 + 1)
                    .unwrap();
            }
            conn.execute_batch(
                "INSERT INTO accounts (id, name, email, display_name, imap_host, imap_port,
                   imap_security, imap_username, smtp_host, smtp_port, smtp_security,
                   smtp_username, created_at)
                 VALUES (1, 'a', 'a@example.org', 'A', 'h', 993, 'tls', 'u', 'h', 465, 'tls', 'u', 0);",
            )
            .unwrap();
        }
        let store = Store::open(&path).unwrap();
        assert_eq!(store.schema_version().unwrap(), super::SCHEMA_VERSION);
        assert_eq!(store.account_get(1).unwrap().signature, "");
    }

    #[test]
    fn v5_adds_persistent_daily_ai_attempt_storage() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stoke.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(super::V1).unwrap();
            conn.execute_batch(super::V2).unwrap();
            conn.execute_batch(super::V3).unwrap();
            conn.execute_batch(super::V4).unwrap();
            conn.pragma_update(None, "user_version", 4).unwrap();
        }
        let store = Store::open(&path).unwrap();
        assert_eq!(store.schema_version().unwrap(), super::SCHEMA_VERSION);
        store.set_clock(Some(1_733_875_200_000));
        assert_eq!(store.ai_attempts_today().unwrap(), 0);
        assert_eq!(store.ai_attempts_reserve(1, 1).unwrap(), 1);
    }

    #[test]
    fn v6_backfills_distinct_contact_observations_and_preserves_manual_state() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stoke.db");
        {
            let conn = Connection::open(&path).unwrap();
            for migration in [super::V1, super::V2, super::V3, super::V4, super::V5] {
                conn.execute_batch(migration).unwrap();
            }
            conn.pragma_update(None, "user_version", 5).unwrap();
            conn.execute_batch(
                "INSERT INTO accounts (id, name, email, display_name, imap_host, imap_port,
                   imap_security, imap_username, smtp_host, smtp_port, smtp_security,
                   smtp_username, created_at)
                 VALUES (1, 'a', 'a@example.org', 'A', 'h', 993, 'tls', 'u', 'h', 465, 'tls', 'u', 0);
                 INSERT INTO folders (id, account_id, name, path, role)
                 VALUES (1, 1, 'INBOX', 'INBOX', 'inbox'), (2, 1, 'Archive', 'Archive', 'archive');
                 INSERT INTO threads (id, account_id) VALUES (1, 1);
                 INSERT INTO contacts (id, email, name, blocked, trust_images, received_count, first_seen, last_seen)
                 VALUES (1, 'anna@example.org', 'Anna', 1, 1, 9, 1000, 9000),
                        (2, 'manual@example.org', 'Manual', 0, 0, 0, NULL, NULL),
                        (3, 'stale@example.org', 'Stale', 0, 0, 1, 1000, 1000),
                        (4, 'beat@example.org', 'Beat', 0, 0, 8, 1000, 9000);
                 INSERT INTO contact_accounts (contact_id, account_id) VALUES (1, 1), (3, 1), (4, 1);
                 INSERT INTO messages (id, account_id, folder_id, remote_folder_id, uid, thread_id,
                   message_id, from_email, to_json, date, outgoing, created_at)
                 VALUES (1, 1, 1, 1, 1, 1, 'shared@example.org', 'anna@example.org', '[]', 2000, 0, 0),
                        (2, 1, 2, 2, 1, 1, 'shared@example.org', 'anna@example.org', '[]', 1500, 0, 0),
                        (3, 1, 1, 1, 2, 1, 'sent@example.org', 'acc@example.org',
                         '[{\"email\":\"beat@example.org\",\"name\":null}]', 3000, 1, 0);",
            )
            .unwrap();
        }

        let store = Store::open(&path).unwrap();
        let anna = store.contact_by_email("anna@example.org").unwrap().unwrap();
        assert_eq!(anna.message_count, 1);
        assert_eq!(anna.first_seen, Some(1500));
        assert_eq!(anna.last_seen, Some(1500));
        assert!(anna.blocked);
        assert!(anna.trust_images);
        assert_eq!(
            store
                .contacts_list_scoped(crate::ContactFilter::Blocked, None, &[1])
                .unwrap()
                .iter()
                .map(|contact| contact.email.as_str())
                .collect::<Vec<_>>(),
            vec!["anna@example.org"]
        );
        assert_eq!(
            store
                .contacts_list_scoped(crate::ContactFilter::All, None, &[1])
                .unwrap()
                .iter()
                .map(|contact| contact.email.as_str())
                .collect::<Vec<_>>(),
            vec!["beat@example.org", "manual@example.org"]
        );
        assert!(store.contact_written_to("beat@example.org").unwrap());
        drop(store);

        let reopened = Store::open(&path).unwrap();
        assert_eq!(
            reopened
                .contact_by_email("anna@example.org")
                .unwrap()
                .unwrap()
                .message_count,
            1
        );
    }

    #[test]
    fn v8_blanks_cached_html_previews_and_queues_the_body_for_repair() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stoke.db");
        {
            let conn = Connection::open(&path).unwrap();
            for migration in [
                super::V1,
                super::V2,
                super::V3,
                super::V4,
                super::V5,
                super::V6,
                super::V7,
            ] {
                conn.execute_batch(migration).unwrap();
            }
            conn.execute_batch(
                "INSERT INTO accounts (id, name, email, display_name, imap_host, imap_port,
                   imap_security, imap_username, smtp_host, smtp_port, smtp_security,
                   smtp_username, created_at)
                 VALUES (1, 'a', 'a@example.org', 'A', 'h', 993, 'tls', 'u', 'h', 465, 'tls', 'u', 0);
                 INSERT INTO folders (id, account_id, name, path, role) VALUES (1, 1, 'INBOX', 'INBOX', 'inbox');
                 INSERT INTO threads (id, account_id, snippet) VALUES (1, 1, 'Fictional hidden text');
                 INSERT INTO messages (id, account_id, folder_id, remote_folder_id, uid, thread_id,
                   date, created_at, snippet)
                 VALUES (1, 1, 1, 1, 1, 1, 0, 0, 'Fictional hidden text');
                 INSERT INTO message_bodies (message_id, html, fetched_at)
                 VALUES (1, '<div style=\"display:none\">Fictional hidden text</div>', 1);",
            )
            .unwrap();
            conn.pragma_update(None, "user_version", 7).unwrap();
        }

        let store = Store::open(&path).unwrap();
        assert_eq!(store.schema_version().unwrap(), super::SCHEMA_VERSION);
        assert_eq!(store.thread_summary(1).unwrap().snippet, "");
        assert_eq!(store.message_get(1).unwrap().snippet, "");
        assert_eq!(store.message_html_snippets_pending(8).unwrap().len(), 1);
    }

    #[test]
    fn v9_adds_sift_kept_to_an_existing_v8_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stoke.db");
        {
            let conn = Connection::open(&path).unwrap();
            for migration in [
                super::V1,
                super::V2,
                super::V3,
                super::V4,
                super::V5,
                super::V6,
                super::V7,
                super::V8,
            ] {
                conn.execute_batch(migration).unwrap();
            }
            conn.execute_batch(
                "INSERT INTO accounts (id, name, email, display_name, imap_host, imap_port,
                   imap_security, imap_username, smtp_host, smtp_port, smtp_security,
                   smtp_username, created_at)
                 VALUES (1, 'a', 'a@example.org', 'A', 'h', 993, 'tls', 'u', 'h', 465, 'tls', 'u', 0);
                 INSERT INTO folders (id, account_id, name, path, role) VALUES (1, 1, 'INBOX', 'INBOX', 'inbox');
                 INSERT INTO threads (id, account_id, last_date, category) VALUES (1, 1, 5000, 'newsletter');
                 INSERT INTO messages (id, account_id, folder_id, remote_folder_id, uid, thread_id,
                   from_email, date, created_at)
                 VALUES (1, 1, 1, 1, 1, 1, 'news@example.org', 5000, 0);
                 INSERT INTO thread_folders (folder_id, last_date, thread_id, role, unread_count,
                   message_count, important, category)
                 VALUES (1, 5000, 1, 'inbox', 1, 1, 0, 'newsletter');",
            )
            .unwrap();
            conn.pragma_update(None, "user_version", 8).unwrap();
        }

        let store = Store::open(&path).unwrap();
        assert_eq!(store.schema_version().unwrap(), super::SCHEMA_VERSION);
        let facts = store.sift_queue_facts(None).unwrap();
        assert_eq!(facts.thread_count, 1, "nothing is kept after the upgrade");
        let raw = Connection::open(&path).unwrap();
        raw.pragma_update(None, "foreign_keys", true).unwrap();
        raw.execute(
            "INSERT INTO sift_kept (thread_id, through) VALUES (1, 5000)",
            [],
        )
        .unwrap();
        assert_eq!(store.sift_queue_facts(None).unwrap().thread_count, 0);
        raw.execute_batch("DELETE FROM messages; DELETE FROM thread_folders; DELETE FROM threads;")
            .unwrap();
        let left: i64 = raw
            .query_row("SELECT count(*) FROM sift_kept", [], |r| r.get(0))
            .unwrap();
        assert_eq!(left, 0, "kept rows go with their thread");
    }
}
