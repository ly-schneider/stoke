import { LockSimpleIcon } from "@phosphor-icons/react";
import { useState } from "react";
import { AccountTile } from "../../components/Avatar";
import { Modal } from "../../components/Overlay";
import { Button, Spinner } from "../../components/ui";
import { api, errorMessage, type Account } from "../../lib/api";
import { keys, queryClient, useAccounts } from "../../lib/query";
import { toast, ui, useUi } from "../../lib/store";

function Prompt({ account }: { account: Account }) {
  const [password, setPassword] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const close = () => ui.set({ passwordFor: null });
  const input = { name: account.name, email: account.email, displayName: account.displayName, imap: account.imap, smtp: account.smtp };

  const save = async () => {
    if (!password) return;
    setBusy(true);
    setError(null);
    try {
      // Test first, so a wrong password is reported here instead of as a sync error later.
      await api.accountTest(input, password);
      await api.accountUpdate(account.id, input, password);
      void queryClient.invalidateQueries({ queryKey: keys.accounts });
      toast(`Passwort für ${account.name} gespeichert`);
      close();
    } catch (err) {
      setError(errorMessage(err));
      setPassword("");
    } finally {
      setBusy(false);
    }
  };

  return (
    <Modal onClose={close} className="w-[440px] rounded-[22px] bg-raised p-6" labelledBy="password-title">
      <form
        className="flex flex-col"
        onSubmit={(e) => {
          e.preventDefault();
          void save();
        }}
      >
        <div className="flex items-center gap-3">
          <AccountTile name={account.name} size={36} />
          <div className="min-w-0">
            <h2 id="password-title" className="text-title">
              Passwort für {account.name}
            </h2>
            <p className="truncate text-small text-ink-tertiary">
              {account.email} · {account.imap.host}
            </p>
          </div>
        </div>
        <p className="mt-4 text-small text-ink-secondary">
          Der Server hat das gespeicherte Passwort abgelehnt. Gib es neu ein, Stoke legt es im macOS-Schlüsselbund ab.
        </p>
        <label className="mt-4 flex h-[42px] items-center gap-2.5 rounded-row bg-pane px-3.5 focus-within:ring-1 focus-within:ring-ink-tertiary">
          <LockSimpleIcon size={15} className="shrink-0 text-ink-tertiary" />
          <input
            type="password"
            autoFocus
            aria-label={`Passwort für ${account.name}`}
            aria-invalid={!!error}
            placeholder="Passwort"
            value={password}
            onChange={(e) => {
              setPassword(e.target.value);
              setError(null);
            }}
            className="h-full min-w-0 flex-1 bg-transparent text-body outline-none"
          />
        </label>
        {error && (
          <p role="alert" className="mt-2 text-small text-danger">
            {error}
          </p>
        )}
        <div className="mt-5 flex gap-2">
          <Button type="submit" variant="primary" disabled={!password || busy}>
            {busy && <Spinner size={14} />}
            Speichern
          </Button>
          <Button variant="ghost" onClick={close}>
            Abbrechen
          </Button>
        </div>
      </form>
    </Modal>
  );
}

export function PasswordPrompt() {
  const id = useUi((s) => s.passwordFor);
  const { data: accounts = [] } = useAccounts();
  const account = accounts.find((a) => a.id === id);
  return account ? <Prompt key={account.id} account={account} /> : null;
}
