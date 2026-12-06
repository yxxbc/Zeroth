//! The herdr side of the boundary (`docs/architecture/herdr.md`): which pane
//! this process lives in, what name herdr should use to bring it back, and the
//! hand-off of "what the session is doing" into the reporter's worker thread.
//!
//! Nothing here touches a socket on the hot path. [`Session::sync_herdr`]
//! derives the activity value (`herdr::activity`, a pure function), asks the
//! tracker whether it differs from the last one — an equality check, no I/O —
//! and only then posts. The worker owns the rest: writing the report, retrying
//! one that failed, keeping a delivered one fresh, and releasing the pane last,
//! every wait bounded.

use std::path::PathBuf;

use zeroth::herdr::{self, Reporter, Tracker};

use super::Session;

/// Everything the session needs to keep herdr informed: the tracker that
/// decides *whether* to speak, and the worker that speaks.
pub(crate) struct HerdrReporter {
    tracker: Tracker,
    reporter: Reporter,
}

impl HerdrReporter {
    /// Starts the reporter when this process runs inside a herdr pane whose
    /// worker thread can be spawned: `None` elsewhere, with `ZEROTH_HERDR`
    /// disabled, on a non-Unix host, or when the thread cannot start.
    pub(crate) fn start() -> Option<Self> {
        if !cfg!(unix) {
            return None;
        }
        let reporter = Reporter::spawn(herdr::pane(env_lookup)?)?;
        let tracker = Tracker::new(resume_bin());
        Some(Self { tracker, reporter })
    }

    /// Gives the pane back on the way out, waiting no longer than
    /// `herdr::RELEASE_WAIT`. Dropping the reporter releases it as well, which
    /// is what covers a loop that leaves through an error.
    pub(crate) fn release(&mut self) {
        self.reporter.release(herdr::RELEASE_WAIT);
    }
}

impl Session<'_> {
    /// Reports the session's activity if it changed. Runs at each turn's
    /// bottom — after the recorder syncs, so that a brand-new conversation
    /// reports the id of the file just created for it — and once when
    /// bootstrap finishes. Costs nothing outside herdr.
    pub(crate) fn sync_herdr(&mut self) {
        let Some(herdr) = self.herdr.as_mut() else {
            return;
        };
        let activity = herdr::activity(&self.conversation.app);
        let report = herdr
            .tracker
            .update(&activity, self.conversation.recorder.session_id());
        if let Some(report) = report {
            herdr.reporter.post(report);
        }
    }

    /// A turn that ended on a backend `error` leaves the pane blocked instead
    /// of idle, so herdr marks it as needing attention rather than as work
    /// finished. That holds until the next turn begins, or until the
    /// conversation is replaced or rewound.
    pub(crate) fn herdr_turn_failed(&mut self, error: &str) {
        if let Some(herdr) = self.herdr.as_mut() {
            herdr
                .tracker
                .fail(error, self.conversation.app.history_generation());
        }
    }
}

/// The first word of the resume command: the name this binary was called by,
/// but only when an executable of that name resolves on `PATH`. herdr types
/// the command into the pane's shell, so an unresolvable name would fail at
/// the one moment it matters — and herdr keeps no history to recover a pane
/// that already holds one.
fn resume_bin() -> Option<String> {
    let called_as = std::env::args().next();
    let bin = zeroth::cli::bin_name(called_as.as_deref());
    let search_path = std::env::var_os("PATH");
    let resolved = zeroth::subprocess::find_on_path(
        &bin,
        search_path.as_deref(),
        zeroth::subprocess::is_executable_file,
    );
    resolved.map(|_: PathBuf| bin)
}

/// A key from the process environment — what `herdr::pane` reads the pane's
/// identity through.
fn env_lookup(key: &str) -> Option<String> {
    std::env::var(key).ok()
}
