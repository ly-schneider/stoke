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
  "stripe.com": "stripe",
  "github.com": "github",
  "galaxus.ch": "galaxus",
  "infomaniak.com": "infomaniak",
  "figma.com": "figma",
  "notion.so": "notion",
  "linear.app": "linear",
  "cloudflare.com": "cloudflare",
  "twint.ch": "twint",
};

/** URL of the sender logo for a domain, or null when only initials should show. */
export function logoUrl(domain: string | null | undefined): string | null {
  if (!domain) return null;
  if (inTauri) return `stoke-logo://localhost/${encodeURIComponent(domain)}`;
  const key = mockAliases[domain];
  return key ? (mockLogoByDomain[key] ?? null) : null;
}
