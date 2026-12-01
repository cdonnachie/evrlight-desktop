import { Fragment, useEffect, useState } from "react";
import type { Listing, ListingPreflight, MarketSuggestion, NewListing, SellerSwap, WalletAssets } from "../api/types";
import {
  Badge,
  Callout,
  Check,
  CopyButton,
  ErrorNote,
  Field,
  Loading,
  PageHeader,
  Panel,
  StateBadges,
} from "../components/ui";
import { buyLink } from "../lib/buyLink";
import {
  formatAge,
  formatBaseUnits,
  formatDateTime,
  formatInteger,
  formatQuantity,
  formatQuantityRange,
  formatRelative,
  formatSats,
  formatSatsPerUnit,
  parseDecimal,
  parseWholeNumber,
} from "../lib/format";
import {
  LISTING_STATUS_LABEL,
  LISTING_STATUS_TONE,
  SELLER_STATE_LABEL,
  listingIsPutAway,
  saleIsPutAway,
  sellerTone,
} from "../lib/labels";
import { keyForDisplay, shortKey } from "../lib/offers";
import { limitReason, needsRoomToReceive } from "../lib/selling";
import { SUGGESTION_EVR, listingFromSuggestion, sortSuggestions, type ListingPrefill } from "../lib/suggestions";
import { useAction, useApp, useBackend, useLoad, useNow, useViewPreference } from "../state/services";

const STAY_ONLINE =
  "Your computer, Evrmore node and Lightning node must stay on and connected while a listing is active and until every sale has finished. Closing the window no longer stops that: the application keeps running in the tray, and while a swap is in flight it asks Windows not to idle into sleep. Neither of those helps if the computer is put to sleep, shut down, or loses its connection, which can prevent a payment from being collected or an asset from being reclaimed in time. Listings stay visible on relays for a while after you go offline.";

const VALIDITY: { value: string; label: string; secs: number | null }[] = [
  { value: "3600", label: "1 hour", secs: 3600 },
  { value: "21600", label: "6 hours", secs: 21_600 },
  { value: "86400", label: "24 hours", secs: 86_400 },
  { value: "604800", label: "7 days", secs: 604_800 },
  { value: "none", label: "Until withdrawn", secs: null },
];

interface FormState {
  asset: string;
  min: string;
  max: string;
  price: string;
  bundle: string;
  bundlePrice: string;
  validity: string;
  referencePage: boolean;
  announce: boolean;
}

const EMPTY_FORM: FormState = {
  asset: "",
  min: "1",
  max: "1",
  price: "",
  bundle: "1",
  bundlePrice: "1",
  validity: "86400",
  referencePage: true,
  announce: false,
};

interface Parsed {
  listing: NewListing | null;
  errors: Partial<Record<"asset" | "min" | "max" | "price" | "bundle" | "bundlePrice", string>>;
}

function parseForm(form: FormState): Parsed {
  const errors: Parsed["errors"] = {};
  if (!form.asset) errors.asset = "Choose an asset.";

  const min = parseDecimal(form.min);
  if (min === null || min <= 0) errors.min = "Enter a quantity above zero.";
  const max = parseDecimal(form.max);
  if (max === null || max <= 0) errors.max = "Enter a quantity above zero.";
  else if (min !== null && max < min) errors.max = "Must be at least the smallest quantity.";

  const price = parseDecimal(form.price);
  if (form.price.trim() === "") errors.price = "Enter a price.";
  else if (price === null || price <= 0) errors.price = "Enter a price above zero, in sats.";

  const bundle = parseDecimal(form.bundle);
  if (bundle === null) errors.bundle = "Enter an amount of EVR.";

  const bundlePrice = parseWholeNumber(form.bundlePrice);
  if (bundlePrice === null) errors.bundlePrice = "Enter a whole number of sats.";

  if (Object.keys(errors).length > 0 || min === null || max === null || price === null || bundle === null || bundlePrice === null) {
    return { listing: null, errors };
  }
  const validity = VALIDITY.find((v) => v.value === form.validity);
  return {
    errors,
    listing: {
      asset_name: form.asset,
      min_quantity: min,
      max_quantity: max,
      sats_per_unit: price,
      evr_bundle_amount: bundle,
      evr_bundle_price_sats: bundlePrice,
      reference_page_compatible: form.referencePage,
      valid_for_secs: validity ? validity.secs : null,
      announce: form.announce,
    },
  };
}

