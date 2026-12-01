//! `evrlight-sellerd`: the EvrLight seller without a desktop.
//!
//! Why it exists: a sale cannot be finished by software that is not running.
//! The desktop application has to be open, on a machine that is awake, from
//! the moment a listing goes up until the last sale is settled or refunded.
//! This runs the same seller engine from a configuration file on a machine
//! that stays on, with no window and nothing to click.
//!
//! What it is **not**: it is not remote-controlled. There is no port and no
//! API; the desktop application cannot drive it. It publishes what the file
//! says, finishes what buyers start, and writes a status file. Changing what
//! it sells means editing the file and restarting it.
//!
//! What it holds: the recovery seed, the Nostr identity key, the Evrmore RPC
//! password and an LND macaroon, all named by the configuration file. A
//! headless machine has no OS credential store, so those are files, and the
//! machine's own security is what protects them. Put only what is being sold
//! in the wallet it uses.

mod config;
mod listings;
mod refunds;
mod status;

use std::sync::Arc;
use std::time::Duration;

use evrlight_core::clock::{Clock, SystemClock};
use evrlight_core::evr::chain::ChainSource;
use evrlight_core::evr::rpc::{EvrmoreRpc, RpcClient, RpcConfig};
use evrlight_core::evr::wallet::{CoreWallet, SellerWallet};
use evrlight_core::keys::Seed;
use evrlight_core::ln::lnd::{LndConfig, LndRest, LndTls};
use evrlight_core::ln::Lightning;
use evrlight_core::nostr::{LocalSigner, Marketplace, NostrSigner, RelayPool};
use evrlight_core::seller::{Listing, SellerConfig, SellerEngine, SellerState, SellerSwap};
use evrlight_core::store::Store;

use crate::config::{Config, WatchConfig};
use crate::listings::{Action, Live};

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// How long to wait before trying again to publish what the file asks for.
/// A node that is not up yet, or a relay that is not reachable, must not stop
/// the daemon: sales already under way still need finishing.
const RECONCILE_RETRY_SECS: u64 = 60;

const USAGE: &str = "\
evrlight-sellerd: the EvrLight seller, headless. Testnet only.

  evrlight-sellerd --config FILE        run until stopped
  evrlight-sellerd --config FILE --check   check the file, the nodes and every
                                           listing, then exit
  evrlight-sellerd --config FILE --status  print the last status it wrote
  evrlight-sellerd --watch-config FILE     send refunds signed elsewhere, as
                                           each one comes due; add --once to
                                           look exactly once, --dry-run to
                                           send nothing
  evrlight-sellerd --version

Stopping it (Ctrl-C, or SIGTERM from a service manager) finishes the pass in
progress and exits. A sale that is still in flight then waits until it runs
again; see docs/SELLERD.md.";

fn main() -> std::process::ExitCode {
    let mut path = None;
    let mut mode = Mode::Run;
    let mut once = false;
    let mut dry_run = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--config" | "-c" => path = args.next(),
            "--watch-config" => {
                mode = Mode::Watch;
                path = args.next();
            }
            "--once" => once = true,
            "--dry-run" => dry_run = true,
            "--check" => mode = Mode::Check,
            "--status" => mode = Mode::Status,
            "--version" | "-V" => {
                println!("evrlight-sellerd {VERSION}");
                return std::process::ExitCode::SUCCESS;
            }
            "--help" | "-h" => {
                println!("{USAGE}");
                return std::process::ExitCode::SUCCESS;
            }
            other => {
                eprintln!("evrlight-sellerd: I do not understand {other}.\n\n{USAGE}");
                return std::process::ExitCode::from(2);
            }
        }
    }
    let Some(path) = path else {
        eprintln!("evrlight-sellerd: --config is needed.\n\n{USAGE}");
        return std::process::ExitCode::from(2);
    };

    // Logs go to standard error, which is where a service manager collects
    // them. They name what happened, never a credential.
    tracing_subscriber::fmt().with_max_level(tracing::Level::INFO).with_writer(std::io::stderr).init();

    match run(std::path::Path::new(&path), mode, once, dry_run) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("evrlight-sellerd: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Run,
    Check,
    Status,
    Watch,
}

