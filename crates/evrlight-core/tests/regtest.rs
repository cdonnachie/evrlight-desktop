//! Integration test against a real Evrmore Core node in regtest mode.
//!
//! What is real here: Evrmore consensus and mempool rules, the node's wallet
//! (key storage, signing), its address/asset/spent indexes, and this crate's
//! JSON-RPC, wallet and transaction code.
//!
//! What is NOT real: Lightning (an in-process fake node) and the message
//! transport (an in-process queue).
//!
//! Requires a node started as described in `docs/TESTING.md`, a wallet with
//! mature coins and an asset named `EVRLTEST`, and these variables:
//!
//! ```text
//! EVRLIGHT_REGTEST_RPC_URL=http://127.0.0.1:18999
//! EVRLIGHT_REGTEST_RPC_USER=...
//! EVRLIGHT_REGTEST_RPC_PASSWORD=...
//! cargo test -p evrlight-core --features mock --test regtest -- --ignored --test-threads=1
//! ```

use std::sync::Arc;

use bitcoin::secp256k1::SecretKey;
use evrlight_core::buyer::{BuyerConfig, BuyerEngine, BuyerState, BuyerSwap};
use evrlight_core::clock::SystemClock;
use evrlight_core::evr::chain::ChainSource;
use evrlight_core::evr::rpc::{EvrmoreRpc, RpcClient, RpcConfig};
use evrlight_core::evr::tx;
use evrlight_core::evr::wallet::{CoreWallet, SellerWallet};
use evrlight_core::evr::{Address, COIN};
use evrlight_core::keys::{public_key_of, random_bytes32, Seed};
use evrlight_core::ln::InvoiceState;
use evrlight_core::mock::{Envelope, MockLightning, MockTransport};
use evrlight_core::seller::{Listing, NewListing, SellerConfig, SellerEngine, SellerState, SellerSwap};
use evrlight_core::store::Store;
use evrlight_core::Network;
use serde_json::{json, Value};

const NET: Network = Network::Regtest;
const ASSET: &str = "EVRLTEST";

struct Rig {
    rpc: RpcClient,
    chain: Arc<EvrmoreRpc>,
    wallet: Arc<CoreWallet>,
    ln: Arc<MockLightning>,
    transport: Arc<MockTransport>,
    seller_store: Arc<Store>,
    buyer_store: Arc<Store>,
    seller: SellerEngine,
    buyer: BuyerEngine,
    buyer_seed: String,
    seller_seed: String,
    dest: Address,
    miner: String,
}

fn rpc_config() -> Option<RpcConfig> {
    Some(RpcConfig {
        url: std::env::var("EVRLIGHT_REGTEST_RPC_URL").ok()?,
        username: std::env::var("EVRLIGHT_REGTEST_RPC_USER").ok()?,
        password: std::env::var("EVRLIGHT_REGTEST_RPC_PASSWORD").ok()?,
    })
}

impl Rig {
    async fn new() -> Rig {
        let cfg = rpc_config().expect("set EVRLIGHT_REGTEST_RPC_URL, _USER and _PASSWORD");
        let rpc = RpcClient::new(&cfg).unwrap();
        let chain = Arc::new(EvrmoreRpc::new(rpc.clone()));
        assert_eq!(chain.chain_name().await.unwrap(), "regtest", "this test must only ever run against regtest");
        assert!(chain.has_address_index().await.unwrap(), "start the node with -addressindex=1");
        let wallet = Arc::new(CoreWallet::new(rpc.clone(), NET));
        let clock = Arc::new(SystemClock);
        let ln = Arc::new(MockLightning::new(NET, clock.clone()));
        let transport = Arc::new(MockTransport::default());
        let seller_store = Arc::new(Store::open_in_memory().unwrap());
        let buyer_store = Arc::new(Store::open_in_memory().unwrap());
        let seller_seed = Seed::generate().to_hex();
        let buyer_seed = Seed::generate().to_hex();
        let seller = SellerEngine::new(
            SellerConfig::new(NET),
            seller_store.clone(),
            chain.clone(),
            wallet.clone(),
            ln.clone(),
            transport.clone(),
            Arc::new(Seed::from_hex(&seller_seed).unwrap()),
            clock.clone(),
        );
        let buyer = BuyerEngine::new(
            BuyerConfig::new(NET),
            buyer_store.clone(),
            chain.clone(),
            transport.clone(),
            Arc::new(Seed::from_hex(&buyer_seed).unwrap()),
            clock,
        );
        // A destination whose key the node's wallet does not hold.
        let dest_key = SecretKey::from_slice(&random_bytes32()).unwrap();
        let dest = Address::p2pkh_from_pubkey(&public_key_of(&dest_key), NET);
        let miner = rpc.call("getnewaddress", json!([])).await.unwrap().as_str().unwrap().to_string();
        Rig { rpc, chain, wallet, ln, transport, seller_store, buyer_store, seller, buyer, buyer_seed, seller_seed, dest, miner }
    }

