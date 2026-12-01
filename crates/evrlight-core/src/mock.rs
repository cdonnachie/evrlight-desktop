//! In-memory stand-ins for the outside world. **Not real networks.**
//!
//! Compiled only for tests (or with the `mock` feature). Nothing here is
//! reachable from the desktop application's production paths.
//!
//! The mock chain is deliberately strict: it checks signatures, the HTLC
//! script's two branches, lock times and asset conservation, so that a
//! transaction the engines build incorrectly fails here the way it would on
//! Evrmore.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

use async_trait::async_trait;
use bitcoin::absolute::LockTime;
use bitcoin::hashes::{hash160, Hash};
use bitcoin::script::{Instruction, ScriptBuf};
use bitcoin::secp256k1::{PublicKey, SecretKey};
use bitcoin::transaction::Version;
use bitcoin::{Amount, OutPoint, Transaction, TxOut, Txid};

use crate::buyer::{BuyerSwap, BuyerTransport};
use crate::clock::Clock;
use crate::error::{Error, Result};
use crate::evr::address::{Address, AddressKind};
use crate::evr::asset::{self, OutputScript};
use crate::evr::chain::{AssetInfo, BroadcastOutcome, ChainSource, TxInfo, FALLBACK_FEE_RATE};
use crate::evr::htlc::HtlcParams;
use crate::evr::tx::{self, SpendableOutput};
use crate::evr::wallet::SellerWallet;
use crate::keys::public_key_of;
use crate::ln::invoice::make_test_invoice;
use crate::ln::{Capacity, HoldInvoiceRequest, InvoiceState, InvoiceStatus, Lightning, NodeInfo};
use crate::network::Network;
use crate::protocol::messages::{AcceptMessage, Reply};
use crate::protocol::offer::Offer;
use crate::seller::{Listing, SellerTransport, StatusNote};

// ---------------------------------------------------------------- chain ---

struct ChainState {
    height: u32,
    /// Transaction and the height it confirmed at (`None` = mempool).
    txs: HashMap<Txid, (Transaction, Option<u32>)>,
    spent: HashMap<OutPoint, Txid>,
    assets: HashMap<String, AssetInfo>,
    fee_rate: u64,
    offline: bool,
    fail_broadcasts: u32,
    counter: u32,
}

pub struct MockChain {
    network: Network,
    state: Mutex<ChainState>,
}

