import { describe, expect, it, vi } from "vitest";
import type { StokeEvent } from "../types";
import { createMockApi } from "./index";

const inbox = { kind: "unified", role: "inbox" } as const;

describe("mock adapter", () => {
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
    const draft = await api.draftCreate("new", 1, null);
    await expect(api.draftSend(draft.id, null)).rejects.toThrow(/Empfänger/);

    const saved = await api.draftSave({
      id: draft.id,
      accountId: 1,
      to: [{ name: "Jonas Brunner", email: "jonas@brunner-holzbau.ch" }],
      cc: [],
      bcc: [],
      subject: "Termin",
      bodyHtml: "<p>Hoi Jonas</p>",
    });
    expect(saved.subject).toBe("Termin");
    expect((await api.draftGet(draft.id)).bodyHtml).toBe("<p>Hoi Jonas</p>");

    await api.draftSend(draft.id, null);
    await expect(api.draftGet(draft.id)).rejects.toThrow();
    const sent = await api.threadsList({ view: { kind: "unified", role: "sent" }, filter: "all", limit: 50, cursor: null });
    expect(sent.threads.some((t) => t.subject === "Termin")).toBe(true);
  });

  it("prefills replies with recipient, subject and quote", async () => {
    const api = createMockApi({ latency: 0 });
    const jonas = (await api.threadsList({ view: inbox, filter: "all", limit: 1, cursor: null })).threads[0];
    const [message] = await api.threadGet(jonas.id);
    const reply = await api.draftCreate("reply", null, message.id);
    expect(reply.to).toEqual([{ name: "Jonas Brunner", email: "jonas@brunner-holzbau.ch" }]);
    expect(reply.subject).toBe("Re: Offerte Website-Relaunch: zwei Rückfragen");
    expect(reply.bodyHtml).toContain("data-stoke-quote");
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
    expect(loaded.body.html).not.toContain("data-stoke-blocked");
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

  it("never lets an undone activity run twice", async () => {
    const api = createMockApi({ latency: 0 });
    const [latest] = await api.activityList(1);
    expect(latest.actor).toBe("mcp");
    await api.activityUndo(latest.id);
    await expect(api.activityUndo(latest.id)).rejects.toThrow();
    expect((await api.activityList(1))[0].undone).toBe(true);
  });
});
