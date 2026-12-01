// Types shared with the Rust backend. These mirror the serde output of
// `evrlight-core` and `src-tauri`; change them together.
//
// Amount conventions:
//   *_sats            Lightning satoshis (integers)
//   base units        EVR or asset quantity x 10^8 (integers)
//   quantity          whole units as a decimal number (what a person types)
// Times are Unix seconds. Keys and hashes are lowercase hex.

export type Network = "testnet" | "regtest";

export interface Offer {
  offer_id: string;
  /** Seller's refund key for the contract (not a Nostr key). */
  refund_pubkey: string;
  /** Nostr identity the publisher names as the seller. See MarketOffer.seller_link. */
  seller_pubkey: string;
  asset_name: string;
  asset_min_amount: number;
  asset_max_amount: number;
  fee_type: "absolute" | "percentage";
  fee: number;
  rate_asset_per_btc: number;
  /** EVR handed to the buyer with the asset, in whole EVR. */
  evr_bundle_amount: number;
  rate_evr_per_btc: number;
  network: Network;
}

export interface OfferEvent {
  event_id: string;
  /** Nostr key that signed the offer and receives requests. */
  publisher: string;
  created_at: number;
  expires_at: number | null;
  offer: Offer;
  /** Software that published it, if it says ("evrlight-desktop" for this app). */
  client: string | null;
}

export interface Profile {
  pubkey: string;
  name: string | null;
  display_name: string | null;
  about: string | null;
  /** A claim by the profile owner. NOT verified by this application. */
  nip05: string | null;
  /** Never load this automatically. */
  picture: string | null;
  updated_at: number;
}

/** open: can be taken. stale: not refreshed for 15+ minutes, seller probably offline. */
export type Availability = "open" | "stale" | "expired" | "taken" | "sold" | "withdrawn";

/**
 * signed_by_seller: the seller identity signed the offer itself.
 * endorsed: the seller identity published an endorsement of the offer's key
 *           (this application's own experimental format).
 * claimed: the publisher merely names a seller; unverified.
 */
export type SellerLink = "signed_by_seller" | "endorsed" | "claimed";

export interface MarketOffer {
  event: OfferEvent;
  availability: Availability;
  seller_link: SellerLink;
  /** Only present when seller_link is not "claimed". */
  seller_profile: Profile | null;
  /** Published by this application instance. */
  mine: boolean;
  sats_per_unit: number;
  min_price_sats: number | null;
  max_price_sats: number | null;
  age_secs: number;
}

/**
 * What a buyer says they would pay. A public wish, not an offer: nothing
 * backs it and publishing one costs nothing.
 */
export interface PriceSuggestion {
  /** "EVR" or an asset name. */
  coin: string;
  /** Units of the coin per bitcoin, the same way round as in offers. */
  exchange_rate: number;
  /** Whole units wanted. */
  qty: number;
}

export interface MarketSuggestion {
  /** The key that signed it. Says nothing about who that is. */
  publisher: string;
  suggestion: PriceSuggestion;
  sats_per_unit: number;
  /** Published by this application instance. */
  mine: boolean;
  /** Seconds since it was last refreshed: small for as long as the asker's application is running. */
  age_secs: number;
  /** Seconds for which the asker says the suggestion has stood. Their claim, capped at 30 days. */
  asked_secs?: number;
  client: string | null;
}

export interface PriceSuggestions {
  /** What this application is broadcasting: at most one per asset, in asset order. */
  mine: PriceSuggestion[];
  /** How many it will keep going at once. */
  max_own: number;
  /** Suggestions still being refreshed, this application's own included. */
  all: MarketSuggestion[];
}

export interface PriceBreakdown {
  total_sats: number;
  asset_sats: number;
  bundle_sats: number;
  fee_sats: number;
}

export interface Quote {
  price: PriceBreakdown;
  /** Asset quantity in base units. */
  asset_amount: number;
  /** Bundled EVR in base units. */
  evr_bundle: number;
  /** Estimated network fee for claiming, in base units of EVR (paid from the bundle). */
  claim_fee_estimate: number;
}

