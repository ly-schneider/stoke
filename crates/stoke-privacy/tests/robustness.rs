//! No panics, no stack overflows and no unsafe output on random, truncated, malformed and very
//! large input.

mod common;

use common::{check_safe, sanitize_allowed, sanitize_blocked};
use proptest::prelude::*;
use stoke_privacy::{
    Body, clean_link, html_to_text, is_blocked_host, parse_unsubscribe, preview, strip_invisible,
    verify_sender, visible_text,
};

const NEWSLETTER: &str = include_str!("fixtures/newsletter.html");
const RECEIPT: &str = include_str!("fixtures/receipt.html");
const REPLY: &str = include_str!("fixtures/reply.html");

/// Pieces that exercise the parser's states: tags in odd contexts, raw-text elements,
/// foreign content, broken quotes, entities, CSS and URL tricks.
const PIECES: &[&str] = &[
    "<",
    ">",
    "</",
    "/>",
    "=",
    "\"",
    "'",
    "`",
    " ",
    "\n",
    "\t",
    "\0",
    "&",
    "&amp;",
    "&#106;",
    "&#x3c;",
    "&lt;",
    "&colon;",
    "&Tab;",
    "<!--",
    "-->",
    "<!",
    "<![CDATA[",
    "]]>",
    "<?xml ?>",
    "<!DOCTYPE html>",
    "<html>",
    "<head>",
    "<body>",
    "</body>",
    "<p>",
    "</p>",
    "<div>",
    "</div>",
    "<table>",
    "<tr>",
    "<td>",
    "</td>",
    "</table>",
    "<a ",
    "<a href=",
    "</a>",
    "<img ",
    "<img src=",
    "<script>",
    "</script>",
    "<style>",
    "</style>",
    "<svg>",
    "</svg>",
    "<math>",
    "<mi>",
    "<mtext>",
    "<mglyph>",
    "<foreignObject>",
    "<noscript>",
    "</noscript>",
    "<template>",
    "<textarea>",
    "<title>",
    "<xmp>",
    "<iframe>",
    "<object>",
    "<embed ",
    "<select>",
    "<option>",
    "<form>",
    "<input ",
    "<button>",
    "<base href=",
    "<meta ",
    "<link ",
    "<plaintext>",
    "<frameset>",
    "<noembed>",
    "<image ",
    "src=",
    "srcset=",
    "href=",
    "style=",
    "background=",
    "onerror=",
    "onload=",
    "alt=",
    "width=1",
    "height=1",
    "class=x",
    "javascript:",
    "jav&#x09;ascript:",
    "vbscript:",
    "data:text/html,",
    "data:image/png;base64,AAAA",
    "data:image/svg+xml,",
    "cid:x",
    "https://t.example/a.png",
    "http://t.example/b",
    "//t.example/c",
    "https://list-manage.com/track/open.php",
    "stoke-remote://localhost/1",
    "url(",
    ")",
    "url(https://t.example/u)",
    "@import ",
    "@font-face{src:url(https://t.example/f)}",
    "expression(",
    "\\75 rl(",
    "image-set(",
    "{",
    "}",
    ";",
    ":",
    "/*",
    "*/",
    "\\",
    "display:none",
    "behavior:",
    "ä",
    "€",
    "\u{200B}",
    "\u{202E}",
    "😀",
    "\r\n",
];

fn soup() -> impl Strategy<Value = String> {
    prop::collection::vec(prop::sample::select(PIECES), 0..80).prop_map(|p| p.concat())
}

fn truncated_document() -> impl Strategy<Value = String> {
    (
        prop::sample::select(&[NEWSLETTER, RECEIPT, REPLY][..]),
        any::<prop::sample::Index>(),
        any::<prop::sample::Index>(),
    )
        .prop_map(|(doc, start, len)| {
            let start = floor_char_boundary(doc, start.index(doc.len()));
            let end = floor_char_boundary(doc, start + len.index(doc.len() - start + 1));
            doc[start..end.max(start)].to_owned()
        })
}

fn floor_char_boundary(s: &str, mut index: usize) -> usize {
    index = index.min(s.len());
    while !s.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn check_all_entry_points(input: &str) -> Result<(), TestCaseError> {
    let blocked = sanitize_blocked(input);
    check_safe(&blocked.html).map_err(TestCaseError::fail)?;

    let (allowed, _) = sanitize_allowed(input);
    check_safe(&allowed.html).map_err(TestCaseError::fail)?;

    let _ = html_to_text(input);
    let visible = visible_text(input);
    prop_assert_eq!(strip_invisible(&visible), visible);
    let stripped = strip_invisible(input);
    prop_assert_eq!(strip_invisible(&stripped), stripped);
    let line = preview(Body::Html(input), 120);
    prop_assert!(line.chars().count() <= 120);
    prop_assert!(!line.contains('\n'));
    let _ = preview(Body::Text(input), 40);
    let _ = clean_link(input);
    let _ = parse_unsubscribe(input, Some(input));
    let _ = verify_sender(&[input, input], input, &[input]);
    let _ = is_blocked_host(input);
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(400))]

    #[test]
    fn html_soup_is_handled(input in soup()) {
        check_all_entry_points(&input)?;
    }

    #[test]
    fn arbitrary_strings_are_handled(input in any::<String>()) {
        check_all_entry_points(&input)?;
    }

    #[test]
    fn truncated_documents_are_handled(input in truncated_document()) {
        check_all_entry_points(&input)?;
    }

    #[test]
    fn style_soup_in_attributes_and_blocks(input in prop::collection::vec(prop::sample::select(PIECES), 0..40)) {
        let css = input.concat();
        let escaped = css.replace('&', "&amp;").replace('"', "&quot;");
        let html = format!("<style>{css}</style><div style=\"{escaped}\">x</div>");
        check_all_entry_points(&html)?;
    }

    #[test]
    fn link_cleaning_is_idempotent(path in "[a-z/]{0,12}", params in prop::collection::vec(("(utm_source|id|q|fbclid|mc_eid|x)", "[a-z0-9%+]{0,6}"), 0..5)) {
        let query: Vec<String> = params.iter().map(|(k, v)| format!("{k}={v}")).collect();
        let url = format!("https://shop.example.com/{path}?{}", query.join("&"));
        if let Some(once) = clean_link(&url) {
            let twice = clean_link(&once.url).expect("cleaned link stays valid");
            prop_assert_eq!(&twice.url, &once.url);
            prop_assert!(!twice.changed);
            prop_assert!(!once.url.contains("utm_") && !once.url.contains("fbclid"));
        }
    }
}

