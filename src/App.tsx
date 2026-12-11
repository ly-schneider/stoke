import { IconContext } from "@phosphor-icons/react";
import { QueryClientProvider, type QueryClient } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { Toasts } from "./components/Overlay";
import { FirstRun } from "./features/onboarding/FirstRun";
import { Shell } from "./features/shell/Shell";
import { onOpFailed, queryClient as defaultClient, useAccounts, useBackendEvents } from "./lib/query";
import { toast } from "./lib/store";

onOpFailed((message) => toast(message, { tone: "danger" }));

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
        <FirstRun onDone={() => setOnboarding(false)} />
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
