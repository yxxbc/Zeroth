//! Pure model behind `/settings`: the knobs a session offers, the values each
//! one steps through, and the on-disk `settings.json` layout. Settings are
//! scoped **per working directory** ([`SettingsFile`],
//! `docs/state/per-directory-state.md`).
//!
//! This module is data only: it never touches the environment or the
//! filesystem. The boundary (`tui::config`) loads the file, selects the
//! current directory's entry, applies `ZEROTH_*` overrides and passes the
//! resulting [`SessionSettings`] to `App`; the picker
//! (`crate::app::SettingsPicker`) draws and cycles it. More in
//! `docs/state/settings.md`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::images::{DEFAULT_IMAGE_WIDTH, IMAGE_WIDTH_CHOICES};
use crate::permission::PermissionMode;

/// Retry counts available to **Error retry**: from `0` (no retry at all) to
/// `10`, with the historic [`crate::limits::MAX_RETRIES`] sitting in between.
pub const RETRY_CHOICES: &[u32] = &[0, 1, 2, 3, 5, 10];

/// Round caps offered by **Max tool calls**. `0` means "no limit" and is the
/// default: tripping a cap halfway through leaves the model's task unfinished,
/// and Esc can already stop a turn. The remaining values are for callers who
/// want a firm ceiling; the agent loop's own limit is one of them.
pub const TOOL_CALL_CHOICES: &[usize] = &[0, 5, 10, 20, 50, 100];

/// Waits offered by **Ask timeout**, in seconds: how long a question may sit
/// unanswered before the agent continues without one (`docs/tools/ask.md`).
/// Ascending, ending at `0` (wait forever); the default is
/// [`crate::ask::DEFAULT_ASK_TIMEOUT`].
pub const ASK_TIMEOUT_CHOICES: &[u64] = &[5 * 60, 10 * 60, 20 * 60, 30 * 60, 60 * 60, 0];

/// Text shown by **Ask timeout** when no clock applies.
pub const ASK_TIMEOUT_NEVER_LABEL: &str = "never";

/// Sampling temperatures offered by **Temperature**. `None` stands for
/// `default`: omit the field and let the provider decide.
pub const TEMPERATURE_CHOICES: &[Option<f32>] =
    &[None, Some(0.0), Some(0.3), Some(0.5), Some(0.7), Some(1.0)];

/// Text shown for a provider-chosen (`default`) temperature.
pub const TEMPERATURE_DEFAULT_LABEL: &str = "default";

/// Appended to a row when the boundary reports that this session cannot run
/// the feature at all (see [`SettingAvailability`]).
pub const UNAVAILABLE_SUFFIX: &str = " (unavailable)";

/// Text of the **Permission mode** row when the session has no gate at all
/// (`ZEROTH_PERMISSIONS=0`): the mode is absent rather than `manual`.
pub const PERMISSIONS_DISABLED_LABEL: &str = "disabled";

/// UI language preference. `Auto` (the default) derives the language from the
/// environment or the system locale; English and Simplified Chinese can also
/// be chosen explicitly.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LanguageSetting {
    #[default]
    Auto,
    En,
    Zh,
}

impl LanguageSetting {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::En => "English",
            Self::Zh => "中文",
        }
    }

    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Auto => Self::En,
            Self::En => Self::Zh,
            Self::Zh => Self::Auto,
        }
    }
}

fn is_auto_lang(lang: &LanguageSetting) -> bool {
    matches!(lang, LanguageSetting::Auto)
}

