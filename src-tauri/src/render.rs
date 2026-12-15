//! From stored records to what the UI shows: sanitised mail bodies with proxied images and
//! inline attachments, and sanitised draft bodies.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

use stoke_core::{
    Draft, MessageBody, MessageDetail, MessageRecord, PrivacyReport, PrivacySettings,
    UnsubscribeInfo, UnsubscribeMethod, UnsubscribeSource,
};
use stoke_privacy::{MessageInput, Policy, Unsubscribe, render_message, sanitize};
use url::Url;

use crate::net::check_url;

pub const REMOTE_SCHEME: &str = "stoke-remote";
pub const ATT_SCHEME: &str = "stoke-att";
pub const LOGO_SCHEME: &str = "stoke-logo";

const MAX_TOKENS: usize = 20_000;

/// Opaque tokens for remote image URLs. Only URLs of messages that were rendered with remote
/// images allowed get a token, so `stoke-remote` cannot be used to fetch anything else.
#[derive(Default)]
pub struct RemoteImages(Mutex<TokenMap>);

#[derive(Default)]
struct TokenMap {
    by_token: HashMap<String, String>,
    by_url: HashMap<String, String>,
    order: VecDeque<String>,
}

impl RemoteImages {
    /// The token for a URL, creating one if needed. `None` for URLs the proxy would refuse.
    pub fn register(&self, url: &str) -> Option<String> {
        let parsed = Url::parse(url).ok()?;
        check_url(&parsed).ok()?;
        let url = parsed.to_string();
        let mut map = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(token) = map.by_url.get(&url) {
            return Some(token.clone());
        }
        let token = random_token()?;
        if map.order.len() >= MAX_TOKENS
            && let Some(old) = map.order.pop_front()
            && let Some(old_url) = map.by_token.remove(&old)
        {
            map.by_url.remove(&old_url);
        }
        map.by_token.insert(token.clone(), url.clone());
        map.by_url.insert(url, token.clone());
        map.order.push_back(token.clone());
        Some(token)
    }

    pub fn resolve(&self, token: &str) -> Option<String> {
        let map = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        map.by_token.get(token).cloned()
    }
}

pub fn random_token() -> Option<String> {
    let mut buf = [0u8; 16];
    getrandom::fill(&mut buf).ok()?;
    Some(buf.iter().map(|b| format!("{b:02x}")).collect())
}

/// Remote images are shown when the user allowed them for this message or sender, or turned
/// off blocking altogether.
pub fn remote_allowed(record: &MessageRecord, privacy: &PrivacySettings) -> bool {
    record.remote_images_allowed() || !privacy.block_remote_images
}

/// The receiving server's `Authentication-Results`, which decide whether one-click
/// unsubscribe may be offered (RFC 8058 needs a valid DKIM signature).
fn auth_results(record: &MessageRecord) -> Vec<&str> {
    record
        .authentication_results
        .as_deref()
        .into_iter()
        .collect()
}

fn input<'a>(record: &'a MessageRecord, auth: &'a [&'a str]) -> MessageInput<'a> {
    MessageInput {
        html: record.html.as_deref(),
        text: record.text.as_deref(),
        from_address: Some(&record.from.email),
        list_unsubscribe: record.list_unsubscribe.as_deref(),
        list_unsubscribe_post: record.list_unsubscribe_post.as_deref(),
        authentication_results: auth,
        trusted_authserv_ids: &[],
    }
}

/// Builds the IPC message: sanitised body, privacy report, unsubscribe method. Can be slow on
/// pathological HTML; call it off the main thread.
pub fn message_detail(
    record: MessageRecord,
    privacy: &PrivacySettings,
    images: &RemoteImages,
) -> MessageDetail {
    let cids: HashMap<String, i64> = record
        .attachments
        .iter()
        .filter_map(|a| {
            let cid = a.content_id.as_deref()?.trim_matches(['<', '>']);
            Some((cid.to_ascii_lowercase(), a.attachment.id))
        })
        .collect();
    let cid = |c: &str| {
        cids.get(&c.trim_matches(['<', '>']).to_ascii_lowercase())
            .map(|id| format!("{ATT_SCHEME}://localhost/{id}"))
    };
    let remote = |url: &str| {
        images
            .register(url)
            .map(|token| format!("{REMOTE_SCHEME}://localhost/{token}"))
    };
    let policy = if remote_allowed(&record, privacy) {
        Policy::allow_remote(&remote, &cid)
    } else {
        Policy::block_remote(&cid)
    };
    let auth = auth_results(&record);
    let rendered = render_message(&input(&record, &auth), &policy);
    let body = MessageBody {
        html: rendered.body.html,
        text: rendered.body.text,
        remote_images_allowed: rendered.body.remote_images_allowed,
        pending: false,
    };
    let report = PrivacyReport {
        trackers_blocked: rendered.privacy.trackers_blocked,
        images_blocked: rendered.privacy.images_blocked,
        links_cleaned: rendered.privacy.links_cleaned,
    };
    let unsubscribe = rendered.unsubscribe.map(|u| ipc_unsubscribe(&u));
    record.into_detail(body, report, unsubscribe)
}

pub(crate) fn ipc_unsubscribe(u: &Unsubscribe) -> UnsubscribeInfo {
    let info = u.info();
    UnsubscribeInfo {
        method: match info.method {
            stoke_privacy::UnsubscribeMethod::OneClick => UnsubscribeMethod::OneClick,
            stoke_privacy::UnsubscribeMethod::Mailto => UnsubscribeMethod::Mailto,
            stoke_privacy::UnsubscribeMethod::Link => UnsubscribeMethod::Link,
        },
        target: info.target,
    }
}

/// The unsubscribe methods of a message, best first, with the same DKIM rule as the reader.
pub fn unsubscribe_of(record: &MessageRecord) -> Option<Unsubscribe> {
    unsubscribe_from_headers(
        &record.from.email,
        record.list_unsubscribe.as_deref()?,
        record.list_unsubscribe_post.as_deref(),
        record.authentication_results.as_deref(),
    )
}

/// The same for a message Sichten found by its headers alone.
pub fn unsubscribe_from_source(source: &UnsubscribeSource) -> Option<Unsubscribe> {
    unsubscribe_from_headers(
        &source.from_email,
        &source.list_unsubscribe,
        source.list_unsubscribe_post.as_deref(),
        source.authentication_results.as_deref(),
    )
}

fn unsubscribe_from_headers(
    from: &str,
    list_unsubscribe: &str,
    list_unsubscribe_post: Option<&str>,
    authentication_results: Option<&str>,
) -> Option<Unsubscribe> {
    let auth: Vec<&str> = authentication_results.into_iter().collect();
    let headers_only = MessageInput {
        html: None,
        text: None,
        from_address: Some(from),
        list_unsubscribe: Some(list_unsubscribe),
        list_unsubscribe_post,
        authentication_results: &auth,
        trusted_authserv_ids: &[],
    };
    render_message(&headers_only, &Policy::default()).unsubscribe
}

/// Drafts are untrusted (MCP and other mail apps write them): sanitise before the editor sees
/// the body. Remote images stay blocked and `cid:` references are dropped.
pub fn sanitize_draft(mut draft: Draft) -> Draft {
    if !draft.body_html.trim().is_empty() {
        draft.body_html = sanitize(&draft.body_html, &Policy::default()).html;
    }
    draft
}
