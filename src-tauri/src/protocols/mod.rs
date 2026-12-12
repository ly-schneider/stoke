//! The three custom protocols the webview loads images from. Nothing else in the webview may
//! touch the network (see the CSP in `tauri.conf.json`).
//!
//! - `stoke-remote://localhost/<token>`: a remote image of a message whose images the user
//!   allowed, fetched in Rust with the guards in `net`.
//! - `stoke-att://localhost/<attachment id>`: an inline image or attachment from the cache.
//! - `stoke-logo://localhost/<domain>`: a sender's site icon, fetched once and kept on disk.

mod att;
mod logo;
mod remote;

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use tauri::http::header::{
    CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_SECURITY_POLICY, CONTENT_TYPE, HeaderValue,
    X_CONTENT_TYPE_OPTIONS,
};
use tauri::http::{Request, Response, StatusCode};
use tauri::{Builder, Manager, Runtime, UriSchemeResponder};
use tokio::sync::Semaphore;

use crate::core::Core;
use crate::net;
use crate::render::{ATT_SCHEME, LOGO_SCHEME, REMOTE_SCHEME};

/// Network clients and limits shared by the protocol handlers.
pub struct Fetchers {
    images: reqwest::Client,
    logos: reqwest::Client,
    image_slots: Semaphore,
    logo_slots: Semaphore,
    image_cache: Mutex<ImageCache>,
    logo_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// Domains whose logo fetch failed for a network reason, with the time to retry.
    logo_retry: Mutex<HashMap<String, Instant>>,
}

impl Fetchers {
    pub fn new() -> Result<Self, reqwest::Error> {
        Ok(Fetchers {
            images: net::client(net::IMAGE_TIMEOUT)?,
            logos: net::client(net::LOGO_TIMEOUT)?,
            image_slots: Semaphore::new(6),
            logo_slots: Semaphore::new(4),
            image_cache: Mutex::default(),
            logo_locks: Mutex::default(),
            logo_retry: Mutex::default(),
        })
    }
}

/// Recently proxied images by token, so re-rendering a message does not refetch.
#[derive(Default)]
struct ImageCache {
    entries: HashMap<String, (&'static str, Arc<Vec<u8>>)>,
    order: VecDeque<String>,
    bytes: usize,
}

const IMAGE_CACHE_BYTES: usize = 48 * 1024 * 1024;

impl ImageCache {
    fn get(&self, token: &str) -> Option<(&'static str, Arc<Vec<u8>>)> {
        self.entries.get(token).cloned()
    }

    fn put(&mut self, token: String, mime: &'static str, bytes: Arc<Vec<u8>>) {
        if self.entries.contains_key(&token) || bytes.len() > IMAGE_CACHE_BYTES / 4 {
            return;
        }
        self.bytes += bytes.len();
        self.order.push_back(token.clone());
        self.entries.insert(token, (mime, bytes));
        while self.bytes > IMAGE_CACHE_BYTES {
            let Some(old) = self.order.pop_front() else {
                break;
            };
            if let Some((_, b)) = self.entries.remove(&old) {
                self.bytes -= b.len();
            }
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub(crate) fn status(code: StatusCode) -> Response<Vec<u8>> {
    let mut resp = Response::new(Vec::new());
    *resp.status_mut() = code;
    resp.headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

/// An image response. `mime` comes from sniffing the bytes, never from the sender.
pub(crate) fn image(mime: &'static str, body: Vec<u8>, cache: &'static str) -> Response<Vec<u8>> {
    let mut resp = Response::new(body);
    let h = resp.headers_mut();
    h.insert(CONTENT_TYPE, HeaderValue::from_static(mime));
    h.insert(CACHE_CONTROL, HeaderValue::from_static(cache));
    h.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    resp
}

/// Anything that is not a verified image is served as an inert download.
pub(crate) fn download(body: Vec<u8>) -> Response<Vec<u8>> {
    let mut resp = Response::new(body);
    let h = resp.headers_mut();
    h.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    h.insert(CONTENT_DISPOSITION, HeaderValue::from_static("attachment"));
    h.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(
        CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; sandbox"),
    );
    h.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

fn path_of(request: &Request<Vec<u8>>) -> String {
    request.uri().path().trim_start_matches('/').to_owned()
}

fn spawn_handler<R, F, Fut>(app: tauri::AppHandle<R>, responder: UriSchemeResponder, f: F)
where
    R: Runtime,
    F: FnOnce(Arc<Core>, Arc<Fetchers>) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = Response<Vec<u8>>> + Send + 'static,
{
    tauri::async_runtime::spawn(async move {
        let core = app.try_state::<Arc<Core>>().map(|s| Arc::clone(&s));
        let fetchers = app.try_state::<Arc<Fetchers>>().map(|s| Arc::clone(&s));
        let resp = match (core, fetchers) {
            (Some(core), Some(fetchers)) => f(core, fetchers).await,
            _ => status(StatusCode::SERVICE_UNAVAILABLE),
        };
        responder.respond(resp);
    });
}

pub fn register<R: Runtime>(builder: Builder<R>) -> Builder<R> {
    builder
        .register_asynchronous_uri_scheme_protocol(REMOTE_SCHEME, |ctx, request, responder| {
            let token = path_of(&request);
            spawn_handler(
                ctx.app_handle().clone(),
                responder,
                move |core, f| async move { remote::serve(&core, &f, &token).await },
            );
        })
        .register_asynchronous_uri_scheme_protocol(ATT_SCHEME, |ctx, request, responder| {
            let id = path_of(&request);
            spawn_handler(
                ctx.app_handle().clone(),
                responder,
                move |core, _| async move { att::serve(&core, &id).await },
            );
        })
        .register_asynchronous_uri_scheme_protocol(LOGO_SCHEME, |ctx, request, responder| {
            let domain = path_of(&request);
            spawn_handler(
                ctx.app_handle().clone(),
                responder,
                move |core, f| async move { logo::serve(&core.paths.logos(), &f, &domain).await },
            );
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_cache_evicts_oldest_beyond_budget() {
        let mut cache = ImageCache::default();
        let chunk = Arc::new(vec![0u8; IMAGE_CACHE_BYTES / 4]);
        for i in 0..6 {
            cache.put(format!("t{i}"), "image/png", Arc::clone(&chunk));
        }
        assert!(cache.bytes <= IMAGE_CACHE_BYTES);
        assert!(cache.get("t0").is_none());
        assert!(cache.get("t5").is_some());
    }

    #[test]
    fn downloads_are_inert() {
        let resp = download(b"<script>alert(1)</script>".to_vec());
        let h = resp.headers();
        assert_eq!(h[CONTENT_TYPE], "application/octet-stream");
        assert_eq!(h[CONTENT_DISPOSITION], "attachment");
        assert_eq!(h[X_CONTENT_TYPE_OPTIONS], "nosniff");
    }
}
