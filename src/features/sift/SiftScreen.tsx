import {
  ArchiveIcon,
  ArrowLeftIcon,
  ArrowUUpLeftIcon,
  CheckIcon,
  ClockIcon,
  FolderSimpleIcon,
  HandPalmIcon,
  ProhibitIcon,
  StarIcon,
  TrashIcon,
  TrayIcon,
  WarningOctagonIcon,
  type Icon,
} from "@phosphor-icons/react";
import { useEffect, useMemo, useRef, useState } from "react";
import { SenderAvatar } from "../../components/Avatar";
import { Button, cn, Dot, Kbd, LoadError, Spinner } from "../../components/ui";
import { aiAccessIssue } from "../../lib/aiAccess";
import { api, type Folder, type Id, type SiftDecision } from "../../lib/api";
import { displayName, formatCount, fullDate, listDate, plural } from "../../lib/format";
import { keys, queryClient, useAccounts, useFolders, useSettings } from "../../lib/query";
import { openSettings, ui, useUi } from "../../lib/store";
import { openReplyCompose } from "../compose/openCompose";
import { latestReal } from "../mail/Reader";
import { isTypingTarget } from "../shell/Shell";
import {
  accountOf,
  commandForKey,
  decisionDone,
  decisionLabel,
  historyDetails,
  historyLead,
  SECTIONS,
  sectionLabel,
  SOURCE_LABEL,
  suggestionFor,
  unavailable,
  wantsAi,
  type Command,
  type DecisionKind,
  type OpenCard,
  type Part,
} from "./model";
import { ConfirmAll, FolderPicker, SnoozePicker } from "./Pickers";
import { Preview } from "./Preview";
import { useSiftSession, type BulkPlan, type DecisionRecord } from "./session";

type Picker = { kind: "folder"; future: boolean } | { kind: "snooze" } | { kind: "confirm"; plan: BulkPlan } | null;

const SELECT = "h-9 w-full min-w-0 rounded-control bg-raised px-2.5 text-small text-ink-primary focus-visible:outline-2";

export function SiftScreen() {
  const accountId = useUi((s) => s.siftAccount);
  return <SiftSession key={accountId ?? "all"} accountId={accountId} />;
}

function leave() {
  ui.set({ screen: "mail" });
}

async function replyTo(card: OpenCard) {
  const id = card.open[0].thread.id;
  const messages = await queryClient.fetchQuery({ queryKey: keys.thread(id), queryFn: () => api.threadGet(id) });
  const latest = latestReal(messages);
  if (latest) await openReplyCompose("reply", latest.id);
}

