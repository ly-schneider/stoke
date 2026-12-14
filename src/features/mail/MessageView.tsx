import {
  DownloadSimpleIcon,
  FileIcon,
  FileImageIcon,
  FilePdfIcon,
  FileTextIcon,
  FileZipIcon,
  PencilSimpleIcon,
  SealCheckIcon,
  ShieldCheckIcon,
  type Icon,
} from "@phosphor-icons/react";
import { useMutation, useQuery } from "@tanstack/react-query";
import { Fragment } from "react";
import { SenderAvatar } from "../../components/Avatar";
import { Button, cn, IconButton, Pill } from "../../components/ui";
import { api, errorMessage, type Address, type Attachment, type Category, type Id, type MessageDetail } from "../../lib/api";
import { displayName, domainOf, formatBytes, fullDate, plural, relativeTime } from "../../lib/format";
import { openExternal } from "../../lib/links";
import { invalidateMail, keys, queryClient } from "../../lib/query";
import { toast } from "../../lib/store";
import { cancelDraftSend, openDraft, openNewCompose } from "../compose/openCompose";
import { MailFrame, type LinkTarget } from "./MailFrame";
import { hostOf } from "./prepareMail";

const CATEGORY_LABEL: Partial<Record<Category, string>> = {
  newsletter: "Newsletter",
  notification: "Mitteilung",
  receipt: "Beleg",
};

function recipientLine(m: MessageDetail): string {
  const list = (as: Address[]) =>
    as.length === 1 ? as[0].email : as.slice(0, 2).map(displayName).join(", ") + (as.length > 2 ? ` +${as.length - 2}` : "");
  let line = `${m.from.email} an ${m.to.length ? list(m.to) : "unbekannt"}`;
  if (m.cc.length) line += ` · Cc ${list(m.cc)}`;
  return line;
}

function SenderRow({ m }: { m: MessageDetail }) {
  const category = CATEGORY_LABEL[m.category];
  return (
    <div className="flex items-center gap-3">
      <SenderAvatar name={m.from.name} email={m.from.email} logoDomain={m.logoDomain} size={40} />
      <div className="min-w-0 flex-1">
        <div className="flex items-center gap-1.5">
          <span className="truncate text-body font-medium text-ink-primary">{displayName(m.from)}</span>
          {m.senderVerified && (
            <span title="Absender bestätigt (DKIM/SPF)" className="text-ink-tertiary">
              <SealCheckIcon size={15} aria-label="Absender bestätigt" />
            </span>
          )}
        </div>
        <div className="truncate text-small text-ink-tertiary">{recipientLine(m)}</div>
      </div>
      <div className="flex shrink-0 items-center gap-3">
        {m.important && <Pill tone="important">Wichtig</Pill>}
        {category && <Pill className="bg-raised">{category}</Pill>}
        <span className="text-caption text-ink-tertiary">{fullDate(m.date)}</span>
      </div>
    </div>
  );
}

function PrivacyCard({ m }: { m: MessageDetail }) {
  const { trackersBlocked: trackers, imagesBlocked: images } = m.privacy;
  const allow = useMutation({
    mutationFn: (scope: "once" | "sender") => api.messageAllowRemoteImages(m.id, scope),
    onSuccess: (updated, scope) => {
      queryClient.setQueryData<MessageDetail[]>(keys.thread(m.threadId), (list) => list?.map((x) => (x.id === updated.id ? updated : x)));
      if (scope === "sender") toast(`Bilder von ${domainOf(m.from.email)} werden immer geladen`);
    },
    onError: (err) => toast(errorMessage(err), { tone: "danger" }),
  });
  if (trackers === 0 && (images === 0 || m.body.remoteImagesAllowed)) return null;

  const parts = [];
  if (trackers > 0) parts.push(`${plural(trackers, "Tracker", "Tracker")} blockiert`);
  if (images > 0 && !m.body.remoteImagesAllowed) parts.push(`${plural(images, "Bild", "Bilder")} nicht geladen`);
  const domain = domainOf(m.from.email);

  return (
    <div className="flex gap-3 rounded-card bg-raised p-4">
      <span className="flex size-9 shrink-0 items-center justify-center rounded-full bg-hover text-ink-secondary">
        <ShieldCheckIcon size={17} />
      </span>
      <div className="min-w-0 flex-1 pt-0.5">
        <div className="text-body font-medium text-ink-primary">{parts.join(", ")}</div>
        <div className="text-small text-ink-tertiary">
          {trackers > 0
            ? "Der Absender erfährt nicht, ob und wann du diese Mail geöffnet hast."
            : "Bilder von aussen können verraten, wann du eine Mail öffnest."}
        </div>
        {images > 0 && !m.body.remoteImagesAllowed && (
          <div className="mt-3 flex flex-wrap gap-2">
            <Button variant="soft" className="px-[15px]!" disabled={allow.isPending} onClick={() => allow.mutate("once")}>
              Bilder einmal laden
            </Button>
            <Button variant="soft" className="px-[15px]!" disabled={allow.isPending} onClick={() => allow.mutate("sender")}>
              Immer für {domain}
            </Button>
          </div>
        )}
      </div>
    </div>
  );
}

