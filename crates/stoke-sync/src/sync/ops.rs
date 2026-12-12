//! Running one op of the queue against the server.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use stoke_core::types::{Account, FolderRole, Id};
use stoke_core::{DraftRecord, ImapFlag, Op, OpPayload, OpResult};

use super::body::resolve_uid;
use super::{Ctx, db, ensure_selected, fetch_and_store};
use crate::error::{Error, Result};
use crate::imap::{ImapSession, Search};
use crate::mime::build::{LoadedAttachment, Purpose, build, envelope};
use crate::secrets::Secret;
use crate::smtp::Mailer;

pub(crate) struct OpEnv<'a, M> {
    pub cx: &'a Ctx<'a>,
    pub mailer: &'a M,
    pub account: &'a Account,
    pub password: &'a Secret,
    pub cache_dir: &'a Path,
}

#[derive(Debug, Default)]
pub(crate) struct Executed {
    pub result: OpResult,
    /// Folders to sync soon (a move whose new UIDs are unknown).
    pub sync_folders: Vec<Id>,
    pub sent_draft: Option<Id>,
    /// Marker of a finished SMTP send; delete it once the op is marked done.
    pub sent_marker: Option<PathBuf>,
}

fn not_found(e: &Error) -> bool {
    matches!(e, Error::Store(stoke_core::Error::NotFound { .. }))
}

/// Selects a folder; `false` when the server says it does not exist.
async fn select_or_skip<S: ImapSession>(session: &mut S, path: &str) -> Result<bool> {
    if session.selected() == Some(path) {
        return Ok(true);
    }
    match session.select(path).await {
        Ok(_) => Ok(true),
        Err(Error::Rejected(_)) => Ok(false),
        Err(e) => Err(e),
    }
}

/// (folder id, path) → (message id, uid), for messages whose location is known or found.
type Grouped = BTreeMap<(Id, String), Vec<(Id, u32)>>;

async fn locate<S: ImapSession>(cx: &Ctx<'_>, session: &mut S, ids: &[Id]) -> Result<Grouped> {
    let ids = ids.to_vec();
    let locs = db(cx.store, move |s| s.message_locations(&ids)).await?;
    let mut out: Grouped = BTreeMap::new();
    for loc in locs {
        if let Some(uid) = resolve_uid(cx, session, &loc).await? {
            out.entry((loc.folder_id, loc.folder_path.clone()))
                .or_default()
                .push((loc.message_id, uid));
        }
    }
    Ok(out)
}

async fn delete_uids<S: ImapSession>(session: &mut S, path: &str, uids: &[u32]) -> Result<()> {
    if uids.is_empty() || !select_or_skip(session, path).await? {
        return Ok(());
    }
    session.store_flags(uids, &[ImapFlag::Deleted], &[]).await?;
    session.expunge(uids).await
}

async fn load_attachments(rec: &DraftRecord, strict: bool) -> Result<Vec<LoadedAttachment>> {
    let mut out = Vec::with_capacity(rec.attachments.len());
    for a in &rec.attachments {
        match tokio::fs::read(&a.path).await {
            Ok(bytes) => out.push(LoadedAttachment {
                filename: a.attachment.filename.clone(),
                mime: a.attachment.mime.clone(),
                bytes,
            }),
            Err(_) if strict => {
                return Err(Error::Invalid(format!(
                    "Der Anhang «{}» fehlt.",
                    a.attachment.filename
                )));
            }
            Err(_) => tracing::warn!(draft = rec.draft.id, "draft attachment missing on disk"),
        }
    }
    Ok(out)
}

/// The UID of a just appended message: APPENDUID, or a search for its Message-ID.
async fn appended_uid<S: ImapSession>(
    session: &mut S,
    path: &str,
    from_server: Option<u32>,
    message_id: &str,
) -> Result<Option<u32>> {
    if from_server.is_some() {
        return Ok(from_server);
    }
    ensure_selected(session, path).await?;
    Ok(session
        .search(&Search::MessageId(message_id.to_owned()))
        .await?
        .last()
        .copied())
}

