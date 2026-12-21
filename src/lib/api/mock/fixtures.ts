import type {
  Account,
  ActivityEntry,
  Address,
  Attachment,
  Category,
  Contact,
  Draft,
  Folder,
  FolderRole,
  Id,
  McpAccess,
  PrivacyReport,
  Rule,
  Settings,
  SparkImportPreview,
  UnixMs,
  UnsubscribeInfo,
} from "../types";
import {
  figmaHtml,
  galaxusHtml,
  githubHtml,
  infomaniakHtml,
  newsletterHtml,
  spamHtml,
  sbbHtml,
  sbbHtmlLoaded,
  stripeHtml,
  twintHtml,
} from "./bodies";
import { at, MINUTE } from "./time";

export interface MsgRec {
  id: Id;
  threadId: Id;
  accountId: Id;
  folderId: Id;
  from: Address;
  to: Address[];
  cc: Address[];
  bcc: Address[];
  replyTo: Address | null;
  subject: string;
  date: UnixMs;
  seen: boolean;
  starred: boolean;
  answered: boolean;
  draft: boolean;
  summary: string | null;
  senderVerified: boolean;
  html: string | null;
  htmlLoaded: string | null;
  text: string | null;
  snippet: string;
  remoteImagesAllowed: boolean;
  privacy: PrivacyReport;
  attachments: Attachment[];
  unsubscribe: UnsubscribeInfo | null;
  /** The body has not been downloaded yet (MessageBody.pending). */
  pending?: boolean;
}

export interface ThreadRec {
  id: Id;
  accountId: Id;
  category: Category;
  important: boolean;
  logoDomain: string | null;
  snoozedUntil: UnixMs | null;
}

export interface ContactRec extends Contact {
  accountIds: Id[];
}

export interface ActivityRec extends ActivityEntry {
  /** Inverse of the change, run on undo. */
  undo: (() => void) | null;
}

export interface MockState {
  accounts: Account[];
  folders: Folder[];
  threads: Map<Id, ThreadRec>;
  messages: Map<Id, MsgRec>;
  drafts: Map<Id, Draft>;
  contacts: ContactRec[];
  rules: Rule[];
  settings: Settings;
  activity: ActivityRec[];
  spark: SparkImportPreview;
  /** Accounts known to the fixtures but hidden until imported (first-run scenario). */
  hiddenAccounts: Account[];
  nextId: number;
}

// ---------- People ----------

const p = (name: string, email: string): Address => ({ name, email });

export const ACC = { atelier: 1, wanderlog: 2, privat: 3, tramhaus: 4, ruderclub: 5 } as const;

const me: Record<number, Address> = {
  1: p("Mara Keller", "mara@atelier-nord.example"),
  2: p("Mara Keller", "team@wanderlog.example"),
  3: p("Mara Keller", "mara@kellerpost.example"),
  4: p("Mara Keller", "hallo@tramhaus.example"),
  5: p("Mara Keller", "vorstand@ruderclub-see.example"),
};

const jonas = p("Jonas Brunner", "jonas@brunner-holzbau.example");
const selina = p("Selina Marti", "selina@studio-marti.example");
const nora = p("Nora Aebi", "nora.aebi@ruderclub-see.example");
const timo = p("Timo Frei", "timo@wanderlog.example");
const sandra = p("Sandra Steiner", "sandra@steiner-gastro.example");
const urs = p("Urs Thalmann", "urs@thalmann-druck.example");
const nadia = p("Nadia Schürch", "nadia@schuerch-events.example");
const tanja = p("Tanja Weber", "tanja@weber-ventures.example");
const reto = p("Reto Vogel", "reto@vogelnest.example");
const lea = p("Lea Zbinden", "lea.zbinden@tramhaus.example");
const marco = p("Marco Wyss", "kasse@ruderclub-see.example");
const anna = p("Anna Schmid", "anna@schmid-treuhand.example");
const sbb = p("SBB", "newsletter@sbb.example");
const stripe = p("Stripe", "notifications@stripe.example");
const github = p("GitHub", "notifications@github.example");
const infomaniak = p("Infomaniak", "billing@infomaniak.example");
const galaxus = p("Galaxus", "info@galaxus.example");
const figma = p("Figma", "notifications@figma.example");
const twint = p("TWINT", "noreply@twint.example");
const swisscom = p("Swisscom", "rechnung@swisscom.example");
const theater = p("Theater am Gleis", "programm@theater-am-gleis.example");
const velostation = p("Velostation", "info@velostation-luzern.example");
const zytglogge = p("Zytglogge Kulturagenda", "agenda@zytglogge-kultur.example");

// ---------- Builder ----------

const ROLE_NAMES: [FolderRole, string][] = [
  ["inbox", "INBOX"],
  ["drafts", "Drafts"],
  ["sent", "Sent"],
  ["archive", "Archive"],
  ["spam", "Junk"],
  ["trash", "Trash"],
];

const noPrivacy: PrivacyReport = { trackersBlocked: 0, imagesBlocked: 0, linksCleaned: 0 };

interface MsgSpec {
  from: Address;
  to?: Address[];
  cc?: Address[];
  date: UnixMs;
  subject?: string;
  text?: string;
  html?: string;
  htmlLoaded?: string;
  snippet?: string;
  seen?: boolean;
  starred?: boolean;
  folder?: FolderRole | string;
  summary?: string;
  verified?: boolean;
  privacy?: PrivacyReport;
  attachments?: [string, string, number][];
  unsubscribe?: UnsubscribeInfo;
  draft?: boolean;
  pending?: boolean;
}

interface ThreadSpec {
  account: Id;
  folder?: FolderRole | string;
  category?: Category;
  important?: boolean;
  logo?: string;
  subject: string;
  messages: MsgSpec[];
}

