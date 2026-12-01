// Wording for states, and the mapping from a swap record to the steps shown
// on its detail screen. Pure functions only.

import type {
  Availability,
  BuyerState,
  BuyerSwap,
  ListingStatus,
  RelayState,
  SellerLink,
  SellerState,
  SellerSwap,
} from "../api/types";

export type Tone = "neutral" | "progress" | "ok" | "warn" | "danger";

/** How one service row on the dashboard reads. */
export interface Health {
  label: string;
  tone: Tone;
  /** Whether to offer the way to Settings. */
  fix: boolean;
}

/**
 * A service is working, waiting, or in trouble, and the three must not look
 * alike. Waiting is a node catching up with its chain or still starting:
 * there is nothing to fix and nobody to call, so it is not shown as a
 * problem, and no route to Settings is offered for it.
 */
export function health(
  check: { configured: boolean; ok: boolean; waiting?: boolean },
  optionalLabel?: string,
): Health {
  if (!check.configured) {
    return optionalLabel ? { label: optionalLabel, tone: "neutral", fix: true } : { label: "Not set up", tone: "warn", fix: true };
  }
  if (check.ok) {
    return { label: "Working", tone: "ok", fix: false };
  }
  if (check.waiting) {
    return { label: "Catching up", tone: "progress", fix: false };
  }
  return { label: "Problem", tone: "danger", fix: true };
}

export const BUYER_STATE_LABEL: Record<BuyerState, string> = {
  contacting_seller: "Contacting seller",
  waiting_for_payment: "Waiting for payment",
  deposit_seen: "Payment held",
  claiming: "Claiming asset",
  completed: "Completed",
  failed: "Not completed — nothing paid",
  expired: "Expired",
  refund_pending: "Refund pending",
  disputed: "Action required",
};

export const SELLER_STATE_LABEL: Record<SellerState, string> = {
  waiting_for_payment: "Waiting for payment",
  payment_held: "Payment held",
  waiting_for_claim: "Waiting for asset claim",
  settling: "Collecting payment",
  completed: "Completed",
  refund_pending: "Refund pending",
  refunded: "Refunded",
  voiding: "Cancelling deposit",
  cancelled: "Cancelled",
  failed: "Action required",
};

const BUYER_TONE: Record<BuyerState, Tone> = {
  contacting_seller: "progress",
  waiting_for_payment: "progress",
  deposit_seen: "progress",
  claiming: "progress",
  completed: "ok",
  failed: "neutral",
  expired: "neutral",
  refund_pending: "warn",
  disputed: "danger",
};

const SELLER_TONE: Record<SellerState, Tone> = {
  waiting_for_payment: "progress",
  payment_held: "progress",
  waiting_for_claim: "progress",
  settling: "progress",
  completed: "ok",
  refund_pending: "warn",
  refunded: "neutral",
  voiding: "warn",
  cancelled: "neutral",
  failed: "danger",
};

export function buyerTone(state: BuyerState): Tone {
  return BUYER_TONE[state];
}

export function sellerTone(state: SellerState): Tone {
  return SELLER_TONE[state];
}

/** Matches the backend's allowance for clock differences between the two machines. */
const INVOICE_LAPSE_GRACE_SECS = 60;

/**
 * The invoice ran out and no deposit has been seen. The application cannot
 * see the buyer's Lightning wallet, so it keeps watching until the deadline
 * in case the invoice was paid just in time; but "waiting for payment" is no
 * longer a true description.
 */
export function invoiceLapsed(swap: Pick<BuyerSwap, "state" | "invoice" | "funding">, nowSeconds: number): boolean {
  return (
    swap.state === "waiting_for_payment" &&
    swap.funding === null &&
    swap.invoice !== null &&
    nowSeconds > swap.invoice.expires_at + INVOICE_LAPSE_GRACE_SECS
  );
}

/** How a purchase is described in lists and headings. */
export function buyerStatus(swap: Pick<BuyerSwap, "state" | "invoice" | "funding">, nowSeconds: number): { label: string; tone: Tone } {
  if (invoiceLapsed(swap, nowSeconds)) return { label: "Invoice expired", tone: "neutral" };
  return { label: BUYER_STATE_LABEL[swap.state], tone: buyerTone(swap.state) };
}

