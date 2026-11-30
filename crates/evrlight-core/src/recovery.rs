//! Building a claim or a refund by hand, from the seed and a stored record.
//!
//! The engines do this themselves in normal operation. These functions exist
//! for the case where the application cannot be run but the seed and the
//! database survive: the `recover` example wraps them in a command-line tool
//! that prints a signed transaction to broadcast with any Evrmore node.
//!
//! They make no network calls and no decisions about *whether* acting is
//! wise. In particular, **broadcasting a claim reveals the buyer's secret**
//! and lets the seller collect the Lightning payment, whether or not the
//! claim confirms.

use bitcoin::Transaction;

use crate::buyer::BuyerSwap;
use crate::error::{Error, Result};
use crate::evr::chain::{clamp_fee_rate, MIN_FEE_RATE};
use crate::evr::htlc::payment_hash_of;
use crate::evr::tx;
use crate::evr::Address;
use crate::keys::{public_key_of, Seed};
use crate::seller::SellerSwap;

fn fee_for(asset_name: &str, dest: &Address, fee_rate: u64, available: u64) -> u64 {
    let size = tx::htlc_spend_size(asset_name, dest.kind) as u64;
    (size * clamp_fee_rate(fee_rate)).min(available).max(size * MIN_FEE_RATE)
}

/// The buyer's claim for a purchase whose deposit is on record.
pub fn buyer_claim(seed: &Seed, swap: &BuyerSwap, fee_rate: u64) -> Result<Transaction> {
    let outs = swap
        .funding
        .as_ref()
        .ok_or_else(|| Error::validation("no deposit is recorded for this purchase, so there is nothing to claim"))?;
    let nonce: [u8; 32] = hex::decode(&swap.nonce)?
        .try_into()
        .map_err(|_| Error::validation("the stored purchase record is damaged"))?;
    let secrets = seed.buyer_secrets(&nonce);
    if payment_hash_of(&secrets.preimage) != swap.htlc.payment_hash || secrets.htlc_pubkey() != swap.htlc.buyer_pubkey {
        return Err(Error::validation("this seed is not the one the purchase was made with"));
    }
    let dest = Address::parse(&swap.destination, swap.network)?;
    let fee = fee_for(&outs.asset_name, &dest, fee_rate, outs.evr_value);
    tx::build_sweep_tx(&swap.htlc, outs, &dest, &secrets.preimage, &secrets.htlc_key, fee)
}

/// The seller's refund for a sale whose deposit is on record. Only valid on
/// chain from block `swap.htlc.timelock`.
pub fn seller_refund(seed: &Seed, swap: &SellerSwap, destination: &Address, fee_rate: u64) -> Result<Transaction> {
    let outs = swap
        .funding
        .as_ref()
        .ok_or_else(|| Error::validation("no deposit is recorded for this sale, so there is nothing to refund"))?;
    if destination.network != swap.network {
        return Err(Error::validation("the destination address is for a different network"));
    }
    let key = seed.seller_refund_key(&swap.offer.offer_id);
    if public_key_of(&key) != swap.htlc.refund_pubkey {
        return Err(Error::validation("this seed is not the one the sale was made with"));
    }
    let fee = fee_for(&outs.asset_name, destination, fee_rate, outs.evr_value);
    tx::build_refund_tx(&swap.htlc, outs, destination, &key, fee)
}
