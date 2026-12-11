import figtreeLatin from "@fontsource-variable/figtree/files/figtree-latin-wght-normal.woff2?url";
import figtreeLatinExt from "@fontsource-variable/figtree/files/figtree-latin-ext-wght-normal.woff2?url";

export interface PreparedMail {
  srcdoc: string;
  /** True when the mail brings its own backgrounds and needs a light card. */
  light: boolean;
}

// Phosphor "Image" and "Link" (regular), drawn into the mail document because
// it has no access to the app's icon components.
const IMAGE_ICON =
  "M216,40H40A16,16,0,0,0,24,56V200a16,16,0,0,0,16,16H216a16,16,0,0,0,16-16V56A16,16,0,0,0,216,40Zm0,16V158.75l-26.07-26.06a16,16,0,0,0-22.63,0l-20,20-44-44a16,16,0,0,0-22.62,0L40,149.37V56ZM40,172l52-52,80,80H40Zm176,28H194.63l-36-36,20-20L216,181.38V200ZM144,100a12,12,0,1,1,12,12A12,12,0,0,1,144,100Z";
const LINK_ICON =
  "M240,88.23a54.43,54.43,0,0,1-16,37L189.25,160a54.27,54.27,0,0,1-38.63,16h-.05A54.63,54.63,0,0,1,96,119.84a8,8,0,0,1,16,.45A38.62,38.62,0,0,0,150.58,160h0a38.39,38.39,0,0,0,27.31-11.31l34.75-34.75a38.63,38.63,0,0,0-54.63-54.63l-11,11A8,8,0,0,1,135.7,59l11-11A54.65,54.65,0,0,1,224,48,54.86,54.86,0,0,1,240,88.23ZM109,185.66l-11,11A38.41,38.41,0,0,1,70.6,208h0a38.63,38.63,0,0,1-27.29-65.94L78,107.31A38.63,38.63,0,0,1,144,135.71a8,8,0,0,0,16,.45A54.86,54.86,0,0,0,144,96a54.65,54.65,0,0,0-77.27,0L32,130.75A54.62,54.62,0,0,0,70.56,224h0a54.28,54.28,0,0,0,38.64-16l11-11A8,8,0,0,0,109,185.66Z";

function iconUrl(path: string, color: string): string {
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 256 256"><path fill="${color}" d="${path}"/></svg>`;
  return `url("data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}")`;
}

function tokens() {
  const style = typeof document !== "undefined" ? getComputedStyle(document.documentElement) : null;
  const v = (name: string, fallback: string) => style?.getPropertyValue(name).trim() || fallback;
  return {
    primary: v("--ink-primary", "#f3f2ee"),
    secondary: v("--ink-secondary", "#aba9a3"),
    tertiary: v("--ink-tertiary", "#8a8882"),
    raised: v("--bg-raised", "#242423"),
    active: v("--bg-active", "#3a3a38"),
    inverse: v("--ink-inverse", "#161615"),
  };
}

const BG_STYLE = /background(-color|-image)?\s*:\s*(?!\s*(transparent|none|inherit|initial|unset)\b)[^;]+/i;

/** A mail "brings its own backgrounds" when any element sets a background colour or image. */
export function hasOwnBackground(doc: Document): boolean {
  if (doc.querySelector("[bgcolor], [background]")) return true;
  for (const el of doc.querySelectorAll<HTMLElement>("[style]")) {
    if (BG_STYLE.test(el.getAttribute("style") ?? "")) return true;
  }
  for (const style of doc.querySelectorAll("style")) {
    if (BG_STYLE.test(style.textContent ?? "")) return true;
  }
  return false;
}

function blockedHeight(img: Element): number {
  const h = Number(img.getAttribute("height"));
  if (!Number.isFinite(h) || h <= 0) return 130;
  return Math.round(Math.min(260, Math.max(96, h * 0.65)));
}

function hostOf(href: string): string | null {
  try {
    return new URL(href).hostname.replace(/^www\./, "");
  } catch {
    return null;
  }
}

