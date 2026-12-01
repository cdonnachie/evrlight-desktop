import { useEffect, useState } from "react";
import type { SaleDetail, SellerState } from "../api/types";
import { Stepper } from "../components/Stepper";
import { ArrowIcon } from "../components/icons";
import {
  Callout,
  Copyable,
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
import { formatBaseUnits, formatEvrmoreBlocks, formatInteger, formatSats } from "../lib/format";
import {
  SELLER_ALTERNATIVE_ENDINGS,
  SELLER_STATE_LABEL,
  isSellerFinished,
  sellerProgress,
  sellerTone,
} from "../lib/labels";
import { keyForDisplay } from "../lib/offers";
import { useLoad, useNow } from "../state/services";

/** The other ways a sale can end, always visible, with the current one marked in words. */
function AlternativeEndings({ state }: { state: SellerState }) {
  return (
    <section aria-label="Other ways a sale can end">
      <p className="small muted">
        If a sale does not complete, it ends one of these ways instead:
      </p>
      <ul className="alt-endings">
        {SELLER_ALTERNATIVE_ENDINGS.map((ending) => {
          const active = ending.states.includes(state);
          return (
            <li key={ending.states.join("-")} className={`alt-ending${active ? " alt-ending-active" : ""}`}>
              <div className="alt-path">
                {ending.states.map((s, i) => (
                  <span key={s} className="alt-path">
                    {i > 0 ? <ArrowIcon /> : null}
                    <span className={s === state ? "alt-state-now" : undefined}>
                      {SELLER_STATE_LABEL[s]}
                      {s === state ? <span className="sr-only"> (now)</span> : null}
                    </span>
                  </span>
                ))}
                {active ? <span className="small muted">— this sale</span> : null}
              </div>
              <p>{ending.explanation}</p>
            </li>
          );
        })}
      </ul>
    </section>
  );
}

function Txid({ value, what }: { value: string | null | undefined; what: string }) {
  return value ? <Copyable value={value} what={what} /> : <span className="muted">None</span>;
}

function Details({ detail, now }: { detail: SaleDetail; now: number }) {
  const swap = detail.swap;
  const remaining = detail.chain_height === null ? null : swap.htlc.timelock - detail.chain_height;
  // Once a sale is over, the deadline and the payment window no longer govern anything.
  const finished = isSellerFinished(swap.state);
  return (
    <Panel title="Details">
      <Facts>
        <Fact label="Price">
          <strong className="num">{formatSats(swap.price_sats)}</strong>
        </Fact>
        <Fact label="Quantity">
          <strong>
            {formatBaseUnits(swap.asset_amount)} {swap.offer.asset_name}
          </strong>
          <span className="sub">Plus {formatBaseUnits(swap.evr_amount)} EVR bundled for the buyer.</span>
        </Fact>
        <Fact label="Contract address">
          {swap.htlc_address ? <Copyable value={swap.htlc_address} what="contract address" full /> : "—"}
        </Fact>
        <Fact label="Deadline">
          {swap.htlc.timelock ? (
            <>
              Evrmore block <span className="num">{formatInteger(swap.htlc.timelock)}</span>
              {finished ? null : (
                <span className="sub">
                  {remaining === null
                    ? "Blocks remaining: unknown (the Evrmore node did not report its height)."
                    : remaining > 0
                      ? `${formatInteger(remaining)} blocks remaining, roughly ${formatEvrmoreBlocks(remaining)} at one block a minute; test networks are often slower.`
                      : "This block has been reached."}{" "}
                  After it, the asset can be taken back from the contract if the buyer has not claimed it.
                </span>
              )}
            </>
          ) : (
            "—"
          )}
        </Fact>
        {swap.state === "waiting_for_payment" ? (
          <Fact label="Buyer must pay by">
            <When at={swap.pay_deadline} now={now} />
          </Fact>
        ) : null}
        <Fact label="Deposit transaction">
          <Txid value={swap.funding?.txid} what="deposit transaction ID" />
          {swap.funding ? (
            <span className="sub">
              {swap.funding_height === null
                ? "Not sent to the network yet."
                : `Sent to the network when the chain was at block ${formatInteger(swap.funding_height)}.`}
              {swap.funding_fee !== null ? ` Network fee ${formatBaseUnits(swap.funding_fee)} EVR.` : ""}
            </span>
          ) : null}
        </Fact>
        <Fact label="Claim transaction">
          <Txid value={swap.claim_txid} what="claim transaction ID" />
        </Fact>
        <Fact label="Refund transaction">
          <Txid value={swap.refund_txid} what="refund transaction ID" />
        </Fact>
        {swap.void_txid ? (
          <Fact label="Cancellation transaction">
            <Txid value={swap.void_txid} what="cancellation transaction ID" />
          </Fact>
        ) : null}
        <Fact label="Buyer's key">
          <Copyable value={keyForDisplay(swap.buyer_pubkey)} what="buyer key" />
          <span className="sub">The key the buyer used for this sale.</span>
        </Fact>
        <Fact label="Started">
          <When at={swap.created_at} now={now} />
        </Fact>
        <Fact label="Last change">
          <When at={swap.updated_at} now={now} />
        </Fact>
        <Fact label="Sale ID">
          <Copyable value={swap.id} what="sale ID" />
        </Fact>
      </Facts>
    </Panel>
  );
}

export default function Sale({ id }: { id: string }) {
  const now = useNow();
  const [active, setActive] = useState(true);
  const detail = useLoad((b) => b.getSale(id), [id], { on: ["swaps"], everyMs: active ? 5000 : null });
  const swap = detail.data?.swap;
  const finished = swap ? isSellerFinished(swap.state) : false;
  useEffect(() => setActive(!finished), [finished]);

  return (
    <div className="stack">
      <PageHeader title={swap ? `Sale of ${formatBaseUnits(swap.asset_amount)} ${swap.offer.asset_name}` : "Sale"}>
        {swap ? (
          <StateBadges label={SELLER_STATE_LABEL[swap.state]} tone={sellerTone(swap.state)} attention={swap.attention} />
        ) : null}
      </PageHeader>

      {detail.error ? (
        <ErrorNote
          error={detail.error}
          onRetry={detail.reload}
          prefix={detail.data ? "This sale could not be refreshed. What you see may be out of date" : "This sale could not be loaded"}
        />
      ) : null}

      {detail.data === undefined || swap === undefined ? (
        detail.error ? null : (
          <Loading what="sale" />
        )
      ) : (
        <>
          {swap.attention !== null ? (
            <Callout tone="danger" title="Action required">
              <p>{swap.attention}</p>
            </Callout>
          ) : null}

          <Stepper progress={sellerProgress(swap)} label="Sale progress" hideEnding />
          <AlternativeEndings state={swap.state} />

          {swap.last_problem !== null ? <p className="retrying">Retrying: {swap.last_problem}</p> : null}

          {swap.outcome !== null ? (
            <Callout tone={swap.state === "completed" ? "ok" : "info"} title="Outcome">
              <p>{swap.outcome}</p>
            </Callout>
          ) : null}

          {!finished ? (
            <Callout tone="warn" title="Keep this computer, your Evrmore node and your Lightning node on and connected">
              <p>
                This sale is not finished. Closing the window is safe — the application keeps running in the tray and
                asks the computer not to idle into sleep while a swap is in flight — but sleeping, shutting down,
                quitting from the tray or losing the connection can still prevent the payment from being collected or the
                asset from being reclaimed in time.
              </p>
            </Callout>
          ) : null}

          <div className="cols">
            <Details detail={detail.data} now={now} />
            <Panel title="History">
              <Timeline entries={detail.data.history} />
            </Panel>
          </div>
        </>
      )}
    </div>
  );
}
