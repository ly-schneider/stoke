use std::collections::{HashMap, HashSet};
use std::path::Path;

use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use stoke_core::{Security, ServerConfig};

use crate::{ImportError, SparkAccountData, SparkContact, SparkData};

const MESSAGES_DB: &str = "messages.sqlite";
const DICTIONARY_DB: &str = "contactsDictionary4.sqlite";
const IMAP_ACCOUNT_TYPE: i64 = 5;

pub(crate) fn read(dir: &Path) -> Result<SparkData, ImportError> {
    if !dir.is_dir() {
        return Err(ImportError::NotFound);
    }
    let mut data = SparkData::default();
    let mut contacts: HashMap<String, SparkContact> = HashMap::new();

    match open(&dir.join(MESSAGES_DB)) {
        Some(conn) => {
            read_accounts(&conn, &mut data);
            read_folders(&conn, &mut data);
            read_blocklist_contacts(&conn, &mut contacts, &mut data.notes);
        }
        None => data
            .notes
            .push("Die Spark-Datenbank mit Konten und Ordnern fehlt.".into()),
    }
    match open(&dir.join(DICTIONARY_DB)) {
        Some(conn) => read_dictionary(&conn, &mut contacts, &mut data.notes),
        None => data.notes.push(
            "Das Spark-Adressbuch fehlt, nur die Absender aus dem Postfach werden übernommen."
                .into(),
        ),
    }

    let mut contacts: Vec<SparkContact> = contacts.into_values().collect();
    contacts.sort_by(|a, b| a.email.cmp(&b.email));
    data.contacts = contacts;
    Ok(data)
}

/// Read-only, deliberately not `immutable=1`: Spark keeps these databases in WAL mode and may be
/// running, so recent changes sit in the `-wal` file, which an immutable open would ignore.
fn open(path: &Path) -> Option<Connection> {
    if !path.is_file() {
        return None;
    }
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    conn.busy_timeout(std::time::Duration::from_secs(2)).ok()?;
    Some(conn)
}

fn columns(conn: &Connection, table: &str) -> HashSet<String> {
    let Ok(mut stmt) = conn.prepare("SELECT name FROM pragma_table_info(?1)") else {
        return HashSet::new();
    };
    let Ok(rows) = stmt.query_map([table], |r| r.get::<_, String>(0)) else {
        return HashSet::new();
    };
    rows.flatten().collect()
}

