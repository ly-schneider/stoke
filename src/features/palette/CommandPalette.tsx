import {
  CardsThreeIcon,
  AddressBookIcon,
  ArchiveIcon,
  ArrowBendUpLeftIcon,
  ArrowClockwiseIcon,
  ClockIcon,
  CpuIcon,
  EnvelopeSimpleIcon,
  GearSixIcon,
  LightningIcon,
  MagnifyingGlassIcon,
  NotePencilIcon,
  PaperPlaneTiltIcon,
  PencilSimpleIcon,
  StackIcon,
  StarIcon,
  TrashIcon,
  UserIcon,
  type Icon,
} from "@phosphor-icons/react";
import { useQuery } from "@tanstack/react-query";
import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { SenderAvatar } from "../../components/Avatar";
import { Modal } from "../../components/Overlay";
import { cn, Kbd } from "../../components/ui";
import { api, inTauri, type Contact, type ThreadSummary } from "../../lib/api";
import type { MockApi } from "../../lib/api/mock";
import { displayName, listDate } from "../../lib/format";
import { actionTargets, runThreadAction } from "../../lib/mailActions";
import { useAccounts } from "../../lib/query";
import { openScreen, openSettings, openSift, openView, ui } from "../../lib/store";
import { openDraft, openNewCompose } from "../compose/openCompose";
import { replyToOpen } from "../mail/hotkeys";
import { siftAccountFor } from "../sift/entry";

interface Entry {
  id: string;
  section: "Befehle" | "Unterhaltungen" | "Kontakte";
  label: string;
  sub?: string;
  icon?: Icon;
  leading?: ReactNode;
  hint?: string;
  run: () => void;
}

function useDebounced<T>(value: T, ms: number) {
  const [v, setV] = useState(value);
  useEffect(() => {
    const t = setTimeout(() => setV(value), ms);
    return () => clearTimeout(t);
  }, [value, ms]);
  return v;
}

function matches(label: string, q: string) {
  const l = label.toLowerCase();
  return q
    .toLowerCase()
    .split(/\s+/)
    .filter(Boolean)
    .every((tok) => l.includes(tok));
}

