//! The vocabulary for skills that the picker and the listing draw: one
//! discovered skill, one match row (`docs/tools/skills.md`).
//!
//! Discovery, ranking and the registry itself live in `zeroth-tools-skill`;
//! this module only names the shapes both sides pass around.

use std::path::PathBuf;

/// The file whose presence makes a directory a skill.
pub const SKILL_FILE_NAME: &str = "SKILL.md";

/// The sigil that opens the skill picker, and that marks a skill mention in a
/// submitted message.
pub const SKILL_MENTION_PREFIX: char = '$';

/// A skill found on disk: enough to list it and to open its body.
///
/// The body is deliberately absent. It is read the first time an agent loads
/// the skill, so edits made before that load are the ones that take effect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillMetadata {
    /// The name to type — from the frontmatter's `name`, else the folder's.
    pub name: String,
    /// The one-line pitch the model picks from, already capped in length.
    pub description: String,
    /// The skill's own folder: both the `Base directory` the body is prefixed
    /// with, and what `${…SKILL_DIR}` expands to.
    pub dir: PathBuf,
    /// That folder's `SKILL.md`.
    pub path: PathBuf,
}

/// One row the picker offers for a query: what to draw, and where the query
/// matched — the skill band's version of
/// [`zeroth_text::file_search::FileMatch`]. The offsets are bytes into `name`,
/// used to bold the matched characters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillMatch {
    /// The name — the row's left column, and what accepting writes into the
    /// composer after the sigil.
    pub name: String,
    /// The description — the row's right column.
    pub description: String,
    /// Ranking weight; higher sorts earlier.
    pub score: i32,
    /// Byte offsets into `name` of the characters the query matched.
    pub indices: Vec<usize>,
}
