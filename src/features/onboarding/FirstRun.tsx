import { ArrowRightIcon, CheckCircleIcon, DownloadSimpleIcon, InfoIcon, KeyIcon, LockSimpleIcon } from "@phosphor-icons/react";
import { useMutation, useQuery } from "@tanstack/react-query";
import { useState } from "react";
import wordmark from "../../assets/wordmark.svg";
import { AccountTile } from "../../components/Avatar";
import { Button, cn, Spinner } from "../../components/ui";
import { api, errorMessage, type SparkAccount, type SparkImportResult } from "../../lib/api";
import { formatCount } from "../../lib/format";
import { invalidateMail, keys, queryClient } from "../../lib/query";
import { toast } from "../../lib/store";
import { AccountForm } from "../settings/AccountForm";

function Stat({ value, label }: { value: number; label: string }) {
  return (
    <div>
      <div className="text-display-l">{formatCount(value)}</div>
      <div className="text-small text-ink-secondary">{label}</div>
    </div>
  );
}

function AccountRow({
  account,
  connected,
  password,
  error,
  onPassword,
  onSubmit,
}: {
  account: SparkAccount;
  connected: boolean;
  password: string;
  error: string | null;
  onPassword: (v: string) => void;
  onSubmit: () => void;
}) {
  return (
    <div className="flex min-h-[70px] items-center gap-3.5">
      <AccountTile name={account.name} size={36} className="bg-raised!" />
      <div className="min-w-0 flex-1">
        <div className="truncate text-body font-medium">{account.name}</div>
        <div className="truncate text-small text-ink-secondary">
          {account.email} · {account.imap.host}
        </div>
        {error && (
          <div id={`spark-error-${account.index}`} className="mt-0.5 line-clamp-2 text-small text-danger">
            {error}
          </div>
        )}
      </div>
      {connected ? (
        <span className="flex w-[200px] items-center justify-end gap-2 pr-1 text-small text-ok">
          <CheckCircleIcon size={16} /> Verbunden
        </span>
      ) : (
        <label
          className={cn(
            "flex h-10 w-[200px] shrink-0 items-center gap-2.5 rounded-control bg-raised px-3.5 ring-inset focus-within:ring-1 focus-within:ring-ink-primary",
            error && "ring-1 ring-danger",
          )}
        >
          <LockSimpleIcon size={15} className="shrink-0 text-ink-tertiary" />
          <input
            id={`spark-pw-${account.index}`}
            type="password"
            aria-label={`Passwort für ${account.name}`}
            aria-invalid={!!error}
            aria-describedby={error ? `spark-error-${account.index}` : undefined}
            placeholder={error ? "Nochmals eingeben" : "Passwort"}
            value={password}
            onChange={(e) => onPassword(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") onSubmit();
            }}
            className="h-full min-w-0 flex-1 bg-transparent text-small tracking-[0.12em] text-ink-primary outline-none placeholder:tracking-normal"
          />
        </label>
      )}
    </div>
  );
}

/** What stoke-import skipped or could not read, as it wrote it. Quiet, below the list. */
function ImportNotes({ notes }: { notes: string[] }) {
  if (notes.length === 0) return null;
  return (
    <ul aria-label="Hinweise zum Import" className="mt-3 flex flex-col gap-1 text-small text-ink-tertiary">
      {notes.map((note) => (
        <li key={note} className="flex gap-2">
          <InfoIcon size={15} className="mt-px shrink-0" />
          <span>{note}</span>
        </li>
      ))}
    </ul>
  );
}

