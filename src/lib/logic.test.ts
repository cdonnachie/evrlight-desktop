import { describe, expect, it } from "vitest";
import type { MarketOffer } from "../api/types";
import {
  BUYER_STATE_LABEL,
  SELLER_STATE_LABEL,
  backupSummary,
  buyerProgress,
  buyerStatus,
  canStartOffer,
  health,
  invoiceLapsed,
  isBuyerFinished,
  isSellerFinished,
  listingIsPutAway,
  saleIsPutAway,
  sellerProgress,
} from "./labels";
import { hexToNpub } from "./npub";
import { NO_FILTERS, filterOffers, sellerName, sortOffers } from "./offers";

describe("how a service reads on the dashboard", () => {
  const working = { configured: true, ok: true };

  it("tells working, waiting and broken apart", () => {
    expect(health(working)).toEqual({ label: "Working", tone: "ok", fix: false });
    // A node catching up is not a problem and there is nothing to go and fix.
    expect(health({ configured: true, ok: false, waiting: true })).toEqual({
      label: "Catching up",
      tone: "progress",
      fix: false,
    });
    expect(health({ configured: true, ok: false })).toEqual({ label: "Problem", tone: "danger", fix: true });
    expect(health({ configured: true, ok: false, waiting: false })).toEqual({ label: "Problem", tone: "danger", fix: true });
  });

  it("does not call something that was never set up a problem", () => {
    expect(health({ configured: false, ok: false })).toEqual({ label: "Not set up", tone: "warn", fix: true });
    expect(health({ configured: false, ok: false }, "Only needed to sell")).toEqual({
      label: "Only needed to sell",
      tone: "neutral",
      fix: true,
    });
    // Working wins over everything, whatever else is set.
    expect(health({ ...working, waiting: true }).label).toBe("Working");
  });
});

describe("hexToNpub", () => {
  it("matches the NIP-19 example", () => {
    expect(hexToNpub("3bf0c63fcb93463407af97a5e5ee64fa883d107ef9e558472c4eb9aaaefa459d")).toBe(
      "npub180cvv07tjdrrgpa0j7j7tmnyl2yr6yr7l8j4s3evf6u64th6gkwsyjh6w6",
    );
  });

  it("matches a second known key", () => {
    expect(hexToNpub("7e7e9c42a91bfef19fa929e5fda1b72e0ebc1a4c1141673e2794234d86addf4e")).toBe(
      "npub10elfcs4fr0l0r8af98jlmgdh9c8tcxjvz9qkw038js35mp4dma8qzvjptg",
    );
  });

  it("rejects anything that is not 64 hex characters", () => {
    expect(hexToNpub("")).toBeNull();
    expect(hexToNpub("abc")).toBeNull();
    expect(hexToNpub("z".repeat(64))).toBeNull();
    expect(hexToNpub("a".repeat(66))).toBeNull();
  });
});

describe("state labels", () => {
  it("uses the agreed wording", () => {
    expect(BUYER_STATE_LABEL.deposit_seen).toBe("Payment held");
    expect(BUYER_STATE_LABEL.failed).toBe("Not completed — nothing paid");
    expect(BUYER_STATE_LABEL.disputed).toBe("Action required");
    expect(SELLER_STATE_LABEL.settling).toBe("Collecting payment");
    expect(SELLER_STATE_LABEL.voiding).toBe("Cancelling deposit");
    expect(SELLER_STATE_LABEL.failed).toBe("Action required");
  });

  it("treats only real endings as finished", () => {
    expect(isBuyerFinished("completed")).toBe(true);
    expect(isBuyerFinished("expired")).toBe(true);
    expect(isBuyerFinished("failed")).toBe(true);
    expect(isBuyerFinished("refund_pending")).toBe(false);
    expect(isBuyerFinished("disputed")).toBe(false);
    expect(isSellerFinished("refunded")).toBe(true);
    expect(isSellerFinished("cancelled")).toBe(true);
    // "failed" for a seller means the user must act: it is not over.
    expect(isSellerFinished("failed")).toBe(false);
    expect(isSellerFinished("voiding")).toBe(false);
  });

  it("allows only open and stale offers to be started", () => {
    expect(canStartOffer("open")).toBe(true);
    expect(canStartOffer("stale")).toBe(true);
    expect(canStartOffer("taken")).toBe(false);
    expect(canStartOffer("withdrawn")).toBe(false);
    expect(canStartOffer("expired")).toBe(false);
  });
});

