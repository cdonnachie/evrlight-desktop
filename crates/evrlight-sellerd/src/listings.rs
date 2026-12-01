//! Making what is published match the configuration file.
//!
//! The file is the truth. On startup the daemon compares it with the
//! listings already in its database (there will be some after a restart) and
//! does the smallest set of things that makes them agree. Deciding is kept
//! separate from doing, and tested on its own, because the doing withdraws
//! real listings.

use evrlight_core::seller::Listing;

use crate::config::ListingConfig;

/// What identifies a listing's terms, so a change in the file can be seen.
///
/// The numbers come from the same literals in both directions, so comparing
/// them exactly is right: a tolerance would hide a real change of price.
#[derive(Clone, Debug, PartialEq)]
pub struct Terms {
    pub asset: String,
    pub min_quantity: f64,
    pub max_quantity: f64,
    pub sats_per_unit: f64,
    pub evr_bundle_amount: f64,
    /// Carries what the bundled EVR is charged for.
    pub rate_evr_per_btc: f64,
    /// The one-satoshi fee that makes the reference buyer page show an offer.
    pub fee: f64,
    pub announce: bool,
}

impl Terms {
    /// What is live.
    pub fn of(listing: &Listing) -> Terms {
        Terms {
            asset: listing.asset_name.clone(),
            min_quantity: listing.min_quantity,
            max_quantity: listing.max_quantity,
            sats_per_unit: listing.sats_per_unit,
            evr_bundle_amount: listing.evr_bundle_amount,
            rate_evr_per_btc: listing.rate_evr_per_btc,
            fee: listing.fee,
            announce: listing.announce,
        }
    }

    /// What the file asks for. The two derived values are worked out exactly
    /// as the seller engine's `build_terms` does.
    pub fn wanted(config: &ListingConfig) -> Terms {
        Terms {
            asset: config.asset.trim().to_string(),
            min_quantity: config.min_quantity,
            max_quantity: config.max_quantity,
            sats_per_unit: config.sats_per_unit,
            evr_bundle_amount: config.evr_bundle_amount,
            rate_evr_per_btc: config.evr_bundle_amount / config.evr_bundle_price_sats * 1e8,
            fee: if config.reference_page_compatible { 1.0 } else { 0.0 },
            announce: config.announce,
        }
    }
}

/// One listing already in the database, reduced to what deciding needs.
#[derive(Clone, Debug)]
pub struct Live {
    pub id: String,
    pub created_at: u64,
    pub terms: Terms,
}

