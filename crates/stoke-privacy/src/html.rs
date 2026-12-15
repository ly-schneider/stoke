//! HTML sanitiser.
//!
//! Two passes over html5ever trees:
//!
//! 1. A feature pass on a `dom_query` document (parsed with scripting disabled, as in the
//!    sandboxed iframe). It removes dangerous subtrees, extracts and cleans `<style>` blocks,
//!    cleans inline styles, decides every image (tracker, placeholder, proxied, inline
//!    attachment, `data:`) and cleans links. Every resource URL it writes is recorded.
//! 2. An `ammonia` pass with a strict allowlist. Its attribute filter keeps a resource URL only
//!    if pass 1 produced it and re-cleans every `style` attribute, so a URL that pass 1 missed
//!    for any reason cannot reach the output.
//!
//! Cleaned `<style>` blocks never go through ammonia (it would pass them through verbatim);
//! they are emitted by this module and guaranteed free of `<`.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use ammonia::{Builder, UrlRelative};
use base64::{Engine, engine::general_purpose::STANDARD_PAD_INDIFFERENT};
use dom_query::{Document, NodeRef};
use percent_encoding::percent_decode_str;
use url::Url;

use crate::css::{self, UrlHandler};
use crate::image::inspect_raster_image;
use crate::links;
use crate::model::{
    Policy, PrivacyReport, RemoteContent, RemoteResource, ResourceKind, ResourceOutcome, Sanitized,
};
use crate::trackers::{TrackerKind, normalize_host, pixel_length, tracker_url_kind};

/// Inputs beyond this are cut (at a character boundary) before parsing, to bound work.
pub const MAX_HTML_BYTES: usize = 32 * 1024 * 1024;

const HTML_NAMESPACE: &str = "http://www.w3.org/1999/xhtml";

/// Elements removed with everything inside them in pass 1.
const REMOVED_ELEMENTS: &[&str] = &[
    "applet", "area", "audio", "base", "canvas", "datalist", "dialog", "embed", "frame",
    "frameset", "iframe", "input", "link", "map", "meta", "noembed", "noframes", "noscript",
    "object", "optgroup", "option", "output", "param", "portal", "script", "select", "source",
    "template", "textarea", "title", "track", "video",
];

/// Tags allowed in the output. Anything else is unwrapped (its text kept) by ammonia.
const ALLOWED_TAGS: &[&str] = &[
    "a",
    "abbr",
    "acronym",
    "address",
    "article",
    "aside",
    "b",
    "bdi",
    "bdo",
    "big",
    "blockquote",
    "br",
    "caption",
    "center",
    "cite",
    "code",
    "col",
    "colgroup",
    "dd",
    "del",
    "details",
    "dfn",
    "div",
    "dl",
    "dt",
    "em",
    "figcaption",
    "figure",
    "font",
    "footer",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hgroup",
    "hr",
    "i",
    "img",
    "ins",
    "kbd",
    "li",
    "main",
    "mark",
    "nav",
    "ol",
    "p",
    "pre",
    "q",
    "rp",
    "rt",
    "ruby",
    "s",
    "samp",
    "section",
    "small",
    "span",
    "strike",
    "strong",
    "sub",
    "summary",
    "sup",
    "table",
    "tbody",
    "td",
    "tfoot",
    "th",
    "thead",
    "time",
    "tr",
    "tt",
    "u",
    "ul",
    "var",
    "wbr",
];

/// Tags whose content ammonia drops along with the tag (second line of defence; pass 1
/// already removed them).
const CLEAN_CONTENT_TAGS: &[&str] = &[
    "applet", "audio", "canvas", "datalist", "embed", "frame", "frameset", "iframe", "math",
    "noembed", "noframes", "noscript", "object", "optgroup", "option", "param", "script", "select",
    "style", "svg", "template", "textarea", "title", "video",
];

const GENERIC_ATTRIBUTES: &[&str] = &[
    "align",
    "aria-hidden",
    "aria-label",
    "bgcolor",
    "class",
    "dir",
    "height",
    "hidden",
    "id",
    "lang",
    "role",
    "style",
    "title",
    "valign",
    "width",
];

const TAG_ATTRIBUTES: &[(&str, &[&str])] = &[
    (
        "a",
        &[
            "href",
            "name",
            "target",
            "data-stoke-host",
            "data-stoke-mismatch",
            "data-stoke-cleaned",
        ],
    ),
    (
        "img",
        &["src", "srcset", "alt", "border", "hspace", "vspace"],
    ),
    ("span", &["data-stoke-placeholder"]),
    (
        "table",
        &[
            "background",
            "border",
            "cellpadding",
            "cellspacing",
            "frame",
            "rules",
            "summary",
        ],
    ),
    (
        "td",
        &[
            "abbr",
            "axis",
            "background",
            "colspan",
            "headers",
            "nowrap",
            "rowspan",
            "scope",
        ],
    ),
    (
        "th",
        &[
            "abbr",
            "axis",
            "background",
            "colspan",
            "headers",
            "nowrap",
            "rowspan",
            "scope",
        ],
    ),
    ("tr", &["background"]),
    ("thead", &["background"]),
    ("tbody", &["background"]),
    ("tfoot", &["background"]),
    ("col", &["span"]),
    ("colgroup", &["span"]),
    ("font", &["color", "face", "size"]),
    ("ol", &["reversed", "start", "type"]),
    ("ul", &["type"]),
    ("li", &["type", "value"]),
    ("hr", &["color", "noshade", "size"]),
    ("details", &["open"]),
    ("time", &["datetime"]),
];

