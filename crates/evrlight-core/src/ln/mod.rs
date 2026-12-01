//! Lightning integration for the seller, and invoice checks for the buyer.
//!
//! The seller needs exactly four capabilities from a Lightning node: create a
//! *hold* invoice for a hash chosen by someone else, observe when a payment
//! for it is being held, settle it with a preimage, and cancel it. The buyer
//! needs no node at all: it only inspects the invoice text.

pub mod invoice;
pub mod lnd;
pub mod managed;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::error::Result;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeInfo {
    pub pubkey: String,
    pub alias: String,
    /// Network name as reported by the node, e.g. "testnet".
    pub network: String,
    /// The node's view of the Bitcoin block height.
    pub block_height: u32,
    pub synced_to_chain: bool,
    /// Unix time of the newest block header the node has. While the node is
    /// catching up this shows how far behind it is.
    #[serde(default)]
    pub best_header_timestamp: u64,
    pub version: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InvoiceState {
    /// Created, not paid.
    Open,
    /// A payment has arrived and is being held. Nothing is final yet.
    Accepted,
    /// Settled with the preimage. The seller has been paid.
    Settled,
    /// Cancelled or timed out. Any held payment went back to the payer.
    Canceled,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvoiceStatus {
    pub state: InvoiceState,
    /// Satoshis currently held or settled.
    pub amount_paid_sats: u64,
    /// Lowest absolute Bitcoin height at which a held payment times out.
    /// `None` when nothing is held.
    pub htlc_expiry_height: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct HoldInvoiceRequest {
    pub payment_hash: [u8; 32],
    pub amount_sats: u64,
    pub memo: String,
    /// Seconds the invoice can be paid for.
    pub expiry_secs: u32,
    /// Final-hop CLTV delta in Bitcoin blocks: how long the payment can be held.
    pub cltv_expiry_blocks: u32,
}

/// What a seller's node could receive and pay right now.
///
/// Every figure is net of each side's channel reserve and, for a channel this
/// node opened, the commitment fees LND makes it hold back: what could really
/// move, not what the balances add up to. Channels that are not active are
/// left out, because nothing can move through them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capacity {
    /// Satoshis that could arrive, added up over every usable channel. Only a
    /// payer that splits one payment across routes can send this much at once.
    pub receivable_sats: u64,
    /// The most that could arrive through a single channel, which is all a
    /// payer that does not split payments can send.
    pub largest_single_sats: u64,
    /// Satoshis this node could pay out. Paying them out is what turns room
    /// to send back into room to receive.
    pub sendable_sats: u64,
    /// How much of `receivable_sats` is in channels a payer cannot find in
    /// the public graph, and so can only reach through an invoice's route
    /// hints.
    pub unannounced_sats: u64,
    /// Usable channels counted.
    pub channels: u32,
}

impl Capacity {
    /// Add up the channels that could carry a payment now.
    pub fn from_channels(channels: &[managed::ChannelInfo]) -> Self {
        let mut total = Capacity::default();
        for c in channels.iter().filter(|c| c.state == managed::ChannelState::Active) {
            total.receivable_sats = total.receivable_sats.saturating_add(c.can_receive_sats);
            total.sendable_sats = total.sendable_sats.saturating_add(c.can_send_sats);
            total.largest_single_sats = total.largest_single_sats.max(c.can_receive_sats);
            if !c.announced {
                total.unannounced_sats = total.unannounced_sats.saturating_add(c.can_receive_sats);
            }
            total.channels += 1;
        }
        total
    }
}

/// The seller's Lightning node.
#[async_trait]
pub trait Lightning: Send + Sync {
    async fn info(&self) -> Result<NodeInfo>;

    /// What the node can receive and pay, when the credentials allow reading
    /// its channels. `None` means they did not, which is not the same as
    /// having no capacity: the macaroon this application recommends cannot
    /// read channels at all.
    async fn capacity(&self) -> Result<Option<Capacity>>;

    /// Create a hold invoice and return its BOLT11 string.
    ///
    /// Must be idempotent per payment hash: if an invoice for the hash already
    /// exists the implementation returns [`crate::Error::Rejected`], and the
    /// caller recovers with `lookup_invoice`.
    async fn add_hold_invoice(&self, req: &HoldInvoiceRequest) -> Result<String>;

    async fn lookup_invoice(&self, payment_hash: &[u8; 32]) -> Result<Option<InvoiceStatus>>;

    /// Settle a held payment. Safe to repeat.
    async fn settle_invoice(&self, preimage: &[u8; 32]) -> Result<()>;

    /// Cancel an open or held invoice. Safe to repeat.
    async fn cancel_invoice(&self, payment_hash: &[u8; 32]) -> Result<()>;
}
