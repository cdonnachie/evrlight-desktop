//! The marketplace adapter: an offer book fed by relays, and the routing of
//! encrypted messages between relays and the swap engines.
//!
//! This is the only place where Nostr and the swap engines meet. It
//! implements the engines' transport traits, and nothing in the engines knows
//! that Nostr exists.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use async_trait::async_trait;
use bitcoin::secp256k1::SecretKey;
use nostr::Event;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::buyer::{BuyerEngine, BuyerSwap, BuyerTransport};
use crate::clock::Clock;
use crate::error::{Error, Result};
use crate::keys::Seed;
use crate::network::Network;
use crate::nostr::events::{
    self, endorsement_tag, Endorsement, OfferEvent, PriceSuggestion, Profile, StatusEvent, SuggestionEvent, KIND_APP_DATA,
    KIND_PROFILE, MESSAGE_MAX_AGE_SECS,
};
use crate::nostr::relay::RelayPool;
use crate::nostr::signer::{LocalSigner, NostrSigner};
use crate::protocol::messages::{AcceptMessage, Reply};
use crate::protocol::offer::Offer;
use crate::seller::{Listing, SellerEngine, SellerTransport, StatusNote};
use crate::store::Store;

const MAX_BOOK_ENTRIES: usize = 2_000;
/// Profiles larger than this are still shown, but their full content is not
/// kept, so this application will not edit them.
const MAX_PROFILE_CONTENT: usize = 16 * 1024;
/// Price suggestions cost nothing to publish, so fewer are remembered.
const MAX_SUGGESTIONS: usize = 500;
/// Where this instance's own price suggestions are kept between runs.
const SUGGESTIONS_KV: &str = "price-suggestions";
/// Where an earlier build kept its single suggestion.
const SINGLE_SUGGESTION_KV: &str = "price-suggestion";
/// How many price suggestions (one per coin) this instance keeps going at once.
pub const MAX_OWN_SUGGESTIONS: usize = 10;

/// How far the seller identity named in an offer can be trusted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SellerLink {
    /// The offer is signed by the seller identity itself.
    SignedBySeller,
    /// The seller identity has published an endorsement of the offer's key
    /// (this application's own experimental format).
    Endorsed,
    /// The publisher merely names a seller. Anyone can do that.
    Claimed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Availability {
    Open,
    /// Not refreshed recently: the seller's computer is probably offline.
    Stale,
    Expired,
    Taken,
    /// A sale under this offer completed.
    Sold,
    Withdrawn,
}

/// An offer as shown in the marketplace.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MarketOffer {
    pub event: OfferEvent,
    pub availability: Availability,
    pub seller_link: SellerLink,
    pub seller_profile: Option<Profile>,
    /// Published by this application instance.
    pub mine: bool,
    pub sats_per_unit: f64,
    pub min_price_sats: Option<u64>,
    pub max_price_sats: Option<u64>,
    /// Seconds since the offer was last refreshed.
    pub age_secs: u64,
}

/// A buyer's price suggestion as shown to sellers. It is a wish that
/// anyone can publish under any key: not an offer, and not vetted.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MarketSuggestion {
    /// The key that signed it.
    pub publisher: String,
    pub suggestion: PriceSuggestion,
    pub sats_per_unit: f64,
    /// Published by this application instance.
    pub mine: bool,
    /// Seconds since it was last refreshed. Small for as long as the
    /// asker's application is running, however old the suggestion is.
    pub age_secs: u64,
    /// Seconds for which the asker says the suggestion has stood.
    pub asked_secs: u64,
    pub client: Option<String>,
}

/// One of this instance's own suggestions as kept between runs.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct StoredSuggestion {
    #[serde(flatten)]
    suggestion: PriceSuggestion,
    /// When it was first made with these terms. Zero if kept by a build that
    /// did not record it.
    #[serde(default)]
    since: u64,
}

#[derive(Default)]
struct Book {
    /// Newest offer per publisher key (the offer kind is replaceable).
    offers: HashMap<String, OfferEvent>,
    /// The newest status note about each offer id: id -> (publisher, status, when).
    /// Statuses by (offer id, the key that signed the note), holding
    /// (status, when). Keyed by author as well as offer so that a stranger's
    /// note cannot take the place of the seller's own.
    closed: HashMap<(String, String), (String, u64)>,
    profiles: HashMap<String, Profile>,
    /// The whole content of each profile above, as its owner published it.
    /// Needed to edit the identity's own profile without dropping fields
    /// this application does not know.
    profile_content: HashMap<String, String>,
    endorsements: HashMap<String, Endorsement>,
    /// Newest price suggestion per publisher key (replaceable, like offers),
    /// including cleared ones.
    suggestions: HashMap<String, SuggestionEvent>,
    /// Counts of events dropped, by reason, for diagnostics.
    dropped: HashMap<&'static str, u64>,
}

pub struct Marketplace {
    network: Network,
    pool: Arc<RelayPool>,
    clock: Arc<dyn Clock>,
    seed: Arc<Seed>,
    store: Arc<Store>,
    identity: RwLock<Option<Arc<dyn NostrSigner>>>,
    buyer: OnceLock<Arc<BuyerEngine>>,
    seller: OnceLock<Arc<SellerEngine>>,
    book: Mutex<Book>,
    /// Listing keys covered by the endorsement we last published.
    endorsed: Mutex<Vec<String>>,
    /// Timestamp of the price suggestion we last sent.
    last_suggestion_at: Mutex<u64>,
}

impl Marketplace {
    pub fn new(network: Network, pool: Arc<RelayPool>, store: Arc<Store>, seed: Arc<Seed>, clock: Arc<dyn Clock>) -> Arc<Self> {
        Arc::new(Marketplace {
            network,
            pool,
            clock,
            seed,
            store,
            identity: RwLock::new(None),
            buyer: OnceLock::new(),
            seller: OnceLock::new(),
            book: Mutex::new(Book::default()),
            endorsed: Mutex::new(Vec::new()),
            last_suggestion_at: Mutex::new(0),
        })
    }

    pub fn attach_buyer(&self, engine: Arc<BuyerEngine>) {
        let _ = self.buyer.set(engine);
    }

    pub fn attach_seller(&self, engine: Arc<SellerEngine>) {
        let _ = self.seller.set(engine);
    }

    /// Set (or clear) the identity used for the seller's profile and endorsement.
    pub fn set_identity(&self, signer: Option<Arc<dyn NostrSigner>>) {
        *self.identity.write().unwrap() = signer;
        self.endorsed.lock().unwrap().clear();
        // Start (or stop) following the identity's own profile.
        self.refresh_subscriptions();
    }

    pub fn identity_pubkey(&self) -> Option<String> {
        self.identity.read().unwrap().as_ref().map(|s| s.public_key())
    }

    pub fn pool(&self) -> &Arc<RelayPool> {
        &self.pool
    }

    fn now(&self) -> u64 {
        self.clock.now()
    }

    fn listing_signer(&self, listing: &Listing) -> LocalSigner {
        LocalSigner::from_secret_key(&self.seed.listing_nostr_key(&listing.id))
    }

    fn drop_count(&self, reason: &'static str) {
        *self.book.lock().unwrap().dropped.entry(reason).or_default() += 1;
    }

    pub fn dropped_counts(&self) -> HashMap<String, u64> {
        self.book.lock().unwrap().dropped.iter().map(|(k, v)| (k.to_string(), *v)).collect()
    }

