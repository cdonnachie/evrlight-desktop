import { describe, expect, it } from "vitest";
import type { ListingCapacity, SellingCapacity } from "../api/types";
import { limitReason, needsRoomToReceive } from "./selling";

function listing(over: Partial<ListingCapacity> = {}): ListingCapacity {
  return {
    listing_id: "a1",
    asset_name: "TICKET",
    inventory: 100_00000000,
    listing_max_sats: 10_000,
    deliverable_sats: 10_000,
    sellable_sats: 10_000,
    limit: "listing",
    ...over,
  };
}

function capacity(listings: ListingCapacity[]): SellingCapacity {
  return {
    capacity: { receivable_sats: 5_000, largest_single_sats: 5_000, sendable_sats: 0, unannounced_sats: 0, channels: 1 },
    listings,
    sellable_sats: Math.max(0, ...listings.map((l) => l.sellable_sats)),
  };
}

describe("selling capacity", () => {
  it("has words for every limit, and never leaves one unexplained", () => {
    const limits: ListingCapacity["limit"][] = ["listing", "inventory", "lightning", "nothing", "unknown"];
    for (const limit of limits) {
      const reason = limitReason(listing({ limit }));
      expect(reason, limit).toBeTruthy();
      expect(reason, limit).not.toContain("undefined");
    }
  });

  it("asks for room to receive only when Lightning is what holds a sale back", () => {
    expect(needsRoomToReceive(capacity([listing()]))).toBe(false);
    // Short of the asset is the seller's own doing, not a liquidity problem.
    expect(needsRoomToReceive(capacity([listing({ limit: "inventory" })]))).toBe(false);
    expect(needsRoomToReceive(capacity([listing(), listing({ limit: "lightning", sellable_sats: 5_000 })]))).toBe(true);
  });
});
