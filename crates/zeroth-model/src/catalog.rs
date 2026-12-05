//! The model catalog's shared vocabulary: the rows a `/v1/models` listing
//! becomes, and the reasoning/speed choices a model record offers.
//!
//! These are **types and pure decisions**, not provider policy: `app` and `ui`
//! read them (the `/model` picker, the footer's thinking/speed labels) and the
//! provider gateway parses records into them. They live here so a frontend
//! never has to depend on the gateway to name a model row — see
//! `docs/architecture/workspace-crates.md`.

use serde::{Deserialize, Serialize};

/// One reasoning-effort level — the canonical ladder both OpenRouter's
/// `reasoning.effort` and Venice's accept (`"minimal"` … `"max"`). A model
/// offers a subset ([`ReasoningSupport::efforts`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReasoningEffort {
    Minimal,
    Low,
    Medium,
    High,
    XHigh,
    Max,
    /// Above `max` — the top rung the ChatGPT backend's newest models offer
    /// (`docs/providers/chatgpt.md`). No other provider names it, so it only ever
    /// appears on a model whose own record listed it.
    Ultra,
}

impl ReasoningEffort {
    /// Every level, lowest to highest — the cycle order and the sort key for a
    /// provider's unordered `supported_efforts` list.
    pub const LADDER: &'static [Self] = &[
        Self::Minimal,
        Self::Low,
        Self::Medium,
        Self::High,
        Self::XHigh,
        Self::Max,
        Self::Ultra,
    ];

    /// The wire label (`reasoning.effort`'s value) — also what the footer and
    /// toast show.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::XHigh => "xhigh",
            Self::Max => "max",
            Self::Ultra => "ultra",
        }
    }

    /// Parse a wire/persisted label (case-insensitive). `None` for anything
    /// off the ladder (including `"none"` — that's [`ThinkingMode::Off`], not
    /// an effort).
    #[must_use]
    pub fn parse(label: &str) -> Option<Self> {
        let label = label.trim().to_ascii_lowercase();
        Self::LADDER.iter().copied().find(|e| e.as_str() == label)
    }
}

/// The active thinking mode of a reasoning-capable model — what Ctrl+T
/// cycles and the footer shows beside the model name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThinkingMode {
    /// Reasoning disabled (`reasoning: {"enabled": false}`, plus Venice's
    /// `venice_parameters.disable_thinking` — the toggle Venice honours).
    Off,
    /// Reasoning at the model's own default — no parameter sent. Only offered
    /// by models that reason but take no effort level (Venice's
    /// `supportsReasoning` without `supportsReasoningEffort`).
    On,
    /// Reasoning at an explicit effort (`reasoning: {"effort": …}`).
    Effort(ReasoningEffort),
}

impl ThinkingMode {
    /// The display/persistence label: `off`, `on`, or the effort's name.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::On => "on",
            Self::Effort(effort) => effort.as_str(),
        }
    }

    /// Parse a persisted label back into a mode.
    #[must_use]
    pub fn parse(label: &str) -> Option<Self> {
        match label.trim().to_ascii_lowercase().as_str() {
            "off" => Some(Self::Off),
            "on" => Some(Self::On),
            other => ReasoningEffort::parse(other).map(Self::Effort),
        }
    }
}

/// What a model's `/v1/models` record said about its reasoning: which effort
/// levels it accepts (empty = it reasons but takes no effort parameter) and
/// whether reasoning can be turned off at all (OpenRouter marks some models
/// `mandatory`). Parsed by the caller for each provider shape; absent
/// entirely (`Option::None` on the entry) for a model with no reasoning.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ReasoningSupport {
    /// The accepted effort levels, canonically ordered (a subset of
    /// [`ReasoningEffort::LADDER`]). Empty for an on/off-only reasoner.
    pub efforts: Vec<ReasoningEffort>,
    /// Whether [`ThinkingMode::Off`] is available (false for a `mandatory`
    /// reasoner).
    pub can_disable: bool,
    /// The provider-reported default effort, when named (OpenRouter's
    /// `default_effort`) — the fallback when `medium` isn't offered.
    pub default_effort: Option<ReasoningEffort>,
}

