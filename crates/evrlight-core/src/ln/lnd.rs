//! LND adapter over its REST gateway.
//!
//! Endpoints used, and the macaroon permission each needs:
//!
//! | Call | Endpoint | Permission |
//! |---|---|---|
//! | node info | `GET /v1/getinfo` | `info:read` |
//! | create hold invoice | `POST /v2/invoices/hodl` | `invoices:write` |
//! | look up invoice | `GET /v1/invoice/{hash}` | `invoices:read` |
//! | settle | `POST /v2/invoices/settle` | `invoices:write` |
//! | cancel | `POST /v2/invoices/cancel` | `invoices:write` |
//! | capacity (optional) | `GET /v1/channels` | `offchain:read` |
//!
//! None of these can send a payment or move on-chain funds. A macaroon baked
//! with exactly `info:read invoices:read invoices:write` is sufficient; an
//! `admin.macaroon` works but grants far more than this code will ever use.
//!
//! TLS: LND's `tls.cert` is self-signed. Rather than disabling verification
//! (as the reference seller does), the exact certificate is pinned.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use serde_json::{json, Value};

use crate::error::{Error, Result};
use crate::ln::{Capacity, HoldInvoiceRequest, InvoiceState, InvoiceStatus, Lightning, NodeInfo};

const SERVICE: &str = "Lightning node";

/// How the connection to LND is authenticated.
#[derive(Clone)]
pub enum LndTls {
    /// Trust exactly this certificate (the contents of LND's `tls.cert`, PEM).
    PinnedPem(String),
    /// Use public certificate authorities (hosted nodes with a real certificate).
    PublicCa,
}

#[derive(Clone)]
pub struct LndConfig {
    /// e.g. `https://127.0.0.1:8080`
    pub rest_url: String,
    /// Macaroon as hex.
    pub macaroon_hex: String,
    pub tls: LndTls,
}

pub struct LndRest {
    client: reqwest::Client,
    base: String,
    macaroon: String,
}

impl LndRest {
    pub fn new(config: &LndConfig) -> Result<Self> {
        let url = url::Url::parse(config.rest_url.trim())
            .map_err(|_| Error::config("the LND address is not a valid URL"))?;
        if url.scheme() != "https" {
            return Err(Error::config("the LND address must start with https://"));
        }
        let macaroon = check_macaroon_hex(&config.macaroon_hex)?;
        let mut builder = reqwest::Client::builder().timeout(Duration::from_secs(20));
        if let LndTls::PinnedPem(pem) = &config.tls {
            builder = builder.use_preconfigured_tls(pinned_tls_config(pem)?);
        }
        let client = builder.build().map_err(|e| Error::config(format!("could not set up the LND connection: {e}")))?;
        Ok(LndRest { client, base: url.as_str().trim_end_matches('/').to_string(), macaroon })
    }

    #[cfg(test)]
    fn for_test(base: &str) -> Self {
        LndRest { client: reqwest::Client::new(), base: base.to_string(), macaroon: "00".into() }
    }

    async fn call(&self, method: reqwest::Method, path: &str, body: Option<Value>) -> Result<std::result::Result<Value, LndError>> {
        let mut req = self
            .client
            .request(method, format!("{}{}", self.base, path))
            .header("Grpc-Metadata-macaroon", &self.macaroon);
        if let Some(b) = body {
            req = req.json(&b);
        }
        let resp = req.send().await.map_err(|e| {
            // Never include the request (and so the macaroon) in the message.
            Error::transient(format!("could not reach the Lightning node ({})", describe_reqwest(&e)))
        })?;
        let status = resp.status();
        let text = resp.text().await.map_err(|e| Error::transient(format!("Lightning node reply was cut short ({})", describe_reqwest(&e))))?;
        let value: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        if status.is_success() {
            return Ok(Ok(value));
        }
        let message = error_message(&value).unwrap_or_else(|| format!("HTTP {status}"));
        Ok(Err(LndError { status: status.as_u16(), message }))
    }

    async fn call_ok(&self, method: reqwest::Method, path: &str, body: Option<Value>) -> Result<Value> {
        self.call(method, path, body).await?.map_err(|e| e.into_error())
    }