function commands(): Entry[] {
  const close = () => ui.set({ paletteOpen: false });
  const go = (fn: () => void) => () => {
    close();
    fn();
  };
  const hasThread = ui.get().screen === "mail" && actionTargets().length > 0;
  const list: Entry[] = [
    { id: "new", section: "Befehle", label: "Neue Nachricht", icon: NotePencilIcon, hint: "N", run: go(() => void openNewCompose()) },
    {
      id: "sift",
      section: "Befehle",
      label: "Posteingang sichten",
      icon: CardsThreeIcon,
      hint: "⌘⇧S",
      run: go(() => openSift(siftAccountFor(ui.get().view))),
    },
    {
      id: "inbox",
      section: "Befehle",
      label: "Alle Posteingänge",
      icon: StackIcon,
      run: go(() => openView({ kind: "unified", role: "inbox" })),
    },
    { id: "starred", section: "Befehle", label: "Markiert", icon: StarIcon, run: go(() => openView({ kind: "unified", role: "starred" })) },
    {
      id: "snoozed",
      section: "Befehle",
      label: "Später",
      icon: ClockIcon,
      run: go(() => openView({ kind: "unified", role: "snoozed" })),
    },
    {
      id: "drafts",
      section: "Befehle",
      label: "Entwürfe",
      icon: PencilSimpleIcon,
      run: go(() => openView({ kind: "unified", role: "drafts" })),
    },
    {
      id: "sent",
      section: "Befehle",
      label: "Gesendet",
      icon: PaperPlaneTiltIcon,
      run: go(() => openView({ kind: "unified", role: "sent" })),
    },
    {
      id: "archive-view",
      section: "Befehle",
      label: "Archiv",
      icon: ArchiveIcon,
      run: go(() => openView({ kind: "unified", role: "archive" })),
    },
    { id: "contacts", section: "Befehle", label: "Kontakte", icon: AddressBookIcon, run: go(() => openScreen("contacts")) },
    { id: "settings", section: "Befehle", label: "Einstellungen", icon: GearSixIcon, hint: "⌘ ,", run: go(() => openScreen("settings")) },
    { id: "ai", section: "Befehle", label: "KI", icon: CpuIcon, run: go(() => openSettings("ai")) },
    { id: "rules", section: "Befehle", label: "Regeln", icon: LightningIcon, run: go(() => openSettings("rules")) },
    { id: "accounts", section: "Befehle", label: "Konten", icon: UserIcon, run: go(() => openSettings("accounts")) },
    { id: "sync", section: "Befehle", label: "Jetzt abrufen", icon: ArrowClockwiseIcon, run: go(() => void api.syncNow(null)) },
  ];
  if (hasThread) {
    list.splice(
      1,
      0,
      {
        id: "archive",
        section: "Befehle",
        label: "Archivieren",
        icon: ArchiveIcon,
        hint: "E",
        run: go(() => void runThreadAction(actionTargets(), { kind: "archive" })),
      },
      {
        id: "trash",
        section: "Befehle",
        label: "Löschen",
        icon: TrashIcon,
        hint: "⌫",
        run: go(() => void runThreadAction(actionTargets(), { kind: "trash" })),
      },
      {
        id: "reply",
        section: "Befehle",
        label: "Antworten",
        icon: ArrowBendUpLeftIcon,
        hint: "R",
        run: go(() => void replyToOpen("reply")),
      },
    );
  }
  if (!inTauri && import.meta.env.DEV) {
    const mock = () => (window as unknown as { __stokeMock?: MockApi }).__stokeMock;
    const states: [string, string, () => void][] = [
      ["mock-incoming", "Testmail empfangen", () => mock()?.simulateIncoming()],
      [
        "mock-fail",
        "Nächste Aktion scheitert auf dem Server",
        () => mock()?.failNextAction("Verschieben auf dem Server fehlgeschlagen: Ordner gesperrt."),
      ],
      ["mock-password", "Wanderlog verliert das Passwort", () => mock()?.setAccountState(2, { kind: "needsPassword" })],
      ["mock-offline", "Tramhaus geht offline", () => mock()?.setAccountState(4, { kind: "offline" })],
      [
        "mock-error",
        "Ruderclub meldet einen Fehler",
        () => mock()?.setAccountState(5, { kind: "error", message: "Der Server antwortet nicht." }),
      ],
      ["mock-ok", "Alle Konten wieder verbunden", () => [1, 2, 3, 4, 5].forEach((id) => mock()?.setAccountState(id, { kind: "ok" }))],
    ];
    for (const [id, label, run] of states)
      list.push({ id, section: "Befehle", label, sub: "Nur im Mock", icon: EnvelopeSimpleIcon, run: go(run) });
  }
  return list;
}

