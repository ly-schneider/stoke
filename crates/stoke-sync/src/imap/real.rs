//! The IMAP session on a real server: async-imap over TCP with rustls (implicit TLS or
//! STARTTLS), certificates checked against the macOS trust store.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use async_imap::extensions::idle::IdleResponse;
use async_imap::imap_proto::rfc4315::UidSetMember;
use async_imap::imap_proto::{
    AttributeValue, BodyStructure, ContentEncoding, MailboxDatum, MessageSection, NameAttribute,
    Outcome, Response, ResponseCode, SectionPath, Status,
};
use rustls::pki_types::ServerName;
use rustls_platform_verifier::BuilderVerifierExt;
use stoke_core::ImapFlag;
use stoke_core::types::{MessageFlags, Security, ServerConfig};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
use tokio_util::sync::CancellationToken;

use super::{
    Capabilities, Connector, FetchedEnvelope, FlagScope, FlagState, HEADER_FIELDS, IdleEvent,
    ImapSession, MailboxStatus, PartInfo, RemoteFolder, Search, Section, flag_list, quote, uid_set,
};
use crate::error::{Error, Result, Server};
use crate::secrets::Secret;

pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const COMMAND_TIMEOUT: Duration = Duration::from_secs(60);
/// For commands whose answer grows with the mailbox (SEARCH, batch FETCH, APPEND).
const LONG_TIMEOUT: Duration = Duration::from_secs(180);
const CHUNK: usize = 500;

/// TCP, or TLS over TCP.
pub enum Stream {
    Plain(TcpStream),
    Tls(Box<TlsStream<TcpStream>>),
}

impl fmt::Debug for Stream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Stream::Plain(_) => f.write_str("Stream::Plain"),
            Stream::Tls(_) => f.write_str("Stream::Tls"),
        }
    }
}

impl AsyncRead for Stream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Stream::Plain(s) => Pin::new(s).poll_read(cx, buf),
            Stream::Tls(s) => Pin::new(s.as_mut()).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for Stream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Stream::Plain(s) => Pin::new(s).poll_write(cx, buf),
            Stream::Tls(s) => Pin::new(s.as_mut()).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Stream::Plain(s) => Pin::new(s).poll_flush(cx),
            Stream::Tls(s) => Pin::new(s.as_mut()).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Stream::Plain(s) => Pin::new(s).poll_shutdown(cx),
            Stream::Tls(s) => Pin::new(s.as_mut()).poll_shutdown(cx),
        }
    }
}

type Session = async_imap::Session<Stream>;

pub(crate) fn tls_config() -> Result<Arc<rustls::ClientConfig>> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(Error::internal)?
        .with_platform_verifier()
        .map_err(Error::internal)?
        .with_no_client_auth();
    Ok(Arc::new(config))
}

pub(crate) async fn tcp_connect(host: &str, port: u16) -> Result<TcpStream> {
    let addrs: Vec<SocketAddr> =
        match tokio::time::timeout(CONNECT_TIMEOUT, tokio::net::lookup_host((host, port))).await {
            Ok(Ok(addrs)) => addrs.collect(),
            Ok(Err(_)) => Vec::new(),
            Err(_) => return Err(Error::Timeout),
        };
    if addrs.is_empty() {
        return Err(Error::Dns { host: host.into() });
    }
    for addr in addrs {
        if let Ok(Ok(stream)) =
            tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(addr)).await
        {
            stream.set_nodelay(true).ok();
            return Ok(stream);
        }
    }
    Err(Error::Connect {
        host: host.into(),
        port,
    })
}

async fn tls_wrap(host: &str, tcp: TcpStream) -> Result<TlsStream<TcpStream>> {
    let name =
        ServerName::try_from(host.to_owned()).map_err(|_| Error::Dns { host: host.into() })?;
    let connector = TlsConnector::from(tls_config()?);
    match tokio::time::timeout(CONNECT_TIMEOUT, connector.connect(name, tcp)).await {
        Ok(Ok(s)) => Ok(s),
        Ok(Err(_)) => Err(Error::Tls { host: host.into() }),
        Err(_) => Err(Error::Timeout),
    }
}

async fn imap<T>(
    limit: Duration,
    fut: impl Future<Output = async_imap::error::Result<T>>,
) -> Result<T> {
    match tokio::time::timeout(limit, fut).await {
        Ok(r) => r.map_err(Error::from_imap),
        Err(_) => Err(Error::Timeout),
    }
}

async fn read_greeting<T>(client: &mut async_imap::Client<T>) -> Result<()>
where
    T: AsyncRead + AsyncWrite + Unpin + fmt::Debug + Send,
{
    let resp = match tokio::time::timeout(CONNECT_TIMEOUT, client.read_response()).await {
        Ok(Ok(Some(r))) => r,
        Ok(Ok(None)) => return Err(Error::ConnectionLost),
        Ok(Err(e)) => return Err(Error::from_io(&e)),
        Err(_) => return Err(Error::Timeout),
    };
    match resp.parsed() {
        Response::Data {
            status: Status::Ok | Status::PreAuth,
            ..
        } => Ok(()),
        Response::Data { outcome, .. } => Err(Error::Unavailable(
            outcome.information.as_deref().unwrap_or("").to_owned(),
        )),
        _ => Err(Error::Protocol("Unerwartete Begrüssung".into())),
    }
}

