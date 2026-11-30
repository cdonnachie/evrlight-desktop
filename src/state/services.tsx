// Access to the backend for components: the Backend itself, one shared
// subscription to its change events, and small hooks for loading and acting.

import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import type { Backend } from "../api/client";
import type { AppStatus, ChangeEvent } from "../api/types";
import { errorText } from "../lib/format";
import type { Route } from "./route";

type ChangeKind = ChangeEvent["what"];
type Listener = (event: ChangeEvent) => void;

interface Services {
  backend: Backend;
  subscribe(listener: Listener): () => void;
}

const ServicesContext = createContext<Services | null>(null);

export function ServicesProvider({ backend, children }: { backend: Backend; children: ReactNode }) {
  const listeners = useRef(new Set<Listener>());

  useEffect(() => {
    let stop: (() => void) | null = null;
    let cancelled = false;
    backend
      .onChange((event) => listeners.current.forEach((l) => l(event)))
      .then((unlisten) => {
        if (cancelled) unlisten();
        else stop = unlisten;
      })
      // Without change events the screens still refresh on their timers.
      .catch(() => undefined);
    return () => {
      cancelled = true;
      stop?.();
    };
  }, [backend]);

  const value = useMemo<Services>(
    () => ({
      backend,
      subscribe(listener) {
        listeners.current.add(listener);
        return () => {
          listeners.current.delete(listener);
        };
      },
    }),
    [backend],
  );

  return <ServicesContext.Provider value={value}>{children}</ServicesContext.Provider>;
}

function useServices(): Services {
  const services = useContext(ServicesContext);
  if (!services) throw new Error("ServicesProvider is missing");
  return services;
}

export function useBackend(): Backend {
  return useServices().backend;
}

export interface Loaded<T> {
  /** The last successful result. Undefined until the first one arrives. */
  data: T | undefined;
  /** Why the latest attempt failed, if it did. `data` may then be out of date. */
  error: string | null;
  loading: boolean;
  reload: () => void;
}

interface LoadOptions {
  /** Re-fetch when the backend reports one of these changed. */
  on?: readonly ChangeKind[];
  /** Also re-fetch on this interval. */
  everyMs?: number | null;
}

/**
 * Fetch something from the backend and keep it fresh. Nothing is invented:
 * until a result arrives `data` is undefined, and a failure is reported.
 */
export function useLoad<T>(
  loader: (backend: Backend) => Promise<T>,
  deps: readonly unknown[],
  options: LoadOptions = {},
): Loaded<T> {
  const { backend, subscribe } = useServices();
  const [state, setState] = useState<{ data: T | undefined; error: string | null; loading: boolean }>({
    data: undefined,
    error: null,
    loading: true,
  });
  const sequence = useRef(0);
  const loaderRef = useRef(loader);
  loaderRef.current = loader;

  const run = useCallback(() => {
    const mine = ++sequence.current;
    loaderRef.current(backend).then(
      (data) => {
        if (sequence.current === mine) setState({ data, error: null, loading: false });
      },
      (e: unknown) => {
        if (sequence.current === mine) setState((s) => ({ data: s.data, error: errorText(e), loading: false }));
      },
    );
  }, [backend]);

  useEffect(() => {
    setState({ data: undefined, error: null, loading: true });
    run();
    return () => {
      sequence.current++;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [run, ...deps]);

  const kinds = (options.on ?? []).join(",");
  useEffect(() => {
    if (!kinds) return;
    const wanted = kinds.split(",");
    return subscribe((event) => {
      if (wanted.includes(event.what)) run();
    });
  }, [kinds, subscribe, run]);

  const everyMs = options.everyMs ?? null;
  useEffect(() => {
    if (!everyMs) return;
    const timer = window.setInterval(run, everyMs);
    return () => window.clearInterval(timer);
  }, [everyMs, run]);

  return { ...state, reload: run };
}

export type ActionResult<R> = { ok: true; value: R } | { ok: false };

export interface Action<A extends unknown[], R> {
  run: (...args: A) => Promise<ActionResult<R>>;
  busy: boolean;
  error: string | null;
  clearError: () => void;
}

/** Wrap a backend call made from a button: tracks "busy" and the error message. */
export function useAction<A extends unknown[], R>(fn: (...args: A) => Promise<R>): Action<A, R> {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const fnRef = useRef(fn);
  fnRef.current = fn;

  const run = useCallback(async (...args: A): Promise<ActionResult<R>> => {
    setBusy(true);
    setError(null);
    try {
      return { ok: true, value: await fnRef.current(...args) };
    } catch (e) {
      setError(errorText(e));
      return { ok: false };
    } finally {
      setBusy(false);
    }
  }, []);

  const clearError = useCallback(() => setError(null), []);
  return { run, busy, error, clearError };
}

/** Current time in Unix seconds, re-rendering on the given interval. */
export function useNow(intervalMs = 30_000): number {
  const [now, setNow] = useState(() => Math.floor(Date.now() / 1000));
  useEffect(() => {
    const timer = window.setInterval(() => setNow(Math.floor(Date.now() / 1000)), intervalMs);
    return () => window.clearInterval(timer);
  }, [intervalMs]);
  return now;
}

// ---------------------------------------------------------------------------
// App-wide state handed down from App: status and navigation.

export interface AppState {
  status: AppStatus | undefined;
  statusError: string | null;
  reloadStatus: () => void;
  /** `replace` swaps the current screen instead of stacking on top of it. */
  go: (route: Route, options?: { replace?: boolean }) => void;
  back: () => void;
  /** Where "Back" leads, or null on a top-level screen. */
  previous: Route | null;
}

export const AppStateContext = createContext<AppState | null>(null);

export function useApp(): AppState {
  const app = useContext(AppStateContext);
  if (!app) throw new Error("AppStateContext is missing");
  return app;
}

/** A harmless view preference kept in localStorage (never anything sensitive). */
export function useViewPreference<T extends string | boolean>(key: string, initial: T): [T, (value: T) => void] {
  const storageKey = `evrlight.view.${key}`;
  const [value, setValue] = useState<T>(() => {
    try {
      const raw = window.localStorage.getItem(storageKey);
      if (raw === null) return initial;
      const parsed: unknown = JSON.parse(raw);
      return typeof parsed === typeof initial ? (parsed as T) : initial;
    } catch {
      return initial;
    }
  });
  const set = useCallback(
    (next: T) => {
      setValue(next);
      try {
        window.localStorage.setItem(storageKey, JSON.stringify(next));
      } catch {
        // Storage can be unavailable; the preference then lasts for this session only.
      }
    },
    [storageKey],
  );
  return [value, set];
}
