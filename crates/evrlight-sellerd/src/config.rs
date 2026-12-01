//! The one file that tells the daemon what to sell and what to connect to.
//!
//! JSON, like the desktop application's own settings, so there is no new
//! format or dependency to learn. Secrets may be given inline or, better, as
//! the path of a file holding nothing but the secret: a daemon's config file
//! tends to end up in a configuration-management system, and a seed in there
//! is a seed in there for good.

use std::path::{Path, PathBuf};

use evrlight_core::network::Network;
use evrlight_core::seller::NewListing;
use serde::{Deserialize, Serialize};

/// A secret: either the value, or a file that contains it.
///
/// `file` is read at startup and never logged. Neither form is ever written
/// back out, and the status file holds nothing from here.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Secret {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<PathBuf>,
}

impl Secret {
    /// The secret itself. Whitespace around a file's contents is dropped, so
    /// a file written by an editor that adds a newline still works.
    pub fn read(&self, what: &str) -> Result<String, String> {
        match (&self.value, &self.file) {
            (Some(_), Some(_)) => Err(format!("{what}: give either \"value\" or \"file\", not both")),
            (Some(value), None) if !value.trim().is_empty() => Ok(value.trim().to_string()),
            (None, Some(path)) => {
                let text = std::fs::read_to_string(path).map_err(|e| format!("{what}: could not read {}: {e}", path.display()))?;
                let text = text.trim().to_string();
                if text.is_empty() {
                    return Err(format!("{what}: {} is empty", path.display()));
                }
                Ok(text)
            }
            _ => Err(format!("{what}: no value and no file")),
        }
    }