    async fn mine(&self, blocks: u32) {
        self.rpc.call("generatetoaddress", json!([blocks, self.miner])).await.unwrap();
    }

    async fn pump(&self) {
        loop {
            let batch = self.transport.take_all();
            if batch.is_empty() {
                break;
            }
            for envelope in batch {
                match envelope {
                    Envelope::Accept { listing_pubkey, buyer_pubkey, message } => {
                        let listings: Vec<Listing> = self.seller_store.find_by_index(&listing_pubkey).unwrap();
                        self.seller.handle_accept(&listings[0].id, &buyer_pubkey, message).await.unwrap();
                    }
                    Envelope::Reply { buyer_pubkey, reply } => {
                        let swaps: Vec<BuyerSwap> = self.buyer_store.list().unwrap();
                        let swap = swaps.iter().find(|s| s.nostr_pubkey == buyer_pubkey).unwrap();
                        self.buyer.handle_reply(&swap.id, reply).await.unwrap();
                    }
                }
            }
        }
    }

    fn new_listing() -> NewListing {
        NewListing {
            asset_name: ASSET.into(),
            min_quantity: 1.0,
            max_quantity: 10.0,
            sats_per_unit: 100.0,
            evr_bundle_amount: 1.0,
            evr_bundle_price_sats: 1.0,
            reference_page_compatible: true,
            valid_for_secs: None,
            announce: false,
            seller_pubkey: "aa".repeat(32),
        }
    }

    async fn asset_balance_at(&self, address: &Address) -> f64 {
        let v = self.rpc.call("listassetbalancesbyaddress", json!([address.to_string()])).await.unwrap();
        v.get(ASSET).and_then(Value::as_f64).unwrap_or(0.0)
    }

    fn seller_swap(&self) -> SellerSwap {
        self.seller_store.list::<SellerSwap>().unwrap().remove(0)
    }

    fn buyer_swap(&self, id: &str) -> BuyerSwap {
        self.buyer_store.require(id).unwrap()
    }

    /// List, take the offer, pay the (fake) invoice, and let the seller deposit.
    async fn to_deposit(&self, quantity: f64) -> BuyerSwap {
        let listing = self.seller.create_listing(Self::new_listing()).await.unwrap();
        let offer = self.transport.latest_offer().unwrap();
        let swap = self.buyer.start_purchase(offer, &listing.nostr_pubkey, quantity, &self.dest.to_string()).await.unwrap();
        self.pump().await;
        let swap = self.buyer_swap(&swap.id);
        assert_eq!(swap.state, BuyerState::WaitingForPayment, "{:?}", swap.outcome);
        assert!(self.ln.pay_in_full(&swap.htlc.payment_hash));
        self.seller.tick().await;
        let sale = self.seller_swap();
        assert_eq!(sale.state, SellerState::WaitingForClaim, "{:?} / {:?}", sale.outcome, sale.last_problem);
        swap
    }
}

#[tokio::test]
#[ignore = "needs a local Evrmore regtest node; see docs/TESTING.md"]
async fn regtest_wallet_and_chain_adapters() {
    let rig = Rig::new().await;
    assert!(rig.wallet.evr_balance().await.unwrap() > 10 * COIN);
    let balances = rig.wallet.asset_balances().await.unwrap();
    let held = balances.iter().find(|(n, _)| n == ASSET).expect("wallet holds EVRLTEST").1;
    assert!(held >= 10 * COIN);
    // Ownership tokens ("EVRLTEST!") are never offered for sale.
    assert!(balances.iter().all(|(n, _)| !n.ends_with('!')));
    let utxos = rig.wallet.asset_utxos(ASSET).await.unwrap();
    assert!(!utxos.is_empty());
    assert!(!rig.wallet.evr_utxos().await.unwrap().is_empty());
    let info = rig.chain.asset_info(ASSET).await.unwrap().unwrap();
    assert_eq!(info.units, 0);
    assert_eq!(info.toll_amount, 0);
    assert!(rig.chain.asset_info("NOSUCHASSET9").await.unwrap().is_none());
    assert!(rig.chain.block_height().await.unwrap() > 100);
    assert!(rig.chain.fee_rate().await.unwrap() >= 1000);
    let missing = "00".repeat(32).parse().unwrap();
    assert!(rig.chain.get_tx(&missing).await.unwrap().is_none());
}