fn run(path: &std::path::Path, mode: Mode, once: bool, dry_run: bool) -> Result<(), String> {
    if mode == Mode::Watch {
        let config = WatchConfig::load(path)?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .map_err(|e| format!("could not start the async runtime: {e}"))?;
        return runtime.block_on(async move { watch(&config, once, dry_run).await });
    }
    let config = Config::load(path)?;
    if mode == Mode::Status {
        let text = std::fs::read_to_string(config.status_file())
            .map_err(|e| format!("no status yet ({e}). It is written once the daemon has made a pass."))?;
        println!("{text}");
        return Ok(());
    }
    std::fs::create_dir_all(&config.data_dir).map_err(|e| format!("could not create {}: {e}", config.data_dir.display()))?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("could not start the async runtime: {e}"))?;
    runtime.block_on(async move {
        match mode {
            Mode::Check => check(&config).await,
            _ => serve(&config).await,
        }
    })
}

/// Send refunds that were signed on another machine, as each comes due.
///
/// This holds no keys. All it can do is send transactions that were already
/// signed, that can only pay the seller's own address, and that the chain
/// will not accept before their locktime.
async fn watch(config: &WatchConfig, once: bool, dry_run: bool) -> Result<(), String> {
    let rpc = RpcClient::new(&RpcConfig {
        url: config.evrmore.url.clone(),
        username: config.evrmore.user.clone(),
        password: config.evrmore.password.read("evrmore.password")?,
    })
    .map_err(|e| e.to_string())?
    .for_network(config.network);
    let chain = EvrmoreRpc::new(rpc);
    let mut shutdown = Box::pin(stop_signal());
    tracing::info!(
        "watching {} on {}{}",
        config.refunds_dir.display(),
        config.network.protocol_name(),
        if dry_run { " (dry run: nothing will be sent)" } else { "" }
    );
    loop {
        match refunds::load_all(&config.refunds_dir) {
            Ok((found, problems)) => {
                for problem in &problems {
                    tracing::warn!("{problem}");
                }
                if found.is_empty() {
                    tracing::info!("nothing to watch");
                } else {
                    match refunds::send_due(&chain, config.network, &found, &config.refunds_dir, dry_run).await {
                        Ok(lines) => {
                            for line in lines {
                                tracing::info!("{line}");
                            }
                        }
                        Err(e) => tracing::warn!("{e}"),
                    }
                }
            }
            // A directory that is not there yet is not a failure: the files
            // may be copied in while this runs.
            Err(e) => tracing::warn!("{e}"),
        }
        if once {
            return Ok(());
        }
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(config.interval_secs)) => {}
            _ = &mut shutdown => return Ok(()),
        }
    }
}

/// Everything built and connected, so both modes use exactly the same wiring.
struct Parts {
    seller: Arc<SellerEngine>,
    chain: Arc<EvrmoreRpc>,
    wallet: Arc<CoreWallet>,
    lightning: Arc<LndRest>,
    store: Arc<Store>,
    market: Arc<Marketplace>,
    seller_pubkey: String,
}

fn build(config: &Config) -> Result<Parts, String> {
    let network = config.network;
    let seed = Arc::new(Seed::from_hex(&config.seed.read("seed")?).map_err(|_| "seed: not 64 hexadecimal characters".to_string())?);
    let identity = LocalSigner::parse(&config.nostr_secret.read("nostr_secret")?).map_err(|e| format!("nostr_secret: {e}"))?;
    let seller_pubkey = identity.public_key();

    let store = Arc::new(Store::open(&config.database()).map_err(|e| format!("could not open the database: {e}"))?);
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);

    let rpc = RpcClient::new(&RpcConfig {
        url: config.evrmore.url.clone(),
        username: config.evrmore.user.clone(),
        password: config.evrmore.password.read("evrmore.password")?,
    })
    .map_err(|e| e.to_string())?
    .for_network(network);
    let chain = Arc::new(EvrmoreRpc::new(rpc.clone()));
    let wallet = Arc::new(CoreWallet::new(rpc, network));

    let tls = match (&config.lnd.tls_cert_file, config.lnd.tls_public_ca) {
        (Some(file), _) => LndTls::PinnedPem(
            std::fs::read_to_string(file).map_err(|e| format!("lnd.tls_cert_file: could not read {}: {e}", file.display()))?,
        ),
        (None, true) => LndTls::PublicCa,
        (None, false) => return Err("lnd: give tls_cert_file or set tls_public_ca".into()),
    };
    let lightning = Arc::new(
        LndRest::new(&LndConfig { rest_url: config.lnd.rest_url.clone(), macaroon_hex: config.lnd.macaroon.read("lnd.macaroon")?, tls })
            .map_err(|e| e.to_string())?,
    );

    let pool = RelayPool::new();
    pool.set_relays(&config.relays).map_err(|e| e.to_string())?;
    let market = Marketplace::new(network, pool, store.clone(), seed.clone(), clock.clone());
    market.set_identity(Some(Arc::new(identity)));

    let seller = Arc::new(SellerEngine::new(
        SellerConfig::new(network),
        store.clone(),
        chain.clone(),
        wallet.clone(),
        lightning.clone(),
        market.clone(),
        seed.clone(),
        clock,
    ));
    market.attach_seller(seller.clone());
    Ok(Parts { seller, chain, wallet, lightning, store, market, seller_pubkey })
}

