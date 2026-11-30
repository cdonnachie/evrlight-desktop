import { useEffect, useRef, useState } from "react";
import type { MarketOffer, Quote } from "../api/types";
import { Badge, Callout, Copyable, ErrorNote, Fact, Facts, Field, Loading, PageHeader, Panel, When } from "../components/ui";
import {
  errorText,
  formatBaseUnits,
  formatQuantity,
  formatQuantityRange,
  formatSats,
  formatSatsPerUnit,
  parseDecimal,
} from "../lib/format";
import {
  AVAILABILITY_LABEL,
  AVAILABILITY_TONE,
  SELLER_LINK_CAVEAT,
  SELLER_LINK_TEXT,
  STALE_WARNING,
  canStartOffer,
} from "../lib/labels";
import { feeLimitFor } from "../lib/managed";
import { keyForDisplay, profileName } from "../lib/offers";
import { useAction, useApp, useBackend, useLoad, useNow } from "../state/services";
import { SuggestPrice } from "./SuggestPrice";

type QuoteState =
  | { kind: "idle" }
  | { kind: "loading" }
  | { kind: "ready"; quantity: number; quote: Quote }
  | { kind: "error"; message: string };

type AddressState =
  | { kind: "empty" }
  | { kind: "checking" }
  | { kind: "ok"; input: string; normalised: string }
  | { kind: "error"; message: string };

const BLOCKED_REASON: Partial<Record<MarketOffer["availability"], string>> = {
  taken: "Another buyer has taken this listing. It cannot be started.",
  sold: "This offer has been sold. If the seller has more, it will be listed again.",
  withdrawn: "The seller has withdrawn this listing. It cannot be started.",
  expired: "This listing has expired. It cannot be started.",
};

function quantityProblem(text: string, min: number, max: number): string | null {
  if (text.trim() === "") return "Enter a quantity.";
  const value = parseDecimal(text);
  if (value === null) return "Enter a number, using a full stop for decimals (at most 8).";
  if (value < min) return `The smallest quantity for this listing is ${formatQuantity(min)}.`;
  if (value > max) return `The largest quantity for this listing is ${formatQuantity(max)}.`;
  return null;
}

/**
 * For a buyer whose Lightning node is the built-in one: can it pay this?
 * Shown before an invoice is asked for, because an invoice lasts minutes and
 * a channel takes longer than that to open.
 */
function BuiltInNodeFunds({ totalSats }: { totalSats: number | null }) {
  const { status, go } = useApp();
  const managed = status?.lightning.managed === true;
  const wallet = useLoad((b) => (managed ? b.managedLndWallet() : Promise.resolve(null)), [managed], { on: ["status"], everyMs: 15_000 });
  if (!managed) return null;

  const setup = (
    <button type="button" className="btn btn-small" onClick={() => go({ page: "settings", section: "settings-lightning" })}>
      Open channel setup
    </button>
  );
  const w = wallet.data;
  if (w === undefined || w === null) {
    if (!wallet.error) return null;
    return (
      <Callout tone="info" title="This application's Lightning node is not ready to pay" action={setup}>
        <p>{wallet.error}</p>
        <p>You can still request an invoice and pay it from another Lightning wallet.</p>
      </Callout>
    );
  }
  if (totalSats === null) return null;
  const feeLimit = feeLimitFor(totalSats);
  if (w.can_send_sats >= totalSats + feeLimit) {
    return (
      <p className="small muted">
        This application's Lightning node can send {formatSats(w.can_send_sats)}, enough to pay this from the purchase
        screen.
      </p>
    );
  }
  return (
    <Callout tone="warn" title="This application's Lightning node cannot pay this yet" action={setup}>
      <p>
        Its channels can send {formatSats(w.can_send_sats)}; this purchase needs {formatSats(totalSats)} plus up to{" "}
        {formatSats(feeLimit)} in routing fees. An invoice is good for about five minutes and a new channel takes
        longer than that to open, so set the channel up first and request the invoice once it shows as Open.
      </p>
      <p>You can still request the invoice now if you will pay it from another Lightning wallet.</p>
    </Callout>
  );
}

