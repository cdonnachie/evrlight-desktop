# Recovery guide

What to back up, what the application does on its own after an interruption,
and what to do when it asks for your attention.

## 1. What to back up — three separate things

They are independent. Backing up one does not back up the others.

### 1.1 This application: the seed **and** the database

| Item | Where | How |
|---|---|---|
| Recovery seed (64 hex characters) | OS credential store (Windows Credential Manager, macOS Keychain, Linux Secret Service), entry "EvrLight Desktop (testnet)" | Settings → Backup → **Reveal recovery seed**. Write it down. Do this once. |
| Database | `evrlight-testnet.db` in the app data folder | Settings → Backup → **Back up database now** writes a consistent copy into the `backups` subfolder and shows its path. Copy that file somewhere else. |

App data folder: Windows `%APPDATA%\org.evrlight.desktop.testnet`, macOS
`~/Library/Application Support/org.evrlight.desktop.testnet`, Linux
`~/.local/share/org.evrlight.desktop.testnet`.

- The **seed** generates every per-swap secret: a buyer's secret and claim
  key, a seller's refund key, and the messaging keys.
- The **database** records which swaps exist and the values those secrets are
  derived *from*.
- **Both are needed** to resume a swap in progress. The seed alone cannot tell
  which swaps exist. The database alone has no keys.
- The database changes with every swap. A copy taken before a swap started
  does not know about that swap. Back it up while a swap you care about is
  open, or simply keep the machine intact until swaps finish.
- Anyone with the seed and the database can claim your in-progress purchases
  or refund your in-progress sales. Treat the seed like a wallet seed.
- If nothing is in progress, losing both costs you only your history and your
  listings.

### 1.2 Your Evrmore wallet

Your assets and EVR are in **Evrmore Core**, not in this application. Back up
Evrmore Core's wallet with Evrmore Core (`backupwallet`, or copy `wallet.dat`
while it is stopped). The application seed does **not** restore them.

The asset a buyer receives goes to the address they typed. The key for that
address lives in whatever wallet produced it.

### 1.3 Your Lightning node

Your Lightning funds are in **LND**. LND's 24-word seed restores on-chain
funds only. **It does not restore channel state.** To recover channel funds
you also need LND's static channel backup file (`channel.backup`), which
changes whenever channels open or close and only allows a cooperative-ish
recovery in which channels are closed. Follow LND's own disaster-recovery
documentation. Nothing in this application backs up or restores LND.

**If you use the built-in node**, the same is true, and these are the pieces:

