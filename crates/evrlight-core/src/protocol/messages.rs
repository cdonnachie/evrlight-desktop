//! The two messages exchanged before payment: the buyer's acceptance and the
//! seller's reply.

use std::str::FromStr;

use bitcoin::secp256k1::PublicKey;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::{Error, Result};
use crate::evr::htlc::HtlcParams;
use crate::network::Network;
use crate::protocol::offer::Offer;
use crate::protocol::pricing::PriceBreakdown;
use crate::protocol::{is_hex_of_len, js_number, BUYER_PROTOCOL_VERSION};

/// Number of blocks ahead of the current height the reference buyer sets the timelock.
pub const BUYER_TIMELOCK_BLOCKS: u32 = 100;

/// What a buyer sends to take an offer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AcceptMessage {
    pub offer_id: String,
    /// Quantity in whole units (may be fractional for divisible assets).
    pub asset_amount: f64,
    /// Hex SHA-256 of the buyer's secret.
    pub hash: String,
    /// The contract address the buyer derived.
    pub script_address: String,
    /// Hex compressed public key of the buyer's per-swap contract key.
    pub pubkey: String,
    pub timelock: u32,
    pub network: String,
    pub buyer_protocol_version: u32,
}

impl AcceptMessage {
    pub fn to_json(&self) -> String {
        let mut m = Map::new();
        m.insert("offer_id".into(), Value::from(self.offer_id.clone()));
        m.insert("asset_amount".into(), js_number(self.asset_amount));
        m.insert("hash".into(), Value::from(self.hash.clone()));
        m.insert("script_address".into(), Value::from(self.script_address.clone()));
        m.insert("pubkey".into(), Value::from(self.pubkey.clone()));
        m.insert("timelock".into(), Value::from(self.timelock));
        m.insert("network".into(), Value::from(self.network.clone()));
        m.insert("buyer_protocol_version".into(), Value::from(self.buyer_protocol_version));
        Value::Object(m).to_string()
    }

    pub fn from_json(text: &str) -> Result<Self> {
        if text.len() > 2048 {
            return Err(Error::validation("request is too large"));
        }
        let v: Value = serde_json::from_str(text).map_err(|_| Error::validation("request is not valid JSON"))?;
        let obj = v.as_object().ok_or_else(|| Error::validation("request is not a JSON object"))?;
        let text_field = |k: &str| -> Result<String> {
            obj.get(k)
                .and_then(Value::as_str)
                .map(str::to_string)
                .ok_or_else(|| Error::validation(format!("request field {k} is missing or not text")))
        };
        let timelock = obj
            .get("timelock")
            .and_then(Value::as_u64)
            .filter(|t| *t <= u32::MAX as u64)
            .ok_or_else(|| Error::validation("timelock must be an integer block height"))? as u32;
        let asset_amount = obj
            .get("asset_amount")
            .and_then(Value::as_f64)
            .ok_or_else(|| Error::validation("this seller only sells assets; asset_amount is required"))?;
        let version = obj
            .get("buyer_protocol_version")
            .and_then(Value::as_u64)
            .ok_or_else(|| Error::validation("protocol version is missing"))? as u32;
        Ok(AcceptMessage {
            offer_id: text_field("offer_id")?,
            asset_amount,
            hash: text_field("hash")?,
            script_address: text_field("script_address")?,
            pubkey: text_field("pubkey")?,
            timelock,
            network: text_field("network")?,
            buyer_protocol_version: version,
        })
    }
}

/// Limits a seller applies to incoming acceptances.
#[derive(Clone, Debug)]
pub struct AcceptPolicy {
    /// The timelock must be at least this many blocks ahead.
    pub min_timelock_blocks: u32,
    /// ...and at most this many.
    pub max_timelock_blocks: u32,
}

impl Default for AcceptPolicy {
    fn default() -> Self {
        // Same window as the reference seller.
        AcceptPolicy { min_timelock_blocks: 60, max_timelock_blocks: 130 }
    }
}

/// An acceptance that passed every check, with derived values.
#[derive(Clone, Debug)]
pub struct ValidatedAccept {
    pub htlc: HtlcParams,
    pub htlc_address: String,
    pub quantity: f64,
    pub asset_amount: u64,
    pub evr_amount: u64,
    pub price: PriceBreakdown,
}

