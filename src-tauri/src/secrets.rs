//! Where secrets live: the operating system's credential store.
//!
//! Windows Credential Manager, macOS Keychain, or the Secret Service on
//! Linux. Nothing secret is written to the settings file or the database, and
//! there is deliberately no plaintext-file fallback: if the OS store is
//! unavailable the application says so and refuses to continue.
//!
//! Entries (all under one service name):
//! * `seed`               — the application seed (see `evrlight_core::keys`)
//! * `evrmore-rpc-password`
//! * `lnd-macaroon`       — hex
//! * `nostr-identity`     — hex secret key of the optional seller identity
//!
//! Only when the built-in Lightning node is used, one set per Bitcoin
//! network (`.testnet` for testnet4, `.signet`, `.regtest`):
//! * `managed-lnd-password` — unlocks that node's wallet; never shown
//! * `managed-lnd-seed`     — its 24-word seed, so the user can read it again
//! * `managed-lnd-engine-macaroon` — the restricted macaroon the swap engine uses

#[cfg(test)]
use std::collections::HashMap;
#[cfg(test)]
use std::sync::Mutex;

pub const SEED: &str = "seed";
pub const RPC_PASSWORD: &str = "evrmore-rpc-password";
pub const LND_MACAROON: &str = "lnd-macaroon";
pub const NOSTR_IDENTITY: &str = "nostr-identity";
pub const MANAGED_LND_PASSWORD: &str = "managed-lnd-password";
pub const MANAGED_LND_SEED: &str = "managed-lnd-seed";
pub const MANAGED_LND_MACAROON: &str = "managed-lnd-engine-macaroon";
/// The name used before the engine's macaroon could read channel balances.
/// An entry under it is replaced by a freshly baked one and deleted.
pub const MANAGED_LND_MACAROON_V1: &str = "managed-lnd-macaroon";

/// Name of a built-in Lightning node secret for one Bitcoin network.
pub fn managed_lnd(kind: &str, chain: evrlight_core::ln::managed::BitcoinChain) -> String {
    format!("{kind}.{}", chain.storage_name())
}

pub trait SecretStore: Send + Sync {
    fn get(&self, key: &str) -> Result<Option<String>, String>;
    fn set(&self, key: &str, value: &str) -> Result<(), String>;
    fn delete(&self, key: &str) -> Result<(), String>;
}

pub struct Keychain {
    service: String,
}

impl Keychain {
    pub fn new(service: &str) -> Self {
        Keychain { service: service.to_string() }
    }

    fn entry(&self, key: &str) -> Result<keyring::Entry, String> {
        keyring::Entry::new(&self.service, key).map_err(describe)
    }
}

fn describe(e: keyring::Error) -> String {
    format!("The operating system's credential store could not be used ({e}). Secrets cannot be stored safely, so the application cannot continue.")
}

impl SecretStore for Keychain {
    fn get(&self, key: &str) -> Result<Option<String>, String> {
        match self.entry(key)?.get_password() {
            Ok(v) => Ok(Some(v)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(describe(e)),
        }
    }

    fn set(&self, key: &str, value: &str) -> Result<(), String> {
        self.entry(key)?.set_password(value).map_err(describe)
    }

    fn delete(&self, key: &str) -> Result<(), String> {
        match self.entry(key)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(describe(e)),
        }
    }
}

/// In-memory store for tests.
#[cfg(test)]
#[derive(Default)]
pub struct MemorySecrets(Mutex<HashMap<String, String>>);

#[cfg(test)]
impl SecretStore for MemorySecrets {
    fn get(&self, key: &str) -> Result<Option<String>, String> {
        Ok(self.0.lock().unwrap().get(key).cloned())
    }
    fn set(&self, key: &str, value: &str) -> Result<(), String> {
        self.0.lock().unwrap().insert(key.to_string(), value.to_string());
        Ok(())
    }
    fn delete(&self, key: &str) -> Result<(), String> {
        self.0.lock().unwrap().remove(key);
        Ok(())
    }
}
