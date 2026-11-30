//! Building, signing and inspecting the three EvrLight transactions:
//! funding (seller), sweep (buyer) and refund (seller).

use bitcoin::absolute::LockTime;
use bitcoin::consensus::encode;
use bitcoin::script::{Builder, Instruction, PushBytesBuf, Script, ScriptBuf};
use bitcoin::secp256k1::{ecdsa, Message, PublicKey, Secp256k1, SecretKey};
use bitcoin::sighash::{EcdsaSighashType, SighashCache};
use bitcoin::transaction::Version;
use bitcoin::{Amount, OutPoint, Sequence, Transaction, TxIn, TxOut, Txid, Witness};
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::evr::address::{Address, AddressKind};
use crate::evr::asset::{self, AssetKind, OutputScript};
use crate::evr::htlc::HtlcParams;
use crate::network::Network;

/// Change below this is left to the miner instead of creating an output.
/// Set well above Evrmore's relay dust level.
pub const DUST_LIMIT: u64 = 1_000_000;

/// Upper bound on the fee of any single transaction this code will sign (1 EVR).
pub const MAX_ABSOLUTE_FEE: u64 = 100_000_000;

/// Sequence used on HTLC spends. Non-final, so `nLockTime` is enforced.
const HTLC_SPEND_SEQUENCE: u32 = 0xffff_fffe;

pub fn tx_from_hex(hex_str: &str) -> Result<Transaction> {
    let bytes = hex::decode(hex_str.trim())?;
    encode::deserialize(&bytes).map_err(|e| Error::validation(format!("undecodable transaction: {e}")))
}

pub fn tx_to_hex(tx: &Transaction) -> String {
    encode::serialize_hex(tx)
}

/// A wallet output that can fund an HTLC.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpendableOutput {
    pub txid: Txid,
    pub vout: u32,
    /// EVR value in base units.
    pub value: u64,
    #[serde(with = "hex_bytes")]
    pub script_pubkey: Vec<u8>,
}

impl SpendableOutput {
    pub fn outpoint(&self) -> OutPoint {
        OutPoint { txid: self.txid, vout: self.vout }
    }
}

/// The two HTLC outputs created by a funding transaction.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HtlcOutputs {
    pub txid: Txid,
    pub evr_vout: u32,
    pub evr_value: u64,
    pub asset_vout: u32,
    pub asset_name: String,
    pub asset_amount: u64,
}

impl HtlcOutputs {
    pub fn evr_outpoint(&self) -> OutPoint {
        OutPoint { txid: self.txid, vout: self.evr_vout }
    }
    pub fn asset_outpoint(&self) -> OutPoint {
        OutPoint { txid: self.txid, vout: self.asset_vout }
    }
}

pub struct FundingRequest<'a> {
    pub network: Network,
    pub htlc: &'a HtlcParams,
    pub asset_name: &'a str,
    pub asset_amount: u64,
    pub evr_amount: u64,
    /// Candidate plain EVR outputs.
    pub evr_utxos: &'a [SpendableOutput],
    /// Candidate outputs holding `asset_name`.
    pub asset_utxos: &'a [SpendableOutput],
    pub change_address: &'a Address,
    /// Base units per byte.
    pub fee_rate: u64,
}

#[derive(Clone, Debug)]
pub struct FundingPlan {
    pub unsigned_tx: Transaction,
    /// The outputs being spent, in input order.
    pub inputs: Vec<SpendableOutput>,
    pub evr_vout: u32,
    pub asset_vout: u32,
    pub evr_amount: u64,
    pub asset_name: String,
    pub asset_amount: u64,
    pub fee: u64,
}

impl FundingPlan {
    /// The contract outputs as they appear in the *signed* transaction.
    ///
    /// Legacy transaction ids cover the signatures, so the id is only known
    /// once the wallet has signed.
    pub fn htlc_outputs(&self, signed: &Transaction) -> HtlcOutputs {
        HtlcOutputs {
            txid: signed.compute_txid(),
            evr_vout: self.evr_vout,
            evr_value: self.evr_amount,
            asset_vout: self.asset_vout,
            asset_name: self.asset_name.clone(),
            asset_amount: self.asset_amount,
        }
    }
}

