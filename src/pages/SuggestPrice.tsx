// A buyer's price suggestions: public notes saying what they would pay.
//
// Shown in two places: on the Buy screen for any asset, and on a listing for
// that listing's asset. Nothing here moves money or commits anyone.

import { useState } from "react";
import type { MarketSuggestion, PriceSuggestion } from "../api/types";
import { Badge, Callout, ErrorNote, Field, Panel } from "../components/ui";
import { formatAge, formatQuantity, formatSatsPerUnit } from "../lib/format";
import {
  checkSuggestionForm,
  suggestionSatsPerUnit,
  suggestionsForAsset,
  type SuggestionForm,
  type SuggestionValues,
} from "../lib/suggestions";
import { useAction, useBackend, useLoad } from "../state/services";

function OwnSuggestion({ wish, busy, onStop }: { wish: PriceSuggestion; busy: boolean; onStop: () => void }) {
  return (
    <li className="own-suggestion">
      <span>
        <strong>
          {formatQuantity(wish.qty)} {wish.coin}
        </strong>{" "}
        at {formatSatsPerUnit(suggestionSatsPerUnit(wish))} per unit
      </span>
      <button type="button" className="btn btn-small" disabled={busy} onClick={onStop} aria-label={`Stop asking for ${wish.coin}`}>
        Stop asking
      </button>
    </li>
  );
}

