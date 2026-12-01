# Trying EvrLight Desktop (for testers)

Thank you for trying this. A few things first:

- It is a **testnet preview**. It only works with Evrmore testnet and Bitcoin
  test networks. Nothing in it has any value.
- It has not had an independent security review, and most of it has been
  exercised by one person on one computer. [`LIMITATIONS.md`](LIMITATIONS.md)
  lists what is and is not verified.
- Windows 10 or 11, 64-bit, is the only platform it has been run on.

## Installing

Download `EvrLight.Desktop_…_x64-setup.exe` from the release page and run it.
It installs for your user account and needs no administrator rights.

- If the release notes say the build is **signed**, the file's properties
  (Digital Signatures tab) show who signed it. Windows SmartScreen may still
  warn about a file it has not seen often; that is about how new the file
  is, not about whether the signature is good.
- If the notes say it is **unsigned**, Windows will warn that the publisher
  is unknown ("More info", then "Run anyway").
- Either way you can compare the file against `SHA256SUMS.txt`:
  `Get-FileHash EvrLight.Desktop_…_x64-setup.exe` in PowerShell.

The application needs Microsoft's WebView2, which Windows 11 and current
Windows 10 already have; the installer fetches it if not.

## What works with no setup

Start the application. Without configuring anything it connects to a public
Evrmore testnet endpoint and to the EvrLight relay, and **Buy** lists what is
for sale. That is enough to look around.

To actually buy you need two more things:

1. **An Evrmore testnet address** to receive the asset (from Evrmore Core on
   testnet, or any wallet that handles Evrmore testnet assets).
2. **A way to pay a Lightning invoice on the seller's Bitcoin test network.**
   Either a Lightning wallet of your own on that network, or the
   application's built-in node (Settings → Lightning node → Use the built-in
   node), which needs test coins and an open channel before it can pay.
   Set the channel up *before* you ask a seller for an invoice: an invoice
   lasts about five minutes and a channel takes longer than that to open.

[`WALKTHROUGH.md`](WALKTHROUGH.md) goes through a purchase step by step.

## Selling

Selling needs more: Evrmore Core running on testnet with the asset in its
wallet, a Lightning node that can receive (your own LND, or the built-in
one with a channel that has receiving capacity), and a Nostr identity
created in Settings. The Sell screen lists whatever is still missing.
[`WALKTHROUGH.md`](WALKTHROUGH.md) covers it.

A seller who would rather not keep a desktop open at all can run the headless
seller instead: [`SELLERD.md`](SELLERD.md). It has not been soak-tested, so
treat it as the newest part of this.

A seller's computer has to stay on and connected while a listing is open and
until every sale has finished. The window can be closed: the application
keeps running in the tray, its icon says what is in flight, and quitting is
done from there. While a swap is in flight it also asks Windows not to idle
into sleep. None of that survives the computer sleeping, shutting down or
losing its connection.

## Both sides on one computer

The application will not buy its own listings. To play buyer and seller
yourself, open a second, completely separate copy: **Settings → A second
copy on this computer**, type a name such as `buyer`, **Open this copy**.
It has its own settings, seed, identity, database and Lightning node, and
starts empty. The same name opens the same copy next time. (Adding
`--profile buyer` to a shortcut does the same thing.)

The procedure for joining the two copies' built-in Lightning nodes with a
channel is in [`TESTING.md`](TESTING.md), "Both sides on one computer".

## Back up before you put coins in

Even test coins are a nuisance to lose. Settings shows two different seeds
and marks each as written down separately:

- **The application's recovery seed** (Settings → Backup) protects purchases
  and sales that are in progress.
- **The built-in Lightning node's 24 words** (Settings → Lightning node)
  restore that wallet's on-chain coins. Channel funds also need the
  `channel.backup` file whose path is shown there.

[`RECOVERY.md`](RECOVERY.md) explains what each one can and cannot bring
back.

## Where your data is, and uninstalling

| What | Where |
|---|---|
| Settings and database | `%APPDATA%\org.evrlight.desktop.testnet` |
| Built-in Lightning node (its wallet and channels) | `%LOCALAPPDATA%\org.evrlight.desktop.testnet\lnd` |
| Seeds, Nostr identity key, passwords | Windows Credential Manager, entries containing "EvrLight Desktop (testnet)" |
| A second copy named `buyer` | The same places, with `.profile-buyer` on the folder names and `[profile buyer]` on the credential entries |

**Uninstalling asks whether to "Delete the application data". Leave that
unticked if the built-in Lightning node holds coins or has channels:** it
deletes the two folders above, which include that node's wallet and channel
state. It does not delete the credential entries, and it does not touch
second copies; remove those by hand if you want everything gone.

Installing a newer version over an older one is meant to keep all of this;
that has not been tried yet, so back up first.

## Reporting problems

For anything that looks like a security problem, follow
[`SECURITY.md`](../SECURITY.md) instead of opening a public issue.

For everything else, open an issue on the repository. The most useful reports say what you did,
what you expected, what happened, and include the text of the History panel
from the purchase or sale.

**Never post a recovery seed, a Lightning wallet's 24 words, a Nostr private
key (`nsec…`), a macaroon or a password.** Nobody needs them to help you.
