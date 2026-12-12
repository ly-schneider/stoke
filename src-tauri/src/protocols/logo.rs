//! Sender logos: the site icon of the sender's domain, fetched once and kept on disk. A 404
//! tells the UI to show initials instead.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use percent_encoding::percent_decode_str;
use tauri::http::{Response, StatusCode};
use url::{Host, Url};

use super::{Fetchers, image, lock, status};
use crate::net::{self, Refusal, is_local_name};

/// How long a domain without a usable icon is left alone.
const MISSING_FOR: Duration = Duration::from_secs(7 * 24 * 3600);
/// How long to wait after a network failure (offline, timeout) before trying again.
const RETRY_AFTER: Duration = Duration::from_secs(10 * 60);
const MAX_CANDIDATES: usize = 5;
const MIN_SIDE: usize = 16;
const CACHE: &str = "private, max-age=86400";
/// Reserved names that never resolve (RFC 2606, RFC 6761).
const RESERVED_TLDS: &[&str] = &["example", "test", "invalid", "localhost", "local", "onion"];

/// A public DNS name (punycode), not an IP address and not a reserved or local name.
pub fn is_valid_logo_domain(domain: &str) -> bool {
    let labels: Vec<&str> = domain.split('.').collect();
    domain.len() <= 253
        && labels.len() >= 2
        && !is_local_name(domain)
        && !labels.last().is_some_and(|tld| {
            RESERVED_TLDS.contains(tld) || tld.chars().all(|c| c.is_ascii_digit())
        })
        && labels.iter().all(|l| {
            !l.is_empty()
                && l.len() <= 63
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        })
}

/// The punycode host for a path segment like `galaxus.ch` or `b%C3%BCro.ch`.
pub fn normalize_domain(raw: &str) -> Option<String> {
    let decoded = percent_decode_str(raw).decode_utf8().ok()?;
    let decoded = decoded.trim().trim_end_matches('.');
    if decoded.is_empty() || decoded.contains(['/', '?', '#', '@', ':', '\\']) {
        return None;
    }
    let url = Url::parse(&format!("https://{decoded}/")).ok()?;
    let Some(Host::Domain(host)) = url.host() else {
        return None;
    };
    let host = host.to_ascii_lowercase();
    is_valid_logo_domain(&host).then_some(host)
}

fn files(dir: &Path, domain: &str) -> (PathBuf, PathBuf) {
    (
        dir.join(format!("{domain}.img")),
        dir.join(format!("{domain}.none")),
    )
}

enum Cached {
    Logo(&'static str, Vec<u8>),
    Missing,
}

async fn cached(dir: &Path, domain: &str) -> Option<Cached> {
    let (file, missing) = files(dir, domain);
    if let Ok(bytes) = tokio::fs::read(&file).await
        && let Ok(info) = net::validate_image(&bytes, None)
    {
        return Some(Cached::Logo(info.mime, bytes));
    }
    let fresh_marker = tokio::fs::metadata(&missing)
        .await
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| SystemTime::now().duration_since(t).ok())
        .is_some_and(|age| age < MISSING_FOR);
    fresh_marker.then_some(Cached::Missing)
}

fn respond(c: Cached) -> Response<Vec<u8>> {
    match c {
        Cached::Logo(mime, bytes) => image(mime, bytes, CACHE),
        Cached::Missing => status(StatusCode::NOT_FOUND),
    }
}

pub async fn serve(dir: &Path, f: &Fetchers, raw: &str) -> Response<Vec<u8>> {
    let Some(domain) = normalize_domain(raw) else {
        return status(StatusCode::NOT_FOUND);
    };
    if let Some(c) = cached(dir, &domain).await {
        return respond(c);
    }
    if lock(&f.logo_retry)
        .get(&domain)
        .is_some_and(|t| Instant::now() < *t)
    {
        return status(StatusCode::NOT_FOUND);
    }
    // Every list row asks for its logo at once; only the first request fetches.
    let domain_lock = Arc::clone(lock(&f.logo_locks).entry(domain.clone()).or_default());
    let _guard = domain_lock.lock().await;
    if let Some(c) = cached(dir, &domain).await {
        return respond(c);
    }
    let Ok(_slot) = f.logo_slots.acquire().await else {
        return status(StatusCode::SERVICE_UNAVAILABLE);
    };
    let (file, missing) = files(dir, &domain);
    match find_logo(&f.logos, &domain).await {
        Ok(Some((mime, bytes))) => {
            let tmp = file.with_extension("tmp");
            if tokio::fs::write(&tmp, &bytes).await.is_ok() {
                let _ = tokio::fs::rename(&tmp, &file).await;
            }
            image(mime, bytes, CACHE)
        }
        Ok(None) => {
            let _ = tokio::fs::write(&missing, b"").await;
            status(StatusCode::NOT_FOUND)
        }
        Err(()) => {
            lock(&f.logo_retry).insert(domain, Instant::now() + RETRY_AFTER);
            status(StatusCode::NOT_FOUND)
        }
    }
}

