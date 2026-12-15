// Sichten for the mock adapter: the queue, a stand-in for the AI, and siftApply with one undo.
// The suggestion table mirrors stoke_ai::sift::suggest (docs/sichten.md); keep them in step.

import { ApiError } from "../errors";
import type {
  ActionResult,
  Address,
  Category,
  ContactPatch,
  Folder,
  FolderRole,
  Id,
  ReviewSnapshot,
  Rule,
  RuleInput,
  SenderHistory,
  SiftApplyInput,
  SiftApplyResult,
  SiftAssessment,
  SiftCard,
  SiftDecision,
  SiftQueue,
  SiftSection,
  SiftSuggestion,
  SiftThread,
  ThreadAction,
  ThreadSummary,
  UnsubscribeInfo,
  UnsubscribeResult,
  UnixMs,
} from "../types";
import type { ContactRec, MockState, MsgRec } from "./fixtures";
import { at, DAY } from "./time";

export const SIFT_SECTIONS: SiftSection[] = ["newsletter", "notification", "receipt", "other", "newSender", "person"];
export const SIFT_ASSESS_MAX = 12;

// ---------- Suggestions ----------

export interface SiftFacts {
  section: SiftSection;
  threads: SiftThread[];
  history: SenderHistory;
  senderImportant: boolean;
  senderBlocked: boolean;
  senderSpam: boolean;
  unsubscribe: UnsubscribeInfo | null;
  /** Name of history.filed's folder, when every thread of the card is in that folder's account. */
  filedFolderName: string | null;
  now: UnixMs;
}

const suggestion = (decision: SiftDecision, reason: string, source: SiftSuggestion["source"], sure: boolean): SiftSuggestion => ({
  decision,
  reason,
  source,
  sure,
});

export function suggestSift(f: SiftFacts): SiftSuggestion {
  const h = f.history;
  const threads = f.threads.map((t) => t.thread);
  const isProtected = f.senderImportant || threads.some((t) => t.starred || t.important);
  const newest = Math.max(...threads.map((t) => t.date));
  const nothingUnread = threads.every((t) => !t.unread);
  const olderThan = (days: number) => f.now - newest > days * DAY;

  if (f.senderSpam) return suggestion({ kind: "spam" }, "Als Spam-Absender markiert", "history", true);
  if (f.senderBlocked) return suggestion({ kind: "block" }, "Absender ist blockiert", "history", true);

  const filed = h.filed?.count ?? 0;
  const decided = h.trashed + h.archived + h.spammed + filed;
  if (decided >= 3) {
    const share = (n: number) => n / decided >= 0.6;
    if (h.filed && f.filedFolderName && share(filed))
      return suggestion({ kind: "move", folderId: h.filed.folderId }, `Du legst sie in «${f.filedFolderName}» ab`, "history", true);
    if (share(h.trashed) && !isProtected && h.sent === 0 && f.section !== "receipt" && f.section !== "person")
      return suggestion({ kind: "trash" }, `Du hast ${h.trashed} von ${decided} gelöscht`, "history", true);
    if (share(h.spammed) && !isProtected && h.sent === 0) return suggestion({ kind: "spam" }, "Früher als Spam aussortiert", "history", true);
    if (share(h.archived)) return suggestion({ kind: "archive" }, "Du archivierst sie meistens", "history", true);
  }

  switch (f.section) {
    case "newsletter":
      if (!isProtected && h.sent === 0 && h.received >= 5 && h.opened / h.received < 0.2) {
        const reason = `${h.opened} von ${h.received} geöffnet`;
        return suggestion(f.unsubscribe ? { kind: "unsubscribe" } : { kind: "trash" }, reason, "history", h.received >= 10);
      }
      if (nothingUnread) return suggestion({ kind: "archive" }, "Schon gelesen", "heuristic", true);
      return suggestion({ kind: "archive" }, "Newsletter ohne Aufgabe", "heuristic", false);
    case "notification":
      if (nothingUnread) return suggestion({ kind: "archive" }, "Schon gelesen", "heuristic", true);
      if (olderThan(14)) return suggestion({ kind: "archive" }, "Älter als zwei Wochen", "heuristic", true);
      return suggestion({ kind: "keep" }, "Neue Mitteilung", "heuristic", false);
    case "receipt":
      return suggestion({ kind: "archive" }, "Belege bleiben im Archiv", "heuristic", true);
    case "person": {
      const t = f.threads[0];
      if (t.thread.important) return suggestion({ kind: "keep" }, "Als wichtig markiert", "heuristic", true);
      if (t.awaitingReply && h.sent > 0 && !olderThan(14)) return suggestion({ kind: "important" }, "Wartet auf deine Antwort", "heuristic", true);
      if (nothingUnread && olderThan(30)) return suggestion({ kind: "archive" }, "Gelesen, älter als ein Monat", "heuristic", false);
      return suggestion({ kind: "keep" }, "Persönliche Mail", "heuristic", false);
    }
    case "newSender":
      return suggestion({ kind: "keep" }, "Neuer Absender", "heuristic", false);
    case "other":
      if (nothingUnread && olderThan(14)) return suggestion({ kind: "archive" }, "Gelesen, älter als zwei Wochen", "heuristic", false);
      return suggestion({ kind: "keep" }, "Unklar", "heuristic", false);
  }
}

