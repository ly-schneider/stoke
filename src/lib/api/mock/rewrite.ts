import type { RewriteRequest } from "../types";

// Canned stand-ins for the OpenRouter rewrite, good enough to exercise the UI.

const paragraphs = (text: string) =>
  text
    .split(/\n{2,}/)
    .map((p) => p.trim())
    .filter(Boolean);

function shorter(text: string): string {
  const paras = paragraphs(text);
  return paras
    .map((p, i) => {
      if (i === 0 || i === paras.length - 1) return p;
      const first = p.match(/^.*?[.!?](\s|$)/);
      return first ? first[0].trim() : p;
    })
    .join("\n\n");
}

function swap(text: string, pairs: [RegExp, string][]): string {
  return pairs.reduce((acc, [re, to]) => acc.replace(re, to), text);
}

const formalPairs: [RegExp, string][] = [
  [/\bHoi (\w+)/g, "Guten Tag $1"],
  [/\bHallo (\w+)/g, "Guten Tag $1"],
  [/Liebe Grüsse/g, "Freundliche Grüsse"],
  [/\bDanke für deine\b/g, "Vielen Dank für Ihre"],
  [/\bPasst dir\b/g, "Passt es Ihnen"],
  [/\bdeine\b/g, "Ihre"],
  [/\bdein\b/g, "Ihr"],
  [/\bdir\b/g, "Ihnen"],
  [/\bdich\b/g, "Sie"],
  [/\bdu\b/g, "Sie"],
];

const friendlyPairs: [RegExp, string][] = [
  [/Guten Tag (\w+)/g, "Hoi $1"],
  [/Freundliche Grüsse/g, "Liebe Grüsse"],
  [/Vielen Dank/g, "Merci vielmal"],
];

function proofread(text: string): string {
  return text
    .replace(/ß/g, "ss")
    .replace(/[ \t]{2,}/g, " ")
    .replace(/\s+([,.!?])/g, "$1")
    .replace(/(^|[.!?]\s+)([a-zäöü])/g, (_m, pre: string, ch: string) => pre + ch.toUpperCase());
}

function toFrench(text: string): string {
  const lines = paragraphs(text);
  const greeting = lines[0]?.replace(/^(Hoi|Hallo|Guten Tag)\s*/, "Bonjour ") ?? "Bonjour";
  const body = lines.slice(1, -1);
  const closing = lines.length > 1 ? lines[lines.length - 1].replace(/Liebe Grüsse|Freundliche Grüsse/, "Meilleures salutations") : "";
  const translated = body.map((p) =>
    p.includes("Mehrsprachigkeit")
      ? "Merci pour tes questions. En bref : le multilinguisme est compris dans la position 4, y compris les traductions en français. Nous pouvons avancer la mise en ligne au 2 mars si nous recevons les contenus d’ici fin janvier."
      : p.includes("Call am Montag")
        ? "Est-ce qu’un court appel lundi à 10 h te conviendrait ?"
        : `${p} (traduit)`,
  );
  return [greeting, ...translated, closing].filter(Boolean).join("\n\n");
}

export function rewrite(request: RewriteRequest): string {
  const text = request.text.trim();
  switch (request.style) {
    case "shorter":
      return shorter(text);
    case "formal":
      return swap(text, formalPairs);
    case "friendly":
      return swap(text, friendlyPairs);
    case "proofread":
      return proofread(text);
    case "translate":
      return request.targetLanguage?.startsWith("fr") ? toFrench(text) : `${text}\n\n(${request.targetLanguage ?? "?"})`;
  }
}
