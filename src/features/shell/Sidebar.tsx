import {
  AddressBookIcon,
  CaretDownIcon,
  CaretRightIcon,
  CloudSlashIcon,
  GearSixIcon,
  MagnifyingGlassIcon,
  NotePencilIcon,
  PaperPlaneTiltIcon,
  PencilSimpleIcon,
  ClockIcon,
  StackIcon,
  StarIcon,
  WarningCircleIcon,
  type Icon,
} from "@phosphor-icons/react";
import { useMemo } from "react";
import { AccountTile } from "../../components/Avatar";
import { cn, Dot, Kbd, Spinner } from "../../components/ui";
import type { Account, Folder, FolderRole, Id, MailboxView, UnifiedRole } from "../../lib/api";
import { folderLabel } from "../../lib/mailActions";
import { useQuery } from "@tanstack/react-query";
import { api } from "../../lib/api";
import { keys, useAccounts, useFolders } from "../../lib/query";
import { formatCount } from "../../lib/format";
import { openScreen, openSettings, openView, sameView, ui, useUi } from "../../lib/store";
import { openNewCompose } from "../compose/openCompose";

const ROLE_ORDER: FolderRole[] = ["inbox", "drafts", "sent", "archive", "spam", "trash", "custom"];

function Count({ value }: { value: number | null | undefined }) {
  if (!value) return null;
  return <span className="ml-auto pl-2 text-caption font-normal text-ink-tertiary tabular">{value}</span>;
}

function NavRow({
  icon: IconCmp,
  label,
  count,
  selected,
  onClick,
}: {
  icon: Icon;
  label: string;
  count?: number;
  selected: boolean;
  onClick: () => void;
}) {
  return (
    <button
      type="button"
      onClick={onClick}
      aria-current={selected ? "page" : undefined}
      className={cn(
        "flex h-8 w-full items-center gap-2.5 rounded-control pr-2.5 pl-2.5 text-left text-small transition-colors",
        selected ? "bg-raised font-medium text-ink-primary" : "text-ink-secondary hover:bg-raised/60 hover:text-ink-primary",
      )}
    >
      <IconCmp size={17} className={cn("shrink-0", selected ? "text-ink-primary" : "text-ink-secondary")} />
      <span className="truncate">{label}</span>
      <Count value={count} />
    </button>
  );
}

function sortFolders(list: Folder[]): Folder[] {
  return [...list].sort(
    (a, b) => ROLE_ORDER.indexOf(a.role) - ROLE_ORDER.indexOf(b.role) || a.sortOrder - b.sortOrder || a.name.localeCompare(b.name),
  );
}

function folderCount(f: Folder) {
  if (f.role === "drafts") return f.totalCount;
  if (f.role === "sent" || f.role === "archive" || f.role === "trash") return 0;
  return f.unreadCount;
}

function FolderTree({ folders, parentId, depth, view }: { folders: Folder[]; parentId: Id | null; depth: number; view: MailboxView }) {
  const children = sortFolders(folders.filter((f) => f.parentId === parentId));
  return (
    <>
      {children.map((f) => {
        const selected = sameView(view, { kind: "folder", folderId: f.id });
        return (
          <div key={f.id}>
            <button
              type="button"
              onClick={() => openView({ kind: "folder", folderId: f.id })}
              aria-current={selected ? "page" : undefined}
              className={cn(
                "mb-0.5 flex h-7 w-full items-center rounded-control pr-2.5 text-left text-small transition-colors",
                selected ? "bg-raised font-medium text-ink-primary" : "text-ink-secondary hover:bg-raised/60 hover:text-ink-primary",
              )}
              style={{ paddingLeft: 44 + depth * 14 }}
            >
              <span className="truncate">{folderLabel(f)}</span>
              <Count value={folderCount(f)} />
            </button>
            <FolderTree folders={folders} parentId={f.id} depth={depth + 1} view={view} />
          </div>
        );
      })}
    </>
  );
}

function AccountStatus({ account }: { account: Account }) {
  const state = account.state;
  if (state.kind === "needsPassword") {
    return (
      <button
        type="button"
        onClick={() => ui.set({ passwordFor: account.id })}
        aria-label={`Passwort für ${account.name} eingeben`}
        title="Passwort fehlt"
        className="flex h-8 items-center pr-3 pl-2"
      >
        <Dot tone="ember" />
      </button>
    );
  }
  if (state.kind === "error") {
    return (
      <button
        type="button"
        onClick={() => openSettings("accounts", { kind: "account", id: account.id })}
        aria-label={`${account.name}: ${state.message}`}
        title={state.message}
        className="flex h-8 items-center pr-2.5 pl-2 text-danger"
      >
        <WarningCircleIcon size={14} />
      </button>
    );
  }
  if (state.kind === "offline") {
    return (
      <span className="flex h-8 items-center pr-2.5 pl-2 text-ink-tertiary" title="Offline">
        <CloudSlashIcon size={14} aria-label="Offline" />
      </span>
    );
  }
  if (state.kind === "syncing") {
    const progress = state.total > 0 ? `${formatCount(state.done)} von ${formatCount(state.total)}` : "Verbindet …";
    return (
      <span className="flex h-8 items-center gap-1.5 pr-2.5 pl-2 text-caption font-normal text-ink-tertiary tabular" title={progress}>
        {account.lastSyncAt === null && state.total > 0 ? `${Math.floor((state.done / state.total) * 100)} %` : <Spinner size={11} />}
      </span>
    );
  }
  return <span className="flex h-8 items-center pr-2.5">{<Count value={account.unreadCount} />}</span>;
}

