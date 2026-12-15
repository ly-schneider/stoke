import { describe, expect, it } from "vitest";
import type { SenderHistory, SiftCard, SiftThread, ThreadSummary } from "../../lib/api";
import { suggestSift, type SiftFacts } from "../../lib/api/mock/sift";
import { commandForKey, historyLead, suggestionFor, unavailable, type OpenCard } from "./model";

const key = (k: string, mods: Partial<{ shiftKey: boolean; metaKey: boolean; ctrlKey: boolean; altKey: boolean }> = {}) =>
  commandForKey({ key: k, shiftKey: false, metaKey: false, ctrlKey: false, altKey: false, ...mods });

const NOW = new Date(2026, 11, 15, 12).getTime();
const DAY = 86_400_000;

const history = (h: Partial<SenderHistory> = {}): SenderHistory => ({
  received: 0,
  opened: 0,
  sent: 0,
  lastSentAt: null,
  firstSeen: null,
  trashed: 0,
  archived: 0,
  spammed: 0,
  filed: null,
  ...h,
});

const thread = (t: Partial<ThreadSummary> = {}, awaitingReply = false): SiftThread => ({
  thread: {
    id: 1,
    draftId: null,
    accountId: 1,
    subject: "Betreff",
    snippet: "",
    sender: { name: "Absender", email: "a@example.org" },
    participants: [],
    logoDomain: null,
    date: NOW - DAY,
    messageCount: 1,
    unread: true,
    important: false,
    starred: false,
    hasAttachments: false,
    category: "newsletter",
    isDraft: false,
    snoozedUntil: null,
    ...t,
  },
  snapshot: [],
  awaitingReply,
});

const facts = (f: Partial<SiftFacts>): SiftFacts => ({
  section: "newsletter",
  threads: [thread()],
  history: history(),
  senderImportant: false,
  senderBlocked: false,
  senderSpam: false,
  unsubscribe: null,
  filedFolderName: null,
  now: NOW,
  ...f,
});

describe("keys", () => {
  it("maps the one-key decisions and their shift forms", () => {
    expect(key("Enter")).toEqual({ kind: "accept" });
    expect(key("Enter", { shiftKey: true })).toEqual({ kind: "acceptAll" });
    expect(key("e")).toEqual({ kind: "decide", decision: "archive", future: false });
    expect(key("E", { shiftKey: true })).toEqual({ kind: "decide", decision: "archive", future: true });
    expect(key("W", { shiftKey: true })).toEqual({ kind: "decide", decision: "important", future: true });
    expect(key("M", { shiftKey: true })).toEqual({ kind: "pickFolder", future: true });
    expect(key("Backspace")).toEqual({ kind: "decide", decision: "trash", future: false });
    expect(key("#")).toEqual({ kind: "decide", decision: "trash", future: false });
    expect(key("!", { shiftKey: true })).toEqual({ kind: "decide", decision: "spam", future: false });
    expect(key("u")).toEqual({ kind: "decide", decision: "unsubscribe", future: false });
    expect(key("b")).toEqual({ kind: "decide", decision: "block", future: false });
    expect(key("l")).toEqual({ kind: "decide", decision: "keep", future: false });
    expect(key("3")).toEqual({ kind: "section", index: 2 });
    expect(key("z")).toEqual({ kind: "undo" });
    expect(key("z", { metaKey: true })).toEqual({ kind: "undo" });
  });

  it("leaves shortcuts of the rest of the app alone", () => {
    expect(key("k", { metaKey: true })).toBeNull();
    expect(key("s", { metaKey: true, shiftKey: true })).toBeNull();
    expect(key("n")).toBeNull();
    expect(key("B", { shiftKey: true })).toBeNull();
    expect(key("e", { altKey: true })).toBeNull();
  });
});

