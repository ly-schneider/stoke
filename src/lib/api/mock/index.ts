import { aiAccessIssue } from "../../aiAccess";
import { ApiError } from "../errors";
import type {
  Account,
  AccountState,
  AccountInput,
  Address,
  ComposeMode,
  Contact,
  ContactDetail,
  ContactFilter,
  Draft,
  Folder,
  FolderRole,
  Id,
  MailboxView,
  MessageDetail,
  RewriteRequest,
  Rule,
  Settings,
  StokeApi,
  StokeEvent,
  ActionResult,
  ThreadAction,
  ThreadPage,
  ThreadQuery,
  ThreadSummary,
} from "../types";
import {
  AI_MODELS,
  createFixtures,
  fillerMessages,
  makeSnippet,
  quoteBlock,
  stripQuote,
  type ActivityRec,
  type MockState,
  type MsgRec,
} from "./fixtures";
import { rewrite } from "./rewrite";

export type MockScenario = "default" | "firstrun" | "empty" | "trouble";

export interface MockOptions {
  /** Simulated round trip in ms. 0 in tests. */
  latency?: number;
  /**
   * default: the designed inbox. firstrun: no accounts, Spark import with notes.
   * empty: accounts imported, database empty, first sync about to run.
   * trouble: one account each needs a password, is offline, reports an error.
   */
  scenario?: MockScenario;
  /** Delay between first-sync batches, in ms. */
  syncTick?: number;
  /** How long a pending body takes to "download", in ms. */
  bodyDelay?: number;
  /** firstrun only: include the notes stoke-import writes for skipped items. Default true. */
  sparkNotes?: boolean;
  now?: number;
}

export interface MockApi extends StokeApi {
  state: MockState;
  /** Drops a new mail into the first inbox, as if it had just synced. */
  simulateIncoming(): void;
  /** Puts an account into a sync state, as the engine would report it. */
  setAccountState(accountId: Id, state: AccountState): void;
  /** The next thread action is applied locally, then fails on the "server" and is rolled back. */
  failNextAction(message: string): void;
  /** Makes the next queued send fail with a server reason. */
  failNextSend(message: string): void;
  /** Releases the mail of a fresh database in batches, newest first, like a first sync. */
  startFirstSync(): void;
}

const SCENARIOS: MockScenario[] = ["default", "firstrun", "empty", "trouble"];

const INBOX_LIKE = new Set<FolderRole>(["inbox"]);

function browserDefaults(): MockOptions {
  if (typeof window === "undefined" || import.meta.env.MODE === "test") return { latency: 0 };
  const params = new URLSearchParams(window.location.search);
  const scenario = params.get("scenario") as MockScenario | null;
  return {
    latency: Number(params.get("latency") ?? 70),
    scenario: scenario && SCENARIOS.includes(scenario) ? scenario : "default",
    sparkNotes: params.get("notes") !== "0",
  };
}

