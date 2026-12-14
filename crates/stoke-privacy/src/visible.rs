//! Visible text: only what a reader sees when the sanitised mail is displayed, for text that
//! goes to a model.
//!
//! The judgement runs on the sanitiser's output, so it sees exactly the markup and CSS that
//! reach the iframe: inline styles, the cleaned `<style>` block (with `@media` evaluated for the
//! reading pane, see [`crate::media`]), legacy attributes. It walks the tree with a small
//! cascade (specificity, `!important`, inheritance, `var()`) over the handful of properties
//! that can hide text, and drops a subtree as soon as it cannot be seen.
//!
//! Colours are judged against declared background colours on a white page. Background images
//! are ignored: remote ones are blocked by default and none of them has a known colour, so a
//! light headline that relies on a hero image without a fallback colour is dropped. That is
//! the safe direction for text that goes to a model.

use std::collections::HashMap;
use std::rc::Rc;

use cssparser::{Delimiter, ParseError, Parser, Token};
use dom_query::{Document, Matcher, NodeRef};

use crate::chars::strip_invisible;
use crate::color::{self, BLACK, Rgba, WHITE};
use crate::model::Policy;
use crate::text::{Kind, SKIPPED, Writer, kind_of};
use crate::{css, html, media};

const ROOT_FONT_PX: f64 = 16.0;
const MIN_FONT_PX: f64 = 6.0;
const MIN_OPACITY: f64 = 0.1;
/// WCAG contrast below this is indistinguishable from the background (`#f2f2f2` on white).
const MIN_CONTRAST: f64 = 1.15;
// The extractor has no layout engine. Omit large negative offsets and offsets beyond the pane.
const OFFSCREEN_BEFORE_PX: f64 = -384.0;
const OFFSCREEN_AFTER_PX: f64 = media::VIEWPORT_WIDTH;
// The WebKit fill can survive Stoke's dark-mode `color` override. Match --bg-pane in tokens.css.
const DARK_PANE: Rgba = Rgba {
    r: 26.0 / 255.0,
    g: 26.0 / 255.0,
    b: 25.0 / 255.0,
    a: 1.0,
};
const MIN_SCALE: f64 = 0.1;
/// No property that can hide text needs a longer value; longer ones (and `var()` expansions
/// that grow past this) are ignored so a huge custom property cannot cost time per element.
const MAX_VALUE_LEN: usize = 4096;
/// Rules times elements; beyond this the stylesheet cannot be evaluated and nothing is
/// returned rather than text that might be hidden.
pub(crate) const MATCH_BUDGET: usize = 5_000_000;

const ORIGIN_UA: u8 = 0;
const ORIGIN_PRESENTATIONAL: u8 = 1;
const ORIGIN_SHEET: u8 = 2;
const ORIGIN_INLINE: u8 = 3;

/// The text a reader would see when the mail is displayed: no hidden elements, no text that
/// blends into its background, no zero-size or off-screen text, no `alt` text, no invisible
/// characters. Layout as in [`crate::html_to_text`].
///
/// For text that goes to a model (MCP, classifier, summaries). Not for display: the message
/// list preview keeps hidden preheaders on purpose.
pub fn visible_text(html: &str) -> String {
    let sanitized = html::sanitize(html, &Policy::default());
    extract(&sanitized.html, MATCH_BUDGET)
}

/// Visible text of HTML that already went through the sanitiser.
pub(crate) fn extract(sanitized: &str, budget: usize) -> String {
    let doc = Document::from(sanitized);
    let rules = stylesheet_rules(&doc);
    let elements = doc
        .root()
        .descendants_it()
        .filter(|n| n.is_element())
        .count();
    if rules.len().saturating_mul(elements) > budget {
        return String::new();
    }

    let mut writer = Writer::default();
    let mut stack = vec![Step::Enter(doc.root(), Rc::new(Computed::root()))];
    while let Some(step) = stack.pop() {
        let (node, parent) = match step {
            Step::Leave(kind) => {
                writer.leave(kind);
                continue;
            }
            Step::Enter(node, parent) => (node, parent),
        };
        if node.is_text() {
            if parent.text_visible() {
                writer.text(&strip_invisible(&node.text()));
            }
            continue;
        }
        if !node.is_element() {
            if node.is_document() || node.is_fragment() {
                push_children(&mut stack, &node, &parent, false);
            }
            continue;
        }
        let name = node
            .node_name()
            .map(|n| n.to_ascii_lowercase())
            .unwrap_or_default();
        if SKIPPED.contains(&name.as_str())
            || name == "rp"
            || node.has_attr("data-stoke-placeholder")
        {
            continue;
        }
        if name == "br" {
            writer.hard_break();
            continue;
        }
        if rules
            .iter()
            .any(|rule| rule.uncertain_condition && node.is_match(&rule.matcher))
        {
            continue;
        }
        let declared = cascade(&node, &name, &rules);
        let Some(style) = compute(&name, &parent, &declared) else {
            continue;
        };
        let kind = kind_of(&name);
        writer.enter(kind);
        stack.push(Step::Leave(kind));
        let closed_details = name == "details" && !node.has_attr("open");
        push_children(&mut stack, &node, &Rc::new(style), closed_details);
    }
    strip_invisible(&writer.finish())
}

enum Step<'a> {
    Enter(NodeRef<'a>, Rc<Computed>),
    Leave(Kind),
}

/// A closed `<details>` shows only its first `<summary>`.
fn push_children<'a>(
    stack: &mut Vec<Step<'a>>,
    node: &NodeRef<'a>,
    style: &Rc<Computed>,
    closed_details: bool,
) {
    let mut children = node.children();
    if closed_details {
        children = children
            .into_iter()
            .filter(|c| c.has_name("summary"))
            .take(1)
            .collect();
    }
    stack.extend(
        children
            .into_iter()
            .rev()
            .map(|c| Step::Enter(c, Rc::clone(style))),
    );
}