describe("progress steps", () => {
  const none = { invoice: null, funding: null, claim_txid: null };
  const someFunding = { txid: "aa", evr_vout: 0, evr_value: 1, asset_vout: 1, asset_name: "A", asset_amount: 1 };
  const someInvoice = { bolt11: "lntb1", amount_sats: 1, payment_hash: "", expires_at: 0, min_final_cltv_delta: 80, payee_pubkey: "", description: "" };

  it("marks the current buyer step", () => {
    const p = buyerProgress({ state: "waiting_for_payment", ...none, invoice: someInvoice });
    expect(p.ending).toBeNull();
    expect(p.steps.map((s) => s.status)).toEqual(["done", "current", "upcoming", "upcoming", "upcoming"]);
    expect(p.steps[2]?.label).toBe("Payment held");
    expect(p.steps[2]?.detail).toBe("asset locked for you");
  });

  it("marks everything done when completed", () => {
    const p = buyerProgress({ state: "completed", invoice: someInvoice, funding: someFunding, claim_txid: "bb" });
    expect(p.steps.every((s) => s.status === "done")).toBe(true);
  });

  it("does not claim steps it has no evidence for when a purchase ends early", () => {
    const expired = buyerProgress({ state: "expired", ...none, invoice: someInvoice });
    expect(expired.ending?.label).toBe("Expired");
    expect(expired.steps.map((s) => s.status)).toEqual(["done", "stopped", "not_reached", "not_reached", "not_reached"]);

    const noAnswer = buyerProgress({ state: "failed", ...none });
    expect(noAnswer.steps.map((s) => s.status)).toEqual(["stopped", "not_reached", "not_reached", "not_reached", "not_reached"]);

    const disputed = buyerProgress({ state: "disputed", invoice: someInvoice, funding: someFunding, claim_txid: null });
    expect(disputed.ending?.label).toBe("Action required");
    expect(disputed.steps.map((s) => s.status)).toEqual(["done", "done", "stopped", "not_reached", "not_reached"]);
  });

  it("follows the seller path and its other endings", () => {
    const waiting = sellerProgress({ state: "waiting_for_claim", funding: someFunding, claim_txid: null });
    expect(waiting.steps.map((s) => s.status)).toEqual(["done", "done", "current", "upcoming", "upcoming"]);

    const refunded = sellerProgress({ state: "refunded", funding: someFunding, claim_txid: null });
    expect(refunded.ending?.label).toBe("Refunded");
    expect(refunded.steps.map((s) => s.status)).toEqual(["done", "done", "stopped", "not_reached", "not_reached"]);

    const unsettled = sellerProgress({ state: "failed", funding: someFunding, claim_txid: "cc" });
    expect(unsettled.steps.map((s) => s.status)).toEqual(["done", "done", "done", "stopped", "not_reached"]);

    // Without a deposit the record does not say how far it got, so nothing is marked.
    const cancelled = sellerProgress({ state: "cancelled", funding: null, claim_txid: null });
    expect(cancelled.steps.every((s) => s.status === "not_reached")).toBe(true);
  });
});

