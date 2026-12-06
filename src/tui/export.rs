//! `/export`'s edge: it puts the transcript wherever the chosen destination
//! points (`docs/ui/export.md`).
//!
//! The pure layer has already settled the content — the on-screen
//! transcript, brought to terminal width by [`ui::export_text`] — and the
//! destination, carried by [`Action::Export`] as an [`ExportTarget`]. The
//! backend half is this file: either the clipboard (through the same
//! clipboard module `/copy` uses, mirroring `copy_donation_address` on the
//! `/donate` page) or a file beside the session —
//! `conversation-YYYY-MM-DD-HHMMSS.txt`, stamped from the local clock as the
//! rollout does, never written over an existing file. Both paths finish with
//! a toast reporting the result.
//!
//! [`Action::Export`]: zeroth::app::Action::Export

use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use chrono::{Datelike, Timelike};
use zeroth::app::{ExportTarget, ToastKind, export_file_name};
use zeroth::{clipboard, ui};

use super::Session;

/// Ceiling on the collision loop below. In practice two exports within a
/// second claim the bare name and then `-2`; the limit only keeps a broken
/// directory from looping forever.
const NAME_RETRIES: u32 = 100;

impl Session<'_> {
    /// A pick on the `/export` page: turn the visible transcript into plain
    /// text at the current terminal width, deliver it to `target`, and
    /// report back. The page has already been dismissed by the pick, so the
    /// toast appears above the composer.
    pub(crate) fn export_conversation(&mut self, target: ExportTarget) {
        let text = ui::export_text(&self.conversation.app, self.screen.screen().width);
        let result = match target {
            ExportTarget::Clipboard => self.export_to_clipboard(&text),
            ExportTarget::File => self.export_to_file(&text),
        };
        match result {
            Ok(notice) => self.toast(notice, ToastKind::Info),
            Err(notice) => self.toast(notice, ToastKind::Error),
        }
    }

    /// Put `text` on the system clipboard and return the confirmation.
    /// The returned lease (native selection on Linux, `None` under OSC 52)
    /// is parked on the session so the selection outlives this call.
    fn export_to_clipboard(&mut self, text: &str) -> Result<String, String> {
        let lease = clipboard::copy_to_clipboard(text)
            .map_err(|reason| zeroth::i18n::tui::copy_failed(&reason))?;
        self.clipboard_lease = lease;
        Ok(zeroth::i18n::tui::export_copied().to_string())
    }

    /// Write `text` to a fresh file under the session's directory and return
    /// the confirmation, naming the file by its base name.
    fn export_to_file(&self, text: &str) -> Result<String, String> {
        let path = write_export_file(&self.conversation.cwd, text)
            .map_err(|reason| zeroth::i18n::tui::export_failed(&reason.to_string()))?;
        Ok(zeroth::i18n::tui::export_saved(&file_label(&path)))
    }
}

/// The name shown in the "saved" toast: the file's base name, or the whole
/// path when it has none (a directory-ish edge that should not arise).
fn file_label(path: &Path) -> String {
    match path.file_name() {
        Some(name) => name.to_string_lossy().into_owned(),
        None => path.display().to_string(),
    }
}

/// Create the first free `conversation-…txt` name in `dir` and fill it with
/// `text`, returning the path. `create_new` guarantees nothing is
/// overwritten: each taken name advances `dup` via [`export_file_name`]
/// (`-2`, `-3`, …), and only a directory with every name taken is an error.
fn write_export_file(dir: &Path, text: &str) -> io::Result<PathBuf> {
    let now = chrono::Local::now();
    let date = (now.year(), now.month(), now.day());
    let time = (now.hour(), now.minute(), now.second());
    for dup in 0..NAME_RETRIES {
        let path = dir.join(export_file_name(date, time, dup));
        let mut file = match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        };
        file.write_all(text.as_bytes())?;
        file.flush()?;
        return Ok(path);
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "every export file name is taken",
    ))
}
