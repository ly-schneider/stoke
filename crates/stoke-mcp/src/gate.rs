//! The only way the tools reach the store. Every method checks the global switch it needs and
//! every account it touches, using an [`Access`] snapshot taken for this one call.
//!
//! The gate decides what Claude may see and hands core the visible account ids; core's
//! `_scoped` reads keep everything else out of pages, counts and searches. An id that belongs
//! to a hidden account is reported as not found. Changes need the account at "Sortieren"
//! (triage) and go through core with `Origin::Mcp`, so core writes the activity entry and
//! queues the IMAP op.

use std::collections::BTreeMap;

use stoke_core::{
    Account, ActivityEntry, ActivityKind, ActivityRef, Actor, ComposeMode, Contact, ContactDetail,
    ContactFilter, ContactInput, ContactPatch, Draft, DraftFields, DraftInput, Folder, FolderRole,
    Id, MailboxView, McpAccess, MessageRecord, OpPayload, OpStatus, Origin, Rule, RuleAction,
    RuleInput, Store, ThreadAction, ThreadFilter, ThreadPage, ThreadQuery, ThreadSummary,
    UnifiedRole,
};

use crate::access::{Access, Permission};
use crate::error::ToolError;

type Result<T> = std::result::Result<T, ToolError>;

const MAX_THREADS_PER_CHANGE: usize = 100;

pub struct Gate<'a> {
    store: &'a Store,
    access: Access,
}

/// Which threads to list.
#[derive(Debug, Clone, Copy)]
pub enum ThreadScope {
    Folder(Id),
    Mailbox {
        role: UnifiedRole,
        account: Option<Id>,
    },
}

#[derive(Debug, Default)]
pub struct ChangeReport {
    pub activity_ids: Vec<Id>,
    pub thread_ids: Vec<Id>,
    pub messages_changed: usize,
}

pub struct ContactView {
    pub detail: ContactDetail,
    /// `None` when reading mail is not allowed.
    pub recent: Option<Vec<ThreadSummary>>,
}

fn ids_of(refs: Vec<ActivityRef>) -> Vec<Id> {
    refs.into_iter().map(|r| r.id).collect()
}

