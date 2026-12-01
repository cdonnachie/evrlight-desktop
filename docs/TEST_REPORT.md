# Test report

What was actually run, on what, and what happened. Last full run: 2026-11-29,
Windows 11 Pro, Rust 1.93.1, Node 24.14.1. How to repeat each tier:
[`TESTING.md`](TESTING.md).

## Summary

| Tier | What it exercises | Result |
|---|---|---|
| 1. Rust unit and scenario tests (no network, no nodes) | 168 in `evrlight-core`, 21 in `src-tauri`, 19 in `evrlight-sellerd` | **208 passed, 0 failed** |
| 2. Frontend unit tests | formatting, labels, stepper and filter logic, built-in node status wording, channel form checks, payment wording, price-suggestion form and ordering, route wording, backup wording, wallet-transaction wording, channel estimate, which rows the Sell screen puts away, the buy link, what limits a sale | **101 passed, 0 failed** |
| 3. Reference implementation's own JavaScript vs. our output | 9 checks, plus decryption in the other direction | **9 of 9 passed; reverse decryption correct** |
| 4. Real Evrmore Core, regtest: **2.0.0test1** (what testnet runs; "tolls" active) and 1.1.0 | wallet, indexes, consensus, mempool | **7 passed, 0 failed** on 2.0.0test1; 6 of 6 on 1.1.0 before the seventh test existed |
| 5. Real LND 0.21.8 ×2 on Bitcoin Core 32.1, regtest; with tier 4's Evrmore 2.0.0test1 node and a local relay | hold invoices, payments, TLS, macaroons; complete swap; complete refund; a hold timing out | **7 passed, 0 failed** (the first six also passed on btcd 0.27.0) |
| 6. Public testnet, read-only | RPC endpoint and reference relay | **3 passed, 0 failed** |
| 7. The packaged desktop app (release build), run by hand | see below | **Worked as described below** |
| Built-in Lightning node, real LND 0.21.8 (see below) | verified download; lifecycle on regtest; funding, channels and a payment on regtest; light-client sync of Bitcoin testnet4 with live peer suggestions | **4 passed, 0 failed** |
| Built-in Lightning node through the application's own windows | set up by the project owner in a development build, on testnet4 | **Worked**, with the defects listed below |
| Purchase on the public test networks | one sale, both sides on one computer, 2026-11-29 (see below) | **Completed; verified on chain** |
| Purchase made from the reference buyer web page, not from this app | one sale, 2026-11-30 (see below) | **Completed; verified on chain** |
| Purchase between independent parties, or paid from a wallet other than LND | — | **Not run** |
| `evrlight-sellerd` unattended for a week (procedure in `SELLERD.md`) | — | **Not run** |
| A refund sent by the keyless watcher against a real chain | — | **Not run** |
| macOS, Linux | — | **Not run** |

`cargo clippy` over the workspace: no errors; about twenty style warnings left
as they are.

## Tier 1 — what the scenario tests establish

All run both real engines and real transaction building and signing; only the
networks are in-memory (and strict: signatures, both script branches, lock
times, asset conservation and minimum fees are enforced).

| Required case | Tests |
|---|---|
| Successful purchase and sale | `successful_purchase_and_sale`, `purchase_over_relays_from_listing_to_delivery` |
| Incorrect asset | `deposit_of_the_wrong_asset_is_not_claimed` |
| Incorrect amount | `deposit_of_the_wrong_quantity_is_not_claimed`, `deposit_with_the_wrong_evr_amount_is_not_claimed`, `buyer_refuses_invoices_that_do_not_match` (amount), `sale_is_stopped_when_the_payment_is_too_small_or_too_short_lived` |
| Incorrect payment hash | `buyer_refuses_invoices_that_do_not_match` (hash), `seller_declines_bad_requests_without_creating_an_invoice`, `a_reply_meant_for_one_purchase_cannot_be_applied_to_another` |
| Incorrect receiving address | `seller_declines_bad_requests…` (contract address), `buyer_validates_destination_quantity_and_network_up_front` |
| Wrong network | `buyer_refuses_invoices…` (network), `wrong_network_is_rejected`, `mainnet_is_refused`, `listing_preflight_catches_unsellable_setups` (mainnet Lightning node), `mainnet_cannot_be_loaded_from_a_settings_file` |
| Invoice expiry | `unpaid_invoice_is_cancelled_and_the_listing_reopens`, `rejects_expired_and_long_hold_invoices` |
| Refund paths | `unclaimed_deposit_is_refunded_and_only_then_is_the_invoice_cancelled`, `a_refund_cannot_be_broadcast_before_the_timelock`, `buyer_does_not_claim_when_the_deposit_arrives_too_late`, `refund_filler_avoids_a_hostile_preimage` |
| Restart during a swap | `swap_survives_a_restart_at_every_stage`, `seller_crash_between_signing_and_broadcasting_the_deposit`, `buyer_crash_between_signing_and_broadcasting_the_claim`, `restart_with_a_different_seed_is_reported_not_guessed_around` |
| Repeated events and retries | `duplicate_and_replayed_messages_are_harmless`, `replayed_and_stray_requests_do_nothing`, `a_second_buyer_cannot_take_an_offer_already_being_paid`, `unanswered_request_is_resent_then_given_up_safely`, `request_is_retried_when_the_relay_is_unreachable` |
| Failed or delayed broadcast | `slow_confirmations_do_not_break_anything`, `deposit_that_drops_out_of_the_mempool_is_resent_while_safe`, `deposit_that_can_no_longer_be_sent_safely_is_voided`, `swaps_resume_after_the_chain_and_node_were_unreachable` |
| Chain data that does not match the offer | the three `deposit_…_is_not_claimed` tests, `funding_with_wrong_terms_is_rejected`, `rejects_a_substituted_transaction`, `deposit_reorganised_away_before_the_claim_reveals_nothing` |
| Signing and script validation | `our_sighash_verifies_real_sweep_signatures`, `our_sighash_verifies_real_p2pkh_asset_signatures`, `builds_the_script_used_on_testnet`, `rejects_lookalike_scripts`, `sweep_refuses_wrong_key_or_secret`, `rejects_malformed_suffixes` |
| Races near the deadline | `late_claim_beats_the_refund_and_the_seller_still_gets_paid`, `buyer_is_told_plainly_if_the_seller_refund_wins_after_a_claim`, `seller_is_warned_if_the_held_payment_is_lost_after_depositing` |
| Nostr: signatures and invalid events | `real_offer_events_from_the_public_relay_verify_and_parse`, `tampered_real_event_fails_verification`, `forged_and_malformed_events_from_a_relay_are_dropped` |
| Nostr: wrong-network, malformed, expired, cancelled, duplicate listings | `junk_and_wrong_network_offers_never_reach_the_book`, `malformed_offers_are_rejected` (24 cases), `stale_expired_withdrawn_and_updated_offers`, `events_from_several_relays_are_delivered_once` |
| Nostr: relay disconnect and reconnection | `reconnects_and_resubscribes_after_a_relay_outage`, `listing_survives_a_relay_outage`, `publish_reports_refusals_and_unreachable_relays` |
| Nostr: seller unavailable after publishing | `buyer_finds_out_safely_when_the_seller_is_gone` |
| Nostr: listing updates and cancellation | `stale_expired_withdrawn_and_updated_offers`, `only_the_publisher_can_close_its_own_offer`, `listing_refresh_expiry_and_withdrawal` |
| Nostr: binding a request to the right offer and seller | `replies_from_anyone_but_the_publisher_are_ignored`, `messages_are_bound_to_sender_recipient_and_time`, `seller_identity_is_verified_through_the_endorsement` |
| Nostr: replay, duplication, reordering | `replayed_and_stray_requests_do_nothing`, `duplicate_and_replayed_messages_are_harmless`, `only_the_publisher_can_close_its_own_offer` (status before offer) |
| Nostr: price suggestions | `a_real_price_suggestion_from_the_public_relay_verifies_and_parses`, `our_suggestions_round_trip_and_keep_the_reference_content_shape`, `malformed_suggestions_are_rejected`, `price_suggestions_reach_sellers_stay_fresh_and_can_be_withdrawn`, `one_price_suggestion_per_asset_each_under_its_own_key`, `suggestions_from_strangers_are_checked_and_never_resurrected`, `a_price_suggestion_is_built_from_what_the_form_holds` |
| Privacy and secrets | `relays_see_ciphertext_and_no_secrets`, `nothing_in_the_database_is_a_secret`, `status_notes_carry_no_buyer_information` |
| Recovery without the app | `manual_claim_from_seed_and_database`, `manual_refund_from_seed_and_database` |

