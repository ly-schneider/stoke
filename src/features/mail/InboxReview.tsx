import { useEffect, useRef, useState } from "react";
import { Modal } from "../../components/Overlay";
import { Button, Pill, Spinner } from "../../components/ui";
import { api, errorMessage, type Category, type Folder, type Id, type InboxReviewRow, type ThreadAction } from "../../lib/api";
import { aiAccessIssue } from "../../lib/aiAccess";
import { folderLabel } from "../../lib/mailActions";
import { invalidateMail, useAccounts, useFolders, useSettings } from "../../lib/query";
import { openSettings, toast } from "../../lib/store";

const DETAILS = {
  trashCandidate: { name: "Kann weg", tone: "default" },
  review: { name: "Prüfen", tone: "important" },
  keep: { name: "Behalten", tone: "ok" },
} as const;
const CATEGORIES: Record<Category, string> = {
  person: "Person", notification: "Mitteilung", newsletter: "Newsletter", receipt: "Beleg", other: "Sonstiges",
};
const FOLDER_NAMES: Record<Category, RegExp> = {
  person: /^(personen|persönlich|personal)$/i,
  notification: /^(mitteilungen|notifications|benachrichtigungen)$/i,
  newsletter: /^(newsletter|newsletters)$/i,
  receipt: /^(rechnungen|belege|invoices|receipts)$/i,
  other: /^(sonstiges|other)$/i,
};

function suggestedAction(row: InboxReviewRow, folders: Folder[]) {
  if (row.review.disposition === "trashCandidate") return "trash";
  if (row.review.important && !row.thread.important) return "important";
  if (row.review.disposition !== "keep") return "";
  const folder = folders.find((entry) => entry.role === "custom" && FOLDER_NAMES[row.review.category].test(entry.name.trim()));
  return folder ? `folder:${folder.id}` : "";
}

function actionFor(value: string): ThreadAction {
  if (value === "trash") return { kind: "trash" };
  if (value === "archive") return { kind: "archive" };
  if (value === "important") return { kind: "setImportant", value: true };
  return { kind: "move", folderId: Number(value.slice("folder:".length)) };
}