    pub fn is_set(&self) -> bool {
        self.value.is_some() || self.file.is_some()
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EvrmoreConfig {
    /// e.g. `http://127.0.0.1:18766`. Keep it on this machine.
    pub url: String,
    pub user: String,
    #[serde(default)]
    pub password: Secret,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LndConfigFile {
    /// e.g. `https://127.0.0.1:8080`.
    pub rest_url: String,
    /// A macaroon limited to `info:read invoices:read invoices:write`
    /// (`offchain:read` as well if you want capacity figures). Hex.
    pub macaroon: Secret,
    /// LND's `tls.cert`, as a path. The certificate is pinned: nothing else
    /// is trusted for this connection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_cert_file: Option<PathBuf>,
    /// Set instead of `tls_cert_file` only for a hosted node whose
    /// certificate a public authority signed.
    #[serde(default)]
    pub tls_public_ca: bool,
}

/// One listing, as the operator writes it. The same fields the Sell screen
/// asks for, so a listing can be moved between the two by hand.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ListingConfig {
    pub asset: String,
    pub min_quantity: f64,
    pub max_quantity: f64,
    pub sats_per_unit: f64,
    /// EVR handed to the buyer with each sale so they can pay the claim fee.
    pub evr_bundle_amount: f64,
    /// What the buyer is charged for that EVR, in satoshis.
    pub evr_bundle_price_sats: f64,
    /// Add a one-satoshi fee so the reference buyer page, which ignores
    /// zero-fee offers, will show the listing.
    #[serde(default = "yes")]
    pub reference_page_compatible: bool,
    /// Withdraw the listing automatically after this long. `null` keeps it up
    /// until the daemon is stopped or the asset runs out.
    #[serde(default)]
    pub valid_for_secs: Option<u64>,
    /// Also announce it in a plain public Nostr note. Off unless asked for.
    #[serde(default)]
    pub announce: bool,
}

fn yes() -> bool {
    true
}

impl ListingConfig {
    pub fn to_new_listing(&self, seller_pubkey: &str) -> NewListing {
        NewListing {
            asset_name: self.asset.trim().to_string(),
            min_quantity: self.min_quantity,
            max_quantity: self.max_quantity,
            sats_per_unit: self.sats_per_unit,
            evr_bundle_amount: self.evr_bundle_amount,
            evr_bundle_price_sats: self.evr_bundle_price_sats,
            reference_page_compatible: self.reference_page_compatible,
            valid_for_secs: self.valid_for_secs,
            seller_pubkey: seller_pubkey.to_string(),
            announce: self.announce,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// `testnet` or `regtest`. There is no mainnet.
    pub network: Network,
    /// Where the database, the lock and the status file live. **Not** the
    /// desktop application's folder: two seller engines on one database would
    /// each build their own deposit for the same sale.
    pub data_dir: PathBuf,
    /// The recovery seed, as 64 hex characters. The same seed as the desktop
    /// application's only if you mean to take over its sales.
    pub seed: Secret,
    /// The Nostr identity buyers see as the seller, as 64 hex characters.
    /// Separate from `seed` on purpose (see `docs/NOSTR.md`).
    pub nostr_secret: Secret,
    pub relays: Vec<String>,
    pub evrmore: EvrmoreConfig,
    pub lnd: LndConfigFile,
    /// What to sell. One listing per asset.
    #[serde(default)]
    pub listings: Vec<ListingConfig>,
    /// Where to leave refunds signed in advance, one file per sale. Copy them
    /// to another machine and a watcher there can bring an unclaimed asset
    /// back without this one (see `refunds.rs`). Left out, none are written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refunds_dir: Option<PathBuf>,
    /// How often swaps are re-checked against the chain and the node.
    #[serde(default = "default_tick")]
    pub tick_secs: u64,
}

fn default_tick() -> u64 {
    8
}

impl Config {
    pub fn load(path: &Path) -> Result<Config, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("could not read {}: {e}", path.display()))?;
        check_permissions(path)?;
        let config: Config = serde_json::from_str(&text).map_err(|e| format!("{} is not valid configuration: {e}", path.display()))?;
        config.check()?;
        Ok(config)
    }

    /// Everything that can be checked without connecting to anything.
    pub fn check(&self) -> Result<(), String> {
        if self.relays.is_empty() {
            return Err("relays: at least one relay is needed, or no buyer can find a listing".into());
        }
        for relay in &self.relays {
            if !relay.starts_with("wss://") && !relay.starts_with("ws://") {
                return Err(format!("relays: {relay} is not a relay address (wss://\u{2026})"));
            }
        }
        if !self.seed.is_set() {
            return Err("seed: needed, as \"value\" or \"file\"".into());
        }
        if !self.nostr_secret.is_set() {
            return Err("nostr_secret: needed, as \"value\" or \"file\"".into());
        }
        if self.lnd.tls_cert_file.is_none() && !self.lnd.tls_public_ca {
            return Err("lnd: give tls_cert_file (LND's tls.cert), or set tls_public_ca for a hosted node".into());
        }
        if self.tick_secs == 0 || self.tick_secs > 120 {
            return Err("tick_secs: between 1 and 120".into());
        }
        let mut seen = Vec::new();
        for listing in &self.listings {
            let asset = listing.asset.trim();
            evrlight_core::evr::asset::validate_asset_name(asset).map_err(|e| format!("listings: {asset}: {e}"))?;
            if seen.contains(&asset) {
                return Err(format!("listings: {asset} appears twice; one listing per asset"));
            }
            seen.push(asset);
            if listing.valid_for_secs.is_some_and(|s| !(600..=90 * 86_400).contains(&s)) {
                return Err(format!("listings: {asset}: valid_for_secs must be between 600 and {}", 90 * 86_400));
            }
            // The rest (quantities, prices, divisibility, bundle size) is the
            // engine's own preflight, which runs against the wallet and the
            // chain and gives better reasons than a check here could.
        }
        Ok(())
    }

    pub fn database(&self) -> PathBuf {
        self.data_dir.join(format!("evrlight-{}.sqlite3", self.network.protocol_name()))
    }

    pub fn lock_file(&self) -> PathBuf {
        self.data_dir.join("sellerd.lock")
    }

    pub fn status_file(&self) -> PathBuf {
        self.data_dir.join("status.json")
    }
}

/// The watcher's own configuration, which is deliberately much smaller: a
/// machine that only sends refunds that were signed elsewhere needs no seed,
/// no identity, no Lightning node and no wallet. Giving it one would be the
/// opposite of the point.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WatchConfig {
    pub network: Network,
    pub evrmore: EvrmoreConfig,
    /// The directory holding the `.refund.json` files.
    pub refunds_dir: PathBuf,
    /// How often to look. Refunds are measured in blocks, so there is no
    /// reason to hurry.
    #[serde(default = "default_watch_interval")]
    pub interval_secs: u64,
}

fn default_watch_interval() -> u64 {
    60
}

impl WatchConfig {
    pub fn load(path: &Path) -> Result<WatchConfig, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("could not read {}: {e}", path.display()))?;
        check_permissions(path)?;
        let config: WatchConfig =
            serde_json::from_str(&text).map_err(|e| format!("{} is not valid configuration: {e}", path.display()))?;
        if config.interval_secs == 0 || config.interval_secs > 3600 {
            return Err("interval_secs: between 1 and 3600".into());
        }
        Ok(config)
    }
}

