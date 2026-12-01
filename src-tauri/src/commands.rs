//! The commands the user interface may call.
//!
//! Each does one thing, validates its input, and returns either data or a
//! plain-language error. No command returns a private key, macaroon or RPC
//! password. The exceptions to "no secrets cross this line" are the commands
//! that exist so the user can write a seed down: `reveal_seed` for the
//! application seed, and `managed_lnd_create_wallet` / `managed_lnd_reveal_seed`
//! for the built-in Lightning node's wallet.
//!
//! Two commands move funds on their own authority, both only for the
//! built-in Lightning node and both behind a confirmation that spells out the
//! amounts: `managed_lnd_open_channel` locks the node's coins into a channel
//! and can give part of them to the peer, and `managed_lnd_pay_purchase` pays
//! the invoice of one open purchase. The latter takes a purchase, not an
//! invoice: the webview cannot make the node pay anything else.

use std::sync::Arc;
use std::time::{Duration, Instant};

use evrlight_core::buyer::BuyerSwap;
use evrlight_core::clock::{Clock, SystemClock};
use evrlight_core::evr::chain::{ChainSource, FALLBACK_FEE_RATE};
use evrlight_core::evr::tx::htlc_spend_size;
use evrlight_core::evr::wallet::SellerWallet;
use evrlight_core::evr::{Address, AddressKind};
use evrlight_core::keys::Seed;
use evrlight_core::ln::invoice;
use evrlight_core::ln::lnd::{check_macaroon_hex, LndConfig, LndTls};
use evrlight_core::ln::managed::{self as lnd_managed, BitcoinChain, PaymentInfo, PaymentState, PeerSuggestion, WalletState};
use evrlight_core::ln::Lightning;
use evrlight_core::nostr::events::PriceSuggestion;
use evrlight_core::nostr::market::{Availability, MarketOffer, MarketSuggestion};
use evrlight_core::nostr::relay::{RelayState, RelayStatus};
use evrlight_core::nostr::{LocalSigner, NostrSigner};
use evrlight_core::protocol::pricing::PriceBreakdown;
use evrlight_core::seller::{Listing, ListingPreflight, NewListing, SellerSwap, SellingCapacity};
use evrlight_core::store::HistoryEntry;
use evrlight_core::Network;
use serde::{Deserialize, Serialize};
use tauri::{Emitter, State};

use crate::managed::{Managed, WalletView};
use crate::runtime::{self, Runtime};
use crate::secrets::{self, SecretStore};
use crate::settings::{LightningMode, Paths, StoredSettings};

type CmdResult<T> = Result<T, String>;

const CHECK_TIMEOUT: Duration = Duration::from_secs(8);

pub struct AppState {
    pub secrets: Arc<dyn SecretStore>,
    pub paths: Paths,
    pub app: tauri::AppHandle,
    /// The built-in Lightning node. Idle unless the settings select it.
    pub managed: Arc<Managed>,
    /// The built-in node's connection details the current runtime was built with.
    managed_in_use: std::sync::Mutex<Option<String>>,
    runtime: Arc<tokio::sync::RwLock<Result<Arc<Runtime>, String>>>,
    status_cache: std::sync::Mutex<Option<(Instant, AppStatus)>>,
}

/// Identifies a connection, to notice when it changes.
fn connection_key(connection: &Option<LndConfig>) -> Option<String> {
    connection.as_ref().map(|c| {
        let pem = match &c.tls {
            LndTls::PinnedPem(pem) => pem.as_str(),
            LndTls::PublicCa => "",
        };
        format!("{}\n{}\n{}", c.rest_url, c.macaroon_hex, pem)
    })
}

impl AppState {
    pub fn new(app: tauri::AppHandle, secrets: Arc<dyn SecretStore>, paths: Paths, managed: Managed) -> Self {
        AppState {
            secrets,
            paths,
            app,
            managed: Arc::new(managed),
            managed_in_use: std::sync::Mutex::new(None),
            runtime: Arc::new(tokio::sync::RwLock::new(Err("The application is still starting.".to_string()))),
            status_cache: std::sync::Mutex::new(None),
        }
    }

    fn notifier(&self) -> Arc<dyn Fn(&'static str) + Send + Sync> {
        let app = self.app.clone();
        Arc::new(move |what| {
            let _ = app.emit("evrlight://changed", ChangeEvent { what });
        })
    }

    /// (Re)build the runtime from the settings on disk.
    ///
    /// Takes the write lock, so it waits for commands in progress and blocks
    /// new ones; then halts the old runtime completely before building the
    /// next. At no moment do two runtimes act on the same database.
    pub async fn start(&self) {
        let mut slot = self.runtime.write().await;
        let previous = std::mem::replace(&mut *slot, Err("The application is restarting its connections.".to_string()));
        if let Ok(old) = previous {
            match Arc::try_unwrap(old) {
                Ok(runtime) => runtime.shutdown().await,
                // Unreachable while every command holds its runtime through
                // `runtime()`. Dropping still aborts the loops.
                Err(shared) => drop(shared),
            }
        }
        let built = StoredSettings::load(&self.paths.settings)
            .and_then(|s| {
                let managed = (s.lightning_mode == LightningMode::Managed)
                    .then(|| self.managed.known_connection(s.managed_chain(), self.secrets.as_ref()))
                    .flatten();
                *self.managed_in_use.lock().unwrap() = connection_key(&managed);
                runtime::build(s, self.secrets.as_ref(), &self.paths, managed, self.notifier())
            })
            .map(Arc::new);
        if let Err(e) = &built {
            tracing::error!("startup failed: {e}");
        }
        *slot = built;
        drop(slot);
        *self.status_cache.lock().unwrap() = None;
        (self.notifier())("status");
    }

    /// Keep the built-in Lightning node in step with the settings for as long
    /// as the application runs: running and unlocked while it is selected,
    /// stopped while it is not. When its connection details appear or change
    /// (the wallet was just created, or a port had to move), the runtime is
    /// rebuilt so the seller engine picks them up.
    pub async fn supervise_managed_node(&self) {
        loop {
            if let Ok(settings) = StoredSettings::load(&self.paths.settings) {
                if settings.lightning_mode == LightningMode::Managed {
                    let chain = settings.managed_chain();
                    self.managed.supervise(chain, self.secrets.as_ref()).await;
                    let known = connection_key(&self.managed.known_connection(chain, self.secrets.as_ref()));
                    let in_use = self.managed_in_use.lock().unwrap().clone();
                    if known != in_use {
                        self.start().await;
                    }
                } else {
                    self.managed.stop().await;
                }
            }
            tokio::time::sleep(Duration::from_secs(4)).await;
        }
    }

    /// The current runtime, held for as long as the returned value lives.
    /// A restart waits until every holder is done.
    async fn runtime(&self) -> CmdResult<Held> {
        let guard = self.runtime.clone().read_owned().await;
        let runtime = guard.as_ref().map_err(Clone::clone)?.clone();
        Ok(Held { runtime: Some(runtime), _guard: guard })
    }

    /// One pass over the unfinished swaps, for the tray and the sleep
    /// request (`tray.rs`). Returns `None` while the runtime is not usable,
    /// which is not the same as there being nothing in flight: a swap that
    /// cannot be read must not look finished.
    pub(crate) async fn watch(&self) -> Option<crate::tray::Watch> {
        let rt = self.runtime().await.ok()?;
        let purchases: Vec<BuyerSwap> = rt.store.list_active().ok()?;
        let sales: Vec<SellerSwap> = rt.store.list_active().ok()?;
        let in_flight = purchases.len() + sales.len();
        // Flagged swaps are looked for among all of them, not only the
        // unfinished ones: a sale that ended badly is exactly the kind that
        // needs somebody. A purchase the person has put away is not.
        let all_purchases: Vec<BuyerSwap> = rt.store.list().ok()?;
        let all_sales: Vec<SellerSwap> = rt.store.list().ok()?;
        let mut attention: Vec<(String, String)> = all_purchases
            .into_iter()
            .filter(|s| !s.dismissed)
            .filter_map(|s| s.attention.map(|text| (s.id, text)))
            .collect();
        attention.extend(all_sales.into_iter().filter_map(|s| s.attention.map(|text| (s.id, text))));
        Some(crate::tray::Watch { in_flight, attention })
    }

