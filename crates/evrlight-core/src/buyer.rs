//! The buyer's side of a swap, as a restart-safe state machine.
//!
//! Every call to [`BuyerEngine::step`] loads the swap from the store, compares
//! it with the chain, performs at most one outward action, and persists the
//! result. Restart recovery is therefore the same code path as normal
//! operation: on launch the application simply steps every active swap.
//!
//! The rule that protects the buyer's money: **the secret is revealed in
//! exactly one place** — the claim transaction — and only after the seller's
//! deposit has been verified locally and has enough confirmations.

use std::sync::Arc;

use async_trait::async_trait;
use bitcoin::secp256k1::SecretKey;
use serde::{Deserialize, Serialize};

use crate::clock::Clock;
use crate::error::{Error, Result};
use crate::evr::chain::{ChainSource, MIN_FEE_RATE};
use crate::evr::htlc::{payment_hash_of, HtlcParams};
use crate::evr::tx::{self, FundingCheck, HtlcOutputs, HtlcSpend};
use crate::evr::{format_units, Address};
use crate::keys::{random_bytes32, Seed};
use crate::ln::invoice::{check_invoice, InvoiceSummary};
use crate::network::Network;
use crate::protocol::messages::{build_accept, AcceptMessage, Reply, BUYER_TIMELOCK_BLOCKS};
use crate::protocol::offer::Offer;
use crate::protocol::pricing::PriceBreakdown;
use crate::store::{Record, Store};

#[derive(Clone, Debug)]
pub struct BuyerConfig {
    pub network: Network,
    /// Confirmations the seller's deposit needs before the secret is revealed.
    /// Zero would reproduce the reference page's behaviour and its exposure to
    /// a double-spent deposit.
    pub min_funding_confirmations: u32,
    /// Stop trying to start a claim this many blocks before the timelock.
    pub claim_safety_blocks: u32,
    /// Blocks ahead of the current height for the timelock (reference: 100).
    pub timelock_blocks: u32,
    /// Give up on a seller that has not answered after this long.
    pub reply_timeout_secs: u64,
    /// Re-send the acceptance if unanswered for this long.
    pub resend_after_secs: u64,
}