// ---------- The mock backend ----------

export interface SiftContext {
  state: MockState;
  threadsInInbox(): ThreadSummary[];
  threadMessages(threadId: Id): MsgRec[];
  folder(id: Id): Folder | undefined;
  contactByEmail(email: string): ContactRec | undefined;
  aiIssue(): string | null;
  threadsAction(threadIds: Id[], action: ThreadAction): Promise<ActionResult>;
  contactUpdate(id: Id, patch: ContactPatch): Promise<unknown>;
  ruleSave(input: RuleInput): Promise<Rule>;
  ruleDelete(id: Id): Promise<void>;
  messageUnsubscribe(messageId: Id): Promise<UnsubscribeResult>;
  undoStack: Map<Id, () => void>;
  mailChanged(...accountIds: Id[]): void;
  /** Simulated model latency in ms. */
  aiDelay: number;
}

const SECTION_OF: Record<Category, SiftSection> = {
  newsletter: "newsletter",
  notification: "notification",
  receipt: "receipt",
  person: "person",
  other: "other",
};

export function createSift(ctx: SiftContext) {
  const s = ctx.state;
  const kept = new Map<Id, UnixMs>();
  const role = (m: MsgRec): FolderRole | undefined => ctx.folder(m.folderId)?.role;
  const ownEmails = () => new Set(s.accounts.map((a) => a.email.toLowerCase()));
  const lower = (email: string) => email.trim().toLowerCase();

  function snapshotOf(threadId: Id): ReviewSnapshot {
    const important = s.threads.get(threadId)?.important ?? false;
    return ctx.threadMessages(threadId).map((m) => [m.id, m.folderId, m.starred, important]);
  }

  function historyIndex() {
    const own = ownEmails();
    const bySender = new Map<string, MsgRec[]>();
    const sentTo = new Map<string, MsgRec[]>();
    for (const m of s.messages.values()) {
      if (m.draft) continue;
      if (own.has(lower(m.from.email)) || role(m) === "sent") {
        for (const a of [...m.to, ...m.cc]) {
          const list = sentTo.get(lower(a.email)) ?? [];
          list.push(m);
          sentTo.set(lower(a.email), list);
        }
        continue;
      }
      const list = bySender.get(lower(m.from.email)) ?? [];
      list.push(m);
      bySender.set(lower(m.from.email), list);
    }
    return { bySender, sentTo };
  }

  function senderHistory(email: string, index: ReturnType<typeof historyIndex>): SenderHistory {
    const received = index.bySender.get(email) ?? [];
    const sent = index.sentTo.get(email) ?? [];
    const filedCounts = new Map<Id, { count: number; newest: number }>();
    for (const m of received) {
      if (role(m) !== "custom") continue;
      const entry = filedCounts.get(m.folderId) ?? { count: 0, newest: 0 };
      entry.count++;
      entry.newest = Math.max(entry.newest, m.date);
      filedCounts.set(m.folderId, entry);
    }
    const filed = [...filedCounts.entries()].sort((a, b) => b[1].count - a[1].count || b[1].newest - a[1].newest)[0];
    return {
      received: received.length,
      opened: received.filter((m) => m.seen).length,
      sent: sent.length,
      lastSentAt: sent.length ? Math.max(...sent.map((m) => m.date)) : null,
      firstSeen: received.length ? Math.min(...received.map((m) => m.date)) : null,
      trashed: received.filter((m) => role(m) === "trash").length,
      archived: received.filter((m) => role(m) === "archive").length,
      spammed: received.filter((m) => role(m) === "spam").length,
      filed: filed ? { folderId: filed[0], count: filed[1].count } : null,
    };
  }

  function inboundInbox(threadId: Id) {
    const own = ownEmails();
    return ctx.threadMessages(threadId).filter((m) => !m.draft && role(m) === "inbox" && !own.has(lower(m.from.email)));
  }

  async function siftQueue(accountId: Id | null): Promise<SiftQueue> {
    const now = Date.now();
    const index = historyIndex();
    const own = ownEmails();
    const groups = new Map<string, { section: SiftSection; sender: Address; threads: SiftThread[]; messages: MsgRec[] }>();
    const histories = new Map<string, SenderHistory>();
    for (const summary of ctx.threadsInInbox()) {
      if (accountId !== null && summary.accountId !== accountId) continue;
      const inbound = inboundInbox(summary.id);
      const newest = inbound.at(-1);
      if (!newest) continue;
      if ((kept.get(summary.id) ?? -Infinity) >= newest.date) continue;
      const email = lower(newest.from.email);
      const history = histories.get(email) ?? senderHistory(email, index);
      histories.set(email, history);
      const contact = ctx.contactByEmail(email);
      const all = ctx.threadMessages(summary.id).filter((m) => !m.draft);
      const last = all.at(-1);
      const awaitingReply = !!last && !own.has(lower(last.from.email)) && !last.answered;
      let section = SECTION_OF[summary.category];
      const inInbox = (index.bySender.get(email) ?? []).filter((m) => role(m) === "inbox").length;
      if (
        (section === "person" || section === "other") &&
        history.sent === 0 &&
        !contact?.important &&
        history.received === inInbox &&
        history.firstSeen !== null &&
        now - history.firstSeen <= 90 * DAY
      )
        section = "newSender";
      const key = section === "person" ? `thread:${summary.id}` : `sender:${section}:${email}`;
      const group = groups.get(key) ?? { section, sender: newest.from, threads: [], messages: [] };
      group.threads.push({ thread: summary, snapshot: snapshotOf(summary.id), awaitingReply });
      group.messages.push(...inbound);
      groups.set(key, group);
    }

    const cards: SiftCard[] = [];
    for (const [key, g] of groups) {
      g.threads.sort((a, b) => b.thread.date - a.thread.date);
      const email = lower(g.sender.email);
      const history = histories.get(email)!;
      const contact = ctx.contactByEmail(email);
      const withUnsubscribe = g.messages.filter((m) => m.unsubscribe).sort((a, b) => b.date - a.date)[0];
      const filedFolder = history.filed ? ctx.folder(history.filed.folderId) : undefined;
      const sameAccount = !!filedFolder && g.threads.every((t) => t.thread.accountId === filedFolder.accountId);
      const unsubscribe = withUnsubscribe?.unsubscribe ?? null;
      cards.push({
        key,
        section: g.section,
        sender: g.sender,
        contactId: contact?.id ?? null,
        logoDomain: g.threads[0].thread.logoDomain,
        senderImportant: !!contact?.important,
        threads: g.threads,
        history,
        unsubscribe,
        suggestion: suggestSift({
          section: g.section,
          threads: g.threads,
          history,
          senderImportant: !!contact?.important,
          senderBlocked: !!contact?.blocked,
          senderSpam: !!contact?.spam,
          unsubscribe,
          filedFolderName: sameAccount ? filedFolder!.name : null,
          now,
        }),
      });
    }
    const rank = (c: SiftCard) => SIFT_SECTIONS.indexOf(c.section);
    const bulk = (c: SiftCard) => c.section !== "person" && c.section !== "newSender";
    cards.sort(
      (a, b) =>
        rank(a) - rank(b) ||
        (bulk(a) ? b.threads.length - a.threads.length : 0) ||
        b.threads[0].thread.date - a.threads[0].thread.date,
    );
    return { cards, threadCount: cards.reduce((n, c) => n + c.threads.length, 0) };
  }

  // A deterministic stand-in for the model: keywords decide, then the app's safety rules apply.
  async function siftAssess(threadIds: Id[]): Promise<SiftAssessment[]> {
    const issue = ctx.aiIssue();
    if (issue) throw new ApiError(issue);
    if (threadIds.length > SIFT_ASSESS_MAX) throw new ApiError("Höchstens 12 Unterhaltungen auf einmal.");
    if (ctx.aiDelay > 0) await new Promise((resolve) => setTimeout(resolve, ctx.aiDelay));
    const index = historyIndex();
    const out: SiftAssessment[] = [];
    for (const threadId of threadIds) {
      const thread = s.threads.get(threadId);
      const newest = inboundInbox(threadId).at(-1);
      if (!thread || !newest) continue;
      const contact = ctx.contactByEmail(newest.from.email);
      const history = senderHistory(lower(newest.from.email), index);
      const text = `${newest.subject} ${newest.snippet}`.toLowerCase();
      let picked: { decision: SiftDecision; reason: string };
      if (/zollgebühr|gewonnen|gesperrt|verifizieren|gutschein im wert/.test(text)) picked = { decision: { kind: "spam" }, reason: "Typische Betrugsmasche" };
      else if (/\?|bitte|bis (montag|dienstag|mittwoch|donnerstag|freitag)|frist|offerte|anfrage|rückmeldung/.test(text))
        picked = { decision: { kind: "important" }, reason: "Bittet um eine Antwort" };
      else if (/rabatt|angebot|% |deal|rankt|sale/.test(text)) picked = { decision: { kind: "trash" }, reason: "Werbung ohne Bezug zu dir" };
      else if (newest.seen) picked = { decision: { kind: "archive" }, reason: "Gelesen, nichts mehr zu tun" };
      else picked = { decision: { kind: "keep" }, reason: "Kann im Posteingang warten" };

      const isProtected = !!contact?.important || thread.important || ctx.threadMessages(threadId).some((m) => m.starred);
      const hasAttachments = ctx.threadMessages(threadId).some((m) => m.attachments.length > 0);
      const trashOk = ["newsletter", "notification", "other"].includes(thread.category) && history.sent === 0 && !isProtected && !hasAttachments;
      const spamOk = history.sent === 0 && !isProtected;
      if ((picked.decision.kind === "trash" && !trashOk) || (picked.decision.kind === "spam" && !spamOk))
        picked = { decision: { kind: "keep" }, reason: "Lieber selbst prüfen" };
      const sure = picked.decision.kind !== "trash" && picked.decision.kind !== "spam" && picked.reason !== "Lieber selbst prüfen";
      out.push({ threadId, suggestion: { ...picked, source: "ai", sure } });
    }
    return out;
  }

  async function siftApply(input: SiftApplyInput): Promise<SiftApplyResult> {
    const { decision, future } = input;
    if (input.targets.length === 0 || input.targets.length > 2000) throw new ApiError("Keine Unterhaltungen ausgewählt.");
    const needsSender = ["block", "spam", "unsubscribe"].includes(decision.kind) || future;
    if (needsSender && !input.senderEmail) throw new ApiError("Der Absender fehlt.");
    const contact = input.senderEmail ? ctx.contactByEmail(input.senderEmail) : undefined;
    if ((decision.kind === "block" || decision.kind === "spam" || (decision.kind === "important" && future)) && !contact)
      throw new ApiError("Absender unbekannt.");
    let target: Folder | undefined;
    if (decision.kind === "move") {
      target = ctx.folder(decision.folderId);
      if (!target || (target.role !== "custom" && target.role !== "archive")) throw new ApiError("Ordner nicht gefunden.");
      for (const t of input.targets)
        if (s.threads.get(t.threadId)?.accountId !== target.accountId) throw new ApiError("Der Ordner gehört zu einem anderen Konto.");
    }
    if (decision.kind === "snooze" && decision.until <= Date.now()) throw new ApiError("Der Zeitpunkt liegt in der Vergangenheit.");

    const ready: Id[] = [];
    const skipped: Id[] = [];
    for (const t of input.targets) {
      const unchanged = JSON.stringify(snapshotOf(t.threadId)) === JSON.stringify(t.snapshot);
      (unchanged && inboundInbox(t.threadId).length > 0 ? ready : skipped).push(t.threadId);
    }
    if (ready.length === 0) return { undoId: null, skipped, unsubscribe: null, ruleId: null };

    let unsubscribe: UnsubscribeResult | null = null;
    if (decision.kind === "unsubscribe") {
      const offer = ready
        .flatMap((id) => inboundInbox(id))
        .filter((m) => m.unsubscribe)
        .sort((a, b) => b.date - a.date)[0];
      if (!offer) throw new ApiError("Dieser Absender bietet keine Abmeldung an.");
      unsubscribe = await ctx.messageUnsubscribe(offer.id);
    }

    const undos: (() => void | Promise<void>)[] = [];
    const act = async (action: ThreadAction) => {
      const { undoId } = await ctx.threadsAction(ready, action);
      const restore = undoId !== null ? ctx.undoStack.get(undoId) : undefined;
      if (undoId !== null) ctx.undoStack.delete(undoId);
      if (restore) undos.push(restore);
    };
    const flag = async (patch: ContactPatch) => {
      if (!contact) return;
      const before: ContactPatch = { important: contact.important, blocked: contact.blocked, spam: contact.spam };
      await ctx.contactUpdate(contact.id, patch);
      undos.push(() => {
        Object.assign(contact, before);
      });
    };
    const keep = () => {
      const before = ready.map((id) => [id, kept.get(id)] as const);
      for (const id of ready) kept.set(id, Math.max(...inboundInbox(id).map((m) => m.date)));
      undos.push(() => {
        for (const [id, through] of before) {
          if (through === undefined) kept.delete(id);
          else kept.set(id, through);
        }
      });
    };
    let ruleId: Id | null = null;
    const rule = async (action: RuleInput["actions"][number], accountId: Id | null) => {
      const name = contact?.name || input.senderEmail!;
      const saved = await ctx.ruleSave({
        id: null,
        name: `Sichten: ${name}`,
        enabled: true,
        accountId,
        match: "all",
        conditions: [{ field: "from", op: "equals", value: input.senderEmail! }],
        actions: [action],
      });
      ruleId = saved.id;
      undos.push(() => void ctx.ruleDelete(saved.id));
    };

    switch (decision.kind) {
      case "keep":
        keep();
        break;
      case "important":
        await act({ kind: "setImportant", value: true });
        keep();
        if (future) await flag({ important: true });
        break;
      case "archive":
        await act({ kind: "archive" });
        if (future) await rule({ kind: "archive" }, null);
        break;
      case "trash":
      case "unsubscribe":
        await act({ kind: "trash" });
        break;
      case "spam":
        await act({ kind: "spam" });
        await flag({ spam: true });
        break;
      case "block":
        await act({ kind: "markRead" });
        await act({ kind: "trash" });
        await flag({ blocked: true });
        break;
      case "move":
        await act({ kind: "move", folderId: decision.folderId });
        if (future) await rule({ kind: "move", folderId: decision.folderId }, target!.accountId);
        break;
      case "snooze":
        await act({ kind: "snooze", until: decision.until });
        break;
    }

    const accounts = [...new Set(ready.map((id) => s.threads.get(id)!.accountId))];
    const undoId = s.nextId++;
    ctx.undoStack.set(undoId, () => {
      for (const undo of undos.toReversed()) void undo();
      ctx.mailChanged(...accounts);
    });
    ctx.mailChanged(...accounts);
    return { undoId, skipped, unsubscribe, ruleId };
  }

  return { siftQueue, siftAssess, siftApply };
}

