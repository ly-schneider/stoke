//! The IMAP session behind a small trait, so the sync algorithm runs against the real server
//! (`real`) and against an in-memory mailbox in tests (`fake`).

use std::collections::HashSet;
use std::future::Future;
use std::time::Duration;

use stoke_core::ImapFlag;
use stoke_core::types::{MessageFlags, ServerConfig, UnixMs};
use tokio_util::sync::CancellationToken;

use crate::error::Result;
use crate::secrets::Secret;

#[cfg(test)]
pub(crate) mod fake;
pub mod real;

/// Capabilities the server advertised after login, uppercased.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Capabilities(HashSet<String>);

impl Capabilities {
    pub fn new<I, S>(caps: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        Capabilities(
            caps.into_iter()
                .map(|c| c.as_ref().to_ascii_uppercase())
                .collect(),
        )
    }

    pub fn has(&self, cap: &str) -> bool {
        self.0.contains(&cap.to_ascii_uppercase())
    }

    pub fn idle(&self) -> bool {
        self.has("IDLE")
    }

    /// QRESYNC implies CONDSTORE (RFC 7162).
    pub fn condstore(&self) -> bool {
        self.has("CONDSTORE") || self.has("QRESYNC")
    }

    pub fn uidplus(&self) -> bool {
        self.has("UIDPLUS")
    }

    pub fn uid_expunge(&self) -> bool {
        self.uidplus() || self.has("IMAP4REV2")
    }

    pub fn move_command(&self) -> bool {
        self.has("MOVE")
    }
}

/// One mailbox from LIST. `attributes` are lowercased (`\noselect`, `\sent`, ...).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteFolder {
    /// Raw path as the server knows it (modified UTF-7).
    pub path: String,
    pub delimiter: Option<String>,
    pub attributes: Vec<String>,
}

impl RemoteFolder {
    pub fn has_attribute(&self, attr: &str) -> bool {
        self.attributes.iter().any(|a| a.eq_ignore_ascii_case(attr))
    }

    pub fn selectable(&self) -> bool {
        !self.has_attribute("\\noselect") && !self.has_attribute("\\nonexistent")
    }
}

/// The result of SELECT.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MailboxStatus {
    pub uidvalidity: u32,
    pub uidnext: Option<u32>,
    pub exists: u32,
    pub highestmodseq: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Search {
    /// Every message.
    All,
    /// Every message not flagged `\Deleted`. Not used by the sync: Apache James leaves out
    /// messages here that are not deleted at all.
    Undeleted,
    /// UIDs from this one upwards (`UID n:*`; the server may also return the highest UID).
    UidFrom(u32),
    /// Messages whose Message-ID header contains this id (without angle brackets).
    MessageId(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlagScope {
    All,
    Uids(Vec<u32>),
}

/// Flags of one message as the server reports them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlagState {
    pub uid: u32,
    pub flags: MessageFlags,
    pub deleted: bool,
    pub modseq: Option<u64>,
}

/// One leaf of a message's MIME tree, as BODYSTRUCTURE describes it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PartInfo {
    /// IMAP section ("1", "2.1").
    pub section: String,
    /// Lowercase `type/subtype`.
    pub mime: String,
    /// Content-Type parameters as sent (names lowercase, values undecoded).
    pub params: Vec<(String, String)>,
    pub content_id: Option<String>,
    /// Lowercase disposition (`attachment`, `inline`), if any.
    pub disposition: Option<String>,
    pub disposition_params: Vec<(String, String)>,
    /// Lowercase Content-Transfer-Encoding.
    pub encoding: String,
    /// Encoded size in bytes.
    pub octets: u32,
}

/// What the sync fetches for a new message: flags, dates, size, the header fields the store
/// keeps, and the MIME structure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchedEnvelope {
    pub uid: u32,
    pub flags: MessageFlags,
    pub deleted: bool,
    pub modseq: Option<u64>,
    pub internal_date: Option<UnixMs>,
    pub size: Option<u32>,
    pub header: Vec<u8>,
    /// `None` when the server sent no BODYSTRUCTURE.
    pub parts: Option<Vec<PartInfo>>,
}

/// A body section with its MIME header (`BODY[n.MIME]` and `BODY[n]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub header: Vec<u8>,
    pub body: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdleEvent {
    /// The server reported a change in the selected mailbox.
    Changed,
    /// Nothing happened within the timeout.
    Timeout,
    /// The stop token was cancelled.
    Stopped,
}

/// Header fields fetched with every new message.
pub const HEADER_FIELDS: &str = "DATE FROM SENDER TO CC BCC REPLY-TO SUBJECT MESSAGE-ID \
     IN-REPLY-TO REFERENCES LIST-ID LIST-UNSUBSCRIBE LIST-UNSUBSCRIBE-POST \
     AUTHENTICATION-RESULTS AUTO-SUBMITTED PRECEDENCE CONTENT-TYPE";

