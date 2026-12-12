//! Drafts, attachments and sending.

use std::path::{Path, PathBuf};

use stoke_core::{ComposeMode, Draft, DraftInput, Id, NewDraftAttachment, Origin, UnixMs};

use crate::core::Core;
use crate::error::{AppError, AppResult};
use crate::render::{random_token, sanitize_draft};
use crate::service::mail::safe_file_name;

/// Per file. Most providers refuse messages above 25 MB anyway.
pub const MAX_ATTACHMENT_BYTES: u64 = 25 * 1024 * 1024;

impl Core {
    pub fn draft_create(
        &self,
        mode: ComposeMode,
        account_id: Option<Id>,
        source_message_id: Option<Id>,
    ) -> AppResult<Draft> {
        let draft = self
            .store
            .draft_create(mode, account_id, source_message_id, Origin::User)?;
        self.mail_changed(vec![draft.account_id]);
        Ok(sanitize_draft(draft))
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

    /// The only place in Stoke that can queue mail for sending (invariant 2).
    pub fn draft_send(&self, id: Id, send_at: Option<UnixMs>) -> AppResult<()> {
        let draft = self.store.draft_get(id)?;
        self.store.ops_enqueue_send(id, send_at)?;
        self.mail_changed(vec![draft.account_id]);
        self.kick(&[draft.account_id]);
        Ok(())
    }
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
