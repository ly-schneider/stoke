import { inTauri } from "./api";
import { toast } from "./store";

export async function copyText(text: string, feedback: string) {
  try {
    await navigator.clipboard.writeText(text);
    toast(feedback);
  } catch {
    toast("Kopieren fehlgeschlagen", { tone: "danger" });
  }
}

/** Opens a link from mail content in the default browser; mailto opens compose. */
export async function openExternal(href: string, onMailto?: (email: string) => void) {
  if (/^mailto:/i.test(href)) {
    const email = decodeURIComponent(href.slice(7).split("?")[0]);
    if (email && onMailto) onMailto(email);
    return;
  }
  if (!/^https?:\/\//i.test(href)) {
    toast("Dieser Link lässt sich nicht öffnen.", { tone: "danger" });
    return;
  }
  if (inTauri) {
    const { openUrl } = await import("@tauri-apps/plugin-opener");
    await openUrl(href);
  } else {
    window.open(href, "_blank", "noopener,noreferrer");
  }
}
