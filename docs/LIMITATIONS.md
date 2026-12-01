# Known limitations and work remaining

Written to be read before relying on this software for anything.

## Not verified

| Item | Why it matters | What would close it |
|---|---|---|
| **A purchase between independent parties** | One complete purchase was made on Evrmore testnet and Bitcoin testnet4 and verified on chain (`TEST_REPORT.md`), but one person played both sides on one computer and paid over a direct channel. Routing through other nodes, two separate machines and mobile wallets were not exercised | A sale between two people, paid through at least one intermediate node |
| **Third-party Lightning wallets** (Phoenix and others) | Only LND paid invoices in testing. Phoenix compatibility is the reference project's claim, not ours | Pay one invoice from each wallet to be listed as supported |
| **Buying from the existing demo swapservice** | Formats are verified against captured events and the reference code, but no request was sent to it | A live purchase when that service is online |
| **The reference buyer web page buying from this app** | Driven once end to end on 2026-11-30 and verified on chain (`TEST_REPORT.md`), but by browser automation on the same computer as the seller, paying from the owner's own LND node, and against a deployed copy of that page which is older than its repository | A purchase by somebody else, from their own browser and their own wallet |
| **Publishing to a public relay, beyond one listing** | One testnet listing was published to the reference relay and read back intact, with its endorsement (`TEST_REPORT.md`). Status updates, withdrawal, republishing and other relays have only been exercised against a local relay | Take the listing, withdraw it, and watch what the relay holds |
| **Price suggestions on a public relay** | Publishing, replacing, expiry and withdrawal were tested between two instances over local relays, and one real suggestion from the public relay was parsed. One suggestion was then published from the real application to the reference relay (2026-11-30) and read back with a separate read-only query, in the expected form. Whether a second copy of the application lists it, and replacing and withdrawing on a public relay, have not been checked | Read it on the Sell screen of a second copy; replace it; withdraw it and query the relay again |
| **macOS and Linux** | Built and tested on Windows 11 only. The Linux credential-store path and all packaging are untried | Build and run the test suite on each |
| **The packaged (release) application** | A release build completed a sale as *seller* on local networks; the public-testnet purchase used a development build for both seller and buyer. A release build has not been used as a buyer or with the built-in node | Repeat a purchase with release builds |
| **Installers** | Both Windows installers are now produced and the release program has been run (under a throwaway profile), and one build has been code-signed with every signature checked, but **neither installer has been run** and upgrading over an older version is untried | Install the setup program on a clean machine; install a second version over the first |
| **The release process** | The first signed release exposed two faults in `tools\release.ps1` (see `TEST_REPORT.md`); the upload was finished by hand. The corrected script has only been run in its check-only form and with its start-up refusal triggered, not building, signing and uploading in one go. Both GitHub workflows have run and passed | Make the next release with the script from start to finish |
| **A purchase paid through somebody else's Lightning node** | Done once on testnet4, between two copies on one computer whose built-in nodes were joined only through a public node (`TEST_REPORT.md`); the chain side was verified, the Lightning side inferred. Not done between two people, through more than one intermediate node, or with a refund | A purchase between two people's machines; one that is refunded |
| **Built-in node: paying from the application, signet, and refunds** | On testnet4 a built-in node was funded, opened a channel, had one opened to it, and was paid once over a direct channel (the payer was a separate LND driven from the command line). Paying *from* a built-in node has been tested with real LND on regtest (a direct payment, a routed held payment that settled, and one the receiver cancelled) and used once in the real application on testnet4, for a purchase that completed. On signet the node was synced, reached its gossip seeds and filled its peer suggestions, but has never held coins. A sale ending in a refund has not been seen with a built-in node | Any sale on signet; a buyer who pays and does not claim |
| **Long-running operation** | No soak test: days of uptime, hundreds of swaps, relay churn | Run a seller unattended for a week on testnet |
| **An independent security review** | None has been done. The author of the code also wrote its tests | Required before mainnet |

## Functional limits of this milestone

