import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { cn } from "../../components/ui";
import { prepareMailHtml } from "./prepareMail";

export interface LinkTarget {
  href: string;
  text: string;
  /** The real destination host as the sanitiser determined it (data-stoke-host). */
  host: string | null;
  /** The link text names another site than the target (data-stoke-mismatch). */
  mismatch: boolean;
}

interface LinkBox extends LinkTarget {
  key: string;
  left: number;
  top: number;
  width: number;
  height: number;
}

export function clipLinkRect(
  rect: Pick<DOMRect, "left" | "top" | "right" | "bottom">,
  offset: { x: number; y: number },
  bounds: { width: number; height: number },
): Pick<LinkBox, "left" | "top" | "width" | "height"> | null {
  const frameLeft = Math.max(0, rect.left);
  const frameTop = Math.max(0, rect.top);
  const frameRight = Math.min(bounds.width, rect.right);
  const frameBottom = Math.min(bounds.height, rect.bottom);
  if (frameRight - frameLeft < 1 || frameBottom - frameTop < 1) return null;
  return {
    left: frameLeft + offset.x,
    top: frameTop + offset.y,
    width: frameRight - frameLeft,
    height: frameBottom - frameTop,
  };
}

/**
 * Sanitised mail HTML in a sandboxed iframe without scripts.
 *
 * WebKit does not run listeners the parent attaches inside a sandboxed
 * document, so clicks are caught by transparent link overlays drawn in the
 * parent on top of each link. The frame is sized to its content and never
 * navigates.
 */
export function MailFrame({
  html,
  onLink,
  onHover,
}: {
  html: string;
  onLink: (link: LinkTarget) => void;
  onHover: (link: LinkTarget | null) => void;
}) {
  const prepared = useMemo(() => prepareMailHtml(html), [html]);
  const frame = useRef<HTMLIFrameElement>(null);
  const wrap = useRef<HTMLDivElement>(null);
  const [height, setHeight] = useState(prepared.light ? 400 : 120);
  const [links, setLinks] = useState<LinkBox[]>([]);

  const measure = useCallback(() => {
    const iframe = frame.current;
    const container = wrap.current;
    const doc = iframe?.contentDocument;
    if (!doc?.body) return;
    if (!iframe || !container) return;
    const h = Math.ceil(doc.documentElement.scrollHeight);
    setHeight((prev) => (Math.abs(prev - h) > 1 ? h : prev));
    const frameRect = iframe.getBoundingClientRect();
    const containerRect = container.getBoundingClientRect();
    const offset = { x: frameRect.left - containerRect.left, y: frameRect.top - containerRect.top };
    const boxes: LinkBox[] = [];
    doc.querySelectorAll<HTMLAnchorElement>("a[href]").forEach((a, i) => {
      const href = a.getAttribute("href") ?? "";
      if (!href || href.startsWith("#")) return;
      const text = (a.textContent ?? "").replace(/\s+/g, " ").trim();
      const host = a.getAttribute("data-stoke-host");
      const mismatch = a.getAttribute("data-stoke-mismatch") === "true";
      [...a.getClientRects()].forEach((r, j) => {
        const clipped = clipLinkRect(r, offset, {
          width: iframe.clientWidth,
          height: iframe.clientHeight,
        });
        if (!clipped) return;
        boxes.push({ key: `${i}-${j}`, href, text, host, mismatch, ...clipped });
      });
    });
    setLinks(boxes);
  }, []);

  useEffect(() => {
    const el = wrap.current;
    if (!el) return;
    const timers = [80, 300, 900].map((ms) => setTimeout(measure, ms));
    const ro = new ResizeObserver(() => measure());
    ro.observe(el);
    return () => {
      timers.forEach(clearTimeout);
      ro.disconnect();
    };
  }, [measure, prepared]);

  return (
    <div ref={wrap} className={cn("relative overflow-hidden", prepared.light && "rounded-card bg-paper p-4")}>
      <iframe
        ref={frame}
        title="Nachricht"
        sandbox="allow-same-origin"
        srcDoc={prepared.srcdoc}
        onLoad={measure}
        className="block w-full border-0 bg-transparent"
        style={{ height, colorScheme: prepared.light ? "light" : "dark" }}
      />
      <div className="pointer-events-none absolute inset-0">
        {links.map((l) => (
          <button
            key={l.key}
            type="button"
            aria-label={`${l.text || "Link"} öffnen`}
            className="pointer-events-auto absolute cursor-pointer rounded-[3px] focus-visible:outline-2"
            style={{ left: l.left, top: l.top, width: l.width, height: l.height }}
            onClick={() => onLink(l)}
            onMouseEnter={() => onHover(l)}
            onMouseLeave={() => onHover(null)}
            onFocus={() => onHover(l)}
            onBlur={() => onHover(null)}
          />
        ))}
      </div>
    </div>
  );
}
