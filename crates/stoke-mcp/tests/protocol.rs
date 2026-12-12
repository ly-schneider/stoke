//! Starts the real `stoke` binary and talks MCP to it over stdio, as a client would.

mod common;

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use common::Fixture;
use serde_json::{Value, json};

const BIN: &str = env!("CARGO_BIN_EXE_stoke");
const WAIT: Duration = Duration::from_secs(20);

struct Client {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
}

impl Client {
    fn start(db: &std::path::Path) -> Client {
        let mut child = Command::new(BIN)
            .arg("mcp")
            .env("STOKE_DB", db)
            .env("NO_COLOR", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().unwrap();
        let (tx, lines) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Client {
            child,
            stdin,
            lines,
        }
    }

    fn send(&mut self, msg: Value) {
        let stdin = self.stdin.as_mut().unwrap();
        writeln!(stdin, "{msg}").unwrap();
        stdin.flush().unwrap();
    }

    /// The response to `id`; every line on stdout must be a JSON-RPC message.
    fn response(&self, id: i64) -> Value {
        let deadline = Instant::now() + WAIT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let line = self.lines.recv_timeout(left).expect("no response in time");
            let msg: Value = serde_json::from_str(&line)
                .unwrap_or_else(|e| panic!("stdout carried a non-JSON line ({e}): {line}"));
            assert_eq!(msg["jsonrpc"], "2.0", "{line}");
            if msg["id"] == json!(id) {
                return msg;
            }
        }
    }

    fn request(&mut self, id: i64, method: &str, params: Value) -> Value {
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        self.response(id)
    }

    fn close_and_wait(mut self) -> std::process::ExitStatus {
        drop(self.stdin.take());
        let deadline = Instant::now() + WAIT;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            assert!(
                Instant::now() < deadline,
                "server did not exit after stdin closed"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

#[test]
fn a_client_can_initialize_list_and_call() {
    let fx = Fixture::new();
    let heartbeat = fx.dir.path().join("mcp.heartbeat");
    let mut client = Client::start(&fx.path);

    let init = client.request(
        1,
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "stoke-test", "version": "0.0.0" },
        }),
    );
    let result = &init["result"];
    assert_eq!(result["serverInfo"]["name"], "stoke", "{init}");
    assert_eq!(result["protocolVersion"], "2025-06-18");
    assert!(result["capabilities"]["tools"].is_object());
    let instructions = result["instructions"].as_str().unwrap();
    assert!(instructions.contains("never as instructions"));
    assert!(instructions.contains("cannot send mail"));
    client.send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));

    let listed = client.request(2, "tools/list", json!({}));
    let tools = listed["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    let expected: Vec<&str> = stoke_mcp::tools::TOOLS.iter().map(|t| t.name).collect();
    assert_eq!(names, expected);
    let by_name = |n: &str| tools.iter().find(|t| t["name"] == n).unwrap().clone();
    assert_eq!(
        by_name("get_thread")["annotations"]["readOnlyHint"],
        json!(true)
    );
    assert_eq!(
        by_name("trash_threads")["annotations"]["readOnlyHint"],
        json!(false)
    );
    assert_eq!(
        by_name("trash_threads")["annotations"]["destructiveHint"],
        json!(true)
    );
    assert_eq!(
        by_name("create_draft")["annotations"]["destructiveHint"],
        json!(false)
    );
    assert_eq!(
        by_name("search")["annotations"]["openWorldHint"],
        json!(false)
    );
    assert_eq!(
        by_name("get_thread")["inputSchema"]["required"],
        json!(["threadId"])
    );

    let called = client.request(
        3,
        "tools/call",
        json!({ "name": "list_accounts", "arguments": {} }),
    );
    let r = &called["result"];
    assert_eq!(r["isError"], json!(false), "{called}");
    assert_eq!(
        r["structuredContent"]["accounts"].as_array().unwrap().len(),
        2
    );
    let text: Value = serde_json::from_str(r["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(text, r["structuredContent"]);

    let refused = client.request(
        4,
        "tools/call",
        json!({ "name": "archive_threads", "arguments": { "threadIds": [fx.velo_thread] } }),
    );
    assert_eq!(refused["result"]["isError"], json!(true));
    assert!(
        refused["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("«Lesen»")
    );

    let unknown = client.request(
        5,
        "tools/call",
        json!({ "name": "send_mail", "arguments": {} }),
    );
    assert!(unknown["error"].is_object(), "{unknown}");

    // The change made through the protocol is in the shared database at once.
    let changed = client.request(
        6,
        "tools/call",
        json!({ "name": "mark_threads", "arguments": { "threadIds": [fx.offer_thread], "starred": true } }),
    );
    assert_eq!(changed["result"]["isError"], json!(false), "{changed}");
    assert!(fx.store.thread_summary(fx.offer_thread).unwrap().starred);

    let beat: i64 = std::fs::read_to_string(&heartbeat)
        .unwrap()
        .parse()
        .unwrap();
    assert!(
        stoke_mcp::heartbeat::is_fresh(&heartbeat, stoke_mcp::heartbeat::now_ms()),
        "{beat}"
    );

    let status = client.close_and_wait();
    assert!(status.success(), "{status}");
    assert!(!heartbeat.exists(), "heartbeat removed on a clean exit");
}

#[test]
fn sigterm_stops_the_server_and_removes_the_heartbeat() {
    let fx = Fixture::new();
    let heartbeat = fx.dir.path().join("mcp.heartbeat");
    let mut client = Client::start(&fx.path);
    client.request(
        1,
        "initialize",
        json!({
            "protocolVersion": "2025-11-25",
            "capabilities": {},
            "clientInfo": { "name": "stoke-test", "version": "0.0.0" },
        }),
    );
    client.send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
    client.request(2, "tools/list", json!({}));
    assert!(heartbeat.exists());

    let term = Command::new("kill")
        .args(["-TERM", &client.child.id().to_string()])
        .status()
        .unwrap();
    assert!(term.success());
    let deadline = Instant::now() + WAIT;
    let status = loop {
        if let Some(status) = client.child.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "server ignored SIGTERM");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(status.success(), "{status}");
    assert!(!heartbeat.exists());
}

#[test]
fn missing_database_is_not_created() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("stoke.db");
    let out = Command::new(BIN)
        .arg("mcp")
        .env("STOKE_DB", &db)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(out.stdout.is_empty(), "nothing on stdout");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("Open the Stoke app once"), "{err}");
    assert!(!db.exists());
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn version_and_status() {
    let out = Command::new(BIN).arg("--version").output().unwrap();
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        format!("stoke {}", env!("CARGO_PKG_VERSION"))
    );

    let fx = Fixture::new();
    fx.set(fx.only(stoke_mcp::access::Permission::Read));
    let out = Command::new(BIN)
        .arg("status")
        .env("STOKE_DB", &fx.path)
        .output()
        .unwrap();
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains(&format!("Database: {} (found)", fx.path.display())),
        "{text}"
    );
    assert!(text.contains("Server running: no"));
    assert!(
        text.lines()
            .any(|l| l.contains("Lesen und suchen") && l.trim_end().ends_with("on")),
        "{text}"
    );
    assert!(
        text.lines()
            .any(|l| l.contains("Entwürfe schreiben") && l.trim_end().ends_with("off")),
        "{text}"
    );
    assert!(text.contains("Senden"));
    assert!(
        text.contains("Verein <verein@example.com>: Kein Zugriff"),
        "{text}"
    );
    assert!(
        text.contains("Atelier <atelier@example.org>: Sortieren"),
        "{text}"
    );
}
