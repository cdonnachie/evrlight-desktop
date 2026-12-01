//! End-to-end swap scenarios against the mock chain, mock Lightning node and
//! in-memory message queue. These exercise the real buyer and seller engines
//! and real transaction construction and signing; only the networks are fake.

use std::sync::Arc;

use bitcoin::secp256k1::SecretKey;

use crate::buyer::{BuyerConfig, BuyerEngine, BuyerState, BuyerSwap};
use crate::clock::{Clock, ManualClock};
use crate::evr::chain::ChainSource;
use crate::evr::tx::{self, FundingRequest};
use crate::evr::wallet::SellerWallet;
use crate::evr::{Address, COIN};
use crate::keys::Seed;
use crate::ln::invoice::make_test_invoice;
use crate::ln::InvoiceState;
use crate::mock::{Envelope, MockChain, MockLightning, MockTransport, MockWallet};
use crate::network::Network;
use crate::protocol::messages::Reply;
use crate::seller::{
    Listing, ListingStatus, NewListing, SellerConfig, SellerEngine, SellerState, SellerSwap, SellingLimit, StatusNote,
};
use crate::store::Store;

const NET: Network = Network::Testnet;
const START_HEIGHT: u32 = 1_000_000;
const START_TIME: u64 = 1_795_000_000;
const SELLER_SEED: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const BUYER_SEED: &str = "2222222222222222222222222222222222222222222222222222222222222222";
const SELLER_ID: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

struct World {
    clock: ManualClock,
    chain: Arc<MockChain>,
    ln: Arc<MockLightning>,
    transport: Arc<MockTransport>,
    seller_store: Arc<Store>,
    buyer_store: Arc<Store>,
    wallet: Arc<MockWallet>,
    seller: SellerEngine,
    buyer: BuyerEngine,
    dest: Address,
}

fn key(byte: u8) -> SecretKey {
    SecretKey::from_slice(&[byte; 32]).unwrap()
}

impl World {
    fn new() -> World {
        let clock = ManualClock::new(START_TIME);
        let chain = Arc::new(MockChain::new(NET, START_HEIGHT));
        let ln = Arc::new(MockLightning::new(NET, Arc::new(clock.clone())));
        let transport = Arc::new(MockTransport::default());
        let wallet = Arc::new(MockWallet::new(chain.clone(), key(0x51), NET));
        for _ in 0..3 {
            chain.fund_evr(&wallet.address(), 10 * COIN);
        }
        chain.fund_asset(&wallet.address(), "TICKET", 100 * COIN, 0);
        chain.mine(1);
        let seller_store = Arc::new(Store::open_in_memory().unwrap());
        let buyer_store = Arc::new(Store::open_in_memory().unwrap());
        let dest = Address::p2pkh_from_pubkey(&crate::keys::public_key_of(&key(0x61)), NET);
        let seller = Self::make_seller(&clock, &chain, &ln, &transport, &wallet, &seller_store, SELLER_SEED);
        let buyer = Self::make_buyer(&clock, &chain, &transport, &buyer_store, BUYER_SEED);
        World { clock, chain, ln, transport, seller_store, buyer_store, wallet, seller, buyer, dest }
    }

    fn make_seller(
        clock: &ManualClock,
        chain: &Arc<MockChain>,
        ln: &Arc<MockLightning>,
        transport: &Arc<MockTransport>,
        wallet: &Arc<MockWallet>,
        store: &Arc<Store>,
        seed: &str,
    ) -> SellerEngine {
        SellerEngine::new(
            SellerConfig::new(NET),
            store.clone(),
            chain.clone(),
            wallet.clone(),
            ln.clone(),
            transport.clone(),
            Arc::new(Seed::from_hex(seed).unwrap()),
            Arc::new(clock.clone()),
        )
    }

    fn make_buyer(clock: &ManualClock, chain: &Arc<MockChain>, transport: &Arc<MockTransport>, store: &Arc<Store>, seed: &str) -> BuyerEngine {
        BuyerEngine::new(
            BuyerConfig::new(NET),
            store.clone(),
            chain.clone(),
            transport.clone(),
            Arc::new(Seed::from_hex(seed).unwrap()),
            Arc::new(clock.clone()),
        )
    }

    /// Throw away both engines and build new ones over the same stores, as a
    /// process restart would.
    fn restart(&mut self) {
        self.seller = Self::make_seller(&self.clock, &self.chain, &self.ln, &self.transport, &self.wallet, &self.seller_store, SELLER_SEED);
        self.buyer = Self::make_buyer(&self.clock, &self.chain, &self.transport, &self.buyer_store, BUYER_SEED);
    }

    fn new_listing() -> NewListing {
        NewListing {
            asset_name: "TICKET".into(),
            min_quantity: 1.0,
            max_quantity: 10.0,
            sats_per_unit: 1000.0,
            evr_bundle_amount: 1.0,
            evr_bundle_price_sats: 1.0,
            reference_page_compatible: true,
            valid_for_secs: None,
            announce: false,
            seller_pubkey: SELLER_ID.into(),
        }
    }

    async fn list(&self) -> Listing {
        self.seller.create_listing(Self::new_listing()).await.unwrap()
    }

    async fn buy(&self, listing: &Listing, quantity: f64) -> BuyerSwap {
        let offer = self.transport.latest_offer().expect("an offer was published");
        self.buyer.start_purchase(offer, &listing.nostr_pubkey, quantity, &self.dest.to_string()).await.unwrap()
    }

    async fn deliver(&self, envelope: Envelope) {
        match envelope {
            Envelope::Accept { listing_pubkey, buyer_pubkey, message } => {
                let listings: Vec<Listing> = self.seller_store.find_by_index(&listing_pubkey).unwrap();
                if let Some(listing) = listings.first() {
                    let _ = self.seller.handle_accept(&listing.id, &buyer_pubkey, message).await;
                }
            }
            Envelope::Reply { buyer_pubkey, reply } => {
                let swaps: Vec<BuyerSwap> = self.buyer_store.list().unwrap();
                if let Some(swap) = swaps.iter().find(|s| s.nostr_pubkey == buyer_pubkey) {
                    let _ = self.buyer.handle_reply(&swap.id, reply).await;
                }
            }
        }
    }

    /// Deliver queued messages until none are left.
    async fn pump(&self) {
        loop {
            let batch = self.transport.take_all();
            if batch.is_empty() {
                break;
            }
            for e in batch {
                self.deliver(e).await;
            }
        }
    }

    fn buyer_swap(&self, id: &str) -> BuyerSwap {
        self.buyer_store.require(id).unwrap()
    }

    fn seller_swap(&self) -> SellerSwap {
        self.seller_store.list::<SellerSwap>().unwrap().into_iter().next().expect("a seller swap exists")
    }

    fn listing(&self, id: &str) -> Listing {
        self.seller_store.require(id).unwrap()
    }

    /// Run a purchase up to the point where the buyer is looking at a verified invoice.
    async fn to_invoice(&self, quantity: f64) -> (Listing, BuyerSwap) {
        let listing = self.list().await;
        let swap = self.buy(&listing, quantity).await;
        self.pump().await;
        let swap = self.buyer_swap(&swap.id);
        assert_eq!(swap.state, BuyerState::WaitingForPayment, "{:?}", swap.outcome);
        (listing, swap)
    }

    /// ...and on to the point where the seller's deposit is in the mempool.
    async fn to_deposit(&self, quantity: f64) -> (Listing, BuyerSwap) {
        let (listing, swap) = self.to_invoice(quantity).await;
        assert!(self.ln.pay_in_full(&swap.htlc.payment_hash));
        self.seller.tick().await;
        assert_eq!(self.seller_swap().state, SellerState::WaitingForClaim, "{:?}", self.seller_swap().outcome);
        (listing, swap)
    }

    fn history(&self, store: &Store, id: &str) -> String {
        store.history(id).unwrap().into_iter().map(|h| h.message).collect::<Vec<_>>().join("\n")
    }
}

// ------------------------------------------------------------ success ---

