//! Stoke's Tauri shell: commands, events, custom protocols, background timers.
//!
//! - `commands`: one command per `StokeApi` method, thin wrappers around `Core`.
//! - `core` and `service`: the command logic, testable without a window.
//! - `engine`: the seam for the mail engine ([`MailEngine`]); `sync` puts `stoke-sync` behind
//!   it and forwards its events, `ingest` is where new mail arrives.
//! - `protocols` and `net`: `stoke-remote`, `stoke-att`, `stoke-logo` and their guards.
//! - `background`: snooze wake-ups and noticing writes by the `stoke` CLI.
//! - `demo`: sample data and a pretend server for `STOKE_DEMO=1`.

mod ai;
mod background;
mod commands;
mod core;
mod demo;
mod desktop;
mod engine;
mod error;
mod events;
#[cfg(test)]
mod fake_openrouter;
mod ingest;
#[cfg(test)]
mod live_tests;
mod net;
mod paths;
mod protocols;
mod render;
mod service;
mod sift;
mod sync;
#[cfg(test)]
mod testutil;
mod triage;

use std::path::PathBuf;
use std::sync::Arc;

use stoke_core::Store;
use stoke_sync::imap::real::ImapConnector;
use stoke_sync::smtp::SmtpMailer;
use stoke_sync::{EngineConfig, Keychain, MemorySecrets, SecretStore};
use tauri::{App, Manager, RunEvent, WebviewWindowBuilder};

pub use engine::{EngineError, EngineFuture, MailEngine};
pub use events::{EVENT_CHANNEL, EventSink};

use crate::core::{Core, CoreParts};
use crate::desktop::TauriDesktop;
use crate::events::TauriEvents;
use crate::paths::Paths;

const MAIN_WINDOW: &str = "main";

fn init_logging() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn,stoke_app_lib=info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .try_init();
}

fn env_flag(name: &str) -> bool {
    std::env::var(name).is_ok_and(|v| v == "1")
}

/// `STOKE_DATA_DIR` moves everything (for the demo and smoke tests); otherwise the usual
/// macOS locations for the bundle identifier.
fn resolve_paths(app: &App) -> tauri::Result<Paths> {
    if let Some(dir) = std::env::var_os("STOKE_DATA_DIR").filter(|d| !d.is_empty()) {
        let data = PathBuf::from(dir);
        let cache = data.join("cache");
        return Ok(Paths::new(data, cache));
    }
    Ok(Paths::new(
        app.path().app_data_dir()?,
        app.path().app_cache_dir()?,
    ))
}

/// The bundled `stoke` CLI next to the app binary, as the command to register with Claude.
fn mcp_command() -> Option<String> {
    let cli = std::env::current_exe().ok()?.with_file_name("stoke");
    cli.is_file().then(|| {
        let path = cli.to_string_lossy();
        if path.contains(char::is_whitespace) {
            format!("\"{path}\" mcp")
        } else {
            format!("{path} mcp")
        }
    })
}

