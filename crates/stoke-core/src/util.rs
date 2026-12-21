//! Small pure helpers for mail data: addresses, subjects, Message-IDs, domains, text.

use crate::types::{Address, ContactKind};

pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

pub fn normalize_email(email: &str) -> String {
    email.trim().trim_matches(['<', '>']).to_lowercase()
}

/// Strips reply and forward prefixes ("Re:", "AW:", "Fwd:", "WG:", `[list]` tags, ...).
/// Returns the remainder and whether any reply/forward prefix was found.
pub fn strip_subject_prefixes(subject: &str) -> (&str, bool) {
    const PREFIXES: &[&str] = &[
        "re", "aw", "antw", "antwort", "fw", "fwd", "wg", "sv", "vs", "tr", "rif", "r", "enc",
        "odp", "ref", "res",
    ];
    let mut rest = subject.trim_start();
    let mut had_prefix = false;
    loop {
        if let Some(after) = rest.strip_prefix('[')
            && let Some(end) = after.find(']')
        {
            let tag = &after[..end];
            if !tag.is_empty() && tag.len() <= 40 {
                rest = after[end + 1..].trim_start();
                continue;
            }
        }
        let word_end = rest
            .find(|c: char| !c.is_alphabetic())
            .unwrap_or(rest.len());
        let word = &rest[..word_end];
        if word.is_empty() || !PREFIXES.iter().any(|p| word.eq_ignore_ascii_case(p)) {
            break;
        }
        let mut after = &rest[word_end..];
        // "RE[2]:", "Re(3):", "Re^2:"
        if let Some(stripped) = after.strip_prefix(['[', '(']) {
            let digits = stripped.trim_start_matches(|c: char| c.is_ascii_digit());
            after = digits.strip_prefix([']', ')']).unwrap_or(after);
        } else if let Some(stripped) = after.strip_prefix('^') {
            after = stripped.trim_start_matches(|c: char| c.is_ascii_digit());
        }
        let after = after.trim_start();
        match after.strip_prefix([':', '：']) {
            Some(after_colon) => {
                rest = after_colon.trim_start();
                had_prefix = true;
            }
            None => break,
        }
    }
    (rest, had_prefix)
}