Fixtures taken from the real world: one funding/claim transaction pair from
Evrmore testnet (block 1,723,328 / 1,723,330) and a set of signed offer,
status and service-advertisement events from the reference relay, and the
one price suggestion found there on 2026-11-30.

## Tier 3 — reference JavaScript

Run against reference commits seller `13a170a`, buyer `c7188a5`.

```
PASS  reference verifyEvent() accepts our signed offer event
PASS  reference verifyEvent() rejects a tampered copy
PASS  reference buyer page accepts our offer content
PASS  reference buyer page rejects it for another network
PASS  reference buyer page drops a zero-fee offer (documented quirk D6)
PASS  reference price formula equals ours  (2333 vs 2333)
PASS  reference decrypt() reads our encrypted acceptance
PASS  reference getSwapAddress() equals the address we derived
PASS  reference generateHtlc() equals the script we built
9/9 checks passed
```

and the Rust side decrypted a message produced by the reference `encrypt()`.

These run individual functions extracted from the reference files. They are
not a run of the reference *programs*.

## Tier 4 — real Evrmore Core (regtest)

| Test | Establishes |
|---|---|
| `regtest_wallet_and_chain_adapters` | Balances, asset listing (ownership tokens excluded), UTXO enumeration, asset metadata, fee fallback, not-found handling |
| `regtest_successful_sale_on_a_real_node` | A deposit built here and **signed by Evrmore Core's wallet** is accepted by the node; found by the buyer via the address index; the claim is accepted; the seller finds it in the mempool via the spent index and extracts the secret; the asset balance moves |
| `regtest_refund_after_timeout_on_a_real_node` | The node **rejects a refund before the timelock** and accepts it after; the asset returns |
| `regtest_wrong_secret_cannot_claim` | The node rejects a claim with an altered secret |
| `regtest_node_is_refused_when_the_app_expects_testnet` | The network guard, for chain and wallet calls |
| `regtest_manual_recovery_transactions_are_valid` | Transactions from the hand-recovery functions are accepted |
| `regtest_tolled_asset_is_refused` | On Evrmore 2.0, an asset issued with a toll is recognised from the node's data and refused at listing time |

Lightning and messaging are simulated in this tier.

**What running against Evrmore 2.0 found.** The first run of this tier on
v2.0.0test1 failed five of six tests. Evrmore 2.0 writes a version marker into
the script of a newly issued asset, which this application's script parser did
not understand, so an asset that had been issued but never yet transferred was
invisible to the seller's wallet view and could not be listed. (Ordinary
transfer outputs are unchanged, which is why the fixtures taken from testnet,
and everything on v1.1, passed.) The parser now handles the marker, with a
unit test built from a real v2 script. This matters because Evrmore *testnet*
only accepts v2.0.0test nodes: the mainnet releases are refused by its peers,
something the first version of the walkthrough got wrong.

## Tier 5 — real LND, and everything together

