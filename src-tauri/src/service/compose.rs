//! Drafts, attachments and sending.

use std::path::{Path, PathBuf};
use std::time::Duration;

use stoke_core::{
    ComposeMode, Draft, DraftFields, DraftInput, Id, MessageRecord, NewDraftAttachment, Origin,
    UnixMs,
};

use crate::ai::visible_body;
use crate::core::{Core, now_ms};
use crate::error::{AppError, AppResult};
use crate::render::{random_token, sanitize_draft};
use crate::service::mail::safe_file_name;

/// Per file. Most providers refuse messages above 25 MB anyway.
pub const MAX_ATTACHMENT_BYTES: u64 = 25 * 1024 * 1024;
/// How long opening a reply or forward waits for a body that is not downloaded yet.
const SOURCE_BODY_WAIT: Duration = Duration::from_secs(15);
/// How long a forward waits for each attachment that is not cached yet.
const ATTACHMENT_WAIT: Duration = Duration::from_secs(60);

impl Core {
    /// Waits for an engine call, at most `limit`. Only from blocking threads.
    fn wait_for<T>(
        &self,
        limit: Duration,
        fut: crate::engine::EngineFuture<'_, T>,
    ) -> Option<Result<T, crate::engine::EngineError>> {
        tauri::async_runtime::block_on(async { tokio::time::timeout(limit, fut).await.ok() })
    }

    /// The message a reply or forward is written from, with its body downloaded if possible.
    fn source_message(&self, id: Id) -> AppResult<MessageRecord> {
        let record = self.store.message_get(id)?;
        if record.body_fetched {
            return Ok(record);
        }
        if let Some(Err(e)) = self.wait_for(SOURCE_BODY_WAIT, self.engine.fetch_body(id)) {
            tracing::info!(error = %e, "body for quote");
        }
        Ok(self.store.message_get(id)?)
    }

    /// New mail, or a reply or forward prefilled from the source message. The quote is what a
    /// reader sees of it (never text hidden in its HTML); a forward carries the original's
    /// attachments as removable copies, fetched from the server when needed.
    pub fn draft_create(
        &self,
        mode: ComposeMode,
        account_id: Option<Id>,
        source_message_id: Option<Id>,
    ) -> AppResult<Draft> {
        let source = match (mode, source_message_id) {
            (ComposeMode::New, _) | (_, None) => None,
            (_, Some(id)) => Some(self.source_message(id)?),
        };
        let fields = DraftFields {
            source_text: source.as_ref().map(visible_body),
            ..Default::default()
        };
        let mut draft = self.store.draft_create_with(
            mode,
            account_id,
            source_message_id,
            &fields,
            Origin::User,
        )?;
        if let (ComposeMode::Forward, Some(source)) = (mode, &source) {
            match self.forward_attachments(draft.id, source) {
                Ok(Some(with_files)) => draft = with_files,
                Ok(None) => {}
                Err(e) => {
                    let _ = self.store.draft_delete(draft.id, Origin::User);
                    let _ = std::fs::remove_dir_all(self.paths.drafts().join(draft.id.to_string()));
                    return Err(e);
                }
            }
        }
        self.mail_changed(vec![draft.account_id]);
        Ok(sanitize_draft(draft))
    }

