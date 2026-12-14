import { CheckCircleIcon, WarningCircleIcon } from "@phosphor-icons/react";
import { useMutation } from "@tanstack/react-query";
import { useState } from "react";
import { Button, cn, Spinner } from "../../components/ui";
import { api, errorMessage, type Account, type AccountInput, type Security, type ServerConfig } from "../../lib/api";
import { domainOf } from "../../lib/format";
import { keys, queryClient } from "../../lib/query";
import { toast } from "../../lib/store";
import { createContext, useContext } from "react";
import { fieldSurface, Select } from "./parts";

const OnPane = createContext(false);

function Field({
  label,
  value,
  onChange,
  type = "text",
  placeholder,
  className,
  autoFocus,
}: {
  label: string;
  value: string;
  onChange: (v: string) => void;
  type?: string;
  placeholder?: string;
  className?: string;
  autoFocus?: boolean;
}) {
  const onPane = useContext(OnPane);
  return (
    <label className={cn("block", className)}>
      <span className="mb-1.5 block text-caption font-normal text-ink-tertiary">{label}</span>
      <input
        type={type}
        value={value}
        placeholder={placeholder}
        autoFocus={autoFocus}
        onChange={(e) => onChange(e.target.value)}
        className={cn(
          "h-[42px] w-full rounded-row px-3.5 text-body text-ink-primary outline-none focus:ring-1 focus:ring-ink-tertiary",
          fieldSurface(onPane),
        )}
      />
    </label>
  );
}

function ServerFields({ title, value, onChange }: { title: string; value: ServerConfig; onChange: (v: ServerConfig) => void }) {
  const onPane = useContext(OnPane);
  return (
    <fieldset>
      <legend className="mb-2 text-heading">{title}</legend>
      <div className="grid grid-cols-[1fr_96px_130px] gap-2.5">
        <Field label="Server" value={value.host} onChange={(host) => onChange({ ...value, host })} placeholder="mail.beispiel.ch" />
        <Field label="Port" value={String(value.port)} onChange={(p) => onChange({ ...value, port: Number(p.replace(/\D/g, "")) || 0 })} />
        <label className="block">
          <span className="mb-1.5 block text-caption font-normal text-ink-tertiary">Verschlüsselung</span>
          <Select
            onPane={onPane}
            aria-label={`${title} Verschlüsselung`}
            value={value.security}
            onChange={(e) => onChange({ ...value, security: e.target.value as Security })}
          >
            <option value="tls">TLS</option>
            <option value="starttls">STARTTLS</option>
            <option value="none">Keine</option>
          </Select>
        </label>
      </div>
      <Field className="mt-2.5" label="Benutzername" value={value.username} onChange={(username) => onChange({ ...value, username })} />
    </fieldset>
  );
}

const emptyServer = (port: number): ServerConfig => ({ host: "", port, security: "tls", username: "" });

/** Add or edit an account. Used in settings and in the first-run manual setup. */
export function AccountForm({
  account,
  onDone,
  onCancel,
  onPane = false,
}: {
  account?: Account;
  onDone: (a: Account) => void;
  onCancel?: () => void;
  /** Set when the form sits directly on a pane instead of a raised card. */
  onPane?: boolean;
}) {
  const [input, setInput] = useState<AccountInput>(
    account
      ? { name: account.name, email: account.email, displayName: account.displayName, imap: account.imap, smtp: account.smtp }
      : { name: "", email: "", displayName: "", imap: emptyServer(993), smtp: emptyServer(465) },
  );
  const [password, setPassword] = useState("");
  const [test, setTest] = useState<{ ok: boolean; message: string } | null>(null);

  const setEmail = (email: string) => {
    setInput((cur) => {
      const domain = domainOf(email);
      const guess = !account && domain;
      return {
        ...cur,
        email,
        name: cur.name || "",
        imap:
          guess && (!cur.imap.host || cur.imap.host.startsWith("imap."))
            ? { ...cur.imap, host: `imap.${domain}`, username: email }
            : { ...cur.imap, username: cur.imap.username || email },
        smtp:
          guess && (!cur.smtp.host || cur.smtp.host.startsWith("smtp."))
            ? { ...cur.smtp, host: `smtp.${domain}`, username: email }
            : { ...cur.smtp, username: cur.smtp.username || email },
      };
    });
  };

  const pw = account && !password ? null : password;
  const testRun = useMutation({
    // An existing account is tested with its stored password unless a new one is typed.
    mutationFn: () => api.accountTest(input, pw),
    onSuccess: () => setTest({ ok: true, message: "Verbindung steht" }),
    onError: (err) => setTest({ ok: false, message: errorMessage(err) }),
  });
  const saveRun = useMutation({
    mutationFn: () =>
      account
        ? api.accountUpdate(account.id, input, pw)
        : api.accountAdd({ ...input, name: input.name.trim() || domainOf(input.email) }, password),
    onSuccess: (saved) => {
      void queryClient.invalidateQueries({ queryKey: keys.accounts });
      void queryClient.invalidateQueries({ queryKey: keys.folders });
      toast(account ? "Konto gespeichert" : `${saved.name} hinzugefügt`);
      onDone(saved);
    },
    onError: (err) => setTest({ ok: false, message: errorMessage(err) }),
  });

  return (
    <OnPane.Provider value={onPane}>
      <form
        className="flex flex-col gap-6"
        onSubmit={(e) => {
          e.preventDefault();
          saveRun.mutate();
        }}
      >
        <div className="grid grid-cols-2 gap-2.5">
          <Field
            label="E-Mail-Adresse"
            value={input.email}
            onChange={setEmail}
            type="email"
            placeholder="du@beispiel.example"
            autoFocus={!account}
          />
          <Field
            label={account ? "Passwort (leer lassen, um es zu behalten)" : "Passwort"}
            value={password}
            onChange={setPassword}
            type="password"
          />
          <Field
            label="Name des Kontos"
            value={input.name}
            onChange={(name) => setInput({ ...input, name })}
            placeholder="z. B. Atelier Nord"
          />
          <Field
            label="Dein Name beim Senden"
            value={input.displayName}
            onChange={(displayName) => setInput({ ...input, displayName })}
            placeholder="Vorname Nachname"
          />
        </div>
        <ServerFields title="Eingang (IMAP)" value={input.imap} onChange={(imap) => setInput({ ...input, imap })} />
        <ServerFields title="Ausgang (SMTP)" value={input.smtp} onChange={(smtp) => setInput({ ...input, smtp })} />
        <div className="flex items-center gap-2">
          <Button type="submit" variant="primary" disabled={saveRun.isPending}>
            {saveRun.isPending && <Spinner size={14} />}
            {account ? "Speichern" : "Konto hinzufügen"}
          </Button>
          <Button
            disabled={testRun.isPending}
            onClick={() => {
              setTest(null);
              testRun.mutate();
            }}
          >
            {testRun.isPending && <Spinner size={14} />}
            Verbindung testen
          </Button>
          {onCancel && (
            <Button variant="ghost" onClick={onCancel}>
              Abbrechen
            </Button>
          )}
          {test && (
            <span className={cn("ml-2 flex items-center gap-1.5 text-small", test.ok ? "text-ok" : "text-danger")} role="status">
              {test.ok ? <CheckCircleIcon size={16} /> : <WarningCircleIcon size={16} />}
              {test.message}
            </span>
          )}
        </div>
      </form>
    </OnPane.Provider>
  );
}
