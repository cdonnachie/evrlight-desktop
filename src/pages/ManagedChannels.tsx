// Funding the built-in Lightning node and giving it channels.
//
// These screens are the only place the node's own money is visible or moved.
// Opening a channel is the one action here that moves funds, and it always
// asks first, with the amounts written out.

import { QRCodeSVG } from "qrcode.react";
import { useState, type KeyboardEvent, type ReactNode } from "react";
import type {
  BitcoinChain,
  ManagedLndChannel,
  ManagedLndTransaction,
  ManagedLndWallet,
  PaymentInfo,
  Payout,
  PeerSuggestion,
} from "../api/types";
import { Badge, Callout, ConfirmButton, Copyable, ErrorNote, Fact, Facts, Field, Loading } from "../components/ui";
import { formatDateTime, formatInteger, formatRelative, formatSats, parseWholeNumber, truncateMiddle } from "../lib/format";
import {
  CHAIN_FAUCET,
  CHAIN_NAME,
  CHANNEL_STATE_LABEL,
  CHANNEL_STATE_TONE,
  WALLET_TX_LABEL,
  checkChannelForm,
  describeTxOutput,
  estimateOpenerSpendable,
  peerLooksComplete,
  shownTxOutputs,
} from "../lib/managed";
import { useAction, useBackend, useLoad, useNow } from "../state/services";

/** These fields sit inside the settings form; Enter in them must not save settings. */
function noSubmit(e: KeyboardEvent<HTMLInputElement>) {
  if (e.key === "Enter") e.preventDefault();
}

function Note({ children }: { children: ReactNode }) {
  return <p className="prose small">{children}</p>;
}

function Step({ n, title, done, children }: { n: number; title: string; done: boolean; children: ReactNode }) {
  return (
    <li className="setup-step">
      <p className="setup-step-title">
        <span className="setup-step-n">{n}</span>
        {title}
        {done ? <Badge tone="ok">Done</Badge> : null}
      </p>
      <div className="stack-sm">{children}</div>
    </li>
  );
}

