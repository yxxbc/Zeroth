//! The [`App`] side of the slash palette: opening/keeping it, the speed-tier
//! rows, selection, and running the highlighted command. The registry and the
//! pure filter live in [`super::registry`].

use super::registry::*;
use crate::app::*;

impl App {
    /// The palette's rows for this session: [`COMMANDS`] with one row per
    /// speed tier the active model lists spliced in **right after `/model`**
    /// — where codex inserts its tier commands, a tier being a fact about
    /// the model just switched to (`docs/providers/fast-mode.md`). Built from
    /// [`App::speed`] on demand rather than stored, so the rows can never
    /// disagree with the state the footer and the next request read; a
    /// built-in's clone is a borrowed pointer copy, so a keystroke's rebuild
    /// costs nothing. A tier whose name leaves no palette token, or whose
    /// name is a listed command's already — a built-in must never be
    /// shadowed, `/model` being the door to everything else — gets no row.
    #[must_use]
    pub fn commands(&self) -> Vec<SlashCommand> {
        let tiers = self
            .speed
            .as_ref()
            .map_or(&[][..], |speed| speed.tiers.as_slice());
        let mut commands: Vec<SlashCommand> = Vec::with_capacity(COMMANDS.len() + tiers.len());
        for command in COMMANDS {
            commands.push(command.clone());
            if command.effect != CommandEffect::Model {
                continue;
            }
            for row in tiers.iter().filter_map(SlashCommand::tier) {
                let taken = |c: &SlashCommand| c.name == row.name;
                if !COMMANDS.iter().any(taken) && !commands.iter().any(taken) {
                    commands.push(row);
                }
            }
        }
        commands
    }

    /// The tabs the page shows: Commands always, Skills only when the
    /// session actually has skills. A one-tab page draws no bar, so a fresh
    /// install looks exactly like the flat palette before tabs existed.
    #[must_use]
    pub fn command_tabs(&self) -> Vec<CommandTab> {
        let mut tabs = vec![CommandTab::Commands];
        if !self.skills.is_empty() {
            tabs.push(CommandTab::Skills);
        }
        tabs
    }

    /// The rows of one tab whose name starts with `query` (case-insensitive),
    /// in source order. Each tab filters **its own** source; the shared query
    /// is re-interpreted, never carried across as a result.
    #[must_use]
    pub fn palette_matches(&self, tab: CommandTab, query: &str) -> Vec<PaletteItem> {
        match tab {
            CommandTab::Commands => matching_commands(&self.commands(), query)
                .into_iter()
                .cloned()
                .map(PaletteItem::Command)
                .collect(),
            CommandTab::Skills => {
                let q = query.to_lowercase();
                self.skills
                    .iter()
                    .filter(|skill| skill.name.to_lowercase().starts_with(&q))
                    .cloned()
                    .map(PaletteItem::Skill)
                    .collect()
            }
        }
    }

    /// The active tab's rows for the current query.
    #[must_use]
    pub fn palette_items(&self) -> Vec<PaletteItem> {
        let (Some(menu), Some(query)) = (
            self.command_menu.as_ref(),
            command_query(self.editor.input.text()),
        ) else {
            return Vec::new();
        };
        self.palette_matches(menu.active, query)
    }

    /// Re-derive the palette after an edit. Opens it when the input *becomes* a
    /// command token, clamps each tab's highlight when the filter narrows, and
    /// closes it when the input stops being a command token. The `had_query`
    /// flag (the state *before* the edit) makes Esc sticky: once dismissed,
    /// editing within the same token won't reopen the palette — only leaving
    /// and re-entering command mode (a None→Some transition) does.
    pub(crate) fn refresh_command_menu(&mut self, had_query: bool) {
        // In shell mode the whole draft is a literal command — a leading `/`
        // there (e.g. `!/usr/bin/env`) is a path, never the palette.
        if self.shell_mode {
            self.command_menu = None;
            return;
        }

        let Some(query) = command_query(self.editor.input.text()) else {
            self.command_menu = None;
            return;
        };
        let tabs = self.command_tabs();
        let matches: Vec<(CommandTab, usize)> = tabs
            .iter()
            .map(|tab| (*tab, self.palette_matches(*tab, query).len()))
            .collect();
        let Some(mut menu) = self.command_menu.take() else {
            if had_query {
                return; // dismissed earlier in this token → stay closed
            }
            self.command_menu = Some(CommandMenu::new(0));
            return;
        };
        // Skills can disappear under an open page (a mid-session rescan);
        // Commands always exists, so this is the only fallback needed.
        if !tabs.contains(&menu.active) {
            menu.active = CommandTab::Commands;
        }
        for (tab, count) in matches {
            menu.clamp(tab, count);
        }
        self.command_menu = Some(menu);
    }

