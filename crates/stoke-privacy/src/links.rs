//! Link cleaning: unwrap redirect wrappers whose destination is in the URL, strip tracking
//! parameters. Nothing here touches the network.

use percent_encoding::percent_decode_str;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::trackers::is_blocked_host;

const MAX_UNWRAP_DEPTH: usize = 5;

/// A link after cleaning.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CleanedLink {
    /// The cleaned URL, safe to open in the default browser.
    pub url: String,
    /// The real destination host (ASCII/punycode form), for showing to the user.
    /// `None` for `mailto:` and `tel:` links.
    pub host: Option<String>,
    /// True if unwrapping or parameter stripping changed the URL.
    pub changed: bool,
}

/// Cleans a single URL: unwraps known redirect wrappers, strips tracking parameters.
///
/// Returns `None` for anything that should not be opened: unparseable input, relative URLs,
/// and schemes other than `http`, `https`, `mailto` and `tel` (so `javascript:`, `data:`,
/// `file:` and obfuscated variants of them are refused).
pub fn clean_link(raw: &str) -> Option<CleanedLink> {
    let url = Url::parse(raw.trim()).ok()?;
    clean_parsed(url)
}

pub(crate) fn clean_parsed(url: Url) -> Option<CleanedLink> {
    match url.scheme() {
        "http" | "https" => {
            let original = url.as_str().to_owned();
            let cleaned = clean_http(url);
            let host = cleaned.host_str().map(str::to_owned);
            Some(CleanedLink {
                changed: cleaned.as_str() != original,
                url: cleaned.into(),
                host,
            })
        }
        "mailto" | "tel" => Some(CleanedLink {
            url: url.into(),
            host: None,
            changed: false,
        }),
        _ => None,
    }
}

fn clean_http(mut url: Url) -> Url {
    for _ in 0..MAX_UNWRAP_DEPTH {
        match unwrap_redirect(&url) {
            Some(inner) => url = inner,
            None => break,
        }
    }
    strip_tracking_params(&mut url);
    url
}

/// Redirect wrappers whose destination is carried in a query parameter.
struct Wrapper {
    host: HostRule,
    /// Path prefix (lowercase) the wrapper uses; `""` matches every path.
    path: &'static str,
    params: &'static [&'static str],
}