function WalletSummary({ wallet }: { wallet: WalletAssets }) {
  return (
    <Panel title="Wallet (Evrmore Core)">
      <dl className="balance-list">
        <dt>EVR</dt>
        <dd>{formatBaseUnits(wallet.evr_balance)}</dd>
        {wallet.assets.map((a) => (
          <Fragment key={a.name}>
            <dt>{a.name}</dt>
            <dd>{formatBaseUnits(a.amount)}</dd>
          </Fragment>
        ))}
      </dl>
      {wallet.assets.length === 0 ? <p className="muted">This wallet holds no assets, so there is nothing to list.</p> : null}
      <p className="small muted">Balances as reported by your Evrmore Core wallet.</p>
    </Panel>
  );
}

function PreflightResult({ result, asset }: { result: ListingPreflight; asset: string }) {
  return (
    <div className="stack-sm" role="status">
      <dl className="quote-lines">
        <dt>{asset} in the wallet</dt>
        <dd>{formatBaseUnits(result.asset_balance)}</dd>
        <dt>EVR in the wallet</dt>
        <dd>{formatBaseUnits(result.evr_balance)}</dd>
        <dt>A buyer would pay at least</dt>
        <dd>{formatSats(result.min_price_sats)}</dd>
        <dt>A buyer would pay at most</dt>
        <dd>{formatSats(result.max_price_sats)}</dd>
        <dt>Estimated network fee for each deposit</dt>
        <dd>{formatBaseUnits(result.estimated_deposit_fee)} EVR</dd>
        <dt>Lightning can take in one payment</dt>
        <dd>{result.capacity === null ? "not readable with this macaroon" : formatSats(result.capacity.largest_single_sats)}</dd>
        <dt>Most this listing could sell right now</dt>
        <dd>{formatSats(result.sellable_sats)}</dd>
      </dl>
      {result.warnings.length === 0 ? (
        <p className="inline-ok">No warnings.</p>
      ) : (
        result.warnings.map((w) => (
          <Callout key={w} tone="warn">
            <p>{w}</p>
          </Callout>
        ))
      )}
    </div>
  );
}

/** The exact words of the note, fetched from the backend so that what is shown is what would be sent. */
function AnnouncementPreview({ listing }: { listing: NewListing | null }) {
  // Keyed on the values the words depend on, not on the object, which is rebuilt on every render.
  const key = listing ? [listing.asset_name, listing.min_quantity, listing.max_quantity, listing.sats_per_unit].join("|") : "";
  const preview = useLoad((b) => (listing ? b.previewListingAnnouncement(listing) : Promise.resolve(null)), [key]);
  return (
    <div className="stack-sm">
      <p className="small">
        The note is signed by your Nostr identity and shown by ordinary Nostr clients on your relays, in feeds and on
        your profile. It is posted once, when the listing is published. It lapses with the listing where relays honour
        that, and withdrawing the listing asks relays to delete it, but a note that has been read or copied cannot be
        taken back.
      </p>
      {listing === null ? (
        <p className="small muted">Fill in the asset, quantities and price to see the note.</p>
      ) : preview.error ? (
        <p className="inline-error">{preview.error}</p>
      ) : preview.data ? (
        <blockquote className="note-preview" aria-label="The note that would be published">
          {preview.data}
        </blockquote>
      ) : (
        <p className="small muted">Preparing the note…</p>
      )}
    </div>
  );
}