/// Choose inputs and build the unsigned funding transaction.
///
/// Output order follows the reference: EVR leg, asset leg, asset change, EVR change.
pub fn build_funding_tx(req: &FundingRequest<'_>) -> Result<FundingPlan> {
    asset::validate_asset_name(req.asset_name)?;
    if req.asset_amount == 0 || req.evr_amount < DUST_LIMIT {
        return Err(Error::validation("funding amounts are too small"));
    }
    let htlc_script = req.htlc.address(req.network)?.script_pubkey();

    // Asset inputs: largest first until the sale quantity is covered.
    let mut asset_candidates: Vec<(u64, &SpendableOutput)> = Vec::new();
    for u in req.asset_utxos {
        let parsed = OutputScript::parse(&u.script_pubkey)?;
        match parsed.asset {
            Some(a) if a.name == req.asset_name && a.kind != AssetKind::Owner => asset_candidates.push((a.amount, u)),
            _ => return Err(Error::internal("asset input does not hold the asset being sold")),
        }
    }
    asset_candidates.sort_by(|a, b| b.0.cmp(&a.0));
    let mut asset_inputs = Vec::new();
    let mut asset_total: u64 = 0;
    for (amount, u) in asset_candidates {
        if asset_total >= req.asset_amount {
            break;
        }
        asset_total += amount;
        asset_inputs.push(u.clone());
    }
    if asset_total < req.asset_amount {
        return Err(Error::validation(format!(
            "the wallet holds {} {} in spendable outputs but {} are needed",
            crate::evr::format_units(asset_total),
            req.asset_name,
            crate::evr::format_units(req.asset_amount)
        )));
    }
    let asset_change = asset_total - req.asset_amount;

    // EVR inputs: largest first until amount plus fee is covered.
    let mut evr_candidates: Vec<&SpendableOutput> = Vec::new();
    for u in req.evr_utxos {
        if OutputScript::parse(&u.script_pubkey)?.asset.is_none() {
            evr_candidates.push(u);
        }
    }
    evr_candidates.sort_by(|a, b| b.value.cmp(&a.value));

    let suffix = asset::transfer_suffix_len(req.asset_name);
    let fixed_size = 10
        + asset_inputs.len() * 148
        + 32                       // EVR HTLC output
        + 32 + suffix              // asset HTLC output
        + if asset_change > 0 { 34 + suffix } else { 0 }
        + 34; // EVR change (assumed present)
    let mut evr_inputs: Vec<SpendableOutput> = Vec::new();
    let mut evr_total: u64 = 0;
    let mut fee = 0u64;
    let mut covered = false;
    for u in evr_candidates {
        evr_inputs.push(u.clone());
        evr_total += u.value;
        fee = (fixed_size + evr_inputs.len() * 148) as u64 * req.fee_rate;
        if evr_total >= req.evr_amount + fee {
            covered = true;
            break;
        }
    }
    if !covered {
        return Err(Error::validation(format!(
            "not enough spendable EVR: need {} plus about {} in fees, have {}",
            crate::evr::format_units(req.evr_amount),
            crate::evr::format_units(fee.max(fixed_size as u64 * req.fee_rate)),
            crate::evr::format_units(evr_total)
        )));
    }
    let mut evr_change = evr_total - req.evr_amount - fee;
    if evr_change < DUST_LIMIT {
        fee += evr_change;
        evr_change = 0;
    }
    if fee > MAX_ABSOLUTE_FEE {
        return Err(Error::validation("funding fee would exceed the safety limit"));
    }

    let change_script = req.change_address.script_pubkey();
    let mut outputs = vec![
        TxOut { value: Amount::from_sat(req.evr_amount), script_pubkey: ScriptBuf::from_bytes(htlc_script.clone()) },
        TxOut {
            value: Amount::ZERO,
            script_pubkey: ScriptBuf::from_bytes(asset::transfer_script(&htlc_script, req.asset_name, req.asset_amount)?),
        },
    ];
    if asset_change > 0 {
        outputs.push(TxOut {
            value: Amount::ZERO,
            script_pubkey: ScriptBuf::from_bytes(asset::transfer_script(&change_script, req.asset_name, asset_change)?),
        });
    }
    if evr_change > 0 {
        outputs.push(TxOut { value: Amount::from_sat(evr_change), script_pubkey: ScriptBuf::from_bytes(change_script) });
    }

    let inputs: Vec<SpendableOutput> = evr_inputs.into_iter().chain(asset_inputs).collect();
    let tx = Transaction {
        version: Version::TWO,
        lock_time: LockTime::ZERO,
        input: inputs
            .iter()
            .map(|u| TxIn {
                previous_output: u.outpoint(),
                script_sig: ScriptBuf::new(),
                sequence: Sequence::MAX,
                witness: Witness::new(),
            })
            .collect(),
        output: outputs,
    };
    Ok(FundingPlan {
        unsigned_tx: tx,
        inputs,
        evr_vout: 0,
        asset_vout: 1,
        evr_amount: req.evr_amount,
        asset_name: req.asset_name.to_string(),
        asset_amount: req.asset_amount,
        fee,
    })
}

fn legacy_sighash(tx: &Transaction, index: usize, script_code: &[u8]) -> Result<Message> {
    let cache = SighashCache::new(tx);
    let hash = cache
        .legacy_signature_hash(index, Script::from_bytes(script_code), EcdsaSighashType::All.to_u32())
        .map_err(|e| Error::internal(format!("sighash: {e}")))?;
    Ok(Message::from_digest(*hash.as_ref()))
}

fn sign_input(tx: &Transaction, index: usize, script_code: &[u8], key: &SecretKey) -> Result<Vec<u8>> {
    let secp = Secp256k1::signing_only();
    let msg = legacy_sighash(tx, index, script_code)?;
    let sig = secp.sign_ecdsa(&msg, key);
    let mut bytes = sig.serialize_der().to_vec();
    bytes.push(EcdsaSighashType::All.to_u32() as u8);
    Ok(bytes)
}

