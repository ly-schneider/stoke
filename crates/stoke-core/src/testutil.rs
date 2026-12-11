//! Fixtures for unit tests. All addresses are fictional (example.org/.net/.com).

use crate::ingest::IncomingMessage;
use crate::types::*;
use crate::{FolderInput, Store};

pub fn store() -> Store {
    Store::open_in_memory().unwrap()
}

pub fn account_input(email: &str) -> AccountInput {
    let server = |host: &str, port: u16| ServerConfig {
        host: host.into(),
        port,
        security: Security::Tls,
        username: email.into(),
    };
    AccountInput {
        name: "Test".into(),
        email: email.into(),
        display_name: "Test Konto".into(),
        imap: server("imap.example.org", 993),
        smtp: server("smtp.example.org", 465),
    }
}

pub fn folder_input(path: &str, role: FolderRole) -> FolderInput {
    FolderInput {
        path: path.into(),
        name: path.rsplit('/').next().unwrap_or(path).into(),
        parent_path: path.rsplit_once('/').map(|(p, _)| p.to_owned()),
        delimiter: Some("/".into()),
        role,
        sort_order: 0,
    }
}

#[derive(Debug, Clone, Copy)]
pub struct TestAccount {
    pub id: Id,
    pub inbox: Id,
    pub archive: Id,
    pub sent: Id,
    pub drafts: Id,
    pub spam: Id,
    pub trash: Id,
    /// A custom folder named "Projekte".
    pub custom: Id,
}

pub fn add_account(store: &Store, email: &str) -> TestAccount {
    let a = store.account_add(&account_input(email)).unwrap();
    let folders = store
        .folders_sync(
            a.id,
            &[
                folder_input("INBOX", FolderRole::Inbox),
                folder_input("Archive", FolderRole::Archive),
                folder_input("Sent", FolderRole::Sent),
                folder_input("Drafts", FolderRole::Drafts),
                folder_input("Junk", FolderRole::Spam),
                folder_input("Trash", FolderRole::Trash),
                folder_input("Projekte", FolderRole::Custom),
            ],
        )
        .unwrap();
    let by = |path: &str| folders.iter().find(|f| f.path == path).unwrap().id;
    TestAccount {
        id: a.id,
        inbox: by("INBOX"),
        archive: by("Archive"),
        sent: by("Sent"),
        drafts: by("Drafts"),
        spam: by("Junk"),
        trash: by("Trash"),
        custom: by("Projekte"),
    }
}

/// A store with one account `acc@example.org` and the usual folders.
pub fn store_with_account() -> (Store, TestAccount) {
    let s = store();
    let acc = add_account(&s, "acc@example.org");
    (s, acc)
}

pub fn msg(uid: u32, subject: &str, from: &str, date: i64) -> IncomingMessage {
    let local = from.split('@').next().unwrap_or(from);
    let mut name = local.replace(['.', '_'], " ");
    if let Some(first) = name.get(..1) {
        name = first.to_uppercase() + &name[1..];
    }
    IncomingMessage {
        uid,
        date,
        subject: subject.into(),
        from: Address::new(Some(&name), from),
        to: vec![Address::new(None, "acc@example.org")],
        snippet: Some(format!("Text zu {subject}")),
        ..Default::default()
    }
}

pub trait MsgExt {
    fn with_id(self, message_id: &str) -> Self;
    fn reply_to_ids(self, in_reply_to: &str, references: &[&str]) -> Self;
}

impl MsgExt for IncomingMessage {
    fn with_id(mut self, message_id: &str) -> Self {
        self.headers.message_id = Some(format!("<{message_id}>"));
        self
    }

    fn reply_to_ids(mut self, in_reply_to: &str, references: &[&str]) -> Self {
        self.headers.in_reply_to = Some(format!("<{in_reply_to}>"));
        if !references.is_empty() {
            self.headers.references = Some(
                references
                    .iter()
                    .map(|r| format!("<{r}>"))
                    .collect::<Vec<_>>()
                    .join(" "),
            );
        }
        self
    }
}
