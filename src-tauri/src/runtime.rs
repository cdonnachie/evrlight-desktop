//! Wiring: turns settings and secrets into connected adapters and engines,
//! and runs the background loops that drive swaps.
//!
//! A `Runtime` is immutable. Changing settings builds a new one over the same
//! database; the engines are restart-safe, so this is the same as restarting.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use evrlight_core::buyer::{BuyerConfig, BuyerEngine};
use evrlight_core::clock::{Clock, SystemClock};
use evrlight_core::evr::rpc::{EvrmoreRpc, RpcClient, RpcConfig};
use evrlight_core::evr::wallet::CoreWallet;
use evrlight_core::keys::Seed;
use evrlight_core::ln::lnd::{LndConfig, LndRest, LndTls};
use evrlight_core::nostr::events::SUGGESTION_RESEND_SECS;
use evrlight_core::nostr::{LocalSigner, Marketplace, RelayPool};
use evrlight_core::seller::{SellerConfig, SellerEngine};
use evrlight_core::store::Store;
use tokio::sync::Notify;
use tokio::task::JoinHandle;

use crate::secrets::{self, SecretStore};
use crate::settings::{LightningMode, Paths, StoredSettings};

/// How often swaps are re-checked against the chain and the Lightning node.
const TICK: Duration = Duration::from_secs(8);

pub struct Runtime {
    pub settings: StoredSettings,
    pub store: Arc<Store>,
    pub seed: Arc<Seed>,
    pub chain: Arc<EvrmoreRpc>,
    pub pool: Arc<RelayPool>,
    pub market: Arc<Marketplace>,
    pub buyer: Arc<BuyerEngine>,
    pub wallet: Option<Arc<CoreWallet>>,
    pub lightning: Option<Arc<LndRest>>,
    /// Why the Lightning connection could not even be set up, if so.
    pub lightning_error: Option<String>,
    pub seller: Option<Arc<SellerEngine>>,
    /// Wakes the swap loop early.
    pub wake: Arc<Notify>,
    tasks: Vec<JoinHandle<()>>,
}