fn push(bytes: &[u8]) -> Result<PushBytesBuf> {
    PushBytesBuf::try_from(bytes.to_vec()).map_err(|_| Error::internal("script push too large"))
}

/// Sign every input of `tx` as pay-to-pubkey-hash with a single key.
///
/// Used by the in-process wallet (tests and local development). The script
/// code for an asset-carrying input is the full previous locking script,
/// suffix included; this is checked against real testnet signatures in the
/// unit tests.
pub fn sign_p2pkh_inputs(tx: &mut Transaction, prevouts: &[SpendableOutput], key: &SecretKey) -> Result<()> {
    if prevouts.len() != tx.input.len() {
        return Err(Error::internal("prevout count does not match inputs"));
    }
    let secp = Secp256k1::signing_only();
    let pubkey = PublicKey::from_secret_key(&secp, key);
    let mut sigs = Vec::with_capacity(tx.input.len());
    for (i, prev) in prevouts.iter().enumerate() {
        if tx.input[i].previous_output != prev.outpoint() {
            return Err(Error::internal("prevouts are not in input order"));
        }
        sigs.push(sign_input(tx, i, &prev.script_pubkey, key)?);
    }
    for (i, sig) in sigs.into_iter().enumerate() {
        tx.input[i].script_sig =
            Builder::new().push_slice(push(&sig)?).push_slice(push(&pubkey.serialize())?).into_script();
    }
    Ok(())
}

/// Approximate serialized size of a sweep or refund paying to `dest`.
pub fn htlc_spend_size(asset_name: &str, dest: AddressKind) -> usize {
    let dest_len = match dest {
        AddressKind::P2pkh => 25,
        AddressKind::P2sh => 23,
    };
    // Per input: outpoint 36, script length 3, signature push 74, secret push 33,
    // redeem script push about 119, sequence 4.
    let input = 36 + 3 + 74 + 33 + 119 + 4;
    10 + 2 * input + (9 + dest_len) + (9 + dest_len + asset::transfer_suffix_len(asset_name))
}

fn build_htlc_spend(
    htlc: &HtlcParams,
    outs: &HtlcOutputs,
    dest: &Address,
    secret_push: &[u8; 32],
    key: &SecretKey,
    lock_time: u32,
    fee: u64,
) -> Result<Transaction> {
    if fee == 0 || fee > MAX_ABSOLUTE_FEE {
        return Err(Error::validation("fee is outside the allowed range"));
    }
    if fee > outs.evr_value {
        return Err(Error::validation(
            "the EVR bundled with this purchase is too small to pay the network fee for claiming it",
        ));
    }
    let redeem = htlc.redeem_script()?;
    let dest_script = dest.script_pubkey();
    let remainder = outs.evr_value - fee;

    let mut output = Vec::with_capacity(2);
    // When what is left after the fee would be dust, it all goes to the fee and
    // only the asset output is created.
    if remainder >= DUST_LIMIT {
        output.push(TxOut { value: Amount::from_sat(remainder), script_pubkey: ScriptBuf::from_bytes(dest_script.clone()) });
    }
    output.push(TxOut {
        value: Amount::ZERO,
        script_pubkey: ScriptBuf::from_bytes(asset::transfer_script(&dest_script, &outs.asset_name, outs.asset_amount)?),
    });

    let txin = |outpoint| TxIn {
        previous_output: outpoint,
        script_sig: ScriptBuf::new(),
        sequence: Sequence(HTLC_SPEND_SEQUENCE),
        witness: Witness::new(),
    };
    let mut tx = Transaction {
        version: Version::TWO,
        lock_time: LockTime::from_consensus(lock_time),
        input: vec![txin(outs.evr_outpoint()), txin(outs.asset_outpoint())],
        output,
    };
    let sig0 = sign_input(&tx, 0, &redeem, key)?;
    let sig1 = sign_input(&tx, 1, &redeem, key)?;
    for (i, sig) in [sig0, sig1].into_iter().enumerate() {
        tx.input[i].script_sig = Builder::new()
            .push_slice(push(&sig)?)
            .push_slice(push(secret_push)?)
            .push_slice(push(&redeem)?)
            .into_script();
    }
    Ok(tx)
}

/// Build the buyer's claim. Broadcasting it reveals `preimage`.
pub fn build_sweep_tx(
    htlc: &HtlcParams,
    outs: &HtlcOutputs,
    dest: &Address,
    preimage: &[u8; 32],
    buyer_key: &SecretKey,
    fee: u64,
) -> Result<Transaction> {
    let secp = Secp256k1::signing_only();
    if PublicKey::from_secret_key(&secp, buyer_key) != htlc.buyer_pubkey {
        return Err(Error::internal("claim key does not match the contract"));
    }
    if !htlc.matches_preimage(preimage) {
        return Err(Error::internal("secret does not match the contract's payment hash"));
    }
    build_htlc_spend(htlc, outs, dest, preimage, buyer_key, 0, fee)
}

