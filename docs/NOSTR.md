# Nostr integration

Nostr is this application's bulletin board and doorbell: listings are posted
to relays, buyers find them there, and the two messages needed to start a
trade travel through relays encrypted. It is **not** the payment or
asset-transfer mechanism. Every decision that affects funds is taken from the
Evrmore chain and the Lightning node, never from a Nostr event.

## 1. What exists, what is proposed, what is ours

| Thing | Standing | Evidence |
|---|---|---|
| Offer, status and encrypted-message event kinds used by EvrLight | **Existing convention of the EvrLight demo.** Not a NIP. Kind numbers are private to that project. | Reference buyer/seller source; live events on `wss://nostr4evr.evrmorecoin.org` |
| Price suggestion event kind (10044) | **Existing convention of the EvrLight demo**, published by the reference buyer page. Not a NIP. In the copy of that page read for this work it only shows the user's own suggestion; nothing in the published reference code reads other people's. | Reference buyer source; one event on `wss://nostr4evr.evrmorecoin.org` (2026-11-30) |
| Using Nostr for swap coordination (not only discovery) | **Existing.** The reference buyer sends its acceptance and receives its invoice over Nostr. | Reference buyer source |
| Hans Schmidt's Nostr4Evr page | **A vision.** The page describes itself as "brain-storming thoughts". Nothing in it is a standard. | The page (dated 2023-10-30) |
| "A Nostr public key is also an Evrmore address" | **A convention of the reference buyer**, offered as a convenience default. See section 6. | Reference buyer source, `nostr4evr_addy` |
| Profile metadata (kind 0), deletion requests (kind 5), expiration tag, NIP-44 v2 payload encryption, application data (kind 30078) | **Nostr standards** (NIP-01, NIP-09, NIP-40, NIP-44, NIP-78) | NIPs repository |
| Listing-key endorsement | **This application's own experimental format.** No other software is known to read it. | Section 4.5 |
| Announcing a listing in an ordinary note (kind 1) | **This application's own choice**, off unless the seller asks. The note is standard (NIP-01); using one to advertise an EvrLight listing is not part of EvrLight or of any NIP. | Section 4.7 |

### Standards considered and not used

- **NIP-15 (marketplace) / NIP-99 (classified listings, kind 30402).** General
  listing formats with free-form prices. They cannot express what a buyer's
  software must verify to trade safely here (refund key, rates that determine
  the exact invoice amount, protocol version), and no client that renders them
  can execute an EvrLight purchase. Publishing a NIP-99 mirror of each listing
  for visibility in other clients is possible future work; it would be an
  advertisement, not something another client could act on.
- **NIP-69 (peer-to-peer order events).** Designed for fiat/bitcoin order
  books with a different trade flow.
- **NIP-17 / NIP-59 (private messages with gift wrap).** Would hide who is
  talking to whom. Not used because the existing EvrLight buyers and services
  speak kind 4044, and interoperability with them was the priority. See
  section 7 for what this costs in privacy.
- **NIP-46 (remote signing).** Evaluated; see section 5.

## 2. Roles of keys

| Key | Lifetime | Signs | Decrypts |
|---|---|---|---|
| **Seller identity** (optional for browsing, required to sell) | Long-lived, user-controlled | Profile (kind 0), listing-key endorsement (kind 30078), an announcement note (kind 1) when asked | Nothing |
| **Listing key** (one per listing, derived from the app seed) | Life of the listing | Offers, status notes, replies to buyers, deletion request | Buyers' requests |
| **Purchase key** (one per purchase, derived from the app seed) | One purchase | The request to the seller | The seller's reply |
| **Suggestion key** (one per asset asked for, derived from the app seed) | As long as the seed | That asset's price suggestion (kind 10044) | Nothing |

Why per-listing keys: the offer kind is *replaceable* (one live event per
key), so one key can advertise only one offer at a time. Separate keys allow
several simultaneous listings, keep the identity key out of the hot path (it
signs twice per listing change, not every five minutes, and never decrypts),
and would let a remote signer hold the identity without being pestered.

Why per-purchase keys: so that purchases are not linkable to each other or to
any identity of the buyer. Buying never uses the seller identity key.