    fn changed(&self, what: &'static str) {
        *self.status_cache.lock().unwrap() = None;
        (self.notifier())(what);
    }
}

/// A runtime borrowed for the duration of one command.
pub struct Held {
    // Declared (and so dropped) before the guard: by the time the lock is
    // released, this command no longer references the runtime.
    runtime: Option<Arc<Runtime>>,
    _guard: tokio::sync::OwnedRwLockReadGuard<Result<Arc<Runtime>, String>>,
}

impl std::ops::Deref for Held {
    type Target = Runtime;
    fn deref(&self) -> &Runtime {
        self.runtime.as_ref().expect("present until dropped")
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        self.runtime.take();
    }
}

#[derive(Clone, Serialize)]
struct ChangeEvent {
    what: &'static str,
}

// ------------------------------------------------------------------ DTOs ---

#[derive(Clone, Serialize)]
pub struct ChainStatus {
    configured: bool,
    ok: bool,
    error: Option<String>,
    url: String,
    height: Option<u32>,
    chain: Option<String>,
    address_index: Option<bool>,
}

#[derive(Clone, Serialize)]
pub struct WalletStatus {
    configured: bool,
    ok: bool,
    error: Option<String>,
    evr_balance: Option<u64>,
}

#[derive(Clone, Serialize)]
pub struct LightningStatus {
    configured: bool,
    /// True when the built-in node is selected, rather than the user's own.
    managed: bool,
    ok: bool,
    error: Option<String>,
    alias: Option<String>,
    network: Option<String>,
    synced: Option<bool>,
    block_height: Option<u32>,
    /// Unix time of the newest block the node has; shows progress while syncing.
    best_header_timestamp: Option<u64>,
    /// What the node could receive and pay. `None` when it could not be read.
    capacity: Option<evrlight_core::ln::Capacity>,
    /// Not working yet, but nothing is wrong and nobody has to do anything:
    /// it is catching up with Bitcoin, or still starting. Kept apart from
    /// `error` so that waiting does not read as a fault.
    waiting: bool,
}

/// Everything the Settings page shows about the built-in Lightning node.
#[derive(Clone, Serialize)]
pub struct ManagedLndStatus {
    /// The saved settings select the built-in node.
    selected: bool,
    available: bool,
    unavailable_reason: Option<String>,
    /// testnet4 | signet | regtest
    bitcoin_chain: BitcoinChain,
    lnd_version: String,
    download_url: String,
    installed: bool,
    wallet_exists: bool,
    /// unavailable | not_selected | not_installed | no_wallet | starting | unlocking | syncing | ready
    stage: &'static str,
    error: Option<String>,
    block_height: Option<u32>,
    best_header_timestamp: Option<u64>,
    pubkey: Option<String>,
    seed_backed_up: bool,
    data_dir: String,
    channel_backup_file: String,
}

#[derive(Clone, Serialize)]
pub struct Identity {
    pubkey: String,
    npub: String,
}

#[derive(Clone, Serialize)]
pub struct AppStatus {
    network: Network,
    version: String,
    chain: ChainStatus,
    wallet: WalletStatus,
    lightning: LightningStatus,
    relays: Vec<RelayStatus>,
    identity: Option<Identity>,
    keychain_ok: bool,
    seed_backed_up: bool,
    sell_blockers: Vec<String>,
    active_purchases: usize,
    active_sales: usize,
    needs_attention: usize,
}

#[derive(Clone, Serialize)]
pub struct SettingsView {
    network: Network,
    evrmore_rpc_url: String,
    evrmore_rpc_user: String,
    has_evrmore_rpc_password: bool,
    wallet_enabled: bool,
    lightning_mode: LightningMode,
    managed_bitcoin_chain: BitcoinChain,
    lnd_rest_url: String,
    lnd_tls_cert_pem: String,
    lnd_tls_public_ca: bool,
    has_lnd_macaroon: bool,
    relays: Vec<String>,
    min_funding_confirmations: u32,
}

#[derive(Deserialize)]
pub struct SettingsUpdate {
    network: Network,
    evrmore_rpc_url: String,
    evrmore_rpc_user: String,
    #[serde(default)]
    evrmore_rpc_password: Option<String>,
    wallet_enabled: bool,
    lightning_mode: LightningMode,
    /// Absent keeps the stored choice.
    #[serde(default)]
    managed_bitcoin_chain: Option<BitcoinChain>,
    lnd_rest_url: String,
    lnd_tls_cert_pem: String,
    lnd_tls_public_ca: bool,
    #[serde(default)]
    lnd_macaroon_hex: Option<String>,
    relays: Vec<String>,
    min_funding_confirmations: u32,
}

#[derive(Serialize)]
pub struct Quote {
    price: PriceBreakdown,
    asset_amount: u64,
    evr_bundle: u64,
    claim_fee_estimate: u64,
}

#[derive(Serialize)]
pub struct PurchaseDetail {
    swap: BuyerSwap,
    history: Vec<HistoryEntry>,
    chain_height: Option<u32>,
}

#[derive(Serialize)]
pub struct SaleDetail {
    swap: SellerSwap,
    history: Vec<HistoryEntry>,
    chain_height: Option<u32>,
}

#[derive(Serialize)]
pub struct AssetHolding {
    name: String,
    amount: u64,
}

#[derive(Serialize)]
pub struct WalletAssets {
    evr_balance: u64,
    assets: Vec<AssetHolding>,
}

/// What the UI sends to create a listing. The seller identity is filled in here.
#[derive(Deserialize)]
pub struct NewListingInput {
    asset_name: String,
    min_quantity: f64,
    max_quantity: f64,
    sats_per_unit: f64,
    evr_bundle_amount: f64,
    evr_bundle_price_sats: f64,
    reference_page_compatible: bool,
    valid_for_secs: Option<u64>,
    /// Also announce the listing in a plain public note.
    #[serde(default)]
    announce: bool,
}

#[derive(Serialize)]
pub struct BackupInfo {
    path: String,
    created_at: u64,
}

fn settings_view(settings: &StoredSettings, secrets: &dyn SecretStore) -> CmdResult<SettingsView> {
    Ok(SettingsView {
        network: settings.network,
        evrmore_rpc_url: settings.evrmore_rpc_url.clone(),
        evrmore_rpc_user: settings.evrmore_rpc_user.clone(),
        has_evrmore_rpc_password: secrets.get(secrets::RPC_PASSWORD)?.is_some(),
        wallet_enabled: settings.wallet_enabled,
        lightning_mode: settings.lightning_mode,
        managed_bitcoin_chain: settings.managed_chain(),
        lnd_rest_url: settings.lnd_rest_url.clone(),
        lnd_tls_cert_pem: settings.lnd_tls_cert_pem.clone(),
        lnd_tls_public_ca: settings.lnd_tls_public_ca,
        has_lnd_macaroon: secrets.get(secrets::LND_MACAROON)?.is_some(),
        relays: settings.relays.clone(),
        min_funding_confirmations: settings.min_funding_confirmations,
    })
}

fn identity_view(signer: &LocalSigner) -> Identity {
    Identity { pubkey: signer.public_key(), npub: signer.npub() }
}

// ---------------------------------------------------------------- status ---

async fn timed<T, F>(what: &str, fut: F) -> Result<T, String>
where
    F: std::future::Future<Output = evrlight_core::Result<T>>,
{
    match tokio::time::timeout(CHECK_TIMEOUT, fut).await {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(e)) => Err(sentence(&e.to_string())),
        Err(_) => Err(format!("{what} did not answer in time.")),
    }
}

/// Make an error read as a sentence.
fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    let mut out = match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => return "Something went wrong.".to_string(),
    };
    if !out.ends_with(['.', '!', '?']) {
        out.push('.');
    }
    out
}

fn err(e: evrlight_core::Error) -> String {
    sentence(&e.to_string())
}

