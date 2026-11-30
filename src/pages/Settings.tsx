import { useEffect, useState, type ReactNode } from "react";
import type { BitcoinChain, LightningMode, Network, RelayStatus, Settings as SettingsData, SettingsUpdate } from "../api/types";
import {
  Badge,
  Callout,
  Check,
  CodeBlock,
  ConfirmButton,
  Copyable,
  CopyButton,
  ErrorNote,
  Field,
  Loading,
  PageHeader,
  Panel,
  Segmented,
} from "../components/ui";
import { formatDateTime, formatInteger } from "../lib/format";
import { RELAY_STATE_LABEL, RELAY_STATE_TONE } from "../lib/labels";
import { CHAIN_NOTE } from "../lib/managed";
import { useAction, useApp, useBackend, useLoad } from "../state/services";
import { ManagedExplainer, ManagedLightning } from "./ManagedLightning";

const PUBLIC_TESTNET_NODE = "https://evr-rpc-testnet.evrmorecoin.org/rpc/";
const BAKE_MACAROON = "lncli bakemacaroon invoices:read invoices:write info:read --save_to evrlight.macaroon";

const SECTIONS: { id: string; label: string }[] = [
  { id: "settings-network", label: "Network" },
  { id: "settings-evrmore", label: "Evrmore node" },
  { id: "settings-lightning", label: "Lightning node" },
  { id: "settings-relays", label: "Relays" },
  { id: "settings-confirmations", label: "Confirmations" },
  { id: "settings-identity", label: "Nostr identity" },
  { id: "settings-backup", label: "Backup" },
  { id: "settings-profiles", label: "Second copy" },
];

function Note({ children }: { children: ReactNode }) {
  return <p className="prose small">{children}</p>;
}

// ---------------------------------------------------------------------------
// Connection settings (saved together)

interface Form {
  network: Network;
  evrUrl: string;
  evrUser: string;
  evrPassword: string;
  removeEvrPassword: boolean;
  walletEnabled: boolean;
  lightningMode: LightningMode;
  managedChain: BitcoinChain;
  lndUrl: string;
  lndCert: string;
  lndPublicCa: boolean;
  macaroon: string;
  removeMacaroon: boolean;
  relays: string[];
  confirmations: number;
}

function toForm(s: SettingsData): Form {
  return {
    network: s.network,
    evrUrl: s.evrmore_rpc_url,
    evrUser: s.evrmore_rpc_user,
    evrPassword: "",
    removeEvrPassword: false,
    walletEnabled: s.wallet_enabled,
    lightningMode: s.lightning_mode,
    managedChain: s.managed_bitcoin_chain,
    lndUrl: s.lnd_rest_url,
    lndCert: s.lnd_tls_cert_pem,
    lndPublicCa: s.lnd_tls_public_ca,
    macaroon: "",
    removeMacaroon: false,
    relays: [...s.relays],
    confirmations: s.min_funding_confirmations,
  };
}

function toUpdate(form: Form): SettingsUpdate {
  const macaroon = form.macaroon.replace(/\s+/g, "");
  return {
    network: form.network,
    evrmore_rpc_url: form.evrUrl.trim(),
    evrmore_rpc_user: form.evrUser.trim(),
    // undefined keeps the stored secret; "" removes it.
    evrmore_rpc_password: form.removeEvrPassword ? "" : form.evrPassword !== "" ? form.evrPassword : undefined,
    wallet_enabled: form.walletEnabled,
    lightning_mode: form.lightningMode,
    managed_bitcoin_chain: form.managedChain,
    lnd_rest_url: form.lndUrl.trim(),
    lnd_tls_cert_pem: form.lndPublicCa ? "" : form.lndCert.trim(),
    lnd_tls_public_ca: form.lndPublicCa,
    lnd_macaroon_hex: form.removeMacaroon ? "" : macaroon !== "" ? macaroon : undefined,
    relays: form.relays,
    min_funding_confirmations: form.confirmations,
  };
}

function relayProblem(url: string, existing: string[]): string | null {
  if (url === "") return "Enter a relay address.";
  if (!/^wss?:\/\/[^\s/]+/i.test(url)) return "A relay address starts with wss:// (or ws:// for a local relay).";
  if (existing.includes(url)) return "This relay is already in the list.";
  return null;
}