Why separate suggestion keys: a price suggestion is public, so signing it
with the identity would tie a buyer's wishes to their name, and signing it
with a purchase key is impossible (there is no purchase yet). Why one per
asset: the kind is replaceable, so a single key could only ever ask for one
thing at a time. A key per asset lets a buyer ask for several assets at once,
and means nothing in the events themselves ties those wishes to one buyer. The reference
page signs suggestions with the buyer's own Nostr key; this application
deliberately does not. The cost is that a seller reading a suggestion from
this application learns nothing about who is asking.

None of these keys is an Evrmore or Lightning key, and none can move funds.

## 3. Relays

- Configured in Settings. Default: `wss://nostr4evr.evrmorecoin.org` (the
  reference relay). Only `wss://` is accepted (`ws://` to localhost for
  development).
- The app connects to all configured relays, publishes to all, subscribes on
  all, and reconnects with backoff. Subscriptions are restored on reconnect.
- Each relay's state, last error, and counts of received and rejected events
  are shown on the Dashboard and in Settings.
- Every incoming event has its id and signature verified locally before use.
  The same event from several relays is processed once (in memory, and for
  messages also in the database so restarts do not re-process).

Relays are untrusted. A relay can: drop or delay events (censorship,
outages), keep events after the seller is gone (a listing stays visible while
its seller is offline), discard events at will (retention is entirely the
relay's choice; the default relay advertises no retention guarantees), replay
old events, and observe metadata (section 7). A relay cannot forge events or
read message contents.

## 4. Event formats

Kinds below are the **testnet** values. The reference uses 10043 / 30043 /
4045 on mainnet; this build has no mainnet mode.

### 4.1 Offer — kind 10042 (existing convention)

Replaceable: relays keep the newest per author. `content` is JSON with exactly
these 13 fields (the reference buyer rejects anything else):

```json
{
  "offer_id": "a0d0c9c6335e80e06e1679caf830e776cf126e2a22c81c1f12a9cd29b4bd8cc3",
  "pubkey": "02f3f2630bd4ddd5a7c75704b5df5c09bdd8489d4979855e130a88b40ecf1bd8e0",
  "seller_pubkey": "992063b3a45254979c6a20aa62c7ba78ca5c9aeb1ed0fe2aa31b481324e9ee8d",
  "asset_name": "SWAPASSET",
  "asset_min_amount": 15,
  "asset_max_amount": 40,
  "fee_type": "percentage",
  "fee": 2,
  "rate_asset_per_btc": 20000000,
  "evr_bundle_amount": 2,
  "rate_evr_per_btc": 100000000,
  "network": "testnet",
  "buyer_protocol_version": 3
}
```

(That is a real offer from the public relay.)

| Field | Meaning |
|---|---|
| `offer_id` | 32 random bytes, hex. A new one for every sale attempt. |
| `pubkey` | The seller's **refund public key** for the contract (33 bytes). Not a Nostr key. |
| `seller_pubkey` | A Nostr identity the publisher *names* as the seller. Unauthenticated on its own. |
| `asset_min_amount`, `asset_max_amount` | Quantity limits in whole units. |
| `rate_asset_per_btc` | Units of the asset per bitcoin. Price per unit in sats = 10^8 / rate. |
| `evr_bundle_amount`, `rate_evr_per_btc` | EVR handed over with the asset so the buyer can pay the claim fee, and its price. |
| `fee_type`, `fee` | Provider fee, `absolute` (sats) or `percentage`. |

Tags this application adds (ignored by the reference): `["client",
"evrlight-desktop"]` and, when the listing has an expiry, NIP-40
`["expiration", "<unix time>"]`.

Invoice amount, computed identically by both sides (IEEE-754 doubles, this
order of operations):

```
base  = quantity / rate_asset_per_btc * 1e8 + evr_bundle_amount / rate_evr_per_btc * 1e8
total = fee_type == "absolute" ? base + fee : base * ((100 + fee) / 100)
sats  = round_half_up(total)
```

**Validation applied to every offer** (failing any drops it silently and
counts it under diagnostics): valid id and signature; kind; not dated more
than 10 minutes ahead; JSON object with exactly the 13 fields; `network`
equals this app's network; protocol version 3; hex fields well-formed and of
the right length; refund key is a valid curve point; asset name within the
allowed character set and not a restricted (`$`) or qualifier (`#`) asset;
numeric fields are finite numbers in range (quantities 1 to 21 billion, min ≤
max, rates > 0, bundle ≥ 0.00003 EVR, fee ≥ 0 and percentage ≤ 100).
EVR-only offers (no `asset_name`) are not supported and are dropped. When a
quantity is chosen, a total above the app's safety cap (0.1 BTC) is refused.

Differences from the reference buyer, both deliberate: an offer with `fee: 0`
is accepted (the reference drops it because of a truthiness test), and a
status note only affects an offer if it was signed by that offer's publisher
(the reference accepts it from anyone).

**Lifecycle.**

| Event | What the seller's app does | What buyers see |
|---|---|---|
| Listing created | Publishes the offer under a fresh listing key; identity publishes/updates the endorsement | Open |
| Every 5 minutes while online | Re-publishes the same offer (new `created_at`) | Stays Open |
| Seller offline > 15 minutes | Nothing (it is off) | **Stale** — "seller probably offline" |
| A buyer's request is accepted | Publishes status `offer_taken` | Taken |
| That buyer does not pay in 5 minutes | Cancels the invoice; publishes a **new** offer (new id, new refund key) | Open again |
| Sale deposited | New offer once the wallet has confirmed stock | Open again |
| Expiry time reached | Stops publishing; status `offer_withdrawn`; NIP-09 deletion request | Expired (NIP-40), or Withdrawn |
| Seller withdraws | Status `offer_withdrawn`; NIP-09 deletion request | Withdrawn |

An *update* to a listing is simply a newer offer event from the same key. An
older event arriving later (relays do not guarantee order) never overwrites a
newer one.

Availability is a hint for people, not a safety mechanism. The real
availability check is the request itself: **no invoice exists until the
seller's app answers, so nothing can be paid to an absent seller.** An
unanswered request is retried twice and abandoned after two minutes.

### 4.2 Status note — kind 30042 (existing convention)

Addressable; `d` tag = offer id. `content` is JSON with at least `status`.
Statuses seen from the demo service: `offer_taken`, `acceptance_rejected`,
`funding_failed`, `buyer_never_paid`, `buyer_invoice_paid`,
`buyer_invoice_settled`, `purchase_delivered`. This application publishes
`offer_taken`, `buyer_invoice_paid`, `buyer_never_paid`, `funding_failed`,
`buyer_invoice_settled`, and its own `offer_withdrawn`:

```json
{
  "kind": 30042,
  "tags": [["d", "<offer id>"], ["client", "evrlight-desktop"], ["e", "<offer event id>"]],
  "content": "{\"status\":\"offer_taken\",\"seller_pubkey\":\"<hex>\",\"asset_name\":\"TICKET\"}"
}
```

The demo service's notes also carry the buyer's key (`p` tag), quantities,
and the **buyer's delivery address**. This application publishes none of
those.

**How a status is read.** The kind is replaceable, so a relay keeps only the
newest note per offer per author, and a newcomer may see only the last one.
What each means to this application:

| Status | Shown as |
|---|---|
| `offer_withdrawn` | Withdrawn |
| `buyer_invoice_settled`, `purchase_delivered` | Sold |
| `funding_failed`, `buyer_never_paid` | **Nothing**: no sale started or one fell through, and the seller goes on offering it |
| `offer_taken`, `buyer_invoice_paid`, anything unrecognised | Taken, unless the offer event itself is newer than the note |

A note counts only for an offer published by **the same key that signed the
note**. Anyone may publish a note naming somebody else's offer id; it is kept
under its own author and never consulted for that offer, so a stranger cannot
make a sold or withdrawn listing look open again.

Only `offer_taken` and `offer_withdrawn` change anything in this app (they
mark the offer), and only when signed by the offer's publisher. All statuses
are advisory: no state machine acts on them.

### 4.3 Encrypted message — kind 4044 (existing convention)

```json
{ "kind": 4044, "tags": [["p", "<recipient key>"]], "content": "<NIP-44 v2 payload>" }
```

Two messages are exchanged, both bound to one offer and one swap:

*Buyer → listing key* (plaintext before encryption):

```json
{
  "offer_id": "5a5a…",
  "asset_amount": 7,
  "hash": "<SHA-256 of the buyer's secret>",
  "script_address": "2Mt3sRJiQArJ9q5YDERwprgCqtUhFGNcdJj",
  "pubkey": "<buyer's per-swap contract public key, 33 bytes hex>",
  "timelock": 1728755,
  "network": "testnet",
  "buyer_protocol_version": 3
}
```

*Listing key → buyer*: either a bare BOLT11 invoice string, or
`{"error": "reason"}`.

**Seller's checks on a request**: signature; addressed to one of its own
listing keys; decrypts under that key; not older than 15 minutes; event id not
seen before (persisted); `offer_id` is that listing's currently open offer;
network and version; hash is 32 bytes and not reused in any earlier sale; the
buyer key is a valid point and differs from the refund key; quantity within
limits and valid for the asset's divisibility; timelock 60–130 blocks ahead;
**the contract address re-derived from the request's own parameters equals the
address the buyer sent**. Then, before answering: the wallet can actually
fund it, and the Lightning node is reachable, synced and on the right network.

**Buyer's checks on a reply**: signature; addressed to that purchase's key;
**sent by the key that published the offer**; decrypts; not older than 15
minutes; not seen before; purchase is still waiting for a reply (later or
repeated replies are ignored). For an invoice: parses; signature valid;
network prefix; **amount equals the buyer's own price computation exactly**;
**payment hash equals the buyer's own hash**; not expired; hold period not
excessive. An invoice failing any check is never displayed.

**Duplicates, delays, reordering, replays.** A repeated request (several
relays, a resend) gets the same invoice again, never a second one. A request
replayed after its sale ended is declined because its payment hash is spent.
A replayed or stray reply cannot be applied to a different purchase: it would
have to carry that purchase's own payment hash. Messages older than 15 minutes
are ignored outright. A status note arriving before its offer still applies
when the offer shows up.

### 4.4 Profile — kind 0 (NIP-01)

Used as-is. Name, display name, about and NIP-05 identifier are shown as text
(length-capped, control characters removed). The NIP-05 identifier is **not**
verified and is labelled as a claim. Profile pictures are never fetched (they
would let a third party track viewers). A profile is attached to an offer only
when the identity link is real (next section); otherwise a publisher could
borrow anyone's name.

*Editing the identity's own profile.* A profile is one replaceable event, so
publishing it replaces all of it. This application edits two fields, the name
and the description, and other Nostr software may have set more (a picture, a
banner, a NIP-05 name, a website, a Lightning address). So it follows its own
identity's profile on the relays, fills the form from it, and when publishing
starts from that event's whole content and changes only `name` and `about`
(and `display_name`, when that was absent or the same as the old name).
Fields it does not know are carried over byte for byte. Two limits: if the
existing profile has not reached the application when the user publishes,
there is nothing to carry over and the result is a profile with name and
description alone (the form says when no profile has been found); and a
profile whose content exceeds 16 KB is shown but not edited.

### 4.5 Listing-key endorsement — kind 30078 (**experimental, this application only**)

*Problem.* `seller_pubkey` in an offer is just a field. Anyone can name anyone.

*Format.* NIP-78 application data, signed by the seller identity:

```json
{
  "kind": 30078,
  "tags": [["d", "evrlight-desktop/listing-keys/v1/testnet"], ["client", "evrlight-desktop"]],
  "content": "{\"v\":1,\"network\":\"testnet\",\"listing_keys\":[\"<hex listing key>\", \"…\"]}"
}
```

| Field | Rule |
|---|---|
| `d` tag | Exactly `evrlight-desktop/listing-keys/v1/<network>` |
| `v` | `1`. Other values are ignored. |
| `network` | Must match the `d` tag and the reader's network. |
| `listing_keys` | Up to 200 x-only public keys (64 hex). Any malformed entry invalidates the whole event. |

*Lifecycle.* Addressable and replaced whole: the newest event from an identity
is the complete current list. Republished when a listing is created. Keys of
withdrawn listings drop out at the next republish.

*How buyers use it.* An offer is shown as:

- **Signed by seller** — the offer's signer *is* `seller_pubkey`;
- **Endorsed** — the newest endorsement from `seller_pubkey` lists the offer's signer;
- **Unverified claim** — neither. All offers from the existing demo service
  fall here, because that service signs with its own key.

*Limitations.* Nobody else implements this; do not expect another client to
understand it. It proves a link between two Nostr keys and nothing more. **A
signed or endorsed listing proves who published it. It does not prove the
seller owns the asset, has Lightning capacity, or is online.** Removing a key
relies on relays replacing the old event; a relay that keeps serving an old
endorsement keeps an old link alive. There is no revocation timestamp per key
and no expiry. The format may change; `v` exists for that.

### 4.6 Price suggestion — kind 10044 (existing convention)

A buyer's public note saying what they would pay. Replaceable: one per key.
The reference page labels it "Suggestions to sellers are not offers", and
that is all it is. Nothing is reserved, signed for or owed, by anyone.

```json
{
  "kind": 10044,
  "tags": [["client", "evrlight-desktop"], ["network", "testnet"]],
  "content": "{\"coin\":\"TICKET\",\"exchange_rate\":125000,\"qty\":5,\"time_utc\":\"2026-11-30T12:00:00.000Z\"}"
}
```

`coin` is `EVR` or an asset name; `exchange_rate` is units of the coin per
bitcoin, the same way round as in offers (so 125,000 is 800 sats each);
`qty` is in whole units. A suggestion is withdrawn by publishing the same
kind with every field blank (`"coin":""`, the numbers `null`), which is what
the reference page's "Clear" button sends. The reference page sends `tags: []`
and re-sends every five minutes while it is open; this application re-sends
on the same schedule while it is running.

What this application does with them:

- **Publishing (Buy screen, and on any listing for that listing's asset).**
  One suggestion per asset, up to ten assets at once, each for at least one
  whole unit (this application cannot buy plain EVR, so it does not ask for
  it), each signed with that asset's suggestion key. Publishing again for an
  asset replaces that asset's suggestion and leaves the others. They are
  stored in the local database so that they are re-sent after a restart,
  until the user stops them one by one.
- **Reading (Sell screen).** Suggestions from any key are listed if they
  pass the checks below and were refreshed within 15 minutes (the same age at
  which the reference page drops offers). A seller can start a listing form
  from one; the listing is then an ordinary listing that anyone may take, at
  whatever terms the seller finally publishes.
- **Checks on arrival:** signature and kind; not dated in the future; content
  at most 1 KB; `coin` is `EVR` or passes the asset-name rules used for
  offers; rate and quantity are JSON numbers, above zero and within Evrmore's
  supply ceiling. Anything else is counted and dropped. An older event never
  replaces a newer one from the same key, so a cleared suggestion cannot be
  brought back by a relay replaying its predecessor.
- **`time_utc` means something different here.** The reference page stamps
  each re-send with the current time. This application writes the time the
  suggestion was first made with its present terms, and keeps it through
  re-sends, so a reader can tell a wish that has stood for hours from one
  made a moment ago. When reading, it is taken as the asker's own claim:
  ignored if it is later than the event or not in the shape JavaScript's
  `toISOString` produces, and capped at 30 days before the event. The Sell
  screen shows both: "asking for" (this) and "refreshed" (the event's own
  time, which stays small for as long as the asker's application runs).
- **The `network` tag is this application's addition.** The content has no
  network field and the kind is shared by regtest and testnet instances of
  this application. An untagged suggestion is taken to be for testnet (that
  is what the reference publishes); a tagged one must match.

*Limitations.* A suggestion proves only that some key signed it. Keys are
free, so one person can publish any number of suggestions for any asset at
any price; treat the list as noise that may contain signal. At most 500 are
remembered, oldest dropped first, so a flood can push genuine ones out. No
profile is looked up for a suggestion's key. Nothing links a suggestion to a
later purchase, and this application never contacts a suggestion's author.

### 4.7 Listing announcement — kind 1 (NIP-01), optional

Everything above is invisible in an ordinary Nostr client: offers, statuses
and suggestions are custom kinds that such clients skip. A seller who wants a
listing noticed there can tick "Also announce this listing in a public note"
when creating it. The application then publishes one plain text note:

```json
{
  "kind": 1,
  "tags": [["client", "evrlight-desktop"], ["t", "evrlight"], ["t", "evrmore"], ["expiration", "<listing expiry>"]],
  "content": "Selling TICKET on Evrmore testnet: 1 to 10 per sale, at 1000 sats each, paid over Bitcoin Lightning (test network) using EvrLight.\n\nTESTNET: these are test assets and test coins. They have no real value.\n\nThis note is an announcement only and cannot be bought from. ..."
}
```

- **Signed by the seller identity itself**, not by a listing key, because the
  point is for it to appear under the seller's profile and in followers'
  feeds. This is the third thing the identity signs, and it does so once per
  announced listing.
- **Once.** Not on refresh, not when the listing reopens after a sale. The
  note's timestamp is the listing's creation time, so building it again gives
  the same event id: a retry after a failed publish cannot post a second note.
- **Shown before it is sent.** The listing form displays the exact words,
  produced by the same function that produces the note.
- **It carries a link to the reference buyer page**, filtered to this asset
  and this seller, with `buyer_privkey=random` so a visitor is not asked for
  a key. The link holds nothing private: the asset name and the seller's
  public identity are both in the offer that page reads anyway. A purchase
  has been made this way once; see the claims table at the end. The same link
  is on the seller's own listing row, to paste anywhere.
- **Taken down as far as Nostr allows.** It carries the listing's expiry as a
  NIP-40 `expiration` tag (when the listing has one), and withdrawing or
  expiring the listing sends a NIP-09 deletion request. Both are requests:
  relays and clients may ignore them, and a note that has been read or copied
  is out. A listing "until withdrawn" has no expiry tag at all.
- **An advertisement, nothing more.** No client can act on it; it says so.
  It contains no link, no key, no address and no reference to an offer event,
  and this application never reads such notes back. The swap is unchanged.
- **It can go stale.** If the seller withdraws and lists again at another
  price, the old note stays wherever deletion was not honoured. The listing
  itself, not the note, is the truth.

A NIP-99 classified listing (kind 30402) would update cleanly, but is shown
only by marketplace-style clients; it could be added beside the note later.

## 5. Identity and signing

- **Browsing needs no identity.** Nothing is signed to read listings or
  profiles, and the app never asks for a key to show someone's public profile.
- **Buying needs no identity.** Each purchase gets a throwaway key.
- **Selling needs an identity**, created in the app or imported (optional:
  `nsec1…` or hex). It is stored in the OS credential store, never in the
  settings file or database, and kept separate from the application seed and
  from all wallet keys.
- **What the identity signs:** the profile, the endorsement and, only when
  the seller asks for it, one announcement note per listing (section 4.7).
  It does not sign offers, does not decrypt messages, cannot authorise a
  payment, and cannot sign an Evrmore transaction.
- **The private key can be shown to its owner** (Settings, Nostr identity,
  "Reveal private key"), as `nsec1…`, after a confirmation that says what the
  key can do. This exists so that an identity created here can be backed up
  and used in other Nostr software; without it the key could only ever live
  in this one credential store. It is the user's choice where it goes next:
  the screen advises a signer rather than pasting it into a web page. The
  public key is shown as both `npub1…` and hex. A public key is not a
  credential; a site that accepts one in a "sign in with a key" box is
  treating it as a private key and will open a different, worthless account.

**NIP-46 (remote signers / bunkers).** Evaluated, not implemented. The design
is ready for it: all signing goes through the `NostrSigner` trait, and the
identity is asked for two signatures per listing change and nothing else, so a
bunker would work with ordinary `sign_event` permission for kinds 0 and 30078.
What is missing is the client (connection string handling, the kind 24133
request/response transport, permission prompts, reconnection). NIP-07 browser
extensions do not apply: a Tauri webview has no extensions.

## 6. Nostr keys as Evrmore addresses — not enabled

The reference buyer pre-fills the delivery address with the Evrmore address
derived from the buyer's Nostr public key (the x-only key with an `02` prefix,
hashed to a P2PKH address), on the grounds that the Nostr private key can then
spend it.

This application does **not** do that, and keeps Nostr keys and Evrmore keys
unrelated. Reasons:

- **A public-key conversion is not signing ability.** Whoever holds the Nostr
  key in a bunker, an extension or a hardware signer can produce Schnorr
  signatures over Nostr event ids. Spending an Evrmore output needs an ECDSA
  signature over a transaction digest. No Nostr signer interface offers that.
  Funds sent to such an address would be reachable only by exporting the raw
  private key into Evrmore software, which is exactly what signers exist to
  avoid.
- **Privacy.** It ties every asset the user holds, publicly and permanently,
  to their social identity.
- **Key hygiene.** Social keys are pasted into many clients; wallet keys
  should not be.
- **Recovery.** Evrmore wallets back up their own keys; a Nostr key reused as
  a wallet key sits outside that.

The derivation itself is simple and matches the published utility. If it is
ever offered it should be opt-in, explained, covered by test vectors against
the reference utility, and available only to users who hold the raw key
themselves. Delivery goes to whatever address the buyer types; that address's
key never touches this application.

## 7. Privacy

**Public, permanently, to anyone:** every offer and its terms; the seller
identity named in it; the profile; the endorsement; an announcement note, if
the seller asked for one (it puts the listing in ordinary social feeds under
the seller's name, which the other events do not); status notes (that an
offer was taken, paid, settled or withdrawn, and when); every price
suggestion (asset, price, quantity, and the times it was refreshed, which
show when the buyer's application was running). Each asset's suggestion
from one installation carries a different key, so the events do not link them
to each other or to that buyer's identity or purchases. A relay still sees
that they arrive over one connection and are refreshed at the same moments.

**Visible to relays and network observers:** that key A sent an encrypted
message to key B and when; message sizes; the IP address of each side unless
they use a VPN or Tor; which listings a client is subscribed to in real time.

**Not visible to relays:** quantities, the payment hash, the contract address,
the delivery address, the invoice, the secret. (Asserted by a test that greps
a relay's entire store.)

**Visible on chain to anyone who knows where to look:** the deposit, the claim
and the delivery address. A seller knows their buyer's contract address and so
can see where the asset was delivered. The demo service's status notes publish
the buyer's delivery address; this application's do not.

Defaults chosen for privacy: throwaway key per purchase; no buyer information
in status notes; no profile pictures; no NIP-05 lookups; identity not needed
to browse or buy. Not provided: hiding the message graph (would need gift
wrap, breaking compatibility with existing EvrLight software) or hiding IP
addresses (use a VPN or Tor at the system level).

## 8. Interoperability: what was actually tested

| Claim | Status |
|---|---|
| Real offer and status events from the public relay pass this app's signature and format checks | **Tested**, on captured events and live |
| The reference buyer page's own validation code accepts this app's offer content | **Tested** by running that code |
| The reference seller's `verifyEvent()` accepts this app's signed events | **Tested** by running that code |
| The reference's NIP-44 `decrypt()` reads this app's messages, and this app reads the reference's `encrypt()` output | **Tested** in both directions |
| The reference's contract script and address derivation agree with this app's for the same request | **Tested** by running that code |
| The reference's price formula gives the invoice amount this app issues | **Tested** by running that code |
| A buyer and seller both running this app complete a trade through a relay | **Tested** against a local relay, including with real LND and a real Evrmore node |
| This app connects to the public relay over TLS and receives events | **Tested** (read-only) |
| This app buys from the live demo swapservice | **Not tested.** The service had not refreshed its offer for ~15 hours when checked, and a live attempt needs a funded testnet Lightning wallet. |
| The reference buyer *page* (in a browser) buys from this app | **Tested once**, on 2026-11-30: the page took a listing, this app issued the hold invoice and funded the contract, the page claimed it, and the invoice settled with the preimage the page had shown. Transaction ids in `TEST_REPORT.md`. Driven by automation, not by a person with a phone wallet. |
| This app publishes to the public relay | **Tested for listings**: one testnet listing was published to the reference relay on 2026-11-29 and read back intact with its endorsement. One price suggestion was published from the application on 2026-11-30 and read back by a separate read-only query, with the reference's four fields and this application's two tags; replacing and withdrawing one there were not checked. |
| The reference buyer page shows this app's listing | **Seen once**, by the project owner on 2026-11-30: asset, rate, quantity range and "Untaken". ("Untaken" is fixed text on every row of that page; it removes a row while an `offer_taken` status stands and has no sales history, so a listing that has sold and reopened reads "Untaken" again.) |
| A real price suggestion from the reference page passes this app's checks | **Tested** on the one such event found on the public relay |
| Price suggestions travel from one copy of this app to another | **Tested** against local relays only |
| The reference page or any other software shows this app's price suggestions | **No.** The reference page shows only its own. |
| Any other Nostr client understands these listings | **No.** They are custom kinds. |

To connect the remaining dots: have somebody else run the walkthrough in
`WALKTHROUGH.md` on testnet, from their own computer, buying with a phone
wallet from the reference buyer page.
