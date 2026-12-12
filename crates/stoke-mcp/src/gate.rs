//! The only way the tools reach the store. Every method checks the global switch it needs and
//! every account it touches, using an [`Access`] snapshot taken for this one call.
//!
//! Accounts set to "Kein Zugriff" are filtered out of every result here, and an id that
//! belongs to one is reported as not found. Changes need the account at "Sortieren" (triage)
//! and go through core with `Origin::Mcp`, so core writes the activity entry and queues the
//! IMAP op.

use std::collections::BTreeMap;

use stoke_core::{
    Account, ActivityEntry, Actor, ComposeMode, Contact, ContactDetail, ContactFilter,
    ContactInput, ContactPatch, Draft, DraftInput, Folder, FolderRole, Id, MAX_PAGE, MailboxView,
    McpAccess, MessageRecord, OpPayload, OpStatus, Origin, Rule, RuleAction, RuleInput, Store,
    ThreadAction, ThreadFilter, ThreadQuery, ThreadSummary, UnifiedRole,
};

use crate::access::{Access, Permission};
use crate::error::ToolError;
use crate::journal::{Journal, Kind};

type Result<T> = std::result::Result<T, ToolError>;

/// Rounds of core pages read to fill one filtered page before returning it short.
const MAX_ROUNDS: usize = 20;
const MAX_THREADS_PER_CHANGE: usize = 100;

pub struct Gate<'a> {
    store: &'a Store,
    journal: &'a Journal,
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
pub struct ThreadList {
    pub threads: Vec<ThreadSummary>,
    pub next_cursor: Option<String>,
    /// Only when exact for what Claude may see.
    pub total: Option<i64>,
    pub unread: Option<i64>,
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

fn folder_role(role: UnifiedRole) -> Option<FolderRole> {
    match role {
        UnifiedRole::Inbox => Some(FolderRole::Inbox),
        UnifiedRole::Sent => Some(FolderRole::Sent),
        UnifiedRole::Archive => Some(FolderRole::Archive),
        UnifiedRole::Spam => Some(FolderRole::Spam),
        UnifiedRole::Trash => Some(FolderRole::Trash),
        UnifiedRole::Drafts => Some(FolderRole::Drafts),
        UnifiedRole::Starred | UnifiedRole::Snoozed => None,
    }
}

impl<'a> Gate<'a> {
    pub fn open(store: &'a Store, journal: &'a Journal) -> Result<Gate<'a>> {
        Ok(Gate {
            store,
            journal,
            access: Access::load(store)?,
        })
    }