function SiftSession({ accountId }: { accountId: Id | null }) {
  const { data: settings } = useSettings();
  const { data: folders = [] } = useFolders();
  const { data: accounts = [] } = useAccounts();
  const aiIssue = settings ? aiAccessIssue(settings.ai) : null;
  const aiOn = !!settings?.ai.enabled && aiIssue === null;
  const session = useSiftSession(accountId, aiOn);
  const [preview, setPreview] = useState(false);
  const [picker, setPicker] = useState<Picker>(null);
  const shift = useShiftHeld();
  const { focus } = session;

  const run = (command: Command) => {
    if (command.kind === "leave") return preview ? setPreview(false) : leave();
    if (command.kind === "undo") return session.undo();
    if (command.kind === "section") {
      const section = SECTIONS[command.index]?.value;
      if (section) session.jumpTo(section);
      return;
    }
    if (command.kind === "acceptAll") {
      const section = focus?.section;
      if (section) setPicker({ kind: "confirm", plan: session.plan(section) });
      return;
    }
    if (!focus) return;
    switch (command.kind) {
      case "next":
        return session.go(1);
      case "previous":
        return session.go(-1);
      case "preview":
        return setPreview((open) => !open);
      case "reply":
        return void replyTo(focus);
      case "accept": {
        const suggestion = suggestionFor(focus, session.assessments);
        if (!unavailable(focus, suggestion.decision.kind)) session.decide(focus, suggestion.decision, false);
        return;
      }
      case "pickFolder":
        if (!unavailable(focus, "move")) setPicker({ kind: "folder", future: command.future });
        return;
      case "pickSnooze":
        return setPicker({ kind: "snooze" });
      case "decide":
        if (!unavailable(focus, command.decision, command.future))
          session.decide(focus, { kind: command.decision } as SiftDecision, command.future);
        return;
    }
  };
  const runRef = useRef(run);
  runRef.current = run;

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.defaultPrevented || e.isComposing) return;
      const s = ui.get();
      if (s.screen !== "sift" || s.compose || s.paletteOpen || s.passwordFor !== null || isTypingTarget(e.target)) return;
      if (document.querySelector('[role="menu"], [role="dialog"]')) return;
      const command = commandForKey(e);
      if (!command) return;
      e.preventDefault();
      runRef.current(command);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  const moveTargets = useMemo(() => {
    const account = focus ? accountOf(focus) : null;
    return folders.filter((f) => f.accountId === account && (f.role === "custom" || f.role === "archive"));
  }, [focus, folders]);

  const multiAccount = accountId === null && accounts.length > 1;
  const accountName = (id: Id) => accounts.find((a) => a.id === id)?.name;
  const loaded = session.query.data !== undefined;
  const finished = loaded && session.open.length === 0;

  return (
    <div className="flex h-full gap-2 bg-window p-2">
      <div data-tauri-drag-region className="fixed inset-x-0 top-0 z-20 h-2" />
      <div data-tauri-drag-region className="fixed top-0 left-0 z-20 h-[48px] w-[248px]" />
      <Rail
        session={session}
        accountId={accountId}
        accounts={accounts}
        aiOn={aiOn}
        aiIssue={aiIssue ?? (settings && !settings.ai.enabled ? "Die KI ist ausgeschaltet." : null)}
      />
      <main aria-label="Sichten" className="@container flex min-w-0 flex-1 flex-col overflow-hidden rounded-pane bg-pane">
        <div data-tauri-drag-region className="flex h-14 shrink-0 items-center gap-3 pr-6 pl-8">
          <div className="min-w-0 flex-1">
            <LastDecision record={session.records.at(-1)} folders={folders} onUndo={session.undo} />
          </div>
          {focus && !finished && (
            <p data-tauri-drag-region className="flex shrink-0 items-center gap-1.5 text-caption text-ink-tertiary @max-[1000px]:hidden">
              <Kbd>⇧</Kbd> auch künftig <span className="px-1">·</span> <Kbd>Leertaste</Kbd> Vorschau <span className="px-1">·</span>{" "}
              <Kbd>⇧↵</Kbd> alle Vorschläge
            </p>
          )}
        </div>
        <div className="min-h-0 flex-1 overflow-y-auto px-8 pb-6">
          {session.query.isPending ? (
            <StageSkeleton />
          ) : session.query.isError ? (
            <LoadError className="mt-16" what="Sichten" error={session.query.error} onRetry={() => void session.query.refetch()} />
          ) : finished ? (
            <Done records={session.records} total={session.counts.total} />
          ) : focus ? (
            <>
              <CardView
                card={focus}
                session={session}
                folders={folders}
                accountName={multiAccount ? accountName : undefined}
              />
              <UpNext session={session} folders={folders} />
            </>
          ) : null}
        </div>
        {focus && !finished && (
          <ActionBar card={focus} shift={shift} run={run} />
        )}
      </main>
      {preview && focus && <Preview threadId={focus.open[0].thread.id} onClose={() => setPreview(false)} />}

      {picker?.kind === "folder" && focus && (
        <FolderPicker
          folders={moveTargets}
          future={picker.future}
          onClose={() => setPicker(null)}
          onPick={(folder) => {
            setPicker(null);
            session.decide(focus, { kind: "move", folderId: folder.id }, picker.future);
          }}
        />
      )}
      {picker?.kind === "snooze" && focus && (
        <SnoozePicker
          onClose={() => setPicker(null)}
          onPick={(until) => {
            setPicker(null);
            session.decide(focus, { kind: "snooze", until }, false);
          }}
        />
      )}
      {picker?.kind === "confirm" && (
        <ConfirmAll
          plan={picker.plan}
          folders={folders}
          onClose={() => setPicker(null)}
          onConfirm={() => {
            setPicker(null);
            session.acceptPlan(picker.plan);
          }}
        />
      )}
    </div>
  );
}

