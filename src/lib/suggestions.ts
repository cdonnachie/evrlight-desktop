// Buyers' price suggestions: public wishes that commit nobody. Not offers.

import type { MarketSuggestion, PriceSuggestion } from "../api/types";
import { parseDecimal } from "./format";

const SATS_PER_BTC = 100_000_000;

/** The coin name of a suggestion for plain EVR rather than an asset. */
export const SUGGESTION_EVR = "EVR";

/** A suggestion's rate (units per bitcoin) as a price per unit. */
export function suggestionSatsPerUnit(suggestion: PriceSuggestion): number {
  return SATS_PER_BTC / suggestion.exchange_rate;
}

/** A number as a person would type it into a form: no exponent, no float noise. */
export function plainNumber(value: number): string {
  const rounded = Number(value.toPrecision(12));
  const text = String(rounded);
  return text.includes("e") ? rounded.toFixed(8).replace(/\.?0+$/, "") : text;
}

export interface SuggestionForm {
  asset: string;
  price: string;
  quantity: string;
}

export interface SuggestionValues {
  asset: string;
  satsPerUnit: number;
  quantity: number;
}

export interface CheckedSuggestion {
  values: SuggestionValues | null;
  errors: Partial<Record<keyof SuggestionForm, string>>;
}

/**
 * The same rules the backend applies to an asset name, so that the form can
 * say what is wrong before anything is sent. The backend checks again.
 */
function assetNameProblem(name: string): string | null {
  if (name === "") return "Enter the asset's name.";
  if (name === SUGGESTION_EVR) return "This application buys assets, not plain EVR.";
  if (name.length < 3 || name.length > 32) return "An asset name has 3 to 32 characters.";
  if (!/^[A-Za-z0-9@$%&*(){}[\].?:#!_-]+$/.test(name)) return "That is not a valid asset name.";
  if (name.startsWith("$") || name.startsWith("#")) return "Restricted and qualifier assets are not supported.";
  return null;
}

export function checkSuggestionForm(form: SuggestionForm): CheckedSuggestion {
  const errors: CheckedSuggestion["errors"] = {};
  const asset = form.asset.trim();
  const assetProblem = assetNameProblem(asset);
  if (assetProblem) errors.asset = assetProblem;

  const price = parseDecimal(form.price);
  if (form.price.trim() === "") errors.price = "Enter a price.";
  else if (price === null || price <= 0) errors.price = "Enter a price above zero, in sats.";

  const quantity = parseDecimal(form.quantity);
  // No listing can sell less than one whole unit.
  if (quantity === null || quantity < 1) errors.quantity = "Enter a quantity of at least 1.";

  if (Object.keys(errors).length > 0 || price === null || quantity === null) return { values: null, errors };
  return { values: { asset, satsPerUnit: price, quantity }, errors };
}

/** Suggestions for assets the wallet holds first, then the most recently refreshed. */
export function sortSuggestions(all: MarketSuggestion[], held: readonly string[]): MarketSuggestion[] {
  const rank = (s: MarketSuggestion) => (held.includes(s.suggestion.coin) ? 0 : 1);
  return [...all].sort(
    (a, b) => rank(a) - rank(b) || a.age_secs - b.age_secs || a.publisher.localeCompare(b.publisher),
  );
}

export interface ListingPrefill {
  asset: string;
  price: string;
  max: string;
}

/** Starting values for a listing that would answer a suggestion. The seller still reviews and publishes it. */
export function listingFromSuggestion(suggestion: MarketSuggestion): ListingPrefill {
  return {
    asset: suggestion.suggestion.coin,
    price: plainNumber(suggestion.sats_per_unit),
    max: plainNumber(Math.max(1, suggestion.suggestion.qty)),
  };
}

/** Everyone's suggestions for one asset, the highest price first. */
export function suggestionsForAsset(all: MarketSuggestion[], asset: string): MarketSuggestion[] {
  return all
    .filter((s) => s.suggestion.coin === asset)
    .sort((a, b) => b.sats_per_unit - a.sats_per_unit || a.age_secs - b.age_secs || a.publisher.localeCompare(b.publisher));
}