async fn compute_status(rt: &Runtime, state: &AppState) -> AppStatus {
    let chain_check = async {
        let name = timed("The Evrmore node", rt.chain.chain_name()).await?;
        let height = timed("The Evrmore node", rt.chain.block_height()).await?;
        let index = timed("The Evrmore node", rt.chain.has_address_index()).await?;
        Ok::<_, String>((name, height, index))
    };
    let wallet_check = async {
        match &rt.wallet {
            Some(wallet) => Some(timed("The Evrmore wallet", wallet.evr_balance()).await),
            None => None,
        }
    };
    let lightning_check = async {
        match &rt.lightning {
            Some(node) => {
                let info = timed("The Lightning node", node.info()).await;
                let capacity = match &info {
                    Ok(_) => timed("The Lightning node", node.capacity()).await.unwrap_or(None),
                    Err(_) => None,
                };
                Some((info, capacity))
            }
            None => None,
        }
    };
    let (chain_result, wallet_result, lightning_result) = tokio::join!(chain_check, wallet_check, lightning_check);

    let mut blockers = Vec::new();
    let chain = match chain_result {
        Ok((name, height, index)) => {
            let error = (!index).then(|| {
                "This node has no address index. Start Evrmore Core with -addressindex=1 -assetindex=1 -spentindex=1 -txindex=1, or use the public endpoint for buying.".to_string()
            });
            ChainStatus {
                configured: true,
                ok: index,
                error,
                url: rt.settings.evrmore_rpc_url.clone(),
                height: Some(height),
                chain: Some(name),
                address_index: Some(index),
            }
        }
        Err(e) => ChainStatus {
            configured: true,
            ok: false,
            error: Some(e),
            url: rt.settings.evrmore_rpc_url.clone(),
            height: None,
            chain: None,
            address_index: None,
        },
    };
    if !chain.ok {
        blockers.push("The Evrmore node is not usable yet (see Settings).".to_string());
    }

    let wallet = match wallet_result {
        Some(Ok(balance)) => WalletStatus { configured: true, ok: true, error: None, evr_balance: Some(balance) },
        Some(Err(e)) => {
            blockers.push("The Evrmore wallet is not answering.".to_string());
            WalletStatus { configured: true, ok: false, error: Some(e), evr_balance: None }
        }
        None => {
            blockers.push("Point the app at your own Evrmore Core node and turn on \u{201c}This node has a wallet I want to sell from\u{201d}.".to_string());
            WalletStatus { configured: false, ok: false, error: None, evr_balance: None }
        }
    };

    let managed = rt.settings.lightning_mode == LightningMode::Managed;
    let lightning = match lightning_result {
        Some((Ok(info), capacity)) => {
            let right_network = rt.settings.network.lnd_network_names().contains(&info.network.as_str());
            // Being on the wrong network is a fault; being behind is not.
            let waiting = right_network && !info.synced_to_chain;
            let error = if !right_network {
                Some(format!(
                    "This Lightning node is on \u{201c}{}\u{201d}, but the application is set to {}. It will not be used.",
                    info.network,
                    rt.settings.network.display_name()
                ))
            } else if !info.synced_to_chain {
                Some("The Lightning node is still syncing with the Bitcoin network.".to_string())
            } else {
                None
            };
            if let Some(e) = &error {
                blockers.push(e.clone());
            }
            LightningStatus {
                configured: true,
                managed,
                ok: error.is_none(),
                error,
                alias: Some(info.alias),
                network: Some(info.network),
                synced: Some(info.synced_to_chain),
                block_height: Some(info.block_height),
                best_header_timestamp: Some(info.best_header_timestamp).filter(|t| *t > 0),
                capacity,
                waiting,
            }
        }
        Some((Err(e), _)) => {
            // Its supervisor knows more than a failed request does.
            let supervisor = managed.then(|| state.managed.last_error()).flatten();
            // A built-in node that is merely starting is not a fault; one its
            // supervisor has something to say about is.
            let waiting = managed && supervisor.is_none();
            let error = if managed {
                blockers.push("The built-in Lightning node is not ready yet.".to_string());
                supervisor.map(|e| sentence(&e)).unwrap_or_else(|| "The built-in Lightning node is starting.".to_string())
            } else {
                blockers.push("The Lightning node is not answering.".to_string());
                e
            };
            LightningStatus {
                configured: true,
                managed,
                ok: false,
                error: Some(error),
                alias: None,
                network: None,
                synced: None,
                block_height: None,
                best_header_timestamp: None,
                capacity: None,
                waiting,
            }
        }
        None => {
            let error = if managed {
                blockers.push("Set up the built-in Lightning node in Settings.".to_string());
                None
            } else {
                blockers.push("Connect your LND node (address, TLS certificate and macaroon), or use the built-in node.".to_string());
                rt.lightning_error.clone().map(|e| sentence(&e)).filter(|_| !rt.settings.lnd_rest_url.is_empty())
            };
            LightningStatus {
                configured: false,
                managed,
                ok: false,
                error,
                alias: None,
                network: None,
                synced: None,
                block_height: None,
                best_header_timestamp: None,
                capacity: None,
                // Not set up at all is not waiting for anything.
                waiting: false,
            }
        }
    };

    let relays = rt.pool.statuses();
    if !relays.iter().any(|r| r.state == RelayState::Connected) {
        blockers.push("No relay is connected, so listings cannot be published.".to_string());
    }
    let identity = runtime::load_identity(state.secrets.as_ref()).ok().flatten().map(|s| identity_view(&s));
    if identity.is_none() {
        blockers.push("Create a Nostr identity for your seller profile.".to_string());
    }

    let purchases: Vec<BuyerSwap> = rt.store.list_active().unwrap_or_default();
    let sales: Vec<SellerSwap> = rt.store.list_active().unwrap_or_default();
    let all_purchases: Vec<BuyerSwap> = rt.store.list().unwrap_or_default();
    let all_sales: Vec<SellerSwap> = rt.store.list().unwrap_or_default();
    let needs_attention = all_purchases.iter().filter(|s| s.attention.is_some() && !s.dismissed).count()
        + all_sales.iter().filter(|s| s.attention.is_some()).count();

    AppStatus {
        network: rt.settings.network,
        version: env!("CARGO_PKG_VERSION").to_string(),
        chain,
        wallet,
        lightning,
        relays,
        identity,
        keychain_ok: true,
        seed_backed_up: rt.settings.seed_backed_up,
        sell_blockers: blockers,
        // A purchase whose invoice ran out unpaid is still watched, but it
        // is not something the user is waiting on.
        active_purchases: purchases.iter().filter(|s| !s.dismissed && !s.invoice_lapsed(SystemClock.now())).count(),
        active_sales: sales.len(),
        needs_attention,
    }
}

#[tauri::command]
pub async fn get_status(state: State<'_, AppState>) -> CmdResult<AppStatus> {
    let rt = state.runtime().await?;
    if let Some((at, cached)) = state.status_cache.lock().unwrap().clone() {
        if at.elapsed() < Duration::from_secs(4) {
            return Ok(cached);
        }
    }
    let status = compute_status(&rt, &state).await;
    *state.status_cache.lock().unwrap() = Some((Instant::now(), status.clone()));
    Ok(status)
}

#[tauri::command]
pub async fn get_settings(state: State<'_, AppState>) -> CmdResult<SettingsView> {
    // Readable even when the runtime failed to start, so the user can fix things.
    let settings = StoredSettings::load(&state.paths.settings).unwrap_or_default();
    settings_view(&settings, state.secrets.as_ref())
}