function AccountSection({
  account,
  folders,
  expanded,
  view,
}: {
  account: Account;
  folders: Folder[];
  expanded: boolean;
  view: MailboxView;
}) {
  const toggle = () =>
    ui.set((s) => ({
      expandedAccounts: expanded ? s.expandedAccounts.filter((id) => id !== account.id) : [...s.expandedAccounts, account.id],
    }));
  return (
    <div className="mb-0.5">
      <div className="group flex h-8 items-center rounded-control hover:bg-raised/60">
        <button
          type="button"
          onClick={toggle}
          aria-label={expanded ? `${account.name} zuklappen` : `${account.name} aufklappen`}
          aria-expanded={expanded}
          className="flex h-8 w-7 shrink-0 items-center justify-center text-ink-tertiary hover:text-ink-primary"
        >
          {expanded ? <CaretDownIcon size={12} /> : <CaretRightIcon size={12} />}
        </button>
        <button
          type="button"
          onClick={() => {
            const inbox = folders.find((f) => f.role === "inbox");
            if (inbox) openView({ kind: "folder", folderId: inbox.id });
            if (!expanded) toggle();
          }}
          className="flex h-8 min-w-0 flex-1 items-center gap-2 text-left"
        >
          <AccountTile name={account.name} />
          <span className="truncate text-small font-medium text-ink-primary">{account.name}</span>
        </button>
        <AccountStatus account={account} />
      </div>
      {expanded && (
        <div className="mt-0.5">
          <FolderTree folders={folders} parentId={null} depth={0} view={view} />
        </div>
      )}
    </div>
  );
}

const UNIFIED: { role: UnifiedRole; label: string; icon: Icon }[] = [
  { role: "inbox", label: "Alle Posteingänge", icon: StackIcon },
  { role: "starred", label: "Markiert", icon: StarIcon },
  { role: "snoozed", label: "Später", icon: ClockIcon },
  { role: "drafts", label: "Entwürfe", icon: PencilSimpleIcon },
  { role: "sent", label: "Gesendet", icon: PaperPlaneTiltIcon },
];

export function Sidebar({ width }: { width: number }) {
  const { data: accounts = [] } = useAccounts();
  const { data: folders = [] } = useFolders();
  const screen = useUi((s) => s.screen);
  const view = useUi((s) => s.view);
  const expanded = useUi((s) => s.expandedAccounts);
  // The approved design has four unified rows; "Später" joins them only while
  // something is snoozed (or its view is open). Folders carry no snoozed count.
  const snoozed = useQuery({
    queryKey: keys.snoozedCount,
    queryFn: () => api.threadsList({ view: { kind: "unified", role: "snoozed" }, filter: "all", limit: 1, cursor: null }),
    select: (page) => page.total,
  });

  const counts = useMemo(() => {
    const byRole = (role: FolderRole, field: "unreadCount" | "totalCount") =>
      folders.filter((f) => f.role === role).reduce((n, f) => n + f[field], 0);
    return { inbox: byRole("inbox", "unreadCount"), drafts: byRole("drafts", "totalCount") };
  }, [folders]);

  return (
    <nav id="navigation" style={{ width }} className="flex shrink-0 flex-col px-2 pt-[42px] pb-0" aria-label="Navigation">
      <button
        type="button"
        onClick={() => void openNewCompose()}
        className="relative flex h-10 w-full items-center gap-[9px] rounded-pill bg-paper pr-[18px] pl-[14px] text-small font-medium text-ink-inverse transition hover:brightness-95"
      >
        <NotePencilIcon size={17} />
        Neue Nachricht
        <span className="ml-auto text-micro font-semibold text-ink-inverse/50">N</span>
      </button>
      <button
        type="button"
        onClick={() => ui.set({ paletteOpen: true })}
        className="mt-2 flex h-9 w-full items-center gap-2 rounded-pill bg-raised pr-2 pl-3 text-small text-ink-tertiary transition-colors hover:bg-hover"
      >
        <MagnifyingGlassIcon size={16} />
        Suchen
        <Kbd className="ml-auto">⌘K</Kbd>
      </button>

      <div className="mt-[18px] flex flex-col gap-0.5">
        {UNIFIED.filter((u) => u.role !== "snoozed" || (snoozed.data ?? 0) > 0 || sameView(view, { kind: "unified", role: "snoozed" })).map(
          (u) => (
            <NavRow
              key={u.role}
              icon={u.icon}
              label={u.label}
              count={
                u.role === "inbox" ? counts.inbox : u.role === "drafts" ? counts.drafts : u.role === "snoozed" ? snoozed.data : undefined
              }
              selected={screen === "mail" && sameView(view, { kind: "unified", role: u.role })}
              onClick={() => openView({ kind: "unified", role: u.role })}
            />
          ),
        )}
      </div>

      <div className="mt-5 mb-2 pl-2.5 text-caption font-normal text-ink-tertiary">Konten</div>
      <div className="-mx-2 min-h-0 flex-1 overflow-y-auto px-2 scrollbar-none">
        {accounts.map((a) => (
          <AccountSection
            key={a.id}
            account={a}
            folders={folders.filter((f) => f.accountId === a.id)}
            expanded={expanded.includes(a.id)}
            view={screen === "mail" ? view : { kind: "folder", folderId: -1 }}
          />
        ))}
      </div>

      <div className="flex flex-col gap-0.5 pt-2 pb-2">
        <NavRow icon={AddressBookIcon} label="Kontakte" selected={screen === "contacts"} onClick={() => openScreen("contacts")} />
        <NavRow icon={GearSixIcon} label="Einstellungen" selected={screen === "settings"} onClick={() => openScreen("settings")} />
      </div>
    </nav>
  );
}
