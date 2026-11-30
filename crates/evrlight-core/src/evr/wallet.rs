//! The seller's Evrmore wallet.
//!
//! The application never holds the keys to the seller's assets. It builds the
//! deposit transaction itself (so it knows exactly what is being signed) and
//! asks the wallet to sign it.

use async_trait::async_trait;
use bitcoin::{OutPoint, Transaction};
use serde_json::{json, Value};

use crate::error::{Error, Result};
use crate::evr::address::Address;
use crate::evr::asset::OutputScript;
use crate::evr::rpc::RpcClient;
use crate::evr::tx::{self, SpendableOutput};
use crate::evr::COIN;
use crate::network::Network;

#[async_trait]
pub trait SellerWallet: Send + Sync {
    /// Confirmed, spendable EVR in base units.
    async fn evr_balance(&self) -> Result<u64>;

    /// Asset holdings as `(name, base units)`, administrative tokens excluded.
    /// Includes what has not confirmed yet, such as change from a sale a
    /// moment ago: this is "what does the wallet own", not "what can it
    /// spend this minute" (that is [`Self::asset_utxos`]).
    async fn asset_balances(&self) -> Result<Vec<(String, u64)>>;

    /// What the wallet holds of one asset, confirmed or not.
    ///
    /// Separate from [`SellerWallet::asset_balances`], which asks for every
    /// asset and is capped: an asset outside that cap would read as nothing
    /// held, which for a seller means a listing ending as sold out while the
    /// stock is sitting there.
    async fn asset_balance(&self, asset_name: &str) -> Result<u64> {
        Ok(self.asset_balances().await?.into_iter().find(|(name, _)| name == asset_name).map_or(0, |(_, amount)| amount))
    }

    /// Confirmed plain-EVR outputs the wallet can spend.
    async fn evr_utxos(&self) -> Result<Vec<SpendableOutput>>;

    /// Confirmed outputs holding `asset_name`.
    async fn asset_utxos(&self, asset_name: &str) -> Result<Vec<SpendableOutput>>;

    /// A fresh address of this wallet, for change and refunds.
    async fn new_address(&self) -> Result<Address>;

    /// Sign every input of `tx`. `prevouts` are the outputs being spent, in
    /// input order. Must return the same transaction with signatures added.
    async fn sign(&self, tx: &Transaction, prevouts: &[SpendableOutput]) -> Result<Transaction>;

    /// Mark outputs as reserved (or release them) so the wallet's own coin
    /// selection does not spend them from under an in-flight sale.
    async fn set_reserved(&self, outpoints: &[OutPoint], reserved: bool) -> Result<()>;
}

/// An Evrmore Core wallet reached over its local JSON-RPC interface.
///
/// RPC methods used: `getbalance`, `listunspent`, `listmyassets`, `gettxout`,
/// `getnewaddress`, `signrawtransaction`, `lockunspent`. None of them reveal
/// private keys. If the wallet is encrypted it must be unlocked in Evrmore
/// Core by the user; this application never asks for the wallet passphrase.
pub struct CoreWallet {
    rpc: RpcClient,
    network: Network,
}

impl CoreWallet {
    pub fn new(rpc: RpcClient, network: Network) -> Self {
        CoreWallet { rpc, network }
    }

    async fn script_of(&self, txid: &str, vout: u32) -> Result<Option<(Vec<u8>, u32)>> {
        let v = self.rpc.call("gettxout", json!([txid, vout, false])).await?;
        if v.is_null() {
            return Ok(None);
        }
        let script = v
            .pointer("/scriptPubKey/hex")
            .and_then(Value::as_str)
            .ok_or_else(|| Error::rejected("Evrmore wallet", "gettxout returned no script"))?;
        let confirmations = v.get("confirmations").and_then(Value::as_u64).unwrap_or(0) as u32;
        Ok(Some((hex::decode(script)?, confirmations)))
    }
}

fn evr_to_base_units(v: &Value) -> u64 {
    // Wallet RPCs report EVR as decimals. Individual outputs are far below the
    // range where an f64 loses satoshi precision, and legacy signatures do not
    // commit to input amounts, so a rounding slip here could only misstate a fee by a unit.
    (v.as_f64().unwrap_or(0.0) * COIN as f64).round().max(0.0) as u64
}

#[async_trait]
impl SellerWallet for CoreWallet {
    async fn evr_balance(&self) -> Result<u64> {
        Ok(evr_to_base_units(&self.rpc.call("getbalance", json!([])).await?))
    }

    async fn asset_balance(&self, asset_name: &str) -> Result<u64> {
        // Asked for by name, so no listing cap can hide it.
        let v = self.rpc.call("listmyassets", json!([asset_name, false])).await?;
        Ok(v.as_object().and_then(|o| o.get(asset_name)).map(evr_to_base_units).unwrap_or(0))
    }

