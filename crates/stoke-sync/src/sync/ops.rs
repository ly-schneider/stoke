//! Running one op of the queue against the server.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use mail_parser::MessageParser;
use stoke_core::types::{Account, FolderRole, Id};
use stoke_core::{DraftRecord, FolderSyncState, ImapFlag, Op, OpPayload, OpResult, OpStatus};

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
    pub sent_draft: Option<(Id, Vec<PathBuf>)>,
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

async fn mark_deleted<S: ImapSession>(session: &mut S, path: &str, uids: &[u32]) -> Result<bool> {
    if uids.is_empty() || !select_or_skip(session, path).await? {
        return Ok(false);
    }
    session.store_flags(uids, &[ImapFlag::Deleted], &[]).await?;
    Ok(true)
}

async fn delete_uids<S: ImapSession>(session: &mut S, path: &str, uids: &[u32]) -> Result<()> {
    if mark_deleted(session, path, uids).await? && session.capabilities().uid_expunge() {
        session.expunge(uids).await?;
    }
    Ok(())
}

async fn delete_forever<S: ImapSession>(session: &mut S, path: &str, uids: &[u32]) -> Result<()> {
    if !mark_deleted(session, path, uids).await? {
        return Ok(());
    }
    if !session.capabilities().uid_expunge() {
        return Err(Error::Invalid(
            "Der Server hat die Nachricht als gelöscht markiert, unterstützt aber kein gezieltes endgültiges Löschen.".into(),
        ));
    }
    session.expunge(uids).await
}

async fn select_uid_generation<S: ImapSession>(
    cx: &Ctx<'_>,
    session: &mut S,
    folder_id: Id,
    path: &str,
) -> Result<()> {
    if !uid_generation_matches(cx, session, folder_id, path).await? {
        return Err(Error::MessageGone);
    }
    Ok(())
}

async fn uid_generation_matches<S: ImapSession>(
    cx: &Ctx<'_>,
    session: &mut S,
    folder_id: Id,
    path: &str,
) -> Result<bool> {
    let status = session.select(path).await?;
    let state = db(cx.store, move |s| s.folder_sync_state(folder_id)).await?;
    let recovering = db(cx.store, move |s| {
        s.folder_uid_recovery_started_at(folder_id)
    })
    .await?
    .is_some();
    let uidnext_went_back = state
        .uidnext
        .zip(status.uidnext)
        .is_some_and(|(before, now)| now < before);
    Ok(!recovering && state.uidvalidity == Some(status.uidvalidity) && !uidnext_went_back)
}