/// Inherited state that decides whether a text node can be seen.
#[derive(Debug, Clone)]
struct Computed {
    font_size: f64,
    zoom: f64,
    scale: f64,
    line_height: LineHeight,
    opacity: f64,
    visibility_hidden: bool,
    color: Option<Rgba>,
    fill: Option<Rgba>,
    color_uncertain: bool,
    fill_uncertain: bool,
    /// Opaque colour behind the text: the nearest declared background on a white page.
    background: Rgba,
    background_uncertain: bool,
    vars: Rc<HashMap<String, String>>,
}

#[derive(Debug, Clone, Copy)]
enum LineHeight {
    Normal,
    Number(f64),
    Length(f64),
    Unknown,
}

impl LineHeight {
    fn px(self, font_size: f64) -> f64 {
        match self {
            Self::Normal => font_size * 1.2,
            Self::Number(value) => font_size * value,
            Self::Length(value) => value,
            Self::Unknown => f64::NAN,
        }
    }
}

impl Computed {
    fn root() -> Self {
        Self {
            font_size: ROOT_FONT_PX,
            zoom: 1.0,
            scale: 1.0,
            line_height: LineHeight::Normal,
            opacity: 1.0,
            visibility_hidden: false,
            color: None,
            fill: None,
            color_uncertain: false,
            fill_uncertain: false,
            background: WHITE,
            background_uncertain: false,
            vars: Rc::new(HashMap::new()),
        }
    }