impl MockChain {
    pub fn new(network: Network, height: u32) -> Self {
        MockChain {
            network,
            state: Mutex::new(ChainState {
                height,
                txs: HashMap::new(),
                spent: HashMap::new(),
                assets: HashMap::new(),
                fee_rate: FALLBACK_FEE_RATE,
                offline: false,
                fail_broadcasts: 0,
                counter: 0,
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, ChainState> {
        self.state.lock().unwrap()
    }

    /// Create a confirmed output out of thin air (a faucet).
    fn mint(&self, script: Vec<u8>, value: u64) -> SpendableOutput {
        let mut s = self.lock();
        s.counter += 1;
        // A unique, input-less transaction; the lock time makes each one distinct.
        let tx = Transaction {
            version: Version::TWO,
            lock_time: LockTime::from_consensus(s.counter),
            input: vec![],
            output: vec![TxOut { value: Amount::from_sat(value), script_pubkey: ScriptBuf::from_bytes(script.clone()) }],
        };
        let txid = tx.compute_txid();
        let height = s.height;
        s.txs.insert(txid, (tx, Some(height)));
        SpendableOutput { txid, vout: 0, value, script_pubkey: script }
    }

    pub fn fund_evr(&self, address: &Address, value: u64) -> SpendableOutput {
        self.mint(address.script_pubkey(), value)
    }

    pub fn fund_asset(&self, address: &Address, name: &str, amount: u64, units: u8) -> SpendableOutput {
        self.lock().assets.insert(name.to_string(), AssetInfo { name: name.to_string(), units, toll_amount: 0 });
        self.mint(asset::transfer_script(&address.script_pubkey(), name, amount).unwrap(), 0)
    }

    pub fn set_asset_toll(&self, name: &str, toll: u64) {
        if let Some(a) = self.lock().assets.get_mut(name) {
            a.toll_amount = toll;
        }
    }

    /// Mine `n` blocks; the first includes everything in the mempool.
    pub fn mine(&self, n: u32) {
        let mut s = self.lock();
        let next = s.height + 1;
        for (_, confirmed) in s.txs.values_mut() {
            if confirmed.is_none() {
                *confirmed = Some(next);
            }
        }
        s.height += n;
    }

    /// Mine `n` blocks that include nothing (congestion, or a stuck transaction).
    pub fn mine_empty(&self, n: u32) {
        self.lock().height += n;
    }

    pub fn height(&self) -> u32 {
        self.lock().height
    }

    pub fn set_offline(&self, offline: bool) {
        self.lock().offline = offline;
    }

    /// Make the next `n` broadcasts fail with a network error.
    pub fn fail_next_broadcasts(&self, n: u32) {
        self.lock().fail_broadcasts = n;
    }

    pub fn set_fee_rate(&self, rate: u64) {
        self.lock().fee_rate = rate;
    }

    /// Remove a transaction as if it was evicted or reorganised away.
    pub fn drop_tx(&self, txid: &Txid) {
        let mut s = self.lock();
        if let Some((tx, _)) = s.txs.remove(txid) {
            for input in &tx.input {
                s.spent.remove(&input.previous_output);
            }
        }
    }

    pub fn mempool(&self) -> Vec<Txid> {
        self.lock().txs.iter().filter(|(_, (_, h))| h.is_none()).map(|(id, _)| *id).collect()
    }

    pub fn confirmations(&self, txid: &Txid) -> Option<u32> {
        let s = self.lock();
        s.txs.get(txid).map(|(_, h)| h.map(|h| s.height - h + 1).unwrap_or(0))
    }

    pub fn tx(&self, txid: &Txid) -> Option<Transaction> {
        self.lock().txs.get(txid).map(|(t, _)| t.clone())
    }

    /// Unspent outputs locked to `address` (with or without an asset suffix).
    pub fn utxos_of(&self, address: &Address, confirmed_only: bool) -> Vec<SpendableOutput> {
        let s = self.lock();
        let mut out = Vec::new();
        for (txid, (tx, height)) in &s.txs {
            if confirmed_only && height.is_none() {
                continue;
            }
            for (i, o) in tx.output.iter().enumerate() {
                let Ok(parsed) = OutputScript::parse(o.script_pubkey.as_bytes()) else { continue };
                if parsed.kind != address.kind || parsed.hash != address.hash {
                    continue;
                }
                let outpoint = OutPoint { txid: *txid, vout: i as u32 };
                if s.spent.contains_key(&outpoint) {
                    continue;
                }
                out.push(SpendableOutput {
                    txid: *txid,
                    vout: i as u32,
                    value: o.value.to_sat(),
                    script_pubkey: o.script_pubkey.to_bytes(),
                });
            }
        }
        out.sort_by_key(|u| (u.txid, u.vout));
        out
    }

    /// Asset holdings at an address, in base units.
    pub fn asset_balance(&self, address: &Address, name: &str) -> u64 {
        self.utxos_of(address, false)
            .iter()
            .filter_map(|u| OutputScript::parse(&u.script_pubkey).ok()?.asset)
            .filter(|a| a.name == name)
            .map(|a| a.amount)
            .sum()
    }

    fn validate(&self, s: &ChainState, tx: &Transaction) -> std::result::Result<(), String> {
        if tx.input.is_empty() || tx.output.is_empty() {
            return Err("bad-txns-empty".into());
        }
        let lock_time = tx.lock_time.to_consensus_u32();
        let all_final = tx.input.iter().all(|i| i.sequence.0 == 0xffff_ffff);
        if lock_time != 0 && !all_final && lock_time > s.height {
            return Err("non-final".into());
        }
        let mut evr_in: u64 = 0;
        let mut assets_in: HashMap<String, u64> = HashMap::new();
        for (index, input) in tx.input.iter().enumerate() {
            let prev = s
                .txs
                .get(&input.previous_output.txid)
                .and_then(|(t, _)| t.output.get(input.previous_output.vout as usize))
                .ok_or("missing-inputs")?;
            if let Some(by) = s.spent.get(&input.previous_output) {
                return Err(format!("txn-mempool-conflict (already spent by {by})"));
            }
            let parsed = OutputScript::parse(prev.script_pubkey.as_bytes()).map_err(|e| e.to_string())?;
            evr_in += prev.value.to_sat();
            if let Some(a) = &parsed.asset {
                *assets_in.entry(a.name.clone()).or_default() += a.amount;
            }
            let pushes: Vec<Vec<u8>> = input
                .script_sig
                .instructions()
                .map(|ins| match ins {
                    Ok(Instruction::PushBytes(b)) => Ok(b.as_bytes().to_vec()),
                    _ => Err("scriptsig-not-pushonly".to_string()),
                })
                .collect::<std::result::Result<_, _>>()?;
            match parsed.kind {
                AddressKind::P2pkh => {
                    if pushes.len() != 2 {
                        return Err("bad p2pkh scriptSig".into());
                    }
                    let pubkey = PublicKey::from_slice(&pushes[1]).map_err(|_| "bad pubkey")?;
                    if hash160::Hash::hash(&pushes[1]).to_byte_array() != parsed.hash {
                        return Err("pubkey hash mismatch".into());
                    }
                    tx::verify_input_signature(tx, index, prev.script_pubkey.as_bytes(), &pubkey).map_err(|e| e.to_string())?;
                }
                AddressKind::P2sh => {
                    if pushes.len() != 3 {
                        return Err("bad htlc scriptSig".into());
                    }
                    let redeem = &pushes[2];
                    if hash160::Hash::hash(redeem).to_byte_array() != parsed.hash {
                        return Err("redeem script hash mismatch".into());
                    }
                    let htlc = HtlcParams::from_redeem_script(redeem).map_err(|e| e.to_string())?;
                    if pushes[1].len() != 32 {
                        return Err("OP_EQUALVERIFY failed (secret must be 32 bytes)".into());
                    }
                    let key = if htlc.matches_preimage(&pushes[1]) {
                        htlc.buyer_pubkey
                    } else {
                        if lock_time < htlc.timelock || input.sequence.0 == 0xffff_ffff {
                            return Err("Locktime requirement not satisfied".into());
                        }
                        htlc.refund_pubkey
                    };
                    tx::verify_input_signature(tx, index, redeem, &key).map_err(|e| e.to_string())?;
                }
            }
        }
        let mut evr_out: u64 = 0;
        let mut assets_out: HashMap<String, u64> = HashMap::new();
        for o in &tx.output {
            evr_out += o.value.to_sat();
            let parsed = OutputScript::parse(o.script_pubkey.as_bytes()).map_err(|e| e.to_string())?;
            if let Some(a) = parsed.asset {
                if o.value.to_sat() != 0 {
                    return Err("asset output must carry zero EVR".into());
                }
                *assets_out.entry(a.name).or_default() += a.amount;
            }
        }
        if assets_in != assets_out {
            return Err("bad-txns-asset-amounts-mismatch".into());
        }
        if evr_out > evr_in {
            return Err("bad-txns-in-belowout".into());
        }
        let size = bitcoin::consensus::encode::serialize(tx).len() as u64;
        if evr_in - evr_out < size * crate::evr::chain::MIN_FEE_RATE {
            return Err("min relay fee not met".into());
        }
        Ok(())
    }
}

#[async_trait]
impl ChainSource for MockChain {
    async fn block_height(&self) -> Result<u32> {
        let s = self.lock();
        if s.offline {
            return Err(Error::transient("mock chain offline"));
        }
        Ok(s.height)
    }

    async fn fee_rate(&self) -> Result<u64> {
        let s = self.lock();
        if s.offline {
            return Err(Error::transient("mock chain offline"));
        }
        Ok(s.fee_rate)
    }

    async fn get_tx(&self, txid: &Txid) -> Result<Option<TxInfo>> {
        let s = self.lock();
        if s.offline {
            return Err(Error::transient("mock chain offline"));
        }
        Ok(s.txs.get(txid).map(|(tx, h)| TxInfo { tx: tx.clone(), confirmations: h.map(|h| s.height - h + 1).unwrap_or(0) }))
    }

    async fn address_txids(&self, address: &str) -> Result<Vec<Txid>> {
        let addr = Address::parse(address, self.network)?;
        let s = self.lock();
        if s.offline {
            return Err(Error::transient("mock chain offline"));
        }
        let mut ids: Vec<Txid> = s
            .txs
            .iter()
            .filter(|(_, (tx, _))| {
                tx.output.iter().any(|o| {
                    OutputScript::parse(o.script_pubkey.as_bytes()).is_ok_and(|p| p.kind == addr.kind && p.hash == addr.hash)
                })
            })
            .map(|(id, _)| *id)
            .collect();
        ids.sort();
        Ok(ids)
    }

    async fn is_unspent(&self, outpoint: &OutPoint) -> Result<bool> {
        let s = self.lock();
        if s.offline {
            return Err(Error::transient("mock chain offline"));
        }
        let exists = s.txs.get(&outpoint.txid).is_some_and(|(t, _)| (outpoint.vout as usize) < t.output.len());
        Ok(exists && !s.spent.contains_key(outpoint))
    }

    async fn find_spender(&self, outpoint: &OutPoint, _from_height: u32) -> Result<Option<Txid>> {
        let s = self.lock();
        if s.offline {
            return Err(Error::transient("mock chain offline"));
        }
        Ok(s.spent.get(outpoint).copied())
    }

    async fn broadcast(&self, tx: &Transaction) -> Result<BroadcastOutcome> {
        let mut s = self.lock();
        if s.offline {
            return Err(Error::transient("mock chain offline"));
        }
        if s.fail_broadcasts > 0 {
            s.fail_broadcasts -= 1;
            return Err(Error::transient("mock broadcast failure"));
        }
        let txid = tx.compute_txid();
        if s.txs.contains_key(&txid) {
            return Ok(BroadcastOutcome::AlreadyKnown(txid));
        }
        self.validate(&s, tx).map_err(|m| Error::rejected("Evrmore node", m))?;
        for input in &tx.input {
            s.spent.insert(input.previous_output, txid);
        }
        s.txs.insert(txid, (tx.clone(), None));
        Ok(BroadcastOutcome::Accepted(txid))
    }

    async fn asset_info(&self, name: &str) -> Result<Option<AssetInfo>> {
        let s = self.lock();
        if s.offline {
            return Err(Error::transient("mock chain offline"));
        }
        Ok(s.assets.get(name).cloned())
    }
}

// --------------------------------------------------------------- wallet ---

/// A single-key wallet living on a [`MockChain`].
pub struct MockWallet {
    chain: std::sync::Arc<MockChain>,
    key: SecretKey,
    address: Address,
    locked: Mutex<bool>,
    reserved: Mutex<Vec<OutPoint>>,
}

impl MockWallet {
    pub fn new(chain: std::sync::Arc<MockChain>, key: SecretKey, network: Network) -> Self {
        let address = Address::p2pkh_from_pubkey(&public_key_of(&key), network);
        MockWallet { chain, key, address, locked: Mutex::new(false), reserved: Mutex::new(Vec::new()) }
    }

    pub fn address(&self) -> Address {
        self.address.clone()
    }

    /// Simulate an encrypted wallet that has not been unlocked.
    pub fn set_locked(&self, locked: bool) {
        *self.locked.lock().unwrap() = locked;
    }

    pub fn reserved(&self) -> Vec<OutPoint> {
        self.reserved.lock().unwrap().clone()
    }

    fn spendable(&self) -> Vec<SpendableOutput> {
        self.chain.utxos_of(&self.address, true)
    }
}

#[async_trait]
impl SellerWallet for MockWallet {
    async fn evr_balance(&self) -> Result<u64> {
        Ok(self.evr_utxos().await?.iter().map(|u| u.value).sum())
    }

    async fn asset_balances(&self) -> Result<Vec<(String, u64)>> {
        let mut totals: HashMap<String, u64> = HashMap::new();
        // Unconfirmed outputs count too, as they do in Evrmore Core's `listmyassets`.
        for u in self.chain.utxos_of(&self.address, false) {
            if let Some(a) = OutputScript::parse(&u.script_pubkey)?.asset {
                *totals.entry(a.name).or_default() += a.amount;
            }
        }
        let mut out: Vec<_> = totals.into_iter().collect();
        out.sort();
        Ok(out)
    }

    async fn evr_utxos(&self) -> Result<Vec<SpendableOutput>> {
        Ok(self
            .spendable()
            .into_iter()
            .filter(|u| OutputScript::parse(&u.script_pubkey).is_ok_and(|p| p.asset.is_none()))
            .collect())
    }

    async fn asset_utxos(&self, asset_name: &str) -> Result<Vec<SpendableOutput>> {
        Ok(self
            .spendable()
            .into_iter()
            .filter(|u| OutputScript::parse(&u.script_pubkey).is_ok_and(|p| p.asset.is_some_and(|a| a.name == asset_name)))
            .collect())
    }

    async fn new_address(&self) -> Result<Address> {
        Ok(self.address.clone())
    }

    async fn sign(&self, unsigned: &Transaction, prevouts: &[SpendableOutput]) -> Result<Transaction> {
        if *self.locked.lock().unwrap() {
            return Err(Error::transient("the wallet is locked. Unlock it in Evrmore Core and the sale will continue"));
        }
        let mut tx = unsigned.clone();
        tx::sign_p2pkh_inputs(&mut tx, prevouts, &self.key)?;
        Ok(tx)
    }

    async fn set_reserved(&self, outpoints: &[OutPoint], reserved: bool) -> Result<()> {
        let mut r = self.reserved.lock().unwrap();
        if reserved {
            r.extend_from_slice(outpoints);
        } else {
            r.retain(|o| !outpoints.contains(o));
        }
        Ok(())
    }
}

// ------------------------------------------------------------ lightning ---

struct MockInvoice {
    state: InvoiceState,
    amount: u64,
    paid: u64,
    cltv: u32,
    expiry_height: Option<u32>,
}

struct LnState {
    invoices: HashMap<[u8; 32], MockInvoice>,
    block_height: u32,
    network: String,
    synced: bool,
    offline: bool,
    capacity: Option<Capacity>,
    settle_calls: u32,
}

/// Capacity as one announced channel that can receive `sats`, which is the
/// shape most tests want: a figure, with nothing to say about splitting.
fn one_channel(sats: u64) -> Capacity {
    Capacity { receivable_sats: sats, largest_single_sats: sats, sendable_sats: 0, unannounced_sats: 0, channels: 1 }
}

/// A fake Lightning node that implements the hold-invoice state machine.
pub struct MockLightning {
    network: Network,
    clock: std::sync::Arc<dyn Clock>,
    state: Mutex<LnState>,
}

impl MockLightning {
    pub fn new(network: Network, clock: std::sync::Arc<dyn Clock>) -> Self {
        MockLightning {
            network,
            clock,
            state: Mutex::new(LnState {
                invoices: HashMap::new(),
                block_height: 2_500_000,
                network: network.lnd_network_names()[0].to_string(),
                synced: true,
                offline: false,
                capacity: Some(one_channel(1_000_000)),
                settle_calls: 0,
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, LnState> {
        self.state.lock().unwrap()
    }

    /// Simulate the buyer's wallet paying `amount` to the invoice for `hash`.
    /// Returns false if the invoice cannot be paid.
    pub fn pay(&self, hash: &[u8; 32], amount: u64) -> bool {
        let mut s = self.lock();
        let height = s.block_height;
        match s.invoices.get_mut(hash) {
            Some(inv) if inv.state == InvoiceState::Open => {
                inv.state = InvoiceState::Accepted;
                inv.paid = amount;
                inv.expiry_height = Some(height + inv.cltv + 3);
                true
            }
            _ => false,
        }
    }

    /// Pay the invoice in full.
    pub fn pay_in_full(&self, hash: &[u8; 32]) -> bool {
        let amount = self.lock().invoices.get(hash).map(|i| i.amount);
        amount.is_some_and(|a| self.pay(hash, a))
    }

    /// Advance the Bitcoin chain; held payments past their expiry are failed
    /// back, as a real node does to avoid a channel closure.
    pub fn mine_bitcoin(&self, blocks: u32) {
        let mut s = self.lock();
        s.block_height += blocks;
        let height = s.block_height;
        for inv in s.invoices.values_mut() {
            // LND 0.21 releases a held payment when 18 blocks remain.
            if inv.state == InvoiceState::Accepted && inv.expiry_height.is_some_and(|e| height + 18 >= e) {
                inv.state = InvoiceState::Canceled;
                inv.paid = 0;
                inv.expiry_height = None;
            }
        }
    }

    pub fn state_of(&self, hash: &[u8; 32]) -> Option<InvoiceState> {
        self.lock().invoices.get(hash).map(|i| i.state)
    }

    pub fn invoice_count(&self) -> usize {
        self.lock().invoices.len()
    }

    pub fn settle_calls(&self) -> u32 {
        self.lock().settle_calls
    }

    pub fn set_offline(&self, offline: bool) {
        self.lock().offline = offline;
    }

    pub fn set_network(&self, name: &str) {
        self.lock().network = name.to_string();
    }

    /// Set what the node can receive, as a single announced channel.
    pub fn set_receivable(&self, sats: Option<u64>) {
        self.lock().capacity = sats.map(one_channel);
    }

    pub fn set_capacity(&self, capacity: Option<Capacity>) {
        self.lock().capacity = capacity;
    }

    fn check_online(s: &LnState) -> Result<()> {
        if s.offline {
            return Err(Error::transient("mock lightning node offline"));
        }
        Ok(())
    }
}

#[async_trait]
impl Lightning for MockLightning {
    async fn info(&self) -> Result<NodeInfo> {
        let s = self.lock();
        Self::check_online(&s)?;
        Ok(NodeInfo {
            pubkey: "02".to_string() + &"ab".repeat(32),
            alias: "mock".into(),
            network: s.network.clone(),
            block_height: s.block_height,
            synced_to_chain: s.synced,
            best_header_timestamp: self.clock.now(),
            version: "mock".into(),
        })
    }

    async fn capacity(&self) -> Result<Option<Capacity>> {
        let s = self.lock();
        Self::check_online(&s)?;
        Ok(s.capacity)
    }

    async fn add_hold_invoice(&self, req: &HoldInvoiceRequest) -> Result<String> {
        let mut s = self.lock();
        Self::check_online(&s)?;
        if s.invoices.contains_key(&req.payment_hash) {
            return Err(Error::rejected("Lightning node", "invoice with payment hash already exists"));
        }
        s.invoices.insert(
            req.payment_hash,
            MockInvoice { state: InvoiceState::Open, amount: req.amount_sats, paid: 0, cltv: req.cltv_expiry_blocks, expiry_height: None },
        );
        Ok(make_test_invoice(
            self.network,
            &req.payment_hash,
            Some(req.amount_sats * 1000),
            self.clock.now(),
            req.expiry_secs as u64,
            req.cltv_expiry_blocks as u64,
        ))
    }

    async fn lookup_invoice(&self, payment_hash: &[u8; 32]) -> Result<Option<InvoiceStatus>> {
        let s = self.lock();
        Self::check_online(&s)?;
        Ok(s.invoices.get(payment_hash).map(|i| InvoiceStatus {
            state: i.state,
            amount_paid_sats: i.paid,
            htlc_expiry_height: i.expiry_height,
        }))
    }

    async fn settle_invoice(&self, preimage: &[u8; 32]) -> Result<()> {
        let mut s = self.lock();
        Self::check_online(&s)?;
        s.settle_calls += 1;
        let hash = crate::evr::htlc::payment_hash_of(preimage);
        match s.invoices.get_mut(&hash) {
            Some(inv) if inv.state == InvoiceState::Accepted => {
                inv.state = InvoiceState::Settled;
                inv.expiry_height = None;
                Ok(())
            }
            Some(inv) if inv.state == InvoiceState::Settled => Ok(()),
            Some(_) => Err(Error::rejected("Lightning node", "invoice is not in a settleable state")),
            None => Err(Error::rejected("Lightning node", "unable to locate invoice")),
        }
    }

    async fn cancel_invoice(&self, payment_hash: &[u8; 32]) -> Result<()> {
        let mut s = self.lock();
        Self::check_online(&s)?;
        match s.invoices.get_mut(payment_hash) {
            Some(inv) if inv.state == InvoiceState::Settled => {
                Err(Error::rejected("Lightning node", "invoice already settled"))
            }
            Some(inv) => {
                inv.state = InvoiceState::Canceled;
                inv.paid = 0;
                inv.expiry_height = None;
                Ok(())
            }
            None => Ok(()),
        }
    }
}

// ------------------------------------------------------------ transport ---

#[derive(Clone, Debug)]
pub enum Envelope {
    Accept { listing_pubkey: String, buyer_pubkey: String, message: AcceptMessage },
    Reply { buyer_pubkey: String, reply: Reply },
}

/// A message queue standing in for Nostr. Messages only move when the test
/// delivers them, which makes loss, duplication and reordering scriptable.
#[derive(Default)]
pub struct MockTransport {
    pub queue: Mutex<VecDeque<Envelope>>,
    pub offers: Mutex<Vec<Offer>>,
    pub statuses: Mutex<Vec<(String, StatusNote)>>,
    pub fail_sends: Mutex<u32>,
}

impl MockTransport {
    pub fn take_all(&self) -> Vec<Envelope> {
        self.queue.lock().unwrap().drain(..).collect()
    }

    pub fn latest_offer(&self) -> Option<Offer> {
        self.offers.lock().unwrap().last().cloned()
    }

    pub fn notes_for(&self, offer_id: &str) -> Vec<StatusNote> {
        self.statuses.lock().unwrap().iter().filter(|(id, _)| id == offer_id).map(|(_, n)| *n).collect()
    }

    fn maybe_fail(&self) -> Result<()> {
        let mut f = self.fail_sends.lock().unwrap();
        if *f > 0 {
            *f -= 1;
            return Err(Error::transient("mock relay unreachable"));
        }
        Ok(())
    }
}

#[async_trait]
impl BuyerTransport for MockTransport {
    async fn send_accept(&self, swap: &BuyerSwap, _nostr_key: &SecretKey, message: &AcceptMessage) -> Result<()> {
        self.maybe_fail()?;
        self.queue.lock().unwrap().push_back(Envelope::Accept {
            listing_pubkey: swap.service_pubkey.clone(),
            buyer_pubkey: swap.nostr_pubkey.clone(),
            message: message.clone(),
        });
        Ok(())
    }
}

#[async_trait]
impl SellerTransport for MockTransport {
    async fn publish_offer(&self, _listing: &Listing, offer: &Offer) -> Result<Option<String>> {
        self.maybe_fail()?;
        self.offers.lock().unwrap().push(offer.clone());
        Ok(Some(format!("event-{}", self.offers.lock().unwrap().len())))
    }

    async fn publish_status(&self, _listing: &Listing, offer: &Offer, note: StatusNote, _buyer: Option<&str>) -> Result<()> {
        self.statuses.lock().unwrap().push((offer.offer_id.clone(), note));
        Ok(())
    }

    async fn send_reply(&self, _listing: &Listing, buyer_pubkey: &str, reply: &Reply) -> Result<()> {
        self.maybe_fail()?;
        self.queue.lock().unwrap().push_back(Envelope::Reply { buyer_pubkey: buyer_pubkey.to_string(), reply: reply.clone() });
        Ok(())
    }
}
