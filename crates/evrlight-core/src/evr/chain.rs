//! Read/broadcast access to the Evrmore chain.

use async_trait::async_trait;
use bitcoin::{OutPoint, Transaction, Txid};

use crate::error::Result;

#[derive(Clone, Debug)]
pub struct TxInfo {
    pub tx: Transaction,
    /// 0 while the transaction is only in the mempool.
    pub confirmations: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BroadcastOutcome {
    Accepted(Txid),
    /// The node already had this exact transaction (mempool or chain).
    AlreadyKnown(Txid),
}

impl BroadcastOutcome {
    pub fn txid(&self) -> Txid {
        match self {
            BroadcastOutcome::Accepted(t) | BroadcastOutcome::AlreadyKnown(t) => *t,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct AssetInfo {
    pub name: String,
    /// Number of decimal places the asset allows (0 to 8).
    pub units: u8,
    /// Toll charged on transfers, in base units of EVR. Zero when the asset has none.
    pub toll_amount: u64,
}

/// What the swap engines need from an Evrmore node.
///
/// The data returned is *not* trusted for anything a node could profit from
/// lying about: transactions are re-hashed against the txid that was asked for
/// and their outputs are checked locally. A provider can still withhold data
/// or lie about confirmations; see `docs/ARCHITECTURE.md` (trust).
#[async_trait]
pub trait ChainSource: Send + Sync {
    async fn block_height(&self) -> Result<u32>;

    /// Fee rate in base units per byte, already clamped to sane bounds.
    async fn fee_rate(&self) -> Result<u64>;

    /// Fetch a transaction from the mempool or chain.
    async fn get_tx(&self, txid: &Txid) -> Result<Option<TxInfo>>;

    /// Transactions that pay to or spend from `address`, mempool included.
    /// Requires an address index on the node.
    async fn address_txids(&self, address: &str) -> Result<Vec<Txid>>;

    /// True if the output exists and nothing in the chain or mempool spends it.
    async fn is_unspent(&self, outpoint: &OutPoint) -> Result<bool>;

    /// The transaction spending `outpoint`, if any. `from_height` bounds the
    /// fallback block scan used when the node has no spent index.
    async fn find_spender(&self, outpoint: &OutPoint, from_height: u32) -> Result<Option<Txid>>;

    async fn broadcast(&self, tx: &Transaction) -> Result<BroadcastOutcome>;

    async fn asset_info(&self, name: &str) -> Result<Option<AssetInfo>>;
}

/// Lowest fee rate the network relays (0.01 EVR per kB).
pub const MIN_FEE_RATE: u64 = 1_000;
/// Used when the node has no estimate, matching the reference implementation.
pub const FALLBACK_FEE_RATE: u64 = 5_000;
/// Refuse to pay more than this per byte regardless of what a node claims.
pub const MAX_FEE_RATE: u64 = 50_000;

pub fn clamp_fee_rate(rate: u64) -> u64 {
    rate.clamp(MIN_FEE_RATE, MAX_FEE_RATE)
}
