//! Reading mail: header fields into `IncomingMessage`, MIME structure into attachment
//! metadata, raw messages and body sections into text and HTML.

use std::borrow::Cow;

use mail_parser::{AddressList, Message, MessageParser, MessagePart, MessageRef, PartKind};
use stoke_core::types::{Address, UnixMs};
use stoke_core::{AttachmentInput, BodyInput, IncomingMessage, MessageHeaders};

use crate::imap::{FetchedEnvelope, PartInfo, Section};

/// Dates further in the future than this are treated as bogus.
const MAX_FUTURE_MS: i64 = 24 * 60 * 60 * 1000;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ParsedHeader {
    pub subject: String,
    pub from: Address,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub bcc: Vec<Address>,
    pub reply_to: Option<Address>,
    pub date: Option<UnixMs>,
    pub headers: MessageHeaders,
}

fn parser() -> MessageParser {
    MessageParser::new()
}

/// A raw header value on one line.
fn unfold(raw: &[u8]) -> String {
    String::from_utf8_lossy(raw)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn addresses(list: Option<AddressList<'_>>) -> Vec<Address> {
    list.map(|l| {
        l.mailboxes()
            .filter_map(|m| m.address().map(|a| Address::new(m.name(), a)))
            .collect()
    })
    .unwrap_or_default()
}

fn raw_header(msg: &MessageRef<'_>, name: &str) -> Option<String> {
    msg.headers()
        .get(name)
        .map(|h| unfold(h.raw_value()))
        .filter(|s| !s.is_empty())
}

/// Parses the header block fetched with `BODY.PEEK[HEADER.FIELDS (...)]` (or a full header).
pub(crate) fn parse_header(raw: &[u8], now: UnixMs) -> ParsedHeader {
    let Some(msg) = parser().parse_headers(raw) else {
        return ParsedHeader::default();
    };
    let m = msg.root();
    let from = addresses(m.from())
        .into_iter()
        .next()
        .or_else(|| addresses(m.sender()).into_iter().next())
        .unwrap_or_default();
    let date = m
        .date()
        .map(|d| d.to_timestamp().saturating_mul(1000))
        .filter(|&d| d > 0 && d <= now + MAX_FUTURE_MS);
    // The receiving server adds its Authentication-Results on top; lower ones may be forged.
    let authentication_results = m
        .headers()
        .all("Authentication-Results")
        .next()
        .map(|h| unfold(h.raw_value()));
    ParsedHeader {
        subject: m.subject().unwrap_or_default().trim().to_owned(),
        from,
        to: addresses(m.to()),
        cc: addresses(m.cc()),
        bcc: addresses(m.bcc()),
        reply_to: addresses(m.reply_to()).into_iter().next(),
        date,
        headers: MessageHeaders {
            message_id: raw_header(&m, "Message-ID"),
            in_reply_to: raw_header(&m, "In-Reply-To"),
            references: raw_header(&m, "References"),
            list_unsubscribe: raw_header(&m, "List-Unsubscribe"),
            list_unsubscribe_post: raw_header(&m, "List-Unsubscribe-Post"),
            list_id: raw_header(&m, "List-Id"),
            authentication_results,
            auto_submitted: raw_header(&m, "Auto-Submitted"),
            precedence: raw_header(&m, "Precedence"),
        },
    }
}

/// Turns a fetched envelope into what the store ingests. Bodies come later.
pub(crate) fn envelope_to_incoming(env: &FetchedEnvelope, now: UnixMs) -> IncomingMessage {
    let h = parse_header(&env.header, now);
    IncomingMessage {
        uid: env.uid,
        flags: env.flags,
        modseq: env.modseq.and_then(|m| i64::try_from(m).ok()),
        date: h.date.or(env.internal_date).unwrap_or(now),
        internal_date: env.internal_date,
        size: env.size.map(i64::from),
        subject: h.subject,
        from: h.from,
        to: h.to,
        cc: h.cc,
        bcc: h.bcc,
        reply_to: h.reply_to,
        headers: h.headers,
        snippet: None,
        attachments: env.parts.as_deref().map(attachments_from_parts),
        category: None,
        important: None,
        body: None,
        has_calendar_part: env
            .parts
            .as_deref()
            .map(|parts| parts.iter().any(|p| p.mime == "text/calendar")),
    }
}

fn param_list(params: &[(String, String)]) -> String {
    let mut out = String::new();
    for (k, v) in params {
        let v = v.replace(['\r', '\n'], "");
        if k.ends_with('*') {
            out.push_str(&format!("; {k}={v}"));
        } else {
            out.push_str(&format!(
                "; {k}=\"{}\"",
                v.replace('\\', "\\\\").replace('"', "\\\"")
            ));
        }
    }
    out
}

/// The part's file name with RFC 2231 and RFC 2047 decoded. BODYSTRUCTURE hands over the raw
/// parameters, so they are put back into a header and decoded by the MIME parser.
pub(crate) fn part_filename(p: &PartInfo) -> Option<String> {
    let has_name = |params: &[(String, String)], base: &str| {
        params.iter().any(|(k, _)| {
            k.eq_ignore_ascii_case(base) || k.to_ascii_lowercase().starts_with(&format!("{base}*"))
        })
    };
    if !has_name(&p.disposition_params, "filename") && !has_name(&p.params, "name") {
        return None;
    }
    let synthetic = format!(
        "Content-Type: {}{}\r\nContent-Disposition: {}{}\r\n\r\n",
        p.mime,
        param_list(&p.params),
        p.disposition.as_deref().unwrap_or("attachment"),
        param_list(&p.disposition_params),
    );
    let msg = parser().parse(synthetic.as_bytes())?;
    let name = msg.root().root_part().attachment_name()?.trim().to_owned();
    (!name.is_empty()).then_some(name)
}

/// The file name in a part's own MIME header (`BODY[n.MIME]`).
pub(crate) fn filename_from_mime_header(header: &[u8]) -> Option<String> {
    let msg = parser().parse_headers(header)?;
    let name = msg.root().root_part().attachment_name()?.trim().to_owned();
    (!name.is_empty()).then_some(name)
}

/// Replaces the part's name parameters with `name` (RFC 2231 encoded).
pub(crate) fn set_part_filename(p: &mut PartInfo, name: &str) {
    let mut encoded = String::new();
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_') {
            encoded.push(char::from(b));
        } else {
            encoded.push_str(&format!("%{b:02X}"));
        }
    }
    p.params.retain(|(k, _)| !k.starts_with("name"));
    p.disposition_params = vec![("filename*".into(), format!("utf-8''{encoded}"))];
}

