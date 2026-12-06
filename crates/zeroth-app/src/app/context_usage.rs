//! The `/context` page: a per-category account of what occupies the context
//! window, together with the requests' usage numbers the provider reported.
//! Architecture notes live in `docs/architecture/context-usage.md`.
//!
//! Like its `/donate` sibling it replaces the composer, takes no typed input,
//! and hides the hardware cursor while its seat sits on the highlighted `❯`;
//! the page owns every key while it is open. The numbers come from the pure
//! [`zeroth_kernel::context_usage`] core. It stays live: the loop bottom
//! refreshes it through [`App::refresh_context_usage`], and the count is
//! repeated only after one of its inputs has actually changed.

use std::cell::RefCell;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

use super::compact::auto_compact_threshold;
use super::*;
use crate::app::IMAGE_INPUT_TOKENS;
use zeroth_kernel::context_usage::Sources;
use zeroth_model::context::ToolDefinition;
use zeroth_model::context_usage::{Breakdown, Category, CountMemo, UsageLedger};
use zeroth_model::events::TokenUsage;

/// A legend entry: either something the window contains or one of the two
/// entries describing the room that remains.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ContextUsageRow {
    /// A category of content held by the window.
    Slice(Category),
    /// Space remaining until auto-compaction triggers — or until the window
    /// is full when auto-compaction is disabled.
    Free,
    /// The buffer past the auto-compaction point that a session never uses.
    AutoCompact,
}

/// State of the open `/context` page; [`App`] holds `None` while it is shut.
#[derive(Debug, Clone, PartialEq)]
pub struct ContextUsagePage {
    /// Which legend entry is highlighted, identified by kind rather than by
    /// position, so inserting a category above it (when an MCP server
    /// connects, say) does not move the highlight. It stays on the biggest
    /// category until the user moves it.
    pub selected: ContextUsageRow,
    /// The counted contents of the window. [`refresh_context_usage`]
    /// recomputes it whenever one of its inputs changes.
    ///
    /// [`refresh_context_usage`]: App::refresh_context_usage
    pub breakdown: Breakdown,
    /// The input fingerprint behind [`breakdown`](Self::breakdown).
    signature: u64,
    /// Whether the user has moved the highlight. Until they do, every recount
    /// returns it to the largest category; the page counts once as it opens,
    /// and the tool set arriving just afterwards may change which category
    /// that is.
    chosen: bool,
    /// Token counts from the previous pass, kept so a recount only estimates
    /// newly added text. Re-tokenizing an entire long conversation at each
    /// commit made a busy turn stall for a frame.
    memo: CountMemo,
}

impl ContextUsagePage {
    /// The entry to highlight initially, and the fallback afterwards: the
    /// biggest category (the direct answer to "what is using my context?"),
    /// or messages when the window is empty.
    fn largest_row(&self) -> ContextUsageRow {
        ContextUsageRow::Slice(self.breakdown.largest().unwrap_or(Category::Messages))
    }
}

impl App {
    /// Opens `/context` for the conversation on screen, counting it now and
    /// highlighting its biggest category. This also dismisses any `?` band,
    /// command palette or picker band, since the page takes over the composer
    /// they use — the usual rule for opening a picker.
    pub fn open_context_usage(&mut self) {
        self.shortcuts_open = false;
        self.command_menu = None;
        self.overlays.file_search = None;
        self.overlays.skill_picker = None;
        self.composer.backtrack = Backtrack::default();

        let mut memo = CountMemo::default();
        let breakdown = self.count_context_window(&mut memo);
        let mut page = ContextUsagePage {
            selected: ContextUsageRow::Slice(Category::Messages),
            breakdown,
            signature: self.context_usage_signature(),
            chosen: false,
            memo,
        };
        page.selected = page.largest_row();
        self.menus.context_usage = Some(page);
    }

    /// Closes the page (Esc or Ctrl+C), giving the composer back. The view is
    /// unchanged: this was never an overlay.
    pub fn close_context_usage(&mut self) {
        self.menus.context_usage = None;
    }

    /// Recounts the open page once its inputs differ from those it was
    /// counted from — conversation, system prompt, reminder inputs, tool set,
    /// or the conversation being viewed — and keeps the highlight on an entry
    /// that still exists: the biggest category until the user moves it, their
    /// own choice afterwards. When nothing changed this costs a few hashes
    /// and comparisons; the loop bottom calls it on every iteration while the
    /// page is open.
    pub fn refresh_context_usage(&mut self) {
        let Some(previous) = self.menus.context_usage.as_ref().map(|page| page.signature) else {
            return;
        };

        let current = self.context_usage_signature();
        if previous != current {
            let mut memo = self
                .menus
                .context_usage
                .as_mut()
                .map(|page| std::mem::take(&mut page.memo))
                .unwrap_or_default();
            let breakdown = self.count_context_window(&mut memo);
            if let Some(page) = self.menus.context_usage.as_mut() {
                page.breakdown = breakdown;
                page.signature = current;
                page.memo = memo;
            }
        }

        let rows = self.context_usage_rows();
        if let Some(page) = self.menus.context_usage.as_mut()
            && (!page.chosen || !rows.contains(&page.selected))
        {
            page.selected = page.largest_row();
        }
    }

