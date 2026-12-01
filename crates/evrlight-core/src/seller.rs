//! The seller's side: listings, and one restart-safe state machine per sale.
//!
//! In this application the seller's program also does what the reference
//! design delegates to a separate "swapservice": it publishes the offer,
//! answers buyers, and builds the deposit transaction itself. No third party
//! sits between buyer and seller.
//!
//! The rules that protect the seller's assets:
//!
//! * the deposit is only made after a Lightning payment for the full price is
//!   *held* by the seller's own node, with enough time left on it;
//! * once the secret is seen on chain the invoice is settled immediately;
//! * the invoice is only cancelled once a refund has confirmed.

use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::clock::Clock;
use crate::error::{Error, Result};
use crate::evr::chain::{BroadcastOutcome, ChainSource, MIN_FEE_RATE};
use crate::evr::htlc::HtlcParams;
use crate::evr::tx::{self, FundingRequest, HtlcOutputs, HtlcSpend, SpendableOutput};
use crate::evr::wallet::SellerWallet;
use crate::evr::{format_units, to_base_units, AddressKind, COIN};
use crate::keys::{public_key_of, random_bytes32, Seed};
use crate::ln::{Capacity, HoldInvoiceRequest, InvoiceState, Lightning};
use crate::network::Network;
use crate::protocol::messages::{validate_accept, AcceptMessage, AcceptPolicy, Reply};
use crate::protocol::offer::Offer;
use crate::protocol::pricing::FeeType;
use crate::store::{Record, Store};

/// How long to wait before asking the relays again to delete a listing's
/// public note, after an attempt that did not get through.
const RETRACT_RETRY_SECS: u64 = 5 * 60;
/// The same, after a refusal that waiting will not mend on its own — no
/// identity set up, or one that cannot sign for that note. Still tried now
/// and then, because the identity may come back.
const RETRACT_RETRY_GIVEN_UP_SECS: u64 = 60 * 60;

#[derive(Clone, Debug)]
pub struct SellerConfig {
    pub network: Network,
    /// How long a buyer has to pay before the invoice is cancelled and the
    /// listing reopened.
    pub payment_window_secs: u64,
    /// Final-hop CLTV delta requested on hold invoices, in Bitcoin blocks.
    /// This bounds how long a payment can be held. The reference asks for at
    /// least 40; that leaves no slack once the node's own reserve (below) is
    /// taken into account, so this application asks for 60.
    pub invoice_cltv_blocks: u32,
    /// Floor on the Bitcoin blocks a held payment must have left before a
    /// deposit is made. The actual requirement is usually higher; see
    /// [`SellerConfig::required_ln_blocks`].
    pub min_ln_blocks_at_funding: u32,
    /// Blocks before a held payment's timeout at which the Lightning node
    /// gives up and fails it back (LND does this to avoid a channel closure).
    /// Measured on LND 0.21.8: the payment is released when 18 blocks remain
    /// (`held_payment_times_out_on_the_bitcoin_clock`). 20 leaves a margin.
    pub ln_expiry_reserve_blocks: u32,
    /// How much faster than one block per ten minutes Bitcoin is assumed to
    /// be able to run while a contract is open. 2.0 covers ordinary variance
    /// on mainnet; it does not cover testnet block storms.
    pub bitcoin_speedup_allowance: f64,
    /// Do not deposit unless the contract timelock is at least this many
    /// Evrmore blocks away.
    pub min_evr_blocks_at_funding: u32,
    /// Blocks after the timelock before a refund is broadcast (reference: 10).
    pub refund_delay_blocks: u32,
    /// Confirmations a refund needs before the invoice is cancelled.
    pub refund_confirmations: u32,
    /// Seconds between re-publications of an open offer. The reference buyer
    /// hides offers older than 15 minutes.
    pub republish_secs: u64,
    pub accept_policy: AcceptPolicy,
}

impl SellerConfig {
    pub fn new(network: Network) -> Self {
        SellerConfig {
            network,
            payment_window_secs: 300,
            invoice_cltv_blocks: 60,
            min_ln_blocks_at_funding: 25,
            ln_expiry_reserve_blocks: 20,
            bitcoin_speedup_allowance: 2.0,
            min_evr_blocks_at_funding: 50,
            refund_delay_blocks: 10,
            refund_confirmations: 1,
            republish_secs: 300,
            accept_policy: AcceptPolicy::default(),
        }
    }
}

impl SellerConfig {
    /// Bitcoin blocks a held payment must still have before its timeout for a
    /// deposit to be safe when the contract deadline is `evr_blocks_left`
    /// Evrmore blocks away.
    ///
    /// The seller is only paid if the held payment outlives the whole period
    /// in which the buyer can claim: up to the Evrmore deadline plus the
    /// refund delay. Evrmore targets one-minute blocks and Bitcoin ten-minute
    /// blocks, so that period is converted to Bitcoin blocks, multiplied by
    /// the speed-up allowance, and added to the node's own reserve.
    pub fn required_ln_blocks(&self, evr_blocks_left: u32) -> u32 {
        let evr_minutes = (evr_blocks_left + self.refund_delay_blocks + 2) as f64;
        let btc_blocks = (evr_minutes / 10.0 * self.bitcoin_speedup_allowance).ceil() as u32;
        (self.ln_expiry_reserve_blocks + btc_blocks).max(self.min_ln_blocks_at_funding)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ListingStatus {
    Active,
    /// Not published; needs the seller's attention (see `note`).
    Paused,
    Cancelled,
    Expired,
    /// Ended by itself: after at least one sale, the wallet no longer holds
    /// enough of the asset for another.
    SoldOut,
}

/// Something a seller has put up for sale. A listing outlives individual
/// sales: each sale attempt gets a fresh offer id and refund key.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Listing {
    pub id: String,
    pub network: Network,
    pub created_at: u64,
    pub status: ListingStatus,
    pub asset_name: String,
    pub asset_units: u8,
    pub min_quantity: f64,
    pub max_quantity: f64,
    /// What the seller typed: satoshis per whole unit.
    pub sats_per_unit: f64,
    pub rate_asset_per_btc: f64,
    pub evr_bundle_amount: f64,
    pub rate_evr_per_btc: f64,
    pub fee_type: FeeType,
    pub fee: f64,
    pub expires_at: Option<u64>,
    /// The offer currently open to buyers, if any.
    pub current_offer_id: Option<String>,
    /// Nostr key this listing publishes under (hex, x-only).
    pub nostr_pubkey: String,
    /// The seller identity named in offers (hex, x-only).
    pub seller_pubkey: String,
    pub last_published_at: Option<u64>,
    pub last_event_id: Option<String>,
    pub note: Option<String>,
    pub sales_completed: u32,
    /// The seller asked for the listing to be announced beyond the
    /// marketplace (see [`SellerTransport::announce_listing`]).
    #[serde(default)]
    pub announce: bool,
    /// When to ask the relays again to delete the public note, after an
    /// attempt that did not get through. `None` is "as soon as there is
    /// reason to", which is also what every listing made before this field
    /// existed reads as.
    #[serde(default)]
    pub announcement_retract_next: Option<u64>,
    /// What that announcement can be retracted by, once it has been made.
    #[serde(default)]
    pub announcement_id: Option<String>,
    /// The announcement has been asked to be taken down, and the request got
    /// through. Until then a finished listing keeps trying.
    #[serde(default)]
    pub announcement_retracted: bool,
}

impl Record for Listing {
    const COLLECTION: &'static str = "listing";
    fn id(&self) -> &str {
        &self.id
    }
    fn index_key(&self) -> Option<String> {
        Some(self.nostr_pubkey.clone())
    }
    fn is_active(&self) -> bool {
        self.status == ListingStatus::Active
    }
    fn created_at(&self) -> u64 {
        self.created_at
    }
}

impl Listing {
    /// The offer for `offer_id` under this listing's terms.
    pub fn offer(&self, offer_id: &str, seed: &Seed) -> Offer {
        Offer {
            offer_id: offer_id.to_string(),
            refund_pubkey: public_key_of(&seed.seller_refund_key(offer_id)),
            seller_pubkey: self.seller_pubkey.clone(),
            asset_name: self.asset_name.clone(),
            asset_min_amount: self.min_quantity,
            asset_max_amount: self.max_quantity,
            fee_type: self.fee_type,
            fee: self.fee,
            rate_asset_per_btc: self.rate_asset_per_btc,
            evr_bundle_amount: self.evr_bundle_amount,
            rate_evr_per_btc: self.rate_evr_per_btc,
            network: self.network,
        }
    }