/// Build the seller's refund, valid from block `htlc.timelock`.
pub fn build_refund_tx(
    htlc: &HtlcParams,
    outs: &HtlcOutputs,
    dest: &Address,
    refund_key: &SecretKey,
    fee: u64,
) -> Result<Transaction> {
    let secp = Secp256k1::signing_only();
    if PublicKey::from_secret_key(&secp, refund_key) != htlc.refund_pubkey {
        return Err(Error::internal("refund key does not match the contract"));
    }
    // The script demands a 32-byte item that must NOT hash to the payment hash.
    // A fixed filler is fine unless a buyer deliberately chose it as their
    // secret, so fall through alternatives until one does not match.
    let filler = [[0u8; 32], [1u8; 32], [2u8; 32]]
        .into_iter()
        .find(|f| !htlc.matches_preimage(f))
        .expect("at most one of three distinct values can be the preimage");
    build_htlc_spend(htlc, outs, dest, &filler, refund_key, htlc.timelock, fee)
}

/// Build an unsigned transaction that returns the plain-EVR inputs of a
/// deposit to the seller's own wallet.
///
/// Used to *void* a signed deposit that must no longer reach the chain: once
/// any input of the deposit is spent elsewhere, the deposit is permanently
/// invalid and nobody holding a copy can broadcast it later.
pub fn build_void_tx(deposit_inputs: &[SpendableOutput], dest: &Address, fee_rate: u64) -> Result<(Transaction, Vec<SpendableOutput>)> {
    let mut inputs = Vec::new();
    for u in deposit_inputs {
        if OutputScript::parse(&u.script_pubkey)?.asset.is_none() {
            inputs.push(u.clone());
        }
    }
    if inputs.is_empty() {
        return Err(Error::internal("deposit has no plain EVR input to void"));
    }
    let total: u64 = inputs.iter().map(|u| u.value).sum();
    let fee = (10 + inputs.len() * 148 + 34) as u64 * fee_rate;
    if fee > MAX_ABSOLUTE_FEE || total < fee + DUST_LIMIT {
        return Err(Error::validation("deposit inputs are too small to void economically"));
    }
    let tx = Transaction {
        version: Version::TWO,
        lock_time: LockTime::ZERO,
        input: inputs
            .iter()
            .map(|u| TxIn {
                previous_output: u.outpoint(),
                script_sig: ScriptBuf::new(),
                sequence: Sequence::MAX,
                witness: Witness::new(),
            })
            .collect(),
        output: vec![TxOut { value: Amount::from_sat(total - fee), script_pubkey: ScriptBuf::from_bytes(dest.script_pubkey()) }],
    };
    Ok((tx, inputs))
}

/// Why a transaction could not be accepted as the funding for a swap.
#[derive(Debug, PartialEq, Eq)]
pub enum FundingCheck {
    /// The transaction does not pay the contract address at all.
    Unrelated,
    /// It pays the contract address, but not what was agreed.
    Mismatch(String),
}

/// Locate and verify the two HTLC outputs in a candidate funding transaction.
///
/// Everything is checked against locally derived values: the contract script
/// hash, the EVR amount, the asset name, the asset quantity, and that the asset
/// output is a plain transfer with no extra data.
pub fn verify_funding_tx(
    tx: &Transaction,
    htlc: &HtlcParams,
    network: Network,
    asset_name: &str,
    asset_amount: u64,
    evr_amount: u64,
) -> std::result::Result<HtlcOutputs, FundingCheck> {
    let htlc_addr = htlc.address(network).map_err(|e| FundingCheck::Mismatch(e.to_string()))?;
    let mut evr_leg: Option<u32> = None;
    let mut asset_leg: Option<u32> = None;
    let mut problems: Vec<String> = Vec::new();
    let mut touches = false;

    for (i, out) in tx.output.iter().enumerate() {
        let Ok(parsed) = OutputScript::parse(out.script_pubkey.as_bytes()) else { continue };
        if parsed.kind != AddressKind::P2sh || parsed.hash != htlc_addr.hash {
            continue;
        }
        touches = true;
        match parsed.asset {
            None => {
                if out.value.to_sat() == evr_amount {
                    evr_leg.get_or_insert(i as u32);
                } else {
                    problems.push(format!(
                        "EVR deposit is {} but {} was agreed",
                        crate::evr::format_units(out.value.to_sat()),
                        crate::evr::format_units(evr_amount)
                    ));
                }
            }
            Some(a) => {
                if a.name != asset_name {
                    problems.push(format!("deposit holds asset {} instead of {}", a.name, asset_name));
                } else if a.amount != asset_amount {
                    problems.push(format!(
                        "asset deposit is {} but {} was agreed",
                        crate::evr::format_units(a.amount),
                        crate::evr::format_units(asset_amount)
                    ));
                } else if a.kind != AssetKind::Transfer || a.has_extra_data || out.value.to_sat() != 0 {
                    problems.push("asset deposit is not a plain transfer".to_string());
                } else {
                    asset_leg.get_or_insert(i as u32);
                }
            }
        }
    }

    match (evr_leg, asset_leg) {
        (Some(evr_vout), Some(asset_vout)) => Ok(HtlcOutputs {
            txid: tx.compute_txid(),
            evr_vout,
            evr_value: evr_amount,
            asset_vout,
            asset_name: asset_name.to_string(),
            asset_amount,
        }),
        _ if !touches => Err(FundingCheck::Unrelated),
        (evr, asset_found) => {
            if evr.is_none() && !problems.iter().any(|p| p.starts_with("EVR")) {
                problems.push("the EVR part of the deposit is missing".to_string());
            }
            if asset_found.is_none() && !problems.iter().any(|p| p.contains("asset")) {
                problems.push("the asset part of the deposit is missing".to_string());
            }
            Err(FundingCheck::Mismatch(problems.join("; ")))
        }
    }
}

