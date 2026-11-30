//! EvrLight swap protocol, adapters and recovery logic.
//!
//! This crate has no UI and no global state. Everything that touches the
//! outside world goes through a trait (`ChainSource`, `SellerWallet`,
//! `Lightning`, `BuyerTransport`/`SellerTransport`, `NostrSigner`) so the
//! engines can be exercised against mocks and the adapters replaced.
//!
//! Mainnet is deliberately not representable: see [`network::Network`].

pub mod buyer;
pub mod clock;
pub mod error;
pub mod evr;
pub mod keys;
pub mod ln;
pub mod network;
pub mod nostr;
pub mod protocol;
pub mod recovery;
pub mod seller;
pub mod store;

#[cfg(any(test, feature = "mock"))]
pub mod mock;

pub use error::{Error, Result};
pub use network::Network;

#[cfg(test)]
mod scenarios;
