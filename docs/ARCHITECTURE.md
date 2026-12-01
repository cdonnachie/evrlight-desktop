# Architecture

EvrLight Desktop lets two people swap an Evrmore asset for a Bitcoin Lightning
payment without either of them handing custody to the other or to a service.
This document describes what was built, where the boundaries are, who holds
which keys, what each party has to trust, and the trade-offs made.

It is **testnet-only**. There is no `Mainnet` value in the code to switch on.

Background reading: [`PLAN.md`](PLAN.md) records what the reference repositories
actually do and where they disagree with their documentation.

## 1. The swap in one page

Three things are locked to the same 32-byte secret chosen by the buyer:

1. a Lightning **hold invoice** on the seller's node (the payment arrives but
   cannot be collected without the secret);
2. an Evrmore **contract output** holding the asset (claimable by the buyer
   with the secret, or by the seller after a deadline);
3. the buyer's **claim transaction**, which reveals the secret on chain.

```
Buyer app                    Nostr relays                 Seller app
---------                    ------------                 ----------
                                 <── offer (kind 10042) ──  publish, refresh every 5 min
pick offer, quantity, address
derive secret S, H = SHA256(S)
derive per-swap contract key
timelock T = height + 100
  ── encrypted request ─────────────────────────────────>   validate against own offer,
                                                            re-derive contract address,
                                                            check wallet can deliver,
                                                            create hold invoice for H
  <──────────────────────────────── encrypted invoice ──
check amount, H, network, expiry
show QR ──> buyer pays from any testnet Lightning wallet
                                                            invoice state: ACCEPTED (held)
                                                            safety checks (section 6)
                                                            build deposit, wallet signs,
                                                            persist, broadcast
find deposit by contract address
verify outputs locally
wait for confirmation(s)
build claim, persist, broadcast   ── reveals S on chain ──> read S from the claim
                                                            settle invoice with S
asset at buyer's address                                    payment collected
```

If the buyer never claims, the seller reclaims the asset after block `T + 10`
and cancels the invoice once that refund has confirmed; the held payment
returns to the buyer. If the seller never deposits, the buyer never reveals
`S`, the seller cannot collect, and the payment returns when the seller
cancels or the hold times out.

The contract script is the one the reference implementation uses (checked
byte-for-byte against a real testnet transaction and against the reference
JavaScript):

```
OP_SIZE 32 OP_EQUALVERIFY OP_SHA256 <H> OP_EQUAL
OP_IF <buyer_contract_pubkey> OP_ELSE <T> OP_CHECKLOCKTIMEVERIFY OP_DROP <seller_refund_pubkey> OP_ENDIF
OP_CHECKSIG
```

## 2. Components and boundaries

```
┌──────────────────────────────────────────────────────────────────────┐
│ src/            React UI. Presentation only. No keys, no network.    │
└───────────────▲──────────────────────────────────────────────────────┘
                │ 47 named Tauri commands + one change event
┌───────────────┴──────────────────────────────────────────────────────┐
│ src-tauri/      App shell. OS credential store, settings file,       │
│                 database location, background loops, command layer.  │
└───────────────▲──────────────────────────────────────────────────────┘
                │ plain Rust API
┌───────────────┴──────────────────────────────────────────────────────┐
│ crates/evrlight-core                                                 │
│                                                                      │
│  buyer.rs ── BuyerEngine          seller.rs ── SellerEngine          │
│      │  state machines; the only code that decides to move money │   │
│      ▼                                                           ▼   │
│  ┌─────────────┬──────────────┬──────────────┬─────────────────────┐ │
│  │ ChainSource │ SellerWallet │  Lightning   │ Buyer/SellerTransport│ │
│  │ (trait)     │ (trait)      │  (trait)     │ (traits)             │ │
│  ├─────────────┼──────────────┼──────────────┼─────────────────────┤ │
│  │ evr/rpc.rs  │ evr/wallet.rs│ ln/lnd.rs    │ nostr/market.rs      │ │
│  │ Evrmore RPC │ Evrmore Core │ LND REST     │ relays, NIP-44       │ │
│  └─────────────┴──────────────┴──────────────┴─────────────────────┘ │
│                                                                      │
│  protocol/  offer + message formats, price math (pure)               │
│  evr/       addresses, asset scripts, contract, transactions (pure)  │
│  keys.rs    seed → per-swap secrets        store/  SQLite            │
│  nostr/     signer (trait), relay pool, event formats                │
│  mock.rs    in-memory chain / Lightning / wallet / queue (tests only)│
└──────────────────────────────────────────────────────────────────────┘
```

