//! `List-Unsubscribe` (RFC 2369) and `List-Unsubscribe-Post` (RFC 8058).

use percent_encoding::percent_decode_str;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::links;
use crate::model::{UnsubscribeInfo, UnsubscribeMethod};

/// The only body RFC 8058 allows for a one-click unsubscribe POST.
pub const ONE_CLICK_BODY: &str = "List-Unsubscribe=One-Click";
pub const ONE_CLICK_CONTENT_TYPE: &str = "application/x-www-form-urlencoded";

/// How to unsubscribe: the best method plus the others the sender offered, best first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Unsubscribe {
    pub action: UnsubscribeAction,
    pub fallbacks: Vec<UnsubscribeAction>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum UnsubscribeAction {
    OneClick(OneClickRequest),
    Mailto(MailtoRequest),
    Link { url: String },
}

/// The exact HTTP request for an RFC 8058 one-click unsubscribe.
///
/// Send it as is: `POST` to `url` with these headers and this body, over HTTPS, with no
/// cookies, no authorisation and no referrer (RFC 8058 section 3.2). The URL is used exactly as
/// the sender gave it; it is not cleaned because its parameters identify the subscription.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OneClickRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

/// A `mailto:` unsubscribe: send a message to `to` with the given subject and body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MailtoRequest {
    pub uri: String,
    pub to: String,
    pub subject: Option<String>,
    pub body: Option<String>,
}

impl Unsubscribe {
    /// The IPC form of the best method.
    pub fn info(&self) -> UnsubscribeInfo {
        self.action.info()
    }

    /// Drops the one-click method (for senders without a valid DKIM signature, which RFC 8058
    /// requires) and promotes the next method. `None` if nothing is left.
    pub fn without_one_click(self) -> Option<Self> {
        let mut actions = std::iter::once(self.action)
            .chain(self.fallbacks)
            .filter(|a| !matches!(a, UnsubscribeAction::OneClick(_)));
        let action = actions.next()?;
        Some(Self {
            action,
            fallbacks: actions.collect(),
        })
    }
}

impl UnsubscribeAction {
    pub fn info(&self) -> UnsubscribeInfo {
        match self {
            Self::OneClick(request) => UnsubscribeInfo {
                method: UnsubscribeMethod::OneClick,
                target: request.url.clone(),
            },
            Self::Mailto(mailto) => UnsubscribeInfo {
                method: UnsubscribeMethod::Mailto,
                target: mailto.uri.clone(),
            },
            Self::Link { url } => UnsubscribeInfo {
                method: UnsubscribeMethod::Link,
                target: url.clone(),
            },
        }
    }
}

/// Parses the unsubscribe headers into the best available method, in this order:
/// one-click HTTPS POST, `mailto:`, plain link.
///
/// If a message has several `List-Unsubscribe` fields, join their values with `,`.
/// One-click requires the `List-Unsubscribe-Post: List-Unsubscribe=One-Click` field and an
/// `https:` URI; plain `http:` URIs never qualify. RFC 8058 also expects a valid DKIM signature
/// covering both fields: callers should offer one-click only for verified senders.
pub fn parse_unsubscribe(
    list_unsubscribe: &str,
    list_unsubscribe_post: Option<&str>,
) -> Option<Unsubscribe> {
    let uris = header_uris(list_unsubscribe);
    let mut https = Vec::new();
    let mut http = Vec::new();
    let mut mailto = Vec::new();
    for uri in &uris {
        let Ok(url) = Url::parse(uri) else {
            continue;
        };
        match url.scheme() {
            "https" if url.host_str().is_some() => https.push(url),
            "http" if url.host_str().is_some() => http.push(url),
            "mailto" => {
                if let Some(request) = parse_mailto(&url) {
                    mailto.push(request);
                }
            }
            _ => {}
        }
    }

    let one_click_requested = list_unsubscribe_post.is_some_and(|post| {
        let compact: String = post.chars().filter(|c| !c.is_whitespace()).collect();
        compact.eq_ignore_ascii_case(ONE_CLICK_BODY)
    });

    let mut actions = Vec::new();
    if one_click_requested && let Some(url) = https.first() {
        actions.push(UnsubscribeAction::OneClick(OneClickRequest {
            method: "POST".into(),
            url: url.as_str().to_owned(),
            headers: vec![("Content-Type".into(), ONE_CLICK_CONTENT_TYPE.into())],
            body: ONE_CLICK_BODY.into(),
        }));
    }
    if let Some(request) = mailto.into_iter().next() {
        actions.push(UnsubscribeAction::Mailto(request));
    }
    if let Some(link) = https.into_iter().chain(http).find_map(links::clean_parsed) {
        actions.push(UnsubscribeAction::Link { url: link.url });
    }

    let mut actions = actions.into_iter();
    let action = actions.next()?;
    Some(Unsubscribe {
        action,
        fallbacks: actions.collect(),
    })
}

