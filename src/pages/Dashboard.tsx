import type { ReactNode } from "react";
import type { AppStatus, BuyerSwap, SellerSwap, ServiceCheck } from "../api/types";
import { Badge, Callout, Copyable, ErrorNote, Loading, PageHeader, Panel } from "../components/ui";
import { formatBaseUnits, formatDateTime, formatInteger, formatQuantity, formatSats } from "../lib/format";
import { RELAY_STATE_LABEL, RELAY_STATE_TONE, backupSummary, type Tone } from "../lib/labels";
import { useAction, useApp, useBackend, useLoad } from "../state/services";

interface Health {
  label: string;
  tone: Tone;
  /** Whether to offer the way to Settings. */
  fix: boolean;
}

function health(check: ServiceCheck, optionalLabel?: string): Health {
  if (!check.configured) {
    return optionalLabel ? { label: optionalLabel, tone: "neutral", fix: true } : { label: "Not set up", tone: "warn", fix: true };
  }
  return check.ok ? { label: "Working", tone: "ok", fix: false } : { label: "Problem", tone: "danger", fix: true };
}

function yesNo(value: boolean | null, yes: string, no: string): string {
  return value === null ? "unknown" : value ? yes : no;
}

function ServiceRow({
  name,
  state,
  section,
  children,
}: {
  name: string;
  state: Health;
  /** The Settings panel that deals with this row. */
  section?: string;
  children: ReactNode;
}) {
  const { go } = useApp();
  return (
    <li>
      <div className="row">
        <span className="cell-main">{name}</span>
        <span>
          <Badge tone={state.tone}>{state.label}</Badge>
        </span>
        <div className="stack-sm">{children}</div>
        <span>
          {state.fix ? (
            <button type="button" className="btn btn-small" onClick={() => go({ page: "settings", section })}>
              Open Settings
            </button>
          ) : null}
        </span>
      </div>
    </li>
  );
}

function Problem({ check }: { check: ServiceCheck }) {
  return check.error ? <p className="inline-error">{check.error}</p> : null;
}