type Session = ReturnType<typeof useSiftSession>;

function useShiftHeld() {
  const [held, setHeld] = useState(false);
  useEffect(() => {
    const on = (e: KeyboardEvent) => setHeld(e.shiftKey);
    const off = () => setHeld(false);
    window.addEventListener("keydown", on);
    window.addEventListener("keyup", on);
    window.addEventListener("blur", off);
    return () => {
      window.removeEventListener("keydown", on);
      window.removeEventListener("keyup", on);
      window.removeEventListener("blur", off);
    };
  }, []);
  return held;
}

// ---------- Rail ----------

function Rail({
  session,
  accountId,
  accounts,
  aiOn,
  aiIssue,
}: {
  session: Session;
  accountId: Id | null;
  accounts: { id: Id; name: string }[];
  aiOn: boolean;
  aiIssue: string | null;
}) {
  const { counts, focus } = session;
  const progress = counts.total ? counts.done / counts.total : 0;
  return (
    <nav aria-label="Abschnitte" className="flex w-[240px] shrink-0 flex-col px-2 pt-[38px] pb-2">
      <button
        type="button"
        onClick={leave}
        className="flex h-8 items-center gap-2.5 rounded-control px-3 text-small text-ink-secondary transition-colors hover:bg-raised hover:text-ink-primary"
      >
        <ArrowLeftIcon size={15} />
        <span className="flex-1 text-left">Posteingang</span>
        <Kbd>esc</Kbd>
      </button>

      <div className="mt-7 px-3">
        <div className="text-display-l tabular" aria-live="polite">
          {session.query.data ? formatCount(counts.remaining) : "–"}
        </div>
        <div className="mt-0.5 text-small text-ink-tertiary">{counts.remaining === 1 ? "Mail offen" : "Mails offen"}</div>
        <div
          className="mt-4 h-1 overflow-hidden rounded-pill bg-raised"
          role="progressbar"
          aria-label="Gesichtet"
          aria-valuemin={0}
          aria-valuemax={counts.total}
          aria-valuenow={counts.done}
        >
          <div className="h-full origin-left rounded-pill bg-ink-secondary motion-safe:transition-transform" style={{ transform: `scaleX(${progress})` }} />
        </div>
        <div className="mt-2 text-caption text-ink-tertiary tabular">{formatCount(counts.done)} gesichtet</div>
      </div>

      <ul className="mt-7 flex flex-col gap-0.5">
        {SECTIONS.map((section, index) => {
          const entry = counts.bySection.get(section.value)!;
          const active = focus?.section === section.value;
          const empty = entry.threads === 0;
          return (
            <li key={section.value}>
              <button
                type="button"
                disabled={empty}
                aria-current={active ? "step" : undefined}
                title={`${section.hint} (${index + 1})`}
                onClick={() => session.jumpTo(section.value)}
                className={cn(
                  "flex h-8 w-full items-center gap-2.5 rounded-control px-3 text-small transition-colors",
                  active ? "bg-raised font-medium text-ink-primary" : "text-ink-secondary hover:bg-raised",
                  empty && "text-ink-tertiary",
                )}
              >
                <span className="flex-1 truncate text-left">{section.label}</span>
                {empty ? (
                  <CheckIcon size={14} aria-label="erledigt" className="text-ink-tertiary" />
                ) : (
                  <span className="text-ink-tertiary tabular">{formatCount(entry.threads)}</span>
                )}
              </button>
            </li>
          );
        })}
      </ul>

      <div className="mt-auto flex flex-col gap-3 px-1">
        {accounts.length > 1 && (
          <select
            aria-label="Posteingang"
            className={SELECT}
            value={accountId ?? "all"}
            onChange={(e) => ui.set({ siftAccount: e.target.value === "all" ? null : Number(e.target.value) })}
          >
            <option value="all">Alle Posteingänge</option>
            {accounts.map((a) => (
              <option key={a.id} value={a.id}>
                {a.name}
              </option>
            ))}
          </select>
        )}
        <AiStatus session={session} aiOn={aiOn} aiIssue={aiIssue} />
      </div>
    </nav>
  );
}

