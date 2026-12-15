import { useEffect, useRef, useState } from "react";

const STORAGE_KEY = "stoke.paneWidths";
const DEFAULT_WIDTHS = { navigation: 240, list: 404 };
const MIN_WIDTHS = { navigation: 200, list: 320 };
const MAX_WIDTHS = { navigation: 360, list: 560 };
const READER_WIDTH = 400;
const WINDOW_SPACING = 32;

type Pane = keyof typeof DEFAULT_WIDTHS;

function clamp(value: number, min: number, max: number) {
  return Math.min(max, Math.max(min, value));
}

function loadWidths() {
  try {
    const stored = JSON.parse(localStorage.getItem(STORAGE_KEY) ?? "null");
    const width = (pane: Pane) => Number.isFinite(stored?.[pane])
      ? clamp(stored[pane], MIN_WIDTHS[pane], MAX_WIDTHS[pane])
      : DEFAULT_WIDTHS[pane];
    return { navigation: width("navigation"), list: width("list") };
  } catch {
    return DEFAULT_WIDTHS;
  }
}

export function usePaneWidths(hasList: boolean) {
  const [preferred, setPreferred] = useState(loadWidths);
  const [viewport, setViewport] = useState(() => window.innerWidth);
  useEffect(() => {
    const resize = () => setViewport(window.innerWidth);
    window.addEventListener("resize", resize);
    return () => window.removeEventListener("resize", resize);
  }, []);
  useEffect(() => {
    try {
      localStorage.setItem(STORAGE_KEY, JSON.stringify(preferred));
    } catch {
      // Resizing still works when local storage is unavailable.
    }
  }, [preferred]);

  const budget = viewport - READER_WIDTH - WINDOW_SPACING;
  const available = (rest: number, pane: Pane) => clamp(budget - rest, MIN_WIDTHS[pane], MAX_WIDTHS[pane]);
  const navigationMax = available(hasList ? MIN_WIDTHS.list : 0, "navigation");
  const navigation = Math.min(preferred.navigation, navigationMax);
  const list = Math.min(preferred.list, available(navigation, "list"));
  const maximum = { navigation: navigationMax, list: available(navigation, "list") };

  return (pane: Pane) => ({
    width: pane === "navigation" ? navigation : list,
    min: MIN_WIDTHS[pane],
    max: maximum[pane],
    onResize: (width: number) => {
      const next = clamp(width, MIN_WIDTHS[pane], maximum[pane]);
      setPreferred((current) => current[pane] === next ? current : { ...current, [pane]: next });
    },
  });
}

export function PaneResize({ label, controls, width, min, max, onResize }: {
  label: string;
  controls: string;
  width: number;
  min: number;
  max: number;
  onResize: (width: number) => void;
}) {
  const drag = useRef<{ id: number; x: number; width: number } | null>(null);
  return (
    <div
      role="separator"
      tabIndex={0}
      aria-label={label}
      aria-controls={controls}
      aria-orientation="vertical"
      aria-valuemin={min}
      aria-valuemax={max}
      aria-valuenow={width}
      className="relative z-20 -mx-2 w-2 shrink-0 touch-none cursor-col-resize outline-none after:absolute after:inset-y-6 after:left-[3px] after:w-0.5 after:rounded-pill hover:after:bg-active focus-visible:after:bg-ink-tertiary active:after:bg-ink-tertiary"
      onPointerDown={(event) => {
        if (event.button !== 0) return;
        event.preventDefault();
        event.currentTarget.setPointerCapture(event.pointerId);
        drag.current = { id: event.pointerId, x: event.clientX, width };
      }}
      onPointerMove={(event) => {
        const current = drag.current;
        if (current && current.id === event.pointerId) onResize(current.width + event.clientX - current.x);
      }}
      onLostPointerCapture={() => { drag.current = null; }}
      onKeyDown={(event) => {
        const step = event.shiftKey ? 32 : 8;
        const next = { ArrowLeft: width - step, ArrowRight: width + step, Home: min, End: max }[event.key];
        if (next === undefined) return;
        event.preventDefault();
        onResize(next);
      }}
    />
  );
}