function makeOffer(over: {
  asset: string;
  price: number;
  availability?: MarketOffer["availability"];
  seller?: string;
  publisher?: string;
  name?: string | null;
  age?: number;
}): MarketOffer {
  const seller = over.seller ?? "3bf0c63fcb93463407af97a5e5ee64fa883d107ef9e558472c4eb9aaaefa459d";
  return {
    event: {
      event_id: "e",
      publisher: over.publisher ?? seller,
      created_at: 0,
      expires_at: null,
      client: null,
      offer: {
        offer_id: over.asset,
        refund_pubkey: "",
        seller_pubkey: seller,
        asset_name: over.asset,
        asset_min_amount: 1,
        asset_max_amount: 10,
        fee_type: "absolute",
        fee: 1,
        rate_asset_per_btc: 1,
        evr_bundle_amount: 1,
        rate_evr_per_btc: 1,
        network: "testnet",
      },
    },
    availability: over.availability ?? "open",
    seller_link: over.name ? "signed_by_seller" : "claimed",
    seller_profile: over.name
      ? { pubkey: seller, name: over.name, display_name: null, about: null, nip05: null, picture: null, updated_at: 0 }
      : null,
    mine: false,
    sats_per_unit: over.price,
    min_price_sats: null,
    max_price_sats: null,
    age_secs: over.age ?? 0,
  };
}

describe("offer filters", () => {
  const offers = [
    makeOffer({ asset: "SILVER_ROUND", price: 1200, name: "Northfield Mint" }),
    makeOffer({ asset: "FERRYTOKEN", price: 3, availability: "stale", seller: "7e7e9c42a91bfef19fa929e5fda1b72e0ebc1a4c1141673e2794234d86addf4e" }),
    makeOffer({ asset: "COPPER_ROUND", price: 85, availability: "taken", name: "Northfield Mint" }),
    makeOffer({ asset: "LANTERN", price: 48000, availability: "expired", publisher: "ab".repeat(32) }),
  ];
  const names = (list: MarketOffer[]) => list.map((o) => o.event.offer.asset_name);

  it("returns everything without filters", () => {
    expect(filterOffers(offers, NO_FILTERS)).toHaveLength(4);
  });

  it("matches asset names without regard to case", () => {
    expect(names(filterOffers(offers, { ...NO_FILTERS, asset: "round" }))).toEqual(["SILVER_ROUND", "COPPER_ROUND"]);
  });

  it("limits by price per unit, inclusive", () => {
    expect(names(filterOffers(offers, { ...NO_FILTERS, maxPrice: "85" }))).toEqual(["FERRYTOKEN", "COPPER_ROUND"]);
    expect(names(filterOffers(offers, { ...NO_FILTERS, maxPrice: "2.5" }))).toEqual([]);
    // Text that is not a number must not silently hide everything.
    expect(filterOffers(offers, { ...NO_FILTERS, maxPrice: "abc" })).toHaveLength(4);
  });

  it("matches sellers by name, npub, hex key or publisher key", () => {
    expect(names(filterOffers(offers, { ...NO_FILTERS, seller: "northfield" }))).toEqual(["SILVER_ROUND", "COPPER_ROUND"]);
    expect(names(filterOffers(offers, { ...NO_FILTERS, seller: "npub10elfcs4fr0l0r8af98jl" }))).toEqual(["FERRYTOKEN"]);
    expect(names(filterOffers(offers, { ...NO_FILTERS, seller: "7E7E9C42" }))).toEqual(["FERRYTOKEN"]);
    expect(names(filterOffers(offers, { ...NO_FILTERS, seller: "abababab" }))).toEqual(["LANTERN"]);
  });

  it("hides offers that cannot be started but keeps stale ones", () => {
    expect(names(filterOffers(offers, { ...NO_FILTERS, hideUnavailable: true }))).toEqual(["SILVER_ROUND", "FERRYTOKEN"]);
  });

  it("names a seller by profile name, else by a shortened key", () => {
    expect(sellerName(offers[0]!)).toBe("Northfield Mint");
    expect(sellerName(offers[1]!)).toBe("npub10elfcs4…zvjptg");
  });

  it("sorts offers that can be started first", () => {
    expect(names(sortOffers(offers))).toEqual(["SILVER_ROUND", "FERRYTOKEN", "COPPER_ROUND", "LANTERN"]);
  });
});