export interface HtlcParams {
  payment_hash: string;
  buyer_pubkey: string;
  refund_pubkey: string;
  /** Evrmore block height after which the seller can reclaim. */
  timelock: number;
}

export interface InvoiceSummary {
  bolt11: string;
  amount_sats: number;
  payment_hash: string;
  expires_at: number;
  /** Bitcoin blocks the payment may be held (x10 minutes, roughly). */
  min_final_cltv_delta: number;
  payee_pubkey: string;
  description: string;
}

export interface HtlcOutputs {
  txid: string;
  evr_vout: number;
  evr_value: number;
  asset_vout: number;
  asset_name: string;
  asset_amount: number;
}

export type BuyerState =
  | "contacting_seller"
  | "waiting_for_payment"
  | "deposit_seen"
  | "claiming"
  | "completed"
  | "failed"
  | "expired"
  | "refund_pending"
  | "disputed";

export interface BuyerSwap {
  id: string;
  network: Network;
  state: BuyerState;
  created_at: number;
  updated_at: number;
  offer: Offer;
  service_pubkey: string;
  nostr_pubkey: string;
  quantity: number;
  asset_amount: number;
  evr_amount: number;
  price: PriceBreakdown;
  destination: string;
  htlc: HtlcParams;
  htlc_address: string;
  accept_sent_at: number | null;
  accept_sends: number;
  invoice: InvoiceSummary | null;
  funding: HtlcOutputs | null;
  funding_confirmations: number;
  claim_txid: string | null;
  claim_fee: number | null;
  /** Why it ended, in plain language. */
  outcome: string | null;
  /** Something the user should read now. */
  attention: string | null;
  /** Latest transient problem; the app is retrying. */
  last_problem: string | null;
  dismissed: boolean;
}

export type SellerState =
  | "waiting_for_payment"
  | "payment_held"
  | "waiting_for_claim"
  | "settling"
  | "completed"
  | "refund_pending"
  | "refunded"
  | "voiding"
  | "cancelled"
  | "failed";

export interface SellerSwap {
  id: string;
  network: Network;
  state: SellerState;
  created_at: number;
  updated_at: number;
  listing_id: string;
  offer: Offer;
  buyer_pubkey: string;
  quantity: number;
  asset_amount: number;
  evr_amount: number;
  price_sats: number;
  htlc: HtlcParams;
  htlc_address: string;
  invoice: string | null;
  pay_deadline: number;
  funding: HtlcOutputs | null;
  funding_fee: number | null;
  funding_height: number | null;
  claim_txid: string | null;
  refund_txid: string | null;
  void_txid: string | null;
  outcome: string | null;
  attention: string | null;
  last_problem: string | null;
}

/** sold_out: ended by itself because the wallet no longer holds enough of the asset for another sale. */
export type ListingStatus = "active" | "paused" | "cancelled" | "expired" | "sold_out";

export interface Listing {
  id: string;
  network: Network;
  created_at: number;
  status: ListingStatus;
  asset_name: string;
  asset_units: number;
  min_quantity: number;
  max_quantity: number;
  sats_per_unit: number;
  evr_bundle_amount: number;
  fee: number;
  expires_at: number | null;
  /** Null while a buyer is paying, or while waiting for stock. */
  current_offer_id: string | null;
  nostr_pubkey: string;
  seller_pubkey: string;
  last_published_at: number | null;
  note: string | null;
  sales_completed: number;
  /** The seller asked for a public note announcing the listing. */
  announce?: boolean;
  /** Set once that note has been published. */
  announcement_id?: string | null;
  /** Whether the relays have been asked to delete that note. */
  announcement_retracted?: boolean;
}