/// On Unix, refuse a config file that anyone else on the machine can read:
/// it can name the files holding the seed, and may hold the seed itself.
/// Windows has no equivalent mode bits, so nothing is checked there.
#[cfg(unix)]
fn check_permissions(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(path).map_err(|e| format!("could not read {}: {e}", path.display()))?.permissions().mode();
    if mode & 0o077 != 0 {
        return Err(format!(
            "{} is readable by other users (mode {:o}). Run: chmod 600 {}",
            path.display(),
            mode & 0o777,
            path.display()
        ));
    }
    Ok(())
}

#[cfg(not(unix))]
fn check_permissions(_path: &Path) -> Result<(), String> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINIMAL: &str = r#"{
        "network": "testnet",
        "data_dir": "/var/lib/evrlight",
        "seed": { "value": "11" },
        "nostr_secret": { "value": "22" },
        "relays": ["wss://relay.example"],
        "evrmore": { "url": "http://127.0.0.1:18766", "user": "evr", "password": { "value": "x" } },
        "lnd": { "rest_url": "https://127.0.0.1:8080", "macaroon": { "value": "00" }, "tls_cert_file": "/etc/lnd/tls.cert" }
    }"#;

    fn parse(text: &str) -> Result<Config, String> {
        let config: Config = serde_json::from_str(text).map_err(|e| e.to_string())?;
        config.check()?;
        Ok(config)
    }

    #[test]
    fn a_minimal_file_is_enough_and_the_defaults_are_the_cautious_ones() {
        let config = parse(MINIMAL).unwrap();
        assert_eq!(config.tick_secs, 8);
        assert!(config.listings.is_empty(), "a daemon with nothing to sell is allowed; it just sells nothing");
        assert!(config.database().to_string_lossy().ends_with("evrlight-testnet.sqlite3"));
    }

    #[test]
    fn a_typo_is_refused_rather_than_ignored() {
        // The whole point of deny_unknown_fields: a misspelled price must not
        // silently become the default.
        let text = MINIMAL.replace("\"relays\"", "\"relay\"");
        assert!(parse(&text).is_err());
    }

    #[test]
    fn what_cannot_work_is_refused_before_anything_connects() {
        let cases = [
            (r#""relays": ["wss://relay.example"]"#, r#""relays": []"#, "at least one relay"),
            (r#""relays": ["wss://relay.example"]"#, r#""relays": ["http://relay.example"]"#, "not a relay address"),
            (r#""seed": { "value": "11" }"#, r#""seed": {}"#, "seed"),
            (r#""nostr_secret": { "value": "22" }"#, r#""nostr_secret": {}"#, "nostr_secret"),
            (r#""tls_cert_file": "/etc/lnd/tls.cert""#, r#""tls_public_ca": false"#, "tls_cert_file"),
        ];
        for (from, to, expected) in cases {
            let err = parse(&MINIMAL.replace(from, to)).unwrap_err();
            assert!(err.contains(expected), "{to}: {err}");
        }
    }

    #[test]
    fn two_listings_for_one_asset_would_fight_over_the_same_coins() {
        let listings = r#", "listings": [
            { "asset": "TICKET", "min_quantity": 1, "max_quantity": 10, "sats_per_unit": 1000, "evr_bundle_amount": 1, "evr_bundle_price_sats": 1 },
            { "asset": "TICKET", "min_quantity": 1, "max_quantity": 2, "sats_per_unit": 999, "evr_bundle_amount": 1, "evr_bundle_price_sats": 1 }
        ]"#;
        let text = MINIMAL.trim_end().trim_end_matches('}').to_string() + listings + "}";
        let err = parse(&text).unwrap_err();
        assert!(err.contains("appears twice"), "{err}");
    }

    #[test]
    fn a_secret_comes_from_the_file_or_the_value_but_not_both() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("seed");
        std::fs::write(&path, "  abcdef\n").unwrap();
        let from_file = Secret { value: None, file: Some(path) };
        assert_eq!(from_file.read("seed").unwrap(), "abcdef", "trailing newline from an editor is not part of it");
        let inline = Secret { value: Some("abcdef".into()), file: None };
        assert_eq!(inline.read("seed").unwrap(), "abcdef");
        let both = Secret { value: Some("a".into()), file: Some("b".into()) };
        assert!(both.read("seed").unwrap_err().contains("not both"));
        assert!(Secret::default().read("seed").is_err());
        let missing = Secret { value: None, file: Some("no-such-file".into()) };
        let err = missing.read("seed").unwrap_err();
        assert!(err.contains("no-such-file"), "{err}");
    }
}