#[tauri::command]
pub async fn save_settings(state: State<'_, AppState>, update: SettingsUpdate) -> CmdResult<SettingsView> {
    let previous = StoredSettings::load(&state.paths.settings).unwrap_or_default();
    let candidate = StoredSettings {
        network: update.network,
        evrmore_rpc_url: update.evrmore_rpc_url,
        evrmore_rpc_user: update.evrmore_rpc_user,
        wallet_enabled: update.wallet_enabled,
        lightning_mode: update.lightning_mode,
        managed_bitcoin_chain: update.managed_bitcoin_chain.unwrap_or(previous.managed_bitcoin_chain),
        lnd_rest_url: update.lnd_rest_url,
        lnd_tls_cert_pem: update.lnd_tls_cert_pem,
        lnd_tls_public_ca: update.lnd_tls_public_ca,
        relays: update.relays,
        min_funding_confirmations: update.min_funding_confirmations,
        seed_backed_up: previous.seed_backed_up,
        managed_lnd_seed_backed_up: previous.managed_lnd_seed_backed_up,
    }
    .validated()?;
    if candidate.lightning_mode == LightningMode::Managed {
        state.managed.available(candidate.managed_chain())?;
    }

    // Switching network while money is in flight would strand it.
    {
        let held = state.runtime().await;
        if let Ok(rt) = &held {
            let busy = !rt.store.list_active::<BuyerSwap>().unwrap_or_default().is_empty()
                || !rt.store.list_active::<SellerSwap>().unwrap_or_default().is_empty();
            if busy && candidate.network != previous.network {
                return Err("A purchase or sale is still in progress on the current network. Wait for it to finish before switching networks.".into());
            }
            // A sale's invoice lives on the node that issued it.
            let selling = !rt.store.list_active::<SellerSwap>().unwrap_or_default().is_empty();
            let node_changes = candidate.lightning_mode != previous.lightning_mode
                || (candidate.lightning_mode == LightningMode::Managed && candidate.managed_chain() != previous.managed_chain());
            if selling && node_changes {
                return Err("A sale is still in progress. Wait for it to finish before changing which Lightning node is used.".into());
            }
        }
        // `held` is released here, before the restart below asks for exclusive access.
    }

    match update.evrmore_rpc_password.as_deref() {
        Some("") => state.secrets.delete(secrets::RPC_PASSWORD)?,
        Some(p) if p.len() > 500 => return Err("The RPC password is far longer than expected.".into()),
        Some(p) => state.secrets.set(secrets::RPC_PASSWORD, p)?,
        None => {}
    }
    match update.lnd_macaroon_hex.as_deref().map(str::trim) {
        Some("") => state.secrets.delete(secrets::LND_MACAROON)?,
        Some(m) => {
            // Refuse a macaroon that is not whole, rather than store it and
            // have the node reject it later with a parser error.
            let macaroon = check_macaroon_hex(m).map_err(|e| match e {
                evrlight_core::Error::Config(why) => sentence(&why),
                other => err(other),
            })?;
            state.secrets.set(secrets::LND_MACAROON, &macaroon)?;
        }
        None => {}
    }
    candidate.save(&state.paths.settings)?;
    state.start().await;
    // Surface a failed restart to the person who just pressed Save.
    drop(state.runtime().await?);
    settings_view(&candidate, state.secrets.as_ref())
}

#[tauri::command]
pub async fn refresh_now(state: State<'_, AppState>) -> CmdResult<()> {
    let rt = state.runtime().await?;
    *state.status_cache.lock().unwrap() = None;
    rt.wake.notify_one();
    Ok(())
}

// -------------------------------------------------------------- profiles ---

/// Which copy of the application this process is (see `profile.rs`).
pub struct CurrentProfile(pub Option<String>);

#[derive(Serialize)]
pub struct ProfileInfo {
    /// `None` for the main copy.
    name: Option<String>,
    /// Whether this build can start another copy itself.
    can_open: bool,
    why_not: Option<&'static str>,
}

/// A development build loads its interface from the development server and
/// is rebuilt in place, so another copy has to be a separate file.
const DEV_BUILD_PROFILES: &str = "This is a development build. Start another copy with tools\\run-profile.cmd <name> instead.";

#[tauri::command]
pub fn profile_info(current: State<'_, CurrentProfile>) -> ProfileInfo {
    let dev = cfg!(debug_assertions);
    ProfileInfo { name: current.0.clone(), can_open: !dev, why_not: dev.then_some(DEV_BUILD_PROFILES) }
}

/// Start another, completely separate copy of this application under a
/// profile name. The only program this can start is this one, and the only
/// thing it is told is the validated name.
#[tauri::command]
pub fn open_profile(current: State<'_, CurrentProfile>, name: String) -> CmdResult<()> {
    if name.len() > 64 {
        return Err("That is not a profile name.".into());
    }
    let name = crate::profile::parse(Some(&name))?.ok_or("Enter a name for the copy, for example buyer.")?;
    if current.0.as_deref() == Some(name.as_str()) {
        return Err("This window is that copy.".into());
    }
    if cfg!(debug_assertions) {
        return Err(DEV_BUILD_PROFILES.into());
    }
    let program = std::env::current_exe().map_err(|_| "The application could not find its own program file.".to_string())?;
    std::process::Command::new(program)
        .arg(crate::profile::ARG)
        .arg(&name)
        // The argument decides; a variable inherited from this copy must not.
        .env_remove(crate::profile::ENV)
        .spawn()
        .map_err(|e| format!("The other copy could not be started: {e}."))?;
    Ok(())
}

// ---------------------------------------------------------------- buying ---

#[tauri::command]
pub async fn list_offers(state: State<'_, AppState>) -> CmdResult<Vec<MarketOffer>> {
    Ok(state.runtime().await?.market.offers())
}

/// Find the offer the user is looking at, refusing if it changed underneath them.
fn takeable_offer(rt: &Runtime, publisher: &str, offer_id: &str) -> CmdResult<MarketOffer> {
    let offer = rt
        .market
        .offer_by_publisher(publisher)
        .filter(|o| o.event.offer.offer_id == offer_id)
        .ok_or("This listing has changed or disappeared. Go back and open it again.")?;
    if offer.mine {
        return Err("This is your own listing.".into());
    }
    match offer.availability {
        Availability::Open | Availability::Stale => Ok(offer),
        Availability::Taken => Err("Another buyer is taking this offer right now. It may reopen shortly.".into()),
        Availability::Sold => Err("This offer has been sold. If the seller has more, it will be listed again.".into()),
        Availability::Withdrawn => Err("The seller has withdrawn this listing.".into()),
        Availability::Expired => Err("This listing has expired.".into()),
    }
}

#[tauri::command]
pub async fn quote_offer(state: State<'_, AppState>, publisher: String, offer_id: String, quantity: f64) -> CmdResult<Quote> {
    let rt = state.runtime().await?;
    let market_offer = takeable_offer(&rt, &publisher, &offer_id)?;
    let offer = &market_offer.event.offer;
    // Divisibility comes from the chain when it is reachable; the purchase
    // itself re-checks it and will not start without it.
    let units = match tokio::time::timeout(CHECK_TIMEOUT, rt.chain.asset_info(&offer.asset_name)).await {
        Ok(Ok(Some(info))) => Some(info.units),
        Ok(Ok(None)) => return Err(format!("Asset {} does not exist on this network.", offer.asset_name)),
        _ => None,
    };
    let asset_amount = offer.check_quantity(quantity, units).map_err(err)?;
    let price = offer.price(quantity).map_err(err)?;
    let fee_rate = match tokio::time::timeout(CHECK_TIMEOUT, rt.chain.fee_rate()).await {
        Ok(Ok(rate)) => rate,
        _ => FALLBACK_FEE_RATE,
    };
    Ok(Quote {
        price,
        asset_amount,
        evr_bundle: offer.evr_bundle_base_units().map_err(err)?,
        claim_fee_estimate: htlc_spend_size(&offer.asset_name, AddressKind::P2pkh) as u64 * fee_rate,
    })
}

#[tauri::command]
pub async fn check_address(state: State<'_, AppState>, address: String) -> CmdResult<String> {
    let rt = state.runtime().await?;
    if address.len() > 100 {
        return Err("That is not an Evrmore address.".into());
    }
    Address::parse(&address, rt.settings.network).map(|a| a.to_string()).map_err(err)
}

#[tauri::command]
pub async fn start_purchase(
    state: State<'_, AppState>,
    publisher: String,
    offer_id: String,
    quantity: f64,
    destination: String,
) -> CmdResult<BuyerSwap> {
    let rt = state.runtime().await?;
    let offer = takeable_offer(&rt, &publisher, &offer_id)?;
    let swap = rt.buyer.start_purchase(offer.event.offer, &publisher, quantity, destination.trim()).await.map_err(err)?;
    state.changed("swaps");
    Ok(swap)
}

