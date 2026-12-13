//! Side effects on the desktop: opening links and files, native file dialogs. Behind a trait so
//! the command logic can be tested without a window.

use std::path::{Path, PathBuf};

use tauri::plugin::PermissionState;
use tauri::{AppHandle, Manager, Runtime};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_notification::NotificationExt;
use tauri_plugin_opener::OpenerExt;

pub trait Desktop: Send + Sync {
    /// Opens an already checked http, https or mailto URL in the default app.
    fn open_url(&self, url: &str) -> Result<(), String>;
    fn open_path(&self, path: &Path) -> Result<(), String>;
    /// Blocks until the user picks files; empty when cancelled. Never call on the main thread.
    fn pick_files(&self) -> Vec<PathBuf>;
    /// Blocks until the user picks a destination; `None` when cancelled.
    fn save_file(&self, suggested_name: &str) -> Option<PathBuf>;
    /// A system notification; silent when the owner declined them.
    fn notify(&self, title: &str, body: &str);
    /// The number on the Dock icon; `None` removes it.
    fn set_badge(&self, count: Option<i64>);
}

pub struct TauriDesktop<R: Runtime>(pub AppHandle<R>);

impl<R: Runtime> Desktop for TauriDesktop<R> {
    fn open_url(&self, url: &str) -> Result<(), String> {
        self.0.opener().open_url(url, None::<&str>).map_err(|e| {
            tracing::warn!(error = %e, "open url");
            "Der Link liess sich nicht öffnen.".to_owned()
        })
    }

    fn open_path(&self, path: &Path) -> Result<(), String> {
        self.0
            .opener()
            .open_path(path.to_string_lossy(), None::<&str>)
            .map_err(|e| {
                tracing::warn!(error = %e, "open path");
                "Die Datei liess sich nicht öffnen.".to_owned()
            })
    }

    fn pick_files(&self) -> Vec<PathBuf> {
        self.0
            .dialog()
            .file()
            .set_title("Dateien anhängen")
            .blocking_pick_files()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|f| f.into_path().ok())
            .collect()
    }

    fn save_file(&self, suggested_name: &str) -> Option<PathBuf> {
        self.0
            .dialog()
            .file()
            .set_title("Anhang sichern")
            .set_file_name(suggested_name)
            .set_can_create_directories(true)
            .blocking_save_file()
            .and_then(|f| f.into_path().ok())
    }

    fn notify(&self, title: &str, body: &str) {
        let notification = self.0.notification();
        if matches!(notification.permission_state(), Ok(PermissionState::Denied)) {
            return;
        }
        if let Err(e) = notification.builder().title(title).body(body).show() {
            tracing::info!(error = %e, "notification");
        }
    }

    fn set_badge(&self, count: Option<i64>) {
        if let Some(window) = self.0.get_webview_window("main")
            && let Err(e) = window.set_badge_count(count)
        {
            tracing::info!(error = %e, "dock badge");
        }
    }
}
