//! Bodies and attachments on demand.

use std::path::{Path, PathBuf};

use stoke_core::types::Id;
use stoke_core::{AttachmentRecord, BodyInput, MessageLocation};
use stoke_privacy::{PREVIEW_CHARS, visible_preview};

use super::{Ctx, db, fetch_and_store};
use crate::error::{Error, Result};
use crate::imap::{ImapSession, Search};
use crate::mime::parse::{body_sections, decode_section, extract_part, parse_body};

/// Selects the folder, checking that its UIDs still mean what the store thinks.
async fn select_checked<S: ImapSession>(
    cx: &Ctx<'_>,
    session: &mut S,
    folder_id: Id,
    path: &str,
) -> Result<()> {
    let recovering = db(cx.store, move |s| {
        s.folder_uid_recovery_started_at(folder_id)
    })
    .await?
    .is_some();
    if recovering {
        return Err(Error::MessageGone);
    }
    let status = session.select(path).await?;
    let state = db(cx.store, move |s| s.folder_sync_state(folder_id)).await?;
    let uidnext_went_back = state
        .uidnext
        .zip(status.uidnext)
        .is_some_and(|(before, now)| now < before);
    if state.uidvalidity != Some(status.uidvalidity) || uidnext_went_back {
        return Err(Error::MessageGone);
    }
    Ok(())
}

/// The UID of a message whose server location is unknown (moved without COPYUID): searched
/// by Message-ID and adopted by the waiting row through a normal upsert.
pub(crate) async fn resolve_uid<S: ImapSession>(
    cx: &Ctx<'_>,
    session: &mut S,
    loc: &MessageLocation,
) -> Result<Option<u32>> {
    if let Some(uid) = loc.uid {
        return Ok(Some(uid));
    }
    let id = loc.message_id;
    let rec = db(cx.store, move |s| s.message_get(id)).await?;
    let Some(mid) = rec.message_id_header else {
        return Ok(None);
    };
    select_checked(cx, session, loc.folder_id, &loc.folder_path).await?;
    let matches = session.search(&Search::MessageId(mid)).await?;
    let [uid] = matches.as_slice() else {
        return Ok(None);
    };
    fetch_and_store(cx, session, loc.folder_id, &[*uid]).await?;
    let now = db(cx.store, move |s| s.message_locations(&[id])).await?;
    Ok(now.first().and_then(|l| l.uid))
}

/// Fetches and stores the body of one message: whole when small, only the text parts when
/// large (attachments then load on request).
pub(crate) async fn fetch_body<S: ImapSession>(
    cx: &Ctx<'_>,
    session: &mut S,
    loc: &MessageLocation,
) -> Result<()> {
    let uid = resolve_uid(cx, session, loc)
        .await?
        .ok_or(Error::MessageGone)?;
    select_checked(cx, session, loc.folder_id, &loc.folder_path).await?;
    let env = session
        .fetch_envelopes(&[uid])
        .await?
        .into_iter()
        .find(|e| e.uid == uid)
        .ok_or(Error::MessageGone)?;
    let parts = env.parts.unwrap_or_default();
    let small = env.size.unwrap_or(0) <= cx.config.full_fetch_max;
    let body = if small || parts.len() <= 1 {
        let raw = session
            .fetch_message(uid)
            .await?
            .ok_or(Error::MessageGone)?;
        parse_body(&raw)
    } else {
        let sections = body_sections(&parts);
        let mut body = BodyInput::default();
        if let Some(s) = sections.html
            && let Some(sec) = session.fetch_section(uid, &s).await?
        {
            body.html = decode_section(&sec).html;
        }
        if let Some(s) = sections.text
            && let Some(sec) = session.fetch_section(uid, &s).await?
        {
            body.text = decode_section(&sec).text;
        }
        body
    };
    let id = loc.message_id;
    let preview = body
        .html
        .as_deref()
        .filter(|html| !html.trim().is_empty())
        .map(|html| visible_preview(html, PREVIEW_CHARS));
    db(cx.store, move |s| match preview {
        Some(preview) => s.message_store_body_with_preview(id, &body, &preview),
        None => s.message_store_body(id, &body),
    })
    .await
}

fn safe_filename(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if matches!(c, '/' | '\\' | ':') || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = cleaned.trim().trim_start_matches('.');
    let short: String = trimmed.chars().take(120).collect();
    if short.is_empty() {
        "Anhang".into()
    } else {
        short
    }
}

/// Where an attachment's bytes are cached.
pub(crate) fn attachment_path(cache_dir: &Path, account_id: Id, rec: &AttachmentRecord) -> PathBuf {
    cache_dir
        .join("attachments")
        .join(account_id.to_string())
        .join(rec.message_id.to_string())
        .join(format!(
            "{}-{}",
            rec.attachment.id,
            safe_filename(&rec.attachment.filename)
        ))
}

/// Makes an attachment or inline image available as a file and returns its path.
pub(crate) async fn fetch_attachment<S: ImapSession>(
    cx: &Ctx<'_>,
    session: &mut S,
    rec: &AttachmentRecord,
    cache_dir: &Path,
) -> Result<PathBuf> {
    if let Some(p) = &rec.local_path
        && tokio::fs::try_exists(p).await.unwrap_or(false)
    {
        crate::quarantine_attachment(Path::new(p)).map_err(Error::internal)?;
        return Ok(PathBuf::from(p));
    }
    let part = rec
        .part_id
        .clone()
        .ok_or_else(|| Error::Invalid("Der Anhang kann nicht geladen werden.".into()))?;
    let mid = rec.message_id;
    let loc = db(cx.store, move |s| s.message_locations(&[mid]))
        .await?
        .pop()
        .ok_or(Error::MessageGone)?;
    let uid = resolve_uid(cx, session, &loc)
        .await?
        .ok_or(Error::MessageGone)?;
    select_checked(cx, session, loc.folder_id, &loc.folder_path).await?;
    let bytes = match session.fetch_section(uid, &part).await? {
        Some(sec) if !sec.header.is_empty() => decode_section(&sec).bytes,
        // Without the part's MIME header its transfer encoding is unknown: take the message.
        _ => {
            let raw = session
                .fetch_message(uid)
                .await?
                .ok_or(Error::MessageGone)?;
            extract_part(&raw, &part)
                .ok_or_else(|| Error::Invalid("Der Anhang wurde nicht gefunden.".into()))?
        }
    };
    let path = attachment_path(cache_dir, loc.account_id, rec);
    if let Some(dir) = path.parent() {
        tokio::fs::create_dir_all(dir)
            .await
            .map_err(Error::internal)?;
    }
    tokio::fs::write(&path, &bytes)
        .await
        .map_err(Error::internal)?;
    if let Err(error) = crate::quarantine_attachment(&path) {
        let _ = tokio::fs::remove_file(&path).await;
        return Err(Error::Invalid(format!(
            "Der Anhang konnte nicht sicher gespeichert werden: {error}"
        )));
    }
    let att = rec.attachment.id;
    let stored = path.to_string_lossy().into_owned();
    db(cx.store, move |s| {
        s.attachment_set_local_path(att, Some(&stored))
    })
    .await?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::safe_filename;

    #[test]
    fn filenames_are_made_safe() {
        assert_eq!(safe_filename("Rechnung März.pdf"), "Rechnung März.pdf");
        assert_eq!(safe_filename("../../etc/passwd"), "_.._etc_passwd");
        assert_eq!(safe_filename("a:b\\c\u{0}d"), "a_b_c_d");
        assert_eq!(safe_filename("  "), "Anhang");
        assert_eq!(safe_filename(".hidden"), "hidden");
    }
}