/// Tries the icons the home page declares, then the conventional paths. `Err` means the site
/// was unreachable, so the answer should not be remembered for long.
async fn find_logo(
    client: &reqwest::Client,
    domain: &str,
) -> Result<Option<(&'static str, Vec<u8>)>, ()> {
    let home = Url::parse(&format!("https://{domain}/")).map_err(|_| ())?;
    let mut candidates = match net::fetch(client, &home, net::PAGE_MAX_BYTES, "text/html").await {
        Ok(page) => {
            let html = String::from_utf8_lossy(&page.bytes);
            icon_candidates(&html, &page.final_url)
        }
        Err(Refusal::Network | Refusal::Timeout) => return Err(()),
        Err(_) => Vec::new(),
    };
    for path in ["/apple-touch-icon.png", "/favicon.ico"] {
        if let Ok(u) = home.join(path) {
            candidates.push(u);
        }
    }
    let mut seen = std::collections::HashSet::new();
    for url in candidates
        .into_iter()
        .filter(|u| seen.insert(u.to_string()))
        .take(MAX_CANDIDATES)
    {
        let Ok(fetched) = net::fetch(client, &url, net::LOGO_MAX_BYTES, "image/*").await else {
            continue;
        };
        if let Ok(info) = net::validate_image(&fetched.bytes, fetched.content_type.as_deref())
            && info.width >= MIN_SIDE
            && info.height >= MIN_SIDE
        {
            return Ok(Some((info.mime, fetched.bytes)));
        }
    }
    Ok(None)
}

/// Icon URLs from `<link rel="…icon…">` tags, best first: Apple touch icons, then the largest
/// declared size. SVG and mask icons are skipped (they cannot be checked as raster images).
pub fn icon_candidates(html: &str, base: &Url) -> Vec<Url> {
    let lower = html.to_ascii_lowercase();
    let mut found: Vec<(u32, Url)> = Vec::new();
    let mut rest = 0;
    while let Some(start) = lower[rest..].find("<link") {
        let start = rest + start;
        let end = lower[start..].find('>').map_or(lower.len(), |e| start + e);
        let attrs = parse_attrs(&html[start + 5..end]);
        rest = end;
        let get = |name: &str| {
            attrs
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.as_str())
        };
        let rel = get("rel").unwrap_or("").to_ascii_lowercase();
        let tokens: Vec<&str> = rel.split_whitespace().collect();
        let touch = tokens.iter().any(|t| t.starts_with("apple-touch-icon"));
        if !touch && !tokens.contains(&"icon") {
            continue;
        }
        let Some(href) = get("href") else { continue };
        let svg = get("type").is_some_and(|t| t.contains("svg"))
            || href
                .to_ascii_lowercase()
                .split(['?', '#'])
                .next()
                .is_some_and(|p| p.ends_with(".svg"));
        if svg {
            continue;
        }
        let Ok(url) = base.join(href.trim()) else {
            continue;
        };
        if !matches!(url.scheme(), "http" | "https") {
            continue;
        }
        let size = get("sizes")
            .and_then(|s| {
                s.split_whitespace()
                    .filter_map(|d| d.split(['x', 'X']).next()?.parse::<u32>().ok())
                    .max()
            })
            .unwrap_or(if touch { 180 } else { 32 });
        found.push((if touch { 10_000 + size } else { size }, url));
    }
    found.sort_by_key(|a| std::cmp::Reverse(a.0));
    found.into_iter().map(|(_, u)| u).collect()
}