    fn text_visible(&self) -> bool {
        if self.visibility_hidden
            || self.font_size * self.zoom * self.scale < MIN_FONT_PX
            || self.color_uncertain
            || self.fill_uncertain
            || self.background_uncertain
        {
            return false;
        }
        let ink = self.fill.or(self.color).unwrap_or(BLACK);
        if ink.a * self.opacity < MIN_OPACITY {
            return false;
        }
        if self.fill.is_some() && color::contrast(ink.over(DARK_PANE), DARK_PANE) < MIN_CONTRAST {
            return false;
        }
        color::contrast(ink.over(self.background), self.background) >= MIN_CONTRAST
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Priority {
    important: bool,
    origin: u8,
    specificity: u32,
    order: usize,
}

struct Declaration {
    name: String,
    value: String,
    important: bool,
}

struct Rule {
    matcher: Matcher,
    specificity: u32,
    order: usize,
    uncertain_condition: bool,
    declarations: Rc<[Declaration]>,
}

/// The winning value of each relevant property for one element.
struct Declared(HashMap<String, (Priority, String)>);

impl Declared {
    fn add(&mut self, name: &str, value: &str, priority: Priority) {
        match self.0.get(name) {
            Some((existing, _)) if *existing > priority => {}
            _ => {
                self.0.insert(name.to_owned(), (priority, value.to_owned()));
            }
        }
    }

    fn priority(&self, name: &str) -> Option<Priority> {
        self.0.get(name).map(|(p, _)| *p)
    }

    fn raw(&self, name: &str) -> Option<&str> {
        self.0.get(name).map(|(_, v)| v.as_str())
    }
}

/// Properties that can hide text, and custom properties they may reference.
const RELEVANT: &[&str] = &[
    "background",
    "background-color",
    "background-image",
    "bottom",
    "clip-path",
    "color",
    "content-visibility",
    "display",
    "filter",
    "float",
    "font",
    "font-size",
    "height",
    "left",
    "line-height",
    "margin",
    "margin-left",
    "margin-top",
    "max-height",
    "max-width",
    "mso-hide",
    "mask",
    "mask-image",
    "mix-blend-mode",
    "backdrop-filter",
    "opacity",
    "overflow",
    "overflow-x",
    "overflow-y",
    "position",
    "right",
    "scale",
    "text-indent",
    "top",
    "transform",
    "translate",
    "visibility",
    "width",
    "zoom",
    "-webkit-clip-path",
    "-webkit-mask",
    "-webkit-mask-image",
    "-webkit-transform",
    "-webkit-text-fill-color",
];

fn relevant(name: &str) -> bool {
    name.starts_with("--") || RELEVANT.contains(&name)
}

fn declarations(block: &str) -> Vec<Declaration> {
    css::declarations(block)
        .into_iter()
        .filter(|(name, value)| relevant(name) && value.len() <= MAX_VALUE_LEN)
        .map(|(name, value)| {
            let trimmed = value.trim_end();
            match trimmed
                .strip_suffix("important")
                .map(str::trim_end)
                .and_then(|v| v.strip_suffix('!'))
            {
                Some(v) => Declaration {
                    name,
                    value: v.trim().to_owned(),
                    important: true,
                },
                None => Declaration {
                    name,
                    value: trimmed.to_owned(),
                    important: false,
                },
            }
        })
        .collect()
}

fn stylesheet_rules(doc: &Document) -> Vec<Rule> {
    let mut rules = Vec::new();
    for node in doc.root().descendants_it() {
        if node.has_name("style") {
            let css = node.text();
            let mut parser = Parser::new(&css);
            rule_list(&mut parser, &mut rules, false);
        }
    }
    rules
}

fn skip_to_block(p: &mut Parser<'_>, delimiters: cssparser::Delimiters) {
    let _ = p.parse_until_before(delimiters, |p| {
        while p.next().is_ok() {}
        Ok::<_, ParseError<()>>(())
    });
}

fn rule_list(p: &mut Parser<'_>, rules: &mut Vec<Rule>, uncertain_condition: bool) {
    loop {
        p.skip_whitespace();
        let start = p.state();
        let token = match p.next() {
            Ok(token) => token.clone(),
            Err(_) => break,
        };
        if let Token::AtKeyword(name) = token {
            let prelude_start = p.position();
            skip_to_block(p, Delimiter::CurlyBracketBlock | Delimiter::Semicolon);
            let prelude = p.slice_from(prelude_start).to_owned();
            if !matches!(p.next(), Ok(Token::CurlyBracketBlock)) {
                continue;
            }
            let (applies, condition_uncertain) = match name.to_ascii_lowercase().as_str() {
                "media" => match media::evaluate(&prelude) {
                    Some(matches) => (matches, false),
                    None => (true, true),
                },
                "supports" | "layer" | "container" => (true, true),
                _ => (false, false),
            };
            let _ = p.parse_nested_block(|p| {
                if applies {
                    rule_list(p, rules, uncertain_condition || condition_uncertain);
                }
                Ok::<_, ParseError<()>>(())
            });
        } else {
            p.reset(&start);
            let selector_start = p.position();
            skip_to_block(p, Delimiter::CurlyBracketBlock);
            let selectors = p.slice_from(selector_start).to_owned();
            if !matches!(p.next(), Ok(Token::CurlyBracketBlock)) {
                if p.position() == start.position() {
                    break;
                }
                continue;
            }
            let mut body = String::new();
            let _ = p.parse_nested_block(|p| {
                let body_start = p.position();
                while p.next().is_ok() {}
                body = p.slice_from(body_start).to_owned();
                Ok::<_, ParseError<()>>(())
            });
            add_rules(&selectors, &body, rules, uncertain_condition);
        }
    }
}

fn add_rules(selectors: &str, body: &str, rules: &mut Vec<Rule>, uncertain_condition: bool) {
    let declarations: Rc<[Declaration]> = declarations(body).into();
    if declarations.is_empty() {
        return;
    }
    let mut parser = Parser::new(selectors);
    let list: Vec<String> = parser.parse_comma_separated_ignoring_errors(|p| {
        let start = p.position();
        while p.next().is_ok() {}
        Ok::<_, ParseError<()>>(p.slice_from(start).trim().to_owned())
    });
    for selector in list {
        if !applies_to_elements(&selector) {
            continue;
        }
        let Ok(matcher) = Matcher::new(&selector) else {
            continue;
        };
        rules.push(Rule {
            matcher,
            specificity: specificity(&selector),
            order: rules.len(),
            uncertain_condition,
            declarations: Rc::clone(&declarations),
        });
    }
}

/// Pseudo-elements style generated boxes, not the element; `:contains` and friends are
/// `dom_query` extensions a browser ignores.
fn applies_to_elements(selector: &str) -> bool {
    let lower = selector.to_ascii_lowercase();
    ![
        "::",
        ":before",
        ":after",
        ":first-line",
        ":first-letter",
        ":contains",
        ":has-text",
        ":only-text",
    ]
    .iter()
    .any(|p| lower.contains(p))
}

/// Specificity packed as `a * 10_000 + b * 100 + c`.
fn specificity(selector: &str) -> u32 {
    let mut parser = Parser::new(selector);
    let (a, b, c) = count_specificity(&mut parser);
    a.min(99) * 10_000 + b.min(99) * 100 + c.min(99)
}

fn count_specificity(p: &mut Parser<'_>) -> (u32, u32, u32) {
    let (mut a, mut b, mut c) = (0u32, 0u32, 0u32);
    let mut after_dot = false;
    let mut after_colon = false;
    while let Ok(token) = p.next_including_whitespace() {
        let token = token.clone();
        let (dot, colon) = (after_dot, after_colon);
        after_dot = false;
        after_colon = false;
        match token {
            Token::IDHash(_) => a += 1,
            Token::Delim('.') => after_dot = true,
            Token::Colon => after_colon = true,
            Token::Ident(_) if dot || colon => b += 1,
            Token::Ident(_) => c += 1,
            Token::SquareBracketBlock => b += 1,
            Token::Function(name) if colon => match name.to_ascii_lowercase().as_str() {
                "where" => {}
                "not" | "is" | "matches" | "has" | "-webkit-any" | "-moz-any" => {
                    let inner = p
                        .parse_nested_block(|p| Ok::<_, ParseError<()>>(count_specificity(p)))
                        .unwrap_or_default();
                    a += inner.0;
                    b += inner.1;
                    c += inner.2;
                }
                _ => b += 1,
            },
            _ => {}
        }
    }
    (a, b, c)
}

fn cascade(node: &NodeRef<'_>, name: &str, rules: &[Rule]) -> Declared {
    let mut declared = Declared(HashMap::new());
    let ua = |order| Priority {
        important: false,
        origin: ORIGIN_UA,
        specificity: 0,
        order,
    };
    let presentational = |order| Priority {
        important: false,
        origin: ORIGIN_PRESENTATIONAL,
        specificity: 0,
        order,
    };
    if node.has_attr("hidden") {
        declared.add("display", "none", ua(0));
    }
    if let Some(bg) = node.attr("bgcolor") {
        declared.add(
            "background-color",
            &bg.to_ascii_lowercase(),
            presentational(0),
        );
    }
    if name == "font" {
        if let Some(c) = node.attr("color") {
            declared.add("color", &c.to_ascii_lowercase(), presentational(1));
        }
        if let Some(size) = node.attr("size").and_then(|s| legacy_font_size(&s)) {
            declared.add("font-size", &format!("{size}px"), presentational(2));
        }
    }
    for rule in rules {
        if node.is_match(&rule.matcher) {
            for d in rule.declarations.iter() {
                let priority = Priority {
                    important: d.important,
                    origin: ORIGIN_SHEET,
                    specificity: rule.specificity,
                    order: rule.order,
                };
                declared.add(&d.name, &d.value, priority);
            }
        }
    }
    if let Some(style) = node.attr("style") {
        for (order, d) in declarations(&style).into_iter().enumerate() {
            let priority = Priority {
                important: d.important,
                origin: ORIGIN_INLINE,
                specificity: 0,
                order,
            };
            declared.add(&d.name, &d.value, priority);
        }
    }
    declared
}

/// `<font size>`: 1–7, or relative to the default 3.
fn legacy_font_size(size: &str) -> Option<f64> {
    let size = size.trim();
    let n: i32 = if let Some(rel) = size.strip_prefix('+') {
        3 + rel.parse::<i32>().ok()?
    } else if let Some(rel) = size.strip_prefix('-') {
        3 - rel.parse::<i32>().ok()?
    } else {
        size.parse().ok()?
    };
    Some(match n.clamp(1, 7) {
        1 => 10.0,
        2 => 13.0,
        3 => 16.0,
        4 => 18.0,
        5 => 24.0,
        6 => 32.0,
        _ => 48.0,
    })
}

/// Substitutes `var(--name, fallback)`. `None` if a reference cannot be resolved, which a
/// browser treats as if the declaration were absent.
fn resolve_vars(value: &str, vars: &HashMap<String, String>) -> Option<String> {
    let mut value = value.to_owned();
    for _ in 0..16 {
        let Some(start) = value.find("var(") else {
            return Some(value);
        };
        let inner_start = start + 4;
        let mut depth = 1usize;
        let mut end = None;
        for (i, ch) in value[inner_start..].char_indices() {
            match ch {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(inner_start + i);
                        break;
                    }
                }
                _ => {}
            }
        }
        let end = end?;
        let inner = &value[inner_start..end];
        let (name, fallback) = match inner.split_once(',') {
            Some((name, fallback)) => (name.trim(), Some(fallback.trim())),
            None => (inner.trim(), None),
        };
        let replacement = vars.get(name).map(String::as_str).or(fallback)?;
        if value.len() + replacement.len() > MAX_VALUE_LEN {
            return None;
        }
        value = format!("{}{}{}", &value[..start], replacement, &value[end + 1..]);
    }
    None
}