#[tauri::command]
pub async fn list_purchases(state: State<'_, AppState>) -> CmdResult<Vec<BuyerSwap>> {
    state.runtime().await?.store.list().map_err(err)
}

async fn height(rt: &Runtime) -> Option<u32> {
    tokio::time::timeout(Duration::from_secs(4), rt.chain.block_height()).await.ok()?.ok()
}

#[tauri::command]
pub async fn get_purchase(state: State<'_, AppState>, id: String) -> CmdResult<PurchaseDetail> {
    let rt = state.runtime().await?;
    let swap: BuyerSwap = rt.store.load(&id).map_err(err)?.ok_or("That purchase was not found.")?;
    let history = rt.store.history(&id).map_err(err)?;
    let chain_height = if swap.state.is_terminal() { None } else { height(&rt).await };
    Ok(PurchaseDetail { swap, history, chain_height })
}

#[tauri::command]
pub async fn dismiss_purchase(state: State<'_, AppState>, id: String) -> CmdResult<()> {
    let rt = state.runtime().await?;
    rt.buyer.dismiss(&id).await.map_err(err)?;
    state.changed("swaps");
    Ok(())
}

// --------------------------------------------------------------- selling ---

fn seller(rt: &Runtime) -> CmdResult<&Arc<evrlight_core::seller::SellerEngine>> {
    rt.seller.as_ref().ok_or_else(|| "Selling is not set up yet. Connect your Evrmore wallet and Lightning node in Settings.".to_string())
}

#[tauri::command]
pub async fn wallet_assets(state: State<'_, AppState>) -> CmdResult<WalletAssets> {
    let rt = state.runtime().await?;
    let wallet = rt.wallet.as_ref().ok_or("No Evrmore wallet is connected.")?;
    let evr_balance = timed("The Evrmore wallet", wallet.evr_balance()).await?;
    let assets = timed("The Evrmore wallet", wallet.asset_balances()).await?;
    Ok(WalletAssets { evr_balance, assets: assets.into_iter().map(|(name, amount)| AssetHolding { name, amount }).collect() })
}

fn new_listing(state: &AppState, input: NewListingInput) -> CmdResult<NewListing> {
    let identity = runtime::load_identity(state.secrets.as_ref())?
        .ok_or("Create a Nostr identity in Settings first. It is what buyers see as the seller.")?;
    if input.valid_for_secs.is_some_and(|s| !(600..=90 * 86_400).contains(&s)) {
        return Err("A listing can be valid for between 10 minutes and 90 days.".into());
    }
    Ok(NewListing {
        asset_name: input.asset_name.trim().to_string(),
        min_quantity: input.min_quantity,
        max_quantity: input.max_quantity,
        sats_per_unit: input.sats_per_unit,
        evr_bundle_amount: input.evr_bundle_amount,
        evr_bundle_price_sats: input.evr_bundle_price_sats,
        reference_page_compatible: input.reference_page_compatible,
        valid_for_secs: input.valid_for_secs,
        seller_pubkey: identity.public_key(),
        announce: input.announce,
    })
}

/// The exact words of the public note a listing would be announced with,
/// so the seller can read them before anything is published.
#[tauri::command]
pub async fn preview_listing_announcement(state: State<'_, AppState>, listing: NewListingInput) -> CmdResult<String> {
    let rt = state.runtime().await?;
    let new = new_listing(&state, listing)?;
    evrlight_core::evr::asset::validate_asset_name(&new.asset_name).map_err(err)?;
    let sensible = |x: f64| x.is_finite() && x > 0.0;
    if !(sensible(new.min_quantity) && sensible(new.max_quantity) && sensible(new.sats_per_unit)) {
        return Err("Enter the quantities and the price first.".into());
    }
    let link = rt
        .market
        .identity_pubkey()
        .and_then(|pubkey| evrlight_core::nostr::events::buy_link(rt.settings.network, &new.asset_name, &pubkey));
    Ok(evrlight_core::nostr::events::announcement_text(
        rt.settings.network,
        &new.asset_name,
        new.min_quantity,
        new.max_quantity,
        new.sats_per_unit,
        link.as_deref(),
    ))
}

#[tauri::command]
pub async fn preflight_listing(state: State<'_, AppState>, listing: NewListingInput) -> CmdResult<ListingPreflight> {
    let rt = state.runtime().await?;
    let new = new_listing(&state, listing)?;
    seller(&rt)?.preflight(&new).await.map_err(err)
}

#[tauri::command]
pub async fn create_listing(state: State<'_, AppState>, listing: NewListingInput) -> CmdResult<Listing> {
    let rt = state.runtime().await?;
    let new = new_listing(&state, listing)?;
    let created = seller(&rt)?.create_listing(new).await.map_err(err)?;
    state.changed("swaps");
    Ok(created)
}

#[tauri::command]
pub async fn cancel_listing(state: State<'_, AppState>, id: String) -> CmdResult<Listing> {
    let rt = state.runtime().await?;
    let listing = seller(&rt)?.cancel_listing(&id).await.map_err(err)?;
    state.changed("swaps");
    Ok(listing)
}

#[tauri::command]
pub async fn list_listings(state: State<'_, AppState>) -> CmdResult<Vec<Listing>> {
    state.runtime().await?.store.list().map_err(err)
}

/// What each live listing could sell right now, and what holds it back.
#[tauri::command]
pub async fn selling_capacity(state: State<'_, AppState>) -> CmdResult<SellingCapacity> {
    let rt = state.runtime().await?;
    seller(&rt)?.selling_capacity().await.map_err(err)
}

#[tauri::command]
pub async fn list_sales(state: State<'_, AppState>) -> CmdResult<Vec<SellerSwap>> {
    state.runtime().await?.store.list().map_err(err)
}

#[tauri::command]
pub async fn get_sale(state: State<'_, AppState>, id: String) -> CmdResult<SaleDetail> {
    let rt = state.runtime().await?;
    let swap: SellerSwap = rt.store.load(&id).map_err(err)?.ok_or("That sale was not found.")?;
    let history = rt.store.history(&id).map_err(err)?;
    let chain_height = if swap.state.is_terminal() { None } else { height(&rt).await };
    Ok(SaleDetail { swap, history, chain_height })
}

// ----------------------------------------------------- price suggestions ---

#[derive(Serialize)]
pub struct PriceSuggestions {
    /// What this application is broadcasting: at most one per asset.
    pub mine: Vec<PriceSuggestion>,
    /// How many it will keep going at once.
    pub max_own: usize,
    /// Suggestions seen on the relays and still being refreshed, this
    /// application's own included. Unvetted wishes; none is an offer.
    pub all: Vec<MarketSuggestion>,
}

#[tauri::command]
pub async fn list_price_suggestions(state: State<'_, AppState>) -> CmdResult<PriceSuggestions> {
    let rt = state.runtime().await?;
    Ok(PriceSuggestions {
        mine: rt.market.my_suggestions(),
        max_own: evrlight_core::nostr::market::MAX_OWN_SUGGESTIONS,
        all: rt.market.suggestions(),
    })
}

/// The suggestion a buyer's form describes, or why it cannot be broadcast.
fn price_suggestion(asset: &str, sats_per_unit: f64, quantity: f64) -> CmdResult<PriceSuggestion> {
    let asset = asset.trim();
    // This application only buys assets, so it does not ask for plain EVR.
    evrlight_core::evr::asset::validate_asset_name(asset).map_err(err)?;
    if !(sats_per_unit.is_finite() && sats_per_unit > 0.0) {
        return Err("Enter a price above zero, in sats.".into());
    }
    // No listing can sell less than one whole unit.
    if !(quantity.is_finite() && quantity >= 1.0) {
        return Err("Enter a quantity of at least 1.".into());
    }
    let suggestion = PriceSuggestion { coin: asset.to_string(), exchange_rate: 1e8 / sats_per_unit, qty: quantity };
    suggestion.check().map_err(|_| "That price or quantity is outside what the network allows.".to_string())?;
    Ok(suggestion)
}