/// How a transaction spent an HTLC output.
#[derive(Debug, PartialEq, Eq)]
pub enum HtlcSpend {
    /// Claimed with the secret (the buyer's sweep).
    Claim([u8; 32]),
    /// Spent through the timeout branch (the seller's refund).
    Refund,
}

/// Inspect `tx` for an input that spends one of `outs` and classify it.
pub fn classify_htlc_spend(tx: &Transaction, htlc: &HtlcParams, outs: &HtlcOutputs) -> Option<HtlcSpend> {
    let redeem = htlc.redeem_script().ok()?;
    let mut saw_refund = false;
    for input in &tx.input {
        if input.previous_output != outs.evr_outpoint() && input.previous_output != outs.asset_outpoint() {
            continue;
        }
        let pushes: Vec<&[u8]> = input
            .script_sig
            .instructions()
            .filter_map(|ins| match ins {
                Ok(Instruction::PushBytes(b)) => Some(b.as_bytes()),
                _ => None,
            })
            .collect();
        if pushes.len() != 3 || pushes[2] != redeem.as_slice() {
            continue;
        }
        if htlc.matches_preimage(pushes[1]) {
            let mut p = [0u8; 32];
            p.copy_from_slice(pushes[1]);
            return Some(HtlcSpend::Claim(p));
        }
        saw_refund = true;
    }
    saw_refund.then_some(HtlcSpend::Refund)
}

/// Verify the ECDSA signature on input `index` of a transaction against
/// `script_code` and `pubkey`. Used to cross-check our sighash computation
/// with signatures produced by other software.
pub fn verify_input_signature(tx: &Transaction, index: usize, script_code: &[u8], pubkey: &PublicKey) -> Result<()> {
    let sig_push = tx.input[index]
        .script_sig
        .instructions()
        .find_map(|ins| match ins {
            Ok(Instruction::PushBytes(b)) => Some(b.as_bytes().to_vec()),
            _ => None,
        })
        .ok_or_else(|| Error::validation("input has no signature"))?;
    let (der, sighash_type) = sig_push.split_at(sig_push.len().saturating_sub(1));
    if sighash_type != [EcdsaSighashType::All.to_u32() as u8] {
        return Err(Error::validation("unexpected signature hash type"));
    }
    let sig = ecdsa::Signature::from_der(der).map_err(|e| Error::validation(format!("bad signature encoding: {e}")))?;
    let msg = legacy_sighash(tx, index, script_code)?;
    Secp256k1::verification_only()
        .verify_ecdsa(&msg, &sig, pubkey)
        .map_err(|_| Error::validation("signature does not verify"))
}

pub(crate) mod hex_bytes {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(v: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&hex::encode(v))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let s = String::deserialize(d)?;
        hex::decode(&s).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evr::htlc::{payment_hash_of, tests::real_params};
    use std::str::FromStr;

    #[derive(serde::Deserialize)]
    struct Fixture {
        funding_prev_hex: String,
        funding_txid: String,
        funding_hex: String,
        sweep_txid: String,
        sweep_hex: String,
        preimage: String,
        asset_name: String,
        asset_amount: u64,
        evr_amount: u64,
        buyer_address: String,
    }

    fn fixture() -> Fixture {
        serde_json::from_str(include_str!("../../tests/fixtures/testnet_swap.json")).unwrap()
    }

    #[test]
    fn real_funding_tx_passes_verification() {
        let fx = fixture();
        let tx = tx_from_hex(&fx.funding_hex).unwrap();
        assert_eq!(tx.compute_txid().to_string(), fx.funding_txid);
        assert_eq!(tx_to_hex(&tx), fx.funding_hex);
        let outs =
            verify_funding_tx(&tx, &real_params(), Network::Testnet, &fx.asset_name, fx.asset_amount, fx.evr_amount)
                .unwrap();
        assert_eq!((outs.evr_vout, outs.asset_vout), (0, 1));
    }