/// Lowercased subject without prefixes and with collapsed whitespace, for thread matching.
pub fn normalize_subject(subject: &str) -> String {
    let (rest, _) = strip_subject_prefixes(subject);
    rest.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Extracts Message-IDs from a header value: `<a@b> <c@d>` or bare `a@b`.
pub fn parse_message_ids(raw: &str) -> Vec<String> {
    let mut ids = Vec::new();
    let mut rest = raw;
    while let Some(start) = rest.find('<') {
        let after = &rest[start + 1..];
        match after.find('>') {
            Some(end) => {
                let id = after[..end].trim();
                if !id.is_empty() && !id.contains(char::is_whitespace) {
                    ids.push(id.to_owned());
                }
                rest = &after[end + 1..];
            }
            None => break,
        }
    }
    if ids.is_empty() {
        ids.extend(
            raw.split([' ', '\t', '\r', '\n', ','])
                .map(|s| s.trim_matches(['<', '>']))
                .filter(|s| s.contains('@'))
                .map(str::to_owned),
        );
    }
    ids
}

pub fn parse_message_id(raw: &str) -> Option<String> {
    parse_message_ids(raw).into_iter().next()
}

const FREE_MAIL: &[&str] = &[
    "gmail.com",
    "googlemail.com",
    "outlook.com",
    "outlook.de",
    "hotmail.com",
    "hotmail.ch",
    "hotmail.de",
    "live.com",
    "live.de",
    "msn.com",
    "yahoo.com",
    "yahoo.de",
    "yahoo.fr",
    "ymail.com",
    "icloud.com",
    "me.com",
    "mac.com",
    "aol.com",
    "gmx.ch",
    "gmx.de",
    "gmx.net",
    "gmx.at",
    "gmx.com",
    "web.de",
    "t-online.de",
    "bluewin.ch",
    "hispeed.ch",
    "sunrise.ch",
    "swissonline.ch",
    "proton.me",
    "protonmail.com",
    "protonmail.ch",
    "pm.me",
    "tutanota.com",
    "tuta.io",
    "mail.ch",
    "mail.com",
    "zoho.com",
    "fastmail.com",
    "posteo.de",
    "mailbox.org",
    "hey.com",
    "yandex.com",
    "seznam.cz",
    "orange.fr",
    "free.fr",
    "libero.it",
];

pub fn email_domain(email: &str) -> Option<String> {
    let (_, domain) = email.trim().rsplit_once('@')?;
    let domain = domain.trim().trim_end_matches('>').to_lowercase();
    (!domain.is_empty() && domain.contains('.')).then_some(domain)
}

pub fn is_free_mail_domain(domain: &str) -> bool {
    FREE_MAIL.contains(&domain)
}

/// The domain to fetch a sender logo for: the registrable part of the sender's domain, or
/// `None` for free-mail providers.
pub fn logo_domain(email: &str) -> Option<String> {
    let domain = email_domain(email)?;
    let labels: Vec<&str> = domain.split('.').collect();
    let registrable = if labels.len() >= 3 {
        let tld = labels[labels.len() - 1];
        let sld = labels[labels.len() - 2];
        let keep = if tld.len() == 2 && matches!(sld, "co" | "com" | "net" | "org" | "ac" | "gov") {
            3
        } else {
            2
        };
        labels[labels.len() - keep..].join(".")
    } else {
        domain
    };
    (!is_free_mail_domain(&registrable)).then_some(registrable)
}

const ROLE_LOCAL_PARTS: &[&str] = &[
    "noreply",
    "no-reply",
    "donotreply",
    "do-not-reply",
    "info",
    "support",
    "service",
    "hello",
    "hallo",
    "team",
    "news",
    "newsletter",
    "billing",
    "invoice",
    "rechnung",
    "notifications",
    "notification",
    "alerts",
    "mailer",
    "marketing",
    "sales",
    "kontakt",
    "contact",
    "office",
    "admin",
    "help",
    "store",
    "shop",
    "orders",
    "bestellung",
];

const COMPANY_MARKERS: &[&str] = &[
    " gmbh",
    " ag",
    " sa",
    " sàrl",
    " sarl",
    " inc",
    " ltd",
    " llc",
    " corp",
    " kg",
    " co.",
    " team",
    " support",
    " newsletter",
];

/// Guesses whether an address belongs to a person or a company.
pub fn guess_contact_kind(addr: &Address, list_mail: bool) -> ContactKind {
    if list_mail {
        return ContactKind::Company;
    }
    let email = normalize_email(&addr.email);
    let local = email.split('@').next().unwrap_or("");
    let base = local.split(['+', '.', '_']).next().unwrap_or(local);
    if ROLE_LOCAL_PARTS.contains(&local) || ROLE_LOCAL_PARTS.contains(&base) {
        return ContactKind::Company;
    }
    if let Some(name) = &addr.name {
        let lower = format!(" {}", name.to_lowercase());
        if COMPANY_MARKERS.iter().any(|m| lower.contains(m)) {
            return ContactKind::Company;
        }
    }
    ContactKind::Person
}

/// True when an `Authentication-Results` header reports a DKIM, DMARC or SPF pass.
/// The sync engine must only pass the header added by the receiving server.
pub fn auth_results_pass(header: &str) -> bool {
    let lower = header.to_lowercase();
    ["dkim=pass", "dmarc=pass", "spf=pass"]
        .iter()
        .any(|needle| lower.contains(needle))
}

pub fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

/// Plain text to safe HTML: blank lines separate paragraphs (a run of them counts once),
/// single line breaks become `<br>`, everything is escaped.
pub fn text_to_html(text: &str) -> String {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut out = String::with_capacity(text.len() + 32);
    let mut lines: Vec<String> = Vec::new();
    for line in text.lines().chain(std::iter::once("")) {
        if !line.trim().is_empty() {
            lines.push(escape_html(line.trim_end()));
        } else if !lines.is_empty() {
            out.push_str("<p>");
            out.push_str(&lines.join("<br>"));
            out.push_str("</p>");
            lines.clear();
        }
    }
    out
}

/// Crude HTML to text for search indexing and snippets. Not a sanitiser.
pub fn html_to_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len() / 2);
    let mut rest = html;
    while let Some(lt) = rest.find('<') {
        out.push_str(&rest[..lt]);
        let after = &rest[lt + 1..];
        let tag_name: String = after
            .trim_start_matches('/')
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric())
            .collect::<String>()
            .to_ascii_lowercase();
        let Some(gt) = after.find('>') else {
            rest = "";
            break;
        };
        rest = &after[gt + 1..];
        if (tag_name == "style" || tag_name == "script" || tag_name == "head")
            && !after.starts_with('/')
        {
            let close = format!("</{tag_name}");
            match find_ascii_case_insensitive(rest, &close) {
                Some(pos) => {
                    rest = &rest[pos..];
                    if let Some(end) = rest.find('>') {
                        rest = &rest[end + 1..];
                    }
                }
                None => rest = "",
            }
            continue;
        }
        if matches!(
            tag_name.as_str(),
            "br" | "p" | "div" | "li" | "tr" | "h1" | "h2" | "h3" | "h4" | "td" | "table"
        ) {
            out.push(' ');
        }
    }
    out.push_str(rest);
    let decoded = decode_entities(&out);
    decoded.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn find_ascii_case_insensitive(haystack: &str, needle: &str) -> Option<usize> {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() || h.len() < n.len() {
        return None;
    }
    (0..=h.len() - n.len()).find(|&i| h[i..i + n.len()].eq_ignore_ascii_case(n))
}

