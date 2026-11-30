//! Sell offers (asset mode) as published on Nostr.

use std::str::FromStr;

use bitcoin::secp256k1::PublicKey;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::{Error, Result};
use crate::evr::{self, asset};
use crate::network::Network;
use crate::protocol::pricing::{asset_deal_price, FeeType, PriceBreakdown};
use crate::protocol::{is_hex_of_len, js_number, BUYER_PROTOCOL_VERSION};

/// Smallest EVR bundle the reference buyer accepts in an offer.
const MIN_BUNDLE_EVR: f64 = 0.00003;
/// Evrmore's ceiling for whole units of anything.
const MAX_WHOLE_UNITS: f64 = 21e9;
/// The exact set of keys in a v3 asset offer.
const ASSET_OFFER_KEYS: [&str; 13] = [
    "offer_id",
    "pubkey",
    "seller_pubkey",
    "asset_name",
    "asset_min_amount",
    "asset_max_amount",
    "fee_type",
    "fee",
    "rate_asset_per_btc",
    "evr_bundle_amount",
    "rate_evr_per_btc",
    "network",
    "buyer_protocol_version",
];

/// A validated asset sell offer.
///
/// Field names in JSON follow the reference: `pubkey` is the seller's refund
/// public key for the contract (not a Nostr key), and `seller_pubkey` is a
/// Nostr identity *claimed* by whoever published the offer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Offer {
    pub offer_id: String,
    pub refund_pubkey: PublicKey,
    pub seller_pubkey: String,
    pub asset_name: String,
    pub asset_min_amount: f64,
    pub asset_max_amount: f64,
    pub fee_type: FeeType,
    pub fee: f64,
    pub rate_asset_per_btc: f64,
    pub evr_bundle_amount: f64,
    pub rate_evr_per_btc: f64,
    pub network: Network,
}

impl Offer {
    /// Parse and validate the `content` of an offer event.
    ///
    /// Applies every check the reference buyer applies, with two differences:
    /// a zero `fee` is accepted (the reference drops it by accident of a
    /// truthiness test), and an offer for a different network is an error
    /// rather than silently ignored.
    pub fn from_json(content: &str, expected: Network) -> Result<Self> {
        if content.len() > 4096 {
            return Err(Error::validation("offer is too large"));
        }
        let v: Value = serde_json::from_str(content).map_err(|_| Error::validation("offer is not valid JSON"))?;
        let obj = v.as_object().ok_or_else(|| Error::validation("offer is not a JSON object"))?;
        if !obj.contains_key("asset_name") {
            return Err(Error::validation("EVR-only offers are not supported by this application"));
        }
        if obj.len() != ASSET_OFFER_KEYS.len() || !ASSET_OFFER_KEYS.iter().all(|k| obj.contains_key(*k)) {
            return Err(Error::validation("offer does not have exactly the expected fields"));
        }
        let text = |k: &str| -> Result<&str> {
            obj[k].as_str().ok_or_else(|| Error::validation(format!("offer field {k} must be text")))
        };
        let number = |k: &str| -> Result<f64> {
            let n = obj[k].as_f64().ok_or_else(|| Error::validation(format!("offer field {k} must be a number")))?;
            if !n.is_finite() {
                return Err(Error::validation(format!("offer field {k} is not finite")));
            }
            Ok(n)
        };

        let network_name = text("network")?;
        if network_name != expected.protocol_name() {
            return Err(Error::validation(format!(
                "offer is for network \"{network_name}\" but this application is on \"{}\"",
                expected.protocol_name()
            )));
        }
        if obj["buyer_protocol_version"].as_u64() != Some(BUYER_PROTOCOL_VERSION as u64) {
            return Err(Error::validation("offer uses an unsupported protocol version"));
        }
        let offer_id = text("offer_id")?;
        if !is_hex_of_len(offer_id, 64) {
            return Err(Error::validation("offer id must be 64 lowercase hex characters"));
        }
        let refund_hex = text("pubkey")?;
        if !is_hex_of_len(refund_hex, 66) {
            return Err(Error::validation("offer refund key must be 66 lowercase hex characters"));
        }
        let refund_pubkey = PublicKey::from_str(refund_hex)
            .map_err(|_| Error::validation("offer refund key is not a valid public key"))?;
        let seller_pubkey = text("seller_pubkey")?;
        if !is_hex_of_len(seller_pubkey, 64) {
            return Err(Error::validation("seller key must be 64 lowercase hex characters"));
        }
        let asset_name = text("asset_name")?;
        asset::validate_asset_name(asset_name)?;
        let fee_type = match text("fee_type")? {
            "absolute" => FeeType::Absolute,
            "percentage" => FeeType::Percentage,
            _ => return Err(Error::validation("unknown fee type")),
        };

        let offer = Offer {
            offer_id: offer_id.to_string(),
            refund_pubkey,
            seller_pubkey: seller_pubkey.to_string(),
            asset_name: asset_name.to_string(),
            asset_min_amount: number("asset_min_amount")?,
            asset_max_amount: number("asset_max_amount")?,
            fee_type,
            fee: number("fee")?,
            rate_asset_per_btc: number("rate_asset_per_btc")?,
            evr_bundle_amount: number("evr_bundle_amount")?,
            rate_evr_per_btc: number("rate_evr_per_btc")?,
            network: expected,
        };
        offer.check_terms()?;
        Ok(offer)
    }

