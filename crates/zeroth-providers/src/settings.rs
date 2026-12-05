//! The saved `/model` choice, kept **per working directory** so every project
//! runs the model picked inside it, with the most recent choice anywhere
//! seeding a directory launched in for the first time
//! (`docs/state/per-directory-state.md`). The boundary (`tui::config`) does the
//! file I/O; parsing and serialization live here, pure and unit-tested, like
//! the `.env` keystore's.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::reasoning::{ReasoningEffort, ReasoningSupport, ThinkingMode};
use super::service_tier::{ServiceTier, SpeedState};

/// `~/.zeroth/config.json`.
///
/// The top-level fields are the **latest** selection made anywhere: the seed a
/// fresh directory starts from ([`Settings::adopt`]), and also precisely the
/// pre-directory file, so an older `config.json` keeps loading and applies to
/// every directory until one of them chooses for itself. The per-directory
/// choices live in [`projects`](Self::projects). All fields are optional, so a
/// partial, older or newer file still loads; unknown keys are ignored.
///
/// ```json
/// {
///   "provider": "openrouter",
///   "model": "openai/gpt-4o-mini",
///   "projects": {
///     "/home/user/project": { "provider": "a0_venice", "model": "llama-3.3-70b" }
///   }
/// }
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    /// Provider id of the latest choice anywhere.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// Model id of the latest choice anywhere.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// What the saved model's reasoning offers, and the chosen mode, when it
    /// thinks — restored at startup so the Ctrl+T cycle needs no refetch
    /// (`docs/providers/reasoning.md`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<ThinkingSettings>,
    /// Image-input support, when the model's record said either way; absent
    /// means unknown and the startup probe finds out (`docs/tools/tools.md`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vision: Option<bool>,
    /// Context window in tokens — the footer gauge and the auto-compact
    /// trigger work from it without a re-probe (`docs/architecture/compact.md`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<u64>,
    /// Speed tiers and the `/fast` choice (`docs/providers/fast-mode.md`).
    /// Absent is unknown; the empty blob marks a model known to list none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<SpeedSettings>,
    /// One entry per working directory, keyed by its absolute path. Omitted
    /// while empty, so a file with no entries keeps the pre-directory shape
    /// (`docs/state/per-directory-state.md`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub projects: BTreeMap<String, ModelSelection>,
}

/// One saved choice: the provider/model pair plus whatever is known about the
/// model. Each capability field stays `None` until the picker or the startup
/// probe learns it. Used both for a [`Settings::projects`] entry and for the
/// top-level "latest" selection ([`Settings::last`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelSelection {
    pub provider: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<ThinkingSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vision: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<SpeedSettings>,
}

impl ModelSelection {
    #[must_use]
    pub fn new(provider: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            provider: provider.into(),
            model: model.into(),
            thinking: None,
            vision: None,
            context: None,
            speed: None,
        }
    }

    /// Attach the model's reasoning state (`None` = unknown,
    /// [`ThinkingSettings::unsupported`] = known to have none).
    #[must_use]
    pub fn with_thinking(mut self, thinking: Option<ThinkingSettings>) -> Self {
        self.thinking = thinking;
        self
    }

    #[must_use]
    pub fn with_vision(mut self, vision: Option<bool>) -> Self {
        self.vision = vision;
        self
    }

    #[must_use]
    pub fn with_context(mut self, context: Option<u64>) -> Self {
        self.context = context;
        self
    }

    /// Attach the speed blob (`None` = unknown,
    /// [`SpeedSettings::from_state`]`(None)` = known to list no tier).
    #[must_use]
    pub fn with_speed(mut self, speed: Option<SpeedSettings>) -> Self {
        self.speed = speed;
        self
    }

    /// The identity of the model, ignoring what is known about it.
    #[must_use]
    pub fn pair(&self) -> (&str, &str) {
        (&self.provider, &self.model)
    }
}

