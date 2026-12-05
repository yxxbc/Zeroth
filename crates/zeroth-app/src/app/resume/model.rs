//! The `/resume` session picker: its filter/sort toolbar state, the search
//! query, and loading a rollout file back into history. See `docs/state/resume.md`.

use super::super::views::TOOL_VIEW_PAGE;
use super::super::*;

/// The `/resume` picker's sort key — codex's `Sort: [Updated] Created`
/// toolbar tab. `Updated` (the default) orders by file mtime, so a resumed
/// old session floats back up; `Created` by session start.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ResumeSort {
    /// Newest-modified first (codex's default).
    #[default]
    Updated,
    /// Newest-started first.
    Created,
}

/// The `/resume` picker's directory filter — codex's `Filter: [Cwd] All`
/// toolbar tab. `Cwd` (the default) lists only sessions whose meta recorded
/// the picker's own working directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ResumeFilter {
    /// Only sessions recorded in this working directory (codex's default).
    #[default]
    Cwd,
    /// Every saved session.
    All,
}

/// Which toolbar control ←/→ act on — codex's Tab-cycled `ToolbarControl`.
/// Two controls, so Tab and BackTab both just swap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ResumeControl {
    /// The `Filter: [Cwd] All` tab pair (the initial focus, codex's).
    #[default]
    Filter,
    /// The `Sort: [Updated] Created` tab pair.
    Sort,
}

/// The open `/resume` session picker ([`View::ResumePicker`]): the saved
/// sessions the boundary scanned when it opened, the highlighted row, the
/// type-to-search query, and the Filter/Sort toolbar — codex's
/// `resume_picker.rs` picker state, sized down (see `docs/state/resume.md`). The
/// filtered rows derive on demand ([`matches`], the palette's
/// `matching_commands` pattern); `selected` indexes that filtered list.
///
/// [`matches`]: ResumePicker::matches
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ResumePicker {
    /// Every eligible saved session, as scanned at open (mtime order; the
    /// active [`sort`] re-orders the derived rows). The seconds-ago values
    /// are frozen from that scan.
    ///
    /// [`sort`]: ResumePicker::sort
    pub sessions: Vec<SessionSummary>,
    /// Index of the highlighted row within the current filtered matches.
    pub selected: usize,
    /// The type-to-search query — any plain printable key appends, Backspace
    /// pops, Esc clears (codex's always-on picker search).
    pub query: String,
    /// The picker's own working directory, in the meta-line format — what
    /// the `Cwd` filter compares each session's recorded cwd against.
    pub cwd: String,
    /// The active directory filter (`Cwd` default — codex's).
    pub filter: ResumeFilter,
    /// The active sort key (`Updated` default — codex's).
    pub sort: ResumeSort,
    /// The toolbar control Tab focus is on (←/→ toggle its value).
    pub focus: ResumeControl,
}

impl ResumePicker {
    /// The rows the picker shows: the [`filter`]-passing sessions matching
    /// the query (a case-insensitive substring test on the preview — codex's
    /// client-side `Row::matches_query`; every session for an empty query),
    /// ordered by the active [`sort`] key, newest first.
    ///
    /// [`filter`]: ResumePicker::filter
    /// [`sort`]: ResumePicker::sort
    #[must_use]
    pub fn matches(&self) -> Vec<&SessionSummary> {
        let query = self.query.to_lowercase();
        let mut rows: Vec<&SessionSummary> = self
            .sessions
            .iter()
            .filter(|session| self.filter == ResumeFilter::All || session.cwd == self.cwd)
            .filter(|session| session.preview.to_lowercase().contains(&query))
            .collect();
        // Seconds-ago ascending = newest first; the sort is stable, so
        // same-second ties keep the scan's mtime order.
        match self.sort {
            ResumeSort::Updated => rows.sort_by_key(|session| session.updated_secs),
            ResumeSort::Created => rows.sort_by_key(|session| session.created_secs),
        }
        rows
    }
}

/// How many rows PageUp/PageDown move the `/resume` picker (the tool view's
/// page stride).
pub(super) const RESUME_PAGE: usize = TOOL_VIEW_PAGE;