/// Publishes a public note to the relays, replacing an earlier one for the
/// same asset. Moves nothing and commits to nothing. Resolves to the number
/// of relays that accepted it.
#[tauri::command]
pub async fn publish_price_suggestion(state: State<'_, AppState>, asset: String, sats_per_unit: f64, quantity: f64) -> CmdResult<usize> {
    let rt = state.runtime().await?;
    let suggestion = price_suggestion(&asset, sats_per_unit, quantity)?;
    let accepted = rt.market.publish_suggestion(suggestion).await.map_err(err)?;
    state.changed("market");
    Ok(accepted)
}

#[tauri::command]
pub async fn clear_price_suggestion(state: State<'_, AppState>, asset: String) -> CmdResult<()> {
    let rt = state.runtime().await?;
    if asset.len() > 64 {
        return Err("That is not an asset name.".into());
    }
    rt.market.clear_suggestion(asset.trim()).await.map_err(err)?;
    state.changed("market");
    Ok(())
}

// -------------------------------------------------------------- identity ---

#[tauri::command]
pub async fn get_identity(state: State<'_, AppState>) -> CmdResult<Option<Identity>> {
    Ok(runtime::load_identity(state.secrets.as_ref())?.map(|s| identity_view(&s)))
}

async fn install_identity(state: &AppState, signer: LocalSigner) -> CmdResult<Identity> {
    if runtime::load_identity(state.secrets.as_ref())?.is_some() {
        return Err("An identity is already set up. Remove it first if you want to replace it.".into());
    }
    state.secrets.set(secrets::NOSTR_IDENTITY, &signer.secret_hex())?;
    let view = identity_view(&signer);
    if let Ok(rt) = state.runtime().await {
        rt.market.set_identity(Some(Arc::new(signer)));
    }
    state.changed("status");
    Ok(view)
}

#[tauri::command]
pub async fn create_identity(state: State<'_, AppState>) -> CmdResult<Identity> {
    install_identity(&state, LocalSigner::generate()).await
}

#[tauri::command]
pub async fn import_identity(state: State<'_, AppState>, secret: String) -> CmdResult<Identity> {
    if secret.len() > 200 {
        return Err("That is not a Nostr private key.".into());
    }
    let signer = LocalSigner::parse(&secret).map_err(err)?;
    install_identity(&state, signer).await
}

/// The identity's private key as `nsec1...`, so that its owner can back it
/// up or use the identity in other Nostr software. The UI calls this only
/// after an explicit confirmation. The key signs the seller profile and the
/// endorsement of listings; it cannot move funds.
#[tauri::command]
pub async fn reveal_identity_secret(state: State<'_, AppState>) -> CmdResult<String> {
    let signer = runtime::load_identity(state.secrets.as_ref())?.ok_or("No identity is set up.")?;
    Ok(signer.nsec())
}

#[tauri::command]
pub async fn remove_identity(state: State<'_, AppState>) -> CmdResult<()> {
    if let Ok(rt) = state.runtime().await {
        if !rt.store.list_active::<Listing>().unwrap_or_default().is_empty() {
            return Err("Withdraw your active listings before removing the identity they are published under.".into());
        }
        rt.market.set_identity(None);
    }
    state.secrets.delete(secrets::NOSTR_IDENTITY)?;
    state.changed("status");
    Ok(())
}

/// The identity's own profile as last seen on the relays, to start the
/// profile form from. `None` if there is no identity or no profile yet.
#[tauri::command]
pub async fn get_own_profile(state: State<'_, AppState>) -> CmdResult<Option<evrlight_core::nostr::Profile>> {
    Ok(state.runtime().await?.market.own_profile())
}

#[tauri::command]
pub async fn publish_profile(state: State<'_, AppState>, name: String, about: String) -> CmdResult<()> {
    let rt = state.runtime().await?;
    let name = name.trim();
    let about = about.trim();
    if name.is_empty() || name.chars().count() > 60 || about.chars().count() > 400 {
        return Err("Enter a name of up to 60 characters and a description of up to 400.".into());
    }
    rt.market.publish_profile(name, about).await.map_err(err)
}

// ------------------------------------------------- built-in Lightning node ---

async fn managed_status(state: &AppState) -> ManagedLndStatus {
    let settings = StoredSettings::load(&state.paths.settings).unwrap_or_default();
    let network = settings.managed_chain();
    let managed = &state.managed;
    let selected = settings.lightning_mode == LightningMode::Managed;
    let unavailable_reason = managed.available(network).err();
    let available = unavailable_reason.is_none();
    let installed = managed.installed();
    let wallet_exists = managed.wallet_exists(network);
    let release = Managed::release().ok();

    let mut info = None;
    let mut stage = if !available {
        "unavailable"
    } else if !selected {
        "not_selected"
    } else if !installed {
        "not_installed"
    } else if !wallet_exists {
        "no_wallet"
    } else {
        "starting"
    };
    if stage == "starting" {
        match managed.wallet_state().await {
            Some(WalletState::Locked) => stage = "unlocking",
            Some(WalletState::Unlocked | WalletState::Active) => {
                if let Ok(rt) = state.runtime().await {
                    if let (LightningMode::Managed, Some(node)) = (rt.settings.lightning_mode, &rt.lightning) {
                        info = timed("The Lightning node", node.info()).await.ok();
                    }
                }
                stage = match &info {
                    Some(i) if i.synced_to_chain => "ready",
                    Some(_) => "syncing",
                    None => "starting",
                };
            }
            _ => {}
        }
    }
    ManagedLndStatus {
        selected,
        available,
        unavailable_reason,
        bitcoin_chain: network,
        lnd_version: release.map(|r| r.version.to_string()).unwrap_or_default(),
        download_url: release.map(|r| r.url()).unwrap_or_default(),
        installed,
        wallet_exists,
        stage,
        error: managed.last_error().filter(|_| selected).map(|e| sentence(&e)),
        block_height: info.as_ref().map(|i| i.block_height),
        best_header_timestamp: info.as_ref().map(|i| i.best_header_timestamp).filter(|t| *t > 0),
        pubkey: info.as_ref().map(|i| i.pubkey.clone()),
        seed_backed_up: settings.managed_lnd_seed_backed_up,
        data_dir: managed.data_dir(network).display().to_string(),
        channel_backup_file: managed.channel_backup_path(network).map(|p| p.display().to_string()).unwrap_or_default(),
    }
}

/// The saved settings, provided they select the built-in node. Nothing is
/// downloaded or started for a user who has not chosen it.
fn managed_selected(state: &AppState) -> CmdResult<StoredSettings> {
    let settings = StoredSettings::load(&state.paths.settings)?;
    if settings.lightning_mode != LightningMode::Managed {
        return Err("Choose the built-in Lightning node in Settings and save first.".into());
    }
    state.managed.available(settings.managed_chain())?;
    Ok(settings)
}

#[tauri::command]
pub async fn managed_lnd_status(state: State<'_, AppState>) -> CmdResult<ManagedLndStatus> {
    Ok(managed_status(&state).await)
}

/// Download the pinned LND release and check it. Starts nothing.
#[tauri::command]
pub async fn managed_lnd_install(state: State<'_, AppState>) -> CmdResult<ManagedLndStatus> {
    managed_selected(&state)?;
    state.managed.install().await.map_err(|e| sentence(&e))?;
    state.changed("status");
    Ok(managed_status(&state).await)
}

/// Create the node's wallet. Returns its 24-word seed for the user to write down.
#[tauri::command]
pub async fn managed_lnd_create_wallet(state: State<'_, AppState>) -> CmdResult<Vec<String>> {
    let settings = managed_selected(&state)?;
    let words = state.managed.create_wallet(settings.managed_chain(), state.secrets.as_ref()).await.map_err(|e| sentence(&e))?;
    // A new wallet's seed has not been written down, whatever was true of an earlier one.
    let mut settings = settings;
    if settings.managed_lnd_seed_backed_up {
        settings.managed_lnd_seed_backed_up = false;
        settings.save(&state.paths.settings)?;
    }
    state.changed("status");
    Ok(words)
}

#[tauri::command]
pub async fn managed_lnd_reveal_seed(state: State<'_, AppState>) -> CmdResult<Vec<String>> {
    let settings = StoredSettings::load(&state.paths.settings)?;
    state.managed.stored_seed(settings.managed_chain(), state.secrets.as_ref())
}