/// URIs from an RFC 2369 field: `<…>` entries, comments in parentheses ignored, whitespace
/// inside the brackets (from folding) removed. Senders that omit the brackets are tolerated.
fn header_uris(header: &str) -> Vec<String> {
    let mut uris = Vec::new();
    let mut without_comments = String::new();
    let mut current: Option<String> = None;
    let mut comment_depth = 0usize;
    let mut escaped = false;
    for ch in header.chars() {
        if let Some(uri) = current.as_mut() {
            match ch {
                '>' => {
                    if let Some(uri) = current.take()
                        && !uri.is_empty()
                    {
                        uris.push(uri);
                    }
                }
                c if c.is_whitespace() => {}
                c => uri.push(c),
            }
            continue;
        }
        if comment_depth > 0 {
            match ch {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                '(' => comment_depth += 1,
                ')' => comment_depth -= 1,
                _ => {}
            }
            continue;
        }
        match ch {
            '(' => comment_depth = 1,
            '<' => current = Some(String::new()),
            c => without_comments.push(c),
        }
    }
    if uris.is_empty() {
        uris = without_comments
            .split(',')
            .map(|part| part.trim().trim_matches('"').trim().to_owned())
            .filter(|part| !part.is_empty() && !part.contains(char::is_whitespace))
            .collect();
    }
    uris
}

fn parse_mailto(url: &Url) -> Option<MailtoRequest> {
    let mut to = decode(url.path());
    let mut subject = None;
    let mut body = None;
    for pair in url.query().unwrap_or_default().split('&') {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        let value = decode(value);
        match key.to_ascii_lowercase().as_str() {
            "subject" => subject = Some(single_line(&value)),
            "body" => body = Some(value),
            "to" if !value.is_empty() => {
                if !to.is_empty() {
                    to.push(',');
                }
                to.push_str(&value);
            }
            _ => {}
        }
    }
    let to = single_line(&to);
    if !to.contains('@') {
        return None;
    }
    Some(MailtoRequest {
        uri: url.as_str().to_owned(),
        to,
        subject: subject.filter(|s| !s.is_empty()),
        body: body.filter(|b| !b.is_empty()),
    })
}

/// RFC 6068: `+` is a literal plus in `mailto:`, unlike form encoding.
fn decode(value: &str) -> String {
    percent_decode_str(value).decode_utf8_lossy().into_owned()
}

