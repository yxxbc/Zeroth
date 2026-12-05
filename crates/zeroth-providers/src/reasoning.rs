//! Reasoning ("thinking") modes — the pure core behind the Ctrl+T cycle.
//!
//! A reasoning-capable model advertises what it supports in the provider's
//! `/v1/models` record ([`ReasoningSupport`]);
//! the user cycles the active [`ThinkingMode`] with Ctrl+T and the choice
//! rides the request payload (`docs/providers/reasoning.md`). Pure and unit-tested; no
//! HTTP here.

use serde_json::json;

pub use zeroth_model::catalog::{ReasoningEffort, ReasoningSupport, ThinkingMode};

/// A thinking mode's bare effort label, for the two wires that want the level
/// **on its own** rather than inside [`reasoning_body`]'s object: GitHub
/// Copilot's chat completions, where it is a top-level `reasoning_effort`
/// string (`docs/providers/copilot.md`), and the Responses API, where it is the
/// `effort` field of its own `reasoning` object (`docs/providers/chatgpt.md`).
///
/// Only an explicit effort rides the wire either way. `On` means "the model's
/// own default", and `Off` is expressed by **omitting** the parameter —
/// which is what both of those APIs' opt-in reasoning does anyway, neither
/// having a disable to send. On Copilot an unrecognised value earns the
/// misleading `model_not_supported` 400 rather than a useful error, so the
/// levels offered are gated on what the model's own record advertised.
#[must_use]
pub fn effort_label(mode: ThinkingMode) -> Option<&'static str> {
    match mode {
        ThinkingMode::Effort(effort) => Some(effort.as_str()),
        ThinkingMode::On | ThinkingMode::Off => None,
    }
}

/// The request's top-level `reasoning_effort` value for a mode — OpenAI's own
/// spelling, for a chat-completions server that reads it rather than the
/// `reasoning` object (the direct effort request shape,
/// `docs/providers/user-providers.md`). Unlike [`effort_label`]'s opt-in wires, Off has
/// a word here — `none` — since omitting the field leaves a reasoning model
/// at its own default rather than turning it off; `On` sends nothing.
#[must_use]
pub fn reasoning_effort_value(mode: ThinkingMode) -> Option<&'static str> {
    match mode {
        ThinkingMode::Effort(effort) => Some(effort.as_str()),
        ThinkingMode::Off => Some("none"),
        ThinkingMode::On => None,
    }
}

