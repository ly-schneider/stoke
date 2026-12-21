import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import { renderApp } from "../../test/render";

describe("settings and contacts", () => {
  it("updates the send undo window in general settings", async () => {
    const user = userEvent.setup();
    const { mock } = renderApp();
    await screen.findAllByText("Jonas Brunner");
    await user.click(screen.getAllByRole("button", { name: "Einstellungen" })[0]);
    await user.click(await screen.findByRole("button", { name: /Allgemein/ }));
    const duration = await screen.findByRole("combobox", { name: "Senden rückgängig machen" });
    await user.selectOptions(duration, "20");
    await waitFor(() => expect(mock.state.settings.general.undoSendSeconds).toBe(20));
  });

  it("saves an account's signature on its own", async () => {
    const user = userEvent.setup();
    const { mock } = renderApp();
    await screen.findAllByText("Jonas Brunner");
    await user.click(screen.getAllByRole("button", { name: "Einstellungen" })[0]);
    await user.click((await screen.findAllByRole("button", { name: "Konten" })).at(-1)!);
    const wanderlog = mock.state.accounts.find((a) => a.name === "Wanderlog")!;
    await screen.findByText("Postfächer in Stoke und ihre MCP-Freigaben.");
    await user.click(screen.getByRole("button", { name: new RegExp(wanderlog.email) }));
    const field = await screen.findByRole("textbox", { name: "Signatur für Wanderlog" });
    expect(field).toHaveValue("");
    await user.type(field, "Gruss{Enter}Team Wanderlog");
    await user.tab();
    await waitFor(() => expect(mock.state.accounts.find((a) => a.id === wanderlog.id)?.signature).toBe("Gruss\nTeam Wanderlog"));
    expect(await screen.findByText("Gespeichert")).toBeInTheDocument();
  });

  it("shows the masked key with its hint, the validity and the model's verified pills", async () => {
    const user = userEvent.setup();
    renderApp();
    await screen.findAllByText("Jonas Brunner");
    await user.click(screen.getAllByRole("button", { name: "Einstellungen" })[0]);
    expect(await screen.findByText("sk-or-v1-••••••••••••3f9a")).toBeInTheDocument();
    expect(screen.getByText("Gültig")).toBeInTheDocument();
    expect(await screen.findByText("EU-Region")).toBeInTheDocument();
    await user.selectOptions(screen.getByLabelText("Modell"), "Gemini Flash Lite");
    await waitFor(() => expect(screen.queryByText("EU-Region")).not.toBeInTheDocument());
    expect(screen.queryByText("Keine Speicherung")).not.toBeInTheDocument();
  });

  it("creates a contact from the + form and selects it", async () => {
    const user = userEvent.setup();
    const { mock } = renderApp();
    await screen.findAllByText("Jonas Brunner");
    await user.click(screen.getAllByRole("button", { name: "Kontakte" })[0]);
    await user.click(await screen.findByRole("button", { name: "Kontakt hinzufügen" }));
    const dialog = await screen.findByRole("dialog");
    await user.type(within(dialog).getByLabelText("Name"), "Lara Imhof");
    await user.type(within(dialog).getByLabelText("E-Mail"), "lara@imhof-design.example");
    await user.click(within(dialog).getByRole("button", { name: "Hinzufügen" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(mock.state.contacts.some((c) => c.email === "lara@imhof-design.example")).toBe(true);
    expect(await screen.findByRole("heading", { level: 1, name: "Lara Imhof" })).toBeInTheDocument();
  });
});
