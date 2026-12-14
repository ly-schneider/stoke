//! Sending through SMTP with lettre (implicit TLS on 465, STARTTLS on 587).
//!
//! A send runs the SMTP dialogue step by step so it knows when the message was handed over:
//! a failure before DATA is safe to retry, a failure after it is [`Error::SendUnclear`].

use std::future::Future;
use std::time::Duration;

use lettre::transport::smtp::authentication::{Credentials, DEFAULT_MECHANISMS};
use lettre::transport::smtp::client::{AsyncSmtpConnection, TlsParameters};
use lettre::transport::smtp::commands::{Data, Mail, Rcpt};
use lettre::transport::smtp::extension::{ClientId, Extension, MailBodyParameter, MailParameter};
use lettre::{AsyncSmtpTransport, Tokio1Executor};
use stoke_core::types::{Security, ServerConfig};

use crate::error::{Error, Result, Server};
use crate::mime::build::OutgoingEnvelope;
use crate::secrets::Secret;

const SMTP_TIMEOUT: Duration = Duration::from_secs(60);
/// Time for handing over the message: the base plus one second per 100 KB.
const DATA_TIMEOUT_BASE: Duration = Duration::from_secs(60);

pub trait Mailer: Send + Sync + 'static {
    /// Sends a raw MIME message to the envelope's recipients.
    fn send(
        &self,
        server: &ServerConfig,
        password: &Secret,
        envelope: &OutgoingEnvelope,
        raw: &[u8],
    ) -> impl Future<Output = Result<()>> + Send;

    /// Connects and authenticates, then quits.
    fn test(
        &self,
        server: &ServerConfig,
        password: &Secret,
    ) -> impl Future<Output = Result<()>> + Send;
}

#[derive(Debug, Clone, Default)]
pub struct SmtpMailer;

/// Without a password the transport connects and says EHLO but does not authenticate.
fn transport(
    server: &ServerConfig,
    password: Option<&Secret>,
) -> Result<AsyncSmtpTransport<Tokio1Executor>> {
    let builder = match server.security {
        Security::Tls => AsyncSmtpTransport::<Tokio1Executor>::relay(&server.host),
        Security::Starttls => AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(&server.host),
        Security::None => Ok(AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(
            &server.host,
        )),
    }
    .map_err(|_| Error::Tls {
        host: server.host.clone(),
    })?;
    let mut builder = builder.port(server.port).timeout(Some(SMTP_TIMEOUT));
    if let Some(password) = password {
        builder = builder.credentials(Credentials::new(
            server.username.clone(),
            password.expose().to_owned(),
        ));
    }
    Ok(builder.build())
}

