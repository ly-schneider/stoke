//! A tiny local HTTP server standing in for OpenRouter in tests. Runs on Tauri's global runtime
//! so blocking `Core` methods can call it.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[derive(Debug, Clone)]
pub struct Req {
    pub path: String,
    pub body: String,
}

#[derive(Debug, Clone)]
pub struct Resp {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl Resp {
    pub fn new(status: u16, body: impl Into<String>) -> Self {
        Resp {
            status,
            headers: Vec::new(),
            body: body.into(),
        }
    }

    pub fn header(mut self, k: &str, v: &str) -> Self {
        self.headers.push((k.into(), v.into()));
        self
    }
}

pub fn chat(content: &str) -> Resp {
    Resp::new(
        200,
        serde_json::json!({
            "choices": [{ "finish_reason": "stop", "message": { "role": "assistant", "content": content } }],
            "usage": { "prompt_tokens": 100, "completion_tokens": 9, "cost": 0.0004 }
        })
        .to_string(),
    )
}

pub fn classification(category: &str, important: bool) -> Resp {
    chat(&serde_json::json!({ "category": category, "important": important }).to_string())
}

pub fn key_ok() -> Resp {
    Resp::new(200, r#"{"data":{"limit_remaining":null}}"#)
}

type Handler = dyn Fn(&Req) -> Resp + Send + Sync;

pub struct FakeOpenRouter {
    pub url: String,
    requests: Arc<Mutex<Vec<Req>>>,
}

impl FakeOpenRouter {
    /// `handler` answers every request; paths are `/eu/...` and `/global/...`.
    pub fn start(handler: impl Fn(&Req) -> Resp + Send + Sync + 'static) -> FakeOpenRouter {
        let handler: Arc<Handler> = Arc::new(handler);
        let requests: Arc<Mutex<Vec<Req>>> = Arc::default();
        let log = Arc::clone(&requests);
        let listener = tauri::async_runtime::block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tauri::async_runtime::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let handler = Arc::clone(&handler);
                let log = Arc::clone(&log);
                tokio::spawn(async move {
                    let Some(req) = read_request(&mut sock).await else {
                        return;
                    };
                    log.lock().unwrap().push(req.clone());
                    let resp = handler(&req);
                    let mut out = format!(
                        "HTTP/1.1 {} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
                        resp.status,
                        resp.body.len()
                    );
                    for (k, v) in &resp.headers {
                        out.push_str(&format!("{k}: {v}\r\n"));
                    }
                    out.push_str("\r\n");
                    out.push_str(&resp.body);
                    let _ = sock.write_all(out.as_bytes()).await;
                    let _ = sock.shutdown().await;
                });
            }
        });
        FakeOpenRouter { url, requests }
    }

    pub fn requests(&self) -> Vec<Req> {
        self.requests.lock().unwrap().clone()
    }

    pub fn count(&self, path_end: &str) -> usize {
        self.requests()
            .iter()
            .filter(|r| r.path.ends_with(path_end))
            .count()
    }

    pub fn config(&self) -> crate::ai::AiConfig {
        crate::ai::AiConfig {
            endpoints: stoke_ai::Endpoints {
                eu: format!("{}/eu", self.url),
                global: format!("{}/global", self.url),
            },
            timeout: Duration::from_secs(5),
            retry_backoff: Duration::from_millis(10),
        }
    }
}

/// Endpoints nothing listens on: any request fails at once, none leaves the machine.
pub fn dead_config() -> crate::ai::AiConfig {
    crate::ai::AiConfig {
        endpoints: stoke_ai::Endpoints {
            eu: "http://127.0.0.1:9/eu".into(),
            global: "http://127.0.0.1:9/global".into(),
        },
        timeout: Duration::from_secs(2),
        retry_backoff: Duration::from_millis(10),
    }
}

async fn read_request(sock: &mut tokio::net::TcpStream) -> Option<Req> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        let n = sock.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break p + 4;
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let mut lines = head.lines();
    let path = lines.next()?.split_whitespace().nth(1)?.to_owned();
    let len = lines
        .filter_map(|l| l.split_once(':'))
        .find(|(k, _)| k.trim().eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.trim().parse::<usize>().ok())
        .unwrap_or(0);
    while buf.len() < head_end + len {
        let n = sock.read(&mut chunk).await.ok()?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    Some(Req {
        path,
        body: String::from_utf8_lossy(&buf[head_end..]).into_owned(),
    })
}