impl<'a> Gate<'a> {
    pub fn open(store: &'a Store) -> Result<Gate<'a>> {
        Ok(Gate {
            store,
            access: Access::load(store)?,
        })
    }

    pub fn access(&self) -> &Access {
        &self.access
    }

    fn scope(&self) -> &[Id] {
        self.access.visible_ids()
    }

    /// Runs a core write and returns the activity entries it wrote. Core only reports writes
    /// made on this thread, and a tool call runs on one blocking thread from start to end.
    fn logged<T>(&self, write: impl FnOnce() -> stoke_core::Result<T>) -> Result<(T, Vec<Id>)> {
        let (value, refs) = self.store.capture_activity(write)?;
        Ok((value, ids_of(refs)))
    }

    // ---------- lookups that hide what Claude may not see ----------

    fn visible_thread(&self, id: Id) -> Result<ThreadSummary> {
        let summary = self.store.thread_summary(id)?;
        if !self.access.is_visible(summary.account_id) {
            return Err(ToolError::not_found("thread", id));
        }
        Ok(summary)
    }

    fn visible_message(&self, id: Id) -> Result<MessageRecord> {
        let rec = self.store.message_get(id)?;
        if !self.access.is_visible(rec.account_id) {
            return Err(ToolError::not_found("message", id));
        }
        Ok(rec)
    }

    fn visible_folder(&self, id: Id) -> Result<Folder> {
        let folder = self.store.folder_get(id)?;
        if !self.access.is_visible(folder.account_id) {
            return Err(ToolError::not_found("folder", id));
        }
        Ok(folder)
    }

    fn visible_draft(&self, id: Id) -> Result<Draft> {
        let draft = self.store.draft_get(id)?;
        if !self.access.is_visible(draft.account_id) {
            return Err(ToolError::not_found("draft", id));
        }
        Ok(draft)
    }

    fn visible_rule(&self, id: Id) -> Result<Rule> {
        self.store
            .rules_list()?
            .into_iter()
            .find(|r| r.id == id && r.account_id.is_none_or(|a| self.access.is_visible(a)))
            .ok_or(ToolError::not_found("rule", id))
    }

    // ---------- reading mail ----------

    pub fn accounts(&self) -> Result<Vec<&Account>> {
        self.access.require(Permission::Read)?;
        Ok(self.access.visible_accounts().collect())
    }

    pub fn folders(&self, account: Option<Id>) -> Result<Vec<Folder>> {
        self.access.require(Permission::Read)?;
        if let Some(a) = account {
            self.access.visible(a)?;
        }
        Ok(self
            .store
            .folders_list()?
            .into_iter()
            .filter(|f| self.access.is_visible(f.account_id))
            .filter(|f| account.is_none_or(|a| f.account_id == a))
            .collect())
    }

    /// One page with counts, both limited to what Claude may see (or to one account).
    pub fn threads(
        &self,
        scope: ThreadScope,
        filter: ThreadFilter,
        limit: u32,
        cursor: Option<String>,
    ) -> Result<ThreadPage> {
        self.access.require(Permission::Read)?;
        let (view, one_account);
        let accounts: &[Id] = match scope {
            ThreadScope::Folder(folder_id) => {
                self.visible_folder(folder_id)?;
                view = MailboxView::Folder { folder_id };
                self.scope()
            }
            ThreadScope::Mailbox { role, account } => {
                view = MailboxView::Unified { role };
                match account {
                    Some(a) => {
                        self.access.visible(a)?;
                        one_account = [a];
                        &one_account
                    }
                    None => self.scope(),
                }
            }
        };
        Ok(self.store.threads_list_scoped(
            &ThreadQuery {
                view,
                filter,
                limit,
                cursor,
            },
            accounts,
        )?)
    }

    /// The thread and its messages, oldest first.
    pub fn thread(&self, id: Id) -> Result<(ThreadSummary, Vec<MessageRecord>)> {
        self.access.require(Permission::Read)?;
        let summary = self.visible_thread(id)?;
        let messages = self
            .store
            .thread_get(id)?
            .into_iter()
            .filter(|m| self.access.is_visible(m.account_id))
            .collect();
        Ok((summary, messages))
    }

    pub fn folder_names(&self) -> Result<BTreeMap<Id, Folder>> {
        self.access.require(Permission::Read)?;
        Ok(self
            .store
            .folders_list()?
            .into_iter()
            .filter(|f| self.access.is_visible(f.account_id))
            .map(|f| (f.id, f))
            .collect())
    }

    pub fn search(
        &self,
        query: &str,
        account: Option<Id>,
        limit: u32,
    ) -> Result<Vec<ThreadSummary>> {
        self.access.require(Permission::Read)?;
        let one;
        let accounts: &[Id] = match account {
            Some(a) => {
                self.access.visible(a)?;
                one = [a];
                &one
            }
            None => self.scope(),
        };
        Ok(self.store.search_scoped(query, limit, accounts)?)
    }

    pub fn drafts(&self, account: Option<Id>) -> Result<Vec<Draft>> {
        self.access.require(Permission::Read)?;
        if let Some(a) = account {
            self.access.visible(a)?;
        }
        Ok(self
            .store
            .drafts_list(account)?
            .into_iter()
            .filter(|d| self.access.is_visible(d.account_id))
            .collect())
    }

    pub fn draft(&self, id: Id) -> Result<Draft> {
        self.access.require(Permission::Read)?;
        self.visible_draft(id)
    }

    /// The message a draft replies to or forwards, when Claude may see it.
    pub fn source_message(&self, id: Id) -> Result<MessageRecord> {
        self.access.require(Permission::Read)?;
        self.visible_message(id)
    }

    // ---------- contacts ----------

    /// Contacts in name order from `offset`, and the offset to continue from.
    pub fn contacts(
        &self,
        filter: ContactFilter,
        query: Option<&str>,
        offset: usize,
        limit: usize,
    ) -> Result<(Vec<Contact>, Option<usize>)> {
        self.access.require(Permission::Contacts)?;
        let all = self
            .store
            .contacts_list_scoped(filter, query, self.scope())?;
        let page: Vec<Contact> = all.iter().skip(offset).take(limit).cloned().collect();
        let next = offset + page.len();
        Ok((page, (next < all.len()).then_some(next)))
    }

    pub fn contact(&self, id: Option<Id>, email: Option<&str>) -> Result<ContactView> {
        self.access.require(Permission::Contacts)?;
        // A hidden contact looked up by address answers like an unknown address.
        let unknown_address = || ToolError::invalid("No contact with this address.");
        let mut detail = match (id, email) {
            (Some(id), _) => self.store.contact_get_scoped(id, self.scope())?,
            (None, Some(email)) => {
                let contact = self
                    .store
                    .contact_by_email(email)?
                    .ok_or_else(unknown_address)?;
                self.store
                    .contact_get_scoped(contact.id, self.scope())
                    .map_err(|e| match e {
                        stoke_core::Error::NotFound { .. } => unknown_address(),
                        other => other.into(),
                    })?
            }
            (None, None) => return Err(ToolError::invalid("Give a contactId or an email.")),
        };
        detail.rule_ids.clear();
        let recent = std::mem::take(&mut detail.recent);
        let recent = self.access.allows(Permission::Read).then_some(recent);
        Ok(ContactView { detail, recent })
    }

    // ---------- organising ----------

    /// Applies the actions to the threads, all or nothing on permissions: every thread must
    /// be visible and in a triage account before anything changes. Core gets one call per
    /// account and action, so each activity entry names exactly one account.
    pub fn thread_actions(
        &self,
        thread_ids: &[Id],
        actions: &[ThreadAction],
    ) -> Result<ChangeReport> {
        self.access.require(Permission::Organize)?;
        if thread_ids.is_empty() || thread_ids.len() > MAX_THREADS_PER_CHANGE {
            return Err(ToolError::invalid(format!(
                "Give between 1 and {MAX_THREADS_PER_CHANGE} threadIds."
            )));
        }
        let mut by_account: BTreeMap<Id, Vec<Id>> = BTreeMap::new();
        for &id in thread_ids {
            let summary = self.visible_thread(id)?;
            self.access.require_triage(summary.account_id)?;
            let ids = by_account.entry(summary.account_id).or_default();
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        for action in actions {
            if let ThreadAction::Move { folder_id } = *action {
                let folder = self.visible_folder(folder_id)?;
                if by_account.keys().any(|&a| a != folder.account_id) {
                    return Err(ToolError::invalid(
                        "All threads must belong to the account of the target folder.",
                    ));
                }
                if folder.role == FolderRole::Drafts {
                    return Err(ToolError::invalid(
                        "Threads cannot be moved into the drafts folder.",
                    ));
                }
            }
        }
        let mut report = ChangeReport::default();
        for action in actions {
            for ids in by_account.values() {
                let outcome = self.store.apply_thread_action(ids, action, Origin::Mcp)?;
                report.activity_ids.extend(outcome.activity_id);
                report.messages_changed += outcome.messages_changed;
                for t in outcome.thread_ids {
                    if !report.thread_ids.contains(&t) {
                        report.thread_ids.push(t);
                    }
                }
            }
        }
        Ok(report)
    }

    // ---------- drafts ----------

    /// Drafts the owner queued or timed in the app are theirs alone.
    fn ensure_not_queued(&self, draft: &Draft) -> Result<()> {
        let mut queued = draft.send_at.is_some();
        for status in [OpStatus::Pending, OpStatus::Running] {
            if queued {
                break;
            }
            queued = self
                .store
                .ops_list(Some(draft.account_id), Some(status), u32::MAX)?
                .iter()
                .any(
                    |op| matches!(op.payload, OpPayload::Send { draft_id } if draft_id == draft.id),
                );
        }
        if queued {
            return Err(ToolError::Denied(
                "The owner has queued this draft in the Stoke app, so it cannot be changed or deleted through MCP.".into(),
            ));
        }
        Ok(())
    }

    /// The draft, if Claude may change it.
    pub fn draft_for_edit(&self, id: Id) -> Result<Draft> {
        self.access.require(Permission::Drafts)?;
        let draft = self.visible_draft(id)?;
        self.access.require_triage(draft.account_id)?;
        self.ensure_not_queued(&draft)?;
        Ok(draft)
    }

    /// Creates a draft in one change: core's prefill (recipients, subject, quote and threading
    /// headers for replies and forwards) with `fields` on top. Returns its activity entry.
    pub fn draft_create(
        &self,
        mode: ComposeMode,
        account: Option<Id>,
        source_message: Option<Id>,
        fields: &DraftFields,
    ) -> Result<(Draft, Vec<Id>)> {
        self.access.require(Permission::Drafts)?;
        if mode != ComposeMode::New && source_message.is_none() {
            return Err(ToolError::invalid(
                "A reply, reply-all or forward needs sourceMessageId (from get_thread).",
            ));
        }
        let mut fields = fields.clone();
        let account_id = match source_message {
            Some(message_id) => {
                let source = self.visible_message(message_id)?;
                // The quote is what a reader sees, never text hidden in the HTML.
                fields.source_text = Some(crate::text::message_text(&source));
                if account.is_some_and(|a| a != source.account_id) {
                    return Err(ToolError::invalid(
                        "A reply or forward is written from the account that received the message; leave accountId out.",
                    ));
                }
                source.account_id
            }
            None => match account {
                Some(a) => a,
                None => {
                    let writable: Vec<Id> = self
                        .access
                        .visible_accounts()
                        .filter(|a| a.mcp_access == McpAccess::Triage)
                        .map(|a| a.id)
                        .collect();
                    match writable.as_slice() {
                        [only] => *only,
                        _ => {
                            return Err(ToolError::invalid(
                                "Give the accountId to write from (see list_accounts).",
                            ));
                        }
                    }
                }
            },
        };
        self.access.require_triage(account_id)?;
        self.logged(|| {
            self.store.draft_create_with(
                mode,
                Some(account_id),
                source_message,
                &fields,
                Origin::Mcp,
            )
        })
    }

    pub fn draft_save(&self, input: &DraftInput) -> Result<(Draft, Vec<Id>)> {
        let current = self.draft_for_edit(input.id)?;
        if input.account_id != current.account_id {
            return Err(ToolError::invalid(
                "A draft cannot be moved to another account.",
            ));
        }
        self.logged(|| self.store.draft_save(input, Origin::Mcp))
    }

    pub fn draft_delete(&self, id: Id) -> Result<Vec<Id>> {
        self.draft_for_edit(id)?;
        let ((), ids) = self.logged(|| self.store.draft_delete(id, Origin::Mcp))?;
        Ok(ids)
    }

    // ---------- rules and block list ----------

    pub fn rules(&self) -> Result<Vec<Rule>> {
        self.access.require(Permission::Rules)?;
        Ok(self
            .store
            .rules_list()?
            .into_iter()
            .filter(|r| r.account_id.is_none_or(|a| self.access.is_visible(a)))
            .collect())
    }

    pub fn blocked_senders(&self) -> Result<Vec<Contact>> {
        self.access.require(Permission::Rules)?;
        Ok(self
            .store
            .contacts_list_scoped(ContactFilter::Blocked, None, self.scope())?)
    }

    /// A rule changes mail of the account it is for, or of every account.
    fn require_rule_scope(&self, account: Option<Id>) -> Result<()> {
        match account {
            Some(a) => self.access.require_triage(a).map(|_| ()),
            None => self
                .access
                .require_triage_everywhere("A rule without accountId"),
        }
    }

    pub fn rule_save(&self, input: &RuleInput) -> Result<(Rule, Vec<Id>)> {
        self.access.require(Permission::Rules)?;
        if let Some(id) = input.id {
            let existing = self.visible_rule(id)?;
            self.require_rule_scope(existing.account_id)?;
        }
        self.require_rule_scope(input.account_id)?;
        for action in &input.actions {
            if let RuleAction::Move { folder_id } = *action {
                self.visible_folder(folder_id)?;
            }
        }
        self.logged(|| self.store.rule_save(input, Origin::Mcp))
    }

    pub fn rule_delete(&self, id: Id) -> Result<Vec<Id>> {
        self.access.require(Permission::Rules)?;
        let existing = self.visible_rule(id)?;
        self.require_rule_scope(existing.account_id)?;
        let ((), ids) = self.logged(|| self.store.rule_delete(id, Origin::Mcp))?;
        Ok(ids)
    }

    /// Blocks or unblocks an address. An unknown address is added as a contact first.
    pub fn block_sender(&self, email: &str, blocked: bool) -> Result<(Option<Contact>, Vec<Id>)> {
        self.access.require(Permission::Rules)?;
        self.access
            .require_triage_everywhere("Blocking or unblocking a sender")?;
        let existing = match self.store.contact_by_email(email)? {
            Some(c) => match self.store.contact_get_scoped(c.id, self.scope()) {
                Ok(_) => Some(c),
                // Its activity entry would carry a name from mail Claude may not see.
                Err(stoke_core::Error::NotFound { .. }) => {
                    return Err(ToolError::Denied(
                        "This address cannot be changed through MCP; the owner can block it in the Stoke app.".into(),
                    ));
                }
                Err(e) => return Err(e.into()),
            },
            None => None,
        };
        if existing.is_none() && !blocked {
            return Ok((None, Vec::new()));
        }
        let patch = ContactPatch {
            blocked: Some(blocked),
            ..ContactPatch::default()
        };
        let (updated, ids) = self.logged(|| {
            let contact = match existing {
                Some(c) => c,
                None => self.store.contact_create(
                    &ContactInput {
                        name: String::new(),
                        email: email.to_owned(),
                        company: None,
                        phone: None,
                    },
                    Origin::Mcp,
                )?,
            };
            self.store.contact_update(contact.id, &patch, Origin::Mcp)
        })?;
        Ok((Some(updated), ids))
    }

    // ---------- activity ----------

    pub fn activity(&self, limit: u32) -> Result<Vec<ActivityEntry>> {
        self.access.require(Permission::Read)?;
        Ok(self.store.activity_list_scoped(limit, self.scope())?)
    }

    /// Undoes an MCP or rule entry. The switch checked is the one for the kind of change core
    /// stored with the entry, and every account it touched must be at triage.
    ///
    /// An entry of kind `Undo` records an undo. It cannot be undone itself; the change it
    /// reverted is redone by making it again (archive again, save the rule again).
    pub fn undo(&self, entry_id: Id) -> Result<Option<Id>> {
        let not_found = || ToolError::not_found("activity entry", entry_id);
        let info = self.store.activity_info(entry_id)?;
        if info.entry.actor == Actor::User
            || info.account_ids.iter().any(|&a| !self.access.is_visible(a))
        {
            return Err(not_found());
        }
        let permission = match info.kind {
            ActivityKind::Mail => Permission::Organize,
            ActivityKind::Draft => Permission::Drafts,
            ActivityKind::Rule | ActivityKind::Contact => Permission::Rules,
            ActivityKind::Undo => {
                return Err(ToolError::invalid(format!(
                    "Entry {entry_id} records an undo and cannot be undone itself. To redo the original change, make it again."
                )));
            }
        };
        self.access.require(permission)?;
        match self.store.activity_undo_scoped(entry_id) {
            Ok(outcome) => Ok(outcome.activity_id),
            Err(stoke_core::Error::NotFound { .. }) => Err(not_found()),
            Err(stoke_core::Error::Invalid(message))
                if message.contains("set to «") || message.contains("every account") =>
            {
                Err(ToolError::Denied(message))
            }
            Err(error) => Err(error.into()),
        }
    }
}
