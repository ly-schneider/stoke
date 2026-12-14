//! Writing mail: a draft becomes a MIME message (HTML with a text alternative, attachments,
//! reply headers) for SMTP, the Sent folder and the Drafts folder.

use std::time::SystemTime;

use lettre::address::{Address as MailAddress, Envelope};
use lettre::message::header::ContentType;
use lettre::message::{Attachment, Mailbox, MultiPart};
use stoke_core::DraftRecord;
use stoke_core::types::Address;

use crate::error::{Error, Result};

/// An attachment read from disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LoadedAttachment {
    pub filename: String,
    pub mime: String,
    pub bytes: Vec<u8>,
}

/// SMTP envelope: who sends and who receives (To, Cc and Bcc).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutgoingEnvelope {
    pub from: String,
    pub recipients: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Purpose {
    /// The copy for the Drafts folder: keeps Bcc, skips addresses that do not parse yet.
    Draft,
    /// What goes over SMTP: no Bcc header, every address must be valid.
    Send,
    /// The copy for the Sent folder: like `Send`, but keeps Bcc so the user sees it.
    SentCopy,
}

fn parse_address(email: &str) -> Result<MailAddress> {
    email
        .trim()
        .parse::<MailAddress>()
        .map_err(|_| Error::Invalid(format!("Ungültige Adresse: «{}»", email.trim())))
}

fn mailboxes(list: &[Address], strict: bool) -> Result<Vec<Mailbox>> {
    let mut out = Vec::with_capacity(list.len());
    for a in list {
        match parse_address(&a.email) {
            Ok(email) => out.push(Mailbox::new(
                a.name.clone().filter(|n| !n.trim().is_empty()),
                email,
            )),
            Err(e) if strict => return Err(e),
            Err(_) => {}
        }
    }
    Ok(out)
}

/// The SMTP envelope of a draft. Fails on an invalid address or when there is no recipient.
pub(crate) fn envelope(rec: &DraftRecord) -> Result<OutgoingEnvelope> {
    let from = parse_address(&rec.from.email)?.to_string();
    let mut recipients: Vec<String> = Vec::new();
    for a in rec
        .draft
        .to
        .iter()
        .chain(&rec.draft.cc)
        .chain(&rec.draft.bcc)
    {
        let addr = parse_address(&a.email)?.to_string();
        if !recipients.iter().any(|r| r.eq_ignore_ascii_case(&addr)) {
            recipients.push(addr);
        }
    }
    if recipients.is_empty() {
        return Err(Error::Invalid("Der Entwurf hat keine Empfänger.".into()));
    }
    Ok(OutgoingEnvelope { from, recipients })
}

fn html_document(body: &str) -> String {
    if body.to_ascii_lowercase().contains("<html") {
        body.to_owned()
    } else {
        format!(
            "<!DOCTYPE html><html><head><meta charset=\"utf-8\"></head><body>{body}</body></html>"
        )
    }
}

fn content_type(mime: &str) -> Result<ContentType> {
    ContentType::parse(mime)
        .or_else(|_| ContentType::parse("application/octet-stream"))
        .map_err(Error::internal)
}

/// Builds the raw MIME message of a draft. Date and Message-ID are fixed by the caller and
/// the record, so the SMTP and Sent copies of one send are the same message.
pub(crate) fn build(
    rec: &DraftRecord,
    attachments: &[LoadedAttachment],
    date: SystemTime,
    purpose: Purpose,
) -> Result<Vec<u8>> {
    let strict = purpose != Purpose::Draft;
    let from_addr = parse_address(&rec.from.email)?;
    let from = Mailbox::new(
        rec.from.name.clone().filter(|n| !n.trim().is_empty()),
        from_addr.clone(),
    );
    let to = mailboxes(&rec.draft.to, strict)?;
    let cc = mailboxes(&rec.draft.cc, strict)?;
    let bcc = mailboxes(&rec.draft.bcc, strict)?;

    let mut recipients: Vec<MailAddress> = to
        .iter()
        .chain(&cc)
        .chain(&bcc)
        .map(|m| m.email.clone())
        .collect();
    if recipients.is_empty() {
        // Not sent anywhere; lettre only needs an envelope to build the message.
        recipients.push(from_addr.clone());
    }
    let envelope = Envelope::new(Some(from_addr), recipients).map_err(Error::internal)?;

    let mut builder = lettre::Message::builder()
        .from(from)
        .subject(rec.draft.subject.clone())
        .date(date)
        .message_id(Some(format!("<{}>", rec.message_id_header)))
        .user_agent("Stoke".into())
        .envelope(envelope);
    for m in to {
        builder = builder.to(m);
    }
    for m in cc {
        builder = builder.cc(m);
    }
    for m in bcc {
        builder = builder.bcc(m);
    }
    if let Some(irt) = &rec.in_reply_to {
        builder = builder.in_reply_to(format!("<{irt}>"));
    }
    let refs: Vec<String> = if rec.references.is_empty() {
        rec.in_reply_to.iter().map(|r| format!("<{r}>")).collect()
    } else {
        rec.references.iter().map(|r| format!("<{r}>")).collect()
    };
    if !refs.is_empty() {
        builder = builder.references(refs.join(" "));
    }
    if purpose != Purpose::Send {
        builder = builder.keep_bcc();
    }

    let html = html_document(&rec.draft.body_html);
    let text = stoke_core::util::html_to_text(&rec.draft.body_html);
    let alternative = MultiPart::alternative_plain_html(text, html);
    let message = if attachments.is_empty() {
        builder.multipart(alternative)
    } else {
        let mut mixed = MultiPart::mixed().multipart(alternative);
        for a in attachments {
            mixed = mixed.singlepart(
                Attachment::new(a.filename.clone()).body(a.bytes.clone(), content_type(&a.mime)?),
            );
        }
        builder.multipart(mixed)
    }
    .map_err(|e| Error::Invalid(format!("Die Nachricht kann nicht erstellt werden: {e}")))?;
    Ok(message.formatted())
}

