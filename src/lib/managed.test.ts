import { describe, expect, it } from "vitest";
import type { ManagedLndStage, ManagedLndStatus } from "../api/types";
import {
  CHAIN_FAUCET,
  CHAIN_NOTE,
  WALLET_TX_LABEL,
  checkChannelForm,
  describeSyncProgress,
  describeTxOutput,
  estimateOpenerSpendable,
  feeLimitFor,
  isSettling,
  managedStageSummary,
  paymentSummary,
  peerLooksComplete,
  routeSummary,
  shownTxOutputs,
} from "./managed";

const NOW = 1_800_000_000;

function status(over: Partial<ManagedLndStatus> = {}): ManagedLndStatus {
  return {
    selected: true,
    available: true,
    unavailable_reason: null,
    bitcoin_chain: "testnet4",
    lnd_version: "v0.21.8-beta",
    download_url: "https://github.com/lightningnetwork/lnd/releases/download/v0.21.8-beta/x.zip",
    installed: true,
    wallet_exists: true,
    stage: "ready",
    error: null,
    block_height: 5_391_412,
    best_header_timestamp: NOW - 600,
    pubkey: "02" + "ab".repeat(32),
    seed_backed_up: false,
    data_dir: "C:\\data\\lnd\\testnet",
    channel_backup_file: "C:\\data\\lnd\\testnet\\channel.backup",
    ...over,
  };
}

describe("describeSyncProgress", () => {
  it("says how much history is left while far behind", () => {
    const text = describeSyncProgress({ block_height: 2_100_000, best_header_timestamp: NOW - 400 * 86400, bitcoin_chain: "signet" }, NOW);
    expect(text).toContain("Block 2,100,000");
    expect(text).toContain("Bitcoin signet history");
    expect(text).toContain("about 400 days");
    expect(text).toContain("still to go");
  });

  it("does not promise a finish time", () => {
    const text = describeSyncProgress({ block_height: 2_100_000, best_header_timestamp: NOW - 400 * 86400, bitcoin_chain: "testnet4" }, NOW);
    expect(text).not.toMatch(/minutes? (left|remaining)|will take/i);
  });

  it("says nearly there within a few hours of now", () => {
    expect(describeSyncProgress({ block_height: 5_391_000, best_header_timestamp: NOW - 3600, bitcoin_chain: "testnet4" }, NOW)).toContain("Nearly there");
  });

  it("invents nothing when the node reports nothing", () => {
    expect(describeSyncProgress({ block_height: null, best_header_timestamp: null, bitcoin_chain: "testnet4" }, NOW)).toBe("No progress reported yet.");
    expect(describeSyncProgress({ block_height: 12, best_header_timestamp: null, bitcoin_chain: "testnet4" }, NOW)).toBe("Block 12.");
  });
});

describe("managedStageSummary", () => {
  it("covers every stage with a label and a detail", () => {
    const stages: ManagedLndStage[] = ["unavailable", "not_selected", "not_installed", "no_wallet", "starting", "unlocking", "syncing", "ready"];
    for (const stage of stages) {
      const s = managedStageSummary(status({ stage }), NOW);
      expect(s.label.length).toBeGreaterThan(0);
      expect(s.detail.length).toBeGreaterThan(0);
    }
  });

  it("only calls the node running when it is up to date", () => {
    expect(managedStageSummary(status({ stage: "ready" }), NOW).tone).toBe("ok");
    for (const stage of ["starting", "unlocking", "syncing"] as const) {
      expect(managedStageSummary(status({ stage }), NOW).tone).toBe("progress");
    }
    for (const stage of ["not_selected", "not_installed", "no_wallet"] as const) {
      const s = managedStageSummary(status({ stage }), NOW);
      expect(s.tone).toBe("neutral");
      expect(s.detail).toMatch(/[Nn]othing is running|not running/);
    }
  });

  it("does not claim a running node can already be paid", () => {
    expect(managedStageSummary(status({ stage: "ready" }), NOW).detail).toContain("only pay or be paid through a channel");
    expect(managedStageSummary(status({ stage: "ready", bitcoin_chain: "signet" }), NOW).detail).toContain("Bitcoin signet");
  });

  it("gives the backend's reason when unavailable", () => {
    const s = managedStageSummary(status({ stage: "unavailable", unavailable_reason: "The built-in Lightning node is only offered on testnet." }), NOW);
    expect(s.detail).toBe("The built-in Lightning node is only offered on testnet.");
  });
});

