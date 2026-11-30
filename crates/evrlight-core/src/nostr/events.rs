//! Event formats and their validation.
//!
//! Three groups, with different standing:
//!
//! 1. **EvrLight demo conventions** (existing, taken from the reference code
//!    and the live relay; not NIPs): offer (kind 10042), status (30042),
//!    encrypted message (4044), price suggestion (10044). Testnet kinds; the
//!    reference uses 10043 / 30043 / 4045 / 10045 on mainnet.
//! 2. **Nostr standards**: profile metadata (NIP-01 kind 0), expiration tag
//!    (NIP-40), deletion request (NIP-09 kind 5), the NIP-44 v2 payload.
//! 3. **This application's own, experimental format**: the "listing keys"
//!    endorsement (NIP-78 application data, kind 30078). No other software is
//!    known to read it. See `docs/NOSTR.md`.
//! 4. **A plain note** (NIP-01 kind 1) that a seller may ask for, announcing
//!    a listing in words to people whose software knows nothing of the above.
//!    An advertisement; nothing reads it back.

use nostr::{Event, JsonUtil};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::error::{Error, Result};
use crate::evr::asset::validate_asset_name;
use crate::network::Network;
use crate::nostr::signer::{EventDraft, NostrSigner};
use crate::protocol::{is_hex_of_len, js_number};
use crate::protocol::messages::sanitize_remote_text;
use crate::protocol::offer::Offer;
use crate::seller::StatusNote;

/// Value of the `client` tag on events this application publishes.
pub const CLIENT_TAG: &str = "evrlight-desktop";
pub const KIND_PROFILE: u16 = 0;
/// NIP-01 short text note: what ordinary Nostr clients show in a feed.
pub const KIND_NOTE: u16 = 1;
pub const KIND_DELETION: u16 = 5;
/// NIP-78 application-specific data.
pub const KIND_APP_DATA: u16 = 30078;

/// Events dated further in the future than this are refused.
pub const MAX_FUTURE_SECS: u64 = 600;
/// Encrypted messages older than this are ignored (replay protection).
pub const MESSAGE_MAX_AGE_SECS: u64 = 900;
/// An offer not refreshed for this long is shown as stale. The reference buyer
/// drops offers at the same age.
pub const OFFER_STALE_SECS: u64 = 15 * 60;

fn tag_value<'a>(event: &'a Event, name: &str) -> Option<&'a str> {
    event.tags.iter().map(|t| t.as_slice()).find(|t| t.len() >= 2 && t[0] == name).map(|t| t[1].as_str())
}

fn tag_values<'a>(event: &'a Event, name: &'a str) -> impl Iterator<Item = &'a str> {
    event.tags.iter().map(|t| t.as_slice()).filter(move |t| t.len() >= 2 && t[0] == name).map(|t| t[1].as_str())
}

/// Checks common to every event we act on: id and signature are valid, the
/// kind is the expected one, and it does not claim to come from the future.
pub fn check_event(event: &Event, kind: u16, now: u64) -> Result<()> {
    if event.kind.as_u16() != kind {
        return Err(Error::validation("event has an unexpected kind"));
    }
    event.verify().map_err(|_| Error::validation("event id or signature is not valid"))?;
    if event.created_at.as_u64() > now + MAX_FUTURE_SECS {
        return Err(Error::validation("event is dated in the future"));
    }
    Ok(())
}

pub fn event_from_json(json: &str) -> Result<Event> {
    if json.len() > 64 * 1024 {
        return Err(Error::validation("event is too large"));
    }
    Event::from_json(json).map_err(|_| Error::validation("not a well-formed Nostr event"))
}

// ---------------------------------------------------------------- offers ---

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OfferEvent {
    pub event_id: String,
    /// Key that signed the offer and receives acceptances.
    pub publisher: String,
    pub created_at: u64,
    /// NIP-40 expiry, if the publisher set one.
    pub expires_at: Option<u64>,
    pub offer: Offer,
    /// `client` tag, if present.
    pub client: Option<String>,
}

impl OfferEvent {
    pub fn is_expired(&self, now: u64) -> bool {
        self.expires_at.is_some_and(|t| now >= t)
    }
    pub fn is_stale(&self, now: u64) -> bool {
        now.saturating_sub(self.created_at) > OFFER_STALE_SECS
    }
}

pub fn offer_draft(offer: &Offer, now: u64, expires_at: Option<u64>) -> EventDraft {
    // The content must stay exactly the reference's 13 fields, so anything
    // extra travels in tags, which the reference ignores.
    let mut tags = vec![vec!["client".to_string(), CLIENT_TAG.to_string()]];
    if let Some(t) = expires_at {
        tags.push(vec!["expiration".to_string(), t.to_string()]);
    }
    EventDraft { kind: offer.network.offer_kind(), content: offer.to_json(), tags, created_at: now }
}

pub fn parse_offer(event: &Event, network: Network, now: u64) -> Result<OfferEvent> {
    check_event(event, network.offer_kind(), now)?;
    let offer = Offer::from_json(&event.content, network)?;
    let expires_at = tag_value(event, "expiration").and_then(|s| s.parse::<u64>().ok());
    Ok(OfferEvent {
        event_id: event.id.to_hex(),
        publisher: event.pubkey.to_hex(),
        created_at: event.created_at.as_u64(),
        expires_at,
        offer,
        client: tag_value(event, "client").map(sanitize_remote_text),
    })
}

// -------------------------------------------------------------- statuses ---

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusEvent {
    pub offer_id: String,
    pub status: String,
    pub publisher: String,
    pub created_at: u64,
}

/// What a status note says about the offer it names. The one place that
/// decides; everything that reads a status goes through [`status_meaning`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusMeaning {
    /// The seller took the offer down.
    Withdrawn,
    /// A buyer has it: taken, paying, or anything newer we do not recognise.
    Taken,
    /// The sale went through.
    Sold,
    /// Something ended without a sale, and the offer stands as it did.
    StillOpen,
}

/// The meaning of a status value, including ones no version of this
/// application sends.
pub fn status_meaning(status: &str) -> StatusMeaning {
    match status {
        "offer_withdrawn" => StatusMeaning::Withdrawn,
        "buyer_invoice_settled" | "purchase_delivered" => StatusMeaning::Sold,
        // The seller turned a buyer away before anything was committed, or a
        // buyer never paid. The offer was not taken, or is free again, and
        // the seller goes on offering it: these must not read as taken, or
        // one buyer asking for more than the wallet can fill would hide a
        // perfectly good listing from everybody.
        "funding_failed" | "buyer_never_paid" => StatusMeaning::StillOpen,
        // "offer_taken", "buyer_invoice_paid", and anything another
        // implementation may send: a buyer is in the middle of it.
        _ => StatusMeaning::Taken,
    }
}

impl StatusEvent {
    /// What this note says about its offer.
    pub fn meaning(&self) -> StatusMeaning {
        status_meaning(&self.status)
    }
}