/// A SELECT list where columns missing in this Spark version read as NULL.
fn select_list(have: &HashSet<String>, wanted: &[&str]) -> String {
    wanted
        .iter()
        .map(|c| {
            if have.contains(*c) {
                format!("\"{c}\"")
            } else {
                format!("NULL AS \"{c}\"")
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

struct AccountRow {
    pk: i64,
    account_type: Option<i64>,
    title: Option<String>,
    owner: Option<String>,
    order: Option<i64>,
    info: Option<String>,
}

fn read_accounts(conn: &Connection, data: &mut SparkData) {
    let have = columns(conn, "accounts");
    if !have.contains("pk") || !have.contains("additionalInfo") {
        data.notes
            .push("Die Konten konnten in dieser Spark-Version nicht gefunden werden.".into());
        return;
    }
    let sql = format!(
        "SELECT {} FROM accounts",
        select_list(
            &have,
            &[
                "pk",
                "accountType",
                "accountTitle",
                "ownerFullName",
                "orderNumber",
                "additionalInfo"
            ]
        )
    );
    let rows: Vec<AccountRow> = match conn.prepare(&sql).and_then(|mut stmt| {
        stmt.query_map([], |r| {
            Ok(AccountRow {
                pk: r.get(0)?,
                account_type: r.get(1).ok(),
                title: r.get(2).ok(),
                owner: r.get(3).ok(),
                order: r.get(4).ok(),
                info: r.get(5).ok(),
            })
        })
        .map(|rows| rows.flatten().collect())
    }) {
        Ok(rows) => rows,
        Err(_) => {
            data.notes
                .push("Die Konten konnten nicht gelesen werden.".into());
            return;
        }
    };

    let mut rows = rows;
    rows.sort_by_key(|r| (r.order.unwrap_or(i64::MAX), r.pk));
    for row in rows {
        match parse_account(&row) {
            Ok(account) => data.accounts.push(account),
            Err(note) => data.notes.push(note),
        }
    }
}

fn parse_account(row: &AccountRow) -> Result<SparkAccountData, String> {
    let info: Value = row
        .info
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok())
        .filter(Value::is_object)
        .ok_or_else(|| {
            format!(
                "Spark-Konto {}: Einstellungen nicht lesbar, übersprungen.",
                row.pk
            )
        })?;

    let email = info
        .get("accountAddress")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|e| e.contains('@'));
    let label = email
        .map(str::to_owned)
        .or_else(|| row.title.clone().filter(|t| !t.trim().is_empty()))
        .unwrap_or_else(|| format!("Konto {}", row.pk));

    let uses_oauth = info
        .as_object()
        .is_some_and(|o| o.keys().any(|k| k.to_lowercase().contains("oauth")));
    let is_imap = row.account_type.is_none_or(|t| t == IMAP_ACCOUNT_TYPE)
        && info.get("mailServer").is_some()
        && info.get("smtpServer").is_some();
    if uses_oauth || !is_imap {
        return Err(if uses_oauth {
            format!("{label}: Anmeldung über OAuth wird nicht unterstützt, übersprungen.")
        } else {
            format!("{label}: kein IMAP-Konto, übersprungen.")
        });
    }
    let email = email.ok_or_else(|| format!("{label}: Adresse fehlt, übersprungen."))?;

    let imap = server(
        &info,
        "mailServer",
        "mailServerConnectionType",
        email,
        Protocol::Imap,
    )
    .ok_or_else(|| format!("{label}: IMAP-Server nicht lesbar, übersprungen."))?;
    let smtp = server(
        &info,
        "smtpServer",
        "smtpServerConnectionType",
        email,
        Protocol::Smtp,
    )
    .ok_or_else(|| format!("{label}: SMTP-Server nicht lesbar, übersprungen."))?;

    let non_empty = |s: &Option<String>| {
        s.as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    Ok(SparkAccountData {
        id: row.pk,
        name: non_empty(&row.title).unwrap_or_else(|| email.to_owned()),
        email: email.to_owned(),
        display_name: non_empty(&row.owner).unwrap_or_default(),
        imap,
        smtp,
        folder_count: 0,
    })
}

#[derive(Clone, Copy)]
enum Protocol {
    Imap,
    Smtp,
}

/// Spark stores `host:port` as text, with the connection type in MailCore's bit flags.
fn server(
    info: &Value,
    key: &str,
    type_key: &str,
    username: &str,
    protocol: Protocol,
) -> Option<ServerConfig> {
    let (host, port) = match info.get(key)? {
        Value::String(s) => match s.trim().rsplit_once(':') {
            Some((h, p)) => (h.trim().to_owned(), p.trim().parse::<u16>().ok()),
            None => (s.trim().to_owned(), None),
        },
        Value::Object(o) => (
            o.get("host")?.as_str()?.trim().to_owned(),
            o.get("port")
                .and_then(Value::as_u64)
                .and_then(|p| u16::try_from(p).ok()),
        ),
        _ => return None,
    };
    if host.is_empty() || host.contains(char::is_whitespace) {
        return None;
    }
    let security = match info.get(type_key).and_then(Value::as_i64) {
        Some(1) => Security::None,
        Some(2) => Security::Starttls,
        Some(4) => Security::Tls,
        _ => match (protocol, port?) {
            (Protocol::Imap, 993) | (Protocol::Smtp, 465) => Security::Tls,
            (_, 143 | 587) => Security::Starttls,
            _ => return None,
        },
    };
    let port = port.unwrap_or(match (protocol, security) {
        (Protocol::Imap, Security::Tls) => 993,
        (Protocol::Imap, _) => 143,
        (Protocol::Smtp, Security::Tls) => 465,
        (Protocol::Smtp, Security::Starttls) => 587,
        (Protocol::Smtp, Security::None) => 25,
    });
    Some(ServerConfig {
        host,
        port,
        security,
        username: username.to_owned(),
    })
}

fn read_folders(conn: &Connection, data: &mut SparkData) {
    let have = columns(conn, "folders");
    if !have.contains("accountPk") {
        if !data.accounts.is_empty() {
            data.notes
                .push("Die Ordner konnten nicht gezählt werden.".into());
        }
        return;
    }
    let Ok(mut stmt) = conn.prepare("SELECT accountPk, count(*) FROM folders GROUP BY accountPk")
    else {
        return;
    };
    let counts: HashMap<i64, i64> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default();
    for account in &mut data.accounts {
        account.folder_count = counts.get(&account.id).copied().unwrap_or(0);
    }
    data.folder_count = data.accounts.iter().map(|a| a.folder_count).sum();
}

pub(crate) fn clean_email(raw: &str) -> Option<String> {
    let email = raw.trim().trim_matches(['<', '>']).to_lowercase();
    let valid = email
        .split_once('@')
        .is_some_and(|(local, domain)| !local.is_empty() && domain.contains('.'))
        && !email.contains(char::is_whitespace);
    valid.then_some(email)
}

fn merge(
    contacts: &mut HashMap<String, SparkContact>,
    skipped: &mut usize,
    email: &str,
    name: Option<&str>,
    blocked: bool,
) {
    let Some(email) = clean_email(email) else {
        *skipped += 1;
        return;
    };
    let name = name.map(str::trim).filter(|n| !n.is_empty());
    let entry = contacts
        .entry(email.clone())
        .or_insert_with(|| SparkContact {
            name: String::new(),
            email,
            blocked: false,
        });
    if entry.name.is_empty()
        && let Some(name) = name
    {
        entry.name = name.to_owned();
    }
    entry.blocked |= blocked;
}

fn read_blocklist_contacts(
    conn: &Connection,
    contacts: &mut HashMap<String, SparkContact>,
    notes: &mut Vec<String>,
) {
    let have = columns(conn, "contacts");
    if !have.contains("email") {
        notes.push("Die Absender mit Blockierstatus konnten nicht gelesen werden.".into());
        return;
    }
    let sql = format!(
        "SELECT {} FROM contacts",
        select_list(&have, &["email", "name", "blockDate"])
    );
    let mut skipped = 0;
    let rows: Vec<(Option<String>, Option<String>, bool)> = conn
        .prepare(&sql)
        .and_then(|mut stmt| {
            stmt.query_map([], |r| {
                let block: Option<i64> = r.get(2).ok().flatten();
                Ok((r.get(0).ok(), r.get(1).ok(), block.is_some_and(|b| b > 0)))
            })
            .map(|rows| rows.flatten().collect())
        })
        .unwrap_or_default();
    for (email, name, blocked) in rows {
        match email {
            Some(email) => merge(contacts, &mut skipped, &email, name.as_deref(), blocked),
            None => skipped += 1,
        }
    }
    note_skipped(skipped, notes);
}

fn read_dictionary(
    conn: &Connection,
    contacts: &mut HashMap<String, SparkContact>,
    notes: &mut Vec<String>,
) {
    let email_cols = columns(conn, "ContactEmails");
    if !email_cols.contains("email") {
        notes.push("Das Spark-Adressbuch hat ein unbekanntes Format, es wird übersprungen.".into());
        return;
    }
    let name_cols = columns(conn, "ContactNames");
    let has_names = name_cols.contains("contactPk")
        && name_cols.contains("name")
        && email_cols.contains("contactPk");

    // The name with the highest quality per contact.
    let mut names: HashMap<i64, String> = HashMap::new();
    if has_names {
        let sql =
            format!(
            "SELECT contactPk, name FROM ContactNames WHERE name IS NOT NULL AND trim(name) <> ''
             ORDER BY {} , rowid DESC",
            if name_cols.contains("quality") { "quality ASC" } else { "1" }
        );
        if let Ok(mut stmt) = conn.prepare(&sql)
            && let Ok(rows) =
                stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
        {
            // Later rows win, so ascending quality leaves the best name.
            for (pk, name) in rows.flatten() {
                names.insert(pk, name);
            }
        }
    }

    let sql = format!(
        "SELECT {} FROM ContactEmails",
        select_list(&email_cols, &["email", "contactPk"])
    );
    let mut skipped = 0;
    let rows: Vec<(Option<String>, Option<i64>)> = conn
        .prepare(&sql)
        .and_then(|mut stmt| {
            stmt.query_map([], |r| Ok((r.get(0).ok(), r.get(1).ok())))
                .map(|rows| rows.flatten().collect())
        })
        .unwrap_or_default();
    for (email, pk) in rows {
        match email {
            Some(email) => {
                let name = pk.and_then(|pk| names.get(&pk)).map(String::as_str);
                merge(contacts, &mut skipped, &email, name, false);
            }
            None => skipped += 1,
        }
    }
    note_skipped(skipped, notes);
}

fn note_skipped(skipped: usize, notes: &mut Vec<String>) {
    if skipped > 0 {
        notes.push(format!(
            "{skipped} Kontakte ohne gültige Adresse wurden übersprungen."
        ));
    }
}
