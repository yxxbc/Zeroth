//! Speed tiers — what a model's `/models` record lists and the session's
//! choice over it (`docs/providers/fast-mode.md`).
//!
//! The vocabulary lives in [`zeroth_model::catalog`] so the `/model` picker and
//! the footer can name a tier without depending on the provider gateway; this
//! module keeps the path and the wire-side callers.

pub use zeroth_model::catalog::{STANDARD_LABEL, ServiceTier, SpeedState};

#[cfg(test)]
mod tests {
    use super::*;

    fn fast() -> ServiceTier {
        ServiceTier::new("priority", "Fast", "1.5x speed, increased usage")
    }

    fn ultrafast() -> ServiceTier {
        ServiceTier::new("ultrafast", "Ultrafast", "The fastest available responses.")
    }

    #[test]
    fn the_priority_tier_is_fast_mode_whatever_it_is_called() {
        // The wire id is what the request carries; the name is what the
        // catalog shows. Either spelling of "fast" is the fast tier.
        assert!(fast().is_fast());
        assert!(ServiceTier::new("priority", "Priority", "").is_fast());
        assert!(ServiceTier::new("other", "fast", "").is_fast());
        assert!(!ultrafast().is_fast(), "ultrafast is a tier of its own");
        assert!(ServiceTier::fast().is_fast());
        assert_eq!(ServiceTier::fast().id, ServiceTier::FAST_ID);
    }

    #[test]
    fn a_tiers_label_is_its_lowercased_name() {
        // The footer and the toast wear the tier's name as codex's session
        // header does — `fast` — never the wire id (`priority` says nothing
        // to a user who pressed /fast).
        assert_eq!(fast().label(), "fast");
        assert_eq!(ultrafast().label(), "ultrafast");
        assert_eq!(ServiceTier::new("priority", "", "").label(), "priority");
    }

    #[test]
    fn a_model_that_lists_no_tier_has_no_speed_state() {
        assert_eq!(SpeedState::new(Vec::new(), None), None);
        assert_eq!(
            SpeedState::new(Vec::new(), Some("priority".to_string())),
            None,
            "a saved choice over an empty catalog is nothing to select"
        );
    }

    #[test]
    fn a_saved_tier_the_model_offers_is_kept_and_one_it_does_not_is_dropped() {
        let kept = SpeedState::new(vec![fast()], Some("priority".to_string())).unwrap();
        assert_eq!(kept.selected(), Some(&fast()));
        assert!(kept.is_fast());
        let dropped = SpeedState::new(vec![fast()], Some("ultrafast".to_string())).unwrap();
        assert_eq!(dropped.selected(), None, "back to standard");
        assert!(!dropped.is_fast());
        assert_eq!(dropped.tier, None, "the stale id is not kept around");
    }

    #[test]
    fn the_label_names_the_selection_or_standard() {
        let mut state = SpeedState::new(vec![fast()], None).unwrap();
        assert_eq!(state.label(), STANDARD_LABEL);
        state.toggle("priority");
        assert_eq!(state.label(), "fast");
    }

    #[test]
    fn a_tier_command_is_named_by_its_lowercased_name() {
        // Codex's rule (`ServiceTierCommand::name = tier.name.to_lowercase()`):
        // the row is `/fast` for `Fast` and `/ultrafast` for `Ultrafast` —
        // never the wire id, since `/priority` says nothing to a user.
        assert_eq!(fast().command_name(), "fast");
        assert_eq!(ultrafast().command_name(), "ultrafast");
        assert_eq!(
            ServiceTier::new("priority", "", "").command_name(),
            "priority",
            "a nameless tier is named by its id, as its label is"
        );
    }

    #[test]
    fn a_tier_command_name_is_one_palette_token() {
        // A name a catalog could someday carry — spaces, a slash, capitals —
        // still has to sit in a bare `/token` (`command_query` ends the
        // token at whitespace), so the name is slugged: anything but
        // letters, digits and `-`/`_` folds to `-`, runs collapse, and the
        // ends are trimmed.
        assert_eq!(
            ServiceTier::new("x", "Super Fast", "").command_name(),
            "super-fast"
        );
        assert_eq!(
            ServiceTier::new("x", " Flex / Batch ", "").command_name(),
            "flex-batch"
        );
        assert_eq!(
            ServiceTier::new("x", "!!!", "").command_name(),
            "",
            "nothing usable leaves no name — the palette skips such a tier"
        );
    }

    #[test]
    fn toggling_a_listed_tier_selects_it_and_toggling_it_again_is_standard() {
        // Codex's `toggle_service_tier_from_ui`: the command's tier when it
        // is not the selection, the explicit default when it is.
        let mut state = SpeedState::new(vec![fast()], None).unwrap();
        assert_eq!(state.toggle("priority"), Some(fast()), "standard → fast");
        assert_eq!(state.tier.as_deref(), Some("priority"));
        assert_eq!(state.toggle("priority"), None, "fast → standard");
        assert_eq!(state.tier, None);
    }

    #[test]
    fn toggling_another_listed_tier_switches_straight_to_it() {
        // `/fast` then `/ultrafast` lands on ultrafast with no standard step
        // between: each command is its own switch, not a stop on a cycle.
        let mut state = SpeedState::new(vec![fast(), ultrafast()], None).unwrap();
        assert_eq!(state.toggle("priority"), Some(fast()));
        assert_eq!(state.toggle("ultrafast"), Some(ultrafast()));
        assert!(!state.is_fast(), "ultrafast is not the fast tier");
        assert_eq!(state.label(), "ultrafast");
        assert_eq!(state.toggle("ultrafast"), None);
        assert_eq!(state.tier, None);
    }

    #[test]
    fn toggling_a_tier_the_model_does_not_list_changes_nothing() {
        // Total rather than panicking: the palette only ever offers listed
        // tiers, so an unlisted id is a stale caller, and the answer is the
        // selection as it stands.
        let mut state = SpeedState::new(vec![fast()], Some("priority".to_string())).unwrap();
        assert_eq!(
            state.toggle("ultrafast"),
            Some(fast()),
            "the selection stands"
        );
        assert_eq!(state.tier.as_deref(), Some("priority"));
    }

    #[test]
    fn a_tier_round_trips_through_json_and_omits_an_empty_description() {
        // The blob `config.json` keeps (`docs/state/per-directory-state.md`): the
        // legacy marker's tier has no description to write.
        let json = serde_json::to_string(&fast()).unwrap();
        assert_eq!(serde_json::from_str::<ServiceTier>(&json).unwrap(), fast());
        let bare = serde_json::to_string(&ServiceTier::fast()).unwrap();
        assert!(!bare.contains("description"), "{bare}");
        let parsed: ServiceTier =
            serde_json::from_str(r#"{"id":"priority","name":"Fast"}"#).unwrap();
        assert_eq!(parsed, ServiceTier::fast());
    }
}