fn single_line(value: &str) -> String {
    value
        .chars()
        .filter(|c| *c != '\r' && *c != '\n')
        .collect::<String>()
        .trim()
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn best(header: &str, post: Option<&str>) -> UnsubscribeInfo {
        parse_unsubscribe(header, post).map(|u| u.info()).unwrap()
    }

    #[test]
    fn one_click_with_post_header() {
        let unsubscribe = parse_unsubscribe(
            "<mailto:leave@news.example.com?subject=unsubscribe>, <https://news.example.com/u/abc123?l=1&utm_source=x>",
            Some("List-Unsubscribe=One-Click"),
        )
        .unwrap();
        let UnsubscribeAction::OneClick(request) = &unsubscribe.action else {
            panic!("expected one-click, got {unsubscribe:?}");
        };
        assert_eq!(request.method, "POST");
        assert_eq!(
            request.url,
            "https://news.example.com/u/abc123?l=1&utm_source=x"
        );
        assert_eq!(request.body, "List-Unsubscribe=One-Click");
        assert_eq!(
            request.headers,
            [(
                "Content-Type".to_owned(),
                "application/x-www-form-urlencoded".to_owned()
            )]
        );
        assert_eq!(unsubscribe.fallbacks.len(), 2);
        assert!(matches!(
            unsubscribe.fallbacks[0],
            UnsubscribeAction::Mailto(_)
        ));
        assert_eq!(
            unsubscribe.fallbacks[1],
            UnsubscribeAction::Link {
                url: "https://news.example.com/u/abc123?l=1".into()
            }
        );
    }

    #[test]
    fn missing_post_header_prefers_mailto() {
        let info = best(
            "<https://news.example.com/u/abc>, <mailto:leave@news.example.com>",
            None,
        );
        assert_eq!(info.method, UnsubscribeMethod::Mailto);
        assert_eq!(info.target, "mailto:leave@news.example.com");
    }

    #[test]
    fn wrong_post_value_is_not_one_click() {
        let info = best(
            "<https://news.example.com/u/abc>",
            Some("List-Unsubscribe=Yes"),
        );
        assert_eq!(info.method, UnsubscribeMethod::Link);
    }

    #[test]
    fn post_value_is_tolerant_of_case_and_whitespace() {
        let info = best(
            "<https://news.example.com/u/abc>",
            Some("  list-unsubscribe = One-Click\r\n"),
        );
        assert_eq!(info.method, UnsubscribeMethod::OneClick);
    }

    #[test]
    fn http_is_never_one_click() {
        let unsubscribe = parse_unsubscribe(
            "<http://news.example.com/u/abc>",
            Some("List-Unsubscribe=One-Click"),
        )
        .unwrap();
        assert_eq!(
            unsubscribe.action,
            UnsubscribeAction::Link {
                url: "http://news.example.com/u/abc".into()
            }
        );
        assert!(unsubscribe.fallbacks.is_empty());
    }

    #[test]
    fn https_one_click_is_chosen_over_earlier_http() {
        let info = best(
            "<http://a.example.com/u>, <https://b.example.com/u>",
            Some("List-Unsubscribe=One-Click"),
        );
        assert_eq!(info.method, UnsubscribeMethod::OneClick);
        assert_eq!(info.target, "https://b.example.com/u");
    }

    #[test]
    fn folded_whitespace_and_comments() {
        let header = "(Use this to leave) <mailto:leave@lists.example.org?subject=un\r\n subscribe> ,\r\n\t<https://lists.example.org/\r\n leave?id=7> (web)";
        let unsubscribe = parse_unsubscribe(header, None).unwrap();
        let UnsubscribeAction::Mailto(mailto) = &unsubscribe.action else {
            panic!("expected mailto");
        };
        assert_eq!(mailto.to, "leave@lists.example.org");
        assert_eq!(mailto.subject.as_deref(), Some("unsubscribe"));
        assert_eq!(
            unsubscribe.fallbacks,
            [UnsubscribeAction::Link {
                url: "https://lists.example.org/leave?id=7".into()
            }]
        );
    }

    #[test]
    fn mailto_fields_are_decoded() {
        let unsubscribe = parse_unsubscribe(
            "<mailto:list+leave%40x@example.org?Subject=Please%20remove%0D%0ABcc:%20a@b&body=remove+me>",
            None,
        )
        .unwrap();
        let UnsubscribeAction::Mailto(mailto) = unsubscribe.action else {
            panic!("expected mailto");
        };
        assert_eq!(mailto.to, "list+leave@x@example.org");
        assert_eq!(mailto.subject.as_deref(), Some("Please removeBcc: a@b"));
        assert_eq!(mailto.body.as_deref(), Some("remove+me"));
    }

    #[test]
    fn bare_uris_without_brackets() {
        let info = best(
            "https://news.example.com/leave , mailto:x@example.com",
            None,
        );
        assert_eq!(info.method, UnsubscribeMethod::Mailto);
        let info = best("  \"https://news.example.com/leave\"  ", None);
        assert_eq!(info.target, "https://news.example.com/leave");
    }

    #[test]
    fn nothing_usable() {
        assert!(parse_unsubscribe("", None).is_none());
        assert!(parse_unsubscribe("<javascript:alert(1)>, <ftp://x.example/>", None).is_none());
        assert!(parse_unsubscribe("<mailto:>", None).is_none());
        assert!(parse_unsubscribe("<<<>>>(((", Some("List-Unsubscribe=One-Click")).is_none());
    }

    #[test]
    fn one_click_can_be_withdrawn() {
        let unsubscribe = parse_unsubscribe(
            "<https://n.example.com/u>, <mailto:u@n.example.com>",
            Some("List-Unsubscribe=One-Click"),
        )
        .unwrap();
        let downgraded = unsubscribe.without_one_click().unwrap();
        assert_eq!(downgraded.info().method, UnsubscribeMethod::Mailto);
        assert_eq!(downgraded.fallbacks.len(), 1);
        let only = parse_unsubscribe(
            "<https://n.example.com/u>",
            Some("List-Unsubscribe=One-Click"),
        )
        .unwrap()
        .without_one_click()
        .unwrap();
        assert_eq!(only.info().method, UnsubscribeMethod::Link);
    }

    #[test]
    fn info_serializes_like_the_ipc_contract() {
        let info = best(
            "<https://n.example.com/u>",
            Some("List-Unsubscribe=One-Click"),
        );
        let json = serde_json::to_string(&info).unwrap();
        assert_eq!(
            json,
            r#"{"method":"oneClick","target":"https://n.example.com/u"}"#
        );
    }
}