impl ReasoningSupport {
    /// Whether this model explicitly supports selecting this mode.
    #[must_use]
    pub fn supports(&self, mode: ThinkingMode) -> bool {
        match mode {
            ThinkingMode::Off => self.can_disable,
            ThinkingMode::On => self.efforts.is_empty(),
            ThinkingMode::Effort(effort) => self.efforts.contains(&effort),
        }
    }

    /// Every mode Ctrl+T cycles through, in order: `Off` (when the model
    /// allows disabling) then the effort ladder — or plain `On` when the model
    /// takes no effort parameter.
    #[must_use]
    pub fn modes(&self) -> Vec<ThinkingMode> {
        let mut modes = Vec::new();
        if self.can_disable {
            modes.push(ThinkingMode::Off);
        }
        if self.efforts.is_empty() {
            modes.push(ThinkingMode::On);
        } else {
            modes.extend(self.efforts.iter().map(|&e| ThinkingMode::Effort(e)));
        }
        modes
    }

    /// The mode a freshly-selected model starts in: `low` when offered
    /// (fast default for routine tasks), else the provider's own
    /// `default_effort`, else the lowest offered effort — and `On` for an
    /// effort-less reasoner.
    #[must_use]
    pub fn default_mode(&self) -> ThinkingMode {
        if self.efforts.contains(&ReasoningEffort::Low) {
            return ThinkingMode::Effort(ReasoningEffort::Low);
        }
        if let Some(default) = self.default_effort
            && self.efforts.contains(&default)
        {
            return ThinkingMode::Effort(default);
        }
        match self.efforts.first() {
            Some(&lowest) => ThinkingMode::Effort(lowest),
            None => ThinkingMode::On,
        }
    }

    /// The mode after `current` in the cycle, wrapping at the end. A `current`
    /// the model doesn't offer (a stale persisted value) steps to the default.
    #[must_use]
    pub fn next_mode(&self, current: ThinkingMode) -> ThinkingMode {
        let modes = self.modes();
        match modes.iter().position(|&m| m == current) {
            Some(i) => modes[(i + 1) % modes.len()],
            None => self.default_mode(),
        }
    }
}

/// What the footer and the `Speed: …` toast say when no tier is selected —
/// the request carries no `service_tier` at all, so the backend routes it
/// as it routes every other request.
pub const STANDARD_LABEL: &str = "standard";

/// One speed tier a model's `/models` record lists — codex's
/// `ModelServiceTier`, verbatim: the **id** is the wire value the request
/// carries (`priority`), the **name** what a catalog shows (`Fast`), and the
/// **description** the backend's own one-line cost statement (`1.5x speed,
/// increased usage`), which the tier's palette row and its toast repeat so
/// the price of the speed is said where it is bought. Serializable because `config.json`
/// keeps the listed tiers beside the model selection, the way it keeps the
/// reasoning ladder (`docs/state/per-directory-state.md`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceTier {
    /// The wire value (`service_tier: "priority"`).
    pub id: String,
    /// The catalog's name for it (`Fast`); its lowercase is the [`label`].
    ///
    /// [`label`]: ServiceTier::label
    pub name: String,
    /// The backend's own description, empty when the record gave none.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
}

impl ServiceTier {
    /// The fast tier's wire id — codex's `ServiceTier::Fast.request_value()`.
    pub const FAST_ID: &'static str = "priority";
    /// The fast tier's catalog name.
    pub const FAST_NAME: &'static str = "Fast";

