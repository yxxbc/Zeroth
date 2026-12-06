//! The state an interactive session's threads share
//! (`docs/tools/interactive-shell.md`): the two views of its output, when it
//! last spoke, whether it has exited — and the handshake that decides **who
//! announces the exit**.
//!
//! Three parties take part in a session. The **monitor** (the thread in
//! `crate::background`) pushes every chunk of output in and notes the exit.
//! A **waiting call** — `bash` with `tty`, or `bash_session` — blocks until the
//! session settles ([`crate::pty::settle`]) and then takes one **look**: a
//! human-readable account of what happened since its previous look. The
//! **event loop** hears about the session through its registry.
//!
//! The exit is the delicate part. Once the model has **seen** it — some call's
//! report carried `Exit code: N` — another `[background] … completed` notice is
//! noise at best and a phantom turn at worst. So whichever party finishes last
//! **finalizes** the exit: a monitor whose session ends with nobody waiting
//! finalizes at once, counting the exit as unobserved ([`Finish::Now`]); when a
//! call *is* waiting, the monitor leaves finalizing to it
//! ([`Finish::Waiter`]) and the call closes the books in
//! [`SessionIo::end_wait`] — observed exactly when a report already covered the
//! exit.
//!
//! There are no processes here: tests stand in for the monitor with threads,
//! the same trick the agent loop uses when it fakes a turn.

use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::pty::fold::{Fold, HeadTail};
use crate::pty::pace::Pace;
use crate::pty::probe::Probe;
use crate::pty::report::{self, Status, View};
use crate::pty::screen::Screen;
use crate::pty::settle::{self, Observation, Settle, WaitKind};
use crate::pty::spawn::LineMode;
use crate::pty::transcript::Transcript;

/// How often a blocked call wakes on its own (with nothing new to look at) to
/// re-ask its cancellation and handoff predicates — short enough that Esc and
/// Ctrl+B act at once.
const WAIT_POLL: Duration = Duration::from_millis(20);

/// The longest a single **burst** of output may last
/// ([`Transcript::new_burst`]). A brief gap inside one run of output still
/// belongs to that run, so a redraw is not mistaken for two.
const BURST_SPAN: Duration = Duration::from_millis(100);

/// The minimum spacing between two streaming updates
/// ([`SessionIo::wait`]).
const STREAM_INTERVAL: Duration = Duration::from_millis(50);

/// How long input and output must fall still before it is worth asking the
/// kernel where the program is blocked ([`SessionIo::wants_probe`]).
pub const PROBE_QUIET: Duration = Duration::from_millis(200);

/// The largest number of line breaks handed to the transcript in one go
/// before the lines already complete are taken back out
/// ([`SessionIo::absorb`]). Well below the transcript's own retention cap,
/// which is where taking them out matters.
const STREAM_SLICE_LINES: usize = crate::pty::transcript::MAX_RETAINED_LINES / 2;

/// The most settled text one waiting call streams into a live cell. Past this
/// only the live line keeps moving; when the call ends the cell is replaced by
/// the report, which brings its own tail.
const STREAM_MAX_BYTES: usize = 64 * 1024;

/// Yields `bytes` in chunks of `lines` line breaks each — a newline, vertical
/// tab or form feed all move the terminal cursor down a row — with the
/// remainder in the final chunk. An escape sequence split across chunks is
/// reassembled by the transcript parser itself.
fn line_slices(bytes: &[u8], lines: usize) -> impl Iterator<Item = &[u8]> {
    let mut remaining = bytes;
    std::iter::from_fn(move || {
        if remaining.is_empty() {
            return None;
        }
        let wanted = lines.max(1) - 1;
        let end = remaining
            .iter()
            .enumerate()
            .filter(|(_, b)| matches!(b, b'\n' | 0x0b | 0x0c))
            .nth(wanted)
            .map_or(remaining.len(), |(at, _)| at + 1);
        let (head, tail) = remaining.split_at(end);
        remaining = tail;
        Some(head)
    })
}

/// See the module documentation.
pub struct SessionIo {
    state: Mutex<IoState>,
    changed: Condvar,
}

impl std::fmt::Debug for SessionIo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionIo").finish_non_exhaustive()
    }
}

/// What the monitor's last probe of the kernel found, tagged with the
/// generation it belongs to: once output or input moves, the old answer is
/// worthless.
struct ProbeWatch {
    verdict: Probe,
    epoch: u64,
}

/// A batch of keys being typed: the latest moment it will finish, and how many
/// calls have yet to report "done".
struct Typing {
    until: Option<Instant>,
    calls: usize,
}

struct IoState {
    /// When the session came into being — the origin launch waits from.
    created: Instant,
    transcript: Transcript,
    /// The screen — sessions with a terminal have one; a pipe has nothing to
    /// paint.
    screen: Option<Screen>,
    /// How many chunks of output have been absorbed so far — the number
    /// [`Mark`] compares.
    seq: u64,
    last_output: Option<Instant>,
    /// The monitor has reaped the process and drained its output.
    finished: bool,
    code: Option<i32>,
    /// Calls blocked in [`SessionIo::wait`] that have not yet reached
    /// `end_wait`.
    waiters: usize,
    /// A report covering the exit has been written since it happened.
    exit_reported: bool,
    /// The exit has been finalized (by the monitor or by a waiter).
    finalized: bool,
    /// The event loop has been told about this session.
    announced: bool,
    /// The program reads the terminal key by key (raw mode) — a menu, an
    /// editor, a readline prompt — so keys count as wanted wherever the cursor
    /// sits ([`IoState::keys_wanted`]).
    reading_keys: bool,
    /// Where the line currently being typed began, until Enter submits it
    /// ([`IoState::track_submitted_line`]).
    open_line: Option<(usize, usize)>,
    /// A non-empty primary prompt seen where some Node REPL line began. Its
    /// return, a continuation prompt, or the editor prompt means that line has
    /// been answered.
    repl_prompt: Option<String>,
    /// The terminal reads whole lines (canonical mode); `None` until the
    /// monitor has read the mode off the terminal. A single key cannot reach a
    /// program in line mode, so a screen it paints is a display, not a request
    /// for keys ([`IoState::paints_keys_screen`]).
    canonical: Option<bool>,
    /// When the current burst began ([`BURST_SPAN`]) — `None` before the first
    /// one and after input, whose answer starts a burst of its own.
    burst_began: Option<Instant>,
    /// Where the monitor's probe last saw the program blocked
    /// ([`crate::pty::probe`]) — any output or input resets it to
    /// [`Probe::Unknown`].
    probe: ProbeWatch,
    /// When input was last written — the probe's quiet period starts here too.
    last_input: Option<Instant>,
    /// The batch of keys being typed ([`SessionIo::typing_for`]).
    typing: Typing,
    /// The last look showed a screen rather than lines — a program editing the
    /// main screen in place keeps it so ([`IoState::screen_should_show`]).
    screen_view: bool,
    /// The program switched to the alternate screen but has not painted
    /// anything there yet ([`Screen::undrawn`]).
    awaiting_frame: bool,
    /// When the most recent alternate screen was first painted: a screen that
    /// never rests is watched for keys from its first frame onward
    /// ([`IoState::answer_started`]).
    drawn_at: Option<Instant>,
    /// The terminal reads whole lines with echo off — a password prompt
    /// (`pty::spawn::LineMode::hides_input`, read by the monitor).
    hidden_input: bool,
    /// [`IoState::seq`] at the last write of input: only output after it is
    /// the program's answer (`IoState::password_prompt`).
    input_seq: u64,
    /// [`IoState::seq`] at the model's last look: only output after it is news
    /// to the model ([`IoState::printed_after`]).
    looked_seq: u64,
    /// The last submission was a line at a password prompt: until the program
    /// prints visible text ([`Transcript::answered`]) it is still checking the
    /// password, and that silence must not end the call.
    awaiting_answer: bool,
    /// Output folded a second time as **data** — tabs and trailing spaces
    /// kept, both ends preserved when over the limit
    /// (`docs/tools/bash-tools.md`) — for the report of a command that exits
    /// inside launch. Sessions with a terminal only: a pipe's transcript is
    /// already data.
    data: Option<DataView>,
    /// The file all of the session's output is teed to; a report that had to
    /// truncate points at it ([`HeadTail::render`]).
    log: Option<std::path::PathBuf>,
    /// The model has looked at this session — the data view serves only that
    /// one launch-time "all output" report, never "what is new".
    looked: bool,
    /// The program has been on the alternate screen at some point: what it
    /// paints there is a screen and never data lines.
    alternate_used: bool,
    /// Processes the command left behind (`server & …`) were stopped with it —
    /// the report warns the model how to avoid that
    /// (`llm::zeroth_tools::REAPED_NOTE`).
    stranded: bool,
    /// [`IoState::seq`] when the model was last told "this session waits at a
    /// prompt nobody is watching" ([`SessionIo::take_unseen_prompt`]). While it
    /// is newer than [`IoState::looked_seq`] the model has not looked again,
    /// so it is not told twice.
    prompt_told_seq: u64,
}

/// Output viewed as data: the fold an ordinary piped command always gets, plus
/// the part kept for the model.
#[derive(Default)]
struct DataView {
    fold: Fold,
    kept: HeadTail,
}

/// A point in a session's output history, taken before a call writes input (or
/// when it launches). Everything that answers the call is counted from here,
/// including the echo of its own input that arrives before the wait begins.
#[derive(Debug, Clone, Copy)]
pub struct Mark {
    at: Instant,
    seq: u64,
}

/// How a wait ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitEnd {
    /// The session settled.
    Settled(Settle),
    /// The call's own cancellation fired (Esc).
    Cancelled,
    /// The handoff predicate fired (Ctrl+B on a running command).
    Handoff,
}

/// Who finalizes the exit the monitor has just recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Finish {
    /// Nobody is waiting: the monitor finalizes now, counting it unobserved.
    Now,
    /// A call is waiting; it finalizes on its way out.
    Waiter,
}

impl SessionIo {
    /// The session's shared state — with a screen when it has a terminal.
    #[must_use]
    pub fn new(tty: bool) -> Self {
        Self::with_waiters(tty, 0)
    }

    /// Like [`new`](Self::new), except the launching call is already registered
    /// as a waiter — so a command that exits before the call gets around to
    /// waiting still leaves the exit for that call to report.
    #[must_use]
    pub fn waited(tty: bool) -> Self {
        Self::with_waiters(tty, 1)
    }