function NewListingForm({
  wallet,
  prefill,
  onPublished,
}: {
  wallet: WalletAssets;
  /** Values taken from a buyer's suggestion, when the seller asked to start from one. */
  prefill: ListingPrefill | null;
  onPublished: () => void;
}) {
  const backend = useBackend();
  const [form, setForm] = useState<FormState>(() => ({ ...EMPTY_FORM, asset: wallet.assets[0]?.name ?? "" }));
  const [touched, setTouched] = useState(false);
  const [preflight, setPreflight] = useState<ListingPreflight | null>(null);
  const [published, setPublished] = useState<Listing | null>(null);
  const [fromSuggestion, setFromSuggestion] = useState(false);

  const check = useAction((listing: NewListing) => backend.preflightListing(listing));
  const publish = useAction((listing: NewListing) => backend.createListing(listing));

  // A suggestion was chosen further down: start the form from it. Nothing is
  // checked or published until the seller presses a button here.
  const { clearError: clearCheckError } = check;
  const { clearError: clearPublishError } = publish;
  useEffect(() => {
    if (!prefill) return;
    setForm((f) => ({ ...f, asset: prefill.asset, price: prefill.price, min: "1", max: prefill.max }));
    setFromSuggestion(true);
    setTouched(false);
    setPreflight(null);
    setPublished(null);
    clearCheckError();
    clearPublishError();
    document.getElementById("new-listing")?.scrollIntoView({ block: "start" });
  }, [prefill, clearCheckError, clearPublishError]);

  // The wallet's holdings can change while this form is open (an asset is
  // issued, or the last of one is sold). The asset in effect is always one
  // the wallet holds now: the chosen one if it is still there, otherwise the
  // first. Without this the list could show an asset that was never chosen.
  const asset = wallet.assets.some((a) => a.name === form.asset) ? form.asset : (wallet.assets[0]?.name ?? "");
  const parsed = parseForm({ ...form, asset });
  const errors = touched ? parsed.errors : {};
  const held = wallet.assets.find((a) => a.name === asset);

  function set<K extends keyof FormState>(key: K, value: FormState[K]) {
    setForm((f) => ({ ...f, [key]: value }));
    // Anything shown below describes the previous values; remove it.
    setPreflight(null);
    setPublished(null);
    check.clearError();
    publish.clearError();
  }

  async function runCheck() {
    setTouched(true);
    if (!parsed.listing) return;
    setPreflight(null);
    const result = await check.run(parsed.listing);
    if (result.ok) setPreflight(result.value);
  }

  async function runPublish() {
    setTouched(true);
    if (!parsed.listing) return;
    setPublished(null);
    const result = await publish.run(parsed.listing);
    if (result.ok) {
      setPublished(result.value);
      setPreflight(null);
      setFromSuggestion(false);
      // A public note is asked for one listing at a time, never by leftover form state.
      setForm((f) => ({ ...f, announce: false }));
      onPublished();
    }
  }

  const noAssets = wallet.assets.length === 0;

  return (
    <Panel title="New listing" id="new-listing">
      {fromSuggestion ? (
        <Callout tone="info" title="Started from a buyer's suggestion" announce>
          <p>
            The asset, price and largest quantity below come from the suggestion. Check every value. Nothing is
            published until you press “Publish listing”, and the buyer who made the suggestion is not obliged to buy.
          </p>
        </Callout>
      ) : null}
      <div className="form-grid">
        <Field
          label="Asset"
          error={errors.asset}
          hint={held ? `The wallet holds ${formatBaseUnits(held.amount)}.` : undefined}
          className="span-2"
        >
          {({ id, describedBy }) => (
            <select
              id={id}
              className="select"
              value={asset}
              disabled={noAssets}
              aria-describedby={describedBy}
              onChange={(e) => set("asset", e.target.value)}
            >
              {noAssets ? <option value="">No assets in the wallet</option> : null}
              {wallet.assets.map((a) => (
                <option key={a.name} value={a.name}>
                  {a.name}
                </option>
              ))}
            </select>
          )}
        </Field>

        <Field label="Smallest quantity per sale" error={errors.min}>
          {({ id, describedBy, invalid }) => (
            <input id={id} className="input num" type="text" inputMode="decimal" autoComplete="off" value={form.min} aria-describedby={describedBy} aria-invalid={invalid} onChange={(e) => set("min", e.target.value)} />
          )}
        </Field>
        <Field label="Largest quantity per sale" error={errors.max}>
          {({ id, describedBy, invalid }) => (
            <input id={id} className="input num" type="text" inputMode="decimal" autoComplete="off" value={form.max} aria-describedby={describedBy} aria-invalid={invalid} onChange={(e) => set("max", e.target.value)} />
          )}
        </Field>

        <Field label="Price per unit" error={errors.price} className="span-2">
          {({ id, describedBy, invalid }) => (
            <div className="input-suffix">
              <input id={id} className="input num" type="text" inputMode="decimal" autoComplete="off" value={form.price} aria-describedby={describedBy} aria-invalid={invalid} onChange={(e) => set("price", e.target.value)} />
              <span className="unit">sats</span>
            </div>
          )}
        </Field>

        <Field
          label="EVR bundled with each sale"
          error={errors.bundle}
          hint="Sent to the buyer with the asset. It pays their network fee for claiming."
        >
          {({ id, describedBy, invalid }) => (
            <div className="input-suffix">
              <input id={id} className="input num" type="text" inputMode="decimal" autoComplete="off" value={form.bundle} aria-describedby={describedBy} aria-invalid={invalid} onChange={(e) => set("bundle", e.target.value)} />
              <span className="unit">EVR</span>
            </div>
          )}
        </Field>
        <Field label="Price for the bundled EVR" error={errors.bundlePrice}>
          {({ id, describedBy, invalid }) => (
            <div className="input-suffix">
              <input id={id} className="input num" type="text" inputMode="numeric" autoComplete="off" value={form.bundlePrice} aria-describedby={describedBy} aria-invalid={invalid} onChange={(e) => set("bundlePrice", e.target.value)} />
              <span className="unit">sats</span>
            </div>
          )}
        </Field>

        <Field label="Listing stays valid for" className="span-2">
          {({ id }) => (
            <select id={id} className="select" value={form.validity} onChange={(e) => set("validity", e.target.value)}>
              {VALIDITY.map((v) => (
                <option key={v.value} value={v.value}>
                  {v.label}
                </option>
              ))}
            </select>
          )}
        </Field>

        <div className="span-2">
          <Check checked={form.referencePage} onChange={(v) => set("referencePage", v)}>
            Also show on the reference EvrLight buyer page (adds a 1 sat fee; that page ignores zero-fee listings)
          </Check>
        </div>

        <div className="span-2 stack-sm">
          <Check checked={form.announce} onChange={(v) => set("announce", v)}>
            Also announce this listing in a public note, visible in ordinary Nostr clients
          </Check>
          {form.announce ? <AnnouncementPreview listing={parsed.listing} /> : null}
        </div>
      </div>

      <div className="btn-row">
        <button type="button" className="btn" disabled={noAssets || check.busy || publish.busy} onClick={() => void runCheck()}>
          {check.busy ? "Checking…" : "Check"}
        </button>
        <button type="button" className="btn btn-primary" disabled={noAssets || publish.busy || check.busy} onClick={() => void runPublish()}>
          {publish.busy ? "Publishing…" : "Publish listing"}
        </button>
      </div>

      {check.error ? (
        <Callout tone="danger" title="The check did not pass" announce>
          <p>{check.error}</p>
        </Callout>
      ) : null}
      {preflight ? <PreflightResult result={preflight} asset={asset} /> : null}

      {publish.error ? (
        <Callout tone="danger" title="The listing was not published" announce>
          <p>{publish.error}</p>
        </Callout>
      ) : null}
      {published ? (
        <Callout tone="ok" title="Listing published" announce>
          <p>
            {published.asset_name} at {formatSatsPerUnit(published.sats_per_unit)} per unit. It is in “Your listings”
            below.
            {published.announce
              ? published.announcement_id
                ? " The public note announcing it has been published."
                : " The public note announcing it has not been accepted by a relay yet; it is tried again while the application runs."
              : ""}
          </p>
        </Callout>
      ) : null}
    </Panel>
  );
}

