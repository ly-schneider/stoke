import {
  AddressBookIcon,
  CaretRightIcon,
  CheckIcon,
  CopyIcon,
  DotsThreeIcon,
  MagnifyingGlassIcon,
  NotePencilIcon,
  PencilSimpleIcon,
  PlusIcon,
  ProhibitIcon,
  WarningCircleIcon,
  XIcon,
} from "@phosphor-icons/react";
import { useMutation } from "@tanstack/react-query";
import { useVirtualizer } from "@tanstack/react-virtual";
import { useEffect, useMemo, useRef, useState } from "react";
import { SenderAvatar } from "../../components/Avatar";
import { useContextMenu } from "../../components/ContextMenu";
import { Menu, MenuItem } from "../../components/Menu";
import { Modal } from "../../components/Overlay";
import { Button, cn, Dot, EmptyState, IconButton, LoadError, Tabs, Toggle } from "../../components/ui";
import { api, errorMessage, type Contact, type ContactDetail, type ContactFilter, type ContactPatch, type Rule } from "../../lib/api";
import { domainOf, formatCount, listDate, monthYear } from "../../lib/format";
import { keys, queryClient, useAccounts, useContact, useContacts, useFolders, useRules } from "../../lib/query";
import { openSettings, openView, toast, ui, useUi } from "../../lib/store";
import { openNewCompose } from "../compose/openCompose";
import { describeRule } from "../settings/rules";
import { setVisibleContacts } from "./hotkeys";

function sortKey(c: Contact) {
  if (c.kind === "company") return c.name;
  const parts = c.name.trim().split(/\s+/);
  return parts[parts.length - 1];
}

function letterOf(c: Contact) {
  const ch = sortKey(c).charAt(0).toLocaleUpperCase("de-CH");
  const plain = ch.normalize("NFD").replace(/\p{Diacritic}/gu, "");
  return /[A-Z]/.test(plain) ? plain : "#";
}

function subline(c: Contact) {
  if (c.kind === "company") return c.logoDomain ?? domainOf(c.email);
  return c.company ?? c.email;
}

type Item = { kind: "letter"; letter: string; first: boolean } | { kind: "contact"; contact: Contact };

export { handleContactsKey } from "./hotkeys";