    /// Range checks shared by parsing and by offer creation.
    pub fn check_terms(&self) -> Result<()> {
        let bad = |m: &str| Err(Error::validation(format!("offer terms are invalid: {m}")));
        if !(1.0..=MAX_WHOLE_UNITS).contains(&self.asset_min_amount)
            || !(1.0..=MAX_WHOLE_UNITS).contains(&self.asset_max_amount)
        {
            return bad("quantity limits must be between 1 and 21 billion");
        }
        if self.asset_max_amount < self.asset_min_amount {
            return bad("maximum quantity is below the minimum");
        }
        if self.fee < 0.0 || (self.fee_type == FeeType::Percentage && self.fee > 100.0) {
            return bad("fee is out of range");
        }
        let positive = |x: f64| x.is_finite() && x > 0.0;
        if !positive(self.rate_asset_per_btc) || !positive(self.rate_evr_per_btc) {
            return bad("rates must be positive");
        }
        if !(MIN_BUNDLE_EVR..=1000.0).contains(&self.evr_bundle_amount) {
            return bad("bundled EVR amount is out of range");
        }
        asset::validate_asset_name(&self.asset_name)?;
        Ok(())
    }

    pub fn to_json(&self) -> String {
        let mut m = Map::new();
        m.insert("offer_id".into(), Value::from(self.offer_id.clone()));
        m.insert("pubkey".into(), Value::from(hex::encode(self.refund_pubkey.serialize())));
        m.insert("seller_pubkey".into(), Value::from(self.seller_pubkey.clone()));
        m.insert("asset_name".into(), Value::from(self.asset_name.clone()));
        m.insert("asset_min_amount".into(), js_number(self.asset_min_amount));
        m.insert("asset_max_amount".into(), js_number(self.asset_max_amount));
        m.insert("fee_type".into(), Value::from(self.fee_type.as_str()));
        m.insert("fee".into(), js_number(self.fee));
        m.insert("rate_asset_per_btc".into(), js_number(self.rate_asset_per_btc));
        m.insert("evr_bundle_amount".into(), js_number(self.evr_bundle_amount));
        m.insert("rate_evr_per_btc".into(), js_number(self.rate_evr_per_btc));
        m.insert("network".into(), Value::from(self.network.protocol_name()));
        m.insert("buyer_protocol_version".into(), Value::from(BUYER_PROTOCOL_VERSION));
        Value::Object(m).to_string()
    }

    /// Price for `quantity` units, exactly as the counterparty will compute it.
    pub fn price(&self, quantity: f64) -> Result<PriceBreakdown> {
        self.check_quantity(quantity, None)?;
        asset_deal_price(
            quantity,
            self.rate_asset_per_btc,
            self.evr_bundle_amount,
            self.rate_evr_per_btc,
            self.fee_type,
            self.fee,
        )
    }

