//! Non-secret settings, kept as a small JSON file in the app's config folder.

use std::path::{Path, PathBuf};

use evrlight_core::evr::rpc::PUBLIC_TESTNET_RPC;
use evrlight_core::ln::managed::BitcoinChain;
use evrlight_core::nostr::relay::normalize_relay_url;
use evrlight_core::Network;
use serde::{Deserialize, Serialize};

/// The relay the EvrLight reference implementation uses.
pub const DEFAULT_RELAY: &str = "wss://nostr4evr.evrmorecoin.org";

/// Which Lightning node the seller side uses.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LightningMode {
    /// A node the user runs; the application holds only a restricted macaroon.
    #[default]
    Own,
    /// A node the application installs, starts and unlocks itself.
    Managed,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StoredSettings {
    pub network: Network,
    pub evrmore_rpc_url: String,
    pub evrmore_rpc_user: String,
    pub wallet_enabled: bool,
    #[serde(default)]
    pub lightning_mode: LightningMode,
    /// Which Bitcoin test network the built-in node uses (testnet4 or signet).
    #[serde(default = "default_managed_chain")]
    pub managed_bitcoin_chain: BitcoinChain,
    pub lnd_rest_url: String,
    pub lnd_tls_cert_pem: String,
    pub lnd_tls_public_ca: bool,
    pub relays: Vec<String>,
    pub min_funding_confirmations: u32,
    #[serde(default)]
    pub seed_backed_up: bool,
    /// The user confirmed writing down the built-in Lightning node's seed.
    #[serde(default)]
    pub managed_lnd_seed_backed_up: bool,
}

fn default_managed_chain() -> BitcoinChain {
    BitcoinChain::Testnet4
}

impl Default for StoredSettings {
    fn default() -> Self {
        StoredSettings {
            network: Network::Testnet,
            evrmore_rpc_url: PUBLIC_TESTNET_RPC.to_string(),
            evrmore_rpc_user: "evrlight".to_string(),
            wallet_enabled: false,
            lightning_mode: LightningMode::Own,
            managed_bitcoin_chain: default_managed_chain(),
            lnd_rest_url: String::new(),
            lnd_tls_cert_pem: String::new(),
            lnd_tls_public_ca: false,
            relays: vec![DEFAULT_RELAY.to_string()],
            min_funding_confirmations: 1,
            seed_backed_up: false,
            managed_lnd_seed_backed_up: false,
        }
    }
}

impl StoredSettings {
    pub fn load(path: &Path) -> Result<Self, String> {
        match std::fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text)
                .map_err(|e| format!("The settings file could not be read ({e}). Fix or delete {}.", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(format!("The settings file could not be opened: {e}")),
        }
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("Could not create the settings folder: {e}"))?;
        }
        // Write-then-rename so a crash cannot leave a half-written file.
        let tmp = path.with_extension("json.tmp");
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(&tmp, text).map_err(|e| format!("Could not write settings: {e}"))?;
        std::fs::rename(&tmp, path).map_err(|e| format!("Could not save settings: {e}"))
    }

    /// Normalise and check everything a user can type.
    pub fn validated(mut self) -> Result<Self, String> {
        self.evrmore_rpc_url = self.evrmore_rpc_url.trim().to_string();
        self.evrmore_rpc_user = self.evrmore_rpc_user.trim().to_string();
        self.lnd_rest_url = self.lnd_rest_url.trim().to_string();
        self.lnd_tls_cert_pem = self.lnd_tls_cert_pem.trim().to_string();
        if self.evrmore_rpc_url.is_empty() {
            return Err("Enter the address of an Evrmore node.".into());
        }
        if self.evrmore_rpc_user.len() > 200 || self.lnd_tls_cert_pem.len() > 20_000 {
            return Err("One of the fields is far longer than expected.".into());
        }
        if !(1..=6).contains(&self.min_funding_confirmations) {
            return Err("Deposit confirmations must be between 1 and 6.".into());
        }
        if self.relays.len() > 12 {
            return Err("At most 12 relays can be configured.".into());
        }
        let mut relays = Vec::new();
        for relay in &self.relays {
            if relay.trim().is_empty() {
                continue;
            }
            let url = normalize_relay_url(relay).map_err(|e| format!("Relay \"{}\": {e}", relay.trim()))?;
            if !relays.contains(&url) {
                relays.push(url);
            }
        }
        self.relays = relays;
        if !self.lnd_tls_public_ca && !self.lnd_tls_cert_pem.is_empty() {
            evrlight_core::ln::lnd::certificate_from_pem(&self.lnd_tls_cert_pem).map_err(|e| e.to_string())?;
        }
        Ok(self)
    }

    /// The Bitcoin network the built-in node runs on under these settings.
    /// A private chain always goes with a private chain, whatever is stored.
    pub fn managed_chain(&self) -> BitcoinChain {
        match (self.network, self.managed_bitcoin_chain) {
            (Network::Regtest, _) => BitcoinChain::Regtest,
            (Network::Testnet, BitcoinChain::Signet) => BitcoinChain::Signet,
            (Network::Testnet, _) => BitcoinChain::Testnet4,
        }
    }

    pub fn lnd_configured(&self) -> bool {
        !self.lnd_rest_url.is_empty() && (self.lnd_tls_public_ca || !self.lnd_tls_cert_pem.is_empty())
    }
}

