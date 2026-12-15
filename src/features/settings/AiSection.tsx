import { CaretRightIcon, CheckIcon, KeyIcon, LockSimpleIcon } from "@phosphor-icons/react";
import { useMutation, useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { Button, cn, Dot, LoadError, Pill } from "../../components/ui";
import { api, errorMessage, type ActivityEntry, type Settings, type SettingsPatch } from "../../lib/api";
import { formatCount, formatMoney, relativeTime } from "../../lib/format";
import { invalidateMail, keys, queryClient, useAccounts, useActivity, useSettings } from "../../lib/query";
import { openSettings, toast } from "../../lib/store";
import { Card, CardTitle, SectionHeader, Select, ToggleRow } from "./parts";

/**
 * Without a key the backend cannot fetch OpenRouter's catalogue and returns the
 * configured model with its id as the name; "anthropic/claude-haiku-5.5" then
 * reads as "Claude Haiku 5.5".
 */
export function modelLabel(m: { id: string; name: string }): string {
  if (m.name !== m.id) return m.name;
  const slug = m.id.split("/").pop() ?? m.id;
  return slug
    .split(/[-_]/)
    .filter(Boolean)
    .map((w) => (/^\d/.test(w) ? w : w.charAt(0).toUpperCase() + w.slice(1)))
    .join(" ");
}

/** A real install registers an absolute path; the end ("…/debug/stoke mcp") is what matters. */
export function shortCommand(command: string): string {
  if (command.length <= 34) return command;
  const [exe, ...args] = command.split(" ");
  const tail = exe.split("/").slice(-2).join("/");
  return `…/${tail} ${args.join(" ")}`.trim();
}

type AiFeature = "detectImportance" | "categorize" | "summaries" | "writingHelp";
type McpPermission = "allowRead" | "allowDrafts" | "allowOrganize" | "allowContacts" | "allowRules";

// Which models count as EU-hosted depends on the region setting, so the list is keyed by it.
const useAiModels = (s: Settings["ai"]) =>
  useQuery({ queryKey: ["aiModels", s.euOnly, s.euAvailable], queryFn: () => api.aiModels(), staleTime: Infinity });

export function useSettingsUpdate() {
  return useMutation({
    mutationFn: (patch: SettingsPatch) => api.settingsUpdate(patch),
    onMutate: (patch) => {
      const prev = queryClient.getQueryData<Settings>(keys.settings);
      if (prev) {
        queryClient.setQueryData<Settings>(keys.settings, {
          ai: { ...prev.ai, ...patch.ai },
          mcp: { ...prev.mcp, ...patch.mcp },
          privacy: { ...prev.privacy, ...patch.privacy },
          general: { ...prev.general, ...patch.general },
        });
      }
      return { prev };
    },
    onSuccess: (next) => queryClient.setQueryData(keys.settings, next),
    onError: (err, _patch, ctx) => {
      if (ctx?.prev) queryClient.setQueryData(keys.settings, ctx.prev);
      toast(errorMessage(err), { tone: "danger" });
    },
  });
}

function KeyStatus({ valid }: { valid: boolean | null }) {
  if (valid === true) return <Pill tone="ok">Gültig</Pill>;
  if (valid === false) return <Pill tone="danger">Ungültig</Pill>;
  return <Pill>Gespeichert</Pill>;
}

function KeyField({ hasKey, hint, valid }: { hasKey: boolean; hint: string | null; valid: boolean | null }) {
  const [editing, setEditing] = useState(false);
  const [value, setValue] = useState("");
  const setKey = useMutation({
    mutationFn: (key: string | null) => api.settingsSetOpenRouterKey(key),
    onSuccess: (next, key) => {
      queryClient.setQueryData(keys.settings, next);
      setEditing(false);
      setValue("");
      toast(key ? "Schlüssel im Schlüsselbund gespeichert" : "Schlüssel entfernt");
    },
    onError: (err) => toast(errorMessage(err), { tone: "danger" }),
  });

  if (editing || !hasKey) {
    return (
      <form
        className="flex h-[42px] items-center gap-2.5 rounded-row bg-pane pr-1.5 pl-3.5 focus-within:ring-1 focus-within:ring-ink-tertiary"
        onSubmit={(e) => {
          e.preventDefault();
          if (value.trim()) setKey.mutate(value.trim());
        }}
      >
        <KeyIcon size={16} className="shrink-0 text-ink-tertiary" />
        <input
          type="password"
          autoFocus={editing}
          aria-label="OpenRouter-Schlüssel"
          placeholder="sk-or-v1-…"
          value={value}
          onChange={(e) => setValue(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Escape" && hasKey) {
              e.preventDefault();
              setEditing(false);
            }
          }}
          className="h-full min-w-0 flex-1 bg-transparent text-body outline-none"
        />
        <Button size="sm" variant="soft" type="submit" disabled={!value.trim() || setKey.isPending}>
          Speichern
        </Button>
      </form>
    );
  }
  return (
    <div className="group flex h-[42px] items-center gap-2.5 rounded-row bg-pane pr-1.5 pl-3.5">
      <KeyIcon size={16} className="shrink-0 text-ink-tertiary" />
      <span className="min-w-0 flex-1 truncate text-body">sk-or-v1-••••••••••••{hint}</span>
      <span className="hidden gap-1 group-hover:flex group-focus-within:flex">
        <Button size="sm" variant="soft" onClick={() => setEditing(true)}>
          Ändern
        </Button>
        <Button size="sm" variant="ghost" onClick={() => setKey.mutate(null)}>
          Entfernen
        </Button>
      </span>
      <span className="group-hover:hidden group-focus-within:hidden">
        <KeyStatus valid={valid} />
      </span>
    </div>
  );
}

