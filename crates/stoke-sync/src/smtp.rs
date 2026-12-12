//! Sending through SMTP with lettre (implicit TLS on 465, STARTTLS on 587).

use std::future::Future;
use std::time::Duration;

use lettre::transport::smtp::authentication::Credentials;
use lettre::{AsyncSmtpTransport, AsyncTransport, Tokio1Executor};
use stoke_core::types::{Security, ServerConfig};

use crate::error::{Error, Result, Server};
use crate::mime::build::OutgoingEnvelope;
use crate::secrets::Secret;

const SMTP_TIMEOUT: Duration = Duration::from_secs(60);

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

fn transport(
    server: &ServerConfig,
    password: &Secret,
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
    Ok(builder
        .port(server.port)
        .credentials(Credentials::new(
            server.username.clone(),
            password.expose().to_owned(),
        ))
        .timeout(Some(SMTP_TIMEOUT))
        .build())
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
    } else if e.is_tls() {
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
        let recipients = envelope
            .recipients
            .iter()
            .map(|r| parse(r))
            .collect::<Result<Vec<_>>>()?;
        let env = lettre::address::Envelope::new(Some(parse(&envelope.from)?), recipients)
            .map_err(|_| Error::Invalid("Der Entwurf hat keine Empfänger.".into()))?;
        transport(server, password)?
            .send_raw(&env, raw)
            .await
            .map(|_| ())
            .map_err(|e| smtp_error(&e, server))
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
        match transport(server, password)?.test_connection().await {
            Ok(true) => Ok(()),
            Ok(false) => Err(Error::ConnectionLost),
            Err(e) => Err(smtp_error(&e, server)),
        }
    }
}