fn decode_entities(text: &str) -> String {
    if !text.contains('&') {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        let end = after.find(';').filter(|&e| e <= 10);
        let decoded = end.and_then(|e| {
            let entity = &after[..e];
            let c = match entity {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" | "#39" => Some('\''),
                "nbsp" => Some(' '),
                "auml" => Some('ä'),
                "ouml" => Some('ö'),
                "uuml" => Some('ü'),
                "Auml" => Some('Ä'),
                "Ouml" => Some('Ö'),
                "Uuml" => Some('Ü'),
                "eacute" => Some('é'),
                "egrave" => Some('è'),
                "agrave" => Some('à'),
                _ => entity
                    .strip_prefix("#x")
                    .or_else(|| entity.strip_prefix("#X"))
                    .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                    .or_else(|| entity.strip_prefix('#').and_then(|d| d.parse().ok()))
                    .and_then(char::from_u32),
            };
            c.map(|c| (c, e))
        });
        match decoded {
            Some((c, e)) => {
                out.push(c);
                rest = &after[e + 1..];
            }
            None => {
                out.push('&');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// First `max_chars` characters of normalised text, cut at a word boundary.
pub fn make_snippet(text: &str, max_chars: usize) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= max_chars {
        return collapsed;
    }
    let cut: String = collapsed.chars().take(max_chars).collect();
    match cut.rfind(' ') {
        Some(pos) if pos > max_chars / 2 => format!("{}…", &cut[..pos]),
        _ => format!("{cut}…"),
    }
}

/// `YYYY-MM` (UTC) for a Unix-ms timestamp.
pub fn month_key(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000);
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subject_prefixes() {
        assert_eq!(
            normalize_subject("Re: AW: Fwd:  Hello   World"),
            "hello world"
        );
        assert_eq!(normalize_subject("RE[2]: Offerte"), "offerte");
        assert_eq!(normalize_subject("[dev-list] Re: Build"), "build");
        assert_eq!(normalize_subject("WG: Rechnung"), "rechnung");
        assert_eq!(normalize_subject("Reise nach Bern"), "reise nach bern");
        assert_eq!(normalize_subject("Re:"), "");
        assert!(strip_subject_prefixes("Re: x").1);
        assert!(!strip_subject_prefixes("Rechnung: x").1);
        assert!(!strip_subject_prefixes("[news] Weekly").1);
    }

    #[test]
    fn message_ids() {
        assert_eq!(
            parse_message_ids("<a@b.c> \r\n <d@e.f>"),
            vec!["a@b.c".to_owned(), "d@e.f".to_owned()]
        );
        assert_eq!(parse_message_id("x@y.z"), Some("x@y.z".to_owned()));
        assert_eq!(parse_message_id(""), None);
    }

    #[test]
    fn logo_domains() {
        assert_eq!(
            logo_domain("news@mail.example.com"),
            Some("example.com".into())
        );
        assert_eq!(
            logo_domain("a@shop.example.co.uk"),
            Some("example.co.uk".into())
        );
        assert_eq!(logo_domain("someone@gmail.com"), None);
        assert_eq!(logo_domain("someone@bluewin.ch"), None);
        assert_eq!(logo_domain("broken"), None);
    }

    #[test]
    fn contact_kind() {
        let a = Address::new(Some("Anna Muster"), "anna@example.org");
        assert_eq!(guess_contact_kind(&a, false), ContactKind::Person);
        assert_eq!(guess_contact_kind(&a, true), ContactKind::Company);
        let b = Address::new(None, "no-reply@example.org");
        assert_eq!(guess_contact_kind(&b, false), ContactKind::Company);
        let c = Address::new(Some("Beispiel AG"), "x@example.org");
        assert_eq!(guess_contact_kind(&c, false), ContactKind::Company);
    }

    #[test]
    fn html_text() {
        let t = html_to_text(
            "<html><head><style>p{color:red}</style></head><body><p>Grüezi&nbsp;<b>Welt</b></p><script>x()</script>&amp; mehr</body></html>",
        );
        assert_eq!(t, "Grüezi Welt & mehr");
        assert_eq!(text_to_html("a<b\n\nc"), "<p>a&lt;b</p><p>c</p>");
        assert_eq!(
            text_to_html("Hello,\r\n\r\n\r\nline one\nline two  \n\n"),
            "<p>Hello,</p><p>line one<br>line two</p>"
        );
        assert_eq!(text_to_html(" \n\n"), "");
    }

    #[test]
    fn snippet_cut() {
        assert_eq!(make_snippet("  a   b  ", 10), "a b");
        let s = make_snippet("one two three four five six", 12);
        assert!(s.ends_with('…'));
        assert!(s.chars().count() <= 13);
    }

    #[test]
    fn months() {
        assert_eq!(month_key(0), "1970-01");
        assert_eq!(month_key(1_733_875_200_000), "2024-12");
        assert_eq!(month_key(951_782_400_000), "2000-02");
    }

    #[test]
    fn auth_results() {
        assert!(auth_results_pass(
            "mx.example; dkim=pass header.d=example.org"
        ));
        assert!(!auth_results_pass("mx.example; dkim=fail; spf=softfail"));
    }
}
