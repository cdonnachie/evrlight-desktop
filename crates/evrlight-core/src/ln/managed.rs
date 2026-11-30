//! An LND node that the application installs, starts and unlocks itself.
//!
//! This exists so a seller does not have to set up Lightning by hand. It is a
//! different trust arrangement from connecting to the seller's own node:
//!
//! * with an external node the application only ever holds a macaroon that
//!   cannot spend;
//! * with a managed node the application starts the process, creates the
//!   wallet, and holds the wallet password. It controls that node completely.
//!
//! To keep the consequences of that contained, the swap engine is still given
//! only the restricted macaroon (`invoices:read invoices:write info:read`).
//! The administrative credential LND writes to its own folder is used here,
//! for setup, and nowhere else.
//!
//! What this module does:
//!
//! 1. [`install`] downloads one specific LND release and refuses it unless the
//!    archive *and* the binary inside match SHA-256 values compiled into this
//!    file. Those values come from the release manifest published by the LND
//!    developers. The manifest's PGP signature is **not** checked here; the
//!    pin is only as good as the manifest was when it was copied.
//! 2. [`ManagedNode`] runs that binary with every listener on localhost and
//!    no inbound peer port, using the Neutrino light client (no Bitcoin node).
//!    On testnet the Bitcoin chain is **testnet4**: its history is short
//!    enough that a first sync was measured at about 40 seconds and 51 MB
//!    (2026-11-29, 163,993 blocks), against 5.4 million blocks for testnet3,
//!    and it lacks testnet3's bursts of thousands of blocks, which would run
//!    down a held payment's time limit far faster than the Evrmore side
//!    assumes. Nothing on the Evrmore side depends on which Bitcoin test
//!    network is used; buyer and seller only have to be on the same one.
//!    **Signet** can be chosen instead ([`BitcoinChain`]): its blocks arrive
//!    on a steady schedule and its Lightning network is several times larger,
//!    but LND cannot discover Lightning peers there by itself (see
//!    [`BitcoinChain::gossip_seeds`]).
//! 3. Wallet creation and unlocking go through LND's own REST interface over
//!    a connection pinned to the certificate LND generated.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::error::{Error, Result};
use crate::ln::lnd::{LndConfig, LndTls};
use crate::network::Network;

const SERVICE: &str = "Lightning node";

/// One pinned LND build.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LndRelease {
    pub version: &'static str,
    /// File name of the release archive.
    pub archive: &'static str,
    pub archive_sha256: &'static str,
    /// Path of the `lnd` binary inside the archive.
    pub binary_in_archive: &'static str,
    pub binary_sha256: &'static str,
}

pub const LND_VERSION: &str = "v0.21.8-beta";

/// Values from `manifest-v0.21.8-beta.txt` of the official LND release.
const RELEASES: &[(&str, &str, LndRelease)] = &[
    (
        "windows",
        "x86_64",
        LndRelease {
            version: LND_VERSION,
            archive: "lnd-windows-amd64-v0.21.8-beta.zip",
            archive_sha256: "5da4ec92aa9aaa5a1ff8a48e11866dcc8b5e470c87576c34594bc08890e0e785",
            binary_in_archive: "lnd-windows-amd64-v0.21.8-beta/lnd.exe",
            binary_sha256: "60e6f35365239821c19acb5297de5fa2d3d7a744624452c553714c8183e706aa",
        },
    ),
    (
        "linux",
        "x86_64",
        LndRelease {
            version: LND_VERSION,
            archive: "lnd-linux-amd64-v0.21.8-beta.tar.gz",
            archive_sha256: "4910a14801e10164ca2ea67f5935e2486874331d56bbd0638a68c6158a8e82c9",
            binary_in_archive: "lnd-linux-amd64-v0.21.8-beta/lnd",
            binary_sha256: "daa1a6c0c1c83fd48cc6f283b39ce6882828ecb00205dd03ecd3c539545677e8",
        },
    ),
    (
        "macos",
        "x86_64",
        LndRelease {
            version: LND_VERSION,
            archive: "lnd-darwin-amd64-v0.21.8-beta.tar.gz",
            archive_sha256: "8074ff97f4f6ff3a8ec9c7b48300ccad9c7a0c7000f1924816b4ca9aec2fa952",
            binary_in_archive: "lnd-darwin-amd64-v0.21.8-beta/lnd",
            binary_sha256: "c415c88710099310222f5d48a65c2fa2cc1d720ef82a8742b68a70f9c60375de",
        },
    ),
    (
        "macos",
        "aarch64",
        LndRelease {
            version: LND_VERSION,
            archive: "lnd-darwin-arm64-v0.21.8-beta.tar.gz",
            archive_sha256: "7285680ddda27e6c640b4608d2ec089a1690ba6fd2cafa98e2a0964c4f0b2024",
            binary_in_archive: "lnd-darwin-arm64-v0.21.8-beta/lnd",
            binary_sha256: "2514858006895be097e64c508edb401996918405569cc9ad9f64b025964e9362",
        },
    ),
];

impl LndRelease {
    /// The pinned release for the platform this program was built for.
    pub fn for_this_platform() -> Result<&'static LndRelease> {
        Self::for_platform(std::env::consts::OS, std::env::consts::ARCH)
    }

    pub fn for_platform(os: &str, arch: &str) -> Result<&'static LndRelease> {
        RELEASES
            .iter()
            .find(|(o, a, _)| *o == os && *a == arch)
            .map(|(_, _, r)| r)
            .ok_or_else(|| Error::config(format!("there is no pinned LND build for {os}/{arch}; connect your own LND node instead")))
    }

    pub fn url(&self) -> String {
        format!("https://github.com/lightningnetwork/lnd/releases/download/{}/{}", self.version, self.archive)
    }

    /// File name of the installed binary.
    pub fn binary_name(&self) -> &'static str {
        if self.binary_in_archive.ends_with(".exe") {
            "lnd.exe"
        } else {
            "lnd"
        }
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Check an archive against its pin and pull the `lnd` binary out of it,
/// checking that against its own pin too.
pub fn extract_verified(archive: &[u8], release: &LndRelease) -> Result<Vec<u8>> {
    let got = sha256_hex(archive);
    if got != release.archive_sha256 {
        return Err(Error::validation(format!(
            "the downloaded LND archive does not match the expected checksum (got {got}). It was not installed."
        )));
    }
    let binary = if release.archive.ends_with(".zip") {
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(archive))
            .map_err(|e| Error::validation(format!("the LND archive could not be opened: {e}")))?;
        let mut file = zip
            .by_name(release.binary_in_archive)
            .map_err(|_| Error::validation("the LND archive does not contain the expected program"))?;
        let mut out = Vec::new();
        std::io::Read::read_to_end(&mut file, &mut out).map_err(|e| Error::validation(format!("the LND archive is damaged: {e}")))?;
        out
    } else {
        let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(archive));
        let mut found = None;
        for entry in tar.entries().map_err(|e| Error::validation(format!("the LND archive could not be opened: {e}")))? {
            let mut entry = entry.map_err(|e| Error::validation(format!("the LND archive is damaged: {e}")))?;
            let matches = entry.path().map(|p| p.to_string_lossy().replace('\\', "/") == release.binary_in_archive).unwrap_or(false);
            if matches {
                let mut out = Vec::new();
                std::io::Read::read_to_end(&mut entry, &mut out).map_err(|e| Error::validation(format!("the LND archive is damaged: {e}")))?;
                found = Some(out);
                break;
            }
        }
        found.ok_or_else(|| Error::validation("the LND archive does not contain the expected program"))?
    };
    if sha256_hex(&binary) != release.binary_sha256 {
        return Err(Error::validation("the program inside the LND archive does not match the expected checksum. It was not installed."));
    }
    Ok(binary)
}

/// Where the binary for `release` lives under `root`.
pub fn installed_path(root: &Path, release: &LndRelease) -> PathBuf {
    root.join(release.version).join(release.binary_name())
}

/// True if the binary is present and still matches its pin.
pub fn is_installed(root: &Path, release: &LndRelease) -> bool {
    std::fs::read(installed_path(root, release)).map(|b| sha256_hex(&b) == release.binary_sha256).unwrap_or(false)
}

/// Download the pinned release, verify it, and place the binary under `root`.
pub async fn install(root: &Path, release: &LndRelease) -> Result<PathBuf> {
    let dest = installed_path(root, release);
    if is_installed(root, release) {
        return Ok(dest);
    }
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(600))
        .build()
        .map_err(|e| Error::config(format!("could not prepare the download: {e}")))?;
    let resp = client
        .get(release.url())
        .send()
        .await
        .map_err(|_| Error::transient("LND could not be downloaded. Check the internet connection and try again."))?;
    if !resp.status().is_success() {
        return Err(Error::transient(format!("LND could not be downloaded (HTTP {}).", resp.status())));
    }
    if resp.content_length().is_some_and(|n| n > 200 * 1024 * 1024) {
        return Err(Error::validation("the LND download is far larger than expected. It was not installed."));
    }
    let bytes = resp.bytes().await.map_err(|_| Error::transient("the LND download was interrupted. Try again."))?;
    let binary = extract_verified(&bytes, release)?;
    place_binary(&dest, &binary)?;
    Ok(dest)
}

fn place_binary(dest: &Path, binary: &[u8]) -> Result<()> {
    let dir = dest.parent().ok_or_else(|| Error::internal("no parent folder"))?;
    std::fs::create_dir_all(dir).map_err(|e| Error::config(format!("could not create {}: {e}", dir.display())))?;
    let tmp = dest.with_extension("partial");
    std::fs::write(&tmp, binary).map_err(|e| Error::config(format!("could not write the LND program: {e}")))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755)).map_err(|e| Error::config(e.to_string()))?;
    }
    std::fs::rename(&tmp, dest).map_err(|e| Error::config(format!("could not install the LND program: {e}")))
}

/// How the managed node follows the Bitcoin chain.
#[derive(Clone, Debug)]
pub enum ChainBackend {
    /// LND's built-in light client. No Bitcoin node required.
    Neutrino,
    /// A local Bitcoin Core. Used for regtest development and tests.
    Bitcoind { rpc_host: String, rpc_user: String, rpc_pass: String, zmq_block: String, zmq_tx: String },
}

/// Which Bitcoin network the managed node runs on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BitcoinChain {
    Testnet4,
    Signet,
    /// Local development and tests only.
    Regtest,
}

impl BitcoinChain {
    /// The application network this Bitcoin network goes with.
    pub fn network(self) -> Network {
        match self {
            BitcoinChain::Testnet4 | BitcoinChain::Signet => Network::Testnet,
            BitcoinChain::Regtest => Network::Regtest,
        }
    }

    /// Name used for this node's folder and its credential-store entries.
    /// Testnet4 keeps "testnet", the name it had before signet could be chosen.
    pub fn storage_name(self) -> &'static str {
        match self {
            BitcoinChain::Testnet4 => "testnet",
            BitcoinChain::Signet => "signet",
            BitcoinChain::Regtest => "regtest",
        }
    }

    /// LND's own name for the network (its flag and its data sub-folder).
    pub fn lnd_name(self) -> &'static str {
        match self {
            BitcoinChain::Testnet4 => "testnet4",
            BitcoinChain::Signet => "signet",
            BitcoinChain::Regtest => "regtest",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            BitcoinChain::Testnet4 => "Bitcoin testnet4",
            BitcoinChain::Signet => "Bitcoin signet",
            BitcoinChain::Regtest => "Bitcoin regtest",
        }
    }

    /// Lightning nodes to connect to when the node knows nobody, purely to
    /// learn the map of the network. `pubkey@host:port`.
    ///
    /// On testnet4 LND finds such peers itself through DNS. On signet it has
    /// no way to (it logs "no addresses found"), so a node there would never
    /// learn of any other node and could suggest no peers. These were the
    /// best-connected signet nodes with public addresses, run by three
    /// different operators, when the network was surveyed on 2026-11-29.
    /// Connecting commits nothing: no channel is opened and no funds move.
    /// They are not recommendations, and any of them may be gone.
    pub fn gossip_seeds(self) -> &'static [&'static str] {
        match self {
            BitcoinChain::Signet => &[
                "02d37dd04cd27c141708e883e622583792e59de8c93c24c13e5df31fd6aa942102@45.94.168.5:9731",
                "0288fa27c07c47278bc3f54e8cc8c04857c3a1accd1607e5fec406bf193f60190f@95.216.185.106:19735",
                "03c3cb5270df8fdb7c8cbe496430871718cc78e8b781c99a30a921a6743c3e07eb@34.138.240.132:9735",
                "0244bb7ba2392ab2d493ad04ad4afcd482ca44a2bfe5b42bcc830bfe00e5b08082@34.138.100.228:9735",
            ],
            BitcoinChain::Testnet4 | BitcoinChain::Regtest => &[],
        }
    }
}