// ---------- The "backlog" scenario: an inbox of several hundred mails ----------

interface BulkSpec {
  name: string;
  email: string;
  logo?: string;
  category: Category;
  account: Id;
  inbox: number;
  /** Share of the inbox mails that are unread, newest first. */
  unread: number;
  /** Days the inbox mails spread over, back from yesterday. */
  spread: number;
  subjects: string[];
  text: string;
  unsubscribe?: UnsubscribeInfo;
  /** Earlier mail from the sender outside the inbox. */
  earlier?: { trash?: number; archive?: number; spam?: number; folder?: [string, number]; opened?: number };
  sentToThem?: number;
  contact?: Partial<ContactRec>;
}

const oneClick = (host: string): UnsubscribeInfo => ({ method: "oneClick", target: `https://${host}/abmelden` });

const BULK: BulkSpec[] = [
  {
    name: "Galaxus",
    email: "newsletter@galaxus.example",
    logo: "galaxus.example",
    category: "newsletter",
    account: 3,
    inbox: 64,
    unread: 0.95,
    spread: 120,
    subjects: [
      "Nur heute: Kopfhörer bis 40 % günstiger",
      "Deine Wunschliste ist im Angebot",
      "Neu eingetroffen: Herbstkollektion",
      "Tagesdeal: Kaffeemaschine zum Bestpreis",
      "Das könnte dir auch gefallen",
      "Black Week startet jetzt",
    ],
    text: "Die besten Angebote der Woche, ausgewählt für dich. Jetzt entdecken und sparen.",
    unsubscribe: oneClick("galaxus.example"),
  },
  {
    name: "Velohaus Deals",
    email: "deals@velohaus.example",
    category: "newsletter",
    account: 3,
    inbox: 44,
    unread: 1,
    spread: 150,
    subjects: ["Saisonende: Bikes bis 30 % reduziert", "Dein Velo-Check zum halben Preis", "Neue E-Bikes eingetroffen", "Nur dieses Wochenende: Zubehör-Sale"],
    text: "Nur für kurze Zeit: unsere besten Deals für deine nächste Tour.",
    unsubscribe: oneClick("velohaus.example"),
  },
  {
    name: "Morgenpost Briefing",
    email: "briefing@morgenpost.example",
    category: "newsletter",
    account: 3,
    inbox: 52,
    unread: 0,
    spread: 60,
    subjects: ["Das Briefing am Morgen", "Was heute wichtig ist", "Fünf Dinge, die du heute wissen musst"],
    text: "Guten Morgen. Hier ist, was du heute wissen musst, in fünf Minuten gelesen.",
    unsubscribe: oneClick("morgenpost.example"),
    earlier: { opened: 40 },
  },
  {
    name: "SBB",
    email: "newsletter@sbb.example",
    logo: "sbb.example",
    category: "newsletter",
    account: 3,
    inbox: 9,
    unread: 1,
    spread: 90,
    subjects: ["Mit dem Sparbillett ins Tessin", "Neue Verbindungen ab Dezember", "Ausflugstipps für den Herbst"],
    text: "Reisen Sie entspannt: unsere Tipps und Angebote für Ihre nächste Fahrt.",
    unsubscribe: oneClick("sbb.example"),
    earlier: { trash: 14 },
  },
  {
    name: "Notion",
    email: "team@notion.example",
    logo: "notion.example",
    category: "newsletter",
    account: 2,
    inbox: 12,
    unread: 0.5,
    spread: 100,
    subjects: ["What's new in Notion", "Neue Vorlagen für dein Team", "Notion Mail ist da"],
    text: "Die Neuerungen des Monats auf einen Blick.",
    unsubscribe: oneClick("notion.example"),
    earlier: { archive: 9, opened: 9 },
  },
  {
    name: "Bergsport Magazin",
    email: "info@bergsport.example",
    category: "newsletter",
    account: 3,
    inbox: 15,
    unread: 1,
    spread: 200,
    subjects: ["Die schönsten Hochtouren im Wallis", "Ausrüstung im Test: Steigeisen", "Lawinenkurs: jetzt anmelden"],
    text: "Die neue Ausgabe ist da. Touren, Tests und Tipps für die Saison.",
    unsubscribe: { method: "link", target: "https://bergsport.example/newsletter" },
    earlier: { opened: 1 },
  },
  {
    name: "Cloudflare",
    email: "blog@cloudflare.example",
    logo: "cloudflare.example",
    category: "newsletter",
    account: 2,
    inbox: 8,
    unread: 0.9,
    spread: 80,
    subjects: ["This week on the Cloudflare blog", "Developer Week recap", "New in Workers"],
    text: "The latest posts from the Cloudflare blog.",
    unsubscribe: { method: "mailto", target: "unsubscribe@cloudflare.example" },
  },
  {
    name: "Kulturhaus Programm",
    email: "programm@kulturhaus.example",
    category: "newsletter",
    account: 4,
    inbox: 6,
    unread: 0.5,
    spread: 40,
    subjects: ["Das Programm im Januar", "Letzte Tickets für Freitag", "Neu im Kulturhaus"],
    text: "Konzerte, Lesungen und Theater: das Programm der nächsten Wochen.",
    earlier: { opened: 10 },
  },
  ...[
    ["Yoga Studio Lindenhof", "hallo@yoga-lindenhof.example", 3],
    ["Buchhandlung am Platz", "post@buch-amplatz.example", 2],
    ["Weinkeller Süd", "news@weinkeller-sued.example", 2],
    ["Coworking Zentral", "community@cowork-zentral.example", 1],
  ].map(
    ([name, email, inbox]): BulkSpec => ({
      name: name as string,
      email: email as string,
      category: "newsletter",
      account: 3,
      inbox: inbox as number,
      unread: 0.5,
      spread: 30,
      subjects: ["Neuigkeiten aus dem Quartier", "Einladung zum Apéro"],
      text: "Was bei uns los ist, kurz zusammengefasst.",
    }),
  ),
  {
    name: "GitHub",
    email: "notifications@github.example",
    logo: "github.example",
    category: "notification",
    account: 2,
    inbox: 96,
    unread: 0.1,
    spread: 45,
    subjects: [
      "[wanderlog/app] Build failed on main",
      "[wanderlog/app] PR #412: Offline-Karten",
      "[wanderlog/api] Dependabot: Update serde",
      "[wanderlog/app] Issue #398 kommentiert",
    ],
    text: "Du erhältst diese Mail, weil du diesem Repository folgst.",
    earlier: { archive: 120, opened: 118 },
  },
  {
    name: "Linear",
    email: "notifications@linear.example",
    logo: "linear.example",
    category: "notification",
    account: 2,
    inbox: 40,
    unread: 0.3,
    spread: 50,
    subjects: ["WAN-212 wurde dir zugewiesen", "Wöchentliche Zusammenfassung", "WAN-198 auf erledigt gesetzt"],
    text: "Aktivität in deinem Workspace.",
    earlier: { trash: 30, opened: 20 },
  },
  {
    name: "TWINT",
    email: "noreply@twint.example",
    logo: "twint.example",
    category: "notification",
    account: 3,
    inbox: 35,
    unread: 0,
    spread: 70,
    subjects: ["Zahlung erhalten", "Du hast Geld gesendet", "Neue Zahlungsanforderung"],
    text: "Deine Zahlung wurde erfolgreich ausgeführt.",
  },
  {
    name: "Figma",
    email: "notifications@figma.example",
    logo: "figma.example",
    category: "notification",
    account: 1,
    inbox: 14,
    unread: 0,
    spread: 30,
    subjects: ["Neuer Kommentar in «Website Relaunch»", "Du wurdest erwähnt", "Datei mit dir geteilt"],
    text: "Jemand hat in einer deiner Dateien kommentiert.",
  },
  {
    name: "Terminplan",
    email: "noreply@terminplan.example",
    category: "notification",
    account: 5,
    inbox: 7,
    unread: 0.6,
    spread: 60,
    subjects: ["Neue Antwort auf deine Umfrage", "Erinnerung: Umfrage läuft ab"],
    text: "Es gibt neue Antworten auf deine Terminumfrage.",
    contact: {},
  },
  {
    name: "Konto-Sicherheit",
    email: "security@kontoportal.example",
    category: "notification",
    account: 3,
    inbox: 3,
    unread: 1,
    spread: 4,
    subjects: ["Neue Anmeldung auf einem Mac", "Passwort geändert"],
    text: "Wir haben eine neue Anmeldung bei deinem Konto festgestellt.",
  },
  {
    name: "Infomaniak",
    email: "billing@infomaniak.example",
    logo: "infomaniak.example",
    category: "receipt",
    account: 1,
    inbox: 9,
    unread: 0.3,
    spread: 260,
    subjects: ["Deine Rechnung ist verfügbar", "Zahlungsbestätigung", "Verlängerung deiner Domain"],
    text: "Deine Rechnung über CHF 14.90 ist im Kundenkonto verfügbar.",
    earlier: { folder: ["Rechnungen", 24], opened: 24 },
  },
  {
    name: "Stripe",
    email: "receipts@stripe.example",
    logo: "stripe.example",
    category: "receipt",
    account: 2,
    inbox: 30,
    unread: 0.2,
    spread: 200,
    subjects: ["Beleg für deine Zahlung", "Auszahlung veranlasst", "Monatliche Abrechnung"],
    text: "Hier ist der Beleg für deine Zahlung.",
  },
  {
    name: "SBB Billette",
    email: "tickets@sbb.example",
    logo: "sbb.example",
    category: "receipt",
    account: 3,
    inbox: 11,
    unread: 0,
    spread: 150,
    subjects: ["Dein Billett Zürich HB – Bern", "Dein Sparbillett", "Kaufbestätigung"],
    text: "Vielen Dank für deinen Einkauf. Dein Billett findest du im Anhang.",
  },
  {
    name: "Gemeinde Seefeld",
    email: "info@gemeinde-seefeld.example",
    category: "other",
    account: 3,
    inbox: 4,
    unread: 0,
    spread: 80,
    subjects: ["Abfallkalender 2027", "Strassensperrung Seestrasse", "Einladung Gemeindeversammlung"],
    text: "Informationen der Gemeindeverwaltung.",
    earlier: { opened: 6, archive: 1 },
  },
];