/// Attributes of one tag body (`rel="icon" href=/x.png`). Not a full HTML parser; enough for
/// link tags in a page head.
fn parse_attrs(tag: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut chars = tag.char_indices().peekable();
    while let Some(&(i, c)) = chars.peek() {
        if c.is_whitespace() || c == '/' {
            chars.next();
            continue;
        }
        let name_start = i;
        while chars
            .peek()
            .is_some_and(|&(_, c)| !c.is_whitespace() && c != '=' && c != '/')
        {
            chars.next();
        }
        let name_end = chars.peek().map_or(tag.len(), |&(j, _)| j);
        let name = tag[name_start..name_end].to_ascii_lowercase();
        while chars.peek().is_some_and(|&(_, c)| c.is_whitespace()) {
            chars.next();
        }
        let mut value = String::new();
        if chars.peek().is_some_and(|&(_, c)| c == '=') {
            chars.next();
            while chars.peek().is_some_and(|&(_, c)| c.is_whitespace()) {
                chars.next();
            }
            match chars.peek().map(|&(_, c)| c) {
                Some(q @ ('"' | '\'')) => {
                    chars.next();
                    for (_, c) in chars.by_ref() {
                        if c == q {
                            break;
                        }
                        value.push(c);
                    }
                }
                _ => {
                    while let Some(&(_, c)) = chars.peek() {
                        if c.is_whitespace() {
                            break;
                        }
                        value.push(c);
                        chars.next();
                    }
                }
            }
        }
        if !name.is_empty() {
            out.push((name, value));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domains_are_validated_and_normalised() {
        assert_eq!(
            normalize_domain("galaxus.ch").as_deref(),
            Some("galaxus.ch")
        );
        assert_eq!(
            normalize_domain("GitHub.com").as_deref(),
            Some("github.com")
        );
        assert_eq!(
            normalize_domain("b%C3%BCro.ch").as_deref(),
            Some("xn--bro-hoa.ch")
        );
        for bad in [
            "localhost",
            "intranet",
            "printer.local",
            "127.0.0.1",
            "10.0.0.1",
            "%5B%3A%3A1%5D",
            "atelier-nord.example",
            "a.test",
            "example.com%2F..%2Fetc",
            "evil.com:8080",
            "user@evil.com",
            "",
            "..",
        ] {
            assert_eq!(normalize_domain(bad), None, "{bad}");
        }
    }

    #[test]
    fn icon_links_are_ranked() {
        let base = Url::parse("https://www.example.com/de/").unwrap();
        let html = r##"<html><head>
            <link rel="stylesheet" href="/app.css">
            <LINK REL="icon" type="image/png" sizes="32x32" href="/favicon-32.png">
            <link rel=icon sizes="192x192" href="icons/192.png">
            <link rel="mask-icon" href="/mask.svg" color="#000">
            <link rel="icon" type="image/svg+xml" href="/icon.svg">
            <link rel="apple-touch-icon" href="https://cdn.example.com/touch.png">
            <link rel="shortcut icon" href="javascript:alert(1)">
        </head></html>"##;
        let urls: Vec<String> = icon_candidates(html, &base)
            .into_iter()
            .map(String::from)
            .collect();
        assert_eq!(
            urls,
            vec![
                "https://cdn.example.com/touch.png",
                "https://www.example.com/de/icons/192.png",
                "https://www.example.com/favicon-32.png",
            ]
        );
    }

    #[tokio::test]
    async fn cached_logo_and_missing_marker_are_served_without_network() {
        let dir = tempfile::tempdir().unwrap();
        let f = Fetchers::new().unwrap();
        let (file, missing) = files(dir.path(), "galaxus.ch");
        std::fs::write(&file, crate::demo::solid_png(64, 64, [10, 20, 30])).unwrap();
        let resp = serve(dir.path(), &f, "galaxus.ch").await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers()[tauri::http::header::CONTENT_TYPE],
            "image/png"
        );

        std::fs::write(&missing, b"").unwrap();
        std::fs::remove_file(&file).unwrap();
        assert_eq!(
            serve(dir.path(), &f, "galaxus.ch").await.status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            serve(dir.path(), &f, "localhost").await.status(),
            StatusCode::NOT_FOUND
        );
    }
}