/// Say whether this machine could sell, and what each configured listing
/// would do, without publishing anything.
async fn check(config: &Config) -> Result<(), String> {
    let parts = build(config)?;
    let mut problems = Vec::new();

    println!("network: {}", config.network.protocol_name());
    println!("database: {}", config.database().display());
    println!("seller identity: {}", parts.seller_pubkey);

    match parts.chain.chain_name().await {
        Ok(name) => {
            let height = parts.chain.block_height().await.map_err(|e| e.to_string())?;
            let index = parts.chain.has_address_index().await.unwrap_or(false);
            println!("evrmore: {name} at height {height}, address index {}", if index { "yes" } else { "NO" });
            if !index {
                problems.push(
                    "the Evrmore node has no address index. Start it with -addressindex=1 -assetindex=1 -spentindex=1 -txindex=1".to_string(),
                );
            }
        }
        Err(e) => problems.push(format!("evrmore: {e}")),
    }
    match parts.wallet.evr_balance().await {
        Ok(balance) => println!("wallet: {} EVR", evrlight_core::evr::format_units(balance)),
        Err(e) => problems.push(format!("wallet: {e}")),
    }
    match parts.lightning.info().await {
        Ok(info) => {
            println!("lnd: {} on {} ({}), synced {}", info.alias, info.network, info.version, info.synced_to_chain);
            if !config.network.lnd_network_names().contains(&info.network.as_str()) {
                problems.push(format!("the Lightning node is on \u{201c}{}\u{201d}, not {}", info.network, config.network.protocol_name()));
            }
            if !info.synced_to_chain {
                problems.push("the Lightning node is still catching up with Bitcoin".to_string());
            }
        }
        Err(e) => problems.push(format!("lnd: {e}")),
    }
    match parts.lightning.capacity().await {
        Ok(Some(c)) => println!(
            "lightning capacity: {} sats in one payment, {} over {} channels",
            c.largest_single_sats, c.receivable_sats, c.channels
        ),
        Ok(None) => println!("lightning capacity: not readable with this macaroon (add offchain:read to see it)"),
        Err(e) => problems.push(format!("lnd capacity: {e}")),
    }

    for listing in &config.listings {
        let wanted = listing.to_new_listing(&parts.seller_pubkey);
        match parts.seller.preflight(&wanted).await {
            Ok(pre) => {
                println!(
                    "listing {}: a sale brings {} to {} sats; {} could be sold now",
                    listing.asset, pre.min_price_sats, pre.max_price_sats, pre.sellable_sats
                );
                for warning in pre.warnings {
                    println!("  warning: {warning}");
                }
            }
            Err(e) => problems.push(format!("listing {}: {e}", listing.asset)),
        }
    }

    // Relays are not waited for here: they connect in the background and a
    // relay that is down is not a reason to refuse to start.
    println!("relays: {} configured (not contacted by --check)", config.relays.len());

    if problems.is_empty() {
        println!("\nReady to sell.");
        return Ok(());
    }
    println!();
    for problem in &problems {
        println!("problem: {problem}");
    }
    Err(format!("{} thing(s) would stop it selling", problems.len()))
}