const SAFE_DATA_IMAGE_TYPES: &[&str] = &[
    "image/avif",
    "image/bmp",
    "image/gif",
    "image/jpeg",
    "image/png",
    "image/webp",
];

/// Placeholder kinds written to `data-stoke-placeholder`.
const PLACEHOLDER_BLOCKED: &str = "blocked";
const PLACEHOLDER_MISSING: &str = "missing";

pub fn sanitize(html: &str, policy: &Policy<'_>) -> Sanitized {
    let html = truncate_at_char_boundary(html, MAX_HTML_BYTES);
    let doc = Document::from(html);
    let mut pass = FeaturePass {
        policy,
        base: base_url(&doc),
        report: PrivacyReport::default(),
        resources: Vec::new(),
        recorded: HashSet::new(),
        counted_trackers: HashSet::new(),
        counted_blocked: HashSet::new(),
        produced: HashSet::new(),
        stylesheet: String::new(),
    };
    pass.walk(&doc);
    let body = pass.body_html(&doc);

    let FeaturePass {
        report,
        resources,
        produced,
        stylesheet,
        ..
    } = pass;
    let cleaned = final_pass(&body, Arc::new(produced));

    let mut out = String::with_capacity(stylesheet.len() + cleaned.len() + 16);
    if !stylesheet.is_empty() {
        out.push_str("<style data-stoke-sanitized>");
        out.push_str(&stylesheet);
        out.push_str("</style>");
    }
    out.push_str(&cleaned);
    Sanitized {
        html: out,
        report,
        remote_resources: resources,
    }
}