#[tokio::test]
async fn successful_purchase_and_sale() {
    let w = World::new();
    let listing = w.list().await;
    assert_eq!(listing.status, ListingStatus::Active);
    let offer = w.transport.latest_offer().unwrap();
    // 3 tickets at 1000 sats + 1 sat for the EVR bundle + 1 sat compatibility fee.
    assert_eq!(offer.price(3.0).unwrap().total_sats, 3002);

    let swap = w.buy(&listing, 3.0).await;
    assert_eq!(swap.state, BuyerState::ContactingSeller);
    w.pump().await;
    let swap = w.buyer_swap(&swap.id);
    assert_eq!(swap.state, BuyerState::WaitingForPayment);
    let invoice = swap.invoice.clone().unwrap();
    assert_eq!(invoice.amount_sats, 3002);
    assert_eq!(w.transport.notes_for(&offer.offer_id), vec![StatusNote::OfferTaken]);

    // Nothing is deposited until the payment is actually held.
    w.seller.tick().await;
    assert_eq!(w.seller_swap().state, SellerState::WaitingForPayment);
    assert!(w.chain.mempool().is_empty());

    assert!(w.ln.pay_in_full(&swap.htlc.payment_hash));
    w.seller.tick().await;
    let sale = w.seller_swap();
    assert_eq!(sale.state, SellerState::WaitingForClaim);
    assert_eq!(w.chain.mempool().len(), 1);

    // The buyer sees the deposit but does not reveal the secret at zero confirmations.
    w.buyer.tick().await;
    let swap = w.buyer_swap(&swap.id);
    assert_eq!(swap.state, BuyerState::DepositSeen);
    assert_eq!(w.chain.mempool().len(), 1);
    w.buyer.tick().await;
    assert_eq!(w.buyer_swap(&swap.id).state, BuyerState::DepositSeen);

    w.chain.mine(1);
    w.buyer.tick().await;
    let swap = w.buyer_swap(&swap.id);
    assert_eq!(swap.state, BuyerState::Claiming);
    assert_eq!(w.chain.mempool().len(), 1);

    // The seller learns the secret from the unconfirmed claim and collects immediately.
    assert_eq!(w.ln.state_of(&swap.htlc.payment_hash), Some(InvoiceState::Accepted));
    w.seller.tick().await;
    let sale = w.seller_swap();
    assert_eq!(sale.state, SellerState::Completed, "{:?}", sale.last_problem);
    assert_eq!(w.ln.state_of(&swap.htlc.payment_hash), Some(InvoiceState::Settled));

    w.chain.mine(1);
    w.buyer.tick().await;
    let swap = w.buyer_swap(&swap.id);
    assert_eq!(swap.state, BuyerState::Completed);

    // Ownership actually moved on the (mock) chain.
    assert_eq!(w.chain.asset_balance(&w.dest, "TICKET"), 3 * COIN);
    assert_eq!(w.chain.asset_balance(&w.wallet.address(), "TICKET"), 97 * COIN);
    // The buyer also received the EVR bundle, less the claim fee.
    let evr: u64 = w.chain.utxos_of(&w.dest, false).iter().map(|u| u.value).sum();
    assert_eq!(evr, COIN - swap.claim_fee.unwrap());

    assert_eq!(
        w.transport.notes_for(&offer.offer_id),
        vec![StatusNote::OfferTaken, StatusNote::BuyerInvoicePaid, StatusNote::BuyerInvoiceSettled]
    );
    // The listing reopens under a fresh offer id and a fresh refund key.
    w.seller.tick().await;
    let reopened = w.transport.latest_offer().unwrap();
    assert_ne!(reopened.offer_id, offer.offer_id);
    assert_ne!(reopened.refund_pubkey, offer.refund_pubkey);
    assert_eq!(w.listing(&listing.id).sales_completed, 1);
    assert!(w.history(&w.buyer_store, &swap.id).contains("Completed"));
}

#[tokio::test]
async fn nothing_in_the_database_is_a_secret() {
    let w = World::new();
    let (_, swap) = w.to_deposit(2.0).await;
    w.chain.mine(1);
    w.buyer.tick().await;
    w.buyer.tick().await;
    assert_eq!(w.buyer_swap(&swap.id).state, BuyerState::Claiming);
    let secrets = Seed::from_hex(BUYER_SEED).unwrap().buyer_secrets(&hex::decode(&swap.nonce).unwrap().try_into().unwrap());
    let dump = serde_json::to_string(&w.buyer_swap(&swap.id)).unwrap();
    assert!(!dump.contains(&hex::encode(secrets.htlc_key.secret_bytes())));
    assert!(!dump.contains(&hex::encode(secrets.nostr_key.secret_bytes())));
    // The preimage appears only inside the signed claim transaction, which is public once broadcast.
    let without_claim = dump.replace(w.buyer_swap(&swap.id).claim_hex.as_deref().unwrap(), "");
    assert!(!without_claim.contains(&hex::encode(secrets.preimage)));
    let seller_dump = serde_json::to_string(&w.seller_swap()).unwrap();
    let refund_key = Seed::from_hex(SELLER_SEED).unwrap().seller_refund_key(&swap.offer.offer_id);
    assert!(!seller_dump.contains(&hex::encode(refund_key.secret_bytes())));
}

// ------------------------------------------------- wrong terms / inputs ---

#[tokio::test]
async fn buyer_refuses_invoices_that_do_not_match() {
    let cases: Vec<(&str, Box<dyn Fn(&BuyerSwap) -> String>)> = vec![
        ("wrong amount", Box::new(|s| make_test_invoice(NET, &s.htlc.payment_hash, Some((s.price.total_sats + 1) * 1000), START_TIME, 600, 40))),
        ("wrong payment hash", Box::new(|s| make_test_invoice(NET, &[9u8; 32], Some(s.price.total_sats * 1000), START_TIME, 600, 40))),
        ("wrong network", Box::new(|s| make_test_invoice(Network::Regtest, &s.htlc.payment_hash, Some(s.price.total_sats * 1000), START_TIME, 600, 40))),
        ("expired", Box::new(|s| make_test_invoice(NET, &s.htlc.payment_hash, Some(s.price.total_sats * 1000), START_TIME - 7200, 600, 40))),
        ("no amount", Box::new(|s| make_test_invoice(NET, &s.htlc.payment_hash, None, START_TIME, 600, 40))),
        ("not an invoice", Box::new(|_| "lntb1garbage".to_string())),
    ];
    for (name, make) in cases {
        let w = World::new();
        let listing = w.list().await;
        let swap = w.buy(&listing, 2.0).await;
        w.transport.take_all();
        let swap = w.buyer.handle_reply(&swap.id, Reply::Invoice(make(&swap))).await.unwrap();
        assert_eq!(swap.state, BuyerState::Failed, "case {name}");
        assert!(swap.invoice.is_none(), "case {name}: a bad invoice must never be shown");
        assert!(swap.outcome.unwrap().contains("Nothing was paid"), "case {name}");
    }
}

#[tokio::test]
async fn seller_declines_bad_requests_without_creating_an_invoice() {
    type Mutation = Box<dyn Fn(&mut crate::protocol::AcceptMessage)>;
    let cases: Vec<(&str, Mutation)> = vec![
        ("wrong contract address", Box::new(|m| m.script_address = "2Mv77vuhdm8QidPfNqvZD7dxTeJk1AUpFZg".into())),
        ("wrong payment hash", Box::new(|m| m.hash = "07".repeat(32))),
        ("wrong network", Box::new(|m| m.network = "mainnet".into())),
        ("quantity too large", Box::new(|m| m.asset_amount = 11.0)),
        ("fractional indivisible asset", Box::new(|m| m.asset_amount = 1.5)),
        ("timelock too soon", Box::new(|m| m.timelock = START_HEIGHT + 5)),
        ("timelock too far", Box::new(|m| m.timelock = START_HEIGHT + 5000)),
        ("unknown offer", Box::new(|m| m.offer_id = "00".repeat(32))),
        ("old protocol", Box::new(|m| m.buyer_protocol_version = 1)),
    ];
    for (name, mutate) in cases {
        let w = World::new();
        let listing = w.list().await;
        let swap = w.buy(&listing, 2.0).await;
        for envelope in w.transport.take_all() {
            if let Envelope::Accept { listing_pubkey, buyer_pubkey, mut message } = envelope {
                mutate(&mut message);
                w.deliver(Envelope::Accept { listing_pubkey, buyer_pubkey, message }).await;
            }
        }
        assert_eq!(w.ln.invoice_count(), 0, "case {name}: no invoice may be created");
        assert!(w.seller_store.list::<SellerSwap>().unwrap().is_empty(), "case {name}");
        w.pump().await;
        let swap = w.buyer_swap(&swap.id);
        assert_eq!(swap.state, BuyerState::Failed, "case {name}");
        assert!(swap.outcome.unwrap().contains("declined"), "case {name}");
        // The listing stays open for honest buyers.
        assert!(w.listing(&listing.id).current_offer_id.is_some(), "case {name}");
    }
}

