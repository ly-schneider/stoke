import type { Id } from "../../lib/api";
import { ui } from "../../lib/store";

let visibleContacts: Id[] = [];

export function setVisibleContacts(ids: Id[]) {
  visibleContacts = ids;
}

export function handleContactsKey(e: KeyboardEvent): boolean {
  if (e.metaKey || e.ctrlKey || e.altKey) return false;
  const { contactId } = ui.get();
  const idx = contactId === null ? -1 : visibleContacts.indexOf(contactId);
  if (e.key === "j" || e.key === "ArrowDown") {
    const next = visibleContacts[Math.min(visibleContacts.length - 1, idx + 1)];
    if (next !== undefined) ui.set({ contactId: next });
    return true;
  }
  if (e.key === "k" || e.key === "ArrowUp") {
    const next = visibleContacts[Math.max(0, idx - 1)];
    if (next !== undefined) ui.set({ contactId: next });
    return true;
  }
  if (e.key === "/") {
    document.getElementById("contact-search")?.focus();
    return true;
  }
  return false;
}
