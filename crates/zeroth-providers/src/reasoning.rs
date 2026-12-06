//! Thinking levels — the data behind the Ctrl+T cycle.
//!
//! A model that supports reasoning says so in its `/v1/models` entry
//! ([`ReasoningSupport`]). Ctrl+T advances the current [`ThinkingMode`], and
//! that choice is serialized into each request (`docs/providers/reasoning.md`).
//! Everything here is pure and covered by unit tests; HTTP lives elsewhere.

use serde_json::json;

pub use zeroth_model::catalog::{ReasoningEffort, ReasoningSupport, ThinkingMode};

/// The bare effort name a mode contributes on wires that want the level by
/// itself instead of inside [`reasoning_body`]'s object: GitHub Copilot's chat
/// completions (top-level `reasoning_effort`, `docs/providers/copilot.md`) and
/// the Responses API (the `effort` member of its `reasoning` object,
/// `docs/providers/chatgpt.md`).
///
/// Only a concrete effort is ever sent this way. `On` delegates to the model's
/// default, and `Off` is signalled by leaving the parameter out, which matches
/// how those opt-in APIs behave — neither offers a disable switch. Copilot
/// answers an unknown value with a misleading `model_not_supported` 400, so
/// callers only offer levels the model record actually advertised.
#[must_use]
pub fn effort_label(mode: ThinkingMode) -> Option<&'static str> {
    if let ThinkingMode::Effort(level) = mode {
        Some(level.as_str())
    } else {
        None
    }
}

/// The top-level `reasoning_effort` string for a mode, using OpenAI's own
/// spelling for chat-completions servers that read it directly
/// (`docs/providers/user-providers.md`). Here `Off` does have a value — `none`
/// — because omitting the field would let a reasoning model use its default
/// rather than disable reasoning. `On` sends nothing.
#[must_use]
pub fn reasoning_effort_value(mode: ThinkingMode) -> Option<&'static str> {
    match mode {
        ThinkingMode::Off => Some("none"),
        ThinkingMode::On => None,
        ThinkingMode::Effort(level) => Some(level.as_str()),
    }
}