| Concern | Where | Replaceable by |
|---|---|---|
| Presentation | `src/` | Any UI that calls the same commands |
| Evrmore chain access | `ChainSource` → `EvrmoreRpc` | Electrum-style backend, another indexer |
| Seller's Evrmore wallet | `SellerWallet` → `CoreWallet` | Hardware wallet, in-app key, another wallet RPC |
| Lightning | `Lightning` → `LndRest` | CLN, LDK, a hosted node API with hold invoices |
| Swap orchestration | `BuyerEngine`, `SellerEngine` | — (this is the product) |
| Offer publishing / discovery / messaging | `BuyerTransport`, `SellerTransport` → `Marketplace` | A direct link, another relay protocol, an HTTP service |
| Nostr signing | `NostrSigner` → `LocalSigner` | NIP-46 remote signer |
| Persistence | `Store` (SQLite) | — |
| Secrets at rest | `SecretStore` → OS credential store | — |

The engines never import anything from `nostr/`, `ln/lnd.rs` or `evr/rpc.rs`.
The whole swap is exercised in tests with every adapter swapped for an
in-memory one, and separately with every adapter real (section 9).

### Why not reuse the reference JavaScript as a sidecar

Evaluated and rejected for this milestone:

- `seller.js` is one half of a three-party design. It only answers RPC calls
  from a separate "swapservice" whose source is not published. It cannot sell
  anything on its own.
- It takes the wallet's private key from an environment variable, has no
  control interface a desktop app could drive, and its published form has had
  its log statements stripped, which makes it hard to supervise.
- It disables TLS verification when talking to LND.
- `index.html` is a browser page, not a library.
- A sidecar would add a bundled Node runtime and ~140 npm packages to the
  trusted base.

What was reused is the *protocol*: script, message formats, event kinds, price
formula. Compatibility is pinned by running the reference's own functions
against this implementation's output (`tools/interop/reference_check.mjs`).
No reference source code is copied into this repository. Both reference
repositories ship an MIT `LICENSE` (while their source headers say "All rights
reserved"; see `PLAN.md` D2).

### The headless seller

`crates/evrlight-sellerd` is a second binary around the same
`evrlight-core` seller engine. Where the desktop keeps its settings in
`settings.json` and its secrets in the operating system's credential store,
the daemon reads both from one JSON file (secrets by path, by preference),
because a headless machine has no credential store. It assembles its own
adapters rather than sharing `src-tauri/src/runtime.rs`, which is desktop
code: the engines are shared, the wiring is not.

Three things in it are its own rather than the engine's:

- **Declarative listings.** The file is the truth on startup.
  `listings::plan` compares it with the active listings in the database and
  returns the smallest set of actions that makes them agree (create, replace,
  withdraw). Deciding is pure and tested separately from doing, because the
  doing withdraws real listings. `Terms` carries every field that is part of
  an offer, including the two derived rates, so a change in the file cannot go
  unnoticed and leave a listing selling at the old price.
- **One daemon per data directory.** SQLite in WAL mode would happily let two
  seller engines drive one database, and they would each build their own
  deposit for the same sale. A lock file created exclusively in the data
  directory is what prevents it.
- **A status file**, rewritten whole (write, then rename) after every pass.
  Not a port: a listening socket on a selling machine is one more thing to
  authenticate and one more way in, and it would hold nothing that `ssh` and
  `cat` cannot reach.

### Refunds signed in advance

`SellerEngine::standby_refund` signs the refund for a sale as soon as its
deposit exists, long before the timelock. The result
([`StandbyRefund`](../crates/evrlight-core/src/seller.rs)) is safe to leave
with somebody else: it can only pay an address of the seller's own wallet,
the chain rejects it before its locktime, and if the buyer claims instead it
spends an output that no longer exists. The core signs and returns it; it
writes nothing. The daemon is what puts one file per sale in `refunds_dir`
and removes it once the sale can no longer need it.

`evrlight-sellerd --watch-config` is the other end: a machine with an Evrmore
node, no keys of any kind, that sends each refund once its height is reached
and the contract is still unspent. Because a file is still input, each one is
checked against itself before it is used — the transaction must parse, match
the id in the file, and spend the contract the file names.

What this cannot cover is the Lightning side. Settling a held payment needs
the preimage, which does not exist until the buyer claims, so it cannot be
pre-signed. The seller's asset has a safety net; the seller's payment does
not.

### Self-hosted, two-party mode

In the reference design a third party (the swapservice) publishes offers,
talks to buyers, assembles the deposit and takes a fee. Here the seller's app
does all of that itself, speaking the same buyer-facing protocol. Consequences:

- no third party sees or brokers the trade;
- a buyer using this app can, by format, take offers from an existing
  swapservice (not tested live, see `LIMITATIONS.md`);
- the reference buyer page should be able to take this app's offers (its own
  validation code accepts them; a live purchase from that page was not tested);