pub(crate) fn truncate_at_char_boundary(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn base_url(doc: &Document) -> Option<Url> {
    let base = doc
        .root()
        .descendants_it()
        .find(|n| n.has_name("base") && n.has_attr("href"))?;
    let href = base.attr("href")?;
    Url::parse(href.trim())
        .ok()
        .filter(|u| matches!(u.scheme(), "http" | "https"))
}

enum Target {
    Remote(Url),
    Cid(String),
    Data(String),
    Fragment(String),
    Unusable,
}

enum Decision {
    Use(String),
    Tracker(String),
    Blocked(String),
    Unusable,
}

struct FeaturePass<'p, 'a> {
    policy: &'p Policy<'a>,
    base: Option<Url>,
    report: PrivacyReport,
    resources: Vec<RemoteResource>,
    recorded: HashSet<(String, ResourceKind)>,
    counted_trackers: HashSet<String>,
    counted_blocked: HashSet<String>,
    /// Every resource URL written by this pass; the only ones pass 2 lets through.
    produced: HashSet<String>,
    stylesheet: String,
}

impl FeaturePass<'_, '_> {
    fn walk(&mut self, doc: &Document) {
        let mut stack = vec![doc.root()];
        while let Some(node) = stack.pop() {
            if node.is_element() && !self.element(doc, &node) {
                continue;
            }
            stack.extend(node.children().into_iter().rev());
        }
    }

    /// Processes one element. Returns false if it was removed or replaced.
    fn element(&mut self, doc: &Document, node: &NodeRef<'_>) -> bool {
        let in_html_namespace = node
            .qual_name_ref()
            .is_some_and(|q| &*q.ns == HTML_NAMESPACE);
        if !in_html_namespace {
            // <svg> and <math> subtrees: no scripting, no external references, no confusion.
            node.remove_from_parent();
            return false;
        }
        let Some(name) = node.node_name() else {
            return true;
        };
        let name = name.to_ascii_lowercase();

        if REMOVED_ELEMENTS.contains(&name.as_str()) {
            self.record_embedded(node, &name);
            node.remove_from_parent();
            return false;
        }
        if name == "style" {
            let css = node.text();
            let clean = css::sanitize_stylesheet(&css, self);
            self.stylesheet.push_str(&clean);
            node.remove_from_parent();
            return false;
        }

        strip_sender_attributes(node);
        if let Some(style) = node.attr("style") {
            let clean = css::sanitize_declarations(&style, self);
            set_or_remove(node, "style", &clean);
        }
        if let Some(background) = node.attr("background") {
            match self.decide(&background, ResourceKind::CssImage, None, false) {
                Decision::Use(url) => node.set_attr("background", &url),
                decision => {
                    self.count(&decision);
                    node.remove_attr("background");
                }
            }
        }

        match name.as_str() {
            "img" => self.image(doc, node),
            "a" => {
                self.link(node);
                true
            }
            _ => true,
        }
    }

    fn image(&mut self, doc: &Document, img: &NodeRef<'_>) -> bool {
        let shape = image_shape(img);
        let src = img.attr("src").map(|s| s.to_string());
        let src_decision = src
            .as_deref()
            .map(|s| self.decide(s, ResourceKind::Image, shape, false));
        let srcset = img
            .attr("srcset")
            .map(|s| parse_srcset(&s))
            .unwrap_or_default();
        let candidates: Vec<(Decision, String)> = srcset
            .into_iter()
            .map(|c| {
                let decision = self.decide(&c.url, ResourceKind::Image, shape, false);
                (decision, c.descriptor)
            })
            .collect();

        let decisions = || src_decision.iter().chain(candidates.iter().map(|(d, _)| d));
        let tracker_urls: Vec<String> = decisions()
            .filter_map(|d| match d {
                Decision::Tracker(url) => Some(url.clone()),
                _ => None,
            })
            .collect();
        let blocked_urls: Vec<String> = decisions()
            .filter_map(|d| match d {
                Decision::Blocked(url) => Some(url.clone()),
                _ => None,
            })
            .collect();
        let src_is_tracker = matches!(src_decision, Some(Decision::Tracker(_)));
        let only_trackers = src_decision.is_none()
            && !tracker_urls.is_empty()
            && candidates
                .iter()
                .all(|(d, _)| matches!(d, Decision::Tracker(_) | Decision::Unusable));
        if src_is_tracker || only_trackers {
            self.count_trackers(&tracker_urls);
            img.remove_from_parent();
            return false;
        }
        for url in &tracker_urls {
            self.count_trackers(std::slice::from_ref(url));
        }
        let any_blocked = !blocked_urls.is_empty();
        self.count_blocked(&blocked_urls);

        let kept_src = match src_decision {
            Some(Decision::Use(url)) => Some(url),
            _ => None,
        };
        let kept_srcset: Vec<String> = candidates
            .into_iter()
            .filter_map(|(d, descriptor)| match d {
                Decision::Use(url) if descriptor.is_empty() => Some(url),
                Decision::Use(url) => Some(format!("{url} {descriptor}")),
                _ => None,
            })
            .collect();

        if kept_src.is_none() && kept_srcset.is_empty() {
            let kind = if any_blocked {
                PLACEHOLDER_BLOCKED
            } else {
                PLACEHOLDER_MISSING
            };
            replace_with_placeholder(doc, img, kind);
            return false;
        }
        match kept_src {
            Some(url) => img.set_attr("src", &url),
            None => img.remove_attr("src"),
        }
        set_or_remove(img, "srcset", &kept_srcset.join(", "));
        true
    }

    fn link(&mut self, a: &NodeRef<'_>) {
        let Some(href) = a.attr("href") else {
            return;
        };
        let href = href.trim();
        if href.starts_with('#') {
            a.set_attr("href", href);
            return;
        }
        let cleaned = self.resolve(href).and_then(links::clean_parsed);
        let Some(cleaned) = cleaned else {
            a.remove_attr("href");
            return;
        };
        if cleaned.changed {
            self.report.links_cleaned = self.report.links_cleaned.saturating_add(1);
            a.set_attr("data-stoke-cleaned", "true");
        }
        a.set_attr("href", &cleaned.url);
        if let Some(host) = &cleaned.host {
            a.set_attr("data-stoke-host", host);
            a.set_attr("target", "_blank");
            if link_text_mismatch(&a.text(), host) {
                a.set_attr("data-stoke-mismatch", "true");
            }
        }
    }

    fn resolve(&self, raw: &str) -> Option<Url> {
        match Url::parse(raw) {
            Ok(url) => Some(url),
            Err(url::ParseError::RelativeUrlWithoutBase) => match &self.base {
                Some(base) => base.join(raw).ok(),
                None if raw.starts_with("//") => Url::parse(&format!("https:{raw}")).ok(),
                None => None,
            },
            Err(_) => None,
        }
    }

    fn classify(&self, raw: &str) -> Target {
        let raw = raw.trim_matches(|c: char| c.is_ascii_whitespace());
        if raw.is_empty() {
            return Target::Unusable;
        }
        if raw.starts_with('#') {
            return Target::Fragment(raw.to_owned());
        }
        let Some(url) = self.resolve(raw) else {
            return Target::Unusable;
        };
        match url.scheme() {
            "http" | "https" if url.host_str().is_some() => Target::Remote(url),
            "cid" => {
                let id = percent_decode_str(url.path()).decode_utf8_lossy();
                let id = id.trim_start_matches('<').trim_end_matches('>');
                if id.is_empty() {
                    Target::Unusable
                } else {
                    Target::Cid(id.to_owned())
                }
            }
            "data" => Target::Data(raw.to_owned()),
            _ => Target::Unusable,
        }
    }

    /// Decides what to do with an image URL and records it if it is remote.
    /// Counting is left to the caller, which knows whether several URLs form one image.
    fn decide(
        &mut self,
        raw: &str,
        kind: ResourceKind,
        shape: Option<TrackerKind>,
        allow_fragment: bool,
    ) -> Decision {
        match self.classify(raw) {
            Target::Remote(url) => {
                if let Some(tracker) = tracker_url_kind(&url).or(shape) {
                    self.record(&url, kind, ResourceOutcome::Removed, Some(tracker));
                    return Decision::Tracker(url.into());
                }
                let rewritten = match self.policy.remote {
                    RemoteContent::Block => None,
                    RemoteContent::Allow(rewrite) => rewrite(url.as_str()),
                };
                match rewritten {
                    Some(new) => {
                        self.record(&url, kind, ResourceOutcome::Proxied, None);
                        self.produced.insert(new.clone());
                        Decision::Use(new)
                    }
                    None => {
                        self.record(&url, kind, ResourceOutcome::Blocked, None);
                        Decision::Blocked(url.into())
                    }
                }
            }
            Target::Cid(id) => match (self.policy.cid)(&id) {
                Some(url) => {
                    self.produced.insert(url.clone());
                    Decision::Use(url)
                }
                None => Decision::Unusable,
            },
            Target::Data(raw) => match valid_data_image(&raw, self.policy.max_data_url_bytes) {
                Some(data) => {
                    self.produced.insert(data.clone());
                    Decision::Use(data)
                }
                None => Decision::Unusable,
            },
            Target::Fragment(fragment) if allow_fragment => Decision::Use(fragment),
            Target::Fragment(_) | Target::Unusable => Decision::Unusable,
        }
    }

    fn count(&mut self, decision: &Decision) {
        match decision {
            Decision::Tracker(url) => self.count_trackers(std::slice::from_ref(url)),
            Decision::Blocked(url) => self.count_blocked(std::slice::from_ref(url)),
            Decision::Use(_) | Decision::Unusable => {}
        }
    }

    /// Counts one tracker unless every URL was counted before (a pixel repeated in a
    /// message, or referenced from CSS and HTML, is one tracker).
    fn count_trackers(&mut self, urls: &[String]) {
        let mut new = false;
        for url in urls {
            new |= self.counted_trackers.insert(url.clone());
        }
        if new {
            self.report.trackers_blocked = self.report.trackers_blocked.saturating_add(1);
        }
    }

    /// Counts one blocked image for a set of URLs that render as one image.
    fn count_blocked(&mut self, urls: &[String]) {
        let mut new = false;
        for url in urls {
            new |= self.counted_blocked.insert(url.clone());
        }
        if new {
            self.report.images_blocked = self.report.images_blocked.saturating_add(1);
        }
    }

    fn record(
        &mut self,
        url: &Url,
        kind: ResourceKind,
        outcome: ResourceOutcome,
        tracker: Option<TrackerKind>,
    ) {
        if self.recorded.insert((url.as_str().to_owned(), kind)) {
            self.resources.push(RemoteResource {
                url: url.as_str().to_owned(),
                kind,
                outcome,
                tracker,
            });
        }
    }

    fn record_removed(&mut self, raw: &str, kind: ResourceKind) {
        if let Target::Remote(url) = self.classify(raw) {
            let tracker = tracker_url_kind(&url);
            self.record(&url, kind, ResourceOutcome::Removed, tracker);
        }
    }

    fn record_embedded(&mut self, node: &NodeRef<'_>, name: &str) {
        let kind = if name == "link"
            && node
                .attr("rel")
                .is_some_and(|rel| rel.to_ascii_lowercase().contains("stylesheet"))
        {
            ResourceKind::Stylesheet
        } else {
            ResourceKind::Embedded
        };
        for attribute in ["src", "data", "poster", "code", "codebase"] {
            if let Some(value) = node.attr(attribute) {
                self.record_removed(&value, kind);
            }
        }
        if name == "link"
            && let Some(href) = node.attr("href")
        {
            self.record_removed(&href, kind);
        }
        if let Some(srcset) = node.attr("srcset") {
            for candidate in parse_srcset(&srcset) {
                self.record_removed(&candidate.url, kind);
            }
        }
        if name == "meta"
            && let Some(content) = node.attr("content")
            && let Some(url) = refresh_target(&content)
        {
            self.record_removed(url, kind);
        }
    }

    fn body_html(&mut self, doc: &Document) -> String {
        let Some(body) = doc.body() else {
            return String::new();
        };
        let mut style = body
            .attr("style")
            .map(|s| s.to_string())
            .unwrap_or_default();
        let mut extra = Vec::new();
        if let Some(color) = body.attr("bgcolor").filter(|c| is_safe_color(c)) {
            extra.push(format!("background-color:{}", color.trim()));
        }
        if let Some(color) = body.attr("text").filter(|c| is_safe_color(c)) {
            extra.push(format!("color:{}", color.trim()));
        }
        if let Some(background) = body.attr("background") {
            let mut quoted = String::new();
            if cssparser::serialize_string(&background, &mut quoted).is_ok() {
                extra.push(format!("background-image:url({quoted})"));
            }
        }
        if !extra.is_empty() {
            if !style.is_empty() {
                style.push(';');
            }
            style.push_str(&extra.join(";"));
            // Re-run so the wrapper style is held to the same rules as every other style.
            let clean = css::sanitize_declarations(&style, &mut Verify(&self.produced));
            set_or_remove(&body, "style", &clean);
        }
        body.retain_attrs(&["style", "class", "id", "dir", "lang"]);
        if body.attrs().is_empty() {
            return body.inner_html().to_string();
        }
        body.rename("div");
        body.html().to_string()
    }
}

impl UrlHandler for FeaturePass<'_, '_> {
    fn image(&mut self, raw: &str) -> Option<String> {
        let decision = self.decide(raw, ResourceKind::CssImage, None, true);
        self.count(&decision);
        match decision {
            Decision::Use(url) => Some(url),
            _ => None,
        }
    }

    fn removed(&mut self, raw: &str, kind: ResourceKind) {
        self.record_removed(raw, kind);
    }
}

/// URL handler for pass 2: only URLs produced by pass 1 (and in-document fragments) survive.
struct Verify<'s>(&'s HashSet<String>);

