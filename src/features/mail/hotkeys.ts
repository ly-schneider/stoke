import { api, type ComposeMode, type MessageDetail } from "../../lib/api";
import { actionTargets, getVisibleOrder, runThreadAction } from "../../lib/mailActions";
import { findCachedThread, keys, queryClient } from "../../lib/query";
import { ui } from "../../lib/store";
import { openDraft, openReplyCompose } from "../compose/openCompose";
import { latestReal } from "./Reader";

function move(delta: number, extend: boolean) {
  const order = getVisibleOrder();
  if (order.length === 0) return;
  const { openThreadId, selection } = ui.get();
  const idx = openThreadId === null ? -1 : order.indexOf(openThreadId);
  const nextIdx = idx < 0 ? (delta > 0 ? 0 : order.length - 1) : Math.min(order.length - 1, Math.max(0, idx + delta));
  const next = order[nextIdx];
  if (extend && openThreadId !== null) {
    const base = selection.length ? selection : [openThreadId];
    ui.set({ openThreadId: next, selection: base.includes(next) ? base : [...base, next] });
  } else {
    // Like Gmail: the cursor moves, a selection made with X stays.
    ui.set({ openThreadId: next });
  }
}

export async function replyToOpen(mode: Exclude<ComposeMode, "new">) {
  const id = ui.get().openThreadId;
  if (id === null || findCachedThread(id)?.isDraft) return;
  const messages = await queryClient.fetchQuery({ queryKey: keys.thread(id), queryFn: () => api.threadGet(id) });
  const latest = latestReal(messages as MessageDetail[]);
  if (latest) await openReplyCompose(mode, latest.id);
}

export function handleMailKey(e: KeyboardEvent): boolean {
  const mod = e.metaKey || e.ctrlKey;
  const key = e.key;
  const targets = actionTargets();
  const open = ui.get().openThreadId;
  const thread = open !== null ? findCachedThread(open) : undefined;

  const lower = key.toLowerCase();
  if (mod && !e.altKey && lower === "a" && !e.shiftKey) {
    if (e.metaKey && e.ctrlKey) void runThreadAction(targets, { kind: "archive" });
    else ui.set({ selection: getVisibleOrder() });
    return true;
  }
  if (mod && !e.altKey) {
    if (lower === "r") void replyToOpen(e.shiftKey ? "replyAll" : "reply");
    else if (lower === "f" && e.shiftKey) void replyToOpen("forward");
    else if (lower === "u" && e.shiftKey) void runThreadAction(targets, { kind: thread?.unread ? "markRead" : "markUnread" }, { toast: false });
    else return false;
    return true;
  }
  if (mod || e.altKey) return false;

  switch (key) {
    case "j":
    case "J":
    case "ArrowDown":
      move(1, e.shiftKey);
      return true;
    case "k":
    case "K":
    case "ArrowUp":
      move(-1, e.shiftKey);
      return true;
    case "Enter":
      if (thread?.isDraft && thread.draftId !== null) void openDraft(thread.draftId);
      else document.getElementById("reader-scroll")?.focus();
      return true;
    case "e":
      void runThreadAction(targets, { kind: "archive" });
      return true;
    case "Backspace":
    case "Delete":
    case "#":
      void runThreadAction(targets, { kind: "trash" });
      return true;
    case "!":
      void runThreadAction(targets, { kind: "spam" });
      return true;
    case "r":
      void replyToOpen("reply");
      return true;
    case "a":
      void replyToOpen("replyAll");
      return true;
    case "f":
      void replyToOpen("forward");
      return true;
    case "s":
      void runThreadAction(targets, { kind: thread?.starred ? "unstar" : "star" }, { toast: false });
      return true;
    case "u":
      void runThreadAction(targets, { kind: thread?.unread ? "markRead" : "markUnread" }, { toast: false });
      return true;
    case "x":
      if (open !== null) {
        const sel = ui.get().selection;
        ui.set({ selection: sel.includes(open) ? sel.filter((id) => id !== open) : [...sel, open] });
      }
      return true;
    case "Escape":
      if (ui.get().selection.length) {
        ui.set({ selection: [] });
        return true;
      }
      return false;
  }
  return false;
}