function OrderForm({ offer }: { offer: MarketOffer }) {
  const backend = useBackend();
  const { go } = useApp();
  const o = offer.event.offer;
  const publisher = offer.event.publisher;
  const allowed = canStartOffer(offer.availability) && !offer.mine;

  const [quantityText, setQuantityText] = useState(() => formatQuantity(o.asset_min_amount).replace(/,/g, ""));
  const [quote, setQuote] = useState<QuoteState>({ kind: "idle" });
  const [addressText, setAddressText] = useState("");
  const [address, setAddress] = useState<AddressState>({ kind: "empty" });

  const quantityError = quantityProblem(quantityText, o.asset_min_amount, o.asset_max_amount);
  const quantity = quantityError ? null : parseDecimal(quantityText);

  // Live price. Each request is numbered so a slow answer for an old quantity is ignored.
  const quoteSeq = useRef(0);
  useEffect(() => {
    const mine = ++quoteSeq.current;
    if (!allowed || quantity === null) {
      setQuote({ kind: "idle" });
      return;
    }
    setQuote({ kind: "loading" });
    const timer = window.setTimeout(() => {
      backend.quoteOffer(publisher, o.offer_id, quantity).then(
        (result) => {
          if (quoteSeq.current === mine) setQuote({ kind: "ready", quantity, quote: result });
        },
        (e: unknown) => {
          if (quoteSeq.current === mine) setQuote({ kind: "error", message: errorText(e) });
        },
      );
    }, 300);
    return () => window.clearTimeout(timer);
  }, [backend, allowed, publisher, o.offer_id, quantity]);

  const addressSeq = useRef(0);
  useEffect(() => {
    const mine = ++addressSeq.current;
    const input = addressText.trim();
    if (input === "") {
      setAddress({ kind: "empty" });
      return;
    }
    setAddress({ kind: "checking" });
    const timer = window.setTimeout(() => {
      backend.checkAddress(input).then(
        (normalised) => {
          if (addressSeq.current === mine) setAddress({ kind: "ok", input, normalised });
        },
        (e: unknown) => {
          if (addressSeq.current === mine) setAddress({ kind: "error", message: errorText(e) });
        },
      );
    }, 350);
    return () => window.clearTimeout(timer);
  }, [backend, addressText]);

  const start = useAction((q: number, destination: string) => backend.startPurchase(publisher, o.offer_id, q, destination));

  const quoteCurrent = quote.kind === "ready" && quantity !== null && quote.quantity === quantity;
  const ready = allowed && quoteCurrent && address.kind === "ok" && address.input === addressText.trim();

  async function request() {
    if (!ready || quantity === null || address.kind !== "ok") return;
    const result = await start.run(quantity, address.normalised);
    if (result.ok) go({ page: "purchase", id: result.value.id }, { replace: true });
  }

  return (
    <Panel title="Your order">
      <div className="form-grid">
        <Field
          label={`Quantity of ${o.asset_name}`}
          error={allowed ? quantityError : null}
          hint={`This listing sells ${formatQuantityRange(o.asset_min_amount, o.asset_max_amount)} at ${formatSatsPerUnit(offer.sats_per_unit)} per unit.`}
          className="span-2"
        >
          {({ id, describedBy, invalid }) => (
            <input
              id={id}
              className="input num"
              type="text"
              inputMode="decimal"
              autoComplete="off"
              value={quantityText}
              disabled={!allowed}
              aria-describedby={describedBy}
              aria-invalid={invalid}
              onChange={(e) => setQuantityText(e.target.value)}
            />
          )}
        </Field>
      </div>

      <div aria-live="polite">
        {quote.kind === "loading" ? <p className="muted">Loading price…</p> : null}
        {quote.kind === "error" ? (
          <Callout tone="danger" title="No price for this quantity">
            <p>{quote.message}</p>
          </Callout>
        ) : null}
        {quote.kind === "ready" ? (
          <div className="stack-sm">
            <div className="quote-total">
              <span>Total to pay over Lightning</span>
              <strong>{formatSats(quote.quote.price.total_sats)}</strong>
            </div>
            <dl className="quote-lines">
              <dt>
                {formatBaseUnits(quote.quote.asset_amount)} {o.asset_name}
              </dt>
              <dd>{formatSats(quote.quote.price.asset_sats)}</dd>
              <dt>Bundled EVR ({formatBaseUnits(quote.quote.evr_bundle)} EVR)</dt>
              <dd>{formatSats(quote.quote.price.bundle_sats)}</dd>
              <dt>Provider fee</dt>
              <dd>{formatSats(quote.quote.price.fee_sats)}</dd>
            </dl>
            <p className="small muted">
              The bundled EVR arrives with the asset and pays the Evrmore network fee for claiming it. Estimated claim
              fee, paid out of the bundled EVR: {formatBaseUnits(quote.quote.claim_fee_estimate)} EVR.
            </p>
          </div>
        ) : null}
      </div>

      <Field
        label="Evrmore address to receive the asset"
        error={address.kind === "error" ? address.message : null}
        ok={address.kind === "ok" ? "This address can be used on this network." : null}
        hint={
          address.kind === "checking"
            ? "Checking address…"
            : "The asset and the bundled EVR are sent here. Use an address from a wallet you control that supports Evrmore assets."
        }
      >
        {({ id, describedBy, invalid }) => (
          <input
            id={id}
            className="input mono"
            type="text"
            autoComplete="off"
            spellCheck={false}
            value={addressText}
            disabled={!allowed}
            aria-describedby={describedBy}
            aria-invalid={invalid}
            onChange={(e) => setAddressText(e.target.value)}
          />
        )}
      </Field>
      {address.kind === "ok" && address.normalised !== address.input ? (
        <p className="small">
          Will be used as <Copyable value={address.normalised} what="destination address" full />
        </p>
      ) : null}

      {allowed ? <BuiltInNodeFunds totalSats={quoteCurrent && quote.kind === "ready" ? quote.quote.price.total_sats : null} /> : null}

      {start.error ? (
        <Callout tone="danger" title="The purchase was not started" announce>
          <p>{start.error}</p>
        </Callout>
      ) : null}

      <div className="btn-row">
        <button type="button" className="btn btn-primary btn-large" disabled={!ready || start.busy} onClick={() => void request()}>
          {start.busy ? "Requesting…" : "Request invoice"}
        </button>
        <span className="small muted">
          Asks the seller for a Lightning invoice. Nothing is paid until you pay that invoice from your own wallet.
        </span>
      </div>
    </Panel>
  );
}

