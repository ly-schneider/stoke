import { act, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import { handleEvent } from "../../lib/query";
import { renderApp } from "../../test/render";
import { prepareMailHtml, linkMismatch } from "./prepareMail";

async function list() {
  const box = await screen.findByRole("listbox", { name: "Unterhaltungen" });
  await within(box).findByText("Jonas Brunner");
  return box;
}

const readerTitle = (name: string | RegExp) => screen.findByRole("heading", { level: 2, name });

describe("mailbox", () => {
  it("shows the unified inbox with title count, date groups and unread dots", async () => {
    renderApp();
    const box = await list();
    expect(screen.getByRole("heading", { level: 1 })).toHaveTextContent("Alle Posteingänge12");
    expect(within(box).getByText("Heute")).toBeInTheDocument();
    expect(within(box).getAllByText("Gestern")[0]).toHaveClass("text-caption");
    const jonasRow = within(box).getByText("Jonas Brunner").closest('[role="option"]') as HTMLElement;
    expect(jonasRow).toHaveTextContent("Offerte Website-Relaunch: zwei Rückfragen");
    expect(jonasRow).toHaveTextContent("Atelier Nord");
    expect(screen.getByRole("tab", { name: /Wichtig/ })).toHaveTextContent("3");
  });

  it("filters by tab", async () => {
    const user = userEvent.setup();
    renderApp();
    const box = await list();
    await user.click(screen.getByRole("tab", { name: "Newsletter" }));
    await waitFor(() => expect(within(box).queryByText("Jonas Brunner")).not.toBeInTheDocument());
    expect(within(box).getByText("SBB")).toBeInTheDocument();
  });

  it("moves with J and K and opens the thread in the reader", async () => {
    const user = userEvent.setup();
    renderApp();
    await list();
    await user.keyboard("j");
    expect(await readerTitle("Offerte Website-Relaunch: zwei Rückfragen")).toBeInTheDocument();
    await user.keyboard("j");
    expect(await readerTitle(/Auszahlung von CHF/)).toBeInTheDocument();
    await user.keyboard("{ArrowDown}");
    expect(await readerTitle(/Fahrplanwechsel/)).toBeInTheDocument();
    await user.keyboard("k");
    expect(await readerTitle(/Auszahlung von CHF/)).toBeInTheDocument();
  });

  it("archives with E, advances to the next thread and undoes from the toast", async () => {
    const user = userEvent.setup();
    renderApp();
    const box = await list();
    await user.keyboard("j");
    await readerTitle("Offerte Website-Relaunch: zwei Rückfragen");
    await user.keyboard("e");
    expect(await screen.findByText("Archiviert")).toBeInTheDocument();
    await waitFor(() => expect(within(box).queryByText("Jonas Brunner")).not.toBeInTheDocument());
    expect(await readerTitle(/Auszahlung von CHF/)).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Rückgängig" }));
    expect(await within(box).findByText("Jonas Brunner")).toBeInTheDocument();
  });

  it("marks the opened thread as read and U marks it unread again", async () => {
    const user = userEvent.setup();
    const { mock } = renderApp();
    await list();
    await user.keyboard("j");
    await readerTitle("Offerte Website-Relaunch: zwei Rückfragen");
    const jonasUnread = () => [...mock.state.messages.values()].some((m) => m.subject.startsWith("Offerte Website") && !m.seen);
    await waitFor(() => expect(jonasUnread()).toBe(false));
    await user.keyboard("u");
    await waitFor(() => expect(jonasUnread()).toBe(true));
  });

  it("shows the Später view in the sidebar and an error toast when a queued change fails", async () => {
    const user = userEvent.setup();
    renderApp();
    await list();
    await user.click(screen.getByRole("button", { name: "Später" }));
    expect(await screen.findByText("Nichts für später")).toBeInTheDocument();
    act(() => handleEvent({ type: "opFailed", accountId: 1, message: "Verschieben auf dem Server fehlgeschlagen." }));
    expect(await screen.findByText("Verschieben auf dem Server fehlgeschlagen.")).toBeInTheDocument();
  });

  it("selects several threads with X and acts on all of them", async () => {
    const user = userEvent.setup();
    renderApp();
    const box = await list();
    await user.keyboard("jxjx");
    expect(await screen.findByText("2 ausgewählt")).toBeInTheDocument();
    await user.keyboard("e");
    expect(await screen.findByText("2 Unterhaltungen archiviert")).toBeInTheDocument();
    await waitFor(() => expect(within(box).queryByText("Stripe")).not.toBeInTheDocument());
  });
});

describe("mail html", () => {
  it("swaps blocked images for tiles and marks cleaned links", () => {
    const { srcdoc, light } = prepareMailHtml(
      '<p>Hallo</p><img data-stoke-blocked alt="Bild" width="600" height="200"><a href="https://www.sbb.ch/x" data-stoke-cleaned="1">Fahrplan</a>',
    );
    expect(light).toBe(false);
    expect(srcdoc).toContain('class="stoke-blocked"');
    expect(srcdoc).toContain("Bild blockiert");
    expect(srcdoc).toContain("sbb.ch · Tracking-Parameter entfernt");
    expect(srcdoc).not.toContain("<script");
  });

  it("puts mail with its own backgrounds on a light card", () => {
    expect(prepareMailHtml('<table bgcolor="#f6f9fc"><tr><td>x</td></tr></table>').light).toBe(true);
    expect(prepareMailHtml('<div style="background-color: #fff">x</div>').light).toBe(true);
    expect(prepareMailHtml('<div style="background: transparent">x</div>').light).toBe(false);
  });

  it("warns when link text names another site than the target", () => {
    expect(linkMismatch("www.ubs.com", "https://login.evil.example/ubs")).toBe("login.evil.example");
    expect(linkMismatch("sbb.ch", "https://www.sbb.ch/fahrplan")).toBeNull();
    expect(linkMismatch("Hier klicken", "https://example.org")).toBeNull();
  });
});
