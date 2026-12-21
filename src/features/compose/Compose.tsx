import {
  CaretDownIcon,
  CheckIcon,
  ClockIcon,
  FileIcon,
  LinkIcon,
  ListBulletsIcon,
  ListNumbersIcon,
  PaperclipIcon,
  PencilSimpleIcon,
  PlugsConnectedIcon,
  QuotesIcon,
  TextAaIcon,
  TextBIcon,
  TextItalicIcon,
  TextUnderlineIcon,
  TrashIcon,
  WarningCircleIcon,
  XIcon,
} from "@phosphor-icons/react";
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { AccountTile } from "../../components/Avatar";
import { useContextMenu } from "../../components/ContextMenu";
import { Menu, MenuItem, MenuLabel } from "../../components/Menu";
import { Modal, type DialogSize } from "../../components/Overlay";
import { Button, cn, IconButton, Spinner } from "../../components/ui";
import {
  api,
  errorMessage,
  type Address,
  type ComposeMode,
  type Draft,
  type DraftAttachment,
  type Id,
  type RewriteStyle,
} from "../../lib/api";
import { formatBytes, futureTime } from "../../lib/format";
import { aiAccessIssue } from "../../lib/aiAccess";
import { invalidateMail, keys, queryClient, useAccounts, useSettings } from "../../lib/query";
import { toast, ui } from "../../lib/store";
import { MailFrame } from "../mail/MailFrame";
import {
  composeLinkUrl,
  htmlToText,
  isBlank,
  replaceSignature,
  replaceWritten,
  sanitizeComposeHtml,
  splitQuote,
  textToHtml,
  withoutSignature,
} from "./composeHtml";
import { cancelDraftSend, openDraft } from "./openCompose";
import { RecipientField } from "./RecipientField";
import { SendLater } from "./SendLater";

const TITLES: Record<ComposeMode, string> = {
  new: "Neue Nachricht",
  reply: "Antwort",
  replyAll: "Antwort an alle",
  forward: "Weiterleiten",
};

const IMPROVE: { style: RewriteStyle; label: string; lang?: string }[] = [
  { style: "shorter", label: "Kürzer fassen" },
  { style: "formal", label: "Formeller" },
  { style: "proofread", label: "Rechtschreibung prüfen" },
  { style: "translate", label: "Auf Französisch", lang: "fr" },
];

const IMPROVE_DONE: Record<RewriteStyle, string> = {
  shorter: "Kürzer gefasst",
  formal: "Formeller",
  friendly: "Freundlicher",
  proofread: "Rechtschreibung geprüft",
  translate: "Übersetzt",
};

type SaveState = "idle" | "saving" | "saved" | "error";

const COMPOSE_SIZE: DialogSize = { id: "compose", width: 720, height: 640, minWidth: 560, minHeight: 420 };

async function takeBackAndReopen(id: Id) {
  try {
    const draft = await cancelDraftSend(id);
    if (!draft) return;
    queryClient.setQueryData(keys.draft(id), draft);
    invalidateMail();
    toast("Senden zurückgenommen");
    await openDraft(id);
  } catch (err) {
    toast(errorMessage(err), { tone: "danger" });
  }
}

function FieldRow({ label, children, className }: { label: string; children: React.ReactNode; className?: string }) {
  return (
    <div className={cn("flex min-h-10 items-center gap-3", className)}>
      <span className="w-[60px] shrink-0 text-small text-ink-tertiary">{label}</span>
      {children}
    </div>
  );
}

function FormatBar({ exec }: { exec: (cmd: string, value?: string) => void }) {
  const items: [typeof TextBIcon, string, string, string?][] = [
    [TextBIcon, "Fett (⌘B)", "bold"],
    [TextItalicIcon, "Kursiv (⌘I)", "italic"],
    [TextUnderlineIcon, "Unterstrichen (⌘U)", "underline"],
    [ListBulletsIcon, "Liste", "insertUnorderedList"],
    [ListNumbersIcon, "Nummerierte Liste", "insertOrderedList"],
    [QuotesIcon, "Zitat", "formatBlock", "blockquote"],
  ];
  return (
    <div className="mx-6 mb-2 flex w-fit items-center gap-0.5 rounded-pill bg-pane p-1">
      {items.map(([IconCmp, label, cmd, value]) => (
        <IconButton
          key={cmd + (value ?? "")}
          icon={IconCmp}
          label={label}
          variant="ghost"
          size={30}
          iconSize={15}
          onMouseDown={(e) => e.preventDefault()}
          onClick={() => exec(cmd, value)}
        />
      ))}
    </div>
  );
}