function SellerPanel({ offer, now }: { offer: MarketOffer; now: number }) {
  const o = offer.event.offer;
  const profile = offer.seller_profile;
  const name = profileName(profile);
  return (
    <Panel title="Seller">
      <div className="stack-sm">
        {name ? <p className="strong">{name}</p> : <p className="muted">No profile name</p>}
        {profile?.about ? <p className="prose">{profile.about}</p> : null}
      </div>
      <Callout tone={offer.seller_link === "claimed" ? "warn" : "info"}>
        <p className="callout-title">{SELLER_LINK_TEXT[offer.seller_link]}</p>
        <p className="small">{SELLER_LINK_CAVEAT}</p>
      </Callout>
      <Facts>
        <Fact label="Seller identity">
          <Copyable value={keyForDisplay(o.seller_pubkey)} what="seller identity" />
        </Fact>
        {profile?.nip05 ? (
          <Fact label="Address the profile claims">
            {profile.nip05}
            <span className="sub">Stated by the profile. Not verified by this application.</span>
          </Fact>
        ) : null}
        {profile ? (
          <Fact label="Profile updated">
            <When at={profile.updated_at} now={now} />
          </Fact>
        ) : null}
      </Facts>
    </Panel>
  );
}

function ListingPanel({ offer, now }: { offer: MarketOffer; now: number }) {
  const o = offer.event.offer;
  return (
    <Panel title="Listing">
      <Facts>
        <Fact label="Availability">
          <Badge tone={AVAILABILITY_TONE[offer.availability]}>{AVAILABILITY_LABEL[offer.availability]}</Badge>
        </Fact>
        <Fact label="Network">{o.network === "testnet" ? "Testnet" : "Regtest"}</Fact>
        <Fact label="Price per unit">{formatSatsPerUnit(offer.sats_per_unit)}</Fact>
        <Fact label="Quantity">{formatQuantityRange(o.asset_min_amount, o.asset_max_amount)}</Fact>
        <Fact label="Price range">
          {offer.min_price_sats === null || offer.max_price_sats === null
            ? "unknown"
            : offer.min_price_sats === offer.max_price_sats
              ? formatSats(offer.min_price_sats)
              : `${formatSats(offer.min_price_sats)} to ${formatSats(offer.max_price_sats)}`}
        </Fact>
        <Fact label="Bundled EVR">{formatQuantity(o.evr_bundle_amount)} EVR per purchase</Fact>
        <Fact label="Provider fee">{o.fee_type === "absolute" ? formatSats(o.fee) : `${o.fee}% of the price`}</Fact>
        <Fact label="Expires">
          {offer.event.expires_at === null ? "No expiry set" : <When at={offer.event.expires_at} now={now} />}
        </Fact>
        <Fact label="Last refreshed">
          <When at={offer.event.created_at} now={now} />
        </Fact>
        <Fact label="Publisher key">
          <Copyable value={keyForDisplay(offer.event.publisher)} what="publisher key" />
          <span className="sub">The key that signed this listing and receives requests.</span>
        </Fact>
        <Fact label="Published with">{offer.event.client ?? "not stated"}</Fact>
        <Fact label="Listing ID">
          <Copyable value={o.offer_id} what="listing ID" />
        </Fact>
      </Facts>
    </Panel>
  );
}