    /// Start consuming relay events. Returns the task handle.
    pub fn start(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        let me = self.clone();
        let mut rx = self.pool.events();
        self.refresh_subscriptions();
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(incoming) => me.handle_event(&incoming.event).await,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => break,
                }
            }
        })
    }

    /// Keys this instance must receive messages for: every active listing and
    /// every purchase still waiting on the seller.
    fn inbox_keys(&self) -> Vec<String> {
        let mut keys: Vec<String> = self.store.list_active::<Listing>().unwrap_or_default().into_iter().map(|l| l.nostr_pubkey).collect();
        keys.extend(self.store.list_active::<BuyerSwap>().unwrap_or_default().into_iter().map(|s| s.nostr_pubkey));
        keys.sort();
        keys.dedup();
        keys
    }

    /// Re-issue subscriptions to match current listings, purchases and known sellers.
    pub fn refresh_subscriptions(&self) {
        let now = self.now();
        self.pool.subscribe(
            "market",
            vec![json!({
                "kinds": [self.network.offer_kind(), self.network.status_kind(), self.network.suggestion_kind()],
                "since": now.saturating_sub(3600),
            })],
        );
        let keys = self.inbox_keys();
        if keys.is_empty() {
            self.pool.unsubscribe("inbox");
        } else {
            self.pool.subscribe(
                "inbox",
                vec![json!({ "kinds": [self.network.dm_kind()], "#p": keys, "since": now.saturating_sub(MESSAGE_MAX_AGE_SECS) })],
            );
        }
        // The identity's own profile, wherever it was last edited.
        match self.identity_pubkey() {
            Some(me) => self.pool.subscribe("me", vec![json!({ "kinds": [KIND_PROFILE], "authors": [me] })]),
            None => self.pool.unsubscribe("me"),
        }
        let sellers: Vec<String> = {
            let book = self.book.lock().unwrap();
            let mut s: Vec<String> = book.offers.values().map(|o| o.offer.seller_pubkey.clone()).collect();
            s.sort();
            s.dedup();
            s.truncate(500);
            s
        };
        if sellers.is_empty() {
            self.pool.unsubscribe("people");
        } else {
            self.pool.subscribe(
                "people",
                vec![
                    json!({ "kinds": [KIND_PROFILE], "authors": sellers }),
                    json!({ "kinds": [KIND_APP_DATA], "authors": sellers, "#d": [endorsement_tag(self.network)] }),
                ],
            );
        }
    }

    /// Process one verified event from a relay. Public so tests (and a future
    /// "paste an offer link" feature) can feed events directly.
    pub async fn handle_event(&self, event: &Event) {
        let kind = event.kind.as_u16();
        let now = self.now();
        if kind == self.network.offer_kind() {
            match events::parse_offer(event, self.network, now) {
                Ok(offer) => self.record_offer(offer),
                Err(_) => self.drop_count("invalid offer"),
            }
        } else if kind == self.network.status_kind() {
            match events::parse_status(event, self.network, now) {
                Ok(status) => self.record_status(status),
                Err(_) => self.drop_count("invalid status"),
            }
        } else if kind == self.network.suggestion_kind() {
            match events::parse_suggestion(event, self.network, now) {
                Ok(suggestion) => self.record_suggestion(suggestion),
                Err(_) => self.drop_count("invalid suggestion"),
            }
        } else if kind == self.network.dm_kind() {
            if let Err(e) = self.route_message(event).await {
                tracing::debug!("message ignored: {e}");
                self.drop_count("ignored message");
            }
        } else if kind == KIND_PROFILE {
            if let Ok(profile) = events::parse_profile(event, now) {
                let mut book = self.book.lock().unwrap();
                let newer = book.profiles.get(&profile.pubkey).is_none_or(|p| p.updated_at <= profile.updated_at);
                if newer {
                    if event.content.len() <= MAX_PROFILE_CONTENT {
                        book.profile_content.insert(profile.pubkey.clone(), event.content.clone());
                    } else {
                        book.profile_content.remove(&profile.pubkey);
                    }
                    book.profiles.insert(profile.pubkey.clone(), profile);
                }
            }
        } else if kind == KIND_APP_DATA {
            if let Ok(e) = events::parse_endorsement(event, self.network, now) {
                let mut book = self.book.lock().unwrap();
                let newer = book.endorsements.get(&e.seller).is_none_or(|p| p.created_at <= e.created_at);
                if newer {
                    book.endorsements.insert(e.seller.clone(), e);
                }
            }
        }
    }

    fn record_offer(&self, offer: OfferEvent) {
        let new_seller = {
            let mut book = self.book.lock().unwrap();
            // Replaceable semantics: an older event never overwrites a newer one,
            // whatever order relays deliver them in.
            if book.offers.get(&offer.publisher).is_some_and(|existing| existing.created_at > offer.created_at) {
                *book.dropped.entry("superseded offer").or_default() += 1;
                return;
            }
            let new_seller = !book.offers.values().any(|o| o.offer.seller_pubkey == offer.offer.seller_pubkey);
            if book.offers.len() >= MAX_BOOK_ENTRIES && !book.offers.contains_key(&offer.publisher) {
                if let Some(oldest) = book.offers.values().min_by_key(|o| o.created_at).map(|o| o.publisher.clone()) {
                    book.offers.remove(&oldest);
                }
            }
            book.offers.insert(offer.publisher.clone(), offer);
            new_seller
        };
        if new_seller {
            self.refresh_subscriptions();
        }
    }

    fn record_status(&self, status: StatusEvent) {
        let mut book = self.book.lock().unwrap();
        // Every status is remembered, not only "taken" and "withdrawn": the
        // status kind is replaceable, so on a relay a later note (paid,
        // settled, never paid) takes the place of "offer_taken", and anyone
        // who connects afterwards is shown only that later note.
        //
        // Remembered under its author as well as its offer. Only the note
        // from the key that published the offer counts (see `describe`), so a
        // stranger cannot replace the seller's own note with a newer one and
        // make a sold or withdrawn offer look open again. A status that
        // arrives before its offer still applies.
        let key = (status.offer_id, status.publisher);
        if book.closed.get(&key).is_some_and(|(_, at)| *at > status.created_at) {
            *book.dropped.entry("superseded status").or_default() += 1;
            return;
        }
        if book.closed.len() >= 10 * MAX_BOOK_ENTRIES && !book.closed.contains_key(&key) {
            // Drop the oldest one rather than all of them: a flood of notes
            // about offers nobody holds must not push out the ones that count.
            if let Some(oldest) = book.closed.iter().min_by_key(|(_, (_, at))| *at).map(|(k, _)| k.clone()) {
                book.closed.remove(&oldest);
            }
        }
        book.closed.insert(key, (status.status, status.created_at));
    }

    fn record_suggestion(&self, suggestion: SuggestionEvent) {
        let mut book = self.book.lock().unwrap();
        // Replaceable, like offers. A cleared suggestion is remembered too,
        // so that an older copy arriving late cannot bring the wish back.
        if book.suggestions.get(&suggestion.publisher).is_some_and(|existing| existing.created_at > suggestion.created_at) {
            *book.dropped.entry("superseded suggestion").or_default() += 1;
            return;
        }
        if book.suggestions.len() >= MAX_SUGGESTIONS && !book.suggestions.contains_key(&suggestion.publisher) {
            if let Some(oldest) = book.suggestions.values().min_by_key(|s| s.created_at).map(|s| s.publisher.clone()) {
                book.suggestions.remove(&oldest);
            }
        }
        book.suggestions.insert(suggestion.publisher.clone(), suggestion);
    }

    async fn route_message(&self, event: &Event) -> Result<()> {
        let now = self.now();
        let recipients: Vec<String> = event
            .tags
            .iter()
            .map(|t| t.as_slice())
            .filter(|t| t.len() >= 2 && t[0] == "p")
            .map(|t| t[1].clone())
            .collect();
        for recipient in recipients {
            // A message to one of our listings: a buyer taking an offer.
            if let Some(listing) = self.store.find_by_index::<Listing>(&recipient)?.into_iter().next() {
                let Some(seller) = self.seller.get() else { return Err(Error::internal("no seller engine")) };
                let signer = self.listing_signer(&listing);
                let (from, text) = events::open_message(&signer, event, self.network, now).await?;
                if !self.store.mark_seen(&event.id.to_hex(), now)? {
                    return Ok(());
                }
                let message = AcceptMessage::from_json(&text)?;
                seller.handle_accept(&listing.id, &from, message).await?;
                return Ok(());
            }
            // A message to one of our purchases: the seller's reply.
            let swaps: Vec<BuyerSwap> = self.store.list_active()?;
            if let Some(swap) = swaps.into_iter().find(|s| s.nostr_pubkey == recipient) {
                let Some(buyer) = self.buyer.get() else { return Err(Error::internal("no buyer engine")) };
                // Only the key that published the offer may answer for it.
                if event.pubkey.to_hex() != swap.service_pubkey {
                    return Err(Error::validation("reply is not from the offer's publisher"));
                }
                let nonce: [u8; 32] = hex::decode(&swap.nonce)?.try_into().map_err(|_| Error::internal("corrupt nonce"))?;
                let secrets = self.seed.buyer_secrets(&nonce);
                let signer = LocalSigner::from_secret_key(&secrets.nostr_key);
                let (_, text) = events::open_message(&signer, event, self.network, now).await?;
                if !self.store.mark_seen(&event.id.to_hex(), now)? {
                    return Ok(());
                }
                buyer.handle_reply(&swap.id, Reply::from_wire(&text)?).await?;
                return Ok(());
            }
        }
        Err(Error::validation("message is not for any current listing or purchase"))
    }

    fn describe(&self, book: &Book, offer: &OfferEvent, mine: &[String], now: u64) -> MarketOffer {
        // Only what the offer's own publisher said about it.
        let closed = book.closed.get(&(offer.offer.offer_id.clone(), offer.publisher.clone()));
        let from_status = closed.and_then(|(status, at)| match events::status_meaning(status) {
            events::StatusMeaning::Withdrawn => Some(Availability::Withdrawn),
            events::StatusMeaning::Sold => Some(Availability::Sold),
            // A seller who has put the very same offer up again since the
            // note has an offer event newer than it, and that wins.
            events::StatusMeaning::Taken if *at >= offer.created_at => Some(Availability::Taken),
            events::StatusMeaning::Taken | events::StatusMeaning::StillOpen => None,
        });
        let availability = match from_status {
            Some(availability) => availability,
            None if offer.is_expired(now) => Availability::Expired,
            None if offer.is_stale(now) => Availability::Stale,
            None => Availability::Open,
        };
        let seller = &offer.offer.seller_pubkey;
        let seller_link = if *seller == offer.publisher {
            SellerLink::SignedBySeller
        } else if book.endorsements.get(seller).is_some_and(|e| e.listing_keys.contains(&offer.publisher)) {
            SellerLink::Endorsed
        } else {
            SellerLink::Claimed
        };
        MarketOffer {
            availability,
            seller_link,
            // A profile is only attached when the identity link is real;
            // otherwise a publisher could borrow someone else's name.
            seller_profile: if seller_link == SellerLink::Claimed { None } else { book.profiles.get(seller).cloned() },
            mine: mine.contains(&offer.publisher),
            sats_per_unit: offer.offer.sats_per_unit(),
            min_price_sats: offer.offer.price(offer.offer.asset_min_amount).ok().map(|p| p.total_sats),
            max_price_sats: offer.offer.price(offer.offer.asset_max_amount).ok().map(|p| p.total_sats),
            age_secs: now.saturating_sub(offer.created_at),
            event: offer.clone(),
        }
    }

    /// The current offer book, newest first.
    pub fn offers(&self) -> Vec<MarketOffer> {
        let now = self.now();
        let mine: Vec<String> = self.store.list::<Listing>().unwrap_or_default().into_iter().map(|l| l.nostr_pubkey).collect();
        let book = self.book.lock().unwrap();
        let mut out: Vec<MarketOffer> = book.offers.values().map(|o| self.describe(&book, o, &mine, now)).collect();
        out.sort_by(|a, b| b.event.created_at.cmp(&a.event.created_at).then(a.event.publisher.cmp(&b.event.publisher)));
        out
    }

    pub fn offer_by_publisher(&self, publisher: &str) -> Option<MarketOffer> {
        self.offers().into_iter().find(|o| o.event.publisher == publisher)
    }

    pub fn profile(&self, pubkey: &str) -> Option<Profile> {
        self.book.lock().unwrap().profiles.get(pubkey).cloned()
    }

    fn suggestion_signer(&self, coin: &str) -> LocalSigner {
        LocalSigner::from_secret_key(&self.seed.suggestion_nostr_key(coin))
    }

    /// The key this instance's price suggestion for `coin` is published under.
    pub fn suggestion_pubkey(&self, coin: &str) -> String {
        self.suggestion_signer(coin).public_key()
    }

    /// Price suggestions that are still being refreshed, newest first. They
    /// are other people's unbacked wishes; nothing here is acted on.
    pub fn suggestions(&self) -> Vec<MarketSuggestion> {
        let now = self.now();
        // Ours are the ones signed by the key for a coin we are asking for.
        let my_keys: HashMap<String, String> = self.my_suggestions().into_iter().map(|s| (self.suggestion_pubkey(&s.coin), s.coin)).collect();
        let book = self.book.lock().unwrap();
        let mut out: Vec<MarketSuggestion> = book
            .suggestions
            .values()
            .filter(|event| !event.is_stale(now))
            .filter_map(|event| {
                let suggestion = event.suggestion.clone()?;
                Some(MarketSuggestion {
                    publisher: event.publisher.clone(),
                    sats_per_unit: suggestion.sats_per_unit(),
                    mine: my_keys.get(&event.publisher) == Some(&suggestion.coin),
                    suggestion,
                    age_secs: now.saturating_sub(event.created_at),
                    asked_secs: now.saturating_sub(event.asked_at),
                    client: event.client.clone(),
                })
            })
            .collect();
        out.sort_by(|a, b| a.age_secs.cmp(&b.age_secs).then(a.publisher.cmp(&b.publisher)));
        out
    }

    /// The price suggestions this instance is broadcasting: at most one per
    /// coin, in coin order.
    pub fn my_suggestions(&self) -> Vec<PriceSuggestion> {
        self.stored_suggestions().into_iter().map(|s| s.suggestion).collect()
    }

    /// The same, each with the time it was first made.
    fn stored_suggestions(&self) -> Vec<StoredSuggestion> {
        let stored: Vec<StoredSuggestion> = match self.store.kv_get(SUGGESTIONS_KV).ok().flatten() {
            Some(raw) => serde_json::from_str(&raw).unwrap_or_default(),
            // An earlier build kept one suggestion; carry it over.
            None => self
                .store
                .kv_get(SINGLE_SUGGESTION_KV)
                .ok()
                .flatten()
                .and_then(|raw| serde_json::from_str::<StoredSuggestion>(&raw).ok())
                .into_iter()
                .collect(),
        };
        let mut out: Vec<StoredSuggestion> = stored.into_iter().filter(|s| s.suggestion.check().is_ok()).collect();
        out.sort_by(|a, b| a.suggestion.coin.cmp(&b.suggestion.coin));
        out.dedup_by(|a, b| a.suggestion.coin == b.suggestion.coin);
        out.truncate(MAX_OWN_SUGGESTIONS);
        out
    }

    fn save_suggestions(&self, list: &[StoredSuggestion]) -> Result<()> {
        self.store.kv_set(SUGGESTIONS_KV, &serde_json::to_string(list)?)
    }

    /// Sign and send the suggestion for `coin`, standing since `since` (or,
    /// with `None`, the event that clears it). Returns how many relays accepted it.
    async fn send_suggestion(&self, coin: &str, suggestion: Option<&PriceSuggestion>, since: u64) -> Result<usize> {
        // A replaceable event only replaces an older one, so two sent within
        // the same second are given different times.
        let at = {
            let mut last = self.last_suggestion_at.lock().unwrap();
            *last = self.now().max(*last + 1);
            *last
        };
        let event = self.suggestion_signer(coin).sign(events::suggestion_draft_since(self.network, suggestion, since, at)).await?;
        // Relays do not echo our own events back, so record it directly.
        if let Ok(parsed) = events::parse_suggestion(&event, self.network, at) {
            self.record_suggestion(parsed);
        }
        Ok(self.pool.publish(&event).await?.accepted.len())
    }

    /// Start broadcasting a price suggestion. It replaces an earlier one for
    /// the same coin and leaves those for other coins alone. Returns how many
    /// relays accepted it now; it is kept and re-sent by
    /// [`Self::resend_suggestions`] either way.
    pub async fn publish_suggestion(&self, suggestion: PriceSuggestion) -> Result<usize> {
        suggestion.check()?;
        let mut list = self.stored_suggestions();
        // Asking for the same thing again does not make it a new wish; a
        // changed price or quantity does.
        let mut entry = StoredSuggestion { suggestion: suggestion.clone(), since: self.now() };
        match list.iter().position(|s| s.suggestion.coin == suggestion.coin) {
            Some(i) => {
                if list[i].suggestion == suggestion && list[i].since > 0 {
                    entry.since = list[i].since;
                }
                list[i] = entry.clone();
            }
            None if list.len() >= MAX_OWN_SUGGESTIONS => {
                return Err(Error::validation(format!(
                    "at most {MAX_OWN_SUGGESTIONS} price suggestions can be kept going at once; stop one of them first"
                )));
            }
            None => list.push(entry.clone()),
        }
        self.save_suggestions(&list)?;
        self.send_suggestion(&suggestion.coin, Some(&suggestion), entry.since).await
    }

    /// Stop broadcasting the suggestion for `coin`. Tells relays it is
    /// cleared; where that does not arrive, it lapses by itself once it is no
    /// longer refreshed.
    pub async fn clear_suggestion(&self, coin: &str) -> Result<()> {
        let mut list = self.stored_suggestions();
        let before = list.len();
        list.retain(|s| s.suggestion.coin != coin);
        if list.len() == before {
            return Ok(());
        }
        self.save_suggestions(&list)?;
        self.send_suggestion(coin, None, 0).await?;
        Ok(())
    }

    /// Send every stored suggestion again so that none goes stale. Returns
    /// how many there were.
    pub async fn resend_suggestions(&self) -> Result<usize> {
        let mut list = self.stored_suggestions();
        // One kept by a build that did not record when it was made counts from now.
        if list.iter().any(|s| s.since == 0) {
            let now = self.now();
            list.iter_mut().filter(|s| s.since == 0).for_each(|s| s.since = now);
            self.save_suggestions(&list)?;
        }
        for entry in &list {
            self.send_suggestion(&entry.suggestion.coin, Some(&entry.suggestion), entry.since).await?;
        }
        Ok(list.len())
    }

    /// The identity's own profile, as last seen on the relays or published
    /// from here. `None` without an identity or before any profile is known.
    pub fn own_profile(&self) -> Option<Profile> {
        let me = self.identity_pubkey()?;
        self.book.lock().unwrap().profiles.get(&me).cloned()
    }

    /// Publish the identity's profile with a new name and description. The
    /// rest of the profile, as far as it is known, is kept as it is.
    pub async fn publish_profile(&self, name: &str, about: &str) -> Result<()> {
        let identity = self.identity.read().unwrap().clone().ok_or_else(|| Error::config("no Nostr identity is set up"))?;
        let me = identity.public_key();
        let (existing, last_changed) = {
            let book = self.book.lock().unwrap();
            let known = book.profiles.get(&me).map(|p| p.updated_at);
            let content = book.profile_content.get(&me).cloned();
            if known.is_some() && content.is_none() {
                // Publishing would replace it with name and description alone.
                return Err(Error::validation("this identity's profile is too large for this application to edit without losing parts of it"));
            }
            (content, known.unwrap_or(0))
        };
        // A replaceable event only replaces an older one.
        let at = self.now().max(last_changed + 1);
        let event = identity.sign(events::profile_draft(existing.as_deref(), name, about, at)).await?;
        self.pool.publish(&event).await?;
        // Relays do not echo our own events back, so record it directly.
        if let Ok(profile) = events::parse_profile(&event, at) {
            let mut book = self.book.lock().unwrap();
            book.profile_content.insert(me.clone(), event.content.clone());
            book.profiles.insert(me, profile);
        }
        Ok(())
    }

    /// Publish the endorsement naming every active listing key, if it changed.
    async fn ensure_endorsement(&self, including: &str) -> Result<()> {
        let Some(identity) = self.identity.read().unwrap().clone() else { return Ok(()) };
        let mut keys: Vec<String> = self.store.list_active::<Listing>()?.into_iter().map(|l| l.nostr_pubkey).collect();
        keys.push(including.to_string());
        keys.sort();
        keys.dedup();
        if *self.endorsed.lock().unwrap() == keys {
            return Ok(());
        }
        let event = identity.sign(events::endorsement_draft(self.network, &keys, self.now())).await?;
        self.pool.publish(&event).await?;
        *self.endorsed.lock().unwrap() = keys;
        Ok(())
    }
}

