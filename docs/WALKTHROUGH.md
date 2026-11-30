# Walkthrough: a testnet sale, from both sides

This is the procedure for the public test networks (Evrmore testnet + Bitcoin
testnet Lightning).

> **Status of this procedure.** Every step below is exercised by automated
> tests on *local* networks with real Evrmore Core and real LND
> (`docs/TEST_REPORT.md`). The procedure has **not** been run by the authors
> on the public testnets with a phone wallet, because no funded testnet wallet
> or node was available. Treat the first run as a test, and expect to find
> rough edges. Nothing here involves real money.

There is a faster rehearsal that needs no faucets: the local setup in
[`TESTING.md`](TESTING.md) (regtest Evrmore + regtest Lightning), with the app
set to **Regtest**.

## What each side needs

| | Seller | Buyer |
|---|---|---|
| This application | yes | yes |
| Evrmore | **Evrmore Core** on testnet, with a wallet holding the asset and some EVR, started with the indexes below | Nothing to install. The app uses the public testnet RPC by default. Any Evrmore testnet **address** to receive at. |
| Lightning | An **LND** node with **inbound** capacity: your own on a Bitcoin test network, or the application's built-in node (testnet4 or signet) | A Lightning wallet on the **same Bitcoin test network as the seller's node**, able to pay a BOLT11 invoice and leave a payment pending. The application's built-in node can be that wallet |
| Must stay online | **Yes**, from listing until every sale has finished | Until the purchase completes (minutes) |

## Seller

### 1. Evrmore Core

Use Evrmore Core **v2.0.0test**, the testnet-only pre-release:
<https://github.com/EvrmoreOrg/Evrmore/releases/tag/v2.0.0test>. The mainnet
releases (v1.0.x, v1.1) do **not** work on testnet. Testnet has the "tolls"
upgrade active and its nodes reject anything speaking a protocol version below
70030; a v1.1 node connects, is refused, and stays at block 0 with no peers.
(In the node's `debug.log` this shows as an endless run of
`ProcessMessages(reject, …) FAILED`.) If you also run mainnet, keep v1.1 for
that and unpack the v2.0.0test zip somewhere separate rather than installing
over it.

This application was tested against both v2.0.0test and v1.1 in regtest mode.

Start it on testnet with RPC and indexes enabled. In `evrmore.conf`:

```ini
testnet=1
server=1
rpcuser=<choose>
rpcpassword=<choose a long random one>
rpcbind=127.0.0.1
rpcallowip=127.0.0.1
txindex=1
addressindex=1
assetindex=1
spentindex=1
```

Turning indexes on for an existing data directory needs one start with
`-reindex`. Keep `rpcbind`/`rpcallowip` on localhost: this RPC interface can
spend the wallet and must not be reachable from the network. The testnet RPC
port is 18819.

The wallet needs: the asset you want to sell (confirmed), and EVR for the
bundle handed to each buyer plus fees (a few EVR is plenty). If the wallet is
encrypted, unlock it in Evrmore Core while you are selling
(`walletpassphrase`); the app never asks for the passphrase. If it is locked
when a buyer pays, the sale waits for you to unlock it and is cancelled, with
the buyer refunded, if that takes too long.

Several separate confirmed outputs of the asset and of EVR let sales follow
each other without waiting for change to confirm.

#### Getting testnet EVR

No faucet or testnet pool was found. According to the Evrmore project's own
documentation, **testnet is mined with SHA-256 on a CPU by the node itself**
(the GPU algorithm and the GPU miners are for mainnet only). Once the node has
fully synced, in Evrmore Core's console (Help > Debug window > Console):

```
setgenerate true 1     start mining with one thread
getmininginfo          check it is running
getbalance             mined coins appear here once mature
setgenerate false      stop
```

A block pays about 2,778 EVR and becomes spendable after 100 further blocks.
Issuing an ordinary asset burns 500 EVR (`issue "NAME" quantity`), so a block
or two is enough. Testnet is shared and its total hash rate is tiny (about
230 kH/s when checked), so one CPU thread will find blocks quickly and will
also push the difficulty up for everyone else: mine what you need and stop.