    /// Arbitrary REST call with a long timeout. Test support only: lets the
    /// integration tests drive a *paying* node, which the application itself
    /// never does.
    #[cfg(any(test, feature = "mock"))]
    pub async fn test_call(&self, post: bool, path: &str, body: Option<Value>, timeout: Duration) -> Result<Value> {
        let method = if post { reqwest::Method::POST } else { reqwest::Method::GET };
        let mut req = self
            .client
            .request(method, format!("{}{}", self.base, path))
            .header("Grpc-Metadata-macaroon", &self.macaroon)
            .timeout(timeout);
        if let Some(b) = body {
            req = req.json(&b);
        }
        let resp = req.send().await.map_err(|e| Error::transient(describe_reqwest(&e)))?;
        let status = resp.status();
        let text = resp.text().await.map_err(|e| Error::transient(describe_reqwest(&e)))?;
        // Streaming endpoints send one JSON document per line; the last is the outcome.
        let last = text.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("");
        let value: Value = serde_json::from_str(last).unwrap_or(Value::Null);
        match error_message(&value) {
            Some(message) if !status.is_success() || value.get("error").is_some() => Err(Error::rejected(SERVICE, message)),
            _ if !status.is_success() => Err(Error::rejected(SERVICE, format!("HTTP {status}"))),
            _ => Ok(value),
        }
    }
}

struct LndError {
    status: u16,
    message: String,
}

impl LndError {
    fn is_not_found(&self) -> bool {
        let m = self.message.to_ascii_lowercase();
        self.status == 404 || m.contains("unable to locate invoice") || m.contains("no existing invoices") || m.contains("not found")
    }
    fn into_error(self) -> Error {
        let m = self.message.to_ascii_lowercase();
        // LND's own words for a macaroon it cannot parse or does not recognise.
        if m.contains("unmarshal v2") || m.contains("cannot decode macaroon") || m.contains("cannot get macaroon") || m.contains("verification failed") {
            return Error::rejected(
                SERVICE,
                "it could not read the macaroon. The macaroon is incomplete, or it was made by a different node or for a different network. Copy it again and save",
            );
        }
        if m.contains("permission denied") || self.status == 401 || self.status == 403 {
            return Error::rejected(SERVICE, format!("the macaroon does not allow this operation ({})", self.message));
        }
        if m.contains("wallet locked") || m.contains("wallet is encrypted") || m.contains("starting up") || m.contains("not yet ready") {
            return Error::transient(format!("the Lightning node is not ready ({})", self.message));
        }
        Error::rejected(SERVICE, self.message)
    }
}

/// LND's REST gateway reports errors as `{"code", "message"}` on unary calls
/// and as `{"error": {"code", "message"}}` on streaming ones.
fn error_message(value: &Value) -> Option<String> {
    value
        .get("message")
        .and_then(Value::as_str)
        .or_else(|| value.pointer("/error/message").and_then(Value::as_str))
        .or_else(|| value.get("error").and_then(Value::as_str))
        .map(str::to_string)
}

fn describe_reqwest(e: &reqwest::Error) -> String {
    if e.is_timeout() {
        "timed out".into()
    } else if e.is_connect() {
        let mut detail = String::from("connection failed");
        let mut source = std::error::Error::source(e);
        while let Some(s) = source {
            let text = s.to_string();
            if text.contains("certificate") || text.contains("Certificate") {
                detail = "the node's TLS certificate does not match the one configured".into();
            }
            source = s.source();
        }
        detail
    } else {
        "request failed".into()
    }
}

fn lenient_u64(v: Option<&Value>) -> u64 {
    match v {
        Some(Value::Number(n)) => n.as_u64().unwrap_or(0),
        Some(Value::String(s)) => s.parse().unwrap_or(0),
        _ => 0,
    }
}

fn parse_invoice_status(v: &Value) -> Result<InvoiceStatus> {
    let state = match v.get("state").and_then(Value::as_str).unwrap_or("OPEN") {
        "OPEN" => InvoiceState::Open,
        "ACCEPTED" => InvoiceState::Accepted,
        "SETTLED" => InvoiceState::Settled,
        "CANCELED" => InvoiceState::Canceled,
        other => return Err(Error::rejected(SERVICE, format!("unknown invoice state {other}"))),
    };
    let htlc_expiry_height = v
        .get("htlcs")
        .and_then(Value::as_array)
        .map(|htlcs| {
            htlcs
                .iter()
                .filter(|h| h.get("state").and_then(Value::as_str) == Some("ACCEPTED"))
                .map(|h| lenient_u64(h.get("expiry_height")) as u32)
                .filter(|h| *h > 0)
                .min()
        })
        .unwrap_or(None);
    Ok(InvoiceStatus { state, amount_paid_sats: lenient_u64(v.get("amt_paid_sat")), htlc_expiry_height })
}

