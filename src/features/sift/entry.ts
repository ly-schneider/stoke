import { useQuery } from "@tanstack/react-query";
import { api, type Folder, type Id, type MailboxView } from "../../lib/api";
import { keys, queryClient } from "../../lib/query";

/** Sichten opens on the account the list shows, or on all inboxes. */
export function siftAccountFor(view: MailboxView): Id | null {
  if (view.kind !== "folder") return null;
  const folders = queryClient.getQueryData<Folder[]>(keys.folders) ?? [];
  return folders.find((f) => f.id === view.folderId)?.accountId ?? null;
}

/** Inbox threads still waiting in Sichten, for the button in the list header. */
export function useSiftCount(accountId: Id | null, enabled: boolean) {
  return useQuery({
    queryKey: ["sift", accountId, "count"],
    queryFn: async () => (await api.siftQueue(accountId)).threadCount,
    enabled,
    staleTime: 5 * 60_000,
  });
}
