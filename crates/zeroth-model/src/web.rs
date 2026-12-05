//! The web-tool vocabulary a renderer or a formatter needs without the
//! fetcher: one search hit (`docs/tools/web-search.md`).

/// One result from a search source: what the model reads and the UI lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    /// The page's title.
    pub title: String,
    /// Its URL. A hit without one is dropped.
    pub url: String,
    /// An excerpt, cut to the cap by the caller's tidier.
    pub snippet: Option<String>,
    /// The publication date, `YYYY-MM-DD`, when the source gave one.
    pub date: Option<String>,
}