/// A seller who deposits something other than what was agreed gets nothing.
async fn dishonest_deposit(asset_name: &str, asset_amount: u64, evr_amount: u64) {
    let w = World::new();
    let (_, swap) = w.to_invoice(3.0).await;
    // Bypass the honest seller engine and deposit by hand.
    w.chain.fund_asset(&w.wallet.address(), "FAKE", 100 * COIN, 0);
    w.chain.mine(1);
    let plan = tx::build_funding_tx(&FundingRequest {
        network: NET,
        htlc: &swap.htlc,
        asset_name,
        asset_amount,
        evr_amount,
        evr_utxos: &w.wallet.evr_utxos().await.unwrap(),
        asset_utxos: &w.wallet.asset_utxos(asset_name).await.unwrap(),
        change_address: &w.wallet.address(),
        fee_rate: 5000,
    })
    .unwrap();
    let signed = w.wallet.sign(&plan.unsigned_tx, &plan.inputs).await.unwrap();
    w.chain.broadcast(&signed).await.unwrap();
    w.chain.mine(2);

    for _ in 0..3 {
        w.buyer.tick().await;
    }
    let after = w.buyer_swap(&swap.id);
    assert_eq!(after.state, BuyerState::WaitingForPayment);
    assert!(after.attention.as_deref().unwrap().contains("does not match"), "{:?}", after.attention);
    assert!(after.claim_hex.is_none());
    // The buyer broadcast nothing, so the secret is still secret.
    assert!(w.chain.mempool().is_empty());

    // At the deadline the purchase simply expires.
    w.chain.mine_empty(95);
    w.buyer.tick().await;
    assert_eq!(w.buyer_swap(&swap.id).state, BuyerState::Expired);
    assert_eq!(w.chain.asset_balance(&w.dest, "TICKET"), 0);
}

#[tokio::test]
async fn deposit_of_the_wrong_asset_is_not_claimed() {
    dishonest_deposit("FAKE", 3 * COIN, COIN).await;
}

#[tokio::test]
async fn deposit_of_the_wrong_quantity_is_not_claimed() {
    dishonest_deposit("TICKET", 2 * COIN, COIN).await;
}

#[tokio::test]
async fn deposit_with_the_wrong_evr_amount_is_not_claimed() {
    dishonest_deposit("TICKET", 3 * COIN, COIN / 2).await;
}

#[tokio::test]
async fn buyer_validates_destination_quantity_and_network_up_front() {
    let w = World::new();
    let listing = w.list().await;
    let offer = w.transport.latest_offer().unwrap();
    let dest = w.dest.to_string();
    let start = |offer: crate::protocol::Offer, qty: f64, dest: String| {
        let listing = listing.clone();
        let buyer = &w.buyer;
        async move { buyer.start_purchase(offer, &listing.nostr_pubkey, qty, &dest).await }
    };
    assert!(start(offer.clone(), 2.0, "not-an-address".into()).await.is_err());
    // Bitcoin mainnet address.
    assert!(start(offer.clone(), 2.0, "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa".into()).await.is_err());
    assert!(start(offer.clone(), 0.0, dest.clone()).await.is_err());
    assert!(start(offer.clone(), 11.0, dest.clone()).await.is_err());
    assert!(start(offer.clone(), 1.5, dest.clone()).await.is_err());
    let mut other = offer.clone();
    other.network = Network::Regtest;
    assert!(start(other, 2.0, dest.clone()).await.is_err());
    let mut unknown = offer.clone();
    unknown.asset_name = "NOSUCHASSET".into();
    assert!(start(unknown, 2.0, dest.clone()).await.is_err());
    // An offer whose EVR bundle cannot pay for the claim is refused before any request is sent.
    let mut stingy = offer.clone();
    stingy.evr_bundle_amount = 0.0001;
    assert!(start(stingy, 2.0, dest.clone()).await.unwrap_err().to_string().contains("network fee"));
    // None of the refusals sent anything or left a record behind.
    assert!(w.transport.take_all().is_empty());
    assert!(w.buyer_store.list::<BuyerSwap>().unwrap().is_empty());
}

#[tokio::test]
async fn tolled_assets_are_refused_by_both_sides() {
    let w = World::new();
    let listing = w.list().await;
    let offer = w.transport.latest_offer().unwrap();
    w.chain.set_asset_toll("TICKET", 1000);
    let err = w.buyer.start_purchase(offer, &listing.nostr_pubkey, 2.0, &w.dest.to_string()).await.unwrap_err();
    assert!(err.to_string().contains("toll"));
    assert!(w.seller.create_listing(World::new_listing()).await.unwrap_err().to_string().contains("toll"));
}

// --------------------------------------------------- expiry and refunds ---

#[tokio::test]
async fn unpaid_invoice_is_cancelled_and_the_listing_reopens() {
    let w = World::new();
    let (listing, swap) = w.to_invoice(2.0).await;
    let first_offer = swap.offer.offer_id.clone();

    w.clock.advance(200);
    w.seller.tick().await;
    assert_eq!(w.seller_swap().state, SellerState::WaitingForPayment);

    w.clock.advance(200);
    w.seller.tick().await;
    let sale = w.seller_swap();
    assert_eq!(sale.state, SellerState::Cancelled);
    assert_eq!(w.ln.state_of(&swap.htlc.payment_hash), Some(InvoiceState::Canceled));
    // A late payment attempt bounces.
    assert!(!w.ln.pay_in_full(&swap.htlc.payment_hash));
    assert!(w.chain.mempool().is_empty());
    assert_eq!(w.transport.notes_for(&first_offer).last(), Some(&StatusNote::BuyerNeverPaid));

    let reopened = w.listing(&listing.id);
    assert!(reopened.current_offer_id.is_some());
    assert_ne!(reopened.current_offer_id.as_deref(), Some(first_offer.as_str()));

    // The buyer's side is described as lapsed from here on, but stays open.
    let waiting = w.buyer_swap(&swap.id);
    assert!(waiting.invoice_lapsed(w.clock.now()));
    assert_eq!(waiting.state, BuyerState::WaitingForPayment);

    // The buyer's side expires at the deadline without ever revealing anything.
    w.chain.mine_empty(95);
    w.buyer.tick().await;
    let swap = w.buyer_swap(&swap.id);
    assert_eq!(swap.state, BuyerState::Expired);
    assert!(swap.outcome.unwrap().contains("never revealed"));
}

/// Why a purchase is not closed the moment its invoice runs out: this
/// application cannot see the buyer's Lightning wallet. Here the invoice was
/// paid in its last seconds and the seller deposited, but the buyer's
/// application only looks again after the invoice has expired.
#[tokio::test]
async fn a_lapsed_invoice_is_described_as_such_but_a_late_seen_deposit_is_still_claimed() {
    let w = World::new();
    let (_, swap) = w.to_invoice(2.0).await;
    let expires = swap.invoice.as_ref().unwrap().expires_at;
    assert!(!w.buyer_swap(&swap.id).invoice_lapsed(w.clock.now()));

    w.clock.advance(290);
    assert!(w.ln.pay_in_full(&swap.htlc.payment_hash));
    w.seller.tick().await;
    assert_eq!(w.seller_swap().state, SellerState::WaitingForClaim);
    w.chain.mine(1);

    // Just past expiry is still within the allowance for clock differences.
    w.clock.advance(40);
    assert!(w.clock.now() > expires);
    assert!(!w.buyer_swap(&swap.id).invoice_lapsed(w.clock.now()));

    w.clock.advance(200);
    let before = w.buyer_swap(&swap.id);
    assert!(before.invoice_lapsed(w.clock.now()), "expired, and this application has seen no deposit");
    assert_eq!(before.state, BuyerState::WaitingForPayment, "described differently, but not closed");

    // The deposit is there. It is found and claimed, and the description follows.
    w.buyer.tick().await;
    let after = w.buyer_swap(&swap.id);
    assert_eq!(after.state, BuyerState::Claiming);
    assert!(!after.invoice_lapsed(w.clock.now()));
    w.seller.tick().await;
    assert_eq!(w.seller_swap().state, SellerState::Completed);
}

