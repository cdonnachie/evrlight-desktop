import { describe, expect, it } from "vitest";
import {
  errorText,
  formatAge,
  formatBaseUnits,
  formatCltvHold,
  formatCountdown,
  formatDateTime,
  formatEvrmoreBlocks,
  formatHoursMinutes,
  formatInteger,
  formatQuantity,
  formatQuantityRange,
  formatRelative,
  formatSats,
  formatSatsPerUnit,
  formatWhen,
  parseDecimal,
  parseWholeNumber,
  truncateMiddle,
} from "./format";

describe("formatSats", () => {
  it("groups thousands and adds the unit", () => {
    expect(formatSats(0)).toBe("0 sats");
    expect(formatSats(1)).toBe("1 sat");
    expect(formatSats(2)).toBe("2 sats");
    expect(formatSats(999)).toBe("999 sats");
    expect(formatSats(1000)).toBe("1,000 sats");
    expect(formatSats(31201)).toBe("31,201 sats");
    expect(formatSats(1234567)).toBe("1,234,567 sats");
  });

  it("handles the largest amounts that can exist", () => {
    // 21 million BTC in sats.
    expect(formatSats(2_100_000_000_000_000)).toBe("2,100,000,000,000,000 sats");
    expect(formatSats(Number.MAX_SAFE_INTEGER)).toBe("9,007,199,254,740,991 sats");
  });

  it("never shows a fraction of a satoshi", () => {
    expect(formatSats(1500.4)).toBe("1,500 sats");
    expect(formatSats(1500.5)).toBe("1,501 sats");
  });

  it("shows a dash for unknown values instead of inventing a number", () => {
    expect(formatSats(null)).toBe("—");
    expect(formatSats(undefined)).toBe("—");
    expect(formatSats(Number.NaN)).toBe("—");
    expect(formatSats(Number.POSITIVE_INFINITY)).toBe("—");
  });

  it("keeps the sign of negative values", () => {
    expect(formatSats(-1500)).toBe("-1,500 sats");
    expect(formatInteger(-1)).toBe("-1");
  });
});

describe("formatSatsPerUnit", () => {
  it("shows whole prices as integers", () => {
    expect(formatSatsPerUnit(1200)).toBe("1,200 sats");
    expect(formatSatsPerUnit(1)).toBe("1 sat");
  });

  it("keeps up to three decimals for fractional prices", () => {
    expect(formatSatsPerUnit(0.4)).toBe("0.4 sats");
    expect(formatSatsPerUnit(2.125)).toBe("2.125 sats");
    expect(formatSatsPerUnit(1234.5)).toBe("1,234.5 sats");
  });

  it("never rounds a non-zero price down to zero", () => {
    expect(formatSatsPerUnit(0.0001)).toBe("less than 0.001 sats");
  });

  it("shows a dash when unknown", () => {
    expect(formatSatsPerUnit(null)).toBe("—");
  });
});

describe("formatBaseUnits", () => {
  it("divides by 10^8 and trims trailing zeros", () => {
    expect(formatBaseUnits(2_600_000_000)).toBe("26");
    expect(formatBaseUnits(150_000_000)).toBe("1.5");
    expect(formatBaseUnits(100_000_000)).toBe("1");
    expect(formatBaseUnits(123_456_789)).toBe("1.23456789");
    expect(formatBaseUnits(100_000_010)).toBe("1.0000001");
  });

  it("handles zero and the smallest unit", () => {
    expect(formatBaseUnits(0)).toBe("0");
    expect(formatBaseUnits(1)).toBe("0.00000001");
    expect(formatBaseUnits(10)).toBe("0.0000001");
    expect(formatBaseUnits(99_999_999)).toBe("0.99999999");
  });

  it("groups large whole parts and stays exact", () => {
    expect(formatBaseUnits(123_456_700_000_000)).toBe("1,234,567");
    // 21 billion whole units is beyond exact integers in base units; 21 million is not.
    expect(formatBaseUnits(2_100_000_000_000_000)).toBe("21,000,000");
    expect(formatBaseUnits(2_100_000_000_000_001)).toBe("21,000,000.00000001");
    expect(formatBaseUnits(Number.MAX_SAFE_INTEGER)).toBe("90,071,992.54740991");
  });

  it("handles negatives and unknowns", () => {
    expect(formatBaseUnits(-150_000_000)).toBe("-1.5");
    expect(formatBaseUnits(-0)).toBe("0");
    expect(formatBaseUnits(null)).toBe("—");
    expect(formatBaseUnits(undefined)).toBe("—");
    expect(formatBaseUnits(Number.NaN)).toBe("—");
  });
});

