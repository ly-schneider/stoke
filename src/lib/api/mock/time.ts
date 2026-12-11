const DAY = 86_400_000;

/** Local midnight of the day `offset` days from today. */
export function dayStart(offset = 0, now = Date.now()): number {
  const d = new Date(now);
  d.setHours(0, 0, 0, 0);
  d.setDate(d.getDate() + offset);
  return d.getTime();
}

/** Timestamp for a clock time on a day relative to today, e.g. at(-1, "18:02"). */
export function at(offset: number, clock: string, now = Date.now()): number {
  const [h, m] = clock.split(":").map(Number);
  return dayStart(offset, now) + h * 3_600_000 + m * 60_000;
}

export const MINUTE = 60_000;
export { DAY };