#[async_trait]
impl Lightning for LndRest {
    async fn info(&self) -> Result<NodeInfo> {
        let v = self.call_ok(reqwest::Method::GET, "/v1/getinfo", None).await?;
        let network = v
            .get("chains")
            .and_then(Value::as_array)
            .and_then(|c| c.first())
            .and_then(|c| c.get("network"))
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string();
        Ok(NodeInfo {
            pubkey: v.get("identity_pubkey").and_then(Value::as_str).unwrap_or_default().to_string(),
            alias: crate::protocol::messages::sanitize_remote_text(v.get("alias").and_then(Value::as_str).unwrap_or_default()),
            network,
            block_height: lenient_u64(v.get("block_height")) as u32,
            synced_to_chain: v.get("synced_to_chain").and_then(Value::as_bool).unwrap_or(false),
            best_header_timestamp: lenient_u64(v.get("best_header_timestamp")),
            version: v.get("version").and_then(Value::as_str).unwrap_or_default().to_string(),
        })
    }

    async fn capacity(&self) -> Result<Option<Capacity>> {
        match self.call(reqwest::Method::GET, "/v1/channels", None).await? {
            // Read the channels the same way the built-in node's own list
            // does, so the two can never disagree. The summary at
            // `/v1/balance/channels` would be one call lighter but counts
            // reserves and commitment fees as receivable, which overstates
            // what a payment could actually bring in.
            Ok(v) => Ok(Some(Capacity::from_channels(&crate::ln::managed::parse_channels(&v, &Value::Null)))),
            // The recommended macaroon cannot read channels; that is fine.
            Err(e) if e.message.to_ascii_lowercase().contains("permission denied") => Ok(None),
            Err(e) => Err(e.into_error()),
        }
    }

    async fn add_hold_invoice(&self, req: &HoldInvoiceRequest) -> Result<String> {
        let body = json!({
            "hash": B64.encode(req.payment_hash),
            "value": req.amount_sats.to_string(),
            "memo": req.memo,
            "expiry": req.expiry_secs.to_string(),
            "cltv_expiry": req.cltv_expiry_blocks.to_string(),
            // Ask LND to add route hints ("Whether this invoice should include
            // routing hints for private channels"). It adds them only for
            // channels a payer could not otherwise find: unannounced ones, and
            // ones whose peer is not a public node. Without them a seller
            // whose inbound capacity is all in such channels cannot be paid at
            // all, and that is exactly the kind of channel a liquidity
            // provider opens. The cost is privacy: a hint names the peer and
            // the channel to whoever reads the invoice.
            "private": true,
        });
        let v = self.call_ok(reqwest::Method::POST, "/v2/invoices/hodl", Some(body)).await?;
        v.get("payment_request")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .ok_or_else(|| Error::rejected(SERVICE, "no invoice was returned"))
    }

    async fn lookup_invoice(&self, payment_hash: &[u8; 32]) -> Result<Option<InvoiceStatus>> {
        let path = format!("/v1/invoice/{}", hex::encode(payment_hash));
        match self.call(reqwest::Method::GET, &path, None).await? {
            Ok(v) => Ok(Some(parse_invoice_status(&v)?)),
            Err(e) if e.is_not_found() => Ok(None),
            Err(e) => Err(e.into_error()),
        }
    }

    async fn settle_invoice(&self, preimage: &[u8; 32]) -> Result<()> {
        let body = json!({ "preimage": B64.encode(preimage) });
        match self.call(reqwest::Method::POST, "/v2/invoices/settle", Some(body)).await? {
            Ok(_) => Ok(()),
            Err(e) if e.message.to_ascii_lowercase().contains("already settled") => Ok(()),
            Err(e) => Err(e.into_error()),
        }
    }

    async fn cancel_invoice(&self, payment_hash: &[u8; 32]) -> Result<()> {
        let body = json!({ "payment_hash": B64.encode(payment_hash) });
        match self.call(reqwest::Method::POST, "/v2/invoices/cancel", Some(body)).await? {
            Ok(_) => Ok(()),
            Err(e) if e.message.to_ascii_lowercase().contains("already canceled") => Ok(()),
            Err(e) => Err(e.into_error()),
        }
    }
}

