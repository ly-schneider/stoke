//! Syncing one folder: UIDVALIDITY, new mail, deletions, flags, and back-fill of older mail.
//!
//! The local UIDs are compared with the server, so nothing but the folder's sync state needs
//! to survive a restart: a sync that stopped half-way finds the missing UIDs again.

use std::collections::HashSet;

use stoke_core::types::{Folder, Id};
use stoke_core::{FolderSyncState, RemoteFlags};

use super::{Ctx, db, fetch_and_store, now_ms};
use crate::error::Result;
use crate::imap::{FlagScope, FlagState, ImapSession, Search};

#[derive(Debug, Default)]
pub(crate) struct FolderSync {
    /// The folder had no sync state (first sync, or after a UIDVALIDITY change).
    pub first_sync: bool,
    pub reset: bool,
    /// New first copies that arrived since the last sync.
    pub arrived: Vec<Id>,
    /// Messages inserted now (arrivals and the newest window), newest first.
    pub inserted: Vec<Id>,
    /// UIDs still to fetch, newest first.
    pub backfill: Vec<u32>,
}

fn desc(mut uids: Vec<u32>) -> Vec<u32> {
    uids.sort_unstable_by(|a, b| b.cmp(a));
    uids.dedup();
    uids
}

/// Syncs a folder. `queued` is the back-fill the caller still holds for it; `window` is how
/// many of the missing messages to fetch now (newest first) before handing the rest back.
pub(crate) async fn sync_folder<S: ImapSession>(
    cx: &Ctx<'_>,
    session: &mut S,
    folder: &Folder,
    window: usize,
    queued: &[u32],
) -> Result<FolderSync> {
    let folder_id = folder.id;
    let status = session.select(&folder.path).await?;
    let mut out = FolderSync::default();
    let mut state = db(cx.store, move |s| s.folder_sync_state(folder_id)).await?;
    let mut queued: Vec<u32> = queued.to_vec();
    // UIDNEXT never decreases while UIDVALIDITY holds (RFC 3501). Some servers keep the
    // UIDVALIDITY of a folder that was deleted and recreated, and number from 1 again.
    let uidnext_went_back = state
        .uidnext
        .zip(status.uidnext)
        .is_some_and(|(before, now)| now < before);
    if state.uidvalidity.is_some_and(|v| v != status.uidvalidity) || uidnext_went_back {
        tracing::info!(folder = %folder.path, "UIDs were reassigned, refetching");
        db(cx.store, move |s| s.folder_uid_recovery_begin(folder_id)).await?;
        cx.mail_changed(Vec::new());
        state = FolderSyncState::default();
        queued.clear();
        out.reset = true;
    }
    let first = state.uidvalidity.is_none();
    out.first_sync = first;
    let recovery = db(cx.store, move |s| {
        s.folder_uid_recovery_started_at(folder_id)
    })
    .await?;
    tracing::debug!(
        folder = %folder.path,
        exists = status.exists,
        uidnext = ?status.uidnext,
        known_uidnext = ?state.uidnext,
        modseq = ?status.highestmodseq,
        known_modseq = ?state.highestmodseq,
        "sync folder"
    );
    let local: HashSet<u32> = db(cx.store, move |s| s.folder_uids(folder_id))
        .await?
        .into_iter()
        .collect();
    queued.retain(|u| !local.contains(u));

    let mut arrivals: Vec<u32> = Vec::new();
    if let (false, Some(prev)) = (first, state.uidnext)
        && status.exists > 0
        && status.uidnext.is_none_or(|n| n > prev)
    {
        // `UID n:*` also matches the highest UID when nothing is above n.
        arrivals = desc(
            session
                .search(&Search::UidFrom(prev))
                .await?
                .into_iter()
                .filter(|u| *u >= prev && !local.contains(u))
                .collect(),
        );
    }

    tracing::debug!(folder = %folder.path, ?arrivals, "arrivals");
    let mut pending: Option<HashSet<u32>> = None;
    let mut consistent = true;
    let expected = local.len() + arrivals.len() + queued.len();
    if first || status.exists as usize != expected {
        let server: Vec<u32> = if status.exists == 0 {
            Vec::new()
        } else {
            // ALL, not UNDELETED: Apache James misses live messages in UNDELETED after a
            // MOVE. Messages flagged \Deleted are dropped by the flag sync and the fetch.
            session.search(&Search::All).await?
        };
        // Apache James updates EXISTS and UIDNEXT before its search index: a search that
        // finds fewer messages than EXISTS says this answer is not complete yet.
        consistent = server.len() >= status.exists as usize;
        let on_server: HashSet<u32> = server.iter().copied().collect();
        let pending_uids: HashSet<u32> = db(cx.store, move |s| s.folder_pending_uids(folder_id))
            .await?
            .into_iter()
            .collect();
        let vanished: Vec<u32> = local
            .iter()
            .copied()
            .filter(|u| !on_server.contains(u) && !pending_uids.contains(u))
            .collect();
        if !vanished.is_empty() {
            let threads = db(cx.store, move |s| {
                s.messages_remove_uids(folder_id, &vanished)
            })
            .await?;
            cx.mail_changed(threads);
        }
        arrivals.retain(|u| on_server.contains(u));
        let arriving: HashSet<u32> = arrivals.iter().copied().collect();
        queued = desc(
            server
                .into_iter()
                .filter(|u| !local.contains(u) && !arriving.contains(u))
                .collect(),
        );
        pending = Some(pending_uids);
    }

    let take = window.min(queued.len());
    let window_uids: Vec<u32> = queued.drain(..take).collect();
    let mut fetch_now = arrivals;
    fetch_now.extend(window_uids);
    for chunk in fetch_now.chunks(cx.config.batch_size.max(1)) {
        let report = fetch_and_store(cx, session, folder_id, chunk).await?;
        let mut inserted = report.inserted;
        inserted.sort_unstable_by_key(|m| std::cmp::Reverse(m.uid));
        for m in inserted {
            if m.first_copy && m.arrived_new {
                out.arrived.push(m.id);
            }
            out.inserted.push(m.id);
        }
    }
    out.backfill = queued;

    if !first && !local.is_empty() && status.exists > 0 {
        let changes = match (
            session.capabilities().condstore(),
            state.highestmodseq,
            status.highestmodseq,
        ) {
            (true, Some(old), Some(new)) => {
                if i64::try_from(new).ok() == Some(old) {
                    None
                } else {
                    let since = u64::try_from(old).unwrap_or(0);
                    Some(session.fetch_flags(&FlagScope::All, Some(since)).await?)
                }
            }
            _ => {
                let mut recent: Vec<u32> = local.iter().copied().collect();
                recent.sort_unstable_by(|a, b| b.cmp(a));
                recent.truncate(cx.config.flag_window);
                Some(session.fetch_flags(&FlagScope::Uids(recent), None).await?)
            }
        };
        if let Some(changes) = changes {
            let pending = match pending {
                Some(p) => p,
                None => db(cx.store, move |s| s.folder_pending_uids(folder_id))
                    .await?
                    .into_iter()
                    .collect(),
            };
            apply_flags(cx, folder_id, changes, &pending).await?;
        }
    }

    let max_uid = local.iter().copied().chain(fetch_now.iter().copied()).max();
    let new_state = FolderSyncState {
        uidvalidity: Some(status.uidvalidity),
        // Kept back while the server's answers do not add up, so that the next sync still
        // reports what arrives in between as new.
        uidnext: if consistent {
            status.uidnext.or_else(|| max_uid.map(|m| m + 1))
        } else {
            state.uidnext
        },
        highestmodseq: status.highestmodseq.and_then(|m| i64::try_from(m).ok()),
        synced_at: Some(now_ms()),
    };
    db(cx.store, move |s| {
        s.folder_set_sync_state(folder_id, &new_state)
    })
    .await?;
    if recovery.is_some() && out.backfill.is_empty() && consistent {
        let threads = db(cx.store, move |s| s.folder_uid_recovery_finish(folder_id)).await?;
        if !threads.is_empty() {
            cx.mail_changed(threads);
        }
    }
    Ok(out)
}