#[tokio::test]
#[ignore = "needs a local Evrmore regtest node; see docs/TESTING.md"]
async fn regtest_node_is_refused_when_the_app_expects_testnet() {
    let cfg = rpc_config().expect("set EVRLIGHT_REGTEST_RPC_URL, _USER and _PASSWORD");
    // The same node, but the application believes it is configured for testnet.
    let guarded = RpcClient::new(&cfg).unwrap().for_network(Network::Testnet);
    let chain = EvrmoreRpc::new(guarded.clone());
    let err = chain.block_height().await.unwrap_err().to_string();
    assert!(err.contains("Refusing to use it"), "{err}");
    // Wallet operations go through the same guard.
    let wallet = CoreWallet::new(guarded, Network::Testnet);
    assert!(wallet.evr_balance().await.unwrap_err().to_string().contains("Refusing"));
    // With the right expectation it works.
    let ok = EvrmoreRpc::new(RpcClient::new(&cfg).unwrap().for_network(Network::Regtest));
    assert!(ok.block_height().await.unwrap() > 0);
}

#[tokio::test]
#[ignore = "needs a local Evrmore regtest node; see docs/TESTING.md"]
async fn regtest_successful_sale_on_a_real_node() {
    let rig = Rig::new().await;
    let before = rig.wallet.asset_balances().await.unwrap().iter().find(|(n, _)| n == ASSET).unwrap().1;
    let swap = rig.to_deposit(3.0).await;
    let sale = rig.seller_swap();
    let outs = sale.funding.clone().unwrap();

    // The node accepted the deposit into its mempool and indexes it by address.
    rig.buyer.tick().await;
    let seen = rig.buyer_swap(&swap.id);
    assert_eq!(seen.state, BuyerState::DepositSeen, "{:?}", seen.last_problem);
    assert_eq!(seen.funding.as_ref().unwrap(), &outs);
    assert_eq!(seen.funding_confirmations, 0);

    rig.mine(1).await;
    rig.buyer.tick().await;
    let claiming = rig.buyer_swap(&swap.id);
    assert_eq!(claiming.state, BuyerState::Claiming, "{:?}", claiming.last_problem);

    // The seller finds the claim in the real mempool via the spent index and settles.
    rig.seller.tick().await;
    let sale = rig.seller_swap();
    assert_eq!(sale.state, SellerState::Completed, "{:?} / {:?}", sale.attention, sale.last_problem);
    assert_eq!(rig.ln.state_of(&swap.htlc.payment_hash), Some(InvoiceState::Settled));

    rig.mine(1).await;
    rig.buyer.tick().await;
    assert_eq!(rig.buyer_swap(&swap.id).state, BuyerState::Completed);
    assert_eq!(rig.asset_balance_at(&rig.dest).await, 3.0);
    let after = rig.wallet.asset_balances().await.unwrap().iter().find(|(n, _)| n == ASSET).unwrap().1;
    assert_eq!(before - after, 3 * COIN);
    let _ = (&rig.buyer_seed, &rig.seller_seed);
}

#[tokio::test]
#[ignore = "needs a local Evrmore regtest node; see docs/TESTING.md"]
async fn regtest_refund_after_timeout_on_a_real_node() {
    let rig = Rig::new().await;
    let before = rig.wallet.asset_balances().await.unwrap().iter().find(|(n, _)| n == ASSET).unwrap().1;
    let swap = rig.to_deposit(2.0).await;
    rig.mine(1).await;
    let sale = rig.seller_swap();
    let outs = sale.funding.clone().unwrap();

    // Consensus check: a refund is not acceptable before the timelock.
    let refund_key = Seed::from_hex(&rig.seller_seed).unwrap().seller_refund_key(&sale.offer.offer_id);
    let dest = rig.wallet.new_address().await.unwrap();
    let early = tx::build_refund_tx(&swap.htlc, &outs, &dest, &refund_key, 3_500_000).unwrap();
    let err = rig.chain.broadcast(&early).await.unwrap_err().to_string();
    assert!(err.contains("non-final") || err.contains("Locktime"), "{err}");

    // The buyer never claims. Mine past timelock + margin.
    let height = rig.chain.block_height().await.unwrap();
    rig.mine(swap.htlc.timelock - height + 10).await;
    rig.seller.tick().await;
    let sale = rig.seller_swap();
    assert_eq!(sale.state, SellerState::RefundPending, "{:?}", sale.last_problem);
    assert_eq!(rig.ln.state_of(&swap.htlc.payment_hash), Some(InvoiceState::Accepted));
    rig.mine(1).await;
    rig.seller.tick().await;
    assert_eq!(rig.seller_swap().state, SellerState::Refunded);
    assert_eq!(rig.ln.state_of(&swap.htlc.payment_hash), Some(InvoiceState::Canceled));
    rig.mine(1).await;
    let after = rig.wallet.asset_balances().await.unwrap().iter().find(|(n, _)| n == ASSET).unwrap().1;
    assert_eq!(before, after, "the asset is back in the seller's wallet");

    // The buyer, coming back late, does not try to claim a refunded contract.
    rig.buyer.tick().await;
    let late = rig.buyer_swap(&swap.id);
    assert!(matches!(late.state, BuyerState::Expired | BuyerState::RefundPending), "{:?}", late.state);
    assert!(late.claim_hex.is_none());
}

