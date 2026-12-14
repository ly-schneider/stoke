//! Outgoing HTTP for remote images, sender logos and one-click unsubscribe.
//!
//! Every request goes through [`check_url`] (also on each redirect) and a resolver that drops
//! loopback, private and other non-public addresses, so mail content can never make the app
//! talk to the local machine or the local network. No cookies, no referrer, no proxy.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::header::{ACCEPT, CONTENT_TYPE};
use reqwest::{Client, redirect};
use stoke_privacy::{OneClickRequest, is_blocked_host};
use url::{Host, Url};

pub const IMAGE_MAX_BYTES: usize = 8 * 1024 * 1024;
pub const IMAGE_MAX_DIMENSION: usize = 16_384;
pub const IMAGE_MAX_PIXELS: usize = 32_000_000;
pub const LOGO_MAX_BYTES: usize = 1024 * 1024;
pub const PAGE_MAX_BYTES: usize = 512 * 1024;
pub const IMAGE_TIMEOUT: Duration = Duration::from_secs(10);
pub const LOGO_TIMEOUT: Duration = Duration::from_secs(8);
pub const UNSUBSCRIBE_TIMEOUT: Duration = Duration::from_secs(10);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_REDIRECTS: usize = 4;
/// A plain Safari string: identifies nothing about the user and keeps image CDNs that refuse
/// unknown clients working.
const USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 \
     (KHTML, like Gecko) Version/18.0 Safari/605.1.15";

/// Why a request was not made or its response not used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    #[error("not an http(s) URL")]
    BadUrl,
    #[error("blocklisted host")]
    Blocklisted,
    #[error("local or private address")]
    PrivateAddress,
    #[error("response too large")]
    TooLarge,
    #[error("not an image")]
    NotImage,
    #[error("tracking pixel")]
    TrackingPixel,
    #[error("upstream status {0}")]
    Status(u16),
    #[error("timeout")]
    Timeout,
    #[error("network error")]
    Network,
}

/// Names that resolve inside the local network. Single-label names do too (search domains).
pub fn is_local_name(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    !host.contains('.')
        || host == "localhost"
        || [
            ".localhost",
            ".local",
            ".internal",
            ".lan",
            ".home.arpa",
            ".intranet",
        ]
        .iter()
        .any(|suffix| host.ends_with(suffix))
}

/// True for addresses on the public internet.
pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_v4(v4),
        IpAddr::V6(v6) => is_public_v6(v6),
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_multicast()
        || ip.is_documentation()
        || a == 0
        || (a == 100 && (64..=127).contains(&b))
        || (a == 192 && b == 0 && c == 0)
        || (a == 198 && (b == 18 || b == 19))
        || a >= 240)
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_public_v4(v4);
    }
    let s = ip.segments();
    let embedded =
        |hi: u16, lo: u16| Ipv4Addr::new((hi >> 8) as u8, hi as u8, (lo >> 8) as u8, lo as u8);
    // NAT64 and 6to4 carry an IPv4 address that the gateway will connect to.
    if s[0] == 0x64 && s[1] == 0xff9b && s[2..6] == [0, 0, 0, 0] {
        return is_public_v4(embedded(s[6], s[7]));
    }
    if s[0] == 0x2002 {
        return is_public_v4(embedded(s[1], s[2]));
    }
    !(ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_multicast()
        || s[0..6] == [0, 0, 0, 0, 0, 0]
        || (s[0] & 0xfe00) == 0xfc00
        || (s[0] & 0xffc0) == 0xfe80
        || (s[0] & 0xffc0) == 0xfec0
        || (s[0] == 0x2001 && s[1] == 0x0db8)
        || (s[0] == 0x2001 && s[1] == 0))
}