function stripHtml(html: string): string {
  return html
    .replace(/<style[\s\S]*?<\/style>/gi, " ")
    .replace(/<[^>]+>/g, " ")
    .replace(/&nbsp;/g, " ")
    .replace(/&amp;/g, "&")
    .replace(/&lt;/g, "<")
    .replace(/&gt;/g, ">")
    .replace(/\s+/g, " ")
    .trim();
}

export function makeSnippet(text: string | null, html: string | null): string {
  const plain = text ? text.replace(/\s+/g, " ").trim() : html ? stripHtml(html) : "";
  return plain.slice(0, 160);
}

/** Drops the quoted original ("Am … schrieb …:" plus the cite blockquote) from draft HTML. */
export function stripQuote(html: string): string {
  return html.replace(/(<p>[^<]*:<\/p>\s*)?<blockquote type="cite">[\s\S]*$/, "");
}

export function signatureHtml(text: string): string {
  return text.trim() ? `<div class="stoke-signature">${textToHtml(text.trim())}</div>` : "";
}

export function textToHtml(text: string): string {
  const esc = (s: string) => s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
  return text
    .split(/\n{2,}/)
    .map((para) => `<p>${esc(para).replace(/\n/g, "<br>")}</p>`)
    .join("");
}

class Builder {
  state: MockState;

  constructor() {
    this.state = {
      accounts: [],
      folders: [],
      threads: new Map(),
      messages: new Map(),
      drafts: new Map(),
      contacts: [],
      rules: [],
      settings: defaultSettings(),
      activity: [],
      spark: { found: true, accounts: [], folderCount: 63, contactCount: 312, blockedCount: 6, notes: [] },
      hiddenAccounts: [],
      nextId: 10_000,
    };
  }

  id() {
    return this.state.nextId++;
  }

  folderId(accountId: Id, folder: FolderRole | string): Id {
    const f = this.state.folders.find(
      (x) => x.accountId === accountId && (x.role === folder || (x.role === "custom" && x.name === folder)),
    );
    if (!f) throw new Error(`Unbekannter Ordner ${folder} in Konto ${accountId}`);
    return f.id;
  }

  account(id: Id, name: string, email: string, mcpAccess: McpAccess, custom: string[], signature = "") {
    const server = (host: string, port: number) => ({ host, port, security: "tls" as const, username: email });
    this.state.accounts.push({
      id,
      name,
      email,
      displayName: "Mara Keller",
      imap: server("mail.infomaniak.com", 993),
      smtp: server("mail.infomaniak.com", 465),
      sortOrder: id,
      mcpAccess,
      state: { kind: "ok" },
      unreadCount: 0,
      lastSyncAt: Date.now() - 2 * MINUTE,
      signature,
    });
    ROLE_NAMES.forEach(([role, path], i) => {
      this.state.folders.push({
        id: id * 100 + i + 1,
        accountId: id,
        parentId: null,
        name: path,
        path,
        role,
        unreadCount: 0,
        totalCount: 0,
        sortOrder: i,
      });
    });
    custom.forEach((name, i) => {
      this.state.folders.push({
        id: id * 100 + 20 + i,
        accountId: id,
        parentId: null,
        name,
        path: name,
        role: "custom",
        unreadCount: 0,
        totalCount: 0,
        sortOrder: 10 + i,
      });
    });
  }

  thread(spec: ThreadSpec): Id {
    const threadId = this.id();
    this.state.threads.set(threadId, {
      id: threadId,
      accountId: spec.account,
      category: spec.category ?? "person",
      important: spec.important ?? false,
      logoDomain: spec.logo ?? null,
      snoozedUntil: null,
    });
    for (const m of spec.messages) {
      const fromMe = m.from.email === me[spec.account].email;
      const folder = m.folder ?? (m.draft ? "drafts" : fromMe ? "sent" : (spec.folder ?? "inbox"));
      const id = this.id();
      this.state.messages.set(id, {
        id,
        threadId,
        accountId: spec.account,
        folderId: this.folderId(spec.account, folder),
        from: m.from,
        to: m.to ?? [me[spec.account]],
        cc: m.cc ?? [],
        bcc: [],
        replyTo: null,
        subject: m.subject ?? spec.subject,
        date: m.date,
        seen: m.seen ?? true,
        starred: m.starred ?? false,
        answered: false,
        draft: m.draft ?? false,
        summary: m.summary ?? null,
        senderVerified: m.verified ?? !fromMe,
        html: m.html ?? null,
        htmlLoaded: m.htmlLoaded ?? null,
        text: m.text ?? null,
        snippet: m.snippet ?? makeSnippet(m.text ?? null, m.html ?? null),
        remoteImagesAllowed: false,
        privacy: m.privacy ?? noPrivacy,
        attachments: (m.attachments ?? []).map(([filename, mime, size]) => ({
          id: this.id(),
          filename,
          mime,
          size,
          inline: false,
        })),
        unsubscribe: m.unsubscribe ?? null,
        pending: m.pending ?? false,
      });
    }
    return threadId;
  }