#[tokio::test]
#[ignore = "needs a local Evrmore regtest node; see docs/TESTING.md"]
async fn regtest_wrong_secret_cannot_claim() {
    let rig = Rig::new().await;
    let swap = rig.to_deposit(1.0).await;
    rig.mine(1).await;
    let outs = rig.seller_swap().funding.unwrap();
    // Someone who knows the buyer's key but not the secret gets nowhere:
    // the script takes the timeout branch and the lock time is not met.
    let nonce: [u8; 32] = hex::decode(&swap.nonce).unwrap().try_into().unwrap();
    let secrets = Seed::from_hex(&rig.buyer_seed).unwrap().buyer_secrets(&nonce);
    let good = tx::build_sweep_tx(&swap.htlc, &outs, &rig.dest, &secrets.preimage, &secrets.htlc_key, 3_500_000).unwrap();
    let mut forged = good.clone();
    for input in &mut forged.input {
        let mut bytes = input.script_sig.to_bytes();
        // Layout: <len><signature> 0x20 <32-byte secret> ... Flip one byte of the secret.
        let secret_push = 1 + bytes[0] as usize;
        assert_eq!(bytes[secret_push], 0x20);
        bytes[secret_push + 1] ^= 0xff;
        input.script_sig = bitcoin::ScriptBuf::from_bytes(bytes);
    }
    assert!(rig.chain.broadcast(&forged).await.is_err());
    // The genuine claim is accepted.
    rig.chain.broadcast(&good).await.unwrap();
    rig.mine(1).await;
    assert_eq!(rig.asset_balance_at(&rig.dest).await, 1.0);
}

/// The hand-recovery functions (`recovery.rs`, used by the `recover` tool)
/// produce transactions a real node accepts.
#[tokio::test]
#[ignore = "needs a local Evrmore regtest node; see docs/TESTING.md"]
async fn regtest_manual_recovery_transactions_are_valid() {
    // Claim.
    let rig = Rig::new().await;
    let swap = rig.to_deposit(1.0).await;
    rig.buyer.tick().await;
    let record = rig.buyer_swap(&swap.id);
    assert_eq!(record.state, BuyerState::DepositSeen);
    rig.mine(1).await;
    let seed = Seed::from_hex(&rig.buyer_seed).unwrap();
    let claim = evrlight_core::recovery::buyer_claim(&seed, &record, 5_000).unwrap();
    rig.chain.broadcast(&claim).await.unwrap();
    rig.mine(1).await;
    assert_eq!(rig.asset_balance_at(&rig.dest).await, 1.0);

    // Refund.
    let rig = Rig::new().await;
    let swap = rig.to_deposit(1.0).await;
    rig.mine(1).await;
    let sale = rig.seller_swap();
    let seed = Seed::from_hex(&rig.seller_seed).unwrap();
    let home = rig.wallet.new_address().await.unwrap();
    let refund = evrlight_core::recovery::seller_refund(&seed, &sale, &home, 5_000).unwrap();
    assert!(rig.chain.broadcast(&refund).await.is_err(), "not before the deadline");
    let height = rig.chain.block_height().await.unwrap();
    rig.mine(swap.htlc.timelock - height).await;
    rig.chain.broadcast(&refund).await.unwrap();
    rig.mine(1).await;
    assert_eq!(rig.asset_balance_at(&home).await, 1.0);
}

/// Evrmore 2.0 only: an asset that charges a toll on transfers is recognised
/// from the node's data and refused, rather than sold with a claim that
/// would fail. Needs an asset `EVRLTOLL` issued with a toll (docs/TESTING.md);
/// skipped on nodes without one.
#[tokio::test]
#[ignore = "needs a local Evrmore 2.0 regtest node; see docs/TESTING.md"]
async fn regtest_tolled_asset_is_refused() {
    let rig = Rig::new().await;
    let Some(info) = rig.chain.asset_info("EVRLTOLL").await.unwrap() else {
        println!("skipped: no EVRLTOLL asset on this node");
        return;
    };
    assert_eq!(info.toll_amount, COIN / 2);
    let mut listing = Rig::new_listing();
    listing.asset_name = "EVRLTOLL".into();
    let err = rig.seller.preflight(&listing).await.unwrap_err().to_string();
    assert!(err.contains("toll"), "{err}");
    // The untolled asset on the same node is still fine.
    assert_eq!(rig.chain.asset_info(ASSET).await.unwrap().unwrap().toll_amount, 0);
    rig.seller.preflight(&Rig::new_listing()).await.unwrap();
}