function ChannelRows({ channels }: { channels: ManagedLndChannel[] }) {
  if (channels.length === 0) return <p className="muted small">This node has no channels yet.</p>;
  return (
    <div className="chan-scroll">
      <table className="chan-table">
        <thead>
          <tr>
            <th scope="col">Peer</th>
            <th scope="col">State</th>
            <th scope="col" className="num">Size</th>
            <th scope="col" className="num">Can send</th>
            <th scope="col" className="num">Can receive</th>
          </tr>
        </thead>
        <tbody>
          {channels.map((c) => (
            <tr key={c.channel_point}>
              <td>
                {c.peer_alias || <span className="mono">{truncateMiddle(c.peer_pubkey, 10, 6)}</span>}
                <span className="cell-sub">
                  {c.opened_by_us ? "opened by you" : "opened by them"}
                  {c.announced ? "" : ", unannounced"}
                </span>
                <span className="cell-sub">
                  Funding transaction{" "}
                  <Copyable value={c.channel_point.split(":")[0]} what="channel funding transaction ID" head={10} tail={8} />
                </span>
              </td>
              <td>
                <Badge tone={CHANNEL_STATE_TONE[c.state]}>{CHANNEL_STATE_LABEL[c.state]}</Badge>
              </td>
              <td className="num">{formatSats(c.capacity_sats)}</td>
              <td className="num">{formatSats(c.can_send_sats)}</td>
              <td className="num">{formatSats(c.can_receive_sats)}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

function TransactionRow({ tx }: { tx: ManagedLndTransaction }) {
  const outputs = shownTxOutputs(tx.kind, tx.outputs);
  return (
    <tr>
      <td>
        {WALLET_TX_LABEL[tx.kind]}
        <span className="cell-sub">{tx.timestamp > 0 ? formatDateTime(tx.timestamp) : "Time not known"}</span>
      </td>
      <td className="num">
        {tx.amount_sats > 0 ? "+" : ""}
        {formatSats(tx.amount_sats)}
        {tx.fee_sats > 0 ? <span className="cell-sub">includes {formatSats(tx.fee_sats)} network fee</span> : null}
      </td>
      <td>
        {tx.confirmations === 0 ? (
          <Badge tone="progress">Not in a block yet</Badge>
        ) : (
          <>
            {formatInteger(tx.confirmations)} {tx.confirmations === 1 ? "confirmation" : "confirmations"}
            {tx.block_height !== null ? <span className="cell-sub">block {formatInteger(tx.block_height)}</span> : null}
          </>
        )}
      </td>
      <td>
        <Copyable value={tx.txid} what="transaction ID" head={10} tail={8} />
        {outputs.map((o) => (
          <span className="cell-sub" key={`${o.address}:${o.amount_sats}`}>
            {formatSats(o.amount_sats)} to {describeTxOutput(tx.kind, o)}:{" "}
            <Copyable value={o.address} what="address" head={10} tail={8} />
          </span>
        ))}
      </td>
    </tr>
  );
}

/** The wallet's on-chain history: what arrived, what was spent on channels, and at which addresses. */
function WalletTransactions() {
  const txs = useLoad((b) => b.managedLndTransactions(), [], { on: ["status"], everyMs: 30_000 });
  if (txs.data === undefined) {
    return txs.error ? <ErrorNote error={txs.error} onRetry={txs.reload} prefix="The wallet's transactions could not be read" /> : null;
  }
  return (
    <div className="stack-sm">
      <p className="strong">Wallet transactions</p>
      {txs.data.length === 0 ? (
        <p className="muted small">None yet. A deposit appears here once it is in a block.</p>
      ) : (
        <div className="chan-scroll">
          <table className="chan-table">
            <thead>
              <tr>
                <th scope="col">What</th>
                <th scope="col" className="num">Change to the wallet</th>
                <th scope="col">Confirmations</th>
                <th scope="col">Transaction and addresses</th>
              </tr>
            </thead>
            <tbody>
              {txs.data.map((tx) => (
                <TransactionRow key={tx.txid} tx={tx} />
              ))}
            </tbody>
          </table>
        </div>
      )}
      <Note>
        On-chain transactions only: deposits, and the transactions that open or close channels. Lightning payments are
        not on the chain and are not listed here. Any of these IDs or addresses can be looked up in a block explorer
        for the same Bitcoin test network.
      </Note>
      {txs.error ? <p className="inline-error" role="alert">This list may be out of date. {txs.error}</p> : null}
    </div>
  );
}

function Suggestions({ chain, onPick }: { chain: BitcoinChain; onPick: (peer: string) => void }) {
  const now = useNow(60_000);
  const [asked, setAsked] = useState(false);
  const peers = useLoad<PeerSuggestion[]>((b) => (asked ? b.managedLndSuggestPeers() : Promise.resolve([])), [asked]);

  if (!asked) {
    return (
      <div>
        <button type="button" className="btn btn-small" onClick={() => setAsked(true)}>
          Show nodes this node has heard of
        </button>
      </div>
    );
  }
  if (peers.data === undefined) {
    return peers.error ? <ErrorNote error={peers.error} onRetry={peers.reload} prefix="The list could not be read" /> : <Loading what="known nodes" />;
  }
  if (peers.data.length === 0) {
    return (
      <p className="muted small">
        This node has not heard of any node with a public address yet. It learns about others over the first few
        minutes it is connected.{" "}
        <button type="button" className="btn btn-small" onClick={peers.reload}>
          Look again
        </button>
      </p>
    );
  }
  return (
    <div className="stack-sm">
      <Note>
        Nodes this node has heard of on Bitcoin {CHAIN_NAME[chain]} that advertise a public address, best connected first. This is not a
        recommendation: nobody has checked them, and any of them may be offline or refuse a channel.
      </Note>
      <ul className="peer-list">
        {peers.data.map((p) => (
          <li key={p.pubkey}>
            <span>
              {p.alias || <span className="mono">{truncateMiddle(p.pubkey, 10, 6)}</span>}
              <span className="cell-sub">
                {p.channels} {p.channels === 1 ? "channel" : "channels"}
                {p.last_update > 0 ? `, last announced ${formatRelative(p.last_update, now)}` : ""} · {p.address}
              </span>
            </span>
            <button type="button" className="btn btn-small" onClick={() => onPick(`${p.pubkey}@${p.address}`)}>
              Use
            </button>
          </li>
        ))}
      </ul>
    </div>
  );
}

function OpenChannel({ wallet, onChanged }: { wallet: ManagedLndWallet; onChanged: () => void }) {
  const backend = useBackend();
  const [peer, setPeer] = useState("");
  const [size, setSize] = useState("");
  const [push, setPush] = useState("");
  const [opened, setOpened] = useState<string | null>(null);

  const local = parseWholeNumber(size);
  const pushed = push.trim() === "" ? 0 : parseWholeNumber(push);
  const problem = checkChannelForm({ peer, local, push: pushed }, wallet);
  const open = useAction((p: string, l: number, q: number) => backend.managedLndOpenChannel(p, l, q));

  async function run() {
    if (problem !== null || local === null || pushed === null) return;
    setOpened(null);
    const result = await open.run(peer.trim(), local, pushed);
    if (result.ok) {
      setOpened(result.value);
      setPeer("");
      setSize("");
      setPush("");
      onChanged();
    }
  }

  const maxPush = local !== null ? Math.max(0, local - wallet.min_opener_remainder_sats) : null;
  const spendable = Math.max(0, wallet.confirmed_sats - wallet.funding_overhead_sats);
  // What the channel would be worth to its opener: much less than its size.
  const yours =
    local !== null && pushed !== null && local >= wallet.min_channel_sats && wallet.opener_overhead_sats !== undefined
      ? estimateOpenerSpendable(local, pushed, wallet.opener_overhead_sats)
      : null;

  return (
    <div className="stack-sm">
      <span className="field-label">Open a channel from this node</span>
      <Note>
        The coins you put into a channel start on your side. That is what a buyer needs: they let you pay. A seller
        needs the opposite, coins on the other side, to be paid. To get that straight away you can hand part of the
        channel to the peer when opening it: that part becomes your receiving capacity. The coins you hand over are
        theirs for good, which is only sensible because test coins have no value.
      </Note>
      <div className="form-grid">
        <Field label="Peer" hint="A node's key and address, as pubkey@host:port." className="span-2">
          {({ id, describedBy }) => (
            <input
              id={id}
              className="input mono"
              type="text"
              autoComplete="off"
              spellCheck={false}
              placeholder="02…@host:port"
              value={peer}
              aria-describedby={describedBy}
              onKeyDown={noSubmit}
              onChange={(e) => setPeer(e.target.value)}
            />
          )}
        </Field>
        <div className="span-2">
          <Suggestions chain={wallet.bitcoin_chain} onPick={setPeer} />
        </div>
        <Field
          label="Channel size (sats)"
          hint={`From ${formatSats(wallet.min_channel_sats)}. This wallet can fund up to about ${formatSats(spendable)} after fees.`}
        >
          {({ id, describedBy }) => (
            <input id={id} className="input num" type="text" inputMode="numeric" autoComplete="off" value={size} aria-describedby={describedBy} onKeyDown={noSubmit} onChange={(e) => setSize(e.target.value)} />
          )}
        </Field>
        <Field
          label="Hand to the peer (sats)"
          hint={maxPush !== null && maxPush > 0 ? `0 to ${formatSats(maxPush)}. Becomes your receiving capacity.` : "Becomes your receiving capacity. Leave empty for none."}
        >
          {({ id, describedBy }) => (
            <input id={id} className="input num" type="text" inputMode="numeric" autoComplete="off" placeholder="0" value={push} aria-describedby={describedBy} onKeyDown={noSubmit} onChange={(e) => setPush(e.target.value)} />
          )}
        </Field>
      </div>
      {yours !== null && local !== null && pushed !== null ? (
        <Callout tone={yours < 5_000 ? "warn" : "info"} title={`You would be able to pay about ${formatSats(yours)} through this channel`}>
          <p>
            Not {formatSats(local - pushed)}. Whoever opens a channel pays its fees, and LND keeps back enough of the
            opener's side for those fees to double, plus a reserve: about{" "}
            {formatSats(local - pushed - yours)} in all on this channel, whatever its size.
            {pushed > 0 ? ` The ${formatSats(pushed)} handed to the peer becomes what you can be paid, less their reserve.` : ""}
            {yours < 5_000 ? " That leaves too little to be useful for buying: open a larger channel, or hand over less." : ""}
          </p>
        </Callout>
      ) : null}
      {problem !== null && (peer !== "" || size !== "" || push !== "") ? <p className="small muted">{problem}</p> : null}
      <div>
        <ConfirmButton
          label="Open channel"
          question={
            local !== null && pushed !== null
              ? `Lock ${formatSats(local)} of this node's coins into a channel${pushed > 0 ? ` and give ${formatSats(pushed)} of them to the peer` : ""}? This cannot be undone from this application.`
              : undefined
          }
          confirmLabel="Open channel"
          busy={open.busy}
          disabled={problem !== null}
          onConfirm={() => void run()}
        />
      </div>
      {open.error ? <p className="inline-error" role="alert">{open.error}</p> : null}
      {opened ? (
        <div className="stack-sm" role="status">
          <p className="inline-ok">Channel opening. It can be used once its funding transaction has a few confirmations.</p>
          <Copyable value={opened} what="channel point" head={12} tail={6} />
        </div>
      ) : null}
    </div>
  );
}

/**
 * Paying an invoice out of this node. A seller is paid *into* their channels,
 * which uses up the room on the far side that let the buyer pay at all. Only
 * paying somebody moves it back, so this is how a seller who has sold a few
 * times becomes able to sell again.
 */
function PayOut({ onChanged }: { onChanged: () => void }) {
  const backend = useBackend();
  const [bolt11, setBolt11] = useState("");
  const [read, setRead] = useState<Payout | null>(null);
  const [paid, setPaid] = useState<PaymentInfo | null>(null);
  const check = useAction((text: string) => backend.managedLndCheckPayout(text));
  const pay = useAction((text: string, amount: number) => backend.managedLndPayOut(text, amount));

  async function runCheck() {
    setPaid(null);
    const result = await check.run(bolt11.trim());
    setRead(result.ok ? result.value : null);
  }

  async function runPay() {
    if (read === null || !read.can_pay) return;
    const result = await pay.run(bolt11.trim(), read.amount_sats);
    if (result.ok) {
      setPaid(result.value);
      setRead(null);
      setBolt11("");
      onChanged();
    }
  }

  return (
    <div className="stack-sm">
      <span className="field-label">Pay an invoice out of this node</span>
      <Note>
        Being paid uses up the room on the far side of a channel and leaves it on yours, so a seller who only ever
        receives eventually cannot be paid at all. Paying an invoice moves that room back. Any invoice will do: one from
        another wallet of your own, or something you owe. The amount is read from the invoice and shown before anything
        is paid. LND picks which channel the payment leaves by, so the room freed up is not necessarily in the channel
        you had in mind.
      </Note>
      <Field label="Lightning invoice" hint="Starts with lntb on testnet. Nothing is paid until you confirm.">
        {({ id, describedBy }) => (
          <textarea
            id={id}
            className="input mono"
            rows={3}
            spellCheck={false}
            autoComplete="off"
            value={bolt11}
            aria-describedby={describedBy}
            onChange={(e) => {
              setBolt11(e.target.value);
              setRead(null);
            }}
          />
        )}
      </Field>
      <div>
        <button type="button" className="btn" disabled={bolt11.trim() === "" || check.busy} onClick={() => void runCheck()}>
          {check.busy ? "Reading\u2026" : "Read invoice"}
        </button>
      </div>
      {check.error ? (
        <p className="inline-error" role="alert">
          {check.error}
        </p>
      ) : null}
      {read !== null ? (
        <>
          {read.amount_sats > 0 ? (
            <Facts>
              <Fact label="Amount">
                <span className="num">{formatSats(read.amount_sats)}</span>
                <span className="sub">plus up to {formatSats(read.fee_limit_sats)} in routing fees</span>
              </Fact>
              <Fact label="Pays">
                {read.payee_pubkey ? <Copyable value={read.payee_pubkey} what="payee key" head={10} tail={6} /> : null}
                {read.description ? <span className="sub">{read.description}</span> : null}
              </Fact>
            </Facts>
          ) : null}
          {read.route !== null && !read.route.found ? (
            <Callout tone="warn" title="This node knows no route to that payee">
              <p>
                The payment would probably fail. A channel to a node that can reach the payee is what is missing;
                attempting it anyway costs nothing but the attempt.
              </p>
            </Callout>
          ) : null}
          {read.reason ? <p className="small muted">{read.reason}</p> : null}
          {read.can_pay ? (
            <div>
              <ConfirmButton
                label="Pay invoice"
                question={`Pay ${formatSats(read.amount_sats)} out of this node, plus up to ${formatSats(read.fee_limit_sats)} in routing fees? This cannot be undone.`}
                confirmLabel="Pay"
                busy={pay.busy}
                onConfirm={() => void runPay()}
              />
            </div>
          ) : null}
        </>
      ) : null}
      {pay.error ? (
        <p className="inline-error" role="alert">
          {pay.error}
        </p>
      ) : null}
      {paid !== null ? (
        <p className={paid.state === "failed" ? "inline-error" : "inline-ok"} role="status">
          {paid.state === "failed"
            ? `The payment failed: ${paid.failure ?? "no reason was given"}. Nothing was spent.`
            : `Paid ${formatSats(paid.amount_sats)}, with ${formatSats(paid.fee_sats)} in fees. About that much room to receive should now be back.`}
        </p>
      ) : null}
    </div>
  );
}

function ConnectPeer({ wallet, onChanged }: { wallet: ManagedLndWallet; onChanged: () => void }) {
  const backend = useBackend();
  const [peer, setPeer] = useState("");
  const [connected, setConnected] = useState(false);
  const connect = useAction((p: string) => backend.managedLndConnectPeer(p));

  async function run() {
    setConnected(false);
    const result = await connect.run(peer.trim());
    if (result.ok) {
      setConnected(true);
      onChanged();
    }
  }

  return (
    <div className="stack-sm">
      <span className="field-label">Or have someone open a channel to this node</span>
      <Note>
        A channel opened by the other side is receiving capacity from the start and costs you nothing. Two nodes must
        be connected before either can open a channel to the other. This node accepts connections only from this
        computer, so a node elsewhere has to be connected to from here; a node on this computer (a second copy of
        this application, for instance) can also connect to the local address below.
      </Note>
      <Facts>
        <Fact label="This node's key">
          <Copyable value={wallet.pubkey} what="node public key" head={12} tail={10} />
        </Fact>
        <Fact label="Address on this computer">
          {wallet.local_address ? (
            <>
              <Copyable value={wallet.local_address} what="local node address" head={12} tail={16} />
              <span className="sub">Paste this as the peer in another copy of the application on this computer. It is not reachable from the network.</span>
            </>
          ) : (
            <span className="muted">Available after this application has been closed and opened again.</span>
          )}
        </Fact>
      </Facts>
      <Field label="Their node" hint="As pubkey@host:port." error={connect.error} ok={connected ? "Connected. They can open a channel to this node now." : null}>
        {({ id, describedBy, invalid }) => (
          <input
            id={id}
            className="input mono"
            type="text"
            autoComplete="off"
            spellCheck={false}
            placeholder="02…@host:port"
            value={peer}
            aria-describedby={describedBy}
            aria-invalid={invalid}
            onKeyDown={noSubmit}
            onChange={(e) => {
              setPeer(e.target.value);
              setConnected(false);
            }}
          />
        )}
      </Field>
      <div>
        <button type="button" className="btn" disabled={connect.busy || !peerLooksComplete(peer)} onClick={() => void run()}>
          {connect.busy ? "Connecting…" : "Connect"}
        </button>
      </div>
      {wallet.connected_peers.length > 0 ? (
        <p className="small muted">
          Connected now to {wallet.connected_peers.length} {wallet.connected_peers.length === 1 ? "node" : "nodes"}.
        </p>
      ) : null}
    </div>
  );
}

/** Steps 4 and 5 of setting up the built-in node. Rendered once the node is running and caught up. */
export function ManagedChannels() {
  const wallet = useLoad((b) => b.managedLndWallet(), [], { on: ["status"], everyMs: 8_000 });
  const w = wallet.data;

  if (w === undefined) {
    return wallet.error ? <ErrorNote error={wallet.error} onRetry={wallet.reload} prefix="The node's wallet could not be read" /> : <Loading what="the node's wallet" />;
  }

  const funded = w.confirmed_sats > 0 || w.channels.length > 0;
  const usable = w.can_receive_sats > 0 || w.can_send_sats > 0;
  const chain = CHAIN_NAME[w.bitcoin_chain];
  const faucet = CHAIN_FAUCET[w.bitcoin_chain];

  return (
    <div className="stack">
      <ol className="setup-steps" start={4}>
        <Step n={4} title="Add test coins to the node's wallet" done={funded}>
          <Note>
            Send Bitcoin <strong>{chain}</strong> coins to this address. They have no value
            {faucet ? `; when this was written a faucet at ${faucet} gave them out for free. The application does not contact any faucet itself` : ""}
            . Coins from any other Bitcoin network will not arrive here, even though the addresses look alike.
          </Note>
          <div className="fund-row">
            <div className="qr">
              {/* Always black on white with a quiet zone, whatever the theme. */}
              <QRCodeSVG value={w.address} size={148} level="M" marginSize={4} bgColor="#ffffff" fgColor="#000000" title="Funding address QR code" />
            </div>
            <Facts>
              <Fact label="Address">
                <Copyable value={w.address} what="funding address" full />
                <span className="sub">
                  A new address is shown once the previous one has received coins, so a block explorer shows nothing for
                  this one until you send to it. The wallet's coins sit at earlier addresses and, after a channel is
                  opened, at a change address of the node's own.
                </span>
              </Fact>
              <Fact label="In the wallet">
                <span className="num">{formatSats(w.confirmed_sats)}</span>
                {w.unconfirmed_sats > 0 ? <span className="sub">plus {formatSats(w.unconfirmed_sats)} arriving, not confirmed yet</span> : null}
                <span className="sub">
                  Updates by itself. Coins you send show up here only once they are in a block, usually 10 to 20 minutes
                  after sending: this node follows Bitcoin through blocks and does not see transactions that are still
                  waiting.
                </span>
              </Fact>
            </Facts>
          </div>
          <WalletTransactions />
        </Step>

        <Step n={5} title="Open a channel" done={usable}>
          <Facts>
            <Fact label="Can send now">
              <span className="num">{formatSats(w.can_send_sats)}</span>
              <span className="sub">
                What a buyer can pay from this node. For a channel this node opened it is well below the balance: the
                opener keeps back the channel's fees, a buffer for them, and a reserve.
              </span>
            </Fact>
            <Fact label="Can receive now">
              <span className="num">{formatSats(w.can_receive_sats)}</span>
              <span className="sub">
                Added up over the channels below. One payment can only use one channel's worth of it unless the buyer's
                wallet splits the payment, so a single sale is limited by the largest channel, not by this total.
              </span>
            </Fact>
          </Facts>
          <ChannelRows channels={w.channels} />
          <Note>
            A payment needs a route: the buyer's node and the seller's node must be joined by channels, directly or
            through other nodes that pass payments on. For a test the surest arrangement is a channel directly
            between the two.
          </Note>
          <OpenChannel wallet={w} onChanged={wallet.reload} />
          <ConnectPeer wallet={w} onChanged={wallet.reload} />
          <PayOut onChanged={wallet.reload} />
        </Step>
      </ol>
      {wallet.error ? <p className="inline-error" role="alert">The figures above may be out of date. {wallet.error}</p> : null}
      <Callout tone="info" title="Not built into the application">
        <p>
          Closing a channel, and sending coins out of this wallet. Both can be done with LND's command-line tool
          against this node; the walkthrough shows how.
        </p>
      </Callout>
    </div>
  );
}
