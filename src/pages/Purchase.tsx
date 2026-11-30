import { QRCodeSVG } from "qrcode.react";
import { useEffect, useState } from "react";
import type { BuyerSwap, InvoiceSummary, PurchaseDetail } from "../api/types";
import { Stepper } from "../components/Stepper";
import {
  Callout,
  ConfirmButton,
  Copyable,
  CopyButton,
  ErrorNote,
  Fact,
  Facts,
  Loading,
  PageHeader,
  Panel,
  StateBadges,
  Timeline,
  When,
} from "../components/ui";
import {
  formatBaseUnits,
  formatCltvHold,
  formatCountdown,
  formatEvrmoreBlocks,
  formatInteger,
  formatSats,
} from "../lib/format";
import { buyerProgress, buyerStatus, invoiceLapsed, isBuyerFinished } from "../lib/labels";
import { paymentSummary, routeSummary } from "../lib/managed";
import { useAction, useApp, useBackend, useLoad, useNow } from "../state/services";

function InvoicePanel({ invoice }: { invoice: InvoiceSummary }) {
  const now = useNow(1000);
  const left = invoice.expires_at - now;
  const expired = left <= 0;
  return (
    <Panel title="Pay this Lightning invoice">
      <div className="invoice">
        <div className="qr">
          {/* Uppercase bolt11 gives a smaller, easier to scan code. Always black on white with a quiet zone. */}
          <QRCodeSVG
            value={invoice.bolt11.toUpperCase()}
            size={236}
            level="M"
            marginSize={4}
            bgColor="#ffffff"
            fgColor="#000000"
            title="Lightning invoice QR code"
          />
        </div>
        <div className="stack-sm">
          <p className="invoice-amount">{formatSats(invoice.amount_sats)}</p>
          {expired ? (
            <Callout tone="warn" title="This invoice has expired">
              <p>Do not pay it. If you have not paid, nothing was spent.</p>
            </Callout>
          ) : (
            <p>
              Invoice expires in{" "}
              <strong className="num" role="timer">
                {formatCountdown(left)}
              </strong>
              <span className="muted"> — pay before then.</span>
            </p>
          )}
          <p className="invoice-text" aria-label="Invoice text">
            {invoice.bolt11}
          </p>
          <div className="btn-row">
            <CopyButton value={invoice.bolt11} label="Copy invoice" />
            {invoice.description ? <span className="small muted">Description: {invoice.description}</span> : null}
          </div>
        </div>
      </div>

      <ul className="guidance">
        <li>
          Pay with a Bitcoin <strong>testnet</strong> Lightning wallet. Mainnet wallets cannot pay this invoice.
        </li>
        <li>
          Your wallet will show the payment as pending, not completed, until the asset is delivered. This is how the
          swap protects you: the seller cannot collect until you have claimed the asset.
        </li>
        <li>
          If the seller does not deliver, the payment is returned to your wallet automatically. That can take up to
          about {formatCltvHold(invoice.min_final_cltv_delta)} and your wallet may need to come online for it.
        </li>
        <li>
          Wallet compatibility: the wallet must be able to pay a standard BOLT11 invoice and tolerate a payment staying
          pending. The EvrLight project reports Phoenix (testnet) works; this app has been tested with LND. Other
          wallets are untested.
        </li>
        <li>
          <strong>Keep this application running until the purchase completes.</strong> It claims the asset for you.
        </li>
        <li>
          After you pay, this screen stays on “Waiting for payment” until the seller's application has locked the asset
          in the contract and this application has seen it.
        </li>
      </ul>
    </Panel>
  );
}

/**
 * Paying the invoice from this copy's own Lightning node, when it has one.
 * The request names the purchase, never an invoice: the backend pays only
 * the invoice it stored and checked for this purchase.
 */
