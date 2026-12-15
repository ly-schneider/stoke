import type { Folder, Id, SenderHistory, SiftCard, SiftDecision, SiftSection, SiftSuggestion, SiftThread, UnixMs } from "../../lib/api";
import { displayName, firstName, formatCount, monthYear, plural, relativeTime } from "../../lib/format";

export const SECTIONS: { value: SiftSection; label: string; hint: string }[] = [
  { value: "newsletter", label: "Newsletter", hint: "Abbestellen, was du nicht liest" },
  { value: "notification", label: "Mitteilungen", hint: "Erledigtes ins Archiv" },
  { value: "receipt", label: "Belege", hint: "Ablegen, damit du sie findest" },
  { value: "other", label: "Sonstiges", hint: "Was in keine Gruppe passt" },
  { value: "newSender", label: "Neue Absender", hint: "Zum ersten Mal bei dir" },
  { value: "person", label: "Personen", hint: "Mails von Menschen" },
];

export const sectionLabel = (section: SiftSection) => SECTIONS.find((s) => s.value === section)!.label;

/** Sections whose unclear cards are worth asking the AI about. */
const AI_SECTIONS = new Set<SiftSection>(["newSender", "person", "other"]);

export interface OpenCard extends SiftCard {
  /** Threads of the card not decided yet, newest first. */
  open: SiftThread[];
}

export type DecisionKind = SiftDecision["kind"];

/** A decision the owner can make with one key; move and snooze open a picker first. */
export type Command =
  | { kind: "accept" }
  | { kind: "acceptAll" }
  | { kind: "decide"; decision: DecisionKind; future: boolean }
  | { kind: "pickFolder"; future: boolean }
  | { kind: "pickSnooze" }
  | { kind: "next" }
  | { kind: "previous" }
  | { kind: "section"; index: number }
  | { kind: "preview" }
  | { kind: "reply" }
  | { kind: "undo" }
  | { kind: "leave" };

interface KeyLike {
  key: string;
  shiftKey: boolean;
  metaKey: boolean;
  ctrlKey: boolean;
  altKey: boolean;
}

export function commandForKey(e: KeyLike): Command | null {
  const mod = e.metaKey || e.ctrlKey;
  if (e.altKey) return null;
  if (mod) return !e.shiftKey && e.key.toLowerCase() === "z" ? { kind: "undo" } : null;
  const shift = e.shiftKey;
  switch (e.key) {
    case "Enter":
      return shift ? { kind: "acceptAll" } : { kind: "accept" };
    case "Backspace":
    case "Delete":
    case "#":
      return { kind: "decide", decision: "trash", future: false };
    case "!":
      return { kind: "decide", decision: "spam", future: false };
    case "ArrowDown":
      return { kind: "next" };
    case "ArrowUp":
      return { kind: "previous" };
    case " ":
      return { kind: "preview" };
    case "Escape":
      return { kind: "leave" };
  }
  if (/^[1-6]$/.test(e.key)) return { kind: "section", index: Number(e.key) - 1 };
  switch (e.key.toLowerCase()) {
    case "e":
      return { kind: "decide", decision: "archive", future: shift };
    case "w":
      return { kind: "decide", decision: "important", future: shift };
    case "m":
      return { kind: "pickFolder", future: shift };
    case "s":
      return shift ? null : { kind: "pickSnooze" };
    case "u":
      return shift ? null : { kind: "decide", decision: "unsubscribe", future: false };
    case "b":
      return shift ? null : { kind: "decide", decision: "block", future: false };
    case "l":
      return shift ? null : { kind: "decide", decision: "keep", future: false };
    case "r":
      return shift ? null : { kind: "reply" };
    case "j":
      return shift ? null : { kind: "next" };
    case "k":
      return shift ? null : { kind: "previous" };
    case "z":
      return shift ? null : { kind: "undo" };
  }
  return null;
}

/** Whether a decision can apply to a card at all, and why not. */
export function unavailable(card: OpenCard, kind: DecisionKind, future = false): string | null {
  if (future && kind === "important" && card.contactId === null) return "Absender unbekannt.";
  switch (kind) {
    case "unsubscribe":
      return card.unsubscribe ? null : "Dieser Absender bietet keine Abmeldung an.";
    case "block":
    case "spam":
      return card.contactId === null ? "Absender unbekannt." : null;
    case "move":
      return new Set(card.open.map((t) => t.thread.accountId)).size > 1 ? "Die Mails liegen in mehreren Konten." : null;
    default:
      return null;
  }
}

export function accountOf(card: OpenCard): Id | null {
  const ids = new Set(card.open.map((t) => t.thread.accountId));
  return ids.size === 1 ? [...ids][0] : null;
}

/** The suggestion to show: the AI's answer replaces a local guess, never a sure one. */
export function suggestionFor(card: OpenCard, assessments: Map<Id, SiftSuggestion>): SiftSuggestion {
  const ai = card.open[0] ? assessments.get(card.open[0].thread.id) : undefined;
  const local = card.suggestion;
  if (ai && !local.sure) return ai;
  return local;
}

export function wantsAi(card: OpenCard): boolean {
  return !card.suggestion.sure && AI_SECTIONS.has(card.section);
}

