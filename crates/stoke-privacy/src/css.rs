//! CSS sanitiser for `<style>` blocks and `style` attributes.
//!
//! Works on cssparser tokens, so escapes (`\75 rl(`), comments and odd whitespace are
//! resolved the same way a browser resolves them. Every `url()` goes through a handler that
//! either rewrites it or replaces it with `none`. Anything that could load or execute
//! something without a `url()` token is dropped: `@import`, `@font-face`, unknown at-rules,
//! functions outside an allowlist (`image-set()`, `src()`, `expression()`, `attr()`, …) and
//! binding properties.

use cssparser::{
    CowRcStr, Delimiter, ParseError, Parser, ToCss, Token, TokenSerializationType,
    serialize_identifier, serialize_string,
};

use crate::model::ResourceKind;

/// Receives every URL the sanitiser meets.
pub(crate) trait UrlHandler {
    /// A URL that would load as an image. Returns the URL to write, or `None` to write `none`.
    fn image(&mut self, raw: &str) -> Option<String>;
    /// A URL inside a construct that is always removed (`@import`, `@font-face`).
    fn removed(&mut self, raw: &str, kind: ResourceKind);
}

/// Sanitises a stylesheet (the content of a `<style>` element).
///
/// The result never contains `<`, so it can be placed inside `<style>` without ending it.
pub(crate) fn sanitize_stylesheet(css: &str, handler: &mut dyn UrlHandler) -> String {
    let mut parser = Parser::new(css);
    let mut out = String::new();
    rule_list(&mut parser, &mut out, handler);
    finish(out)
}

/// Sanitises a declaration list (the value of a `style` attribute).
pub(crate) fn sanitize_declarations(style: &str, handler: &mut dyn UrlHandler) -> String {
    let mut parser = Parser::new(style);
    let mut out = String::new();
    declaration_list(&mut parser, &mut out, handler);
    let out = finish(out);
    out.trim_end_matches(';').to_owned()
}

/// Lowercased `(property, value)` pairs of a declaration list, for inspecting inline styles.
/// URLs are left as they are and nothing is reported.
pub(crate) fn declarations(style: &str) -> Vec<(String, String)> {
    let mut parser = Parser::new(style);
    let mut result = Vec::new();
    let mut handler = Passthrough;
    loop {
        parser.skip_whitespace();
        let name = match parser.next() {
            Err(_) => break,
            Ok(Token::Ident(name)) => name.to_ascii_lowercase(),
            Ok(_) => {
                skip_declaration(&mut parser);
                continue;
            }
        };
        let mut value = Out::default();
        let parsed: Result<(), ParseError<Forbidden>> =
            parser.parse_until_after(Delimiter::Semicolon, |p| {
                p.expect_colon()?;
                component_values(p, &mut value, &mut handler, Context::Value)
            });
        if parsed.is_ok() {
            result.push((name, value.text.trim().to_ascii_lowercase()));
        }
    }
    result
}

struct Passthrough;

impl UrlHandler for Passthrough {
    fn image(&mut self, raw: &str) -> Option<String> {
        Some(raw.to_owned())
    }
    fn removed(&mut self, _raw: &str, _kind: ResourceKind) {}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Forbidden;

type Parsed = Result<(), ParseError<Forbidden>>;

fn forbidden() -> Parsed {
    Err(ParseError::custom(Forbidden))
}

/// `</style` must never appear in the output; escaping every `<` is the simplest guarantee.
/// Inside strings `\3c ` decodes back to `<`; elsewhere `<` is never valid CSS anyway.
fn finish(out: String) -> String {
    if out.contains('<') {
        out.replace('<', "\\3c ")
    } else {
        out
    }
}

#[derive(Default)]
struct Out {
    text: String,
    previous: TokenSerializationType,
}

impl Out {
    fn token(&mut self, token: &Token<'_>) {
        self.separate(token.serialization_type());
        let _ = token.to_css(&mut self.text);
        self.previous = token.serialization_type();
    }

    fn function(&mut self, name: &str) {
        let ty = Token::Function(CowRcStr::from(name)).serialization_type();
        self.separate(ty);
        let _ = serialize_identifier(name, &mut self.text);
        self.text.push('(');
        self.previous = ty;
    }

