import type { Icon } from "@phosphor-icons/react";
import { createContext, useCallback, useContext, useEffect, useId, useRef, useState, type ReactNode } from "react";
import { cn } from "./ui";

interface MenuCtx {
  close: () => void;
}
const Ctx = createContext<MenuCtx>({ close: () => {} });

export interface TriggerProps {
  onClick: () => void;
  "aria-haspopup": "menu";
  "aria-expanded": boolean;
  "aria-controls": string;
}

/** A small popover menu anchored to its trigger. Arrow keys move, Enter picks, Esc closes. */
export function Menu({
  trigger,
  children,
  align = "start",
  side = "bottom",
  width = 216,
  open: controlledOpen,
  onOpenChange,
  offset = { x: 0, y: 6 },
}: {
  trigger: (props: TriggerProps & { open: boolean }) => ReactNode;
  children: ReactNode;
  align?: "start" | "end";
  side?: "bottom" | "top";
  width?: number;
  open?: boolean;
  onOpenChange?: (open: boolean) => void;
  offset?: { x: number; y: number };
}) {
  const [innerOpen, setInnerOpen] = useState(false);
  const open = controlledOpen ?? innerOpen;
  const setOpen = useCallback(
    (v: boolean) => {
      setInnerOpen(v);
      onOpenChange?.(v);
    },
    [onOpenChange],
  );
  const id = useId();
  const root = useRef<HTMLDivElement>(null);
  const panel = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!open) return;
    const onDown = (e: MouseEvent) => {
      if (!root.current?.contains(e.target as Node)) setOpen(false);
    };
    document.addEventListener("mousedown", onDown);
    const first = panel.current?.querySelector<HTMLElement>('[role="menuitem"]:not([disabled])');
    first?.focus({ preventScroll: true });
    return () => document.removeEventListener("mousedown", onDown);
  }, [open, setOpen]);

  const onKeyDown = (e: React.KeyboardEvent) => {
    const items = [...(panel.current?.querySelectorAll<HTMLElement>('[role="menuitem"]:not([disabled])') ?? [])];
    const idx = items.indexOf(document.activeElement as HTMLElement);
    if (e.key === "ArrowDown") {
      e.preventDefault();
      items[(idx + 1) % items.length]?.focus();
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      items[(idx - 1 + items.length) % items.length]?.focus();
    } else if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      setOpen(false);
      root.current?.querySelector<HTMLElement>("[aria-haspopup]")?.focus();
    } else if (e.key === "Tab") {
      setOpen(false);
    }
  };

  return (
    <Ctx.Provider value={{ close: () => setOpen(false) }}>
      <div ref={root} className="relative inline-flex">
        {trigger({
          open,
          onClick: () => setOpen(!open),
          "aria-haspopup": "menu",
          "aria-expanded": open,
          "aria-controls": id,
        })}
        {open && (
          <div
            ref={panel}
            id={id}
            role="menu"
            onKeyDown={onKeyDown}
            className={cn("absolute z-40 animate-pop rounded-card bg-hover p-1.5 shadow-popover")}
            style={{
              width,
              [side === "bottom" ? "top" : "bottom"]: `calc(100% + ${offset.y}px)`,
              [align === "start" ? "left" : "right"]: offset.x,
            }}
          >
            {children}
          </div>
        )}
      </div>
    </Ctx.Provider>
  );
}

export function MenuItem({
  children,
  onSelect,
  icon: IconCmp,
  hint,
  checked,
  disabled,
  tone,
}: {
  children: ReactNode;
  onSelect: () => void;
  icon?: Icon;
  hint?: ReactNode;
  checked?: boolean;
  disabled?: boolean;
  tone?: "danger";
}) {
  const { close } = useContext(Ctx);
  return (
    <button
      type="button"
      role="menuitem"
      disabled={disabled}
      onClick={() => {
        close();
        onSelect();
      }}
      onMouseEnter={(e) => e.currentTarget.focus({ preventScroll: true })}
      className={cn(
        "mb-0.5 flex h-8 w-full items-center gap-2.5 rounded-control px-2.5 text-left text-small text-ink-secondary outline-none last:mb-0 focus:bg-active focus:text-ink-primary disabled:opacity-40",
        checked && "text-ink-primary",
        tone === "danger" && "text-danger focus:text-danger",
      )}
    >
      {IconCmp && <IconCmp size={16} className="shrink-0" />}
      <span className="min-w-0 flex-1 truncate">{children}</span>
      {hint && <span className="text-caption text-ink-tertiary">{hint}</span>}
    </button>
  );
}

export function MenuLabel({ children }: { children: ReactNode }) {
  return <div className="px-2.5 pt-1.5 pb-1 text-caption text-ink-tertiary">{children}</div>;
}

export function MenuSeparator() {
  return <div className="mx-2.5 my-1.5 h-px bg-active" />;
}