    #[must_use]
    pub fn new(
        id: impl Into<String>,
        name: impl Into<String>,
        description: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            description: description.into(),
        }
    }

    /// The fast tier as the **legacy** catalog marker names it — a record
    /// carrying `additional_speed_tiers: ["fast"]` and no `service_tiers`
    /// list (codex's `SPEED_TIER_FAST`, which its own parse still honours).
    /// No description: the marker carries none.
    #[must_use]
    pub fn fast() -> Self {
        Self::new(Self::FAST_ID, Self::FAST_NAME, "")
    }

    /// Is this codex's *fast mode* tier? Decided by either half — the wire
    /// id `priority` or a name of `fast` — since a catalog may spell one and
    /// not the other; `ultrafast` is a tier of its own.
    #[must_use]
    pub fn is_fast(&self) -> bool {
        self.id == Self::FAST_ID || self.name.eq_ignore_ascii_case("fast")
    }

    /// The word the footer and toast wear: the name lowercased (`fast`,
    /// `ultrafast`), falling back to the id when the record named nothing —
    /// never the bare id otherwise, since `priority` says nothing to a user
    /// who pressed `/fast`.
    #[must_use]
    pub fn label(&self) -> String {
        if self.name.is_empty() {
            self.id.to_ascii_lowercase()
        } else {
            self.name.to_ascii_lowercase()
        }
    }

    /// The slash command's name for this tier — codex's rule
    /// (`ServiceTierCommand::name = tier.name.to_lowercase()`, so `/fast`,
    /// `/ultrafast`): the [`label`] as **one palette token**. A bare
    /// `/token` ends at whitespace (`app::command_query`) and a catalog is
    /// free to name a tier `Super Fast` someday, so anything but letters,
    /// digits, `-` and `_` folds to `-`, runs collapse and the ends are
    /// trimmed (`super-fast`). Empty when nothing usable is left — the
    /// palette then lists no row for the tier rather than a `/` that
    /// matches everything.
    ///
    /// [`label`]: ServiceTier::label
    #[must_use]
    pub fn command_name(&self) -> String {
        let mut name = String::new();
        let mut separator_pending = false;
        for ch in self.label().chars() {
            if ch.is_alphanumeric() || ch == '_' {
                if separator_pending && !name.is_empty() {
                    name.push('-');
                }
                separator_pending = false;
                name.push(ch);
            } else {
                separator_pending = true;
            }
        }
        name
    }
}

/// The active model's speed state: the tiers its record listed and the one
/// selected (`None` = standard, no `service_tier` on the wire). Lives on
/// `App::speed`; each listed tier is a palette command that runs
/// [`SpeedState::toggle`] on it, the footer shows [`SpeedState::label`]
/// beside the model name, and the boundary threads [`SpeedState::tier`]
/// into each request (`docs/providers/fast-mode.md`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpeedState {
    /// The tiers the model offers, in the record's order — the palette's
    /// order.
    pub tiers: Vec<ServiceTier>,
    /// The selected tier's id, when one is; `None` is standard.
    pub tier: Option<String>,
}

impl SpeedState {
    /// The state for a model listing `tiers`, with `tier` selected when the
    /// list offers it — a saved choice the model no longer lists falls back
    /// to standard rather than riding a request that would be refused.
    /// `None` when the model lists no tier at all: there is nothing to
    /// select, the footer shows no speed, and the palette lists no tier
    /// command.
    #[must_use]
    pub fn new(tiers: Vec<ServiceTier>, tier: Option<String>) -> Option<Self> {
        if tiers.is_empty() {
            return None;
        }
        let tier = tier.filter(|id| tiers.iter().any(|t| t.id == *id));
        Some(Self { tiers, tier })
    }

    /// The selected tier, when one is.
    #[must_use]
    pub fn selected(&self) -> Option<&ServiceTier> {
        let id = self.tier.as_deref()?;
        self.tiers.iter().find(|t| t.id == id)
    }

    /// Whether the selection is the fast tier.
    #[must_use]
    pub fn is_fast(&self) -> bool {
        self.selected().is_some_and(ServiceTier::is_fast)
    }