export default function OfferDetails({ publisher, offerId }: { publisher: string; offerId: string }) {
  const offers = useLoad((b) => b.listOffers(), [], { on: ["market"], everyMs: 30_000 });
  const now = useNow();
  const offer = offers.data?.find((o) => o.event.publisher === publisher && o.event.offer.offer_id === offerId);

  return (
    <div className="stack">
      <PageHeader title={offer ? offer.event.offer.asset_name : "Offer details"} lead={offer ? "Offer details" : undefined} />

      {offers.error ? (
        <ErrorNote
          error={offers.error}
          onRetry={offers.reload}
          prefix={offers.data ? "This listing could not be refreshed and may be out of date" : "This listing could not be loaded"}
        />
      ) : null}

      {offers.data === undefined ? (
        offers.error ? null : (
          <Loading what="listing" />
        )
      ) : !offer ? (
        <Callout tone="warn" title="This listing is no longer being shown by your relays">
          <p>It may have been replaced, withdrawn or expired. Go back to the list to see what is available now.</p>
        </Callout>
      ) : (
        <>
          {offer.mine ? (
            <Callout tone="info" title="This is your own listing">
              <p>You cannot buy from yourself. Manage this listing on the Sell screen.</p>
            </Callout>
          ) : null}
          {BLOCKED_REASON[offer.availability] ? (
            <Callout tone="warn" title={`${AVAILABILITY_LABEL[offer.availability]}`}>
              <p>{BLOCKED_REASON[offer.availability]}</p>
            </Callout>
          ) : null}
          {offer.availability === "stale" && !offer.mine ? (
            <Callout tone="warn" title="Not refreshed recently">
              <p>{STALE_WARNING}</p>
            </Callout>
          ) : null}

          <div className="cols">
            <div className="stack">
              <OrderForm offer={offer} />
              {offer.mine ? null : <SuggestPrice asset={offer.event.offer.asset_name} listedAt={offer.sats_per_unit} />}
            </div>
            <div className="stack">
              <SellerPanel offer={offer} now={now} />
              <ListingPanel offer={offer} now={now} />
            </div>
          </div>
        </>
      )}
    </div>
  );
}