const NEW_SENDERS: [string, string, Category, Id, string, string][] = [
  ["Anna Meier", "anna.meier@mail.example", "person", 1, "Anfrage Logo für unser Café", "Guten Tag Frau Keller, wir eröffnen im Frühling ein Café in Luzern und suchen jemanden für Logo und Karte. Hätten Sie nächste Woche Zeit für ein kurzes Gespräch?"],
  ["Paketdienst Nord", "info@pkt-nord-zustellung.example", "other", 3, "Ihre Sendung wartet: Zollgebühr CHF 1.99", "Ihre Sendung konnte nicht zugestellt werden. Bezahlen Sie die Zollgebühr, sonst wird das Paket zurückgeschickt."],
  ["Lukas Steiner", "lukas@steiner-consulting.example", "person", 1, "Partnerschaft für Ihr Atelier", "Wir helfen Agenturen, mehr Kunden zu gewinnen. Darf ich Ihnen unser Angebot in 15 Minuten zeigen?"],
  ["Marco Rossi", "marco.rossi@mail.example", "person", 2, "Frage zur Offline-Funktion", "Hallo Wanderlog-Team, funktioniert die Offline-Karte auch auf dem iPad? Danke für eine kurze Rückmeldung."],
  ["Preis-Zentrale", "win@preis-zentrale.example", "other", 3, "Sie haben gewonnen!", "Herzlichen Glückwunsch! Sie haben einen Gutschein im Wert von CHF 500 gewonnen. Jetzt Daten verifizieren."],
  ["SEO Agentur Top", "hello@seo-top.example", "other", 1, "Ihre Website rankt nicht", "Wir haben Ihre Website analysiert. Mit unserem Paket landen Sie auf Seite 1. Jetzt Rabatt sichern."],
  ["Verein Altstadtfest", "helfer@altstadtfest.example", "other", 4, "Helferinnen und Helfer gesucht", "Für das Altstadtfest im Juni suchen wir noch Leute für den Aufbau. Melde dich, wenn du Lust hast."],
];