/// Run until stopped.
async fn serve(config: &Config) -> Result<(), String> {
    let lock = Lock::take(&config.lock_file())?;
    let started_at = SystemClock.now();
    let parts = build(config)?;
    let market_task = parts.market.start();

    let tick = Duration::from_secs(config.tick_secs);
    let mut shutdown = Box::pin(stop_signal());
    let mut last_error = None;
    // Publishing what the file asks for is attempted in the loop, not before
    // it: when the Evrmore node is still starting, or a listing's terms are
    // wrong, swaps already in flight still have to be driven.
    let mut published = false;
    let mut retry_at = 0;
    tracing::info!("selling; status in {}", config.status_file().display());
    loop {
        let now = SystemClock.now();
        if !published && now >= retry_at {
            match reconcile(config, &parts).await {
                Ok(()) => published = true,
                Err(e) => {
                    tracing::warn!("listings are not as configured yet: {e} (trying again in {RECONCILE_RETRY_SECS}s)");
                    last_error = Some(e);
                    retry_at = now + RECONCILE_RETRY_SECS;
                }
            }
        }
        parts.seller.tick().await;
        if let Some(dir) = &config.refunds_dir {
            if let Err(e) = export_refunds(dir, &parts).await {
                tracing::warn!("{e}");
                last_error = Some(e);
            }
        }
        let written = snapshot(config, &parts, started_at, last_error.clone()).await.map(|s| status::write(&config.status_file(), &s));
        if let Ok(Err(e)) | Err(e) = written {
            tracing::warn!("{e}");
            last_error = Some(e);
        }
        tokio::select! {
            _ = tokio::time::sleep(tick) => {}
            _ = &mut shutdown => break,
        }
    }

    // Stopping between passes is equivalent to a crash there, which the
    // engine recovers from on its next start. Listings are deliberately left
    // published: the daemon is expected back, and withdrawing them would make
    // a restart look like a new seller to every buyer watching.
    tracing::info!("stopping; listings stay published and unfinished sales resume when it starts again");
    market_task.abort();
    drop(lock);
    Ok(())
}

/// Ctrl-C, or SIGTERM from a service manager.
async fn stop_signal() {
    #[cfg(unix)]
    {
        let mut term = match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!("SIGTERM cannot be watched ({e}); Ctrl-C still works");
                let _ = tokio::signal::ctrl_c().await;
                return;
            }
        };
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

/// Make what is published match the file.
async fn reconcile(config: &Config, parts: &Parts) -> Result<(), String> {
    let live: Vec<Listing> = parts.store.list_active().map_err(|e| e.to_string())?;
    let plan = listings::plan(&config.listings, &live.iter().map(Live::of).collect::<Vec<_>>());
    if plan.is_empty() {
        tracing::info!("{} listing(s) already as configured", live.len());
        return Ok(());
    }
    for action in plan {
        match action {
            Action::Create { config: index } => {
                let wanted = config.listings[index].to_new_listing(&parts.seller_pubkey);
                let created = parts.seller.create_listing(wanted).await.map_err(|e| format!("listing {}: {e}", config.listings[index].asset))?;
                tracing::info!("listing {} published as {}", created.asset_name, created.id);
            }
            Action::Replace { listing_id, config: index } => {
                let asset = &config.listings[index].asset;
                // Withdraw first: two listings for one asset would bid for
                // the same coins. A sale already under way is not abandoned
                // by this; the engine sees it through.
                parts.seller.cancel_listing(&listing_id).await.map_err(|e| format!("listing {asset}: {e}"))?;
                let wanted = config.listings[index].to_new_listing(&parts.seller_pubkey);
                let created = parts.seller.create_listing(wanted).await.map_err(|e| format!("listing {asset}: {e}"))?;
                tracing::info!("listing {asset} republished on the new terms as {} (was {listing_id})", created.id);
            }
            Action::Withdraw { listing_id } => {
                parts.seller.cancel_listing(&listing_id).await.map_err(|e| format!("listing {listing_id}: {e}"))?;
                tracing::info!("listing {listing_id} withdrawn: it is not in the configuration any more");
            }
        }
    }
    Ok(())
}