fn default_name(mime: &str) -> String {
    let (ty, sub) = mime.split_once('/').unwrap_or((mime, ""));
    match (ty, sub) {
        ("image", s) => format!("Bild.{}", if s == "jpeg" { "jpg" } else { s }),
        ("application", "pdf") => "Dokument.pdf".into(),
        ("text", "calendar") => "Einladung.ics".into(),
        ("message", _) => "Nachricht.eml".into(),
        ("text", "plain") => "Text.txt".into(),
        ("text", "html") => "Seite.html".into(),
        _ => "Anhang".into(),
    }
}

/// Approximate decoded size; good enough for the UI.
fn decoded_size(p: &PartInfo) -> i64 {
    let octets = i64::from(p.octets);
    if p.encoding == "base64" {
        // 76 characters plus CRLF encode 57 bytes.
        octets * 57 / 78
    } else {
        octets
    }
}

const SIGNATURE_TYPES: &[&str] = &[
    "application/pgp-signature",
    "application/pkcs7-signature",
    "application/x-pkcs7-signature",
];

fn is_body_text(p: &PartInfo) -> bool {
    matches!(p.mime.as_str(), "text/plain" | "text/html")
        && p.disposition.as_deref() != Some("attachment")
        && part_filename(p).is_none()
}

/// Attachments and inline images of a message, from its MIME leaves.
pub(crate) fn attachments_from_parts(parts: &[PartInfo]) -> Vec<AttachmentInput> {
    let mut out = Vec::new();
    for p in parts {
        if p.mime.starts_with("multipart/")
            || is_body_text(p)
            || SIGNATURE_TYPES.contains(&p.mime.as_str())
        {
            continue;
        }
        // Only an image with a Content-ID can be shown by the HTML; anything else is offered
        // as a download, whatever its disposition says.
        let inline = p.mime.starts_with("image/")
            && p.content_id.is_some()
            && p.disposition.as_deref() != Some("attachment");
        out.push(AttachmentInput {
            part_id: Some(p.section.clone()),
            filename: part_filename(p).unwrap_or_else(|| default_name(&p.mime)),
            mime: p.mime.clone(),
            size: decoded_size(p),
            inline,
            content_id: p
                .content_id
                .as_deref()
                .map(|c| c.trim().trim_matches(['<', '>']).to_owned()),
        });
    }
    out
}

