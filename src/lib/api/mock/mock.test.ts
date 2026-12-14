import { describe, expect, it, vi } from "vitest";
import { logoUrl } from "../logos";
import type { StokeEvent } from "../types";
import { createMockApi } from "./index";

const inbox = { kind: "unified", role: "inbox" } as const;

describe("mock adapter", () => {
  it("uses reserved example addresses and local artwork for fictional brand aliases", () => {
    const api = createMockApi({ latency: 0 });
    const addresses = [
      ...api.state.accounts.map((account) => account.email),
      ...api.state.hiddenAccounts.map((account) => account.email),
      ...api.state.contacts.map((contact) => contact.email),
      ...[...api.state.messages.values()].flatMap((message) => [message.from, ...message.to, ...message.cc, ...message.bcc].map((address) => address.email)),
    ];
    expect(addresses.filter((address) => !address.endsWith(".example"))).toEqual([]);
    for (const domain of ["sbb", "stripe", "github", "galaxus", "infomaniak", "figma", "twint"])
      expect(logoUrl(`${domain}.example`)).toBe(logoUrl(`${domain}.com`) ?? logoUrl(`${domain}.ch`));
  });

  it("lists the unified inbox newest first with the designed counts", async () => {
    const api = createMockApi({ latency: 0 });
    const page = await api.threadsList({ view: inbox, filter: "all", limit: 5, cursor: null });
    expect(page.threads.map((t) => t.sender.name)).toEqual(["Jonas Brunner", "Stripe", "SBB", "Selina Marti", "GitHub"]);
    expect(page.unread).toBe(12);
    expect(page.importantUnread).toBe(3);
    expect(page.nextCursor).not.toBeNull();
  });

  it("paginates with opaque cursors without repeating threads", async () => {
    const api = createMockApi({ latency: 0 });
    const seen = new Set<number>();
    let cursor: string | null = null;
    let pages = 0;
    do {
      const page = await api.threadsList({ view: inbox, filter: "all", limit: 10, cursor });
      for (const t of page.threads) {
        expect(seen.has(t.id)).toBe(false);
        seen.add(t.id);
      }
      cursor = page.nextCursor;
      pages++;
    } while (cursor);
    expect(pages).toBeGreaterThan(2);
    const all = await api.threadsList({ view: inbox, filter: "all", limit: 500, cursor: null });
    expect(seen.size).toBe(all.total);
  });

  it("applies filters to rows and counts", async () => {
    const api = createMockApi({ latency: 0 });
    const important = await api.threadsList({ view: inbox, filter: "important", limit: 50, cursor: null });
    expect(important.threads.every((t) => t.important)).toBe(true);
    expect(important.total).toBe(important.threads.length);
    const news = await api.threadsList({ view: inbox, filter: "newsletters", limit: 50, cursor: null });
    expect(news.threads.every((t) => t.category === "newsletter")).toBe(true);
  });

  it("archives, emits mailChanged and undoes through the returned undoId", async () => {
    const api = createMockApi({ latency: 0 });
    const events: StokeEvent[] = [];
    await api.onEvent((e) => events.push(e));
    const first = (await api.threadsList({ view: inbox, filter: "all", limit: 1, cursor: null })).threads[0];

    const { undoId } = await api.threadsAction([first.id], { kind: "archive" });
    const after = await api.threadsList({ view: inbox, filter: "all", limit: 100, cursor: null });
    expect(after.threads.some((t) => t.id === first.id)).toBe(false);
    const archive = await api.threadsList({ view: { kind: "unified", role: "archive" }, filter: "all", limit: 100, cursor: null });
    expect(archive.threads.some((t) => t.id === first.id)).toBe(true);

    await vi.waitFor(() => expect(events.some((e) => e.type === "mailChanged")).toBe(true));

    expect(undoId).not.toBeNull();
    await api.activityUndo(undoId!);
    const restored = await api.threadsList({ view: inbox, filter: "all", limit: 100, cursor: null });
    expect(restored.threads.some((t) => t.id === first.id)).toBe(true);
  });

  it("moves snoozed threads out of the inbox into the snoozed view", async () => {
    const api = createMockApi({ latency: 0 });
    const first = (await api.threadsList({ view: inbox, filter: "all", limit: 1, cursor: null })).threads[0];
    await api.threadsAction([first.id], { kind: "snooze", until: Date.now() + 3_600_000 });
    const after = await api.threadsList({ view: inbox, filter: "all", limit: 100, cursor: null });
    expect(after.threads.some((t) => t.id === first.id)).toBe(false);
    const snoozed = await api.threadsList({ view: { kind: "unified", role: "snoozed" }, filter: "all", limit: 10, cursor: null });
    expect(snoozed.threads.map((t) => t.id)).toEqual([first.id]);
  });

  it("marks read and unread", async () => {
    const api = createMockApi({ latency: 0 });
    const jonas = (await api.threadsList({ view: inbox, filter: "all", limit: 1, cursor: null })).threads[0];
    expect(jonas.unread).toBe(true);
    await api.threadsAction([jonas.id], { kind: "markRead" });
    const page = await api.threadsList({ view: inbox, filter: "all", limit: 1, cursor: null });
    expect(page.threads[0].unread).toBe(false);
    expect(page.unread).toBe(11);
  });

  it("lists drafts as rows that carry their draft id", async () => {
    const api = createMockApi({ latency: 0 });
    const drafts = await api.threadsList({ view: { kind: "unified", role: "drafts" }, filter: "all", limit: 50, cursor: null });
    expect(drafts.total).toBe(3);
    for (const row of drafts.threads) {
      expect(row.isDraft).toBe(true);
      expect(row.draftId).toBe(row.id);
      await expect(api.draftGet(row.draftId!)).resolves.toMatchObject({ id: row.id });
    }
    expect(drafts.threads.some((t) => t.subject.startsWith("Re: Offerte"))).toBe(true);
  });

  it("saves drafts, refuses to send without recipients and sends into Sent", async () => {
    const api = createMockApi({ latency: 0 });
    await api.settingsUpdate({ general: { undoSendSeconds: 0 } });
    const draft = await api.draftCreate("new", 1, null);
    await expect(api.draftSend(draft.id, null)).rejects.toThrow(/Empfänger/);

    const saved = await api.draftSave({
      id: draft.id,
      accountId: 1,
      to: [{ name: "Jonas Brunner", email: "jonas@brunner-holzbau.example" }],
      cc: [],
      bcc: [],
      subject: "Termin",
      bodyHtml: "<p>Hoi Jonas</p>",
    });
    expect(saved.subject).toBe("Termin");
    expect((await api.draftGet(draft.id)).bodyHtml).toBe("<p>Hoi Jonas</p>");

    await expect(api.draftSend(draft.id, null)).resolves.toBeLessThanOrEqual(Date.now());
    await expect(api.draftGet(draft.id)).rejects.toThrow();
    const sent = await api.threadsList({ view: { kind: "unified", role: "sent" }, filter: "all", limit: 50, cursor: null });
    expect(sent.threads.some((t) => t.subject === "Termin")).toBe(true);
  });

  it("freezes queued drafts until they are taken back", async () => {
    const api = createMockApi({ latency: 0 });
    const draft = await api.draftCreate("new", 1, null);
    await api.draftSave({
      id: draft.id,
      accountId: 1,
      to: [{ name: "Nora Aebi", email: "nora@ruderclub-see.example" }],
      cc: [],
      bcc: [],
      subject: "Besprechung",
      bodyHtml: "<p>Hoi Nora</p>",
    });
    const sendAt = Date.now() + 60_000;
    await expect(api.draftSend(draft.id, sendAt)).resolves.toBe(sendAt);
    await expect(api.draftSave({ id: draft.id, accountId: 1, to: [], cc: [], bcc: [], subject: "Änderung", bodyHtml: "" })).rejects.toThrow(/eingefroren|lässt sich nicht mehr ändern/);
    const restored = await api.draftCancelSend(draft.id);
    expect(restored.sendAt).toBeNull();
    await expect(api.draftSave({ id: draft.id, accountId: 1, to: [], cc: [], bcc: [], subject: "Änderung", bodyHtml: "" })).resolves.toMatchObject({ subject: "Änderung" });
  });

  it("stores and reports a permanent send failure with the server reason", async () => {
    vi.useFakeTimers();
    try {
      const api = createMockApi({ latency: 0 });
      const events: StokeEvent[] = [];
      await api.onEvent((event) => events.push(event));
      const draft = await api.draftCreate("new", 1, null);
      await api.draftSave({
        id: draft.id,
        accountId: 1,
        to: [{ name: "Nora Aebi", email: "nora@ruderclub-see.example" }],
        cc: [],
        bcc: [],
        subject: "Besprechung",
        bodyHtml: "<p>Hoi Nora</p>",
      });
      api.failNextSend("550 Empfänger unbekannt.");
      const leavesAt = await api.draftSend(draft.id, Date.now() + 100);
      await vi.advanceTimersByTimeAsync(110);
      expect(await api.draftGet(draft.id)).toMatchObject({ sendAt: null, sendError: "550 Empfänger unbekannt." });
      expect(events.find((event) => event.type === "opFailed")).toMatchObject({
        message: expect.stringContaining("550 Empfänger unbekannt."),
      });
      expect(leavesAt).toBeGreaterThan(Date.now() - 110);
    } finally {
      vi.useRealTimers();
    }
  });

  it("prefills replies with recipient, subject and quote", async () => {
    const api = createMockApi({ latency: 0 });
    const jonas = (await api.threadsList({ view: inbox, filter: "all", limit: 1, cursor: null })).threads[0];
    const [message] = await api.threadGet(jonas.id);
    const reply = await api.draftCreate("reply", null, message.id);
    expect(reply.to).toEqual([{ name: "Jonas Brunner", email: "jonas@brunner-holzbau.example" }]);
    expect(reply.subject).toBe("Re: Offerte Website-Relaunch: zwei Rückfragen");
    expect(reply.bodyHtml).toMatch(/<p>Am [^<]+ schrieb Jonas Brunner [^<]+:<\/p><blockquote type="cite">/);
    expect(reply.accountId).toBe(1);
  });

  it("finds threads by search terms", async () => {
    const api = createMockApi({ latency: 0 });
    const hits = await api.search("fahrplan sonntag", 10);
    expect(hits[0]?.sender.name).toBe("SBB");
  });

  it("loads remote images once or for the sender", async () => {
    const api = createMockApi({ latency: 0 });
    const sbb = (await api.search("Fahrplanwechsel", 1))[0];
    const [message] = await api.threadGet(sbb.id);
    expect(message.body.remoteImagesAllowed).toBe(false);
    expect(message.privacy.imagesBlocked).toBe(4);
    const loaded = await api.messageAllowRemoteImages(message.id, "sender");
    expect(loaded.body.remoteImagesAllowed).toBe(true);
    expect(loaded.body.html).not.toContain("data-stoke-placeholder");
    const contacts = await api.contactsList("all", "sbb");
    expect(contacts[0].trustImages).toBe(true);
  });

  it("has the designed contact list", async () => {
    const api = createMockApi({ latency: 0 });
    const all = await api.contactsList("all", null);
    expect(all).toHaveLength(312);
    expect(all.slice(0, 9).map((c) => c.name)).toEqual([
      "Nora Aebi",
      "Jonas Brunner",
      "Figma",
      "Timo Frei",
      "Galaxus",
      "GitHub",
      "Infomaniak",
      "Selina Marti",
      "SBB",
    ]);
    expect(await api.contactsList("blocked", null)).toHaveLength(6);
  });

  it("starts empty in the first-run scenario and imports from Spark", async () => {
    const api = createMockApi({ latency: 0, scenario: "firstrun" });
    expect(await api.accountsList()).toHaveLength(0);
    const preview = await api.sparkImportPreview();
    expect(preview.accounts).toHaveLength(5);
    const results = await api.sparkImportRun([
      { index: 0, password: "geheim" },
      { index: 1, password: "falsch" },
    ]);
    expect(results[0].ok).toBe(true);
    expect(results[1].ok).toBe(false);
    expect(results[1].error).toMatch(/Passwort/);
    expect((await api.accountsList()).map((a) => a.name)).toEqual(["Atelier Nord"]);
  });

  it("marks the draft inside a thread with its draft id", async () => {
    const api = createMockApi({ latency: 0 });
    const jonas = (await api.threadsList({ view: inbox, filter: "all", limit: 1, cursor: null })).threads[0];
    const messages = await api.threadGet(jonas.id);
    const draft = messages.find((m) => m.flags.draft)!;
    expect(draft.draftId).not.toBeNull();
    expect((await api.draftGet(draft.draftId!)).origin).toBe("mcp");
    expect(messages.filter((m) => !m.flags.draft).every((m) => m.draftId === null)).toBe(true);
  });

  it("creates contacts and refuses duplicates", async () => {
    const api = createMockApi({ latency: 0 });
    const c = await api.contactCreate({ name: "Lara Imhof", email: "lara@imhof-design.example", company: null, phone: null });
    expect(c).toMatchObject({ name: "Lara Imhof", kind: "person", messageCount: 0 });
    expect((await api.contactsList("all", "imhof")).map((x) => x.id)).toEqual([c.id]);
    await expect(api.contactCreate({ name: "x", email: "lara@imhof-design.example", company: null, phone: null })).rejects.toThrow(/schon/);
    await expect(api.contactCreate({ name: "x", email: "kein-mail", company: null, phone: null })).rejects.toThrow(/ungültig/);
  });

  it("tests an existing account with its stored password", async () => {
    const api = createMockApi({ latency: 0 });
    const [account] = await api.accountsList();
    await expect(api.accountTest(account, null)).resolves.toBeUndefined();
    await expect(api.accountTest({ ...account, email: "neu@beispiel.example" }, null)).rejects.toThrow(/kein Passwort/);
  });

  it("derives enabled and reports the key hint and validity", async () => {
    const api = createMockApi({ latency: 0 });
    const start = await api.settingsGet();
    expect(start.ai).toMatchObject({ enabled: true, apiKeyHint: "3f9a", apiKeyValid: true });

    const off = await api.settingsUpdate({ ai: { detectImportance: false, categorize: false, summaries: false, writingHelp: false } });
    expect(off.ai.enabled).toBe(false);
    const mcpOff = await api.settingsUpdate({ mcp: { allowRead: false, allowDrafts: false, allowOrganize: false, allowContacts: false } });
    expect(mcpOff.mcp.enabled).toBe(false);

    const stored = await api.settingsSetOpenRouterKey("sk-or-kurz");
    expect(stored.ai).toMatchObject({ hasApiKey: true, apiKeyHint: "kurz", apiKeyValid: null, euAvailable: null });
    await vi.waitFor(async () => expect((await api.settingsGet()).ai.apiKeyValid).toBe(false));
    const removed = await api.settingsSetOpenRouterKey(null);
    expect(removed.ai).toMatchObject({ hasApiKey: false, apiKeyHint: null, apiKeyValid: null, enabled: false });
  });

  it("lists AI models with their verified privacy flags", async () => {
    const api = createMockApi({ latency: 0 });
    const models = await api.aiModels();
    expect(models.find((m) => m.name === "Mistral Small")).toMatchObject({ euHosted: true, zeroRetention: true });
    expect(models.some((m) => !m.euHosted && !m.zeroRetention)).toBe(true);
  });

  it("emits sanitiser markers in mock bodies", async () => {
    const api = createMockApi({ latency: 0 });
    const sbb = (await api.search("Fahrplanwechsel", 1))[0];
    const [message] = await api.threadGet(sbb.id);
    const html = message.body.html!;
    expect(html).toContain('<span data-stoke-placeholder="blocked" style="display:inline-block;width:600px;aspect-ratio:600/200;');
    expect(html).toContain('data-stoke-cleaned="true" data-stoke-host="www.sbb.ch" target="_blank"');
    expect(html).not.toContain("<img");
  });

  it("turns the AI off when EU-only is on and the key cannot reach the EU region", async () => {
    const api = createMockApi({ latency: 0 });
    await api.settingsSetOpenRouterKey("sk-or-v1-abcdefghijklmnopnonEU");
    await vi.waitFor(async () => expect((await api.settingsGet()).ai.euAvailable).toBe(false));
    expect((await api.settingsGet()).ai.enabled).toBe(false);
    expect((await api.aiModels()).some((m) => m.euHosted)).toBe(false);
    const allowed = await api.settingsUpdate({ ai: { euOnly: false } });
    expect(allowed.ai.enabled).toBe(true);
  });

  it("lists what the Spark import skipped", async () => {
    const api = createMockApi({ latency: 0, scenario: "firstrun" });
    expect((await api.sparkImportPreview()).notes).toContain("Arbeit: Anmeldung über OAuth wird nicht unterstützt, übersprungen.");
  });

  it("fills a fresh database in batches, newest first, reporting progress", async () => {
    const api = createMockApi({ latency: 0, scenario: "empty", syncTick: 1 });
    const events: StokeEvent[] = [];
    await api.onEvent((e) => events.push(e));
    expect((await api.threadsList({ view: inbox, filter: "all", limit: 10, cursor: null })).total).toBe(0);
    expect((await api.accountsList()).every((a) => a.lastSyncAt === null && a.state.kind === "syncing")).toBe(true);
    api.startFirstSync();
    await vi.waitFor(async () => expect((await api.accountsList()).every((a) => a.state.kind === "ok")).toBe(true), { timeout: 3000 });
    const progress = events.flatMap((e) =>
      e.type === "syncState" && e.accountId === 1 && e.state.kind === "syncing" ? [e.state.done] : [],
    );
    expect(progress.length).toBeGreaterThan(3);
    expect([...progress].sort((a, b) => a - b)).toEqual(progress);
    const page = await api.threadsList({ view: inbox, filter: "all", limit: 1, cursor: null });
    expect(page.threads[0].sender.name).toBe("Jonas Brunner");
    expect(page.total).toBeGreaterThan(1000);
  });

  it("rolls a refused change back and reports it with opFailed", async () => {
    const api = createMockApi({ latency: 0 });
    const events: StokeEvent[] = [];
    await api.onEvent((e) => events.push(e));
    const first = (await api.threadsList({ view: inbox, filter: "all", limit: 1, cursor: null })).threads[0];
    api.failNextAction("Verschieben auf dem Server fehlgeschlagen: Ordner gesperrt.");
    await api.threadsAction([first.id], { kind: "archive" });
    await vi.waitFor(() => expect(events.some((e) => e.type === "opFailed")).toBe(true));
    const failed = events.find((e) => e.type === "opFailed");
    expect(failed).toMatchObject({ accountId: 1, message: "Verschieben auf dem Server fehlgeschlagen: Ordner gesperrt." });
    const back = await api.threadsList({ view: inbox, filter: "all", limit: 1, cursor: null });
    expect(back.threads[0].id).toBe(first.id);
  });

  it("answers at once with a pending body and announces the download", async () => {
    const api = createMockApi({ latency: 0 });
    const events: StokeEvent[] = [];
    await api.onEvent((e) => events.push(e));
    const thread = (await api.search("Board-Meeting", 1))[0];
    const [first] = await api.threadGet(thread.id);
    expect(first.body.pending).toBe(true);
    await vi.waitFor(() => expect(events.some((e) => e.type === "mailChanged")).toBe(true));
    expect((await api.threadGet(thread.id))[0].body.pending).toBe(false);
  });

  it("clears a missing password when a new one is stored", async () => {
    const api = createMockApi({ latency: 0, scenario: "trouble" });
    const accounts = await api.accountsList();
    expect(accounts.map((a) => a.state.kind)).toEqual(["ok", "needsPassword", "ok", "offline", "error"]);
    const wanderlog = accounts[1];
    await api.accountUpdate(wanderlog.id, wanderlog, "geheim");
    expect((await api.accountsList())[1].state.kind).toBe("ok");
  });

  it("never lets an undone activity run twice", async () => {
    const api = createMockApi({ latency: 0 });
    const [latest] = await api.activityList(1);
    expect(latest.actor).toBe("mcp");
    await api.activityUndo(latest.id);
    await expect(api.activityUndo(latest.id)).rejects.toThrow();
    expect((await api.activityList(1))[0].undone).toBe(true);
  });
});
