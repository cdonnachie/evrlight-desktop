// DEMO ONLY. An in-memory stand-in for the Rust backend so the interface can be
// developed and screenshotted in a normal browser with `vite dev` and `?demo=1`.
//
// Nothing here is real: every key, address, transaction id, invoice and balance
// is made up. This module is imported from exactly one place (src/main.tsx),
// dynamically, behind `import.meta.env.DEV`, so it is not part of a production
// build and cannot be reached inside the desktop application.

import type { Backend } from "../api/client";
import type {
  AppStatus,
  BuyerState,
  BuyerSwap,
  ChangeEvent,
  HistoryEntry,
  HtlcOutputs,
  Identity,
  InvoiceSummary,
  Listing,
  ListingPreflight,
  ManagedLndChannel,
  ManagedLndStatus,
  ManagedLndTransaction,
  ManagedLndWallet,
  MarketOffer,
  MarketSuggestion,
  NewListing,
  Offer,
  PriceBreakdown,
  PriceSuggestion,
  Profile,
  RelayStatus,
  SellerState,
  SellerSwap,
  Settings,
  SettingsUpdate,
  WalletAssets,
} from "../api/types";
import type { DemoControls } from "../App";
import { hexToNpub } from "../lib/npub";

export const DEMO_MARKER = "evrlight-demo-backend";

type ScenarioId = "ready" | "setup" | "trouble";

const SCENARIOS: { id: ScenarioId; label: string }[] = [
  { id: "ready", label: "Set up to buy and sell" },
  { id: "setup", label: "First run (cannot sell yet)" },
  { id: "trouble", label: "Connection problems" },
];

// ---------------------------------------------------------------------------
// Deterministic made-up values

