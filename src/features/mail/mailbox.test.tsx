import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { handleEvent } from "../../lib/query";
import { renderApp } from "../../test/render";
import { MAIL_CSP, placeholderSize, prepareMailHtml, replaceFailedImages } from "./prepareMail";
import { clipLinkRect } from "./MailFrame";

async function list() {
  const box = await screen.findByRole("listbox", { name: "Unterhaltungen" });
  await within(box).findByText("Jonas Brunner");
  return box;
}

const readerTitle = (name: string | RegExp) => screen.findByRole("heading", { level: 2, name });

describe("mailbox", () => {
  it("persists the sidebar account order without changing the composer’s default sender", async () => {
    const storageKey = "stoke.sidebarAccountOrder";
    localStorage.removeItem(storageKey);
    const user = userEvent.setup();
    const { mock, unmount } = renderApp();
    try {
      const [first, second] = await mock.accountsList();
      const nav = within(await screen.findByRole("navigation"));
      const account = await nav.findByRole("button", { name: first.name });
      expect(account).toHaveAttribute("draggable", "true");
      fireEvent.contextMenu(account);
      const menu = within(screen.getByRole("menu", { name: "Kontextmenü" }));
      await user.click(menu.getByRole("menuitem", { name: "Nach unten" }));
      const order = JSON.parse(localStorage.getItem(storageKey) ?? "[]");
      expect(order.slice(0, 2)).toEqual([second.id, first.id]);
      unmount();
      renderApp();
      const newNav = within(await screen.findByRole("navigation"));
      const firstRow = await newNav.findByRole("button", { name: first.name });
      const secondRow = newNav.getByRole("button", { name: second.name });
      expect(secondRow.compareDocumentPosition(firstRow) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
      await user.click(newNav.getByRole("button", { name: /Neue Nachricht/ }));
      const composer = within(await screen.findByRole("dialog", { name: "Neue Nachricht" }));
      expect(await composer.findByRole("button", { name: new RegExp(first.email, "i") })).toBeInTheDocument();
    } finally {
      localStorage.removeItem(storageKey);
    }
  });

  it("shows every recipient and the actual sender and reply-to addresses", async () => {
    const user = userEvent.setup();
    renderApp({}, (mock) => {
      const original = [...mock.state.messages.values()].find((m) => m.from.name === "Jonas Brunner")!;
      original.to = Array.from({ length: 20 }, (_, i) => ({ name: `Kontakt ${i}`, email: `kontakt-${i}@example.org` }));
      original.cc = [{ name: null, email: "kopie@example.org" }];
      original.replyTo = { name: null, email: "antwort@example.org" };
    });
    await user.click(within(await list()).getByText("Jonas Brunner"));
    const details = await screen.findByRole("button", { name: "Nachrichtendetails" });
    expect(details).toHaveTextContent("+20");
    await user.click(details);
    for (const address of ["jonas@brunner-holzbau.example", "kontakt-19@example.org", "antwort@example.org", "kopie@example.org"]) {
      expect(screen.getByRole("button", { name: address })).toBeInTheDocument();
    }
    await user.click(details);
    expect(screen.queryByRole("button", { name: "kontakt-19@example.org" })).not.toBeInTheDocument();
  });

  it("opens row actions without opening the mail and marks only that conversation", async () => {
    const user = userEvent.setup();
    const { mock } = renderApp();
    const action = vi.spyOn(mock, "threadsAction");
    const row = within(await list()).getByText("Jonas Brunner");
    const thread = [...mock.state.messages.values()].find((m) => m.from.name === "Jonas Brunner")!.threadId;
    fireEvent.contextMenu(row);
    const menu = screen.getByRole("menu", { name: "Kontextmenü" });
    expect(within(menu).getByRole("menuitem", { name: /Verschieben/ })).toBeInTheDocument();
    expect(within(menu).getByRole("menuitem", { name: /In den Papierkorb/ })).toBeInTheDocument();
    expect(screen.queryByRole("heading", { name: /Offerte Website-Relaunch/ })).not.toBeInTheDocument();
    await user.click(within(menu).getByRole("menuitem", { name: /Als gelesen markieren/ }));
    await waitFor(() => expect(action).toHaveBeenCalledExactlyOnceWith([thread], { kind: "markRead" }));
  });

  it("can apply an approved result while the next inbox batch is still running", async () => {
    const user = userEvent.setup();
    const { mock } = renderApp({}, (m) => {
      Object.assign(m.state.settings.ai, {
        detectImportance: false, categorize: false, summaries: false, writingHelp: false, enabled: false,
      });
    });
    const action = vi.spyOn(mock, "aiApplyInboxAction");
    const review = mock.aiReviewInbox.bind(mock);
    let releaseNext!: () => void;
    const pending = new Promise<void>((resolve) => { releaseNext = resolve; });
    const scan = vi.spyOn(mock, "aiReviewInbox").mockImplementation(async (...args) => {
      if (args[1] !== null) await pending;
      return await review(...args);
    });
    await user.click(await screen.findByRole("button", { name: "Posteingang prüfen" }));
    const dialog = within(await screen.findByRole("dialog", { name: "Posteingang prüfen" }));
    await user.click(dialog.getByRole("button", { name: "Prüfung starten" }));
    try {
      const [choice] = await dialog.findAllByRole("combobox", { name: /^Aktion für / });
      expect(scan).toHaveBeenNthCalledWith(1, null, null, 4);
      expect(scan).toHaveBeenNthCalledWith(2, null, expect.any(String), 24);
      expect(dialog.getByRole("button", { name: "Pause" })).toBeEnabled();
      expect(action).not.toHaveBeenCalled();
      expect(dialog.getByRole("button", { name: "Auswahl anwenden" })).toBeDisabled();
      await user.selectOptions(choice, "archive");
      await user.click(within(choice.closest("article")!).getByRole("checkbox"));
      await user.click(dialog.getByRole("button", { name: "1 anwenden" }));
      await waitFor(() => expect(action).toHaveBeenCalledTimes(1));
      await user.click(await dialog.findByRole("tab", { name: /^Angewendet/ }));
      expect(within(dialog.getByRole("tabpanel")).getByText("Angewendet")).toBeInTheDocument();
      await user.click(dialog.getByRole("button", { name: "Pause" }));
      expect(dialog.getByRole("button", { name: /Pausiert nach diesem Stapel/ })).toBeDisabled();
    } finally {
      await act(async () => { releaseNext(); await pending; });
    }
  });

  it("lets you select 180 Trash suggestions and exclude an exception without visiting each row", async () => {
    const user = userEvent.setup();
    const { mock } = renderApp();
    const review = mock.aiReviewInbox.bind(mock);
    const sample = (await review(null, null, 1)).rows[0];
    const candidates = Array.from({ length: 180 }, (_, i) => ({
      ...sample, thread: { ...sample.thread, id: 10_000 + i, subject: `Newsletter ${i + 1}` },
      review: { ...sample.review, disposition: "trashCandidate" as const },
    }));
    vi.spyOn(mock, "aiReviewInbox").mockImplementation(async (_account, cursor, limit) => {
      const start = Number(cursor ?? 0);
      return {
        rows: candidates.slice(start, start + limit),
        total: candidates.length,
        nextCursor: start + limit < candidates.length ? String(start + limit) : null,
      };
    });
    const apply = vi.spyOn(mock, "aiApplyInboxAction").mockResolvedValue({ undoId: null });
    await user.click(await screen.findByRole("button", { name: "Posteingang prüfen" }));
    const dialog = within(await screen.findByRole("dialog", { name: "Posteingang prüfen" }));
    expect(dialog.getByRole("radio", { name: /Gesamter Posteingang/ })).toBeChecked();
    await user.click(dialog.getByRole("button", { name: "Prüfung starten" }));
    await user.click(await dialog.findByRole("button", { name: "Alle 180 auswählen" }));
    const exceptions = dialog.getAllByRole("checkbox");
    expect(exceptions.length).toBeLessThan(candidates.length);
    expect(exceptions.every((checkbox) => (checkbox as HTMLInputElement).checked)).toBe(true);
    await user.click(exceptions[1]);
    expect(apply).not.toHaveBeenCalled();
    await user.click(dialog.getByRole("button", { name: "179 in den Papierkorb" }));
    expect(apply.mock.calls.map(([id, , action]) => [id, action.kind])).toEqual(
      candidates.filter((_, index) => index !== 1).map(({ thread }) => [thread.id, "trash"]),
    );
  });
  it("resizes the navigation by dragging and the list with the keyboard", async () => {
    localStorage.removeItem("stoke.paneWidths");
    const { unmount } = renderApp();
    try {
      const navigation = await screen.findByRole("separator", { name: "Breite der Navigation" });
      const list = screen.getByRole("separator", { name: "Breite der Nachrichtenliste" });
      Object.defineProperty(navigation, "setPointerCapture", { value: () => undefined });
      fireEvent.pointerDown(navigation, { pointerId: 1, clientX: 240, button: 0 });
      fireEvent.pointerMove(navigation, { pointerId: 1, clientX: 260 });
      fireEvent.lostPointerCapture(navigation, { pointerId: 1 });
      expect(screen.getByRole("navigation")).toHaveStyle({ width: "260px" });

      const before = Number(list.getAttribute("aria-valuenow"));
      fireEvent.keyDown(list, { key: "ArrowLeft" });
      expect(list).toHaveAttribute("aria-valuenow", String(before - 8));
      expect(JSON.parse(localStorage.getItem("stoke.paneWidths") ?? "{}")).toMatchObject({ navigation: 260, list: before - 8 });
    } finally {
      unmount();
      localStorage.removeItem("stoke.paneWidths");
    }
  });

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

  it("shows Später only while something is snoozed", async () => {
    const user = userEvent.setup();
    renderApp();
    const box = await list();
    expect(screen.queryByRole("button", { name: "Später" })).not.toBeInTheDocument();
    await user.keyboard("j");
    await readerTitle("Offerte Website-Relaunch: zwei Rückfragen");
    await user.click(screen.getByRole("button", { name: "Zurückstellen" }));
    await user.click(screen.getByRole("menuitem", { name: /^Morgen/ }));
    await waitFor(() => expect(within(box).queryByText("Jonas Brunner")).not.toBeInTheDocument());
    await user.click(await screen.findByRole("button", { name: /^Später/ }));
    expect(await within(box).findByText("Jonas Brunner")).toBeInTheDocument();
  });

  it("shows a failed queued change as an error toast", async () => {
    renderApp();
    await list();
    act(() => handleEvent({ type: "opFailed", accountId: 1, message: "Verschieben auf dem Server fehlgeschlagen." }));
    expect(await screen.findByText("Atelier Nord: Verschieben auf dem Server fehlgeschlagen.")).toBeInTheDocument();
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
  const placeholder =
    '<span data-stoke-placeholder="blocked" style="display:inline-block;width:600px;aspect-ratio:600/200;max-width:100%;box-sizing:border-box;overflow:hidden" title="Zug">Zug</span>';
  const cleanedLink =
    '<a href="https://www.sbb.ch/x" data-stoke-cleaned="true" data-stoke-host="www.sbb.ch" target="_blank" rel="noopener noreferrer">Fahrplan</a>';

  it("wraps mail in its own CSP and a no-referrer policy", () => {
    const { srcdoc } = prepareMailHtml("<p>Hallo</p>");
    expect(srcdoc).toContain(`<meta http-equiv="Content-Security-Policy" content="${MAIL_CSP}">`);
    expect(MAIL_CSP).toContain("default-src 'none'");
    expect(MAIL_CSP).toContain("img-src stoke-remote: stoke-att: data:");
    expect(srcdoc).toContain('<meta name="referrer" content="no-referrer">');
  });

  it("keeps only Rust-sanitized stylesheet rules before the reader styles", () => {
    const sanitized =
      '<style data-stoke-sanitized>.newsletter-title{color:#24364b;font-size:24px}</style><h1 class="newsletter-title">Quarterly update</h1>';
    const raw = '<style>.untrusted{display:none}</style><p>Newsletter body</p>';
    const srcdoc = prepareMailHtml(`${sanitized}${raw}`).srcdoc;
    const doc = new DOMParser().parseFromString(srcdoc, "text/html");
    const styles = [...doc.head.querySelectorAll("style")];
    expect(styles).toHaveLength(2);
    expect(styles[0].textContent).toBe(".newsletter-title{color:#24364b;font-size:24px}");
    expect(styles[1].textContent).toContain('body{font:400 15px/24px');
    expect(doc.body.innerHTML).toContain("Quarterly update");
    expect(doc.head.innerHTML).toContain('http-equiv="Content-Security-Policy"');
    expect(doc.head.innerHTML).toContain('name="referrer" content="no-referrer"');
    expect(srcdoc).not.toContain(".untrusted");
  });

  it("turns sanitiser placeholders into tiles and keeps the alt text for screen readers", () => {
    const doc = new DOMParser().parseFromString(prepareMailHtml(`<p>Hallo</p>${placeholder}`).srcdoc, "text/html");
    const tile = doc.querySelector("[data-stoke-placeholder]")!;
    expect(tile.getAttribute("aria-label")).toBe("Bild nicht geladen: Zug");
    expect(tile.textContent).toBe("Zug");
    expect(tile.getAttribute("style")).toBe("width:100%;height:130px;box-sizing:border-box");
  });

  it("replaces every failed image with a Stoke tile and leaves loaded and pending images alone", () => {
    const doc = new DOMParser().parseFromString('<img alt="A" src="stoke-remote:a"><img alt="B" width="24" height="24" src="stoke-att:b"><img alt="C" src="stoke-att:c"><img alt="D" src="stoke-att:d">', "text/html");
    [...doc.images].forEach((image, index) => Object.defineProperties(image, {
      complete: { value: index !== 3 }, naturalWidth: { value: index === 2 ? 150 : 0 },
    }));
    expect(replaceFailedImages(doc, false)).toBe(true);
    expect([...doc.querySelectorAll("[data-stoke-placeholder]")].map((tile) => tile.getAttribute("aria-label")))
      .toEqual(["Bild nicht verfügbar: A", "Bild nicht verfügbar: B"]);
    expect(doc.querySelector(".stoke-small")?.textContent).toBe("B");
    expect([...doc.images].map((image) => image.alt)).toEqual(["C", "D"]);
  });

  it("keeps the sanitiser's sizing inside mail with its own layout", () => {
    const html = `<table bgcolor="#fff"><tr><td>${placeholder}</td></tr></table>`;
    const doc = new DOMParser().parseFromString(prepareMailHtml(html).srcdoc, "text/html");
    expect(doc.querySelector("[data-stoke-placeholder]")!.getAttribute("style")).toContain("aspect-ratio:600/200");
  });

  it("reads placeholder sizes from width with aspect ratio or explicit height", () => {
    expect(placeholderSize("display:inline-block;width:600px;aspect-ratio:600/200")).toEqual({ width: 600, height: 200 });
    expect(placeholderSize("display:inline-block;width:24px;height:24px")).toEqual({ width: 24, height: 24 });
    expect(placeholderSize("display:inline-block;width:50%")).toEqual({ width: null, height: null });
  });

  it("adds the tracking pill only to links the sanitiser cleaned", () => {
    const { srcdoc } = prepareMailHtml(`${cleanedLink} <a href="https://github.com" data-stoke-host="github.com">GitHub</a>`);
    const hints = new DOMParser().parseFromString(srcdoc, "text/html").querySelectorAll("span.stoke-link-hint");
    expect([...hints].map((h) => h.textContent)).toEqual(["sbb.ch · Tracking-Parameter entfernt"]);
  });

  it("keeps external destinations on the overlay and preserves local fragments", () => {
    const html = [
      '<a href="https://shop.example/order?x=1&amp;y=2" target="_blank" data-stoke-host="shop.example">Order</a>',
      '<a href="mailto:help@example.org">Help</a>',
      '<a href="#details">Details</a>',
      '<a data-stoke-href="https://shop.example">Plain text</a>',
      '<p id="details">Delivery details</p>',
    ].join("");
    const doc = new DOMParser().parseFromString(prepareMailHtml(html).srcdoc, "text/html");
    const [order, help, details, plain] = doc.querySelectorAll("a");
    expect(order.getAttribute("data-stoke-href")).toBe("https://shop.example/order?x=1&y=2");
    expect(order.getAttribute("data-stoke-host")).toBe("shop.example");
    expect(help.getAttribute("data-stoke-href")).toBe("mailto:help@example.org");
    for (const link of [order, help]) {
      expect(link.getAttribute("href")).toBe("#");
      expect(link.getAttribute("tabindex")).toBe("-1");
      expect(link.hasAttribute("target")).toBe(false);
    }
    expect(details.getAttribute("href")).toBe("#details");
    expect(details.hasAttribute("data-stoke-href")).toBe(false);
    expect(plain.hasAttribute("data-stoke-href")).toBe(false);
  });

  it("puts mail with its own backgrounds on a light card", () => {
    expect(prepareMailHtml('<table bgcolor="#f6f9fc"><tr><td>x</td></tr></table>').light).toBe(true);
    expect(prepareMailHtml('<div style="background-color: #fff">x</div>').light).toBe(true);
    expect(prepareMailHtml('<div style="background: transparent">x</div>').light).toBe(false);
  });

  it("keeps link hitboxes inside the iframe in either layout", () => {
    expect(
      clipLinkRect(
        { left: -8, top: 12, right: 42, bottom: 32 },
        { x: 16, y: 16 },
        { width: 200, height: 100 },
      ),
    ).toEqual({ left: 16, top: 28, width: 42, height: 20 });
    expect(
      clipLinkRect(
        { left: 190, top: 90, right: 220, bottom: 110 },
        { x: 0, y: 0 },
        { width: 200, height: 100 },
      ),
    ).toEqual({ left: 190, top: 90, width: 10, height: 10 });
    expect(
      clipLinkRect(
        { left: 220, top: 20, right: 240, bottom: 40 },
        { x: 0, y: 0 },
        { width: 200, height: 100 },
      ),
    ).toBeNull();
  });
});