#[async_trait]
impl BuyerTransport for Marketplace {
    async fn send_accept(&self, swap: &BuyerSwap, nostr_key: &SecretKey, message: &AcceptMessage) -> Result<()> {
        // Listen for the answer before asking the question.
        self.refresh_subscriptions();
        let signer = LocalSigner::from_secret_key(nostr_key);
        let event = events::seal_message(&signer, self.network, &swap.service_pubkey, &message.to_json(), self.now()).await?;
        self.pool.publish(&event).await?;
        Ok(())
    }
}

#[async_trait]
impl SellerTransport for Marketplace {
    async fn publish_offer(&self, listing: &Listing, offer: &Offer) -> Result<Option<String>> {
        self.refresh_subscriptions();
        let signer = self.listing_signer(listing);
        let event = signer.sign(events::offer_draft(offer, self.now(), listing.expires_at)).await?;
        self.pool.publish(&event).await?;
        if let Err(e) = self.ensure_endorsement(&listing.nostr_pubkey).await {
            tracing::warn!("could not publish the listing-key endorsement: {e}");
        }
        // Show our own listing in our own offer book without waiting for an echo.
        if let Ok(parsed) = events::parse_offer(&event, self.network, self.now()) {
            self.record_offer(parsed);
        }
        Ok(Some(event.id.to_hex()))
    }

    async fn publish_status(&self, listing: &Listing, offer: &Offer, note: StatusNote, _buyer_pubkey: Option<&str>) -> Result<()> {
        let signer = self.listing_signer(listing);
        let event = signer.sign(events::status_draft(offer, listing.last_event_id.as_deref(), note, self.now())).await?;
        if let Ok(parsed) = events::parse_status(&event, self.network, self.now()) {
            self.record_status(parsed);
        }
        self.pool.publish(&event).await?;
        if note == StatusNote::OfferWithdrawn {
            if let Some(id) = &listing.last_event_id {
                let deletion = signer.sign(events::deletion_draft(id, self.network.offer_kind(), self.now())).await?;
                let _ = self.pool.publish(&deletion).await;
            }
        }
        Ok(())
    }

    async fn send_reply(&self, listing: &Listing, buyer_pubkey: &str, reply: &Reply) -> Result<()> {
        let signer = self.listing_signer(listing);
        let event = events::seal_message(&signer, self.network, buyer_pubkey, &reply.to_wire(), self.now()).await?;
        self.pool.publish(&event).await?;
        Ok(())
    }

    /// A plain note, signed by the seller identity itself, that any Nostr
    /// client shows. It is the same event however often it is built, so
    /// calling this again after a failure cannot post a second note.
    async fn announce_listing(&self, listing: &Listing) -> Result<Option<String>> {
        let identity = self.identity.read().unwrap().clone().ok_or_else(|| Error::config("no Nostr identity is set up"))?;
        if identity.public_key() != listing.seller_pubkey {
            return Err(Error::config("the listing names a different identity from the one set up now"));
        }
        let draft = events::announcement_draft(
            listing.network,
            &listing.asset_name,
            listing.min_quantity,
            listing.max_quantity,
            listing.sats_per_unit,
            listing.created_at,
            listing.expires_at,
            events::buy_link(listing.network, &listing.asset_name, &listing.seller_pubkey).as_deref(),
        );
        let event = identity.sign(draft).await?;
        self.pool.publish(&event).await?;
        Ok(Some(event.id.to_hex()))
    }