impl UrlHandler for Verify<'_> {
    fn image(&mut self, raw: &str) -> Option<String> {
        (self.0.contains(raw) || raw.starts_with('#')).then(|| raw.to_owned())
    }
    fn removed(&mut self, _raw: &str, _kind: ResourceKind) {}
}

fn set_or_remove(node: &NodeRef<'_>, attribute: &str, value: &str) {
    if value.is_empty() {
        node.remove_attr(attribute);
    } else {
        node.set_attr(attribute, value);
    }
}

/// Sender-supplied `data-*` attributes could imitate the markers this crate sets.
fn strip_sender_attributes(node: &NodeRef<'_>) {
    let names: Vec<String> = node
        .attrs()
        .iter()
        .map(|a| a.name.local.to_string())
        .filter(|n| {
            let n = n.to_ascii_lowercase();
            n.starts_with("data-") || n.starts_with("on")
        })
        .collect();
    if !names.is_empty() {
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        node.remove_attrs(&names);
    }
}

/// Classifies an `<img>` as a tracker by shape: declared 1x1/0x0, or hidden with nothing
/// (class or id) a stylesheet could use to reveal it again.
fn image_shape(img: &NodeRef<'_>) -> Option<TrackerKind> {
    let style = img
        .attr("style")
        .map(|s| css::declarations(&s))
        .unwrap_or_default();
    let style_value = |prop: &str| {
        style
            .iter()
            .rev()
            .find(|(name, _)| name == prop)
            .map(|(_, v)| v.clone())
    };
    let width = style_value("width")
        .and_then(|v| pixel_length(&v))
        .or_else(|| img.attr("width").and_then(|v| pixel_length(&v)));
    let height = style_value("height")
        .and_then(|v| pixel_length(&v))
        .or_else(|| img.attr("height").and_then(|v| pixel_length(&v)));
    let tiny = match (width, height) {
        (Some(w), Some(h)) => w <= 1.0 && h <= 1.0,
        (Some(d), None) | (None, Some(d)) => d <= 1.0,
        (None, None) => false,
    };
    if tiny || width == Some(0.0) || height == Some(0.0) {
        return Some(TrackerKind::PixelSize);
    }

    let revealable = img.has_attr("class") || img.has_attr("id");
    let hidden_by_style = style.iter().any(|(name, value)| {
        let value = value.trim_end_matches("!important").trim();
        match name.as_str() {
            "display" => value == "none",
            "visibility" => value == "hidden" || value == "collapse",
            "opacity" => value.parse::<f64>().is_ok_and(|o| o <= 0.0),
            "max-width" | "max-height" => pixel_length(value) == Some(0.0),
            _ => false,
        }
    });
    if (hidden_by_style || img.has_attr("hidden")) && !revealable {
        return Some(TrackerKind::Hidden);
    }
    None
}