#[derive(Clone, Debug)]
pub struct ManagedConfig {
    pub chain: BitcoinChain,
    pub binary: PathBuf,
    /// LND's data folder for this network.
    pub dir: PathBuf,
    pub rpc_port: u16,
    pub rest_port: u16,
    /// Port for Lightning peers, on this computer only. With `None` the node
    /// accepts no peer connections at all.
    pub p2p_port: Option<u16>,
    pub backend: ChainBackend,
}

impl ManagedConfig {
    /// Command-line arguments for LND. Every listener is bound to localhost.
    /// That includes the peer port: another node on this computer (a second
    /// copy of the application, say) can connect to it, and nothing on the
    /// network can.
    pub fn args(&self) -> Vec<String> {
        let mut args = vec![
            format!("--lnddir={}", self.dir.display()),
            format!("--bitcoin.{}", self.chain.lnd_name()),
            match self.p2p_port {
                Some(port) => format!("--listen=127.0.0.1:{port}"),
                None => "--nolisten".to_string(),
            },
            format!("--rpclisten=127.0.0.1:{}", self.rpc_port),
            format!("--restlisten=127.0.0.1:{}", self.rest_port),
            "--alias=evrlight-desktop".to_string(),
            "--debuglevel=info".to_string(),
        ];
        match &self.backend {
            ChainBackend::Neutrino => args.push("--bitcoin.node=neutrino".to_string()),
            ChainBackend::Bitcoind { rpc_host, rpc_user, rpc_pass, zmq_block, zmq_tx } => {
                args.push("--bitcoin.node=bitcoind".to_string());
                args.push(format!("--bitcoind.rpchost={rpc_host}"));
                args.push(format!("--bitcoind.rpcuser={rpc_user}"));
                args.push(format!("--bitcoind.rpcpass={rpc_pass}"));
                args.push(format!("--bitcoind.zmqpubrawblock={zmq_block}"));
                args.push(format!("--bitcoind.zmqpubrawtx={zmq_tx}"));
            }
        }
        args
    }

    fn network_dir(&self) -> PathBuf {
        self.dir.join("data").join("chain").join("bitcoin").join(self.chain.lnd_name())
    }

    pub fn tls_cert_path(&self) -> PathBuf {
        self.dir.join("tls.cert")
    }

    pub fn admin_macaroon_path(&self) -> PathBuf {
        self.network_dir().join("admin.macaroon")
    }

    /// LND's static channel backup. Needed, with the seed, to recover channel funds.
    pub fn channel_backup_path(&self) -> PathBuf {
        self.network_dir().join("channel.backup")
    }

    pub fn wallet_db_path(&self) -> PathBuf {
        self.network_dir().join("wallet.db")
    }

    pub fn rest_url(&self) -> String {
        format!("https://127.0.0.1:{}", self.rest_port)
    }
}

/// LND's own description of where it is in starting up.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WalletState {
    /// The process is not answering yet.
    Starting,
    /// No wallet has been created.
    NoWallet,
    Locked,
    /// Unlocked; the main interface is still coming up.
    Unlocked,
    /// Fully usable.
    Active,
}

/// The restricted permissions handed to the swap engine: create, settle and
/// cancel invoices, read node information, and read (never change) channel
/// balances, so that a listing can be checked against what the node can
/// actually receive. Nothing here can pay, open or close a channel, make an
/// address or touch on-chain funds.
pub const ENGINE_PERMISSIONS: &[(&str, &str)] = &[("invoices", "read"), ("invoices", "write"), ("info", "read"), ("offchain", "read")];

/// A running (or adopted) managed LND process.
pub struct ManagedNode {
    cfg: ManagedConfig,
    child: Mutex<Option<Child>>,
}

impl ManagedNode {
    /// A handle to a node that may already be running on the configured
    /// port (left over from a previous run of the application). Starts
    /// nothing; use [`ManagedNode::state`] to see whether anything answers.
    pub fn attach(cfg: ManagedConfig) -> Self {
        ManagedNode { cfg, child: Mutex::new(None) }
    }

