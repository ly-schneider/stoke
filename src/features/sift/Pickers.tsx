import { useEffect, useMemo, useRef, useState, type KeyboardEvent } from "react";
import { Modal } from "../../components/Overlay";
import { Button, cn, Kbd } from "../../components/ui";
import type { Folder, SiftDecision } from "../../lib/api";
import { futureTime, plural } from "../../lib/format";
import { folderLabel } from "../../lib/mailActions";
import { snoozeOptions } from "../mail/Reader";
import { decisionLabel, sectionLabel } from "./model";
import type { BulkPlan } from "./session";

interface Choice {
  id: string;
  label: string;
  hint?: string;
}

/** A short list picked by arrows and Enter, optionally filtered by typing. */
function ChoiceList({
  title,
  subtitle,
  choices,
  filter,
  onPick,
  onClose,
}: {
  title: string;
  subtitle?: string;
  choices: Choice[];
  filter: boolean;
  onPick: (id: string) => void;
  onClose: () => void;
}) {
  const [query, setQuery] = useState("");
  const [active, setActive] = useState(0);
  const list = useRef<HTMLUListElement>(null);
  // React only honours autoFocus on form controls; the list takes the keys when there is no text field.
  useEffect(() => {
    if (!filter) list.current?.focus();
  }, [filter]);
  const shown = useMemo(
    () => choices.filter((c) => c.label.toLowerCase().includes(query.trim().toLowerCase())),
    [choices, query],
  );
  const index = Math.min(active, Math.max(0, shown.length - 1));

  const onKey = (e: KeyboardEvent) => {
    if (e.key === "ArrowDown" || (!filter && e.key === "j")) {
      e.preventDefault();
      setActive((i) => Math.min(shown.length - 1, i + 1));
    } else if (e.key === "ArrowUp" || (!filter && e.key === "k")) {
      e.preventDefault();
      setActive((i) => Math.max(0, i - 1));
    } else if (e.key === "Enter") {
      e.preventDefault();
      if (shown[index]) onPick(shown[index].id);
    } else if (!filter && /^[1-9]$/.test(e.key) && shown[Number(e.key) - 1]) {
      e.preventDefault();
      onPick(shown[Number(e.key) - 1].id);
    }
  };

  return (
    <Modal labelledBy="sift-picker-title" onClose={onClose} position="top" className="w-[min(400px,calc(100vw-32px))] rounded-[22px] bg-raised p-2">
      <div onKeyDown={onKey}>
        <div className="px-3 pt-2 pb-2">
          <h2 id="sift-picker-title" className="text-heading">{title}</h2>
          {subtitle && <p className="mt-0.5 text-caption text-ink-tertiary">{subtitle}</p>}
        </div>
        {filter ? (
          <input
            autoFocus
            aria-label="Ordner suchen"
            placeholder="Ordner suchen"
            value={query}
            onChange={(e) => {
              setQuery(e.target.value);
              setActive(0);
            }}
            className="mb-1 h-9 w-full rounded-control bg-hover px-3 text-small text-ink-primary outline-none placeholder:text-ink-tertiary"
          />
        ) : null}
        {/* Without a text field the list itself takes the keys. */}
        <ul
          role="listbox"
          aria-label={title}
          ref={list}
          tabIndex={filter ? -1 : 0}
          className="max-h-[320px] overflow-y-auto outline-none"
        >
          {shown.map((choice, i) => (
            <li
              key={choice.id}
              role="option"
              aria-selected={i === index}
              onMouseEnter={() => setActive(i)}
              onClick={() => onPick(choice.id)}
              className={cn("flex h-9 cursor-default items-center gap-3 rounded-control px-3 text-small", i === index && "bg-hover")}
            >
              {!filter && <Kbd>{i + 1}</Kbd>}
              <span className="min-w-0 flex-1 truncate">{choice.label}</span>
              {choice.hint && <span className="text-caption text-ink-tertiary">{choice.hint}</span>}
            </li>
          ))}
          {shown.length === 0 && <li className="px-3 py-2 text-small text-ink-tertiary">Kein Ordner gefunden.</li>}
        </ul>
      </div>
    </Modal>
  );
}

