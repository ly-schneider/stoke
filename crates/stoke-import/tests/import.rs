use std::path::Path;

use rusqlite::Connection;
use stoke_core::{ContactFilter, ContactInput, ContactPatch, Origin, Security, Store};
use stoke_import::{account_input, import_contacts, locate, preview, read};
use tempfile::TempDir;

const MESSAGES_SCHEMA: &str = "
    CREATE TABLE accounts (pk INTEGER PRIMARY KEY, accountType INTEGER, accountTitle TEXT,
        ownerFullName TEXT, orderNumber INTEGER, additionalInfo TEXT);
    CREATE TABLE folders (pk INTEGER PRIMARY KEY, accountPk INTEGER, folderName TEXT);
    CREATE TABLE contacts (pk INTEGER PRIMARY KEY, name TEXT, email TEXT, blockDate INTEGER);
";

const DICT_SCHEMA: &str = "
    CREATE TABLE ContactEmails (pk INTEGER PRIMARY KEY, contactPk INTEGER, email TEXT, quality INTEGER);
    CREATE TABLE ContactNames (pk INTEGER PRIMARY KEY, contactPk INTEGER, name TEXT, quality INTEGER);
";

fn info(address: &str, imap: &str, imap_type: i64, smtp: &str, smtp_type: i64) -> String {
    serde_json::json!({
        "accountAddress": address,
        "mailServer": imap,
        "mailServerConnectionType": imap_type,
        "smtpServer": smtp,
        "smtpServerConnectionType": smtp_type,
        "mailServerAuthenticationKCKey": "00000000-0000-0000-0000-000000000000",
    })
    .to_string()
}

fn add_account(
    c: &Connection,
    pk: i64,
    kind: i64,
    title: &str,
    owner: &str,
    order: i64,
    json: &str,
) {
    c.execute(
        "INSERT INTO accounts VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        rusqlite::params![pk, kind, title, owner, order, json],
    )
    .unwrap();
}

fn messages(dir: &Path) -> Connection {
    let c = Connection::open(dir.join("messages.sqlite")).unwrap();
    c.execute_batch(MESSAGES_SCHEMA).unwrap();
    c
}

fn dictionary(dir: &Path) -> Connection {
    let c = Connection::open(dir.join("contactsDictionary4.sqlite")).unwrap();
    c.execute_batch(DICT_SCHEMA).unwrap();
    c
}

