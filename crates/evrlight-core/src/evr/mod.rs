//! Evrmore chain primitives and access.
//!
//! Evrmore transactions are Bitcoin legacy (pre-segwit) transactions. Assets
//! ride on ordinary outputs as a suffix to the locking script:
//! `<p2pkh or p2sh script> OP_EVR_ASSET <push: "evr" type name amount> OP_DROP`.

pub mod address;
pub mod asset;
pub mod chain;
pub mod htlc;
pub mod rpc;
pub mod tx;
pub mod wallet;

pub use address::{Address, AddressKind};
pub use asset::{validate_asset_name, AssetKind, OutputScript, ParsedAsset};
pub use chain::{AssetInfo, BroadcastOutcome, ChainSource, TxInfo};
pub use htlc::HtlcParams;

/// Base units per whole EVR. Asset quantities use the same fixed scaling.
pub const COIN: u64 = 100_000_000;

/// Hard cap on any amount field, mirroring Evrmore's 21 billion unit ceiling.
pub const MAX_UNITS: u64 = 21_000_000_000 * COIN;

/// Convert a decimal quantity (as typed by a user or sent in an offer) to base
/// units the way the reference implementation does: `Math.round(x * 1e8)`.
pub fn to_base_units(quantity: f64) -> crate::Result<u64> {
    if !quantity.is_finite() || quantity <= 0.0 {
        return Err(crate::Error::validation("quantity must be a positive number"));
    }
    let scaled = (quantity * COIN as f64).round();
    if scaled < 1.0 || scaled > MAX_UNITS as f64 {
        return Err(crate::Error::validation("quantity is out of range"));
    }
    Ok(scaled as u64)
}

/// Render base units as a decimal string without trailing zeros.
pub fn format_units(units: u64) -> String {
    let whole = units / COIN;
    let frac = units % COIN;
    if frac == 0 {
        return whole.to_string();
    }
    let s = format!("{whole}.{frac:08}");
    s.trim_end_matches('0').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_unit_conversion_matches_js_rounding() {
        assert_eq!(to_base_units(26.0).unwrap(), 2_600_000_000);
        assert_eq!(to_base_units(0.1).unwrap(), 10_000_000);
        assert_eq!(to_base_units(1.23456789).unwrap(), 123_456_789);
        assert!(to_base_units(0.0).is_err());
        assert!(to_base_units(f64::NAN).is_err());
        assert!(to_base_units(-1.0).is_err());
        assert!(to_base_units(3e10).is_err());
    }

    #[test]
    fn formats_units() {
        assert_eq!(format_units(2_600_000_000), "26");
        assert_eq!(format_units(150_000_000), "1.5");
        assert_eq!(format_units(1), "0.00000001");
    }
}
