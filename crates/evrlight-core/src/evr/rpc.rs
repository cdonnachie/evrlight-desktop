//! Evrmore JSON-RPC client and the [`ChainSource`] built on it.
//!
//! Works against a local Evrmore Core node or the public RPC proxy the
//! reference implementation uses. Calls made: `getblockcount`,
//! `estimatesmartfee`, `getrawtransaction`, `gettxout`, `getspentinfo`,
//! `getaddresstxids`, `getaddressmempool`, `getrawmempool`, `getblockhash`,
//! `getblock`, `sendrawtransaction`, `getassetdata`, and `gettransaction` as a
//! fallback for a node without a transaction index.

use std::time::Duration;

use async_trait::async_trait;
use bitcoin::{OutPoint, Transaction, Txid};
use serde_json::{json, Value};

use crate::error::{Error, Result};
use crate::evr::chain::{
    clamp_fee_rate, AssetInfo, BroadcastOutcome, ChainSource, TxInfo, FALLBACK_FEE_RATE,
};
use crate::evr::tx;
use crate::evr::COIN;

const SERVICE: &str = "Evrmore node";

#[derive(Clone)]
pub struct RpcConfig {
    /// e.g. `http://127.0.0.1:18819` or `https://evr-rpc-testnet.evrmorecoin.org/rpc/`
    pub url: String,
    pub username: String,
    pub password: String,
}

/// The public testnet endpoint used by the reference buyer and seller.
pub const PUBLIC_TESTNET_RPC: &str = "https://evr-rpc-testnet.evrmorecoin.org/rpc/";

#[derive(Clone)]
pub struct RpcClient {
    http: reqwest::Client,
    url: String,
    username: String,
    password: String,
    /// When set, the node's chain is checked before the first call succeeds.
    expected_chain: Option<&'static str>,
    chain_verified: std::sync::Arc<tokio::sync::OnceCell<()>>,
}

/// An error returned by the node itself (as opposed to a transport failure).
#[derive(Debug, Clone)]
pub struct NodeError {
    pub code: i64,
    pub message: String,
}

