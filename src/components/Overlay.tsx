import { useEffect, useRef, useState, type ReactNode } from "react";
import { dismissToast, useUi } from "../lib/store";
import { cn } from "./ui";

/** A dialog the user can resize. The size is remembered per id. */
export interface DialogSize {
  id: string;
  width: number;
  height: number;
  minWidth: number;
  minHeight: number;
}

type Size = { width: number; height: number };

const VIEWPORT_MARGIN = 32;

function clamp(value: number, min: number, max: number) {
  return Math.min(max, Math.max(min, value));
}

function storageKey(id: string) {
  return `stoke.dialogSize.${id}`;
}

function loadSize(spec: DialogSize): Size {
  try {
    const stored = JSON.parse(localStorage.getItem(storageKey(spec.id)) ?? "null");
    if (Number.isFinite(stored?.width) && Number.isFinite(stored?.height)) {
      return { width: Math.max(spec.minWidth, stored.width), height: Math.max(spec.minHeight, stored.height) };
    }
  } catch {
    // Falls back to the default size.
  }
  return { width: spec.width, height: spec.height };
}

function useDialogSize(spec: DialogSize | undefined) {
  const [preferred, setPreferred] = useState<Size | null>(() => (spec ? loadSize(spec) : null));
  const [viewport, setViewport] = useState<Size>(() => ({ width: window.innerWidth, height: window.innerHeight }));
  const resizable = !!spec;
  const id = spec?.id;

  useEffect(() => {
    if (!resizable) return;
    const onResize = () => setViewport({ width: window.innerWidth, height: window.innerHeight });
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
  }, [resizable]);

  const persist = (next: Size) => {
    if (!id) return;
    try {
      localStorage.setItem(storageKey(id), JSON.stringify(next));
    } catch {
      // Resizing still works when local storage is unavailable.
    }
  };

  if (!spec || !preferred) return null;
  const max = {
    width: Math.max(spec.minWidth, viewport.width - VIEWPORT_MARGIN),
    height: Math.max(spec.minHeight, viewport.height - VIEWPORT_MARGIN),
  };
  const fit = (s: Size): Size => ({
    width: clamp(Math.round(s.width), spec.minWidth, max.width),
    height: clamp(Math.round(s.height), spec.minHeight, max.height),
  });
  return {
    size: fit(preferred),
    resize: (next: Size) => setPreferred(fit(next)),
    commit: (next: Size) => persist(fit(next)),
    reset: () => {
      const next = { width: spec.width, height: spec.height };
      setPreferred(next);
      persist(next);
    },
  };
}

// The panel stays centred, so an edge moves half as far as the size changes: width and height
// change by twice the pointer's travel to keep the dragged edge under the pointer.
const HANDLES: { x: -1 | 0 | 1; y: -1 | 0 | 1; className: string }[] = [
  { x: 0, y: -1, className: "inset-x-5 -top-2 h-3 cursor-ns-resize" },
  { x: 0, y: 1, className: "inset-x-5 -bottom-2 h-3 cursor-ns-resize" },
  { x: -1, y: 0, className: "inset-y-5 -left-2 w-3 cursor-ew-resize" },
  { x: 1, y: 0, className: "inset-y-5 -right-2 w-3 cursor-ew-resize" },
  { x: -1, y: -1, className: "-top-2 -left-2 size-5 cursor-nwse-resize" },
  { x: 1, y: 1, className: "-right-2 -bottom-2 size-5 cursor-nwse-resize" },
  { x: 1, y: -1, className: "-top-2 -right-2 size-5 cursor-nesw-resize" },
  { x: -1, y: 1, className: "-bottom-2 -left-2 size-5 cursor-nesw-resize" },
];

function ResizeHandles({ dialog }: { dialog: NonNullable<ReturnType<typeof useDialogSize>> }) {
  const drag = useRef<{ id: number; x: number; y: number; size: Size; last: Size } | null>(null);
  return (
    <>
      {HANDLES.map((h) => (
        <div
          key={`${h.x}${h.y}`}
          aria-hidden="true"
          data-testid="dialog-resize"
          className={cn("absolute z-10 touch-none", h.className)}
          onPointerDown={(event) => {
            if (event.button !== 0) return;
            event.preventDefault();
            event.currentTarget.setPointerCapture(event.pointerId);
            drag.current = { id: event.pointerId, x: event.clientX, y: event.clientY, size: dialog.size, last: dialog.size };
          }}
          onPointerMove={(event) => {
            const current = drag.current;
            if (!current || current.id !== event.pointerId) return;
            current.last = {
              width: current.size.width + 2 * h.x * (event.clientX - current.x),
              height: current.size.height + 2 * h.y * (event.clientY - current.y),
            };
            dialog.resize(current.last);
          }}
          onLostPointerCapture={() => {
            if (drag.current) dialog.commit(drag.current.last);
            drag.current = null;
          }}
          onDoubleClick={dialog.reset}
        />
      ))}
    </>
  );
}

/**
 * Scrim plus a centred panel. Esc and a click on the scrim close it. With `size` the user can
 * drag its edges; it grows and shrinks around its centre and always fits the window.
 */
export function Modal({
  children,
  onClose,
  className,
  labelledBy,
  position = "center",
  size,
}: {
  children: ReactNode;
  onClose: () => void;
  className?: string;
  labelledBy?: string;
  position?: "center" | "top";
  size?: DialogSize;
}) {
  const panel = useRef<HTMLDivElement>(null);
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;
  const dialog = useDialogSize(size);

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
        style={dialog?.size}
      >
        {children}
        {dialog && <ResizeHandles dialog={dialog} />}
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
