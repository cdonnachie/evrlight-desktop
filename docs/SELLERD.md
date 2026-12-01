# Selling without a desktop: `evrlight-sellerd`

A sale cannot be finished by software that is not running. The desktop
application has to be open, on a machine that is awake, from the moment a
listing goes up until the last sale is settled or refunded. That is the
single biggest practical burden on an EvrLight seller, and it is what this
daemon is for: the same seller engine, driven by a file, on a machine that
stays on, with no window and nothing to click.

**Testnet only.** Everything below assumes test coins and test assets with no
value. Nothing here has been through an independent security review (see
[`SECURITY.md`](../SECURITY.md)).

## What it is and is not

| | |
|---|---|
| It publishes | the listings in its configuration file, under a Nostr identity you give it |
| It answers | buyers' requests: issues hold invoices, funds contracts, settles, refunds |
| It keeps | one signed refund per sale on disk, so an unclaimed asset can be brought back from elsewhere |
| It reports | by log (standard error) and a `status.json` it rewrites every pass |
| It is **not** remote-controlled | there is no port, no API, no password. The desktop application cannot drive it, and nor can anything else. Changing what it sells means editing the file and restarting it |
| It is **not** a buyer | it only sells |
| It does **not** manage Lightning | no channel opening, no paying out, no built-in node. It needs an LND node that is already running with inbound capacity |

Its limitations are listed with everything else's in
[`LIMITATIONS.md`](LIMITATIONS.md).

## What it holds, and what that means

A headless machine has no operating-system credential store, so the daemon
reads its secrets from files the configuration names:

- the **recovery seed**, which can spend every asset the swap engine commits;
- the **Nostr identity key**, which is the seller's name to buyers;
- the **Evrmore RPC password**, which reaches the wallet;
- an **LND macaroon**, which should be limited to
  `info:read invoices:read invoices:write` (plus `offchain:read` for capacity
  figures) and cannot spend.

So: whoever can read those files can sell as you, and with the seed and the
Evrmore wallet together, take what that wallet holds. Put only what is being
sold in that wallet. Keep the files to one user (`chmod 600`; the daemon
refuses a configuration file other users can read). Keep the Evrmore RPC and
LND REST on `127.0.0.1`.

The seed may be the same one the desktop application uses, if you mean this
machine to take over those sales — but **never run both against the same
database**, which is why the daemon has its own `data_dir` and takes a lock
file in it.

## The configuration file

```json
{
  "network": "testnet",
  "data_dir": "/var/lib/evrlight",
  "seed": { "file": "/etc/evrlight/seed" },
  "nostr_secret": { "file": "/etc/evrlight/nostr" },
  "relays": ["wss://relay.damus.io", "wss://nos.lol"],
  "evrmore": {
    "url": "http://127.0.0.1:18766",
    "user": "evrmore",
    "password": { "file": "/etc/evrlight/rpc-password" }
  },
  "lnd": {
    "rest_url": "https://127.0.0.1:8080",
    "macaroon": { "file": "/etc/evrlight/invoices.macaroon.hex" },
    "tls_cert_file": "/home/lnd/.lnd/tls.cert"
  },
  "refunds_dir": "/var/lib/evrlight/refunds",
  "listings": [
    {
      "asset": "EVRLIGHT_TEST",
      "min_quantity": 1,
      "max_quantity": 10,
      "sats_per_unit": 1000,
      "evr_bundle_amount": 1.0,
      "evr_bundle_price_sats": 1
    }
  ]
}
```

Notes:

- Every secret is either `{ "value": "…" }` or `{ "file": "…" }`, never both.
  A file may end with a newline; it is trimmed.
- `tls_cert_file` is LND's own `tls.cert`. That certificate is pinned: nothing
  else is trusted for that connection. Only set `"tls_public_ca": true`
  instead for a hosted node with a certificate from a public authority.
- An unknown or misspelled field is an error, not something ignored. A typo in
  a price must not become a default.
- `listings` takes one entry per asset, with the same fields the Sell screen
  asks for. `reference_page_compatible` defaults to true (a one-satoshi fee,
  without which the reference buyer page hides an offer).
- `valid_for_secs` is optional; with it the listing withdraws itself after
  that long, as on the desktop.
- `refunds_dir` is optional. Leave it out and no refunds are written.
- `tick_secs` defaults to 8.

## Running it

```sh
cargo build --release -p evrlight-sellerd      # target/release/evrlight-sellerd
evrlight-sellerd --config /etc/evrlight/sellerd.json --check
evrlight-sellerd --config /etc/evrlight/sellerd.json
```

`--check` connects to the Evrmore node and LND, compares networks, reads the
wallet, reads Lightning capacity and runs the full preflight for every
configured listing — then exits, publishing nothing. It exits non-zero if
anything would stop it selling, so it suits a service manager's pre-start
command. Run it after every change to the file.

`--status` prints the status file, which looks like this:

```json
{
  "at": 1796094147,
  "network": "testnet",
  "version": "0.1.0",
  "started_at": 1796094143,
  "listings": [ { "asset": "EVRLIGHT_TEST", "status": "active", "sales_completed": 3, "…": "…" } ],
  "sales": [ { "asset": "EVRLIGHT_TEST", "state": "WaitingForClaim", "price_sats": 1002, "…": "…" } ],
  "capacity": { "receivable_sats": 336999, "largest_single_sats": 288999, "…": "…" },
  "in_flight": 1,
  "attention": [],
  "last_error": null
}
```

