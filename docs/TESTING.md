# Testing

Seven tiers, from "runs anywhere in seconds" to "needs local nodes". Results of
the last run of each are in [`TEST_REPORT.md`](TEST_REPORT.md).

| Tier | Command | Needs | Real | Simulated |
|---|---|---|---|---|
| 1. Unit and scenario | `cargo test --workspace --features evrlight-core/mock` | Rust | Transaction building and signing, script, price math, event signatures, NIP-44, SQLite, relay protocol over local sockets | Chain, Lightning node, wallet (strict in-memory fakes) |
| 2. Frontend | `npm test` | Node | Formatting and label logic | — |
| 3. Reference cross-check | `node tools/interop/reference_check.mjs …` | Node, clones of the two reference repos | The reference project's own JavaScript | — |
| 4. Evrmore regtest | `cargo test … --test regtest -- --ignored` | Evrmore Core | Evrmore consensus, mempool policy, wallet, indexes | Lightning, transport |
| 5. Lightning regtest and full swap | `cargo test … --test lnd_regtest -- --ignored` | Bitcoin Core (or btcd), two LND, Evrmore Core | LND hold invoices, channels, payments, TLS, macaroons, Evrmore Core, a relay | Public networks |
| 6. Live read-only | `cargo test … --test live_testnet -- --ignored` | Internet | Public testnet RPC and relay | Nothing is sent |
| 7. The packaged app | by hand, see the end of this page | Tiers 4 and 5 running | The application itself | Public networks |

Tiers 4–6 are marked `#[ignore]` so a plain `cargo test` never touches a
network or a node.

## Tier 1 — unit and scenario tests

```sh
cargo test --workspace --features evrlight-core/mock
```

Where to look:

- `crates/evrlight-core/src/scenarios.rs` — whole swaps through both engines:
  success; wrong asset, quantity, EVR amount, payment hash, contract address,
  network; unpaid invoice; unclaimed deposit and refund; too-late deposit;
  underpaid or short-lived payment; restart at every stage; crash between
  signing and broadcasting on each side; wrong seed after restore; outages;
  duplicate, replayed and misdirected messages; dropped and reorganised
  transactions; refund-versus-claim races; listings.
- `src/nostr/events.rs`, `market.rs` — event formats and the offer book,
  including price suggestions: a real one captured from the public relay,
  malformed and wrong-network ones, replacement, expiry, withdrawal, and a
  flood from many keys.
- `src/evr/tx.rs`, `htlc.rs`, `asset.rs` — checked against a **real testnet
  swap** (`tests/fixtures/testnet_swap.json`): script bytes, address, and the
  original signatures verified with this code's signature-hash computation.
- `src/nostr/events.rs` — checked against **real signed events** captured from
  the public relay (`tests/fixtures/relay_events.json`).
- `src/nostr/relay.rs`, `market.rs` — a local WebSocket relay; de-duplication
  across relays, forged events, outages and reconnection, replays, forged
  status notes, seller offline, endorsement checks, what a relay can see.
- `src/ln/lnd.rs` — request and response shapes against a scripted HTTP server.
- `src-tauri/src` — settings validation, first-run seed creation, wiring.

The in-memory chain (`src/mock.rs`) is deliberately strict: it verifies
signatures, both branches of the contract script, lock times, asset
conservation and minimum fees. It is not Evrmore. Tier 4 is.

## Tier 3 — the reference implementation's own code

Runs functions extracted at run time from clones of the reference repositories
(nothing is copied into this repository) against vectors produced by the Rust
code.

```sh
git clone https://github.com/EvrmoreOrg/EvrLight_seller ref/seller
git clone https://github.com/EvrmoreOrg/EvrLight_buyer  ref/buyer
(cd ref/seller && npm ci --ignore-scripts)

cargo run -q -p evrlight-core --example interop -- make > vectors.json
node tools/interop/reference_check.mjs ref/seller ref/buyer vectors.json reply.json
cargo run -q -p evrlight-core --example interop -- open reply.json   # prints the text the reference encrypted
```

Reference commits used: seller `13a170a`, buyer `c7188a5`.

## Tier 4 — Evrmore regtest

Download Evrmore Core and start a private chain. Two versions were used:
**v2.0.0test**, which is what Evrmore testnet runs, and v1.1.0, the current
mainnet release. Prefer v2.0.0test. On it, mine about 2000 blocks rather than
110 so that the "tolls" upgrade activates (it does at block 1500 in regtest;
check `getblockchaininfo`), and optionally issue a tolled asset for the
refusal test:

```sh
$cli issue EVRLTOLL 100 $addr $addr 0 true false "" "" 0.5 $($cli getnewaddress)
```


```sh
evrmored -regtest -datadir=<dir> -server -listen=0 -dnsseed=0 \
  -rpcuser=evrlight -rpcpassword=evrlight-regtest -rpcport=18999 \
  -rpcbind=127.0.0.1 -rpcallowip=127.0.0.1 \
  -txindex=1 -addressindex=1 -assetindex=1 -spentindex=1

cli="evrmore-cli -regtest -rpcuser=evrlight -rpcpassword=evrlight-regtest -rpcport=18999"
addr=$($cli getnewaddress)
$cli generatetoaddress 110 $addr          # mature some coinbases
$cli issue EVRLTEST 1000 $addr $addr 0 true false
$cli generatetoaddress 1 $addr
```

Then:

```sh
export EVRLIGHT_REGTEST_RPC_URL=http://127.0.0.1:18999
export EVRLIGHT_REGTEST_RPC_USER=evrlight
export EVRLIGHT_REGTEST_RPC_PASSWORD=evrlight-regtest
cargo test -p evrlight-core --features mock --test regtest -- --ignored --test-threads=1
```

The tests refuse to run against anything that does not report chain `regtest`.
They leave the chain a few hundred blocks longer and the wallet a few
`EVRLTEST` lighter each run.

## Tier 5 — Lightning regtest and the full swap

`tools/regtest/lightning-regtest.sh` starts a regtest Bitcoin node and two LND
nodes, funds the "buyer" node, opens a channel from buyer to seller, bakes the
restricted macaroon the application recommends, and writes an environment
file.

The Bitcoin node is **Bitcoin Core** when `BITCOIND_BIN` is set, and btcd when
only `BTCD_BIN` is. Both were used; Bitcoin Core is the one to prefer, and the
hold-timeout test needs it (the test mines Bitcoin blocks itself). Use a
separate `DATA` directory for each.

```sh
export BITCOIND_BIN=<dir with bitcoind, bitcoin-cli>   # v32.1 used
#   or: export BTCD_BIN=<dir with btcd, btcctl>        # v0.27.0 used
export LND_BIN=<dir with lnd, lncli>                   # v0.21.8-beta used
export DATA=<empty scratch dir>
tools/regtest/lightning-regtest.sh start   # under a minute

source $DATA/lightning.env
# plus the three EVRLIGHT_REGTEST_RPC_* variables from tier 4
cargo test -p evrlight-core --features mock --test lnd_regtest -- --ignored --test-threads=1

tools/regtest/lightning-regtest.sh stop
```

What these establish:

- `lnd_hold_invoice_is_held_then_settled_with_the_preimage` — the exact
  lifecycle the seller depends on: create for a foreign hash → `OPEN` → a real
  payment arrives → `ACCEPTED` with a timeout height → wrong preimage refused
  → right preimage settles → the payer receives that preimage.
- `lnd_cancelling_a_held_invoice_returns_the_payment`.
- `lnd_connection_is_pinned_and_least_privilege` — a different certificate is
  refused; the restricted macaroon cannot read balances, make addresses or
  send payments.
- `full_swap_with_real_lnd_real_evrmore_node_and_a_relay` — listing published
  to a relay, discovered, taken, paid by the other LND node, deposited by
  Evrmore Core's wallet, claimed, settled; the payer's proof of payment equals
  the secret revealed on Evrmore.
- `full_refund_with_real_lnd_and_real_evrmore_node` — buyer pays and
  disappears; the asset returns and so does the payment.
- `held_payment_times_out_on_the_bitcoin_clock` (Bitcoin Core backend only) —
  after a deposit, Bitcoin blocks are mined until LND gives up on the held
  payment. Asserts that LND holds at least as long as the seller's safety
  margin assumes, that the seller is warned, and that the asset still comes
  back at the deadline. It prints the block count at which LND let go; if a
  future LND version changes that, this test fails and
  `SellerConfig::ln_expiry_reserve_blocks` must follow.

## The built-in Lightning node

Five ignored tests exercise it with real LND. None is run by a plain
`cargo test`.