    async fn asset_balances(&self) -> Result<Vec<(String, u64)>> {
        let v = self.rpc.call("listmyassets", json!(["*", false, 5000])).await?;
        let mut out = Vec::new();
        if let Some(obj) = v.as_object() {
            for (name, amount) in obj {
                // "NAME!" ownership tokens are not something to sell by accident.
                if name.ends_with('!') || crate::evr::validate_asset_name(name).is_err() {
                    continue;
                }
                out.push((name.clone(), evr_to_base_units(amount)));
            }
        }
        out.sort();
        Ok(out)
    }

    async fn evr_utxos(&self) -> Result<Vec<SpendableOutput>> {
        let v = self.rpc.call("listunspent", json!([1, 9_999_999])).await?;
        let mut out = Vec::new();
        for u in v.as_array().map(Vec::as_slice).unwrap_or_default() {
            if u.get("spendable").and_then(Value::as_bool) != Some(true) || u.get("safe").and_then(Value::as_bool) == Some(false) {
                continue;
            }
            let (Some(txid), Some(vout), Some(script)) = (
                u.get("txid").and_then(Value::as_str),
                u.get("vout").and_then(Value::as_u64),
                u.get("scriptPubKey").and_then(Value::as_str),
            ) else {
                continue;
            };
            let script_pubkey = hex::decode(script)?;
            // Only plain pay-to-pubkey-hash EVR outputs are used as fee inputs.
            match OutputScript::parse(&script_pubkey) {
                Ok(parsed) if parsed.asset.is_none() => {}
                _ => continue,
            }
            out.push(SpendableOutput {
                txid: txid.parse().map_err(|_| Error::rejected("Evrmore wallet", "bad txid in listunspent"))?,
                vout: vout as u32,
                value: evr_to_base_units(&u["amount"]),
                script_pubkey,
            });
        }
        Ok(out)
    }

    async fn asset_utxos(&self, asset_name: &str) -> Result<Vec<SpendableOutput>> {
        crate::evr::validate_asset_name(asset_name)?;
        let v = self.rpc.call("listmyassets", json!([asset_name, true])).await?;
        let mut out = Vec::new();
        let outpoints = v.get(asset_name).and_then(|a| a.get("outpoints"));
        for o in outpoints.and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default() {
            let (Some(txid), Some(vout)) = (o.get("txid").and_then(Value::as_str), o.get("vout").and_then(Value::as_u64)) else {
                continue;
            };
            // The exact quantity comes from the output script, never from the
            // wallet's decimal rendering: asset inputs must balance to the unit.
            let Some((script_pubkey, confirmations)) = self.script_of(txid, vout as u32).await? else { continue };
            if confirmations < 1 {
                continue;
            }
            match OutputScript::parse(&script_pubkey) {
                Ok(parsed) if parsed.asset.as_ref().is_some_and(|a| a.name == asset_name) => {}
                _ => continue,
            }
            out.push(SpendableOutput {
                txid: txid.parse().map_err(|_| Error::rejected("Evrmore wallet", "bad txid in listmyassets"))?,
                vout: vout as u32,
                value: 0,
                script_pubkey,
            });
        }
        Ok(out)
    }

    async fn new_address(&self) -> Result<Address> {
        let v = self.rpc.call("getnewaddress", json!([])).await?;
        Address::parse(v.as_str().unwrap_or_default(), self.network)
            .map_err(|e| Error::rejected("Evrmore wallet", format!("returned an unusable address: {e}")))
    }

    async fn sign(&self, unsigned: &Transaction, _prevouts: &[SpendableOutput]) -> Result<Transaction> {
        let v = self.rpc.call("signrawtransaction", json!([tx::tx_to_hex(unsigned)])).await.map_err(|e| match e {
            // A locked wallet is something the user can fix while the buyer's
            // payment is still held, so it is retried rather than treated as final.
            Error::Rejected { message, .. } if message.contains("passphrase") || message.contains("unlock") => Error::transient(
                "the Evrmore wallet is locked. Unlock it in Evrmore Core (Settings > Unlock Wallet) and the sale will continue",
            ),
            other => other,
        })?;
        if v.get("complete").and_then(Value::as_bool) != Some(true) {
            let detail = v
                .pointer("/errors/0/error")
                .and_then(Value::as_str)
                .unwrap_or("the wallet does not hold the keys for every input");
            return Err(Error::rejected("Evrmore wallet", format!("could not fully sign the transaction: {detail}")));
        }
        tx::tx_from_hex(v.get("hex").and_then(Value::as_str).unwrap_or_default())
    }

    async fn set_reserved(&self, outpoints: &[OutPoint], reserved: bool) -> Result<()> {
        if outpoints.is_empty() {
            return Ok(());
        }
        let list: Vec<Value> = outpoints.iter().map(|o| json!({ "txid": o.txid.to_string(), "vout": o.vout })).collect();
        // lockunspent's first argument is "unlock".
        self.rpc.call("lockunspent", json!([!reserved, list])).await?;
        Ok(())
    }
}
