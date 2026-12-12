//! Which activity entries this process wrote, and what kind of change each one is.
//!
//! Core logs every MCP change, but only thread actions and undo return the entry id, and an
//! `ActivityEntry` does not say what kind of change it records. Undo needs the kind to check
//! the right permission, so the server remembers it for the entries it wrote itself.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use stoke_core::{Actor, Id, Store};

use crate::error::ToolError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Mail,
    Draft,
    Rule,
    Contact,
}

#[derive(Debug, Default)]
pub struct Journal {
    writes: Mutex<()>,
    kinds: Mutex<HashMap<Id, Kind>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    // The guarded data stays consistent when a holder panics: it only ever inserts.
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// How many recent entries are compared before and after a write.
const WINDOW: u32 = 200;

impl Journal {
    pub fn note(&self, id: Id, kind: Kind) {
        lock(&self.kinds).insert(id, kind);
    }

    pub fn kind(&self, id: Id) -> Option<Kind> {
        lock(&self.kinds).get(&id).copied()
    }

    /// Runs a core write that logs activity without returning the entry id, and returns the
    /// MCP entries that appeared meanwhile, newest first. Writes from this process are
    /// serialised; another `stoke mcp` process writing at the same instant could be
    /// attributed here, which only affects which ids are reported.
    pub fn logged<T>(
        &self,
        store: &Store,
        kind: Kind,
        write: impl FnOnce() -> stoke_core::Result<T>,
    ) -> Result<(T, Vec<Id>), ToolError> {
        let _serial = lock(&self.writes);
        let before = newest_id(store)?;
        let value = write()?;
        let ids: Vec<Id> = store
            .activity_list(WINDOW)?
            .into_iter()
            .filter(|e| e.actor == Actor::Mcp && e.id > before)
            .map(|e| e.id)
            .collect();
        for &id in &ids {
            self.note(id, kind);
        }
        Ok((value, ids))
    }

    /// Thread actions return their entry; this keeps them in the same order as other writes.
    pub fn serial<T>(&self, write: impl FnOnce() -> Result<T, ToolError>) -> Result<T, ToolError> {
        let _serial = lock(&self.writes);
        write()
    }
}

fn newest_id(store: &Store) -> Result<Id, ToolError> {
    Ok(store
        .activity_list(WINDOW)?
        .iter()
        .map(|e| e.id)
        .max()
        .unwrap_or(0))
}