/**
 * Shown only when the EU region is a real question: the key cannot reach it,
 * or the user already allowed processing outside the EU. Unknown stays silent.
 */
function RegionChoice({
  blocked,
  euOnly,
  zeroRetention,
  onChange,
}: {
  blocked: boolean;
  euOnly: boolean;
  zeroRetention: boolean;
  onChange: (euOnly: boolean) => void;
}) {
  return (
    <div className={cn("mt-4 rounded-row bg-pane px-3.5", blocked ? "pt-3 pb-1" : "py-1")}>
      {blocked && (
        <div className="mb-1">
          <div className="flex items-center gap-2 text-body text-ink-primary">
            <Dot tone="ember" />
            Dieser Schlüssel erreicht die EU-Region nicht
          </div>
          <p className="mt-0.5 text-small text-ink-tertiary">
            OpenRouter verlangt dafür Business oder Enterprise und einen für die EU freigegebenen Schlüssel. Bei einer Änderung kannst du den Zugang erneut prüfen.
          </p>
        </div>
      )}
      <ToggleRow
        label="Ausserhalb der EU erlauben"
        text={zeroRetention ? "Keine Speicherung gilt weiterhin." : undefined}
        checked={!euOnly}
        onChange={(allowOutside) => onChange(!allowOutside)}
      />
    </div>
  );
}