function AiStatus({ session, aiOn, aiIssue }: { session: Session; aiOn: boolean; aiIssue: string | null }) {
  if (!aiOn) {
    return (
      <p className="px-2 text-caption text-ink-tertiary">
        Vorschläge aus deinem Verlauf. Für unklare Mails fehlt die KI{aiIssue ? `: ${aiIssue}` : "."}{" "}
        <button type="button" className="text-ink-secondary underline-offset-2 hover:underline" onClick={() => openSettings("ai")}>
          KI-Einstellungen öffnen
        </button>
      </p>
    );
  }
  if (session.aiError) return <p className="px-2 text-caption text-ink-tertiary">Die KI ist gerade nicht erreichbar: {session.aiError}</p>;
  return (
    <p className="flex items-center gap-2 px-2 text-caption text-ink-tertiary" aria-live="polite">
      {session.assessing && <Spinner size={12} />}
      {session.assessing ? "Die KI liest unklare Mails voraus …" : "Die KI hilft bei unklaren Mails."}
    </p>
  );
}

// ---------- Stage ----------

function Sentence({ parts }: { parts: Part[] }) {
  return (
    <>
      {parts.map((part, i) =>
        typeof part === "string" ? (
          <span key={i}>{part}</span>
        ) : (
          <span key={i} className="text-ink-primary">
            {part.strong}
          </span>
        ),
      )}
    </>
  );
}

