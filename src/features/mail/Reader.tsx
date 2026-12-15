import {
  ArchiveIcon,
  ArrowBendDoubleUpLeftIcon,
  ArrowBendUpLeftIcon,
  ArrowBendUpRightIcon,
  BellSlashIcon,
  ClockIcon,
  DotsThreeIcon,
  EnvelopeIcon,
  EnvelopeOpenIcon,
  FolderSimpleIcon,
  LinkSimpleIcon,
  PencilSimpleIcon,
  ProhibitIcon,
  StarIcon,
  TrashIcon,
  TrayIcon,
  WarningCircleIcon,
  WarningIcon,
} from "@phosphor-icons/react";
import { useMutation, useQuery } from "@tanstack/react-query";
import { useEffect, useRef, useState } from "react";
import { useContextMenu } from "../../components/ContextMenu";
import { Menu, MenuItem, MenuLabel } from "../../components/Menu";
import { Button, cn, EmptyState, IconButton } from "../../components/ui";
import { api, errorMessage, type Folder, type Id, type MessageDetail, type ThreadSummary } from "../../lib/api";
import { displayName, formatCount, futureTime } from "../../lib/format";
import { openExternal } from "../../lib/links";
import { actionTargets, folderLabel, runThreadAction } from "../../lib/mailActions";
import { findCachedThread, invalidateMail, keys, queryClient, useAccounts, useFolders, useSettings, useThread, useThreads } from "../../lib/query";
import { toast, ui, useUi } from "../../lib/store";
import { htmlToText, splitQuote } from "../compose/composeHtml";
import { cancelDraftSend, openDraft, openReplyCompose } from "../compose/openCompose";
import { displayHost } from "./prepareMail";
import { CollapsedMessage, DraftRow, MessageView } from "./MessageView";
import type { LinkTarget } from "./MailFrame";
import { threadContext } from "./threadContext";

export function snoozeOptions(now = new Date()): { label: string; until: number }[] {
  const at = (days: number, hour: number) => {
    const d = new Date(now);
    d.setDate(d.getDate() + days);
    d.setHours(hour, 0, 0, 0);
    return d.getTime();
  };
  const opts: { label: string; until: number }[] = [];
  if (now.getHours() < 17) opts.push({ label: "Später heute", until: at(0, 18) });
  opts.push({ label: "Morgen", until: at(1, 8) });
  const day = now.getDay();
  if (day >= 1 && day <= 4) opts.push({ label: "Am Wochenende", until: at(6 - day, 9) });
  opts.push({ label: "Nächste Woche", until: at((8 - day) % 7 || 7, 8) });
  return opts;
}

/** The newest message that is not a draft: what reply and unsubscribe act on. */
export function latestReal(messages: MessageDetail[] | undefined): MessageDetail | undefined {
  return messages ? [...messages].reverse().find((m) => !m.flags.draft) : undefined;
}

function MoveMenu({ accountId, currentFolderId, onMove }: { accountId: Id; currentFolderId: Id | null; onMove: (f: Folder) => void }) {
  const { data: folders = [] } = useFolders();
  const options = folders.filter((f) => f.accountId === accountId && f.role !== "drafts" && f.role !== "sent" && f.id !== currentFolderId);
  return (
    <Menu trigger={(p) => <IconButton icon={FolderSimpleIcon} label="Verschieben" {...p} />} width={220}>
      <MenuLabel>Verschieben nach</MenuLabel>
      {options.map((f) => (
        <MenuItem key={f.id} onSelect={() => onMove(f)}>
          {folderLabel(f)}
        </MenuItem>
      ))}
    </Menu>
  );
}

function SnoozeMenu({ onSnooze }: { onSnooze: (until: number) => void }) {
  const options = snoozeOptions();
  return (
    <Menu trigger={(p) => <IconButton icon={ClockIcon} label="Zurückstellen" {...p} />} width={240}>
      <MenuLabel>Zurückstellen bis</MenuLabel>
      {options.map((o) => (
        <MenuItem key={o.label} onSelect={() => onSnooze(o.until)} hint={futureTime(o.until)}>
          {o.label}
        </MenuItem>
      ))}
    </Menu>
  );
}

