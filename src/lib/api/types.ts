// Canonical IPC contract between the React frontend and the Rust backend.
// Rust mirrors these types with serde (camelCase). Change this file only via the orchestrator.

export type Id = number;
export type UnixMs = number;

// ---------- Accounts ----------

export type Security = "tls" | "starttls" | "none";
export type McpAccess = "none" | "read" | "triage";

export interface ServerConfig {
  host: string;
  port: number;
  security: Security;
  username: string;
}

export type AccountState =
  | { kind: "ok" }
  | { kind: "syncing"; done: number; total: number }
  | { kind: "needsPassword" }
  | { kind: "offline" }
  | { kind: "error"; message: string };

export interface Account {
  id: Id;
  name: string;
  email: string;
  displayName: string;
  imap: ServerConfig;
  smtp: ServerConfig;
  sortOrder: number;
  mcpAccess: McpAccess;
  state: AccountState;
  unreadCount: number;
  lastSyncAt: UnixMs | null;
  /** Plain text the backend puts below the written text of every new mail, reply and forward. Empty: none. */
  signature: string;
}

export interface AccountInput {
  name: string;
  email: string;
  displayName: string;
  imap: ServerConfig;
  smtp: ServerConfig;
}

// ---------- Folders ----------

export type FolderRole = "inbox" | "drafts" | "sent" | "archive" | "spam" | "trash" | "custom";

export interface Folder {
  id: Id;
  accountId: Id;
  parentId: Id | null;
  name: string;
  path: string;
  role: FolderRole;
  unreadCount: number;
  totalCount: number;
  sortOrder: number;
}

// ---------- Threads and messages ----------

export type Category = "person" | "notification" | "newsletter" | "receipt" | "other";

export interface Address {
  name: string | null;
  email: string;
}

export type UnifiedRole =
  | "inbox"
  | "starred"
  | "snoozed"
  | "drafts"
  | "sent"
  | "archive"
  | "spam"
  | "trash";

export type MailboxView =
  | { kind: "unified"; role: UnifiedRole }
  | { kind: "folder"; folderId: Id };

export type ThreadFilter = "all" | "important" | "people" | "newsletters" | "unread";

export interface ThreadQuery {
  view: MailboxView;
  filter: ThreadFilter;
  limit: number;
  cursor: string | null;
}

export interface ThreadSummary {
  /** Thread id. For a draft row this equals draftId, so never pass it to threadGet when isDraft is true. */
  id: Id;
  /** Set when the row is a draft: open it with draftGet(draftId). */
  draftId: Id | null;
  accountId: Id;
  subject: string;
  snippet: string;
  sender: Address;
  participants: Address[];
  /** Domain to show a sender logo for, or null to show initials. */
  logoDomain: string | null;
  date: UnixMs;
  messageCount: number;
  unread: boolean;
  important: boolean;
  starred: boolean;
  hasAttachments: boolean;
  category: Category;
  isDraft: boolean;
  snoozedUntil: UnixMs | null;
}

/** Counts here are threads in the view with the filter applied. Account and Folder unreadCount count messages. */
export interface ThreadPage {
  threads: ThreadSummary[];
  nextCursor: string | null;
  total: number;
  unread: number;
  importantUnread: number;
}

export interface MessageFlags {
  seen: boolean;
  starred: boolean;
  answered: boolean;
  draft: boolean;
}

export interface PrivacyReport {
  trackersBlocked: number;
  imagesBlocked: number;
  linksCleaned: number;
}

export interface MessageBody {
  /** Sanitised HTML, safe to place in a sandboxed iframe. Null for plain-text mail. */
  html: string | null;
  text: string | null;
  remoteImagesAllowed: boolean;
  /** True while the body has not been downloaded yet. A mailChanged event follows when it arrives. */
  pending: boolean;
}

export interface Attachment {
  id: Id;
  filename: string;
  mime: string;
  size: number;
  inline: boolean;
}

export interface UnsubscribeInfo {
  method: "oneClick" | "mailto" | "link";
  target: string;
}

