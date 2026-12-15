mod common;

use std::cell::Cell;

use base64::{Engine, engine::general_purpose::STANDARD};
use common::{assert_safe, sanitize_allowed, sanitize_blocked};
use stoke_privacy::{
    IMAGE_MAX_DIMENSION, Policy, PrivacyReport, ResourceKind, ResourceOutcome, TrackerKind,
    sanitize,
};

#[test]
fn scripts_and_event_handlers_are_removed() {
    let out = sanitize_blocked(
        "<p onclick=\"steal()\" onmouseover=x>Hi<script>alert(1)</script><b onload=1>there</b></p>",
    )
    .html;
    assert_eq!(out, "<p>Hi<b>there</b></p>");
}

#[test]
fn forms_and_inputs_are_removed_but_their_text_stays() {
    let out = sanitize_blocked(
        "<form action=\"https://collect.example/\"><label>Rate us</label><input name=r value=5><select><option>1</option></select><textarea>x</textarea><button type=submit>Send</button></form>",
    )
    .html;
    assert_eq!(out, "Rate usSend");
}

#[test]
fn obfuscated_javascript_links_lose_their_href() {
    for href in [
        "javascript:alert(1)",
        "JAVASCRIPT:alert(1)",
        "java&#x09;script:alert(1)",
        "&#106;avascript:alert(1)",
        "  javascript:alert(1)",
        "javascript&colon;alert(1)",
    ] {
        let out = sanitize_blocked(&format!("<a href=\"{href}\">x</a>")).html;
        assert_eq!(out, "<a rel=\"noopener noreferrer\">x</a>", "{href}");
    }
}

#[test]
fn comments_and_conditional_comments_are_removed() {
    let out = sanitize_blocked(
        "<!--[if mso]><table><tr><td><![endif]--><p>a</p><!-- secret --><!--[if !mso]><!--><p>b</p><!--<![endif]-->",
    )
    .html;
    assert_eq!(out, "<p>a</p><p>b</p>");
}

#[test]
fn style_blocks_are_cleaned_and_hoisted() {
    let result = sanitize_blocked(
        "<html><head><style>@import url(https://cdn.example.com/a.css); .x { color: red; background: url(https://cdn.example.com/bg.png) } p { width: expression(alert(1)); margin: 0 }</style></head><body><p class=x>Hi</p><style>.y{color:blue}</style></body></html>",
    );
    assert_eq!(
        result.html,
        "<style data-stoke-sanitized>.x{color:red;background:none}p{margin:0}.y{color:blue}</style><p class=\"x\">Hi</p>"
    );
    assert_eq!(result.report.images_blocked, 1);
    assert!(
        result
            .remote_resources
            .iter()
            .any(|r| r.kind == ResourceKind::Stylesheet
                && r.url == "https://cdn.example.com/a.css"
                && r.outcome == ResourceOutcome::Removed)
    );
}

#[test]
fn inline_style_urls_are_blocked_or_proxied() {
    let html =
        "<td style=\"color:#333;background-image:url('https://cdn.example.com/bg.png')\">x</td>";
    let blocked = sanitize_blocked(&format!("<table><tr>{html}</tr></table>"));
    assert!(
        blocked
            .html
            .contains("style=\"color:#333;background-image:none\""),
        "{}",
        blocked.html
    );
    assert_eq!(blocked.report.images_blocked, 1);

    let (allowed, seen) = sanitize_allowed(&format!("<table><tr>{html}</tr></table>"));
    assert_eq!(seen, ["https://cdn.example.com/bg.png"]);
    assert!(
        allowed
            .html
            .contains("background-image:url(&quot;stoke-remote://localhost/1&quot;)"),
        "{}",
        allowed.html
    );
    assert_eq!(allowed.report, PrivacyReport::default());
}

#[test]
fn background_attributes_are_handled() {
    let html = "<table background=\"https://cdn.example.com/t.png\"><tr><td background=\"https://cdn.example.com/t.png\">x</td></tr></table>";
    let blocked = sanitize_blocked(html);
    assert!(!blocked.html.contains("background"), "{}", blocked.html);
    assert_eq!(blocked.report.images_blocked, 1, "same URL counts once");

    let (allowed, _) = sanitize_allowed(html);
    assert_eq!(
        allowed
            .html
            .matches("background=\"stoke-remote://localhost/")
            .count(),
        2,
        "{}",
        allowed.html
    );
}