/// Checks a URL before any request (and every redirect): http or https, no credentials, a
/// public host that is not on the tracker blocklist.
pub fn check_url(url: &Url) -> Result<(), Refusal> {
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(Refusal::BadUrl);
    }
    match url.host() {
        None => Err(Refusal::BadUrl),
        Some(Host::Domain(domain)) => {
            if is_local_name(domain) {
                Err(Refusal::PrivateAddress)
            } else if is_blocked_host(domain) {
                Err(Refusal::Blocklisted)
            } else {
                Ok(())
            }
        }
        Some(Host::Ipv4(ip)) if is_public_v4(ip) => Ok(()),
        Some(Host::Ipv6(ip)) if is_public_v6(ip) => Ok(()),
        Some(_) => Err(Refusal::PrivateAddress),
    }
}

/// Resolves through the system and keeps only public addresses. reqwest connects to exactly
/// these, so a name that later re-resolves to a private address (DNS rebinding) cannot slip
/// through.
struct PublicResolver;

#[derive(Debug, thiserror::Error)]
#[error("refused to resolve {0}")]
struct ResolveRefused(String);

impl Resolve for PublicResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_owned();
        Box::pin(async move {
            if is_local_name(&host) || is_blocked_host(&host) {
                return Err(Box::new(ResolveRefused(host)) as _);
            }
            let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), 0))
                .await?
                .filter(|a| is_public_ip(a.ip()))
                .collect();
            if addrs.is_empty() {
                return Err(Box::new(ResolveRefused(host)) as _);
            }
            Ok(Box::new(addrs.into_iter()) as Addrs)
        })
    }
}

pub fn client(timeout: Duration) -> Result<Client, reqwest::Error> {
    let policy = redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= MAX_REDIRECTS {
            attempt.error("too many redirects")
        } else if let Err(refusal) = check_url(attempt.url()) {
            attempt.error(refusal)
        } else {
            attempt.follow()
        }
    });
    Client::builder()
        .dns_resolver(Arc::new(PublicResolver))
        .redirect(policy)
        .referer(false)
        .no_proxy()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(timeout)
        .user_agent(USER_AGENT)
        .build()
}

fn classify(e: &reqwest::Error) -> Refusal {
    if e.is_timeout() {
        Refusal::Timeout
    } else {
        Refusal::Network
    }
}

pub struct Fetched {
    pub bytes: Vec<u8>,
    /// Lower-case essence of the `Content-Type` header, without parameters.
    pub content_type: Option<String>,
    pub final_url: Url,
}