| Piece | Where | Needed for |
|---|---|---|
| 24-word seed | Shown once at creation and again under **Settings → Lightning node → Show the 24 words**; a copy is in the OS credential store | On-chain funds |
| `channel.backup` | The path shown in Settings as "Channel backup file" (under the app's local data folder, `lnd/testnet/data/chain/bitcoin/testnet4/`). Written by LND once a channel exists; changes when channels open or close | Channel funds, together with the seed |
| Wallet password | OS credential store only; never shown | Unlocking the existing wallet files. Not needed to restore from the 24 words |

Write the 24 words on paper and keep a copy of `channel.backup` somewhere
other than this computer each time you open or close a channel. The
application does neither for you.

The application has no "restore" button for the built-in node. To recover its
funds on another machine, restore the 24 words and `channel.backup` into any
LND of the same or a later version on testnet4 (`lncli create`, choosing to
restore an existing seed, then `lncli restorechanbackup`), following LND's
disaster-recovery documentation. If the credential store entry holding the
wallet password is lost but the 24 words are not, the same procedure applies:
the old wallet files cannot be unlocked, and the wallet is rebuilt from the
words.

### 1.4 Your Nostr identity

Stored in the OS credential store. It is only your seller name; losing it
loses no funds. To keep it, import a key you already hold elsewhere rather
than relying on this machine.

## 2. Restoring onto a new machine

1. Install the application. Do not start a new purchase or listing yet.
2. Close it. Copy your database backup to the app data folder as
   `evrlight-testnet.db`.
3. Start it. Settings → Backup → **Restore seed**, paste the seed.
4. Re-enter node connections in Settings (credentials are not in the backup).
5. The app re-checks every unfinished swap against the chain and your
   Lightning node and carries on from wherever each one is.

If the seed does not match the database, each affected swap reports "this
purchase was created with a different application seed" and nothing is
broadcast. Restore the right seed.

Do not run two copies of the application on the same database at once.

## 3. What happens automatically after an interruption

On every start, before anything else, each unfinished purchase and sale is
compared with the Evrmore chain and (for sales) the Lightning node. The same
check then repeats every few seconds.

| Interruption | Buyer side | Seller side |
|---|---|---|
| App closed or crashed before an invoice was issued | The request is re-sent, or the purchase ends as "nothing paid" after 2 minutes | The half-created sale is cancelled |
| App closed while waiting for payment | Keeps watching for the deposit when restarted | If the 5 minutes passed, the invoice is cancelled and the listing reopens |
| Crash after a transaction was signed but before it was sent | The stored claim is sent | The stored deposit is sent **if that is still safe**; otherwise it is voided (section 4.4) |
| Evrmore node unreachable | Waits and retries; status line says so | Same |
| Lightning node unreachable | — | Waits and retries. See 4.3 for the risk. |
| Relay unreachable | Requests are retried; listings elsewhere are unaffected | Listing refresh is retried; sales already under way do not need relays |
| Transaction dropped from the mempool | The claim is re-sent | The deposit or refund is re-sent |
| Deposit reorganised away before the claim | Goes back to waiting; nothing was revealed | The deposit is re-sent while safe |
| Slow confirmations | Waits | Waits |
| The same message arrives twice or late | Ignored | The same invoice is returned; no second invoice |
| Computer asleep or off | **Nothing happens until it is back.** See below. | **Nothing happens until it is back.** See below. |

**The application only acts while it is running on a machine that is awake and
online.** Minimising the window does not change that; neither would a tray
icon. Sleep, shutdown, a closed laptop lid, or a dropped connection all stop
it. The deadlines in section 5 keep running regardless.

## 4. When the app asks for attention

### 4.1 Buyer: "Expired" or "Refund pending"

Your secret was never revealed. The seller cannot collect your payment.

- If you did not pay: nothing to do.
- If you paid and the seller's app is running, it cancels the invoice and
  your wallet shows the payment returned within moments.
- If you paid and the seller has vanished, the payment stays pending until
  the hold times out, up to about 60 Bitcoin blocks (ten hours or so). Your
  wallet may need to be opened for the refund to complete. There is nothing
  to do in this application.

### 4.2 Buyer: "The seller made a deposit that does not match what was agreed"

The app will not claim it and keeps your secret private. Treat it as 4.1. Do
not try to claim it by other means: claiming reveals the secret and lets the
seller collect the full price.

### 4.3 Seller: "The buyer's Lightning payment is no longer being held"

The payment timed out or was failed back while the asset is still locked in
the contract. Until the refund (at the deadline + 10 blocks) the buyer could
still claim the asset without paying.

- Keep the app, the Evrmore node and the Lightning node running. The refund is
  automatic.
- This is the scenario the deposit checks exist to prevent (see
  `ARCHITECTURE.md` §6). On Bitcoin testnet it can still happen during a
  block storm.

If the buyer does claim, the sale ends as **Action required: the buyer claimed
the asset, but the Lightning payment … could not be collected.** The asset is
gone and nothing was received. There is no technical remedy.

### 4.4 Seller: "Cancelling deposit"

A deposit had been signed, was not confirmed on the network, and can no longer
be sent safely. The app is spending one of its inputs back to your wallet so
the signed deposit can never be used by anyone. When that confirms the sale
closes as Cancelled, the buyer's payment (if any) is released, and nothing has
left your wallet except a small fee. Keep the app running until then.

### 4.5 Seller: "The wallet is locked"

Unlock the wallet in Evrmore Core. The sale continues by itself. If you take
too long the sale is cancelled and the buyer refunded.

### 4.6 Buyer: "The seller reclaimed the deposit … before your claim confirmed"

Your claim was broadcast (revealing the secret) but the seller's refund was
mined instead. This needs your claim to have stayed unconfirmed past the
deadline, which the 10-block safety margin is there to prevent; it can happen
if the app was off after starting a claim, or fees spiked.

Check your Lightning wallet. If the payment was returned, nothing was lost. If
it completed, the seller was paid without delivering. The purchase record
holds the contract address, both transaction ids and the invoice; contact the
seller with those.

### 4.7 Seller: "The deposit was spent by a transaction this application does not recognise"

Should not happen: only the buyer (with the secret) and you (after the
deadline) can spend the contract. Keep the record and report it.

### 4.8 The app will not start: credential store unavailable

The application refuses to run without the OS credential store rather than
keep secrets in a plain file. On Linux, install and unlock a Secret Service
provider (GNOME Keyring or KWallet).

## 5. The deadlines, for reference

For one swap, counted from the buyer's request (Evrmore blocks are about a
minute):

