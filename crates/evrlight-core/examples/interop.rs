//! Produces and consumes test vectors for the cross-implementation check in
//! `tools/interop/reference_check.mjs`, which runs the *reference* JavaScript
//! against them. Fixed keys only; never used with real funds.
//!
//! ```text
//! cargo run -p evrlight-core --example interop -- make > vectors.json
//! cargo run -p evrlight-core --example interop -- open reply.json
//! ```

use bitcoin::secp256k1::SecretKey;
use evrlight_core::evr::htlc::{payment_hash_of, HtlcParams};
use evrlight_core::keys::public_key_of;
use evrlight_core::nostr::events;
use evrlight_core::nostr::signer::{LocalSigner, NostrSigner};
use evrlight_core::protocol::messages::build_accept;
use evrlight_core::protocol::pricing::FeeType;
use evrlight_core::protocol::Offer;
use evrlight_core::Network;
use nostr::JsonUtil;
use serde_json::{json, Value};

const NOW: u64 = 1_795_950_000;

fn key(byte: u8) -> SecretKey {
    SecretKey::from_slice(&[byte; 32]).unwrap()
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    let listing = LocalSigner::from_secret_key(&key(0x31));
    let buyer = LocalSigner::from_secret_key(&key(0x32));
    match args.get(1).map(String::as_str) {
        Some("make") => {
            let refund_key = key(0x33);
            let htlc_key = key(0x34);
            let preimage = [0x35u8; 32];
            let offer = Offer {
                offer_id: "5a".repeat(32),
                refund_pubkey: public_key_of(&refund_key),
                seller_pubkey: listing.public_key(),
                asset_name: "SWAPASSET".into(),
                asset_min_amount: 1.0,
                asset_max_amount: 25.0,
                fee_type: FeeType::Absolute,
                fee: 1.0,
                rate_asset_per_btc: 1e8 / 333.0,
                evr_bundle_amount: 1.5,
                rate_evr_per_btc: 1.5e8,
                network: Network::Testnet,
            };
            let offer_event = listing.sign(events::offer_draft(&offer, NOW, Some(NOW + 3600))).await.unwrap();
            let htlc = HtlcParams {
                payment_hash: payment_hash_of(&preimage),
                buyer_pubkey: public_key_of(&htlc_key),
                refund_pubkey: offer.refund_pubkey,
                timelock: 1_728_755,
            };
            let quantity = 7.0;
            let accept = build_accept(&offer, quantity, &htlc, Network::Testnet).unwrap();
            let accept_event =
                events::seal_message(&buyer, Network::Testnet, &listing.public_key(), &accept.to_json(), NOW).await.unwrap();
            let out = json!({
                "offer_event": serde_json::from_str::<Value>(&offer_event.as_json()).unwrap(),
                "accept_event": serde_json::from_str::<Value>(&accept_event.as_json()).unwrap(),
                "accept_plaintext": accept.to_json(),
                "listing_secret_hex": listing.secret_hex(),
                "listing_pubkey": listing.public_key(),
                "buyer_pubkey": buyer.public_key(),
                "quantity": quantity,
                "expected_total_sats": offer.price(quantity).unwrap().total_sats,
                "htlc_address": htlc.address(Network::Testnet).unwrap().to_string(),
                "redeem_script_hex": hex::encode(htlc.redeem_script().unwrap()),
            });
            println!("{}", serde_json::to_string_pretty(&out).unwrap());
        }
        Some("open") => {
            // A message encrypted by the reference code to the fixed buyer key.
            let v: Value = serde_json::from_str(&std::fs::read_to_string(&args[2]).unwrap()).unwrap();
            let text = buyer.decrypt(&listing.public_key(), v["payload"].as_str().unwrap()).await.unwrap();
            println!("{text}");
        }
        _ => eprintln!("usage: interop make | interop open <file>"),
    }
}
