//! Signing and NIP-44 encryption behind a trait.
//!
//! The swap engines never see a Nostr private key; they hand drafts to a
//! [`NostrSigner`]. The only implementation today holds a key in memory.
//! A remote signer (NIP-46) can implement the same trait: it would be asked
//! to sign events of the kinds listed in `events.rs` and to perform NIP-44
//! encryption and decryption, and nothing else. A Nostr signer can **not**
//! sign Evrmore transactions, and this application never asks one to.

use async_trait::async_trait;
use nostr::nips::nip44;
use nostr::{Event, EventBuilder, Keys, Kind, Tag, Timestamp};

use crate::error::{Error, Result};

/// An event before it is signed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventDraft {
    pub kind: u16,
    pub content: String,
    pub tags: Vec<Vec<String>>,
    pub created_at: u64,
}

#[async_trait]
pub trait NostrSigner: Send + Sync {
    /// Hex x-only public key of this identity.
    fn public_key(&self) -> String;
    async fn sign(&self, draft: EventDraft) -> Result<Event>;
    /// NIP-44 v2 encrypt `plaintext` to `peer` (hex x-only public key).
    async fn encrypt(&self, peer: &str, plaintext: &str) -> Result<String>;
    async fn decrypt(&self, peer: &str, payload: &str) -> Result<String>;
}

/// A signer holding its key in process memory.
pub struct LocalSigner {
    keys: Keys,
}

impl LocalSigner {
    pub fn generate() -> Self {
        LocalSigner { keys: Keys::generate() }
    }

    /// Accepts an `nsec1...` string or 64 hex characters.
    pub fn parse(secret: &str) -> Result<Self> {
        let keys = Keys::parse(secret.trim()).map_err(|_| Error::validation("not a valid Nostr private key (expected nsec1... or 64 hex characters)"))?;
        Ok(LocalSigner { keys })
    }

    pub fn from_secret_key(key: &bitcoin::secp256k1::SecretKey) -> Self {
        let sk = nostr::SecretKey::from_slice(&key.secret_bytes()).expect("a valid secp256k1 key is a valid Nostr key");
        LocalSigner { keys: Keys::new(sk) }
    }

    /// The secret as hex, for storing in the OS keychain.
    pub fn secret_hex(&self) -> String {
        self.keys.secret_key().to_secret_hex()
    }

    pub fn npub(&self) -> String {
        use nostr::ToBech32;
        self.keys.public_key().to_bech32().unwrap_or_default()
    }

    /// The secret as `nsec1...`, the form other Nostr software accepts. Only
    /// for showing to its owner on request.
    pub fn nsec(&self) -> String {
        use nostr::ToBech32;
        self.keys.secret_key().to_bech32().unwrap_or_default()
    }
}

fn parse_peer(peer: &str) -> Result<nostr::PublicKey> {
    nostr::PublicKey::from_hex(peer).map_err(|_| Error::validation("not a valid Nostr public key"))
}

/// Render a hex public key as `npub1...`.
pub fn npub_of(hex_pubkey: &str) -> Option<String> {
    use nostr::ToBech32;
    nostr::PublicKey::from_hex(hex_pubkey).ok()?.to_bech32().ok()
}

/// Parse an `npub1...` or hex public key to hex.
pub fn parse_public_key(input: &str) -> Result<String> {
    nostr::PublicKey::parse(input.trim())
        .map(|p| p.to_hex())
        .map_err(|_| Error::validation("not a valid Nostr public key (expected npub1... or 64 hex characters)"))
}

#[async_trait]
impl NostrSigner for LocalSigner {
    fn public_key(&self) -> String {
        self.keys.public_key().to_hex()
    }