function Services({ status }: { status: AppStatus }) {
  const { chain, wallet, lightning, relays, identity } = status;
  const connected = relays.filter((r) => r.state === "connected").length;
  const relayHealth: Health =
    relays.length === 0
      ? { label: "None set", tone: "warn", fix: true }
      : connected === relays.length
        ? { label: "Connected", tone: "ok", fix: false }
        : connected === 0
          ? { label: "None connected", tone: "danger", fix: true }
          : { label: `${connected} of ${relays.length} connected`, tone: "warn", fix: true };

  // The built-in Lightning node's wallet has a seed of its own, backed up
  // separately from the application's.
  const builtIn = useLoad((b) => (lightning.managed ? b.managedLndStatus() : Promise.resolve(null)), [lightning.managed], { on: ["status"] });
  const lightningSeed = builtIn.data?.wallet_exists ? builtIn.data.seed_backed_up : null;
  const backup = backupSummary(status.seed_backed_up, lightningSeed);

  return (
    <div className="rows rows-services">
      <ul>
        <ServiceRow name="Evrmore node" state={health(chain)} section="settings-evrmore">
          <p className="mono">{chain.url || "—"}</p>
          <p>
            Block height <span className="num">{chain.height === null ? "unknown" : formatInteger(chain.height)}</span>
            {chain.chain ? <span className="muted"> on {chain.chain}</span> : null}
          </p>
          <p>Address index: {yesNo(chain.address_index, "available", "missing — this node cannot be used")}</p>
          <Problem check={chain} />
        </ServiceRow>

        <ServiceRow name="Evrmore wallet" state={health(wallet, "Not enabled")} section="settings-evrmore">
          {wallet.configured ? (
            <p>
              EVR balance{" "}
              <span className="num">{wallet.evr_balance === null ? "unknown" : `${formatBaseUnits(wallet.evr_balance)} EVR`}</span>
            </p>
          ) : (
            <p className="muted">Not enabled. Only needed to sell.</p>
          )}
          <Problem check={wallet} />
        </ServiceRow>

        <ServiceRow name="Lightning node" state={health(lightning, "Not set up")} section="settings-lightning">
          {lightning.configured ? (
            <>
              <p>
                {lightning.alias ?? (lightning.managed ? "Built-in node" : "Alias unknown")}
                {lightning.network ? <span className="muted"> on {lightning.network}</span> : null}
                {lightning.managed && lightning.alias ? <span className="muted"> (built-in node)</span> : null}
              </p>
              <p>
                Synced: {yesNo(lightning.synced, "yes", "no — still catching up")}
                {lightning.synced === false && lightning.best_header_timestamp !== null ? (
                  <span className="muted"> (has blocks up to {formatDateTime(lightning.best_header_timestamp)})</span>
                ) : null}
              </p>
              <p>
                Can receive:{" "}
                {lightning.capacity === null ? (
                  "not readable with this macaroon"
                ) : (
                  <>
                    <span className="num">{formatSats(lightning.capacity.largest_single_sats)}</span> in one payment
                    {lightning.capacity.receivable_sats > lightning.capacity.largest_single_sats ? (
                      <span className="muted">
                        {" "}
                        ({formatSats(lightning.capacity.receivable_sats)} across {lightning.capacity.channels} channels, which
                        only a buyer that splits payments can use)
                      </span>
                    ) : null}
                  </>
                )}
              </p>
            </>
          ) : (
            <p className="muted">
              {lightning.managed ? "The built-in node is selected but not set up yet." : "Not set up."} Only needed to sell.
            </p>
          )}
          <Problem check={lightning} />
        </ServiceRow>

        <ServiceRow name="Relays" state={relayHealth} section="settings-relays">
          {relays.length === 0 ? <p className="muted">No relays are set, so no listings can be seen or published.</p> : null}
          {relays.map((relay) => (
            <div key={relay.url}>
              <p>
                <span className="mono">{relay.url}</span>{" "}
                <Badge tone={RELAY_STATE_TONE[relay.state]}>{RELAY_STATE_LABEL[relay.state]}</Badge>
              </p>
              {relay.last_error ? <p className="small muted">{relay.last_error}</p> : null}
            </div>
          ))}
        </ServiceRow>

        <ServiceRow
          name="Nostr identity"
          state={identity ? { label: "Present", tone: "ok", fix: false } : { label: "None", tone: "neutral", fix: true }}
          section="settings-identity"
        >
          {identity ? (
            <Copyable value={identity.npub} what="Nostr identity" />
          ) : (
            <p className="muted">None. Only needed to sell; buying does not use it.</p>
          )}
        </ServiceRow>

        <ServiceRow
          name="Backup"
          state={{ label: backup.label, tone: backup.tone, fix: backup.section !== null }}
          section={backup.section ?? undefined}
        >
          {status.seed_backed_up ? (
            <p>This application's recovery seed: you confirmed it is written down.</p>
          ) : (
            <p>
              This application's recovery seed has not been written down yet. Without it, purchases and sales in
              progress cannot be restored. It is under Settings, Backup.
            </p>
          )}
          {lightningSeed === null ? null : lightningSeed ? (
            <p>The built-in Lightning node's 24 words: you confirmed they are written down.</p>
          ) : (
            <p>
              The built-in Lightning node's 24 words have not been written down yet. They restore that wallet's
              on-chain coins. They are under Settings, Lightning node.
            </p>
          )}
          {lightningSeed === null ? null : (
            <p className="small muted">These are two different seeds. Neither one stands in for the other.</p>
          )}
        </ServiceRow>
      </ul>
    </div>
  );
}

type Attention =
  | { role: "purchase"; swap: BuyerSwap; message: string }
  | { role: "sale"; swap: SellerSwap; message: string };