This procedure comes from the project's documentation and the chain's
parameters. It was not run during development of this application.

The other route is to ask in the Evrmore community for some testnet EVR or
for a test asset to be sent to you. A buyer needs no EVR at all: the seller
bundles enough with each sale to pay the buyer's claim fee.

### 2. LND

Two ways. **2a** lets the application run the node; **2b** uses one you run.

#### 2a. The built-in node

1. **Settings → Lightning node → Use the built-in node**, choose **Testnet4**
   or **Signet**, then **Save settings**. Nothing is downloaded or started
   before you save. Signet is the smoother of the two: its blocks arrive
   steadily and its Lightning network is larger; testnet4 can keep you waiting
   hours for confirmations. Your buyer must be on the same one. Each network
   has its own node, wallet and channels, and you can switch between them.
2. **Download LND.** About 50 MB from the LND project's GitHub releases,
   installed only if it matches the checksum built into the application.
3. **Create wallet.** The node starts and you are shown 24 words. Write them
   down on paper, then **I have written them down**. You are not asked for a
   password: one is generated and kept in the OS credential store.
4. Wait for **State: Running**. The first sync took 40 to 80 seconds when
   measured.
5. **Add test coins** (step 4 on the screen). Send Bitcoin **testnet4** coins
   to the address shown, from a faucet or another testnet4 wallet. The balance
   updates by itself, but only once the transaction is in a block (usually 10
   to 20 minutes): the light client learns about incoming coins from blocks
   and does not see transactions that are still waiting. Until then the screen
   shows 0, even though a block explorer already lists the transaction.