    /// Copies the source's attachments into the draft. Inline images are left out: the
    /// forward quotes the text, which does not show them.
    fn forward_attachments(
        &self,
        draft_id: Id,
        source: &MessageRecord,
    ) -> AppResult<Option<Draft>> {
        let originals: Vec<_> = source
            .attachments
            .iter()
            .filter(|a| !a.attachment.inline)
            .collect();
        if originals.is_empty() {
            return Ok(None);
        }
        let dir = self.paths.drafts().join(draft_id.to_string());
        std::fs::create_dir_all(&dir)?;
        let mut files = Vec::with_capacity(originals.len());
        for a in originals {
            let name = &a.attachment.filename;
            let cached = a
                .local_path
                .as_deref()
                .and_then(|p| crate::paths::file_inside(p.as_ref(), &self.paths.attachments()));
            let path = match cached {
                Some(p) => p,
                None => match self.wait_for(
                    ATTACHMENT_WAIT,
                    self.engine.fetch_attachment(a.attachment.id),
                ) {
                    Some(Ok(p)) => p,
                    Some(Err(e)) => {
                        return Err(AppError::invalid(format!(
                            "Der Anhang «{name}» liess sich nicht laden: {e}"
                        )));
                    }
                    None => {
                        return Err(AppError::invalid(format!(
                            "Der Anhang «{name}» kam nicht rechtzeitig vom Server."
                        )));
                    }
                },
            };
            files.push(copy_named(&path, &dir, name, &a.attachment.mime)?);
        }
        Ok(Some(self.store.draft_attach(
            draft_id,
            &files,
            Origin::User,
        )?))
    }

    pub fn draft_get(&self, id: Id) -> AppResult<Draft> {
        Ok(sanitize_draft(self.store.draft_get(id)?))
    }

    pub fn draft_save(&self, input: &DraftInput) -> AppResult<Draft> {
        let before = self.store.draft_get(input.id)?;
        let draft = self.store.draft_save(input, Origin::User)?;
        self.mail_changed(vec![before.account_id, draft.account_id]);
        self.kick(&[before.account_id, draft.account_id]);
        Ok(sanitize_draft(draft))
    }

    pub fn draft_delete(&self, id: Id) -> AppResult<()> {
        let draft = self.store.draft_get(id)?;
        self.store.draft_delete(id, Origin::User)?;
        // The user's own delete cannot be undone, so the copied files can go.
        let dir = self.paths.drafts().join(id.to_string());
        if dir.is_dir()
            && let Err(e) = std::fs::remove_dir_all(&dir)
        {
            tracing::warn!(error = %e, "remove draft files");
        }
        self.mail_changed(vec![draft.account_id]);
        self.kick(&[draft.account_id]);
        Ok(())
    }

    /// Opens the file picker and attaches copies of the chosen files.
    pub fn draft_attach(&self, id: Id) -> AppResult<Draft> {
        let draft = self.store.draft_get(id)?;
        let picked = self.desktop.pick_files();
        if picked.is_empty() {
            return Ok(sanitize_draft(draft));
        }
        let dir = self.paths.drafts().join(id.to_string());
        std::fs::create_dir_all(&dir)?;
        let mut files = Vec::with_capacity(picked.len());
        for source in &picked {
            files.push(copy_attachment(source, &dir)?);
        }
        let draft = match self.store.draft_attach(id, &files, Origin::User) {
            Ok(d) => d,
            Err(e) => {
                for f in &files {
                    let _ = std::fs::remove_file(&f.path);
                }
                return Err(e.into());
            }
        };
        self.mail_changed(vec![draft.account_id]);
        self.kick(&[draft.account_id]);
        Ok(sanitize_draft(draft))
    }

    pub fn draft_detach(&self, id: Id, attachment_id: Id) -> AppResult<Draft> {
        let path = self
            .store
            .draft_record(id)?
            .attachments
            .into_iter()
            .find(|a| a.attachment.id == attachment_id)
            .map(|a| PathBuf::from(a.path));
        let draft = self.store.draft_detach(id, attachment_id, Origin::User)?;
        if let Some(path) = path
            && let Some(file) = crate::paths::file_inside(&path, &self.paths.drafts())
        {
            let _ = std::fs::remove_file(file);
        }
        self.mail_changed(vec![draft.account_id]);
        self.kick(&[draft.account_id]);
        Ok(sanitize_draft(draft))
    }