/** Finished means nothing further will happen. Everything else is still being worked on. */
export function isBuyerFinished(state: BuyerState): boolean {
  return state === "completed" || state === "failed" || state === "expired";
}

export function isSellerFinished(state: SellerState): boolean {
  return state === "completed" || state === "refunded" || state === "cancelled";
}

export const AVAILABILITY_LABEL: Record<Availability, string> = {
  open: "Open",
  stale: "Stale",
  expired: "Expired",
  taken: "Taken",
  sold: "Sold",
  withdrawn: "Withdrawn",
};

export const AVAILABILITY_TONE: Record<Availability, Tone> = {
  open: "ok",
  stale: "warn",
  expired: "neutral",
  taken: "neutral",
  sold: "neutral",
  withdrawn: "neutral",
};

/** Offers in these states cannot be started. "stale" can be attempted, with a warning. */
export function canStartOffer(availability: Availability): boolean {
  return availability === "open" || availability === "stale";
}

export const STALE_WARNING =
  "This listing has not been refreshed for a while. The seller's computer is probably offline. You can still ask; if there is no answer nothing is paid.";

export const SELLER_LINK_SHORT: Record<SellerLink, string> = {
  signed_by_seller: "Signed by seller",
  endorsed: "Endorsed by seller",
  claimed: "Unverified",
};

export const SELLER_LINK_TEXT: Record<SellerLink, string> = {
  signed_by_seller: "Signed by this seller's Nostr identity",
  endorsed: "This seller's Nostr identity has endorsed this listing (EvrLight Desktop format)",
  claimed: "Unverified: the publisher names this seller, but anyone can do that",
};

export const SELLER_LINK_CAVEAT =
  "A signed listing proves who published it. It does not prove the seller owns the asset or is online.";

export const LISTING_STATUS_LABEL: Record<ListingStatus, string> = {
  active: "Active",
  paused: "Paused",
  cancelled: "Withdrawn",
  expired: "Expired",
  sold_out: "Sold out",
};

export const LISTING_STATUS_TONE: Record<ListingStatus, Tone> = {
  active: "ok",
  paused: "warn",
  cancelled: "neutral",
  expired: "neutral",
  sold_out: "neutral",
};

export const RELAY_STATE_LABEL: Record<RelayState, string> = {
  connecting: "Connecting",
  connected: "Connected",
  disconnected: "Disconnected",
};

export const RELAY_STATE_TONE: Record<RelayState, Tone> = {
  connecting: "progress",
  connected: "ok",
  disconnected: "danger",
};

// ---------------------------------------------------------------------------
// Steps

export type StepStatus = "done" | "current" | "upcoming" | "stopped" | "not_reached";

export interface StepView {
  label: string;
  detail?: string;
  status: StepStatus;
}

export interface Ending {
  label: string;
  tone: Tone;
}

export interface Progress {
  steps: StepView[];
  /** Set when the record left the normal path. */
  ending: Ending | null;
}

function onPath(labels: { label: string; detail?: string }[], index: number, allDone: boolean): StepView[] {
  return labels.map((l, i) => ({
    ...l,
    status: allDone || i < index ? "done" : i === index ? "current" : "upcoming",
  }));
}

/**
 * When a record has left the normal path we only mark what the record gives
 * evidence for (an invoice, a deposit, a claim): steps before `stoppedAt` are
 * done, `stoppedAt` is where it left the path, the rest were not reached.
 * With `stoppedAt` null nothing is marked, because the record does not say.
 */
function offPath(labels: { label: string; detail?: string }[], stoppedAt: number | null): StepView[] {
  return labels.map((l, i) => ({
    ...l,
    status: stoppedAt === null ? "not_reached" : i < stoppedAt ? "done" : i === stoppedAt ? "stopped" : "not_reached",
  }));
}

const BUYER_STEPS = [
  { label: "Contacting seller" },
  { label: "Waiting for payment" },
  { label: "Payment held", detail: "asset locked for you" },
  { label: "Claiming asset" },
  { label: "Completed" },
];

const BUYER_INDEX: Partial<Record<BuyerState, number>> = {
  contacting_seller: 0,
  waiting_for_payment: 1,
  deposit_seen: 2,
  claiming: 3,
  completed: 4,
};

