//! The application-managed Lightning node: installation, wallet, supervision.
//!
//! `evrlight_core::ln::managed` knows how to verify, run and talk to LND.
//! This module decides *when*: it keeps the node running while the user has
//! chosen managed mode, unlocks it with the password kept in the OS
//! credential store, and hands the swap engine a restricted credential.
//!
//! Secrets involved (all in the OS credential store, one set per Bitcoin network,
//! never on disk in the clear and never sent to the webview except the seed,
//! on explicit request):
//! * the wallet password, generated here and never shown;
//! * the 24-word seed, kept so the user can read it again;
//! * the restricted macaroon given to the swap engine.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use evrlight_core::ln::lnd::{LndConfig, LndTls};
use evrlight_core::ln::managed::{
    self, BitcoinChain, ChainBackend, ChannelInfo, ChannelState, LndRelease, ManagedConfig, ManagedNode, PaymentInfo, PeerSuggestion,
    WalletState,
};
use serde::{Deserialize, Serialize};

use crate::secrets::{self, SecretStore};

/// Ports used unless something else already has them. Deliberately not LND's
/// defaults (10009/8080), which a node the user runs themselves would have.
const DEFAULT_RPC_PORT: u16 = 10019;
const DEFAULT_REST_PORT: u16 = 8091;
/// Lightning peer port, bound to this computer only.
const DEFAULT_P2P_PORT: u16 = 9745;
/// How often a node that knows nobody tries the network's gossip seeds.
const SEED_RETRY: Duration = Duration::from_secs(300);

#[derive(Serialize, Deserialize)]
struct Ports {
    rpc: u16,
    rest: u16,
    /// 0 for a node started before the peer port existed.
    #[serde(default)]
    p2p: u16,
}

/// The node's own money, for the setup screens.
#[derive(Clone, Serialize)]
pub struct WalletView {
    /// Where to send test coins.
    pub address: String,
    pub confirmed_sats: u64,
    pub unconfirmed_sats: u64,
    pub pubkey: String,
    pub bitcoin_chain: BitcoinChain,
    /// `pubkey@127.0.0.1:port`: how another node on this computer reaches
    /// this one. `None` until the node has been restarted with a peer port.
    pub local_address: Option<String>,
    pub channels: Vec<ChannelInfo>,
    pub connected_peers: Vec<String>,
    /// Across channels that are usable right now.
    pub can_receive_sats: u64,
    pub can_send_sats: u64,
    // The limits the channel form is checked against.
    pub min_channel_sats: u64,
    pub max_channel_sats: u64,
    pub min_opener_remainder_sats: u64,
    pub funding_overhead_sats: u64,
    /// Roughly what the opener of a channel cannot spend from it, besides the reserve.
    pub opener_overhead_sats: u64,
}

pub struct Managed {
    /// `<app local data>/lnd`
    root: PathBuf,
    node: tokio::sync::Mutex<Option<Arc<ManagedNode>>>,
    /// One long operation (install, wallet creation, a supervision pass) at a time.
    busy: tokio::sync::Mutex<()>,
    last_error: std::sync::Mutex<Option<String>>,
    last_seed_attempt: std::sync::Mutex<Option<std::time::Instant>>,
    /// Development only: follow a local Bitcoin Core instead of using Neutrino.
    backend_override: Option<ChainBackend>,
}

fn text(e: evrlight_core::Error) -> String {
    e.to_string()
}

impl Managed {
    pub fn new(data_dir: &std::path::Path) -> Self {
        Managed {
            root: data_dir.join("lnd"),
            node: tokio::sync::Mutex::new(None),
            busy: tokio::sync::Mutex::new(()),
            last_error: std::sync::Mutex::new(None),
            last_seed_attempt: std::sync::Mutex::new(None),
            backend_override: backend_from_env(),
        }
    }

    #[cfg(test)]
    pub fn with_backend(data_dir: &std::path::Path, backend: ChainBackend) -> Self {
        Managed { backend_override: Some(backend), ..Self::new(data_dir) }
    }