fn replace_with_placeholder(doc: &Document, img: &NodeRef<'_>, kind: &str) {
    let span = doc.tree.new_element("span");
    span.set_attr("data-stoke-placeholder", kind);
    span.set_attr("style", &placeholder_style(img));
    for attribute in ["class", "id", "align"] {
        if let Some(value) = img.attr(attribute) {
            span.set_attr(attribute, &value);
        }
    }
    let alt = img
        .attr("alt")
        .map(|a| a.trim().to_owned())
        .unwrap_or_default();
    if !alt.is_empty() {
        span.set_attr("title", &alt);
        span.append_child(&doc.tree.new_text(alt));
    }
    img.replace_with(&span);
}

/// Inline style that gives a placeholder the size the image would have had.
fn placeholder_style(img: &NodeRef<'_>) -> String {
    let style = img.attr("style").map(|s| s.to_string()).unwrap_or_default();
    let declared: Vec<String> = css::declarations(&style)
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    let has = |prop: &str| declared.iter().any(|d| d == prop);
    let width = img.attr("width").and_then(|w| html_length(&w));
    let height = img.attr("height").and_then(|h| html_length(&h));

    let mut extra: Vec<String> = Vec::new();
    if !has("display") {
        extra.push("display:inline-block".into());
    }
    if let (Some(HtmlLength::Px(w)), Some(HtmlLength::Px(h))) = (&width, &height)
        && *w > 0.0
        && *h > 0.0
        && !has("aspect-ratio")
    {
        if !has("width") {
            extra.push(format!("width:{w}px"));
        }
        extra.push(format!("aspect-ratio:{w}/{h}"));
    } else {
        if !has("width")
            && let Some(w) = &width
        {
            extra.push(format!("width:{}", w.css()));
        }
        if !has("height")
            && let Some(h) = &height
        {
            extra.push(format!("height:{}", h.css()));
        }
    }
    if !has("max-width") {
        extra.push("max-width:100%".into());
    }
    extra.push("box-sizing:border-box".into());
    extra.push("overflow:hidden".into());

    let mut out = style;
    for declaration in extra {
        if !out.is_empty() {
            out.push(';');
        }
        out.push_str(&declaration);
    }
    out
}