describe("formatQuantity", () => {
  it("formats whole units to at most 8 decimals", () => {
    expect(formatQuantity(26)).toBe("26");
    expect(formatQuantity(1.5)).toBe("1.5");
    expect(formatQuantity(0.1 + 0.2)).toBe("0.3");
    expect(formatQuantity(0.00000001)).toBe("0.00000001");
    expect(formatQuantity(5000)).toBe("5,000");
  });

  it("formats ranges", () => {
    expect(formatQuantityRange(1, 25)).toBe("1 – 25");
    expect(formatQuantityRange(1, 1)).toBe("1");
    expect(formatQuantityRange(0.5, 5000)).toBe("0.5 – 5,000");
  });
});

describe("truncateMiddle", () => {
  const txid = "4a5e1e4baab89f3a32518a88c31bc87f618f76673e2cc77ab2127b7afdeda33b";

  it("keeps the start and the end", () => {
    expect(truncateMiddle(txid)).toBe("4a5e1e4baa…fdeda33b");
    expect(truncateMiddle(txid, 6, 4)).toBe("4a5e1e…a33b");
  });

  it("leaves short values alone", () => {
    expect(truncateMiddle("abcdef")).toBe("abcdef");
    expect(truncateMiddle("")).toBe("");
  });

  it("does not make a value longer or pointlessly drop one character", () => {
    // 19 characters with head 10 + tail 8: truncating would only swap one character for "…".
    const nineteen = "abcdefghijklmnopqrs";
    expect(truncateMiddle(nineteen)).toBe(nineteen);
    const twenty = "abcdefghijklmnopqrst";
    expect(truncateMiddle(twenty)).toBe("abcdefghij…mnopqrst");
    expect(truncateMiddle(twenty).length).toBeLessThan(twenty.length);
  });

  it("ignores nonsensical lengths", () => {
    expect(truncateMiddle(txid, 0, 8)).toBe(txid);
    expect(truncateMiddle(txid, 8, 0)).toBe(txid);
  });
});

describe("dates and relative times", () => {
  const at = (y: number, mo: number, d: number, h: number, mi: number) => Math.floor(new Date(y, mo - 1, d, h, mi, 0).getTime() / 1000);

  it("formats local date-time with padding", () => {
    expect(formatDateTime(at(2026, 11, 29, 14, 5))).toBe("2026-11-29 14:05");
    expect(formatDateTime(at(2027, 1, 2, 3, 4))).toBe("2027-01-02 03:04");
    expect(formatDateTime(null)).toBe("—");
    expect(formatDateTime(Number.NaN)).toBe("—");
  });

  it("formats how long ago", () => {
    const now = 1_800_000_000;
    expect(formatRelative(now, now)).toBe("just now");
    expect(formatRelative(now - 59, now)).toBe("just now");
    expect(formatRelative(now - 60, now)).toBe("1 min ago");
    expect(formatRelative(now - 3 * 60 - 59, now)).toBe("3 min ago");
    expect(formatRelative(now - 59 * 60 - 59, now)).toBe("59 min ago");
    expect(formatRelative(now - 3600, now)).toBe("1 h ago");
    expect(formatRelative(now - 23 * 3600 - 3599, now)).toBe("23 h ago");
    expect(formatRelative(now - 86400, now)).toBe("1 day ago");
    expect(formatRelative(now - 5 * 86400, now)).toBe("5 days ago");
  });

  it("formats times in the future", () => {
    const now = 1_800_000_000;
    expect(formatRelative(now + 30, now)).toBe("just now");
    expect(formatRelative(now + 180, now)).toBe("in 3 min");
    expect(formatRelative(now + 2 * 3600, now)).toBe("in 2 h");
    expect(formatRelative(now + 3 * 86400, now)).toBe("in 3 days");
  });

  it("combines both", () => {
    const t = at(2026, 11, 29, 14, 5);
    expect(formatWhen(t, t + 180)).toBe("2026-11-29 14:05 (3 min ago)");
    expect(formatWhen(null, t)).toBe("—");
    expect(formatRelative(undefined, t)).toBe("—");
  });

  it("formats ages", () => {
    expect(formatAge(0)).toBe("0 s");
    expect(formatAge(40)).toBe("40 s");
    expect(formatAge(120)).toBe("2 min");
    expect(formatAge(2400)).toBe("40 min");
    expect(formatAge(7200)).toBe("2 h");
    expect(formatAge(86400)).toBe("1 day");
    expect(formatAge(86400 * 400)).toBe("400 days");
    expect(formatAge(-5)).toBe("0 s");
    expect(formatAge(null)).toBe("—");
  });
});

