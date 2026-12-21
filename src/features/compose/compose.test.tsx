import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { renderApp } from "../../test/render";
import { parseAddresses } from "./RecipientField";
import { replaceSignature, sanitizeComposeHtml, splitQuote, withoutSignature } from "./composeHtml";

async function openCompose() {
  const user = userEvent.setup();
  const app = renderApp();
  await screen.findAllByText("Jonas Brunner");
  await user.keyboard("n");
  const dialog = await screen.findByRole("dialog");
  return { user, dialog, ...app };
}

describe("compose", () => {
  it("uses Cmd-K to link selected text and updates an existing link", async () => {
    const { user, dialog } = await openCompose();
    const body = within(dialog).getByRole("textbox", { name: "Nachricht" });
    body.textContent = "Dokument ansehen";
    const range = document.createRange();
    range.selectNodeContents(body);
    window.getSelection()?.removeAllRanges();
    window.getSelection()?.addRange(range);
    fireEvent.keyDown(body, { key: "k", metaKey: true });
    const url = within(dialog).getByLabelText("Link-Adresse");
    expect(within(dialog).getByLabelText("Text")).toHaveValue("Dokument ansehen");
    await user.type(url, "javascript:alert(1)");
    await user.click(within(dialog).getByRole("button", { name: "Einfügen" }));
    expect(within(dialog).getByRole("alert")).toBeInTheDocument();
    await user.clear(url);
    await user.type(url, "example.org/dokument");
    await user.click(within(dialog).getByRole("button", { name: "Einfügen" }));
    const anchor = within(body).getByRole("link", { name: "Dokument ansehen" });
    expect(anchor).toHaveAttribute("href", "https://example.org/dokument");

    range.selectNodeContents(anchor);
    window.getSelection()?.removeAllRanges();
    window.getSelection()?.addRange(range);
    fireEvent.keyDown(body, { key: "k", metaKey: true });
    expect(within(dialog).getByLabelText("Link-Adresse")).toHaveValue("https://example.org/dokument");
    await user.click(within(dialog).getByRole("button", { name: "Link entfernen" }));
    expect(within(body).queryByRole("link")).not.toBeInTheDocument();
    expect(body).toHaveTextContent("Dokument ansehen");
  });

  it("previews a built-in AI draft before changing the message", async () => {
    const { user, dialog, mock } = await openCompose();
    await user.click(within(dialog).getByRole("button", { name: "Entwurf mit KI" }));
    await user.type(within(dialog).getByLabelText("Anweisungen für den Entwurf"), "Bitte um einen neuen Termin.");
    await user.click(within(dialog).getByRole("button", { name: "Vorschlag erstellen" }));
    expect(await within(dialog).findByText("Entwurfsvorschlag")).toBeInTheDocument();
    const body = within(dialog).getByRole("textbox", { name: "Nachricht" });
    expect(body.textContent).toBe("Freundliche GrüsseMara KellerAtelier Nord");
    expect(within(dialog).getByRole("button", { name: /^Senden/ })).toBeDisabled();
    await user.click(within(dialog).getByRole("button", { name: "Übernehmen" }));
    expect(body.textContent).toBe("Guten TagBitte um einen neuen Termin.Freundliche GrüsseMara KellerAtelier Nord");
    expect(body.querySelectorAll(".stoke-signature")).toHaveLength(1);
    await waitFor(() => expect([...mock.state.drafts.values()].some((draft) => draft.bodyHtml.includes("Bitte um einen neuen Termin."))).toBe(true));
  });
  it("puts the sender's signature below the text and swaps it with the sender", async () => {
    const user = userEvent.setup();
    const { mock } = renderApp();
    await screen.findAllByText("Jonas Brunner");
    const wanderlog = mock.state.accounts.find((a) => a.name === "Wanderlog")!;
    await mock.accountSetSignature(wanderlog.id, "Gruss\nTeam Wanderlog");
    await user.keyboard("n");
    const dialog = await screen.findByRole("dialog");
    const body = within(dialog).getByRole("textbox", { name: "Nachricht" });
    const signature = () => body.querySelector(".stoke-signature");
    expect(signature()?.innerHTML).toBe("<p>Freundliche Grüsse<br>Mara Keller<br>Atelier Nord</p>");
    expect(body.firstElementChild?.outerHTML).toBe("<p><br></p>");

    await user.click(within(dialog).getByRole("button", { name: /Atelier Nord/ }));
    await user.click(screen.getByRole("menuitem", { name: /Wanderlog/ }));
    expect(signature()?.innerHTML).toBe("<p>Gruss<br>Team Wanderlog</p>");
    expect(body.querySelectorAll(".stoke-signature")).toHaveLength(1);
    await waitFor(() =>
      expect([...mock.state.drafts.values()].some((d) => d.accountId === wanderlog.id && d.bodyHtml.includes("Team Wanderlog"))).toBe(true),
    );

    const privat = mock.state.accounts.find((a) => a.name === "Privat")!;
    await user.click(within(dialog).getByRole("button", { name: /Wanderlog/ }));
    await user.click(screen.getByRole("menuitem", { name: new RegExp(privat.name) }));
    expect(signature()).toBeNull();
  });

  it("resizes around its centre and remembers the size", async () => {
    localStorage.removeItem("stoke.dialogSize.compose");
    const capture = vi.spyOn(HTMLElement.prototype, "setPointerCapture").mockImplementation(() => undefined);
    try {
      const { user, dialog } = await openCompose();
      expect(dialog).toHaveStyle({ width: "720px", height: "640px" });
      const handles = within(dialog).getAllByTestId("dialog-resize");
      const right = handles[3]!;
      fireEvent.pointerDown(right, { button: 0, pointerId: 1, clientX: 872, clientY: 400 });
      fireEvent.pointerMove(right, { pointerId: 1, clientX: 912, clientY: 400 });
      expect(dialog).toHaveStyle({ width: "800px", height: "640px" });
      fireEvent.pointerMove(right, { pointerId: 1, clientX: 2000, clientY: 400 });
      expect(dialog).toHaveStyle({ width: `${window.innerWidth - 32}px` });
      fireEvent.pointerMove(right, { pointerId: 1, clientX: 0, clientY: 400 });
      expect(dialog).toHaveStyle({ width: "560px" });
      fireEvent.pointerMove(right, { pointerId: 1, clientX: 902, clientY: 400 });
      fireEvent.lostPointerCapture(right, { pointerId: 1 });
      expect(JSON.parse(localStorage.getItem("stoke.dialogSize.compose")!)).toEqual({ width: 780, height: 640 });

      await user.keyboard("{Escape}");
      await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
      await user.keyboard("n");
      expect(await screen.findByRole("dialog")).toHaveStyle({ width: "780px", height: "640px" });
      fireEvent.doubleClick(within(screen.getByRole("dialog")).getAllByTestId("dialog-resize")[0]!);
      expect(screen.getByRole("dialog")).toHaveStyle({ width: "720px", height: "640px" });
    } finally {
      capture.mockRestore();
      localStorage.removeItem("stoke.dialogSize.compose");
    }
  });

  it("autosaves the draft after typing", async () => {
    const { user, dialog, mock } = await openCompose();
    expect(within(dialog).getByRole("heading", { name: "Neue Nachricht" })).toBeInTheDocument();
    await user.type(within(dialog).getByLabelText("Betreff"), "Offerte Frühling");
    await waitFor(() => expect([...mock.state.drafts.values()].some((d) => d.subject === "Offerte Frühling")).toBe(true), {
      timeout: 3000,
    });
    expect(await within(dialog).findByText("Entwurf gespeichert")).toBeInTheDocument();
  });

  it("completes recipients from contacts and sends with ⌘↵", async () => {
    const { user, dialog, mock } = await openCompose();
    await mock.settingsUpdate({ general: { undoSendSeconds: 0 } });
    await user.type(within(dialog).getByLabelText("An"), "jonas");
    await user.click(await within(dialog).findByRole("option", { name: /Jonas Brunner/ }));
    expect(within(dialog).getByTitle("jonas@brunner-holzbau.example")).toBeInTheDocument();
    await user.type(within(dialog).getByLabelText("Betreff"), "Kurze Frage");
    await user.keyboard("{Meta>}{Enter}{/Meta}");
    expect(await screen.findByRole("status", { name: "" })).toHaveTextContent("Wird gesendet");
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    const sent = [...mock.state.messages.values()].find((m) => m.subject === "Kurze Frage");
    expect(sent?.draft).toBe(false);
  });

  it("keeps the undo action for the configured window and reopens the draft", async () => {
    const { user, dialog, mock } = await openCompose();
    await user.type(within(dialog).getByLabelText("An"), "jonas");
    await user.click(await within(dialog).findByRole("option", { name: /Jonas Brunner/ }));
    await user.type(within(dialog).getByLabelText("Betreff"), "Rückfrage zur Offerte");
    await user.click(within(dialog).getByRole("button", { name: /^Senden/ }));

    const toast = await screen.findByRole("status");
    expect(toast).toHaveTextContent("Wird gesendet");
    await user.click(within(toast).getByRole("button", { name: "Rückgängig" }));

    const reopened = await screen.findByRole("dialog");
    expect(within(reopened).getByLabelText("Betreff")).toHaveValue("Rückfrage zur Offerte");
    const draft = [...mock.state.drafts.values()].find((d) => d.subject === "Rückfrage zur Offerte");
    expect(draft?.sendAt).toBeNull();
  });

  it("waits for an older autosave before saving and sending the newest snapshot", async () => {
    const { user, dialog, mock } = await openCompose();
    const draftId = [...mock.state.drafts.values()].find((draft) => draft.subject === "")!.id;
    let releaseFirst!: () => void;
    let markFirstStarted!: () => void;
    const firstStarted = new Promise<void>((resolve) => { markFirstStarted = resolve; });
    const firstGate = new Promise<void>((resolve) => { releaseFirst = resolve; });
    const saveDraft = mock.draftSave.bind(mock);
    let saveCount = 0;
    mock.draftSave = async (input) => {
      saveCount++;
      if (saveCount === 1) {
        markFirstStarted();
        await firstGate;
      }
      return saveDraft(input);
    };
    await user.type(within(dialog).getByLabelText("An"), "jonas");
    await user.click(await within(dialog).findByRole("option", { name: /Jonas Brunner/ }));
    const subject = within(dialog).getByLabelText("Betreff");
    await user.type(subject, " Dazwischen");
    await firstStarted;
    await user.clear(subject);
    await user.type(subject, "Neuester Inhalt");
    await user.click(within(dialog).getByRole("button", { name: /^Senden/ }));
    releaseFirst();

    await waitFor(() => expect(mock.state.drafts.get(draftId)).toMatchObject({ subject: "Neuester Inhalt", sendAt: expect.any(Number) }));
    expect(saveCount).toBe(2);
  });

  it("keeps the composer open when the final save fails", async () => {
    const { user, dialog, mock } = await openCompose();
    const draftId = [...mock.state.drafts.values()].find((draft) => draft.subject === "")!.id;
    await user.type(within(dialog).getByLabelText("An"), "jonas");
    await user.click(await within(dialog).findByRole("option", { name: /Jonas Brunner/ }));
    await user.type(within(dialog).getByLabelText("Betreff"), "Nicht verloren");
    mock.draftSave = async () => { throw new Error("Entwurf konnte nicht gespeichert werden."); };

    await user.click(within(dialog).getByRole("button", { name: /^Senden/ }));
    expect(await screen.findByRole("dialog")).toBeInTheDocument();
    expect(mock.state.messages.get(draftId)?.draft).toBe(true);
    expect(mock.state.drafts.get(draftId)?.sendAt).toBeNull();
    expect(await screen.findByRole("status")).toHaveTextContent("Entwurf konnte nicht gespeichert werden.");
  });

  it("lets a scheduled draft be taken back from its preview", async () => {
    const user = userEvent.setup();
    const { mock } = renderApp();
    await screen.findAllByText("Jonas Brunner");
    const draft = [...mock.state.drafts.values()].find((item) => item.subject === "Angebot Fotografie Frühling")!;
    await mock.draftSend(draft.id, Date.now() + 60_000);

    await user.click(screen.getAllByRole("button", { name: /Entwürfe/ })[0]);
    const list = await screen.findByRole("listbox", { name: "Unterhaltungen" });
    await user.click(await within(list).findByText("Angebot Fotografie Frühling"));
    expect(await screen.findByText(/Wird .* gesendet/)).toBeInTheDocument();
    await user.click(screen.getAllByRole("button", { name: "Senden zurücknehmen" }).at(-1)!);
    await waitFor(() => expect(mock.state.drafts.get(draft.id)?.sendAt).toBeNull());
    expect(await screen.findAllByRole("button", { name: "Weiter bearbeiten" })).not.toHaveLength(0);
  });

  it("schedules a draft for the selected local date, hour and minute", async () => {
    const { user, dialog, mock } = await openCompose();
    await user.type(within(dialog).getByLabelText("An"), "jonas");
    await user.click(await within(dialog).findByRole("option", { name: /Jonas Brunner/ }));
    await user.type(within(dialog).getByLabelText("Betreff"), "Termin prüfen");
    await user.click(within(dialog).getByRole("button", { name: "Später senden" }));
    const picker = within(dialog).getByRole("form", { name: "Sendezeitpunkt" });
    const when = new Date();
    when.setDate(when.getDate() + 2);
    when.setHours(14, 37, 0, 0);
    const day = `${when.getFullYear()}-${String(when.getMonth() + 1).padStart(2, "0")}-${String(when.getDate()).padStart(2, "0")}`;
    fireEvent.change(within(picker).getByLabelText("Datum"), { target: { value: day } });
    fireEvent.change(within(picker).getByLabelText("Uhrzeit"), { target: { value: "14:37" } });
    await user.click(within(picker).getByRole("button", { name: "Senden planen" }));

    await waitFor(() => expect([...mock.state.drafts.values()].find((d) => d.subject === "Termin prüfen")?.sendAt).toBe(when.getTime()));
  });

  it("shows a permanent send failure and its server reason", async () => {
    const user = userEvent.setup();
    const { mock } = renderApp();
    await screen.findAllByText("Jonas Brunner");
    const draft = [...mock.state.drafts.values()].find((item) => item.subject === "Angebot Fotografie Frühling")!;
    mock.failNextSend("550 Empfänger unbekannt.");
    await mock.draftSend(draft.id, Date.now() + 50);
    await waitFor(() => expect(mock.state.drafts.get(draft.id)?.sendError).toBe("550 Empfänger unbekannt."));
    expect(await screen.findByRole("status")).toHaveTextContent("550 Empfänger unbekannt.");

    await user.click(screen.getAllByRole("button", { name: /Entwürfe/ })[0]);
    const list = await screen.findByRole("listbox", { name: "Unterhaltungen" });
    await user.click(await within(list).findByText("Angebot Fotografie Frühling"));
    expect(await screen.findAllByText(/Senden fehlgeschlagen: 550 Empfänger unbekannt\./)).not.toHaveLength(0);
  });

  it("deletes an untouched new draft on close", async () => {
    const { user, mock } = await openCompose();
    const before = mock.state.drafts.size;
    await user.keyboard("{Escape}");
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    await waitFor(() => expect(mock.state.drafts.size).toBe(before - 1));
  });

  it("shows the MCP banner on drafts prepared through MCP", async () => {
    const user = userEvent.setup();
    const { mock } = renderApp();
    await screen.findAllByText("Jonas Brunner");
    const id = [...mock.state.drafts.values()].find((d) => d.origin === "mcp")!.id;
    await user.click(screen.getAllByRole("button", { name: /Entwürfe/ })[0]);
    const box = await screen.findByRole("listbox", { name: "Unterhaltungen" });
    await user.click(await within(box).findByText(/Re: Offerte Website-Relaunch/));
    const dialog = await screen.findByRole("dialog");
    expect(within(dialog).getByText(/Über MCP vorbereitet/)).toBeInTheDocument();
    expect(within(dialog).getByRole("heading", { name: "Antwort" })).toBeInTheDocument();
    expect(mock.state.drafts.has(id)).toBe(true);
  });
});

