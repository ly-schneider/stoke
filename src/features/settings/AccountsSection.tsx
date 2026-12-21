import { ArrowClockwiseIcon, ArrowLeftIcon, CheckIcon, PlusIcon, TrashIcon } from "@phosphor-icons/react";
import { useMutation } from "@tanstack/react-query";
import { useEffect, useRef, useState } from "react";
import { AccountTile } from "../../components/Avatar";
import { Button, cn, Pill } from "../../components/ui";
import { api, errorMessage, type Account, type AccountState, type McpAccess } from "../../lib/api";
import { relativeTime } from "../../lib/format";
import { keys, queryClient, useAccounts } from "../../lib/query";
import { toast, ui, useUi } from "../../lib/store";
import { AccountForm } from "./AccountForm";
import { Card, CardTitle, fieldSurface, SectionHeader, Segmented } from "./parts";

export function StatePill({ state }: { state: AccountState }) {
  switch (state.kind) {
    case "ok":
      return <Pill tone="ok">Verbunden</Pill>;
    case "syncing":
      return <Pill>{state.total ? `Synchronisiert ${Math.floor((state.done / state.total) * 100)} %` : "Verbindet …"}</Pill>;
    case "needsPassword":
      return <Pill tone="danger">Passwort fehlt</Pill>;
    case "offline":
      return <Pill>Offline</Pill>;
    case "error":
      return (
        <span title={state.message}>
          <Pill tone="danger">Fehler</Pill>
        </span>
      );
  }
}

const ACCESS: { value: McpAccess; label: string }[] = [
  { value: "none", label: "Kein Zugriff" },
  { value: "read", label: "Lesen" },
  { value: "triage", label: "Sortieren" },
];

function AccountRow({ account }: { account: Account }) {
  const setAccess = useMutation({
    mutationFn: (access: McpAccess) => api.accountSetMcpAccess(account.id, access),
    onMutate: (access) =>
      queryClient.setQueryData<Account[]>(keys.accounts, (list) =>
        list?.map((a) => (a.id === account.id ? { ...a, mcpAccess: access } : a)),
      ),
    onError: (err) => {
      toast(errorMessage(err), { tone: "danger" });
      void queryClient.invalidateQueries({ queryKey: keys.accounts });
    },
  });
  return (
    <div className="flex h-[72px] items-center gap-3.5 rounded-row px-3 hover:bg-hover/40">
      <button
        type="button"
        className="flex min-w-0 flex-1 items-center gap-3.5 text-left"
        onClick={() => ui.set({ editing: { kind: "account", id: account.id } })}
      >
        <AccountTile name={account.name} size={36} />
        <span className="min-w-0">
          <span className="block truncate text-body font-medium">{account.name}</span>
          <span className="block truncate text-small text-ink-tertiary">
            {account.email}
            {account.lastSyncAt && ` · zuletzt ${relativeTime(account.lastSyncAt).replace(/^Heute, /, "")}`}
          </span>
          {account.state.kind === "error" && <span className="block truncate text-small text-danger">{account.state.message}</span>}
        </span>
      </button>
      {account.state.kind === "needsPassword" ? (
        <button type="button" onClick={() => ui.set({ passwordFor: account.id })} aria-label={`Passwort für ${account.name} eingeben`}>
          <Pill tone="danger">Passwort fehlt</Pill>
        </button>
      ) : (
        <StatePill state={account.state} />
      )}
      <div className="w-px" />
      <Segmented<McpAccess>
        label={`MCP-Zugriff für ${account.name}`}
        value={account.mcpAccess}
        options={ACCESS}
        onChange={(v) => setAccess.mutate(v)}
      />
    </div>
  );
}

const SIGNATURE_MAX = 2000;