const PEOPLE: { name: string; email: string; account: Id; sent: number; threads: [string, string, number, boolean][] }[] = [
  {
    name: "Laura Widmer",
    email: "laura@widmer-architektur.example",
    account: 1,
    sent: 12,
    threads: [
      ["Pläne Erdgeschoss: deine Meinung?", "Hoi Mara, ich habe die Pläne fürs Erdgeschoss angepasst. Passt dir das so, oder sollen wir den Eingang verschieben?", 1, false],
      ["Fotos Baustelle", "Die Fotos von heute liegen im Ordner. Sieht gut aus.", 48, true],
      ["Apéro nach Abnahme", "Wir stossen am Freitag auf die Abnahme an, kommst du?", 75, true],
    ],
  },
  {
    name: "Sara Graf",
    email: "sara@graf-legal.example",
    account: 1,
    sent: 4,
    threads: [["Vertragsentwurf: bitte bis Freitag prüfen", "Liebe Mara, anbei der Entwurf. Kannst du ihn bis Freitag durchsehen und mir deine Anmerkungen schicken?", 2, false]],
  },
  {
    name: "David Kunz",
    email: "david.kunz@mail.example",
    account: 5,
    sent: 6,
    threads: [
      ["Trainingsplan Frühling", "Hier der Plan für die nächsten Wochen. Fragen gerne an mich.", 40, true],
      ["Bootshaus: Schlüssel", "Der Schlüssel liegt wieder im Kasten.", 33, true],
      ["Regatta Anmeldung", "Bist du dieses Jahr wieder dabei? Die Anmeldung schliesst Ende Monat.", 6, false],
    ],
  },
  {
    name: "Reto Baumann",
    email: "reto@baumann-foto.example",
    account: 3,
    sent: 3,
    threads: [
      ["Fotos vom Wochenende", "Die Bilder sind online, Passwort wie immer.", 20, true],
      ["Ferien im Mai", "Wollen wir im Mai zusammen ins Engadin?", 52, true],
    ],
  },
  {
    name: "Julia Arnold",
    email: "julia@arnold-studio.example",
    account: 1,
    sent: 0,
    threads: [["Portfolio-Feedback", "Danke nochmals für das Gespräch. Hier wie versprochen mein Portfolio.", 120, true]],
  },
  {
    name: "Simon Kälin",
    email: "simon@kaelin-holz.example",
    account: 1,
    sent: 8,
    threads: [
      ["Offerte Möbel Empfang", "Anbei die Offerte für die Empfangstheke. Melde dich, wenn du Fragen hast.", 3, false],
      ["Lieferung verschoben", "Die Lieferung kommt eine Woche später, sorry.", 64, true],
    ],
  },
  {
    name: "Claudia Roth",
    email: "claudia@roth-gastro.example",
    account: 4,
    sent: 2,
    threads: [["Catering für die Lesung", "Wie viele Personen erwartet ihr ungefähr? Dann mache ich ein Angebot.", 9, true]],
  },
];