function CardView({
  card,
  session,
  folders,
  accountName,
}: {
  card: OpenCard;
  session: Session;
  folders: Folder[];
  accountName?: (id: Id) => string | undefined;
}) {
  const suggestion = suggestionFor(card, session.assessments);
  const thinking = session.assessing && wantsAi(card) && !session.assessments.has(card.open[0].thread.id);
  const inSection = session.open.filter((c) => c.section === card.section);
  const position = inSection.findIndex((c) => c.key === card.key) + 1;
  const single = card.open.length === 1 || card.section === "person" || card.section === "newSender";
  const newest = card.open[0].thread;
  const unread = card.open.filter((t) => t.thread.unread).length;
  const accountsOfCard = [...new Set(card.open.map((t) => t.thread.accountId))];
  const accountText = accountName ? accountsOfCard.map(accountName).filter(Boolean).join(", ") : "";
  const details = historyDetails(card, folders);
  const blocked = unavailable(card, suggestion.decision.kind);

  return (
    <article key={card.key} aria-label={displayName(card.sender)} className="mx-auto w-full max-w-[760px] pt-4 motion-safe:animate-rise">
      <p className="text-caption text-ink-tertiary">
        {sectionLabel(card.section)} · {formatCount(position)} von {formatCount(inSection.length)}
      </p>
      <header className="mt-3 flex items-center gap-4">
        <SenderAvatar name={card.sender.name} email={card.sender.email} logoDomain={card.logoDomain} size={single ? 48 : 56} />
        <div className="min-w-0 flex-1">
          <h2 className={cn("truncate", single ? "text-title" : "text-display-m")}>{displayName(card.sender)}</h2>
          <p className="mt-0.5 truncate text-small text-ink-tertiary">
            {card.sender.email}
            {accountText && ` · ${accountText}`}
          </p>
        </div>
        {single ? (
          <span className="shrink-0 self-start pt-1 text-caption text-ink-tertiary">{fullDate(newest.date)}</span>
        ) : (
          <div className="shrink-0 text-right">
            <div className="text-display-l tabular">{formatCount(card.open.length)}</div>
            <div className="text-caption text-ink-tertiary">
              Mails{unread ? ` · ${formatCount(unread)} ungelesen` : ""}
            </div>
          </div>
        )}
      </header>

      {single && (
        <div className="mt-7">
          <h3 className="text-display-m">{newest.subject || "(Kein Betreff)"}</h3>
          {newest.snippet && <p className="mt-3 line-clamp-4 text-body-l text-ink-secondary">{newest.snippet}</p>}
          {card.open.length > 1 && (
            <p className="mt-2 text-small text-ink-tertiary">und {plural(card.open.length - 1, "weitere Mail", "weitere Mails")}</p>
          )}
        </div>
      )}

      <div className={single ? "mt-6" : "mt-8"}>
        <p className={cn(single ? "text-body-l" : "text-title", "text-ink-secondary")}>
          <Sentence parts={historyLead(card)} />
        </p>
        {details.length > 0 && <p className="mt-1.5 text-small text-ink-tertiary">{details.join(" · ")}</p>}
      </div>

      <section aria-label="Vorschlag" className="mt-6 flex items-center gap-4 rounded-card bg-raised py-4 pr-4 pl-5">
        <div className="min-w-0 flex-1">
          <p className="flex items-center gap-2 text-caption text-ink-tertiary">
            {thinking && <Spinner size={12} />}
            {thinking ? "Die KI liest diese Mail …" : `${SOURCE_LABEL[suggestion.source]}${suggestion.sure ? "" : " · unsicher"}`}
          </p>
          <p className={cn("mt-0.5 text-title", !suggestion.sure && "text-ink-secondary")}>{decisionLabel(suggestion.decision, folders)}</p>
          <p className="mt-0.5 text-small text-ink-secondary">{blocked ?? suggestion.reason}</p>
        </div>
        <Button
          variant={suggestion.sure ? "primary" : "soft"}
          disabled={!!blocked}
          hint="↵"
          onClick={() => session.decide(card, suggestion.decision, false)}
        >
          Übernehmen
        </Button>
      </section>

      {!single && (
        <ul aria-label="Mails" className="mt-6 flex flex-col">
          {card.open.slice(0, 5).map(({ thread }) => (
            <li key={thread.id} className="flex h-9 items-center gap-3 text-small">
              <span className="flex w-2 justify-center">{thread.unread && <Dot tone="ink" />}</span>
              <span className={cn("min-w-0 flex-1 truncate", thread.unread ? "text-ink-primary" : "text-ink-secondary")}>
                {thread.subject || "(Kein Betreff)"}
              </span>
              <span className="shrink-0 text-caption text-ink-tertiary">{listDate(thread.date)}</span>
            </li>
          ))}
          {card.open.length > 5 && (
            <li className="flex h-9 items-center gap-3 pl-5 text-small text-ink-tertiary">
              und {plural(card.open.length - 5, "weitere Mail", "weitere Mails")}
            </li>
          )}
        </ul>
      )}
    </article>
  );
}

