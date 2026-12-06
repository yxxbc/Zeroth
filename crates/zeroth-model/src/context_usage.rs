//! The vocabulary of the `/context` page: what occupies the window, split by
//! category.
//!
//! Actual counting (`Sources`/`breakdown`) belongs to `zeroth-kernel`; this
//! module only defines the report shape, letting the renderer draw `/context`
//! without pulling in the engine (`docs/architecture/context-usage.md`).

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};

use crate::events::TokenUsage;

/// Accumulated provider usage frames: the number of requests that reported
/// usage together with input, output and cache totals, feeding the page's
/// **Since launch** and **This agent** rows. Only real figures are stored; a
/// backend that reports none (such as the offline dummy) yields an empty
/// ledger rather than an estimate.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UsageLedger {
    /// How many requests reported usage.
    pub requests: u64,
    /// Input tokens across those requests, including cache reads.
    pub input: u64,
    /// Output tokens across those requests.
    pub output: u64,
    /// Input tokens read from the prompt cache.
    pub cached: u64,
    /// Input tokens written into the prompt cache.
    pub cache_write: u64,
}

impl UsageLedger {
    /// Fold a single request's usage frame into the totals.
    pub fn record(&mut self, usage: &TokenUsage) {
        let inc = |total: &mut u64, part: u64| *total = total.saturating_add(part);
        inc(&mut self.requests, 1);
        inc(&mut self.input, usage.input);
        inc(&mut self.output, usage.output);
        inc(&mut self.cached, usage.cached);
        inc(&mut self.cache_write, usage.cache_write);
    }

    /// Fraction of input served from the cache, or `None` while no input has
    /// been reported.
    #[must_use]
    pub fn cache_share(&self) -> Option<f64> {
        share(self.cached, self.input)
    }
}

/// `part` divided by `whole`, or `None` when `whole` is zero.
fn share(part: u64, whole: u64) -> Option<f64> {
    if whole == 0 {
        None
    } else {
        Some(part as f64 / whole as f64)
    }
}

/// Fraction of a single request's input read from cache — the page's
/// **Cache hit** meter. `None` when the frame reports no input at all.
#[must_use]
pub fn cache_share(usage: &TokenUsage) -> Option<f64> {
    share(usage.cached, usage.input)
}

/// One portion of the context window, listed in the order a request carries
/// it: system prompt, tool schemas, the `<system-reminder>` sections, and
/// finally the conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Category {
    /// The backend's system prompt: persona, environment, scratchpad.
    SystemPrompt,
    /// Schemas of the built-in tools.
    SystemTools,
    /// The reminder's `AGENTS.md` instructions.
    ProjectDocs,
    /// The reminder's list of skills.
    Skills,
    /// The reminder's list of subagent types.
    AgentTypes,
    /// The reminder's list of secret names and contexts (never values).
    Secrets,
    /// The derived conversation.
    Messages,
}

impl Category {
    /// All categories in request order.
    pub const ALL: [Self; 7] = [
        Self::SystemPrompt,
        Self::SystemTools,
        Self::ProjectDocs,
        Self::Skills,
        Self::AgentTypes,
        Self::Secrets,
        Self::Messages,
    ];

    /// Label shown in the legend.
    #[must_use]
    pub const fn label(self) -> &'static str {
        use Category::*;
        match self {
            SystemPrompt => "System prompt",
            SystemTools => "System tools",
            ProjectDocs => "Project docs",
            Skills => "Skills",
            AgentTypes => "Agent types",
            Secrets => "Secrets",
            Messages => "Messages",
        }
    }

    /// Singular and plural noun for what a [`Slice::items`] count measures.
    #[must_use]
    pub const fn unit(self) -> (&'static str, &'static str) {
        use Category::*;
        match self {
            SystemPrompt => ("block", "blocks"),
            SystemTools => ("tool", "tools"),
            ProjectDocs => ("file", "files"),
            Skills => ("skill", "skills"),
            AgentTypes => ("type", "types"),
            Secrets => ("secret", "secrets"),
            Messages => ("message", "messages"),
        }
    }
}