pub struct Paths {
    pub settings: PathBuf,
    pub data_dir: PathBuf,
}

impl Paths {
    /// Each network gets its own database, so test records never mix.
    pub fn database(&self, network: Network) -> PathBuf {
        self.data_dir.join(format!("evrlight-{}.db", network.protocol_name()))
    }

    pub fn backups(&self) -> PathBuf {
        self.data_dir.join("backups")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_testnet_and_validate() {
        let s = StoredSettings::default().validated().unwrap();
        assert_eq!(s.network, Network::Testnet);
        assert_eq!(s.relays, vec![DEFAULT_RELAY.to_string()]);
        assert!(!s.lnd_configured());
        // The application never starts a Lightning node unless asked to.
        assert_eq!(s.lightning_mode, LightningMode::Own);
    }

    #[test]
    fn mainnet_cannot_be_loaded_from_a_settings_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let mut v = serde_json::to_value(StoredSettings::default()).unwrap();
        v["network"] = "mainnet".into();
        std::fs::write(&path, v.to_string()).unwrap();
        assert!(StoredSettings::load(&path).is_err());
    }

    #[test]
    fn settings_written_before_the_built_in_node_existed_still_load() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let mut v = serde_json::to_value(StoredSettings::default()).unwrap();
        let fields = v.as_object_mut().unwrap();
        fields.remove("lightning_mode");
        fields.remove("managed_lnd_seed_backed_up");
        fields.insert("lnd_rest_url".into(), "https://127.0.0.1:8081".into());
        std::fs::write(&path, v.to_string()).unwrap();
        let s = StoredSettings::load(&path).unwrap();
        // An existing own-node setup is left exactly as it was.
        assert_eq!(s.lightning_mode, LightningMode::Own);
        // And a built-in node set up before signet could be chosen stays on testnet4.
        assert_eq!(s.managed_chain(), BitcoinChain::Testnet4);
        assert_eq!(s.lnd_rest_url, "https://127.0.0.1:8081");
    }

    #[test]
    fn the_built_in_nodes_bitcoin_network_follows_the_application_network() {
        let mut s = StoredSettings::default();
        assert_eq!(s.managed_chain(), BitcoinChain::Testnet4);
        s.managed_bitcoin_chain = BitcoinChain::Signet;
        assert_eq!(s.managed_chain(), BitcoinChain::Signet);
        // A private chain is never paired with a public Bitcoin network, or the reverse.
        s.network = Network::Regtest;
        assert_eq!(s.managed_chain(), BitcoinChain::Regtest);
        s.network = Network::Testnet;
        s.managed_bitcoin_chain = BitcoinChain::Regtest;
        assert_eq!(s.managed_chain(), BitcoinChain::Testnet4);
    }

    #[test]
    fn save_and_load_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("settings.json");
        let mut s = StoredSettings::default();
        s.wallet_enabled = true;
        s.relays.push("relay.example".into());
        let s = s.validated().unwrap();
        s.save(&path).unwrap();
        assert_eq!(StoredSettings::load(&path).unwrap(), s);
        assert_eq!(s.relays[1], "wss://relay.example");
        // A missing file means defaults.
        assert_eq!(StoredSettings::load(&dir.path().join("none.json")).unwrap(), StoredSettings::default());
    }

    #[test]
    fn rejects_bad_input() {
        let mut s = StoredSettings::default();
        s.relays = vec!["ws://insecure.example".into()];
        assert!(s.validated().is_err());
        let mut s = StoredSettings::default();
        s.min_funding_confirmations = 0;
        assert!(s.validated().is_err());
        let mut s = StoredSettings::default();
        s.evrmore_rpc_url = "  ".into();
        assert!(s.validated().is_err());
        let mut s = StoredSettings::default();
        s.lnd_tls_cert_pem = "not a certificate".into();
        assert!(s.validated().is_err());
        // Duplicates and blanks are tidied rather than refused.
        let mut s = StoredSettings::default();
        s.relays = vec![DEFAULT_RELAY.into(), "".into(), format!("{DEFAULT_RELAY}/")];
        assert_eq!(s.validated().unwrap().relays.len(), 1);
    }
}