export interface MessageDetail {
  id: Id;
  threadId: Id;
  accountId: Id;
  folderId: Id;
  from: Address;
  to: Address[];
  cc: Address[];
  bcc: Address[];
  replyTo: Address | null;
  subject: string;
  date: UnixMs;
  flags: MessageFlags;
  category: Category;
  important: boolean;
  /** One-sentence AI summary, if summaries are enabled and one exists. */
  summary: string | null;
  logoDomain: string | null;
  /** True when DKIM or SPF passed according to the receiving server. */
  senderVerified: boolean;
  /** Set when this message is an editable draft: open it with draftGet(draftId). */
  draftId: Id | null;
  body: MessageBody;
  privacy: PrivacyReport;
  attachments: Attachment[];
  unsubscribe: UnsubscribeInfo | null;
}

/**
 * markUnread marks the latest incoming message; star marks the latest message.
 * trash also moves the sent copies of the thread. move to a folder of another account is an error.
 */
export type ThreadAction =
  | { kind: "archive" }
  | { kind: "trash" }
  | { kind: "spam" }
  | { kind: "notSpam" }
  | { kind: "markRead" }
  | { kind: "markUnread" }
  | { kind: "star" }
  | { kind: "unstar" }
  | { kind: "setImportant"; value: boolean }
  | { kind: "move"; folderId: Id }
  | { kind: "snooze"; until: UnixMs }
  | { kind: "unsnooze" };

export interface ActionResult {
  /** Pass to activityUndo to revert the action. Null when it cannot be undone. */
  undoId: Id | null;
}

export type RemoteImageScope = "once" | "sender";

export interface UnsubscribeResult {
  ok: boolean;
  /** German text for the user: what happened, or what to do next. */
  message: string;
}

// ---------- Contacts ----------

export type ContactKind = "person" | "company";
export type ContactFilter = "all" | "people" | "companies" | "blocked";

export interface Contact {
  id: Id;
  name: string;
  email: string;
  kind: ContactKind;
  company: string | null;
  phone: string | null;
  logoDomain: string | null;
  important: boolean;
  blocked: boolean;
  spam: boolean;
  trustImages: boolean;
  messageCount: number;
  firstSeen: UnixMs | null;
  lastSeen: UnixMs | null;
}

export interface ContactDetail extends Contact {
  accountIds: Id[];
  recent: ThreadSummary[];
  ruleIds: Id[];
}

export interface ContactInput {
  name: string;
  email: string;
  company: string | null;
  phone: string | null;
}

export interface ContactPatch {
  name?: string;
  company?: string | null;
  phone?: string | null;
  important?: boolean;
  blocked?: boolean;
  spam?: boolean;
  trustImages?: boolean;
}

// ---------- Drafts ----------

export type ComposeMode = "new" | "reply" | "replyAll" | "forward";
export type DraftOrigin = "user" | "mcp";

export interface DraftAttachment {
  id: Id;
  filename: string;
  mime: string;
  size: number;
}

export interface Draft {
  id: Id;
  accountId: Id;
  mode: ComposeMode;
  /** The message this draft replies to or forwards. */
  sourceMessageId: Id | null;
  to: Address[];
  cc: Address[];
  bcc: Address[];
  subject: string;
  /** Sanitised by the backend before it is returned: drafts can come from MCP or another mail app. */
  bodyHtml: string;
  origin: DraftOrigin;
  attachments: DraftAttachment[];
  updatedAt: UnixMs;
  /** Earliest send time. The draft stays frozen until the send finishes or is taken back. */
  sendAt: UnixMs | null;
  /** User-facing reason when a failed send returned this draft for editing. */
  sendError: string | null;
}

export interface DraftInput {
  id: Id;
  accountId: Id;
  to: Address[];
  cc: Address[];
  bcc: Address[];
  subject: string;
  bodyHtml: string;
}

// ---------- AI ----------

export type RewriteStyle = "shorter" | "formal" | "friendly" | "proofread" | "translate";

export interface RewriteRequest {
  text: string;
  style: RewriteStyle;
  /** BCP 47 code, only for style "translate". */
  targetLanguage: string | null;
}

// ---------- Sichten (inbox triage) ----------

/** The steps of Sichten, in the order they are shown. */
export type SiftSection = "newsletter" | "notification" | "receipt" | "other" | "newSender" | "person";

/**
 * What happens to a card's threads.
 * keep: stays in the inbox; Sichten skips it until new mail arrives in the thread.
 * important: marked important and kept.
 * spam: moved to Spam, and the sender becomes a spam sender (new mail goes to Spam).
 * block: marked read and trashed, and the sender is blocked (new mail is trashed).
 * unsubscribe: the sender's unsubscribe is used, then the threads are trashed.
 */
