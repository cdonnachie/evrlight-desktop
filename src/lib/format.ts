// Pure formatting and parsing helpers. Everything a person reads as a number,
// a time or a key goes through here, so the rules live in one place.
//
// Amount conventions (see api/types.ts):
//   sats        integers, grouped with commas, unit "sats"
//   base units  integer x 10^-8, shown as a decimal with trailing zeros trimmed
// The grouping separator is fixed (",") and the decimal separator is fixed (".")
// regardless of locale, so "1,000" and "1.5" can never be confused.

export const UNKNOWN = "—";

const BASE = 100_000_000;

function group(digits: string): string {
  return digits.replace(/\B(?=(\d{3})+(?!\d))/g, ",");
}

function isNumber(value: number | null | undefined): value is number {
  return typeof value === "number" && Number.isFinite(value);
}

/** 1234567 -> "1,234,567". Rounds to the nearest integer. */
export function formatInteger(value: number | null | undefined): string {
  if (!isNumber(value)) return UNKNOWN;
  const rounded = Math.round(value);
  const digits = Math.abs(rounded).toString();
  // Beyond 1e21 JavaScript switches to exponent notation; leave that alone.
  const body = /^\d+$/.test(digits) ? group(digits) : digits;
  return (rounded < 0 ? "-" : "") + body;
}

/** 31201 -> "31,201 sats". Null or unknown -> "—". */
export function formatSats(value: number | null | undefined): string {
  if (!isNumber(value)) return UNKNOWN;
  const rounded = Math.round(value);
  return `${formatInteger(rounded)} ${Math.abs(rounded) === 1 ? "sat" : "sats"}`;
}

/**
 * A price per unit can be a fraction of a satoshi (cheap assets). Whole numbers
 * are shown as integers; fractions keep up to three decimals so that 0.4 is
 * never shown as "0".
 */
export function formatSatsPerUnit(value: number | null | undefined): string {
  if (!isNumber(value)) return UNKNOWN;
  if (Number.isInteger(value)) return formatSats(value);
  const scaled = Math.round(Math.abs(value) * 1000);
  if (scaled === 0) return "less than 0.001 sats";
  const whole = Math.floor(scaled / 1000);
  const frac = String(scaled % 1000).padStart(3, "0").replace(/0+$/, "");
  const sign = value < 0 ? "-" : "";
  return `${sign}${group(String(whole))}${frac ? "." + frac : ""} sats`;
}

/**
 * Base units (EVR or asset quantity x 10^8) as a decimal.
 * 2600000000 -> "26", 150000000 -> "1.5", 1 -> "0.00000001".
 */
export function formatBaseUnits(units: number | null | undefined): string {
  if (!isNumber(units)) return UNKNOWN;
  const abs = Math.round(Math.abs(units));
  const whole = Math.floor(abs / BASE);
  const frac = abs - whole * BASE;
  let out = group(String(whole));
  if (frac > 0) out += "." + String(frac).padStart(8, "0").replace(/0+$/, "");
  return (units < 0 && abs > 0 ? "-" : "") + out;
}

/** A quantity in whole units (what a person types), to at most 8 decimals. */
export function formatQuantity(quantity: number | null | undefined): string {
  if (!isNumber(quantity)) return UNKNOWN;
  return formatBaseUnits(Math.round(quantity * BASE));
}

/** "1 – 25" or just "1" when both ends are equal. */
export function formatQuantityRange(min: number, max: number): string {
  return min === max ? formatQuantity(min) : `${formatQuantity(min)} – ${formatQuantity(max)}`;
}

/** Keep the start and end of a long value: "02a1b3c4d5…9f8e7d6c". */
export function truncateMiddle(text: string, head = 10, tail = 8): string {
  if (head < 1 || tail < 1) return text;
  if (text.length <= head + tail + 1) return text;
  return `${text.slice(0, head)}…${text.slice(-tail)}`;
}

function pad2(n: number): string {
  return String(n).padStart(2, "0");
}

/** Unix seconds -> local "2026-11-29 14:05". */
export function formatDateTime(unixSeconds: number | null | undefined): string {
  if (!isNumber(unixSeconds)) return UNKNOWN;
  const d = new Date(unixSeconds * 1000);
  if (Number.isNaN(d.getTime())) return UNKNOWN;
  return `${d.getFullYear()}-${pad2(d.getMonth() + 1)}-${pad2(d.getDate())} ${pad2(d.getHours())}:${pad2(d.getMinutes())}`;
}

