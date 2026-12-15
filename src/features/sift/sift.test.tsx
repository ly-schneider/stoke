import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import type { MockApi } from "../../lib/api/mock";
import { ui } from "../../lib/store";
import { renderApp } from "../../test/render";

async function openSift(user: ReturnType<typeof userEvent.setup>) {
  await user.click(await screen.findByRole("button", { name: /^Sichten/ }));
  return within(await screen.findByRole("main", { name: "Sichten" }));
}

const inboxThreadsFrom = (mock: MockApi, email: string) =>
  [...mock.state.messages.values()].filter(
    (m) => m.from.email === email && mock.state.folders.find((f) => f.id === m.folderId)?.role === "inbox",
  ).length;

describe("Sichten", () => {
  it("clears a whole sender with one key and shows what the owner did with it before", async () => {
    const user = userEvent.setup();
    const { mock } = renderApp({ scenario: "backlog" });
    const apply = vi.spyOn(mock, "siftApply");
    const stage = await openSift(user);

    expect(await stage.findByRole("heading", { name: "Galaxus" })).toBeInTheDocument();
    expect(stage.getByText("3 von 64")).toBeInTheDocument();
    const suggestion = within(stage.getByRole("region", { name: "Vorschlag" }));
    expect(suggestion.getByText("Abbestellen und löschen")).toBeInTheDocument();
    expect(suggestion.getByText("Aus deinem Verlauf")).toBeInTheDocument();

    await user.keyboard("{Enter}");
    expect(await stage.findByRole("heading", { name: "Morgenpost Briefing" })).toBeInTheDocument();
    await waitFor(() => expect(apply).toHaveBeenCalledTimes(1));
    const [input] = apply.mock.calls[0];
    expect(input.decision).toEqual({ kind: "unsubscribe" });
    expect(input.targets).toHaveLength(64);
    expect(input.senderEmail).toBe("newsletter@galaxus.example");
    expect(stage.getByText("Galaxus: abbestellt, 64 Mails gelöscht")).toBeInTheDocument();
    await waitFor(() => expect(inboxThreadsFrom(mock, "newsletter@galaxus.example")).toBe(0));
  });

  it("takes the last decision back with Z and shows the card again", async () => {
    const user = userEvent.setup();
    const { mock } = renderApp({ scenario: "backlog" });
    const undo = vi.spyOn(mock, "activityUndo");
    const stage = await openSift(user);
    await stage.findByRole("heading", { name: "Galaxus" });

    await user.keyboard("e");
    await stage.findByRole("heading", { name: "Morgenpost Briefing" });
    await waitFor(() => expect(inboxThreadsFrom(mock, "newsletter@galaxus.example")).toBe(0));
    await user.keyboard("z");
    expect(await stage.findByRole("heading", { name: "Galaxus" })).toBeInTheDocument();
    await waitFor(() => expect(undo).toHaveBeenCalledTimes(1));
    expect(inboxThreadsFrom(mock, "newsletter@galaxus.example")).toBe(64);
  });

  it("makes a decision permanent with shift: archive now and a rule for future mail", async () => {
    const user = userEvent.setup();
    const { mock } = renderApp({ scenario: "backlog" });
    const apply = vi.spyOn(mock, "siftApply");
    const stage = await openSift(user);
    await stage.findByRole("heading", { name: "Galaxus" });

    await user.keyboard("3");
    expect(await stage.findByRole("heading", { name: "Stripe" })).toBeInTheDocument();
    await user.keyboard("{Shift>}E{/Shift}");
    await waitFor(() => expect(apply).toHaveBeenCalledTimes(1));
    expect(apply.mock.calls[0][0]).toMatchObject({ decision: { kind: "archive" }, future: true, senderEmail: "receipts@stripe.example" });
    await waitFor(() =>
      expect(mock.state.rules).toContainEqual(
        expect.objectContaining({
          name: "Sichten: Stripe",
          conditions: [{ field: "from", op: "equals", value: "receipts@stripe.example" }],
          actions: [{ kind: "archive" }],
        }),
      ),
    );
    expect(stage.getByText("Stripe: 30 Mails archiviert, auch künftig")).toBeInTheDocument();
  });

  it("files mail into the folder the owner always used, through the picker as well", async () => {
    const user = userEvent.setup();
    const { mock } = renderApp({ scenario: "backlog" });
    const apply = vi.spyOn(mock, "siftApply");
    const stage = await openSift(user);
    await stage.findByRole("heading", { name: "Galaxus" });
    await user.keyboard("3");
    await stage.findByRole("heading", { name: "Stripe" });
    await user.keyboard("jj");
    expect(await stage.findByRole("heading", { name: "Infomaniak" })).toBeInTheDocument();
    const suggestion = within(stage.getByRole("region", { name: "Vorschlag" }));
    expect(suggestion.getByText("Nach «Rechnungen»")).toBeInTheDocument();
    expect(suggestion.getByText("Du legst sie in «Rechnungen» ab")).toBeInTheDocument();

    await user.keyboard("m");
    const picker = within(await screen.findByRole("dialog", { name: "Verschieben nach" }));
    await user.type(picker.getByRole("textbox", { name: "Ordner suchen" }), "Rech");
    await user.keyboard("{Enter}");
    await waitFor(() => expect(apply).toHaveBeenCalledTimes(1));
    const rechnungen = mock.state.folders.find((f) => f.accountId === 1 && f.name === "Rechnungen")!;
    expect(apply.mock.calls[0][0].decision).toEqual({ kind: "move", folderId: rechnungen.id });
  });

  it("accepts every sure suggestion of a section after confirming, and leaves the rest", async () => {
    const user = userEvent.setup();
    const { mock } = renderApp({ scenario: "backlog" });
    const apply = vi.spyOn(mock, "siftApply");
    const stage = await openSift(user);
    await stage.findByRole("heading", { name: "Galaxus" });

    await user.keyboard("{Shift>}{Enter}{/Shift}");
    const dialog = within(await screen.findByRole("dialog", { name: "182 Mails auf einmal sichten?" }));
    expect(dialog.getByText("Abbestellen und löschen")).toBeInTheDocument();
    expect(dialog.getByText("7 Karten bleiben zum Entscheiden.")).toBeInTheDocument();
    expect(apply).not.toHaveBeenCalled();
    await user.click(dialog.getByRole("button", { name: /Übernehmen/ }));

    await waitFor(() => expect(apply).toHaveBeenCalledTimes(5));
    // Bergsport only offers a website to unsubscribe, so it waits for its own decision.
    expect(await stage.findByRole("heading", { name: "Bergsport Magazin" })).toBeInTheDocument();
    expect(apply.mock.calls.every(([input]) => !input.future)).toBe(true);
  });

  it("does not offer what a card cannot do", async () => {
    const user = userEvent.setup();
    const { mock } = renderApp({ scenario: "backlog" });
    const apply = vi.spyOn(mock, "siftApply");
    const stage = await openSift(user);
    await stage.findByRole("heading", { name: "Galaxus" });
    await user.keyboard("2");
    await stage.findByRole("heading", { name: "GitHub" });
    await user.keyboard("j");
    expect(await stage.findByRole("heading", { name: "Linear" })).toBeInTheDocument();
    const bar = within(stage.getByRole("toolbar", { name: "Entscheiden" }));
    expect(bar.getByRole("button", { name: /^Abbestellen/ })).toBeDisabled();
    await user.keyboard("u");
    expect(apply).not.toHaveBeenCalled();
  });

  it("asks the AI only about unclear cards, a batch ahead of the cursor", async () => {
    const user = userEvent.setup();
    const { mock } = renderApp({ scenario: "backlog" });
    const assess = vi.spyOn(mock, "siftAssess");
    const stage = await openSift(user);
    await stage.findByRole("heading", { name: "Galaxus" });
    await user.keyboard("5");
    await waitFor(() => expect(assess).toHaveBeenCalled());
    const ids = assess.mock.calls[0][0];
    expect(ids.length).toBeGreaterThan(0);
    expect(ids.length).toBeLessThanOrEqual(12);
    expect(await stage.findByText(/Vorschlag der KI/)).toBeInTheDocument();
  });

  it("works without the AI and says what is missing", async () => {
    const user = userEvent.setup();
    const { mock } = renderApp({ scenario: "backlog" }, (m) => {
      Object.assign(m.state.settings.ai, { hasApiKey: false, enabled: false });
    });
    const assess = vi.spyOn(mock, "siftAssess");
    const stage = await openSift(user);
    await stage.findByRole("heading", { name: "Galaxus" });
    await user.keyboard("6");
    await stage.findByText(/Personen · 1 von/);
    expect(screen.getByText(/Für unklare Mails fehlt die KI/)).toBeInTheDocument();
    expect(assess).not.toHaveBeenCalled();
  });

  it("keeps a thread open when it changed after the queue was built", async () => {
    const user = userEvent.setup();
    const { mock } = renderApp({ scenario: "backlog" });
    const stage = await openSift(user);
    await stage.findByRole("heading", { name: "Galaxus" });
    // A new mail lands in one of Galaxus' threads while the card is shown.
    const galaxus = [...mock.state.messages.values()].find((m) => m.from.email === "newsletter@galaxus.example")!;
    mock.state.messages.set(999_999, { ...galaxus, id: 999_999, date: galaxus.date + 1 });

    await user.keyboard("{Delete}");
    expect(await screen.findByText(/1 Unterhaltung hat sich inzwischen geändert und bleibt offen/)).toBeInTheDocument();
    const inbox = mock.state.folders.find((f) => f.accountId === galaxus.accountId && f.role === "inbox")!;
    expect(mock.state.messages.get(999_999)?.folderId).toBe(inbox.id);
    expect(inboxThreadsFrom(mock, "newsletter@galaxus.example")).toBe(2);
  });

  it("opens with ⌘⇧S, previews with the space bar without marking read, and leaves with Esc", async () => {
    const user = userEvent.setup();
    const { mock } = renderApp();
    await screen.findAllByText("Jonas Brunner");
    await user.keyboard("{Meta>}{Shift>}s{/Shift}{/Meta}");
    const stage = within(await screen.findByRole("main", { name: "Sichten" }));
    await screen.findByRole("progressbar", { name: "Gesichtet" });
    await stage.findByRole("region", { name: "Vorschlag" });
    await user.keyboard("6");
    expect(await stage.findByRole("heading", { name: "Offerte Website-Relaunch: zwei Rückfragen" })).toBeInTheDocument();
    const unread = [...mock.state.messages.values()].filter((m) => !m.seen).length;

    await user.keyboard(" ");
    expect(await screen.findByRole("region", { name: "Vorschau" })).toBeInTheDocument();
    expect([...mock.state.messages.values()].filter((m) => !m.seen).length).toBe(unread);
    await user.keyboard("{Escape}");
    expect(screen.queryByRole("region", { name: "Vorschau" })).not.toBeInTheDocument();
    await user.keyboard("{Escape}");
    await waitFor(() => expect(ui.get().screen).toBe("mail"));
  });

  it("puts a card off with S and a choice from the list", async () => {
    const user = userEvent.setup();
    const { mock } = renderApp({ scenario: "backlog" });
    const apply = vi.spyOn(mock, "siftApply");
    const stage = await openSift(user);
    await stage.findByRole("heading", { name: "Galaxus" });
    await user.keyboard("s");
    const picker = within(await screen.findByRole("dialog", { name: "Auf später legen" }));
    expect(picker.getAllByRole("option").length).toBeGreaterThan(1);
    await user.keyboard("1");
    await waitFor(() => expect(apply).toHaveBeenCalledTimes(1));
    const decision = apply.mock.calls[0][0].decision;
    expect(decision.kind).toBe("snooze");
    expect(decision.kind === "snooze" && decision.until > Date.now()).toBe(true);
  });

  it("answers a person straight from the card with R", async () => {
    const user = userEvent.setup();
    const { mock } = renderApp();
    const create = vi.spyOn(mock, "draftCreate");
    const stage = await openSift(user);
    await stage.findByRole("region", { name: "Vorschlag" });
    await user.keyboard("6");
    await stage.findByRole("heading", { name: "Offerte Website-Relaunch: zwei Rückfragen" });
    await user.keyboard("r");
    await waitFor(() => expect(create).toHaveBeenCalledWith("reply", null, expect.any(Number)));
    await waitFor(() => expect(ui.get().compose).not.toBeNull());
    expect(ui.get().screen).toBe("sift");
  });

  it("says when everything is sifted", async () => {
    const user = userEvent.setup();
    renderApp();
    const stage = await openSift(user);
    await stage.findByRole("region", { name: "Vorschlag" });
    for (let i = 0; i < 80 && !stage.queryByText("Alles gesichtet."); i++) await user.keyboard("l");
    expect(await stage.findByText("Alles gesichtet.")).toBeInTheDocument();
    expect(screen.getByRole("progressbar", { name: "Gesichtet" })).toHaveAttribute("aria-valuenow", "52");
  });
});
