import { ArchiveIcon, CheckCircleIcon, EnvelopeOpenIcon, FunnelSimpleIcon, ListChecksIcon, TrashIcon, TrayIcon, XIcon } from "@phosphor-icons/react";
import { useVirtualizer } from "@tanstack/react-virtual";
import { useEffect, useMemo, useRef, useState } from "react";
import { useContextMenu } from "../../components/ContextMenu";
import { Button, cn, EmptyState, IconButton, Tabs } from "../../components/ui";
import type { Folder, Id, MailboxView, ThreadFilter, ThreadSummary } from "../../lib/api";
import { dateGroup, formatCount } from "../../lib/format";
import { folderLabel, runThreadAction, setVisibleOrder } from "../../lib/mailActions";
import { useAccounts, useFolders, useThreads } from "../../lib/query";
import { ui, useUi } from "../../lib/store";
import { openDraft } from "../compose/openCompose";
import { AccountNotices, FirstSyncState, isFirstSync } from "./AccountNotices";
import { InboxReview } from "./InboxReview";
import { ThreadRow, type RowMode } from "./ThreadRow";
import { threadContext } from "./threadContext";

type Item = { kind: "group"; label: string; first: boolean } | { kind: "thread"; thread: ThreadSummary };

const UNIFIED_TITLES = {
  inbox: "Alle Posteingänge",
  starred: "Markiert",
  snoozed: "Später",
  drafts: "Entwürfe",
  sent: "Gesendet",
  archive: "Archiv",
  spam: "Spam",
  trash: "Papierkorb",
} as const;

export function viewTitle(view: MailboxView, folders: Folder[], accountName: (id: Id) => string | undefined): string {
  if (view.kind === "unified") return UNIFIED_TITLES[view.role];
  const f = folders.find((x) => x.id === view.folderId);
  if (!f) return "";
  return f.role === "inbox" ? (accountName(f.accountId) ?? "Posteingang") : folderLabel(f);
}

export function viewRole(view: MailboxView, folders: Folder[]) {
  if (view.kind === "unified") return view.role;
  return folders.find((f) => f.id === view.folderId)?.role ?? "custom";
}

const EMPTY: Record<string, [string, string]> = {
  inbox: ["Alles erledigt", "Im Posteingang wartet nichts mehr auf dich."],
  starred: ["Nichts markiert", "Markiere Unterhaltungen mit S, um sie hier wiederzufinden."],
  snoozed: ["Nichts für später", "Zurückgestellte Mails kommen zur gewählten Zeit in den Posteingang zurück."],
  drafts: ["Keine Entwürfe", "Was du anfängst und nicht sendest, landet hier."],
  sent: ["Noch nichts gesendet", ""],
  archive: ["Archiv ist leer", ""],
  spam: ["Kein Spam", "Hier landet, was nach Werbung oder Betrug aussieht."],
  trash: ["Papierkorb ist leer", ""],
  custom: ["Ordner ist leer", ""],
};

const FILTER_EMPTY: Partial<Record<ThreadFilter, string>> = {
  important: "Nichts Wichtiges offen.",
  people: "Keine Mails von Personen.",
  newsletters: "Keine Newsletter.",
  unread: "Alles gelesen.",
};

function SkeletonRows() {
  return (
    <div className="px-2 pt-[46px]" aria-label="Lädt">
      {Array.from({ length: 7 }, (_, i) => (
        <div key={i} className="mb-0.5 flex h-[84px] gap-3 p-3">
          <div className="size-9 shrink-0 rounded-full bg-raised" />
          <div className="flex flex-1 flex-col gap-2 pt-1">
            <div className="h-3 w-1/3 rounded-pill bg-raised" />
            <div className="h-3 w-3/4 rounded-pill bg-raised" />
            <div className="h-3 w-2/3 rounded-pill bg-raised/60" />
          </div>
        </div>
      ))}
    </div>
  );
}