struct Lookup<'d> {
    declared: &'d Declared,
    vars: Rc<HashMap<String, String>>,
}

impl Lookup<'_> {
    fn get(&self, name: &str) -> Option<String> {
        let raw = self.declared.raw(name)?;
        resolve_vars(raw, &self.vars).filter(|v| !v.is_empty())
    }

    /// The value of whichever of the two properties won the cascade.
    fn winner(&self, a: &str, b: &str) -> Option<String> {
        match (self.declared.priority(a), self.declared.priority(b)) {
            (Some(pa), Some(pb)) if pb > pa => self.get(b),
            (Some(_), _) => self.get(a),
            (None, Some(_)) => self.get(b),
            (None, None) => None,
        }
    }
}

const BLOCK_ELEMENTS: &[&str] = &[
    "address",
    "article",
    "aside",
    "blockquote",
    "body",
    "center",
    "dd",
    "details",
    "dialog",
    "dir",
    "div",
    "dl",
    "dt",
    "fieldset",
    "figcaption",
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
    "hgroup",
    "hr",
    "html",
    "li",
    "main",
    "menu",
    "nav",
    "ol",
    "p",
    "pre",
    "section",
    "summary",
    "ul",
];

/// Boxes that clip with `overflow` and honour `width`/`height`; inline and table boxes do not.
fn is_box(display: Option<&str>, name: &str) -> bool {
    match display {
        Some(d) => d.split_whitespace().any(|w| {
            matches!(
                w,
                "block"
                    | "inline-block"
                    | "flex"
                    | "inline-flex"
                    | "grid"
                    | "inline-grid"
                    | "list-item"
                    | "flow-root"
                    | "-webkit-box"
                    | "-webkit-inline-box"
            )
        }),
        None => BLOCK_ELEMENTS.contains(&name),
    }
}

fn number(value: &str) -> Option<f64> {
    value.trim().parse::<f64>().ok().filter(|n| n.is_finite())
}

fn number_or_percent(value: &str) -> Option<f64> {
    let value = value.trim();
    match value.strip_suffix('%') {
        Some(p) => number(p).map(|p| p / 100.0),
        None => number(value),
    }
}

/// An absolute or font-relative length in px; `None` for percentages, `auto`, `calc()`.
fn length_px(value: &str, font_px: f64) -> Option<f64> {
    let value = value.trim();
    let split = value
        .find(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | '-' | '+')))
        .unwrap_or(value.len());
    let (num, unit) = value.split_at(split);
    let n = number(num)?;
    let px = match unit {
        "" if n == 0.0 => 0.0,
        "px" => n,
        "pt" => n * 4.0 / 3.0,
        "pc" => n * 16.0,
        "in" => n * 96.0,
        "cm" => n * 96.0 / 2.54,
        "mm" => n * 96.0 / 25.4,
        "q" => n * 96.0 / 101.6,
        "em" => n * font_px,
        "rem" => n * ROOT_FONT_PX,
        "ex" | "ch" => n * font_px / 2.0,
        "vw" | "vmin" => n * media::VIEWPORT_WIDTH / 100.0,
        "vh" | "vmax" => n * media::VIEWPORT_HEIGHT / 100.0,
        _ => return None,
    };
    Some(px)
}

fn font_size(value: &str, parent_px: f64) -> Option<f64> {
    let value = value.trim();
    Some(match value {
        "xx-small" => 9.0,
        "x-small" => 10.0,
        "small" => 13.0,
        "medium" => 16.0,
        "large" => 18.0,
        "x-large" => 24.0,
        "xx-large" => 32.0,
        "xxx-large" => 48.0,
        "smaller" => parent_px / 1.2,
        "larger" => parent_px * 1.2,
        "inherit" | "unset" => parent_px,
        "initial" => ROOT_FONT_PX,
        _ => match value.strip_suffix('%') {
            Some(p) => number(p)? / 100.0 * parent_px,
            None => length_px(value, parent_px)?,
        },
    })
}

/// The size in a `font` shorthand (`bold 12px/1.4 Arial`, `0/0 a`).
fn font_shorthand_size(value: &str, parent_px: f64) -> Option<f64> {
    value
        .split_whitespace()
        .map(|part| part.split('/').next().unwrap_or(part))
        .find_map(|part| font_size(part, parent_px))
}