function BuiltInAi({ s }: { s: Settings["ai"] }) {
  const update = useSettingsUpdate();
  const check = useMutation({
    mutationFn: () => api.settingsCheckOpenRouterKey(),
    onSuccess: (next) => {
      queryClient.setQueryData(keys.settings, next);
      const ai = next.ai;
      if (ai.apiKeyValid === false) toast("Der OpenRouter-Schlüssel ist ungültig.", { tone: "danger" });
      else if (ai.euAvailable === true) toast("OpenRouter-Schlüssel gültig. EU-Zugang bestätigt.");
      else if (ai.euAvailable === false) toast("OpenRouter-Schlüssel gültig. EU-Zugang nicht verfügbar.");
      else if (ai.apiKeyValid === true) toast("OpenRouter-Schlüssel gültig.");
    },
    onError: (err) => toast(errorMessage(err), { tone: "danger" }),
  });
  const { data: models = [] } = useAiModels(s);
  const model = models.find((m) => m.id === s.model);
  const on = (key: AiFeature) => s[key];
  const set = (key: AiFeature, v: boolean) => update.mutate({ ai: { [key]: v } });
  const regionBlocked = s.euOnly && s.euAvailable === false;
  return (
    <Card className="flex flex-col">
      <CardTitle title="Eingebaute KI" text="Prüft deinen Posteingang und hilft beim Schreiben." />
      <div>
        <div className="mt-4 mb-1 flex items-center justify-between gap-2">
          <span className="text-caption font-normal text-ink-tertiary">OpenRouter-Schlüssel</span>
          {s.hasApiKey && <Button size="sm" variant="ghost" disabled={check.isPending} onClick={() => check.mutate()}>
            {check.isPending ? "Prüft …" : "Zugang prüfen"}
          </Button>}
        </div>
        <KeyField hasKey={s.hasApiKey} hint={s.apiKeyHint} valid={s.apiKeyValid} />
        <div className="mt-[21px] mb-1.5 text-caption font-normal text-ink-tertiary">Modell</div>
        <Select aria-label="Modell" value={s.model} onChange={(e) => update.mutate({ ai: { model: e.target.value } })}>
          {!model && <option value={s.model}>{modelLabel({ id: s.model, name: s.model })}</option>}
          {models.map((m) => (
            <option key={m.id} value={m.id}>
              {modelLabel(m)}
            </option>
          ))}
        </Select>
        <div className="mt-2 flex h-6 gap-1.5">
          {model?.euHosted && s.euOnly && s.euAvailable === true && (
            <Pill icon={CheckIcon} className="bg-pane!">
              EU-Region
            </Pill>
          )}
          {model?.zeroRetention && (
            <Pill icon={CheckIcon} className="bg-pane!">
              Keine Speicherung
            </Pill>
          )}
        </div>
        {(regionBlocked || !s.euOnly) && (
          <RegionChoice
            blocked={regionBlocked}
            euOnly={s.euOnly}
            zeroRetention={!!model?.zeroRetention}
            onChange={(euOnly) => update.mutate({ ai: { euOnly } })}
          />
        )}
        <div className="mt-5">
          <ToggleRow label="Wichtigkeit erkennen" checked={on("detectImportance")} onChange={(v) => set("detectImportance", v)} />
          <ToggleRow label="Inhalt einordnen" checked={on("categorize")} onChange={(v) => set("categorize", v)} />
          <ToggleRow label="Kurzfassung anzeigen" checked={on("summaries")} onChange={(v) => set("summaries", v)} />
          <ToggleRow label="Schreibhilfe in Entwürfen" checked={on("writingHelp")} onChange={(v) => set("writingHelp", v)} />
        </div>
      </div>
      <div className="mt-auto pt-8">
        <div className="text-display-l">{formatCount(s.classifiedThisMonth)}</div>
        <div className="text-small text-ink-tertiary">Mails diesen Monat eingeordnet, rund USD {formatMoney(s.costThisMonthUsd)}</div>
      </div>
    </Card>
  );
}

function McpSettings({ s }: { s: Settings["mcp"] }) {
  const update = useSettingsUpdate();
  const { data: accounts = [] } = useAccounts();
  const shared = accounts.filter((a) => a.mcpAccess !== "none").length;
  const on = (key: McpPermission) => s[key];
  const set = (key: McpPermission, v: boolean) => update.mutate({ mcp: { [key]: v } });
  return (
    <Card className="flex flex-col">
      <CardTitle
        title="MCP-Zugriff"
        text="Für Codex, Claude und andere MCP-Clients. Der Server läuft lokal."
        aside={s.enabled ? s.connected ? <Pill tone="ok">Verbunden</Pill> : <Pill>Nicht verbunden</Pill> : <Pill>Aus</Pill>}
      />
      <div className="flex flex-1 flex-col">
        <div className="mt-5 mb-1.5 text-caption font-normal text-ink-tertiary">MCP-Befehl</div>
        <div className="flex h-[42px] items-center rounded-row bg-pane pr-3 pl-3.5">
          <code title={s.command} className="min-w-0 flex-1 truncate pr-3 font-sans text-body text-ink-primary select-text">
            {shortCommand(s.command)}
          </code>
          <button
            type="button"
            className="text-small text-ink-secondary hover:text-ink-primary"
            onClick={() =>
              void navigator.clipboard
                ?.writeText(s.command)
                .then(() => toast("Befehl kopiert"))
                .catch(() => toast("Kopieren ging nicht", { tone: "danger" }))
            }
          >
            Kopieren
          </button>
        </div>
        <div className="mt-[21px]">
          <ToggleRow label="Lesen und suchen" checked={on("allowRead")} onChange={(v) => set("allowRead", v)} />
          <ToggleRow label="Entwürfe schreiben" checked={on("allowDrafts")} onChange={(v) => set("allowDrafts", v)} />
          <ToggleRow label="Verschieben, archivieren, markieren" checked={on("allowOrganize")} onChange={(v) => set("allowOrganize", v)} />
          <ToggleRow label="Kontakte lesen" checked={on("allowContacts")} onChange={(v) => set("allowContacts", v)} />
          <ToggleRow label="Regeln und Blockliste ändern" checked={on("allowRules")} onChange={(v) => set("allowRules", v)} />
          <div className="flex min-h-[58px] items-center gap-4 py-2">
            <div className="min-w-0 flex-1">
              <div className="text-body text-ink-primary">Senden</div>
              <div className="text-small text-ink-tertiary">Fest ausgeschaltet. Senden kannst nur du.</div>
            </div>
            <span className="flex items-center gap-1.5 text-small text-ink-tertiary">
              <LockSimpleIcon size={15} /> Nie
            </span>
          </div>
        </div>
        <button type="button" onClick={() => openSettings("accounts")} className="mt-auto flex items-center gap-4 pt-6 text-left">
          <span className="min-w-0 flex-1">
            <span className="block text-body text-ink-primary">Konten</span>
            <span className="block text-small text-ink-tertiary">
              {shared === accounts.length ? `Alle ${accounts.length} freigegeben` : `${shared} von ${accounts.length} freigegeben`}
            </span>
          </span>
          <CaretRightIcon size={14} className="text-ink-tertiary" />
        </button>
      </div>
    </Card>
  );
}