function plural(n: number, one: string, many: string): string {
  return `${formatInteger(n)} ${n === 1 ? one : many}`;
}

/** A span of seconds in its largest whole unit: "40 s", "3 min", "2 h", "5 days". */
export function formatAge(seconds: number | null | undefined): string {
  if (!isNumber(seconds)) return UNKNOWN;
  const s = Math.max(0, Math.floor(seconds));
  if (s < 60) return `${s} s`;
  if (s < 3600) return `${Math.floor(s / 60)} min`;
  if (s < 86400) return `${Math.floor(s / 3600)} h`;
  return plural(Math.floor(s / 86400), "day", "days");
}

/** "just now", "3 min ago", "2 h ago", "5 days ago"; "in 3 min" for the future. */
export function formatRelative(unixSeconds: number | null | undefined, nowSeconds: number): string {
  if (!isNumber(unixSeconds)) return UNKNOWN;
  const diff = Math.floor(nowSeconds - unixSeconds);
  if (Math.abs(diff) < 60) return "just now";
  return diff > 0 ? `${formatAge(diff)} ago` : `in ${formatAge(-diff)}`;
}

/** "2026-11-29 14:05 (3 min ago)". */
export function formatWhen(unixSeconds: number | null | undefined, nowSeconds: number): string {
  if (!isNumber(unixSeconds)) return UNKNOWN;
  return `${formatDateTime(unixSeconds)} (${formatRelative(unixSeconds, nowSeconds)})`;
}

/** Seconds left as "14:32" or "1:02:03". Zero or less -> "0:00". */
export function formatCountdown(seconds: number): string {
  const s = Number.isFinite(seconds) ? Math.max(0, Math.floor(seconds)) : 0;
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const sec = s % 60;
  return h > 0 ? `${h}:${pad2(m)}:${pad2(sec)}` : `${m}:${pad2(sec)}`;
}

/** Whole minutes as "50 minutes", "1 hour", "13 hours 20 minutes". */
export function formatHoursMinutes(totalMinutes: number): string {
  if (!Number.isFinite(totalMinutes) || totalMinutes < 0) return "unknown";
  const minutes = Math.round(totalMinutes);
  const h = Math.floor(minutes / 60);
  const m = minutes % 60;
  if (h === 0) return plural(m, "minute", "minutes");
  if (m === 0) return plural(h, "hour", "hours");
  return `${plural(h, "hour", "hours")} ${plural(m, "minute", "minutes")}`;
}

/**
 * How long a Lightning payment may stay held: Bitcoin blocks x 10 minutes,
 * shown in hours and minutes. 80 -> "13 hours 20 minutes".
 */
export function formatCltvHold(blocks: number | null | undefined): string {
  if (!isNumber(blocks) || blocks <= 0) return "unknown";
  return formatHoursMinutes(Math.round(blocks) * 10);
}

/** Evrmore blocks are about one minute each. 125 -> "2 hours 5 minutes". */
export function formatEvrmoreBlocks(blocks: number | null | undefined): string {
  if (!isNumber(blocks) || blocks < 0) return "unknown";
  return formatHoursMinutes(Math.round(blocks));
}

/** Strict whole-number input ("1,000" and "1 000" allowed). Null when not a whole number. */
export function parseWholeNumber(text: string): number | null {
  const cleaned = text.replace(/[,\s]/g, "");
  if (!/^\d+$/.test(cleaned)) return null;
  const n = Number(cleaned);
  return Number.isSafeInteger(n) ? n : null;
}

/** Decimal input with at most 8 decimals, "." as the decimal separator. */
export function parseDecimal(text: string): number | null {
  const cleaned = text.trim();
  if (!/^(\d+(\.\d{0,8})?|\.\d{1,8})$/.test(cleaned)) return null;
  const n = Number(cleaned);
  return Number.isFinite(n) ? n : null;
}

/** Message from anything a promise can reject with. Backend messages are shown as-is. */
export function errorText(e: unknown): string {
  if (e instanceof Error && e.message) return e.message;
  if (typeof e === "string" && e) return e;
  return "Something went wrong.";
}