async fn remember_initial_uid_generation<S: ImapSession>(
    cx: &Ctx<'_>,
    session: &mut S,
    folder_id: Id,
    path: &str,
) -> Result<()> {
    let id = folder_id;
    let state = db(cx.store, move |s| s.folder_sync_state(id)).await?;
    let recovering = db(cx.store, move |s| {
        s.folder_uid_recovery_started_at(folder_id)
    })
    .await?
    .is_some();
    if recovering {
        return Err(Error::Unavailable(
            "Der Ordner wird wegen neu vergebener UIDs erneut synchronisiert.".into(),
        ));
    }
    if state.uidvalidity.is_some() {
        if !uid_generation_matches(cx, session, folder_id, path).await? {
            return Err(Error::Unavailable(
                "Der Ordner wird wegen neu vergebener UIDs erneut synchronisiert.".into(),
            ));
        }
        return Ok(());
    }
    if state.synced_at.is_some() {
        return Err(Error::Unavailable(
            "Die UID-Generation des Ordners ist noch nicht bekannt.".into(),
        ));
    }
    let status = session.select(path).await?;
    let new_state = FolderSyncState {
        uidvalidity: Some(status.uidvalidity),
        uidnext: status.uidnext,
        highestmodseq: status.highestmodseq.and_then(|m| i64::try_from(m).ok()),
        synced_at: None,
    };
    db(cx.store, move |s| {
        s.folder_set_sync_state(folder_id, &new_state)
    })
    .await?;
    Ok(())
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
    if matches!(
        &op.payload,
        OpPayload::Delete { .. } | OpPayload::DeleteDraft { .. }
    ) {
        let op_id = op.id;
        let status = db(cx.store, move |s| s.op_get(op_id)).await?.status;
        if status != OpStatus::Running {
            return Err(Error::Invalid(
                "Dieser Auftrag wurde wegen einer UID-Neuvergabe verworfen.".into(),
            ));
        }
    }
    let mut done = Executed::default();
    match &op.payload {
        OpPayload::SetFlags {
            message_ids,
            add,
            remove,
        } => {
            for ((folder_id, path), items) in locate(cx, session, message_ids).await? {
                if !uid_generation_matches(cx, session, folder_id, &path).await? {
                    return Err(Error::Unavailable(
                        "Der Ordner wird wegen neu vergebener UIDs erneut synchronisiert.".into(),
                    ));
                }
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
                if !uid_generation_matches(cx, session, folder_id, &path).await? {
                    return Err(Error::Unavailable(
                        "Der Ordner wird wegen neu vergebener UIDs erneut synchronisiert.".into(),
                    ));
                }
                if !select_or_skip(session, &path).await? {
                    continue;
                }
                let uids: Vec<u32> = items.iter().map(|(_, u)| *u).collect();
                if !select_or_skip(session, &target.path).await? {
                    return Err(Error::Rejected(format!(
                        "TRYCREATE: Der Zielordner «{}» existiert nicht mehr.",
                        target.path
                    )));
                }
                remember_initial_uid_generation(cx, session, target.id, &target.path).await?;
                if !select_or_skip(session, &path).await? {
                    continue;
                }
                let pairs = if session.capabilities().move_command() {
                    session.move_messages(&uids, &target.path).await?
                } else {
                    let pairs = session.copy_messages(&uids, &target.path).await?;
                    session
                        .store_flags(&uids, &[ImapFlag::Deleted], &[])
                        .await?;
                    if session.capabilities().uid_expunge() {
                        session.expunge(&uids).await?;
                    }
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
                Ok(f) => {
                    select_uid_generation(cx, session, id, &f.path).await?;
                    delete_forever(session, &f.path, uids).await?;
                }
                Err(e) if not_found(&e) => {}
                Err(e) => return Err(e),
            }
        }
        OpPayload::DeleteDraft { folder_id, uid } => {
            let id = *folder_id;
            match db(cx.store, move |s| s.folder_get(id)).await {
                Ok(f) => {
                    select_uid_generation(cx, session, id, &f.path).await?;
                    delete_uids(session, &f.path, &[*uid]).await?;
                }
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
            remember_initial_uid_generation(cx, session, drafts.id, &drafts.path).await?;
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
            let marker = sent_marker(env.cache_dir, op.id, op.created_at);
            let sending = sending_marker(env.cache_dir, op.id, op.created_at);
            let mut marker_to_remove = marker.clone();
            // `.eml`: SMTP accepted this op's mail (the app stopped before the op was marked
            // done), so file it, never send again. `.sending`: an earlier attempt handed the
            // mail over and then lost its answer or the app died; it may have arrived.
            let sent_copy = match tokio::fs::read(&marker).await {
                Ok(copy) => copy,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    if marker_is_current(&sending, op.created_at).await? {
                        return Err(Error::SendUnclear);
                    }
                    let legacy_sent = legacy_sent_marker(env.cache_dir, op.id);
                    let legacy_copy = if marker_is_current(&legacy_sent, op.created_at).await? {
                        match tokio::fs::read(&legacy_sent).await {
                            Ok(copy) if complete_sent_copy(&copy, &rec.message_id_header) => {
                                Some(copy)
                            }
                            Ok(copy) if MessageParser::new().parse(&copy).is_none() => {
                                return Err(Error::SendUnclear);
                            }
                            Ok(_) => None,
                            Err(_) => return Err(Error::SendUnclear),
                        }
                    } else {
                        None
                    };
                    if let Some(copy) = legacy_copy {
                        marker_to_remove = legacy_sent;
                        copy
                    } else {
                        let legacy_sending = legacy_sending_marker(env.cache_dir, op.id);
                        if marker_is_current(&legacy_sending, op.created_at).await? {
                            return Err(Error::SendUnclear);
                        }
                        send_smtp(env, &rec, &marker, &sending).await?
                    }
                }
                Err(_) => return Err(Error::SendUnclear),
            };
            if let Err(e) = file_sent_copy(env, session, &rec, &sent_copy).await {
                tracing::warn!(draft = rec.draft.id, error = %e, "could not file sent copy");
            }
            done.sent_draft = Some((
                rec.draft.id,
                rec.attachments
                    .iter()
                    .map(|a| PathBuf::from(&a.path))
                    .collect(),
            ));
            done.sent_marker = Some(marker_to_remove);
        }
    }
    Ok(done)
}

/// The copy of a mail SMTP accepted, kept until its op is marked done.
pub(crate) fn sent_marker(cache_dir: &Path, op_id: Id, created_at: i64) -> PathBuf {
    cache_dir
        .join("outbox")
        .join(format!("op-{op_id}-{created_at}.eml"))
}

/// Exists while a mail is being handed over to SMTP.
pub(crate) fn sending_marker(cache_dir: &Path, op_id: Id, created_at: i64) -> PathBuf {
    cache_dir
        .join("outbox")
        .join(format!("op-{op_id}-{created_at}.sending"))
}

pub(crate) fn sent_marker_temp(cache_dir: &Path, op_id: Id, created_at: i64) -> PathBuf {
    temporary_marker(&sent_marker(cache_dir, op_id, created_at))
}

fn legacy_sent_marker(cache_dir: &Path, op_id: Id) -> PathBuf {
    cache_dir.join("outbox").join(format!("op-{op_id}.eml"))
}

fn legacy_sending_marker(cache_dir: &Path, op_id: Id) -> PathBuf {
    cache_dir.join("outbox").join(format!("op-{op_id}.sending"))
}

async fn marker_is_current(path: &Path, created_at: i64) -> Result<bool> {
    let metadata = match tokio::fs::metadata(path).await {
        Ok(metadata) => metadata,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(_) => return Err(Error::SendUnclear),
    };
    let modified = metadata.modified().map_err(|_| Error::SendUnclear)?;
    let modified = modified
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_err(|_| Error::SendUnclear)?
        .as_millis();
    Ok(modified >= u128::try_from(created_at).unwrap_or(0))
}

fn complete_sent_copy(copy: &[u8], message_id: &str) -> bool {
    copy.ends_with(b"\r\n")
        && MessageParser::new()
            .parse(copy)
            .is_some_and(|mail| mail.root().message_id() == Some(message_id))
}

async fn send_smtp<M: Mailer>(
    env: &OpEnv<'_, M>,
    rec: &DraftRecord,
    marker: &Path,
    sending: &Path,
) -> Result<Vec<u8>> {
    let to = envelope(rec)?;
    let attachments = load_attachments(rec, true).await?;
    let date = SystemTime::now();
    let smtp = build(rec, &attachments, date, Purpose::Send)?;
    let copy = build(rec, &attachments, date, Purpose::SentCopy)?;
    if let Some(dir) = sending.parent() {
        tokio::fs::create_dir_all(dir)
            .await
            .map_err(|e| Error::from_io(&e))?;
    }
    tokio::fs::write(sending, b"")
        .await
        .map_err(|e| Error::from_io(&e))?;
    let sent = env
        .mailer
        .send(&env.account.smtp, env.password, &to, &smtp)
        .await;
    match sent {
        Ok(()) => {
            persist_sent_marker(marker, &copy).await?;
            let _ = tokio::fs::remove_file(sending).await;
        }
        Err(Error::SendUnclear) => return Err(Error::SendUnclear),
        Err(e) => {
            let _ = tokio::fs::remove_file(sending).await;
            return Err(if e.is_connection() {
                Error::Unavailable(e.to_string())
            } else {
                e
            });
        }
    }
    Ok(copy)
}

fn temporary_marker(marker: &Path) -> PathBuf {
    let mut path = marker.as_os_str().to_owned();
    path.push(".tmp");
    PathBuf::from(path)
}

async fn persist_sent_marker(marker: &Path, copy: &[u8]) -> Result<()> {
    let temporary = temporary_marker(marker);
    tokio::fs::write(&temporary, copy)
        .await
        .map_err(|_| Error::SendUnclear)?;
    tokio::fs::rename(&temporary, marker)
        .await
        .map_err(|_| Error::SendUnclear)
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