export function InboxReview({ initialAccount, onClose }: { initialAccount: Id | null; onClose: () => void }) {
  const { data: accounts = [] } = useAccounts();
  const { data: folders = [] } = useFolders();
  const { data: settings } = useSettings();
  const accessIssue = settings ? aiAccessIssue(settings.ai) : null;
  const [picked, setPicked] = useState(initialAccount);
  const accountId = accounts.some((a) => a.id === picked) ? picked : accounts[0]?.id ?? null;
  const destinations = folders.filter((folder) => folder.accountId === accountId && (folder.role === "custom" || folder.role === "archive"));
  const [rows, setRows] = useState<InboxReviewRow[]>([]);
  const [cursor, setCursor] = useState<string | null>(null);
  const [total, setTotal] = useState<number | null>(null);
  const [done, setDone] = useState(false);
  const [running, setRunning] = useState(false);
  const [applying, setApplying] = useState(false);
  const [error, setError] = useState("");
  const [choices, setChoices] = useState<Record<Id, string>>({});
  const [approved, setApproved] = useState<Set<Id>>(() => new Set());
  const [applied, setApplied] = useState<Set<Id>>(() => new Set());
  const stopped = useRef(false);
  const busy = useRef(false);
  useEffect(() => () => { stopped.current = true; }, []);

  const scan = async () => {
    if (accountId === null || !settings || accessIssue || busy.current) return;
    busy.current = true;
    stopped.current = false;
    setRunning(true);
    setError("");
    let next = cursor;
    try {
      do {
        const page = await api.aiReviewInbox(accountId, next);
        next = page.nextCursor;
        setCursor(next);
        setTotal(page.total);
        setRows((current) => {
          const scanned = new Map(current.map((row) => [row.thread.id, row]));
          page.rows.forEach((row) => scanned.set(row.thread.id, row));
          return [...scanned.values()];
        });
        setDone(next === null);
      } while (next !== null && !stopped.current);
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      busy.current = false;
      setRunning(false);
    }
  };

  const apply = async () => {
    if (busy.current || !approved.size) return;
    const selected = rows.filter((row) => approved.has(row.thread.id));
    busy.current = true;
    setApplying(true);
    setError("");
    const changed: Id[] = [];
    const undo: Id[] = [];
    const errors: string[] = [];
    try {
      for (const row of selected) {
        const action = choices[row.thread.id] ?? suggestedAction(row, destinations);
        if (!action) continue;
        try {
          const result = await api.aiApplyInboxAction(row.thread.id, row.snapshot, actionFor(action));
          changed.push(row.thread.id);
          if (result.undoId !== null) undo.push(result.undoId);
        } catch (err) {
          errors.push(errorMessage(err));
        }
      }
      setApplied((current) => new Set([...current, ...changed]));
      setApproved((current) => new Set([...current].filter((id) => !changed.includes(id))));
      invalidateMail();
      if (errors.length) setError(`${errors.length} nicht geändert. ${errors[0]}`);
      if (changed.length) toast(`${changed.length} ${changed.length === 1 ? "Unterhaltung aktualisiert" : "Unterhaltungen aktualisiert"}`, {
        action: undo.length ? { label: "Rückgängig", run: () => void (async () => {
          try {
            for (const id of undo.toReversed()) await api.activityUndo(id);
            setApplied((current) => new Set([...current].filter((id) => !changed.includes(id))));
          } catch (err) {
            toast(errorMessage(err), { tone: "danger" });
          } finally {
            invalidateMail();
          }
        })() } : undefined,
      });
    } finally {
      busy.current = false;
      setApplying(false);
    }
  };

  const reset = (id: Id) => {
    setPicked(id);
    setCursor(null);
    setRows([]);
    setTotal(null);
    setDone(false);
    setError("");
    setChoices({});
    setApproved(new Set());
    setApplied(new Set());
  };

  const bulkSuggestions = rows.filter((row) => {
    const id = row.thread.id;
    if (applied.has(id) || approved.has(id) || choices[id] !== undefined) return false;
    const action = suggestedAction(row, destinations);
    return action && action !== "trash";
  });

  return <Modal labelledBy="inbox-review-title" onClose={() => { if (!applying) { stopped.current = true; onClose(); } }}
    className="flex max-h-[calc(100vh-48px)] w-[min(760px,calc(100vw-40px))] flex-col rounded-[22px] bg-raised">
    <header className="flex shrink-0 flex-wrap items-end justify-between gap-4 px-6 pt-5 pb-4">
      <div>
        <h2 id="inbox-review-title" className="text-title">Posteingang prüfen</h2>
        <p className="mt-1 text-small text-ink-secondary">Sichtbarer Nachrichtentext wird über OpenRouter geprüft. Du wählst aus, was geändert wird.</p>
      </div>
      <label className="flex items-center gap-2 text-caption text-ink-tertiary">Konto
        <select className="h-8 max-w-48 rounded-control bg-pane px-2 text-small text-ink-primary" value={accountId ?? ""}
          onChange={(event) => reset(Number(event.target.value))} disabled={running || applying}>
          {accounts.map((account) => <option key={account.id} value={account.id}>{account.name}</option>)}
        </select>
      </label>
    </header>
    <div className="min-h-0 flex-1 overflow-y-auto px-6 pb-4">
      {accessIssue && <div role="status" className="flex flex-wrap items-center gap-3 rounded-row bg-pane p-3 text-small">
        <p className="flex-1">{accessIssue}</p>
        <Button size="sm" variant="soft" onClick={() => { onClose(); openSettings("ai"); }}>KI-Einstellungen öffnen</Button>
      </div>}
      {error && <p role="alert" className="mb-3 rounded-row bg-danger-bg p-3 text-small text-danger">{error}</p>}
      {done && !rows.length && <p className="p-4 text-small text-ink-secondary">Der Posteingang ist leer.</p>}
      {rows.map((row) => {
        const id = row.thread.id;
        const value = choices[id] ?? suggestedAction(row, destinations);
        const disposition = DETAILS[row.review.disposition];
        const locked = running || applying || applied.has(id);
        return <div key={id} className="mb-2 grid grid-cols-[auto_minmax(0,1fr)_minmax(140px,190px)] items-center gap-3 rounded-row bg-pane p-3">
          <input type="checkbox" aria-label={`${row.thread.subject || "Unterhaltung"} auswählen`} disabled={locked || !value} checked={approved.has(id)}
            onChange={(event) => setApproved((current) => {
              const next = new Set(current);
              if (event.target.checked) next.add(id); else next.delete(id);
              return next;
            })} />
          <div className="min-w-0">
            <div className="truncate text-small font-semibold">{row.thread.subject || "(Kein Betreff)"}</div>
            <p className="my-1 text-caption text-ink-secondary">{row.review.reason}</p>
            <div className="flex flex-wrap items-center gap-1.5">
              <Pill tone={disposition.tone === "default" ? undefined : disposition.tone}>{disposition.name}</Pill>
              <span className="text-caption text-ink-tertiary">{CATEGORIES[row.review.category]}</span>
              {row.review.important && <Pill tone="important">Wichtig</Pill>}
            </div>
          </div>
          {applied.has(id) ? <span className="text-caption text-ink-secondary">Angewendet</span> :
            <select className="h-8 min-w-0 rounded-control bg-hover px-2 text-small text-ink-primary" aria-label={`Aktion für ${row.thread.subject || "Unterhaltung"}`} disabled={locked} value={value}
              onChange={(event) => {
                const nextValue = event.target.value;
                setChoices((current) => ({ ...current, [id]: nextValue }));
                if (!nextValue) setApproved((current) => new Set([...current].filter((candidate) => candidate !== id)));
              }}>
              <option value="">Keine Änderung</option>
              <option value="important">Als wichtig markieren</option>
              <option value="archive">Archivieren</option>
              {row.review.disposition === "trashCandidate" && <option value="trash">In den Papierkorb</option>}
              {destinations.filter((folder) => folder.role === "custom").map((folder) => <option key={folder.id} value={`folder:${folder.id}`}>{folderLabel(folder)}</option>)}
            </select>}
        </div>;
      })}
    </div>
    <footer className="flex shrink-0 flex-wrap items-center gap-2 px-6 pt-2 pb-5">
      <p className="mr-auto text-small text-ink-tertiary" aria-live="polite">{total !== null ? `${rows.length} von ${total} geprüft` : ""}</p>
      {running ? <Button onClick={() => { stopped.current = true; }}><Spinner size={14} /> Prüfung stoppen</Button> :
        !done && <Button variant={rows.length ? "secondary" : "primary"} disabled={accountId === null || applying || !settings || !!accessIssue} onClick={() => void scan()}>
          {rows.length ? "Prüfung fortsetzen" : "Prüfung starten"}
        </Button>}
      {bulkSuggestions.length > 0 && <Button variant="soft" disabled={running || applying}
        onClick={() => setApproved((current) => new Set([...current, ...bulkSuggestions.map((row) => row.thread.id)]))}>
        Markier- und Ablagevorschläge auswählen
      </Button>}
      {rows.length > 0 && <Button variant="primary" disabled={!approved.size || running || applying} onClick={() => void apply()}>
        {applying ? "Änderungen werden angewendet …" : `${approved.size} anwenden`}
      </Button>}
      <Button variant="ghost" disabled={applying} onClick={() => { stopped.current = true; onClose(); }}>Schliessen</Button>
    </footer>
  </Modal>;
}