/// Persisted reasoning state. Labels are stored as plain strings so a stale or
/// hand-edited file still loads: unparseable entries are skipped. See
/// [`ThinkingSettings::to_state`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThinkingSettings {
    /// Version of the capability policy that wrote the ladder; an older
    /// record may hold guessed effort levels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    capability_policy: Option<u8>,
    /// `Some(false)` marks "this model does not think", so startup skips the
    /// support probe. Absent or `Some(true)` describes a real reasoning state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supported: Option<bool>,
    /// The chosen [`ThinkingMode`] label: `off`, `on`, or an effort name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    /// Accepted effort labels; empty means an on/off-only reasoner.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub efforts: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub can_disable: Option<bool>,
    /// The provider-reported default effort, when it names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_effort: Option<String>,
}

/// The capability-policy version whose ladders are taken as verified.
const VERIFIED_LADDER_POLICY: u8 = 1;

impl ThinkingSettings {
    /// Was the cached ladder produced by the no-guesses resolver?
    #[must_use]
    pub fn has_verified_modes(&self) -> bool {
        self.capability_policy == Some(VERIFIED_LADDER_POLICY)
    }

    /// The blob for a live reasoning state with a chosen mode.
    #[must_use]
    pub fn from_state(support: &ReasoningSupport, mode: ThinkingMode) -> Self {
        Self::from_selection(support, Some(mode))
    }

    /// Record the whole ladder, mode chosen or not.
    #[must_use]
    pub fn from_selection(support: &ReasoningSupport, mode: Option<ThinkingMode>) -> Self {
        let labels =
            |efforts: &[ReasoningEffort]| efforts.iter().map(|e| e.as_str().to_string()).collect();
        Self {
            capability_policy: Some(VERIFIED_LADDER_POLICY),
            supported: Some(true),
            mode: mode
                .filter(|&chosen| support.supports(chosen))
                .map(|chosen| chosen.label().to_string()),
            efforts: Some(labels(&support.efforts)),
            can_disable: Some(support.can_disable),
            default_effort: support.default_effort.map(|e| e.as_str().to_string()),
        }
    }

    /// The marker for a model known to have no reasoning at all.
    #[must_use]
    pub fn unsupported() -> Self {
        Self {
            capability_policy: Some(VERIFIED_LADDER_POLICY),
            supported: Some(false),
            ..Self::default()
        }
    }

    /// What seeds `App::set_thinking`: `None` for the unsupported marker,
    /// otherwise the restored state with a definite mode.
    #[must_use]
    pub fn to_seed(&self) -> Option<(ReasoningSupport, ThinkingMode)> {
        let (support, chosen) = self.to_selection()?;
        let mode = chosen.unwrap_or_else(|| support.default_mode());
        Some((support, mode))
    }

    /// The restored ladder and mode, without inventing a mode for a stale one:
    /// a saved mode the ladder no longer supports comes back `None`.
    #[must_use]
    pub fn to_selection(&self) -> Option<(ReasoningSupport, Option<ThinkingMode>)> {
        if self.supported == Some(false) {
            return None;
        }
        let support = self.ladder();
        let chosen = self
            .mode
            .as_deref()
            .and_then(ThinkingMode::parse)
            .filter(|&mode| support.supports(mode));
        Some((support, chosen))
    }

    /// The live state: unknown effort labels are dropped, and a mode that
    /// does not parse or is no longer offered falls back to the default — a
    /// stale file degrades rather than wedging startup.
    #[must_use]
    pub fn to_state(&self) -> (ReasoningSupport, ThinkingMode) {
        let support = self.ladder();
        let chosen = self
            .mode
            .as_deref()
            .and_then(ThinkingMode::parse)
            .filter(|mode| support.modes().contains(mode))
            .unwrap_or_else(|| support.default_mode());
        (support, chosen)
    }