function ContactList({ width }: { width: number }) {
  const openContext = useContextMenu();
  const filter = useUi((s) => s.contactFilter);
  const query = useUi((s) => s.contactQuery);
  const selected = useUi((s) => s.contactId);
  const { data: contacts, isPending, isError, error, refetch } = useContacts(filter, query);
  const { data: blocked } = useContacts("blocked", "");
  const { data: all } = useContacts("all", "");
  const [searching, setSearching] = useState(query.length > 0);
  const [creating, setCreating] = useState(false);

  const items = useMemo(() => {
    const out: Item[] = [];
    let last = "";
    for (const c of contacts ?? []) {
      const letter = letterOf(c);
      if (letter !== last) {
        out.push({ kind: "letter", letter, first: out.length === 0 });
        last = letter;
      }
      out.push({ kind: "contact", contact: c });
    }
    return out;
  }, [contacts]);

  useEffect(() => {
    setVisibleContacts((contacts ?? []).map((c) => c.id));
    if (selected === null && contacts?.length) ui.set({ contactId: contacts[0].id });
  }, [contacts, selected]);

  const scrollRef = useRef<HTMLDivElement>(null);
  const virtualizer = useVirtualizer({
    count: items.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: (i) => (items[i].kind === "letter" ? (items[i].first ? 46 : 34) : 61),
    overscan: 10,
    getItemKey: (i) => {
      const it = items[i];
      return it.kind === "letter" ? `l-${it.letter}` : it.contact.id;
    },
  });

  useEffect(() => {
    const idx = items.findIndex((it) => it.kind === "contact" && it.contact.id === selected);
    if (idx >= 0) virtualizer.scrollToIndex(idx, { align: "auto" });
  }, [selected, items, virtualizer]);

  // Typing a letter anywhere on the screen starts a search.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.metaKey || e.ctrlKey || e.altKey || e.key.length !== 1 || /[jkn/]/i.test(e.key)) return;
      const t = e.target as HTMLElement;
      if (t.isContentEditable || ["INPUT", "TEXTAREA"].includes(t.tagName) || ui.get().compose || ui.get().paletteOpen) return;
      setSearching(true);
      ui.set({ contactQuery: ui.get().contactQuery + e.key });
      setTimeout(() => document.getElementById("contact-search")?.focus(), 0);
      e.preventDefault();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  return (
    <section id="contact-list-pane" style={{ width }} className="flex shrink-0 flex-col overflow-hidden rounded-pane bg-pane" aria-label="Kontakte">
      <header data-tauri-drag-region className="flex h-[56px] shrink-0 items-center justify-between pt-5 pr-3.5 pl-5">
        <h1 data-tauri-drag-region className="flex items-baseline gap-2.5 text-display-m">
          Kontakte
          {all && <span className="text-ink-tertiary tabular">{formatCount(all.length)}</span>}
        </h1>
        <IconButton icon={PlusIcon} label="Kontakt hinzufügen" onClick={() => setCreating(true)} />
      </header>
      {searching ? (
        <div className="mx-2 mt-3 flex h-[30px] shrink-0 items-center gap-2 rounded-pill bg-raised pr-1 pl-3">
          <MagnifyingGlassIcon size={14} className="text-ink-tertiary" />
          <input
            id="contact-search"
            autoFocus
            aria-label="Kontakte durchsuchen"
            placeholder="Name, Adresse oder Firma"
            value={query}
            onChange={(e) => ui.set({ contactQuery: e.target.value, contactId: null })}
            onKeyDown={(e) => {
              if (e.key === "Escape") {
                e.preventDefault();
                ui.set({ contactQuery: "", contactId: null });
                setSearching(false);
              } else if (e.key === "ArrowDown" || e.key === "Enter") {
                e.preventDefault();
                (e.target as HTMLInputElement).blur();
              }
            }}
            className="h-full min-w-0 flex-1 bg-transparent text-small outline-none"
          />
          <IconButton
            icon={XIcon}
            label="Suche schliessen"
            variant="ghost"
            size={24}
            iconSize={12}
            onClick={() => {
              ui.set({ contactQuery: "", contactId: null });
              setSearching(false);
            }}
          />
        </div>
      ) : (
        <Tabs<ContactFilter>
          className="mt-3 shrink-0 pl-3"
          value={filter}
          onChange={(f) => ui.set({ contactFilter: f, contactId: null })}
          items={[
            { value: "all", label: "Alle" },
            { value: "people", label: "Personen" },
            { value: "companies", label: "Firmen" },
            { value: "blocked", label: "Blockiert", count: blocked?.length },
          ]}
        />
      )}
      <div ref={scrollRef} role="listbox" aria-label="Kontaktliste" className="min-h-0 flex-1 overflow-y-auto px-2 pb-2">
        {isPending ? null : isError && !contacts ? (
          <LoadError className="px-3" what="Die Kontaktliste" error={error} onRetry={() => void refetch()} />
        ) : items.length === 0 ? (
          <EmptyState icon={AddressBookIcon} title={query ? "Niemand gefunden" : "Keine Kontakte"}>
            {query ? `Kein Kontakt passt zu «${query}».` : null}
          </EmptyState>
        ) : (
          <div className="relative w-full" style={{ height: virtualizer.getTotalSize() }}>
            {virtualizer.getVirtualItems().map((vi) => {
              const it = items[vi.index];
              return (
                <div
                  key={vi.key}
                  data-index={vi.index}
                  ref={virtualizer.measureElement}
                  className="absolute top-0 left-0 w-full"
                  style={{ transform: `translateY(${vi.start}px)` }}
                >
                  {it.kind === "letter" ? (
                    <div className={cn("pb-[7px] pl-3 text-caption font-normal text-ink-tertiary", it.first ? "pt-[23px]" : "pt-[11px]")}>
                      {it.letter}
                    </div>
                  ) : (
                    <div className="pb-0.5">
                      <button
                        type="button"
                        role="option"
                        aria-selected={it.contact.id === selected}
                        onClick={() => ui.set({ contactId: it.contact.id })}
                        onContextMenu={(event) => openContext(event, [[
                          { label: "Kontakt öffnen", icon: AddressBookIcon, run: () => ui.set({ contactId: it.contact.id }) },
                          { label: "Nachricht schreiben", icon: NotePencilIcon, run: () => void openNewCompose({ to: [{ name: it.contact.name, email: it.contact.email }] }) },
                          { label: "Adresse kopieren", icon: CopyIcon, run: () => void navigator.clipboard?.writeText(it.contact.email).then(() => toast("Adresse kopiert")).catch((err) => toast(errorMessage(err), { tone: "danger" })) },
                        ]])}
                        className={cn(
                          "flex h-[59px] w-full items-center gap-3 rounded-row px-3 text-left transition-colors",
                          it.contact.id === selected ? "bg-raised" : "hover:bg-raised/45",
                        )}
                      >
                        <SenderAvatar name={it.contact.name} email={it.contact.email} logoDomain={it.contact.logoDomain} />
                        <span className="flex min-w-0 flex-1 flex-col gap-px">
                          <span className={cn("truncate text-body text-ink-primary", it.contact.id === selected && "font-medium")}>
                            {it.contact.name}
                          </span>
                          <span className="truncate text-small text-ink-tertiary">{subline(it.contact)}</span>
                        </span>
                        {it.contact.blocked ? (
                          <ProhibitIcon size={15} className="mr-1 shrink-0 text-ink-tertiary" aria-label="Blockiert" />
                        ) : (
                          it.contact.important && <Dot tone="ember" />
                        )}
                      </button>
                    </div>
                  )}
                </div>
              );
            })}
          </div>
        )}
      </div>
      {creating && <CreateContact onClose={() => setCreating(false)} />}
    </section>
  );
}