#[tokio::test]
async fn unclaimed_deposit_is_refunded_and_only_then_is_the_invoice_cancelled() {
    let w = World::new();
    let (_, swap) = w.to_deposit(4.0).await;
    w.chain.mine(1);
    assert_eq!(w.chain.asset_balance(&w.wallet.address(), "TICKET"), 96 * COIN);
    let timelock = swap.htlc.timelock;

    // Before the deadline plus margin, nothing happens.
    w.chain.mine_empty(timelock - w.chain.height() + 9);
    w.seller.tick().await;
    assert_eq!(w.seller_swap().state, SellerState::WaitingForClaim);

    w.chain.mine_empty(1);
    w.seller.tick().await;
    let sale = w.seller_swap();
    assert_eq!(sale.state, SellerState::RefundPending);
    // The refund is only in the mempool: the buyer's payment must still be held,
    // because the buyer could in principle still win the race.
    assert_eq!(w.ln.state_of(&swap.htlc.payment_hash), Some(InvoiceState::Accepted));
    w.seller.tick().await;
    assert_eq!(w.ln.state_of(&swap.htlc.payment_hash), Some(InvoiceState::Accepted));

    w.chain.mine(1);
    w.seller.tick().await;
    let sale = w.seller_swap();
    assert_eq!(sale.state, SellerState::Refunded);
    assert_eq!(w.ln.state_of(&swap.htlc.payment_hash), Some(InvoiceState::Canceled));
    assert_eq!(w.chain.asset_balance(&w.wallet.address(), "TICKET"), 100 * COIN);
    assert_eq!(w.ln.settle_calls(), 0);
}

/// The seller signs a refund when the deposit is made, goes away for good,
/// and something that holds no keys at all brings the asset back.
#[tokio::test]
async fn a_refund_signed_in_advance_works_without_the_seller() {
    let w = World::new();
    let (_, swap) = w.to_deposit(4.0).await;
    w.chain.mine(1);
    assert_eq!(w.chain.asset_balance(&w.wallet.address(), "TICKET"), 96 * COIN);

    // Signed as soon as there is a deposit, which is well before it is valid.
    let standby = w.seller.standby_refund(&w.seller_swap()).await.unwrap();
    assert_eq!(standby.asset_amount, 4 * COIN);
    assert_eq!(standby.valid_from_height, swap.htlc.timelock);
    assert_eq!(standby.broadcast_from_height, swap.htlc.timelock + 10);
    let tx = tx::tx_from_hex(&standby.tx_hex).unwrap();
    assert_eq!(tx.compute_txid().to_string(), standby.txid);

    // Too early: the chain refuses it, so a copy in anyone's hands is inert.
    assert!(w.chain.broadcast(&tx).await.is_err(), "not valid until the timelock");

    // The seller never comes back. Nothing with a key is involved from here.
    w.chain.mine_empty(standby.broadcast_from_height - w.chain.height());
    w.chain.broadcast(&tx).await.unwrap();
    w.chain.mine(1);
    assert_eq!(w.chain.asset_balance(&w.wallet.address(), "TICKET"), 100 * COIN, "the asset is back");

    // And sending it again takes nothing further: it spends one output once.
    let _ = w.chain.broadcast(&tx).await;
    w.chain.mine(1);
    assert_eq!(w.chain.asset_balance(&w.wallet.address(), "TICKET"), 100 * COIN);
}

/// A sale with no deposit has nothing to reclaim, and saying so is better
/// than handing out a transaction that spends nothing.
#[tokio::test]
async fn there_is_no_refund_to_sign_before_there_is_a_deposit() {
    let w = World::new();
    let listing = w.list().await;
    let swap = w.buy(&listing, 2.0).await;
    w.pump().await;
    let sale = w.seller_swap();
    assert!(sale.funding.is_none(), "the buyer has not paid yet");
    let err = w.seller.standby_refund(&sale).await.unwrap_err().to_string();
    assert!(err.contains("no deposit"), "{err}");
    let _ = swap;
}

#[tokio::test]
async fn a_refund_cannot_be_broadcast_before_the_timelock() {
    let w = World::new();
    let (_, swap) = w.to_deposit(1.0).await;
    w.chain.mine(1);
    let sale = w.seller_swap();
    let outs = sale.funding.clone().unwrap();
    let refund_key = Seed::from_hex(SELLER_SEED).unwrap().seller_refund_key(&sale.offer.offer_id);
    let refund = tx::build_refund_tx(&swap.htlc, &outs, &w.wallet.address(), &refund_key, 3_500_000).unwrap();
    // The mock chain enforces finality the way Evrmore does.
    assert!(w.chain.broadcast(&refund).await.is_err());
    w.chain.mine_empty(swap.htlc.timelock - w.chain.height());
    w.chain.broadcast(&refund).await.unwrap();
}

#[tokio::test]
async fn buyer_does_not_claim_when_the_deposit_arrives_too_late() {
    let w = World::new();
    let (_, swap) = w.to_deposit(2.0).await;
    // The deposit sits unconfirmed until just before the deadline.
    w.chain.mine_empty(swap.htlc.timelock - w.chain.height() - 9);
    w.chain.mine(1);
    w.buyer.tick().await;
    w.buyer.tick().await;
    let after = w.buyer_swap(&swap.id);
    assert_eq!(after.state, BuyerState::RefundPending);
    assert!(after.claim_hex.is_none());
    assert!(w.chain.mempool().is_empty());
    assert!(after.outcome.unwrap().contains("not revealed"));
}

#[tokio::test]
async fn sale_is_stopped_when_the_payment_is_too_small_or_too_short_lived() {
    // Underpaid.
    let w = World::new();
    let (_, swap) = w.to_invoice(2.0).await;
    assert!(w.ln.pay(&swap.htlc.payment_hash, swap.price.total_sats - 1));
    w.seller.tick().await;
    let sale = w.seller_swap();
    assert_eq!(sale.state, SellerState::Cancelled);
    assert!(sale.outcome.unwrap().contains("less than the price"));
    assert!(w.chain.mempool().is_empty());
    assert_eq!(w.ln.state_of(&swap.htlc.payment_hash), Some(InvoiceState::Canceled));

    // Paid in full, but by the time the app looks, too little of the hold is left.
    let w = World::new();
    let (_, swap) = w.to_invoice(2.0).await;
    assert!(w.ln.pay_in_full(&swap.htlc.payment_hash));
    w.ln.mine_bitcoin(25);
    assert_eq!(w.ln.state_of(&swap.htlc.payment_hash), Some(InvoiceState::Accepted));
    w.seller.tick().await;
    let sale = w.seller_swap();
    assert_eq!(sale.state, SellerState::Cancelled);
    assert!(sale.outcome.unwrap().contains("Bitcoin blocks"));
    assert!(w.chain.mempool().is_empty());

    // Paid in full, but so late that the contract deadline is too close.
    let w = World::new();
    let (_, swap) = w.to_invoice(2.0).await;
    w.chain.mine_empty(60);
    assert!(w.ln.pay_in_full(&swap.htlc.payment_hash));
    w.seller.tick().await;
    let sale = w.seller_swap();
    assert_eq!(sale.state, SellerState::Cancelled);
    assert!(sale.outcome.unwrap().contains("Evrmore blocks"));
    assert!(w.chain.mempool().is_empty());
}

