import { ClockIcon } from "@phosphor-icons/react";
import { useEffect, useId, useRef, useState } from "react";
import { Button } from "../../components/ui";
import { futureTime } from "../../lib/format";

function dateField(date: Date) {
  const month = String(date.getMonth() + 1).padStart(2, "0");
  const day = String(date.getDate()).padStart(2, "0");
  return `${date.getFullYear()}-${month}-${day}`;
}

function timeField(date: Date) {
  const hour = String(date.getHours()).padStart(2, "0");
  const minute = String(date.getMinutes()).padStart(2, "0");
  return `${hour}:${minute}`;
}

function presets(now: Date) {
  const at = (days: number, hour: number) => {
    const d = new Date(now);
    d.setDate(d.getDate() + days);
    d.setHours(hour, 0, 0, 0);
    return d.getTime();
  };
  const options = [];
  if (now.getHours() < 16) options.push({ label: "Heute Nachmittag", until: at(0, 17) });
  options.push({ label: "Morgen früh", until: at(1, 8) });
  const toMonday = (8 - now.getDay()) % 7 || 7;
  if (toMonday > 1) options.push({ label: "Montag früh", until: at(toMonday, 8) });
  return options;
}

export function SendLater({ disabled, onSchedule }: { disabled: boolean; onSchedule: (when: number) => void }) {
  const [open, setOpen] = useState(false);
  const [date, setDate] = useState("");
  const [time, setTime] = useState("08:00");
  const [error, setError] = useState("");
  const root = useRef<HTMLDivElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const dateInput = useRef<HTMLInputElement>(null);
  const id = useId();

  useEffect(() => {
    if (!open) return;
    const outside = (event: PointerEvent) => {
      if (!root.current?.contains(event.target as Node)) setOpen(false);
    };
    document.addEventListener("pointerdown", outside);
    dateInput.current?.focus();
    return () => document.removeEventListener("pointerdown", outside);
  }, [open]);

  const now = new Date();
  const schedule = (when: number) => {
    if (!Number.isFinite(when) || when <= Date.now()) {
      setError("Wähle einen Zeitpunkt in der Zukunft.");
      return;
    }
    setOpen(false);
    trigger.current?.focus();
    onSchedule(when);
  };

  return (
    <div ref={root} className="relative inline-flex">
      <Button
        ref={trigger}
        variant="ghost"
        icon={ClockIcon}
        disabled={disabled}
        aria-expanded={open}
        aria-controls={open ? id : undefined}
        onClick={() => {
          if (!date) {
            const first = new Date(presets(now)[0].until);
            setDate(dateField(first));
            setTime(timeField(first));
          }
          setError("");
          setOpen(!open);
        }}
      >
        Später senden
      </Button>
      {open && (
        <form
          id={id}
          aria-label="Sendezeitpunkt"
          className="absolute right-0 bottom-[calc(100%+6px)] z-40 w-[300px] animate-pop rounded-card bg-hover p-3 shadow-popover"
          onKeyDown={(event) => {
            if (event.key === "Escape") {
              event.preventDefault();
              setOpen(false);
              trigger.current?.focus();
            }
            if (event.key === "Enter") event.stopPropagation();
          }}
          onSubmit={(event) => {
            event.preventDefault();
            const selected = new Date(`${date}T${time}`);
            if (Number.isFinite(selected.getTime()) && (dateField(selected) !== date || timeField(selected) !== time)) {
              setError("Diese Ortszeit ist nicht verfügbar.");
              return;
            }
            schedule(selected.getTime());
          }}
        >
          <div className="mb-3 grid grid-cols-[1.25fr_1fr] gap-2">
            <label className="flex min-w-0 flex-col gap-1 text-caption text-ink-secondary">
              Datum
              <input ref={dateInput} type="date" required min={dateField(now)} value={date} onChange={(e) => { setDate(e.target.value); setError(""); }} className="h-9 min-w-0 rounded-control bg-pane px-2 text-body text-ink-primary scheme-dark" />
            </label>
            <label className="flex min-w-0 flex-col gap-1 text-caption text-ink-secondary">
              Uhrzeit
              <input type="time" required step={60} value={time} onChange={(e) => { setTime(e.target.value); setError(""); }} className="h-9 min-w-0 rounded-control bg-pane px-2 text-body text-ink-primary scheme-dark" />
            </label>
          </div>
          {error && <p role="alert" className="mb-2 text-small text-danger">{error}</p>}
          <Button type="submit" variant="primary" className="w-full">Senden planen</Button>
          <div className="mt-2">
            {presets(now).map(({ label, until }) => (
              <button key={label} type="button" className="flex h-8 w-full items-center justify-between rounded-control px-2 text-small text-ink-secondary hover:bg-active" onClick={() => schedule(until)}>
                {label}<span className="text-caption text-ink-tertiary">{futureTime(until)}</span>
              </button>
            ))}
          </div>
        </form>
      )}
    </div>
  );
}
