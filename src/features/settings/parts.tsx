import { CaretDownIcon } from "@phosphor-icons/react";
import type { ReactNode, SelectHTMLAttributes } from "react";
import { cn, Toggle } from "../../components/ui";

export function SectionHeader({ title, text, action }: { title: string; text?: string; action?: ReactNode }) {
  return (
    <header data-tauri-drag-region className="flex items-start gap-4">
      <div className="min-w-0 flex-1">
        <h1 className="text-display-m">{title}</h1>
        {text && <p className="mt-1.5 text-body text-ink-tertiary">{text}</p>}
      </div>
      {action && <div className="flex shrink-0 gap-2 pt-1">{action}</div>}
    </header>
  );
}

export function Card({ children, className }: { children: ReactNode; className?: string }) {
  return <div className={cn("rounded-[22px] bg-raised p-6", className)}>{children}</div>;
}

export function CardTitle({ title, text, aside }: { title: string; text?: string; aside?: ReactNode }) {
  return (
    <div className="flex items-start gap-3">
      <div className="min-w-0 flex-1">
        <h2 className="text-title">{title}</h2>
        {text && <p className="mt-[3px] text-small text-ink-tertiary">{text}</p>}
      </div>
      {aside && <div className="flex shrink-0 items-center gap-3">{aside}</div>}
    </div>
  );
}

export function ToggleRow({
  label,
  text,
  checked,
  onChange,
  disabled,
}: {
  label: string;
  text?: string;
  checked: boolean;
  onChange: (v: boolean) => void;
  disabled?: boolean;
}) {
  return (
    <div className={cn("flex items-center gap-4", text ? "min-h-[58px] py-2" : "h-10")}>
      <div className="min-w-0 flex-1">
        <div className={cn("text-body", disabled ? "text-ink-tertiary" : "text-ink-primary")}>{label}</div>
        {text && <div className="text-small text-ink-tertiary">{text}</div>}
      </div>
      <Toggle label={label} checked={checked} onChange={onChange} disabled={disabled} />
    </div>
  );
}

/** Inputs sit one step darker than the card they are on; on a pane they go one step lighter. */
export const fieldSurface = (onPane?: boolean) => (onPane ? "bg-raised" : "bg-pane");

export function Select({ className, children, onPane, ...rest }: SelectHTMLAttributes<HTMLSelectElement> & { onPane?: boolean }) {
  return (
    <div className={cn("relative", className)}>
      <select
        {...rest}
        className={cn(
          "h-[42px] w-full appearance-none rounded-row pr-10 pl-3.5 text-body text-ink-primary outline-none focus:ring-1 focus:ring-ink-tertiary",
          fieldSurface(onPane),
        )}
      >
        {children}
      </select>
      <CaretDownIcon size={13} className="pointer-events-none absolute top-1/2 right-4 -translate-y-1/2 text-ink-secondary" />
    </div>
  );
}

export function Segmented<T extends string>({
  value,
  options,
  onChange,
  label,
}: {
  value: T;
  options: { value: T; label: string }[];
  onChange: (v: T) => void;
  label: string;
}) {
  return (
    <div role="radiogroup" aria-label={label} className="inline-flex h-[30px] rounded-pill bg-pane p-0.5">
      {options.map((o) => (
        <button
          key={o.value}
          type="button"
          role="radio"
          aria-checked={o.value === value}
          onClick={() => onChange(o.value)}
          className={cn(
            "rounded-pill px-3 text-caption transition-colors",
            o.value === value ? "bg-active text-ink-primary" : "text-ink-tertiary hover:text-ink-primary",
          )}
        >
          {o.label}
        </button>
      ))}
    </div>
  );
}