/// Seller-side validation of an acceptance against the offer it names.
///
/// `asset_units` is the asset's divisibility from the chain. The seller
/// derives the contract address itself and requires the buyer's to match, so
/// both sides are provably talking about the same script before any invoice
/// exists.
pub fn validate_accept(
    msg: &AcceptMessage,
    offer: &Offer,
    current_height: u32,
    asset_units: u8,
    policy: &AcceptPolicy,
) -> Result<ValidatedAccept> {
    if msg.offer_id != offer.offer_id {
        return Err(Error::validation("this request is for a different offer"));
    }
    if msg.network != offer.network.protocol_name() {
        return Err(Error::validation(format!(
            "this seller is on {} but the request is for {}",
            offer.network.protocol_name(),
            msg.network
        )));
    }
    if msg.buyer_protocol_version != BUYER_PROTOCOL_VERSION {
        return Err(Error::validation("unsupported buyer protocol version"));
    }
    if !is_hex_of_len(&msg.hash, 64) {
        return Err(Error::validation("payment hash must be 64 lowercase hex characters"));
    }
    let payment_hash: [u8; 32] = hex::decode(&msg.hash)?.try_into().expect("length checked");
    if payment_hash == [0u8; 32] {
        return Err(Error::validation("payment hash is not valid"));
    }
    if !is_hex_of_len(&msg.pubkey, 66) {
        return Err(Error::validation("buyer key must be a 66-character compressed public key"));
    }
    let buyer_pubkey =
        PublicKey::from_str(&msg.pubkey).map_err(|_| Error::validation("buyer key is not a valid public key"))?;
    if buyer_pubkey == offer.refund_pubkey {
        return Err(Error::validation("buyer key must differ from the seller's refund key"));
    }
    let lo = current_height.saturating_add(policy.min_timelock_blocks);
    let hi = current_height.saturating_add(policy.max_timelock_blocks);
    if msg.timelock < lo || msg.timelock > hi {
        return Err(Error::validation(format!(
            "timelock {} must be {} to {} blocks ahead of the current height ({current_height})",
            msg.timelock, policy.min_timelock_blocks, policy.max_timelock_blocks
        )));
    }
    let asset_amount = offer.check_quantity(msg.asset_amount, Some(asset_units))?;
    let price = offer.price(msg.asset_amount)?;
    let htlc = HtlcParams { payment_hash, buyer_pubkey, refund_pubkey: offer.refund_pubkey, timelock: msg.timelock };
    let htlc_address = htlc.address(offer.network)?.to_string();
    if msg.script_address != htlc_address {
        return Err(Error::validation(
            "the contract address in the request does not match the one derived from its own parameters",
        ));
    }
    Ok(ValidatedAccept {
        htlc,
        htlc_address,
        quantity: msg.asset_amount,
        asset_amount,
        evr_amount: offer.evr_bundle_base_units()?,
        price,
    })
}

/// The seller's answer to an acceptance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reply {
    /// A bare BOLT11 payment request.
    Invoice(String),
    /// `{"error": "..."}`.
    Error(String),
}

impl Reply {
    pub fn to_wire(&self) -> String {
        match self {
            Reply::Invoice(i) => i.clone(),
            Reply::Error(e) => serde_json::json!({ "error": e }).to_string(),
        }
    }

    pub fn from_wire(text: &str) -> Result<Self> {
        let text = text.trim();
        if text.len() > 8192 {
            return Err(Error::validation("reply is too large"));
        }
        if let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(text) {
            return match obj.get("error").and_then(Value::as_str) {
                Some(e) => Ok(Reply::Error(sanitize_remote_text(e))),
                None => Err(Error::validation("reply is not an invoice or an error")),
            };
        }
        let lower = text.to_ascii_lowercase();
        if lower.starts_with("ln") && lower.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Ok(Reply::Invoice(lower));
        }
        Err(Error::validation("reply is not an invoice or an error"))
    }
}

/// Make text from a counterparty safe to show: bounded length, no control characters.
pub fn sanitize_remote_text(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(300).collect()
}

