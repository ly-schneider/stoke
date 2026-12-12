use std::sync::Arc;

use tauri::http::{Response, StatusCode};
use url::Url;

use super::{Fetchers, image, lock, status};
use crate::core::Core;
use crate::net::{self, Refusal};

const ACCEPT: &str = "image/avif,image/webp,image/png,image/jpeg,image/gif;q=0.9,image/*;q=0.8";

pub async fn serve(core: &Core, f: &Fetchers, token: &str) -> Response<Vec<u8>> {
    let Some(url) = core.images.resolve(token) else {
        return status(StatusCode::NOT_FOUND);
    };
    if let Some((mime, bytes)) = lock(&f.image_cache).get(token) {
        return image(mime, bytes.as_ref().clone(), "private, max-age=3600");
    }
    let Ok(url) = Url::parse(&url) else {
        return status(StatusCode::NOT_FOUND);
    };
    let Ok(_slot) = f.image_slots.acquire().await else {
        return status(StatusCode::SERVICE_UNAVAILABLE);
    };
    match fetch_image(&f.images, &url).await {
        Ok((mime, bytes)) => {
            let bytes = Arc::new(bytes);
            lock(&f.image_cache).put(token.to_owned(), mime, Arc::clone(&bytes));
            image(mime, Arc::unwrap_or_clone(bytes), "private, max-age=3600")
        }
        Err(refusal) => {
            tracing::debug!(host = url.host_str(), %refusal, "remote image refused");
            status(refusal_status(refusal))
        }
    }
}

/// Fetches and checks one remote image: guarded request, size limit, real raster image, not
/// a tracking pixel.
pub async fn fetch_image(
    client: &reqwest::Client,
    url: &Url,
) -> Result<(&'static str, Vec<u8>), Refusal> {
    let fetched = net::fetch(client, url, net::IMAGE_MAX_BYTES, ACCEPT).await?;
    let info = net::validate_image(&fetched.bytes, fetched.content_type.as_deref())?;
    if net::is_tracking_pixel(&info) {
        return Err(Refusal::TrackingPixel);
    }
    Ok((info.mime, fetched.bytes))
}

fn refusal_status(refusal: Refusal) -> StatusCode {
    match refusal {
        Refusal::BadUrl | Refusal::Status(404) => StatusCode::NOT_FOUND,
        Refusal::Blocklisted
        | Refusal::PrivateAddress
        | Refusal::NotImage
        | Refusal::TrackingPixel => StatusCode::FORBIDDEN,
        Refusal::TooLarge => StatusCode::PAYLOAD_TOO_LARGE,
        Refusal::Timeout => StatusCode::GATEWAY_TIMEOUT,
        Refusal::Status(_) | Refusal::Network => StatusCode::BAD_GATEWAY,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TestApp;

    #[tokio::test]
    async fn unknown_tokens_and_unregistrable_urls_get_nothing() {
        let app = TestApp::new();
        let f = Fetchers::new().unwrap();
        let resp = serve(&app.core, &f, "0123456789abcdef0123456789abcdef").await;
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
        for url in [
            "http://127.0.0.1/a.png",
            "http://192.168.1.1/router.png",
            "http://localhost:1420/x.png",
            "https://awstrack.me/I0/open.gif",
            "file:///etc/passwd",
        ] {
            assert!(app.core.images.register(url).is_none(), "{url}");
        }
    }

    #[test]
    fn tokens_are_stable_and_opaque() {
        let app = TestApp::new();
        let url = "https://cdn.example.com/hero.jpg?w=600";
        let t1 = app.core.images.register(url).unwrap();
        let t2 = app.core.images.register(url).unwrap();
        assert_eq!(t1, t2);
        assert_eq!(t1.len(), 32);
        assert!(!t1.contains("example"));
        assert_eq!(app.core.images.resolve(&t1).as_deref(), Some(url));
        assert_ne!(
            app.core
                .images
                .register("https://cdn.example.com/other.jpg")
                .unwrap(),
            t1
        );
    }

    /// Needs the network: `cargo test -p stoke-app -- --ignored live_`.
    #[tokio::test]
    #[ignore]
    async fn live_remote_image_through_redirect() {
        let client = net::client(net::IMAGE_TIMEOUT).unwrap();
        let url = Url::parse("https://picsum.photos/seed/stoke-alpina/600/240").unwrap();
        let (mime, bytes) = fetch_image(&client, &url).await.unwrap();
        assert!(mime.starts_with("image/"));
        assert!(bytes.len() > 1000);
    }

    #[test]
    fn refusals_map_to_http_status() {
        assert_eq!(
            refusal_status(Refusal::PrivateAddress),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            refusal_status(Refusal::TrackingPixel),
            StatusCode::FORBIDDEN
        );
        assert_eq!(refusal_status(Refusal::NotImage), StatusCode::FORBIDDEN);
        assert_eq!(
            refusal_status(Refusal::TooLarge),
            StatusCode::PAYLOAD_TOO_LARGE
        );
    }
}