impl Live {
    pub fn of(listing: &Listing) -> Live {
        Live { id: listing.id.clone(), created_at: listing.created_at, terms: Terms::of(listing) }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Nothing is published for this asset. `config` indexes the file's list.
    Create { config: usize },
    /// Published, but not on the terms the file now gives.
    Replace { listing_id: String, config: usize },
    /// Published, and not in the file any more.
    Withdraw { listing_id: String },
}

/// Decide what to do. Nothing here touches anything.
pub fn plan(configured: &[ListingConfig], live: &[Live]) -> Vec<Action> {
    let mut actions = Vec::new();
    // Newest first, so that where there is more than one listing for an
    // asset (the desktop application allows it) the newest is the one kept.
    let mut by_age: Vec<&Live> = live.iter().collect();
    by_age.sort_by(|a, b| b.created_at.cmp(&a.created_at).then_with(|| a.id.cmp(&b.id)));

    let mut kept: Vec<&str> = Vec::new();
    for (index, config) in configured.iter().enumerate() {
        let wanted = Terms::wanted(config);
        match by_age.iter().find(|l| l.terms.asset == wanted.asset) {
            Some(found) => {
                kept.push(&found.id);
                if found.terms != wanted {
                    actions.push(Action::Replace { listing_id: found.id.clone(), config: index });
                }
            }
            None => actions.push(Action::Create { config: index }),
        }
    }
    for listing in &by_age {
        if !kept.contains(&listing.id.as_str()) {
            actions.push(Action::Withdraw { listing_id: listing.id.clone() });
        }
    }
    actions
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(asset: &str, sats_per_unit: f64) -> ListingConfig {
        ListingConfig {
            asset: asset.into(),
            min_quantity: 1.0,
            max_quantity: 10.0,
            sats_per_unit,
            evr_bundle_amount: 1.0,
            evr_bundle_price_sats: 1.0,
            reference_page_compatible: true,
            valid_for_secs: None,
            announce: false,
        }
    }

    fn live(id: &str, created_at: u64, config: &ListingConfig) -> Live {
        Live { id: id.into(), created_at, terms: Terms::wanted(config) }
    }

    #[test]
    fn nothing_to_do_when_what_is_published_is_what_the_file_says() {
        let file = vec![config("TICKET", 1000.0)];
        assert_eq!(plan(&file, &[live("a", 100, &file[0])]), vec![]);
    }

    #[test]
    fn a_listing_in_the_file_but_not_published_is_created() {
        let file = vec![config("TICKET", 1000.0), config("BADGE", 50.0)];
        assert_eq!(
            plan(&file, &[live("a", 100, &file[0])]),
            vec![Action::Create { config: 1 }],
            "only the missing one"
        );
        assert_eq!(plan(&file, &[]), vec![Action::Create { config: 0 }, Action::Create { config: 1 }]);
    }

    #[test]
    fn a_price_change_in_the_file_replaces_what_is_published() {
        let old = config("TICKET", 1000.0);
        let file = vec![config("TICKET", 1100.0)];
        assert_eq!(
            plan(&file, &[live("a", 100, &old)]),
            vec![Action::Replace { listing_id: "a".into(), config: 0 }]
        );
    }

    /// Every field that is part of the terms has to be noticed, or a change
    /// in the file would quietly go on selling at the old terms.
    #[test]
    fn every_term_that_changes_is_noticed() {
        let base = config("TICKET", 1000.0);
        let mut changes = vec![
            ListingConfig { min_quantity: 2.0, ..base.clone() },
            ListingConfig { max_quantity: 9.0, ..base.clone() },
            ListingConfig { sats_per_unit: 1001.0, ..base.clone() },
            ListingConfig { evr_bundle_amount: 1.5, ..base.clone() },
            ListingConfig { evr_bundle_price_sats: 2.0, ..base.clone() },
            ListingConfig { reference_page_compatible: false, ..base.clone() },
            ListingConfig { announce: true, ..base.clone() },
        ];
        for changed in changes.drain(..) {
            let file = vec![changed.clone()];
            assert_eq!(
                plan(&file, &[live("a", 100, &base)]),
                vec![Action::Replace { listing_id: "a".into(), config: 0 }],
                "{changed:?}"
            );
        }
        // And a change of nothing at all is not a change.
        assert_eq!(plan(&[base.clone()], &[live("a", 100, &base)]), vec![]);
    }

    #[test]
    fn a_listing_taken_out_of_the_file_is_withdrawn() {
        let gone = config("BADGE", 50.0);
        let file = vec![config("TICKET", 1000.0)];
        let actions = plan(&file, &[live("a", 100, &file[0]), live("b", 90, &gone)]);
        assert_eq!(actions, vec![Action::Withdraw { listing_id: "b".into() }]);
    }

    #[test]
    fn where_two_are_published_for_one_asset_the_newest_is_kept() {
        let file = vec![config("TICKET", 1000.0)];
        let old_terms = config("TICKET", 900.0);
        let actions = plan(&file, &[live("old", 100, &old_terms), live("new", 200, &file[0])]);
        assert_eq!(actions, vec![Action::Withdraw { listing_id: "old".into() }], "the newest already matches");

        // And if the newest does not match, it is the one replaced.
        let actions = plan(&file, &[live("old", 100, &file[0]), live("new", 200, &old_terms)]);
        assert_eq!(
            actions,
            vec![
                Action::Replace { listing_id: "new".into(), config: 0 },
                Action::Withdraw { listing_id: "old".into() }
            ]
        );
    }

    #[test]
    fn an_empty_file_withdraws_everything() {
        let file = config("TICKET", 1000.0);
        assert_eq!(plan(&[], &[live("a", 100, &file)]), vec![Action::Withdraw { listing_id: "a".into() }]);
    }
}