function RelayEditor({
  relays,
  saved,
  live,
  onChange,
}: {
  relays: string[];
  saved: string[];
  live: RelayStatus[] | undefined;
  onChange: (relays: string[]) => void;
}) {
  const [draft, setDraft] = useState("");
  const [error, setError] = useState<string | null>(null);

  function add() {
    const url = draft.trim();
    const problem = relayProblem(url, relays);
    setError(problem);
    if (problem) return;
    onChange([...relays, url]);
    setDraft("");
  }

  return (
    <>
      <div className="rows rows-relays">
        {relays.length === 0 ? (
          <p className="empty">No relays. Without at least one, no listings can be seen or published.</p>
        ) : (
          <ul>
            {relays.map((url) => {
              const state = live?.find((r) => r.url === url);
              return (
                <li key={url}>
                  <div className="row">
                    <span className="mono">{url}</span>
                    <span>
                      {state ? (
                        <Badge tone={RELAY_STATE_TONE[state.state]}>{RELAY_STATE_LABEL[state.state]}</Badge>
                      ) : saved.includes(url) ? (
                        <span className="muted">State unknown</span>
                      ) : (
                        <span className="muted">Not saved yet</span>
                      )}
                    </span>
                    <span className="small muted">
                      {state ? (
                        <>
                          {formatInteger(state.events_received)} received, {formatInteger(state.events_rejected)} rejected,{" "}
                          {formatInteger(state.reconnects)} {state.reconnects === 1 ? "reconnect" : "reconnects"}
                          {state.last_error ? <span className="cell-sub inline-error">{state.last_error}</span> : null}
                        </>
                      ) : null}
                    </span>
                    <span>
                      <button
                        type="button"
                        className="btn btn-small"
                        aria-label={`Remove ${url}`}
                        onClick={() => onChange(relays.filter((r) => r !== url))}
                      >
                        Remove
                      </button>
                    </span>
                  </div>
                </li>
              );
            })}
          </ul>
        )}
      </div>
      <Field label="Add a relay" error={error}>
        {({ id, describedBy, invalid }) => (
          <div className="input-suffix">
            <input
              id={id}
              className="input mono"
              type="text"
              placeholder="wss://"
              autoComplete="off"
              spellCheck={false}
              value={draft}
              aria-describedby={describedBy}
              aria-invalid={invalid}
              onChange={(e) => {
                setDraft(e.target.value);
                setError(null);
              }}
              onKeyDown={(e) => {
                if (e.key === "Enter") {
                  e.preventDefault();
                  add();
                }
              }}
            />
            <button type="button" className="btn" onClick={add}>
              Add
            </button>
          </div>
        )}
      </Field>
    </>
  );
}