export interface NewListing {
  asset_name: string;
  min_quantity: number;
  max_quantity: number;
  sats_per_unit: number;
  evr_bundle_amount: number;
  evr_bundle_price_sats: number;
  /** Adds a 1 sat fee so the reference EvrLight buyer page will display the listing. */
  reference_page_compatible: boolean;
  valid_for_secs: number | null;
  /** Also announce the listing in a plain public note signed by the seller's identity. */
  announce?: boolean;
}

/**
 * What a Lightning node could receive and pay, after channel reserves and the
 * fees the channel opener has to hold back. Null wherever it could not be
 * read: the macaroon this app recommends cannot read channels.
 */
export interface Capacity {
  /** Added up over every usable channel. Needs a payer that splits payments. */
  receivable_sats: number;
  /** The most one payment can bring in, which is one channel's worth. */
  largest_single_sats: number;
  /** What the node could pay out, and so turn back into room to receive. */
  sendable_sats: number;
  /** How much of the inbound is only reachable through an invoice's route hints. */
  unannounced_sats: number;
  channels: number;
}

export interface ListingPreflight {
  asset_balance: number;
  evr_balance: number;
  max_price_sats: number;
  min_price_sats: number;
  capacity: Capacity | null;
  /** The most this listing could actually bring in right now. */
  sellable_sats: number;
  estimated_deposit_fee: number;
  warnings: string[];
}

/** What holds a listing's next sale back. */
export type SellingLimit = "listing" | "inventory" | "lightning" | "nothing" | "unknown";

export interface ListingCapacity {
  listing_id: string;
  asset_name: string;
  /** Units of the asset the wallet holds. */
  inventory: number;
  /** What the largest sale this listing allows would be worth. */
  listing_max_sats: number;
  /** What the wallet could deliver, priced at this listing's terms. */
  deliverable_sats: number;
  /** What could be sold now: the above, limited by what one payment can carry. */
  sellable_sats: number;
  limit: SellingLimit;
}

/**
 * Not a total. Each sale is one Lightning payment, so capacity limits every
 * listing separately rather than being shared out between them.
 */
export interface SellingCapacity {
  capacity: Capacity | null;
  listings: ListingCapacity[];
  /** The largest single sale any live listing could complete now. */
  sellable_sats: number;
}

/** What paying an invoice out of the built-in node would involve. */
export interface Payout {
  /** False with the seller's own node: this app holds no credential that can spend. */
  available: boolean;
  can_pay: boolean;
  reason: string | null;
  amount_sats: number;
  /** The most that would go on routing fees, on top of the amount. */
  fee_limit_sats: number;
  can_send_sats: number | null;
  payee_pubkey: string | null;
  description: string | null;
  expires_at: number | null;
  route: RouteCheck | null;
}

export type RelayState = "connecting" | "connected" | "disconnected";

export interface RelayStatus {
  url: string;
  state: RelayState;
  last_error: string | null;
  events_received: number;
  events_rejected: number;
  reconnects: number;
}

export interface HistoryEntry {
  at: number;
  message: string;
}

export interface ServiceCheck {
  /** Whether the user has filled in what is needed. */
  configured: boolean;
  /** Whether it answered correctly just now. */
  ok: boolean;
  /** Plain-language problem, if any. */
  error: string | null;
  /**
   * Not working yet, but nothing is wrong and nobody has to do anything: it
   * is catching up or still starting. `error` then says what it is waiting
   * for, and is shown as waiting rather than as a fault.
   */
  waiting?: boolean;
}

export interface AppStatus {
  network: Network;
  version: string;
  chain: ServiceCheck & { url: string; height: number | null; chain: string | null; address_index: boolean | null };
  wallet: ServiceCheck & { evr_balance: number | null };
  lightning: ServiceCheck & {
    /** True when the built-in node is selected rather than the user's own. */
    managed: boolean;
    alias: string | null;
    network: string | null;
    synced: boolean | null;
    block_height: number | null;
    /** Unix time of the newest Bitcoin block the node has. Shows progress while it catches up. */
    best_header_timestamp: number | null;
    /** Null when the macaroon cannot read the node's channels. */
    capacity: Capacity | null;
  };
  relays: RelayStatus[];
  identity: Identity | null;
  /** False if the OS keychain could not be used; nothing sensitive can be stored then. */
  keychain_ok: boolean;
  seed_backed_up: boolean;
  /** Empty when selling is possible. Otherwise what is missing, in plain language. */
  sell_blockers: string[];
  active_purchases: number;
  active_sales: number;
  /** Number of purchases/sales with an `attention` message. */
  needs_attention: number;
}

