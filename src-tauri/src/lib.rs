//! Stoke's Tauri shell: commands, events, custom protocols, background timers.
//!
//! - `commands`: one command per `StokeApi` method, thin wrappers around `Core`.
//! - `core` and `service`: the command logic, testable without a window.
//! - `engine`: the seam for the sync engine ([`MailEngine`]).
//! - `protocols` and `net`: `stoke-remote`, `stoke-att`, `stoke-logo` and their guards.
//! - `background`: snooze wake-ups and noticing writes by the `stoke` CLI.
//! - `demo`: sample data and a pretend server for `STOKE_DEMO=1`.

mod background;
mod commands;
mod core;
mod demo;
mod desktop;
mod engine;
mod error;
mod events;
mod net;
mod paths;
mod protocols;
mod render;
mod secrets;
mod service;
#[cfg(test)]
mod testutil;

use std::path::PathBuf;
use std::sync::Arc;

use stoke_core::Store;
use tauri::{App, Manager, WebviewWindowBuilder};

pub use engine::{EngineError, EngineFuture, MailEngine, OfflineEngine};
pub use events::{EVENT_CHANNEL, EventSink};
pub use secrets::{KEYCHAIN_SERVICE, OPENROUTER_KEY, SecretStore, account_password_key};

use crate::core::{Core, CoreParts};
use crate::desktop::TauriDesktop;
use crate::events::TauriEvents;
use crate::paths::Paths;
use crate::secrets::{Keychain, MemorySecrets};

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
    let store = Arc::new(Store::open(paths.db())?);
    let reset = store.ops_reset_running()?;
    if reset > 0 {
        tracing::info!(reset, "ops left running were queued again");
    }

    let events: Arc<dyn EventSink> = Arc::new(TauriEvents(app.handle().clone()));
    // Demo mode never touches the real Keychain.
    let secrets: Arc<dyn SecretStore> = if demo {
        Arc::new(MemorySecrets::default())
    } else {
        Arc::new(Keychain)
    };
    let engine: Arc<dyn MailEngine> = if demo {
        if demo::seed(&store, &paths.attachments())? {
            tracing::info!(db = %paths.db().display(), "demo data written");
        }
        demo::DemoEngine::start(
            Arc::clone(&store),
            Arc::clone(&secrets),
            Arc::clone(&events),
            paths.attachments(),
        )
    } else {
        Arc::new(OfflineEngine::new(Arc::clone(&store), Arc::clone(&secrets)))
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
    }));
    core.startup_cleanup();
    app.manage(Arc::clone(&core));
    app.manage(Arc::new(protocols::Fetchers::new()?));
    background::start(Arc::clone(&core));
    core.kick(&core.all_account_ids());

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
        .plugin(tauri_plugin_dialog::init());
    let result = protocols::register(builder)
        .invoke_handler(tauri::generate_handler![
            commands::accounts_list,
            commands::account_test,
            commands::account_add,
            commands::account_update,
            commands::account_remove,
            commands::account_set_mcp_access,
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
            commands::ai_rewrite,
            commands::ai_models,
            commands::rules_list,
            commands::rule_save,
            commands::rule_delete,
            commands::settings_get,
            commands::settings_update,
            commands::settings_set_open_router_key,
            commands::activity_list,
            commands::activity_undo,
            commands::spark_import_preview,
            commands::spark_import_run,
        ])
        .setup(setup)
        .run(tauri::generate_context!());
    if let Err(e) = result {
        tracing::error!(error = %e, "Stoke could not start");
        std::process::exit(1);
    }
}
