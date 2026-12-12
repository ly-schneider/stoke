import { ArrowLeftIcon, PlusIcon, TrashIcon, XIcon } from "@phosphor-icons/react";
import { useMutation } from "@tanstack/react-query";
import { useState } from "react";
import { Button, IconButton, LoadError, Toggle } from "../../components/ui";
import {
  api,
  errorMessage,
  type Category,
  type Folder,
  type Rule,
  type RuleAction,
  type RuleCondition,
  type RuleField,
  type RuleInput,
} from "../../lib/api";
import { folderLabel } from "../../lib/mailActions";
import { keys, queryClient, useAccounts, useFolders, useRules } from "../../lib/query";
import { toast, ui, useUi } from "../../lib/store";
import { Card, SectionHeader, Select } from "./parts";
import { CATEGORY_NAMES, describeRule, FIELD_LABELS, OP_LABELS, opsFor } from "./rules";

const ACTION_LABELS: Record<RuleAction["kind"], string> = {
  move: "In Ordner verschieben",
  archive: "Archivieren",
  trash: "In den Papierkorb",
  spam: "Als Spam markieren",
  markRead: "Als gelesen markieren",
  star: "Markieren",
  setImportant: "Wichtigkeit setzen",
  setCategory: "Kategorie setzen",
};

function defaultAction(kind: RuleAction["kind"], folders: Folder[]): RuleAction {
  switch (kind) {
    case "move":
      return { kind, folderId: folders.find((f) => f.role === "custom")?.id ?? folders[0]?.id ?? 0 };
    case "setImportant":
      return { kind, value: true };
    case "setCategory":
      return { kind, category: "newsletter" };
    default:
      return { kind };
  }
}

function ConditionRow({ c, onChange, onRemove }: { c: RuleCondition; onChange: (c: RuleCondition) => void; onRemove: () => void }) {
  return (
    <div className="flex items-center gap-2">
      <Select
        className="w-40"
        aria-label="Feld"
        value={c.field}
        onChange={(e) => {
          const field = e.target.value as RuleField;
          const op = opsFor(field)[0];
          onChange({ field, op, value: field === "hasAttachment" ? "true" : field === "category" ? "newsletter" : c.value });
        }}
      >
        {(Object.keys(FIELD_LABELS) as RuleField[]).map((f) => (
          <option key={f} value={f}>
            {FIELD_LABELS[f]}
          </option>
        ))}
      </Select>
      <Select
        className="w-36"
        aria-label="Vergleich"
        value={c.op}
        onChange={(e) => onChange({ ...c, op: e.target.value as RuleCondition["op"] })}
      >
        {opsFor(c.field).map((op) => (
          <option key={op} value={op}>
            {OP_LABELS[op]}
          </option>
        ))}
      </Select>
      {c.field === "hasAttachment" ? (
        <Select className="flex-1" aria-label="Wert" value={c.value} onChange={(e) => onChange({ ...c, value: e.target.value })}>
          <option value="true">vorhanden</option>
          <option value="false">nicht vorhanden</option>
        </Select>
      ) : c.field === "category" ? (
        <Select className="flex-1" aria-label="Wert" value={c.value} onChange={(e) => onChange({ ...c, value: e.target.value })}>
          {(Object.keys(CATEGORY_NAMES) as Category[]).map((k) => (
            <option key={k} value={k}>
              {CATEGORY_NAMES[k]}
            </option>
          ))}
        </Select>
      ) : (
        <input
          aria-label="Wert"
          value={c.value}
          placeholder={c.field === "from" ? "z. B. beispiel.ch" : "Text"}
          onChange={(e) => onChange({ ...c, value: e.target.value })}
          className="h-[42px] min-w-0 flex-1 rounded-row bg-pane px-3.5 text-body outline-none focus:ring-1 focus:ring-ink-tertiary"
        />
      )}
      <IconButton icon={XIcon} label="Bedingung entfernen" variant="ghost" size={32} iconSize={14} onClick={onRemove} />
    </div>
  );
}