function PayFromNode({ purchaseId, payable }: { purchaseId: string; payable: boolean }) {
  const backend = useBackend();
  const { go } = useApp();
  const info = useLoad((b) => b.managedLndPurchasePayment(purchaseId), [purchaseId], { on: ["swaps", "status"], everyMs: 5000 });
  const pay = useAction(() => backend.managedLndPayPurchase(purchaseId));
  const p = info.data;
  if (p === undefined || !p.available) return null;
  // Nothing to offer and nothing to report.
  if (!payable && p.payment === null) return null;

  const summary = p.payment ? paymentSummary(p.payment) : null;
  const done = p.payment !== null && p.payment.state !== "failed";
  // The node's channels cannot carry this payment (most often: it has none yet).
  const short = p.can_send_sats !== null && p.can_send_sats < p.amount_sats + p.fee_limit_sats;
  const route = routeSummary(p.route);

  async function run() {
    await pay.run();
    info.reload();
  }

  return (
    <Panel title="Pay from this application's Lightning node">
      {summary ? (
        <Callout tone={summary.tone === "ok" ? "ok" : summary.tone === "warn" ? "warn" : "info"} title={summary.label} announce>
          <p>{summary.detail}</p>
        </Callout>
      ) : null}
      {!done && payable ? (
        <div className="stack-sm">
          <Facts>
            <Fact label="This purchase">
              <span className="num">{formatSats(p.amount_sats)}</span>
              <span className="sub">Plus routing fees of at most {formatSats(p.fee_limit_sats)}.</span>
            </Fact>
            <Fact label="This node can send">
              {p.can_send_sats === null ? <span className="muted">Not known</span> : <span className="num">{formatSats(p.can_send_sats)}</span>}
            </Fact>
          </Facts>
          {p.reason ? <p className="small muted">{p.reason}</p> : null}
          {route === null ? null : route.tone === "warn" ? (
            <Callout tone="warn" title={route.title ?? undefined}>
              <p>{route.text}</p>
            </Callout>
          ) : (
            <p className={route.tone === "ok" ? "inline-ok" : "small muted"}>{route.text}</p>
          )}
          {short ? (
            <Callout
              tone="warn"
              title={p.can_send_sats === 0 ? "This node needs a channel before it can pay" : "This node's channels cannot send this much"}
              action={
                <button type="button" className="btn btn-small" onClick={() => go({ page: "settings", section: "settings-lightning" })}>
                  Open channel setup
                </button>
              }
            >
              <p>
                Channels are set up in Settings, under the Lightning node: add test coins to the node (step 4), then
                open a channel towards the seller (step 5). A new channel has to wait for several Bitcoin blocks, so it
                will not be ready before this invoice expires. When it shows as Open, go back to the listing and buy
                again. This invoice can still be paid from another Lightning wallet in the meantime. A channel you
                open yourself keeps back its reserve and its own fees, so it can send noticeably less than its size:
                the setup screen estimates how much before you open it.
              </p>
            </Callout>
          ) : null}
          <div>
            <ConfirmButton
              label={`Pay ${formatSats(p.amount_sats)}`}
              question={`Pay ${formatSats(p.amount_sats)} from this application's Lightning node, plus up to ${formatSats(p.fee_limit_sats)} in routing fees?`}
              confirmLabel="Pay"
              busy={pay.busy}
              disabled={!p.can_pay}
              onConfirm={() => void run()}
            />
          </div>
          <p className="small muted">
            The seller's node holds the payment and can only collect it once this application has claimed the asset.
            If the sale does not go through, the payment comes back.
          </p>
        </div>
      ) : null}
      {pay.error ? <p className="inline-error" role="alert">{pay.error}</p> : null}
    </Panel>
  );
}

function Deadline({ timelock, height, finished }: { timelock: number; height: number | null; finished: boolean }) {
  if (!timelock) return <>—</>;
  const block = (
    <>
      Evrmore block <span className="num">{formatInteger(timelock)}</span>
    </>
  );
  // Once a purchase is over the deadline no longer governs anything.
  if (finished) return block;
  const remaining = height === null ? null : timelock - height;
  return (
    <>
      {block}
      <span className="sub">
        {remaining === null
          ? "Blocks remaining: unknown (the Evrmore node did not report its height)."
          : remaining > 0
            ? `${formatInteger(remaining)} blocks remaining, roughly ${formatEvrmoreBlocks(remaining)} at one block a minute; test networks are often slower.`
            : "This block has been reached."}{" "}
        After it, the seller can take the asset back if it has not been claimed.
      </span>
    </>
  );
}

