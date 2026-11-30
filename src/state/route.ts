// State-based navigation: one window, no URLs.

export type Route =
  | { page: "dashboard" }
  | { page: "buy" }
  | { page: "offer"; publisher: string; offerId: string }
  | { page: "purchase"; id: string }
  | { page: "sell" }
  | { page: "sale"; id: string }
  | { page: "activity" }
  // `section` is the id of a Settings panel to scroll to on arrival.
  | { page: "settings"; section?: string };

export type Section = "dashboard" | "buy" | "sell" | "activity" | "settings";

/** Which sidebar entry a screen belongs to. */
export function sectionOf(route: Route): Section {
  switch (route.page) {
    case "offer":
    case "purchase":
      return "buy";
    case "sale":
      return "sell";
    default:
      return route.page;
  }
}

export const PAGE_NAME: Record<Route["page"], string> = {
  dashboard: "Dashboard",
  buy: "Buy",
  offer: "Offer details",
  purchase: "Purchase",
  sell: "Sell",
  sale: "Sale",
  activity: "Activity",
  settings: "Settings",
};

export function isTopLevel(route: Route): boolean {
  return route.page !== "offer" && route.page !== "purchase" && route.page !== "sale";
}