/// One `/settings` row. Declaration order is display order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SettingKey {
    /// Stop streaming the model's chain-of-thought (`docs/ui/thinking-stream.md`).
    HideThinking,
    /// Give every read, search and listing a cell of its own instead of
    /// folding a run together (`docs/ui/tool-groups.md`).
    Verbose,
    /// Paint fenced code in **Catppuccin Mocha** regardless of `/theme`.
    MarkdownCatppuccin,
    /// Draw pictures inline in the transcript (`docs/ui/images.md`).
    ShowImages,
    /// Maximum inline picture width, in terminal columns (`docs/ui/images.md`).
    ImageWidth,
    /// Shrink a large image before **sending it to the model**
    /// (`docs/ui/images.md`); unrelated to display.
    AutoResizeImages,
    /// Attempts made for a failed request (`llm::retry`); a dropped connection
    /// is retried by waiting, and `0` disables both
    /// (`docs/providers/offline.md`).
    ErrorRetry,
    /// Expose `bash`/`read`/`write`/`edit`/`agent` to the model
    /// (`docs/tools/tools.md`).
    Tools,
    /// The session's permission posture, also cycled by Shift+Tab
    /// (`docs/state/permissions.md`).
    PermissionMode,
    /// Working-directory snapshots taken each turn
    /// (`docs/state/checkpoint.md`).
    Checkpoints,
    /// Run `/compact` automatically beyond the context threshold
    /// (`docs/architecture/compact.md`).
    AutoCompact,
    /// Reload the project's `AGENTS.md` every turn
    /// (`docs/state/project-doc.md`).
    ProjectDocs,
    /// Load agent memory and expose the `remember` tool
    /// (`docs/state/agent-memory.md`).
    ProjectMemory,
    /// Execute lifecycle hooks from `hooks.json` (`docs/tools/hooks.md`).
    Hooks,
    /// Expose the `skill` tool and inject the skill listing
    /// (`docs/tools/skills.md`).
    Skills,
    /// Sampling temperature included in every request.
    Temperature,
    /// Tool-call rounds allowed per turn (`0` = unlimited).
    MaxToolCalls,
    /// How long a question waits for an idle user before the agent proceeds
    /// without an answer (`docs/tools/ask.md`); `never` disables the clock.
    AskTimeout,
    /// Put a tip on the status line while a turn runs (`docs/ui/tips.md`).
    /// Stored **per user** in `tips.json`, next to the walk position.
    Tips,
    /// Ask the repository once a day for a newer release and mention it below
    /// the banner (`docs/ops/update.md`). Stored **per user** in
    /// `update.json`, like its neighbour.
    UpdateCheck,
    /// Explicit UI language; `auto` keeps detection on.
    Language,
}

impl SettingKey {
    /// All settings, in menu order.
    pub const ALL: &'static [Self] = &[
        Self::HideThinking,
        Self::Verbose,
        Self::MarkdownCatppuccin,
        Self::ShowImages,
        Self::ImageWidth,
        Self::AutoResizeImages,
        Self::ErrorRetry,
        Self::Tools,
        Self::PermissionMode,
        Self::Checkpoints,
        Self::AutoCompact,
        Self::ProjectDocs,
        Self::ProjectMemory,
        Self::Hooks,
        Self::Skills,
        Self::Temperature,
        Self::MaxToolCalls,
        Self::AskTimeout,
        Self::Language,
        Self::Tips,
        Self::UpdateCheck,
    ];

    /// Left-column name of the row.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::HideThinking => "Hide thinking",
            Self::Verbose => "Verbose output",
            Self::MarkdownCatppuccin => "Markdown Catppuccin",
            Self::ShowImages => "Show images",
            Self::ImageWidth => "Image width",
            Self::AutoResizeImages => "Auto-resize images",
            Self::ErrorRetry => "Error retry",
            Self::Tools => "Tools",
            Self::PermissionMode => "Permission mode",
            Self::Checkpoints => "Checkpoints",
            Self::AutoCompact => "Auto compact",
            Self::ProjectDocs => "Project docs",
            Self::ProjectMemory => "Memory",
            Self::Hooks => "Hooks",
            Self::Skills => "Skills",
            Self::Temperature => "Temperature",
            Self::MaxToolCalls => "Max tool calls",
            Self::AskTimeout => "Ask timeout",
            Self::Tips => "Show tips",
            Self::UpdateCheck => "Update check",
            Self::Language => "Language",
        }
    }

    /// Single-line help shown beneath the list for the highlighted row.
    #[must_use]
    pub const fn description(self) -> &'static str {
        match self {
            Self::HideThinking => {
                "Hide the model's chain-of-thought instead of streaming it above the composer"
            }
            Self::Verbose => {
                "A cell per read, search, listing and scratchpad edit, not one collapsed line"
            }
            Self::MarkdownCatppuccin => {
                "Render fenced code with Catppuccin Mocha whatever colour theme is active"
            }
            Self::ShowImages => {
                "Render pasted screenshots and image reads as pictures in the terminal"
            }
            Self::ImageWidth => "Preferred inline image width in terminal columns",
            Self::AutoResizeImages => {
                "Resize large images to 2000x2000 before sending them to the model"
            }
            Self::ErrorRetry => {
                "Retries before a failed request gives up — a lost connection is waited for"
            }
            Self::Tools => "Offer the bash, read, write, edit and agent tools to the model",
            Self::PermissionMode => {
                "Which tool calls ask before running — the same posture shift+tab cycles"
            }
            Self::Checkpoints => {
                "Snapshot the working directory each turn so a rewind restores the code"
            }
            Self::AutoCompact => {
                "Summarize the conversation on its own once the context window fills up"
            }
            Self::ProjectDocs => "Load the project's AGENTS.md instructions into every request",
            Self::ProjectMemory => {
                "Load agent memory and let the agent record what it learns itself"
            }
            Self::Hooks => {
                "Run the lifecycle hooks in ~/.zeroth/hooks.json around tool calls and turns"
            }
            Self::Skills => {
                "Offer the model the SKILL.md skills found in .zeroth/skills and ~/.zeroth/skills"
            }
            Self::Temperature => "The sampling temperature sent with every request",
            Self::MaxToolCalls => {
                "How many rounds of tool calls one turn may run before it gives up — 0 is no limit"
            }
            Self::AskTimeout => {
                "How long a question waits for your answer before the agent goes on without it — any key restarts the wait"
            }
            Self::Tips => {
                "Show a tip under the spinner once a turn has run a few seconds — a key or command worth knowing"
            }
            Self::UpdateCheck => {
                "Ask GitHub once a day whether a newer release is out and say so under the banner — one request that carries nothing about you"
            }
            Self::Language => {
                "UI language — auto detects from ZEROTH_LANG or system locale, or pick English / 中文"
            }
        }
    }
}