There is deliberately no status port. `ssh` and `cat` already work, and a
listening socket on a selling machine is one more thing to get wrong.

### What happens on start

1. The lock file in `data_dir` is taken. If it already exists the daemon
   refuses to start and names it: either another one is running, or the last
   one was killed and the file is stale and can be deleted.
2. Everything is built and connected. A bad seed, a bad macaroon or an
   unparseable file stops it here.
3. The configuration is compared with the listings already in the database
   and the difference is published: missing listings created, changed terms
   republished (withdraw, then create), and listings no longer in the file
   withdrawn. A sale already under way is never abandoned by a withdrawal.
4. If that cannot be done yet — the Evrmore node still starting, say — it is
   tried again every minute while swaps are driven as normal. Sales in flight
   do not wait for listings.

A listing that ends by itself (sold out, expired) is **not** republished. The
file says what to publish on start, not what to keep republishing for ever.

### Stopping it

`Ctrl-C`, or `SIGTERM` from a service manager, finishes the pass in progress
and exits; the lock file is removed. Listings are left published on purpose:
the daemon is expected back, and withdrawing and republishing would look to
every watching buyer like a new seller.

**Stopping while something is in flight is what costs money.** `in_flight` in
the status file says whether anything is. A sale that is waiting for a claim
resumes when the daemon starts again; a held Lightning payment that times out
first is lost to the seller (the buyer gets their money back).

### systemd

```ini
[Unit]
Description=EvrLight headless seller (testnet)
After=network-online.target evrmored.service lnd.service

[Service]
User=evrlight
ExecStartPre=/usr/local/bin/evrlight-sellerd --config /etc/evrlight/sellerd.json --check
ExecStart=/usr/local/bin/evrlight-sellerd --config /etc/evrlight/sellerd.json
Restart=on-failure
RestartSec=30
# It needs its own data directory, the refunds directory and its secrets. Nothing else.
ProtectSystem=strict
ReadWritePaths=/var/lib/evrlight
ProtectHome=yes
PrivateTmp=yes
NoNewPrivileges=yes

[Install]
WantedBy=multi-user.target
```

`--check` as `ExecStartPre` means a machine whose nodes are not ready yet
fails fast and is retried, rather than coming up as a seller that cannot
sell.

## Refunds signed in advance

If a buyer never claims, the seller's asset sits in the contract until
something sends the refund. That is the one part of a swap where being away
costs the seller real time with their asset locked up.

With `refunds_dir` set, every sale that has a deposit gets a refund signed as
soon as the deposit exists, in one file per sale. **Those files are safe to
copy anywhere:**

- a refund can only pay an address of the seller's own wallet;
- the chain rejects it before its locktime, so it cannot be used early;
- if the buyer claims instead, it spends an output that no longer exists and
  every node rejects it.

What they do give away is that the sale happened: the asset, the amount, the
contract and the seller's address. And the fee is fixed when it is signed, so
a sharp rise in fees can leave one unrelayable; the file records what it paid.

A second machine can then watch them with no keys at all:

```json
{
  "network": "testnet",
  "evrmore": { "url": "http://127.0.0.1:18766", "user": "evrmore", "password": { "file": "/etc/evrlight/rpc-password" } },
  "refunds_dir": "/var/lib/evrlight/refunds",
  "interval_secs": 60
}
```

```sh
evrlight-sellerd --watch-config /etc/evrlight/watch.json            # until stopped
evrlight-sellerd --watch-config /etc/evrlight/watch.json --once --dry-run
```

It needs an Evrmore node and nothing else: no seed, no identity, no LND, no
wallet. For each file it checks the chain height and whether the contract is
still unspent, and sends the ones whose time has come. A file that disagrees
with itself — a transaction that does not parse, does not match the id in the
file, or does not spend the contract the file names — is refused and never
sent. Once a contract has been spent, by a claim or by any refund, the file is
removed.

Copy the files with anything (`scp`, `rsync`, a shared directory). Keep the
directory writable only by the operator: nothing in there can be turned into
a theft, but a directory anyone can write to is a directory anyone can fill.

**This covers the asset, not the payment.** Collecting a buyer's Lightning
payment needs the seller's own node and the preimage, and neither can be
signed in advance. The watcher is a safety net for the seller's asset, not a
substitute for being available.

## Soak testing (not yet done)

The thing this daemon is supposed to prove is that a seller can be left
alone. That has not been demonstrated: see
[`TEST_REPORT.md`](TEST_REPORT.md). The procedure is:

1. One listing, small quantities, on Evrmore testnet with an LND node on
   Bitcoin testnet4, `refunds_dir` set, `--check` clean.
2. Leave it for a week with no interaction at all. Buy from it from another
   machine at intervals, including: a normal purchase; a buyer who asks and
   never pays; a buyer who pays and never claims; a purchase while the
   Evrmore node is restarted; a purchase while every relay is unreachable.
3. Record each day: `--status` output, the log's warnings, the sale states,
   whether any listing ended by itself, and the Lightning capacity figures as
   sales consume inbound.
4. It passes if: every purchase either completed or refunded without a person
   touching anything; no sale needed attention for a reason that was not a
   deliberate test; the database survived every restart; and the refund files
   matched the open sales throughout.

Until that has been run, the honest claim about this daemon is that it works
in development and its parts are tested, not that a seller can rely on it.
