//! Stoke's privacy engine: everything between a sender's HTML and the user's webview.
//!
//! Pure functions only: no network, no file system, no other workspace crates.
//!
//! The main entry point is [`render_message`]. It sanitises the body, blocks or rewrites remote
//! content according to the [`Policy`], counts what it blocked, and also parses the unsubscribe
//! and authentication headers, so one call yields everything the app needs for a
//! `MessageBody`, a `PrivacyReport`, `unsubscribe` and `senderVerified`.
//!
//! ```
//! use stoke_privacy::{MessageInput, Policy, UnsubscribeMethod, render_message};
//!
//! let cid = |id: &str| Some(format!("stoke-att://localhost/{id}"));
//! let policy = Policy::block_remote(&cid);
//! let rendered = render_message(
//!     &MessageInput {
//!         html: Some(r#"<p>Hi</p><img src="https://cdn.example.com/a.png" width="600" height="200">"#),
//!         from_address: Some("news@example.com"),
//!         list_unsubscribe: Some("<https://example.com/u/1>"),
//!         list_unsubscribe_post: Some("List-Unsubscribe=One-Click"),
//!         authentication_results: &["mx.example.net; dkim=pass header.d=example.com"],
//!         ..MessageInput::default()
//!     },
//!     &policy,
//! );
//! assert_eq!(rendered.privacy.images_blocked, 1);
//! assert!(!rendered.body.html.as_deref().unwrap_or_default().contains("cdn.example.com"));
//! assert_eq!(rendered.preview, "Hi");
//! assert!(rendered.sender.verified);
//! let unsubscribe = rendered.unsubscribe.map(|u| u.info());
//! assert_eq!(unsubscribe.map(|i| i.method), Some(UnsubscribeMethod::OneClick));
//! ```

mod auth;
mod chars;
mod color;
mod css;
mod html;
mod image;
mod links;
mod media;
mod model;
mod text;
mod trackers;
mod unsubscribe;
mod visible;

pub use auth::{AuthOutcome, SenderVerification, verify_sender};
pub use chars::strip_invisible;
pub use html::MAX_HTML_BYTES;
pub use image::{IMAGE_MAX_DIMENSION, ImageError, ImageInfo, inspect_raster_image};
pub use links::{CleanedLink, clean_link};
pub use model::{
    DEFAULT_MAX_DATA_URL_BYTES, MessageBody, Policy, PrivacyReport, RemoteContent, RemoteResource,
    ResourceKind, ResourceOutcome, Rewriter, Sanitized, UnsubscribeInfo, UnsubscribeMethod,
};
pub use text::{Body, html_to_text, preview};
pub use trackers::{TRACKER_HOSTS, TrackerKind, is_blocked_host, tracker_provider};
pub use unsubscribe::{
    MailtoRequest, ONE_CLICK_BODY, ONE_CLICK_CONTENT_TYPE, OneClickRequest, Unsubscribe,
    UnsubscribeAction, parse_unsubscribe,
};
pub use visible::visible_text;

/// Length of [`RenderedMessage::preview`].
pub const PREVIEW_CHARS: usize = 200;

/// A one-line preview made only from text visible when the HTML is displayed in Stoke.
///
/// Unlike [`preview`], this omits hidden preheaders and other text the reader cannot see.
pub fn visible_preview(html: &str, max_chars: usize) -> String {
    text::preview_line(&visible_text(html), max_chars)
}

/// Sanitises mail HTML for a sandboxed iframe.
///
/// Removes scripts, forms, frames, objects, event handlers, dangerous URL schemes, meta refresh,
/// `<base>`, external stylesheets, `@import`, SVG and MathML. Keeps tables, inline styles and
/// cleaned `<style>` blocks. Remote images become placeholders (`<span data-stoke-placeholder>`
/// with the image's size) unless the policy allows them, in which case each URL goes through
/// the policy's rewriter. Trackers are removed in either case. Links are cleaned, get
/// `rel="noopener noreferrer"`, `target="_blank"` and `data-stoke-host` with the real host.
pub fn sanitize(html: &str, policy: &Policy<'_>) -> Sanitized {
    html::sanitize(html, policy)
}