/// Host verdict on whether a feature can work in this session at all. Injected
/// by the boundary at bootstrap (the `set_clock` pattern). A knob the host
/// cannot honour (no `git`, hence no checkpoints; no config home) renders as
/// `false (unavailable)`, refuses to cycle and is never written, so running
/// once on an unsuitable host never teaches the file a lie.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettingAvailability {
    /// Whether the checkpoint store is usable (root present, `git` on PATH,
    /// project-scoped cwd — `checkpoint::CheckpointStore::is_enabled` at
    /// construction).
    pub checkpoints: bool,
    /// Whether a `hooks.json` was found **and** contained something runnable
    /// (`docs/tools/hooks.md`). Otherwise the row says `false (unavailable)`
    /// instead of offering a toggle with no effect.
    pub hooks: bool,
    /// Whether **at least one** skill loaded (`docs/tools/skills.md`). With
    /// none, the row says `false (unavailable)` instead of toggling an empty
    /// set.
    pub skills: bool,
    /// Whether this terminal can render pictures (`docs/ui/images.md`) — the
    /// boundary's `ImageStore`. Without one the display rows read
    /// `false (unavailable)`; **Auto-resize images** remains available either
    /// way because it concerns the request, not the screen.
    pub images: bool,
    /// Whether a config home exists for remembering the day of a check
    /// (`docs/ops/update.md`), and the environment has not forbidden checks.
    /// Without one the row reads `false (unavailable)`.
    pub update_check: bool,
}

impl Default for SettingAvailability {
    /// All features available: the pre-bootstrap (and unit-test) default.
    fn default() -> Self {
        Self {
            update_check: true,
            images: true,
            skills: true,
            hooks: true,
            checkpoints: true,
        }
    }
}

/// Availability of **Permission mode** is live rather than a host fact:
/// `App::permission_mode()` is `None` exactly while the gate is off. It is
/// therefore passed alongside the blob instead of living in
/// [`SettingAvailability`], and [`SessionSettings::value_text`] /
/// [`SessionSettings::is_available`] both accept it. This module never keeps
/// its own copy of the posture.
type Gate = Option<PermissionMode>;

