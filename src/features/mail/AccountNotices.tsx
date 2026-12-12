import { CloudSlashIcon } from "@phosphor-icons/react";
import { Button, Dot, Spinner } from "../../components/ui";
import type { Account } from "../../lib/api";
import { formatCount } from "../../lib/format";
import { openSettings, ui } from "../../lib/store";

/** First sync: the account has never finished a sync and is syncing now. */
export function isFirstSync(a: Account) {
  return a.lastSyncAt === null && a.state.kind === "syncing";
}

function Notice({ children, action }: { children: React.ReactNode; action?: React.ReactNode }) {
  return (
    <div className="flex min-h-11 items-center gap-2.5 rounded-row bg-raised py-2 pr-1.5 pl-3 text-small">
      <div className="flex min-w-0 flex-1 items-center gap-2.5">{children}</div>
      {action}
    </div>
  );
}

/**
 * Account problems that concern the mail on screen. A missing password and a
 * server error need the user (ember dot, direct action); offline only informs.
 */
export function AccountNotices({ accounts }: { accounts: Account[] }) {
  const needsYou = accounts.filter((a) => a.state.kind === "needsPassword" || a.state.kind === "error");
  const offline = accounts.filter((a) => a.state.kind === "offline");
  if (needsYou.length === 0 && offline.length === 0) return null;
  return (
    <div className="mx-2 mt-3 flex shrink-0 flex-col gap-1" role="status" aria-label="Kontostatus">
      {needsYou.map((a) =>
        a.state.kind === "needsPassword" ? (
          <Notice
            key={a.id}
            action={
              <Button size="sm" variant="soft" onClick={() => ui.set({ passwordFor: a.id })}>
                Passwort eingeben
              </Button>
            }
          >
            <Dot tone="ember" />
            <span className="min-w-0">
              <span className="font-medium">{a.name}</span> <span className="text-ink-secondary">braucht das Passwort neu.</span>
            </span>
          </Notice>
        ) : (
          <Notice
            key={a.id}
            action={
              <Button size="sm" variant="soft" onClick={() => openSettings("accounts", { kind: "account", id: a.id })}>
                Prüfen
              </Button>
            }
          >
            <Dot tone="ember" />
            <span className="min-w-0" title={a.state.kind === "error" ? a.state.message : undefined}>
              <span className="font-medium">{a.name}</span>{" "}
              <span className="text-ink-secondary">{a.state.kind === "error" ? a.state.message : ""}</span>
            </span>
          </Notice>
        ),
      )}
      {offline.length > 0 && (
        <Notice>
          <CloudSlashIcon size={15} className="shrink-0 text-ink-tertiary" />
          <span className="text-ink-secondary">
            {offline.length === accounts.length
              ? "Keine Verbindung. Änderungen gehen raus, sobald du wieder online bist."
              : `${offline.map((a) => a.name).join(", ")} ${offline.length === 1 ? "ist" : "sind"} offline. Änderungen gehen später raus.`}
          </span>
        </Notice>
      )}
    </div>
  );
}

/** The list of a fresh database while the first sync brings in mail. */
export function FirstSyncState({ accounts }: { accounts: Account[] }) {
  const syncing = accounts.filter(isFirstSync);
  let done = 0;
  let total = 0;
  for (const a of syncing) {
    if (a.state.kind === "syncing") {
      done += a.state.done;
      total += a.state.total;
    }
  }
  return (
    <div className="flex h-full flex-col items-center justify-center gap-3 px-10 text-center" role="status">
      <Spinner size={18} />
      <div className="text-heading text-ink-secondary">Deine Mails werden geladen</div>
      <div className="max-w-72 text-small text-ink-tertiary">
        {total > 0
          ? `${formatCount(done)} von ${formatCount(total)} Nachrichten. Neue erscheinen hier, sobald sie da sind.`
          : `Verbindung zu ${syncing.map((a) => a.name).join(", ")} wird aufgebaut.`}
      </div>
    </div>
  );
}