    pub fn release() -> Result<&'static LndRelease, String> {
        LndRelease::for_this_platform().map_err(text)
    }

    /// Managed mode is offered on the public test networks. On regtest it
    /// needs a development backend, because Neutrino has no peers on a
    /// private chain.
    pub fn available(&self, chain: BitcoinChain) -> Result<(), String> {
        Self::release()?;
        match chain {
            BitcoinChain::Testnet4 | BitcoinChain::Signet => Ok(()),
            BitcoinChain::Regtest if self.backend_override.is_some() => Ok(()),
            BitcoinChain::Regtest => Err("The built-in Lightning node is only offered on testnet.".to_string()),
        }
    }

    pub fn installed(&self) -> bool {
        Self::release().map(|r| managed::is_installed(&self.root, r)).unwrap_or(false)
    }

    /// LND's data folder for `chain`. Networks never share one.
    pub fn data_dir(&self, chain: BitcoinChain) -> PathBuf {
        self.root.join(chain.storage_name())
    }

    fn ports_file(&self, chain: BitcoinChain) -> PathBuf {
        self.data_dir(chain).join("evrlight-ports.json")
    }

    fn config(&self, chain: BitcoinChain) -> Result<ManagedConfig, String> {
        let release = Self::release()?;
        let ports = std::fs::read_to_string(self.ports_file(chain))
            .ok()
            .and_then(|t| serde_json::from_str::<Ports>(&t).ok())
            .unwrap_or(Ports { rpc: DEFAULT_RPC_PORT, rest: DEFAULT_REST_PORT, p2p: DEFAULT_P2P_PORT });
        Ok(ManagedConfig {
            chain,
            binary: managed::installed_path(&self.root, release),
            dir: self.data_dir(chain),
            rpc_port: ports.rpc,
            rest_port: ports.rest,
            p2p_port: (ports.p2p != 0).then_some(ports.p2p),
            backend: self.backend_override.clone().unwrap_or(ChainBackend::Neutrino),
        })
    }

    pub fn wallet_exists(&self, chain: BitcoinChain) -> bool {
        self.config(chain).map(|c| c.wallet_db_path().exists()).unwrap_or(false)
    }

    pub fn channel_backup_path(&self, chain: BitcoinChain) -> Option<PathBuf> {
        self.config(chain).ok().map(|c| c.channel_backup_path())
    }

    pub fn last_error(&self) -> Option<String> {
        self.last_error.lock().unwrap().clone()
    }

    fn set_error(&self, error: Option<String>) {
        *self.last_error.lock().unwrap() = error;
    }

    /// Download and verify the pinned LND build.
    pub async fn install(&self) -> Result<(), String> {
        let _busy = self.busy.lock().await;
        let release = Self::release()?;
        managed::install(&self.root, release).await.map_err(text)?;
        Ok(())
    }

    /// The node handle, starting LND (or adopting a running one) if needed.
    async fn ensure_running(&self, chain: BitcoinChain) -> Result<Arc<ManagedNode>, String> {
        self.available(chain)?;
        if !self.installed() {
            return Err("LND has not been downloaded yet.".to_string());
        }
        let mut slot = self.node.lock().await;
        if let Some(node) = slot.as_ref() {
            let same_network = node.config().chain == chain;
            // An adopted node gives no process to watch: it is gone when it stops answering.
            let gone = !node.process_alive() || (!node.owns_process() && node.state().await.map_err(text)? == WalletState::Starting);
            if same_network && !gone {
                return Ok(node.clone());
            }
            let old = slot.take().expect("checked above");
            old.stop().await;
        }
        let mut cfg = self.config(chain)?;
        let existing = ManagedNode::attach(cfg.clone());
        let mut adopt = existing.state().await.map_err(text)? != WalletState::Starting;
        if !adopt && managed::pick_port(cfg.rest_port) != cfg.rest_port {
            // Something holds our port without answering yet. Most likely
            // our own node, left running and still starting: give it a moment
            // rather than start a second copy on the same data.
            let answering = [WalletState::NoWallet, WalletState::Locked, WalletState::Unlocked, WalletState::Active];
            adopt = existing.wait_for(&answering, Duration::from_secs(20)).await.is_ok();
        }
        let node = if adopt {
            existing
        } else {
            cfg.rpc_port = managed::pick_port(cfg.rpc_port);
            cfg.rest_port = managed::pick_port(cfg.rest_port);
            let p2p = managed::pick_port(cfg.p2p_port.unwrap_or(DEFAULT_P2P_PORT));
            cfg.p2p_port = Some(p2p);
            std::fs::create_dir_all(&cfg.dir).map_err(|e| format!("Could not create the Lightning node's folder: {e}"))?;
            let ports = Ports { rpc: cfg.rpc_port, rest: cfg.rest_port, p2p };
            std::fs::write(self.ports_file(chain), serde_json::to_string(&ports).unwrap_or_default())
                .map_err(|e| format!("Could not write to the Lightning node's folder: {e}"))?;
            ManagedNode::spawn(cfg).map_err(text)?
        };
        let node = Arc::new(node);
        *slot = Some(node.clone());
        Ok(node)
    }

    /// Create the wallet and store everything needed to run it unattended.
    /// Returns the 24-word seed for the user to write down.
    pub async fn create_wallet(&self, chain: BitcoinChain, secrets: &dyn SecretStore) -> Result<Vec<String>, String> {
        let _busy = self.busy.lock().await;
        if self.wallet_exists(chain) {
            return Err("This Lightning node already has a wallet.".to_string());
        }
        let node = self.ensure_running(chain).await?;
        node.wait_for(&[WalletState::NoWallet], Duration::from_secs(60)).await.map_err(text)?;

        // The password only ever unlocks this wallet on this machine and the
        // user never types it, so it is random rather than chosen.
        let password = hex::encode(evrlight_core::keys::random_bytes32());
        let words = node.generate_seed().await.map_err(text)?;
        // Both are stored before the wallet exists. LND cannot show a seed
        // again, and a wallet whose password was lost between two steps
        // could never be opened; secrets left over from a failed attempt are
        // harmless and are overwritten by the next one.
        secrets.set(&secrets::managed_lnd(secrets::MANAGED_LND_PASSWORD, chain), &password)?;
        secrets.set(&secrets::managed_lnd(secrets::MANAGED_LND_SEED, chain), &words.join(" "))?;
        // A macaroon from an earlier wallet in this folder would not work with the new one.
        secrets.delete(&secrets::managed_lnd(secrets::MANAGED_LND_MACAROON, chain))?;
        node.init_wallet(&password, &words).await.map_err(text)?;
        self.set_error(None);
        Ok(words)
    }

    /// The seed stored when the wallet was created.
    pub fn stored_seed(&self, chain: BitcoinChain, secrets: &dyn SecretStore) -> Result<Vec<String>, String> {
        if !self.wallet_exists(chain) {
            return Err("This Lightning node has no wallet yet.".to_string());
        }
        let words = secrets
            .get(&secrets::managed_lnd(secrets::MANAGED_LND_SEED, chain))?
            .ok_or("The seed of the Lightning wallet is not in the credential store on this computer.")?;
        Ok(words.split_whitespace().map(str::to_string).collect())
    }

    /// One supervision pass: keep the node running, unlocked, and equipped
    /// with the engine's restricted macaroon. Does nothing until a wallet
    /// exists. Problems are kept for display rather than returned.
    pub async fn supervise(&self, chain: BitcoinChain, secrets: &dyn SecretStore) {
        // After a change of chain, the other chain's node must not be left running.
        {
            let mut slot = self.node.lock().await;
            if slot.as_ref().is_some_and(|node| node.config().chain != chain) {
                let old = slot.take().expect("checked above");
                old.stop().await;
            }
        }
        if self.available(chain).is_err() || !self.installed() || !self.wallet_exists(chain) {
            return;
        }
        let Ok(busy) = self.busy.try_lock() else { return };
        let result: Result<Option<Arc<ManagedNode>>, String> = async {
            let node = self.ensure_running(chain).await?;
            match node.state().await.map_err(text)? {
                WalletState::Starting | WalletState::NoWallet => Ok(None),
                WalletState::Locked => {
                    let password = secrets
                        .get(&secrets::managed_lnd(secrets::MANAGED_LND_PASSWORD, chain))?
                        .ok_or("The Lightning wallet's password is missing from the credential store, so the wallet cannot be unlocked.")?;
                    node.unlock(&password).await.map_err(text)?;
                    Ok(None)
                }
                state @ (WalletState::Unlocked | WalletState::Active) => {
                    let key = secrets::managed_lnd(secrets::MANAGED_LND_MACAROON, chain);
                    if secrets.get(&key)?.is_none() {
                        // LND accepts this a moment after unlocking; until
                        // then the attempt fails and the next pass repeats it.
                        if let Ok(macaroon) = node.bake_engine_macaroon().await {
                            secrets.set(&key, &macaroon)?;
                            secrets.delete(&secrets::managed_lnd(secrets::MANAGED_LND_MACAROON_V1, chain))?;
                        }
                    }
                    Ok((state == WalletState::Active).then_some(node))
                }
            }
        }
        .await;
        drop(busy);
        match result {
            Ok(active) => {
                self.set_error(None);
                if let Some(node) = active {
                    self.try_gossip_seeds(&node).await;
                }
            }
            Err(e) => self.set_error(Some(e)),
        }
    }

    /// Where LND cannot find Lightning peers by itself (signet), connect a
    /// node that knows nobody to the network's gossip seeds, so that it
    /// learns which nodes exist. Opens no channel and moves no funds. Tried
    /// at most every few minutes; failure is not an error.
    async fn try_gossip_seeds(&self, node: &ManagedNode) {
        if node.config().chain.gossip_seeds().is_empty() {
            return;
        }
        {
            let mut last = self.last_seed_attempt.lock().unwrap();
            if last.is_some_and(|at| at.elapsed() < SEED_RETRY) {
                return;
            }
            *last = Some(std::time::Instant::now());
        }
        let _ = node.connect_gossip_seeds().await;
    }

    /// How the swap engine reaches the managed node, once there is a wallet
    /// and a restricted macaroon. Read from disk and the credential store, so
    /// it is known at startup before the node itself is answering.
    pub fn known_connection(&self, chain: BitcoinChain, secrets: &dyn SecretStore) -> Option<LndConfig> {
        if self.available(chain).is_err() || !self.wallet_exists(chain) {
            return None;
        }
        let cfg = self.config(chain).ok()?;
        let macaroon_hex = secrets.get(&secrets::managed_lnd(secrets::MANAGED_LND_MACAROON, chain)).ok()??;
        let pem = std::fs::read_to_string(cfg.tls_cert_path()).ok()?;
        Some(LndConfig { rest_url: cfg.rest_url(), macaroon_hex, tls: LndTls::PinnedPem(pem) })
    }

    /// The running node, once its wallet is unlocked.
    async fn ready_node(&self, chain: BitcoinChain) -> Result<Arc<ManagedNode>, String> {
        let node = self.node.lock().await.clone().filter(|n| n.config().chain == chain && n.process_alive());
        let node = node.ok_or("The built-in Lightning node is not running.")?;
        match node.state().await.map_err(text)? {
            WalletState::Unlocked | WalletState::Active => Ok(node),
            _ => Err("The built-in Lightning node is not ready yet.".to_string()),
        }
    }

    /// Balances, a funding address and channels. Uses the node's
    /// administrative credential; called only by the setup screens.
    pub async fn wallet(&self, chain: BitcoinChain) -> Result<WalletView, String> {
        let node = self.ready_node(chain).await?;
        let balance = node.wallet_balance().await.map_err(text)?;
        let channels = node.channels().await.map_err(text)?;
        let usable = || channels.iter().filter(|c| c.state == ChannelState::Active);
        let pubkey = node.pubkey().await.map_err(text)?;
        Ok(WalletView {
            address: node.funding_address().await.map_err(text)?,
            confirmed_sats: balance.confirmed_sats,
            unconfirmed_sats: balance.unconfirmed_sats,
            bitcoin_chain: chain,
            local_address: node.config().p2p_port.map(|port| format!("{pubkey}@127.0.0.1:{port}")),
            pubkey,
            connected_peers: node.connected_peers().await.map_err(text)?,
            can_receive_sats: usable().map(|c| c.can_receive_sats).sum(),
            can_send_sats: usable().map(|c| c.can_send_sats).sum(),
            channels,
            min_channel_sats: managed::MIN_CHANNEL_SATS,
            max_channel_sats: managed::MAX_CHANNEL_SATS,
            min_opener_remainder_sats: managed::MIN_OPENER_REMAINDER_SATS,
            funding_overhead_sats: managed::FUNDING_OVERHEAD_SATS,
            opener_overhead_sats: managed::OPENER_OVERHEAD_SATS,
        })
    }

    /// Connect outwards to `pubkey@host:port`.
    pub async fn connect_peer(&self, chain: BitcoinChain, peer: &str) -> Result<(), String> {
        let peer = managed::parse_peer_address(peer).map_err(text)?;
        let node = self.ready_node(chain).await?;
        node.connect_peer(&peer).await.map_err(text)
    }

    /// Open a channel from the node's wallet, giving `push_sats` of it to the
    /// peer. This moves the node's funds: `local_sats` are locked into the
    /// channel and `push_sats` belong to the peer from then on.
    ///
    /// Giving coins away to get receiving capacity only makes sense where
    /// coins are worthless; the built-in node exists on test networks only.
    pub async fn open_channel(&self, chain: BitcoinChain, peer: &str, local_sats: u64, push_sats: u64) -> Result<String, String> {
        let peer = managed::parse_peer_address(peer).map_err(text)?;
        let node = self.ready_node(chain).await?;
        // One channel operation at a time, so two clicks cannot open two channels.
        let _busy = self.busy.lock().await;
        if peer.host.is_some() {
            node.connect_peer(&peer).await.map_err(text)?;
        } else if !node.connected_peers().await.map_err(text)?.contains(&peer.pubkey) {
            return Err("This node is not connected to that peer. Give its address as pubkey@host:port.".to_string());
        }
        node.open_channel(&peer.pubkey, local_sats, push_sats).await.map_err(text)
    }

    /// Nodes this node has heard of that it could connect to. Not vetted.
    pub async fn suggest_peers(&self, chain: BitcoinChain, now: u64) -> Result<Vec<PeerSuggestion>, String> {
        let node = self.ready_node(chain).await?;
        let own = node.pubkey().await.map_err(text)?;
        node.suggest_peers(&own, now, 8).await.map_err(text)
    }

    /// What the node's open channels could send right now.
    pub async fn can_send_sats(&self, chain: BitcoinChain) -> Result<u64, String> {
        let node = self.ready_node(chain).await?;
        let channels = node.channels().await.map_err(text)?;
        Ok(channels.iter().filter(|c| c.state == ChannelState::Active).map(|c| c.can_send_sats).sum())
    }

    /// **Moves funds.** Pay a Lightning invoice of `amount_sats` from the
    /// node's channels, with routing fees capped by [`managed::fee_limit_for`].
    /// The caller is responsible for the invoice being one worth paying; the
    /// only caller passes the invoice of an open purchase.
    pub async fn pay(&self, chain: BitcoinChain, bolt11: &str, amount_sats: u64) -> Result<PaymentInfo, String> {
        let node = self.ready_node(chain).await?;
        // One money operation at a time, so two clicks cannot pay twice.
        let _busy = self.busy.lock().await;
        node.pay_invoice(bolt11, managed::fee_limit_for(amount_sats)).await.map_err(text)
    }

    /// The on-chain transactions of the node's wallet, newest first.
    pub async fn transactions(&self, chain: BitcoinChain) -> Result<Vec<managed::WalletTx>, String> {
        let node = self.ready_node(chain).await?;
        node.transactions().await.map_err(text)
    }

    /// Whether the node's map of the network shows a way to pay `payee_pubkey`
    /// that much. Sends nothing.
    pub async fn route(&self, chain: BitcoinChain, payee_pubkey: &str, amount_sats: u64) -> Result<managed::RouteCheck, String> {
        let node = self.ready_node(chain).await?;
        node.route_to(payee_pubkey, amount_sats, managed::fee_limit_for(amount_sats)).await.map_err(text)
    }

    /// What became of a payment made by this node.
    pub async fn payment(&self, chain: BitcoinChain, payment_hash_hex: &str) -> Result<Option<PaymentInfo>, String> {
        let node = self.ready_node(chain).await?;
        node.payment(payment_hash_hex).await.map_err(text)
    }

    /// What LND itself reports, if this application has it running.
    pub async fn wallet_state(&self) -> Option<WalletState> {
        let node = self.node.lock().await.clone()?;
        if !node.process_alive() {
            return None;
        }
        node.state().await.ok()
    }

    #[cfg(test)]
    async fn ports(&self) -> Option<(u16, u16)> {
        let node = self.node.lock().await.clone()?;
        Some((node.config().rpc_port, node.config().rest_port))
    }

    /// Shut the node down, if this application has one running.
    pub async fn stop(&self) {
        let node = self.node.lock().await.take();
        if let Some(node) = node {
            node.stop().await;
        }
    }
}

