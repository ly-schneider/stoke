import type { Icon } from "@phosphor-icons/react";
import { forwardRef, type ButtonHTMLAttributes, type InputHTMLAttributes, type ReactNode } from "react";

export function cn(...parts: (string | false | null | undefined)[]) {
  return parts.filter(Boolean).join(" ");
}

// ---------- Buttons ----------

type Variant = "primary" | "secondary" | "ghost" | "soft" | "danger";

const variants: Record<Variant, string> = {
  primary: "bg-paper text-ink-inverse hover:brightness-95 active:brightness-90",
  secondary: "bg-raised text-ink-primary hover:bg-hover active:bg-active",
  soft: "bg-hover text-ink-primary hover:bg-active",
  ghost: "text-ink-primary hover:bg-raised active:bg-hover",
  danger: "bg-danger-bg text-danger hover:brightness-110",
};

interface ButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  variant?: Variant;
  icon?: Icon;
  size?: "md" | "sm" | "lg";
  hint?: ReactNode;
}

export const Button = forwardRef<HTMLButtonElement, ButtonProps>(function Button(
  { variant = "secondary", icon: IconCmp, size = "md", hint, className, children, type = "button", ...rest },
  ref,
) {
  return (
    <button
      ref={ref}
      type={type}
      className={cn(
        "inline-flex shrink-0 items-center justify-center gap-2 rounded-pill font-medium whitespace-nowrap transition-colors disabled:pointer-events-none disabled:opacity-40",
        size === "md" && "h-9 px-[13px] text-small",
        size === "sm" && "h-[30px] px-3 text-small",
        size === "lg" && "h-11 px-[15px] text-small",
        variants[variant],
        className,
      )}
      {...rest}
    >
      {IconCmp && <IconCmp size={16} className="shrink-0" />}
      {children}
      {hint && <span className="text-micro opacity-55">{hint}</span>}
    </button>
  );
});

interface IconButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  icon: Icon;
  label: string;
  variant?: "raised" | "ghost";
  size?: number;
  iconSize?: number;
  active?: boolean;
}

export const IconButton = forwardRef<HTMLButtonElement, IconButtonProps>(function IconButton(
  { icon: IconCmp, label, variant = "raised", size = 36, iconSize = 17, active, className, type = "button", ...rest },
  ref,
) {
  return (
    <button
      ref={ref}
      type={type}
      aria-label={label}
      title={label}
      className={cn(
        "inline-flex shrink-0 items-center justify-center rounded-pill text-ink-secondary transition-colors hover:text-ink-primary disabled:pointer-events-none disabled:opacity-40",
        variant === "raised" ? "bg-raised hover:bg-hover" : "hover:bg-raised",
        active && "bg-hover text-ink-primary",
        className,
      )}
      style={{ width: size, height: size }}
      {...rest}
    >
      <IconCmp size={iconSize} />
    </button>
  );
});

// ---------- Small pieces ----------

type Tone = "neutral" | "ok" | "danger" | "important";

const tones: Record<Tone, string> = {
  neutral: "bg-raised text-ink-secondary",
  ok: "bg-ok-bg text-ok",
  danger: "bg-danger-bg text-danger",
  important: "bg-important-bg text-important",
};

export function Pill({
  tone = "neutral",
  icon: IconCmp,
  children,
  className,
}: {
  tone?: Tone;
  icon?: Icon;
  children: ReactNode;
  className?: string;
}) {
  return (
    <span className={cn("inline-flex h-6 shrink-0 items-center gap-1.5 rounded-pill px-[9px] text-caption", tones[tone], className)}>
      {IconCmp && <IconCmp size={13} />}
      {children}
    </span>
  );
}

export function Kbd({ children, className }: { children: ReactNode; className?: string }) {
  return (
    <kbd
      className={cn(
        "inline-flex h-5 min-w-5 items-center justify-center rounded-[6px] bg-hover px-1.5 font-sans text-micro text-ink-tertiary",
        className,
      )}
    >
      {children}
    </kbd>
  );
}

export function Dot({ tone }: { tone: "ember" | "ink" }) {
  return (
    <span aria-hidden className={cn("inline-block size-[7px] shrink-0 rounded-full", tone === "ember" ? "bg-ember" : "bg-ink-primary")} />
  );
}