/// lettre reports a failed TLS handshake (also after STARTTLS) as a connection error. The
/// rustls error sits inside an `io::Error`, whose `source()` skips it, hence `get_ref`.
fn tls_failure(e: &(dyn std::error::Error + 'static)) -> bool {
    let mut current = Some(e);
    while let Some(err) = current {
        if err.is::<rustls::Error>() {
            return true;
        }
        if let Some(io) = err.downcast_ref::<std::io::Error>()
            && let Some(inner) = io.get_ref()
            && tls_failure(inner)
        {
            return true;
        }
        current = err.source();
    }
    false
}

/// Maps a lettre error. Its text holds the server's reply, never our credentials.
pub(crate) fn smtp_error(e: &lettre::transport::smtp::Error, server: &ServerConfig) -> Error {
    if let Some(code) = e.status() {
        let code = code.to_string();
        if ["530", "534", "535", "538"].contains(&code.as_str()) {
            return Error::Auth(Server::Smtp);
        }
    }
    if e.is_permanent() {
        Error::Rejected(e.to_string())
    } else if e.is_transient() {
        Error::Unavailable(e.to_string())
    } else if e.is_tls() || tls_failure(e) || (e.is_client() && e.to_string().contains("STARTTLS"))
    {
        Error::Tls {
            host: server.host.clone(),
        }
    } else if e.is_timeout() {
        Error::Timeout
    } else {
        Error::Connect {
            host: server.host.clone(),
            port: server.port,
        }
    }
}

/// Connects, says EHLO, upgrades to TLS as configured and logs in.
async fn connect(server: &ServerConfig, password: &Secret) -> Result<AsyncSmtpConnection> {
    let hello = ClientId::default();
    let tls = |server: &ServerConfig| {
        TlsParameters::new(server.host.clone()).map_err(|_| Error::Tls {
            host: server.host.clone(),
        })
    };
    let implicit = match server.security {
        Security::Tls => Some(tls(server)?),
        Security::Starttls | Security::None => None,
    };
    let mut conn = AsyncSmtpConnection::connect_tokio1(
        (server.host.as_str(), server.port),
        Some(SMTP_TIMEOUT),
        &hello,
        implicit,
        None,
    )
    .await
    .map_err(|e| smtp_error(&e, server))?;
    if server.security == Security::Starttls {
        if !conn.can_starttls() {
            return Err(Error::Tls {
                host: server.host.clone(),
            });
        }
        conn.starttls(tls(server)?, &hello)
            .await
            .map_err(|e| smtp_error(&e, server))?;
    }
    let credentials = Credentials::new(server.username.clone(), password.expose().to_owned());
    conn.auth(DEFAULT_MECHANISMS, &credentials)
        .await
        .map_err(|e| smtp_error(&e, server))?;
    Ok(conn)
}

/// MAIL, RCPT and DATA: nothing has been handed over yet, so any failure is safe to retry.
async fn open_data(
    conn: &mut AsyncSmtpConnection,
    server: &ServerConfig,
    from: &lettre::Address,
    recipients: &[lettre::Address],
    raw: &[u8],
) -> Result<()> {
    let info = conn.server_info();
    let mut options = Vec::new();
    let non_ascii = std::iter::once(from)
        .chain(recipients)
        .any(|a| !AsRef::<str>::as_ref(a).is_ascii());
    if non_ascii {
        if !info.supports_feature(Extension::SmtpUtfEight) {
            return Err(Error::Rejected(
                "Der Server nimmt keine Adressen mit Umlauten an (SMTPUTF8).".into(),
            ));
        }
        options.push(MailParameter::SmtpUtfEight);
    }
    if !raw.is_ascii() {
        if !info.supports_feature(Extension::EightBitMime) {
            return Err(Error::Rejected(
                "Der Server nimmt die Nachricht nicht an (8BITMIME fehlt).".into(),
            ));
        }
        options.push(MailParameter::Body(MailBodyParameter::EightBitMime));
    }
    conn.command(Mail::new(Some(from.clone()), options))
        .await
        .map_err(|e| smtp_error(&e, server))?;
    for to in recipients {
        conn.command(Rcpt::new(to.clone(), vec![]))
            .await
            .map_err(|e| smtp_error(&e, server))?;
    }
    conn.command(Data)
        .await
        .map_err(|e| smtp_error(&e, server))?;
    Ok(())
}

impl Mailer for SmtpMailer {
    async fn send(
        &self,
        server: &ServerConfig,
        password: &Secret,
        envelope: &OutgoingEnvelope,
        raw: &[u8],
    ) -> Result<()> {
        let parse = |a: &str| {
            a.parse::<lettre::Address>()
                .map_err(|_| Error::Invalid(format!("Ungültige Adresse: «{a}»")))
        };
        let from = parse(&envelope.from)?;
        let recipients = envelope
            .recipients
            .iter()
            .map(|r| parse(r))
            .collect::<Result<Vec<_>>>()?;
        if recipients.is_empty() {
            return Err(Error::Invalid("Der Entwurf hat keine Empfänger.".into()));
        }
        let mut conn = tokio::time::timeout(SMTP_TIMEOUT, async {
            let mut conn = connect(server, password).await?;
            match open_data(&mut conn, server, &from, &recipients, raw).await {
                Ok(()) => Ok(conn),
                Err(e) => {
                    conn.abort().await;
                    Err(e)
                }
            }
        })
        .await
        .map_err(|_| Error::Timeout)??;
        // From here the server may have the whole message: an answer that never comes means
        // it may have been accepted, so this is never treated as a failure worth retrying.
        let budget = DATA_TIMEOUT_BASE + Duration::from_secs((raw.len() / 100_000) as u64);
        let answer = tokio::time::timeout(budget, conn.message(raw)).await;
        let result = match answer {
            Ok(Ok(_)) => Ok(()),
            // The server answered: it refused (size limit, policy, …), nothing was accepted.
            Ok(Err(e)) if e.status().is_some() => Err(smtp_error(&e, server)),
            Ok(Err(_)) | Err(_) => Err(Error::SendUnclear),
        };
        if result.is_ok() {
            let _ = conn.quit().await;
        } else {
            conn.abort().await;
        }
        result
    }

    async fn test(&self, server: &ServerConfig, password: &Secret) -> Result<()> {
        // lettre resolves the host itself; do it first to tell "unknown host" apart.
        if tokio::net::lookup_host((server.host.as_str(), server.port))
            .await
            .map(|mut a| a.next().is_none())
            .unwrap_or(true)
        {
            return Err(Error::Dns {
                host: server.host.clone(),
            });
        }
        match transport(server, Some(password))?.test_connection().await {
            Ok(true) => Ok(()),
            Ok(false) => Err(Error::ConnectionLost),
            Err(e) => Err(smtp_error(&e, server)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rustls_errors_inside_io_errors_are_found() {
        let inner = rustls::Error::InvalidCertificate(rustls::CertificateError::UnknownIssuer);
        let io = std::io::Error::new(std::io::ErrorKind::InvalidData, inner);
        assert!(tls_failure(&io));
        assert!(!tls_failure(&std::io::Error::other("kein TLS")));
    }

    /// Public servers, no login: implicit TLS on 465 and STARTTLS on 587 with EHLO and NOOP.
    #[tokio::test]
    #[ignore = "needs the internet"]
    async fn public_smtp_tls_and_starttls_handshakes() {
        for (host, port, security) in [
            ("smtp.gmail.com", 465, Security::Tls),
            ("smtp.gmail.com", 587, Security::Starttls),
            ("smtp.office365.com", 587, Security::Starttls),
        ] {
            let server = ServerConfig {
                host: host.into(),
                port,
                security,
                username: String::new(),
            };
            let ok = transport(&server, None)
                .unwrap()
                .test_connection()
                .await
                .unwrap_or_else(|e| panic!("{host}:{port} {security:?}: {e}"));
            assert!(ok, "{host}:{port}");
        }
    }
}