    /// Move the active tab's highlight one step over its current matches,
    /// wrapping at the ends (`wrap_step` — ↓ past the last row comes back to
    /// the first, ↑ from the first to the last). The other tab's highlight is
    /// untouched.
    pub(crate) fn move_command_selection(&mut self, delta: isize) {
        let Some(query) = command_query(self.editor.input.text()) else {
            return;
        };
        let Some(menu) = &self.command_menu else {
            return;
        };
        let tab = menu.active;
        let matches = self.palette_matches(tab, query).len();
        let menu = self.command_menu.as_mut().expect("checked above");
        let selected = wrap_step(menu.selected(), matches, delta);
        *menu.selected_mut() = selected;
    }

    /// Cycle the page's tabs, keeping each tab's own highlight. A no-op when
    /// there is only one tab, so the plain-Tab arm never fires for a page that
    /// has nothing to switch to.
    pub(crate) fn cycle_command_tab(&mut self, delta: isize) {
        let Some(query) = command_query(self.editor.input.text()) else {
            return;
        };
        let tabs = self.command_tabs();
        if tabs.len() < 2 {
            return;
        }
        let Some(menu) = &self.command_menu else {
            return;
        };
        let current = tabs.iter().position(|tab| *tab == menu.active).unwrap_or(0);
        let next = tabs[(current as isize + delta).rem_euclid(tabs.len() as isize) as usize];
        if next == menu.active {
            return;
        }
        // One immutable pass first: switching must not run or mutate a row,
        // only repaint the other list (the isolation contract).
        let matches = self.palette_matches(next, query).len();
        if let Some(menu) = &mut self.command_menu {
            menu.active = next;
            menu.clamp(next, matches);
        }
    }

    /// The row highlighted in the active tab, if one is. The page is open and
    /// the query matches at least one row; commands are returned as their own
    /// copy since a tier row is built per call ([`App::commands`]).
    #[must_use]
    pub fn highlighted_palette_item(&self) -> Option<PaletteItem> {
        let menu = self.command_menu.as_ref()?;
        let query = command_query(self.editor.input.text())?;
        self.palette_matches(menu.active, query)
            .into_iter()
            .nth(menu.selected())
    }

    /// The highlighted **command**, or `None` on the Skills tab. Kept for the
    /// call sites that mean "a command is about to run"; Enter uses
    /// [`highlighted_palette_item`](Self::highlighted_palette_item) so a skill
    /// row can insert its mention.
    #[must_use]
    pub fn highlighted_command(&self) -> Option<SlashCommand> {
        match self.highlighted_palette_item()? {
            PaletteItem::Command(command) => Some(command),
            PaletteItem::Skill(_) => None,
        }
    }

