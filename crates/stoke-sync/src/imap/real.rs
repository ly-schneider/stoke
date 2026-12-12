//! The IMAP session on a real server: async-imap over TCP with rustls (implicit TLS or
//! STARTTLS), certificates checked against the macOS trust store.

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
    BodyStructure, ContentEncoding, MessageSection, Outcome, Response, ResponseCode, SectionPath,
    Status,
};
use async_imap::types::{Fetch, Flag, NameAttribute};
use futures::TryStreamExt;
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

fn capabilities(caps: &async_imap::types::Capabilities) -> Capabilities {
    use async_imap::types::Capability;
    Capabilities::new(caps.iter().map(|c| match c {
        Capability::Imap4rev1 => "IMAP4REV1".to_owned(),
        Capability::Auth(a) => format!("AUTH={a}"),
        Capability::Atom(a) => a.clone(),
    }))
}

/// Connects with real sockets and TLS.
#[derive(Debug, Clone, Default)]
pub struct ImapConnector;

impl Connector for ImapConnector {
    type Session = RealSession;

    async fn connect(&self, server: &ServerConfig, password: &Secret) -> Result<RealSession> {
        let tcp = tcp_connect(&server.host, server.port).await?;
        let stream = match server.security {
            Security::Tls => Stream::Tls(Box::new(tls_wrap(&server.host, tcp).await?)),
            Security::Starttls => {
                let mut client = async_imap::Client::new(tcp);
                read_greeting(&mut client).await?;
                imap(
                    COMMAND_TIMEOUT,
                    client.run_command_and_check_ok("STARTTLS", None),
                )
                .await?;
                Stream::Tls(Box::new(tls_wrap(&server.host, client.into_inner()).await?))
            }
            Security::None => Stream::Plain(tcp),
        };
        let mut client = async_imap::Client::new(stream);
        if server.security != Security::Starttls {
            read_greeting(&mut client).await?;
        }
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
            Some(c) => capabilities(&c),
            None => capabilities(&imap(COMMAND_TIMEOUT, session.capabilities()).await?),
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

fn flags_of(f: &Fetch) -> (MessageFlags, bool) {
    let mut flags = MessageFlags::default();
    let mut deleted = false;
    for flag in f.flags() {
        match flag {
            Flag::Seen => flags.seen = true,
            Flag::Flagged => flags.starred = true,
            Flag::Answered => flags.answered = true,
            Flag::Draft => flags.draft = true,
            Flag::Deleted => deleted = true,
            _ => {}
        }
    }
    (flags, deleted)
}

fn params(
    p: &Option<Vec<(std::borrow::Cow<'_, str>, std::borrow::Cow<'_, str>)>>,
) -> Vec<(String, String)> {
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

fn copy_uids(code: &Option<ResponseCode<'_>>) -> Vec<(u32, u32)> {
    match code {
        Some(ResponseCode::CopyUid(_, src, dst)) => {
            expand(src).into_iter().zip(expand(dst)).collect()
        }
        _ => Vec::new(),
    }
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

impl RealSession {
    fn s(&mut self) -> Result<&mut Session> {
        self.session.as_mut().ok_or(Error::ConnectionLost)
    }

    fn condstore(&self) -> bool {
        self.caps.condstore()
    }

    async fn uid_fetch(&mut self, set: &str, query: &str) -> Result<Vec<Fetch>> {
        let s = self.s()?;
        imap(LONG_TIMEOUT, async {
            let stream = s.uid_fetch(set, query).await?;
            stream.try_collect::<Vec<_>>().await
        })
        .await
    }

    /// UID COPY or UID MOVE, collecting COPYUID from the untagged OK (MOVE) or the tagged OK
    /// (COPY). async-imap's own methods drop the response code.
    async fn copy_like(
        &mut self,
        verb: &str,
        uids: &[u32],
        target: &str,
    ) -> Result<Vec<(u32, u32)>> {
        let mut pairs = Vec::new();
        for chunk in uids.chunks(CHUNK) {
            let command = format!("UID {verb} {} {}", uid_set(chunk), quote(target));
            let s = self.s()?;
            let found = imap(LONG_TIMEOUT, async {
                let id = s.run_command(&command).await?;
                let mut found = Vec::new();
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
                            found.extend(copy_uids(&outcome.code));
                            return match status {
                                Status::Ok => Ok(found),
                                other => Err(status_error(other, outcome)),
                            };
                        }
                        Response::Data { outcome, .. } => found.extend(copy_uids(&outcome.code)),
                        _ => {}
                    }
                }
            })
            .await?;
            pairs.extend(found);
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
        let s = self.s()?;
        let names = imap(LONG_TIMEOUT, async {
            let stream = s.list(Some(""), Some("*")).await?;
            stream.try_collect::<Vec<_>>().await
        })
        .await?;
        Ok(names
            .iter()
            .map(|n| RemoteFolder {
                path: n.name().to_owned(),
                delimiter: n.delimiter().map(str::to_owned),
                attributes: n
                    .attributes()
                    .iter()
                    .map(|a| match a {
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
                    })
                    .collect(),
            })
            .collect())
    }

    async fn select(&mut self, path: &str) -> Result<MailboxStatus> {
        self.selected = None;
        let condstore = self.condstore();
        let s = self.s()?;
        let mbox = imap(COMMAND_TIMEOUT, async {
            if condstore {
                s.select_condstore(path).await
            } else {
                s.select(path).await
            }
        })
        .await?;
        let uidvalidity = mbox
            .uid_validity
            .ok_or_else(|| Error::Protocol("Der Server meldet keine UIDVALIDITY.".into()))?;
        self.selected = Some(path.to_owned());
        Ok(MailboxStatus {
            uidvalidity,
            uidnext: mbox.uid_next,
            exists: mbox.exists,
            highestmodseq: mbox.highest_modseq,
        })
    }

    async fn search(&mut self, query: &Search) -> Result<Vec<u32>> {
        let q = match query {
            Search::Undeleted => "UNDELETED".to_owned(),
            Search::UidFrom(n) => format!("UID {n}:*"),
            Search::MessageId(id) => format!("HEADER Message-ID {}", quote(id)),
        };
        let s = self.s()?;
        let set = imap(LONG_TIMEOUT, s.uid_search(q)).await?;
        let mut uids: Vec<u32> = set.into_iter().collect();
        uids.sort_unstable();
        Ok(uids)
    }

    async fn fetch_envelopes(&mut self, uids: &[u32]) -> Result<Vec<FetchedEnvelope>> {
        let query = format!(
            "(UID FLAGS INTERNALDATE RFC822.SIZE BODYSTRUCTURE BODY.PEEK[HEADER.FIELDS ({HEADER_FIELDS})]{})",
            if self.condstore() { " MODSEQ" } else { "" }
        );
        let mut out = Vec::with_capacity(uids.len());
        for chunk in uids.chunks(CHUNK) {
            for f in self.uid_fetch(&uid_set(chunk), &query).await? {
                let Some(uid) = f.uid else { continue };
                let (flags, deleted) = flags_of(&f);
                out.push(FetchedEnvelope {
                    uid,
                    flags,
                    deleted,
                    modseq: f.modseq,
                    internal_date: f.internal_date().map(|d| d.timestamp_millis()),
                    size: f.size,
                    header: f.header().map(<[u8]>::to_vec).unwrap_or_default(),
                    parts: f.bodystructure().map(flatten_structure),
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
        let sets: Vec<String> = match scope {
            FlagScope::All => vec!["1:*".to_owned()],
            FlagScope::Uids(uids) => uids.chunks(CHUNK).map(uid_set).collect(),
        };
        let mut out = Vec::new();
        for set in sets.iter().filter(|s| !s.is_empty()) {
            for f in self.uid_fetch(set, &query).await? {
                let Some(uid) = f.uid else { continue };
                let (flags, deleted) = flags_of(&f);
                out.push(FlagState {
                    uid,
                    flags,
                    deleted,
                    modseq: f.modseq,
                });
            }
        }
        Ok(out)
    }

    async fn fetch_message(&mut self, uid: u32) -> Result<Option<Vec<u8>>> {
        let fetches = self
            .uid_fetch(&uid.to_string(), "(UID BODY.PEEK[])")
            .await?;
        Ok(fetches
            .iter()
            .find(|f| f.uid == Some(uid))
            .and_then(|f| f.body().map(<[u8]>::to_vec)))
    }

    async fn fetch_section(&mut self, uid: u32, section: &str) -> Result<Option<Section>> {
        let nums = parse_section(section)?;
        let query = format!("(UID BODY.PEEK[{section}.MIME] BODY.PEEK[{section}])");
        let fetches = self.uid_fetch(&uid.to_string(), &query).await?;
        let Some(f) = fetches.iter().find(|f| f.uid == Some(uid)) else {
            return Ok(None);
        };
        let Some(body) = f.section(&SectionPath::Part(nums.clone(), None)) else {
            return Ok(None);
        };
        let header = f
            .section(&SectionPath::Part(nums, Some(MessageSection::Mime)))
            .map(<[u8]>::to_vec)
            .unwrap_or_default();
        Ok(Some(Section {
            header,
            body: body.to_vec(),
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
                let query = format!("{sign}FLAGS.SILENT {}", flag_list(flags));
                let s = self.s()?;
                imap(COMMAND_TIMEOUT, async {
                    let stream = s.uid_store(&set, &query).await?;
                    stream.try_collect::<Vec<_>>().await
                })
                .await?;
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
        if self.caps.uidplus() {
            for chunk in uids.chunks(CHUNK) {
                let set = uid_set(chunk);
                let s = self.s()?;
                imap(LONG_TIMEOUT, async {
                    let stream = s.uid_expunge(&set).await?;
                    stream.try_collect::<Vec<_>>().await
                })
                .await?;
            }
        } else {
            let s = self.s()?;
            imap(LONG_TIMEOUT, async {
                let stream = s.expunge().await?;
                stream.try_collect::<Vec<_>>().await
            })
            .await?;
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
                    Ok(IdleResponse::ManualInterrupt) => Ok(IdleEvent::Stopped),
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
    use std::borrow::Cow;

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

    #[test]
    fn copyuid_pairs() {
        let code = Some(ResponseCode::CopyUid(
            7,
            vec![UidSetMember::UidRange(4..=5), UidSetMember::Uid(9)],
            vec![UidSetMember::UidRange(100..=102)],
        ));
        assert_eq!(copy_uids(&code), vec![(4, 100), (5, 101), (9, 102)]);
        assert!(copy_uids(&None).is_empty());
    }
}
