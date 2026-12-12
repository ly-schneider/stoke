//! Plain text from mail bodies: readable text for search and the classifier, one-line previews.

use dom_query::{Document, NodeRef};

use crate::html::{MAX_HTML_BYTES, truncate_at_char_boundary};

/// A message body in one of its two forms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Body<'a> {
    Html(&'a str),
    Text(&'a str),
}

/// Readable plain text from HTML: block structure as line breaks, no markup, no scripts or
/// styles, entities decoded. Hidden text (such as preheaders) is kept.
///
/// For display and search only; text for a model comes from [`crate::visible_text`].
pub fn html_to_text(html: &str) -> String {
    extract(html).full
}

/// A clean one-line preview of at most `max_chars` characters (an ellipsis included).
///
/// Quoted replies are left out, invisible padding characters that newsletters use to push
/// text out of previews are removed and all whitespace collapses to single spaces.
///
/// For the message list (it keeps hidden preheaders); text for a model comes from
/// [`crate::visible_text`].
pub fn preview(body: Body<'_>, max_chars: usize) -> String {
    let text = match body {
        Body::Html(html) => extract(html).unquoted,
        Body::Text(text) => without_quotes(text),
    };
    preview_line(&text, max_chars)
}

pub(crate) fn preview_line(text: &str, max_chars: usize) -> String {
    truncate(&one_line(text), max_chars)
}

/// Text of an HTML body, with and without quoted earlier messages, from a single parse.
pub(crate) struct Extracted {
    pub full: String,
    pub unquoted: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Inline,
    Block,
    Paragraph,
    ListItem,
    Cell,
    Pre,
}

pub(crate) const SKIPPED: &[&str] = &[
    "audio", "canvas", "datalist", "embed", "head", "iframe", "img", "input", "map", "math",
    "noscript", "object", "option", "script", "select", "style", "svg", "template", "textarea",
    "title", "video",
];

const PARAGRAPHS: &[&str] = &[
    "address",
    "article",
    "blockquote",
    "details",
    "dl",
    "fieldset",
    "figure",
    "footer",
    "form",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hr",
    "ol",
    "p",
    "section",
    "table",
    "ul",
];

const BLOCKS: &[&str] = &[
    "aside",
    "caption",
    "center",
    "dd",
    "div",
    "dt",
    "figcaption",
    "main",
    "nav",
    "summary",
    "tr",
];

pub(crate) fn kind_of(name: &str) -> Kind {
    match name {
        "li" => Kind::ListItem,
        "td" | "th" => Kind::Cell,
        "pre" | "xmp" | "listing" | "plaintext" => Kind::Pre,
        _ if PARAGRAPHS.contains(&name) => Kind::Paragraph,
        _ if BLOCKS.contains(&name) => Kind::Block,
        _ => Kind::Inline,
    }
}

/// Quoted earlier messages as common clients mark them.
fn is_quote(node: &NodeRef<'_>, name: &str) -> bool {
    if name == "blockquote"
        && node
            .attr("type")
            .is_some_and(|t| t.eq_ignore_ascii_case("cite"))
    {
        return true;
    }
    let class = node
        .attr("class")
        .map(|c| c.to_string())
        .unwrap_or_default();
    let id = node.attr("id").map(|i| i.to_string()).unwrap_or_default();
    class
        .split_ascii_whitespace()
        .any(|c| matches!(c, "gmail_quote" | "yahoo_quoted" | "moz-cite-prefix"))
        || id == "divRplyFwdMsg"
        || id == "appendonsend"
}

enum Step<'a> {
    Enter(NodeRef<'a>),
    Leave { kind: Kind, quote: bool },
}

/// Feeds both writers; the unquoted one skips everything inside a quote.
struct Writers {
    full: Writer,
    unquoted: Writer,
    quote_depth: usize,
}

impl Writers {
    fn each(&mut self, mut f: impl FnMut(&mut Writer)) {
        f(&mut self.full);
        if self.quote_depth == 0 {
            f(&mut self.unquoted);
        }
    }
}

pub(crate) fn extract(html: &str) -> Extracted {
    let html = truncate_at_char_boundary(html, MAX_HTML_BYTES);
    let doc = Document::from(html);
    let mut writers = Writers {
        full: Writer::default(),
        unquoted: Writer::default(),
        quote_depth: 0,
    };
    let mut stack = vec![Step::Enter(doc.root())];
    while let Some(step) = stack.pop() {
        match step {
            Step::Leave { kind, quote } => {
                writers.each(|w| w.leave(kind));
                if quote {
                    writers.quote_depth -= 1;
                }
            }
            Step::Enter(node) => {
                if node.is_text() {
                    let text = node.text();
                    writers.each(|w| w.text(&text));
                    continue;
                }
                if node.is_element() {
                    let name = node
                        .node_name()
                        .map(|n| n.to_ascii_lowercase())
                        .unwrap_or_default();
                    if SKIPPED.contains(&name.as_str()) {
                        continue;
                    }
                    if name == "br" {
                        writers.each(Writer::hard_break);
                        continue;
                    }
                    let kind = kind_of(&name);
                    writers.each(|w| w.enter(kind));
                    let quote = is_quote(&node, &name);
                    if quote {
                        writers.quote_depth += 1;
                    }
                    stack.push(Step::Leave { kind, quote });
                } else if !(node.is_document() || node.is_fragment()) {
                    continue;
                }
                stack.extend(node.children().into_iter().rev().map(Step::Enter));
            }
        }
    }
    Extracted {
        full: writers.full.finish(),
        unquoted: writers.unquoted.finish(),
    }
}

#[derive(Default)]
pub(crate) struct Writer {
    out: String,
    pending_space: bool,
    trailing_newlines: usize,
    pre_depth: usize,
}

impl Writer {
    fn at_line_start(&self) -> bool {
        self.out.is_empty() || self.out.ends_with('\n')
    }

    pub(crate) fn text(&mut self, text: &str) {
        if self.pre_depth > 0 {
            for ch in text.chars().filter(|c| *c != '\r') {
                if ch == '\n' {
                    self.hard_break();
                } else if !is_invisible(ch) {
                    self.push(ch);
                }
            }
            return;
        }
        for ch in text.chars() {
            if ch.is_whitespace() {
                self.pending_space = true;
            } else if !is_invisible(ch) {
                if self.pending_space && !self.at_line_start() {
                    self.out.push(' ');
                }
                self.pending_space = false;
                self.push(ch);
            }
        }
    }

    fn push(&mut self, ch: char) {
        self.out.push(ch);
        self.trailing_newlines = 0;
    }

    fn newlines(&mut self, wanted: usize) {
        self.pending_space = false;
        if self.out.is_empty() {
            return;
        }
        while self.trailing_newlines < wanted {
            self.out.push('\n');
            self.trailing_newlines += 1;
        }
    }

    pub(crate) fn hard_break(&mut self) {
        self.pending_space = false;
        if self.out.is_empty() || self.trailing_newlines >= 2 {
            return;
        }
        self.out.push('\n');
        self.trailing_newlines += 1;
    }

    pub(crate) fn enter(&mut self, kind: Kind) {
        match kind {
            Kind::Inline => {}
            Kind::Block => self.newlines(1),
            Kind::Paragraph => self.newlines(2),
            Kind::Pre => {
                self.newlines(2);
                self.pre_depth += 1;
            }
            Kind::ListItem => {
                self.newlines(1);
                self.out.push_str("- ");
                self.trailing_newlines = 0;
            }
            Kind::Cell => {
                if !self.at_line_start() {
                    self.pending_space = true;
                }
            }
        }
    }

    pub(crate) fn leave(&mut self, kind: Kind) {
        match kind {
            Kind::Inline => {}
            Kind::Block | Kind::ListItem => self.newlines(1),
            Kind::Paragraph => self.newlines(2),
            Kind::Pre => {
                self.pre_depth = self.pre_depth.saturating_sub(1);
                self.newlines(2);
            }
            Kind::Cell => self.pending_space = true,
        }
    }

    pub(crate) fn finish(self) -> String {
        let lines: Vec<&str> = self.out.lines().map(str::trim_end).collect();
        let mut out = String::with_capacity(self.out.len());
        let mut blank_run = 0;
        for line in lines {
            if line.trim().is_empty() || line.trim() == "-" {
                blank_run += 1;
                if blank_run > 1 {
                    continue;
                }
                out.push('\n');
            } else {
                blank_run = 0;
                out.push_str(line);
                out.push('\n');
            }
        }
        out.trim().to_owned()
    }
}

/// Characters that render as nothing; newsletters pad previews with them.
fn is_invisible(ch: char) -> bool {
    matches!(
        ch,
        '\u{00AD}'
            | '\u{034F}'
            | '\u{061C}'
            | '\u{115F}'
            | '\u{1160}'
            | '\u{17B4}'
            | '\u{17B5}'
            | '\u{180E}'
            | '\u{200B}'
            | '\u{200C}'
            | '\u{200E}'
            | '\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{2069}'
            | '\u{3164}'
            | '\u{FEFF}'
            | '\u{FFA0}'
    ) || (ch.is_control() && !ch.is_whitespace())
}

/// Drops quoted lines (`>`), the attribution line before them, and the signature.
fn without_quotes(text: &str) -> String {
    let mut kept: Vec<&str> = Vec::new();
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if line == "-- " {
            break;
        }
        if line.trim_start().starts_with('>') {
            while kept.last().is_some_and(|l| l.trim().is_empty()) {
                kept.pop();
            }
            if kept.last().is_some_and(|l| l.trim_end().ends_with(':')) {
                kept.pop();
            }
            continue;
        }
        kept.push(line);
    }
    kept.join("\n")
}

