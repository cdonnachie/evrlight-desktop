# EvrLight Desktop — findings and implementation plan

Status: written before implementation, from an inspection of the reference
repositories on 2026-11-29. `docs/ARCHITECTURE.md` describes what was actually
built; this file records *why*.

Inspected commits:

| Repository | Commit | Notes |
|---|---|---|
| `EvrmoreOrg/EvrLight` | `7adbd95` | Whitepaper PDF only (no code, no protocol spec) |
| `EvrmoreOrg/EvrLight_seller` | `13a170a` | `seller.js` (Node, 2185 lines), helper scripts |
| `EvrmoreOrg/EvrLight_buyer` | `c7188a5` | `index.html` (single static page, 2060 lines) |
| `EvrmoreOrg/Evrmore` | release v1.1 binary | Used as a local regtest node; source not audited |

Also read: protocol page (dated 2023-10-30), Nostr4Evr vision page (2023-10-30),
release announcement (2026-09-30), `nostr4evr_addy`, and live data from the
public testnet relay and RPC proxy.

## 1. What the current code actually does

### 1.1 Three parties, not two

The published code is **not** a two-party buyer/seller system. There are three roles:

- **Buyer** (`index.html`): browser page. Generates the secret, takes an offer, pays a
  Lightning invoice, sweeps the Evrmore HTLC.
- **Seller** (`seller.js`): headless process that holds the Evrmore key and an LND
  macaroon. It does not talk to buyers. It answers RPC calls
  (`get_config`, `get_refund_pubkey`, `has_sufficient_balance`, `lease_utxos`,
  `make_hold_invoice`, `sign_psbt`, `cancel_hold_invoice`) from a paired swapservice.
- **Swapservice / coordinator**: publishes the offers, talks to buyers, builds the
  funding PSBT, charges a fee (`fee`, `fee_type` in the offer). **Its source is not in
  any of the referenced repositories.** Its behaviour can only be inferred from the two
  programs that talk to it and from events on the live relay.

Consequence: seller-side interoperability with a third-party swapservice cannot be
verified from source. The buyer-facing protocol can, because `index.html` implements all
of the buyer's half and validates everything the other side sends.

### 1.2 Verified transaction sequence (buyer protocol v3, asset sale)

1. Service publishes a sell offer (Nostr kind 10042 on testnet) with a fresh `offer_id`
   and a fresh 33-byte refund public key.
2. Buyer picks a quantity and a destination address, generates a 32-byte preimage and a
   per-swap HTLC key pair, reads the Evrmore height `h`, sets `timelock = h + 100`, and
   derives the P2SH HTLC address locally.
3. Buyer sends an encrypted DM (kind 4044, NIP-44 v2 payload) to the offer's publisher:
   `{offer_id, asset_amount, hash, script_address, pubkey, timelock, network, buyer_protocol_version}`.
4. Service replies by DM with a bare BOLT11 **hold invoice** string locked to the buyer's
   hash (LND `POST /v2/invoices/hodl`), or `{"error": "..."}`.
5. Buyer checks the invoice amount equals its own price computation and the payment hash
   equals its own hash, then pays with any Lightning wallet. The payment is *held*.
6. Seller sees the invoice in state `ACCEPTED`, then funds the HTLC in one transaction:
   one plain P2SH output carrying the bundled EVR and one P2SH output with value 0 and an
   asset-transfer tail.
7. Buyer finds both outputs at the HTLC address, checks the amounts, and broadcasts a
   sweep spending both with `<sig> <preimage> <redeemScript>`. This reveals the preimage.
8. Seller extracts the preimage from the sweep's scriptSig and settles the hold invoice
   (`POST /v2/invoices/settle`).
9. If the HTLC is unspent at `timelock + 10` blocks, the seller broadcasts a refund
   (nLockTime = timelock) and cancels the invoice.

HTLC redeem script actually used (confirmed against a real testnet sweep,
`7252ed56…bb4761`):

```
OP_SIZE 0x20 OP_EQUALVERIFY OP_SHA256 <payment_hash> OP_EQUAL
OP_IF   <buyer_htlc_pubkey>
OP_ELSE <timelock_height> OP_CHECKLOCKTIMEVERIFY OP_DROP <seller_refund_pubkey>
OP_ENDIF OP_CHECKSIG
```