| Test | Establishes |
|---|---|
| `lnd_hold_invoice_is_held_then_settled_with_the_preimage` | The exact lifecycle the protocol needs, on a real node with a real payment over a real channel. Also: this app's invoice checks accept a genuine LND invoice |
| `lnd_cancelling_a_held_invoice_returns_the_payment` | The payer's payment fails back on cancel; a cancelled invoice cannot be paid |
| `lnd_connection_is_pinned_and_least_privilege` | Wrong certificate refused; self-signed certificate not accepted through public CAs; the recommended macaroon cannot read balances, create addresses or send payments |
| `full_swap_with_real_lnd_real_evrmore_node_and_a_relay` | Listing → relay → discovery → request → invoice → **real Lightning payment held** → deposit by Evrmore Core → claim → settle. The payer's proof of payment equals the secret revealed on Evrmore |
| `full_refund_with_real_lnd_and_real_evrmore_node` | Buyer pays and disappears: asset refunded after the deadline, invoice cancelled only after the refund confirms, payer's payment fails back |
| `unpaid_invoice_on_real_lnd_is_cancelled_and_cannot_be_paid_late` | No deposit without payment |
| `held_payment_times_out_on_the_bitcoin_clock` | With the asset deposited, Bitcoin blocks are mined until LND lets go of the held payment: it does so when **18 blocks remain**. The payer is refunded, the seller's app raises its warning, and the asset is reclaimed at the deadline |

Two things these runs taught, both of which changed the code:

1. **The seller's safety margin was wrong.** It assumed LND fails a held
   payment back 12 blocks before its timeout. The timeout test, run once
   Bitcoin Core was available to mine blocks from the test, showed LND 0.21.8
   doing so at 18. The reserve is now 20 blocks and the hold requested on
   invoices was raised from 40 to 60 blocks so that an ordinary sale still
   passes the deposit check with about 20 blocks of slack. Before the fix, a
   seller could have deposited an asset believing the payment would outlast
   the contract by an hour longer than it would. `ARCHITECTURE.md` §6 has the
   arithmetic.
2. LND 0.21 no longer has the old synchronous payment endpoint, and reports
   errors in two different shapes depending on the endpoint. The adapter's
   error handling was corrected. (The application itself never sends
   payments; only the test harness does.)

Not covered here: multi-hop routing, private channels, and any LND version
other than 0.21.8.

## Tier 6 — public testnet, read-only

| Test | Establishes |
|---|---|
| `live_public_rpc_can_follow_a_real_historical_swap` | Through `evr-rpc-testnet.evrmorecoin.org`: the chain guard passes, the address index finds a real deposit from its contract address, the deposit passes verification, the spent index finds the claim, and the secret is extracted |
| `live_public_rpc_is_refused_under_the_wrong_network_setting` | The guard refuses that endpoint when the app is set to regtest |
| `live_reference_relay_events_verify_and_parse` | TLS connection to `nostr4evr.evrmorecoin.org`; in the run whose output was kept: 38 events received, 0 rejected, 4 offers and 15 status notes parsed, none unparsed |

Nothing was published or broadcast to any public network during development.

## Tier 7 — the packaged application, by hand

Release build (`npm run tauri build -- --no-bundle`), started normally, and
inspected and driven through the webview's debugging interface:

- **First run, default settings.** Window opened; production content security
  policy in force; no console errors or policy violations on load or reload.
  The Dashboard showed the public testnet node as working (block 1,728,736,
  address index available) and the reference relay as connected. The seed was
  created in Windows Credential Manager. The Buy screen was empty, correctly:
  the only offers on the relay were more than an hour old.
- **Command allow-list.** Calls from the webview to commands outside the list
  (`plugin:app|version`, `plugin:window|set_title`, a made-up `read_file`)
  were refused with "not allowed by ACL".
- **As a seller on the local networks** (this run predates the margin fix
  above and used the btcd-backed test bed). Through the app's own commands:
  settings saved for regtest (the reply contains no secrets), identity
  created, status all green (Evrmore Core wallet balance, LND node synced,
  relay connected, no sell blockers), wallet assets listed, listing
  pre-checked and published.
- **A sale made by the app.** A separate headless buyer
  (`headless_buyer_buys_from_a_running_desktop_app`) found the app's listing
  on a local relay (shown as *endorsed* by the seller identity), requested
  1 EVRLTEST, received a 302 sat invoice from the app, paid it from the second
  LND node, and claimed the asset. The app deposited, saw the claim, and
  settled: **passed in 14 s**. The app's Sell screen then showed the listing
  with one sale and the sale as Completed, and the wallet balance one unit
  lower.
- **Logs.** The app's log for that session contained state changes and
  transaction ids and no seed, macaroon or password.
- **Backup.** "Back up database" wrote a copy to the backups folder.

Afterwards the test listing was withdrawn and everything this run had created
on the machine (app data folder, four credential-store entries) was removed,
so the application's next start is a genuine first run.

**Not exercised in the packaged app:** the buyer flow through the real
interface (the purchase screen with its QR code was only seen with demo data
in a browser, and the buyer engine only driven headlessly); the Settings forms
by hand (settings were saved through the same commands the forms call, not by
typing into them); every screen at every window size; the installer bundles.

## Frontend

`npm run build`: TypeScript reports no errors; the production bundle is one
script and one stylesheet with no inline script. `npm test`: 96 passed. The
interface was reviewed screen by screen in a browser against a labelled demo
backend that exists only in development builds, in light and dark themes at
two window sizes.

## The built-in Lightning node

