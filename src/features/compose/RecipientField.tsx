import { XIcon } from "@phosphor-icons/react";
import { useEffect, useRef, useState } from "react";
import { SenderAvatar } from "../../components/Avatar";
import { cn } from "../../components/ui";
import { api, type Address, type Contact } from "../../lib/api";
import { displayName, initials } from "../../lib/format";

const EMAIL = /^[^\s@<>,;]+@[^\s@<>,;]+\.[^\s@<>,;]+$/;

/** Parses "Name <a@b.example>, c@d.example" into addresses. */
export function parseAddresses(raw: string): Address[] {
  return raw
    .split(/[,;\n]+/)
    .map((part) => part.trim())
    .filter(Boolean)
    .map((part) => {
      const m = part.match(/^\s*"?([^"<]*?)"?\s*<([^>]+)>\s*$/);
      if (m) return { name: m[1].trim() || null, email: m[2].trim() };
      return { name: null, email: part.replace(/^mailto:/i, "") };
    });
}

function Chip({ address, onRemove }: { address: Address; onRemove: () => void }) {
  const valid = EMAIL.test(address.email);
  return (
    <span
      title={address.email}
      className={cn(
        "inline-flex h-7 max-w-full items-center gap-2 rounded-pill pr-2 pl-1 text-small",
        valid ? "bg-hover text-ink-primary" : "bg-danger-bg text-danger",
      )}
    >
      <span className="flex size-5 shrink-0 items-center justify-center rounded-full bg-active text-[9px] font-semibold text-ink-secondary">
        {initials(displayName(address))}
      </span>
      <span className="truncate font-medium">{displayName(address)}</span>
      <button
        type="button"
        aria-label={`${displayName(address)} entfernen`}
        onClick={onRemove}
        className="text-ink-tertiary hover:text-ink-primary"
      >
        <XIcon size={12} />
      </button>
    </span>
  );
}

export function RecipientField({
  value,
  onChange,
  label,
  autoFocus,
  trailing,
}: {
  value: Address[];
  onChange: (next: Address[]) => void;
  label: string;
  autoFocus?: boolean;
  trailing?: React.ReactNode;
}) {
  const [text, setText] = useState("");
  const [suggestions, setSuggestions] = useState<Contact[]>([]);
  const [active, setActive] = useState(0);
  const input = useRef<HTMLInputElement>(null);

  useEffect(() => {
    const q = text.trim();
    if (q.length < 1) {
      setSuggestions([]);
      return;
    }
    let cancelled = false;
    const timer = setTimeout(() => {
      void api.contactsList("all", q).then((list) => {
        if (cancelled) return;
        const taken = new Set(value.map((a) => a.email.toLowerCase()));
        setSuggestions(list.filter((c) => !c.blocked && !taken.has(c.email.toLowerCase())).slice(0, 6));
        setActive(0);
      });
    }, 100);
    return () => {
      cancelled = true;
      clearTimeout(timer);
    };
  }, [text, value]);

  const add = (addrs: Address[]) => {
    const taken = new Set(value.map((a) => a.email.toLowerCase()));
    const fresh = addrs.filter((a) => a.email && !taken.has(a.email.toLowerCase()));
    if (fresh.length) onChange([...value, ...fresh]);
    setText("");
    setSuggestions([]);
  };

  const commit = () => {
    if (suggestions[active]) {
      const c = suggestions[active];
      add([{ name: c.name, email: c.email }]);
      return true;
    }
    if (text.trim()) {
      add(parseAddresses(text));
      return true;
    }
    return false;
  };

  return (
    <div className="relative flex min-h-10 min-w-0 flex-1 flex-wrap items-center gap-1.5 py-1.5" onClick={() => input.current?.focus()}>
      {value.map((a, i) => (
        <Chip key={`${a.email}-${i}`} address={a} onRemove={() => onChange(value.filter((_, j) => j !== i))} />
      ))}
      <input
        ref={input}
        aria-label={label}
        autoFocus={autoFocus}
        value={text}
        onChange={(e) => {
          const v = e.target.value;
          if (/[,;]\s*$/.test(v)) add(parseAddresses(v));
          else setText(v);
        }}
        onPaste={(e) => {
          const pasted = e.clipboardData.getData("text");
          if (/[,;\n]/.test(pasted)) {
            e.preventDefault();
            add(parseAddresses(pasted));
          }
        }}
        onKeyDown={(e) => {
          if (e.key === "ArrowDown" && suggestions.length) {
            e.preventDefault();
            setActive((a) => (a + 1) % suggestions.length);
          } else if (e.key === "ArrowUp" && suggestions.length) {
            e.preventDefault();
            setActive((a) => (a - 1 + suggestions.length) % suggestions.length);
          } else if (e.key === "Enter" && !e.metaKey && !e.ctrlKey) {
            if (commit()) e.preventDefault();
          } else if (e.key === "Tab" && text.trim()) {
            if (commit()) e.preventDefault();
          } else if (e.key === "Backspace" && !text && value.length) {
            onChange(value.slice(0, -1));
          } else if (e.key === "Escape" && suggestions.length) {
            e.preventDefault();
            e.stopPropagation();
            setSuggestions([]);
          }
        }}
        onBlur={() => {
          if (text.trim() && EMAIL.test(text.trim())) add(parseAddresses(text));
          setTimeout(() => setSuggestions([]), 120);
        }}
        className="h-7 min-w-24 flex-1 bg-transparent text-small text-ink-primary outline-none"
      />
      {trailing}
      {suggestions.length > 0 && (
        <div
          role="listbox"
          className="absolute top-[calc(100%+2px)] left-0 z-40 w-80 animate-pop rounded-card bg-hover p-1.5 shadow-popover"
        >
          {suggestions.map((c, i) => (
            <button
              key={c.id}
              type="button"
              role="option"
              aria-selected={i === active}
              onMouseDown={(e) => {
                e.preventDefault();
                add([{ name: c.name, email: c.email }]);
              }}
              onMouseEnter={() => setActive(i)}
              className={cn("flex h-11 w-full items-center gap-2.5 rounded-control px-2 text-left", i === active && "bg-active")}
            >
              <SenderAvatar name={c.name} email={c.email} logoDomain={c.logoDomain} size={28} />
              <span className="min-w-0">
                <span className="block truncate text-small text-ink-primary">{c.name}</span>
                <span className="block truncate text-caption font-normal text-ink-tertiary">{c.email}</span>
              </span>
            </button>
          ))}
        </div>
      )}
    </div>
  );
}
