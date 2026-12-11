//! Tracker detection: known tracking hosts, open-tracking URL patterns and pixel heuristics.

use serde::{Deserialize, Serialize};
use url::Url;

/// Hosts that email service providers use for open and click tracking, with the provider.
///
/// An entry matches the host itself and every subdomain. `{n}` stands for one or more
/// digits, so `cmail{n}.com` matches `cmail1.com` and `cmail20.com`. Hosts that also
/// serve real content (image CDNs) are listed only by their tracking subdomain.
pub const TRACKER_HOSTS: &[(&str, &str)] = &[
    ("acemlna.com", "ActiveCampaign"),
    ("acemlnb.com", "ActiveCampaign"),
    ("acemlnc.com", "ActiveCampaign"),
    ("acemlnd.com", "ActiveCampaign"),
    ("awstrack.me", "Amazon SES"),
    ("openrate.aweber.com", "AWeber"),
    ("sendibt{n}.com", "Brevo"),
    ("cmail{n}.com", "Campaign Monitor"),
    ("rs6.net", "Constant Contact"),
    ("convertkit-mail.com", "Kit"),
    ("convertkit-mail{n}.com", "Kit"),
    ("customeriomail.com", "Customer.io"),
    ("dmtrk.net", "dotdigital"),
    ("trackedlink.net", "dotdigital"),
    ("doubleclick.net", "Google Marketing Platform"),
    ("google-analytics.com", "Google Analytics"),
    ("hubspotemail.net", "HubSpot"),
    ("hubspotfree.net", "HubSpot"),
    ("hubspotlinks.com", "HubSpot"),
    ("hubspotstarter.net", "HubSpot"),
    ("sidekickopen{n}.com", "HubSpot Sales"),
    ("intercom-clicks.com", "Intercom"),
    ("links.iterable.com", "Iterable"),
    ("klclick.com", "Klaviyo"),
    ("klclick{n}.com", "Klaviyo"),
    ("emltrk.com", "Litmus"),
    ("list-manage.com", "Mailchimp"),
    ("mandrillapp.com", "Mailchimp Transactional"),
    ("mlsend.com", "MailerLite"),
    ("mjt.lu", "Mailjet"),
    ("mailtrack.io", "Mailtrack"),
    ("t.en25.com", "Oracle Eloqua"),
    ("pi.pardot.com", "Salesforce Pardot"),
    ("pstmrk.it", "Postmark"),
    ("readnotify.com", "ReadNotify"),
    ("cl.exct.net", "Salesforce Marketing Cloud"),
    ("slgnt.eu", "Selligent"),
    ("slgnt.us", "Selligent"),
    ("ct.sendgrid.net", "SendGrid"),
    ("sparkpostmail.com", "SparkPost"),
    ("mailfoogae.appspot.com", "Streak"),
    ("eotrx.substackcdn.com", "Substack"),
    ("r.superhuman.com", "Superhuman"),
    ("t.yesware.com", "Yesware"),
    ("maillist-manage.com", "Zoho Campaigns"),
    ("maillist-manage.eu", "Zoho Campaigns"),
    ("zcsend.net", "Zoho Campaigns"),
];

/// Path endings that identify open-tracking requests regardless of host.
const PIXEL_PATH_SUFFIXES: &[&str] = &[
    "/track/open",
    "/track/open.php",
    "/wf/open",
    "/open.aspx",
    "/open.php",
    "/open.gif",
    "/open.png",
    "/open",
    "/opened",
    "/pixel",
    "/pixel.gif",
    "/pixel.png",
    "/beacon",
    "/beacon.gif",
    "/1x1.gif",
    "/1x1.png",
    "/o.gif",
    "/t.gif",
    "/track.gif",
    "/tracking.gif",
    "/trk",
];

/// Path fragments that identify open-tracking requests anywhere in the path.
const PIXEL_PATH_SEGMENTS: &[&str] = &["/emimp/", "/track/open/", "/wf/open/", "/e/o/"];

/// Why a resource was treated as a tracker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TrackerKind {
    /// The host is on the built-in list of tracking hosts.
    KnownHost,
    /// The URL matches a known open-tracking path.
    PixelUrl,
    /// The image is declared as 1x1 or 0x0.
    PixelSize,
    /// The image is hidden by its own attributes or inline style.
    Hidden,
}

/// True if `host` (or a parent domain of it) is a known tracking host.
///
/// Meant for the image proxy as well as the sanitiser, so both apply one list.
pub fn is_blocked_host(host: &str) -> bool {
    tracker_provider(host).is_some()
}

/// The email service provider behind a tracking host, if it is on the list.
pub fn tracker_provider(host: &str) -> Option<&'static str> {
    let host = normalize_host(host)?;
    TRACKER_HOSTS
        .iter()
        .find(|(pattern, _)| host_matches(&host, pattern))
        .map(|(_, provider)| *provider)
}

/// Classifies a remote URL as a tracker by host or open-tracking path.
pub(crate) fn tracker_url_kind(url: &Url) -> Option<TrackerKind> {
    if url.host_str().is_some_and(is_blocked_host) {
        return Some(TrackerKind::KnownHost);
    }
    is_pixel_path(url.path()).then_some(TrackerKind::PixelUrl)
}