function SignatureCard({ account }: { account: Account }) {
  const [text, setText] = useState(account.signature);
  const [saved, setSaved] = useState(false);
  const stored = useRef(account.signature);
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const save = useMutation({
    mutationFn: (value: string) => api.accountSetSignature(account.id, value),
    onSuccess: (_, value) => {
      stored.current = value.trim();
      queryClient.setQueryData<Account[]>(keys.accounts, (list) =>
        list?.map((a) => (a.id === account.id ? { ...a, signature: value.trim() } : a)),
      );
      setSaved(true);
    },
    onError: (err) => toast(errorMessage(err), { tone: "danger" }),
  });
  const commit = (value = text) => {
    if (timer.current) clearTimeout(timer.current);
    timer.current = null;
    if (value.trim() !== stored.current) save.mutate(value);
  };
  const commitRef = useRef(commit);
  commitRef.current = commit;
  useEffect(() => () => commitRef.current(), []);

  return (
    <Card className="mt-6">
      <CardTitle
        title="Signatur"
        text="Steht unter jeder neuen Mail, Antwort und Weiterleitung von diesem Konto. Im Entwurf lässt sie sich anpassen."
        aside={
          <span className="flex h-6 items-center gap-1.5 text-caption font-normal text-ink-tertiary" aria-live="polite">
            {save.isPending ? "Speichert …" : saved && <><CheckIcon size={13} /> Gespeichert</>}
          </span>
        }
      />
      <textarea
        aria-label={`Signatur für ${account.name}`}
        value={text}
        maxLength={SIGNATURE_MAX}
        rows={4}
        placeholder={`Freundliche Grüsse\n${account.displayName || account.name}`}
        onChange={(e) => {
          setText(e.target.value);
          setSaved(false);
          if (timer.current) clearTimeout(timer.current);
          const value = e.target.value;
          timer.current = setTimeout(() => commitRef.current(value), 800);
        }}
        onBlur={() => commit()}
        className={cn(
          "mt-4 block min-h-28 w-full resize-y rounded-row px-3.5 py-2.5 text-body text-ink-primary outline-none focus:ring-1 focus:ring-ink-tertiary",
          fieldSurface(),
        )}
      />
    </Card>
  );
}

function EditAccount({ account }: { account: Account | undefined }) {
  const [confirm, setConfirm] = useState(false);
  const remove = useMutation({
    mutationFn: (id: number) => api.accountRemove(id),
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: keys.accounts });
      ui.set({ editing: null });
      toast("Konto entfernt");
    },
    onError: (err) => toast(errorMessage(err), { tone: "danger" }),
  });
  return (
    <>
      <SectionHeader
        title={account ? account.name : "Konto hinzufügen"}
        text={account ? account.email : "Server, Benutzername und Passwort deines Anbieters."}
        action={
          <Button variant="ghost" icon={ArrowLeftIcon} onClick={() => ui.set({ editing: null })}>
            Zurück
          </Button>
        }
      />
      <Card className="mt-6">
        <AccountForm account={account} onDone={() => ui.set({ editing: null })} onCancel={() => ui.set({ editing: null })} />
      </Card>
      {account && <SignatureCard account={account} />}
      {account && (
        <div className="mt-6 flex items-center gap-3">
          {confirm ? (
            <>
              <span className="text-body text-ink-secondary">
                Mails dieses Kontos werden aus Stoke entfernt, auf dem Server bleiben sie.
              </span>
              <Button variant="danger" onClick={() => remove.mutate(account.id)} disabled={remove.isPending}>
                Endgültig entfernen
              </Button>
              <Button variant="ghost" onClick={() => setConfirm(false)}>
                Abbrechen
              </Button>
            </>
          ) : (
            <Button variant="ghost" icon={TrashIcon} className="text-danger" onClick={() => setConfirm(true)}>
              Konto entfernen
            </Button>
          )}
        </div>
      )}
    </>
  );
}

export function AccountsSection() {
  const { data: accounts = [] } = useAccounts();
  const editing = useUi((s) => s.editing);
  const sync = useMutation({
    mutationFn: () => api.syncNow(null),
    onError: (err) => toast(errorMessage(err), { tone: "danger" }),
  });

  if (editing?.kind === "account") {
    return <EditAccount key={String(editing.id)} account={editing.id === "new" ? undefined : accounts.find((a) => a.id === editing.id)} />;
  }

  return (
    <>
      <SectionHeader
        title="Konten"
        text="Postfächer in Stoke und ihre MCP-Freigaben."
        action={
          <>
            <Button icon={ArrowClockwiseIcon} onClick={() => sync.mutate()}>
              Jetzt abrufen
            </Button>
            <Button variant="primary" icon={PlusIcon} onClick={() => ui.set({ editing: { kind: "account", id: "new" } })}>
              Konto hinzufügen
            </Button>
          </>
        }
      />
      <Card className="mt-6 px-3 py-3">
        {accounts.map((a) => (
          <AccountRow key={a.id} account={a} />
        ))}
      </Card>
      <p className="mt-4 text-small text-ink-tertiary">
        «Lesen» erlaubt MCP-Clients, Mails zu lesen und zu durchsuchen. «Sortieren» erlaubt zusätzlich Entwürfe, Verschieben und Markieren.
        Senden kannst nur du.
      </p>
    </>
  );
}
