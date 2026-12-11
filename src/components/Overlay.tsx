import { useEffect, useRef, type ReactNode } from "react";
import { dismissToast, useUi } from "../lib/store";
import { cn } from "./ui";

/** Scrim plus a centred panel. Esc and a click on the scrim close it. */
export function Modal({
  children,
  onClose,
  className,
  labelledBy,
  position = "center",
}: {
  children: ReactNode;
  onClose: () => void;
  className?: string;
  labelledBy?: string;
  position?: "center" | "top";
}) {
  const panel = useRef<HTMLDivElement>(null);
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;

  useEffect(() => {
    const previous = document.activeElement as HTMLElement | null;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !e.defaultPrevented) {
        e.preventDefault();
        onCloseRef.current();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("keydown", onKey);
      previous?.focus?.({ preventScroll: true });
    };
  }, []);

  return (
    <div
      className={cn(
        "fixed inset-0 z-30 flex justify-center animate-fade",
        position === "center" ? "items-center" : "items-start pt-[14vh]",
      )}
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div className="pointer-events-none absolute inset-0 bg-scrim/62" />
      <div
        ref={panel}
        role="dialog"
        aria-modal="true"
        aria-labelledby={labelledBy}
        className={cn("relative animate-pop shadow-modal", className)}
      >
        {children}
      </div>
    </div>
  );
}

export function Toasts() {
  const toasts = useUi((s) => s.toasts);
  return (
    <div className="pointer-events-none fixed inset-x-0 bottom-6 z-50 flex flex-col items-center gap-2" aria-live="polite">
      {toasts.map((t) => (
        <div
          key={t.id}
          role="status"
          className={cn(
            "pointer-events-auto flex h-11 animate-rise items-center gap-4 rounded-pill pr-1.5 pl-5 text-small shadow-popover",
            t.tone === "danger" ? "bg-danger-bg text-danger" : "bg-hover text-ink-primary",
            !t.action && "pr-5",
          )}
        >
          <span>{t.message}</span>
          {t.action && (
            <button
              type="button"
              onClick={() => {
                t.action!.run();
                dismissToast(t.id);
              }}
              className="h-8 rounded-pill bg-active px-3.5 font-medium text-ink-primary hover:brightness-110"
            >
              {t.action.label}
            </button>
          )}
        </div>
      ))}
    </div>
  );
}