function ConnectionSettings({ initial }: { initial: SettingsData }) {
  const backend = useBackend();
  const { status, reloadStatus } = useApp();
  const [saved, setSaved] = useState(initial);
  const [form, setForm] = useState<Form>(() => toForm(initial));
  const [justSaved, setJustSaved] = useState(false);

  const save = useAction((update: SettingsUpdate) => backend.saveSettings(update));
  const dirty = JSON.stringify(form) !== JSON.stringify(toForm(saved));

  function set<K extends keyof Form>(key: K, value: Form[K]) {
    setForm((f) => ({ ...f, [key]: value }));
    setJustSaved(false);
  }

  async function submit() {
    if (!dirty || save.busy) return;
    setJustSaved(false);
    const result = await save.run(toUpdate(form));
    if (result.ok) {
      setSaved(result.value);
      setForm(toForm(result.value));
      setJustSaved(true);
      reloadStatus();
    }
  }

  return (
    <form
      className="stack"
      onSubmit={(e) => {
        e.preventDefault();
        void submit();
      }}
    >
      <Panel title="Network" id="settings-network">
        <fieldset className="stack-sm">
          <legend className="sr-only">Network</legend>
          <label className="check">
            <input type="radio" name="network" checked={form.network === "testnet"} onChange={() => set("network", "testnet")} />
            <span>Testnet</span>
          </label>
          <label className="check">
            <input type="radio" name="network" checked={form.network === "regtest"} onChange={() => set("network", "regtest")} />
            <span>Regtest (local development)</span>
          </label>
          <label className="check" aria-disabled="true">
            <input type="radio" name="network" disabled checked={false} readOnly />
            <span>
              Mainnet
              <span className="cell-sub">
                Disabled in this build. Mainnet will only be enabled after the testnet flow has been verified and
                independently reviewed.
              </span>
            </span>
          </label>
        </fieldset>
        {form.network !== saved.network ? (
          <Note>Saving a different network reconnects everything. Purchases, sales and listings belong to the network they were made on.</Note>
        ) : null}
      </Panel>

      <Panel title="Evrmore node" id="settings-evrmore">
        <Note>
          Buying only needs a node with an address index. The public testnet endpoint{" "}
          <span className="mono">{PUBLIC_TESTNET_NODE}</span> works and is the default. Selling needs your own Evrmore
          Core with its wallet.
        </Note>
        <Note>
          A public node can see which addresses you look up and could withhold or delay information. Use your own node
          for anything that matters.
        </Note>
        <div className="form-grid">
          <Field label="RPC URL" className="span-2">
            {({ id }) => (
              <input id={id} className="input mono" type="text" autoComplete="off" spellCheck={false} value={form.evrUrl} onChange={(e) => set("evrUrl", e.target.value)} />
            )}
          </Field>
          <Field label="RPC user">
            {({ id }) => (
              <input id={id} className="input" type="text" autoComplete="off" spellCheck={false} value={form.evrUser} onChange={(e) => set("evrUser", e.target.value)} />
            )}
          </Field>
          <Field
            label="RPC password"
            hint={saved.has_evrmore_rpc_password ? "A password is stored. Leave empty to keep it." : "No password is stored."}
          >
            {({ id, describedBy }) => (
              <input
                id={id}
                className="input"
                type="password"
                autoComplete="off"
                placeholder={saved.has_evrmore_rpc_password ? "unchanged" : ""}
                value={form.evrPassword}
                disabled={form.removeEvrPassword}
                aria-describedby={describedBy}
                onChange={(e) => set("evrPassword", e.target.value)}
              />
            )}
          </Field>
          {saved.has_evrmore_rpc_password ? (
            <div className="span-2">
              <Check checked={form.removeEvrPassword} onChange={(v) => set("removeEvrPassword", v)}>
                Remove the stored RPC password
              </Check>
            </div>
          ) : null}
          <div className="span-2">
            <Check checked={form.walletEnabled} onChange={(v) => set("walletEnabled", v)}>
              This node has a wallet I want to sell from
            </Check>
          </div>
        </div>
      </Panel>

      <Panel title="Lightning node (needed to sell, optional to buy)" id="settings-lightning">
        <Segmented<LightningMode>
          label="Which Lightning node"
          value={form.lightningMode}
          options={[
            { value: "own", label: "Connect my own LND" },
            { value: "managed", label: "Use the built-in node" },
          ]}
          onChange={(mode) => set("lightningMode", mode)}
        />
        {form.lightningMode === "managed" ? (
          <>
            {form.network === "regtest" ? null : (
              <>
                <Segmented<BitcoinChain>
                  label="Bitcoin test network for the built-in node"
                  value={form.managedChain === "signet" ? "signet" : "testnet4"}
                  options={[
                    { value: "testnet4", label: "Testnet4" },
                    { value: "signet", label: "Signet" },
                  ]}
                  onChange={(chain) => set("managedChain", chain)}
                />
                <Note>{CHAIN_NOTE[form.managedChain === "signet" ? "signet" : "testnet4"]}</Note>
                <Note>
                  Each network has its own node, wallet, coins and channels, kept separately on this computer. Whoever
                  you trade with must be on the same one: a wallet on a different Bitcoin test network cannot pay this
                  node or be paid by it.
                </Note>
              </>
            )}
            <ManagedExplainer />
            {saved.lightning_mode !== "managed" ? (
              <Note>Save settings to continue. Nothing is downloaded or started until you do.</Note>
            ) : saved.managed_bitcoin_chain !== form.managedChain && form.network !== "regtest" ? (
              <Note>
                Save settings to switch. The node that is running now is stopped and the one for the other network is
                started (or set up, if it does not exist yet). Nothing is deleted.
              </Note>
            ) : (
              <ManagedLightning />
            )}
          </>
        ) : (
          <>
        {saved.lightning_mode === "managed" ? (
          <Note>
            Saving this stops the built-in node. Its wallet and data stay on this computer, and it starts again if you
            switch back.
          </Note>
        ) : null}
        <div className="form-grid">
          <Field label="LND REST URL" className="span-2">
            {({ id }) => (
              <input id={id} className="input mono" type="text" autoComplete="off" spellCheck={false} value={form.lndUrl} onChange={(e) => set("lndUrl", e.target.value)} />
            )}
          </Field>
          <div className="span-2">
            <Check checked={form.lndPublicCa} onChange={(v) => set("lndPublicCa", v)}>
              This node uses a public certificate (issued by a certificate authority)
            </Check>
          </div>
          <Field
            label="TLS certificate"
            hint="Paste the text of LND's tls.cert file. It is public information, not a secret."
            className="span-2"
          >
            {({ id, describedBy }) => (
              <textarea
                id={id}
                className="textarea"
                spellCheck={false}
                autoComplete="off"
                placeholder={form.lndPublicCa ? "Not needed with a public certificate" : "-----BEGIN CERTIFICATE-----"}
                value={form.lndPublicCa ? "" : form.lndCert}
                disabled={form.lndPublicCa}
                aria-describedby={describedBy}
                onChange={(e) => set("lndCert", e.target.value)}
              />
            )}
          </Field>
          <Field
            label="Macaroon (hex)"
            hint={saved.has_lnd_macaroon ? "A macaroon is stored. Leave empty to keep it." : "No macaroon is stored."}
            className="span-2"
          >
            {({ id, describedBy }) => (
              <input
                id={id}
                className="input"
                type="password"
                autoComplete="off"
                placeholder={saved.has_lnd_macaroon ? "unchanged" : ""}
                value={form.macaroon}
                disabled={form.removeMacaroon}
                aria-describedby={describedBy}
                onChange={(e) => set("macaroon", e.target.value)}
              />
            )}
          </Field>
          {saved.has_lnd_macaroon ? (
            <div className="span-2">
              <Check checked={form.removeMacaroon} onChange={(v) => set("removeMacaroon", v)}>
                Remove the stored macaroon
              </Check>
            </div>
          ) : null}
        </div>
        <Note>Create a macaroon for this application on the computer that runs LND:</Note>
        <CodeBlock code={BAKE_MACAROON} what="command" />
        <Note>
          This macaroon can create, settle and cancel invoices and read basic node information. It cannot send payments
          or move on-chain funds. Do not use admin.macaroon.
        </Note>
          </>
        )}
      </Panel>

      <Panel title="Relays" id="settings-relays">
        <RelayEditor relays={form.relays} saved={saved.relays} live={status?.relays} onChange={(relays) => set("relays", relays)} />
        <Note>
          Relays can see your IP address, when you are online, and which listings you interact with. They cannot read
          the messages exchanged with a seller. A relay can drop or delay listings.
        </Note>
      </Panel>

      <Panel title="Deposit confirmations before claiming" id="settings-confirmations">
        <Field label="Confirmations" hint="Higher is safer against a seller trying to undo a deposit, and slower.">
          {({ id, describedBy }) => (
            <select
              id={id}
              className="select"
              value={String(form.confirmations)}
              aria-describedby={describedBy}
              onChange={(e) => set("confirmations", Number(e.target.value))}
            >
              {[1, 2, 3, 4, 5, 6].map((n) => (
                <option key={n} value={n}>
                  {n}
                  {n === 1 ? " (default)" : ""}
                </option>
              ))}
            </select>
          )}
        </Field>
      </Panel>

      <div className="savebar">
        <button type="submit" className="btn btn-primary" disabled={save.busy || !dirty}>
          {save.busy ? "Saving…" : "Save settings"}
        </button>
        <span aria-live="polite">
          {save.error ? (
            <span className="inline-error" role="alert">
              Not saved. {save.error}
            </span>
          ) : justSaved ? (
            <span className="inline-ok">Settings saved. Reconnecting with the new settings.</span>
          ) : dirty ? (
            <span className="muted">You have changes that are not saved.</span>
          ) : (
            <span className="muted">Network, node, relay and confirmation settings are saved together.</span>
          )}
        </span>
      </div>
    </form>
  );
}