export function FolderPicker({
  folders,
  future,
  onPick,
  onClose,
}: {
  folders: Folder[];
  future: boolean;
  onPick: (folder: Folder) => void;
  onClose: () => void;
}) {
  const choices = folders.map((f) => ({ id: String(f.id), label: folderLabel(f) }));
  return (
    <ChoiceList
      title={future ? "Verschieben, auch künftig" : "Verschieben nach"}
      subtitle={future ? "Neue Mails dieses Absenders landen ebenfalls dort." : undefined}
      choices={choices}
      filter
      onPick={(id) => onPick(folders.find((f) => String(f.id) === id)!)}
      onClose={onClose}
    />
  );
}

export function SnoozePicker({ onPick, onClose }: { onPick: (until: number) => void; onClose: () => void }) {
  const options = snoozeOptions();
  return (
    <ChoiceList
      title="Auf später legen"
      subtitle="Die Mails verschwinden bis dahin aus dem Posteingang."
      choices={options.map((o) => ({ id: String(o.until), label: o.label, hint: futureTime(o.until) }))}
      filter={false}
      onPick={(id) => onPick(Number(id))}
      onClose={onClose}
    />
  );
}

export function ConfirmAll({
  plan,
  folders,
  onConfirm,
  onClose,
}: {
  plan: BulkPlan;
  folders: Folder[];
  onConfirm: () => void;
  onClose: () => void;
}) {
  const rows = useMemo(() => {
    const groups = new Map<string, { decision: SiftDecision; senders: number; threads: number }>();
    for (const { card, suggestion } of plan.items) {
      const key = JSON.stringify(suggestion.decision);
      const entry = groups.get(key) ?? { decision: suggestion.decision, senders: 0, threads: 0 };
      entry.senders++;
      entry.threads += card.open.length;
      groups.set(key, entry);
    }
    return [...groups.values()].sort((a, b) => b.threads - a.threads);
  }, [plan]);
  const total = plan.items.reduce((n, { card }) => n + card.open.length, 0);
  const person = plan.section === "person";

  return (
    <Modal labelledBy="sift-all-title" onClose={onClose} className="w-[min(480px,calc(100vw-32px))] rounded-[22px] bg-raised p-6">
      <h2 id="sift-all-title" className="text-title">
        {plan.items.length ? `${plural(total, "Mail", "Mails")} auf einmal sichten?` : "Keine sicheren Vorschläge"}
      </h2>
      <p className="mt-1 text-small text-ink-secondary">
        {plan.items.length
          ? `Alle sicheren Vorschläge in «${sectionLabel(plan.section)}». Du kannst danach alles mit Z zurücknehmen.`
          : `In «${sectionLabel(plan.section)}» ist Stoke bei keiner Karte sicher genug. Entscheide sie einzeln.`}
      </p>
      {rows.length > 0 && (
        <ul className="mt-5 flex flex-col gap-1">
          {rows.map((row) => (
            <li key={JSON.stringify(row.decision)} className="flex items-baseline justify-between gap-4 rounded-control bg-hover px-3.5 py-2.5">
              <span className="text-small">{decisionLabel(row.decision, folders)}</span>
              <span className="shrink-0 text-caption text-ink-tertiary tabular">
                {person ? plural(row.threads, "Mail", "Mails") : `${plural(row.senders, "Absender", "Absender")} · ${plural(row.threads, "Mail", "Mails")}`}
              </span>
            </li>
          ))}
        </ul>
      )}
      {plan.left > 0 && (
        <p className="mt-3 text-caption text-ink-tertiary">
          {plural(plan.left, "Karte bleibt", "Karten bleiben")} zum Entscheiden.
        </p>
      )}
      <div className="mt-6 flex justify-end gap-2">
        <Button variant="ghost" onClick={onClose} hint="esc">
          Abbrechen
        </Button>
        {plan.items.length > 0 && (
          <Button autoFocus variant="primary" onClick={onConfirm} hint="↵">
            Übernehmen
          </Button>
        )}
      </div>
    </Modal>
  );
}