#[tokio::test]
async fn seller_is_warned_if_the_held_payment_is_lost_after_depositing() {
    let w = World::new();
    let (_, swap) = w.to_deposit(2.0).await;
    w.chain.mine(1);
    // The Bitcoin chain runs far ahead (a testnet block storm) and the node fails the payment back.
    w.ln.mine_bitcoin(46);
    assert_eq!(w.ln.state_of(&swap.htlc.payment_hash), Some(InvoiceState::Canceled));
    w.seller.tick().await;
    let sale = w.seller_swap();
    assert_eq!(sale.state, SellerState::WaitingForClaim);
    assert!(sale.attention.unwrap().contains("no longer being held"));

    // If the buyer now claims, the seller cannot collect; this is reported, not hidden.
    w.buyer.tick().await;
    w.buyer.tick().await;
    assert_eq!(w.buyer_swap(&swap.id).state, BuyerState::Claiming);
    w.seller.tick().await;
    let sale = w.seller_swap();
    assert_eq!(sale.state, SellerState::Failed);
    assert!(sale.attention.unwrap().contains("could not be collected"));
}

// ------------------------------------------------------------- restart ---

#[tokio::test]
async fn swap_survives_a_restart_at_every_stage() {
    let mut w = World::new();
    let listing = w.list().await;
    w.restart();
    let swap = w.buy(&listing, 5.0).await;
    w.restart();
    w.pump().await;
    w.restart();
    assert_eq!(w.buyer_swap(&swap.id).state, BuyerState::WaitingForPayment);
    assert!(w.ln.pay_in_full(&swap.htlc.payment_hash));
    w.restart();
    w.seller.tick().await;
    w.restart();
    assert_eq!(w.seller_swap().state, SellerState::WaitingForClaim);
    w.buyer.tick().await;
    w.restart();
    w.chain.mine(1);
    w.buyer.tick().await;
    assert_eq!(w.buyer_swap(&swap.id).state, BuyerState::Claiming);
    w.restart();
    w.seller.tick().await;
    w.restart();
    assert_eq!(w.seller_swap().state, SellerState::Completed);
    w.chain.mine(1);
    w.buyer.tick().await;
    assert_eq!(w.buyer_swap(&swap.id).state, BuyerState::Completed);
    assert_eq!(w.chain.asset_balance(&w.dest, "TICKET"), 5 * COIN);
    // Exactly one invoice and one deposit were ever created.
    assert_eq!(w.ln.invoice_count(), 1);
}

#[tokio::test]
async fn seller_crash_between_signing_and_broadcasting_the_deposit() {
    let mut w = World::new();
    let (_, swap) = w.to_invoice(2.0).await;
    assert!(w.ln.pay_in_full(&swap.htlc.payment_hash));
    // The broadcast fails as the process dies.
    w.chain.fail_next_broadcasts(1);
    w.seller.tick().await;
    let sale = w.seller_swap();
    assert_eq!(sale.state, SellerState::PaymentHeld);
    assert!(sale.funding_hex.is_some(), "the signed deposit must be persisted before broadcast");
    assert!(w.chain.mempool().is_empty());

    w.restart();
    w.seller.tick().await;
    let resumed = w.seller_swap();
    assert_eq!(resumed.state, SellerState::WaitingForClaim);
    // The very same transaction was sent, not a second deposit.
    assert_eq!(resumed.funding.unwrap().txid, sale.funding.unwrap().txid);
    assert_eq!(w.chain.mempool().len(), 1);
}

#[tokio::test]
async fn buyer_crash_between_signing_and_broadcasting_the_claim() {
    let mut w = World::new();
    let (_, swap) = w.to_deposit(2.0).await;
    w.chain.mine(1);
    w.chain.fail_next_broadcasts(1);
    w.buyer.tick().await;
    let stuck = w.buyer_swap(&swap.id);
    assert_eq!(stuck.state, BuyerState::Claiming);
    assert!(stuck.claim_hex.is_some());
    assert!(w.chain.mempool().is_empty());

    w.restart();
    w.buyer.tick().await;
    assert_eq!(w.chain.mempool().len(), 1);
    assert_eq!(w.chain.mempool()[0].to_string(), stuck.claim_txid.unwrap());
    w.chain.mine(1);
    w.buyer.tick().await;
    assert_eq!(w.buyer_swap(&swap.id).state, BuyerState::Completed);
}

#[tokio::test]
async fn restart_with_a_different_seed_is_reported_not_guessed_around() {
    let w = World::new();
    let (_, swap) = w.to_deposit(2.0).await;
    w.chain.mine(1);
    let impostor = World::make_buyer(&w.clock, &w.chain, &w.transport, &w.buyer_store, &"33".repeat(32));
    let err = impostor.step(&swap.id).await.unwrap_err().to_string();
    assert!(err.contains("different application seed"), "{err}");
    assert!(w.chain.mempool().is_empty());
}

#[tokio::test]
async fn swaps_resume_after_the_chain_and_node_were_unreachable() {
    let w = World::new();
    let (_, swap) = w.to_invoice(2.0).await;
    assert!(w.ln.pay_in_full(&swap.htlc.payment_hash));
    w.chain.set_offline(true);
    w.ln.set_offline(true);
    w.seller.tick().await;
    w.buyer.tick().await;
    assert_eq!(w.seller_swap().state, SellerState::WaitingForPayment);
    assert!(w.seller_swap().last_problem.is_some());
    assert_eq!(w.buyer_swap(&swap.id).state, BuyerState::WaitingForPayment);

    w.ln.set_offline(false);
    w.seller.tick().await;
    assert_eq!(w.seller_swap().state, SellerState::WaitingForPayment);
    w.chain.set_offline(false);
    w.seller.tick().await;
    assert_eq!(w.seller_swap().state, SellerState::WaitingForClaim);
    assert!(w.seller_swap().last_problem.is_none());
    // The outage was written to the history once, not once per retry.
    let history = w.history(&w.seller_store, &w.seller_swap().id);
    assert_eq!(history.matches("Problem (will retry)").count(), 2, "{history}");
}

// ------------------------------------------- duplicates and bad ordering ---

#[tokio::test]
async fn duplicate_and_replayed_messages_are_harmless() {
    let w = World::new();
    let listing = w.list().await;
    let swap = w.buy(&listing, 2.0).await;
    let accept = w.transport.take_all().pop().unwrap();

    // The same acceptance arrives three times (several relays, a resend).
    for _ in 0..3 {
        w.deliver(accept.clone()).await;
    }
    assert_eq!(w.ln.invoice_count(), 1);
    assert_eq!(w.seller_store.list::<SellerSwap>().unwrap().len(), 1);
    let replies = w.transport.take_all();
    assert_eq!(replies.len(), 3);
    let invoices: Vec<String> = replies
        .iter()
        .map(|e| match e {
            Envelope::Reply { reply: Reply::Invoice(i), .. } => i.clone(),
            other => panic!("expected an invoice, got {other:?}"),
        })
        .collect();
    assert!(invoices.iter().all(|i| *i == invoices[0]), "every repeat gets the same invoice");

    // The buyer receives the invoice three times, in any order; the first one stands.
    for r in replies {
        w.deliver(r).await;
    }
    let got = w.buyer_swap(&swap.id);
    assert_eq!(got.state, BuyerState::WaitingForPayment);
    assert_eq!(got.invoice.unwrap().bolt11, invoices[0]);

    // A late error (or junk) after the invoice does not undo it.
    w.buyer.handle_reply(&swap.id, Reply::Error("ignore me".into())).await.unwrap();
    assert_eq!(w.buyer_swap(&swap.id).state, BuyerState::WaitingForPayment);

    // Complete the sale, then replay the original acceptance.
    assert!(w.ln.pay_in_full(&swap.htlc.payment_hash));
    w.seller.tick().await;
    w.chain.mine(1);
    w.buyer.tick().await;
    w.buyer.tick().await;
    w.seller.tick().await;
    assert_eq!(w.seller_swap().state, SellerState::Completed);
    w.seller.tick().await;
    w.deliver(accept).await;
    assert_eq!(w.ln.invoice_count(), 1, "a replay must not create a second invoice");
    match w.transport.take_all().pop() {
        Some(Envelope::Reply { reply: Reply::Error(e), .. }) => assert!(e.contains("already been used") || e.contains("no longer available"), "{e}"),
        other => panic!("expected a decline, got {other:?}"),
    }
}

