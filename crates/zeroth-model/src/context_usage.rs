//! What fills the context window, counted — the page's vocabulary.
//!
//! The counting itself (`Sources`/`breakdown`) stays in `zeroth-kernel`; the
//! report shape lives here so the renderer can draw `/context` without
//! depending on the engine (`docs/architecture/context-usage.md`).

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};

use crate::events::TokenUsage;

/// The provider's usage frames, summed: how many requests reported one, and
/// their input, output and cache figures — the page's **Since launch** and
/// **This agent** rows. Real numbers only: a backend that reports no usage
/// (the offline dummy) leaves it empty rather than estimated.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UsageLedger {
    /// Requests that reported usage.
    pub requests: u64,
    /// Their input tokens, cache reads included.
    pub input: u64,
    /// Their output tokens.
    pub output: u64,
    /// The input tokens served from the prompt cache.
    pub cached: u64,
    /// The input tokens written to the prompt cache.
    pub cache_write: u64,
}

impl UsageLedger {
    /// Add one request's usage frame.
    pub fn record(&mut self, usage: &TokenUsage) {
        self.requests = self.requests.saturating_add(1);
        self.input = self.input.saturating_add(usage.input);
        self.output = self.output.saturating_add(usage.output);
        self.cached = self.cached.saturating_add(usage.cached);
        self.cache_write = self.cache_write.saturating_add(usage.cache_write);
    }

    /// The share of all input that was a cache read, `None` before any input
    /// was reported.
    #[must_use]
    pub fn cache_share(&self) -> Option<f64> {
        share(self.cached, self.input)
    }
}

/// `part` over `whole`, `None` for an empty whole.
fn share(part: u64, whole: u64) -> Option<f64> {
    (whole > 0).then(|| part as f64 / whole as f64)
}

/// The share of one request's input that was a cache read — the page's
/// **Cache hit** meter — `None` for a frame reporting no input.
#[must_use]
pub fn cache_share(usage: &TokenUsage) -> Option<f64> {
    share(usage.cached, usage.input)
}

/// What a slice of the context window holds, in the order a request carries
/// them: the system prompt, the tools, the `<system-reminder>`'s sections,
/// then the conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Category {
    /// The backend's system prompt — persona, environment, scratchpad.
    SystemPrompt,
    /// The built-in tool schemas.
    SystemTools,
    /// The reminder's `AGENTS.md` instructions section.
    ProjectDocs,
    /// The reminder's skills listing.
    Skills,
    /// The reminder's subagent-type listing.
    AgentTypes,
    /// The reminder's secrets listing — names and context, never a value.
    Secrets,
    /// The derived conversation.
    Messages,
}

impl Category {
    /// Every category, in the order the request carries them.
    pub const ALL: [Self; 7] = [
        Self::SystemPrompt,
        Self::SystemTools,
        Self::ProjectDocs,
        Self::Skills,
        Self::AgentTypes,
        Self::Secrets,
        Self::Messages,
    ];

    /// The legend's label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::SystemPrompt => "System prompt",
            Self::SystemTools => "System tools",
            Self::ProjectDocs => "Project docs",
            Self::Skills => "Skills",
            Self::AgentTypes => "Agent types",
            Self::Secrets => "Secrets",
            Self::Messages => "Messages",
        }
    }

    /// The noun a slice's [`items`](Slice::items) are counted in — singular,
    /// then plural.
    #[must_use]
    pub const fn unit(self) -> (&'static str, &'static str) {
        match self {
            Self::SystemPrompt => ("block", "blocks"),
            Self::SystemTools => ("tool", "tools"),
            Self::ProjectDocs => ("file", "files"),
            Self::Skills => ("skill", "skills"),
            Self::AgentTypes => ("type", "types"),
            Self::Secrets => ("secret", "secrets"),
            Self::Messages => ("message", "messages"),
        }
    }
}

/// One row of a slice's detail: a label and its tokens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    /// What it is — a tool's wire name, a file's path, a skill's name.
    pub label: String,
    /// What it costs.
    pub tokens: usize,
}

/// One category's share of the window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Slice {
    /// Which category.
    pub category: Category,
    /// Its tokens.
    pub tokens: usize,
    /// How many things it holds, in [`Category::unit`]s — the tools, the
    /// files, the messages.
    pub items: usize,
    /// Its breakdown, largest first.
    pub parts: Vec<Part>,
}

/// The whole window, by category: the slices that hold anything, in
/// [`Category::ALL`] order — **Messages** always among them, since an empty
/// conversation is a fact worth stating.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Breakdown {
    /// The non-empty slices, in request order.
    pub slices: Vec<Slice>,
}

impl Breakdown {
    /// Every slice's tokens, summed — the page's headline.
    #[must_use]
    pub fn total(&self) -> usize {
        self.slices.iter().map(|slice| slice.tokens).sum()
    }

    /// The slice for `category`, when the window holds any.
    #[must_use]
    pub fn slice(&self, category: Category) -> Option<&Slice> {
        self.slices.iter().find(|slice| slice.category == category)
    }

    /// The category holding the most tokens — what the page opens on, the
    /// earlier one on a tie. `None` only for an empty breakdown.
    #[must_use]
    pub fn largest(&self) -> Option<Category> {
        self.slices
            .iter()
            .rev()
            .max_by_key(|slice| slice.tokens)
            .map(|slice| slice.category)
    }
}

/// Token counts remembered by text, so re-counting a window that mostly did
/// not change estimates only what is new. The page re-counts the whole
/// window each time the conversation moves, and putting a long
/// conversation's every message through the counter again would stall a
/// frame on each commit of a busy turn. A text is known by its length and
/// hash for as long as the passes keep counting it:
/// [`finish_pass`](Self::finish_pass) forgets whatever the pass it closes
/// did not count, so the memo never holds more than two windows' entries.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CountMemo {
    /// What the pass in progress has counted.
    current: HashMap<(usize, u64), usize>,
    /// What the last finished pass counted.
    previous: HashMap<(usize, u64), usize>,
}

impl CountMemo {
    /// `text`'s tokens: remembered when this pass or the last one counted
    /// it, else `count`'s answer, remembered from now on.
    pub fn count(&mut self, text: &str, count: &dyn Fn(&str) -> usize) -> usize {
        let mut hasher = DefaultHasher::new();
        text.hash(&mut hasher);
        let key = (text.len(), hasher.finish());
        if let Some(&tokens) = self.current.get(&key) {
            return tokens;
        }
        let tokens = self.previous.remove(&key).unwrap_or_else(|| count(text));
        self.current.insert(key, tokens);
        tokens
    }

    /// Close a pass: what it counted is what the next one may reuse, and
    /// whatever it did not count is forgotten.
    pub fn finish_pass(&mut self) {
        self.previous = std::mem::take(&mut self.current);
    }
}

impl Slice {
    /// A slice of `tokens`, its parts sorted largest first (a stable sort, so
    /// ties keep the order the request carries them in).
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

    /// A slice whose tokens are exactly its parts' — the tools, the messages.
    pub fn summed(category: Category, items: usize, parts: Vec<Part>) -> Self {
        let tokens = parts.iter().map(|part| part.tokens).sum();
        Self::of(category, tokens, items, parts)
    }
}
