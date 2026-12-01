# EvrLight Desktop

A desktop application for buying and selling **Evrmore assets** with **Bitcoin
Lightning**, using the [EvrLight](https://github.com/EvrmoreOrg/EvrLight)
swap protocol. One application serves both buyers and sellers.

> **Testnet only.** This build cannot transact on mainnet. Coins and assets on
> test networks have no value. The software has not had an independent
> security review. Read [`docs/LIMITATIONS.md`](docs/LIMITATIONS.md) before
> relying on it for anything.

## What it does

- **Sellers** connect their own Evrmore Core wallet and a Lightning node,
  pick an asset, set a price in satoshis, and publish a listing to Nostr
  relays. Sales then complete unattended, as long as the computer stays on
  (the window can be closed; the application keeps running in the tray).
  The Lightning node is either the seller's own LND, or a **built-in node**
  the application downloads, runs and unlocks itself (Bitcoin testnet4; see
  "Built-in Lightning node" below for what that does and does not yet do).
- **Buyers** browse listings, choose a quantity and a delivery address, pay a
  Lightning invoice from any compatible testnet wallet, and receive the asset.
  Buyers do not need a Lightning node or an Evrmore node; a buyer who wants
  one can use the built-in node and pay from inside the application.
- A seller can ask for a listing to be **announced in an ordinary Nostr
  note** as well, so that it shows up in any Nostr client on the same relays.
  That note is an advertisement: it cannot be bought from.
- Buyers can also publish a **price suggestion** (what they would pay for an
  asset), and sellers see the suggestions on their relays and can start a
  listing from one. A suggestion is a public note, not an offer: it commits
  nobody and anyone can publish one.
- Neither side hands funds or keys to the other, or to a service. The payment
  is *held* until the asset has been delivered; if anything fails, the payment
  returns to the buyer and the asset to the seller.
- Every purchase and sale has a visible status and history, survives restarts,
  and recovers from the interruptions listed in
  [`docs/RECOVERY.md`](docs/RECOVERY.md).

It speaks the buyer-facing protocol of the existing EvrLight demo, without the
intermediary "swapservice" that demo relies on: the seller's own app does that
job. See [`docs/PLAN.md`](docs/PLAN.md) for what the existing code actually
does and [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) for what was built.

## Status

| | |
|---|---|
| Swap logic, recovery, Nostr marketplace | Implemented and tested |
| Against a real Evrmore Core node and real LND nodes (local regtest), complete purchase and complete refund | **Passing** |
| Against the reference implementation's own JavaScript (events, encryption, contract, price) | **Passing** |
| Read-only against the public testnet RPC endpoint and relay | **Passing** |
| Built-in Lightning node: verified download, wallet creation, unattended unlock, sync with Bitcoin testnet4 | **Passing** with real LND in automated tests; also set up by hand through the application on testnet4 |
| Built-in Lightning node: funding address, opening a channel, being paid through it | **Passing** with real LND on regtest. On testnet4 only the parts that need no coins were run |
| Built-in Lightning node: closing a channel, sending coins out | **Not built** |
| A complete purchase on the public testnets (Evrmore testnet + Bitcoin testnet4) | **Done once**, by one person playing both sides on one computer, paying from an LND node |
| A purchase made from the reference buyer web page instead of this app | **Done once** on 2026-11-30, verified on chain: the page claimed the contract this app funded |
| A purchase between independent parties, or paid from a phone wallet | **Not yet run** |
| macOS / Linux | **Not yet built or tested** (developed on Windows 11) |

Full detail, including exact counts: [`docs/TEST_REPORT.md`](docs/TEST_REPORT.md).

## Downloading a test build

Testnet preview builds for Windows are published on the repository's
Releases page when there is one to try. [`docs/TESTERS.md`](docs/TESTERS.md)
is the guide for people trying one: installing, what works with no setup,
both sides on one computer, where data is kept, and what never to paste into
a bug report. How releases are made is in
[`docs/RELEASING.md`](docs/RELEASING.md).

## Prerequisites

To build:

- [Rust](https://rustup.rs) (stable; 1.93 used) and the
  [Tauri 2 system prerequisites](https://tauri.app/start/prerequisites/) for
  your OS (on Windows: MSVC build tools and WebView2, which Windows 11 has).
- [Node.js](https://nodejs.org) 20 or newer (24 used).

To **buy**: nothing else. The defaults use a public Evrmore testnet endpoint
and the EvrLight reference relay. You need an Evrmore testnet address and a
Bitcoin *testnet* Lightning wallet.

To **sell**:

- [Evrmore Core **v2.0.0test**](https://github.com/EvrmoreOrg/Evrmore/releases/tag/v2.0.0test)
  on testnet, with a wallet holding the asset and some EVR, started with
  `-txindex=1 -addressindex=1 -assetindex=1 -spentindex=1` and RPC enabled on
  localhost. **The ordinary releases (v1.0.x, v1.1) cannot join testnet**:
  testnet runs the "tolls" upgrade and its nodes turn older versions away, so
  such a node sits at block 0 with no peers.
- A Lightning node, one of:
  - your own [LND](https://github.com/lightningnetwork/lnd) on Bitcoin
    testnet (testnet3 or testnet4) with inbound capacity, and a macaroon
    limited to `invoices:read invoices:write info:read`; or
  - the built-in node (below), which needs nothing installed beforehand.

Evrmore Core is never installed by this application. LND is not bundled
either: if you choose the built-in node, the application downloads the
official LND release on request and installs it only if it matches a SHA-256
compiled into the application.

## Built-in Lightning node

Optional, off by default, chosen in **Settings → Lightning node**. Until it is
chosen and saved, nothing is downloaded or started.

What it does:

- downloads LND v0.21.8-beta from the LND project's GitHub release page and
  checks the archive and the program inside it against pinned SHA-256 values;
- runs it with the Neutrino light client (no Bitcoin node needed) on a
  Bitcoin test network of your choice, **testnet4** or **signet**; a first
  sync was measured at 25 to 105 seconds and 50 to 100 MB. Every interface is
  bound to this computer: other programs on it can connect to the node,
  nothing on the network can;
- creates the wallet, shows its 24-word seed, and keeps a random wallet
  password in the OS credential store so the node unlocks itself on each start;
- gives the swap engine the same restricted macaroon an own-node setup uses;
- shows what the node is doing (starting, unlocking, catching up, running);
- shows an address (with QR code) for sending test coins to the node's wallet,
  and the wallet's balance;
- connects to another node, and opens a channel to it from the node's wallet,
  optionally handing part of the channel to the peer so that the node can be
  paid straight away; lists the node's channels and what they can send and
  receive;
- for a buyer, pays a purchase's invoice from the node, after a confirmation
  that states the amount and the most that can go on routing fees.

**Testnet4 or signet.** Testnet4's blocks arrive unevenly (long runs of empty
blocks were seen), so funding and opening channels can take hours, and its
public Lightning network had about 25 nodes when checked. Signet's blocks
arrive steadily about every ten minutes, and its Lightning network had about
190. Each has its own node, wallet, coins and channels on your computer.
Lightning nodes cannot find each other automatically on signet, so there the
node first connects to four well-known signet nodes, only to learn which
others exist. Both sides of a trade must be on the same network.

**A node can be paid only through a channel with receiving capacity, and only
by a buyer whose wallet has a route to one of its channel peers.** No service
that sells receiving capacity was found on testnet4. For a test the surest
arrangement is a channel directly between the buyer's node and the seller's.

**Being paid uses that capacity up.** Every sale moves coins from the far
side of a channel to yours, which is the same room the next buyer needs. The
Sell page shows what each listing could actually sell right now and which of
the three limits (the listing, the asset held, Lightning) is the binding one.
With the built-in node you can pay an invoice out from the channels screen,
which moves the room back; with your own node the application cannot do it
for you, because the macaroon it asks for deliberately cannot spend.

What it does not do: close a channel, or send coins out of the node's wallet.
Both are done with `lncli`; see [`docs/WALKTHROUGH.md`](docs/WALKTHROUGH.md).

What changes compared with your own node: the application starts this node
and holds its wallet password, so it controls it completely, and it can spend
from it in three ways, each only when you ask and confirm: opening a channel,
paying the invoice of a purchase, and paying an invoice out to get room to
receive back. It runs only while the application runs.

## Build and run

```sh
npm install
npm run tauri dev          # development, with hot reload
npm run tauri build        # installer / bundle under src-tauri/target/release/bundle
```

Other commands:

```sh
cargo test --workspace --features evrlight-core/mock   # Rust tests (no network, no nodes)
npm test                                               # frontend tests
npm run dev                                            # UI in a browser at localhost:1431
                                                       #   add ?demo=1 for labelled demo data
```

The UI opened in a plain browser shows either a notice that it must run as the
desktop app or, with `?demo=1` in development mode only, clearly labelled demo
data for working on the interface. Demo data is not compiled into release
builds.

## Testnet setup in brief

1. **Buyer:** start the app, write down the recovery seed (Settings → Backup),
   open **Buy**.
2. **Seller:** Settings → enter the Evrmore Core RPC address and credentials
   and enable the wallet; enter the LND REST address, TLS certificate and
   macaroon; create a Nostr identity; save. The Dashboard shows what is
   connected and the **Sell** screen lists anything missing.

The step-by-step version, for both sides, with every status explained:
[`docs/WALKTHROUGH.md`](docs/WALKTHROUGH.md).

To rehearse on local networks instead (no faucets, instant blocks):
[`docs/TESTING.md`](docs/TESTING.md).

## Trying both sides on one computer

The application will not buy its own listing. A second, fully separate copy
can be opened from **Settings → A second copy on this computer**, or started
with `--profile buyer` (or `tools\run-profile.cmd buyer` for a development
build). Each copy can run its own built-in Lightning node,
the two can be joined by a channel over `127.0.0.1`, and the buyer's copy can
pay from its node, so one person can run a whole sale on one machine without
any command line. The procedure is in
[`docs/TESTING.md`](docs/TESTING.md), "Both sides on one computer".

## Where things are stored

| What | Where |
|---|---|
| Recovery seed, RPC password, LND macaroon, Nostr identity key | The operating system's credential store, under "EvrLight Desktop (testnet)" |
| Built-in Lightning node only: its wallet password, 24-word seed and restricted macaroon | The same credential store |
| Built-in Lightning node only: the LND program and the node's data (wallet, channels, `channel.backup`) | `lnd` in the app's *local* data folder (Windows: `%LOCALAPPDATA%\org.evrlight.desktop.testnet\lnd`) |
| Settings (no secrets) | `settings.json` in the app config folder |
| Swaps, listings, history (no keys) | `evrlight-testnet.db` in the app data folder |

On Windows both folders are `%APPDATA%\org.evrlight.desktop.testnet`.

**Back up the recovery seed and the database.** They restore swaps in
progress. They do **not** back up your Evrmore wallet or your Lightning node,
which have their own backups; an LND seed alone does not restore channel
funds. See [`docs/RECOVERY.md`](docs/RECOVERY.md).

## Selling without a desktop

[`docs/SELLERD.md`](docs/SELLERD.md) covers `evrlight-sellerd`: the same
seller engine driven by a configuration file, with no window, for a machine
that stays on. It publishes the listings the file names, finishes what buyers
start, and writes a status file. It is not remote-controlled and it holds its
secrets in files, so read that document before using it. It can also leave
one signed refund per sale on disk, which a second machine holding no keys
can send if a buyer never claims.

It has not been soak-tested. Build it with
`cargo build --release -p evrlight-sellerd`.

## Things to know before selling

- Your computer, Evrmore Core and LND must stay **on and connected** from the
  moment you list until every sale has finished. Closing the window is safe:
  the application carries on in the tray, where the icon shows what is in
  flight and quitting is deliberate, and while a swap is in flight it asks
  Windows not to idle into sleep. That is all it can do — sleep, shutdown,
  a crash or a lost connection still stop it. A listing remains visible on
  relays for a while after you go offline.
- Being offline at the wrong moment can cost you a payment (the buyer claims
  while your node cannot collect) or delay getting an asset back.
- Use a restricted macaroon, keep Evrmore Core's RPC on localhost, and keep
  the amounts small.

## Things to know before buying

- Pay only from a **testnet** Lightning wallet. Only LND has been tested as
  the paying wallet.
- Your wallet shows the payment as pending until the asset is delivered. If
  the seller does not deliver, it comes back, which can take several hours in
  the worst case.
- Keep the app running until the purchase says Completed. It is the app that
  claims the asset.
- A listing proves who published it. It does not prove they own the asset or
  are online.

## Documentation

| Document | Contents |
|---|---|
| [`docs/PLAN.md`](docs/PLAN.md) | Findings from the reference repositories; discrepancies; the plan |
| [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) | Components, custody, trust, timeouts, security controls |
| [`docs/NOSTR.md`](docs/NOSTR.md) | Event formats, lifecycle, identity, privacy, tested interoperability |
| [`docs/WALKTHROUGH.md`](docs/WALKTHROUGH.md) | A testnet sale from both sides |
| [`docs/RECOVERY.md`](docs/RECOVERY.md) | Backups; interrupted and expired swaps |
| [`docs/TESTING.md`](docs/TESTING.md) | How to run every test tier, including local nodes |
| [`docs/TEST_REPORT.md`](docs/TEST_REPORT.md) | What was run and what happened |
| [`docs/LIMITATIONS.md`](docs/LIMITATIONS.md) | What is not verified, not built, or not safe yet |
| [`docs/TESTERS.md`](docs/TESTERS.md) | For people trying a downloaded build |
| [`docs/RELEASING.md`](docs/RELEASING.md) | How a test release is built, signed and published |
| [`SECURITY.md`](SECURITY.md) | What to report privately, and how |

## Repository layout

```
src/                     React + TypeScript interface
src/api/                 The complete UI ⇄ backend contract
src-tauri/               Tauri shell: commands, credential store, wiring
crates/evrlight-core/    Protocol, engines, adapters, storage (no UI)
  src/buyer.rs, seller.rs    the two swap state machines
  src/evr/                   Evrmore: addresses, scripts, transactions, RPC, wallet
  src/ln/                    Lightning: trait, LND adapter, invoice checks
  src/nostr/                 signer, relay pool, event formats, marketplace
  src/protocol/              offer and message formats, price math
  src/mock.rs, scenarios.rs  in-memory world and end-to-end scenarios (tests)
  tests/                     real-node integration tests and fixtures
tools/regtest/           local Lightning test bed
tools/interop/           cross-check against the reference JavaScript
docs/
```

## License

MIT. See [`LICENSE`](LICENSE).

The EvrLight protocol and reference implementation are by Hans Schmidt and the
Evrmore project. This is an independent implementation; it contains no code
from the reference repositories.
