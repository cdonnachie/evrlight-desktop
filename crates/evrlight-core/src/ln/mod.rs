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

/// The seller's Lightning node.
#[async_trait]
pub trait Lightning: Send + Sync {
    async fn info(&self) -> Result<NodeInfo>;

    /// Total inbound capacity in satoshis across active channels, if the
    /// credentials allow reading it.
    async fn receivable_sats(&self) -> Result<Option<u64>>;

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
