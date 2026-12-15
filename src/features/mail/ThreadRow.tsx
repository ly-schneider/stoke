import { PaperclipIcon, StarIcon } from "@phosphor-icons/react";
import { memo } from "react";
import { SenderAvatar } from "../../components/Avatar";
import { cn, Dot } from "../../components/ui";
import type { Address, ThreadSummary } from "../../lib/api";
import { displayName, listDate } from "../../lib/format";

export type RowMode = "incoming" | "outgoing";

function recipients(t: ThreadSummary, selfEmails: Set<string>): Address[] {
  return t.participants.filter((p) => !selfEmails.has(p.email.toLowerCase()));
}

export const ThreadRow = memo(function ThreadRow({
  thread: t,
  active,
  selected,
  accountName,
  mode,
  selfEmails,
  onClick,
  onContextMenu,
}: {
  thread: ThreadSummary;
  active: boolean;
  selected: boolean;
  accountName: string | null;
  mode: RowMode;
  selfEmails: Set<string>;
  onClick: (e: React.MouseEvent) => void;
  onContextMenu: (e: React.MouseEvent) => void;
}) {
  const others = mode === "outgoing" ? recipients(t, selfEmails) : [];
  const person = mode === "outgoing" ? (others[0] ?? t.sender) : t.sender;
  const title =
    mode === "outgoing"
      ? others.length
        ? `An ${others.slice(0, 2).map(displayName).join(", ")}${others.length > 2 ? ` +${others.length - 2}` : ""}`
        : "Ohne Empfänger"
      : displayName(t.sender);

  return (
    <div
      role="option"
      aria-selected={active || selected}
      data-thread-id={t.id}
      tabIndex={active ? 0 : -1}
      onMouseDown={(e) => {
        if (e.shiftKey || e.metaKey) e.preventDefault();
      }}
      onClick={onClick}
      onContextMenu={onContextMenu}
      className={cn(
        "flex h-[84px] gap-3 rounded-row p-3 transition-colors",
        active || selected ? "bg-raised" : "hover:bg-raised/45",
        selected && !active && "bg-raised/70",
      )}
    >
      <SenderAvatar name={person.name} email={person.email} logoDomain={mode === "outgoing" ? null : t.logoDomain} />
      <div className="flex min-w-0 flex-1 flex-col gap-0.5">
        <div className="flex h-5 items-center gap-2">
          <span className={cn("min-w-0 flex-1 truncate text-body text-ink-primary", t.unread ? "font-semibold" : "font-normal")}>
            {mode === "outgoing" && t.isDraft && <span className="mr-1.5 font-normal text-ink-tertiary">Entwurf</span>}
            {title}
          </span>
          {t.starred && <StarIcon size={13} weight="fill" className="shrink-0 text-ink-secondary" aria-label="Markiert" />}
          {t.unread && <Dot tone={t.important ? "ember" : "ink"} />}
          <span className="shrink-0 text-caption text-ink-tertiary tabular">{listDate(t.date)}</span>
        </div>
        <div className={cn("truncate text-small", t.unread ? "text-ink-primary" : "text-ink-primary/90")}>
          {t.subject || "(Kein Betreff)"}
        </div>
        <div className="flex h-[18px] items-center gap-2 text-small text-ink-tertiary">
          <span className="min-w-0 flex-1 truncate">{t.snippet}</span>
          {t.hasAttachments && <PaperclipIcon size={14} className="shrink-0" aria-label="Mit Anhang" />}
          {accountName && <span className="shrink-0 text-caption font-normal">{accountName}</span>}
        </div>
      </div>
    </div>
  );
});