enum HtmlLength {
    Px(f64),
    Percent(f64),
}

impl HtmlLength {
    fn css(&self) -> String {
        match self {
            Self::Px(v) => format!("{v}px"),
            Self::Percent(v) => format!("{v}%"),
        }
    }
}

fn html_length(value: &str) -> Option<HtmlLength> {
    let value = value.trim();
    if let Some(percent) = value.strip_suffix('%') {
        let v: f64 = percent.trim().parse().ok()?;
        return (v.is_finite() && (0.0..=1000.0).contains(&v)).then_some(HtmlLength::Percent(v));
    }
    pixel_length(value)
        .filter(|v| (0.0..=100_000.0).contains(v))
        .map(HtmlLength::Px)
}

fn is_safe_color(value: &str) -> bool {
    let value = value.trim();
    let hex = value
        .strip_prefix('#')
        .is_some_and(|h| (3..=8).contains(&h.len()) && h.bytes().all(|b| b.is_ascii_hexdigit()));
    let named = (1..=32).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_alphabetic());
    hex || named
}

/// `<meta http-equiv=refresh content="5; url=https://…">`
fn refresh_target(content: &str) -> Option<&str> {
    let lower = content.to_ascii_lowercase();
    let index = lower.find("url")?;
    let rest = content[index + 3..].trim_start();
    let rest = rest.strip_prefix('=')?.trim();
    Some(rest.trim_matches(|c| c == '\'' || c == '"'))
}

pub(crate) struct SrcsetCandidate {
    pub url: String,
    pub descriptor: String,
}

/// Splits a `srcset` value per the HTML spec's candidate rules (URLs may contain commas).
pub(crate) fn parse_srcset(value: &str) -> Vec<SrcsetCandidate> {
    let mut candidates = Vec::new();
    let mut rest = value;
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == ',');
        if rest.is_empty() {
            break;
        }
        let url_end = rest
            .find(|c: char| c.is_ascii_whitespace())
            .unwrap_or(rest.len());
        let mut url = &rest[..url_end];
        rest = &rest[url_end..];
        let mut descriptor = "";
        if url.ends_with(',') {
            url = url.trim_end_matches(',');
        } else {
            let mut depth = 0usize;
            let mut end = rest.len();
            for (i, c) in rest.char_indices() {
                match c {
                    '(' => depth += 1,
                    ')' => depth = depth.saturating_sub(1),
                    ',' if depth == 0 => {
                        end = i;
                        break;
                    }
                    _ => {}
                }
            }
            descriptor = rest[..end].trim();
            rest = &rest[end..];
        }
        if !url.is_empty() {
            candidates.push(SrcsetCandidate {
                url: url.to_owned(),
                descriptor: descriptor.to_owned(),
            });
        }
    }
    candidates
}