    /// Run the highlighted row: consume the input and close the page. A
    /// command dispatches its effect as an [`Action`]; a skill leaves its
    /// `$name` mention in the composer for the model to load (the `$` picker's
    /// own contract), so it returns [`Action::None`].
    pub(crate) fn run_selected_command(&mut self) -> Action {
        let Some(item) = self.highlighted_palette_item() else {
            return Action::None;
        };
        self.editor.input.clear();
        self.command_menu = None;
        let cmd = match item {
            PaletteItem::Command(cmd) => cmd,
            PaletteItem::Skill(skill) => {
                self.editor.input.set_text(&format!(
                    "{}{} ",
                    zeroth_kernel::skills::SKILL_MENTION_PREFIX,
                    skill.name
                ));
                return Action::None;
            }
        };
        let effect = cmd.effect;
        match effect {
            CommandEffect::Diff => Action::OpenDiffReview,
            CommandEffect::Clear => {
                self.clear_conversation();
                Action::Clear
            }
            CommandEffect::Copy => match self.last_assistant_text() {
                Some(text) => Action::Copy(text),
                // Nothing to copy yet is /export's and /compact's empty case —
                // a soft rejection, never a red failure. docs/ui/toast.md.
                None => Action::Toast(COPY_EMPTY_NOTICE.to_string()),
            },
            CommandEffect::Export => {
                // /export works mid-turn like /donate: a read-only page that
                // only replaces the composer, over two const rows — nothing
                // to fetch, so the pure open happens right here. An empty
                // conversation has nothing to export (the /compact rule):
                // a toast, never an empty file. docs/ui/export.md.
                if self.export_available() {
                    self.open_export_picker();
                    Action::OpenExportPicker
                } else {
                    Action::Toast(EXPORT_EMPTY_NOTICE.to_string())
                }
            }
            CommandEffect::Context => {
                // /context works mid-turn like /donate: a read-only page that
                // only replaces the composer. The pure open counts what App
                // holds right here; the boundary then hands it the tool set
                // the backend sends and keeps it live (docs/architecture/context-usage.md).
                self.open_context_usage();
                Action::OpenContextUsage
            }
            CommandEffect::Init => {
                // Codex's /init is submit_user_message(INIT_PROMPT): the canned
                // prompt rides the normal Submit → start_turn path — echoed as
                // the user ❯ message, recorded, checkpointed — and the model's
                // tool loop generates AGENTS.md. Trimmed because the file's
                // final newline would wrap into an empty last line that
                // message_lines pads into a stray full-width dark row under
                // the ❯ cell (codex trims the same way at render time). Mid-turn
                // it is disabled like /compact (codex's available_during_task =
                // false); the ↑ recall history is untouched (the user typed
                // "/init", not the prompt). See docs/state/init.md.
                if self.turn_active() {
                    Action::Toast(INIT_BUSY_NOTICE.to_string())
                } else {
                    Action::Submit(INIT_PROMPT.trim_end().to_string())
                }
            }
            CommandEffect::Compact => {
                // Codex disables /compact while a task runs (the summarize
                // request would race the stream over the same history); the
                // rejection is a transient toast like /resume's. An empty
                // derived context has nothing to summarize. See
                // docs/architecture/compact.md / docs/ui/toast.md.
                if self.turn_active() {
                    Action::Toast(COMPACT_BUSY_NOTICE.to_string())
                } else if !zeroth_context::derives_conversation(&self.conversation.history) {
                    Action::Toast(COMPACT_EMPTY_NOTICE.to_string())
                } else {
                    Action::Compact
                }
            }
            CommandEffect::Resume => {
                // Codex blocks /resume while a task runs (it swaps the whole
                // conversation, racing the stream); the rejection is a transient
                // toast. Idle, the *loop* scans the sessions dir and opens the
                // picker. See docs/state/resume.md / docs/ui/toast.md.
                if self.turn_active() {
                    Action::Toast(RESUME_BUSY_NOTICE.to_string())
                } else {
                    Action::OpenResumePicker
                }
            }
            CommandEffect::Model => {
                // /model works mid-turn: it only replaces the composer with the
                // inline picker, never the running turn (which streams on its own
                // thread). Selecting rebinds only the *next* turn's backend. The
                // *loop* fetches the model list. See docs/providers/llm.md / docs/ui/toast.md.
                Action::OpenModelPicker
            }
            CommandEffect::ServiceTier(tier) => {
                // A tier's command works mid-turn like Ctrl+T: the pure state
                // toggles at once and the *loop* rebinds only the next turn's
                // backend, persists, and toasts (docs/providers/fast-mode.md). The row
                // exists only while the model lists the tier, so there is no
                // "unsupported" case to explain.
                self.toggle_speed_tier(&tier)
            }
            CommandEffect::Login => {
                // /login works mid-turn like /model — saving a key never touches
                // the running turn. The *loop* builds the provider choices and
                // opens the onboarding inline. See docs/providers/llm.md / docs/ui/toast.md.
                Action::OpenKeyOnboarding
            }
            CommandEffect::Logout => Action::OpenLogout,
            CommandEffect::Settings => {
                // /settings works mid-turn for the same reason: it replaces
                // only the composer, and a change that rebuilds the backend
                // rebinds the *next* turn (the running one streams on its own
                // thread). See docs/state/settings.md.
                Action::OpenSettings
            }
            CommandEffect::Hooks => {
                // /hooks works mid-turn too — a read-only browse of the
                // hooks config touches nothing running. The *loop* digests
                // the runner's parsed hooks.json into the overview and opens
                // the menu (the /resume data-injection seam). See
                // docs/tools/hooks-menu.md.
                Action::OpenHooksMenu
            }
            CommandEffect::Skills => {
                // /skills works mid-turn too — browsing and toggling touch
                // nothing running; a change binds the next turn's request.
                // The *loop* takes the registry's snapshot and opens the menu
                // over it, so the rows can never disagree with what the model
                // is offered. docs/tools/skills.md.
                Action::OpenSkillsMenu
            }
            CommandEffect::Theme => {
                // /theme works mid-turn like /mascot: it only replaces the
                // composer, and a switch purge-rebuilds the screen in the new
                // palette without touching the running turn. The catalog is
                // a const — nothing to fetch, so the pure open happens right
                // here. docs/ui/theme.md.
                self.open_theme_picker();
                Action::OpenThemePicker
            }
            CommandEffect::Spinner => {
                // /spinner works mid-turn like /mascot: it only replaces the
                // composer, and the switch reaches the running turn's status
                // line on the very next frame. The catalog is a const —
                // nothing to fetch, so the pure open happens right here.
                // docs/ui/spinner.md.
                self.open_spinner_picker();
                Action::OpenSpinnerPicker
            }
            CommandEffect::Donate => {
                // /donate works mid-turn like /hooks: a read-only page that
                // only replaces the composer. The catalog is a const —
                // nothing to fetch, so the pure open happens right here.
                // docs/ui/donate.md.
                self.open_donate_picker();
                Action::OpenDonatePicker
            }
            CommandEffect::Secrets => {
                // /secrets works mid-turn like /skills: the page only
                // replaces the composer, and a save reaches the next tool
                // call through the shared store. The pure open happens here;
                // the *loop* reloads the file and injects what the page may
                // know. docs/state/secrets.md.
                self.open_secrets_page();
                Action::OpenSecretsPage
            }
            CommandEffect::ChangeDirectory => Action::Toast(CD_USAGE_NOTICE.to_string()),
            // A bare `/remember` (from the palette) has no fact to record — the usage
            // line; the real path is `/remember <fact>` typed with args
            // (`try_slash_command_input`). See docs/state/agent-memory.md.
            CommandEffect::Remember => Action::Toast(REMEMBER_USAGE_NOTICE.to_string()),
            // A bare `/bug` (from the palette) has no problem to file — the
            // usage line; the real path is `/bug <problem>` typed with args
            // (`try_slash_command_input`). See docs/state/bug.md.
            CommandEffect::Bug => Action::Toast(BUG_USAGE_NOTICE.to_string()),
            CommandEffect::Quit => Action::Quit,
            CommandEffect::Loop => Action::Loop(LoopCommand::Autonomous),
            CommandEffect::Goal => Action::Goal(GoalCommand::Help),
        }
    }