export function ActivityList({ entries, showAccount = true }: { entries: ActivityEntry[]; showAccount?: boolean }) {
  const { data: accounts = [] } = useAccounts();
  const undo = useMutation({
    mutationFn: (id: number) => api.activityUndo(id),
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: ["activity"] });
      invalidateMail();
      toast("Rückgängig gemacht");
    },
    onError: (err) => toast(errorMessage(err), { tone: "danger" }),
  });
  return (
    <div>
      {entries.map((e) => (
        <div key={e.id} className="flex h-[38px] items-center gap-4">
          <span className={cn("min-w-0 flex-1 truncate text-body", e.undone ? "text-ink-tertiary line-through" : "text-ink-secondary")}>
            {e.actor === "rule" && <span className="text-ink-tertiary">Regel · </span>}
            {e.summary}
          </span>
          {showAccount && (
            <span className="w-28 shrink-0 truncate text-right text-caption text-ink-tertiary">
              {accounts.find((a) => a.id === e.accountId)?.name ?? ""}
            </span>
          )}
          <span className="w-[95px] shrink-0 text-right text-caption text-ink-tertiary">{relativeTime(e.at)}</span>
          <span className="min-w-[67px] shrink-0 text-right">
            {e.undoable && !e.undone ? (
              <button
                type="button"
                disabled={undo.isPending}
                onClick={() => undo.mutate(e.id)}
                className="text-small font-medium text-ink-primary hover:underline disabled:opacity-40"
              >
                Rückgängig
              </button>
            ) : (
              e.undone && <span className="text-caption text-ink-tertiary">Erledigt</span>
            )}
          </span>
        </div>
      ))}
    </div>
  );
}

export function AiSection() {
  const { data: settings, isError, error, refetch } = useSettings();
  const [all, setAll] = useState(false);
  const activityQuery = useActivity(all ? 100 : 20);
  const activity = activityQuery.data ?? [];
  const shownActivity = all ? activity : activity.filter((e) => e.actor === "mcp").slice(0, 3);
  if (!settings)
    return isError ? (
      <>
        <SectionHeader title="KI" />
        <LoadError what="Die Einstellungen" error={error} onRetry={() => void refetch()} />
      </>
    ) : null;
  return (
    <>
      <SectionHeader title="KI" />
      <div className="mt-6 grid min-h-[596px] grid-cols-2 gap-4">
        <BuiltInAi s={settings.ai} />
        <McpSettings s={settings.mcp} />
      </div>
      <div className="mt-[22px] mb-1 flex items-center">
        <h2 className="flex-1 text-heading">{all ? "Alle Aktivität" : "MCP-Aktivität"}</h2>
        <button type="button" onClick={() => setAll((v) => !v)} className="text-small text-ink-secondary hover:text-ink-primary">
          {all ? "Weniger anzeigen" : "Alles anzeigen"}
        </button>
      </div>
      {activityQuery.isError ? (
        <LoadError what="Die Aktivität" error={activityQuery.error} onRetry={() => void activityQuery.refetch()} />
      ) : shownActivity.length ? (
        <ActivityList entries={shownActivity} />
      ) : (
        <p className="py-2 text-body text-ink-tertiary">Über MCP wurden noch keine Änderungen vorgenommen.</p>
      )}
    </>
  );
}