function UpNext({ session, folders }: { session: Session; folders: Folder[] }) {
  const next = session.open.slice(session.focusIndex + 1, session.focusIndex + 5);
  if (!next.length) return null;
  return (
    <section aria-label="Danach" className="mx-auto mt-10 w-full max-w-[760px]">
      <h3 className="px-3 text-caption text-ink-tertiary">Danach</h3>
      <ul className="mt-1.5 flex flex-col">
        {next.map((card) => {
          const suggestion = suggestionFor(card, session.assessments);
          return (
            <li key={card.key}>
              <button
                type="button"
                onClick={() => session.setFocusKey(card.key)}
                className="flex h-11 w-full items-center gap-3 rounded-row px-3 text-left transition-colors hover:bg-raised"
              >
                <SenderAvatar name={card.sender.name} email={card.sender.email} logoDomain={card.logoDomain} size={26} />
                <span className="min-w-0 flex-1 truncate text-small">
                  {displayName(card.sender)}
                  {card.open.length > 1 && <span className="text-ink-tertiary"> · {formatCount(card.open.length)}</span>}
                </span>
                <span className="shrink-0 truncate text-caption text-ink-tertiary">{decisionLabel(suggestion.decision, folders)}</span>
              </button>
            </li>
          );
        })}
      </ul>
    </section>
  );
}

function LastDecision({ record, folders, onUndo }: { record: DecisionRecord | undefined; folders: Folder[]; onUndo: () => void }) {
  if (!record) return <span data-tauri-drag-region className="text-caption text-ink-tertiary">Entscheide mit einer Taste. Z nimmt zurück.</span>;
  const first = record.cards[0];
  const text = record.decision
    ? `${displayName(first.sender)}: ${decisionDone(record.decision, record.threads, folders, record.future)}`
    : `${plural(record.cards.length, "Karte", "Karten")} in «${sectionLabel(first.section)}» übernommen, ${plural(record.threads, "Mail", "Mails")}`;
  return (
    <div className="flex min-w-0 items-center gap-2 motion-safe:animate-fade" aria-live="polite">
      <CheckIcon size={14} className="shrink-0 text-ink-tertiary" />
      <span className="truncate text-small text-ink-secondary">{text}</span>
      <Button size="sm" variant="ghost" icon={ArrowUUpLeftIcon} hint="Z" onClick={onUndo}>
        Rückgängig
      </Button>
    </div>
  );
}

function StageSkeleton() {
  return (
    <div aria-label="Lädt" className="mx-auto w-full max-w-[760px] pt-8">
      <div className="flex items-center gap-4">
        <div className="size-14 rounded-[11px] bg-raised" />
        <div className="flex flex-1 flex-col gap-2">
          <div className="h-6 w-1/3 rounded-pill bg-raised" />
          <div className="h-3 w-1/4 rounded-pill bg-raised/70" />
        </div>
      </div>
      <div className="mt-8 h-5 w-3/4 rounded-pill bg-raised/70" />
      <div className="mt-6 h-[92px] rounded-card bg-raised/60" />
    </div>
  );
}

function Done({ records, total }: { records: DecisionRecord[]; total: number }) {
  const sum = (kind: DecisionKind) => records.reduce((n, r) => n + (r.kinds[kind] ?? 0), 0);
  const unsubscribed = records.reduce((n, r) => n + r.unsubscribed, 0);
  const rules = records.reduce((n, r) => n + r.rules, 0);
  const facts = [
    sum("trash") + sum("unsubscribe") + sum("block") ? `${formatCount(sum("trash") + sum("unsubscribe") + sum("block"))} gelöscht` : "",
    sum("archive") + sum("move") ? `${formatCount(sum("archive") + sum("move"))} abgelegt` : "",
    unsubscribed ? `${plural(unsubscribed, "Absender", "Absender")} abbestellt` : "",
    sum("spam") ? `${formatCount(sum("spam"))} als Spam` : "",
    sum("important") ? `${formatCount(sum("important"))} als wichtig markiert` : "",
    rules ? `${plural(rules, "Regel", "Regeln")} für künftige Mails` : "",
  ].filter(Boolean);
  return (
    <div className="flex h-full min-h-[420px] flex-col items-center justify-center text-center">
      <p className="text-display-xl">{records.length ? "Alles gesichtet." : "Nichts zu sichten."}</p>
      <p className="mt-4 max-w-[520px] text-title text-ink-secondary">
        {records.length
          ? facts.length
            ? `${plural(total, "Mail", "Mails")}: ${facts.join(", ")}.`
            : `${plural(total, "Mail", "Mails")} durchgesehen.`
          : "Im Posteingang wartet keine Mail auf eine Entscheidung."}
      </p>
      <Button className="mt-9" variant="primary" hint="esc" onClick={leave}>
        Zum Posteingang
      </Button>
    </div>
  );
}

