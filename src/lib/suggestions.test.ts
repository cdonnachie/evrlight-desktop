import { describe, expect, it } from "vitest";
import type { MarketSuggestion } from "../api/types";
import { parseDecimal } from "./format";
import {
  checkSuggestionForm,
  listingFromSuggestion,
  plainNumber,
  sortSuggestions,
  suggestionSatsPerUnit,
  suggestionsForAsset,
} from "./suggestions";

function suggestion(coin: string, satsPerUnit: number, qty: number, age: number, publisher = "aa"): MarketSuggestion {
  return {
    publisher: publisher.repeat(32),
    suggestion: { coin, exchange_rate: 100_000_000 / satsPerUnit, qty },
    sats_per_unit: 100_000_000 / (100_000_000 / satsPerUnit),
    mine: false,
    age_secs: age,
    client: null,
  };
}

describe("checkSuggestionForm", () => {
  it("accepts an asset, a price and a quantity", () => {
    const checked = checkSuggestionForm({ asset: "  EVRLIGHT_TEST ", price: "900", quantity: "5" });
    expect(checked.errors).toEqual({});
    expect(checked.values).toEqual({ asset: "EVRLIGHT_TEST", satsPerUnit: 900, quantity: 5 });
  });

  it("accepts a price below one sat, and applies the backend's character set", () => {
    // "/" is not in the set the reference programs and the backend enforce.
    const checked = checkSuggestionForm({ asset: "NORTHFIELD/SILVER", price: "0.25", quantity: "1000" });
    expect(checked.values).toBeNull();
    expect(checkSuggestionForm({ asset: "TIDEWATER.NOTE", price: "0.25", quantity: "1000" }).values).toEqual({
      asset: "TIDEWATER.NOTE",
      satsPerUnit: 0.25,
      quantity: 1000,
    });
  });

  it("says what is wrong with each field", () => {
    expect(checkSuggestionForm({ asset: "", price: "", quantity: "" }).errors).toEqual({
      asset: "Enter the asset's name.",
      price: "Enter a price.",
      quantity: "Enter a quantity of at least 1.",
    });
    expect(checkSuggestionForm({ asset: "EVR", price: "0", quantity: "0.5" }).errors).toEqual({
      asset: "This application buys assets, not plain EVR.",
      price: "Enter a price above zero, in sats.",
      quantity: "Enter a quantity of at least 1.",
    });
    expect(checkSuggestionForm({ asset: "AB", price: "1", quantity: "1" }).errors.asset).toMatch(/3 to 32/);
    expect(checkSuggestionForm({ asset: "A".repeat(33), price: "1", quantity: "1" }).errors.asset).toMatch(/3 to 32/);
    expect(checkSuggestionForm({ asset: "<script>", price: "1", quantity: "1" }).errors.asset).toMatch(/not a valid/);
    expect(checkSuggestionForm({ asset: "$LOCKED", price: "1", quantity: "1" }).errors.asset).toMatch(/not supported/);
    expect(checkSuggestionForm({ asset: "TICKET", price: "abc", quantity: "1" }).values).toBeNull();
  });
});

describe("suggestion prices", () => {
  it("turns the rate per bitcoin into sats per unit", () => {
    expect(suggestionSatsPerUnit({ coin: "TICKET", exchange_rate: 100_000, qty: 1 })).toBe(1000);
    expect(suggestionSatsPerUnit({ coin: "TICKET", exchange_rate: 1_000_000_000, qty: 1 })).toBe(0.1);
  });

  it("writes numbers the way a form expects them", () => {
    expect(plainNumber(1000)).toBe("1000");
    expect(plainNumber(100_000_000 / (100_000_000 / 3))).toBe("3");
    expect(plainNumber(0.1 + 0.2)).toBe("0.3");
    expect(plainNumber(0.0000001)).toBe("0.0000001");
    expect(plainNumber(21_000_000_000)).toBe("21000000000");
    for (const n of [1000, 3.0000000000000004, 0.0000001, 2.5]) expect(parseDecimal(plainNumber(n))).not.toBeNull();
  });
});

describe("sortSuggestions", () => {
  it("puts assets the wallet holds first, then the freshest", () => {
    const all = [
      suggestion("OTHER", 5, 1, 10),
      suggestion("HELD", 5, 1, 400, "bb"),
      suggestion("EVR", 5, 1, 2, "cc"),
      suggestion("HELD", 7, 1, 30, "dd"),
    ];
    const sorted = sortSuggestions(all, ["HELD"]);
    expect(sorted.map((s) => [s.suggestion.coin, s.age_secs])).toEqual([
      ["HELD", 30],
      ["HELD", 400],
      ["EVR", 2],
      ["OTHER", 10],
    ]);
    expect(all[0].suggestion.coin).toBe("OTHER");
  });
});

describe("listingFromSuggestion", () => {
  it("starts a listing at the suggested price and quantity", () => {
    expect(listingFromSuggestion(suggestion("HELD", 900, 5, 0))).toEqual({ asset: "HELD", price: "900", max: "5" });
  });

  it("never proposes less than one unit, and tidies float noise", () => {
    expect(listingFromSuggestion(suggestion("HELD", 3, 0.25, 0))).toEqual({ asset: "HELD", price: "3", max: "1" });
  });
});

describe("suggestionsForAsset", () => {
  it("keeps one asset's suggestions, the highest price first", () => {
    const all = [
      suggestion("TICKET", 800, 5, 60, "aa"),
      suggestion("COUPON", 9000, 1, 5, "bb"),
      suggestion("TICKET", 950, 1, 300, "cc"),
      suggestion("TICKET", 800, 2, 10, "dd"),
    ];
    expect(suggestionsForAsset(all, "TICKET").map((s) => [s.sats_per_unit, s.age_secs])).toEqual([
      [950, 300],
      [800, 10],
      [800, 60],
    ]);
    expect(suggestionsForAsset(all, "ticket")).toEqual([]);
    expect(all[0].age_secs).toBe(60);
  });
});
