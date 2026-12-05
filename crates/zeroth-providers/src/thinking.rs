//! Splitting reasoning out of a streamed completion.
//!
//! Providers hand reasoning over in one of two ways, and both are normalised
//! here into one `(visible, reasoning)` pair per fed chunk:
//!
//! - **A field of its own** (`reasoning` / `reasoning_content`) — DeepSeek and
//!   several OpenRouter routes. Once any such delta arrives the splitter stops
//!   looking at content and lets both streams through untouched.
//! - **Tags inside the content** — `<think>…</think>` or
//!   `<reasoning>…</reasoning>`, as many local models write it. The splitter
//!   removes the markers, and holds back a tail that might still grow into one,
//!   so a marker split across two SSE frames is still found.
//!
//! The state machine is three-valued rather than a pair of booleans:
//! *before the reply* (only here may an opening tag be recognised), *inside a
//! block* (carrying which closing tag ends it), and *past the reply's start*
//! (nothing is markup any more, so a reply that talks about `<think>` is not
//! swallowed). Pure and unit-tested: `openai` feeds it and the kernel bridge
//! turns the reasoning delta into the thinking events behind the `Thinking for
//! Ns` status.

/// Final accumulated text after the stream completes.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ChatStreamResult {
    pub response: String,
    pub reasoning: String,
}

/// The tag pairs the inline convention uses, in the order they are checked.
const PAIRS: &[(&str, &str)] = &[("<think>", "</think>"), ("<reasoning>", "</reasoning>")];

/// What an opening scan found in the buffered text.
enum Opening {
    /// A tag starts the buffer: its opening and closing spellings.
    Found(&'static str, &'static str),
    /// The buffer is a prefix of some opening tag — wait for more.
    Incomplete,
    /// No tag here.
    None,
}

/// Peels reasoning out of a streamed reply, keeping the visible text and the
/// chain-of-thought apart so the TUI can show a thinking indicator without
/// ever rendering the reasoning itself.
#[derive(Debug, Clone)]
pub struct ThinkingSplitter {
    /// Visible text accumulated so far.
    visible: String,
    /// Reasoning accumulated so far.
    thought: String,
    /// A native reasoning field has been seen: both deltas pass through.
    native: bool,
    /// The closing tag of the block being read, while inside one.
    open: Option<&'static str>,
    /// Bytes held back because they may still become a marker.
    held: String,
    /// No visible byte has surfaced yet — opening tags count only here.
    unopened: bool,
}

impl Default for ThinkingSplitter {
    fn default() -> Self {
        Self {
            visible: String::new(),
            thought: String::new(),
            native: false,
            open: None,
            held: String::new(),
            // `true`, unlike the derived value: a fresh splitter has not
            // surfaced anything yet, so the very first chunk may open a block.
            unopened: true,
        }
    }
}

impl ThinkingSplitter {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn response(&self) -> &str {
        &self.visible
    }

    #[must_use]
    pub fn reasoning(&self) -> &str {
        &self.thought
    }

    /// Feed one raw chunk, returning `(visible_delta, reasoning_delta)` — what
    /// the caller should surface now. Either may be empty.
    pub fn feed(&mut self, response_delta: &str, reasoning_delta: &str) -> (String, String) {
        if !reasoning_delta.is_empty() {
            self.native = true;
        }
        let (mut visible, thought) = if self.native {
            (response_delta.to_string(), reasoning_delta.to_string())
        } else {
            self.inline(response_delta)
        };
        // The first visible bytes lose their leading whitespace, so a model
        // that opens with a blank line does not push the reply down. A
        // whitespace-only delta trims to nothing and must not consume the
        // one trim — the next delta still opens the reply.
        if self.unopened && !visible.is_empty() {
            visible = visible.trim_start().to_string();
            if !visible.is_empty() {
                self.unopened = false;
            }
        }
        if !visible.is_empty() {
            self.visible.push_str(&visible);
        }
        if !thought.is_empty() {
            self.thought.push_str(&thought);
        }
        (visible, thought)
    }

    /// The inline-tag path: one chunk of content, split into its visible and
    /// reasoning parts.
    fn inline(&mut self, delta: &str) -> (String, String) {
        let mut buffer = std::mem::take(&mut self.held);
        buffer.push_str(delta);
        match self.open {
            Some(close) => self.inside(buffer, close),
            None => self.outside(buffer),
        }
    }