    async fn retract_announcement(&self, listing: &Listing, announcement_id: &str) -> Result<()> {
        let identity = self.identity.read().unwrap().clone().ok_or_else(|| Error::config("no Nostr identity is set up"))?;
        // A relay accepts a deletion request from anybody but acts on it only
        // for the key that signed the note. Signing with a different identity
        // would be published, accepted, and do nothing at all, so refuse it
        // here instead of recording a retraction that never happened.
        if identity.public_key() != listing.seller_pubkey {
            return Err(Error::config(
                "the public note was signed by a different Nostr identity from the one set up now, so it cannot be taken down",
            ));
        }
        let deletion = identity.sign(events::deletion_draft(announcement_id, events::KIND_NOTE, self.now())).await?;
        // Not delivered is not done: the caller tries again later. `publish`
        // is an error of its own when no relay took it.
        self.pool.publish(&deletion).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buyer::{BuyerConfig, BuyerState};
    use crate::clock::ManualClock;
    use crate::evr::{Address, COIN};
    use crate::ln::InvoiceState;
    use crate::mock::{MockChain, MockLightning, MockWallet};
    use crate::nostr::events::CLIENT_TAG;
    use crate::nostr::relay::testing::TestRelay;
    use crate::nostr::signer::EventDraft;
    use crate::seller::{ListingStatus, NewListing, SellerConfig, SellerState, SellerSwap};
    use std::time::Duration;

    const NET: Network = Network::Testnet;
    const T0: u64 = 1_795_000_000;

    struct Party {
        market: Arc<Marketplace>,
        store: Arc<Store>,
        pool: Arc<RelayPool>,
    }

    struct Net {
        clock: ManualClock,
        chain: Arc<MockChain>,
        ln: Arc<MockLightning>,
        wallet: Arc<MockWallet>,
        relays: Vec<Arc<TestRelay>>,
        seller: Party,
        seller_engine: Arc<SellerEngine>,
        seller_identity: Arc<LocalSigner>,
        buyer: Party,
        buyer_engine: Arc<BuyerEngine>,
        dest: Address,
    }

    async fn party(clock: &ManualClock, relays: &[Arc<TestRelay>], seed: u8) -> (Party, Arc<Seed>) {
        let pool = RelayPool::new();
        pool.set_relays(&relays.iter().map(|r| r.url.clone()).collect::<Vec<_>>()).unwrap();
        for _ in 0..100 {
            if pool.connected_count() == relays.len() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(pool.connected_count(), relays.len());
        let store = Arc::new(Store::open_in_memory().unwrap());
        let seed = Arc::new(Seed::from_hex(&hex::encode([seed; 32])).unwrap());
        let market = Marketplace::new(NET, pool.clone(), store.clone(), seed.clone(), Arc::new(clock.clone()));
        market.start();
        (Party { market, store, pool }, seed)
    }

    impl Net {
        async fn new(relay_count: usize) -> Net {
            let clock = ManualClock::new(T0);
            let mut relays = Vec::new();
            for _ in 0..relay_count {
                relays.push(TestRelay::start().await);
            }
            let chain = Arc::new(MockChain::new(NET, 1_000_000));
            let ln = Arc::new(MockLightning::new(NET, Arc::new(clock.clone())));
            let wallet = Arc::new(MockWallet::new(chain.clone(), SecretKey::from_slice(&[0x51; 32]).unwrap(), NET));
            for _ in 0..3 {
                chain.fund_evr(&wallet.address(), 10 * COIN);
            }
            chain.fund_asset(&wallet.address(), "TICKET", 100 * COIN, 0);
            chain.mine(1);

            let (seller, seller_seed) = party(&clock, &relays, 0x11).await;
            let seller_identity = Arc::new(LocalSigner::generate());
            seller.market.set_identity(Some(seller_identity.clone()));
            let seller_engine = Arc::new(SellerEngine::new(
                SellerConfig::new(NET),
                seller.store.clone(),
                chain.clone(),
                wallet.clone(),
                ln.clone(),
                seller.market.clone(),
                seller_seed,
                Arc::new(clock.clone()),
            ));
            seller.market.attach_seller(seller_engine.clone());

            let (buyer, buyer_seed) = party(&clock, &relays, 0x22).await;
            let buyer_engine = Arc::new(BuyerEngine::new(
                BuyerConfig::new(NET),
                buyer.store.clone(),
                chain.clone(),
                buyer.market.clone(),
                buyer_seed,
                Arc::new(clock.clone()),
            ));
            buyer.market.attach_buyer(buyer_engine.clone());
            let dest = Address::p2pkh_from_pubkey(&crate::keys::public_key_of(&SecretKey::from_slice(&[0x61; 32]).unwrap()), NET);
            Net { clock, chain, ln, wallet, relays, seller, seller_engine, seller_identity, buyer, buyer_engine, dest }
        }

        fn new_listing(&self) -> NewListing {
            NewListing {
                asset_name: "TICKET".into(),
                min_quantity: 1.0,
                max_quantity: 10.0,
                sats_per_unit: 1000.0,
                evr_bundle_amount: 1.0,
                evr_bundle_price_sats: 1.0,
                reference_page_compatible: true,
                valid_for_secs: None,
                announce: false,
                seller_pubkey: self.seller_identity.public_key(),
            }
        }

        async fn list(&self) -> Listing {
            self.seller_engine.create_listing(self.new_listing()).await.unwrap()
        }

        /// Wait until `check` holds, letting relay traffic flow.
        async fn until(&self, what: &str, check: impl Fn() -> bool) {
            for _ in 0..150 {
                if check() {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            panic!("timed out waiting for: {what}");
        }

        async fn buyer_sees(&self, listing: &Listing) -> MarketOffer {
            let key = listing.nostr_pubkey.clone();
            self.until("the buyer to see the listing", || self.buyer.market.offer_by_publisher(&key).is_some()).await;
            self.buyer.market.offer_by_publisher(&key).unwrap()
        }

        fn buyer_swap(&self, id: &str) -> BuyerSwap {
            self.buyer.store.require(id).unwrap()
        }

        fn seller_swaps(&self) -> Vec<SellerSwap> {
            self.seller.store.list().unwrap()
        }
    }

    #[tokio::test]
    async fn purchase_over_relays_from_listing_to_delivery() {
        let n = Net::new(2).await;
        let listing = n.list().await;
        let seen = n.buyer_sees(&listing).await;
        assert_eq!(seen.availability, Availability::Open);
        assert_eq!(seen.event.offer.asset_name, "TICKET");
        assert_eq!(seen.sats_per_unit, 1000.0);
        assert_eq!(seen.min_price_sats, Some(1002));
        assert_eq!(seen.event.client.as_deref(), Some(CLIENT_TAG));
        assert!(!seen.mine);
        assert!(n.seller.market.offer_by_publisher(&listing.nostr_pubkey).unwrap().mine);

        let swap = n
            .buyer_engine
            .start_purchase(seen.event.offer.clone(), &seen.event.publisher, 3.0, &n.dest.to_string())
            .await
            .unwrap();
        let id = swap.id.clone();
        n.until("the invoice to arrive", || n.buyer_swap(&id).state == BuyerState::WaitingForPayment).await;
        let swap = n.buyer_swap(&id);
        assert_eq!(swap.invoice.as_ref().unwrap().amount_sats, 3002);
        // Two relays carried the request; exactly one invoice and one sale exist.
        assert_eq!(n.ln.invoice_count(), 1);
        assert_eq!(n.seller_swaps().len(), 1);

        // Other buyers see the offer as taken.
        let key = listing.nostr_pubkey.clone();
        n.until("the offer to show as taken", || {
            n.buyer.market.offer_by_publisher(&key).is_some_and(|o| o.availability == Availability::Taken)
        })
        .await;

        assert!(n.ln.pay_in_full(&swap.htlc.payment_hash));
        n.seller_engine.tick().await;
        n.chain.mine(1);
        n.buyer_engine.tick().await;
        assert_eq!(n.buyer_swap(&id).state, BuyerState::Claiming);
        n.seller_engine.tick().await;
        assert_eq!(n.seller_swaps()[0].state, SellerState::Completed);
        assert_eq!(n.ln.state_of(&swap.htlc.payment_hash), Some(InvoiceState::Settled));
        n.chain.mine(1);
        n.buyer_engine.tick().await;
        assert_eq!(n.buyer_swap(&id).state, BuyerState::Completed);
        assert_eq!(n.chain.asset_balance(&n.dest, "TICKET"), 3 * COIN);

        // The listing reopens under a new offer, visible to buyers as open again.
        n.seller_engine.tick().await;
        n.until("the reopened offer", || {
            n.buyer.market.offer_by_publisher(&key).is_some_and(|o| o.availability == Availability::Open && o.event.offer.offer_id != swap.offer.offer_id)
        })
        .await;
    }

    #[tokio::test]
    async fn price_suggestions_reach_sellers_stay_fresh_and_can_be_withdrawn() {
        use crate::nostr::events::SUGGESTION_STALE_SECS;
        let n = Net::new(2).await;
        assert!(n.buyer.market.my_suggestions().is_empty());
        assert_eq!(n.buyer.market.resend_suggestions().await.unwrap(), 0, "nothing to re-send yet");
        n.buyer.market.clear_suggestion("TICKET").await.unwrap();
        assert!(n.relays[0].stored().iter().all(|e| e["kind"] != 10044), "clearing nothing publishes nothing");

        let wish = PriceSuggestion { coin: "TICKET".into(), exchange_rate: 125_000.0, qty: 5.0 };
        assert_eq!(n.buyer.market.publish_suggestion(wish.clone()).await.unwrap(), 2, "both relays took it");
        assert_eq!(n.buyer.market.my_suggestions(), vec![wish.clone()]);
        n.until("the seller to see the suggestion", || n.seller.market.suggestions().len() == 1).await;
        let seen = n.seller.market.suggestions().remove(0);
        assert_eq!(seen.suggestion, wish);
        assert_eq!(seen.sats_per_unit, 800.0);
        assert!(!seen.mine);
        assert_eq!(seen.client.as_deref(), Some(CLIENT_TAG));
        // The buyer's own list marks it as theirs.
        let own = n.buyer.market.suggestions();
        assert!(own.len() == 1 && own[0].mine);
        // Its key is this instance's key for that coin, and nothing else's.
        assert_eq!(seen.publisher, n.buyer.market.suggestion_pubkey("TICKET"));
        assert_ne!(seen.publisher, n.buyer.market.suggestion_pubkey("COUPON"));
        assert_ne!(seen.publisher, n.seller.market.suggestion_pubkey("TICKET"));
        assert_ne!(Some(seen.publisher.clone()), n.seller.market.identity_pubkey());
        // On the relay it is exactly the reference's four fields.
        let raw = n.relays[0].stored().into_iter().find(|e| e["kind"] == 10044).unwrap();
        let content: serde_json::Value = serde_json::from_str(raw["content"].as_str().unwrap()).unwrap();
        assert_eq!(content.as_object().unwrap().keys().map(String::as_str).collect::<Vec<_>>(), ["coin", "exchange_rate", "qty", "time_utc"]);
        assert_eq!(content["exchange_rate"].to_string(), "125000");

        // A changed suggestion replaces the first, even within the same second.
        let more = PriceSuggestion { qty: 7.0, ..wish.clone() };
        n.buyer.market.publish_suggestion(more.clone()).await.unwrap();
        n.until("the replacement", || n.seller.market.suggestions().first().is_some_and(|s| s.suggestion.qty == 7.0)).await;
        assert_eq!(n.seller.market.suggestions().len(), 1);

        // Re-sending keeps it alive without making it look new: the seller is
        // told when it was last refreshed and, separately, how long it has stood.
        n.clock.advance(600);
        assert_eq!(n.buyer.market.resend_suggestions().await.unwrap(), 1);
        n.until("the re-sent suggestion", || n.seller.market.suggestions().first().is_some_and(|s| s.age_secs < 5)).await;
        let standing = n.seller.market.suggestions().remove(0);
        assert!(standing.age_secs < 5 && (598..=602).contains(&standing.asked_secs), "{standing:?}");
        // Asking for exactly the same again changes nothing about that...
        n.clock.advance(100);
        n.buyer.market.publish_suggestion(more.clone()).await.unwrap();
        n.until("the repeated suggestion", || n.seller.market.suggestions().first().is_some_and(|s| s.asked_secs >= 698)).await;
        assert!(n.seller.market.suggestions()[0].age_secs < 5);
        // ...while a changed price is a new wish.
        let dearer = PriceSuggestion { exchange_rate: 100_000.0, ..more.clone() };
        n.buyer.market.publish_suggestion(dearer).await.unwrap();
        n.until("the changed suggestion", || n.seller.market.suggestions().first().is_some_and(|s| s.sats_per_unit == 1000.0)).await;
        assert!(n.seller.market.suggestions()[0].asked_secs < 5);
        n.buyer.market.publish_suggestion(more.clone()).await.unwrap();

        // Not refreshed for a quarter of an hour: no longer shown to anyone.
        n.clock.advance(SUGGESTION_STALE_SECS + 5);
        assert!(n.seller.market.suggestions().is_empty());
        assert!(n.buyer.market.suggestions().is_empty());
        // It is still wanted, though, and re-sending brings it back.
        assert_eq!(n.buyer.market.my_suggestions(), vec![more.clone()]);
        assert_eq!(n.buyer.market.resend_suggestions().await.unwrap(), 1);
        n.until("the refreshed suggestion", || n.seller.market.suggestions().len() == 1).await;

        // Withdrawn: gone from the seller's list at once, and not re-sent.
        n.buyer.market.clear_suggestion("TICKET").await.unwrap();
        n.until("the suggestion to disappear", || n.seller.market.suggestions().is_empty()).await;
        assert!(n.buyer.market.suggestions().is_empty());
        assert!(n.buyer.market.my_suggestions().is_empty());
        assert_eq!(n.buyer.market.resend_suggestions().await.unwrap(), 0);

        // Out-of-range values are refused before anything is stored or sent.
        let sent = n.relays[0].stored().len();
        assert!(n.buyer.market.publish_suggestion(PriceSuggestion { exchange_rate: 0.0, ..wish.clone() }).await.is_err());
        assert!(n.buyer.market.my_suggestions().is_empty());
        assert_eq!(n.relays[0].stored().len(), sent);
    }

    #[tokio::test]
    async fn one_price_suggestion_per_asset_each_under_its_own_key() {
        let n = Net::new(1).await;
        let buyer = &n.buyer.market;
        let ticket = PriceSuggestion { coin: "TICKET".into(), exchange_rate: 125_000.0, qty: 5.0 };
        let coupon = PriceSuggestion { coin: "COUPON".into(), exchange_rate: 2_000_000.0, qty: 40.0 };
        buyer.publish_suggestion(ticket.clone()).await.unwrap();
        buyer.publish_suggestion(coupon.clone()).await.unwrap();
        // Both stand at once: a second asset does not replace the first.
        assert_eq!(buyer.my_suggestions(), vec![coupon.clone(), ticket.clone()], "in asset order");
        n.until("the seller to see both", || n.seller.market.suggestions().len() == 2).await;
        let seen = n.seller.market.suggestions();
        let keys: Vec<&str> = seen.iter().map(|s| s.publisher.as_str()).collect();
        assert_ne!(keys[0], keys[1], "nothing on the relay ties the two to one buyer");
        assert!(buyer.suggestions().iter().all(|s| s.mine));
        assert!(seen.iter().all(|s| !s.mine));

        // Changing one leaves the other exactly as it was.
        let cheaper = PriceSuggestion { exchange_rate: 200_000.0, ..ticket.clone() };
        buyer.publish_suggestion(cheaper.clone()).await.unwrap();
        n.until("the changed price", || n.seller.market.suggestions().iter().any(|s| s.sats_per_unit == 500.0)).await;
        assert_eq!(buyer.my_suggestions(), vec![coupon.clone(), cheaper.clone()]);
        assert_eq!(n.seller.market.suggestions().len(), 2);
        assert!(n.seller.market.suggestions().iter().any(|s| s.suggestion == coupon));

        // Stopping one leaves the other, and it goes on being re-sent.
        buyer.clear_suggestion("TICKET").await.unwrap();
        n.until("one to disappear", || n.seller.market.suggestions().len() == 1).await;
        assert_eq!(n.seller.market.suggestions()[0].suggestion, coupon);
        assert_eq!(buyer.my_suggestions(), vec![coupon.clone()]);
        assert_eq!(buyer.resend_suggestions().await.unwrap(), 1);
        buyer.clear_suggestion("NEVER_ASKED").await.unwrap(); // not an error

        // There is a ceiling, and reaching it stops new assets, not changes to old ones.
        for i in 0..(MAX_OWN_SUGGESTIONS - 1) {
            buyer.publish_suggestion(PriceSuggestion { coin: format!("FILLER{i}"), exchange_rate: 1_000.0, qty: 1.0 }).await.unwrap();
        }
        assert_eq!(buyer.my_suggestions().len(), MAX_OWN_SUGGESTIONS);
        let refused = buyer.publish_suggestion(PriceSuggestion { coin: "ONE_TOO_MANY".into(), exchange_rate: 1.0, qty: 1.0 }).await.unwrap_err().to_string();
        assert!(refused.contains("stop one of them first"), "{refused}");
        buyer.publish_suggestion(PriceSuggestion { qty: 41.0, ..coupon.clone() }).await.unwrap();
        assert_eq!(buyer.my_suggestions().len(), MAX_OWN_SUGGESTIONS);

        // A suggestion left by a build that kept only one is carried over.
        let old = Net::new(1).await;
        old.buyer.store.kv_set(SINGLE_SUGGESTION_KV, &serde_json::to_string(&ticket).unwrap()).unwrap();
        assert_eq!(old.buyer.market.my_suggestions(), vec![ticket.clone()]);
        assert_eq!(old.buyer.market.resend_suggestions().await.unwrap(), 1);
        old.buyer.market.publish_suggestion(coupon.clone()).await.unwrap();
        assert_eq!(old.buyer.market.my_suggestions(), vec![coupon, ticket]);
    }

    #[tokio::test]
    async fn suggestions_from_strangers_are_checked_and_never_resurrected() {
        let n = Net::new(1).await;
        let stranger = LocalSigner::generate();
        let wish = PriceSuggestion { coin: "TICKET".into(), exchange_rate: 200_000.0, qty: 2.0 };
        let market = &n.seller.market;

        // The newer "cleared" event arrives first; the older wish must not undo it.
        let cleared = stranger.sign(events::suggestion_draft(NET, None, T0)).await.unwrap();
        let older = stranger.sign(events::suggestion_draft(NET, Some(&wish), T0 - 30)).await.unwrap();
        market.handle_event(&cleared).await;
        market.handle_event(&older).await;
        assert!(market.suggestions().is_empty());
        assert_eq!(market.dropped_counts().get("superseded suggestion"), Some(&1));
        // A newer wish from the same key does show.
        let newer = stranger.sign(events::suggestion_draft(NET, Some(&wish), T0 + 1)).await.unwrap();
        market.handle_event(&newer).await;
        assert_eq!(market.suggestions().len(), 1);
        assert!(!market.suggestions()[0].mine);

        // Malformed, wrong-network and forged suggestions are counted and dropped.
        let mut bad = events::suggestion_draft(NET, Some(&wish), T0);
        bad.content = r#"{"coin":"<script>","exchange_rate":1,"qty":1}"#.into();
        market.handle_event(&LocalSigner::generate().sign(bad).await.unwrap()).await;
        let regtest = LocalSigner::generate().sign(events::suggestion_draft(Network::Regtest, Some(&wish), T0)).await.unwrap();
        market.handle_event(&regtest).await;
        assert_eq!(market.suggestions().len(), 1);
        assert_eq!(market.dropped_counts().get("invalid suggestion"), Some(&2));

        // A suggestion is only ever a list entry: no offer, sale or message came of it.
        assert!(market.offers().is_empty());
        assert!(n.seller_swaps().is_empty());
        // Many keys cannot grow the list without bound.
        for i in 0..(MAX_SUGGESTIONS as u64 + 20) {
            let event = LocalSigner::generate().sign(events::suggestion_draft(NET, Some(&wish), T0 + 2 + i % 50)).await.unwrap();
            market.handle_event(&event).await;
        }
        assert_eq!(market.suggestions().len(), MAX_SUGGESTIONS);
    }

    #[tokio::test]
    async fn relays_see_ciphertext_and_no_secrets() {
        let n = Net::new(1).await;
        let listing = n.list().await;
        let seen = n.buyer_sees(&listing).await;
        let swap = n.buyer_engine.start_purchase(seen.event.offer.clone(), &seen.event.publisher, 2.0, &n.dest.to_string()).await.unwrap();
        let id = swap.id.clone();
        n.until("the invoice", || n.buyer_swap(&id).state == BuyerState::WaitingForPayment).await;
        let swap = n.buyer_swap(&id);

        let everything: String = n.relays[0].stored().iter().map(|e| e.to_string()).collect();
        let nonce: [u8; 32] = hex::decode(&swap.nonce).unwrap().try_into().unwrap();
        let secrets = Seed::from_hex(&hex::encode([0x22; 32])).unwrap().buyer_secrets(&nonce);
        // Never on a relay: the swap secret, any private key, the delivery
        // address, the payment hash, the invoice, the contract address.
        for (what, needle) in [
            ("preimage", hex::encode(secrets.preimage)),
            ("claim key", hex::encode(secrets.htlc_key.secret_bytes())),
            ("delivery address", n.dest.to_string()),
            ("payment hash", hex::encode(swap.htlc.payment_hash)),
            ("invoice", swap.invoice.clone().unwrap().bolt11),
            ("contract address", swap.htlc_address.clone()),
        ] {
            assert!(!everything.contains(&needle), "{what} is visible to relays");
        }
        // What relays do see: that these two keys exchanged messages.
        let dms: Vec<_> = n.relays[0].stored().into_iter().filter(|e| e["kind"] == 4044).collect();
        assert_eq!(dms.len(), 2);
        assert!(dms.iter().any(|e| e["pubkey"] == swap.nostr_pubkey.as_str() && e["tags"][0][1] == listing.nostr_pubkey.as_str()));
        // The buyer's per-purchase key is unrelated to any long-lived identity.
        assert_ne!(Some(swap.nostr_pubkey.clone()), n.buyer.market.identity_pubkey());
    }

    #[tokio::test]
    async fn a_listing_is_announced_in_a_plain_note_only_when_asked_and_only_once() {
        let n = Net::new(2).await;
        let notes = |n: &Net| n.relays[0].stored().into_iter().filter(|e| e["kind"] == 1).collect::<Vec<_>>();

        // Not asked for: no note, whatever else is published.
        let quiet = n.list().await;
        assert!(!quiet.announce && quiet.announcement_id.is_none());
        n.seller_engine.tick().await;
        assert!(notes(&n).is_empty());
        n.seller_engine.cancel_listing(&quiet.id).await.unwrap();
        assert!(n.relays[0].stored().iter().all(|e| !(e["kind"] == 5 && e["pubkey"] == n.seller_identity.public_key().as_str())), "nothing to retract");

        // Asked for: one note, from the seller identity itself, saying what is for sale.
        let listing = n.seller_engine.create_listing(NewListing { announce: true, valid_for_secs: Some(3600), ..n.new_listing() }).await.unwrap();
        let id = listing.announcement_id.clone().expect("announced as part of creating the listing");
        let found = notes(&n);
        assert_eq!(found.len(), 1);
        let note = &found[0];
        assert_eq!(note["id"], id.as_str());
        assert_eq!(note["pubkey"], n.seller_identity.public_key().as_str(), "signed by the identity, not the listing key");
        assert_ne!(note["pubkey"], listing.nostr_pubkey.as_str());
        let words = note["content"].as_str().unwrap();
        assert!(words.contains("Selling TICKET on Evrmore testnet: 1 to 10 per sale, at 1000 sats each"), "{words}");
        assert!(words.contains("no real value") && words.contains("announcement only"));
        let tags = note["tags"].as_array().unwrap();
        assert!(tags.iter().any(|t| t[0] == "expiration" && t[1] == (T0 + 3600).to_string().as_str()), "lapses with the listing");
        // Both relays carry the same single event.
        assert!(n.relays[1].stored().iter().any(|e| e["id"] == id.as_str()));

        // Refreshes, sales and restarts of the loop never post another.
        for _ in 0..3 {
            n.clock.advance(400);
            n.seller_engine.tick().await;
        }
        assert_eq!(notes(&n).len(), 1);
        assert_eq!(n.seller_engine.step_listing(&listing.id).await.unwrap().announcement_id, Some(id.clone()));
        // The buyer's application takes no notice of it: it is not an offer.
        let before = n.buyer.market.dropped_counts();
        let seen = n.buyer_sees(&listing).await;
        assert_eq!(seen.event.offer.asset_name, "TICKET");
        assert_eq!(n.buyer.market.dropped_counts(), before);

        // Withdrawing the listing asks for the note to be deleted. Here the
        // relays cannot be reached at that moment, so the request is not lost:
        // it is made again once they can be.
        let deletions = |n: &Net| n.relays[0].stored().into_iter().filter(|e| e["kind"] == 5 && e["pubkey"] == n.seller_identity.public_key().as_str()).collect::<Vec<_>>();
        n.relays[0].stop();
        n.relays[1].stop();
        n.until("the pool to notice", || n.seller.pool.connected_count() == 0).await;
        let withdrawn = n.seller_engine.cancel_listing(&listing.id).await.unwrap();
        assert_eq!(withdrawn.status, ListingStatus::Cancelled);
        assert!(!withdrawn.announcement_retracted, "nothing received it");
        n.seller_engine.tick().await;
        let waiting = n.seller.store.require::<Listing>(&listing.id).unwrap();
        assert!(!waiting.announcement_retracted);
        // Having failed, it waits instead of asking the relays again every
        // few seconds for as long as the application runs.
        let due = waiting.announcement_retract_next.expect("an attempt is due later, not now");
        assert!(due > n.clock.now());
        n.relays[0].restart().await;
        n.relays[1].restart().await;
        n.until("reconnection", || n.seller.pool.connected_count() == 2).await;
        n.seller_engine.tick().await;
        assert!(!n.seller.store.require::<Listing>(&listing.id).unwrap().announcement_retracted, "still waiting");
        n.clock.set(due);
        n.seller_engine.tick().await;
        assert!(n.seller.store.require::<Listing>(&listing.id).unwrap().announcement_retracted);
        let found = deletions(&n);
        assert_eq!(found.len(), 1);
        let tags = found[0]["tags"].as_array().unwrap();
        assert!(tags.iter().any(|t| t[0] == "e" && t[1] == id.as_str()));
        assert!(tags.iter().any(|t| t[0] == "k" && t[1] == "1"));
        // Once it has got through it is not sent again.
        n.seller_engine.tick().await;
        n.seller_engine.tick().await;
        assert_eq!(deletions(&n).len(), 1);
        assert!(n.seller.store.history(&listing.id).unwrap().iter().any(|h| h.message.contains("delete the public note")));
    }

    #[tokio::test]
    async fn a_stranger_cannot_undo_what_the_seller_said_about_their_own_offer() {
        let n = Net::new(1).await;
        let listing = n.list().await;
        let key = listing.nostr_pubkey.clone();
        n.buyer_sees(&listing).await;
        let offer = listing.current_offer(&Seed::from_hex(&hex::encode([0x11; 32])).unwrap()).unwrap();

        // The seller sells out and says so.
        let seller_note = n
            .seller
            .market
            .listing_signer(&listing)
            .sign(events::status_draft(&offer, None, StatusNote::BuyerInvoiceSettled, n.clock.now()))
            .await
            .unwrap();
        n.buyer.market.handle_event(&seller_note).await;
        assert_eq!(n.buyer.market.offer_by_publisher(&key).unwrap().availability, Availability::Sold);

        // A stranger publishes a newer note naming the same offer. Relays
        // keep it (it is that stranger's own replaceable event), but it says
        // nothing about somebody else's offer.
        let troll = LocalSigner::generate();
        let forged = troll
            .sign(events::status_draft(&offer, None, StatusNote::BuyerNeverPaid, n.clock.now() + 60))
            .await
            .unwrap();
        n.buyer.market.handle_event(&forged).await;
        assert_eq!(
            n.buyer.market.offer_by_publisher(&key).unwrap().availability,
            Availability::Sold,
            "a stranger's note must not bring a sold offer back"
        );

        // And the seller's own earlier notes still arrive in any order.
        let withdrawn = n
            .seller
            .market
            .listing_signer(&listing)
            .sign(events::status_draft(&offer, None, StatusNote::OfferWithdrawn, n.clock.now() + 120))
            .await
            .unwrap();
        n.buyer.market.handle_event(&withdrawn).await;
        assert_eq!(n.buyer.market.offer_by_publisher(&key).unwrap().availability, Availability::Withdrawn);
    }

    #[tokio::test]
    async fn a_note_is_not_reported_as_taken_down_by_an_identity_that_cannot_delete_it() {
        let n = Net::new(1).await;
        let listing = n
            .seller_engine
            .create_listing(NewListing { announce: true, valid_for_secs: Some(3600), ..n.new_listing() })
            .await
            .unwrap();
        assert!(listing.announcement_id.is_some(), "announced");

        // The seller sets up a different Nostr identity, then ends the
        // listing. A deletion request signed by the new key would be accepted
        // by relays and do nothing, because the note is the old key's.
        let other = Arc::new(LocalSigner::generate());
        let other_key = other.public_key();
        n.seller.market.set_identity(Some(other));
        n.seller_engine.cancel_listing(&listing.id).await.unwrap();
        let after = n.seller.store.require::<Listing>(&listing.id).unwrap();
        assert!(!after.announcement_retracted, "nothing was deleted, so nothing is recorded as deleted");
        let due = after.announcement_retract_next.expect("tried again later, in case the old identity comes back");
        assert!(due > n.clock.now());

        // Nor does it keep asking in the meantime.
        n.seller_engine.tick().await;
        assert!(!n.seller.store.require::<Listing>(&listing.id).unwrap().announcement_retracted);
        // (Withdrawing also asks for the offer event itself to be deleted,
        // signed by the listing key. What must not appear is a deletion from
        // the new identity, which relays would accept and act on for nothing.)
        let deletions: Vec<_> =
            n.relays[0].stored().into_iter().filter(|e| e["kind"] == 5 && e["pubkey"] == other_key.as_str()).collect();
        assert!(deletions.is_empty(), "nothing was published under the identity that cannot delete that note");
    }

    #[tokio::test]
    async fn whichever_status_note_survives_on_the_relay_still_closes_the_offer() {
        let n = Net::new(1).await;
        let listing = n.list().await;
        let signer = n.seller.market.listing_signer(&listing);
        let offer = listing.current_offer(&Seed::from_hex(&hex::encode([0x11; 32])).unwrap()).unwrap();
        let offer_event = signer.sign(events::offer_draft(&offer, T0, None)).await.unwrap();
        // What a newcomer is shown when all the relay kept is one late note.
        let seen_with = |note: StatusNote, at: u64| {
            let (signer, offer, offer_event, key) = (&signer, &offer, &offer_event, listing.nostr_pubkey.clone());
            let clock = n.clock.clone();
            async move {
                let fresh = Marketplace::new(NET, RelayPool::new(), Arc::new(Store::open_in_memory().unwrap()), Arc::new(Seed::generate()), Arc::new(clock));
                fresh.handle_event(&signer.sign(events::status_draft(offer, None, note, at)).await.unwrap()).await;
                fresh.handle_event(offer_event).await;
                fresh.offer_by_publisher(&key).unwrap().availability
            }
        };
        assert_eq!(seen_with(StatusNote::BuyerInvoiceSettled, T0 + 60).await, Availability::Sold);
        assert_eq!(seen_with(StatusNote::BuyerInvoicePaid, T0 + 30).await, Availability::Taken);
        assert_eq!(seen_with(StatusNote::OfferTaken, T0).await, Availability::Taken);
        assert_eq!(seen_with(StatusNote::OfferWithdrawn, T0 + 5).await, Availability::Withdrawn);
        // Nothing was sold and nothing is being sold: the seller turned a
        // buyer away, or a buyer never paid, and goes on offering it. Reading
        // these as "taken" would let one buyer asking for more than the
        // wallet can fill hide a perfectly good listing from everybody.
        assert_eq!(seen_with(StatusNote::FundingFailed, T0 + 30).await, Availability::Open);
        assert_eq!(seen_with(StatusNote::BuyerNeverPaid, T0 + 30).await, Availability::Open);
        assert_eq!(seen_with(StatusNote::BuyerNeverPaid, T0 - 30).await, Availability::Open);
        // But "sold" and "withdrawn" are not undone by timing.
        assert_eq!(seen_with(StatusNote::BuyerInvoiceSettled, T0 - 30).await, Availability::Sold);

        // Somebody else's note about the offer changes nothing, whatever it says.
        let fresh = Marketplace::new(NET, RelayPool::new(), Arc::new(Store::open_in_memory().unwrap()), Arc::new(Seed::generate()), Arc::new(n.clock.clone()));
        let troll = LocalSigner::generate();
        fresh.handle_event(&troll.sign(events::status_draft(&offer, None, StatusNote::BuyerInvoiceSettled, T0 + 60)).await.unwrap()).await;
        fresh.handle_event(&offer_event).await;
        assert_eq!(fresh.offer_by_publisher(&listing.nostr_pubkey).unwrap().availability, Availability::Open);
    }

    #[tokio::test]
    async fn a_listing_ends_as_sold_out_when_the_last_of_the_asset_is_sold() {
        let n = Net::new(1).await;
        // A one-of-one asset, and a listing for it that was also announced in a note.
        n.chain.fund_asset(&n.wallet.address(), "ART#0001", COIN, 0);
        n.chain.mine(1);
        let listing = n
            .seller_engine
            .create_listing(NewListing { asset_name: "ART#0001".into(), min_quantity: 1.0, max_quantity: 1.0, announce: true, ..n.new_listing() })
            .await
            .unwrap();
        let note_id = listing.announcement_id.clone().expect("announced");
        let status = |n: &Net| n.seller.store.require::<Listing>(&listing.id).unwrap().status;
        let offers_published = |n: &Net| n.relays[0].stored().iter().filter(|e| e["kind"] == 10042 && e["pubkey"] == listing.nostr_pubkey.as_str()).count();

        let seen = n.buyer_sees(&listing).await;
        let swap = n.buyer_engine.start_purchase(seen.event.offer.clone(), &seen.event.publisher, 1.0, &n.dest.to_string()).await.unwrap();
        let id = swap.id.clone();
        n.until("the invoice", || n.buyer_swap(&id).state == BuyerState::WaitingForPayment).await;
        let swap = n.buyer_swap(&id);
        assert!(n.ln.pay_in_full(&swap.htlc.payment_hash));
        n.seller_engine.tick().await;
        // The asset is in the contract and none is left in the wallet, but the
        // sale could still fall through and hand it back: not sold out yet.
        n.seller_engine.tick().await;
        assert_eq!(status(&n), ListingStatus::Active);

        n.chain.mine(1);
        n.buyer_engine.tick().await;
        n.seller_engine.tick().await;
        n.chain.mine(1);
        n.buyer_engine.tick().await;
        assert_eq!(n.buyer_swap(&id).state, BuyerState::Completed);
        assert_eq!(n.chain.asset_balance(&n.dest, "ART#0001"), COIN);
        assert_eq!(n.seller_swaps()[0].state, SellerState::Completed);

        // Someone who connects only now sees the offer as sold, not as an
        // offer that is merely stale: all the relay still shows them is the
        // last status note, which took the place of "offer_taken".
        let (late, _) = party(&n.clock, &n.relays, 0x33).await;
        let key = listing.nostr_pubkey.clone();
        n.until("a late arrival to see the offer", || late.market.offer_by_publisher(&key).is_some()).await;
        n.until("and its status", || late.market.offer_by_publisher(&key).is_some_and(|o| o.availability == Availability::Sold)).await;

        // With the sale finished and nothing left to sell, the listing ends by itself.
        let published = offers_published(&n);
        n.seller_engine.tick().await;
        let done: Listing = n.seller.store.require(&listing.id).unwrap();
        assert_eq!(done.status, ListingStatus::SoldOut);
        assert_eq!((done.sales_completed, done.current_offer_id.clone(), done.note.clone()), (1, None, None));
        assert!(n.seller.store.history(&listing.id).unwrap().iter().any(|h| h.message.starts_with("Sold out")));
        // Its announcement is asked to be taken down...
        let deleted = n.relays[0].stored().into_iter().any(|e| {
            e["kind"] == 5 && e["pubkey"] == n.seller_identity.public_key().as_str() && e["tags"].as_array().unwrap().iter().any(|t| t[0] == "e" && t[1] == note_id.as_str())
        });
        assert!(deleted, "a deletion request for the announcement");
        // ...it is never offered again, and it no longer counts as a listing to listen for.
        for _ in 0..3 {
            n.clock.advance(400);
            n.seller_engine.tick().await;
        }
        assert_eq!(status(&n), ListingStatus::SoldOut);
        assert_eq!(offers_published(&n), published);
        assert!(n.seller.store.list_active::<Listing>().unwrap().iter().all(|l| l.id != listing.id));

        // A listing with plenty left is not touched by any of this: after a
        // sale its remainder is unconfirmed change for a moment, which is not
        // "sold out", and it reopens.
        let plenty = n.list().await;
        let seen = n.buyer_sees(&plenty).await;
        let swap = n.buyer_engine.start_purchase(seen.event.offer.clone(), &seen.event.publisher, 2.0, &n.dest.to_string()).await.unwrap();
        let id = swap.id.clone();
        n.until("the second invoice", || n.buyer_swap(&id).state == BuyerState::WaitingForPayment).await;
        assert!(n.ln.pay_in_full(&n.buyer_swap(&id).htlc.payment_hash));
        n.seller_engine.tick().await;
        n.chain.mine(1);
        n.buyer_engine.tick().await;
        n.seller_engine.tick().await;
        // Completed, and the 98 left over are change that has not confirmed.
        n.seller_engine.tick().await;
        assert_eq!(n.seller.store.require::<Listing>(&plenty.id).unwrap().status, ListingStatus::Active);
        n.chain.mine(1);
        n.seller_engine.tick().await;
        let reopened: Listing = n.seller.store.require(&plenty.id).unwrap();
        assert!(reopened.status == ListingStatus::Active && reopened.current_offer_id.is_some());

        // A listing that has never sold anything waits for stock instead of ending.
        n.chain.fund_asset(&n.wallet.address(), "COUPON", COIN, 0);
        n.chain.mine(1);
        let waiting = n.seller_engine.create_listing(NewListing { asset_name: "COUPON".into(), min_quantity: 1.0, max_quantity: 1.0, ..n.new_listing() }).await.unwrap();
        assert_eq!(waiting.status, ListingStatus::Active);
    }

    #[tokio::test]
    async fn the_identity_profile_is_loaded_and_edited_without_losing_other_fields() {
        let n = Net::new(1).await;
        let seller = &n.seller.market;
        assert!(seller.own_profile().is_none(), "nothing published yet");
        assert!(n.buyer.market.own_profile().is_none(), "no identity, no profile");

        // The profile as another Nostr client left it, published over a different connection.
        let elsewhere = json!({ "name": "harbour", "display_name": "Harbour Supply", "about": "old words", "picture": "https://img.example/me.png",
            "nip05": "harbour@example.com", "website": "https://example.com", "lud16": "harbour@wallet.example" });
        let event = n.seller_identity.sign(EventDraft { kind: 0, content: elsewhere.to_string(), tags: vec![], created_at: T0 + 30 }).await.unwrap();
        n.buyer.pool.publish(&event).await.unwrap();
        n.until("the application to load its identity's profile", || seller.own_profile().is_some()).await;
        let loaded = seller.own_profile().unwrap();
        assert_eq!((loaded.name.as_deref(), loaded.about.as_deref()), (Some("harbour"), Some("old words")));
        assert_eq!(loaded.picture.as_deref(), Some("https://img.example/me.png"));
        // Somebody else's profile is never mistaken for it.
        let stranger = LocalSigner::generate().sign(EventDraft { kind: 0, content: json!({ "name": "mallory" }).to_string(), tags: vec![], created_at: T0 + 40 }).await.unwrap();
        seller.handle_event(&stranger).await;
        assert_eq!(seller.own_profile().unwrap().name.as_deref(), Some("harbour"));

        // Editing name and description from here keeps everything else.
        seller.publish_profile("HarbourSupply", "Sells tickets").await.unwrap();
        let newest = n.relays[0].stored().into_iter().filter(|e| e["kind"] == 0 && e["pubkey"] == n.seller_identity.public_key().as_str()).max_by_key(|e| e["created_at"].as_u64()).unwrap();
        assert!(newest["created_at"].as_u64().unwrap() > T0 + 30, "dated after the one it replaces, although the clock says earlier");
        let content: serde_json::Value = serde_json::from_str(newest["content"].as_str().unwrap()).unwrap();
        let mut expected = elsewhere.clone();
        expected["name"] = "HarbourSupply".into();
        expected["about"] = "Sells tickets".into();
        assert_eq!(content, expected, "picture, NIP-05, website, Lightning address and the separate display name survive");
        assert_eq!(seller.own_profile().unwrap().name.as_deref(), Some("HarbourSupply"));
        // And a second edit builds on the first.
        seller.publish_profile("HarbourSupply", "Sells tickets and coupons").await.unwrap();
        let newest = n.relays[0].stored().into_iter().filter(|e| e["kind"] == 0).max_by_key(|e| e["created_at"].as_u64()).unwrap();
        let content: serde_json::Value = serde_json::from_str(newest["content"].as_str().unwrap()).unwrap();
        expected["about"] = "Sells tickets and coupons".into();
        assert_eq!(content, expected);

        // A profile too large to keep whole is shown but not edited.
        let huge = json!({ "name": "harbour", "about": "x".repeat(MAX_PROFILE_CONTENT) });
        let event = n.seller_identity.sign(EventDraft { kind: 0, content: huge.to_string(), tags: vec![], created_at: T0 + 500 }).await.unwrap();
        seller.handle_event(&event).await;
        assert_eq!(seller.own_profile().unwrap().name.as_deref(), Some("harbour"));
        let refused = seller.publish_profile("HarbourSupply", "short").await.unwrap_err().to_string();
        assert!(refused.contains("too large"), "{refused}");

        // Without an identity there is nothing to publish.
        assert!(n.buyer.market.publish_profile("x", "y").await.is_err());
    }

    #[tokio::test]
    async fn seller_identity_is_verified_through_the_endorsement() {
        let n = Net::new(1).await;
        n.seller.market.publish_profile("Ticket Shop", "Concert tickets").await.unwrap();
        let listing = n.list().await;
        let key = listing.nostr_pubkey.clone();
        n.until("the endorsement and profile to arrive", || {
            n.buyer.market.offer_by_publisher(&key).is_some_and(|o| o.seller_link == SellerLink::Endorsed && o.seller_profile.is_some())
        })
        .await;
        let seen = n.buyer.market.offer_by_publisher(&key).unwrap();
        assert_eq!(seen.event.offer.seller_pubkey, n.seller_identity.public_key());
        assert_eq!(seen.seller_profile.unwrap().name.as_deref(), Some("Ticket Shop"));

        // An impostor names the same seller on their own offer. Without an
        // endorsement it shows as a bare claim and borrows no profile.
        let impostor = LocalSigner::generate();
        let mut fake = seen.event.offer.clone();
        fake.offer_id = "ee".repeat(32);
        let event = impostor.sign(events::offer_draft(&fake, T0, None)).await.unwrap();
        n.buyer.market.handle_event(&event).await;
        let shown = n.buyer.market.offer_by_publisher(&impostor.public_key()).unwrap();
        assert_eq!(shown.seller_link, SellerLink::Claimed);
        assert!(shown.seller_profile.is_none());

        // An offer signed directly by the identity is recognised as such.
        let mut own = seen.event.offer.clone();
        own.offer_id = "dd".repeat(32);
        let event = n.seller_identity.sign(events::offer_draft(&own, T0, None)).await.unwrap();
        n.buyer.market.handle_event(&event).await;
        assert_eq!(n.buyer.market.offer_by_publisher(&n.seller_identity.public_key()).unwrap().seller_link, SellerLink::SignedBySeller);
    }

    #[tokio::test]
    async fn stale_expired_withdrawn_and_updated_offers() {
        let n = Net::new(1).await;
        let mut new = n.new_listing();
        new.valid_for_secs = Some(7200);
        let listing = n.seller_engine.create_listing(new).await.unwrap();
        let key = listing.nostr_pubkey.clone();
        let first = n.buyer_sees(&listing).await;
        assert_eq!(first.event.expires_at, Some(T0 + 7200));

        // An update (a refresh five minutes later) replaces the earlier event.
        n.clock.advance(301);
        n.seller_engine.tick().await;
        n.until("the refreshed offer", || n.buyer.market.offer_by_publisher(&key).is_some_and(|o| o.event.created_at > first.event.created_at)).await;
        assert_eq!(n.buyer.market.offers().iter().filter(|o| o.event.publisher == key).count(), 1);
        // The relay delivering the old event again later does not roll the book back.
        let old = n.relays[0].stored().into_iter().find(|e| e["kind"] == 10042);
        assert!(old.is_some());
        let stale_copy = n.seller.market.listing_signer(&listing).sign(events::offer_draft(&first.event.offer, T0, None)).await.unwrap();
        n.buyer.market.handle_event(&stale_copy).await;
        assert!(n.buyer.market.offer_by_publisher(&key).unwrap().event.created_at > T0);
        assert_eq!(n.buyer.market.dropped_counts().get("superseded offer"), Some(&1));

        // The seller's computer goes to sleep: no refreshes. The listing stays
        // on relays but is shown as stale.
        n.clock.advance(16 * 60);
        assert_eq!(n.buyer.market.offer_by_publisher(&key).unwrap().availability, Availability::Stale);

        // Past its NIP-40 expiry it is shown as expired.
        n.clock.advance(7200);
        assert_eq!(n.buyer.market.offer_by_publisher(&key).unwrap().availability, Availability::Expired);

        // A fresh listing, then withdrawn by the seller.
        let second = n.list().await;
        let key2 = second.nostr_pubkey.clone();
        n.buyer_sees(&second).await;
        n.seller_engine.cancel_listing(&second.id).await.unwrap();
        n.until("the withdrawal", || n.buyer.market.offer_by_publisher(&key2).is_some_and(|o| o.availability == Availability::Withdrawn)).await;
        // A NIP-09 deletion request was also sent for relays that honour it.
        assert!(n.relays[0].stored().iter().any(|e| e["kind"] == 5));
        assert_eq!(n.seller.store.require::<Listing>(&second.id).unwrap().status, ListingStatus::Cancelled);
    }

    #[tokio::test]
    async fn only_the_publisher_can_close_its_own_offer() {
        let n = Net::new(1).await;
        let listing = n.list().await;
        let seen = n.buyer_sees(&listing).await;
        // A competitor publishes "offer_taken" for someone else's offer id.
        let troll = LocalSigner::generate();
        let forged = troll.sign(events::status_draft(&seen.event.offer, None, StatusNote::OfferTaken, T0)).await.unwrap();
        n.buyer.market.handle_event(&forged).await;
        assert_eq!(n.buyer.market.offer_by_publisher(&listing.nostr_pubkey).unwrap().availability, Availability::Open);
        // The same note from the real publisher does close it, even if it
        // arrives before the offer event does (out-of-order delivery).
        let other = Net::new(1).await;
        let listing2 = other.list().await;
        let signer = other.seller.market.listing_signer(&listing2);
        let offer2 = listing2.current_offer(&Seed::from_hex(&hex::encode([0x11; 32])).unwrap()).unwrap();
        let fresh = Marketplace::new(NET, RelayPool::new(), Arc::new(Store::open_in_memory().unwrap()), Arc::new(Seed::generate()), Arc::new(other.clock.clone()));
        let status = signer.sign(events::status_draft(&offer2, None, StatusNote::OfferTaken, T0)).await.unwrap();
        let offer_event = signer.sign(events::offer_draft(&offer2, T0, None)).await.unwrap();
        fresh.handle_event(&status).await;
        fresh.handle_event(&offer_event).await;
        assert_eq!(fresh.offer_by_publisher(&listing2.nostr_pubkey).unwrap().availability, Availability::Taken);
    }

    #[tokio::test]
    async fn junk_and_wrong_network_offers_never_reach_the_book() {
        let n = Net::new(1).await;
        let signer = LocalSigner::generate();
        let good = Offer::from_json(crate::protocol::offer::tests::LIVE_OFFER, NET).unwrap();
        let mut drafts = Vec::new();
        // Wrong network in the content.
        let mut d = events::offer_draft(&good, T0, None);
        d.content = d.content.replace("\"testnet\"", "\"mainnet\"");
        drafts.push(d);
        // Malformed content.
        let mut d = events::offer_draft(&good, T0, None);
        d.content = "{\"offer_id\":\"x\"}".into();
        drafts.push(d);
        // Absurd price.
        let mut d = events::offer_draft(&good, T0, None);
        d.content = d.content.replace("\"rate_asset_per_btc\":20000000", "\"rate_asset_per_btc\":-1");
        drafts.push(d);
        for d in drafts {
            n.buyer.market.handle_event(&signer.sign(d).await.unwrap()).await;
        }
        assert!(n.buyer.market.offers().is_empty());
        assert_eq!(n.buyer.market.dropped_counts().get("invalid offer"), Some(&3));
        // A valid one from the same key is accepted, and a duplicate delivery changes nothing.
        let event = signer.sign(events::offer_draft(&good, T0, None)).await.unwrap();
        n.buyer.market.handle_event(&event).await;
        n.buyer.market.handle_event(&event).await;
        assert_eq!(n.buyer.market.offers().len(), 1);
    }

    #[tokio::test]
    async fn replies_from_anyone_but_the_publisher_are_ignored() {
        let n = Net::new(1).await;
        let listing = n.list().await;
        let seen = n.buyer_sees(&listing).await;
        // Take the seller offline so the genuine reply never comes.
        n.relays[0].reject_publishes(Some("down for maintenance"));
        let swap = n.buyer_engine.start_purchase(seen.event.offer.clone(), &seen.event.publisher, 2.0, &n.dest.to_string()).await.unwrap();
        assert_eq!(swap.state, BuyerState::ContactingSeller);
        n.relays[0].reject_publishes(None);

        // An attacker who watched the relay answers with their own invoice for
        // the right amount and even the right payment hash.
        let attacker = LocalSigner::generate();
        let invoice = crate::ln::invoice::make_test_invoice(NET, &swap.htlc.payment_hash, Some(swap.price.total_sats * 1000), T0, 600, 40);
        let forged = events::seal_message(&attacker, NET, &swap.nostr_pubkey, &invoice, T0).await.unwrap();
        n.buyer.market.handle_event(&forged).await;
        let after = n.buyer_swap(&swap.id);
        assert_eq!(after.state, BuyerState::ContactingSeller);
        assert!(after.invoice.is_none());
        assert_eq!(n.buyer.market.dropped_counts().get("ignored message"), Some(&1));
    }

    #[tokio::test]
    async fn replayed_and_stray_requests_do_nothing() {
        let n = Net::new(1).await;
        let listing = n.list().await;
        let seen = n.buyer_sees(&listing).await;
        let swap = n.buyer_engine.start_purchase(seen.event.offer.clone(), &seen.event.publisher, 2.0, &n.dest.to_string()).await.unwrap();
        let id = swap.id.clone();
        n.until("the invoice", || n.buyer_swap(&id).state == BuyerState::WaitingForPayment).await;
        assert_eq!(n.ln.invoice_count(), 1);

        // Replay the buyer's request event verbatim (as any relay or observer could).
        let raw = n.relays[0].stored().into_iter().find(|e| e["kind"] == 4044 && e["pubkey"] == swap.nostr_pubkey.as_str()).unwrap();
        let replay = events::event_from_json(&raw.to_string()).unwrap();
        n.seller.market.handle_event(&replay).await;
        n.seller.market.handle_event(&replay).await;
        assert_eq!(n.ln.invoice_count(), 1);
        assert_eq!(n.seller_swaps().len(), 1);

        // Much later, the same event is outside the acceptance window entirely.
        n.clock.advance(MESSAGE_MAX_AGE_SECS + 10);
        n.seller.market.handle_event(&replay).await;
        assert_eq!(n.ln.invoice_count(), 1);

        // A well-encrypted message with nonsense inside creates nothing.
        let stranger = LocalSigner::generate();
        let junk = events::seal_message(&stranger, NET, &listing.nostr_pubkey, "{\"hello\":\"world\"}", n.clock.now()).await.unwrap();
        n.seller.market.handle_event(&junk).await;
        // A message for a key that is not ours at all.
        let stray = events::seal_message(&stranger, NET, &"77".repeat(32), "hi", n.clock.now()).await.unwrap();
        n.seller.market.handle_event(&stray).await;
        // A plain (unencrypted) note dressed up as a request.
        let plain = stranger
            .sign(EventDraft { kind: 4044, content: "lntb1fake".into(), tags: vec![vec!["p".into(), listing.nostr_pubkey.clone()]], created_at: n.clock.now() })
            .await
            .unwrap();
        n.seller.market.handle_event(&plain).await;
        assert_eq!(n.ln.invoice_count(), 1);
        assert_eq!(n.seller_swaps().len(), 1);
    }

    #[tokio::test]
    async fn listing_survives_a_relay_outage() {
        let n = Net::new(1).await;
        let listing = n.list().await;
        n.buyer_sees(&listing).await;
        n.relays[0].stop();
        n.until("the pools to notice", || n.seller.pool.connected_count() == 0 && n.buyer.pool.connected_count() == 0).await;
        // Refresh attempts fail and are retried, without disturbing the listing.
        n.clock.advance(301);
        n.seller_engine.tick().await;
        assert_eq!(n.seller.store.require::<Listing>(&listing.id).unwrap().status, ListingStatus::Active);

        n.relays[0].restart().await;
        n.until("reconnection", || n.seller.pool.connected_count() == 1 && n.buyer.pool.connected_count() == 1).await;
        n.seller_engine.tick().await;
        let key = listing.nostr_pubkey.clone();
        n.until("the refreshed offer after the outage", || n.buyer.market.offer_by_publisher(&key).is_some_and(|o| o.event.created_at > T0)).await;

        // And a purchase works end to end after the reconnect.
        let seen = n.buyer.market.offer_by_publisher(&key).unwrap();
        let swap = n.buyer_engine.start_purchase(seen.event.offer.clone(), &seen.event.publisher, 2.0, &n.dest.to_string()).await.unwrap();
        let id = swap.id.clone();
        n.until("the invoice", || n.buyer_swap(&id).state == BuyerState::WaitingForPayment).await;
    }

    #[tokio::test]
    async fn buyer_finds_out_safely_when_the_seller_is_gone() {
        let n = Net::new(1).await;
        let listing = n.list().await;
        let seen = n.buyer_sees(&listing).await;
        // The seller's application closes. Its listing is still on the relay.
        n.seller.pool.set_relays(&[]).unwrap();
        assert!(n.relays[0].stored().iter().any(|e| e["kind"] == 10042));

        let swap = n.buyer_engine.start_purchase(seen.event.offer.clone(), &seen.event.publisher, 2.0, &n.dest.to_string()).await.unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(n.buyer_swap(&swap.id).state, BuyerState::ContactingSeller);
        n.clock.advance(130);
        n.buyer_engine.tick().await;
        let after = n.buyer_swap(&swap.id);
        assert_eq!(after.state, BuyerState::Failed);
        assert!(after.invoice.is_none(), "no invoice was ever shown, so nothing could be paid");
        assert!(after.outcome.unwrap().contains("offline"));
        let _ = &n.wallet;
    }
}