export interface Identity {
  pubkey: string;
  npub: string;
}

/** "own": a node the user runs. "managed": one this application installs, starts and unlocks. */
export type LightningMode = "own" | "managed";

/** The Bitcoin network the built-in node runs on. "regtest" only with a private Evrmore chain. */
export type BitcoinChain = "testnet4" | "signet" | "regtest";

export type PaymentState = "in_flight" | "succeeded" | "failed";

/** A Lightning payment made by the built-in node. */
export interface PaymentInfo {
  /** "in_flight" is normal for a purchase: the seller holds the payment until the asset is claimed. */
  state: PaymentState;
  amount_sats: number;
  fee_sats: number;
  /** Why it failed, in plain words. */
  failure: string | null;
}

/** Whether, and how, a purchase could be paid from the built-in node. */
export interface PurchasePayment {
  /** The built-in node is this copy's selected Lightning node. */
  available: boolean;
  can_pay: boolean;
  /** Why not, when available but not payable. */
  reason: string | null;
  can_send_sats: number | null;
  amount_sats: number;
  /** The most that would be spent on routing fees. */
  fee_limit_sats: number;
  /** A payment the node already made for this purchase. */
  payment: PaymentInfo | null;
  /** The Lightning node the invoice pays, once the invoice has arrived. */
  payee_pubkey: string | null;
  /** What the node's map of the network says about reaching it. Advisory; null when not looked up. */
  route: RouteCheck | null;
}

/** A known path is no promise: only an attempt shows whether a payment gets through. */
export interface RouteCheck {
  found: boolean;
  /** Channels the payment would cross; 1 is a channel straight to the payee. 0 when none is known. */
  hops: number;
  /** Not found because this node's own channels cannot send that much right now. */
  short_of_funds?: boolean;
}

export type ManagedLndStage =
  | "unavailable"
  | "not_selected"
  | "not_installed"
  | "no_wallet"
  | "starting"
  | "unlocking"
  | "syncing"
  | "ready";

/** Everything Settings shows about the built-in Lightning node. */
export interface ManagedLndStatus {
  /** The saved settings select the built-in node. */
  selected: boolean;
  available: boolean;
  unavailable_reason: string | null;
  bitcoin_chain: BitcoinChain;
  lnd_version: string;
  download_url: string;
  installed: boolean;
  wallet_exists: boolean;
  stage: ManagedLndStage;
  error: string | null;
  block_height: number | null;
  best_header_timestamp: number | null;
  pubkey: string | null;
  seed_backed_up: boolean;
  data_dir: string;
  channel_backup_file: string;
}

export type ManagedLndChannelState = "opening" | "active" | "offline" | "closing";

export interface ManagedLndChannel {
  peer_pubkey: string;
  /** Empty when the node does not know one. */
  peer_alias: string;
  channel_point: string;
  capacity_sats: number;
  /** Roughly what the node could pay out through this channel. 0 unless it is open. */
  can_send_sats: number;
  /** Roughly what the node could be paid through this channel. 0 unless it is open. */
  can_receive_sats: number;
  state: ManagedLndChannelState;
  announced: boolean;
  opened_by_us: boolean;
}

export type WalletTxKind = "received" | "sent" | "channel_open" | "channel_close" | "sweep";

