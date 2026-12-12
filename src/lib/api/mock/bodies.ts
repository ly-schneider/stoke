// Mail bodies exactly as stoke-privacy hands them over (see docs/architecture.md,
// "Mail rendering and privacy"): remote images become
// `<span data-stoke-placeholder>` with the image's size inline and the alt text
// as content; links carry rel, target, `data-stoke-host` and, when it applies,
// `data-stoke-cleaned` and `data-stoke-mismatch`. The "loaded" variants stand
// in for images fetched through stoke-remote; they are local SVGs so the mock
// never touches the network.

function svg(width: number, height: number, body: string, bg: string): string {
  const markup = `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}" viewBox="0 0 ${width} ${height}"><rect width="100%" height="100%" fill="${bg}"/>${body}</svg>`;
  return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(markup)}`;
}

/** A remote image: a placeholder while blocked, the image once allowed. */
function image(alt: string, width: number, height: number, src: string | null, kind: "blocked" | "missing" = "blocked"): string {
  if (src) return `<img src="${src}" alt="${alt}" width="${width}" height="${height}">`;
  const style = `display:inline-block;width:${width}px;aspect-ratio:${width}/${height};max-width:100%;box-sizing:border-box;overflow:hidden`;
  return `<span data-stoke-placeholder="${kind}" style="${style}" title="${alt}">${alt}</span>`;
}

/** A link as the sanitiser leaves it. */
function link(href: string, text: string, opts: { cleaned?: boolean; mismatch?: boolean; style?: string } = {}): string {
  const host = new URL(href).hostname;
  const attrs = [
    `href="${href}"`,
    opts.style ? `style="${opts.style}"` : "",
    opts.cleaned ? `data-stoke-cleaned="true"` : "",
    `data-stoke-host="${host}"`,
    `target="_blank"`,
    opts.mismatch ? `data-stoke-mismatch="true"` : "",
    `rel="noopener noreferrer"`,
  ].filter(Boolean);
  return `<a ${attrs.join(" ")}>${text}</a>`;
}

const trainHero = svg(
  600,
  200,
  `<rect x="0" y="150" width="600" height="50" fill="#d9d6cf"/><rect x="70" y="80" width="420" height="70" rx="18" fill="#eb0000"/><rect x="100" y="96" width="60" height="26" rx="6" fill="#fff"/><rect x="180" y="96" width="60" height="26" rx="6" fill="#fff"/><rect x="260" y="96" width="60" height="26" rx="6" fill="#fff"/><rect x="340" y="96" width="60" height="26" rx="6" fill="#fff"/><circle cx="130" cy="152" r="10" fill="#333"/><circle cx="430" cy="152" r="10" fill="#333"/>`,
  "#eef1f4",
);

const mapImage = svg(
  600,
  300,
  `<path d="M40 240 C160 180 220 220 300 150 S480 60 560 80" stroke="#eb0000" stroke-width="6" fill="none"/><path d="M60 80 C180 120 260 90 340 160 S500 250 560 230" stroke="#6b7280" stroke-width="4" fill="none" stroke-dasharray="10 8"/><circle cx="300" cy="150" r="12" fill="#111"/><circle cx="40" cy="240" r="8" fill="#111"/><circle cx="560" cy="80" r="8" fill="#111"/>`,
  "#f4f2ec",
);

const appBadge = svg(
  600,
  120,
  `<rect x="180" y="30" width="240" height="60" rx="14" fill="#111"/><rect x="200" y="48" width="24" height="24" rx="6" fill="#fff"/><rect x="236" y="52" width="160" height="16" rx="4" fill="#fff"/>`,
  "#ffffff",
);

const footerLogo = svg(
  600,
  80,
  `<rect x="270" y="20" width="60" height="40" rx="6" fill="#eb0000"/><path d="M285 40h30M300 28v24" stroke="#fff" stroke-width="5"/>`,
  "#ffffff",
);

function sbb(loaded: boolean): string {
  const img = (alt: string, w: number, h: number, src: string) => image(alt, w, h, loaded ? src : null);
  return `<div>