```sh
# 1. The real download: fetches the pinned release for this platform from
#    GitHub (about 50 MB) and holds it to the pins.
cargo test -p evrlight-core --features mock downloads_and_verifies -- --ignored

# 2. The lifecycle on regtest. Needs a regtest Bitcoin Core with ZMQ (the one
#    `lightning-regtest.sh` starts will do) and the pinned lnd binary.
export EVRLIGHT_LND_BINARY=<path to lnd(.exe) v0.21.8-beta>
export EVRLIGHT_MANAGED_BITCOIND_RPCHOST=127.0.0.1:18443
export EVRLIGHT_MANAGED_BITCOIND_RPCUSER=evrlight
export EVRLIGHT_MANAGED_BITCOIND_RPCPASS=evrlight-regtest
export EVRLIGHT_MANAGED_BITCOIND_ZMQBLOCK=tcp://127.0.0.1:28332
export EVRLIGHT_MANAGED_BITCOIND_ZMQTX=tcp://127.0.0.1:28333
cargo test -p evrlight-desktop managed_node_lifecycle -- --ignored

# 3. What a user gets: download, wallet, and a light-client sync of Bitcoin
#    testnet4 from public peers; then the funding address, the node
#    suggestions from the live network, and an outbound connection to one of
#    them. One to five minutes. No coins are involved; the wallet is thrown away.
cargo test -p evrlight-desktop managed_node_reaches_testnet4 -- --ignored --nocapture

# 3b. The same on signet, where the node must also reach its gossip seeds
#     and learn enough of the network to suggest peers. Two to five minutes.
cargo test -p evrlight-desktop managed_node_reaches_signet -- --ignored --nocapture

# 4. Money: with the tier 5 bed running (Bitcoin Core backend) and its
#    environment file sourced, which now also sets EVRLIGHT_LND_BINARY and the
#    EVRLIGHT_MANAGED_BITCOIND_* variables.
cargo test -p evrlight-core --features mock --test lnd_regtest built_in_node -- --ignored --nocapture
```