function CreateContact({ onClose }: { onClose: () => void }) {
  const [name, setName] = useState("");
  const [email, setEmail] = useState("");
  const [company, setCompany] = useState("");
  const [phone, setPhone] = useState("");
  const create = useMutation({
    mutationFn: () =>
      api.contactCreate({ name: name.trim(), email: email.trim(), company: company.trim() || null, phone: phone.trim() || null }),
    onSuccess: (c) => {
      void queryClient.invalidateQueries({ queryKey: ["contacts"] });
      ui.set({ contactId: c.id, contactFilter: "all", contactQuery: "" });
      toast(`${c.name} hinzugefügt`);
      onClose();
    },
    onError: (err) => toast(errorMessage(err), { tone: "danger" }),
  });
  const field = (
    label: string,
    value: string,
    set: (v: string) => void,
    opts: { type?: string; placeholder?: string; autoFocus?: boolean } = {},
  ) => (
    <label className="block">
      <span className="mb-1.5 block text-caption font-normal text-ink-tertiary">{label}</span>
      <input
        type={opts.type ?? "text"}
        value={value}
        autoFocus={opts.autoFocus}
        placeholder={opts.placeholder}
        onChange={(e) => set(e.target.value)}
        className="h-[42px] w-full rounded-row bg-pane px-3.5 text-body text-ink-primary outline-none focus:ring-1 focus:ring-ink-tertiary"
      />
    </label>
  );
  return (
    <Modal onClose={onClose} className="w-[440px] rounded-[22px] bg-raised p-6" labelledBy="create-contact-title">
      <form
        className="flex flex-col gap-3"
        onSubmit={(e) => {
          e.preventDefault();
          create.mutate();
        }}
      >
        <h2 id="create-contact-title" className="mb-2 text-title">
          Neuer Kontakt
        </h2>
        {field("Name", name, setName, { autoFocus: true, placeholder: "Vorname Nachname" })}
        {field("E-Mail", email, setEmail, { type: "email", placeholder: "name@beispiel.example" })}
        <div className="grid grid-cols-2 gap-3">
          {field("Firma", company, setCompany)}
          {field("Telefon", phone, setPhone)}
        </div>
        <div className="mt-3 flex gap-2">
          <Button type="submit" variant="primary" disabled={!email.trim() || create.isPending}>
            Hinzufügen
          </Button>
          <Button variant="ghost" onClick={onClose}>
            Abbrechen
          </Button>
        </div>
      </form>
    </Modal>
  );
}

