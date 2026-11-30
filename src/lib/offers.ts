// Filtering and naming for market offers. Pure functions only.

import type { MarketOffer, Profile } from "../api/types";
import { parseDecimal, truncateMiddle } from "./format";
import { canStartOffer } from "./labels";
import { hexToNpub } from "./npub";

export interface OfferFilters {
  /** Text matched against the asset name. */
  asset: string;
  /** Maximum price per unit in sats, as typed. Empty means no limit. */
  maxPrice: string;
  /** Text matched against the seller's name, npub or hex key, or the publisher key. */
  seller: string;
  /** Hide offers that cannot be started (taken, withdrawn, expired). */
  hideUnavailable: boolean;
}

export const NO_FILTERS: OfferFilters = { asset: "", maxPrice: "", seller: "", hideUnavailable: false };

export function profileName(profile: Profile | null): string | null {
  const name = profile?.display_name?.trim() || profile?.name?.trim();
  return name ? name : null;
}

/** A key as people recognise it: npub when it is a valid key, otherwise the raw text. */
export function keyForDisplay(pubkeyHex: string): string {
  return hexToNpub(pubkeyHex) ?? pubkeyHex;
}

export function shortKey(pubkeyHex: string): string {
  return truncateMiddle(keyForDisplay(pubkeyHex), 12, 6);
}

/** Profile name if there is one, else a shortened key. */
export function sellerName(offer: MarketOffer): string {
  return profileName(offer.seller_profile) ?? shortKey(offer.event.offer.seller_pubkey);
}

function sellerHaystack(offer: MarketOffer): string {
  const seller = offer.event.offer.seller_pubkey;
  const publisher = offer.event.publisher;
  return [
    offer.seller_profile?.name,
    offer.seller_profile?.display_name,
    seller,
    hexToNpub(seller),
    publisher,
    hexToNpub(publisher),
  ]
    .filter((v): v is string => typeof v === "string")
    .join("\n")
    .toLowerCase();
}

export function filterOffers(offers: MarketOffer[], filters: OfferFilters): MarketOffer[] {
  const asset = filters.asset.trim().toLowerCase();
  const seller = filters.seller.trim().toLowerCase();
  const maxPrice = filters.maxPrice.trim() === "" ? null : parseDecimal(filters.maxPrice);
  return offers.filter((o) => {
    if (filters.hideUnavailable && !canStartOffer(o.availability)) return false;
    if (asset && !o.event.offer.asset_name.toLowerCase().includes(asset)) return false;
    if (maxPrice !== null && o.sats_per_unit > maxPrice) return false;
    if (seller && !sellerHaystack(o).includes(seller)) return false;
    return true;
  });
}

/** Offers that can be started first, then cheapest, then most recently refreshed. */
export function sortOffers(offers: MarketOffer[]): MarketOffer[] {
  const rank = (o: MarketOffer) => (o.availability === "open" ? 0 : o.availability === "stale" ? 1 : 2);
  return [...offers].sort(
    (a, b) =>
      rank(a) - rank(b) ||
      a.event.offer.asset_name.localeCompare(b.event.offer.asset_name) ||
      a.sats_per_unit - b.sats_per_unit ||
      a.age_secs - b.age_secs,
  );
}