    #[test]
    fn funding_with_wrong_terms_is_rejected() {
        let fx = fixture();
        let tx = tx_from_hex(&fx.funding_hex).unwrap();
        let p = real_params();
        let check = |asset: &str, amount: u64, evr: u64| verify_funding_tx(&tx, &p, Network::Testnet, asset, amount, evr);

        assert!(matches!(check("OTHERASSET", fx.asset_amount, fx.evr_amount), Err(FundingCheck::Mismatch(m)) if m.contains("SWAPASSET")));
        assert!(matches!(check(&fx.asset_name, fx.asset_amount + 1, fx.evr_amount), Err(FundingCheck::Mismatch(_))));
        assert!(matches!(check(&fx.asset_name, fx.asset_amount, fx.evr_amount + 1), Err(FundingCheck::Mismatch(m)) if m.contains("EVR")));

        // A contract with a different hash, key or timelock has a different
        // address, so the same transaction is simply unrelated to it.
        let mut other = real_params();
        other.payment_hash[0] ^= 1;
        assert_eq!(
            verify_funding_tx(&tx, &other, Network::Testnet, &fx.asset_name, fx.asset_amount, fx.evr_amount),
            Err(FundingCheck::Unrelated)
        );
        let mut other = real_params();
        other.timelock += 1;
        assert_eq!(
            verify_funding_tx(&tx, &other, Network::Testnet, &fx.asset_name, fx.asset_amount, fx.evr_amount),
            Err(FundingCheck::Unrelated)
        );
    }

    #[test]
    fn our_sighash_verifies_real_sweep_signatures() {
        let fx = fixture();
        let sweep = tx_from_hex(&fx.sweep_hex).unwrap();
        assert_eq!(sweep.compute_txid().to_string(), fx.sweep_txid);
        let p = real_params();
        let redeem = p.redeem_script().unwrap();
        // Input 0 spends the EVR leg, input 1 the asset leg; both sign over the bare redeem script.
        verify_input_signature(&sweep, 0, &redeem, &p.buyer_pubkey).unwrap();
        verify_input_signature(&sweep, 1, &redeem, &p.buyer_pubkey).unwrap();
        // And not with the other key.
        assert!(verify_input_signature(&sweep, 0, &redeem, &p.refund_pubkey).is_err());
    }

    #[test]
    fn our_sighash_verifies_real_p2pkh_asset_signatures() {
        let fx = fixture();
        let prev = tx_from_hex(&fx.funding_prev_hex).unwrap();
        let funding = tx_from_hex(&fx.funding_hex).unwrap();
        let seller_pubkey =
            PublicKey::from_str("03a7237f6beb9ed039f8e890385221f1671d15cb7e7c811cd650ad84fc9bd6da4c").unwrap();
        for (i, input) in funding.input.iter().enumerate() {
            let prev_script = prev.output[input.previous_output.vout as usize].script_pubkey.as_bytes();
            verify_input_signature(&funding, i, prev_script, &seller_pubkey).unwrap();
        }
    }

    #[test]
    fn classifies_real_sweep_and_extracts_preimage() {
        let fx = fixture();
        let funding = tx_from_hex(&fx.funding_hex).unwrap();
        let sweep = tx_from_hex(&fx.sweep_hex).unwrap();
        let p = real_params();
        let outs =
            verify_funding_tx(&funding, &p, Network::Testnet, &fx.asset_name, fx.asset_amount, fx.evr_amount).unwrap();
        let expected: [u8; 32] = hex::decode(&fx.preimage).unwrap().try_into().unwrap();
        assert_eq!(classify_htlc_spend(&sweep, &p, &outs), Some(HtlcSpend::Claim(expected)));
        // The funding transaction itself does not spend the contract.
        assert_eq!(classify_htlc_spend(&funding, &p, &outs), None);
    }

    fn test_contract() -> (HtlcParams, SecretKey, SecretKey, [u8; 32]) {
        let secp = Secp256k1::new();
        let buyer = SecretKey::from_slice(&[0x11; 32]).unwrap();
        let refund = SecretKey::from_slice(&[0x22; 32]).unwrap();
        let preimage = [0x33u8; 32];
        let htlc = HtlcParams {
            payment_hash: payment_hash_of(&preimage),
            buyer_pubkey: PublicKey::from_secret_key(&secp, &buyer),
            refund_pubkey: PublicKey::from_secret_key(&secp, &refund),
            timelock: 2_000_000,
        };
        (htlc, buyer, refund, preimage)
    }

    fn test_outputs() -> HtlcOutputs {
        HtlcOutputs {
            txid: Txid::from_str("fe6e26b02b4bb1c2bdd09869e0047b8bb27413ec22c107841d92244b46fdf2ed").unwrap(),
            evr_vout: 0,
            evr_value: 200_000_000,
            asset_vout: 1,
            asset_name: "SWAPASSET".into(),
            asset_amount: 2_600_000_000,
        }
    }

