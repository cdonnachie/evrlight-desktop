import type { ListingCapacity, SellingCapacity } from "../api/types";

/** What holds this listing's next sale back, in plain words. */
export function limitReason(listing: ListingCapacity): string {
  switch (listing.limit) {
    case "listing":
      return "the largest quantity this listing offers";
    case "inventory":
      return "what the wallet holds of the asset";
    case "lightning":
      return "what Lightning can receive in one payment";
    case "nothing":
      return "the wallet holding less than the smallest quantity, so nothing can be sold";
    case "unknown":
      return "nothing known: the Lightning node's channels could not be read, so capacity was not checked";
  }
}

/**
 * True when room to receive is what stops a bigger sale. That room is not
 * replaced by selling: every sale moves it to this node's side of the
 * channel, and only paying out moves it back.
 */
export function needsRoomToReceive(capacity: SellingCapacity): boolean {
  return capacity.listings.some((listing) => listing.limit === "lightning");
}
