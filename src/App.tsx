import { IconContext } from "@phosphor-icons/react";
import { QueryClientProvider, type QueryClient } from "@tanstack/react-query";
import { lazy, Suspense, useEffect, useState } from "react";
import { Toasts } from "./components/Overlay";
import { Shell } from "./features/shell/Shell";
import type { Account } from "./lib/api";
import { keys, onOpFailed, queryClient as defaultClient, useAccounts, useBackendEvents } from "./lib/query";
import { dismissUndoToasts, toast } from "./lib/store";

const FirstRun = lazy(() => import("./features/onboarding/FirstRun").then((module) => ({ default: module.FirstRun })));

// The change was rolled back locally: an undo offered for it no longer applies.
onOpFailed((message, accountId) => {
  dismissUndoToasts();
  const account = defaultClient.getQueryData<Account[]>(keys.accounts)?.find((a) => a.id === accountId);
  toast(account ? `${account.name}: ${message}` : message, { tone: "danger" });
});

function Root() {
  useBackendEvents();
  const accounts = useAccounts();
  // Decided once at start: a fresh install stays in onboarding until the user
  // leaves it, even after the first account is connected.
  const [onboarding, setOnboarding] = useState<boolean | null>(null);

  useEffect(() => {
    if (accounts.data && onboarding === null) setOnboarding(accounts.data.length === 0);
  }, [accounts.data, onboarding]);

  if (accounts.isError) {
    return (
      <div data-tauri-drag-region className="flex h-full items-center justify-center bg-window text-small text-ink-tertiary">
        Stoke konnte die Konten nicht laden: {accounts.error.message}
      </div>
    );
  }
  if (!accounts.data || onboarding === null) return <div data-tauri-drag-region className="h-full bg-window" />;
  if (onboarding || accounts.data.length === 0) {
    return (
      <>
        <Suspense fallback={<div data-tauri-drag-region className="h-full bg-window" />}>
          <FirstRun onDone={() => setOnboarding(false)} />
        </Suspense>
        <Toasts />
      </>
    );
  }
  return <Shell />;
}

export function App({ client = defaultClient }: { client?: QueryClient }) {
  return (
    <QueryClientProvider client={client}>
      <IconContext.Provider value={{ size: 17, weight: "regular" }}>
        <Root />
      </IconContext.Provider>
    </QueryClientProvider>
  );
}
