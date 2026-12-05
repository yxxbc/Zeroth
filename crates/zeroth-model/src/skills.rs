//! The skill vocabulary the picker and the listing render: one discovered
//! skill and one match row (`docs/tools/skills.md`). The parse, ranking and
//! registry stay in `zeroth-tools-skill`.

use std::path::PathBuf;

/// The file a skill directory must hold to be one.
pub const SKILL_FILE_NAME: &str = "SKILL.md";

/// The sigil that opens the composer's skill picker and marks a mention in a
/// submitted message.
pub const SKILL_MENTION_PREFIX: char = '$';

/// One skill discovered on disk: what the listing shows and where the body
/// is. The body itself is **not** held — it is read on the first load into
/// an agent's context, so edits before that load take effect immediately.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillMetadata {
    /// The invocable name — the frontmatter's `name`, else the directory's.
    pub name: String,
    /// The one-line pitch the model chooses from (already capped).
    pub description: String,
    /// The skill's own directory: the body's `Base directory` header and the
    /// `${…SKILL_DIR}` expansion.
    pub dir: PathBuf,
    /// The `SKILL.md` itself.
    pub path: PathBuf,
}

/// One skill the picker offers for the query: what its row shows and where
/// the matched characters sit — the [`zeroth_text::file_search::FileMatch`] of the
/// skill band (`indices` are byte offsets in `name`, for the bolding).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillMatch {
    /// The skill's invocable name — the row's left column, and what an
    /// accept writes into the composer (after the `$`).
    pub name: String,
    /// The skill's one-line description — the row's right column.
    pub description: String,
    /// Match score; higher ranks earlier.
    pub score: i32,
    /// Byte offsets in `name` of the characters the query matched.
    pub indices: Vec<usize>,
}