describe("isSettling", () => {
  it("is true only while the state should change by itself", () => {
    expect(isSettling("starting")).toBe(true);
    expect(isSettling("unlocking")).toBe(true);
    expect(isSettling("syncing")).toBe(true);
    expect(isSettling("ready")).toBe(false);
    expect(isSettling("no_wallet")).toBe(false);
    expect(isSettling("not_installed")).toBe(false);
  });
});

const KEY = "02" + "ab".repeat(32);
const LIMITS = { confirmed_sats: 500_000, min_channel_sats: 20_000, max_channel_sats: 16_777_215, min_opener_remainder_sats: 10_000, funding_overhead_sats: 12_000 };

describe("peerLooksComplete", () => {
  it("wants a node key, a host and a port", () => {
    expect(peerLooksComplete(`${KEY}@45.94.168.5:49735`)).toBe(true);
    expect(peerLooksComplete(`  ${KEY}@node.example.org:9735 `)).toBe(true);
    expect(peerLooksComplete(`${KEY}@[2001:db8::1]:9735`)).toBe(true);
    expect(peerLooksComplete(KEY)).toBe(false);
    expect(peerLooksComplete(`${KEY}@host`)).toBe(false);
    expect(peerLooksComplete(`${KEY}@host:0`)).toBe(false);
    expect(peerLooksComplete(`${KEY}@host:70000`)).toBe(false);
    expect(peerLooksComplete(`${KEY}@host:97x`)).toBe(false);
    expect(peerLooksComplete(`04${"ab".repeat(32)}@host:9735`)).toBe(false);
    expect(peerLooksComplete(`${KEY}@a@b:1`)).toBe(false);
    expect(peerLooksComplete("")).toBe(false);
  });
});

describe("checkChannelForm", () => {
  const peer = `${KEY}@45.94.168.5:49735`;

  it("accepts a channel the wallet can afford", () => {
    expect(checkChannelForm({ peer, local: 200_000, push: 100_000 }, LIMITS)).toBeNull();
    expect(checkChannelForm({ peer, local: 20_000, push: 0 }, LIMITS)).toBeNull();
    expect(checkChannelForm({ peer, local: 488_000, push: 0 }, LIMITS)).toBeNull();
  });

  it("asks for each missing piece in turn", () => {
    expect(checkChannelForm({ peer: "", local: 200_000, push: 0 }, LIMITS)).toContain("pubkey@host:port");
    expect(checkChannelForm({ peer, local: null, push: 0 }, LIMITS)).toContain("channel size");
    expect(checkChannelForm({ peer, local: 200_000, push: null }, LIMITS)).toContain("hand over");
  });

  it("enforces the size limits", () => {
    expect(checkChannelForm({ peer, local: 19_999, push: 0 }, LIMITS)).toContain("smallest");
    expect(checkChannelForm({ peer, local: 16_777_216, push: 0 }, { ...LIMITS, confirmed_sats: 1e9 })).toContain("largest");
  });

  it("does not let everything be handed to the peer", () => {
    expect(checkChannelForm({ peer, local: 100_000, push: 90_000 }, LIMITS)).toBeNull();
    const reason = checkChannelForm({ peer, local: 100_000, push: 90_001 }, LIMITS);
    expect(reason).toContain("at most 90,000 sats");
  });

  it("says in numbers when the wallet is short", () => {
    const reason = checkChannelForm({ peer, local: 490_000, push: 0 }, LIMITS);
    expect(reason).toContain("500,000 sats");
    expect(reason).toContain("502,000 sats");
  });
});

describe("paymentSummary", () => {
  it("does not call a held payment paid, or a failed one spent", () => {
    const held = paymentSummary({ state: "in_flight", amount_sats: 1002, fee_sats: 0, failure: null });
    expect(held.label).toBe("Payment sent");
    expect(held.tone).toBe("progress");
    expect(held.detail).toContain("comes back by itself");
    const failed = paymentSummary({ state: "failed", amount_sats: 1002, fee_sats: 0, failure: "no route to the seller's Lightning node was found" });
    expect(failed.detail).toBe("Nothing was spent: no route to the seller's Lightning node was found.");
    expect(paymentSummary({ state: "failed", amount_sats: 1, fee_sats: 0, failure: null }).detail).toContain("gave no reason");
    expect(paymentSummary({ state: "succeeded", amount_sats: 1002, fee_sats: 1, failure: null }).tone).toBe("ok");
  });
});