  draft(account: Id, threadId: Id | null, d: Omit<Draft, "id" | "accountId" | "updatedAt" | "sendAt" | "sendError" | "attachments"> & { date: UnixMs }) {
    const tid = threadId ?? this.thread({ account, subject: d.subject, messages: [] });
    const id = this.id();
    this.state.messages.set(id, {
      id,
      threadId: tid,
      accountId: account,
      folderId: this.folderId(account, "drafts"),
      from: me[account],
      to: d.to,
      cc: d.cc,
      bcc: d.bcc,
      replyTo: null,
      subject: d.subject,
      date: d.date,
      seen: true,
      starred: false,
      answered: false,
      draft: true,
      summary: null,
      senderVerified: true,
      html: d.bodyHtml,
      htmlLoaded: null,
      text: null,
      snippet: makeSnippet(null, d.bodyHtml),
      remoteImagesAllowed: true,
      privacy: noPrivacy,
      attachments: [],
      unsubscribe: null,
    });
    this.state.drafts.set(id, {
      id,
      accountId: account,
      mode: d.mode,
      sourceMessageId: d.sourceMessageId,
      to: d.to,
      cc: d.cc,
      bcc: d.bcc,
      subject: d.subject,
      bodyHtml: d.bodyHtml,
      origin: d.origin,
      attachments: [],
      updatedAt: d.date,
      sendAt: null,
      sendError: null,
    });
    return id;
  }

  messagesOf(threadId: Id) {
    return [...this.state.messages.values()].filter((m) => m.threadId === threadId);
  }
}

export function defaultSettings(): Settings {
  return {
    ai: {
      enabled: true,
      hasApiKey: true,
      apiKeyHint: "3f9a",
      apiKeyValid: true,
      euOnly: true,
      euAvailable: true,
      model: "mistralai/mistral-small-3.2-24b-instruct",
      detectImportance: true,
      categorize: true,
      summaries: true,
      writingHelp: true,
      classifiedThisMonth: 1284,
      costThisMonthUsd: 0.4,
    },
    mcp: {
      enabled: true,
      allowRead: true,
      allowDrafts: true,
      allowOrganize: true,
      allowContacts: true,
      allowRules: false,
      connected: true,
      command: "stoke mcp",
    },
    privacy: { blockTrackers: true, blockRemoteImages: true, cleanLinks: true },
    general: { notifications: true, markReadOnOpen: true, undoSendSeconds: 5 },
  };
}

// ---------- Seeded generator for the long tail ----------

function seeded(seed: number) {
  let s = seed;
  return () => {
    s = (s * 1664525 + 1013904223) % 4294967296;
    return s / 4294967296;
  };
}

const FIRST = [
  "Anna",
  "Lukas",
  "Laura",
  "Noah",
  "Mia",
  "Elias",
  "Luca",
  "Sara",
  "David",
  "Nina",
  "Simon",
  "Julia",
  "Jan",
  "Lena",
  "Fabian",
  "Melanie",
  "Andrea",
  "Claudia",
  "Thomas",
  "Beat",
  "Corinne",
  "Stefan",
  "Martina",
  "Patrick",
  "Nadine",
  "Rahel",
  "Dominik",
  "Adrian",
  "Jana",
  "Matthias",
  "Seraina",
  "Gian",
];
// Every generated surname sorts after "SBB", so the top of the contact list
// stays exactly as designed while the total reaches 312.
const LAST = [
  "Schaller",
  "Schmid",
  "Schneider",
  "Schwarz",
  "Seiler",
  "Senn",
  "Sommer",
  "Spörri",
  "Stalder",
  "Stamm",
  "Stöckli",
  "Stucki",
  "Studer",
  "Suter",
  "Tanner",
  "Thommen",
  "Trachsel",
  "Tschanz",
  "Urech",
  "Vogt",
  "Walker",
  "Wälti",
  "Wenger",
  "Widmer",
  "Wirth",
  "Wolf",
  "Wüthrich",
  "Zaugg",
  "Ziegler",
  "Zimmermann",
  "Zürcher",
  "Zwahlen",
];
const BLOCKED: [string, string][] = [
  ["Sparpreis Direkt", "deals@sparpreis-direkt.example"],
  ["Super Gewinnspiel", "gewinn@super-gewinnspiel.example"],
  ["Top Kredit Sofort", "info@topkredit-sofort.example"],
  ["Versandhaus Luxa", "news@versandhaus-luxa.example"],
  ["Wunderdiät 24", "team@wunderdiaet24.example"],
  ["Zack Rabatt", "angebote@zackrabatt.example"],
];

const SUBJECTS: [string, string][] = [
  ["Kurze Frage zum Termin", "Passt es dir auch am Nachmittag? Sonst finden wir sicher einen anderen Tag."],
  ["Unterlagen für nächste Woche", "Anbei wie besprochen die Unterlagen. Sag Bescheid, wenn etwas fehlt."],
  ["Danke für gestern", "Es war ein schöner Abend. Lass uns das bald wiederholen."],
  ["Offerte erhalten", "Wir haben die Offerte erhalten und melden uns bis Ende Woche."],
  ["Protokoll der Sitzung", "Hier das Protokoll. Die offenen Punkte nehmen wir an der nächsten Sitzung auf."],
  ["Neue Adresse", "Ab Januar sind wir an der Bahnhofstrasse 12 zu finden."],
  ["Fotos vom Anlass", "Die Fotos sind online. Das Passwort schicke ich dir separat."],
  ["Rückmeldung zum Entwurf", "Mir gefällt die zweite Variante besser, die Schrift wirkt ruhiger."],
];

// ---------- Fixture set ----------