    /// The only place in Stoke that can queue mail for sending (invariant 2). Without a
    /// time the mail leaves after the undo window from the settings. Returns when it leaves;
    /// until then the draft is frozen and `draft_cancel_send` takes it back.
    pub fn draft_send(&self, id: Id, send_at: Option<UnixMs>) -> AppResult<UnixMs> {
        let draft = self.store.draft_get(id)?;
        let now = now_ms();
        let leaves = match send_at {
            Some(at) => at.max(now),
            None => {
                let window = self.store.settings_get()?.general.undo_send_seconds;
                now + i64::from(window) * 1000
            }
        };
        self.store.ops_enqueue_send(id, Some(leaves))?;
        self.mail_changed(vec![draft.account_id]);
        self.kick(&[draft.account_id]);
        Ok(leaves)
    }

    /// Takes back a send that has not started; the draft is editable again.
    pub fn draft_cancel_send(&self, id: Id) -> AppResult<Draft> {
        let draft = self.store.draft_cancel_send(id)?;
        self.mail_changed(vec![draft.account_id]);
        Ok(sanitize_draft(draft))
    }

    pub(crate) fn forget_sent_attachments(&self, paths: &[PathBuf]) {
        let drafts = self.paths.drafts();
        // A new draft can reuse the sent draft's ID and directory before this event arrives.
        for path in paths {
            if let Some(file) = crate::paths::file_inside(path, &drafts)
                && let Err(e) = std::fs::remove_file(file)
            {
                tracing::warn!(error = %e, "remove sent attachment");
            }
        }
    }
}

/// Copies a file into the draft's folder under its original name.
fn copy_named(
    source: &Path,
    dir: &Path,
    filename: &str,
    mime: &str,
) -> AppResult<NewDraftAttachment> {
    let size = std::fs::metadata(source)?.len();
    if size > MAX_ATTACHMENT_BYTES {
        return Err(AppError::invalid(format!(
            "«{filename}» ist grösser als 25 MB."
        )));
    }
    let token = random_token()
        .ok_or_else(|| AppError::invalid("Der Anhang liess sich nicht speichern."))?;
    let target = dir.join(format!("{}-{}", &token[..8], safe_file_name(filename)));
    std::fs::copy(source, &target)?;
    Ok(NewDraftAttachment {
        path: target.to_string_lossy().into_owned(),
        filename: filename.to_owned(),
        mime: mime.to_owned(),
        size: size as i64,
    })
}

fn copy_attachment(source: &Path, dir: &Path) -> AppResult<NewDraftAttachment> {
    let meta = std::fs::metadata(source)?;
    let filename = safe_file_name(
        &source
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
    );
    if !meta.is_file() {
        return Err(AppError::invalid(format!("«{filename}» ist keine Datei.")));
    }
    if meta.len() > MAX_ATTACHMENT_BYTES {
        return Err(AppError::invalid(format!(
            "«{filename}» ist grösser als 25 MB."
        )));
    }
    let token = random_token()
        .ok_or_else(|| AppError::invalid("Der Anhang liess sich nicht speichern."))?;
    let target = dir.join(format!("{}-{filename}", &token[..8]));
    std::fs::copy(source, &target)?;
    Ok(NewDraftAttachment {
        path: target.to_string_lossy().into_owned(),
        mime: mime_for(&filename).to_owned(),
        filename,
        size: meta.len() as i64,
    })
}

/// MIME type from the extension, for the attachment's Content-Type.
pub fn mime_for(filename: &str) -> &'static str {
    let ext = filename
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "pdf" => "application/pdf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "heic" => "image/heic",
        "svg" => "image/svg+xml",
        "txt" | "md" => "text/plain",
        "csv" => "text/csv",
        "html" | "htm" => "text/html",
        "ics" => "text/calendar",
        "vcf" => "text/vcard",
        "json" => "application/json",
        "xml" => "application/xml",
        "zip" => "application/zip",
        "doc" => "application/msword",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xls" => "application/vnd.ms-excel",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "ppt" => "application/vnd.ms-powerpoint",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "key" => "application/vnd.apple.keynote",
        "pages" => "application/vnd.apple.pages",
        "numbers" => "application/vnd.apple.numbers",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "wav" => "audio/wav",
        "mp4" => "video/mp4",
        "mov" => "video/quicktime",
        _ => "application/octet-stream",
    }
}