/// A status note. Deliberately carries less than the demo service's notes:
/// no addresses, no quantities, and no reference to the buyer.
pub fn status_draft(offer: &Offer, offer_event_id: Option<&str>, note: StatusNote, now: u64) -> EventDraft {
    let mut tags = vec![vec!["d".to_string(), offer.offer_id.clone()], vec!["client".to_string(), CLIENT_TAG.to_string()]];
    if let Some(id) = offer_event_id.filter(|id| is_hex_of_len(id, 64)) {
        tags.push(vec!["e".to_string(), id.to_string()]);
    }
    let content = json!({
        "status": note.as_str(),
        "seller_pubkey": offer.seller_pubkey,
        "asset_name": offer.asset_name,
    });
    EventDraft { kind: offer.network.status_kind(), content: content.to_string(), tags, created_at: now }
}

pub fn parse_status(event: &Event, network: Network, now: u64) -> Result<StatusEvent> {
    check_event(event, network.status_kind(), now)?;
    let offer_id = tag_value(event, "d").filter(|d| is_hex_of_len(d, 64)).ok_or_else(|| Error::validation("status has no offer id"))?;
    let v: Value = serde_json::from_str(&event.content).map_err(|_| Error::validation("status is not valid JSON"))?;
    let status = v.get("status").and_then(Value::as_str).ok_or_else(|| Error::validation("status has no status field"))?;
    if status.is_empty() || status.len() > 40 || !status.bytes().all(|b| b.is_ascii_lowercase() || b == b'_') {
        return Err(Error::validation("status value is malformed"));
    }
    Ok(StatusEvent {
        offer_id: offer_id.to_string(),
        status: status.to_string(),
        publisher: event.pubkey.to_hex(),
        created_at: event.created_at.as_u64(),
    })
}

// ----------------------------------------------------- price suggestions ---

/// A suggestion not refreshed for this long is no longer shown. The reference
/// page re-sends its own every five minutes while it stays open.
pub const SUGGESTION_STALE_SECS: u64 = 15 * 60;
/// How often this application re-sends its own suggestion.
pub const SUGGESTION_RESEND_SECS: u64 = 5 * 60;
/// The `coin` of a suggestion for plain EVR rather than an asset.
pub const SUGGESTION_EVR: &str = "EVR";
/// Most units per bitcoin a suggestion may name: the whole supply ceiling
/// for a single satoshi.
const MAX_SUGGESTION_RATE: f64 = 2.1e18;
/// Evrmore's ceiling for whole units of anything.
const MAX_SUGGESTION_QTY: f64 = 21e9;

/// What a buyer says they would pay. An EvrLight demo convention taken from
/// the reference buyer page. It is a wish, not an offer: nothing backs it,
/// and publishing one costs nothing.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PriceSuggestion {
    /// "EVR" or an asset name.
    pub coin: String,
    /// Units of the coin per bitcoin, the same way round as in offers.
    pub exchange_rate: f64,
    /// Whole units wanted.
    pub qty: f64,
}

impl PriceSuggestion {
    pub fn check(&self) -> Result<()> {
        if self.coin != SUGGESTION_EVR {
            validate_asset_name(&self.coin)?;
        }
        if !(self.exchange_rate.is_finite() && self.exchange_rate > 0.0 && self.exchange_rate <= MAX_SUGGESTION_RATE) {
            return Err(Error::validation("suggested rate is out of range"));
        }
        if !(self.qty.is_finite() && self.qty > 0.0 && self.qty <= MAX_SUGGESTION_QTY) {
            return Err(Error::validation("suggested quantity is out of range"));
        }
        Ok(())
    }

