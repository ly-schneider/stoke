//! Conversions between what the model reads and writes (plain text, ISO times, addresses as
//! strings) and what the store keeps (HTML, Unix milliseconds, `Address`).

use stoke_core::util::escape_html;
use stoke_core::{Address, MessageRecord};
use stoke_privacy::{MessageInput, Policy, render_message, strip_invisible};

/// Longest message or draft body returned in one piece.
pub const BODY_CAP: usize = 20_000;

/// `2026-12-12T09:30:00Z`.
pub fn iso(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

/// Parses `YYYY-MM-DDTHH:MM[:SS[.fff]]` followed by `Z` or `±HH:MM`. A zone is required so a
/// snooze never lands an hour off.
pub fn parse_time(s: &str) -> Result<i64, String> {
    let bad = || {
        format!(
            "«{s}» is not a time Stoke understands. Use ISO 8601 with a time zone, for example 2026-12-15T08:00:00+01:00 or 2026-12-15T07:00:00Z."
        )
    };
    let s = s.trim();
    let (date, rest) = s.split_once(['T', 't', ' ']).ok_or_else(bad)?;
    let mut parts = date.splitn(3, '-');
    let year: i64 = num(parts.next(), 4).ok_or_else(bad)?;
    let month: i64 = num(parts.next(), 2).ok_or_else(bad)?;
    let day: i64 = num(parts.next(), 2).ok_or_else(bad)?;
    if !(1..=12).contains(&month) || day < 1 || day > days_in_month(year, month) {
        return Err(bad());
    }

    let zone_at = rest.find(['Z', 'z', '+', '-']).ok_or_else(bad)?;
    let (clock, zone) = rest.split_at(zone_at);
    let clock = clock.split_once('.').map_or(clock, |(c, _)| c);
    let mut hms = clock.split(':');
    let hour: i64 = num(hms.next(), 2).ok_or_else(bad)?;
    let minute: i64 = num(hms.next(), 2).ok_or_else(bad)?;
    let second: i64 = match hms.next() {
        Some(sec) => num(Some(sec), 2).ok_or_else(bad)?,
        None => 0,
    };
    if hms.next().is_some() || hour > 23 || minute > 59 || second > 59 {
        return Err(bad());
    }

    let offset_secs = match zone {
        "Z" | "z" => 0,
        _ => {
            let sign = if zone.starts_with('-') { -1 } else { 1 };
            let (h, m) = zone[1..].split_once(':').ok_or_else(bad)?;
            let h: i64 = num(Some(h), 2).ok_or_else(bad)?;
            let m: i64 = num(Some(m), 2).ok_or_else(bad)?;
            if h > 14 || m > 59 {
                return Err(bad());
            }
            sign * (h * 3600 + m * 60)
        }
    };
    let days = days_from_civil(year, month, day);
    let secs = days * 86_400 + hour * 3600 + minute * 60 + second - offset_secs;
    Ok(secs * 1000)
}

fn num(part: Option<&str>, digits: usize) -> Option<i64> {
    let part = part?;
    (part.len() == digits && part.bytes().all(|b| b.is_ascii_digit()))
        .then(|| part.parse().ok())
        .flatten()
}

fn days_in_month(y: i64, m: i64) -> i64 {
    match m {
        2 if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

// Howard Hinnant's algorithms, as in stoke-core's `month_key`.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `Anna Muster <anna@example.org>`, or the bare address.
pub fn address(a: &Address) -> String {
    let email = clean(&a.email);
    match a.name.as_deref().map(clean) {
        Some(name) if !name.trim().is_empty() => format!("{} <{email}>", name.trim()),
        _ => email,
    }
}

pub fn addresses(list: &[Address]) -> Vec<String> {
    list.iter().map(address).collect()
}

/// Accepts `anna@example.org` or `Anna Muster <anna@example.org>`.
pub fn parse_address(input: &str) -> Result<Address, String> {
    let input = input.trim();
    let bad = || format!("«{input}» is not an email address.");
    let (name, email) = match input.rsplit_once('<') {
        Some((name, rest)) => {
            let email = rest.strip_suffix('>').ok_or_else(bad)?;
            let name = name.trim().trim_matches('"').trim();
            (Some(name).filter(|n| !n.is_empty()), email.trim())
        }
        None => (None, input),
    };
    let valid = email.split_once('@').is_some_and(|(local, domain)| {
        !local.is_empty()
            && domain.contains('.')
            && !domain.starts_with('.')
            && !domain.ends_with('.')
    }) && !email
        .contains(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | ',' | ';'))
        && email.matches('@').count() == 1;
    if !valid {
        return Err(bad());
    }
    if name.is_some_and(|n| n.contains(['<', '>', '\n', '\r'])) {
        return Err(bad());
    }
    Ok(Address::new(name, email))
}

pub fn parse_addresses(list: &[String]) -> Result<Vec<Address>, String> {
    list.iter().map(|s| parse_address(s)).collect()
}

/// Plain text from the model as simple HTML: blank lines separate paragraphs, single line
/// breaks become `<br>`, everything is escaped. Raw HTML is never accepted.
pub fn text_to_html(text: &str) -> String {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut out = String::new();
    let mut paragraph: Vec<String> = Vec::new();
    let flush = |paragraph: &mut Vec<String>, out: &mut String| {
        if !paragraph.is_empty() {
            out.push_str("<p>");
            out.push_str(&paragraph.join("<br>"));
            out.push_str("</p>");
            paragraph.clear();
        }
    };
    for line in text.lines() {
        if line.trim().is_empty() {
            flush(&mut paragraph, &mut out);
        } else {
            paragraph.push(escape_html(line.trim_end()));
        }
    }
    flush(&mut paragraph, &mut out);
    out
}

/// Where the quoted original starts in a draft body: a `cite` blockquote (reply) or the
/// forward header that core writes. Everything before it is the text written by hand.
pub fn quote_start(html: &str) -> Option<usize> {
    const MARKERS: [&str; 2] = [
        "<blockquote type=\"cite\"",
        "<p>---------- Weitergeleitete Nachricht",
    ];
    MARKERS.iter().filter_map(|m| html.find(m)).min()
}

/// Where the owner's signature starts, if it comes before any quote.
fn signature_start(html: &str) -> Option<usize> {
    let marker = format!("<div class=\"{}\"", stoke_core::drafts::SIGNATURE_CLASS);
    let at = html.find(&marker)?;
    quote_start(html).is_none_or(|q| at < q).then_some(at)
}

/// Where the text written by hand ends: at the signature or the quoted original.
pub fn written_end(html: &str) -> usize {
    signature_start(html)
        .or_else(|| quote_start(html))
        .unwrap_or(html.len())
}

/// What stays below a rewritten body: the signature, and the quoted original unless the
/// caller drops it.
pub fn kept_below(html: &str, keep_quote: bool) -> Option<&str> {
    let quote = quote_start(html);
    let end = if keep_quote {
        html.len()
    } else {
        quote.unwrap_or(html.len())
    };
    let start = signature_start(html).or(if keep_quote { quote } else { None })?;
    Some(&html[start..end])
}

/// Puts the model's text above the signature and quoted original, if there are any.
pub fn compose_body(own_text: &str, quote: Option<&str>) -> String {
    let own = text_to_html(own_text);
    match quote {
        Some(q) if !q.is_empty() => format!("{own}<p><br></p>{q}"),
        _ => own,
    }
}

/// What a reader of the message sees: stoke-privacy's visible text of the HTML (remote
/// content blocked; hidden, zero-size, off-screen and near-invisible text and invisible
/// characters removed). The text part is used only when there is no HTML, because a sender
/// can put different content there.
pub fn message_text(rec: &MessageRecord) -> String {
    let rendered = render_message(
        &MessageInput {
            html: rec.html.as_deref(),
            text: rec.text.as_deref(),
            from_address: Some(&rec.from.email),
            ..MessageInput::default()
        },
        &Policy::default(),
    );
    tidy(&rendered.visible_text)
}

/// What a reader sees of a draft body (the store keeps HTML).
pub fn draft_text(body_html: &str) -> String {
    tidy(&stoke_privacy::visible_text(body_html))
}

/// Every other string that comes from mail (subjects, names, addresses, folder and file
/// names, summaries) goes through this before it reaches the model.
pub fn clean(text: &str) -> String {
    strip_invisible(text)
}

/// Trims and folds runs of blank lines into one.
fn tidy(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut blank = 0;
    for line in text.lines() {
        let line = line.trim_end();
        if line.trim().is_empty() {
            blank += 1;
            continue;
        }
        if !out.is_empty() {
            out.push_str(if blank > 0 { "\n\n" } else { "\n" });
        }
        blank = 0;
        out.push_str(line);
    }
    out
}

/// Cuts `text` to at most `max` characters. Returns the text and whether it was cut.
pub fn cap(text: &str, max: usize) -> (String, bool) {
    match text.char_indices().nth(max) {
        Some((at, _)) => (text[..at].to_owned(), true),
        None => (text.to_owned(), false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_round_trips() {
        assert_eq!(iso(0), "1970-01-01T00:00:00Z");
        let ms = parse_time("2026-12-15T08:00:00+01:00").unwrap();
        assert_eq!(iso(ms), "2026-12-15T07:00:00Z");
        assert_eq!(parse_time("2026-12-15T07:00Z").unwrap(), ms);
        assert_eq!(
            parse_time("2024-02-29T23:59:59.250-05:30")
                .map(iso)
                .unwrap(),
            "2024-03-01T05:29:59Z"
        );
    }

    #[test]
    fn parse_time_needs_a_zone_and_a_real_date() {
        assert!(parse_time("2026-12-15T08:00:00").is_err());
        assert!(parse_time("2026-02-30T08:00:00Z").is_err());
        assert!(parse_time("morgen früh").is_err());
        assert!(parse_time("2026-12-15T25:00:00Z").is_err());
    }

    #[test]
    fn addresses_parse_and_print() {
        let a = parse_address("Anna Muster <anna@example.org>").unwrap();
        assert_eq!(a.name.as_deref(), Some("Anna Muster"));
        assert_eq!(address(&a), "Anna Muster <anna@example.org>");
        assert_eq!(
            parse_address(" beat@example.net ").unwrap().email,
            "beat@example.net"
        );
        assert_eq!(
            parse_address("\"Muster, Anna\" <anna@example.org>")
                .unwrap()
                .name
                .as_deref(),
            Some("Muster, Anna")
        );
        for bad in [
            "anna",
            "anna@",
            "@example.org",
            "a b@example.org",
            "a@b@example.org",
            "Anna <anna@example.org",
            "x@localhost",
        ] {
            assert!(parse_address(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn text_becomes_escaped_paragraphs() {
        assert_eq!(
            text_to_html("Hallo Anna\nwie geht's?\n\n\n<b>Gruss</b> & so"),
            "<p>Hallo Anna<br>wie geht&#39;s?</p><p>&lt;b&gt;Gruss&lt;/b&gt; &amp; so</p>"
        );
        assert_eq!(text_to_html(""), "");
    }

    #[test]
    fn signature_is_kept_below_new_text() {
        let sig = "<div class=\"stoke-signature\"><p>Gruss</p></div>";
        let quote = "<blockquote type=\"cite\"><p>Anna schrieb:</p>Hallo</blockquote>";
        let html = format!("<p>Alt</p><p><br></p>{sig}{quote}");
        assert_eq!(&html[..written_end(&html)], "<p>Alt</p><p><br></p>");
        assert_eq!(
            kept_below(&html, true),
            Some(&html[html.find(sig).unwrap()..])
        );
        assert_eq!(kept_below(&html, false), Some(sig));
        let no_sig = format!("<p>Alt</p>{quote}");
        assert_eq!(kept_below(&no_sig, true), Some(quote));
        assert_eq!(kept_below(&no_sig, false), None);
        assert_eq!(written_end(&no_sig), 10);
        let quoted_sig = format!("<p>Alt</p>{quote}{sig}");
        assert_eq!(
            written_end(&quoted_sig),
            10,
            "a signature inside the quoted part is not the owner's"
        );
        assert_eq!(kept_below("<p>Alt</p>", true), None);
    }

    #[test]
    fn quote_is_found_and_kept_below_new_text() {
        let prefill = "<p><br></p><blockquote type=\"cite\"><p>Anna schrieb:</p>Hallo</blockquote>";
        let at = quote_start(prefill).unwrap();
        assert_eq!(
            compose_body("Danke!", Some(&prefill[at..])),
            "<p>Danke!</p><p><br></p><blockquote type=\"cite\"><p>Anna schrieb:</p>Hallo</blockquote>"
        );
        assert_eq!(compose_body("Nur Text", None), "<p>Nur Text</p>");
        assert!(
            quote_start(
                "<p>Weitergeleitet</p><p>---------- Weitergeleitete Nachricht ----------</p>"
            )
            .is_some()
        );
    }

    #[test]
    fn cap_counts_characters() {
        assert_eq!(cap("äöü", 2), ("äö".to_owned(), true));
        assert_eq!(cap("äöü", 3), ("äöü".to_owned(), false));
    }

    #[test]
    fn draft_text_drops_markup() {
        assert_eq!(
            draft_text("<p>Hallo<br>Welt</p><script>x()</script><p>Gruss</p>"),
            "Hallo\nWelt\n\nGruss"
        );
    }
}
