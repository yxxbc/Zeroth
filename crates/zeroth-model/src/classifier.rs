//! The auto-mode classifier's shared vocabulary: its system prompt (authored in
//! `prompts/classifier.md`, the maintainable-markdown seam every prompt uses)
//! and the header the one action under review sits below. The classifier
//! itself and its request building stay in `zeroth-kernel`
//! (`docs/state/permissions.md`).

/// The classifier's system prompt — authored in
/// [`prompts/classifier.md`](../../../prompts/classifier.md).
pub const CLASSIFIER_SYSTEM_PROMPT: &str = include_str!("../../../prompts/classifier.md");

/// The header the one action being judged sits under in the classifier's user
/// message — shared with the Ctrl+D classifier page.
pub const ACTION_TO_REVIEW_HEADER: &str = "## Action to review";