    /// The support the stored labels describe; unparseable ones are skipped
    /// and an absent `can_disable` means yes.
    fn ladder(&self) -> ReasoningSupport {
        ReasoningSupport {
            efforts: self
                .efforts
                .as_deref()
                .unwrap_or_default()
                .iter()
                .filter_map(|label| ReasoningEffort::parse(label))
                .collect(),
            can_disable: self.can_disable.unwrap_or(true),
            default_effort: self
                .default_effort
                .as_deref()
                .and_then(ReasoningEffort::parse),
        }
    }
}

/// Persisted speed state (`docs/providers/fast-mode.md`): the tiers the
/// model's record listed, and the chosen one's wire id. The **empty** blob
/// (`{}`) is the "known to list none" marker, so startup skips the probe; an
/// absent blob is unknown and gets probed. A stale choice the list no longer
/// offers reads as standard ([`SpeedState::new`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpeedSettings {
    /// The tiers as the record listed them — the cycle follows this order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tiers: Vec<ServiceTier>,
    /// The chosen tier's wire id; absent means standard.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<String>,
}

impl SpeedSettings {
    /// The blob for a live state, or for `None` the no-tier marker.
    #[must_use]
    pub fn from_state(state: Option<&SpeedState>) -> Self {
        state.map_or_else(Self::default, |live| Self {
            tiers: live.tiers.clone(),
            tier: live.tier.clone(),
        })
    }

    /// What seeds `App::set_speed`: `None` for the marker, else the restored
    /// state (a stale tier falling back to standard).
    #[must_use]
    pub fn to_state(&self) -> Option<SpeedState> {
        SpeedState::new(self.tiers.clone(), self.tier.clone())
    }

    /// The blob a persist should write, following the **three-state** rule.
    /// `known` says whether the tiers were ever learned first-hand (saved blob,
    /// `/model` switch, probe answer). Until they were, nothing is written:
    /// the empty blob means "known to list none", and writing it for merely
    /// *unknown* tiers would stop every later probe and silently kill `/fast`
    /// for that model in that directory.
    #[must_use]
    pub fn recorded(known: bool, state: Option<&SpeedState>) -> Option<Self> {
        known.then(|| Self::from_state(state))
    }
}

/// Is `dir` something a selection can be keyed by? A key is a cwd from
/// `cwd.display()`; the empty string is a boundary that lost the path, and an
/// entry under it could never be read back.
fn names_a_directory(dir: &str) -> bool {
    !dir.is_empty()
}

impl Settings {
    /// Parse a `config.json` body best-effort: malformed or empty input gives
    /// the default settings, so a corrupt file never blocks startup.
    ///
    /// A `projects` entry under the empty string is dropped: it matches no
    /// directory and would otherwise accumulate forever. Dropping it here also
    /// heals an existing file on its next write ([`Self::to_json`] prunes it
    /// too).
    #[must_use]
    pub fn parse(text: &str) -> Self {
        let mut parsed: Self = serde_json::from_str(text).unwrap_or_default();
        parsed.projects.remove("");
        parsed
    }

    /// Pretty JSON for writing back. Serialization of plain strings cannot
    /// really fail; an impossible failure falls back to `{}`.
    ///
    /// The empty-string key is pruned here as well, so a hand-built value (or
    /// one loaded before [`Self::parse`] grew the rule) can never write it.
    #[must_use]
    pub fn to_json(&self) -> String {
        if !self.projects.contains_key("") {
            return serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".to_string());
        }
        let mut healed = self.clone();
        healed.projects.remove("");
        serde_json::to_string_pretty(&healed).unwrap_or_else(|_| "{}".to_string())
    }