- **the seller's machine must be online** for a sale to happen. There is no
  service to stand in for it.

## 3. Custody

| Secret | Held by | Never leaves | Controls |
|---|---|---|---|
| Seller's asset and EVR keys | Evrmore Core wallet | Evrmore Core | The seller's holdings. The app sends an unsigned transaction it built itself and gets a signed one back. |
| Seller's Lightning funds (own node) | LND | LND | The app holds a macaroon limited to invoices and node info. It cannot send a payment. |
| Seller's Lightning funds (built-in node) | An LND process the app starts | This machine | See "The built-in Lightning node" below: the app holds the wallet password, so it controls this node completely. The swap engine still only gets the restricted macaroon. |
| Built-in node's wallet password and 24-word seed | OS credential store | This machine (the seed is shown only on explicit request) | All funds of the built-in node. |
| Seller's refund key (per offer) | App (derived from seed) | This machine | The asset **only while it sits in a contract**, and only after the deadline. |
| Buyer's swap secret (per purchase) | App (derived from seed) | This machine, until the claim reveals it | Whether the seller can collect the payment. |
| Buyer's contract key (per purchase) | App (derived from seed) | This machine | The asset while it sits in a contract, together with the secret. |
| Buyer's delivery address key | Whatever wallet the buyer chose | That wallet | The asset after delivery. The app never sees it. |
| Buyer's Lightning funds | The buyer's own wallet; or, if the buyer chooses, the built-in node | That wallet, or this machine | With an outside wallet the app only displays an invoice. With the built-in node the app can pay the invoice of a purchase, on request and after confirmation; see below. |
| Per-listing / per-purchase messaging keys | App (derived from seed) | This machine | Reading the two pre-payment messages. Nothing financial. |
| Nostr identity (seller profile) | OS credential store | This machine | The seller's public name. Nothing financial. |
| Application seed | OS credential store | This machine (shown only on explicit request) | Everything "derived from seed" above. |

Nothing is ever sent to the counterparty or to a relay except: public keys, a
payment hash, a contract address, a quantity, a timelock, and an invoice.
A test (`relays_see_ciphertext_and_no_secrets`) greps everything a relay
received for the secret, keys, delivery address, payment hash and invoice.

The database contains no key material (`nothing_in_the_database_is_a_secret`).
It does contain the history of what was bought and sold, so it is private.

### The built-in Lightning node

Optional (`LightningMode::Managed`; the default is `Own`). Code:
`evrlight-core/src/ln/managed.rs` (verify, run, talk to LND) and
`src-tauri/src/managed.rs` (when to do so).

It is a different trust arrangement from an own node, and the interface says
so before it is enabled:

| | Own node | Built-in node |
|---|---|---|
| Who starts LND | The user | The application |
| Who can unlock the wallet | The user | The application (random password in the OS credential store) |
| Admin credential | Never given to the app | Written by LND into its own data folder, which the app can read |
| What the swap engine holds | Restricted macaroon (`invoices:read invoices:write info:read`) | Restricted macaroon baked by the app at setup; additionally `offchain:read`, so a listing can be checked against what the node can receive |
| Who can open channels | The user, outside the app | The app's setup screen, on request and after confirmation |
| Bitcoin network | Whatever the node is on (testnet3, testnet4 or signet) | testnet4 or signet, chosen in Settings; a separate node, folder and set of credentials for each |

How the blast radius is kept small anyway:

- **One code path for sales.** `runtime::build` receives an `LndConfig` and
  cannot tell which kind of node it points to. The seller engine has no
  access to the admin macaroon, the password or the seed.