fn setup(app: &mut App) -> Result<(), Box<dyn std::error::Error>> {
    let demo = env_flag("STOKE_DEMO");
    let paths = resolve_paths(app)?;
    paths.create_all()?;
    // The sync engine puts ops left running back into the queue when it starts.
    let store = Arc::new(Store::open(paths.db())?);

    let events: Arc<dyn EventSink> = Arc::new(TauriEvents(app.handle().clone()));
    // Demo mode never touches the real Keychain or a mail server.
    let (engine, secrets, sync_engine): (Arc<dyn MailEngine>, Arc<dyn SecretStore>, _) = if demo {
        store.ops_reset_running()?;
        if demo::seed(&store, &paths.attachments())? {
            tracing::info!(db = %paths.db().display(), "demo data written");
        }
        let demo =
            demo::DemoEngine::start(Arc::clone(&store), Arc::clone(&events), paths.attachments());
        (Arc::new(demo), Arc::new(MemorySecrets::default()), None)
    } else {
        // STOKE_MEMORY_SECRETS=1 keeps passwords in memory only (smoke tests, a throwaway
        // profile); otherwise the login Keychain, shared with `stoke-sync` by name.
        let secrets: Arc<dyn SecretStore> = if env_flag("STOKE_MEMORY_SECRETS") {
            Arc::new(MemorySecrets::default())
        } else {
            Arc::new(Keychain::default())
        };
        let engine = stoke_sync::Engine::with_parts(
            Arc::clone(&store),
            paths.cache_dir.clone(),
            Arc::clone(&secrets),
            ImapConnector,
            SmtpMailer,
            EngineConfig::default(),
        );
        (
            Arc::new(sync::SyncEngine::new(engine.clone())),
            secrets,
            Some(engine),
        )
    };

    let core = Arc::new(Core::new(CoreParts {
        store,
        engine,
        secrets,
        desktop: Arc::new(TauriDesktop(app.handle().clone())),
        events,
        paths,
        http: net::client(net::UNSUBSCRIBE_TIMEOUT)?,
        mcp_command: mcp_command(),
        spark_dir: stoke_import::locate,
        ai: ai::AiConfig::default(),
    }));
    core.startup_cleanup();
    app.manage(Arc::clone(&core));
    app.manage(Arc::new(protocols::Fetchers::new()?));
    background::start(Arc::clone(&core));
    tauri::async_runtime::spawn(triage::run(Arc::clone(&core)));
    let check = Arc::clone(&core);
    tauri::async_runtime::spawn_blocking(move || check.recheck_key_if_unknown());
    match sync_engine {
        Some(engine) => {
            // Subscribe before starting, so the first sync's events are not missed.
            tauri::async_runtime::spawn(sync::forward_events(
                engine.subscribe(),
                Arc::clone(&core),
            ));
            sync::start(engine);
        }
        None => core.engine.ops_changed(None),
    }

    // The window is created only now, so no command can arrive before the state exists.
    let config = app
        .config()
        .app
        .windows
        .iter()
        .find(|w| w.label == MAIN_WINDOW)
        .cloned()
        .ok_or("main window missing from tauri.conf.json")?;
    WebviewWindowBuilder::from_config(app.handle(), &config)?.build()?;
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    init_logging();
    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init());
    let app = protocols::register(builder)
        .invoke_handler(tauri::generate_handler![
            commands::accounts_list,
            commands::account_test,
            commands::account_add,
            commands::account_update,
            commands::account_remove,
            commands::account_set_mcp_access,
            commands::account_set_signature,
            commands::sync_now,
            commands::folders_list,
            commands::threads_list,
            commands::thread_get,
            commands::threads_action,
            commands::message_allow_remote_images,
            commands::message_unsubscribe,
            commands::attachment_open,
            commands::attachment_save,
            commands::search,
            commands::contacts_list,
            commands::contact_get,
            commands::contact_create,
            commands::contact_update,
            commands::draft_create,
            commands::draft_get,
            commands::draft_save,
            commands::draft_delete,
            commands::draft_attach,
            commands::draft_detach,
            commands::draft_send,
            commands::draft_cancel_send,
            commands::ai_rewrite,
            commands::ai_write_draft,
            commands::ai_models,
            commands::sift_queue,
            commands::sift_assess,
            commands::sift_apply,
            commands::rules_list,
            commands::rule_save,
            commands::rule_delete,
            commands::settings_get,
            commands::settings_update,
            commands::settings_set_open_router_key,
            commands::settings_check_open_router_key,
            commands::activity_list,
            commands::activity_undo,
            commands::spark_import_preview,
            commands::spark_import_run,
        ])
        .setup(setup)
        .build(tauri::generate_context!());
    let app = match app {
        Ok(app) => app,
        Err(e) => {
            tracing::error!(error = %e, "Stoke could not start");
            std::process::exit(1);
        }
    };
    app.run(|handle, event| {
        if let RunEvent::Exit = event
            && let Some(core) = handle.try_state::<Arc<Core>>()
        {
            // Closes IMAP connections and lets a running send finish its bookkeeping.
            if let Err(e) = tauri::async_runtime::block_on(core.engine.stop()) {
                tracing::warn!(error = %e, "stop engine");
            }
        }
    });
}
