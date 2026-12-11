import { CaretRightIcon, CheckIcon, KeyIcon, LockSimpleIcon } from "@phosphor-icons/react";
import { useMutation } from "@tanstack/react-query";
import { useState } from "react";
import { Button, cn, Pill } from "../../components/ui";
import { api, errorMessage, type ActivityEntry, type Settings, type SettingsPatch } from "../../lib/api";
import { formatCount, formatMoney, relativeTime } from "../../lib/format";
import { invalidateMail, keys, queryClient, useAccounts, useActivity, useSettings } from "../../lib/query";
import { openSettings, toast } from "../../lib/store";
import { Card, CardTitle, SectionHeader, Select, ToggleRow } from "./parts";

const AI_FEATURES = ["detectImportance", "categorize", "summaries", "writingHelp"] as const;
const MCP_FEATURES = ["allowRead", "allowDrafts", "allowOrganize", "allowContacts", "allowRules"] as const;

/** Models offered for the built-in AI. EU and no-retention flags shown as pills. */
export const MODELS: { id: string; label: string; eu: boolean; noRetention: boolean }[] = [
  { id: "mistralai/mistral-small-3.2-24b-instruct", label: "Mistral Small", eu: true, noRetention: true },
  { id: "mistralai/mistral-medium-3.1", label: "Mistral Medium", eu: true, noRetention: true },
  { id: "google/gemini-2.5-flash-lite", label: "Gemini Flash Lite", eu: false, noRetention: false },
];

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

function KeyField({ hasKey }: { hasKey: boolean }) {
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
      <span className="min-w-0 flex-1 truncate text-body tracking-wide">sk-or-v1-••••••••••••</span>
      <span className="hidden gap-1 group-hover:flex group-focus-within:flex">
        <Button size="sm" variant="soft" onClick={() => setEditing(true)}>
          Ändern
        </Button>
        <Button size="sm" variant="ghost" onClick={() => setKey.mutate(null)}>
          Entfernen
        </Button>
      </span>
      <Pill tone="ok" className="group-hover:hidden group-focus-within:hidden">
        Gespeichert
      </Pill>
    </div>
  );
}

function BuiltInAi({ s }: { s: Settings["ai"] }) {
  const update = useSettingsUpdate();
  const model = MODELS.find((m) => m.id === s.model);
  // No separate master switch in the design: the AI counts as on while any
  // feature is on. Turning one on from "off" leaves the others off.
  const on = (key: (typeof AI_FEATURES)[number]) => s.enabled && s[key];
  const set = (key: (typeof AI_FEATURES)[number], v: boolean) => {
    const next = Object.fromEntries(AI_FEATURES.map((k) => [k, k === key ? v : on(k)])) as Record<(typeof AI_FEATURES)[number], boolean>;
    update.mutate({ ai: { ...next, enabled: Object.values(next).some(Boolean) } });
  };
  return (
    <Card className="flex flex-col">
      <CardTitle title="Eingebaute KI" text="Sortiert neue Mails und hilft beim Schreiben." />
      <div>
        <div className="mt-5 mb-1.5 text-caption font-normal text-ink-tertiary">OpenRouter-Schlüssel</div>
        <KeyField hasKey={s.hasApiKey} />
        <div className="mt-[21px] mb-1.5 text-caption font-normal text-ink-tertiary">Modell</div>
        <Select aria-label="Modell" value={s.model} onChange={(e) => update.mutate({ ai: { model: e.target.value } })}>
          {!model && <option value={s.model}>{s.model}</option>}
          {MODELS.map((m) => (
            <option key={m.id} value={m.id}>
              {m.label}
            </option>
          ))}
        </Select>
        <div className="mt-2 flex h-6 gap-1.5">
          {model?.eu && (
            <Pill icon={CheckIcon} className="bg-pane!">
              EU-Region
            </Pill>
          )}
          {model?.noRetention && (
            <Pill icon={CheckIcon} className="bg-pane!">
              Keine Speicherung
            </Pill>
          )}
        </div>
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

function ClaudeMcp({ s }: { s: Settings["mcp"] }) {
  const update = useSettingsUpdate();
  const { data: accounts = [] } = useAccounts();
  const shared = accounts.filter((a) => a.mcpAccess !== "none").length;
  const on = (key: (typeof MCP_FEATURES)[number]) => s.enabled && s[key];
  const set = (key: (typeof MCP_FEATURES)[number], v: boolean) => {
    const next = Object.fromEntries(MCP_FEATURES.map((k) => [k, k === key ? v : on(k)])) as Record<(typeof MCP_FEATURES)[number], boolean>;
    update.mutate({ mcp: { ...next, enabled: Object.values(next).some(Boolean) } });
  };
  return (
    <Card className="flex flex-col">
      <CardTitle
        title="Claude über MCP"
        text="Läuft lokal auf deinem Mac."
        aside={s.enabled ? s.connected ? <Pill tone="ok">Verbunden</Pill> : <Pill>Nicht verbunden</Pill> : <Pill>Aus</Pill>}
      />
      <div className="flex flex-1 flex-col">
        <div className="mt-5 mb-1.5 text-caption font-normal text-ink-tertiary">Befehl für Claude</div>
        <div className="flex h-[42px] items-center rounded-row bg-pane pr-3 pl-3.5">
          <code className="flex-1 font-sans text-body text-ink-primary select-text">{s.command}</code>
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
  const { data: settings } = useSettings();
  const [all, setAll] = useState(false);
  const { data: activity = [] } = useActivity(all ? 100 : 20);
  const fromClaude = all ? activity : activity.filter((e) => e.actor === "mcp").slice(0, 3);
  if (!settings) return null;
  return (
    <>
      <SectionHeader title="KI & Claude" text="Die eingebaute KI sortiert. Claude arbeitet über MCP mit deinen Mails." />
      <div className="mt-6 grid min-h-[596px] grid-cols-2 gap-4">
        <BuiltInAi s={settings.ai} />
        <ClaudeMcp s={settings.mcp} />
      </div>
      <div className="mt-[22px] mb-1 flex items-center">
        <h2 className="flex-1 text-heading">{all ? "Alle Aktivität" : "Aktivität von Claude"}</h2>
        <button type="button" onClick={() => setAll((v) => !v)} className="text-small text-ink-secondary hover:text-ink-primary">
          {all ? "Weniger anzeigen" : "Alles anzeigen"}
        </button>
      </div>
      {fromClaude.length ? (
        <ActivityList entries={fromClaude} />
      ) : (
        <p className="py-2 text-body text-ink-tertiary">Claude hat noch nichts geändert.</p>
      )}
    </>
  );
}