impl RpcClient {
    pub fn new(config: &RpcConfig) -> Result<Self> {
        let url = url::Url::parse(config.url.trim()).map_err(|_| Error::config("the Evrmore RPC address is not a valid URL"))?;
        let host = url.host_str().unwrap_or_default().to_string();
        let local = matches!(host.as_str(), "127.0.0.1" | "localhost" | "[::1]" | "::1");
        match url.scheme() {
            "https" => {}
            // Plain HTTP would send RPC credentials in the clear; only allow it to this machine.
            "http" if local => {}
            "http" => return Err(Error::config("an Evrmore RPC address on another machine must use https://")),
            _ => return Err(Error::config("the Evrmore RPC address must start with http:// or https://")),
        }
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| Error::config(format!("could not set up the Evrmore connection: {e}")))?;
        Ok(RpcClient {
            http,
            url: url.to_string(),
            username: config.username.clone(),
            password: config.password.clone(),
            expected_chain: None,
            chain_verified: Default::default(),
        })
    }

    /// Refuse to talk to a node that is on any other chain than `network`'s.
    ///
    /// Every call made through the returned client (chain queries and wallet
    /// operations alike) first establishes, once, that the node reports the
    /// expected chain. A mainnet node therefore cannot be used by mistake,
    /// whatever the rest of the application does.
    pub fn for_network(mut self, network: crate::Network) -> Self {
        self.expected_chain = Some(match network {
            crate::Network::Testnet => "test",
            crate::Network::Regtest => "regtest",
        });
        self.chain_verified = Default::default();
        self
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    async fn verify_chain(&self, expected: &'static str) -> Result<()> {
        let info = self
            .raw_call("getblockchaininfo", json!([]))
            .await?
            .map_err(|e| Error::rejected(SERVICE, format!("could not identify the node's network: {}", e.message)))?;
        let chain = info.get("chain").and_then(Value::as_str).unwrap_or("unknown");
        if chain != expected {
            let name = if chain == "main" { "MAINNET".to_string() } else { format!("\"{chain}\"") };
            return Err(Error::config(format!(
                "the Evrmore node at this address is on {name}, but this application is set to \"{expected}\". Refusing to use it."
            )));
        }
        Ok(())
    }

    /// Make a call, separating "the node said no" from "could not ask".
    pub async fn try_call(&self, method: &str, params: Value) -> Result<std::result::Result<Value, NodeError>> {
        if let Some(expected) = self.expected_chain {
            self.chain_verified.get_or_try_init(|| self.verify_chain(expected)).await?;
        }
        self.raw_call(method, params).await
    }

    async fn raw_call(&self, method: &str, params: Value) -> Result<std::result::Result<Value, NodeError>> {
        let body = json!({ "jsonrpc": "1.0", "id": 1, "method": method, "params": params });
        let resp = self
            .http
            .post(&self.url)
            .basic_auth(&self.username, Some(&self.password))
            .json(&body)
            .send()
            .await
            .map_err(|e| {
                Error::transient(format!(
                    "could not reach the Evrmore node ({})",
                    if e.is_timeout() { "timed out" } else if e.is_connect() { "connection failed" } else { "request failed" }
                ))
            })?;
        let status = resp.status();
        let text = resp.text().await.map_err(|_| Error::transient("the Evrmore node's reply was cut short"))?;
        if status.as_u16() == 401 || status.as_u16() == 403 {
            return Err(Error::config("the Evrmore node rejected the RPC user name or password"));
        }
        let Ok(v) = serde_json::from_str::<Value>(&text) else {
            return Err(Error::transient(format!("the Evrmore node sent an unreadable reply (HTTP {status})")));
        };
        match v.get("error") {
            None | Some(Value::Null) => Ok(Ok(v.get("result").cloned().unwrap_or(Value::Null))),
            Some(err) => {
                // Evrmore Core: {"code": n, "message": "..."}.
                // Public proxy: {"status": 500, "error": {"code": n, "message": "..."}} or a bare string.
                let inner = err.get("error").filter(|e| e.is_object()).unwrap_or(err);
                let code = inner.get("code").and_then(Value::as_i64).unwrap_or(0);
                let message = inner
                    .get("message")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .or_else(|| err.as_str().map(str::to_string))
                    .or_else(|| v.get("description").and_then(Value::as_str).map(str::to_string))
                    .unwrap_or_else(|| err.to_string());
                // -28: node is starting up.
                if code == -28 {
                    return Err(Error::transient(format!("the Evrmore node is starting up ({message})")));
                }
                Ok(Err(NodeError { code, message: crate::protocol::messages::sanitize_remote_text(&message) }))
            }
        }
    }

    pub async fn call(&self, method: &str, params: Value) -> Result<Value> {
        self.try_call(method, params).await?.map_err(|e| Error::rejected(SERVICE, format!("{method}: {}", e.message)))
    }
}

/// [`ChainSource`] over Evrmore JSON-RPC.
pub struct EvrmoreRpc {
    rpc: RpcClient,
}

impl EvrmoreRpc {
    pub fn new(rpc: RpcClient) -> Self {
        EvrmoreRpc { rpc }
    }

    pub fn client(&self) -> &RpcClient {
        &self.rpc
    }

    /// Chain name reported by the node ("test", "regtest", "main").
    pub async fn chain_name(&self) -> Result<String> {
        let v = self.rpc.call("getblockchaininfo", json!([])).await?;
        Ok(v.get("chain").and_then(Value::as_str).unwrap_or("unknown").to_string())
    }

    /// Whether the address index this application relies on is available.
    pub async fn has_address_index(&self) -> Result<bool> {
        // Any syntactically valid address will do; an empty result is success.
        let probe = json!([{ "addresses": ["mfWxJ45yp2SFn7UciZyNpvDKrzbhyfKrY8"] }]);
        Ok(self.rpc.try_call("getaddresstxids", probe).await?.is_ok())
    }

    fn parse_tx(expected: &Txid, hex_str: &str) -> Result<Transaction> {
        let parsed = tx::tx_from_hex(hex_str)?;
        // Never trust a provider to hand back the transaction that was asked for.
        if parsed.compute_txid() != *expected {
            return Err(Error::validation("the Evrmore node returned a transaction that does not match the requested id"));
        }
        Ok(parsed)
    }

