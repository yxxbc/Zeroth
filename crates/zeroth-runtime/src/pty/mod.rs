//! Pseudo-terminal sessions behind the model's interactive commands — `bash`
//! with `tty: true`, and the `bash_session` tool
//! (`docs/tools/interactive-shell.md`).
//!
//! The pure pieces:
//!
//! - [`keys`] — the `input` notation (`<Enter>`, `<C-c>`, `<Up>`) and the
//!   bytes a terminal answers with.
//! - [`charset`] — DEC line drawing, the box set a program uses when it does
//!   not know the terminal speaks UTF-8.
//! - [`transcript`] — output as text lines: erases and carriage returns
//!   applied, escapes dropped, and "what is new since you last looked".
//! - [`fold`] — the same folding for a piped command, one line at a time, so
//!   a `\r` progress bar is shown once rather than many times.
//! - [`screen`] — output as a screen, through the `vt100` emulator: what a
//!   full-screen program paints, its cursor-key mode, and answers to the
//!   queries programs make of their terminal.
//! - [`probe`] — what the session's processes are waiting in, read from
//!   Linux's `/proc`: a terminal read is a program asking for input, a tree
//!   that is at work is busy, and an epoll loop watching no terminal asks
//!   nothing.
//! - [`settle`] — when a call that waits on a session returns.
//! - [`pace`] — when the running cell receives its next update: on a frame
//!   boundary, never inside a redraw.
//! - [`report`] — what a session call tells the model: a frame line above
//!   the new output, or the screen.
//! - [`session`] — the state a session's threads share: both views, the
//!   waiting call, and who reports the exit.
//!
//! Allocating the terminal and starting the command as the session leader is
//! boundary work, in [`spawn`]; the TTY tasks under `crate::background` keep
//! it alive.

pub mod charset;
pub mod fold;
pub use zeroth_model::keys;
pub mod pace;
pub mod probe;
pub mod report;
pub mod screen;
pub mod session;
pub mod settle;
pub mod spawn;
pub mod transcript;