    /// The page's legend, in request order: one entry per category the window
    /// contains, then — if the window size is known — the free space, plus
    /// the auto-compact headroom when the shown conversation compacts itself.
    /// Returns an empty list while the page is closed.
    #[must_use]
    pub fn context_usage_rows(&self) -> Vec<ContextUsageRow> {
        let Some(page) = self.menus.context_usage.as_ref() else {
            return Vec::new();
        };
        let mut rows: Vec<_> = page
            .breakdown
            .slices
            .iter()
            .map(|slice| ContextUsageRow::Slice(slice.category))
            .collect();
        if self.context_usage_window().is_some() {
            rows.push(ContextUsageRow::Free);
            if self.context_usage_threshold().is_some() {
                rows.push(ContextUsageRow::AutoCompact);
            }
        }
        rows
    }

    /// Size of the window for the conversation on screen: inside a subagent's
    /// session view, that agent model's window; otherwise the session's. This
    /// is the denominator of the footer gauge
    /// (`docs/agents/agent-context-gauge.md`).
    #[must_use]
    pub fn context_usage_window(&self) -> Option<u64> {
        if self.viewed_agent().is_some() {
            self.context.agent_context_window
        } else {
            self.context.context_window
        }
    }

    /// The token count at which the shown conversation compacts itself, if it
    /// does: the main session's threshold, provided the `/settings` **Auto
    /// compact** option is enabled and the window size is known. Subagents
    /// never compact (`docs/architecture/compact.md`).
    #[must_use]
    pub fn context_usage_threshold(&self) -> Option<u64> {
        if self.viewed_agent().is_some() || !self.settings.auto_compact {
            return None;
        }
        self.context.context_window.map(auto_compact_threshold)
    }

    /// Installs the tool set that the main session will offer on its next
    /// request (obtained from `ReplySource::tool_definitions` at each loop
    /// bottom). Getting the same set in a new handle is not a change, so the
    /// boundary may pull as often as it likes; a genuinely different set
    /// changes the page signature, and the context gauge re-reads the context
    /// with that set's estimate included — every request, including the first,
    /// carries the schemas (`docs/architecture/token-estimate.md`).
    pub fn set_tool_definitions(&mut self, tools: Arc<[ToolDefinition]>) {
        let unchanged = Arc::ptr_eq(&self.context.tool_definitions, &tools)
            || *self.context.tool_definitions == *tools;
        if unchanged {
            return;
        }
        self.context.tool_definitions = tools;
        self.context.tools_estimate = self
            .context
            .tool_definitions
            .iter()
            .map(|tool| u64::try_from(count_tokens(&tool.schema)).unwrap_or(u64::MAX))
            .fold(0, u64::saturating_add);
        self.context.tool_definitions_revision += 1;
        // The last report was based on the previous set, so estimate anew.
        self.context.context_base_at = None;
        self.context.context_synced = None;
    }

    /// Installs the tool set offered to the **viewed** subagent's type
    /// (obtained from `ReplySource::agent_tool_definitions`); this feeds that
    /// agent's own session-view page.
    pub fn set_agent_tool_definitions(&mut self, tools: Arc<[ToolDefinition]>) {
        let unchanged = Arc::ptr_eq(&self.context.agent_tool_definitions, &tools)
            || *self.context.agent_tool_definitions == *tools;
        if unchanged {
            return;
        }
        self.context.agent_tool_definitions = tools;
        self.context.tool_definitions_revision += 1;
    }

    /// The most recent usage frame of the main session, shown as the page's
    /// **Last request** (a subagent carries its own in
    /// [`zeroth_kernel::agents::AgentRun::last_usage`]).
    #[must_use]
    pub const fn last_usage(&self) -> Option<TokenUsage> {
        self.context.last_usage
    }

    /// All usage frames accumulated since launch — main session and every
    /// subagent — backing the page's **Since launch** row.
    #[must_use]
    pub const fn usage_since_launch(&self) -> UsageLedger {
        self.usage_since_launch
    }