describe("compose helpers", () => {
  it("parses pasted address lists", () => {
    expect(parseAddresses("Nora Aebi <nora@ruderclub-see.example>, timo@wanderlog.example")).toEqual([
      { name: "Nora Aebi", email: "nora@ruderclub-see.example" },
      { name: null, email: "timo@wanderlog.example" },
    ]);
  });

  it("splits the quoted original from the reply", () => {
    const { body, quote } = splitQuote('<p>Hoi</p><p>Am 11.12.2026 um 09:42 schrieb Jonas:</p><blockquote type="cite">alt</blockquote>');
    expect(body).toBe("<p>Hoi</p>");
    expect(quote).toBe('<p>Am 11.12.2026 um 09:42 schrieb Jonas:</p><blockquote type="cite">alt</blockquote>');
    expect(splitQuote("<p>Nur Text</p><blockquote>eigenes Zitat</blockquote>").quote).toBe("");
  });

  it("keeps the signature apart from the quote and the written text", () => {
    const sig = '<div class="stoke-signature"><p>Gruss:</p></div>';
    const { body, quote } = splitQuote(`<p><br></p>${sig}<blockquote type="cite"><p>Anna schrieb:</p>alt</blockquote>`);
    expect(body).toBe(`<p><br></p>${sig}`);
    expect(quote).toBe('<blockquote type="cite"><p>Anna schrieb:</p>alt</blockquote>');
    expect(sanitizeComposeHtml(`${sig}<div class="other">x</div><p class="stoke-signature">y</p>`)).toBe(`${sig}<div>x</div><p>y</p>`);
    expect(withoutSignature(`<p>Hoi</p>${sig}`)).toBe("<p>Hoi</p>");

    const editor = document.createElement("div");
    editor.innerHTML = "<p>Hoi</p>";
    replaceSignature(editor, "Gruss\nNora <N>");
    expect(editor.innerHTML).toBe('<p>Hoi</p><div class="stoke-signature"><p>Gruss<br>Nora &lt;N&gt;</p></div>');
    replaceSignature(editor, "");
    expect(editor.innerHTML).toBe("<p>Hoi</p>");
  });

  it("drops anything that could load remote content", () => {
    const out = sanitizeComposeHtml(
      '<p style="color:red" onclick="x()">Hi <img src="https://t.example/p.gif"><a href="javascript:alert(1)">a</a><a href="https://ok.example">b</a></p><style>p{}</style>',
    );
    expect(out).toBe('<p>Hi <a>a</a><a href="https://ok.example">b</a></p>');
  });
});
