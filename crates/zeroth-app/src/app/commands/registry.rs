//! The slash-command palette: the [`COMMANDS`] registry, the `/token` filter
//! behind it, and the [`App`](super::App) side of opening, scrolling, and
//! running the highlighted command.
//!
//! Each command's behaviour is documented where the feature lives —
//! `docs/ui/copy.md`, `docs/state/init.md`, `docs/architecture/compact.md`, `docs/state/resume.md` — and a
//! mid-turn rejection surfaces as a toast rather than a scrollback bullet
//! (`docs/ui/toast.md`).
//!
//! The registry is static, but the palette is not quite: the active model's
//! **speed tiers** each get a row of their own — `/fast`, `/ultrafast`,
//! whatever the listing names — spliced in after `/model` by
//! [`App::commands`], codex's `SlashCommandItem::ServiceTier`
//! (`docs/providers/fast-mode.md`). Nothing about a tier is hardcoded here: the rows
//! are built from what the record said, so a tier the backend adds tomorrow
//! is a command the day it is listed.

use std::borrow::Cow;
pub use zeroth_model::types::INIT_PROMPT;

use super::super::*;

/// The toast shown when `/copy` writes the last response to the clipboard —
/// codex's info event, verbatim. See `docs/ui/copy.md`.
pub const COPY_OK_NOTICE: &str = "Copied last message to clipboard";

/// The toast shown when `/copy` finds no assistant response to copy — codex's
/// wording, but not its error kind: nothing failed, so it is the
/// [`Action::Toast`] `/export` and `/compact` raise when they have nothing to
/// act on. See `docs/ui/copy.md`, `docs/ui/toast.md`.
pub const COPY_EMPTY_NOTICE: &str = "No agent response to copy";

/// The transient toast shown when `/resume` is run while a turn is active —
/// codex blocks the command mid-task (`slash_command_blocked_by_active_task`)
/// instead of racing the stream (it would swap the whole conversation). Shown as
/// an [`Action::Toast`] rather than a committed message — a soft rejection the
/// user needn't keep. See `docs/state/resume.md` / `docs/ui/toast.md`.
pub const RESUME_BUSY_NOTICE: &str = "/resume is disabled while a task is in progress";

/// The transient toast shown when `/init` is run while a turn is active —
/// codex disables it during a task (`available_during_task`); submitting would
/// race the running stream with a second turn. The `/compact` toast pattern.
/// See `docs/state/init.md` / `docs/ui/toast.md`.
pub const INIT_BUSY_NOTICE: &str = "/init is disabled while a task is in progress";

/// The `/bug` prompt template (`prompts/bug.md`): a bug report the model files
/// as a **redacted GitHub issue** against `yxxbc/zeroth`. `{REPORT}` is
/// replaced with the user's typed problem; submitted as a **regular user turn**
/// like `/init`, so the model's tool loop reproduces, sanitizes and files the
/// issue with `gh issue create`. See `docs/state/bug.md`.
pub const BUG_PROMPT: &str = include_str!("../../../../../prompts/bug.md");

/// The placeholder in [`BUG_PROMPT`] the user's report replaces.
pub const BUG_REPORT_PLACEHOLDER: &str = "{REPORT}";

/// The transient toast shown for a bare `/bug` with no problem — the command
/// needs a description. See `docs/state/bug.md`.
pub const BUG_USAGE_NOTICE: &str = "Usage: /bug <problem> — files a redacted issue in yxxbc/zeroth";

/// The transient toast shown when `/bug` is run while a turn is active — like
/// `/init`, submitting would race the running stream with a second turn.
pub const BUG_BUSY_NOTICE: &str = "/bug is disabled while a task is in progress";

/// The transient toast shown when `/compact` is run while a turn is active —
/// codex disables it during a task (`available_during_task`); ours rejects with
/// the `/resume` toast pattern. See `docs/architecture/compact.md` / `docs/ui/toast.md`.
pub const COMPACT_BUSY_NOTICE: &str = "/compact is disabled while a task is in progress";

/// The transient toast shown when `/compact` finds nothing to summarize — an
/// empty conversation would send the bare summarization prompt to the model
/// and "summarize" nothing. See `docs/architecture/compact.md`.
pub const COMPACT_EMPTY_NOTICE: &str = "Nothing to compact";