    pub fn access(&self) -> &Access {
        &self.access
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

    /// A contact is hidden when every account it was seen in is hidden. Contacts created by
    /// hand belong to no account and stay visible.
    fn contact_visible(&self, detail: &ContactDetail) -> bool {
        detail.account_ids.is_empty()
            || detail
                .account_ids
                .iter()
                .any(|&a| self.access.is_visible(a))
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

    pub fn threads(
        &self,
        scope: ThreadScope,
        filter: ThreadFilter,
        limit: u32,
        cursor: Option<String>,
    ) -> Result<ThreadList> {
        self.access.require(Permission::Read)?;
        match scope {
            ThreadScope::Folder(folder_id) => {
                self.visible_folder(folder_id)?;
                self.exact(MailboxView::Folder { folder_id }, filter, limit, cursor)
            }
            ThreadScope::Mailbox {
                role,
                account: Some(account_id),
            } => {
                self.access.visible(account_id)?;
                let unified = MailboxView::Unified { role };
                let Some(frole) = folder_role(role) else {
                    return self.filtered(unified, filter, limit, cursor, |t| {
                        t.account_id == account_id
                    });
                };
                let folders: Vec<Folder> = self
                    .store
                    .folders_for_account(account_id)?
                    .into_iter()
                    .filter(|f| f.role == frole)
                    .collect();
                match folders.as_slice() {
                    [] => Ok(ThreadList {
                        total: Some(0),
                        unread: Some(0),
                        ..ThreadList::default()
                    }),
                    [one] => self.exact(
                        MailboxView::Folder { folder_id: one.id },
                        filter,
                        limit,
                        cursor,
                    ),
                    _ => {
                        let mut list = self.filtered(unified, filter, limit, cursor, |t| {
                            t.account_id == account_id
                        })?;
                        let (total, unread) = self.count_folders(&folders, filter)?;
                        list.total = Some(total);
                        list.unread = Some(unread);
                        Ok(list)
                    }
                }
            }
            ThreadScope::Mailbox {
                role,
                account: None,
            } => {
                let unified = MailboxView::Unified { role };
                if !self.access.hides_any() {
                    return self.exact(unified, filter, limit, cursor);
                }
                let mut list = self.filtered(unified, filter, limit, cursor, |t| {
                    self.access.is_visible(t.account_id)
                })?;
                if let Some(frole) = folder_role(role) {
                    let folders: Vec<Folder> = self
                        .store
                        .folders_list()?
                        .into_iter()
                        .filter(|f| f.role == frole && self.access.is_visible(f.account_id))
                        .collect();
                    let (total, unread) = self.count_folders(&folders, filter)?;
                    list.total = Some(total);
                    list.unread = Some(unread);
                }
                Ok(list)
            }
        }
    }

    fn exact(
        &self,
        view: MailboxView,
        filter: ThreadFilter,
        limit: u32,
        cursor: Option<String>,
    ) -> Result<ThreadList> {
        let page = self.store.threads_list(&ThreadQuery {
            view,
            filter,
            limit,
            cursor,
        })?;
        Ok(ThreadList {
            threads: page.threads,
            next_cursor: page.next_cursor,
            total: Some(page.total),
            unread: Some(page.unread),
        })
    }

    /// Reads core pages and drops threads that fail `keep`. Each round asks for exactly the
    /// threads still missing and consumes the whole page, so core's cursor stays the right
    /// place to continue. Counts are left out: core's would include hidden accounts.
    fn filtered(
        &self,
        view: MailboxView,
        filter: ThreadFilter,
        limit: u32,
        mut cursor: Option<String>,
        keep: impl Fn(&ThreadSummary) -> bool,
    ) -> Result<ThreadList> {
        let limit = limit.max(1);
        let mut threads = Vec::new();
        for _ in 0..MAX_ROUNDS {
            let missing = limit.saturating_sub(threads.len() as u32).max(1);
            let page = self.store.threads_list(&ThreadQuery {
                view,
                filter,
                limit: missing,
                cursor: cursor.take(),
            })?;
            threads.extend(page.threads.into_iter().filter(|t| keep(t)));
            cursor = page.next_cursor;
            if threads.len() >= limit as usize || cursor.is_none() {
                break;
            }
        }
        Ok(ThreadList {
            threads,
            next_cursor: cursor,
            total: None,
            unread: None,
        })
    }

    fn count_folders(&self, folders: &[Folder], filter: ThreadFilter) -> Result<(i64, i64)> {
        let mut total = 0;
        let mut unread = 0;
        for f in folders {
            let page = self.store.threads_list(&ThreadQuery {
                view: MailboxView::Folder { folder_id: f.id },
                filter,
                limit: 1,
                cursor: None,
            })?;
            total += page.total;
            unread += page.unread;
        }
        Ok((total, unread))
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
        if let Some(a) = account {
            self.access.visible(a)?;
        }
        let narrowing = account.is_some() || self.access.hides_any();
        let fetch = if narrowing { MAX_PAGE } else { limit };
        Ok(self
            .store
            .search(query, fetch)?
            .into_iter()
            .filter(|t| self.access.is_visible(t.account_id))
            .filter(|t| account.is_none_or(|a| t.account_id == a))
            .take(limit as usize)
            .collect())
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
        let all = self.store.contacts_list(filter, query)?;
        let hides = self.access.hides_any();
        let mut out = Vec::new();
        let mut next = offset;
        for contact in all.iter().skip(offset) {
            if out.len() >= limit {
                break;
            }
            next += 1;
            if hides && !self.contact_visible(&self.store.contact_get(contact.id)?) {
                continue;
            }
            out.push(contact.clone());
        }
        Ok((out, (next < all.len()).then_some(next)))
    }

    pub fn contact(&self, id: Option<Id>, email: Option<&str>) -> Result<ContactView> {
        self.access.require(Permission::Contacts)?;
        let unknown_address = || ToolError::invalid("No contact with this address.");
        let by_email = id.is_none();
        let id = match (id, email) {
            (Some(id), _) => id,
            (None, Some(email)) => {
                self.store
                    .contact_by_email(email)?
                    .ok_or_else(unknown_address)?
                    .id
            }
            (None, None) => return Err(ToolError::invalid("Give a contactId or an email.")),
        };
        let mut detail = self.store.contact_get(id)?;
        if !self.contact_visible(&detail) {
            // Same answer as for a contact that does not exist.
            return Err(if by_email {
                unknown_address()
            } else {
                ToolError::not_found("contact", id)
            });
        }
        detail.account_ids.retain(|&a| self.access.is_visible(a));
        detail.rule_ids.clear();
        let recent = self.access.allows(Permission::Read).then(|| {
            std::mem::take(&mut detail.recent)
                .into_iter()
                .filter(|t| self.access.is_visible(t.account_id))
                .collect()
        });
        detail.recent.clear();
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
        self.journal.serial(|| {
            let mut report = ChangeReport::default();
            for action in actions {
                for ids in by_account.values() {
                    let outcome = self.store.apply_thread_action(ids, action, Origin::Mcp)?;
                    if let Some(entry) = outcome.activity_id {
                        self.journal.note(entry, Kind::Mail);
                        report.activity_ids.push(entry);
                    }
                    report.messages_changed += outcome.messages_changed;
                    for t in outcome.thread_ids {
                        if !report.thread_ids.contains(&t) {
                            report.thread_ids.push(t);
                        }
                    }
                }
            }
            Ok(report)
        })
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
                "The owner has queued this draft in the Stoke app, so Claude cannot change or delete it.".into(),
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

    /// Creates a draft prefilled by core (recipients, subject, quote and threading headers
    /// for replies and forwards). Returns the draft and the creation's activity entry.
    pub fn draft_create(
        &self,
        mode: ComposeMode,
        account: Option<Id>,
        source_message: Option<Id>,
    ) -> Result<(Draft, Vec<Id>)> {
        self.access.require(Permission::Drafts)?;
        if mode != ComposeMode::New && source_message.is_none() {
            return Err(ToolError::invalid(
                "A reply, reply-all or forward needs sourceMessageId (from get_thread).",
            ));
        }
        let account_id = match source_message {
            Some(message_id) => {
                let source = self.visible_message(message_id)?;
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
        self.journal.logged(self.store, Kind::Draft, || {
            self.store
                .draft_create(mode, Some(account_id), source_message, Origin::Mcp)
        })
    }

    pub fn draft_save(&self, input: &DraftInput) -> Result<(Draft, Vec<Id>)> {
        let current = self.draft_for_edit(input.id)?;
        if input.account_id != current.account_id {
            return Err(ToolError::invalid(
                "A draft cannot be moved to another account.",
            ));
        }
        self.journal.logged(self.store, Kind::Draft, || {
            self.store.draft_save(input, Origin::Mcp)
        })
    }

    pub fn draft_delete(&self, id: Id) -> Result<Vec<Id>> {
        self.draft_for_edit(id)?;
        let ((), ids) = self.journal.logged(self.store, Kind::Draft, || {
            self.store.draft_delete(id, Origin::Mcp)
        })?;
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
        let mut blocked = self.store.contacts_list(ContactFilter::Blocked, None)?;
        if self.access.hides_any() {
            let mut keep = Vec::with_capacity(blocked.len());
            for c in blocked {
                if self.contact_visible(&self.store.contact_get(c.id)?) {
                    keep.push(c);
                }
            }
            blocked = keep;
        }
        Ok(blocked)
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
        self.journal.logged(self.store, Kind::Rule, || {
            self.store.rule_save(input, Origin::Mcp)
        })
    }

    pub fn rule_delete(&self, id: Id) -> Result<Vec<Id>> {
        self.access.require(Permission::Rules)?;
        let existing = self.visible_rule(id)?;
        self.require_rule_scope(existing.account_id)?;
        let ((), ids) = self.journal.logged(self.store, Kind::Rule, || {
            self.store.rule_delete(id, Origin::Mcp)
        })?;
        Ok(ids)
    }

    /// Blocks or unblocks an address. An unknown address is added as a contact first.
    pub fn block_sender(&self, email: &str, blocked: bool) -> Result<(Option<Contact>, Vec<Id>)> {
        self.access.require(Permission::Rules)?;
        let mut ids = Vec::new();
        let contact = match self.store.contact_by_email(email)? {
            // Its activity entry would carry a name from mail Claude may not see.
            Some(c) if !self.contact_visible(&self.store.contact_get(c.id)?) => {
                return Err(ToolError::Denied(
                    "Claude cannot change this address; the owner can block it in the Stoke app."
                        .into(),
                ));
            }
            Some(c) => c,
            None if !blocked => return Ok((None, ids)),
            None => {
                let input = ContactInput {
                    name: String::new(),
                    email: email.to_owned(),
                    company: None,
                    phone: None,
                };
                let (created, new) = self.journal.logged(self.store, Kind::Contact, || {
                    self.store.contact_create(&input, Origin::Mcp)
                })?;
                ids.extend(new);
                created
            }
        };
        let patch = ContactPatch {
            blocked: Some(blocked),
            ..ContactPatch::default()
        };
        let (updated, new) = self.journal.logged(self.store, Kind::Contact, || {
            self.store.contact_update(contact.id, &patch, Origin::Mcp)
        })?;
        let mut all = new;
        all.extend(ids);
        Ok((Some(updated), all))
    }

    // ---------- activity ----------

    pub fn activity(&self, limit: u32) -> Result<Vec<ActivityEntry>> {
        self.access.require(Permission::Read)?;
        let fetch = if self.access.hides_any() {
            MAX_PAGE
        } else {
            limit
        };
        Ok(self
            .store
            .activity_list(fetch)?
            .into_iter()
            .filter(|e| e.account_id.is_none_or(|a| self.access.is_visible(a)))
            .take(limit as usize)
            .collect())
    }

    /// Undoes an MCP or rule entry. The permission checked is the one that covers the kind
    /// of change; for MCP entries written by an earlier server process the kind is unknown,
    /// so every switch that could have produced the entry must be on.
    pub fn undo(&self, entry_id: Id) -> Result<Option<Id>> {
        let entry = self.store.activity_get(entry_id)?;
        if entry.actor == Actor::User {
            return Err(ToolError::not_found("activity entry", entry_id));
        }
        if let Some(a) = entry.account_id {
            self.access
                .visible(a)
                .map_err(|_| ToolError::not_found("activity entry", entry_id))?;
        }
        let kind = match entry.actor {
            Actor::Rule => Some(Kind::Mail),
            _ => self.journal.kind(entry_id),
        };
        let needed: &[Permission] = match kind {
            Some(Kind::Mail) => &[Permission::Organize],
            Some(Kind::Draft) => &[Permission::Drafts],
            Some(Kind::Rule | Kind::Contact) => &[Permission::Rules],
            None if entry.account_id.is_some() => {
                &[Permission::Organize, Permission::Drafts, Permission::Rules]
            }
            None => &[Permission::Rules],
        };
        for &p in needed {
            self.access.require(p)?;
        }
        match (kind, entry.account_id) {
            (Some(Kind::Contact), _) => {}
            (_, Some(a)) => {
                self.access.require_triage(a)?;
            }
            (_, None) => self
                .access
                .require_triage_everywhere("Undoing this change")?,
        }
        self.journal.serial(|| {
            let outcome = self.store.activity_undo(entry_id, Origin::Mcp)?;
            Ok(outcome.activity_id)
        })
    }
}