/** Adds the backlog to an existing fixture state. */
export function addBacklog(state: MockState, now: number) {
  const id = () => state.nextId++;
  const accountOf = (accountId: Id) => state.accounts.find((a) => a.id === accountId)!;
  const folderId = (accountId: Id, folder: FolderRole | string) =>
    state.folders.find((f) => f.accountId === accountId && (f.role === folder || (f.role === "custom" && f.name === folder)))!.id;
  const me = (accountId: Id): Address => ({ name: accountOf(accountId).displayName, email: accountOf(accountId).email });
  const contactFor = (name: string, email: string, account: Id, extra: Partial<ContactRec> = {}) => {
    const existing = state.contacts.find((c) => c.email.toLowerCase() === email.toLowerCase());
    if (existing) return existing;
    const c: ContactRec = {
      id: Math.max(0, ...state.contacts.map((x) => x.id)) + 1,
      name,
      email,
      kind: "company",
      company: null,
      phone: null,
      logoDomain: null,
      important: false,
      blocked: false,
      spam: false,
      trustImages: false,
      messageCount: 0,
      firstSeen: null,
      lastSeen: null,
      accountIds: [account],
      ...extra,
    };
    state.contacts.push(c);
    return c;
  };
  const message = (spec: {
    threadId: Id;
    account: Id;
    folder: FolderRole | string;
    from: Address;
    to?: Address[];
    subject: string;
    text: string;
    date: number;
    seen: boolean;
    unsubscribe?: UnsubscribeInfo;
  }) => {
    const mid = id();
    state.messages.set(mid, {
      id: mid,
      threadId: spec.threadId,
      accountId: spec.account,
      folderId: folderId(spec.account, spec.folder),
      from: spec.from,
      to: spec.to ?? [me(spec.account)],
      cc: [],
      bcc: [],
      replyTo: null,
      subject: spec.subject,
      date: spec.date,
      seen: spec.seen,
      starred: false,
      answered: false,
      draft: false,
      summary: null,
      senderVerified: true,
      html: null,
      htmlLoaded: null,
      text: spec.text,
      snippet: spec.text.slice(0, 140),
      remoteImagesAllowed: false,
      privacy: { trackersBlocked: 0, imagesBlocked: 0, linksCleaned: 0 },
      attachments: [],
      unsubscribe: spec.unsubscribe ?? null,
    });
  };
  const thread = (account: Id, category: Category, logo: string | null) => {
    const tid = id();
    state.threads.set(tid, { id: tid, accountId: account, category, important: false, logoDomain: logo, snoozedUntil: null });
    return tid;
  };
  const clock = (i: number) => `${String(7 + (i * 5) % 12).padStart(2, "0")}:${String((i * 17) % 60).padStart(2, "0")}`;

  for (const spec of BULK) {
    const from = { name: spec.name, email: spec.email };
    contactFor(spec.name, spec.email, spec.account, { logoDomain: spec.logo ?? null, ...spec.contact });
    const unreadCount = Math.round(spec.inbox * spec.unread);
    for (let i = 0; i < spec.inbox; i++) {
      const tid = thread(spec.account, spec.category, spec.logo ?? null);
      const day = -1 - Math.floor((i * spec.spread) / Math.max(1, spec.inbox));
      message({
        threadId: tid,
        account: spec.account,
        folder: "inbox",
        from,
        subject: spec.subjects[i % spec.subjects.length],
        text: spec.text,
        date: at(day, clock(i), now),
        seen: i >= unreadCount,
        unsubscribe: spec.unsubscribe,
      });
    }
    const earlier = spec.earlier ?? {};
    const outside: [FolderRole | string, number][] = [
      ["trash", earlier.trash ?? 0],
      ["archive", earlier.archive ?? 0],
      ["spam", earlier.spam ?? 0],
      ...(earlier.folder ? [earlier.folder] : []),
    ];
    let opened = earlier.opened ?? 0;
    let n = 0;
    for (const [folder, count] of outside) {
      for (let i = 0; i < count; i++, n++) {
        const tid = thread(spec.account, spec.category, spec.logo ?? null);
        message({
          threadId: tid,
          account: spec.account,
          folder,
          from,
          subject: spec.subjects[n % spec.subjects.length],
          text: spec.text,
          date: at(-spec.spread - 10 - n * 3, clock(n), now),
          seen: opened-- > 0,
        });
      }
    }
  }

  for (const [name, email, category, account, subject, text] of NEW_SENDERS) {
    contactFor(name, email, account, { kind: category === "person" ? "person" : "company" });
    const tid = thread(account, category, null);
    message({ threadId: tid, account, folder: "inbox", from: { name, email }, subject, text, date: at(-1 - (name.length % 5), clock(name.length), now), seen: false });
  }

  for (const person of PEOPLE) {
    const from = { name: person.name, email: person.email };
    contactFor(person.name, person.email, person.account, { kind: "person" });
    for (const [subject, text, daysAgo, seen] of person.threads) {
      const tid = thread(person.account, "person", null);
      message({ threadId: tid, account: person.account, folder: "inbox", from, subject, text, date: at(-daysAgo, clock(daysAgo), now), seen });
    }
    for (let i = 0; i < person.sent; i++) {
      const tid = thread(person.account, "person", null);
      message({
        threadId: tid,
        account: person.account,
        folder: "sent",
        from: me(person.account),
        to: [from],
        subject: "Kurze Frage",
        text: "Hoi, nur eine kurze Frage.",
        date: at(-10 - i * 9, "17:30", now),
        seen: true,
      });
    }
  }
}