### 1.3 What the buyer needs in order to claim

An address alone is **not** sufficient. The claim is signed with a per-swap **HTLC
private key** whose public key is baked into the script, together with the preimage.
The destination address is only the sweep's output; its key is never used and may live
in any wallet. So the buyer must safely hold, per swap: preimage, HTLC private key,
timelock, refund pubkey, destination address.

### 1.4 Nostr usage (existing, not just a vision)

Nostr is already the transport for discovery *and* coordination:

| Kind (testnet / mainnet) | Purpose | Verified from |
|---|---|---|
| 10042 / 10043 | Sell offer (replaceable: one per publisher key) | buyer source, live relay |
| 30042 / 30043 | Swap status, addressable, `d` = offer_id | buyer source, live relay |
| 4044 / 4045 | Encrypted DMs (accept, invoice, pairing) | buyer + seller source |
| 10044 / 10045 | Buyer "price suggestion" (informational) | buyer source |
| 10046 / 10047 | Swapservice advertisement | seller source, live relay |
| 20044 / 20045 | Swapservice → seller RPC (ephemeral range) | seller source |

These kind numbers are private conventions of the EvrLight demo. They are not defined by
any NIP. DM payloads use the NIP-44 v2 construction but are carried in a custom kind,
not NIP-17 gift wraps, so sender, recipient and timing are visible to relays.

The Nostr4Evr page is explicitly "brain-storming"; nothing on it is a standard.

### 1.5 Infrastructure the reference depends on

- Relay `wss://nostr4evr.evrmorecoin.org` (strfry).
- Evrmore RPC proxy `https://evr-rpc-testnet.evrmorecoin.org/rpc/` with address, asset
  and spent indexes. Both reference programs use it for *all* chain data and broadcasts.
- Seller: LND with hold-invoice support, macaroon `invoices:read invoices:write info:read`.
- Networks: Evrmore testnet + Bitcoin testnet3 ("lntb" invoices), or both mainnets.

## 2. Discrepancies and weaknesses found

| # | Finding | Decision for this app |
|---|---|---|
| D1 | Protocol page (2023) shows a HASH160/address-hash script with a Unix-time timeout; the code uses SHA256, raw pubkeys and a block-height timeout. | Follow the code. Verified against an on-chain transaction. |
| D2 | Source files say "All rights reserved"; both repos ship an MIT `LICENSE`. | Treat as MIT per the LICENSE file and GitHub metadata, flag the header. No reference source is copied; behaviour is reimplemented. |
| D3 | Reference buyer sweeps as soon as the funding output is *visible* (0-conf). A seller could double-spend the funding after seeing the preimage in the mempool. | Our buyer waits for confirmations (default 1, configurable) before revealing the preimage. |
| D4 | Reference seller cancels the hold invoice immediately after *broadcasting* the refund. If the buyer's sweep confirms instead, the seller has given up the payment. | Cancel only after the refund confirms; if a sweep wins, settle. |
| D5 | Reference seller talks to LND with TLS verification disabled. | Pin LND's `tls.cert` (or use system roots). No "skip verification" option. |
| D6 | Reference buyer drops offers whose `fee` is `0` (truthiness check). | Our buyer accepts `fee >= 0`. Our seller defaults to a 1 sat fee so the reference page still shows the listing. |
| D7 | `seller_pubkey` inside an offer is an unauthenticated claim by the publisher. | Shown as "claimed" unless it equals the event's signer. |
| D8 | evrmorejs-lib emits asset tails with a stray leading byte (`0x13`); Evrmore Core emits a different, canonical encoding. Both are accepted by consensus. | Parse both; emit the canonical form. |
| D9 | Status events published by the demo service include the buyer's delivery address. | Our seller never publishes buyer addresses or amounts beyond what the offer already disclosed. |
| D10 | Hold invoice CLTV delta is 40 Bitcoin blocks against a 100 Evrmore-block HTLC. Nominally 400 min vs 100 min, but testnet3 block storms can collapse the Bitcoin side. | Check the accepted HTLC's remaining blocks before funding; configurable delta; documented. |
| D11 | Fee estimation on testnet returns no data; reference falls back to 5000 sat/byte. | Same fallback, bounded by a maximum fee rate. |
| D12 | The live demo service last refreshed its offer ~15 h before inspection, so a live take-offer test was not possible at the time. | Interop is tested against captured events and real transactions; the live test is opt-in. |