function Toolbar({ thread, messages }: { thread: ThreadSummary | undefined; messages: MessageDetail[] | undefined }) {
  const openContext = useContextMenu();
  const { data: folders = [] } = useFolders();
  const latest = latestReal(messages);
  const ids = () => actionTargets();
  const unsubscribe = useMutation({
    mutationFn: (m: MessageDetail) => api.messageUnsubscribe(m.id),
    onSuccess: (result, m) => {
      toast(result.message, { tone: result.ok ? "default" : "danger" });
      if (!result.ok && m.unsubscribe?.method === "link") void openExternal(m.unsubscribe.target);
    },
    onError: (err) => toast(errorMessage(err), { tone: "danger" }),
  });
  const disabled = !thread;

  return (
    <div data-tauri-drag-region className="flex h-16 shrink-0 items-center gap-1.5 px-3.5" onContextMenu={(event) => {
      if (thread) openContext(event, threadContext(thread, [thread.id], thread.accountId, folders, folders.find((folder) => folder.id === latest?.folderId)?.role, latest?.folderId ?? null));
    }}>
      <IconButton
        icon={ArchiveIcon}
        label="Archivieren (E)"
        disabled={disabled}
        onClick={() => void runThreadAction(ids(), { kind: "archive" })}
      />
      <IconButton icon={TrashIcon} label="Löschen (⌫)" disabled={disabled} onClick={() => void runThreadAction(ids(), { kind: "trash" })} />
      {thread && latest ? (
        <MoveMenu
          accountId={thread.accountId}
          currentFolderId={latest.folderId}
          onMove={(f) => void runThreadAction(ids(), { kind: "move", folderId: f.id })}
        />
      ) : (
        <IconButton icon={FolderSimpleIcon} label="Verschieben" disabled />
      )}
      {thread ? (
        <SnoozeMenu onSnooze={(until) => void runThreadAction(ids(), { kind: "snooze", until })} />
      ) : (
        <IconButton icon={ClockIcon} label="Zurückstellen" disabled />
      )}
      <div data-tauri-drag-region className="h-full flex-1" />
      {latest?.unsubscribe && (
        <Button icon={BellSlashIcon} disabled={unsubscribe.isPending} onClick={() => unsubscribe.mutate(latest)}>
          Abbestellen
        </Button>
      )}
      <IconButton
        icon={ArrowBendUpLeftIcon}
        label="Antworten (R)"
        disabled={!latest}
        onClick={() => latest && void openReplyCompose("reply", latest.id)}
      />
      <Menu align="end" width={240} trigger={(p) => <IconButton icon={DotsThreeIcon} label="Mehr" disabled={!thread} {...p} />}>
        <MenuItem icon={PencilSimpleIcon} disabled={!latest} onSelect={() => latest && void openReplyCompose("reply", latest.id, true)}>
          Antwort mit KI entwerfen
        </MenuItem>
        <MenuItem icon={ArrowBendDoubleUpLeftIcon} hint="A" onSelect={() => latest && void openReplyCompose("replyAll", latest.id)}>
          Allen antworten
        </MenuItem>
        <MenuItem icon={ArrowBendUpRightIcon} hint="F" onSelect={() => latest && void openReplyCompose("forward", latest.id)}>
          Weiterleiten
        </MenuItem>
        {thread?.unread ? (
          <MenuItem icon={EnvelopeOpenIcon} onSelect={() => void runThreadAction(ids(), { kind: "markRead" }, { toast: true })}>
            Als gelesen markieren
          </MenuItem>
        ) : (
          <MenuItem icon={EnvelopeIcon} hint="U" onSelect={() => void runThreadAction(ids(), { kind: "markUnread" }, { toast: true })}>
            Als ungelesen markieren
          </MenuItem>
        )}
        <MenuItem
          icon={StarIcon}
          hint="S"
          onSelect={() => void runThreadAction(ids(), { kind: thread?.starred ? "unstar" : "star" }, { toast: true })}
        >
          {thread?.starred ? "Markierung entfernen" : "Markieren"}
        </MenuItem>
        <MenuItem
          icon={WarningCircleIcon}
          onSelect={() => void runThreadAction(ids(), { kind: "setImportant", value: !thread?.important }, { toast: true })}
        >
          {thread?.important ? "Nicht wichtig" : "Als wichtig markieren"}
        </MenuItem>
        <MenuItem icon={ProhibitIcon} onSelect={() => void runThreadAction(ids(), { kind: "spam" })}>
          Als Spam markieren
        </MenuItem>
      </Menu>
    </div>
  );
}