impl Drop for Runtime {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

impl Runtime {
    /// Stop every background loop and wait until each has actually stopped.
    ///
    /// Two sets of engines must never drive the same swaps at once: they
    /// could each build a different deposit for one sale. So before a new
    /// runtime is built, the old one is brought to a complete halt. Stopping
    /// mid-step is equivalent to a crash at that point, which the engines are
    /// built to recover from.
    pub async fn shutdown(mut self) {
        let tasks = std::mem::take(&mut self.tasks);
        for task in &tasks {
            task.abort();
        }
        for task in tasks {
            let _ = task.await;
        }
    }
}

/// Load the application seed, creating it on first run.
pub fn load_or_create_seed(secrets: &dyn SecretStore) -> Result<Seed, String> {
    match secrets.get(secrets::SEED)? {
        Some(hex) => Seed::from_hex(&hex).map_err(|_| {
            "The recovery seed stored in the operating system's credential store is damaged. Restore it from your backup in Settings.".to_string()
        }),
        None => {
            let seed = Seed::generate();
            secrets.set(secrets::SEED, &seed.to_hex())?;
            Ok(seed)
        }
    }
}

pub fn load_identity(secrets: &dyn SecretStore) -> Result<Option<LocalSigner>, String> {
    match secrets.get(secrets::NOSTR_IDENTITY)? {
        Some(hex) => LocalSigner::parse(&hex).map(Some).map_err(|e| e.to_string()),
        None => Ok(None),
    }
}

/// Build and start everything. Must be called from within the async runtime.
///
/// `managed_lnd` is how to reach the built-in Lightning node, if the settings
/// select it and it has been set up. `notify` is called with "swaps" or
/// "market" whenever the UI should refresh.
pub fn build(
    settings: StoredSettings,
    secrets: &dyn SecretStore,
    paths: &Paths,
    managed_lnd: Option<LndConfig>,
    notify: Arc<dyn Fn(&'static str) + Send + Sync>,
) -> Result<Runtime, String> {
    let network = settings.network;
    let seed = Arc::new(load_or_create_seed(secrets)?);
    std::fs::create_dir_all(&paths.data_dir).map_err(|e| format!("Could not create the data folder: {e}"))?;
    let store = Arc::new(Store::open(&paths.database(network)).map_err(|e| format!("Could not open the database: {e}"))?);
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);

    // Evrmore node. The client refuses any node that is not on `network`.
    let rpc = RpcClient::new(&RpcConfig {
        url: settings.evrmore_rpc_url.clone(),
        username: settings.evrmore_rpc_user.clone(),
        // The public endpoint accepts any credentials but requires some.
        password: secrets.get(secrets::RPC_PASSWORD)?.unwrap_or_else(|| "x".to_string()),
    })
    .map_err(|e| e.to_string())?
    .for_network(network);
    let chain = Arc::new(EvrmoreRpc::new(rpc.clone()));

    // Nostr. Connections are made in the background; nothing here waits on them.
    let pool = RelayPool::new();
    pool.set_relays(&settings.relays).map_err(|e| e.to_string())?;
    let market = Marketplace::new(network, pool.clone(), store.clone(), seed.clone(), clock.clone());
    if let Some(identity) = load_identity(secrets)? {
        market.set_identity(Some(Arc::new(identity)));
    }

    let mut buyer_config = BuyerConfig::new(network);
    buyer_config.min_funding_confirmations = settings.min_funding_confirmations;
    let buyer = Arc::new(BuyerEngine::new(buyer_config, store.clone(), chain.clone(), market.clone(), seed.clone(), clock.clone()));
    market.attach_buyer(buyer.clone());

    // Selling needs the node's wallet and a Lightning node.
    let wallet = settings.wallet_enabled.then(|| Arc::new(CoreWallet::new(rpc.clone(), network)));
    // Either way the engine gets a macaroon limited to invoices and node info.
    let mut lightning = None;
    let mut lightning_error = None;
    let lnd_config = match settings.lightning_mode {
        LightningMode::Managed => {
            if managed_lnd.is_none() {
                lightning_error = Some("The built-in Lightning node has not been set up yet.".to_string());
            }
            managed_lnd
        }
        LightningMode::Own if settings.lnd_configured() => match secrets.get(secrets::LND_MACAROON)? {
            Some(macaroon_hex) => Some(LndConfig {
                rest_url: settings.lnd_rest_url.clone(),
                macaroon_hex,
                tls: if settings.lnd_tls_public_ca { LndTls::PublicCa } else { LndTls::PinnedPem(settings.lnd_tls_cert_pem.clone()) },
            }),
            None => {
                lightning_error = Some("No macaroon has been entered for the Lightning node.".to_string());
                None
            }
        },
        LightningMode::Own => None,
    };
    if let Some(config) = lnd_config {
        match LndRest::new(&config) {
            Ok(node) => lightning = Some(Arc::new(node)),
            Err(e) => lightning_error = Some(e.to_string()),
        }
    }
    let seller = match (&wallet, &lightning) {
        (Some(wallet), Some(lightning)) => {
            let engine = Arc::new(SellerEngine::new(
                SellerConfig::new(network),
                store.clone(),
                chain.clone(),
                wallet.clone(),
                lightning.clone(),
                market.clone(),
                seed.clone(),
                clock.clone(),
            ));
            market.attach_seller(engine.clone());
            Some(engine)
        }
        _ => None,
    };

    let wake = Arc::new(Notify::new());
    let mut tasks = vec![market.start()];

    // The swap loop. Its first pass is the restart reconciliation: every
    // unfinished purchase and sale is compared with the chain and the
    // Lightning node before anything else happens.
    {
        let (buyer, seller, store, wake, notify) = (buyer.clone(), seller.clone(), store.clone(), wake.clone(), notify.clone());
        tasks.push(tokio::spawn(async move {
            let mut passes: u64 = 0;
            loop {
                buyer.tick().await;
                if let Some(seller) = &seller {
                    seller.tick().await;
                }
                notify("swaps");
                passes += 1;
                if passes % 400 == 0 {
                    let cutoff = SystemClock.now().saturating_sub(48 * 3600);
                    let _ = store.prune_seen(cutoff);
                }
                tokio::select! {
                    _ = tokio::time::sleep(TICK) => {}
                    _ = wake.notified() => {}
                }
            }
        }));
    }

    // Tell the UI when relay traffic arrived, at most every two seconds.
    {
        let dirty = Arc::new(AtomicBool::new(false));
        let mut events = pool.events();
        let flag = dirty.clone();
        tasks.push(tokio::spawn(async move {
            loop {
                match events.recv().await {
                    Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => flag.store(true, Ordering::Relaxed),
                    Err(_) => break,
                }
            }
        }));
        let market_for_refresh = market.clone();
        tasks.push(tokio::spawn(async move {
            let mut rounds: u64 = 0;
            loop {
                tokio::time::sleep(Duration::from_secs(2)).await;
                rounds += 1;
                if dirty.swap(false, Ordering::Relaxed) {
                    notify("market");
                }
                // Slide the subscription windows forward periodically.
                if rounds % 300 == 0 {
                    market_for_refresh.refresh_subscriptions();
                }
            }
        }));
    }

    // Keep the user's own price suggestions from going stale while the
    // application runs. Nothing is sent unless they have asked for one.
    {
        let market = market.clone();
        tasks.push(tokio::spawn(async move {
            // Give the relays a moment to connect first.
            tokio::time::sleep(Duration::from_secs(10)).await;
            loop {
                if let Err(e) = market.resend_suggestions().await {
                    tracing::debug!("price suggestions not re-sent: {e}");
                }
                tokio::time::sleep(Duration::from_secs(SUGGESTION_RESEND_SECS)).await;
            }
        }));
    }

    Ok(Runtime { settings, store, seed, chain, pool, market, buyer, wallet, lightning, lightning_error, seller, wake, tasks })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::MemorySecrets;

    fn paths(dir: &std::path::Path) -> Paths {
        Paths { settings: dir.join("settings.json"), data_dir: dir.join("data") }
    }

    /// Settings that touch nothing outside this machine.
    fn offline_settings() -> StoredSettings {
        StoredSettings { evrmore_rpc_url: "http://127.0.0.1:1".into(), relays: vec![], ..StoredSettings::default() }
    }

    fn quiet() -> Arc<dyn Fn(&'static str) + Send + Sync> {
        Arc::new(|_| {})
    }

    #[tokio::test]
    async fn first_run_creates_a_seed_and_later_runs_reuse_it() {
        let dir = tempfile::tempdir().unwrap();
        let secrets = MemorySecrets::default();
        assert!(secrets.get(secrets::SEED).unwrap().is_none());
        let first = build(offline_settings(), &secrets, &paths(dir.path()), None, quiet()).unwrap();
        let seed = secrets.get(secrets::SEED).unwrap().expect("seed stored in the credential store");
        assert_eq!(first.seed.to_hex(), seed);
        drop(first);
        let second = build(offline_settings(), &secrets, &paths(dir.path()), None, quiet()).unwrap();
        assert_eq!(second.seed.to_hex(), seed);
        // The database lives in the data folder, named for the network, and holds no seed.
        let db = paths(dir.path()).database(evrlight_core::Network::Testnet);
        assert!(db.exists());
        assert!(db.file_name().unwrap().to_string_lossy().contains("testnet"));
        let raw = std::fs::read(&db).unwrap();
        assert!(!String::from_utf8_lossy(&raw).contains(&seed));
    }

    #[tokio::test]
    async fn a_damaged_seed_is_reported_not_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let secrets = MemorySecrets::default();
        secrets.set(secrets::SEED, "not a seed").unwrap();
        let err = build(offline_settings(), &secrets, &paths(dir.path()), None, quiet()).err().unwrap();
        assert!(err.contains("damaged"), "{err}");
        // It must not be silently overwritten: that would orphan in-flight swaps.
        assert_eq!(secrets.get(secrets::SEED).unwrap().as_deref(), Some("not a seed"));
    }