    /// Counts the window of the conversation on screen
    /// ([`zeroth_kernel::context_usage::breakdown`]): what the next request
    /// will carry — system prompt, tools, the `<system-reminder>` that opens
    /// the derived context, and the derived messages. Within a subagent's
    /// session view it counts that agent's own prompt, type-specific tools,
    /// briefing and transcript. Text seen by the previous pass is reused from
    /// `memo`, so only new text gets tokenized.
    fn count_context_window(&self, memo: &mut CountMemo) -> Breakdown {
        let memo = RefCell::new(memo);
        // Measured in the provider's tokens, matching the footer gauge: the
        // correction learned from its usage reports
        // (docs/architecture/token-estimate.md). It is applied outside the
        // memo, which continues to hold raw estimates, so new calibration
        // never forces re-tokenization.
        let calibration = self.context_calibration();
        let count = |text: &str| {
            let raw = memo.borrow_mut().count(text, &count_tokens);
            calibration.correct_count(raw)
        };

        let breakdown = if let Some(run) = self.viewed_agent() {
            let (messages, origins) =
                zeroth_context::context_messages_with_origins(&run.history);
            let sources = Sources {
                system_prompt: self.agent_system_prompt.as_deref(),
                tools: &self.context.agent_tool_definitions,
                reminder: self.agent_system_reminder.as_deref(),
                instructions: None,
                messages: &messages,
                origins: &origins,
                image_tokens: IMAGE_INPUT_TOKENS,
            };
            zeroth_kernel::context_usage::breakdown(&sources, &count)
        } else {
            // One block, assembled from these two inputs in this order by
            // `context::context_messages_full`.
            let reminder = zeroth_state::reminder::reminder_message(&[
                self.user_instructions.as_deref().unwrap_or_default(),
                self.listings.as_deref().unwrap_or_default(),
            ]);
            let (messages, origins) =
                zeroth_context::context_messages_with_origins(&self.conversation.history);
            let sources = Sources {
                system_prompt: self.system_prompt.as_deref(),
                tools: &self.context.tool_definitions,
                reminder: Some(&reminder),
                instructions: self.user_instructions.as_deref(),
                messages: &messages,
                origins: &origins,
                image_tokens: IMAGE_INPUT_TOKENS,
            };
            zeroth_kernel::context_usage::breakdown(&sources, &count)
        };

        memo.borrow_mut().finish_pass();
        breakdown
    }

    /// A hash of everything [`count_context_window`](Self::count_context_window)
    /// consumes: the conversation's identity — `(generation, length)` of the
    /// main history, whose committed items are immutable and only ever
    /// appended — or, in a session view, the agent id with its transcript
    /// length, plus the surrounding prompt texts and the tool-set revision.
    fn context_usage_signature(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        self.context.tool_definitions_revision.hash(&mut hasher);
        self.context_calibration()
            .ratio_permille()
            .hash(&mut hasher);

        if let Some(run) = self.viewed_agent() {
            run.id.hash(&mut hasher);
            run.history.len().hash(&mut hasher);
            self.agent_system_prompt.hash(&mut hasher);
            self.agent_system_reminder.hash(&mut hasher);
        } else {
            self.conversation.history_generation.hash(&mut hasher);
            self.conversation.history.len().hash(&mut hasher);
            self.system_prompt.hash(&mut hasher);
            self.user_instructions.hash(&mut hasher);
            self.listings.hash(&mut hasher);
        }

        hasher.finish()
    }

    /// Handles keys while `/context` is open, following the `/donate` grammar
    /// but without copy actions. Every key is routed here from the top of
    /// [`on_key`]: ↑/↓ step the highlight and wrap at either end, Home/End
    /// jump to the ends, and Esc or Ctrl+C close the page. Ctrl+D and Ctrl+O
    /// are forwarded to the two read-only overlays they open — those show the
    /// data being measured, and the page remains behind them, just as it
    /// waits behind a permission prompt.
    ///
    /// [`on_key`]: App::on_key
    pub(super) fn on_key_context_usage(&mut self, key: KeyEvent) -> Action {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            // Ctrl+C closes rather than quits, as every picker here does.
            self.close_context_usage();
            return Action::CloseContextUsage;
        }
        if let Some(action) = self.on_key_overlay_toggle(key) {
            return action;
        }

        let rows = self.context_usage_rows();
        let Some(page) = self.menus.context_usage.as_mut() else {
            return Action::None;
        };
        let at = rows
            .iter()
            .position(|row| *row == page.selected)
            .unwrap_or(0);
        let relative = |delta| rows.get(wrap_step(at, rows.len(), delta)).copied();

        let target = match key.code {
            KeyCode::Up => relative(-1),
            KeyCode::Down => relative(1),
            KeyCode::Home => rows.first().copied(),
            KeyCode::End => rows.last().copied(),
            KeyCode::Esc => {
                self.close_context_usage();
                return Action::CloseContextUsage;
            }
            _ => None,
        };
        if let Some(row) = target {
            page.selected = row;
            page.chosen = true;
        }
        Action::None
    }
}