#[tokio::test]
async fn a_second_buyer_cannot_take_an_offer_already_being_paid() {
    let w = World::new();
    let (listing, first) = w.to_invoice(2.0).await;
    // A second, independent buyer who saw the same offer.
    let other_store = Arc::new(Store::open_in_memory().unwrap());
    let other = World::make_buyer(&w.clock, &w.chain, &w.transport, &other_store, &"44".repeat(32));
    let second = other.start_purchase(first.offer.clone(), &listing.nostr_pubkey, 2.0, &w.dest.to_string()).await.unwrap();
    for envelope in w.transport.take_all() {
        w.deliver(envelope).await;
    }
    assert_eq!(w.ln.invoice_count(), 1);
    let reply = w.transport.take_all().pop().unwrap();
    match reply {
        Envelope::Reply { buyer_pubkey, reply: Reply::Error(e) } => {
            assert_eq!(buyer_pubkey, second.nostr_pubkey);
            assert!(e.contains("no longer available") || e.contains("taken"), "{e}");
        }
        other => panic!("expected a decline, got {other:?}"),
    }
}

#[tokio::test]
async fn a_reply_meant_for_one_purchase_cannot_be_applied_to_another() {
    let w = World::new();
    let (_, first) = w.to_invoice(2.0).await;
    let invoice_for_first = first.invoice.clone().unwrap().bolt11;
    // Same buyer starts over on a reopened offer after the first one lapses.
    w.clock.advance(400);
    w.seller.tick().await;
    let listing = w.seller_store.list::<Listing>().unwrap().remove(0);
    let second = w.buy(&listing, 2.0).await;
    w.transport.take_all();
    // An attacker (or a confused relay) feeds the old invoice to the new purchase.
    let result = w.buyer.handle_reply(&second.id, Reply::Invoice(invoice_for_first)).await.unwrap();
    assert_eq!(result.state, BuyerState::Failed);
    assert!(result.invoice.is_none());
}

#[tokio::test]
async fn unanswered_request_is_resent_then_given_up_safely() {
    let w = World::new();
    let listing = w.list().await;
    let swap = w.buy(&listing, 2.0).await;
    assert_eq!(w.transport.take_all().len(), 1);
    // The seller's computer is off: nothing comes back.
    w.clock.advance(31);
    w.buyer.tick().await;
    assert_eq!(w.transport.take_all().len(), 1, "one resend");
    w.clock.advance(31);
    w.buyer.tick().await;
    w.clock.advance(31);
    w.buyer.tick().await;
    assert_eq!(w.transport.take_all().len(), 1, "one more resend, then no more");
    assert_eq!(w.buyer_swap(&swap.id).accept_sends, 3);
    w.clock.advance(60);
    w.buyer.tick().await;
    let swap = w.buyer_swap(&swap.id);
    assert_eq!(swap.state, BuyerState::Failed);
    let outcome = swap.outcome.unwrap();
    assert!(outcome.contains("offline") && outcome.contains("nothing was paid"), "{outcome}");
}

#[tokio::test]
async fn request_is_retried_when_the_relay_is_unreachable() {
    let w = World::new();
    let listing = w.list().await;
    let offer = w.transport.latest_offer().unwrap();
    *w.transport.fail_sends.lock().unwrap() = 1;
    let swap = w.buyer.start_purchase(offer, &listing.nostr_pubkey, 2.0, &w.dest.to_string()).await.unwrap();
    assert_eq!(swap.accept_sends, 0);
    assert!(w.transport.take_all().is_empty());
    w.buyer.tick().await;
    assert_eq!(w.buyer_swap(&swap.id).accept_sends, 1);
    w.pump().await;
    assert_eq!(w.buyer_swap(&swap.id).state, BuyerState::WaitingForPayment);
}

// ------------------------------------- failed and delayed broadcasts etc ---

#[tokio::test]
async fn slow_confirmations_do_not_break_anything() {
    let w = World::new();
    let (_, swap) = w.to_deposit(2.0).await;
    // Twenty blocks pass without the deposit confirming.
    for _ in 0..4 {
        w.chain.mine_empty(5);
        w.buyer.tick().await;
        w.seller.tick().await;
        assert_eq!(w.buyer_swap(&swap.id).state, BuyerState::DepositSeen);
        assert_eq!(w.seller_swap().state, SellerState::WaitingForClaim);
    }
    w.chain.mine(1);
    w.buyer.tick().await;
    assert_eq!(w.buyer_swap(&swap.id).state, BuyerState::Claiming);
    // The claim also lingers; the seller settles from the mempool regardless.
    w.chain.mine_empty(3);
    w.buyer.tick().await;
    w.seller.tick().await;
    assert_eq!(w.seller_swap().state, SellerState::Completed);
    w.chain.mine(1);
    w.buyer.tick().await;
    assert_eq!(w.buyer_swap(&swap.id).state, BuyerState::Completed);
}

#[tokio::test]
async fn deposit_that_drops_out_of_the_mempool_is_resent_while_safe() {
    let w = World::new();
    let (_, _swap) = w.to_deposit(2.0).await;
    let txid = w.seller_swap().funding.unwrap().txid;
    w.chain.drop_tx(&txid);
    assert!(w.chain.mempool().is_empty());
    w.seller.tick().await;
    assert_eq!(w.chain.mempool(), vec![txid]);
    assert_eq!(w.seller_swap().state, SellerState::WaitingForClaim);
}

#[tokio::test]
async fn deposit_that_can_no_longer_be_sent_safely_is_voided() {
    let w = World::new();
    let (listing, swap) = w.to_invoice(2.0).await;
    assert!(w.ln.pay_in_full(&swap.htlc.payment_hash));
    w.chain.fail_next_broadcasts(1);
    w.seller.tick().await;
    let held = w.seller_swap();
    assert_eq!(held.state, SellerState::PaymentHeld);
    let deposit = tx::tx_from_hex(held.funding_hex.as_deref().unwrap()).unwrap();

    // While the application was down the held payment timed out.
    w.ln.mine_bitcoin(40);
    w.seller.tick().await;
    let voiding = w.seller_swap();
    assert_eq!(voiding.state, SellerState::Voiding);
    assert_eq!(w.chain.mempool().len(), 1, "the void transaction is broadcast");
    assert_ne!(w.chain.mempool()[0], deposit.compute_txid());

    // Anyone holding a copy of the signed deposit can no longer use it.
    assert!(w.chain.broadcast(&deposit).await.is_err());

    w.chain.mine(1);
    w.seller.tick().await;
    let done = w.seller_swap();
    assert_eq!(done.state, SellerState::Cancelled);
    assert!(done.outcome.unwrap().contains("voided"));
    assert_eq!(w.chain.asset_balance(&w.wallet.address(), "TICKET"), 100 * COIN);
    assert!(w.wallet.reserved().is_empty());
    // The listing carries on.
    w.seller.tick().await;
    assert!(w.listing(&listing.id).current_offer_id.is_some());
}

#[tokio::test]
async fn deposit_is_held_back_while_the_wallet_is_locked() {
    let w = World::new();
    let (_, swap) = w.to_invoice(2.0).await;
    assert!(w.ln.pay_in_full(&swap.htlc.payment_hash));
    w.wallet.set_locked(true);
    w.seller.tick().await;
    let sale = w.seller_swap();
    assert_eq!(sale.state, SellerState::WaitingForPayment);
    assert!(sale.last_problem.unwrap().contains("locked"));
    assert_eq!(w.ln.state_of(&swap.htlc.payment_hash), Some(InvoiceState::Accepted));
    w.wallet.set_locked(false);
    w.seller.tick().await;
    assert_eq!(w.seller_swap().state, SellerState::WaitingForClaim);
}

#[tokio::test]
async fn deposit_reorganised_away_before_the_claim_reveals_nothing() {
    let w = World::new();
    let (_, swap) = w.to_deposit(2.0).await;
    w.buyer.tick().await;
    assert_eq!(w.buyer_swap(&swap.id).state, BuyerState::DepositSeen);
    let txid = w.seller_swap().funding.unwrap().txid;
    w.chain.drop_tx(&txid);
    w.buyer.tick().await;
    let after = w.buyer_swap(&swap.id);
    assert_eq!(after.state, BuyerState::WaitingForPayment);
    assert!(after.attention.unwrap().contains("disappeared"));
    assert!(after.claim_hex.is_none());
    // The seller resends; the buyer picks it up again and completes.
    w.seller.tick().await;
    w.chain.mine(1);
    w.buyer.tick().await;
    w.buyer.tick().await;
    assert_eq!(w.buyer_swap(&swap.id).state, BuyerState::Claiming);
}

