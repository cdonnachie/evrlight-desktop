//! Price computation, bit-for-bit compatible with the reference buyer page.
//!
//! The buyer and the seller each compute the invoice amount independently from
//! the numbers in the offer, and the buyer refuses an invoice that differs by
//! even one satoshi. Both sides must therefore perform the same IEEE-754
//! operations in the same order as the reference JavaScript:
//!
//! ```text
//! base  = qty / rate_asset_per_btc * 1e8 + evr_bundle / rate_evr_per_btc * 1e8
//! total = fee_type == "absolute" ? base + fee : base * ((100 + fee) / 100)
//! invoice_sats = Number(total.toFixed(0))
//! ```

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FeeType {
    Absolute,
    Percentage,
}

impl FeeType {
    pub fn as_str(self) -> &'static str {
        match self {
            FeeType::Absolute => "absolute",
            FeeType::Percentage => "percentage",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PriceBreakdown {
    /// What the Lightning invoice must be for, in satoshis.
    pub total_sats: u64,
    /// Portion paying for the asset (unrounded).
    pub asset_sats: f64,
    /// Portion paying for the bundled EVR (unrounded).
    pub bundle_sats: f64,
    /// Portion going to the swap provider (unrounded).
    pub fee_sats: f64,
}

/// Largest invoice this application will create or pay: 0.1 BTC.
/// A guard against absurd offers, not a protocol rule.
pub const MAX_INVOICE_SATS: u64 = 10_000_000;

pub fn asset_deal_price(
    quantity: f64,
    rate_asset_per_btc: f64,
    evr_bundle_amount: f64,
    rate_evr_per_btc: f64,
    fee_type: FeeType,
    fee: f64,
) -> Result<PriceBreakdown> {
    let inputs = [quantity, rate_asset_per_btc, evr_bundle_amount, rate_evr_per_btc, fee];
    if inputs.iter().any(|x| !x.is_finite()) || quantity <= 0.0 || rate_asset_per_btc <= 0.0 || rate_evr_per_btc <= 0.0 || fee < 0.0 {
        return Err(Error::validation("offer terms are not valid numbers"));
    }
    let asset_sats = quantity / rate_asset_per_btc * 1e8;
    let bundle_sats = evr_bundle_amount / rate_evr_per_btc * 1e8;
    let base = asset_sats + bundle_sats;
    let total = match fee_type {
        FeeType::Absolute => base + fee,
        FeeType::Percentage => base * ((100.0 + fee) / 100.0),
    };
    // JavaScript's toFixed(0) rounds halves up for positive numbers, as does f64::round.
    let rounded = total.round();
    if !rounded.is_finite() || rounded < 1.0 {
        return Err(Error::validation("the price works out to less than one satoshi"));
    }
    if rounded > MAX_INVOICE_SATS as f64 {
        return Err(Error::validation(format!(
            "the price ({rounded} sats) is above this application's safety limit of {MAX_INVOICE_SATS} sats"
        )));
    }
    Ok(PriceBreakdown { total_sats: rounded as u64, asset_sats, bundle_sats, fee_sats: total - base })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_the_live_demo_offer() {
        // Offer seen on the relay: 20,000,000 SWAPASSET per BTC, 2 EVR bundle at
        // 100,000,000 EVR per BTC, 2% fee. Buying 26 costs 130 + 2 = 132, +2% = 134.64 -> 135.
        let p = asset_deal_price(26.0, 20_000_000.0, 2.0, 100_000_000.0, FeeType::Percentage, 2.0).unwrap();
        assert_eq!(p.total_sats, 135);
        assert!((p.asset_sats - 130.0).abs() < 1e-9);
        assert!((p.bundle_sats - 2.0).abs() < 1e-9);
        assert!((p.fee_sats - 2.64).abs() < 1e-9);
    }

    #[test]
    fn absolute_fee_and_rounding() {
        let p = asset_deal_price(1.0, 100_000.0, 1.0, 100_000_000.0, FeeType::Absolute, 1.0).unwrap();
        assert_eq!(p.total_sats, 1002);
        // x.5 rounds up, like toFixed(0).
        let p = asset_deal_price(1.0, 200_000_000.0, 2.0, 100_000_000.0, FeeType::Absolute, 0.0).unwrap();
        assert_eq!(p.total_sats, 3); // 0.5 + 2 = 2.5 -> 3
    }

    #[test]
    fn seller_prices_survive_the_rate_round_trip() {
        // The seller UI takes "sats per unit" and publishes 1e8 / price as the rate.
        // The total a buyer derives must be the intended whole number of sats.
        for price in [1u64, 3, 7, 21, 100, 333, 1_000, 12_345, 99_999] {
            let rate = 1e8 / price as f64;
            for qty in [1.0, 2.0, 3.0, 7.0, 10.0, 26.0, 100.0] {
                let p = asset_deal_price(qty, rate, 1.0, 1e8, FeeType::Absolute, 1.0).unwrap();
                assert_eq!(p.total_sats, price * qty as u64 + 2, "price {price} qty {qty}");
            }
        }
    }

    #[test]
    fn refuses_nonsense() {
        assert!(asset_deal_price(f64::NAN, 1.0, 1.0, 1.0, FeeType::Absolute, 0.0).is_err());
        assert!(asset_deal_price(1.0, 0.0, 1.0, 1.0, FeeType::Absolute, 0.0).is_err());
        assert!(asset_deal_price(1.0, 1.0, 1.0, -1.0, FeeType::Absolute, 0.0).is_err());
        assert!(asset_deal_price(1.0, 1.0, 1.0, 1.0, FeeType::Absolute, -1.0).is_err());
        assert!(asset_deal_price(-1.0, 1.0, 1.0, 1.0, FeeType::Absolute, 0.0).is_err());
        // Less than one satoshi.
        assert!(asset_deal_price(1.0, 1e12, 0.0001, 1e12, FeeType::Absolute, 0.0).is_err());
        // Above the safety cap.
        assert!(asset_deal_price(1.0, 1.0, 1.0, 1e8, FeeType::Absolute, 0.0).is_err());
    }
}