/// The toast a bare `/cd` answers with — the command needs a path, and the
/// palette row is not a directory browser. See
/// `docs/state/change-directory.md`.
pub const CD_USAGE_NOTICE: &str = "Usage: /cd <path> — moves this session's working directory";

/// The rejection a `/cd` gets mid-turn: the running turn's tools are resolved
/// on the backend thread on its own schedule, so a move would split one turn
/// across two directories. See `docs/state/change-directory.md`.
pub const CD_BUSY_NOTICE: &str = "/cd is disabled while a task is in progress";

/// The toast a bare `/remember` answers with — the command needs a fact, not
/// a file browser. See `docs/state/agent-memory.md`.
pub const REMEMBER_USAGE_NOTICE: &str =
    "Usage: /remember <fact> — or /remember --global <fact> for your own memory";

/// What running a slash command does. The palette dispatches one of these on
/// select; `App::run_selected_command` turns it into an [`Action`] for the loop.
/// Wiring a stub up later is just swapping its effect here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandEffect {
    /// Clear the conversation history (`/clear`).
    Clear,
    /// Copy the last assistant response to the clipboard (`/copy`) — the
    /// confirmation surfaces as a toast, not a scrollback message. See
    /// `docs/ui/copy.md` / `docs/ui/toast.md`.
    Copy,
    /// Open the read-only `/export` page: the whole conversation as plain
    /// text, copied to the clipboard or saved to a file in the cwd —
    /// `/copy`'s sibling. Works **mid-turn** like `/donate` (it only
    /// replaces the composer; the export carries the live tail exactly as
    /// Ctrl+O shows it) — or, with nothing recorded, rejects with an
    /// [`EXPORT_EMPTY_NOTICE`] toast. See `docs/ui/export.md`.
    Export,
    /// Run codex's `/init`: submit the canned [`INIT_PROMPT`] as a regular
    /// user turn asking the model to generate an `AGENTS.md` contributor
    /// guide (`docs/state/init.md`) — or reject with an [`INIT_BUSY_NOTICE`] toast
    /// while a turn is active (codex's `available_during_task` is `false`).
    Init,
    /// File a bug report: `/bug <problem>` submits [`BUG_PROMPT`] with the
    /// user's problem interpolated, so the model reproduces it, sanitizes it
    /// and files one issue against `yxxbc/zeroth` with `gh issue create`
    /// (`docs/state/bug.md`) — or rejects with a [`BUG_USAGE_NOTICE`] (no
    /// problem typed) / [`BUG_BUSY_NOTICE`] (mid-turn).
    Bug,
    /// Run codex's `/compact`: a summarization turn whose reply becomes the
    /// context bridge (`docs/architecture/compact.md`) — or reject with a
    /// [`COMPACT_BUSY_NOTICE`] toast while a turn is active (codex disables
    /// it mid-task) / a [`COMPACT_EMPTY_NOTICE`] toast when the derived
    /// context is empty.
    Compact,
    /// Open the read-only `/context` page: what fills the context window,
    /// by category, and what the provider said about the last request and
    /// the cache. Works **mid-turn** like `/donate` — it only replaces the
    /// composer, and it is live. See `docs/architecture/context-usage.md`.
    Context,
    /// Move the session's **working directory** — `/cd <path>`, the path the
    /// user typed. The tools and the `!` shell run in the new directory from
    /// the next call on, and the footer follows; the conversation, its model,
    /// its permissions and its rollout stay where they were. The loop owns the
    /// filesystem check and the move (`Action::ChangeDirectory`); the row is
    /// only the door. See `docs/state/change-directory.md`.
    ChangeDirectory,
    /// Append one fact to **agent memory** — `/remember <fact>`, or
    /// `/remember --global <fact>` for the user file. The command needs an
    /// argument, so a bare `/remember` from the palette answers with a usage
    /// toast (`REMEMBER_USAGE_NOTICE`); the real path is the typed form
    /// (`try_slash_command_input`). The loop writes the file and toasts the
    /// path. See `docs/state/agent-memory.md`.
    Remember,
    /// Open the `/resume` session picker — or reject with a
    /// [`RESUME_BUSY_NOTICE`] toast while a turn is active (codex blocks it
    /// mid-task; it swaps the whole conversation). See `docs/state/resume.md`.
    Resume,
    /// Review the working tree and index in a full-screen Git diff viewer.
    Diff,
    /// Open the inline `/model` picker. Works **mid-turn** — it only replaces the
    /// composer, never the running turn (which streams on its own thread); a
    /// switch only rebinds the *next* turn's backend. See `docs/providers/llm.md` /
    /// `docs/ui/toast.md`.
    Model,
    /// Toggle one of the active model's **speed tiers** — codex's per-tier
    /// commands, `/fast`, `/ultrafast`, … (`docs/providers/fast-mode.md`). The row
    /// exists only while the model's record lists the tier, and running it
    /// selects the tier — or, when it is the selection already, standard —
    /// riding the *next* request as `service_tier`, so it works mid-turn
    /// exactly as Ctrl+T does. The tier rides the effect so the row is
    /// self-describing: it is the one effect no static registry entry
    /// carries, since the rows are built from the listing.
    ServiceTier(ServiceTier),
    /// Open the inline `/login` API-key onboarding flow. Works **mid-turn** like
    /// `/model` — saving a key never touches the running turn. See `docs/providers/llm.md`
    /// / `docs/ui/toast.md`.
    Login,
    /// Open the shared account/API-key disconnection page.
    Logout,
    /// Open the inline `/settings` menu — the session's togglable knobs.
    /// Works **mid-turn** like `/model`: it only replaces the composer, and a
    /// change that rebuilds the backend rebinds the *next* turn. See
    /// `docs/state/settings.md`.
    Settings,
    /// Open the read-only `/hooks` browser over the configured lifecycle
    /// hooks. Works **mid-turn** like `/model` — browsing touches nothing.
    /// See `docs/tools/hooks-menu.md`.
    Hooks,
    /// Open the inline `/skills` browser: every discovered skill, each one
    /// enable/disable-able. Works **mid-turn** like `/hooks` — the menu only
    /// replaces the composer, and a toggle binds the *next* turn's request.
    /// See `docs/tools/skills.md`.
    Skills,
    /// Open the inline `/theme` picker: the colour themes, previewed on real
    /// cells. Works **mid-turn** like `/settings` — it only replaces the
    /// composer. See `docs/ui/theme.md`.
    Theme,
    /// Open the inline `/spinner` picker: the status line's spinner styles,
    /// previewed live. Works **mid-turn** like `/mascot` — it only replaces
    /// the composer. See `docs/ui/spinner.md`.
    Spinner,
    /// Open the read-only `/donate` page: the project's crypto donation
    /// addresses, each one copyable. Works **mid-turn** like `/hooks` — it
    /// only replaces the composer. See `docs/ui/donate.md`.
    Donate,
    /// Open the `/secrets` page: the user's secrets — credentials the agent
    /// uses by placeholder without ever seeing the value — to add, edit and
    /// delete. Works **mid-turn** like `/skills`: it only replaces the
    /// composer, and a change reaches the very next tool call. See
    /// `docs/state/secrets.md`.
    Secrets,
    /// Exit the app (`/quit` — codex's `/quit`/`/exit`, "exit Codex").
    Quit,
    /// Schedule a recurring or self-paced `/loop`.
    Loop,
    /// Work iteratively toward a `/goal`.
    Goal,
}