/// Development hook: point the managed node at a local Bitcoin Core
/// (regtest) instead of Neutrino. All five variables must be set.
fn backend_from_env() -> Option<ChainBackend> {
    let var = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
    Some(ChainBackend::Bitcoind {
        rpc_host: var("EVRLIGHT_MANAGED_BITCOIND_RPCHOST")?,
        rpc_user: var("EVRLIGHT_MANAGED_BITCOIND_RPCUSER")?,
        rpc_pass: var("EVRLIGHT_MANAGED_BITCOIND_RPCPASS")?,
        zmq_block: var("EVRLIGHT_MANAGED_BITCOIND_ZMQBLOCK")?,
        zmq_tx: var("EVRLIGHT_MANAGED_BITCOIND_ZMQTX")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::MemorySecrets;
    use evrlight_core::ln::lnd::LndRest;
    use evrlight_core::ln::Lightning;

    #[test]
    fn nothing_is_offered_or_running_before_installation() {
        let dir = tempfile::tempdir().unwrap();
        let m = Managed::new(dir.path());
        let secrets = MemorySecrets::default();
        assert!(!m.installed());
        assert!(!m.wallet_exists(BitcoinChain::Testnet4));
        assert!(m.available(BitcoinChain::Testnet4).is_ok());
        if std::env::var("EVRLIGHT_MANAGED_BITCOIND_RPCHOST").is_err() {
            assert!(m.available(BitcoinChain::Regtest).is_err());
        }
        assert!(m.known_connection(BitcoinChain::Testnet4, &secrets).is_none());
        assert!(m.stored_seed(BitcoinChain::Testnet4, &secrets).is_err());
        assert!(m.available(BitcoinChain::Signet).is_ok());
        assert!(!m.wallet_exists(BitcoinChain::Signet));
        // No two Bitcoin networks share a folder or a secret, and the
        // testnet4 node keeps the folder it had before signet existed.
        assert_ne!(m.data_dir(BitcoinChain::Testnet4), m.data_dir(BitcoinChain::Signet));
        assert!(m.data_dir(BitcoinChain::Testnet4).ends_with("lnd/testnet"));
        assert_ne!(
            secrets::managed_lnd(secrets::MANAGED_LND_SEED, BitcoinChain::Testnet4),
            secrets::managed_lnd(secrets::MANAGED_LND_SEED, BitcoinChain::Signet)
        );
        assert_eq!(secrets::managed_lnd(secrets::MANAGED_LND_PASSWORD, BitcoinChain::Testnet4), "managed-lnd-password.testnet");
        assert_ne!(m.data_dir(BitcoinChain::Testnet4), m.data_dir(BitcoinChain::Regtest));
        assert_ne!(
            secrets::managed_lnd(secrets::MANAGED_LND_PASSWORD, BitcoinChain::Testnet4),
            secrets::managed_lnd(secrets::MANAGED_LND_PASSWORD, BitcoinChain::Regtest)
        );
    }

    #[tokio::test]
    async fn supervision_does_nothing_until_there_is_a_wallet() {
        let dir = tempfile::tempdir().unwrap();
        let m = Managed::new(dir.path());
        let secrets = MemorySecrets::default();
        m.supervise(BitcoinChain::Testnet4, &secrets).await;
        assert!(m.wallet_state().await.is_none());
        assert!(m.last_error().is_none());
        // Nothing about money can be asked of a node that is not running.
        assert!(m.wallet(BitcoinChain::Testnet4).await.is_err());
        let key = format!("02{}", "11".repeat(32));
        assert_eq!(m.open_channel(BitcoinChain::Testnet4, &format!("{key}@203.0.113.5:9735"), 50_000, 0).await.unwrap_err(), "The built-in Lightning node is not running.");
        assert!(m.suggest_peers(BitcoinChain::Testnet4, 0).await.is_err());
        // Nor can anything be paid.
        assert_eq!(m.pay(BitcoinChain::Testnet4, "lntb1", 1000).await.unwrap_err(), "The built-in Lightning node is not running.");
        assert!(m.payment(BitcoinChain::Testnet4, &"00".repeat(32)).await.is_err());
        assert!(m.can_send_sats(BitcoinChain::Testnet4).await.is_err());
        assert_eq!(m.ensure_running(BitcoinChain::Testnet4).await.err().unwrap(), "LND has not been downloaded yet.");
        assert!(m.create_wallet(BitcoinChain::Testnet4, &secrets).await.is_err());
        // A refused attempt leaves no password behind for a wallet that does not exist.
        assert!(secrets.get(&secrets::managed_lnd(secrets::MANAGED_LND_PASSWORD, BitcoinChain::Testnet4)).unwrap().is_none());
        m.stop().await;
    }

    async fn until_connected(m: &Managed, net: BitcoinChain, secrets: &MemorySecrets) -> LndConfig {
        for _ in 0..240 {
            m.supervise(net, secrets).await;
            if let Some(connection) = m.known_connection(net, secrets) {
                return connection;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        panic!("the node never became usable (last error: {:?})", m.last_error());
    }

    async fn until_answering(m: &Managed, net: BitcoinChain, secrets: &MemorySecrets, lnd: &LndRest) -> evrlight_core::ln::NodeInfo {
        let mut last = None;
        for _ in 0..240 {
            m.supervise(net, secrets).await;
            match lnd.info().await {
                Ok(info) => return info,
                Err(e) => last = Some(e),
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        panic!("the node never answered: {last:?} (supervisor: {:?})", m.last_error());
    }

    /// Exactly what a user gets: download the pinned LND, create a wallet,
    /// and follow Bitcoin testnet4 with the light client until caught up.
    /// Uses the internet (GitHub and public testnet4 peers); the wallet is
    /// thrown away with the temporary folder.
    #[tokio::test]
    #[ignore = "downloads LND and syncs Bitcoin testnet4 from public peers"]
    async fn managed_node_reaches_testnet4_with_the_light_client() {
        let dir = tempfile::tempdir().unwrap();
        let m = Managed { backend_override: None, ..Managed::new(dir.path()) };
        let secrets = MemorySecrets::default();
        let net = BitcoinChain::Testnet4;
        m.install().await.unwrap();
        assert!(m.installed());
        let started = std::time::Instant::now();
        let words = m.create_wallet(net, &secrets).await.unwrap();
        assert_eq!(words.len(), 24);
        let connection = until_connected(&m, net, &secrets).await;
        let lnd = LndRest::new(&connection).unwrap();
        let mut info = until_answering(&m, net, &secrets, &lnd).await;
        assert_eq!(info.network, "testnet4");
        assert!(net.network().lnd_network_names().contains(&info.network.as_str()));
        for _ in 0..600 {
            if info.synced_to_chain {
                break;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
            m.supervise(net, &secrets).await;
            info = lnd.info().await.unwrap();
        }
        println!("synced={} height={} after {:?}", info.synced_to_chain, info.block_height, started.elapsed());
        assert!(info.synced_to_chain, "not synced after ten minutes (height {})", info.block_height);
        assert!(info.block_height > 100_000);
        // An invoice from this node passes the buyer-side checks for testnet.
        let hash = [0x42u8; 32];
        let invoice = lnd
            .add_hold_invoice(&evrlight_core::ln::HoldInvoiceRequest {
                payment_hash: hash,
                amount_sats: 1500,
                memo: "testnet4".into(),
                expiry_secs: 600,
                cltv_expiry_blocks: 60,
            })
            .await
            .unwrap();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        evrlight_core::ln::invoice::check_invoice(&invoice, net.network(), &hash, 1500, now).unwrap();
        lnd.cancel_invoice(&hash).await.unwrap();

        // The setup screens' view: an empty wallet with a testnet address.
        let wallet = m.wallet(net).await.unwrap();
        assert!(wallet.address.starts_with("tb1q"), "{}", wallet.address);
        assert_eq!((wallet.confirmed_sats, wallet.unconfirmed_sats), (0, 0));
        assert!(wallet.channels.is_empty());
        // Within a few minutes the node hears about others, and can connect
        // outwards to at least one of the nodes it then suggests.
        let mut suggestions = Vec::new();
        for _ in 0..90 {
            suggestions = m.suggest_peers(net, now).await.unwrap();
            if !suggestions.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
        println!("suggested: {:?}", suggestions.iter().map(|s| (s.alias.as_str(), s.address.as_str(), s.channels)).collect::<Vec<_>>());
        assert!(!suggestions.is_empty(), "no node with a public address was heard of in three minutes");
        let mut connected = None;
        for s in &suggestions {
            if m.connect_peer(net, &format!("{}@{}", s.pubkey, s.address)).await.is_ok() {
                connected = Some(s.pubkey.clone());
                break;
            }
        }
        let connected = connected.expect("none of the suggested nodes accepted a connection");
        assert!(m.wallet(net).await.unwrap().connected_peers.contains(&connected));
        // With no coins, a channel is refused in plain words and nothing is sent.
        let refused = m.open_channel(net, &connected, 50_000, 0).await.unwrap_err();
        assert!(refused.contains("0 confirmed sats"), "{refused}");
        assert!(m.channel_backup_path(net).unwrap().to_string_lossy().contains("testnet4"));
        m.stop().await;
    }

    /// The same on signet, where LND cannot find Lightning peers by itself:
    /// the node must reach the gossip seeds, and from them learn a network
    /// large enough to suggest peers. Uses the internet; no coins involved.
    #[tokio::test]
    #[ignore = "downloads LND and syncs Bitcoin signet from public peers"]
    async fn managed_node_reaches_signet_and_learns_the_lightning_network() {
        let dir = tempfile::tempdir().unwrap();
        let m = Managed { backend_override: None, ..Managed::new(dir.path()) };
        let secrets = MemorySecrets::default();
        let net = BitcoinChain::Signet;
        m.install().await.unwrap();
        let started = std::time::Instant::now();
        assert_eq!(m.create_wallet(net, &secrets).await.unwrap().len(), 24);
        assert!(m.data_dir(net).ends_with("lnd/signet"));
        assert!(m.channel_backup_path(net).unwrap().to_string_lossy().contains("signet"));
        let connection = until_connected(&m, net, &secrets).await;
        let lnd = LndRest::new(&connection).unwrap();
        let mut info = until_answering(&m, net, &secrets, &lnd).await;
        assert_eq!(info.network, "signet");
        assert!(net.network().lnd_network_names().contains(&info.network.as_str()));
        for _ in 0..600 {
            if info.synced_to_chain {
                break;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
            m.supervise(net, &secrets).await;
            info = lnd.info().await.unwrap();
        }
        println!("signet: synced={} height={} after {:?}", info.synced_to_chain, info.block_height, started.elapsed());
        assert!(info.synced_to_chain, "not synced after ten minutes (height {})", info.block_height);

        // A signet invoice passes the buyer-side checks for testnet.
        let hash = [0x43u8; 32];
        let invoice = lnd
            .add_hold_invoice(&evrlight_core::ln::HoldInvoiceRequest {
                payment_hash: hash,
                amount_sats: 1500,
                memo: "signet".into(),
                expiry_secs: 600,
                cltv_expiry_blocks: 60,
            })
            .await
            .unwrap();
        assert!(invoice.starts_with("lntbs"), "{invoice}");
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        evrlight_core::ln::invoice::check_invoice(&invoice, net.network(), &hash, 1500, now).unwrap();
        lnd.cancel_invoice(&hash).await.unwrap();

        // Knowing nobody, the node is connected to the gossip seeds by supervision...
        let mut peers = Vec::new();
        for _ in 0..90 {
            m.supervise(net, &secrets).await;
            peers = m.wallet(net).await.unwrap().connected_peers;
            if !peers.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
        println!("signet: connected to {} seed(s) after {:?}", peers.len(), started.elapsed());
        assert!(!peers.is_empty(), "none of the gossip seeds could be reached");
        // ...and from them learns of enough nodes to fill the suggestions.
        let mut suggestions = Vec::new();
        for _ in 0..90 {
            suggestions = m.suggest_peers(net, now).await.unwrap();
            if suggestions.len() >= 8 {
                break;
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
        println!("signet suggested: {:?}", suggestions.iter().map(|s| (s.alias.as_str(), s.address.as_str(), s.channels)).collect::<Vec<_>>());
        assert_eq!(suggestions.len(), 8, "the signet network is large enough to fill the list");
        let wallet = m.wallet(net).await.unwrap();
        assert!(wallet.address.starts_with("tb1q"));
        assert_eq!(wallet.bitcoin_chain, BitcoinChain::Signet);
        assert!(wallet.local_address.is_some());
        m.stop().await;
    }

    /// The whole managed lifecycle against a real LND binary on the local
    /// regtest Bitcoin Core: start, create the wallet, hand out restricted
    /// credentials, and after a restart unlock without anyone typing anything.
    ///
    /// Needs `EVRLIGHT_LND_BINARY` (path to the pinned lnd) and the
    /// `EVRLIGHT_MANAGED_BITCOIND_*` variables; see docs/TESTING.md.
    #[tokio::test]
    #[ignore = "needs a real lnd binary and a local regtest bitcoind"]
    async fn managed_node_lifecycle_with_real_lnd() {
        let binary = std::env::var("EVRLIGHT_LND_BINARY").expect("set EVRLIGHT_LND_BINARY");
        let backend = backend_from_env().expect("set the EVRLIGHT_MANAGED_BITCOIND_* variables");
        let dir = tempfile::tempdir().unwrap();
        let m = Managed::with_backend(dir.path(), backend.clone());
        // "Install" by copying the binary into place; the installed-binary
        // check then holds it to the same pin a download would be held to.
        let release = Managed::release().unwrap();
        let dest = managed::installed_path(&m.root, release);
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::copy(&binary, &dest).unwrap();
        assert!(m.installed(), "the binary at EVRLIGHT_LND_BINARY is not the pinned release");

        let secrets = MemorySecrets::default();
        let net = BitcoinChain::Regtest;
        m.supervise(net, &secrets).await;
        assert!(m.wallet_state().await.is_none(), "no wallet yet: nothing is started");

        let words = m.create_wallet(net, &secrets).await.unwrap();
        assert_eq!(words.len(), 24);
        assert_eq!(m.stored_seed(net, &secrets).unwrap(), words);
        assert!(m.wallet_exists(net));
        assert!(m.create_wallet(net, &secrets).await.is_err(), "a second wallet is refused");

        // The engine's credential works, and is restricted.
        let connection = until_connected(&m, net, &secrets).await;
        assert!(connection.rest_url.starts_with("https://127.0.0.1:"));
        let lnd = LndRest::new(&connection).unwrap();
        let info = until_answering(&m, net, &secrets, &lnd).await;
        assert_eq!(info.network, "regtest");
        assert_eq!(
            lnd.capacity().await.unwrap(),
            Some(evrlight_core::ln::Capacity::default()),
            "the engine's macaroon reads channels; there are none yet"
        );

        // The setup screens' view of the node's own money: empty, with an address.
        let wallet = m.wallet(net).await.unwrap();
        assert!(wallet.address.starts_with("bcrt1"));
        assert_eq!((wallet.confirmed_sats, wallet.unconfirmed_sats, wallet.can_receive_sats), (0, 0, 0));
        assert!(wallet.channels.is_empty() && wallet.connected_peers.is_empty());
        assert_eq!(wallet.pubkey, info.pubkey);
        assert_eq!(wallet.bitcoin_chain, BitcoinChain::Regtest);
        // Another copy on this computer can be told how to reach this node.
        let local = wallet.local_address.clone().expect("a freshly started node has a local peer port");
        assert!(local.starts_with(&format!("{}@127.0.0.1:", info.pubkey)), "{local}");
        assert_eq!(m.can_send_sats(net).await.unwrap(), 0);
        // Bad input and impossible requests are refused in plain words before LND is asked.
        let key = format!("02{}", "11".repeat(32));
        assert!(m.connect_peer(net, "not a node").await.unwrap_err().contains("66 hexadecimal"));
        assert!(m.connect_peer(net, &key).await.unwrap_err().contains("host:port"));
        assert!(m.open_channel(net, &key, 50_000, 0).await.unwrap_err().contains("not connected"));
        assert!(m.suggest_peers(net, 0).await.unwrap().is_empty());
        let hash = [0x5au8; 32];
        let invoice = lnd
            .add_hold_invoice(&evrlight_core::ln::HoldInvoiceRequest {
                payment_hash: hash,
                amount_sats: 1000,
                memo: "managed".into(),
                expiry_secs: 600,
                cltv_expiry_blocks: 60,
            })
            .await
            .unwrap();
        assert!(invoice.starts_with("lnbcrt"));
        // An invoice this node issued itself is not paid from it, and nothing leaves.
        match m.pay(net, &invoice, 1000).await {
            Err(why) => println!("own invoice refused: {why}"),
            Ok(p) => assert_eq!(p.state, evrlight_core::ln::managed::PaymentState::Failed, "{p:?}"),
        }
        let ports = m.ports().await.unwrap();

        // The application closes: the node is stopped.
        m.stop().await;
        assert!(m.wallet_state().await.is_none());
        tokio::time::sleep(Duration::from_secs(2)).await;

        // A macaroon stored by an earlier version under the old name is not
        // used; it is replaced by a new one and removed.
        let legacy = secrets::managed_lnd(secrets::MANAGED_LND_MACAROON_V1, net);
        let current = secrets::managed_lnd(secrets::MANAGED_LND_MACAROON, net);
        let kept = secrets.get(&current).unwrap().unwrap();
        secrets.set(&legacy, &kept).unwrap();
        secrets.delete(&current).unwrap();

        // The application starts again. The connection is known at once
        // (same ports), and the wallet is unlocked from the credential store.
        let m = Managed::with_backend(dir.path(), backend.clone());
        assert!(m.known_connection(net, &secrets).is_none(), "the old macaroon is not trusted to have the right permissions");
        let known = until_connected(&m, net, &secrets).await;
        assert!(secrets.get(&legacy).unwrap().is_none(), "the old entry is removed");
        assert_ne!(known.macaroon_hex, kept);
        assert_eq!(known.rest_url, connection.rest_url);
        let lnd = LndRest::new(&known).unwrap();
        until_answering(&m, net, &secrets, &lnd).await;
        // From now on the connection is known the moment the application starts.
        assert!(Managed::with_backend(dir.path(), backend.clone()).known_connection(net, &secrets).is_some());
        assert_eq!(m.ports().await.unwrap(), ports);
        assert!(m.last_error().is_none(), "{:?}", m.last_error());
        assert!(lnd.lookup_invoice(&hash).await.unwrap().is_some(), "the invoice made before the restart is still there");

        // A second handle (the application restarted without stopping the
        // node) adopts the running node instead of starting another.
        let other = Managed::with_backend(dir.path(), backend);
        other.supervise(net, &secrets).await;
        assert!(other.last_error().is_none(), "{:?}", other.last_error());
        assert_eq!(other.ports().await.unwrap(), ports);
        assert!(matches!(other.wallet_state().await, Some(WalletState::Unlocked | WalletState::Active)));
        // Stopping through the adopting handle shuts the real node down.
        other.stop().await;
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert!(lnd.info().await.is_err());
        m.stop().await;
    }
}