/// A labelled token count within one slice: a tool name, a file path, a skill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    /// Identifies the item.
    pub label: String,
    /// Its token cost.
    pub tokens: usize,
}

/// A category's portion of the window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Slice {
    /// Which category this is.
    pub category: Category,
    /// Total tokens in it.
    pub tokens: usize,
    /// Number of things counted in [`Category::unit`]s (tools, files,
    /// messages).
    pub items: usize,
    /// Per-item detail, largest first.
    pub parts: Vec<Part>,
}

/// The full window, grouped by category: every non-empty slice in
/// [`Category::ALL`] order. **Messages** is always present, because an empty
/// conversation is itself worth reporting.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Breakdown {
    /// Non-empty slices, in request order.
    pub slices: Vec<Slice>,
}

impl Breakdown {
    /// Sum of every slice's tokens — the page headline.
    #[must_use]
    pub fn total(&self) -> usize {
        self.slices.iter().map(|slice| slice.tokens).sum()
    }

    /// The slice belonging to `category`, if the window contains one.
    #[must_use]
    pub fn slice(&self, category: Category) -> Option<&Slice> {
        let matches = |slice: &&Slice| slice.category == category;
        self.slices.iter().find(matches)
    }

    /// The category with the most tokens (the one the page opens on); ties
    /// go to the earlier category. `None` only when the breakdown is empty.
    #[must_use]
    pub fn largest(&self) -> Option<Category> {
        self.slices
            .iter()
            .rev()
            .max_by_key(|slice| slice.tokens)
            .map(|slice| slice.category)
    }
}

/// Cached token counts keyed by text, so re-counting an almost unchanged
/// window only estimates the new parts. The page recounts the whole window
/// whenever the conversation advances, and sending every message of a long
/// conversation through the counter each time could stall a frame on each
/// commit in a busy turn. A text is identified by its length and hash while
/// successive passes keep counting it; [`finish_pass`](Self::finish_pass)
/// discards anything the closing pass did not count, so the memo never holds
/// more than two windows' worth of entries.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CountMemo {
    /// Entries counted by the current pass.
    current: HashMap<(usize, u64), usize>,
    /// Entries counted by the previous pass.
    previous: HashMap<(usize, u64), usize>,
}

impl CountMemo {
    /// Token count for `text`: reused when this or the prior pass saw it,
    /// otherwise obtained from `count` and retained for later passes.
    pub fn count(&mut self, text: &str, count: &dyn Fn(&str) -> usize) -> usize {
        let mut hasher = DefaultHasher::new();
        text.hash(&mut hasher);
        let key = (text.len(), hasher.finish());
        if let Some(&tokens) = self.current.get(&key) {
            return tokens;
        }
        let tokens = match self.previous.remove(&key) {
            Some(tokens) => tokens,
            None => count(text),
        };
        self.current.insert(key, tokens);
        tokens
    }

    /// Finish a pass: its entries become reusable, and ones it did not count
    /// are dropped.
    pub fn finish_pass(&mut self) {
        self.previous = std::mem::take(&mut self.current);
    }
}

impl Slice {
    /// Build a slice of `tokens` and sort its parts largest first. The sort
    /// is stable, so equal sizes retain the request's order.
    pub fn of(category: Category, tokens: usize, items: usize, mut parts: Vec<Part>) -> Self {
        parts.retain(|part| part.tokens > 0);
        parts.sort_by_key(|part| std::cmp::Reverse(part.tokens));
        Self {
            category,
            tokens,
            items,
            parts,
        }
    }

    /// Build a slice whose token total is the sum of its parts — used for
    /// tools and messages.
    pub fn summed(category: Category, items: usize, parts: Vec<Part>) -> Self {
        let tokens = parts.iter().map(|part| part.tokens).sum();
        Self::of(category, tokens, items, parts)
    }
}