#[tokio::test]
async fn late_claim_beats_the_refund_and_the_seller_still_gets_paid() {
    let w = World::new();
    let (_, swap) = w.to_deposit(2.0).await;
    w.chain.mine(1);
    let sale = w.seller_swap();
    let outs = sale.funding.clone().unwrap();
    // Past the deadline. The seller's refund fails to propagate...
    w.chain.mine_empty(swap.htlc.timelock - w.chain.height() + 10);
    w.chain.fail_next_broadcasts(1);
    w.seller.tick().await;
    assert_eq!(w.seller_swap().state, SellerState::RefundPending);
    assert!(w.chain.mempool().is_empty());
    // ...and a buyer running other software claims anyway.
    let secrets = Seed::from_hex(BUYER_SEED).unwrap().buyer_secrets(&hex::decode(&swap.nonce).unwrap().try_into().unwrap());
    let claim = tx::build_sweep_tx(&swap.htlc, &outs, &w.dest, &secrets.preimage, &secrets.htlc_key, 3_500_000).unwrap();
    w.chain.broadcast(&claim).await.unwrap();
    w.chain.mine(1);

    w.seller.tick().await;
    let sale = w.seller_swap();
    assert_eq!(sale.state, SellerState::Completed, "{:?}", sale.last_problem);
    assert_eq!(w.ln.state_of(&swap.htlc.payment_hash), Some(InvoiceState::Settled));
}

#[tokio::test]
async fn buyer_is_told_plainly_if_the_seller_refund_wins_after_a_claim() {
    let w = World::new();
    let (_, swap) = w.to_deposit(2.0).await;
    w.chain.mine(1);
    // The claim is signed and recorded but never reaches the network.
    w.chain.fail_next_broadcasts(1);
    w.buyer.tick().await;
    assert_eq!(w.buyer_swap(&swap.id).state, BuyerState::Claiming);
    assert!(w.chain.mempool().is_empty());
    // The deadline passes while the buyer's machine is off; the seller refunds.
    w.chain.mine_empty(swap.htlc.timelock - w.chain.height() + 10);
    w.seller.tick().await;
    w.chain.mine(1);
    w.seller.tick().await;
    assert_eq!(w.seller_swap().state, SellerState::Refunded);

    w.buyer.tick().await;
    let after = w.buyer_swap(&swap.id);
    assert_eq!(after.state, BuyerState::Disputed);
    assert!(after.attention.unwrap().contains("reclaimed"));
}

// ------------------------------------------------------------ listings ---

/// The figure a seller needs before anything else: what could actually be
/// sold today. Three things can hold it back, and the smallest one wins.
#[tokio::test]
async fn what_could_be_sold_now_is_the_smallest_of_three_limits() {
    let w = World::new();
    w.seller.create_listing(World::new_listing()).await.unwrap();

    // Enough of everything: the listing's own maximum is all that limits it.
    let cap = w.seller.selling_capacity().await.unwrap();
    assert_eq!(cap.listings.len(), 1);
    assert_eq!(cap.sellable_sats, 10_002);
    assert_eq!((cap.listings[0].listing_max_sats, cap.listings[0].sellable_sats), (10_002, 10_002));
    assert_eq!(cap.listings[0].limit, SellingLimit::Listing);
    assert_eq!(cap.listings[0].inventory, 100 * COIN);

    // Inbound capacity under that price is what stops the largest sale, even
    // though the wallet could deliver the asset.
    w.ln.set_receivable(Some(5_000));
    let cap = w.seller.selling_capacity().await.unwrap();
    assert_eq!((cap.listings[0].deliverable_sats, cap.listings[0].sellable_sats), (10_002, 5_000));
    assert_eq!(cap.listings[0].limit, SellingLimit::Lightning);

    // A macaroon that cannot read channels leaves it unknown rather than
    // reporting a limit that was never checked.
    w.ln.set_receivable(None);
    let cap = w.seller.selling_capacity().await.unwrap();
    assert_eq!(cap.listings[0].sellable_sats, 10_002);
    assert_eq!(cap.listings[0].limit, SellingLimit::Unknown);

    // A node that cannot be reached is the same answer, not an error: the
    // dashboard still has something to show.
    w.ln.set_offline(true);
    assert_eq!(w.seller.selling_capacity().await.unwrap().listings[0].limit, SellingLimit::Unknown);
    w.ln.set_offline(false);

    // Offering more than the wallet holds: the holding is the limit.
    let w = World::new();
    let mut big = World::new_listing();
    big.max_quantity = 500.0;
    w.seller.create_listing(big).await.unwrap();
    let cap = w.seller.selling_capacity().await.unwrap();
    assert_eq!(cap.listings[0].listing_max_sats, 500_002);
    assert_eq!(cap.listings[0].deliverable_sats, 100_002, "100 units at 1000 sats, plus the bundle and the fee");
    assert_eq!(cap.listings[0].limit, SellingLimit::Inventory);
}

#[tokio::test]
async fn listing_preflight_catches_unsellable_setups() {
    let w = World::new();
    let ok = World::new_listing();
    let pre = w.seller.preflight(&ok).await.unwrap();
    assert_eq!(pre.asset_balance, 100 * COIN);
    assert_eq!(pre.min_price_sats, 1002);
    assert_eq!(pre.max_price_sats, 10_002);
    assert!(pre.warnings.is_empty(), "{:?}", pre.warnings);

    let mut more_than_owned = ok.clone();
    more_than_owned.min_quantity = 500.0;
    more_than_owned.max_quantity = 500.0;
    assert!(w.seller.preflight(&more_than_owned).await.is_err());

    let mut not_owned = ok.clone();
    not_owned.asset_name = "UNOWNED".into();
    assert!(w.seller.preflight(&not_owned).await.is_err());

    let mut free = ok.clone();
    free.sats_per_unit = 0.0;
    assert!(w.seller.preflight(&free).await.is_err());

    let mut tiny_bundle = ok.clone();
    tiny_bundle.evr_bundle_amount = 0.001;
    assert!(w.seller.preflight(&tiny_bundle).await.unwrap_err().to_string().contains("bundle at least"));

    // Capacity warnings rather than refusals, since capacity changes.
    w.ln.set_receivable(Some(500));
    let warned = w.seller.preflight(&ok).await.unwrap();
    assert!(warned.warnings.iter().any(|x| x.contains("in one payment")), "{:?}", warned.warnings);
    assert_eq!(warned.sellable_sats, 500, "no more can be sold than one payment can bring in");
    w.ln.set_receivable(None);
    assert!(w.seller.preflight(&ok).await.unwrap().warnings.iter().any(|x| x.contains("could not be read")));

    // A mainnet Lightning node is refused outright.
    w.ln.set_network("mainnet");
    let err = w.seller.preflight(&ok).await.unwrap_err().to_string();
    assert!(err.contains("mainnet") && err.contains("Refusing"), "{err}");
    w.ln.set_network("testnet");
    w.ln.set_offline(true);
    assert!(w.seller.preflight(&ok).await.is_err());
}

#[tokio::test]
async fn listing_refresh_expiry_and_withdrawal() {
    let w = World::new();
    let mut new = World::new_listing();
    new.valid_for_secs = Some(3600);
    let listing = w.seller.create_listing(new).await.unwrap();
    let offer_id = listing.current_offer_id.clone().unwrap();
    assert_eq!(w.transport.offers.lock().unwrap().len(), 1);

    // Refreshed on schedule (the reference buyer hides offers older than 15 minutes).
    w.clock.advance(100);
    w.seller.tick().await;
    assert_eq!(w.transport.offers.lock().unwrap().len(), 1);
    w.clock.advance(250);
    w.seller.tick().await;
    assert_eq!(w.transport.offers.lock().unwrap().len(), 2);
    assert_eq!(w.transport.latest_offer().unwrap().offer_id, offer_id, "a refresh keeps the same offer");

    // Expiry withdraws it and says so publicly.
    w.clock.advance(3600);
    w.seller.tick().await;
    assert_eq!(w.listing(&listing.id).status, ListingStatus::Expired);
    assert_eq!(w.transport.notes_for(&offer_id), vec![StatusNote::OfferWithdrawn]);
    w.clock.advance(1000);
    w.seller.tick().await;
    assert_eq!(w.transport.offers.lock().unwrap().len(), 2, "expired listings are not republished");

    // A buyer who still has the stale offer is turned away, with nothing created.
    let stale = w.transport.latest_offer().unwrap();
    let swap = w.buyer.start_purchase(stale, &listing.nostr_pubkey, 2.0, &w.dest.to_string()).await.unwrap();
    w.pump().await;
    let swap = w.buyer_swap(&swap.id);
    assert_eq!(swap.state, BuyerState::Failed);
    assert!(swap.outcome.unwrap().contains("no longer available"));
    assert_eq!(w.ln.invoice_count(), 0);

    // Manual withdrawal.
    let second = w.list().await;
    let cancelled = w.seller.cancel_listing(&second.id).await.unwrap();
    assert_eq!(cancelled.status, ListingStatus::Cancelled);
    assert!(cancelled.current_offer_id.is_none());
    assert_eq!(w.transport.statuses.lock().unwrap().last().unwrap().1, StatusNote::OfferWithdrawn);
}

