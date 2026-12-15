use std::process::ExitCode;

use stoke_core::McpAccess;
use stoke_mcp::access::{ACCOUNTS_PLACE, Permission, SETTINGS_PLACE, access_label_de};
use stoke_mcp::heartbeat::{self, Heartbeat};
use stoke_mcp::{Service, open_store, paths, server};

const USAGE: &str = "\
Usage: stoke <command>

Commands:
  mcp        Run the MCP server on stdin/stdout.
  status     Show the database path and MCP permissions.
  --version  Print the version.

The database is ~/Library/Application Support/app.stokemail.desktop/stoke.db,
or the path in the STOKE_DB environment variable.

Add Stoke to an MCP client:
  codex mcp add stoke -- stoke mcp
  claude mcp add stoke -- stoke mcp";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("mcp") => mcp(),
        Some("status") => status(),
        Some("--version" | "-V" | "version") => {
            println!("stoke {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        None | Some("--help" | "-h" | "help") => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        Some(other) => {
            eprintln!("stoke: unknown command «{other}»\n\n{USAGE}");
            ExitCode::from(2)
        }
    }
}

/// stdout carries protocol frames only; everything else goes to stderr.
fn mcp() -> ExitCode {
    // MCP clients keep a server's stderr in log files; rmcp logs whole messages (mail text)
    // only at trace level, so stay at info.
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .with_target(false)
        .init();

    let started = paths::database_path().and_then(|db| {
        let store = open_store(&db)?;
        Ok((db, store))
    });
    let (db, store) = match started {
        Ok(v) => v,
        Err(e) => {
            eprintln!("stoke: {e}");
            return ExitCode::FAILURE;
        }
    };
    tracing::info!("serving {}", db.display());

    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("stoke: could not start: {e}");
            return ExitCode::FAILURE;
        }
    };
    let service = std::sync::Arc::new(Service::new(store));
    let heartbeat = Heartbeat::new(paths::heartbeat_path(&db));
    let result = runtime.block_on(server::run(service, heartbeat));
    // A read on stdin cannot be cancelled; do not wait for it.
    runtime.shutdown_background();
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("stoke: {e}");
            ExitCode::FAILURE
        }
    }
}

fn on_off(on: bool) -> &'static str {
    if on { "on" } else { "off" }
}

fn status() -> ExitCode {
    println!("stoke {}", env!("CARGO_PKG_VERSION"));
    let db = match paths::database_path() {
        Ok(db) => db,
        Err(e) => {
            eprintln!("stoke: {e}");
            return ExitCode::FAILURE;
        }
    };
    let exists = db.is_file();
    println!(
        "Database: {} ({})",
        db.display(),
        if exists { "found" } else { "missing" }
    );
    if !exists {
        println!("Open the Stoke app once so it creates the database.");
        return ExitCode::FAILURE;
    }
    let hb = paths::heartbeat_path(&db);
    println!(
        "Server running: {}",
        if heartbeat::is_fresh(&hb, heartbeat::now_ms()) {
            "yes"
        } else {
            "no"
        }
    );

    let store = match open_store(&db) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("stoke: {e}");
            return ExitCode::FAILURE;
        }
    };
    let (settings, accounts) = match (store.settings_get(), store.accounts_list()) {
        (Ok(s), Ok(a)) => (s.mcp, a),
        (Err(e), _) | (_, Err(e)) => {
            eprintln!("stoke: could not read the database: {e}");
            return ExitCode::FAILURE;
        }
    };

    println!("\nMCP permissions ({SETTINGS_PLACE}):");
    for p in Permission::ALL {
        println!("  {:<38} {}", p.label_de(), on_off(p.is_on(&settings)));
    }
    println!("  {:<38} never (not possible through MCP)", "Senden");

    println!("\nAccounts ({ACCOUNTS_PLACE}):");
    if accounts.is_empty() {
        println!("  none yet");
    }
    for a in &accounts {
        let note = match a.mcp_access {
            McpAccess::None => "hidden from MCP clients",
            McpAccess::Read => "read over MCP",
            McpAccess::Triage => "read, organise and write drafts over MCP",
        };
        println!(
            "  {} <{}>: {} ({note})",
            a.name,
            a.email,
            access_label_de(a.mcp_access)
        );
    }
    ExitCode::SUCCESS
}