#[test]
fn srcset_is_blocked_or_rewritten_per_candidate() {
    let html = "<img src=\"https://cdn.example.com/a.png\" srcset=\"https://cdn.example.com/a.png 1x, https://cdn.example.com/a@2x.png 2x, https://ct.sendgrid.net/wf/open?x 3x\" width=\"100\" height=\"50\" alt=\"A\">";
    let blocked = sanitize_blocked(html);
    assert!(
        !blocked.html.contains("cdn.example.com"),
        "{}",
        blocked.html
    );
    assert!(blocked.html.contains("data-stoke-placeholder=\"blocked\""));
    assert_eq!(blocked.report.images_blocked, 1);
    assert_eq!(blocked.report.trackers_blocked, 1);

    let (allowed, seen) = sanitize_allowed(html);
    assert_eq!(
        seen,
        [
            "https://cdn.example.com/a.png",
            "https://cdn.example.com/a.png",
            "https://cdn.example.com/a@2x.png"
        ]
    );
    assert_eq!(
        allowed.html,
        "<img src=\"stoke-remote://localhost/1\" srcset=\"stoke-remote://localhost/2 1x, stoke-remote://localhost/3 2x\" width=\"100\" height=\"50\" alt=\"A\">"
    );
    assert_eq!(allowed.report.trackers_blocked, 1);
}

#[test]
fn srcset_only_image_and_bad_candidates() {
    let (allowed, _) = sanitize_allowed(
        "<img srcset=\"javascript:alert(1) 1x, https://cdn.example.com/b.png 2x\">",
    );
    assert_eq!(
        allowed.html,
        "<img srcset=\"stoke-remote://localhost/1 2x\">"
    );
}

#[test]
fn tracking_pixels_are_removed_in_both_modes() {
    let pixels = [
        (
            "<img src=\"https://cdn.example.com/a.gif\" width=\"1\" height=\"1\">",
            TrackerKind::PixelSize,
        ),
        (
            "<img src=\"https://cdn.example.com/b.gif\" width=\"0\" height=\"0\">",
            TrackerKind::PixelSize,
        ),
        (
            "<img src=\"https://cdn.example.com/c.gif\" style=\"width:1px;height:1px;border:0\">",
            TrackerKind::PixelSize,
        ),
        (
            "<img src=\"https://cdn.example.com/d.gif\" width=\"1\">",
            TrackerKind::PixelSize,
        ),
        (
            "<img src=\"https://cdn.example.com/e.gif\" style=\"display:none\">",
            TrackerKind::Hidden,
        ),
        (
            "<img src=\"https://cdn.example.com/f.gif\" style=\"visibility:hidden\" width=\"40\" height=\"40\">",
            TrackerKind::Hidden,
        ),
        (
            "<img src=\"https://cdn.example.com/g.gif\" style=\"opacity:0\">",
            TrackerKind::Hidden,
        ),
        (
            "<img src=\"https://cdn.example.com/h.gif\" hidden>",
            TrackerKind::Hidden,
        ),
        (
            "<img src=\"https://us3.list-manage.com/track/open.php?u=1\" width=\"600\" height=\"1\">",
            TrackerKind::KnownHost,
        ),
        (
            "<img src=\"https://r.us-east-1.awstrack.me/I0/abc\">",
            TrackerKind::KnownHost,
        ),
        (
            "<img src=\"https://news.example.com/wf/open?upn=abc\">",
            TrackerKind::PixelUrl,
        ),
        (
            "<img src=\"https://click.example.com/open.aspx?x\">",
            TrackerKind::PixelUrl,
        ),
    ];
    for (html, kind) in pixels {
        let blocked = sanitize_blocked(html);
        assert_eq!(blocked.html, "", "{html}");
        assert_eq!(blocked.report.trackers_blocked, 1, "{html}");
        assert_eq!(blocked.report.images_blocked, 0, "{html}");
        assert_eq!(blocked.remote_resources[0].tracker, Some(kind), "{html}");
        assert_eq!(
            blocked.remote_resources[0].outcome,
            ResourceOutcome::Removed
        );

        let (allowed, seen) = sanitize_allowed(html);
        assert_eq!(allowed.html, "", "trusted sender, {html}");
        assert!(seen.is_empty(), "rewriter must not see trackers: {html}");
        assert_eq!(allowed.report.trackers_blocked, 1);
    }
}

