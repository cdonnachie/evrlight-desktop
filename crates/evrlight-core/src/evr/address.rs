use std::fmt;

use bitcoin::base58;
use bitcoin::hashes::{hash160, Hash};
use bitcoin::secp256k1::PublicKey;

use crate::error::{Error, Result};
use crate::network::Network;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddressKind {
    P2pkh,
    P2sh,
}

/// A base58check Evrmore address bound to a network.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Address {
    pub kind: AddressKind,
    pub hash: [u8; 20],
    pub network: Network,
}

impl Address {
    /// Parse and validate an address for `network`. Addresses of any other
    /// network (including Evrmore mainnet) are rejected.
    pub fn parse(s: &str, network: Network) -> Result<Self> {
        let s = s.trim();
        if s.is_empty() || s.len() > 40 {
            return Err(Error::validation("not a valid Evrmore address"));
        }
        let data = base58::decode_check(s)
            .map_err(|_| Error::validation("not a valid Evrmore address (bad checksum or characters)"))?;
        if data.len() != 21 {
            return Err(Error::validation("not a valid Evrmore address (wrong length)"));
        }
        let kind = if data[0] == network.p2pkh_version() {
            AddressKind::P2pkh
        } else if data[0] == network.p2sh_version() {
            AddressKind::P2sh
        } else if data[0] == 33 || data[0] == 92 {
            return Err(Error::validation(
                "this is an Evrmore mainnet address; this build only works on test networks",
            ));
        } else {
            return Err(Error::validation(format!(
                "address belongs to a different network (version byte {})",
                data[0]
            )));
        };
        let mut hash = [0u8; 20];
        hash.copy_from_slice(&data[1..]);
        Ok(Address { kind, hash, network })
    }

    pub fn p2pkh_from_pubkey(pubkey: &PublicKey, network: Network) -> Self {
        let hash = hash160::Hash::hash(&pubkey.serialize()).to_byte_array();
        Address { kind: AddressKind::P2pkh, hash, network }
    }

    pub fn p2sh_from_script(redeem_script: &[u8], network: Network) -> Self {
        let hash = hash160::Hash::hash(redeem_script).to_byte_array();
        Address { kind: AddressKind::P2sh, hash, network }
    }

    /// The locking script without any asset suffix.
    pub fn script_pubkey(&self) -> Vec<u8> {
        match self.kind {
            AddressKind::P2pkh => {
                let mut s = Vec::with_capacity(25);
                s.extend_from_slice(&[0x76, 0xa9, 0x14]);
                s.extend_from_slice(&self.hash);
                s.extend_from_slice(&[0x88, 0xac]);
                s
            }
            AddressKind::P2sh => {
                let mut s = Vec::with_capacity(23);
                s.extend_from_slice(&[0xa9, 0x14]);
                s.extend_from_slice(&self.hash);
                s.push(0x87);
                s
            }
        }
    }
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let version = match self.kind {
            AddressKind::P2pkh => self.network.p2pkh_version(),
            AddressKind::P2sh => self.network.p2sh_version(),
        };
        let mut data = Vec::with_capacity(21);
        data.push(version);
        data.extend_from_slice(&self.hash);
        f.write_str(&base58::encode_check(&data))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_real_testnet_addresses() {
        let a = Address::parse("n3xAugfcdJeEfR7MDkgZsQqZ6exVwLNUXj", Network::Testnet).unwrap();
        assert_eq!(a.kind, AddressKind::P2pkh);
        assert_eq!(hex::encode(a.hash), "f617b239c0b2a39c6a53cf25d0d541e286850bff");
        assert_eq!(a.to_string(), "n3xAugfcdJeEfR7MDkgZsQqZ6exVwLNUXj");
        assert_eq!(
            hex::encode(a.script_pubkey()),
            "76a914f617b239c0b2a39c6a53cf25d0d541e286850bff88ac"
        );

        let h = Address::parse("2Mv77vuhdm8QidPfNqvZD7dxTeJk1AUpFZg", Network::Testnet).unwrap();
        assert_eq!(h.kind, AddressKind::P2sh);
        assert_eq!(hex::encode(h.script_pubkey()), "a9141f5ffe173d1e3fe49fbd98d438bf4848ed37867a87");
    }

    #[test]
    fn rejects_bad_and_foreign_addresses() {
        // Flipped character breaks the checksum.
        assert!(Address::parse("n3xAugfcdJeEfR7MDkgZsQqZ6exVwLNUXk", Network::Testnet).is_err());
        assert!(Address::parse("", Network::Testnet).is_err());
        assert!(Address::parse("not an address", Network::Testnet).is_err());
        // Bitcoin mainnet P2PKH (version 0).
        assert!(Address::parse("1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa", Network::Testnet).is_err());
        // Evrmore mainnet-style version byte 33 gets a specific message.
        let mut data = vec![33u8];
        data.extend_from_slice(&[7u8; 20]);
        let mainnet = base58::encode_check(&data);
        let err = Address::parse(&mainnet, Network::Testnet).unwrap_err().to_string();
        assert!(err.contains("mainnet"), "{err}");
    }
}