/// Keep one signed refund on disk for every sale that has a deposit, and
/// take it away once that sale can no longer need it.
///
/// Signed once and then left alone: each call to `standby_refund` takes a
/// fresh address from the wallet, so asking again every pass would churn
/// through the keypool and change the transaction for no reason.
async fn export_refunds(dir: &std::path::Path, parts: &Parts) -> Result<(), String> {
    let sales: Vec<SellerSwap> = parts.store.list().map_err(|e| e.to_string())?;
    for sale in sales {
        let settled = matches!(sale.state, SellerState::Completed | SellerState::Refunded | SellerState::Cancelled);
        if settled {
            // Completed means the buyer claimed, refunded means it is back,
            // cancelled means there was never a deposit. Nothing to reclaim.
            refunds::forget(dir, &sale.id);
            continue;
        }
        if sale.funding.is_none() || refunds::path_for(dir, &sale.id).exists() {
            continue;
        }
        match parts.seller.standby_refund(&sale).await {
            Ok(refund) => {
                let path = refunds::save(dir, &refund)?;
                tracing::info!(
                    "refund for sale {} signed and left in {} (valid from block {})",
                    sale.id,
                    path.display(),
                    refund.broadcast_from_height
                );
            }
            // Worth saying, not worth stopping for: the engine refunds on its
            // own as long as it is running, and this is the copy for when it
            // is not.
            Err(e) => tracing::warn!("no standby refund for sale {}: {e}", sale.id),
        }
    }
    Ok(())
}

async fn snapshot(config: &Config, parts: &Parts, started_at: u64, last_error: Option<String>) -> Result<status::Status, String> {
    // An unreadable capacity is not an error here: it is one of the things
    // the status file is for saying.
    let capacity = parts.lightning.capacity().await.unwrap_or(None);
    let listings: Vec<Listing> = parts.store.list().map_err(|e| e.to_string())?;
    let sales: Vec<SellerSwap> = parts.store.list().map_err(|e| e.to_string())?;
    let in_flight = sales.iter().filter(|s| !s.state.is_terminal()).count();
    let attention = sales.iter().filter_map(|s| s.attention.clone()).collect();
    Ok(status::Status {
        at: SystemClock.now(),
        network: config.network.protocol_name().to_string(),
        version: VERSION.to_string(),
        started_at,
        // Newest first, and only the ones still worth looking at.
        listings: {
            let mut lines: Vec<_> = listings.iter().map(status::ListingLine::of).collect();
            lines.sort_by(|a, b| b.sales_completed.cmp(&a.sales_completed).then_with(|| a.asset.cmp(&b.asset)));
            lines
        },
        sales: {
            let mut lines: Vec<_> = sales.iter().map(status::SaleLine::of).collect();
            lines.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
            lines.truncate(50);
            lines
        },
        capacity,
        in_flight,
        attention,
        last_error,
    })
}

/// A file that says this data directory is in use.
///
/// Two seller engines on one database would each build their own deposit for
/// the same sale. SQLite in WAL mode would let them, so this is what stops
/// it: created exclusively, removed on a clean stop. A crash leaves it
/// behind, and the message says so and names the file to delete.
#[derive(Debug)]
struct Lock(std::path::PathBuf);

impl Lock {
    fn take(path: &std::path::Path) -> Result<Lock, String> {
        match std::fs::OpenOptions::new().write(true).create_new(true).open(path) {
            Ok(mut file) => {
                use std::io::Write;
                let _ = writeln!(file, "{}", std::process::id());
                Ok(Lock(path.to_path_buf()))
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(format!(
                "{} exists, so another evrlight-sellerd may be using this data directory. If none is running, delete that file.",
                path.display()
            )),
            Err(e) => Err(format!("could not create {}: {e}", path.display())),
        }
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        if let Err(e) = std::fs::remove_file(&self.0) {
            tracing::warn!("could not remove {}: {e}", self.0.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_daemon_per_data_directory() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sellerd.lock");
        let first = Lock::take(&path).expect("a fresh directory");
        let second = Lock::take(&path).unwrap_err();
        assert!(second.contains("another evrlight-sellerd"), "{second}");
        // A clean stop releases it.
        drop(first);
        assert!(!path.exists());
        assert!(Lock::take(&path).is_ok(), "the directory can be used again");
    }
}
