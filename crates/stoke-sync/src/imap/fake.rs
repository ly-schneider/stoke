//! An in-memory IMAP server for tests, with switchable capabilities and failure injection.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use stoke_core::ImapFlag;
use stoke_core::types::{MessageFlags, ServerConfig};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use super::{
    Capabilities, Connector, FetchedEnvelope, FlagScope, FlagState, IdleEvent, ImapSession,
    MailboxStatus, RemoteFolder, Search, Section,
};
use crate::error::{Error, Result, Server};
use crate::mime::parse::{part_filename, parts_from_message, raw_section};
use crate::secrets::Secret;

pub(crate) const PASSWORD: &str = "geheim";

#[derive(Debug, Clone)]
pub(crate) struct FakeMessage {
    pub raw: Vec<u8>,
    pub flags: MessageFlags,
    pub deleted: bool,
    pub modseq: u64,
    pub internal_date: i64,
}

#[derive(Debug, Clone)]
pub(crate) struct FakeFolder {
    pub attributes: Vec<String>,
    pub uidvalidity: u32,
    pub uidnext: u32,
    pub messages: BTreeMap<u32, FakeMessage>,
}

#[derive(Debug)]
pub(crate) struct State {
    pub caps: Vec<String>,
    pub folders: BTreeMap<String, FakeFolder>,
    pub modseq: u64,
    pub offline: bool,
    /// Successful envelope fetches before the connection drops (once).
    pub fail_fetch_after: Option<usize>,
    pub fetch_calls: usize,
    pub connects: usize,
    pub log: Vec<String>,
    /// Folders whose SELECT fails with a server error.
    pub broken: Vec<String>,
    /// BODYSTRUCTURE file names decoded and stripped to ASCII, as Apache James does.
    pub mangle_names: bool,
    /// UIDs that SEARCH does not see yet, like a search index that trails the mailbox.
    pub hidden_from_search: Vec<u32>,
}

/// Shared by all sessions of one fake account.
#[derive(Clone)]
pub(crate) struct FakeServer {
    state: Arc<Mutex<State>>,
    changed: Arc<Notify>,
}

pub(crate) const ALL_CAPS: &[&str] = &[
    "IMAP4rev1",
    "IDLE",
    "CONDSTORE",
    "UIDPLUS",
    "MOVE",
    "SPECIAL-USE",
];

impl FakeServer {
    pub fn new(caps: &[&str]) -> Self {
        let server = FakeServer {
            state: Arc::new(Mutex::new(State {
                caps: caps.iter().map(|c| c.to_string()).collect(),
                folders: BTreeMap::new(),
                modseq: 1,
                offline: false,
                fail_fetch_after: None,
                fetch_calls: 0,
                connects: 0,
                log: Vec::new(),
                broken: Vec::new(),
                mangle_names: false,
                hidden_from_search: Vec::new(),
            })),
            changed: Arc::new(Notify::new()),
        };
        server.add_folder("INBOX", &[]);
        server.add_folder("Archiv", &["\\Archive"]);
        server.add_folder("Entw&APw-rfe", &["\\Drafts"]);
        server.add_folder("Gesendet", &["\\Sent"]);
        server.add_folder("Papierkorb", &["\\Trash"]);
        server.add_folder("Spam", &["\\Junk"]);
        server.add_folder("Projekte", &[]);
        server
    }

    pub fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn add_folder(&self, path: &str, attrs: &[&str]) {
        self.state().folders.insert(
            path.to_owned(),
            FakeFolder {
                attributes: attrs.iter().map(|a| a.to_lowercase()).collect(),
                uidvalidity: 1000,
                uidnext: 1,
                messages: BTreeMap::new(),
            },
        );
    }

    /// Delivers a message and returns its UID.
    pub fn deliver(&self, path: &str, raw: &str) -> u32 {
        let uid = {
            let mut st = self.state();
            st.modseq += 1;
            let modseq = st.modseq;
            insert(
                &mut st,
                path,
                raw.as_bytes().to_vec(),
                MessageFlags::default(),
                modseq,
            )
        };
        self.changed.notify_waiters();
        uid
    }

    pub fn set_flags(&self, path: &str, uid: u32, f: impl FnOnce(&mut MessageFlags)) {
        let mut st = self.state();
        st.modseq += 1;
        let modseq = st.modseq;
        if let Some(m) = st
            .folders
            .get_mut(path)
            .and_then(|fo| fo.messages.get_mut(&uid))
        {
            f(&mut m.flags);
            m.modseq = modseq;
        }
    }

    pub fn set_deleted(&self, path: &str, uid: u32, deleted: bool) {
        if let Some(message) = self
            .state()
            .folders
            .get_mut(path)
            .and_then(|folder| folder.messages.get_mut(&uid))
        {
            message.deleted = deleted;
        }
    }