enum HostRule {
    Exact(&'static str),
    Suffix(&'static str),
    Google,
}

const WRAPPERS: &[Wrapper] = &[
    Wrapper {
        host: HostRule::Google,
        path: "/url",
        params: &["q", "url"],
    },
    Wrapper {
        host: HostRule::Suffix("safelinks.protection.outlook.com"),
        path: "",
        params: &["url"],
    },
    Wrapper {
        host: HostRule::Exact("l.facebook.com"),
        path: "/l.php",
        params: &["u"],
    },
    Wrapper {
        host: HostRule::Exact("lm.facebook.com"),
        path: "/l.php",
        params: &["u"],
    },
    Wrapper {
        host: HostRule::Exact("l.instagram.com"),
        path: "",
        params: &["u"],
    },
    Wrapper {
        host: HostRule::Exact("www.youtube.com"),
        path: "/redirect",
        params: &["q"],
    },
    Wrapper {
        host: HostRule::Exact("youtube.com"),
        path: "/redirect",
        params: &["q"],
    },
    Wrapper {
        host: HostRule::Exact("slack-redir.net"),
        path: "/link",
        params: &["url"],
    },
    Wrapper {
        host: HostRule::Suffix("linkedin.com"),
        path: "/redir/redirect",
        params: &["url"],
    },
    Wrapper {
        host: HostRule::Suffix("linkedin.com"),
        path: "/safety/go",
        params: &["url"],
    },
    Wrapper {
        host: HostRule::Exact("linkprotect.cudasvc.com"),
        path: "/url",
        params: &["a"],
    },
    Wrapper {
        host: HostRule::Exact("steamcommunity.com"),
        path: "/linkfilter",
        params: &["url", "u"],
    },
    Wrapper {
        host: HostRule::Exact("vk.com"),
        path: "/away.php",
        params: &["to"],
    },
    Wrapper {
        host: HostRule::Exact("out.reddit.com"),
        path: "",
        params: &["url"],
    },
    Wrapper {
        host: HostRule::Exact("disq.us"),
        path: "",
        params: &["url"],
    },
    Wrapper {
        host: HostRule::Exact("duckduckgo.com"),
        path: "/l",
        params: &["uddg"],
    },
    Wrapper {
        host: HostRule::Exact("t.umblr.com"),
        path: "/redirect",
        params: &["z"],
    },
];

/// Parameters that carry the destination on generic click-tracking hosts (only consulted
/// for hosts on the tracker list, where a URL parameter cannot be a legitimate share target).
const TRACKER_DESTINATION_PARAMS: &[&str] = &[
    "url",
    "u",
    "redirect",
    "redirect_url",
    "redirecturl",
    "target",
    "dest",
    "destination",
    "link",
    "goto",
    "to",
];

fn unwrap_redirect(url: &Url) -> Option<Url> {
    let host = url.host_str()?.to_ascii_lowercase();
    let path = url.path().to_ascii_lowercase();

    if host == "urldefense.proofpoint.com" && path.starts_with("/v2/url") {
        let encoded = query_param(url, &["u"])?;
        let decoded = encoded.replace('-', "%").replace('_', "/");
        return absolute_http(&percent_decode_str(&decoded).decode_utf8_lossy());
    }
    if host == "urldefense.com" && path.starts_with("/v3/__") {
        return unwrap_urldefense_v3(url);
    }
    if host == "href.li" {
        return url.query().and_then(absolute_http);
    }

    let wrapper_match = WRAPPERS.iter().find(|w| {
        let host_ok = match w.host {
            HostRule::Exact(h) => host == h,
            HostRule::Suffix(s) => host == s || host.ends_with(&format!(".{s}")),
            HostRule::Google => is_google_host(&host),
        };
        host_ok && path.starts_with(w.path)
    });
    if let Some(wrapper) = wrapper_match {
        return query_param(url, wrapper.params).and_then(|v| absolute_http(&v));
    }
    if is_blocked_host(&host) {
        return query_param(url, TRACKER_DESTINATION_PARAMS).and_then(|v| absolute_http(&v));
    }
    None
}

/// Proofpoint v3 embeds the URL verbatim between `__` markers; characters it considers
/// unsafe are replaced by `*` and listed separately. Those are not decoded here.
fn unwrap_urldefense_v3(url: &Url) -> Option<Url> {
    let raw = url.as_str();
    let start = raw.find("/v3/__")? + "/v3/__".len();
    let rest = &raw[start..];
    let end = rest.find("__;")?;
    let inner = &rest[..end];
    if inner.contains('*') {
        return None;
    }
    absolute_http(inner)
}

fn is_google_host(host: &str) -> bool {
    let host = host.strip_prefix("www.").unwrap_or(host);
    let Some(tld) = host.strip_prefix("google.") else {
        return false;
    };
    !tld.is_empty()
        && tld.len() <= 6
        && tld
            .split('.')
            .all(|label| !label.is_empty() && label.bytes().all(|b| b.is_ascii_lowercase()))
}

fn query_param(url: &Url, names: &[&str]) -> Option<String> {
    url.query_pairs()
        .find(|(key, _)| names.iter().any(|n| key.eq_ignore_ascii_case(n)))
        .map(|(_, value)| value.into_owned())
}

fn absolute_http(candidate: &str) -> Option<Url> {
    let url = Url::parse(candidate.trim()).ok()?;
    matches!(url.scheme(), "http" | "https")
        .then_some(url)
        .filter(|u| u.host_str().is_some())
}

/// Parameters removed from every link.
const TRACKING_PARAMS: &[&str] = &[
    "__s",
    "_bta_c",
    "_bta_tid",
    "_ga",
    "_gl",
    "_hsenc",
    "_hsmi",
    "_ke",
    "_kx",
    "_openstat",
    "ck_subscriber_id",
    "dclid",
    "ef_id",
    "epik",
    "fbclid",
    "gbraid",
    "gclid",
    "gclsrc",
    "igshid",
    "irclickid",
    "li_fat_id",
    "mc_cid",
    "mc_eid",
    "mkt_tok",
    "ml_subscriber",
    "ml_subscriber_hash",
    "msclkid",
    "oly_anon_id",
    "oly_enc_id",
    "rb_clickid",
    "s_cid",
    "s_kwcid",
    "srsltid",
    "ttclid",
    "twclid",
    "vero_conv",
    "vero_id",
    "wbraid",
    "wickedid",
    "yclid",
];

/// Parameter prefixes removed from every link.
const TRACKING_PARAM_PREFIXES: &[&str] = &["utm_", "__hs", "hsa_", "pk_", "mtm_", "elq"];

/// Parameters that only track on specific sites (elsewhere the same name can be functional).
const SITE_TRACKING_PARAMS: &[(&str, &[&str])] = &[
    (
        "linkedin.com",
        &["trk", "trkemail", "lipi", "midtoken", "midsig"],
    ),
    ("youtube.com", &["si", "feature"]),
    ("youtu.be", &["si", "feature"]),
    ("spotify.com", &["si"]),
    ("instagram.com", &["igsh", "igshid"]),
    ("twitter.com", &["s", "t"]),
    ("x.com", &["s", "t"]),
];

fn is_tracking_param(name: &str, host: &str) -> bool {
    let name = name.to_ascii_lowercase();
    if TRACKING_PARAMS.contains(&name.as_str())
        || TRACKING_PARAM_PREFIXES.iter().any(|p| name.starts_with(p))
    {
        return true;
    }
    SITE_TRACKING_PARAMS.iter().any(|(site, params)| {
        (host == *site || host.ends_with(&format!(".{site}"))) && params.contains(&name.as_str())
    })
}

/// Removes tracking parameters, leaving every other parameter byte-for-byte unchanged.
fn strip_tracking_params(url: &mut Url) -> bool {
    let Some(query) = url.query() else {
        return false;
    };
    let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
    let pairs: Vec<&str> = query.split('&').collect();
    let kept: Vec<&str> = pairs
        .iter()
        .copied()
        .filter(|pair| {
            let key = pair.split('=').next().unwrap_or_default();
            let key = percent_decode_str(key).decode_utf8_lossy();
            !is_tracking_param(&key, &host)
        })
        .collect();
    if kept.len() == pairs.len() {
        return false;
    }
    let joined = kept.join("&");
    url.set_query((!joined.is_empty()).then_some(joined.as_str()));
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cleaned(raw: &str) -> String {
        clean_link(raw).map(|c| c.url).unwrap_or_default()
    }

    #[test]
    fn strips_utm_and_click_ids() {
        assert_eq!(
            cleaned(
                "https://shop.example.com/p/42?utm_source=news&utm_medium=email&color=red&fbclid=abc"
            ),
            "https://shop.example.com/p/42?color=red"
        );
        assert_eq!(
            cleaned(
                "https://shop.example.com/?gclid=1&mc_eid=2&mc_cid=3&_hsenc=4&_hsmi=5&mkt_tok=6"
            ),
            "https://shop.example.com/"
        );
        assert_eq!(
            cleaned("https://shop.example.com/?UTM_Campaign=x&id=7#top"),
            "https://shop.example.com/?id=7#top"
        );
    }

    #[test]
    fn keeps_other_params_byte_for_byte() {
        assert_eq!(
            cleaned("https://example.com/search?q=a+b%20c&x=%2F&utm_source=x&empty="),
            "https://example.com/search?q=a+b%20c&x=%2F&empty="
        );
    }

    #[test]
    fn unchanged_link_reports_no_change() {
        let link = clean_link("https://example.com/a?b=1").unwrap();
        assert!(!link.changed);
        assert_eq!(link.host.as_deref(), Some("example.com"));
        assert!(
            clean_link("https://example.com/?utm_source=x")
                .unwrap()
                .changed
        );
    }

    #[test]
    fn site_specific_params_only_on_their_site() {
        assert_eq!(
            cleaned("https://youtu.be/abc?si=tracking123&t=42"),
            "https://youtu.be/abc?t=42"
        );
        assert_eq!(
            cleaned("https://example.com/?si=keep&s=keep"),
            "https://example.com/?si=keep&s=keep"
        );
        assert_eq!(
            cleaned("https://www.linkedin.com/in/someone?trk=email&lipi=x"),
            "https://www.linkedin.com/in/someone"
        );
    }

    #[test]
    fn unwraps_known_redirectors() {
        assert_eq!(
            cleaned("https://www.google.com/url?q=https://example.org/a%3Fb%3D1&sa=D"),
            "https://example.org/a?b=1"
        );
        assert_eq!(
            cleaned("https://www.google.ch/url?url=https%3A%2F%2Fexample.org%2F"),
            "https://example.org/"
        );
        assert_eq!(
            cleaned(
                "https://eur01.safelinks.protection.outlook.com/?url=https%3A%2F%2Fexample.org%2Fdoc%3Futm_source%3Dx%26id%3D1&data=05%7C01&reserved=0"
            ),
            "https://example.org/doc?id=1"
        );
        assert_eq!(
            cleaned("https://l.facebook.com/l.php?u=https%3A%2F%2Fexample.org%2F&h=AT0"),
            "https://example.org/"
        );
        assert_eq!(
            cleaned("https://www.youtube.com/redirect?event=video&q=https%3A%2F%2Fexample.org%2Fx"),
            "https://example.org/x"
        );
        assert_eq!(
            cleaned("https://duckduckgo.com/l/?uddg=https%3A%2F%2Fexample.org%2F&rut=1"),
            "https://example.org/"
        );
    }

    #[test]
    fn unwraps_proofpoint() {
        assert_eq!(
            cleaned(
                "https://urldefense.proofpoint.com/v2/url?u=https-3A__example.org_path-3Fa-3D1&d=DwMF&c=x"
            ),
            "https://example.org/path?a=1"
        );
        assert_eq!(
            cleaned("https://urldefense.com/v3/__https://example.org/page__;!!ABC!def$"),
            "https://example.org/page"
        );
        let with_star = "https://urldefense.com/v3/__https://example.org/a*b__;Iw!!ABC$";
        assert_eq!(cleaned(with_star), with_star);
    }

    #[test]
    fn unwraps_nested_wrappers() {
        let inner = "https://example.org/x?utm_source=a&k=v";
        let google = format!(
            "https://www.google.com/url?q={}",
            percent_encoding::utf8_percent_encode(inner, percent_encoding::NON_ALPHANUMERIC)
        );
        let outlook = format!(
            "https://nam12.safelinks.protection.outlook.com/?url={}&data=1",
            percent_encoding::utf8_percent_encode(&google, percent_encoding::NON_ALPHANUMERIC)
        );
        assert_eq!(cleaned(&outlook), "https://example.org/x?k=v");
    }

    #[test]
    fn does_not_unwrap_share_links_or_non_http_targets() {
        let share = "https://twitter.com/intent/tweet?url=https%3A%2F%2Fexample.org%2F";
        assert_eq!(cleaned(share), share);
        let js = "https://www.google.com/url?q=javascript:alert(1)";
        assert_eq!(cleaned(js), js);
        let notgoogle = "https://google.evil.example/url?q=https://example.org";
        assert_eq!(cleaned(notgoogle), notgoogle);
    }

    #[test]
    fn unwraps_tracker_hosts_with_destination_param() {
        assert_eq!(
            cleaned("https://r20.rs6.net/tn.jsp?f=001&url=https%3A%2F%2Fexample.org%2Fsale"),
            "https://example.org/sale"
        );
        let opaque = "https://u123.ct.sendgrid.net/ls/click?upn=abcdef";
        assert_eq!(cleaned(opaque), opaque);
    }

    #[test]
    fn refuses_dangerous_schemes() {
        for raw in [
            "javascript:alert(1)",
            " JaVaScRiPt:alert(1)",
            "java\tscript:alert(1)",
            "\u{1}javascript:alert(1)",
            "vbscript:msgbox(1)",
            "data:text/html,<script>alert(1)</script>",
            "file:///etc/passwd",
            "/relative/path",
            "",
        ] {
            assert!(clean_link(raw).is_none(), "{raw:?} must be refused");
        }
        assert!(clean_link("mailto:someone@example.org").is_some());
        assert!(clean_link("tel:+41000000000").is_some());
    }
}