function SwitchRow({ title, text, checked, onChange }: { title: string; text: string; checked: boolean; onChange: (v: boolean) => void }) {
  return (
    <div className="flex h-[61px] items-center gap-4 px-5">
      <div className="min-w-0 flex-1">
        <div className="text-body text-ink-primary">{title}</div>
        <div className="truncate text-small text-ink-tertiary">{text}</div>
      </div>
      <Toggle label={title} checked={checked} onChange={onChange} />
    </div>
  );
}

function EditForm({ contact, onDone }: { contact: ContactDetail; onDone: () => void }) {
  const [name, setName] = useState(contact.name);
  const [company, setCompany] = useState(contact.company ?? "");
  const [phone, setPhone] = useState(contact.phone ?? "");
  const save = useMutation({
    mutationFn: () =>
      api.contactUpdate(contact.id, { name: name.trim() || contact.name, company: company.trim() || null, phone: phone.trim() || null }),
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: ["contacts"] });
      void queryClient.invalidateQueries({ queryKey: keys.contact(contact.id) });
      onDone();
    },
    onError: (err) => toast(errorMessage(err), { tone: "danger" }),
  });
  const field = (label: string, value: string, set: (v: string) => void, placeholder = "") => (
    <label className="flex h-[42px] items-center">
      <span className="w-[132px] shrink-0 text-body text-ink-tertiary">{label}</span>
      <input
        value={value}
        placeholder={placeholder}
        onChange={(e) => set(e.target.value)}
        className="h-9 flex-1 rounded-control bg-pane px-3 text-body outline-none focus:ring-1 focus:ring-ink-tertiary"
      />
    </label>
  );
  return (
    <form
      className="rounded-card bg-raised px-5 py-3"
      onSubmit={(e) => {
        e.preventDefault();
        save.mutate();
      }}
      onKeyDown={(e) => {
        if (e.key === "Escape") {
          e.preventDefault();
          onDone();
        }
      }}
    >
      {field("Name", name, setName)}
      {field("Firma", company, setCompany, "Keine")}
      {field("Telefon", phone, setPhone, "Keine")}
      <div className="mt-3 flex gap-2">
        <Button type="submit" variant="primary" icon={CheckIcon} disabled={save.isPending}>
          Speichern
        </Button>
        <Button variant="ghost" onClick={onDone}>
          Abbrechen
        </Button>
      </div>
    </form>
  );
}

function RuleRow({ rule }: { rule: Rule }) {
  const { data: folders = [] } = useFolders();
  return (
    <button
      type="button"
      onClick={() => openSettings("rules", { kind: "rule", id: rule.id })}
      className="flex h-[61px] w-full items-center gap-4 px-5 text-left hover:bg-hover/40"
    >
      <div className="min-w-0 flex-1">
        <div className="text-body text-ink-primary">Regel</div>
        <div className="truncate text-small text-ink-tertiary">{describeRule(rule, folders, true)}</div>
      </div>
      <CaretRightIcon size={14} className="text-ink-tertiary" />
    </button>
  );
}

