use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

/// Networks this build can transact on.
///
/// There is intentionally no `Mainnet` variant. Enabling mainnet is a code
/// change that should only follow a completed testnet verification and an
/// independent security review (see `docs/LIMITATIONS.md`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Network {
    /// Evrmore testnet paired with Bitcoin testnet Lightning.
    Testnet,
    /// Local Evrmore regtest paired with Bitcoin regtest Lightning. Development only.
    Regtest,
}

impl Network {
    /// The string used in the `network` field of EvrLight offers and messages.
    ///
    /// The reference implementation only knows "testnet" and "mainnet". "regtest"
    /// is this application's own value, chosen so that testnet clients ignore it.
    pub fn protocol_name(self) -> &'static str {
        match self {
            Network::Testnet => "testnet",
            Network::Regtest => "regtest",
        }
    }

    pub fn from_protocol_name(s: &str) -> Result<Self> {
        match s {
            "testnet" => Ok(Network::Testnet),
            "regtest" => Ok(Network::Regtest),
            "mainnet" => Err(Error::validation("mainnet is disabled in this build")),
            other => Err(Error::validation(format!("unknown network \"{other}\""))),
        }
    }

    /// Base58 version byte for pay-to-pubkey-hash addresses.
    pub fn p2pkh_version(self) -> u8 {
        111
    }

    /// Base58 version byte for pay-to-script-hash addresses.
    pub fn p2sh_version(self) -> u8 {
        196
    }

    /// Nostr kind for sell offers (replaceable). Testnet value from the reference buyer.
    pub fn offer_kind(self) -> u16 {
        10042
    }

    /// Nostr kind for swap status notes (addressable, `d` = offer id).
    pub fn status_kind(self) -> u16 {
        30042
    }

    /// Nostr kind for encrypted buyer/service messages.
    pub fn dm_kind(self) -> u16 {
        4044
    }

    /// Nostr kind for a buyer's price suggestion (replaceable). Testnet value
    /// from the reference buyer; informational only.
    pub fn suggestion_kind(self) -> u16 {
        10044
    }

    /// The `chains[].network` values LND may report for this network.
    pub fn lnd_network_names(self) -> &'static [&'static str] {
        match self {
            // Nothing on the Evrmore side depends on which Bitcoin test
            // network carries the payment; buyer and seller only have to be
            // on the same one.
            Network::Testnet => &["testnet", "testnet3", "testnet4", "signet"],
            Network::Regtest => &["regtest"],
        }
    }

    /// Whether a BOLT11 human-readable currency prefix belongs to this network.
    pub fn accepts_bolt11_currency(self, currency: lightning_invoice::Currency) -> bool {
        use lightning_invoice::Currency;
        match self {
            // `lntb` (testnet3 and testnet4) and `lntbs` (signet). Never mainnet.
            Network::Testnet => matches!(currency, Currency::BitcoinTestnet | Currency::Signet),
            Network::Regtest => matches!(currency, Currency::Regtest),
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Network::Testnet => "Testnet",
            Network::Regtest => "Regtest (local development)",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mainnet_is_refused() {
        assert!(Network::from_protocol_name("mainnet").is_err());
        assert!(serde_json::from_str::<Network>("\"mainnet\"").is_err());
        assert_eq!(Network::from_protocol_name("testnet").unwrap(), Network::Testnet);
    }
}