    pub fn expunge_uid(&self, path: &str, uid: u32) {
        if let Some(fo) = self.state().folders.get_mut(path) {
            fo.messages.remove(&uid);
        }
    }

    /// New UIDVALIDITY, messages renumbered from 1.
    pub fn renumber(&self, path: &str) {
        let mut st = self.state();
        if let Some(fo) = st.folders.get_mut(path) {
            fo.uidvalidity += 1;
            let old = std::mem::take(&mut fo.messages);
            fo.uidnext = 1;
            for (_, m) in old {
                fo.messages.insert(fo.uidnext, m);
                fo.uidnext += 1;
            }
        }
    }

    /// Messages renumbered from 1 under the same UIDVALIDITY, as a server that does not
    /// change it when a folder is deleted and recreated.
    pub fn renumber_keeping_uidvalidity(&self, path: &str) {
        let mut st = self.state();
        if let Some(fo) = st.folders.get_mut(path) {
            let old = std::mem::take(&mut fo.messages);
            fo.uidnext = 1;
            for (_, m) in old {
                fo.messages.insert(fo.uidnext, m);
                fo.uidnext += 1;
            }
        }
    }

    pub fn uids(&self, path: &str) -> Vec<u32> {
        self.state()
            .folders
            .get(path)
            .map(|f| f.messages.keys().copied().collect())
            .unwrap_or_default()
    }

    pub fn message(&self, path: &str, uid: u32) -> Option<FakeMessage> {
        self.state().folders.get(path)?.messages.get(&uid).cloned()
    }

    pub fn log(&self) -> Vec<String> {
        self.state().log.clone()
    }
}

fn insert(st: &mut State, path: &str, raw: Vec<u8>, flags: MessageFlags, modseq: u64) -> u32 {
    let Some(fo) = st.folders.get_mut(path) else {
        return 0;
    };
    let uid = fo.uidnext;
    fo.uidnext += 1;
    fo.messages.insert(
        uid,
        FakeMessage {
            raw,
            flags,
            deleted: false,
            modseq,
            internal_date: 1_767_225_600_000 + i64::from(uid) * 60_000,
        },
    );
    uid
}

pub(crate) struct FakeConnector(pub FakeServer);

impl Connector for FakeConnector {
    type Session = FakeSession;

    async fn connect(&self, server: &ServerConfig, password: &Secret) -> Result<FakeSession> {
        let mut st = self.0.state();
        if st.offline {
            return Err(Error::Connect {
                host: server.host.clone(),
                port: server.port,
            });
        }
        if password.expose() != PASSWORD {
            return Err(Error::Auth(Server::Imap));
        }
        st.connects += 1;
        Ok(FakeSession {
            server: self.0.clone(),
            caps: Capabilities::new(&st.caps),
            selected: None,
            dead: false,
        })
    }
}

pub(crate) struct FakeSession {
    server: FakeServer,
    caps: Capabilities,
    selected: Option<String>,
    dead: bool,
}

impl FakeSession {
    fn live(&self) -> Result<MutexGuard<'_, State>> {
        let st = self.server.state();
        if self.dead || st.offline {
            return Err(Error::ConnectionLost);
        }
        Ok(st)
    }

    fn path(&self) -> Result<String> {
        self.selected
            .clone()
            .ok_or_else(|| Error::Protocol("No mailbox selected".into()))
    }
}

fn flag_names(flags: &[ImapFlag], m: &mut FakeMessage, on: bool) {
    for f in flags {
        match f {
            ImapFlag::Seen => m.flags.seen = on,
            ImapFlag::Flagged => m.flags.starred = on,
            ImapFlag::Answered => m.flags.answered = on,
            ImapFlag::Draft => m.flags.draft = on,
            ImapFlag::Deleted => m.deleted = on,
        }
    }
}

fn header_block(raw: &[u8]) -> Vec<u8> {
    let end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|p| p + 4)
        .or_else(|| raw.windows(2).position(|w| w == b"\n\n").map(|p| p + 2))
        .unwrap_or(raw.len());
    raw[..end].to_vec()
}

impl ImapSession for FakeSession {
    fn capabilities(&self) -> &Capabilities {
        &self.caps
    }