const folderName = (folders: Folder[], id: Id) => {
  const f = folders.find((x) => x.id === id);
  return f ? (f.role === "archive" ? "Archiv" : f.name) : "Ordner";
};

/** Imperative label for a decision, as on a button. */
export function decisionLabel(decision: SiftDecision, folders: Folder[], future = false): string {
  const always = future ? ", auch künftig" : "";
  switch (decision.kind) {
    case "keep":
      return "Im Posteingang lassen";
    case "important":
      return future ? "Wichtig, auch künftig" : "Als wichtig markieren";
    case "archive":
      return `Archivieren${always}`;
    case "trash":
      return "Löschen";
    case "spam":
      return "Als Spam melden";
    case "block":
      return "Blockieren";
    case "unsubscribe":
      return "Abbestellen und löschen";
    case "move":
      return `Nach «${folderName(folders, decision.folderId)}»${always}`;
    case "snooze":
      return "Auf später legen";
  }
}

/** What happened, for the line under the stage: "64 Mails abbestellt und gelöscht". */
export function decisionDone(decision: SiftDecision, threads: number, folders: Folder[], future = false): string {
  const mails = plural(threads, "Mail", "Mails");
  const always = future ? ", auch künftig" : "";
  switch (decision.kind) {
    case "keep":
      return `${mails} im Posteingang gelassen`;
    case "important":
      return `${mails} als wichtig markiert${always}`;
    case "archive":
      return `${mails} archiviert${always}`;
    case "trash":
      return `${mails} gelöscht`;
    case "spam":
      return `${mails} als Spam gemeldet`;
    case "block":
      return `blockiert, ${mails} gelöscht`;
    case "unsubscribe":
      return `abbestellt, ${mails} gelöscht`;
    case "move":
      return `${mails} nach «${folderName(folders, decision.folderId)}»${always}`;
    case "snooze":
      return `${mails} auf später gelegt`;
  }
}

/** "vor 3 Min", "gestern, 18:02": the sentence adds its own full stop. */
function lastWhen(ts: UnixMs, now: UnixMs): string {
  return relativeTime(ts, now)
    .replace(/^Heute, /, "heute, ")
    .replace(/^Gestern, /, "gestern, ")
    .replace(/\.$/, "");
}

/** A sentence part; strong parts carry the figures. */
export type Part = string | { strong: string };

/** The one sentence that says what the owner has done with this sender so far. */
export function historyLead(card: SiftCard, now: UnixMs = Date.now()): Part[] {
  const h = card.history;
  const name = firstName(card.sender);
  if (card.section === "person" || card.section === "newSender") {
    if (h.sent > 0) {
      return [
        `Du hast ${name} `,
        { strong: `${formatCount(h.sent)}×` },
        " geschrieben, zuletzt ",
        { strong: h.lastSentAt ? lastWhen(h.lastSentAt, now) : "früher" },
        ".",
      ];
    }
    if (h.received <= card.threads.length) return ["Zum ersten Mal in deinem Posteingang."];
    return [`Du hast ${name} `, { strong: "noch nie" }, " geschrieben."];
  }
  if (h.received <= 1) return ["Bisher nur diese eine Mail von diesem Absender."];
  const reply: Part[] = h.sent > 0 ? [" und ", { strong: `${formatCount(h.sent)}×` }, " geschrieben."] : [" und ", { strong: "nie" }, " geantwortet."];
  if (h.opened === 0) return ["Du hast ", { strong: "keine" }, ` der ${formatCount(h.received)} Mails geöffnet`, ...reply];
  if (h.opened === h.received) return ["Du hast ", { strong: `alle ${formatCount(h.received)}` }, " Mails geöffnet", ...reply];
  return ["Du hast ", { strong: `${formatCount(h.opened)} von ${formatCount(h.received)}` }, " Mails geöffnet", ...reply];
}

/** Quiet facts under the sentence: since when, where earlier mail went, how to unsubscribe. */
export function historyDetails(card: SiftCard, folders: Folder[]): string[] {
  const h: SenderHistory = card.history;
  const out: string[] = [];
  if (h.firstSeen) out.push(`seit ${monthYear(h.firstSeen)}`);
  if (card.section === "person" && h.received > 0) out.push(`${plural(h.received, "Mail", "Mails")} erhalten`);
  if (h.trashed) out.push(`${formatCount(h.trashed)} gelöscht`);
  if (h.archived) out.push(`${formatCount(h.archived)} archiviert`);
  if (h.spammed) out.push(`${formatCount(h.spammed)} als Spam`);
  if (h.filed) out.push(`${formatCount(h.filed.count)} in «${folderName(folders, h.filed.folderId)}»`);
  if (card.unsubscribe)
    out.push(
      card.unsubscribe.method === "oneClick" ? "Abmelden mit einem Klick" : card.unsubscribe.method === "mailto" ? "Abmelden per Mail" : "Abmelden auf der Website",
    );
  return out;
}

export function senderLine(card: SiftCard): string {
  const name = displayName(card.sender);
  return name === card.sender.email ? card.sender.email : `${card.sender.email}`;
}

export const SOURCE_LABEL: Record<SiftSuggestion["source"], string> = {
  history: "Aus deinem Verlauf",
  heuristic: "Vorschlag",
  ai: "Vorschlag der KI",
};