| When | What |
|---|---|
| +5 min | Unpaid invoice is cancelled |
| deposit + 1 confirmation | Buyer claims |
| block `T − 10` (about +90 min) | Last moment the buyer's app will *start* a claim |
| block `T` (about +100 min) | Contract deadline |
| block `T + 10` (about +110 min) | Seller's app broadcasts the refund |
| refund + 1 confirmation | Seller's app cancels the invoice; buyer's payment returns |
| about +7 h (60 Bitcoin blocks, less the ~18 at which LND releases early) | Latest the buyer's payment can remain held |

`T`, the contract address and all transaction ids are shown on each purchase
and sale screen.

## 6. Refunds signed in advance

If you sell with `evrlight-sellerd` and gave it a `refunds_dir`
([`SELLERD.md`](SELLERD.md)), there is a third way to get an unclaimed asset
back, and it needs neither the application nor the seed:

```sh
# on any machine with an Evrmore node and a copy of the files
evrlight-sellerd --watch-config watch.json --once --dry-run   # what it would send
evrlight-sellerd --watch-config watch.json --once             # send what is due
```

Or by hand, with no EvrLight software at all: each file holds `tx_hex`, which
is a complete signed transaction, and `broadcast_from_height`, the block from
which the chain will take it.

```sh
evrmore-cli -testnet getblockcount                    # must be >= broadcast_from_height
evrmore-cli -testnet sendrawtransaction <tx_hex>
```

It pays an address of your own wallet. Sending it when the buyer has already
claimed does nothing: the output is gone and the node rejects it. The one
thing to watch is the fee, which was fixed when the refund was signed (`fee`
in the file); if fees have risen far above it, use §7 to build a new refund
instead.

## 7. Manual recovery without the application

If the application cannot be run but you have the **seed** and the
**database**, a small command-line tool can build the one transaction that
matters. It makes no network connections; it prints a signed transaction for
you to broadcast with any Evrmore node.

```sh
# what is in the database
cargo run -p evrlight-core --example recover -- <path to evrlight-testnet.db> list

# buyer: claim a purchase whose deposit the app had already recorded
EVRLIGHT_SEED=<seed> cargo run -p evrlight-core --example recover -- <db> claim <purchase id>

# seller: reclaim an unclaimed deposit, to an address of your own wallet
EVRLIGHT_SEED=<seed> cargo run -p evrlight-core --example recover -- <db> refund <sale id> <address>

evrmore-cli -testnet sendrawtransaction <hex printed above>
```

The seed is taken from an environment variable so it does not land in shell
history. Clear it afterwards.

Before you broadcast:

- **A claim reveals your secret** the moment it reaches the network. The
  seller can then collect your Lightning payment even if the claim never
  confirms. Only broadcast it if the deposit is confirmed and the deadline
  block shown by `list` is still comfortably ahead. If the deadline is close
  or past, do not claim; let the payment come back to you instead.
- **A refund** is rejected by the network before the deadline block. After it
  confirms, cancel the hold invoice on your LND node
  (`lncli cancelinvoice <payment hash>`; the tool prints the hash) so the
  buyer's payment is released. Do not cancel it before the refund confirms.
- The tool can only claim a purchase whose deposit the application had already
  found and recorded. If the app was lost before that, the deposit has to be
  located by hand from the contract address shown by `list`; that case is not
  automated.

The tool does not check the chain for you and does not decide whether acting
is safe. The transactions it builds are tested against the in-memory chain
and against a real Evrmore Core regtest node
(`regtest_manual_recovery_transactions_are_valid`). The command-line wrapper
itself (argument handling, reading the database file) has only been run by
hand.

The derivation of every per-swap key from the seed is in
`crates/evrlight-core/src/keys.rs` and pinned by a test vector.