function css(light: boolean): string {
  const t = tokens();
  const fonts = `
@font-face{font-family:"Figtree Variable";font-style:normal;font-display:swap;font-weight:300 900;src:url(${figtreeLatin}) format("woff2-variations");unicode-range:U+0000-00FF,U+0131,U+0152-0153,U+02BB-02BC,U+02C6,U+02DA,U+02DC,U+0304,U+0308,U+0329,U+2000-206F,U+20AC,U+2122,U+2191,U+2193,U+2212,U+2215,U+FEFF,U+FFFD}
@font-face{font-family:"Figtree Variable";font-style:normal;font-display:swap;font-weight:300 900;src:url(${figtreeLatinExt}) format("woff2-variations");unicode-range:U+0100-02BA,U+02BD-02C5,U+02C7-02CC,U+02CE-02D7,U+02DD-02FF,U+0304,U+0308,U+0329,U+1D00-1DBF,U+1E00-1E9F,U+1EF2-1EFF,U+2020,U+20A0-20AB,U+20AD-20C0,U+2113,U+2C60-2C7F,U+A720-A7FF}`;
  const shared = `
html,body{margin:0;padding:0}
body{-webkit-font-smoothing:antialiased;overflow-wrap:anywhere;overflow:hidden}
img{max-width:100%;height:auto}
table{max-width:100%}
.stoke-blocked{display:flex;flex-direction:column;align-items:center;justify-content:center;gap:8px;margin:0 0 16px;border-radius:16px;background:${t.raised} !important;color:${t.tertiary} !important;font:500 12px/16px "Figtree Variable",system-ui,sans-serif}
.stoke-blocked::before{content:"";width:18px;height:18px;background:${iconUrl(IMAGE_ICON, t.tertiary)} center/contain no-repeat}
.stoke-link-hint{display:inline-flex;align-items:center;gap:6px;height:24px;padding:0 10px;margin-left:12px;border-radius:999px;background:${t.raised} !important;color:${t.tertiary} !important;font:500 12px/16px "Figtree Variable",system-ui,sans-serif;vertical-align:1px;white-space:nowrap}
.stoke-link-hint::before{content:"";width:12px;height:12px;background:${iconUrl(LINK_ICON, t.tertiary)} center/contain no-repeat}`;
  if (light) {
    return `${fonts}${shared}
body{font:15px/1.5 "Figtree Variable",system-ui,sans-serif;color:${t.inverse};background:transparent}`;
  }
  return `${fonts}${shared}
body{font:400 15px/24px "Figtree Variable",system-ui,sans-serif;color:${t.secondary};background:transparent}
body *{color:inherit !important;background-color:transparent !important;background-image:none !important;border-color:${t.active} !important;font-family:inherit !important}
body > :first-child{margin-top:0 !important}
p,ul,ol,table{margin:0 0 16px}
ul,ol{padding-left:22px}
li{margin:0 0 4px}
h1,h2{font-size:20px !important;line-height:26px !important;font-weight:500 !important;letter-spacing:-0.015em;margin:16px 0 17px;color:${t.primary} !important}
h3,h4,h5,h6{font-size:15px !important;line-height:20px !important;font-weight:600 !important;margin:15px 0 17px;color:${t.primary} !important}
b,strong{font-weight:600;color:${t.primary} !important}
a{color:${t.primary} !important;font-weight:600;text-decoration:none}
a:hover{text-decoration:underline;text-underline-offset:3px}
blockquote{margin:0 0 16px;padding:0 0 0 14px;border-left:2px solid ${t.active} !important}
hr{border:0;border-top:1px solid ${t.active} !important;margin:24px 0}
img{border-radius:12px}
.stoke-link-hint{font-weight:500}`;
}

export function prepareMailHtml(html: string): PreparedMail {
  const doc = new DOMParser().parseFromString(html, "text/html");

  for (const img of doc.querySelectorAll("img[data-stoke-blocked]")) {
    const tile = doc.createElement("div");
    tile.className = "stoke-blocked";
    tile.setAttribute("role", "img");
    const alt = img.getAttribute("alt");
    tile.setAttribute("aria-label", alt ? `Bild blockiert: ${alt}` : "Bild blockiert");
    tile.style.height = `${blockedHeight(img)}px`;
    tile.textContent = "Bild blockiert";
    img.replaceWith(tile);
  }

  const light = hasOwnBackground(doc);

  for (const a of doc.querySelectorAll<HTMLAnchorElement>("a[data-stoke-cleaned]")) {
    const host = hostOf(a.getAttribute("href") ?? "");
    if (!host) continue;
    const hint = doc.createElement("span");
    hint.className = "stoke-link-hint";
    hint.textContent = `${host} · Tracking-Parameter entfernt`;
    a.after(hint);
  }

  const srcdoc = `<!doctype html><html><head><meta charset="utf-8"><meta name="color-scheme" content="${light ? "light" : "dark"}"><style>${css(light)}</style></head><body>${doc.body.innerHTML}</body></html>`;
  return { srcdoc, light };
}

/** Link text that names a different site than the target is a classic phishing trick. */
export function linkMismatch(text: string, href: string): string | null {
  const target = hostOf(href);
  const shown = text
    .trim()
    .match(/^(?:https?:\/\/)?((?:[a-z0-9-]+\.)+[a-z]{2,})(?:[/?#]|$)/i)?.[1]
    ?.toLowerCase()
    .replace(/^www\./, "");
  if (!target || !shown) return null;
  return target === shown || target.endsWith(`.${shown}`) ? null : target;
}

export { hostOf };
