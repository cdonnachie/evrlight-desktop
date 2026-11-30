import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import type { Backend } from "./api/client";
import type { AppStatus } from "./api/types";
import { ActivityIcon, BuyIcon, DashboardIcon, SellIcon, SettingsIcon } from "./components/icons";
import Activity from "./pages/Activity";
import Buy from "./pages/Buy";
import Dashboard from "./pages/Dashboard";
import OfferDetails from "./pages/OfferDetails";
import Purchase from "./pages/Purchase";
import Sale from "./pages/Sale";
import Sell from "./pages/Sell";
import Settings from "./pages/Settings";
import { isTopLevel, sectionOf, type Route, type Section } from "./state/route";
import { AppStateContext, ServicesProvider, useLoad, type AppState } from "./state/services";

/** Provided only by the development demo backend. Null in the real application. */
export interface DemoControls {
  scenarios: { id: string; label: string }[];
  initialScenario: string;
  setScenario(id: string): void;
}

export default function App({ backend, demo }: { backend: Backend; demo: DemoControls | null }) {
  return (
    <ServicesProvider backend={backend}>
      <Shell demo={demo} />
    </ServicesProvider>
  );
}

function NetworkBand({ status, error }: { status: AppStatus | undefined; error: string | null }) {
  if (status?.network === "testnet") {
    return <div className="band band-testnet">TESTNET — coins and assets here have no real value</div>;
  }
  if (status?.network === "regtest") {
    return <div className="band band-regtest">REGTEST — local development network</div>;
  }
  return (
    <div className="band band-unknown">
      {error ? "Network unknown — the application could not read its own status" : "Loading…"}
    </div>
  );
}

function DemoBand({ demo }: { demo: DemoControls }) {
  const [scenario, setScenario] = useState(demo.initialScenario);
  return (
    <div className="band band-demo">
      <span>DEMO DATA — nothing on this screen is real.</span>
      <label>
        Example state
        <select
          value={scenario}
          onChange={(e) => {
            setScenario(e.target.value);
            demo.setScenario(e.target.value);
          }}
        >
          {demo.scenarios.map((s) => (
            <option key={s.id} value={s.id}>
              {s.label}
            </option>
          ))}
        </select>
      </label>
    </div>
  );
}

interface NavEntry {
  section: Section;
  label: string;
  icon: ReactNode;
}

const NAV: NavEntry[] = [
  { section: "dashboard", label: "Dashboard", icon: <DashboardIcon /> },
  { section: "buy", label: "Buy", icon: <BuyIcon /> },
  { section: "sell", label: "Sell", icon: <SellIcon /> },
  { section: "activity", label: "Activity", icon: <ActivityIcon /> },
  { section: "settings", label: "Settings", icon: <SettingsIcon /> },
];

function Shell({ demo }: { demo: DemoControls | null }) {
  const status = useLoad((b) => b.getStatus(), [], { on: ["status", "swaps"], everyMs: 15_000 });
  const [stack, setStack] = useState<Route[]>([{ page: "dashboard" }]);
  const route = stack[stack.length - 1] ?? { page: "dashboard" };
  const previous = stack.length > 1 ? (stack[stack.length - 2] ?? null) : null;
  const main = useRef<HTMLElement>(null);

  const go = useCallback((next: Route, options?: { replace?: boolean }) => {
    setStack((current) => {
      if (isTopLevel(next)) return [next];
      const base = options?.replace ? current.slice(0, -1) : current;
      return [...base, next].slice(-12);
    });
  }, []);

  const back = useCallback(() => {
    setStack((current) => (current.length > 1 ? current.slice(0, -1) : current));
  }, []);

  const routeKey = JSON.stringify(route);
  useEffect(() => {
    if (main.current) main.current.scrollTop = 0;
  }, [routeKey]);

  const app = useMemo<AppState>(
    () => ({
      status: status.data,
      statusError: status.error,
      reloadStatus: status.reload,
      go,
      back,
      previous,
    }),
    [status.data, status.error, status.reload, go, back, previous],
  );

  const current = sectionOf(route);
  const attention = status.data?.needs_attention ?? 0;
  const active = (status.data?.active_purchases ?? 0) + (status.data?.active_sales ?? 0);

  return (
    <AppStateContext.Provider value={app}>
      <div className="app">
        <NetworkBand status={status.data} error={status.error} />
        {demo ? <DemoBand demo={demo} /> : <div />}
        <div className="shell">
          <nav className="sidebar" aria-label="Main">
            <div className="wordmark">
              EvrLight
              <span>Desktop</span>
            </div>
            {NAV.map((entry) => (
              <button
                key={entry.section}
                type="button"
                className="nav-item"
                aria-current={current === entry.section ? "page" : undefined}
                onClick={() => go({ page: entry.section })}
              >
                {entry.icon}
                <span className="nav-label">{entry.label}</span>
                {entry.section === "dashboard" && attention > 0 ? (
                  <span className="nav-count nav-count-danger">
                    {attention}
                    <span className="sr-only"> need attention</span>
                  </span>
                ) : null}
                {entry.section === "activity" && active > 0 ? (
                  <span className="nav-count">
                    {active}
                    <span className="sr-only"> in progress</span>
                  </span>
                ) : null}
              </button>
            ))}
            <p className="sidebar-foot">{status.data ? `Version ${status.data.version}` : null}</p>
          </nav>
          <main className="main" ref={main}>
            <div className="page" key={routeKey}>
              <Screen route={route} />
            </div>
          </main>
        </div>
      </div>
    </AppStateContext.Provider>
  );
}

function Screen({ route }: { route: Route }) {
  switch (route.page) {
    case "dashboard":
      return <Dashboard />;
    case "buy":
      return <Buy />;
    case "offer":
      return <OfferDetails publisher={route.publisher} offerId={route.offerId} />;
    case "purchase":
      return <Purchase id={route.id} />;
    case "sell":
      return <Sell />;
    case "sale":
      return <Sale id={route.id} />;
    case "activity":
      return <Activity />;
    case "settings":
      return <Settings section={route.section} />;
  }
}