#[tauri::command]
pub async fn managed_lnd_confirm_seed_backed_up(state: State<'_, AppState>) -> CmdResult<()> {
    let mut settings = StoredSettings::load(&state.paths.settings)?;
    if !state.managed.wallet_exists(settings.managed_chain()) {
        return Err("This Lightning node has no wallet yet.".into());
    }
    settings.managed_lnd_seed_backed_up = true;
    settings.save(&state.paths.settings)?;
    state.changed("status");
    Ok(())
}

/// The built-in node's on-chain wallet, funding address and channels.
#[tauri::command]
pub async fn managed_lnd_wallet(state: State<'_, AppState>) -> CmdResult<WalletView> {
    let settings = managed_selected(&state)?;
    state.managed.wallet(settings.managed_chain()).await.map_err(|e| sentence(&e))
}

/// The on-chain transactions of the built-in node's wallet. Read-only.
#[tauri::command]
pub async fn managed_lnd_transactions(state: State<'_, AppState>) -> CmdResult<Vec<lnd_managed::WalletTx>> {
    let settings = managed_selected(&state)?;
    state.managed.transactions(settings.managed_chain()).await.map_err(|e| sentence(&e))
}

/// Nodes the built-in node has heard of and could connect to. Not vetted.
#[tauri::command]
pub async fn managed_lnd_suggest_peers(state: State<'_, AppState>) -> CmdResult<Vec<PeerSuggestion>> {
    let settings = managed_selected(&state)?;
    state.managed.suggest_peers(settings.managed_chain(), SystemClock.now()).await.map_err(|e| sentence(&e))
}

/// Connect the built-in node outwards to `pubkey@host:port`. Moves no funds.
#[tauri::command]
pub async fn managed_lnd_connect_peer(state: State<'_, AppState>, peer: String) -> CmdResult<()> {
    let settings = managed_selected(&state)?;
    if peer.len() > 400 {
        return Err("That is not a Lightning node address.".into());
    }
    state.managed.connect_peer(settings.managed_chain(), &peer).await.map_err(|e| sentence(&e))
}

/// Open a channel from the built-in node's wallet. **Moves funds**:
/// `local_sats` go into the channel and `push_sats` of them are given to the peer.
#[tauri::command]
pub async fn managed_lnd_open_channel(state: State<'_, AppState>, peer: String, local_sats: u64, push_sats: u64) -> CmdResult<String> {
    let settings = managed_selected(&state)?;
    if peer.len() > 400 {
        return Err("That is not a Lightning node address.".into());
    }
    let point = state.managed.open_channel(settings.managed_chain(), &peer, local_sats, push_sats).await.map_err(|e| sentence(&e))?;
    state.changed("status");
    Ok(point)
}

/// Whether, and how, a purchase could be paid from the built-in node.
#[derive(Serialize)]
pub struct PurchasePayment {
    /// The built-in node is the selected Lightning node of this copy.
    available: bool,
    can_pay: bool,
    /// Why not, when `available` but not `can_pay`.
    reason: Option<String>,
    can_send_sats: Option<u64>,
    amount_sats: u64,
    /// The most that would be spent on routing fees.
    fee_limit_sats: u64,
    /// A payment this node already made for this purchase.
    payment: Option<PaymentInfo>,
    /// The Lightning node the invoice pays, once the invoice has arrived.
    payee_pubkey: Option<String>,
    /// What this node's map of the network says about reaching it. Only
    /// looked up while the purchase could be paid from here. Advisory: it
    /// never enables or disables paying.
    route: Option<lnd_managed::RouteCheck>,
}

/// The invoice of a purchase, if it is one the built-in node may still pay.
fn payable_invoice(swap: &BuyerSwap, now: u64) -> Result<&evrlight_core::ln::invoice::InvoiceSummary, String> {
    let invoice = swap.invoice.as_ref().ok_or("The seller's invoice has not arrived yet.")?;
    if swap.state != evrlight_core::buyer::BuyerState::WaitingForPayment || swap.funding.is_some() {
        return Err("This purchase is past the point of paying.".into());
    }
    // The buyer engine checked these when the invoice arrived; they are
    // checked again here because this is where money leaves.
    if invoice.amount_sats != swap.price.total_sats || !invoice.payment_hash.eq_ignore_ascii_case(&hex::encode(swap.htlc.payment_hash)) {
        return Err("The stored invoice does not match this purchase. It will not be paid.".into());
    }
    if now + 15 >= invoice.expires_at {
        return Err("The invoice has expired, or is about to. Go back to the listing and ask for a new one.".into());
    }
    Ok(invoice)
}

#[tauri::command]
pub async fn managed_lnd_purchase_payment(state: State<'_, AppState>, id: String) -> CmdResult<PurchasePayment> {
    let rt = state.runtime().await?;
    let swap: BuyerSwap = rt.store.load(&id).map_err(err)?.ok_or("That purchase was not found.")?;
    let amount_sats = swap.price.total_sats;
    let fee_limit_sats = lnd_managed::fee_limit_for(amount_sats);
    let payee_pubkey = swap.invoice.as_ref().map(|i| i.payee_pubkey.clone());
    let mut view = PurchasePayment {
        available: false,
        can_pay: false,
        reason: None,
        can_send_sats: None,
        amount_sats,
        fee_limit_sats,
        payment: None,
        payee_pubkey,
        route: None,
    };
    let Ok(settings) = managed_selected(&state) else { return Ok(view) };
    let chain = settings.managed_chain();
    view.available = true;
    let hash = hex::encode(swap.htlc.payment_hash);
    match state.managed.payment(chain, &hash).await {
        Ok(payment) => view.payment = payment,
        Err(e) => {
            view.reason = Some(sentence(&e));
            return Ok(view);
        }
    }
    view.can_send_sats = state.managed.can_send_sats(chain).await.ok();
    let already = view.payment.as_ref().is_some_and(|p| p.state != PaymentState::Failed);
    view.reason = if already {
        None
    } else if let Err(why) = payable_invoice(&swap, SystemClock.now()) {
        Some(why)
    } else if view.can_send_sats.is_some_and(|s| s < amount_sats + fee_limit_sats) {
        Some(format!(
            "This node's channels can send {} sats; this purchase needs {} plus up to {} in fees. Coins in the node's on-chain wallet do not count until they are in an open channel.",
            view.can_send_sats.unwrap_or(0),
            amount_sats,
            fee_limit_sats
        ))
    } else {
        None
    };
    view.can_pay = !already && view.reason.is_none();
    if view.can_pay {
        if let Some(payee) = &view.payee_pubkey {
            view.route = state.managed.route(chain, payee, amount_sats).await.ok();
        }
    }
    Ok(view)
}

/// **Moves funds.** Pay the invoice of one open purchase from the built-in
/// Lightning node. The invoice is the one stored with the purchase; nothing
/// supplied by the webview is paid.
#[tauri::command]
pub async fn managed_lnd_pay_purchase(state: State<'_, AppState>, id: String) -> CmdResult<PaymentInfo> {
    let settings = managed_selected(&state)?;
    let chain = settings.managed_chain();
    let rt = state.runtime().await?;
    let swap: BuyerSwap = rt.store.load(&id).map_err(err)?.ok_or("That purchase was not found.")?;
    let now = SystemClock.now();
    let hash = hex::encode(swap.htlc.payment_hash);
    // Pressing the button twice must not pay twice.
    if let Some(existing) = state.managed.payment(chain, &hash).await.map_err(|e| sentence(&e))? {
        if existing.state != PaymentState::Failed {
            return Ok(existing);
        }
    }
    let invoice = payable_invoice(&swap, now)?;
    let payment = state.managed.pay(chain, &invoice.bolt11, invoice.amount_sats).await.map_err(|e| sentence(&e))?;
    let note = match (&payment.state, &payment.failure) {
        (PaymentState::Failed, why) => format!(
            "Paying from this application's Lightning node failed: {}. Nothing was spent.",
            why.as_deref().unwrap_or("no reason was given")
        ),
        _ => format!(
            "Paid {} sats from this application's Lightning node. The seller's node holds the payment until the asset has been claimed.",
            invoice.amount_sats
        ),
    };
    let _ = rt.store.append_history(&id, now, &note);
    state.changed("swaps");
    Ok(payment)
}