fn capability_name(c: &async_imap::imap_proto::Capability<'_>) -> String {
    use async_imap::imap_proto::Capability;
    match c {
        Capability::Imap4rev1 => "IMAP4REV1".to_owned(),
        Capability::Auth(a) => format!("AUTH={a}"),
        Capability::Atom(a) => a.to_string(),
    }
}

fn from_async_imap(caps: &async_imap::types::Capabilities) -> Capabilities {
    use async_imap::types::Capability;
    Capabilities::new(caps.iter().map(|c| match c {
        Capability::Imap4rev1 => "IMAP4REV1".to_owned(),
        Capability::Auth(a) => format!("AUTH={a}"),
        Capability::Atom(a) => a.clone(),
    }))
}

/// Runs one command and hands every response up to and including its tagged OK to
/// `on_data`. async-imap's own command helpers end quietly when the connection drops and do
/// not check the tagged status of SEARCH, FETCH and STORE; read that way, a dropped
/// connection or a NO looks like an empty mailbox.
async fn exec<F>(s: &mut Session, command: &str, mut on_data: F) -> async_imap::error::Result<()>
where
    F: FnMut(&Response<'_>) + Send,
{
    let id = s.run_command(command).await?;
    loop {
        let Some(resp) = s.read_response().await? else {
            return Err(async_imap::error::Error::ConnectionLost);
        };
        match resp.parsed() {
            Response::Done {
                tag,
                status,
                outcome,
            } if *tag == id => {
                if *status != Status::Ok {
                    return Err(status_error(status, outcome));
                }
                on_data(resp.parsed());
                return Ok(());
            }
            Response::Data {
                status: Status::Bye,
                ..
            } => return Err(async_imap::error::Error::ConnectionLost),
            other => on_data(other),
        }
    }
}

/// TCP, then TLS (implicit or after STARTTLS), then the greeting: a client ready to log in.
pub(crate) async fn open(server: &ServerConfig) -> Result<async_imap::Client<Stream>> {
    let tcp = tcp_connect(&server.host, server.port).await?;
    let stream = match server.security {
        Security::Tls => Stream::Tls(Box::new(tls_wrap(&server.host, tcp).await?)),
        Security::Starttls => {
            let mut client = async_imap::Client::new(tcp);
            read_greeting(&mut client).await?;
            // A server without STARTTLS gets the same answer as a failed handshake: the
            // security setting is wrong, and nothing goes out unencrypted.
            imap(
                COMMAND_TIMEOUT,
                client.run_command_and_check_ok("STARTTLS", None),
            )
            .await
            .map_err(|e| match e {
                Error::Rejected(_)
                | Error::Unavailable(_)
                | Error::Protocol(_)
                | Error::ConnectionLost => Error::Tls {
                    host: server.host.clone(),
                },
                other => other,
            })?;
            Stream::Tls(Box::new(tls_wrap(&server.host, client.into_inner()).await?))
        }
        Security::None => Stream::Plain(tcp),
    };
    let mut client = async_imap::Client::new(stream);
    if server.security != Security::Starttls {
        read_greeting(&mut client).await?;
    }
    Ok(client)
}

/// Connects with real sockets and TLS.
#[derive(Debug, Clone, Default)]
pub struct ImapConnector;

impl Connector for ImapConnector {
    type Session = RealSession;

    async fn connect(&self, server: &ServerConfig, password: &Secret) -> Result<RealSession> {
        let client = open(server).await?;
        let login = tokio::time::timeout(
            COMMAND_TIMEOUT,
            client.login_with_capabilities(&server.username, password.expose()),
        )
        .await
        .map_err(|_| Error::Timeout)?;
        let (mut session, caps) = match login {
            Ok(ok) => ok,
            Err((async_imap::error::Error::No(_) | async_imap::error::Error::Bad(_), _)) => {
                return Err(Error::Auth(Server::Imap));
            }
            Err((e, _)) => return Err(Error::from_imap(e)),
        };
        let caps = match caps {
            Some(c) => from_async_imap(&c),
            None => {
                let mut list = Vec::new();
                imap(
                    COMMAND_TIMEOUT,
                    exec(&mut session, "CAPABILITY", |r| {
                        if let Response::Capabilities(c) = r {
                            list.extend(c.iter().map(capability_name));
                        }
                    }),
                )
                .await?;
                Capabilities::new(list)
            }
        };
        Ok(RealSession {
            session: Some(session),
            caps,
            selected: None,
        })
    }
}

pub struct RealSession {
    /// `None` after a failed IDLE: the connection is gone.
    session: Option<Session>,
    caps: Capabilities,
    selected: Option<String>,
}

impl fmt::Debug for RealSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RealSession")
            .field("selected", &self.selected)
            .finish()
    }
}