function ListingRow({ listing, now, onChanged }: { listing: Listing; now: number; onChanged: () => void }) {
  const backend = useBackend();
  const [asking, setAsking] = useState(false);
  const withdraw = useAction(async () => {
    await backend.cancelListing(listing.id);
    onChanged();
  });
  const canWithdraw = listing.status === "active" || listing.status === "paused";
  // While a listing is open, anyone can buy it from the reference buyer page
  // without installing this application. Only offered for listings that are
  // actually open, so the link never points at nothing.
  const link = canWithdraw ? buyLink(listing.network, listing.asset_name, listing.seller_pubkey) : null;
  return (
    <li>
      <div className="row">
        <span className="cell-main">
          {listing.asset_name}
          {listing.announcement_id ? (
            <span className="cell-sub">
              {listing.announcement_retracted ? "Public note taken down" : "Announced in a public note"}
            </span>
          ) : null}
        </span>
        <span>
          <Badge tone={LISTING_STATUS_TONE[listing.status]}>{LISTING_STATUS_LABEL[listing.status]}</Badge>
        </span>
        <span className="num right">{formatSatsPerUnit(listing.sats_per_unit)}</span>
        <span className="num right">{formatQuantityRange(listing.min_quantity, listing.max_quantity)}</span>
        <span className="num right">{formatInteger(listing.sales_completed)}</span>
        <span className="small">
          {listing.last_published_at === null ? (
            <span className="muted">Not published yet</span>
          ) : (
            <>
              {formatRelative(listing.last_published_at, now)}
              <span className="cell-sub">
                {listing.expires_at === null ? "No expiry" : `Expires ${formatDateTime(listing.expires_at)}`}
              </span>
            </>
          )}
        </span>
        <span className="right">
          {link ? (
            <CopyButton value={link} label="Copy buy link" what={`to buy ${listing.asset_name} on the EvrLight buyer page`} />
          ) : null}
          {canWithdraw ? (
            <button type="button" className="btn btn-small" disabled={asking || withdraw.busy} onClick={() => setAsking(true)}>
              {withdraw.busy ? "Withdrawing…" : "Withdraw"}
            </button>
          ) : null}
        </span>
        {listing.note ? <p className="row-note">{listing.note}</p> : null}
        {asking ? (
          <div className="row-note btn-row" role="group" aria-label={`Withdraw the ${listing.asset_name} listing`}>
            <span>Withdraw this listing? Sales already under way continue.</span>
            <button
              type="button"
              className="btn btn-small btn-danger"
              autoFocus
              onClick={() => {
                setAsking(false);
                void withdraw.run();
              }}
            >
              Withdraw listing
            </button>
            <button type="button" className="btn btn-small" onClick={() => setAsking(false)}>
              Keep
            </button>
          </div>
        ) : null}
        {withdraw.error ? (
          <p className="row-note inline-error" role="alert">
            {withdraw.error}
          </p>
        ) : null}
      </div>
    </li>
  );
}

