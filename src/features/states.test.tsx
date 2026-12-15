import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import { StrictMode } from "react";
import { App } from "../App";
import { setApiAdapter } from "../lib/api";
import { createMockApi } from "../lib/api/mock";
import { queryClient } from "../lib/query";
import { ui } from "../lib/store";
import { renderApp } from "../test/render";

async function inbox() {
  const box = await screen.findByRole("listbox", { name: "Unterhaltungen" });
  return box;
}

describe("states of the real backend", () => {
  it("explains why a valid key cannot run the inbox review in EU-only mode", async () => {
    const user = userEvent.setup();
    const { mock } = renderApp({}, (m) => {
      Object.assign(m.state.settings.ai, { euOnly: true, euAvailable: false, enabled: false });
    });
    await screen.findAllByText("Jonas Brunner");
    await user.click(screen.getByRole("button", { name: "Posteingang prüfen" }));
    const review = within(await screen.findByRole("dialog", { name: "Posteingang prüfen" }));
    expect(review.getByText(/Für diesen Schlüssel ist der EU-Zugang gesperrt/)).toBeInTheDocument();
    expect(review.getByRole("button", { name: "Prüfung starten" })).toBeDisabled();
    await user.click(review.getByRole("button", { name: "KI-Einstellungen öffnen" }));
    expect(await screen.findByRole("heading", { name: "KI" })).toBeInTheDocument();
    expect(await screen.findByText("Dieser Schlüssel erreicht die EU-Region nicht")).toBeInTheDocument();
    expect(screen.getByText(/Business oder Enterprise/)).toBeInTheDocument();
    expect(screen.queryByText("EU-Region")).not.toBeInTheDocument();
    expect(screen.getByText("MCP-Zugriff")).toBeInTheDocument();

    await user.click(screen.getByRole("switch", { name: "Ausserhalb der EU erlauben" }));
    await waitFor(() => expect(mock.state.settings.ai.euOnly).toBe(false));
    await waitFor(() => expect(screen.queryByText("Dieser Schlüssel erreicht die EU-Region nicht")).not.toBeInTheDocument());
    expect(screen.getByRole("switch", { name: "Ausserhalb der EU erlauben" })).toHaveAttribute("aria-checked", "true");
    expect(screen.getByText("Keine Speicherung gilt weiterhin.")).toBeInTheDocument();
    expect(mock.state.settings.ai.enabled).toBe(true);
  });

  it("can refresh EU access without re-entering the key or changing regions", async () => {
    const user = userEvent.setup();
    const { mock } = renderApp({}, (m) => {
      Object.assign(m.state.settings.ai, { euOnly: true, euAvailable: false, enabled: false });
      m.settingsCheckOpenRouterKey = async () => {
        Object.assign(m.state.settings.ai, { euAvailable: true, enabled: true });
        return await m.settingsGet();
      };
    });
    await screen.findAllByText("Jonas Brunner");
    await user.click(screen.getAllByRole("button", { name: "Einstellungen" })[0]);
    await user.click(await screen.findByRole("button", { name: "Zugang prüfen" }));
    expect(await screen.findByText("OpenRouter-Schlüssel gültig. EU-Zugang bestätigt.")).toBeInTheDocument();
    expect(screen.queryByText("Dieser Schlüssel erreicht die EU-Region nicht")).not.toBeInTheDocument();
    expect(mock.state.settings.ai.euOnly).toBe(true);
  });

  it("claims nothing about the region before the key was checked", async () => {
    const user = userEvent.setup();
    renderApp({}, (m) => Object.assign(m.state.settings.ai, { euAvailable: null }));
    await screen.findAllByText("Jonas Brunner");
    await user.click(screen.getAllByRole("button", { name: "Einstellungen" })[0]);
    await screen.findByText("Eingebaute KI");
    expect(screen.queryByText(/EU-Region nicht/)).not.toBeInTheDocument();
    expect(screen.queryByRole("switch", { name: "Ausserhalb der EU erlauben" })).not.toBeInTheDocument();
  });

  it("shows import notes and lets one refused account be tried again", async () => {
    const user = userEvent.setup();
    const { mock } = renderApp({ scenario: "firstrun" });
    const notes = await screen.findByRole("list", { name: "Hinweise zum Import" });
    expect(within(notes).getByText("Arbeit: Anmeldung über OAuth wird nicht unterstützt, übersprungen.")).toBeInTheDocument();

    await user.type(screen.getByLabelText("Passwort für Atelier Nord"), "geheim");
    await user.type(screen.getByLabelText("Passwort für Privat"), "falsch");
    await user.click(screen.getByRole("button", { name: "Importieren" }));
    expect(await screen.findByText("Anmeldung fehlgeschlagen. Prüfe das Passwort.")).toBeInTheDocument();
    const privat = screen.getByLabelText("Passwort für Privat");
    expect(privat).toHaveAttribute("aria-invalid", "true");
    expect(privat).toHaveValue("");
    await waitFor(() => expect(privat).toHaveFocus());
    expect(screen.getByText("1 von 5 verbunden")).toBeInTheDocument();

    await user.type(privat, "richtig{Enter}");
    await screen.findByText("2 von 5 verbunden");
    expect(mock.state.accounts.filter((a) => a.name === "Privat")).toHaveLength(1);
    expect(screen.queryByText("Anmeldung fehlgeschlagen. Prüfe das Passwort.")).not.toBeInTheDocument();
  });

  it("asks for a missing password right where the problem shows", async () => {
    const user = userEvent.setup();
    const { mock } = renderApp({ scenario: "trouble" });
    const notices = await screen.findByRole("status", { name: "Kontostatus" });
    expect(within(notices).getByText(/braucht das Passwort neu/)).toBeInTheDocument();
    expect(within(notices).getByText(/Zertifikat abgelaufen/)).toBeInTheDocument();
    expect(within(notices).getByText(/Tramhaus ist offline/)).toBeInTheDocument();

    await user.click(within(notices).getByRole("button", { name: "Passwort eingeben" }));
    const dialog = await screen.findByRole("dialog");
    await user.type(within(dialog).getByLabelText("Passwort für Wanderlog"), "falsch{Enter}");
    expect(await within(dialog).findByRole("alert")).toHaveTextContent(/Anmeldung fehlgeschlagen/);
    await user.type(within(dialog).getByLabelText("Passwort für Wanderlog"), "geheim{Enter}");
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(mock.state.accounts.find((a) => a.name === "Wanderlog")!.state.kind).toBe("ok");
    await waitFor(() => expect(screen.queryByText(/braucht das Passwort neu/)).not.toBeInTheDocument());
  });

  it("reports a refused change and shows the rolled-back list", async () => {
    const user = userEvent.setup();
    const { mock } = renderApp();
    const box = await inbox();
    await within(box).findByText("Jonas Brunner");
    mock.failNextAction("Verschieben auf dem Server fehlgeschlagen: Ordner gesperrt.");
    await user.keyboard("je");
    expect(await screen.findByText("Atelier Nord: Verschieben auf dem Server fehlgeschlagen: Ordner gesperrt.")).toBeInTheDocument();
    expect(await within(box).findByText("Jonas Brunner")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Rückgängig" })).not.toBeInTheDocument();
  });

  it("keeps the open thread through a first sync and never lists a thread twice", async () => {
    const user = userEvent.setup();
    const { mock } = renderApp({ scenario: "empty", syncTick: 25 });
    expect(await screen.findByText("Deine Mails werden geladen")).toBeInTheDocument();
    mock.startFirstSync();
    const box = await inbox();
    await user.click(await within(box).findByText("Jonas Brunner", {}, { timeout: 3000 }));
    const opened = ui.get().openThreadId;
    await waitFor(() => expect(mock.state.accounts.every((a) => a.state.kind === "ok")).toBe(true), { timeout: 5000 });
    await waitFor(() => expect(screen.queryByText("Deine Mails werden geladen")).not.toBeInTheDocument());
    expect(ui.get().openThreadId).toBe(opened);
    const ids = within(box)
      .getAllByRole("option")
      .map((o) => o.getAttribute("data-thread-id"));
    expect(new Set(ids).size).toBe(ids.length);
  });

  it("shows a quiet placeholder while a body downloads, then the text", async () => {
    const user = userEvent.setup();
    renderApp({ bodyDelay: 400 });
    await inbox();
    await user.keyboard("{Meta>}k{/Meta}");
    await user.keyboard("Board-Meeting");
    await user.click(await screen.findByRole("option", { name: /Kurzes Update vor dem Board-Meeting/ }));
    expect(await screen.findByLabelText("Inhalt wird geladen")).toBeInTheDocument();
    expect(await screen.findByText(/aktuellen Nutzerzahlen/, {}, { timeout: 2000 })).toBeInTheDocument();
    expect(screen.queryByLabelText("Inhalt wird geladen")).not.toBeInTheDocument();
  });

  it("renders a model-written summary as text, never as HTML", async () => {
    const user = userEvent.setup();
    renderApp({}, (m) => {
      const sbb = [...m.state.messages.values()].find((x) => x.subject.startsWith("Fahrplanwechsel"))!;
      sbb.summary = '<b>fett</b><img src="x" alt="angriff">';
    });
    const box = await inbox();
    await user.click(await within(box).findByText(/Fahrplanwechsel am 13/));
    const line = await screen.findByText(/Kurz gesagt:/);
    expect(line).toHaveTextContent('Kurz gesagt: <b>fett</b><img src="x" alt="angriff">');
    expect(line.querySelector("b, img")).toBeNull();
  });

  it("receives backend events under StrictMode, which subscribes twice", async () => {
    const mock = createMockApi({ latency: 0 });
    setApiAdapter(mock);
    queryClient.clear();
    ui.reset();
    render(
      <StrictMode>
        <App />
      </StrictMode>,
    );
    const box = await inbox();
    await within(box).findByText("Jonas Brunner");
    mock.simulateIncoming();
    expect(await within(box).findByText("Kurze Frage zum Flyer")).toBeInTheDocument();
  });

  it("says so when a search finds nothing", async () => {
    const user = userEvent.setup();
    renderApp();
    await inbox();
    await user.keyboard("{Meta>}k{/Meta}");
    await user.keyboard("xyzzy");
    expect(await screen.findByText("Nichts gefunden für «xyzzy».")).toBeInTheDocument();
  });
});
