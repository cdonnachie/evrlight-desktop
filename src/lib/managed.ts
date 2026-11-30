// Plain-language reading of the built-in Lightning node's state.

import type { BitcoinChain, ManagedLndChannelState, ManagedLndStatus, ManagedLndWallet, PaymentInfo, RouteCheck, WalletTxKind } from "../api/types";
import { formatAge, formatDateTime, formatInteger, formatSats } from "./format";
import type { Tone } from "./labels";

export interface StageSummary {
  tone: Tone;
  label: string;
  detail: string;
}

export const CHAIN_NAME: Record<BitcoinChain, string> = {
  testnet4: "testnet4",
  signet: "signet",
  regtest: "regtest",
};

/** What is worth knowing about each Bitcoin test network when choosing one. */
export const CHAIN_NOTE: Record<BitcoinChain, string> = {
  testnet4:
    "Blocks arrive unevenly, sometimes with long waits, so funding and opening channels can take hours. Its public Lightning network is small (about 25 nodes when checked on 2026-11-29).",
  signet:
    "Blocks arrive steadily, about every ten minutes. Its public Lightning network is larger (about 190 nodes when checked on 2026-11-29). Lightning nodes cannot find each other automatically there, so this node first connects to a few well-known signet nodes to learn which others exist.",
  regtest: "A private chain for development.",
};

/** Where test coins could be had when this was written. The application contacts none of them. */
export const CHAIN_FAUCET: Record<BitcoinChain, string | null> = {
  testnet4: "mempool.space/testnet4/faucet",
  signet: "mempool.space/signet/faucet",
  regtest: null,
};

export const WALLET_TX_LABEL: Record<WalletTxKind, string> = {
  received: "Received",
  sent: "Sent",
  channel_open: "Channel opened",
  channel_close: "Channel closed",
  sweep: "Collected by the node",
};

/** What one output of a wallet transaction is, in a few words. */
export function describeTxOutput(kind: WalletTxKind, output: { ours: boolean }): string {
  if (output.ours) return kind === "received" ? "this wallet" : "back to this wallet";
  return kind === "channel_open" ? "the channel" : "another wallet";
}

/**
 * Which outputs of a wallet transaction are worth showing. Money that came
 * in: only where it landed here (the sender's other outputs are not ours to
 * list). Money that went out: everything, since that is where it went.
 */
export function shownTxOutputs<T extends { ours: boolean }>(kind: WalletTxKind, outputs: T[]): T[] {
  return kind === "received" ? outputs.filter((o) => o.ours) : outputs;
}

/**
 * The most the built-in node spends on routing fees for a payment: 2%, and
 * never less than 10 sats. The backend applies the same rule when it pays;
 * this copy is only for saying so before an invoice exists.
 */
export function feeLimitFor(amountSats: number): number {
  return Math.max(10, Math.floor(amountSats / 50));
}

/**
 * Roughly what whoever opens a channel will be able to spend from it. The
 * opener pays the channel's own fees and has to keep a buffer for them, so
 * this is well short of the channel's size, and on a small channel it is
 * most of the channel. An estimate for the form; an open channel reports
 * its real figure.
 */
export function estimateOpenerSpendable(sizeSats: number, pushSats: number, overheadSats: number): number {
  const reserve = Math.max(354, Math.floor(sizeSats / 100));
  return Math.max(0, sizeSats - pushSats - overheadSats - reserve);
}

/** What the node's map of the network says about reaching the seller's node, in words. */
export function routeSummary(
  route: RouteCheck | null | undefined,
): { tone: "ok" | "info" | "warn"; title: string | null; text: string } | null {
  // Also absent when the backend is older than this screen.
  if (route === null || route === undefined) return null;
  if (!route.found && route.short_of_funds) {
    return {
      tone: "warn",
      title: "This node's channels cannot send this much right now",
      text: "The node itself says its channels cannot carry this payment, so the route beyond them was never the question. A channel you opened has to keep back its reserve and enough to pay the channel's own fees, which on a small channel is most of it. Paying now would fail at once, which costs nothing. A larger channel, or one with more of it on your side, is needed.",
    };
  }
  if (!route.found) {
    return {
      tone: "warn",
      title: "No path to the seller's node is known",
      text: "This node knows no path to the seller's node that can carry this payment. Paying now would most likely fail at once, which costs nothing. A path needs a channel to the seller's node, or to a node that the seller's node has a channel with. A node that started a few minutes ago may also still be learning the network.",
    };
  }
  if (route.hops <= 1) return { tone: "ok", title: null, text: "This node has a channel straight to the seller's node." };
  const between = route.hops - 1;
  return {
    tone: "info",
    title: null,
    text: `This node knows a path to the seller's node through ${between} other ${between === 1 ? "node" : "nodes"}. Whether it works is only known by trying; an attempt that fails costs nothing.`,
  };
}

/** How a payment made by the built-in node is described. */
export function paymentSummary(payment: PaymentInfo): { tone: Tone; label: string; detail: string } {
  switch (payment.state) {
    case "in_flight":
      return {
        tone: "progress",
        label: "Payment sent",
        detail:
          "The seller's node is holding it. It completes when this application has claimed the asset, and comes back by itself if the sale does not go through.",
      };
    case "succeeded":
      return { tone: "ok", label: "Paid", detail: "The payment completed." };
    case "failed":
      return {
        tone: "warn",
        label: "Payment failed",
        detail: `Nothing was spent: ${payment.failure ?? "the node gave no reason"}.`,
      };
  }
}

