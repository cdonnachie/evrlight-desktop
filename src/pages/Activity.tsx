import type { BuyerSwap, SellerSwap } from "../api/types";
import { ErrorNote, Loading, PageHeader, Segmented, StateBadges } from "../components/ui";
import { formatDateTime, formatQuantity, formatRelative, formatSats } from "../lib/format";
import {
  SELLER_STATE_LABEL,
  buyerStatus,
  invoiceLapsed,
  isBuyerFinished,
  isSellerFinished,
  sellerTone,
  type Tone,
} from "../lib/labels";
import type { Route } from "../state/route";
import { useApp, useLoad, useNow, useViewPreference } from "../state/services";

type RoleFilter = "all" | "buying" | "selling";
type StatusFilter = "all" | "active" | "finished";

interface Item {
  key: string;
  role: "Purchase" | "Sale";
  asset: string;
  quantity: number;
  sats: number;
  label: string;
  tone: Tone;
  attention: string | null;
  finished: boolean;
  hidden: boolean;
  startedAt: number;
  updatedAt: number;
  route: Route;
}

function fromPurchase(s: BuyerSwap, now: number): Item {
  const status = buyerStatus(s, now);
  return {
    key: `p-${s.id}`,
    role: "Purchase",
    asset: s.offer.asset_name,
    quantity: s.quantity,
    sats: s.price.total_sats,
    label: status.label,
    tone: status.tone,
    attention: s.attention,
    // Nothing is being waited on once the invoice has run out, so it is
    // listed with the finished ones even though the app still watches it.
    finished: isBuyerFinished(s.state) || invoiceLapsed(s, now),
    hidden: s.dismissed,
    startedAt: s.created_at,
    updatedAt: s.updated_at,
    route: { page: "purchase", id: s.id },
  };
}

function fromSale(s: SellerSwap): Item {
  return {
    key: `s-${s.id}`,
    role: "Sale",
    asset: s.offer.asset_name,
    quantity: s.quantity,
    sats: s.price_sats,
    label: SELLER_STATE_LABEL[s.state],
    tone: sellerTone(s.state),
    attention: s.attention,
    finished: isSellerFinished(s.state),
    hidden: false,
    startedAt: s.created_at,
    updatedAt: s.updated_at,
    route: { page: "sale", id: s.id },
  };
}

export default function Activity() {
  const { go } = useApp();
  const now = useNow();
  const [role, setRole] = useViewPreference<RoleFilter>("activity.role", "all");
  const [state, setState] = useViewPreference<StatusFilter>("activity.status", "all");

  const swaps = useLoad(
    async (b) => {
      const [purchases, sales] = await Promise.all([b.listPurchases(), b.listSales()]);
      // Described as of the moment they were loaded; reloaded every 15 seconds.
      const loadedAt = Math.floor(Date.now() / 1000);
      return [...purchases.map((p) => fromPurchase(p, loadedAt)), ...sales.map(fromSale)].sort((a, b2) => b2.updatedAt - a.updatedAt);
    },
    [],
    { on: ["swaps"], everyMs: 15_000 },
  );

  const all = swaps.data ?? [];
  const visible = all.filter(
    (item) =>
      (role === "all" || (role === "buying" ? item.role === "Purchase" : item.role === "Sale")) &&
      (state === "all" || (state === "finished" ? item.finished : !item.finished)),
  );

  return (
    <div className="stack">
      <PageHeader title="Activity" lead="Every purchase and sale, most recently changed first. “Last change” is when the application last recorded anything about it, including a retry after a connection problem; it can be later than the outcome." />

      <div className="btn-row">
        <Segmented
          label="Show"
          value={role}
          onChange={setRole}
          options={[
            { value: "all", label: "Purchases and sales" },
            { value: "buying", label: "Purchases" },
            { value: "selling", label: "Sales" },
          ]}
        />
        <Segmented
          label="Progress"
          value={state}
          onChange={setState}
          options={[
            { value: "all", label: "Any" },
            { value: "active", label: "In progress" },
            { value: "finished", label: "Finished" },
          ]}
        />
      </div>

      {swaps.error ? (
        <ErrorNote
          error={swaps.error}
          onRetry={swaps.reload}
          prefix={swaps.data ? "The list could not be refreshed and may be out of date" : "Purchases and sales could not be loaded"}
        />
      ) : null}

      {swaps.data === undefined ? (
        swaps.error ? null : (
          <Loading what="purchases and sales" />
        )
      ) : (
        <div className="rows rows-activity">
          <div className="row-head" aria-hidden="true">
            <span>Type</span>
            <span>Asset</span>
            <span className="right">Quantity</span>
            <span className="right">Price</span>
            <span>Status</span>
            <span className="right">Started</span>
            <span className="right">Last change</span>
          </div>
          {visible.length === 0 ? (
            <p className="empty">
              {all.length === 0
                ? "No purchases or sales yet. Start with Buy or Sell in the sidebar."
                : "Nothing matches these filters."}
            </p>
          ) : (
            <ul>
              {visible.map((item) => (
                <li key={item.key}>
                  <button type="button" className="row" onClick={() => go(item.route)}>
                    <span>
                      {item.role}
                      {item.hidden ? <span className="cell-sub">Hidden</span> : null}
                    </span>
                    <span className="cell-main">{item.asset}</span>
                    <span className="num right">
                      <span className="sr-only">Quantity </span>
                      {formatQuantity(item.quantity)}
                    </span>
                    <span className="num right">{formatSats(item.sats)}</span>
                    <span>
                      <StateBadges label={item.label} tone={item.tone} attention={item.attention} />
                    </span>
                    <span className="num right small">
                      <span className="sr-only">Started </span>
                      {formatDateTime(item.startedAt)}
                    </span>
                    <span className="num right small">
                      <span className="sr-only">Last change </span>
                      {formatDateTime(item.updatedAt)}
                      <span className="cell-sub">{formatRelative(item.updatedAt, now)}</span>
                    </span>
                  </button>
                </li>
              ))}
            </ul>
          )}
        </div>
      )}
    </div>
  );
}
