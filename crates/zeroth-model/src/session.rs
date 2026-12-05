//! The `/resume` picker's vocabulary: one row's data and the two pure
//! formatters it uses (`docs/state/resume.md`). The rollout parse and the
//! directory scan stay in `zeroth-kernel`; this is what a renderer needs.

use std::path::PathBuf;

/// One row of the `/resume` picker: the rollout file to load, its two sort
/// keys as seconds-ago values (frozen when the picker opens — codex's
/// `relative_time_reference`; the displayed age is [`relative_age`] of the
/// active sort key's value), the cwd its meta recorded (the `Cwd` filter
/// compares it to the picker's own), and the first-user-message preview.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSummary {
    /// The rollout file this row resumes.
    pub path: PathBuf,
    /// Seconds since the file was last modified — the `Updated` sort key
    /// (codex's default sort) and its displayed age.
    pub updated_secs: u64,
    /// Seconds since the session started (the meta line's timestamp) — the
    /// `Created` sort key and its displayed age.
    pub created_secs: u64,
    /// The working directory the session's meta line recorded — matched
    /// verbatim against the picker's cwd by the `Cwd` filter (both sides are
    /// the same `Path::display` formatting; no normalization).
    pub cwd: String,
    /// The session's first user (or `!` shell) message, whitespace-flattened.
    pub preview: String,
}

/// A session's one-line **title**, derived from its first user message: the
/// first sentence or clause, flattened, with a markdown heading/list marker
/// stripped, capped at 48 display columns.
#[must_use]
pub fn title_of(preview: &str) -> String {
    use unicode_width::UnicodeWidthChar;

    const MAX_COLS: usize = 48;
    let text = preview.trim();
    let text = text.trim_start_matches(|c: char| {
        matches!(c, '#' | '-' | '*' | '`' | '>') || c.is_whitespace()
    });
    let mut out = String::new();
    let mut width = 0;
    for ch in text.chars() {
        if width > 0 && matches!(ch, '.' | '!' | '?' | '。' | '！' | '？' | ';' | '；') {
            break;
        }
        let w = UnicodeWidthChar::width(ch).unwrap_or(0);
        if width + w + 1 > MAX_COLS {
            out.push('…');
            break;
        }
        out.push(ch);
        width += w;
    }
    let title = out.trim().trim_end_matches(['，', ',', '、']).trim();
    if title.is_empty() {
        "Untitled session".to_string()
    } else {
        title.to_string()
    }
}

/// Humanize how long ago something happened — codex's single-unit
/// `format_relative_time`.
#[must_use]
pub fn relative_age(secs: u64) -> String {
    if secs == 0 {
        return "now".to_string();
    }
    if secs < 60 {
        return format!("{secs}s ago");
    }
    let minutes = secs / 60;
    if minutes < 60 {
        return format!("{minutes}m ago");
    }
    let hours = minutes / 60;
    if hours < 24 {
        return format!("{hours}h ago");
    }
    format!("{}d ago", hours / 24)
}
