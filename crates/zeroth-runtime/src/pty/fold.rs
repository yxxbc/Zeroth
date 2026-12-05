//! Piped output folded into the lines a terminal would show
//! (`docs/tools/interactive-shell.md`).
//!
//! A plain `bash` command writes into a pipe, but many programs paint it as
//! though it were a screen: curl's meter, tqdm, ffmpeg and rsync redraw one
//! line with `\r`, and `--color=always` adds escapes. Raw, that is every
//! frame of every progress bar, run together. [`Fold`] replays the stream the
//! way a terminal displays it — `\r` returns to column 0, backspace and the
//! column escapes move along the line, all overwriting; erase-in-line
//! applies; other escapes disappear — and yields each line once finished, in
//! its final state. The unfinished line is readable at any moment through
//! [`Fold::current`].
//!
//! This is not the terminal [`Transcript`]: a pipe carries data the model may
//! copy back out (a `cat Makefile`, one JSON line), so tabs and trailing
//! spaces stay, and a line runs to the output cap rather than a screen width.
//! Moving *between* lines means nothing here.
//!
//! [`Transcript`]: crate::pty::transcript::Transcript

/// How many characters the line under construction may hold by default —
/// the whole output cap, which no single line usefully exceeds.
const DEFAULT_LINE_CAP: usize = zeroth_tools::TOOL_OUTPUT_MAX_BYTES;

/// A streaming fold. See the module docs.
pub struct Fold {
    parser: vte::Parser,
    row: Row,
}

impl std::fmt::Debug for Fold {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Fold").finish_non_exhaustive()
    }
}

/// The one line the parser is building.
#[derive(Default)]
struct Row {
    /// One cell per column, each a character.
    cells: Vec<char>,
    /// The column the next character lands on.
    cursor: usize,
    /// Finished lines, newline included, since the last take.
    done: String,
    /// The widest `cells` may become.
    limit: usize,
    /// Characters were lost to `limit`.
    clipped: bool,
}

impl Fold {
    #[must_use]
    pub fn new() -> Self {
        Self::with_line_cap(DEFAULT_LINE_CAP)
    }

    /// A fold whose unfinished line stops at `cap` characters; anything past
    /// it is dropped and reported by [`Self::overflowed`].
    #[must_use]
    pub fn with_line_cap(cap: usize) -> Self {
        Self {
            parser: vte::Parser::new(),
            row: Row {
                limit: cap,
                ..Row::default()
            },
        }
    }

    /// Fold one chunk in. A chunk may end anywhere — inside a character or an
    /// escape — and the parser resumes from there next time.
    pub fn feed(&mut self, bytes: &[u8]) {
        self.parser.advance(&mut self.row, bytes);
    }

    /// The lines finished since the previous call, each newline-terminated.
    pub fn take_settled(&mut self) -> String {
        std::mem::take(&mut self.row.done)
    }

    /// The line still being written, as it stands.
    #[must_use]
    pub fn current(&self) -> String {
        self.row.cells.iter().copied().collect()
    }

    /// Did a line hit the cap and lose characters?
    #[must_use]
    pub fn overflowed(&self) -> bool {
        self.row.clipped
    }

    /// Everything not yet taken: finished lines first, then the unfinished
    /// one without a newline — the flush once the command has exited.
    #[must_use]
    pub fn finish(mut self) -> String {
        let mut text = self.take_settled();
        text.push_str(&self.current());
        text
    }
}

impl Default for Fold {
    fn default() -> Self {
        Self::new()
    }
}

/// How much of an output [`HeadTail`] keeps from its **start** — a quarter of
/// the cap ([`zeroth_tools::TOOL_OUTPUT_MAX_BYTES`]), enough for a command's
/// opening words or a build's first error.
pub const HEAD_BYTES: usize = zeroth_tools::TOOL_OUTPUT_MAX_BYTES / 4;

/// How much it keeps from the **end** — the remainder, where a test summary
/// and a failure's last words land.
pub const TAIL_BYTES: usize = zeroth_tools::TOOL_OUTPUT_MAX_BYTES - HEAD_BYTES;

/// A command's output kept from **both ends** (`docs/tools/bash-tools.md`):
/// whole lines up to a head budget, a window over the last lines up to a tail
/// budget, and a count of what fell out. [`render`](Self::render) puts the
/// count between them. A line longer than the tail budget keeps its own end
/// and counts as omitted.
#[derive(Debug, Clone)]
pub struct HeadTail {
    head: String,
    /// A line did not fit the head: everything from here on is tail.
    head_done: bool,
    /// The tail lines; `true` marks one already cut to fit.
    tail: std::collections::VecDeque<(String, bool)>,
    tail_used: usize,
    dropped: usize,
    head_limit: usize,
    tail_limit: usize,
}

impl Default for HeadTail {
    fn default() -> Self {
        Self::new()
    }
}

impl HeadTail {
    /// Kept within [`HEAD_BYTES`] and [`TAIL_BYTES`].
    #[must_use]
    pub fn new() -> Self {
        Self::with_caps(HEAD_BYTES, TAIL_BYTES)
    }