function ActionRow({
  a,
  folders,
  onChange,
  onRemove,
}: {
  a: RuleAction;
  folders: Folder[];
  onChange: (a: RuleAction) => void;
  onRemove: () => void;
}) {
  return (
    <div className="flex items-center gap-2">
      <Select
        className="w-56"
        aria-label="Aktion"
        value={a.kind}
        onChange={(e) => onChange(defaultAction(e.target.value as RuleAction["kind"], folders))}
      >
        {(Object.keys(ACTION_LABELS) as RuleAction["kind"][]).map((k) => (
          <option key={k} value={k}>
            {ACTION_LABELS[k]}
          </option>
        ))}
      </Select>
      {a.kind === "move" && (
        <Select
          className="flex-1"
          aria-label="Ordner"
          value={a.folderId}
          onChange={(e) => onChange({ kind: "move", folderId: Number(e.target.value) })}
        >
          {folders.map((f) => (
            <option key={f.id} value={f.id}>
              {folderLabel(f)}
            </option>
          ))}
        </Select>
      )}
      {a.kind === "setImportant" && (
        <Select
          className="flex-1"
          aria-label="Wichtig"
          value={String(a.value)}
          onChange={(e) => onChange({ kind: "setImportant", value: e.target.value === "true" })}
        >
          <option value="true">wichtig</option>
          <option value="false">nicht wichtig</option>
        </Select>
      )}
      {a.kind === "setCategory" && (
        <Select
          className="flex-1"
          aria-label="Kategorie"
          value={a.category}
          onChange={(e) => onChange({ kind: "setCategory", category: e.target.value as Category })}
        >
          {(Object.keys(CATEGORY_NAMES) as Category[]).map((k) => (
            <option key={k} value={k}>
              {CATEGORY_NAMES[k]}
            </option>
          ))}
        </Select>
      )}
      {!["move", "setImportant", "setCategory"].includes(a.kind) && <div className="flex-1" />}
      <IconButton icon={XIcon} label="Aktion entfernen" variant="ghost" size={32} iconSize={14} onClick={onRemove} />
    </div>
  );
}

export function RuleEditor({ rule }: { rule: Rule | undefined }) {
  const { data: accounts = [] } = useAccounts();
  const { data: allFolders = [] } = useFolders();
  const [input, setInput] = useState<RuleInput>(
    rule ?? {
      id: null,
      name: "",
      enabled: true,
      accountId: accounts[0]?.id ?? null,
      match: "all",
      conditions: [{ field: "from", op: "contains", value: "" }],
      actions: [{ kind: "archive" }],
    },
  );
  const folders = allFolders
    .filter((f) => input.accountId === null || f.accountId === input.accountId)
    .filter((f) => f.role !== "drafts" && f.role !== "sent");
  const done = () => ui.set({ editing: null });
  const save = useMutation({
    mutationFn: () => api.ruleSave(input),
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: keys.rules });
      toast(rule ? "Regel gespeichert" : "Regel erstellt");
      done();
    },
    onError: (err) => toast(errorMessage(err), { tone: "danger" }),
  });
  const remove = useMutation({
    mutationFn: (id: number) => api.ruleDelete(id),
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: keys.rules });
      toast("Regel gelöscht");
      done();
    },
    onError: (err) => toast(errorMessage(err), { tone: "danger" }),
  });

  return (
    <>
      <SectionHeader
        title={rule ? rule.name : "Neue Regel"}
        text={describeRule({ ...input, id: input.id ?? 0 }, allFolders)}
        action={
          <Button variant="ghost" icon={ArrowLeftIcon} onClick={done}>
            Zurück
          </Button>
        }
      />
      <Card className="mt-6 flex flex-col gap-6">
        <div className="grid grid-cols-[1fr_220px] gap-2.5">
          <label>
            <span className="mb-1.5 block text-caption font-normal text-ink-tertiary">Name</span>
            <input
              value={input.name}
              autoFocus={!rule}
              placeholder="z. B. Rechnungen ablegen"
              onChange={(e) => setInput({ ...input, name: e.target.value })}
              className="h-[42px] w-full rounded-row bg-pane px-3.5 text-body outline-none focus:ring-1 focus:ring-ink-tertiary"
            />
          </label>
          <label>
            <span className="mb-1.5 block text-caption font-normal text-ink-tertiary">Gilt für</span>
            <Select
              value={input.accountId ?? ""}
              onChange={(e) => setInput({ ...input, accountId: e.target.value ? Number(e.target.value) : null })}
            >
              <option value="">Alle Konten</option>
              {accounts.map((a) => (
                <option key={a.id} value={a.id}>
                  {a.name}
                </option>
              ))}
            </Select>
          </label>
        </div>
        <div>
          <div className="mb-2.5 flex items-center gap-2 text-heading">
            Wenn
            <Select
              className="w-32"
              aria-label="Verknüpfung"
              value={input.match}
              onChange={(e) => setInput({ ...input, match: e.target.value as "all" | "any" })}
            >
              <option value="all">alle</option>
              <option value="any">eine</option>
            </Select>
            <span className="font-normal text-ink-secondary">dieser Bedingungen zutreffen</span>
          </div>
          <div className="flex flex-col gap-2">
            {input.conditions.map((c, i) => (
              <ConditionRow
                key={i}
                c={c}
                onChange={(next) => setInput({ ...input, conditions: input.conditions.map((x, j) => (j === i ? next : x)) })}
                onRemove={() => setInput({ ...input, conditions: input.conditions.filter((_, j) => j !== i) })}
              />
            ))}
          </div>
          <Button
            variant="ghost"
            icon={PlusIcon}
            className="mt-2 -ml-2"
            onClick={() => setInput({ ...input, conditions: [...input.conditions, { field: "subject", op: "contains", value: "" }] })}
          >
            Bedingung
          </Button>
        </div>
        <div>
          <div className="mb-2.5 text-heading">Dann</div>
          <div className="flex flex-col gap-2">
            {input.actions.map((a, i) => (
              <ActionRow
                key={i}
                a={a}
                folders={folders}
                onChange={(next) => setInput({ ...input, actions: input.actions.map((x, j) => (j === i ? next : x)) })}
                onRemove={() => setInput({ ...input, actions: input.actions.filter((_, j) => j !== i) })}
              />
            ))}
          </div>
          <Button
            variant="ghost"
            icon={PlusIcon}
            className="mt-2 -ml-2"
            onClick={() => setInput({ ...input, actions: [...input.actions, { kind: "markRead" }] })}
          >
            Aktion
          </Button>
        </div>
        <div className="flex items-center gap-2">
          <Button variant="primary" onClick={() => save.mutate()} disabled={save.isPending}>
            {rule ? "Speichern" : "Regel erstellen"}
          </Button>
          <Button variant="ghost" onClick={done}>
            Abbrechen
          </Button>
          {rule && (
            <Button variant="ghost" icon={TrashIcon} className="ml-auto text-danger" onClick={() => remove.mutate(rule.id)}>
              Löschen
            </Button>
          )}
        </div>
      </Card>
    </>
  );
}