export function FirstRun({ onDone }: { onDone: () => void }) {
  const preview = useQuery({ queryKey: keys.spark, queryFn: () => api.sparkImportPreview() });
  const [passwords, setPasswords] = useState<Record<number, string>>({});
  const [results, setResults] = useState<Record<number, SparkImportResult>>({});
  const [manual, setManual] = useState(false);
  const [manualCount, setManualCount] = useState(0);

  const run = useMutation({
    mutationFn: (selections: { index: number; password: string }[]) => api.sparkImportRun(selections),
    onSuccess: (list) => {
      setResults((cur) => ({ ...cur, ...Object.fromEntries(list.map((r) => [r.index, r])) }));
      // A refused password is cleared so the next attempt starts from an empty field.
      setPasswords((cur) => {
        const next = { ...cur };
        for (const r of list) delete next[r.index];
        return next;
      });
      const failed = list.find((r) => !r.ok);
      if (failed) setTimeout(() => document.getElementById(`spark-pw-${failed.index}`)?.focus(), 0);
      void queryClient.invalidateQueries({ queryKey: keys.accounts });
      invalidateMail();
    },
    onError: (err) => toast(errorMessage(err), { tone: "danger" }),
  });

  const data = preview.data;
  if (preview.isPending) return <div data-tauri-drag-region className="h-full bg-window" />;

  const accounts = data?.found ? data.accounts : [];
  const isConnected = (a: SparkAccount) => a.alreadyAdded || !!results[a.index]?.ok;
  const connected = accounts.filter(isConnected).length + manualCount;
  const pending = accounts.filter((a) => !isConnected(a) && passwords[a.index]?.trim());
  const importNow = (only?: number) => {
    const rows = only === undefined ? pending : pending.filter((a) => a.index === only);
    if (rows.length) run.mutate(rows.map((a) => ({ index: a.index, password: passwords[a.index] })));
  };
  const notes = [...(preview.isError ? [`Spark konnte nicht gelesen werden: ${errorMessage(preview.error)}`] : []), ...(data?.notes ?? [])];
  const showContinue = pending.length === 0 && connected > 0;
  const n = accounts.length;

  return (
    <div className="relative flex h-full items-center justify-center overflow-y-auto bg-window px-10 pt-[58px] pb-16">
      <div data-tauri-drag-region className="fixed inset-x-0 top-0 h-10" />
      <div className="flex w-full max-w-[1166px] items-center justify-between gap-16">
        <div className="max-w-[480px] min-w-0">
          <img src={wordmark} alt="Stoke" className="h-[34px] w-auto" draggable={false} />
          <h1 className="mt-[37px] text-display-xl">
            {data?.found && n > 0 ? (n === 1 ? "1 Konto in Spark gefunden" : `${n} Konten in Spark gefunden`) : "Willkommen bei Stoke"}
          </h1>
          <p className="mt-[17px] text-body-l text-ink-secondary">
            {data?.found && n > 0
              ? "Stoke übernimmt Server, Ordner, Kontakte und blockierte Absender. Die Passwörter liegen bei Spark verschlüsselt, darum gibst du sie hier einmal neu ein."
              : "Richte dein erstes Konto ein. Server und Passwort bekommst du von deinem Anbieter."}
          </p>
          {data?.found && n > 0 && (
            <div className="mt-9 flex gap-[46px]">
              <Stat value={data.folderCount} label="Ordner" />
              <Stat value={data.contactCount} label="Kontakte" />
              <Stat value={data.blockedCount} label="Blockierte Absender" />
            </div>
          )}
          <div className="mt-[37px] flex items-center gap-2">
            {showContinue ? (
              <Button size="lg" variant="primary" onClick={onDone}>
                Weiter zu Stoke
                <ArrowRightIcon size={16} />
              </Button>
            ) : (
              data?.found &&
              n > 0 && (
                <Button
                  size="lg"
                  variant="primary"
                  icon={run.isPending ? undefined : DownloadSimpleIcon}
                  disabled={run.isPending || pending.length === 0}
                  onClick={() => importNow()}
                >
                  {run.isPending && <Spinner size={14} />}
                  Importieren
                </Button>
              )
            )}
            {data?.found && n > 0 && !manual && (
              <Button size="lg" variant="ghost" className="px-[18px]!" onClick={() => setManual(true)}>
                Manuell einrichten
              </Button>
            )}
          </div>
        </div>

        <div className="w-[600px] shrink-0 rounded-[24px] bg-pane px-[26px] pt-[21px] pb-[21px]">
          {manual || !data?.found || n === 0 ? (
            <>
              <div className="mb-5 flex items-center justify-between">
                <h2 className="text-heading">Konto einrichten</h2>
                {data?.found && n > 0 && (
                  <button type="button" className="text-small text-ink-secondary hover:text-ink-primary" onClick={() => setManual(false)}>
                    Zurück zum Import
                  </button>
                )}
              </div>
              <AccountForm
                onPane
                onDone={() => {
                  setManualCount((c) => c + 1);
                  setManual(false);
                  if (!data?.found || n === 0) onDone();
                }}
                onCancel={data?.found && n > 0 ? () => setManual(false) : undefined}
              />
              {/* Without Spark at all, its notes only repeat that nothing was found. */}
              {(data?.found || preview.isError) && n === 0 && <ImportNotes notes={notes} />}
            </>
          ) : (
            <>
              <div className="mb-[10px] flex items-center justify-between">
                <h2 className="text-body font-medium">Konten</h2>
                <span className="text-caption font-normal text-ink-secondary">
                  {connected} von {n} verbunden
                </span>
              </div>
              {accounts.map((a) => (
                <AccountRow
                  key={a.index}
                  account={a}
                  connected={isConnected(a)}
                  password={passwords[a.index] ?? ""}
                  error={results[a.index] && !results[a.index].ok ? results[a.index].error : null}
                  onPassword={(v) => {
                    setPasswords((cur) => ({ ...cur, [a.index]: v }));
                    if (results[a.index] && !results[a.index].ok)
                      setResults((cur) => {
                        const { [a.index]: _dropped, ...rest } = cur;
                        return rest;
                      });
                  }}
                  onSubmit={() => importNow(a.index)}
                />
              ))}
              <div className="mt-[15px] flex items-center gap-2 text-small text-ink-secondary">
                <KeyIcon size={15} /> Passwörter werden im macOS-Schlüsselbund gespeichert.
              </div>
              <ImportNotes notes={notes} />
            </>
          )}
        </div>
      </div>
    </div>
  );
}