/// Sections holding the HTML and the plain text body, for fetching them alone.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct BodySections {
    pub html: Option<String>,
    pub text: Option<String>,
}

pub(crate) fn body_sections(parts: &[PartInfo]) -> BodySections {
    let find = |mime: &str| {
        parts
            .iter()
            .find(|p| p.mime == mime && is_body_text(p))
            .map(|p| p.section.clone())
    };
    BodySections {
        html: find("text/html"),
        text: find("text/plain"),
    }
}

fn join_parts(parts: Vec<String>) -> Option<String> {
    let parts: Vec<String> = parts.into_iter().filter(|p| !p.trim().is_empty()).collect();
    (!parts.is_empty()).then(|| parts.join("\n"))
}

/// HTML and text bodies of a raw message. `html` stays `None` for plain-text mail.
pub(crate) fn parse_body(raw: &[u8]) -> BodyInput {
    let Some(msg) = parser().parse(raw) else {
        return BodyInput::default();
    };
    let root = msg.root();
    let html = root
        .html_body()
        .filter(|p| matches!(p.kind(), PartKind::Html))
        .filter_map(|p| p.html_utf8().map(Cow::into_owned))
        .collect();
    let text = root
        .text_body()
        .filter(|p| matches!(p.kind(), PartKind::Text))
        .filter_map(|p| p.text().map(Cow::into_owned))
        .collect();
    BodyInput {
        html: join_parts(html),
        text: join_parts(text),
    }
}

/// A body section decoded through its MIME header.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct DecodedPart {
    pub html: Option<String>,
    pub text: Option<String>,
    pub bytes: Vec<u8>,
}

pub(crate) fn decode_section(section: &Section) -> DecodedPart {
    let mut raw = section.header.clone();
    if raw.ends_with(b"\r\n\r\n") || raw.ends_with(b"\n\n") {
    } else if raw.ends_with(b"\r\n") || raw.ends_with(b"\n") {
        raw.extend_from_slice(b"\r\n");
    } else if raw.is_empty() {
        raw.extend_from_slice(b"Content-Type: text/plain\r\n\r\n");
    } else {
        raw.extend_from_slice(b"\r\n\r\n");
    }
    raw.extend_from_slice(&section.body);
    let Some(msg) = parser().parse(&raw) else {
        return DecodedPart {
            bytes: section.body.clone(),
            ..Default::default()
        };
    };
    let part = msg.root().root_part();
    DecodedPart {
        html: part.html_utf8().map(Cow::into_owned),
        text: match part.kind() {
            PartKind::Text => part.text().map(Cow::into_owned),
            _ => None,
        },
        bytes: part.decoded().into_owned(),
    }
}

fn child_section(prefix: &str, n: usize) -> String {
    if prefix.is_empty() {
        n.to_string()
    } else {
        format!("{prefix}.{n}")
    }
}

/// Calls `f` for every leaf with its IMAP section number. A nested message is one leaf.
fn walk_leaves<'m>(msg: &Message<'m>, f: &mut dyn FnMut(String, MessagePart<'_>)) {
    fn walk(part: MessagePart<'_>, section: String, f: &mut dyn FnMut(String, MessagePart<'_>)) {
        if part.is_multipart() {
            for (i, child) in part.children().enumerate() {
                walk(child, child_section(&section, i + 1), f);
            }
        } else if section.is_empty() {
            f("1".into(), part);
        } else {
            f(section, part);
        }
    }
    walk(msg.root().root_part(), String::new(), f);
}