// ---------------------------------------------------------------------------
// Nostr identity

/** Show the identity's private key to its owner, on request, for backup or use in other Nostr software. */
function IdentityKey() {
  const backend = useBackend();
  // Held only in this component's memory, and dropped when the screen closes
  // or the window is hidden. Never stored or logged.
  const [secret, setSecret] = useState<string | null>(null);
  const [asking, setAsking] = useState(false);

  useEffect(() => {
    const hideWhenHidden = () => {
      if (document.visibilityState === "hidden") setSecret(null);
    };
    document.addEventListener("visibilitychange", hideWhenHidden);
    return () => {
      document.removeEventListener("visibilitychange", hideWhenHidden);
      setSecret(null);
    };
  }, []);

  const reveal = useAction(() => backend.revealIdentitySecret());

  async function show() {
    setAsking(false);
    const result = await reveal.run();
    if (result.ok) setSecret(result.value);
  }

  return (
    <div className="stack-sm">
      <span className="field-label">Private key of this identity</span>
      <p className="small muted">
        Needed only to back the identity up, or to use it in other Nostr software. The public key above cannot do
        either: a site that asks you to sign in with a key means this one.
      </p>

      {secret === null && !asking ? (
        <div>
          <button type="button" className="btn" disabled={reveal.busy} onClick={() => setAsking(true)}>
            {reveal.busy ? "Reading…" : "Reveal private key"}
          </button>
        </div>
      ) : null}

      {secret === null && asking ? (
        <Callout tone="warn" title="Make sure nobody else can see your screen">
          <p>
            Anyone with this key can publish a profile and listings as you, for good: a Nostr key cannot be changed,
            only abandoned. It cannot move coins or assets.
          </p>
          <p>
            Avoid pasting it into a web page, which hands that site the identity. To use the identity on websites, put
            the key into a Nostr signer (a browser extension or app) and let that sign for you.
          </p>
          <div className="btn-row">
            <button type="button" className="btn btn-primary" autoFocus onClick={() => void show()}>
              Show the private key
            </button>
            <button type="button" className="btn" onClick={() => setAsking(false)}>
              Cancel
            </button>
          </div>
        </Callout>
      ) : null}

      {reveal.error ? <p className="inline-error" role="alert">{reveal.error}</p> : null}

      {secret !== null ? (
        <>
          <p className="seed" aria-label="Private key of this identity">
            {secret}
          </p>
          <div className="btn-row">
            <CopyButton value={secret} label="Copy private key" />
            <button type="button" className="btn btn-small" onClick={() => setSecret(null)}>
              Hide
            </button>
          </div>
        </>
      ) : null}
    </div>
  );
}