/// Values behind the `/settings` menu.
///
/// Serialized into `~/.zeroth/settings.json` with every field optional, so a
/// partial file from an old or newer version still loads, and defaults stay
/// off the wire. [`SettingAvailability`] is **not** serialized: it describes
/// the host and is recomputed every run.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionSettings {
    /// Stop streaming chain-of-thought (default `false`: it is shown).
    #[serde(skip_serializing_if = "is_false")]
    pub hide_thinking: bool,
    /// Give every tool call its own cell (default `false`: consecutive reads,
    /// searches and listings collapse to one line, `docs/ui/tool-groups.md`).
    #[serde(skip_serializing_if = "is_false")]
    pub verbose: bool,
    /// Always render fenced code with Catppuccin Mocha, ignoring `/theme`
    /// (default `false`).
    #[serde(skip_serializing_if = "is_false")]
    pub markdown_catppuccin: bool,
    /// Draw pictures inline (default `true`; a terminal without image support
    /// reports the row unavailable anyway).
    #[serde(skip_serializing_if = "is_true")]
    pub show_images: bool,
    /// Width cap for an inline picture, in columns (default
    /// [`DEFAULT_IMAGE_WIDTH`]).
    #[serde(skip_serializing_if = "is_default_image_width")]
    pub image_width: u16,
    /// Downscale a large image before sending it to the model (default
    /// `true`).
    #[serde(skip_serializing_if = "is_true")]
    pub auto_resize_images: bool,
    /// Retry attempts per failed request (default 3).
    #[serde(skip_serializing_if = "is_default_retry")]
    pub error_retry: u32,
    /// Expose tools to the model (default `true`).
    #[serde(skip_serializing_if = "is_true")]
    pub tools: bool,
    /// Per-turn checkpoints (default `false`; a directory opts in — the
    /// startup snapshot is a whole-cwd `git add -A` before the first frame,
    /// `docs/state/checkpoint.md`).
    #[serde(skip_serializing_if = "is_false")]
    pub checkpoints: bool,
    /// Automatic compaction past the context threshold (default `true`).
    #[serde(skip_serializing_if = "is_true")]
    pub auto_compact: bool,
    /// Put `AGENTS.md` into the context (default `true`).
    #[serde(skip_serializing_if = "is_true")]
    pub project_docs: bool,
    /// Load agent memory and expose `remember` (default `true`: the agent
    /// records what it learns; making the user summarize would cost the very
    /// effort the tool saves, `docs/state/agent-memory.md`).
    #[serde(skip_serializing_if = "is_true")]
    pub project_memory: bool,
    /// Run lifecycle hooks (default `true`; each hook still runs only after
    /// the user trusts it during the startup review, `docs/state/config-review.md`.
    /// An entry turning them off records that choice, and a session with no
    /// hooks file reports the row unavailable either way).
    #[serde(skip_serializing_if = "is_true")]
    pub hooks: bool,
    /// Expose the `skill` tool and its listing (default `true`; a session that
    /// loaded no skills has nothing to expose and marks the row unavailable).
    #[serde(skip_serializing_if = "is_true")]
    pub skills: bool,
    /// Sampling temperature; `None` leaves it to the provider.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f32>,
    /// Tool rounds permitted per turn; `0` (the default) means unlimited.
    #[serde(skip_serializing_if = "is_zero")]
    pub max_tool_calls: usize,
    /// Seconds a question waits on an idle user before the agent proceeds
    /// (default [`crate::ask::DEFAULT_ASK_TIMEOUT`]); `0` means never.
    #[serde(skip_serializing_if = "is_default_ask_timeout")]
    pub ask_timeout_secs: u64,
    /// Check once a day for a newer release (default `true`: opt-out,
    /// `docs/ops/update.md`). **Not part of `settings.json`**: the preference
    /// lives in `update.json` next to the last check's date, and the boundary
    /// seeds it from there.
    #[serde(skip, default = "on")]
    pub update_check: bool,
    /// Show a tip on the status line during a turn (default `true`,
    /// `spinnerTipsEnabled`, `docs/ui/tips.md`). **Not part of
    /// `settings.json`**: the choice belongs to the user, not a project, so
    /// it lives in `tips.json` beside the walk position and the boundary seeds
    /// it from there (same pattern as `update_check`).
    #[serde(skip, default = "on")]
    pub tips: bool,
    /// Explicit UI language (`auto` keeps detection on).
    #[serde(default, skip_serializing_if = "is_auto_lang")]
    pub language: LanguageSetting,
    /// What this host supports; never persisted and never cycled.
    #[serde(skip)]
    pub availability: SettingAvailability,
}

