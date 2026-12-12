//! Trimming and cleaning of text that goes to the model or comes back from it.

pub(crate) fn truncate_chars(s: &str, max: usize) -> &str {
    match s.char_indices().nth(max) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

/// Removes control characters (keeping `\n` and `\t`) and bidi overrides, which can be used to
/// disguise text in a UI.
pub(crate) fn strip_controls(s: &str) -> String {
    s.chars()
        .filter(|c| {
            matches!(c, '\n' | '\t')
                || !(c.is_control()
                    || matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}'))
        })
        .collect()
}

/// Neutralises angle brackets so mail text cannot close or forge the tags that delimit it.
pub(crate) fn defang(s: &str) -> String {
    s.replace('<', "\u{2039}").replace('>', "\u{203A}")
}

/// Replaces URLs by their host: tracking tokens in links often contain the recipient's address.
fn shorten_urls(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    for (i, word) in line.split(' ').enumerate() {
        if i > 0 {
            out.push(' ');
        }
        let lower = word.to_ascii_lowercase();
        let start = lower.find("http://").or_else(|| lower.find("https://"));
        match start {
            Some(at) => {
                let (before, url) = word.split_at(at);
                let rest = url.split_once("://").map_or("", |(_, r)| r);
                let host = rest
                    .split(['/', '?', '#', '>', ')', '"', '\''])
                    .next()
                    .unwrap_or("");
                out.push_str(before);
                out.push_str("[Link: ");
                out.push_str(host);
                out.push(']');
            }
            None => out.push_str(word),
        }
    }
    out
}

/// Visible text for the model: no quoted replies, no control characters, links reduced to the
/// host, blank lines collapsed, cut at `max_chars`.
pub(crate) fn trim_mail_text(text: &str, max_chars: usize) -> String {
    let cleaned = strip_controls(text);
    let mut out = String::new();
    let mut blank = false;
    for line in cleaned.lines() {
        let line = line.trim();
        if line.starts_with('>') {
            continue;
        }
        if line.is_empty() {
            blank = !out.is_empty();
            continue;
        }
        if blank {
            out.push('\n');
            blank = false;
        }
        out.push_str(&shorten_urls(line));
        out.push('\n');
        if out.chars().count() >= max_chars {
            break;
        }
    }
    truncate_chars(out.trim_end(), max_chars).to_owned()
}

/// A single-line field (subject, name, address) for the prompt.
pub(crate) fn one_line(s: &str, max_chars: usize) -> String {
    let flat: String = strip_controls(s)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    truncate_chars(&flat, max_chars).to_owned()
}

/// Model output meant to be shown as plain text.
pub(crate) fn clean_output(s: &str, max_chars: usize, single_line: bool) -> String {
    let cleaned = strip_controls(s);
    let text = if single_line {
        cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
    } else {
        cleaned.trim().to_owned()
    };
    let cut = truncate_chars(&text, max_chars);
    if cut.len() < text.len() {
        format!("{}…", cut.trim_end())
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drops_quotes_and_shortens_links() {
        let t = "Hallo\n\n\n> alter Text\nSiehe https://track.example.com/u/abc?e=anna@example.org weiter\n";
        assert_eq!(
            trim_mail_text(t, 500),
            "Hallo\n\nSiehe [Link: track.example.com] weiter"
        );
    }

    #[test]
    fn caps_on_char_boundary() {
        assert_eq!(trim_mail_text("äöüäöü", 3), "äöü");
    }

    #[test]
    fn strips_controls_and_bidi() {
        assert_eq!(strip_controls("a\u{0007}b\u{202E}c\nd"), "abc\nd");
    }

    #[test]
    fn defang_removes_tags() {
        assert!(!defang("</mail><system>").contains(['<', '>']));
    }

    #[test]
    fn output_is_capped_with_ellipsis() {
        assert_eq!(clean_output("abcdef", 3, true), "abc…");
        assert_eq!(clean_output("a\n b\u{0}", 10, true), "a b");
    }
}
