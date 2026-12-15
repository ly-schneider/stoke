import { ArrowsClockwiseIcon, GearSixIcon, MagnifyingGlassIcon, NotePencilIcon, PencilSimpleIcon } from "@phosphor-icons/react";
import { lazy, Suspense, useEffect } from "react";
import { ContextMenus } from "../../components/ContextMenu";
import { Toasts } from "../../components/Overlay";
import { api, errorMessage } from "../../lib/api";
import { openSift, toast, ui, useUi } from "../../lib/store";
import { siftAccountFor } from "../sift/entry";
import { openNewCompose } from "../compose/openCompose";
import { Compose } from "../compose/Compose";
import { handleContactsKey } from "../contacts/hotkeys";
import { CommandPalette } from "../palette/CommandPalette";
import { handleMailKey } from "../mail/hotkeys";
import { ThreadList } from "../mail/ThreadList";
import { Reader } from "../mail/Reader";
import { PasswordPrompt } from "./PasswordPrompt";
import { PaneResize, usePaneWidths } from "./PaneResize";
import { Sidebar } from "./Sidebar";

const ContactsScreen = lazy(() => import("../contacts/ContactsScreen").then((module) => ({ default: module.ContactsScreen })));
const SettingsScreen = lazy(() => import("../settings/SettingsScreen").then((module) => ({ default: module.SettingsScreen })));
const SiftScreen = lazy(() => import("../sift/SiftScreen").then((module) => ({ default: module.SiftScreen })));

export function isTypingTarget(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  return target.isContentEditable || ["INPUT", "TEXTAREA", "SELECT"].includes(target.tagName);
}

function useGlobalKeys() {
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.defaultPrevented || e.isComposing) return;
      const s = ui.get();
      const mod = e.metaKey || e.ctrlKey;
      const key = e.key;

      if (mod && !e.shiftKey && !s.compose && s.passwordFor === null && (key.toLowerCase() === "k" || key.toLowerCase() === "f")) {
        if (!s.paletteOpen && document.querySelector('[role="menu"], [role="dialog"]')) return;
        e.preventDefault();
        ui.set({ paletteOpen: !s.paletteOpen });
        return;
      }
      if (s.compose || s.paletteOpen || s.passwordFor !== null || isTypingTarget(e.target)) return;
      if (document.querySelector('[role="menu"], [role="dialog"]')) return;

      if (mod && key === ",") {
        e.preventDefault();
        ui.set({ screen: "settings" });
        return;
      }
      if (mod && e.shiftKey && key.toLowerCase() === "s") {
        e.preventDefault();
        if (s.screen === "sift") ui.set({ screen: "mail" });
        else openSift(siftAccountFor(s.view));
        return;
      }
      if (!e.altKey && key.toLowerCase() === "n") {
        e.preventDefault();
        if (mod && e.shiftKey) void api.syncNow(null).catch((err) => toast(errorMessage(err), { tone: "danger" }));
        else void openNewCompose();
        return;
      }

      if (s.screen === "mail") {
        const inReader = (e.target as HTMLElement | null)?.closest?.("#reader-scroll");
        if (inReader && ["ArrowUp", "ArrowDown", " ", "PageUp", "PageDown", "Home", "End"].includes(key)) return;
        if (handleMailKey(e)) e.preventDefault();
      } else if (s.screen === "contacts") {
        if (handleContactsKey(e)) e.preventDefault();
      } else if (s.screen === "settings" && key === "Escape" && s.editing) {
        ui.set({ editing: null });
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);
}

/** Overlay title bar: Tauri draws the traffic lights; these strips let the window be dragged. */
function DragRegions({ navigationWidth }: { navigationWidth: number }) {
  return (
    <>
      <div data-tauri-drag-region className="fixed inset-x-0 top-0 z-20 h-2" />
      <div data-tauri-drag-region className="fixed top-0 left-0 z-20 h-[48px]" style={{ width: navigationWidth + 8 }} />
    </>
  );
}

export function Shell() {
  useGlobalKeys();
  const screen = useUi((s) => s.screen);
  const compose = useUi((s) => s.compose);
  const paletteOpen = useUi((s) => s.paletteOpen);
  const widths = usePaneWidths(screen !== "settings");
  const navigation = widths("navigation");
  const list = widths("list");

  return (
    <ContextMenus fallback={() => compose || paletteOpen || ui.get().passwordFor !== null ? [] : [[
      { label: "Neue Nachricht", icon: NotePencilIcon, hint: "N", run: () => void openNewCompose() },
      { label: "Entwurf mit KI", icon: PencilSimpleIcon, run: () => void openNewCompose({ startAi: true }) },
      { label: "Suchen", icon: MagnifyingGlassIcon, hint: "⌘K", run: () => ui.set({ paletteOpen: true }) },
    ], [
      { label: "Alle Konten aktualisieren", icon: ArrowsClockwiseIcon, run: () => void api.syncNow(null).catch((err) => toast(errorMessage(err), { tone: "danger" })) },
      { label: "Einstellungen", icon: GearSixIcon, hint: "⌘,", run: () => ui.set({ screen: "settings" }) },
    ]]}>
    {screen === "sift" ? (
      <>
        <Suspense fallback={<div data-tauri-drag-region className="h-full bg-window" />}>
          <SiftScreen />
        </Suspense>
        {compose && <Compose key={compose.draftId} draftId={compose.draftId} startAi={compose.startAi} />}
        {paletteOpen && <CommandPalette />}
        <PasswordPrompt />
        <Toasts />
      </>
    ) : (
    <div className="flex h-full gap-2 bg-window p-2">
      <DragRegions navigationWidth={navigation.width} />
      <Sidebar width={navigation.width} />
      <PaneResize label="Breite der Navigation" controls="navigation" {...navigation} />
      {screen === "mail" && (
        <>
          <ThreadList width={list.width} />
          <PaneResize label="Breite der Nachrichtenliste" controls="thread-list-pane" {...list} />
          <Reader />
        </>
      )}
      <Suspense fallback={null}>
        {screen === "contacts" && <ContactsScreen listWidth={list.width} divider={
          <PaneResize label="Breite der Kontaktliste" controls="contact-list-pane" {...list} />
        } />}
        {screen === "settings" && <SettingsScreen />}
      </Suspense>
      {compose && <Compose key={compose.draftId} draftId={compose.draftId} startAi={compose.startAi} />}
      {paletteOpen && <CommandPalette />}
      <PasswordPrompt />
      <Toasts />
    </div>
    )}
    </ContextMenus>
  );
}
