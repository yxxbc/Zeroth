//! The inline `/model` picker: the per-provider model load, its search query,
//! and the selection. See `docs/providers/llm.md`.

use super::super::views::TOOL_VIEW_PAGE;
use super::super::*;

/// How many rows PageUp/PageDown move the inline `/model` picker.
pub(super) const MODEL_PAGE: usize = TOOL_VIEW_PAGE;

/// The load state of the inline `/model` picker's list: the boundary spawns a
/// worker that fetches the provider's models, so the picker shows a placeholder
/// until the result lands. See `docs/providers/llm.md`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ModelLoad {
    /// The fetch is in flight — the picker shows `Loading models…`.
    #[default]
    Loading,
    /// The models arrived (possibly an empty list).
    Ready,
    /// The fetch failed — the picker shows the message in red.
    Error(String),
    /// No provider has a resolvable API key yet, so no list is fetched — the
    /// picker points the user at `/login` instead of showing models they can't
    /// use. See `docs/providers/llm.md`.
    NeedsLogin,
}

/// The inline `/model` picker's state (`None` on [`App`] when closed). Unlike
/// the alternate-screen `/resume` picker, this one **replaces the composer**
/// in the bottom live region with its own `>` search prompt and a scrolling
/// model list. Its rows come from the boundary's `/v1/models` fetch
/// ([`App::set_models`]); the filtered view derives on demand ([`matches`]).
///
/// [`matches`]: ModelPicker::matches
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ModelPicker {
    /// Every fetched model, provider-tagged and sorted by provider, then id
    /// (empty while loading). Grows as each provider's fetch lands
    /// ([`App::add_models`]).
    pub models: Vec<ModelEntry>,
    /// Whether the list is still loading, ready, or errored.
    pub status: ModelLoad,
    /// Index of the highlighted row within the current filtered matches.
    pub selected: usize,
    /// The type-to-search query — any plain printable key appends, Backspace
    /// pops, Esc clears (the `/resume` picker's search grammar).
    pub query: String,
    /// The currently active model id, marked with a ✓ in the list.
    pub active_id: String,
    /// The provider the active model belongs to, so the ✓ marks the exact active
    /// row (a merged multi-provider list can carry the same id twice). Empty when
    /// unknown — the ✓ then falls back to matching the id alone.
    pub active_provider: String,
    /// Provider fetches still outstanding — the `/model` picker fetches **every**
    /// configured provider in parallel and merges their lists as they arrive
    /// (docs/providers/llm.md). Drives the `loading more…` counter hint, and at zero with
    /// no models it settles the all-failed error.
    pub pending: usize,
    /// Providers whose model fetch failed, kept so the picker can show which
    /// lists are missing (a `⚠ … unavailable` note beside a partial list, or
    /// one red row per provider when they all fail).
    pub errors: Vec<ModelFetchError>,
}

/// A provider whose `/model` fetch failed, with the concise reason to surface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelFetchError {
    /// The provider's human label (its `name`, e.g. `OpenRouter`).
    pub provider: String,
    /// The one-line failure reason (an `zeroth_providers::LlmError` rendering).
    pub message: String,
}

/// The picker list's canonical order: provider, then id; exact
/// `(provider, id)` duplicates dropped. `matches` re-sorts too, so a list
/// built by hand (a test, a future caller) still draws in this order.
pub(super) fn sort_models(models: &mut Vec<ModelEntry>) {
    models.sort_by(|a, b| a.provider.cmp(&b.provider).then_with(|| a.id.cmp(&b.id)));
    models.dedup_by(|a, b| a.id == b.id && a.provider == b.provider);
}

/// One row of the picker's list: a provider's header, or one model.
///
/// The list is **grouped by provider** when it spans more than one — the
/// header is a row of its own, and [`ModelListRow::Model`] carries the model's
/// index in [`ModelPicker::matches`], so selection, paging and the `(n/total)`
/// counter keep counting models and skip headers. A single-provider list has
/// no header rows (the tag on each row already says which provider it is).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelListRow<'a> {
    /// A provider's heading, shown once before its models.
    Provider(&'a str),
    /// One model, addressed by its index in [`ModelPicker::matches`].
    Model(usize),
}

impl ModelPicker {
    /// The models the picker shows: those whose id, provider, or friendly name
    /// contains the query (case-insensitive substring; every model for an empty
    /// query), ordered by **provider, then id** — the order the list is grouped
    /// and drawn in.
    #[must_use]
    pub fn matches(&self) -> Vec<&ModelEntry> {
        let query = self.query.to_lowercase();
        let mut matches: Vec<&ModelEntry> = self
            .models
            .iter()
            .filter(|m| {
                query.is_empty()
                    || m.id.to_lowercase().contains(&query)
                    || m.provider.to_lowercase().contains(&query)
                    || m.display_name.to_lowercase().contains(&query)
            })
            .collect();
        matches.sort_by(|a, b| a.provider.cmp(&b.provider).then_with(|| a.id.cmp(&b.id)));
        matches
    }

    /// Whether the current matches span more than one provider, i.e. whether
    /// the list draws provider headers. Derived from the **filtered** list: a
    /// search that narrows to one provider shows no header (and keeps the
    /// `[provider]` tag on its rows).
    #[must_use]
    pub fn is_grouped(&self) -> bool {
        let matches = self.matches();
        let Some(first) = matches.first() else {
            return false;
        };
        matches.iter().any(|m| m.provider != first.provider)
    }

    /// The list's rows: a [`ModelListRow::Provider`] header at each provider
    /// boundary when [`is_grouped`](Self::is_grouped), and every model once.
    #[must_use]
    pub fn rows(&self) -> Vec<ModelListRow<'_>> {
        let matches = self.matches();
        let grouped = self.is_grouped();
        let mut rows = Vec::with_capacity(matches.len() + 2);
        let mut provider: Option<&str> = None;
        for (index, model) in matches.iter().enumerate() {
            if grouped && provider != Some(model.provider.as_str()) {
                rows.push(ModelListRow::Provider(&model.provider));
                provider = Some(&model.provider);
            }
            rows.push(ModelListRow::Model(index));
        }
        rows
    }

    /// The highlighted model in the current filtered view, if any (an empty
    /// list — loading, error, or no match — has none).
    #[must_use]
    pub fn highlighted(&self) -> Option<&ModelEntry> {
        let matches = self.matches();
        matches.get(self.selected).copied()
    }

    /// Whether `m` is the active model (the ✓ row): the id matches and — when the
    /// active provider is known — so does the provider, so a shared id in the
    /// merged multi-provider list marks only the row actually in use.
    #[must_use]
    pub fn is_active(&self, m: &ModelEntry) -> bool {
        m.id == self.active_id
            && (self.active_provider.is_empty() || m.provider == self.active_provider)
    }

    /// Recompute the display status from the merge so far: `Ready` the moment any
    /// model is present (shown while the rest still load), else `Loading` while
    /// fetches are outstanding, else `Error` when every provider failed with no
    /// models, else `Ready` (all done, genuinely empty). The `Error` string is
    /// left empty — the picker renders the per-provider [`errors`] instead.
    ///
    /// [`errors`]: ModelPicker::errors
    pub(super) fn recompute_status(&mut self) {
        self.status = if !self.models.is_empty() {
            ModelLoad::Ready
        } else if self.pending > 0 {
            ModelLoad::Loading
        } else if !self.errors.is_empty() {
            ModelLoad::Error(String::new())
        } else {
            ModelLoad::Ready
        };
    }
}