export function createMockApi(options: MockOptions = browserDefaults()): MockApi {
  const latency = options.latency ?? 0;
  const s = createFixtures(options.now ?? Date.now());
  const hidden = new Set<Id>();
  const pendingSends = new Map<Id, ReturnType<typeof setTimeout>>();
  if (options.scenario === "firstrun") {
    s.accounts.forEach((a) => hidden.add(a.id));
    s.spark.accounts.forEach((a) => (a.alreadyAdded = false));
    // The sentences stoke-import writes for what it skips.
    s.spark.notes =
      options.sparkNotes === false
        ? []
        : ["Arbeit: Anmeldung über OAuth wird nicht unterstützt, übersprungen.", "12 Kontakte ohne gültige Adresse wurden übersprungen."];
  }
  // Mail of a fresh database, released by startFirstSync newest first.
  let backlog: MsgRec[] = [];
  if (options.scenario === "empty") {
    backlog = [...s.messages.values()].filter((m) => !m.draft);
    backlog.push(...fillerMessages(s, 1200, options.now ?? Date.now()));
    backlog.sort((a, b) => b.date - a.date);
    s.messages.clear();
    s.drafts.clear();
    for (const a of s.accounts) {
      a.lastSyncAt = null;
      a.state = { kind: "syncing", done: 0, total: 0 };
    }
  }
  if (options.scenario === "trouble") {
    const set = (id: Id, state: AccountState) => (s.accounts.find((a) => a.id === id)!.state = state);
    set(2, { kind: "needsPassword" });
    set(4, { kind: "offline" });
    set(5, { kind: "error", message: "Der Server hat die Anmeldung abgelehnt: Zertifikat abgelaufen." });
  }

  const listeners = new Set<(e: StokeEvent) => void>();
  const emit = (event: StokeEvent) => {
    setTimeout(() => listeners.forEach((l) => l(event)), latency);
  };
  const mailChanged = (...accountIds: Id[]) => emit({ type: "mailChanged", accountIds: [...new Set(accountIds)] });

  // ---------- Lookups ----------

  const visibleAccounts = () => s.accounts.filter((a) => !hidden.has(a.id)).sort((a, b) => a.sortOrder - b.sortOrder);
  const visibleMessages = () => [...s.messages.values()].filter((m) => !hidden.has(m.accountId));
  const folder = (id: Id) => s.folders.find((f) => f.id === id);
  const folderOf = (accountId: Id, role: FolderRole) => {
    const f = s.folders.find((x) => x.accountId === accountId && x.role === role);
    if (!f) throw new ApiError("Ordner nicht gefunden.");
    return f;
  };
  const account = (id: Id) => {
    const a = s.accounts.find((x) => x.id === id && !hidden.has(x.id));
    if (!a) throw new ApiError("Konto nicht gefunden.");
    return a;
  };
  const selfAddress = (accountId: Id): Address => {
    const a = account(accountId);
    return { name: a.displayName, email: a.email };
  };
  const threadMessages = (threadId: Id) => [...s.messages.values()].filter((m) => m.threadId === threadId).sort((a, b) => a.date - b.date);
  const contactByEmail = (email: string) => s.contacts.find((c) => c.email.toLowerCase() === email.toLowerCase());

  function matchesView(m: MsgRec, view: MailboxView): boolean {
    const f = folder(m.folderId);
    if (!f) return false;
    if (view.kind === "folder") return f.id === view.folderId && (f.role === "drafts" ? m.draft : !m.draft);
    if (view.role === "drafts") return m.draft;
    if (m.draft) return false;
    if (view.role === "snoozed") {
      const t = s.threads.get(m.threadId);
      return f.role === "inbox" && !!t?.snoozedUntil && t.snoozedUntil > Date.now();
    }
    if (view.role === "starred") {
      if (f.role === "trash" || f.role === "spam") return false;
      return threadMessages(m.threadId).some((x) => x.starred);
    }
    return f.role === view.role;
  }

  function isInboxView(view: MailboxView) {
    if (view.kind === "unified") return view.role === "inbox";
    const f = folder(view.folderId);
    return !!f && INBOX_LIKE.has(f.role);
  }

  function summarize(threadId: Id, relevant: MsgRec[]): ThreadSummary {
    const t = s.threads.get(threadId)!;
    const all = threadMessages(threadId);
    const latest = relevant.reduce((a, b) => (b.date > a.date ? b : a));
    const participants = new Map<string, Address>();
    for (const m of all) for (const a of [m.from, ...m.to, ...m.cc]) participants.set(a.email.toLowerCase(), a);
    const real = all.filter((m) => !m.draft);
    return {
      id: threadId,
      draftId: null,
      accountId: t.accountId,
      subject: latest.subject,
      snippet: latest.snippet,
      sender: latest.from,
      participants: [...participants.values()],
      logoDomain: t.logoDomain,
      date: latest.date,
      messageCount: Math.max(real.length, 1),
      unread: relevant.some((m) => !m.seen),
      important: t.important,
      starred: all.some((m) => m.starred),
      hasAttachments: all.some((m) => m.attachments.length > 0),
      category: t.category,
      isDraft: false,
      snoozedUntil: t.snoozedUntil,
    };
  }

  /** Drafts are listed one row per draft; the row id is the draft id. */
  function draftRow(m: MsgRec): ThreadSummary {
    const t = s.threads.get(m.threadId);
    return {
      id: m.id,
      draftId: m.id,
      accountId: m.accountId,
      subject: m.subject,
      snippet: m.snippet,
      sender: m.from,
      participants: [m.from, ...m.to, ...m.cc],
      logoDomain: null,
      date: m.date,
      messageCount: 1,
      unread: false,
      important: false,
      starred: false,
      hasAttachments: m.attachments.length > 0,
      category: t?.category ?? "person",
      isDraft: true,
      snoozedUntil: null,
    };
  }

  function isDraftsView(view: MailboxView) {
    if (view.kind === "unified") return view.role === "drafts";
    return folder(view.folderId)?.role === "drafts";
  }

  function threadsInView(view: MailboxView): ThreadSummary[] {
    if (isDraftsView(view)) {
      return visibleMessages()
        .filter((m) => matchesView(m, view))
        .map(draftRow)
        .sort((a, b) => b.date - a.date);
    }
    const byThread = new Map<Id, MsgRec[]>();
    for (const m of visibleMessages()) {
      if (!matchesView(m, view)) continue;
      const list = byThread.get(m.threadId) ?? [];
      list.push(m);
      byThread.set(m.threadId, list);
    }
    const now = Date.now();
    const inbox = isInboxView(view);
    const out: ThreadSummary[] = [];
    for (const [tid, msgs] of byThread) {
      const t = s.threads.get(tid);
      if (!t) continue;
      if (inbox && t.snoozedUntil && t.snoozedUntil > now) continue;
      out.push(summarize(tid, msgs));
    }
    return out.sort((a, b) => b.date - a.date);
  }

  function detail(m: MsgRec): MessageDetail {
    const t = s.threads.get(m.threadId)!;
    const trusted = !!contactByEmail(m.from.email)?.trustImages;
    const allowed = m.remoteImagesAllowed || trusted || !s.settings.privacy.blockRemoteImages;
    return {
      id: m.id,
      threadId: m.threadId,
      accountId: m.accountId,
      folderId: m.folderId,
      from: m.from,
      to: m.to,
      cc: m.cc,
      bcc: m.bcc,
      replyTo: m.replyTo,
      subject: m.subject,
      date: m.date,
      flags: { seen: m.seen, starred: m.starred, answered: m.answered, draft: m.draft },
      category: t.category,
      important: t.important,
      summary: s.settings.ai.enabled && s.settings.ai.summaries ? m.summary : null,
      logoDomain: t.logoDomain,
      senderVerified: m.senderVerified,
      draftId: m.draft && s.drafts.has(m.id) ? m.id : null,
      body: {
        html: allowed && m.htmlLoaded ? m.htmlLoaded : m.html,
        text: m.text,
        remoteImagesAllowed: allowed,
        pending: !!m.pending,
      },
      privacy: { ...m.privacy, imagesBlocked: allowed ? 0 : m.privacy.imagesBlocked },
      attachments: m.attachments,
      unsubscribe: m.unsubscribe,
    };
  }

  function folderCounts(f: Folder): Folder {
    let unread = 0;
    let total = 0;
    for (const m of s.messages.values()) {
      if (m.folderId !== f.id) continue;
      if (f.role === "drafts" ? !m.draft : m.draft) continue;
      total++;
      if (!m.seen) unread++;
    }
    return { ...f, unreadCount: f.role === "drafts" ? 0 : unread, totalCount: total };
  }

  function sortKey(c: Contact) {
    if (c.kind === "company") return c.name;
    const parts = c.name.trim().split(/\s+/);
    return parts.length > 1 ? `${parts[parts.length - 1]} ${parts.slice(0, -1).join(" ")}` : c.name;
  }

  function moveThreadMessages(threadId: Id, target: Folder) {
    for (const m of threadMessages(threadId)) {
      if (m.draft) continue;
      const f = folder(m.folderId);
      if (f?.role === "sent" && target.role !== "trash") continue;
      m.folderId = target.id;
    }
  }

  function upsertContact(addr: Address, accountId: Id) {
    const existing = contactByEmail(addr.email);
    if (existing) {
      existing.messageCount += 1;
      existing.lastSeen = Date.now();
      if (!existing.accountIds.includes(accountId)) existing.accountIds.push(accountId);
      return existing;
    }
    const c = {
      id: Math.max(...s.contacts.map((x) => x.id)) + 1,
      name: addr.name ?? addr.email,
      email: addr.email,
      kind: "person" as const,
      company: null,
      phone: null,
      logoDomain: null,
      important: false,
      blocked: false,
      spam: false,
      trustImages: false,
      messageCount: 1,
      firstSeen: Date.now(),
      lastSeen: Date.now(),
      accountIds: [accountId],
    };
    s.contacts.push(c);
    return c;
  }

  function addAccount(input: AccountInput, existingId?: Id): Account {
    const id = existingId ?? Math.max(0, ...s.accounts.map((a) => a.id)) + 1;
    const acc: Account = {
      id,
      ...input,
      sortOrder: id,
      mcpAccess: "read",
      state: { kind: "ok" },
      unreadCount: 0,
      lastSyncAt: Date.now(),
    };
    s.accounts.push(acc);
    const roles: [FolderRole, string][] = [
      ["inbox", "INBOX"],
      ["drafts", "Drafts"],
      ["sent", "Sent"],
      ["archive", "Archive"],
      ["spam", "Junk"],
      ["trash", "Trash"],
    ];
    roles.forEach(([role, name], i) =>
      s.folders.push({
        id: id * 100 + i + 1,
        accountId: id,
        parentId: null,
        name,
        path: name,
        role,
        unreadCount: 0,
        totalCount: 0,
        sortOrder: i,
      }),
    );
    return acc;
  }

  function checkLogin(input: AccountInput, password: string | null) {
    if (!input.email.includes("@")) throw new ApiError("Die E-Mail-Adresse ist ungültig.");
    if (!input.imap.host.trim() || !input.smtp.host.trim()) throw new ApiError("Es fehlt ein Server.");
    if (password !== null && !password.trim()) throw new ApiError("Es fehlt das Passwort.");
    if (password === "falsch") throw new ApiError("Anmeldung fehlgeschlagen. Prüfe Benutzername und Passwort.");
  }

  function writeDraft(d: Draft) {
    s.drafts.set(d.id, d);
    const m = s.messages.get(d.id);
    if (!m) return;
    m.to = d.to;
    m.cc = d.cc;
    m.bcc = d.bcc;
    m.subject = d.subject;
    m.html = d.bodyHtml;
    m.snippet = makeSnippet(null, stripQuote(d.bodyHtml));
    m.date = d.updatedAt;
    m.attachments = d.attachments.map((a) => ({ ...a, inline: false }));
    if (m.accountId !== d.accountId) {
      m.accountId = d.accountId;
      m.folderId = folderOf(d.accountId, "drafts").id;
      const t = s.threads.get(m.threadId);
      if (t && threadMessages(t.id).length === 1) t.accountId = d.accountId;
    }
  }

  function ensureEditable(d: Draft) {
    if (d.sendAt !== null) throw new ApiError("Dieser Entwurf wird gesendet und lässt sich nicht mehr ändern. Nimm das Senden zuerst zurück.");
  }

  function sendDraft(id: Id) {
    const d = s.drafts.get(id);
    const m = s.messages.get(id);
    if (!d || !m) return;
    const failure = nextSendFailure;
    nextSendFailure = null;
    if (failure) {
      writeDraft({ ...d, sendAt: null, sendError: failure, updatedAt: Date.now() });
      emit({ type: "opFailed", accountId: d.accountId, message: `Senden fehlgeschlagen, die Nachricht liegt wieder bei den Entwürfen: ${failure}` });
      mailChanged(d.accountId);
      return;
    }
    m.draft = false;
    m.seen = true;
    m.folderId = folderOf(d.accountId, "sent").id;
    m.date = Date.now();
    m.html = d.bodyHtml;
    s.drafts.delete(id);
    if (d.sourceMessageId) {
      const src = s.messages.get(d.sourceMessageId);
      if (src) src.answered = true;
    }
    for (const a of [...d.to, ...d.cc, ...d.bcc]) upsertContact(a, d.accountId);
    mailChanged(d.accountId);
  }

  // Undo for the user's own actions. Not listed in activityList, but activityUndo accepts the ids.
  const undoStack = new Map<Id, () => void>();
  let nextFailure: string | null = null;
  let nextSendFailure: string | null = null;

  const attachPool: [string, string, number][] = [
    ["Offerte-2027.pdf", "application/pdf", 182_000],
    ["Moodboard.png", "image/png", 2_400_000],
    ["Vertrag-unterzeichnet.pdf", "application/pdf", 340_000],
  ];
  let attachCounter = 0;

  /** enabled is derived, as in the backend: a key plus any feature for the AI, any permission for MCP. */
  function derive(next: Settings): Settings {
    const ai = next.ai;
    const mcp = next.mcp;
    const regionOk = !(ai.euOnly && ai.euAvailable === false);
    const aiOn = ai.hasApiKey && regionOk && (ai.detectImportance || ai.categorize || ai.summaries || ai.writingHelp);
    const mcpOn = mcp.allowRead || mcp.allowDrafts || mcp.allowOrganize || mcp.allowContacts || mcp.allowRules;
    return { ...next, ai: { ...ai, enabled: aiOn }, mcp: { ...mcp, enabled: mcpOn, connected: mcpOn && mcp.connected } };
  }

  // ---------- API ----------

  const impl: StokeApi = {
    async accountsList() {
      return visibleAccounts().map((a) => ({
        ...a,
        unreadCount: folderCounts(folderOf(a.id, "inbox")).unreadCount,
      }));
    },
    async accountTest(input, password) {
      if (password === null && !s.accounts.some((a) => a.email === input.email && !hidden.has(a.id)))
        throw new ApiError("Für diese Adresse ist kein Passwort gespeichert.");
      checkLogin(input, password);
    },
    async accountAdd(input, password) {
      checkLogin(input, password);
      if (s.accounts.some((a) => a.email === input.email && !hidden.has(a.id))) throw new ApiError("Dieses Konto ist schon eingerichtet.");
      const acc = addAccount(input);
      emit({ type: "accountsChanged" });
      return acc;
    },
    async accountUpdate(id, input, password) {
      checkLogin(input, password);
      const a = account(id);
      Object.assign(a, input);
      if (password !== null && a.state.kind === "needsPassword") {
        a.state = { kind: "ok" };
        a.lastSyncAt = Date.now();
        emit({ type: "syncState", accountId: id, state: a.state });
      }
      emit({ type: "accountsChanged" });
      return a;
    },
    async accountRemove(id) {
      account(id);
      s.accounts = s.accounts.filter((a) => a.id !== id);
      const folderIds = new Set(s.folders.filter((f) => f.accountId === id).map((f) => f.id));
      s.folders = s.folders.filter((f) => f.accountId !== id);
      for (const [mid, m] of s.messages) if (folderIds.has(m.folderId)) s.messages.delete(mid);
      for (const [tid, t] of s.threads) if (t.accountId === id) s.threads.delete(tid);
      for (const [did, d] of s.drafts) if (d.accountId === id) s.drafts.delete(did);
      emit({ type: "accountsChanged" });
      mailChanged(id);
    },
    async accountSetMcpAccess(id, access) {
      account(id).mcpAccess = access;
      emit({ type: "accountsChanged" });
    },
    async syncNow(accountId) {
      const targets = accountId === null ? visibleAccounts() : [account(accountId)];
      for (const a of targets) {
        const total = 40;
        let done = 0;
        a.state = { kind: "syncing", done, total };
        emit({ type: "syncState", accountId: a.id, state: a.state });
        const tick = () => {
          done += 10;
          if (done >= total) {
            a.state = { kind: "ok" };
            a.lastSyncAt = Date.now();
            emit({ type: "syncState", accountId: a.id, state: a.state });
            emit({ type: "accountsChanged" });
            return;
          }
          a.state = { kind: "syncing", done, total };
          emit({ type: "syncState", accountId: a.id, state: a.state });
          setTimeout(tick, 250);
        };
        setTimeout(tick, 250);
      }
    },

    async foldersList() {
      return s.folders.filter((f) => !hidden.has(f.accountId)).map(folderCounts);
    },

    async threadsList(query: ThreadQuery): Promise<ThreadPage> {
      const all = threadsInView(query.view);
      const filtered = all.filter((t) => {
        switch (query.filter) {
          case "important":
            return t.important;
          case "people":
            return t.category === "person";
          case "newsletters":
            return t.category === "newsletter";
          case "unread":
            return t.unread;
          default:
            return true;
        }
      });
      const offset = query.cursor ? Number(query.cursor) : 0;
      const page = filtered.slice(offset, offset + query.limit);
      const next = offset + query.limit < filtered.length ? String(offset + query.limit) : null;
      return {
        threads: page,
        nextCursor: next,
        total: filtered.length,
        unread: filtered.filter((t) => t.unread).length,
        importantUnread: filtered.filter((t) => t.important && t.unread).length,
      };
    },

    async threadGet(threadId) {
      const msgs = threadMessages(threadId).filter((m) => !hidden.has(m.accountId));
      if (msgs.length === 0) throw new ApiError("Diese Unterhaltung gibt es nicht mehr.");
      // Like the backend: answer at once, download the body, then announce it.
      const waiting = msgs.filter((m) => m.pending);
      if (waiting.length) {
        setTimeout(
          () => {
            waiting.forEach((m) => (m.pending = false));
            mailChanged(waiting[0].accountId);
          },
          options.bodyDelay ?? (latency > 0 ? 1500 : 0),
        );
      }
      return msgs.map(detail);
    },

    async threadsAction(threadIds, action: ThreadAction): Promise<ActionResult> {
      const touched: Id[] = [];
      const before = threadIds.flatMap((tid) => {
        const t = s.threads.get(tid);
        if (!t) return [];
        return [
          {
            t,
            important: t.important,
            snoozedUntil: t.snoozedUntil,
            msgs: threadMessages(tid).map((m) => ({ m, folderId: m.folderId, seen: m.seen, starred: m.starred })),
          },
        ];
      });
      for (const tid of threadIds) {
        const t = s.threads.get(tid);
        if (!t) continue;
        touched.push(t.accountId);
        const msgs = threadMessages(tid).filter((m) => !m.draft);
        switch (action.kind) {
          case "archive":
            moveThreadMessages(tid, folderOf(t.accountId, "archive"));
            break;
          case "trash":
            moveThreadMessages(tid, folderOf(t.accountId, "trash"));
            break;
          case "spam":
            moveThreadMessages(tid, folderOf(t.accountId, "spam"));
            break;
          case "notSpam":
            moveThreadMessages(tid, folderOf(t.accountId, "inbox"));
            break;
          case "move": {
            const target = folder(action.folderId);
            if (!target) throw new ApiError("Ordner nicht gefunden.");
            if (target.accountId !== t.accountId) throw new ApiError("Verschieben zwischen Konten geht nicht.");
            moveThreadMessages(tid, target);
            break;
          }
          case "markRead":
            msgs.forEach((m) => (m.seen = true));
            break;
          case "markUnread":
            if (msgs.length) msgs[msgs.length - 1].seen = false;
            break;
          case "star":
            if (msgs.length) msgs[msgs.length - 1].starred = true;
            break;
          case "unstar":
            msgs.forEach((m) => (m.starred = false));
            break;
          case "setImportant":
            t.important = action.value;
            break;
          case "snooze":
            t.snoozedUntil = action.until;
            break;
          case "unsnooze":
            t.snoozedUntil = null;
            break;
        }
      }
      mailChanged(...touched);
      const undoId = s.nextId++;
      const restore = () => {
        for (const b of before) {
          b.t.important = b.important;
          b.t.snoozedUntil = b.snoozedUntil;
          for (const x of b.msgs) Object.assign(x.m, { folderId: x.folderId, seen: x.seen, starred: x.starred });
        }
        mailChanged(...touched);
      };
      undoStack.set(undoId, restore);
      if (nextFailure !== null && touched.length) {
        const message = nextFailure;
        nextFailure = null;
        // The queue drains later: the server refuses, the store rolls back, the app reports it.
        setTimeout(
          () => {
            undoStack.delete(undoId);
            restore();
            emit({ type: "opFailed", accountId: touched[0], message });
          },
          latency > 0 ? 900 : 0,
        );
      }
      return { undoId };
    },

    async messageAllowRemoteImages(messageId, scope) {
      const m = s.messages.get(messageId);
      if (!m) throw new ApiError("Nachricht nicht gefunden.");
      m.remoteImagesAllowed = true;
      if (scope === "sender") {
        const c = upsertContact(m.from, m.accountId);
        c.trustImages = true;
        for (const x of s.messages.values()) if (x.from.email === m.from.email) x.remoteImagesAllowed = true;
      }
      mailChanged(m.accountId);
      return detail(m);
    },

    async messageUnsubscribe(messageId) {
      const m = s.messages.get(messageId);
      if (!m?.unsubscribe) throw new ApiError("Diese Mail bietet keine Abmeldung an.");
      const who = m.from.name ?? m.from.email;
      switch (m.unsubscribe.method) {
        case "oneClick":
          return { ok: true, message: `Abgemeldet. ${who} schickt dir keine Newsletter mehr.` };
        case "mailto":
          return { ok: true, message: `Abmeldung an ${who} gesendet.` };
        default:
          return { ok: false, message: `${who} bietet nur eine Abmeldung über die Website an.` };
      }
    },

    async attachmentOpen() {},
    async attachmentSave() {},

    async search(query, limit) {
      const tokens = query.toLowerCase().split(/\s+/).filter(Boolean);
      if (tokens.length === 0) return [];
      const byThread = new Map<Id, MsgRec[]>();
      for (const m of visibleMessages()) {
        if (m.draft || folder(m.folderId)?.role === "trash") continue;
        const list = byThread.get(m.threadId) ?? [];
        list.push(m);
        byThread.set(m.threadId, list);
      }
      const hits: ThreadSummary[] = [];
      for (const [tid, msgs] of byThread) {
        const hay = msgs
          .map((m) => [m.subject, m.snippet, m.text ?? "", m.from.name ?? "", m.from.email, ...m.to.map((a) => a.email)].join(" "))
          .join(" ")
          .toLowerCase();
        if (tokens.every((tok) => hay.includes(tok))) hits.push(summarize(tid, msgs));
      }
      return hits.sort((a, b) => b.date - a.date).slice(0, limit);
    },

    async contactsList(filter: ContactFilter, query) {
      const q = query?.trim().toLowerCase() ?? "";
      return s.contacts
        .filter((c) => {
          if (filter === "people" && c.kind !== "person") return false;
          if (filter === "companies" && c.kind !== "company") return false;
          if (filter === "blocked" && !c.blocked) return false;
          if (!q) return true;
          return [c.name, c.email, c.company ?? ""].some((v) => v.toLowerCase().includes(q));
        })
        .sort((a, b) => sortKey(a).localeCompare(sortKey(b), "de-CH", { sensitivity: "base" }))
        .map(({ accountIds: _ignored, ...c }) => c);
    },

    async contactGet(id): Promise<ContactDetail> {
      const c = s.contacts.find((x) => x.id === id);
      if (!c) throw new ApiError("Kontakt nicht gefunden.");
      const email = c.email.toLowerCase();
      const byThread = new Map<Id, MsgRec[]>();
      for (const m of visibleMessages()) {
        if (m.draft) continue;
        if (![m.from, ...m.to, ...m.cc].some((a) => a.email.toLowerCase() === email)) continue;
        const list = byThread.get(m.threadId) ?? [];
        list.push(m);
        byThread.set(m.threadId, list);
      }
      const recent = [...byThread]
        .map(([tid, msgs]) => summarize(tid, msgs))
        .sort((a, b) => b.date - a.date)
        .slice(0, 5);
      const domain = email.split("@")[1];
      const ruleIds = s.rules
        .filter((r) =>
          r.conditions.some(
            (cond) =>
              (cond.field === "from" || cond.field === "to") &&
              (email.endsWith(cond.value.toLowerCase()) || cond.value.toLowerCase() === domain),
          ),
        )
        .map((r) => r.id);
      return { ...c, accountIds: c.accountIds.filter((a) => !hidden.has(a)), recent, ruleIds };
    },

    async contactCreate(input) {
      const email = input.email.trim();
      if (!/^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(email)) throw new ApiError("Die E-Mail-Adresse ist ungültig.");
      if (contactByEmail(email)) throw new ApiError("Diesen Kontakt gibt es schon.");
      const c = {
        id: Math.max(...s.contacts.map((x) => x.id)) + 1,
        name: input.name.trim() || email,
        email,
        kind: "person" as const,
        company: input.company?.trim() || null,
        phone: input.phone?.trim() || null,
        logoDomain: null,
        important: false,
        blocked: false,
        spam: false,
        trustImages: false,
        messageCount: 0,
        firstSeen: Date.now(),
        lastSeen: null,
        accountIds: [],
      };
      s.contacts.push(c);
      const { accountIds: _ignored, ...contact } = c;
      return contact;
    },

    async contactUpdate(id, patch) {
      const c = s.contacts.find((x) => x.id === id);
      if (!c) throw new ApiError("Kontakt nicht gefunden.");
      Object.assign(c, patch);
      if (patch.blocked) c.important = false;
      mailChanged(...c.accountIds);
      const { accountIds: _ignored, ...rest } = c;
      return rest;
    },

    async draftCreate(mode: ComposeMode, accountId, sourceMessageId) {
      const source = sourceMessageId !== null ? s.messages.get(sourceMessageId) : undefined;
      if (mode !== "new" && !source) throw new ApiError("Die ursprüngliche Nachricht fehlt.");
      const accId = accountId ?? source?.accountId ?? visibleAccounts()[0]?.id;
      if (accId === undefined) throw new ApiError("Richte zuerst ein Konto ein.");
      const self = selfAddress(accId);
      const notSelf = (a: Address) => a.email.toLowerCase() !== self.email.toLowerCase();
      let to: Address[] = [];
      let cc: Address[] = [];
      let subject = "";
      let body = "<p><br></p>";
      let attachments: Draft["attachments"] = [];
      if (source) {
        const fromSelf = !notSelf(source.from);
        const replyTarget = source.replyTo ?? source.from;
        const base = source.subject.replace(/^((re|aw|fwd|wg):\s*)+/i, "");
        if (mode === "reply") {
          to = fromSelf ? source.to : [replyTarget];
          subject = `Re: ${base}`;
        } else if (mode === "replyAll") {
          to = fromSelf ? source.to : [replyTarget, ...source.to.filter(notSelf)];
          cc = source.cc.filter(notSelf);
          subject = `Re: ${base}`;
        } else {
          subject = `Fwd: ${base}`;
          attachments = source.attachments.map((a) => ({ id: a.id + 500_000, filename: a.filename, mime: a.mime, size: a.size }));
        }
        body += quoteBlock(source);
      }
      const threadId = source && mode !== "forward" ? source.threadId : s.nextId++;
      if (!s.threads.has(threadId)) {
        s.threads.set(threadId, {
          id: threadId,
          accountId: accId,
          category: "person",
          important: false,
          logoDomain: null,
          snoozedUntil: null,
        });
      }
      const id = s.nextId++;
      const now = Date.now();
      const draft: Draft = {
        id,
        accountId: accId,
        mode,
        sourceMessageId: source?.id ?? null,
        to,
        cc,
        bcc: [],
        subject,
        bodyHtml: body,
        origin: "user",
        attachments,
        updatedAt: now,
        sendAt: null,
        sendError: null,
      };
      s.messages.set(id, {
        id,
        threadId,
        accountId: accId,
        folderId: folderOf(accId, "drafts").id,
        from: self,
        to,
        cc,
        bcc: [],
        replyTo: null,
        subject,
        date: now,
        seen: true,
        starred: false,
        answered: false,
        draft: true,
        summary: null,
        senderVerified: true,
        html: body,
        htmlLoaded: null,
        text: null,
        snippet: "",
        remoteImagesAllowed: true,
        privacy: { trackersBlocked: 0, imagesBlocked: 0, linksCleaned: 0 },
        attachments: attachments.map((a) => ({ ...a, inline: false })),
        unsubscribe: null,
      });
      s.drafts.set(id, draft);
      mailChanged(accId);
      return draft;
    },

    async draftGet(id) {
      const d = s.drafts.get(id);
      if (!d) throw new ApiError("Entwurf nicht gefunden.");
      return d;
    },

    async draftSave(input) {
      const d = s.drafts.get(input.id);
      if (!d) throw new ApiError("Entwurf nicht gefunden.");
      ensureEditable(d);
      account(input.accountId);
      const next: Draft = { ...d, ...input, updatedAt: Date.now() };
      next.sendError = null;
      writeDraft(next);
      mailChanged(next.accountId, d.accountId);
      return next;
    },

    async draftDelete(id) {
      const d = s.drafts.get(id);
      if (!d) return;
      ensureEditable(d);
      const m = s.messages.get(id);
      s.drafts.delete(id);
      s.messages.delete(id);
      if (m && threadMessages(m.threadId).length === 0) s.threads.delete(m.threadId);
      mailChanged(d.accountId);
    },

    async draftAttach(id) {
      const d = s.drafts.get(id);
      if (!d) throw new ApiError("Entwurf nicht gefunden.");
      ensureEditable(d);
      const [filename, mime, size] = attachPool[attachCounter++ % attachPool.length];
      const next = { ...d, attachments: [...d.attachments, { id: s.nextId++, filename, mime, size }], updatedAt: Date.now() };
      writeDraft(next);
      return next;
    },

    async draftDetach(id, attachmentId) {
      const d = s.drafts.get(id);
      if (!d) throw new ApiError("Entwurf nicht gefunden.");
      ensureEditable(d);
      const next = { ...d, attachments: d.attachments.filter((a) => a.id !== attachmentId), updatedAt: Date.now() };
      writeDraft(next);
      return next;
    },

    async draftSend(id, sendAt) {
      const d = s.drafts.get(id);
      const m = s.messages.get(id);
      if (!d || !m) throw new ApiError("Entwurf nicht gefunden.");
      ensureEditable(d);
      if (d.to.length + d.cc.length + d.bcc.length === 0) throw new ApiError("Füge mindestens einen Empfänger hinzu.");
      const bad = [...d.to, ...d.cc, ...d.bcc].find((a) => !/^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(a.email));
      if (bad) throw new ApiError(`«${bad.email}» ist keine gültige Adresse.`);
      const leavesAt = sendAt ?? Date.now() + s.settings.general.undoSendSeconds * 1000;
      writeDraft({ ...d, sendAt: leavesAt, sendError: null });
      if (leavesAt <= Date.now()) {
        sendDraft(id);
      } else {
        pendingSends.set(id, setTimeout(() => {
          pendingSends.delete(id);
          sendDraft(id);
        }, Math.max(0, Math.min(leavesAt - Date.now(), 2 ** 31 - 1))));
      }
      mailChanged(d.accountId);
      return leavesAt;
    },

    async draftCancelSend(id) {
      const d = s.drafts.get(id);
      if (!d) throw new ApiError("Entwurf nicht gefunden.");
      if (d.sendAt === null) throw new ApiError("Dieser Entwurf wird nicht gesendet.");
      if (d.sendAt <= Date.now()) throw new ApiError("Dieser Entwurf wird bereits gesendet.");
      const timer = pendingSends.get(id);
      if (timer) clearTimeout(timer);
      pendingSends.delete(id);
      const restored = { ...d, sendAt: null, sendError: null, updatedAt: Date.now() };
      writeDraft(restored);
      mailChanged(d.accountId);
      return restored;
    },

    async aiModels() {
      // Outside the EU region no model counts as EU-hosted, whatever the provider offers.
      const eu = s.settings.ai.euOnly && s.settings.ai.euAvailable !== false;
      return AI_MODELS.map((m) => ({ ...m, euHosted: m.euHosted && eu }));
    },

    async aiRewrite(request: RewriteRequest) {
      const ai = s.settings.ai;
      if (!ai.writingHelp) throw new ApiError("Die Schreibhilfe ist ausgeschaltet.");
      const issue = aiAccessIssue(ai);
      if (issue) throw new ApiError(issue);
      if (latency > 0) await new Promise((r) => setTimeout(r, 700));
      return rewrite(request);
    },

    async aiWriteDraft(draftId, brief) {
      const draft = s.drafts.get(draftId);
      if (!draft) throw new ApiError("Entwurf nicht gefunden.");
      if (!s.settings.ai.writingHelp) throw new ApiError("Die Schreibhilfe ist ausgeschaltet.");
      const issue = aiAccessIssue(s.settings.ai);
      if (issue) throw new ApiError(issue);
      return brief.trim() ? `Guten Tag\n\n${brief.trim()}\n\nFreundliche Grüsse` : "Vielen Dank für deine Nachricht.";
    },

    async aiReviewInbox(accountId, cursor, limit) {
      const issue = aiAccessIssue(s.settings.ai);
      if (issue) throw new ApiError(issue);
      const all = threadsInView({ kind: "unified", role: "inbox" })
        .filter((thread) => accountId === null || thread.accountId === accountId)
        .sort((a, b) => b.date - a.date || b.id - a.id);
      const [date, id] = cursor?.split(":").map(Number) ?? [Infinity, Infinity];
      const remaining = all.filter((thread) => thread.date < date || thread.date === date && thread.id < id);
      const page = remaining.slice(0, Math.min(24, Math.max(1, limit)));
      const last = page.at(-1);
      return {
        rows: page.map((thread) => {
          const candidate = thread.category === "newsletter" && !thread.important && !thread.starred && !thread.hasAttachments && thread.messageCount === 1;
          return {
            thread,
            snapshot: [...s.messages.values()].filter((m) => m.threadId === thread.id).map((m) => [m.id, m.folderId, m.starred, thread.important]),
            review: { disposition: candidate ? "trashCandidate" : "keep", important: thread.important, category: thread.category, reason: candidate ? "Rundmail ohne offene Aufgabe." : "Für die Ablage aufbewahren." },
          };
        }),
        nextCursor: last && page.length < remaining.length ? `${last.date}:${last.id}` : null,
        total: all.length,
      };
    },

    async aiApplyInboxAction(threadId, snapshot, action) {
      const important = s.threads.get(threadId)?.important ?? false;
      const current = [...s.messages.values()].filter((m) => m.threadId === threadId).map((m) => [m.id, m.folderId, m.starred, important]);
      if (JSON.stringify(snapshot) !== JSON.stringify(current)) throw new ApiError("Diese Unterhaltung hat sich geändert.");
      return impl.threadsAction([threadId], action);
    },

    async rulesList() {
      return s.rules;
    },
    async ruleSave(input) {
      if (!input.name.trim()) throw new ApiError("Gib der Regel einen Namen.");
      if (input.conditions.length === 0) throw new ApiError("Eine Regel braucht mindestens eine Bedingung.");
      if (input.actions.length === 0) throw new ApiError("Eine Regel braucht mindestens eine Aktion.");
      const rule: Rule = { ...input, id: input.id ?? Math.max(0, ...s.rules.map((r) => r.id)) + 1 };
      s.rules = input.id === null ? [...s.rules, rule] : s.rules.map((r) => (r.id === rule.id ? rule : r));
      return rule;
    },
    async ruleDelete(id) {
      s.rules = s.rules.filter((r) => r.id !== id);
    },

    async settingsGet() {
      return s.settings;
    },
    async settingsUpdate(patch) {
      const cur = s.settings;
      s.settings = derive({
        ai: { ...cur.ai, ...patch.ai },
        mcp: { ...cur.mcp, ...patch.mcp },
        privacy: { ...cur.privacy, ...patch.privacy },
        general: { ...cur.general, ...patch.general },
      });
      emit({ type: "settingsChanged" });
      return s.settings;
    },
    async settingsSetOpenRouterKey(key) {
      const k = key?.trim() ?? null;
      if (k !== null && !/^sk-or-/.test(k)) throw new ApiError("Das sieht nicht nach einem OpenRouter-Schlüssel aus.");
      s.settings = derive({
        ...s.settings,
        ai: { ...s.settings.ai, hasApiKey: k !== null, apiKeyHint: k ? k.slice(-4) : null, apiKeyValid: null, euAvailable: null },
      });
      emit({ type: "settingsChanged" });
      if (k) {
        // The check against OpenRouter runs after the key is stored.
        setTimeout(
          () => {
            s.settings = derive({
              ...s.settings,
              ai: {
                ...s.settings.ai,
                apiKeyValid: /^sk-or-v1-[A-Za-z0-9]{16,}$/.test(k),
                // A key ending in "nonEU" stands for an account without the EU region.
                euAvailable: !k.endsWith("nonEU"),
              },
            });
            emit({ type: "settingsChanged" });
          },
          latency > 0 ? 1200 : 0,
        );
      }
      return s.settings;
    },

    async settingsCheckOpenRouterKey() {
      s.settings = derive(s.settings);
      emit({ type: "settingsChanged" });
      return s.settings;
    },

    async activityList(limit) {
      return [...s.activity]
        .sort((a, b) => b.at - a.at)
        .slice(0, limit)
        .map(({ undo: _ignored, ...e }) => e);
    },
    async activityUndo(id) {
      const own = undoStack.get(id);
      if (own) {
        undoStack.delete(id);
        own();
        return;
      }
      const entry = s.activity.find((e) => e.id === id);
      if (!entry || !entry.undoable || entry.undone || !entry.undo) throw new ApiError("Das lässt sich nicht mehr rückgängig machen.");
      entry.undo();
      entry.undone = true;
      const { undo: _ignored, ...plain } = entry;
      emit({ type: "activity", entry: plain });
      mailChanged(...(entry.accountId ? [entry.accountId] : visibleAccounts().map((a) => a.id)));
    },

    async sparkImportPreview() {
      return {
        ...s.spark,
        accounts: s.spark.accounts.map((a) => ({
          ...a,
          alreadyAdded: s.accounts.some((x) => x.email === a.email && !hidden.has(x.id)),
        })),
      };
    },
    async sparkImportRun(selections) {
      const results = selections.map((sel) => {
        const sa = s.spark.accounts.find((a) => a.index === sel.index);
        if (!sa) return { index: sel.index, ok: false, accountId: null, error: "Konto nicht gefunden." };
        if (!sel.password.trim()) return { index: sel.index, ok: false, accountId: null, error: "Es fehlt das Passwort." };
        if (sel.password === "falsch")
          return { index: sel.index, ok: false, accountId: null, error: "Anmeldung fehlgeschlagen. Prüfe das Passwort." };
        const known = s.accounts.find((a) => a.email === sa.email);
        if (known) {
          hidden.delete(known.id);
          return { index: sel.index, ok: true, accountId: known.id, error: null };
        }
        const acc = addAccount({ name: sa.name, email: sa.email, displayName: sa.displayName, imap: sa.imap, smtp: sa.smtp });
        return { index: sel.index, ok: true, accountId: acc.id, error: null };
      });
      emit({ type: "accountsChanged" });
      mailChanged(...results.flatMap((r) => (r.accountId ? [r.accountId] : [])));
      return results;
    },

    async onEvent(handler) {
      const entry = (event: StokeEvent) => handler(event);
      listeners.add(entry);
      return () => listeners.delete(entry);
    },
  };

  // Every call goes through a simulated round trip and returns a copy, so
  // cached UI state never aliases the mock's internals.
  const wrapped = {} as StokeApi;
  for (const key of Object.keys(impl) as (keyof StokeApi)[]) {
    const fn = impl[key] as (...args: unknown[]) => Promise<unknown>;
    (wrapped as unknown as Record<string, unknown>)[key] =
      key === "onEvent"
        ? fn
        : async (...args: unknown[]) => {
            if (latency > 0) await new Promise((r) => setTimeout(r, latency * (0.6 + Math.random() * 0.8)));
            const result = await fn(...args);
            return result === undefined ? undefined : structuredClone(result);
          };
  }

  return {
    ...wrapped,
    state: s,
    simulateIncoming() {
      const acc = visibleAccounts()[0];
      if (!acc) return;
      const threadId = s.nextId++;
      const id = s.nextId++;
      const from: Address = { name: "Lea Zbinden", email: "lea.zbinden@tramhaus.example" };
      s.threads.set(threadId, {
        id: threadId,
        accountId: acc.id,
        category: "person",
        important: false,
        logoDomain: null,
        snoozedUntil: null,
      });
      const text = "Hoi Mara\n\nHast du kurz Zeit für einen Anruf? Es geht um den Flyer für Januar.\n\nLea";
      s.messages.set(id, {
        id,
        threadId,
        accountId: acc.id,
        folderId: folderOf(acc.id, "inbox").id,
        from,
        to: [selfAddress(acc.id)],
        cc: [],
        bcc: [],
        replyTo: null,
        subject: "Kurze Frage zum Flyer",
        date: Date.now(),
        seen: false,
        starred: false,
        answered: false,
        draft: false,
        summary: null,
        senderVerified: true,
        html: null,
        htmlLoaded: null,
        text,
        snippet: makeSnippet(text, null),
        remoteImagesAllowed: false,
        privacy: { trackersBlocked: 0, imagesBlocked: 0, linksCleaned: 0 },
        attachments: [],
        unsubscribe: null,
      });
      upsertContact(from, acc.id);
      mailChanged(acc.id);
    },

    setAccountState(accountId, state) {
      const a = s.accounts.find((x) => x.id === accountId);
      if (!a) return;
      a.state = state;
      emit({ type: "syncState", accountId, state });
    },

    failNextAction(message) {
      nextFailure = message;
    },

    failNextSend(message) {
      nextSendFailure = message;
    },

    startFirstSync() {
      const tick = options.syncTick ?? (latency > 0 ? 1000 : 0);
      const perAccount = new Map<Id, MsgRec[]>();
      for (const m of backlog) perAccount.set(m.accountId, [...(perAccount.get(m.accountId) ?? []), m]);
      const total = new Map([...perAccount].map(([id, list]) => [id, list.length]));
      const step = () => {
        const touched: Id[] = [];
        for (const [id, list] of perAccount) {
          const batch = list.splice(0, 60);
          if (batch.length === 0) continue;
          for (const m of batch) s.messages.set(m.id, m);
          touched.push(id);
          const a = s.accounts.find((x) => x.id === id)!;
          const done = total.get(id)! - list.length;
          a.state = list.length ? { kind: "syncing", done, total: total.get(id)! } : { kind: "ok" };
          if (!list.length) a.lastSyncAt = Date.now();
          emit({ type: "syncState", accountId: id, state: a.state });
        }
        backlog = [...perAccount.values()].flat();
        // The backend coalesces engine events into at most one mailChanged per second.
        if (touched.length) mailChanged(...touched);
        if (backlog.length) setTimeout(step, tick);
        else emit({ type: "accountsChanged" });
      };
      setTimeout(step, tick);
    },
  };
}

export type { ActivityRec };