describe("wallet transactions", () => {
  const ours = { ours: true, address: "tb1qmine" };
  const theirs = { ours: false, address: "tb1qother" };

  it("has a name for every kind", () => {
    for (const kind of ["received", "sent", "channel_open", "channel_close", "sweep"] as const) {
      expect(WALLET_TX_LABEL[kind]).toBeTruthy();
    }
  });

  it("lists only where incoming money landed, and everything for outgoing money", () => {
    expect(shownTxOutputs("received", [theirs, ours, theirs])).toEqual([ours]);
    expect(shownTxOutputs("channel_open", [ours, theirs])).toEqual([ours, theirs]);
    expect(shownTxOutputs("sent", [theirs])).toEqual([theirs]);
  });

  it("says what each output is", () => {
    expect(describeTxOutput("received", ours)).toBe("this wallet");
    expect(describeTxOutput("channel_open", ours)).toBe("back to this wallet");
    expect(describeTxOutput("channel_open", theirs)).toBe("the channel");
    expect(describeTxOutput("sent", theirs)).toBe("another wallet");
  });
});

describe("feeLimitFor", () => {
  it("is 2% and never under 10 sats, as the backend pays", () => {
    expect(feeLimitFor(1002)).toBe(20);
    expect(feeLimitFor(100)).toBe(10);
    expect(feeLimitFor(0)).toBe(10);
    expect(feeLimitFor(250_000)).toBe(5000);
    expect(feeLimitFor(10_049)).toBe(200);
  });
});

describe("routeSummary", () => {
  it("says nothing when the path was not looked up", () => {
    expect(routeSummary(null)).toBeNull();
    expect(routeSummary(undefined)).toBeNull();
  });

  it("tells a direct channel from a path through others, without promising either works", () => {
    expect(routeSummary({ found: true, hops: 1 })).toEqual({ tone: "ok", title: null, text: "This node has a channel straight to the seller's node." });
    const one = routeSummary({ found: true, hops: 2 });
    expect(one?.tone).toBe("info");
    expect(one?.text).toMatch(/through 1 other node\./);
    expect(one?.text).toMatch(/only known by trying/);
    expect(routeSummary({ found: true, hops: 4 })?.text).toMatch(/through 3 other nodes\./);
  });

  it("warns when no path is known, and says a failed attempt costs nothing", () => {
    const none = routeSummary({ found: false, hops: 0 });
    expect(none?.tone).toBe("warn");
    expect(none?.title).toBe("No path to the seller's node is known");
    expect(none?.text).toMatch(/knows no path/);
    expect(none?.text).toMatch(/costs nothing/);
  });

  it("does not call it a missing path when the node's own channels are the limit", () => {
    const broke = routeSummary({ found: false, hops: 0, short_of_funds: true });
    expect(broke?.tone).toBe("warn");
    expect(broke?.title).toBe("This node's channels cannot send this much right now");
    expect(broke?.text).not.toMatch(/knows no path/);
    expect(broke?.text).toMatch(/costs nothing/);
  });
});

describe("estimateOpenerSpendable", () => {
  it("leaves far less than the channel's size, and next to nothing of a small one", () => {
    // The real case: 20,000 with 10,000 handed over left about 1,600 to spend.
    expect(estimateOpenerSpendable(20_000, 10_000, 8_400)).toBe(1_246);
    expect(estimateOpenerSpendable(20_000, 0, 8_400)).toBe(11_246);
    expect(estimateOpenerSpendable(500_000, 250_000, 8_400)).toBe(236_600);
    expect(estimateOpenerSpendable(20_000, 15_000, 8_400)).toBe(0);
  });
});

describe("Bitcoin network notes", () => {
  it("says for each public network what the user will run into", () => {
    expect(CHAIN_NOTE.testnet4).toContain("unevenly");
    expect(CHAIN_NOTE.signet).toContain("steadily");
    // Signet's one surprise is stated: the node connects to well-known nodes first.
    expect(CHAIN_NOTE.signet).toContain("well-known signet nodes");
    expect(CHAIN_FAUCET.regtest).toBeNull();
    expect(CHAIN_FAUCET.signet).toContain("signet");
  });
});