/// Everything known about a message that matters for rendering and privacy.
#[derive(Debug, Clone, Copy, Default)]
pub struct MessageInput<'a> {
    pub html: Option<&'a str>,
    pub text: Option<&'a str>,
    /// Bare address from the `From` field (`name@example.com`).
    pub from_address: Option<&'a str>,
    /// `List-Unsubscribe` value; several fields joined with `,`.
    pub list_unsubscribe: Option<&'a str>,
    pub list_unsubscribe_post: Option<&'a str>,
    /// `Authentication-Results` values in message order, topmost first.
    pub authentication_results: &'a [&'a str],
    /// See [`verify_sender`]. Empty means: trust only the topmost field.
    pub trusted_authserv_ids: &'a [&'a str],
}

/// Result of [`render_message`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedMessage {
    /// Ready for IPC. `html` is sanitised; `text` is the text part, or text extracted from the
    /// HTML when the message has none.
    pub body: MessageBody,
    /// Ready for IPC.
    pub privacy: PrivacyReport,
    pub remote_resources: Vec<RemoteResource>,
    /// One line, at most [`PREVIEW_CHARS`] characters. For the message list; keeps hidden
    /// preheaders, so never pass it to a model.
    pub preview: String,
    /// Plain text for search indexing. Keeps hidden text, so never pass it to a model.
    pub plain_text: String,
    /// Only the text a reader sees: from the HTML when there is HTML (what Stoke displays),
    /// otherwise the text part, with invisible characters removed. The one field to give a
    /// model. See [`visible_text`].
    pub visible_text: String,
    /// One-click is offered only when DKIM passed (RFC 8058 requires a valid signature).
    pub unsubscribe: Option<Unsubscribe>,
    pub sender: SenderVerification,
}

/// Produces everything the app needs to show a message: sanitised body, privacy report,
/// preview, searchable text, unsubscribe method and sender verification.
pub fn render_message(input: &MessageInput<'_>, policy: &Policy<'_>) -> RenderedMessage {
    let html = input.html.filter(|h| !h.trim().is_empty());
    let (sanitized_html, privacy, remote_resources) = match html {
        Some(html) => {
            let sanitized = sanitize(html, policy);
            (
                Some(sanitized.html),
                sanitized.report,
                sanitized.remote_resources,
            )
        }
        None => (None, PrivacyReport::default(), Vec::new()),
    };
    // The remote-image policy only changes URLs and placeholders, neither of which carries
    // visible text, so the body as sanitised for display is the right input.
    let visible = match &sanitized_html {
        Some(sanitized) => visible::extract(sanitized, visible::MATCH_BUDGET),
        None => strip_invisible(input.text.unwrap_or_default()),
    };

    let extracted = html.map(text::extract);
    let text_part = input.text.filter(|t| !t.trim().is_empty());
    let plain_text = match (text_part, &extracted) {
        (Some(text), _) => text.to_owned(),
        (None, Some(extracted)) => extracted.full.clone(),
        (None, None) => String::new(),
    };
    // HTML first: newsletters put a preheader there that is written to be the preview.
    let preview = match (&extracted, text_part) {
        (Some(extracted), _) => text::preview_line(&extracted.unquoted, PREVIEW_CHARS),
        (None, Some(text)) => preview(Body::Text(text), PREVIEW_CHARS),
        (None, None) => String::new(),
    };

    let sender = verify_sender(
        input.authentication_results,
        input.from_address.unwrap_or_default(),
        input.trusted_authserv_ids,
    );
    let dkim_valid = matches!(
        sender.dkim,
        AuthOutcome::AlignedPass | AuthOutcome::UnalignedPass
    );
    let unsubscribe = input
        .list_unsubscribe
        .and_then(|header| parse_unsubscribe(header, input.list_unsubscribe_post))
        .and_then(|u| {
            if dkim_valid {
                Some(u)
            } else {
                u.without_one_click()
            }
        });

    RenderedMessage {
        body: MessageBody {
            html: sanitized_html,
            text: (!plain_text.is_empty()).then(|| plain_text.clone()),
            remote_images_allowed: policy.remote_allowed(),
        },
        privacy,
        remote_resources,
        preview,
        plain_text,
        visible_text: visible,
        unsubscribe,
        sender,
    }
}
