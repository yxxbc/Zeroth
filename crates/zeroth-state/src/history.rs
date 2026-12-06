//! The cross-session input history file, as a pure core
//! (`docs/input/history-persistence.md`).
//!
//! `InputHistory::entries` feeds the composer's ↑/↓ recall and Ctrl+R search.
//! To make that memory outlive a session we append every submitted input to a
//! JSONL file and seed `entries` from it on startup. This module knows only the
//! on-disk shape — one object per line, builtin-style:
//!
//! ```text
//! {"session_id":"<id>","ts":<unix_seconds>,"text":"<message>"}
//! ```
//!
//! serde is confined to this module's own record type; the `app` types stay
//! serde-free, as they do in the `session` module. Everything that is not pure
//! — the path, the clock behind `ts`, the reads, appends and compaction — lives
//! at the boundary (`InputHistoryStore` in `main.rs`), which hands ids and
//! timestamps in, mirroring the `set_clock` pattern.
//!

use serde::{Deserialize, Serialize};

/// One line of the file. `session_id` and `ts` exist so the file describes
/// itself and stays interoperable; nothing reads them back — only `text` seeds
/// the recall. serde ignores fields it does not know, so a file written by a
/// later build still loads here (the same forward-compatibility contract
/// `session`'s reader honours).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct HistoryRecord {
    session_id: String,
    ts: u64,
    text: String,
}

/// One entry, serialized as a single JSONL line without its trailing newline —
/// the caller adds that.
///
/// serde_json escapes embedded newlines and quotes, so a multi-line draft
/// (Shift+Enter) or a message containing `"` still occupies exactly one
/// physical line and the file stays valid JSON-Lines. The record is plain owned
/// data, so serialization cannot fail; the impossible error is handled instead
/// of panicking the recorder.
#[must_use]
pub fn history_line(session_id: &str, ts: u64, text: &str) -> String {
    let record = HistoryRecord {
        session_id: session_id.to_owned(),
        ts,
        text: text.to_owned(),
    };
    match serde_json::to_string(&record) {
        Ok(line) => line,
        Err(_) => "{}".to_owned(),
    }
}

/// Parses a whole file's contents into its recorded texts, oldest first — the
/// order `InputHistory::seed` expects.
///
/// Three kinds of line contribute nothing and are skipped rather than failing
/// the load: blank ones, ones that are not a `HistoryRecord`, and records whose
/// `text` is empty. The first two cover a torn final line or a line from a
/// future version; the third covers a hand-edited blank, which must not become
/// an empty ↑ recall.
#[must_use]
pub fn parse_history(contents: &str) -> Vec<String> {
    let mut texts = Vec::new();
    for line in contents.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let Ok(record) = serde_json::from_str::<HistoryRecord>(line) else {
            continue;
        };
        if record.text.is_empty() {
            continue;
        }
        texts.push(record.text);
    }
    texts
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file body holding `texts` in order, one record per line.
    fn file_of(texts: &[&str]) -> String {
        let mut file = String::new();
        for (i, text) in texts.iter().enumerate() {
            file.push_str(&history_line("s", i as u64, text));
            file.push('\n');
        }
        file
    }

    #[test]
    fn a_line_survives_a_round_trip() {
        assert_eq!(
            parse_history(&history_line("sess-1", 1_700_000_000, "cargo test")),
            ["cargo test"]
        );
    }

    #[test]
    fn a_multiline_text_is_one_physical_line_and_round_trips() {
        let text = "first line\nsecond line";
        let line = history_line("s", 1, text);
        assert!(
            !line.contains('\n'),
            "the serialized line must have no raw newline (JSONL stays one line per record)"
        );
        assert_eq!(parse_history(&line), [text]);
    }

    #[test]
    fn quotes_and_unicode_round_trip() {
        let text = r#"say "hi" — café 日本語"#;
        let line = history_line("s", 1, text);
        assert!(!line.contains('\n'));
        assert_eq!(parse_history(&line), [text]);
    }

    #[test]
    fn order_is_preserved_oldest_first() {
        assert_eq!(
            parse_history(&file_of(&["one", "two", "three"])),
            ["one", "two", "three"]
        );
    }

    #[test]
    fn blank_and_malformed_lines_are_skipped() {
        let kept = file_of(&["kept-a", "kept-b"]);
        let torn = kept.replace("\n", "\n\n   \nnot json at all\n{\"missing\":\"fields\"}\n");
        assert_eq!(parse_history(&torn), ["kept-a", "kept-b"]);
    }

    #[test]
    fn an_empty_text_record_is_dropped() {
        // The writer never emits one, but a hand-edited or future file can —
        // and it is not something ↑ should recall.
        let file = format!(
            "{}\n{}\n{}\n",
            history_line("s", 1, "kept"),
            r#"{"session_id":"s","ts":2,"text":""}"#,
            history_line("s", 3, "also"),
        );
        assert_eq!(parse_history(&file), ["kept", "also"]);
    }

    #[test]
    fn unknown_extra_fields_still_parse() {
        // A later build may add fields; serde ignores unknown keys by default.
        let line = r#"{"session_id":"s","ts":1,"text":"hello","future":42}"#;
        assert_eq!(parse_history(line), ["hello"]);
    }

    #[test]
    fn empty_input_is_empty() {
        assert!(parse_history("").is_empty());
        assert!(parse_history("\n\n  \n").is_empty());
    }

    #[test]
    fn a_torn_last_line_leaves_the_earlier_entries_intact() {
        // A half-written append: the complete line before it still loads and
        // the truncated tail contributes nothing.
        let file = format!(
            "{}\n{{\"session_id\":\"s\",\"ts\":2,\"te",
            history_line("s", 1, "good")
        );
        assert_eq!(parse_history(&file), ["good"]);
    }
}