fn valid_data_image(raw: &str, max_len: usize) -> Option<String> {
    if raw.len() > max_len.saturating_mul(2) {
        return None;
    }
    let compact: String = raw.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    if compact.len() > max_len {
        return None;
    }
    let scheme_end = compact.find(':')?;
    if !compact[..scheme_end].eq_ignore_ascii_case("data") {
        return None;
    }
    let (meta, payload) = compact[scheme_end + 1..].split_once(',')?;
    let mut parts = meta.split(';');
    let declared_mime = parts.next()?.to_ascii_lowercase();
    let mime = match declared_mime.as_str() {
        "image/jpg" | "image/pjpeg" => "image/jpeg",
        mime => mime,
    };
    if !SAFE_DATA_IMAGE_TYPES.contains(&mime) {
        return None;
    }
    let params: Vec<&str> = parts.collect();
    let base64 = params
        .last()
        .is_some_and(|p| p.eq_ignore_ascii_case("base64"));
    let params_ok = params.iter().all(|p| {
        p.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'=' | b'-' | b'_' | b'.'))
    });
    if !base64 || !params_ok {
        return None;
    }
    let bytes = STANDARD_PAD_INDIFFERENT.decode(payload).ok()?;
    let image = inspect_raster_image(&bytes).ok()?;
    (image.mime == mime).then_some(compact)
}

/// True if the visible text of a link names a different site than the one it opens.
fn link_text_mismatch(text: &str, host: &str) -> bool {
    let host = host.strip_prefix("www.").unwrap_or(host);
    text.split_whitespace().any(|raw_token| {
        let token = raw_token.to_ascii_lowercase();
        let token = token.trim_matches(|c: char| {
            matches!(
                c,
                '(' | ')'
                    | '['
                    | ']'
                    | '{'
                    | '}'
                    | '.'
                    | ','
                    | ';'
                    | '!'
                    | '?'
                    | '\"'
                    | '\''
                    | '<'
                    | '>'
                    | '«'
                    | '»'
                    | '“'
                    | '”'
                    | '‘'
                    | '’'
            )
        });
        if token.is_empty() || token.contains('@') {
            return false;
        }
        let token = token
            .strip_prefix("https://")
            .or_else(|| token.strip_prefix("http://"))
            .unwrap_or(token);
        let shown = token.split(['/', '?', '#', ':']).next().unwrap_or_default();
        let labels: Vec<&str> = shown.split('.').collect();
        let looks_like_domain = labels.len() >= 2
            && labels.iter().all(|label| !label.is_empty())
            && labels.last().is_some_and(|tld| {
                (tld.len() >= 2 && tld.chars().all(char::is_alphabetic)) || tld.starts_with("xn--")
            });
        if !looks_like_domain {
            return false;
        }
        let Some(shown) = normalize_host(shown) else {
            return false;
        };
        let shown = shown.strip_prefix("www.").unwrap_or(&shown);
        !(host == shown
            || host.ends_with(&format!(".{shown}"))
            || shown.ends_with(&format!(".{host}")))
    })
}

fn set_of(items: &'static [&'static str]) -> HashSet<&'static str> {
    items.iter().copied().collect()
}

fn final_pass(fragment: &str, produced: Arc<HashSet<String>>) -> String {
    let produced_schemes: HashSet<String> = produced
        .iter()
        .filter_map(|u| u.split_once(':').map(|(s, _)| s.to_ascii_lowercase()))
        .collect();
    let mut schemes: HashSet<&str> = set_of(&["http", "https", "mailto", "tel"]);
    schemes.extend(produced_schemes.iter().map(String::as_str));

    let tag_attributes: HashMap<&str, HashSet<&str>> = TAG_ATTRIBUTES
        .iter()
        .map(|(tag, attributes)| (*tag, attributes.iter().copied().collect()))
        .collect();

    let mut builder = Builder::empty();
    builder
        .tags(set_of(ALLOWED_TAGS))
        .clean_content_tags(set_of(CLEAN_CONTENT_TAGS))
        .generic_attributes(set_of(GENERIC_ATTRIBUTES))
        .tag_attributes(tag_attributes)
        .url_schemes(schemes)
        .url_relative(UrlRelative::PassThrough)
        .link_rel(Some("noopener noreferrer"))
        .strip_comments(true)
        .attribute_filter(move |element, attribute, value| {
            final_attribute(&produced, element, attribute, value)
        });
    builder.clean(fragment).to_string()
}

