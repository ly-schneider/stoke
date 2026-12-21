//! Rust mirror of `src/lib/api/types.ts`, the canonical IPC contract.
//!
//! Every type here serialises to exactly the TypeScript shape. Types that only exist on the
//! Rust side (ingest inputs, ops, records with raw bodies) live in their own modules.

use serde::{Deserialize, Deserializer, Serialize};

pub type Id = i64;
pub type UnixMs = i64;

// ---------- Accounts ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Security {
    Tls,
    Starttls,
    None,
}
text_enum!(Security { Tls => "tls", Starttls => "starttls", None => "none" });

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum McpAccess {
    None,
    #[default]
    Read,
    Triage,
}
text_enum!(McpAccess { None => "none", Read => "read", Triage => "triage" });

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerConfig {
    pub host: String,
    pub port: u16,
    pub security: Security,
    pub username: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum AccountState {
    #[default]
    Ok,
    Syncing {
        done: u32,
        total: u32,
    },
    NeedsPassword,
    Offline,
    Error {
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub id: Id,
    pub name: String,
    pub email: String,
    pub display_name: String,
    pub imap: ServerConfig,
    pub smtp: ServerConfig,
    pub sort_order: i64,
    pub mcp_access: McpAccess,
    pub state: AccountState,
    pub unread_count: i64,
    pub last_sync_at: Option<UnixMs>,
    /// Plain text added below what the user writes in every new mail, reply and forward.
    pub signature: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountInput {
    pub name: String,
    pub email: String,
    pub display_name: String,
    pub imap: ServerConfig,
    pub smtp: ServerConfig,
}

// ---------- Folders ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FolderRole {
    Inbox,
    Drafts,
    Sent,
    Archive,
    Spam,
    Trash,
    #[default]
    Custom,
}
text_enum!(FolderRole {
    Inbox => "inbox",
    Drafts => "drafts",
    Sent => "sent",
    Archive => "archive",
    Spam => "spam",
    Trash => "trash",
    Custom => "custom",
});

impl FolderRole {
    /// German folder name for messages shown to the user.
    pub fn label_de(self) -> &'static str {
        match self {
            FolderRole::Inbox => "Posteingang",
            FolderRole::Drafts => "Entwürfe",
            FolderRole::Sent => "Gesendet",
            FolderRole::Archive => "Archiv",
            FolderRole::Spam => "Spam",
            FolderRole::Trash => "Papierkorb",
            FolderRole::Custom => "Ordner",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Folder {
    pub id: Id,
    pub account_id: Id,
    pub parent_id: Option<Id>,
    pub name: String,
    pub path: String,
    pub role: FolderRole,
    pub unread_count: i64,
    pub total_count: i64,
    pub sort_order: i64,
}

// ---------- Threads and messages ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Category {
    Person,
    Notification,
    Newsletter,
    Receipt,
    #[default]
    Other,
}
text_enum!(Category {
    Person => "person",
    Notification => "notification",
    Newsletter => "newsletter",
    Receipt => "receipt",
    Other => "other",
});

#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Address {
    pub name: Option<String>,
    pub email: String,
}

impl Address {
    pub fn new(name: Option<&str>, email: &str) -> Self {
        Address {
            name: name.map(str::to_owned).filter(|n| !n.trim().is_empty()),
            email: email.to_owned(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UnifiedRole {
    Inbox,
    Starred,
    /// Threads snoozed until a time that has not come yet.
    Snoozed,
    Drafts,
    Sent,
    Archive,
    Spam,
    Trash,
}
text_enum!(UnifiedRole {
    Inbox => "inbox",
    Starred => "starred",
    Snoozed => "snoozed",
    Drafts => "drafts",
    Sent => "sent",
    Archive => "archive",
    Spam => "spam",
    Trash => "trash",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum MailboxView {
    Unified { role: UnifiedRole },
    Folder { folder_id: Id },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThreadFilter {
    #[default]
    All,
    Important,
    People,
    Newsletters,
    Unread,
}
text_enum!(ThreadFilter {
    All => "all",
    Important => "important",
    People => "people",
    Newsletters => "newsletters",
    Unread => "unread",
});

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadQuery {
    pub view: MailboxView,
    pub filter: ThreadFilter,
    pub limit: u32,
    pub cursor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadSummary {
    /// Thread id; for a draft row (unified drafts view) it equals `draft_id`.
    pub id: Id,
    /// Set for draft rows: open them with `draft_get`.
    #[serde(default)]
    pub draft_id: Option<Id>,
    pub account_id: Id,
    pub subject: String,
    pub snippet: String,
    pub sender: Address,
    pub participants: Vec<Address>,
    pub logo_domain: Option<String>,
    pub date: UnixMs,
    pub message_count: i64,
    pub unread: bool,
    pub important: bool,
    pub starred: bool,
    pub has_attachments: bool,
    pub category: Category,
    pub is_draft: bool,
    pub snoozed_until: Option<UnixMs>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadPage {
    pub threads: Vec<ThreadSummary>,
    pub next_cursor: Option<String>,
    pub total: i64,
    pub unread: i64,
    pub important_unread: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageFlags {
    pub seen: bool,
    pub starred: bool,
    pub answered: bool,
    pub draft: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrivacyReport {
    pub trackers_blocked: u32,
    pub images_blocked: u32,
    pub links_cleaned: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageBody {
    /// Sanitised HTML. Never put raw mail HTML here; `stoke-privacy` produces it.
    pub html: Option<String>,
    pub text: Option<String>,
    pub remote_images_allowed: bool,
    /// True while the body has not been downloaded; `MessageRecord::into_detail` sets it.
    #[serde(default)]
    pub pending: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Attachment {
    pub id: Id,
    pub filename: String,
    pub mime: String,
    pub size: i64,
    pub inline: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UnsubscribeMethod {
    OneClick,
    Mailto,
    Link,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnsubscribeInfo {
    pub method: UnsubscribeMethod,
    pub target: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageDetail {
    pub id: Id,
    pub thread_id: Id,
    pub account_id: Id,
    pub folder_id: Id,
    pub from: Address,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub bcc: Vec<Address>,
    pub reply_to: Option<Address>,
    pub subject: String,
    pub date: UnixMs,
    pub flags: MessageFlags,
    pub category: Category,
    pub important: bool,
    pub summary: Option<String>,
    pub logo_domain: Option<String>,
    pub sender_verified: bool,
    /// Set when the message is an editable draft: open it with `draft_get`.
    #[serde(default)]
    pub draft_id: Option<Id>,
    pub body: MessageBody,
    pub privacy: PrivacyReport,
    pub attachments: Vec<Attachment>,
    pub unsubscribe: Option<UnsubscribeInfo>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ThreadAction {
    Archive,
    Trash,
    Spam,
    NotSpam,
    MarkRead,
    MarkUnread,
    Star,
    Unstar,
    SetImportant { value: bool },
    Move { folder_id: Id },
    Snooze { until: UnixMs },
    Unsnooze,
}

/// What `threadsAction` returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionResult {
    /// Pass to `activity_undo`; `None` when nothing changed.
    pub undo_id: Option<Id>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RemoteImageScope {
    Once,
    Sender,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnsubscribeResult {
    pub ok: bool,
    pub message: String,
}

// ---------- Contacts ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ContactKind {
    #[default]
    Person,
    Company,
}
text_enum!(ContactKind { Person => "person", Company => "company" });

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ContactFilter {
    #[default]
    All,
    People,
    Companies,
    Blocked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Contact {
    pub id: Id,
    pub name: String,
    pub email: String,
    pub kind: ContactKind,
    pub company: Option<String>,
    pub phone: Option<String>,
    pub logo_domain: Option<String>,
    pub important: bool,
    pub blocked: bool,
    pub spam: bool,
    pub trust_images: bool,
    pub message_count: i64,
    pub first_seen: Option<UnixMs>,
    pub last_seen: Option<UnixMs>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContactDetail {
    #[serde(flatten)]
    pub contact: Contact,
    pub account_ids: Vec<Id>,
    pub recent: Vec<ThreadSummary>,
    pub rule_ids: Vec<Id>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContactInput {
    pub name: String,
    pub email: String,
    pub company: Option<String>,
    pub phone: Option<String>,
}

/// `company` and `phone` distinguish "absent" (`None`, leave unchanged) from `null`
/// (`Some(None)`, clear the value).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContactPatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub company: Option<Option<String>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub phone: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub important: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spam: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trust_images: Option<bool>,
}

/// Maps a present field (value or `null`) to `Some(..)`; an absent field falls back to the
/// `default` of `None`.
fn present<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

// ---------- Drafts ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ComposeMode {
    #[default]
    New,
    Reply,
    ReplyAll,
    Forward,
}
text_enum!(ComposeMode {
    New => "new",
    Reply => "reply",
    ReplyAll => "replyAll",
    Forward => "forward",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DraftOrigin {
    #[default]
    User,
    Mcp,
}
text_enum!(DraftOrigin { User => "user", Mcp => "mcp" });

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftAttachment {
    pub id: Id,
    pub filename: String,
    pub mime: String,
    pub size: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Draft {
    pub id: Id,
    pub account_id: Id,
    pub mode: ComposeMode,
    pub source_message_id: Option<Id>,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub bcc: Vec<Address>,
    pub subject: String,
    /// Untrusted: MCP clients and other mail apps (server drafts) write it. Sanitise before
    /// loading it into the compose editor.
    pub body_html: String,
    pub origin: DraftOrigin,
    pub attachments: Vec<DraftAttachment>,
    pub updated_at: UnixMs,
    pub send_at: Option<UnixMs>,
    pub send_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftInput {
    pub id: Id,
    pub account_id: Id,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub bcc: Vec<Address>,
    pub subject: String,
    pub body_html: String,
}

// ---------- AI ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RewriteStyle {
    Shorter,
    Formal,
    Friendly,
    Proofread,
    Translate,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RewriteRequest {
    pub text: String,
    pub style: RewriteStyle,
    pub target_language: Option<String>,
}

// ---------- Sichten (inbox triage) ----------

/// The steps of Sichten, in the order they are shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SiftSection {
    Newsletter,
    Notification,
    Receipt,
    Other,
    NewSender,
    Person,
}
text_enum!(SiftSection {
    Newsletter => "newsletter",
    Notification => "notification",
    Receipt => "receipt",
    Other => "other",
    NewSender => "newSender",
    Person => "person",
});

impl SiftSection {
    /// The section a thread's category leads to, before the new-sender check.
    pub fn of(category: Category) -> SiftSection {
        match category {
            Category::Newsletter => SiftSection::Newsletter,
            Category::Notification => SiftSection::Notification,
            Category::Receipt => SiftSection::Receipt,
            Category::Person => SiftSection::Person,
            Category::Other => SiftSection::Other,
        }
    }
}

/// What happens to a card's threads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum SiftDecision {
    Keep,
    Important,
    Archive,
    Trash,
    Spam,
    Block,
    Unsubscribe,
    Move { folder_id: Id },
    Snooze { until: UnixMs },
}

/// `(messageId, folderId, starred, important)` of every message in a thread, oldest first.
pub type ReviewSnapshot = Vec<(Id, Id, bool, bool)>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SiftThread {
    pub thread: ThreadSummary,
    pub snapshot: ReviewSnapshot,
    /// The newest message is from someone else and the owner has not answered it.
    pub awaiting_reply: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FiledFolder {
    pub folder_id: Id,
    pub count: i64,
}

/// What the owner has done with a sender's mail so far, across all accounts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SenderHistory {
    pub received: i64,
    pub opened: i64,
    pub sent: i64,
    pub last_sent_at: Option<UnixMs>,
    pub first_seen: Option<UnixMs>,
    pub trashed: i64,
    pub archived: i64,
    pub spammed: i64,
    pub filed: Option<FiledFolder>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SiftSource {
    History,
    Heuristic,
    Ai,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SiftSuggestion {
    pub decision: SiftDecision,
    /// German, Swiss spelling, at most about eight words.
    pub reason: String,
    pub source: SiftSource,
    /// False when Stoke is guessing.
    pub sure: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SiftCard {
    /// `sender:<section>:<email>` or `thread:<id>`.
    pub key: String,
    pub section: SiftSection,
    pub sender: Address,
    pub contact_id: Option<Id>,
    pub logo_domain: Option<String>,
    pub sender_important: bool,
    /// Newest first.
    pub threads: Vec<SiftThread>,
    pub history: SenderHistory,
    pub unsubscribe: Option<UnsubscribeInfo>,
    pub suggestion: SiftSuggestion,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SiftQueue {
    pub cards: Vec<SiftCard>,
    pub thread_count: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SiftAssessment {
    pub thread_id: Id,
    pub suggestion: SiftSuggestion,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SiftTarget {
    pub thread_id: Id,
    pub snapshot: ReviewSnapshot,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SiftApplyInput {
    pub targets: Vec<SiftTarget>,
    pub decision: SiftDecision,
    pub sender_email: Option<String>,
    /// archive and move: a rule for the sender's future mail; important: the sender becomes
    /// important. Ignored for the other decisions.
    pub future: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SiftApplyResult {
    pub undo_id: Option<Id>,
    pub skipped: Vec<Id>,
    pub unsubscribe: Option<UnsubscribeResult>,
    pub rule_id: Option<Id>,
}

// ---------- Rules ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RuleField {
    From,
    To,
    Subject,
    ListId,
    HasAttachment,
    Category,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RuleOp {
    Contains,
    Equals,
    EndsWith,
    Is,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleCondition {
    pub field: RuleField,
    pub op: RuleOp,
    pub value: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum RuleAction {
    Move { folder_id: Id },
    Archive,
    Trash,
    Spam,
    MarkRead,
    Star,
    SetImportant { value: bool },
    SetCategory { category: Category },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RuleMatch {
    #[default]
    All,
    Any,
}
text_enum!(RuleMatch { All => "all", Any => "any" });

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Rule {
    pub id: Id,
    pub name: String,
    pub enabled: bool,
    pub account_id: Option<Id>,
    #[serde(rename = "match")]
    pub match_mode: RuleMatch,
    pub conditions: Vec<RuleCondition>,
    pub actions: Vec<RuleAction>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleInput {
    pub id: Option<Id>,
    pub name: String,
    pub enabled: bool,
    pub account_id: Option<Id>,
    #[serde(rename = "match")]
    pub match_mode: RuleMatch,
    pub conditions: Vec<RuleCondition>,
    pub actions: Vec<RuleAction>,
}

// ---------- Settings ----------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiModel {
    /// OpenRouter model id.
    pub id: String,
    pub name: String,
    /// Only true when verified for this model and provider.
    pub eu_hosted: bool,
    pub zero_retention: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiSettings {
    /// Derived: a key is stored, a feature is on and the region requirement can be met. See
    /// `Settings::with_runtime`.
    pub enabled: bool,
    pub has_api_key: bool,
    /// Last four characters of the stored key. Filled by the app at runtime.
    #[serde(default)]
    pub api_key_hint: Option<String>,
    /// Result of the last key check; `None` until checked. Stored.
    #[serde(default)]
    pub api_key_valid: Option<bool>,
    /// Requests go only through OpenRouter's EU region and fail when that is not possible.
    pub eu_only: bool,
    /// Whether the stored key may use the EU region (it needs a Business plan); `None` until
    /// checked. Stored.
    #[serde(default)]
    pub eu_available: Option<bool>,
    pub model: String,
    pub detect_importance: bool,
    pub categorize: bool,
    pub summaries: bool,
    pub writing_help: bool,
    pub classified_this_month: i64,
    pub cost_this_month_usd: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpSettings {
    /// Derived: at least one permission is on.
    pub enabled: bool,
    pub allow_read: bool,
    pub allow_drafts: bool,
    pub allow_organize: bool,
    pub allow_contacts: bool,
    pub allow_rules: bool,
    pub connected: bool,
    pub command: String,
}

impl AiSettings {
    /// At least one AI feature is switched on (the other half of `enabled` is the key).
    pub fn any_feature_on(&self) -> bool {
        self.detect_importance || self.categorize || self.summaries || self.writing_help
    }

    /// False when EU-only is on and the key is known not to reach the EU region.
    pub fn region_ok(&self) -> bool {
        !(self.eu_only && self.eu_available == Some(false))
    }
}

impl McpSettings {
    pub fn any_permission_on(&self) -> bool {
        self.allow_read
            || self.allow_drafts
            || self.allow_organize
            || self.allow_contacts
            || self.allow_rules
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrivacySettings {
    pub block_trackers: bool,
    pub block_remote_images: bool,
    pub clean_links: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GeneralSettings {
    pub notifications: bool,
    pub mark_read_on_open: bool,
    /// How long "Senden" can be taken back: one of [`crate::UNDO_SEND_CHOICES`], 0 is off.
    pub undo_send_seconds: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub ai: AiSettings,
    pub mcp: McpSettings,
    pub privacy: PrivacySettings,
    pub general: GeneralSettings,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiSettingsPatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eu_only: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detect_importance: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub categorize: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summaries: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub writing_help: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpSettingsPatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_read: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_drafts: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_organize: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_contacts: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_rules: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrivacySettingsPatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block_trackers: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block_remote_images: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clean_links: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GeneralSettingsPatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notifications: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mark_read_on_open: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undo_send_seconds: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsPatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai: Option<AiSettingsPatch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp: Option<McpSettingsPatch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub privacy: Option<PrivacySettingsPatch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub general: Option<GeneralSettingsPatch>,
}

// ---------- Activity ----------

/// Who made a change. Also used as the origin of ops (`user`, `mcp`, `rule`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Actor {
    Mcp,
    Rule,
    User,
}
text_enum!(Actor { Mcp => "mcp", Rule => "rule", User => "user" });

/// The origin of a change; the same values as [`Actor`].
pub type Origin = Actor;

impl Actor {
    /// Changes from MCP and rules are written to the activity log (invariant 4).
    pub fn is_logged(self) -> bool {
        matches!(self, Actor::Mcp | Actor::Rule)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityEntry {
    pub id: Id,
    pub actor: Actor,
    pub summary: String,
    pub account_id: Option<Id>,
    pub at: UnixMs,
    pub undoable: bool,
    pub undone: bool,
}

// ---------- Spark import ----------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SparkAccount {
    pub index: u32,
    pub name: String,
    pub email: String,
    pub display_name: String,
    pub imap: ServerConfig,
    pub smtp: ServerConfig,
    pub already_added: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SparkImportPreview {
    pub found: bool,
    pub accounts: Vec<SparkAccount>,
    pub folder_count: i64,
    pub contact_count: i64,
    pub blocked_count: i64,
    /// What could not be read or was skipped, as German sentences for the import screen.
    #[serde(default)]
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SparkImportSelection {
    pub index: u32,
    pub password: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SparkImportResult {
    pub index: u32,
    pub ok: bool,
    pub account_id: Option<Id>,
    pub error: Option<String>,
}

// ---------- Events ----------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum StokeEvent {
    MailChanged {
        account_ids: Vec<Id>,
    },
    AccountsChanged,
    SyncState {
        account_id: Id,
        state: AccountState,
    },
    Activity {
        entry: ActivityEntry,
    },
    /// A queued change failed for good and was rolled back. `message` is German, for a toast.
    OpFailed {
        account_id: Id,
        message: String,
    },
    SettingsChanged,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn check_text_enum<T>(all: &[T], as_str: fn(T) -> &'static str)
    where
        T: Serialize + Copy,
    {
        for v in all {
            assert_eq!(serde_json::to_value(v).unwrap(), json!(as_str(*v)));
        }
    }

    #[test]
    fn text_enums_match_serde_names() {
        check_text_enum(Security::ALL, Security::as_str);
        check_text_enum(McpAccess::ALL, McpAccess::as_str);
        check_text_enum(FolderRole::ALL, FolderRole::as_str);
        check_text_enum(Category::ALL, Category::as_str);
        check_text_enum(UnifiedRole::ALL, UnifiedRole::as_str);
        check_text_enum(ThreadFilter::ALL, ThreadFilter::as_str);
        check_text_enum(ContactKind::ALL, ContactKind::as_str);
        check_text_enum(ComposeMode::ALL, ComposeMode::as_str);
        check_text_enum(DraftOrigin::ALL, DraftOrigin::as_str);
        check_text_enum(RuleMatch::ALL, RuleMatch::as_str);
        check_text_enum(Actor::ALL, Actor::as_str);
        check_text_enum(SiftSection::ALL, SiftSection::as_str);
    }

    #[test]
    fn tagged_unions_match_typescript() {
        assert_eq!(
            serde_json::to_value(AccountState::Syncing { done: 1, total: 2 }).unwrap(),
            json!({"kind": "syncing", "done": 1, "total": 2})
        );
        assert_eq!(
            serde_json::to_value(AccountState::NeedsPassword).unwrap(),
            json!({"kind": "needsPassword"})
        );
        assert_eq!(
            serde_json::to_value(MailboxView::Folder { folder_id: 7 }).unwrap(),
            json!({"kind": "folder", "folderId": 7})
        );
        assert_eq!(
            serde_json::to_value(MailboxView::Unified {
                role: UnifiedRole::Inbox
            })
            .unwrap(),
            json!({"kind": "unified", "role": "inbox"})
        );
        assert_eq!(
            serde_json::to_value(ThreadAction::SetImportant { value: true }).unwrap(),
            json!({"kind": "setImportant", "value": true})
        );
        assert_eq!(
            serde_json::to_value(ThreadAction::Move { folder_id: 3 }).unwrap(),
            json!({"kind": "move", "folderId": 3})
        );
        assert_eq!(
            serde_json::to_value(ThreadAction::NotSpam).unwrap(),
            json!({"kind": "notSpam"})
        );
        assert_eq!(
            serde_json::to_value(RuleAction::SetCategory {
                category: Category::Newsletter
            })
            .unwrap(),
            json!({"kind": "setCategory", "category": "newsletter"})
        );
        assert_eq!(
            serde_json::to_value(StokeEvent::MailChanged {
                account_ids: vec![1]
            })
            .unwrap(),
            json!({"type": "mailChanged", "accountIds": [1]})
        );
        assert_eq!(
            serde_json::to_value(StokeEvent::SettingsChanged).unwrap(),
            json!({"type": "settingsChanged"})
        );
        assert_eq!(
            serde_json::to_value(UnsubscribeMethod::OneClick).unwrap(),
            json!("oneClick")
        );
        assert_eq!(
            serde_json::to_value(RuleField::ListId).unwrap(),
            json!("listId")
        );
        assert_eq!(
            serde_json::to_value(RuleOp::EndsWith).unwrap(),
            json!("endsWith")
        );
    }

    #[test]
    fn sift_types_match_typescript() {
        assert_eq!(
            serde_json::to_value(SiftDecision::Move { folder_id: 4 }).unwrap(),
            json!({"kind": "move", "folderId": 4})
        );
        assert_eq!(
            serde_json::to_value(SiftDecision::Snooze { until: 9 }).unwrap(),
            json!({"kind": "snooze", "until": 9})
        );
        assert_eq!(
            serde_json::to_value(SiftSection::NewSender).unwrap(),
            json!("newSender")
        );
        assert_eq!(
            serde_json::to_value(SenderHistory {
                filed: Some(FiledFolder {
                    folder_id: 3,
                    count: 2
                }),
                ..Default::default()
            })
            .unwrap(),
            json!({"received": 0, "opened": 0, "sent": 0, "lastSentAt": null, "firstSeen": null,
                   "trashed": 0, "archived": 0, "spammed": 0, "filed": {"folderId": 3, "count": 2}})
        );
        assert_eq!(
            serde_json::to_value(SiftSuggestion {
                decision: SiftDecision::Keep,
                reason: "Unklar".into(),
                source: SiftSource::Heuristic,
                sure: false,
            })
            .unwrap(),
            json!({"decision": {"kind": "keep"}, "reason": "Unklar", "source": "heuristic", "sure": false})
        );
        let input: SiftApplyInput = serde_json::from_value(json!({
            "targets": [{"threadId": 7, "snapshot": [[1, 2, false, true]]}],
            "decision": {"kind": "archive"},
            "senderEmail": null,
            "future": true
        }))
        .unwrap();
        assert_eq!(input.targets[0].snapshot, vec![(1, 2, false, true)]);
        assert_eq!(
            serde_json::to_value(SiftApplyResult {
                undo_id: Some(1),
                skipped: vec![2],
                unsubscribe: None,
                rule_id: None,
            })
            .unwrap(),
            json!({"undoId": 1, "skipped": [2], "unsubscribe": null, "ruleId": null})
        );
    }

    #[test]
    fn structs_use_camel_case() {
        let rule = Rule {
            id: 1,
            name: "n".into(),
            enabled: true,
            account_id: None,
            match_mode: RuleMatch::Any,
            conditions: vec![RuleCondition {
                field: RuleField::HasAttachment,
                op: RuleOp::Is,
                value: "true".into(),
            }],
            actions: vec![RuleAction::Archive],
        };
        assert_eq!(
            serde_json::to_value(&rule).unwrap(),
            json!({
                "id": 1, "name": "n", "enabled": true, "accountId": null, "match": "any",
                "conditions": [{"field": "hasAttachment", "op": "is", "value": "true"}],
                "actions": [{"kind": "archive"}]
            })
        );
        let page = ThreadPage {
            threads: vec![],
            next_cursor: None,
            total: 0,
            unread: 0,
            important_unread: 0,
        };
        assert_eq!(
            serde_json::to_value(&page).unwrap(),
            json!({"threads": [], "nextCursor": null, "total": 0, "unread": 0, "importantUnread": 0})
        );
    }

    #[test]
    fn contact_detail_flattens_contact() {
        let contact = Contact {
            id: 1,
            name: "Anna Muster".into(),
            email: "anna@example.org".into(),
            kind: ContactKind::Person,
            company: None,
            phone: None,
            logo_domain: Some("example.org".into()),
            important: false,
            blocked: false,
            spam: false,
            trust_images: true,
            message_count: 3,
            first_seen: Some(1),
            last_seen: Some(2),
        };
        let detail = ContactDetail {
            contact,
            account_ids: vec![1],
            recent: vec![],
            rule_ids: vec![],
        };
        let v = serde_json::to_value(&detail).unwrap();
        assert_eq!(v["email"], json!("anna@example.org"));
        assert_eq!(v["trustImages"], json!(true));
        assert_eq!(v["accountIds"], json!([1]));
        assert!(v.get("contact").is_none());
    }

    #[test]
    fn contact_patch_distinguishes_null_from_absent() {
        let p: ContactPatch = serde_json::from_value(json!({"company": null})).unwrap();
        assert_eq!(p.company, Some(None));
        assert_eq!(p.phone, None);
        let p: ContactPatch =
            serde_json::from_value(json!({"phone": "+41 00 000 00 00", "spam": true})).unwrap();
        assert_eq!(p.phone, Some(Some("+41 00 000 00 00".into())));
        assert_eq!(p.spam, Some(true));
        let p: SettingsPatch =
            serde_json::from_value(json!({"ai": {"model": "x"}, "general": {}})).unwrap();
        assert_eq!(p.ai.unwrap().model.as_deref(), Some("x"));
    }

    fn keys(v: &serde_json::Value) -> Vec<&str> {
        let mut k: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
        k.sort_unstable();
        k
    }

    fn sorted(mut k: Vec<&str>) -> Vec<&str> {
        k.sort_unstable();
        k
    }

    fn summary(draft_id: Option<Id>) -> ThreadSummary {
        ThreadSummary {
            id: 5,
            draft_id,
            account_id: 1,
            subject: "Betreff".into(),
            snippet: "Text".into(),
            sender: Address::new(Some("Anna"), "anna@example.org"),
            participants: vec![],
            logo_domain: None,
            date: 1,
            message_count: 1,
            unread: false,
            important: false,
            starred: false,
            has_attachments: false,
            category: Category::Person,
            is_draft: draft_id.is_some(),
            snoozed_until: None,
        }
    }

    /// Field lists copied from `src/lib/api/types.ts`.
    #[test]
    fn thread_summary_matches_typescript() {
        let v = serde_json::to_value(summary(Some(5))).unwrap();
        assert_eq!(
            keys(&v),
            sorted(vec![
                "id",
                "draftId",
                "accountId",
                "subject",
                "snippet",
                "sender",
                "participants",
                "logoDomain",
                "date",
                "messageCount",
                "unread",
                "important",
                "starred",
                "hasAttachments",
                "category",
                "isDraft",
                "snoozedUntil",
            ])
        );
        assert_eq!(v["draftId"], json!(5));
        assert_eq!(
            serde_json::to_value(summary(None)).unwrap()["draftId"],
            json!(null)
        );
        let back: ThreadSummary = serde_json::from_value(v).unwrap();
        assert_eq!(back, summary(Some(5)));
    }

    #[test]
    fn message_body_and_detail_match_typescript() {
        let body = MessageBody {
            html: None,
            text: Some("x".into()),
            remote_images_allowed: false,
            pending: true,
        };
        assert_eq!(
            serde_json::to_value(&body).unwrap(),
            json!({"html": null, "text": "x", "remoteImagesAllowed": false, "pending": true})
        );
        let detail = MessageDetail {
            id: 1,
            thread_id: 2,
            account_id: 3,
            folder_id: 4,
            from: Address::new(None, "a@example.org"),
            to: vec![],
            cc: vec![],
            bcc: vec![],
            reply_to: None,
            subject: String::new(),
            date: 0,
            flags: MessageFlags::default(),
            category: Category::Other,
            important: false,
            summary: None,
            logo_domain: None,
            sender_verified: false,
            draft_id: Some(7),
            body,
            privacy: PrivacyReport::default(),
            attachments: vec![],
            unsubscribe: None,
        };
        let v = serde_json::to_value(&detail).unwrap();
        assert_eq!(
            keys(&v),
            sorted(vec![
                "id",
                "threadId",
                "accountId",
                "folderId",
                "from",
                "to",
                "cc",
                "bcc",
                "replyTo",
                "subject",
                "date",
                "flags",
                "category",
                "important",
                "summary",
                "logoDomain",
                "senderVerified",
                "draftId",
                "body",
                "privacy",
                "attachments",
                "unsubscribe",
            ])
        );
        assert_eq!(v["draftId"], json!(7));
        assert_eq!(
            keys(&v["body"]),
            sorted(vec!["html", "text", "remoteImagesAllowed", "pending"])
        );
    }

    #[test]
    fn new_contract_types_match_typescript() {
        assert_eq!(
            serde_json::to_value(ActionResult { undo_id: Some(9) }).unwrap(),
            json!({"undoId": 9})
        );
        assert_eq!(
            serde_json::to_value(ActionResult::default()).unwrap(),
            json!({"undoId": null})
        );
        assert_eq!(
            serde_json::to_value(StokeEvent::OpFailed {
                account_id: 2,
                message: "Verschieben fehlgeschlagen.".into()
            })
            .unwrap(),
            json!({"type": "opFailed", "accountId": 2, "message": "Verschieben fehlgeschlagen."})
        );
        assert_eq!(
            serde_json::to_value(MailboxView::Unified {
                role: UnifiedRole::Snoozed
            })
            .unwrap(),
            json!({"kind": "unified", "role": "snoozed"})
        );
        let roles: Vec<serde_json::Value> = UnifiedRole::ALL
            .iter()
            .map(|r| serde_json::to_value(r).unwrap())
            .collect();
        assert_eq!(
            roles,
            vec![
                json!("inbox"),
                json!("starred"),
                json!("snoozed"),
                json!("drafts"),
                json!("sent"),
                json!("archive"),
                json!("spam"),
                json!("trash")
            ]
        );
        let q: ThreadQuery = serde_json::from_value(json!({
            "view": {"kind": "unified", "role": "snoozed"},
            "filter": "all", "limit": 50, "cursor": null
        }))
        .unwrap();
        assert_eq!(
            q.view,
            MailboxView::Unified {
                role: UnifiedRole::Snoozed
            }
        );
    }

    #[test]
    fn contact_input_and_ai_model_match_typescript() {
        let input: ContactInput = serde_json::from_value(json!({
            "name": "Anna", "email": "anna@example.org", "company": null, "phone": "+41 00"
        }))
        .unwrap();
        assert_eq!(input.company, None);
        assert_eq!(
            serde_json::to_value(&input).unwrap(),
            json!({"name": "Anna", "email": "anna@example.org", "company": null, "phone": "+41 00"})
        );
        let model = AiModel {
            id: "vendor/model".into(),
            name: "Modell".into(),
            eu_hosted: true,
            zero_retention: false,
        };
        assert_eq!(
            serde_json::to_value(&model).unwrap(),
            json!({"id": "vendor/model", "name": "Modell", "euHosted": true, "zeroRetention": false})
        );
    }

    #[test]
    fn settings_match_typescript() {
        let s = crate::default_settings();
        let v = serde_json::to_value(&s).unwrap();
        assert_eq!(keys(&v), sorted(vec!["ai", "mcp", "privacy", "general"]));
        assert_eq!(
            keys(&v["ai"]),
            sorted(vec![
                "enabled",
                "hasApiKey",
                "apiKeyHint",
                "apiKeyValid",
                "euOnly",
                "euAvailable",
                "model",
                "detectImportance",
                "categorize",
                "summaries",
                "writingHelp",
                "classifiedThisMonth",
                "costThisMonthUsd",
            ])
        );
        assert_eq!(v["ai"]["apiKeyHint"], json!(null));
        assert_eq!(v["ai"]["apiKeyValid"], json!(null));
        assert_eq!(v["ai"]["euOnly"], json!(true));
        assert_eq!(v["ai"]["euAvailable"], json!(null));
        assert_eq!(
            keys(&v["mcp"]),
            sorted(vec![
                "enabled",
                "allowRead",
                "allowDrafts",
                "allowOrganize",
                "allowContacts",
                "allowRules",
                "connected",
                "command",
            ])
        );
        let back: Settings = serde_json::from_value(v).unwrap();
        assert_eq!(back, s);

        // SettingsPatch: `enabled` is not part of either section any more.
        let patch = SettingsPatch {
            ai: Some(AiSettingsPatch {
                model: Some("m".into()),
                eu_only: Some(false),
                detect_importance: Some(true),
                categorize: Some(true),
                summaries: Some(true),
                writing_help: Some(true),
            }),
            mcp: Some(McpSettingsPatch {
                allow_read: Some(true),
                allow_drafts: Some(true),
                allow_organize: Some(true),
                allow_contacts: Some(true),
                allow_rules: Some(true),
            }),
            privacy: None,
            general: None,
        };
        let v = serde_json::to_value(&patch).unwrap();
        assert_eq!(keys(&v), sorted(vec!["ai", "mcp"]));
        assert_eq!(
            keys(&v["ai"]),
            sorted(vec![
                "model",
                "euOnly",
                "detectImportance",
                "categorize",
                "summaries",
                "writingHelp"
            ])
        );
        assert_eq!(
            keys(&v["mcp"]),
            sorted(vec![
                "allowRead",
                "allowDrafts",
                "allowOrganize",
                "allowContacts",
                "allowRules"
            ])
        );
    }
}