export function Compose({ draftId, startAi = false }: { draftId: Id; startAi?: boolean }) {
  const openContext = useContextMenu();
  const cached = queryClient.getQueryData<Draft>(keys.draft(draftId));
  const [draft, setDraft] = useState<Draft | null>(cached ?? null);
  const { data: accounts = [] } = useAccounts();
  const { data: settings } = useSettings();

  const [accountId, setAccountId] = useState<Id | null>(cached?.accountId ?? null);
  const [to, setTo] = useState<Address[]>(cached?.to ?? []);
  const [cc, setCc] = useState<Address[]>(cached?.cc ?? []);
  const [bcc, setBcc] = useState<Address[]>(cached?.bcc ?? []);
  const [showCc, setShowCc] = useState(!!cached?.cc.length);
  const [showBcc, setShowBcc] = useState(!!cached?.bcc.length);
  const [subject, setSubject] = useState(cached?.subject ?? "");
  const [attachments, setAttachments] = useState<DraftAttachment[]>(cached?.attachments ?? []);
  const [quote, setQuote] = useState("");
  const [showQuote, setShowQuote] = useState(false);
  const [showFormat, setShowFormat] = useState(false);
  const [link, setLink] = useState<{ url: string; label: string; existing: boolean } | null>(null);
  const [linkError, setLinkError] = useState(false);
  // A draft that already existed before this window opened is, by definition, saved.
  const [saveState, setSaveState] = useState<SaveState>(cached && Date.now() - cached.updatedAt > 3000 ? "saved" : "idle");
  const [rewrite, setRewrite] = useState<{ style: RewriteStyle | "draft"; text: string } | null>(null);
  const [showBrief, setShowBrief] = useState(startAi);
  const [brief, setBrief] = useState("");
  const [rewriting, setRewriting] = useState(false);
  const [sending, setSending] = useState(false);
  const sendInProgress = useRef(false);
  const takingBackInCompose = useRef(false);

  const editor = useRef<HTMLDivElement>(null);
  const savedRange = useRef<Range | null>(null);
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const pending = useRef<Promise<unknown> | null>(null);
  const dirty = useRef(false);
  // A draft created just now for this window is dropped again if the user closes it untouched.
  const fresh = useRef(cached ? Date.now() - cached.updatedAt < 3000 : false);
  const edited = useRef(false);
  const fields = useRef({ accountId, to, cc, bcc, subject, quote });
  fields.current = { accountId, to, cc, bcc, subject, quote };

  // Load the draft if it was not handed over through the cache.
  useEffect(() => {
    if (draft) return;
    void api
      .draftGet(draftId)
      .then((d) => {
        setDraft(d);
        setAccountId(d.accountId);
        setTo(d.to);
        setCc(d.cc);
        setBcc(d.bcc);
        setShowCc(d.cc.length > 0);
        setShowBcc(d.bcc.length > 0);
        setSubject(d.subject);
        setAttachments(d.attachments);
        setSaveState("saved");
      })
      .catch((err) => {
        toast(errorMessage(err), { tone: "danger" });
        ui.set({ compose: null });
      });
  }, [draft, draftId]);

  // Fill the editor once the draft is known.
  const filled = useRef(false);
  useLayoutEffect(() => {
    if (!draft || filled.current || !editor.current) return;
    filled.current = true;
    const { body, quote: q } = splitQuote(draft.bodyHtml);
    editor.current.innerHTML = sanitizeComposeHtml(body) || "<p><br></p>";
    setQuote(q);
    fields.current.quote = q;
    if (draft.mode !== "new" || draft.to.length > 0) {
      editor.current.focus();
      const sel = window.getSelection();
      const range = document.createRange();
      range.setStart(editor.current.firstElementChild ?? editor.current, 0);
      range.collapse(true);
      sel?.removeAllRanges();
      sel?.addRange(range);
    }
  }, [draft]);

  const bodyHtml = () => (editor.current?.innerHTML ?? "") + fields.current.quote;

  const save = useCallback(async (): Promise<void> => {
    if (timer.current) clearTimeout(timer.current);
    timer.current = null;
    if (pending.current) {
      const inFlight = pending.current;
      return inFlight.then(() => (dirty.current ? save() : undefined));
    }
    if (!dirty.current) return;
    const run = async () => {
      while (dirty.current) {
        const f = fields.current;
        if (f.accountId === null) return;
        const body = bodyHtml();
        dirty.current = false;
        setSaveState("saving");
        try {
          const saved = await api.draftSave({ id: draftId, accountId: f.accountId, to: f.to, cc: f.cc, bcc: f.bcc, subject: f.subject, bodyHtml: body });
          queryClient.setQueryData(keys.draft(draftId), saved);
          setDraft(saved);
          setSaveState((s) => (dirty.current ? s : "saved"));
        } catch (err) {
          dirty.current = true;
          setSaveState("error");
          throw err;
        }
      }
    };
    const promise = run().finally(() => {
      if (pending.current === promise) pending.current = null;
    });
    pending.current = promise;
    return promise;
  }, [draftId]);

  const touch = useCallback(() => {
    dirty.current = true;
    edited.current = true;
    setSaveState((s) => (s === "saving" ? s : "idle"));
    if (timer.current) clearTimeout(timer.current);
    timer.current = setTimeout(() => void save().catch(() => undefined), 700);
  }, [save]);

  // Field changes go through the same debounce as typing. Comparing snapshots
  // (rather than counting renders) keeps StrictMode's double effects harmless.
  const snapshot = JSON.stringify({ accountId, to, cc, bcc, subject });
  const lastSnapshot = useRef<string | null>(null);
  useEffect(() => {
    if (!draft) return;
    if (lastSnapshot.current !== null && lastSnapshot.current !== snapshot) touch();
    lastSnapshot.current = snapshot;
  }, [snapshot, draft, touch]);

  useEffect(
    () => () => {
      if (timer.current) clearTimeout(timer.current);
    },
    [],
  );

  const empty = () => {
    const f = fields.current;
    return (
      f.to.length + f.cc.length + f.bcc.length === 0 &&
      !f.subject.trim() &&
      isBlank(withoutSignature(editor.current?.innerHTML ?? "")) &&
      attachments.length === 0
    );
  };

  const close = async () => {
    const untouched = fresh.current && !edited.current && attachments.length === (draft?.attachments.length ?? 0);
    if (draft?.origin === "user" && (untouched || (draft.mode === "new" && empty()))) {
      if (timer.current) clearTimeout(timer.current);
      ui.set({ compose: null });
      await api.draftDelete(draftId).catch(() => undefined);
      invalidateMail();
      return;
    }
    const hadChanges = dirty.current;
    try {
      await save();
    } catch {
      return;
    }
    ui.set({ compose: null });
    if (hadChanges) toast("Als Entwurf gespeichert");
  };

  const discard = async () => {
    if (timer.current) clearTimeout(timer.current);
    dirty.current = false;
    ui.set({ compose: null });
    try {
      await api.draftDelete(draftId);
      toast("Entwurf verworfen");
    } catch (err) {
      toast(errorMessage(err), { tone: "danger" });
    }
  };

  const send = async (sendAt: number | null) => {
    if (sendInProgress.current || draft?.sendAt !== null && draft?.sendAt !== undefined) return;
    sendInProgress.current = true;
    setSending(true);
    dirty.current = true;
    try {
      await save();
      const leavesAt = await api.draftSend(draftId, sendAt);
      queryClient.setQueryData<Draft>(keys.draft(draftId), (current) => current ? { ...current, sendAt: leavesAt } : current);
      ui.set({ compose: null });
      invalidateMail();
      const remaining = Math.max(0, leavesAt - Date.now());
      if (sendAt !== null) {
        toast(`Wird ${futureTime(leavesAt)} gesendet`, {
          action: { label: "Zurücknehmen", run: () => void takeBackAndReopen(draftId) },
        });
      } else if (remaining > 0) {
        toast("Wird gesendet", {
          durationMs: remaining,
          action: { label: "Rückgängig", run: () => void takeBackAndReopen(draftId) },
        });
      } else {
        toast("Wird gesendet");
      }
    } catch (err) {
      toast(errorMessage(err), { tone: "danger" });
      sendInProgress.current = false;
      setSending(false);
    }
  };

  const queued = draft?.sendAt !== null && draft?.sendAt !== undefined;
  const locked = queued || sending;
  const sendDisabled = locked || showBrief || rewrite !== null || rewriting || link !== null;
  const takeBack = async () => {
    if (!queued || takingBackInCompose.current) return;
    takingBackInCompose.current = true;
    try {
      const restored = await cancelDraftSend(draftId);
      if (!restored) return;
      queryClient.setQueryData(keys.draft(draftId), restored);
      setDraft(restored);
      invalidateMail();
      toast("Senden zurückgenommen");
    } catch (err) {
      toast(errorMessage(err), { tone: "danger" });
    } finally {
      takingBackInCompose.current = false;
    }
  };

  const exec = (cmd: string, value?: string) => {
    editor.current?.focus();
    if (savedRange.current) {
      const sel = window.getSelection();
      sel?.removeAllRanges();
      sel?.addRange(savedRange.current);
    }
    document.execCommand(cmd, false, value);
    touch();
  };

  const rememberSelection = () => {
    const sel = window.getSelection();
    if (!sel?.rangeCount) return;
    const range = sel.getRangeAt(0);
    if (editor.current?.contains(range.commonAncestorContainer)) savedRange.current = range.cloneRange();
  };

  const openLink = () => {
    if (!editor.current || link) return;
    rememberSelection();
    let range = savedRange.current;
    if (!range || !editor.current.contains(range.commonAncestorContainer)) {
      range = document.createRange();
      range.selectNodeContents(editor.current);
      range.collapse(false);
    }
    const node = range.commonAncestorContainer;
    const anchor = (node instanceof Element ? node : node.parentElement)?.closest("a[href]");
    if (anchor && editor.current.contains(anchor)) range.selectNode(anchor);
    savedRange.current = range;
    setLinkError(false);
    setLink({ url: anchor?.getAttribute("href") ?? "", label: anchor?.textContent ?? range.toString(), existing: !!anchor });
  };

  const restoreLinkSelection = () => {
    editor.current?.focus();
    const selection = window.getSelection();
    const range = savedRange.current;
    if (!range || !editor.current?.contains(range.commonAncestorContainer)) return null;
    selection?.removeAllRanges();
    selection?.addRange(range);
    return range;
  };

  const applyLink = (remove = false) => {
    if (!link) return;
    const url = remove ? null : composeLinkUrl(link.url);
    if (!remove && !url) {
      setLinkError(true);
      return;
    }
    const range = restoreLinkSelection();
    if (range) {
      const label = link.label.trim() || url || "";
      const node = url ? Object.assign(document.createElement("a"), { href: url, textContent: label }) : document.createTextNode(label);
      const wrapper = document.createElement("div");
      wrapper.append(node);
      if (!document.execCommand?.("insertHTML", false, wrapper.innerHTML)) {
        range.deleteContents();
        range.insertNode(node);
        range.setStartAfter(node);
        range.collapse(true);
      }
      rememberSelection();
      touch();
    }
    setLink(null);
  };

  const improve = async (style: RewriteStyle, lang?: string) => {
    const text = htmlToText(withoutSignature(editor.current?.innerHTML ?? ""));
    if (!text) {
      toast("Schreib zuerst etwas, das sich verbessern lässt.");
      return;
    }
    setRewriting(true);
    try {
      const result = await api.aiRewrite({ text, style, targetLanguage: lang ?? null });
      setRewrite({ style, text: result });
    } catch (err) {
      toast(errorMessage(err), { tone: "danger" });
    } finally {
      setRewriting(false);
    }
  };

  const attach = async () => {
    try {
      dirty.current = true;
      await save();
      const next = await api.draftAttach(draftId);
      setAttachments(next.attachments);
    } catch (err) {
      toast(errorMessage(err), { tone: "danger" });
    }
  };

  const detach = async (id: Id) => {
    try {
      const next = await api.draftDetach(draftId, id);
      setAttachments(next.attachments);
    } catch (err) {
      toast(errorMessage(err), { tone: "danger" });
    }
  };

  const account = accounts.find((a) => a.id === accountId);
  const switchAccount = (id: Id) => {
    const next = accounts.find((a) => a.id === id);
    if (id === accountId || !next) return;
    if (editor.current) replaceSignature(editor.current, next.signature);
    setAccountId(id);
  };
  const writingIssue = settings ? aiAccessIssue(settings.ai) ?? (!settings.ai.writingHelp ? "Aktiviere die Schreibhilfe unter Einstellungen → KI." : null) : null;
  const writingHelp = !!settings && !writingIssue;
  const writeWithAi = async () => {
    if (locked || rewriting || !draft || (!brief.trim() && draft.sourceMessageId === null)) return;
    setRewriting(true);
    try {
      const text = await api.aiWriteDraft(draftId, brief.trim());
      setShowBrief(false);
      setRewrite({ style: "draft", text });
    } catch (err) {
      toast(errorMessage(err), { tone: "danger" });
    } finally {
      setRewriting(false);
    }
  };

  return (
    <Modal onClose={() => void close()} size={COMPOSE_SIZE} className="flex flex-col rounded-[22px] bg-raised" labelledBy="compose-title">
      <div
        className="flex min-h-0 flex-1 flex-col"
        onContextMenu={(event) => {
          if (!(event.target instanceof Element) || event.target.closest("input,textarea,select,[contenteditable=true]") || document.getSelection()?.toString()) return;
          openContext(event, [locked ? [] : [
            { label: "Link einfügen", icon: LinkIcon, hint: "⌘K", run: openLink },
            { label: "Anhang hinzufügen", icon: PaperclipIcon, run: () => void attach() },
            ...(!rewriting ? [{ label: "Entwurf mit KI", icon: PencilSimpleIcon, run: () => { setRewrite(null); setShowBrief(true); } }] : []),
          ], [{ label: "Schliessen", icon: XIcon, hint: "Esc", run: () => void close() }]]);
        }}
        onKeyDown={(e) => {
          if (e.nativeEvent.isComposing || !(e.metaKey || e.ctrlKey)) return;
          if (!locked && !showBrief && e.key.toLowerCase() === "k" && !e.shiftKey && !e.altKey) {
            e.preventDefault();
            openLink();
          } else if (!sendDisabled && e.key === "Enter") {
            e.preventDefault();
            void send(null);
          }
        }}
      >
        <header className="flex h-[60px] shrink-0 items-start gap-3 pt-[23px] pr-4 pl-6">
          <h2 id="compose-title" className="text-title">
            {draft ? TITLES[draft.mode] : "Neue Nachricht"}
          </h2>
          <span className="ml-auto flex h-[26px] items-center gap-2.5 text-caption font-normal text-ink-tertiary" aria-live="polite">
            {saveState === "saving" && "Speichert …"}
            {saveState === "saved" && (
              <>
                <CheckIcon size={14} /> Entwurf gespeichert
              </>
            )}
            {saveState === "error" && (
              <span className="flex items-center gap-1.5 text-danger">
                <WarningCircleIcon size={14} /> Nicht gespeichert
              </span>
            )}
          </span>
          <IconButton
            icon={XIcon}
            label="Schliessen (Esc)"
            variant="ghost"
            size={32}
            iconSize={18}
            className="-mt-[3px]"
            onClick={() => void close()}
          />
        </header>

        <div className="shrink-0 px-6">
          {queued && draft && (
            <div className="mb-2 flex min-h-10 items-center gap-3 rounded-row bg-pane px-4 text-small text-ink-secondary">
              <ClockIcon size={16} />
              <span className="flex-1">Wird {futureTime(draft.sendAt!)} gesendet.</span>
              <Button size="sm" variant="soft" onClick={() => void takeBack()}>Senden zurücknehmen</Button>
            </div>
          )}
          {draft?.sendError && (
            <div role="alert" className="mb-3 flex items-start gap-2 rounded-row bg-danger-bg px-4 py-3 text-small text-danger">
              <WarningCircleIcon size={15} className="mt-0.5 shrink-0" />
              <span>Senden fehlgeschlagen: {draft.sendError}</span>
            </div>
          )}
          <fieldset disabled={locked} className="m-0 min-w-0 border-0 p-0">
          <FieldRow label="Von">
            <Menu
              width={300}
              trigger={(p) => (
                <button
                  type="button"
                  {...p}
                  className="flex h-7 items-center gap-2 rounded-pill bg-hover pr-3 pl-1 text-small hover:bg-active"
                >
                  <span className="flex size-5 items-center justify-center rounded-full bg-active text-[10px] font-semibold text-ink-secondary">
                    {account?.name.charAt(0).toUpperCase() ?? "?"}
                  </span>
                  <span className="font-medium text-ink-primary">{account?.name ?? "Konto wählen"}</span>
                  {account && <span className="text-ink-tertiary">{account.email}</span>}
                  <CaretDownIcon size={12} className="ml-0.5 text-ink-tertiary" />
                </button>
              )}
            >
              <MenuLabel>Senden von</MenuLabel>
              {accounts.map((a) => (
                <MenuItem
                  key={a.id}
                  checked={a.id === accountId}
                  onSelect={() => switchAccount(a.id)}
                  hint={a.id === accountId ? <CheckIcon size={13} /> : undefined}
                >
                  <span className="flex items-center gap-2">
                    <AccountTile name={a.name} />
                    <span className="truncate">
                      {a.name} <span className="text-ink-tertiary">{a.email}</span>
                    </span>
                  </span>
                </MenuItem>
              ))}
            </Menu>
          </FieldRow>
          <FieldRow label="An">
            <RecipientField
              label="An"
              value={to}
              onChange={setTo}
              autoFocus={draft?.mode === "new" && to.length === 0}
              trailing={
                <span className="ml-auto flex gap-3 text-small text-ink-tertiary">
                  {!showCc && (
                    <button type="button" className="hover:text-ink-primary" onClick={() => setShowCc(true)}>
                      Cc
                    </button>
                  )}
                  {!showBcc && (
                    <button type="button" className="hover:text-ink-primary" onClick={() => setShowBcc(true)}>
                      Bcc
                    </button>
                  )}
                </span>
              }
            />
          </FieldRow>
          {showCc && (
            <FieldRow label="Cc">
              <RecipientField label="Cc" value={cc} onChange={setCc} autoFocus={cc.length === 0} />
            </FieldRow>
          )}
          {showBcc && (
            <FieldRow label="Bcc">
              <RecipientField label="Bcc" value={bcc} onChange={setBcc} autoFocus={bcc.length === 0} />
            </FieldRow>
          )}
          <FieldRow label="Betreff">
            <input
              aria-label="Betreff"
              value={subject}
              onChange={(e) => setSubject(e.target.value)}
              disabled={locked}
              className="h-10 min-w-0 flex-1 bg-transparent text-body font-semibold text-ink-primary outline-none"
            />
          </FieldRow>
          </fieldset>
        </div>

        <div className="min-h-0 flex-1 overflow-y-auto px-6 pt-3 pb-4">
          {draft?.origin === "mcp" && (
            <div className="mb-3.5 flex h-[38px] items-center gap-2.5 rounded-row bg-pane px-4 text-small text-ink-secondary">
              <PlugsConnectedIcon size={16} className="shrink-0" />
              Über MCP vorbereitet. Gesendet wird erst, wenn du auf Senden drückst.
            </div>
          )}
          {showBrief && (
            <div className="mb-4 rounded-card bg-pane p-4">
              <div className="text-small font-semibold">Entwurf mit KI</div>
              {writingHelp ? (
                <textarea
                  aria-label="Anweisungen für den Entwurf"
                  placeholder={draft?.sourceMessageId != null ? "Was soll in der Antwort stehen?" : "Was soll in der Nachricht stehen?"}
                  value={brief}
                  maxLength={2000}
                  onChange={(e) => setBrief(e.target.value)}
                  disabled={locked || rewriting}
                  className="mt-2 block min-h-18 w-full resize-y rounded-row bg-raised px-3 py-2 text-body outline-none focus-visible:ring-1 focus-visible:ring-ink-tertiary"
                />
              ) : <p className="mt-2 text-small text-ink-secondary">{writingIssue ?? "KI-Einstellungen werden geladen …"}</p>}
              <div className="mt-3 flex gap-2">
                {writingHelp && <Button variant="primary" disabled={locked || rewriting || !draft || (!brief.trim() && draft.sourceMessageId === null)} onClick={() => void writeWithAi()}>
                  {rewriting && <Spinner size={14} />}{rewriting ? "Entwurf wird erstellt …" : "Vorschlag erstellen"}
                </Button>}
                <Button variant="ghost" disabled={rewriting} onClick={() => setShowBrief(false)}>Schliessen</Button>
              </div>
            </div>
          )}
          {rewrite && (
            <div className="mb-4 rounded-card bg-pane p-4">
              <div className="mb-2 text-caption text-ink-tertiary">{rewrite.style === "draft" ? "Entwurfsvorschlag" : `Vorschlag · ${IMPROVE_DONE[rewrite.style]}`}</div>
              <div className="text-body-l whitespace-pre-wrap text-ink-primary select-text">{rewrite.text}</div>
              <div className="mt-4 flex gap-2">
                <Button
                  variant="primary"
                  disabled={locked}
                  onClick={() => {
                    if (editor.current) replaceWritten(editor.current, textToHtml(rewrite.text));
                    setRewrite(null);
                    touch();
                  }}
                >
                  Übernehmen
                </Button>
                <Button variant="ghost" onClick={() => setRewrite(null)}>
                  Verwerfen
                </Button>
              </div>
            </div>
          )}
          <div
            ref={editor}
            role="textbox"
            aria-multiline="true"
            aria-label="Nachricht"
            contentEditable={!locked}
            aria-readonly={locked}
            onBeforeInput={(e) => { if (locked) e.preventDefault(); }}
            suppressContentEditableWarning
            onFocus={() => document.execCommand?.("defaultParagraphSeparator", false, "p")}
            onInput={touch}
            onKeyDown={(e) => {
              if (locked || e.key !== "Enter" || e.nativeEvent.isComposing || e.metaKey || e.ctrlKey || e.altKey) return;
              const command = e.shiftKey ? "insertLineBreak" : "insertParagraph";
              if (document.execCommand?.(command)) {
                e.preventDefault();
                rememberSelection();
              }
            }}
            onKeyUp={rememberSelection}
            onMouseUp={rememberSelection}
            onPaste={(e) => {
              e.preventDefault();
              document.execCommand("insertText", false, e.clipboardData.getData("text/plain"));
            }}
            className={cn("compose-body min-h-[120px] text-body-l text-ink-primary outline-none", rewrite && "opacity-40")}
          />
          {quote && (
            <div className="mt-4">
              <button
                type="button"
                aria-label={showQuote ? "Zitat ausblenden" : "Zitat anzeigen"}
                aria-expanded={showQuote}
                onClick={() => setShowQuote((v) => !v)}
                className="flex h-6 w-9 items-center justify-center rounded-pill bg-hover pb-1.5 text-ink-secondary hover:bg-active"
              >
                ···
              </button>
              {showQuote && (
                <div className="mt-3 opacity-80">
                  <MailFrame html={quote} onLink={() => undefined} onHover={() => undefined} />
                </div>
              )}
            </div>
          )}
          {attachments.length > 0 && (
            <div className="mt-4 flex flex-wrap gap-2">
              {attachments.map((a) => (
                <span key={a.id} className="inline-flex h-9 items-center gap-2 rounded-pill bg-hover pr-2 pl-3 text-small">
                  <FileIcon size={15} className="text-ink-secondary" />
                  <span className="max-w-56 truncate">{a.filename}</span>
                  <span className="text-caption font-normal text-ink-tertiary">{formatBytes(a.size)}</span>
                  <button
                    type="button"
                    aria-label={`${a.filename} entfernen`}
                    onClick={() => void detach(a.id)}
                    disabled={locked}
                    className="text-ink-tertiary hover:text-ink-primary"
                  >
                    <XIcon size={12} />
                  </button>
                </span>
              ))}
            </div>
          )}
        </div>

        {showFormat && <FormatBar exec={exec} />}
        {link && (
          <form
            className="mx-6 mb-2 grid shrink-0 grid-cols-[auto_minmax(0,1fr)_auto] items-center gap-x-3 gap-y-1 rounded-card bg-pane px-3 py-2"
            onSubmit={(e) => {
              e.preventDefault();
              applyLink();
            }}
            onKeyDown={(e) => {
              if (e.key !== "Escape") return;
              e.preventDefault();
              e.stopPropagation();
              restoreLinkSelection();
              setLink(null);
            }}>
            <label htmlFor="compose-link-label" className="text-caption text-ink-tertiary">Text</label>
            <input id="compose-link-label" placeholder="Optional" value={link.label}
              onChange={(event) => setLink({ ...link, label: event.target.value })} className="h-7 rounded-control bg-hover px-2 text-small" />
            <Button size="sm" type="submit" variant="soft" className="row-span-2">{link.existing ? "Aktualisieren" : "Einfügen"}</Button>
            <label htmlFor="compose-link-url" className="text-caption text-ink-tertiary">Link-Adresse</label>
            <input id="compose-link-url" autoFocus aria-invalid={linkError} placeholder="https://" value={link.url}
              onFocus={(event) => event.target.select()}
              onChange={(event) => { setLink({ ...link, url: event.target.value }); setLinkError(false); }}
              className="h-7 rounded-control bg-hover px-2 text-small" />
            {linkError && <p role="alert" className="col-span-3 text-caption text-danger">Gib eine gültige Web- oder Mailadresse ein.</p>}
            {link.existing && <Button size="sm" variant="ghost" className="col-start-2 justify-self-start" onClick={() => applyLink(true)}>Link entfernen</Button>}
          </form>
        )}

        <footer className="flex h-[68px] shrink-0 items-center gap-1 pr-4 pl-3.5">
          <IconButton icon={TextAaIcon} label="Format" variant="ghost" active={showFormat} disabled={locked} onClick={() => setShowFormat((v) => !v)} />
          <IconButton icon={PaperclipIcon} label="Anhang hinzufügen" variant="ghost" disabled={locked} onClick={() => void attach()} />
          <IconButton
            icon={LinkIcon}
            label="Link einfügen"
            aria-keyshortcuts="Meta+K"
            variant="ghost"
            disabled={locked}
            onMouseDown={(e) => {
              e.preventDefault();
              rememberSelection();
            }}
            onClick={openLink}
          />
          <Button variant="ghost" icon={PencilSimpleIcon} disabled={locked || rewriting} onClick={() => { setRewrite(null); setShowBrief((shown) => !shown); }}>
            Entwurf mit KI
          </Button>
          {writingHelp && !showBrief && (
            <Menu
              side="top"
              width={216}
              offset={{ x: 12, y: 19 }}
              trigger={(p) => (
                <Button
                  {...p}
                  variant="soft"
                  icon={rewriting ? undefined : PencilSimpleIcon}
                  className="ml-1 px-[15px]!"
                  disabled={rewriting}
                >
                  {rewriting && <Spinner size={14} />}
                  {rewriting ? "Verbessert …" : "Verbessern"}
                </Button>
              )}
            >
              {IMPROVE.map((o) => (
                <MenuItem key={o.label} onSelect={() => void improve(o.style, o.lang)}>
                  {o.label}
                </MenuItem>
              ))}
            </Menu>
          )}
          <div className="flex-1" />
          <IconButton icon={TrashIcon} label="Entwurf verwerfen" variant="ghost" disabled={locked} onClick={() => void discard()} />
          <SendLater disabled={sendDisabled} onSchedule={(when) => void send(when)} />
          <Button variant="primary" className="ml-0.5 pr-[10px]!" disabled={sendDisabled} hint="⌘↵" onClick={() => void send(null)}>
            Senden
          </Button>
        </footer>
      </div>
    </Modal>
  );
}
