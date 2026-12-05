//! What a running tool reports while it runs.
//!
//! The tool crates produce this; the agent loop maps it onto the matching
//! [`StreamEvent`](zeroth_model::events::StreamEvent). It lives here rather
//! than in the kernel so a tool crate can stream without depending upward.

/// What a running tool reports while it runs — the executor's live sink,
/// mapped onto the matching stream event by the agent loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolProgress<'a> {
    /// A command's output as it builds up: `settled` text to append for
    /// good, `live` rows that replace the previous `live` — the line a plain
    /// command is still drawing, the rows a terminal can still redraw
    /// (`docs/tools/interactive-shell.md`).
    Screen { settled: &'a str, live: &'a str },
    /// The call's header, refined.
    Title(&'a str),
}
