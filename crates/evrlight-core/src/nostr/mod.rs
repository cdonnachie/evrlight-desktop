//! Nostr: identity, relays, and the EvrLight marketplace conventions.
//!
//! Nostr's job here is limited to four things: publishing and discovering
//! offers, showing who claims to be selling, carrying the two encrypted
//! messages exchanged before payment, and passing on buyers' price
//! suggestions (public wishes that commit nobody). It never carries keys, invoices'
//! preimages, wallet credentials or anything that moves money. Every decision
//! that matters to funds is made from the chain and the Lightning node, never
//! from a Nostr event.
//!
//! * [`signer`]  — who signs events (a local key today; the trait leaves room
//!   for remote signers).
//! * [`relay`]   — connections, subscriptions, de-duplication, reconnection.
//! * [`events`]  — the event formats and their validation.
//! * [`market`]  — glue: offer book, message routing to the swap engines.

pub mod events;
pub mod market;
pub mod relay;
pub mod signer;

pub use events::{OfferEvent, PriceSuggestion, Profile, StatusEvent};
pub use market::{MarketOffer, MarketSuggestion, Marketplace};
pub use relay::{RelayPool, RelayState, RelayStatus};
pub use signer::{EventDraft, LocalSigner, NostrSigner};