    /// Start a new LND process.
    pub fn spawn(cfg: ManagedConfig) -> Result<Self> {
        let node = ManagedNode { cfg, child: Mutex::new(None) };
        std::fs::create_dir_all(&node.cfg.dir).map_err(|e| Error::config(format!("could not create {}: {e}", node.cfg.dir.display())))?;
        let mut command = Command::new(&node.cfg.binary);
        command.args(node.cfg.args()).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // CREATE_NO_WINDOW: no console window flashes up.
            command.creation_flags(0x0800_0000);
        }
        let child = command.spawn().map_err(|e| Error::config(format!("the Lightning node could not be started: {e}")))?;
        *node.child.lock().unwrap() = Some(child);
        Ok(node)
    }

    pub fn config(&self) -> &ManagedConfig {
        &self.cfg
    }

    /// True if this object started the process (rather than adopting one).
    pub fn owns_process(&self) -> bool {
        self.child.lock().unwrap().is_some()
    }

    /// False once a process this object started has exited.
    pub fn process_alive(&self) -> bool {
        match self.child.lock().unwrap().as_mut() {
            Some(child) => matches!(child.try_wait(), Ok(None)),
            // Adopted: we have no handle; liveness is judged by `state()`.
            None => true,
        }
    }

    fn pinned_client(&self) -> Result<Option<reqwest::Client>> {
        let Ok(pem) = std::fs::read_to_string(self.cfg.tls_cert_path()) else { return Ok(None) };
        let tls = crate::ln::lnd::pinned_tls_config(&pem)?;
        let client = reqwest::Client::builder()
            .use_preconfigured_tls(tls)
            .timeout(Duration::from_secs(60))
            .build()
            .map_err(|e| Error::config(format!("could not set up the connection to the Lightning node: {e}")))?;
        Ok(Some(client))
    }

    async fn rest(&self, post: bool, path: &str, body: Option<Value>, macaroon_hex: Option<&str>) -> Result<Value> {
        let client = self.pinned_client()?.ok_or_else(|| Error::transient("the Lightning node is still starting"))?;
        let url = format!("{}{}", self.cfg.rest_url(), path);
        let mut req = if post { client.post(url) } else { client.get(url) };
        if let Some(m) = macaroon_hex {
            req = req.header("Grpc-Metadata-macaroon", m);
        }
        if let Some(b) = body {
            req = req.json(&b);
        }
        let resp = req.send().await.map_err(|_| Error::transient("the Lightning node is not answering"))?;
        let ok = resp.status().is_success();
        let text = resp.text().await.map_err(|_| Error::transient("the Lightning node's reply was cut short"))?;
        let value: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        if ok {
            return Ok(value);
        }
        let message = value
            .get("message")
            .and_then(Value::as_str)
            .or_else(|| value.pointer("/error/message").and_then(Value::as_str))
            .unwrap_or("request refused")
            .to_string();
        Err(Error::rejected(SERVICE, message))
    }

    /// Ask LND where it is. Never fails just because LND is not up yet.
    pub async fn state(&self) -> Result<WalletState> {
        match self.rest(false, "/v1/state", None, None).await {
            Ok(v) => Ok(match v.get("state").and_then(Value::as_str).unwrap_or("") {
                "NON_EXISTING" => WalletState::NoWallet,
                "LOCKED" => WalletState::Locked,
                "UNLOCKED" | "RPC_ACTIVE" => WalletState::Unlocked,
                "SERVER_ACTIVE" => WalletState::Active,
                _ => WalletState::Starting,
            }),
            Err(e) if e.is_transient() => Ok(WalletState::Starting),
            Err(e) => Err(e),
        }
    }

    /// Wait until LND reports one of `wanted`, or time out.
    pub async fn wait_for(&self, wanted: &[WalletState], timeout: Duration) -> Result<WalletState> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let state = self.state().await?;
            if wanted.contains(&state) {
                return Ok(state);
            }
            if !self.process_alive() {
                return Err(Error::rejected(SERVICE, "the Lightning node stopped unexpectedly. Its log is in its data folder."));
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(Error::transient("the Lightning node is taking longer than expected to start"));
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    /// Ask LND for a fresh 24-word seed. Nothing is created yet. LND cannot
    /// show a wallet's seed again later, so the caller must keep these words
    /// before passing them to [`ManagedNode::init_wallet`].
    pub async fn generate_seed(&self) -> Result<Vec<String>> {
        let seed = self.rest(false, "/v1/genseed", None, None).await?;
        let words: Vec<String> = seed
            .get("cipher_seed_mnemonic")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
            .unwrap_or_default();
        if words.len() != 24 || words.iter().any(|w| w.is_empty() || !w.bytes().all(|b| b.is_ascii_lowercase())) {
            return Err(Error::rejected(SERVICE, "did not return a 24-word seed"));
        }
        Ok(words)
    }

    /// Create the wallet from `words`, protected by `password`.
    pub async fn init_wallet(&self, password: &str, words: &[String]) -> Result<()> {
        if password.len() < 8 {
            return Err(Error::internal("LND requires a wallet password of at least 8 characters"));
        }
        let body = json!({ "wallet_password": B64.encode(password), "cipher_seed_mnemonic": words });
        self.rest(true, "/v1/initwallet", Some(body), None).await.map(|_| ())
    }

    pub async fn unlock(&self, password: &str) -> Result<()> {
        let body = json!({ "wallet_password": B64.encode(password) });
        self.rest(true, "/v1/unlockwallet", Some(body), None).await.map(|_| ())
    }

    fn admin_macaroon(&self) -> Result<String> {
        std::fs::read(self.cfg.admin_macaroon_path())
            .map(hex::encode)
            .map_err(|_| Error::transient("the Lightning node has not finished setting up its credentials"))
    }

    /// Bake the restricted macaroon the swap engine uses.
    pub async fn bake_engine_macaroon(&self) -> Result<String> {
        let permissions: Vec<Value> = ENGINE_PERMISSIONS.iter().map(|(entity, action)| json!({ "entity": entity, "action": action })).collect();
        let admin = self.admin_macaroon()?;
        let v = self.rest(true, "/v1/macaroon", Some(json!({ "permissions": permissions })), Some(&admin)).await?;
        let hex_macaroon = v.get("macaroon").and_then(Value::as_str).unwrap_or_default().to_string();
        if hex_macaroon.is_empty() || !hex_macaroon.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Error::rejected(SERVICE, "did not return a usable macaroon"));
        }
        Ok(hex_macaroon)
    }

    /// Connection details for the swap engine, using the restricted macaroon.
    pub fn connection(&self, engine_macaroon_hex: &str) -> Result<LndConfig> {
        let pem = std::fs::read_to_string(self.cfg.tls_cert_path())
            .map_err(|_| Error::transient("the Lightning node has not created its certificate yet"))?;
        Ok(LndConfig { rest_url: self.cfg.rest_url(), macaroon_hex: engine_macaroon_hex.to_string(), tls: LndTls::PinnedPem(pem) })
    }

    /// Ask LND to shut down cleanly; kill the process if it will not.
    pub async fn stop(&self) {
        // Only an unlocked node accepts the request; a locked or starting one
        // holds nothing in memory that a clean shutdown would save.
        let asked = match self.admin_macaroon() {
            Ok(admin) => self.rest(true, "/v1/stop", Some(json!({})), Some(&admin)).await.is_ok(),
            Err(_) => false,
        };
        let child = self.child.lock().unwrap().take();
        if let Some(mut child) = child {
            for _ in 0..if asked { 60 } else { 0 } {
                if !matches!(child.try_wait(), Ok(None)) {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for ManagedNode {
    fn drop(&mut self) {
        // Last resort if `stop` was never awaited: do not leave it running
        // with nobody supervising it.
        if let Some(mut child) = self.child.lock().unwrap().take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

// ------------------------------------------------- funding and channels ---
//
// Everything below uses the node's administrative credential, because it
// concerns the node's own money: its on-chain wallet and its channels. It is
// reachable only from the setup screens of a built-in node. Nothing here can
// pay an invoice or send coins to an arbitrary address. What can move funds:
// `open_channel` locks the wallet's coins into a channel with a chosen peer,
// and its `push_sats` hands part of them to that peer for good.

/// One more thing here moves funds: `pay_invoice` sends a Lightning payment
/// from the node's channels. It is given an invoice by the caller, and the
/// only caller pays the invoice of a purchase the buyer engine has already
/// checked (see `managed_lnd_pay_purchase` in the desktop crate).

/// LND's default smallest channel.
pub const MIN_CHANNEL_SATS: u64 = 20_000;
/// Largest channel without the "wumbo" option.
pub const MAX_CHANNEL_SATS: u64 = 16_777_215;
/// What must stay on the opener's side to pay commitment fees and the reserve.
pub const MIN_OPENER_REMAINDER_SATS: u64 = 10_000;
/// Fees for the funding transaction plus LND's on-chain reserve for anchor channels.
pub const FUNDING_OVERHEAD_SATS: u64 = 12_000;
/// Roughly what whoever opens a channel cannot spend from it, on top of the
/// reserve: the two anchor outputs and twice the commitment transaction's
/// fee (see [`opener_spendable`]), at the 10 sat/vB that LND caps
/// anchor-channel commitment fees at (660 + 7,340, rounded up). For telling someone what a channel will be worth to them before
/// they open it; the figures for an open channel come from the channel.
pub const OPENER_OVERHEAD_SATS: u64 = 8_400;
/// Fee rate for funding transactions, in sat/vB. Test networks only.
const FUNDING_FEE_RATE: u64 = 5;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct WalletBalance {
    pub confirmed_sats: u64,
    pub unconfirmed_sats: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelState {
    /// Funding transaction not yet confirmed deeply enough.
    Opening,
    Active,
    /// Open, but the peer is not connected right now.
    Offline,
    Closing,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ChannelInfo {
    pub peer_pubkey: String,
    pub peer_alias: String,
    pub channel_point: String,
    pub capacity_sats: u64,
    /// Roughly what this node could pay out through the channel.
    pub can_send_sats: u64,
    /// Roughly what this node could be paid through the channel.
    pub can_receive_sats: u64,
    pub state: ChannelState,
    /// Announced to the network. An unannounced channel cannot be found by
    /// payers other than the channel peer itself.
    pub announced: bool,
    pub opened_by_us: bool,
}

/// `pubkey@host:port`, or a bare pubkey for a peer that is already connected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerAddress {
    pub pubkey: String,
    pub host: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PeerSuggestion {
    pub pubkey: String,
    pub alias: String,
    /// `host:port`
    pub address: String,
    /// Channels this node is known to have.
    pub channels: u32,
    /// Unix time of its last announcement; 0 if unknown.
    pub last_update: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PaymentState {
    /// Sent and not yet resolved. A payment for a sale stays like this while
    /// the seller holds it, until the asset has been claimed.
    InFlight,
    Succeeded,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PaymentInfo {
    pub state: PaymentState,
    pub amount_sats: u64,
    pub fee_sats: u64,
    /// Why it failed, in plain words.
    pub failure: Option<String>,
}

/// The most the node may pay in routing fees for a payment of `amount_sats`:
/// 2%, and never less than 10 sats so that small payments can route at all.
pub fn fee_limit_for(amount_sats: u64) -> u64 {
    (amount_sats / 50).max(10)
}

/// What the node's own map of the network says about reaching another node.
/// A known path is no promise: balances along it are not public, so only an
/// attempt shows whether a payment gets through.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct RouteCheck {
    pub found: bool,
    /// Channels the payment would cross: 1 is a channel straight to the
    /// payee. 0 when no path is known.
    pub hops: u32,
    /// Not found because this node's own channels cannot send that much
    /// right now, whatever lies beyond them.
    pub short_of_funds: bool,
}

/// Read LND's answer to a route query. "No path" is an answer, not an error.
pub fn parse_route_reply(reply: Result<Value>) -> Result<RouteCheck> {
    match reply {
        Ok(v) => {
            let hops = v.pointer("/routes/0/hops").and_then(Value::as_array).map_or(0, |h| h.len() as u32);
            Ok(RouteCheck { found: hops > 0, hops, short_of_funds: false })
        }
        Err(e) => {
            let text = e.to_string();
            // LND's two ways of saying no. They call for different remedies,
            // so they are kept apart: nothing of ours can carry that much...
            if text.contains("insufficient local balance") {
                Ok(RouteCheck { found: false, hops: 0, short_of_funds: true })
            // ...or nothing leads there.
            } else if text.contains("unable to find a path") {
                Ok(RouteCheck { found: false, hops: 0, short_of_funds: false })
            } else {
                Err(e)
            }
        }
    }
}

/// Read one of LND's payment records.
pub fn parse_payment(p: &Value) -> Option<PaymentInfo> {
    let state = match p.get("status").and_then(Value::as_str)? {
        "SUCCEEDED" => PaymentState::Succeeded,
        "FAILED" => PaymentState::Failed,
        "IN_FLIGHT" | "INITIATED" => PaymentState::InFlight,
        _ => return None,
    };
    let failure = (state == PaymentState::Failed).then(|| {
        match p.get("failure_reason").and_then(Value::as_str).unwrap_or("") {
            "FAILURE_REASON_NO_ROUTE" => "no route to the seller's Lightning node was found. This node needs a channel with a path to it",
            "FAILURE_REASON_INSUFFICIENT_BALANCE" => "this node's channels cannot send that much. Coins in its on-chain wallet do not count: they have to be in an open channel",
            "FAILURE_REASON_TIMEOUT" => "no route worked within the time allowed",
            "FAILURE_REASON_INCORRECT_PAYMENT_DETAILS" => "the seller's node turned the payment away. The invoice has probably expired or been cancelled",
            "FAILURE_REASON_CANCELED" => "the payment was cancelled",
            _ => "the payment failed for a reason the node did not explain",
        }
        .to_string()
    });
    Some(PaymentInfo { state, amount_sats: sats(p.get("value_sat")), fee_sats: sats(p.get("fee_sat")), failure })
}

/// Parse what a user pastes to identify a Lightning node.
pub fn parse_peer_address(input: &str) -> Result<PeerAddress> {
    let text = input.trim();
    let (pubkey, host) = match text.split_once('@') {
        Some((p, h)) => (p.trim(), Some(h.trim())),
        None => (text, None),
    };
    let pubkey = pubkey.to_ascii_lowercase();
    let well_formed = pubkey.len() == 66 && (pubkey.starts_with("02") || pubkey.starts_with("03")) && pubkey.bytes().all(|b| b.is_ascii_hexdigit());
    if !well_formed {
        return Err(Error::validation(
            "a Lightning node is identified by 66 hexadecimal characters starting 02 or 03, optionally followed by @host:port",
        ));
    }
    let host = match host {
        None => None,
        Some(h) => {
            let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '[' | ']');
            let port_ok = h.rsplit_once(':').is_some_and(|(name, port)| !name.is_empty() && port.parse::<u16>().is_ok_and(|p| p != 0));
            if h.len() > 260 || !h.chars().all(allowed) || !port_ok {
                return Err(Error::validation("after the @ give the node's address as host:port, for example 203.0.113.5:9735"));
            }
            Some(h.to_string())
        }
    };
    Ok(PeerAddress { pubkey, host })
}

/// Check a channel's amounts before asking LND, so the refusal is in plain words.
pub fn check_channel_amounts(local_sats: u64, push_sats: u64, confirmed_sats: u64) -> Result<()> {
    if local_sats < MIN_CHANNEL_SATS {
        return Err(Error::validation(format!("the smallest channel is {MIN_CHANNEL_SATS} sats")));
    }
    if local_sats > MAX_CHANNEL_SATS {
        return Err(Error::validation(format!("the largest channel is {MAX_CHANNEL_SATS} sats")));
    }
    if push_sats > local_sats.saturating_sub(MIN_OPENER_REMAINDER_SATS) {
        return Err(Error::validation(format!(
            "at least {MIN_OPENER_REMAINDER_SATS} sats must stay on your side of the channel to pay its fees, so at most {} can be handed to the peer",
            local_sats.saturating_sub(MIN_OPENER_REMAINDER_SATS)
        )));
    }
    if confirmed_sats < local_sats.saturating_add(FUNDING_OVERHEAD_SATS) {
        return Err(Error::validation(format!(
            "the node's wallet has {confirmed_sats} confirmed sats; a channel of {local_sats} needs about {} to cover fees and the amount LND keeps back",
            local_sats + FUNDING_OVERHEAD_SATS
        )));
    }
    Ok(())
}

/// Why the node's wallet made or received an on-chain transaction, as far
/// as LND's own label for it says.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WalletTxKind {
    Received,
    Sent,
    ChannelOpen,
    ChannelClose,
    Sweep,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct WalletTxOutput {
    pub address: String,
    pub amount_sats: u64,
    /// The address belongs to this node's wallet.
    pub ours: bool,
}

/// One on-chain transaction of the node's wallet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct WalletTx {
    pub txid: String,
    pub kind: WalletTxKind,
    /// Change to the wallet's on-chain balance: negative when coins left
    /// it, the network fee included.
    pub amount_sats: i64,
    pub fee_sats: u64,
    pub confirmations: u32,
    pub block_height: Option<u32>,
    pub timestamp: u64,
    pub outputs: Vec<WalletTxOutput>,
}

/// The most transactions listed, newest first.
pub const MAX_WALLET_TXS: usize = 50;
/// The most outputs kept per transaction (a faucet payout can have hundreds).
const MAX_TX_OUTPUTS: usize = 20;

fn signed_sats(v: Option<&Value>) -> i64 {
    match v {
        Some(Value::String(s)) => s.parse().unwrap_or(0),
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0),
        _ => 0,
    }
}

/// Read LND's list of wallet transactions: newest first, at most [`MAX_WALLET_TXS`].
pub fn parse_wallet_txs(v: &Value) -> Vec<WalletTx> {
    let plausible_address = |a: &str| (14..=90).contains(&a.len()) && a.bytes().all(|b| b.is_ascii_alphanumeric());
    let mut txs: Vec<WalletTx> = v
        .get("transactions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|t| {
            let txid = text_field(t, "tx_hash");
            if txid.len() != 64 || !txid.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            let amount_sats = signed_sats(t.get("amount"));
            let label = text_field(t, "label");
            let kind = if label.contains("openchannel") {
                WalletTxKind::ChannelOpen
            } else if label.contains("closechannel") {
                WalletTxKind::ChannelClose
            } else if label.contains("sweep") {
                WalletTxKind::Sweep
            } else if amount_sats < 0 {
                WalletTxKind::Sent
            } else {
                WalletTxKind::Received
            };
            let mut outputs: Vec<WalletTxOutput> = t
                .get("output_details")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|o| {
                    let address = text_field(o, "address");
                    plausible_address(&address).then(|| WalletTxOutput {
                        address,
                        amount_sats: sats(o.get("amount")),
                        ours: o.get("is_our_address").and_then(Value::as_bool).unwrap_or(false),
                    })
                })
                .collect();
            // Ours first, so they survive the cut.
            outputs.sort_by_key(|o| !o.ours);
            outputs.truncate(MAX_TX_OUTPUTS);
            let height = sats(t.get("block_height")) as u32;
            Some(WalletTx {
                txid,
                kind,
                amount_sats,
                fee_sats: sats(t.get("total_fees")),
                confirmations: sats(t.get("num_confirmations")) as u32,
                block_height: (height > 0).then_some(height),
                timestamp: sats(t.get("time_stamp")),
                outputs,
            })
        })
        .collect();
    txs.sort_by(|a, b| a.confirmations.cmp(&b.confirmations).then(b.timestamp.cmp(&a.timestamp)).then(a.txid.cmp(&b.txid)));
    txs.truncate(MAX_WALLET_TXS);
    txs
}

fn sats(v: Option<&Value>) -> u64 {
    match v {
        Some(Value::String(s)) => s.parse().unwrap_or(0),
        Some(Value::Number(n)) => n.as_u64().unwrap_or(0),
        _ => 0,
    }
}

fn text_field(v: &Value, key: &str) -> String {
    crate::protocol::messages::sanitize_remote_text(v.get(key).and_then(Value::as_str).unwrap_or_default())
}

/// Turn LND's channel listings into what the setup screen shows.
/// What the side that opened a channel can still move out of it.
///
/// The opener pays the commitment transaction's fee and owns its two anchor
/// outputs, and LND makes it keep enough to pay that fee at twice the
/// current rate with two more payments in flight, as well as the reserve.
/// On a small channel that is most of the opener's side.
///
/// `opener_funds` is everything in the channel that is not the other side's
/// and not in flight: the opener's balance with its fee and anchors still in.
/// Working from that, rather than from the fee and weight LND reports for
/// the current commitment transaction, matters: those shrink when one side
/// has no output yet, and LND's own limit does not.
///
/// Fitted to LND 0.21.8, the pinned version, and checked against it both
/// ways round: a 20,000-sat channel on testnet4 whose opener had 8,498 in it
/// would route 143 and refused 144; a fresh 200,000-sat channel on regtest
/// would route 190,000. One satoshi more is held back so that rounding
/// never makes the figure an overstatement.
fn opener_spendable(opener_funds: u64, reserve: u64, fee_per_kw: u64, pending_htlcs: u64, commitment_type: &str) -> u64 {
    // The commitment transaction with both balances present, and its anchors.
    let (base_weight, anchors) = match commitment_type {
        "STATIC_REMOTE_KEY" | "LEGACY" => (724, 0),
        // Anchor channels, which is what LND opens by default; anything
        // unrecognised is treated the same way, as the more cautious guess.
        _ => (1124, 660),
    };
    let weight = base_weight + 172 * (pending_htlcs + 2);
    let buffer = 2 * (fee_per_kw.saturating_mul(weight) / 1000);
    opener_funds.saturating_sub(anchors).saturating_sub(reserve).saturating_sub(buffer).saturating_sub(1)
}

pub fn parse_channels(open: &Value, pending: &Value) -> Vec<ChannelInfo> {
    let mut out = Vec::new();
    for c in open.get("channels").and_then(Value::as_array).into_iter().flatten() {
        let local = sats(c.get("local_balance"));
        let remote = sats(c.get("remote_balance"));
        // Each side must keep a reserve it cannot spend.
        let local_reserve = sats(c.pointer("/local_constraints/chan_reserve_sat"));
        let remote_reserve = sats(c.pointer("/remote_constraints/chan_reserve_sat"));
        let active = c.get("active").and_then(Value::as_bool).unwrap_or(false);
        let opened_by_us = c.get("initiator").and_then(Value::as_bool).unwrap_or(false);
        // Whoever opened the channel also has to keep its fees back.
        let capacity = sats(c.get("capacity"));
        let in_flight = sats(c.get("unsettled_balance"));
        let pending_htlcs = c.get("pending_htlcs").and_then(Value::as_array).map_or(0, |h| h.len() as u64);
        let (fee_per_kw, kind) = (sats(c.get("fee_per_kw")), text_field(c, "commitment_type"));
        let opener = |others: u64, reserve: u64| {
            opener_spendable(capacity.saturating_sub(others).saturating_sub(in_flight), reserve, fee_per_kw, pending_htlcs, &kind)
        };
        let (can_send_sats, can_receive_sats) = if opened_by_us {
            (opener(remote, local_reserve), remote.saturating_sub(remote_reserve))
        } else {
            (local.saturating_sub(local_reserve), opener(local, remote_reserve))
        };
        out.push(ChannelInfo {
            peer_pubkey: text_field(c, "remote_pubkey"),
            // LND puts its lookup failure in the field instead of leaving it empty.
            peer_alias: Some(text_field(c, "peer_alias")).filter(|a| !a.starts_with("unable to lookup")).unwrap_or_default(),
            channel_point: text_field(c, "channel_point"),
            capacity_sats: capacity,
            can_send_sats,
            can_receive_sats,
            state: if active { ChannelState::Active } else { ChannelState::Offline },
            announced: !c.get("private").and_then(Value::as_bool).unwrap_or(false),
            opened_by_us,
        });
    }
    let mut add_pending = |list: &str, state: ChannelState| {
        for entry in pending.get(list).and_then(Value::as_array).into_iter().flatten() {
            let Some(c) = entry.get("channel") else { continue };
            out.push(ChannelInfo {
                peer_pubkey: text_field(c, "remote_node_pub"),
                peer_alias: String::new(),
                channel_point: text_field(c, "channel_point"),
                capacity_sats: sats(c.get("capacity")),
                // Nothing can move through a channel that is not open.
                can_send_sats: 0,
                can_receive_sats: 0,
                state,
                announced: !c.get("private").and_then(Value::as_bool).unwrap_or(false),
                opened_by_us: c.get("initiator").and_then(Value::as_str) == Some("INITIATOR_LOCAL"),
            });
        }
    };
    add_pending("pending_open_channels", ChannelState::Opening);
    add_pending("waiting_close_channels", ChannelState::Closing);
    add_pending("pending_force_closing_channels", ChannelState::Closing);
    out
}

/// "0.05000000" (BTC, as LND prints amounts) to satoshis, without floating point.
fn btc_text_to_sats(text: &str) -> Option<u64> {
    let (whole, frac) = text.split_once('.').unwrap_or((text, ""));
    if whole.is_empty() || frac.len() > 8 || !whole.bytes().chain(frac.bytes()).all(|b| b.is_ascii_digit()) {
        return None;
    }
    let frac = format!("{frac:0<8}");
    whole.parse::<u64>().ok()?.checked_mul(100_000_000)?.checked_add(frac.parse().ok()?)
}

/// Put the refusals a peer commonly gives when asked for a channel into
/// plain words. A peer refuses during negotiation, before any transaction
/// exists, so in these cases nothing has been spent.
fn explain_open_refusal(e: Error) -> Error {
    let Error::Rejected { message, .. } = &e else { return e };
    if !message.contains("received funding error") {
        return e;
    }
    let amount_after = |marker: &str| {
        let rest = &message[message.find(marker)? + marker.len()..];
        btc_text_to_sats(rest.split_whitespace().next()?)
    };
    if let Some(min) = amount_after("below min chan size of ") {
        return Error::validation(format!(
            "that node only accepts channels of at least {min} sats. Nothing was spent. Open a larger channel or choose another node"
        ));
    }
    if let Some(max) = amount_after("exceeds maximum chan size of ").or_else(|| amount_after("above max chan size of ")) {
        return Error::validation(format!(
            "that node only accepts channels of up to {max} sats. Nothing was spent. Open a smaller channel or choose another node"
        ));
    }
    let reason = message.split("err=").nth(1).unwrap_or(message).trim();
    Error::validation(format!(
        "that node refused the channel ({}). Nothing was spent",
        crate::protocol::messages::sanitize_remote_text(reason).trim_end_matches('.')
    ))
}

/// True for an address a node on the public internet could be reached at.
fn publicly_reachable(addr: &std::net::SocketAddr) -> bool {
    use std::net::IpAddr;
    if addr.port() == 0 {
        return false;
    }
    match addr.ip() {
        IpAddr::V4(ip) => {
            let o = ip.octets();
            let carrier_nat = o[0] == 100 && (64..128).contains(&o[1]);
            !(ip.is_private() || ip.is_loopback() || ip.is_link_local() || ip.is_unspecified() || ip.is_broadcast() || ip.is_documentation() || carrier_nat)
        }
        IpAddr::V6(ip) => {
            let first = ip.segments()[0];
            let unique_local = first & 0xfe00 == 0xfc00;
            let link_local = first & 0xffc0 == 0xfe80;
            !(ip.is_loopback() || ip.is_unspecified() || unique_local || link_local)
        }
    }
}

/// Pick nodes from LND's view of the network that could plausibly be
/// connected to: reachable address, at least one channel, best-connected and
/// most recently heard-from first. This is a list of what the node has heard
/// about, not a recommendation; nothing here vouches for any of them.
pub fn rank_peers(graph: &Value, own_pubkey: &str, now: u64, limit: usize) -> Vec<PeerSuggestion> {
    let mut channels: std::collections::HashMap<&str, u32> = std::collections::HashMap::new();
    for edge in graph.get("edges").and_then(Value::as_array).into_iter().flatten() {
        for key in ["node1_pub", "node2_pub"] {
            if let Some(pubkey) = edge.get(key).and_then(Value::as_str) {
                *channels.entry(pubkey).or_default() += 1;
            }
        }
    }
    let mut out = Vec::new();
    for node in graph.get("nodes").and_then(Value::as_array).into_iter().flatten() {
        let Some(pubkey) = node.get("pub_key").and_then(Value::as_str) else { continue };
        let count = channels.get(pubkey).copied().unwrap_or(0);
        if count == 0 || pubkey == own_pubkey || parse_peer_address(pubkey).is_err() {
            continue;
        }
        let mut reachable: Vec<std::net::SocketAddr> = node
            .get("addresses")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|a| a.get("addr").and_then(Value::as_str))
            .filter_map(|a| a.parse::<std::net::SocketAddr>().ok())
            .filter(publicly_reachable)
            .collect();
        // IPv4 first: not every connection has IPv6.
        reachable.sort_by_key(|a| a.is_ipv6());
        let Some(address) = reachable.first() else { continue };
        out.push(PeerSuggestion {
            pubkey: pubkey.to_string(),
            alias: text_field(node, "alias").chars().take(40).collect(),
            address: address.to_string(),
            channels: count,
            last_update: sats(node.get("last_update")),
        });
    }
    let recent = |s: &PeerSuggestion| s.last_update + 14 * 86_400 >= now;
    out.sort_by(|a, b| recent(b).cmp(&recent(a)).then(b.channels.cmp(&a.channels)).then(a.pubkey.cmp(&b.pubkey)));
    out.truncate(limit);
    out
}

impl ManagedNode {
    async fn admin_get(&self, path: &str) -> Result<Value> {
        let admin = self.admin_macaroon()?;
        self.rest(false, path, None, Some(&admin)).await
    }

    async fn admin_post(&self, path: &str, body: Value) -> Result<Value> {
        let admin = self.admin_macaroon()?;
        self.rest(true, path, Some(body), Some(&admin)).await
    }

    /// An address of the node's own on-chain wallet, to send test coins to.
    /// The same address is returned until it has been used.
    pub async fn funding_address(&self) -> Result<String> {
        let v = self.admin_get("/v1/newaddress?type=UNUSED_WITNESS_PUBKEY_HASH").await?;
        let address = v.get("address").and_then(Value::as_str).unwrap_or_default();
        let plausible = (14..=90).contains(&address.len()) && address.bytes().all(|b| b.is_ascii_alphanumeric());
        if !plausible {
            return Err(Error::rejected(SERVICE, "did not return an address"));
        }
        Ok(address.to_string())
    }

    pub async fn wallet_balance(&self) -> Result<WalletBalance> {
        let v = self.admin_get("/v1/balance/blockchain").await?;
        Ok(WalletBalance { confirmed_sats: sats(v.get("confirmed_balance")), unconfirmed_sats: sats(v.get("unconfirmed_balance")) })
    }

    /// The wallet's on-chain transactions, unconfirmed ones included.
    pub async fn transactions(&self) -> Result<Vec<WalletTx>> {
        Ok(parse_wallet_txs(&self.admin_get("/v1/transactions").await?))
    }

    pub async fn channels(&self) -> Result<Vec<ChannelInfo>> {
        let open = self.admin_get("/v1/channels?peer_alias_lookup=true").await?;
        let pending = self.admin_get("/v1/channels/pending").await?;
        Ok(parse_channels(&open, &pending))
    }

    /// Public keys of the nodes currently connected.
    pub async fn connected_peers(&self) -> Result<Vec<String>> {
        let v = self.admin_get("/v1/peers").await?;
        Ok(v.get("peers")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|p| p.get("pub_key").and_then(Value::as_str))
            .map(str::to_string)
            .collect())
    }

    /// Connect outwards to a peer. This node accepts no inbound connections,
    /// so this is also how someone else gets to open a channel *to* it.
    pub async fn connect_peer(&self, peer: &PeerAddress) -> Result<()> {
        let host = peer.host.as_deref().ok_or_else(|| Error::validation("give the node's address as pubkey@host:port to connect to it"))?;
        let body = json!({ "addr": { "pubkey": peer.pubkey, "host": host }, "perm": false, "timeout": "20" });
        match self.admin_post("/v1/peers", body).await {
            Ok(_) => Ok(()),
            Err(Error::Rejected { message, .. }) if message.contains("already connected") => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// Open an announced channel funded from the node's on-chain wallet.
    /// `push_sats` of it are given to the peer, which is what lets this node
    /// be paid through the channel straight away; they do not come back.
    /// Returns the channel point (`txid:index`).
    pub async fn open_channel(&self, peer_pubkey: &str, local_sats: u64, push_sats: u64) -> Result<String> {
        let peer = parse_peer_address(peer_pubkey)?;
        let balance = self.wallet_balance().await?;
        check_channel_amounts(local_sats, push_sats, balance.confirmed_sats)?;
        let key = hex::decode(&peer.pubkey).map_err(|_| Error::internal("pubkey was validated as hex"))?;
        let body = json!({
            "node_pubkey": B64.encode(key),
            "local_funding_amount": local_sats.to_string(),
            "push_sat": push_sats.to_string(),
            "private": false,
            "sat_per_vbyte": FUNDING_FEE_RATE.to_string(),
        });
        let v = self.admin_post("/v1/channels", body).await.map_err(explain_open_refusal)?;
        let index = sats(v.get("output_index"));
        let txid = match v.get("funding_txid_str").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            Some(s) => s.to_string(),
            None => {
                // The byte form is in internal (reversed) order.
                let mut bytes = B64
                    .decode(v.get("funding_txid_bytes").and_then(Value::as_str).unwrap_or_default())
                    .map_err(|_| Error::rejected(SERVICE, "did not say which transaction funds the channel"))?;
                if bytes.len() != 32 {
                    return Err(Error::rejected(SERVICE, "did not say which transaction funds the channel"));
                }
                bytes.reverse();
                hex::encode(bytes)
            }
        };
        Ok(format!("{txid}:{index}"))
    }

    /// Nodes this node has heard about that it could try connecting to.
    pub async fn suggest_peers(&self, own_pubkey: &str, now: u64, limit: usize) -> Result<Vec<PeerSuggestion>> {
        let graph = self.admin_get("/v1/graph").await?;
        Ok(rank_peers(&graph, own_pubkey, now, limit))
    }

    /// Connect to the network's gossip seeds if the node knows nobody.
    /// Returns how many connections were made. See [`BitcoinChain::gossip_seeds`].
    pub async fn connect_gossip_seeds(&self) -> Result<usize> {
        let seeds = self.cfg.chain.gossip_seeds();
        if seeds.is_empty() || !self.connected_peers().await?.is_empty() {
            return Ok(0);
        }
        let mut connected = 0;
        for seed in seeds {
            if let Ok(peer) = parse_peer_address(seed) {
                if self.connect_peer(&peer).await.is_ok() {
                    connected += 1;
                }
            }
        }
        Ok(connected)
    }

    /// **Moves funds.** Pay a Lightning invoice from the node's channels,
    /// spending at most `fee_limit_sats` on routing fees.
    ///
    /// Returns as soon as the payment has left (or failed), not when it
    /// settles: a payment to a hold invoice stays in flight for as long as
    /// the receiver holds it. LND carries the payment on by itself after
    /// that, even across a restart; [`ManagedNode::payment`] reports on it.
    pub async fn pay_invoice(&self, bolt11: &str, fee_limit_sats: u64) -> Result<PaymentInfo> {
        let admin = self.admin_macaroon()?;
        let pem = std::fs::read_to_string(self.cfg.tls_cert_path()).map_err(|_| Error::transient("the Lightning node is still starting"))?;
        // The reply is a stream that stays open while the payment is in
        // flight, so this client has no overall timeout; each read has one.
        let client = reqwest::Client::builder()
            .use_preconfigured_tls(crate::ln::lnd::pinned_tls_config(&pem)?)
            .connect_timeout(Duration::from_secs(10))
            .build()
            .map_err(|e| Error::config(format!("could not set up the connection to the Lightning node: {e}")))?;
        let body = json!({
            "payment_request": bolt11,
            "timeout_seconds": 60,
            "fee_limit_sat": fee_limit_sats.to_string(),
            "no_inflight_updates": false,
        });
        let request = client.post(format!("{}/v2/router/send", self.cfg.rest_url())).header("Grpc-Metadata-macaroon", admin).json(&body).send();
        let mut resp = tokio::time::timeout(Duration::from_secs(30), request)
            .await
            .map_err(|_| Error::transient("the Lightning node did not answer"))?
            .map_err(|_| Error::transient("the Lightning node is not answering"))?;
        let refused = !resp.status().is_success();
        // Up to 20 seconds for an attempt to leave. Once one has, an ordinary
        // payment settles within moments, so a few more seconds are allowed
        // for that; a held payment will not settle, and is reported as in flight.
        let mut deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        let mut buffer = String::new();
        let mut latest: Option<PaymentInfo> = None;
        let (mut left, mut shortened) = (false, false);
        loop {
            let chunk = match tokio::time::timeout_at(deadline, resp.chunk()).await {
                Ok(Ok(Some(chunk))) => chunk,
                // Stream ended, broke, or we have waited long enough: report what is known.
                _ => break,
            };
            buffer.push_str(&String::from_utf8_lossy(&chunk));
            while let Some(end) = buffer.find('\n') {
                let line: String = buffer.drain(..=end).collect();
                if let Some(done) = Self::payment_update(line.trim(), &mut latest, &mut left)? {
                    return Ok(done);
                }
            }
            if refused {
                // An error reply is a single JSON object without a newline.
                if let Some(done) = Self::payment_update(buffer.trim(), &mut latest, &mut left)? {
                    return Ok(done);
                }
            }
            if left && !shortened {
                shortened = true;
                deadline = deadline.min(tokio::time::Instant::now() + Duration::from_secs(4));
            }
        }
        if let Some(done) = Self::payment_update(buffer.trim(), &mut latest, &mut left)? {
            return Ok(done);
        }
        if refused {
            return Err(Error::rejected(SERVICE, "refused the payment"));
        }
        latest.ok_or_else(|| Error::transient("the Lightning node accepted the payment request but has not reported on it yet"))
    }

    /// Digest one message from the payment stream. Returns the payment once
    /// it is over (succeeded or failed); until then records the latest state
    /// in `latest`, and in `left` whether an attempt is on its way.
    fn payment_update(line: &str, latest: &mut Option<PaymentInfo>, left: &mut bool) -> Result<Option<PaymentInfo>> {
        if line.is_empty() {
            return Ok(None);
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else { return Ok(None) };
        if let Some(message) = v.pointer("/error/message").or_else(|| v.get("message")).and_then(Value::as_str) {
            let said = message.to_ascii_lowercase();
            let plain = if said.contains("already paid") {
                "this invoice has already been paid".to_string()
            } else if said.contains("in transition") || said.contains("already in flight") || said.contains("payment exists") {
                "a payment for this invoice is already on its way".to_string()
            } else if said.contains("self-payment") {
                "a node cannot pay its own invoice".to_string()
            } else if said.contains("expired") {
                "the invoice has expired".to_string()
            } else {
                crate::protocol::messages::sanitize_remote_text(message)
            };
            return Err(Error::rejected(SERVICE, plain));
        }
        let payment = v.get("result").unwrap_or(&v);
        let Some(info) = parse_payment(payment) else { return Ok(None) };
        *left |= payment.get("htlcs").and_then(Value::as_array).is_some_and(|h| !h.is_empty());
        let over = info.state != PaymentState::InFlight;
        *latest = Some(info.clone());
        Ok(over.then_some(info))
    }

    /// Whether this node knows a way to send `amount_sats` to `payee_pubkey`
    /// within the fee limit. Asks LND's own pathfinding; sends nothing.
    pub async fn route_to(&self, payee_pubkey: &str, amount_sats: u64, fee_limit_sats: u64) -> Result<RouteCheck> {
        if payee_pubkey.len() != 66 || !payee_pubkey.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Error::validation("that is not a Lightning node key"));
        }
        parse_route_reply(self.admin_get(&format!("/v1/graph/routes/{payee_pubkey}/{amount_sats}?fee_limit.fixed={fee_limit_sats}")).await)
    }

    /// What became of a payment this node made, by payment hash (hex).
    pub async fn payment(&self, payment_hash_hex: &str) -> Result<Option<PaymentInfo>> {
        let v = self.admin_get("/v1/payments?include_incomplete=true&reversed=true&max_payments=200").await?;
        Ok(v.get("payments")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .find(|p| p.get("payment_hash").and_then(Value::as_str).is_some_and(|h| h.eq_ignore_ascii_case(payment_hash_hex)))
            .and_then(parse_payment))
    }

    /// This node's public key.
    pub async fn pubkey(&self) -> Result<String> {
        let v = self.admin_get("/v1/getinfo").await?;
        Ok(text_field(&v, "identity_pubkey"))
    }
}

/// A port on localhost that is free right now: `preferred` if possible.
pub fn pick_port(preferred: u16) -> u16 {
    if std::net::TcpListener::bind(("127.0.0.1", preferred)).is_ok() {
        return preferred;
    }
    std::net::TcpListener::bind(("127.0.0.1", 0)).and_then(|l| l.local_addr()).map(|a| a.port()).unwrap_or(preferred)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn config() -> ManagedConfig {
        ManagedConfig {
            chain: BitcoinChain::Testnet4,
            binary: PathBuf::from("lnd"),
            dir: PathBuf::from("/data/lnd"),
            rpc_port: 10019,
            rest_port: 8091,
            p2p_port: Some(9745),
            backend: ChainBackend::Neutrino,
        }
    }

    #[test]
    fn node_is_only_reachable_from_this_machine() {
        let args = config().args();
        assert!(args.contains(&"--bitcoin.testnet4".to_string()));
        assert!(!args.contains(&"--bitcoin.testnet".to_string()), "testnet3 is not used");
        assert!(args.contains(&"--bitcoin.node=neutrino".to_string()));
        assert!(args.contains(&"--listen=127.0.0.1:9745".to_string()), "peers on this computer only");
        assert!(!args.contains(&"--nolisten".to_string()));
        // Without a peer port there is no peer listener at all.
        let closed = ManagedConfig { p2p_port: None, ..config() }.args();
        assert!(closed.contains(&"--nolisten".to_string()) && !closed.iter().any(|a| a.starts_with("--listen=")));
        for arg in &args {
            assert!(!arg.contains("externalip") && !arg.contains("0.0.0.0"), "{arg}");
            if arg.contains("listen=") {
                assert!(arg.contains("127.0.0.1:"), "{arg} is not bound to localhost");
            }
            assert!(!arg.contains("mainnet"), "{arg}");
            assert!(!arg.contains("noseedbackup"), "a wallet without a seed backup must never be created");
        }
        let cfg = config();
        assert!(cfg.admin_macaroon_path().ends_with("data/chain/bitcoin/testnet4/admin.macaroon"));
        assert!(cfg.channel_backup_path().ends_with("testnet4/channel.backup"));
        assert_eq!(cfg.rest_url(), "https://127.0.0.1:8091");
    }

    #[test]
    fn every_supported_platform_has_a_complete_pin() {
        for (os, arch) in [("windows", "x86_64"), ("linux", "x86_64"), ("macos", "x86_64"), ("macos", "aarch64")] {
            let r = LndRelease::for_platform(os, arch).unwrap();
            assert_eq!(r.archive_sha256.len(), 64);
            assert_eq!(r.binary_sha256.len(), 64);
            assert!(r.url().starts_with("https://github.com/lightningnetwork/lnd/releases/download/v0.21.8-beta/"));
            assert!(r.binary_in_archive.starts_with(r.archive.trim_end_matches(".zip").trim_end_matches(".tar.gz")));
        }
        assert!(LndRelease::for_platform("freebsd", "x86_64").is_err());
        LndRelease::for_this_platform().unwrap();
    }

    fn zip_with(name: &str, contents: &[u8]) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut out);
            zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(contents).unwrap();
            zip.finish().unwrap();
        }
        out.into_inner()
    }

    fn tar_gz_with(name: &str, contents: &[u8]) -> Vec<u8> {
        let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast()));
        let mut header = tar::Header::new_gnu();
        header.set_size(contents.len() as u64);
        header.set_mode(0o755);
        header.set_cksum();
        builder.append_data(&mut header, name, contents).unwrap();
        builder.into_inner().unwrap().finish().unwrap()
    }

    /// A release whose pins match a tiny archive built in the test.
    fn fake_release(archive_name: &'static str, inner: &'static str, archive: &[u8], binary: &[u8]) -> LndRelease {
        LndRelease {
            version: "v0.0.0-test",
            archive: archive_name,
            archive_sha256: Box::leak(sha256_hex(archive).into_boxed_str()),
            binary_in_archive: inner,
            binary_sha256: Box::leak(sha256_hex(binary).into_boxed_str()),
        }
    }

    #[test]
    fn archives_are_checked_twice_before_anything_is_installed() {
        let binary = b"pretend this is lnd";
        for (archive_name, inner, archive) in [
            ("a.zip", "a/lnd.exe", zip_with("a/lnd.exe", binary)),
            ("a.tar.gz", "a/lnd", tar_gz_with("a/lnd", binary)),
        ] {
            let good = fake_release(archive_name, inner, &archive, binary);
            assert_eq!(extract_verified(&archive, &good).unwrap(), binary);

            // A different archive (even one byte) is refused before it is opened.
            let mut tampered = archive.clone();
            *tampered.last_mut().unwrap() ^= 1;
            assert!(extract_verified(&tampered, &good).unwrap_err().to_string().contains("checksum"));

            // The right archive containing the wrong program is refused too.
            let mut wrong_binary = good.clone();
            wrong_binary.binary_sha256 = Box::leak(sha256_hex(b"something else").into_boxed_str());
            assert!(extract_verified(&archive, &wrong_binary).unwrap_err().to_string().contains("program inside"));

            // And an archive that lacks the program.
            let mut wrong_path = good.clone();
            wrong_path.binary_in_archive = "a/other";
            assert!(extract_verified(&archive, &wrong_path).is_err());
        }
    }

    #[test]
    fn installed_binary_is_rechecked() {
        let dir = tempfile::tempdir().unwrap();
        let binary = b"pretend this is lnd";
        let archive = zip_with("a/lnd.exe", binary);
        let release = fake_release("a.zip", "a/lnd.exe", &archive, binary);
        assert!(!is_installed(dir.path(), &release));
        let dest = installed_path(dir.path(), &release);
        place_binary(&dest, binary).unwrap();
        assert!(is_installed(dir.path(), &release));
        // Something modifies the file after installation.
        std::fs::write(&dest, b"replaced").unwrap();
        assert!(!is_installed(dir.path(), &release));
    }

    /// The real thing: fetch the pinned release for this platform from
    /// GitHub (about 50 MB) and hold it to the pins.
    #[tokio::test]
    #[ignore = "downloads the LND release from the internet"]
    async fn downloads_and_verifies_the_pinned_release() {
        let dir = tempfile::tempdir().unwrap();
        let release = LndRelease::for_this_platform().unwrap();
        assert!(!is_installed(dir.path(), release));
        let path = install(dir.path(), release).await.unwrap();
        assert_eq!(path, installed_path(dir.path(), release));
        assert!(is_installed(dir.path(), release));
        assert_eq!(sha256_hex(&std::fs::read(&path).unwrap()), release.binary_sha256);
        // Nothing but the one program is left behind.
        let files: Vec<_> = std::fs::read_dir(path.parent().unwrap()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(files.len(), 1, "{files:?}");
        // A second call finds it in place and downloads nothing.
        assert_eq!(install(dir.path(), release).await.unwrap(), path);
    }

    #[tokio::test]
    async fn a_node_that_is_not_running_reports_starting_not_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = config();
        cfg.dir = dir.path().to_path_buf();
        cfg.rest_port = 9; // nothing listens here
        let node = ManagedNode::attach(cfg);
        // No certificate yet, and nothing listening.
        assert_eq!(node.state().await.unwrap(), WalletState::Starting);
        assert!(node.connection("00").is_err());
        assert!(node.bake_engine_macaroon().await.is_err());
        assert!(node.generate_seed().await.is_err());
        assert!(node.init_wallet("short", &[]).await.is_err());
    }

    #[test]
    fn peer_addresses_are_parsed_strictly() {
        let key = format!("02{}", "ab".repeat(32));
        let p = parse_peer_address(&format!("  {}@45.94.168.5:49735 ", key.to_ascii_uppercase())).unwrap();
        assert_eq!(p, PeerAddress { pubkey: key.clone(), host: Some("45.94.168.5:49735".into()) });
        assert_eq!(parse_peer_address(&key).unwrap().host, None);
        assert!(parse_peer_address(&format!("{key}@node.example.org:9735")).is_ok());
        assert!(parse_peer_address(&format!("{key}@[2001:db8::1]:9735")).is_ok());
        for bad in [
            "".to_string(),
            "not a node".to_string(),
            format!("04{}", "ab".repeat(32)),            // not a compressed key
            key[..64].to_string(),                        // too short
            format!("{key}@"),                            // no address
            format!("{key}@host"),                        // no port
            format!("{key}@host:0"),
            format!("{key}@host:99999"),
            format!("{key}@ho st:9735"),
            format!("{key}@host:9735/path?x=1"),          // not a URL
            format!("{key}@host:9735 --perm"),            // nothing can be smuggled into a command
        ] {
            assert!(parse_peer_address(&bad).is_err(), "{bad:?} should be refused");
        }
    }

    #[test]
    fn channel_amounts_are_checked_before_lnd_is_asked() {
        assert!(check_channel_amounts(100_000, 50_000, 200_000).is_ok());
        assert!(check_channel_amounts(MIN_CHANNEL_SATS, 0, MIN_CHANNEL_SATS + FUNDING_OVERHEAD_SATS).is_ok());
        assert!(check_channel_amounts(19_999, 0, 1_000_000).unwrap_err().to_string().contains("smallest"));
        assert!(check_channel_amounts(MAX_CHANNEL_SATS + 1, 0, u64::MAX).unwrap_err().to_string().contains("largest"));
        // The opener cannot give away so much that it cannot pay the channel's fees.
        assert!(check_channel_amounts(100_000, 90_000, 200_000).is_ok());
        assert!(check_channel_amounts(100_000, 90_001, 200_000).unwrap_err().to_string().contains("at most 90000"));
        assert!(check_channel_amounts(100_000, 100_000, 200_000).is_err());
        // Not enough in the wallet, said in numbers.
        let err = check_channel_amounts(100_000, 0, 105_000).unwrap_err().to_string();
        assert!(err.contains("105000") && err.contains("112000"), "{err}");
    }

    #[test]
    fn each_bitcoin_network_has_its_own_names_and_signet_has_seeds() {
        use std::collections::HashSet;
        let all = [BitcoinChain::Testnet4, BitcoinChain::Signet, BitcoinChain::Regtest];
        assert_eq!(all.iter().map(|c| c.storage_name()).collect::<HashSet<_>>().len(), 3, "no two share a folder or credentials");
        assert_eq!(all.iter().map(|c| c.lnd_name()).collect::<HashSet<_>>().len(), 3);
        // Testnet4 keeps the folder it had before signet could be chosen.
        assert_eq!(BitcoinChain::Testnet4.storage_name(), "testnet");
        assert_eq!(BitcoinChain::Signet.network(), Network::Testnet);
        assert_eq!(BitcoinChain::Regtest.network(), Network::Regtest);
        // What LND calls itself on each is accepted for the matching application network.
        for chain in all {
            assert!(chain.network().lnd_network_names().contains(&chain.lnd_name()), "{chain:?}");
        }
        let signet = ManagedConfig { chain: BitcoinChain::Signet, ..config() };
        assert!(signet.args().contains(&"--bitcoin.signet".to_string()));
        assert!(signet.wallet_db_path().ends_with("data/chain/bitcoin/signet/wallet.db"));
        // Seeds exist only where LND cannot find peers itself, and every one parses.
        assert!(BitcoinChain::Testnet4.gossip_seeds().is_empty() && BitcoinChain::Regtest.gossip_seeds().is_empty());
        let seeds = BitcoinChain::Signet.gossip_seeds();
        assert!(seeds.len() >= 3);
        for seed in seeds {
            let peer = parse_peer_address(seed).unwrap();
            let addr: std::net::SocketAddr = peer.host.unwrap().parse().unwrap();
            assert!(publicly_reachable(&addr), "{seed}");
        }
    }

    #[test]
    fn wallet_transactions_are_read_newest_first() {
        // LND 0.21.8's reply on regtest, 2026-11-30, with the raw transactions cut out:
        // a wallet that was sent 1 BTC and then opened a 5,000,000-sat channel.
        let reply = json!({ "transactions": [
            { "tx_hash": "c9a15252f3d2856b4765916d51d0e2325090ef159cea30cc2f01bf1929f9849f", "amount": "-5004118", "num_confirmations": 1,
              "block_height": 117, "time_stamp": "1796046138", "total_fees": "4118",
              "output_details": [
                { "output_type": "SCRIPT_TYPE_WITNESS_V0_SCRIPT_HASH", "address": "bcrt1qvwlt7ed90h2slx24hm0cpp8zyt444kdcyljm7cfdptruwem7y6zq0cvpa2", "output_index": "0", "amount": "5000000", "is_our_address": false },
                { "output_type": "SCRIPT_TYPE_WITNESS_V1_TAPROOT", "address": "bcrt1p60nk54mh2etsdng05ran00y8l9wrd33ky5fegq45yhqsxap3j0psn77cpk", "output_index": "1", "amount": "94995882", "is_our_address": true }],
              "label": "0:openchannel:shortchanid-128642860515328",
              "previous_outpoints": [{ "outpoint": "0883535b6fe42a432a88ae49d4eb59d9b6735f60c41b6f38c18d50da5fb8a23c:1", "is_our_output": true }] },
            { "tx_hash": "0883535b6fe42a432a88ae49d4eb59d9b6735f60c41b6f38c18d50da5fb8a23c", "amount": "100000000", "num_confirmations": 7,
              "block_height": 111, "time_stamp": "1796046137", "total_fees": "0",
              "output_details": [
                { "output_type": "SCRIPT_TYPE_WITNESS_V0_PUBKEY_HASH", "address": "bcrt1qlnfdf4vexuyfe8pzghuj7v6lzu204vwkszgulx", "output_index": "0", "amount": "4899997180", "is_our_address": false },
                { "output_type": "SCRIPT_TYPE_WITNESS_V0_PUBKEY_HASH", "address": "bcrt1qz6nx3za920ncqd740eycmfrvgqzkmqpcl9nd89", "output_index": "1", "amount": "100000000", "is_our_address": true }],
              "label": "" }],
            "last_index": "1", "first_index": "0" });
        let txs = parse_wallet_txs(&reply);
        assert_eq!(txs.len(), 2);
        let open = &txs[0];
        assert_eq!(open.kind, WalletTxKind::ChannelOpen);
        assert_eq!((open.amount_sats, open.fee_sats, open.confirmations, open.block_height), (-5_004_118, 4_118, 1, Some(117)));
        assert_eq!(open.txid, "c9a15252f3d2856b4765916d51d0e2325090ef159cea30cc2f01bf1929f9849f");
        // The wallet's own output (its change) is listed first, then the channel.
        assert_eq!(open.outputs.len(), 2);
        assert!(open.outputs[0].ours && open.outputs[0].amount_sats == 94_995_882 && open.outputs[0].address.starts_with("bcrt1p"));
        assert!(!open.outputs[1].ours && open.outputs[1].amount_sats == 5_000_000);
        let deposit = &txs[1];
        assert_eq!((deposit.kind, deposit.amount_sats, deposit.fee_sats, deposit.timestamp), (WalletTxKind::Received, 100_000_000, 0, 1_796_046_137));
        assert_eq!(deposit.outputs.iter().filter(|o| o.ours).map(|o| o.address.as_str()).collect::<Vec<_>>(), ["bcrt1qz6nx3za920ncqd740eycmfrvgqzkmqpcl9nd89"]);

        // Unconfirmed first; kinds from the node's label, else from the sign of the amount.
        let id = |c: char| c.to_string().repeat(64);
        let mixed = json!({ "transactions": [
            { "tx_hash": id('a'), "amount": "-700", "num_confirmations": 9, "time_stamp": "100", "label": "" },
            { "tx_hash": id('b'), "amount": "5000", "num_confirmations": 0, "time_stamp": "300", "block_height": 0, "label": "" },
            { "tx_hash": id('c'), "amount": "900", "num_confirmations": 2, "time_stamp": "200", "label": "0:closechannel:shortchanid-1" },
            { "tx_hash": id('d'), "amount": 40, "num_confirmations": 2, "time_stamp": "250", "label": "sweep" },
            { "tx_hash": "not a transaction id", "amount": "1" },
            { "tx_hash": id('e'), "amount": "1", "num_confirmations": 3, "time_stamp": "1",
              "output_details": [{ "address": "<script>", "amount": "1", "is_our_address": true }, { "address": "", "amount": "0" }] }] });
        let txs = parse_wallet_txs(&mixed);
        assert_eq!(txs.iter().map(|t| (t.txid.as_bytes()[0] as char, t.kind)).collect::<Vec<_>>(), [
            ('b', WalletTxKind::Received),
            ('d', WalletTxKind::Sweep),
            ('c', WalletTxKind::ChannelClose),
            ('e', WalletTxKind::Received),
            ('a', WalletTxKind::Sent),
        ]);
        assert_eq!(txs[0].block_height, None, "not in a block yet");
        assert!(txs[3].outputs.is_empty(), "outputs without a plausible address are left out");

        // Long lists and transactions with very many outputs are cut, keeping the newest and the wallet's own.
        let many: Vec<Value> = (0..80u64).map(|i| json!({ "tx_hash": format!("{i:064x}"), "amount": "1", "num_confirmations": i + 1, "time_stamp": "1" })).collect();
        let txs = parse_wallet_txs(&json!({ "transactions": many }));
        assert_eq!(txs.len(), MAX_WALLET_TXS);
        assert_eq!(txs[0].confirmations, 1);
        let mut outs: Vec<Value> = (0..300).map(|i| json!({ "address": format!("tb1qfaucetpayout{i:04}"), "amount": "10", "is_our_address": false })).collect();
        outs.push(json!({ "address": "tb1qmineeeeeeeeeeeeee", "amount": "25000", "is_our_address": true }));
        let txs = parse_wallet_txs(&json!({ "transactions": [{ "tx_hash": id('f'), "amount": "25000", "output_details": outs }] }));
        assert_eq!(txs[0].outputs.len(), MAX_TX_OUTPUTS);
        assert!(txs[0].outputs[0].ours && txs[0].outputs[0].amount_sats == 25_000);

        assert!(parse_wallet_txs(&Value::Null).is_empty());
        assert!(parse_wallet_txs(&json!({ "transactions": [] })).is_empty());
    }

    #[test]
    fn route_queries_are_read_and_no_path_is_an_answer() {
        // Trimmed from LND 0.21.8's replies on regtest, 2026-11-30.
        let direct = json!({ "routes": [{ "total_time_lock": 197, "total_fees": "0", "total_amt": "1000",
            "hops": [{ "chan_id": "128642860515328", "amt_to_forward": "1000", "fee": "0", "pub_key": "03ae911fcc8ba7068d44d8b63c6a0bd8b4e24e684f2b8077b999751e25733389c2" }] }],
            "success_prob": 1 });
        assert_eq!(parse_route_reply(Ok(direct)).unwrap(), RouteCheck { found: true, hops: 1, short_of_funds: false });
        let two = json!({ "routes": [{ "hops": [{ "pub_key": "02aa" }, { "pub_key": "03bb" }] }] });
        assert_eq!(parse_route_reply(Ok(two)).unwrap(), RouteCheck { found: true, hops: 2, short_of_funds: false });
        // Two different ways of saying no, with different remedies.
        let nowhere = parse_route_reply(Err(Error::rejected(SERVICE, "unable to find a path to destination"))).unwrap();
        assert_eq!(nowhere, RouteCheck { found: false, hops: 0, short_of_funds: false });
        let broke = parse_route_reply(Err(Error::rejected(SERVICE, "insufficient local balance"))).unwrap();
        assert_eq!(broke, RouteCheck { found: false, hops: 0, short_of_funds: true });
        // An answer with no route in it is not a path either.
        assert!(!parse_route_reply(Ok(json!({ "routes": [] }))).unwrap().found);
        assert!(!parse_route_reply(Ok(Value::Null)).unwrap().found);
        // Anything else is a failure to find out, and is not passed off as "no path".
        assert!(parse_route_reply(Err(Error::transient("the Lightning node is not answering"))).is_err());
        assert!(parse_route_reply(Err(Error::rejected(SERVICE, "permission denied"))).is_err());
    }

    #[test]
    fn payments_are_read_and_failures_explained() {
        // Trimmed from a real `lncli payinvoice` on testnet4, 2026-11-29: a
        // node with on-chain coins but no channel.
        let failed = json!({ "payment_hash": "fd9e11beda3fcf6d3e85fe9d4f02ed727b862c6640a75f06b9a4ad308e7f9e38", "value_sat": "1002",
            "fee_sat": "0", "status": "FAILED", "failure_reason": "FAILURE_REASON_INSUFFICIENT_BALANCE", "htlcs": [] });
        let info = parse_payment(&failed).unwrap();
        assert_eq!((info.state, info.amount_sats, info.fee_sats), (PaymentState::Failed, 1002, 0));
        assert!(info.failure.as_deref().unwrap().contains("have to be in an open channel"));
        // The same payment a moment earlier, and one that is being held.
        let flying = json!({ "value_sat": "1002", "fee_sat": "0", "status": "IN_FLIGHT", "failure_reason": "FAILURE_REASON_NONE", "htlcs": [ { "status": "IN_FLIGHT" } ] });
        assert_eq!(parse_payment(&flying).unwrap(), PaymentInfo { state: PaymentState::InFlight, amount_sats: 1002, fee_sats: 0, failure: None });
        assert_eq!(parse_payment(&json!({ "status": "INITIATED", "value_sat": "5" })).unwrap().state, PaymentState::InFlight);
        let done = parse_payment(&json!({ "status": "SUCCEEDED", "value_sat": "1002", "fee_sat": "3", "payment_preimage": "ab" })).unwrap();
        assert_eq!((done.state, done.fee_sats, done.failure), (PaymentState::Succeeded, 3, None));
        for (reason, word) in [("FAILURE_REASON_NO_ROUTE", "no route"), ("FAILURE_REASON_INCORRECT_PAYMENT_DETAILS", "expired or been cancelled"), ("FAILURE_REASON_TIMEOUT", "time allowed"), ("SOMETHING_NEW", "did not explain")] {
            let said = parse_payment(&json!({ "status": "FAILED", "failure_reason": reason })).unwrap().failure.unwrap();
            assert!(said.contains(word), "{reason}: {said}");
        }
        assert!(parse_payment(&json!({ "status": "UNKNOWN" })).is_none());
        assert!(parse_payment(&json!({})).is_none());

        // The stream: nothing to report until an attempt has left or the payment is over.
        let (mut latest, mut left) = (None, false);
        let first = r#"{"result":{"status":"IN_FLIGHT","value_sat":"1002","htlcs":[]}}"#;
        assert_eq!(ManagedNode::payment_update(first, &mut latest, &mut left).unwrap(), None);
        assert_eq!(latest.as_ref().unwrap().state, PaymentState::InFlight);
        assert!(!left, "being looked for a route is not the same as having left");
        let sent = r#"{"result":{"status":"IN_FLIGHT","value_sat":"1002","htlcs":[{"status":"IN_FLIGHT"}]}}"#;
        assert_eq!(ManagedNode::payment_update(sent, &mut latest, &mut left).unwrap(), None, "in flight is not over");
        assert!(left);
        let over = r#"{"result":{"status":"FAILED","failure_reason":"FAILURE_REASON_NO_ROUTE","htlcs":[]}}"#;
        assert_eq!(ManagedNode::payment_update(over, &mut latest, &mut left).unwrap().unwrap().state, PaymentState::Failed);
        assert_eq!(ManagedNode::payment_update("", &mut latest, &mut left).unwrap(), None);
        assert_eq!(ManagedNode::payment_update("not json", &mut latest, &mut left).unwrap(), None);
        // Refusals by the node itself, in plain words.
        for (said, plain) in [("invoice is already paid", "already been paid"), ("payment is in transition", "already on its way"), ("self-payments not allowed", "cannot pay its own"), ("invoice expired. Valid until 2026", "has expired")] {
            let line = format!(r#"{{"error":{{"code":2,"message":"{said}"}}}}"#);
            let err = ManagedNode::payment_update(&line, &mut latest, &mut left).unwrap_err().to_string();
            assert!(err.contains(plain), "{said}: {err}");
        }

        // Fees are capped at 2%, with a floor that lets small payments route.
        assert_eq!(fee_limit_for(1_002), 20);
        assert_eq!(fee_limit_for(100), 10);
        assert_eq!(fee_limit_for(1_000_000), 20_000);
    }

    #[test]
    fn a_peers_refusal_is_put_in_plain_words() {
        // Verbatim from a testnet4 node on 2026-11-29.
        let real = "received funding error from 020d84fb6ad938545c15633b38db9e3d6dc34205295359611ae817fa0c417066f7: chan_id=0ccb49d3bebefe2c2d08eeafdb87003a934492c61a279914bfa17d6ccd0a1506, err=chan size of 0.00500000 BTC is below min chan size of 0.05000000 BTC.";
        let said = explain_open_refusal(Error::rejected(SERVICE, real)).to_string();
        assert_eq!(said, "that node only accepts channels of at least 5000000 sats. Nothing was spent. Open a larger channel or choose another node");
        let too_big = explain_open_refusal(Error::rejected(SERVICE, "received funding error from 02aa: chan_id=00, err=chan size of 0.2 BTC exceeds maximum chan size of 0.16777215 BTC")).to_string();
        assert!(too_big.contains("up to 16777215 sats"), "{too_big}");
        // Any other refusal by the peer is quoted, cleaned, and still marked as costing nothing.
        let other = explain_open_refusal(Error::rejected(SERVICE, "received funding error from 02aa: chan_id=00, err=Synchronizing blockchain\u{0007}.")).to_string();
        assert_eq!(other, "that node refused the channel (Synchronizing blockchain). Nothing was spent");
        // Errors that are not a peer's refusal are left alone: nothing is claimed about them.
        let local = Error::rejected(SERVICE, "not enough witness outputs to create funding transaction");
        assert_eq!(explain_open_refusal(local).to_string(), Error::rejected(SERVICE, "not enough witness outputs to create funding transaction").to_string());
        assert!(explain_open_refusal(Error::transient("down")).is_transient());

        assert_eq!(btc_text_to_sats("0.05000000"), Some(5_000_000));
        assert_eq!(btc_text_to_sats("0.005"), Some(500_000));
        assert_eq!(btc_text_to_sats("1"), Some(100_000_000));
        assert_eq!(btc_text_to_sats("0.000000001"), None);
        assert_eq!(btc_text_to_sats("1e3"), None);
        assert_eq!(btc_text_to_sats(""), None);
    }

    #[test]
    fn channels_are_read_from_lnds_listings() {
        let open = json!({ "channels": [
            { "active": true, "remote_pubkey": "02aa", "channel_point": "ab:0", "capacity": "200000",
              "local_balance": "96530", "remote_balance": "100000", "private": false, "initiator": true, "peer_alias": "hub\u{0007}",
              "commit_fee": "2810", "commit_weight": "1116", "fee_per_kw": "2500", "commitment_type": "ANCHORS",
              "local_constraints": { "chan_reserve_sat": "2000" }, "remote_constraints": { "chan_reserve_sat": "2000" } },
            { "active": false, "remote_pubkey": "03bb", "channel_point": "cd:1", "capacity": "50000",
              "local_balance": "0", "remote_balance": "49000", "private": true, "initiator": false,
              "local_constraints": { "chan_reserve_sat": "500" }, "remote_constraints": { "chan_reserve_sat": "500" } },
        ]});
        let pending = json!({
            "pending_open_channels": [ { "channel": { "remote_node_pub": "02cc", "channel_point": "ef:0", "capacity": "30000",
                "local_balance": "29000", "remote_balance": "0", "initiator": "INITIATOR_LOCAL", "private": false } } ],
            "waiting_close_channels": [ { "channel": { "remote_node_pub": "02dd", "channel_point": "01:0", "capacity": "30000", "initiator": "INITIATOR_REMOTE" } } ],
        });
        let channels = parse_channels(&open, &pending);
        assert_eq!(channels.len(), 4);
        // Reserves are not spendable, so they are not counted; and the side
        // that opened the channel also keeps back a buffer for its fees.
        assert_eq!((channels[0].can_send_sats, channels[0].can_receive_sats), (200_000 - 100_000 - 660 - 2_000 - 7_340 - 1, 98_000));
        assert_eq!(channels[0].state, ChannelState::Active);
        assert!(channels[0].announced && channels[0].opened_by_us);
        assert_eq!(channels[0].peer_alias, "hub", "control characters from a peer are dropped");
        assert_eq!(channels[1].state, ChannelState::Offline);
        let unnamed = json!({ "channels": [ { "remote_pubkey": "02aa", "peer_alias": "unable to lookup peer alias: alias for node not found" } ] });
        assert_eq!(parse_channels(&unnamed, &json!({}))[0].peer_alias, "");
        assert!(!channels[1].announced && !channels[1].opened_by_us);
        // A channel that is not open yet can carry nothing, whatever its balances say.
        assert_eq!(channels[2].state, ChannelState::Opening);
        assert_eq!((channels[2].can_send_sats, channels[2].can_receive_sats), (0, 0));
        assert!(channels[2].opened_by_us);
        assert_eq!(channels[3].state, ChannelState::Closing);
        assert!(parse_channels(&json!({}), &json!({})).is_empty());
    }

    #[test]
    fn what_a_channel_can_send_is_what_lnd_will_actually_route() {
        // A real channel on testnet4, 2026-11-30 (LND 0.21.8), trimmed. It was
        // opened by this node at 20,000 sats with 10,000 handed to the peer,
        // and had sent 1,502. LND routed 143 sats through it and refused 144.
        let ours = json!({ "channels": [{ "active": true, "remote_pubkey": "02fde09add005b4e7f3f84c1e53893951caab1073ea6b825a2266a4d81d0538c3b",
            "capacity": "20000", "local_balance": "5027", "remote_balance": "11502", "commit_fee": "2811", "commit_weight": "1116",
            "fee_per_kw": "2500", "initiator": true, "commitment_type": "ANCHORS", "private": false,
            "local_constraints": { "chan_reserve_sat": "354" }, "remote_constraints": { "chan_reserve_sat": "354" } }] });
        let c = &parse_channels(&ours, &json!({}))[0];
        assert_eq!(c.can_send_sats, 143, "not the 4,673 that balance minus reserve suggests");
        assert_eq!(c.can_receive_sats, 11_502 - 354, "the peer did not open it, so only its reserve is kept back");

        // The same channel seen from the other end: what we can receive is
        // limited by what its opener can send.
        let theirs = json!({ "channels": [{ "active": true, "remote_pubkey": "02aa", "capacity": "20000", "local_balance": "11502",
            "remote_balance": "5027", "commit_fee": "2811", "commit_weight": "1116", "fee_per_kw": "2500", "initiator": false,
            "local_constraints": { "chan_reserve_sat": "354" }, "remote_constraints": { "chan_reserve_sat": "354" } }] });
        let c = &parse_channels(&theirs, &json!({}))[0];
        assert_eq!((c.can_send_sats, c.can_receive_sats), (11_502 - 354, 143));

        // A channel the peer opened a moment ago, as this node's LND reported it
        // on regtest: this node has no output yet, so the commitment transaction
        // is lighter and its fee smaller (772 weight units, 1,930 sats), but the
        // peer's limit is not. The peer would route 190,000 and no more.
        let fresh = json!({ "channels": [{ "active": true, "remote_pubkey": "02aa", "capacity": "200000", "local_balance": "0",
            "remote_balance": "197740", "commit_fee": "1930", "commit_weight": "772", "fee_per_kw": "2500", "initiator": false,
            "commitment_type": "ANCHORS", "local_constraints": { "chan_reserve_sat": "2000" }, "remote_constraints": { "chan_reserve_sat": "2000" } }] });
        assert_eq!(parse_channels(&fresh, &json!({}))[0].can_receive_sats, 189_999);

        // An opener with less than the buffer can send nothing; it never goes negative.
        assert_eq!(opener_spendable(5_000, 354, 2_500, 0, "ANCHORS"), 0);
        // A payment in flight makes the commitment heavier and the buffer larger.
        assert!(opener_spendable(50_000, 354, 2_500, 1, "ANCHORS") < opener_spendable(50_000, 354, 2_500, 0, "ANCHORS"));
        // Older channel types have no anchors and a lighter transaction; an unknown type is treated as the costlier kind.
        assert!(opener_spendable(50_000, 354, 2_500, 0, "STATIC_REMOTE_KEY") > opener_spendable(50_000, 354, 2_500, 0, "ANCHORS"));
        assert_eq!(opener_spendable(50_000, 354, 2_500, 0, ""), opener_spendable(50_000, 354, 2_500, 0, "ANCHORS"));
        // Without a fee rate (an LND that does not report one) only the anchors, the reserve and the rounding satoshi are held back.
        assert_eq!(opener_spendable(50_000, 500, 0, 0, "ANCHORS"), 50_000 - 660 - 500 - 1);
        // The planning figure covers what this channel really lost to fees and buffer.
        let lost = 20_000 - 10_000 - 1_502 - 354 - 143;
        assert!(OPENER_OVERHEAD_SATS >= lost, "{lost}");
    }

    #[test]
    fn peer_suggestions_come_from_the_graph_and_skip_unreachable_nodes() {
        let now = 1_800_000_000u64;
        let key = |n: u8| format!("02{}", format!("{n:02x}").repeat(32));
        let node = |n: u8, alias: &str, addrs: &[&str], updated: u64| {
            json!({ "pub_key": key(n), "alias": alias, "last_update": updated,
                    "addresses": addrs.iter().map(|a| json!({ "network": "tcp", "addr": a })).collect::<Vec<_>>() })
        };
        let edge = |a: u8, b: u8| json!({ "node1_pub": key(a), "node2_pub": key(b) });
        let graph = json!({
            "nodes": [
                node(1, "hub", &["abcdefabcdef.onion:9735", "45.94.168.5:49735"], now - 86_400),
                node(2, "stale-but-big", &["62.164.218.78:49735"], now - 500 * 86_400),
                node(3, "tor-only", &["abcdefabcdef.onion:9735"], now),
                node(4, "home-network", &["192.168.1.20:9735"], now),
                node(5, "loopback", &["127.0.0.1:9735"], now),
                node(6, "carrier-nat", &["100.74.66.98:19749"], now),
                node(7, "no-channels", &["8.8.8.8:9735"], now),
                node(8, "small", &["[2001:4860:4860::8888]:9735", "9.9.9.9:9735"], now - 3600),
                node(9, "us", &["1.1.1.1:9735"], now),
            ],
            "edges": [edge(1, 2), edge(1, 3), edge(1, 4), edge(2, 5), edge(2, 6), edge(2, 3), edge(2, 4), edge(8, 9), edge(1, 9)],
        });
        let got = rank_peers(&graph, &key(9), now, 10);
        let names: Vec<&str> = got.iter().map(|s| s.alias.as_str()).collect();
        // Recently heard-from before stale; then by number of channels. Ourselves,
        // channel-less nodes and nodes without a public address are left out.
        assert_eq!(names, ["hub", "small", "stale-but-big"]);
        assert_eq!(got[0].address, "45.94.168.5:49735");
        assert_eq!(got[0].channels, 4);
        assert_eq!(got[1].address, "9.9.9.9:9735", "IPv4 is preferred when both exist");
        assert_eq!(rank_peers(&graph, &key(9), now, 1).len(), 1);
        assert!(rank_peers(&json!({}), &key(9), now, 10).is_empty());
        // Every suggestion can be pasted straight back in.
        for s in &got {
            parse_peer_address(&format!("{}@{}", s.pubkey, s.address)).unwrap();
        }
    }

    /// The real public testnet4 graph, captured once: the suggestions it
    /// yields are reachable, and the list is as short as that network is.
    #[test]
    fn suggestions_from_the_real_testnet4_graph() {
        let graph: Value = serde_json::from_str(include_str!("../../tests/fixtures/testnet4_graph.json")).unwrap();
        let now = graph["captured_at"].as_u64().unwrap();
        assert_eq!(graph["nodes"].as_array().unwrap().len(), 25);
        let got = rank_peers(&graph, "", now, 8);
        assert!(!got.is_empty() && got.len() <= 8);
        // The best-connected recently active node with a public address comes first.
        assert_eq!(got[0].alias, "testnet4.coinbin.org");
        assert_eq!(got[0].address, "45.94.168.5:49735");
        for s in &got {
            let addr: std::net::SocketAddr = s.address.parse().unwrap();
            assert!(publicly_reachable(&addr), "{}", s.address);
            assert!(s.channels >= 1);
            assert!(!s.alias.chars().any(char::is_control));
        }
        // Nodes advertising only loopback, carrier-NAT or onion addresses are not offered.
        assert!(!got.iter().any(|s| s.alias == "btcol-testnet4" || s.alias == "arena-gateway-c" || s.alias.starts_with("beelink")));
    }

    #[test]
    fn engine_gets_only_what_it_needs() {
        assert_eq!(ENGINE_PERMISSIONS, &[("invoices", "read"), ("invoices", "write"), ("info", "read"), ("offchain", "read")]);
        // The only thing it may change is invoices. Paying is not on the
        // list: `pay_invoice` uses the administrative credential and is
        // reachable only from an explicit action on a purchase.
        for (entity, action) in ENGINE_PERMISSIONS {
            assert!(*action == "read" || (*entity, *action) == ("invoices", "write"), "{entity}:{action}");
        }
        assert!(!ENGINE_PERMISSIONS.iter().any(|(e, _)| matches!(*e, "onchain" | "address" | "peers" | "macaroon" | "signer")));
    }
}
