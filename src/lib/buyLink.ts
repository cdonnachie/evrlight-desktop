import type { Network } from "../api/types";

/**
 * The Evrmore project's reference EvrLight buyer page. Not part of this
 * application: it is a separate web page that speaks the same protocol, and
 * someone can buy from a listing there with nothing installed but a
 * Lightning wallet.
 */
export const REFERENCE_BUYER_PAGE = "https://evrmoreorg.github.io/EvrLight_buyer/";

/** RFC 3986 unreserved characters; everything else is percent-encoded. */
function escapeValue(value: string): string {
    return Array.from(new TextEncoder().encode(value))
        .map((byte) => {
            const character = String.fromCharCode(byte);
            return /[A-Za-z0-9\-._~]/.test(character)
                ? character
                : `%${byte.toString(16).toUpperCase().padStart(2, "0")}`;
        })
        .join("");
}

/**
 * A link that opens the reference buyer page on one seller's offers for one
 * asset. It carries nothing private: the asset name and the seller's public
 * identity are in the offer that page reads anyway, and `buyer_privkey=random`
 * asks it to use a fresh throwaway identity instead of prompting for a key.
 *
 * Null for a private test chain, which a public page cannot reach, and for a
 * malformed identity. Must produce exactly what `buy_link` produces in
 * `crates/evrlight-core/src/nostr/events.rs`.
 */
export function buyLink(network: Network, asset: string, sellerPubkey: string): string | null {
    if (network !== "testnet" || !/^[0-9a-f]{64}$/.test(sellerPubkey)) return null;
    return (
        `${REFERENCE_BUYER_PAGE}?network=testnet&coin=${escapeValue(asset)}` +
        `&seller_keys=${sellerPubkey}&buyer_privkey=random`
    );
}
