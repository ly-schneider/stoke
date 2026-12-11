import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";
import "./styles/app.css";

if (import.meta.env.DEV) {
  // Handles for driving the UI from a headless browser during design checks.
  void Promise.all([import("./lib/store"), import("./lib/query"), import("./features/compose/openCompose")]).then(
    ([store, query, compose]) => {
      Object.assign(window, { __stoke: { ui: store.ui, queryClient: query.queryClient, openDraft: compose.openDraft } });
    },
  );
}

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <App />
  </StrictMode>,
);