export function createFixtures(now = Date.now()): MockState {
  const b = new Builder();
  const A = ACC;

  b.account(A.atelier, "Atelier Nord", "mara@atelier-nord.example", "triage", ["Aufträge", "Rechnungen"], "Freundliche Grüsse\nMara Keller\nAtelier Nord");
  b.account(A.wanderlog, "Wanderlog", "team@wanderlog.example", "triage", ["Investoren"]);
  b.account(A.privat, "Privat", "mara@kellerpost.example", "triage", ["Reisen"]);
  b.account(A.tramhaus, "Tramhaus", "hallo@tramhaus.example", "read", ["Programm"]);
  b.account(A.ruderclub, "Ruderclub", "vorstand@ruderclub-see.example", "read", []);

  // --- Today ---
  const jonasThread = b.thread({
    account: A.atelier,
    important: true,
    subject: "Offerte Website-Relaunch: zwei Rückfragen",
    messages: [
      {
        from: jonas,
        date: at(0, "09:42", now),
        seen: false,
        summary: "Jonas fragt, ob Französisch im Preis enthalten ist und ob der Go-live auf März vorgezogen werden kann.",
        text: "Hoi Mara, danke für die Offerte. Bevor wir unterschreiben, hätten wir noch zwei Rückfragen:\n\n1. Ist die Mehrsprachigkeit mit Deutsch und Französisch im Preis enthalten, oder kommt das separat dazu?\n2. Könnten wir den Go-live auf Anfang März vorziehen? Wir möchten die neue Seite an der Holzbaumesse in Bern zeigen.\n\nIm Anhang noch unser Logo als Vektordatei.\n\nLiebe Grüsse\nJonas\n\nBrunner Holzbau AG\nJonas Brunner, Geschäftsleitung\n044 555 01 42",
        attachments: [["Brunner-Holzbau-Logo.pdf", "application/pdf", 248_000]],
      },
    ],
  });
  const jonasMsg = b.messagesOf(jonasThread)[0];

  b.thread({
    account: A.wanderlog,
    category: "notification",
    logo: "stripe.example",
    subject: "Auszahlung von CHF 2’480.00 ist unterwegs",
    messages: [
      {
        from: stripe,
        date: at(0, "09:10", now),
        seen: false,
        html: stripeHtml,
        snippet: "Die Auszahlung trifft voraussichtlich am 14. Dezember auf deinem Konto ein.",
        privacy: { trackersBlocked: 1, imagesBlocked: 0, linksCleaned: 1 },
      },
    ],
  });

  b.thread({
    account: A.privat,
    category: "newsletter",
    logo: "sbb.example",
    subject: "Fahrplanwechsel am 13. Dezember: Das ändert sich",
    messages: [
      {
        from: sbb,
        date: at(0, "08:31", now),
        seen: true,
        html: sbbHtml,
        htmlLoaded: sbbHtmlLoaded,
        snippet: "Ab Sonntag gilt der neue Fahrplan. Prüfe deine gewohnten Verbindungen am besten schon jetzt.",
        summary: "Neuer Fahrplan ab Sonntag, einzelne Abfahrten verschieben sich um wenige Minuten.",
        privacy: { trackersBlocked: 2, imagesBlocked: 4, linksCleaned: 1 },
        unsubscribe: { method: "oneClick", target: "https://www.sbb.ch/newsletter/unsubscribe" },
      },
    ],
  });

  b.thread({
    account: A.atelier,
    important: true,
    subject: "Re: Fotos vom Shooting",
    messages: [
      {
        from: me[A.atelier],
        to: [selina],
        date: at(-3, "16:10", now),
        subject: "Fotos vom Shooting",
        text: "Hoi Selina\n\nWie weit bist du mit der Auswahl? Für die Website bräuchten wir etwa zwölf Bilder im Querformat.\n\nLiebe Grüsse\nMara",
      },
      {
        from: selina,
        date: at(-2, "11:24", now),
        text: "Hoi Mara\n\nIch bin dran. Morgen früh sollte alles im Ordner liegen. Die Serie in der Werkstatt ist richtig schön geworden.\n\nSelina",
      },
      {
        from: selina,
        date: at(0, "08:05", now),
        seen: false,
        text: "Die Auswahl liegt im Ordner. Schau dir vor allem die Serie am Fenster an, die passt gut zur Startseite. Den Kontaktbogen habe ich dir angehängt.\n\nWenn du andere Ausschnitte möchtest, sag einfach Bescheid.\n\nSelina",
        attachments: [["Kontaktbogen-Auswahl.pdf", "application/pdf", 3_400_000]],
      },
    ],
  });

  b.thread({
    account: A.wanderlog,
    category: "notification",
    logo: "github.example",
    subject: "[wanderlog/app] Offline-Sync für gespeicherte Routen (#482)",
    messages: [
      {
        from: github,
        date: at(0, "07:48", now),
        seen: false,
        html: githubHtml,
        snippet: "timo-frei möchte dein Review für diesen Pull Request.",
        unsubscribe: { method: "link", target: "https://github.com/notifications/unsubscribe" },
      },
    ],
  });

  // --- Yesterday ---
  b.thread({
    account: A.atelier,
    category: "receipt",
    logo: "infomaniak.example",
    subject: "Deine Rechnung für Dezember ist verfügbar",
    messages: [
      {
        from: infomaniak,
        date: at(-1, "16:20", now),
        html: infomaniakHtml,
        snippet: "Die Rechnung über CHF 14.90 wird am 15. Dezember abgebucht.",
        privacy: { trackersBlocked: 1, imagesBlocked: 0, linksCleaned: 1 },
        attachments: [["Rechnung-2026-12.pdf", "application/pdf", 86_000]],
      },
    ],
  });

  b.thread({
    account: A.ruderclub,
    important: true,
    subject: "Vorstandssitzung im Januar",
    messages: [
      {
        from: nora,
        date: at(-1, "14:05", now),
        seen: false,
        text: "Könnt ihr mir bis Freitag eure Daten schicken? Ich mache dann eine Umfrage und wir nehmen den Abend, an dem die meisten können.\n\nTraktanden bisher: Budget 2027, Bootshaus-Umbau, Regatta im Mai.\n\nGruss\nNora",
      },
    ],
  });

  b.thread({
    account: A.privat,
    category: "notification",
    logo: "galaxus.example",
    subject: "Deine Bestellung ist unterwegs",
    messages: [
      {
        from: galaxus,
        date: at(-1, "11:30", now),
        html: galaxusHtml,
        snippet: "Das Paket wird voraussichtlich morgen zugestellt. Du kannst die Sendung jederzeit verfolgen.",
        privacy: { trackersBlocked: 3, imagesBlocked: 0, linksCleaned: 1 },
      },
    ],
  });

  b.thread({
    account: A.atelier,
    category: "notification",
    logo: "figma.example",
    subject: "Timo Frei hat dich in «Wanderlog Onboarding» erwähnt",
    messages: [{ from: figma, date: at(-1, "09:15", now), html: figmaHtml }],
  });

  // --- This week ---
  b.thread({
    account: A.wanderlog,
    folder: "inbox",
    subject: "Kurzes Update vor dem Board-Meeting",
    messages: [
      {
        from: tanja,
        date: at(-2, "17:40", now),
        seen: false,
        pending: true,
        text: "Hallo Mara\n\nKannst du mir bis Montag die aktuellen Nutzerzahlen schicken? Eine grobe Zahl reicht, wir gehen am Meeting ohnehin durch die Details.\n\nBesten Dank\nTanja",
      },
    ],
  });
  b.thread({
    account: A.atelier,
    subject: "Feedback zum Logo",
    messages: [
      {
        from: urs,
        date: at(-2, "15:12", now),
        seen: false,
        text: "Hoi Mara\n\nDas Logo funktioniert im Druck sehr gut. Einzig das Grau ist auf Recyclingpapier etwas flau. Können wir eine Spur dunkler gehen?\n\nGruss Urs",
      },
    ],
  });
  b.thread({
    account: A.privat,
    subject: "Skitag im Januar?",
    messages: [
      {
        from: reto,
        date: at(-2, "20:31", now),
        seen: false,
        text: "Hoi Mara\n\nWir planen einen Skitag am 16. Januar, wahrscheinlich Engelberg. Bist du dabei? Zug um 07:12 ab Luzern.\n\nReto",
      },
    ],
  });
  b.thread({
    account: A.atelier,
    subject: "Anfrage: Speisekarte für den Frühling",
    messages: [
      {
        from: sandra,
        date: at(-3, "10:02", now),
        seen: false,
        text: "Guten Tag Frau Keller\n\nWir möchten unsere Speisekarte für die Frühlingssaison neu gestalten lassen. Hätten Sie im Februar Kapazität? Gerne schicke ich Ihnen die Texte.\n\nFreundliche Grüsse\nSandra Steiner",
      },
    ],
  });
  b.thread({
    account: A.privat,
    category: "receipt",
    subject: "Deine Mobile-Rechnung ist da",
    messages: [
      {
        from: swisscom,
        date: at(-3, "06:00", now),
        seen: false,
        html: `<p>Hallo Mara</p><p>Deine Rechnung für Dezember über <b>CHF 39.00</b> ist bereit. Sie wird am 30. Dezember fällig.</p><p>Freundliche Grüsse<br>Swisscom</p>`,
        attachments: [["Rechnung-Dezember.pdf", "application/pdf", 112_000]],
      },
    ],
  });
  b.thread({
    account: A.atelier,
    subject: "Termin Fotoshooting Januar",
    messages: [
      {
        from: nadia,
        date: at(-4, "13:20", now),
        seen: false,
        text: "Hallo Mara\n\nFür das Shooting im Januar hätten wir den 14. oder den 21. zur Auswahl. Welcher Tag passt dir besser?\n\nLiebe Grüsse\nNadia",
      },
    ],
  });
  b.thread({
    account: A.atelier,
    subject: "Re: Kick-off am Donnerstag",
    messages: [
      {
        from: me[A.atelier],
        to: [jonas],
        date: at(-5, "10:30", now),
        subject: "Kick-off am Donnerstag",
        text: "Hoi Jonas\n\nWie besprochen treffen wir uns am Donnerstag um 14 Uhr bei euch in der Werkstatt. Ich bringe die ersten Skizzen mit.\n\nLiebe Grüsse\nMara",
      },
      {
        from: jonas,
        date: at(-4, "16:45", now),
        text: "Hoi Mara\n\nPerfekt, wir freuen uns. Kaffee steht bereit.\n\nJonas",
      },
    ],
  });
  b.thread({
    account: A.privat,
    category: "receipt",
    logo: "twint.example",
    subject: "Zahlung an Bäckerei Frey bestätigt",
    messages: [{ from: twint, date: at(-4, "07:53", now), html: twintHtml, seen: false }],
  });
  b.thread({
    account: A.tramhaus,
    subject: "Programm Januar: Wer übernimmt welchen Abend?",
    messages: [
      {
        from: lea,
        date: at(-5, "19:12", now),
        text: "Hallo zusammen\n\nDas Programm für Januar steht. Tragt euch bitte bis Sonntag in die Liste ein, damit jeder Abend zwei Leute hat.\n\nLea",
      },
    ],
  });
  b.thread({
    account: A.ruderclub,
    subject: "Jahresbeitrag 2027",
    messages: [
      {
        from: marco,
        date: at(-6, "08:40", now),
        text: "Liebe Vorstandsmitglieder\n\nDie Rechnungen für den Jahresbeitrag gehen Anfang Januar raus. Bitte prüft die Mitgliederliste im Anhang.\n\nMarco",
        attachments: [["Mitgliederliste-2027.xlsx", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet", 54_000]],
      },
    ],
  });
  b.thread({
    account: A.wanderlog,
    subject: "Release 2.4: Was noch fehlt",
    messages: [
      {
        from: timo,
        date: at(-7, "09:00", now),
        text: "Hoi Mara\n\nFür 2.4 fehlen noch die Texte im Onboarding und die neue Kartenlegende. Der Rest ist im Review.\n\nTimo",
      },
      { from: me[A.wanderlog], to: [timo], date: at(-7, "11:20", now), text: "Danke Timo. Die Texte schicke ich dir bis Mittwoch." },
      { from: timo, date: at(-6, "17:05", now), text: "Top, dann planen wir den Release für Freitag." },
    ],
  });

  // --- Older ---
  b.thread({
    account: A.atelier,
    folder: "Aufträge",
    subject: "Unterlagen für die Offerte",
    messages: [
      {
        from: jonas,
        date: at(-13, "15:30", now),
        text: "Hoi Mara\n\nWie besprochen die Unterlagen: unser bisheriges Logo, die Texte der alten Website und ein paar Fotos aus der Werkstatt.\n\nGruss Jonas",
        attachments: [
          ["Texte-alte-Website.docx", "application/vnd.openxmlformats-officedocument.wordprocessingml.document", 61_000],
          ["Werkstatt-Fotos.zip", "application/zip", 18_400_000],
        ],
      },
    ],
  });

  const rand = seeded(42);
  const accountsForFiller = [A.atelier, A.wanderlog, A.privat, A.tramhaus, A.ruderclub];
  const fillerPeople: Address[] = [];
  for (let i = 0; i < 24; i++) {
    const first = FIRST[Math.floor(rand() * FIRST.length)];
    const last = LAST[Math.floor(rand() * LAST.length)];
    fillerPeople.push(
      p(`${first} ${last}`, `${first}.${last}`.toLowerCase().replace(/ä/g, "ae").replace(/ö/g, "oe").replace(/ü/g, "ue") + "@mail.example"),
    );
  }
  for (let i = 0; i < 40; i++) {
    const account = accountsForFiller[i % accountsForFiller.length];
    const person = fillerPeople[i % fillerPeople.length];
    const [subject, text] = SUBJECTS[i % SUBJECTS.length];
    const offset = -14 - Math.floor(i * 1.4);
    const clock = `${String(7 + Math.floor(rand() * 12)).padStart(2, "0")}:${String(Math.floor(rand() * 60)).padStart(2, "0")}`;
    b.thread({
      account,
      folder: i % 5 === 4 ? "archive" : "inbox",
      subject,
      messages: [{ from: person, date: at(offset, clock, now), text: `Hallo Mara\n\n${text}\n\nGruss\n${person.name!.split(" ")[0]}` }],
    });
  }

  // --- Archive, folders, spam, trash ---
  const archivedNewsletters = [
    [theater, "Spielplan Januar: Drei Premieren"],
    [velostation, "Winterservice für dein Velo"],
    [zytglogge, "Kulturagenda: Was läuft über die Feiertage"],
  ] as const;
  const archivedIds = archivedNewsletters.map(([from, subject]) =>
    b.thread({
      account: A.privat,
      folder: "archive",
      category: "newsletter",
      subject,
      messages: [
        {
          from,
          date: at(-1, "17:30", now),
          html: newsletterHtml(subject, "Alles Wichtige auf einen Blick."),
          privacy: { trackersBlocked: 2, imagesBlocked: 1, linksCleaned: 1 },
          unsubscribe: { method: "mailto", target: `mailto:${from.email}?subject=unsubscribe` },
        },
      ],
    }),
  );

  const invoiceThread = b.thread({
    account: A.atelier,
    folder: "Rechnungen",
    category: "receipt",
    subject: "Rechnung für Dezember",
    messages: [
      {
        from: anna,
        date: at(-1, "08:02", now),
        seen: false,
        text: "Guten Tag Frau Keller\n\nIm Anhang erhalten Sie unsere Rechnung für die Buchhaltung im Dezember.\n\nFreundliche Grüsse\nAnna Schmid\nSchmid Treuhand",
        attachments: [["Rechnung-Treuhand-Dezember.pdf", "application/pdf", 92_000]],
      },
    ],
  });

  b.thread({
    account: A.privat,
    folder: "spam",
    category: "other",
    subject: "Sie haben gewonnen!",
    messages: [
      {
        from: p(BLOCKED[1][0], BLOCKED[1][1]),
        date: at(-2, "03:12", now),
        html: spamHtml,
        privacy: { trackersBlocked: 1, imagesBlocked: 1, linksCleaned: 0 },
        verified: false,
      },
    ],
  });
  b.thread({
    account: A.privat,
    folder: "spam",
    category: "other",
    subject: "Kredit in 24 Stunden",
    messages: [{ from: p(BLOCKED[2][0], BLOCKED[2][1]), date: at(-3, "04:40", now), text: "Ohne Bonitätsprüfung, sofort ausbezahlt." }],
  });
  b.thread({
    account: A.atelier,
    folder: "trash",
    category: "newsletter",
    subject: "Letzte Chance: 30 % auf alles",
    messages: [
      {
        from: p(BLOCKED[0][0], BLOCKED[0][1]),
        date: at(-2, "12:00", now),
        html: newsletterHtml("Letzte Chance", "Nur heute 30 % auf alles."),
      },
    ],
  });

  // --- Drafts ---
  const mcpDraftId = b.draft(A.atelier, jonasThread, {
    mode: "reply",
    sourceMessageId: jonasMsg.id,
    to: [jonas],
    cc: [],
    bcc: [],
    subject: "Re: Offerte Website-Relaunch: zwei Rückfragen",
    origin: "mcp",
    date: now - 4 * MINUTE,
    bodyHtml:
      "<p>Hoi Jonas</p><p>Danke für deine Rückfragen. Kurz zu beiden Punkten: Die Mehrsprachigkeit ist in Position 4 enthalten, inklusive der Übersetzungen auf Französisch. Den Go-live können wir auf den 2. März vorziehen, wenn die Inhalte bis Ende Januar bei uns sind.</p><p>Passt dir ein kurzer Call am Montag um 10 Uhr?</p><p>Liebe Grüsse<br>Mara</p>" +
      quoteBlock(jonasMsg),
  });
  b.draft(A.atelier, null, {
    mode: "new",
    sourceMessageId: null,
    to: [nadia],
    cc: [],
    bcc: [],
    subject: "Angebot Fotografie Frühling",
    origin: "user",
    date: at(-1, "21:10", now),
    bodyHtml: "<p>Hallo Nadia</p><p>Wie versprochen mein Angebot für die Frühlingsserie. Ich rechne mit zwei Shootingtagen und</p>",
  });
  b.draft(A.wanderlog, null, {
    mode: "new",
    sourceMessageId: null,
    to: [],
    cc: [],
    bcc: [],
    subject: "Release Notes 2.4",
    origin: "user",
    date: at(-3, "18:44", now),
    bodyHtml: "<p>Neu in Wanderlog 2.4:</p><ul><li>Routen offline speichern</li><li>Neue Kartenlegende</li></ul>",
  });

  // --- Contacts ---
  const contacts: ContactRec[] = [];
  const add = (c: Partial<ContactRec> & { name: string; email: string }) => {
    contacts.push({
      id: contacts.length + 1,
      kind: "person",
      company: null,
      phone: null,
      logoDomain: null,
      important: false,
      blocked: false,
      spam: false,
      trustImages: false,
      messageCount: 1,
      firstSeen: at(-400, "10:00", now),
      lastSeen: at(-20, "10:00", now),
      accountIds: [A.atelier],
      ...c,
    });
  };
  add({ ...nora, name: nora.name!, important: true, messageCount: 37, accountIds: [A.ruderclub], lastSeen: at(-1, "14:05", now) });
  add({
    ...jonas,
    name: jonas.name!,
    company: "Brunner Holzbau AG",
    phone: "044 555 01 42",
    important: true,
    trustImages: true,
    messageCount: 48,
    firstSeen: new Date(2024, 2, 18, 10, 0).getTime(),
    lastSeen: at(0, "09:42", now),
  });
  add({ ...figma, name: "Figma", kind: "company", logoDomain: "figma.example", messageCount: 112 });
  add({ ...timo, name: timo.name!, messageCount: 214, accountIds: [A.wanderlog] });
  add({ ...galaxus, name: "Galaxus", kind: "company", logoDomain: "galaxus.example", messageCount: 26, accountIds: [A.privat] });
  add({ ...github, name: "GitHub", kind: "company", logoDomain: "github.example", messageCount: 391, accountIds: [A.wanderlog] });
  add({ ...infomaniak, name: "Infomaniak", kind: "company", logoDomain: "infomaniak.example", messageCount: 24, trustImages: true });
  add({ ...selina, name: selina.name!, important: true, messageCount: 63 });
  add({ ...sbb, name: "SBB", kind: "company", logoDomain: "sbb.example", messageCount: 52, accountIds: [A.privat] });
  add({ ...stripe, name: "Stripe", kind: "company", logoDomain: "stripe.example", messageCount: 88, accountIds: [A.wanderlog] });
  add({ ...twint, name: "TWINT", kind: "company", logoDomain: "twint.example", messageCount: 140, accountIds: [A.privat] });
  add({ ...swisscom, name: "Swisscom", kind: "company", messageCount: 36, accountIds: [A.privat] });
  add({ ...theater, name: theater.name!, kind: "company", messageCount: 18, accountIds: [A.privat] });
  add({ ...velostation, name: velostation.name!, kind: "company", messageCount: 7, accountIds: [A.privat] });
  add({ ...zytglogge, name: zytglogge.name!, kind: "company", messageCount: 31, accountIds: [A.privat] });
  for (const person of [sandra, urs, nadia, tanja, reto, lea, marco, anna]) {
    const account =
      person === tanja
        ? A.wanderlog
        : person === reto
          ? A.privat
          : person === lea
            ? A.tramhaus
            : person === marco
              ? A.ruderclub
              : A.atelier;
    add({ ...person, name: person.name!, messageCount: 3 + Math.floor(rand() * 30), accountIds: [account] });
  }
  for (const [name, email] of BLOCKED) {
    add({ name, email, kind: "company", blocked: true, spam: true, messageCount: 2 + Math.floor(rand() * 9), accountIds: [A.privat] });
  }
  const seen = new Set(contacts.map((c) => c.email));
  for (const person of fillerPeople) {
    if (seen.has(person.email)) continue;
    seen.add(person.email);
    add({
      ...person,
      name: person.name!,
      messageCount: 1 + Math.floor(rand() * 12),
      accountIds: [accountsForFiller[Math.floor(rand() * 5)]],
    });
  }
  let n = 0;
  while (contacts.length < 312) {
    const first = FIRST[n % FIRST.length];
    const last = LAST[Math.floor(n / FIRST.length + n * 7) % LAST.length];
    n++;
    const email = `${first}.${last}`.toLowerCase().replace(/ä/g, "ae").replace(/ö/g, "oe").replace(/ü/g, "ue") + "@mail.example";
    if (seen.has(email)) continue;
    seen.add(email);
    add({ name: `${first} ${last}`, email, messageCount: 1 + Math.floor(rand() * 8), accountIds: [accountsForFiller[n % 5]] });
  }
  b.state.contacts = contacts;

  // --- Rules ---
  const folderId = (acc: Id, name: string) => b.folderId(acc, name);
  b.state.rules = [
    {
      id: 1,
      name: "Aufträge von Brunner Holzbau",
      enabled: true,
      accountId: A.atelier,
      match: "all",
      conditions: [
        { field: "from", op: "endsWith", value: "brunner-holzbau.ch" },
        { field: "hasAttachment", op: "is", value: "true" },
      ],
      actions: [{ kind: "move", folderId: folderId(A.atelier, "Aufträge") }],
    },
    {
      id: 2,
      name: "Rechnungen ablegen",
      enabled: true,
      accountId: A.atelier,
      match: "any",
      conditions: [{ field: "subject", op: "contains", value: "Rechnung" }],
      actions: [{ kind: "move", folderId: folderId(A.atelier, "Rechnungen") }],
    },
    {
      id: 3,
      name: "Newsletter privat",
      enabled: false,
      accountId: A.privat,
      match: "all",
      conditions: [{ field: "category", op: "is", value: "newsletter" }],
      actions: [{ kind: "archive" }, { kind: "markRead" }],
    },
  ];

  // --- Activity ---
  const s = b.state;
  const moveThread = (threadId: Id, folder: Id) => {
    for (const m of s.messages.values()) if (m.threadId === threadId && !m.draft) m.folderId = folder;
  };
  s.activity = [
    {
      id: 3,
      actor: "mcp",
      summary: "Entwurf erstellt: Re: Offerte Website-Relaunch",
      accountId: A.atelier,
      at: now - 4 * MINUTE,
      undoable: true,
      undone: false,
      undo: () => {
        s.drafts.delete(mcpDraftId);
        s.messages.delete(mcpDraftId);
      },
    },
    {
      id: 2,
      actor: "mcp",
      summary: "3 Newsletter archiviert",
      accountId: A.privat,
      at: at(-1, "18:02", now),
      undoable: true,
      undone: false,
      undo: () => archivedIds.forEach((id) => moveThread(id, folderId(A.privat, "inbox"))),
    },
    {
      id: 1,
      actor: "mcp",
      summary: "In Rechnungen verschoben: Rechnung für Dezember",
      accountId: A.atelier,
      at: at(-1, "08:15", now),
      undoable: true,
      undone: false,
      undo: () => moveThread(invoiceThread, folderId(A.atelier, "inbox")),
    },
    {
      id: 0,
      actor: "rule",
      summary: "Regel «Aufträge von Brunner Holzbau»: Unterlagen für die Offerte verschoben",
      accountId: A.atelier,
      at: at(-13, "15:31", now),
      undoable: false,
      undone: false,
      undo: null,
    },
  ];

  s.spark.accounts = s.accounts.map((a, i) => ({
    index: i,
    name: a.name,
    email: a.email,
    displayName: a.displayName,
    imap: a.imap,
    smtp: a.smtp,
    alreadyAdded: true,
  }));

  return s;
}

export function quoteBlock(m: MsgRec): string {
  const d = new Date(m.date);
  const date = d.toLocaleDateString("de-CH", { day: "numeric", month: "numeric", year: "numeric" });
  const time = d.toLocaleTimeString("de-CH", { hour: "2-digit", minute: "2-digit" });
  const who = m.from.name ? `${m.from.name} &lt;${m.from.email}&gt;` : m.from.email;
  const quoted = m.text ? textToHtml(m.text) : (m.html ?? "");
  return `<p>Am ${date} um ${time} schrieb ${who}:</p><blockquote type="cite">${quoted}</blockquote>`;
}

export const SELF = me;

/** The models offered in the mock, with privacy flags as the backend would verify them. */
export const AI_MODELS = [
  { id: "mistralai/mistral-small-3.2-24b-instruct", name: "Mistral Small", euHosted: true, zeroRetention: true },
  { id: "mistralai/mistral-medium-3.1", name: "Mistral Medium", euHosted: true, zeroRetention: true },
  { id: "google/gemini-2.5-flash-lite", name: "Gemini Flash Lite", euHosted: false, zeroRetention: false },
];

/** Older mail for the first-sync scenario: read, spread over two years, mostly in Atelier Nord. */
export function fillerMessages(state: MockState, count: number, now = Date.now()): MsgRec[] {
  const rand = seeded(7);
  const out: MsgRec[] = [];
  const accounts = state.accounts.map((a) => a.id);
  for (let i = 0; i < count; i++) {
    const accountId = i % 3 === 0 ? accounts[i % accounts.length] : accounts[0];
    const inbox = state.folders.find((f) => f.accountId === accountId && f.role === "inbox")!;
    const first = FIRST[Math.floor(rand() * FIRST.length)];
    const last = LAST[Math.floor(rand() * LAST.length)];
    const from = p(
      `${first} ${last}`,
      `${first}.${last}`.toLowerCase().replace(/ä/g, "ae").replace(/ö/g, "oe").replace(/ü/g, "ue") + "@mail.example",
    );
    const [subject, body] = SUBJECTS[i % SUBJECTS.length];
    const text = `Hallo Mara\n\n${body}\n\nGruss\n${first}`;
    const threadId = state.nextId++;
    const id = state.nextId++;
    state.threads.set(threadId, { id: threadId, accountId, category: "person", important: false, logoDomain: null, snoozedUntil: null });
    out.push({
      id,
      threadId,
      accountId,
      folderId: inbox.id,
      from,
      to: [me[accountId]],
      cc: [],
      bcc: [],
      replyTo: null,
      subject,
      date: at(
        -20 - Math.floor(i * 0.6),
        `${String(7 + Math.floor(rand() * 12)).padStart(2, "0")}:${String(Math.floor(rand() * 60)).padStart(2, "0")}`,
        now,
      ),
      seen: true,
      starred: false,
      answered: false,
      draft: false,
      summary: null,
      senderVerified: true,
      html: null,
      htmlLoaded: null,
      text,
      snippet: makeSnippet(text, null),
      remoteImagesAllowed: false,
      privacy: { trackersBlocked: 0, imagesBlocked: 0, linksCleaned: 0 },
      attachments: [],
      unsubscribe: null,
    });
  }
  return out;
}