/**
 * The figure a seller needs before any other: what a sale could actually
 * bring in today. Three things can hold it back and the smallest one wins,
 * so the limit is named rather than left to be guessed at.
 */
function SellingCapacityPanel() {
  const { go } = useApp();
  const capacity = useLoad((b) => b.sellingCapacity(), [], { on: ["market", "swaps", "status"], everyMs: 30_000 });
  if (capacity.error) {
    return (
      <ErrorNote
        error={capacity.error}
        onRetry={capacity.reload}
        prefix="What you can sell right now could not be worked out"
      />
    );
  }
  if (capacity.data === undefined) return <Loading what="selling capacity" />;
  const node = capacity.data.capacity;
  return (
    <Panel title="What you can sell right now">
      {capacity.data.listings.length === 0 ? (
        <p className="muted">No listing is running, so there is nothing to sell yet.</p>
      ) : (
        <dl className="quote-lines">
          {capacity.data.listings.map((l) => (
            <Fragment key={l.listing_id}>
              <dt>
                {l.asset_name} <span className="muted">— limited by {limitReason(l)}</span>
              </dt>
              <dd>{formatSats(l.sellable_sats)}</dd>
            </Fragment>
          ))}
        </dl>
      )}
      {node === null ? (
        <p className="small muted">
          The macaroon in use cannot read this node's channels, so these figures do not account for Lightning capacity at
          all.
        </p>
      ) : (
        <p className="small muted">
          This node can take {formatSats(node.largest_single_sats)} in one payment
          {node.receivable_sats > node.largest_single_sats
            ? ` (${formatSats(node.receivable_sats)} across ${formatInteger(node.channels)} channels, which only a buyer whose wallet splits payments can use)`
            : ""}
          , and could pay out {formatSats(node.sendable_sats)}.
          {node.unannounced_sats > 0
            ? " Some of that capacity is in channels a payer cannot find on the public network; invoices carry route hints so they can still be reached."
            : ""}
        </p>
      )}
      {needsRoomToReceive(capacity.data) ? (
        <Callout tone="warn" title="Room to receive is what limits your sales">
          <p>
            A buyer can only pay you while the far side of one of your channels holds that much. Every sale moves it to your
            side, so selling without ever spending eventually stops you selling at all. Paying a Lightning invoice out of
            your node moves it back; with the built-in node this application can do that for you.
          </p>
          <div>
            <button type="button" className="btn" onClick={() => go({ page: "settings" })}>
              Open Settings
            </button>
          </div>
        </Callout>
      ) : null}
    </Panel>
  );
}