    fn open(&mut self, token: &Token<'_>, opening: char) {
        self.separate(token.serialization_type());
        self.text.push(opening);
        self.previous = token.serialization_type();
    }

    fn close(&mut self, closing: Token<'_>, ch: char) {
        self.text.push(ch);
        self.previous = closing.serialization_type();
    }

    fn url(&mut self, url: Option<String>) {
        match url {
            Some(url) => {
                self.function("url");
                let _ = serialize_string(&url, &mut self.text);
                self.close(Token::CloseParenthesis, ')');
            }
            None => self.token(&Token::Ident(CowRcStr::from("none"))),
        }
    }

    /// Tokens that were separated only by a comment would otherwise merge into one.
    fn separate(&mut self, next: TokenSerializationType) {
        if self.previous.needs_separator_when_before(next) {
            self.text.push_str("/**/");
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Context {
    Value,
    Selector,
    AtPrelude,
}

const ALLOWED_FUNCTIONS: &[&str] = &[
    "abs",
    "acos",
    "asin",
    "atan",
    "atan2",
    "blur",
    "brightness",
    "calc",
    "circle",
    "clamp",
    "color",
    "color-mix",
    "color-stop",
    "conic-gradient",
    "contrast",
    "cos",
    "counter",
    "counters",
    "cubic-bezier",
    "drop-shadow",
    "ellipse",
    "exp",
    "fit-content",
    "from",
    "grayscale",
    "hsl",
    "hsla",
    "hue-rotate",
    "hwb",
    "hypot",
    "inset",
    "invert",
    "lab",
    "lch",
    "light-dark",
    "linear-gradient",
    "log",
    "matrix",
    "matrix3d",
    "max",
    "min",
    "minmax",
    "mod",
    "oklab",
    "oklch",
    "opacity",
    "perspective",
    "polygon",
    "pow",
    "radial-gradient",
    "rem",
    "repeat",
    "repeating-conic-gradient",
    "repeating-linear-gradient",
    "repeating-radial-gradient",
    "rgb",
    "rgba",
    "rotate",
    "rotate3d",
    "rotatex",
    "rotatey",
    "rotatez",
    "round",
    "saturate",
    "scale",
    "scale3d",
    "scalex",
    "scaley",
    "scalez",
    "sepia",
    "sign",
    "sin",
    "skew",
    "skewx",
    "skewy",
    "sqrt",
    "steps",
    "tan",
    "to",
    "translate",
    "translate3d",
    "translatex",
    "translatey",
    "translatez",
    "var",
    "-moz-linear-gradient",
    "-moz-radial-gradient",
    "-o-linear-gradient",
    "-webkit-gradient",
    "-webkit-linear-gradient",
    "-webkit-radial-gradient",
];

/// Functions never allowed, even in selectors (where unknown functions are otherwise kept).
const URL_LIKE_FUNCTIONS: &[&str] = &[
    "src",
    "image",
    "image-set",
    "-webkit-image-set",
    "cross-fade",
    "-webkit-cross-fade",
    "element",
    "-moz-element",
    "expression",
    "paint",
];

const BLOCKED_PROPERTIES: &[&str] = &["behavior", "-ms-behavior", "-moz-binding", "binding"];

const NESTED_RULE_AT_RULES: &[&str] = &["media", "supports", "container", "layer"];
const KEYFRAMES_AT_RULES: &[&str] = &[
    "keyframes",
    "-webkit-keyframes",
    "-moz-keyframes",
    "-o-keyframes",
];

fn component_values(
    p: &mut Parser<'_>,
    out: &mut Out,
    handler: &mut dyn UrlHandler,
    context: Context,
) -> Parsed {
    loop {
        let token = match p.next_including_whitespace() {
            Ok(token) => token.clone(),
            Err(_) => return Ok(()),
        };
        match token {
            // Escapes can build idents such as `url\(` that only look like syntax; outside
            // selectors (where `.sm\:hidden` is common) they have no legitimate use.
            Token::Ident(ref name) if context != Context::Selector && !plain_ident(name) => {
                return forbidden();
            }
            // A colon never belongs in a declaration value; it only shows up in garbage and in
            // IE's `progid:` filters.
            Token::Colon if context == Context::Value => return forbidden(),
            Token::UnquotedUrl(raw) => {
                if context != Context::Value {
                    return forbidden();
                }
                out.url(handler.image(&raw));
            }
            Token::Function(name) => {
                let lower = name.to_ascii_lowercase();
                if lower == "url" {
                    if context != Context::Value {
                        return forbidden();
                    }
                    let raw = p.parse_nested_block(|p| {
                        let raw = p.expect_string()?.as_ref().to_owned();
                        Ok::<_, ParseError<Forbidden>>(raw)
                    })?;
                    out.url(handler.image(&raw));
                } else if URL_LIKE_FUNCTIONS.contains(&lower.as_str()) {
                    return forbidden();
                } else if context == Context::Selector
                    || ALLOWED_FUNCTIONS.contains(&lower.as_str())
                    || (context == Context::AtPrelude && lower == "selector")
                {
                    out.function(&name);
                    p.parse_nested_block(|p| component_values(p, out, handler, context))?;
                    out.close(Token::CloseParenthesis, ')');
                } else {
                    return forbidden();
                }
            }
            Token::ParenthesisBlock => {
                out.open(&token, '(');
                p.parse_nested_block(|p| component_values(p, out, handler, context))?;
                out.close(Token::CloseParenthesis, ')');
            }
            Token::SquareBracketBlock => {
                out.open(&token, '[');
                p.parse_nested_block(|p| component_values(p, out, handler, context))?;
                out.close(Token::CloseSquareBracket, ']');
            }
            Token::CurlyBracketBlock
            | Token::BadUrl(_)
            | Token::BadString(_)
            | Token::CloseParenthesis
            | Token::CloseSquareBracket
            | Token::CloseCurlyBracket
            | Token::CDO
            | Token::CDC
            | Token::Semicolon
            | Token::AtKeyword(_)
            | Token::Delim('<' | '\\' | '@') => return forbidden(),
            other => out.token(&other),
        }
    }
}

fn plain_ident(name: &str) -> bool {
    name.chars()
        .all(|c| !c.is_ascii() || c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn skip_declaration(p: &mut Parser<'_>) {
    let _: Parsed = p.parse_until_after(Delimiter::Semicolon, |p| {
        while p.next().is_ok() {}
        Ok(())
    });
}

fn declaration_list(p: &mut Parser<'_>, out: &mut String, handler: &mut dyn UrlHandler) {
    loop {
        p.skip_whitespace();
        let name = match p.next() {
            Err(_) => break,
            Ok(Token::Semicolon) => continue,
            Ok(Token::Ident(name)) => name.clone(),
            Ok(_) => {
                // Garbage, a nested rule or an at-rule: drop it up to the next `;`.
                skip_declaration(p);
                continue;
            }
        };
        let mut value = Out::default();
        let parsed: Parsed = p.parse_until_after(Delimiter::Semicolon, |p| {
            p.expect_colon()?;
            component_values(p, &mut value, handler, Context::Value)
        });
        let lower = name.to_ascii_lowercase();
        let value = value.text.trim();
        if parsed.is_ok()
            && !value.is_empty()
            && plain_ident(&name)
            && !BLOCKED_PROPERTIES.contains(&lower.as_str())
        {
            let _ = serialize_identifier(&name, out);
            out.push(':');
            out.push_str(value);
            out.push(';');
        }
    }
}

fn rule_list(p: &mut Parser<'_>, out: &mut String, handler: &mut dyn UrlHandler) {
    loop {
        p.skip_whitespace();
        let start = p.state();
        let token = match p.next() {
            Ok(token) => token.clone(),
            Err(_) => break,
        };
        match token {
            Token::CDO | Token::CDC | Token::Semicolon => {}
            Token::AtKeyword(name) => at_rule(&name, p, out, handler),
            _ => {
                p.reset(&start);
                qualified_rule(p, out, handler);
            }
        }
    }
}

fn qualified_rule(p: &mut Parser<'_>, out: &mut String, handler: &mut dyn UrlHandler) {
    let mut prelude = Out::default();
    let prelude_ok = p
        .parse_until_before(Delimiter::CurlyBracketBlock, |p| {
            component_values(p, &mut prelude, handler, Context::Selector)
        })
        .is_ok();
    if !matches!(p.next(), Ok(Token::CurlyBracketBlock)) {
        return;
    }
    let mut body = String::new();
    let body_ok = p
        .parse_nested_block(|p| {
            declaration_list(p, &mut body, handler);
            Ok::<_, ParseError<Forbidden>>(())
        })
        .is_ok();
    let selector = prelude.text.trim();
    if prelude_ok && body_ok && !selector.is_empty() && !body.is_empty() {
        out.push_str(selector);
        out.push('{');
        out.push_str(body.trim_end_matches(';'));
        out.push('}');
    }
}

fn at_rule(name: &str, p: &mut Parser<'_>, out: &mut String, handler: &mut dyn UrlHandler) {
    let lower = name.to_ascii_lowercase();
    match lower.as_str() {
        "import" => collect_removed_urls(p, handler, ResourceKind::Stylesheet, true),
        "font-face" => collect_removed_urls(p, handler, ResourceKind::Font, false),
        _ if NESTED_RULE_AT_RULES.contains(&lower.as_str())
            || KEYFRAMES_AT_RULES.contains(&lower.as_str()) =>
        {
            let mut prelude = Out::default();
            let prelude_ok = p
                .parse_until_before(Delimiter::CurlyBracketBlock | Delimiter::Semicolon, |p| {
                    component_values(p, &mut prelude, handler, Context::AtPrelude)
                })
                .is_ok();
            if !matches!(p.next(), Ok(Token::CurlyBracketBlock)) {
                return;
            }
            let mut body = String::new();
            let body_ok = p
                .parse_nested_block(|p| {
                    rule_list(p, &mut body, handler);
                    Ok::<_, ParseError<Forbidden>>(())
                })
                .is_ok();
            if prelude_ok && body_ok && !body.is_empty() {
                out.push('@');
                let _ = serialize_identifier(name, out);
                let prelude = prelude.text.trim();
                if !prelude.is_empty() {
                    out.push(' ');
                    out.push_str(prelude);
                }
                out.push('{');
                out.push_str(&body);
                out.push('}');
            }
        }
        _ => skip_at_rule(p),
    }
}

fn skip_at_rule(p: &mut Parser<'_>) {
    while let Ok(token) = p.next() {
        if matches!(token, Token::Semicolon | Token::CurlyBracketBlock) {
            break;
        }
    }
}

/// Records the URLs of a construct that is dropped as a whole, then skips it.
fn collect_removed_urls(
    p: &mut Parser<'_>,
    handler: &mut dyn UrlHandler,
    kind: ResourceKind,
    strings_are_urls: bool,
) {
    while let Ok(token) = p.next() {
        let token = token.clone();
        match token {
            Token::Semicolon => break,
            Token::CurlyBracketBlock => {
                let _: Parsed = p.parse_nested_block(|p| {
                    collect_nested_urls(p, handler, kind);
                    Ok(())
                });
                break;
            }
            Token::QuotedString(raw) if strings_are_urls => handler.removed(&raw, kind),
            _ => visit_url_token(&token, p, handler, kind),
        }
    }
}

fn collect_nested_urls(p: &mut Parser<'_>, handler: &mut dyn UrlHandler, kind: ResourceKind) {
    while let Ok(token) = p.next() {
        let token = token.clone();
        visit_url_token(&token, p, handler, kind);
    }
}

fn visit_url_token(
    token: &Token<'_>,
    p: &mut Parser<'_>,
    handler: &mut dyn UrlHandler,
    kind: ResourceKind,
) {
    match token {
        Token::UnquotedUrl(raw) => handler.removed(raw, kind),
        Token::Function(name) if name.eq_ignore_ascii_case("url") => {
            let raw: Result<String, ParseError<Forbidden>> = p.parse_nested_block(|p| {
                let raw = p.expect_string()?.as_ref().to_owned();
                while p.next().is_ok() {}
                Ok(raw)
            });
            if let Ok(raw) = raw {
                handler.removed(&raw, kind);
            }
        }
        Token::Function(_)
        | Token::ParenthesisBlock
        | Token::SquareBracketBlock
        | Token::CurlyBracketBlock => {
            let _: Parsed = p.parse_nested_block(|p| {
                collect_nested_urls(p, handler, kind);
                Ok(())
            });
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Recorder {
        images: Vec<String>,
        removed: Vec<(String, ResourceKind)>,
        allow: bool,
    }

    impl UrlHandler for Recorder {
        fn image(&mut self, raw: &str) -> Option<String> {
            self.images.push(raw.to_owned());
            self.allow.then(|| format!("proxy:{raw}"))
        }
        fn removed(&mut self, raw: &str, kind: ResourceKind) {
            self.removed.push((raw.to_owned(), kind));
        }
    }

    fn block(css: &str) -> (String, Recorder) {
        let mut r = Recorder::default();
        let out = sanitize_stylesheet(css, &mut r);
        (out, r)
    }

    fn inline(css: &str) -> (String, Recorder) {
        let mut r = Recorder::default();
        let out = sanitize_declarations(css, &mut r);
        (out, r)
    }

    #[test]
    fn keeps_ordinary_formatting() {
        let (out, _) =
            inline("color: #333; font-family: 'Helvetica Neue', Arial; padding: 0 4px !important");
        assert_eq!(
            out,
            "color:#333;font-family:\"Helvetica Neue\", Arial;padding:0 4px !important"
        );
        let (out, _) = block(
            ".btn { background-color: #0a84ff; border-radius: 999px } @media (max-width: 600px) { .col { width: 100% !important } }",
        );
        assert_eq!(
            out,
            ".btn{background-color:#0a84ff;border-radius:999px}@media (max-width: 600px){.col{width:100% !important}}"
        );
    }

    #[test]
    fn urls_are_routed_through_the_handler() {
        let (out, r) = inline("background: #fff url(https://img.example.com/bg.png) no-repeat");
        assert_eq!(out, "background:#fff none no-repeat");
        assert_eq!(r.images, ["https://img.example.com/bg.png"]);

        let mut allow = Recorder {
            allow: true,
            ..Recorder::default()
        };
        let out = sanitize_declarations(
            "background-image:url( 'https://a.example/x.png' )",
            &mut allow,
        );
        assert_eq!(
            out,
            "background-image:url(\"proxy:https://a.example/x.png\")"
        );
    }

    #[test]
    fn escaped_and_commented_urls_are_still_found() {
        for css in [
            r"background:\75 rl(https://t.example/a.png)",
            r"background:u\72l(https://t.example/a.png)",
            r"background:URL(https://t.example/a.png)",
            "background:/* x */url(https://t.example/a.png)",
            "background:url(\"https://t.example/a.png\")",
        ] {
            let (out, r) = inline(css);
            assert_eq!(r.images, ["https://t.example/a.png"], "{css}");
            assert!(!out.contains("t.example"), "{css} -> {out}");
        }
    }

    #[test]
    fn dangerous_functions_drop_the_declaration() {
        for css in [
            "width: expression(alert(1))",
            r"width: expr\65ssion(alert(1))",
            "background-image: image-set('https://t.example/a.png' 1x)",
            "background-image: -webkit-image-set(url(https://t.example/a.png) 1x)",
            "background-image: src('https://t.example/a.png')",
            "content: attr(data-x)",
            "background: cross-fade(url(a.png), url(b.png), 50%)",
            "background: paint(worklet)",
            "background: element(#x)",
        ] {
            let (out, _) = inline(&format!("color:red;{css};margin:0"));
            assert_eq!(out, "color:red;margin:0", "{css}");
        }
    }

    #[test]
    fn escaped_syntax_in_values_drops_the_declaration() {
        let (out, r) = inline(
            r"color:red;background-image:\0075\0072\006C\0028'\006a\0061\0076\0061\0073cript:x'\0029;margin:0",
        );
        assert_eq!(out, "color:red;margin:0");
        assert!(r.images.is_empty());
        let (out, _) = inline(r"font-family:\5FAE\8F6F\96C5\9ED1, sans-serif");
        assert_eq!(out, "font-family:微软雅黑, sans-serif");
        let (out, _) = inline(
            "javascript:behavior:x;filter:progid:DXImageTransform.Microsoft.gradient(startColorstr='#fff');color:red",
        );
        assert_eq!(out, "color:red");
        let (out, _) = block(r".sm\:hidden{display:none}");
        assert_eq!(out, r".sm\:hidden{display:none}");
    }

    #[test]
    fn binding_properties_are_dropped() {
        let (out, _) = inline("behavior: url(x.htc); -moz-binding: url(x.xml#b); color: red");
        assert_eq!(out, "color:red");
        let (out, _) = inline(r"\62 ehavior: url(x.htc); color: red");
        assert_eq!(out, "color:red");
    }

    #[test]
    fn imports_and_font_faces_are_removed_but_reported() {
        let (out, r) = block(
            "@import url(https://fonts.example.com/css?family=X); @import 'https://evil.example/a.css'; \
             @font-face { font-family: X; src: url(https://fonts.example.com/x.woff2) format('woff2') } \
             p { color: red }",
        );
        assert_eq!(out, "p{color:red}");
        assert_eq!(
            r.removed,
            [
                (
                    "https://fonts.example.com/css?family=X".to_owned(),
                    ResourceKind::Stylesheet
                ),
                (
                    "https://evil.example/a.css".to_owned(),
                    ResourceKind::Stylesheet
                ),
                (
                    "https://fonts.example.com/x.woff2".to_owned(),
                    ResourceKind::Font
                ),
            ]
        );
        assert!(r.images.is_empty());
    }

    #[test]
    fn obfuscated_import_is_removed() {
        let (out, r) = block(r"@\69mport url(https://evil.example/a.css); p{color:red}");
        assert_eq!(out, "p{color:red}");
        assert_eq!(r.removed.len(), 1);
    }

    #[test]
    fn unknown_at_rules_are_dropped() {
        let (out, _) = block(
            "@charset 'utf-8'; @namespace url(http://www.w3.org/1999/xhtml); @page { margin: 1cm } \
             @-moz-document url-prefix() { p { color: red } } a { color: blue }",
        );
        assert_eq!(out, "a{color:blue}");
    }

    #[test]
    fn keyframes_and_supports_survive() {
        let (out, _) = block(
            "@keyframes pulse { from { opacity: 0 } 50% { opacity: .5 } to { opacity: 1 } } \
             @supports (display: grid) { .g { display: grid } }",
        );
        assert_eq!(
            out,
            "@keyframes pulse{from{opacity:0}50%{opacity:0.5}to{opacity:1}}@supports (display: grid){.g{display:grid}}"
        );
    }

    #[test]
    fn selectors_with_functions_are_kept_but_urls_in_selectors_drop_the_rule() {
        let (out, _) =
            block("td:not(.x) > a[href^='https'] { color: red } a:url(x) { color: blue }");
        assert_eq!(out, "td:not(.x) > a[href^=\"https\"]{color:red}");
    }

    #[test]
    fn output_never_contains_a_tag_opener() {
        let (out, _) = block("p::after { content: '</style><script>alert(1)</script>' }");
        assert!(!out.contains('<'), "{out}");
        assert!(out.contains("\\3c /style"));
        let (out, _) = block("<!-- p { color: red } -->");
        assert_eq!(out, "p{color:red}");
        let (out, _) = block(r"p\<x { color: red }");
        assert!(!out.contains('<'), "{out}");
    }

    #[test]
    fn comment_separated_tokens_do_not_merge() {
        let (out, _) = block("a/**/b { color: red }");
        assert_eq!(out, "a/**/b{color:red}");
        let (out, _) = inline("width: 1px/**/solid");
        assert_eq!(out, "width:1px/**/solid");
    }

    #[test]
    fn bad_tokens_drop_only_their_declaration() {
        let (out, _) = inline("color: red; background: url(https://a.example/x y.png); margin: 0");
        assert_eq!(out, "color:red;margin:0");
        let (out, _) = inline("color: red; font-family: 'unterminated\n; margin: 0");
        assert_eq!(out, "color:red;margin:0");
    }

    #[test]
    fn deep_nesting_does_not_overflow() {
        let css = format!(
            "{}p{{color:red}}{}",
            "@media screen{".repeat(5000),
            "}".repeat(5000)
        );
        let (out, _) = block(&css);
        assert!(out.len() < css.len());
        let style = format!("width:{}1{}", "calc(".repeat(5000), ")".repeat(5000));
        let (out, _) = inline(&style);
        assert_eq!(out, "");
    }

    #[test]
    fn declarations_are_listed_lowercase() {
        assert_eq!(
            declarations("Display: NONE; width:1PX ; bogus; height : 0"),
            [
                ("display".to_owned(), "none".to_owned()),
                ("width".to_owned(), "1px".to_owned()),
                ("height".to_owned(), "0".to_owned()),
            ]
        );
    }
}