fn flags_from(raw: &[Cow<'_, str>]) -> (MessageFlags, bool) {
    let mut flags = MessageFlags::default();
    let mut deleted = false;
    for f in raw {
        match f.to_ascii_lowercase().as_str() {
            "\\seen" => flags.seen = true,
            "\\flagged" => flags.starred = true,
            "\\answered" => flags.answered = true,
            "\\draft" => flags.draft = true,
            "\\deleted" => deleted = true,
            _ => {}
        }
    }
    (flags, deleted)
}

/// INTERNALDATE (`" 2-Jan-2026 08:30:00 +0100"`) as Unix milliseconds.
pub(crate) fn parse_internal_date(s: &str) -> Option<i64> {
    const MONTHS: [&str; 12] = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    let s = s.trim();
    let (date, rest) = s.split_once(' ')?;
    let (time, zone) = rest.trim().split_once(' ')?;
    let mut d = date.split('-');
    let day: i64 = d.next()?.trim().parse().ok()?;
    let mon = d.next()?;
    let year: i64 = d.next()?.parse().ok()?;
    let month = MONTHS.iter().position(|m| m.eq_ignore_ascii_case(mon))? as i64 + 1;
    let mut t = time.split(':');
    let h: i64 = t.next()?.parse().ok()?;
    let mi: i64 = t.next()?.parse().ok()?;
    let sec: i64 = t.next()?.parse().ok()?;
    let zone = zone.trim();
    let sign = match zone.get(..1)? {
        "+" => 1,
        "-" => -1,
        _ => return None,
    };
    let zh: i64 = zone.get(1..3)?.parse().ok()?;
    let zm: i64 = zone.get(3..5)?.parse().ok()?;
    // Days since 1970 from the civil date (Howard Hinnant's algorithm).
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let secs = days * 86_400 + h * 3600 + mi * 60 + sec - sign * (zh * 3600 + zm * 60);
    Some(secs * 1000)
}

/// What one FETCH response carried.
#[derive(Debug, Default)]
struct FetchData {
    uid: Option<u32>,
    flags: Option<(MessageFlags, bool)>,
    modseq: Option<u64>,
    internal_date: Option<i64>,
    size: Option<u32>,
    header: Option<Vec<u8>>,
    parts: Option<Vec<PartInfo>>,
    body: Option<Vec<u8>>,
    mime: Option<Vec<u8>>,
    section: Option<Vec<u8>>,
}

impl FetchData {
    fn from_attrs(attrs: &[AttributeValue<'_>]) -> FetchData {
        let mut d = FetchData::default();
        for a in attrs {
            match a {
                AttributeValue::Uid(u) => d.uid = Some(*u),
                AttributeValue::Flags(f) => d.flags = Some(flags_from(f)),
                AttributeValue::ModSeq(m) => d.modseq = Some(*m),
                AttributeValue::InternalDate(s) => d.internal_date = parse_internal_date(s),
                AttributeValue::Rfc822Size(n) => d.size = Some(*n),
                AttributeValue::BodyStructure(bs) => d.parts = Some(flatten_structure(bs)),
                AttributeValue::Rfc822(Some(b)) => d.body = Some(b.to_vec()),
                AttributeValue::Rfc822Header(Some(b)) => d.header = Some(b.to_vec()),
                AttributeValue::BodySection {
                    section,
                    data: Some(data),
                    ..
                } => match section {
                    None => d.body = Some(data.to_vec()),
                    Some(SectionPath::Full(MessageSection::Header)) => {
                        d.header = Some(data.to_vec());
                    }
                    Some(SectionPath::Part(_, Some(MessageSection::Mime))) => {
                        d.mime = Some(data.to_vec());
                    }
                    Some(SectionPath::Part(_, None)) => d.section = Some(data.to_vec()),
                    _ => {}
                },
                _ => {}
            }
        }
        d
    }

    /// Unsolicited FETCH responses (another client changed flags) may arrive for the same
    /// message in the middle of ours.
    fn merge(&mut self, other: FetchData) {
        macro_rules! take {
            ($($f:ident),*) => { $(if other.$f.is_some() { self.$f = other.$f; })* };
        }
        take!(
            flags,
            modseq,
            internal_date,
            size,
            header,
            parts,
            body,
            mime,
            section
        );
    }
}

fn params(p: &Option<Vec<(Cow<'_, str>, Cow<'_, str>)>>) -> Vec<(String, String)> {
    p.as_ref()
        .map(|v| {
            v.iter()
                .map(|(k, v)| (k.to_ascii_lowercase(), v.to_string()))
                .collect()
        })
        .unwrap_or_default()
}

fn encoding(e: &ContentEncoding<'_>) -> String {
    match e {
        ContentEncoding::SevenBit => "7bit".into(),
        ContentEncoding::EightBit => "8bit".into(),
        ContentEncoding::Binary => "binary".into(),
        ContentEncoding::Base64 => "base64".into(),
        ContentEncoding::QuotedPrintable => "quoted-printable".into(),
        ContentEncoding::Other(o) => o.to_ascii_lowercase(),
    }
}

/// Flattens BODYSTRUCTURE into its leaves with IMAP section numbers. A nested message is one
/// leaf; a non-multipart message is section "1".
pub(crate) fn flatten_structure(bs: &BodyStructure<'_>) -> Vec<PartInfo> {
    fn walk(bs: &BodyStructure<'_>, section: String, out: &mut Vec<PartInfo>) {
        let (common, other) = match bs {
            BodyStructure::Multipart { bodies, .. } => {
                for (i, b) in bodies.iter().enumerate() {
                    let child = if section.is_empty() {
                        (i + 1).to_string()
                    } else {
                        format!("{section}.{}", i + 1)
                    };
                    walk(b, child, out);
                }
                return;
            }
            BodyStructure::Basic { common, other, .. }
            | BodyStructure::Text { common, other, .. }
            | BodyStructure::Message { common, other, .. } => (common, other),
        };
        out.push(PartInfo {
            section: if section.is_empty() {
                "1".into()
            } else {
                section
            },
            mime: format!("{}/{}", common.ty.ty, common.ty.subtype).to_ascii_lowercase(),
            params: params(&common.ty.params),
            content_id: other.id.as_ref().map(|s| s.to_string()),
            disposition: common
                .disposition
                .as_ref()
                .map(|d| d.ty.to_ascii_lowercase()),
            disposition_params: common
                .disposition
                .as_ref()
                .map(|d| params(&d.params))
                .unwrap_or_default(),
            encoding: encoding(&other.transfer_encoding),
            octets: other.octets,
        });
    }
    let mut out = Vec::new();
    walk(bs, String::new(), &mut out);
    out
}

fn expand(set: &[UidSetMember]) -> Vec<u32> {
    let mut out = Vec::new();
    for m in set {
        match m {
            UidSetMember::Uid(u) => out.push(*u),
            UidSetMember::UidRange(r) => out.extend(r.clone()),
        }
    }
    out
}

/// (old UID, new UID) pairs of a COPYUID code; sets of different size are not trusted.
fn copy_uids(code: &Option<ResponseCode<'_>>) -> Vec<(u32, u32)> {
    match code {
        Some(ResponseCode::CopyUid(_, src, dst)) => {
            let (src, dst) = (expand(src), expand(dst));
            if src.len() == dst.len() {
                src.into_iter().zip(dst).collect()
            } else {
                Vec::new()
            }
        }
        _ => Vec::new(),
    }
}

/// Keeps pairs for UIDs we asked for, each old and each new UID once: servers repeat set
/// members (GreenMail) or report COPYUID in both the untagged and the tagged OK.
fn clean_pairs(pairs: Vec<(u32, u32)>, requested: &[u32]) -> Vec<(u32, u32)> {
    let mut old = HashSet::new();
    let mut new = HashSet::new();
    pairs
        .into_iter()
        .filter(|(o, n)| requested.contains(o) && old.insert(*o) && new.insert(*n))
        .collect()
}

fn status_error(status: &Status, outcome: &Outcome<'_>) -> async_imap::error::Error {
    let text = format!("code: {:?}, info: {:?}", outcome.code, outcome.information);
    match status {
        Status::No => async_imap::error::Error::No(text),
        _ => async_imap::error::Error::Bad(text),
    }
}

fn parse_section(section: &str) -> Result<Vec<u32>> {
    section
        .split('.')
        .map(|n| n.parse::<u32>())
        .collect::<std::result::Result<_, _>>()
        .map_err(|_| Error::Invalid(format!("Ungültiger Abschnitt «{section}»")))
}

fn name_attribute(a: &NameAttribute<'_>) -> String {
    match a {
        NameAttribute::NoInferiors => "\\noinferiors".into(),
        NameAttribute::NoSelect => "\\noselect".into(),
        NameAttribute::Marked => "\\marked".into(),
        NameAttribute::Unmarked => "\\unmarked".into(),
        NameAttribute::All => "\\all".into(),
        NameAttribute::Archive => "\\archive".into(),
        NameAttribute::Drafts => "\\drafts".into(),
        NameAttribute::Flagged => "\\flagged".into(),
        NameAttribute::Junk => "\\junk".into(),
        NameAttribute::Sent => "\\sent".into(),
        NameAttribute::Trash => "\\trash".into(),
        NameAttribute::Extension(e) => e.to_ascii_lowercase(),
        other => format!("{other:?}").to_ascii_lowercase(),
    }
}

impl RealSession {
    fn s(&mut self) -> Result<&mut Session> {
        self.session.as_mut().ok_or(Error::ConnectionLost)
    }

    fn condstore(&self) -> bool {
        self.caps.condstore()
    }

    /// UID FETCH, merged per UID and limited to `wanted` when given.
    async fn fetch(
        &mut self,
        set: &str,
        wanted: Option<&[u32]>,
        query: &str,
    ) -> Result<Vec<FetchData>> {
        let command = format!("UID FETCH {set} {query}");
        let wanted: Option<HashSet<u32>> = wanted.map(|w| w.iter().copied().collect());
        let mut by_uid: BTreeMap<u32, FetchData> = BTreeMap::new();
        let s = self.s()?;
        imap(
            LONG_TIMEOUT,
            exec(s, &command, |r| {
                if let Response::Fetch(_, attrs) = r {
                    let d = FetchData::from_attrs(attrs);
                    let Some(uid) = d.uid else { return };
                    if wanted.as_ref().is_some_and(|w| !w.contains(&uid)) {
                        return;
                    }
                    match by_uid.get_mut(&uid) {
                        Some(e) => e.merge(d),
                        None => {
                            by_uid.insert(uid, d);
                        }
                    }
                }
            }),
        )
        .await?;
        Ok(by_uid.into_values().collect())
    }

    async fn list(&mut self, command: &str) -> Result<Vec<RemoteFolder>> {
        let mut out = Vec::new();
        let s = self.s()?;
        imap(
            LONG_TIMEOUT,
            exec(s, command, |r| {
                if let Response::MailboxData(MailboxDatum::List(l)) = r {
                    out.push(RemoteFolder {
                        path: l.name.to_string(),
                        delimiter: l.delimiter.as_ref().map(|d| d.to_string()),
                        attributes: l.name_attributes.iter().map(name_attribute).collect(),
                    });
                }
            }),
        )
        .await?;
        Ok(out)
    }

    /// `BODY.PEEK[n.MIME]` (`mime`) or `BODY.PEEK[n]` of one message.
    async fn fetch_one(&mut self, uid: u32, section: &str, mime: bool) -> Result<Option<Vec<u8>>> {
        parse_section(section)?;
        let query = if mime {
            format!("(UID BODY.PEEK[{section}.MIME])")
        } else {
            format!("(UID BODY.PEEK[{section}])")
        };
        let fetched = self.fetch(&uid.to_string(), Some(&[uid]), &query).await?;
        Ok(fetched
            .into_iter()
            .next()
            .and_then(|d| if mime { d.mime } else { d.section }))
    }

    /// UID COPY or UID MOVE with the COPYUID pairs from the untagged OK (MOVE) or the tagged
    /// OK (COPY).
    async fn copy_like(
        &mut self,
        verb: &str,
        uids: &[u32],
        target: &str,
    ) -> Result<Vec<(u32, u32)>> {
        let mut pairs = Vec::new();
        for chunk in uids.chunks(CHUNK) {
            let command = format!("UID {verb} {} {}", uid_set(chunk), quote(target));
            let mut found = Vec::new();
            let s = self.s()?;
            imap(
                LONG_TIMEOUT,
                exec(s, &command, |r| match r {
                    Response::Data { outcome, .. } | Response::Done { outcome, .. } => {
                        found.extend(copy_uids(&outcome.code));
                    }
                    _ => {}
                }),
            )
            .await?;
            pairs.extend(clean_pairs(found, chunk));
        }
        Ok(pairs)
    }
}

impl ImapSession for RealSession {
    fn capabilities(&self) -> &Capabilities {
        &self.caps
    }

    fn selected(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    async fn list_folders(&mut self) -> Result<Vec<RemoteFolder>> {
        // Some servers (Apache James) name special-use folders only when asked (RFC 6154).
        if self.caps.has("SPECIAL-USE") {
            match self.list("LIST \"\" \"*\" RETURN (SPECIAL-USE)").await {
                Err(Error::Protocol(_) | Error::Rejected(_)) => {}
                other => return other,
            }
        }
        self.list("LIST \"\" \"*\"").await
    }

    async fn select(&mut self, path: &str) -> Result<MailboxStatus> {
        self.selected = None;
        let command = format!(
            "SELECT {}{}",
            quote(path),
            if self.condstore() { " (CONDSTORE)" } else { "" }
        );
        let (mut uidvalidity, mut uidnext, mut exists, mut highestmodseq) = (None, None, 0, None);
        let s = self.s()?;
        imap(
            COMMAND_TIMEOUT,
            exec(s, &command, |r| match r {
                Response::MailboxData(MailboxDatum::Exists(n)) => exists = *n,
                Response::Data { outcome, .. } | Response::Done { outcome, .. } => {
                    match &outcome.code {
                        Some(ResponseCode::UidValidity(v)) => uidvalidity = Some(*v),
                        Some(ResponseCode::UidNext(n)) => uidnext = Some(*n),
                        Some(ResponseCode::HighestModSeq(m)) => highestmodseq = Some(*m),
                        _ => {}
                    }
                }
                _ => {}
            }),
        )
        .await?;
        let uidvalidity = uidvalidity
            .ok_or_else(|| Error::Protocol("Der Server meldet keine UIDVALIDITY.".into()))?;
        self.selected = Some(path.to_owned());
        Ok(MailboxStatus {
            uidvalidity,
            uidnext,
            exists,
            highestmodseq,
        })
    }

    async fn search(&mut self, query: &Search) -> Result<Vec<u32>> {
        let command = match query {
            Search::All => "UID SEARCH ALL".to_owned(),
            Search::Undeleted => "UID SEARCH UNDELETED".to_owned(),
            Search::UidFrom(n) => format!("UID SEARCH UID {n}:*"),
            // With the angle brackets: RFC 3501 asks for a substring match, but Apache James
            // compares the whole header value.
            Search::MessageId(id) => {
                format!("UID SEARCH HEADER Message-ID {}", quote(&format!("<{id}>")))
            }
        };
        let mut uids = Vec::new();
        let s = self.s()?;
        imap(
            LONG_TIMEOUT,
            exec(s, &command, |r| {
                if let Response::MailboxData(MailboxDatum::Search(found)) = r {
                    uids.extend_from_slice(found);
                }
            }),
        )
        .await?;
        uids.sort_unstable();
        uids.dedup();
        Ok(uids)
    }

    async fn fetch_envelopes(&mut self, uids: &[u32]) -> Result<Vec<FetchedEnvelope>> {
        let query = format!(
            "(UID FLAGS INTERNALDATE RFC822.SIZE BODYSTRUCTURE BODY.PEEK[HEADER.FIELDS ({HEADER_FIELDS})]{})",
            if self.condstore() { " MODSEQ" } else { "" }
        );
        let mut out = Vec::with_capacity(uids.len());
        for chunk in uids.chunks(CHUNK) {
            for d in self.fetch(&uid_set(chunk), Some(chunk), &query).await? {
                let Some(uid) = d.uid else { continue };
                let (flags, deleted) = d.flags.unwrap_or_default();
                out.push(FetchedEnvelope {
                    uid,
                    flags,
                    deleted,
                    modseq: d.modseq,
                    internal_date: d.internal_date,
                    size: d.size,
                    header: d.header.unwrap_or_default(),
                    parts: d.parts,
                });
            }
        }
        Ok(out)
    }

    async fn fetch_flags(
        &mut self,
        scope: &FlagScope,
        changed_since: Option<u64>,
    ) -> Result<Vec<FlagState>> {
        let query = match changed_since {
            Some(m) => format!("(UID FLAGS) (CHANGEDSINCE {m})"),
            None if self.condstore() => "(UID FLAGS MODSEQ)".to_owned(),
            None => "(UID FLAGS)".to_owned(),
        };
        let sets: Vec<(String, Option<&[u32]>)> = match scope {
            FlagScope::All => vec![("1:*".to_owned(), None)],
            FlagScope::Uids(uids) => uids.chunks(CHUNK).map(|c| (uid_set(c), Some(c))).collect(),
        };
        let mut out = Vec::new();
        for (set, wanted) in sets.iter().filter(|(s, _)| !s.is_empty()) {
            for d in self.fetch(set, *wanted, &query).await? {
                let (Some(uid), Some((flags, deleted))) = (d.uid, d.flags) else {
                    continue;
                };
                out.push(FlagState {
                    uid,
                    flags,
                    deleted,
                    modseq: d.modseq,
                });
            }
        }
        Ok(out)
    }

    async fn fetch_message(&mut self, uid: u32) -> Result<Option<Vec<u8>>> {
        let fetched = self
            .fetch(&uid.to_string(), Some(&[uid]), "(UID BODY.PEEK[])")
            .await?;
        Ok(fetched.into_iter().next().and_then(|d| d.body))
    }

    async fn fetch_part_headers(
        &mut self,
        uid: u32,
        sections: &[String],
    ) -> Result<Vec<(String, Vec<u8>)>> {
        let mut out = Vec::with_capacity(sections.len());
        for section in sections {
            if let Some(header) = self.fetch_one(uid, section, true).await? {
                out.push((section.clone(), header));
            }
        }
        Ok(out)
    }

    async fn fetch_section(&mut self, uid: u32, section: &str) -> Result<Option<Section>> {
        // Apache James answers the second of two sections of the same part with an empty
        // literal, so header and body are fetched one at a time.
        let header = self.fetch_one(uid, section, true).await?;
        let body = self.fetch_one(uid, section, false).await?;
        Ok(body.map(|body| Section {
            header: header.unwrap_or_default(),
            body,
        }))
    }

    async fn store_flags(
        &mut self,
        uids: &[u32],
        add: &[ImapFlag],
        remove: &[ImapFlag],
    ) -> Result<()> {
        for chunk in uids.chunks(CHUNK) {
            let set = uid_set(chunk);
            for (sign, flags) in [('+', add), ('-', remove)] {
                if flags.is_empty() {
                    continue;
                }
                let command = format!("UID STORE {set} {sign}FLAGS.SILENT {}", flag_list(flags));
                let s = self.s()?;
                imap(COMMAND_TIMEOUT, exec(s, &command, |_| {})).await?;
            }
        }
        Ok(())
    }

    async fn move_messages(&mut self, uids: &[u32], target: &str) -> Result<Vec<(u32, u32)>> {
        self.copy_like("MOVE", uids, target).await
    }

    async fn copy_messages(&mut self, uids: &[u32], target: &str) -> Result<Vec<(u32, u32)>> {
        self.copy_like("COPY", uids, target).await
    }

    async fn expunge(&mut self, uids: &[u32]) -> Result<()> {
        if !self.caps.uid_expunge() {
            return Err(Error::Invalid(
                "Dieser IMAP-Server unterstützt kein gezieltes endgültiges Löschen.".into(),
            ));
        }
        for chunk in uids.chunks(CHUNK) {
            let command = format!("UID EXPUNGE {}", uid_set(chunk));
            let s = self.s()?;
            imap(LONG_TIMEOUT, exec(s, &command, |_| {})).await?;
        }
        Ok(())
    }

    /// APPEND written by hand to read APPENDUID from the tagged OK.
    async fn append(
        &mut self,
        path: &str,
        flags: &[ImapFlag],
        content: &[u8],
    ) -> Result<Option<u32>> {
        let command = format!(
            "APPEND {} {} {{{}}}",
            quote(path),
            flag_list(flags),
            content.len()
        );
        let s = self.s()?;
        imap(LONG_TIMEOUT, async {
            let id = s.run_command(&command).await?;
            loop {
                let Some(resp) = s.read_response().await? else {
                    return Err(async_imap::error::Error::ConnectionLost);
                };
                match resp.parsed() {
                    Response::Continue(_) => break,
                    Response::Done {
                        tag,
                        status,
                        outcome,
                    } if *tag == id => return Err(status_error(status, outcome)),
                    _ => {}
                }
            }
            let stream = s.get_mut();
            stream.write_all(content).await?;
            stream.write_all(b"\r\n").await?;
            stream.flush().await?;
            loop {
                let Some(resp) = s.read_response().await? else {
                    return Err(async_imap::error::Error::ConnectionLost);
                };
                if let Response::Done {
                    tag,
                    status,
                    outcome,
                } = resp.parsed()
                    && *tag == id
                {
                    if *status != Status::Ok {
                        return Err(status_error(status, outcome));
                    }
                    return Ok(match &outcome.code {
                        Some(ResponseCode::AppendUid(_, uids)) => expand(uids).first().copied(),
                        _ => None,
                    });
                }
            }
        })
        .await
    }

    async fn idle(&mut self, timeout: Duration, stop: CancellationToken) -> Result<IdleEvent> {
        let session = self.session.take().ok_or(Error::ConnectionLost)?;
        let mut handle = session.idle();
        imap(COMMAND_TIMEOUT, handle.init()).await?;
        let event = {
            let (wait, interrupt) = handle.wait_with_timeout(timeout);
            tokio::select! {
                r = wait => match r {
                    Ok(IdleResponse::NewData(_)) => Ok(IdleEvent::Changed),
                    Ok(IdleResponse::Timeout) => Ok(IdleEvent::Timeout),
                    // Only our own stop drops the interrupt handle, and that is the other
                    // branch: here it means the server closed the connection.
                    Ok(IdleResponse::ManualInterrupt) => Err(Error::ConnectionLost),
                    Err(e) => Err(Error::from_imap(e)),
                },
                _ = stop.cancelled() => {
                    drop(interrupt);
                    Ok(IdleEvent::Stopped)
                }
            }
        }?;
        let session = imap(COMMAND_TIMEOUT, handle.done()).await?;
        self.session = Some(session);
        Ok(event)
    }

    async fn noop(&mut self) -> Result<()> {
        let s = self.s()?;
        imap(COMMAND_TIMEOUT, s.noop()).await
    }

    async fn logout(&mut self) {
        if let Some(mut s) = self.session.take() {
            let _ = tokio::time::timeout(Duration::from_secs(5), s.logout()).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_imap::imap_proto::{
        BodyContentCommon, BodyContentSinglePart, ContentDisposition, ContentType,
    };

    fn leaf(
        ty: &'static str,
        sub: &'static str,
        disposition: Option<&'static str>,
    ) -> BodyStructure<'static> {
        BodyStructure::Basic {
            common: BodyContentCommon {
                ty: ContentType {
                    ty: Cow::Borrowed(ty),
                    subtype: Cow::Borrowed(sub),
                    params: Some(vec![(Cow::Borrowed("NAME"), Cow::Borrowed("a.pdf"))]),
                },
                disposition: disposition.map(|d| ContentDisposition {
                    ty: Cow::Borrowed(d),
                    params: None,
                }),
                language: None,
                location: None,
            },
            other: BodyContentSinglePart {
                id: None,
                md5: None,
                description: None,
                transfer_encoding: ContentEncoding::Base64,
                octets: 100,
            },
            extension: None,
        }
    }

    #[test]
    fn flattens_bodystructure_with_section_numbers() {
        let multipart = |bodies| BodyStructure::Multipart {
            common: BodyContentCommon {
                ty: ContentType {
                    ty: Cow::Borrowed("multipart"),
                    subtype: Cow::Borrowed("mixed"),
                    params: None,
                },
                disposition: None,
                language: None,
                location: None,
            },
            bodies,
            extension: None,
        };
        let tree = multipart(vec![
            multipart(vec![
                leaf("TEXT", "PLAIN", None),
                leaf("TEXT", "HTML", None),
            ]),
            leaf("APPLICATION", "PDF", Some("ATTACHMENT")),
        ]);
        let parts = flatten_structure(&tree);
        let got: Vec<(&str, &str)> = parts
            .iter()
            .map(|p| (p.section.as_str(), p.mime.as_str()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("1.1", "text/plain"),
                ("1.2", "text/html"),
                ("2", "application/pdf")
            ]
        );
        assert_eq!(parts[2].disposition.as_deref(), Some("attachment"));
        assert_eq!(
            parts[2].params,
            vec![("name".to_owned(), "a.pdf".to_owned())]
        );
        assert_eq!(parts[2].encoding, "base64");
        let single = flatten_structure(&leaf("TEXT", "PLAIN", None));
        assert_eq!(single[0].section, "1");
    }

    /// Public servers, no login: the TLS handshake against the macOS trust store and the
    /// STARTTLS upgrade, on this machine. `cargo test -p stoke-sync -- --ignored public_`
    #[tokio::test]
    #[ignore = "needs the internet"]
    async fn public_imap_tls_and_starttls_handshakes() {
        for (host, port, security) in [
            ("imap.gmail.com", 993, Security::Tls),
            ("outlook.office365.com", 993, Security::Tls),
            ("outlook.office365.com", 143, Security::Starttls),
        ] {
            let server = ServerConfig {
                host: host.into(),
                port,
                security,
                username: String::new(),
            };
            let mut client = open(&server)
                .await
                .unwrap_or_else(|e| panic!("{host}:{port} {security:?}: {e}"));
            imap(
                COMMAND_TIMEOUT,
                client.run_command_and_check_ok("CAPABILITY", None),
            )
            .await
            .unwrap_or_else(|e| panic!("{host}:{port} CAPABILITY: {e}"));
            let _ = imap(
                COMMAND_TIMEOUT,
                client.run_command_and_check_ok("LOGOUT", None),
            )
            .await;
        }
    }

    #[tokio::test]
    #[ignore = "needs the internet"]
    async fn public_bad_certificates_are_rejected() {
        let tcp = tcp_connect("badssl.com", 443).await.unwrap();
        assert!(
            tls_wrap("badssl.com", tcp).await.is_ok(),
            "a valid certificate"
        );
        for host in [
            "self-signed.badssl.com",
            "expired.badssl.com",
            "wrong.host.badssl.com",
            "untrusted-root.badssl.com",
        ] {
            let tcp = tcp_connect(host, 443).await.unwrap();
            assert!(
                matches!(tls_wrap(host, tcp).await, Err(Error::Tls { .. })),
                "{host} must be rejected"
            );
        }
    }

    #[test]
    fn copyuid_pairs() {
        let code = Some(ResponseCode::CopyUid(
            7,
            vec![UidSetMember::UidRange(4..=5), UidSetMember::Uid(9)],
            vec![UidSetMember::UidRange(100..=102)],
        ));
        assert_eq!(copy_uids(&code), vec![(4, 100), (5, 101), (9, 102)]);
        assert!(copy_uids(&None).is_empty());
        let uneven = Some(ResponseCode::CopyUid(
            7,
            vec![UidSetMember::UidRange(4..=5)],
            vec![UidSetMember::Uid(100)],
        ));
        assert!(
            copy_uids(&uneven).is_empty(),
            "sets of different size are not trusted"
        );
    }

    #[test]
    fn malformed_copyuid_from_greenmail_is_cleaned() {
        // GreenMail 2.1.17 answers `UID MOVE 2,3` with `[COPYUID v 2,2:3 1,1:2]`.
        let code = Some(ResponseCode::CopyUid(
            7,
            vec![UidSetMember::Uid(2), UidSetMember::UidRange(2..=3)],
            vec![UidSetMember::Uid(1), UidSetMember::UidRange(1..=2)],
        ));
        assert_eq!(clean_pairs(copy_uids(&code), &[2, 3]), vec![(2, 1), (3, 2)]);
        assert_eq!(clean_pairs(vec![(5, 1), (2, 1)], &[2, 5]), vec![(5, 1)]);
        assert!(clean_pairs(vec![(9, 1)], &[2]).is_empty(), "not asked for");
    }

    #[test]
    fn internal_dates() {
        assert_eq!(
            parse_internal_date("02-Jan-2026 08:30:00 +0100"),
            Some(1_767_339_000_000)
        );
        assert_eq!(
            parse_internal_date(" 2-Jan-2026 07:30:00 +0000"),
            Some(1_767_339_000_000)
        );
        assert_eq!(
            parse_internal_date("31-Dec-2025 23:00:00 -0830"),
            Some(1_767_252_600_000)
        );
        assert_eq!(
            parse_internal_date("29-Feb-2024 12:00:00 +0000"),
            Some(1_709_208_000_000)
        );
        assert_eq!(parse_internal_date("kaputt"), None);
        assert_eq!(parse_internal_date("02-Foo-2026 08:30:00 +0100"), None);
    }

    #[test]
    fn fetch_attributes_are_read_and_merged() {
        let mut d = FetchData::from_attrs(&[
            AttributeValue::Uid(7),
            AttributeValue::Flags(vec![Cow::Borrowed("\\Seen"), Cow::Borrowed("\\Deleted")]),
            AttributeValue::Rfc822Size(120),
            AttributeValue::InternalDate(Cow::Borrowed("02-Jan-2026 08:30:00 +0100")),
            AttributeValue::BodySection {
                section: Some(SectionPath::Full(MessageSection::Header)),
                index: None,
                data: Some(Cow::Borrowed(b"Subject: x\r\n\r\n")),
            },
        ]);
        assert_eq!(d.uid, Some(7));
        assert_eq!(d.size, Some(120));
        assert_eq!(d.internal_date, Some(1_767_339_000_000));
        let (flags, deleted) = d.flags.unwrap();
        assert!(flags.seen && deleted && !flags.starred);
        d.merge(FetchData::from_attrs(&[
            AttributeValue::Uid(7),
            AttributeValue::Flags(vec![Cow::Borrowed("\\Flagged")]),
        ]));
        assert!(d.flags.unwrap().0.starred, "the later flags win");
        assert_eq!(
            d.header.as_deref(),
            Some(&b"Subject: x\r\n\r\n"[..]),
            "kept"
        );
    }
}