Run on 2026-11-29 on Windows 11 with LND v0.21.8-beta. After the last change
to this code every tier above was run again: tier 1 150 of 150, tier 4 7 of 7,
tier 5 8 of 8 (the eighth being the built-in node's money test below).

| Test | What happened |
|---|---|
| `downloads_and_verifies_the_pinned_release` | The Windows archive was fetched from GitHub, matched both pins, and one file was installed. A second call downloaded nothing. |
| `managed_node_lifecycle_with_real_lnd` (regtest Bitcoin Core 32.1) | Passed, 19 s: wallet created through LND's own interface; restricted macaroon baked and usable for hold invoices, unable to read balances; stop; restart on the same ports with unattended unlock and the earlier invoice still present; adoption of a running node by a second handle, and shutdown through it. |
| `managed_node_reaches_testnet4_with_the_light_client` (public testnet4 peers) | Passed twice: from an empty folder to `synced_to_chain` in **42.5 s** (height 163,993) and **77.5 s** (height 164,003), including wallet creation. LND reported network `testnet4`; a hold invoice from it passed the buyer-side invoice checks for testnet. The wallet view gave a `tb1q…` address and a zero balance. Within three minutes the node suggested eight nodes with public addresses (first: `testnet4.coinbin.org`, 11 channels), and an outbound connection to one of them succeeded. A channel was refused for lack of coins. **No coins were received, no channel was opened and no payment was made on testnet4.** |
| `built_in_node_is_funded_gets_channels_and_is_paid` (regtest Bitcoin Core 32.1, with the tier 5 "buyer" LND as the peer) | Passed, 6 s. 0.01 BTC sent to the funding address showed as unconfirmed, then confirmed. A 300,000-sat channel handing 100,000 to the peer cost the wallet 300,000 plus under 2,000 in fees; once open it reported 193,530 sendable and 97,000 receivable. A 50,000-sat hold invoice was paid through it and settled using only the swap engine's credential, on the payer's second attempt (the first, in the same second the channel activated, found no route). The engine's credential read receiving capacity (100,000) and was refused addresses, on-chain balance, peers and channel opening. A 200,000-sat channel opened by the peer appeared with 194,530 receivable. |
| Captured testnet4 graph (unit test fixture) | The public testnet4 Lightning graph as a fresh node saw it on 2026-11-29: 25 nodes, 31 channels. From it the ranking picks `testnet4.coinbin.org` first and offers nothing with a loopback, private, carrier-NAT or onion-only address. |
| Unit tests | Archive tampering, a wrong program inside a right archive, and a modified installed program are each refused; every listener is on localhost and there is no inbound peer port; the engine's permission list contains nothing that can spend; nothing is started or stored before the mode is selected and a wallet exists; settings files written before this feature still load as "own node". |
| Settings screens | Driven in a browser against the clearly labelled demo backend: choose, save, download, create wallet, seed display with numbered words, catching up, running, funding address with QR code, node suggestions, the channel form's refusals, the confirmation question with both amounts, a channel going from opening to open, and connecting to a peer. **Not** driven by the author in the packaged application. (The project owner set up a built-in node in a development build on the same day; it was running on testnet4 when checked.) |

**Observed on testnet4, not an automated test.** On 2026-11-29 the project
owner, using a development build, funded a built-in node (two deposits,
550,000 sats, which the node showed only after their first confirmation, as
expected of the light client) and opened a channel from the application. One
peer refused (its minimum channel was 5,000,000 sats; nothing was spent, and
that refusal is now put in plain words). A second accepted: funding
transaction `6ea0ec23b57aeb728fd6a10b743dbb0bc9e6eccdbca633e6aabe30cd0db54e57`,
a 500,000-sat channel output, paying exactly 5.0 sat/vB while the network's
recommended rate was 1. It confirmed in block 164,029.

The same day the owner published a listing for a testnet asset
(`EVRLIGHT_TEST`, 1 to 10 units at 1,000 sats) from the same build. Read back
from the reference relay `wss://nostr4evr.evrmorecoin.org` 75 seconds later:
the offer event (kind 10042) was there under its per-listing key with the
terms as entered and an expiry tag, together with the seller identity's
endorsement of that key (kind 30078). This is the first time the application
published to a public relay. Nobody has taken the listing yet.

Separately, a macaroon that lost its last byte in copying (which LND reports
as `unmarshal v2: field data extends past end of buffer`) is now refused when
it is saved, with a plain explanation, and LND's own wording for unreadable
macaroons is translated. Real macaroons from LND 0.21.8 (restricted and
admin) were checked to have the structure the test relies on.

## Signet, local connections and paying from the built-in node

Added 2026-11-30, after the purchase described in the next section. Every
tier above was run again afterwards (tier 1 158 of 158, tier 4 7 of 7, tier 5
8 of 8, the testnet4 live test, the regtest lifecycle test).

| Test | What happened |
|---|---|
| `managed_node_reaches_signet_and_learns_the_lightning_network` (public signet peers) | Passed: from an empty folder to synced at height 333,082 in **105 s** (an earlier hand-run probe took 25 s). LND reported network `signet`; its invoice began `lntbs` and passed the buyer-side checks for testnet. Supervision connected the node to all four gossip seeds, and within a minute it suggested eight peers. No coins, channels or payments on signet. |
| `built_in_node_is_funded_gets_channels_and_is_paid`, extended (regtest) | Passed, 15 s. New in it: another node connected *to* the built-in node on its `127.0.0.1` peer port. The built-in node paid a 7,000-sat invoice (settled; a second attempt refused as already paid), paid a 20,000-sat hold invoice two hops away (in flight until the receiver settled it, then succeeded), and paid a 15,000-sat hold invoice the receiver cancelled (reported failed with the reason; the money came back). Its channels afterwards were down by 27,000 sats plus under 400 in fees. |
| `managed_node_lifecycle_with_real_lnd`, extended | The setup view reports the Bitcoin network and a local address; a node's own invoice is refused ("a node cannot pay its own invoice"). |
| Unit tests | Each Bitcoin network has its own folder and credential names, with testnet4 keeping its old ones; signet invoices are accepted for testnet and nothing is accepted from mainnet; the peer listener is bound to localhost; payment records, the payment stream and LND's refusals are read and explained; the gossip seeds parse and are public addresses. |
| Screens (browser, demo data) | Choosing signet, the notice shown before switching networks, the network named in each step, the local address, the pay panel with its confirmation and "Payment sent". **Not** yet used in the real application. |

Not done: any coins, channel or payment on signet; two copies of the
application joined by a channel directly between their built-in nodes. (A
purchase paid with the **Pay** button in the real application was made later
the same day, through a public node rather than a direct channel; see "A
defect found in use" below.)

## Price suggestions

Added 2026-11-30. Tier 1 (164 of 164) and tier 2 (82 of 82) were run again
afterwards; the tiers that need nodes were not, because nothing they exercise
changed (no engine, chain, wallet or Lightning code was touched).

| Test | What happened |
|---|---|
| Read-only query of the public relay for kinds 10044 and 10045 | One event, published by the reference page seven weeks earlier. It is now a fixture: it verifies, parses, and is correctly treated as far too old to show. |
| Two instances over two local relays | A suggestion published by one appeared in the other's list with the right price; replacing it within the same second worked; it vanished from both lists after 15 minutes without a refresh and came back when re-sent; withdrawing it removed it at once and stopped the re-sending. |
| Events fed in directly | An older suggestion arriving after its own withdrawal did not bring it back; malformed, wrong-network and mis-kinded events were dropped and counted; 520 keys could not grow the list past 500; no offer, sale or message resulted from any of it. |
| Content shape | Byte-for-byte the reference page's four fields, in its order, with integers written without a decimal point, and its blank form for a withdrawal. |
| Screens (browser, demo data) | Publishing, the "you are asking for" note, replacing and stopping on the Buy screen; the list on the Sell screen with the user's own entry marked; "List at this price" filling the listing form and nothing more. |

Later the same day the project owner published one from the real application
(1 `EVRLIGHT_TEST` at 900 sats). A separate read-only query of the reference
relay returned it two minutes later: kind 10044, the four reference fields
(`exchange_rate` 111111.11111111112, which is 900 sats a unit), and the
`client` and `network` tags.

Not done: reading that suggestion on the Sell screen of a second copy;
replacing or withdrawing one on a public relay; a second, independent program
reading one of these (none is known to exist).

Changed later the same day from one suggestion per installation to one per
asset (tier 1 then 167 of 167, tier 2 92 of 92). Tested over a local relay:
two assets asked for at once under different keys; changing or stopping one
left the other as it was; an eleventh asset was refused while changes to the
existing ten were not; a suggestion stored by the earlier build was carried
over. In the browser with demo data: two suggestions on the Buy screen, one
replaced; a listing's own panel showing that asset's suggestions, publishing
and stopping one without touching the other. The suggestion published to the
public relay earlier that day was under the earlier, single key; nothing has
been published there with the per-asset keys.

Also seen on 2026-11-30, by the project owner: the reference buyer page
listing this application's `EVRLIGHT_TEST` offer with the right rate and
quantity range. That is the first time other software has displayed one of
its listings.

### A purchase made from the reference buyer page (2026-11-30)

The page was opened at its published address with `network=testnet`,
`coin=EVRLIGHT_TEST`, the seller's identity as `seller_keys` and
`buyer_privkey=random`, which left it showing one listing: this
application's, marked "Untaken". Quantity 1 and a delivery address were
entered there. The page asked for 1,002 sats — 1,000 for the asset, about 1
EVR towards the buyer's own claim fee, 1 sat of seller fee — and displayed
the secret it had generated.

This application's seller then issued the hold invoice for 1,002 sats, whose
payment hash matched that secret. The invoice was paid from a separate LND
node (routing fee 1 msat), the seller funded the contract, and the page
claimed it:

| Step | Value |
|---|---|
| Contract address | `2N3UDRc228vb7sbt8WezcST9WLrqHVJHzDK` |
| Deposit, funded by this application | `35cf9d395d7e2f64edf4b2be10d943b00963f4ce4bde387ac26667f457e1b027` |
| Claim, built and broadcast by the page | `7fa34a63ab7b09dd96fe5fb17a16ef705a5eca151c57d3791d42e44a920541c2` |
| Preimage revealed by the settled invoice | `8bcdae42514dc291c6bf48158ddc2dd1c6df5d7955e708fdb96528d4529431a8` |

Both transactions confirmed. 1 EVRLIGHT_TEST and 0.9825 EVR arrived at the
delivery address, 998 units of change went back to the seller, and the
listing carried on being offered. The settled invoice revealed the same
preimage the page had shown before payment, so both legs agree.

Three things this does not show. The buyer's side was driven by browser
automation rather than a person with a phone, and both sides were one person
on one computer. And the deployed copy of that page is older than its
repository: the repository has a guard against broadcasting the claim within
five blocks of the timelock, which the deployed copy does not.

## Defects found after the first sale of a one-of-one asset

Found 2026-11-30 by the project owner, an hour after selling the only unit
of a unique asset (tier 1 then 176 of 176, tier 2 94 of 94).

| What was seen | Cause | Now |
|---|---|---|
| The listing still read "Active" with "waiting for the asset to become spendable" | The application waited for stock indefinitely and had no notion of a listing being finished by its sales | A listing that has sold something, holds less than its smallest lot and has no sale under way ends as **Sold out**. One that has never sold anything keeps waiting; one whose sale could still be refunded is not ended. It is not reopened if stock arrives later |
| The sold offer showed as merely "Stale" in a copy started after the sale, and so could be asked for again (to no answer) | The status kind is replaceable: on the relay "offer_taken" had been replaced by the later "buyer_invoice_settled", which the application ignored | Every status note is read. Settled or delivered shows as **Sold**; any other note newer than the offer shows as Taken |
| The announcement note stayed up | The deletion request was sent once, as the application was starting and before a relay was connected, and never again | A finished listing keeps asking until a relay accepts the request, and records that it did |
| Two unpaid purchases appeared above a completed one in Activity, as if they came after it | The list shows and sorts by "last change", which a retry after a connection problem also updates | A "Started" column was added and the heading says what "last change" means |

Tests: `a_listing_ends_as_sold_out_when_the_last_of_the_asset_is_sold` (a
one-of-one sold over a relay: not ended while the sale could be refunded,
ended after it, the note retracted, never offered again, a late arrival sees
"Sold"; a listing with stock left reopens; one that never sold keeps
waiting), `whichever_status_note_survives_on_the_relay_still_closes_the_offer`,
`listing_ends_as_sold_out_instead_of_offering_what_it_cannot_deliver`
(previously asserted the old waiting behaviour), and the announcement test
now withdraws with both relays down and checks that exactly one deletion
request is published after they return.

A fifth, the same hour: the "Age" of a price suggestion made hours earlier
kept reading a few seconds, because it was the time of the last five-minute
re-send. The suggestion now carries when it was first made
(`a_suggestion_says_since_when_it_has_stood_within_limits`, and the relay
test checks that a re-send and a repeat keep that time while a changed price
resets it), and the list shows "asking for" and "refreshed" separately. A
suggestion stored before this change has no such time and counts from the
next start of the application. Not looked at on screen.

The Sell screen now leaves out withdrawn and expired listings and cancelled
sales unless asked (tier 2 then 96 of 96). Seen in the browser with demo
data: two listings and one sale hidden with a count beside each switch, a
sale still being cancelled and one needing attention left in view, and the
new Started column in Activity.

On the public relay, read-only, after the owner's copy restarted with the
fix: a deletion request from the seller identity naming the sold asset's
note was present, and that note was gone. The reference relay therefore
does honour deletion requests; the note for a listing still on sale was
untouched. The Activity screen was not looked at.

## A defect found in use: "can send" was overstated

Found 2026-11-30 by the project owner. A buyer's copy said its built-in node
could send 4,673 sats, enough for a 1,002-sat purchase; the invoice arrived
and the pay panel then said no path to the seller was known.

Both statements were wrong. Asked directly (read-only, with the owner's own
`lncli`), the node answered `insufficient local balance` for 1,002 sats, and
a search over amounts showed it would route **143 sats** and refused 144.
The channel was 20,000 sats, opened by that node with 10,000 handed to the
peer, and had already sent 1,502.

- **Cause 1.** The application reported balance minus reserve. LND makes
  the side that opened a channel keep back, in addition, the channel's two
  anchor outputs and twice the commitment fee with two more payments in
  flight: about 8,000 sats at LND's usual rate, whatever the channel's size.
- **Cause 2.** The route check reported LND's "insufficient local balance"
  as "no path known". They are now reported separately.

| Test | What happened |
|---|---|
| `what_a_channel_can_send_is_what_lnd_will_actually_route` | The owner's channel as LND listed it is a fixture: the application now computes 143. So is a channel a peer had just opened on regtest, where LND's own fee figures are smaller than the limit it enforces: 189,999 computed, 190,000 measured. |
| `built_in_node_is_funded_gets_channels_and_is_paid`, extended (regtest, real LND) | For the channel the node opened: the amount shown as sendable (238,999) was routable and five sats more was refused as insufficient balance. For a channel the peer opened: a search over what the *peer's* LND would route found 190,000 against 189,999 shown as receivable. Passed twice. |
| The same test, once before those two runs | **Failed** at an earlier, unchanged step (opening the first channel returned an error). The error text was not captured and it did not recur, so it is unexplained. |
| An earlier version of the fix, same day | **Wrong, and caught by the regtest test:** it used the fee and weight LND reports for the current commitment transaction and showed 192,049 receivable where the peer would send 190,000. The reported figures shrink while one side has no output; LND's limit does not. |
| Screens | Not looked at. The channel form now estimates what the opener will be able to spend before opening, and warns under 5,000 sats. |

**A third measurement, and the first routed payment on a public network.**
To refill the buyer's channel, 10,000 sats were paid from the seller's
built-in node to an invoice made on the buyer's built-in node, with `lncli`
against both (the application has no screen for either step), at the owner's
request. The payment went seller → testnet4.coinbin.org → buyer, succeeded,
and cost 10 millisatoshis. Afterwards the buyer's LND would route 10,143
sats and refused 10,144, which is again the formula to the satoshi
(20,000 − 1,502 on the peer's side − 660 − 354 − 7,340 − 1). This is the
first payment between two built-in nodes through somebody else's node; it
was not a purchase.

**Then a purchase, the same afternoon.** With the channel refilled, the
owner bought `EVRLIGHT_DEMO#EvrLight` (a unique asset, the first of that
kind sold) for 1,002 sats from the buyer copy, the seller being the main
copy on the same computer. From the buyer's log and the chain:

- invoice received and verified 16:50:20 UTC; the seller's deposit found
  17 seconds later, `c1e8b59c9a5b31dfb536bb64e4b93a1853618c649ad7ab9b57a49e32d5e38476`
  (block 1,730,261): 1 EVR and 1 `EVRLIGHT_DEMO#EvrLight` to the contract
  address;
- claimed 13 seconds after that, `dc3e6ec4daf6ca1824a293a3db85dbde618d55ac373c11786249ec0d4285c403`
  (block 1,730,262), spending both contract outputs to the buyer's address
  and revealing a secret whose SHA-256, `ed9c8826…48ed3d74`, is the hash in
  the contract script.

Both transactions were read back from the public Evrmore endpoint. The
owner paid with the **Pay** button in the buyer copy (its first use in the
real application), and the seller copy's sale screen went through "Payment
is held by your Lightning node", "Asset deposited", "The buyer claimed the
asset… Collecting the Lightning payment" and "Completed. Sold 1
EVRLIGHT_DEMO#EvrLight for 1002 sats", all within the same minute. Neither
Lightning node was read for this report. The buyer's only usable channel
led to the public node testnet4.coinbin.org, so the payment must have
crossed it; that part is inference. Two earlier attempts the same hour got
as far as an invoice and were not paid.

Still approximate: while payments are in flight, and for channels that are
not anchor channels (the formula was only checked against the anchor
channels LND opens by default). The seller-side "receiving capacity" on the
Dashboard and in the listing check comes from a different LND call and is
still simply the peers' balances.

## Packaging for testers

Added 2026-11-30 (tier 1 then 173 of 173, tier 2 92 of 92).

| Test | What happened |
|---|---|
| `npm run tauri build` (Windows 11) | Both bundles were produced, unsigned: `EvrLight Desktop_0.1.0_x64-setup.exe` (5.8 MB) and `EvrLight Desktop_0.1.0_x64_en-US.msi` (10.1 MB). |
| The release program, started as `--profile installcheck` | Its own window title, database and seed entry, separate from the two development copies running at the time. Read through the webview's local debugging port: the Dashboard rendered from the embedded interface, the public Evrmore endpoint answered (height 1,730,220), the relay connected, three listings loaded, and a command outside the allow-list was refused ("not allowed by ACL"). |
| Opening a second copy from the first (`open_profile`) | Started a third process with `--profile installcheck2` and its own window. A malformed name and the copy's own name were refused. Both throwaway copies, their folders and their two credential entries were removed afterwards. |
| `a_profile_can_be_named_on_the_command_line` | `--profile x` and `--profile=x`; asked for but unnamed or badly named is an error, not the main copy. |
| `tools\release.ps1 -Unsigned -AllowDirty -SkipTests` under Windows PowerShell 5.1 | Built both installers, reported all three files as not signed, wrote `SHA256SUMS.txt`, uploaded nothing. |
| The generated installer script, read | It looks for a running copy by the *installed* program file, so it does not close a development copy; its uninstaller deletes the data folders only if asked to. |

Not done: running either installer (an attempt to install the setup program
silently for this check was not permitted, and was not retried another way);
any signed build; the signature check and upload paths of the release
script; anything on macOS or Linux.

Both GitHub workflows have since run on the pushed repository. The test
workflow passed on a clean Windows runner. The tag workflow ran for
`v0.1.0`: its tag-and-version check and both test suites passed, and its
last step found a release already made by hand for that tag and left it
alone. After that release and tag were removed and the tag made again with
git, the workflow created the draft pre-release itself, with the notes
template.

**The first signed build (0.1.0), by the project owner.** Two faults in
`tools\release.ps1` showed up and are corrected:

- It ran `npm ci` while the development server was running. The install
  failed part way and left `node_modules` nearly empty. The script now
  refuses to start while the development port is in use (checked by
  occupying the port: it stopped before building anything).
- After a build in which every signing step succeeded, it stopped before
  uploading because the loose `target\release\evrlight-desktop.exe` was
  unsigned. That file always is: Tauri signs a copy for each installer and
  restores the original. The script now checks the installers and, with
  7-Zip, the program inside each.

What was then checked on that build, by unpacking both installers: the two
installers, the uninstaller, the five installer helper libraries and the
program inside each installer all carry a valid, timestamped signature from
the same certificate. The installers and a checksum file were attached to
the draft by hand, downloaded again, and matched. The corrected script was
run in its check-only form (`-SkipBuild`) against the same files and
reported all four signatures valid. Neither installer has been run.

## Announcing a listing in an ordinary note

Added 2026-11-30 (tier 1 then 172 of 172, tier 2 92 of 92).

| Test | What happened |
|---|---|
| `a_listing_announcement_is_a_plain_note_that_says_what_it_is` | The words for one and several quantities, fractions and sub-satoshi prices; the testnet warning and "cannot be bought from"; the expiry tag present or absent with the listing's; no reply, mention or reference tags; built twice it is the same event; it does not parse as an offer or a suggestion. |
| `a_listing_is_announced_in_a_plain_note_only_when_asked_and_only_once` (two local relays, real engines) | A listing created without the option produced no note and no deletion. One created with it produced exactly one kind-1 event, signed by the seller identity and not the listing key, on both relays; three refresh cycles later there was still one; the buyer's application ignored it and still read the listing; withdrawing the listing produced a deletion request naming the note. |
| Screens (browser, demo data) | The option is off by default; ticking it shows the exact words once the form is filled in; after publishing, the listing row says it was announced. |

Later the same day the project owner announced two listings from the real
application. A read-only query of the reference relay found both notes, signed
by the seller identity, with the expected words and expiry tags. A public web
viewer (njump.me), given one note's id and the relay, fetched and displayed
it. The nostr.com web client, connected to the same relay, showed both notes
under the owner's profile, with name and picture, and one of them in its
"Global" feed between other people's notes. (That feed was empty when first
looked at; it had not finished loading.)

Not done: whether the reference relay honours the expiry tag or the deletion
request; a note reaching anyone who does not read the reference relay (the
application publishes only to the relays in its own settings).

## The Nostr identity: key export and profile editing

Added 2026-11-30 (tier 1 then 170 of 170, tier 2 92 of 92).

| Test | What happened |
|---|---|
| `the_exported_key_is_the_same_identity_and_not_the_public_one` | The `nsec1…` form shown to the user imports back as the same identity. A public key read as a private key is a different identity, which is what a website did when the project owner pasted the hex public key into its sign-in box. |
| `editing_a_profile_keeps_what_other_software_put_there`, `the_identity_profile_is_loaded_and_edited_without_losing_other_fields` | A profile given a picture, NIP-05 name, website and Lightning address elsewhere was loaded by the application over a relay; publishing a new name and description from the application kept every other field, and a separately chosen display name; the replacement was dated after the event it replaced; an oversized profile was refused rather than truncated. |
| Read-only query of the public relay | The identity's profile there had been saved from another client an hour earlier with a picture. Before this change, publishing from the application would have replaced it with name and description only. |
| Screens (browser, demo data) | The reveal steps (confirm, show, hide, cancel); the profile form filling itself from the stored profile and following it after publishing. While checking this the development server was found serving a stale copy of the settings page after two quick writes to the file; it was re-saved and checked again. |

Not done: revealing a real key; publishing a profile from the real
application since this change; confirming on the public relay that a picture
set elsewhere survives an edit made here.

## Knowing before paying whether the built-in node can pay

Added 2026-11-30, after a purchase was started from a copy whose built-in
node had no channel: the invoice arrived and could not be paid, and nothing
on the way there said so. Tier 1 (165 of 165) and tier 2 (86 of 86) were run
again afterwards.

| Test | What happened |
|---|---|
| LND 0.21.8's route query, by hand against the regtest bed | The three replies the application reads were captured and are now fixtures: a route (HTTP 200, one hop), `insufficient local balance` and `unable to find a path to destination` (both HTTP 500). |
| `built_in_node_is_funded_gets_channels_and_is_paid`, extended (regtest, real LND) | Passed. The built-in node reported a channel straight to its peer (1 hop), a path to the node behind that peer (2 hops), and no path for an amount larger than its channels hold or to a key no node has. Asking moved nothing. |
| The same test on a bed started seconds earlier | **Failed once**, at a step that existed before this change: the routed payment found no route within 40 seconds, because LND passes channel announcements on in batches up to 90 seconds apart. The wait is now 150 seconds; the run after that passed on the first attempt. |
| Screens (browser, demo data) | On a listing: nothing extra when the user's own node is selected; "not ready to pay" when the built-in node is selected but not set up; "cannot pay this yet" with the amounts when it has no channel; the button leads to the Lightning section of Settings. |

Not done: any of this in the real application; a route query on a public
network, where the node's map of the network is incomplete for the first
minutes after it starts.

### The built-in node's wallet transactions

Added the same day, because the funding address on screen is always an
unused one and nothing showed where the wallet's coins had gone. Tier 1
(166 of 166) and tier 2 (91 of 91) were run again afterwards.

| Test | What happened |
|---|---|
| LND 0.21.8's transaction listing, by hand against the regtest bed | Captured and used as the fixture: a deposit and a channel opening, with LND's `openchannel` label and its marking of which outputs are the wallet's own. |
| `built_in_node_is_funded_gets_channels_and_is_paid`, extended (regtest, real LND) | Passed. After a deposit and a channel opening the built-in node listed exactly two transactions: the deposit, at the address the application had shown, and the opening, whose ID matched the channel's, with the channel output, the change output and an 823-sat fee adding up to what left the wallet. |
| Unit test | Ordering (unconfirmed first), kinds, malformed IDs and addresses dropped, long lists cut to 50 and outputs to 20 with the wallet's own kept. |

Not done: this list in the real application or on a public network; a
channel closing or a sweep, whose labels are matched by name but were not
produced in a test.

## First purchase on the public test networks

2026-11-29, by the project owner, on one Windows 11 computer, with a
development build. Not an automated test; what follows is what the author
read back from the owner's Evrmore node and from public explorers afterwards.

| Role | What played it |
|---|---|
| Seller | The main copy of the application; Evrmore Core 2.0.0 on testnet; the built-in Lightning node on testnet4 |
| Buyer | A second copy started with `EVRLIGHT_PROFILE=buyer`; public Evrmore RPC; no Lightning node |
| Payer | A separate, hand-run LND 0.21.8 on testnet4 with a 200,000-sat channel opened directly to the seller's built-in node |
| Transport | The public reference relay `wss://nostr4evr.evrmorecoin.org` |

One unit of a freshly issued asset (`EVRLIGHT_TEST`) for 1,002 sats:

| Time | Event | Evidence |
|---|---|---|
| 23:31 | Buyer requested; seller issued a hold invoice | payment hash `88d0344a13017bd105798db66e5c94bda21a5d08f9359a305b29ff6813741593` |
| 23:32 | Payer paid; payment held by the built-in node; seller deposited | Evrmore tx `015de8ecc4a0221dfb12721dcf23a1d739829f4c29c96745e6578fe9f78ccf95`, block 1,729,431: 1 EVR and 1 `EVRLIGHT_TEST` to contract `2N5nCkYWhNtAW7Lyu2ZHKazwq8QoYQ4PGCm` |
| 23:35 | Buyer's copy claimed after one confirmation | Evrmore tx `d9f1a027356d2732681665638e244dc76a38b57b2c779782a3797a3fc85f8f88`, block 1,729,433 |
| 23:35 | Seller settled the invoice | Seller's screen "Completed"; seller's wallet at 999 units |

Checked independently of the application: both contract outputs were spent
by the claim; the claim's inputs each reveal a 32-byte value whose SHA-256 is
exactly the invoice's payment hash; the asset and the bundled EVR (less the
claim fee) arrived at the buyer's address.

What this was the first real exercise of: a sale through a built-in
Lightning node; a payment received by one; the buyer screens driving a real
purchase; request and reply over a public relay; a channel opened *to* a
built-in node after connecting outwards from it.

Three earlier attempts the same evening ended as designed: with no wallet
able to pay, each invoice lapsed after five minutes and the seller cancelled
the sale without depositing anything.

Defects this exposed, all fixed afterwards and none affecting the swap:

- The listing form could show an asset it had not actually selected (when
  the asset was issued while the form was open), and then refused to check.
- The sale screen called the chain height at broadcast time the block the
  deposit was "included in" (one block early), and on a finished sale still
  showed "blocks remaining: unknown" and a payment deadline.
- Long transaction IDs ran outside the history panel.
- The buyer's copy went on calling a purchase "Waiting for payment" for
  hours after its invoice had expired. It must keep *watching* such a
  purchase (it cannot see the Lightning wallet, and a payment made in the
  invoice's last seconds still leads to a deposit that has to be claimed; a
  scenario test now covers exactly that), but it now says "Invoice expired",
  explains both cases, and no longer counts it as in progress.
- A peer's refusal to open a channel was shown as LND's raw message.

Other things learned: the light client shows an incoming deposit only after
its first confirmation; one paying-node sync stalled with no peer serving
block filters until the node was restarted; testnet4 produced long runs of
empty blocks, so funding two channels took most of an evening.

## What was not tested

Repeated from [`LIMITATIONS.md`](LIMITATIONS.md) because it belongs next to
the numbers above:

- One purchase has been made on the public test networks, with one person
  playing both sides on one computer. None between independent parties.
- The built-in Lightning node has been the seller's node in exactly one
  complete swap. It has not been paid through a routed (multi-hop) path, and
  a refund with it has only been seen on regtest with a hand-configured node.
- No Lightning wallet other than LND has paid one of these invoices.
- Nothing has been bought from the existing EvrLight demo service. The
  reference buyer page has bought from this application once, driven by
  automation rather than by a person with a phone wallet.
- One listing has been published to a public relay and read back, and the
  reference buyer page has displayed it. One price suggestion has been
  published there and read back. No status update, replacement or withdrawal
  has been checked on a public relay.
- No build or test run on macOS or Linux.
- No long-running or load testing. In particular the headless seller
  (`evrlight-sellerd`) has not been soak-tested: it has been run against
  unreachable nodes to check that it keeps going and reports plainly, its
  configuration, listing reconciliation, lock file, status file and refund
  decisions are unit-tested, and the refund signed in advance is exercised in
  a scenario test where the seller never returns — but it has never been left
  selling to real buyers for a week. The procedure that would settle it is in
  `SELLERD.md`.
- The keyless refund watcher has not sent a refund against a real Evrmore
  node. Its decisions are unit-tested and it has been run end to end against
  an unreachable node, which is where it stops.
- No independent review. The same author wrote the code and the tests.