function Detail({ id }: { id: number }) {
  const { data: c, isPending, isError, error, refetch } = useContact(id);
  const { data: accounts = [] } = useAccounts();
  const { data: rules = [] } = useRules();
  const [editing, setEditing] = useState(false);

  const update = useMutation({
    mutationFn: (patch: ContactPatch) => api.contactUpdate(id, patch),
    onMutate: (patch) => {
      queryClient.setQueryData<ContactDetail>(keys.contact(id), (old) => (old ? { ...old, ...patch } : old));
    },
    onSuccess: (_c, patch) => {
      void queryClient.invalidateQueries({ queryKey: ["contacts"] });
      if (patch.blocked !== undefined) toast(patch.blocked ? "Blockiert. Neue Mails landen im Papierkorb." : "Nicht mehr blockiert");
      if (patch.spam) toast("Als Spam gemeldet");
    },
    onError: (err) => {
      toast(errorMessage(err), { tone: "danger" });
      void queryClient.invalidateQueries({ queryKey: keys.contact(id) });
    },
  });

  if (isError && !c)
    return (
      <>
        <DetailToolbar contact={undefined} onEdit={() => undefined} />
        <LoadError className="px-14" what="Dieser Kontakt" error={error} onRetry={() => void refetch()} />
      </>
    );
  if (isPending || !c) return <DetailToolbar contact={undefined} onEdit={() => undefined} />;
  const writesTo = c.accountIds
    .map((aid) => accounts.find((a) => a.id === aid)?.name)
    .filter(Boolean)
    .join(", ");
  const subParts = [
    c.kind === "company" ? domainOf(c.email) : c.company,
    c.firstSeen ? `Kontakt seit ${monthYear(c.firstSeen)}` : null,
  ].filter(Boolean);
  const contactRules = rules.filter((r) => c.ruleIds.includes(r.id));

  return (
    <>
      <DetailToolbar contact={c} onEdit={() => setEditing(true)} />
      <div className="min-h-0 flex-1 overflow-y-auto">
        <div className="mx-auto w-full max-w-[764px] px-14 pb-10">
          <div className="flex items-center gap-5">
            {c.logoDomain ? (
              <SenderAvatar name={c.name} email={c.email} logoDomain={c.logoDomain} size={72} className="rounded-[18px]!" />
            ) : (
              <SenderAvatar name={c.name} email={c.email} logoDomain={null} size={72} />
            )}
            <div className="min-w-0 flex-1 select-text">
              <h1 className="truncate text-display-l">{c.name}</h1>
              <div className="mt-1.5 truncate text-body text-ink-tertiary">{subParts.join(" · ")}</div>
            </div>
            <div className="shrink-0 text-right">
              <div className="text-display-l">{formatCount(c.messageCount)}</div>
              <div className="mt-0.5 text-caption text-ink-tertiary">{c.messageCount === 1 ? "Nachricht" : "Nachrichten"}</div>
            </div>
          </div>

          <div className="mt-7 flex gap-2">
            <Button variant="primary" icon={NotePencilIcon} onClick={() => void openNewCompose({ to: [{ name: c.name, email: c.email }] })}>
              Nachricht
            </Button>
            <Button icon={ProhibitIcon} onClick={() => update.mutate({ blocked: !c.blocked })}>
              {c.blocked ? "Nicht mehr blockieren" : "Blockieren"}
            </Button>
            <Button icon={WarningCircleIcon} disabled={c.spam} onClick={() => update.mutate({ spam: true, blocked: true })}>
              {c.spam ? "Als Spam gemeldet" : "Als Spam melden"}
            </Button>
          </div>

          <div className="mt-7">
            {editing ? (
              <EditForm contact={c} onDone={() => setEditing(false)} />
            ) : (
              <dl className="rounded-card bg-raised px-5 py-3 select-text">
                {[
                  ["E-Mail", c.email],
                  ["Telefon", c.phone],
                  ["Firma", c.kind === "person" ? c.company : null],
                  ["Schreibt an", writesTo],
                ]
                  .filter(([label, v]) => v || label === "Telefon")
                  .filter(([label]) => label !== "Firma")
                  .map(([label, v]) => (
                    <div key={label} className="flex h-[34px] items-center">
                      <dt className="w-[132px] shrink-0 text-body text-ink-tertiary">{label}</dt>
                      <dd className={cn("truncate text-body", v ? "text-ink-primary" : "text-ink-tertiary")}>{v || "Keine Angabe"}</dd>
                    </div>
                  ))}
              </dl>
            )}
          </div>

          <h2 className="mt-[29px] mb-1.5 text-heading">Für diesen Absender</h2>
          <div className="overflow-hidden rounded-card bg-raised py-1.5">
            <SwitchRow
              title="Als wichtig behandeln"
              text="Erscheint unter Wichtig und löst eine Mitteilung aus."
              checked={c.important}
              onChange={(v) => update.mutate({ important: v })}
            />
            <SwitchRow
              title="Bilder immer laden"
              text="Tracker bleiben trotzdem blockiert."
              checked={c.trustImages}
              onChange={(v) => update.mutate({ trustImages: v })}
            />
            <SwitchRow
              title="Blockieren"
              text="Neue Mails landen direkt im Papierkorb."
              checked={c.blocked}
              onChange={(v) => update.mutate({ blocked: v })}
            />
            {contactRules.map((r) => (
              <RuleRow key={r.id} rule={r} />
            ))}
          </div>

          {c.recent.length > 0 && (
            <>
              <h2 className="mt-7 mb-1.5 text-heading">Letzte Nachrichten</h2>
              <div>
                {c.recent.map((t) => (
                  <button
                    key={t.id}
                    type="button"
                    onClick={() => {
                      openView({ kind: "unified", role: "inbox" });
                      ui.set({ openThreadId: t.id });
                    }}
                    className="-mx-2 flex h-9 w-[calc(100%+16px)] items-center gap-4 rounded-control px-2 text-left hover:bg-raised"
                  >
                    <span className="min-w-0 flex-1 truncate text-body text-ink-secondary">{t.subject}</span>
                    <span className="w-28 shrink-0 truncate text-right text-caption text-ink-tertiary">
                      {accounts.find((a) => a.id === t.accountId)?.name}
                    </span>
                    <span className="w-[61px] shrink-0 text-right text-caption text-ink-tertiary">{listDate(t.date)}</span>
                  </button>
                ))}
              </div>
            </>
          )}
        </div>
      </div>
    </>
  );
}