    fn with_waiters(tty: bool, waiters: usize) -> Self {
        let blank = IoState {
            created: Instant::now(),
            transcript: if tty {
                Transcript::new()
            } else {
                Transcript::for_pipe()
            },
            screen: tty.then(Screen::default),
            seq: 0,
            last_output: None,
            finished: false,
            code: None,
            waiters,
            exit_reported: false,
            finalized: false,
            announced: false,
            reading_keys: false,
            open_line: None,
            repl_prompt: None,
            canonical: None,
            burst_began: None,
            probe: ProbeWatch {
                verdict: Probe::Unknown,
                epoch: 0,
            },
            last_input: None,
            typing: Typing {
                until: None,
                calls: 0,
            },
            screen_view: false,
            awaiting_frame: false,
            drawn_at: None,
            hidden_input: false,
            input_seq: 0,
            looked_seq: 0,
            awaiting_answer: false,
            data: tty.then(DataView::default),
            log: None,
            looked: false,
            alternate_used: false,
            stranded: false,
            prompt_told_seq: 0,
        };
        Self {
            state: Mutex::new(blank),
            changed: Condvar::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, IoState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Does the session have a terminal (and so a screen and input)?
    #[must_use]
    pub fn is_tty(&self) -> bool {
        self.lock().screen.is_some()
    }

    /// Where the session's output history stands right now (see [`Mark`]).
    #[must_use]
    pub fn mark(&self) -> Mark {
        let seq = self.lock().seq;
        Mark {
            at: Instant::now(),
            seq,
        }
    }

    /// Registers a call as a waiter — **before** it does anything — and
    /// returns the point it waits from. Every `begin_wait` owes one
    /// [`end_wait`](Self::end_wait).
    pub fn begin_wait(&self) -> Mark {
        let mut state = self.lock();
        state.waiters += 1;
        let seq = state.seq;
        Mark {
            at: Instant::now(),
            seq,
        }
    }

    /// The very beginning of the session — where launch waits from, so output
    /// that arrived before the launching call began to wait can still answer
    /// it.
    #[must_use]
    pub fn origin_mark(&self) -> Mark {
        let created = self.lock().created;
        Mark {
            at: created,
            seq: 0,
        }
    }

    /// Monitor: fold one chunk of output into both views. Returns the replies
    /// the terminal owes the program, and the lines this chunk completed (for
    /// the temporary output file).
    pub fn absorb(&self, bytes: &[u8]) -> (Vec<u8>, String) {
        let mut state = self.lock();
        let was_alternate = state.screen.as_ref().is_some_and(Screen::alternate);
        let replies = state
            .screen
            .as_mut()
            .map(|screen| screen.feed(bytes))
            .unwrap_or_default();
        let now = Instant::now();
        state.watch_frame(was_alternate, now);
        state.begin_burst_if_due(now);
        let committed = state.feed_views(bytes);
        state.note_output();
        drop(state);
        self.changed.notify_all();
        (replies, committed)
    }

    /// Monitor: the process has exited (`code`; `None` means by signal) and its
    /// output is drained. Returns the transcript's unfinished tail (for the
    /// temporary output file) and who finalizes the exit.
    pub fn finish(&self, code: Option<i32>) -> (String, Finish) {
        let mut state = self.lock();
        state.finished = true;
        state.code = code;
        if let Some(data) = state.data.as_mut() {
            let at_end = std::mem::take(&mut data.fold).finish();
            data.kept.push(&at_end);
        }
        let tail = state.take_tail();
        let finish = match state.waiters {
            0 => {
                state.finalized = true;
                Finish::Now
            }
            _ => Finish::Waiter,
        };
        drop(state);
        self.changed.notify_all();
        (tail, finish)
    }

    /// The exit code after the process has gone — `Some(None)` for a signal,
    /// `None` while it still runs.
    #[must_use]
    pub fn exit(&self) -> Option<Option<i32>> {
        let state = self.lock();
        state.finished.then_some(state.code)
    }

    /// The file all of the session's output is teed to; a report that must
    /// truncate points there so the model can read the rest.
    pub fn set_log(&self, path: std::path::PathBuf) {
        self.lock().log = Some(path);
    }

    /// Monitor: the command left processes of its own behind and they were
    /// stopped with it (see [`stranded`](Self::stranded)).
    pub fn set_stranded(&self) {
        self.lock().stranded = true;
    }

    /// Did the command leave processes it started — its own `server &` — behind,
    /// stopped together with it?
    #[must_use]
    pub fn stranded(&self) -> bool {
        self.lock().stranded
    }

    /// Monitor: has this session — announced, running, nobody waiting — come
    /// to rest asking for input since the model last looked, after at least
    /// `min_quiet` of stillness? Answered only once: otherwise a background dev
    /// server asking `Use another port? (Y/n)` would stay unseen until someone
    /// came looking, while a session already reported does not nag again before
    /// the model looks, so a program that keeps asking cannot pile up unread
    /// turns (`docs/tools/bash-tools.md`). Only a line that looks like a prompt
    /// counts (`IoState::unseen_question`); when a probe can see, a program
    /// busy at work is ruled out.
    pub fn take_unseen_prompt(&self, min_quiet: std::time::Duration) -> bool {
        let mut state = self.lock();
        let quiet = state.quiet_since().elapsed();
        let question = state.unseen_question()
            && quiet >= min_quiet
            && (state.password_prompt() || state.keys_wanted());
        if question {
            state.prompt_told_seq = state.seq;
        }
        question
    }

    /// Has the model looked at this session since its last "unseen prompt" was
    /// reported ([`take_unseen_prompt`](Self::take_unseen_prompt))? The event
    /// loop asks before sending that `… is waiting for input` notice: should a
    /// companion call's look have shown the prompt to the model first, the
    /// notice would trail the answer it is about
    /// (`docs/tools/bash-tools.md`).
    #[must_use]
    pub fn prompt_seen(&self) -> bool {
        let state = self.lock();
        state.prompt_told_seq <= state.looked_seq
    }

    /// Marks the session as announced to the event loop; `true` for the call
    /// that got there first (and so sends the event), `false` after that.
    pub fn announce(&self) -> bool {
        !std::mem::replace(&mut self.lock().announced, true)
    }

    /// Does the event loop know this session yet?
    #[must_use]
    pub fn announced(&self) -> bool {
        self.lock().announced
    }

    /// The screen as text, for the ↓ manager — `None` for a piped session.
    #[must_use]
    pub fn screen_text(&self) -> Option<String> {
        self.lock()
            .screen
            .as_ref()
            .map(|screen| screen.snapshot().rows.join("\n"))
    }

    /// Is the session sitting at a prompt **right now** — the screen waiting
    /// for keys, with as much quiet as a `kind` call from `since` needs
    /// ([`settle::prompt_quiet`]), or a full-screen program that has painted
    /// for [`settle::SCREEN_BUSY`] since the call's keys? That is the same
    /// verdict a wait would settle on, and a report written after a wait timed
    /// out still says so: a poll that saw nothing new ends in a timeout, but
    /// the program is no less at a prompt for it. Pipes never count, nor does
    /// anything after the exit.
    #[must_use]
    pub fn waiting(&self, kind: WaitKind, since: Mark) -> bool {
        let state = self.lock();
        // An input call that timed out may have left keys in flight. Their
        // delivery must start the quiet clock too, just as `wait` has it, so
        // this report and `bashlist` do not read the prompt those keys are
        // meant to answer as a fresh question.
        let quiet = state.quiet_since().elapsed();
        // A read the probe saw and a hidden line on the terminal are certain:
        // neither needs more quiet than any prompt does.
        let certain = state.probe.verdict == Probe::Reading || state.password_prompt();
        let needed = if certain {
            settle::PROMPT_QUIET
        } else {
            settle::prompt_quiet(kind, state.printed_after(kind, since))
        };
        // A full-screen program that never stops painting is forever waiting
        // for keys (`settle::SCREEN_BUSY`).
        let painting = state.paints_keys_screen()
            && state.printed_after(kind, since)
            && state.answer_started(since).elapsed() >= settle::SCREEN_BUSY;
        if state.finished {
            return false;
        }
        let at_prompt = quiet >= needed && (certain || state.keys_wanted());
        at_prompt || (painting && state.keys_wanted())
    }

    /// Should the monitor go ask the kernel where the program is blocked
    /// ([`crate::pty::probe`])? A call is waiting on the terminal, and
    /// [`PROBE_QUIET`] has passed since the last output or input — pipes are
    /// never asked, nor is a finished session.
    #[must_use]
    pub fn wants_probe(&self) -> bool {
        let state = self.lock();
        state.screen.is_some()
            && !state.finished
            && state.quiet_since().elapsed() >= PROBE_QUIET
            && (state.waiters > 0 || state.unseen_question())
    }

    /// Records what a probe found ([`crate::pty::probe::probe`]), waking any
    /// waiting call when it changes.
    pub fn set_probe(&self, probe: Probe) {
        if std::mem::replace(&mut self.lock().probe.verdict, probe) != probe {
            self.changed.notify_all();
        }
    }

    /// The current probe generation — the monitor uses it to be sure nothing
    /// moved between asking the kernel and writing the result back.
    #[must_use]
    pub fn probe_epoch(&self) -> u64 {
        self.lock().probe.epoch
    }

    /// Writes a probe result back, but only while the generation it was asked
    /// in is still current: output or input in between must discard the old
    /// verdict, or it could invent a read, or revive one whose input has just
    /// been consumed.
    pub fn set_probe_for(&self, epoch: u64, probe: Probe) {
        let changed = {
            let mut state = self.lock();
            state.probe.epoch == epoch
                && std::mem::replace(&mut state.probe.verdict, probe) != probe
        };
        if changed {
            self.changed.notify_all();
        }
    }

    /// Input is about to be written: only what the program paints from now on
    /// answers the keys — a menu moving its highlight, a line editor echoing —
    /// so its own earlier repaints no longer count as animation
    /// ([`Transcript::new_input`]). `typed` is what goes in; whether it can
    /// reach a line-reading program
    /// ([`crate::pty::keys::reaches_line_reader`]) decides if a password prompt
    /// still stands.
    pub fn note_input(&self, typed: &[u8]) {
        self.note(typed, false);
    }

    /// Keys typed into Node's own REPL: while a submitted line evaluates its
    /// terminal stays raw, and its echo does not count as a new prompt.
    pub fn note_repl_input(&self, typed: &[u8]) {
        self.note(typed, true);
    }

    fn note(&self, typed: &[u8], node_repl: bool) {
        let mut state = self.lock();
        state.track_submitted_line(typed, node_repl);
        // A password was handed over: the program only speaks once it has
        // checked it (sudo takes seconds), and the call waits for that answer.
        state.awaiting_answer = crate::pty::keys::submits_line(typed) && state.password_prompt();
        state.transcript.new_input();
        state.burst_began = None;
        // The read the probe saw is about to consume exactly these keys.
        state.probe.verdict = Probe::Unknown;
        state.probe.epoch += 1;
        state.last_input = Some(Instant::now());
        // Keys that can reach a line reader have answered its prompt; text
        // still being edited on the line has not, so a password prompt stays
        // standing.
        if crate::pty::keys::reaches_line_reader(typed) {
            state.input_seq = state.seq;
        }
    }

    /// The keys just handed to the writer take at most `bound` to finish — the
    /// longest pause the writer may leave between them
    /// ([`crate::pty::keys::typing_bound`]). Until the writer reports
    /// [`typed`](Self::typed) this counts as typing in progress: the last key
    /// is where the program's quiet period (and the probe's) begins.
    pub fn typing_for(&self, bound: Duration) {
        let mut state = self.lock();
        let ceiling = Instant::now() + bound;
        let until = state.typing.until.map_or(ceiling, |at| at.max(ceiling));
        state.typing.until = Some(until);
        state.last_input = Some(until);
        state.typing.calls += 1;
        state.probe.epoch += 1;
        state.probe.verdict = Probe::Unknown;
    }

    /// One call's keys are all out (the session's writer says so): once every
    /// call's are, typing ends at this instant.
    pub fn typed(&self) {
        let mut state = self.lock();
        state.typing.calls = state.typing.calls.saturating_sub(1);
        state.probe.epoch += 1;
        state.probe.verdict = Probe::Unknown;
        if state.typing.calls == 0 {
            let now = Instant::now();
            state.typing.until = Some(now);
            state.last_input = Some(now);
        }
        drop(state);
        self.changed.notify_all();
    }

    /// Are keys still going out?
    #[cfg(test)]
    fn typing(&self) -> bool {
        self.lock()
            .typing
            .until
            .is_some_and(|until| Instant::now() < until)
    }

    /// Records on its own whether the terminal reads whole lines with echo off
    /// — a password prompt (`pty::spawn::LineMode::hides_input`). A test seam
    /// covering one part of what [`set_line_mode`](Self::set_line_mode) records.
    #[cfg(test)]
    fn set_hidden_input(&self, hidden: bool) {
        if std::mem::replace(&mut self.lock().hidden_input, hidden) != hidden {
            self.changed.notify_all();
        }
    }

    /// Records on its own whether the program reads key by key — another test
    /// seam.
    #[cfg(test)]
    fn set_reading_keys(&self, reading_keys: bool) {
        let changed = {
            let mut state = self.lock();
            std::mem::replace(&mut state.reading_keys, reading_keys) != reading_keys
        };
        if changed {
            self.changed.notify_all();
        }
    }

    /// Is the session at a **password prompt** — reading a line with echo off,
    /// the prompt put up after the last input, and no probe seeing a process
    /// tree at work (`IoState::password_prompt`)? The report's first line names
    /// it (`pty::report::Waiting::Password`).
    #[must_use]
    pub fn password_prompt(&self) -> bool {
        self.lock().password_prompt()
    }

    /// Records how the program reads its terminal. The monitor reads the mode
    /// off the terminal when output arrives and on every idle poll
    /// (`pty::spawn::line_mode`): key by key, a whole line with echo off
    /// ([`LineMode::hides_input`]), or plain whole lines (canonical mode, where
    /// no single key can arrive). All three are written together, so a waiting
    /// call never judges the screen on half a mode.
    pub fn set_line_mode(&self, mode: LineMode) {
        let changed = {
            let mut state = self.lock();
            let before = (state.reading_keys, state.hidden_input, state.canonical);
            state.reading_keys = mode.reads_keys();
            state.hidden_input = mode.hides_input();
            state.canonical = Some(mode.canonical);
            before != (state.reading_keys, state.hidden_input, state.canonical)
        };
        if changed {
            self.changed.notify_all();
        }
    }

    /// Does the cursor's line end in `typed`, the cursor right behind it — text
    /// a call typed, a line editor echoed, Enter still to come
    /// ([`Screen::holds_at_cursor`])? Never on the alternate screen: a
    /// full-screen program inserts what is typed rather than holding a line.
    #[must_use]
    pub fn holds_typed(&self, typed: &str) -> bool {
        self.lock()
            .screen
            .as_ref()
            .is_some_and(|screen| !screen.alternate() && screen.holds_at_cursor(typed))
    }

    /// Modes the program has set that change what keys look like — cursor-key
    /// mode, bracketed paste ([`crate::pty::keys::encode`]). A pipe has none.
    #[must_use]
    pub fn modes(&self) -> crate::pty::keys::Modes {
        self.lock()
            .screen
            .as_ref()
            .map(Screen::modes)
            .unwrap_or_default()
    }

    /// Blocks until the session settles (see [`crate::pty::settle`]) — or the
    /// call's `cancelled` / `handoff` predicate fires — streaming what the
    /// upcoming look will report to `stream(settled, live)`
    /// ([`Transcript::take_stream`]): `settled` is text to append, `live` the
    /// live line replacing the last one streamed. The call must already be a
    /// waiter ([`begin_wait`](Self::begin_wait), or a launch on a
    /// [`waited`](Self::waited) session).
    pub fn wait(
        &self,
        kind: WaitKind,
        since: Mark,
        timeout: Duration,
        cancelled: &dyn Fn() -> bool,
        handoff: &dyn Fn() -> bool,
        stream: &mut dyn FnMut(&str, &str),
    ) -> WaitEnd {
        let mut streamer = Streamer::default();
        loop {
            let (pending, seen) = self.observe(&mut streamer, kind, since);
            if let Some(update) = pending {
                streamer.send(update, stream);
            }
            if let Some(settled) = settle::settle(kind, timeout, &seen) {
                // One last look past the throttle, so the cell comes to rest
                // where the report begins.
                let update = self.lock().transcript.take_stream();
                streamer.send(update, stream);
                return WaitEnd::Settled(settled);
            }
            if cancelled() {
                return WaitEnd::Cancelled;
            }
            if handoff() {
                return WaitEnd::Handoff;
            }
            self.park(&mut streamer, seen.exited);
        }
    }

    /// One observation of the wait loop: the update due to stream, and the
    /// snapshot [`settle::settle`] reads.
    fn observe(
        &self,
        streamer: &mut Streamer,
        kind: WaitKind,
        since: Mark,
    ) -> (Option<crate::pty::transcript::Stream>, Observation) {
        let mut state = self.lock();
        let now = Instant::now();
        let pending = streamer
            .pace
            .due(now, state.last_output)
            .then(|| state.transcript.take_stream());
        let output = state.printed_after(kind, since);
        let latest = if output {
            state.last_output.unwrap_or(since.at)
        } else {
            since.at
        };
        // The call's own keys go in one at a time, and the screen must answer
        // the last of them.
        let keys_done = state.typing.until.filter(|&until| until > since.at);
        let latest = keys_done.map_or(latest, |until| latest.max(until));
        let seen = Observation {
            elapsed: now.saturating_duration_since(since.at),
            quiet: now.saturating_duration_since(latest),
            output,
            awaiting_keys: state.keys_wanted(),
            reading: state.probe.verdict == Probe::Reading,
            secret: state.password_prompt(),
            answer_pending: state.password_in_flight(),
            typing: keys_done.is_some_and(|until| now < until),
            full_screen: state.paints_keys_screen(),
            undrawn: state.screen.as_ref().is_some_and(Screen::undrawn),
            since_keys: now.saturating_duration_since(state.answer_started(since)),
            exited: state.finished,
            busy: state.probe.verdict == Probe::Idle || state.progress_shown(),
            key_by_key: state.reading_keys,
        };
        (pending, seen)
    }

    /// Sleeps a little when there is nothing to do. An exit recorded after the
    /// observation above cuts the sleep short; so does the time left before a
    /// held update that is waiting for output to pause, so that it can be
    /// sampled inside the pause.
    fn park(&self, streamer: &mut Streamer, exited: bool) {
        let state = self.lock();
        if exited || !state.finished {
            let poll = streamer
                .pace
                .hold_left(Instant::now(), state.last_output)
                .map_or(WAIT_POLL, |left| {
                    left.clamp(Duration::from_millis(1), WAIT_POLL)
                });
            let _ = self
                .changed
                .wait_timeout(state, poll)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// The model's look: a report of everything since the previous look (see
    /// [`crate::pty::report`]) for a session in `status`. A report covering the
    /// exit ([`Status::Exited`], [`Status::Stopped`]) is the one that makes the
    /// exit **observed**.
    pub fn look(&self, session: &str, status: Status) -> String {
        let mut state = self.lock();
        let show_screen = state.screen_should_show();
        state.screen_view = show_screen;
        let data = state.data_for(&status);
        let update = state.transcript.take_update();
        state.looked_seq = state.seq;
        state.looked = true;
        let view = match &state.screen {
            _ if data.is_some() => View::Data {
                text: data.unwrap_or_default(),
            },
            // A full-screen program: its screen, with whatever the main screen
            // printed before it took over laid over the top (`git commit`'s
            // hint before the editor) — main-screen lines are not on the
            // alternate screen, so nothing appears twice.
            Some(screen) if screen.alternate() => View::Screen {
                before: update.text,
                snapshot: screen.snapshot(),
            },
            // A program painting on the main screen (`clear`, a `watch`-style
            // redraw, dialog — see `IoState::screen_should_show`): the screen
            // already holds the latest lines.
            Some(screen) if show_screen => View::Screen {
                before: String::new(),
                snapshot: screen.snapshot(),
            },
            _ => View::Lines {
                text: update.text,
                omitted: update.omitted_lines,
                at: state
                    .screen
                    .as_ref()
                    .map(|screen| screen.cursor_line())
                    .unwrap_or_default(),
            },
        };
        if matches!(status, Status::Exited(_) | Status::Stopped) {
            state.exit_reported = true;
        }
        report::report(session, status, &view)
    }

    /// A waiting call is done (its look has been taken too). Returns
    /// `Some(observed)` when this call must finalize the exit — the monitor
    /// left it to the waiters and this is the last to leave — where
    /// `observed` says whether a report covered the exit.
    pub fn end_wait(&self) -> Option<bool> {
        let mut state = self.lock();
        state.waiters = state.waiters.saturating_sub(1);
        if state.finished && !state.finalized && state.waiters == 0 {
            state.finalized = true;
            return Some(state.exit_reported);
        }
        None
    }
}

/// What a waiting call streams into a running cell ([`SessionIo::wait`]):
/// throttled to [`STREAM_INTERVAL`], sampled on frame boundaries ([`Pace`]),
/// sent only when something changed, with settled text capped at
/// [`STREAM_MAX_BYTES`].
struct Streamer {
    /// When to sample next.
    pace: Pace,
    /// The live line sent last.
    shown: String,
    /// Settled bytes sent so far.
    settled: usize,
}

impl Default for Streamer {
    fn default() -> Self {
        Self {
            pace: Pace::new(STREAM_INTERVAL),
            shown: String::new(),
            settled: 0,
        }
    }
}

impl Streamer {
    /// Hands `update` to `stream` — unless it changes nothing on screen.
    fn send(&mut self, update: crate::pty::transcript::Stream, stream: &mut dyn FnMut(&str, &str)) {
        let settled = if self.settled < STREAM_MAX_BYTES {
            self.settled += update.settled.len();
            update.settled
        } else {
            String::new()
        };
        if settled.is_empty() && update.live == self.shown {
            return;
        }
        stream(&settled, &update.live);
        self.shown = update.live;
    }
}

impl IoState {
    /// Quiet is measured from whichever came last, output or input. While keys
    /// are still being sent at intervals, `last_input` holds the moment they
    /// are expected to finish; the writer replaces it with the real time once
    /// all are out.
    fn quiet_since(&self) -> Instant {
        [self.last_output, self.last_input]
            .into_iter()
            .flatten()
            .max()
            .unwrap_or(self.created)
    }

    /// Is the program after keys? The probe is heard first
    /// ([`crate::pty::probe`]): a thread reading the terminal counts wherever
    /// the cursor is, and a process tree with every process at work counts busy
    /// whatever the screen shows. With no probe verdict the screen decides: a
    /// screen it paints for its own keys
    /// ([`Self::paints_keys_screen`] — not a display left in line mode to read
    /// whole lines) always looks like a wait; otherwise a prompt at the cursor
    /// ([`Screen::cursor_mid_line`]) or a key-by-key program, wherever the
    /// cursor is — unless the line under the cursor is an **animation**
    /// ([`Transcript::cursor_line_animated`]): a progress bar or spinner parks
    /// the cursor exactly where a prompt would sit, then holds still for a
    /// while. Pipes never count.
    fn keys_wanted(&self) -> bool {
        match self.probe.verdict {
            Probe::Reading => self.screen.is_some(),
            Probe::Idle | Probe::Elsewhere => false,
            Probe::Polling | Probe::Unknown => self.screen_shows_wait(),
        }
    }

    /// Does the **screen** say the program is after keys — the verdict
    /// [`Self::keys_wanted`] falls back to when the probe has none?
    fn screen_shows_wait(&self) -> bool {
        // A submitted password can leave the old prompt on screen while
        // terminal control sequences still arrive. Only visible text is an
        // answer; a read the probe truly saw still wins in `keys_wanted`.
        if self.password_in_flight() {
            return false;
        }
        // A screen switched to but not yet painted has nothing to answer.
        self.screen.as_ref().is_some_and(|screen| {
            if screen.undrawn() {
                return false;
            }
            let animated = self.transcript.cursor_line_animated();
            let at_prompt = !animated && self.cursor_at_prompt(screen);
            let keyed = !animated && self.reading_keys && !self.transcript.line_held();
            self.paints_keys_screen() || keyed || at_prompt
        })
    }

    /// A hidden cursor is common both for progress displays and for prompt
    /// libraries. Only evidence that output is being updated rules it out, so
    /// a hidden menu or question still shows once the old lines are erased.
    fn cursor_at_prompt(&self, screen: &Screen) -> bool {
        screen.cursor_mid_line() && !self.progress_shown()
    }

    /// Certain evidence of progress likewise keeps a silence from ending an
    /// input call early while a command behind a relay is still at work.
    fn progress_shown(&self) -> bool {
        self.screen.as_ref().is_some_and(Screen::cursor_hidden)
            && (self.transcript.redrew_above_output() || self.transcript.cursor_line_progress())
    }

    /// Holds a line submitted at a Node REPL prompt until its next prompt —
    /// even if logs are printed while it evaluates. Multi-line submissions and
    /// lines begun where there is no prompt (`.editor`) keep the old input
    /// behaviour. Type-ahead and an unprocessed Ctrl+C do not break an existing
    /// hold.
    fn track_submitted_line(&mut self, typed: &[u8], node_repl: bool) {
        let (row, col) = self.transcript.cursor();
        let open = self.open_line.filter(|&(open_row, _)| open_row == row);
        let began = open.unwrap_or((row, col));
        if node_repl && open.is_none() && col > 0 && !self.transcript.line_held() {
            let prompt = self.transcript.cursor_prefix();
            if !matches!(prompt.as_str(), "... " | "| ") {
                self.repl_prompt = Some(prompt);
            }
        }
        let enters = typed
            .iter()
            .filter(|&&b| matches!(b, b'\r' | b'\n'))
            .count();
        if enters == 0 {
            self.open_line = Some(began);
            return;
        }
        self.open_line = None;
        let one_line = enters == 1 && matches!(typed.last(), Some(b'\r' | b'\n'));
        if node_repl && one_line && began.1 > 0 && !self.transcript.in_alt_screen() {
            self.transcript.hold_line();
        }
    }

    /// Native Node keeps its terminal raw while a top-level await evaluates. A
    /// line of newline-terminated log output does not mean ready: wait for a
    /// new primary or continuation prompt, or for the editor banner — the next
    /// input after it has no visible prompt.
    fn release_repl_line(&mut self) {
        if !self.transcript.line_held() || self.transcript.cursor_on_held_line() {
            return;
        }
        let prefix = self.transcript.cursor_prefix();
        let prompted = matches!(prefix.as_str(), "... " | "| ")
            || self.repl_prompt.as_ref().is_some_and(|p| p == &prefix);
        let editor = prefix.is_empty()
            && self.transcript.previous_line().as_deref()
                == Some("// Entering editor mode (Ctrl+D to finish, Ctrl+C to cancel)");
        if prompted || editor {
            self.transcript.release_line();
        }
    }

    /// Might this session be asking something nobody has seen — announced,
    /// running, no call waiting, output since the model last looked, no report
    /// since — judging purely by the shape of the screen: a prompt at the
    /// cursor, a key-by-key program, or a whole line read with echo off? The
    /// monitor probes such a session ([`SessionIo::wants_probe`]) so that
    /// [`SessionIo::take_unseen_prompt`] can tell a question from a program at
    /// work; a log line that ends at the start of a line never counts.
    fn unseen_question(&self) -> bool {
        let fresh = self.seq > self.looked_seq && self.prompt_told_seq <= self.looked_seq;
        let hidden = self.screen.is_some() && self.hidden_input && self.seq > self.input_seq;
        self.announced
            && self.waiters == 0
            && !self.finished
            && fresh
            && (hidden || self.screen_shows_wait())
    }

    /// Should a look show the **screen** — a program painting on the main
    /// screen? Absolute positioning since the last look turns it on; output
    /// that only edits in place — backspace, relative or column moves,
    /// inserting or deleting a character (`Transcript::edited_in_place`) —
    /// keeps it, because dialog, once drawn, moves its focus by nothing else;
    /// ordinary line output turns it off again, so a plain command after
    /// `clear` reads as lines once more.
    fn screen_should_show(&self) -> bool {
        if self.transcript.screen_addressed() {
            true
        } else if self.seq > self.looked_seq && !self.transcript.edited_in_place() {
            false
        } else {
            self.screen_view
        }
    }

    /// When the screen's answer for a call from `since` begins: the moment its
    /// last key went out, or later — the first frame of a screen switched to
    /// after that ([`IoState::drawn_at`]). A program that took seconds to paint
    /// anything is watched from its first frame rather than reported
    /// half-drawn.
    fn answer_started(&self, since: Mark) -> Instant {
        let last_key = self
            .typing
            .until
            .filter(|&until| until > since.at)
            .unwrap_or(since.at);
        self.drawn_at
            .filter(|&drawn| drawn > last_key)
            .unwrap_or(last_key)
    }

    /// Is the program **painting a screen it wants keys for** — a full-screen
    /// program on the alternate screen, or one that redraws the main screen by
    /// cursor positioning while reading key by key (`top`)? Such a program may
    /// never fall quiet ([`settle::SCREEN_BUSY`]). Commands that use screen
    /// addressing for a progress bar (apt's scrolling region) read whole lines
    /// and do not count — nor does a **display** on the alternate screen that
    /// leaves the terminal in line mode (`gh run watch`, a `tput smcup` loop),
    /// since any program using keys there would turn line mode off first. A
    /// relay keeps the terminal raw, so what it carries still counts; so does a
    /// mode not yet read.
    fn paints_keys_screen(&self) -> bool {
        self.screen.as_ref().is_some_and(|screen| {
            if screen.undrawn() {
                return false;
            }
            (screen.alternate() && !self.in_line_mode())
                || (self.transcript.screen_addressed() && self.reading_keys)
        })
    }

    /// Does the terminal read whole lines — canonical mode, as the monitor last
    /// read it? `false` while the mode is unknown.
    fn in_line_mode(&self) -> bool {
        self.canonical == Some(true)
    }

    /// Is the terminal reading a line with echo off — a password prompt — and
    /// did the program put it up after the last input? Keys just typed at a
    /// prompt reach a program still in its old mode: until it answers, that is
    /// an answer on its way, not a second prompt. The probe takes precedence
    /// here as in [`Self::keys_wanted`]: a process tree all at work, or one
    /// blocked on something other than the terminal, has echo off of its own
    /// accord (to swallow type-ahead) and is not asking anything. Pipes never
    /// count.
    fn password_prompt(&self) -> bool {
        let on_the_way = self.awaiting_answer && !self.transcript.answered();
        self.screen.is_some()
            && self.hidden_input
            && self.seq > self.input_seq
            && (self.probe.verdict == Probe::Reading || !on_the_way)
            && !matches!(self.probe.verdict, Probe::Idle | Probe::Elsewhere)
    }

    /// Has a submitted password gone without a visible answer yet? A newline, a
    /// space or terminal control is not enough to establish another prompt,
    /// even while echo stays off during the check.
    fn password_in_flight(&self) -> bool {
        self.awaiting_answer && !self.transcript.answered()
    }

    /// For a `kind` call from `since`, has the program printed anything new? A
    /// launch or input call sees anything since it began — the answer to what
    /// it did. A plain wait sees anything since the model last looked: a
    /// question that comes up while the model is deciding whether to wait is as
    /// new as one that comes up during the wait.
    fn printed_after(&self, kind: WaitKind, since: Mark) -> bool {
        let from = if kind == WaitKind::Wait {
            since.seq.min(self.looked_seq)
        } else {
            since.seq
        };
        self.seq > from
    }

    /// The transcript's unfinished tail — the last line, with no newline to end
    /// it.
    fn take_tail(&mut self) -> String {
        self.transcript.take_rest()
    }

    /// After the monitor has just fed a chunk in, updates the alternate
    /// screen's "first frame" bookkeeping.
    fn watch_frame(&mut self, was_alternate: bool, now: Instant) {
        let Some(alternate) = self.screen.as_ref().map(Screen::alternate) else {
            return;
        };
        self.alternate_used |= alternate || was_alternate;
        if alternate && !was_alternate {
            self.awaiting_frame = true;
        }
        let still_blank = self.screen.as_ref().is_some_and(Screen::undrawn);
        if self.awaiting_frame && (!alternate || !still_blank) {
            self.awaiting_frame = false;
            if alternate {
                self.drawn_at = Some(now);
            }
        }
    }

    /// Starts a new burst once [`BURST_SPAN`] has passed since the last one
    /// began.
    fn begin_burst_if_due(&mut self, now: Instant) {
        if self
            .burst_began
            .is_none_or(|began| now.saturating_duration_since(began) >= BURST_SPAN)
        {
            self.transcript.new_burst();
            self.burst_began = Some(now);
        }
    }

    /// Folds one chunk into both views and returns the lines it completed. It
    /// is fed a slice at a time: one newline trims the transcript to its
    /// retention cap, and if a chunk held more lines than the cap, lines the
    /// stream (the session's log) had not taken yet would be lost.
    fn feed_views(&mut self, bytes: &[u8]) -> String {
        let mut committed = String::new();
        for slice in line_slices(bytes, STREAM_SLICE_LINES) {
            self.transcript.feed(slice);
            committed.push_str(&self.transcript.take_committed());
        }
        self.release_repl_line();
        if let Some(data) = self.data.as_mut() {
            data.fold.feed(bytes);
            let lines = data.fold.take_settled();
            data.kept.push(&lines);
        }
        committed
    }

    /// A chunk of output has landed: history advances one step, the probe
    /// verdict lapses, and quiet starts over.
    fn note_output(&mut self) {
        self.seq += 1;
        self.probe.epoch += 1;
        self.last_output = Some(Instant::now());
        self.probe.verdict = Probe::Unknown;
    }

    /// When a command exits inside launch and has only written ordinary lines,
    /// reports the output as data — kept at both ends
    /// (`docs/tools/bash-tools.md`). Must be read before the transcript's look
    /// resets what it noticed.
    fn data_for(&self, status: &Status) -> Option<String> {
        let fits = matches!(status, Status::Exited(_))
            && !self.looked
            && !self.alternate_used
            && !self.transcript.screen_addressed()
            && !self.transcript.edited_in_place();
        fits.then(|| {
            self.data
                .as_ref()
                .map(|data| data.kept.render(self.log.as_deref()))
        })
        .flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pty::report::Waiting;
    use std::sync::Arc;

    /// A budget no test should ever hit; only settling or exit should end
    /// these waits.
    const BUDGET: Duration = Duration::from_secs(10);

    fn never() -> bool {
        false
    }

    /// Waits without streaming or cancelling, giving up after `budget`.
    fn wait_for(term: &SessionIo, kind: WaitKind, from: Mark, budget: Duration) -> WaitEnd {
        term.wait(kind, from, budget, &never, &never, &mut |_, _| {})
    }

    /// A wait with plenty of budget.
    fn wait_until(term: &SessionIo, kind: WaitKind, from: Mark) -> WaitEnd {
        wait_for(term, kind, from, BUDGET)
    }

    fn status_input() -> Status {
        Status::Running {
            waiting: Waiting::Input,
        }
    }

    fn status_calm() -> Status {
        Status::Running {
            waiting: Waiting::No,
        }
    }

    fn input_report(term: &SessionIo) -> String {
        term.look("s1", status_input())
    }

    fn calm_report(term: &SessionIo) -> String {
        term.look("s1", status_calm())
    }

    /// The model takes a look; the report's contents do not matter here.
    fn take_look(term: &SessionIo) {
        let _ = calm_report(term);
    }

    /// A stand-in monitor: after `pause`, absorb `pieces` one after another.
    fn feed_after(term: &Arc<SessionIo>, pause: Duration, pieces: &'static [&'static [u8]]) {
        let term = Arc::clone(term);
        std::thread::spawn(move || {
            std::thread::sleep(pause);
            for piece in pieces {
                term.absorb(piece);
            }
        });
    }

    /// The same, with a full burst span between pieces.
    fn feed_spaced(term: &Arc<SessionIo>, pieces: &'static [&'static [u8]]) {
        let term = Arc::clone(term);
        std::thread::spawn(move || {
            for piece in pieces {
                std::thread::sleep(BURST_SPAN + Duration::from_millis(50));
                term.absorb(piece);
            }
        });
    }

    /// Sleeps past the prompt quiet period.
    fn pause_prompt_quiet() {
        std::thread::sleep(settle::PROMPT_QUIET + Duration::from_millis(100));
    }

    #[test]
    fn tty_sessions_get_a_screen_pipes_do_not() {
        assert!(SessionIo::new(true).is_tty());
        assert!(!SessionIo::new(false).is_tty());
        assert!(SessionIo::new(false).screen_text().is_none());
    }

    #[test]
    fn a_prompt_settles_and_the_report_says_so() {
        let term = Arc::new(SessionIo::new(true));
        let from = term.begin_wait();
        feed_after(
            &term,
            Duration::from_millis(30),
            &[b"Python 3\r\n", b">>> "],
        );
        assert_eq!(
            wait_until(&term, WaitKind::Launch, from),
            WaitEnd::Settled(Settle::Prompt)
        );
        assert_eq!(
            input_report(&term),
            "Running (session s1, waiting for input)\nPython 3\n>>>"
        );
        assert_eq!(term.end_wait(), None, "still running: nothing to close");
    }

    #[test]
    fn an_alternate_screen_is_waited_for_its_first_frame() {
        // btop 1.4 switches to the alternate screen and probes for a GPU
        // before painting a thing: launch must show the first frame, not a
        // blank screen two seconds after "it never drew anything".
        let term = Arc::new(SessionIo::waited(true));
        term.absorb(b"\x1b[?1049h\x1b[?25l");
        let from = term.origin_mark();
        assert!(
            !term.waiting(WaitKind::Launch, from),
            "nothing to answer yet"
        );
        feed_after(&term, Duration::from_millis(2_500), &[b"\x1b[1;1fCPU  5%"]);
        let began = Instant::now();
        assert_eq!(
            wait_until(&term, WaitKind::Launch, from),
            WaitEnd::Settled(Settle::Prompt)
        );
        assert!(began.elapsed() >= Duration::from_millis(2_500));
        assert!(term.look("s", status_input()).contains("CPU  5%"));
    }

    #[test]
    fn a_late_first_frame_is_reported_in_full() {
        // A frame arrives in pieces, a beat apart and seconds after the
        // switch: a call sampling two seconds in — the longest a never-resting
        // screen is observed — would end on the first piece and see a quarter
        // of the frame. The first frame deserves the same patience as the
        // answer to a first key.
        let term = Arc::new(SessionIo::waited(true));
        term.absorb(b"\x1b[?1049h\x1b[?25l");
        let from = term.origin_mark();
        feed_after(&term, Duration::from_millis(2_200), &[b"\x1b[1;1Htop half"]);
        feed_after(
            &term,
            Duration::from_millis(2_260),
            &[b"\x1b[20;1Hbottom half"],
        );
        assert_eq!(
            wait_until(&term, WaitKind::Launch, from),
            WaitEnd::Settled(Settle::Prompt)
        );
        let report = term.look("s", status_input());
        assert!(report.contains("bottom half"), "{report}");
    }

    #[test]
    fn a_main_screen_edited_in_place_stays_a_screen() {
        // dialog paints its menu on the main screen with absolute positioning,
        // then only moves the focus by columns and colours: the next look would
        // say "no new output" and the model would never learn that Tab moved
        // the focus to Cancel.
        let term = SessionIo::new(true);
        term.absorb(b"\x1b[H\x1b[2J\x1b[3;5H< \x1b[7mOK\x1b[m >  < Cancel >");
        assert!(term.look("s", status_input()).contains("Screen ("));
        term.absorb(b"\r\x1b[6C\x1b[mOK\x1b[6C\x1b[7mCancel\x1b[m");
        let report = term.look("s", status_input());
        assert!(report.contains("Screen ("), "{report}");
        assert!(report.contains("\"Cancel\""), "named focus: {report}");
        // Ordinary lines follow — the program is gone and the shell is
        // printing — so the view goes back to lines.
        term.absorb(b"\r\n$ ls\r\nfile.txt\r\n$ ");
        let report = term.look("s", status_input());
        assert!(!report.contains("Screen ("), "{report}");
    }

    #[test]
    fn typed_keys_end_the_typing_early() {
        // The writer paces keys to the program and finishes long before the
        // worst-case bound: where it says "all out", the call starts counting
        // the program's quiet period.
        let term = Arc::new(SessionIo::new(true));
        term.absorb(b"\x1b[?1049h> apple\r\n  banana");
        let from = term.begin_wait();
        term.note_input(b"\x1b[B");
        term.typing_for(Duration::from_secs(30));
        term.absorb(b"\x1b[H  apple\r\n> banana");
        term.typed();
        let began = Instant::now();
        assert_eq!(
            wait_until(&term, WaitKind::Input, from),
            WaitEnd::Settled(Settle::Prompt)
        );
        let took = began.elapsed();
        assert!(took < Duration::from_secs(5), "{took:?}");
    }

    #[test]
    fn typing_lasts_until_every_call_is_out() {
        // One call stops halfway while another call's keys remain: the first
        // batch being out does not mean the second is.
        let term = SessionIo::new(true);
        term.typing_for(Duration::from_secs(30));
        term.typing_for(Duration::from_secs(30));
        term.typed();
        assert!(term.typing(), "the second call's keys are still going");
        term.typed();
        assert!(!term.typing());
    }

    #[test]
    fn a_wait_covers_the_typing_of_its_keys() {
        // Keys go out one every so often (`pty::keys`): a menu that settled
        // after the first one has not answered the rest, so the call waits
        // until the last key and the stillness that follows it.
        let term = Arc::new(SessionIo::new(true));
        term.absorb(b"\x1b[?1049h> apple\r\n  banana");
        let from = term.begin_wait();
        term.note_input(b"\x1b[B");
        term.typing_for(Duration::from_millis(900));
        term.absorb(b"\x1b[H  apple\r\n> banana");
        let began = Instant::now();
        assert_eq!(
            wait_until(&term, WaitKind::Input, from),
            WaitEnd::Settled(Settle::Prompt)
        );
        let took = began.elapsed();
        assert!(took >= Duration::from_millis(1_300), "{took:?}");
    }

    #[test]
    fn a_screen_that_never_rests_is_answered_within_seconds() {
        // `watch -n 0.1`, a clock, a gauge: never quiet, yet still a program
        // that takes keys — the call gets its screen back after SCREEN_BUSY.
        let term = Arc::new(SessionIo::new(true));
        term.absorb(b"\x1b[?1049h\x1b[H00.0");
        let from = term.begin_wait();
        let drawer = {
            let term = Arc::clone(&term);
            std::thread::spawn(move || {
                for n in 1..=40 {
                    std::thread::sleep(Duration::from_millis(100));
                    term.absorb(format!("\x1b[H{:02}.{}", n / 10, n % 10).as_bytes());
                }
            })
        };
        let began = Instant::now();
        let end = wait_until(&term, WaitKind::Input, from);
        let took = began.elapsed();
        assert_eq!(end, WaitEnd::Settled(Settle::Prompt));
        assert!(took >= settle::SCREEN_BUSY, "{took:?}");
        assert!(
            took < settle::SCREEN_BUSY + Duration::from_millis(500),
            "{took:?}"
        );
        assert!(
            term.waiting(WaitKind::Input, from),
            "the report says it takes keys"
        );
        drawer.join().unwrap();
    }

    #[test]
    fn a_key_reading_main_screen_answers_like_a_full_one() {
        // `top` repaints the main screen by cursor positioning and reads key by
        // key — the same shape as a full-screen program. Commands using
        // positioning for a progress bar (apt's scrolling region) read whole
        // lines and are waited out as before.
        for takes_keys in [true, false] {
            let term = Arc::new(SessionIo::new(true));
            term.set_reading_keys(takes_keys);
            term.absorb(b"\x1b[H\x1b[2Jtop - 00.0");
            let from = term.begin_wait();
            let drawer = {
                let term = Arc::clone(&term);
                std::thread::spawn(move || {
                    for n in 1..=30 {
                        std::thread::sleep(Duration::from_millis(100));
                        term.absorb(format!("\x1b[Htop - {:02}.{}", n / 10, n % 10).as_bytes());
                    }
                })
            };
            let end = wait_for(&term, WaitKind::Input, from, Duration::from_millis(2_600));
            let wanted = if takes_keys {
                Settle::Prompt
            } else {
                Settle::Timeout
            };
            assert_eq!(end, WaitEnd::Settled(wanted), "takes keys: {takes_keys}");
            drawer.join().unwrap();
        }
    }

    /// A terminal mode as the monitor reads it off the terminal
    /// (`pty::spawn::line_mode`).
    const fn layout(canonical: bool, echo: bool, opost: bool) -> LineMode {
        LineMode {
            canonical,
            echo,
            processed_output: opost,
        }
    }

    /// Line-by-line reading.
    const LINE_MODE: LineMode = layout(true, true, true);
    /// Key-by-key reading with echo off (readline, a menu).
    const KEY_BY_KEY: LineMode = layout(false, false, true);
    /// Raw through and through — a relay.
    const RELAY: LineMode = layout(false, false, false);
    /// A whole line read with echo off — a password prompt.
    const HIDDEN_LINE: LineMode = layout(true, false, true);

    /// The frame `gh run watch` paints: the alternate screen cleared from the
    /// top-left, a status block, the cursor parked at column zero one line
    /// below — not a byte of it reads keys.
    const GH_FRAME: &[u8] = b"\x1b[?1049h\x1b[0;0H\x1b[JRefreshing run status every 30 seconds. \
        Press Ctrl+C to quit.\r\n\r\n* v0.7.0 Release \xc2\xb7 36209800650\r\n\r\nJOBS\r\n\
        * build (ID 108313779167)\r\n";

    #[test]
    fn a_line_mode_display_on_the_alternate_screen_asks_nothing() {
        // `gh run watch`: the alternate screen repaints every few seconds
        // while the terminal stays in line mode, where a single key cannot
        // reach the program. A full-screen program that takes keys turns line
        // mode off first; one that leaves it on is a display, and a quiet
        // screen is not a prompt, whichever call looks.
        let term = SessionIo::waited(true);
        term.set_line_mode(LINE_MODE);
        term.absorb(GH_FRAME);
        std::thread::sleep(settle::PROMPT_QUIET + Duration::from_millis(50));
        for kind in [WaitKind::Launch, WaitKind::Input, WaitKind::Wait] {
            assert!(!term.waiting(kind, term.origin_mark()), "{kind:?}");
        }
    }

    #[test]
    fn a_wait_rides_out_a_line_mode_display() {
        // The reported case: `gh run watch` is started in the background and
        // then waited on. Its first frame — unseen, quiet between repaints —
        // ended the wait as "waiting for input" within seconds, and the model
        // killed a command doing exactly what it had asked for.
        let term = Arc::new(SessionIo::new(true));
        term.set_line_mode(LINE_MODE);
        term.absorb(GH_FRAME);
        std::thread::sleep(settle::WAIT_PROMPT_QUIET);
        let from = term.begin_wait();
        let end = wait_for(&term, WaitKind::Wait, from, Duration::from_millis(1_500));
        assert_eq!(end, WaitEnd::Settled(Settle::Timeout));
        let waiting =
            report::Waiting::of(term.waiting(WaitKind::Wait, from), term.password_prompt());
        let report = term.look("s1", Status::Running { waiting });
        assert!(
            report.starts_with("Running (session s1)\nScreen ("),
            "{report}"
        );
    }

    #[test]
    fn a_line_mode_display_waits_out_like_a_batch_command() {
        // A full-screen program that never stops painting is forever waiting
        // for keys, so launch gets its screen back after SCREEN_BUSY; a
        // display in line mode waits for no keys and runs to the end like any
        // command printing as it works. Line mode alone tells them apart: a
        // key-by-key reader, a relay keeping the terminal raw, and a mode not
        // yet read all keep the screen's answer.
        for (mode, wanted) in [
            (Some(LINE_MODE), Settle::Timeout),
            (Some(KEY_BY_KEY), Settle::Prompt),
            (Some(RELAY), Settle::Prompt),
            (None, Settle::Prompt),
        ] {
            let term = Arc::new(SessionIo::waited(true));
            if let Some(mode) = mode {
                term.set_line_mode(mode);
            }
            term.absorb(b"\x1b[?1049h\x1b[H00.0");
            let drawer = {
                let term = Arc::clone(&term);
                std::thread::spawn(move || {
                    for n in 1..=30 {
                        std::thread::sleep(Duration::from_millis(100));
                        term.absorb(format!("\x1b[H{:02}.{}", n / 10, n % 10).as_bytes());
                    }
                })
            };
            let end = wait_for(
                &term,
                WaitKind::Launch,
                term.origin_mark(),
                Duration::from_millis(2_600),
            );
            assert_eq!(end, WaitEnd::Settled(wanted), "{mode:?}");
            drawer.join().unwrap();
        }
    }

    #[test]
    fn the_alternate_screen_still_asks_when_a_key_can_reach_it() {
        // Line mode only rules out single keys: a key-by-key reader, a relay
        // behind another program that keeps the terminal raw, and a mode not
        // yet read are all still waiting for keys wherever the cursor sits.
        // In line mode, a prompt at the cursor, a read the kernel saw and a
        // line read with echo off remain questions.
        let make = |mode: Option<LineMode>, text: &[u8], probe: Option<Probe>| {
            let term = SessionIo::new(true);
            if let Some(mode) = mode {
                term.set_line_mode(mode);
            }
            term.absorb(text);
            if let Some(probe) = probe {
                term.set_probe(probe);
            }
            std::thread::sleep(settle::PROMPT_QUIET + Duration::from_millis(50));
            term
        };
        for mode in [Some(KEY_BY_KEY), Some(RELAY), None] {
            let term = make(mode, GH_FRAME, None);
            assert!(
                term.waiting(WaitKind::Launch, term.origin_mark()),
                "{mode:?}"
            );
        }
        let prompt = make(Some(LINE_MODE), b"\x1b[?1049h\x1b[HName: ", None);
        assert!(
            prompt.waiting(WaitKind::Launch, prompt.origin_mark()),
            "a prompt by the cursor"
        );
        let read = make(Some(LINE_MODE), GH_FRAME, Some(Probe::Reading));
        assert!(
            read.waiting(WaitKind::Launch, read.origin_mark()),
            "a read the kernel saw"
        );
        let secret = make(Some(HIDDEN_LINE), GH_FRAME, None);
        assert!(secret.password_prompt(), "a line read with echo off");
        assert!(secret.waiting(WaitKind::Launch, secret.origin_mark()));
    }

    #[test]
    fn a_background_line_mode_display_asks_nothing() {
        // Nobody is waiting and the screen has changed since the model's last
        // look: the monitor would tell the model about a question it never saw
        // — but a display in line mode asks nothing, so not even a probe runs.
        let term = SessionIo::new(true);
        term.announce();
        term.set_line_mode(LINE_MODE);
        term.absorb(GH_FRAME);
        std::thread::sleep(PROBE_QUIET + Duration::from_millis(20));
        assert!(!term.wants_probe(), "nothing shaped like a question");
        assert!(!term.take_unseen_prompt(Duration::ZERO));
        // The same screen with a key-by-key reader behind it is still worth
        // telling the model about.
        let menu = SessionIo::new(true);
        menu.announce();
        menu.set_line_mode(KEY_BY_KEY);
        menu.absorb(GH_FRAME);
        assert!(menu.take_unseen_prompt(Duration::ZERO));
    }

    #[test]
    fn a_program_waiting_elsewhere_asks_nothing_nor_is_busy() {
        // Between two network calls the event loop leaves `Fetching... `
        // unterminated: the kernel sees it waiting on a socket, not on the
        // terminal (`pty::probe::Probe::Elsewhere`). Not a prompt — but not a
        // busy process tree either, so the quiet line hands the input call back
        // as usual.
        let term = Arc::new(SessionIo::new(true));
        let from = term.begin_wait();
        term.absorb(b"Fetching... ");
        term.set_probe(Probe::Elsewhere);
        assert_eq!(
            wait_until(&term, WaitKind::Input, from),
            WaitEnd::Settled(Settle::Quiet)
        );
        assert!(!term.waiting(WaitKind::Input, from));
    }

    #[test]
    fn a_program_waiting_elsewhere_poses_no_question() {
        // Echo off, a prompt-shaped line in a background session, a screen on
        // a raw-mode terminal: as soon as the kernel sees the program waiting
        // for something other than the terminal, none of it is asking.
        let hidden = SessionIo::new(true);
        hidden.absorb(b"Password: ");
        hidden.set_hidden_input(true);
        hidden.set_probe(Probe::Elsewhere);
        assert!(!hidden.password_prompt());
        let background = SessionIo::new(true);
        background.announce();
        background.absorb(b"Continue? ");
        background.set_probe(Probe::Elsewhere);
        assert!(!background.take_unseen_prompt(Duration::ZERO));
        let display = SessionIo::new(true);
        display.set_line_mode(KEY_BY_KEY);
        display.absorb(GH_FRAME);
        display.set_probe(Probe::Elsewhere);
        std::thread::sleep(settle::PROMPT_QUIET + Duration::from_millis(50));
        assert!(!display.waiting(WaitKind::Launch, display.origin_mark()));
    }

    #[test]
    fn an_echo_before_the_wait_still_answers_it() {
        // The mark is taken before the input is written: output landing between
        // the write and the wait still lets the call settle at the prompt.
        let term = Arc::new(SessionIo::new(true));
        let from = term.begin_wait();
        term.absorb(b">>> 1+1\r\n2\r\n>>> ");
        let began = Instant::now();
        assert_eq!(
            wait_until(&term, WaitKind::Input, from),
            WaitEnd::Settled(Settle::Prompt)
        );
        assert!(began.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn a_launch_waits_from_the_sessions_start() {
        // Output that arrived before the launch call began waiting still
        // answers it — the prompt is not mistaken for silence.
        let term = SessionIo::waited(true);
        term.absorb(b"Name? ");
        let began = Instant::now();
        assert_eq!(
            wait_until(&term, WaitKind::Launch, term.origin_mark()),
            WaitEnd::Settled(Settle::Prompt)
        );
        assert!(
            began.elapsed() < Duration::from_secs(2),
            "not the line-quiet fallback"
        );
    }

    #[test]
    fn the_stream_matches_what_the_look_reports() {
        // The running cell shows exactly what the look hands the model: lines
        // out of cursor reach are appended once, lines within reach are
        // replaced as they redraw (`docs/tools/interactive-shell.md`).
        let term = Arc::new(SessionIo::new(true));
        let from = term.begin_wait();
        feed_spaced(
            &term,
            &[
                b"Downloading\r\n",
                b"  10%",
                b"\r  50%",
                b"\r 100%\r\ndone\r\n$ ",
            ],
        );
        let mut view = String::new();
        let mut live_len = 0;
        let mut frames = Vec::new();
        let end = term.wait(
            WaitKind::Launch,
            from,
            BUDGET,
            &never,
            &never,
            &mut |settled, live| {
                live_len =
                    zeroth_model::tools::apply_tool_screen(&mut view, live_len, settled, live);
                frames.push(view.clone());
            },
        );
        assert_eq!(end, WaitEnd::Settled(Settle::Prompt));
        assert_eq!(view, "Downloading\n 100%\ndone\n$");
        assert!(
            frames.iter().any(|frame| frame == "Downloading\n  50%"),
            "it streamed as the bar moved: {frames:?}"
        );
        assert!(
            frames.iter().all(|frame| frame.matches('%').count() <= 1),
            "a redrawn frame never lingers beside the next: {frames:?}"
        );
        assert_eq!(
            input_report(&term),
            format!("Running (session s1, waiting for input)\n{view}")
        );
    }

    #[test]
    fn a_frame_written_in_pieces_never_arrives_half_drawn() {
        // npm's spinner writes each frame as three pieces — column move, erase,
        // glyph — which the monitor reads separately. Sampling in between shows
        // the cell the line just erased: blank, back to `Running…`, the box
        // jumping from frame to frame. An update that comes due must wait for
        // output to pause, and the pieces of one frame never pause between them
        // (`pty::pace`).
        //
        // The one millisecond between pieces is spinning, not sleeping: a sleep
        // lasts until the scheduler returns, which under load — the whole suite
        // on three cores of macOS — can pass the throttle's settling window and
        // cut a frame at a pause that never happened.
        use std::sync::atomic::{AtomicBool, Ordering};
        let term = Arc::new(SessionIo::new(true));
        let from = term.begin_wait();
        let done = Arc::new(AtomicBool::new(false));
        {
            let term = Arc::clone(&term);
            let done = Arc::clone(&done);
            std::thread::spawn(move || {
                term.absorb("installing\r\n⠋".as_bytes());
                for glyph in "⠙⠹⠸⠼⠴⠦⠧⠇⠏⠋⠙⠹⠸⠼".chars() {
                    std::thread::sleep(Duration::from_millis(60));
                    term.absorb(b"\x1b[1G\x1b[0K");
                    let apart = std::time::Instant::now() + Duration::from_millis(1);
                    while std::time::Instant::now() < apart {
                        std::hint::spin_loop();
                    }
                    term.absorb(glyph.to_string().as_bytes());
                }
                std::thread::sleep(Duration::from_millis(60));
                done.store(true, Ordering::SeqCst);
            });
        }
        let mut view = String::new();
        let mut live_len = 0;
        let mut frames = Vec::new();
        let end = term.wait(
            WaitKind::Launch,
            from,
            BUDGET,
            &|| done.load(Ordering::SeqCst),
            &never,
            &mut |settled, live| {
                live_len =
                    zeroth_model::tools::apply_tool_screen(&mut view, live_len, settled, live);
                frames.push(view.clone());
            },
        );
        assert_eq!(end, WaitEnd::Cancelled);
        assert!(
            frames.len() >= 5,
            "it streamed as the spinner turned: {frames:?}"
        );
        assert!(
            frames.iter().all(|frame| {
                frame
                    .strip_prefix("installing\n")
                    .is_some_and(|glyph| glyph.chars().count() == 1)
            }),
            "a frame reached the cell half drawn: {frames:?}"
        );
    }

    #[test]
    fn lines_past_the_cursor_settle_once_into_the_stream() {
        let term = Arc::new(SessionIo::new(true));
        let from = term.begin_wait();
        let log: String = (1..=60).map(|n| format!("line {n}\r\n")).collect();
        term.absorb(log.as_bytes());
        term.absorb(b"$ ");
        let mut view = String::new();
        let mut live_len = 0;
        let mut settled_all = String::new();
        let _ = term.wait(
            WaitKind::Launch,
            from,
            BUDGET,
            &never,
            &never,
            &mut |settled, live| {
                settled_all.push_str(settled);
                live_len =
                    zeroth_model::tools::apply_tool_screen(&mut view, live_len, settled, live);
            },
        );
        assert!(
            settled_all.starts_with("line 1\nline 2\n"),
            "{settled_all:?}"
        );
        assert!(
            !settled_all.contains("line 60"),
            "the tail is still in reach"
        );
        assert_eq!(
            input_report(&term),
            format!("Running (session s1, waiting for input)\n{view}")
        );
    }

    #[test]
    fn an_unwatched_exit_is_finalized_at_once() {
        let term = SessionIo::new(true);
        term.absorb(b"bye\r\n");
        let (rest, finish) = term.finish(Some(0));
        assert_eq!(finish, Finish::Now);
        assert_eq!(rest, "", "the finished line went to the stream already");
        assert_eq!(term.exit(), Some(Some(0)));
    }

    #[test]
    fn a_waited_exit_is_observed() {
        let term = Arc::new(SessionIo::new(true));
        let from = term.begin_wait();
        let monitor = {
            let term = Arc::clone(&term);
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(30));
                term.absorb(b"done\r\n");
                term.finish(Some(0)).1
            })
        };
        assert_eq!(
            wait_until(&term, WaitKind::Input, from),
            WaitEnd::Settled(Settle::Exited)
        );
        assert_eq!(monitor.join().unwrap(), Finish::Waiter);
        // Never looked at before: the whole output, as data.
        assert_eq!(
            term.look("s1", Status::Exited(Some(0))),
            "Exit code: 0\ndone\n"
        );
        assert_eq!(term.end_wait(), Some(true), "the report covered the exit");
        assert_eq!(term.end_wait(), None, "finalized once");
    }

    #[test]
    fn an_exit_missed_by_the_report_finalizes_unobserved() {
        // The monitor finishes while the call sits between "settled" and
        // "look": the call reports a running session, so the exit still owes
        // the model a notice.
        let term = SessionIo::new(true);
        let _ = term.begin_wait();
        assert_eq!(term.finish(Some(0)).1, Finish::Waiter);
        let _ = calm_report(&term);
        assert_eq!(term.end_wait(), Some(false));
    }

    #[test]
    fn a_registered_waiter_keeps_the_exit_it_caused() {
        // `kill` ends it and `input` may type `exit` — the exit can land before
        // the call reaches its wait. Registered first, the call still owns it.
        let term = SessionIo::new(true);
        let from = term.begin_wait();
        assert_eq!(term.finish(None).1, Finish::Waiter, "left to the call");
        assert_eq!(
            wait_until(&term, WaitKind::Wait, from),
            WaitEnd::Settled(Settle::Exited)
        );
        let _ = term.look("s1", Status::Stopped);
        assert_eq!(term.end_wait(), Some(true), "observed");
        // A launch is born a waiter.
        let launched = SessionIo::waited(true);
        assert_eq!(launched.finish(Some(0)).1, Finish::Waiter);
    }

    #[test]
    fn cancel_and_handoff_both_end_a_wait() {
        let term = SessionIo::new(true);
        let from = term.begin_wait();
        assert_eq!(
            term.wait(
                WaitKind::Wait,
                from,
                BUDGET,
                &|| true,
                &never,
                &mut |_, _| {}
            ),
            WaitEnd::Cancelled
        );
        let _ = term.end_wait();
        let from = term.begin_wait();
        assert_eq!(
            term.wait(
                WaitKind::Wait,
                from,
                BUDGET,
                &never,
                &|| true,
                &mut |_, _| {}
            ),
            WaitEnd::Handoff
        );
        let _ = term.end_wait();
    }

    #[test]
    fn a_wait_ends_at_its_budget() {
        let term = SessionIo::new(true);
        let from = term.begin_wait();
        assert_eq!(
            wait_for(&term, WaitKind::Wait, from, Duration::from_millis(60)),
            WaitEnd::Settled(Settle::Timeout)
        );
    }

    #[test]
    fn a_full_screen_program_is_reported_as_a_screen() {
        let term = SessionIo::new(true);
        term.absorb(b"$ vim\r\n\x1b[?1049h\x1b[H\x1b[2J~\r\n~");
        assert_eq!(
            input_report(&term),
            "Running (session s1, waiting for input)\n$ vim\n\
             Screen (40x120, cursor at line 2, column 2 \u{2014} \"~\u{2038}\"):\n~\n~",
            "the line typed before the program took over, then its screen"
        );
        // Back on the main screen, the next look is lines again.
        term.absorb(b"\x1b[?1049l$ ");
        assert_eq!(
            input_report(&term),
            "Running (session s1, waiting for input)\n$"
        );
    }

    #[test]
    fn a_pipe_has_no_screen_and_waits_for_no_keys() {
        let term = Arc::new(SessionIo::new(false));
        let from = term.begin_wait();
        feed_after(&term, Duration::from_millis(10), &[b"prompt? "]);
        assert_eq!(
            wait_for(&term, WaitKind::Wait, from, Duration::from_millis(900)),
            WaitEnd::Settled(Settle::Timeout),
            "stdin is /dev/null"
        );
        assert_eq!(calm_report(&term), "Running (session s1)\nprompt?");
    }

    #[test]
    fn pipe_lines_start_at_the_left_edge() {
        // A background server's log: read with terminal newlines in mind, a
        // pipe's bare `\n` would keep the column, so every line would begin
        // where the previous one ended — and once past MAX_LINE_CHARS the
        // newest line would be dropped whole.
        let term = SessionIo::new(false);
        let log: String = (1..=400)
            .map(|n| format!("127.0.0.1 - - \"GET /{n} HTTP/1.1\" 200 -\n"))
            .collect();
        term.absorb(log.as_bytes());
        let report = calm_report(&term);
        let mut lines = report.lines();
        assert_eq!(lines.next(), Some("Running (session s1)"));
        assert_eq!(
            lines.next(),
            Some("127.0.0.1 - - \"GET /1 HTTP/1.1\" 200 -")
        );
        assert_eq!(
            lines.last(),
            Some("127.0.0.1 - - \"GET /400 HTTP/1.1\" 200 -")
        );
        assert!(
            report.lines().all(|line| !line.starts_with(' ')),
            "{report}"
        );
    }

    #[test]
    fn a_session_at_its_prompt_still_reports_waiting() {
        // A poll that saw no new output ends in a timeout rather than settling
        // at the prompt — but the program still sits at its prompt, and the
        // report has to keep saying so (a model told only "Running" would keep
        // polling).
        let term = SessionIo::new(true);
        term.absorb(b"Full name: ");
        assert!(
            !term.waiting(WaitKind::Input, term.origin_mark()),
            "not while the prompt is still arriving"
        );
        std::thread::sleep(settle::PROMPT_QUIET + Duration::from_millis(50));
        assert!(term.waiting(WaitKind::Input, term.origin_mark()));
        assert!(
            !term.waiting(WaitKind::Wait, term.origin_mark()),
            "a wait that saw the prompt arrive gives it longer"
        );
        // A call met the prompt and reported it; the model polls again.
        take_look(&term);
        let from = term.begin_wait();
        assert_eq!(
            wait_for(&term, WaitKind::Wait, from, Duration::from_millis(60)),
            WaitEnd::Settled(Settle::Timeout)
        );
        assert!(
            term.waiting(WaitKind::Wait, from),
            "a wait that saw nothing new: it sat at its prompt throughout"
        );
        let _ = input_report(&term);
        assert!(
            term.waiting(WaitKind::Wait, from),
            "a look does not change where it stands"
        );
        assert_eq!(
            term.look(
                "s1",
                Status::Running {
                    waiting: report::Waiting::of(
                        term.waiting(WaitKind::Wait, from),
                        term.password_prompt()
                    )
                }
            ),
            "Running (session s1, waiting for input)\n\
             (no new output — still at: Full name:)"
        );
    }

    #[test]
    fn a_report_ignores_a_prompt_its_keys_are_answering() {
        // bashsend may run out of budget while keys are still queued for paced
        // sending. Neither its report, bashlist, nor a zero-budget bashwait may
        // take the old prompt for one asking again.
        let term = SessionIo::new(true);
        term.absorb(b"Ready> ");
        term.lock().last_output = Some(Instant::now() - Duration::from_secs(5));
        let from = term.begin_wait();
        term.note_input(b"\x1b[C");
        term.typing_for(Duration::from_secs(30));
        for kind in [WaitKind::Input, WaitKind::Wait] {
            assert!(!term.waiting(kind, from), "{kind:?}: keys are still queued");
        }
    }

    #[test]
    fn a_report_counts_quiet_from_the_last_key() {
        let term = SessionIo::new(true);
        term.absorb(b"Ready> ");
        term.lock().last_output = Some(Instant::now() - Duration::from_secs(5));
        let from = term.begin_wait();
        term.note_input(b"\x1b[C");
        term.typing_for(Duration::from_secs(30));
        term.typed();
        assert!(
            !term.waiting(WaitKind::Input, from),
            "the program has not had time to answer the last key"
        );
        term.lock().last_input = Some(Instant::now() - settle::PROMPT_QUIET);
        assert!(term.waiting(WaitKind::Input, from));
    }

    #[test]
    fn a_report_of_an_unseen_prompt_waits_for_queued_keys() {
        let term = SessionIo::new(true);
        term.announce();
        term.note_input(b"\x1b[C");
        term.typing_for(Duration::from_secs(30));
        term.absorb(b"Ready> ");
        term.lock().last_output = Some(Instant::now() - Duration::from_secs(5));
        assert!(
            !term.take_unseen_prompt(Duration::from_secs(3)),
            "the input already queued can answer this prompt"
        );
        term.typed();
        assert!(
            !term.take_unseen_prompt(Duration::from_secs(3)),
            "the program still needs time to answer the delivered keys"
        );
        term.lock().last_input = Some(Instant::now() - Duration::from_secs(3));
        assert!(term.take_unseen_prompt(Duration::from_secs(3)));
    }

    /// A Node REPL after `await sleep(8000)` was typed at its prompt: the line
    /// echoed, Enter left a bare newline, and then nothing happens until the
    /// promise settles — the terminal stays raw the whole time, the event
    /// loop's wait holding it (`Probe::Polling`). Returned with the mark taken
    /// where the typing call began.
    fn node_awaiting() -> (Arc<SessionIo>, Mark) {
        let term = Arc::new(SessionIo::waited(true));
        term.set_line_mode(KEY_BY_KEY);
        term.absorb(b"Welcome to Node.js v22.22.2.\r\n> ");
        let from = term.mark();
        term.note_repl_input(b"await sleep(8000)\r");
        term.absorb(b"await sleep(8000)\r\r\n");
        (term, from)
    }

    #[test]
    fn an_unanswered_node_line_is_no_prompt() {
        // Measured: every call entering a top-level await returned "waiting for
        // input" within half a second, and so did every bashwait after it — the
        // model could not wait at all. Kernel, mode and cursor all look like a
        // REPL at its prompt; what differs is that the line typed there has not
        // been answered.
        let (term, from) = node_awaiting();
        pause_prompt_quiet();
        assert!(!term.waiting(WaitKind::Input, from), "still evaluating");
        assert_eq!(
            wait_until(&term, WaitKind::Input, from),
            WaitEnd::Settled(Settle::Quiet),
            "running, not asking"
        );
        term.absorb(b"\x1b[90mundefined\x1b[39m\r\n> ");
        pause_prompt_quiet();
        assert!(term.waiting(WaitKind::Input, from), "back at its prompt");
    }

    #[test]
    fn a_node_await_runs_on_through_newline_logs() {
        let (term, _) = node_awaiting();
        for log in [b"starting\r\n".as_slice(), b"tick\r\n"] {
            term.absorb(log);
            for probe in [Probe::Unknown, Probe::Polling] {
                term.set_probe(probe);
                assert!(!term.lock().keys_wanted(), "a log is no REPL response");
            }
        }
        term.absorb(b"42\r\n> ");
        assert!(
            term.lock().keys_wanted(),
            "the next prompt answers the line"
        );
        term.absorb(b"\r\n");
        assert!(term.lock().keys_wanted(), "the prompt released the hold");
    }

    #[test]
    fn a_node_hold_allows_editor_continuations_and_nested_questions() {
        for split in [false, true] {
            let term = SessionIo::waited(true);
            term.set_line_mode(KEY_BY_KEY);
            term.absorb(b"> ");
            if split {
                term.note_repl_input(b".edi");
                term.absorb(b".edi");
                term.note_repl_input(b"tor\r");
                term.absorb(b"tor\r\r\n");
            } else {
                term.note_repl_input(b".editor\r");
                term.absorb(b".editor\r\r\n");
            }
            term.absorb(b"// Entering editor mode (Ctrl+D to finish, Ctrl+C to cancel)\r\n");
            assert!(term.lock().keys_wanted(), "editor reads at column zero");
            term.note_repl_input(b"const x = 1\r");
            term.absorb(b"const x = 1\r\n");
            assert!(term.lock().keys_wanted(), "editor accepts the next line");
        }
        let (term, _) = node_awaiting();
        term.absorb(b"... ");
        assert!(term.lock().keys_wanted(), "incomplete JavaScript continues");
        term.absorb(b"\r\n");
        assert!(term.lock().keys_wanted(), "continuation releases the hold");

        let (term, _) = node_awaiting();
        term.absorb(b"Name? ");
        assert!(
            term.lock().keys_wanted(),
            "a nested question has a cursor prompt"
        );
        term.absorb(b"\r\n");
        term.set_probe(Probe::Reading);
        assert!(term.lock().keys_wanted(), "a proven terminal read wins");
    }

    #[test]
    fn a_node_hold_remembers_a_custom_prompt_across_splits() {
        let term = SessionIo::waited(true);
        term.set_line_mode(KEY_BY_KEY);
        term.absorb(b"custom> ");
        term.note_repl_input(b"await ");
        term.absorb(b"await ");
        term.note_repl_input(b"x\r");
        term.absorb(b"x\r\r\ncustom> unrelated log\r\n");
        assert!(
            !term.lock().keys_wanted(),
            "the prompt prefix inside a log is no answer"
        );

        term.absorb(b"42\r\ncustom> ");
        term.absorb(b"\r\n");
        assert!(
            term.lock().keys_wanted(),
            "the exact prompt released the hold"
        );
    }

    #[test]
    fn a_continuation_releases_the_hold_but_keeps_the_primary_prompt() {
        let term = SessionIo::waited(true);
        term.set_line_mode(KEY_BY_KEY);
        term.absorb(b"> ");
        term.note_repl_input(b"if (true) {\r");
        term.absorb(b"if (true) {\r\r\n| ");
        assert!(
            !term.lock().transcript.line_held(),
            "the continuation is ready"
        );
        term.note_repl_input(b"await x; }\r");
        term.absorb(b"await x; }\r\r\nstarting\r\n");
        assert!(!term.lock().keys_wanted(), "the continued evaluation runs");
        term.absorb(b"42\r\n> ");
        term.absorb(b"\r\n");
        assert!(
            term.lock().keys_wanted(),
            "the original prompt released the hold"
        );
    }

    #[test]
    fn a_pure_wait_outlasts_an_unanswered_node_line() {
        let (term, _) = node_awaiting();
        let _ = calm_report(&term);
        let from = term.begin_wait();
        feed_after(
            &term,
            Duration::from_millis(1_500),
            &[b"\x1b[90mundefined\x1b[39m\r\n> "],
        );
        let began = Instant::now();
        assert_eq!(
            wait_until(&term, WaitKind::Wait, from),
            WaitEnd::Settled(Settle::Prompt)
        );
        assert!(
            began.elapsed() >= Duration::from_millis(1_500),
            "waited for the answer, not the half second a prompt gets"
        );
        let _ = term.end_wait();
    }

    #[test]
    fn only_one_node_line_waits_for_its_answer() {
        let raw = || {
            let term = SessionIo::waited(true);
            term.set_line_mode(KEY_BY_KEY);
            term
        };
        // `.editor` mode: the line is typed from column zero with no prompt in
        // front of it — its silence is waiting for the next line.
        let term = raw();
        term.absorb(
            b"> .editor\r\n// Entering editor mode (Ctrl+D to finish, Ctrl+C to cancel)\r\n",
        );
        term.note_repl_input(b"function f() {\r");
        term.absorb(b"function f() {\r\n");
        pause_prompt_quiet();
        assert!(
            term.waiting(WaitKind::Launch, term.origin_mark()),
            "typed at no prompt"
        );
        // A line typed in two goes, from where the first one started.
        let term = raw();
        term.absorb(b"\r\n");
        term.note_repl_input(b"function f() {");
        term.absorb(b"function f() {");
        term.note_repl_input(b"\r");
        term.absorb(b"\r\n");
        pause_prompt_quiet();
        assert!(
            term.waiting(WaitKind::Launch, term.origin_mark()),
            "began at no prompt"
        );
        let term = raw();
        term.absorb(b"> ");
        term.note_repl_input(b"await x");
        term.absorb(b"await x");
        term.note_repl_input(b"\r");
        term.absorb(b"\r\r\n");
        pause_prompt_quiet();
        assert!(
            !term.waiting(WaitKind::Launch, term.origin_mark()),
            "began at the prompt"
        );
        // Several lines submitted at once: the screen cannot say which one is
        // still running.
        let term = raw();
        term.absorb(b"> ");
        term.note_repl_input(b"const x = 1\rawait x\r");
        term.absorb(b"const x = 1\r\r\n");
        pause_prompt_quiet();
        assert!(
            term.waiting(WaitKind::Launch, term.origin_mark()),
            "several lines"
        );
        // Another program: a question was answered, and then it reads lines with
        // no prompt at all (`How many numbers? 3`, then the numbers).
        let term = raw();
        term.absorb(b"How many numbers? ");
        term.note_input(b"3\r");
        term.absorb(b"3\r\r\n");
        pause_prompt_quiet();
        assert!(
            term.waiting(WaitKind::Launch, term.origin_mark()),
            "not Node's REPL"
        );
    }

    #[test]
    fn the_answer_wait_outlasts_typeahead_and_a_swallowed_ctrl_c() {
        // Keys typed while the await runs are buffered by the REPL and not
        // echoed; the Ctrl+C it swallows itself lets it keep evaluating.
        let (term, from) = node_awaiting();
        term.note_repl_input(b"1 + 1\r");
        term.note_repl_input(b"\x03");
        pause_prompt_quiet();
        assert!(!term.waiting(WaitKind::Input, from));
        term.absorb(b"Uncaught Error: Script execution was interrupted by SIGINT\r\n> ");
        pause_prompt_quiet();
        assert!(term.waiting(WaitKind::Input, from));
    }

    #[test]
    fn a_background_repl_mid_line_is_not_reported() {
        let term = SessionIo::new(true);
        term.set_line_mode(KEY_BY_KEY);
        term.absorb(b"> ");
        term.note_repl_input(b"await sleep(8000)\r");
        term.absorb(b"await sleep(8000)\r\r\n");
        term.announce();
        assert!(!term.take_unseen_prompt(Duration::ZERO), "still evaluating");
        term.absorb(b"undefined\r\n> ");
        assert!(
            term.take_unseen_prompt(Duration::ZERO),
            "back at its prompt"
        );
    }

    #[test]
    fn a_key_by_key_reader_waits_wherever_its_cursor_sits() {
        // A menu on the main screen leaves the cursor at the start of a fresh
        // line — no prompt by the cursor rule — but it has put the terminal in
        // raw key-by-key mode: it is waiting for keys.
        let term = Arc::new(SessionIo::new(true));
        term.absorb(b"? Pick a fruit\r\n> Apple\r\n  Banana\r\n");
        term.set_reading_keys(true);
        let began = Instant::now();
        assert_eq!(
            wait_until(&term, WaitKind::Launch, term.origin_mark()),
            WaitEnd::Settled(Settle::Prompt)
        );
        assert!(
            began.elapsed() < settle::LINE_QUIET,
            "settled as a prompt, not by the line-quiet fallback"
        );
        assert!(term.waiting(WaitKind::Input, term.origin_mark()));
        // Back to reading whole lines: the cursor rule decides again.
        term.set_reading_keys(false);
        assert!(!term.waiting(WaitKind::Input, term.origin_mark()));
    }

    #[test]
    fn an_in_place_redraw_is_no_prompt() {
        // A progress bar redrawn in place after `\r` leaves the cursor behind
        // it, just like a prompt — but a line changing in place over and over
        // is an animation, however long it rests.
        let term = Arc::new(SessionIo::new(true));
        let from = term.begin_wait();
        feed_spaced(
            &term,
            &[b" 10% [#---] ", b"\r 20% [##--] ", b"\r 30% [###-] "],
        );
        assert_eq!(
            wait_for(&term, WaitKind::Input, from, Duration::from_millis(1_500)),
            WaitEnd::Settled(Settle::Timeout)
        );
        assert!(!term.waiting(WaitKind::Input, from));
    }

    #[test]
    fn a_question_after_an_in_place_redraw_is_a_prompt() {
        let term = Arc::new(SessionIo::new(true));
        let from = term.begin_wait();
        feed_spaced(
            &term,
            &[b" 10%", b"\r 20%", b"\r 30%", b"\r\nContinue? [Y/n] "],
        );
        let began = Instant::now();
        assert_eq!(
            wait_until(&term, WaitKind::Input, from),
            WaitEnd::Settled(Settle::Prompt)
        );
        assert!(began.elapsed() < settle::LINE_QUIET);
    }

    #[test]
    fn a_redraw_answering_the_keys_just_typed_is_still_a_prompt() {
        // A menu moves its highlight on every key; what it drew before the model
        // typed must not turn this redraw into an animation.
        let term = SessionIo::new(true);
        for frame in [
            &b"? Pick: Apple"[..],
            b"\r? Pick: Banana",
            b"\r? Pick: Cherry",
        ] {
            term.absorb(frame);
            std::thread::sleep(BURST_SPAN + Duration::from_millis(50));
        }
        std::thread::sleep(settle::PROMPT_QUIET);
        assert!(
            !term.waiting(WaitKind::Input, term.origin_mark()),
            "redrawn by nobody's keys"
        );
        let from = term.begin_wait();
        term.note_input(b"\x1b[B");
        term.absorb(b"\r? Pick: Durian");
        let began = Instant::now();
        assert_eq!(
            wait_until(&term, WaitKind::Input, from),
            WaitEnd::Settled(Settle::Prompt)
        );
        assert!(began.elapsed() < settle::LINE_QUIET);
    }

    #[test]
    fn typed_text_held_at_the_prompt_is_seen_at_the_cursor() {
        // A line editor echoes what was typed at the prompt and holds it until
        // Enter; the cursor rests right behind it.
        let term = SessionIo::new(true);
        term.absorb(b">>> print(1)");
        assert!(term.holds_typed("print(1)"));
        assert!(!term.holds_typed("print(2)"));
        // A full-screen program inserts what is typed — a line in an editor's
        // buffer is not a line waiting for Enter.
        let vim = SessionIo::new(true);
        vim.absorb(b"\x1b[?1049h\x1b[Hhello world");
        assert!(!vim.holds_typed("world"));
        assert!(
            !SessionIo::new(false).holds_typed("x"),
            "no screen, no prompt"
        );
    }

    #[test]
    fn a_row_that_merely_ends_like_the_key_holds_nothing() {
        // Typing `1` into top: its last row happens to end in `1`, but the
        // cursor sits at the screen edge, far away from it — the key went into
        // the program, not onto a line waiting for Enter.
        let term = SessionIo::new(true);
        term.absorb(b"   21 root   rt   0 S  0.0  0:00.27 migration/1\x1b[1;120H");
        assert!(!term.holds_typed("1"));
        let term = SessionIo::new(true);
        term.absorb(b">>> x = 1");
        assert!(term.holds_typed("x = 1"), "right after it, it is held");
    }

    #[test]
    fn a_program_seen_reading_its_terminal_waits_with_no_prompt() {
        // `read x`, `cat`: nothing on the screen asks anything, yet the probe saw
        // the read (`pty::probe`) — launch settles as "waiting" at once.
        let term = Arc::new(SessionIo::waited(true));
        term.set_probe(Probe::Reading);
        let began = Instant::now();
        assert_eq!(
            wait_until(&term, WaitKind::Launch, term.origin_mark()),
            WaitEnd::Settled(Settle::Prompt)
        );
        assert!(
            began.elapsed() < settle::LINE_QUIET,
            "not the quiet fallback"
        );
        assert!(term.waiting(WaitKind::Launch, term.origin_mark()));
    }

    #[test]
    fn a_program_seen_at_work_is_busy_whatever_its_screen_shows() {
        // `Working... ` sits above a sleeping command, prompt-shaped, but every
        // process is at work: not a prompt (`pty::probe`).
        let term = Arc::new(SessionIo::new(true));
        let from = term.begin_wait();
        term.absorb(b"Working... ");
        term.set_probe(Probe::Idle);
        assert_eq!(
            wait_for(&term, WaitKind::Input, from, Duration::from_millis(1_200)),
            WaitEnd::Settled(Settle::Timeout)
        );
        assert!(!term.waiting(WaitKind::Input, from));
        // New output voids that conclusion: the screen decides again.
        term.absorb(b"\r\nContinue? ");
        std::thread::sleep(settle::PROMPT_QUIET + Duration::from_millis(50));
        assert!(term.waiting(WaitKind::Input, from));
    }

    #[test]
    fn a_probe_started_before_new_output_cannot_hide_its_question() {
        let term = SessionIo::new(true);
        term.absorb(b"Working...\r\n");
        // The monitor starts walking /proc from here. The command asks its
        // question before that walk has reported its earlier work.
        let epoch = term.probe_epoch();
        term.absorb(b"Continue? [y/N] ");
        term.set_probe_for(epoch, Probe::Idle);
        assert!(
            term.lock().keys_wanted(),
            "discard the obsolete busy verdict"
        );
        term.set_probe_for(term.probe_epoch(), Probe::Idle);
        assert!(!term.lock().keys_wanted(), "accept a current verdict");
    }

    #[test]
    fn every_input_boundary_invalidates_an_in_flight_probe() {
        let term = SessionIo::new(true);
        for change in [
            SessionIo::note_input as fn(&SessionIo, &[u8]),
            SessionIo::note_repl_input,
        ] {
            let epoch = term.probe_epoch();
            change(&term, b"answer\r");
            term.set_probe_for(epoch, Probe::Reading);
            assert_eq!(term.lock().probe.verdict, Probe::Unknown);
        }
        let epoch = term.probe_epoch();
        term.typing_for(Duration::from_secs(1));
        term.set_probe_for(epoch, Probe::Reading);
        assert_eq!(term.lock().probe.verdict, Probe::Unknown);
        let epoch = term.probe_epoch();
        term.typed();
        term.set_probe_for(epoch, Probe::Reading);
        assert_eq!(term.lock().probe.verdict, Probe::Unknown);
        term.set_probe_for(term.probe_epoch(), Probe::Reading);
        assert_eq!(term.lock().probe.verdict, Probe::Reading);
    }

    #[test]
    fn a_command_that_exits_in_its_launch_reports_its_output_as_data() {
        // Tabs and trailing spaces are data the model copies verbatim
        // (`docs/tools/bash-tools.md`); the transcript is meant for people and
        // expands and trims them.
        let term = Arc::new(SessionIo::waited(true));
        term.absorb(b"col1\tcol2   \r\n");
        let _ = term.finish(Some(0));
        assert_eq!(
            wait_until(&term, WaitKind::Launch, term.origin_mark()),
            WaitEnd::Settled(Settle::Exited)
        );
        assert_eq!(
            term.look("s1", Status::Exited(Some(0))),
            "Exit code: 0\ncol1\tcol2   \n"
        );
    }

    #[test]
    fn a_long_launch_output_keeps_both_ends_and_names_its_log() {
        let term = Arc::new(SessionIo::waited(true));
        term.set_log(std::path::PathBuf::from("/tmp/t/b1.output"));
        for n in 1..=20_000 {
            term.absorb(format!("{n}\r\n").as_bytes());
        }
        let _ = term.finish(Some(0));
        let report = term.look("s1", Status::Exited(Some(0)));
        assert!(report.starts_with("Exit code: 0\n1\n2\n3\n"), "{report}");
        assert!(
            report.contains("lines omitted — the full output is in /tmp/t/b1.output]\n"),
            "{report}"
        );
        assert!(report.ends_with("\n19999\n20000\n"), "{report}");
    }

    #[test]
    fn output_that_moves_back_over_its_lines_keeps_the_transcript() {
        // A multi-line progress display redrawn by moving the cursor up: folding
        // line by line would repeat every redraw — the transcript follows it
        // (`docs/tools/interactive-shell.md`).
        let term = Arc::new(SessionIo::waited(true));
        term.absorb(b"a\r\nb\r\n\x1b[2Aa!\r\n");
        let _ = term.finish(Some(0));
        assert_eq!(
            term.look("s1", Status::Exited(Some(0))),
            "Exit code: 0\na!\nb"
        );
    }

    #[test]
    fn an_exit_after_a_look_reports_only_what_is_new() {
        // The data view serves only that one launch-time "all output" report; a
        // session the model has already looked at reports only what came after.
        let term = Arc::new(SessionIo::waited(true));
        term.absorb(b"first\r\n");
        let _ = calm_report(&term);
        term.absorb(b"second\r\n");
        let _ = term.finish(Some(0));
        assert_eq!(
            term.look("s1", Status::Exited(Some(0))),
            "Exit code: 0\nsecond"
        );
    }

    #[test]
    fn a_chunk_longer_than_the_transcript_keeps_every_line_in_the_stream() {
        // The stream is the session's log, and the report's truncation points at
        // it (`docs/tools/bash-tools.md`): a burst reading in more lines than the
        // transcript retains would lose the lines in between.
        let term = SessionIo::new(true);
        let burst: String = (1..=5000).map(|n| format!("{n}\r\n")).collect();
        let (_, committed) = term.absorb(burst.as_bytes());
        let lines: Vec<&str> = committed.lines().collect();
        assert_eq!(lines.len(), 5000);
        assert_eq!(lines.first(), Some(&"1"));
        assert_eq!(lines.last(), Some(&"5000"));
    }

    #[test]
    fn a_chunk_is_cut_after_every_so_many_line_feeds() {
        let pieces: Vec<&[u8]> = line_slices(b"a\nb\x0bc\x0cd\ne", 2).collect();
        assert_eq!(pieces, [&b"a\nb\x0b"[..], b"c\x0cd\n", b"e"]);
        assert_eq!(line_slices(b"", 2).count(), 0);
        assert_eq!(line_slices(b"no feed", 2).collect::<Vec<_>>(), [b"no feed"]);
    }

    #[test]
    fn a_background_prompt_nobody_saw_is_told_once() {
        let term = SessionIo::new(true);
        term.absorb(b"Port 3000 is in use. Use another? (Y/n) ");
        assert!(
            !term.take_unseen_prompt(Duration::ZERO),
            "a session never announced is its call's to report"
        );
        term.announce();
        assert!(
            !term.take_unseen_prompt(Duration::from_secs(60)),
            "not quiet long enough yet"
        );
        assert!(term.take_unseen_prompt(Duration::ZERO));
        assert!(!term.take_unseen_prompt(Duration::ZERO), "once per prompt");
        // Told, and the model has not looked: a program that keeps asking is not
        // reported again before the model looks.
        term.absorb(b"\r\nUse another? (Y/n) ");
        assert!(!term.take_unseen_prompt(Duration::ZERO));
        // A prompt the model has looked at is no news; the next one is.
        let _ = input_report(&term);
        assert!(!term.take_unseen_prompt(Duration::ZERO));
        term.absorb(b"\r\nready> ");
        assert!(term.take_unseen_prompt(Duration::ZERO));
    }

    #[test]
    fn a_told_prompt_is_seen_once_the_model_looks() {
        // The event loop sends that notice only while the model has not looked
        // since: a companion call's look arriving first has already shown the
        // prompt, and the notice would trail the answer it is about
        // (`docs/tools/bash-tools.md`).
        let term = SessionIo::new(true);
        term.announce();
        term.absorb(b"Use another port? (Y/n) ");
        assert!(term.take_unseen_prompt(Duration::ZERO));
        assert!(!term.prompt_seen(), "told, and not yet looked at");
        let _ = input_report(&term);
        assert!(term.prompt_seen(), "the look showed the model that prompt");
    }

    #[test]
    fn a_background_line_of_output_is_not_a_prompt() {
        // Server logs end at the start of a line: nothing to answer, and
        // nothing worth probing.
        let log = SessionIo::new(true);
        log.announce();
        log.absorb(b"listening on :3000\r\n");
        assert!(!log.take_unseen_prompt(Duration::ZERO));
        // Nor is a prompt-shaped line while the kernel sees the program at work:
        // a compiler runs with `Compiling... ` left unterminated.
        let busy = SessionIo::new(true);
        busy.announce();
        busy.absorb(b"Compiling... ");
        busy.set_probe(Probe::Idle);
        assert!(!busy.take_unseen_prompt(Duration::ZERO));
        // A pipe has no prompt to report.
        let pipe = SessionIo::new(false);
        pipe.announce();
        pipe.absorb(b"Continue? ");
        assert!(!pipe.take_unseen_prompt(Duration::ZERO));
    }

    #[test]
    fn a_quiet_background_prompt_is_probed_until_it_is_told() {
        // A probe runs when a call waits; with nobody waiting it runs only for a
        // session that may be asking a question nobody saw, so a server quietly
        // printing logs is never walked.
        let term = SessionIo::new(true);
        term.announce();
        term.absorb(b"Overwrite? [y/N] ");
        std::thread::sleep(PROBE_QUIET);
        assert!(term.wants_probe());
        assert!(term.take_unseen_prompt(Duration::ZERO));
        assert!(!term.wants_probe(), "told: nothing left to find out");
        let log = SessionIo::new(true);
        log.announce();
        log.absorb(b"GET / 200\r\n");
        std::thread::sleep(PROBE_QUIET);
        assert!(!log.wants_probe());
    }

    #[test]
    fn a_program_seen_at_work_outlasts_the_quiet_line() {
        // A command that answered a whole line and then fell quiet used to hand
        // the call back after LINE_QUIET whatever it was doing; a program the
        // kernel sees working is working (`docs/tools/bash-tools.md`) and must
        // keep running.
        let term = Arc::new(SessionIo::new(true));
        let from = term.begin_wait();
        term.absorb(b"compiling\r\n");
        term.set_probe(Probe::Idle);
        let began = Instant::now();
        assert_eq!(
            wait_for(
                &term,
                WaitKind::Input,
                from,
                settle::LINE_QUIET + Duration::from_millis(600)
            ),
            WaitEnd::Settled(Settle::Timeout)
        );
        assert!(began.elapsed() > settle::LINE_QUIET);
    }

    #[test]
    fn a_wait_on_a_key_reader_whose_prompt_was_seen_returns_at_once() {
        // The model's last look already showed the REPL at its prompt: the wait
        // ends after a moment rather than running to its budget
        // (`docs/tools/bash-tools.md`).
        let term = Arc::new(SessionIo::new(true));
        term.absorb(b">>> ");
        term.set_reading_keys(true);
        let _ = input_report(&term);
        let from = term.begin_wait();
        let began = Instant::now();
        assert_eq!(
            wait_until(&term, WaitKind::Wait, from),
            WaitEnd::Settled(Settle::Prompt)
        );
        assert!(began.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn input_makes_the_verdict_stale_too() {
        let term = SessionIo::new(true);
        term.set_probe(Probe::Reading);
        term.note_input(b"x\r");
        std::thread::sleep(settle::PROMPT_QUIET + Duration::from_millis(50));
        assert!(
            !term.waiting(WaitKind::Input, term.origin_mark()),
            "the read the probe saw has taken the input"
        );
    }

    #[test]
    fn a_password_prompt_ends_a_wait_that_began_after_it() {
        // A sudo retry: `Sorry, try again.` and a fresh prompt, printed between
        // two calls, with the terminal reading a hidden line. A pure wait begun
        // after all that saw no output of its own — it still ends, as a password
        // prompt (`docs/tools/interactive-shell.md`).
        let term = Arc::new(SessionIo::new(true));
        term.note_input(b"hunter2\r");
        term.absorb(b"\r\nSorry, try again.\r\n[sudo] password for u: ");
        term.set_hidden_input(true);
        let from = term.begin_wait();
        let began = Instant::now();
        assert_eq!(
            wait_until(&term, WaitKind::Wait, from),
            WaitEnd::Settled(Settle::Prompt)
        );
        assert!(
            began.elapsed() < Duration::from_secs(2),
            "{:?}",
            began.elapsed()
        );
        assert!(term.waiting(WaitKind::Wait, from));
        assert!(term.password_prompt());
    }

    #[test]
    fn a_hidden_line_read_is_a_password_prompt_wherever_the_cursor_is() {
        // Asking on a line of its own: no prompt by the cursor, but the
        // terminal's own mode says what it is waiting for.
        let term = Arc::new(SessionIo::waited(true));
        term.absorb(b"Enter the passphrase on the next line\r\n");
        term.set_hidden_input(true);
        let began = Instant::now();
        assert_eq!(
            wait_until(&term, WaitKind::Launch, term.origin_mark()),
            WaitEnd::Settled(Settle::Prompt)
        );
        assert!(
            began.elapsed() < settle::LINE_QUIET,
            "not the quiet fallback"
        );
        assert!(term.password_prompt());
        term.set_hidden_input(false);
        assert!(!term.password_prompt(), "echo back on: the read is over");
    }

    #[test]
    fn control_output_after_a_password_is_not_another_prompt() {
        // A login program may keep echo off while it checks the password and
        // print newlines or terminal control sequences before its verdict.
        // Neither those bytes nor the old prompt still on screen mean it wants
        // input again.
        for mode in [HIDDEN_LINE, LINE_MODE] {
            for output in [b"\r\n".as_slice(), b"\x1b[0m", b" "] {
                let term = SessionIo::new(true);
                term.absorb(b"Password: ");
                term.set_line_mode(HIDDEN_LINE);
                take_look(&term);
                term.note_input(b"fixture\r");
                term.set_line_mode(mode);
                term.absorb(output);
                let quiet_from = Instant::now() - settle::PROMPT_QUIET;
                term.lock().last_output = Some(quiet_from);
                let from = Mark {
                    at: quiet_from,
                    seq: 1,
                };
                assert!(!term.password_prompt(), "{mode:?}, {output:?}");
                for kind in [WaitKind::Input, WaitKind::Wait] {
                    assert!(!term.waiting(kind, from), "{kind:?}, {mode:?}, {output:?}");
                    assert_eq!(
                        wait_for(&term, kind, from, Duration::ZERO),
                        WaitEnd::Settled(Settle::Timeout),
                        "{kind:?}, {mode:?}, {output:?}"
                    );
                }
                term.announce();
                assert!(
                    !term.take_unseen_prompt(Duration::ZERO),
                    "no background prompt: {mode:?}, {output:?}"
                );
            }
        }
    }

    #[test]
    fn a_password_retry_can_reprint_the_same_prompt_or_be_seen_reading() {
        for probe in [Probe::Unknown, Probe::Reading] {
            let term = SessionIo::new(true);
            term.absorb(b"Password: ");
            term.set_line_mode(HIDDEN_LINE);
            term.note_input(b"fixture\r");
            term.absorb(if probe == Probe::Reading {
                b"\r\n"
            } else {
                // Reprinting the very same text is still a visible answer.
                b"\rPassword: "
            });
            term.set_probe(probe);
            let quiet_from = Instant::now() - settle::PROMPT_QUIET;
            {
                let mut state = term.lock();
                state.last_output = Some(quiet_from);
                state.last_input = Some(quiet_from);
            }
            assert!(term.password_prompt(), "{probe:?}");
            assert!(
                term.waiting(WaitKind::Input, term.origin_mark()),
                "{probe:?}"
            );
        }
    }

    #[test]
    fn keys_the_program_has_not_answered_are_no_second_password_prompt() {
        // Just typed: before the program answers, a terminal still in prompt
        // mode is an answer on its way, not a fresh prompt.
        let term = Arc::new(SessionIo::new(true));
        term.absorb(b"Password: ");
        term.set_hidden_input(true);
        let from = term.begin_wait();
        term.note_input(b"hunter2\r");
        assert!(!term.password_prompt());
        assert_eq!(
            wait_for(&term, WaitKind::Input, from, Duration::from_millis(1_000)),
            WaitEnd::Settled(Settle::Timeout)
        );
    }

    #[test]
    fn a_question_the_model_has_not_seen_ends_a_wait_begun_after_it() {
        // Asked after the model's last look and before the wait began — while
        // the model was thinking: new to it, so the wait ends as if it had
        // watched the question arrive.
        let term = Arc::new(SessionIo::new(true));
        term.absorb(b"working\r\n");
        take_look(&term);
        term.absorb(b"Proceed? [Y/n] ");
        std::thread::sleep(settle::WAIT_PROMPT_QUIET);
        let from = term.begin_wait();
        let began = Instant::now();
        assert_eq!(
            wait_until(&term, WaitKind::Wait, from),
            WaitEnd::Settled(Settle::Prompt)
        );
        assert!(
            began.elapsed() < Duration::from_secs(2),
            "{:?}",
            began.elapsed()
        );
        assert!(term.waiting(WaitKind::Wait, from));
    }

    #[test]
    fn a_submitted_password_is_waited_on_until_the_program_answers() {
        // sudo takes seconds to check a password before making a sound — longer
        // than LINE_QUIET. The call waits for the verdict, not the silence.
        let term = Arc::new(SessionIo::new(true));
        term.absorb(b"[sudo] password for u: ");
        term.set_hidden_input(true);
        let from = term.begin_wait();
        term.note_input(b"letmein\r");
        // It read the line, turned echo back on, and moved to a new line.
        term.set_hidden_input(false);
        term.absorb(b"\r\n");
        let verdict = {
            let term = Arc::clone(&term);
            std::thread::spawn(move || {
                std::thread::sleep(settle::LINE_QUIET + Duration::from_millis(500));
                term.set_hidden_input(true);
                term.absorb(b"Sorry, try again.\r\n[sudo] password for u: ");
            })
        };
        assert_eq!(
            wait_until(&term, WaitKind::Input, from),
            WaitEnd::Settled(Settle::Prompt)
        );
        verdict.join().expect("verdict");
        assert!(term.password_prompt());
    }

    #[test]
    fn once_a_password_is_answered_silence_ends_the_call_again() {
        // It went through: the command's first words are the answer, and the
        // pause after them is an ordinary quiet line.
        let term = Arc::new(SessionIo::new(true));
        term.absorb(b"[sudo] password for u: ");
        term.set_hidden_input(true);
        let from = term.begin_wait();
        term.note_input(b"hunter2\r");
        term.set_hidden_input(false);
        term.absorb(b"\r\nresolving dependencies...\r\n");
        let began = Instant::now();
        assert_eq!(
            wait_until(&term, WaitKind::Input, from),
            WaitEnd::Settled(Settle::Quiet)
        );
        assert!(began.elapsed() < settle::LINE_QUIET + Duration::from_millis(500));
    }

    #[test]
    fn a_hidden_cursor_after_a_password_does_not_report_a_progress_bar_as_input() {
        // sudo's root process is invisible to the probe. pacman hides the
        // cursor, but its first 0% frame has not moved yet: its pause used to
        // end bashsend as "waiting for input" half a second in.
        let term = SessionIo::new(true);
        term.absorb(b"[sudo] password for u: ");
        term.set_line_mode(HIDDEN_LINE);
        take_look(&term);
        term.note_input(b"test-password\r");
        term.set_line_mode(RELAY);
        term.absorb(
            b"\r\n\x1b[?25l:: Synchronizing package databases...\r\n\
            omarchy   0.0 B  0.00 B/s --:-- [Co  o  o]   0%",
        );
        // The quiet interval can be advanced without sleeping; denying this
        // false prompt takes neither a probe verdict nor a second frame.
        let quiet_from = Instant::now() - settle::WAIT_PROMPT_QUIET;
        term.lock().last_output = Some(quiet_from);
        let from = Mark {
            at: quiet_from,
            seq: 1,
        };
        for (kind, expected) in [
            (WaitKind::Launch, Settle::Timeout),
            (WaitKind::Input, Settle::Timeout),
            (WaitKind::Wait, Settle::Timeout),
        ] {
            assert_eq!(
                wait_for(&term, kind, from, Duration::ZERO),
                WaitEnd::Settled(expected),
                "{kind:?}"
            );
            assert!(!term.waiting(kind, from), "{kind:?}: the report agrees");
        }
        term.announce();
        assert!(
            !term.take_unseen_prompt(Duration::ZERO),
            "no background notice"
        );
        term.absorb(b"\r\n\x1b[?25hProceed? [Y/n] ");
        assert!(
            term.take_unseen_prompt(Duration::ZERO),
            "a later question still asks"
        );
    }

    #[test]
    fn hidden_cursor_questions_remain_prompts_behind_a_relay() {
        let mut missed = Vec::new();
        for text in [
            b"Continue? [y/N] ".as_slice(),
            b"Continue? \r\n\x1b[1F\x1b[11G",
            b"Choose:\r\n> alpha\r\n  beta\x1b[2A\x1b[8G",
            // A collapsed menu leaves its allotted rows behind but erases what
            // filled them. Neither kind of erase is output under the next
            // question.
            b"Choose:\r\n> alpha\r\n  beta\r\n\x1b[3F\x1b[JSelected alpha\r\nContinue? [y/N] ",
            b"Choose:\r\n> alpha\r\n  beta\r\n\x1b[K\x1b[1F\x1b[2K\x1b[1F\x1b[2K\x1b[1F\x1b[2KSelected alpha\r\nContinue? [y/N] ",
            b"Choose:\r\noption\r\x1b[6X\x1b[1FContinue? ",
            b"Choose:\r\noption\r\x1b[6P\x1b[1FContinue? ",
            b"Target: 50%",
            b"CPU quota (%) ",
            b"Select [25%, 50%, 100%]: 50%",
            // A new question need not restore the cursor or erase the tail to
            // the right of an old progress bar's insertion point.
            b"download [----------] 100%\rContinue? [y/N] ",
            b"download [----------] 100%\r\nContinue? [y/N] ",
        ] {
            let term = SessionIo::new(true);
            term.set_line_mode(RELAY);
            term.absorb(b"\x1b[?25l");
            term.absorb(text);
            if !term.lock().keys_wanted() {
                missed.push(String::from_utf8_lossy(text).into_owned());
            }
        }
        assert!(missed.is_empty(), "hidden questions missed: {missed:?}");
    }

    #[test]
    fn hidden_progress_requires_evidence_beyond_cursor_visibility() {
        for text in [
            b"omarchy   0.0 B  0.00 B/s --:-- [Co  o  o]   0%".as_slice(),
            b"download [----------] 100%",
            // The last status line is rewritten in place over a new line, even
            // with no non-empty text below it.
            b"omarchy\r\n\x1b[1Fomarchy is up to date\x1b[K",
            b"core\r\nextra\r\n\x1b[2Fcore is up to date\x1b[K",
        ] {
            let term = SessionIo::new(true);
            term.set_line_mode(RELAY);
            term.absorb(b"\x1b[?25l");
            term.absorb(text);
            assert!(!term.lock().keys_wanted(), "{text:?}");
            take_look(&term);
            assert!(
                !term.lock().keys_wanted(),
                "still busy after a look: {text:?}"
            );
        }
    }

    #[test]
    fn a_paused_progress_display_waits_past_the_input_quiet_cutoff() {
        // A command owned by root is invisible to the probe. Recognising its
        // progress should also keep bashsend from returning two seconds early;
        // otherwise a correct label needs yet another call.
        let term = SessionIo::new(true);
        term.set_line_mode(RELAY);
        term.note_input(b"y\r");
        term.absorb(b"\x1b[?25ldownload [----------] 0%");
        let quiet_from = Instant::now() - settle::LAUNCH_QUIET;
        {
            let mut state = term.lock();
            state.last_output = Some(quiet_from);
            state.last_input = Some(quiet_from);
        }
        let from = Mark {
            at: quiet_from,
            seq: 0,
        };
        for kind in [WaitKind::Input, WaitKind::Launch] {
            assert_eq!(
                wait_for(&term, kind, from, Duration::ZERO),
                WaitEnd::Settled(Settle::Timeout),
                "only the explicit budget ends this wait: {kind:?}"
            );
        }
        term.absorb(b"\r\nContinue? [y/N] ");
        assert!(term.lock().keys_wanted(), "a later question still wins");
        term.set_probe(Probe::Reading);
        assert!(term.lock().keys_wanted(), "an observed terminal read wins");
    }

    #[test]
    fn a_hidden_cursor_preserves_other_evidence_that_a_program_takes_input() {
        for (mode, probe, text) in [
            (LINE_MODE, Probe::Reading, b"Question: ".as_slice()),
            (HIDDEN_LINE, Probe::Unknown, b"Password: ".as_slice()),
            (KEY_BY_KEY, Probe::Unknown, b"Choose an item: ".as_slice()),
            (RELAY, Probe::Unknown, b"\x1b[?1049hmenu".as_slice()),
        ] {
            let term = SessionIo::new(true);
            term.set_line_mode(mode);
            term.absorb(b"\x1b[?25l");
            term.absorb(text);
            term.set_probe(probe);
            term.lock().last_output = Some(Instant::now() - settle::PROMPT_QUIET);
            assert!(
                term.waiting(WaitKind::Launch, term.origin_mark()),
                "{mode:?}, {probe:?}"
            );
        }
    }

    #[test]
    fn a_wait_on_unseen_output_hears_the_probe_first() {
        // A prompt-shaped line printed before the wait and sitting on top of a
        // busy command: settling on the wait's first observation would jump the
        // probe — which asks as soon as the wait begins and sees every process
        // at work.
        let term = Arc::new(SessionIo::new(true));
        take_look(&term);
        term.absorb(b"Working... ");
        std::thread::sleep(settle::WAIT_PROMPT_QUIET);
        let from = term.begin_wait();
        let prober = {
            let term = Arc::clone(&term);
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(50));
                term.set_probe(Probe::Idle);
            })
        };
        let end = wait_for(&term, WaitKind::Wait, from, Duration::from_millis(1_500));
        prober.join().expect("prober");
        assert_eq!(end, WaitEnd::Settled(Settle::Timeout));
    }

    #[test]
    fn a_question_the_model_has_seen_leaves_a_wait_to_its_timeout() {
        // It was in the last report: the model still chose to wait.
        let term = Arc::new(SessionIo::new(true));
        term.absorb(b"Proceed? [Y/n] ");
        take_look(&term);
        let from = term.begin_wait();
        assert_eq!(
            wait_for(&term, WaitKind::Wait, from, Duration::from_millis(1_000)),
            WaitEnd::Settled(Settle::Timeout)
        );
    }

    #[test]
    fn text_typed_without_its_enter_leaves_the_password_prompt_standing() {
        // The terminal holds a line until Enter: what was typed before it has
        // not reached the program, which is still asking — and says so at once.
        let term = Arc::new(SessionIo::new(true));
        term.absorb(b"[sudo] password for u: ");
        term.set_hidden_input(true);
        let from = term.begin_wait();
        term.note_input(b"hunter2");
        assert!(term.password_prompt());
        let began = Instant::now();
        assert_eq!(
            wait_until(&term, WaitKind::Input, from),
            WaitEnd::Settled(Settle::Prompt)
        );
        assert!(
            began.elapsed() < settle::LINE_QUIET,
            "not the quiet fallback"
        );
        term.note_input(b"\r");
        assert!(
            !term.password_prompt(),
            "the Enter: the answer is on its way"
        );
    }

    #[test]
    fn a_hidden_line_nobody_reads_is_no_password_prompt() {
        // A script that turns echo off to swallow type-ahead leaves the terminal
        // in a password prompt's mode — but the kernel sees every process at
        // work: busy, not asking (`pty::probe`).
        let term = Arc::new(SessionIo::new(true));
        let from = term.begin_wait();
        term.absorb(b"Installing... ");
        term.set_hidden_input(true);
        term.set_probe(Probe::Idle);
        assert!(!term.password_prompt());
        assert_eq!(
            wait_for(&term, WaitKind::Wait, from, Duration::from_millis(1_000)),
            WaitEnd::Settled(Settle::Timeout)
        );
        // Invisible again — the output voided the verdict: the mode decides.
        term.absorb(b"\r\nPassword: ");
        assert!(term.password_prompt());
    }

    #[test]
    fn the_monitor_probes_a_quiet_terminal_a_call_waits_on() {
        let term = SessionIo::new(true);
        std::thread::sleep(PROBE_QUIET + Duration::from_millis(20));
        assert!(!term.wants_probe(), "nobody is waiting");
        let _from = term.begin_wait();
        assert!(term.wants_probe());
        term.absorb(b"x");
        assert!(!term.wants_probe(), "output just arrived");
        std::thread::sleep(PROBE_QUIET + Duration::from_millis(20));
        assert!(term.wants_probe());
        let pipe = SessionIo::waited(false);
        std::thread::sleep(PROBE_QUIET + Duration::from_millis(20));
        assert!(!pipe.wants_probe(), "a pipe has no terminal to read");
    }

    #[test]
    fn the_probe_waits_for_the_keys_to_be_typed() {
        // A program between two keys of a call is blocked reading them: asked
        // now, the kernel's "waiting for input" is true, but what it will do
        // with the last key has not happened yet.
        let term = SessionIo::new(true);
        let _from = term.begin_wait();
        term.note_input(b"\x1b[B");
        term.typing_for(Duration::from_millis(400));
        std::thread::sleep(PROBE_QUIET + Duration::from_millis(20));
        assert!(!term.wants_probe(), "keys are still being typed");
        std::thread::sleep(Duration::from_millis(400));
        assert!(term.wants_probe(), "quiet since the last key");
    }

    #[test]
    fn a_busy_or_finished_or_pipe_session_is_not_waiting() {
        let busy = SessionIo::new(true);
        busy.absorb(b"compiling\r\n");
        std::thread::sleep(settle::PROMPT_QUIET + Duration::from_millis(50));
        assert!(
            !busy.waiting(WaitKind::Input, busy.origin_mark()),
            "a fresh line is no prompt"
        );
        let pipe = SessionIo::new(false);
        pipe.absorb(b"prompt? ");
        std::thread::sleep(settle::PROMPT_QUIET + Duration::from_millis(50));
        assert!(
            !pipe.waiting(WaitKind::Input, pipe.origin_mark()),
            "nothing can type into a pipe"
        );
        let gone = SessionIo::new(true);
        gone.absorb(b"bye? ");
        let _ = gone.finish(Some(0));
        std::thread::sleep(settle::PROMPT_QUIET + Duration::from_millis(50));
        assert!(!gone.waiting(WaitKind::Input, gone.origin_mark()));
    }

    #[test]
    fn a_terminal_query_is_answered_through_absorb() {
        let term = SessionIo::new(true);
        let (replies, _) = term.absorb(b"ab\x1b[6n");
        assert_eq!(replies, b"\x1b[1;3R");
        let (replies, _) = SessionIo::new(false).absorb(b"ab\x1b[6n");
        assert!(replies.is_empty(), "a pipe has no terminal to answer for");
    }

    #[test]
    fn announcing_happens_once() {
        let term = SessionIo::new(true);
        assert!(!term.announced());
        assert!(term.announce());
        assert!(!term.announce(), "the second announce sends nothing");
        assert!(term.announced());
    }
}