/// Writes flag changes; a message the server now flags `\Deleted` is removed locally unless
/// a local op still targets it.
async fn apply_flags(
    cx: &Ctx<'_>,
    folder_id: Id,
    changes: Vec<FlagState>,
    pending: &HashSet<u32>,
) -> Result<()> {
    let (gone, live): (Vec<FlagState>, Vec<FlagState>) =
        changes.into_iter().partition(|c| c.deleted);
    let updates: Vec<RemoteFlags> = live
        .iter()
        .map(|c| RemoteFlags {
            uid: c.uid,
            flags: c.flags,
            modseq: c.modseq.and_then(|m| i64::try_from(m).ok()),
        })
        .collect();
    let mut threads = Vec::new();
    if !updates.is_empty() {
        threads.extend(
            db(cx.store, move |s| {
                s.messages_apply_remote_flags(folder_id, &updates)
            })
            .await?,
        );
    }
    let gone: Vec<u32> = gone
        .iter()
        .map(|c| c.uid)
        .filter(|u| !pending.contains(u))
        .collect();
    if !gone.is_empty() {
        threads.extend(db(cx.store, move |s| s.messages_remove_uids(folder_id, &gone)).await?);
    }
    if !threads.is_empty() {
        threads.sort_unstable();
        threads.dedup();
        cx.mail_changed(threads);
    }
    Ok(())
}

/// Fetches the next batch of older mail. The UIDs leave `queue` only once stored, so a lost
/// connection loses nothing. Returns how many UIDs were handled.
pub(crate) async fn backfill<S: ImapSession>(
    cx: &Ctx<'_>,
    session: &mut S,
    folder: &Folder,
    queue: &mut Vec<u32>,
) -> Result<usize> {
    if queue.is_empty() {
        return Ok(0);
    }
    if session.selected() != Some(folder.path.as_str()) {
        let folder_id = folder.id;
        let status = session.select(&folder.path).await?;
        let state = db(cx.store, move |s| s.folder_sync_state(folder_id)).await?;
        if state.uidvalidity != Some(status.uidvalidity) {
            // The next folder sync resets and starts over.
            queue.clear();
            return Ok(0);
        }
    }
    let take = cx.config.batch_size.max(1).min(queue.len());
    let batch: Vec<u32> = queue[..take].to_vec();
    fetch_and_store(cx, session, folder.id, &batch).await?;
    queue.drain(..take);
    Ok(take)
}