impl BuyerConfig {
    pub fn new(network: Network) -> Self {
        BuyerConfig {
            network,
            min_funding_confirmations: 1,
            claim_safety_blocks: 10,
            timelock_blocks: BUYER_TIMELOCK_BLOCKS,
            reply_timeout_secs: 120,
            resend_after_secs: 30,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuyerState {
    /// The acceptance is being sent / awaiting the seller's invoice.
    ContactingSeller,
    /// An invoice was verified and shown. Watching for the seller's deposit.
    WaitingForPayment,
    /// The deposit was found and verified; waiting for confirmations.
    DepositSeen,
    /// The claim transaction has been broadcast.
    Claiming,
    /// The claim confirmed. The asset is at the destination address.
    Completed,
    /// Ended before any payment could have been made.
    Failed,
    /// The deadline passed with no usable deposit. Any payment made is
    /// returned by the Lightning network once the seller cancels or the hold
    /// times out.
    Expired,
    /// A deposit exists but claiming is not safe. Same refund path as `Expired`.
    RefundPending,
    /// The claim was broadcast but the contract was spent by someone else.
    Disputed,
}

impl BuyerState {
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            BuyerState::Completed | BuyerState::Failed | BuyerState::Expired | BuyerState::RefundPending | BuyerState::Disputed
        )
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BuyerSwap {
    pub id: String,
    pub network: Network,
    pub state: BuyerState,
    pub created_at: u64,
    pub updated_at: u64,
    /// Random context from which this swap's secrets are derived. Not secret
    /// on its own; useless without the application seed.
    pub nonce: String,
    pub offer: Offer,
    /// Nostr key of whoever published the offer; replies must come from it.
    pub service_pubkey: String,
    /// This swap's own Nostr public key.
    pub nostr_pubkey: String,
    pub quantity: f64,
    pub asset_amount: u64,
    pub evr_amount: u64,
    pub price: PriceBreakdown,
    pub destination: String,
    pub htlc: HtlcParams,
    pub htlc_address: String,
    pub accept_sent_at: Option<u64>,
    pub accept_sends: u32,
    pub invoice: Option<InvoiceSummary>,
    pub funding: Option<HtlcOutputs>,
    pub funding_confirmations: u32,
    pub claim_txid: Option<String>,
    pub claim_hex: Option<String>,
    pub claim_fee: Option<u64>,
    /// Why the swap ended, in plain language.
    pub outcome: Option<String>,
    /// Something the user should read now.
    pub attention: Option<String>,
    /// Last transient problem (shown as a status line, not recorded in history twice).
    pub last_problem: Option<String>,
    /// Hidden from the active list by the user. The engine keeps watching.
    pub dismissed: bool,
}

/// Seconds after an invoice's expiry before a purchase with no deposit is
/// described as lapsed. Covers clock differences between the two machines.
pub const INVOICE_LAPSE_GRACE_SECS: u64 = 60;

impl BuyerSwap {
    /// The invoice ran out and no deposit has been seen.
    ///
    /// The purchase is deliberately *not* closed at this point. This
    /// application cannot see the buyer's Lightning wallet, so it cannot know
    /// that the invoice went unpaid; if it was paid just in time the seller
    /// will still deposit, and the asset must be claimed. The engine therefore
    /// keeps watching until the contract's deadline (see `step_waiting`).
    /// This only changes how the purchase is described and counted.
    pub fn invoice_lapsed(&self, now: u64) -> bool {
        self.state == BuyerState::WaitingForPayment
            && self.funding.is_none()
            && self.invoice.as_ref().is_some_and(|i| now > i.expires_at.saturating_add(INVOICE_LAPSE_GRACE_SECS))
    }
}

impl Record for BuyerSwap {
    const COLLECTION: &'static str = "buyer_swap";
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

/// How the buyer reaches the seller. Implemented over Nostr in production and
/// by an in-memory queue in tests.
#[async_trait]
pub trait BuyerTransport: Send + Sync {
    /// Deliver `message` to `swap.service_pubkey`, authenticated and encrypted
    /// with the swap's own messaging key.
    async fn send_accept(&self, swap: &BuyerSwap, nostr_key: &SecretKey, message: &AcceptMessage) -> Result<()>;
}

pub struct BuyerEngine {
    cfg: BuyerConfig,
    store: Arc<Store>,
    chain: Arc<dyn ChainSource>,
    transport: Arc<dyn BuyerTransport>,
    seed: Arc<Seed>,
    clock: Arc<dyn Clock>,
    /// Serializes steps so a timer tick and an incoming message cannot race.
    guard: tokio::sync::Mutex<()>,
}

impl BuyerEngine {
    pub fn new(
        cfg: BuyerConfig,
        store: Arc<Store>,
        chain: Arc<dyn ChainSource>,
        transport: Arc<dyn BuyerTransport>,
        seed: Arc<Seed>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        BuyerEngine { cfg, store, chain, transport, seed, clock, guard: tokio::sync::Mutex::new(()) }
    }

    pub fn config(&self) -> &BuyerConfig {
        &self.cfg
    }

    fn note(&self, swap: &BuyerSwap, message: &str) {
        tracing::info!(swap = %swap.id, "{message}");
        let _ = self.store.append_history(&swap.id, self.clock.now(), message);
    }

    fn save(&self, swap: &mut BuyerSwap) -> Result<()> {
        swap.updated_at = self.clock.now();
        self.store.save(swap, swap.updated_at)
    }

    /// Begin a purchase: validate everything locally, derive this swap's
    /// secrets, persist, and send the acceptance.
    ///
    /// Nothing here can cost the buyer money. The first point at which money
    /// can move is when the user pays the invoice shown later.
    pub async fn start_purchase(
        &self,
        offer: Offer,
        service_pubkey: &str,
        quantity: f64,
        destination: &str,
    ) -> Result<BuyerSwap> {
        if offer.network != self.cfg.network {
            return Err(Error::validation("this offer is for a different network"));
        }
        if !crate::protocol::is_hex_of_len(service_pubkey, 64) {
            return Err(Error::validation("the offer's publisher key is not valid"));
        }
        offer.check_terms()?;
        let dest = Address::parse(destination, self.cfg.network)?;

        let asset = self
            .chain
            .asset_info(&offer.asset_name)
            .await?
            .ok_or_else(|| Error::validation(format!("asset {} does not exist on this network", offer.asset_name)))?;
        if asset.toll_amount > 0 {
            return Err(Error::validation(format!(
                "{} charges a toll on transfers, which this application does not support yet",
                offer.asset_name
            )));
        }
        let asset_amount = offer.check_quantity(quantity, Some(asset.units))?;
        let price = offer.price(quantity)?;
        let evr_amount = offer.evr_bundle_base_units()?;
        let min_claim_fee = tx::htlc_spend_size(&offer.asset_name, dest.kind) as u64 * MIN_FEE_RATE;
        if evr_amount < min_claim_fee {
            return Err(Error::validation(format!(
                "this offer bundles {} EVR, which is not enough to pay the network fee ({} EVR) for claiming the asset",
                format_units(evr_amount),
                format_units(min_claim_fee)
            )));
        }

        let height = self.chain.block_height().await?;
        let nonce = random_bytes32();
        let secrets = self.seed.buyer_secrets(&nonce);
        let htlc = HtlcParams {
            payment_hash: payment_hash_of(&secrets.preimage),
            buyer_pubkey: secrets.htlc_pubkey(),
            refund_pubkey: offer.refund_pubkey,
            timelock: height + self.cfg.timelock_blocks,
        };
        if htlc.buyer_pubkey == htlc.refund_pubkey {
            return Err(Error::validation("the offer's refund key is not acceptable"));
        }
        let now = self.clock.now();
        let nostr_pubkey = crate::keys::public_key_of(&secrets.nostr_key).x_only_public_key().0;
        let mut swap = BuyerSwap {
            id: hex::encode(&random_bytes32()[..12]),
            network: self.cfg.network,
            state: BuyerState::ContactingSeller,
            created_at: now,
            updated_at: now,
            nonce: hex::encode(nonce),
            service_pubkey: service_pubkey.to_string(),
            nostr_pubkey: hex::encode(nostr_pubkey.serialize()),
            quantity,
            asset_amount,
            evr_amount,
            price,
            destination: dest.to_string(),
            htlc_address: htlc.address(self.cfg.network)?.to_string(),
            htlc,
            offer,
            accept_sent_at: None,
            accept_sends: 0,
            invoice: None,
            funding: None,
            funding_confirmations: 0,
            claim_txid: None,
            claim_hex: None,
            claim_fee: None,
            outcome: None,
            attention: None,
            last_problem: None,
            dismissed: false,
        };
        // Persist before anything leaves this machine, so a crash right after
        // sending cannot orphan a request whose secret we no longer know.
        self.save(&mut swap)?;
        self.note(
            &swap,
            &format!(
                "Purchase started: {} {} for {} sats, delivered to {}",
                format_units(swap.asset_amount),
                swap.offer.asset_name,
                swap.price.total_sats,
                swap.destination
            ),
        );
        self.step(&swap.id).await
    }

    fn secrets_for(&self, swap: &BuyerSwap) -> Result<crate::keys::BuyerSecrets> {
        let nonce: [u8; 32] = hex::decode(&swap.nonce)?
            .try_into()
            .map_err(|_| Error::internal("stored swap nonce is corrupt"))?;
        let secrets = self.seed.buyer_secrets(&nonce);
        if payment_hash_of(&secrets.preimage) != swap.htlc.payment_hash || secrets.htlc_pubkey() != swap.htlc.buyer_pubkey {
            return Err(Error::config(
                "this purchase was created with a different application seed; restore the original seed to continue it",
            ));
        }
        Ok(secrets)
    }

    /// Process the seller's reply. Replies that do not match the swap are
    /// ignored rather than failing it, so a hostile or confused sender cannot
    /// knock over a purchase by sending junk.
    pub async fn handle_reply(&self, swap_id: &str, reply: Reply) -> Result<BuyerSwap> {
        let _g = self.guard.lock().await;
        let mut swap: BuyerSwap = self.store.require(swap_id)?;
        if swap.state != BuyerState::ContactingSeller {
            // Duplicate, late or replayed reply: the first valid one stands.
            return Ok(swap);
        }
        match reply {
            Reply::Error(message) => {
                swap.state = BuyerState::Failed;
                swap.outcome = Some(format!("The seller declined: {message}. Nothing was paid."));
                self.save(&mut swap)?;
                self.note(&swap, swap.outcome.as_deref().unwrap_or_default());
            }
            Reply::Invoice(bolt11) => {
                let summary = check_invoice(
                    &bolt11,
                    self.cfg.network,
                    &swap.htlc.payment_hash,
                    swap.price.total_sats,
                    self.clock.now(),
                );
                match summary {
                    Ok(summary) => {
                        swap.invoice = Some(summary);
                        swap.state = BuyerState::WaitingForPayment;
                        swap.last_problem = None;
                        self.save(&mut swap)?;
                        self.note(&swap, "Invoice received and verified. Waiting for payment.");
                    }
                    Err(e) => {
                        // Do not show an invoice we would not pay ourselves.
                        swap.state = BuyerState::Failed;
                        swap.outcome = Some(format!("The seller's invoice was rejected: {e}. Nothing was paid."));
                        self.save(&mut swap)?;
                        self.note(&swap, swap.outcome.as_deref().unwrap_or_default());
                    }
                }
            }
        }
        Ok(swap)
    }

    /// Hide a purchase from the active list. The engine keeps watching it:
    /// if the invoice was in fact paid, the asset must still be claimed.
    pub async fn dismiss(&self, swap_id: &str) -> Result<BuyerSwap> {
        let _g = self.guard.lock().await;
        let mut swap: BuyerSwap = self.store.require(swap_id)?;
        swap.dismissed = true;
        self.save(&mut swap)?;
        Ok(swap)
    }

    /// Step every active swap once. Errors are recorded on the swap.
    pub async fn tick(&self) -> Vec<BuyerSwap> {
        let active: Vec<BuyerSwap> = self.store.list_active().unwrap_or_default();
        let mut out = Vec::with_capacity(active.len());
        for swap in active {
            match self.step(&swap.id).await {
                Ok(s) => out.push(s),
                Err(e) => {
                    tracing::warn!(swap = %swap.id, "step failed: {e}");
                    out.push(swap);
                }
            }
        }
        out
    }

    /// Advance one swap. Safe to call at any time, any number of times.
    pub async fn step(&self, swap_id: &str) -> Result<BuyerSwap> {
        let _g = self.guard.lock().await;
        let mut swap: BuyerSwap = self.store.require(swap_id)?;
        if swap.state.is_terminal() {
            return Ok(swap);
        }
        let result = match swap.state {
            BuyerState::ContactingSeller => self.step_contacting(&mut swap).await,
            BuyerState::WaitingForPayment => self.step_waiting(&mut swap).await,
            BuyerState::DepositSeen => self.step_deposit_seen(&mut swap).await,
            BuyerState::Claiming => self.step_claiming(&mut swap).await,
            _ => Ok(()),
        };
        match result {
            Ok(()) => {
                if swap.last_problem.take().is_some() {
                    self.save(&mut swap)?;
                }
            }
            Err(e) => {
                let text = e.to_string();
                if swap.last_problem.as_deref() != Some(text.as_str()) {
                    swap.last_problem = Some(text.clone());
                    self.save(&mut swap)?;
                    self.note(&swap, &format!("Problem (will retry): {text}"));
                }
                if !e.is_transient() {
                    return Err(e);
                }
            }
        }
        Ok(swap)
    }

    async fn step_contacting(&self, swap: &mut BuyerSwap) -> Result<()> {
        let now = self.clock.now();
        if now.saturating_sub(swap.created_at) > self.cfg.reply_timeout_secs {
            swap.state = BuyerState::Failed;
            swap.outcome = Some(
                "The seller did not answer. It may be offline. No invoice was issued, so nothing was paid.".into(),
            );
            self.save(swap)?;
            self.note(swap, swap.outcome.as_deref().unwrap_or_default());
            return Ok(());
        }
        let due = match swap.accept_sent_at {
            None => true,
            Some(t) => swap.accept_sends < 3 && now.saturating_sub(t) >= self.cfg.resend_after_secs,
        };
        if due {
            let secrets = self.secrets_for(swap)?;
            let message = build_accept(&swap.offer, swap.quantity, &swap.htlc, self.cfg.network)?;
            self.transport.send_accept(swap, &secrets.nostr_key, &message).await?;
            swap.accept_sent_at = Some(now);
            swap.accept_sends += 1;
            self.save(swap)?;
            if swap.accept_sends == 1 {
                self.note(swap, "Request sent to the seller.");
            }
        }
        Ok(())
    }

    /// Look for a transaction that pays the contract what was agreed.
    async fn find_deposit(&self, swap: &BuyerSwap) -> Result<(Option<(HtlcOutputs, u32)>, Option<String>)> {
        let mut mismatch = None;
        for txid in self.chain.address_txids(&swap.htlc_address).await? {
            let Some(info) = self.chain.get_tx(&txid).await? else { continue };
            match tx::verify_funding_tx(
                &info.tx,
                &swap.htlc,
                self.cfg.network,
                &swap.offer.asset_name,
                swap.asset_amount,
                swap.evr_amount,
            ) {
                Ok(outs) => return Ok((Some((outs, info.confirmations)), None)),
                Err(FundingCheck::Mismatch(m)) => mismatch = Some(m),
                Err(FundingCheck::Unrelated) => {}
            }
        }
        Ok((None, mismatch))
    }

    async fn step_waiting(&self, swap: &mut BuyerSwap) -> Result<()> {
        let (found, mismatch) = self.find_deposit(swap).await?;
        if let Some((outs, confirmations)) = found {
            swap.funding = Some(outs.clone());
            swap.funding_confirmations = confirmations;
            swap.state = BuyerState::DepositSeen;
            swap.attention = None;
            self.save(swap)?;
            self.note(
                swap,
                &format!("The seller's deposit {} was found and matches the agreed terms.", outs.txid),
            );
            // Carry straight on: the deposit may already be claimable, or
            // already past the point where claiming is safe.
            return self.step_deposit_seen(swap).await;
        }
        if let Some(m) = mismatch {
            let text = format!(
                "The seller made a deposit that does not match what was agreed ({m}). It will not be claimed and your secret stays private, so the seller cannot collect your payment."
            );
            if swap.attention.as_deref() != Some(text.as_str()) {
                swap.attention = Some(text.clone());
                self.save(swap)?;
                self.note(swap, &text);
            }
        }
        let height = self.chain.block_height().await?;
        if height + self.cfg.claim_safety_blocks >= swap.htlc.timelock {
            swap.state = BuyerState::Expired;
            swap.outcome = Some(
                "The seller did not deliver before the deadline. Your secret was never revealed, so the seller cannot collect the payment. If you paid the invoice, your wallet will show the payment as returned once the seller cancels it or the hold times out.".into(),
            );
            self.save(swap)?;
            self.note(swap, swap.outcome.as_deref().unwrap_or_default());
        }
        Ok(())
    }

    async fn step_deposit_seen(&self, swap: &mut BuyerSwap) -> Result<()> {
        let outs = swap.funding.clone().ok_or_else(|| Error::internal("deposit state without deposit"))?;
        let Some(info) = self.chain.get_tx(&outs.txid).await? else {
            // Reorganised away or replaced. Go back to watching; nothing was revealed.
            swap.state = BuyerState::WaitingForPayment;
            swap.funding = None;
            swap.funding_confirmations = 0;
            swap.attention = Some(
                "The seller's deposit disappeared from the network before it confirmed. Not claiming. Still watching for a valid deposit.".into(),
            );
            self.save(swap)?;
            self.note(swap, swap.attention.as_deref().unwrap_or_default());
            return Ok(());
        };
        // Re-verify: never rely on an earlier look at provider data.
        if tx::verify_funding_tx(&info.tx, &swap.htlc, self.cfg.network, &swap.offer.asset_name, swap.asset_amount, swap.evr_amount)
            .as_ref()
            != Ok(&outs)
        {
            return Err(Error::validation("the deposit transaction no longer matches what was verified earlier"));
        }
        if info.confirmations != swap.funding_confirmations {
            swap.funding_confirmations = info.confirmations;
            self.save(swap)?;
        }
        let height = self.chain.block_height().await?;
        if height + self.cfg.claim_safety_blocks >= swap.htlc.timelock {
            swap.state = BuyerState::RefundPending;
            swap.outcome = Some(format!(
                "The deposit arrived too close to the deadline (block {}) to claim safely, so it was not claimed and your secret was not revealed. If you paid, the payment is returned when the seller reclaims the deposit and cancels the invoice.",
                swap.htlc.timelock
            ));
            self.save(swap)?;
            self.note(swap, swap.outcome.as_deref().unwrap_or_default());
            return Ok(());
        }
        if info.confirmations < self.cfg.min_funding_confirmations {
            return Ok(());
        }
        if !self.chain.is_unspent(&outs.evr_outpoint()).await? || !self.chain.is_unspent(&outs.asset_outpoint()).await? {
            return Err(Error::transient("the deposit is reported as already spent; checking again"));
        }

        let dest = Address::parse(&swap.destination, self.cfg.network)?;
        let size = tx::htlc_spend_size(&swap.offer.asset_name, dest.kind) as u64;
        let fee = (size * self.chain.fee_rate().await?).min(outs.evr_value).max(size * MIN_FEE_RATE);
        let secrets = self.secrets_for(swap)?;
        let claim = tx::build_sweep_tx(&swap.htlc, &outs, &dest, &secrets.preimage, &secrets.htlc_key, fee)?;

        // Persist the signed claim before broadcasting. From here on the
        // secret may be public, and the only correct behaviour is to keep
        // pushing this transaction until it confirms.
        swap.claim_txid = Some(claim.compute_txid().to_string());
        swap.claim_hex = Some(tx::tx_to_hex(&claim));
        swap.claim_fee = Some(fee);
        swap.state = BuyerState::Claiming;
        swap.attention = None;
        self.save(swap)?;
        self.note(swap, &format!("Claiming the asset with transaction {}.", claim.compute_txid()));
        self.chain.broadcast(&claim).await?;
        Ok(())
    }

    async fn step_claiming(&self, swap: &mut BuyerSwap) -> Result<()> {
        let outs = swap.funding.clone().ok_or_else(|| Error::internal("claim state without deposit"))?;
        let claim = tx::tx_from_hex(swap.claim_hex.as_deref().ok_or_else(|| Error::internal("claim state without claim"))?)?;
        let claim_txid = claim.compute_txid();

        if let Some(info) = self.chain.get_tx(&claim_txid).await? {
            if info.confirmations >= 1 {
                swap.state = BuyerState::Completed;
                swap.attention = None;
                swap.outcome = Some(format!(
                    "Completed. {} {} is now at {}.",
                    format_units(swap.asset_amount),
                    swap.offer.asset_name,
                    swap.destination
                ));
                self.save(swap)?;
                self.note(swap, swap.outcome.as_deref().unwrap_or_default());
            } else {
                let height = self.chain.block_height().await?;
                if height >= swap.htlc.timelock && swap.attention.is_none() {
                    swap.attention = Some(
                        "Your claim is still unconfirmed and the contract deadline has passed. The seller is now also able to reclaim the deposit. Keep the application running.".into(),
                    );
                    self.save(swap)?;
                    self.note(swap, swap.attention.as_deref().unwrap_or_default());
                }
            }
            return Ok(());
        }

        // The node does not know our claim. Either it was dropped, or the
        // contract was spent by something else.
        if self.chain.is_unspent(&outs.evr_outpoint()).await? {
            self.chain.broadcast(&claim).await?;
            return Ok(());
        }
        let spender = self.chain.find_spender(&outs.evr_outpoint(), 0).await?;
        match spender {
            Some(txid) if txid == claim_txid => Ok(()),
            Some(txid) => {
                let other = self.chain.get_tx(&txid).await?;
                let refunded = other
                    .as_ref()
                    .map(|i| tx::classify_htlc_spend(&i.tx, &swap.htlc, &outs) == Some(HtlcSpend::Refund))
                    .unwrap_or(false);
                swap.state = BuyerState::Disputed;
                swap.attention = Some(if refunded {
                    format!(
                        "The seller reclaimed the deposit (transaction {txid}) after the deadline, before your claim confirmed. Your claim had already revealed the secret. Check your Lightning wallet: if the payment completed, the seller was paid without delivering. Keep this record and contact the seller."
                    )
                } else {
                    format!("The deposit was spent by an unexpected transaction ({txid}). Keep this record.")
                });
                swap.outcome = swap.attention.clone();
                self.save(swap)?;
                self.note(swap, swap.attention.as_deref().unwrap_or_default());
                Ok(())
            }
            None => Err(Error::transient("the deposit is neither spendable nor visibly spent; checking again")),
        }
    }
}