    /// The footer/toast word for the selection: the tier's [`label`], or
    /// [`STANDARD_LABEL`] with none selected.
    ///
    /// [`label`]: ServiceTier::label
    #[must_use]
    pub fn label(&self) -> String {
        self.selected()
            .map_or_else(|| STANDARD_LABEL.to_string(), ServiceTier::label)
    }

    /// Run the tier `id`'s command — codex's `toggle_service_tier_from_ui`:
    /// **standard** when `id` is the selection, else `id`'s tier, so `/fast`
    /// on a fast session is the way back and `/ultrafast` on one switches
    /// straight over with no standard step between. An `id` the model does
    /// not list changes nothing and answers the selection as it stands (the
    /// palette only offers listed tiers, so that caller is stale). Returns
    /// the new selection for the loop to rebind, persist and toast.
    pub fn toggle(&mut self, id: &str) -> Option<ServiceTier> {
        let Some(tier) = self.tiers.iter().find(|t| t.id == id).cloned() else {
            return self.selected().cloned();
        };
        if self.tier.as_deref() == Some(id) {
            self.tier = None;
            None
        } else {
            self.tier = Some(tier.id.clone());
            Some(tier)
        }
    }
}

/// One selectable model row in the `/model` picker. Plain data (no HTTP), so the
/// pure `app`/`ui` picker code consumes it freely (like `session::SessionSummary`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelEntry {
    /// The model id sent to the API (e.g. `anthropic/claude-3.5-haiku`).
    pub id: String,
    /// The provider it came from (e.g. `openrouter`) — shown as a `[tag]`.
    pub provider: String,
    /// The friendly name (the response's `name` field, else the id) — shown in
    /// the picker's `Model Name:` line.
    pub display_name: String,
    /// The model's reasoning ("thinking") capability, when the record
    /// advertises one — drives the Ctrl+T mode cycle. `None` for a model
    /// with no reasoning. See `docs/providers/reasoning.md`.
    pub reasoning: Option<ReasoningSupport>,
    /// Whether the model accepts **image input** (vision), when the record
    /// says either way — `Some(false)` makes the backend degrade image
    /// attachments gracefully instead of letting the provider fail the turn
    /// (OpenRouter 404s an image part sent to a text-only model). `None` =
    /// the record doesn't say (a bare OpenAI-style list) — the backend then
    /// attaches optimistically, exactly as before. See `docs/tools/tools.md`.
    pub vision: Option<bool>,
    /// The model's context window in tokens, when the record reports one —
    /// drives the footer's `{used}/{window} ({pct}%)` gauge and the auto-compact
    /// trigger. `None` = unknown (a bare OpenAI-style list; the gauge hides
    /// and auto-compact stays off). See `docs/architecture/compact.md`.
    pub context: Option<u64>,
    /// 模型的输出 token 上限，当记录提供时 —— models.dev 的 `limit.output`、
    /// Anthropic 的 `max_tokens`，或 OpenAI 兼容的 `max_completion_tokens`。
    /// 它是模型的**上界**，不是请求量；实际请求保持保守
    /// （`zeroth_model::limits::DEFAULT_MAX_OUTPUT_TOKENS`）。见
    /// `experiments/provider-matrix/research.md`。
    pub max_output: Option<u64>,
    /// The **speed tiers** the record lists — codex's fast mode
    /// (`docs/providers/fast-mode.md`): a `priority` tier means the model can be asked
    /// for priority processing, and `/fast` cycles through whatever is here.
    /// Empty for every list that says nothing about tiers (all but the
    /// ChatGPT backend's today) — no fast mode there, and no unknown to
    /// probe for: a list is what it lists.
    pub service_tiers: Vec<ServiceTier>,
}

/// A local-model connection test's result, as the `/login` page words it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// The server answered with its catalog: this many models to chat with.
    Passed(usize),
    /// The server is there and refused the request as unauthorized — it
    /// wants a token, which the page asks for next. The sentence says so.
    Unauthorized(String),
    /// Why the test failed, worded for the page.
    Failed(String),
}