    #[tokio::test]
    async fn selling_is_only_wired_up_when_wallet_and_lightning_are_both_configured() {
        let dir = tempfile::tempdir().unwrap();
        let secrets = MemorySecrets::default();
        let rt = build(offline_settings(), &secrets, &paths(dir.path()), None, quiet()).unwrap();
        assert!(rt.seller.is_none() && rt.wallet.is_none() && rt.lightning.is_none());
        drop(rt);

        let mut s = offline_settings();
        s.wallet_enabled = true;
        s.lnd_rest_url = "https://127.0.0.1:1".into();
        s.lnd_tls_public_ca = true;
        // Lightning address given but no macaroon: explained, and no seller engine.
        let rt = build(s.clone(), &secrets, &paths(dir.path()), None, quiet()).unwrap();
        assert!(rt.seller.is_none());
        assert!(rt.lightning_error.as_deref().unwrap().contains("macaroon"));
        drop(rt);

        // A macaroon that lost its last byte in copying is explained, not used.
        let macaroon = test_macaroon();
        secrets.set(secrets::LND_MACAROON, &macaroon[..macaroon.len() - 2]).unwrap();
        let rt = build(s.clone(), &secrets, &paths(dir.path()), None, quiet()).unwrap();
        assert!(rt.seller.is_none());
        assert!(rt.lightning_error.as_deref().unwrap().contains("incomplete"));
        drop(rt);

        secrets.set(secrets::LND_MACAROON, &macaroon).unwrap();
        let rt = build(s, &secrets, &paths(dir.path()), None, quiet()).unwrap();
        assert!(rt.seller.is_some());
    }