/** A node within this many seconds of the present counts as having caught up to recent blocks. */
const RECENT = 3 * 3600;

/**
 * How far the node's newest block is behind the clock, in words. Blocks are
 * irregular, so this is a rough guide and is worded as one.
 */
export function describeSyncProgress(
  status: Pick<ManagedLndStatus, "block_height" | "best_header_timestamp" | "bitcoin_chain">,
  nowSeconds: number,
): string {
  const { block_height: height, best_header_timestamp: newest } = status;
  if (height === null && newest === null) return "No progress reported yet.";
  const at = height !== null ? `Block ${formatInteger(height)}` : "Blocks";
  if (newest === null) return `${at}.`;
  const behind = nowSeconds - newest;
  if (behind < RECENT) return `${at}, up to ${formatDateTime(newest)}. Nearly there.`;
  return `${at}, up to ${formatDateTime(newest)}: about ${formatAge(behind)} of Bitcoin ${CHAIN_NAME[status.bitcoin_chain]} history still to go.`;
}

export function managedStageSummary(status: ManagedLndStatus, nowSeconds: number): StageSummary {
  switch (status.stage) {
    case "unavailable":
      return { tone: "neutral", label: "Not available", detail: status.unavailable_reason ?? "The built-in node cannot be used here." };
    case "not_selected":
      return { tone: "neutral", label: "Not in use", detail: "The built-in node is not selected. Nothing is running." };
    case "not_installed":
      return { tone: "neutral", label: "Not downloaded", detail: "LND has not been downloaded yet. Nothing is running." };
    case "no_wallet":
      return { tone: "neutral", label: "No wallet yet", detail: "LND is downloaded. The node has no wallet, so it is not running." };
    case "starting":
      return { tone: "progress", label: "Starting", detail: "The node is starting. This usually takes under a minute." };
    case "unlocking":
      return { tone: "progress", label: "Unlocking", detail: "The node is running and its wallet is being unlocked." };
    case "syncing":
      return { tone: "progress", label: "Catching up", detail: describeSyncProgress(status, nowSeconds) };
    case "ready":
      return {
        tone: "ok",
        label: "Running",
        detail: `The node is running and up to date with Bitcoin ${CHAIN_NAME[status.bitcoin_chain]}. It can only pay or be paid through a channel (steps 4 and 5).`,
      };
  }
}

/** Stages in which the state is expected to change by itself soon. */
export function isSettling(stage: ManagedLndStatus["stage"]): boolean {
  return stage === "starting" || stage === "unlocking" || stage === "syncing";
}

// ------------------------------------------------------------- channels ---

export const CHANNEL_STATE_LABEL: Record<ManagedLndChannelState, string> = {
  opening: "Opening",
  active: "Open",
  offline: "Peer offline",
  closing: "Closing",
};

export const CHANNEL_STATE_TONE: Record<ManagedLndChannelState, Tone> = {
  opening: "progress",
  active: "ok",
  offline: "warn",
  closing: "neutral",
};

const NODE_KEY = /^0[23][0-9a-fA-F]{64}$/;

/** `pubkey@host:port` with a plausible key and port. The backend makes the real decision. */
export function peerLooksComplete(text: string): boolean {
  const [key, address, ...rest] = text.trim().split("@");
  if (rest.length > 0 || address === undefined || !NODE_KEY.test(key)) return false;
  const colon = address.lastIndexOf(":");
  if (colon <= 0) return false;
  const port = Number(address.slice(colon + 1));
  return /^\d+$/.test(address.slice(colon + 1)) && port > 0 && port < 65536;
}

export interface ChannelForm {
  peer: string;
  /** null when the field does not hold a whole number. */
  local: number | null;
  push: number | null;
}

type ChannelLimits = Pick<ManagedLndWallet, "confirmed_sats" | "min_channel_sats" | "max_channel_sats" | "min_opener_remainder_sats" | "funding_overhead_sats">;

/**
 * Why the channel form cannot be submitted yet, or null. Mirrors the checks
 * the backend makes, so the reason is visible before anything is sent.
 */
export function checkChannelForm(form: ChannelForm, limits: ChannelLimits): string | null {
  if (!peerLooksComplete(form.peer)) return "Enter the peer as pubkey@host:port, or pick one from the list.";
  if (form.local === null) return "Enter the channel size in sats as a whole number.";
  if (form.push === null) return "Enter the amount to hand over in sats as a whole number, or leave it empty.";
  if (form.local < limits.min_channel_sats) return `The smallest channel is ${formatSats(limits.min_channel_sats)}.`;
  if (form.local > limits.max_channel_sats) return `The largest channel is ${formatSats(limits.max_channel_sats)}.`;
  const maxPush = form.local - limits.min_opener_remainder_sats;
  if (form.push > maxPush) {
    return `At least ${formatSats(limits.min_opener_remainder_sats)} must stay on your side to pay the channel's fees, so at most ${formatSats(maxPush)} can be handed over.`;
  }
  const needed = form.local + limits.funding_overhead_sats;
  if (limits.confirmed_sats < needed) {
    return `The wallet has ${formatSats(limits.confirmed_sats)} confirmed. A channel of ${formatSats(form.local)} needs about ${formatSats(needed)} to cover fees and what LND keeps back.`;
  }
  return null;
}