function AttentionList() {
  const { go, status } = useApp();
  const swaps = useLoad(
    async (b) => {
      const [purchases, sales] = await Promise.all([b.listPurchases(), b.listSales()]);
      return { purchases, sales };
    },
    [],
    { on: ["swaps"], everyMs: 15_000 },
  );

  if (swaps.data === undefined) {
    if (swaps.error) return <ErrorNote error={swaps.error} onRetry={swaps.reload} prefix="Purchases and sales could not be loaded" />;
    return (status?.needs_attention ?? 0) > 0 ? <Loading what="items that need attention" /> : null;
  }

  const items: Attention[] = [
    ...swaps.data.purchases
      .filter((s) => s.attention !== null && !s.dismissed)
      .map((swap): Attention => ({ role: "purchase", swap, message: swap.attention ?? "" })),
    ...swaps.data.sales
      .filter((s) => s.attention !== null)
      .map((swap): Attention => ({ role: "sale", swap, message: swap.attention ?? "" })),
  ].sort((a, b) => b.swap.updated_at - a.swap.updated_at);

  return (
    <>
      {swaps.error ? <ErrorNote error={swaps.error} onRetry={swaps.reload} prefix="Could not refresh purchases and sales" /> : null}
      {items.map((item) => (
        <Callout
          key={`${item.role}-${item.swap.id}`}
          tone="danger"
          title={`Action required: ${item.role === "purchase" ? "purchase" : "sale"} of ${formatQuantity(item.swap.quantity)} ${item.swap.offer.asset_name}`}
          action={
            <button
              type="button"
              className="btn"
              onClick={() => go(item.role === "purchase" ? { page: "purchase", id: item.swap.id } : { page: "sale", id: item.swap.id })}
            >
              Open {item.role}
            </button>
          }
        >
          <p>{item.message}</p>
        </Callout>
      ))}
    </>
  );
}

export default function Dashboard() {
  const { status, statusError, reloadStatus, go } = useApp();
  const backend = useBackend();
  const refresh = useAction(async () => {
    await backend.refreshNow();
    reloadStatus();
  });

  return (
    <div className="stack">
      <PageHeader title="Dashboard">
        <button type="button" className="btn" disabled={refresh.busy} onClick={() => void refresh.run()}>
          {refresh.busy ? "Checking…" : "Check connections now"}
        </button>
      </PageHeader>

      {refresh.error ? <ErrorNote error={refresh.error} prefix="The check could not be started" /> : null}
      {statusError ? <ErrorNote error={statusError} onRetry={reloadStatus} prefix="The application status could not be read" /> : null}

      {status && !status.keychain_ok ? (
        <Callout tone="danger" title="The operating system's keychain could not be used">
          <p>Nothing sensitive can be stored until it is available, so keys, passwords and the recovery seed cannot be saved.</p>
        </Callout>
      ) : null}

      <AttentionList />

      {status ? (
        <>
          <div className="cols-three">
            <button type="button" className="tally" onClick={() => go({ page: "activity" })}>
              <strong>{formatInteger(status.active_purchases)}</strong>
              <span>{status.active_purchases === 1 ? "purchase in progress" : "purchases in progress"}</span>
            </button>
            <button type="button" className="tally" onClick={() => go({ page: "activity" })}>
              <strong>{formatInteger(status.active_sales)}</strong>
              <span>{status.active_sales === 1 ? "sale in progress" : "sales in progress"}</span>
            </button>
            <button
              type="button"
              className={`tally${status.needs_attention > 0 ? " tally-danger" : ""}`}
              onClick={() => go({ page: "activity" })}
            >
              <strong>{formatInteger(status.needs_attention)}</strong>
              <span>{status.needs_attention === 1 ? "needs your attention" : "need your attention"}</span>
            </button>
          </div>

          <Panel title="Connections" flush>
            <Services status={status} />
          </Panel>
        </>
      ) : statusError ? null : (
        <Loading what="status" />
      )}
    </div>
  );
}