export type SiftDecision =
  | { kind: "keep" }
  | { kind: "important" }
  | { kind: "archive" }
  | { kind: "trash" }
  | { kind: "spam" }
  | { kind: "block" }
  | { kind: "unsubscribe" }
  | { kind: "move"; folderId: Id }
  | { kind: "snooze"; until: UnixMs };

/** [messageId, folderId, starred, important] of every message in a thread, oldest first. */
export type ReviewSnapshot = [messageId: Id, folderId: Id, starred: boolean, important: boolean][];

export interface SiftThread {
  thread: ThreadSummary;
  /** The thread as it was when the queue was built; siftApply leaves it alone if it changed since. */
  snapshot: ReviewSnapshot;
  /** The newest message is from someone else and the owner has not answered it. */
  awaitingReply: boolean;
}

/** What the owner has done with a sender's mail so far, across all accounts. */
export interface SenderHistory {
  /** Mail received from the sender, in every folder. */
  received: number;
  /** Of those, how many the owner opened. */
  opened: number;
  /** Mail the owner sent to the sender. */
  sent: number;
  lastSentAt: UnixMs | null;
  firstSeen: UnixMs | null;
  /** Earlier mail from the sender now in the trash, the archive and spam. */
  trashed: number;
  archived: number;
  spammed: number;
  /** The custom folder that holds most of the sender's earlier mail. */
  filed: { folderId: Id; count: number } | null;
}

export interface SiftSuggestion {
  decision: SiftDecision;
  /** German, Swiss spelling, at most about eight words. */
  reason: string;
  /** history: the owner's earlier decisions; heuristic: headers and category; ai: OpenRouter. */
  source: "history" | "heuristic" | "ai";
  /** False when Stoke is guessing: the UI shows it quieter and "accept all" leaves it out. */
  sure: boolean;
}

export interface SiftCard {
  /** Stable for the life of a queue: "sender:<section>:<email>" or "thread:<id>". */
  key: string;
  section: SiftSection;
  sender: Address;
  contactId: Id | null;
  logoDomain: string | null;
  /** The sender is a contact marked important. */
  senderImportant: boolean;
  /** Newest first. A card in "person" holds exactly one thread. */
  threads: SiftThread[];
  history: SenderHistory;
  /** How the newest mail offering one can unsubscribe, or null. */
  unsubscribe: UnsubscribeInfo | null;
  suggestion: SiftSuggestion;
}

export interface SiftQueue {
  /** Sections in order; within a section the cards Stoke thinks clear the most mail come first. */
  cards: SiftCard[];
  /** Inbox threads covered by the cards. */
  threadCount: number;
}

export interface SiftAssessment {
  threadId: Id;
  suggestion: SiftSuggestion;
}

export interface SiftApplyInput {
  targets: { threadId: Id; snapshot: ReviewSnapshot }[];
  decision: SiftDecision;
  /** The card's sender. Needed for block, spam, unsubscribe and `future`. */
  senderEmail: string | null;
  /**
   * Also for the sender's future mail. archive and move: a rule "from equals sender".
   * important: the sender is marked important. Ignored for the rest: block, spam and
   * unsubscribe always reach future mail, keep, trash and snooze never do.
   */
  future: boolean;
}

export interface SiftApplyResult {
  /** Reverts everything siftApply changed except the unsubscribe itself. Null when nothing changed. */
  undoId: Id | null;
  /** Threads that changed after the queue was built. They were left as they are. */
  skipped: Id[];
  /** The outcome of the unsubscribe, when one was attempted. */
  unsubscribe: UnsubscribeResult | null;
  /** The rule created for future mail, if any. */
  ruleId: Id | null;
}

// ---------- Rules ----------

export type RuleField = "from" | "to" | "subject" | "listId" | "hasAttachment" | "category";
export type RuleOp = "contains" | "equals" | "endsWith" | "is";

export interface RuleCondition {
  field: RuleField;
  op: RuleOp;
  value: string;
}

export type RuleAction =
  | { kind: "move"; folderId: Id }
  | { kind: "archive" }
  | { kind: "trash" }
  | { kind: "spam" }
  | { kind: "markRead" }
  | { kind: "star" }
  | { kind: "setImportant"; value: boolean }
  | { kind: "setCategory"; category: Category };

export interface Rule {
  id: Id;
  name: string;
  enabled: boolean;
  accountId: Id | null;
  match: "all" | "any";
  conditions: RuleCondition[];
  actions: RuleAction[];
}

