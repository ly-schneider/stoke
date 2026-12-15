import { CpuIcon, KeyboardIcon, LightningIcon, ShieldIcon, SlidersHorizontalIcon, UserIcon, type Icon } from "@phosphor-icons/react";
import { cn, Kbd, LoadError } from "../../components/ui";
import { useSettings } from "../../lib/query";
import { openSettings, useUi, type SettingsSection } from "../../lib/store";
import { AccountsSection } from "./AccountsSection";
import { AiSection, useSettingsUpdate } from "./AiSection";
import { Card, SectionHeader, Select, ToggleRow } from "./parts";
import { RulesSection } from "./RulesSection";

const SECTIONS: { id: SettingsSection; label: string; icon: Icon }[] = [
  { id: "accounts", label: "Konten", icon: UserIcon },
  { id: "general", label: "Allgemein", icon: SlidersHorizontalIcon },
  { id: "privacy", label: "Privatsphäre", icon: ShieldIcon },
  { id: "rules", label: "Regeln", icon: LightningIcon },
  { id: "ai", label: "KI & Claude", icon: CpuIcon },
  { id: "shortcuts", label: "Tastenkürzel", icon: KeyboardIcon },
];

function GeneralSection() {
  const { data: s, isError, error, refetch } = useSettings();
  const update = useSettingsUpdate();
  if (!s) return isError ? <LoadError what="Die Einstellungen" error={error} onRetry={() => void refetch()} /> : null;
  return (
    <>
      <SectionHeader title="Allgemein" text="Wie sich Stoke im Alltag verhält." />
      <Card className="mt-6 max-w-[720px] py-3">
        <ToggleRow
          label="Mitteilungen"
          text="Nur für Mails, die Stoke als wichtig erkennt."
          checked={s.general.notifications}
          onChange={(v) => update.mutate({ general: { notifications: v } })}
        />
        <ToggleRow
          label="Beim Öffnen als gelesen markieren"
          text="Sonst bleibt eine Mail ungelesen, bis du U drückst."
          checked={s.general.markReadOnOpen}
          onChange={(v) => update.mutate({ general: { markReadOnOpen: v } })}
        />
        <div className="flex min-h-[58px] items-center gap-4 py-2">
          <div className="min-w-0 flex-1">
            <label htmlFor="undo-send-seconds" className="text-body text-ink-primary">Senden rückgängig machen</label>
            <div className="text-small text-ink-tertiary">So lange wartet Stoke vor dem Senden.</div>
          </div>
          <Select
            id="undo-send-seconds"
            aria-label="Senden rückgängig machen"
            className="w-[132px] shrink-0"
            value={s.general.undoSendSeconds}
            onChange={(e) => update.mutate({ general: { undoSendSeconds: Number(e.target.value) } })}
          >
            <option value={0}>Aus</option>
            {[5, 10, 20, 30].map((seconds) => <option key={seconds} value={seconds}>{seconds} s</option>)}
          </Select>
        </div>
      </Card>
    </>
  );
}

function PrivacySection() {
  const { data: s, isError, error, refetch } = useSettings();
  const update = useSettingsUpdate();
  if (!s) return isError ? <LoadError what="Die Einstellungen" error={error} onRetry={() => void refetch()} /> : null;
  return (
    <>
      <SectionHeader title="Privatsphäre" text="Was Absender über dich erfahren." />
      <Card className="mt-6 max-w-[720px] py-3">
        <ToggleRow
          label="Tracker blockieren"
          text="Unsichtbare Zählpixel und Lesebestätigungen werden entfernt."
          checked={s.privacy.blockTrackers}
          onChange={(v) => update.mutate({ privacy: { blockTrackers: v } })}
        />
        <ToggleRow
          label="Bilder von aussen blockieren"
          text="Du lädst sie pro Mail oder pro Absender selbst."
          checked={s.privacy.blockRemoteImages}
          onChange={(v) => update.mutate({ privacy: { blockRemoteImages: v } })}
        />
        <ToggleRow
          label="Links bereinigen"
          text="Tracking-Parameter wie utm_source werden vor dem Öffnen entfernt."
          checked={s.privacy.cleanLinks}
          onChange={(v) => update.mutate({ privacy: { cleanLinks: v } })}
        />
      </Card>
      <p className="mt-4 max-w-[720px] text-small text-ink-tertiary">
        Absender, deren Bilder du immer lädst, findest du unter Kontakte bei «Bilder immer laden».
      </p>
    </>
  );
}