/// One entry in the slash-command palette: how it shows (`name`/`description`)
/// and what it does (`effect`). The static registry ([`COMMANDS`]) holds the
/// **built-in** rows, borrowed for the program's life; a **tier** row
/// ([`SlashCommand::tier`]) is built per session from what the active
/// model's listing says and owns its strings — hence the `Cow`s, which let
/// one type serve both without the registry giving up being a `const`.
/// Adding a built-in command is a one-line addition to [`COMMANDS`]; the
/// palette, filtering, and scrolling don't change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlashCommand {
    /// The command name **without** the leading slash (e.g. `"clear"`), lowercase.
    pub name: Cow<'static, str>,
    /// Other spellings that select this row, without the slash — codex's
    /// `/exit` for `/quit`. An alias never gets a palette row of its own: it
    /// rides the one row and is what makes the command findable by either
    /// name (see [`matching_commands`]).
    pub aliases: Cow<'static, [&'static str]>,
    /// A one-line description shown dimmed beside the name in the palette.
    pub description: Cow<'static, str>,
    /// What selecting it does.
    pub effect: CommandEffect,
}

impl SlashCommand {
    /// A built-in row — what the [`COMMANDS`] table is made of.
    #[must_use]
    pub const fn builtin(
        name: &'static str,
        description: &'static str,
        effect: CommandEffect,
    ) -> Self {
        Self::builtin_with_aliases(name, &[], description, effect)
    }