export interface RuleInput {
  id: Id | null;
  name: string;
  enabled: boolean;
  accountId: Id | null;
  match: "all" | "any";
  conditions: RuleCondition[];
  actions: RuleAction[];
}

// ---------- Settings ----------

export interface AiModel {
  /** OpenRouter model id. */
  id: string;
  name: string;
  /** Only true when verified for this model and provider; the UI shows the pill only then. */
  euHosted: boolean;
  zeroRetention: boolean;
}

export interface AiSettings {
  /** Derived: a key is stored, a feature below is on and the region requirement can be met. Not patchable. */
  enabled: boolean;
  hasApiKey: boolean;
  /** Last four characters of the stored key, for display. */
  apiKeyHint: string | null;
  /** Result of the last check against OpenRouter. Null when not checked yet. */
  apiKeyValid: boolean | null;
  /** Requests go only through OpenRouter's EU region and fail when that is not possible. Default true. */
  euOnly: boolean;
  /** Whether the stored key may use the EU region. Null when not checked yet. */
  euAvailable: boolean | null;
  model: string;
  detectImportance: boolean;
  categorize: boolean;
  summaries: boolean;
  writingHelp: boolean;
  classifiedThisMonth: number;
  costThisMonthUsd: number;
}

export interface McpSettings {
  /** Derived: true when at least one permission below is on. Not patchable. */
  enabled: boolean;
  allowRead: boolean;
  allowDrafts: boolean;
  allowOrganize: boolean;
  allowContacts: boolean;
  allowRules: boolean;
  /** True when an MCP client used the server in the last minutes. */
  connected: boolean;
  /** The shell command to register with an MCP client, e.g. "stoke mcp". */
  command: string;
}

export interface PrivacySettings {
  blockTrackers: boolean;
  blockRemoteImages: boolean;
  cleanLinks: boolean;
}

export interface GeneralSettings {
  notifications: boolean;
  markReadOnOpen: boolean;
  /** How long "Senden" can be taken back: 0 (off), 5, 10, 20 or 30 seconds. */
  undoSendSeconds: number;
}

export interface Settings {
  ai: AiSettings;
  mcp: McpSettings;
  privacy: PrivacySettings;
  general: GeneralSettings;
}

export interface SettingsPatch {
  ai?: Partial<Pick<AiSettings, "model" | "euOnly" | "detectImportance" | "categorize" | "summaries" | "writingHelp">>;
  mcp?: Partial<Pick<McpSettings, "allowRead" | "allowDrafts" | "allowOrganize" | "allowContacts" | "allowRules">>;
  privacy?: Partial<PrivacySettings>;
  general?: Partial<GeneralSettings>;
}

// ---------- Activity ----------

export type Actor = "mcp" | "rule" | "user";

export interface ActivityEntry {
  id: Id;
  actor: Actor;
  summary: string;
  accountId: Id | null;
  at: UnixMs;
  undoable: boolean;
  undone: boolean;
}

// ---------- Spark import ----------

export interface SparkAccount {
  index: number;
  name: string;
  email: string;
  displayName: string;
  imap: ServerConfig;
  smtp: ServerConfig;
  alreadyAdded: boolean;
}

export interface SparkImportPreview {
  found: boolean;
  accounts: SparkAccount[];
  folderCount: number;
  contactCount: number;
  blockedCount: number;
  /** What could not be read or was skipped (for example accounts that are not IMAP), as German sentences. */
  notes: string[];
}

export interface SparkImportSelection {
  index: number;
  password: string;
}

export interface SparkImportResult {
  index: number;
  ok: boolean;
  accountId: Id | null;
  error: string | null;
}

// ---------- Events ----------

export type StokeEvent =
  | { type: "mailChanged"; accountIds: Id[] }
  | { type: "accountsChanged" }
  | { type: "syncState"; accountId: Id; state: AccountState }
  | { type: "activity"; entry: ActivityEntry }
  /** A queued change failed on the server and was rolled back locally. message is German, for a toast. */
  | { type: "opFailed"; accountId: Id; message: string }
  | { type: "settingsChanged" };

// ---------- API ----------