    #[test]
    fn sweep_has_the_same_shape_as_the_reference() {
        let fx = fixture();
        let (htlc, buyer, _, preimage) = test_contract();
        let outs = test_outputs();
        let dest = Address::parse(&fx.buyer_address, Network::Testnet).unwrap();
        let tx = build_sweep_tx(&htlc, &outs, &dest, &preimage, &buyer, 1_750_000).unwrap();
        let reference = tx_from_hex(&fx.sweep_hex).unwrap();

        assert_eq!(tx.version, reference.version);
        assert_eq!(tx.lock_time, reference.lock_time);
        assert_eq!(tx.input.len(), 2);
        for (ours, theirs) in tx.input.iter().zip(&reference.input) {
            assert_eq!(ours.previous_output, theirs.previous_output);
            assert_eq!(ours.sequence, theirs.sequence);
        }
        // Same EVR output; same asset destination and quantity (our suffix uses Core's encoding).
        assert_eq!(tx.output[0], reference.output[0]);
        let ours = OutputScript::parse(tx.output[1].script_pubkey.as_bytes()).unwrap();
        let theirs = OutputScript::parse(reference.output[1].script_pubkey.as_bytes()).unwrap();
        assert_eq!(ours, theirs);

        let redeem = htlc.redeem_script().unwrap();
        verify_input_signature(&tx, 0, &redeem, &htlc.buyer_pubkey).unwrap();
        verify_input_signature(&tx, 1, &redeem, &htlc.buyer_pubkey).unwrap();
        assert_eq!(classify_htlc_spend(&tx, &htlc, &outs), Some(HtlcSpend::Claim(preimage)));
        let size = encode::serialize(&tx).len();
        let estimate = htlc_spend_size("SWAPASSET", AddressKind::P2pkh);
        assert!(size <= estimate && estimate - size < 30, "size {size} estimate {estimate}");
    }

    #[test]
    fn sweep_refuses_wrong_key_or_secret() {
        let (htlc, buyer, refund, preimage) = test_contract();
        let outs = test_outputs();
        let dest = Address::parse("n3xAugfcdJeEfR7MDkgZsQqZ6exVwLNUXj", Network::Testnet).unwrap();
        assert!(build_sweep_tx(&htlc, &outs, &dest, &preimage, &refund, 1000).is_err());
        assert!(build_sweep_tx(&htlc, &outs, &dest, &[0u8; 32], &buyer, 1000).is_err());
        assert!(build_sweep_tx(&htlc, &outs, &dest, &preimage, &buyer, 0).is_err());
        assert!(build_sweep_tx(&htlc, &outs, &dest, &preimage, &buyer, outs.evr_value + 1).is_err());
    }

    #[test]
    fn sweep_drops_dust_evr_output() {
        let (htlc, buyer, _, preimage) = test_contract();
        let mut outs = test_outputs();
        outs.evr_value = 3_000_000;
        let dest = Address::parse("n3xAugfcdJeEfR7MDkgZsQqZ6exVwLNUXj", Network::Testnet).unwrap();
        let tx = build_sweep_tx(&htlc, &outs, &dest, &preimage, &buyer, 2_500_000).unwrap();
        assert_eq!(tx.output.len(), 1);
        assert_eq!(tx.output[0].value, Amount::ZERO);
        assert!(OutputScript::parse(tx.output[0].script_pubkey.as_bytes()).unwrap().asset.is_some());
    }

    #[test]
    fn refund_uses_timelock_and_never_reveals_a_preimage() {
        let (htlc, _, refund, _) = test_contract();
        let outs = test_outputs();
        let dest = Address::parse("n2ju2aHfpe3XLrzaUicVs4sqzanVK1vzrc", Network::Testnet).unwrap();
        let tx = build_refund_tx(&htlc, &outs, &dest, &refund, 2_000_000).unwrap();
        assert_eq!(tx.lock_time.to_consensus_u32(), htlc.timelock);
        assert!(tx.input.iter().all(|i| i.sequence.0 == 0xffff_fffe));
        let redeem = htlc.redeem_script().unwrap();
        verify_input_signature(&tx, 0, &redeem, &htlc.refund_pubkey).unwrap();
        verify_input_signature(&tx, 1, &redeem, &htlc.refund_pubkey).unwrap();
        assert_eq!(classify_htlc_spend(&tx, &htlc, &outs), Some(HtlcSpend::Refund));
    }

    #[test]
    fn refund_filler_avoids_a_hostile_preimage() {
        // A buyer who picks all-zero bytes as the secret must not be able to
        // turn our refund into a claim attempt that fails script validation.
        let secp = Secp256k1::new();
        let refund = SecretKey::from_slice(&[0x22; 32]).unwrap();
        let buyer = SecretKey::from_slice(&[0x11; 32]).unwrap();
        let htlc = HtlcParams {
            payment_hash: payment_hash_of(&[0u8; 32]),
            buyer_pubkey: PublicKey::from_secret_key(&secp, &buyer),
            refund_pubkey: PublicKey::from_secret_key(&secp, &refund),
            timelock: 2_000_000,
        };
        let dest = Address::parse("n2ju2aHfpe3XLrzaUicVs4sqzanVK1vzrc", Network::Testnet).unwrap();
        let tx = build_refund_tx(&htlc, &test_outputs(), &dest, &refund, 2_000_000).unwrap();
        assert_eq!(classify_htlc_spend(&tx, &htlc, &test_outputs()), Some(HtlcSpend::Refund));
    }