impl Default for SessionSettings {
    fn default() -> Self {
        Self {
            language: LanguageSetting::Auto,
            tips: true,
            update_check: true,
            ask_timeout_secs: crate::ask::DEFAULT_ASK_TIMEOUT.as_secs(),
            max_tool_calls: 0,
            temperature: None,
            skills: true,
            hooks: true,
            project_memory: true,
            project_docs: true,
            auto_compact: true,
            checkpoints: false,
            tools: true,
            error_retry: crate::limits::MAX_RETRIES,
            auto_resize_images: true,
            image_width: DEFAULT_IMAGE_WIDTH,
            show_images: true,
            markdown_catppuccin: false,
            verbose: false,
            hide_thinking: false,
            availability: SettingAvailability::default(),
        }
    }
}

impl SessionSettings {
    /// Whether thinking is **visible** — the inverse of the row's stored
    /// value, and the form consumers want (`docs/ui/thinking-stream.md`).
    #[must_use]
    pub const fn show_thinking(&self) -> bool {
        !self.hide_thinking
    }

    /// Whether a picture really gets drawn: **Show images** is on **and** the
    /// terminal can draw one (the twin of
    /// [`checkpoints_active`](Self::checkpoints_active), `docs/ui/images.md`).
    #[must_use]
    pub const fn images_active(&self) -> bool {
        self.show_images && self.availability.images
    }

    /// Whether checkpoints really snapshot: the switch **and** the host's
    /// verdict. The single place the two meet.
    #[must_use]
    pub const fn checkpoints_active(&self) -> bool {
        self.checkpoints && self.availability.checkpoints
    }

    /// Whether hooks really run: the switch **and** a `hooks.json` with
    /// something in it. The single place the two meet
    /// ([`checkpoints_active`](Self::checkpoints_active)'s twin).
    #[must_use]
    pub const fn hooks_active(&self) -> bool {
        self.hooks && self.availability.hooks
    }

    /// Whether skills really get offered: the switch **and** at least one
    /// loaded skill ([`hooks_active`](Self::hooks_active)'s twin).
    #[must_use]
    pub const fn skills_active(&self) -> bool {
        self.skills && self.availability.skills
    }

    /// Whether the daily update check really runs: the switch **and** a
    /// config home that can remember the day (`docs/ops/update.md`).
    #[must_use]
    pub const fn update_check_active(&self) -> bool {
        self.update_check && self.availability.update_check
    }

    /// Whether the `skill` tool really reaches the wire:
    /// [`skills_active`](Self::skills_active) **and** tools enabled.
    ///
    /// The listing and the tool set must share this one gate. `with_skills`
    /// already refuses without tools, so gating only the listing on the Skills
    /// row would leave a `<system-reminder>` advertising a tool the request
    /// never carries — a dead end costing the model a whole round. Kept
    /// distinct from `skills_active` on purpose: that is the **Skills** row's
    /// own value, which Tools must not rewrite. See `docs/tools/skills.md`.
    #[must_use]
    pub const fn skills_offered(&self) -> bool {
        self.tools && self.skills_active()
    }

    /// How long a question waits for an idle user before resolving unanswered
    /// (`docs/tools/ask.md`) — `None` when the row says `never`.
    #[must_use]
    pub const fn ask_timeout(&self) -> Option<std::time::Duration> {
        if self.ask_timeout_secs == 0 {
            None
        } else {
            Some(std::time::Duration::from_secs(self.ask_timeout_secs))
        }
    }

    /// Whether `key` can be cycled in this session: the host verdict
    /// ([`SettingAvailability`]) plus, for the permission row, whether a gate
    /// exists to cycle.
    #[must_use]
    pub const fn is_available(&self, key: SettingKey, mode: Gate) -> bool {
        match key {
            // Nowhere to remember the day a check ran, or checks forbidden.
            SettingKey::UpdateCheck => self.availability.update_check,
            // The permission row needs a gate.
            SettingKey::PermissionMode => mode.is_some(),
            // Both display rows need a drawing terminal; the payload row does
            // not (`docs/ui/images.md`).
            SettingKey::ShowImages | SettingKey::ImageWidth => self.availability.images,
            SettingKey::Skills => self.availability.skills,
            SettingKey::Hooks => self.availability.hooks,
            SettingKey::Checkpoints => self.availability.checkpoints,
            _ => true,
        }
    }