function Listings({ listings, now, onChanged }: { listings: Listing[]; now: number; onChanged: () => void }) {
  const [hide, setHide] = useViewPreference<boolean>("sell.hidePutAwayListings", true);
  const all = [...listings].sort((a, b) => b.created_at - a.created_at);
  const putAway = all.filter((l) => listingIsPutAway(l.status)).length;
  const sorted = hide ? all.filter((l) => !listingIsPutAway(l.status)) : all;
  return (
    <>
    <div className="list-tools">
      <Check checked={hide} onChange={setHide}>
        Hide withdrawn and expired
      </Check>
      {hide && putAway > 0 ? (
        <span className="small muted" role="status">
          {putAway} hidden.
        </span>
      ) : null}
    </div>
    <div className="rows rows-listings">
      <div className="row-head" aria-hidden="true">
        <span>Asset</span>
        <span>Status</span>
        <span className="right">Price per unit</span>
        <span className="right">Quantity</span>
        <span className="right">Sales</span>
        <span>Last published</span>
        <span />
      </div>
      {sorted.length === 0 ? (
        <p className="empty">
          {all.length === 0 ? "You have no listings. Publish one with the form above." : "No listings are running. The withdrawn and expired ones are hidden."}
        </p>
      ) : (
        <ul>
          {sorted.map((l) => (
            <ListingRow key={l.id} listing={l} now={now} onChanged={onChanged} />
          ))}
        </ul>
      )}
    </div>
    </>
  );
}