    /// Satoshis per whole unit, for display.
    pub fn sats_per_unit(&self) -> f64 {
        1e8 / self.exchange_rate
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SuggestionEvent {
    pub event_id: String,
    pub publisher: String,
    pub created_at: u64,
    /// `None` when the publisher has cleared their suggestion.
    pub suggestion: Option<PriceSuggestion>,
    /// Since when the publisher says it has been asking. A suggestion is
    /// re-sent every few minutes to stay alive, so `created_at` only says
    /// when it was last refreshed. This comes from the event's `time_utc`,
    /// which is the publisher's own word; it is never later than
    /// `created_at` nor more than [`SUGGESTION_MAX_CLAIMED_AGE_SECS`] before it.
    pub asked_at: u64,
    /// `client` tag, if present.
    pub client: Option<String>,
}

impl SuggestionEvent {
    pub fn is_stale(&self, now: u64) -> bool {
        now.saturating_sub(self.created_at) > SUGGESTION_STALE_SECS
    }
}

/// `2026-10-11T21:32:16.000Z`, the way JavaScript's `toISOString` writes it.
fn iso_utc(unix: u64) -> String {
    let (days, secs) = ((unix / 86_400) as i64, unix % 86_400);
    // Calendar date from a day count (Howard Hinnant's `civil_from_days`).
    let z = days + 719_468;
    let (era, doe) = (z.div_euclid(146_097), z.rem_euclid(146_097));
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.000Z", secs / 3600, secs % 3600 / 60, secs % 60)
}

/// The other way round. Only the exact shape `toISOString` produces (and the
/// same without milliseconds) is read; anything else is no date at all.
fn parse_iso_utc(text: &str) -> Option<u64> {
    let b = text.as_bytes();
    let shaped = (b.len() == 20 || (b.len() == 24 && b[19] == b'.' && b[20..23].iter().all(u8::is_ascii_digit)))
        && b[4] == b'-'
        && b[7] == b'-'
        && b[10] == b'T'
        && b[13] == b':'
        && b[16] == b':'
        && b[b.len() - 1] == b'Z';
    if !shaped {
        return None;
    }
    let number = |range: std::ops::Range<usize>| -> Option<i64> {
        let part = &text[range];
        part.bytes().all(|c| c.is_ascii_digit()).then(|| part.parse().ok()).flatten()
    };
    let (year, month, day) = (number(0..4)?, number(5..7)?, number(8..10)?);
    let (hour, minute, second) = (number(11..13)?, number(14..16)?, number(17..19)?);
    if year < 1970 || !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    // Day count from a calendar date (Howard Hinnant's `days_from_civil`).
    let y = if month <= 2 { year - 1 } else { year };
    let (era, yoe) = (y.div_euclid(400), y.rem_euclid(400));
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    u64::try_from(days * 86_400 + hour * 3600 + minute * 60 + second).ok()
}

/// The longest a suggestion is taken to have been standing, whatever it claims.
pub const SUGGESTION_MAX_CLAIMED_AGE_SECS: u64 = 30 * 86_400;

/// A price suggestion, or with `None` the event that clears one.
pub fn suggestion_draft(network: Network, suggestion: Option<&PriceSuggestion>, now: u64) -> EventDraft {
    suggestion_draft_since(network, suggestion, now, now)
}

/// The same, for a suggestion that has been standing since `asked_at` and is
/// being re-sent at `now`. The reference page puts the time of each re-send
/// in `time_utc`; this application puts the time the suggestion was first
/// made, so that a reader can tell a wish that has stood for hours from one
/// made a moment ago.
pub fn suggestion_draft_since(network: Network, suggestion: Option<&PriceSuggestion>, asked_at: u64, now: u64) -> EventDraft {
    // The content is exactly the reference's four fields; clearing is the
    // same event with every field blank. Anything extra travels in tags.
    let content = match suggestion {
        Some(s) => json!({
            "coin": s.coin,
            "exchange_rate": js_number(s.exchange_rate),
            "qty": js_number(s.qty),
            "time_utc": iso_utc(asked_at.min(now)),
        }),
        None => json!({ "coin": "", "exchange_rate": null, "qty": null, "time_utc": "" }),
    };
    EventDraft {
        kind: network.suggestion_kind(),
        content: content.to_string(),
        tags: vec![
            vec!["client".to_string(), CLIENT_TAG.to_string()],
            vec!["network".to_string(), network.protocol_name().to_string()],
        ],
        created_at: now,
    }
}

pub fn parse_suggestion(event: &Event, network: Network, now: u64) -> Result<SuggestionEvent> {
    check_event(event, network.suggestion_kind(), now)?;
    // Unlike an offer, the content does not say which network it is for, and
    // the reference sets no tags. So an untagged suggestion is taken to be
    // for the public testnet, and one of ours must name this network.
    match tag_value(event, "network") {
        Some(name) if name == network.protocol_name() => {}
        None if network == Network::Testnet => {}
        _ => return Err(Error::validation("suggestion is for another network")),
    }
    if event.content.len() > 1024 {
        return Err(Error::validation("suggestion is too large"));
    }
    let v: Value = serde_json::from_str(&event.content).map_err(|_| Error::validation("suggestion is not valid JSON"))?;
    let obj = v.as_object().ok_or_else(|| Error::validation("suggestion is not a JSON object"))?;
    let coin = obj.get("coin").and_then(Value::as_str).ok_or_else(|| Error::validation("suggestion names no coin"))?;
    let suggestion = if coin.is_empty() {
        None
    } else {
        let number = |k: &str| -> Result<f64> {
            obj.get(k).and_then(Value::as_f64).ok_or_else(|| Error::validation(format!("suggestion field {k} must be a number")))
        };
        let suggestion = PriceSuggestion { coin: coin.to_string(), exchange_rate: number("exchange_rate")?, qty: number("qty")? };
        suggestion.check()?;
        Some(suggestion)
    };
    // Since when, by the publisher's own account. A claim, so it is fenced
    // in: not after the event itself, and not absurdly long before it.
    let created_at = event.created_at.as_u64();
    let asked_at = obj
        .get("time_utc")
        .and_then(Value::as_str)
        .and_then(parse_iso_utc)
        .filter(|t| *t <= created_at)
        .map_or(created_at, |t| t.max(created_at.saturating_sub(SUGGESTION_MAX_CLAIMED_AGE_SECS)));
    Ok(SuggestionEvent {
        event_id: event.id.to_hex(),
        publisher: event.pubkey.to_hex(),
        created_at,
        suggestion,
        asked_at,
        client: tag_value(event, "client").map(sanitize_remote_text),
    })
}

// ------------------------------------------------------ private messages ---

/// Encrypt `plaintext` to `to` and wrap it in an EvrLight message event.
///
/// The payload is NIP-44 v2. The envelope is not a NIP-17 gift wrap: relays
/// and observers can see who is writing to whom and when, but not what.
pub async fn seal_message(signer: &dyn NostrSigner, network: Network, to: &str, plaintext: &str, now: u64) -> Result<Event> {
    if !is_hex_of_len(to, 64) {
        return Err(Error::validation("recipient key is not valid"));
    }
    let content = signer.encrypt(to, plaintext).await?;
    signer
        .sign(EventDraft { kind: network.dm_kind(), content, tags: vec![vec!["p".to_string(), to.to_string()]], created_at: now })
        .await
}

/// Verify and decrypt a message addressed to `signer`. Returns the sender and the text.
pub async fn open_message(signer: &dyn NostrSigner, event: &Event, network: Network, now: u64) -> Result<(String, String)> {
    check_event(event, network.dm_kind(), now)?;
    let me = signer.public_key();
    if !tag_values(event, "p").any(|p| p == me) {
        return Err(Error::validation("message is addressed to someone else"));
    }
    if now.saturating_sub(event.created_at.as_u64()) > MESSAGE_MAX_AGE_SECS {
        return Err(Error::validation("message is too old"));
    }
    let from = event.pubkey.to_hex();
    let text = signer.decrypt(&from, &event.content).await?;
    Ok((from, text))
}

// -------------------------------------------------------------- profiles ---

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    pub pubkey: String,
    pub name: Option<String>,
    pub display_name: Option<String>,
    pub about: Option<String>,
    /// Shown as text only. It is a claim by the profile's owner and is not verified here.
    pub nip05: Option<String>,
    /// Never fetched automatically; exposed so a UI may offer to show it.
    pub picture: Option<String>,
    pub updated_at: u64,
}

pub fn parse_profile(event: &Event, now: u64) -> Result<Profile> {
    check_event(event, KIND_PROFILE, now)?;
    let v: Value = serde_json::from_str(&event.content).map_err(|_| Error::validation("profile is not valid JSON"))?;
    let field = |k: &str, max: usize| -> Option<String> {
        v.get(k).and_then(Value::as_str).map(|s| s.chars().filter(|c| !c.is_control()).take(max).collect::<String>()).filter(|s| !s.is_empty())
    };
    let picture = field("picture", 300).filter(|u| u.starts_with("https://"));
    Ok(Profile {
        pubkey: event.pubkey.to_hex(),
        name: field("name", 60),
        display_name: field("display_name", 60),
        about: field("about", 400),
        nip05: field("nip05", 100),
        picture,
        updated_at: event.created_at.as_u64(),
    })
}

/// The identity's profile with a new name and description.
///
/// A profile is one replaceable event, so publishing it replaces all of it.
/// Everything else already there (`existing` is the current content, if
/// known) is therefore carried over untouched: other software may have set a
/// picture, a NIP-05 name or a website, and those are not ours to erase.
pub fn profile_draft(existing: Option<&str>, name: &str, about: &str, now: u64) -> EventDraft {
    let mut profile = existing
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    // `display_name` follows the name, unless another client has given it a
    // value of its own.
    let old_name = profile.get("name").and_then(Value::as_str).unwrap_or_default().to_string();
    let follows = profile.get("display_name").and_then(Value::as_str).is_none_or(|d| d.is_empty() || d == old_name);
    profile.insert("name".into(), name.into());
    if follows {
        profile.insert("display_name".into(), name.into());
    }
    profile.insert("about".into(), about.into());
    EventDraft { kind: KIND_PROFILE, content: Value::Object(profile).to_string(), tags: vec![], created_at: now }
}

// ------------------------------------------- listing-key endorsement (ours) ---

/// The `d` tag of this application's endorsement event.
pub fn endorsement_tag(network: Network) -> String {
    format!("evrlight-desktop/listing-keys/v1/{}", network.protocol_name())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Endorsement {
    pub seller: String,
    pub listing_keys: Vec<String>,
    pub created_at: u64,
}

/// **Experimental, application-specific.** An event signed by a seller's
/// identity key naming the per-listing keys that publish offers on its
/// behalf. It lets a buyer check that an offer's `seller_pubkey` claim is
/// backed by that identity, without the identity key having to sign every
/// offer refresh or decrypt every message.
pub fn endorsement_draft(network: Network, listing_keys: &[String], now: u64) -> EventDraft {
    let content = json!({ "v": 1, "network": network.protocol_name(), "listing_keys": listing_keys });
    EventDraft {
        kind: KIND_APP_DATA,
        content: content.to_string(),
        tags: vec![vec!["d".to_string(), endorsement_tag(network)], vec!["client".to_string(), CLIENT_TAG.to_string()]],
        created_at: now,
    }
}

pub fn parse_endorsement(event: &Event, network: Network, now: u64) -> Result<Endorsement> {
    check_event(event, KIND_APP_DATA, now)?;
    if tag_value(event, "d") != Some(endorsement_tag(network).as_str()) {
        return Err(Error::validation("not a listing-key endorsement for this network"));
    }
    let v: Value = serde_json::from_str(&event.content).map_err(|_| Error::validation("endorsement is not valid JSON"))?;
    if v.get("v").and_then(Value::as_u64) != Some(1) || v.get("network").and_then(Value::as_str) != Some(network.protocol_name()) {
        return Err(Error::validation("endorsement version or network is not supported"));
    }
    let keys = v.get("listing_keys").and_then(Value::as_array).ok_or_else(|| Error::validation("endorsement has no keys"))?;
    if keys.len() > 200 {
        return Err(Error::validation("endorsement lists too many keys"));
    }
    let listing_keys: Vec<String> = keys.iter().filter_map(Value::as_str).filter(|k| is_hex_of_len(k, 64)).map(str::to_string).collect();
    if listing_keys.len() != keys.len() {
        return Err(Error::validation("endorsement contains malformed keys"));
    }
    Ok(Endorsement { seller: event.pubkey.to_hex(), listing_keys, created_at: event.created_at.as_u64() })
}

// ---------------------------------------------------- listing announcement ---

/// A quantity or price as a person writes it: no trailing zeros, no exponent.
fn plain_number(x: f64) -> String {
    let text = format!("{x:.8}");
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// The Evrmore project's reference EvrLight buyer: a web page that speaks
/// this protocol and can buy from one of our listings with nothing installed
/// but a Lightning wallet. It is not part of this application and is not
/// under our control.
pub const REFERENCE_BUYER_PAGE: &str = "https://evrmoreorg.github.io/EvrLight_buyer/";

/// Percent-encoding of one query-string value (RFC 3986 unreserved set kept).
/// Asset names can hold `#`, `/` and `~`, which must not be left raw.
fn query_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for b in value.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// A link that opens the reference buyer page on one seller's offers for one
/// asset, so that somebody can buy without installing anything.
///
/// It carries nothing private: the asset name and the seller's public
/// identity are both in the offer that page reads anyway, and
/// `buyer_privkey=random` asks it to use a fresh throwaway Nostr identity
/// rather than prompting the visitor for a key (that page refuses a real key
/// in a URL). `None` for a private test chain, which a public page cannot
/// reach, and for a malformed identity.
///
/// The interface builds the same link for its copy button; keep this and
/// `src/lib/buyLink.ts` in step.
pub fn buy_link(network: Network, asset: &str, seller_pubkey: &str) -> Option<String> {
    match network {
        Network::Testnet => {}
        Network::Regtest => return None,
    }
    if !is_hex_of_len(seller_pubkey, 64) {
        return None;
    }
    Some(format!(
        "{REFERENCE_BUYER_PAGE}?network=testnet&coin={}&seller_keys={seller_pubkey}&buyer_privkey=random",
        query_escape(asset)
    ))
}

/// The words of a listing's announcement. Plain text for people: it says
/// what is for sale, that it is not real money, that the note itself cannot
/// be bought from, and where it can be bought instead.
pub fn announcement_text(
    network: Network,
    asset: &str,
    min_quantity: f64,
    max_quantity: f64,
    sats_per_unit: f64,
    buy_link: Option<&str>,
) -> String {
    let (chain, warning) = match network {
        Network::Testnet => ("Evrmore testnet", "TESTNET: these are test assets and test coins. They have no real value."),
        Network::Regtest => ("a private Evrmore test chain", "PRIVATE TEST CHAIN: nothing here exists outside one developer's computer."),
    };
    let quantity = if min_quantity == max_quantity {
        format!("{} per sale", plain_number(min_quantity))
    } else {
        format!("{} to {} per sale", plain_number(min_quantity), plain_number(max_quantity))
    };
    let how_to_buy = match buy_link {
        Some(link) => format!(
            "This note is an announcement only and cannot be bought from. To buy, open this page in a browser and pay with a Lightning wallet:\n{link}\n\nThat page is the Evrmore project's own EvrLight buyer, not this application."
        ),
        None => "This note is an announcement only and cannot be bought from. To buy, open the listing in EvrLight Desktop or on the EvrLight buyer page, connected to a relay this note is on.".to_string(),
    };
    format!(
        "Selling {asset} on {chain}: {quantity}, at {} sats each, paid over Bitcoin Lightning (test network) using EvrLight.\n\n{warning}\n\n{how_to_buy}",
        plain_number(sats_per_unit)
    )
}

/// A plain note announcing a listing, for the seller's identity to sign.
///
/// `created_at` is the listing's own creation time, so that building it
/// again gives the very same event and a retry cannot post a second note.
#[allow(clippy::too_many_arguments)]
pub fn announcement_draft(
    network: Network,
    asset: &str,
    min_quantity: f64,
    max_quantity: f64,
    sats_per_unit: f64,
    created_at: u64,
    expires_at: Option<u64>,
    buy_link: Option<&str>,
) -> EventDraft {
    let mut tags = vec![
        vec!["client".to_string(), CLIENT_TAG.to_string()],
        vec!["t".to_string(), "evrlight".to_string()],
        vec!["t".to_string(), "evrmore".to_string()],
    ];
    if let Some(t) = expires_at {
        tags.push(vec!["expiration".to_string(), t.to_string()]);
    }
    EventDraft { kind: KIND_NOTE, content: announcement_text(network, asset, min_quantity, max_quantity, sats_per_unit, buy_link), tags, created_at }
}

/// NIP-09 deletion request for one of our own events.
pub fn deletion_draft(event_id: &str, kind: u16, now: u64) -> EventDraft {
    EventDraft {
        kind: KIND_DELETION,
        content: "withdrawn".into(),
        tags: vec![vec!["e".to_string(), event_id.to_string()], vec!["k".to_string(), kind.to_string()]],
        created_at: now,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nostr::signer::LocalSigner;
    use crate::protocol::offer::tests::LIVE_OFFER;

    const NOW: u64 = 1_795_950_000;

    #[derive(Deserialize)]
    struct Captured {
        offers: Vec<Value>,
        statuses: Vec<Value>,
        ads: Vec<Value>,
    }

    fn captured() -> Captured {
        serde_json::from_str(include_str!("../../tests/fixtures/relay_events.json")).unwrap()
    }

    fn offer() -> Offer {
        Offer::from_json(LIVE_OFFER, Network::Testnet).unwrap()
    }

    #[test]
    fn real_offer_events_from_the_public_relay_verify_and_parse() {
        let c = captured();
        assert!(!c.offers.is_empty());
        for raw in &c.offers {
            let event = event_from_json(&raw.to_string()).unwrap();
            let parsed = parse_offer(&event, Network::Testnet, NOW).unwrap();
            assert_eq!(parsed.publisher, raw["pubkey"].as_str().unwrap());
            assert_eq!(parsed.event_id, raw["id"].as_str().unwrap());
            assert_eq!(parsed.offer.asset_name, "SWAPASSET");
            assert!(parsed.offer.price(parsed.offer.asset_min_amount).unwrap().total_sats > 0);
            // The demo service signs with its own key and names a different seller.
            assert_ne!(parsed.publisher, parsed.offer.seller_pubkey);
            assert!(parsed.is_stale(NOW));
        }
    }

    #[test]
    fn real_status_events_from_the_public_relay_verify_and_parse() {
        let c = captured();
        let mut seen = Vec::new();
        for raw in &c.statuses {
            let event = event_from_json(&raw.to_string()).unwrap();
            let s = parse_status(&event, Network::Testnet, NOW).unwrap();
            assert_eq!(s.offer_id.len(), 64);
            seen.push(s.status);
        }
        for expected in ["offer_taken", "buyer_never_paid", "buyer_invoice_settled"] {
            assert!(seen.iter().any(|s| s == expected), "no captured {expected} status in {seen:?}");
        }
        // Service advertisements are a different kind and are not mistaken for offers.
        let ad = event_from_json(&c.ads[0].to_string()).unwrap();
        assert!(parse_offer(&ad, Network::Testnet, NOW).is_err());
    }

    #[test]
    fn tampered_real_event_fails_verification() {
        let c = captured();
        let mut raw = c.offers[0].clone();
        // Lower the price in the content without re-signing.
        let content = raw["content"].as_str().unwrap().replace("\"rate_asset_per_btc\":20000000", "\"rate_asset_per_btc\":90000000");
        assert_ne!(content, raw["content"].as_str().unwrap());
        raw["content"] = content.into();
        let event = event_from_json(&raw.to_string()).unwrap();
        assert!(parse_offer(&event, Network::Testnet, NOW).is_err());

        // A forged signature.
        let mut raw = c.offers[0].clone();
        let sig = raw["sig"].as_str().unwrap().to_string();
        let flipped = if sig.starts_with('0') { format!("1{}", &sig[1..]) } else { format!("0{}", &sig[1..]) };
        raw["sig"] = flipped.into();
        let event = event_from_json(&raw.to_string()).unwrap();
        assert!(parse_offer(&event, Network::Testnet, NOW).is_err());

        assert!(event_from_json("{}").is_err());
        assert!(event_from_json("not json").is_err());
        assert!(event_from_json(&"x".repeat(70_000)).is_err());
    }

    #[tokio::test]
    async fn our_offers_round_trip_and_keep_the_reference_content_shape() {
        let signer = LocalSigner::generate();
        let draft = offer_draft(&offer(), NOW, Some(NOW + 3600));
        // The content is exactly the reference's 13 fields; extras are tags.
        let content: Value = serde_json::from_str(&draft.content).unwrap();
        assert_eq!(content.as_object().unwrap().len(), 13);
        let event = signer.sign(draft).await.unwrap();
        let parsed = parse_offer(&event, Network::Testnet, NOW).unwrap();
        assert_eq!(parsed.offer, offer());
        assert_eq!(parsed.expires_at, Some(NOW + 3600));
        assert_eq!(parsed.client.as_deref(), Some(CLIENT_TAG));
        assert!(!parsed.is_expired(NOW));
        assert!(parsed.is_expired(NOW + 3600));
        assert!(!parsed.is_stale(NOW + 60));
        assert!(parsed.is_stale(NOW + 16 * 60));
    }

    #[tokio::test]
    async fn offers_of_the_wrong_kind_network_or_time_are_rejected() {
        let signer = LocalSigner::generate();
        // Wrong network in the content.
        let event = signer.sign(offer_draft(&offer(), NOW, None)).await.unwrap();
        assert!(parse_offer(&event, Network::Regtest, NOW).is_err());
        // Right content, wrong kind.
        let mut draft = offer_draft(&offer(), NOW, None);
        draft.kind = 1;
        let event = signer.sign(draft).await.unwrap();
        assert!(parse_offer(&event, Network::Testnet, NOW).is_err());
        // Dated an hour ahead.
        let event = signer.sign(offer_draft(&offer(), NOW + 3600, None)).await.unwrap();
        assert!(parse_offer(&event, Network::Testnet, NOW).is_err());
        // Malformed content.
        let mut draft = offer_draft(&offer(), NOW, None);
        draft.content = "{\"offer_id\":1}".into();
        let event = signer.sign(draft).await.unwrap();
        assert!(parse_offer(&event, Network::Testnet, NOW).is_err());
    }

    #[tokio::test]
    async fn status_notes_carry_no_buyer_information() {
        let signer = LocalSigner::generate();
        let draft = status_draft(&offer(), Some(&"ab".repeat(32)), StatusNote::BuyerInvoicePaid, NOW);
        assert!(!draft.tags.iter().any(|t| t[0] == "p"), "no buyer key in tags");
        let content: Value = serde_json::from_str(&draft.content).unwrap();
        let keys: Vec<&String> = content.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["asset_name", "seller_pubkey", "status"]);
        let event = signer.sign(draft).await.unwrap();
        let parsed = parse_status(&event, Network::Testnet, NOW).unwrap();
        assert_eq!(parsed.status, "buyer_invoice_paid");
        assert_eq!(parsed.offer_id, offer().offer_id);
        assert_eq!(parsed.meaning(), StatusMeaning::Taken, "a buyer is part way through");

        let taken = signer.sign(status_draft(&offer(), None, StatusNote::OfferTaken, NOW)).await.unwrap();
        assert_eq!(parse_status(&taken, Network::Testnet, NOW).unwrap().meaning(), StatusMeaning::Taken);

        // A sale that never started leaves the offer where it was. The
        // seller sends "funding_failed" while going on offering it.
        assert_eq!(status_meaning("funding_failed"), StatusMeaning::StillOpen);
        assert_eq!(status_meaning("buyer_never_paid"), StatusMeaning::StillOpen);
        assert_eq!(status_meaning("offer_withdrawn"), StatusMeaning::Withdrawn);
        assert_eq!(status_meaning("buyer_invoice_settled"), StatusMeaning::Sold);
        assert_eq!(status_meaning("purchase_delivered"), StatusMeaning::Sold);
        // Anything unknown is treated as a buyer having it, not as an opening.
        assert_eq!(status_meaning("something_new"), StatusMeaning::Taken);

        // Missing d tag, or a status value that is not a plain identifier.
        let mut bad = status_draft(&offer(), None, StatusNote::OfferTaken, NOW);
        bad.tags.clear();
        assert!(parse_status(&signer.sign(bad).await.unwrap(), Network::Testnet, NOW).is_err());
        let mut bad = status_draft(&offer(), None, StatusNote::OfferTaken, NOW);
        bad.content = "{\"status\":\"<script>\"}".into();
        assert!(parse_status(&signer.sign(bad).await.unwrap(), Network::Testnet, NOW).is_err());
    }

    /// The only price suggestion on wss://nostr4evr.evrmorecoin.org when it
    /// was read on 2026-11-30, published by the reference buyer page.
    const LIVE_SUGGESTION: &str = r#"{"content":"{\"coin\":\"evrx\",\"exchange_rate\":1000000000,\"qty\":1000000000,\"time_utc\":\"2026-10-11T21:32:16.361Z\"}","created_at":1791754336,"id":"d5fe6c14db2a5f4a1a8682cfec994abdb1e92f9ba83439df8e57d40237c0eb0f","kind":10044,"pubkey":"1f532ca5a620435fbf4b0bc4880fd991e68b63aaef20c56bc3d313eac5a14c0a","sig":"7f8fcb9ecc795cc384bc8d1e8347bbab3c24dcd11e65c4434afb69eb78b741bfbc04dfa736cc94b4c24f28fbb6f89c95511ebdb76d9803d3baceb3dcf7d5712f","tags":[]}"#;

    fn wish() -> PriceSuggestion {
        PriceSuggestion { coin: "TICKET".into(), exchange_rate: 125_000.0, qty: 5.0 }
    }

    #[test]
    fn a_real_price_suggestion_from_the_public_relay_verifies_and_parses() {
        let event = event_from_json(LIVE_SUGGESTION).unwrap();
        let parsed = parse_suggestion(&event, Network::Testnet, NOW).unwrap();
        assert_eq!(parsed.publisher, "1f532ca5a620435fbf4b0bc4880fd991e68b63aaef20c56bc3d313eac5a14c0a");
        let s = parsed.suggestion.clone().unwrap();
        assert_eq!((s.coin.as_str(), s.exchange_rate, s.qty), ("evrx", 1e9, 1e9));
        assert_eq!(s.sats_per_unit(), 0.1);
        assert_eq!(parsed.client, None);
        // Seven weeks old when read: far too old to show.
        assert!(parsed.is_stale(NOW));
        // That page stamps each re-send with the current time, so "asking since" is the event's own time.
        assert_eq!(parsed.asked_at, parsed.created_at);
        assert_eq!(parse_iso_utc("2026-10-11T21:32:16.361Z"), Some(parsed.created_at));
        // Our timestamps are written the way that page writes them.
        assert_eq!(iso_utc(parsed.created_at), "2026-10-11T21:32:16.000Z");
        assert_eq!(iso_utc(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso_utc(951_782_400), "2000-02-29T00:00:00.000Z");
        // It carries no network tag, so a regtest instance does not take it as its own.
        assert!(parse_suggestion(&event, Network::Regtest, NOW).is_err());
        // Tampering with the price breaks the signature.
        let forged = LIVE_SUGGESTION.replace("\\\"qty\\\":1000000000", "\\\"qty\\\":1");
        assert_ne!(forged, LIVE_SUGGESTION);
        assert!(parse_suggestion(&event_from_json(&forged).unwrap(), Network::Testnet, NOW).is_err());
    }

    #[tokio::test]
    async fn our_suggestions_round_trip_and_keep_the_reference_content_shape() {
        let signer = LocalSigner::generate();
        let draft = suggestion_draft(Network::Testnet, Some(&wish()), NOW);
        assert_eq!(draft.kind, 10044);
        assert_eq!(draft.content, r#"{"coin":"TICKET","exchange_rate":125000,"qty":5,"time_utc":"2026-11-29T11:00:00.000Z"}"#);
        let parsed = parse_suggestion(&signer.sign(draft).await.unwrap(), Network::Testnet, NOW).unwrap();
        assert_eq!(parsed.suggestion, Some(wish()));
        assert_eq!(parsed.suggestion.as_ref().unwrap().sats_per_unit(), 800.0);
        assert_eq!(parsed.publisher, signer.public_key());
        assert_eq!(parsed.client.as_deref(), Some(CLIENT_TAG));
        assert!(!parsed.is_stale(NOW + SUGGESTION_STALE_SECS));
        assert!(parsed.is_stale(NOW + SUGGESTION_STALE_SECS + 1));

        // Clearing is the reference's blank content, and reads back as "nothing wanted".
        let blank = suggestion_draft(Network::Testnet, None, NOW);
        assert_eq!(blank.content, r#"{"coin":"","exchange_rate":null,"qty":null,"time_utc":""}"#);
        assert_eq!(parse_suggestion(&signer.sign(blank).await.unwrap(), Network::Testnet, NOW).unwrap().suggestion, None);

        // Plain EVR can be asked for; fractions survive.
        let evr = PriceSuggestion { coin: "EVR".into(), exchange_rate: 1e8 / 3.0, qty: 0.5 };
        let parsed = parse_suggestion(&signer.sign(suggestion_draft(Network::Testnet, Some(&evr), NOW)).await.unwrap(), Network::Testnet, NOW).unwrap();
        assert_eq!(parsed.suggestion, Some(evr));

        // A regtest suggestion is tagged, and only a regtest instance accepts it.
        let event = signer.sign(suggestion_draft(Network::Regtest, Some(&wish()), NOW)).await.unwrap();
        assert!(parse_suggestion(&event, Network::Regtest, NOW).is_ok());
        assert!(parse_suggestion(&event, Network::Testnet, NOW).is_err());
    }

    #[tokio::test]
    async fn a_suggestion_says_since_when_it_has_stood_within_limits() {
        let signer = LocalSigner::generate();
        let parse = |draft: EventDraft| {
            let signer = &signer;
            async move { parse_suggestion(&signer.sign(draft).await.unwrap(), Network::Testnet, NOW + 10_000).unwrap() }
        };
        // Made three hours ago and re-sent just now: last refreshed now, asking for three hours.
        let draft = suggestion_draft_since(Network::Testnet, Some(&wish()), NOW - 3 * 3600, NOW);
        assert!(draft.content.contains("\"time_utc\":\"2026-11-29T08:00:00.000Z\""), "{}", draft.content);
        let parsed = parse(draft).await;
        assert_eq!((parsed.created_at, parsed.asked_at), (NOW, NOW - 3 * 3600));

        // The time is the publisher's claim, so it is fenced in.
        let with_time = |time: &str| {
            let mut draft = suggestion_draft(Network::Testnet, Some(&wish()), NOW);
            draft.content = draft.content.replace("2026-11-29T11:00:00.000Z", time);
            draft
        };
        // From the future: taken as the event's own time.
        assert_eq!(parse(with_time("2031-01-01T00:00:00.000Z")).await.asked_at, NOW);
        // Years ago: capped.
        assert_eq!(parse(with_time("2020-01-01T00:00:00.000Z")).await.asked_at, NOW - SUGGESTION_MAX_CLAIMED_AGE_SECS);
        // Not a date in the expected shape: ignored, and the suggestion still counts.
        for junk in ["", "yesterday", "2026-13-01T00:00:00.000Z", "2026-11-29 11:00:00", "2026-11-29T11:00:00+01:00", "2026-11-29T25:00:00Z", "١٢٣٤-11-29T11:00:00Z"] {
            let parsed = parse(with_time(junk)).await;
            assert_eq!(parsed.asked_at, NOW, "{junk}");
            assert_eq!(parsed.suggestion, Some(wish()));
        }
        // Without milliseconds is read too, and the two functions agree with each other.
        assert_eq!(parse_iso_utc("2026-11-29T11:00:00Z"), Some(NOW));
        for t in [0, 951_782_400, 1_709_251_199, NOW, 4_102_444_800] {
            assert_eq!(parse_iso_utc(&iso_utc(t)), Some(t));
        }
        // A re-send never claims to have started after it was sent.
        let draft = suggestion_draft_since(Network::Testnet, Some(&wish()), NOW + 500, NOW);
        assert_eq!(parse(draft).await.asked_at, NOW);
    }

    #[tokio::test]
    async fn malformed_suggestions_are_rejected() {
        let signer = LocalSigner::generate();
        let with_content = |content: String| {
            let mut draft = suggestion_draft(Network::Testnet, Some(&wish()), NOW);
            draft.content = content;
            draft
        };
        for (why, content) in [
            ("not JSON", "wanted: tickets".to_string()),
            ("not an object", "[1,2,3]".to_string()),
            ("no coin", r#"{"exchange_rate":1,"qty":1}"#.to_string()),
            ("coin is not text", r#"{"coin":7,"exchange_rate":1,"qty":1}"#.to_string()),
            ("coin is not a usable name", r#"{"coin":"<b>","exchange_rate":1,"qty":1}"#.to_string()),
            ("restricted asset", r#"{"coin":"$LOCKED","exchange_rate":1,"qty":1}"#.to_string()),
            ("name too short", r#"{"coin":"AB","exchange_rate":1,"qty":1}"#.to_string()),
            ("rate missing", r#"{"coin":"TICKET","qty":1}"#.to_string()),
            ("rate as text", r#"{"coin":"TICKET","exchange_rate":"125000","qty":1}"#.to_string()),
            ("rate of zero", r#"{"coin":"TICKET","exchange_rate":0,"qty":1}"#.to_string()),
            ("negative rate", r#"{"coin":"TICKET","exchange_rate":-5,"qty":1}"#.to_string()),
            ("absurd rate", r#"{"coin":"TICKET","exchange_rate":1e30,"qty":1}"#.to_string()),
            ("quantity of zero", r#"{"coin":"TICKET","exchange_rate":1,"qty":0}"#.to_string()),
            ("more than can exist", r#"{"coin":"TICKET","exchange_rate":1,"qty":22000000000}"#.to_string()),
            ("blank coin but null is not text", r#"{"coin":null,"exchange_rate":null,"qty":null}"#.to_string()),
            ("oversized", format!(r#"{{"coin":"TICKET","exchange_rate":1,"qty":1,"note":"{}"}}"#, "x".repeat(1100))),
        ] {
            let event = signer.sign(with_content(content)).await.unwrap();
            assert!(parse_suggestion(&event, Network::Testnet, NOW).is_err(), "accepted: {why}");
        }
        // Right content, wrong kind: an offer-kind event is not a suggestion.
        let mut draft = suggestion_draft(Network::Testnet, Some(&wish()), NOW);
        draft.kind = 10042;
        assert!(parse_suggestion(&signer.sign(draft).await.unwrap(), Network::Testnet, NOW).is_err());
        // Dated an hour ahead.
        let event = signer.sign(suggestion_draft(Network::Testnet, Some(&wish()), NOW + 3600)).await.unwrap();
        assert!(parse_suggestion(&event, Network::Testnet, NOW).is_err());
        // Out-of-range values are refused before anything is signed, too.
        assert!(PriceSuggestion { coin: "TICKET".into(), exchange_rate: f64::NAN, qty: 1.0 }.check().is_err());
        assert!(PriceSuggestion { coin: "TICKET".into(), exchange_rate: 1.0, qty: f64::INFINITY }.check().is_err());
        assert!(PriceSuggestion { coin: "#TAG".into(), exchange_rate: 1.0, qty: 1.0 }.check().is_err());
    }

    #[tokio::test]
    async fn messages_are_bound_to_sender_recipient_and_time() {
        let alice = LocalSigner::generate();
        let bob = LocalSigner::generate();
        let eve = LocalSigner::generate();
        let event = seal_message(&alice, Network::Testnet, &bob.public_key(), "hello", NOW).await.unwrap();
        assert_eq!(event.kind.as_u16(), 4044);
        assert!(!event.content.contains("hello"));

        let (from, text) = open_message(&bob, &event, Network::Testnet, NOW + 5).await.unwrap();
        assert_eq!(from, alice.public_key());
        assert_eq!(text, "hello");

        // Not addressed to Eve; and she cannot decrypt it anyway.
        assert!(open_message(&eve, &event, Network::Testnet, NOW).await.is_err());
        // Replayed after the window.
        assert!(open_message(&bob, &event, Network::Testnet, NOW + MESSAGE_MAX_AGE_SECS + 1).await.is_err());
        // Eve re-addresses Alice's ciphertext to herself under her own signature:
        // the p tag now matches, but decryption against Eve's key fails.
        let stolen = eve
            .sign(EventDraft { kind: 4044, content: event.content.clone(), tags: vec![vec!["p".into(), bob.public_key()]], created_at: NOW })
            .await
            .unwrap();
        assert!(open_message(&bob, &stolen, Network::Testnet, NOW).await.is_err());
        // Wrong kind (an ordinary note).
        let note = alice.sign(EventDraft { kind: 1, content: event.content.clone(), tags: vec![vec!["p".into(), bob.public_key()]], created_at: NOW }).await.unwrap();
        assert!(open_message(&bob, &note, Network::Testnet, NOW).await.is_err());
        assert!(seal_message(&alice, Network::Testnet, "nothex", "x", NOW).await.is_err());
    }

    #[tokio::test]
    async fn profiles_are_sanitised() {
        let signer = LocalSigner::generate();
        let mut draft = profile_draft(None, "Ticket\u{7} Shop", "We sell tickets", NOW);
        let mut v: Value = serde_json::from_str(&draft.content).unwrap();
        v["picture"] = "http://tracker.example/pixel.png".into();
        v["nip05"] = "shop@example.com".into();
        v["about"] = "x".repeat(2000).into();
        draft.content = v.to_string();
        let p = parse_profile(&signer.sign(draft).await.unwrap(), NOW).unwrap();
        assert_eq!(p.name.as_deref(), Some("Ticket Shop"));
        assert_eq!(p.about.unwrap().len(), 400);
        assert_eq!(p.nip05.as_deref(), Some("shop@example.com"));
        assert_eq!(p.picture, None, "non-https picture links are dropped");
        assert_eq!(p.pubkey, signer.public_key());
    }

    #[test]
    fn a_buy_link_names_the_asset_and_the_seller_and_carries_nothing_else() {
        const SELLER: &str = "fa58ba1ac4d03440523d8ec831b3b8b4187e13b0c72ed933834aa64d4c0010e2";
        let link = buy_link(Network::Testnet, "EVRLIGHT_TEST", SELLER).unwrap();
        // The exact string the interface must also produce; see src/lib/buyLink.ts.
        assert_eq!(
            link,
            "https://evrmoreorg.github.io/EvrLight_buyer/?network=testnet&coin=EVRLIGHT_TEST\
             &seller_keys=fa58ba1ac4d03440523d8ec831b3b8b4187e13b0c72ed933834aa64d4c0010e2&buyer_privkey=random"
        );
        // A unique asset's "#" has to be escaped or it would cut the link short.
        let unique = buy_link(Network::Testnet, "EVRLIGHT_DEMO#EvrLight", SELLER).unwrap();
        assert!(unique.contains("coin=EVRLIGHT_DEMO%23EvrLight"), "{unique}");
        assert!(!unique.contains('#'));
        // No private test chain (the page cannot reach it) and no malformed key.
        assert_eq!(buy_link(Network::Regtest, "EVRLIGHT_TEST", SELLER), None);
        assert_eq!(buy_link(Network::Testnet, "EVRLIGHT_TEST", "nope"), None);
        assert_eq!(buy_link(Network::Testnet, "EVRLIGHT_TEST", &SELLER.replace('f', "g")), None);
    }

    #[tokio::test]
    async fn a_listing_announcement_is_a_plain_note_that_says_what_it_is() {
        let text = announcement_text(Network::Testnet, "EVRLIGHT_TEST", 1.0, 10.0, 1000.0, None);
        assert!(text.starts_with("Selling EVRLIGHT_TEST on Evrmore testnet: 1 to 10 per sale, at 1000 sats each,"), "{text}");
        assert!(text.contains("TESTNET") && text.contains("no real value"));
        assert!(text.contains("announcement only and cannot be bought from"));
        // One size only, fractions, and prices below one sat read naturally.
        assert!(announcement_text(Network::Testnet, "PASS", 1.0, 1.0, 15000.0, None).contains(": 1 per sale, at 15000 sats each"));
        assert!(announcement_text(Network::Testnet, "NOTE", 0.5, 2.25, 0.3, None).contains(": 0.5 to 2.25 per sale, at 0.3 sats each"));
        assert!(announcement_text(Network::Regtest, "PASS", 1.0, 1.0, 1.0, None).contains("private Evrmore test chain"));
        assert!(!text.contains("e-") && !text.contains(".0 "));

        // With a link, the note says where to buy and nothing else changes.
        let linked = announcement_text(Network::Testnet, "EVRLIGHT_TEST", 1.0, 10.0, 1000.0, Some("https://example.invalid/?coin=X"));
        assert!(linked.starts_with("Selling EVRLIGHT_TEST on Evrmore testnet: 1 to 10 per sale,"));
        assert!(linked.contains("cannot be bought from. To buy, open this page in a browser"));
        assert!(linked.contains("https://example.invalid/?coin=X"));
        assert!(linked.contains("not this application"));

        let draft = announcement_draft(Network::Testnet, "EVRLIGHT_TEST", 1.0, 10.0, 1000.0, NOW, Some(NOW + 3600), None);
        assert_eq!(draft.kind, 1);
        assert_eq!(draft.created_at, NOW);
        assert!(draft.tags.contains(&vec!["expiration".to_string(), (NOW + 3600).to_string()]));
        assert!(draft.tags.contains(&vec!["t".to_string(), "evrlight".to_string()]));
        // No reply, mention or reference tags: it is nobody's reply and names no buyer.
        assert!(draft.tags.iter().all(|t| !["e", "p", "a", "q"].contains(&t[0].as_str())));
        let unlimited = announcement_draft(Network::Testnet, "EVRLIGHT_TEST", 1.0, 10.0, 1000.0, NOW, None, None);
        assert!(unlimited.tags.iter().all(|t| t[0] != "expiration"));

        // Built twice, it is the same event: a retry cannot post a second note.
        let signer = LocalSigner::generate();
        let first = signer.sign(draft.clone()).await.unwrap();
        let again = signer.sign(draft).await.unwrap();
        assert_eq!(first.id, again.id);
        first.verify().unwrap();
        // And it is not mistaken for any of the events this application reads.
        assert!(parse_offer(&first, Network::Testnet, NOW).is_err());
        assert!(parse_suggestion(&first, Network::Testnet, NOW).is_err());
    }

    #[test]
    fn editing_a_profile_keeps_what_other_software_put_there() {
        // A first profile: just the two things this application edits.
        let fresh: Value = serde_json::from_str(&profile_draft(None, "HarbourSupply", "Sells tickets", NOW).content).unwrap();
        assert_eq!(fresh, json!({ "name": "HarbourSupply", "display_name": "HarbourSupply", "about": "Sells tickets" }));

        // A profile another client has added to: nothing of theirs is lost.
        let elsewhere = json!({ "name": "HarbourSupply", "display_name": "HarbourSupply", "about": "", "picture": "https://img.example/me.png",
            "banner": "https://img.example/wide.png", "nip05": "harbour@example.com", "website": "https://example.com", "lud16": "harbour@wallet.example" });
        let edited: Value = serde_json::from_str(&profile_draft(Some(&elsewhere.to_string()), "Harbour", "Now sells coupons too", NOW).content).unwrap();
        let mut expected = elsewhere.clone();
        expected["name"] = "Harbour".into();
        expected["display_name"] = "Harbour".into();
        expected["about"] = "Now sells coupons too".into();
        assert_eq!(edited, expected);

        // A display name chosen separately from the name is left alone.
        let separate = json!({ "name": "harbour", "display_name": "Harbour Supply Ltd", "picture": "https://img.example/me.png" });
        let edited: Value = serde_json::from_str(&profile_draft(Some(&separate.to_string()), "harboursupply", "x", NOW).content).unwrap();
        assert_eq!(edited, json!({ "name": "harboursupply", "display_name": "Harbour Supply Ltd", "picture": "https://img.example/me.png", "about": "x" }));

        // Content that is not a JSON object cannot be built on; a clean profile results.
        for junk in ["", "not json", "[1,2]", "\"text\""] {
            let made: Value = serde_json::from_str(&profile_draft(Some(junk), "A", "B", NOW).content).unwrap();
            assert_eq!(made, json!({ "name": "A", "display_name": "A", "about": "B" }), "{junk}");
        }
    }

    #[tokio::test]
    async fn endorsement_links_listing_keys_to_an_identity() {
        let identity = LocalSigner::generate();
        let listing_key = "cd".repeat(32);
        let event = identity.sign(endorsement_draft(Network::Testnet, &[listing_key.clone()], NOW)).await.unwrap();
        let e = parse_endorsement(&event, Network::Testnet, NOW).unwrap();
        assert_eq!(e.seller, identity.public_key());
        assert_eq!(e.listing_keys, vec![listing_key]);
        // Not valid for another network.
        assert!(parse_endorsement(&event, Network::Regtest, NOW).is_err());
        // Malformed key lists are rejected outright rather than partially accepted.
        let mut draft = endorsement_draft(Network::Testnet, &["cd".repeat(32)], NOW);
        draft.content = draft.content.replace(&"cd".repeat(32), "nothex");
        assert!(parse_endorsement(&identity.sign(draft).await.unwrap(), Network::Testnet, NOW).is_err());
        // Any other application's kind-30078 data is ignored.
        let mut draft = endorsement_draft(Network::Testnet, &[], NOW);
        draft.tags[0][1] = "some-other-app".into();
        assert!(parse_endorsement(&identity.sign(draft).await.unwrap(), Network::Testnet, NOW).is_err());
    }
}