    /// Settings whose latest choice is this pair, with no directory entries.
    #[must_use]
    pub fn for_selection(provider: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            provider: Some(provider.into()),
            model: Some(model.into()),
            ..Self::default()
        }
    }

    #[must_use]
    pub fn with_thinking(mut self, thinking: Option<ThinkingSettings>) -> Self {
        self.thinking = thinking;
        self
    }

    #[must_use]
    pub fn with_vision(mut self, vision: Option<bool>) -> Self {
        self.vision = vision;
        self
    }

    #[must_use]
    pub fn with_context(mut self, context: Option<u64>) -> Self {
        self.context = context;
        self
    }

    #[must_use]
    pub fn with_speed(mut self, speed: Option<SpeedSettings>) -> Self {
        self.speed = speed;
        self
    }

    // ---- per-directory selections (docs/state/per-directory-state.md) ----

    /// The latest choice anywhere, when both halves of the pair are present:
    /// half a pair is not a selection.
    #[must_use]
    pub fn last(&self) -> Option<ModelSelection> {
        Some(ModelSelection {
            provider: self.provider.clone()?,
            model: self.model.clone()?,
            thinking: self.thinking.clone(),
            vision: self.vision,
            context: self.context,
            speed: self.speed.clone(),
        })
    }

    /// Make `selection` the latest choice anywhere.
    fn set_last(&mut self, selection: &ModelSelection) {
        self.provider = Some(selection.provider.clone());
        self.model = Some(selection.model.clone());
        self.thinking = selection.thinking.clone();
        self.vision = selection.vision;
        self.context = selection.context;
        self.speed = selection.speed.clone();
    }

    /// The entry this directory holds, when it has one.
    #[must_use]
    pub fn project(&self, dir: &str) -> Option<&ModelSelection> {
        self.projects.get(dir)
    }

    /// What a session in `dir` runs: the directory's own entry, else the
    /// latest choice anywhere, else the dummy.
    #[must_use]
    pub fn selection_for(&self, dir: &str) -> Option<ModelSelection> {
        self.project(dir).cloned().or_else(|| self.last())
    }

    /// Pin the latest choice as `dir`'s own entry when it has none — what a
    /// directory launched in for the first time does, so a later `/model`
    /// switch elsewhere cannot move it. Returns whether anything changed (the
    /// boundary writes the file only then).
    pub fn adopt(&mut self, dir: &str) -> bool {
        if !names_a_directory(dir) || self.projects.contains_key(dir) {
            return false;
        }
        let Some(latest) = self.last() else {
            return false;
        };
        self.projects.insert(dir.to_string(), latest);
        true
    }

    /// Record a `/model` choice made in `dir`: it becomes both the directory's
    /// entry and the latest choice anywhere (the seed for the next new
    /// directory). Other directories are untouched — callers re-read the file
    /// first, so two sessions cannot clobber each other.
    ///
    /// An empty `dir` is refused: the choice still moves the latest selection,
    /// but no unreadable entry is written.
    pub fn record(&mut self, dir: &str, selection: &ModelSelection) {
        if names_a_directory(dir) {
            self.projects.insert(dir.to_string(), selection.clone());
        }
        self.set_last(selection);
    }

    /// Attach what Ctrl+T or the startup probe learned about the model `dir`
    /// already records — reasoning, vision, window — **without** changing
    /// which model that is. The entry is replaced only when it names the same
    /// pair, and the latest selection follows only when it is that same pair
    /// too. Returns whether the entry was updated.
    pub fn record_capabilities(&mut self, dir: &str, selection: &ModelSelection) -> bool {
        let Some(entry) = self.projects.get_mut(dir) else {
            return false;
        };
        if entry.pair() != selection.pair() {
            return false;
        }
        *entry = selection.clone();
        let same_pair = self
            .last()
            .is_some_and(|latest| latest.pair() == selection.pair());
        if same_pair {
            self.set_last(selection);
        }
        true
    }
}