    /// A built-in row with alternate spellings — codex's `/quit` also answers
    /// to `/exit`. Aliases only widen the lookup; the palette still lists the
    /// one canonical row.
    #[must_use]
    pub const fn builtin_with_aliases(
        name: &'static str,
        aliases: &'static [&'static str],
        description: &'static str,
        effect: CommandEffect,
    ) -> Self {
        Self {
            name: Cow::Borrowed(name),
            aliases: Cow::Borrowed(aliases),
            description: Cow::Borrowed(description),
            effect,
        }
    }

    /// Whether `query` (lowercase) starts either the name or one of the
    /// aliases — the palette's filter for one row.
    #[must_use]
    fn matches(&self, query: &str) -> bool {
        self.name.starts_with(query) || self.aliases.iter().any(|alias| alias.starts_with(query))
    }

    /// The row for one speed tier the active model lists — codex's
    /// `ServiceTierCommand`: named by [`ServiceTier::command_name`] (`fast`,
    /// `ultrafast`), described by the backend's own cost statement for the
    /// tier (`1.5x speed, increased usage` — the price of the speed said
    /// where it is bought, which is the half a user cannot see coming) or,
    /// when the record gave none, `Toggle {label} mode`, and carrying the
    /// tier as its effect. `None` for a tier whose name leaves no palette
    /// token at all.
    #[must_use]
    pub fn tier(tier: &ServiceTier) -> Option<Self> {
        let name = tier.command_name();
        if name.is_empty() {
            return None;
        }
        let description = if tier.description.is_empty() {
            format!("Toggle {} mode", tier.label())
        } else {
            tier.description.clone()
        };
        Some(Self {
            name: Cow::Owned(name),
            aliases: Cow::Borrowed(&[]),
            description: Cow::Owned(description),
            effect: CommandEffect::ServiceTier(tier.clone()),
        })
    }
}

/// The `/bug` prompt for a problem `report`: [`BUG_PROMPT`] with its
/// `{REPORT}` placeholder replaced. `trim_end`'d like `/init`'s submission —
/// the file's final newline would wrap into a stray dark row under the `❯`
/// cell. When the template has no placeholder (a future edit), the report is
/// appended after a blank line rather than dropped.
#[must_use]
pub fn bug_prompt(report: &str) -> String {
    let report = report.trim();
    let text = if BUG_PROMPT.contains(BUG_REPORT_PLACEHOLDER) {
        BUG_PROMPT.replace(BUG_REPORT_PLACEHOLDER, report)
    } else {
        format!("{BUG_PROMPT}\n{report}\n")
    };
    text.trim_end().to_string()
}