/// GET with a hard size limit, read in chunks so an endless body is cut off early.
pub async fn fetch(
    client: &Client,
    url: &Url,
    max_bytes: usize,
    accept: &str,
) -> Result<Fetched, Refusal> {
    check_url(url)?;
    let mut resp = client
        .get(url.clone())
        .header(ACCEPT, accept)
        .send()
        .await
        .map_err(|e| classify(&e))?;
    if !resp.status().is_success() {
        return Err(Refusal::Status(resp.status().as_u16()));
    }
    if resp.content_length().is_some_and(|n| n > max_bytes as u64) {
        return Err(Refusal::TooLarge);
    }
    let content_type = resp
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|v| {
            v.split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase()
        });
    let final_url = resp.url().clone();
    let mut bytes = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| classify(&e))? {
        if bytes.len() + chunk.len() > max_bytes {
            return Err(Refusal::TooLarge);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(Fetched {
        bytes,
        content_type,
        final_url,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageInfo {
    pub mime: &'static str,
    pub width: usize,
    pub height: usize,
}

/// Accepts raster images only, judged by their bytes; the header may say `image/*` or a
/// generic binary type but nothing else. SVG is refused: it is a document, not a picture.
pub fn validate_image(bytes: &[u8], content_type: Option<&str>) -> Result<ImageInfo, Refusal> {
    if let Some(ct) = content_type
        && (ct.contains("svg")
            || !(ct.starts_with("image/")
                || ct == "application/octet-stream"
                || ct == "binary/octet-stream"))
    {
        return Err(Refusal::NotImage);
    }
    use imagesize::ImageType;
    let mime = match imagesize::image_type(bytes).map_err(|_| Refusal::NotImage)? {
        ImageType::Png => "image/png",
        ImageType::Jpeg => "image/jpeg",
        ImageType::Gif => "image/gif",
        ImageType::Webp => "image/webp",
        ImageType::Bmp => "image/bmp",
        ImageType::Ico => "image/x-icon",
        ImageType::Heif(imagesize::Compression::Av1) => "image/avif",
        ImageType::Heif(_) => "image/heic",
        _ => return Err(Refusal::NotImage),
    };
    let size = imagesize::blob_size(bytes).map_err(|_| Refusal::NotImage)?;
    if size.width == 0
        || size.height == 0
        || size.width > IMAGE_MAX_DIMENSION
        || size.height > IMAGE_MAX_DIMENSION
        || size
            .width
            .checked_mul(size.height)
            .is_none_or(|pixels| pixels > IMAGE_MAX_PIXELS)
    {
        return Err(Refusal::TooLarge);
    }
    Ok(ImageInfo {
        mime,
        width: size.width,
        height: size.height,
    })
}

/// 1x1 and 2x2 images are what open trackers load; they never carry content.
pub fn is_tracking_pixel(info: &ImageInfo) -> bool {
    info.width <= 2 && info.height <= 2
}

/// Sends an RFC 8058 one-click unsubscribe exactly as specified: HTTPS POST, the fixed body,
/// no cookies, no referrer. Success is any 2xx answer.
pub async fn one_click_unsubscribe(
    client: &Client,
    request: &OneClickRequest,
) -> Result<(), Refusal> {
    let url = Url::parse(&request.url).map_err(|_| Refusal::BadUrl)?;
    if url.scheme() != "https" {
        return Err(Refusal::BadUrl);
    }
    check_url(&url)?;
    let mut builder = client.post(url).body(request.body.clone());
    for (name, value) in &request.headers {
        builder = builder.header(name.as_str(), value.as_str());
    }
    let resp = builder.send().await.map_err(|e| classify(&e))?;
    if resp.status().is_success() {
        Ok(())
    } else {
        Err(Refusal::Status(resp.status().as_u16()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn private_and_special_addresses_are_refused() {
        for ip in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.10",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "255.255.255.255",
            "224.0.0.1",
            "192.0.2.5",
            "198.18.0.1",
            "::1",
            "::",
            "fe80::1",
            "fd00::1",
            "fc00::1",
            "ff02::1",
            "::ffff:127.0.0.1",
            "::ffff:192.168.0.1",
            "64:ff9b::a00:1",
            "2002:c0a8:0101::1",
            "2001:db8::1",
        ] {
            assert!(!is_public_ip(ip.parse().unwrap()), "{ip} must be refused");
        }
        for ip in [
            "93.184.215.14",
            "1.1.1.1",
            "2606:4700:4700::1111",
            "::ffff:8.8.8.8",
        ] {
            assert!(is_public_ip(ip.parse().unwrap()), "{ip} is public");
        }
    }

    #[test]
    fn check_url_refuses_local_blocklisted_and_odd_urls() {
        assert_eq!(check_url(&url("https://cdn.example.com/a.png")), Ok(()));
        assert_eq!(check_url(&url("http://93.184.215.14/a.png")), Ok(()));
        for (u, why) in [
            ("http://localhost:1420/", Refusal::PrivateAddress),
            ("http://printer.local/x.png", Refusal::PrivateAddress),
            ("http://intranet/x.png", Refusal::PrivateAddress),
            ("http://127.0.0.1/x.png", Refusal::PrivateAddress),
            ("http://0x7f000001/x.png", Refusal::PrivateAddress),
            ("http://127.1/x.png", Refusal::PrivateAddress),
            ("http://[::1]/x.png", Refusal::PrivateAddress),
            (
                "http://169.254.169.254/latest/meta-data",
                Refusal::PrivateAddress,
            ),
            ("https://awstrack.me/I0/open.gif", Refusal::Blocklisted),
            (
                "https://www.google-analytics.com/collect?v=1",
                Refusal::Blocklisted,
            ),
            ("file:///etc/passwd", Refusal::BadUrl),
            ("data:image/png;base64,AAAA", Refusal::BadUrl),
            ("ftp://example.com/a.png", Refusal::BadUrl),
            ("https://user:pw@example.com/a.png", Refusal::BadUrl),
        ] {
            assert_eq!(check_url(&url(u)), Err(why), "{u}");
        }
    }

    pub(crate) fn png(width: u32, height: u32) -> Vec<u8> {
        crate::demo::solid_png(width, height, [200, 80, 40])
    }

    fn png_with_header_dimensions(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = png(1, 1);
        bytes[16..20].copy_from_slice(&width.to_be_bytes());
        bytes[20..24].copy_from_slice(&height.to_be_bytes());
        bytes
    }

    #[test]
    fn images_are_judged_by_their_bytes() {
        let ok = validate_image(&png(40, 20), Some("image/png")).unwrap();
        assert_eq!((ok.mime, ok.width, ok.height), ("image/png", 40, 20));
        assert!(validate_image(&png(40, 20), Some("application/octet-stream")).is_ok());
        assert!(validate_image(&png(40, 20), None).is_ok());
        assert_eq!(
            validate_image(&png(40, 20), Some("text/html")),
            Err(Refusal::NotImage)
        );
        assert_eq!(
            validate_image(b"<html><body>hi</body></html>", Some("image/png")),
            Err(Refusal::NotImage)
        );
        assert_eq!(
            validate_image(
                br#"<svg xmlns="http://www.w3.org/2000/svg"></svg>"#,
                Some("image/svg+xml")
            ),
            Err(Refusal::NotImage)
        );
        let pixel = validate_image(&png(1, 1), Some("image/png")).unwrap();
        assert!(is_tracking_pixel(&pixel));
        assert!(!is_tracking_pixel(&ok));
    }

    #[test]
    fn image_dimensions_and_pixel_area_are_bounded_from_headers() {
        let ordinary = png_with_header_dimensions(IMAGE_MAX_DIMENSION as u32, 1);
        let info = validate_image(&ordinary, Some("image/png")).unwrap();
        assert_eq!(info.width, IMAGE_MAX_DIMENSION);

        let too_wide = png_with_header_dimensions(IMAGE_MAX_DIMENSION as u32 + 1, 1);
        assert_eq!(
            validate_image(&too_wide, Some("image/png")),
            Err(Refusal::TooLarge)
        );

        let area_limit = png_with_header_dimensions(4_000, 8_000);
        assert!(validate_image(&area_limit, Some("image/png")).is_ok());

        let too_many_pixels = png_with_header_dimensions(4_001, 8_000);
        assert_eq!(
            validate_image(&too_many_pixels, Some("image/png")),
            Err(Refusal::TooLarge)
        );

        for dimensions in [(0, 1), (1, 0)] {
            let malformed = png_with_header_dimensions(dimensions.0, dimensions.1);
            assert_eq!(
                validate_image(&malformed, Some("image/png")),
                Err(Refusal::TooLarge)
            );
        }
    }

    #[tokio::test]
    async fn fetch_refuses_before_connecting() {
        let client = client(IMAGE_TIMEOUT).unwrap();
        for u in [
            "http://127.0.0.1:9/x.png",
            "http://localhost/x.png",
            "https://awstrack.me/x",
        ] {
            assert!(fetch(&client, &url(u), 10, "*/*").await.is_err(), "{u}");
        }
    }

    #[tokio::test]
    async fn resolver_drops_private_answers() {
        let r = PublicResolver;
        assert!(r.resolve("localhost".parse().unwrap()).await.is_err());
        assert!(r.resolve("awstrack.me".parse().unwrap()).await.is_err());
    }
}