/** One on-chain transaction of the built-in node's wallet. */
export interface ManagedLndTransaction {
  txid: string;
  kind: WalletTxKind;
  /** Change to the wallet's on-chain balance; negative when coins left it, the network fee included. */
  amount_sats: number;
  fee_sats: number;
  confirmations: number;
  block_height: number | null;
  timestamp: number;
  /** At most 20, the wallet's own first. */
  outputs: { address: string; amount_sats: number; ours: boolean }[];
}

/** The built-in node's own money. Only the setup screens see this. */
export interface ManagedLndWallet {
  /** Where to send test coins. */
  address: string;
  confirmed_sats: number;
  unconfirmed_sats: number;
  pubkey: string;
  bitcoin_chain: BitcoinChain;
  /** `pubkey@127.0.0.1:port`, how another node on this computer reaches this one. Null until the node has been restarted. */
  local_address: string | null;
  channels: ManagedLndChannel[];
  connected_peers: string[];
  /** Across channels usable right now. */
  can_receive_sats: number;
  can_send_sats: number;
  min_channel_sats: number;
  max_channel_sats: number;
  /** What must stay on the opener's side of a new channel. */
  /** Roughly what the opener of a channel cannot spend from it, besides the reserve. */
  opener_overhead_sats?: number;
  min_opener_remainder_sats: number;
  /** Needed in the wallet on top of the channel size. */
  funding_overhead_sats: number;
}

/** A node the built-in node has heard of. Not vetted by anyone. */
export interface PeerSuggestion {
  pubkey: string;
  alias: string;
  /** host:port */
  address: string;
  channels: number;
  /** Unix seconds; 0 if unknown. */
  last_update: number;
}

export interface Settings {
  network: Network;
  evrmore_rpc_url: string;
  evrmore_rpc_user: string;
  has_evrmore_rpc_password: boolean;
  /** The Evrmore node above has a wallet this app may ask to sign deposits (needed to sell). */
  wallet_enabled: boolean;
  lightning_mode: LightningMode;
  /** Which Bitcoin test network the built-in node uses. */
  managed_bitcoin_chain: BitcoinChain;
  lnd_rest_url: string;
  /** Contents of LND's tls.cert (public, not a secret). Empty when lnd_tls_public_ca. */
  lnd_tls_cert_pem: string;
  lnd_tls_public_ca: boolean;
  has_lnd_macaroon: boolean;
  relays: string[];
  /** Confirmations the seller's deposit needs before the buyer claims (1 to 6). */
  min_funding_confirmations: number;
}

export interface SettingsUpdate {
  network: Network;
  evrmore_rpc_url: string;
  evrmore_rpc_user: string;
  /** undefined/null = keep the stored one; "" = remove it. */
  evrmore_rpc_password?: string | null;
  wallet_enabled: boolean;
  lightning_mode: LightningMode;
  /** undefined/null = keep the stored choice. */
  managed_bitcoin_chain?: BitcoinChain | null;
  lnd_rest_url: string;
  lnd_tls_cert_pem: string;
  lnd_tls_public_ca: boolean;
  /** Hex. undefined/null = keep; "" = remove. */
  lnd_macaroon_hex?: string | null;
  relays: string[];
  min_funding_confirmations: number;
}

export interface PurchaseDetail {
  swap: BuyerSwap;
  history: HistoryEntry[];
  /** Current Evrmore height, if reachable. */
  chain_height: number | null;
}

export interface SaleDetail {
  swap: SellerSwap;
  history: HistoryEntry[];
  chain_height: number | null;
}

export interface WalletAssets {
  /** Base units of EVR. */
  evr_balance: number;
  assets: { name: string; amount: number }[];
}

export interface BackupInfo {
  /** Absolute path of the database copy that was written. */
  path: string;
  created_at: number;
}

/** Which copy of the application this window is. */
export interface ProfileInfo {
  /** Null for the main copy. */
  name: string | null;
  /** Whether this build can start another copy itself. */
  can_open: boolean;
  why_not: string | null;
}

/** Payload of the "evrlight://changed" event. */
export interface ChangeEvent {
  what: "swaps" | "market" | "status";
}
