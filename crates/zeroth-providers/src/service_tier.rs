//! Service levels a provider can offer (`docs/providers/fast-mode.md`): the
//! tier records returned by `/models`, plus the per-session pick among them.
//!
//! The shared types come from [`zeroth_model::catalog`], keeping the model
//! chooser and status footer free of any gateway dependency. What remains
//! here is the module path and the code that talks to the wire.

pub use zeroth_model::catalog::{STANDARD_LABEL, ServiceTier, SpeedState};

#[cfg(test)]
mod tests {
    use super::*;

    /// The tier Codex calls fast mode.
    fn fast_mode() -> ServiceTier {
        ServiceTier::new("priority", "Fast", "1.5x speed, increased usage")
    }

    /// A distinct, faster tier that is not fast mode.
    fn ultra_mode() -> ServiceTier {
        ServiceTier::new("ultrafast", "Ultrafast", "The fastest available responses.")
    }

    #[test]
    fn the_priority_tier_is_fast_mode_whatever_it_is_called() {
        // Recognition keys off the wire id or the name "fast"; anything else
        // is a different tier.
        assert!(fast_mode().is_fast());
        let by_id = ServiceTier::new("priority", "Priority", "");
        assert!(by_id.is_fast());
        let by_name = ServiceTier::new("other", "fast", "");
        assert!(by_name.is_fast());
        assert!(!ultra_mode().is_fast(), "ultrafast is a tier of its own");
        assert_eq!(ServiceTier::fast().id, ServiceTier::FAST_ID);
    }

    #[test]
    fn a_tiers_label_is_its_lowercased_name() {
        // Users see the friendly name, never the request-level wire id.
        for (tier, want) in [(fast_mode(), "fast"), (ultra_mode(), "ultrafast")] {
            assert_eq!(tier.label(), want);
        }
        let unnamed = ServiceTier::new("priority", "", "").label();
        assert_eq!(unnamed, "priority");
    }

    #[test]
    fn a_model_that_lists_no_tier_has_no_speed_state() {
        let none_listed = SpeedState::new(Vec::new(), None);
        assert_eq!(none_listed, None);
        let stale_pick = SpeedState::new(Vec::new(), Some("priority".to_string()));
        assert_eq!(stale_pick, None, "nothing to select from an empty catalog");
    }

    #[test]
    fn a_saved_tier_the_model_offers_is_kept_and_one_it_does_not_is_dropped() {
        let offered = vec![fast_mode()];
        let picked = SpeedState::new(offered.clone(), Some("priority".to_string())).unwrap();
        assert_eq!(picked.selected(), Some(&fast_mode()));
        assert!(picked.is_fast());

        let missing = SpeedState::new(offered, Some("ultrafast".to_string())).unwrap();
        assert_eq!(missing.selected(), None, "falls back to standard");
        assert!(!missing.is_fast());
        assert_eq!(missing.tier, None, "the stale id is not kept around");
    }

    #[test]
    fn the_label_names_the_selection_or_standard() {
        let mut speed = SpeedState::new(vec![fast_mode()], None).unwrap();
        assert_eq!(speed.label(), STANDARD_LABEL);
        speed.toggle("priority");
        assert_eq!(speed.label(), "fast");
    }

    #[test]
    fn a_tier_command_is_named_by_its_lowercased_name() {
        // Mirrors `ServiceTierCommand::name = tier.name.to_lowercase()`:
        // a `Fast` tier becomes `/fast`, an `Ultrafast` one `/ultrafast`.
        // The wire id never names the command.
        assert_eq!(fast_mode().command_name(), "fast");
        assert_eq!(ultra_mode().command_name(), "ultrafast");
        let fallback = ServiceTier::new("priority", "", "").command_name();
        assert_eq!(
            fallback, "priority",
            "an unnamed tier borrows its id, just as its label does"
        );
    }

    #[test]
    fn a_tier_command_name_is_one_palette_token() {
        // A display name may contain spaces, slashes or capitals, but a
        // palette token is a bare `/word` (the query ends at whitespace).
        // So the name is slugged: runs of anything outside letters, digits,
        // `-` and `_` become one `-`, then the ends are trimmed.
        let slug = |name: &str| ServiceTier::new("x", name, "").command_name();
        assert_eq!(slug("Super Fast"), "super-fast");
        assert_eq!(slug(" Flex / Batch "), "flex-batch");
        assert_eq!(
            slug("!!!"),
            "",
            "no usable characters means no command, and the palette skips it"
        );
    }

    #[test]
    fn toggling_a_listed_tier_selects_it_and_toggling_it_again_is_standard() {
        // The UI command selects a tier when it differs from the current
        // one, and selects the explicit default when the same tier is
        // chosen again.
        let mut speed = SpeedState::new(vec![fast_mode()], None).unwrap();
        assert_eq!(speed.toggle("priority"), Some(fast_mode()), "none → fast");
        assert_eq!(speed.tier.as_deref(), Some("priority"));
        assert_eq!(speed.toggle("priority"), None, "fast → none");
        assert_eq!(speed.tier, None);
    }

    #[test]
    fn toggling_another_listed_tier_switches_straight_to_it() {
        // Selecting fast and then ultrafast jumps directly: commands are
        // switches, not steps around a ring.
        let listed = vec![fast_mode(), ultra_mode()];
        let mut speed = SpeedState::new(listed, None).unwrap();
        assert_eq!(speed.toggle("priority"), Some(fast_mode()));
        assert_eq!(speed.toggle("ultrafast"), Some(ultra_mode()));
        assert!(!speed.is_fast(), "ultrafast is not fast mode");
        assert_eq!(speed.label(), "ultrafast");
        assert_eq!(speed.toggle("ultrafast"), None);
        assert_eq!(speed.tier, None);
    }

    #[test]
    fn toggling_a_tier_the_model_does_not_list_changes_nothing() {
        // Never panics: only listed tiers reach the palette, so an unknown
        // id comes from a stale caller and the current choice is returned.
        let chosen = SpeedState::new(vec![fast_mode()], Some("priority".to_string())).unwrap();
        let mut speed = chosen;
        assert_eq!(
            speed.toggle("ultrafast"),
            Some(fast_mode()),
            "the current choice stands"
        );
        assert_eq!(speed.tier.as_deref(), Some("priority"));
    }

    #[test]
    fn a_tier_round_trips_through_json_and_omits_an_empty_description() {
        // The blob stored in `config.json`
        // (`docs/state/per-directory-state.md`).
        let encoded = serde_json::to_string(&fast_mode()).unwrap();
        let decoded: ServiceTier = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, fast_mode());

        let bare = serde_json::to_string(&ServiceTier::fast()).unwrap();
        assert!(!bare.contains("description"), "{bare}");
        let wire_form: ServiceTier =
            serde_json::from_str(r#"{"id":"priority","name":"Fast"}"#).unwrap();
        assert_eq!(wire_form, ServiceTier::fast());
    }
}