/// The request's `reasoning` object for a mode: an explicit effort, a disable,
/// or nothing at all for [`ThinkingMode::On`] (the model's own default). The
/// Venice-side `disable_thinking` companion is applied by the payload builder
/// in the application, which knows whether the provider carries a
/// `venice_parameters` table.
#[must_use]
pub fn reasoning_body(mode: ThinkingMode) -> Option<serde_json::Value> {
    match mode {
        ThinkingMode::Off => Some(json!({"enabled": false})),
        ThinkingMode::On => None,
        ThinkingMode::Effort(effort) => Some(json!({"effort": effort.as_str()})),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effort_labels_round_trip() {
        for effort in ReasoningEffort::LADDER {
            assert_eq!(ReasoningEffort::parse(effort.as_str()), Some(*effort));
        }
        assert_eq!(
            ReasoningEffort::parse("medium"),
            Some(ReasoningEffort::Medium)
        );
        assert_eq!(
            ReasoningEffort::parse("XHigh"),
            Some(ReasoningEffort::XHigh)
        );
        assert_eq!(ReasoningEffort::parse("nope"), None);
        assert_eq!(ReasoningEffort::parse(""), None);
    }

    #[test]
    fn ladder_orders_minimal_to_max() {
        let labels: Vec<&str> = ReasoningEffort::LADDER.iter().map(|e| e.as_str()).collect();
        assert_eq!(
            labels,
            ["minimal", "low", "medium", "high", "xhigh", "max", "ultra"]
        );
    }

    #[test]
    fn mode_labels_round_trip() {
        assert_eq!(ThinkingMode::Off.label(), "off");
        assert_eq!(ThinkingMode::On.label(), "on");
        assert_eq!(
            ThinkingMode::Effort(ReasoningEffort::Medium).label(),
            "medium"
        );
        for mode in [
            ThinkingMode::Off,
            ThinkingMode::On,
            ThinkingMode::Effort(ReasoningEffort::XHigh),
        ] {
            assert_eq!(ThinkingMode::parse(mode.label()), Some(mode));
        }
        assert_eq!(ThinkingMode::parse("bogus"), None);
    }

    /// The support shape most models advertise: a full effort ladder that can
    /// be disabled.
    fn trio() -> ReasoningSupport {
        ReasoningSupport {
            efforts: vec![
                ReasoningEffort::Low,
                ReasoningEffort::Medium,
                ReasoningEffort::High,
            ],
            can_disable: true,
            default_effort: None,
        }
    }

    #[test]
    fn modes_cycle_off_then_the_effort_ladder() {
        let modes = trio().modes();
        assert_eq!(
            modes,
            vec![
                ThinkingMode::Off,
                ThinkingMode::Effort(ReasoningEffort::Low),
                ThinkingMode::Effort(ReasoningEffort::Medium),
                ThinkingMode::Effort(ReasoningEffort::High),
            ]
        );
    }

    #[test]
    fn a_mandatory_reasoner_has_no_off_mode() {
        // OpenRouter's kimi-k3 shape: mandatory, only "max" accepted.
        let support = ReasoningSupport {
            efforts: vec![ReasoningEffort::Max],
            can_disable: false,
            default_effort: None,
        };
        assert_eq!(
            support.modes(),
            vec![ThinkingMode::Effort(ReasoningEffort::Max)]
        );
    }

    #[test]
    fn an_effortless_reasoner_toggles_on_off() {
        // Venice's supportsReasoning-without-supportsReasoningEffort shape
        // (e.g. Claude through the Agent Zero proxy): no effort parameter, so
        // the cycle is just off ↔ on (the model's own default thinking).
        let support = ReasoningSupport {
            efforts: vec![],
            can_disable: true,
            default_effort: None,
        };
        assert_eq!(support.modes(), vec![ThinkingMode::Off, ThinkingMode::On]);
    }

    #[test]
    fn default_mode_prefers_low() {
        assert_eq!(
            trio().default_mode(),
            ThinkingMode::Effort(ReasoningEffort::Low)
        );
    }

    #[test]
    fn default_mode_falls_back_to_the_models_default_effort() {
        // OpenRouter's deepseek-v4-flash shape: only xhigh/high, default high.
        let support = ReasoningSupport {
            efforts: vec![ReasoningEffort::High, ReasoningEffort::XHigh],
            can_disable: true,
            default_effort: Some(ReasoningEffort::High),
        };
        assert_eq!(
            support.default_mode(),
            ThinkingMode::Effort(ReasoningEffort::High)
        );
    }

    #[test]
    fn default_mode_without_low_or_a_default_takes_the_lowest() {
        let support = ReasoningSupport {
            efforts: vec![
                ReasoningEffort::Medium,
                ReasoningEffort::High,
                ReasoningEffort::XHigh,
                ReasoningEffort::Max,
            ],
            can_disable: true,
            default_effort: None,
        };
        assert_eq!(
            support.default_mode(),
            ThinkingMode::Effort(ReasoningEffort::Medium)
        );
    }

    #[test]
    fn default_mode_of_an_effortless_reasoner_is_on() {
        let support = ReasoningSupport {
            efforts: vec![],
            can_disable: true,
            default_effort: None,
        };
        assert_eq!(support.default_mode(), ThinkingMode::On);
    }

    #[test]
    fn a_stale_default_effort_outside_the_ladder_is_ignored() {
        // The record's default_effort must actually be offered; otherwise the
        // low-then-lowest fallbacks apply.
        let support = ReasoningSupport {
            efforts: vec![ReasoningEffort::Medium, ReasoningEffort::High],
            can_disable: true,
            default_effort: Some(ReasoningEffort::Max),
        };
        assert_eq!(
            support.default_mode(),
            ThinkingMode::Effort(ReasoningEffort::Medium)
        );
    }

    #[test]
    fn next_mode_cycles_and_wraps() {
        let support = trio();
        let low = ThinkingMode::Effort(ReasoningEffort::Low);
        let medium = ThinkingMode::Effort(ReasoningEffort::Medium);
        let high = ThinkingMode::Effort(ReasoningEffort::High);
        assert_eq!(support.next_mode(ThinkingMode::Off), low);
        assert_eq!(support.next_mode(low), medium);
        assert_eq!(support.next_mode(medium), high);
        assert_eq!(support.next_mode(high), ThinkingMode::Off, "wraps to Off");
    }

    #[test]
    fn next_mode_from_an_unknown_current_lands_on_the_default() {
        // A stale persisted mode the model no longer offers must not wedge the
        // cycle — step to the default rather than panicking or sticking.
        let support = trio();
        assert_eq!(
            support.next_mode(ThinkingMode::Effort(ReasoningEffort::Max)),
            support.default_mode()
        );
    }

    #[test]
    fn single_mode_support_cycles_in_place() {
        let support = ReasoningSupport {
            efforts: vec![ReasoningEffort::Max],
            can_disable: false,
            default_effort: None,
        };
        let max = ThinkingMode::Effort(ReasoningEffort::Max);
        assert_eq!(support.next_mode(max), max);
    }

    #[test]
    fn copilot_spells_an_effort_as_a_top_level_string() {
        // Copilot's chat-completions endpoint takes `reasoning_effort`, not
        // the `reasoning` object — and the object, being an unknown field
        // there, risks a 400 that blames the model.
        assert_eq!(
            effort_label(ThinkingMode::Effort(ReasoningEffort::High)),
            Some("high")
        );
        assert_eq!(
            effort_label(ThinkingMode::Effort(ReasoningEffort::Minimal)),
            Some("minimal")
        );
        // On = the model's own default, Off = omit it: reasoning is opt-in.
        assert_eq!(effort_label(ThinkingMode::On), None);
        assert_eq!(effort_label(ThinkingMode::Off), None);
    }

    #[test]
    fn reasoning_body_maps_the_modes() {
        use serde_json::json;
        assert_eq!(
            reasoning_body(ThinkingMode::Effort(ReasoningEffort::Medium)),
            Some(json!({"effort": "medium"}))
        );
        assert_eq!(
            reasoning_body(ThinkingMode::Off),
            Some(json!({"enabled": false}))
        );
        // On = the model's own default — no reasoning key at all.
        assert_eq!(reasoning_body(ThinkingMode::On), None);
    }

    #[test]
    fn a_reasoning_effort_server_hears_off_as_none() {
        // OpenAI's own top-level string, for a server that reads it rather
        // than the `reasoning` object (`reasoning_param`,
        // docs/providers/user-providers.md). Unlike Copilot's opt-in, Off has a word
        // here, `none`, and omitting the field would leave a reasoning model
        // at its default instead of turning it off.
        assert_eq!(
            reasoning_effort_value(ThinkingMode::Effort(ReasoningEffort::XHigh)),
            Some("xhigh")
        );
        assert_eq!(reasoning_effort_value(ThinkingMode::Off), Some("none"));
        assert_eq!(reasoning_effort_value(ThinkingMode::On), None);
    }
}