    fn utxo(byte: u8, vout: u32, value: u64, script: Vec<u8>) -> SpendableOutput {
        SpendableOutput { txid: Txid::from_str(&hex::encode([byte; 32])).unwrap(), vout, value, script_pubkey: script }
    }

    #[test]
    fn funding_selects_inputs_and_returns_change() {
        let (htlc, ..) = test_contract();
        let seller = Address::parse("n2ju2aHfpe3XLrzaUicVs4sqzanVK1vzrc", Network::Testnet).unwrap();
        let base = seller.script_pubkey();
        let evr = vec![utxo(1, 0, 50_000_000, base.clone()), utxo(2, 0, 900_000_000, base.clone())];
        let assets = vec![
            utxo(3, 1, 0, asset::transfer_script(&base, "TICKET", 300_000_000).unwrap()),
            utxo(4, 1, 0, asset::transfer_script(&base, "TICKET", 1_000_000_000).unwrap()),
        ];
        let plan = build_funding_tx(&FundingRequest {
            network: Network::Testnet,
            htlc: &htlc,
            asset_name: "TICKET",
            asset_amount: 700_000_000,
            evr_amount: 100_000_000,
            evr_utxos: &evr,
            asset_utxos: &assets,
            change_address: &seller,
            fee_rate: 5_000,
        })
        .unwrap();

        // One EVR input (the large one) and one asset input (the large one).
        assert_eq!(plan.inputs.len(), 2);
        assert_eq!(plan.inputs[0].txid, evr[1].txid);
        assert_eq!(plan.inputs[1].txid, assets[1].txid);
        let tx = &plan.unsigned_tx;
        assert_eq!(tx.output.len(), 4);
        // The plan must pass the buyer's own verification.
        let outs = verify_funding_tx(tx, &htlc, Network::Testnet, "TICKET", 700_000_000, 100_000_000).unwrap();
        assert_eq!(outs, plan.htlc_outputs(tx));
        // Asset in == asset out.
        let change = OutputScript::parse(tx.output[2].script_pubkey.as_bytes()).unwrap().asset.unwrap();
        assert_eq!(change.amount, 300_000_000);
        // EVR in == EVR out + fee.
        let out_total: u64 = tx.output.iter().map(|o| o.value.to_sat()).sum();
        assert_eq!(900_000_000, out_total + plan.fee);
        assert!(plan.fee >= 400 * 5_000 && plan.fee <= 700 * 5_000, "fee {}", plan.fee);
    }

    #[test]
    fn funding_reports_shortfalls_in_plain_language() {
        let (htlc, ..) = test_contract();
        let seller = Address::parse("n2ju2aHfpe3XLrzaUicVs4sqzanVK1vzrc", Network::Testnet).unwrap();
        let base = seller.script_pubkey();
        let assets = vec![utxo(3, 1, 0, asset::transfer_script(&base, "TICKET", 300_000_000).unwrap())];
        let mut req = FundingRequest {
            network: Network::Testnet,
            htlc: &htlc,
            asset_name: "TICKET",
            asset_amount: 700_000_000,
            evr_amount: 100_000_000,
            evr_utxos: &[],
            asset_utxos: &assets,
            change_address: &seller,
            fee_rate: 5_000,
        };
        let err = build_funding_tx(&req).unwrap_err().to_string();
        assert!(err.contains("TICKET") && err.contains("3") && err.contains("7"), "{err}");
        req.asset_amount = 300_000_000;
        let err = build_funding_tx(&req).unwrap_err().to_string();
        assert!(err.contains("not enough spendable EVR"), "{err}");
    }

    #[test]
    fn local_p2pkh_signing_verifies() {
        let secp = Secp256k1::new();
        let key = SecretKey::from_slice(&[0x44; 32]).unwrap();
        let pubkey = PublicKey::from_secret_key(&secp, &key);
        let seller = Address::p2pkh_from_pubkey(&pubkey, Network::Testnet);
        let (htlc, ..) = test_contract();
        let base = seller.script_pubkey();
        let evr = vec![utxo(2, 0, 900_000_000, base.clone())];
        let assets = vec![utxo(4, 1, 0, asset::transfer_script(&base, "TICKET", 1_000_000_000).unwrap())];
        let mut plan = build_funding_tx(&FundingRequest {
            network: Network::Testnet,
            htlc: &htlc,
            asset_name: "TICKET",
            asset_amount: 1_000_000_000,
            evr_amount: 100_000_000,
            evr_utxos: &evr,
            asset_utxos: &assets,
            change_address: &seller,
            fee_rate: 1_000,
        })
        .unwrap();
        let txid_before = plan.unsigned_tx.compute_txid();
        sign_p2pkh_inputs(&mut plan.unsigned_tx, &plan.inputs, &key).unwrap();
        for (i, prev) in plan.inputs.iter().enumerate() {
            verify_input_signature(&plan.unsigned_tx, i, &prev.script_pubkey, &pubkey).unwrap();
        }
        // Legacy txids cover scriptSigs, so signing changes the txid.
        assert_ne!(plan.unsigned_tx.compute_txid(), txid_before);
    }
}