    /// Shaped like an LND macaroon; carries no authority anywhere.
    fn test_macaroon() -> String {
        let mut bytes = vec![2u8; 8];
        bytes.extend([0x06, 0x20]);
        bytes.extend([7u8; 32]);
        hex::encode(bytes)
    }

    #[tokio::test]
    async fn the_built_in_node_is_used_only_when_selected_and_set_up() {
        let dir = tempfile::tempdir().unwrap();
        let secrets = MemorySecrets::default();
        let managed = LndConfig { rest_url: "https://127.0.0.1:1".into(), macaroon_hex: test_macaroon(), tls: LndTls::PublicCa };
        let mut s = offline_settings();
        s.wallet_enabled = true;

        // Not selected: its connection is ignored even if one exists.
        let rt = build(s.clone(), &secrets, &paths(dir.path()), Some(managed.clone()), quiet()).unwrap();
        assert!(rt.lightning.is_none() && rt.seller.is_none());
        drop(rt);

        // Selected but not set up: explained, no seller engine.
        s.lightning_mode = LightningMode::Managed;
        let rt = build(s.clone(), &secrets, &paths(dir.path()), None, quiet()).unwrap();
        assert!(rt.seller.is_none());
        assert!(rt.lightning_error.as_deref().unwrap().contains("not been set up"));
        drop(rt);

        // Selected and set up. Details of a node the user connected earlier are not used.
        s.lnd_rest_url = "https://own-node.invalid".into();
        s.lnd_tls_public_ca = true;
        let rt = build(s, &secrets, &paths(dir.path()), Some(managed), quiet()).unwrap();
        assert!(rt.seller.is_some() && rt.lightning_error.is_none());
    }

    #[tokio::test]
    async fn identity_is_optional_and_loaded_from_the_credential_store() {
        let dir = tempfile::tempdir().unwrap();
        let secrets = MemorySecrets::default();
        let rt = build(offline_settings(), &secrets, &paths(dir.path()), None, quiet()).unwrap();
        assert!(rt.market.identity_pubkey().is_none());
        drop(rt);
        let identity = LocalSigner::generate();
        secrets.set(secrets::NOSTR_IDENTITY, &identity.secret_hex()).unwrap();
        let rt = build(offline_settings(), &secrets, &paths(dir.path()), None, quiet()).unwrap();
        use evrlight_core::nostr::NostrSigner;
        assert_eq!(rt.market.identity_pubkey(), Some(identity.public_key()));
        // The identity key and the application seed are unrelated secrets.
        assert_ne!(identity.secret_hex(), rt.seed.to_hex());
    }
}
