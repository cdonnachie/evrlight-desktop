//! Deterministic derivation of per-swap secrets from one application seed.
//!
//! The database never stores secret key material. Each secret is
//! `HMAC-SHA256(seed, label || 0x00 || context)`, where the context is a value
//! that *is* stored (a random swap nonce, an offer id). Restoring the seed and
//! the database restores every in-flight swap.
//!
//! The seed controls:
//! * buyer: the swap secret (preimage) and the contract claim key;
//! * seller: the contract refund key;
//! * the per-listing and per-purchase Nostr messaging keys.
//!
//! It does not control the seller's Evrmore wallet, the Lightning node, or the
//! user's Nostr identity.

use bitcoin::secp256k1::{PublicKey, Secp256k1, SecretKey};
use hmac::{Hmac, Mac};
use rand::RngCore;
use sha2::Sha256;
use zeroize::Zeroize;

use crate::error::{Error, Result};

pub struct Seed([u8; 32]);

impl Drop for Seed {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl Seed {
    pub fn generate() -> Self {
        let mut bytes = [0u8; 32];
        rand::rngs::OsRng.fill_bytes(&mut bytes);
        Seed(bytes)
    }

    pub fn from_hex(s: &str) -> Result<Self> {
        let bytes = hex::decode(s.trim()).map_err(|_| Error::validation("seed must be 64 hex characters"))?;
        let arr: [u8; 32] = bytes.try_into().map_err(|_| Error::validation("seed must be 64 hex characters"))?;
        if arr == [0u8; 32] {
            return Err(Error::validation("seed is not valid"));
        }
        Ok(Seed(arr))
    }

    /// Hex form for backup. Handle with care: this is the secret.
    pub fn to_hex(&self) -> String {
        hex::encode(self.0)
    }

    fn derive(&self, label: &str, context: &[u8], counter: u8) -> [u8; 32] {
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.0).expect("HMAC accepts any key length");
        mac.update(label.as_bytes());
        mac.update(&[0u8]);
        mac.update(context);
        if counter > 0 {
            mac.update(&[counter]);
        }
        mac.finalize().into_bytes().into()
    }

    fn derive_key(&self, label: &str, context: &[u8]) -> SecretKey {
        // A 256-bit value is an invalid secp256k1 key with probability ~2^-128;
        // the counter makes derivation total rather than merely almost so.
        for counter in 0..=255u8 {
            if let Ok(k) = SecretKey::from_slice(&self.derive(label, context, counter)) {
                return k;
            }
        }
        unreachable!("256 consecutive invalid keys")
    }

    /// The buyer's secrets for one purchase, from its stored random nonce.
    pub fn buyer_secrets(&self, swap_nonce: &[u8; 32]) -> BuyerSecrets {
        BuyerSecrets {
            preimage: self.derive("evrlight/buyer/preimage/v1", swap_nonce, 0),
            htlc_key: self.derive_key("evrlight/buyer/htlc/v1", swap_nonce),
            nostr_key: self.derive_key("evrlight/buyer/nostr/v1", swap_nonce),
        }
    }

    /// The seller's refund key for one offer.
    pub fn seller_refund_key(&self, offer_id: &str) -> SecretKey {
        self.derive_key("evrlight/seller/refund/v1", offer_id.as_bytes())
    }

    /// The Nostr key a listing publishes and receives messages under.
    pub fn listing_nostr_key(&self, listing_id: &str) -> SecretKey {
        self.derive_key("evrlight/seller/listing-nostr/v1", listing_id.as_bytes())
    }

    /// The Nostr key price suggestions for one coin are published under.
    /// A key per coin, because relays keep only the newest suggestion per
    /// key. Unrelated to the identity key and to every purchase key.
    pub fn suggestion_nostr_key(&self, coin: &str) -> SecretKey {
        self.derive_key("evrlight/buyer/suggestion-nostr/v2", coin.as_bytes())
    }
}

pub struct BuyerSecrets {
    pub preimage: [u8; 32],
    pub htlc_key: SecretKey,
    pub nostr_key: SecretKey,
}

impl Drop for BuyerSecrets {
    fn drop(&mut self) {
        self.preimage.zeroize();
    }
}

impl BuyerSecrets {
    pub fn htlc_pubkey(&self) -> PublicKey {
        PublicKey::from_secret_key(&Secp256k1::signing_only(), &self.htlc_key)
    }
}

pub fn public_key_of(key: &SecretKey) -> PublicKey {
    PublicKey::from_secret_key(&Secp256k1::signing_only(), key)
}

pub fn random_bytes32() -> [u8; 32] {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derivation_is_deterministic_and_domain_separated() {
        let seed = Seed::from_hex(&"ab".repeat(32)).unwrap();
        let again = Seed::from_hex(&seed.to_hex()).unwrap();
        let nonce = [5u8; 32];
        let a = seed.buyer_secrets(&nonce);
        let b = again.buyer_secrets(&nonce);
        assert_eq!(a.preimage, b.preimage);
        assert_eq!(a.htlc_key, b.htlc_key);
        assert_eq!(a.nostr_key, b.nostr_key);
        // Different purposes never share a key.
        assert_ne!(a.htlc_key, a.nostr_key);
        assert_ne!(a.preimage, a.htlc_key.secret_bytes());
        // Different context, different secrets.
        let c = seed.buyer_secrets(&[6u8; 32]);
        assert_ne!(a.preimage, c.preimage);
        assert_ne!(seed.seller_refund_key("offer-a"), seed.seller_refund_key("offer-b"));
        assert_ne!(seed.seller_refund_key("x"), seed.listing_nostr_key("x"));
        // Different seed, different secrets.
        let other = Seed::from_hex(&"cd".repeat(32)).unwrap();
        assert_ne!(other.buyer_secrets(&nonce).preimage, a.preimage);
    }

    #[test]
    fn pinned_vector() {
        // Guards against accidental changes to labels or construction, which
        // would orphan every in-flight swap after an upgrade.
        let seed = Seed::from_hex(&"01".repeat(32)).unwrap();
        let s = seed.buyer_secrets(&[2u8; 32]);
        assert_eq!(hex::encode(s.preimage), PINNED_PREIMAGE);
    }
    const PINNED_PREIMAGE: &str = "bf7c7042c8221187ccf78f1b232a379fcb29713b668601b1799271967527b8b6";

    #[test]
    fn rejects_bad_seeds() {
        assert!(Seed::from_hex("abcd").is_err());
        assert!(Seed::from_hex(&"00".repeat(32)).is_err());
        assert!(Seed::from_hex(&"zz".repeat(32)).is_err());
        assert_ne!(Seed::generate().to_hex(), Seed::generate().to_hex());
    }
}
