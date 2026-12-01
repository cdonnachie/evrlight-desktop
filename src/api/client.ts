// The complete surface between the UI and the Rust backend.
//
// Every function here maps to one narrowly scoped Tauri command. The UI never
// receives private keys, seeds (except through the explicit `revealSeed` and
// `revealIdentitySecret`, and the built-in Lightning node's seed when its
// wallet is created or revealed), macaroons or RPC passwords, and never talks
// to the network itself.

import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type {
  AppStatus,
  BackupInfo,
  BuyerSwap,
  ChangeEvent,
  Identity,
  Listing,
  ListingPreflight,
  ManagedLndStatus,
  ManagedLndTransaction,
  ManagedLndWallet,
  MarketOffer,
  NewListing,
  PaymentInfo,
  Payout,
  PeerSuggestion,
  PriceSuggestions,
  Profile,
  ProfileInfo,
  PurchaseDetail,
  PurchasePayment,
  Quote,
  SaleDetail,
  SellerSwap,
  SellingCapacity,
  Settings,
  SettingsUpdate,
  WalletAssets,
} from "./types";

export interface Backend {
  // --- copies of the application on this computer ---
  profileInfo(): Promise<ProfileInfo>;
  /** Start another, separate copy under `name`. It shares nothing with this one. */
  openProfile(name: string): Promise<void>;

  // --- status and settings ---
  getStatus(): Promise<AppStatus>;
  getSettings(): Promise<Settings>;
  /** Validates, stores, and reconnects everything. Rejects with a plain-language message. */
  saveSettings(update: SettingsUpdate): Promise<Settings>;
  /** Ask the engines to re-check the chain and Lightning node now. */
  refreshNow(): Promise<void>;

  // --- buying ---
  listOffers(): Promise<MarketOffer[]>;
  /** Price and checks for buying `quantity` of the offer published by `publisher`. Rejects if not allowed. */
  quoteOffer(publisher: string, offerId: string, quantity: number): Promise<Quote>;
  /** Returns the normalised address, or rejects with why it is not usable on this network. */
  checkAddress(address: string): Promise<string>;
  startPurchase(publisher: string, offerId: string, quantity: number, destination: string): Promise<BuyerSwap>;
  listPurchases(): Promise<BuyerSwap[]>;
  getPurchase(id: string): Promise<PurchaseDetail>;
  /** Hide from the active list. The app keeps watching and will still claim if it was paid. */
  dismissPurchase(id: string): Promise<void>;

  // --- selling ---
  walletAssets(): Promise<WalletAssets>;
  preflightListing(listing: NewListing): Promise<ListingPreflight>;
  /** The exact words of the public note this listing would be announced with. Publishes nothing. */
  previewListingAnnouncement(listing: NewListing): Promise<string>;
  createListing(listing: NewListing): Promise<Listing>;
  /** Withdraw a listing. Sales already under way continue. */
  cancelListing(id: string): Promise<Listing>;
  listListings(): Promise<Listing[]>;
  listSales(): Promise<SellerSwap[]>;
  sellingCapacity(): Promise<SellingCapacity>;
  getSale(id: string): Promise<SaleDetail>;

  // --- price suggestions (public wishes that commit nobody; not offers) ---
  listPriceSuggestions(): Promise<PriceSuggestions>;
  /**
   * Publishes a note to the relays saying what the user would pay, replacing
   * their earlier suggestion for the same asset. Moves nothing. Resolves to
   * the number of relays that accepted it; it is kept and re-sent while the
   * application runs either way.
   */
  publishPriceSuggestion(asset: string, satsPerUnit: number, quantity: number): Promise<number>;
  /** Stop asking for one asset. */
  clearPriceSuggestion(asset: string): Promise<void>;

  // --- Nostr identity (separate from every wallet key) ---
  getIdentity(): Promise<Identity | null>;
  createIdentity(): Promise<Identity>;
  /** Optional. Accepts nsec1... or 64 hex characters. Stored in the OS keychain. */
  importIdentity(secret: string): Promise<Identity>;
  /** The identity's private key as nsec1…. Only call after an explicit user action. */
  revealIdentitySecret(): Promise<string>;
  removeIdentity(): Promise<void>;
  /** The identity's profile as last seen on the relays. Null without an identity or a profile. */
  getOwnProfile(): Promise<Profile | null>;
  /** Changes the name and description; the rest of the profile is kept as it is. */
  publishProfile(name: string, about: string): Promise<void>;

  // --- built-in Lightning node (only acts when the saved settings select it) ---
  managedLndStatus(): Promise<ManagedLndStatus>;
  /** Download the pinned LND release and check it against its checksum. Starts nothing. */
  managedLndInstall(): Promise<ManagedLndStatus>;
  /** Create the node's wallet. Returns its 24-word seed. Only call after an explicit user action. */
  managedLndCreateWallet(): Promise<string[]>;
  /** The 24-word seed again. Only call after an explicit user action. */
  managedLndRevealSeed(): Promise<string[]>;
  managedLndConfirmSeedBackedUp(): Promise<void>;
  /** The node's on-chain balance, a funding address and its channels. */
  managedLndWallet(): Promise<ManagedLndWallet>;
  /** The wallet's on-chain transactions, newest first (at most 50). Read-only. */
  managedLndTransactions(): Promise<ManagedLndTransaction[]>;
  /** Nodes the built-in node has heard of. Not vetted. */
  managedLndSuggestPeers(): Promise<PeerSuggestion[]>;
  /** Connect outwards to `pubkey@host:port`. Moves no funds. */
  managedLndConnectPeer(peer: string): Promise<void>;
  /**
   * MOVES FUNDS. Locks `localSats` of the node's coins into a channel and gives
   * `pushSats` of them to the peer. Only call after an explicit confirmation.
   * Resolves to the channel point.
   */
  managedLndOpenChannel(peer: string, localSats: number, pushSats: number): Promise<string>;
  /** Whether a purchase can be paid from the built-in node, and what became of a payment already made. */
  managedLndPurchasePayment(id: string): Promise<PurchasePayment>;
  /**
   * MOVES FUNDS. Pays the invoice of the given open purchase from the built-in
   * node's channels. Takes a purchase, not an invoice: nothing else can be
   * paid this way. Only call after an explicit confirmation.
   */
  managedLndPayPurchase(id: string): Promise<PaymentInfo>;
  /** What paying this invoice out of the built-in node would involve. Moves no funds. */
  managedLndCheckPayout(bolt11: string): Promise<Payout>;
  /**
   * MOVES FUNDS. Pays `bolt11` out of the built-in node's channels, which is how
   * room to send becomes room to receive again. `amountSats` must be the amount
   * that was shown and agreed to. Only call after an explicit confirmation.
   */
  managedLndPayOut(bolt11: string, amountSats: number): Promise<PaymentInfo>;