/// The built-in slash commands, in the order they list in the palette. Adding
/// a command is a one-line entry here plus an effect arm in
/// `run_selected_command`; the palette, filtering, and scrolling don't change.
/// The speed-tier rows are deliberately **not** here: they are what the
/// active model lists, spliced in after `/model` by [`App::commands`].
pub const COMMANDS: &[SlashCommand] = &[
    SlashCommand::builtin("clear", "Clear the conversation", CommandEffect::Clear),
    SlashCommand::builtin(
        "copy",
        "Copy the last response to the clipboard",
        CommandEffect::Copy,
    ),
    // `/copy`'s sibling: the whole conversation, to the clipboard or a file.
    SlashCommand::builtin(
        "export",
        "Copy or save the conversation as plain text",
        CommandEffect::Export,
    ),
    // `/bug <problem>` files a redacted issue in the project repo — an
    // argument-taking command like `/cd`, so a bare `/bug` is a usage toast.
    // Before `/init` so codex's Init-then-Compact adjacency is kept.
    SlashCommand::builtin(
        "bug",
        "Report a bug — files a redacted GitHub issue",
        CommandEffect::Bug,
    ),
    // Codex says "…with instructions for Codex" — the palette keeps its
    // descriptions concise and product-name-free.
    SlashCommand::builtin(
        "init",
        "Create an AGENTS.md contributor guide",
        CommandEffect::Init,
    ),
    // Codex's wording ("summarize conversation to prevent hitting the
    // context limit") was the palette's longest row; this says the same
    // thing inside the standard 80-column description room.
    SlashCommand::builtin(
        "compact",
        "Summarize the conversation to free up context",
        CommandEffect::Compact,
    ),
    // The window's two commands sit together: the one that frees it, then
    // the one that shows what fills it (`/init` keeps codex's place right
    // before `/compact`).
    SlashCommand::builtin(
        "context",
        "Show what fills the context window",
        CommandEffect::Context,
    ),
    SlashCommand::builtin("resume", "Resume a saved chat", CommandEffect::Resume),
    // The directory the tools run in — codex's session-only cousin of `-C`,
    // and Claude Code's `/cd`: the conversation stays, the work moves. The
    // path is typed as an argument, so the palette row explains, and Enter on
    // it bare answers with the usage line. See `docs/state/change-directory.md`.
    SlashCommand::builtin(
        "cd",
        "Move the session to another working directory",
        CommandEffect::ChangeDirectory,
    ),
    // `/remember <fact>` appends to agent memory — the project file in a
    // repo, the user file with `--global` or outside one. An argument-taking
    // command like `/cd`, so a bare row is a usage toast.
    // `docs/state/agent-memory.md`.
    SlashCommand::builtin(
        "remember",
        "Save a fact to project or user memory",
        CommandEffect::Remember,
    ),
    // The active model's speed tiers list right after this row
    // (`App::commands`).
    SlashCommand::builtin("model", "Switch the active model", CommandEffect::Model),
    SlashCommand::builtin("diff", "Review Git changes", CommandEffect::Diff),
    SlashCommand::builtin(
        "login",
        "Sign in, add an API key, or connect a local model",
        CommandEffect::Login,
    ),
    SlashCommand::builtin(
        "logout",
        "Sign out of an account or remove an API key",
        CommandEffect::Logout,
    ),
    SlashCommand::builtin("settings", "Open settings menu", CommandEffect::Settings),
    SlashCommand::builtin("theme", "Choose the colour theme", CommandEffect::Theme),
    SlashCommand::builtin(
        "spinner",
        "Choose the status spinner style",
        CommandEffect::Spinner,
    ),
    SlashCommand::builtin(
        "hooks",
        "Browse hooks and trust or stop trusting each one",
        CommandEffect::Hooks,
    ),
    SlashCommand::builtin(
        "skills",
        "Browse skills and enable or disable each one",
        CommandEffect::Skills,
    ),
    SlashCommand::builtin(
        "donate",
        "Support the project: links and the X Layer address",
        CommandEffect::Donate,
    ),
    SlashCommand::builtin(
        "secrets",
        "Store credentials the agent uses but never sees",
        CommandEffect::Secrets,
    ),
    SlashCommand::builtin("new", "Start a new conversation", CommandEffect::Clear),
    SlashCommand::builtin(
        "loop",
        "Run a recurring or self-paced loop",
        CommandEffect::Loop,
    ),
    SlashCommand::builtin(
        "goal",
        "Work iteratively toward a goal",
        CommandEffect::Goal,
    ),
    SlashCommand::builtin_with_aliases("quit", &["exit"], "Exit the app", CommandEffect::Quit),
];

/// A category the command page can show. Commands always exists; Skills is
/// only listed when the session has skills to offer, so a fresh install keeps
/// the flat palette it had before.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CommandTab {
    /// Slash commands ([`COMMANDS`] plus the model's speed tiers).
    #[default]
    Commands,
    /// The enabled skills, the same snapshot the `$` picker uses.
    Skills,
}

