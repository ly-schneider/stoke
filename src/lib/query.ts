import { QueryClient, useInfiniteQuery, useQuery, type InfiniteData } from "@tanstack/react-query";
import { useEffect } from "react";
import {
  api,
  type Account,
  type ContactFilter,
  type Id,
  type MailboxView,
  type StokeEvent,
  type ThreadFilter,
  type ThreadPage,
  type ThreadSummary,
} from "./api";

export function createQueryClient() {
  return new QueryClient({
    defaultOptions: {
      queries: { staleTime: 30_000, refetchOnWindowFocus: false, retry: 1 },
      mutations: { retry: 0 },
    },
  });
}

export const queryClient = createQueryClient();

export const keys = {
  accounts: ["accounts"] as const,
  folders: ["folders"] as const,
  threadsAll: ["threads"] as const,
  threads: (view: MailboxView, filter: ThreadFilter) => ["threads", view, filter] as const,
  thread: (id: Id) => ["thread", id] as const,
  search: (q: string) => ["search", q] as const,
  contacts: (filter: ContactFilter, q: string) => ["contacts", filter, q] as const,
  contact: (id: Id) => ["contact", id] as const,
  draft: (id: Id) => ["draft", id] as const,
  rules: ["rules"] as const,
  settings: ["settings"] as const,
  activity: (limit: number) => ["activity", limit] as const,
  spark: ["spark"] as const,
  snoozedCount: ["snoozedCount"] as const,
};

export const PAGE_SIZE = 50;

export const useAccounts = () => useQuery({ queryKey: keys.accounts, queryFn: () => api.accountsList() });
export const useFolders = () => useQuery({ queryKey: keys.folders, queryFn: () => api.foldersList() });
export const useSettings = () => useQuery({ queryKey: keys.settings, queryFn: () => api.settingsGet() });
export const useRules = () => useQuery({ queryKey: keys.rules, queryFn: () => api.rulesList() });
export const useActivity = (limit: number) => useQuery({ queryKey: keys.activity(limit), queryFn: () => api.activityList(limit) });

export function useThreads(view: MailboxView, filter: ThreadFilter) {
  return useInfiniteQuery({
    queryKey: keys.threads(view, filter),
    queryFn: ({ pageParam }) => api.threadsList({ view, filter, limit: PAGE_SIZE, cursor: pageParam }),
    initialPageParam: null as string | null,
    getNextPageParam: (last) => last.nextCursor,
    placeholderData: (prev, prevQuery) => (prevQuery && JSON.stringify(prevQuery.queryKey[1]) === JSON.stringify(view) ? prev : undefined),
  });
}

export function useThread(id: Id | null) {
  return useQuery({
    queryKey: keys.thread(id ?? -1),
    queryFn: () => api.threadGet(id!),
    enabled: id !== null,
  });
}

export function useContacts(filter: ContactFilter, query: string) {
  return useQuery({
    queryKey: keys.contacts(filter, query),
    queryFn: () => api.contactsList(filter, query.trim() || null),
    placeholderData: (prev) => prev,
  });
}

export function useContact(id: Id | null) {
  return useQuery({
    queryKey: keys.contact(id ?? -1),
    queryFn: () => api.contactGet(id!),
    enabled: id !== null,
  });
}

// ---------- Cache helpers ----------

type ThreadsCache = InfiniteData<ThreadPage, string | null>;

/** Applies a change to every cached thread list, for optimistic updates. */
export function patchThreadLists(fn: (t: ThreadSummary) => ThreadSummary | null) {
  queryClient.setQueriesData<ThreadsCache>({ queryKey: keys.threadsAll }, (data) => {
    if (!data) return data;
    return {
      ...data,
      pages: data.pages.map((page) => ({
        ...page,
        threads: page.threads.map(fn).filter((t): t is ThreadSummary => t !== null),
      })),
    };
  });
}

export function findCachedThread(id: Id): ThreadSummary | undefined {
  for (const [, data] of queryClient.getQueriesData<ThreadsCache>({ queryKey: keys.threadsAll })) {
    for (const page of data?.pages ?? []) {
      const hit = page.threads.find((t) => t.id === id);
      if (hit) return hit;
    }
  }
  for (const [, list] of queryClient.getQueriesData<ThreadSummary[]>({ queryKey: ["search"] })) {
    const hit = list?.find((t) => t.id === id);
    if (hit) return hit;
  }
  return undefined;
}

export function invalidateMail() {
  for (const key of [keys.threadsAll, ["thread"], ["draft"], keys.folders, keys.accounts, ["search"], ["contact"], keys.snoozedCount]) {
    void queryClient.invalidateQueries({ queryKey: key });
  }
}

// ---------- Backend events ----------

let opFailedListener: ((message: string, accountId: Id) => void) | null = null;
/** The toast layer registers here; query.ts stays free of UI imports. */
export function onOpFailed(fn: (message: string, accountId: Id) => void) {
  opFailedListener = fn;
}

// During a first sync the backend sends mailChanged up to once a second; a
// short window folds anything faster into one refetch so lists do not churn.
let mailRefresh: ReturnType<typeof setTimeout> | null = null;
function scheduleMailRefresh() {
  if (mailRefresh) return;
  mailRefresh = setTimeout(() => {
    mailRefresh = null;
    invalidateMail();
  }, 120);
}

export function handleEvent(event: StokeEvent) {
  switch (event.type) {
    case "mailChanged":
      scheduleMailRefresh();
      break;
    case "accountsChanged":
      void queryClient.invalidateQueries({ queryKey: keys.accounts });
      void queryClient.invalidateQueries({ queryKey: keys.folders });
      void queryClient.invalidateQueries({ queryKey: keys.threadsAll });
      void queryClient.invalidateQueries({ queryKey: keys.spark });
      break;
    case "syncState":
      queryClient.setQueryData<Account[]>(keys.accounts, (list) =>
        list?.map((a) => (a.id === event.accountId ? { ...a, state: event.state } : a)),
      );
      break;
    case "activity":
      void queryClient.invalidateQueries({ queryKey: ["activity"] });
      break;
    case "settingsChanged":
      void queryClient.invalidateQueries({ queryKey: keys.settings });
      break;
    case "opFailed":
      opFailedListener?.(event.message, event.accountId);
      invalidateMail();
      break;
  }
}

export function useBackendEvents() {
  useEffect(() => {
    let cancelled = false;
    let unsubscribe: (() => void) | null = null;
    // A fresh closure per subscription: StrictMode subscribes twice, and an adapter
    // that keys listeners by function would otherwise drop both on the first cleanup.
    void api
      .onEvent((event) => handleEvent(event))
      .then((un) => {
        if (cancelled) un();
        else unsubscribe = un;
      });
    return () => {
      cancelled = true;
      unsubscribe?.();
    };
  }, []);
}