export function buyerProgress(swap: Pick<BuyerSwap, "state" | "invoice" | "funding" | "claim_txid">): Progress {
  const index = BUYER_INDEX[swap.state];
  if (index !== undefined) {
    return { steps: onPath(BUYER_STEPS, index, swap.state === "completed"), ending: null };
  }
  // How far it got, judged only from what the record contains.
  const stoppedAt = swap.claim_txid ? 3 : swap.funding ? 2 : swap.invoice ? 1 : 0;
  return {
    steps: offPath(BUYER_STEPS, stoppedAt),
    ending: { label: BUYER_STATE_LABEL[swap.state], tone: buyerTone(swap.state) },
  };
}

const SELLER_STEPS = [
  { label: "Waiting for payment" },
  { label: "Payment held" },
  { label: "Waiting for asset claim" },
  { label: "Collecting payment" },
  { label: "Completed" },
];

const SELLER_INDEX: Partial<Record<SellerState, number>> = {
  waiting_for_payment: 0,
  payment_held: 1,
  waiting_for_claim: 2,
  settling: 3,
  completed: 4,
};

export function sellerProgress(swap: Pick<SellerSwap, "state" | "funding" | "claim_txid">): Progress {
  const index = SELLER_INDEX[swap.state];
  if (index !== undefined) {
    return { steps: onPath(SELLER_STEPS, index, swap.state === "completed"), ending: null };
  }
  // A deposit is only made once the payment is held; a claim follows a deposit.
  // Without a deposit the record does not say whether a payment was ever held.
  const stoppedAt = swap.claim_txid ? 3 : swap.funding ? 2 : null;
  return {
    steps: offPath(SELLER_STEPS, stoppedAt),
    ending: { label: SELLER_STATE_LABEL[swap.state], tone: sellerTone(swap.state) },
  };
}

export interface AlternativeEnding {
  /** The states along this ending, in order. */
  states: SellerState[];
  explanation: string;
}

/** The ways a sale can end other than "Completed". Always shown on the sale screen. */
export const SELLER_ALTERNATIVE_ENDINGS: AlternativeEnding[] = [
  {
    states: ["refund_pending", "refunded"],
    explanation:
      "The buyer did not claim the asset before the deadline. The app takes the asset back from the contract and the buyer's payment returns to them.",
  },
  {
    states: ["voiding", "cancelled"],
    explanation: "The sale was called off. Any deposit is being cancelled and the buyer's payment is released back to them.",
  },
  {
    states: ["failed"],
    explanation: "The app could not finish on its own. Read the message on this screen.",
  },
];

/**
 * The Dashboard's backup line. There can be two unrelated seeds: the
 * application's own (purchases and sales in progress) and, when the built-in
 * Lightning node has a wallet, that wallet's 24 words. `lightningSeed` is
 * null when there is no such wallet. `section` is where in Settings the
 * first thing still to do is found.
 */
export function backupSummary(
  applicationSeed: boolean,
  lightningSeed: boolean | null,
): { label: string; tone: Tone; section: string | null } {
  const both = lightningSeed !== null;
  if (!applicationSeed && lightningSeed === false) return { label: "Neither seed written down", tone: "warn", section: "settings-backup" };
  if (!applicationSeed) return { label: both ? "Application seed not written down" : "Seed not written down", tone: "warn", section: "settings-backup" };
  if (lightningSeed === false) return { label: "Lightning seed not written down", tone: "warn", section: "settings-lightning" };
  return { label: both ? "Both seeds written down" : "Seed written down", tone: "ok", section: null };
}

/**
 * Listings the Sell screen leaves out unless asked: ones the seller withdrew
 * and ones that ran out of time. A sold-out listing stays, because it says
 * something happened; so does anything still running.
 */
export function listingIsPutAway(status: ListingStatus): boolean {
  return status === "cancelled" || status === "expired";
}

/**
 * Sales the Sell screen leaves out unless asked: called off, with nothing
 * collected and nothing needing the seller. One that wants attention is
 * never left out, whatever its state.
 */
export function saleIsPutAway(sale: { state: SellerState; attention: string | null }): boolean {
  return sale.state === "cancelled" && sale.attention === null;
}