#[test]
fn deeply_nested_elements_do_not_overflow_the_stack() {
    for (open, close) in [
        ("<div>", "</div>"),
        ("<table><tr><td>", "</td></tr></table>"),
        ("<b><i>", "</i></b>"),
        ("<blockquote type=cite>", "</blockquote>"),
        ("<svg><g>", "</g></svg>"),
    ] {
        // html5ever's tree builder is quadratic in nesting depth, so this stays moderate;
        // what matters is that no stage recurses per level.
        let depth = 5_000;
        let html = format!("{}deep{}", open.repeat(depth), close.repeat(depth));
        let result = sanitize_blocked(&html);
        assert!(check_safe(&result.html).is_ok());
        let _ = html_to_text(&html);
        let _ = preview(Body::Html(&html), 100);
        let styled = format!("<style>div div .x{{display:none}} b i{{color:#fff}}</style>{html}");
        let _ = visible_text(&styled);
    }
}

#[test]
fn deeply_nested_css_does_not_overflow_the_stack() {
    let depth = 50_000;
    let css = format!(
        "{}p{{color:red}}{}",
        "@media all{".repeat(depth),
        "}".repeat(depth)
    );
    let style = format!("width:{}1px{}", "calc(".repeat(depth), ")".repeat(depth));
    let html = format!("<style>{css}</style><p style=\"{style}\">x</p>");
    let result = sanitize_blocked(&html);
    assert!(check_safe(&result.html).is_ok());
}

#[test]
fn unclosed_and_misnested_tags() {
    for html in [
        "<p><b><i>text</p></b></i>",
        "<table><p>misplaced<td>cell</table>",
        "<a href=https://x.example><a href=https://y.example>nested</a></a>",
        "<img src=\"https://t.example/a.png",
        "<div style=\"background:url(https://t.example/a.png",
        "<style>p{background:url(https://t.example/a.png",
        "<!-- never closed <img src=https://t.example/a.png>",
        "<p>a</p></html><p>after html</p><img src=https://t.example/x.png>",
    ] {
        let result = sanitize_blocked(html);
        assert!(
            check_safe(&result.html).is_ok(),
            "{html} -> {}",
            result.html
        );
        assert!(
            !result.html.contains("t.example/"),
            "{html} -> {}",
            result.html
        );
    }
}

#[test]
fn large_input() {
    let big = NEWSLETTER.repeat(100);
    assert!(big.len() > 500_000);
    let result = sanitize_blocked(&big);
    assert!(check_safe(&result.html).is_ok());
    assert_eq!(
        result.report.trackers_blocked, 2,
        "repeated trackers count once"
    );

    let many_attributes = format!(
        "<div {}>x</div>",
        (0..20_000)
            .map(|i| format!("data-a{i}=\"{i}\" "))
            .collect::<String>()
    );
    assert_eq!(sanitize_blocked(&many_attributes).html, "<div>x</div>");

    let huge_style = format!("<p style=\"{}\">x</p>", "color:red;".repeat(100_000));
    assert!(
        sanitize_blocked(&huge_style)
            .html
            .starts_with("<p style=\"color:red;")
    );

    let long_text = "Lorem ipsum ".repeat(200_000);
    assert_eq!(preview(Body::Text(&long_text), 30).chars().count(), 30);

    let many_images: String = (0..5_000)
        .map(|i| format!("<img src=\"https://cdn.example.com/{i}.png\" width=10 height=10>"))
        .collect();
    let result = sanitize_blocked(&many_images);
    assert_eq!(result.report.images_blocked, 5_000);
    assert_eq!(result.remote_resources.len(), 5_000);
}

#[test]
fn control_characters_and_odd_unicode() {
    let html = "\u{0}<p>\u{0}a\u{1}b\u{7f}</p>\u{FEFF}<img src=\"\u{0}javascript:alert(1)\">\u{D7FF}\u{E000}\u{10FFFF}";
    let result = sanitize_blocked(html);
    assert!(check_safe(&result.html).is_ok(), "{}", result.html);
    assert!(!result.html.contains('\0'));
}