${img("Zug im Bahnhof", 600, 200, trainHero)}
<h2>Am Sonntag wechselt der Fahrplan</h2>
<p>Am 13. Dezember 2026 tritt der neue Fahrplan in Kraft. Auf vielen Strecken verschieben sich die Abfahrtszeiten um einige Minuten, einzelne Verbindungen fahren neu direkt. Prüfe deine gewohnten Verbindungen am besten schon jetzt.</p>
<p>${link("https://www.sbb.ch/de/fahrplan.html", "Online-Fahrplan öffnen →", { cleaned: true })}</p>
<h3>Was sich ändert</h3>
<p>Mehr Direktverbindungen am Abend, dichterer Takt in den Agglomerationen und neue Anschlüsse an den Regionalverkehr.</p>
${img("Netzkarte mit den neuen Linien", 600, 300, mapImage)}
<h3>Tipp für Pendlerinnen und Pendler</h3>
<p>Speichere deine Verbindungen in der App. Du bekommst eine Mitteilung, sobald sich eine Abfahrt ändert.</p>
${img("App herunterladen", 600, 120, appBadge)}
<p>Gute Reise<br>Deine SBB</p>
${img("SBB", 600, 80, footerLogo)}
<p style="font-size:12px">Du erhältst diese Mail, weil du den SBB Newsletter abonniert hast. ${link("https://www.sbb.ch/de/newsletter.html", "Einstellungen")}</p>
</div>`;
}

export const sbbHtml = sbb(false);
export const sbbHtmlLoaded = sbb(true);

export const stripeHtml = `<table width="100%" cellpadding="0" cellspacing="0" bgcolor="#f6f9fc" style="background-color:#f6f9fc;padding:32px 0;font-family:-apple-system,'Helvetica Neue',Arial,sans-serif">
<tr><td align="center">
<table width="520" cellpadding="0" cellspacing="0" style="background-color:#ffffff;border-radius:10px;padding:36px 40px;color:#30313d">
<tr><td>
<p style="margin:0 0 24px;font-size:13px;color:#687385">Wanderlog GmbH</p>
<h1 style="margin:0 0 12px;font-size:26px;line-height:32px;font-weight:600;color:#1a1f36">CHF 2’480.00 ist unterwegs</h1>
<p style="margin:0 0 28px;font-size:15px;line-height:24px;color:#414552">Die Auszahlung trifft voraussichtlich am 14. Dezember auf deinem Konto ein.</p>
<table width="100%" cellpadding="0" cellspacing="0" style="font-size:14px;line-height:22px;color:#414552;border-top:1px solid #ebeef1">
<tr><td style="padding:12px 0;color:#687385">Betrag</td><td align="right" style="padding:12px 0">CHF 2’480.00</td></tr>
<tr><td style="padding:12px 0;color:#687385;border-top:1px solid #ebeef1">Voraussichtliche Ankunft</td><td align="right" style="padding:12px 0;border-top:1px solid #ebeef1">14. Dezember 2026</td></tr>
<tr><td style="padding:12px 0;color:#687385;border-top:1px solid #ebeef1">Bankkonto</td><td align="right" style="padding:12px 0;border-top:1px solid #ebeef1">PostFinance •••• 4021</td></tr>
</table>
<p style="margin:28px 0 0">${link("https://dashboard.stripe.com/payouts", "Auszahlung ansehen", { cleaned: true, style: "display:inline-block;background-color:#635bff;color:#ffffff;padding:10px 18px;border-radius:6px;text-decoration:none;font-weight:600;font-size:14px" })}</p>
</td></tr></table>
<p style="margin:20px 0 0;font-size:12px;color:#8792a2">Stripe Payments Europe, Ltd.</p>
</td></tr></table>`;

export const galaxusHtml = `<table width="100%" cellpadding="0" cellspacing="0" bgcolor="#ffffff" style="background-color:#ffffff;font-family:Arial,sans-serif;color:#000">
<tr><td style="padding:28px 32px">
<p style="margin:0 0 20px;font-size:22px;font-weight:700">Deine Bestellung ist unterwegs</p>
<p style="margin:0 0 16px;font-size:15px;line-height:22px">Hallo Mara<br>Das Paket wird voraussichtlich morgen zugestellt. Du kannst die Sendung jederzeit verfolgen.</p>
<table width="100%" cellpadding="0" cellspacing="0" style="background-color:#f3f3f3;border-radius:8px">
<tr><td style="padding:16px;font-size:14px;line-height:22px"><b>Bestellung 7741-2290</b><br>1 × Wasserkocher, 1.7 l, Edelstahl<br>1 × Entkalker, 500 ml</td></tr>
</table>
<p style="margin:20px 0 0">${link("https://www.galaxus.ch/de/order", "Sendung verfolgen", { cleaned: true, style: "display:inline-block;background-color:#000;color:#fff;padding:12px 20px;text-decoration:none;font-weight:700;font-size:14px" })}</p>
</td></tr></table>`;

export const githubHtml = `<p><b>timo-frei</b> möchte dein Review für diesen Pull Request.</p>
<p>${link("https://github.com/wanderlog/app/pull/482", "#482 Offline-Sync für gespeicherte Routen")}</p>
<p>Gespeicherte Routen werden neu lokal in SQLite abgelegt und beim nächsten Start abgeglichen. Konflikte löst die neuere Änderung.</p>
<ul><li>12 Dateien geändert</li><li>+418 −96</li></ul>
<p style="font-size:12px">Du erhältst diese Mail, weil du als Reviewerin angefragt wurdest. ${link("https://github.com/notifications", "Benachrichtigungen verwalten")}</p>`;

export const infomaniakHtml = `<h2>Deine Rechnung für Dezember ist verfügbar</h2>
<p>Hallo Mara</p>
<p>Die Rechnung über <b>CHF 14.90</b> für dein Hosting-Paket wird am 15. Dezember von deiner Karte abgebucht. Du musst nichts weiter tun.</p>
<p>Die Rechnung findest du im Anhang und jederzeit im ${link("https://manager.infomaniak.com/billing", "Manager", { cleaned: true })}.</p>
<p>Freundliche Grüsse<br>Dein Infomaniak-Team</p>`;

export const figmaHtml = `<p><b>Timo Frei</b> hat dich in <b>Wanderlog Onboarding</b> erwähnt:</p>
<blockquote>@Mara kannst du die Illustration auf Screen 3 noch etwas ruhiger machen? Der Rest passt für mich.</blockquote>
<p>${link("https://www.figma.com/file/wanderlog-onboarding", "Kommentar öffnen")}</p>`;

export const twintHtml = `<p>Hallo Mara</p>
<p>Deine Zahlung von <b>CHF 12.40</b> an <b>Bäckerei Frey, Luzern</b> wurde bestätigt.</p>
<p>Datum: Montag, 7. Dezember 2026, 07:52</p>
<p>Deine TWINT</p>`;

export const newsletterHtml = (title: string, lead: string) => `<h2>${title}</h2>
<p>${lead}</p>
${image("Titelbild", 600, 220, null)}
<p>Mehr dazu liest du auf unserer Website.</p>
<p>${link("https://example.org/newsletter", "Weiterlesen", { cleaned: true })}</p>`;

/** Phishing-style spam: the link text names a bank, the target is elsewhere. */
export const spamHtml = `<p>Herzlichen Glückwunsch! Sie haben ein iPhone gewonnen.</p>
<p>Bestätigen Sie Ihre Daten bis heute Abend: ${link("https://login.gewinn-sofort.example/ubs", "www.ubs.com", { mismatch: true })}</p>
${image("Gewinn", 400, 300, null)}`;