const URL_RE = /(https?:\/\/[^\s<>"]+[^\s<>".,;:!?)])/g;

function PlainText({ text, onLink }: { text: string; onLink: (l: LinkTarget) => void }) {
  return (
    <div className="text-body-l text-ink-secondary select-text">
      {text
        .trim()
        .split(/\n{2,}/)
        .map((para, i) => (
          <p key={i} className="mb-4 whitespace-pre-wrap last:mb-0">
            {para.split(URL_RE).map((part, j) =>
              /^https?:\/\//.test(part) ? (
                <button
                  key={j}
                  type="button"
                  className="font-semibold text-ink-primary hover:underline"
                  onClick={() => onLink({ href: part, text: part, host: hostOf(part), mismatch: false })}
                >
                  {part}
                </button>
              ) : (
                <Fragment key={j}>{part}</Fragment>
              ),
            )}
          </p>
        ))}
    </div>
  );
}

const FILE_ICONS: [RegExp, Icon][] = [
  [/pdf/, FilePdfIcon],
  [/^image\//, FileImageIcon],
  [/zip|compressed/, FileZipIcon],
  [/^text\/|word|document|sheet|presentation/, FileTextIcon],
];

function Attachments({ items }: { items: Attachment[] }) {
  const visible = items.filter((a) => !a.inline);
  if (visible.length === 0) return null;
  const run = (fn: () => Promise<void>, ok?: string) =>
    fn()
      .then(() => ok && toast(ok))
      .catch((err) => toast(errorMessage(err), { tone: "danger" }));
  return (
    <div className="mt-6 grid grid-cols-2 gap-2">
      {visible.map((a) => {
        const IconCmp = FILE_ICONS.find(([re]) => re.test(a.mime))?.[1] ?? FileIcon;
        return (
          <div key={a.id} className="group flex h-14 items-center gap-3 rounded-row bg-raised pr-2 pl-3.5 transition-colors hover:bg-hover">
            <button
              type="button"
              className="flex min-w-0 flex-1 items-center gap-3 text-left"
              onClick={() => run(() => api.attachmentOpen(a.id))}
            >
              <IconCmp size={20} className="shrink-0 text-ink-secondary" />
              <span className="min-w-0">
                <span className="block truncate text-small text-ink-primary">{a.filename}</span>
                <span className="block text-caption font-normal text-ink-tertiary">{formatBytes(a.size)}</span>
              </span>
            </button>
            <IconButton
              icon={DownloadSimpleIcon}
              label="Sichern"
              variant="ghost"
              size={32}
              iconSize={16}
              className="opacity-0 group-hover:opacity-100 focus-visible:opacity-100"
              onClick={() => run(() => api.attachmentSave(a.id), `«${a.filename}» gesichert`)}
            />
          </div>
        );
      })}
    </div>
  );
}

export function MessageView({ m, onHover }: { m: MessageDetail; onHover: (l: LinkTarget | null) => void }) {
  const onLink = (l: LinkTarget) =>
    void openExternal(l.href, (email) => void openNewCompose({ to: [{ name: null, email }] })).catch((err) =>
      toast(errorMessage(err), { tone: "danger" }),
    );
  return (
    <article className="flex flex-col gap-[22px]">
      <SenderRow m={m} />
      <PrivacyCard m={m} />
      <div className="pt-0.5">
        {m.body.pending ? (
          <div className="flex flex-col gap-3" aria-label="Inhalt wird geladen">
            <div className="h-3.5 w-11/12 animate-pulse rounded-pill bg-raised" />
            <div className="h-3.5 w-10/12 animate-pulse rounded-pill bg-raised" />
            <div className="h-3.5 w-7/12 animate-pulse rounded-pill bg-raised" />
          </div>
        ) : m.body.html ? (
          <MailFrame html={m.body.html} onLink={onLink} onHover={onHover} />
        ) : (
          <PlainText text={m.body.text ?? ""} onLink={onLink} />
        )}
        <Attachments items={m.attachments} />
      </div>
    </article>
  );
}

export function CollapsedMessage({ m, onExpand }: { m: MessageDetail; onExpand: () => void }) {
  const preview = (m.body.text ?? m.body.html?.replace(/<[^>]+>/g, " ") ?? "").replace(/\s+/g, " ").trim();
  return (
    <button
      type="button"
      onClick={onExpand}
      className="flex h-14 w-full items-center gap-3 rounded-row px-3 text-left transition-colors hover:bg-raised"
    >
      <SenderAvatar name={m.from.name} email={m.from.email} logoDomain={m.logoDomain} size={28} />
      <span className={cn("w-32 shrink-0 truncate text-small", m.flags.seen ? "text-ink-secondary" : "font-semibold text-ink-primary")}>
        {displayName(m.from)}
      </span>
      <span className="min-w-0 flex-1 truncate text-small text-ink-tertiary">{preview}</span>
      <span className="shrink-0 text-caption text-ink-tertiary">{fullDate(m.date)}</span>
    </button>
  );
}

export function DraftRow({ m, draftId }: { m: MessageDetail; draftId: Id }) {
  const { data: draft } = useQuery({ queryKey: keys.draft(draftId), queryFn: () => api.draftGet(draftId), staleTime: 5_000 });
  const to = m.to.map(displayName).join(", ");
  const takeBack = useMutation({
    mutationFn: () => cancelDraftSend(draftId),
    onSuccess: (restored) => {
      if (!restored) return;
      queryClient.setQueryData(keys.draft(draftId), restored);
      invalidateMail();
      toast("Senden zurückgenommen");
    },
    onError: (err) => toast(errorMessage(err), { tone: "danger" }),
  });
  return (
    <div className="flex items-center gap-3 rounded-card bg-raised py-3 pr-3 pl-4">
      <span className="flex size-9 shrink-0 items-center justify-center rounded-full bg-hover text-ink-secondary">
        <PencilSimpleIcon size={16} />
      </span>
      <div className="min-w-0 flex-1">
        <div className="text-body font-medium">
          {draft?.origin === "mcp" ? "Entwurf von Claude" : "Entwurf"}
          {to && <span className="font-normal text-ink-secondary"> an {to}</span>}
        </div>
        <div className="truncate text-small text-ink-tertiary">
          {draft?.sendAt ? `Wird gesendet: ${fullDate(draft.sendAt)}` : `Zuletzt bearbeitet ${relativeTime(draft?.updatedAt ?? m.date)}`}
        </div>
        {draft?.sendError && <div className="truncate text-small text-danger">Senden fehlgeschlagen: {draft.sendError}</div>}
      </div>
      {draft?.sendAt !== null && draft?.sendAt !== undefined ? (
        <Button variant="soft" disabled={takeBack.isPending} onClick={() => takeBack.mutate()}>
          Senden zurücknehmen
        </Button>
      ) : (
        <Button variant="soft" onClick={() => void openDraft(draftId)}>Weiter bearbeiten</Button>
      )}
    </div>
  );
}