export function RulesSection() {
  const rulesQuery = useRules();
  const rules = rulesQuery.data ?? [];
  const { data: folders = [] } = useFolders();
  const { data: accounts = [] } = useAccounts();
  const editing = useUi((s) => s.editing);
  const toggle = useMutation({
    mutationFn: (r: Rule) => api.ruleSave({ ...r, enabled: !r.enabled }),
    onSuccess: () => void queryClient.invalidateQueries({ queryKey: keys.rules }),
    onError: (err) => toast(errorMessage(err), { tone: "danger" }),
  });

  if (editing?.kind === "rule") {
    return <RuleEditor key={String(editing.id)} rule={editing.id === "new" ? undefined : rules.find((r) => r.id === editing.id)} />;
  }

  return (
    <>
      <SectionHeader
        title="Regeln"
        text="Laufen bei jeder neuen Mail, bevor die KI etwas tut."
        action={
          <Button variant="primary" icon={PlusIcon} onClick={() => ui.set({ editing: { kind: "rule", id: "new" } })}>
            Neue Regel
          </Button>
        }
      />
      {rulesQuery.isError ? (
        <LoadError className="mt-4" what="Die Regeln" error={rulesQuery.error} onRetry={() => void rulesQuery.refetch()} />
      ) : rules.length === 0 ? (
        <p className="mt-6 text-body text-ink-tertiary">Noch keine Regeln.</p>
      ) : (
        <Card className="mt-6 px-3 py-3">
          {rules.map((r) => (
            <div key={r.id} className="flex min-h-[66px] items-center gap-4 rounded-row px-3 hover:bg-hover/40">
              <button
                type="button"
                className="min-w-0 flex-1 py-2 text-left"
                onClick={() => ui.set({ editing: { kind: "rule", id: r.id } })}
              >
                <span className="block text-body font-medium">{r.name}</span>
                <span className="block truncate text-small text-ink-tertiary">
                  {describeRule(r, folders)}
                  {" · "}
                  {r.accountId === null ? "Alle Konten" : accounts.find((a) => a.id === r.accountId)?.name}
                </span>
              </button>
              <Toggle label={`${r.name} aktiv`} checked={r.enabled} onChange={() => toggle.mutate(r)} />
            </div>
          ))}
        </Card>
      )}
    </>
  );
}