function Sales({ sales, now }: { sales: SellerSwap[]; now: number }) {
  const { go } = useApp();
  const [hide, setHide] = useViewPreference<boolean>("sell.hidePutAwaySales", true);
  const all = [...sales].sort((a, b) => b.updated_at - a.updated_at);
  const putAway = all.filter(saleIsPutAway).length;
  const sorted = hide ? all.filter((s) => !saleIsPutAway(s)) : all;
  return (
    <>
    <div className="list-tools">
      <Check checked={hide} onChange={setHide}>
        Hide cancelled
      </Check>
      {hide && putAway > 0 ? (
        <span className="small muted" role="status">
          {putAway} hidden: called off before anything was collected. They are all still under Activity.
        </span>
      ) : null}
    </div>
    <div className="rows rows-sales">
      <div className="row-head" aria-hidden="true">
        <span>Asset</span>
        <span className="right">Quantity</span>
        <span className="right">Price</span>
        <span>Status</span>
        <span className="right">Last change</span>
      </div>
      {sorted.length === 0 ? (
        <p className="empty">
          {all.length === 0 ? "No sales yet. A sale appears here when a buyer takes one of your listings." : "No sales to show. The cancelled ones are hidden."}
        </p>
      ) : (
        <ul>
          {sorted.map((s) => (
            <li key={s.id}>
              <button type="button" className="row" onClick={() => go({ page: "sale", id: s.id })}>
                <span className="cell-main">{s.offer.asset_name}</span>
                <span className="num right">{formatQuantity(s.quantity)}</span>
                <span className="num right">{formatSats(s.price_sats)}</span>
                <span>
                  <StateBadges label={SELLER_STATE_LABEL[s.state]} tone={sellerTone(s.state)} attention={s.attention} />
                </span>
                <span className="num right small">
                  {formatDateTime(s.updated_at)}
                  <span className="cell-sub">{formatRelative(s.updated_at, now)}</span>
                </span>
              </button>
            </li>
          ))}
        </ul>
      )}
    </div>
    </>
  );
}

function SuggestionRow({
  suggestion,
  held,
  onUse,
}: {
  suggestion: MarketSuggestion;
  held: boolean;
  onUse?: (prefill: ListingPrefill) => void;
}) {
  const coin = suggestion.suggestion.coin;
  return (
    <li>
      <div className="row">
        <span className="cell-main">
          {coin}
          {suggestion.mine ? <span className="cell-sub">Your own suggestion</span> : null}
        </span>
        <span className="num right">
          <span className="sr-only">Suggested price per unit </span>
          {formatSatsPerUnit(suggestion.sats_per_unit)}
        </span>
        <span className="num right">
          <span className="sr-only">Quantity </span>
          {formatQuantity(suggestion.suggestion.qty)}
        </span>
        <span title={keyForDisplay(suggestion.publisher)}>
          <span className="sr-only">From key </span>
          {shortKey(suggestion.publisher)}
        </span>
        <span className="num right">
          <span className="sr-only">Asking for </span>
          {formatAge(suggestion.asked_secs ?? suggestion.age_secs)}
          <span className="cell-sub">refreshed {formatAge(suggestion.age_secs)} ago</span>
        </span>
        <span className="right">
          {suggestion.mine ? null : held && onUse ? (
            <button type="button" className="btn btn-small" onClick={() => onUse(listingFromSuggestion(suggestion))}>
              List at this price
            </button>
          ) : (
            <span className="small muted">{coin === SUGGESTION_EVR ? "Assets only" : "Not in your wallet"}</span>
          )}
        </span>
      </div>
    </li>
  );
}

/** Price suggestions seen on the relays. `held` are the assets this wallet could list. */
function BuyerSuggestions({ held, onUse }: { held: string[]; onUse?: (prefill: ListingPrefill) => void }) {
  const suggestions = useLoad((b) => b.listPriceSuggestions(), [], { on: ["market"], everyMs: 60_000 });
  const sorted = suggestions.data ? sortSuggestions(suggestions.data.all, held) : [];
  return (
    <>
      <h2 className="section-title">What buyers are asking for</h2>
      <p className="small muted">
        Price suggestions seen on your relays. Anyone can publish any number of these, under any key, at no cost. They
        are not offers: nobody has committed to buy, and they may not be genuine. “Asking for” is how long the asker says the suggestion has stood; “refreshed” is when their
        application last re-sent it, which it does every few minutes while it is running. To answer one you publish an ordinary
        listing, which anyone may then take.
      </p>
      {suggestions.error ? (
        <ErrorNote error={suggestions.error} onRetry={suggestions.reload} prefix="Price suggestions could not be loaded" />
      ) : null}
      {suggestions.data === undefined ? (
        suggestions.error ? null : (
          <Loading what="price suggestions" />
        )
      ) : (
        <div className="rows rows-suggestions">
          <div className="row-head" aria-hidden="true">
            <span>Asset</span>
            <span className="right">Suggested price</span>
            <span className="right">Quantity</span>
            <span>From key</span>
            <span className="right">Asking for</span>
            <span />
          </div>
          {sorted.length === 0 ? (
            <p className="empty">No buyer is asking for anything right now.</p>
          ) : (
            <ul>
              {sorted.map((s) => (
                <SuggestionRow key={s.publisher} suggestion={s} held={held.includes(s.suggestion.coin)} onUse={onUse} />
              ))}
            </ul>
          )}
        </div>
      )}
    </>
  );
}