    async fn scan_for_spender(&self, outpoint: &OutPoint, from_height: u32) -> Result<Option<Txid>> {
        let spends = |txv: &Value| -> bool {
            txv.get("vin").and_then(Value::as_array).is_some_and(|vin| {
                vin.iter().any(|i| {
                    i.get("txid").and_then(Value::as_str) == Some(outpoint.txid.to_string().as_str())
                        && i.get("vout").and_then(Value::as_u64) == Some(outpoint.vout as u64)
                })
            })
        };
        // Mempool first.
        let mempool = self.rpc.call("getrawmempool", json!([])).await?;
        for id in mempool.as_array().map(Vec::as_slice).unwrap_or_default().iter().take(2000) {
            let Some(id) = id.as_str() else { continue };
            if let Ok(txv) = self.rpc.try_call("getrawtransaction", json!([id, true])).await? {
                if spends(&txv) {
                    return id.parse().map(Some).map_err(|_| Error::rejected(SERVICE, "bad txid in mempool"));
                }
            }
        }
        // Then blocks, bounded: an HTLC lives for at most a few hundred blocks.
        let tip = self.block_height().await?;
        let start = from_height.max(tip.saturating_sub(600));
        for height in start..=tip {
            let hash = self.rpc.call("getblockhash", json!([height])).await?;
            let block = self.rpc.call("getblock", json!([hash, 2])).await?;
            for txv in block.get("tx").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default() {
                if spends(txv) {
                    let id = txv.get("txid").and_then(Value::as_str).unwrap_or_default();
                    return id.parse().map(Some).map_err(|_| Error::rejected(SERVICE, "bad txid in block"));
                }
            }
        }
        Ok(None)
    }
}

fn is_not_found(e: &NodeError) -> bool {
    e.code == -5 || e.message.contains("No such mempool") || e.message.contains("Invalid or non-wallet transaction")
}

#[async_trait]
impl ChainSource for EvrmoreRpc {
    async fn block_height(&self) -> Result<u32> {
        let v = self.rpc.call("getblockcount", json!([])).await?;
        v.as_u64().map(|h| h as u32).ok_or_else(|| Error::rejected(SERVICE, "getblockcount returned no height"))
    }

    async fn fee_rate(&self) -> Result<u64> {
        // Same call as the reference; the result is EVR per kB.
        let rate = match self.rpc.try_call("estimatesmartfee", json!([1, "CONSERVATIVE"])).await? {
            Ok(v) => v
                .get("feerate")
                .and_then(Value::as_f64)
                .filter(|f| f.is_finite() && *f > 0.0)
                .map(|f| (f * COIN as f64 / 1000.0).ceil() as u64)
                .unwrap_or(FALLBACK_FEE_RATE),
            Err(_) => FALLBACK_FEE_RATE,
        };
        Ok(clamp_fee_rate(rate))
    }

    async fn get_tx(&self, txid: &Txid) -> Result<Option<TxInfo>> {
        let id = txid.to_string();
        match self.rpc.try_call("getrawtransaction", json!([id, true])).await? {
            Ok(v) => {
                let hex_str = v.get("hex").and_then(Value::as_str).ok_or_else(|| Error::rejected(SERVICE, "transaction without data"))?;
                let confirmations = v.get("confirmations").and_then(Value::as_u64).unwrap_or(0) as u32;
                Ok(Some(TxInfo { tx: Self::parse_tx(txid, hex_str)?, confirmations }))
            }
            Err(e) if is_not_found(&e) => {
                // A node without -txindex only serves mempool transactions this
                // way. If it has a wallet, the wallet knows its own.
                match self.rpc.try_call("gettransaction", json!([id])).await? {
                    Ok(v) => {
                        let Some(hex_str) = v.get("hex").and_then(Value::as_str) else { return Ok(None) };
                        let confirmations = v.get("confirmations").and_then(Value::as_i64).unwrap_or(0);
                        if confirmations < 0 {
                            // Conflicted: not in the chain and not going to be.
                            return Ok(None);
                        }
                        Ok(Some(TxInfo { tx: Self::parse_tx(txid, hex_str)?, confirmations: confirmations as u32 }))
                    }
                    Err(_) => Ok(None),
                }
            }
            Err(e) => Err(Error::rejected(SERVICE, e.message)),
        }
    }

    async fn address_txids(&self, address: &str) -> Result<Vec<Txid>> {
        let arg = json!({ "addresses": [address] });
        let mut ids: Vec<String> = Vec::new();
        let mempool = self.rpc.call("getaddressmempool", json!([arg.clone(), true])).await?;
        for entry in mempool.as_array().map(Vec::as_slice).unwrap_or_default() {
            if let Some(id) = entry.get("txid").and_then(Value::as_str) {
                ids.push(id.to_string());
            }
        }
        let confirmed = self.rpc.call("getaddresstxids", json!([arg, true])).await?;
        for entry in confirmed.as_array().map(Vec::as_slice).unwrap_or_default() {
            if let Some(id) = entry.as_str().or_else(|| entry.get("transactionid").and_then(Value::as_str)) {
                ids.push(id.to_string());
            }
        }
        ids.sort();
        ids.dedup();
        ids.truncate(50);
        ids.iter().map(|i| i.parse().map_err(|_| Error::rejected(SERVICE, "bad txid in address index"))).collect()
    }