/** What everyone is currently asking for one asset, highest price first. */
function AssetSuggestions({ asset, all }: { asset: string; all: MarketSuggestion[] }) {
  const rows = suggestionsForAsset(all, asset);
  if (rows.length === 0) return <p className="small muted">Nobody is asking for {asset} on your relays right now.</p>;
  return (
    <div className="chan-scroll">
      <table className="chan-table">
        <thead>
          <tr>
            <th scope="col">Suggested price per unit</th>
            <th scope="col" className="num">Quantity</th>
            <th scope="col" className="num">Asking for</th>
          </tr>
        </thead>
        <tbody>
          {rows.map((s) => (
            <tr key={s.publisher}>
              <td>
                {formatSatsPerUnit(s.sats_per_unit)} {s.mine ? <Badge tone="neutral">Yours</Badge> : null}
              </td>
              <td className="num">{formatQuantity(s.suggestion.qty)}</td>
              <td className="num">
                {formatAge(s.asked_secs ?? s.age_secs)}
                <span className="cell-sub">refreshed {formatAge(s.age_secs)} ago</span>
              </td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

/**
 * Publish, replace and withdraw this application's price suggestions.
 * With `asset`, everything is about that one asset (a listing's screen), and
 * `listedAt` is the listing's own price for comparison. Without it, any asset
 * can be named and every suggestion of the user's is listed (the Buy screen).
 */
export function SuggestPrice({ asset, listedAt }: { asset?: string; listedAt?: number }) {
  const backend = useBackend();
  const suggestions = useLoad((b) => b.listPriceSuggestions(), [], { on: ["market"], everyMs: 60_000 });
  const [form, setForm] = useState<SuggestionForm>({ asset: asset ?? "", price: "", quantity: "1" });
  const [touched, setTouched] = useState(false);
  // What the last publish did, until the form changes.
  const [sent, setSent] = useState<{ accepted: number; replaced: boolean } | null>(null);

  const publish = useAction((v: SuggestionValues) => backend.publishPriceSuggestion(v.asset, v.satsPerUnit, v.quantity));
  const stop = useAction((coin: string) => backend.clearPriceSuggestion(coin));

  // A backend older than this screen answers with a single suggestion or none.
  const stored: PriceSuggestion[] | PriceSuggestion | null | undefined = suggestions.data?.mine;
  const everything = Array.isArray(stored) ? stored : stored ? [stored] : [];
  const mine = asset === undefined ? everything : everything.filter((m) => m.coin === asset);
  const maxOwn = suggestions.data?.max_own ?? null;
  const named = asset ?? form.asset.trim();
  const existing = everything.some((m) => m.coin === named);
  const full = maxOwn !== null && everything.length >= maxOwn && !existing;

  const checked = checkSuggestionForm({ ...form, asset: named });
  const errors = touched ? checked.errors : {};

  function set(key: keyof SuggestionForm, value: string) {
    setForm((f) => ({ ...f, [key]: value }));
    setSent(null);
    publish.clearError();
  }

  async function broadcast() {
    setTouched(true);
    if (!checked.values) return;
    setSent(null);
    const result = await publish.run(checked.values);
    if (result.ok) {
      setSent({ accepted: result.value, replaced: existing });
      suggestions.reload();
    }
  }

  async function withdraw(coin: string) {
    setSent(null);
    const result = await stop.run(coin);
    if (result.ok) suggestions.reload();
  }

  return (
    <Panel title={asset === undefined ? "Tell sellers what you would pay" : `Suggest a price for ${asset}`}>
      {asset === undefined ? (
        <p>
          Nothing listed at a price you like? You can publish a price suggestion: an asset, a price and a quantity. It is
          a public note on your relays, not an offer. It commits you to nothing, nothing is reserved or paid, and no
          seller has to answer it.
        </p>
      ) : (
        <p>
          {listedAt !== undefined ? `This listing asks ${formatSatsPerUnit(listedAt)} per unit. ` : ""}
          If you would buy at a different price, you can say so with a price suggestion. It is a public note on your
          relays, not an offer and not a message to this seller: it commits you to nothing, and no seller has to answer
          it.
        </p>
      )}
      <p className="small muted">
        One suggestion per asset{maxOwn !== null ? `, up to ${maxOwn} assets at once` : ""}. Each is published under its
        own key, used only for that, separate from your identity and your purchases, and is sent again every five
        minutes while the application is open. Others stop seeing it about 15 minutes after you stop asking or close the
        application. Sellers using this application see suggestions on their Sell screen; other software may not show
        them.
      </p>

      {suggestions.error ? (
        <ErrorNote error={suggestions.error} onRetry={suggestions.reload} prefix="Price suggestions could not be read" />
      ) : null}

      {asset !== undefined && suggestions.data ? <AssetSuggestions asset={asset} all={suggestions.data.all} /> : null}

      {mine.length > 0 ? (
        <div className="stack-sm">
          <p className="strong">You are asking for</p>
          <ul className="own-suggestions">
            {mine.map((wish) => (
              <OwnSuggestion key={wish.coin} wish={wish} busy={stop.busy || publish.busy} onStop={() => void withdraw(wish.coin)} />
            ))}
          </ul>
        </div>
      ) : null}
      {stop.error ? (
        <Callout tone="danger" title="The suggestion could not be withdrawn" announce>
          <p>{stop.error}</p>
        </Callout>
      ) : null}

      <div className={`filters filters-suggest${asset === undefined ? "" : " filters-suggest-fixed"}`}>
        {asset === undefined ? (
          <Field label="Asset name" error={errors.asset}>
            {({ id, describedBy, invalid }) => (
              <input id={id} className="input" type="text" value={form.asset} onChange={(e) => set("asset", e.target.value)} aria-describedby={describedBy} aria-invalid={invalid} spellCheck={false} autoComplete="off" />
            )}
          </Field>
        ) : null}
        <Field label={asset === undefined ? "Price per unit" : "Your price per unit"} error={errors.price}>
          {({ id, describedBy, invalid }) => (
            <div className="input-suffix">
              <input id={id} className="input num" type="text" inputMode="decimal" value={form.price} onChange={(e) => set("price", e.target.value)} aria-describedby={describedBy} aria-invalid={invalid} autoComplete="off" />
              <span className="unit">sats</span>
            </div>
          )}
        </Field>
        <Field label="Quantity" error={errors.quantity}>
          {({ id, describedBy, invalid }) => (
            <input id={id} className="input num" type="text" inputMode="decimal" value={form.quantity} onChange={(e) => set("quantity", e.target.value)} aria-describedby={describedBy} aria-invalid={invalid} autoComplete="off" />
          )}
        </Field>
        <button type="button" className="btn btn-primary" disabled={publish.busy || stop.busy || full} onClick={() => void broadcast()}>
          {publish.busy ? "Publishing…" : existing ? "Replace suggestion" : "Publish suggestion"}
        </button>
      </div>
      {existing && asset === undefined ? (
        <p className="small muted">You are already asking for {named}. Publishing replaces that suggestion and leaves the others.</p>
      ) : null}
      {full ? (
        <p className="small muted">You have the most suggestions that can be kept going at once. Stop one to ask for another asset.</p>
      ) : null}

      {publish.error ? (
        <Callout tone="danger" title="The suggestion was not published" announce>
          <p>{publish.error}</p>
        </Callout>
      ) : null}
      {sent === null ? null : sent.accepted === 0 ? (
        <Callout tone="warn" title="No relay accepted it just now" announce>
          <p>
            The suggestion is saved and will be sent again within five minutes while the application stays open. Your
            relay connections are shown on the Dashboard.
          </p>
        </Callout>
      ) : (
        <Callout tone="ok" title={sent.replaced ? "Suggestion replaced" : "Suggestion published"} announce>
          <p>
            Accepted by {sent.accepted} {sent.accepted === 1 ? "relay" : "relays"}.
          </p>
        </Callout>
      )}
    </Panel>
  );
}