/// Build the acceptance a buyer sends for `offer`.
pub fn build_accept(offer: &Offer, quantity: f64, htlc: &HtlcParams, network: Network) -> Result<AcceptMessage> {
    Ok(AcceptMessage {
        offer_id: offer.offer_id.clone(),
        asset_amount: quantity,
        hash: hex::encode(htlc.payment_hash),
        script_address: htlc.address(network)?.to_string(),
        pubkey: hex::encode(htlc.buyer_pubkey.serialize()),
        timelock: htlc.timelock,
        network: network.protocol_name().to_string(),
        buyer_protocol_version: BUYER_PROTOCOL_VERSION,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::offer::tests::LIVE_OFFER;
    use bitcoin::secp256k1::{Secp256k1, SecretKey};

    const HEIGHT: u32 = 1_728_000;

    fn offer() -> Offer {
        Offer::from_json(LIVE_OFFER, Network::Testnet).unwrap()
    }

    fn good_accept() -> AcceptMessage {
        let o = offer();
        let secp = Secp256k1::new();
        let buyer = PublicKey::from_secret_key(&secp, &SecretKey::from_slice(&[9u8; 32]).unwrap());
        let htlc = HtlcParams {
            payment_hash: [7u8; 32],
            buyer_pubkey: buyer,
            refund_pubkey: o.refund_pubkey,
            timelock: HEIGHT + BUYER_TIMELOCK_BLOCKS,
        };
        build_accept(&o, 26.0, &htlc, Network::Testnet).unwrap()
    }

    fn check(msg: &AcceptMessage) -> Result<ValidatedAccept> {
        validate_accept(msg, &offer(), HEIGHT, 0, &AcceptPolicy::default())
    }

    #[test]
    fn accepts_a_well_formed_request() {
        let msg = good_accept();
        let v = check(&msg).unwrap();
        assert_eq!(v.asset_amount, 2_600_000_000);
        assert_eq!(v.evr_amount, 200_000_000);
        assert_eq!(v.price.total_sats, 135);
        assert_eq!(v.htlc_address, msg.script_address);
        // Wire round trip, including the JS-style integer quantity.
        let wire = msg.to_json();
        assert!(wire.contains("\"asset_amount\":26,"), "{wire}");
        assert_eq!(AcceptMessage::from_json(&wire).unwrap(), msg);
    }

    #[test]
    fn rejects_each_kind_of_bad_request() {
        let mut m = good_accept();
        m.offer_id = "00".repeat(32);
        assert!(check(&m).unwrap_err().to_string().contains("different offer"));

        let mut m = good_accept();
        m.network = "mainnet".into();
        assert!(check(&m).is_err());

        let mut m = good_accept();
        m.buyer_protocol_version = 2;
        assert!(check(&m).is_err());

        // Payment hash: wrong length, wrong case, all zeros.
        for hash in ["abcd".to_string(), "AB".repeat(32), "00".repeat(32)] {
            let mut m = good_accept();
            m.hash = hash;
            assert!(check(&m).is_err());
        }

        // A changed hash without a recomputed address is caught by the address check.
        let mut m = good_accept();
        m.hash = "08".repeat(32);
        assert!(check(&m).unwrap_err().to_string().contains("contract address"));

        // Wrong receiving (contract) address.
        let mut m = good_accept();
        m.script_address = "2Mv77vuhdm8QidPfNqvZD7dxTeJk1AUpFZg".into();
        assert!(check(&m).unwrap_err().to_string().contains("contract address"));

        // Buyer key: x-only, off-curve, or equal to the refund key.
        let mut m = good_accept();
        m.pubkey = "11".repeat(32);
        assert!(check(&m).is_err());
        let mut m = good_accept();
        m.pubkey = format!("02{}", "ff".repeat(32));
        assert!(check(&m).is_err());
        let mut m = good_accept();
        m.pubkey = hex::encode(offer().refund_pubkey.serialize());
        assert!(check(&m).is_err());

        // Quantity outside the offer, or fractional for an indivisible asset.
        for qty in [14.0, 41.0, 26.5, f64::NAN] {
            let mut m = good_accept();
            m.asset_amount = qty;
            assert!(check(&m).is_err(), "quantity {qty}");
        }

        // Timelock too near, too far.
        for tl in [HEIGHT + 59, HEIGHT + 131, 0, HEIGHT] {
            let mut m = good_accept();
            m.timelock = tl;
            assert!(check(&m).is_err(), "timelock {tl}");
        }
    }

    #[test]
    fn malformed_json_requests_are_rejected() {
        assert!(AcceptMessage::from_json("").is_err());
        assert!(AcceptMessage::from_json("[]").is_err());
        assert!(AcceptMessage::from_json("{}").is_err());
        let mut v: Value = serde_json::from_str(&good_accept().to_json()).unwrap();
        v["timelock"] = "soon".into();
        assert!(AcceptMessage::from_json(&v.to_string()).is_err());
        v["timelock"] = (-5).into();
        assert!(AcceptMessage::from_json(&v.to_string()).is_err());
        v["timelock"] = 1.5.into();
        assert!(AcceptMessage::from_json(&v.to_string()).is_err());
        // An EVR-mode request (amount instead of asset_amount) is refused.
        let mut v: Value = serde_json::from_str(&good_accept().to_json()).unwrap();
        v.as_object_mut().unwrap().remove("asset_amount");
        v["amount"] = 10.into();
        assert!(AcceptMessage::from_json(&v.to_string()).is_err());
        assert!(AcceptMessage::from_json(&"x".repeat(3000)).is_err());
    }

    #[test]
    fn replies_parse_and_sanitize() {
        assert_eq!(Reply::from_wire("LNTB1ABC").unwrap(), Reply::Invoice("lntb1abc".into()));
        assert_eq!(
            Reply::from_wire(r#"{"error":"sold out"}"#).unwrap(),
            Reply::Error("sold out".into())
        );
        let hostile = format!(r#"{{"error":"{}\u0007\n<b>x"}}"#, "a".repeat(500));
        match Reply::from_wire(&hostile).unwrap() {
            Reply::Error(e) => {
                assert!(e.len() <= 300);
                assert!(!e.contains('\n') && !e.contains('\u{7}'));
            }
            _ => panic!(),
        }
        assert!(Reply::from_wire("hello").is_err());
        assert!(Reply::from_wire("{}").is_err());
        assert!(Reply::from_wire("ln tb1").is_err());
        assert!(Reply::from_wire(r#"{"error":5}"#).is_err());
        assert_eq!(Reply::from_wire(&Reply::Error("x".into()).to_wire()).unwrap(), Reply::Error("x".into()));
    }
}