#[test]
fn hidden_images_that_css_can_reveal_are_not_trackers() {
    let html = "<style>@media (max-width:600px){.m{display:block !important}}</style><img class=\"m\" src=\"https://cdn.example.com/mobile.jpg\" style=\"display:none\">";
    let (allowed, seen) = sanitize_allowed(html);
    assert_eq!(seen, ["https://cdn.example.com/mobile.jpg"]);
    assert_eq!(allowed.report.trackers_blocked, 0);
    let blocked = sanitize_blocked(html);
    assert_eq!(blocked.report.images_blocked, 1);
}

#[test]
fn spacer_images_are_not_pixels() {
    let (allowed, seen) = sanitize_allowed(
        "<img src=\"https://cdn.example.com/spacer.gif\" width=\"1\" height=\"20\">",
    );
    assert_eq!(seen.len(), 1);
    assert_eq!(allowed.report.trackers_blocked, 0);
}

#[test]
fn trackers_in_css_are_counted_and_never_proxied() {
    let (allowed, seen) = sanitize_allowed(
        "<div style=\"background:url(https://u1.ct.sendgrid.net/wf/open?upn=1)\">x</div><style>p{background:url(https://u1.ct.sendgrid.net/wf/open?upn=1)}</style>",
    );
    assert!(seen.is_empty());
    assert_eq!(
        allowed.report.trackers_blocked, 1,
        "same tracker counted once"
    );
    assert!(!allowed.html.contains("sendgrid"));
}

#[test]
fn trusted_and_untrusted_rendering_differ_only_in_remote_images() {
    let html = "<p>Hi</p><img src=\"https://cdn.example.com/a.png\" width=\"300\" height=\"100\" alt=\"Banner\"><img src=\"https://us1.list-manage.com/track/open.php\" width=1 height=1>";
    let blocked = sanitize_blocked(html);
    assert_eq!(
        blocked.html,
        "<p>Hi</p><span data-stoke-placeholder=\"blocked\" style=\"display:inline-block;width:300px;aspect-ratio:300/100;max-width:100%;box-sizing:border-box;overflow:hidden\" title=\"Banner\">Banner</span>"
    );
    assert_eq!(
        blocked.report,
        PrivacyReport {
            trackers_blocked: 1,
            images_blocked: 1,
            links_cleaned: 0
        }
    );

    let (allowed, _) = sanitize_allowed(html);
    assert_eq!(
        allowed.html,
        "<p>Hi</p><img src=\"stoke-remote://localhost/1\" width=\"300\" height=\"100\" alt=\"Banner\">"
    );
    assert_eq!(
        allowed.report,
        PrivacyReport {
            trackers_blocked: 1,
            images_blocked: 0,
            links_cleaned: 0
        }
    );
}

#[test]
fn refused_rewrites_become_placeholders() {
    let calls = Cell::new(0);
    let remote = |_: &str| {
        calls.set(calls.get() + 1);
        None
    };
    let cid = |_: &str| None;
    let result = sanitize(
        "<img src=\"https://cdn.example.com/a.png\" alt=\"A\">",
        &Policy::allow_remote(&remote, &cid),
    );
    assert_eq!(calls.get(), 1);
    assert!(result.html.contains("data-stoke-placeholder=\"blocked\""));
    assert_eq!(result.report.images_blocked, 1);
    assert_eq!(result.remote_resources[0].outcome, ResourceOutcome::Blocked);
}

#[test]
fn cid_references_are_rewritten() {
    let out = sanitize_blocked(
        "<img src=\"cid:part1.06090408%4001020904@example.com\" alt=\"Logo\"><div style=\"background:url(cid:bg@x)\">x</div>",
    )
    .html;
    assert_eq!(
        out,
        "<img src=\"stoke-att://localhost/part1.06090408@01020904@example.com\" alt=\"Logo\"><div style=\"background:url(&quot;stoke-att://localhost/bg@x&quot;)\">x</div>"
    );

    let none = |_: &str| None;
    let result = sanitize(
        "<img src=\"cid:missing\" alt=\"Logo\">",
        &Policy::block_remote(&none),
    );
    assert_eq!(
        result.html,
        "<span data-stoke-placeholder=\"missing\" style=\"display:inline-block;max-width:100%;box-sizing:border-box;overflow:hidden\" title=\"Logo\">Logo</span>"
    );
    assert_eq!(result.report, PrivacyReport::default());
}

