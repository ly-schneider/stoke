//! Types shared across the crate, including the ones that cross IPC.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::trackers::TrackerKind;

/// Mirrors `PrivacyReport` in `src/lib/api/types.ts`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrivacyReport {
    pub trackers_blocked: u32,
    pub images_blocked: u32,
    pub links_cleaned: u32,
}

/// Mirrors `MessageBody` in `src/lib/api/types.ts`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageBody {
    /// Sanitised HTML, safe to place in a sandboxed iframe. `None` for plain-text mail.
    pub html: Option<String>,
    pub text: Option<String>,
    pub remote_images_allowed: bool,
}

/// Mirrors `UnsubscribeInfo` in `src/lib/api/types.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnsubscribeInfo {
    pub method: UnsubscribeMethod,
    pub target: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UnsubscribeMethod {
    OneClick,
    Mailto,
    Link,
}

/// Rewrites a URL into one the app serves, or refuses it with `None`.
pub type Rewriter<'a> = &'a (dyn Fn(&str) -> Option<String> + 'a);

/// What happens to remote content (anything fetched over the network).
#[derive(Clone, Copy)]
pub enum RemoteContent<'a> {
    /// Replace remote images with placeholders. The default.
    Block,
    /// Rewrite each remote image URL with the given function (the app maps it to
    /// `stoke-remote://localhost/<token>`). Returning `None` blocks that image.
    /// Trackers are removed before the function is called.
    Allow(Rewriter<'a>),
}

impl fmt::Debug for RemoteContent<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Block => f.write_str("Block"),
            Self::Allow(_) => f.write_str("Allow(..)"),
        }
    }
}

/// Default limit for inline `data:` images, measured on the URL.
pub const DEFAULT_MAX_DATA_URL_BYTES: usize = 1024 * 1024;

/// How the sanitiser treats content that can leave the message.
#[derive(Clone, Copy)]
pub struct Policy<'a> {
    pub remote: RemoteContent<'a>,
    /// Maps a Content-ID (already percent-decoded, without `cid:` and angle brackets) to the
    /// URL that serves the attachment (`stoke-att://…`). `None` drops the reference.
    pub cid: Rewriter<'a>,
    /// Longest `data:` image URL that is kept.
    pub max_data_url_bytes: usize,
}

fn no_rewrite(_: &str) -> Option<String> {
    None
}

impl<'a> Policy<'a> {
    /// Blocks remote content and resolves inline attachments through `cid`.
    pub fn block_remote(cid: Rewriter<'a>) -> Self {
        Self {
            remote: RemoteContent::Block,
            cid,
            max_data_url_bytes: DEFAULT_MAX_DATA_URL_BYTES,
        }
    }

    /// Loads remote images through `remote` (trackers stay blocked) and resolves inline
    /// attachments through `cid`.
    pub fn allow_remote(remote: Rewriter<'a>, cid: Rewriter<'a>) -> Self {
        Self {
            remote: RemoteContent::Allow(remote),
            cid,
            max_data_url_bytes: DEFAULT_MAX_DATA_URL_BYTES,
        }
    }

    pub fn remote_allowed(&self) -> bool {
        matches!(self.remote, RemoteContent::Allow(_))
    }
}

impl Default for Policy<'_> {
    /// Blocks remote content and drops every `cid:` reference.
    fn default() -> Self {
        Self::block_remote(&no_rewrite)
    }
}

impl fmt::Debug for Policy<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Policy")
            .field("remote", &self.remote)
            .field("max_data_url_bytes", &self.max_data_url_bytes)
            .finish_non_exhaustive()
    }
}

/// Where a remote URL was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ResourceKind {
    /// `<img src>` or `srcset`.
    Image,
    /// `url()` in CSS or a `background` attribute.
    CssImage,
    /// `<link rel=stylesheet>` or `@import`.
    Stylesheet,
    /// `@font-face` source.
    Font,
    /// Frames, objects, media, scripts, meta refresh and other elements that are always removed.
    Embedded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ResourceOutcome {
    /// Replaced by a placeholder (or `none` in CSS); loads if the user allows remote content.
    Blocked,
    /// Rewritten through the caller's remote rewriter.
    Proxied,
    /// Removed for good: trackers and content that is never allowed.
    Removed,
}

/// A remote resource the message tried to load.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteResource {
    /// Absolute URL as found (after resolving against `<base>` where present).
    pub url: String,
    pub kind: ResourceKind,
    pub outcome: ResourceOutcome,
    pub tracker: Option<TrackerKind>,
}

/// Result of [`crate::sanitize`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sanitized {
    /// Safe HTML fragment for a sandboxed iframe: an optional `<style>` element followed by
    /// the cleaned body.
    pub html: String,
    pub report: PrivacyReport,
    pub remote_resources: Vec<RemoteResource>,
}