#[cfg(test)]
fn part_info(part: &MessagePart<'_>, section: String) -> PartInfo {
    let ct = part.content_type();
    let mime = match &ct {
        Some(c) => format!(
            "{}/{}",
            c.ctype(),
            c.subtype()
                .unwrap_or(if c.ctype().eq_ignore_ascii_case("text") {
                    "plain"
                } else {
                    "octet-stream"
                })
        ),
        None => "text/plain".into(),
    }
    .to_ascii_lowercase();
    let params = ct
        .map(|c| {
            c.attributes()
                .map(|(k, v)| (k.to_ascii_lowercase(), v.to_owned()))
                .collect()
        })
        .unwrap_or_default();
    let disp = part.content_disposition();
    PartInfo {
        section,
        mime,
        params,
        content_id: part.content_id().map(str::to_owned),
        disposition: disp.as_ref().map(|d| d.ctype().to_ascii_lowercase()),
        disposition_params: disp
            .map(|d| {
                d.attributes()
                    .map(|(k, v)| (k.to_ascii_lowercase(), v.to_owned()))
                    .collect()
            })
            .unwrap_or_default(),
        encoding: part
            .content_transfer_encoding()
            .unwrap_or("7bit")
            .trim()
            .to_ascii_lowercase(),
        octets: u32::try_from(part.raw_body().len()).unwrap_or(u32::MAX),
    }
}

/// The MIME leaves of a raw message with IMAP section numbers, like BODYSTRUCTURE.
#[cfg(test)]
pub(crate) fn parts_from_message(raw: &[u8]) -> Vec<PartInfo> {
    let Some(msg) = parser().parse(raw) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    walk_leaves(&msg, &mut |section, part| {
        out.push(part_info(&part, section))
    });
    out
}

/// Raw MIME header and raw body of one section, as `BODY[n.MIME]` and `BODY[n]` return them.
#[cfg(test)]
pub(crate) fn raw_section(raw: &[u8], section: &str) -> Option<(Vec<u8>, Vec<u8>)> {
    let msg = parser().parse(raw)?;
    let mut found = None;
    walk_leaves(&msg, &mut |s, part| {
        if found.is_none() && s == section {
            found = Some((part.raw_headers().to_vec(), part.raw_body().to_vec()));
        }
    });
    found
}

