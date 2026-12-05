//! Idle-wakeup evidence (`docs/ops/performance.md`).
//!
//! The event loop should block in `select!` and wake for nothing while the
//! screen is static. The idle CPU number cannot prove that on its own — a
//! timer that fires and takes a microsecond rounds to 0.0 %. With
//! `ZEROTH_TRACE_WAKEUPS=<path>` set, each iteration appends its millisecond
//! offset: a file with only the start marker over an idle window is the proof.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::time::Instant;

/// One trace file, created at loop start, appended per wakeup.
pub(crate) struct Trace {
    file: Option<File>,
    started: Instant,
}

impl Trace {
    /// `ZEROTH_TRACE_WAKEUPS` names the file; unset means no tracing (the
    /// shipped path allocates nothing and writes nothing).
    pub(crate) fn from_env() -> Self {
        let started = Instant::now();
        let Some(path) = std::env::var_os("ZEROTH_TRACE_WAKEUPS") else {
            return Self {
                file: None,
                started,
            };
        };
        let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) else {
            return Self {
                file: None,
                started,
            };
        };
        let _ = file.write_all(b"start\n");
        Self {
            file: Some(file),
            started,
        }
    }

    /// Mark one event-loop iteration.
    pub(crate) fn tick(&mut self) {
        if let Some(file) = self.file.as_mut() {
            let _ = writeln!(file, "{}", self.started.elapsed().as_millis());
        }
    }
}