fn normal_profile() -> TempDir {
    let dir = TempDir::new().unwrap();
    let m = messages(dir.path());
    add_account(
        &m,
        1,
        5,
        "anna@beispiel.example",
        "Anna Muster",
        2,
        &info(
            "anna@beispiel.example",
            "imap.beispiel.example:993",
            4,
            "smtp.beispiel.example:465",
            4,
        ),
    );
    add_account(
        &m,
        3,
        5,
        "Werkstatt",
        "Anna Muster",
        1,
        &info(
            "werkstatt@muster.example",
            "mail.muster.example:143",
            2,
            "mail.muster.example:587",
            2,
        ),
    );
    add_account(
        &m,
        4,
        5,
        "paul@klartext.example",
        "",
        3,
        &info(
            "paul@klartext.example",
            "mail.klartext.example:143",
            1,
            "mail.klartext.example:25",
            1,
        ),
    );
    add_account(&m, 9, 30, "Team", "", 4, r#"{"teamId": 1, "name": "Team"}"#);
    for (pk, acct) in [(1, 1), (2, 1), (3, 3), (4, 3), (5, 3), (6, 4), (7, 9)] {
        m.execute("INSERT INTO folders VALUES (?1, ?2, 'x')", [pk, acct])
            .unwrap();
    }
    m.execute_batch(
        "INSERT INTO contacts VALUES (1, 'Berta Beispiel', 'Berta@Beispiel.example', NULL);
         INSERT INTO contacts VALUES (2, '', 'spam@werbung.example', 1700000000);
         INSERT INTO contacts VALUES (3, 'Claus Test', 'claus@test.example', 0);
         INSERT INTO contacts VALUES (4, 'Kaputt', 'keine-adresse', NULL);",
    )
    .unwrap();
    let d = dictionary(dir.path());
    d.execute_batch(
        "INSERT INTO ContactEmails VALUES (1, 10, 'berta@beispiel.example', 1);
         INSERT INTO ContactEmails VALUES (2, 11, 'dora@dorf.example', 1);
         INSERT INTO ContactEmails VALUES (3, 12, 'spam@werbung.example', 1);
         INSERT INTO ContactNames VALUES (1, 11, 'D.', 1);
         INSERT INTO ContactNames VALUES (2, 11, 'Dora Dorf', 5);
         INSERT INTO ContactNames VALUES (3, 12, 'Werbung', 1);",
    )
    .unwrap();
    dir
}

#[test]
fn reads_accounts_with_security_mapping() {
    let dir = normal_profile();
    let data = read(dir.path()).unwrap();
    assert_eq!(data.accounts.len(), 3);

    let first = &data.accounts[0];
    assert_eq!(first.id, 3);
    assert_eq!(first.name, "Werkstatt");
    assert_eq!(first.display_name, "Anna Muster");
    assert_eq!(first.imap.host, "mail.muster.example");
    assert_eq!(
        (first.imap.port, first.imap.security),
        (143, Security::Starttls)
    );
    assert_eq!(
        (first.smtp.port, first.smtp.security),
        (587, Security::Starttls)
    );
    assert_eq!(first.imap.username, "werkstatt@muster.example");

    let second = &data.accounts[1];
    assert_eq!(
        (second.imap.port, second.imap.security),
        (993, Security::Tls)
    );
    assert_eq!(
        (second.smtp.port, second.smtp.security),
        (465, Security::Tls)
    );

    let third = &data.accounts[2];
    assert_eq!(third.imap.security, Security::None);
    assert_eq!(third.name, "paul@klartext.example");

    assert_eq!(data.folder_count, 6);
    assert!(data.notes.iter().any(|n| n.contains("kein IMAP-Konto")));
}

#[test]
fn merges_contacts_from_both_databases() {
    let dir = normal_profile();
    let data = read(dir.path()).unwrap();
    let get = |email: &str| data.contacts.iter().find(|c| c.email == email).unwrap();

    assert_eq!(data.contacts.len(), 4);
    assert_eq!(get("berta@beispiel.example").name, "Berta Beispiel");
    assert_eq!(get("dora@dorf.example").name, "Dora Dorf");
    assert_eq!(get("spam@werbung.example").name, "Werbung");
    assert!(get("spam@werbung.example").blocked);
    assert!(!get("claus@test.example").blocked);
    assert!(
        data.notes
            .iter()
            .any(|n| n.contains("ohne gültige Adresse"))
    );
}

#[test]
fn oauth_account_is_skipped_with_note() {
    let dir = TempDir::new().unwrap();
    let m = messages(dir.path());
    let json = serde_json::json!({
        "accountAddress": "gerda@gmail.example",
        "mailServer": "imap.gmail.example:993",
        "smtpServer": "smtp.gmail.example:465",
        "oauthProvider": "google",
    })
    .to_string();
    add_account(&m, 1, 5, "Gerda", "", 1, &json);
    let data = read(dir.path()).unwrap();
    assert!(data.accounts.is_empty());
    assert!(data.notes.iter().any(|n| n.contains("OAuth")));
}

#[test]
fn malformed_json_and_missing_keys_degrade_to_notes() {
    let dir = TempDir::new().unwrap();
    let m = messages(dir.path());
    add_account(&m, 1, 5, "a", "", 1, "{not json");
    add_account(&m, 2, 5, "b", "", 2, r#"{"accountAddress":"b@x.example"}"#);
    add_account(
        &m,
        3,
        5,
        "c",
        "",
        3,
        r#"{"accountAddress":"c@x.example","mailServer":"m.x.example","smtpServer":"s.x.example:587"}"#,
    );
    add_account(
        &m,
        4,
        5,
        "d",
        "",
        4,
        r#"{"accountAddress":"d@x.example","mailServer":"m.x.example:993","smtpServer":"s.x.example:587"}"#,
    );
    add_account(
        &m,
        5,
        5,
        "e",
        "",
        5,
        r#"{"mailServer":"m.x.example:993","smtpServer":"s.x.example:587"}"#,
    );
    let data = read(dir.path()).unwrap();
    // Only "d" is usable: its security is inferred from the standard ports.
    assert_eq!(data.accounts.len(), 1);
    assert_eq!(data.accounts[0].email, "d@x.example");
    assert_eq!(data.accounts[0].imap.security, Security::Tls);
    assert_eq!(data.accounts[0].smtp.security, Security::Starttls);
    let skipped = data
        .notes
        .iter()
        .filter(|n| n.contains("übersprungen"))
        .count();
    assert!(skipped >= 4);
}

#[test]
fn missing_tables_and_columns_do_not_panic() {
    let dir = TempDir::new().unwrap();
    let m = Connection::open(dir.path().join("messages.sqlite")).unwrap();
    m.execute_batch(
        "CREATE TABLE accounts (pk INTEGER PRIMARY KEY, additionalInfo TEXT);
         CREATE TABLE contacts (email TEXT);
         INSERT INTO contacts VALUES ('x@y.example');
         INSERT INTO accounts VALUES (1, '{\"accountAddress\":\"x@y.example\",\"mailServer\":\"m.y.example:993\",\"smtpServer\":\"s.y.example:465\",\"mailServerConnectionType\":4,\"smtpServerConnectionType\":4}');",
    )
    .unwrap();
    let d = Connection::open(dir.path().join("contactsDictionary4.sqlite")).unwrap();
    d.execute_batch("CREATE TABLE Unrelated (a INTEGER);")
        .unwrap();
    let data = read(dir.path()).unwrap();
    assert_eq!(data.accounts.len(), 1);
    assert_eq!(data.accounts[0].name, "x@y.example");
    assert_eq!(data.folder_count, 0);
    assert_eq!(data.contacts.len(), 1);
    assert!(!data.notes.is_empty());
}

#[test]
fn garbage_database_file_is_a_note_not_a_panic() {
    let dir = TempDir::new().unwrap();
    std::fs::write(
        dir.path().join("messages.sqlite"),
        b"this is not sqlite at all",
    )
    .unwrap();
    let data = read(dir.path()).unwrap();
    assert!(data.accounts.is_empty());
    assert!(!data.notes.is_empty());
}

#[test]
fn empty_profile() {
    let dir = TempDir::new().unwrap();
    messages(dir.path());
    dictionary(dir.path());
    let data = read(dir.path()).unwrap();
    assert!(data.accounts.is_empty() && data.contacts.is_empty());
    assert_eq!(data.folder_count, 0);

    let store = Store::open_in_memory().unwrap();
    let p = preview(&data, &store).unwrap();
    assert!(p.found);
    assert_eq!((p.contact_count, p.blocked_count), (0, 0));
}

#[test]
fn no_spark_directory() {
    let dir = TempDir::new().unwrap();
    let missing = dir.path().join("gibt-es-nicht");
    assert!(read(&missing).is_err());
    let _ = locate();
}

#[test]
fn preview_detects_accounts_already_in_stoke() {
    let dir = normal_profile();
    let data = read(dir.path()).unwrap();
    let store = Store::open_in_memory().unwrap();
    let input = account_input(&data, 1).unwrap();
    let mut existing = input.clone();
    existing.email = "  Anna@Beispiel.example ".into();
    store.account_add(&existing).unwrap();

    let p = preview(&data, &store).unwrap();
    assert_eq!(p.accounts.len(), 3);
    let flags: Vec<(u32, bool)> = p
        .accounts
        .iter()
        .map(|a| (a.index, a.already_added))
        .collect();
    assert_eq!(flags, vec![(3, false), (1, true), (4, false)]);
    assert_eq!(p.folder_count, 6);
    assert_eq!(p.contact_count, 4);
    assert_eq!(p.blocked_count, 1);

    assert_eq!(input.imap.host, "imap.beispiel.example");
    assert!(account_input(&data, 9).is_none());
}

#[test]
fn imports_contacts_without_overwriting() {
    let dir = normal_profile();
    let data = read(dir.path()).unwrap();
    let store = Store::open_in_memory().unwrap();

    store
        .contact_create(
            &ContactInput {
                name: "Bertha (mein Name)".into(),
                email: "berta@beispiel.example".into(),
                company: None,
                phone: None,
            },
            Origin::User,
        )
        .unwrap();
    let nameless = store
        .contact_create(
            &ContactInput {
                name: String::new(),
                email: "claus@test.example".into(),
                company: None,
                phone: None,
            },
            Origin::User,
        )
        .unwrap();
    assert!(nameless.name.is_empty());

    let report = import_contacts(&store, &data).unwrap();
    assert_eq!(
        (
            report.created,
            report.updated,
            report.unchanged,
            report.blocked,
            report.failed
        ),
        (2, 1, 1, 1, 0)
    );

    let berta = store
        .contact_by_email("berta@beispiel.example")
        .unwrap()
        .unwrap();
    assert_eq!(berta.name, "Bertha (mein Name)");
    assert_eq!(
        store
            .contact_by_email("claus@test.example")
            .unwrap()
            .unwrap()
            .name,
        "Claus Test"
    );
    let spam = store
        .contact_by_email("spam@werbung.example")
        .unwrap()
        .unwrap();
    assert!(spam.blocked);
    assert_eq!(
        store
            .contacts_list(ContactFilter::Blocked, None)
            .unwrap()
            .len(),
        1
    );

    let again = import_contacts(&store, &data).unwrap();
    assert_eq!((again.created, again.updated, again.unchanged), (0, 0, 4));
}

#[test]
fn import_blocks_existing_but_never_unblocks() {
    let dir = normal_profile();
    let data = read(dir.path()).unwrap();
    let store = Store::open_in_memory().unwrap();
    for (email, blocked) in [
        ("spam@werbung.example", false),
        ("claus@test.example", true),
    ] {
        let c = store
            .contact_create(
                &ContactInput {
                    name: "X".into(),
                    email: email.into(),
                    company: None,
                    phone: None,
                },
                Origin::User,
            )
            .unwrap();
        store
            .contact_update(
                c.id,
                &ContactPatch {
                    blocked: Some(blocked),
                    ..Default::default()
                },
                Origin::User,
            )
            .unwrap();
    }
    let report = import_contacts(&store, &data).unwrap();
    assert_eq!(report.blocked, 1);
    assert!(
        store
            .contact_by_email("spam@werbung.example")
            .unwrap()
            .unwrap()
            .blocked
    );
    assert!(
        store
            .contact_by_email("claus@test.example")
            .unwrap()
            .unwrap()
            .blocked
    );
}

#[test]
fn addresses_differing_only_in_case_are_one_contact() {
    let dir = TempDir::new().unwrap();
    let m = messages(dir.path());
    m.execute_batch(
        "INSERT INTO contacts VALUES (1, 'Eva', 'Eva@Haus.example', NULL);
         INSERT INTO contacts VALUES (2, '', 'eva@haus.EXAMPLE', 5);",
    )
    .unwrap();
    let data = read(dir.path()).unwrap();
    assert_eq!(data.contacts.len(), 1);
    assert!(data.contacts[0].blocked);
    assert_eq!(data.contacts[0].name, "Eva");

    let store = Store::open_in_memory().unwrap();
    assert_eq!(import_contacts(&store, &data).unwrap().created, 1);
}

#[test]
fn reads_while_a_writer_holds_a_wal_database_open() {
    let dir = normal_profile();
    let live = Connection::open(dir.path().join("messages.sqlite")).unwrap();
    live.pragma_update(None, "journal_mode", "wal").unwrap();
    live.execute_batch("INSERT INTO contacts VALUES (9, 'Neu im WAL', 'wal@neu.example', NULL);")
        .unwrap();
    let data = read(dir.path()).unwrap();
    assert!(data.contacts.iter().any(|c| c.email == "wal@neu.example"));
    drop(live);
}