fn tag_font_scale(name: &str) -> f64 {
    match name {
        "h1" => 2.0,
        "h2" => 1.5,
        "h3" => 1.17,
        "h5" => 0.83,
        "h6" => 0.67,
        "small" | "sub" | "sup" => 1.0 / 1.2,
        "big" => 1.2,
        _ => 1.0,
    }
}

/// `name(args)` calls in a value, args split on commas and whitespace.
fn functions(value: &str) -> Vec<(String, Vec<String>)> {
    let mut out = Vec::new();
    let mut rest = value;
    while let Some(open) = rest.find('(') {
        let name_start = rest[..open]
            .char_indices()
            .rev()
            .find(|(_, c)| !(c.is_ascii_alphanumeric() || *c == '-'))
            .map_or(0, |(i, c)| i + c.len_utf8());
        let name = rest[name_start..open].to_ascii_lowercase();
        let mut depth = 0usize;
        let mut close = None;
        for (i, ch) in rest[open..].char_indices() {
            match ch {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        close = Some(open + i);
                        break;
                    }
                }
                _ => {}
            }
        }
        let Some(close) = close else { break };
        let args = rest[open + 1..close]
            .split([',', ' '])
            .map(str::trim)
            .filter(|a| !a.is_empty())
            .map(str::to_owned)
            .collect();
        out.push((name, args));
        rest = &rest[close + 1..];
    }
    out
}

fn off_frame(px: f64) -> bool {
    px <= OFFSCREEN_BEFORE_PX || px >= OFFSCREEN_AFTER_PX
}

fn scale_property(value: &str) -> Option<f64> {
    if value.trim() == "none" {
        return Some(1.0);
    }
    let factors: Vec<f64> = value
        .split_whitespace()
        .map(number_or_percent)
        .collect::<Option<_>>()?;
    let x = factors.first()?.abs();
    Some(x.min(factors.get(1).copied().unwrap_or(x).abs()))
}

fn transform_scale(value: &str) -> Option<f64> {
    let mut scale: f64 = 1.0;
    for (name, args) in functions(value) {
        let factor = |i: usize| args.get(i).and_then(|a| number_or_percent(a));
        let next = match name.as_str() {
            "scale" | "scale3d" => {
                let x = factor(0)?;
                x.abs().min(factor(1).unwrap_or(x).abs())
            }
            "scalex" | "scaley" => factor(0)?.abs(),
            "matrix" => {
                let a = factor(0)?;
                let b = factor(1)?;
                let c = factor(2)?;
                let d = factor(3)?;
                (a.hypot(b)).min(c.hypot(d))
            }
            "matrix3d" => {
                let values: Vec<f64> = args
                    .iter()
                    .map(|a| number_or_percent(a))
                    .collect::<Option<_>>()?;
                if values.len() != 16 {
                    return None;
                }
                let x = values[0].hypot(values[1]).hypot(values[2]);
                let y = values[4].hypot(values[5]).hypot(values[6]);
                x.min(y)
            }
            "rotatex" | "rotatey" | "rotate3d" | "perspective" => return None,
            _ => 1.0,
        };
        scale *= next;
    }
    Some(scale)
}

fn transform_hides(value: &str, font_px: f64) -> bool {
    functions(value).iter().any(|(name, args)| {
        let len = |i: usize| args.get(i).and_then(|a| length_px(a, font_px));
        let factor = |i: usize| args.get(i).and_then(|a| number_or_percent(a));
        match name.as_str() {
            "translate" | "translate3d" => [len(0), len(1)].into_iter().flatten().any(off_frame),
            "translatex" | "translatey" => len(0).is_some_and(off_frame),
            "scale" | "scale3d" => [factor(0), factor(1)]
                .into_iter()
                .flatten()
                .any(|f| f.abs() < MIN_SCALE),
            "scalex" | "scaley" => factor(0).is_some_and(|f| f.abs() < MIN_SCALE),
            "matrix" => {
                let a = factor(0).unwrap_or(1.0);
                let d = factor(3).unwrap_or(1.0);
                let e = len(4).or_else(|| factor(4)).unwrap_or(0.0);
                let f = len(5).or_else(|| factor(5)).unwrap_or(0.0);
                (a.abs() < MIN_SCALE && factor(1).unwrap_or(0.0).abs() < MIN_SCALE)
                    || (d.abs() < MIN_SCALE && factor(2).unwrap_or(0.0).abs() < MIN_SCALE)
                    || off_frame(e)
                    || off_frame(f)
            }
            _ => false,
        }
    })
}

fn clip_path_hides(value: &str) -> bool {
    functions(value).iter().any(|(name, args)| {
        let shape_args: Vec<&String> = args
            .iter()
            .take_while(|a| *a != "round" && *a != "at")
            .collect();
        let percent = |i: usize| {
            shape_args
                .get(i)
                .and_then(|a| a.strip_suffix('%'))
                .and_then(number)
        };
        let zero = |i: usize| {
            shape_args
                .get(i)
                .is_some_and(|a| length_px(a, ROOT_FONT_PX) == Some(0.0) || a.as_str() == "0%")
        };
        match name.as_str() {
            "inset" => {
                let (t, r, b, l) = match shape_args.len() {
                    1 => (percent(0), percent(0), percent(0), percent(0)),
                    2 => (percent(0), percent(1), percent(0), percent(1)),
                    3 => (percent(0), percent(1), percent(2), percent(1)),
                    _ => (percent(0), percent(1), percent(2), percent(3)),
                };
                let covers =
                    |x: Option<f64>, y: Option<f64>| x.unwrap_or(0.0) + y.unwrap_or(0.0) >= 100.0;
                covers(t, b) || covers(l, r)
            }
            "circle" => zero(0),
            "ellipse" => zero(0) || zero(1),
            "polygon" => {
                let points: Vec<String> = value_inside(value, "polygon")
                    .split(',')
                    .map(|p| p.split_whitespace().collect::<Vec<_>>().join(" "))
                    .filter(|p| !p.is_empty())
                    .collect();
                points.len() < 3 || points.iter().all(|p| *p == points[0])
            }
            _ => false,
        }
    })
}

