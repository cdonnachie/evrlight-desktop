//! Read-only checks against the public Evrmore testnet infrastructure the
//! reference implementation uses. Needs internet access. Nothing is published,
//! broadcast or paid.
//!
//! ```text
//! cargo test -p evrlight-core --test live_testnet -- --ignored
//! ```

use std::time::Duration;

use evrlight_core::evr::chain::ChainSource;
use evrlight_core::evr::htlc::HtlcParams;
use evrlight_core::evr::rpc::{EvrmoreRpc, RpcClient, RpcConfig, PUBLIC_TESTNET_RPC};
use evrlight_core::evr::tx::{classify_htlc_spend, verify_funding_tx, HtlcSpend};
use evrlight_core::nostr::events::{parse_offer, parse_status};
use evrlight_core::nostr::RelayPool;
use evrlight_core::Network;
use serde::Deserialize;
use serde_json::json;

#[derive(Deserialize)]
struct Fixture {
    funding_txid: String,
    sweep_txid: String,
    htlc_address: String,
    redeem_script: String,
    preimage: String,
    asset_name: String,
    asset_amount: u64,
    evr_amount: u64,
}

fn fixture() -> Fixture {
    serde_json::from_str(include_str!("fixtures/testnet_swap.json")).unwrap()
}

fn public_chain() -> EvrmoreRpc {
    let rpc = RpcClient::new(&RpcConfig { url: PUBLIC_TESTNET_RPC.into(), username: "evrlight".into(), password: "x".into() })
        .unwrap()
        .for_network(Network::Testnet);
    EvrmoreRpc::new(rpc)
}

/// The chain adapter can follow a real, historical EvrLight swap on testnet
/// using only the public endpoint: find the deposit from the contract address,
/// verify it, find what spent it, and recover the secret.
#[tokio::test]
#[ignore = "needs internet access (read-only)"]
async fn live_public_rpc_can_follow_a_real_historical_swap() {
    let fx = fixture();
    let chain = public_chain();
    assert_eq!(chain.chain_name().await.unwrap(), "test");
    assert!(chain.has_address_index().await.unwrap());
    assert!(chain.block_height().await.unwrap() > 1_700_000);
    let fee = chain.fee_rate().await.unwrap();
    assert!((1_000..=50_000).contains(&fee));

    let info = chain.asset_info(&fx.asset_name).await.unwrap().expect("SWAPASSET exists on testnet");
    assert_eq!(info.units, 0);
    assert_eq!(info.toll_amount, 0);
    assert!(chain.asset_info("NOSUCHASSETXYZ9").await.unwrap().is_none());

    // What a buyer does: look up the contract address and verify the deposit.
    let htlc = HtlcParams::from_redeem_script(&hex::decode(&fx.redeem_script).unwrap()).unwrap();
    assert_eq!(htlc.address(Network::Testnet).unwrap().to_string(), fx.htlc_address);
    let txids = chain.address_txids(&fx.htlc_address).await.unwrap();
    let funding_txid = fx.funding_txid.parse().unwrap();
    assert!(txids.contains(&funding_txid), "address index lists the deposit");
    let funding = chain.get_tx(&funding_txid).await.unwrap().expect("deposit is retrievable");
    assert!(funding.confirmations > 1000);
    let outs = verify_funding_tx(&funding.tx, &htlc, Network::Testnet, &fx.asset_name, fx.asset_amount, fx.evr_amount)
        .expect("the real deposit passes our verification");

    // What a seller does: notice the contract was spent and extract the secret.
    assert!(!chain.is_unspent(&outs.evr_outpoint()).await.unwrap());
    assert!(!chain.is_unspent(&outs.asset_outpoint()).await.unwrap());
    let spender = chain.find_spender(&outs.asset_outpoint(), 0).await.unwrap().expect("spent index knows the claim");
    assert_eq!(spender.to_string(), fx.sweep_txid);
    let claim = chain.get_tx(&spender).await.unwrap().unwrap();
    let expected: [u8; 32] = hex::decode(&fx.preimage).unwrap().try_into().unwrap();
    assert_eq!(classify_htlc_spend(&claim.tx, &htlc, &outs), Some(HtlcSpend::Claim(expected)));

    // Unknown transactions are "not found", not errors.
    let missing = "00".repeat(32).parse().unwrap();
    assert!(chain.get_tx(&missing).await.unwrap().is_none());
}

/// A client set to regtest refuses the public testnet node.
#[tokio::test]
#[ignore = "needs internet access (read-only)"]
async fn live_public_rpc_is_refused_under_the_wrong_network_setting() {
    let rpc = RpcClient::new(&RpcConfig { url: PUBLIC_TESTNET_RPC.into(), username: "evrlight".into(), password: "x".into() })
        .unwrap()
        .for_network(Network::Regtest);
    let err = EvrmoreRpc::new(rpc).block_height().await.unwrap_err().to_string();
    assert!(err.contains("Refusing to use it"), "{err}");
}

/// The relay pool connects to the reference relay over TLS and every offer
/// and status event it currently serves passes signature and format checks.
#[tokio::test]
#[ignore = "needs internet access (read-only)"]
async fn live_reference_relay_events_verify_and_parse() {
    let pool = RelayPool::new();
    pool.set_relays(&["wss://nostr4evr.evrmorecoin.org".to_string()]).unwrap();
    let mut events = pool.events();
    pool.subscribe("probe", vec![json!({ "kinds": [10042, 30042], "limit": 60 })]);

    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let (mut offers, mut statuses, mut unparsed) = (0, 0, Vec::new());
    let deadline = tokio::time::Instant::now() + Duration::from_secs(12);
    while let Ok(Ok(incoming)) = tokio::time::timeout_at(deadline, events.recv()).await {
        let e = incoming.event;
        match e.kind.as_u16() {
            10042 => match parse_offer(&e, Network::Testnet, now) {
                Ok(_) => offers += 1,
                Err(err) => unparsed.push(format!("offer {}: {err}", e.id)),
            },
            30042 => match parse_status(&e, Network::Testnet, now) {
                Ok(_) => statuses += 1,
                Err(err) => unparsed.push(format!("status {}: {err}", e.id)),
            },
            _ => {}
        }
    }
    let status = &pool.statuses()[0];
    println!("relay: {status:?}; offers parsed: {offers}; statuses parsed: {statuses}; not parsed: {unparsed:?}");
    assert_eq!(status.events_rejected, 0, "every event from the relay had a valid id and signature");
    assert!(offers >= 1, "at least one testnet offer is stored on the relay");
    assert!(statuses >= 1);
    assert!(unparsed.is_empty(), "{unparsed:?}");
}