    pub fn current_offer(&self, seed: &Seed) -> Option<Offer> {
        self.current_offer_id.as_deref().map(|id| self.offer(id, seed))
    }
}

/// What a seller enters to create a listing.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NewListing {
    pub asset_name: String,
    pub min_quantity: f64,
    pub max_quantity: f64,
    /// Price in satoshis for one whole unit.
    pub sats_per_unit: f64,
    /// EVR handed to the buyer with each sale so they can pay the claim fee.
    pub evr_bundle_amount: f64,
    /// What the buyer is charged for that EVR, in satoshis.
    pub evr_bundle_price_sats: f64,
    /// Add a one-satoshi provider fee so the reference buyer page, which
    /// ignores zero-fee offers, will display this listing.
    pub reference_page_compatible: bool,
    /// Seconds from now until the listing is withdrawn automatically.
    pub valid_for_secs: Option<u64>,
    /// Seller identity to name in offers (hex, x-only).
    pub seller_pubkey: String,
    /// Also announce the listing where people who do not run this software
    /// can see it. Off unless the seller asks.
    #[serde(default)]
    pub announce: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SellerState {
    /// Invoice issued; the buyer has not paid yet.
    WaitingForPayment,
    /// Payment is held; the deposit is signed and being broadcast.
    PaymentHeld,
    /// Deposit is on the network; waiting for the buyer to claim it.
    WaitingForClaim,
    /// The buyer claimed; collecting the Lightning payment.
    Settling,
    Completed,
    /// The buyer never claimed; the refund is on its way.
    RefundPending,
    Refunded,
    /// A signed deposit must not reach the chain any more; its inputs are
    /// being spent back to the wallet so that it never can.
    Voiding,
    /// Ended before any deposit was made. Nothing was at risk.
    Cancelled,
    /// Ended in a state that needs the seller to look (see `attention`).
    Failed,
}

impl SellerState {
    pub fn is_terminal(self) -> bool {
        matches!(self, SellerState::Completed | SellerState::Refunded | SellerState::Cancelled | SellerState::Failed)
    }
    /// States in which the listing's assets are not yet committed on chain.
    pub fn is_pre_deposit(self) -> bool {
        matches!(self, SellerState::WaitingForPayment | SellerState::PaymentHeld | SellerState::Voiding)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SellerSwap {
    pub id: String,
    pub network: Network,
    pub state: SellerState,
    pub created_at: u64,
    pub updated_at: u64,
    pub listing_id: String,
    pub offer: Offer,
    /// Nostr key of the buyer for this swap (hex, x-only).
    pub buyer_pubkey: String,
    pub quantity: f64,
    pub asset_amount: u64,
    pub evr_amount: u64,
    pub price_sats: u64,
    pub htlc: HtlcParams,
    pub htlc_address: String,
    pub invoice: Option<String>,
    pub pay_deadline: u64,
    pub funding: Option<HtlcOutputs>,
    pub funding_hex: Option<String>,
    pub funding_inputs: Vec<SpendableOutput>,
    pub funding_fee: Option<u64>,
    /// Evrmore chain height when the deposit was first broadcast. The
    /// deposit is in a *later* block; this is where to start looking for
    /// whatever spends it, not the block that contains it.
    pub funding_height: Option<u32>,
    /// The buyer's secret, once it has appeared on chain. Public by then.
    pub preimage: Option<String>,
    pub claim_txid: Option<String>,
    pub refund_txid: Option<String>,
    pub refund_hex: Option<String>,
    #[serde(default)]
    pub void_txid: Option<String>,
    #[serde(default)]
    pub void_hex: Option<String>,
    /// Why a deposit is being voided.
    #[serde(default)]
    pub void_reason: Option<String>,
    pub outcome: Option<String>,
    pub attention: Option<String>,
    pub last_problem: Option<String>,
}

impl Record for SellerSwap {
    const COLLECTION: &'static str = "seller_swap";
    fn id(&self) -> &str {
        &self.id
    }
    fn index_key(&self) -> Option<String> {
        Some(hex::encode(self.htlc.payment_hash))
    }
    fn is_active(&self) -> bool {
        !self.state.is_terminal()
    }
    fn created_at(&self) -> u64 {
        self.created_at
    }
}

/// Public progress notes. Only the first two are understood by the reference
/// buyer page; the rest are informational.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusNote {
    OfferTaken,
    BuyerInvoicePaid,
    BuyerNeverPaid,
    FundingFailed,
    BuyerInvoiceSettled,
    OfferWithdrawn,
}

impl StatusNote {
    pub fn as_str(self) -> &'static str {
        match self {
            StatusNote::OfferTaken => "offer_taken",
            StatusNote::BuyerInvoicePaid => "buyer_invoice_paid",
            StatusNote::BuyerNeverPaid => "buyer_never_paid",
            StatusNote::FundingFailed => "funding_failed",
            StatusNote::BuyerInvoiceSettled => "buyer_invoice_settled",
            StatusNote::OfferWithdrawn => "offer_withdrawn",
        }
    }
}

/// How the seller reaches buyers and the marketplace.
#[async_trait]
pub trait SellerTransport: Send + Sync {
    /// Publish (or refresh) the listing's open offer. Returns an event id if there is one.
    async fn publish_offer(&self, listing: &Listing, offer: &Offer) -> Result<Option<String>>;
    /// Tell the marketplace an offer is no longer open.
    async fn publish_status(&self, listing: &Listing, offer: &Offer, note: StatusNote, buyer_pubkey: Option<&str>) -> Result<()>;
    /// Answer a buyer privately.
    async fn send_reply(&self, listing: &Listing, buyer_pubkey: &str, reply: &Reply) -> Result<()>;
    /// Tell the wider world, once, that a listing exists. Only called for a
    /// listing whose seller asked for it. Must be safe to call again for the
    /// same listing (a repeat must not produce a second announcement).
    /// Returns what the announcement can be retracted by, or `None` if this
    /// transport has nowhere to announce.
    async fn announce_listing(&self, _listing: &Listing) -> Result<Option<String>> {
        Ok(None)
    }
    /// Ask for an announcement to be taken down. Best effort.
    async fn retract_announcement(&self, _listing: &Listing, _announcement_id: &str) -> Result<()> {
        Ok(())
    }
}

pub struct SellerEngine {
    cfg: SellerConfig,
    store: Arc<Store>,
    chain: Arc<dyn ChainSource>,
    wallet: Arc<dyn SellerWallet>,
    lightning: Arc<dyn Lightning>,
    transport: Arc<dyn SellerTransport>,
    seed: Arc<Seed>,
    clock: Arc<dyn Clock>,
    guard: tokio::sync::Mutex<()>,
}

/// Result of the checks run before a listing is created.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ListingPreflight {
    pub asset_balance: u64,
    pub evr_balance: u64,
    pub max_price_sats: u64,
    pub min_price_sats: u64,
    /// What the Lightning node can receive and pay, when it allows reading it.
    pub capacity: Option<Capacity>,
    /// The most this listing could actually bring in right now: what the
    /// wallet can deliver, priced at these terms, and no more than one
    /// Lightning payment can carry.
    pub sellable_sats: u64,
    pub estimated_deposit_fee: u64,
    pub warnings: Vec<String>,
}

/// What the seller could sell right now, listing by listing.
///
/// Not a total: each sale is one Lightning payment, so capacity limits every
/// listing separately rather than being shared out between them.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SellingCapacity {
    pub capacity: Option<Capacity>,
    pub listings: Vec<ListingCapacity>,
    /// The largest single sale any live listing could complete now.
    pub sellable_sats: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ListingCapacity {
    pub listing_id: String,
    pub asset_name: String,
    /// Units of the asset the wallet holds.
    pub inventory: u64,
    /// What the largest sale this listing allows would be worth.
    pub listing_max_sats: u64,
    /// What the wallet could deliver, priced at this listing's terms.
    pub deliverable_sats: u64,
    /// What could be sold now: `deliverable_sats`, limited by what one
    /// Lightning payment can carry.
    pub sellable_sats: u64,
    pub limit: SellingLimit,
}

/// What holds a listing's next sale back.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SellingLimit {
    /// The listing's own maximum quantity. Nothing is wrong.
    Listing,
    /// The wallet does not hold enough of the asset to fill the largest sale.
    Inventory,
    /// Lightning cannot receive what the largest sale would charge.
    Lightning,
    /// Nothing can be sold: the holding is under the listing's minimum.
    Nothing,
    /// Capacity could not be read, so Lightning was not taken into account.
    Unknown,
}

/// A refund signed before it is needed, so that it can be left somewhere
/// else and broadcast by something that holds no keys.
///
/// Why this is safe to hand over: it can only pay an address of the seller's
/// own wallet, and the chain will not accept it before `valid_from_height`,
/// so a copy in somebody else's hands cannot take anything and cannot be
/// used early. If the buyer claims instead, it simply becomes a transaction
/// that spends an output that no longer exists, and every node rejects it.
///
/// What it does give away is that this sale happened: the asset, the amount,
/// the contract and the seller's address.
///
/// What it cannot do is change its mind about the fee. It is signed now and
/// may not be broadcast for hours, and a sharp rise in fees can leave it
/// unrelayable; `fee` says what it paid so that can be judged.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StandbyRefund {
    pub swap_id: String,
    pub network: Network,
    pub asset_name: String,
    pub asset_amount: u64,
    pub evr_amount: u64,
    /// The deposit whose outputs this spends.
    pub contract_txid: String,
    pub asset_vout: u32,
    pub evr_vout: u32,
    /// Height from which the chain itself will accept it.
    pub valid_from_height: u32,
    /// Height from which it *should* be sent: the same grace period the
    /// seller's own engine leaves, so that a late claim is not raced.
    pub broadcast_from_height: u32,
    pub txid: String,
    pub tx_hex: String,
    /// Base units of EVR this pays in fees. Fixed at signing.
    pub fee: u64,
    pub made_at: u64,
}