## 3. Reuse decision

**Sidecar rejected for the first milestone.** `seller.js` cannot run without an external
swapservice; it reads the wallet key from an environment variable, has no IPC surface, has
had its logging stripped, and would require shipping a Node runtime. `index.html` is a
browser page. Instead the protocol is reimplemented in a Rust library with the reference
behaviour pinned by test vectors (a real testnet funding/sweep pair and captured relay
events). Cryptography comes from maintained crates (`secp256k1`/`bitcoin`, `nostr`,
`lightning-invoice`); nothing is hand-rolled.

## 4. Architecture

**Self-hosted two-party mode.** The seller's app plays both the "seller" and
"swapservice" roles, speaking the *buyer-facing* v3 protocol. This is the only part of
the protocol verifiable from source, and it removes the third party:

- our buyer can take offers from our seller **and** (unverified live, format-verified)
  from an existing swapservice;
- the reference buyer page should be able to take our seller's offers (tested
  once, on 2026-11-30: it bought from our seller and claimed on chain).

```
React UI ── Tauri commands (narrow, no secrets cross this line)
   │
Rust app shell (src-tauri): settings, OS keychain, background tasks
   │
evrlight-core
   ├─ protocol/   offer + message formats, validation, JS-compatible price math
   ├─ evr/        addresses, asset scripts, HTLC, tx build/sign, RPC client
   ├─ ln/         Lightning trait, LND REST adapter, BOLT11 checks
   ├─ nostr/      signer trait, relay pool, EvrLight event adapter
   ├─ buyer.rs    buyer swap state machine
   ├─ seller.rs   seller swap state machine
   └─ store/      SQLite (swaps, offers, history, seen events)
```

Replaceable seams (traits): `ChainSource`, `SellerWallet`, `Lightning`, `Transport`,
`NostrSigner`, `SecretStore`. Engines are written as idempotent *reconcile steps*:
load state, compare with chain / Lightning, perform at most one external action, persist.
Restart recovery is the same code path as normal operation.

Custody:

- Seller's asset keys stay in **Evrmore Core**; the app builds the funding transaction and
  asks the wallet to sign it. The app holds only per-swap refund keys (derived from an
  app seed in the OS keychain) which control funds *while they sit in an HTLC*.
- Seller's Lightning funds stay in LND; the app holds a restricted macaroon.
- Buyer's preimage and HTLC key are derived from the app seed; the destination address
  can belong to any wallet.
- Nostr identity keys are separate from all of the above.

## 5. Implementation order

1. Core primitives with vectors: addresses, asset scripts, HTLC, sighash, sweep/refund.
2. Pricing and offer/message validation (bit-for-bit with the reference JS).
3. SQLite store, seed-derived keys.
4. Buyer and seller engines against mock chain / Lightning / transport, with tests for
   success, wrong terms, expiry, refund, restart, duplicates, failed broadcast.
5. Real adapters: Evrmore JSON-RPC, Evrmore Core wallet, LND REST, Nostr relay pool.
6. Integration test against a local Evrmore regtest node.
7. Tauri shell and React UI.
8. Documentation and test report.

## 6. Not verifiable in this environment

As expected when this plan was written:

- A real Lightning payment (no funded testnet wallet or LND node was available).
- Behaviour of the closed-source swapservice beyond what its counterparts check.
- The reference buyer page taking one of our offers.

**What changed during implementation.** A local test bed turned out to be
feasible: Evrmore Core in regtest mode, and btcd plus two LND nodes with a
channel. So real Lightning payments against real hold invoices, and complete
swaps and refunds across both real node implementations, *were* run locally.
Still open: the public testnets, the swapservice, and the reference page.
`TEST_REPORT.md` has the results; `LIMITATIONS.md` has what remains.

Mainnet is disabled in code until these are closed and an independent review is done.
