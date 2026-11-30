// Setting up and watching the built-in Lightning node.
//
// Everything here acts on the *saved* settings: until the built-in node has
// been chosen and saved, nothing is downloaded, created or started.

import { useEffect, useState, type ReactNode } from "react";
import type { ManagedLndStatus } from "../api/types";
import { Badge, Callout, Copyable, ErrorNote, Fact, Facts, Loading } from "../components/ui";
import { CHAIN_NAME, isSettling, managedStageSummary } from "../lib/managed";
import { useAction, useBackend, useLoad, useNow } from "../state/services";
import { ManagedChannels } from "./ManagedChannels";

function Note({ children }: { children: ReactNode }) {
  return <p className="prose small">{children}</p>;
}

/** What choosing the built-in node means. Shown before and after it is saved. */
export function ManagedExplainer() {
  return (
    <>
      <Note>
        The application downloads LND (the Lightning node software), runs it on this computer, and creates a wallet
        for it. No Bitcoin node is needed: LND follows the Bitcoin test network chosen above with its built-in light
        client. This is for test coins only, which have no value.
      </Note>
      <Note>
        This is a different arrangement from connecting your own node. The application starts this node, holds the
        password to its wallet in your operating system's credential store, and so controls it completely. The part
        of the application that handles sales is still given only a credential that can create, settle and cancel
        invoices and read channel balances; it cannot send payments or move on-chain funds. Separately, and only
        when you ask, the setup steps below can open a channel from this node's wallet, and a purchase's screen can
        pay that purchase's invoice from this node.
      </Note>
      <Note>
        The node runs only while this application is running. Other programs on this computer can connect to it;
        nothing on the network can. If the
        application is closed, or the computer sleeps or goes offline, the node stops answering and a sale in
        progress can fail.
      </Note>
    </>
  );
}

function SeedWords({ words }: { words: string[] }) {
  return (
    <ol className="seed-words" aria-label="Lightning wallet seed, 24 words in order">
      {words.map((word, i) => (
        <li key={i}>
          <span className="seed-word">{word}</span>
        </li>
      ))}
    </ol>
  );
}

/** The seed is held only in this component's memory and dropped when hidden. */
function LightningSeed({ status, fresh, onDone }: { status: ManagedLndStatus; fresh: string[] | null; onDone: () => void }) {
  const backend = useBackend();
  const [words, setWords] = useState<string[] | null>(fresh);
  const [asking, setAsking] = useState(false);

  useEffect(() => {
    if (fresh !== null) setWords(fresh);
  }, [fresh]);

  useEffect(() => {
    const hideWhenHidden = () => {
      if (document.visibilityState === "hidden") setWords(null);
    };
    document.addEventListener("visibilitychange", hideWhenHidden);
    return () => {
      document.removeEventListener("visibilitychange", hideWhenHidden);
      setWords(null);
    };
  }, []);

  const reveal = useAction(() => backend.managedLndRevealSeed());
  const confirm = useAction(async () => {
    await backend.managedLndConfirmSeedBackedUp();
    setWords(null);
    onDone();
  });

  async function show() {
    setAsking(false);
    const result = await reveal.run();
    if (result.ok) setWords(result.value);
  }

  return (
    <div className="stack-sm">
      <span className="field-label">Lightning wallet seed (24 words)</span>
      <p className="small">
        {status.seed_backed_up ? <Badge tone="ok">Marked as written down</Badge> : <Badge tone="warn">Not written down yet</Badge>}
      </p>
      <Note>
        These 24 words restore the on-chain funds of this Lightning wallet. They do not by themselves restore funds
        held in channels: that also needs the channel backup file listed above. Anyone who has the words can take the
        wallet's funds. A copy is kept in your operating system's credential store so you can read it again here.
      </Note>
      <Note>
        This is a different seed from the application's recovery seed (Settings, Backup), which protects purchases and
        sales in progress and has its own “written down” mark.
      </Note>

      {words === null && !asking ? (
        <div>
          <button type="button" className="btn" disabled={reveal.busy} onClick={() => setAsking(true)}>
            {reveal.busy ? "Reading…" : "Show the 24 words"}
          </button>
        </div>
      ) : null}

      {words === null && asking ? (
        <Callout tone="warn" title="Make sure nobody else can see your screen">
          <p>Write the words on paper, in order. Do not photograph them or paste them into a website.</p>
          <div className="btn-row">
            <button type="button" className="btn btn-primary" autoFocus onClick={() => void show()}>
              Show the words
            </button>
            <button type="button" className="btn" onClick={() => setAsking(false)}>
              Cancel
            </button>
          </div>
        </Callout>
      ) : null}

      {reveal.error ? <p className="inline-error" role="alert">{reveal.error}</p> : null}

      {words !== null ? (
        <>
          <SeedWords words={words} />
          <div className="btn-row">
            <button type="button" className="btn btn-primary" disabled={confirm.busy} onClick={() => void confirm.run()}>
              {confirm.busy ? "Saving…" : "I have written them down"}
            </button>
            <button type="button" className="btn" onClick={() => setWords(null)}>
              Hide
            </button>
          </div>
          {confirm.error ? <p className="inline-error" role="alert">{confirm.error}</p> : null}
        </>
      ) : null}
    </div>
  );
}