export function LinkHint({ link }: { link: LinkTarget | null }) {
  if (!link) return null;
  const host = link.host ? displayHost(link.host) : null;
  const mismatch = link.mismatch && host;
  return (
    <div
      className={cn(
        "pointer-events-none absolute bottom-4 left-14 z-10 flex h-8 max-w-[calc(100%-112px)] animate-fade items-center gap-2 rounded-pill px-3.5 text-caption shadow-popover",
        mismatch ? "bg-danger-bg text-danger" : "bg-hover text-ink-secondary",
      )}
    >
      {mismatch ? <WarningIcon size={14} className="shrink-0" /> : <LinkSimpleIcon size={14} className="shrink-0" />}
      <span className="truncate">
        {mismatch ? `Achtung: Der Link führt zu ${mismatch}` : link.href.startsWith("mailto:") ? link.href.slice(7) : (host ?? link.href)}
        {!mismatch && host && <span className="text-ink-tertiary"> {link.href.replace(/^https?:\/\/[^/]+/, "").slice(0, 80)}</span>}
      </span>
    </div>
  );
}

function ThreadContent({ threadId, summary }: { threadId: Id; summary: ThreadSummary | undefined }) {
  const { data: messages, isPending, isError, refetch } = useThread(threadId);
  const [expanded, setExpanded] = useState<Set<Id>>(new Set());
  const [hover, setHover] = useState<LinkTarget | null>(null);
  const scroller = useRef<HTMLDivElement>(null);
  const { data: settings } = useSettings();
  const markRead = settings?.general.markReadOnOpen ?? true;
  const marked = useRef<Id | null>(null);

  useEffect(() => {
    if (!messages || marked.current === threadId) return;
    marked.current = threadId;
    setExpanded(new Set(messages.filter((m) => !m.flags.seen).map((m) => m.id)));
    if (markRead && messages.some((m) => !m.flags.seen && !m.flags.draft))
      void runThreadAction([threadId], { kind: "markRead" }, { toast: false });
  }, [threadId, messages, markRead]);

  useEffect(() => {
    setHover(null);
    scroller.current?.scrollTo({ top: 0 });
  }, [threadId]);

  const latest = latestReal(messages);
  const withSummary = messages ? [...messages].reverse().find((m) => !m.flags.draft && m.summary) : undefined;
  const isOpen = (m: MessageDetail) => m.id === latest?.id || expanded.has(m.id);

  return (
    <>
      <Toolbar thread={summary} messages={messages} />
      <div ref={scroller} id="reader-scroll" tabIndex={-1} className="min-h-0 flex-1 overflow-y-auto outline-none">
        {isPending ? (
          <div className="mx-14 mt-5 flex flex-col gap-4" aria-label="Lädt">
            <div className="h-7 w-3/4 rounded-pill bg-raised" />
            <div className="h-4 w-1/2 rounded-pill bg-raised/70" />
            <div className="mt-6 h-32 rounded-card bg-raised/60" />
          </div>
        ) : isError ? (
          <EmptyState icon={TrayIcon} title="Diese Unterhaltung konnte nicht laden">
            <Button className="mt-3" onClick={() => void refetch()}>
              Nochmals versuchen
            </Button>
          </EmptyState>
        ) : (
          <div className="mx-auto max-w-[764px] px-14 pt-3.5 pb-10 select-text">
            <h2 className="text-display-m text-ink-primary">{latest?.subject || summary?.subject || "(Kein Betreff)"}</h2>
            {withSummary?.summary && <p className="mt-2.5 text-body text-ink-secondary">Kurz gesagt: {withSummary.summary}</p>}
            <div className="mt-[22px] flex flex-col gap-3">
              {messages!.map((m) =>
                m.draftId !== null ? (
                  <DraftRow key={m.id} m={m} draftId={m.draftId} />
                ) : isOpen(m) ? (
                  <div key={m.id} className={cn(messages!.length > 1 && m.id !== latest?.id && "mb-6")}>
                    <MessageView m={m} onHover={setHover} />
                  </div>
                ) : (
                  <CollapsedMessage key={m.id} m={m} onExpand={() => setExpanded((s) => new Set(s).add(m.id))} />
                ),
              )}
            </div>
          </div>
        )}
      </div>
      <LinkHint link={hover} />
    </>
  );
}