function IdentitySection() {
  const backend = useBackend();
  const { reloadStatus } = useApp();
  const identity = useLoad((b) => b.getIdentity(), [], { on: ["status"] });
  const [secret, setSecret] = useState("");
  const profile = useLoad((b) => b.getOwnProfile(), [], { on: ["market", "status"] });
  const [name, setName] = useState("");
  const [about, setAbout] = useState("");
  const [profilePublished, setProfilePublished] = useState(false);
  // The form follows the profile on the relays until the user starts typing.
  const [edited, setEdited] = useState(false);
  const onRelays = profile.data ?? null;
  useEffect(() => {
    if (edited || !onRelays) return;
    setName(onRelays.name ?? onRelays.display_name ?? "");
    setAbout(onRelays.about ?? "");
  }, [onRelays, edited]);

  const changed = () => {
    identity.reload();
    reloadStatus();
  };
  const create = useAction(async () => {
    await backend.createIdentity();
    changed();
  });
  const importKey = useAction(async (value: string) => {
    await backend.importIdentity(value);
    changed();
  });
  const remove = useAction(async () => {
    await backend.removeIdentity();
    changed();
  });
  const publish = useAction((n: string, a: string) => backend.publishProfile(n, a));

  async function runImport() {
    const value = secret.trim();
    if (!value) return;
    // The typed key is dropped from memory as soon as it has been handed to the backend.
    setSecret("");
    await importKey.run(value);
  }

  async function runPublish() {
    setProfilePublished(false);
    const result = await publish.run(name.trim(), about.trim());
    if (result.ok) {
      setProfilePublished(true);
      setEdited(false);
      profile.reload();
    }
  }

  const current = identity.data;

  return (
    <Panel title="Nostr identity" id="settings-identity">
      <Note>
        Used to sign your seller profile and to vouch for your listings. It is separate from your Evrmore wallet and
        your Lightning node, and it cannot sign Evrmore transactions or move funds. Buying does not use it: each
        purchase uses a fresh throwaway key so purchases are not linked to you.
      </Note>
      <Note>Listings and your profile are public and permanently associated with this identity.</Note>

      {identity.error ? <ErrorNote error={identity.error} onRetry={identity.reload} prefix="The identity could not be read" /> : null}

      {identity.data === undefined ? (
        identity.error ? null : (
          <Loading what="identity" />
        )
      ) : current ? (
        <>
          <div className="stack-sm">
            <span className="field-label">Your identity</span>
            <Copyable value={current.npub} what="Nostr identity" full />
            <span className="field-label">The same public key as hex</span>
            <Copyable value={current.pubkey} what="Nostr public key (hex)" full />
            <p className="small muted">
              Some tools ask for the hex form. Both are the same public key and are safe to share. Neither is the
              private key.
            </p>
          </div>

          <IdentityKey />

          <div className="form-grid">
            <Field label="Profile name">
              {({ id }) => (
                <input id={id} className="input" type="text" autoComplete="off" value={name} maxLength={80} onChange={(e) => { setName(e.target.value); setEdited(true); setProfilePublished(false); }} />
              )}
            </Field>
            <Field label="About" className="span-2" hint="Shown to buyers next to your listings.">
              {({ id, describedBy }) => (
                <textarea id={id} className="textarea textarea-plain" value={about} maxLength={500} aria-describedby={describedBy} onChange={(e) => { setAbout(e.target.value); setEdited(true); setProfilePublished(false); }} />
              )}
            </Field>
          </div>
          {profile.data === undefined ? null : onRelays ? (
            <Note>
              Filled in from this identity's profile on your relays. Publishing changes the name and description only:
              anything else on the profile, such as a picture or a NIP-05 name set in other Nostr software, is kept as
              it is.
            </Note>
          ) : (
            <Note>
              No profile for this identity has been found on your relays yet. If it has one that was set up elsewhere,
              wait for it to appear here before publishing, so that its other details are kept.
            </Note>
          )}
          <div className="btn-row">
            <button type="button" className="btn" disabled={publish.busy || name.trim() === ""} onClick={() => void runPublish()}>
              {publish.busy ? "Publishing…" : "Publish profile"}
            </button>
            {publish.error ? <span className="inline-error" role="alert">{publish.error}</span> : null}
            {profilePublished ? <span className="inline-ok" role="status">Profile published.</span> : null}
          </div>

          <div className="btn-row">
            <ConfirmButton
              danger
              label="Remove identity"
              question="Remove this identity from this computer? Unless its key is also kept somewhere else, it cannot be brought back."
              confirmLabel="Remove"
              cancelLabel="Keep"
              busy={remove.busy}
              onConfirm={() => void remove.run()}
            />
            {remove.error ? <span className="inline-error" role="alert">{remove.error}</span> : null}
          </div>
        </>
      ) : (
        <>
          <p>No identity yet. You only need one to sell.</p>
          <div className="btn-row">
            <button type="button" className="btn btn-primary" disabled={create.busy} onClick={() => void create.run()}>
              {create.busy ? "Creating…" : "Create identity"}
            </button>
            {create.error ? <span className="inline-error" role="alert">{create.error}</span> : null}
          </div>
          <Field
            label="Import existing key (optional)"
            hint="An nsec1… key or 64 hex characters. It is stored in your operating system's keychain."
            error={importKey.error}
          >
            {({ id, describedBy, invalid }) => (
              <div className="input-suffix">
                <input
                  id={id}
                  className="input"
                  type="password"
                  autoComplete="off"
                  spellCheck={false}
                  value={secret}
                  aria-describedby={describedBy}
                  aria-invalid={invalid}
                  onChange={(e) => setSecret(e.target.value)}
                />
                <button type="button" className="btn" disabled={importKey.busy || secret.trim() === ""} onClick={() => void runImport()}>
                  {importKey.busy ? "Importing…" : "Import"}
                </button>
              </div>
            )}
          </Field>
        </>
      )}
    </Panel>
  );
}