    fn selected(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    async fn list_folders(&mut self) -> Result<Vec<RemoteFolder>> {
        let st = self.live()?;
        Ok(st
            .folders
            .iter()
            .map(|(path, f)| RemoteFolder {
                path: path.clone(),
                delimiter: Some("/".into()),
                attributes: f.attributes.clone(),
            })
            .collect())
    }

    async fn select(&mut self, path: &str) -> Result<MailboxStatus> {
        self.selected = None;
        let condstore = self.caps.condstore();
        let status = {
            let st = self.live()?;
            if st.broken.iter().any(|b| b == path) {
                return Err(Error::Unavailable(format!("[UNAVAILABLE] {path}")));
            }
            let f = st
                .folders
                .get(path)
                .ok_or_else(|| Error::Rejected(format!("Mailbox doesn't exist: {path}")))?;
            MailboxStatus {
                uidvalidity: f.uidvalidity,
                uidnext: Some(f.uidnext),
                exists: u32::try_from(f.messages.len()).unwrap_or(u32::MAX),
                highestmodseq: condstore.then_some(st.modseq),
            }
        };
        self.selected = Some(path.to_owned());
        Ok(status)
    }

    async fn search(&mut self, query: &Search) -> Result<Vec<u32>> {
        let path = self.path()?;
        let st = self.live()?;
        let msgs = &st.folders[&path].messages;
        let hidden = &st.hidden_from_search;
        let found: Vec<u32> = match query {
            Search::All => msgs.keys().copied().collect(),
            Search::Undeleted => msgs
                .iter()
                .filter(|(_, m)| !m.deleted)
                .map(|(u, _)| *u)
                .collect(),
            Search::UidFrom(n) => {
                let above: Vec<u32> = msgs.keys().copied().filter(|u| u >= n).collect();
                if above.is_empty() {
                    msgs.keys().last().copied().into_iter().collect()
                } else {
                    above
                }
            }
            Search::MessageId(id) => msgs
                .iter()
                .filter(|(_, m)| {
                    String::from_utf8_lossy(&header_block(&m.raw)).contains(id.as_str())
                })
                .map(|(u, _)| *u)
                .collect(),
        };
        Ok(found.into_iter().filter(|u| !hidden.contains(u)).collect())
    }

    async fn fetch_envelopes(&mut self, uids: &[u32]) -> Result<Vec<FetchedEnvelope>> {
        let path = self.path()?;
        let condstore = self.caps.condstore();
        let mut st = self.live()?;
        st.fetch_calls += 1;
        if let Some(limit) = st.fail_fetch_after
            && st.fetch_calls > limit
        {
            st.fail_fetch_after = None;
            drop(st);
            self.dead = true;
            return Err(Error::ConnectionLost);
        }
        let mangle = st.mangle_names;
        let msgs = &st.folders[&path].messages;
        Ok(uids
            .iter()
            .filter_map(|u| msgs.get(u).map(|m| (*u, m)))
            .map(|(uid, m)| {
                let mut parts = parts_from_message(&m.raw);
                if mangle {
                    for p in &mut parts {
                        if let Some(name) = part_filename(p).filter(|n| !n.is_ascii()) {
                            let ascii: String = name
                                .chars()
                                .map(|c| if c.is_ascii() { c } else { '?' })
                                .collect();
                            p.params.retain(|(k, _)| !k.starts_with("name"));
                            p.disposition_params = vec![("filename".into(), ascii)];
                        }
                    }
                }
                FetchedEnvelope {
                    uid,
                    flags: m.flags,
                    deleted: m.deleted,
                    modseq: condstore.then_some(m.modseq),
                    internal_date: Some(m.internal_date),
                    size: u32::try_from(m.raw.len()).ok(),
                    header: header_block(&m.raw),
                    parts: Some(parts),
                }
            })
            .collect())
    }

    async fn fetch_flags(
        &mut self,
        scope: &FlagScope,
        changed_since: Option<u64>,
    ) -> Result<Vec<FlagState>> {
        let path = self.path()?;
        let st = self.live()?;
        let msgs = &st.folders[&path].messages;
        Ok(msgs
            .iter()
            .filter(|(u, _)| match scope {
                FlagScope::All => true,
                FlagScope::Uids(list) => list.contains(u),
            })
            .filter(|(_, m)| changed_since.is_none_or(|c| m.modseq > c))
            .map(|(u, m)| FlagState {
                uid: *u,
                flags: m.flags,
                deleted: m.deleted,
                modseq: Some(m.modseq),
            })
            .collect())
    }

    async fn fetch_message(&mut self, uid: u32) -> Result<Option<Vec<u8>>> {
        let path = self.path()?;
        let st = self.live()?;
        Ok(st.folders[&path].messages.get(&uid).map(|m| m.raw.clone()))
    }

    async fn fetch_part_headers(
        &mut self,
        uid: u32,
        sections: &[String],
    ) -> Result<Vec<(String, Vec<u8>)>> {
        let path = self.path()?;
        let mut st = self.live()?;
        st.log.push(format!("PART HEADERS {uid} {sections:?}"));
        let Some(m) = st.folders[&path].messages.get(&uid) else {
            return Ok(Vec::new());
        };
        Ok(sections
            .iter()
            .filter_map(|s| raw_section(&m.raw, s).map(|(h, _)| (s.clone(), h)))
            .collect())
    }

    async fn fetch_section(&mut self, uid: u32, section: &str) -> Result<Option<Section>> {
        let path = self.path()?;
        let mut st = self.live()?;
        st.log.push(format!("SECTION {uid} {section}"));
        let Some(m) = st.folders[&path].messages.get(&uid) else {
            return Ok(None);
        };
        Ok(raw_section(&m.raw, section).map(|(header, body)| Section { header, body }))
    }

    async fn store_flags(
        &mut self,
        uids: &[u32],
        add: &[ImapFlag],
        remove: &[ImapFlag],
    ) -> Result<()> {
        let path = self.path()?;
        let mut st = self.live()?;
        st.modseq += 1;
        let modseq = st.modseq;
        st.log
            .push(format!("STORE {path} {uids:?} +{add:?} -{remove:?}"));
        let folder = st.folders.get_mut(&path).ok_or(Error::ConnectionLost)?;
        for u in uids {
            if let Some(m) = folder.messages.get_mut(u) {
                flag_names(add, m, true);
                flag_names(remove, m, false);
                m.modseq = modseq;
            }
        }
        Ok(())
    }

    async fn move_messages(&mut self, uids: &[u32], target: &str) -> Result<Vec<(u32, u32)>> {
        if !self.caps.move_command() {
            return Err(Error::Protocol("Unknown command MOVE".into()));
        }
        let pairs = self.copy_messages(uids, target).await?;
        let path = self.path()?;
        let mut st = self.live()?;
        st.log.push(format!("MOVE {path} {uids:?} -> {target}"));
        let folder = st.folders.get_mut(&path).ok_or(Error::ConnectionLost)?;
        for u in uids {
            folder.messages.remove(u);
        }
        Ok(pairs)
    }

    async fn copy_messages(&mut self, uids: &[u32], target: &str) -> Result<Vec<(u32, u32)>> {
        let path = self.path()?;
        let uidplus = self.caps.uidplus();
        let mut st = self.live()?;
        if !st.folders.contains_key(target) {
            return Err(Error::Rejected(format!("[TRYCREATE] {target}")));
        }
        st.log.push(format!("COPY {path} {uids:?} -> {target}"));
        let mut pairs = Vec::new();
        for u in uids {
            let Some(m) = st.folders[&path].messages.get(u).cloned() else {
                continue;
            };
            st.modseq += 1;
            let modseq = st.modseq;
            let new = insert(&mut st, target, m.raw, m.flags, modseq);
            pairs.push((*u, new));
        }
        Ok(if uidplus { pairs } else { Vec::new() })
    }

    async fn expunge(&mut self, uids: &[u32]) -> Result<()> {
        let path = self.path()?;
        if !self.caps.uid_expunge() {
            return Err(Error::Invalid(
                "Dieser IMAP-Server unterstützt kein gezieltes endgültiges Löschen.".into(),
            ));
        }
        let mut st = self.live()?;
        st.log.push(format!("UID EXPUNGE {path} {uids:?}"));
        let folder = st.folders.get_mut(&path).ok_or(Error::ConnectionLost)?;
        folder
            .messages
            .retain(|u, m| !(m.deleted && uids.contains(u)));
        Ok(())
    }

    async fn append(
        &mut self,
        path: &str,
        flags: &[ImapFlag],
        content: &[u8],
    ) -> Result<Option<u32>> {
        let uidplus = self.caps.uidplus();
        let mut st = self.live()?;
        if !st.folders.contains_key(path) {
            return Err(Error::Rejected(format!("[TRYCREATE] {path}")));
        }
        st.log.push(format!("APPEND {path}"));
        st.modseq += 1;
        let modseq = st.modseq;
        let mut m = FakeMessage {
            raw: content.to_vec(),
            flags: MessageFlags::default(),
            deleted: false,
            modseq,
            internal_date: 0,
        };
        flag_names(flags, &mut m, true);
        let uid = insert(&mut st, path, m.raw, m.flags, modseq);
        Ok(uidplus.then_some(uid))
    }

    async fn idle(&mut self, timeout: Duration, stop: CancellationToken) -> Result<IdleEvent> {
        drop(self.live()?);
        let changed = Arc::clone(&self.server.changed);
        tokio::select! {
            _ = changed.notified() => Ok(IdleEvent::Changed),
            _ = stop.cancelled() => Ok(IdleEvent::Stopped),
            _ = tokio::time::sleep(timeout) => Ok(IdleEvent::Timeout),
        }
    }

    async fn noop(&mut self) -> Result<()> {
        self.live().map(|_| ())
    }

    async fn logout(&mut self) {
        self.dead = true;
    }
}
