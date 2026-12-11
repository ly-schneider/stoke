import type { Category, Folder, Rule, RuleAction, RuleCondition, RuleField, RuleOp } from "../../lib/api";
import { folderLabel } from "../../lib/mailActions";

export const CATEGORY_NAMES: Record<Category, string> = {
  person: "Person",
  notification: "Mitteilung",
  newsletter: "Newsletter",
  receipt: "Beleg",
  other: "Sonstiges",
};

export const FIELD_LABELS: Record<RuleField, string> = {
  from: "Absender",
  to: "Empfänger",
  subject: "Betreff",
  listId: "Mailingliste",
  hasAttachment: "Anhang",
  category: "Kategorie",
};

export const OP_LABELS: Record<RuleOp, string> = {
  contains: "enthält",
  equals: "ist genau",
  endsWith: "endet mit",
  is: "ist",
};

/** Which operators make sense for a field. */
export function opsFor(field: RuleField): RuleOp[] {
  if (field === "hasAttachment" || field === "category") return ["is"];
  return ["contains", "equals", "endsWith"];
}

function joinGerman(parts: string[]): string {
  if (parts.length <= 1) return parts.join("");
  return `${parts.slice(0, -1).join(", ")} und ${parts[parts.length - 1]}`;
}

function actionText(a: RuleAction, folders: Folder[]): string {
  switch (a.kind) {
    case "move": {
      const f = folders.find((x) => x.id === a.folderId);
      return `in den Ordner ${f ? folderLabel(f) : "?"} verschieben`;
    }
    case "archive":
      return "archivieren";
    case "trash":
      return "in den Papierkorb legen";
    case "spam":
      return "als Spam markieren";
    case "markRead":
      return "als gelesen markieren";
    case "star":
      return "markieren";
    case "setImportant":
      return a.value ? "als wichtig markieren" : "als unwichtig markieren";
    case "setCategory":
      return `als ${CATEGORY_NAMES[a.category]} einordnen`;
  }
}

function conditionText(c: RuleCondition): string | null {
  switch (c.field) {
    case "from":
      return `von ${c.value}`;
    case "to":
      return `an ${c.value}`;
    case "subject":
      return `mit «${c.value}» im Betreff`;
    case "listId":
      return `aus der Liste ${c.value}`;
    default:
      return null;
  }
}

/** One German sentence, e.g. "Mails mit Anhang in den Ordner Aufträge verschieben." */
export function describeRule(rule: Rule, folders: Folder[], forSender = false): string {
  const attachment = rule.conditions.some((c) => c.field === "hasAttachment" && c.value === "true");
  const category = rule.conditions.find((c) => c.field === "category");
  const subject = category
    ? category.value === "newsletter"
      ? "Newsletter"
      : `Mails der Kategorie ${CATEGORY_NAMES[category.value as Category] ?? category.value}`
    : "Mails";
  const extras = rule.conditions
    .filter((c) => !(forSender && (c.field === "from" || c.field === "to")))
    .map(conditionText)
    .filter((x): x is string => !!x);
  const head = [subject, attachment ? "mit Anhang" : null, ...extras].filter(Boolean).join(" ");
  const sentence = `${head} ${joinGerman(rule.actions.map((a) => actionText(a, folders)))}`;
  return `${sentence.charAt(0).toUpperCase()}${sentence.slice(1)}.`;
}