// ---------------------------------------------------------------------------
// Backup

function SeedBackup() {
  const backend = useBackend();
  const { status, reloadStatus } = useApp();
  // The seed lives only here, in this component's memory. It is never stored,
  // logged or passed anywhere else, and it is dropped when this screen closes
  // or the window is hidden.
  const [seed, setSeed] = useState<string | null>(null);
  const [asking, setAsking] = useState(false);

  useEffect(() => {
    const hideWhenHidden = () => {
      if (document.visibilityState === "hidden") setSeed(null);
    };
    document.addEventListener("visibilitychange", hideWhenHidden);
    return () => {
      document.removeEventListener("visibilitychange", hideWhenHidden);
      setSeed(null);
    };
  }, []);

  const reveal = useAction(() => backend.revealSeed());
  const confirm = useAction(async () => {
    await backend.confirmSeedBackedUp();
    setSeed(null);
    reloadStatus();
  });

  async function show() {
    setAsking(false);
    const result = await reveal.run();
    if (result.ok) setSeed(result.value);
  }

  return (
    <div className="stack-sm">
      <span className="field-label">This application's recovery seed</span>
      <p className="small muted">
        Not the built-in Lightning node's 24 words. Those belong to that node's wallet, are shown under Lightning node,
        and are marked as written down separately.
      </p>
      <p className="small">
        {status === undefined ? (
          <span className="muted">Backup state unknown.</span>
        ) : status.seed_backed_up ? (
          <Badge tone="ok">Marked as written down</Badge>
        ) : (
          <Badge tone="warn">Not written down yet</Badge>
        )}
      </p>

      {seed === null && !asking ? (
        <div>
          <button type="button" className="btn" disabled={reveal.busy} onClick={() => setAsking(true)}>
            {reveal.busy ? "Reading…" : "Reveal recovery seed"}
          </button>
        </div>
      ) : null}

      {seed === null && asking ? (
        <Callout tone="warn" title="Make sure nobody else can see your screen">
          <p>Anyone with the seed can claim your in-progress purchases. Do not photograph it or paste it into a website.</p>
          <div className="btn-row">
            <button type="button" className="btn btn-primary" autoFocus onClick={() => void show()}>
              Show the seed
            </button>
            <button type="button" className="btn" onClick={() => setAsking(false)}>
              Cancel
            </button>
          </div>
        </Callout>
      ) : null}

      {reveal.error ? <p className="inline-error" role="alert">{reveal.error}</p> : null}

      {seed !== null ? (
        <>
          <p className="seed" aria-label="Recovery seed">
            {seed}
          </p>
          <div className="btn-row">
            <CopyButton value={seed} label="Copy seed" />
            <button type="button" className="btn btn-small" onClick={() => setSeed(null)}>
              Hide
            </button>
          </div>
          <div className="btn-row">
            <button type="button" className="btn btn-primary" disabled={confirm.busy} onClick={() => void confirm.run()}>
              {confirm.busy ? "Saving…" : "I have written it down"}
            </button>
          </div>
          {confirm.error ? <p className="inline-error" role="alert">{confirm.error}</p> : null}
        </>
      ) : null}
    </div>
  );
}