#[test]
fn data_images_are_limited_to_safe_types_and_size() {
    let png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";
    let out = sanitize_blocked(&format!("<img src=\"{png}\" alt=\"dot\">")).html;
    assert_eq!(out, format!("<img src=\"{png}\" alt=\"dot\">"));

    let svg =
        sanitize_blocked("<img src=\"data:image/svg+xml;base64,PHN2Zz48L3N2Zz4=\" alt=\"x\">").html;
    assert!(svg.contains("data-stoke-placeholder=\"missing\""), "{svg}");

    let cid = |_: &str| None;
    let mut policy = Policy::block_remote(&cid);
    policy.max_data_url_bytes = 40;
    let small = sanitize(&format!("<img src=\"{png}\">"), &policy).html;
    assert!(!small.contains("data:"), "{small}");

    let mut bytes = STANDARD.decode(png.split_once(',').unwrap().1).unwrap();
    bytes[16..20].copy_from_slice(&(IMAGE_MAX_DIMENSION as u32 + 1).to_be_bytes());
    let wide = STANDARD.encode(bytes);
    let out = sanitize_blocked(&format!("<img src=\"data:image/png;base64,{wide}\">")).html;
    assert!(out.contains("data-stoke-placeholder=\"missing\""), "{out}");
}

#[test]
fn base_href_resolves_relative_urls() {
    let html = "<base href=\"https://shop.example.com/mail/\"><a href=\"../sale?utm_source=x\">Sale</a><img src=\"img/a.png\">";
    let (allowed, seen) = sanitize_allowed(html);
    assert_eq!(seen, ["https://shop.example.com/mail/img/a.png"]);
    assert!(
        allowed
            .html
            .contains("href=\"https://shop.example.com/sale\""),
        "{}",
        allowed.html
    );
    assert!(!allowed.html.contains("<base"));
}

#[test]
fn relative_urls_without_base_are_dropped_and_protocol_relative_are_remote() {
    let (allowed, seen) = sanitize_allowed(
        "<a href=\"/account\">Account</a><img src=\"images/a.png\" alt=\"a\"><img src=\"//cdn.example.com/b.png\">",
    );
    assert_eq!(seen, ["https://cdn.example.com/b.png"]);
    assert!(
        allowed
            .html
            .starts_with("<a rel=\"noopener noreferrer\">Account</a>"),
        "{}",
        allowed.html
    );
}

#[test]
fn links_are_cleaned_and_marked() {
    let result = sanitize_blocked(
        "<a href=\"https://www.google.com/url?q=https%3A%2F%2Fshop.example.com%2Fp%3Futm_source%3Dnl%26id%3D3\">Product</a> \
         <a href=\"https://shop.example.com/?fbclid=1\" target=\"_self\">paypal.com</a> \
         <a href=\"mailto:help@shop.example.com\">Mail</a> <a href=\"#top\">Top</a>",
    );
    assert_eq!(
        result.html,
        "<a href=\"https://shop.example.com/p?id=3\" data-stoke-cleaned=\"true\" data-stoke-host=\"shop.example.com\" target=\"_blank\" rel=\"noopener noreferrer\">Product</a> \
         <a href=\"https://shop.example.com/\" target=\"_blank\" data-stoke-cleaned=\"true\" data-stoke-host=\"shop.example.com\" data-stoke-mismatch=\"true\" rel=\"noopener noreferrer\">paypal.com</a> \
         <a href=\"mailto:help@shop.example.com\" rel=\"noopener noreferrer\">Mail</a> <a href=\"#top\" rel=\"noopener noreferrer\">Top</a>"
    );
    assert_eq!(result.report.links_cleaned, 2);
}

