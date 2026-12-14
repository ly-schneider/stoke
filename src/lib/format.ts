import type { Address, UnixMs } from "./api";

const DAY = 86_400_000;
const WEEKDAYS = ["So", "Mo", "Di", "Mi", "Do", "Fr", "Sa"];
const WEEKDAYS_LONG = ["Sonntag", "Montag", "Dienstag", "Mittwoch", "Donnerstag", "Freitag", "Samstag"];
const MONTHS = ["Jan.", "Feb.", "März", "Apr.", "Mai", "Juni", "Juli", "Aug.", "Sept.", "Okt.", "Nov.", "Dez."];
const MONTHS_LONG = ["Januar", "Februar", "März", "April", "Mai", "Juni", "Juli", "August", "September", "Oktober", "November", "Dezember"];

function startOfDay(ts: number): number {
  const d = new Date(ts);
  d.setHours(0, 0, 0, 0);
  return d.getTime();
}

/** Whole calendar days between two timestamps (0 = same day, 1 = yesterday). */
export function daysAgo(ts: UnixMs, now = Date.now()): number {
  return Math.round((startOfDay(now) - startOfDay(ts)) / DAY);
}

export function clock(ts: UnixMs): string {
  const d = new Date(ts);
  return `${String(d.getHours()).padStart(2, "0")}:${String(d.getMinutes()).padStart(2, "0")}`;
}

function dayMonth(ts: UnixMs, withYear = false): string {
  const d = new Date(ts);
  return `${d.getDate()}. ${MONTHS[d.getMonth()]}${withYear ? ` ${d.getFullYear()}` : ""}`;
}

/** Short date for list rows: 09:42, Gestern, Mo, 28. Nov., 3. März 2025. */
export function listDate(ts: UnixMs, now = Date.now()): string {
  const days = daysAgo(ts, now);
  if (days <= 0) return clock(ts);
  if (days === 1) return "Gestern";
  if (days < 7) return WEEKDAYS[new Date(ts).getDay()];
  return dayMonth(ts, new Date(ts).getFullYear() !== new Date(now).getFullYear());
}

/** Date with time for headers: Heute, 08:31 · Gestern, 18:02 · Mo, 7. Dez., 14:20. */
export function fullDate(ts: UnixMs, now = Date.now()): string {
  const days = daysAgo(ts, now);
  if (days === 0) return `Heute, ${clock(ts)}`;
  if (days === 1) return `Gestern, ${clock(ts)}`;
  if (days < 0 && days >= -1) return `${days === -1 ? "Morgen" : "Heute"}, ${clock(ts)}`;
  const d = new Date(ts);
  const sameYear = d.getFullYear() === new Date(now).getFullYear();
  return `${WEEKDAYS[d.getDay()]}, ${dayMonth(ts, !sameYear)}, ${clock(ts)}`;
}

/** Relative time for activity: vor 4 Min., Heute, 14:02, Gestern, 18:02. */
export function relativeTime(ts: UnixMs, now = Date.now()): string {
  const diff = now - ts;
  if (diff < 60_000) return "gerade eben";
  if (diff < 3_600_000) return `vor ${Math.floor(diff / 60_000)} Min.`;
  return fullDate(ts, now);
}

/** A future time for "Später senden" and snooze: Heute, 17:00 · Morgen, 08:00 · Montag, 08:00. */
export function futureTime(ts: UnixMs, now = Date.now()): string {
  const days = -daysAgo(ts, now);
  if (days === 0) return `Heute, ${clock(ts)}`;
  if (days === 1) return `Morgen, ${clock(ts)}`;
  if (days < 7) return `${WEEKDAYS_LONG[new Date(ts).getDay()]}, ${clock(ts)}`;
  return `${dayMonth(ts)}, ${clock(ts)}`;
}

/** Group label for the thread list. */
export function dateGroup(ts: UnixMs, now = Date.now()): string {
  const days = daysAgo(ts, now);
  if (days <= 0) return "Heute";
  if (days === 1) return "Gestern";
  if (days < 7) return "Diese Woche";
  const d = new Date(ts);
  const n = new Date(now);
  const month = MONTHS_LONG[d.getMonth()];
  return d.getFullYear() === n.getFullYear() ? month : `${month} ${d.getFullYear()}`;
}

export function monthYear(ts: UnixMs): string {
  const d = new Date(ts);
  return `${MONTHS_LONG[d.getMonth()]} ${d.getFullYear()}`;
}

const integer = new Intl.NumberFormat("de-CH", { maximumFractionDigits: 0 });
const money = new Intl.NumberFormat("de-CH", { minimumFractionDigits: 2, maximumFractionDigits: 2 });

/** Swiss grouping uses the typographic apostrophe: 1’284. */
export function formatCount(n: number): string {
  return integer.format(n).replace(/'/g, "’");
}

export function formatMoney(n: number): string {
  return money.format(n).replace(/'/g, "’");
}

export function formatBytes(bytes: number): string {
  if (bytes < 1000) return `${bytes} B`;
  if (bytes < 1_000_000) return `${Math.round(bytes / 1000)} KB`;
  return `${new Intl.NumberFormat("de-CH", { maximumFractionDigits: 1 }).format(bytes / 1_000_000)} MB`;
}

export function displayName(a: Address): string {
  return a.name?.trim() || a.email;
}

export function firstName(a: Address): string {
  return displayName(a).split(/\s+/)[0];
}

/** Two-letter monogram: "Jonas Brunner" -> "JB", "nora@x.example" -> "NO". */
export function initials(nameOrEmail: string): string {
  const clean = nameOrEmail.replace(/[<>"']/g, "").trim();
  const base = clean.includes("@") && !clean.includes(" ") ? clean.split("@")[0] : clean;
  const words = base.split(/[\s._-]+/).filter(Boolean);
  if (words.length >= 2) return (words[0][0] + words[words.length - 1][0]).toUpperCase();
  return base.slice(0, 2).toUpperCase();
}

export function domainOf(email: string): string {
  return email.split("@")[1]?.toLowerCase() ?? "";
}

export function plural(n: number, one: string, many: string): string {
  return `${formatCount(n)} ${n === 1 ? one : many}`;
}
