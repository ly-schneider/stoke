//! Reading and acting on mail: lists, threads, actions, remote images, unsubscribe,
//! attachments.

use std::fs::OpenOptions;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use stoke_core::util::text_to_html;
use stoke_core::{
    ActionResult, Address, ComposeMode, DraftInput, Folder, Id, MessageDetail, Origin,
    RemoteImageScope, StokeEvent, ThreadAction, ThreadPage, ThreadQuery, ThreadSummary,
    UnsubscribeResult,
};
use stoke_privacy::{UnsubscribeAction, clean_link};

use crate::core::{BodyFetch, Core};
use crate::error::{AppError, AppResult};
use crate::paths::file_inside;
use crate::render::{message_detail, unsubscribe_of};

/// A body download that failed (offline, server error) is not retried on every render.
const BODY_RETRY_AFTER: Duration = Duration::from_secs(60);

/// Extensions that can execute, install, extract, or launch content when opened.
/// Such attachments can only be saved.
const NEVER_OPEN: &[&str] = &[
    "app",
    "command",
    "tool",
    "sh",
    "bash",
    "zsh",
    "csh",
    "ksh",
    "pkg",
    "mpkg",
    "terminal",
    "workflow",
    "action",
    "scpt",
    "scptd",
    "applescript",
    "osascript",
    "jar",
    "py",
    "pl",
    "rb",
    "php",
    "exe",
    "bat",
    "cmd",
    "com",
    "msi",
    "vbs",
    "ps1",
    "webloc",
    "inetloc",
    "fileloc",
    "url",
    "prefpane",
    "kext",
    "plugin",
    "bundle",
    "framework",
    "dylib",
    "so",
    "mobileconfig",
    "dmg",
    "iso",
    "jnlp",
    "reg",
    "lnk",
    "scr",
    "xpi",
    "crx",
    "zip",
    "rar",
    "7z",
    "tar",
    "gz",
    "tgz",
    "bz2",
    "tbz",
    "tbz2",
    "xz",
    "txz",
    "lz",
    "lzma",
    "z",
    "zst",
    "tzst",
    "cab",
    "arj",
];

impl Core {
    pub fn folders_list(&self) -> AppResult<Vec<Folder>> {
        Ok(self.store.folders_list()?)
    }

    pub fn threads_list(&self, query: &ThreadQuery) -> AppResult<ThreadPage> {
        Ok(self.store.threads_list(query)?)
    }

    pub fn search(&self, query: &str, limit: u32) -> AppResult<Vec<ThreadSummary>> {
        Ok(self.store.search(query, limit)?)
    }

    /// Messages of a thread with sanitised bodies. Bodies not downloaded yet come back with
    /// `pending` set and are fetched in the background.
    pub fn thread_get(&self, thread_id: Id) -> AppResult<Vec<MessageDetail>> {
        let records = self.store.thread_get(thread_id)?;
        let privacy = self.store.settings_get()?.privacy;
        let missing: Vec<(Id, Id)> = records
            .iter()
            .filter(|r| !r.body_fetched)
            .map(|r| (r.id, r.account_id))
            .collect();
        self.summarise_later(&records);
        let details = records
            .into_iter()
            .map(|r| message_detail(r, &privacy, &self.images))
            .collect();
        self.fetch_bodies_later(missing);
        Ok(details)
    }

    /// Asks the engine for missing bodies, once per message: not again while a download runs,
    /// and after a failure only when [`BODY_RETRY_AFTER`] has passed.
    pub(crate) fn fetch_bodies_later(&self, messages: Vec<(Id, Id)>) {
        let fresh: Vec<(Id, Id)> = {
            let mut fetching = self
                .fetching
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            messages
                .into_iter()
                .filter(|(id, _)| match fetching.get(id) {
                    Some(BodyFetch::Running) => false,
                    Some(BodyFetch::Failed(at)) if at.elapsed() < BODY_RETRY_AFTER => false,
                    _ => {
                        fetching.insert(*id, BodyFetch::Running);
                        true
                    }
                })
                .collect()
        };
        if fresh.is_empty() {
            return;
        }
        let engine = Arc::clone(&self.engine);
        let events = Arc::clone(&self.events);
        let fetching = Arc::clone(&self.fetching);
        tauri::async_runtime::spawn(async move {
            for (message_id, account_id) in fresh {
                let result = engine.fetch_body(message_id).await;
                let mut state = fetching
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                match result {
                    Ok(()) => {
                        state.remove(&message_id);
                        drop(state);
                        events.emit(StokeEvent::MailChanged {
                            account_ids: vec![account_id],
                        });
                    }
                    Err(e) => {
                        state.insert(message_id, BodyFetch::Failed(Instant::now()));
                        tracing::debug!(message_id, error = %e, "fetch body");
                    }
                }
            }
        });
    }