export const SHORTCUTS: [string, string[]][] = [
  ["Neue Nachricht", ["⌘", "N"]],
  ["Suchen und Befehle", ["⌘", "K"]],
  ["Link einfügen oder bearbeiten (beim Schreiben)", ["⌘", "K"]],
  ["Neue Nachrichten abrufen", ["⇧", "⌘", "N"]],
  ["Nächste und vorherige Unterhaltung", ["J", "K"]],
  ["Unterhaltung lesen", ["↵"]],
  ["Archivieren", ["E"]],
  ["Löschen", ["⌫"]],
  ["Antworten", ["⌘", "R"]],
  ["Allen antworten", ["⇧", "⌘", "R"]],
  ["Weiterleiten", ["⇧", "⌘", "F"]],
  ["Markieren", ["S"]],
  ["Gelesen oder ungelesen", ["⇧", "⌘", "U"]],
  ["Auswählen", ["X"]],
  ["Alle auswählen", ["⌘", "A"]],
  ["Senden", ["⌘", "↵"]],
  ["Schliessen", ["Esc"]],
  ["Einstellungen", ["⌘", ","]],
];

function ShortcutsSection() {
  return (
    <>
      <SectionHeader title="Tastenkürzel" text="Fast alles geht ohne Maus." />
      <Card className="mt-6 max-w-[720px] py-3">
        {SHORTCUTS.map(([label, keys]) => (
          <div key={label} className="flex h-10 items-center">
            <span className="flex-1 text-body">{label}</span>
            <span className="flex gap-1">
              {keys.map((k) => (
                <Kbd key={k} className="h-6 min-w-6 text-caption">
                  {k}
                </Kbd>
              ))}
            </span>
          </div>
        ))}
      </Card>
    </>
  );
}

export function SettingsScreen() {
  const section = useUi((s) => s.settingsSection);
  return (
    <>
      <nav className="flex w-[300px] shrink-0 flex-col rounded-pane bg-pane" aria-label="Einstellungen">
        <header data-tauri-drag-region className="flex h-[56px] shrink-0 items-center pt-5 pl-5">
          <h1 className="text-display-m">Einstellungen</h1>
        </header>
        <div className="mt-3 flex flex-col gap-0.5 px-2">
          {SECTIONS.map((s) => (
            <button
              key={s.id}
              type="button"
              aria-current={section === s.id ? "page" : undefined}
              onClick={() => openSettings(s.id)}
              className={cn(
                "flex h-9 items-center gap-2.5 rounded-control px-3 text-left text-body transition-colors",
                section === s.id
                  ? "bg-raised font-medium text-ink-primary"
                  : "text-ink-secondary hover:bg-raised/50 hover:text-ink-primary",
              )}
            >
              <s.icon size={17} className={section === s.id ? "text-ink-primary" : "text-ink-secondary"} />
              {s.label}
            </button>
          ))}
        </div>
      </nav>
      <main className="min-w-0 flex-1 overflow-y-auto rounded-pane bg-pane px-10 pt-5 pb-8">
        {section === "accounts" && <AccountsSection />}
        {section === "general" && <GeneralSection />}
        {section === "privacy" && <PrivacySection />}
        {section === "rules" && <RulesSection />}
        {section === "ai" && <AiSection />}
        {section === "shortcuts" && <ShortcutsSection />}
      </main>
    </>
  );
}