describe("formatCountdown", () => {
  it("counts down in minutes and seconds", () => {
    expect(formatCountdown(872)).toBe("14:32");
    expect(formatCountdown(60)).toBe("1:00");
    expect(formatCountdown(59)).toBe("0:59");
    expect(formatCountdown(5)).toBe("0:05");
  });

  it("adds hours when needed", () => {
    expect(formatCountdown(3600)).toBe("1:00:00");
    expect(formatCountdown(3723)).toBe("1:02:03");
    expect(formatCountdown(36_000)).toBe("10:00:00");
  });

  it("stops at zero", () => {
    expect(formatCountdown(0)).toBe("0:00");
    expect(formatCountdown(-30)).toBe("0:00");
    expect(formatCountdown(Number.NaN)).toBe("0:00");
  });
});

describe("how long a held payment can take to return", () => {
  it("converts Bitcoin blocks at ten minutes each into hours and minutes", () => {
    expect(formatCltvHold(80)).toBe("13 hours 20 minutes");
    expect(formatCltvHold(144)).toBe("24 hours");
    expect(formatCltvHold(40)).toBe("6 hours 40 minutes");
    expect(formatCltvHold(18)).toBe("3 hours");
    expect(formatCltvHold(6)).toBe("1 hour");
    expect(formatCltvHold(7)).toBe("1 hour 10 minutes");
  });

  it("stays in minutes below an hour", () => {
    expect(formatCltvHold(1)).toBe("10 minutes");
    expect(formatCltvHold(5)).toBe("50 minutes");
  });

  it("says unknown rather than guessing", () => {
    expect(formatCltvHold(0)).toBe("unknown");
    expect(formatCltvHold(-3)).toBe("unknown");
    expect(formatCltvHold(null)).toBe("unknown");
    expect(formatCltvHold(Number.NaN)).toBe("unknown");
  });

  it("rounds fractional input to whole blocks", () => {
    expect(formatCltvHold(80.4)).toBe("13 hours 20 minutes");
  });

  it("formats Evrmore blocks at about one minute each", () => {
    expect(formatEvrmoreBlocks(0)).toBe("0 minutes");
    expect(formatEvrmoreBlocks(1)).toBe("1 minute");
    expect(formatEvrmoreBlocks(59)).toBe("59 minutes");
    expect(formatEvrmoreBlocks(60)).toBe("1 hour");
    expect(formatEvrmoreBlocks(61)).toBe("1 hour 1 minute");
    expect(formatEvrmoreBlocks(125)).toBe("2 hours 5 minutes");
    expect(formatEvrmoreBlocks(1440)).toBe("24 hours");
    expect(formatEvrmoreBlocks(-1)).toBe("unknown");
    expect(formatEvrmoreBlocks(null)).toBe("unknown");
  });

  it("formats plain minutes", () => {
    expect(formatHoursMinutes(800)).toBe("13 hours 20 minutes");
    expect(formatHoursMinutes(59.6)).toBe("1 hour");
    expect(formatHoursMinutes(-1)).toBe("unknown");
  });
});

describe("parsing what a person types", () => {
  it("accepts whole numbers only", () => {
    expect(parseWholeNumber("0")).toBe(0);
    expect(parseWholeNumber("1500")).toBe(1500);
    expect(parseWholeNumber("1,500")).toBe(1500);
    expect(parseWholeNumber(" 1 500 ")).toBe(1500);
    expect(parseWholeNumber("1.5")).toBeNull();
    expect(parseWholeNumber("-1")).toBeNull();
    expect(parseWholeNumber("")).toBeNull();
    expect(parseWholeNumber("12abc")).toBeNull();
    expect(parseWholeNumber("1e3")).toBeNull();
    expect(parseWholeNumber("99999999999999999999")).toBeNull();
  });

  it("accepts decimals with at most 8 places", () => {
    expect(parseDecimal("1")).toBe(1);
    expect(parseDecimal("1.5")).toBe(1.5);
    expect(parseDecimal(" 0.00000001 ")).toBe(0.00000001);
    expect(parseDecimal(".5")).toBe(0.5);
    expect(parseDecimal("5.")).toBe(5);
    expect(parseDecimal("0.000000001")).toBeNull();
    expect(parseDecimal("1,5")).toBeNull();
    expect(parseDecimal("-1")).toBeNull();
    expect(parseDecimal("")).toBeNull();
    expect(parseDecimal(".")).toBeNull();
    expect(parseDecimal("1e3")).toBeNull();
    expect(parseDecimal("abc")).toBeNull();
  });
});

describe("errorText", () => {
  it("passes backend messages through unchanged", () => {
    expect(errorText(new Error("The seller did not answer."))).toBe("The seller did not answer.");
    expect(errorText("Plain string")).toBe("Plain string");
  });

  it("falls back for anything else", () => {
    expect(errorText(undefined)).toBe("Something went wrong.");
    expect(errorText({ code: 1 })).toBe("Something went wrong.");
    expect(errorText(new Error(""))).toBe("Something went wrong.");
  });
});