function generator(seed: number): () => number {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

function text(seed: number, alphabet: string, length: number): string {
  const next = generator(seed);
  let out = "";
  for (let i = 0; i < length; i++) out += alphabet[Math.floor(next() * alphabet.length)];
  return out;
}

const BASE58 = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
const BECH32 = "qpzry9x8gf2tvdw0s3jn54khce6mua7l";

const hex = (seed: number, length = 64) => text(seed, "0123456789abcdef", length);
const walletAddress = (seed: number) => (seed % 2 === 0 ? "m" : "n") + text(seed, BASE58, 33);
const contractAddress = (seed: number) => "2N" + text(seed, BASE58, 33);
/** Shaped like a testnet BOLT11 invoice. It is not a real invoice and cannot be paid. */
const bolt11 = (seed: number, sats: number) => `lntb${sats * 10}n1p${text(seed, BECH32, 330)}`;

const now = () => Math.floor(Date.now() / 1000);
const minutesAgo = (m: number) => now() - Math.round(m * 60);
const UNIT = 100_000_000;
const HEIGHT = 1_184_562;
/** Placeholders shown where the built-in node's seed would be. Not words from any seed list. */
const DEMO_LND_WORDS = Array.from({ length: 24 }, (_, i) => `demo${i + 1}`);

function delay<T>(value: T, ms = 140): Promise<T> {
  return new Promise((resolve) => window.setTimeout(() => resolve(structuredClone(value)), ms));
}

function fail(message: string, ms = 140): Promise<never> {
  return new Promise((_, reject) => window.setTimeout(() => reject(new Error(message)), ms));
}

// ---------------------------------------------------------------------------
// Example market

const MY_PUBKEY = hex(7001);
const MY_IDENTITY: Identity = { pubkey: MY_PUBKEY, npub: hexToNpub(MY_PUBKEY) ?? MY_PUBKEY };

/** As if set up in another Nostr client: it has a picture this application does not edit. */
const MY_PROFILE: Profile = {
  pubkey: MY_PUBKEY,
  name: "harbour",
  display_name: "Harbour Supply",
  about: "Example profile. Dockside test assets.",
  nip05: null,
  picture: "https://images.example/harbour.png",
  updated_at: minutesAgo(600),
};

const SELLER_A = hex(101);
const SELLER_B = hex(102);
const SELLER_C = hex(103);

const PROFILE_A: Profile = {
  pubkey: SELLER_A,
  name: "northfield",
  display_name: "Northfield Mint",
  about: "Example seller profile. Small-batch test assets, listed for trying out the swap flow on testnet.",
  nip05: "mint@northfield.example",
  picture: null,
  updated_at: minutesAgo(60 * 24 * 9),
};

const PROFILE_B: Profile = {
  pubkey: SELLER_B,
  name: "tolland",
  display_name: null,
  about: null,
  nip05: null,
  picture: null,
  updated_at: minutesAgo(60 * 24 * 40),
};

function offer(id: number, seller: string, asset: string, min: number, max: number, satsPerUnit: number): Offer {
  return {
    offer_id: hex(2000 + id, 32),
    refund_pubkey: "02" + hex(2100 + id),
    seller_pubkey: seller,
    asset_name: asset,
    asset_min_amount: min,
    asset_max_amount: max,
    fee_type: "absolute",
    fee: 1,
    rate_asset_per_btc: UNIT / satsPerUnit,
    evr_bundle_amount: 1,
    rate_evr_per_btc: UNIT,
    network: "testnet",
  };
}

function price(o: Offer, quantity: number): PriceBreakdown {
  const asset_sats = Math.ceil((quantity * UNIT) / o.rate_asset_per_btc);
  const bundle_sats = Math.ceil((o.evr_bundle_amount * UNIT) / o.rate_evr_per_btc);
  const fee_sats = o.fee_type === "absolute" ? o.fee : Math.ceil(((asset_sats + bundle_sats) * o.fee) / 100);
  return { asset_sats, bundle_sats, fee_sats, total_sats: asset_sats + bundle_sats + fee_sats };
}

interface DemoOffer {
  offer: Offer;
  publisher: string;
  createdMinutesAgo: number;
  expiresInMinutes: number | null;
  availability: MarketOffer["availability"];
  seller_link: MarketOffer["seller_link"];
  profile: Profile | null;
  mine: boolean;
  client: string | null;
}

const OFFER_SILVER = offer(1, SELLER_A, "NORTHFIELD/SILVER_ROUND", 1, 25, 1200);
const OFFER_PASS = offer(2, SELLER_B, "TOLLAND_PASS", 1, 1, 15000);
const OFFER_FERRY = offer(3, SELLER_C, "FERRYTOKEN", 10, 5000, 3);
const OFFER_COPPER = offer(4, SELLER_A, "NORTHFIELD/COPPER_ROUND", 5, 200, 85);
const OFFER_TIDE = offer(5, SELLER_B, "TIDEWATER.NOTE", 0.5, 40, 2500);
const OFFER_LANTERN = offer(6, SELLER_C, "LANTERN#0042", 1, 1, 48000);
const OFFER_MINE = offer(7, MY_PUBKEY, "HARBOUR_CREDIT", 1, 100, 40);

const DEMO_OFFERS: DemoOffer[] = [
  { offer: OFFER_SILVER, publisher: SELLER_A, createdMinutesAgo: 2, expiresInMinutes: 60 * 20, availability: "open", seller_link: "signed_by_seller", profile: PROFILE_A, mine: false, client: "evrlight-desktop" },
  { offer: OFFER_PASS, publisher: hex(302), createdMinutesAgo: 6, expiresInMinutes: 60 * 5, availability: "open", seller_link: "endorsed", profile: PROFILE_B, mine: false, client: "evrlight-desktop" },
  { offer: OFFER_FERRY, publisher: hex(303), createdMinutesAgo: 41, expiresInMinutes: null, availability: "stale", seller_link: "claimed", profile: null, mine: false, client: null },
  { offer: OFFER_COPPER, publisher: SELLER_A, createdMinutesAgo: 4, expiresInMinutes: 60 * 20, availability: "taken", seller_link: "signed_by_seller", profile: PROFILE_A, mine: false, client: "evrlight-desktop" },
  { offer: OFFER_TIDE, publisher: hex(305), createdMinutesAgo: 95, expiresInMinutes: 60 * 3, availability: "withdrawn", seller_link: "endorsed", profile: PROFILE_B, mine: false, client: "evrlight-desktop" },
  { offer: OFFER_LANTERN, publisher: hex(306), createdMinutesAgo: 60 * 30, expiresInMinutes: -60 * 6, availability: "expired", seller_link: "claimed", profile: null, mine: false, client: "evrlight-web" },
  { offer: OFFER_MINE, publisher: hex(307), createdMinutesAgo: 3, expiresInMinutes: 60 * 20, availability: "open", seller_link: "endorsed", profile: { pubkey: MY_PUBKEY, name: "harbour", display_name: "Harbour Supply (you)", about: null, nip05: null, picture: null, updated_at: minutesAgo(600) }, mine: true, client: "evrlight-desktop" },
];

/** Made-up price suggestions from made-up buyers. */
const DEMO_SUGGESTIONS: { coin: string; satsPerUnit: number; qty: number; minutesAgo: number; publisher: string; client: string | null }[] = [
  { coin: "HARBOUR_CREDIT", satsPerUnit: 35, qty: 200, minutesAgo: 2, publisher: hex(501), client: "evrlight-desktop" },
  { coin: "EVR", satsPerUnit: 0.9, qty: 500, minutesAgo: 4, publisher: hex(504), client: null },
  { coin: "TIDEWATER.NOTE", satsPerUnit: 2200, qty: 10, minutesAgo: 7, publisher: hex(502), client: null },
  { coin: "FERRYTOKEN", satsPerUnit: 2.5, qty: 1000, minutesAgo: 11, publisher: hex(503), client: "evrlight-desktop" },
];

function marketSuggestion(
  s: PriceSuggestion,
  publisher: string,
  ageSecs: number,
  mine: boolean,
  client: string | null,
): MarketSuggestion {
  // Pretend each has stood for a while and was last re-sent within the past five minutes.
  return { publisher, suggestion: s, sats_per_unit: UNIT / s.exchange_rate, mine, age_secs: ageSecs % 300, asked_secs: ageSecs * 9, client };
}

function marketOffer(d: DemoOffer): MarketOffer {
  const created = minutesAgo(d.createdMinutesAgo);
  return {
    event: {
      event_id: hex(4000 + d.createdMinutesAgo),
      publisher: d.publisher,
      created_at: created,
      expires_at: d.expiresInMinutes === null ? null : now() + d.expiresInMinutes * 60,
      offer: d.offer,
      client: d.client,
    },
    availability: d.availability,
    seller_link: d.seller_link,
    seller_profile: d.profile,
    mine: d.mine,
    sats_per_unit: UNIT / d.offer.rate_asset_per_btc,
    min_price_sats: price(d.offer, d.offer.asset_min_amount).total_sats,
    max_price_sats: price(d.offer, d.offer.asset_max_amount).total_sats,
    age_secs: now() - created,
  };
}

// ---------------------------------------------------------------------------
// Example purchases and sales

interface Record_<S> {
  swap: S;
  history: HistoryEntry[];
}

function history(entries: [number, string][]): HistoryEntry[] {
  return entries.map(([m, message]) => ({ at: minutesAgo(m), message }));
}

function funding(seed: number, asset: string, quantity: number): HtlcOutputs {
  return { txid: hex(seed), evr_vout: 0, evr_value: UNIT, asset_vout: 1, asset_name: asset, asset_amount: quantity * UNIT };
}

function invoice(seed: number, sats: number, expiresInMinutes: number): InvoiceSummary {
  return {
    bolt11: bolt11(seed, sats),
    amount_sats: sats,
    payment_hash: hex(seed + 1),
    expires_at: now() + expiresInMinutes * 60,
    min_final_cltv_delta: 80,
    payee_pubkey: "03" + hex(seed + 2),
    description: "EvrLight swap (demo)",
  };
}

function purchase(
  n: number,
  state: BuyerState,
  o: Offer,
  quantity: number,
  startedMinutesAgo: number,
  updatedMinutesAgo: number,
  over: Partial<BuyerSwap>,
  log: [number, string][],
): Record_<BuyerSwap> {
  return {
    swap: {
      id: hex(5000 + n, 32),
      network: "testnet",
      state,
      created_at: minutesAgo(startedMinutesAgo),
      updated_at: minutesAgo(updatedMinutesAgo),
      offer: o,
      service_pubkey: hex(5100 + n),
      nostr_pubkey: hex(5200 + n),
      quantity,
      asset_amount: Math.round(quantity * UNIT),
      evr_amount: o.evr_bundle_amount * UNIT,
      price: price(o, quantity),
      destination: walletAddress(5300 + n),
      htlc: { payment_hash: hex(5400 + n), buyer_pubkey: "02" + hex(5500 + n), refund_pubkey: o.refund_pubkey, timelock: HEIGHT + 60 + (n % 9) * 23 },
      htlc_address: contractAddress(5600 + n),
      accept_sent_at: minutesAgo(startedMinutesAgo),
      accept_sends: 1,
      invoice: null,
      funding: null,
      funding_confirmations: 0,
      claim_txid: null,
      claim_fee: null,
      outcome: null,
      attention: null,
      last_problem: null,
      dismissed: false,
      ...over,
    },
    history: history(log),
  };
}

function demoPurchases(): Record_<BuyerSwap>[] {
  const p1 = price(OFFER_SILVER, 3).total_sats;
  return [
    purchase(1, "waiting_for_payment", OFFER_SILVER, 3, 4, 3, { invoice: invoice(6101, p1, 52) }, [
      [4, "Asked the seller for an invoice."],
      [3.4, `The seller answered with an invoice for ${p1.toLocaleString("en-US")} sats.`],
      [3.4, "Checked the invoice: the amount, payment hash and deadline match the contract."],
    ]),
    purchase(
      2,
      "deposit_seen",
      OFFER_PASS,
      1,
      14,
      1,
      {
        invoice: invoice(6102, price(OFFER_PASS, 1).total_sats, 46),
        funding: funding(6202, OFFER_PASS.asset_name, 1),
        funding_confirmations: 0,
        last_problem: "The Evrmore node did not answer. Trying again in a few seconds.",
      },
      [
        [14, "Asked the seller for an invoice."],
        [13, "The seller answered with an invoice for 15,002 sats."],
        [6, "The seller locked 1 TOLLAND_PASS in the contract. Waiting for 1 confirmation."],
      ],
    ),
    purchase(
      3,
      "claiming",
      OFFER_FERRY,
      500,
      22,
      0.5,
      {
        invoice: invoice(6103, price(OFFER_FERRY, 500).total_sats, 38),
        funding: funding(6203, OFFER_FERRY.asset_name, 500),
        funding_confirmations: 1,
        claim_txid: hex(6303),
        claim_fee: 400_000,
      },
      [
        [22, "Asked the seller for an invoice."],
        [21, "The seller answered with an invoice for 1,502 sats."],
        [9, "The seller locked 500 FERRYTOKEN in the contract. Waiting for 1 confirmation."],
        [2, "The deposit has 1 confirmation."],
        [0.5, "Sent the claim transaction. Waiting for it to confirm."],
      ],
    ),
    purchase(
      4,
      "completed",
      OFFER_SILVER,
      10,
      60 * 26,
      60 * 25.5,
      {
        invoice: invoice(6104, price(OFFER_SILVER, 10).total_sats, -60 * 25),
        funding: funding(6204, OFFER_SILVER.asset_name, 10),
        funding_confirmations: 1530,
        claim_txid: hex(6304),
        claim_fee: 400_000,
        outcome: "The asset was claimed to your address. The seller has collected the payment.",
      },
      [
        [60 * 26, "Asked the seller for an invoice."],
        [60 * 26 - 1, "The seller answered with an invoice for 12,002 sats."],
        [60 * 26 - 8, "The seller locked 10 NORTHFIELD/SILVER_ROUND in the contract."],
        [60 * 26 - 12, "Sent the claim transaction."],
        [60 * 25.5, "The claim confirmed. Purchase completed."],
      ],
    ),
    purchase(
      5,
      "expired",
      OFFER_PASS,
      1,
      60 * 50,
      60 * 49,
      { invoice: invoice(6105, price(OFFER_PASS, 1).total_sats, -60 * 49), outcome: "The invoice expired before it was paid. Nothing was paid." },
      [
        [60 * 50, "Asked the seller for an invoice."],
        [60 * 50 - 1, "The seller answered with an invoice for 15,002 sats."],
        [60 * 49, "The invoice expired without a payment."],
      ],
    ),
    purchase(
      6,
      "disputed",
      OFFER_FERRY,
      400,
      75,
      31,
      {
        invoice: invoice(6106, price(OFFER_FERRY, 400).total_sats, -15),
        funding: funding(6206, OFFER_FERRY.asset_name, 40),
        funding_confirmations: 28,
        attention:
          "The seller's deposit does not match what was agreed: it holds 40 FERRYTOKEN instead of 400. The app will not claim it. Your payment stays pending and returns to your wallet when the hold runs out. Do not send this seller anything else.",
      },
      [
        [75, "Asked the seller for an invoice."],
        [74, "The seller answered with an invoice for 1,202 sats."],
        [33, "A deposit appeared at the contract address."],
        [31, "The deposit holds 40 FERRYTOKEN, not the 400 agreed. Not claiming."],
      ],
    ),
    purchase(
      7,
      "failed",
      OFFER_FERRY,
      120,
      60 * 5,
      60 * 5 - 2,
      { accept_sends: 3, outcome: "The seller did not answer. Nothing was paid.", dismissed: true },
      [
        [60 * 5, "Asked the seller for an invoice."],
        [60 * 5 - 1, "No answer yet. Asked again."],
        [60 * 5 - 2, "The seller did not answer. Stopped."],
      ],
    ),
    purchase(
      8,
      "refund_pending",
      OFFER_SILVER,
      2,
      60 * 3,
      40,
      {
        invoice: invoice(6108, price(OFFER_SILVER, 2).total_sats, -120),
        outcome: "The seller did not lock the asset in time. The held payment is on its way back to your wallet.",
      },
      [
        [60 * 3, "Asked the seller for an invoice."],
        [60 * 3 - 1, "The seller answered with an invoice for 2,402 sats."],
        [40, "No deposit appeared before the deadline. Waiting for the payment to be released."],
      ],
    ),
  ];
}

function sale(
  n: number,
  state: SellerState,
  quantity: number,
  startedMinutesAgo: number,
  updatedMinutesAgo: number,
  over: Partial<SellerSwap>,
  log: [number, string][],
): Record_<SellerSwap> {
  const p = price(OFFER_MINE, quantity).total_sats;
  return {
    swap: {
      id: hex(8000 + n, 32),
      network: "testnet",
      state,
      created_at: minutesAgo(startedMinutesAgo),
      updated_at: minutesAgo(updatedMinutesAgo),
      listing_id: hex(9001, 32),
      offer: OFFER_MINE,
      buyer_pubkey: hex(8100 + n),
      quantity,
      asset_amount: quantity * UNIT,
      evr_amount: UNIT,
      price_sats: p,
      htlc: { payment_hash: hex(8200 + n), buyer_pubkey: "03" + hex(8300 + n), refund_pubkey: OFFER_MINE.refund_pubkey, timelock: HEIGHT + 40 + n * 17 },
      htlc_address: contractAddress(8400 + n),
      invoice: bolt11(8500 + n, p),
      pay_deadline: minutesAgo(startedMinutesAgo) + 15 * 60,
      funding: null,
      funding_fee: null,
      funding_height: null,
      claim_txid: null,
      refund_txid: null,
      void_txid: null,
      outcome: null,
      attention: null,
      last_problem: null,
      ...over,
    },
    history: history(log),
  };
}

function demoSales(): Record_<SellerSwap>[] {
  return [
    sale(1, "waiting_for_payment", 5, 6, 6, {}, [[6, "A buyer asked for 5 HARBOUR_CREDIT. Sent an invoice for 202 sats."]]),
    sale(2, "payment_held", 12, 5, 0.3, { last_problem: "Evrmore Core was busy and did not sign the deposit. Trying again." }, [
      [5, "A buyer asked for 12 HARBOUR_CREDIT. Sent an invoice for 482 sats."],
      [1, "The buyer's payment arrived and is being held."],
    ]),
    sale(3, "waiting_for_claim", 25, 19, 7, { funding: funding(8603, "HARBOUR_CREDIT", 25), funding_fee: 520_000, funding_height: HEIGHT - 5 }, [
      [19, "A buyer asked for 25 HARBOUR_CREDIT. Sent an invoice for 1,002 sats."],
      [12, "The buyer's payment arrived and is being held."],
      [11, "Locked 25 HARBOUR_CREDIT and 1 EVR in the contract."],
      [7, "The deposit confirmed. Waiting for the buyer to claim."],
    ]),
    sale(
      4,
      "completed",
      50,
      60 * 30,
      60 * 29.6,
      {
        funding: funding(8604, "HARBOUR_CREDIT", 50),
        funding_fee: 520_000,
        funding_height: HEIGHT - 1780,
        claim_txid: hex(8704),
        outcome: "The buyer claimed the asset and the payment of 2,002 sats was collected.",
      },
      [
        [60 * 30, "A buyer asked for 50 HARBOUR_CREDIT. Sent an invoice for 2,002 sats."],
        [60 * 30 - 4, "The buyer's payment arrived and is being held."],
        [60 * 30 - 5, "Locked 50 HARBOUR_CREDIT and 1 EVR in the contract."],
        [60 * 30 - 20, "The buyer claimed the asset."],
        [60 * 29.6, "Collected the payment. Sale completed."],
      ],
    ),
    sale(
      5,
      "refunded",
      8,
      60 * 54,
      60 * 51,
      {
        funding: funding(8605, "HARBOUR_CREDIT", 8),
        funding_fee: 520_000,
        funding_height: HEIGHT - 3230,
        refund_txid: hex(8705),
        outcome: "The buyer did not claim the asset before the deadline. The asset is back in your wallet and the buyer's payment was released to them.",
      },
      [
        [60 * 54, "A buyer asked for 8 HARBOUR_CREDIT. Sent an invoice for 322 sats."],
        [60 * 54 - 3, "The buyer's payment arrived and is being held."],
        [60 * 54 - 4, "Locked 8 HARBOUR_CREDIT and 1 EVR in the contract."],
        [60 * 51 + 10, "The deadline passed without a claim. Taking the asset back."],
        [60 * 51, "The asset is back in your wallet. Released the buyer's payment."],
      ],
    ),
    sale(
      6,
      "failed",
      30,
      95,
      58,
      {
        funding: funding(8606, "HARBOUR_CREDIT", 30),
        funding_fee: 520_000,
        funding_height: HEIGHT - 80,
        claim_txid: hex(8706),
        attention:
          "The buyer claimed the asset, but your Lightning node refused to collect the payment (it answered: invoice not found). Check that this is the same LND node that created the invoice. The payment can only be collected until the hold runs out.",
        last_problem: "LND answered: invoice not found.",
      },
      [
        [95, "A buyer asked for 30 HARBOUR_CREDIT. Sent an invoice for 1,202 sats."],
        [90, "The buyer's payment arrived and is being held."],
        [89, "Locked 30 HARBOUR_CREDIT and 1 EVR in the contract."],
        [60, "The buyer claimed the asset."],
        [58, "The Lightning node would not collect the payment."],
      ],
    ),
    sale(7, "voiding", 4, 48, 2, { funding: funding(8607, "HARBOUR_CREDIT", 4), funding_fee: 520_000, funding_height: null, void_txid: hex(8707) }, [
      [48, "A buyer asked for 4 HARBOUR_CREDIT. Sent an invoice for 162 sats."],
      [3, "The buyer's payment was withdrawn before the deposit confirmed. Cancelling the deposit."],
    ]),
    sale(8, "cancelled", 2, 60 * 8, 60 * 8 - 15, { outcome: "The buyer did not pay in time. Nothing was deposited." }, [
      [60 * 8, "A buyer asked for 2 HARBOUR_CREDIT. Sent an invoice for 82 sats."],
      [60 * 8 - 15, "No payment arrived before the invoice ran out. Cancelled."],
    ]),
  ];
}

function demoListings(): Listing[] {
  const base = {
    network: "testnet" as const,
    nostr_pubkey: hex(307),
    seller_pubkey: MY_PUBKEY,
    evr_bundle_amount: 1,
    fee: 1,
  };
  return [
    { ...base, id: hex(9001, 32), created_at: minutesAgo(60 * 56), status: "active", asset_name: "HARBOUR_CREDIT", asset_units: 0, min_quantity: 1, max_quantity: 100, sats_per_unit: 40, expires_at: now() + 60 * 60 * 20, current_offer_id: OFFER_MINE.offer_id, last_published_at: minutesAgo(3), note: null, sales_completed: 1 },
    { ...base, id: hex(9002, 32), created_at: minutesAgo(60 * 3), status: "paused", asset_name: "DOCKSIDE/PASS", asset_units: 0, min_quantity: 1, max_quantity: 3, sats_per_unit: 21000, expires_at: null, current_offer_id: null, last_published_at: minutesAgo(48), note: "Paused: the wallet holds less than the smallest quantity. It resumes when there is stock.", sales_completed: 0 },
    { ...base, id: hex(9003, 32), created_at: minutesAgo(60 * 24 * 4), status: "cancelled", asset_name: "TIDEWATER.NOTE", asset_units: 0, min_quantity: 0.5, max_quantity: 20, sats_per_unit: 2600, expires_at: null, current_offer_id: null, last_published_at: minutesAgo(60 * 24 * 3), note: "Withdrawn by you.", sales_completed: 3 },
    { ...base, id: hex(9004, 32), created_at: minutesAgo(60 * 24 * 9), status: "expired", asset_name: "HARBOUR_CREDIT", asset_units: 0, min_quantity: 10, max_quantity: 500, sats_per_unit: 38, expires_at: minutesAgo(60 * 24 * 8), current_offer_id: null, last_published_at: minutesAgo(60 * 24 * 8 + 10), note: null, sales_completed: 0 },
  ];
}

const DEMO_WALLET: WalletAssets = {
  evr_balance: 2_650_000_000,
  assets: [
    { name: "DOCKSIDE/PASS", amount: 0.5 * UNIT },
    { name: "HARBOUR_CREDIT", amount: 1480 * UNIT },
    { name: "TIDEWATER.NOTE", amount: 250.5 * UNIT },
  ],
};

const DEFAULT_RELAYS = ["wss://relay.one.example", "wss://relay.two.example", "wss://relay.three.example", "wss://relay.four.example"];

function demoSettings(scenario: ScenarioId): Settings {
  const selling = scenario !== "setup";
  return {
    network: "testnet",
    evrmore_rpc_url: selling ? "http://127.0.0.1:18819/" : "https://evr-rpc-testnet.evrmorecoin.org/rpc/",
    evrmore_rpc_user: selling ? "evrlight" : "",
    has_evrmore_rpc_password: selling,
    wallet_enabled: selling,
    lightning_mode: "own",
    managed_bitcoin_chain: "testnet4",
    lnd_rest_url: selling ? "https://127.0.0.1:8080" : "",
    lnd_tls_cert_pem: selling ? "-----BEGIN CERTIFICATE-----\n(demo text, not a certificate)\n-----END CERTIFICATE-----" : "",
    lnd_tls_public_ca: false,
    has_lnd_macaroon: selling,
    relays: [...DEFAULT_RELAYS],
    min_funding_confirmations: 1,
  };
}

// ---------------------------------------------------------------------------

interface State {
  scenario: ScenarioId;
  settings: Settings;
  identity: Identity | null;
  /** The identity's pretend profile "on the relays". */
  profile: Profile | null;
  /** The pretend price suggestions, one per asset, and when each was last "sent". */
  suggestions: { wish: PriceSuggestion; at: number }[];
  seedBackedUp: boolean;
  managed: {
    installed: boolean;
    createdAt: number | null;
    seedBackedUp: boolean;
    fundedAt: number | null;
    channels: (ManagedLndChannel & { openedAt: number })[];
    peers: string[];
    /** Pretend payments by purchase id. */
    paid: Record<string, number>;
  };
  purchases: Record_<BuyerSwap>[];
  sales: Record_<SellerSwap>[];
  listings: Listing[];
}

function initialState(scenario: ScenarioId): State {
  const firstRun = scenario === "setup";
  return {
    scenario,
    settings: demoSettings(scenario),
    identity: firstRun ? null : MY_IDENTITY,
    profile: firstRun ? null : MY_PROFILE,
    suggestions: [],
    seedBackedUp: false,
    managed: { installed: false, createdAt: null, seedBackedUp: false, fundedAt: null, channels: [], peers: [], paid: {} },
    purchases: firstRun ? [] : demoPurchases(),
    sales: firstRun ? [] : demoSales(),
    listings: firstRun ? [] : demoListings(),
  };
}

const BUYER_DONE: BuyerState[] = ["completed", "failed", "expired"];
const SELLER_DONE: SellerState[] = ["completed", "refunded", "cancelled"];

export function createDemoBackend(): { backend: Backend; controls: DemoControls } {
  let state = initialState("ready");
  const handlers = new Set<(event: ChangeEvent) => void>();
  const emit = (...kinds: ChangeEvent["what"][]) => kinds.forEach((what) => handlers.forEach((h) => h({ what })));

  /**
 * Demo capacity, in the shape the real command returns: most of the inbound
 * in one unannounced channel, as a liquidity provider would leave it.
 */
function demoCapacity() {
  return { receivable_sats: 480_000, largest_single_sats: 300_000, sendable_sats: 120_000, unannounced_sats: 300_000, channels: 2 };
}

function relays(): RelayStatus[] {
    const down = state.scenario === "trouble";
    return state.settings.relays.map((url, i) => {
      const position = down ? 2 : i % 4;
      const relayState: RelayStatus["state"] = position === 2 ? "disconnected" : position === 3 ? "connecting" : "connected";
      return {
        url,
        state: relayState,
        last_error: relayState === "disconnected" ? "The relay closed the connection. Trying again in 30 seconds." : null,
        events_received: relayState === "connected" ? 212 - i * 57 : relayState === "disconnected" ? 14 : 0,
        events_rejected: relayState === "connected" ? i * 2 : 0,
        reconnects: relayState === "disconnected" ? 6 : i,
      };
    });
  }

  function status(): AppStatus {
    const s = state.scenario;
    const selling = s !== "setup";
    const trouble = s === "trouble";
    const active_purchases = state.purchases.filter((p) => !BUYER_DONE.includes(p.swap.state) && !p.swap.dismissed).length;
    const active_sales = state.sales.filter((x) => !SELLER_DONE.includes(x.swap.state)).length;
    const needs_attention =
      state.purchases.filter((p) => p.swap.attention !== null).length + state.sales.filter((x) => x.swap.attention !== null).length;

    const sell_blockers: string[] = [];
    if (!selling) {
      sell_blockers.push("Connect your own Evrmore Core node and turn on “This node has a wallet I want to sell from”. The public node cannot hold your assets.");
      sell_blockers.push("Connect your LND node (REST URL, TLS certificate and macaroon).");
    }
    if (!state.identity) sell_blockers.push("Create a Nostr identity so buyers can tell your listings are yours.");
    if (trouble) {
      sell_blockers.push("The Evrmore node is not answering.");
      sell_blockers.push("The Lightning node has not finished syncing.");
    }

    const managed = state.settings.lightning_mode === "managed";
    return {
      network: state.settings.network,
      version: "0.1.0-demo",
      chain: trouble
        ? { configured: true, ok: false, error: "The Evrmore node did not answer (connection refused). Check the RPC URL and that the node is running.", url: state.settings.evrmore_rpc_url, height: null, chain: null, address_index: null }
        : { configured: true, ok: true, error: null, url: state.settings.evrmore_rpc_url, height: HEIGHT, chain: state.settings.network === "regtest" ? "regtest" : "test", address_index: true },
      wallet: !selling
        ? { configured: false, ok: false, error: null, evr_balance: null }
        : trouble
          ? { configured: true, ok: false, error: "The wallet cannot be read while the Evrmore node is not answering.", evr_balance: null }
          : { configured: true, ok: true, error: null, evr_balance: DEMO_WALLET.evr_balance },
      lightning: !selling
        ? { configured: false, managed, ok: false, error: null, alias: null, network: null, synced: null, block_height: null, best_header_timestamp: null, capacity: null }
        : trouble
          ? { configured: true, managed, ok: false, error: "The Lightning node is still catching up with the Bitcoin network.", alias: "demo-lnd", network: "testnet", synced: false, block_height: 4_511_208, best_header_timestamp: now() - 9 * 86400, capacity: demoCapacity(), waiting: true }
          : { configured: true, managed, ok: true, error: null, alias: "demo-lnd", network: "testnet", synced: true, block_height: 4_512_377, best_header_timestamp: now() - 400, capacity: null },
      relays: relays(),
      identity: state.identity,
      keychain_ok: !trouble,
      seed_backed_up: state.seedBackedUp,
      sell_blockers,
      active_purchases,
      active_sales,
      needs_attention,
    };
  }

  function managedStatus(): ManagedLndStatus {
    const m = state.managed;
    const selected = state.settings.lightning_mode === "managed";
    const available = state.settings.network === "testnet";
    const age = m.createdAt === null ? 0 : Date.now() - m.createdAt;
    // The pretend node "syncs" for twenty seconds after its wallet is made.
    const stage = !available
      ? "unavailable"
      : !selected
        ? "not_selected"
        : !m.installed
          ? "not_installed"
          : m.createdAt === null
            ? "no_wallet"
            : age < 4_000
              ? "starting"
              : age < 20_000
                ? "syncing"
                : "ready";
    const answering = stage === "syncing" || stage === "ready";
    return {
      selected,
      available,
      unavailable_reason: available ? null : "The built-in Lightning node is only offered on testnet.",
      bitcoin_chain: state.settings.managed_bitcoin_chain,
      lnd_version: "v0.0.0-demo",
      download_url: "https://example.invalid/demo-only/lnd.zip",
      installed: m.installed,
      wallet_exists: m.createdAt !== null,
      stage,
      error: null,
      block_height: answering ? (stage === "ready" ? 4_512_377 : 2_100_000 + Math.floor(age / 10)) : null,
      best_header_timestamp: answering ? (stage === "ready" ? now() - 400 : now() - 3 * 365 * 86400 + Math.floor(age) * 4000) : null,
      pubkey: answering ? "02" + hex(777, 64) : null,
      seed_backed_up: m.seedBackedUp,
      data_dir: "(demo) no folder is used",
      channel_backup_file: "(demo) no file is written",
    };
  }

  function findOffer(publisher: string, offerId: string): DemoOffer | undefined {
    return DEMO_OFFERS.find((d) => d.publisher === publisher && d.offer.offer_id === offerId);
  }

  function checkQuantity(d: DemoOffer, quantity: number): string | null {
    if (d.mine) return "This is your own listing.";
    if (d.availability !== "open" && d.availability !== "stale") return "This listing can no longer be taken.";
    if (!(quantity >= d.offer.asset_min_amount && quantity <= d.offer.asset_max_amount)) {
      return `This seller accepts between ${d.offer.asset_min_amount} and ${d.offer.asset_max_amount} ${d.offer.asset_name} per purchase.`;
    }
    return null;
  }

  function normaliseAddress(address: string): string | Error {
    const a = address.trim();
    if (/^[Ee][1-9A-HJ-NP-Za-km-z]{25,34}$/.test(a)) {
      return new Error("This looks like an Evrmore mainnet address. This application is on testnet, so use a testnet address.");
    }
    if (!/^[mn2][1-9A-HJ-NP-Za-km-z]{25,34}$/.test(a)) return new Error("This is not an Evrmore testnet address.");
    return a;
  }

  const chainHeight = () => (state.scenario === "trouble" ? null : HEIGHT);

  const backend: Backend = {
    getStatus: () => delay(status()),
    getSettings: () => delay(state.settings),
    saveSettings(update: SettingsUpdate) {
      if (!/^https?:\/\//i.test(update.evrmore_rpc_url)) return fail("The Evrmore RPC URL must start with http:// or https://.");
      if (update.relays.length === 0) return fail("Add at least one relay. Without a relay no listings can be seen or published.");
      state.settings = {
        network: update.network,
        evrmore_rpc_url: update.evrmore_rpc_url,
        evrmore_rpc_user: update.evrmore_rpc_user,
        has_evrmore_rpc_password:
          update.evrmore_rpc_password === undefined || update.evrmore_rpc_password === null
            ? state.settings.has_evrmore_rpc_password
            : update.evrmore_rpc_password !== "",
        wallet_enabled: update.wallet_enabled,
        lightning_mode: update.lightning_mode,
        managed_bitcoin_chain: update.managed_bitcoin_chain ?? state.settings.managed_bitcoin_chain,
        lnd_rest_url: update.lnd_rest_url,
        lnd_tls_cert_pem: update.lnd_tls_cert_pem,
        lnd_tls_public_ca: update.lnd_tls_public_ca,
        has_lnd_macaroon:
          update.lnd_macaroon_hex === undefined || update.lnd_macaroon_hex === null
            ? state.settings.has_lnd_macaroon
            : update.lnd_macaroon_hex !== "",
        relays: [...update.relays],
        min_funding_confirmations: update.min_funding_confirmations,
      };
      emit("status");
      return delay(state.settings, 500);
    },
    refreshNow: () => delay(undefined, 600),
    profileInfo: () => delay({ name: null, can_open: true, why_not: null }, 100),
    openProfile: (name) => (/^[a-z][a-z0-9-]{0,19}$/.test(name) ? delay(undefined, 500) : fail("A profile name must be 1 to 20 lowercase letters, digits or hyphens, starting with a letter.")),

    listOffers: () => delay(DEMO_OFFERS.map(marketOffer)),
    quoteOffer(publisher, offerId, quantity) {
      const d = findOffer(publisher, offerId);
      if (!d) return fail("This listing is no longer available.");
      const problem = checkQuantity(d, quantity);
      if (problem) return fail(problem);
      return delay({
        price: price(d.offer, quantity),
        asset_amount: Math.round(quantity * UNIT),
        evr_bundle: d.offer.evr_bundle_amount * UNIT,
        claim_fee_estimate: 400_000,
      });
    },
    checkAddress(address) {
      const result = normaliseAddress(address);
      return result instanceof Error ? fail(result.message) : delay(result);
    },
    startPurchase(publisher, offerId, quantity, destination) {
      const d = findOffer(publisher, offerId);
      if (!d) return fail("This listing is no longer available.");
      const problem = checkQuantity(d, quantity);
      if (problem) return fail(problem);
      const address = normaliseAddress(destination);
      if (address instanceof Error) return fail(address.message);

      const n = 40 + state.purchases.length;
      const record = purchase(n, "contacting_seller", d.offer, quantity, 0, 0, { destination: address, htlc_address: "" }, [
        [0, "Asked the seller for an invoice."],
      ]);
      state.purchases.push(record);
      emit("swaps", "status");

      // One scripted step so the invoice screen can be seen. A stale listing gets no answer.
      const total = record.swap.price.total_sats;
      window.setTimeout(
        () => {
          const at = now();
          if (d.availability === "stale") {
            record.swap.state = "failed";
            record.swap.outcome = "The seller did not answer. Nothing was paid.";
            record.history.push({ at, message: "The seller did not answer. Stopped." });
          } else {
            record.swap.state = "waiting_for_payment";
            record.swap.invoice = invoice(6900 + n, total, 60);
            record.swap.htlc_address = contractAddress(5600 + n);
            record.history.push({ at, message: `The seller answered with an invoice for ${total.toLocaleString("en-US")} sats.` });
            record.history.push({ at, message: "Checked the invoice: the amount, payment hash and deadline match the contract." });
          }
          record.swap.updated_at = at;
          emit("swaps", "status");
        },
        d.availability === "stale" ? 7000 : 2600,
      );
      return delay(record.swap, 400);
    },
    listPurchases: () => delay(state.purchases.map((p) => p.swap)),
    getPurchase(id) {
      const record = state.purchases.find((p) => p.swap.id === id);
      return record ? delay({ swap: record.swap, history: record.history, chain_height: chainHeight() }) : fail("This purchase could not be found.");
    },
    dismissPurchase(id) {
      const record = state.purchases.find((p) => p.swap.id === id);
      if (!record) return fail("This purchase could not be found.");
      record.swap.dismissed = true;
      emit("swaps", "status");
      return delay(undefined);
    },

    walletAssets: () => (state.scenario === "trouble" ? fail("The wallet cannot be read while the Evrmore node is not answering.") : delay(DEMO_WALLET)),
    preflightListing(listing: NewListing) {
      const held = DEMO_WALLET.assets.find((a) => a.name === listing.asset_name);
      if (!held) return fail("The wallet does not hold this asset.");
      const fee = listing.reference_page_compatible ? 1 : 0;
      const priceFor = (q: number) => Math.ceil(q * listing.sats_per_unit) + listing.evr_bundle_price_sats + fee;
      const result: ListingPreflight = {
        asset_balance: held.amount,
        evr_balance: DEMO_WALLET.evr_balance,
        min_price_sats: priceFor(listing.min_quantity),
        max_price_sats: priceFor(listing.max_quantity),
        capacity: null,
        sellable_sats: Math.min(priceFor(listing.max_quantity), priceFor(held.amount / UNIT)),
        estimated_deposit_fee: 520_000,
        warnings: [],
      };
      if (listing.max_quantity * UNIT > held.amount) {
        result.warnings.push(`The wallet holds less ${listing.asset_name} than the largest quantity. Buyers asking for more than you hold will be turned away.`);
      }
      if (listing.min_quantity * UNIT > held.amount) {
        result.warnings.push("The wallet holds less than the smallest quantity, so this listing would start paused.");
      }
      result.warnings.push("This macaroon cannot read channel balances, so the app cannot check that your Lightning node can receive the largest payment.");
      return delay(result, 450);
    },
    previewListingAnnouncement(listing: NewListing) {
      const quantity =
        listing.min_quantity === listing.max_quantity ? `${listing.min_quantity} per sale` : `${listing.min_quantity} to ${listing.max_quantity} per sale`;
      return delay(
        `Selling ${listing.asset_name} on Evrmore testnet: ${quantity}, at ${listing.sats_per_unit} sats each, paid over Bitcoin Lightning (test network) using EvrLight.\n\nTESTNET: these are test assets and test coins. They have no real value.\n\nThis note is an announcement only and cannot be bought from. To buy, open the listing in EvrLight Desktop or on the EvrLight buyer page, connected to a relay this note is on.`,
        250,
      );
    },
    createListing(listing: NewListing) {
      if (!DEMO_WALLET.assets.some((a) => a.name === listing.asset_name)) return fail("The wallet does not hold this asset.");
      const created: Listing = {
        id: hex(9100 + state.listings.length, 32),
        network: state.settings.network,
        created_at: now(),
        status: "active",
        asset_name: listing.asset_name,
        asset_units: 0,
        min_quantity: listing.min_quantity,
        max_quantity: listing.max_quantity,
        sats_per_unit: listing.sats_per_unit,
        evr_bundle_amount: listing.evr_bundle_amount,
        fee: listing.reference_page_compatible ? 1 : 0,
        expires_at: listing.valid_for_secs === null ? null : now() + listing.valid_for_secs,
        current_offer_id: hex(9200 + state.listings.length, 32),
        nostr_pubkey: hex(9300 + state.listings.length),
        seller_pubkey: MY_PUBKEY,
        last_published_at: now(),
        note: null,
        sales_completed: 0,
        announce: listing.announce === true,
        announcement_id: listing.announce === true ? hex(9400 + state.listings.length) : null,
      };
      state.listings.push(created);
      emit("market");
      return delay(created, 700);
    },
    cancelListing(id) {
      const listing = state.listings.find((l) => l.id === id);
      if (!listing) return fail("This listing could not be found.");
      listing.status = "cancelled";
      listing.current_offer_id = null;
      listing.note = "Withdrawn by you.";
      emit("market");
      return delay(listing, 400);
    },
    listListings: () => delay(state.listings),
    sellingCapacity() {
      const capacity = demoCapacity();
      const listings = state.listings
        .filter((l) => l.status === "active")
        .map((l) => {
          const held = DEMO_WALLET.assets.find((a) => a.name === l.asset_name)?.amount ?? 0;
          const extra = 1 + l.evr_bundle_amount;
          const listing_max_sats = Math.ceil(l.max_quantity * l.sats_per_unit + extra);
          const deliverable_sats = Math.min(listing_max_sats, Math.ceil((held / UNIT) * l.sats_per_unit + extra));
          const sellable_sats = Math.min(deliverable_sats, capacity.largest_single_sats);
          return {
            listing_id: l.id,
            asset_name: l.asset_name,
            inventory: held,
            listing_max_sats,
            deliverable_sats,
            sellable_sats,
            limit:
              sellable_sats < deliverable_sats
                ? ("lightning" as const)
                : deliverable_sats < listing_max_sats
                  ? ("inventory" as const)
                  : ("listing" as const),
          };
        });
      return delay({ capacity, listings, sellable_sats: Math.max(0, ...listings.map((l) => l.sellable_sats)) });
    },
    listSales: () => delay(state.sales.map((s) => s.swap)),
    getSale(id) {
      const record = state.sales.find((s) => s.swap.id === id);
      return record ? delay({ swap: record.swap, history: record.history, chain_height: chainHeight() }) : fail("This sale could not be found.");
    },

    getIdentity: () => delay(state.identity),
    createIdentity() {
      state.identity = MY_IDENTITY;
      emit("status");
      return delay(MY_IDENTITY, 400);
    },
    importIdentity(secret) {
      if (!/^(nsec1[02-9ac-hj-np-z]{20,}|[0-9a-fA-F]{64})$/.test(secret.trim())) {
        return fail("This is not a Nostr secret key. It should start with nsec1 or be 64 hex characters.");
      }
      state.identity = MY_IDENTITY;
      emit("status");
      return delay(MY_IDENTITY, 400);
    },
    revealIdentitySecret: () =>
      state.identity ? delay("nsec1-demo-placeholder-not-a-real-key", 300) : fail("No identity is set up."),
    removeIdentity() {
      state.identity = null;
      emit("status");
      return delay(undefined, 300);
    },
    getOwnProfile: () => delay(state.identity ? state.profile : null, 200),
    publishProfile(name, about) {
      if (!state.identity) return fail("Create an identity first.");
      state.profile = { ...(state.profile ?? MY_PROFILE), name, display_name: name, about, updated_at: now() };
      emit("market");
      return delay(undefined, 800);
    },

    // Pretend price suggestions: nothing is published anywhere.
    listPriceSuggestions() {
      const all = DEMO_SUGGESTIONS.map((d) =>
        marketSuggestion({ coin: d.coin, exchange_rate: UNIT / d.satsPerUnit, qty: d.qty }, d.publisher, d.minutesAgo * 60, false, d.client),
      );
      state.suggestions.forEach((s, i) => {
        all.unshift(marketSuggestion(s.wish, hex(7100 + i), now() - s.at, true, "evrlight-desktop"));
      });
      const mine = state.suggestions.map((s) => s.wish).sort((a, b) => a.coin.localeCompare(b.coin));
      return delay({ mine, max_own: 10, all }, 200);
    },
    publishPriceSuggestion(asset, satsPerUnit, quantity) {
      if (!(satsPerUnit > 0) || !(quantity >= 1)) return fail("That price or quantity is outside what the network allows.");
      const wish = { coin: asset.trim(), exchange_rate: UNIT / satsPerUnit, qty: quantity };
      const existing = state.suggestions.find((s) => s.wish.coin === wish.coin);
      if (existing) {
        existing.wish = wish;
        existing.at = now();
      } else if (state.suggestions.length >= 10) {
        return fail("At most 10 price suggestions can be kept going at once; stop one of them first.");
      } else {
        state.suggestions.push({ wish, at: now() });
      }
      emit("market");
      // With every relay down, the real backend keeps the suggestion and reports no acceptances.
      return delay(state.scenario === "trouble" ? 0 : 3, 700);
    },
    clearPriceSuggestion(asset) {
      state.suggestions = state.suggestions.filter((s) => s.wish.coin !== asset);
      emit("market");
      return delay(undefined, 400);
    },

    // Pretend built-in node: no download, no process, no wallet. Demo data only.
    managedLndStatus: () => delay(managedStatus(), 150),
    managedLndInstall() {
      if (state.settings.lightning_mode !== "managed") return fail("Choose the built-in Lightning node in Settings and save first.");
      state.managed.installed = true;
      emit("status");
      return delay(managedStatus(), 1500);
    },
    managedLndCreateWallet() {
      if (!state.managed.installed) return fail("LND has not been downloaded yet.");
      if (state.managed.createdAt !== null) return fail("This Lightning node already has a wallet.");
      state.managed.createdAt = Date.now();
      state.managed.seedBackedUp = false;
      emit("status");
      return delay(DEMO_LND_WORDS, 900);
    },
    managedLndRevealSeed: () => (state.managed.createdAt === null ? fail("This Lightning node has no wallet yet.") : delay(DEMO_LND_WORDS, 300)),
    managedLndConfirmSeedBackedUp() {
      state.managed.seedBackedUp = true;
      emit("status");
      return delay(undefined);
    },
    // Pretend money: the demo "receives" 500,000 sats ten seconds after the
    // wallet screen is first opened, and channels "confirm" after ten more.
    managedLndWallet() {
      const m = state.managed;
      if (m.createdAt === null) return fail("The built-in Lightning node is not running.");
      if (m.fundedAt === null) m.fundedAt = Date.now() + 10_000;
      const arrived = Date.now() >= m.fundedAt;
      const confirmed = Date.now() >= m.fundedAt + 8_000;
      const channels = m.channels.map(({ openedAt, ...c }): ManagedLndChannel => {
        const open = Date.now() - openedAt > 10_000;
        return open ? { ...c, state: "active" } : { ...c, state: "opening", can_send_sats: 0, can_receive_sats: 0 };
      });
      const locked = m.channels.reduce((sum, c) => sum + c.capacity_sats + 250, 0);
      const usable = channels.filter((c) => c.state === "active");
      const wallet: ManagedLndWallet = {
        address: "tb1q-demo-address-not-real",
        confirmed_sats: confirmed ? 500_000 - locked : 0,
        unconfirmed_sats: arrived && !confirmed ? 500_000 : 0,
        pubkey: "02" + hex(777, 64),
        bitcoin_chain: state.settings.managed_bitcoin_chain,
        local_address: "02" + hex(777, 64) + "@127.0.0.1:9745",
        channels,
        connected_peers: [...m.peers],
        can_receive_sats: usable.reduce((sum, c) => sum + c.can_receive_sats, 0),
        can_send_sats: usable.reduce((sum, c) => sum + c.can_send_sats, 0),
        min_channel_sats: 20_000,
        max_channel_sats: 16_777_215,
        min_opener_remainder_sats: 10_000,
        funding_overhead_sats: 12_000,
        opener_overhead_sats: 8_400,
      };
      return delay(wallet, 200);
    },
    managedLndSuggestPeers: () =>
      delay(
        [
          { pubkey: "03" + hex(901, 64), alias: "demo-hub (not a real node)", address: "203.0.113.5:9735", channels: 9, last_update: now() - 86_400 },
          { pubkey: "02" + hex(902, 64), alias: "", address: "198.51.100.77:9735", channels: 3, last_update: now() - 40 * 86_400 },
        ],
        500,
      ),
    // Pretend history to match the pretend money: the "deposit", then one entry per channel.
    managedLndTransactions() {
      const m = state.managed;
      if (m.createdAt === null) return fail("The built-in Lightning node is not running.");
      const txs: ManagedLndTransaction[] = [];
      if (m.fundedAt !== null && Date.now() >= m.fundedAt + 8_000) {
        txs.push({
          txid: hex(6000),
          kind: "received",
          amount_sats: 500_000,
          fee_sats: 0,
          confirmations: 3,
          block_height: 164_100,
          timestamp: Math.floor(m.fundedAt / 1000),
          outputs: [{ address: "tb1q-demo-earlier-address", amount_sats: 500_000, ours: true }],
        });
      }
      m.channels.forEach((c, i) => {
        const open = Date.now() - c.openedAt > 10_000;
        txs.unshift({
          txid: c.channel_point.split(":")[0],
          kind: "channel_open",
          amount_sats: -(c.capacity_sats + 250),
          fee_sats: 250,
          confirmations: open ? 3 : 0,
          block_height: open ? 164_110 + i : null,
          timestamp: Math.floor(c.openedAt / 1000),
          outputs: [
            { address: "tb1p-demo-change-address", amount_sats: 500_000 - (i + 1) * (c.capacity_sats + 250), ours: true },
            { address: "tb1q-demo-channel-output", amount_sats: c.capacity_sats, ours: false },
          ],
        });
      });
      return delay(txs, 200);
    },
    managedLndConnectPeer(peer) {
      const key = peer.split("@")[0];
      if (!/^0[23][0-9a-f]{64}$/i.test(key) || !peer.includes("@")) return fail("After the @ give the node's address as host:port, for example 203.0.113.5:9735.");
      if (!state.managed.peers.includes(key)) state.managed.peers.push(key);
      return delay(undefined, 700);
    },
    // Pretend payments: nothing is sent anywhere. A "paid" purchase stays in flight.
    managedLndPurchasePayment(id) {
      const found = state.purchases.find((p) => p.swap.id === id);
      if (!found) return fail("That purchase was not found.");
      const amount = found.swap.price.total_sats;
      const available = state.settings.lightning_mode === "managed" && state.managed.createdAt !== null;
      const canSend = state.managed.channels.filter((c) => Date.now() - c.openedAt > 10_000).reduce((sum, c) => sum + c.can_send_sats, 0);
      const paid = id in state.managed.paid;
      const feeLimit = Math.max(10, Math.floor(amount / 50));
      const waiting = found.swap.state === "waiting_for_payment";
      const reason = !waiting
        ? "This purchase is past the point of paying."
        : canSend < amount + feeLimit
          ? `This node's channels can send ${canSend} sats; this purchase needs ${amount} plus up to ${feeLimit} in fees. Coins in the node's on-chain wallet do not count until they are in an open channel.`
          : null;
      return delay(
        {
          available,
          can_pay: available && !paid && reason === null,
          reason: paid ? null : reason,
          can_send_sats: available ? canSend : null,
          amount_sats: amount,
          fee_limit_sats: feeLimit,
          payment: paid ? { state: "in_flight" as const, amount_sats: amount, fee_sats: 0, failure: null } : null,
          payee_pubkey: found.swap.invoice?.payee_pubkey ?? null,
          route: available && !paid && reason === null ? { found: true, hops: 1 } : null,
        },
        200,
      );
    },
    managedLndPayPurchase(id) {
      const found = state.purchases.find((p) => p.swap.id === id);
      if (!found) return fail("That purchase was not found.");
      state.managed.paid[id] = Date.now();
      emit("swaps");
      return delay({ state: "in_flight" as const, amount_sats: found.swap.price.total_sats, fee_sats: 0, failure: null }, 900);
    },
    managedLndCheckPayout(bolt11) {
      const available = state.settings.lightning_mode === "managed" && state.managed.createdAt !== null;
      if (!available) {
        return delay({
          available: false,
          can_pay: false,
          reason: "Choose the built-in Lightning node in Settings and save first.",
          amount_sats: 0,
          fee_limit_sats: 0,
          can_send_sats: null,
          payee_pubkey: null,
          description: null,
          expires_at: null,
          route: null,
        });
      }
      // The demo reads nothing: any text starting lntb stands in for an
      // invoice of 25,000 sats.
      const looksLikeOne = /^lntb[0-9a-z]{20,}$/i.test(bolt11.trim());
      const amount_sats = 25_000;
      const fee_limit_sats = Math.max(10, Math.floor(amount_sats / 50));
      const canSend = state.managed.channels.filter((c) => c.state === "active").reduce((sum, c) => sum + c.can_send_sats, 0);
      const reason = !looksLikeOne
        ? "that is not a valid Lightning invoice (demo: any lntb... text is accepted)"
        : canSend < amount_sats + fee_limit_sats
          ? `This node's channels can send ${canSend} sats; this invoice needs ${amount_sats} plus up to ${fee_limit_sats} in fees. Coins in the node's on-chain wallet do not count until they are in an open channel.`
          : null;
      return delay({
        available: true,
        can_pay: reason === null,
        reason,
        amount_sats: looksLikeOne ? amount_sats : 0,
        fee_limit_sats: looksLikeOne ? fee_limit_sats : 0,
        can_send_sats: canSend,
        payee_pubkey: looksLikeOne ? "03" + hex(902, 64) : null,
        description: looksLikeOne ? "demo payout" : null,
        expires_at: looksLikeOne ? now() + 3600 : null,
        route: looksLikeOne && reason === null ? { found: true, hops: 2 } : null,
      });
    },
    managedLndPayOut(_bolt11, amountSats) {
      // Paying out moves the sats to the far side of a channel, which is
      // exactly where they have to be for the next buyer to pay this node.
      const channel = state.managed.channels.find((c) => c.state === "active" && c.can_send_sats >= amountSats);
      if (channel) {
        channel.can_send_sats -= amountSats;
        channel.can_receive_sats += amountSats;
      }
      emit("status");
      return delay({ state: "succeeded" as const, amount_sats: amountSats, fee_sats: 3, failure: null }, 900);
    },
    managedLndOpenChannel(peer, localSats, pushSats) {
      const key = peer.split("@")[0];
      const reserve = Math.floor(localSats / 100);
      if (!state.managed.peers.includes(key)) state.managed.peers.push(key);
      state.managed.channels.push({
        peer_pubkey: key,
        peer_alias: key === "03" + hex(901, 64) ? "demo-hub (not a real node)" : "",
        channel_point: hex(5000 + state.managed.channels.length, 64) + ":0",
        capacity_sats: localSats,
        can_send_sats: Math.max(0, localSats - pushSats - reserve - 3_470),
        can_receive_sats: Math.max(0, pushSats - reserve),
        state: "opening",
        announced: true,
        opened_by_us: true,
        openedAt: Date.now(),
      });
      emit("status");
      return delay(hex(5000 + state.managed.channels.length - 1, 64) + ":0", 900);
    },

    revealSeed: () => delay("de" + "00".repeat(2) + hex(424242, 58), 300),
    confirmSeedBackedUp() {
      state.seedBackedUp = true;
      emit("status");
      return delay(undefined);
    },
    restoreSeed(seedHex) {
      if (!/^[0-9a-fA-F]{64}$/.test(seedHex)) return fail("A seed is 64 hex characters.");
      const busy = state.purchases.some((p) => !BUYER_DONE.includes(p.swap.state)) || state.sales.some((s) => !SELLER_DONE.includes(s.swap.state));
      if (busy) return fail("A purchase or sale is in progress. Restore the seed after everything has finished.");
      state.seedBackedUp = true;
      emit("status");
      return delay(undefined, 400);
    },
    backupDatabase: () =>
      delay({ path: `C:\\Users\\demo\\AppData\\Roaming\\EvrLight Desktop\\backups\\evrlight-demo-${now()}.sqlite3`, created_at: now() }, 500),

    onChange(handler) {
      handlers.add(handler);
      return Promise.resolve(() => {
        handlers.delete(handler);
      });
    },
  };

  const controls: DemoControls = {
    scenarios: SCENARIOS,
    initialScenario: state.scenario,
    setScenario(id) {
      const next = SCENARIOS.find((s) => s.id === id);
      if (!next) return;
      state = initialState(next.id);
      emit("status", "swaps", "market");
    },
  };

  return { backend, controls };
}
