import { useMemo, useState } from "react";
import type { MarketOffer } from "../api/types";
import { Badge, Check, ErrorNote, Field, Loading, PageHeader } from "../components/ui";
import { formatAge, formatQuantityRange, formatSatsPerUnit, parseDecimal } from "../lib/format";
import { AVAILABILITY_LABEL, AVAILABILITY_TONE, SELLER_LINK_SHORT } from "../lib/labels";
import { filterOffers, sellerName, sortOffers } from "../lib/offers";
import { useApp, useLoad, useViewPreference } from "../state/services";
import { SuggestPrice } from "./SuggestPrice";

function OfferRow({ offer }: { offer: MarketOffer }) {
  const { go } = useApp();
  const o = offer.event.offer;
  return (
    <li>
      <button
        type="button"
        className="row"
        onClick={() => go({ page: "offer", publisher: offer.event.publisher, offerId: o.offer_id })}
      >
        <span className="cell-main">
          {o.asset_name}
          {offer.mine ? <span className="cell-sub">Your listing</span> : null}
        </span>
        <span className="num right">
          <span className="sr-only">Price per unit </span>
          {formatSatsPerUnit(offer.sats_per_unit)}
        </span>
        <span className="num right">
          <span className="sr-only">Quantity </span>
          {formatQuantityRange(o.asset_min_amount, o.asset_max_amount)}
        </span>
        <span>
          <span className="sr-only">Seller </span>
          {sellerName(offer)}
          <span className="cell-sub">{SELLER_LINK_SHORT[offer.seller_link]}</span>
        </span>
        <span>
          <Badge tone={AVAILABILITY_TONE[offer.availability]}>{AVAILABILITY_LABEL[offer.availability]}</Badge>
        </span>
        <span className="num right muted">
          <span className="sr-only">Refreshed </span>
          {formatAge(offer.age_secs)}
          <span className="sr-only"> ago</span>
        </span>
      </button>
    </li>
  );
}

export default function Buy() {
  const offers = useLoad((b) => b.listOffers(), [], { on: ["market"], everyMs: 30_000 });
  const [asset, setAsset] = useState("");
  const [maxPrice, setMaxPrice] = useState("");
  const [seller, setSeller] = useState("");
  const [hideUnavailable, setHideUnavailable] = useViewPreference<boolean>("buy.hideUnavailable", true);

  const maxPriceInvalid = maxPrice.trim() !== "" && parseDecimal(maxPrice) === null;

  const visible = useMemo(
    () =>
      offers.data
        ? sortOffers(filterOffers(offers.data, { asset, maxPrice: maxPriceInvalid ? "" : maxPrice, seller, hideUnavailable }))
        : [],
    [offers.data, asset, maxPrice, maxPriceInvalid, seller, hideUnavailable],
  );

  const total = offers.data?.length ?? 0;
  const filtering = asset.trim() !== "" || maxPrice.trim() !== "" || seller.trim() !== "" || hideUnavailable;

  return (
    <div className="stack">
      <PageHeader
        title="Buy"
        lead="Listings seen on your relays. Choosing one shows the price before anything is requested."
      />

      <div className="filters" role="search" aria-label="Filter listings">
        <Field label="Asset name">
          {({ id }) => (
            <input id={id} className="input" type="text" value={asset} onChange={(e) => setAsset(e.target.value)} spellCheck={false} autoComplete="off" />
          )}
        </Field>
        <Field label="Highest price per unit" error={maxPriceInvalid ? "Enter a number of sats." : null}>
          {({ id, describedBy, invalid }) => (
            <div className="input-suffix">
              <input
                id={id}
                className="input"
                type="text"
                inputMode="decimal"
                value={maxPrice}
                onChange={(e) => setMaxPrice(e.target.value)}
                aria-describedby={describedBy}
                aria-invalid={invalid}
                autoComplete="off"
              />
              <span className="unit">sats</span>
            </div>
          )}
        </Field>
        <Field label="Seller name or key">
          {({ id }) => (
            <input id={id} className="input" type="text" value={seller} onChange={(e) => setSeller(e.target.value)} spellCheck={false} autoComplete="off" />
          )}
        </Field>
        <Check checked={hideUnavailable} onChange={setHideUnavailable}>
          Hide taken, sold, withdrawn and expired
        </Check>
      </div>

      {offers.error ? (
        <ErrorNote
          error={offers.error}
          onRetry={offers.reload}
          prefix={offers.data ? "The list could not be refreshed and may be out of date" : "Listings could not be loaded"}
        />
      ) : null}

      {offers.data === undefined ? (
        offers.error ? null : (
          <Loading what="listings" />
        )
      ) : (
        <>
          <p className="muted small" role="status">
            {filtering ? `Showing ${visible.length} of ${total} listings.` : `${total} ${total === 1 ? "listing" : "listings"}.`}
          </p>
          <div className="rows rows-offers">
            <div className="row-head" aria-hidden="true">
              <span>Asset</span>
              <span className="right">Price per unit</span>
              <span className="right">Quantity</span>
              <span>Seller</span>
              <span>Availability</span>
              <span className="right">Age</span>
            </div>
            {visible.length === 0 ? (
              <p className="empty">
                {total === 0
                  ? "No listings have arrived from your relays yet. Listings appear here as relays deliver them."
                  : "No listings match these filters."}
              </p>
            ) : (
              <ul>
                {visible.map((offer) => (
                  <OfferRow key={`${offer.event.publisher}:${offer.event.offer.offer_id}`} offer={offer} />
                ))}
              </ul>
            )}
          </div>
        </>
      )}

      <SuggestPrice />
    </div>
  );
}
