import { useQuery } from "@tanstack/react-query";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api, errorMessage, type Address, type Id, type SiftDecision, type SiftSection, type SiftSuggestion } from "../../lib/api";
import { formatCount } from "../../lib/format";
import { invalidateMail, queryClient } from "../../lib/query";
import { toast } from "../../lib/store";
import { SECTIONS, suggestionFor, unavailable, wantsAi, type OpenCard } from "./model";

export const siftKey = (accountId: Id | null) => ["sift", accountId] as const;

/** The AI is asked about cards this far ahead of the cursor. */
const LOOKAHEAD = 30;
const ASSESS_BATCH = 12;

export interface DecisionRecord {
  id: number;
  cards: { key: string; section: SiftSection; sender: Address; threadIds: Id[] }[];
  /** Null for "accept all", which mixes decisions. */
  decision: SiftDecision | null;
  future: boolean;
  threads: number;
  /** Per decision kind, for the summary. */
  kinds: Partial<Record<SiftDecision["kind"], number>>;
  rules: number;
  unsubscribed: number;
}

export interface BulkPlan {
  section: SiftSection;
  items: { card: OpenCard; suggestion: SiftSuggestion }[];
  /** Cards in the section that stay for a decision of their own. */
  left: number;
}

let recordSeq = 1;