// ---------- Actions ----------

interface Action {
  key: string;
  label: string;
  shiftLabel?: string;
  icon: Icon;
  decision: DecisionKind;
  command: Command;
}

const GROUPS: Action[][] = [
  [
    { key: "L", label: "Lassen", icon: TrayIcon, decision: "keep", command: { kind: "decide", decision: "keep", future: false } },
    { key: "W", label: "Wichtig", shiftLabel: "Immer wichtig", icon: StarIcon, decision: "important", command: { kind: "decide", decision: "important", future: false } },
    { key: "S", label: "Später", icon: ClockIcon, decision: "snooze", command: { kind: "pickSnooze" } },
  ],
  [
    { key: "E", label: "Archivieren", shiftLabel: "Immer archivieren", icon: ArchiveIcon, decision: "archive", command: { kind: "decide", decision: "archive", future: false } },
    { key: "M", label: "Verschieben", shiftLabel: "Immer verschieben", icon: FolderSimpleIcon, decision: "move", command: { kind: "pickFolder", future: false } },
    { key: "⌫", label: "Löschen", icon: TrashIcon, decision: "trash", command: { kind: "decide", decision: "trash", future: false } },
  ],
  [
    { key: "U", label: "Abbestellen", icon: HandPalmIcon, decision: "unsubscribe", command: { kind: "decide", decision: "unsubscribe", future: false } },
    { key: "B", label: "Blockieren", icon: ProhibitIcon, decision: "block", command: { kind: "decide", decision: "block", future: false } },
    { key: "!", label: "Spam", icon: WarningOctagonIcon, decision: "spam", command: { kind: "decide", decision: "spam", future: false } },
  ],
];

function withFuture(command: Command, future: boolean): Command {
  if (command.kind === "decide") return { ...command, future };
  if (command.kind === "pickFolder") return { ...command, future };
  return command;
}

function ActionBar({ card, shift, run }: { card: OpenCard; shift: boolean; run: (command: Command) => void }) {
  return (
    <footer role="toolbar" aria-label="Entscheiden" className="flex shrink-0 flex-wrap items-center justify-center gap-x-4 gap-y-2 px-6 pt-3 pb-5 @max-[1100px]:gap-x-3 @max-[820px]:gap-x-2">
      {GROUPS.map((group, i) => (
        <div key={i} className="flex gap-1">
          {group.map((action) => {
            const future = shift && !!action.shiftLabel;
            const why = unavailable(card, action.decision, future);
            return (
              <Button
                key={action.key}
                size="sm"
                variant={future ? "soft" : "secondary"}
                hint={future ? `⇧${action.key}` : action.key}
                disabled={!!why}
                title={why ?? (future ? action.shiftLabel : action.label)}
                onClick={(e) => run(withFuture(action.command, e.shiftKey && !!action.shiftLabel))}
              >
                {/* Wide: icon and label. Medium: label only. Narrow: icon only. */}
                <action.icon size={16} className="hidden shrink-0 @min-[1100px]:inline @max-[820px]:inline" />
                <span className="@max-[820px]:sr-only">{future ? action.shiftLabel : action.label}</span>
              </Button>
            );
          })}
        </div>
      ))}
    </footer>
  );
}