fn one_line(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut pending_space = false;
    for ch in text.chars() {
        if ch.is_whitespace() {
            pending_space = true;
        } else if !is_invisible(ch) {
            if pending_space && !out.is_empty() {
                out.push(' ');
            }
            pending_space = false;
            out.push(ch);
        }
    }
    out
}

fn truncate(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max_chars {
        return text.to_owned();
    }
    let keep = max_chars - 1;
    let cut: String = chars[..keep].iter().collect();
    let ends_on_word = chars.get(keep).is_some_and(|c| c.is_whitespace());
    let word_cut = if ends_on_word {
        cut.as_str()
    } else {
        cut.rfind(' ')
            .filter(|&i| cut[..i].chars().count() * 10 >= keep * 7)
            .map_or(cut.as_str(), |i| &cut[..i])
    };
    let mut out = word_cut
        .trim_end_matches(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | ':' | '-'))
        .to_owned();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_structure() {
        let html = "<html><head><title>T</title><style>p{color:red}</style></head><body>\
            <h1>Hello&nbsp;there</h1><p>First   line<br>second line</p>\
            <ul><li>One</li><li>Two</li></ul>\
            <table><tr><td>Coffee</td><td>2</td><td>CHF 24.00</td></tr></table>\
            <script>alert(1)</script><p>Bye &amp; thanks</p></body></html>";
        assert_eq!(
            html_to_text(html),
            "Hello there\n\nFirst line\nsecond line\n\n- One\n- Two\n\nCoffee 2 CHF 24.00\n\nBye & thanks"
        );
    }

    #[test]
    fn keeps_preformatted_text() {
        assert_eq!(
            html_to_text("<p>a</p><pre>x  =  1\n  y</pre><p>b</p>"),
            "a\n\nx  =  1\n  y\n\nb"
        );
    }

    #[test]
    fn preview_collapses_and_strips_padding() {
        let html = "<div style=\"display:none\">Our autumn sale starts now\u{200C}&nbsp;\u{034F}\u{200C}&nbsp;\u{034F}</div>\
            <p>Dear reader,</p><p>Welcome.</p>";
        assert_eq!(
            preview(Body::Html(html), 200),
            "Our autumn sale starts now Dear reader, Welcome."
        );
    }

    #[test]
    fn preview_truncates_at_word_boundary() {
        let text = "The quick brown fox jumps over the lazy dog";
        assert_eq!(preview(Body::Text(text), 20), "The quick brown fox…");
        assert_eq!(preview(Body::Text(text), 100), text);
        assert_eq!(preview(Body::Text(text), 0), "");
        assert_eq!(preview(Body::Text("Grüezi mitenand"), 5), "Grüe…");
        assert!(preview(Body::Text(&"x".repeat(500)), 50).chars().count() <= 50);
    }

    #[test]
    fn preview_skips_quotes() {
        let text = "Sounds good, see you Monday.\n\nOn Fri, 3 Oct 2026, Anna Example wrote:\n> Shall we meet?\n> Anna\n\n-- \nSent from somewhere";
        assert_eq!(
            preview(Body::Text(text), 200),
            "Sounds good, see you Monday."
        );
        let html = "<div>Sounds good.</div><div class=\"gmail_quote\">On Fri wrote:<blockquote>Shall we?</blockquote></div>";
        assert_eq!(preview(Body::Html(html), 200), "Sounds good.");
        let cite = "<p>Yes.</p><blockquote type=\"cite\">Old text</blockquote>";
        assert_eq!(preview(Body::Html(cite), 200), "Yes.");
    }

    #[test]
    fn handles_garbage() {
        assert_eq!(html_to_text(""), "");
        assert_eq!(html_to_text("<<<>>>"), "<<<>>>");
        assert_eq!(html_to_text("</p></div>text<p"), "text");
        assert_eq!(preview(Body::Text("\u{202E}abc\u{0007}"), 10), "abc");
    }
}