export function useSiftSession(accountId: Id | null, aiOn: boolean) {
  const query = useQuery({
    queryKey: siftKey(accountId),
    queryFn: () => api.siftQueue(accountId),
    // A fresh queue for every visit; nothing stale from the last one.
    gcTime: 0,
    staleTime: Infinity,
    refetchOnWindowFocus: false,
  });
  const [decided, setDecided] = useState<ReadonlyMap<Id, number>>(() => new Map());
  const [records, setRecords] = useState<DecisionRecord[]>([]);
  const [focusKey, setFocusKey] = useState<string | null>(null);
  const [assessments, setAssessments] = useState<ReadonlyMap<Id, SiftSuggestion>>(() => new Map());
  const [assessing, setAssessing] = useState(false);
  const [aiError, setAiError] = useState<string | null>(null);
  const asked = useRef(new Set<Id>());
  const undoIds = useRef(new Map<number, Id[]>());
  const chain = useRef<Promise<void>>(Promise.resolve());

  const cards = useMemo(() => query.data?.cards ?? [], [query.data]);
  const open = useMemo<OpenCard[]>(
    () =>
      cards
        .map((card) => ({ ...card, open: card.threads.filter((t) => !decided.has(t.thread.id)) }))
        .filter((card) => card.open.length > 0),
    [cards, decided],
  );
  const focusIndex = Math.max(0, open.findIndex((c) => c.key === focusKey));
  const focus = open[focusIndex] ?? null;

  const counts = useMemo(() => {
    const bySection = new Map<SiftSection, { cards: number; threads: number }>();
    for (const s of SECTIONS) bySection.set(s.value, { cards: 0, threads: 0 });
    for (const card of open) {
      const entry = bySection.get(card.section)!;
      entry.cards++;
      entry.threads += card.open.length;
    }
    const total = query.data?.threadCount ?? 0;
    const remaining = open.reduce((n, c) => n + c.open.length, 0);
    return { bySection, total, remaining, done: Math.max(0, total - remaining) };
  }, [open, query.data]);

  const release = useCallback((threadIds: Id[]) => {
    setDecided((current) => {
      const next = new Map(current);
      for (const id of threadIds) next.delete(id);
      return next;
    });
  }, []);

  const go = useCallback(
    (delta: number) => {
      if (!open.length) return;
      const next = Math.min(open.length - 1, Math.max(0, focusIndex + delta));
      setFocusKey(open[next].key);
    },
    [open, focusIndex],
  );

  const jumpTo = useCallback(
    (section: SiftSection) => {
      const first = open.find((c) => c.section === section);
      if (first) setFocusKey(first.key);
    },
    [open],
  );

  /** Marks cards as decided at once and runs the backend calls one after another. */
  const run = (record: DecisionRecord, steps: { card: OpenCard; decision: SiftDecision; future: boolean }[]) => {
    const ids = record.cards.flatMap((c) => c.threadIds);
    setRecords((current) => [...current, record]);
    setDecided((current) => {
      const next = new Map(current);
      for (const id of ids) next.set(id, record.id);
      return next;
    });
    setFocusKey(nextFocus(open, record.cards.map((c) => c.key)));

    chain.current = chain.current.then(async () => {
      const undo: Id[] = [];
      let skipped = 0;
      let failed: string | null = null;
      for (const step of steps) {
        try {
          const result = await api.siftApply({
            targets: step.card.open.map((t) => ({ threadId: t.thread.id, snapshot: t.snapshot })),
            decision: step.decision,
            senderEmail: step.card.sender.email,
            future: step.future,
          });
          if (result.undoId !== null) undo.push(result.undoId);
          if (result.skipped.length) {
            skipped += result.skipped.length;
            release(result.skipped);
          }
          if (result.unsubscribe && !result.unsubscribe.ok) toast(result.unsubscribe.message, { durationMs: 7000 });
        } catch (err) {
          failed = errorMessage(err);
          release(step.card.open.map((t) => t.thread.id));
        }
      }
      undoIds.current.set(record.id, undo);
      if (failed !== null) {
        if (undo.length === 0) setRecords((current) => current.filter((r) => r.id !== record.id));
        toast(failed, { tone: "danger" });
        if (steps.length === 1) setFocusKey(steps[0].card.key);
      }
      if (skipped) {
        toast(`${formatCount(skipped)} ${skipped === 1 ? "Unterhaltung hat" : "Unterhaltungen haben"} sich inzwischen geändert und ${skipped === 1 ? "bleibt" : "bleiben"} offen.`);
        void query.refetch();
      }
      invalidateMail();
    });
  };

  const decide = (card: OpenCard, decision: SiftDecision, future: boolean) => {
    const threads = card.open.length;
    const record: DecisionRecord = {
      id: recordSeq++,
      cards: [{ key: card.key, section: card.section, sender: card.sender, threadIds: card.open.map((t) => t.thread.id) }],
      decision,
      future,
      threads,
      kinds: { [decision.kind]: threads },
      rules: future && (decision.kind === "archive" || decision.kind === "move") ? 1 : 0,
      unsubscribed: decision.kind === "unsubscribe" ? 1 : 0,
    };
    run(record, [{ card, decision, future }]);
  };

  const plan = (section: SiftSection): BulkPlan => {
    const inSection = open.filter((c) => c.section === section);
    const items = inSection
      .map((card) => ({ card, suggestion: suggestionFor(card, assessments as Map<Id, SiftSuggestion>) }))
      .filter(
        ({ card, suggestion }) =>
          suggestion.sure &&
          !unavailable(card, suggestion.decision.kind) &&
          // Only a one-click unsubscribe runs unattended; the others open a website or a draft.
          (suggestion.decision.kind !== "unsubscribe" || card.unsubscribe?.method === "oneClick"),
      );
    return { section, items, left: inSection.length - items.length };
  };

  const acceptPlan = (bulk: BulkPlan) => {
    if (!bulk.items.length) return;
    const kinds: DecisionRecord["kinds"] = {};
    let unsubscribed = 0;
    for (const { card, suggestion } of bulk.items) {
      kinds[suggestion.decision.kind] = (kinds[suggestion.decision.kind] ?? 0) + card.open.length;
      if (suggestion.decision.kind === "unsubscribe") unsubscribed++;
    }
    const record: DecisionRecord = {
      id: recordSeq++,
      cards: bulk.items.map(({ card }) => ({ key: card.key, section: card.section, sender: card.sender, threadIds: card.open.map((t) => t.thread.id) })),
      decision: null,
      future: false,
      threads: bulk.items.reduce((n, { card }) => n + card.open.length, 0),
      kinds,
      rules: 0,
      unsubscribed,
    };
    run(
      record,
      bulk.items.map(({ card, suggestion }) => ({ card, decision: suggestion.decision, future: false })),
    );
  };

  const undo = () => {
    const record = records.at(-1);
    if (!record) return;
    setRecords((current) => current.filter((r) => r.id !== record.id));
    chain.current = chain.current.then(async () => {
      try {
        for (const id of (undoIds.current.get(record.id) ?? []).toReversed()) await api.activityUndo(id);
        undoIds.current.delete(record.id);
        release(record.cards.flatMap((c) => c.threadIds));
        setFocusKey(record.cards[0].key);
        if (record.unsubscribed) toast("Zurückgenommen. Die Abmeldung selbst bleibt bestehen.");
        await query.refetch();
      } catch (err) {
        toast(errorMessage(err), { tone: "danger" });
      } finally {
        invalidateMail();
      }
    });
  };

  // The AI looks at unclear cards ahead of the cursor, one batch at a time.
  useEffect(() => {
    if (!aiOn || aiError !== null || assessing) return;
    const ids: Id[] = [];
    for (const card of open.slice(focusIndex, focusIndex + LOOKAHEAD)) {
      if (!wantsAi(card)) continue;
      const id = card.open[0].thread.id;
      if (asked.current.has(id)) continue;
      ids.push(id);
      if (ids.length === ASSESS_BATCH) break;
    }
    if (!ids.length) return;
    ids.forEach((id) => asked.current.add(id));
    setAssessing(true);
    api
      .siftAssess(ids)
      .then((answers) =>
        setAssessments((current) => {
          const next = new Map(current);
          for (const a of answers) next.set(a.threadId, a.suggestion);
          return next;
        }),
      )
      .catch((err) => setAiError(errorMessage(err)))
      .finally(() => setAssessing(false));
  }, [aiOn, aiError, assessing, open, focusIndex]);

  /** Waits for every queued backend call, so leaving never drops a decision. */
  const settle = () => chain.current;

  useEffect(
    () => () => {
      void chain.current.then(() => queryClient.invalidateQueries({ queryKey: ["sift"] }));
    },
    [],
  );

  return {
    query,
    open,
    focus,
    focusIndex,
    setFocusKey,
    go,
    jumpTo,
    counts,
    records,
    decide,
    plan,
    acceptPlan,
    undo,
    settle,
    assessments: assessments as Map<Id, SiftSuggestion>,
    assessing,
    aiError,
  };
}

/**
 * Where the cursor goes after cards are decided: a card the same section still holds before
 * the first decided one (left over by "accept all"), else the next open card, else the one before.
 */
function nextFocus(open: OpenCard[], decidedKeys: string[]): string | null {
  const gone = new Set(decidedKeys);
  const first = open.findIndex((c) => gone.has(c.key));
  if (first < 0) return null;
  const section = open[first].section;
  for (let i = 0; i < first; i++) if (open[i].section === section && decidedKeys.length > 1) return open[i].key;
  for (let i = first + 1; i < open.length; i++) if (!gone.has(open[i].key)) return open[i].key;
  for (let i = first - 1; i >= 0; i--) if (!gone.has(open[i].key)) return open[i].key;
  return null;
}