/// An authenticated IMAP connection. Message commands act on the selected mailbox.
pub trait ImapSession: Send + 'static {
    fn capabilities(&self) -> &Capabilities;

    /// Path of the selected mailbox, if any.
    fn selected(&self) -> Option<&str>;

    fn list_folders(&mut self) -> impl Future<Output = Result<Vec<RemoteFolder>>> + Send;

    /// SELECT, with CONDSTORE when the server has it.
    fn select(&mut self, path: &str) -> impl Future<Output = Result<MailboxStatus>> + Send;

    /// Matching UIDs, ascending.
    fn search(&mut self, query: &Search) -> impl Future<Output = Result<Vec<u32>>> + Send;

    fn fetch_envelopes(
        &mut self,
        uids: &[u32],
    ) -> impl Future<Output = Result<Vec<FetchedEnvelope>>> + Send;

    fn fetch_flags(
        &mut self,
        scope: &FlagScope,
        changed_since: Option<u64>,
    ) -> impl Future<Output = Result<Vec<FlagState>>> + Send;

    /// The whole raw message (`BODY.PEEK[]`), or `None` when the UID is gone.
    fn fetch_message(&mut self, uid: u32) -> impl Future<Output = Result<Option<Vec<u8>>>> + Send;

    /// The MIME headers (`BODY.PEEK[n.MIME]`) of these sections, as (section, header).
    /// Used to read file names that the server mangled in BODYSTRUCTURE.
    fn fetch_part_headers(
        &mut self,
        uid: u32,
        sections: &[String],
    ) -> impl Future<Output = Result<Vec<(String, Vec<u8>)>>> + Send {
        let _ = (uid, sections);
        async { Ok(Vec::new()) }
    }

    /// One body section with its MIME header, or `None` when the server returned nothing.
    fn fetch_section(
        &mut self,
        uid: u32,
        section: &str,
    ) -> impl Future<Output = Result<Option<Section>>> + Send;

    fn store_flags(
        &mut self,
        uids: &[u32],
        add: &[ImapFlag],
        remove: &[ImapFlag],
    ) -> impl Future<Output = Result<()>> + Send;

    /// UID MOVE. Returns (old UID, new UID) pairs when the server reports COPYUID.
    fn move_messages(
        &mut self,
        uids: &[u32],
        target: &str,
    ) -> impl Future<Output = Result<Vec<(u32, u32)>>> + Send;

    /// UID COPY. Returns (old UID, new UID) pairs when the server reports COPYUID.
    fn copy_messages(
        &mut self,
        uids: &[u32],
        target: &str,
    ) -> impl Future<Output = Result<Vec<(u32, u32)>>> + Send;

    /// Removes only these UIDs flagged `\Deleted`; requires UIDPLUS or IMAP4rev2.
    fn expunge(&mut self, uids: &[u32]) -> impl Future<Output = Result<()>> + Send;

    /// APPEND. Returns the new UID when the server reports APPENDUID.
    fn append(
        &mut self,
        path: &str,
        flags: &[ImapFlag],
        content: &[u8],
    ) -> impl Future<Output = Result<Option<u32>>> + Send;

    /// IDLE on the selected mailbox until something changes, the timeout passes or `stop`
    /// is cancelled.
    fn idle(
        &mut self,
        timeout: Duration,
        stop: CancellationToken,
    ) -> impl Future<Output = Result<IdleEvent>> + Send;

    fn noop(&mut self) -> impl Future<Output = Result<()>> + Send;

    /// Best effort; errors are ignored.
    fn logout(&mut self) -> impl Future<Output = ()> + Send;
}

/// Opens authenticated sessions.
pub trait Connector: Send + Sync + 'static {
    type Session: ImapSession;

    fn connect(
        &self,
        server: &ServerConfig,
        password: &Secret,
    ) -> impl Future<Output = Result<Self::Session>> + Send;
}

/// Compresses UIDs into an IMAP sequence set ("1:3,7,9:10").
pub(crate) fn uid_set(uids: &[u32]) -> String {
    let mut sorted: Vec<u32> = uids.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    let mut out = String::new();
    let mut i = 0;
    while i < sorted.len() {
        let start = sorted[i];
        let mut end = start;
        while i + 1 < sorted.len() && sorted[i + 1] == end + 1 {
            i += 1;
            end = sorted[i];
        }
        if !out.is_empty() {
            out.push(',');
        }
        if start == end {
            out.push_str(&start.to_string());
        } else {
            out.push_str(&format!("{start}:{end}"));
        }
        i += 1;
    }
    out
}

/// Quotes a string for an IMAP command.
pub(crate) fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

pub(crate) fn flag_list(flags: &[ImapFlag]) -> String {
    let names: Vec<&str> = flags.iter().map(|f| f.imap_name()).collect();
    format!("({})", names.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uid_sets_are_compressed() {
        assert_eq!(uid_set(&[5, 1, 2, 3, 9, 10, 7, 3]), "1:3,5,7,9:10");
        assert_eq!(uid_set(&[42]), "42");
        assert_eq!(uid_set(&[]), "");
    }

    #[test]
    fn quoting_and_flags() {
        assert_eq!(quote("Entw&APw-rfe"), "\"Entw&APw-rfe\"");
        assert_eq!(quote("a\"b\\c"), "\"a\\\"b\\\\c\"");
        assert_eq!(
            flag_list(&[ImapFlag::Seen, ImapFlag::Draft]),
            "(\\Seen \\Draft)"
        );
    }

    #[test]
    fn capabilities_are_case_insensitive() {
        let c = Capabilities::new(["IMAP4rev1", "idle", "QRESYNC", "uidplus"]);
        assert!(c.idle() && c.condstore() && c.uidplus());
        assert!(!c.move_command());
    }
}