    /// Kept within `head` bytes at the start and `tail` bytes at the end.
    #[must_use]
    pub fn with_caps(head: usize, tail: usize) -> Self {
        Self {
            head: String::new(),
            head_done: false,
            tail: std::collections::VecDeque::new(),
            tail_used: 0,
            dropped: 0,
            head_limit: head,
            tail_limit: tail,
        }
    }

    /// Take in text whose lines end in `\n` (the last may not) — the fold's
    /// settled lines, then its flush.
    pub fn push(&mut self, text: &str) {
        for line in text.split_inclusive('\n') {
            self.line(line);
        }
    }

    fn line(&mut self, line: &str) {
        if !self.head_done {
            if self.head.len() + line.len() <= self.head_limit {
                self.head.push_str(line);
                return;
            }
            self.head_done = true;
        }
        let (kept, cut) = self.fit(line);
        if cut {
            self.dropped += 1;
        }
        self.tail_used += kept.len();
        self.tail.push_back((kept.to_string(), cut));
        while self.tail_used > self.tail_limit && self.tail.len() > 1 {
            let Some((gone, was_cut)) = self.tail.pop_front() else {
                break;
            };
            self.tail_used -= gone.len();
            if !was_cut {
                self.dropped += 1;
            }
        }
    }

    /// `line`, or its end when it outgrows the tail budget, staying on a
    /// character boundary, and whether it had to be cut.
    fn fit<'a>(&self, line: &'a str) -> (&'a str, bool) {
        if line.len() <= self.tail_limit {
            return (line, false);
        }
        let mut start = line.len() - self.tail_limit;
        while !line.is_char_boundary(start) {
            start += 1;
        }
        (&line[start..], true)
    }

    /// How many lines have been left out so far.
    #[must_use]
    pub fn omitted(&self) -> usize {
        self.dropped
    }

    /// The output as the model sees it: the head, a line naming the cut (and
    /// `log`, the file with everything, when given), then the tail.
    #[must_use]
    pub fn render(&self, log: Option<&std::path::Path>) -> String {
        use std::fmt::Write as _;

        let mut out = self.head.clone();
        if self.dropped > 0 {
            let noun = if self.dropped == 1 { "line" } else { "lines" };
            let _ = match log {
                Some(path) => write!(
                    out,
                    "[… {} {noun} omitted — the full output is in {}]\n",
                    self.dropped,
                    path.display()
                ),
                None => write!(out, "[… {} {noun} omitted]\n", self.dropped),
            };
        }
        for (line, _) in &self.tail {
            out.push_str(line);
        }
        out
    }
}

impl Row {
    /// Write `c` at the cursor, overwriting or padding over a gap — a
    /// terminal's rule. A full line drops the character.
    fn write(&mut self, c: char) {
        if self.cursor >= self.limit {
            self.clipped = true;
            return;
        }
        if self.cursor < self.cells.len() {
            self.cells[self.cursor] = c;
        } else {
            self.cells.resize(self.cursor, ' ');
            self.cells.push(c);
        }
        self.cursor += 1;
    }

    /// Finish the row: it is final, exactly as drawn.
    fn break_line(&mut self) {
        self.done.extend(self.cells.drain(..));
        self.done.push('\n');
        self.cursor = 0;
    }

    /// Erase in line: `0` cursor→end, `1` start→cursor, anything else all.
    fn erase(&mut self, mode: u16) {
        match mode {
            0 => {
                self.cells.truncate(self.cursor);
            }
            1 => {
                let through = (self.cursor + 1).min(self.cells.len());
                self.cells[..through].fill(' ');
            }
            _ => self.cells.clear(),
        }
    }
}

impl vte::Perform for Row {
    fn print(&mut self, c: char) {
        self.write(c);
    }

    fn execute(&mut self, byte: u8) {
        match byte {
            b'\n' => self.break_line(),
            b'\r' => self.cursor = 0,
            0x08 => self.cursor = self.cursor.saturating_sub(1),
            b'\t' => self.write('\t'),
            _ => {}
        }
    }

