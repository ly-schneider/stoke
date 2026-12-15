import { CaretDownIcon, CheckIcon, PauseIcon, XIcon } from "@phosphor-icons/react";
import { useEffect, useRef, useState } from "react";
import { Modal } from "../../components/Overlay";
import { Button, cn, IconButton, Spinner, Tabs } from "../../components/ui";
import { aiAccessIssue } from "../../lib/aiAccess";
import { api, errorMessage, type Category, type Folder, type Id, type InboxReviewRow, type ThreadAction } from "../../lib/api";
import { displayName, formatCount, listDate } from "../../lib/format";
import { folderLabel } from "../../lib/mailActions";
import { invalidateMail, useAccounts, useFolders, useSettings } from "../../lib/query";
import { openSettings, toast } from "../../lib/store";

const RECENT_LIMIT = 50;
const FIRST_BATCH = 4;
const NEXT_BATCH = 24;
const ROW_PAGE = 60;

const FOLDER_NAMES: Record<Category, RegExp> = {
  person: /^(personen|persönlich|personal)$/i,
  notification: /^(mitteilungen|notifications|benachrichtigungen)$/i,
  newsletter: /^(newsletter|newsletters)$/i,
  receipt: /^(rechnungen|belege|invoices|receipts)$/i,
  other: /^(sonstiges|other)$/i,
};

const GROUPS = [
  { value: "actions", label: "Vorschläge", empty: "Keine Vorschläge zum Markieren oder Ablegen." },
  { value: "trash", label: "Papierkorb", empty: "Keine Mails für den Papierkorb vorgeschlagen." },
  { value: "review", label: "Selbst prüfen", empty: "Keine Mails, die du persönlich prüfen musst." },
  { value: "keep", label: "Behalten", empty: "Noch keine Mails zum Behalten." },
  { value: "applied", label: "Angewendet", empty: "Noch keine Änderungen angewendet." },
] as const;

type Group = (typeof GROUPS)[number]["value"];
type Scope = "recent" | "all";
type Phase = "setup" | "scanning" | "paused" | "limited" | "complete" | "error";

const SCOPE_CHOICES = [
  { value: "all", label: "Gesamter Posteingang", description: "Prüft neue und ältere Mails." },
  { value: "recent", label: "Letzte 50", description: "Prüft die neuesten Mails." },
] as const;

interface Scan {
  phase: Phase;
  rows: InboxReviewRow[];
  cursor: string | null;
  total: number | null;
  error: string;
}

const INITIAL_SCAN: Scan = { phase: "setup", rows: [], cursor: null, total: null, error: "" };
const SELECT = "h-9 w-full min-w-0 rounded-control bg-hover px-2.5 text-small text-ink-primary focus-visible:outline-2";

function suggestedAction(row: InboxReviewRow, folders: Folder[]) {
  if (row.review.disposition === "trashCandidate") return "trash";
  if (row.review.important && !row.thread.important) return "important";
  if (row.review.disposition !== "keep") return "";
  const folder = folders.find((entry) => FOLDER_NAMES[row.review.category].test(entry.name.trim()));
  return folder ? `folder:${folder.id}` : "";
}

function actionFor(value: string): ThreadAction {
  if (value === "trash") return { kind: "trash" };
  if (value === "archive") return { kind: "archive" };
  if (value === "important") return { kind: "setImportant", value: true };
  return { kind: "move", folderId: Number(value.slice("folder:".length)) };
}

interface ReviewEntry {
  row: InboxReviewRow;
  folders: Folder[];
  group: Group;
  action: string;
  suggested: string;
}