function Details({ detail, now }: { detail: PurchaseDetail; now: number }) {
  const swap = detail.swap;
  return (
    <Panel title="Details">
      <Facts>
        <Fact label="Asset and quantity">
          <strong>
            {formatBaseUnits(swap.asset_amount)} {swap.offer.asset_name}
          </strong>
          <span className="sub">Plus {formatBaseUnits(swap.evr_amount)} EVR bundled by the seller.</span>
        </Fact>
        <Fact label="Total price">
          <strong className="num">{formatSats(swap.price.total_sats)}</strong>
          <span className="sub">
            Asset {formatSats(swap.price.asset_sats)}, bundled EVR {formatSats(swap.price.bundle_sats)}, provider fee{" "}
            {formatSats(swap.price.fee_sats)}.
          </span>
        </Fact>
        <Fact label="Destination address">
          <Copyable value={swap.destination} what="destination address" full />
        </Fact>
        <Fact label="Contract address">
          {swap.htlc_address ? <Copyable value={swap.htlc_address} what="contract address" full /> : "—"}
          <span className="sub">Where the seller locks the asset until you claim it.</span>
        </Fact>
        {swap.invoice ? (
          <Fact label="Seller's Lightning node">
            <Copyable value={swap.invoice.payee_pubkey} what="seller's Lightning node key" />
            <span className="sub">
              The node the invoice pays, read from the invoice. A paying wallet needs a route to it through the Lightning
              network; a channel straight to it is one way, not a requirement. The invoice does not say where the node
              can be reached.
            </span>
          </Fact>
        ) : null}
        <Fact label="Deadline">
          <Deadline timelock={swap.htlc.timelock} height={detail.chain_height} finished={isBuyerFinished(swap.state)} />
        </Fact>
        <Fact label="Seller's deposit">
          {swap.funding ? (
            <>
              <Copyable value={swap.funding.txid} what="deposit transaction ID" />
              <span className="sub">
                {formatInteger(swap.funding_confirmations)}{" "}
                {swap.funding_confirmations === 1 ? "confirmation" : "confirmations"}
              </span>
            </>
          ) : (
            <span className="muted">Not seen yet</span>
          )}
        </Fact>
        <Fact label="Claim transaction">
          {swap.claim_txid ? (
            <>
              <Copyable value={swap.claim_txid} what="claim transaction ID" />
              {swap.claim_fee !== null ? (
                <span className="sub">Network fee {formatBaseUnits(swap.claim_fee)} EVR, paid from the bundled EVR.</span>
              ) : null}
            </>
          ) : (
            <span className="muted">Not made yet</span>
          )}
        </Fact>
        <Fact label="Started">
          <When at={swap.created_at} now={now} />
        </Fact>
        <Fact label="Last change">
          <When at={swap.updated_at} now={now} />
        </Fact>
        <Fact label="Purchase ID">
          <Copyable value={swap.id} what="purchase ID" />
        </Fact>
      </Facts>
    </Panel>
  );
}

function HidePurchase({ swap, onDone }: { swap: BuyerSwap; onDone: () => void }) {
  const backend = useBackend();
  const hide = useAction(async () => {
    await backend.dismissPurchase(swap.id);
    onDone();
  });
  if (swap.dismissed) {
    return (
      <p className="small muted">
        Hidden from the dashboard. The app keeps watching. If you did pay, it will still claim the asset.
      </p>
    );
  }
  return (
    <div className="stack-sm">
      <div className="btn-row">
        <ConfirmButton
          label="Hide"
          confirmLabel="Hide this purchase"
          cancelLabel="Keep it visible"
          busy={hide.busy}
          onConfirm={() => void hide.run()}
        />
        <span className="small muted">The app keeps watching. If you did pay, it will still claim the asset.</span>
      </div>
      {hide.error ? <p className="inline-error" role="alert">{hide.error}</p> : null}
    </div>
  );
}