  // --- backup ---
  /** Returns the application seed as hex. Only call after an explicit user action. */
  revealSeed(): Promise<string>;
  confirmSeedBackedUp(): Promise<void>;
  /** Replace the seed. Refused while any purchase or sale is in progress. */
  restoreSeed(seedHex: string): Promise<void>;
  /** Write a copy of the database into the app's backups folder. */
  backupDatabase(): Promise<BackupInfo>;

  /** Called whenever backend state changed and views should re-fetch. */
  onChange(handler: (event: ChangeEvent) => void): Promise<() => void>;
}

function call<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  // Backend errors arrive as plain strings written for end users.
  return invoke<T>(command, args).catch((e: unknown) => {
    throw new Error(typeof e === "string" ? e : e instanceof Error ? e.message : "Something went wrong.");
  });
}

export const tauriBackend: Backend = {
  profileInfo: () => call("profile_info"),
  openProfile: (name) => call("open_profile", { name }),

  getStatus: () => call("get_status"),
  getSettings: () => call("get_settings"),
  saveSettings: (update) => call("save_settings", { update }),
  refreshNow: () => call("refresh_now"),

  listOffers: () => call("list_offers"),
  quoteOffer: (publisher, offerId, quantity) => call("quote_offer", { publisher, offerId, quantity }),
  checkAddress: (address) => call("check_address", { address }),
  startPurchase: (publisher, offerId, quantity, destination) =>
    call("start_purchase", { publisher, offerId, quantity, destination }),
  listPurchases: () => call("list_purchases"),
  getPurchase: (id) => call("get_purchase", { id }),
  dismissPurchase: (id) => call("dismiss_purchase", { id }),

  walletAssets: () => call("wallet_assets"),
  preflightListing: (listing) => call("preflight_listing", { listing }),
  previewListingAnnouncement: (listing) => call("preview_listing_announcement", { listing }),
  createListing: (listing) => call("create_listing", { listing }),
  cancelListing: (id) => call("cancel_listing", { id }),
  listListings: () => call("list_listings"),
  listSales: () => call("list_sales"),
  sellingCapacity: () => call("selling_capacity"),
  getSale: (id) => call("get_sale", { id }),

  listPriceSuggestions: () => call("list_price_suggestions"),
  publishPriceSuggestion: (asset, satsPerUnit, quantity) =>
    call("publish_price_suggestion", { asset, satsPerUnit, quantity }),
  clearPriceSuggestion: (asset) => call("clear_price_suggestion", { asset }),

  getIdentity: () => call("get_identity"),
  createIdentity: () => call("create_identity"),
  importIdentity: (secret) => call("import_identity", { secret }),
  revealIdentitySecret: () => call("reveal_identity_secret"),
  removeIdentity: () => call("remove_identity"),
  getOwnProfile: () => call("get_own_profile"),
  publishProfile: (name, about) => call("publish_profile", { name, about }),

  managedLndStatus: () => call("managed_lnd_status"),
  managedLndInstall: () => call("managed_lnd_install"),
  managedLndCreateWallet: () => call("managed_lnd_create_wallet"),
  managedLndRevealSeed: () => call("managed_lnd_reveal_seed"),
  managedLndConfirmSeedBackedUp: () => call("managed_lnd_confirm_seed_backed_up"),
  managedLndWallet: () => call("managed_lnd_wallet"),
  managedLndTransactions: () => call("managed_lnd_transactions"),
  managedLndSuggestPeers: () => call("managed_lnd_suggest_peers"),
  managedLndConnectPeer: (peer) => call("managed_lnd_connect_peer", { peer }),
  managedLndOpenChannel: (peer, localSats, pushSats) => call("managed_lnd_open_channel", { peer, localSats, pushSats }),
  managedLndPurchasePayment: (id) => call("managed_lnd_purchase_payment", { id }),
  managedLndPayPurchase: (id) => call("managed_lnd_pay_purchase", { id }),
  managedLndCheckPayout: (bolt11) => call("managed_lnd_check_payout", { bolt11 }),
  managedLndPayOut: (bolt11, amountSats) => call("managed_lnd_pay_out", { bolt11, amountSats }),

  revealSeed: () => call("reveal_seed"),
  confirmSeedBackedUp: () => call("confirm_seed_backed_up"),
  restoreSeed: (seedHex) => call("restore_seed", { seedHex }),
  backupDatabase: () => call("backup_database"),

  onChange: async (handler) => {
    const unlisten: UnlistenFn = await listen<ChangeEvent>("evrlight://changed", (e) => handler(e.payload));
    return unlisten;
  },
};