export function CommandPalette() {
  const [query, setQuery] = useState("");
  const [active, setActive] = useState(0);
  const q = useDebounced(query.trim(), 120);
  const { data: accounts = [] } = useAccounts();
  const list = useRef<HTMLDivElement>(null);

  const threads = useQuery({
    queryKey: ["search", q],
    queryFn: () => api.search(q, 12),
    enabled: q.length >= 2,
    placeholderData: (prev) => prev,
  });
  const contacts = useQuery({
    queryKey: ["contacts", "all", q],
    queryFn: () => api.contactsList("all", q),
    enabled: q.length >= 2,
    placeholderData: (prev) => prev,
  });

  const entries = useMemo(() => {
    const close = () => ui.set({ paletteOpen: false });
    const cmds = commands().filter((c) => !query.trim() || matches(c.label, query.trim()));
    const threadEntries: Entry[] =
      q.length >= 2
        ? (threads.data ?? []).map((t: ThreadSummary) => ({
            id: `t-${t.id}`,
            section: "Unterhaltungen",
            label: t.subject || "(Kein Betreff)",
            sub: `${displayName(t.sender)} · ${accounts.find((a) => a.id === t.accountId)?.name ?? ""}`,
            leading: <SenderAvatar name={t.sender.name} email={t.sender.email} logoDomain={t.logoDomain} size={28} />,
            hint: listDate(t.date),
            run: () => {
              close();
              if (t.isDraft && t.draftId !== null) void openDraft(t.draftId);
              else ui.set({ screen: "mail", openThreadId: t.id, selection: [] });
            },
          }))
        : [];
    const contactEntries: Entry[] =
      q.length >= 2
        ? (contacts.data ?? []).slice(0, 4).map((c: Contact) => ({
            id: `c-${c.id}`,
            section: "Kontakte",
            label: c.name,
            sub: c.email,
            leading: <SenderAvatar name={c.name} email={c.email} logoDomain={c.logoDomain} size={28} />,
            run: () => {
              close();
              ui.set({ screen: "contacts", contactId: c.id, contactFilter: "all", contactQuery: "" });
            },
          }))
        : [];
    return q.length >= 2 ? [...threadEntries, ...contactEntries, ...cmds.slice(0, 4)] : cmds;
  }, [query, q, threads.data, contacts.data, accounts]);

  useEffect(() => setActive(0), [q]);
  useEffect(() => {
    list.current?.querySelector(`[data-index="${active}"]`)?.scrollIntoView({ block: "nearest" });
  }, [active]);

  let lastSection = "";
  return (
    <Modal
      position="top"
      onClose={() => ui.set({ paletteOpen: false })}
      className="w-[640px] overflow-hidden rounded-[22px] bg-raised"
      labelledBy="palette-input"
    >
      <div className="flex h-14 items-center gap-3 px-5">
        <MagnifyingGlassIcon size={18} className="text-ink-tertiary" />
        <input
          id="palette-input"
          autoFocus
          aria-label="Suchen oder Befehl eingeben"
          placeholder="Mails, Kontakte oder Befehle"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "ArrowDown") {
              e.preventDefault();
              setActive((a) => Math.min(entries.length - 1, a + 1));
            } else if (e.key === "ArrowUp") {
              e.preventDefault();
              setActive((a) => Math.max(0, a - 1));
            } else if (e.key === "Enter") {
              e.preventDefault();
              entries[active]?.run();
            }
          }}
          className="h-full flex-1 bg-transparent text-body-l text-ink-primary outline-none"
        />
        <Kbd>Esc</Kbd>
      </div>
      <div ref={list} role="listbox" className="max-h-[440px] overflow-y-auto px-2 pb-2">
        {entries.length === 0 && (
          <div className="px-3 py-6 text-center text-small text-ink-tertiary">
            {threads.isError
              ? `Suche nicht möglich: ${threads.error.message}`
              : threads.isFetching
                ? "Sucht …"
                : `Nichts gefunden für «${query.trim()}».`}
          </div>
        )}
        {entries.map((e, i) => {
          const header = e.section !== lastSection ? e.section : null;
          lastSection = e.section;
          return (
            <div key={e.id}>
              {header && <div className="px-3 pt-3 pb-1.5 text-caption font-normal text-ink-tertiary">{header}</div>}
              <button
                type="button"
                role="option"
                aria-selected={i === active}
                data-index={i}
                onMouseMove={() => setActive(i)}
                onClick={() => e.run()}
                className={cn("flex min-h-10 w-full items-center gap-3 rounded-row px-3 py-1.5 text-left", i === active && "bg-hover")}
              >
                {e.leading ?? (e.icon && <e.icon size={17} className="shrink-0 text-ink-secondary" />)}
                <span className="min-w-0 flex-1">
                  <span className="block truncate text-small text-ink-primary">{e.label}</span>
                  {e.sub && <span className="block truncate text-caption font-normal text-ink-tertiary">{e.sub}</span>}
                </span>
                {e.hint && <span className="shrink-0 text-caption text-ink-tertiary">{e.hint}</span>}
              </button>
            </div>
          );
        })}
      </div>
    </Modal>
  );
}