    /// Text of the value column for `key` — the **effective** value rather than
    /// the stored preference: a session that cannot run checkpoints reads
    /// `false` whatever the file says. An unavailable row gains
    /// [`UNAVAILABLE_SUFFIX`], so the menu never advertises a dead toggle.
    #[must_use]
    pub fn value_text(&self, key: SettingKey, mode: Gate) -> String {
        let text = match key {
            SettingKey::HideThinking => bool_text(self.hide_thinking),
            SettingKey::Verbose => bool_text(self.verbose),
            SettingKey::MarkdownCatppuccin => bool_text(self.markdown_catppuccin),
            SettingKey::ShowImages => bool_text(self.images_active()),
            SettingKey::ImageWidth => self.image_width.to_string(),
            SettingKey::AutoResizeImages => bool_text(self.auto_resize_images),
            SettingKey::ErrorRetry => self.error_retry.to_string(),
            SettingKey::Tools => bool_text(self.tools),
            SettingKey::PermissionMode => mode.map_or_else(
                || PERMISSIONS_DISABLED_LABEL.to_string(),
                |m| m.label().to_string(),
            ),
            SettingKey::Checkpoints => bool_text(self.checkpoints_active()),
            SettingKey::AutoCompact => bool_text(self.auto_compact),
            SettingKey::ProjectDocs => bool_text(self.project_docs),
            SettingKey::ProjectMemory => bool_text(self.project_memory),
            SettingKey::Hooks => bool_text(self.hooks_active()),
            SettingKey::Skills => bool_text(self.skills_active()),
            SettingKey::Temperature => temperature_text(self.temperature),
            SettingKey::MaxToolCalls => self.max_tool_calls.to_string(),
            SettingKey::AskTimeout => ask_timeout_text(self.ask_timeout_secs),
            SettingKey::Tips => bool_text(self.tips),
            SettingKey::UpdateCheck => bool_text(self.update_check_active()),
            SettingKey::Language => self.language.label().to_string(),
        };
        if self.is_available(key, mode) {
            text
        } else {
            format!("{text}{UNAVAILABLE_SUFFIX}")
        }
    }

    /// Step `key` to its next value, returning `true` if anything moved.
    /// [`SettingKey::PermissionMode`] is **not** handled here — it lives on
    /// `App` and the caller routes it through the existing Ctrl+A path — and
    /// unavailable settings refuse to move.
    pub fn cycle(&mut self, key: SettingKey) -> bool {
        if !self.is_available(key, Some(PermissionMode::default())) {
            return false;
        }
        macro_rules! flip {
            ($field:ident) => {
                self.$field = !self.$field
            };
        }
        match key {
            SettingKey::PermissionMode => return false,
            SettingKey::Tips => flip!(tips),
            SettingKey::UpdateCheck => flip!(update_check),
            SettingKey::Language => self.language = self.language.next(),
            SettingKey::AskTimeout => {
                self.ask_timeout_secs = next_in(ASK_TIMEOUT_CHOICES, &self.ask_timeout_secs);
            }
            SettingKey::MaxToolCalls => {
                self.max_tool_calls = next_in(TOOL_CALL_CHOICES, &self.max_tool_calls);
            }
            SettingKey::Temperature => {
                self.temperature = next_temperature(self.temperature);
            }
            SettingKey::Skills => flip!(skills),
            SettingKey::Hooks => flip!(hooks),
            SettingKey::ProjectMemory => flip!(project_memory),
            SettingKey::ProjectDocs => flip!(project_docs),
            SettingKey::AutoCompact => flip!(auto_compact),
            SettingKey::Checkpoints => flip!(checkpoints),
            SettingKey::Tools => flip!(tools),
            SettingKey::ErrorRetry => {
                self.error_retry = next_in(RETRY_CHOICES, &self.error_retry);
            }
            SettingKey::AutoResizeImages => flip!(auto_resize_images),
            SettingKey::ImageWidth => {
                self.image_width = next_in(IMAGE_WIDTH_CHOICES, &self.image_width);
            }
            SettingKey::ShowImages => flip!(show_images),
            SettingKey::MarkdownCatppuccin => flip!(markdown_catppuccin),
            SettingKey::Verbose => flip!(verbose),
            SettingKey::HideThinking => flip!(hide_thinking),
        }
        true
    }