    pub fn threads_action(
        &self,
        thread_ids: &[Id],
        action: &ThreadAction,
    ) -> AppResult<ActionResult> {
        let outcome = self
            .store
            .apply_thread_action(thread_ids, action, Origin::User)?;
        if outcome.messages_changed > 0 || !outcome.thread_ids.is_empty() {
            self.mail_changed(outcome.account_ids.clone());
        }
        if !outcome.op_ids.is_empty() {
            self.kick(&outcome.account_ids);
        }
        Ok(outcome.result())
    }

    pub fn message_allow_remote_images(
        &self,
        message_id: Id,
        scope: RemoteImageScope,
    ) -> AppResult<MessageDetail> {
        let record = self.store.message_allow_remote_images(message_id, scope)?;
        let privacy = self.store.settings_get()?.privacy;
        let account_id = record.account_id;
        let detail = message_detail(record, &privacy, &self.images);
        // Trusting a sender changes how their other mail renders.
        self.mail_changed(match scope {
            RemoteImageScope::Once => vec![account_id],
            RemoteImageScope::Sender => Vec::new(),
        });
        Ok(detail)
    }

    /// One-click POST when offered, else a prepared draft for `mailto:`, else the cleaned link
    /// in the browser. Never sends mail: a `mailto:` unsubscribe waits for the user to send.
    pub fn message_unsubscribe(&self, message_id: Id) -> AppResult<UnsubscribeResult> {
        let record = self.store.message_get(message_id)?;
        let who = record
            .from
            .name
            .clone()
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| record.from.email.clone());
        let unsubscribe = unsubscribe_of(&record)
            .ok_or_else(|| AppError::invalid("Diese Mail bietet keine Abmeldung an."))?;
        let mut last_error = None;
        for action in std::iter::once(unsubscribe.action).chain(unsubscribe.fallbacks) {
            match action {
                UnsubscribeAction::OneClick(request) => {
                    let http = self.http.clone();
                    let sent = tauri::async_runtime::block_on(async move {
                        crate::net::one_click_unsubscribe(&http, &request).await
                    });
                    match sent {
                        Ok(()) => {
                            return Ok(UnsubscribeResult {
                                ok: true,
                                message: format!(
                                    "Abgemeldet. {who} schickt dir keine Newsletter mehr."
                                ),
                            });
                        }
                        Err(e) => {
                            tracing::info!(error = %e, "one-click unsubscribe failed");
                            last_error = Some(e);
                        }
                    }
                }
                UnsubscribeAction::Mailto(mailto) => {
                    let draft = self.store.draft_create(
                        ComposeMode::New,
                        Some(record.account_id),
                        None,
                        Origin::User,
                    )?;
                    let body = mailto.body.as_deref().map(text_to_html).unwrap_or_default();
                    self.store.draft_save(
                        &DraftInput {
                            id: draft.id,
                            account_id: draft.account_id,
                            to: vec![Address::new(None, &mailto.to)],
                            cc: Vec::new(),
                            bcc: Vec::new(),
                            subject: mailto.subject.clone().unwrap_or_else(|| "Abmelden".into()),
                            body_html: body,
                        },
                        Origin::User,
                    )?;
                    self.mail_changed(vec![draft.account_id]);
                    self.kick(&[draft.account_id]);
                    return Ok(UnsubscribeResult {
                        ok: false,
                        message: format!(
                            "Abmelde-Mail an {who} liegt bei den Entwürfen. Prüfe sie und sende sie ab."
                        ),
                    });
                }
                UnsubscribeAction::Link { url } => {
                    self.open_link(&url)?;
                    return Ok(UnsubscribeResult {
                        ok: false,
                        message: format!(
                            "{who} bietet nur eine Abmeldung über die Website an. Die Seite ist im Browser geöffnet."
                        ),
                    });
                }
            }
        }
        tracing::info!(error = ?last_error, "unsubscribe exhausted");
        Ok(UnsubscribeResult {
            ok: false,
            message: format!(
                "Die Abmeldung bei {who} hat nicht geklappt. Versuche es später nochmals."
            ),
        })
    }

    /// Opens a link in the default browser after cleaning it; only http, https and mailto.
    pub fn open_link(&self, raw: &str) -> AppResult<()> {
        let cleaned = clean_link(raw)
            .ok_or_else(|| AppError::invalid("Dieser Link lässt sich nicht öffnen."))?;
        let scheme = cleaned
            .url
            .split(':')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        if !matches!(scheme.as_str(), "http" | "https" | "mailto") {
            return Err(AppError::invalid("Dieser Link lässt sich nicht öffnen."));
        }
        self.desktop
            .open_url(&cleaned.url)
            .map_err(AppError::Invalid)
    }

    /// The cached file of an attachment, downloading it first if needed.
    fn attachment_file(&self, attachment_id: Id) -> AppResult<(String, PathBuf)> {
        let record = self.store.attachment_get(attachment_id)?;
        let cached = record
            .local_path
            .as_deref()
            .and_then(|p| file_inside(p.as_ref(), &self.paths.attachments()));
        let path = match cached {
            Some(p) => p,
            None => {
                let fetched = self.wait(self.engine.fetch_attachment(attachment_id))?;
                file_inside(&fetched, &self.paths.attachments())
                    .ok_or_else(|| AppError::invalid("Der Anhang ist nicht verfügbar."))?
            }
        };
        Ok((record.attachment.filename, path))
    }

    pub fn attachment_open(&self, attachment_id: Id) -> AppResult<()> {
        let (filename, path) = self.attachment_file(attachment_id)?;
        if is_executable_name(&filename) || is_executable_name(&path.to_string_lossy()) {
            return Err(AppError::invalid(
                "Dieser Anhang kann Programme enthalten oder beim Öffnen Dateien entpacken. Sichere ihn und öffne ihn bewusst.",
            ));
        }
        stoke_sync::quarantine_attachment(&path).map_err(|error| {
            tracing::warn!(error = %error, "quarantine attachment before opening");
            AppError::invalid(
                "Der Anhang konnte nicht sicher markiert werden und wurde nicht geöffnet.",
            )
        })?;
        self.desktop.open_path(&path).map_err(AppError::Invalid)
    }

    pub fn attachment_save(&self, attachment_id: Id) -> AppResult<()> {
        let (filename, path) = self.attachment_file(attachment_id)?;
        let Some(target) = self.desktop.save_file(&safe_file_name(&filename)) else {
            return Ok(());
        };
        let temporary = copy_to_temporary(&path, &target)?;
        if let Err(error) = stoke_sync::quarantine_attachment(&temporary) {
            let _ = std::fs::remove_file(&temporary);
            tracing::warn!(error = %error, "quarantine saved attachment");
            return Err(AppError::invalid(
                "Der Anhang wurde nicht gespeichert, weil macOS die Quarantäne nicht setzen konnte. Ein vorhandenes Ziel blieb unverändert.",
            ));
        }
        if let Err(error) = std::fs::rename(&temporary, &target) {
            let _ = std::fs::remove_file(&temporary);
            return Err(error.into());
        }
        Ok(())
    }
}