6. **Get receiving capacity** (step 5 on the screen). **The node cannot be
   paid until it has a channel with receiving capacity**, and a buyer can only
   pay it if their wallet has a route to one of the node's channel peers. Two
   ways, which can be combined:
   - *Open a channel from this node.* Enter a peer as `pubkey@host:port` (or
     pick one from "nodes this node has heard of"; those are unvetted), a
     channel size, and how much of it to hand to the peer. What you hand over
     becomes your receiving capacity and belongs to the peer from then on.
     Confirm. The channel shows as "Opening" and becomes "Open" after a few
     confirmations.
   - *Have someone open a channel to this node.* Two nodes must be connected
     first. This node accepts connections only from this computer, so for a
     node elsewhere connect to it from here ("Their node", **Connect**), then
     give them this node's key and ask them to open a channel to it. A node
     on the same computer (a buyer's copy of this application, say) can
     instead connect to the "Address on this computer" shown on the screen.
     All of a channel opened to you is receiving capacity for you.

   The public testnet4 Lightning network is small. If you are playing both
   sides yourself, or testing with one other person, a channel directly
   between the buyer's node and this one is the surest route.

"Can receive now" must be at least the price of your largest sale. The **Sell**
screen warns when it is not.

The application cannot close a channel or send coins out of the node's wallet.
For those, use `lncli` from the same LND release (it is not installed by the
application) while the application is running:

```sh
# Windows; the folder is shown in Settings as "Data folder"
set NODE=--lnddir "%LOCALAPPDATA%\org.evrlight.desktop.testnet\lnd\testnet" --network=testnet4 --rpcserver=127.0.0.1:10019
lncli %NODE% closechannel --chan_point <txid:index>
lncli %NODE% sendcoins --addr <address> --sweepall
```

(If port 10019 was taken when the node first started, the port actually used
is in `evrlight-ports.json` in that folder.) `lncli` here uses the node's admin
credential, which can spend; the application's swap engine never has it.

Then continue at step 3, skipping the Lightning fields.

#### 2b. Your own node

An LND node on Bitcoin **testnet**, synced, with at least one channel that has
inbound capacity at least as large as your biggest sale. (v0.21.8 was used in
testing. Hold invoices require LND's `invoicesrpc`, included in release
builds.)

Bake a macaroon that can do only what the app needs:

```sh
lncli --network=testnet bakemacaroon invoices:read invoices:write info:read --save_to evrlight.macaroon
```

It can create, settle and cancel invoices and read node info. It cannot send
payments or touch on-chain funds. Do not use `admin.macaroon`. (With this
macaroon the app cannot read your inbound capacity and will say so; add
`offchain:read` if you want that check.)

Get the two values the app asks for:

```sh
# macaroon as hex
xxd -ps -u -c 1000 evrlight.macaroon
# PowerShell: [BitConverter]::ToString([IO.File]::ReadAllBytes("evrlight.macaroon")).Replace("-","")

# certificate text
cat ~/.lnd/tls.cert
```

The REST address is LND's `restlisten` (default `https://127.0.0.1:8080`). If
LND is on another machine, its certificate must include that machine's address
(`tlsextraip` / `tlsextradomain`) and you should reach it over a private
network or VPN, not the open internet.

### 3. Configure the app

**Settings →**

- *Network*: Testnet.
- *Evrmore node*: `http://127.0.0.1:18819`, your RPC user and password; turn
  on **This node has a wallet I want to sell from**.
- *Lightning node*: with your own node (2b), the REST address, the
  certificate text and the macaroon hex. With the built-in node (2a) there is
  nothing to enter.
- *Relays*: the default is the EvrLight reference relay. Add others if you
  like; buyers must use at least one of the same relays to see you.
- *Nostr identity*: **Create identity**. Optionally publish a name and
  description. This is public and permanent.
- *Backup*: **Reveal recovery seed**, write it down, confirm.

Save. The **Dashboard** should show the Evrmore node (with height and "address
index: yes"), the wallet's EVR balance, the Lightning node (alias, synced),
and at least one relay connected. The **Sell** screen lists anything still
missing.

### 4. List

**Sell → New listing**: choose the asset, minimum and maximum quantity per
purchase, and the price per unit in satoshis. Leave the EVR bundle at 1 EVR
for 1 sat unless you have a reason to change it (the buyer needs it to pay the
network fee for claiming). Choose how long the listing stays up.

**Check** shows your balances, the smallest and largest amount a buyer would
pay, and warnings (for example, not enough inbound Lightning capacity).
**Publish listing** posts it.

From here on, **leave the computer on and connected**. The listing is
refreshed every five minutes; buyers see it as stale after fifteen without a
refresh.

A listing is a kind of message only EvrLight software understands, so an
ordinary Nostr client shows nothing for it. If you want it noticed there too,
tick **Also announce this listing in a public note** before publishing. The
form shows the exact words first. The note is signed by your identity, posted
once, and cannot be bought from: it only tells people the listing exists. It
asks relays to drop it when the listing ends, which they may or may not do.

### 5. A sale happens

You do nothing. Under **Sales** you will see:

| Status | What is happening |
|---|---|
| Waiting for payment | A buyer asked; an invoice was sent. They have 5 minutes. |
| Payment held | The payment arrived at your node and is being held. The asset is being deposited. |
| Waiting for asset claim | The asset is locked in the contract for the buyer. |
| Collecting payment | The buyer claimed; the invoice is being settled. |
| Completed | You have been paid. The listing reopens for the next buyer once the wallet's change has confirmed. |

Or, if the buyer disappears: **Refund pending** after the deadline (about 110
minutes after their request) and **Refunded** once it confirms; the asset is
back in your wallet and the buyer's payment is released.

### 6. Stop selling

**Withdraw** each listing. Wait until every sale shows Completed, Refunded or
Cancelled before closing the app.

## Buyer

### 1. Configure the app

Nothing is required: the defaults (testnet, public RPC endpoint, reference
relay) are enough to browse and buy. In **Settings → Backup**, reveal and
write down the recovery seed before your first purchase.

You need an Evrmore testnet address to receive at (from Evrmore Core, or any
Evrmore testnet wallet), and a funded Bitcoin testnet Lightning wallet.

### 2. Find a listing

**Buy** shows listings from your relays. Filter by asset, price or seller.
Each shows whether it is open, taken, stale ("seller probably offline"),
expired or withdrawn, and how far the seller's identity can be believed
(signed by them, endorsed by them, or merely claimed). A signed listing proves
who published it; it does not prove they own the asset or are online.

If nothing is listed at a price you like, **Tell sellers what you would pay**
at the bottom of the same screen publishes a price suggestion: an asset, a
price per unit and a quantity. A listing's own screen has the same thing for
that listing's asset, with what others are currently suggesting for it. You
can ask for several assets at once, one suggestion each. It is a public note,
not an offer, and commits you to nothing. Sellers running this application see it under **Sell → What
buyers are asking for** and can start a listing from it; that listing is then
open to anyone. The suggestion is re-sent while the application runs and
lapses about 15 minutes after you press **Stop asking** or close it.

### 3. Request an invoice

Open the listing, enter the quantity and your Evrmore address, check the
total, and press **Request invoice**. Behind this the app creates a secret
only it knows and asks the seller for an invoice locked to that secret.

If the seller's computer is off, nothing comes back, and after two minutes the
purchase ends as "Not completed — nothing paid". No invoice was shown, so
nothing could have been paid.

### 4. Pay

Two ways.

*From the application's own Lightning node.* If this copy uses the built-in
node (Settings → Lightning node, set up as in the seller's section 2a) and it
has a channel with enough on your side, the purchase screen shows **Pay from
this application's Lightning node** under the invoice, with what the node can
send and the most that can go on routing fees. Press **Pay**, confirm, and the
panel changes to "Payment sent".

Set the channel up *before* asking for an invoice: an invoice is good for
about five minutes and a new channel takes longer than that. The listing
screen says so when the built-in node cannot pay the total shown, and links to
the channel steps. Once the invoice has arrived, the panel also says whether
the node knows a path to the seller's Lightning node (a channel straight to
it, a path through other nodes, or none). That is guidance only: a known path
can still fail, and a failed attempt costs nothing.

*From another wallet.* Scan the QR code (or copy the invoice) with a Lightning
wallet on the same Bitcoin test network as the seller's node.
Before showing it, the app has checked that the invoice is for exactly the
agreed amount, on the right network, and locked to your own secret.

Your wallet will show the payment as **pending**. That is correct: the seller
cannot collect it until you have claimed the asset.

### 5. Wait

| Status | What is happening |
|---|---|
| Waiting for payment | The app is watching the chain for the seller's deposit. |
| Payment held | The deposit was found and matches the agreed asset, quantity and EVR. Waiting for it to confirm (about a minute or two). |
| Claiming asset | The app sent the transaction that moves the asset to your address. This reveals your secret, which is what lets the seller collect. |
| Completed | The asset is at your address. Your wallet's payment shows as completed. |

**Keep the application running until it says Completed.** It is the app that
claims the asset.

If the seller never deposits, the purchase eventually shows **Expired**. Your
secret was never revealed, so the seller cannot collect.

- If you had not paid, nothing happened.
- If you paid and the seller's app is running but could not deliver, it
  cancels the invoice and your wallet shows the payment returned within
  moments.
- If you paid and the seller's computer went off, the payment stays pending
  until the hold times out. That can take many hours (up to about 60
  Bitcoin blocks), and your wallet may need to be opened for it to complete.

## Lightning wallet compatibility

The buyer's wallet needs to:

1. pay a standard BOLT11 invoice on the **same Bitcoin test network as the
   seller's node**. Testnet3 and testnet4 invoices both begin `lntb…`, so the
   invoice does not tell you which; the built-in node is on testnet4;
2. accept a final CLTV of 60 blocks;
3. tolerate a payment staying in flight without treating it as failed:
   normally a few minutes, in the worst case several hours. Mobile wallets
   that must be open to complete or fail a payment may need to be reopened.

| Wallet | Status |
|---|---|
| LND (`lncli payinvoice`, or the REST router) | Tested in this project, on regtest |
| Phoenix (testnet build) | Reported as working by the EvrLight project's release announcement. Not tested here. |
| Cash App | Named by the EvrLight project. It is a mainnet product; it cannot pay testnet invoices. Not applicable to this build. |
| Anything else | Untested. Custodial services may refuse or time out held payments. |

Practical limits of held payments: the buyer's funds are locked for the
duration; routing nodes along the path have capacity tied up too, and some may
fail long-held payments; a channel can be force-closed if a peer goes offline
with a payment in flight near its timeout.