function DraftPreview({ draftId }: { draftId: Id }) {
  const { data: draft } = useQuery({ queryKey: keys.draft(draftId), queryFn: () => api.draftGet(draftId) });
  const { data: accounts = [] } = useAccounts();
  const takeBack = useMutation({
    mutationFn: () => cancelDraftSend(draftId),
    onSuccess: (restored) => {
      if (!restored) return;
      queryClient.setQueryData(keys.draft(draftId), restored);
      invalidateMail();
      toast("Senden zurückgenommen");
    },
    onError: (err) => toast(errorMessage(err), { tone: "danger" }),
  });
  if (!draft) return <div data-tauri-drag-region className="h-16 shrink-0" />;
  const to = draft.to.map(displayName).join(", ");
  const queued = draft.sendAt !== null;
  return (
    <>
      <div data-tauri-drag-region className="flex h-16 shrink-0 items-center justify-end px-3.5">
        {queued ? (
          <Button variant="soft" disabled={takeBack.isPending} onClick={() => takeBack.mutate()}>Senden zurücknehmen</Button>
        ) : (
          <Button variant="primary" icon={PencilSimpleIcon} onClick={() => void openDraft(draftId)}>Weiter bearbeiten</Button>
        )}
      </div>
      <div className="min-h-0 flex-1 overflow-y-auto">
        <div className="mx-auto max-w-[764px] px-14 pt-3.5 pb-10">
          <h2 className="text-display-m">{draft.subject || "(Kein Betreff)"}</h2>
          <p className="mt-2.5 text-body text-ink-secondary">
            {draft.origin === "mcp" ? "Entwurf über MCP" : "Entwurf"}
            {to ? ` an ${to}` : ", noch ohne Empfänger"} · {accounts.find((a) => a.id === draft.accountId)?.name}
            {draft.sendAt ? ` · wird ${futureTime(draft.sendAt)} gesendet` : ""}
          </p>
          {draft.sendError && <p className="mt-3 text-small text-danger">Senden fehlgeschlagen: {draft.sendError}</p>}
          <div className="mt-[22px] text-body-l text-ink-secondary whitespace-pre-wrap select-text">
            {htmlToText(splitQuote(draft.bodyHtml).body)}
          </div>
        </div>
      </div>
    </>
  );
}

function MultiSelection({ count }: { count: number }) {
  const ids = () => ui.get().selection;
  return (
    <>
      <div data-tauri-drag-region className="h-16 shrink-0" />
      <div className="flex flex-1 flex-col items-center justify-center gap-6 pb-16">
        <div className="text-center">
          <div className="text-display-l tabular">{formatCount(count)}</div>
          <div className="mt-1 text-small text-ink-tertiary">Unterhaltungen ausgewählt</div>
        </div>
        <div className="flex gap-2">
          <Button icon={ArchiveIcon} onClick={() => void runThreadAction(ids(), { kind: "archive" })}>
            Archivieren
          </Button>
          <Button icon={TrashIcon} onClick={() => void runThreadAction(ids(), { kind: "trash" })}>
            Löschen
          </Button>
          <Button icon={EnvelopeOpenIcon} onClick={() => void runThreadAction(ids(), { kind: "markRead" }, { toast: true })}>
            Gelesen
          </Button>
          <Button variant="ghost" onClick={() => ui.set({ selection: [] })}>
            Aufheben
          </Button>
        </div>
      </div>
    </>
  );
}

export function Reader() {
  const openThreadId = useUi((s) => s.openThreadId);
  const selection = useUi((s) => s.selection);
  const view = useUi((s) => s.view);
  const filter = useUi((s) => s.filter);
  // Subscribing to the list keeps flags (star, unread) in the toolbar current.
  const { data } = useThreads(view, filter);
  const summary =
    openThreadId === null
      ? undefined
      : (data?.pages.flatMap((p) => p.threads).find((t) => t.id === openThreadId) ?? findCachedThread(openThreadId));

  let content;
  if (selection.length > 1) content = <MultiSelection count={selection.length} />;
  else if (openThreadId === null)
    content = (
      <>
        <Toolbar thread={undefined} messages={undefined} />
        <EmptyState icon={TrayIcon} title="Keine Unterhaltung offen">
          Wähle links eine Mail oder bewege dich mit J und K.
        </EmptyState>
      </>
    );
  else if (summary?.isDraft && summary.draftId !== null) content = <DraftPreview draftId={summary.draftId} />;
  else content = <ThreadContent threadId={openThreadId} summary={summary} />;

  return (
    <section className="relative flex min-w-0 flex-1 flex-col overflow-hidden rounded-pane bg-pane" aria-label="Lesebereich">
      {content}
    </section>
  );
}