    /// Read a chunk that is not already inside a block: only a still-unopened
    /// reply may begin one, and whitespace may precede the tag.
    fn outside(&mut self, buffer: String) -> (String, String) {
        if !self.unopened {
            return (buffer, String::new());
        }
        let buffer = if buffer.starts_with(char::is_whitespace) {
            buffer.trim_start().to_string()
        } else {
            buffer
        };
        match opening_of(&buffer) {
            Opening::Found(open, close) => {
                self.open = Some(close);
                self.inside(buffer[open.len()..].to_string(), close)
            }
            Opening::Incomplete => {
                self.held = buffer;
                (String::new(), String::new())
            }
            Opening::None => (buffer, String::new()),
        }
    }

    /// Read a chunk inside a block: everything up to `close` is reasoning, and
    /// a tail that could still become `close` is held back whole.
    fn inside(&mut self, buffer: String, close: &'static str) -> (String, String) {
        if let Some(at) = buffer.find(close) {
            let reasoning = buffer[..at].to_string();
            let rest = buffer[at + close.len()..].to_string();
            self.open = None;
            return (rest, reasoning);
        }
        if ends_with_partial(&buffer, close) {
            // Nothing may leak as visible text while the block may be closing.
            self.held = buffer;
            return (String::new(), String::new());
        }
        (String::new(), buffer)
    }

    /// Surface whatever was held back mid-marker as a final delta — so a stream
    /// ending inside a partial tag does not lose its tail. Call before
    /// [`finish`]; [`finish`] drains as well, so a caller that skips this only
    /// misses the tail as a *streamed* delta.
    ///
    /// [`finish`]: ThinkingSplitter::finish
    pub fn flush(&mut self) -> (String, String) {
        let pending = std::mem::take(&mut self.held);
        if pending.is_empty() {
            return (String::new(), String::new());
        }
        if self.open.is_some() {
            self.thought.push_str(&pending);
            (String::new(), pending)
        } else {
            self.visible.push_str(&pending);
            (pending, String::new())
        }
    }

    /// Flush and return the final accumulated split.
    ///
    /// [`flush`]: ThinkingSplitter::flush
    #[must_use]
    pub fn finish(mut self) -> ChatStreamResult {
        let _ = self.flush();
        ChatStreamResult {
            response: self.visible,
            reasoning: self.thought,
        }
    }
}

/// Does the buffer end in a proper prefix of `close`? A chunk ending that way
/// may still be completed by the next one.
fn ends_with_partial(buffer: &str, close: &str) -> bool {
    !buffer.is_empty() && (1..close.len()).any(|len| buffer.ends_with(&close[..len]))
}