fn final_attribute<'u>(
    produced: &HashSet<String>,
    _element: &str,
    attribute: &str,
    value: &'u str,
) -> Option<Cow<'u, str>> {
    match attribute {
        "style" => {
            let clean = css::sanitize_declarations(value, &mut Verify(produced));
            (!clean.is_empty()).then_some(Cow::Owned(clean))
        }
        "src" | "background" => produced.contains(value).then_some(Cow::Borrowed(value)),
        "srcset" => {
            let kept: Vec<String> = parse_srcset(value)
                .into_iter()
                .filter(|c| produced.contains(&c.url))
                .map(|c| {
                    if c.descriptor.is_empty() {
                        c.url
                    } else {
                        format!("{} {}", c.url, c.descriptor)
                    }
                })
                .collect();
            (!kept.is_empty()).then(|| Cow::Owned(kept.join(", ")))
        }
        "href" => {
            let safe = value.starts_with('#')
                || Url::parse(value)
                    .is_ok_and(|u| matches!(u.scheme(), "http" | "https" | "mailto" | "tel"));
            safe.then_some(Cow::Borrowed(value))
        }
        "target" => (value == "_blank").then_some(Cow::Borrowed(value)),
        _ => Some(Cow::Borrowed(value)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn srcset_parsing() {
        let parsed =
            parse_srcset(" a.png 1x, b.png 2x,data:image/png;base64,AAAA 3x, c.png, d.png 100w ");
        let urls: Vec<&str> = parsed.iter().map(|c| c.url.as_str()).collect();
        let descriptors: Vec<&str> = parsed.iter().map(|c| c.descriptor.as_str()).collect();
        assert_eq!(
            urls,
            [
                "a.png",
                "b.png",
                "data:image/png;base64,AAAA",
                "c.png",
                "d.png"
            ]
        );
        assert_eq!(descriptors, ["1x", "2x", "3x", "", "100w"]);
        assert!(parse_srcset("").is_empty());
        assert!(parse_srcset(" , ,, ").is_empty());
    }

    #[test]
    fn data_images() {
        const PAYLOAD: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";
        let png = format!("data:image/png;base64,{PAYLOAD}");
        let unpadded = PAYLOAD.trim_end_matches('=');
        let wrapped = format!(
            "DATA:Image/PNG;base64,{}\n {}",
            &unpadded[..8],
            &unpadded[8..]
        );
        assert_eq!(valid_data_image(&png, 1000), Some(png.clone()));
        assert_eq!(
            valid_data_image(&wrapped, 1000),
            Some(format!("DATA:Image/PNG;base64,{unpadded}"))
        );
        assert!(valid_data_image(&format!("data:image/gif;base64,{PAYLOAD}"), 1000).is_none());
        assert!(valid_data_image("data:image/png;base64,iVBORw0KGgo=", 1000).is_none());
        assert!(valid_data_image("data:image/svg+xml;base64,PHN2Zz4=", 1000).is_none());
        assert!(valid_data_image("data:text/html;base64,PHNjcmlwdD4=", 1000).is_none());
        assert!(valid_data_image("data:image/png,%89PNG", 1000).is_none());
        assert!(valid_data_image("data:image/png;base64,", 1000).is_none());
        assert!(valid_data_image("data:image/png;base64,AAA\"onerror=x", 1000).is_none());
        assert!(valid_data_image(&png, 10).is_none());
    }

    #[test]
    fn link_mismatch() {
        assert!(link_text_mismatch("paypal.com", "login.example.net"));
        assert!(link_text_mismatch(
            "https://www.bank.example/login",
            "bank-example.evil"
        ));
        assert!(!link_text_mismatch("example.com", "www.example.com"));
        assert!(!link_text_mismatch("shop.example.com/sale", "example.com"));
        assert!(!link_text_mismatch("example.com", "click.example.com"));
        assert!(!link_text_mismatch("Read more", "example.com"));
        assert!(!link_text_mismatch("v1.2", "example.com"));
        assert!(!link_text_mismatch("hello@example.com", "evil.example"));
        assert!(link_text_mismatch(
            "Visit paypal.com now!",
            "login.example.net"
        ));
        assert!(link_text_mismatch(
            "See https://www.bank.example/login, please.",
            "bank-example.evil"
        ));
        assert!(!link_text_mismatch(
            "Visit example.com today!",
            "click.example.com"
        ));
        assert!(!link_text_mismatch("Version v1.2 is ready!", "example.com"));
        assert!(link_text_mismatch("Visit «shop.example».", "other.example"));
        assert!(!link_text_mismatch(
            "Visit «shop.example».",
            "www.shop.example"
        ));
    }

    #[test]
    fn refresh_targets() {
        assert_eq!(
            refresh_target("0; URL='https://t.example/x'"),
            Some("https://t.example/x")
        );
        assert_eq!(
            refresh_target("5;url=https://t.example/"),
            Some("https://t.example/")
        );
        assert_eq!(refresh_target("5"), None);
    }

    #[test]
    fn colors() {
        assert!(is_safe_color("#fff"));
        assert!(is_safe_color(" #F4F4F4 "));
        assert!(is_safe_color("white"));
        assert!(!is_safe_color("#fff;background:url(x)"));
        assert!(!is_safe_color("red}"));
    }

    #[test]
    fn truncation_respects_char_boundaries() {
        assert_eq!(truncate_at_char_boundary("aé", 2), "a");
        assert_eq!(truncate_at_char_boundary("abc", 10), "abc");
    }
}