pub(crate) async fn execute<S: ImapSession, M: Mailer>(
    env: &OpEnv<'_, M>,
    session: &mut S,
    op: &Op,
) -> Result<Executed> {
    let cx = env.cx;
    let mut done = Executed::default();
    match &op.payload {
        OpPayload::SetFlags {
            message_ids,
            add,
            remove,
        } => {
            for ((_, path), items) in locate(cx, session, message_ids).await? {
                if !select_or_skip(session, &path).await? {
                    continue;
                }
                let uids: Vec<u32> = items.iter().map(|(_, u)| *u).collect();
                session.store_flags(&uids, add, remove).await?;
            }
        }
        OpPayload::Move {
            message_ids,
            to_folder_id,
        } => {
            let to = *to_folder_id;
            let target = match db(cx.store, move |s| s.folder_get(to)).await {
                Ok(f) => f,
                Err(e) if not_found(&e) => {
                    return Err(Error::Invalid(
                        "Der Zielordner existiert nicht mehr.".into(),
                    ));
                }
                Err(e) => return Err(e),
            };
            let mut moved: Vec<(Id, u32)> = Vec::new();
            for ((folder_id, path), items) in locate(cx, session, message_ids).await? {
                if folder_id == target.id {
                    // Already there; keep the known UID.
                    moved.extend(items);
                    continue;
                }
                if !select_or_skip(session, &path).await? {
                    continue;
                }
                let uids: Vec<u32> = items.iter().map(|(_, u)| *u).collect();
                let pairs = if session.capabilities().move_command() {
                    session.move_messages(&uids, &target.path).await?
                } else {
                    let pairs = session.copy_messages(&uids, &target.path).await?;
                    session
                        .store_flags(&uids, &[ImapFlag::Deleted], &[])
                        .await?;
                    session.expunge(&uids).await?;
                    pairs
                };
                for (old, new) in pairs {
                    if let Some((id, _)) = items.iter().find(|(_, u)| *u == old) {
                        moved.push((*id, new));
                    }
                }
            }
            if moved.len() < message_ids.len() {
                done.sync_folders.push(target.id);
            }
            done.result.moved_uids = moved;
        }
        OpPayload::Delete { folder_id, uids } => {
            let id = *folder_id;
            match db(cx.store, move |s| s.folder_get(id)).await {
                Ok(f) => delete_uids(session, &f.path, uids).await?,
                Err(e) if not_found(&e) => {}
                Err(e) => return Err(e),
            }
        }
        OpPayload::DeleteDraft { folder_id, uid } => {
            let id = *folder_id;
            match db(cx.store, move |s| s.folder_get(id)).await {
                Ok(f) => delete_uids(session, &f.path, &[*uid]).await?,
                Err(e) if not_found(&e) => {}
                Err(e) => return Err(e),
            }
        }
        OpPayload::AppendDraft { draft_id } => {
            let id = *draft_id;
            let rec = match db(cx.store, move |s| s.draft_record(id)).await {
                Ok(r) => r,
                Err(e) if not_found(&e) => return Ok(done),
                Err(e) => return Err(e),
            };
            let account = env.account.id;
            let Some(drafts) = db(cx.store, move |s| {
                s.folder_by_role(account, FolderRole::Drafts)
            })
            .await?
            else {
                return Ok(done);
            };
            let attachments = load_attachments(&rec, false).await?;
            let raw = build(&rec, &attachments, SystemTime::now(), Purpose::Draft)?;
            let from_server = session
                .append(&drafts.path, &[ImapFlag::Draft, ImapFlag::Seen], &raw)
                .await?;
            let uid =
                appended_uid(session, &drafts.path, from_server, &rec.message_id_header).await?;
            if let Some(uid) = uid {
                // Stored now so that `ops_mark_done` sees this copy and drops the older ones.
                ensure_selected(session, &drafts.path).await?;
                fetch_and_store(cx, session, drafts.id, &[uid]).await?;
            }
            done.result.appended_uid = uid;
        }
        OpPayload::Send { draft_id } => {
            let id = *draft_id;
            let rec = match db(cx.store, move |s| s.draft_record(id)).await {
                Ok(r) => r,
                Err(e) if not_found(&e) => return Ok(done),
                Err(e) => return Err(e),
            };
            let marker = env
                .cache_dir
                .join("outbox")
                .join(format!("op-{}.eml", op.id));
            // A marker means SMTP already accepted this op's mail (the app stopped before the
            // op was marked done): never send twice.
            let sent_copy = match tokio::fs::read(&marker).await {
                Ok(copy) => copy,
                Err(_) => {
                    let to = envelope(&rec)?;
                    let attachments = load_attachments(&rec, true).await?;
                    let date = SystemTime::now();
                    let smtp = build(&rec, &attachments, date, Purpose::Send)?;
                    let copy = build(&rec, &attachments, date, Purpose::SentCopy)?;
                    env.mailer
                        .send(&env.account.smtp, env.password, &to, &smtp)
                        .await
                        .map_err(|e| {
                            // An SMTP outage must not tear down the IMAP session.
                            if e.is_connection() {
                                Error::Unavailable(e.to_string())
                            } else {
                                e
                            }
                        })?;
                    if let Some(dir) = marker.parent()
                        && tokio::fs::create_dir_all(dir).await.is_ok()
                    {
                        let _ = tokio::fs::write(&marker, &copy).await;
                    }
                    copy
                }
            };
            if let Err(e) = file_sent_copy(env, session, &rec, &sent_copy).await {
                tracing::warn!(draft = rec.draft.id, error = %e, "could not file sent copy");
            }
            done.sent_draft = Some(rec.draft.id);
            done.sent_marker = Some(marker);
        }
    }
    Ok(done)
}

/// Puts the sent message into the Sent folder unless the server already did.
async fn file_sent_copy<S: ImapSession, M>(
    env: &OpEnv<'_, M>,
    session: &mut S,
    rec: &DraftRecord,
    copy: &[u8],
) -> Result<()> {
    let cx = env.cx;
    let account = env.account.id;
    let Some(sent) = db(cx.store, move |s| {
        s.folder_by_role(account, FolderRole::Sent)
    })
    .await?
    else {
        return Ok(());
    };
    ensure_selected(session, &sent.path).await?;
    let mid = rec.message_id_header.clone();
    let mut uid = session
        .search(&Search::MessageId(mid.clone()))
        .await?
        .last()
        .copied();
    if uid.is_none() {
        let from_server = session.append(&sent.path, &[ImapFlag::Seen], copy).await?;
        uid = appended_uid(session, &sent.path, from_server, &mid).await?;
    }
    if let Some(uid) = uid {
        ensure_selected(session, &sent.path).await?;
        fetch_and_store(cx, session, sent.id, &[uid]).await?;
    }
    Ok(())
}