/// What `buffer` starts with, if it is an opening tag or could become one.
fn opening_of(buffer: &str) -> Opening {
    for (open, close) in PAIRS {
        if buffer.starts_with(open) {
            return Opening::Found(open, close);
        }
        if buffer.len() < open.len() && open.starts_with(buffer) && !buffer.is_empty() {
            return Opening::Incomplete;
        }
    }
    Opening::None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Feed `chunks` and return `(visible, reasoning)` at the end.
    fn run(chunks: &[&str]) -> (String, String) {
        let mut splitter = ThinkingSplitter::new();
        for chunk in chunks {
            splitter.feed(chunk, "");
        }
        let done = splitter.finish();
        (done.response, done.reasoning)
    }

    /// Feed `chunks`, collecting every returned delta.
    fn deltas(chunks: &[&str]) -> (String, String) {
        let mut splitter = ThinkingSplitter::new();
        let (mut visible, mut reasoning) = (String::new(), String::new());
        for chunk in chunks {
            let (v, r) = splitter.feed(chunk, "");
            visible.push_str(&v);
            reasoning.push_str(&r);
        }
        (visible, reasoning)
    }

    #[test]
    fn a_native_reasoning_field_bypasses_tag_parsing() {
        let mut splitter = ThinkingSplitter::new();
        let (visible, reasoning) = splitter.feed("hello", "thinking");
        assert_eq!(visible, "hello");
        assert_eq!(reasoning, "thinking");
        // Content that looks like markup stays content once a native field
        // has shown the provider does not use tags.
        let (visible, reasoning) = splitter.feed("<think>x</think>", "");
        assert_eq!(visible, "<think>x</think>");
        assert!(reasoning.is_empty());
    }

    #[test]
    fn think_tags_are_peeled_off() {
        assert_eq!(
            run(&["<think>plan</think>actual"]),
            ("actual".to_string(), "plan".to_string())
        );
    }

    #[test]
    fn an_opening_tag_split_across_chunks_is_still_found() {
        let (visible, reasoning) = deltas(&["<thi", "nk>x</think>y"]);
        assert_eq!(visible, "y");
        assert_eq!(reasoning, "x");
    }

    #[test]
    fn a_closing_tag_split_across_chunks_holds_the_tail_whole() {
        // While the tail may still become "</think", nothing is allowed to
        // leak as visible text; the held reasoning surfaces once it resolves.
        let (visible, reasoning) = deltas(&["<think>plan", "more</thi", "nk>done"]);
        assert_eq!(visible, "done");
        assert_eq!(
            reasoning, "planmore",
            "plan surfaced, then the held tail on resolution"
        );
        assert_eq!(
            run(&["<think>plan", "more</thi", "nk>done"]),
            ("done".to_string(), "planmore".to_string())
        );
    }

    #[test]
    fn the_reasoning_spelling_works_too() {
        assert_eq!(
            run(&["<reasoning>why</reasoning>because"]),
            ("because".to_string(), "why".to_string())
        );
    }

    #[test]
    fn leading_whitespace_is_trimmed_once() {
        let mut splitter = ThinkingSplitter::new();
        assert_eq!(splitter.feed("   hi", "").0, "hi");
        // Only the first visible bytes are trimmed.
        assert_eq!(splitter.feed("   there", "").0, "   there");
    }

    #[test]
    fn plain_text_passes_straight_through() {
        let mut splitter = ThinkingSplitter::new();
        let (visible, reasoning) = splitter.feed("just text", "");
        assert_eq!(visible, "just text");
        assert!(reasoning.is_empty());
    }

    #[test]
    fn an_unterminated_block_ends_as_reasoning() {
        // A stream cut off inside `<think>` must not lose what it said.
        assert_eq!(
            run(&["<think>still going"]),
            (String::new(), "still going".to_string())
        );
    }

    #[test]
    fn flush_surfaces_a_held_partial_opening_tag() {
        let mut splitter = ThinkingSplitter::new();
        assert!(splitter.feed("<thi", "").0.is_empty(), "held, not shown");
        let (visible, reasoning) = splitter.flush();
        assert_eq!(visible, "<thi");
        assert!(reasoning.is_empty());
        assert_eq!(splitter.response(), "<thi");
    }

    #[test]
    fn flushing_nothing_returns_nothing() {
        let mut splitter = ThinkingSplitter::new();
        splitter.feed("plain text", "");
        assert_eq!(splitter.flush(), (String::new(), String::new()));
    }

    #[test]
    fn flush_inside_a_block_surfaces_reasoning() {
        let mut splitter = ThinkingSplitter::new();
        splitter.feed("<think>plan", "");
        splitter.feed("more</thi", "");
        let (visible, reasoning) = splitter.flush();
        assert!(visible.is_empty());
        assert_eq!(reasoning, "more</thi");
    }

    #[test]
    fn the_accumulators_hold_the_whole_split() {
        let mut splitter = ThinkingSplitter::new();
        splitter.feed("<think>a", "");
        splitter.feed("b</think>c", "");
        assert_eq!(splitter.reasoning(), "ab");
        assert_eq!(splitter.response(), "c");
    }

    #[test]
    fn whitespace_before_the_tag_does_not_hide_it() {
        // "\n<think>" is common; without this the whole chain-of-thought
        // would be shown as the reply.
        assert_eq!(
            run(&["\n<think>plan</think>hi"]),
            ("hi".to_string(), "plan".to_string())
        );
    }

    #[test]
    fn whitespace_then_a_split_tag_still_splits() {
        let (visible, reasoning) = deltas(&["\n<thi", "nk>plan</think>ok"]);
        assert_eq!(visible, "ok");
        assert_eq!(reasoning, "plan");
    }

    #[test]
    fn a_whitespace_only_delta_keeps_the_trim_for_the_next_one() {
        let mut splitter = ThinkingSplitter::new();
        assert_eq!(splitter.feed("\n\n", "").0, "");
        assert_eq!(splitter.feed("  hi", "").0, "hi");
        assert_eq!(splitter.response(), "hi");
    }

    #[test]
    fn markup_after_visible_text_is_just_text() {
        // Only a still-unopened reply may begin a block: a reply that writes
        // about the tag must not have that text swallowed.
        let mut splitter = ThinkingSplitter::new();
        splitter.feed("literal tags: ", "");
        let (visible, reasoning) = splitter.feed("<think>is markup</think>", "");
        assert_eq!(visible, "<think>is markup</think>");
        assert!(reasoning.is_empty());
    }

    #[test]
    fn a_fresh_splitter_may_open_a_block() {
        // `Default` has to match `new` here: the state of "nothing surfaced
        // yet" is what allows the first chunk to open a block.
        let mut splitter = ThinkingSplitter::default();
        assert_eq!(splitter.feed("<think>x", "").1, "x");
    }
}
