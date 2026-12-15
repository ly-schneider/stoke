#![allow(dead_code)]

use std::cell::RefCell;

use cssparser::{ParseError, Parser, Token};
use dom_query::Document;
use stoke_privacy::{Policy, Sanitized, sanitize};

/// Tags the sanitiser may emit; the parser adds `html`, `head` and `body` around them.
const ALLOWED: &[&str] = &[
    "html",
    "head",
    "body",
    "style",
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

pub fn sanitize_blocked(html: &str) -> Sanitized {
    let cid = |id: &str| Some(format!("stoke-att://localhost/{id}"));
    sanitize(html, &Policy::block_remote(&cid))
}

/// Allows remote images; returns the result and every URL the rewriter was asked for.
pub fn sanitize_allowed(html: &str) -> (Sanitized, Vec<String>) {
    let seen = RefCell::new(Vec::new());
    let remote = |url: &str| {
        let mut seen = seen.borrow_mut();
        seen.push(url.to_owned());
        Some(format!("stoke-remote://localhost/{}", seen.len()))
    };
    let cid = |id: &str| Some(format!("stoke-att://localhost/{id}"));
    let result = sanitize(html, &Policy::allow_remote(&remote, &cid));
    (result, seen.into_inner())
}

fn compact(value: &str) -> String {
    value
        .chars()
        .filter(|c| !c.is_whitespace() && !c.is_control())
        .collect::<String>()
        .to_ascii_lowercase()
}

fn resource_url_ok(value: &str) -> bool {
    let v = compact(value);
    v.starts_with("stoke-remote://")
        || v.starts_with("stoke-att://")
        || v.starts_with('#')
        || (v.starts_with("data:image/") && !v.starts_with("data:image/svg"))
}

fn href_ok(value: &str) -> bool {
    let v = compact(value);
    ["http://", "https://", "mailto:", "tel:", "#"]
        .iter()
        .any(|p| v.starts_with(p))
}

/// Tokenises CSS as a browser would and rejects anything that loads or executes: `url()`
/// to a non-app URL, `@import`, `@font-face`, URL-like functions and binding properties.
fn css_ok(css: &str) -> Result<(), String> {
    let mut parser = Parser::new(css);
    css_tokens_ok(&mut parser).map_err(|why| format!("{why}: {css}"))
}

fn css_tokens_ok(p: &mut Parser<'_>) -> Result<(), String> {
    while let Ok(token) = p.next_including_whitespace() {
        let token = token.clone();
        match &token {
            Token::UnquotedUrl(url) if !resource_url_ok(url) => {
                return Err(format!("url({url})"));
            }
            Token::AtKeyword(name) => {
                let name = name.to_ascii_lowercase();
                if name == "import" || name == "font-face" || name == "namespace" {
                    return Err(format!("@{name}"));
                }
            }
            Token::Ident(name) => {
                let name = name.to_ascii_lowercase();
                if ["behavior", "-moz-binding", "-ms-behavior"].contains(&name.as_str()) {
                    return Err(name);
                }
            }
            Token::Function(name) => {
                let name = name.to_ascii_lowercase();
                if [
                    "expression",
                    "image-set",
                    "-webkit-image-set",
                    "src",
                    "image",
                    "cross-fade",
                    "element",
                    "paint",
                    "attr",
                ]
                .contains(&name.as_str())
                {
                    return Err(format!("{name}()"));
                }
                let url_check = name == "url";
                let inner: Result<Result<(), String>, ParseError<()>> = p.parse_nested_block(|p| {
                    if url_check {
                        let target = p.expect_string().map(|s| s.to_string()).unwrap_or_default();
                        while p.next().is_ok() {}
                        if resource_url_ok(&target) {
                            return Ok(Ok(()));
                        }
                        return Ok(Err(format!("url({target})")));
                    }
                    Ok(css_tokens_ok(p))
                });
                if let Ok(Err(why)) = inner {
                    return Err(why);
                }
            }
            Token::ParenthesisBlock | Token::SquareBracketBlock | Token::CurlyBracketBlock => {
                let inner: Result<Result<(), String>, ParseError<()>> =
                    p.parse_nested_block(|p| Ok(css_tokens_ok(p)));
                if let Ok(Err(why)) = inner {
                    return Err(why);
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// Parses sanitiser output the way the iframe would and checks the safety invariants:
/// allowed elements only, no event handlers, safe link schemes, and resource URLs that come
/// only from the app's own schemes or `data:image/`.
pub fn check_safe(html: &str) -> Result<(), String> {
    let doc = Document::from(html);
    let mut styles = 0;
    for node in doc.root().descendants() {
        if !node.is_element() {
            continue;
        }
        let name = node.node_name().map(|n| n.to_string()).unwrap_or_default();
        let ns_ok = node
            .qual_name_ref()
            .is_some_and(|q| &*q.ns == "http://www.w3.org/1999/xhtml");
        if !ns_ok || !ALLOWED.contains(&name.as_str()) {
            return Err(format!("element <{name}> in output: {html}"));
        }
        if name == "style" {
            styles += 1;
            let css = node.text();
            if css.contains('<') {
                return Err(format!("`<` inside <style>: {html}"));
            }
            css_ok(&css)?;
        }
        for attr in node.attrs() {
            let attr_name = attr.name.local.to_string().to_ascii_lowercase();
            let value = attr.value.to_string();
            if attr_name.starts_with("on") {
                return Err(format!("event handler {attr_name} in output: {html}"));
            }
            let ok = match attr_name.as_str() {
                "href" => href_ok(&value),
                "src" | "background" => resource_url_ok(&value),
                "srcset" => value
                    .split(',')
                    .all(|c| resource_url_ok(c.split_whitespace().next().unwrap_or("#"))),
                "style" => css_ok(&value).is_ok(),
                "action" | "formaction" | "poster" | "data" | "ping" | "xlink:href" | "lowsrc"
                | "dynsrc" => false,
                "rel" => value == "noopener noreferrer",
                "class" | "id" | "title" | "alt" => true,
                _ => !compact(&value).contains("javascript:"),
            };
            if !ok {
                return Err(format!("unsafe {attr_name}={value:?} in output: {html}"));
            }
        }
    }
    if styles > 1 {
        return Err(format!("{styles} style elements in output: {html}"));
    }
    Ok(())
}

pub fn assert_safe(html: &str) {
    if let Err(problem) = check_safe(html) {
        panic!("{problem}");
    }
}