    async fn sign(&self, draft: EventDraft) -> Result<Event> {
        let tags: Vec<Tag> = draft
            .tags
            .into_iter()
            .map(|t| Tag::parse(t).map_err(|e| Error::internal(format!("bad tag: {e}"))))
            .collect::<Result<_>>()?;
        EventBuilder::new(Kind::from(draft.kind), draft.content)
            .tags(tags)
            .custom_created_at(Timestamp::from(draft.created_at))
            .sign_with_keys(&self.keys)
            .map_err(|e| Error::internal(format!("could not sign event: {e}")))
    }

    async fn encrypt(&self, peer: &str, plaintext: &str) -> Result<String> {
        nip44::encrypt(self.keys.secret_key(), &parse_peer(peer)?, plaintext, nip44::Version::V2)
            .map_err(|e| Error::internal(format!("encryption failed: {e}")))
    }

    async fn decrypt(&self, peer: &str, payload: &str) -> Result<String> {
        nip44::decrypt(self.keys.secret_key(), &parse_peer(peer)?, payload)
            .map_err(|_| Error::validation("message could not be decrypted"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_exported_key_is_the_same_identity_and_not_the_public_one() {
        let signer = LocalSigner::generate();
        let nsec = signer.nsec();
        assert!(nsec.starts_with("nsec1") && nsec.len() == 63, "{}", nsec.len());
        // Importing it anywhere gives the same identity back.
        let again = LocalSigner::parse(&nsec).unwrap();
        assert_eq!(again.public_key(), signer.public_key());
        assert_eq!(again.npub(), signer.npub());
        assert_eq!(again.secret_hex(), signer.secret_hex());
        // A public key is not a way in: read as a secret, it is somebody else.
        let impostor = LocalSigner::parse(&signer.public_key()).unwrap();
        assert_ne!(impostor.public_key(), signer.public_key());
        assert!(LocalSigner::parse(&signer.npub()).is_err());
    }

    #[tokio::test]
    async fn sign_and_encrypt_round_trip() {
        let alice = LocalSigner::generate();
        let bob = LocalSigner::generate();
        let draft = EventDraft { kind: 4044, content: "hi".into(), tags: vec![vec!["p".into(), bob.public_key()]], created_at: 1_795_000_000 };
        let event = alice.sign(draft).await.unwrap();
        event.verify().unwrap();
        assert_eq!(event.pubkey.to_hex(), alice.public_key());
        assert_eq!(event.kind.as_u16(), 4044);
        assert_eq!(event.created_at.as_u64(), 1_795_000_000);

        let sealed = alice.encrypt(&bob.public_key(), "secret text").await.unwrap();
        assert_eq!(bob.decrypt(&alice.public_key(), &sealed).await.unwrap(), "secret text");
        // A third party cannot read it.
        let eve = LocalSigner::generate();
        assert!(eve.decrypt(&alice.public_key(), &sealed).await.is_err());
        // Tampering is detected.
        let mut tampered = sealed.clone().into_bytes();
        let n = tampered.len() / 2;
        tampered[n] = if tampered[n] == b'A' { b'B' } else { b'A' };
        assert!(bob.decrypt(&alice.public_key(), &String::from_utf8(tampered).unwrap()).await.is_err());
    }

    #[test]
    fn key_parsing_and_formats() {
        let s = LocalSigner::generate();
        let again = LocalSigner::parse(&s.secret_hex()).unwrap();
        assert_eq!(s.public_key(), again.public_key());
        assert!(s.npub().starts_with("npub1"));
        assert_eq!(parse_public_key(&s.npub()).unwrap(), s.public_key());
        assert_eq!(npub_of(&s.public_key()).unwrap(), s.npub());
        assert!(LocalSigner::parse("not a key").is_err());
        assert!(parse_public_key("npub1invalid").is_err());
        // A secp256k1 key converts to the same identity as its x-only public key.
        let sk = bitcoin::secp256k1::SecretKey::from_slice(&[7u8; 32]).unwrap();
        let from_secp = LocalSigner::from_secret_key(&sk);
        let xonly = crate::keys::public_key_of(&sk).x_only_public_key().0;
        assert_eq!(from_secp.public_key(), hex::encode(xonly.serialize()));
    }
}