- **Admin access is confined to `ln/managed.rs` and is used for a fixed
  list of things**: creating the wallet, baking the restricted macaroon,
  asking LND to stop; and, for the setup screens, reading the on-chain
  balance and channels, getting a receive address, listing known nodes,
  connecting to a peer, opening a channel, and paying an invoice. There is
  no code that sends coins to an address or closes a channel.
- **Two actions move funds without the swap engine.** The first is opening
  a channel. It
  locks the node's coins into a channel with a peer the user chose, and its
  optional "hand to the peer" amount (LND's `push_sat`) gives coins away in
  exchange for immediate receiving capacity. That trade only makes sense
  where coins are worthless, which is one more reason the built-in node is
  confined to test networks. The command (`managed_lnd_open_channel`) refuses
  unless the built-in node is the selected mode, validates the peer and the
  amounts before LND is asked (`check_channel_amounts`), takes a lock so two
  clicks cannot open two channels, and the interface asks for confirmation
  with both amounts written out.
- **The second is paying an invoice out** (`managed_lnd_pay_out`), which is
  how a seller gets room to receive back. Being paid moves the far side's
  coins to this node's side of the channel, so a seller who only ever
  receives eventually cannot be paid at all; only paying somebody moves them
  back. The invoice is read in Rust first
  (`ln::invoice::read_payable_invoice`: it parses, it is signed, it is for
  this network, it names a whole number of satoshis, it has not expired), the
  amount comes from the invoice rather than from the interface, and the
  amount the interface showed is passed back and must match or nothing is
  paid. An invoice already paid is not paid again. Which channel the payment
  leaves by is LND's choice, so the room freed up is not necessarily where
  the seller wanted it.
- **The third is paying for a purchase.** A buyer who uses the built-in
  node can pay from the purchase screen. The command
  (`managed_lnd_pay_purchase`) takes a purchase id and nothing else: the
  invoice paid is the one stored with that purchase, which the buyer engine
  accepted only after checking its amount, network and payment hash against
  what was agreed, and those are checked again at the point of paying. The
  purchase must still be waiting for payment and the invoice unexpired. A
  payment already made for the same hash is returned instead of repeated,
  and a lock keeps two clicks from racing. Routing fees are capped at 2% of
  the amount (at least 10 sats). The webview therefore cannot make the node
  pay an arbitrary invoice. The payment itself is LND's: it survives the
  application closing, and comes back if the seller cancels or the hold
  times out.
- **Peer suggestions are computed, not shipped.** The list offered in the
  channel form comes from the node's own view of the network at that moment
  (`rank_peers`), filtered to nodes with a publicly reachable address, and is
  labelled as unvetted.
- **Four signet nodes are shipped, as gossip seeds only.** On signet LND has
  no way to discover Lightning peers (it logs "no addresses found"), so a new
  node would never learn of any other. A node there that knows nobody is
  connected to `BitcoinChain::gossip_seeds`: the best-connected signet nodes
  with public addresses when surveyed on 2026-11-29, from three operators.
  Connecting opens no channel and moves no funds; it reveals this computer's
  IP address to them, as LND's own DNS-based discovery does on testnet4.
  They can disappear, in which case the user has to supply a first peer.
- **Verified download.** One LND version is pinned per platform. The archive
  must match its SHA-256 before it is opened, the program inside must match
  its own, and the installed program is re-hashed before every start. The
  pins were copied from the release manifest; the manifest's PGP signature is
  **not** checked by the application.
- **Local only.** RPC, REST and the Lightning peer port are all bound to
  `127.0.0.1`, on ports 10019, 8091 and 9745 (or free ones if those are
  taken, remembered in `evrlight-ports.json`). The peer port exists so that
  two nodes on one computer can be joined, such as a seller's and a buyer's
  copy of the application; no external address is configured or advertised.
  The REST connection is pinned to the certificate LND generated.
- **Order of operations at wallet creation.** The seed is requested from LND,
  then seed and password are stored, and only then is the wallet created, so
  no failure in between can leave a wallet whose seed or password is unknown.
- **Supervision.** While selected, a loop keeps the node running and unlocked
  and rebuilds the runtime when the node's connection details appear or
  change. When the mode is switched off, or the application exits, the node
  is stopped. If the application is killed, LND keeps running and is adopted
  on the next start rather than started twice.
- **Mode changes are refused during a sale**, because the sale's invoice
  lives on the node that issued it.

Why testnet4 rather than testnet3: nothing on the Evrmore side refers to a
Bitcoin network (the two chains are linked only by a payment hash and by the
timing rules in section 6), so the choice is free. Testnet4's whole history
syncs in under a minute with the light client, against 5.4 million blocks on
testnet3, and testnet4 (BIP 94) was designed to remove the block storms
described in section 6. The latter has not been tested here. The cost is that
buyer and seller must both be on testnet4, and a BOLT11 invoice does not say
which testnet it is for (`lntb` on both).

### What "self-custodial" does and does not mean here

It means neither party can take the other's funds by misbehaving within the
protocol, and no intermediary holds funds. It does **not** mean there is
nothing to trust. This application should not be described as "trustless".
Sections 5 and 6 list what each side relies on.

### What a seller can actually sell

Three separate things limit a sale, and the smallest one decides:

1. the listing's own maximum quantity;
2. what the wallet holds of the asset;
3. what one Lightning payment can bring in.

The third is the one sellers get wrong. `Lightning::capacity` reads the
node's channels (`GET /v1/channels`, `offchain:read`) and reports what could
really move: balances less each side's reserve and, for a channel this node
opened, the commitment fees LND makes it hold back. It is read the same way
the built-in node's own channel list is read, so the two cannot disagree.
From that come two figures that are not interchangeable:

- **receivable**, added up over every usable channel, which only a payer that
  splits one payment across routes can use in full; and
- **largest single**, one channel's worth, which is what a payer that does
  not split payments is limited to.

`SellerEngine::selling_capacity` combines those with the wallet and each
live listing's terms and names the limit (`SellingLimit`), which the Sell
page shows per listing. A macaroon that cannot read channels gives
`Unknown`, not zero: the limit was never checked, and saying so is different
from claiming there is no capacity.

Hold invoices are created with LND's `private: true`, so LND adds route hints
for channels a payer could not find in the public graph. Without them
capacity in an unannounced channel cannot be reached at all, and an
unannounced channel is what a liquidity provider usually opens. The cost is
that a hint names the peer and the channel to whoever reads the invoice.

## 4. State machines and persistence

Each engine exposes `step(id)`: load the record, look at the chain and the
Lightning node, do at most one outward action, save. Steps are idempotent and
serialised. A timer calls them every 8 seconds; an incoming message calls them
immediately. **Restart recovery is not a separate code path**: on launch the
first pass steps every unfinished record, which is the reconciliation.

Rules that make that safe:

- A signed transaction is written to the database **before** it is broadcast.
  If the process dies in between, the next step finds it and either confirms
  it is on the network or sends the very same bytes again.
- A sale record is written **before** its invoice is created, so an invoice
  can never exist on the node without a record that will cancel it.
- A purchase record (with the nonce its secret derives from) is written
  **before** the request is sent.
- Every transition appends a line to a per-swap history shown in the UI.
- Transient failures (node unreachable, relay down) leave the state alone and
  are retried; they are recorded once, not once per retry.

Buyer states: `contacting_seller → waiting_for_payment → deposit_seen →
claiming → completed`, or `failed` (ended before an invoice was shown),
`expired` (no usable deposit by the deadline), `refund_pending` (a deposit
exists but claiming is no longer safe), `disputed` (claim broadcast but the
contract was spent by something else).

Seller states: `waiting_for_payment → payment_held → waiting_for_claim →
settling → completed`, or `cancelled` (nothing was deposited),
`refund_pending → refunded`, `voiding → cancelled` (a signed deposit is being
made permanently unusable), `failed` (needs a human; see `RECOVERY.md`).

SQLite runs in WAL mode with `synchronous=FULL`: a transition that returned
is on disk.

## 5. Network dependencies and what each can do to you

| Dependency | Used for | If it lies or fails |
|---|---|---|
| **Evrmore node** (yours, or the public testnet RPC) | Heights, transactions, address/spent lookups, broadcast | Transactions are re-hashed against the id requested and their outputs checked locally, so it cannot substitute a transaction. It **can** withhold data, report a deposit that is not really in the chain, or misreport confirmations. A buyer using a dishonest node colluding with the seller could be led to reveal the secret against a deposit that does not exist. Use your own node for anything that matters. It also sees which addresses you query. |
| **Seller's Evrmore Core** | Wallet balance, signing | It is the seller's own wallet; if it is compromised the seller's assets are. The app checks that what comes back from signing has the outputs it asked for. |
| **Seller's LND** | Hold invoices | It is the seller's own node. If it is offline when the secret appears, the seller cannot collect until it is back, and loses the payment if the hold times out first. |
| **Nostr relays** | Listings, two pre-payment messages | Cannot read messages or forge events (signatures and NIP-44 MACs are checked locally). **Can** drop, delay, replay or reorder them, and see IP addresses, timing, and who messages whom. Worst case: a trade does not start. No funds decision is taken from a relay's word. |
| **Bitcoin testnet** | Underlies the Lightning payment | Testnet3 block storms can shorten a hold's real-time lifetime; see section 6. |
| **App updates** | — | There is no auto-updater. Builds are unsigned. You run what you built. A signed, reproducible release process is a prerequisite for mainnet. |
| **Bundled dependencies** | Everything | Rust and npm lockfiles are committed. Crypto comes from `secp256k1`, `bitcoin`, `nostr`, `lightning-invoice`, `rustls`. No dependency audit has been performed. |

All outbound connections are made by the Rust side. The webview's content
security policy allows it to talk only to the app itself.

## 6. Timeouts and safety margins

Evrmore targets 1-minute blocks; Bitcoin 10-minute blocks.

| Parameter | Value | Source |
|---|---|---|
| Contract deadline `T` | buyer's height + 100 blocks (~100 min) | reference |
| Seller accepts `T` only if | 60 to 130 blocks ahead | reference |
| Time the buyer has to pay | 300 s, then the invoice is cancelled | this app |
| Hold-invoice final CLTV delta | 60 Bitcoin blocks (~10 h nominal) | this app (reference: at least 40) |
| Seller deposits only if `T` is at least | 50 Evrmore blocks away | this app |
| Seller deposits only if the held payment has at least | `20 + ceil((blocks_to_T + 12) / 10 × 2)` Bitcoin blocks left, minimum 25 (43 for a fresh contract) | this app |
| Buyer claims only after | 1 confirmation of the deposit (configurable 1–6) | this app (reference: 0) |
| Buyer starts a claim only if `T` is at least | 10 blocks away | this app (reference: 5) |
| Seller refunds at | `T + 10` blocks | reference |
| Seller cancels the invoice | after the refund has 1 confirmation | this app (reference: at broadcast) |
| Seller settles | as soon as the secret is seen, even unconfirmed | this app (reference: after 1 confirmation) |

**The relationship that matters.** The seller is paid only if the held payment
is still alive when the buyer's claim reveals the secret. The buyer can claim
at any time up to (in practice) `T`, and a competing claim remains possible
until the refund confirms. So the hold must outlive roughly `T + 12` Evrmore
minutes from the moment of deposit. LND fails a held payment back some blocks
*before* its timeout to avoid a channel closure. **Measured on LND 0.21.8,
that happens when 18 blocks remain**; 20 are reserved. (The first version of
this check assumed 12, from memory of LND's configuration. A test against a
real node mining real blocks showed otherwise. That is what the test is for.)
The deposit check converts the remaining Evrmore time to Bitcoin blocks,
doubles it for block-time variance, and adds the reserve: 43 blocks for a
fresh contract. A payment for a 60-block hold arrives with about 63 blocks
left, so there are roughly 20 blocks of slack; a payment that sat un-deposited
for hours (app off, wallet locked) runs out of slack and is cancelled instead
of risking the asset.

This is also why the hold requested is 60 blocks rather than the reference's
minimum of 40. A 40-block hold arrives with about 43 blocks left, which is
exactly the requirement above: one Bitcoin block between payment and deposit
and the sale would have to be abandoned. Put the other way, a seller who
deposits against a 40-block hold has only the bare 2x allowance and nothing
more.

**What this does not cover.** Bitcoin *testnet3* has a difficulty-reset rule
that occasionally produces dozens of blocks in minutes. No constant makes a
hold of this length safe against that. If it happens after a deposit, the app warns
the seller that the payment is no longer held and the asset remains at the
buyer's mercy until `T + 10`. On mainnet block production is far steadier, but
the margin would still need review before real value is involved. The
built-in node uses testnet4, whose rules were changed to prevent such storms;
a seller's own node may still be on testnet3.

**Why the buyer waits for a confirmation.** Revealing the secret against an
unconfirmed deposit lets a dishonest seller replace the deposit and then
settle the invoice with the revealed secret. The reference buyer claims at
zero confirmations. One confirmation is the default here; the setting goes to
six.

**Voiding.** If a deposit was signed but can no longer be sent safely (the
payment timed out while the app was off), the app does not just forget it: a
signed transaction may be held by others. It spends one of the deposit's
inputs back to the wallet so the deposit can never confirm, then closes the
sale.

## 7. Nostr

See [`NOSTR.md`](NOSTR.md) for formats, lifecycle, privacy and what is and is
not interoperable. In brief: offers, status notes and encrypted messages use
the reference demo's existing kinds; a seller's long-lived identity is linked
to per-listing keys by one experimental, clearly labelled event of this
application's own design.

**Price suggestions stay outside the swap.** A buyer's price suggestion
(the reference's kind 10044) is published and listed by the marketplace
adapter alone. Neither engine sees one, no state machine reads one, and the
swap sequence is unchanged by them. The only path from a suggestion to
anything else is a person pressing "List at this price", which fills in the
ordinary listing form and stops there. Each asset's suggestion is signed with
a key derived from the application seed for that asset and this purpose only
(`Seed::suggestion_nostr_key`), which cannot sign for or decrypt anything
else. Format, checks and limits: `docs/NOSTR.md` section 4.6.

## 8. Desktop security controls

- **Command allow-list.** `src-tauri/build.rs` declares the 47 commands;
  `capabilities/default.json` grants exactly those plus event listening to the
  main window. No file-system, shell, HTTP, dialog, clipboard or opener plugin
  is installed, so the webview cannot reach them even if compromised. One
  command starts a process: `open_profile` starts this same program again
  with `--profile <name>`, the name having passed the strict profile-name
  check. It cannot start anything else or pass anything else.
- **Content security policy.** `default-src 'self'`; scripts only from the
  bundle; no remote origins; `connect-src` limited to Tauri's IPC;
  `object-src`, `base-uri`, `form-action`, `frame-ancestors` all `'none'`.
  `style-src` allows inline styles (React style attributes).
- **Secrets stay in Rust.** No command returns a macaroon or a password,
  and none returns a key or seed except three that exist to show a secret to
  its owner, each behind a confirmation in the interface: `reveal_seed` (the
  application seed), `managed_lnd_create_wallet` / `managed_lnd_reveal_seed`
  (the built-in Lightning wallet's 24 words) and `reveal_identity_secret`
  (the Nostr identity key, which cannot move funds). A compromised webview
  could call them; that is part of what the content security policy and the
  absence of remote content are there to prevent.
- **Input validation at the boundary.** Every command checks lengths and
  formats; offers, addresses, amounts, invoices, scripts, asset names, payment
  hashes, networks and expiries are validated in `evrlight-core` regardless of
  where they came from. Text from other people is length-capped and stripped
  of control characters before it is stored or shown.
- **Network guard.** The Evrmore RPC client refuses any node that does not
  report the configured chain, and the Lightning node's network is checked
  before every listing and deposit. A mainnet node is refused, not used.
- **TLS.** LND's self-signed certificate is pinned byte-for-byte; verification
  is never disabled. RPC over plain HTTP is only allowed to this machine.
- **Single instance.** A second copy of the app focuses the first instead of
  racing it.
- **Logging.** Logs go to stderr at info level and contain state changes and
  transaction ids, never keys, secrets, macaroons or passwords.

Not done: prototype freezing in the webview, code signing, an updater,
encrypting the database file (it holds no keys).

## 9. How it was verified

Summarised in [`TEST_REPORT.md`](TEST_REPORT.md). The layers:

1. Pure logic against **real artefacts**: a funding/claim pair from Evrmore
   testnet (script bytes, signatures verified with this code's sighash) and
   signed events captured from the public relay.
2. Both engines against a strict in-memory chain and Lightning node:
   success, wrong terms, expiry, refunds, restarts at every stage, duplicate
   and replayed messages, failed and delayed broadcasts, reorganised deposits.
3. Nostr: a local relay server; signature checks, de-duplication,
   reconnection, forged status notes, replays, seller offline.
4. **The reference JavaScript's own functions** run against this
   implementation's events, messages, contract script and prices.
5. A **real Evrmore Core node** (regtest) with its real wallet.
6. **Real LND nodes** (regtest) with a real channel and real payments.
7. All of the above at once: a complete purchase and a complete refund with
   real LND, real Evrmore Core, and a relay.
8. Read-only checks against the **public testnet** RPC endpoint and relay.

What has not been done: a purchase on the public testnets with a phone
wallet. See `LIMITATIONS.md`.