    async fn is_unspent(&self, outpoint: &OutPoint) -> Result<bool> {
        let v = self.rpc.call("gettxout", json!([outpoint.txid.to_string(), outpoint.vout, true])).await?;
        Ok(!v.is_null())
    }

    async fn find_spender(&self, outpoint: &OutPoint, from_height: u32) -> Result<Option<Txid>> {
        let arg = json!([{ "txid": outpoint.txid.to_string(), "index": outpoint.vout }]);
        match self.rpc.try_call("getspentinfo", arg).await? {
            Ok(v) => match v.get("txid").and_then(Value::as_str) {
                Some(id) => id.parse().map(Some).map_err(|_| Error::rejected(SERVICE, "bad txid in spent index")),
                None => Ok(None),
            },
            // No spent index (or nothing recorded): fall back to scanning.
            Err(_) => self.scan_for_spender(outpoint, from_height).await,
        }
    }

    async fn broadcast(&self, transaction: &Transaction) -> Result<BroadcastOutcome> {
        let txid = transaction.compute_txid();
        match self.rpc.try_call("sendrawtransaction", json!([tx::tx_to_hex(transaction)])).await? {
            Ok(_) => Ok(BroadcastOutcome::Accepted(txid)),
            Err(e) => {
                let m = e.message.to_ascii_lowercase();
                if e.code == -27 || m.contains("already in block chain") || m.contains("already known") || m.contains("txn-already-in-mempool") {
                    return Ok(BroadcastOutcome::AlreadyKnown(txid));
                }
                // Some nodes answer a duplicate with a generic error; check before giving up.
                if self.get_tx(&txid).await?.is_some() {
                    return Ok(BroadcastOutcome::AlreadyKnown(txid));
                }
                Err(Error::rejected(SERVICE, e.message))
            }
        }
    }

    async fn asset_info(&self, name: &str) -> Result<Option<AssetInfo>> {
        crate::evr::validate_asset_name(name)?;
        match self.rpc.try_call("getassetdata", json!([name])).await? {
            Ok(v) if v.is_object() => {
                let toll = v.get("toll_amount").and_then(Value::as_f64).unwrap_or(0.0);
                Ok(Some(AssetInfo {
                    name: name.to_string(),
                    units: v.get("units").and_then(Value::as_u64).unwrap_or(0).min(8) as u8,
                    toll_amount: (toll * COIN as f64).round().max(0.0) as u64,
                }))
            }
            Ok(_) => Ok(None),
            Err(e) if e.code == -5 || e.message.to_ascii_lowercase().contains("not found") || e.message.contains("null") => Ok(None),
            Err(e) => Err(Error::rejected(SERVICE, e.message)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_cleartext_rpc_to_other_machines() {
        let cfg = |url: &str| RpcConfig { url: url.into(), username: "u".into(), password: "p".into() };
        assert!(RpcClient::new(&cfg("http://127.0.0.1:18819")).is_ok());
        assert!(RpcClient::new(&cfg("http://localhost:18819")).is_ok());
        assert!(RpcClient::new(&cfg(PUBLIC_TESTNET_RPC)).is_ok());
        assert!(RpcClient::new(&cfg("http://192.168.1.10:18819")).is_err());
        assert!(RpcClient::new(&cfg("http://example.com/rpc")).is_err());
        assert!(RpcClient::new(&cfg("ftp://127.0.0.1")).is_err());
        assert!(RpcClient::new(&cfg("not a url")).is_err());
    }

    #[test]
    fn rejects_a_substituted_transaction() {
        let fx: Value = serde_json::from_str(include_str!("../../tests/fixtures/testnet_swap.json")).unwrap();
        let funding_id: Txid = fx["funding_txid"].as_str().unwrap().parse().unwrap();
        let sweep_hex = fx["sweep_hex"].as_str().unwrap();
        assert!(EvrmoreRpc::parse_tx(&funding_id, fx["funding_hex"].as_str().unwrap()).is_ok());
        // A provider answering a request for the deposit with some other transaction is caught.
        assert!(EvrmoreRpc::parse_tx(&funding_id, sweep_hex).is_err());
    }
}
