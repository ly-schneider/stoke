const ALLOWED = new Set(["P", "BR", "B", "STRONG", "I", "EM", "U", "A", "UL", "OL", "LI", "BLOCKQUOTE", "DIV", "SPAN"]);

/**
 * Reduces draft HTML to the small set the editor writes. Drafts may come from
 * MCP, so nothing that could load remote content or inject styles survives.
 */
export function sanitizeComposeHtml(html: string): string {
  const doc = new DOMParser().parseFromString(`<div>${html}</div>`, "text/html");
  const root = doc.body.firstElementChild as HTMLElement;
  const walk = (el: Element) => {
    for (const child of [...el.children]) {
      if (!ALLOWED.has(child.tagName)) {
        if (
          ["SCRIPT", "STYLE", "IMG", "IFRAME", "OBJECT", "EMBED", "LINK", "META", "SVG", "VIDEO", "AUDIO", "FORM"].includes(child.tagName)
        ) {
          child.remove();
        } else {
          walk(child);
          child.replaceWith(...child.childNodes);
        }
        continue;
      }
      for (const attr of [...child.attributes]) {
        const keep = child.tagName === "A" && attr.name === "href" && /^(https?:|mailto:)/i.test(attr.value);
        if (!keep) child.removeAttribute(attr.name);
      }
      walk(child);
    }
  };
  walk(root);
  return root.innerHTML;
}

/** Splits the quoted original ("Am … schrieb …") from what the user writes. */
export function splitQuote(html: string): { body: string; quote: string } {
  const doc = new DOMParser().parseFromString(`<div>${html}</div>`, "text/html");
  const root = doc.body.firstElementChild as HTMLElement;
  const cites = root.querySelectorAll(":scope > blockquote[type='cite']");
  const cite = cites[cites.length - 1];
  if (!cite) return { body: html, quote: "" };
  // The attribution line ("Am … schrieb …:") belongs to the quote.
  const before = cite.previousElementSibling;
  const start = before && /:\s*$/.test(before.textContent ?? "") ? before : cite;
  const quoted: Element[] = [];
  for (let el: Element | null = start; el; el = el.nextElementSibling) quoted.push(el);
  const quoteHtml = quoted.map((el) => el.outerHTML).join("");
  quoted.forEach((el) => el.remove());
  return { body: root.innerHTML, quote: quoteHtml };
}

export function htmlToText(html: string): string {
  const doc = new DOMParser().parseFromString(`<div>${html}</div>`, "text/html");
  const root = doc.body.firstElementChild as HTMLElement;
  root.querySelectorAll("br").forEach((br) => br.replaceWith("\n"));
  root.querySelectorAll("p, div, li, blockquote").forEach((el) => el.append("\n\n"));
  return (root.textContent ?? "").replace(/\n{3,}/g, "\n\n").trim();
}

export function textToHtml(text: string): string {
  const esc = (s: string) => s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
  return text
    .trim()
    .split(/\n{2,}/)
    .map((para) => `<p>${esc(para).replace(/\n/g, "<br>")}</p>`)
    .join("");
}

export function isBlank(html: string): boolean {
  return htmlToText(html).length === 0;
}

export function composeLinkUrl(input: string): string | null {
  const value = input.trim();
  if (!value || /[\u0000-\u0020\u007f]/.test(value)) return null;
  try {
    const url = new URL(/^[a-z][a-z\d+.-]*:/i.test(value) ? value : `https://${value}`);
    if (url.protocol === "mailto:") return url.pathname.includes("@") ? url.href : null;
    if ((url.protocol === "https:" || url.protocol === "http:") && url.hostname) return url.href;
  } catch {
    return null;
  }
  return null;
}