    /// Parse direct `/loop ...`, `/goal ...`, or `/new` submissions when Enter
    /// is pressed with arguments (where the slash palette has closed).
    pub(crate) fn try_slash_command_input(&mut self) -> Option<Action> {
        let raw = self.editor.input.text().trim();
        let (cmd, rest) = match raw.find(char::is_whitespace) {
            Some(idx) => (&raw[..idx], raw[idx..].trim()),
            None => (raw, ""),
        };
        let action = match cmd {
            "/loop" => Action::Loop(parse_loop_command(rest)),
            "/goal" => Action::Goal(parse_goal_command(rest)),
            // Mid-turn the move is refused like /resume: a running turn's tools
            // are resolved on the backend thread on its own schedule, and half
            // a turn in one directory and half in another is never what the
            // user meant (docs/state/change-directory.md).
            "/cd" if !rest.is_empty() => {
                if self.turn_active() {
                    Action::Toast(CD_BUSY_NOTICE.to_string())
                } else {
                    Action::ChangeDirectory(rest.to_string())
                }
            }
            "/cd" => Action::Toast(CD_USAGE_NOTICE.to_string()),
            // `/remember [--global] <fact>` — the fact is appended to memory
            // at the boundary (the pure check ran, so only what can be a
            // durable fact gets this far). Mid-turn is fine: memory is not
            // part of the running turn's request, and the next turn reads it.
            // See docs/state/agent-memory.md.
            "/remember" if !rest.is_empty() => {
                let (scope, fact) = match rest.strip_prefix("--global ") {
                    Some(fact) => (Some(zeroth_kernel::agent_memory::Scope::User), fact.trim()),
                    None => (None, rest.trim()),
                };
                match zeroth_kernel::agent_memory::check_entry(fact) {
                    Ok(fact) => Action::Remember(scope, fact.to_string()),
                    Err(refusal) => Action::Toast(refusal.reason().to_string()),
                }
            }
            "/remember" => Action::Toast(REMEMBER_USAGE_NOTICE.to_string()),
            "/bug" if !rest.is_empty() => {
                if self.turn_active() {
                    Action::Toast(BUG_BUSY_NOTICE.to_string())
                } else {
                    self.last_bug_report = Some(rest.to_string());
                    Action::Submit(bug_prompt(rest))
                }
            }
            "/bug" => Action::Toast(BUG_USAGE_NOTICE.to_string()),
            "/new" if rest.is_empty() => {
                self.clear_conversation();
                Action::Clear
            }
            _ => return None,
        };
        let taken = self.take_input();
        self.overlays.file_search = None;
        self.overlays.skill_picker = None;
        self.composer.input_history.record(&taken);
        Some(action)
    }
}
