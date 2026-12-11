//! Realistic messages from fictional senders.

mod common;

use common::{assert_safe, sanitize_allowed, sanitize_blocked};
use stoke_privacy::{
    Body, MessageInput, Policy, PrivacyReport, ResourceKind, ResourceOutcome, TrackerKind,
    UnsubscribeMethod, html_to_text, preview, render_message,
};

const NEWSLETTER: &str = include_str!("fixtures/newsletter.html");
const RECEIPT: &str = include_str!("fixtures/receipt.html");
const REPLY: &str = include_str!("fixtures/reply.html");

#[test]
fn newsletter_blocked() {
    let result = sanitize_blocked(NEWSLETTER);
    let html = &result.html;
    assert_safe(html);
    assert_eq!(
        result.report,
        PrivacyReport {
            trackers_blocked: 2,
            images_blocked: 5,
            links_cleaned: 6,
        }
    );
    for leaked in [
        "img.bergblick.example",
        "list-manage",
        "fonts.cdn-fonts",
        "utm_",
        "mc_eid",
        "fbclid",
        "igshid",
        "<title",
        "mso",
        "o:OfficeDocumentSettings",
    ] {
        if leaked == "mso" {
            // `mso-hide` is a harmless Outlook property; conditional comments must be gone.
            assert!(!html.contains("[if mso]"), "{html}");
            continue;
        }
        assert!(!html.contains(leaked), "{leaked} in {html}");
    }
    assert_eq!(
        html.matches("data-stoke-placeholder=\"blocked\"").count(),
        4
    );
    assert!(html.contains("CHF 189.– statt 269.–"));
    assert!(html.contains("<p>Grüezi Lea</p>"));
    assert!(html.contains("@media only screen and (max-width: 600px)"));
    assert!(html.contains("href=\"https://bergblick.example/filialen?stadt=bern\""));
    assert!(html.contains("data-stoke-host=\"u4821.ct.sendgrid.net\""));
    assert!(html.contains("href=\"https://bergblick.example/abmelden?e=lea%40example.ch\""));

    let trackers: Vec<(&str, Option<TrackerKind>)> = result
        .remote_resources
        .iter()
        .filter(|r| r.tracker.is_some())
        .map(|r| (r.url.as_str(), r.tracker))
        .collect();
    assert_eq!(
        trackers,
        [
            (
                "https://bergblick.us21.list-manage.com/track/open.php?u=8f2e&id=77ab&e=4f1c2a",
                Some(TrackerKind::KnownHost)
            ),
            (
                "https://img.bergblick.example/o.gif?e=4f1c2a",
                Some(TrackerKind::PixelUrl)
            ),
        ]
    );
    let removed_styles = result
        .remote_resources
        .iter()
        .filter(|r| matches!(r.kind, ResourceKind::Stylesheet | ResourceKind::Font))
        .count();
    assert_eq!(removed_styles, 3);
}

#[test]
fn newsletter_trusted() {
    let (result, seen) = sanitize_allowed(NEWSLETTER);
    assert_safe(&result.html);
    assert_eq!(
        result.report,
        PrivacyReport {
            trackers_blocked: 2,
            images_blocked: 0,
            links_cleaned: 6,
        }
    );
    assert!(
        seen.iter()
            .all(|u| u.starts_with("https://img.bergblick.example/"))
    );
    assert!(
        !seen
            .iter()
            .any(|u| u.contains("list-manage") || u.contains("o.gif"))
    );
    assert!(!result.html.contains("img.bergblick.example"));
    assert!(!result.html.contains("data-stoke-placeholder"));
    assert!(
        result
            .html
            .contains(".hero{background:#2f3a2f url(\"stoke-remote://localhost/")
    );
    assert!(
        result
            .remote_resources
            .iter()
            .filter(|r| r.kind == ResourceKind::Image && r.tracker.is_none())
            .all(|r| r.outcome == ResourceOutcome::Proxied)
    );
}

