import { useSyncExternalStore } from "react";
import type { ContactFilter, Id, MailboxView, ThreadFilter } from "./api";

export type Screen = "mail" | "contacts" | "settings" | "sift";
export type SettingsSection = "accounts" | "general" | "privacy" | "rules" | "ai" | "shortcuts";

export interface Toast {
  id: number;
  message: string;
  tone?: "default" | "danger";
  action?: { label: string; run: () => void };
  durationMs?: number;
}

export interface UiState {
  screen: Screen;
  view: MailboxView;
  filter: ThreadFilter;
  /** The thread shown in the reader; also the keyboard cursor in the list. */
  openThreadId: Id | null;
  /** Threads picked for a bulk action. Empty means "act on the open thread". */
  selection: Id[];
  contactFilter: ContactFilter;
  contactQuery: string;
  contactId: Id | null;
  settingsSection: SettingsSection;
  /** Inbox Sichten works on: one account, or null for all of them. */
  siftAccount: Id | null;
  /** Rule or account being edited in settings. */
  editing: { kind: "rule" | "account"; id: Id | "new" } | null;
  compose: { draftId: Id; startAi?: boolean } | null;
  /** Account whose password the user is asked for (state needsPassword). */
  passwordFor: Id | null;
  paletteOpen: boolean;
  toasts: Toast[];
  expandedAccounts: Id[];
}

const EXPANDED_KEY = "stoke.expandedAccounts";

function loadExpanded(): Id[] {
  try {
    const raw = localStorage.getItem(EXPANDED_KEY);
    return raw ? (JSON.parse(raw) as Id[]) : [1];
  } catch {
    return [1];
  }
}

export const initialUiState = (): UiState => ({
  screen: "mail",
  view: { kind: "unified", role: "inbox" },
  filter: "all",
  openThreadId: null,
  selection: [],
  contactFilter: "all",
  contactQuery: "",
  contactId: null,
  settingsSection: "ai",
  siftAccount: null,
  editing: null,
  compose: null,
  passwordFor: null,
  paletteOpen: false,
  toasts: [],
  expandedAccounts: typeof localStorage === "undefined" ? [1] : loadExpanded(),
});

let state = initialUiState();
const listeners = new Set<() => void>();

export const ui = {
  get: () => state,
  set(patch: Partial<UiState> | ((s: UiState) => Partial<UiState>)) {
    const next = typeof patch === "function" ? patch(state) : patch;
    state = { ...state, ...next };
    if (next.expandedAccounts) {
      try {
        localStorage.setItem(EXPANDED_KEY, JSON.stringify(next.expandedAccounts));
      } catch {
        // storage can be unavailable; expansion is only a convenience
      }
    }
    listeners.forEach((l) => l());
  },
  reset() {
    state = initialUiState();
    listeners.forEach((l) => l());
  },
  subscribe(listener: () => void) {
    listeners.add(listener);
    return () => listeners.delete(listener);
  },
};

export function useUi<T>(select: (s: UiState) => T): T {
  return useSyncExternalStore(
    ui.subscribe,
    () => select(state),
    () => select(state),
  );
}

// ---------- Actions ----------

export function openView(view: MailboxView) {
  ui.set({ screen: "mail", view, filter: "all", openThreadId: null, selection: [] });
}

export function openScreen(screen: Screen) {
  ui.set({ screen, selection: [] });
}

/** Opens Sichten, the full-window inbox triage, for one account or all of them. */
export function openSift(accountId: Id | null = null) {
  ui.set({ screen: "sift", siftAccount: accountId, selection: [], paletteOpen: false });
}

export function openSettings(section: UiState["settingsSection"], editing: UiState["editing"] = null) {
  ui.set({ screen: "settings", settingsSection: section, editing });
}

let toastId = 1;
export function toast(message: string, opts: Omit<Toast, "id" | "message"> = {}) {
  const id = toastId++;
  ui.set((s) => ({ toasts: [...s.toasts.slice(-2), { id, message, ...opts }] }));
  setTimeout(() => dismissToast(id), opts.durationMs ?? (opts.action ? 6000 : 3500));
  return id;
}

export function dismissUndoToasts() {
  ui.set((s) => ({ toasts: s.toasts.filter((t) => !t.action) }));
}

export function dismissToast(id: number) {
  ui.set((s) => ({ toasts: s.toasts.filter((t) => t.id !== id) }));
}

export function sameView(a: MailboxView, b: MailboxView) {
  if (a.kind === "unified" && b.kind === "unified") return a.role === b.role;
  if (a.kind === "folder" && b.kind === "folder") return a.folderId === b.folderId;
  return false;
}