// ------------------------------------------------- room to receive again ---

/// What paying an invoice out of the built-in node would involve.
///
/// A seller can only be paid while the far side of a channel has room to pay
/// them. Every sale uses some of that room up and turns it into room to send,
/// so a seller who sells and never spends eventually cannot sell at all.
/// Paying an invoice out puts it back.
#[derive(Serialize)]
pub struct Payout {
    /// The built-in node is this copy's selected Lightning node. With the
    /// seller's own node this application cannot pay anything: the macaroon
    /// it asks for is deliberately unable to spend.
    available: bool,
    can_pay: bool,
    /// Why not, when it cannot be paid.
    reason: Option<String>,
    amount_sats: u64,
    /// The most that would be spent on routing fees, on top of the amount.
    fee_limit_sats: u64,
    can_send_sats: Option<u64>,
    payee_pubkey: Option<String>,
    description: Option<String>,
    expires_at: Option<u64>,
    /// What this node's map of the network says about reaching the payee.
    /// Advisory: it never enables or disables paying.
    route: Option<lnd_managed::RouteCheck>,
}

#[tauri::command]
pub async fn managed_lnd_check_payout(state: State<'_, AppState>, bolt11: String) -> CmdResult<Payout> {
    let mut view = Payout {
        available: false,
        can_pay: false,
        reason: None,
        amount_sats: 0,
        fee_limit_sats: 0,
        can_send_sats: None,
        payee_pubkey: None,
        description: None,
        expires_at: None,
        route: None,
    };
    let settings = match managed_selected(&state) {
        Ok(s) => s,
        Err(e) => {
            view.reason = Some(e);
            return Ok(view);
        }
    };
    view.available = true;
    let chain = settings.managed_chain();
    let invoice = match invoice::read_payable_invoice(&bolt11, settings.network, SystemClock.now()) {
        Ok(i) => i,
        Err(e) => {
            view.reason = Some(sentence(&e.to_string()));
            return Ok(view);
        }
    };
    view.amount_sats = invoice.amount_sats;
    view.fee_limit_sats = lnd_managed::fee_limit_for(invoice.amount_sats);
    view.payee_pubkey = Some(invoice.payee_pubkey.clone());
    view.description = Some(invoice.description.clone());
    view.expires_at = Some(invoice.expires_at);
    view.can_send_sats = state.managed.can_send_sats(chain).await.ok();
    view.reason = match view.can_send_sats {
        Some(s) if s < invoice.amount_sats + view.fee_limit_sats => Some(format!(
            "This node's channels can send {s} sats; this invoice needs {} plus up to {} in fees. Coins in the node's on-chain wallet do not count until they are in an open channel.",
            invoice.amount_sats, view.fee_limit_sats
        )),
        _ => None,
    };
    view.can_pay = view.reason.is_none();
    if view.can_pay {
        view.route = state.managed.route(chain, &invoice.payee_pubkey, invoice.amount_sats).await.ok();
    }
    Ok(view)
}

/// **Moves funds.** Pay an invoice out of the built-in Lightning node, which
/// is how room to send becomes room to receive again.
///
/// `amount_sats` is what the person was shown. The invoice is read again here
/// and refused if it asks for anything else, so that what was agreed to and
/// what is paid cannot differ. Which channel the payment leaves by is LND's
/// choice, so the room it frees up is not necessarily in the channel the
/// seller had in mind.
#[tauri::command]
pub async fn managed_lnd_pay_out(state: State<'_, AppState>, bolt11: String, amount_sats: u64) -> CmdResult<PaymentInfo> {
    let settings = managed_selected(&state)?;
    let chain = settings.managed_chain();
    let invoice = invoice::read_payable_invoice(&bolt11, settings.network, SystemClock.now()).map_err(|e| sentence(&e.to_string()))?;
    if invoice.amount_sats != amount_sats {
        return Err(format!(
            "This invoice asks for {} sats, not the {amount_sats} that was shown. Nothing was paid.",
            invoice.amount_sats
        ));
    }
    // Pressing the button twice must not pay twice.
    if let Some(existing) = state.managed.payment(chain, &invoice.payment_hash).await.map_err(|e| sentence(&e))? {
        if existing.state != PaymentState::Failed {
            return Ok(existing);
        }
    }
    state.managed.pay(chain, &invoice.bolt11, invoice.amount_sats).await
}

// ---------------------------------------------------------------- backup ---

#[tauri::command]
pub async fn reveal_seed(state: State<'_, AppState>) -> CmdResult<String> {
    Ok(runtime::load_or_create_seed(state.secrets.as_ref())?.to_hex())
}

#[tauri::command]
pub async fn confirm_seed_backed_up(state: State<'_, AppState>) -> CmdResult<()> {
    let mut settings = StoredSettings::load(&state.paths.settings)?;
    settings.seed_backed_up = true;
    settings.save(&state.paths.settings)?;
    state.start().await;
    Ok(())
}

#[tauri::command]
pub async fn restore_seed(state: State<'_, AppState>, seed_hex: String) -> CmdResult<()> {
    let seed = Seed::from_hex(&seed_hex).map_err(err)?;
    {
        let held = state.runtime().await;
        if let Ok(rt) = &held {
            let busy = !rt.store.list_active::<BuyerSwap>().unwrap_or_default().is_empty()
                || !rt.store.list_active::<SellerSwap>().unwrap_or_default().is_empty()
                || !rt.store.list_active::<Listing>().unwrap_or_default().is_empty();
            // Replacing the seed under an in-flight swap would lose the keys that finish it,
            // unless the new seed is in fact the one those swaps were made with.
            if busy && rt.seed.to_hex() != seed.to_hex() {
                return Err("A purchase, sale or listing is still active under the current seed. Let it finish (or withdraw the listing) before replacing the seed.".into());
            }
        }
    }
    state.secrets.set(secrets::SEED, &seed.to_hex())?;
    let mut settings = StoredSettings::load(&state.paths.settings).unwrap_or_default();
    settings.seed_backed_up = true;
    settings.save(&state.paths.settings)?;
    state.start().await;
    state.runtime().await.map(drop)
}

#[tauri::command]
pub async fn backup_database(state: State<'_, AppState>) -> CmdResult<BackupInfo> {
    let rt = state.runtime().await?;
    let dir = state.paths.backups();
    std::fs::create_dir_all(&dir).map_err(|e| format!("Could not create the backups folder: {e}"))?;
    let created_at = SystemClock.now();
    let path = dir.join(format!("evrlight-{}-{created_at}.db", rt.settings.network.protocol_name()));
    rt.store.backup_to(&path).map_err(err)?;
    Ok(BackupInfo { path: path.display().to_string(), created_at })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_price_suggestion_is_built_from_what_the_form_holds() {
        let s = price_suggestion(" EVRLIGHT_TEST ", 1000.0, 5.0).unwrap();
        assert_eq!((s.coin.as_str(), s.exchange_rate, s.qty), ("EVRLIGHT_TEST", 100_000.0, 5.0));
        assert_eq!(s.sats_per_unit(), 1000.0);
        // A fraction of a sat per unit is a valid price.
        assert!(price_suggestion("TICKET", 0.25, 1.0).is_ok());
        for (asset, price, quantity) in [
            ("EVR", 1.0, 1.0),
            ("AB", 1.0, 1.0),
            ("$LOCKED", 1.0, 1.0),
            ("<b>", 1.0, 1.0),
            ("TICKET", 0.0, 1.0),
            ("TICKET", -1.0, 1.0),
            ("TICKET", f64::NAN, 1.0),
            ("TICKET", 1e-12, 1.0),
            ("TICKET", 1.0, 0.5),
            ("TICKET", 1.0, f64::INFINITY),
            ("TICKET", 1.0, 3e10),
        ] {
            assert!(price_suggestion(asset, price, quantity).is_err(), "accepted {asset} at {price} x {quantity}");
        }
    }
}