function DetailToolbar({ contact, onEdit }: { contact: ContactDetail | undefined; onEdit: () => void }) {
  return (
    <div data-tauri-drag-region className="flex h-[62px] shrink-0 items-start justify-end gap-1.5 px-3.5 pt-3.5">
      {contact && (
        <>
          <IconButton icon={PencilSimpleIcon} label="Bearbeiten" onClick={onEdit} />
          <Menu align="end" width={240} trigger={(p) => <IconButton icon={DotsThreeIcon} label="Mehr" {...p} />}>
            <MenuItem onSelect={() => void navigator.clipboard?.writeText(contact.email).then(() => toast("Adresse kopiert"))}>
              Adresse kopieren
            </MenuItem>
            <MenuItem onSelect={() => ui.set({ paletteOpen: true })}>Mails suchen</MenuItem>
            {contact.spam && (
              <MenuItem
                onSelect={() =>
                  void api
                    .contactUpdate(contact.id, { spam: false, blocked: false })
                    .then(() => queryClient.invalidateQueries({ queryKey: keys.contact(contact.id) }))
                }
              >
                Kein Spam
              </MenuItem>
            )}
          </Menu>
        </>
      )}
    </div>
  );
}

function DetailPane() {
  const id = useUi((s) => s.contactId);
  return (
    <section className="relative flex min-w-0 flex-1 flex-col overflow-hidden rounded-pane bg-pane" aria-label="Kontakt">
      {id === null ? (
        <>
          <DetailToolbar contact={undefined} onEdit={() => undefined} />
          <EmptyState icon={AddressBookIcon} title="Kein Kontakt gewählt" />
        </>
      ) : (
        <Detail key={id} id={id} />
      )}
    </section>
  );
}

export function ContactsScreen({ listWidth, divider }: { listWidth: number; divider: React.ReactNode }) {
  return (
    <>
      <ContactList width={listWidth} />
      {divider}
      <DetailPane />
    </>
  );
}