#[tokio::test]
async fn withdrawing_a_listing_does_not_abandon_a_sale_in_progress() {
    let w = World::new();
    let (listing, swap) = w.to_deposit(2.0).await;
    w.seller.cancel_listing(&listing.id).await.unwrap();
    w.chain.mine(1);
    w.buyer.tick().await;
    w.buyer.tick().await;
    w.seller.tick().await;
    assert_eq!(w.seller_swap().state, SellerState::Completed);
    assert_eq!(w.ln.state_of(&swap.htlc.payment_hash), Some(InvoiceState::Settled));
}

/// Two listings for one asset: while the second is selling what the first
/// would need, the first must wait rather than end for good. Ending is
/// irreversible, and that sale can still fall through and hand the asset back.
#[tokio::test]
async fn a_listing_waits_while_another_sells_the_same_asset() {
    let w = World::new();
    let mut new = World::new_listing();
    new.min_quantity = 60.0;
    new.max_quantity = 60.0;
    new.sats_per_unit = 10.0;
    let big = w.seller.create_listing(new).await.unwrap();

    // A sale of 60 out of the 100 the wallet holds, taken to the last step.
    let swap = w.buy(&big, 60.0).await;
    w.pump().await;
    assert!(w.ln.pay_in_full(&swap.htlc.payment_hash));
    w.seller.tick().await;
    w.chain.mine(1);
    w.buyer.tick().await;
    w.buyer.tick().await;

    // Before that sale is wrapped up, a second listing starts selling the
    // other 40.
    let mut second = World::new_listing();
    second.min_quantity = 40.0;
    second.max_quantity = 40.0;
    second.sats_per_unit = 10.0;
    let small = w.seller.create_listing(second).await.unwrap();
    w.buy(&small, 40.0).await;
    w.pump().await;
    assert_eq!(w.listing(&big.id).status, ListingStatus::Active, "the first sale has not been wrapped up yet");

    // The first listing cannot fill another order of 60, and what is left is
    // spoken for. That is not the same as being gone.
    w.seller.tick().await;
    w.chain.mine(1);
    w.seller.tick().await;
    let after = w.listing(&big.id);
    assert_eq!(after.status, ListingStatus::Active, "waiting, not finished");
    assert!(after.note.as_deref().is_some_and(|note| note.contains("Waiting for")), "{:?}", after.note);
    assert_eq!(w.listing(&small.id).status, ListingStatus::Active);
}

#[tokio::test]
async fn listing_ends_as_sold_out_instead_of_offering_what_it_cannot_deliver() {
    let w = World::new();
    let mut new = World::new_listing();
    new.min_quantity = 60.0;
    new.max_quantity = 60.0;
    new.sats_per_unit = 10.0;
    let listing = w.seller.create_listing(new).await.unwrap();
    let swap = w.buy(&listing, 60.0).await;
    w.pump().await;
    assert!(w.ln.pay_in_full(&swap.htlc.payment_hash));
    w.seller.tick().await;
    w.chain.mine(1);
    w.buyer.tick().await;
    w.buyer.tick().await;
    w.seller.tick().await;
    w.chain.mine(1);
    w.seller.tick().await;
    assert_eq!(w.seller_swap().state, SellerState::Completed);
    // 40 left, but the listing sells in lots of 60: there is nothing more it
    // can sell, so it ends rather than staying up with no offer behind it.
    let after = w.listing(&listing.id);
    assert_eq!(after.status, ListingStatus::SoldOut);
    assert!(after.current_offer_id.is_none() && after.note.is_none());
    assert_eq!(w.transport.offers.lock().unwrap().len(), 1);
    // It stays ended, and is not offered again even if stock arrives later.
    w.chain.fund_asset(&w.wallet.address(), "TICKET", 100 * COIN, 0);
    w.chain.mine(1);
    w.seller.tick().await;
    assert_eq!(w.listing(&listing.id).status, ListingStatus::SoldOut);
    assert_eq!(w.transport.offers.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn dismissed_purchase_is_still_claimed_if_it_was_paid() {
    let w = World::new();
    let (_, swap) = w.to_invoice(2.0).await;
    // The user closes the purchase thinking it failed, but the wallet did pay.
    w.buyer.dismiss(&swap.id).await.unwrap();
    assert!(w.ln.pay_in_full(&swap.htlc.payment_hash));
    w.seller.tick().await;
    w.chain.mine(1);
    w.buyer.tick().await;
    w.buyer.tick().await;
    w.chain.mine(1);
    w.buyer.tick().await;
    let done = w.buyer_swap(&swap.id);
    assert!(done.dismissed);
    assert_eq!(done.state, BuyerState::Completed);
}

// ------------------------------------------- recovery without the application ---

#[tokio::test]
async fn manual_claim_from_seed_and_database() {
    let w = World::new();
    let (_, swap) = w.to_deposit(2.0).await;
    // The app saw the deposit, then the machine was lost. Seed and database survive.
    w.buyer.tick().await;
    let record = w.buyer_swap(&swap.id);
    assert_eq!(record.state, BuyerState::DepositSeen);
    w.chain.mine(1);

    let seed = Seed::from_hex(BUYER_SEED).unwrap();
    let claim = crate::recovery::buyer_claim(&seed, &record, 5_000).unwrap();
    w.chain.broadcast(&claim).await.unwrap();
    w.chain.mine(1);
    assert_eq!(w.chain.asset_balance(&w.dest, "TICKET"), 2 * COIN);
    // The seller's application, still running, sees the claim and is paid.
    w.seller.tick().await;
    assert_eq!(w.seller_swap().state, SellerState::Completed);

    // The wrong seed is detected rather than producing a useless transaction.
    let wrong = Seed::from_hex(&"99".repeat(32)).unwrap();
    assert!(crate::recovery::buyer_claim(&wrong, &record, 5_000).unwrap_err().to_string().contains("not the one"));
    // A purchase with no recorded deposit has nothing to claim.
    let mut no_deposit = record.clone();
    no_deposit.funding = None;
    assert!(crate::recovery::buyer_claim(&seed, &no_deposit, 5_000).is_err());
}

#[tokio::test]
async fn manual_refund_from_seed_and_database() {
    let w = World::new();
    let (_, swap) = w.to_deposit(3.0).await;
    w.chain.mine(1);
    let sale = w.seller_swap();
    let seed = Seed::from_hex(SELLER_SEED).unwrap();
    let home = w.wallet.address();
    let refund = crate::recovery::seller_refund(&seed, &sale, &home, 5_000).unwrap();

    // Not before the deadline.
    assert!(w.chain.broadcast(&refund).await.is_err());
    w.chain.mine_empty(swap.htlc.timelock - w.chain.height());
    w.chain.broadcast(&refund).await.unwrap();
    w.chain.mine(1);
    assert_eq!(w.chain.asset_balance(&home, "TICKET"), 100 * COIN);

    let wrong = Seed::from_hex(&"99".repeat(32)).unwrap();
    assert!(crate::recovery::seller_refund(&wrong, &sale, &home, 5_000).unwrap_err().to_string().contains("not the one"));
}

#[tokio::test]
async fn clock_sanity() {
    let c = ManualClock::new(5);
    c.advance(10);
    assert_eq!(c.now(), 15);
}