#[test]
fn newsletter_text_and_preview() {
    assert_eq!(
        preview(Body::Html(NEWSLETTER), 80),
        "Bis zu 30 % auf Wanderschuhe – nur bis Sonntag Im Browser ansehen Herbst auf…"
    );
    let text = html_to_text(NEWSLETTER);
    assert!(text.contains("Herbst auf dem Grat"));
    assert!(
        text.contains("Gratwanderer GTX\nCHF 189.– statt 269.–"),
        "{text}"
    );
    assert!(!text.contains("border-radius"));
    assert!(
        !text.contains("Herbstaktion bei Bergblick"),
        "title is not body text"
    );
}

#[test]
fn newsletter_rendered_with_headers() {
    let rendered = render_message(
        &MessageInput {
            html: Some(NEWSLETTER),
            from_address: Some("news@bergblick.example"),
            list_unsubscribe: Some(
                "<mailto:abmelden@bergblick.example?subject=unsubscribe>, <https://bergblick.example/u/4f1c2a>",
            ),
            list_unsubscribe_post: Some("List-Unsubscribe=One-Click"),
            authentication_results: &[
                "mx.mail.example; dkim=pass header.d=bergblick.example header.s=k1; spf=pass smtp.mailfrom=bounce@mail.esp.example; dmarc=pass header.from=bergblick.example",
            ],
            ..MessageInput::default()
        },
        &Policy::default(),
    );
    assert!(!rendered.body.remote_images_allowed);
    assert_eq!(rendered.privacy.trackers_blocked, 2);
    assert!(
        rendered
            .body
            .text
            .as_deref()
            .unwrap_or_default()
            .contains("Grüezi Lea")
    );
    assert!(rendered.sender.verified);
    let unsubscribe = rendered.unsubscribe.expect("unsubscribe");
    assert_eq!(unsubscribe.info().method, UnsubscribeMethod::OneClick);
    assert_eq!(
        unsubscribe.info().target,
        "https://bergblick.example/u/4f1c2a"
    );
}

#[test]
fn receipt() {
    let result = sanitize_blocked(RECEIPT);
    let html = &result.html;
    assert_safe(html);
    assert_eq!(
        result.report,
        PrivacyReport {
            trackers_blocked: 1,
            images_blocked: 0,
            links_cleaned: 1,
        }
    );
    assert!(html.contains("<img src=\"stoke-att://localhost/logo.7f3a@roesterei-aare.example\""));
    assert!(html.contains("src=\"data:image/png;base64,"));
    assert!(html.contains("href=\"https://roesterei-aare.example/konto/bestellungen/RA-20461\""));
    assert!(
        html.contains("href=\"mailto:hallo@roesterei-aare.example?subject=Bestellung%20RA-20461\"")
    );
    assert!(html.contains("href=\"tel:+41000000000\""));
    assert!(html.contains(".receipt td.amount{text-align:right"));
    assert!(!html.contains("open.aspx"));

    let text = html_to_text(RECEIPT);
    assert!(
        text.contains("Espresso Aareblau, 500 g 2 CHF 39.00"),
        "{text}"
    );
    assert!(text.contains("Total inkl. MWST CHF 60.50"), "{text}");
}

#[test]
fn reply_keeps_quote_in_body_but_not_in_preview() {
    let result = sanitize_blocked(REPLY);
    assert_safe(&result.html);
    assert_eq!(result.report, PrivacyReport::default());
    assert!(result.html.contains("<blockquote>"));
    assert!(
        result
            .html
            .contains("data-stoke-host=\"www.meteo.example\"")
    );
    assert_eq!(
        preview(Body::Html(REPLY), 200),
        "Hoi Marco Passt mir gut, ich bringe die Karten mit. Treffpunkt um 8 Uhr beim Bahnhof? Liebe Grüsse Anna"
    );
}