/// Does an environment pin outrank a saved selection? This is the startup
/// precedence (`docs/providers/llm.md`) asked again when a resume restores a
/// conversation's own model (`docs/state/session-model.md`): `ZEROTH_MODEL`
/// pins the model whatever the record says, and `ZEROTH_PROVIDER` pins the
/// provider, under which only a pair saved with that provider still applies.
/// Both arguments arrive already filtered of empties.
#[must_use]
pub fn env_outranks(
    env_provider: Option<&str>,
    env_model: Option<&str>,
    selection: &ModelSelection,
) -> bool {
    if env_model.is_some() {
        return true;
    }
    match env_provider {
        Some(pinned) => pinned != selection.provider,
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sel(provider: &str, model: &str) -> ModelSelection {
        ModelSelection::new(provider, model)
    }

    fn ladder() -> ReasoningSupport {
        ReasoningSupport {
            efforts: vec![
                ReasoningEffort::Low,
                ReasoningEffort::Medium,
                ReasoningEffort::High,
            ],
            can_disable: true,
            default_effort: Some(ReasoningEffort::Medium),
        }
    }

    fn reload(settings: &Settings) -> Settings {
        Settings::parse(&settings.to_json())
    }

    #[test]
    fn a_flat_file_reads_back_as_a_pair() {
        let parsed =
            Settings::parse(r#"{"provider":"openrouter","model":"anthropic/claude-3.5-haiku"}"#);
        assert_eq!(parsed.provider.as_deref(), Some("openrouter"));
        assert_eq!(parsed.model.as_deref(), Some("anthropic/claude-3.5-haiku"));
    }

    #[test]
    fn an_empty_or_broken_file_is_all_unset() {
        for body in ["", "not json at all", "{}", "[1,2,3]"] {
            assert_eq!(Settings::parse(body), Settings::default(), "{body:?}");
        }
    }

    #[test]
    fn an_unknown_key_and_a_missing_halves_are_tolerated() {
        let parsed = Settings::parse(r#"{"model":"gpt-4o-mini","theme":"dark"}"#);
        assert_eq!(parsed.provider, None);
        assert_eq!(parsed.model.as_deref(), Some("gpt-4o-mini"));
    }

    #[test]
    fn settings_survive_a_write_and_read() {
        let saved = Settings::for_selection("openrouter", "vendor/model-1");
        assert_eq!(reload(&saved), saved);
    }

    #[test]
    fn the_context_window_is_saved_only_when_known() {
        let saved = Settings::for_selection("p", "m").with_context(Some(128_000));
        assert_eq!(reload(&saved).context, Some(128_000));
        // An old-shape file stays old-shape.
        assert!(
            !Settings::for_selection("p", "m")
                .to_json()
                .contains("context")
        );
    }

    #[test]
    fn a_guessed_ladder_is_not_trusted_but_a_fresh_one_is() {
        let legacy: ThinkingSettings = serde_json::from_str(
            r#"{"supported":true,"efforts":["low","high","max"],"mode":"max"}"#,
        )
        .unwrap();
        assert!(!legacy.has_verified_modes());

        let fresh = ThinkingSettings::from_selection(
            &ladder(),
            Some(ThinkingMode::Effort(ReasoningEffort::Max)),
        );
        assert!(fresh.has_verified_modes());
        // `max` is not on the ladder, so no mode is claimed.
        assert_eq!(fresh.to_selection().unwrap().1, None);
    }

    #[test]
    fn the_reasoning_state_survives_json() {
        let saved = Settings::for_selection("openrouter", "vendor/model-1").with_thinking(Some(
            ThinkingSettings::from_state(&ladder(), ThinkingMode::Effort(ReasoningEffort::High)),
        ));
        let restored = reload(&saved);
        assert_eq!(restored, saved);
        let (support, mode) = restored.thinking.unwrap().to_state();
        assert_eq!(support, ladder());
        assert_eq!(mode, ThinkingMode::Effort(ReasoningEffort::High));
    }

    #[test]
    fn a_reasoner_with_no_efforts_is_a_real_state_not_an_absence() {
        let support = ReasoningSupport {
            efforts: vec![],
            can_disable: true,
            default_effort: None,
        };
        let (restored, mode) = ThinkingSettings::from_state(&support, ThinkingMode::On).to_state();
        assert_eq!(restored, support);
        assert_eq!(mode, ThinkingMode::On);
    }

    #[test]
    fn a_file_from_before_reasoning_was_saved_reads_as_unknown() {
        let parsed = Settings::parse(r#"{"provider":"openrouter","model":"m"}"#);
        assert_eq!(parsed.thinking, None);
        assert!(
            !Settings::for_selection("p", "m")
                .to_json()
                .contains("thinking")
        );
    }

    #[test]
    fn a_known_non_reasoner_is_a_marker_that_keeps_startup_from_probing() {
        let marker = ThinkingSettings::unsupported();
        assert_eq!(marker.to_seed(), None);
        let saved = Settings::for_selection("p", "m").with_thinking(Some(marker));
        assert_eq!(reload(&saved).thinking.unwrap().to_seed(), None);

        let live = ThinkingSettings::from_state(&ladder(), ThinkingMode::Off);
        assert_eq!(live.to_seed(), Some((ladder(), ThinkingMode::Off)));
    }

    #[test]
    fn a_stale_blob_degrades_instead_of_wedging_startup() {
        let parsed = Settings::parse(
            r#"{"thinking":{"mode":"turbo","efforts":["low","warp","high"],"can_disable":false}}"#,
        );
        let (support, mode) = parsed.thinking.unwrap().to_state();
        assert_eq!(
            support.efforts,
            vec![ReasoningEffort::Low, ReasoningEffort::High]
        );
        assert!(!support.can_disable);
        assert_eq!(mode, support.default_mode());
    }

    #[test]
    fn vision_survives_json_and_an_old_file_leaves_it_unknown() {
        let saved =
            Settings::for_selection("openrouter", "openai/gpt-oss-120b").with_vision(Some(false));
        assert_eq!(reload(&saved).vision, Some(false));
        assert_eq!(
            reload(&Settings::for_selection("p", "m").with_vision(Some(true))).vision,
            Some(true)
        );
        assert_eq!(
            Settings::parse(r#"{"provider":"p","model":"m"}"#).vision,
            None
        );
        assert!(
            !Settings::for_selection("p", "m")
                .to_json()
                .contains("vision")
        );
    }

    #[test]
    fn unset_fields_stay_off_the_wire() {
        let json = Settings::default().to_json();
        assert!(!json.contains("provider"), "{json}");
        assert!(!json.contains("model"), "{json}");
    }

    // ---- per-directory selections ----

    #[test]
    fn a_directory_with_its_own_entry_beats_the_latest_choice() {
        let mut settings = Settings::for_selection("p", "last");
        settings.record("/a", &sel("p", "own"));
        assert_eq!(settings.selection_for("/a"), Some(sel("p", "own")));
        // Recording also moves the latest choice, so /b seeds from it.
        assert_eq!(settings.selection_for("/b"), Some(sel("p", "own")));
        assert!(settings.project("/b").is_none());
        assert_eq!(Settings::default().selection_for("/a"), None);
    }

    #[test]
    fn a_fresh_directory_pins_the_latest_choice_exactly_once() {
        let mut settings = Settings::for_selection("p", "last").with_vision(Some(true));
        assert!(settings.adopt("/b"));
        assert_eq!(
            settings.project("/b"),
            Some(&sel("p", "last").with_vision(Some(true)))
        );
        assert!(!settings.adopt("/b"), "already pinned");
        // A switch elsewhere leaves /b alone; a new directory still seeds.
        settings.record("/a", &sel("p", "newer"));
        assert_eq!(
            settings.selection_for("/b"),
            Some(sel("p", "last").with_vision(Some(true)))
        );
        assert_eq!(settings.selection_for("/c"), Some(sel("p", "newer")));
    }

    #[test]
    fn there_is_nothing_to_pin_without_a_complete_choice() {
        let mut empty = Settings::default();
        assert!(!empty.adopt("/a"));
        assert!(empty.projects.is_empty());

        let mut half = Settings::parse(r#"{"model":"m"}"#);
        assert!(!half.adopt("/a"));
        assert_eq!(half.last(), None);
    }

    #[test]
    fn recording_replaces_only_that_directory_and_moves_the_seed() {
        let mut settings = Settings::for_selection("p", "last");
        settings.record("/a", &sel("p", "x"));
        settings.record("/z", &sel("q", "other"));
        settings.record("/a", &sel("p", "y").with_context(Some(8_000)));
        assert_eq!(
            settings.project("/a"),
            Some(&sel("p", "y").with_context(Some(8_000)))
        );
        assert_eq!(settings.project("/z"), Some(&sel("q", "other")));
        assert_eq!(
            settings.last(),
            Some(sel("p", "y").with_context(Some(8_000)))
        );
    }

    #[test]
    fn learned_capabilities_attach_to_the_same_pair_only() {
        let learned = sel("p", "m").with_thinking(Some(ThinkingSettings::unsupported()));
        let mut settings = Settings::for_selection("p", "m");
        settings.record("/a", &sel("p", "m"));
        assert!(settings.record_capabilities("/a", &learned));
        assert_eq!(settings.project("/a"), Some(&learned));
        assert_eq!(settings.last(), Some(learned.clone()));

        // The seed now names another model and must not follow.
        settings.record("/b", &sel("p", "other"));
        let refreshed = sel("p", "m").with_vision(Some(false));
        assert!(settings.record_capabilities("/a", &refreshed));
        assert_eq!(settings.project("/a"), Some(&refreshed));
        assert_eq!(settings.last(), Some(sel("p", "other")));

        // A directory holding a different pair, or no entry, refuses.
        assert!(!settings.record_capabilities("/b", &refreshed));
        assert_eq!(settings.project("/b"), Some(&sel("p", "other")));
        assert!(!settings.record_capabilities("/nowhere", &refreshed));
        assert!(settings.project("/nowhere").is_none());
    }

    #[test]
    fn a_lost_working_directory_is_never_stored() {
        // An entry under "" can never be read back and would grow forever,
        // so every writer refuses it and a stale one is healed on write.
        let mut settings = Settings::for_selection("p", "last");
        assert!(!settings.adopt(""));
        assert!(settings.projects.is_empty(), "{}", settings.to_json());

        settings.record("", &sel("p", "x"));
        assert!(settings.projects.is_empty());
        assert_eq!(
            settings.last(),
            Some(sel("p", "x")),
            "the choice still seeds the next directory"
        );

        settings.record("/a", &sel("p", "m"));
        assert!(!settings.record_capabilities("", &sel("p", "m").with_vision(Some(true))));
        assert_eq!(settings.project("/a"), Some(&sel("p", "m")));

        let mut stale = Settings::parse(r#"{"projects":{"":{"provider":"p","model":"m"}}}"#);
        assert_eq!(stale.project(""), None);
        stale.record("/a", &sel("p", "m"));
        assert!(
            !stale.to_json().contains("\"\""),
            "the empty key is pruned: {}",
            stale.to_json()
        );
    }

    #[test]
    fn an_old_flat_file_applies_everywhere_until_a_directory_chooses() {
        let parsed = Settings::parse(r#"{"provider":"p","model":"m","vision":true}"#);
        assert_eq!(parsed.last(), Some(sel("p", "m").with_vision(Some(true))));
        assert!(parsed.projects.is_empty());
        assert!(
            !parsed.to_json().contains("projects"),
            "{}",
            parsed.to_json()
        );
    }

    #[test]
    fn directory_entries_survive_json_whole() {
        let mut settings = Settings::for_selection("p", "last");
        settings.record(
            "/home/u/a",
            &sel("p", "m")
                .with_thinking(Some(ThinkingSettings::from_state(
                    &ladder(),
                    ThinkingMode::Effort(ReasoningEffort::Low),
                )))
                .with_vision(Some(false))
                .with_context(Some(32_000)),
        );
        let json = settings.to_json();
        assert!(json.contains("\"projects\""), "{json}");
        assert!(json.contains("/home/u/a"), "{json}");
        assert_eq!(Settings::parse(&json), settings);
    }

    // ---- the speed blob ----

    fn fast() -> ServiceTier {
        ServiceTier::new("priority", "Fast", "1.5x speed, increased usage")
    }

    #[test]
    fn the_speed_state_survives_json_and_an_old_file_is_unknown() {
        let blob = SpeedSettings {
            tiers: vec![fast()],
            tier: Some("priority".to_string()),
        };
        let saved = Settings::for_selection("openai", "gpt-5.5").with_speed(Some(blob.clone()));
        let restored = reload(&saved);
        assert_eq!(restored, saved);
        assert_eq!(restored.speed, Some(blob));
        assert_eq!(
            Settings::parse(r#"{"provider":"p","model":"m"}"#).speed,
            None
        );
        assert!(
            !Settings::for_selection("p", "m")
                .to_json()
                .contains("speed")
        );
    }

    #[test]
    fn a_model_with_no_tiers_is_a_marker_that_seeds_nothing() {
        let marker = SpeedSettings::from_state(None);
        assert_eq!(marker, SpeedSettings::default());
        assert_eq!(marker.to_state(), None);

        let saved = Settings::for_selection("p", "m").with_speed(Some(marker));
        assert!(
            saved.to_json().contains("\"speed\": {}"),
            "{}",
            saved.to_json()
        );
        assert_eq!(
            Settings::parse(&saved.to_json()).speed,
            Some(SpeedSettings::default())
        );

        let live = SpeedState::new(vec![fast()], Some("priority".to_string())).unwrap();
        let blob = SpeedSettings::from_state(Some(&live));
        assert_eq!(blob.to_state(), Some(live));

        let stale = SpeedSettings {
            tiers: vec![fast()],
            tier: Some("ultrafast".to_string()),
        };
        assert_eq!(stale.to_state().unwrap().tier, None);
    }

    #[test]
    fn a_directory_entry_keeps_its_speed_blob_and_the_seed_learns_it() {
        let blob = SpeedSettings::from_state(None);
        let mut settings = Settings::for_selection("p", "m");
        settings.record("/a", &sel("p", "m").with_speed(Some(blob.clone())));
        assert_eq!(settings.project("/a").unwrap().speed, Some(blob.clone()));
        assert_eq!(settings.last().unwrap().speed, Some(blob));
        assert_eq!(Settings::parse(&settings.to_json()), settings);
    }

    #[test]
    fn unknown_tiers_write_no_blob_at_all_and_none_known_writes_the_marker() {
        // The trap is the middle state: before the probe answers the tiers are
        // unknown, and an empty blob would stop the probe forever.
        assert_eq!(SpeedSettings::recorded(false, None), None);
        assert_eq!(
            SpeedSettings::recorded(true, None),
            Some(SpeedSettings::default())
        );

        let live = SpeedState::new(vec![fast()], Some("priority".to_string())).unwrap();
        assert_eq!(
            SpeedSettings::recorded(true, Some(&live)),
            Some(SpeedSettings::from_state(Some(&live)))
        );
        assert_eq!(
            SpeedSettings::recorded(false, Some(&live)),
            None,
            "a state before its tiers are known still waits"
        );
    }

    // ---- the environment pin ----

    #[test]
    fn an_environment_pin_beats_the_saved_choice() {
        let saved = sel("openrouter", "vendor/model-1");
        assert!(!env_outranks(None, None, &saved));
        assert!(env_outranks(None, Some("vendor/other"), &saved));
        assert!(env_outranks(Some("venice"), None, &saved));
        assert!(
            !env_outranks(Some("openrouter"), None, &saved),
            "the saved provider, pinned: its model still applies"
        );
        assert!(env_outranks(
            Some("openrouter"),
            Some("vendor/other"),
            &saved
        ));
    }
}
