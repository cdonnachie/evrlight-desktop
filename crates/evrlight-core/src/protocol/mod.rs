//! EvrLight buyer-protocol v3 data formats and the checks applied to them.
//!
//! Everything here is pure: no network, no clock, no storage. The formats are
//! those of the reference buyer page (`buyer_protocol_version` 3).

pub mod messages;
pub mod offer;
pub mod pricing;

pub use messages::{AcceptMessage, AcceptPolicy, Reply, ValidatedAccept};
pub use offer::Offer;
pub use pricing::{FeeType, PriceBreakdown};

/// The only buyer protocol version this application speaks.
pub const BUYER_PROTOCOL_VERSION: u32 = 3;

/// Encode a number the way JavaScript's `JSON.stringify` would: integers
/// without a fractional part.
pub(crate) fn js_number(x: f64) -> serde_json::Value {
    if x.fract() == 0.0 && x.abs() < 9.0e15 {
        serde_json::Value::from(x as i64)
    } else {
        serde_json::Value::from(x)
    }
}

pub(crate) fn is_hex_of_len(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