    /// Check a requested quantity against the offer's limits and, when known,
    /// the asset's divisibility (`units` decimal places). Returns base units.
    pub fn check_quantity(&self, quantity: f64, units: Option<u8>) -> Result<u64> {
        if !quantity.is_finite() || quantity < self.asset_min_amount || quantity > self.asset_max_amount {
            return Err(Error::validation(format!(
                "quantity must be between {} and {}",
                js_number(self.asset_min_amount),
                js_number(self.asset_max_amount)
            )));
        }
        let base = evr::to_base_units(quantity)?;
        if let Some(units) = units {
            let step = 10u64.pow(8 - units.min(8) as u32);
            if base % step != 0 {
                return Err(Error::validation(if units == 0 {
                    format!("{} can only be traded in whole units", self.asset_name)
                } else {
                    format!("{} allows at most {units} decimal places", self.asset_name)
                }));
            }
        }
        Ok(base)
    }

    /// The bundled EVR in base units, as both sides round it.
    pub fn evr_bundle_base_units(&self) -> Result<u64> {
        evr::to_base_units(self.evr_bundle_amount)
    }

    /// Satoshis per whole unit of the asset, for display.
    pub fn sats_per_unit(&self) -> f64 {
        1e8 / self.rate_asset_per_btc
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A real offer captured from wss://nostr4evr.evrmorecoin.org on 2026-11-29.
    pub const LIVE_OFFER: &str = r#"{"offer_id":"a0d0c9c6335e80e06e1679caf830e776cf126e2a22c81c1f12a9cd29b4bd8cc3","pubkey":"02f3f2630bd4ddd5a7c75704b5df5c09bdd8489d4979855e130a88b40ecf1bd8e0","seller_pubkey":"992063b3a45254979c6a20aa62c7ba78ca5c9aeb1ed0fe2aa31b481324e9ee8d","asset_name":"SWAPASSET","asset_min_amount":15,"asset_max_amount":40,"fee_type":"percentage","fee":2,"rate_asset_per_btc":20000000,"evr_bundle_amount":2,"rate_evr_per_btc":100000000,"network":"testnet","buyer_protocol_version":3}"#;

    fn with(change: impl FnOnce(&mut Map<String, Value>)) -> String {
        let mut v: Value = serde_json::from_str(LIVE_OFFER).unwrap();
        change(v.as_object_mut().unwrap());
        v.to_string()
    }

    #[test]
    fn parses_a_live_offer() {
        let o = Offer::from_json(LIVE_OFFER, Network::Testnet).unwrap();
        assert_eq!(o.asset_name, "SWAPASSET");
        assert_eq!(o.asset_min_amount, 15.0);
        assert_eq!(o.fee_type, FeeType::Percentage);
        assert_eq!(o.price(26.0).unwrap().total_sats, 135);
        assert_eq!(o.sats_per_unit(), 5.0);
        assert_eq!(o.evr_bundle_base_units().unwrap(), 200_000_000);
    }

    #[test]
    fn serializes_like_the_reference() {
        let o = Offer::from_json(LIVE_OFFER, Network::Testnet).unwrap();
        let ours: Value = serde_json::from_str(&o.to_json()).unwrap();
        let theirs: Value = serde_json::from_str(LIVE_OFFER).unwrap();
        assert_eq!(ours, theirs);
        // Integers must not gain a ".0", or strict consumers may reject them.
        assert!(o.to_json().contains("\"asset_min_amount\":15,"));
        assert_eq!(Offer::from_json(&o.to_json(), Network::Testnet).unwrap(), o);
    }

    #[test]
    fn wrong_network_is_rejected() {
        let err = Offer::from_json(LIVE_OFFER, Network::Regtest).unwrap_err().to_string();
        assert!(err.contains("network"), "{err}");
        let mainnet = with(|m| {
            m.insert("network".into(), "mainnet".into());
        });
        assert!(Offer::from_json(&mainnet, Network::Testnet).is_err());
    }

    #[test]
    fn malformed_offers_are_rejected() {
        let cases: Vec<(&str, String)> = vec![
            ("not json", "{".into()),
            ("array", "[]".into()),
            ("extra field", with(|m| { m.insert("extra".into(), 1.into()); })),
            ("missing field", with(|m| { m.remove("fee"); })),
            ("evr-only", with(|m| { m.remove("asset_name"); })),
            ("short offer id", with(|m| { m.insert("offer_id".into(), "abcd".into()); })),
            ("uppercase offer id", with(|m| { m.insert("offer_id".into(), "A0D0C9C6335E80E06E1679CAF830E776CF126E2A22C81C1F12A9CD29B4BD8CC3".into()); })),
            ("refund key not on curve", with(|m| { m.insert("pubkey".into(), format!("02{}", "ff".repeat(32)).into()); })),
            ("refund key x-only", with(|m| { m.insert("pubkey".into(), "f3".repeat(32).into()); })),
            ("seller key wrong length", with(|m| { m.insert("seller_pubkey".into(), "99".repeat(33).into()); })),
            ("asset name", with(|m| { m.insert("asset_name".into(), "bad name".into()); })),
            ("restricted asset", with(|m| { m.insert("asset_name".into(), "$SECURITY".into()); })),
            ("string quantity", with(|m| { m.insert("asset_min_amount".into(), "15".into()); })),
            ("min below one", with(|m| { m.insert("asset_min_amount".into(), 0.5.into()); })),
            ("max below min", with(|m| { m.insert("asset_max_amount".into(), 10.into()); })),
            ("max above cap", with(|m| { m.insert("asset_max_amount".into(), 3e10.into()); })),
            ("fee type", with(|m| { m.insert("fee_type".into(), "tip".into()); })),
            ("negative fee", with(|m| { m.insert("fee".into(), (-1).into()); })),
            ("percentage over 100", with(|m| { m.insert("fee".into(), 150.into()); })),
            ("zero rate", with(|m| { m.insert("rate_asset_per_btc".into(), 0.into()); })),
            ("negative evr rate", with(|m| { m.insert("rate_evr_per_btc".into(), (-5).into()); })),
            ("dust bundle", with(|m| { m.insert("evr_bundle_amount".into(), 0.00001.into()); })),
            ("old protocol", with(|m| { m.insert("buyer_protocol_version".into(), 2.into()); })),
            ("version as string", with(|m| { m.insert("buyer_protocol_version".into(), "3".into()); })),
        ];
        for (name, json) in cases {
            assert!(Offer::from_json(&json, Network::Testnet).is_err(), "case \"{name}\" was accepted");
        }
        assert!(Offer::from_json(&"x".repeat(5000), Network::Testnet).is_err());
    }

    #[test]
    fn zero_fee_is_accepted_unlike_the_reference() {
        let json = with(|m| {
            m.insert("fee".into(), 0.into());
        });
        let o = Offer::from_json(&json, Network::Testnet).unwrap();
        assert_eq!(o.price(20.0).unwrap().total_sats, 102);
    }

    #[test]
    fn quantity_limits_and_divisibility() {
        let o = Offer::from_json(LIVE_OFFER, Network::Testnet).unwrap();
        assert!(o.check_quantity(14.0, Some(0)).is_err());
        assert!(o.check_quantity(41.0, Some(0)).is_err());
        assert!(o.check_quantity(f64::INFINITY, None).is_err());
        assert_eq!(o.check_quantity(15.0, Some(0)).unwrap(), 1_500_000_000);
        // SWAPASSET has units = 0: fractions are invalid on chain.
        let err = o.check_quantity(15.5, Some(0)).unwrap_err().to_string();
        assert!(err.contains("whole units"), "{err}");
        assert_eq!(o.check_quantity(15.5, Some(1)).unwrap(), 1_550_000_000);
        assert!(o.check_quantity(15.55, Some(1)).is_err());
        assert!(o.price(100.0).is_err());
    }
}
