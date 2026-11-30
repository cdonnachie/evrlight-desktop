# Security

## Where this project stands

EvrLight Desktop is a **testnet preview**. It works only with Evrmore testnet
and Bitcoin test networks, and mainnet is not present in the code. It has
**not had an independent security review**; the code and its tests have the
same author. [`docs/LIMITATIONS.md`](docs/LIMITATIONS.md) lists
what is and is not verified, and [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md)
describes what the design relies on.

Test coins have no value, but security reports matter now: every problem
found on testnet is one that does not reach a version that handles real
money, and some problems affect the tester's own computer whatever the
network.

## What to report privately

Please report these privately rather than in a public issue:

- A way for either side of a swap to end up with both the asset and the
  payment, or for a third party to take or lock either.
- Anything that exposes a recovery seed, a Lightning wallet's seed, a
  private key, a macaroon or a node password: to the other party, a relay,
  the interface, a log or a file.
- Input from outside (an offer, a relay message, an invoice, a Lightning
  peer, a chain response) that makes the application run code, read or
  write files it should not, or crash in a way that strands a swap.
- A way to make the application sign, pay, open a channel or publish under
  the user's identity without the confirmation it is supposed to ask for.
- A way around the checks on what the application downloads and runs (the
  built-in Lightning node is fetched and verified against a pinned
  checksum), or a problem with the installers or their signatures.

## How to report

Use GitHub's private reporting: on this repository, **Security → Report a
vulnerability**. That reaches the maintainer without being public.

If that button is not there, open an ordinary issue saying only that you
have a security report and how to reach you. Do not put the details in it.

Useful in a report: the version, what you did, what happened, and what you
expected. A transaction ID or an event ID is often enough to show a problem.

**Never send your own recovery seed, Lightning seed words, private keys,
macaroons or passwords, in a report or anywhere else.** Nobody needs them to
investigate.

## What to expect

This is maintained by one person in spare time. Reports are read and
answered as soon as that allows, without a guaranteed time. There is no bug
bounty. If a report leads to a fix you will be credited in the release notes
unless you would rather not be.

Only the latest release is supported. Fixes go into the next one.

## Everything else

Ordinary bugs, including swaps that got stuck on testnet, belong in the
public issue tracker. [`docs/TESTERS.md`](docs/TESTERS.md) says what to
include.