/** Each method is one Tauri command with the snake_case name (threadsList -> threads_list). */
export interface StokeApi {
  accountsList(): Promise<Account[]>;
  /** password null tests with the password already stored for the account with this address. */
  accountTest(input: AccountInput, password: string | null): Promise<void>;
  accountAdd(input: AccountInput, password: string): Promise<Account>;
  accountUpdate(id: Id, input: AccountInput, password: string | null): Promise<Account>;
  accountRemove(id: Id): Promise<void>;
  accountSetMcpAccess(id: Id, access: McpAccess): Promise<void>;
  /** Plain text, at most 2000 characters, trimmed. Empty turns the signature off. Affects drafts created afterwards. */
  accountSetSignature(id: Id, signature: string): Promise<void>;
  syncNow(accountId: Id | null): Promise<void>;

  foldersList(): Promise<Folder[]>;

  threadsList(query: ThreadQuery): Promise<ThreadPage>;
  threadGet(threadId: Id): Promise<MessageDetail[]>;
  threadsAction(threadIds: Id[], action: ThreadAction): Promise<ActionResult>;
  messageAllowRemoteImages(messageId: Id, scope: RemoteImageScope): Promise<MessageDetail>;
  messageUnsubscribe(messageId: Id): Promise<UnsubscribeResult>;
  attachmentOpen(attachmentId: Id): Promise<void>;
  attachmentSave(attachmentId: Id): Promise<void>;
  search(query: string, limit: number): Promise<ThreadSummary[]>;

  contactsList(filter: ContactFilter, query: string | null): Promise<Contact[]>;
  contactGet(id: Id): Promise<ContactDetail>;
  contactCreate(input: ContactInput): Promise<Contact>;
  contactUpdate(id: Id, patch: ContactPatch): Promise<Contact>;

  /** Creates a draft, prefilled for reply and forward. accountId null picks the default account. */
  draftCreate(mode: ComposeMode, accountId: Id | null, sourceMessageId: Id | null): Promise<Draft>;
  draftGet(id: Id): Promise<Draft>;
  draftSave(input: DraftInput): Promise<Draft>;
  draftDelete(id: Id): Promise<void>;
  /** Opens the native file picker and attaches the chosen files. */
  draftAttach(id: Id): Promise<Draft>;
  draftDetach(id: Id, attachmentId: Id): Promise<Draft>;
  /**
   * The only way mail leaves Stoke. A null sendAt uses the undo window from settings.
   * Resolves with the earliest time the send can start. draftCancelSend takes it back before
   * the send starts. The draft stays frozen while the send is queued or running.
   */
  draftSend(id: Id, sendAt: UnixMs | null): Promise<UnixMs>;
  /**
   * Takes back a send that has not started (undo window or scheduled); the draft is editable
   * again. Rejects when the mail is already on its way.
   */
  draftCancelSend(id: Id): Promise<Draft>;

  aiRewrite(request: RewriteRequest): Promise<string>;
  aiWriteDraft(draftId: Id, brief: string): Promise<string>;
  /** The models the user can pick, with the privacy properties the backend has verified. */
  aiModels(): Promise<AiModel[]>;

  /** Everything in the inbox (one account or all) as Sichten cards, with local suggestions. No network. */
  siftQueue(accountId: Id | null): Promise<SiftQueue>;
  /**
   * Asks the AI about the newest inbox mail of up to 12 threads. Threads it could not judge
   * are missing from the answer. Rejects with a German message when the AI is not set up.
   */
  siftAssess(threadIds: Id[]): Promise<SiftAssessment[]>;
  siftApply(input: SiftApplyInput): Promise<SiftApplyResult>;

  rulesList(): Promise<Rule[]>;
  ruleSave(input: RuleInput): Promise<Rule>;
  ruleDelete(id: Id): Promise<void>;

  settingsGet(): Promise<Settings>;
  settingsUpdate(patch: SettingsPatch): Promise<Settings>;
  /** Stores the key in the Keychain. Null removes it. */
  settingsSetOpenRouterKey(key: string | null): Promise<Settings>;
  settingsCheckOpenRouterKey(): Promise<Settings>;

  /** Lists changes made by MCP and by rules. The user's own actions are not listed. */
  activityList(limit: number): Promise<ActivityEntry[]>;
  /** Reverts an activity entry or the undoId returned by threadsAction. */
  activityUndo(id: Id): Promise<void>;

  sparkImportPreview(): Promise<SparkImportPreview>;
  sparkImportRun(selections: SparkImportSelection[]): Promise<SparkImportResult[]>;

  /** Subscribes to backend events. Resolves to an unsubscribe function. */
  onEvent(handler: (event: StokeEvent) => void): Promise<() => void>;
}