export function ThreadList({ width }: { width: number }) {
  const openContext = useContextMenu();
  const [reviewOpen, setReviewOpen] = useState(false);
  const view = useUi((s) => s.view);
  const filter = useUi((s) => s.filter);
  const openThreadId = useUi((s) => s.openThreadId);
  const selection = useUi((s) => s.selection);
  const { data: folders = [] } = useFolders();
  const { data: accounts = [] } = useAccounts();
  const query = useThreads(view, filter);
  // Counts follow the active filter, so the "Wichtig" badge reads from the unfiltered list.
  const allQuery = useThreads(view, "all");

  const role = viewRole(view, folders);
  const accountById = useMemo(() => new Map(accounts.map((a) => [a.id, a])), [accounts]);
  const selfEmails = useMemo(() => new Set(accounts.map((a) => a.email.toLowerCase())), [accounts]);
  const title = viewTitle(view, folders, (id) => accountById.get(id)?.name);
  // Pages are refetched one by one after a change, so a thread can briefly sit on two pages.
  const threads = useMemo(() => {
    const seen = new Set<Id>();
    const out: ThreadSummary[] = [];
    for (const page of query.data?.pages ?? []) {
      for (const t of page.threads) {
        if (seen.has(t.id)) continue;
        seen.add(t.id);
        out.push(t);
      }
    }
    return out;
  }, [query.data]);
  const viewAccounts = useMemo(() => {
    if (view.kind === "unified") return accounts;
    const accountId = folders.find((f) => f.id === view.folderId)?.accountId;
    return accounts.filter((a) => a.id === accountId);
  }, [view, accounts, folders]);
  const mode: RowMode = role === "sent" || role === "drafts" ? "outgoing" : "incoming";
  const showAccount = view.kind === "unified" && accounts.length > 1;

  const items = useMemo(() => {
    const out: Item[] = [];
    let last = "";
    for (const t of threads) {
      const label = dateGroup(t.date);
      if (label !== last) {
        out.push({ kind: "group", label, first: out.length === 0 });
        last = label;
      }
      out.push({ kind: "thread", thread: t });
    }
    return out;
  }, [threads]);

  useEffect(() => {
    setVisibleOrder(threads.map((t) => t.id));
  }, [threads]);

  const scrollRef = useRef<HTMLDivElement>(null);
  // Scrolled down, new mail arriving above must not push the rows away (anchorTo "end"
  // keeps the first visible row in place). At the top, new mail should simply appear.
  const scrolled = useRef(false);
  const virtualizer = useVirtualizer({
    count: items.length,
    getScrollElement: () => scrollRef.current,
    anchorTo: scrolled.current ? "end" : "start",
    onChange: (instance) => {
      scrolled.current = (instance.scrollOffset ?? 0) > 8;
    },
    estimateSize: (i) => (items[i].kind === "group" ? (items[i].first ? 46 : 36) : 86),
    overscan: 8,
    getItemKey: (i) => {
      const it = items[i];
      return it.kind === "group" ? `g-${it.label}` : it.thread.id;
    },
  });

  const virtualItems = virtualizer.getVirtualItems();
  const lastIndex = virtualItems[virtualItems.length - 1]?.index ?? 0;
  useEffect(() => {
    if (lastIndex >= items.length - 10 && query.hasNextPage && !query.isFetchingNextPage) void query.fetchNextPage();
  }, [lastIndex, items.length, query]);

  // Keep the keyboard cursor visible, but only when it moves: a refetch must not
  // pull the list back to the open thread after the user scrolled away from it.
  const revealed = useRef<Id | null>(null);
  useEffect(() => {
    if (openThreadId === null || openThreadId === revealed.current) return;
    const idx = items.findIndex((it) => it.kind === "thread" && it.thread.id === openThreadId);
    if (idx < 0) return;
    revealed.current = openThreadId;
    virtualizer.scrollToIndex(idx, { align: "auto" });
  }, [openThreadId, items, virtualizer]);

  const onRowClick = (t: ThreadSummary, e: React.MouseEvent) => {
    const s = ui.get();
    if (e.metaKey) {
      const base = s.selection.length === 0 && s.openThreadId !== null ? [s.openThreadId] : s.selection;
      const next = base.includes(t.id) ? base.filter((id) => id !== t.id) : [...base, t.id];
      ui.set({ selection: next });
      return;
    }
    if (e.shiftKey && s.openThreadId !== null) {
      const order = threads.map((x) => x.id);
      const a = order.indexOf(s.openThreadId);
      const b = order.indexOf(t.id);
      if (a >= 0 && b >= 0) {
        ui.set({ selection: order.slice(Math.min(a, b), Math.max(a, b) + 1) });
        return;
      }
    }
    ui.set({ openThreadId: t.id, selection: [] });
    if (t.isDraft && t.draftId !== null) void openDraft(t.draftId);
  };

  const allFirst = allQuery.data?.pages[0];
  // Folder counts are messages, page counts are threads. The title uses the folder
  // count where one exists, so it always agrees with the sidebar.
  const folderUnread =
    view.kind === "folder"
      ? folders.find((f) => f.id === view.folderId)?.unreadCount
      : role === "inbox" || role === "spam"
        ? folders.filter((f) => f.role === role).reduce((n, f) => n + f.unreadCount, 0)
        : undefined;
  const count =
    role === "drafts" || role === "snoozed"
      ? allFirst?.total
      : role === "sent" || role === "archive" || role === "trash"
        ? 0
        : (folderUnread ?? allFirst?.unread);
  const firstSync = viewAccounts.some(isFirstSync);
  const showTabs = role !== "drafts" && role !== "sent";
  const [emptyTitle, emptyText] = EMPTY[role] ?? EMPTY.custom;

  return (
    <section id="thread-list-pane" style={{ width }} className="flex shrink-0 flex-col overflow-hidden rounded-pane bg-pane" aria-label={title}>
      <header data-tauri-drag-region className="flex h-[56px] shrink-0 items-center justify-between pt-5 pr-3.5 pl-5">
        <h1 data-tauri-drag-region className="flex min-w-0 items-baseline gap-2.5 text-display-m">
          <span className="truncate">{title}</span>
          {!!count && <span className="text-ink-tertiary tabular">{formatCount(count)}</span>}
        </h1>
        <IconButton
          icon={FunnelSimpleIcon}
          label={filter === "unread" ? "Alle anzeigen" : "Nur ungelesene"}
          active={filter === "unread"}
          onClick={() => ui.set({ filter: filter === "unread" ? "all" : "unread", openThreadId: null })}
        />
      </header>

      {selection.length > 0 ? (
        <div className="mt-3 flex h-[30px] shrink-0 items-center gap-1 pr-3.5 pl-5">
          <span className="mr-auto text-small font-medium">{formatCount(selection.length)} ausgewählt</span>
          <IconButton
            icon={ArchiveIcon}
            label="Archivieren (E)"
            size={30}
            iconSize={15}
            onClick={() => void runThreadAction(selection, { kind: "archive" })}
          />
          <IconButton
            icon={TrashIcon}
            label="Löschen (⌫)"
            size={30}
            iconSize={15}
            onClick={() => void runThreadAction(selection, { kind: "trash" })}
          />
          <IconButton
            icon={EnvelopeOpenIcon}
            label="Als gelesen markieren"
            size={30}
            iconSize={15}
            onClick={() => void runThreadAction(selection, { kind: "markRead" }, { toast: true })}
          />
          <IconButton
            icon={XIcon}
            label="Auswahl aufheben (Esc)"
            size={30}
            iconSize={15}
            variant="ghost"
            onClick={() => ui.set({ selection: [] })}
          />
        </div>
      ) : showTabs ? (
        <Tabs<ThreadFilter>
          className="mt-3 shrink-0 pl-3"
          value={filter === "unread" ? null : filter}
          onChange={(f) => ui.set({ filter: f, openThreadId: null, selection: [] })}
          items={[
            { value: "all", label: "Alle" },
            { value: "important", label: "Wichtig", count: allQuery.data?.pages[0]?.importantUnread },
            { value: "people", label: "Personen" },
            { value: "newsletters", label: "Newsletter" },
          ]}
        />
      ) : (
        <div className="mt-3 h-[30px] shrink-0" />
      )}

      <AccountNotices accounts={viewAccounts} />
      {role === "inbox" && !firstSync && selection.length === 0 && (
        <div className="shrink-0 px-4 pt-2">
          <Button icon={ListChecksIcon} size="sm" variant="ghost" onClick={() => setReviewOpen(true)}>Posteingang prüfen</Button>
        </div>
      )}
      {reviewOpen && <InboxReview initialAccount={view.kind === "folder" ? folders.find((folder) => folder.id === view.folderId)?.accountId ?? null : null} onClose={() => setReviewOpen(false)} />}

      <div
        ref={scrollRef}
        role="listbox"
        aria-label="Unterhaltungen"
        aria-multiselectable
        className="min-h-0 flex-1 overflow-y-auto px-2 pb-2"
      >
        {query.isPending ? (
          <SkeletonRows />
        ) : query.isError ? (
          <EmptyState icon={TrayIcon} title="Liste konnte nicht laden">
            <Button className="mt-3" onClick={() => void query.refetch()}>
              Nochmals versuchen
            </Button>
          </EmptyState>
        ) : items.length === 0 && filter === "all" && firstSync ? (
          <FirstSyncState accounts={viewAccounts} />
        ) : items.length === 0 ? (
          <EmptyState
            icon={role === "inbox" ? CheckCircleIcon : TrayIcon}
            title={filter !== "all" ? (FILTER_EMPTY[filter] ?? emptyTitle) : emptyTitle}
          >
            {filter === "all" ? emptyText : null}
          </EmptyState>
        ) : (
          <div className="relative w-full" style={{ height: virtualizer.getTotalSize() }}>
            {virtualItems.map((vi) => {
              const it = items[vi.index];
              return (
                <div
                  key={vi.key}
                  data-index={vi.index}
                  ref={virtualizer.measureElement}
                  className="absolute top-0 left-0 w-full"
                  style={{ transform: `translateY(${vi.start}px)` }}
                >
                  {it.kind === "group" ? (
                    <div className={cn("pb-[7px] pl-3 text-caption font-normal text-ink-tertiary", it.first ? "pt-[23px]" : "pt-[13px]")}>
                      {it.label}
                    </div>
                  ) : (
                    <div className="pb-0.5">
                      <ThreadRow
                        thread={it.thread}
                        active={it.thread.id === openThreadId}
                        selected={selection.includes(it.thread.id)}
                        accountName={showAccount ? (accountById.get(it.thread.accountId)?.name ?? null) : null}
                        mode={mode}
                        selfEmails={selfEmails}
                        onClick={(e) => onRowClick(it.thread, e)}
                        onContextMenu={(event) => {
                          const chosen = selection.includes(it.thread.id) ? selection : [it.thread.id];
                          const accountId = chosen.every((id) => threads.some((thread) => thread.id === id && thread.accountId === it.thread.accountId)) ? it.thread.accountId : null;
                          openContext(event, threadContext(it.thread, chosen, accountId, folders, role, view.kind === "folder" ? view.folderId : null));
                        }}
                      />
                    </div>
                  )}
                </div>
              );
            })}
          </div>
        )}
      </div>
    </section>
  );
}