export function InboxReview({ initialAccount, onClose }: { initialAccount: Id | null; onClose: () => void }) {
  const { data: accounts = [] } = useAccounts();
  const { data: folders = [] } = useFolders();
  const { data: settings } = useSettings();
  const accessIssue = settings ? aiAccessIssue(settings.ai) : null;
  const [accountId, setAccountId] = useState(initialAccount);
  const [scope, setScope] = useState<Scope>("all");
  const [scan, setScan] = useState<Scan>(INITIAL_SCAN);
  const [pausing, setPausing] = useState(false);
  const [applying, setApplying] = useState(false);
  const [applyError, setApplyError] = useState("");
  const [choices, setChoices] = useState<Record<Id, string>>({});
  const [approved, setApproved] = useState<Set<Id>>(() => new Set());
  const [applied, setApplied] = useState<Set<Id>>(() => new Set());
  const [chosenGroup, setChosenGroup] = useState<Group | null>(null);
  const [detailId, setDetailId] = useState<Id | null>(null);
  const [visibleCount, setVisibleCount] = useState(ROW_PAGE);
  const shouldPause = useRef(false);
  const scanning = useRef(false);
  const applyingNow = useRef(false);
  useEffect(() => () => { shouldPause.current = true; }, []);

  const setup = scan.phase === "setup";
  const running = scan.phase === "scanning";
  const account = accounts.find((candidate) => candidate.id === accountId);
  const canScan = !!settings && !accessIssue && accounts.length > 0 && (accountId === null || !!account);
  const accountsById = new Map(accounts.map((candidate) => [candidate.id, candidate]));
  const foldersByAccount = new Map<Id, Folder[]>();
  for (const folder of folders) {
    if (folder.role !== "custom") continue;
    const list = foldersByAccount.get(folder.accountId) ?? [];
    list.push(folder);
    foldersByAccount.set(folder.accountId, list);
  }
  const groups: Record<Group, ReviewEntry[]> = { actions: [], trash: [], review: [], keep: [], applied: [] };
  const entries = scan.rows.map((row): ReviewEntry => {
    const destinations = foldersByAccount.get(row.thread.accountId) ?? [];
    const suggested = suggestedAction(row, destinations);
    const group: Group = applied.has(row.thread.id) ? "applied" : suggested === "trash" ? "trash" : suggested ? "actions" : row.review.disposition === "review" ? "review" : "keep";
    const entry = { row, folders: destinations, group, suggested, action: choices[row.thread.id] ?? suggested };
    groups[group].push(entry);
    return entry;
  });
  const group = chosenGroup ?? GROUPS.find((entry) => groups[entry.value].length)?.value ?? "actions";
  const groupItems = groups[group];
  const selected = entries.filter(({ row, action, group }) => action && group !== "applied" && approved.has(row.thread.id));
  const trashCount = selected.filter(({ action }) => action === "trash").length;
  const suggestions = groups.actions.filter(({ action, suggested }) => action === suggested);
  const markCount = suggestions.filter(({ action }) => action === "important").length;
  const selectedSuggestions = suggestions.filter(({ row }) => approved.has(row.thread.id)).length;
  const trashSuggestions = groups.trash.filter(({ action }) => action === "trash");
  const allTrashSelected = trashSuggestions.length > 0 && trashSuggestions.every(({ row }) => approved.has(row.thread.id));
  const groupAccounts = new Set(groupItems.map(({ row }) => row.thread.accountId));
  const commonFolders = groupAccounts.size === 1 ? groupItems[0].folders : [];
  const target = scan.total === null ? null : scope === "recent" ? Math.min(RECENT_LIMIT, scan.total) : scan.total;
  const checked = scan.rows.length;
  const progress = scan.phase === "complete" || scan.phase === "limited" ? 100 : target ? Math.min(100, checked / target * 100) : 0;

  const run = async (runScope: Scope) => {
    if (!canScan || scanning.current) return;
    scanning.current = true;
    shouldPause.current = false;
    setScope(runScope);
    setPausing(false);
    const collected = new Map(scan.rows.map((row) => [row.thread.id, row]));
    const cap = runScope === "recent" ? RECENT_LIMIT : Infinity;
    let { cursor, total } = scan;
    setScan({ ...scan, phase: "scanning", error: "" });
    try {
      do {
        const batch = collected.size ? NEXT_BATCH : FIRST_BATCH;
        const page = await api.aiReviewInbox(accountId, cursor, Math.min(batch, cap - collected.size));
        page.rows.forEach((row) => collected.set(row.thread.id, row));
        cursor = page.nextCursor;
        total ??= page.total;
        const phase = cursor === null ? "complete" : collected.size >= cap ? "limited" : shouldPause.current ? "paused" : "scanning";
        setScan({ rows: [...collected.values()], cursor, total, phase, error: "" });
        if (phase !== "scanning") break;
      } while (!shouldPause.current);
    } catch (err) {
      setScan({ rows: [...collected.values()], cursor, total, phase: "error", error: errorMessage(err) });
    } finally {
      scanning.current = false;
      setPausing(false);
    }
  };

  const apply = async (batch: ReviewEntry[]) => {
    if (applyingNow.current || !batch.length) return;
    applyingNow.current = true;
    setApplying(true);
    setApplyError("");
    const changed = new Set<Id>();
    const undo: Id[] = [];
    const errors: string[] = [];
    try {
      for (const { row, action } of batch) {
        try {
          const result = await api.aiApplyInboxAction(row.thread.id, row.snapshot, actionFor(action));
          changed.add(row.thread.id);
          if (result.undoId !== null) undo.push(result.undoId);
        } catch (err) {
          errors.push(errorMessage(err));
        }
      }
      setApplied((current) => new Set([...current, ...changed]));
      setApproved((current) => new Set([...current].filter((id) => !changed.has(id))));
      invalidateMail();
      if (errors.length) setApplyError(`${errors.length} nicht geändert. ${errors[0]}`);
      if (changed.size) toast(`${changed.size} ${changed.size === 1 ? "Unterhaltung aktualisiert" : "Unterhaltungen aktualisiert"}`, {
        action: undo.length ? { label: "Rückgängig", run: () => void (async () => {
          try {
            for (const id of undo.toReversed()) await api.activityUndo(id);
            setApplied((current) => new Set([...current].filter((id) => !changed.has(id))));
          } catch (err) {
            toast(errorMessage(err), { tone: "danger" });
          } finally {
            invalidateMail();
          }
        })() } : undefined,
      });
    } finally {
      applyingNow.current = false;
      setApplying(false);
    }
  };

  const reset = () => {
    setScan(INITIAL_SCAN);
    setChoices({});
    setApproved(new Set());
    setApplied(new Set());
    setChosenGroup(null);
    setDetailId(null);
    setVisibleCount(ROW_PAGE);
    setApplyError("");
  };
  const changeGroup = (next: Group) => {
    setChosenGroup(next);
    setDetailId(null);
    setVisibleCount(ROW_PAGE);
  };

  const toggleSuggestionSelection = (group: Group, suggestions: ReviewEntry[], clear: boolean) => {
    setChosenGroup(group);
    setApproved((current) => {
      const next = new Set(current);
      for (const { row } of suggestions) {
        if (clear) next.delete(row.thread.id);
        else next.add(row.thread.id);
      }
      return next;
    });
  };

  const setGroupAction = (action: string) => {
    setChosenGroup(group);
    setChoices((current) => ({ ...current, ...Object.fromEntries(groupItems.map(({ row }) => [row.thread.id, action])) }));
    setApproved((current) => new Set([...current, ...groupItems.map(({ row }) => row.thread.id)]));
  };
  const close = () => {
    if (applyingNow.current) return;
    shouldPause.current = true;
    onClose();
  };

  return (
    <Modal labelledBy="inbox-review-title" onClose={close}
      className={cn("flex flex-col overflow-hidden rounded-[22px] bg-raised",
        setup ? "h-[min(420px,calc(100vh-40px))] w-[min(540px,calc(100vw-32px))]" : "h-[min(690px,calc(100vh-40px))] w-[min(860px,calc(100vw-32px))]")}>
      <header className="flex shrink-0 items-start justify-between gap-3 px-6 pt-6 pb-4">
        <div className="min-w-0">
          <h2 id="inbox-review-title" className="text-display-m">Posteingang prüfen</h2>
          {!setup && <p className="mt-1 truncate text-small text-ink-secondary">{account?.name ?? "Alle Posteingänge"} · {scope === "recent" ? "Letzte 50" : "Gesamter Posteingang"}</p>}
        </div>
        <IconButton icon={XIcon} label="Schliessen" variant="ghost" disabled={applying} onClick={close} />
      </header>
      {setup ? (
        <div className="flex min-h-0 flex-1 flex-col overflow-y-auto px-6 pb-5">
          <div className="max-w-[480px]">
            <p className="mb-5 text-body text-ink-secondary">Stoke sendet Absender, Betreff und sichtbaren Nachrichtentext an OpenRouter. Du entscheidest über jede Änderung.</p>
            {accessIssue && <div role="status" className="mb-5 rounded-row bg-pane p-3 text-small">
              <p>{accessIssue}</p>
              <Button className="mt-2" size="sm" variant="soft" onClick={() => { close(); openSettings("ai"); }}>KI-Einstellungen öffnen</Button>
            </div>}
            <label htmlFor="review-account" className="mb-1.5 block text-heading">Posteingang</label>
            <select id="review-account" className={cn(SELECT, "bg-pane")} value={accountId ?? "all"}
              onChange={(event) => setAccountId(event.target.value === "all" ? null : Number(event.target.value))}>
              <option value="all">Alle Posteingänge</option>
              {accounts.map((candidate) => <option key={candidate.id} value={candidate.id}>{candidate.name}</option>)}
            </select>
            <fieldset className="mt-5">
              <legend className="mb-1.5 text-heading">Umfang</legend>
              <div className="grid grid-cols-1 gap-2 min-[540px]:grid-cols-2">
                {SCOPE_CHOICES.map((item) => (
                  <label key={item.value} className={cn("flex cursor-pointer items-start gap-2.5 rounded-row bg-pane p-3 hover:bg-hover", scope === item.value && "bg-hover")}>
                    <input type="radio" name="review-scope" value={item.value} checked={scope === item.value}
                      onChange={() => setScope(item.value)} className="mt-1 accent-paper" />
                    <span><span className="block text-small font-semibold">{item.label}</span>
                      <span className="mt-0.5 block text-caption text-ink-secondary">{item.description}</span></span>
                  </label>
                ))}
              </div>
            </fieldset>
          </div>
          <div className="mt-auto flex justify-end pt-5">
            <Button variant="primary" disabled={!canScan} onClick={() => void run(scope)}>Prüfung starten</Button>
          </div>
        </div>
      ) : (
        <>
          <div className="shrink-0 px-6 pb-4">
            <div className="flex min-h-9 flex-wrap items-center justify-between gap-x-3">
              <p className="flex items-center gap-2 text-small text-ink-secondary" aria-live="polite">
                {running && <Spinner size={13} />}
                {running && !checked ? "Erste Mails werden geprüft …" : target === null ? "Prüfung unterbrochen" :
                  scan.phase === "complete" ? `${formatCount(checked)} geprüft · Fertig` : `${formatCount(checked)} von ${formatCount(target)} geprüft`}
                {scan.phase === "paused" && " · Pausiert"}
              </p>
              {running && <Button variant="ghost" icon={PauseIcon} size="sm" disabled={pausing} onClick={() => { shouldPause.current = true; setPausing(true); }}>
                {pausing ? "Pausiert nach diesem Stapel …" : "Pause"}
              </Button>}
              {(scan.phase === "paused" || scan.phase === "error") && <Button variant="soft" size="sm" disabled={!canScan}
                onClick={() => void run(scope)}>{scan.phase === "error" ? "Erneut versuchen" : "Fortsetzen"}</Button>}
              {scan.phase === "limited" && <Button variant="soft" size="sm" disabled={!canScan} onClick={() => void run("all")}>Weitere Mails prüfen</Button>}
            </div>
            <div className="mt-1 h-1 overflow-hidden rounded-pill bg-active" role="progressbar" aria-label="Posteingangsprüfung" aria-valuenow={target === null ? undefined : progress}>
              <div className="h-full origin-left rounded-pill bg-ink-secondary motion-safe:transition-transform" style={{ transform: `scaleX(${progress / 100})` }} />
            </div>
          </div>

          {!!checked && <div className="shrink-0 px-5 pb-3">
            <Tabs value={group} onChange={changeGroup} className="flex-wrap"
              items={GROUPS.filter((item) => item.value !== "applied" || groups.applied.length > 0)
                .map((item) => ({ value: item.value, label: item.label, count: groups[item.value].length }))} />
          </div>}

          <div role="tabpanel" aria-label={GROUPS.find((item) => item.value === group)?.label} className="min-h-0 flex-1 overflow-y-auto bg-pane px-6 py-3">
            {(scan.error || applyError || accessIssue) && <p role="alert" className="mb-2 rounded-row bg-danger-bg p-3 text-small text-danger">{[scan.error, applyError, accessIssue].filter(Boolean).join(" ")}</p>}
            {scan.phase === "complete" && !checked ? <p className="py-6 text-small text-ink-secondary">Der Posteingang ist leer.</p> :
              running && !checked ? <div aria-hidden className="space-y-4 py-3">{[1, 2, 3].map((length) =>
                <div key={length} className="h-12 rounded-row bg-raised motion-safe:animate-pulse" />)}</div> :
              checked > 0 && !groupItems.length ? <p className="py-6 text-small text-ink-secondary">{GROUPS.find((item) => item.value === group)?.empty}</p> : null}
            {group === "actions" && suggestions.length > 0 && <div className="mb-2 flex flex-wrap items-center justify-between gap-2 rounded-row bg-raised px-3 py-2">
              <p className="text-small text-ink-secondary">
                {[markCount ? `${markCount} als wichtig markieren` : "", suggestions.length > markCount ? `${suggestions.length - markCount} ablegen` : ""].filter(Boolean).join(" · ")}
              </p>
              <div className="flex flex-wrap items-center gap-1">
                {suggestions.length > 1 && <Button variant="ghost" size="sm" disabled={applying}
                  onClick={() => toggleSuggestionSelection("actions", suggestions, selectedSuggestions === suggestions.length)}>
                  {selectedSuggestions === suggestions.length ? "Vorschlagsauswahl aufheben" : "Auswahl anpassen"}
                </Button>}
                {selected.length === 0 && <Button variant="soft" size="sm" disabled={applying} onClick={() => {
                  setChosenGroup("actions");
                  void apply(suggestions);
                }}>{suggestions.length === 1 ? "Vorschlag übernehmen" : `Alle ${suggestions.length} Vorschläge übernehmen`}</Button>}
              </div>
            </div>}
            {group === "trash" && trashSuggestions.length > 0 && <div className="mb-2 flex flex-wrap items-center justify-between gap-2 rounded-row bg-raised px-3 py-2">
              <p className="text-small text-ink-secondary">{trashSuggestions.length} für den Papierkorb vorgeschlagen</p>
              <Button variant="soft" size="sm" disabled={applying} onClick={() => toggleSuggestionSelection("trash", trashSuggestions, allTrashSelected)}>
                {allTrashSelected ? "Papierkorb-Auswahl aufheben" : `Alle ${trashSuggestions.length} auswählen`}
              </Button>
            </div>}
            {(group === "review" || group === "keep") && groupItems.length > 0 && <div className="mb-2 flex flex-wrap items-center justify-between gap-2 rounded-row bg-raised px-3 py-2">
              <p className="text-small text-ink-secondary">Im Posteingang lassen oder eine Aktion für die Gruppe wählen.</p>
              <select aria-label="Aktion für die ganze Gruppe" className={cn(SELECT, "h-8 w-auto max-w-full")}
                disabled={applying} value="" onChange={(event) => setGroupAction(event.target.value)}>
                <option value="" disabled>Aktion für alle …</option>
                <option value="archive">Alle archivieren</option>
                <option value="important">Alle als wichtig markieren</option>
                {commonFolders.map((folder) => <option key={folder.id} value={`folder:${folder.id}`}>Alle nach {folderLabel(folder)}</option>)}
              </select>
            </div>}
            {groupItems.slice(0, visibleCount).map(({ row, action, folders: destinations }) => {
              const { id, subject, sender, date, snippet } = row.thread;
              const title = subject || "(Kein Betreff)";
              const active = approved.has(id);
              const expanded = detailId === id;
              const done = applied.has(id);
              return <article key={id} className={cn("grid grid-cols-[auto_minmax(0,1fr)] items-start gap-x-3 gap-y-2 rounded-row px-2 py-3 min-[600px]:grid-cols-[auto_minmax(0,1fr)_minmax(150px,33%)]", active && "bg-raised")}>
                {done ? <CheckIcon aria-hidden size={16} className="mt-1 text-ok" /> : <input type="checkbox" aria-label={`${title} auswählen`}
                  disabled={applying || !action} checked={active} className="mt-1 accent-paper"
                  onChange={(event) => {
                    setChosenGroup(group);
                    const checked = event.target.checked;
                    setApproved((current) => {
                      const next = new Set(current);
                      if (checked) next.add(id);
                      else next.delete(id);
                      return next;
                    });
                  }} />}
                <div className="min-w-0">
                  <button type="button" aria-expanded={expanded} onClick={() => { setChosenGroup(group); setDetailId(expanded ? null : id); }}
                    className="flex max-w-full items-center gap-1.5 rounded-control text-left text-body font-semibold hover:underline">
                    <span className="truncate">{title}</span><CaretDownIcon size={12} className={cn("shrink-0 text-ink-tertiary", expanded && "rotate-180")} />
                  </button>
                  <p className="mt-0.5 truncate text-caption text-ink-tertiary">
                    {displayName(sender)} · {listDate(date)}{accountId === null && accountsById.has(row.thread.accountId) && ` · ${accountsById.get(row.thread.accountId)?.name}`}
                  </p>
                  <p className="mt-1 text-small text-ink-secondary">{row.review.reason}</p>
                </div>
                {done ? <span className="col-start-2 text-caption text-ink-tertiary min-[600px]:col-start-3">Angewendet</span> :
                  <select className={cn(SELECT, "col-start-2 h-8 min-[600px]:col-start-3")} aria-label={`Aktion für ${title}`}
                    disabled={applying} value={action} onChange={(event) => {
                      const value = event.target.value;
                      setChosenGroup(group);
                      setChoices((current) => ({ ...current, [id]: value }));
                      if (!value) setApproved((current) => new Set([...current].filter((candidate) => candidate !== id)));
                    }}>
                    <option value="">Im Posteingang lassen</option>
                    {row.review.disposition === "trashCandidate" && <option value="trash">In den Papierkorb</option>}
                    <option value="important">Als wichtig markieren</option>
                    <option value="archive">Archivieren</option>
                    {destinations.map((folder) => <option key={folder.id} value={`folder:${folder.id}`}>Nach {folderLabel(folder)}</option>)}
                  </select>}
                {expanded && <div className="col-start-2 -col-end-1 rounded-control bg-raised p-3 text-small text-ink-secondary wrap-anywhere">
                  <p className="text-caption text-ink-tertiary">{sender.email}</p>
                  {snippet && <p className="mt-1">{snippet}</p>}
                </div>}
              </article>;
            })}
            {groupItems.length > visibleCount && <Button className="mt-2" variant="ghost" onClick={() => setVisibleCount((n) => n + ROW_PAGE)}>Mehr anzeigen</Button>}
          </div>
          <footer className="flex min-h-16 shrink-0 flex-wrap items-center gap-2 px-6 py-3">
            <p className="mr-auto text-small text-ink-secondary" aria-live="polite">
              {selected.length ? `${selected.length} ausgewählt${trashCount ? `, davon ${trashCount} für den Papierkorb` : ""}` : "Keine Änderungen ausgewählt"}
            </p>
            {!running && <Button variant="ghost" disabled={applying} onClick={reset}>Neue Prüfung</Button>}
            <Button variant={trashCount > 0 ? "danger" : "primary"} disabled={!selected.length || applying} onClick={() => void apply(selected)}>
              {applying ? "Wird angewendet …" : trashCount && trashCount === selected.length ? `${trashCount} in den Papierkorb` : selected.length ? `${selected.length} anwenden` : "Auswahl anwenden"}
            </Button>
          </footer>
        </>
      )}
    </Modal>
  );
}