fn is_pixel_path(path: &str) -> bool {
    let path = path.to_ascii_lowercase();
    let trimmed = path.trim_end_matches('/');
    PIXEL_PATH_SUFFIXES
        .iter()
        .any(|suffix| trimmed.ends_with(suffix))
        || PIXEL_PATH_SEGMENTS
            .iter()
            .any(|segment| path.contains(segment))
}

pub(crate) fn normalize_host(host: &str) -> Option<String> {
    let host = host
        .trim()
        .trim_end_matches('.')
        .trim_start_matches('[')
        .trim_end_matches(']');
    if host.is_empty() {
        return None;
    }
    match url::Host::parse(host) {
        Ok(url::Host::Domain(domain)) => Some(domain),
        Ok(other) => Some(other.to_string()),
        Err(_) => Some(host.to_ascii_lowercase()),
    }
}

fn host_matches(host: &str, pattern: &str) -> bool {
    let mut host_labels = host.rsplit('.');
    for pattern_label in pattern.rsplit('.') {
        match host_labels.next() {
            Some(label) if label_matches(label, pattern_label) => {}
            _ => return false,
        }
    }
    true
}

fn label_matches(label: &str, pattern: &str) -> bool {
    let Some((prefix, suffix)) = pattern.split_once("{n}") else {
        return label == pattern;
    };
    label.len() > prefix.len() + suffix.len()
        && label.starts_with(prefix)
        && label.ends_with(suffix)
        && label[prefix.len()..label.len() - suffix.len()]
            .bytes()
            .all(|b| b.is_ascii_digit())
}

/// Reads a length from an HTML attribute or CSS value: `1`, `1px`, ` 0 `, `1.0px`.
/// Percentages and other units are not pixel sizes and return `None`.
pub(crate) fn pixel_length(value: &str) -> Option<f64> {
    let value = value.trim().trim_end_matches("!important").trim();
    let number = value
        .strip_suffix("px")
        .or_else(|| value.strip_suffix("PX"))
        .unwrap_or(value)
        .trim();
    if number.is_empty()
        || !number
            .bytes()
            .all(|b| b.is_ascii_digit() || b == b'.' || b == b'-' || b == b'+')
    {
        return None;
    }
    number.parse::<f64>().ok().filter(|n| n.is_finite())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_hosts_and_subdomains_are_blocked() {
        assert!(is_blocked_host("list-manage.com"));
        assert!(is_blocked_host("us21.list-manage.com"));
        assert!(is_blocked_host("u1234567.ct.sendgrid.net"));
        assert!(is_blocked_host("R.US-EAST-1.AWSTRACK.ME."));
        assert_eq!(tracker_provider("r20.rs6.net"), Some("Constant Contact"));
    }

    #[test]
    fn lookalike_hosts_are_not_blocked() {
        assert!(!is_blocked_host("notlist-manage.com"));
        assert!(!is_blocked_host("list-manage.com.example.org"));
        assert!(!is_blocked_host("sendgrid.net"));
        assert!(!is_blocked_host("mcusercontent.com"));
        assert!(!is_blocked_host("substackcdn.com"));
        assert!(!is_blocked_host(""));
    }

    #[test]
    fn digit_wildcards_match_only_digits() {
        assert!(is_blocked_host("example.cmail19.com"));
        assert!(is_blocked_host("cmail1.com"));
        assert!(!is_blocked_host("cmail.com"));
        assert!(!is_blocked_host("cmailx.com"));
        assert!(is_blocked_host("trk.klclick3.com"));
        assert!(is_blocked_host("t.sidekickopen07.com"));
    }

    #[test]
    fn pixel_paths() {
        let url = |s: &str| Url::parse(s).unwrap();
        assert_eq!(
            tracker_url_kind(&url("https://news.example.com/wf/open?upn=abc")),
            Some(TrackerKind::PixelUrl)
        );
        assert_eq!(
            tracker_url_kind(&url("https://www.example.ch/emimp/ip_abc.gif")),
            Some(TrackerKind::PixelUrl)
        );
        assert_eq!(
            tracker_url_kind(&url("https://click.example.com/open.aspx?ffcb10-x")),
            Some(TrackerKind::PixelUrl)
        );
        assert_eq!(
            tracker_url_kind(&url("https://cdn.example.com/img/open-house.jpg")),
            None
        );
        assert_eq!(
            tracker_url_kind(&url("https://cdn.example.com/img/pixel-art.png")),
            None
        );
        assert_eq!(
            tracker_url_kind(&url("https://us5.list-manage.com/track/open.php?u=1")),
            Some(TrackerKind::KnownHost)
        );
    }

    #[test]
    fn pixel_lengths() {
        assert_eq!(pixel_length("1"), Some(1.0));
        assert_eq!(pixel_length(" 1px "), Some(1.0));
        assert_eq!(pixel_length("0"), Some(0.0));
        assert_eq!(pixel_length("1px !important"), Some(1.0));
        assert_eq!(pixel_length("100%"), None);
        assert_eq!(pixel_length("2em"), None);
        assert_eq!(pixel_length("auto"), None);
        assert_eq!(pixel_length(""), None);
    }
}