#[cfg(test)]
mod tests {
    use super::*;
    use mail_parser::MessageParser;
    use std::time::{Duration, UNIX_EPOCH};
    use stoke_core::types::{ComposeMode, Draft, DraftOrigin};

    fn record() -> DraftRecord {
        DraftRecord {
            draft: Draft {
                id: 1,
                account_id: 1,
                mode: ComposeMode::Reply,
                source_message_id: Some(9),
                to: vec![Address::new(
                    Some("Jürg Müller"),
                    "juerg.mueller@example.org",
                )],
                cc: vec![Address::new(None, "buero@example.net")],
                bcc: vec![Address::new(Some("Archiv"), "archiv@example.net")],
                subject: "Re: Offerte für die Küche".into(),
                body_html: "<p>Grüezi Jürg</p><p>Ja, nächste Woche passt.</p>".into(),
                origin: DraftOrigin::User,
                attachments: vec![],
                updated_at: 0,
                send_at: None,
                send_error: None,
            },
            from: Address::new(Some("Anna Beispiel"), "anna@example.net"),
            message_id_header: "stoke.1.2@example.net".into(),
            in_reply_to: Some("reply-1@mail.example.org".into()),
            references: vec![
                "start-1@example.net".into(),
                "reply-1@mail.example.org".into(),
            ],
            attachments: vec![],
            server_copy: None,
            dirty: true,
        }
    }

    fn pdf() -> LoadedAttachment {
        LoadedAttachment {
            filename: "Plan Bürohaus.pdf".into(),
            mime: "application/pdf".into(),
            bytes: b"%PDF-1.4 Plan".to_vec(),
        }
    }

    fn date() -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(1_767_258_000)
    }

    #[test]
    fn reply_roundtrips_through_the_parser() {
        let raw = build(&record(), &[pdf()], date(), Purpose::Send).unwrap();
        let msg = MessageParser::new().parse(&raw).unwrap();
        let m = msg.root();
        assert_eq!(m.subject(), Some("Re: Offerte für die Küche"));
        let from = m.from().unwrap().first().unwrap();
        assert_eq!(from.name(), Some("Anna Beispiel"));
        assert_eq!(from.address(), Some("anna@example.net"));
        let to = m.to().unwrap().first().unwrap();
        assert_eq!(to.name(), Some("Jürg Müller"));
        assert!(m.bcc().is_none(), "no Bcc header over SMTP");
        assert_eq!(m.message_id(), Some("stoke.1.2@example.net"));
        let text = String::from_utf8_lossy(&raw);
        assert!(text.contains("In-Reply-To: <reply-1@mail.example.org>"));
        assert!(text.contains("References: <start-1@example.net> <reply-1@mail.example.org>"));
        assert_eq!(m.date().unwrap().to_timestamp(), 1_767_258_000);
        assert!(m.body_html(0).unwrap().contains("Grüezi Jürg"));
        let plain = m.body_text(0).unwrap();
        assert!(plain.contains("Grüezi Jürg"), "{plain}");
        assert!(!plain.contains("<p>"));
        let att: Vec<_> = m.attachments().collect();
        assert_eq!(att.len(), 1);
        assert_eq!(att[0].attachment_name(), Some("Plan Bürohaus.pdf"));
        assert_eq!(att[0].decoded().as_ref(), b"%PDF-1.4 Plan");

        let parts = crate::mime::parse::parts_from_message(&raw);
        let inputs = crate::mime::parse::attachments_from_parts(&parts);
        assert_eq!(inputs.len(), 1);
        assert_eq!(inputs[0].filename, "Plan Bürohaus.pdf");
    }

    #[test]
    fn sent_and_draft_copies_keep_bcc() {
        for purpose in [Purpose::SentCopy, Purpose::Draft] {
            let raw = build(&record(), &[], date(), purpose).unwrap();
            let msg = MessageParser::new().parse(&raw).unwrap();
            let bcc = msg.root().bcc().unwrap().first().unwrap();
            assert_eq!(bcc.address(), Some("archiv@example.net"));
        }
    }

    #[test]
    fn envelope_includes_bcc_and_dedupes() {
        let mut rec = record();
        rec.draft
            .cc
            .push(Address::new(None, "JUERG.MUELLER@example.org"));
        let env = envelope(&rec).unwrap();
        assert_eq!(env.from, "anna@example.net");
        assert_eq!(
            env.recipients,
            vec![
                "juerg.mueller@example.org",
                "buero@example.net",
                "archiv@example.net"
            ]
        );
    }

    #[test]
    fn invalid_addresses() {
        let mut rec = record();
        rec.draft.to.push(Address::new(None, "anna@"));
        let err = build(&rec, &[], date(), Purpose::Send).unwrap_err();
        assert_eq!(err.to_string(), "Ungültige Adresse: «anna@»");
        assert!(envelope(&rec).is_err());
        let raw = build(&rec, &[], date(), Purpose::Draft).unwrap();
        assert!(!String::from_utf8_lossy(&raw).contains("anna@\r\n"));

        rec.draft.to.clear();
        rec.draft.cc.clear();
        rec.draft.bcc.clear();
        assert!(build(&rec, &[], date(), Purpose::Draft).is_ok());
        assert_eq!(
            envelope(&rec).unwrap_err().to_string(),
            "Der Entwurf hat keine Empfänger."
        );
    }
}