export function Toggle({
  checked,
  onChange,
  disabled,
  label,
}: {
  checked: boolean;
  onChange: (next: boolean) => void;
  disabled?: boolean;
  label: string;
}) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={label}
      disabled={disabled}
      onClick={() => onChange(!checked)}
      className={cn(
        "relative h-[22px] w-9 shrink-0 rounded-pill transition-colors disabled:opacity-40",
        checked ? "bg-paper" : "bg-active",
      )}
    >
      <span
        className={cn(
          "absolute top-[3px] size-4 rounded-full transition-[left,background-color] duration-150",
          checked ? "left-[17px] bg-ink-inverse" : "left-[3px] bg-ink-tertiary",
        )}
      />
    </button>
  );
}

export function Spinner({ size = 16 }: { size?: number }) {
  return (
    <span
      aria-label="Lädt"
      className="inline-block animate-spin rounded-full border-2 border-ink-faint border-t-ink-secondary"
      style={{ width: size, height: size }}
    />
  );
}

// ---------- Tabs ----------

export interface TabItem<T extends string> {
  value: T;
  label: string;
  count?: number;
}

export function Tabs<T extends string>({
  items,
  value,
  onChange,
  className,
}: {
  items: TabItem<T>[];
  value: T | null;
  onChange: (v: T) => void;
  className?: string;
}) {
  return (
    <div role="tablist" className={cn("flex items-center gap-1", className)}>
      {items.map((item) => {
        const selected = item.value === value;
        return (
          <button
            key={item.value}
            type="button"
            role="tab"
            aria-selected={selected}
            onClick={() => onChange(item.value)}
            className={cn(
              "inline-flex h-[30px] items-center gap-1 rounded-pill px-3 text-small transition-colors",
              selected ? "bg-raised text-ink-primary font-medium" : "text-ink-secondary hover:text-ink-primary",
            )}
          >
            {item.label}
            {!!item.count && <span className="ml-0.5 -translate-y-[3px] text-[11px] leading-none text-ink-tertiary">{item.count}</span>}
          </button>
        );
      })}
    </div>
  );
}

// ---------- Inputs ----------

export const TextInput = forwardRef<HTMLInputElement, InputHTMLAttributes<HTMLInputElement> & { icon?: Icon; trailing?: ReactNode }>(
  function TextInput({ icon: IconCmp, trailing, className, ...rest }, ref) {
    return (
      <label
        className={cn(
          "flex h-[42px] items-center gap-2.5 rounded-row bg-pane px-3.5 text-body text-ink-primary focus-within:ring-1 focus-within:ring-ink-tertiary",
          className,
        )}
      >
        {IconCmp && <IconCmp size={16} className="shrink-0 text-ink-tertiary" />}
        <input ref={ref} className="h-full min-w-0 flex-1 bg-transparent outline-none" {...rest} />
        {trailing}
      </label>
    );
  },
);

export function FieldLabel({ children, className }: { children: ReactNode; className?: string }) {
  return <div className={cn("mb-2 text-caption font-normal text-ink-tertiary", className)}>{children}</div>;
}

export function EmptyState({ icon: IconCmp, title, children }: { icon: Icon; title: string; children?: ReactNode }) {
  return (
    <div className="flex h-full flex-col items-center justify-center gap-3 px-10 text-center">
      <IconCmp size={28} className="text-ink-faint" />
      <div className="text-heading text-ink-secondary">{title}</div>
      {children && <div className="max-w-72 text-small text-balance text-ink-tertiary">{children}</div>}
    </div>
  );
}

/** A query that failed: the backend's German message and a way to try again. */
export function LoadError({ what, error, onRetry, className }: { what: string; error: unknown; onRetry: () => void; className?: string }) {
  const message = error instanceof Error ? error.message : typeof error === "string" ? error : "";
  return (
    <div role="alert" className={cn("flex flex-col items-start gap-3 py-4", className)}>
      <div>
        <div className="text-body text-ink-secondary">{what} konnte nicht laden.</div>
        {message && <div className="text-small text-ink-tertiary">{message}</div>}
      </div>
      <Button size="sm" onClick={onRetry}>
        Nochmals versuchen
      </Button>
    </div>
  );
}
