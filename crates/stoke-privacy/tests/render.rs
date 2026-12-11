use stoke_privacy::{
    MessageBody, MessageInput, Policy, PrivacyReport, UnsubscribeMethod, render_message,
};

#[test]
fn plain_text_message() {
    let rendered = render_message(
        &MessageInput {
            text: Some("Hoi Lea\n\nBis morgen.\n\n> Kommst du?\n"),
            ..MessageInput::default()
        },
        &Policy::default(),
    );
    assert_eq!(
        rendered.body,
        MessageBody {
            html: None,
            text: Some("Hoi Lea\n\nBis morgen.\n\n> Kommst du?\n".into()),
            remote_images_allowed: false,
        }
    );
    assert_eq!(rendered.preview, "Hoi Lea Bis morgen.");
    assert_eq!(rendered.privacy, PrivacyReport::default());
    assert!(rendered.remote_resources.is_empty());
}

#[test]
fn html_with_text_part_uses_text_for_search_and_html_for_preview() {
    let rendered = render_message(
        &MessageInput {
            html: Some("<div style=\"display:none\">Preheader here</div><p>Body</p>"),
            text: Some("Body (text part)"),
            ..MessageInput::default()
        },
        &Policy::default(),
    );
    assert_eq!(rendered.plain_text, "Body (text part)");
    assert_eq!(rendered.body.text.as_deref(), Some("Body (text part)"));
    assert_eq!(rendered.preview, "Preheader here Body");
}

#[test]
fn html_only_message_gets_extracted_text() {
    let rendered = render_message(
        &MessageInput {
            html: Some("<h1>Title</h1><p>Para</p>"),
            ..MessageInput::default()
        },
        &Policy::default(),
    );
    assert_eq!(rendered.body.text.as_deref(), Some("Title\n\nPara"));
    assert_eq!(rendered.plain_text, "Title\n\nPara");
}

#[test]
fn allowed_policy_is_reflected_in_the_body() {
    let remote = |u: &str| Some(format!("stoke-remote://localhost/{}", u.len()));
    let cid = |_: &str| None;
    let rendered = render_message(
        &MessageInput {
            html: Some("<img src=\"https://cdn.example.com/a.png\">"),
            ..MessageInput::default()
        },
        &Policy::allow_remote(&remote, &cid),
    );
    assert!(rendered.body.remote_images_allowed);
    assert_eq!(
        rendered.body.html.as_deref(),
        Some("<img src=\"stoke-remote://localhost/29\">")
    );
}

#[test]
fn one_click_needs_a_dkim_pass() {
    let input = MessageInput {
        html: Some("<p>x</p>"),
        from_address: Some("news@shop.example"),
        list_unsubscribe: Some("<https://shop.example/u/1>, <mailto:u@shop.example>"),
        list_unsubscribe_post: Some("List-Unsubscribe=One-Click"),
        ..MessageInput::default()
    };
    let unsigned = render_message(&input, &Policy::default());
    assert_eq!(
        unsigned.unsubscribe.as_ref().map(|u| u.info().method),
        Some(UnsubscribeMethod::Mailto)
    );
    assert!(!unsigned.sender.verified);

    let signed = render_message(
        &MessageInput {
            authentication_results: &["mx.example.net; dkim=pass header.d=esp.example"],
            ..input
        },
        &Policy::default(),
    );
    assert_eq!(
        signed.unsubscribe.as_ref().map(|u| u.info().method),
        Some(UnsubscribeMethod::OneClick)
    );
    assert!(
        !signed.sender.verified,
        "DKIM for another domain is valid but not aligned"
    );
}

#[test]
fn empty_message() {
    let rendered = render_message(&MessageInput::default(), &Policy::default());
    assert_eq!(rendered.body, MessageBody::default());
    assert_eq!(rendered.preview, "");
    assert!(rendered.unsubscribe.is_none());
    let blank = render_message(
        &MessageInput {
            html: Some("  "),
            text: Some(""),
            ..MessageInput::default()
        },
        &Policy::default(),
    );
    assert_eq!(blank.body.html, None);
}

#[test]
fn ipc_types_serialize_like_types_ts() {
    let body = MessageBody {
        html: Some("<p>x</p>".into()),
        text: None,
        remote_images_allowed: true,
    };
    assert_eq!(
        serde_json::to_string(&body).unwrap(),
        r#"{"html":"<p>x</p>","text":null,"remoteImagesAllowed":true}"#
    );
    let report = PrivacyReport {
        trackers_blocked: 1,
        images_blocked: 2,
        links_cleaned: 3,
    };
    assert_eq!(
        serde_json::to_string(&report).unwrap(),
        r#"{"trackersBlocked":1,"imagesBlocked":2,"linksCleaned":3}"#
    );
}
