//! What the daemon is doing, written to a file after every pass.
//!
//! A file rather than a port: a status endpoint on a headless machine is one
//! more thing to authenticate and one more way in, and `ssh` and `cat`
//! already work. Nothing secret goes in it — no keys, no macaroon, no
//! credentials, no addresses it has not already published — because its
//! permissions are whatever the data directory's are.
//!
//! It is written whole, to a temporary file in the same directory and then
//! renamed, so a reader never sees half of one.

use std::path::Path;

use evrlight_core::ln::Capacity;
use evrlight_core::seller::{Listing, ListingStatus, SellerSwap};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Status {
    /// Unix time this was written.
    pub at: u64,
    pub network: String,
    pub version: String,
    /// When the daemon started, so it is obvious whether it has restarted.
    pub started_at: u64,
    pub listings: Vec<ListingLine>,
    pub sales: Vec<SaleLine>,
    /// What one Lightning payment could bring in, when the node allows
    /// reading its channels.
    pub capacity: Option<Capacity>,
    /// Unfinished sales. While there is one, stopping the daemon risks money.
    pub in_flight: usize,
    /// Everything that needs a person to look at it.
    pub attention: Vec<String>,
    /// What went wrong on the last pass, if anything. Not fatal: the next
    /// pass tries again.
    pub last_error: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ListingLine {
    pub id: String,
    pub asset: String,
    pub status: ListingStatus,
    pub sats_per_unit: f64,
    pub min_quantity: f64,
    pub max_quantity: f64,
    pub sales_completed: u32,
    pub expires_at: Option<u64>,
    pub note: Option<String>,
}

impl ListingLine {
    pub fn of(listing: &Listing) -> ListingLine {
        ListingLine {
            id: listing.id.clone(),
            asset: listing.asset_name.clone(),
            status: listing.status,
            sats_per_unit: listing.sats_per_unit,
            min_quantity: listing.min_quantity,
            max_quantity: listing.max_quantity,
            sales_completed: listing.sales_completed,
            expires_at: listing.expires_at,
            note: listing.note.clone(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SaleLine {
    pub id: String,
    pub asset: String,
    pub state: String,
    pub price_sats: u64,
    pub updated_at: u64,
    pub attention: Option<String>,
}

impl SaleLine {
    pub fn of(sale: &SellerSwap) -> SaleLine {
        SaleLine {
            id: sale.id.clone(),
            asset: sale.offer.asset_name.clone(),
            state: format!("{:?}", sale.state),
            price_sats: sale.price_sats,
            updated_at: sale.updated_at,
            attention: sale.attention.clone(),
        }
    }
}

/// Write it whole or not at all.
pub fn write(path: &Path, status: &Status) -> Result<(), String> {
    let text = serde_json::to_string_pretty(status).map_err(|e| e.to_string())?;
    let temporary = path.with_extension("json.new");
    std::fs::write(&temporary, text.as_bytes()).map_err(|e| format!("could not write {}: {e}", temporary.display()))?;
    std::fs::rename(&temporary, path).map_err(|e| format!("could not replace {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status() -> Status {
        Status {
            at: 1_795_000_000,
            network: "testnet".into(),
            version: "0.1.0".into(),
            started_at: 1_794_999_000,
            listings: vec![],
            sales: vec![],
            capacity: None,
            in_flight: 0,
            attention: vec!["look at this".into()],
            last_error: None,
        }
    }

    #[test]
    fn a_reader_never_sees_half_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("status.json");
        write(&path, &status()).unwrap();
        // Overwriting an existing one is the normal case, every pass.
        let mut second = status();
        second.in_flight = 2;
        write(&path, &second).unwrap();
        let read: Status = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(read.in_flight, 2);
        assert_eq!(read.attention, vec!["look at this".to_string()]);
        // And nothing is left lying about.
        assert!(!path.with_extension("json.new").exists());
    }
}