/// The `reasoning` object for a request: a level, a disable flag, or nothing
/// for [`ThinkingMode::On`] (meaning the model's own default). The
/// application's payload builder adds Venice's `disable_thinking` companion
/// when the provider supports a `venice_parameters` table.
#[must_use]
pub fn reasoning_body(mode: ThinkingMode) -> Option<serde_json::Value> {
    match mode {
        ThinkingMode::Effort(level) => Some(json!({"effort": level.as_str()})),
        ThinkingMode::On => None,
        ThinkingMode::Off => Some(json!({"enabled": false})),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effort_labels_round_trip() {
        for level in ReasoningEffort::LADDER {
            let parsed = ReasoningEffort::parse(level.as_str());
            assert_eq!(parsed, Some(*level));
        }
        let parse = ReasoningEffort::parse;
        assert_eq!(parse("medium"), Some(ReasoningEffort::Medium));
        assert_eq!(parse("XHigh"), Some(ReasoningEffort::XHigh));
        assert_eq!(parse("nope"), None);
        assert_eq!(parse(""), None);
    }

    #[test]
    fn ladder_orders_minimal_to_max() {
        let labels: Vec<&str> = ReasoningEffort::LADDER
            .iter()
            .map(|level| level.as_str())
            .collect();
        let expected = ["minimal", "low", "medium", "high", "xhigh", "max", "ultra"];
        assert_eq!(labels, expected);
    }

    #[test]
    fn mode_labels_round_trip() {
        assert_eq!(ThinkingMode::Off.label(), "off");
        assert_eq!(ThinkingMode::On.label(), "on");
        let medium = ThinkingMode::Effort(ReasoningEffort::Medium);
        assert_eq!(medium.label(), "medium");
        let ladder = [
            ThinkingMode::Off,
            ThinkingMode::On,
            ThinkingMode::Effort(ReasoningEffort::XHigh),
        ];
        for mode in ladder {
            let back = ThinkingMode::parse(mode.label());
            assert_eq!(back, Some(mode));
        }
        assert_eq!(ThinkingMode::parse("bogus"), None);
    }

    /// The usual advertisement: a three-step ladder that may be turned off.
    fn three_efforts() -> ReasoningSupport {
        let levels = vec![
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
        ];
        ReasoningSupport {
            efforts: levels,
            can_disable: true,
            default_effort: None,
        }
    }

    #[test]
    fn modes_cycle_off_then_the_effort_ladder() {
        let modes = three_efforts().modes();
        let want = vec![
            ThinkingMode::Off,
            ThinkingMode::Effort(ReasoningEffort::Low),
            ThinkingMode::Effort(ReasoningEffort::Medium),
            ThinkingMode::Effort(ReasoningEffort::High),
        ];
        assert_eq!(modes, want);
    }

    #[test]
    fn a_mandatory_reasoner_has_no_off_mode() {
        // Like OpenRouter's kimi-k3: always thinking, only "max" accepted.
        let model = ReasoningSupport {
            efforts: vec![ReasoningEffort::Max],
            can_disable: false,
            default_effort: None,
        };
        let want = vec![ThinkingMode::Effort(ReasoningEffort::Max)];
        assert_eq!(model.modes(), want);
    }

    #[test]
    fn an_effortless_reasoner_toggles_on_off() {
        // Venice can advertise reasoning without claiming any efforts (the
        // Claude-via-Agent-Zero shape). With no parameter to send, the cycle
        // is simply off and on, the latter meaning the model's own default.
        let model = ReasoningSupport {
            efforts: vec![],
            can_disable: true,
            default_effort: None,
        };
        let want = vec![ThinkingMode::Off, ThinkingMode::On];
        assert_eq!(model.modes(), want);
    }

    #[test]
    fn default_mode_prefers_low() {
        let low = ThinkingMode::Effort(ReasoningEffort::Low);
        assert_eq!(three_efforts().default_mode(), low);
    }

    #[test]
    fn default_mode_falls_back_to_the_models_default_effort() {
        // deepseek-v4-flash on OpenRouter: xhigh/high offered, default high.
        let model = ReasoningSupport {
            efforts: vec![ReasoningEffort::High, ReasoningEffort::XHigh],
            can_disable: true,
            default_effort: Some(ReasoningEffort::High),
        };
        let wanted = ThinkingMode::Effort(ReasoningEffort::High);
        assert_eq!(model.default_mode(), wanted);
    }

    #[test]
    fn default_mode_without_low_or_a_default_takes_the_lowest() {
        let model = ReasoningSupport {
            efforts: vec![
                ReasoningEffort::Medium,
                ReasoningEffort::High,
                ReasoningEffort::XHigh,
                ReasoningEffort::Max,
            ],
            can_disable: true,
            default_effort: None,
        };
        let wanted = ThinkingMode::Effort(ReasoningEffort::Medium);
        assert_eq!(model.default_mode(), wanted);
    }

    #[test]
    fn default_mode_of_an_effortless_reasoner_is_on() {
        let model = ReasoningSupport {
            efforts: vec![],
            can_disable: true,
            default_effort: None,
        };
        let wanted = ThinkingMode::On;
        assert_eq!(model.default_mode(), wanted);
    }

    #[test]
    fn a_stale_default_effort_outside_the_ladder_is_ignored() {
        // A default only counts when it is also in the offered list; else the
        // low and then lowest fallbacks decide.
        let model = ReasoningSupport {
            efforts: vec![ReasoningEffort::Medium, ReasoningEffort::High],
            can_disable: true,
            default_effort: Some(ReasoningEffort::Max),
        };
        let wanted = ThinkingMode::Effort(ReasoningEffort::Medium);
        assert_eq!(model.default_mode(), wanted);
    }

    #[test]
    fn next_mode_cycles_and_wraps() {
        let model = three_efforts();
        let low = ThinkingMode::Effort(ReasoningEffort::Low);
        let medium = ThinkingMode::Effort(ReasoningEffort::Medium);
        let high = ThinkingMode::Effort(ReasoningEffort::High);
        assert_eq!(model.next_mode(ThinkingMode::Off), low);
        assert_eq!(model.next_mode(low), medium);
        assert_eq!(model.next_mode(medium), high);
        assert_eq!(model.next_mode(high), ThinkingMode::Off, "wraps to Off");
    }

    #[test]
    fn next_mode_from_an_unknown_current_lands_on_the_default() {
        // A persisted mode the model stopped offering must not freeze the
        // cycle: advance to the default rather than getting stuck or panicking.
        let model = three_efforts();
        let stale = ThinkingMode::Effort(ReasoningEffort::Max);
        assert_eq!(model.next_mode(stale), model.default_mode());
    }

    #[test]
    fn single_mode_support_cycles_in_place() {
        let model = ReasoningSupport {
            efforts: vec![ReasoningEffort::Max],
            can_disable: false,
            default_effort: None,
        };
        let max = ThinkingMode::Effort(ReasoningEffort::Max);
        assert_eq!(model.next_mode(max), max);
    }

    #[test]
    fn copilot_spells_an_effort_as_a_top_level_string() {
        // The Copilot chat-completions endpoint knows `reasoning_effort` but
        // not the `reasoning` object; sending that unknown field could draw a
        // 400 that blames the model.
        assert_eq!(
            effort_label(ThinkingMode::Effort(ReasoningEffort::High)),
            Some("high")
        );
        assert_eq!(
            effort_label(ThinkingMode::Effort(ReasoningEffort::Minimal)),
            Some("minimal")
        );
        // On delegates to the model default; Off omits reasoning entirely.
        assert_eq!(effort_label(ThinkingMode::On), None);
        assert_eq!(effort_label(ThinkingMode::Off), None);
    }

    #[test]
    fn reasoning_body_maps_the_modes() {
        use serde_json::json;
        let medium = ThinkingMode::Effort(ReasoningEffort::Medium);
        let body = reasoning_body(medium);
        assert_eq!(body, Some(json!({"effort": "medium"})));
        let off = reasoning_body(ThinkingMode::Off);
        assert_eq!(off, Some(json!({"enabled": false})));
        // On means the model's own default, so there is no key at all.
        assert_eq!(reasoning_body(ThinkingMode::On), None);
    }

    #[test]
    fn a_reasoning_effort_server_hears_off_as_none() {
        // This is OpenAI's top-level string, read directly rather than via a
        // `reasoning` object (`reasoning_param`,
        // docs/providers/user-providers.md). Unlike Copilot's opt-in form,
        // Off has the word `none`; omitting it would leave the model at its
        // default rather than disabling reasoning.
        let xhigh = ThinkingMode::Effort(ReasoningEffort::XHigh);
        assert_eq!(reasoning_effort_value(xhigh), Some("xhigh"));
        assert_eq!(reasoning_effort_value(ThinkingMode::Off), Some("none"));
        assert_eq!(reasoning_effort_value(ThinkingMode::On), None);
    }
}