fn copy_to_temporary(source: &Path, target: &Path) -> io::Result<PathBuf> {
    let directory = target
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    for _ in 0..8 {
        let mut random = [0u8; 16];
        getrandom::fill(&mut random).map_err(|error| io::Error::other(error.to_string()))?;
        let suffix: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
        let temporary = directory.join(format!(".stoke-{suffix}.tmp"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
        {
            Ok(file) => {
                drop(file);
                if let Err(error) = std::fs::copy(source, &temporary) {
                    let _ = std::fs::remove_file(&temporary);
                    return Err(error);
                }
                return Ok(temporary);
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not create a unique attachment temporary file",
    ))
}

pub(crate) fn is_executable_name(name: &str) -> bool {
    let ext = name
        .rsplit_once('.')
        .map(|(_, e)| e.trim().to_ascii_lowercase());
    ext.is_some_and(|e| NEVER_OPEN.contains(&e.as_str()))
}

/// A file name without path separators or a leading dot, for dialogs and the drafts folder.
pub(crate) fn safe_file_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if matches!(c, '/' | '\\' | ':' | '\0') || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    let cleaned = cleaned.trim().trim_start_matches('.').trim();
    if cleaned.is_empty() {
        "Anhang".to_owned()
    } else {
        cleaned.chars().take(180).collect()
    }
}
