import { TrayIcon, XIcon } from "@phosphor-icons/react";
import { useEffect, useRef, useState } from "react";
import { EmptyState, IconButton, Kbd } from "../../components/ui";
import type { Id } from "../../lib/api";
import { useThread } from "../../lib/query";
import type { LinkTarget } from "../mail/MailFrame";
import { MessageView } from "../mail/MessageView";
import { latestReal, LinkHint } from "../mail/Reader";

/** The newest mail of the card, read-only. Opening it here does not mark it as read. */
export function Preview({ threadId, onClose }: { threadId: Id; onClose: () => void }) {
  const { data: messages, isPending, isError } = useThread(threadId);
  const [hover, setHover] = useState<LinkTarget | null>(null);
  const scroller = useRef<HTMLDivElement>(null);
  const latest = latestReal(messages);

  useEffect(() => {
    setHover(null);
    scroller.current?.scrollTo({ top: 0 });
  }, [threadId]);

  return (
    <section aria-label="Vorschau" className="relative flex w-[min(46%,680px)] min-w-[420px] shrink-0 flex-col overflow-hidden rounded-pane bg-pane">
      <header className="flex h-14 shrink-0 items-center justify-between pr-3.5 pl-6">
        <span className="flex items-center gap-2 text-caption text-ink-tertiary">
          Vorschau <Kbd>Leertaste</Kbd>
        </span>
        <IconButton icon={XIcon} label="Vorschau schliessen" variant="ghost" onClick={onClose} />
      </header>
      <div ref={scroller} id="sift-preview-scroll" tabIndex={-1} className="min-h-0 flex-1 overflow-y-auto px-8 pb-10 outline-none select-text">
        {isPending ? (
          <div className="mt-2 flex flex-col gap-4" aria-label="Lädt">
            <div className="h-6 w-2/3 rounded-pill bg-raised" />
            <div className="h-4 w-1/2 rounded-pill bg-raised/70" />
            <div className="mt-4 h-40 rounded-card bg-raised/60" />
          </div>
        ) : isError || !latest ? (
          <EmptyState icon={TrayIcon} title="Diese Mail konnte nicht laden" />
        ) : (
          <>
            <h2 className="mb-5 text-title">{latest.subject || "(Kein Betreff)"}</h2>
            <MessageView m={latest} onHover={setHover} />
          </>
        )}
      </div>
      <LinkHint link={hover} />
    </section>
  );
}
