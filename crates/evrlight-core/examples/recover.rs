//! Manual recovery: list swaps in a database and build a claim or refund
//! transaction for one of them, without the desktop application.
//!
//! Makes no network connections. It prints a signed transaction as hex; you
//! broadcast it yourself (`evrmore-cli sendrawtransaction <hex>`).
//!
//! The seed is read from the environment variable `EVRLIGHT_SEED` so that it
//! does not end up in shell history or the process list.
//!
//! ```text
//! cargo run -p evrlight-core --example recover -- <database> list
//! EVRLIGHT_SEED=<64 hex> cargo run -p evrlight-core --example recover -- <database> claim  <purchase id> [fee rate]
//! EVRLIGHT_SEED=<64 hex> cargo run -p evrlight-core --example recover -- <database> refund <sale id> <your address> [fee rate]
//! ```
//!
//! Read `docs/RECOVERY.md` first. A claim reveals the buyer's secret the
//! moment it is broadcast. A refund is only accepted by the network from the
//! contract's deadline block onwards.

use std::path::Path;

use evrlight_core::buyer::BuyerSwap;
use evrlight_core::evr::chain::FALLBACK_FEE_RATE;
use evrlight_core::evr::tx::tx_to_hex;
use evrlight_core::evr::{format_units, Address};
use evrlight_core::keys::Seed;
use evrlight_core::recovery;
use evrlight_core::seller::SellerSwap;
use evrlight_core::store::Store;

fn seed() -> Result<Seed, String> {
    let hex = std::env::var("EVRLIGHT_SEED").map_err(|_| "set EVRLIGHT_SEED to the 64-character recovery seed".to_string())?;
    Seed::from_hex(&hex).map_err(|e| e.to_string())
}

fn fee_rate(arg: Option<&String>) -> Result<u64, String> {
    match arg {
        Some(s) => s.parse().map_err(|_| "the fee rate must be a whole number (base units per byte)".to_string()),
        None => Ok(FALLBACK_FEE_RATE),
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (Some(db), Some(command)) = (args.first(), args.get(1)) else {
        return Err("usage: recover <database> list | claim <purchase id> [fee rate] | refund <sale id> <address> [fee rate]".into());
    };
    if !Path::new(db).exists() {
        return Err(format!("no database at {db}"));
    }
    let store = Store::open(Path::new(db)).map_err(|e| e.to_string())?;
    match command.as_str() {
        "list" => {
            println!("PURCHASES");
            for s in store.list::<BuyerSwap>().map_err(|e| e.to_string())? {
                println!(
                    "  {}  {:?}  {} {}  for {} sats  deadline block {}  contract {}  deposit {}",
                    s.id,
                    s.state,
                    format_units(s.asset_amount),
                    s.offer.asset_name,
                    s.price.total_sats,
                    s.htlc.timelock,
                    s.htlc_address,
                    s.funding.as_ref().map(|f| f.txid.to_string()).unwrap_or_else(|| "none recorded".into()),
                );
            }
            println!("SALES");
            for s in store.list::<SellerSwap>().map_err(|e| e.to_string())? {
                println!(
                    "  {}  {:?}  {} {}  for {} sats  deadline block {}  contract {}  deposit {}",
                    s.id,
                    s.state,
                    format_units(s.asset_amount),
                    s.offer.asset_name,
                    s.price_sats,
                    s.htlc.timelock,
                    s.htlc_address,
                    s.funding.as_ref().map(|f| f.txid.to_string()).unwrap_or_else(|| "none recorded".into()),
                );
            }
            Ok(())
        }
        "claim" => {
            let id = args.get(2).ok_or("give the purchase id (see `list`)")?;
            let swap: BuyerSwap = store.load(id).map_err(|e| e.to_string())?.ok_or("no purchase with that id")?;
            let tx = recovery::buyer_claim(&seed()?, &swap, fee_rate(args.get(3))?).map_err(|e| e.to_string())?;
            eprintln!("Claim for purchase {id}: sends {} {} to {}.", format_units(swap.asset_amount), swap.offer.asset_name, swap.destination);
            eprintln!("WARNING: broadcasting this reveals your secret. The seller can then collect the Lightning payment even if this transaction never confirms.");
            eprintln!("Only broadcast it if the deposit is confirmed and block {} is still comfortably in the future.", swap.htlc.timelock);
            eprintln!("Transaction id: {}", tx.compute_txid());
            println!("{}", tx_to_hex(&tx));
            Ok(())
        }
        "refund" => {
            let id = args.get(2).ok_or("give the sale id (see `list`)")?;
            let swap: SellerSwap = store.load(id).map_err(|e| e.to_string())?.ok_or("no sale with that id")?;
            let address = args.get(3).ok_or("give an address of your own wallet to refund to")?;
            let dest = Address::parse(address, swap.network).map_err(|e| e.to_string())?;
            let tx = recovery::seller_refund(&seed()?, &swap, &dest, fee_rate(args.get(4))?).map_err(|e| e.to_string())?;
            eprintln!("Refund for sale {id}: returns {} {} to {dest}.", format_units(swap.asset_amount), swap.offer.asset_name);
            eprintln!("The network accepts it only from block {} onwards.", swap.htlc.timelock);
            eprintln!("After it confirms, cancel the Lightning invoice with payment hash {}.", hex::encode(swap.htlc.payment_hash));
            eprintln!("Transaction id: {}", tx.compute_txid());
            println!("{}", tx_to_hex(&tx));
            Ok(())
        }
        other => Err(format!("unknown command \"{other}\"")),
    }
}

fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}