describe("history sentence", () => {
  const card = (section: SiftCard["section"], h: Partial<SenderHistory>, threads = 3): SiftCard => ({
    key: "k",
    section,
    sender: { name: "Nora Aebi", email: "nora@example.org" },
    contactId: 1,
    logoDomain: null,
    senderImportant: false,
    threads: Array.from({ length: threads }, () => thread()),
    history: history(h),
    unsubscribe: null,
    suggestion: { decision: { kind: "keep" }, reason: "", source: "heuristic", sure: false },
  });
  const text = (c: SiftCard) => historyLead(c, NOW).map((p) => (typeof p === "string" ? p : p.strong)).join("");

  it("puts opens and answers of a bulk sender in one sentence", () => {
    expect(text(card("newsletter", { received: 61, opened: 3 }))).toBe("Du hast 3 von 61 Mails geöffnet und nie geantwortet.");
    expect(text(card("newsletter", { received: 12, opened: 0 }))).toBe("Du hast keine der 12 Mails geöffnet und nie geantwortet.");
    expect(text(card("notification", { received: 9, opened: 9, sent: 2 }))).toBe("Du hast alle 9 Mails geöffnet und 2× geschrieben.");
    expect(text(card("notification", { received: 1 }, 1))).toBe("Bisher nur diese eine Mail von diesem Absender.");
  });

  it("speaks about people by name", () => {
    expect(text(card("person", { received: 30, sent: 14, lastSentAt: NOW - 30 * 60_000 }, 1))).toBe(
      "Du hast Nora 14× geschrieben, zuletzt vor 30 Min.",
    );
    expect(text(card("newSender", { received: 1 }, 1))).toBe("Zum ersten Mal in deinem Posteingang.");
    expect(text(card("person", { received: 5 }, 1))).toBe("Du hast Nora noch nie geschrieben.");
  });
});

describe("suggestions", () => {
  it("trusts the owner's history first", () => {
    expect(suggestSift(facts({ senderSpam: true })).decision).toEqual({ kind: "spam" });
    expect(suggestSift(facts({ senderBlocked: true })).decision).toEqual({ kind: "block" });
    const filed = suggestSift(facts({ history: history({ received: 30, filed: { folderId: 7, count: 24 }, archived: 2 }), filedFolderName: "Rechnungen" }));
    expect(filed).toMatchObject({ decision: { kind: "move", folderId: 7 }, reason: "Du legst sie in «Rechnungen» ab", source: "history", sure: true });
    expect(suggestSift(facts({ history: history({ received: 20, trashed: 18, archived: 2 }) }))).toMatchObject({
      decision: { kind: "trash" },
      reason: "Du hast 18 von 20 gelöscht",
    });
  });

  it("never suggests deleting what the owner protects or answers", () => {
    const starred = suggestSift(facts({ threads: [thread({ starred: true })], history: history({ received: 20, trashed: 20 }) }));
    expect(starred.decision.kind).not.toBe("trash");
    const written = suggestSift(facts({ history: history({ received: 40, opened: 1, sent: 3 }) }));
    expect(written.decision.kind).not.toBe("unsubscribe");
    expect(suggestSift(facts({ section: "receipt", history: history({ received: 10, trashed: 10 }) })).decision.kind).toBe("archive");
  });

  it("unsubscribes from newsletters the owner never reads", () => {
    const offer = { method: "oneClick" as const, target: "https://example.org/u" };
    expect(suggestSift(facts({ history: history({ received: 61, opened: 3 }), unsubscribe: offer }))).toMatchObject({
      decision: { kind: "unsubscribe" },
      reason: "3 von 61 geöffnet",
      sure: true,
    });
    expect(suggestSift(facts({ history: history({ received: 6, opened: 0 }) }))).toMatchObject({ decision: { kind: "trash" }, sure: false });
  });

  it("marks people who wait for an answer as important", () => {
    const waiting = facts({ section: "person", threads: [thread({ category: "person" }, true)], history: history({ received: 9, sent: 4 }) });
    expect(suggestSift(waiting)).toMatchObject({ decision: { kind: "important" }, sure: true });
    const stranger = facts({ section: "newSender", threads: [thread({ category: "other" })], history: history({ received: 1 }) });
    expect(suggestSift(stranger)).toMatchObject({ decision: { kind: "keep" }, sure: false });
  });

  it("keeps sender-wide decisions away from senders without a contact", () => {
    const card = { ...facts({}), key: "k", sender: { name: null, email: "a@example.org" }, contactId: null, open: [thread()], unsubscribe: null } as unknown as OpenCard;
    expect(unavailable(card, "important")).toBeNull();
    expect(unavailable(card, "important", true)).toBe("Absender unbekannt.");
    expect(unavailable(card, "block")).toBe("Absender unbekannt.");
  });

  it("lets the AI replace only a guess", () => {
    const card = { ...facts({}), key: "k", sender: { name: null, email: "a@example.org" }, contactId: 1, logoDomain: null, senderImportant: false, unsubscribe: null } as unknown as OpenCard;
    const ai = { decision: { kind: "spam" as const }, reason: "Betrug", source: "ai" as const, sure: false };
    const open = (sure: boolean): OpenCard => ({
      ...card,
      open: [thread()],
      suggestion: { decision: { kind: "keep" }, reason: "", source: "heuristic", sure },
    });
    expect(suggestionFor(open(false), new Map([[1, ai]]))).toBe(ai);
    expect(suggestionFor(open(true), new Map([[1, ai]])).source).toBe("heuristic");
  });
});
