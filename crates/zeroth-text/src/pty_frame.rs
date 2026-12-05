//! The display reframe of an interactive-session report
//! (`docs/tools/interactive-shell.md`): the one-line `Running (session …)` /
//! `Stopped (session …)` frame, parsed back into what a command cell shows.
//! Pure text, shared by `zeroth-runtime` (which writes the frame) and
//! `zeroth-ui` (which paints it) without the UI depending on the runtime.

/// What a running session waits for at the end of a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Waiting {
    /// Nothing: it is at work, or quiet between lines.
    No,
    /// Input, at a prompt — the terminal awaiting keys, quiet.
    Input,
    /// A password: the terminal reads a line with echo off, so what is typed
    /// there does not show (`pty::spawn::LineMode::hides_input`).
    Password,
}

impl Waiting {
    /// What a session waits for when it sits at a prompt (`at_prompt`) —
    /// a password when its terminal hides what it reads (`password`).
    #[must_use]
    pub fn of(at_prompt: bool, password: bool) -> Self {
        match (at_prompt, password) {
            (false, _) => Self::No,
            (true, false) => Self::Input,
            (true, true) => Self::Password,
        }
    }
}

/// A parsed frame line — what the cell's display reframe needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Frame<'a> {
    Running { session: &'a str, waiting: Waiting },
    Stopped { session: &'a str },
}

/// The frame line's opening words for a session still running, and for one
/// the call stopped — [`parse_frame`] reads the same constants back.
/// A frame-line prefix or clause shared by the builder and parser.
pub const RUNNING_PREFIX: &str = "Running (session ";
/// A frame-line prefix or clause shared by the builder and parser.
pub const STOPPED_PREFIX: &str = "Stopped (session ";
/// The clause a settled prompt adds to the running frame.
/// A frame-line prefix or clause shared by the builder and parser.
pub const WAITING_CLAUSE: &str = ", waiting for input";
/// The clause a password prompt adds instead: what is asked for, and who can
/// answer it — only the model, through `bashsend`. The user has no way into
/// the session, so a password the model was not given is one to ask for in
/// chat; told only that typed input is hidden, a model sent the user to
/// "enter it in the terminal prompt" (`docs/tools/bash-tools.md`).
/// A frame-line prefix or clause shared by the builder and parser.
pub const PASSWORD_CLAUSE: &str = ", waiting for a password — only bashsend can type it";
/// The password clause before it said who can type — still read back, so a
/// session recorded with it keeps its state row after a `/resume`.
/// A frame-line prefix or clause shared by the builder and parser.
pub const OLD_PASSWORD_CLAUSE: &str = ", waiting for a password — typed input is hidden";

/// Parse a report's first line back into its [`Frame`] — `None` for anything
/// else, an `Exit code: N` frame included (the plain `bash` reframe handles
/// that one).
#[must_use]
pub fn parse_frame(line: &str) -> Option<Frame<'_>> {
    if let Some(rest) = line.strip_prefix(RUNNING_PREFIX) {
        let inner = rest.strip_suffix(')')?;
        let (session, waiting) = if let Some(session) = inner.strip_suffix(WAITING_CLAUSE) {
            (session, Waiting::Input)
        } else if let Some(session) = inner
            .strip_suffix(PASSWORD_CLAUSE)
            .or_else(|| inner.strip_suffix(OLD_PASSWORD_CLAUSE))
        {
            (session, Waiting::Password)
        } else {
            (inner, Waiting::No)
        };
        return is_session_id(session).then_some(Frame::Running { session, waiting });
    }
    let session = line.strip_prefix(STOPPED_PREFIX)?.strip_suffix(')')?;
    is_session_id(session).then_some(Frame::Stopped { session })
}

/// A session id as the registry mints them: a short run of ASCII letters
/// and digits — which is what keeps a sentence that happens to open with
/// `Running (` from parsing as a frame.
fn is_session_id(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric())
}