    /// Copy **one** setting's value from `source` — the read-modify-write the
    /// boundary saves through (same pattern as `save_permissions`).
    ///
    /// This is what prevents a `ZEROTH_*` override from *sticking*: the startup
    /// blob merges the environment over the file, so writing the whole merged
    /// blob back would silently persist an override meant for one run. Instead
    /// the boundary keeps the file's own copy and moves over only the key the
    /// user actually cycled. Availability describes the host and never travels.
    pub fn copy_value(&mut self, key: SettingKey, source: &Self) {
        match key {
            // Not here — the posture lives per project in permissions.json.
            SettingKey::PermissionMode => {}
            // Nor here — update.json (`docs/ops/update.md`).
            SettingKey::UpdateCheck => {}
            // …nor here — tips.json (`docs/ui/tips.md`).
            SettingKey::Tips => {}
            SettingKey::Language => self.language = source.language,
            SettingKey::AskTimeout => self.ask_timeout_secs = source.ask_timeout_secs,
            SettingKey::MaxToolCalls => self.max_tool_calls = source.max_tool_calls,
            SettingKey::Temperature => self.temperature = source.temperature,
            SettingKey::Skills => self.skills = source.skills,
            SettingKey::Hooks => self.hooks = source.hooks,
            SettingKey::ProjectMemory => self.project_memory = source.project_memory,
            SettingKey::ProjectDocs => self.project_docs = source.project_docs,
            SettingKey::AutoCompact => self.auto_compact = source.auto_compact,
            SettingKey::Checkpoints => self.checkpoints = source.checkpoints,
            SettingKey::Tools => self.tools = source.tools,
            SettingKey::ErrorRetry => self.error_retry = source.error_retry,
            SettingKey::AutoResizeImages => self.auto_resize_images = source.auto_resize_images,
            SettingKey::ImageWidth => self.image_width = source.image_width,
            SettingKey::ShowImages => self.show_images = source.show_images,
            SettingKey::MarkdownCatppuccin => {
                self.markdown_catppuccin = source.markdown_catppuccin;
            }
            SettingKey::Verbose => self.verbose = source.verbose,
            SettingKey::HideThinking => self.hide_thinking = source.hide_thinking,
        }
    }

    /// Best-effort parse of a `settings.json` body: malformed or empty JSON
    /// yields the defaults instead of an error, so a corrupt file can never
    /// block startup (the `llm::Settings::parse` posture).
    #[must_use]
    pub fn parse(text: &str) -> Self {
        serde_json::from_str(text).unwrap_or_default()
    }

    /// Pretty JSON suitable for writing back to `settings.json`.
    #[must_use]
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".to_string())
    }
}

/// Layout of `settings.json`: one [`SessionSettings`] per working directory,
/// layered over the **seed** used by directories with no entry of their own
/// (`docs/state/per-directory-state.md`).
///
/// ```json
/// {
///   "hide_thinking": true,
///   "projects": {
///     "/home/user/project": { "hide_thinking": true, "error_retry": 5 }
///   }
/// }
/// ```
///
/// Top-level keys form the seed — and are the entire content of a file written
/// before settings became per directory, so an old file keeps applying
/// everywhere until a directory changes something itself. Every entry is a
/// **whole** blob (a diff from the defaults, like the seed), never a layer over
/// the seed: the diff format cannot distinguish a `true` left at its default
/// from one deliberately chosen, so layering could not express "back to the
/// default" for a directory whose seed disagrees.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SettingsFile {
    /// Values a directory with no entry starts from. The app never rewrites
    /// this (edit it by hand to change what new directories inherit); a fresh
    /// install has the defaults.
    #[serde(flatten)]
    pub seed: SessionSettings,
    /// One entry per working directory, keyed by absolute path. Omitted when
    /// empty, so a file without entries stays byte-for-byte the old shape.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub projects: BTreeMap<String, SessionSettings>,
}