Test 4 (`built_in_node_is_funded_gets_channels_and_is_paid`) starts a third
LND as a built-in node would be started and then: gets a funding address
(the same one until used); sees a payment as unconfirmed, then confirmed;
is refused a channel before it is connected and when asking for more than the
wallet holds; connects outwards; opens a 300,000-sat channel handing 100,000
to the peer; watches it go from "opening" (nothing can move) to open (97,000
receivable, the peer's 1% reserve deducted); checks the wallet paid for the
channel and its fee and nothing more; is paid 50,000 sats through it with a
hold invoice using only the swap engine's credential, which is also shown to
be refused addresses, on-chain balance, peers and channel opening; and
finally has the other node open a channel to it, which appears as receiving
capacity. Paying in the first second after a channel activates fails with "no
route" on the payer's side; the test retries as a person would.

The same test then uses the built-in node as a *payer*, as a buyer's copy
would: another node on the machine connects to its local-only peer port; it
pays an ordinary invoice (settled at once, and a second attempt is refused as
already paid); it pays a hold invoice two hops away, which is reported as in
flight until the receiver settles it; and it pays one the receiver then
cancels, which is reported as failed with the money back. The channel
balances afterwards account for exactly what was sent.

The lifecycle test establishes: nothing starts before a wallet exists; a
wallet is created and its seed and password stored; a second wallet is
refused; the swap engine's macaroon creates hold invoices and reads channel
balances (zero, with no channels); the setup view shows an empty wallet and
refuses malformed peers and unconnected peers in plain words; a macaroon
stored under the name an earlier version used is replaced, not trusted;
after a stop and a fresh start the node comes back on the same
ports and is unlocked with nobody typing anything, with its invoices intact;
a second handle adopts the running node instead of starting another, and can
shut it down.

The five `EVRLIGHT_MANAGED_BITCOIND_*` variables are also read by the
application itself. Setting them before starting it makes the built-in node
available on regtest (following that Bitcoin Core instead of using the light
client), which is how to try the Settings screens against local networks.

## Tier 6 — live, read-only

```sh
cargo test -p evrlight-core --test live_testnet -- --ignored --nocapture
```

Follows a real historical EvrLight swap on Evrmore testnet through the public
RPC endpoint (deposit lookup by address, verification, spent-index lookup,
secret extraction), and checks that every offer and status event currently on
the reference relay verifies and parses. Publishes nothing.

## Running the application against the local networks

With tiers 4 and 5 running, start the app (`npm run tauri dev`), choose
**Regtest** in Settings, and enter:

- Evrmore node `http://127.0.0.1:18999`, user `evrlight`, password
  `evrlight-regtest`, wallet enabled;
- LND `https://127.0.0.1:18081`, the contents of
  `$DATA/lnd-seller/tls.cert`, and the macaroon hex from `lightning.env`;
- a relay you run locally (for example `ws://127.0.0.1:7777` with any Nostr
  relay software), or the public reference relay. Regtest listings are marked
  `"network":"regtest"` and are ignored by testnet clients.

A minimal local relay is included for this:

```sh
cargo run -p evrlight-core --features mock --example test_relay -- 127.0.0.1:7777
```

**App as seller, headless buyer** (this is the check recorded in
`TEST_REPORT.md`, tier 7). Publish an `EVRLTEST` listing from the app's Sell
screen, then:

```sh
export EVRLIGHT_APP_RELAY=ws://127.0.0.1:7777
cargo test -p evrlight-core --features mock --test lnd_regtest headless_buyer -- --ignored --nocapture
```

The test finds the app's listing on the relay, asks for the minimum quantity,
pays the app's invoice from the second LND node, mines Evrmore blocks, claims,
and checks that the asset arrived and the payment completed.

**App as buyer.** A second copy of the application for the buyer needs a
second OS user account (the application is single-instance and keeps one seed
per user). Pay its invoice with:

```sh
lncli --lnddir=$DATA/lnd-buyer --rpcserver=127.0.0.1:11010 --network=regtest payinvoice --force <invoice>
```

and mine Evrmore blocks with `evrmore-cli … generatetoaddress 1 <addr>`. This
two-instance run has not been performed.

## Public testnet

See [`WALKTHROUGH.md`](WALKTHROUGH.md). One complete purchase has been run,
with both sides on one computer (below).

### Both sides on one computer

A sale needs two parties, and the application will not buy its own listing or
pay its own invoice. One person can still play both on one machine with two
extra pieces: a second copy of the application, and a second Lightning node.

**A second copy of the application: profiles.** In an installed (release)
build, **Settings → A second copy on this computer** opens one by name.
Equivalently, start the application with `--profile <name>` or with
`EVRLIGHT_PROFILE=<name>` (lowercase letters, digits, hyphens). It runs as
a separate installation alongside the main copy: its own settings, database
and seed (the application identifier becomes
`org.evrlight.desktop.testnet.profile-<name>`), its own credential-store
entries (`EvrLight Desktop (testnet) [profile <name>]`), and the profile name
in its window title. Without the variable nothing changes.

```bat
rem development build; "npm run tauri dev" must be running, since the copy
rem loads its interface from the development server
tools\run-profile.cmd buyer

rem release build (or use Settings -> A second copy on this computer)
evrlight-desktop.exe --profile buyer
```

A buyer profile needs no configuration: the defaults (public Evrmore RPC, the
reference relay) are what a buyer uses. To remove a profile, delete its two
`org.evrlight.desktop.testnet.profile-<name>` folders (under `%APPDATA%` and
`%LOCALAPPDATA%`) and its credential-store entries.

**Lightning on both sides, without a command line.** Each copy runs its own
built-in node, and the two are joined directly over `127.0.0.1`:

1. In both copies: **Settings → Lightning node → Use the built-in node**, the
   same Bitcoin test network in each, **Save**, download, create the wallet
   (two different sets of 24 words), and wait for "Running". The second node
   picks free ports by itself.
2. In the buyer's copy, send test coins to the address under "Add test coins"
   and wait for them to confirm.
3. In the seller's copy, copy the **Address on this computer**
   (`pubkey@127.0.0.1:port`) from "Open a channel".
4. In the buyer's copy, paste it as the peer under "Open a channel from this
   node", choose a size, leave "Hand to the peer" empty, and confirm. The
   channel's coins are on the buyer's side, which is what the buyer needs to
   pay and what the seller needs to be paid.
5. When both copies show the channel as "Open": publish a listing in the
   seller's copy, take it in the buyer's, and press **Pay** on the purchase
   screen.

A separate LND driven with `lncli` can stand in for the buyer's node instead
(connect to it from the seller's copy, open a channel from it, and
`lncli payinvoice`); that is how the first purchase was made.

What has been run of this: a profile was started next to a running main copy
and had its own window title, database folder and seed entry (2026-11-29,
Windows 11); connecting outwards and having the peer open a channel that then
shows as receiving capacity is covered by the regtest test in the previous
section. A whole purchase was run once on testnet4 with a separate LND as
the payer; see `TEST_REPORT.md`, "First purchase on the public test
networks". The fully in-application version above (buyer's built-in node,
local connection, **Pay** button) has its parts covered by the regtest test
in the previous section but has not been run as a whole.
