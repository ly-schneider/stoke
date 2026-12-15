import { api, errorMessage, type Address, type ComposeMode, type Draft, type Folder, type Id } from "../../lib/api";
import { keys, queryClient } from "../../lib/query";
import { toast, ui } from "../../lib/store";

const pendingTakeBack = new Set<Id>();

export async function cancelDraftSend(id: Id): Promise<Draft | null> {
  if (pendingTakeBack.has(id)) return null;
  pendingTakeBack.add(id);
  try {
    return await api.draftCancelSend(id);
  } finally {
    pendingTakeBack.delete(id);
  }
}

function currentAccountId(): Id | null {
  const { view, screen } = ui.get();
  if (screen !== "mail" || view.kind !== "folder") return null;
  const folders = queryClient.getQueryData<Folder[]>(keys.folders) ?? [];
  return folders.find((f) => f.id === view.folderId)?.accountId ?? null;
}

function show(draft: Draft, startAi = false) {
  queryClient.setQueryData(keys.draft(draft.id), draft);
  ui.set({ compose: { draftId: draft.id, startAi }, paletteOpen: false });
}

export async function openNewCompose(opts: { to?: Address[]; startAi?: boolean } = {}) {
  if (ui.get().compose) return;
  try {
    let draft = await api.draftCreate("new", currentAccountId(), null);
    if (opts.to?.length) {
      draft = await api.draftSave({
        id: draft.id,
        accountId: draft.accountId,
        to: opts.to,
        cc: [],
        bcc: [],
        subject: draft.subject,
        bodyHtml: draft.bodyHtml,
      });
    }
    show(draft, opts.startAi);
  } catch (err) {
    toast(errorMessage(err), { tone: "danger" });
  }
}

export async function openReplyCompose(mode: Exclude<ComposeMode, "new">, messageId: Id, startAi = false) {
  if (ui.get().compose) return;
  try {
    show(await api.draftCreate(mode, null, messageId), startAi);
  } catch (err) {
    toast(errorMessage(err), { tone: "danger" });
  }
}

/** Opens an existing draft, e.g. from a draft row (ThreadSummary.draftId). */
export async function openDraft(draftId: Id) {
  if (ui.get().compose) return;
  try {
    show(await api.draftGet(draftId));
  } catch (err) {
    toast(errorMessage(err), { tone: "danger" });
  }
}