fn value_inside<'v>(value: &'v str, function: &str) -> &'v str {
    let Some(start) = value.find(&format!("{function}(")) else {
        return "";
    };
    let inner = &value[start + function.len() + 1..];
    inner.rfind(')').map_or(inner, |end| &inner[..end])
}

/// The background colour an element paints behind its text, if it declares an opaque enough
/// one. Gradients count when every stop has the same colour; images do not count.
fn declared_background(value: &str, current: Option<Rgba>) -> Option<Rgba> {
    let mut found = None;
    for (name, _) in functions(value) {
        if name.ends_with("gradient") {
            let inner = value_inside(value, &name);
            let stops: Vec<Rgba> = split_top_level(inner)
                .iter()
                .filter_map(|stop| first_colour(stop, current))
                .collect();
            if let Some(first) = stops.first()
                && stops
                    .iter()
                    .all(|s| color::contrast(s.over(WHITE), first.over(WHITE)) < MIN_CONTRAST)
            {
                found = Some(*first);
            }
        }
    }
    let without_functions = strip_functions(
        value,
        &[
            "url",
            "linear-gradient",
            "radial-gradient",
            "conic-gradient",
            "repeating-linear-gradient",
            "repeating-radial-gradient",
            "repeating-conic-gradient",
            "-webkit-linear-gradient",
            "-webkit-radial-gradient",
            "-moz-linear-gradient",
            "-o-linear-gradient",
            "-webkit-gradient",
        ],
    );
    first_colour(&without_functions, current).or(found)
}

fn background_has_ambiguous_image(value: &str, current: Option<Rgba>) -> bool {
    let fallback = declared_background(value, current);
    functions(value)
        .iter()
        .any(|(name, args)| match name.as_str() {
            "url" => {
                // Embedded images appear even when remote content is blocked.
                let embedded = args.first().is_some_and(|url| {
                    url.trim_start_matches(['\'', '"'])
                        .get(..5)
                        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("data:"))
                });
                embedded || fallback.is_none_or(|color| color.a < 0.95)
            }
            _ => name.ends_with("gradient") && fallback.is_none(),
        })
}

fn first_colour(value: &str, current: Option<Rgba>) -> Option<Rgba> {
    split_top_level_spaces(value).iter().find_map(|part| {
        if part == "currentcolor" {
            return Some(current.unwrap_or(BLACK));
        }
        color::parse(part)
    })
}

fn split_top_level(value: &str) -> Vec<String> {
    split_at_depth_zero(value, |c| c == ',')
}

fn split_top_level_spaces(value: &str) -> Vec<String> {
    split_at_depth_zero(value, char::is_whitespace)
}

fn split_at_depth_zero(value: &str, separator: impl Fn(char) -> bool) -> Vec<String> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut current = String::new();
    for ch in value.chars() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            _ => {}
        }
        if depth == 0 && separator(ch) {
            if !current.trim().is_empty() {
                parts.push(current.trim().to_owned());
            }
            current.clear();
        } else {
            current.push(ch);
        }
    }
    if !current.trim().is_empty() {
        parts.push(current.trim().to_owned());
    }
    parts
}

/// Removes `name(…)` calls so their arguments are not mistaken for a colour.
fn strip_functions(value: &str, names: &[&str]) -> String {
    let mut out = value.to_owned();
    for name in names {
        while let Some(start) = out.find(&format!("{name}(")) {
            let open = start + name.len();
            let mut depth = 0usize;
            let mut end = out.len();
            for (i, ch) in out[open..].char_indices() {
                match ch {
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            end = open + i + 1;
                            break;
                        }
                    }
                    _ => {}
                }
            }
            out.replace_range(start..end, " ");
        }
    }
    out
}