function DatabaseBackup() {
  const backend = useBackend();
  const backup = useAction(() => backend.backupDatabase());
  const [info, setInfo] = useState<{ path: string; created_at: number } | null>(null);

  async function run() {
    const result = await backup.run();
    if (result.ok) setInfo(result.value);
  }

  return (
    <div className="stack-sm">
      <span className="field-label">Database</span>
      <div>
        <button type="button" className="btn" disabled={backup.busy} onClick={() => void run()}>
          {backup.busy ? "Backing up…" : "Back up database now"}
        </button>
      </div>
      {backup.error ? <p className="inline-error" role="alert">{backup.error}</p> : null}
      {info ? (
        <div className="stack-sm" role="status">
          <p className="inline-ok">Copy written {formatDateTime(info.created_at)}:</p>
          <Copyable value={info.path} what="backup file path" full />
        </div>
      ) : null}
    </div>
  );
}

function SeedRestore() {
  const backend = useBackend();
  const { reloadStatus } = useApp();
  const [seedHex, setSeedHex] = useState("");
  const [restored, setRestored] = useState(false);
  const restore = useAction(async (value: string) => {
    await backend.restoreSeed(value);
    reloadStatus();
  });

  async function run() {
    const value = seedHex.replace(/\s+/g, "");
    if (!value) return;
    setRestored(false);
    setSeedHex("");
    const result = await restore.run(value);
    if (result.ok) setRestored(true);
  }

  const empty = seedHex.trim() === "";

  return (
    <div className="stack-sm">
      <Field
        label="Restore seed"
        hint="Replaces the seed this application uses. Refused while any purchase or sale is in progress."
        error={restore.error}
        ok={restored ? "Seed restored." : null}
      >
        {({ id, describedBy, invalid }) => (
          <input
            id={id}
            className="input"
            type="password"
            autoComplete="off"
            spellCheck={false}
            placeholder="Seed in hex"
            value={seedHex}
            aria-describedby={describedBy}
            aria-invalid={invalid}
            onChange={(e) => {
              setSeedHex(e.target.value);
              setRestored(false);
            }}
          />
        )}
      </Field>
      <div>
        <ConfirmButton
          label="Restore seed"
          question="Replace the current seed with this one?"
          confirmLabel="Replace seed"
          danger
          busy={restore.busy}
          disabled={empty}
          onConfirm={() => void run()}
        />
      </div>
    </div>
  );
}

function BackupSection() {
  return (
    <section id="settings-backup" className="stack">
      <h2 className="section-title">Backup</h2>
      <p className="prose">Three separate things hold what matters. Each is backed up in its own way.</p>
      <div className="cols-backup">
        <Panel title="This application" level={3}>
          <Note>
            The seed and the database together restore purchases and sales in progress. The seed alone is not enough;
            the database alone is useless without the seed. Anyone with the seed can claim your in-progress purchases.
          </Note>
          <SeedBackup />
          <DatabaseBackup />
          <SeedRestore />
        </Panel>
        <Panel title="Evrmore wallet" level={3}>
          <Note>
            Your assets and EVR are held by Evrmore Core, not by this application. Back up Evrmore Core's wallet file
            using Evrmore Core.
          </Note>
        </Panel>
        <Panel title="Lightning node" level={3}>
          <Note>
            Your Lightning funds are held by your LND node. An LND seed phrase alone does not restore channel funds: you
            also need LND's channel backup file (channel.backup). Follow LND's backup documentation.
          </Note>
          <Note>
            If you use the built-in node, its 24 words and the location of its channel backup file are shown under
            Lightning node above. The same applies: the words alone do not restore channel funds.
          </Note>
        </Panel>
      </div>
    </section>
  );
}