describe("a purchase whose invoice ran out", () => {
  const EXPIRES = 1_800_000_000;
  const invoice = { bolt11: "lntb1", amount_sats: 1002, payment_hash: "00", expires_at: EXPIRES, min_final_cltv_delta: 60, payee_pubkey: "02", description: "" };
  const deposit = { txid: "ab", evr_vout: 0, asset_vout: 1 } as never;

  it("is still 'waiting for payment' until the invoice has expired, with a minute's grace", () => {
    const swap = { state: "waiting_for_payment" as const, invoice, funding: null };
    expect(invoiceLapsed(swap, EXPIRES - 1)).toBe(false);
    expect(invoiceLapsed(swap, EXPIRES + 60)).toBe(false);
    expect(buyerStatus(swap, EXPIRES + 30)).toEqual({ label: "Waiting for payment", tone: "progress" });
  });

  it("is described as expired afterwards, without claiming it is finished", () => {
    const swap = { state: "waiting_for_payment" as const, invoice, funding: null };
    expect(invoiceLapsed(swap, EXPIRES + 61)).toBe(true);
    expect(buyerStatus(swap, EXPIRES + 3600)).toEqual({ label: "Invoice expired", tone: "neutral" });
    // The engine still watches it, so the state itself is not a finished one.
    expect(isBuyerFinished(swap.state)).toBe(false);
  });

  it("never hides a deposit, a missing invoice, or any other state", () => {
    const late = EXPIRES + 10_000;
    expect(invoiceLapsed({ state: "waiting_for_payment", invoice, funding: deposit }, late)).toBe(false);
    expect(invoiceLapsed({ state: "waiting_for_payment", invoice: null, funding: null }, late)).toBe(false);
    for (const state of ["contacting_seller", "deposit_seen", "claiming", "completed", "expired", "refund_pending", "disputed", "failed"] as const) {
      expect(invoiceLapsed({ state, invoice, funding: null }, late)).toBe(false);
      expect(buyerStatus({ state, invoice, funding: null }, late).label).toBe(BUYER_STATE_LABEL[state]);
    }
  });
});

describe("backupSummary", () => {
  it("speaks of one seed when there is no built-in Lightning wallet", () => {
    expect(backupSummary(false, null)).toEqual({ label: "Seed not written down", tone: "warn", section: "settings-backup" });
    expect(backupSummary(true, null)).toEqual({ label: "Seed written down", tone: "ok", section: null });
  });

  it("names which of the two seeds is outstanding, and where to deal with it", () => {
    // Marking the Lightning wallet's words does not cover the application's seed.
    expect(backupSummary(false, true)).toEqual({
      label: "Application seed not written down",
      tone: "warn",
      section: "settings-backup",
    });
    expect(backupSummary(true, false)).toEqual({
      label: "Lightning seed not written down",
      tone: "warn",
      section: "settings-lightning",
    });
    expect(backupSummary(false, false)).toEqual({ label: "Neither seed written down", tone: "warn", section: "settings-backup" });
    expect(backupSummary(true, true)).toEqual({ label: "Both seeds written down", tone: "ok", section: null });
  });
});

describe("what the Sell screen puts away by default", () => {
  it("hides withdrawn and expired listings, and nothing that is running or sold", () => {
    expect((["active", "paused", "cancelled", "expired", "sold_out"] as const).filter(listingIsPutAway)).toEqual(["cancelled", "expired"]);
  });

  it("hides sales that were called off, unless one needs the seller", () => {
    expect(saleIsPutAway({ state: "cancelled", attention: null })).toBe(true);
    expect(saleIsPutAway({ state: "cancelled", attention: "The deposit could not be cancelled." })).toBe(false);
    for (const state of ["waiting_for_payment", "payment_held", "waiting_for_claim", "settling", "completed", "refund_pending", "refunded", "voiding", "failed"] as const) {
      expect(saleIsPutAway({ state, attention: null })).toBe(false);
    }
  });
});