/// Check that text is a complete LND macaroon in hex, and normalise it.
///
/// LND macaroons use the version-2 binary format: a first byte of 2, and a
/// final field holding a 32-byte signature (`06 20` followed by 32 bytes).
/// Checking that shape catches the common accident of a copy that lost its
/// last characters, which would otherwise only surface later as a parser
/// error from the node.
pub fn check_macaroon_hex(input: &str) -> Result<String> {
    let text: String = input.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_ascii_lowercase();
    if text.is_empty() {
        return Err(Error::config("no macaroon was given"));
    }
    if text.len() > 4000 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(Error::config("the macaroon must be pasted as hexadecimal text (the characters 0-9 and a-f)"));
    }
    let incomplete = || Error::config("the macaroon is incomplete: some characters are missing, most likely from the end. Copy it again");
    if text.len() % 2 != 0 {
        return Err(incomplete());
    }
    let bytes = hex::decode(&text).map_err(|_| incomplete())?;
    if bytes.first() != Some(&2) {
        return Err(Error::config("this is not an LND macaroon (it does not start the way one does)"));
    }
    if bytes.len() < 40 || bytes[bytes.len() - 34..bytes.len() - 32] != [0x06, 0x20] {
        return Err(incomplete());
    }
    Ok(text)
}

/// Decode the first certificate in a PEM file.
pub fn certificate_from_pem(pem: &str) -> Result<Vec<u8>> {
    const BEGIN: &str = "-----BEGIN CERTIFICATE-----";
    const END: &str = "-----END CERTIFICATE-----";
    let start = pem.find(BEGIN).ok_or_else(|| Error::config("the TLS certificate is not a PEM certificate"))? + BEGIN.len();
    let end = pem[start..].find(END).ok_or_else(|| Error::config("the TLS certificate is incomplete"))? + start;
    let b64: String = pem[start..end].chars().filter(|c| !c.is_whitespace()).collect();
    let der = B64.decode(b64).map_err(|_| Error::config("the TLS certificate is not valid base64"))?;
    if der.len() < 64 {
        return Err(Error::config("the TLS certificate is too short to be real"));
    }
    Ok(der)
}