export default function Purchase({ id }: { id: string }) {
  const now = useNow();
  // Poll every 5 s while the purchase can still change; change events also trigger a refresh.
  const [active, setActive] = useState(true);
  const detail = useLoad((b) => b.getPurchase(id), [id], { on: ["swaps"], everyMs: active ? 5000 : null });
  const swap = detail.data?.swap;
  const finished = swap ? isBuyerFinished(swap.state) : false;
  useEffect(() => setActive(!finished), [finished]);

  return (
    <div className="stack">
      <PageHeader
        title={swap ? `Purchase of ${formatBaseUnits(swap.asset_amount)} ${swap.offer.asset_name}` : "Purchase"}
      >
        {swap ? <StateBadges {...buyerStatus(swap, now)} attention={swap.attention} /> : null}
      </PageHeader>

      {detail.error ? (
        <ErrorNote
          error={detail.error}
          onRetry={detail.reload}
          prefix={detail.data ? "This purchase could not be refreshed. What you see may be out of date" : "This purchase could not be loaded"}
        />
      ) : null}

      {detail.data === undefined || swap === undefined ? (
        detail.error ? null : (
          <Loading what="purchase" />
        )
      ) : (
        <>
          {swap.attention !== null ? (
            <Callout tone="danger" title="Action required">
              <p>{swap.attention}</p>
            </Callout>
          ) : null}

          <Stepper progress={buyerProgress(swap)} label="Purchase progress" />

          {swap.last_problem !== null ? <p className="retrying">Retrying: {swap.last_problem}</p> : null}

          {swap.outcome !== null ? (
            <Callout tone={swap.state === "completed" ? "ok" : "info"} title="Outcome">
              <p>{swap.outcome}</p>
            </Callout>
          ) : null}

          {swap.state === "contacting_seller" ? (
            <Callout tone="info" title="Asking the seller for an invoice">
              <p>
                Nothing has been paid. If the seller's application does not answer, this purchase ends by itself and
                nothing is paid.
              </p>
            </Callout>
          ) : null}

          {invoiceLapsed(swap, now) ? (
            <Callout tone="info" title="The invoice expired and no deposit has appeared">
              <p>
                If you did not pay it, nothing was spent and there is nothing to do: this purchase closes by itself at
                its deadline, and you can hide it below. To try again, go back to the listing and ask for a new
                invoice.
              </p>
              <p>
                If you did pay it before it expired, leave this application running. It cannot see your Lightning
                wallet, so it keeps watching for the seller's deposit until the deadline and will claim the asset if
                one arrives.
              </p>
            </Callout>
          ) : swap.state === "waiting_for_payment" && swap.invoice ? (
            <InvoicePanel invoice={swap.invoice} />
          ) : null}
          {swap.invoice && swap.state !== "contacting_seller" ? (
            <PayFromNode purchaseId={swap.id} payable={swap.state === "waiting_for_payment" && !invoiceLapsed(swap, now)} />
          ) : null}
          {swap.state === "waiting_for_payment" && !swap.invoice ? (
            <Callout tone="info">
              <p>Waiting for the seller's invoice to arrive.</p>
            </Callout>
          ) : null}

          {swap.state === "deposit_seen" || swap.state === "claiming" ? (
            <Callout tone="info" title="Keep this application running">
              <p>It claims the asset for you. Your Lightning wallet keeps showing the payment as pending until then.</p>
            </Callout>
          ) : null}

          <div className="cols">
            <Details detail={detail.data} now={now} />
            <Panel title="History">
              <Timeline entries={detail.data.history} />
            </Panel>
          </div>

          <HidePurchase swap={swap} onDone={detail.reload} />
        </>
      )}
    </div>
  );
}
