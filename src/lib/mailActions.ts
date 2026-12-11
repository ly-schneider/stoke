import { api, errorMessage, type Folder, type Id, type ThreadAction } from "./api";
import { futureTime, plural } from "./format";
import { invalidateMail, keys, patchThreadLists, queryClient } from "./query";
import { toast, ui } from "./store";

/** Order of the threads currently on screen, kept by the list for "advance after archive". */
let visibleOrder: Id[] = [];
export function setVisibleOrder(ids: Id[]) {
  visibleOrder = ids;
}
export function getVisibleOrder() {
  return visibleOrder;
}

const REMOVING = new Set<ThreadAction["kind"]>(["archive", "trash", "spam", "notSpam", "move", "snooze"]);

function folders(): Folder[] {
  return queryClient.getQueryData<Folder[]>(keys.folders) ?? [];
}

function describe(action: ThreadAction, count: number): string {
  const n = count === 1 ? "" : `${plural(count, "Unterhaltung", "Unterhaltungen")} `;
  switch (action.kind) {
    case "archive":
      return count === 1 ? "Archiviert" : `${n}archiviert`;
    case "trash":
      return count === 1 ? "In den Papierkorb gelegt" : `${n}in den Papierkorb gelegt`;
    case "spam":
      return count === 1 ? "Als Spam markiert" : `${n}als Spam markiert`;
    case "notSpam":
      return "In den Posteingang verschoben";
    case "move": {
      const f = folders().find((x) => x.id === action.folderId);
      return `${count === 1 ? "" : n}Nach «${f ? folderLabel(f) : "Ordner"}» verschoben`;
    }
    case "snooze":
      return `Zurückgestellt bis ${futureTime(action.until)}`;
    case "markRead":
      return count === 1 ? "Als gelesen markiert" : `${n}als gelesen markiert`;
    case "markUnread":
      return count === 1 ? "Als ungelesen markiert" : `${n}als ungelesen markiert`;
    case "star":
      return "Markiert";
    case "unstar":
      return "Markierung entfernt";
    case "setImportant":
      return action.value ? "Als wichtig markiert" : "Nicht mehr wichtig";
    case "unsnooze":
      return "Zurück im Posteingang";
  }
}

export function folderLabel(f: Pick<Folder, "role" | "name">): string {
  switch (f.role) {
    case "inbox":
      return "Posteingang";
    case "drafts":
      return "Entwürfe";
    case "sent":
      return "Gesendet";
    case "archive":
      return "Archiv";
    case "spam":
      return "Spam";
    case "trash":
      return "Papierkorb";
    default:
      return f.name;
  }
}

function optimistic(ids: Id[], action: ThreadAction) {
  const set = new Set(ids);
  patchThreadLists((t) => {
    if (!set.has(t.id)) return t;
    switch (action.kind) {
      case "markRead":
        return { ...t, unread: false };
      case "markUnread":
        return { ...t, unread: true };
      case "star":
        return { ...t, starred: true };
      case "unstar":
        return { ...t, starred: false };
      case "setImportant":
        return { ...t, important: action.value };
      default:
        return REMOVING.has(action.kind) ? null : t;
    }
  });
}

interface RunOptions {
  /** Show a confirmation toast. Flag changes from keyboard are silent by default. */
  toast?: boolean;
}

export async function runThreadAction(ids: Id[], action: ThreadAction, opts: RunOptions = {}) {
  if (ids.length === 0) return;
  const { openThreadId } = ui.get();
  const removes = REMOVING.has(action.kind);

  if (removes) {
    const order = visibleOrder;
    if (openThreadId !== null && ids.includes(openThreadId)) {
      const idx = order.indexOf(openThreadId);
      const rest = order.filter((id) => !ids.includes(id));
      const next = rest[Math.min(Math.max(idx, 0), rest.length - 1)] ?? null;
      ui.set({ openThreadId: next });
    }
    ui.set((s) => ({ selection: s.selection.filter((id) => !ids.includes(id)) }));
  }
  optimistic(ids, action);

  let undoId: Id | null = null;
  try {
    ({ undoId } = await api.threadsAction(ids, action));
  } catch (err) {
    toast(errorMessage(err), { tone: "danger" });
    invalidateMail();
    return;
  }

  if (!(opts.toast ?? removes)) return;
  const id = undoId;
  toast(describe(action, ids.length), {
    action:
      id !== null
        ? {
            label: "Rückgängig",
            run: () => {
              void api
                .activityUndo(id)
                .then(() => invalidateMail())
                .catch((err) => toast(errorMessage(err), { tone: "danger" }));
            },
          }
        : undefined,
  });
}

/** The threads an action from the toolbar or keyboard applies to. */
export function actionTargets(): Id[] {
  const { selection, openThreadId } = ui.get();
  if (selection.length > 0) return selection;
  return openThreadId !== null ? [openThreadId] : [];
}