/// Accepts exactly one certificate, byte for byte, and still verifies that the
/// server holds its private key.
#[derive(Debug)]
struct PinnedCertVerifier {
    pinned: Vec<u8>,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for PinnedCertVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> std::result::Result<ServerCertVerified, rustls::Error> {
        if end_entity.as_ref() == self.pinned.as_slice() {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::InvalidCertificate(rustls::CertificateError::ApplicationVerificationFailure))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

pub(crate) fn pinned_tls_config(pem: &str) -> Result<rustls::ClientConfig> {
    let pinned = certificate_from_pem(pem)?;
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(|e| Error::config(format!("TLS setup failed: {e}")))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(PinnedCertVerifier { pinned, provider }))
        .with_no_client_auth();
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    /// A scripted HTTP responder: records each request and replies with the
    /// next canned `(status, body)`.
    async fn serve(replies: Vec<(u16, &'static str)>) -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen2 = seen.clone();
        tokio::spawn(async move {
            for (status, body) in replies {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                loop {
                    let n = sock.read(&mut chunk).await.unwrap();
                    buf.extend_from_slice(&chunk[..n]);
                    let text = String::from_utf8_lossy(&buf).to_string();
                    if let Some(head_end) = text.find("\r\n\r\n") {
                        let len = text
                            .lines()
                            .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap()))
                            .unwrap_or(0);
                        if buf.len() >= head_end + 4 + len || n == 0 {
                            break;
                        }
                    }
                    if n == 0 {
                        break;
                    }
                }
                seen2.lock().unwrap().push(String::from_utf8_lossy(&buf).to_string());
                let resp = format!(
                    "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                sock.write_all(resp.as_bytes()).await.unwrap();
            }
        });
        (format!("http://{addr}"), seen)
    }

    #[tokio::test]
    async fn hold_invoice_lifecycle_requests_and_parsing() {
        let hash = [0xabu8; 32];
        let (base, seen) = serve(vec![
            (200, r#"{"payment_request":"lntb1xyz","add_index":"5"}"#),
            (200, r#"{"state":"OPEN","amt_paid_sat":"0","htlcs":[]}"#),
            (200, r#"{"state":"ACCEPTED","amt_paid_sat":"135","htlcs":[{"state":"ACCEPTED","expiry_height":2500040,"amt_msat":"135000"},{"state":"CANCELED","expiry_height":2500001}]}"#),
            (200, r#"{}"#),
            (200, r#"{"state":"SETTLED","amt_paid_sat":"135","htlcs":[{"state":"SETTLED","expiry_height":2500040}]}"#),
            (404, r#"{"code":5,"message":"unable to locate invoice","details":[]}"#),
            (500, r#"{"code":2,"message":"invoice with payment hash already exists"}"#),
        ])
        .await;
        let lnd = LndRest::for_test(&base);

        let req = HoldInvoiceRequest { payment_hash: hash, amount_sats: 135, memo: "m".into(), expiry_secs: 600, cltv_expiry_blocks: 40 };
        assert_eq!(lnd.add_hold_invoice(&req).await.unwrap(), "lntb1xyz");
        assert_eq!(lnd.lookup_invoice(&hash).await.unwrap().unwrap().state, InvoiceState::Open);
        let accepted = lnd.lookup_invoice(&hash).await.unwrap().unwrap();
        assert_eq!(accepted.state, InvoiceState::Accepted);
        assert_eq!(accepted.amount_paid_sats, 135);
        assert_eq!(accepted.htlc_expiry_height, Some(2_500_040));
        lnd.settle_invoice(&[1u8; 32]).await.unwrap();
        let settled = lnd.lookup_invoice(&hash).await.unwrap().unwrap();
        assert_eq!(settled.state, InvoiceState::Settled);
        assert_eq!(settled.htlc_expiry_height, None);
        assert!(lnd.lookup_invoice(&hash).await.unwrap().is_none());
        assert!(matches!(lnd.add_hold_invoice(&req).await, Err(Error::Rejected { .. })));

        let seen = seen.lock().unwrap();
        assert!(seen[0].starts_with("POST /v2/invoices/hodl "));
        // Hash is base64 in bodies, hex in paths; integers are strings.
        assert!(seen[0].contains(&format!("\"hash\":\"{}\"", B64.encode(hash))));
        assert!(seen[0].contains("\"value\":\"135\"") && seen[0].contains("\"cltv_expiry\":\"40\""));
        // Route hints, or inbound capacity in unannounced channels is unusable.
        assert!(seen[0].contains("\"private\":true"), "{}", seen[0]);
        assert!(seen[0].to_ascii_lowercase().contains("grpc-metadata-macaroon: 00"));
        assert!(seen[1].starts_with(&format!("GET /v1/invoice/{} ", hex::encode(hash))));
        assert!(seen[3].starts_with("POST /v2/invoices/settle "));
        assert!(seen[3].contains(&B64.encode([1u8; 32])));
    }

    /// One channel opened by the peer (inbound, unannounced, as a liquidity
    /// provider leaves it), one opened by us (mostly outbound, announced),
    /// and one that is not active and so cannot carry anything.
    const CHANNELS: &str = r#"{"channels":[
        {"active":true,"private":true,"initiator":false,"remote_pubkey":"02bb","channel_point":"aa:0",
         "capacity":"300000","local_balance":"0","remote_balance":"300000","unsettled_balance":"0",
         "local_constraints":{"chan_reserve_sat":"3000"},"remote_constraints":{"chan_reserve_sat":"3000"},
         "fee_per_kw":"2500","commitment_type":"ANCHORS"},
        {"active":true,"private":false,"initiator":true,"remote_pubkey":"02cc","channel_point":"bb:0",
         "capacity":"200000","local_balance":"150000","remote_balance":"50000","unsettled_balance":"0",
         "local_constraints":{"chan_reserve_sat":"2000"},"remote_constraints":{"chan_reserve_sat":"2000"},
         "fee_per_kw":"2500","commitment_type":"ANCHORS"},
        {"active":false,"private":false,"initiator":false,"remote_pubkey":"02dd","channel_point":"cc:0",
         "capacity":"500000","local_balance":"0","remote_balance":"500000","unsettled_balance":"0",
         "local_constraints":{"chan_reserve_sat":"5000"},"remote_constraints":{"chan_reserve_sat":"5000"},
         "fee_per_kw":"2500","commitment_type":"ANCHORS"}]}"#;

    #[tokio::test]
    async fn capacity_counts_what_could_really_move() {
        let (base, _) = serve(vec![(200, CHANNELS)]).await;
        let c = LndRest::for_test(&base).capacity().await.unwrap().unwrap();
        // The peer's channel can bring in all of it but its own reserve, the
        // commitment fees and the anchors; ours only the 50,000 on their side
        // less their reserve.
        assert_eq!(c.receivable_sats, 288_999 + 48_000);
        assert_eq!(c.largest_single_sats, 288_999, "one payment cannot exceed one channel");
        assert_eq!(c.sendable_sats, 139_999, "what we could pay out, and so turn back into room to receive");
        assert_eq!(c.unannounced_sats, 288_999, "all the inbound is in a channel only a route hint reaches");
        assert_eq!(c.channels, 2, "the offline channel is not counted");
    }

    #[tokio::test]
    async fn optional_balance_and_error_mapping() {
        let (base, _) = serve(vec![
            (200, CHANNELS),
            (500, r#"{"code":2,"message":"permission denied"}"#),
            (500, r#"{"code":2,"message":"permission denied"}"#),
            (200, r#"{"identity_pubkey":"02aa","alias":"seller\u0007","block_height":2500000,"synced_to_chain":true,"chains":[{"chain":"bitcoin","network":"testnet"}],"version":"0.18.0"}"#),
        ])
        .await;
        let lnd = LndRest::for_test(&base);
        assert_eq!(lnd.capacity().await.unwrap().unwrap().channels, 2);
        // A macaroon that cannot read channels is not an error: capacity is
        // simply unknown, and the seller is told so rather than warned.
        assert_eq!(lnd.capacity().await.unwrap(), None);
        let err = lnd.cancel_invoice(&[0u8; 32]).await.unwrap_err().to_string();
        assert!(err.contains("macaroon"), "{err}");
        let info = lnd.info().await.unwrap();
        assert_eq!(info.network, "testnet");
        assert_eq!(info.block_height, 2_500_000);
        assert_eq!(info.alias, "seller");
        // Unreachable node is a transient error, and the message carries no credentials.
        let dead = LndRest::for_test("http://127.0.0.1:1");
        let err = dead.info().await.unwrap_err();
        assert!(err.is_transient());
        assert!(!err.to_string().contains("00"));
    }

    /// A structurally valid (but meaningless) version-2 macaroon.
    fn test_macaroon() -> String {
        let mut bytes = vec![0x02, 0x01, 0x03, b'l', b'n', b'd', 0x02, 0x04, 1, 2, 3, 4, 0x00, 0x00];
        bytes.extend_from_slice(&[0x06, 0x20]);
        bytes.extend_from_slice(&[0xab; 32]);
        hex::encode(bytes)
    }

    #[test]
    fn truncated_or_foreign_macaroons_are_caught_before_they_are_used() {
        let good = test_macaroon();
        assert_eq!(check_macaroon_hex(&good).unwrap(), good);
        // Whitespace and upper case from copying are tolerated.
        let messy = format!("  {}\n{} ", &good[..20].to_ascii_uppercase(), &good[20..]);
        assert_eq!(check_macaroon_hex(&messy).unwrap(), good);
        // The real-world accident: the last byte (two characters) lost in copying.
        let err = check_macaroon_hex(&good[..good.len() - 2]).unwrap_err().to_string();
        assert!(err.contains("incomplete"), "{err}");
        assert!(check_macaroon_hex(&good[..good.len() - 1]).unwrap_err().to_string().contains("incomplete"));
        assert!(check_macaroon_hex(&good[..40]).unwrap_err().to_string().contains("incomplete"));
        // Not hex, not a macaroon, nothing at all.
        assert!(check_macaroon_hex("AgEDbG5k").is_err());
        assert!(check_macaroon_hex(&format!("03{}", &good[2..])).unwrap_err().to_string().contains("not an LND macaroon"));
        assert!(check_macaroon_hex("   ").is_err());
        // The check does not echo the credential back in its error.
        assert!(!check_macaroon_hex(&good[..good.len() - 2]).unwrap_err().to_string().contains(&good[..16]));
    }

    #[test]
    fn config_validation() {
        let ok = LndConfig { rest_url: "https://127.0.0.1:8080".into(), macaroon_hex: test_macaroon(), tls: LndTls::PublicCa };
        assert!(LndRest::new(&ok).is_ok());
        let mut c = ok.clone();
        c.rest_url = "http://127.0.0.1:8080".into();
        assert!(LndRest::new(&c).is_err());
        let mut c = ok.clone();
        c.macaroon_hex = "not hex".into();
        assert!(LndRest::new(&c).is_err());
        let mut c = ok.clone();
        c.tls = LndTls::PinnedPem("garbage".into());
        assert!(LndRest::new(&c).is_err());
        assert!(certificate_from_pem("-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----").is_err());
    }
}