/** Starting a second, separate copy, so that one person can try both buying and selling. */
function ProfilesSection() {
  const backend = useBackend();
  const info = useLoad((b) => b.profileInfo(), []);
  const [name, setName] = useState("buyer");
  const [started, setStarted] = useState<string | null>(null);
  const open = useAction((n: string) => backend.openProfile(n));
  const trimmed = name.trim();
  const valid = /^[a-z][a-z0-9-]{0,19}$/.test(trimmed);

  async function run() {
    setStarted(null);
    const result = await open.run(trimmed);
    if (result.ok) setStarted(trimmed);
  }

  return (
    <Panel title="A second copy on this computer" id="settings-profiles">
      <Note>
        The application will not buy its own listings, so trying both sides of a sale on one computer takes two copies.
        A named copy is completely separate from this one: its own settings, recovery seed, Nostr identity, database
        and built-in Lightning node. It starts empty and has to be set up like a new installation. Opening the same
        name again later carries on where that copy left off.
      </Note>
      {info.data ? (
        <p className="small">
          {info.data.name === null ? "This window is the main copy." : `This window is the copy named “${info.data.name}”.`}
        </p>
      ) : null}
      {info.error ? <ErrorNote error={info.error} onRetry={info.reload} prefix="Could not tell which copy this is" /> : null}
      {info.data && !info.data.can_open ? (
        <Note>{info.data.why_not}</Note>
      ) : (
        <>
          <Field
            label="Name of the copy to open"
            error={trimmed !== "" && !valid ? "Use 1 to 20 lowercase letters, digits or hyphens, starting with a letter." : null}
            hint="For example buyer. The name appears in that copy's window title."
          >
            {({ id, describedBy, invalid }) => (
              <div className="input-suffix">
                <input id={id} className="input" type="text" autoComplete="off" spellCheck={false} maxLength={20} value={name} aria-describedby={describedBy} aria-invalid={invalid} onChange={(e) => { setName(e.target.value); setStarted(null); open.clearError(); }} />
                <button type="button" className="btn" disabled={!valid || open.busy || info.data === undefined} onClick={() => void run()}>
                  {open.busy ? "Opening…" : "Open this copy"}
                </button>
              </div>
            )}
          </Field>
          {open.error ? <p className="inline-error" role="alert">{open.error}</p> : null}
          {started ? (
            <p className="inline-ok" role="status">
              Asked the copy “{started}” to start. It opens in its own window; if it was already running, that window comes to the front.
            </p>
          ) : null}
        </>
      )}
      <Note>
        The same copy can be started without this screen by adding <span className="mono">--profile buyer</span> to
        the program's shortcut. Removing a copy means deleting its folders and credential entries by hand; the README
        says where they are.
      </Note>
    </Panel>
  );
}

export default function Settings({ section }: { section?: string }) {
  const settings = useLoad((b) => b.getSettings(), []);

  function jump(id: string) {
    document.getElementById(id)?.scrollIntoView({ block: "start" });
  }

  // Arriving from a link to one section: go there once the form exists.
  const loaded = settings.data !== undefined;
  useEffect(() => {
    if (section && loaded) document.getElementById(section)?.scrollIntoView({ block: "start" });
  }, [section, loaded]);

  return (
    <div className="stack">
      <PageHeader title="Settings" />

      <nav className="settings-nav" aria-label="Settings sections">
        {SECTIONS.map((s) => (
          <button key={s.id} type="button" className="btn btn-small" onClick={() => jump(s.id)}>
            {s.label}
          </button>
        ))}
      </nav>

      {settings.error ? <ErrorNote error={settings.error} onRetry={settings.reload} prefix="Settings could not be loaded" /> : null}
      {settings.data === undefined ? (
        settings.error ? null : (
          <Loading what="settings" />
        )
      ) : (
        <ConnectionSettings initial={settings.data} />
      )}

      <IdentitySection />
      <BackupSection />
      <ProfilesSection />
    </div>
  );
}
