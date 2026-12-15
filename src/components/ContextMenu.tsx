import type { Icon } from "@phosphor-icons/react";
import { CaretLeftIcon, CaretRightIcon } from "@phosphor-icons/react";
import { createContext, useContext, useEffect, useLayoutEffect, useRef, useState, type MouseEvent, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { cn } from "./ui";

export type ContextItem = {
  label: string;
  icon?: Icon;
  tone?: "danger";
  hint?: string;
} & ({ run: () => void } | { children: ContextItem[][] });

type OpenMenu = (event: MouseEvent, groups: ContextItem[][]) => void;
const Context = createContext<OpenMenu>(() => undefined);
export const useContextMenu = () => useContext(Context);

export function ContextMenus({ children, fallback }: { children: ReactNode; fallback: () => ContextItem[][] }) {
  const [menu, setMenu] = useState<{ x: number; y: number; groups: ContextItem[][]; anchor: HTMLElement | null } | null>(null);
  const [path, setPath] = useState<{ label: string; groups: ContextItem[][] }[]>([]);
  const panel = useRef<HTMLDivElement>(null);
  const returnTo = useRef<string | null>(null);
  const groups = path.at(-1)?.groups ?? menu?.groups;
  const open: OpenMenu = (event, options) => {
    event.preventDefault();
    event.stopPropagation();
    const clicked = event.currentTarget;
    const focusable = (event.target as Element).closest<HTMLElement>("button, [tabindex]");
    returnTo.current = null;
    setPath([]);
    setMenu({ x: event.clientX, y: event.clientY, groups: options, anchor: focusable ?? (clicked instanceof HTMLElement ? clicked : null) });
  };

  useLayoutEffect(() => {
    if (!menu || !panel.current) return;
    const element = panel.current;
    const { width, height } = element.getBoundingClientRect();
    element.style.left = `${Math.max(8, Math.min(menu.x, window.innerWidth - width - 8))}px`;
    element.style.top = `${Math.max(8, Math.min(menu.y, window.innerHeight - height - 8))}px`;
    const items = [...element.querySelectorAll<HTMLElement>("[role=menuitem]")];
    const target = items.find((item) => item.dataset.label === returnTo.current);
    (target ?? items[path.length && items.length > 1 ? 1 : 0])?.focus({ preventScroll: true });
    returnTo.current = null;
  }, [menu, path]);

  useEffect(() => {
    if (!menu) return;
    const outside = (event: PointerEvent) => {
      if (!panel.current?.contains(event.target as Node)) setMenu(null);
    };
    const close = () => setMenu(null);
    window.addEventListener("pointerdown", outside, true);
    window.addEventListener("resize", close);
    window.addEventListener("blur", close);
    return () => {
      window.removeEventListener("pointerdown", outside, true);
      window.removeEventListener("resize", close);
      window.removeEventListener("blur", close);
    };
  }, [menu]);

  const close = () => {
    setMenu(null);
    menu?.anchor?.focus({ preventScroll: true });
  };

  const back = () => {
    returnTo.current = path.at(-1)?.label ?? null;
    setPath((current) => current.slice(0, -1));
  };
  return <Context.Provider value={open}>
    <div className="contents" onContextMenu={(event) => {
      if (event.defaultPrevented || !(event.target instanceof Element)) return;
      if (event.target.closest("input, textarea, select, [contenteditable=true]") || document.getSelection()?.toString()) return;
      const options = fallback();
      if (options.length) open(event, options);
    }} onKeyDown={(event) => {
      if (event.key !== "ContextMenu" && !(event.shiftKey && event.key === "F10")) return;
      if (!(event.target instanceof HTMLElement) || event.target.matches("input,textarea,select,[contenteditable=true]")) return;
      event.preventDefault();
      const bounds = event.target.getBoundingClientRect();
      event.target.dispatchEvent(new window.MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: bounds.left + 8, clientY: bounds.bottom }));
    }}>
      {children}
    </div>
    {menu && groups && createPortal(
      <div ref={panel} role="menu" aria-label={path.at(-1)?.label ?? "Kontextmenü"}
        className="fixed z-[60] max-h-[calc(100vh-16px)] w-[248px] overflow-y-auto rounded-card bg-hover p-1.5 shadow-popover"
        onContextMenu={(event) => event.preventDefault()}
        onKeyDown={(event) => {
          const items = [...event.currentTarget.querySelectorAll<HTMLElement>("[role=menuitem]")];
          const index = items.indexOf(document.activeElement as HTMLElement);
          if (event.key === "Escape" || event.key === "Tab") {
            event.preventDefault();
            event.stopPropagation();
            close();
          } else if (event.key === "ArrowLeft" && path.length) {
            event.preventDefault();
            back();
          } else if (event.key === "ArrowRight" && items[index]?.hasAttribute("aria-haspopup")) {
            event.preventDefault();
            items[index]?.click();
          } else if (["ArrowDown", "ArrowUp", "Home", "End"].includes(event.key)) {
            event.preventDefault();
            const next = { Home: 0, End: items.length - 1, ArrowDown: (index + 1) % items.length, ArrowUp: (index - 1 + items.length) % items.length }[event.key];
            if (next !== undefined) items[next]?.focus();
          }
        }}>
        {path.length > 0 && <ContextRow item={{ label: "Zurück", icon: CaretLeftIcon, run: back }} onChoose={back} />}
        {groups.filter((group) => group.length > 0).map((group, index) => (
          <div key={group[0].label} role="group">
            {index > 0 && <div role="separator" className="mx-2.5 my-1 h-px bg-active" />}
            {group.map((item) => <ContextRow key={item.label} item={item} onChoose={() => {
              if ("children" in item) {
                setPath((current) => [...current, { label: item.label, groups: item.children }]);
              } else {
                close();
                item.run();
              }
            }} />)}
          </div>
        ))}
      </div>, document.body,
    )}
  </Context.Provider>;
}

function ContextRow({ item, onChoose }: { item: ContextItem; onChoose: () => void }) {
  const ItemIcon = item.icon;
  return <button type="button" role="menuitem" data-label={item.label} aria-haspopup={"children" in item ? "menu" : undefined}
    className={cn("flex h-8 w-full items-center gap-2.5 rounded-control px-2.5 text-left text-small outline-none hover:bg-active focus:bg-active", item.tone === "danger" ? "text-danger" : "text-ink-secondary focus:text-ink-primary")}
    onClick={onChoose}>
    {ItemIcon && <ItemIcon size={16} className="shrink-0" />}
    <span className="min-w-0 flex-1 truncate">{item.label}</span>
    {"children" in item ? <CaretRightIcon size={13} /> : item.hint && <span aria-hidden="true" className="text-caption text-ink-tertiary">{item.hint}</span>}
  </button>;
}