/// What a sale could be worth at these terms, given what the wallet holds.
/// Zero when the holding is under the minimum sale quantity, because then no
/// sale is possible at all.
fn deliverable_sats(offer: &Offer, held: u64, min_units: u64, max_quantity: f64) -> Result<u64> {
    if held < min_units {
        return Ok(0);
    }
    let quantity = (held as f64 / crate::evr::COIN as f64).min(max_quantity);
    Ok(offer.price(quantity)?.total_sats)
}

impl SellerEngine {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        cfg: SellerConfig,
        store: Arc<Store>,
        chain: Arc<dyn ChainSource>,
        wallet: Arc<dyn SellerWallet>,
        lightning: Arc<dyn Lightning>,
        transport: Arc<dyn SellerTransport>,
        seed: Arc<Seed>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        SellerEngine { cfg, store, chain, wallet, lightning, transport, seed, clock, guard: tokio::sync::Mutex::new(()) }
    }

    pub fn config(&self) -> &SellerConfig {
        &self.cfg
    }

    fn note(&self, ref_id: &str, message: &str) {
        tracing::info!(id = %ref_id, "{message}");
        let _ = self.store.append_history(ref_id, self.clock.now(), message);
    }

    fn save_swap(&self, swap: &mut SellerSwap) -> Result<()> {
        swap.updated_at = self.clock.now();
        self.store.save(swap, swap.updated_at)
    }

    fn save_listing(&self, listing: &Listing) -> Result<()> {
        self.store.save(listing, self.clock.now())
    }

    /// Check the Lightning node is the right kind of node and usable now.
    async fn check_lightning(&self) -> Result<crate::ln::NodeInfo> {
        let info = self.lightning.info().await?;
        if !self.cfg.network.lnd_network_names().contains(&info.network.as_str()) {
            return Err(Error::config(format!(
                "the Lightning node is on \"{}\" but this application is set to {}. Refusing to use it.",
                info.network,
                self.cfg.network.display_name()
            )));
        }
        if !info.synced_to_chain {
            return Err(Error::transient("the Lightning node is still syncing with the Bitcoin network"));
        }
        Ok(info)
    }

    fn build_terms(&self, new: &NewListing) -> Result<(f64, f64, FeeType, f64)> {
        if !(new.sats_per_unit.is_finite() && new.sats_per_unit > 0.0) {
            return Err(Error::validation("the price per unit must be greater than zero"));
        }
        if !(new.evr_bundle_price_sats.is_finite() && new.evr_bundle_price_sats > 0.0) {
            return Err(Error::validation("the price for the bundled EVR must be greater than zero"));
        }
        if !(new.evr_bundle_amount.is_finite() && new.evr_bundle_amount > 0.0) {
            return Err(Error::validation("the bundled EVR amount must be greater than zero"));
        }
        let rate_asset = 1e8 / new.sats_per_unit;
        let rate_evr = new.evr_bundle_amount / new.evr_bundle_price_sats * 1e8;
        let fee = if new.reference_page_compatible { 1.0 } else { 0.0 };
        Ok((rate_asset, rate_evr, FeeType::Absolute, fee))
    }

    /// Validate proposed listing terms against the wallet, chain and
    /// Lightning node without creating anything.
    pub async fn preflight(&self, new: &NewListing) -> Result<ListingPreflight> {
        crate::evr::validate_asset_name(&new.asset_name)?;
        if !crate::protocol::is_hex_of_len(&new.seller_pubkey, 64) {
            return Err(Error::validation("the seller identity key is not valid"));
        }
        let (rate_asset, rate_evr, fee_type, fee) = self.build_terms(new)?;
        let asset = self
            .chain
            .asset_info(&new.asset_name)
            .await?
            .ok_or_else(|| Error::validation(format!("asset {} does not exist on this network", new.asset_name)))?;
        if asset.toll_amount > 0 {
            return Err(Error::validation(format!(
                "{} charges a toll on transfers, which this application does not support yet",
                new.asset_name
            )));
        }
        // Reuse the offer's own validation so a listing can never publish
        // terms a buyer would reject.
        let probe = Offer {
            offer_id: "00".repeat(32),
            refund_pubkey: public_key_of(&self.seed.seller_refund_key("probe")),
            seller_pubkey: new.seller_pubkey.clone(),
            asset_name: new.asset_name.clone(),
            asset_min_amount: new.min_quantity,
            asset_max_amount: new.max_quantity,
            fee_type,
            fee,
            rate_asset_per_btc: rate_asset,
            evr_bundle_amount: new.evr_bundle_amount,
            rate_evr_per_btc: rate_evr,
            network: self.cfg.network,
        };
        probe.check_terms()?;
        let min_units = probe.check_quantity(new.min_quantity, Some(asset.units))?;
        probe.check_quantity(new.max_quantity, Some(asset.units))?;
        let min_price = probe.price(new.min_quantity)?.total_sats;
        let max_price = probe.price(new.max_quantity)?.total_sats;
        let bundle = to_base_units(new.evr_bundle_amount)?;
        let claim_fee = tx::htlc_spend_size(&new.asset_name, AddressKind::P2pkh) as u64 * crate::evr::chain::FALLBACK_FEE_RATE;
        if bundle < claim_fee + tx::DUST_LIMIT {
            return Err(Error::validation(format!(
                "bundle at least {} EVR with each sale so the buyer can pay the fee to claim the asset",
                format_units(claim_fee + tx::DUST_LIMIT)
            )));
        }

        let mut warnings = Vec::new();
        let asset_balance: u64 = self
            .wallet
            .asset_balances()
            .await?
            .into_iter()
            .find(|(name, _)| *name == new.asset_name)
            .map(|(_, amount)| amount)
            .unwrap_or(0);
        if asset_balance < min_units {
            return Err(Error::validation(format!(
                "the wallet holds {} {}, less than the minimum sale quantity",
                format_units(asset_balance),
                new.asset_name
            )));
        }
        if asset_balance < to_base_units(new.max_quantity)? {
            warnings.push(format!(
                "The wallet holds {} {}; buyers asking for more will be turned away.",
                format_units(asset_balance),
                new.asset_name
            ));
        }
        let evr_balance = self.wallet.evr_balance().await?;
        let fee_rate = self.chain.fee_rate().await?;
        let estimated_deposit_fee = 700 * fee_rate;
        if evr_balance < bundle + estimated_deposit_fee {
            return Err(Error::validation(format!(
                "the wallet needs at least {} EVR per sale ({} bundled plus fees) but holds {}",
                format_units(bundle + estimated_deposit_fee),
                format_units(bundle),
                format_units(evr_balance)
            )));
        }
        self.check_lightning().await?;
        let capacity = self.lightning.capacity().await?;
        match capacity {
            // One payment cannot cross more channels than the payer chooses
            // to split it over, so the largest single channel is the figure
            // that decides whether a sale can be paid for, not the total.
            Some(c) if c.largest_single_sats < max_price => warnings.push(format!(
                "Your Lightning node can take about {} sats in one payment, less than the largest possible sale ({max_price} sats). {}",
                c.largest_single_sats,
                if c.receivable_sats >= max_price {
                    "Its channels hold enough between them, so a buyer whose wallet splits a payment across routes can still pay, but one that does not will fail."
                } else {
                    "Larger payments will fail to arrive."
                }
            )),
            None => warnings.push(
                "Lightning receiving capacity could not be read with the configured macaroon, so it was not checked.".into(),
            ),
            _ => {}
        }
        let deliverable = deliverable_sats(&probe, asset_balance, min_units, new.max_quantity)?;
        Ok(ListingPreflight {
            asset_balance,
            evr_balance,
            max_price_sats: max_price,
            min_price_sats: min_price,
            capacity,
            sellable_sats: capacity.map_or(deliverable, |c| deliverable.min(c.largest_single_sats)),
            estimated_deposit_fee,
            warnings,
        })
    }

    /// What every live listing could sell right now, and what holds each one
    /// back. Read-only: it asks the wallet and the Lightning node, and
    /// changes nothing.
    pub async fn selling_capacity(&self) -> Result<SellingCapacity> {
        let capacity = match self.lightning.capacity().await {
            Ok(c) => c,
            // A node that cannot be reached leaves the figure unknown. Saying
            // so is the Lightning panel's job, not this one's.
            Err(e) if e.is_transient() => None,
            Err(e) => return Err(e),
        };
        let mut listings = Vec::new();
        for listing in self.store.list_active::<Listing>()? {
            let offer = listing.current_offer(&self.seed).unwrap_or_else(|| listing.offer(&listing.id, &self.seed));
            let inventory = self.wallet.asset_balance(&listing.asset_name).await?;
            let min_units = to_base_units(listing.min_quantity)?;
            let listing_max_sats = offer.price(listing.max_quantity)?.total_sats;
            let deliverable = deliverable_sats(&offer, inventory, min_units, listing.max_quantity)?;
            let sellable = capacity.map_or(deliverable, |c| deliverable.min(c.largest_single_sats));
            let limit = if deliverable == 0 {
                SellingLimit::Nothing
            } else if capacity.is_none() {
                SellingLimit::Unknown
            } else if sellable < deliverable {
                SellingLimit::Lightning
            } else if deliverable < listing_max_sats {
                SellingLimit::Inventory
            } else {
                SellingLimit::Listing
            };
            listings.push(ListingCapacity {
                listing_id: listing.id.clone(),
                asset_name: listing.asset_name.clone(),
                inventory,
                listing_max_sats,
                deliverable_sats: deliverable,
                sellable_sats: sellable,
                limit,
            });
        }
        let sellable_sats = listings.iter().map(|l| l.sellable_sats).max().unwrap_or(0);
        Ok(SellingCapacity { capacity, listings, sellable_sats })
    }

    /// Sign a refund for a sale that has a deposit, ready to be kept
    /// somewhere else (see [`StandbyRefund`]).
    ///
    /// Nothing is broadcast and nothing is saved here: the caller decides
    /// where it goes. Each call takes a fresh address from the wallet, so
    /// callers that keep one of these should keep the first and not ask
    /// again.
    pub async fn standby_refund(&self, swap: &SellerSwap) -> Result<StandbyRefund> {
        let outs = swap.funding.clone().ok_or_else(|| Error::validation("this sale has no deposit to reclaim"))?;
        let dest = self.wallet.new_address().await?;
        let size = tx::htlc_spend_size(&swap.offer.asset_name, dest.kind) as u64;
        // The fee cannot be raised later, and this may sit unused for hours,
        // so it is the higher of what the node suggests now and the rate the
        // network is known to relay at.
        let rate = self.chain.fee_rate().await?.max(crate::evr::chain::FALLBACK_FEE_RATE);
        let fee = (size * rate).min(outs.evr_value).max(size * MIN_FEE_RATE);
        let key = self.seed.seller_refund_key(&swap.offer.offer_id);
        let refund = tx::build_refund_tx(&swap.htlc, &outs, &dest, &key, fee)?;
        Ok(StandbyRefund {
            swap_id: swap.id.clone(),
            network: self.cfg.network,
            asset_name: outs.asset_name.clone(),
            asset_amount: outs.asset_amount,
            evr_amount: outs.evr_value,
            contract_txid: outs.txid.to_string(),
            asset_vout: outs.asset_vout,
            evr_vout: outs.evr_vout,
            valid_from_height: swap.htlc.timelock,
            broadcast_from_height: swap.htlc.timelock + self.cfg.refund_delay_blocks,
            txid: refund.compute_txid().to_string(),
            tx_hex: tx::tx_to_hex(&refund),
            fee,
            made_at: self.clock.now(),
        })
    }

    pub async fn create_listing(&self, new: NewListing) -> Result<Listing> {
        self.preflight(&new).await?;
        let _g = self.guard.lock().await;
        let (rate_asset, rate_evr, fee_type, fee) = self.build_terms(&new)?;
        let asset = self.chain.asset_info(&new.asset_name).await?.ok_or_else(|| Error::validation("asset not found"))?;
        let now = self.clock.now();
        let id = hex::encode(&random_bytes32()[..12]);
        let nostr_pubkey = public_key_of(&self.seed.listing_nostr_key(&id)).x_only_public_key().0;
        let listing = Listing {
            id,
            network: self.cfg.network,
            created_at: now,
            status: ListingStatus::Active,
            asset_name: new.asset_name,
            asset_units: asset.units,
            min_quantity: new.min_quantity,
            max_quantity: new.max_quantity,
            sats_per_unit: new.sats_per_unit,
            rate_asset_per_btc: rate_asset,
            evr_bundle_amount: new.evr_bundle_amount,
            rate_evr_per_btc: rate_evr,
            fee_type,
            fee,
            expires_at: new.valid_for_secs.map(|s| now + s),
            current_offer_id: None,
            nostr_pubkey: hex::encode(nostr_pubkey.serialize()),
            seller_pubkey: new.seller_pubkey,
            last_published_at: None,
            last_event_id: None,
            note: None,
            sales_completed: 0,
            announce: new.announce,
            announcement_id: None,
            announcement_retract_next: None,
            announcement_retracted: false,
        };
        self.save_listing(&listing)?;
        self.note(&listing.id, &format!("Listing created for {}.", listing.asset_name));
        drop(_g);
        self.step_listing(&listing.id).await
    }

    /// Withdraw a listing. Sales already under way continue to completion or refund.
    pub async fn cancel_listing(&self, listing_id: &str) -> Result<Listing> {
        let _g = self.guard.lock().await;
        let mut listing: Listing = self.store.require(listing_id)?;
        if listing.status == ListingStatus::Cancelled {
            return Ok(listing);
        }
        let open = listing.current_offer(&self.seed);
        listing.status = ListingStatus::Cancelled;
        listing.current_offer_id = None;
        listing.note = None;
        self.save_listing(&listing)?;
        self.note(&listing.id, "Listing withdrawn.");
        if let Some(offer) = open {
            if let Err(e) = self.transport.publish_status(&listing, &offer, StatusNote::OfferWithdrawn, None).await {
                tracing::warn!("could not announce withdrawal: {e}");
            }
        }
        self.retract_announcement(&mut listing).await;
        Ok(listing)
    }

    fn busy_swap(&self, listing_id: &str) -> Result<Option<SellerSwap>> {
        Ok(self
            .store
            .list_active::<SellerSwap>()?
            .into_iter()
            .find(|s| s.listing_id == listing_id && s.state.is_pre_deposit()))
    }

    /// Keep a listing published: open a fresh offer when none is open, refresh
    /// it periodically, and retire it on expiry.
    pub async fn step_listing(&self, listing_id: &str) -> Result<Listing> {
        let _g = self.guard.lock().await;
        let mut listing: Listing = self.store.require(listing_id)?;
        if listing.status != ListingStatus::Active {
            return Ok(listing);
        }
        let now = self.clock.now();
        if listing.expires_at.is_some_and(|t| now >= t) {
            let open = listing.current_offer(&self.seed);
            listing.status = ListingStatus::Expired;
            listing.current_offer_id = None;
            self.save_listing(&listing)?;
            self.note(&listing.id, "Listing expired.");
            if let Some(offer) = open {
                let _ = self.transport.publish_status(&listing, &offer, StatusNote::OfferWithdrawn, None).await;
            }
            self.retract_announcement(&mut listing).await;
            return Ok(listing);
        }
        if self.busy_swap(&listing.id)?.is_some() {
            return Ok(listing);
        }
        if listing.current_offer_id.is_none() {
            // Only open an offer the wallet can actually honour right now.
            let min_units = to_base_units(listing.min_quantity)?;
            let spendable: u64 = self
                .wallet
                .asset_utxos(&listing.asset_name)
                .await?
                .iter()
                .filter_map(|u| crate::evr::OutputScript::parse(&u.script_pubkey).ok()?.asset.map(|a| a.amount))
                .sum();
            if spendable < min_units {
                // Nothing to sell this minute. Either the rest is change from
                // the last sale that has not confirmed yet, or a sale is
                // under way that could still hand the asset back, or it is
                // simply gone. Only the last ends the listing, and only once
                // it has sold something: a listing that never had stock may
                // be waiting for a delivery.
                // A listing that has never sold is waiting, not finished, and
                // asking the wallet and the store costs a round trip each, so
                // that cheap test goes first.
                if listing.sales_completed > 0 {
                    let held = self.wallet.asset_balance(&listing.asset_name).await?;
                    // Any sale of this asset, not only this listing's: a
                    // second listing of the same asset may be holding the
                    // rest of the stock in a contract that can still come
                    // back. Ending this one now would be for good.
                    let sale_under_way = self
                        .store
                        .list_active::<SellerSwap>()?
                        .iter()
                        .any(|s| s.listing_id == listing.id || s.offer.asset_name == listing.asset_name);
                    if held < min_units && !sale_under_way {
                        listing.status = ListingStatus::SoldOut;
                        listing.current_offer_id = None;
                        listing.note = None;
                        self.save_listing(&listing)?;
                        self.note(&listing.id, &format!("Sold out: the wallet no longer holds enough {} for another sale.", listing.asset_name));
                        self.retract_announcement(&mut listing).await;
                        return Ok(listing);
                    }
                }
                let note = format!(
                    "Waiting for {} to become spendable in the wallet (change from the last sale is unconfirmed, or the wallet does not hold enough).",
                    listing.asset_name
                );
                if listing.note.as_deref() != Some(note.as_str()) {
                    listing.note = Some(note);
                    self.save_listing(&listing)?;
                }
                return Ok(listing);
            }
            listing.current_offer_id = Some(hex::encode(random_bytes32()));
            listing.last_published_at = None;
            listing.note = None;
            self.save_listing(&listing)?;
        }
        let due = listing.last_published_at.is_none_or(|t| now.saturating_sub(t) >= self.cfg.republish_secs);
        if due {
            let offer = listing.current_offer(&self.seed).expect("offer id set above");
            let event_id = self.transport.publish_offer(&listing, &offer).await?;
            listing.last_published_at = Some(now);
            listing.last_event_id = event_id;
            self.save_listing(&listing)?;
        }
        if listing.announce && listing.announcement_id.is_none() && listing.last_published_at.is_some() {
            // Asked for when the listing was created, and made once the offer
            // itself is out. If it does not go through it is tried again on a
            // later pass; once it has, it is never repeated.
            match self.transport.announce_listing(&listing).await {
                Ok(Some(id)) => {
                    listing.announcement_id = Some(id);
                    self.save_listing(&listing)?;
                    self.note(&listing.id, "Announced in a public note.");
                }
                Ok(None) => {
                    listing.announce = false;
                    self.save_listing(&listing)?;
                }
                Err(e) => tracing::warn!("could not announce the listing: {e}"),
            }
        }
        Ok(listing)
    }

    /// Ask for a finished listing's announcement to be taken down, if it
    /// had one and that has not already been done. If the request does not
    /// get through (the relays may be unreachable at that moment), nothing
    /// is recorded and [`Self::tick`] tries again later.
    async fn retract_announcement(&self, listing: &mut Listing) {
        let Some(id) = listing.announcement_id.clone().filter(|_| !listing.announcement_retracted) else { return };
        match self.transport.retract_announcement(listing, &id).await {
            Ok(()) => {
                listing.announcement_retracted = true;
                listing.announcement_retract_next = None;
                if let Err(e) = self.save_listing(listing) {
                    tracing::warn!("could not record that the announcement was retracted: {e}");
                }
                self.note(&listing.id, "Asked relays to delete the public note.");
            }
            Err(e) => {
                // Wait before trying again. A relay that refused this one, or
                // an identity that cannot sign for the note at all, would
                // otherwise be asked every few seconds for as long as the
                // application runs.
                let wait = if e.is_transient() { RETRACT_RETRY_SECS } else { RETRACT_RETRY_GIVEN_UP_SECS };
                listing.announcement_retract_next = Some(self.clock.now() + wait);
                if let Err(e) = self.save_listing(listing) {
                    tracing::warn!("could not record when to retract the announcement again: {e}");
                }
                tracing::warn!(listing = %listing.id, "could not retract the listing's announcement yet, trying again in {wait}s: {e}");
            }
        }
    }

    async fn reply_error(&self, listing: &Listing, buyer_pubkey: &str, message: &str) {
        let reply = Reply::Error(message.to_string());
        if let Err(e) = self.transport.send_reply(listing, buyer_pubkey, &reply).await {
            tracing::warn!("could not send a decline to the buyer: {e}");
        }
    }

    /// Handle a buyer's acceptance of the listing's open offer.
    ///
    /// The transport has already authenticated `buyer_pubkey` as the sender
    /// and established that the message was addressed to this listing.
    pub async fn handle_accept(&self, listing_id: &str, buyer_pubkey: &str, msg: AcceptMessage) -> Result<Option<SellerSwap>> {
        let _g = self.guard.lock().await;
        let mut listing: Listing = self.store.require(listing_id)?;

        // A repeat of a request we already answered gets the same answer, not
        // a second invoice. Any other reuse of a payment hash is refused: a
        // hash whose secret may already be public must never guard a new sale.
        let earlier: Vec<SellerSwap> = self.store.find_by_index(&msg.hash)?;
        if let Some(prev) = earlier.first() {
            if prev.buyer_pubkey == buyer_pubkey && prev.offer.offer_id == msg.offer_id && prev.state == SellerState::WaitingForPayment {
                if let Some(invoice) = &prev.invoice {
                    self.transport.send_reply(&listing, buyer_pubkey, &Reply::Invoice(invoice.clone())).await?;
                }
                return Ok(Some(prev.clone()));
            }
            self.reply_error(&listing, buyer_pubkey, "this payment hash has already been used; start a new purchase").await;
            return Ok(None);
        }

        if listing.status != ListingStatus::Active || listing.current_offer_id.as_deref() != Some(msg.offer_id.as_str()) {
            self.reply_error(&listing, buyer_pubkey, "this offer is no longer available").await;
            return Ok(None);
        }
        if self.busy_swap(&listing.id)?.is_some() {
            self.reply_error(&listing, buyer_pubkey, "this offer has just been taken by another buyer").await;
            return Ok(None);
        }
        let offer = listing.current_offer(&self.seed).expect("checked above");

        let height = match self.chain.block_height().await {
            Ok(h) => h,
            Err(e) => {
                self.reply_error(&listing, buyer_pubkey, "the seller cannot reach the Evrmore network right now; try again shortly").await;
                return Err(e);
            }
        };
        let accepted = match validate_accept(&msg, &offer, height, listing.asset_units, &self.cfg.accept_policy) {
            Ok(v) => v,
            Err(e) => {
                self.reply_error(&listing, buyer_pubkey, &e.to_string()).await;
                return Ok(None);
            }
        };

        // Can we actually deliver? Build (but do not sign) the deposit now.
        let fee_rate = self.chain.fee_rate().await?;
        let plan = self.plan_funding(&accepted.htlc, &offer.asset_name, accepted.asset_amount, accepted.evr_amount, fee_rate).await;
        if let Err(e) = plan {
            let public = if e.is_transient() { "the seller's wallet is unavailable right now; try again shortly" } else { "the seller cannot fill this quantity right now" };
            self.reply_error(&listing, buyer_pubkey, public).await;
            listing.note = Some(format!("A buyer was turned away: {e}"));
            self.save_listing(&listing)?;
            let _ = self.transport.publish_status(&listing, &offer, StatusNote::FundingFailed, None).await;
            return Ok(None);
        }
        if let Err(e) = self.check_lightning().await {
            self.reply_error(&listing, buyer_pubkey, "the seller's Lightning node is unavailable right now; try again shortly").await;
            return Err(e);
        }

        let now = self.clock.now();
        let mut swap = SellerSwap {
            id: hex::encode(&random_bytes32()[..12]),
            network: self.cfg.network,
            state: SellerState::WaitingForPayment,
            created_at: now,
            updated_at: now,
            listing_id: listing.id.clone(),
            offer: offer.clone(),
            buyer_pubkey: buyer_pubkey.to_string(),
            quantity: accepted.quantity,
            asset_amount: accepted.asset_amount,
            evr_amount: accepted.evr_amount,
            price_sats: accepted.price.total_sats,
            htlc: accepted.htlc.clone(),
            htlc_address: accepted.htlc_address.clone(),
            invoice: None,
            pay_deadline: now + self.cfg.payment_window_secs,
            funding: None,
            funding_hex: None,
            funding_inputs: Vec::new(),
            funding_fee: None,
            funding_height: None,
            preimage: None,
            claim_txid: None,
            refund_txid: None,
            refund_hex: None,
            void_txid: None,
            void_hex: None,
            void_reason: None,
            outcome: None,
            attention: None,
            last_problem: None,
        };
        // Persist before creating the invoice, so an invoice can never exist
        // on the node without a record here that will later cancel it.
        self.save_swap(&mut swap)?;
        listing.current_offer_id = None;
        listing.note = Some("A buyer is paying.".into());
        self.save_listing(&listing)?;

        let invoice = match self.issue_invoice(&swap).await {
            Ok(i) => i,
            Err(e) => {
                swap.state = SellerState::Cancelled;
                swap.outcome = Some(format!("Could not create a Lightning invoice: {e}"));
                self.save_swap(&mut swap)?;
                listing.note = swap.outcome.clone();
                self.save_listing(&listing)?;
                self.reply_error(&listing, buyer_pubkey, "the seller could not create an invoice; try again shortly").await;
                return Err(e);
            }
        };
        swap.invoice = Some(invoice.clone());
        self.save_swap(&mut swap)?;
        self.note(
            &swap.id,
            &format!(
                "Buyer requested {} {} for {} sats. Invoice issued; waiting for payment.",
                format_units(swap.asset_amount),
                swap.offer.asset_name,
                swap.price_sats
            ),
        );
        if let Err(e) = self.transport.publish_status(&listing, &offer, StatusNote::OfferTaken, None).await {
            tracing::warn!("could not publish offer_taken: {e}");
        }
        self.transport.send_reply(&listing, buyer_pubkey, &Reply::Invoice(invoice)).await?;
        Ok(Some(swap))
    }

    async fn issue_invoice(&self, swap: &SellerSwap) -> Result<String> {
        let req = HoldInvoiceRequest {
            payment_hash: swap.htlc.payment_hash,
            amount_sats: swap.price_sats,
            memo: format!("EvrLight: {} {}", format_units(swap.asset_amount), swap.offer.asset_name),
            expiry_secs: self.cfg.payment_window_secs as u32,
            cltv_expiry_blocks: self.cfg.invoice_cltv_blocks,
        };
        self.lightning.add_hold_invoice(&req).await
    }

    async fn plan_funding(
        &self,
        htlc: &HtlcParams,
        asset_name: &str,
        asset_amount: u64,
        evr_amount: u64,
        fee_rate: u64,
    ) -> Result<tx::FundingPlan> {
        let evr_utxos = self.wallet.evr_utxos().await?;
        let asset_utxos = self.wallet.asset_utxos(asset_name).await?;
        let change = self.wallet.new_address().await?;
        tx::build_funding_tx(&FundingRequest {
            network: self.cfg.network,
            htlc,
            asset_name,
            asset_amount,
            evr_amount,
            evr_utxos: &evr_utxos,
            asset_utxos: &asset_utxos,
            change_address: &change,
            fee_rate,
        })
    }

    pub async fn tick(&self) {
        let swaps: Vec<SellerSwap> = self.store.list_active().unwrap_or_default();
        for swap in swaps {
            if let Err(e) = self.step_swap(&swap.id).await {
                tracing::warn!(swap = %swap.id, "step failed: {e}");
            }
        }
        let listings: Vec<Listing> = self.store.list_active().unwrap_or_default();
        for listing in listings {
            if let Err(e) = self.step_listing(&listing.id).await {
                tracing::warn!(listing = %listing.id, "listing step failed: {e}");
            }
        }
        // Finished listings whose public note has not been taken down yet:
        // the relays may have been out of reach when the listing ended. One
        // per pass, and never before its next attempt is due, so that this
        // cannot crowd out the sales work that shares the same lock.
        let now = self.clock.now();
        let finished: Vec<Listing> = self.store.list().unwrap_or_default();
        for listing in finished {
            if listing.status == ListingStatus::Active || listing.announcement_id.is_none() || listing.announcement_retracted {
                continue;
            }
            if listing.announcement_retract_next.is_some_and(|due| due > now) {
                continue;
            }
            let _g = self.guard.lock().await;
            if let Ok(mut current) = self.store.require::<Listing>(&listing.id) {
                if current.status != ListingStatus::Active {
                    self.retract_announcement(&mut current).await;
                }
            }
            break;
        }
    }

    /// Advance one sale. Safe to call at any time, any number of times.
    pub async fn step_swap(&self, swap_id: &str) -> Result<SellerSwap> {
        let _g = self.guard.lock().await;
        let mut swap: SellerSwap = self.store.require(swap_id)?;
        if swap.state.is_terminal() {
            return Ok(swap);
        }
        let result = match swap.state {
            SellerState::WaitingForPayment => self.step_waiting_for_payment(&mut swap).await,
            SellerState::PaymentHeld => self.step_payment_held(&mut swap).await,
            SellerState::WaitingForClaim => self.step_waiting_for_claim(&mut swap).await,
            SellerState::Settling => self.step_settling(&mut swap).await,
            SellerState::RefundPending => self.step_refund_pending(&mut swap).await,
            SellerState::Voiding => self.step_voiding(&mut swap).await,
            _ => Ok(()),
        };
        match result {
            Ok(()) => {
                if swap.last_problem.take().is_some() {
                    self.save_swap(&mut swap)?;
                }
            }
            Err(e) => {
                let text = e.to_string();
                if swap.last_problem.as_deref() != Some(text.as_str()) {
                    swap.last_problem = Some(text.clone());
                    self.save_swap(&mut swap)?;
                    self.note(&swap.id, &format!("Problem (will retry): {text}"));
                }
                if !e.is_transient() {
                    return Err(e);
                }
            }
        }
        Ok(swap)
    }

    /// End a sale before any deposit was made: cancel the invoice (returning
    /// any held payment to the buyer) and reopen the listing.
    async fn cancel_before_deposit(&self, swap: &mut SellerSwap, reason: &str, note: StatusNote) -> Result<()> {
        self.lightning.cancel_invoice(&swap.htlc.payment_hash).await?;
        if !swap.funding_inputs.is_empty() {
            let outpoints: Vec<_> = swap.funding_inputs.iter().map(|u| u.outpoint()).collect();
            let _ = self.wallet.set_reserved(&outpoints, false).await;
        }
        swap.state = SellerState::Cancelled;
        swap.outcome = Some(reason.to_string());
        self.save_swap(swap)?;
        self.note(&swap.id, reason);
        if let Some(mut listing) = self.store.load::<Listing>(&swap.listing_id)? {
            listing.note = None;
            self.save_listing(&listing)?;
            let _ = self.transport.publish_status(&listing, &swap.offer, note, Some(&swap.buyer_pubkey)).await;
        }
        Ok(())
    }

    /// The conditions under which it is safe to put assets into the contract.
    async fn deposit_is_safe(&self, swap: &SellerSwap) -> Result<std::result::Result<(), String>> {
        let Some(status) = self.lightning.lookup_invoice(&swap.htlc.payment_hash).await? else {
            return Ok(Err("the invoice no longer exists on the Lightning node".into()));
        };
        if status.state != InvoiceState::Accepted {
            return Ok(Err("the buyer's payment is no longer being held".into()));
        }
        if status.amount_paid_sats < swap.price_sats {
            return Ok(Err(format!(
                "the held payment is {} sats, less than the price of {} sats",
                status.amount_paid_sats, swap.price_sats
            )));
        }
        let info = self.check_lightning().await?;
        let Some(expiry) = status.htlc_expiry_height else {
            return Ok(Err("the Lightning node did not report when the held payment times out".into()));
        };
        let height = self.chain.block_height().await?;
        let evr_blocks_left = swap.htlc.timelock.saturating_sub(height);
        if evr_blocks_left < self.cfg.min_evr_blocks_at_funding {
            return Ok(Err(format!(
                "only {evr_blocks_left} Evrmore blocks remain before the contract deadline, too few to deliver safely"
            )));
        }
        let ln_blocks_left = expiry.saturating_sub(info.block_height);
        let needed = self.cfg.required_ln_blocks(evr_blocks_left);
        if ln_blocks_left < needed {
            return Ok(Err(format!(
                "the held payment times out in {ln_blocks_left} Bitcoin blocks, but {needed} are needed to be sure of collecting it"
            )));
        }
        Ok(Ok(()))
    }

    async fn step_waiting_for_payment(&self, swap: &mut SellerSwap) -> Result<()> {
        if swap.invoice.is_none() {
            // Crash between persisting the swap and learning the invoice
            // text: the buyer never got an invoice, so just clean up.
            return self.cancel_before_deposit(swap, "The sale was interrupted before an invoice was sent. Nothing was at risk.", StatusNote::FundingFailed).await;
        }
        let status = self.lightning.lookup_invoice(&swap.htlc.payment_hash).await?;
        let state = status.as_ref().map(|s| s.state);
        match state {
            None | Some(InvoiceState::Canceled) => {
                self.cancel_before_deposit(swap, "The invoice was cancelled or expired before the buyer paid.", StatusNote::BuyerNeverPaid).await
            }
            Some(InvoiceState::Open) => {
                if self.clock.now() > swap.pay_deadline {
                    self.cancel_before_deposit(swap, "The buyer did not pay in time. The listing is open again.", StatusNote::BuyerNeverPaid).await
                } else {
                    Ok(())
                }
            }
            Some(InvoiceState::Settled) => {
                swap.state = SellerState::Failed;
                swap.attention = Some(
                    "The invoice shows as settled although no deposit was made. This should be impossible; nothing was delivered. Please report this.".into(),
                );
                swap.outcome = swap.attention.clone();
                self.save_swap(swap)?;
                self.note(&swap.id, swap.attention.as_deref().unwrap_or_default());
                Ok(())
            }
            Some(InvoiceState::Accepted) => {
                if let Err(reason) = self.deposit_is_safe(swap).await? {
                    return self
                        .cancel_before_deposit(
                            swap,
                            &format!("Payment arrived but the sale was stopped: {reason}. The payment was returned to the buyer."),
                            StatusNote::FundingFailed,
                        )
                        .await;
                }
                self.note(&swap.id, "Payment is held by your Lightning node. Depositing the asset.");
                let fee_rate = self.chain.fee_rate().await?;
                let plan = match self
                    .plan_funding(&swap.htlc, &swap.offer.asset_name, swap.asset_amount, swap.evr_amount, fee_rate)
                    .await
                {
                    Ok(p) => p,
                    Err(e) if e.is_transient() => return Err(e),
                    Err(e) => {
                        return self
                            .cancel_before_deposit(
                                swap,
                                &format!("Payment arrived but the deposit could not be built: {e}. The payment was returned to the buyer."),
                                StatusNote::FundingFailed,
                            )
                            .await
                    }
                };
                let signed = match self.wallet.sign(&plan.unsigned_tx, &plan.inputs).await {
                    Ok(t) => t,
                    Err(e) if e.is_transient() => return Err(e),
                    Err(e) => {
                        return self
                            .cancel_before_deposit(
                                swap,
                                &format!("Payment arrived but the wallet would not sign the deposit: {e}. The payment was returned to the buyer."),
                                StatusNote::FundingFailed,
                            )
                            .await
                    }
                };
                // The wallet must have signed the transaction we built and nothing else.
                let same_shape = signed.output == plan.unsigned_tx.output
                    && signed.lock_time == plan.unsigned_tx.lock_time
                    && signed.input.len() == plan.unsigned_tx.input.len()
                    && signed.input.iter().zip(&plan.unsigned_tx.input).all(|(a, b)| a.previous_output == b.previous_output && a.sequence == b.sequence)
                    && signed.input.iter().all(|i| !i.script_sig.is_empty());
                if !same_shape {
                    return self
                        .cancel_before_deposit(
                            swap,
                            "The wallet returned a different transaction from the one it was asked to sign. Nothing was sent. The payment was returned to the buyer.",
                            StatusNote::FundingFailed,
                        )
                        .await;
                }
                let outs = plan.htlc_outputs(&signed);
                swap.funding = Some(outs.clone());
                swap.funding_hex = Some(tx::tx_to_hex(&signed));
                swap.funding_inputs = plan.inputs.clone();
                swap.funding_fee = Some(plan.fee);
                swap.state = SellerState::PaymentHeld;
                // Persist the signed deposit before broadcasting it.
                self.save_swap(swap)?;
                let outpoints: Vec<_> = plan.inputs.iter().map(|u| u.outpoint()).collect();
                let _ = self.wallet.set_reserved(&outpoints, true).await;
                self.broadcast_deposit(swap).await
            }
        }
    }

    async fn broadcast_deposit(&self, swap: &mut SellerSwap) -> Result<()> {
        let deposit = tx::tx_from_hex(swap.funding_hex.as_deref().ok_or_else(|| Error::internal("no deposit to broadcast"))?)?;
        let height = self.chain.block_height().await?;
        match self.chain.broadcast(&deposit).await {
            Ok(BroadcastOutcome::Accepted(txid)) | Ok(BroadcastOutcome::AlreadyKnown(txid)) => {
                swap.state = SellerState::WaitingForClaim;
                swap.funding_height.get_or_insert(height);
                self.save_swap(swap)?;
                self.note(&swap.id, &format!("Asset deposited in transaction {txid}. Waiting for the buyer to claim it."));
                if let Some(mut listing) = self.store.load::<Listing>(&swap.listing_id)? {
                    listing.note = None;
                    self.save_listing(&listing)?;
                    let _ = self
                        .transport
                        .publish_status(&listing, &swap.offer, StatusNote::BuyerInvoicePaid, Some(&swap.buyer_pubkey))
                        .await;
                }
                Ok(())
            }
            Err(e) if e.is_transient() => Err(e),
            Err(e) => self.begin_void(swap, &format!("the network refused the deposit transaction ({e})")).await,
        }
    }

    /// Abandon a signed deposit safely.
    ///
    /// A signed deposit may have reached other nodes even if ours no longer
    /// has it, and anyone holding a copy (including the buyer) could
    /// broadcast it later. Simply forgetting it would leave the asset
    /// claimable with no payment held. So one of its inputs is spent back to
    /// the wallet first; only when that is done is the sale closed.
    async fn begin_void(&self, swap: &mut SellerSwap, reason: &str) -> Result<()> {
        swap.state = SellerState::Voiding;
        swap.void_reason = Some(reason.to_string());
        self.save_swap(swap)?;
        self.note(
            &swap.id,
            &format!("Stopping this sale: {reason}. Making sure the prepared deposit can never be used."),
        );
        self.step_voiding(swap).await
    }

    async fn step_voiding(&self, swap: &mut SellerSwap) -> Result<()> {
        let outs = swap.funding.clone().ok_or_else(|| Error::internal("void state without deposit"))?;
        // If the deposit made it onto the network after all, the sale is live.
        if self.chain.get_tx(&outs.txid).await?.is_some() {
            swap.state = SellerState::WaitingForClaim;
            let height = self.chain.block_height().await?;
            swap.funding_height.get_or_insert(height);
            swap.void_txid = None;
            swap.void_hex = None;
            self.save_swap(swap)?;
            self.note(&swap.id, "The deposit reached the network after all. Waiting for the buyer to claim it, or for the deadline.");
            return Ok(());
        }
        let reason = swap.void_reason.clone().unwrap_or_else(|| "the sale could not proceed".into());
        // Any input already spent elsewhere makes the deposit permanently invalid.
        let mut dead = false;
        for input in &swap.funding_inputs {
            if !self.chain.is_unspent(&input.outpoint()).await? {
                dead = true;
            }
        }
        let void_confirmed = match &swap.void_txid {
            Some(id) => {
                let txid: bitcoin::Txid = id.parse().map_err(|_| Error::internal("stored void id is corrupt"))?;
                self.chain.get_tx(&txid).await?.map(|i| i.confirmations >= 1)
            }
            None => None,
        };
        if void_confirmed == Some(true) || (dead && void_confirmed.is_none()) {
            return self
                .cancel_before_deposit(
                    swap,
                    &format!("The sale was stopped: {reason}. The prepared deposit was voided, nothing left your wallet, and any held payment was returned to the buyer."),
                    StatusNote::FundingFailed,
                )
                .await;
        }
        if void_confirmed == Some(false) {
            // In the mempool: the deposit can no longer enter it. Release the buyer now.
            self.lightning.cancel_invoice(&swap.htlc.payment_hash).await?;
            return Ok(());
        }
        let void_tx = match &swap.void_hex {
            Some(h) => tx::tx_from_hex(h)?,
            None => {
                let dest = self.wallet.new_address().await?;
                let (unsigned, inputs) = tx::build_void_tx(&swap.funding_inputs, &dest, self.chain.fee_rate().await?)?;
                let signed = self.wallet.sign(&unsigned, &inputs).await?;
                if signed.output != unsigned.output || signed.input.len() != unsigned.input.len() {
                    return Err(Error::internal("the wallet returned a different transaction from the one it was asked to sign"));
                }
                swap.void_txid = Some(signed.compute_txid().to_string());
                swap.void_hex = Some(tx::tx_to_hex(&signed));
                self.save_swap(swap)?;
                signed
            }
        };
        self.chain.broadcast(&void_tx).await?;
        Ok(())
    }

    /// A signed deposit exists but we do not know that it was broadcast
    /// (crash or network failure in between).
    async fn step_payment_held(&self, swap: &mut SellerSwap) -> Result<()> {
        let outs = swap.funding.clone().ok_or_else(|| Error::internal("held state without deposit"))?;
        if self.chain.get_tx(&outs.txid).await?.is_some() {
            swap.state = SellerState::WaitingForClaim;
            let height = self.chain.block_height().await?;
            swap.funding_height.get_or_insert(height);
            self.save_swap(swap)?;
            self.note(&swap.id, "The deposit is on the network. Waiting for the buyer to claim it.");
            return Ok(());
        }
        // Not on the network. Only (re)send it if doing so is still safe.
        match self.deposit_is_safe(swap).await? {
            Ok(()) => self.broadcast_deposit(swap).await,
            Err(reason) => self.begin_void(swap, &format!("the deposit was prepared but not sent, and sending it now would not be safe ({reason})")).await,
        }
    }

    /// Find out how the contract was spent and react.
    async fn handle_spent_contract(&self, swap: &mut SellerSwap, outs: &HtlcOutputs) -> Result<bool> {
        let from = swap.funding_height.unwrap_or(0);
        let mut spender = None;
        for outpoint in [outs.evr_outpoint(), outs.asset_outpoint()] {
            if !self.chain.is_unspent(&outpoint).await? {
                spender = self.chain.find_spender(&outpoint, from).await?;
                if spender.is_some() {
                    break;
                }
                return Err(Error::transient("the deposit was spent but the spending transaction is not visible yet"));
            }
        }
        let Some(txid) = spender else { return Ok(false) };
        let info = self
            .chain
            .get_tx(&txid)
            .await?
            .ok_or_else(|| Error::transient("the transaction spending the deposit could not be fetched"))?;
        match tx::classify_htlc_spend(&info.tx, &swap.htlc, outs) {
            Some(HtlcSpend::Claim(preimage)) => {
                // Persist the secret first: it is the only thing that gets us paid.
                swap.preimage = Some(hex::encode(preimage));
                swap.claim_txid = Some(txid.to_string());
                swap.state = SellerState::Settling;
                self.save_swap(swap)?;
                self.note(&swap.id, &format!("The buyer claimed the asset in transaction {txid}. Collecting the Lightning payment."));
                self.step_settling(swap).await?;
            }
            Some(HtlcSpend::Refund) => {
                // Our own refund (possibly a different one from the copy on record).
                let id = txid.to_string();
                if swap.refund_txid.as_deref() != Some(id.as_str()) || swap.state != SellerState::RefundPending {
                    swap.refund_txid = Some(id);
                    swap.state = SellerState::RefundPending;
                    self.save_swap(swap)?;
                }
            }
            None => {
                let text = format!("The deposit was spent by a transaction this application does not recognise ({txid}).");
                if swap.attention.as_deref() != Some(text.as_str()) {
                    swap.attention = Some(text.clone());
                    self.save_swap(swap)?;
                    self.note(&swap.id, &text);
                }
            }
        }
        Ok(true)
    }

    async fn step_waiting_for_claim(&self, swap: &mut SellerSwap) -> Result<()> {
        let outs = swap.funding.clone().ok_or_else(|| Error::internal("claim-wait state without deposit"))?;
        if self.chain.get_tx(&outs.txid).await?.is_none() {
            // Dropped from the mempool or reorganised out. Put it back while
            // that is still safe; otherwise leave it and tell the seller.
            return match self.deposit_is_safe(swap).await? {
                Ok(()) => {
                    let deposit = tx::tx_from_hex(swap.funding_hex.as_deref().unwrap_or_default())?;
                    self.chain.broadcast(&deposit).await?;
                    self.note(&swap.id, "The deposit had dropped off the network and was sent again.");
                    Ok(())
                }
                Err(reason) => self.begin_void(swap, &format!("the deposit dropped off the network and it is no longer safe to resend it ({reason})")).await,
            };
        }
        if self.handle_spent_contract(swap, &outs).await? {
            return Ok(());
        }

        let height = self.chain.block_height().await?;
        if height >= swap.htlc.timelock + self.cfg.refund_delay_blocks {
            let dest = self.wallet.new_address().await?;
            let size = tx::htlc_spend_size(&swap.offer.asset_name, dest.kind) as u64;
            let fee = (size * self.chain.fee_rate().await?).min(outs.evr_value).max(size * MIN_FEE_RATE);
            let key = self.seed.seller_refund_key(&swap.offer.offer_id);
            let refund = tx::build_refund_tx(&swap.htlc, &outs, &dest, &key, fee)?;
            swap.refund_txid = Some(refund.compute_txid().to_string());
            swap.refund_hex = Some(tx::tx_to_hex(&refund));
            swap.state = SellerState::RefundPending;
            self.save_swap(swap)?;
            self.note(
                &swap.id,
                &format!("The buyer did not claim the asset before the deadline. Reclaiming it with transaction {}.", refund.compute_txid()),
            );
            self.chain.broadcast(&refund).await?;
            return Ok(());
        }

        // While waiting, make sure the payment is still there to collect.
        if swap.attention.is_none() {
            if let Some(status) = self.lightning.lookup_invoice(&swap.htlc.payment_hash).await? {
                if status.state == InvoiceState::Canceled {
                    swap.attention = Some(format!(
                        "The buyer's Lightning payment is no longer being held (it timed out or was cancelled). The asset stays locked until block {} and will then be reclaimed automatically, but until then the buyer could still claim it without paying. Keep the application running.",
                        swap.htlc.timelock + self.cfg.refund_delay_blocks
                    ));
                    self.save_swap(swap)?;
                    self.note(&swap.id, swap.attention.as_deref().unwrap_or_default());
                }
            }
        }
        Ok(())
    }

    async fn step_settling(&self, swap: &mut SellerSwap) -> Result<()> {
        let preimage: [u8; 32] = hex::decode(swap.preimage.as_deref().ok_or_else(|| Error::internal("settling without secret"))?)?
            .try_into()
            .map_err(|_| Error::internal("stored secret is corrupt"))?;
        let settle_result = self.lightning.settle_invoice(&preimage).await;
        let status = self.lightning.lookup_invoice(&swap.htlc.payment_hash).await?;
        match status.map(|s| s.state) {
            Some(InvoiceState::Settled) => {
                swap.state = SellerState::Completed;
                swap.attention = None;
                swap.outcome = Some(format!(
                    "Completed. Sold {} {} for {} sats.",
                    format_units(swap.asset_amount),
                    swap.offer.asset_name,
                    swap.price_sats
                ));
                self.save_swap(swap)?;
                self.note(&swap.id, swap.outcome.as_deref().unwrap_or_default());
                if let Some(mut listing) = self.store.load::<Listing>(&swap.listing_id)? {
                    listing.sales_completed += 1;
                    self.save_listing(&listing)?;
                    let _ = self
                        .transport
                        .publish_status(&listing, &swap.offer, StatusNote::BuyerInvoiceSettled, Some(&swap.buyer_pubkey))
                        .await;
                }
                Ok(())
            }
            Some(InvoiceState::Canceled) | None => {
                swap.state = SellerState::Failed;
                swap.attention = Some(
                    "The buyer claimed the asset, but the Lightning payment had already timed out or been cancelled, so it could not be collected. The asset is gone and no payment was received.".into(),
                );
                swap.outcome = swap.attention.clone();
                self.save_swap(swap)?;
                self.note(&swap.id, swap.attention.as_deref().unwrap_or_default());
                Ok(())
            }
            _ => {
                settle_result?;
                Err(Error::transient("the Lightning node has not confirmed the settlement yet"))
            }
        }
    }

    async fn step_refund_pending(&self, swap: &mut SellerSwap) -> Result<()> {
        let outs = swap.funding.clone().ok_or_else(|| Error::internal("refund state without deposit"))?;
        let refund_hex = swap.refund_hex.clone();
        let refund_txid = swap.refund_txid.clone().ok_or_else(|| Error::internal("refund state without refund"))?;
        let txid: bitcoin::Txid = refund_txid.parse().map_err(|_| Error::internal("stored refund id is corrupt"))?;

        if let Some(info) = self.chain.get_tx(&txid).await? {
            if info.confirmations >= self.cfg.refund_confirmations {
                // Only now is it certain the buyer cannot claim: release the payment.
                self.lightning.cancel_invoice(&swap.htlc.payment_hash).await?;
                swap.state = SellerState::Refunded;
                swap.attention = None;
                swap.outcome = Some(format!(
                    "The buyer never claimed the asset. {} {} was returned to your wallet and the buyer's payment was released back to them.",
                    format_units(swap.asset_amount),
                    swap.offer.asset_name
                ));
                self.save_swap(swap)?;
                self.note(&swap.id, swap.outcome.as_deref().unwrap_or_default());
            }
            return Ok(());
        }
        // The refund is not on the network. Was the contract claimed instead?
        if !self.chain.is_unspent(&outs.evr_outpoint()).await? || !self.chain.is_unspent(&outs.asset_outpoint()).await? {
            self.handle_spent_contract(swap, &outs).await?;
            return Ok(());
        }
        if let Some(hex_str) = refund_hex {
            self.chain.broadcast(&tx::tx_from_hex(&hex_str)?).await?;
        }
        Ok(())
    }

    /// Total EVR the seller should keep available per open listing, for display.
    pub fn evr_needed_per_sale(listing: &Listing) -> u64 {
        (listing.evr_bundle_amount * COIN as f64).round() as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lightning_margin_scales_with_the_time_the_buyer_has_left() {
        let cfg = SellerConfig::new(Network::Testnet);
        // A fresh contract (deadline 100 Evrmore blocks away): 112 minutes of
        // exposure -> 12 Bitcoin blocks nominal, doubled, plus the node's reserve.
        assert_eq!(cfg.required_ln_blocks(100), 43);
        // The requested hold clears that with real room: a payment can sit for
        // more than a dozen Bitcoin blocks before the sale has to be abandoned.
        assert!(cfg.invoice_cltv_blocks >= cfg.required_ln_blocks(100) + 15);
        // Less exposure needs less, down to the floor.
        assert_eq!(cfg.required_ln_blocks(60), 35);
        assert_eq!(cfg.required_ln_blocks(50), 33);
        assert_eq!(cfg.required_ln_blocks(0), 25);
        // Monotonic: more time for the buyer never lowers the requirement.
        let mut last = 0;
        for blocks in 0..200 {
            let need = cfg.required_ln_blocks(blocks);
            assert!(need >= last);
            last = need;
        }
    }
}