function Step({ n, title, done, children }: { n: number; title: string; done: boolean; children?: ReactNode }) {
  return (
    <li className="setup-step" aria-current={!done && children ? "step" : undefined}>
      <p className="setup-step-title">
        <span className="setup-step-n">{n}</span>
        {title}
        {done ? <Badge tone="ok">Done</Badge> : null}
      </p>
      {children ? <div className="stack-sm">{children}</div> : null}
    </li>
  );
}

export function ManagedLightning() {
  const backend = useBackend();
  const now = useNow(10_000);
  // Words returned by wallet creation, shown straight away.
  const [fresh, setFresh] = useState<string[] | null>(null);
  const [settling, setSettling] = useState(true);
  const loaded = useLoad((b) => b.managedLndStatus(), [], { on: ["status"], everyMs: settling ? 4_000 : 30_000 });
  const status = loaded.data;

  const stage = status?.stage;
  useEffect(() => {
    if (stage !== undefined) setSettling(isSettling(stage));
  }, [stage]);

  const install = useAction(() => backend.managedLndInstall());
  const create = useAction(() => backend.managedLndCreateWallet());

  async function runInstall() {
    const result = await install.run();
    if (result.ok) loaded.reload();
  }

  async function runCreate() {
    const result = await create.run();
    if (result.ok) {
      setFresh(result.value);
      setSettling(true);
      loaded.reload();
    }
  }

  if (status === undefined) {
    return loaded.error ? <ErrorNote error={loaded.error} onRetry={loaded.reload} prefix="The node's state could not be read" /> : <Loading what="the node's state" />;
  }
  if (!status.available) {
    return (
      <Callout tone="warn" title="The built-in node cannot be used with these settings">
        <p>{status.unavailable_reason}</p>
      </Callout>
    );
  }
  if (!status.selected) {
    return <Note>Save settings to continue. Nothing is downloaded or started until you do.</Note>;
  }

  const summary = managedStageSummary(status, now);
  const hasWallet = status.wallet_exists;

  return (
    <div className="stack">
      <ol className="setup-steps">
        <Step n={1} title={`Download LND ${status.lnd_version}`} done={status.installed}>
          {!status.installed ? (
            <>
              <Note>
                LND is not included with this application. It is downloaded from the LND project's release page and
                installed only if it matches a checksum built into this application. The download is about 50 MB.
              </Note>
              <Copyable value={status.download_url} what="download address" full />
              <div>
                <button type="button" className="btn btn-primary" disabled={install.busy} onClick={() => void runInstall()}>
                  {install.busy ? "Downloading and checking…" : "Download LND"}
                </button>
              </div>
              {install.error ? <p className="inline-error" role="alert">{install.error}</p> : null}
            </>
          ) : null}
        </Step>

        <Step n={2} title="Create the node's wallet" done={hasWallet}>
          {status.installed && !hasWallet ? (
            <>
              <Note>
                This starts the node and creates its wallet. You will then be shown 24 words to write down. The
                wallet's password is generated for you and kept in your operating system's credential store, so the
                node can be unlocked each time the application starts.
              </Note>
              <div>
                <button type="button" className="btn btn-primary" disabled={create.busy} onClick={() => void runCreate()}>
                  {create.busy ? "Starting the node and creating the wallet…" : "Create wallet"}
                </button>
              </div>
              {create.error ? <p className="inline-error" role="alert">{create.error}</p> : null}
            </>
          ) : null}
        </Step>

        <Step n={3} title={`Catch up with Bitcoin ${CHAIN_NAME[status.bitcoin_chain]}`} done={status.stage === "ready"}>
          {hasWallet && status.stage !== "ready" ? (
            <Note>
              The first time, the node has to read the headers of every Bitcoin {CHAIN_NAME[status.bitcoin_chain]}{" "}
              block. That has taken between half a minute and two minutes; it can take longer, and continues only
              while this application is open.
            </Note>
          ) : null}
        </Step>
      </ol>

      {hasWallet ? (
        <>
          <Facts>
            <Fact label="State">
              <span className="badges">
                <Badge tone={summary.tone}>{summary.label}</Badge>
              </span>
              <span className="sub" aria-live="polite">
                {summary.detail}
              </span>
            </Fact>
            {status.pubkey ? (
              <Fact label="Node public key">
                <Copyable value={status.pubkey} what="node public key" head={12} tail={10} />
              </Fact>
            ) : null}
            <Fact label="Data folder">
              <Copyable value={status.data_dir} what="data folder path" full />
            </Fact>
            <Fact label="Channel backup file">
              <Copyable value={status.channel_backup_file} what="channel backup file path" full />
              <span className="sub">LND writes this file once the node has a channel. Keep a copy somewhere other than this computer.</span>
            </Fact>
          </Facts>
          {status.error ? (
            <Callout tone="danger" title="The node reported a problem" announce>
              <p>{status.error}</p>
            </Callout>
          ) : null}
          <LightningSeed status={status} fresh={fresh} onDone={() => { setFresh(null); loaded.reload(); }} />
          {status.stage === "ready" ? (
            <ManagedChannels />
          ) : (
            <Note>Adding coins and channels (steps 4 and 5) becomes available once the node has caught up.</Note>
          )}
        </>
      ) : status.error ? (
        <Callout tone="danger" title="The node reported a problem" announce>
          <p>{status.error}</p>
        </Callout>
      ) : null}
    </div>
  );
}