- **Testnet and regtest only.** Mainnet is not a setting; it is absent from the
  code.
- **Assets only.** Selling plain EVR for Lightning (the reference's "EVR mode")
  is not implemented; such offers from others are ignored.
- **A sold-out listing has to be listed again.** A listing ends by itself
  once it has made a sale and the wallet holds less than its smallest lot.
  It does not come back if more of the asset arrives later.
- **A listing announcement cannot be reliably withdrawn or corrected.** The
  optional public note is posted once and is ordinary Nostr content: it asks
  relays to drop it when the listing ends (and keeps asking until one
  accepts the request), and they may not. The reference relay did, the one
  time it was checked. It is words
  only; nobody can buy from it, and it can outlive or contradict the listing
  it describes. On relays shared with ordinary Nostr users it puts test
  listings in real feeds (it says "testnet" for that reason). Whether and
  where a client shows the note is up to that client; one public viewer and
  one web client (profile page and global feed) have displayed it from the
  reference relay. The note goes only to the relays in this application's
  settings, so people who do not read those relays never see it.
- **Uninstalling can delete the built-in Lightning node.** The Windows
  uninstaller offers to "Delete the application data"; ticking it removes
  the folders that hold the database and the built-in node's wallet and
  channel state. It leaves credential entries and second copies behind.
  `TESTERS.md` says so; the uninstaller itself does not.
- **A second copy is easy to forget.** Each profile is a whole separate
  installation with its own seed and Lightning node, and nothing lists the
  profiles that exist. Removing one is manual.
- **Price suggestions are noise-tolerant at best.** A buyer can publish what
  they would pay, and sellers see such notes. They are free to publish under
  any number of keys, so the list can be flooded or faked, and it proves no
  demand. Only this application is known to show other people's suggestions:
  the reference page publishes them but displays only its own. One
  suggestion per asset, at most ten assets at once, for assets only, and
  only while the application is running (they lapse about 15 minutes after
  it stops). A
  listing started from a suggestion is an ordinary public listing; it is not
  reserved for whoever suggested the price.
- **Asset types.** Ordinary assets are supported and tested. One unique asset
  (`NAME#TAG`) has been listed, sold and claimed on testnet; no automated
  test covers that kind. Sub-assets
  (`NAME/SUB`) are not supported: the reference's allowed character set, which
  this app follows, excludes `/`. Restricted (`$`) and qualifier (`#…`) assets
  are refused.
  **Assets with a transfer toll are refused** by both sides: Evrmore's toll
  rules were not analysed, and a claim that omits a required toll would fail.
- **One sale at a time per listing.** While a buyer has an unpaid invoice (up
  to 5 minutes) the listing shows as taken. After a sale, the listing reopens
  only once the wallet has confirmed, spendable stock.
- **Evrmore testnet needs Evrmore Core v2.0.0test.** The mainnet releases
  cannot connect to testnet (see `WALKTHROUGH.md`). This app was tested
  against v2.0.0test and v1.1 in regtest mode only.
- **Seller wallet: Evrmore Core only**, over local RPC. No hardware wallet, no
  Electrum-style light wallet. The node needs transaction, address, asset and
  spent indexes for the fast paths (there is a slower block-scan fallback for
  finding a spender when the spent index is missing).
- **Lightning: LND only**, over REST, with hold-invoice support. Core
  Lightning, Eclair, LDK and hosted wallets are not supported.
- **No bundled nodes.** The application connects to an Evrmore Core you
  already run. There is no guided installation of Evrmore Core.
- **Built-in Lightning node.** The application can download, run and unlock
  an LND node, show an address to fund it, connect to a peer and open a
  channel. Limits:
  - **No closing of channels and no sending coins out.** Coins that go into
    the node's wallet or its channels stay there as far as this application
    is concerned; getting them out takes `lncli` (see `WALKTHROUGH.md`).
  - **Receiving capacity is the user's problem to solve.** The application
    offers two ways (hand part of a new channel to the peer; or have the
    other side open a channel) and cannot make either succeed: the peer may
    refuse, be offline, or have no route to the buyer. No service that sells
    receiving capacity was found on testnet4, and its public Lightning
    network had about 25 nodes when checked.
  - **Handing coins to a peer is a gift.** It is offered only because test
    coins are worthless. It must not be carried over to a mainnet build.
  - **The node suggestions are unvetted** and come from whatever the node has
    heard in its first minutes online.
  - **Testnet4 confirmations can be slow and uneven.** Observed on
    2026-11-29: a run of blocks stamped exactly 20 minutes apart, up to 111
    minutes ahead of the clock, most of them containing no transactions
    (testnet4 keeps the rule that lets a minimum-difficulty block be mined
    when 20 minutes have passed by timestamp). A deposit and a channel
    funding transaction paying five times the going rate each waited through
    several such blocks. The application has no control over this; it only
    means "a few confirmations" can be well over an hour. Because block
    timestamps may not run more than two hours ahead, such runs are bounded
    to a handful of blocks, well inside the margin kept for held payments.
  - **Incoming coins are invisible until confirmed.** The light client finds
    the wallet's transactions in blocks, so a deposit shows as 0 until it has
    one confirmation. (The "arriving, not confirmed yet" line was only ever
    seen in testing against a full Bitcoin node on regtest.)
  - Channels are announced, usable after a few confirmations, and opened
    with a fixed funding fee of 5 sat/vB. If that is ever too low for
    testnet4's mempool the channel will sit unconfirmed; there is no fee
    control and no fee bump in the application.
  - Testnet4 or signet. Both sides must be on the same one. A listing does
    not say which Bitcoin test network its seller is on, and testnet3 and
    testnet4 invoices look alike (`lntb`; signet's start `lntbs`), so a
    mismatch shows up only as a payment that finds no route.
  - On signet the node depends, for discovering other nodes, on four
    hard-coded signet nodes being reachable. If none is, the list of
    suggested peers stays empty until the user connects to some node by hand.
  - **A listing does not say which Lightning node will be paid.** The offer
    format has no field for it, so a buyer learns the seller's node key only
    when the invoice arrives (it is then shown on the purchase screen), and
    never learns an address for it. A buyer cannot therefore open a channel
    to a seller from the listing alone. For two copies on one computer the
    address is copied across by hand; a built-in node cannot be reached from
    anywhere else at all.
  - **A small channel is nearly useless to whoever opens it.** The opener
    pays the channel's fees and LND makes it hold back about 8,000 sats for
    them, plus a reserve, whatever the channel's size. Of the smallest
    channel the application allows (20,000 sats) the opener can spend about
    11,000, and less for anything handed to the peer. The channel form now
    says what would be left before opening. The "can send" and "can receive"
    figures follow LND's rule as measured on the pinned version; they are
    approximate while payments are in flight and unverified for channel
    types other than LND's default.
  - **"A path is known" is advice, not a guarantee.** Before paying, the
    purchase screen says whether the built-in node knows a path to the
    seller's node. That is LND's own pathfinding over what the node has
    heard of the network: balances along a path are not public, and a node
    that has just started knows little. It never enables or disables the
    Pay button.
  - **The wallet transaction list is on-chain only**, shows the newest 50,
    and names a transaction from LND's own label for it. Channel openings
    were tested; closings and sweeps are recognised by label but have not
    been seen in a test. Lightning payments are not listed anywhere except
    on the purchase they paid for.
  - **Paying from the built-in node** covers exactly one thing: the invoice
    of a purchase made in the same copy of the application. There is no
    general "pay an invoice", no way to cancel a payment once sent (a held
    payment resolves when the sale completes, is cancelled, or times out),
    and the 2% fee cap cannot be changed.
  - LND's version is pinned. A security fix in LND reaches users only through
    a new version of this application. The release manifest's PGP signature
    is not verified; the SHA-256 pins are only as trustworthy as the copy of
    the manifest they were taken from.
  - The wallet password and the 24 words are in the OS credential store.
    Any program running as the same user can ask for them, exactly as it
    could read an own node's `admin.macaroon` from disk.
  - There is no in-app way to restore a built-in node from its 24 words, to
    change its wallet password, or to delete it. Those are manual (see
    `RECOVERY.md`).
  - No watchtower, no automatic off-site copy of `channel.backup`.
  - The node runs only while the application runs. If the application is
    killed rather than closed, LND keeps running until the next start.
  - Pins exist for Windows, Linux (x86-64) and macOS (Intel and Apple
    silicon); only Windows was run.
- **Private channels.** Hold invoices are now created with `private: true`, so
  LND adds route hints for channels a payer could not find in the public
  graph. Two caveats. A hint tells the buyer which peer the seller has a
  channel with, so being reachable through an unannounced channel costs that
  much privacy. And the effect has only been checked at the level of the
  request LND is sent: no payment has yet been routed to a seller whose
  inbound capacity was entirely in an unannounced channel, and the reference
  buyer page has not been tried against an invoice carrying hints.
- **Getting room to receive back is manual, and only with the built-in
  node.** Every sale turns room to receive into room to send. The built-in
  node can pay an invoice out to reverse that, one invoice at a time, chosen
  by the seller; LND picks the channel it leaves by, so the room may not come
  back where it was wanted. With the seller's own node the application cannot
  pay at all, by design, and only says what the figures are. Nothing is
  automatic: no loop-out, no submarine swap, no arrangement with a liquidity
  provider.
- **No fee bumping.** A claim or refund is broadcast once at a computed fee
  and re-broadcast unchanged if dropped. If fees rise sharply it can stay
  unconfirmed. Evrmore testnet has no fee estimate available, so the fallback
  rate (5000 units per byte, the reference's value) is what is normally used.
- **Manual recovery is basic.** A command-line tool can build a claim or a
  refund from the seed and database (`RECOVERY.md` §7), but only for a deposit
  the application had already recorded. It does not look at the chain or
  judge whether acting is safe.
- **No offer links.** Offers are discovered through relays only. The reference
  page's `?set=` links configure that page (relay, filters); they do not carry
  an offer, and this app does not parse them.
- **Remote Nostr signers (NIP-46) are not implemented.** The identity key is
  generated or imported locally. See `NOSTR.md` §5.
- **Staying available still means staying on.** Closing the window now
  leaves the application running in the tray, and while a purchase or sale is
  unfinished it asks the operating system not to idle into sleep. Both have
  narrow limits:
  - The sleep request is implemented on Windows only
    (`SetThreadExecutionState`, system only, so the screen still turns off and
    locks). On macOS and Linux nothing is asked for and the log says so.
  - It stops the idle timer and nothing else: not a deliberate sleep, a lid
    closing, a shutdown, a crash, a battery running out or the network going
    away.
  - A listing on its own does not hold it; only an unfinished swap does.
  - For a seller who does not want to depend on a desktop at all there is
    now `evrlight-sellerd` (see `SELLERD.md`), with the limitations below.
- **The headless seller (`evrlight-sellerd`) is new and unproven.**
  - **No soak test.** It works in development and its parts are tested, but
    nobody has left it selling unattended for a week. The procedure is in
    `SELLERD.md`; until it has been run, the honest claim is that it works,
    not that a seller can rely on it.
  - **It cannot be driven remotely.** No port, no API, no authentication. The
    desktop application cannot control it and nor can anything else; changing
    what it sells means editing its file and restarting it. Monitoring is a
    status file read over `ssh`.
  - **Its secrets are files**, because a headless machine has no credential
    store: the seed, the Nostr identity key, the Evrmore RPC password and an
    LND macaroon. Whoever can read them can sell as that seller, and with the
    seed and the wallet together can take what that wallet holds.
  - **It manages no Lightning.** It needs an LND node that is already running
    with inbound capacity; it cannot open a channel or pay anything out, so
    the capacity a seller uses up by selling has to be restored elsewhere.
  - **It assembles its own engines** rather than sharing the desktop's wiring
    code, so a change to one has to be made in the other. The engines
    themselves are the same code.
  - **One listing per asset**, and a listing that ends by itself (sold out,
    expired) is not republished.
  - **Only Windows and Linux were built**; it was run on Windows.
- **Refunds signed in advance cover the asset, not the payment**, and only
  the daemon writes them: the desktop application does not, so a seller who
  only uses the window has no safety net of this kind. With
  `refunds_dir` set, the daemon leaves one signed refund per sale on disk and
  a second machine with no keys can send it when it comes due. Collecting a
  buyer's Lightning payment still needs the seller's own node and the
  preimage, so a seller who disappears mid-sale can still lose the payment.
  Two further limits: the fee is fixed when the refund is signed, so a sharp
  rise in fees can leave it unrelayable; and the files reveal that the sale
  happened (asset, amount, contract, the seller's address).
- **Notifications are best effort.** A swap that needs attention is counted in
  the tray's tooltip and its first menu item, and a desktop notification is
  attempted. On Windows a notification needs an installed application
  identity, so under `tauri dev` it may not appear; nothing depends on it.

## Protocol-level risks that software cannot remove

- **A seller who receives a held payment and then goes offline** keeps the
  buyer's funds locked (not lost) until the hold times out: up to about 60
  Bitcoin blocks, roughly ten hours.
- **A buyer who pays and then goes offline** before claiming gets their
  payment back after the seller's refund, but only after the full contract
  period (about two hours).
- **A seller who is offline when the buyer claims** cannot collect until back
  online, and loses the payment if the hold times out first. This is why the
  seller must stay online.
- **Bitcoin testnet block storms** can expire a hold early (see
  `ARCHITECTURE.md` §6). The app warns; it cannot prevent it.
- **A dishonest chain data provider** colluding with the seller could show a
  buyer a deposit that is not really on the chain. Buyers who care should use
  their own node. The public endpoint is a convenience for testnet.
- **Deep reorganisations.** The buyer waits for a configurable number of
  confirmations (default 1) before revealing the secret. A reorganisation
  deeper than that, engineered by a seller, could undo a deposit after the
  secret is public.
- **Lightning routing.** A held payment ties up liquidity along its route for
  the duration. Intermediate nodes may refuse or fail long holds. A peer going
  offline with a payment in flight near its timeout can force a channel
  closure.
- **Griefing.** A buyer can request an invoice and not pay (locks the listing
  for 5 minutes), or pay and never claim (locks the seller's asset for about
  two hours and their own funds too). There is no deposit or reputation system.
- **Relays** can hide a seller's listings or a buyer's requests.

## Security work remaining before production

1. Independent review of the swap engines, transaction construction and the
   timing margins.
2. Dependency audit (`cargo audit` / `cargo deny`, `npm audit`), pinned
   toolchains, reproducible builds, signed releases, and an update channel
   with verified signatures.
3. Evrmore consensus details not yet examined at source level: toll assets,
   restricted assets, dust and standardness limits for asset outputs under
   real mainnet relay policy.
4. Fee management: estimation that works when the node has no data, and
   replacement or child-pays-for-parent for stuck claims and refunds.
5. Seller availability: a headless service or watchtower-like helper that can
   settle and refund while the desktop is off, with its own threat model.
6. Buyer chain verification that does not rest on one RPC provider: several
   providers, or header and proof-of-work verification.
7. Database encryption at rest (privacy, not key protection) and a tested
   backup/restore drill.
8. Hardening: prototype freezing and removal of inline styles under the
   content security policy; rate limiting of incoming requests per listing.
9. Accessibility and localisation review of all user-facing text, including
   the error messages produced in Rust.

## Honest labels

This software is **not** "trustless". It is self-custodial under the
assumptions written down in `ARCHITECTURE.md` §3, §5 and §6, and it has been
tested as described in `TEST_REPORT.md` and no further.
