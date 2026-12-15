import { ArchiveIcon, ArrowBendDoubleUpLeftIcon, ArrowBendUpLeftIcon, ArrowBendUpRightIcon, EnvelopeIcon, EnvelopeOpenIcon, FolderSimpleIcon, PencilSimpleIcon, ProhibitIcon, StarIcon, TrashIcon, WarningCircleIcon } from "@phosphor-icons/react";
import type { ContextItem } from "../../components/ContextMenu";
import { api, errorMessage, type Folder, type FolderRole, type Id, type ThreadAction, type ThreadSummary, type UnifiedRole } from "../../lib/api";
import { folderLabel, runThreadAction } from "../../lib/mailActions";
import { toast } from "../../lib/store";
import { openDraft, openReplyCompose } from "../compose/openCompose";

export function threadContext(thread: ThreadSummary, targets: Id[], accountId: Id | null, folders: Folder[], role: FolderRole | UnifiedRole | undefined, currentFolder: Id | null): ContextItem[][] {
  if (thread.isDraft && thread.draftId !== null && targets.length === 1) {
    const id = thread.draftId;
    return [[{ label: "Entwurf öffnen", icon: PencilSimpleIcon, run: () => void openDraft(id) }]];
  }

  const action = (value: ThreadAction) => () => void runThreadAction(targets, value, { toast: true });
  const reply = (mode: "reply" | "replyAll" | "forward", startAi = false) => () => {
    void api.threadGet(thread.id).then((messages) => {
      const latest = messages.findLast((message) => !message.flags.draft);
      if (latest) return openReplyCompose(mode, latest.id, startAi);
    }).catch((err) => toast(errorMessage(err), { tone: "danger" }));
  };
  const move = folders.filter((folder) => folder.accountId === accountId && !["sent", "drafts", "trash", "spam"].includes(folder.role) && folder.id !== currentFolder);
  return [
    targets.length === 1 ? [
      { label: "Antworten", icon: ArrowBendUpLeftIcon, hint: "⌘R", run: reply("reply") },
      { label: "Allen antworten", icon: ArrowBendDoubleUpLeftIcon, hint: "⇧⌘R", run: reply("replyAll") },
      { label: "Antwort mit KI entwerfen", icon: PencilSimpleIcon, run: reply("reply", true) },
      { label: "Weiterleiten", icon: ArrowBendUpRightIcon, hint: "⇧⌘F", run: reply("forward") },
    ] : [],
    [
      { label: !thread.unread ? "Als ungelesen markieren" : "Als gelesen markieren", icon: !thread.unread ? EnvelopeIcon : EnvelopeOpenIcon, run: action({ kind: thread.unread ? "markRead" : "markUnread" }) },
      { label: thread.starred ? "Markierung entfernen" : "Markieren", icon: StarIcon, hint: "S", run: action({ kind: thread.starred ? "unstar" : "star" }) },
      { label: thread.important ? "Nicht mehr wichtig" : "Als wichtig markieren", icon: WarningCircleIcon, run: action({ kind: "setImportant", value: !thread.important }) },
    ],
    [
      ...(move.length ? [{ label: "Verschieben", icon: FolderSimpleIcon, children: [move.map((folder) => ({ label: folder.role === "custom" ? folder.path : folderLabel(folder), run: action({ kind: "move", folderId: folder.id }) }))] }] : []),
      ...(role === "archive" || role === "trash" || role === "spam" ? [] : [{ label: "Archivieren", icon: ArchiveIcon, hint: "E", run: action({ kind: "archive" as const }) }]),
      ...(role === "spam" ? [{ label: "Kein Spam", icon: ProhibitIcon, run: action({ kind: "notSpam" as const }) }]
        : role !== "trash" ? [{ label: "Als Spam markieren", icon: ProhibitIcon, run: action({ kind: "spam" as const }) }] : []),
      ...(role !== "trash" ? [{ label: "In den Papierkorb", icon: TrashIcon, tone: "danger" as const, hint: "⌫", run: action({ kind: "trash" as const }) }] : []),
    ],
  ];
}