/// The decoded content of one section of a raw message.
pub(crate) fn extract_part(raw: &[u8], section: &str) -> Option<Vec<u8>> {
    let msg = parser().parse(raw)?;
    let mut found = None;
    walk_leaves(&msg, &mut |s, part| {
        if found.is_none() && s == section {
            found = Some(part.decoded().into_owned());
        }
    });
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mime::fixtures::*;

    fn now() -> UnixMs {
        1_800_000_000_000
    }

    #[test]
    fn header_fields_with_encoded_words() {
        let h = parse_header(REPLY_LATIN1.as_bytes(), now());
        assert_eq!(h.subject, "AW: Offerte für die Küche");
        assert_eq!(h.from.name.as_deref(), Some("Jürg Müller"));
        assert_eq!(h.from.email, "juerg.mueller@example.org");
        assert_eq!(h.to.len(), 2);
        assert_eq!(h.to[1].name.as_deref(), Some("Anna Beispiel"));
        assert_eq!(h.cc[0].email, "buero@example.net");
        assert_eq!(h.reply_to.unwrap().email, "offerten@example.org");
        assert_eq!(
            h.headers.message_id.as_deref(),
            Some("<reply-1@mail.example.org>")
        );
        assert_eq!(
            h.headers.in_reply_to.as_deref(),
            Some("<offer-7@example.net>")
        );
        assert_eq!(
            h.headers.references.as_deref(),
            Some("<start-1@example.net> <offer-7@example.net>")
        );
        assert_eq!(
            h.headers.authentication_results.as_deref(),
            Some("mx.example.net; dkim=pass header.d=example.org; spf=pass")
        );
        assert_eq!(h.date, Some(1_767_258_000_000));
    }

    #[test]
    fn list_headers_and_missing_date() {
        let raw = "From: Newsletter <news@shop.example.com>\r\nSubject: =?UTF-8?B?w5xiZXJyYXNjaHVuZw==?=\r\nList-Id: Shop News <news.shop.example.com>\r\nList-Unsubscribe: <https://shop.example.com/u?id=1>,\r\n <mailto:unsub@shop.example.com>\r\nList-Unsubscribe-Post: List-Unsubscribe=One-Click\r\n\r\n";
        let h = parse_header(raw.as_bytes(), now());
        assert_eq!(h.subject, "Überraschung");
        assert_eq!(h.date, None);
        assert_eq!(
            h.headers.list_unsubscribe.as_deref(),
            Some("<https://shop.example.com/u?id=1>, <mailto:unsub@shop.example.com>")
        );
        assert_eq!(
            h.headers.list_unsubscribe_post.as_deref(),
            Some("List-Unsubscribe=One-Click")
        );
        assert_eq!(
            h.headers.list_id.as_deref(),
            Some("Shop News <news.shop.example.com>")
        );
    }

    #[test]
    fn future_dates_fall_back_to_internal_date() {
        let raw = "From: a@example.org\r\nDate: Mon, 1 Jan 2091 10:00:00 +0000\r\n\r\n";
        let env = FetchedEnvelope {
            uid: 1,
            flags: Default::default(),
            deleted: false,
            modseq: None,
            internal_date: Some(1_700_000_000_000),
            size: Some(10),
            header: raw.as_bytes().to_vec(),
            parts: None,
        };
        let m = envelope_to_incoming(&env, now());
        assert_eq!(m.date, 1_700_000_000_000);
        assert_eq!(m.attachments, None);
        assert_eq!(m.has_calendar_part, None, "unknown without a structure");
    }

    #[test]
    fn triage_headers_and_calendar_parts() {
        let raw = "From: Kalender <kalender@example.org>\r\nAuto-Submitted: auto-generated\r\nPrecedence: bulk\r\n\r\n";
        let part = |mime: &str| PartInfo {
            section: "1".into(),
            mime: mime.into(),
            ..Default::default()
        };
        let mut env = FetchedEnvelope {
            uid: 1,
            flags: Default::default(),
            deleted: false,
            modseq: None,
            internal_date: None,
            size: None,
            header: raw.as_bytes().to_vec(),
            parts: Some(vec![part("text/plain"), part("text/calendar")]),
        };
        let m = envelope_to_incoming(&env, now());
        assert_eq!(m.headers.auto_submitted.as_deref(), Some("auto-generated"));
        assert_eq!(m.headers.precedence.as_deref(), Some("bulk"));
        assert_eq!(m.has_calendar_part, Some(true));

        env.parts = Some(vec![part("text/plain")]);
        assert_eq!(
            envelope_to_incoming(&env, now()).has_calendar_part,
            Some(false)
        );
    }

    #[test]
    fn structure_of_nested_multipart() {
        let parts = parts_from_message(NESTED.as_bytes());
        let sections: Vec<(&str, &str)> = parts
            .iter()
            .map(|p| (p.section.as_str(), p.mime.as_str()))
            .collect();
        assert_eq!(
            sections,
            vec![
                ("1.1.1", "text/plain"),
                ("1.1.2", "text/html"),
                ("1.2", "image/png"),
                ("2", "application/pdf"),
                ("3", "message/rfc822"),
            ]
        );
        let att = attachments_from_parts(&parts);
        assert_eq!(att.len(), 3);
        assert_eq!(att[0].filename, "logo.png");
        assert!(att[0].inline);
        assert_eq!(att[0].content_id.as_deref(), Some("logo@stoke.test"));
        assert_eq!(att[1].filename, "Rechnung März 2026.pdf");
        assert!(!att[1].inline);
        assert_eq!(att[1].part_id.as_deref(), Some("2"));
        assert_eq!(att[2].filename, "Nachricht.eml");
        assert_eq!(
            body_sections(&parts),
            BodySections {
                html: Some("1.1.2".into()),
                text: Some("1.1.1".into())
            }
        );
    }

    #[test]
    fn body_of_nested_multipart() {
        let body = parse_body(NESTED.as_bytes());
        let html = body.html.unwrap();
        assert!(html.contains("Grüessli aus Bern"), "{html}");
        assert!(html.contains("cid:logo@stoke.test"));
        let text = body.text.unwrap();
        assert!(text.contains("Grüessli aus Bern"));
        assert!(
            !text.contains("Weitergeleitet"),
            "nested message is no body"
        );
    }

    #[test]
    fn plain_text_mail_has_no_html() {
        let body = parse_body(REPLY_LATIN1.as_bytes());
        assert_eq!(body.html, None);
        let text = body.text.unwrap();
        assert!(text.starts_with("Grüezi Anna"), "{text}");
        assert!(text.contains("Können wir nächste Woche starten?"));
    }

    #[test]
    fn sections_decode_through_their_mime_header() {
        let pdf = extract_part(NESTED.as_bytes(), "2").unwrap();
        assert_eq!(pdf, b"%PDF-1.4 Rechnung");
        let png = extract_part(NESTED.as_bytes(), "1.2").unwrap();
        assert!(png.starts_with(b"\x89PNG"));
        assert!(extract_part(NESTED.as_bytes(), "9").is_none());

        let section = Section {
            header: b"Content-Type: text/plain; charset=iso-8859-1\r\nContent-Transfer-Encoding: quoted-printable\r\n".to_vec(),
            body: b"Gr=FCezi mitenand".to_vec(),
        };
        assert_eq!(
            decode_section(&section).text.as_deref(),
            Some("Grüezi mitenand")
        );
        let html = Section {
            header: b"Content-Type: text/html; charset=utf-8\r\nContent-Transfer-Encoding: base64\r\n\r\n".to_vec(),
            body: b"PHA+U2Now7Zu</p>".to_vec(),
        };
        let d = decode_section(&html);
        assert!(d.html.is_some());
    }

    #[test]
    fn filenames_from_raw_bodystructure_params() {
        let rfc2231 = PartInfo {
            section: "2".into(),
            mime: "application/pdf".into(),
            disposition: Some("attachment".into()),
            disposition_params: vec![(
                "filename*".into(),
                "utf-8''Rechnung%20M%C3%A4rz.pdf".into(),
            )],
            encoding: "base64".into(),
            octets: 780,
            ..Default::default()
        };
        assert_eq!(
            part_filename(&rfc2231).as_deref(),
            Some("Rechnung März.pdf")
        );
        let continued = PartInfo {
            disposition_params: vec![
                ("filename*0*".into(), "utf-8''Gr%C3%BCsse%20".into()),
                ("filename*1".into(), "aus Z\u{fc}rich.txt".into()),
            ],
            ..rfc2231.clone()
        };
        assert_eq!(
            part_filename(&continued).as_deref(),
            Some("Grüsse aus Zürich.txt")
        );
        let encoded_word = PartInfo {
            params: vec![("name".into(), "=?UTF-8?Q?Offerte_K=C3=BCche.docx?=".into())],
            disposition: None,
            disposition_params: vec![],
            ..rfc2231.clone()
        };
        assert_eq!(
            part_filename(&encoded_word).as_deref(),
            Some("Offerte Küche.docx")
        );
        let att = attachments_from_parts(&[rfc2231]);
        assert_eq!(att[0].size, 570);
    }

    #[test]
    fn names_from_mime_headers_replace_mangled_ones() {
        let header = b"Content-Type: application/pdf\r\nContent-Disposition: attachment;\r\n filename*=utf-8''Rechnung%20M%C3%A4rz.pdf\r\n\r\n";
        let name = filename_from_mime_header(header).unwrap();
        assert_eq!(name, "Rechnung März.pdf");
        let mut p = PartInfo {
            section: "2".into(),
            mime: "application/pdf".into(),
            params: vec![("name".into(), "Rechnung M?rz.pdf".into())],
            disposition: Some("attachment".into()),
            disposition_params: vec![("filename".into(), "Rechnung M?rz.pdf".into())],
            ..Default::default()
        };
        set_part_filename(&mut p, &name);
        assert_eq!(part_filename(&p).as_deref(), Some("Rechnung März.pdf"));
        assert!(p.params.is_empty());
        assert_eq!(
            filename_from_mime_header(b"Content-Type: text/plain\r\n\r\n"),
            None
        );
    }

    #[test]
    fn signatures_and_unnamed_parts() {
        let parts = vec![
            PartInfo {
                section: "1".into(),
                mime: "text/plain".into(),
                ..Default::default()
            },
            PartInfo {
                section: "2".into(),
                mime: "application/pkcs7-signature".into(),
                params: vec![("name".into(), "smime.p7s".into())],
                ..Default::default()
            },
            PartInfo {
                section: "3".into(),
                mime: "text/calendar".into(),
                ..Default::default()
            },
            PartInfo {
                section: "4".into(),
                mime: "image/jpeg".into(),
                disposition: Some("inline".into()),
                ..Default::default()
            },
        ];
        let att = attachments_from_parts(&parts);
        let names: Vec<&str> = att.iter().map(|a| a.filename.as_str()).collect();
        assert_eq!(names, vec!["Einladung.ics", "Bild.jpg"]);
        assert!(!att[1].inline, "an image without Content-ID is a download");
    }
}