/// Applies the cascade result to the parent's state. `None` means nothing inside can be seen.
fn compute(name: &str, parent: &Computed, declared: &Declared) -> Option<Computed> {
    let mut vars = Rc::clone(&parent.vars);
    let custom: Vec<(&String, &String)> = declared
        .0
        .iter()
        .filter(|(k, _)| k.starts_with("--"))
        .map(|(k, (_, v))| (k, v))
        .collect();
    if !custom.is_empty() {
        let mut map = (*parent.vars).clone();
        for (k, v) in custom {
            map.insert(k.clone(), v.clone());
        }
        vars = Rc::new(map);
    }
    let style = Lookup {
        declared,
        vars: Rc::clone(&vars),
    };

    let display = style.get("display");
    if display.as_deref() == Some("none")
        || style.get("content-visibility").as_deref() == Some("hidden")
        || style.get("mso-hide").as_deref() == Some("all")
    {
        return None;
    }

    let mut opacity = parent.opacity;
    if let Some(o) = style.get("opacity").and_then(|v| number_or_percent(&v)) {
        opacity *= o.clamp(0.0, 1.0);
    }
    if let Some(filter) = style.get("filter") {
        for (function, args) in functions(&filter) {
            match function.as_str() {
                "opacity" => {
                    if let Some(o) = args.first().and_then(|a| number_or_percent(a)) {
                        opacity *= o.clamp(0.0, 1.0);
                    }
                }
                "blur" => {
                    let radius = args.first().and_then(|a| length_px(a, parent.font_size))?;
                    if radius > 1.0 {
                        return None;
                    }
                }
                _ => return None,
            }
        }
    }
    for property in ["mask", "mask-image", "-webkit-mask", "-webkit-mask-image"] {
        if style.get(property).is_some_and(|value| {
            !matches!(value.as_str(), "none" | "initial" | "inherit" | "unset")
        }) {
            return None;
        }
    }
    if style
        .get("backdrop-filter")
        .is_some_and(|value| !matches!(value.as_str(), "none" | "initial" | "inherit" | "unset"))
    {
        return None;
    }
    if style
        .get("mix-blend-mode")
        .is_some_and(|value| !matches!(value.as_str(), "normal" | "initial" | "inherit" | "unset"))
    {
        return None;
    }
    if opacity < MIN_OPACITY {
        return None;
    }

    let mut font = parent.font_size * tag_font_scale(name);
    if let Some(value) = style.winner("font-size", "font") {
        let size = if declared.priority("font-size") >= declared.priority("font") {
            font_size(&value, parent.font_size)
        } else {
            font_shorthand_size(&value, parent.font_size)
        };
        if let Some(size) = size {
            font = size;
        }
    }
    let mut zoom = parent.zoom;
    if let Some(z) = style.get("zoom").and_then(|v| number_or_percent(&v))
        && z > 0.0
    {
        zoom *= z;
    }
    let mut scale = parent.scale;
    if let Some(value) = style.get("scale") {
        scale *= scale_property(&value)?;
    }
    let transform = style.winner("transform", "-webkit-transform");
    if let Some(value) = transform.as_deref() {
        scale *= transform_scale(value)?;
    }

    let mut line_height = parent.line_height;
    if let Some(value) = style.get("line-height") {
        line_height = match value.as_str() {
            "normal" | "initial" => LineHeight::Normal,
            "inherit" | "unset" => parent.line_height,
            _ if number(&value).is_some() => LineHeight::Number(number(&value)?),
            _ if value.ends_with('%') => {
                LineHeight::Length(number(value.trim_end_matches('%'))? * font / 100.0)
            }
            _ => length_px(&value, font).map_or(LineHeight::Unknown, LineHeight::Length),
        };
    }

    let position = style.get("position").unwrap_or_default();
    // Absolutely positioned and floated elements become blocks, so a `<span>` can clip too.
    let boxed = is_box(display.as_deref(), name)
        || matches!(position.as_str(), "absolute" | "fixed")
        || style
            .get("float")
            .is_some_and(|f| matches!(f.as_str(), "left" | "right"));
    let clips_x = ["overflow", "overflow-x"].iter().any(|p| {
        style.get(p).is_some_and(|v| {
            v.split_whitespace()
                .any(|w| matches!(w, "hidden" | "clip" | "scroll" | "auto"))
        })
    });
    let clips_y = ["overflow", "overflow-y"].iter().any(|p| {
        style.get(p).is_some_and(|v| {
            v.split_whitespace()
                .any(|w| matches!(w, "hidden" | "clip" | "scroll" | "auto"))
        })
    });
    let collapsed = ["height", "max-height", "width", "max-width"]
        .iter()
        .any(|p| {
            style
                .get(p)
                .and_then(|v| length_px(&v, font))
                .is_some_and(|l| l <= 1.0)
        });
    if boxed && (clips_x || clips_y) && collapsed {
        return None;
    }
    let dimension = |property: &str| style.get(property).and_then(|v| length_px(&v, font));
    let max_height = [dimension("height"), dimension("max-height")]
        .into_iter()
        .flatten()
        .reduce(f64::min);
    if boxed
        && clips_y
        && (line_height.px(font).is_nan()
            || max_height.is_some_and(|height| height < line_height.px(font) * 0.75))
    {
        return None;
    }
    let max_width = [dimension("width"), dimension("max-width")]
        .into_iter()
        .flatten()
        .reduce(f64::min);
    if boxed && clips_x && max_width.is_some_and(|width| width < font * 0.75) {
        return None;
    }

    if matches!(
        position.as_str(),
        "absolute" | "fixed" | "relative" | "sticky"
    ) {
        let at = |p: &str| style.get(p).and_then(|v| length_px(&v, font));
        if ["left", "top", "right", "bottom"]
            .iter()
            .any(|p| at(p).is_some_and(off_frame))
        {
            return None;
        }
    }
    let mut margins = vec![style.get("margin-left"), style.get("margin-top")];
    if let Some(shorthand) = style.get("margin") {
        let parts: Vec<&str> = shorthand.split_whitespace().collect();
        let left = match parts.len() {
            4 => parts.get(3),
            2 | 3 => parts.get(1),
            _ => parts.first(),
        };
        margins.push(parts.first().map(|t| (*t).to_owned()));
        margins.push(left.map(|l| (*l).to_owned()));
    }
    if margins
        .iter()
        .flatten()
        .any(|m| length_px(m, font).is_some_and(off_frame))
    {
        return None;
    }
    if boxed
        && style
            .get("text-indent")
            .and_then(|v| length_px(&v, font))
            .is_some_and(off_frame)
    {
        return None;
    }
    if transform
        .as_deref()
        .is_some_and(|t| transform_hides(t, font))
        || style
            .get("translate")
            .is_some_and(|t| transform_hides(&format!("translate({t})"), font))
        || style
            .get("scale")
            .is_some_and(|s| transform_hides(&format!("scale({s})"), font))
        || style
            .winner("clip-path", "-webkit-clip-path")
            .is_some_and(|c| clip_path_hides(&c))
    {
        return None;
    }

    let visibility_hidden = match style.get("visibility").as_deref() {
        Some("hidden" | "collapse") => true,
        Some("visible") => false,
        _ => parent.visibility_hidden,
    };

    let mut color_uncertain = parent.color_uncertain;
    let color = match style.get("color").as_deref() {
        None | Some("inherit" | "unset" | "currentcolor") => parent.color,
        Some("initial") => {
            color_uncertain = false;
            None
        }
        Some(value) => {
            let parsed =
                if declared.priority("color").map(|p| p.origin) == Some(ORIGIN_PRESENTATIONAL) {
                    color::parse_attribute(value)
                } else {
                    color::parse(value)
                };
            color_uncertain = parsed.is_none();
            parsed.or(parent.color)
        }
    };
    let mut fill_uncertain = parent.fill_uncertain;
    let fill = match style.get("-webkit-text-fill-color").as_deref() {
        None | Some("inherit" | "unset") => parent.fill,
        Some("initial" | "currentcolor") => {
            fill_uncertain = false;
            None
        }
        Some(value) => {
            let parsed = color::parse(value);
            fill_uncertain = parsed.is_none();
            parsed.or(parent.fill)
        }
    };

    let mut background = parent.background;
    let mut background_uncertain = parent.background_uncertain;
    let background_image = style.winner("background", "background-image");
    if background_image.as_deref().is_some_and(|value| {
        !matches!(value, "none" | "initial" | "inherit" | "unset")
            && background_has_ambiguous_image(value, color)
    }) {
        background_uncertain = true;
    }
    if let Some(value) = style.winner("background-color", "background") {
        let presentational = declared
            .priority("background-color")
            .is_some_and(|p| p.origin == ORIGIN_PRESENTATIONAL)
            && declared.priority("background").is_none();
        let painted = if presentational {
            color::parse_attribute(&value)
        } else {
            declared_background(&value, color)
        };
        if let Some(bg) = painted
            && bg.a >= 0.05
        {
            background = bg.over(parent.background);
            let opaque_background = bg.a >= 0.95;
            if opaque_background
                && !background_image
                    .as_deref()
                    .is_some_and(|value| background_has_ambiguous_image(value, color))
            {
                background_uncertain = false;
            }
        } else if !matches!(
            value.as_str(),
            "transparent" | "none" | "initial" | "inherit" | "unset"
        ) {
            background_uncertain = true;
        }
    }

    Some(Computed {
        font_size: font,
        zoom,
        scale,
        line_height,
        opacity,
        visibility_hidden,
        color,
        fill,
        color_uncertain,
        fill_uncertain,
        background,
        background_uncertain,
        vars,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stylesheets_too_large_to_evaluate_yield_nothing() {
        let rules: String = (0..50).map(|i| format!(".c{i}{{color:red}}")).collect();
        let html = format!("<style>{rules}</style><p>a</p><p>b</p>");
        let sanitized = html::sanitize(&html, &Policy::default()).html;
        assert_eq!(extract(&sanitized, MATCH_BUDGET), "a\n\nb");
        assert_eq!(extract(&sanitized, 10), "");
    }

    #[test]
    fn specificity_counts() {
        assert_eq!(specificity("p"), 1);
        assert_eq!(specificity(".a"), 100);
        assert_eq!(specificity("#x"), 10_000);
        assert_eq!(specificity("td.a > span"), 102);
        assert_eq!(specificity("a[href]:first-child"), 201);
        assert_eq!(specificity(":not(#x) p"), 10_001);
        assert_eq!(specificity(":where(#x) p"), 1);
    }

    #[test]
    fn lengths() {
        assert_eq!(length_px("0", 16.0), Some(0.0));
        assert_eq!(length_px("-9999px", 16.0), Some(-9999.0));
        assert_eq!(length_px("2em", 10.0), Some(20.0));
        assert_eq!(length_px("12pt", 16.0), Some(16.0));
        assert_eq!(length_px("50%", 16.0), None);
        assert_eq!(length_px("auto", 16.0), None);
        assert_eq!(length_px("5", 16.0), None);
        assert_eq!(font_size("0", 16.0), Some(0.0));
        assert_eq!(font_size("50%", 20.0), Some(10.0));
        assert_eq!(font_shorthand_size("0/0 a", 16.0), Some(0.0));
        assert_eq!(
            font_shorthand_size("italic bold 12px/1.4 arial", 16.0),
            Some(12.0)
        );
        assert_eq!(font_shorthand_size("900 1px serif", 16.0), Some(1.0));
    }

    #[test]
    fn vars() {
        let mut vars = HashMap::new();
        vars.insert("--c".to_owned(), "#fff".to_owned());
        assert_eq!(resolve_vars("var(--c)", &vars).as_deref(), Some("#fff"));
        assert_eq!(resolve_vars("var(--x, red)", &vars).as_deref(), Some("red"));
        assert_eq!(resolve_vars("var(--x)", &vars), None);
        assert_eq!(
            resolve_vars("1px solid var(--c)", &vars).as_deref(),
            Some("1px solid #fff")
        );
        vars.insert("--loop".to_owned(), "var(--loop)".to_owned());
        assert_eq!(resolve_vars("var(--loop)", &vars), None);
        vars.insert("--big".to_owned(), "x ".repeat(3000));
        assert_eq!(resolve_vars("var(--big)", &vars), None);
    }

    #[test]
    fn backgrounds() {
        let bg = |v: &str| declared_background(v, None);
        assert!(bg("#000").is_some());
        assert!(bg("url(\"x\") #123456 no-repeat").is_some());
        assert!(bg("none").is_none());
        assert!(bg("linear-gradient(#fff, #fff)").is_some());
        assert!(bg("linear-gradient(to right, #000, #fff)").is_none());
        assert!(bg("rgba(0, 0, 0, 0.5) url(x)").is_some());
    }

    #[test]
    fn transforms_and_clip_paths() {
        assert!(transform_hides("translatex(-9999px)", 16.0));
        assert!(transform_hides("translate(0, -600px)", 16.0));
        assert!(transform_hides("scale(0)", 16.0));
        assert!(!transform_hides("scale(1.05)", 16.0));
        assert!(!transform_hides("rotate(45deg)", 16.0));
        assert!(clip_path_hides("inset(50%)"));
        assert!(clip_path_hides("inset(0 0 100% 0)"));
        assert!(!clip_path_hides("inset(10%)"));
        assert!(clip_path_hides("circle(0)"));
        assert!(!clip_path_hides("circle(50% at 50% 50%)"));
        assert!(clip_path_hides("polygon(0 0, 0 0, 0 0)"));
        assert!(!clip_path_hides("polygon(0 0, 100% 0, 50% 100%)"));
    }
}