impl CommandTab {
    /// Every tab, in bar order.
    pub const ALL: [Self; 2] = [Self::Commands, Self::Skills];

    /// The tab bar's label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Commands => "Commands",
            Self::Skills => "Skills",
        }
    }

    const fn index(self) -> usize {
        self as usize
    }
}

/// What one palette row is: a command to run, or a skill to insert.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaletteItem {
    /// A slash command.
    Command(SlashCommand),
    /// An enabled skill; Enter inserts its `$name` mention.
    Skill(zeroth_kernel::skills::SkillMetadata),
}

impl PaletteItem {
    /// The row's sigil, so the two categories stay distinguishable in a
    /// capture and the inserted text is what the composer will read.
    #[must_use]
    pub fn sigil(&self) -> char {
        match self {
            Self::Command(_) => '/',
            Self::Skill(_) => zeroth_kernel::skills::SKILL_MENTION_PREFIX,
        }
    }

    /// The name without its sigil.
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            Self::Command(command) => &command.name,
            Self::Skill(skill) => &skill.name,
        }
    }

    /// The one-line pitch drawn beside the name.
    #[must_use]
    pub fn description(&self) -> &str {
        match self {
            Self::Command(command) => &command.description,
            Self::Skill(skill) => &skill.description,
        }
    }

    /// [`description`](Self::description) in the active language — the command
    /// names never translate, only their one-line pitch
    /// (`src/i18n.rs::command_description`).
    #[must_use]
    pub fn display_description(&self) -> Cow<'_, str> {
        match self {
            Self::Command(command) => zeroth_state::i18n::command_description(&command.name)
                .map_or_else(
                    || Cow::Borrowed(command.description.as_ref()),
                    Cow::Borrowed,
                ),
            Self::Skill(skill) => Cow::Borrowed(skill.description.as_str()),
        }
    }
}

/// The open command page: which tab is active and each tab's own highlight.
/// The matches themselves are derived from the input on demand; only the
/// highlights are stored, **per tab**, so switching can never move the
/// highlight the other tab had. `None` on [`App`] means the page is closed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandMenu {
    /// The tab the rows below the bar come from.
    pub active: CommandTab,
    /// One highlight per [`CommandTab`], in [`CommandTab::ALL`] order.
    selections: [usize; CommandTab::ALL.len()],
}

impl Default for CommandMenu {
    fn default() -> Self {
        Self::new(0)
    }
}

impl CommandMenu {
    /// A page opened on Commands with the given command highlight.
    #[must_use]
    pub fn new(selected: usize) -> Self {
        Self {
            active: CommandTab::Commands,
            selections: [selected, 0],
        }
    }

    /// The active tab's highlighted row.
    #[must_use]
    pub fn selected(&self) -> usize {
        self.selections[self.active.index()]
    }

    pub(super) fn selected_mut(&mut self) -> &mut usize {
        &mut self.selections[self.active.index()]
    }

    /// The highlight the tab remembered, clamped to `matches` rows.
    pub(super) fn clamp(&mut self, tab: CommandTab, matches: usize) {
        self.selections[tab.index()] = self.selections[tab.index()].min(matches.saturating_sub(1));
    }
}

/// The slash-command query in `input`, if it is a **bare command token**: a
/// leading `/` followed by no whitespace (so `/`, `/cl`, `/clear` qualify, but
/// `ask /clear`, `/clear me`, and `/a\nb` do not — a space or newline ends it).
/// `Some("")` for a lone `/` (lists everything).
#[must_use]
pub fn command_query(input: &str) -> Option<&str> {
    let rest = input.strip_prefix('/')?;
    if rest.chars().any(char::is_whitespace) {
        None
    } else {
        Some(rest)
    }
}

/// The rows of `commands` whose name starts with `query` (case-insensitive),
/// in their order — the palette's filter over [`App::commands`], the
/// session's rows with the tier commands spliced in. An empty query matches
/// everything.
#[must_use]
pub fn matching_commands<'a>(commands: &'a [SlashCommand], query: &str) -> Vec<&'a SlashCommand> {
    let q = query.to_lowercase();
    commands.iter().filter(|c| c.matches(&q)).collect()
}
