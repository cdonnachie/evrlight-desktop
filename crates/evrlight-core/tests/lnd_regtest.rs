//! Integration tests against real LND nodes on a local Bitcoin regtest, and a
//! complete swap across both real (local) networks.
//!
//! Real here: LND's hold-invoice implementation and REST gateway, TLS with
//! LND's self-signed certificate, macaroon permissions, an actual Lightning
//! payment over a channel between two LND nodes; and, in the full-swap tests,
//! an Evrmore Core regtest node and wallet plus a local Nostr relay.
//!
//! Set up with `tools/regtest/lightning-regtest.sh start`, then:
//!
//! ```text
//! source <DATA>/lightning.env
//! export EVRLIGHT_REGTEST_RPC_URL=... EVRLIGHT_REGTEST_RPC_USER=... EVRLIGHT_REGTEST_RPC_PASSWORD=...
//! cargo test -p evrlight-core --features mock --test lnd_regtest -- --ignored --test-threads=1
//! ```

use std::sync::Arc;
use std::time::Duration;

use bitcoin::secp256k1::SecretKey;
use evrlight_core::buyer::{BuyerConfig, BuyerEngine, BuyerState, BuyerSwap};
use evrlight_core::clock::{Clock, SystemClock};
use evrlight_core::evr::chain::ChainSource;
use evrlight_core::evr::htlc::payment_hash_of;
use evrlight_core::evr::rpc::{EvrmoreRpc, RpcClient, RpcConfig};
use evrlight_core::evr::wallet::CoreWallet;
use evrlight_core::evr::Address;
use evrlight_core::keys::{public_key_of, random_bytes32, Seed};
use evrlight_core::ln::invoice::check_invoice;
use evrlight_core::ln::lnd::{LndConfig, LndRest, LndTls};
use evrlight_core::ln::{HoldInvoiceRequest, InvoiceState, Lightning};
use evrlight_core::nostr::market::Availability;
use evrlight_core::nostr::relay::testing::TestRelay;
use evrlight_core::nostr::{LocalSigner, Marketplace, NostrSigner, RelayPool};
use evrlight_core::seller::{Listing, NewListing, SellerConfig, SellerEngine, SellerState, SellerSwap};
use evrlight_core::store::Store;
use evrlight_core::{Error, Network};
use serde_json::{json, Value};

const NET: Network = Network::Regtest;

fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("set {name} (see tools/regtest/lightning-regtest.sh)"))
}

fn lnd(role: &str) -> LndRest {
    let cert = std::fs::read_to_string(env(&format!("EVRLIGHT_LND_{role}_TLS_CERT"))).expect("tls.cert readable");
    LndRest::new(&LndConfig {
        rest_url: env(&format!("EVRLIGHT_LND_{role}_REST")),
        macaroon_hex: env(&format!("EVRLIGHT_LND_{role}_MACAROON_HEX")),
        tls: LndTls::PinnedPem(cert),
    })
    .unwrap()
}

fn now() -> u64 {
    SystemClock.now()
}

/// Outcome of a payment attempt from the buyer's node.
#[derive(Debug)]
#[allow(dead_code)]
struct Payment {
    succeeded: bool,
    /// Hex preimage the payer received, when it succeeded.
    preimage: String,
    detail: String,
}

/// Pay from the buyer node in the background, as an external wallet would.
/// Resolves when the payment settles or fails.
fn pay_in_background(bolt11: String) -> tokio::task::JoinHandle<Payment> {
    tokio::spawn(async move {
        let payer = lnd("BUYER");
        let body = json!({ "payment_request": bolt11, "timeout_seconds": 150, "fee_limit_sat": 50, "no_inflight_updates": true });
        match payer.test_call(true, "/v2/router/send", Some(body), Duration::from_secs(200)).await {
            Ok(v) => {
                let result = v.get("result").cloned().unwrap_or(v);
                Payment {
                    succeeded: result["status"] == "SUCCEEDED",
                    preimage: result["payment_preimage"].as_str().unwrap_or_default().to_string(),
                    detail: result.to_string(),
                }
            }
            Err(e) => Payment { succeeded: false, preimage: String::new(), detail: e.to_string() },
        }
    })
}