impl SettingsFile {
    /// Best-effort parse of a `settings.json` body: malformed or empty JSON
    /// yields the defaults rather than an error, so a corrupt file cannot block
    /// startup (see [`SessionSettings::parse`]).
    #[must_use]
    pub fn parse(text: &str) -> Self {
        serde_json::from_str(text).unwrap_or_default()
    }

    /// Pretty JSON suitable for writing back.
    #[must_use]
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".to_string())
    }

    /// Starting values for a session in `project`: its own entry if present,
    /// otherwise the seed. Availability is a host fact injected later by the
    /// boundary.
    #[must_use]
    pub fn settings_for(&self, project: &str) -> SessionSettings {
        self.projects.get(project).copied().unwrap_or(self.seed)
    }

    /// Record one cycled knob for `project`. Start from that directory's entry
    /// (or the seed), copy across only `key`'s value from `source`
    /// ([`SessionSettings::copy_value`], which keeps a `ZEROTH_*` override from
    /// sticking), then store the result as the directory's own entry. Keeping
    /// the entry even when it equals the defaults matters: removing it would
    /// expose the seed, whereas cycling a knob back to its default is a choice.
    pub fn record_value(&mut self, project: &str, key: SettingKey, source: &SessionSettings) {
        let mut entry = self.settings_for(project);
        entry.copy_value(key, source);
        self.projects.insert(project.to_string(), entry);
    }
}

// `skip_serializing_if` predicates: a field left at its default stays off the
// wire, so the file records only values the user actually changed.
#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_zero(v: &usize) -> bool {
    *v == 0
}

#[allow(clippy::trivially_copy_pass_by_ref)] // serde hands these a reference
fn is_true(v: &bool) -> bool {
    *v
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_default_ask_timeout(v: &u64) -> bool {
    *v == crate::ask::DEFAULT_ASK_TIMEOUT.as_secs()
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_false(v: &bool) -> bool {
    !*v
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_default_image_width(v: &u16) -> bool {
    *v == DEFAULT_IMAGE_WIDTH
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_default_retry(v: &u32) -> bool {
    *v == crate::limits::MAX_RETRIES
}

/// Deserialized value for a field the file never carries: `update_check` is
/// `#[serde(skip)]`, and a plain `Default` would read `false`, silently
/// turning the ping off for any parsed blob.
const fn on() -> bool {
    true
}

/// The value column's boolean spelling: `true`/`false`.
fn bool_text(on: bool) -> String {
    if on { "true" } else { "false" }.to_string()
}

/// Value text for an ask timeout: the wait rendered as a limit (`10m`, `1h`,
/// `1m 30s` — [`crate::types::format_timeout`]), or `never` for `0`.
fn ask_timeout_text(secs: u64) -> String {
    if secs == 0 {
        ASK_TIMEOUT_NEVER_LABEL.to_string()
    } else {
        crate::types::format_timeout(secs.saturating_mul(1000))
    }
}

/// Value text for a temperature: one decimal place, or `default` for `None`.
fn temperature_text(t: Option<f32>) -> String {
    match t {
        Some(value) => format!("{value:.1}"),
        None => TEMPERATURE_DEFAULT_LABEL.to_string(),
    }
}

/// The choice after `current` in `choices`, wrapping around. When `current`
/// is absent from the list (hand-edited file, or an `ZEROTH_*` override with
/// an unlisted value) the first choice is used.
fn next_in<T: Copy + PartialEq>(choices: &[T], current: &T) -> T {
    let slot = choices
        .iter()
        .position(|c| c == current)
        .map_or(0, |i| (i + 1) % choices.len());
    choices[slot]
}

/// [`next_in`] for the temperature list, whose floats cannot be compared
/// with `PartialEq` meaningfully: compare within an epsilon so a value like
/// `0.30000001` from a round-tripped file still finds its slot.
fn next_temperature(current: Option<f32>) -> Option<f32> {
    let slot = TEMPERATURE_CHOICES
        .iter()
        .position(|candidate| match (candidate, current) {
            (None, None) => true,
            (Some(a), Some(b)) => (a - b).abs() < f32::EPSILON,
            _ => false,
        })
        .map_or(0, |i| (i + 1) % TEMPERATURE_CHOICES.len());
    TEMPERATURE_CHOICES[slot]
}

#[cfg(test)]
mod tests;
