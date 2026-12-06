//! Keeping the composer's input history between runs — a `history.jsonl`
//! file, trimmed to fit this harness (`docs/input/history-persistence.md`).
//!
//! ↑/↓ recall and Ctrl+R search work off `App::input_history`. This store is
//! what fills it before the first frame ([`InputHistoryStore::load`]) and
//! extends it after each loop pass ([`InputHistoryStore::append`]), so the
//! core never has to know a file exists.
//!
//! Because the file outlives each session, three limits guard it: memory
//! holds at most [`MAX_KEPT_ENTRIES`] entries (recall and search are linear
//! in the entry count); the file is rewritten only after exceeding
//! [`COMPACT_ABOVE`], then trimmed back to the kept size; and any single
//! entry larger than [`MAX_PERSISTED_BYTES`] is skipped outright — an
//! expanded paste would inflate bytes without inflating the entry count.
//!
//! The JSONL shape belongs to the pure `history` module. Loading tolerates
//! damage: a half-written append costs one line, not the rest of the file.
//! Writes are `0o600` and best-effort — a failed persistence step must never
//! take down the TUI.

use std::io::{self, Write};
use std::path::{Path, PathBuf};

use zeroth::history;

use super::config::config_home;
use super::host::{session_id, unix_secs};

/// How many entries stay in memory and remain after a compaction. Both
/// recall and Ctrl+R walk the whole list, so this is the ceiling on their
/// cost regardless of how large the file once grew — the shell's HISTSIZE
/// idea. See `docs/input/history-persistence.md`.
const MAX_KEPT_ENTRIES: usize = 10_000;

/// The hard ceiling that triggers a rewrite: exceed it and the file is
/// trimmed back to [`MAX_KEPT_ENTRIES`]. Keeping the two apart avoids a
/// rewrite on every launch while the count sits at the soft limit.
const COMPACT_ABOVE: usize = MAX_KEPT_ENTRIES + MAX_KEPT_ENTRIES / 4;

/// Inputs longer than this are left out of the file entirely. The composer
/// expands a large paste (`take_input` splices the payload back in), so the
/// full text would land here and the entry-count cap alone would not bound
/// the file's size. A huge blob is a poor reverse-search target anyway; it
/// still recalls within the current session from `InputHistory::entries`,
/// it is merely not written. See `docs/input/history-persistence.md`.
const MAX_PERSISTED_BYTES: usize = 100 * 1024;

/// The composer's cross-session history, on disk
/// (`history.jsonl` — see `docs/input/history-persistence.md`).
///
/// The record format comes from [`history`]; this type supplies the impure
/// parts: locating the file from the environment, reading the clock for
/// `ts`, and doing the reads, appends and compaction. Best-effort
/// throughout, like [`SessionRecorder`] and `save_settings`.
pub(crate) struct InputHistoryStore {
    /// Where the history lives: `ZEROTH_HISTORY_FILE` if set, otherwise
    /// `{config_home}/history.jsonl` next to `config.json`/`.env` (which
    /// `ZEROTH_CONFIG_DIR` already moves). `None` means no persistence —
    /// no HOME and no override.
    file: Option<PathBuf>,
    /// Id of the writing process, recorded in each line's `session_id`.
    /// Nothing reads it back; it only says who appended the line.
    writer: String,
}

impl InputHistoryStore {
    pub(crate) fn new() -> Self {
        let destination = std::env::var_os("ZEROTH_HISTORY_FILE")
            .map(PathBuf::from)
            .or_else(|| config_home().map(|dir| dir.join("history.jsonl")));
        Self {
            file: destination,
            writer: session_id(),
        }
    }

    /// Read the stored entries oldest-first, keeping at most the last
    /// [`MAX_KEPT_ENTRIES`]. If the file had grown beyond [`COMPACT_ABOVE`],
    /// it is rewritten down to that limit first (best-effort). A missing or
    /// unreadable file simply yields an empty list, as on a first run.
    pub(crate) fn load(&self) -> Vec<String> {
        let Some(path) = self.file.as_deref() else {
            return Vec::new();
        };
        // Decode lossily rather than with `read_to_string`: a torn or
        // interleaved append may leave invalid UTF-8 behind, and strict
        // decoding would throw away the entire history over it. Lossy
        // decoding only turns the bad bytes into U+FFFD, so `parse_history`
        // drops that one line and the compaction pass can repair the file.
        // The shell reader decodes the same way.
        let Ok(raw) = std::fs::read(path) else {
            return Vec::new();
        };
        let contents = String::from_utf8_lossy(&raw);
        let mut entries = history::parse_history(&contents);
        let grew_past_cap = entries.len() > COMPACT_ABOVE;
        if entries.len() > MAX_KEPT_ENTRIES {
            let excess = entries.len() - MAX_KEPT_ENTRIES;
            entries.drain(..excess);
        }
        if grew_past_cap {
            self.compact(path, &entries);
        }
        entries
    }

    /// Stamp the newly recorded inputs as JSONL and append them in one
    /// `O_APPEND` `write_all` — atomic up to `PIPE_BUF`, so two instances
    /// cannot interleave. The parent directory and a `0o600` file are
    /// created on first use. Failures are ignored.
    pub(crate) fn append(&self, texts: &[String]) {
        if texts.is_empty() {
            return;
        }
        let Some(path) = self.file.as_deref() else {
            return;
        };
        let buf = self.render(texts, true);
        if buf.is_empty() {
            return; // everything was oversized: leave the filesystem alone
        }
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = append_history_bytes(path, buf.as_bytes());
    }

    /// Replace the file with exactly `texts` (the compaction tail), stamped
    /// fresh with this session. The app reads back only `text`, so `ts` and
    /// `session_id` are free to change. Best-effort: a failure leaves the
    /// oversized file in place for the next launch to retry.
    fn compact(&self, path: &Path, texts: &[String]) {
        let buf = self.render(texts, false);
        let _ = rewrite_history_bytes(path, buf.as_bytes());
    }

    /// Build a JSONL buffer from `texts`, all sharing the current timestamp
    /// and this store's session id. With `skip_oversized`, inputs beyond
    /// [`MAX_PERSISTED_BYTES`] are omitted (the append path); compaction
    /// passes false and rewrites everything it is given.
    fn render(&self, texts: &[String], skip_oversized: bool) -> String {
        let ts = unix_secs();
        let mut out = String::new();
        for text in texts {
            if skip_oversized && text.len() > MAX_PERSISTED_BYTES {
                continue;
            }
            out.push_str(&history::history_line(&self.writer, ts, text));
            out.push('\n');
        }
        out
    }
}

/// `OpenOptions` for a history file: append-and-create, or write-and-truncate,
/// with `0o600` at creation on unix (the input may contain anything typed).
fn history_options(append: bool) -> std::fs::OpenOptions {
    let mut options = std::fs::OpenOptions::new();
    if append {
        options.append(true).create(true);
    } else {
        options.write(true).create(true).truncate(true);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
}

/// Append `bytes` with a single `O_APPEND` write, creating the `0o600` file
/// if needed.
fn append_history_bytes(path: &Path, bytes: &[u8]) -> io::Result<()> {
    history_options(true).open(path)?.write_all(bytes)
}

/// Truncate the file and write `bytes`, owner-only. The explicit permission
/// reset tightens a pre-existing file, since `mode()` only applies when the
/// file is created (same as `write_key_store`).
fn rewrite_history_bytes(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = history_options(false).open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = file.set_permissions(std::fs::Permissions::from_mode(0o600));
    }
    file.write_all(bytes)
}