#[test]
fn placeholders_keep_the_image_size() {
    let out = sanitize_blocked(
        "<img src=\"https://cdn.example.com/a.png\" width=\"100%\" alt=\"\">\
         <img src=\"https://cdn.example.com/b.png\" height=\"80\">\
         <img src=\"https://cdn.example.com/c.png\" width=\"600\" height=\"200\" style=\"width:100%;height:auto\" class=\"hero\">",
    )
    .html;
    assert_eq!(
        out,
        "<span data-stoke-placeholder=\"blocked\" style=\"display:inline-block;width:100%;max-width:100%;box-sizing:border-box;overflow:hidden\"></span>\
         <span data-stoke-placeholder=\"blocked\" style=\"display:inline-block;height:80px;max-width:100%;box-sizing:border-box;overflow:hidden\"></span>\
         <span data-stoke-placeholder=\"blocked\" style=\"width:100%;height:auto;display:inline-block;aspect-ratio:600/200;max-width:100%;box-sizing:border-box;overflow:hidden\" class=\"hero\"></span>"
    );
}

#[test]
fn body_attributes_become_a_wrapper() {
    let out = sanitize_blocked(
        "<body bgcolor=\"#f4f4f4\" text=\"#333\" style=\"margin:0\" onload=\"x()\" background=\"https://cdn.example.com/bg.png\"><p>x</p></body>",
    );
    assert_eq!(
        out.html,
        "<div style=\"margin:0;background-color:#f4f4f4;color:#333\"><p>x</p></div>"
    );
    assert_eq!(out.report.images_blocked, 1);
    let bad = sanitize_blocked("<body bgcolor=\"red;background:url(x)\"><p>x</p></body>").html;
    assert_eq!(bad, "<p>x</p>");
}

#[test]
fn embedded_content_is_reported() {
    let result = sanitize_blocked(
        "<meta http-equiv=refresh content=\"0;url=https://t.example/r\"><iframe src=\"https://t.example/f\"></iframe><link rel=stylesheet href=\"https://t.example/s.css\"><video poster=\"https://t.example/p.png\"></video>",
    );
    assert_eq!(result.html, "");
    let urls: Vec<(&str, ResourceKind)> = result
        .remote_resources
        .iter()
        .map(|r| (r.url.as_str(), r.kind))
        .collect();
    assert_eq!(
        urls,
        [
            ("https://t.example/r", ResourceKind::Embedded),
            ("https://t.example/f", ResourceKind::Embedded),
            ("https://t.example/s.css", ResourceKind::Stylesheet),
            ("https://t.example/p.png", ResourceKind::Embedded),
        ]
    );
    assert!(
        result
            .remote_resources
            .iter()
            .all(|r| r.outcome == ResourceOutcome::Removed)
    );
}

#[test]
fn tables_and_formatting_survive() {
    let html = "<table width=\"600\" cellpadding=\"0\" cellspacing=\"0\" border=\"0\" align=\"center\" bgcolor=\"#ffffff\"><tbody><tr><td valign=\"top\" colspan=\"2\" style=\"padding:0 24px\"><font face=\"Arial\" color=\"#333333\" size=\"2\"><b>Bold</b> <i>it</i> <u>u</u></font></td></tr></tbody></table>";
    let out = sanitize_blocked(html).html;
    assert_eq!(out, html);
    assert_safe(&out);
}

#[test]
fn svg_and_math_are_removed_entirely() {
    let out = sanitize_blocked(
        "<p>a</p><svg width=10><circle r=5 /><text>t</text></svg><math><mi>x</mi></math><p>b</p>",
    )
    .html;
    assert_eq!(out, "<p>a</p><p>b</p>");
}

#[test]
fn style_text_cannot_break_out_of_the_style_element() {
    let out = sanitize_blocked(
        "<style>p::after{content:'</style><img src=x onerror=alert(1)>'}</style><p>x</p>",
    )
    .html;
    assert_safe(&out);
    assert_eq!(out.matches("<style data-stoke-sanitized>").count(), 1);
    assert!(!out.contains("<img"), "{out}");
}

#[test]
fn empty_and_whitespace_input() {
    assert_eq!(sanitize_blocked("").html, "");
    assert_eq!(sanitize_blocked("   \n ").html, "");
    assert_eq!(
        sanitize_blocked("plain text & more").html,
        "plain text &amp; more"
    );
}