    fn csi_dispatch(
        &mut self,
        params: &vte::Params,
        intermediates: &[u8],
        _ignore: bool,
        action: char,
    ) {
        if !intermediates.is_empty() {
            return;
        }
        let raw = params
            .iter()
            .next()
            .and_then(|param| param.first().copied())
            .unwrap_or(0);
        let count = usize::from(raw.max(1));
        match action {
            'K' => self.erase(raw),
            'G' => self.cursor = count - 1,
            'C' => self.cursor += count,
            'D' => self.cursor = self.cursor.saturating_sub(count),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settle(bytes: &[u8]) -> String {
        let mut fold = Fold::new();
        fold.feed(bytes);
        fold.take_settled()
    }

    #[test]
    fn redrawing_with_a_carriage_return_leaves_one_final_line() {
        assert_eq!(settle(b"  0%\r 45%\r100%\n"), "100%\n");
    }

    #[test]
    fn the_unfinished_line_is_there_between_takes() {
        let mut fold = Fold::new();
        fold.feed(b"Downloading  10%");
        assert_eq!(fold.current(), "Downloading  10%");
        fold.feed(b"\rDownloading  50%");
        assert_eq!(fold.current(), "Downloading  50%");
        assert_eq!(fold.take_settled(), "");
        fold.feed(b"\rDownloading 100%\ndone\n");
        assert_eq!(fold.take_settled(), "Downloading 100%\ndone\n");
        assert_eq!(fold.current(), "");
        assert_eq!(fold.take_settled(), "", "a line is handed out once");
    }

    #[test]
    fn windows_line_endings_become_plain_newlines() {
        assert_eq!(settle(b"a\r\nb\r\n"), "a\nb\n");
    }

    #[test]
    fn colour_and_title_escapes_leave_no_trace() {
        assert_eq!(settle(b"\x1b[1;31mred\x1b[0m plain\n"), "red plain\n");
        assert_eq!(settle(b"\x1b]0;a title\x07text\n"), "text\n");
    }

    #[test]
    fn erase_in_line_works_at_the_cursor_and_whole() {
        assert_eq!(settle(b"abcdef\rxy\x1b[K\n"), "xy\n");
        assert_eq!(settle(b"abcdef\x1b[2K\rz\n"), "z\n");
    }

    #[test]
    fn the_column_escapes_move_the_way_a_progress_bar_expects() {
        assert_eq!(settle(b" 10%\x1b[1G 99%\n"), " 99%\n");
        assert_eq!(settle(b"ab\x1b[G\x1b[3Cz\n"), "ab z\n");
        assert_eq!(settle(b"50%\x1b[3D99%\n"), "99%\n");
        assert_eq!(settle(b"x\x1b[9Dy\n"), "y\n");
    }

    #[test]
    fn overwriting_less_than_was_there_keeps_the_rest() {
        assert_eq!(settle(b"abcdef\rxy\n"), "xycdef\n");
    }

    #[test]
    fn data_keeps_its_tabs_and_spaces() {
        assert_eq!(
            settle(b"all:\n\tcc -o a a.c  \n"),
            "all:\n\tcc -o a a.c  \n"
        );
    }

    #[test]
    fn backspace_steps_back_to_overwrite() {
        assert_eq!(settle(b"working |\x08/\x08-\x08\\\n"), "working \\\n");
    }

    #[test]
    fn a_character_split_between_chunks_is_reassembled() {
        let mut fold = Fold::new();
        fold.feed(b"\xe6\x97");
        fold.feed(b"\xa5\n");
        assert_eq!(fold.take_settled(), "日\n");
    }

    #[test]
    fn invalid_bytes_become_the_replacement_character() {
        assert_eq!(settle(b"a\xffb\n"), "a\u{FFFD}b\n");
    }

    #[test]
    fn finishing_hands_out_the_last_line() {
        let mut fold = Fold::new();
        fold.feed(b"a\nb 50%\rb 99%");
        assert_eq!(fold.finish(), "a\nb 99%");
    }

    #[test]
    fn a_runaway_line_stops_at_the_cap_and_says_so() {
        let mut fold = Fold::with_line_cap(8);
        fold.feed(&[b'x'; 20]);
        assert_eq!(fold.current(), "xxxxxxxx");
        assert!(fold.overflowed());
        assert!(!Fold::new().overflowed());
    }

    #[test]
    fn short_output_round_trips_through_head_tail() {
        let mut kept = HeadTail::with_caps(16, 16);
        kept.push("a\n\tb  \n");
        kept.push("c");
        assert_eq!(kept.render(None), "a\n\tb  \nc");
        assert_eq!(kept.omitted(), 0);
    }

    #[test]
    fn both_ends_survive_a_long_output() {
        let mut kept = HeadTail::with_caps(6, 6);
        for n in 1..=10 {
            kept.push(&format!("{n}\n"));
        }
        assert_eq!(kept.omitted(), 5);
        assert_eq!(kept.render(None), "1\n2\n3\n[… 5 lines omitted]\n9\n10\n");
    }

    #[test]
    fn the_cut_points_at_the_log_when_there_is_one() {
        let mut kept = HeadTail::with_caps(2, 2);
        kept.push("a\nb\nc\n");
        assert_eq!(
            kept.render(Some(std::path::Path::new("/tmp/t/b1.output"))),
            "a\n[… 1 line omitted — the full output is in /tmp/t/b1.output]\nc\n"
        );
    }

    #[test]
    fn a_line_bigger_than_the_tail_keeps_its_end() {
        let mut kept = HeadTail::with_caps(0, 4);
        kept.push("abcdefgh\n");
        assert_eq!(kept.render(None), "[… 1 line omitted]\nfgh\n");
    }

    #[test]
    fn cutting_never_splits_a_character() {
        let mut kept = HeadTail::with_caps(0, 4);
        kept.push("xx日本\n");
        assert_eq!(kept.render(None), "[… 1 line omitted]\n本\n");
    }

    #[test]
    fn the_ends_add_up_to_the_whole_budget_and_the_tail_is_bigger() {
        assert_eq!(HEAD_BYTES + TAIL_BYTES, zeroth_tools::TOOL_OUTPUT_MAX_BYTES);
        const { assert!(TAIL_BYTES > HEAD_BYTES) };
    }
}
