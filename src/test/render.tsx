import { render } from "@testing-library/react";
import { App } from "../App";
import { setApiAdapter } from "../lib/api";
import { createMockApi, type MockApi, type MockOptions } from "../lib/api/mock";
import { queryClient } from "../lib/query";
import { ui } from "../lib/store";

/**
 * Renders the whole app on a fresh mock backend with a clean cache and UI state.
 * `setup` runs before the first render, so it can shape what the first queries see.
 */
export function renderApp(options: MockOptions = {}, setup?: (mock: MockApi) => void) {
  const mock = createMockApi({ latency: 0, ...options });
  setup?.(mock);
  setApiAdapter(mock);
  queryClient.clear();
  ui.reset();
  const view = render(<App />);
  return { mock, ...view };
}
