import { inTauri } from "./env";

const sampleLogos = import.meta.glob<string>("./mock/logos/*.png", {
  eager: true,
  query: "?url",
  import: "default",
});

const mockLogoByDomain: Record<string, string> = {};
for (const [path, url] of Object.entries(sampleLogos)) {
  const name = path.split("/").pop()!.replace(".png", "");
  mockLogoByDomain[name] = url;
}

const mockAliases: Record<string, string> = {
  "sbb.ch": "sbb",
  "sbb.example": "sbb",
  "stripe.com": "stripe",
  "stripe.example": "stripe",
  "github.com": "github",
  "github.example": "github",
  "galaxus.ch": "galaxus",
  "galaxus.example": "galaxus",
  "infomaniak.com": "infomaniak",
  "infomaniak.example": "infomaniak",
  "figma.com": "figma",
  "figma.example": "figma",
  "notion.so": "notion",
  "notion.example": "notion",
  "linear.app": "linear",
  "linear.example": "linear",
  "cloudflare.com": "cloudflare",
  "cloudflare.example": "cloudflare",
  "twint.ch": "twint",
  "twint.example": "twint",
};

/** URL of the sender logo for a domain, or null when only initials should show. */
export function logoUrl(domain: string | null | undefined): string | null {
  if (!domain) return null;
  if (inTauri) return `stoke-logo://localhost/${encodeURIComponent(domain)}`;
  const key = mockAliases[domain];
  return key ? (mockLogoByDomain[key] ?? null) : null;
}