function SellReady() {
  const now = useNow();
  const [prefill, setPrefill] = useState<ListingPrefill | null>(null);
  const wallet = useLoad((b) => b.walletAssets(), [], { on: ["status", "swaps"], everyMs: 30_000 });
  const listings = useLoad((b) => b.listListings(), [], { on: ["market", "swaps"], everyMs: 30_000 });
  const sales = useLoad((b) => b.listSales(), [], { on: ["swaps"], everyMs: 15_000 });

  return (
    <>
      <Callout tone="warn" title="Selling only works while this computer stays on">
        <p>{STAY_ONLINE}</p>
      </Callout>

      {wallet.error ? (
        <ErrorNote
          error={wallet.error}
          onRetry={wallet.reload}
          prefix={wallet.data ? "The wallet could not be refreshed. Balances may be out of date" : "The wallet could not be read"}
        />
      ) : null}
      {wallet.data === undefined ? (
        wallet.error ? null : (
          <Loading what="wallet" />
        )
      ) : (
        <div className="cols">
          <NewListingForm wallet={wallet.data} prefill={prefill} onPublished={listings.reload} />
          <WalletSummary wallet={wallet.data} />
        </div>
      )}

      <SellingCapacityPanel />

      <h2 className="section-title">Your listings</h2>
      {listings.error ? <ErrorNote error={listings.error} onRetry={listings.reload} prefix="Your listings could not be loaded" /> : null}
      {listings.data === undefined ? (
        listings.error ? null : (
          <Loading what="listings" />
        )
      ) : (
        <Listings listings={listings.data} now={now} onChanged={listings.reload} />
      )}

      <h2 className="section-title">Sales</h2>
      {sales.error ? <ErrorNote error={sales.error} onRetry={sales.reload} prefix="Sales could not be loaded" /> : null}
      {sales.data === undefined ? (
        sales.error ? null : (
          <Loading what="sales" />
        )
      ) : (
        <Sales sales={sales.data} now={now} />
      )}

      <BuyerSuggestions held={wallet.data?.assets.map((a) => a.name) ?? []} onUse={setPrefill} />
    </>
  );
}

export default function Sell() {
  const { status, statusError, reloadStatus, go } = useApp();

  return (
    <div className="stack">
      <PageHeader title="Sell" />

      {status === undefined ? (
        statusError ? (
          <ErrorNote error={statusError} onRetry={reloadStatus} prefix="The application status could not be read" />
        ) : (
          <Loading what="status" />
        )
      ) : status.sell_blockers.length > 0 ? (
        <>
          <Panel title="Before you can sell">
            <ul className="checklist">
              {status.sell_blockers.map((blocker) => (
                <li key={blocker}>
                  <span className="box" aria-hidden="true" />
                  <span>{blocker}</span>
                </li>
              ))}
            </ul>
            <div>
              <button type="button" className="btn btn-primary" onClick={() => go({ page: "settings" })}>
                Open Settings
              </button>
            </div>
          </Panel>
          <BuyerSuggestions held={[]} />
        </>
      ) : (
        <SellReady />
      )}
    </div>
  );
}