async fn wait_for_state(node: &LndRest, hash: &[u8; 32], wanted: InvoiceState) {
    for _ in 0..150 {
        if node.lookup_invoice(hash).await.unwrap().map(|s| s.state) == Some(wanted) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    panic!("invoice never reached {wanted:?}");
}

#[tokio::test]
#[ignore = "needs local LND nodes; see docs/TESTING.md"]
async fn lnd_hold_invoice_is_held_then_settled_with_the_preimage() {
    let seller = lnd("SELLER");
    let info = seller.info().await.unwrap();
    assert_eq!(info.network, "regtest");
    assert!(info.synced_to_chain);
    // The recommended macaroon cannot read channel balances, and that is handled.
    assert_eq!(seller.receivable_sats().await.unwrap(), None);

    let preimage = random_bytes32();
    let hash = payment_hash_of(&preimage);
    let req = HoldInvoiceRequest { payment_hash: hash, amount_sats: 1500, memo: "EvrLight test".into(), expiry_secs: 600, cltv_expiry_blocks: 40 };
    let bolt11 = seller.add_hold_invoice(&req).await.unwrap();
    assert!(bolt11.starts_with("lnbcrt"));

    // Our buyer-side checks accept a genuine LND invoice, and report its terms.
    let summary = check_invoice(&bolt11, NET, &hash, 1500, now()).unwrap();
    assert_eq!(summary.min_final_cltv_delta, 40);
    assert_eq!(summary.payee_pubkey, info.pubkey);
    assert!(summary.expires_at > now() + 500 && summary.expires_at <= now() + 600);
    // ...and reject it for the wrong amount, hash or network.
    assert!(check_invoice(&bolt11, NET, &hash, 1501, now()).is_err());
    assert!(check_invoice(&bolt11, NET, &[1u8; 32], 1500, now()).is_err());
    assert!(check_invoice(&bolt11, Network::Testnet, &hash, 1500, now()).is_err());

    let open = seller.lookup_invoice(&hash).await.unwrap().unwrap();
    assert_eq!(open.state, InvoiceState::Open);
    assert_eq!(open.htlc_expiry_height, None);
    // Creating it twice is refused, which is what makes invoice creation idempotent per hash.
    assert!(matches!(seller.add_hold_invoice(&req).await, Err(Error::Rejected { .. })));

    let payment = pay_in_background(bolt11);
    wait_for_state(&seller, &hash, InvoiceState::Accepted).await;
    let held = seller.lookup_invoice(&hash).await.unwrap().unwrap();
    assert_eq!(held.amount_paid_sats, 1500);
    let expiry = held.htlc_expiry_height.expect("a held payment reports its timeout height");
    assert!(expiry >= info.block_height + 40, "expiry {expiry} vs height {}", info.block_height);
    // The payer is still waiting: nothing is final while the invoice is merely accepted.
    assert!(!payment.is_finished());

    // A wrong preimage cannot settle it.
    assert!(seller.settle_invoice(&[9u8; 32]).await.is_err());
    assert_eq!(seller.lookup_invoice(&hash).await.unwrap().unwrap().state, InvoiceState::Accepted);

    seller.settle_invoice(&preimage).await.unwrap();
    wait_for_state(&seller, &hash, InvoiceState::Settled).await;
    seller.settle_invoice(&preimage).await.unwrap();
    // Once settled it cannot be cancelled.
    assert!(seller.cancel_invoice(&hash).await.is_err());

    let result = payment.await.unwrap();
    assert!(result.succeeded, "{result:?}");
    assert_eq!(result.preimage, hex::encode(preimage), "the payer received exactly our preimage");
}

#[tokio::test]
#[ignore = "needs local LND nodes; see docs/TESTING.md"]
async fn lnd_cancelling_a_held_invoice_returns_the_payment() {
    let seller = lnd("SELLER");
    let hash = payment_hash_of(&random_bytes32());
    let req = HoldInvoiceRequest { payment_hash: hash, amount_sats: 2100, memo: "EvrLight test".into(), expiry_secs: 600, cltv_expiry_blocks: 40 };
    let bolt11 = seller.add_hold_invoice(&req).await.unwrap();
    let payment = pay_in_background(bolt11.clone());
    wait_for_state(&seller, &hash, InvoiceState::Accepted).await;

    seller.cancel_invoice(&hash).await.unwrap();
    wait_for_state(&seller, &hash, InvoiceState::Canceled).await;
    seller.cancel_invoice(&hash).await.unwrap();
    let after = seller.lookup_invoice(&hash).await.unwrap().unwrap();
    assert_eq!(after.htlc_expiry_height, None);

    let result = payment.await.unwrap();
    assert!(!result.succeeded, "the payment must fail back to the payer: {result:?}");
    // A cancelled invoice cannot be paid again.
    let retry = pay_in_background(bolt11).await.unwrap();
    assert!(!retry.succeeded, "{retry:?}");
    // Unknown invoices are reported as absent, not as errors.
    assert!(seller.lookup_invoice(&[0x77; 32]).await.unwrap().is_none());
    seller.cancel_invoice(&[0x77; 32]).await.ok();
}

#[tokio::test]
#[ignore = "needs local LND nodes; see docs/TESTING.md"]
async fn lnd_connection_is_pinned_and_least_privilege() {
    // The seller's endpoint presented with the *buyer's* certificate pinned: refused.
    let wrong_cert = std::fs::read_to_string(env("EVRLIGHT_LND_BUYER_TLS_CERT")).unwrap();
    let mismatched = LndRest::new(&LndConfig {
        rest_url: env("EVRLIGHT_LND_SELLER_REST"),
        macaroon_hex: env("EVRLIGHT_LND_SELLER_MACAROON_HEX"),
        tls: LndTls::PinnedPem(wrong_cert),
    })
    .unwrap();
    let err = mismatched.info().await.unwrap_err();
    assert!(err.is_transient(), "{err}");
    assert!(err.to_string().contains("certificate"), "{err}");

    // A self-signed node is not trusted through public certificate authorities either.
    let public = LndRest::new(&LndConfig {
        rest_url: env("EVRLIGHT_LND_SELLER_REST"),
        macaroon_hex: env("EVRLIGHT_LND_SELLER_MACAROON_HEX"),
        tls: LndTls::PublicCa,
    })
    .unwrap();
    assert!(public.info().await.is_err());

    // The restricted macaroon cannot read wallet balances or send payments.
    let seller = lnd("SELLER");
    let balance = seller.test_call(false, "/v1/balance/blockchain", None, Duration::from_secs(10)).await;
    assert!(balance.unwrap_err().to_string().contains("permission denied"));
    let send = seller
        .test_call(true, "/v2/router/send", Some(json!({ "payment_request": "lnbcrt1", "timeout_seconds": 5 })), Duration::from_secs(10))
        .await;
    assert!(send.unwrap_err().to_string().contains("permission denied"));
    let new_address = seller.test_call(false, "/v1/newaddress", None, Duration::from_secs(10)).await;
    assert!(new_address.unwrap_err().to_string().contains("permission denied"));
}

// ------------------------------------------------- full local-network swap ---

struct Rig {
    rpc: RpcClient,
    chain: Arc<EvrmoreRpc>,
    seller_ln: Arc<LndRest>,
    seller: Arc<SellerEngine>,
    seller_store: Arc<Store>,
    buyer: Arc<BuyerEngine>,
    buyer_store: Arc<Store>,
    buyer_market: Arc<Marketplace>,
    relay: Arc<TestRelay>,
    dest: Address,
    miner: String,
    seller_identity: String,
}

impl Rig {
    async fn new() -> Rig {
        let rpc = RpcClient::new(&RpcConfig {
            url: env("EVRLIGHT_REGTEST_RPC_URL"),
            username: env("EVRLIGHT_REGTEST_RPC_USER"),
            password: env("EVRLIGHT_REGTEST_RPC_PASSWORD"),
        })
        .unwrap();
        let chain = Arc::new(EvrmoreRpc::new(rpc.clone()));
        assert_eq!(chain.chain_name().await.unwrap(), "regtest");
        let clock = Arc::new(SystemClock);
        let relay = TestRelay::start().await;

        let pool = |url: String| async move {
            let pool = RelayPool::new();
            pool.set_relays(&[url]).unwrap();
            for _ in 0..100 {
                if pool.connected_count() == 1 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            pool
        };

        // Seller: Evrmore Core wallet + real LND + Nostr marketplace.
        let seller_store = Arc::new(Store::open_in_memory().unwrap());
        let seller_seed = Arc::new(Seed::generate());
        let seller_market = Marketplace::new(NET, pool(relay.url.clone()).await, seller_store.clone(), seller_seed.clone(), clock.clone());
        let identity = Arc::new(LocalSigner::generate());
        let seller_identity = identity.public_key();
        seller_market.set_identity(Some(identity));
        seller_market.start();
        let seller_ln = Arc::new(lnd("SELLER"));
        let seller = Arc::new(SellerEngine::new(
            SellerConfig::new(NET),
            seller_store.clone(),
            chain.clone(),
            Arc::new(CoreWallet::new(rpc.clone(), NET)),
            seller_ln.clone(),
            seller_market.clone(),
            seller_seed,
            clock.clone(),
        ));
        seller_market.attach_seller(seller.clone());

        // Buyer: no node of its own beyond chain access; pays with a separate wallet.
        let buyer_store = Arc::new(Store::open_in_memory().unwrap());
        let buyer_seed = Arc::new(Seed::generate());
        let buyer_market = Marketplace::new(NET, pool(relay.url.clone()).await, buyer_store.clone(), buyer_seed.clone(), clock.clone());
        buyer_market.start();
        let buyer = Arc::new(BuyerEngine::new(BuyerConfig::new(NET), buyer_store.clone(), chain.clone(), buyer_market.clone(), buyer_seed, clock));
        buyer_market.attach_buyer(buyer.clone());

        let dest = Address::p2pkh_from_pubkey(&public_key_of(&SecretKey::from_slice(&random_bytes32()).unwrap()), NET);
        let miner = rpc.call("getnewaddress", json!([])).await.unwrap().as_str().unwrap().to_string();
        Rig { rpc, chain, seller_ln, seller, seller_store, buyer, buyer_store, buyer_market, relay, dest, miner, seller_identity }
    }

    async fn mine_evr(&self, blocks: u32) {
        self.rpc.call("generatetoaddress", json!([blocks, self.miner])).await.unwrap();
    }

    fn sale(&self) -> SellerSwap {
        self.seller_store.list::<SellerSwap>().unwrap().remove(0)
    }

    fn purchase(&self, id: &str) -> BuyerSwap {
        self.buyer_store.require(id).unwrap()
    }

    async fn asset_at(&self, address: &Address) -> f64 {
        let v = self.rpc.call("listassetbalancesbyaddress", json!([address.to_string()])).await.unwrap();
        v.get("EVRLTEST").and_then(Value::as_f64).unwrap_or(0.0)
    }

    /// Listing published, discovered over the relay, taken, invoice verified.
    async fn to_invoice(&self, quantity: f64) -> (Listing, BuyerSwap) {
        let listing = self
            .seller
            .create_listing(NewListing {
                asset_name: "EVRLTEST".into(),
                min_quantity: 1.0,
                max_quantity: 10.0,
                sats_per_unit: 250.0,
                evr_bundle_amount: 1.0,
                evr_bundle_price_sats: 1.0,
                reference_page_compatible: true,
                valid_for_secs: Some(3600),
                announce: false,
                seller_pubkey: self.seller_identity.clone(),
            })
            .await
            .unwrap();
        let mut found = None;
        for _ in 0..150 {
            found = self.buyer_market.offer_by_publisher(&listing.nostr_pubkey);
            if found.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let offer = found.expect("the buyer discovers the listing over the relay");
        assert_eq!(offer.availability, Availability::Open);
        let swap = self.buyer.start_purchase(offer.event.offer, &offer.event.publisher, quantity, &self.dest.to_string()).await.unwrap();
        for _ in 0..150 {
            if self.purchase(&swap.id).state == BuyerState::WaitingForPayment {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let swap = self.purchase(&swap.id);
        assert_eq!(swap.state, BuyerState::WaitingForPayment, "{:?}", swap.outcome);
        (listing, swap)
    }

    async fn seller_until(&self, wanted: SellerState) {
        for _ in 0..100 {
            self.seller.tick().await;
            if self.sale().state == wanted {
                return;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        let sale = self.sale();
        panic!("sale stuck in {:?}: {:?} / {:?}", sale.state, sale.last_problem, sale.outcome);
    }
}

#[tokio::test]
#[ignore = "needs local LND nodes and an Evrmore regtest node; see docs/TESTING.md"]
async fn full_swap_with_real_lnd_real_evrmore_node_and_a_relay() {
    let rig = Rig::new().await;
    let (_, swap) = rig.to_invoice(4.0).await;
    let invoice = swap.invoice.clone().unwrap();
    // 4 x 250 + 1 (bundle) + 1 (compatibility fee).
    assert_eq!(invoice.amount_sats, 1002);
    assert!(invoice.bolt11.starts_with("lnbcrt"));

    // The buyer pays with a separate Lightning wallet (the second LND node).
    let payment = pay_in_background(invoice.bolt11.clone());
    rig.seller_until(SellerState::WaitingForClaim).await;
    assert_eq!(rig.seller_ln.lookup_invoice(&swap.htlc.payment_hash).await.unwrap().unwrap().state, InvoiceState::Accepted);
    assert!(!payment.is_finished(), "the payment is held, not completed");

    rig.buyer.tick().await;
    assert_eq!(rig.purchase(&swap.id).state, BuyerState::DepositSeen);
    rig.mine_evr(1).await;
    rig.buyer.tick().await;
    assert_eq!(rig.purchase(&swap.id).state, BuyerState::Claiming, "{:?}", rig.purchase(&swap.id).last_problem);

    rig.seller_until(SellerState::Completed).await;
    let result = payment.await.unwrap();
    assert!(result.succeeded, "{result:?}");
    // The Lightning payment completed with the very secret the buyer revealed on Evrmore.
    let revealed = rig.sale().preimage.unwrap();
    assert_eq!(result.preimage, revealed);
    let bytes: [u8; 32] = hex::decode(&revealed).unwrap().try_into().unwrap();
    assert_eq!(payment_hash_of(&bytes), swap.htlc.payment_hash);

    rig.mine_evr(1).await;
    rig.buyer.tick().await;
    assert_eq!(rig.purchase(&swap.id).state, BuyerState::Completed);
    assert_eq!(rig.asset_at(&rig.dest).await, 4.0);
    assert!(rig.relay.stored().iter().any(|e| e["kind"] == 30042 && e["content"].as_str().unwrap().contains("buyer_invoice_settled")));
}

#[tokio::test]
#[ignore = "needs local LND nodes and an Evrmore regtest node; see docs/TESTING.md"]
async fn full_refund_with_real_lnd_and_real_evrmore_node() {
    let rig = Rig::new().await;
    let (_, swap) = rig.to_invoice(2.0).await;
    let payment = pay_in_background(swap.invoice.clone().unwrap().bolt11);
    rig.seller_until(SellerState::WaitingForClaim).await;
    rig.mine_evr(1).await;

    // The buyer walks away. Evrmore advances past the timelock and margin.
    let height = rig.chain.block_height().await.unwrap();
    rig.mine_evr(swap.htlc.timelock - height + 10).await;
    rig.seller_until(SellerState::RefundPending).await;
    // Still held: the refund has not confirmed.
    assert_eq!(rig.seller_ln.lookup_invoice(&swap.htlc.payment_hash).await.unwrap().unwrap().state, InvoiceState::Accepted);
    rig.mine_evr(1).await;
    rig.seller_until(SellerState::Refunded).await;
    assert_eq!(rig.seller_ln.lookup_invoice(&swap.htlc.payment_hash).await.unwrap().unwrap().state, InvoiceState::Canceled);

    // The buyer's wallet gets its money back.
    let result = payment.await.unwrap();
    assert!(!result.succeeded, "{result:?}");
    assert_eq!(rig.asset_at(&rig.dest).await, 0.0);
}

#[tokio::test]
#[ignore = "needs local LND nodes and an Evrmore regtest node; see docs/TESTING.md"]
async fn unpaid_invoice_on_real_lnd_is_cancelled_and_cannot_be_paid_late() {
    let rig = Rig::new().await;
    let (_, swap) = rig.to_invoice(1.0).await;
    // Shorten the wait by cancelling through the same path the timeout uses:
    // a sale whose invoice is cancelled on the node ends as Cancelled.
    rig.seller_ln.cancel_invoice(&swap.htlc.payment_hash).await.unwrap();
    rig.seller_until(SellerState::Cancelled).await;
    let late = pay_in_background(swap.invoice.unwrap().bolt11).await.unwrap();
    assert!(!late.succeeded, "{late:?}");
    // Nothing was deposited.
    assert!(rig.sale().funding.is_none());
}

/// The other half of a manual end-to-end check of the *desktop application*:
/// with the app running as a seller on the local networks and a listing for
/// `EVRLTEST` published to the relay at `EVRLIGHT_APP_RELAY`, this plays the
/// buyer. Everything on the seller's side (listing, invoice, deposit,
/// settlement) is done by the real application.
#[tokio::test]
#[ignore = "needs the desktop app running as a seller on local networks; see docs/TESTING.md"]
async fn headless_buyer_buys_from_a_running_desktop_app() {
    let relay_url = env("EVRLIGHT_APP_RELAY");
    let rpc = RpcClient::new(&RpcConfig {
        url: env("EVRLIGHT_REGTEST_RPC_URL"),
        username: env("EVRLIGHT_REGTEST_RPC_USER"),
        password: env("EVRLIGHT_REGTEST_RPC_PASSWORD"),
    })
    .unwrap()
    .for_network(NET);
    let chain = Arc::new(EvrmoreRpc::new(rpc.clone()));
    let clock = Arc::new(SystemClock);
    let store = Arc::new(Store::open_in_memory().unwrap());
    let seed = Arc::new(Seed::generate());
    let pool = RelayPool::new();
    pool.set_relays(&[relay_url]).unwrap();
    let market = Marketplace::new(NET, pool, store.clone(), seed.clone(), clock.clone());
    market.start();
    let buyer = Arc::new(BuyerEngine::new(BuyerConfig::new(NET), store.clone(), chain.clone(), market.clone(), seed, clock));
    market.attach_buyer(buyer.clone());

    // Find the application's listing.
    let mut offer = None;
    for _ in 0..200 {
        offer = market.offers().into_iter().find(|o| o.event.offer.asset_name == "EVRLTEST" && o.availability == Availability::Open);
        if offer.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let offer = offer.expect("an open EVRLTEST listing from the desktop app is on the relay");
    println!("found listing {} from {} ({:?})", offer.event.offer.offer_id, offer.event.publisher, offer.seller_link);
    assert_eq!(offer.event.client.as_deref(), Some("evrlight-desktop"));

    let dest = Address::p2pkh_from_pubkey(&public_key_of(&SecretKey::from_slice(&random_bytes32()).unwrap()), NET);
    let quantity = offer.event.offer.asset_min_amount;
    let swap = buyer.start_purchase(offer.event.offer.clone(), &offer.event.publisher, quantity, &dest.to_string()).await.unwrap();
    let load = |id: &str| -> BuyerSwap { store.require(id).unwrap() };
    for _ in 0..300 {
        if load(&swap.id).state != BuyerState::ContactingSeller {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let swap = load(&swap.id);
    assert_eq!(swap.state, BuyerState::WaitingForPayment, "{:?}", swap.outcome);
    let invoice = swap.invoice.clone().unwrap();
    println!("invoice for {} sats received from the app", invoice.amount_sats);

    let payment = pay_in_background(invoice.bolt11);
    let miner = rpc.call("getnewaddress", json!([])).await.unwrap().as_str().unwrap().to_string();
    // The app checks its swaps every few seconds; keep the chain moving meanwhile.
    for round in 0..90 {
        buyer.tick().await;
        let state = load(&swap.id).state;
        if state == BuyerState::Completed {
            break;
        }
        if matches!(state, BuyerState::DepositSeen | BuyerState::Claiming) {
            rpc.call("generatetoaddress", json!([1, miner])).await.unwrap();
        }
        if round % 5 == 0 {
            println!("buyer state: {state:?}");
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    let done = load(&swap.id);
    assert_eq!(done.state, BuyerState::Completed, "{:?} / {:?}", done.last_problem, done.attention);
    let result = tokio::time::timeout(Duration::from_secs(60), payment).await.expect("the app settles the invoice").unwrap();
    assert!(result.succeeded, "{result:?}");
    let balance = rpc.call("listassetbalancesbyaddress", json!([dest.to_string()])).await.unwrap();
    assert_eq!(balance.get("EVRLTEST").and_then(Value::as_f64), Some(quantity));
    println!("purchase completed; the app's seller side was paid {} sats", done.price.total_sats);
}

/// The scenario the deposit safety margin exists for, on real nodes: after the
/// asset is deposited, Bitcoin blocks arrive until LND gives up on the held
/// payment. Checks that LND holds for as long as `SellerConfig` assumes
/// (`ln_expiry_reserve_blocks`), that the seller is told, and that the asset
/// is still recovered at the deadline.
///
/// Needs the test bed on Bitcoin Core (the test mines Bitcoin blocks through
/// `EVRLIGHT_BITCOIND_RPC_*`, written by `lightning-regtest.sh`).
#[tokio::test]
#[ignore = "needs local LND nodes on Bitcoin Core and an Evrmore regtest node; see docs/TESTING.md"]
async fn held_payment_times_out_on_the_bitcoin_clock() {
    let bitcoind = RpcClient::new(&RpcConfig {
        url: env("EVRLIGHT_BITCOIND_RPC_URL"),
        username: env("EVRLIGHT_BITCOIND_RPC_USER"),
        password: env("EVRLIGHT_BITCOIND_RPC_PASSWORD"),
    })
    .unwrap();
    let btc_addr = bitcoind.call("getnewaddress", json!([])).await.unwrap().as_str().unwrap().to_string();

    let rig = Rig::new().await;
    let (_, swap) = rig.to_invoice(1.0).await;
    let payment = pay_in_background(swap.invoice.clone().unwrap().bolt11);
    rig.seller_until(SellerState::WaitingForClaim).await;
    let hash = swap.htlc.payment_hash;

    let held = rig.seller_ln.lookup_invoice(&hash).await.unwrap().unwrap();
    let expiry = held.htlc_expiry_height.unwrap();
    let start = rig.seller_ln.info().await.unwrap().block_height;
    let config = SellerConfig::new(NET);
    println!("held payment: timeout height {expiry}, node height {start}, {} blocks of hold", expiry - start);
    assert!(expiry - start >= config.invoice_cltv_blocks, "LND honours the requested hold length");

    // Bitcoin runs ahead while Evrmore stands still.
    let mut remaining_when_released = None;
    for _ in 0..(expiry - start + 2) {
        bitcoind.call("generatetoaddress", json!([1, btc_addr])).await.unwrap();
        // Let both nodes process the block.
        let mut height = 0;
        for _ in 0..50 {
            height = rig.seller_ln.info().await.unwrap().block_height;
            if height > start && rig.seller_ln.info().await.unwrap().synced_to_chain {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        tokio::time::sleep(Duration::from_millis(400)).await;
        let height = rig.seller_ln.info().await.unwrap().block_height.max(height);
        let state = rig.seller_ln.lookup_invoice(&hash).await.unwrap().unwrap().state;
        let remaining = expiry.saturating_sub(height);
        if state == InvoiceState::Canceled {
            remaining_when_released = Some(remaining);
            break;
        }
        assert_eq!(state, InvoiceState::Accepted);
        // While more than the reserve remains, the payment must still be held:
        // this is the assumption the deposit check is built on.
        if remaining > config.ln_expiry_reserve_blocks {
            continue;
        }
    }
    let remaining = remaining_when_released.expect("LND releases a held payment before its timeout");
    println!("LND released the held payment with {remaining} blocks left before its timeout");
    assert!(
        remaining <= config.ln_expiry_reserve_blocks,
        "LND gave up with {remaining} blocks left, earlier than the {} the seller's margin assumes",
        config.ln_expiry_reserve_blocks
    );

    // The payer has their money back; the asset is still locked for the buyer.
    let result = payment.await.unwrap();
    assert!(!result.succeeded, "{result:?}");
    rig.seller.tick().await;
    let sale = rig.sale();
    assert_eq!(sale.state, SellerState::WaitingForClaim);
    assert!(sale.attention.as_deref().unwrap_or("").contains("no longer being held"), "{:?}", sale.attention);

    // The buyer does not claim; the asset comes back at the deadline.
    rig.mine_evr(1).await;
    let height = rig.chain.block_height().await.unwrap();
    rig.mine_evr(swap.htlc.timelock - height + 10).await;
    rig.seller_until(SellerState::RefundPending).await;
    rig.mine_evr(1).await;
    rig.seller_until(SellerState::Refunded).await;
}

/// The built-in node's money path, end to end with real software: its wallet
/// is funded, it opens a channel and hands part of it to the peer, it is paid
/// through that channel with a hold invoice, and a peer opens a channel to it.
///
/// Starts a third LND (the pinned binary, `EVRLIGHT_LND_BINARY`) against the
/// bed's Bitcoin Core; needs the Bitcoin Core bed.
#[tokio::test]
#[ignore = "needs local LND nodes on Bitcoin Core; see docs/TESTING.md"]
async fn built_in_node_is_funded_gets_channels_and_is_paid() {
    use evrlight_core::ln::managed::{
        pick_port, BitcoinChain, ChainBackend, ChannelState, ManagedConfig, ManagedNode, PaymentState, PeerAddress, WalletState, WalletTxKind,
    };

    let bitcoind = RpcClient::new(&RpcConfig {
        url: env("EVRLIGHT_BITCOIND_RPC_URL"),
        username: env("EVRLIGHT_BITCOIND_RPC_USER"),
        password: env("EVRLIGHT_BITCOIND_RPC_PASSWORD"),
    })
    .unwrap();
    let miner_addr = bitcoind.call("getnewaddress", json!([])).await.unwrap().as_str().unwrap().to_string();
    let mine = |n: u32| {
        let (bitcoind, miner_addr) = (bitcoind.clone(), miner_addr.clone());
        async move {
            bitcoind.call("generatetoaddress", json!([n, miner_addr])).await.unwrap();
        }
    };

    let dir = tempfile::tempdir().unwrap();
    let p2p_port = pick_port(9845);
    let node = ManagedNode::spawn(ManagedConfig {
        chain: BitcoinChain::Regtest,
        binary: env("EVRLIGHT_LND_BINARY").into(),
        dir: dir.path().join("lnd"),
        rpc_port: pick_port(10119),
        rest_port: pick_port(8191),
        p2p_port: Some(p2p_port),
        backend: ChainBackend::Bitcoind {
            rpc_host: env("EVRLIGHT_MANAGED_BITCOIND_RPCHOST"),
            rpc_user: env("EVRLIGHT_MANAGED_BITCOIND_RPCUSER"),
            rpc_pass: env("EVRLIGHT_MANAGED_BITCOIND_RPCPASS"),
            zmq_block: env("EVRLIGHT_MANAGED_BITCOIND_ZMQBLOCK"),
            zmq_tx: env("EVRLIGHT_MANAGED_BITCOIND_ZMQTX"),
        },
    })
    .unwrap();
    node.wait_for(&[WalletState::NoWallet], Duration::from_secs(60)).await.unwrap();
    let words = node.generate_seed().await.unwrap();
    node.init_wallet("a-test-wallet-password", &words).await.unwrap();
    node.wait_for(&[WalletState::Active], Duration::from_secs(120)).await.unwrap();
    let me = node.pubkey().await.unwrap();
    assert_eq!(me.len(), 66);

    // --- An empty wallet, and an address to fund it.
    let empty = node.wallet_balance().await.unwrap();
    assert_eq!((empty.confirmed_sats, empty.unconfirmed_sats), (0, 0));
    assert!(node.channels().await.unwrap().is_empty());
    let address = node.funding_address().await.unwrap();
    assert!(address.starts_with("bcrt1q"), "{address}");
    assert_eq!(node.funding_address().await.unwrap(), address, "the same address until it is used");

    bitcoind.call("sendtoaddress", json!([address, 0.01])).await.unwrap();
    let mut seen_unconfirmed = false;
    for _ in 0..100 {
        if node.wallet_balance().await.unwrap().unconfirmed_sats == 1_000_000 {
            seen_unconfirmed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert!(seen_unconfirmed, "an incoming payment is shown before it confirms");
    mine(3).await;
    for _ in 0..150 {
        if node.wallet_balance().await.unwrap().confirmed_sats == 1_000_000 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert_eq!(node.wallet_balance().await.unwrap(), evrlight_core::ln::managed::WalletBalance { confirmed_sats: 1_000_000, unconfirmed_sats: 0 });
    assert_ne!(node.funding_address().await.unwrap(), address, "a used address is not offered again");

    // --- Connect to the other node (this one accepts no inbound connections).
    let buyer = lnd("BUYER");
    let buyer_pub = buyer.info().await.unwrap().pubkey;
    let peer = PeerAddress { pubkey: buyer_pub.clone(), host: Some(env("EVRLIGHT_LND_BUYER_P2P")) };
    // Channels need a connected peer, and more money than the wallet has is refused in words.
    assert!(node.open_channel(&buyer_pub, 300_000, 100_000).await.is_err(), "not connected yet");
    assert_eq!(node.connect_gossip_seeds().await.unwrap(), 0, "a private chain has no seeds");
    // Another node on this computer can connect *to* it, on its local-only peer port.
    let inbound = json!({ "addr": { "pubkey": me, "host": format!("127.0.0.1:{p2p_port}") }, "perm": false, "timeout": "15" });
    buyer.test_call(true, "/v1/peers", Some(inbound), Duration::from_secs(30)).await.expect("the local peer port accepts a connection");
    assert!(node.connected_peers().await.unwrap().contains(&buyer_pub));
    node.connect_peer(&peer).await.unwrap(); // already connected is not an error
    assert!(node.connected_peers().await.unwrap().contains(&buyer_pub));
    let too_much = node.open_channel(&buyer_pub, 2_000_000, 0).await.unwrap_err().to_string();
    assert!(too_much.contains("1000000 confirmed sats"), "{too_much}");

    // --- Open a channel, handing 100,000 sats to the peer.
    let point = node.open_channel(&buyer_pub, 300_000, 100_000).await.unwrap();
    assert!(point.len() > 64 && point.ends_with(":0") || point.ends_with(":1"), "{point}");
    let opening = node.channels().await.unwrap();
    assert_eq!(opening.len(), 1);
    assert_eq!(opening[0].state, ChannelState::Opening);
    assert_eq!(opening[0].channel_point, point);
    assert_eq!((opening[0].can_send_sats, opening[0].can_receive_sats), (0, 0), "nothing moves through an unconfirmed channel");
    assert!(opening[0].opened_by_us && opening[0].announced);
    mine(6).await;
    let mut active = None;
    for _ in 0..200 {
        let channels = node.channels().await.unwrap();
        if channels.len() == 1 && channels[0].state == ChannelState::Active {
            active = Some(channels[0].clone());
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    let active = active.expect("the channel became active after six confirmations");
    println!("channel after opening: {active:?}");
    assert_eq!(active.capacity_sats, 300_000);
    assert_eq!(active.peer_pubkey, buyer_pub);
    // What was handed over is what can be received, less the peer's reserve (1%).
    assert_eq!(active.can_receive_sats, 100_000 - 3_000);
    assert!(active.can_send_sats > 180_000 && active.can_send_sats < 200_000, "{}", active.can_send_sats);
    // The wallet paid for the channel and its fee, and nothing else.
    let after = node.wallet_balance().await.unwrap();
    let spent = 1_000_000 - (after.confirmed_sats + after.unconfirmed_sats);
    assert!((300_000..302_000).contains(&spent), "spent {spent}");
    // Both transactions are listed, with their ids and the wallet's own addresses.
    let txs = node.transactions().await.unwrap();
    println!("wallet transactions: {txs:?}");
    assert_eq!(txs.len(), 2);
    let open = txs.iter().find(|t| t.kind == WalletTxKind::ChannelOpen).expect("the channel opening is labelled as such");
    assert_eq!(Some(open.txid.as_str()), active.channel_point.split(':').next());
    assert_eq!(open.amount_sats, -(spent as i64));
    assert!(open.fee_sats > 0 && open.fee_sats < 2_000 && open.confirmations >= 3, "{open:?}");
    assert!(open.outputs.iter().any(|o| !o.ours && o.amount_sats == 300_000), "the channel itself: {open:?}");
    assert!(open.outputs.iter().any(|o| o.ours && o.amount_sats == after.confirmed_sats + after.unconfirmed_sats), "the change: {open:?}");
    let deposit = txs.iter().find(|t| t.kind == WalletTxKind::Received).expect("the deposit");
    assert_eq!((deposit.amount_sats, deposit.fee_sats), (1_000_000, 0));
    assert!(deposit.outputs.iter().any(|o| o.ours && o.address == address && o.amount_sats == 1_000_000), "{deposit:?}");

    // --- The swap engine's restricted credential sees that capacity and gets paid.
    let engine = LndRest::new(&node.connection(&node.bake_engine_macaroon().await.unwrap()).unwrap()).unwrap();
    assert_eq!(engine.receivable_sats().await.unwrap(), Some(100_000));
    let preimage = random_bytes32();
    let hash = payment_hash_of(&preimage);
    let bolt11 = engine
        .add_hold_invoice(&HoldInvoiceRequest { payment_hash: hash, amount_sats: 50_000, memo: "built-in node".into(), expiry_secs: 600, cltv_expiry_blocks: 60 })
        .await
        .unwrap();
    // The payer's node needs a moment after the channel activates before it
    // will route through it (LND reports "channel link not found" until
    // then), so an early "no route" is retried, as a wallet user would.
    let mut payment = pay_in_background(bolt11.clone());
    let mut held = false;
    let mut attempts = 1;
    for _ in 0..300 {
        if engine.lookup_invoice(&hash).await.unwrap().map(|s| s.state) == Some(InvoiceState::Accepted) {
            held = true;
            break;
        }
        if payment.is_finished() {
            let failed = payment.await.unwrap();
            assert!(failed.detail.contains("NO_ROUTE") && attempts < 15, "the payment never arrived: {}", failed.detail);
            tokio::time::sleep(Duration::from_secs(1)).await;
            attempts += 1;
            payment = pay_in_background(bolt11.clone());
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    println!("payment was held on attempt {attempts}");
    assert!(held, "the payment never arrived");
    engine.settle_invoice(&preimage).await.unwrap();
    let paid = payment.await.unwrap();
    assert!(paid.succeeded, "{}", paid.detail);
    assert_eq!(paid.preimage, hex::encode(preimage));
    wait_for_state(&engine, &hash, InvoiceState::Settled).await;
    let after_payment = node.channels().await.unwrap();
    assert_eq!(after_payment[0].can_receive_sats, 100_000 - 3_000 - 50_000);
    // The restricted credential still cannot do what only the setup screens may.
    for (post, path) in [(false, "/v1/newaddress"), (false, "/v1/balance/blockchain"), (false, "/v1/peers")] {
        assert!(engine.test_call(post, path, None, Duration::from_secs(10)).await.is_err(), "{path} must be refused");
    }
    let open_attempt = json!({ "node_pubkey": "", "local_funding_amount": "20000" });
    assert!(engine.test_call(true, "/v1/channels", Some(open_attempt), Duration::from_secs(10)).await.is_err());

    // --- The other way round: the peer opens a channel to this node.
    use base64::Engine as _;
    let me_b64 = base64::engine::general_purpose::STANDARD.encode(hex::decode(&me).unwrap());
    buyer
        .test_call(true, "/v1/channels", Some(json!({ "node_pubkey": me_b64, "local_funding_amount": "200000" })), Duration::from_secs(30))
        .await
        .unwrap();
    mine(6).await;
    let mut inbound = None;
    for _ in 0..200 {
        let channels = node.channels().await.unwrap();
        if let Some(c) = channels.iter().find(|c| !c.opened_by_us && c.state == ChannelState::Active) {
            inbound = Some(c.clone());
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    let inbound = inbound.expect("a channel opened by the peer shows up as active");
    println!("channel opened by the peer: {inbound:?}");
    assert_eq!(inbound.capacity_sats, 200_000);
    assert_eq!(inbound.can_send_sats, 0);
    assert!(inbound.can_receive_sats > 180_000, "{}", inbound.can_receive_sats);

    // --- Paying from the built-in node, as a buyer's copy would.
    let mut balance_before = 0;
    for c in node.channels().await.unwrap() {
        balance_before += c.can_send_sats;
    }
    assert!(balance_before > 100_000, "{balance_before}");
    // The figures shown are what LND will really route, to within a few
    // satoshis: not the larger balance-minus-reserve. First for the channel
    // this node opened...
    let channels = node.channels().await.unwrap();
    let ours = channels.iter().find(|c| c.opened_by_us).expect("the channel this node opened");
    println!("our channel can send {} sats", ours.can_send_sats);
    assert!(node.route_to(&buyer_pub, ours.can_send_sats, 0).await.unwrap().found, "LND refuses what was shown as sendable");
    let over = node.route_to(&buyer_pub, ours.can_send_sats + 5, 0).await.unwrap();
    assert!(!over.found && over.short_of_funds, "LND would send more than was shown: {over:?}");
    // ...and, asked from the other side, for the channel the peer opened to it.
    let theirs = channels.iter().find(|c| !c.opened_by_us).expect("the channel the peer opened");
    println!("the peer's channel can deliver {} sats", theirs.can_receive_sats);
    let ask = |amount: u64| {
        let (path, buyer) = (format!("/v1/graph/routes/{me}/{amount}"), &buyer);
        async move { buyer.test_call(false, &path, None, Duration::from_secs(20)).await }
    };
    // (The peer needs a while after its channel activates before it will
    // route over it. Until then it only offers the other channel between the
    // two nodes, which holds far less than the amount asked for here.)
    let (other, mut waited) = (ours.can_receive_sats + 10_000, 0);
    assert!(other < theirs.can_receive_sats);
    while ask(other).await.is_err() {
        waited += 1;
        assert!(waited < 180, "the peer never started routing over the channel it opened");
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    println!("the peer routed over its new channel after {waited} tries");
    let (mut most, mut refused) = (other, theirs.capacity_sats + 1);
    while refused - most > 1 {
        let middle = (most + refused) / 2;
        match ask(middle).await {
            Ok(_) => most = middle,
            Err(_) => refused = middle,
        }
    }
    let why = ask(refused).await.expect_err("refused above").to_string();
    println!("the peer will route at most {most} sats to this node ({why} above that)");
    assert!(theirs.can_receive_sats <= most, "shown as receivable: {}, but the peer will only send {most}", theirs.can_receive_sats);
    assert!(most - theirs.can_receive_sats < 3_000, "receivable is understated: shown {}, possible {most}", theirs.can_receive_sats);
    // An ordinary invoice from the other node: paid and settled at once.
    let plain = buyer.test_call(true, "/v1/invoices", Some(json!({ "value": "7000", "memo": "plain" })), Duration::from_secs(20)).await.unwrap();
    let plain_hash = hex::encode(base64::engine::general_purpose::STANDARD.decode(plain["r_hash"].as_str().unwrap()).unwrap());
    let paid = node.pay_invoice(plain["payment_request"].as_str().unwrap(), 20).await.unwrap();
    assert_eq!((paid.state, paid.amount_sats, paid.fee_sats), (PaymentState::Succeeded, 7000, 0), "{paid:?}");
    assert_eq!(node.payment(&plain_hash).await.unwrap().unwrap().state, PaymentState::Succeeded);
    // Paying it again is refused in plain words, and nothing more leaves.
    let again = node.pay_invoice(plain["payment_request"].as_str().unwrap(), 20).await.unwrap_err().to_string();
    assert!(again.contains("already been paid"), "{again}");
    assert_eq!(node.payment(&"00".repeat(32)).await.unwrap(), None);

    // A hold invoice on the bed's "seller" node, two hops away (this node ->
    // buyer -> seller), which is what paying for a purchase is like: the
    // payment leaves and then stays in flight until the receiver settles.
    let seller = lnd("SELLER");
    let hold_preimage = random_bytes32();
    let hold_hash = payment_hash_of(&hold_preimage);
    let hold = seller
        .add_hold_invoice(&HoldInvoiceRequest { payment_hash: hold_hash, amount_sats: 20_000, memo: "held".into(), expiry_secs: 600, cltv_expiry_blocks: 60 })
        .await
        .unwrap();
    let mut flying = None;
    for attempt in 1..=150 {
        // The route crosses a channel this node only learns of by gossip,
        // which LND passes on in batches up to 90 seconds apart. On a bed
        // started moments ago that channel has only just been announced.
        match node.pay_invoice(&hold, 400).await {
            Ok(info) if info.state == PaymentState::InFlight => {
                println!("routed payment left on attempt {attempt}");
                flying = Some(info);
                break;
            }
            Ok(info) => assert!(info.failure.as_deref().unwrap_or_default().contains("no route"), "{info:?}"),
            Err(e) => assert!(e.to_string().contains("already on its way"), "{e}"),
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    let flying = flying.expect("the payment found a route through the other node");
    assert_eq!(flying.amount_sats, 20_000);
    wait_for_state(&seller, &hold_hash, InvoiceState::Accepted).await;
    assert_eq!(node.payment(&hex::encode(hold_hash)).await.unwrap().unwrap().state, PaymentState::InFlight, "held, not settled");
    seller.settle_invoice(&hold_preimage).await.unwrap();
    let mut settled = None;
    for _ in 0..100 {
        let p = node.payment(&hex::encode(hold_hash)).await.unwrap().unwrap();
        if p.state == PaymentState::Succeeded {
            settled = Some(p);
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let settled = settled.expect("the payment settled once the receiver released it");
    assert!(settled.fee_sats <= 400, "{settled:?}");

    // --- What the node can say about reaching a payee without sending anything.
    let seller_pub = seller.info().await.unwrap().pubkey;
    let direct = node.route_to(&buyer_pub, 1_000, 10).await.unwrap();
    assert_eq!((direct.found, direct.hops), (true, 1), "a channel straight to the peer");
    let routed = node.route_to(&seller_pub, 1_000, 10).await.unwrap();
    assert_eq!((routed.found, routed.hops), (true, 2), "through the peer to the node behind it");
    // More than its channels hold, and a node nobody has heard of: no path, said as such.
    assert!(!node.route_to(&buyer_pub, 5_000_000, 100).await.unwrap().found);
    let stranger = "0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";
    assert!(!node.route_to(stranger, 1_000, 10).await.unwrap().found);
    assert!(node.route_to("not-a-key", 1_000, 10).await.is_err());

    // And one the receiver cancels: the money comes back and the failure is explained.
    let cancel_hash = payment_hash_of(&random_bytes32());
    let cancelled = seller
        .add_hold_invoice(&HoldInvoiceRequest { payment_hash: cancel_hash, amount_sats: 15_000, memo: "cancelled".into(), expiry_secs: 600, cltv_expiry_blocks: 60 })
        .await
        .unwrap();
    assert_eq!(node.pay_invoice(&cancelled, 300).await.unwrap().state, PaymentState::InFlight);
    wait_for_state(&seller, &cancel_hash, InvoiceState::Accepted).await;
    seller.cancel_invoice(&cancel_hash).await.unwrap();
    let mut returned = None;
    for _ in 0..100 {
        let p = node.payment(&hex::encode(cancel_hash)).await.unwrap().unwrap();
        if p.state == PaymentState::Failed {
            returned = Some(p);
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert!(returned.expect("a cancelled payment is reported as failed").failure.unwrap().contains("expired or been cancelled"));
    let mut balance_after = 0;
    for c in node.channels().await.unwrap() {
        balance_after += c.can_send_sats;
    }
    let spent = balance_before - balance_after;
    assert!((27_000..=27_400).contains(&spent), "7,000 + 20,000 + fees left this node, and the cancelled 15,000 came back: {spent}");

    // On a private test chain no node advertises a public address, so nothing is suggested.
    assert!(node.suggest_peers(&me, now(), 8).await.unwrap().is_empty());

    node.stop().await;
}
