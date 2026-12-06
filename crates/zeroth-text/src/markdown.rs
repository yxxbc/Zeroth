//! Structural markdown taken from assistant replies (`docs/ui/markdown.md`).
//!
//! Replies arrive as a stream, and the selector/scrollback renderer (`ui`) has
//! to tell **fenced code** apart from prose: code keeps its indentation exactly
//! (no wrapping, no whitespace folding), prose wraps at word boundaries. This
//! module holds the pure, unit-tested pieces. [`parse_blocks`] makes one pass
//! over a text and sorts it into [`Block`]s (prose runs versus code), and
//! [`heading_level`] classifies a single prose line as an ATX heading.
//!
//! **Prefix stability is a construction property.** Which block a line belongs
//! to is a pure function of the lines *before* it (a left-to-right fence-state
//! scan, never a lookahead), so appending text can never reclassify a line
//! that already exists. That is what lets `ui::StreamRender::commit` keep
//! flushing finished lines into scrollback while a reply streams in
//! (CLAUDE.md invariant 2). A fence that has not been closed still renders as
//! code, identically to a closed one, so the eventual closing fence changes
//! nothing on screen.

use std::borrow::Cow;
use std::ops::RangeInclusive;

/// One structural chunk of an assistant reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    /// A run of consecutive non-code source lines (joined with `'\n'`), which
    /// the renderer wraps as prose.
    Prose(String),
    /// A fenced code block: the info-string language (its first token, when
    /// present) and the source lines between the fences, kept verbatim (the
    /// fences themselves are not included).
    Code {
        /// Fence language (`` ```rust `` → `Some("rust")`, a bare `` ``` `` →
        /// `None`).
        lang: Option<String>,
        /// The code's source lines, byte for byte (indentation intact).
        lines: Vec<String>,
    },
}

/// Split assistant text `text` into prose, fenced code and **indented-code**
/// [`Block`]s.
///
/// A line opens or closes a fence when it starts with three or more `` ` ``
/// or `~` after at most three leading spaces. A closing fence must use the
/// same character, be at least as long, and carry no info string. A fence left
/// unterminated at the end of the text still yields a trailing [`Block::Code`]
/// (see the module note on prefix stability).
///
/// A run of lines indented by four or more spaces (or starting with a tab) is
/// CommonMark **indented code** (`lang: None`) — but only where it does not
/// interrupt a paragraph: it must follow a blank line or the start of the text
/// (`prev_blank`). Blank lines inside the run stay part of it, and the first
/// non-blank line that is not indented ends it. This matches
/// `CodeBlockKind::Indented` from pulldown-cmark, which strips a four-space
/// marker and adds a four-space prefix again — a net no-op, since we keep the
/// source indentation as written.
#[must_use]
pub fn parse_blocks(text: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut paragraph: Vec<&str> = Vec::new();
    let mut body: Vec<String> = Vec::new();
    let mut lang: Option<String> = None;
    let mut fence: Option<(char, usize)> = None;
    let mut indented = false;
    let mut after_blank = true; // start of text counts as a blank boundary

    for line in text.split('\n') {
        // Inside a fence: everything is code until the matching closer.
        if let Some((marker, size)) = fence {
            if closes_fence(line, marker, size) {
                blocks.push(Block::Code {
                    lang: lang.take(),
                    lines: std::mem::take(&mut body),
                });
                fence = None;
            } else {
                body.push(line.to_string());
            }
            after_blank = false;
            continue;
        }
        let blank = line.trim().is_empty();
        // Inside an indented block: blank lines and still-indented lines stay
        // code; the first non-blank, non-indented line closes it (and is
        // reclassified just below).
        if indented {
            if blank || is_indented_code_line(line) {
                body.push(line.to_string());
                after_blank = blank;
                continue;
            }
            blocks.push(Block::Code {
                lang: None,
                lines: std::mem::take(&mut body),
            });
            indented = false;
        }
        if let Some((marker, size, info)) = fence_parts(line) {
            flush_prose(&mut paragraph, &mut blocks);
            fence = Some((marker, size));
            lang = fence_lang(info);
            after_blank = false;
        } else if !blank && after_blank && is_indented_code_line(line) && list_item(line).is_none()
        {
            // An indented code block may start only after a blank line or at
            // the text start (it must not break a paragraph) — and never on a
            // list-marker line: a four-space `- x` after a blank line is a
            // *nested item* of a loose list, which the top-level indent rule
            // would otherwise swallow (see [`list_item`]). Marker lines inside
            // an already-open block keep extending it above.
            flush_prose(&mut paragraph, &mut blocks);
            indented = true;
            body.push(line.to_string());
            after_blank = false;
        } else {
            paragraph.push(line);
            after_blank = blank;
        }
    }
    // End of text: flush whatever is still open. An unterminated fence — or a
    // trailing indented block — still renders as code (prefix stability).
    if fence.is_some() {
        blocks.push(Block::Code { lang, lines: body });
    } else if indented {
        blocks.push(Block::Code {
            lang: None,
            lines: body,
        });
    } else {
        flush_prose(&mut paragraph, &mut blocks);
    }
    blocks
}

/// Emit the pending prose run, if any.
fn flush_prose(lines: &mut Vec<&str>, out: &mut Vec<Block>) {
    if lines.is_empty() {
        return;
    }
    out.push(Block::Prose(lines.join("\n")));
    lines.clear();
}

/// How [`BlockScanner`] sorts one source line while a reply streams in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LineKind {
    /// A non-code line (prose or heading; the renderer decides which).
    Prose,
    /// An opening fence, carrying its info-string language (first token, used
    /// only to seed syntax highlighting). The renderer emits no line for it —
    /// the fence line and its language label are hidden.
    CodeStart(Option<String>),
    /// One verbatim code line — inside an open fence, or inside an
    /// **indented** (four-space) code block (the renderer highlights fenced
    /// code by language and indented code as plain text).
    Code,
    /// A closing fence — rendered as nothing (the fence is hidden).
    CodeEnd,
}

/// The **incremental** counterpart of [`parse_blocks`]: a left-to-right fence
/// state machine that classifies one source line per call. Feeding the same
/// lines in order produces exactly the prose/code split of [`parse_blocks`],
/// without rescanning the whole reply — which is how the streaming renderer
/// stays O(new lines) per chunk (`docs/ui/markdown.md`).
///
/// Prefix-stable: a line's [`LineKind`] depends only on earlier lines, so a
/// classification never changes once made.
///
/// `Clone` lets the streaming renderer peek at the classification of an
/// in-progress line without advancing the fence state it will resume from.
#[derive(Debug, Clone)]
pub struct BlockScanner {
    /// `(marker char, run length)` of the open fence, or `None` outside one.
    fence: Option<(char, usize)>,
    /// Whether the scanner is inside an **indented** (four-space) code block.
    indented: bool,
    /// Whether the previous line was blank (or this is the start of the text)
    /// — the gate that lets an indented line *start* a code block without
    /// interrupting a paragraph. Mirrors [`parse_blocks`].
    after_blank: bool,
}

impl Default for BlockScanner {
    fn default() -> Self {
        // `after_blank` starts true: before the first line the scanner sits on
        // a block boundary, so an indented first line opens an indented code
        // block.
        Self {
            fence: None,
            indented: false,
            after_blank: true,
        }
    }
}

impl BlockScanner {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Skip a line the caller already knows is paragraph text — the text of a
    /// task item, which no fence or indentation can turn into code.
    pub fn note_prose(&mut self, line: &str) {
        self.indented = false;
        self.after_blank = line.trim().is_empty();
    }

    /// Whether the scanner is inside an **indented** (four-space) code block —
    /// while there, a following blank or still-indented line is code too.
    #[must_use]
    pub fn in_indented(&self) -> bool {
        self.indented
    }

    /// Classify the next source line `line`, advancing the fence/indent state.
    /// The verdict depends only on earlier lines (left-to-right scan), so it
    /// never changes — the property scrollback commits rely on. Line by line
    /// this agrees with [`parse_blocks`].
    pub fn classify(&mut self, line: &str) -> LineKind {
        // Inside a fence: code until the matching closing fence.
        if let Some((marker, size)) = self.fence {
            self.after_blank = false;
            return if closes_fence(line, marker, size) {
                self.fence = None;
                LineKind::CodeEnd
            } else {
                LineKind::Code
            };
        }
        let blank = line.trim().is_empty();
        // Inside an indented block: blank and still-indented lines are code.
        if self.indented {
            if blank || is_indented_code_line(line) {
                self.after_blank = blank;
                return LineKind::Code;
            }
            self.indented = false; // it ended — reclassify this line below
        }
        if let Some((marker, size, info)) = fence_parts(line) {
            self.fence = Some((marker, size));
            self.after_blank = false;
            LineKind::CodeStart(fence_lang(info))
        } else if !blank
            && self.after_blank
            && is_indented_code_line(line)
            && list_item(line).is_none()
        {
            // Start an indented code block (its first line is the code
            // content, so there is no separate `CodeStart` — the renderer
            // highlights it as plain text). Never on a list-marker line: that
            // is a loose list's nested item (see [`list_item`]); a marker line
            // inside an open block keeps extending it above. Agrees with
            // [`parse_blocks`].
            self.indented = true;
            self.after_blank = false;
            LineKind::Code
        } else {
            self.after_blank = blank;
            LineKind::Prose
        }
    }
}

/// Does `line` close an open fence with marker `marker` and length `size` —
/// same family, at least as long, and carrying no info string?
fn closes_fence(line: &str, marker: char, size: usize) -> bool {
    match fence_parts(line) {
        Some((found, run, info)) => found == marker && run >= size && info.trim().is_empty(),
        None => false,
    }
}

/// Is `line` deeply enough indented to be CommonMark **indented code** — four
/// spaces or a leading tab (a tab counts as at least four columns)? Whether it
/// really *is* code still depends on context (it may not interrupt a
/// paragraph); the caller ([`parse_blocks`] / [`BlockScanner`]) applies that
/// `after_blank` gate.
#[must_use]
pub fn is_indented_code_line(line: &str) -> bool {
    line.starts_with("    ") || line.starts_with('\t')
}

/// Strip at most three leading spaces; `None` once there are four or more
/// (indented code, never a fence, heading or rule). The shared indentation
/// gate of every line-prefix helper here.
fn shallow(line: &str) -> Option<&str> {
    let body = line.trim_start_matches(' ');
    (line.len() - body.len() <= 3).then_some(body)
}

/// If `line` is a CommonMark **thematic break** (horizontal rule) — three or
/// more of the *same* `-`/`*`/`_` marker after at most three leading spaces,
/// optionally separated by spaces/tabs and nothing else — return the marker
/// character. The marker matters to the caller: a `-` rule is ambiguous with a
/// setext `H2` underline, so the renderer honours it only after a blank line,
/// while `*`/`_` are unambiguous. Either kind renders as a `———` dash rule
/// (`Event::Rule` in `markdown_render.rs`).
#[must_use]
pub fn thematic_break(line: &str) -> Option<char> {
    let (marker, count) = marker_run(line)?;
    (count >= 3).then_some(marker)
}

/// The single-family marker run of a candidate thematic break: after at most
/// three leading spaces (a leading tab counts as four columns — indented code,
/// never a rule), the line holds only one of `-`/`*`/`_` plus spaces/tabs.
/// Returns `(marker, count)`, or `None` for any other character, a mixture of
/// families, or nothing but whitespace. The one scan shared by
/// [`thematic_break`] (three or more) and [`is_partial_thematic_break`] (one or
/// two so far).
fn marker_run(line: &str) -> Option<(char, usize)> {
    let body = shallow(line)?;
    if body.starts_with('\t') {
        return None;
    }
    let marker = body.chars().find(|c| !matches!(c, ' ' | '\t'))?;
    if !matches!(marker, '-' | '*' | '_') {
        return None;
    }
    let mut count = 0;
    for c in body.chars() {
        if c == marker {
            count += 1;
        } else if c != ' ' && c != '\t' {
            return None;
        }
    }
    Some((marker, count))
}

/// Is `line` an *incomplete* thematic-break run — after at most three leading
/// spaces, only one family (`-`/`*`/`_`) of marker characters and spaces/tabs,
/// with just **one or two** markers so far, so one more marker could flip it
/// into a `———` rule? The streaming renderer withholds such a trailing line
/// whole — exactly like [`is_partial_fence`] — so that wrapping at a narrow
/// width does not commit a prose line that the finished rule then rewrites (a
/// differential test covers widths from 3 up). Deliberately conservative: it
/// also covers list-marker starts like `- ` (which settle as prose as soon as
/// a non-marker character arrives), and briefly withholding those is harmless —
/// `ui::StreamRender::finish` flushes them.
#[must_use]
pub fn is_partial_thematic_break(line: &str) -> bool {
    // One or two markers and nothing else → a third would open a rule.
    marker_run(line).is_some_and(|(_, count)| count == 1 || count == 2)
}

/// Is `line` an *incomplete* ATX heading — after at most three leading spaces,
/// nothing but a run of 1–6 `#`? Such a line already is an (N-level, empty)
/// heading, but its **style is not settled**: one more `#` deepens the level
/// (a different modifier set), and a seventh flips it back to prose — so at a
/// width narrower than the run, its wrapped rows cannot enter scrollback yet
/// (the same situation as [`is_partial_fence`]). A space or text after the
/// `#` run settles the level; any other leading character never was a heading.
#[must_use]
pub fn is_partial_heading(line: &str) -> bool {
    let Some(body) = shallow(line) else {
        return false; // four-plus spaces of indent is indented code, never a heading
    };
    let hashes = body.bytes().take_while(|&b| b == b'#').count();
    (1..=6).contains(&hashes) && hashes == body.len()
}

/// Does `line` open a fenced code block (a fence delimiter whose info string
/// is legal for a backtick fence) — the test lazy paragraph continuation must
/// fail, because a fence interrupts a paragraph.
#[must_use]
pub fn is_fence_opener(line: &str) -> bool {
    fence_parts(line).is_some()
}

/// If `line` is a fence delimiter — three or more `` ` `` or `~` after at most
/// three leading spaces — return `(marker char, run length, info string)`.
/// CommonMark: a *backtick* fence's info string may not contain a backtick
/// (such a line is inline code, not a fence — treating it as an opening fence
/// would swallow the rest of the reply as an unterminated block); a tilde
/// fence's info string may.
fn fence_parts(line: &str) -> Option<(char, usize, &str)> {
    let body = shallow(line)?;
    for marker in ['`', '~'] {
        let size = body.bytes().take_while(|&b| b == marker as u8).count();
        if size < 3 {
            continue;
        }
        let info = &body[size..];
        if marker == '`' && info.contains('`') {
            return None;
        }
        return Some((marker, size, info));
    }
    None
}

/// Is `line` an *incomplete* fence opener — after at most three leading
/// spaces, nothing but a run of **one or two** `` ` `` or `~` — so that a
/// third marker streaming in would flip it from prose to [`LineKind::CodeStart`]
/// and fold its wrapped prose rows into a single dim label row?
///
/// This is the only non-code line whose block classification is *not yet
/// settled*: the streaming renderer must withhold such a trailing line whole
/// (like a line inside code), or at a narrow width — where one or two markers
/// wrap onto two or more rows — it could commit a prose row that the third
/// marker then rewrites, breaking the immutable-scrollback invariant.
#[must_use]
pub fn is_partial_fence(line: &str) -> bool {
    let Some(body) = shallow(line) else {
        return false; // four-plus spaces of indent is indented code, never a fence
    };
    ['`', '~'].iter().any(|&marker| {
        let run = body.bytes().take_while(|&b| b == marker as u8).count();
        // One or two markers *and* nothing after them: a third opens a fence.
        (1..3).contains(&run) && run == body.len()
    })
}

/// The language of a fence info string: the first token before a comma,
/// space or tab (`"rust,no_run"` → `"rust"`, `"rust title=x"` → `"rust"`), or
/// `None` when empty.
#[must_use]
pub fn fence_lang(info: &str) -> Option<String> {
    let first = info.trim().split([',', ' ', '\t']).next()?;
    (!first.is_empty()).then(|| first.to_string())
}

/// Classify a single (prose) line as an ATX heading: `Some((level, text))`
/// where `text` is what follows the leading `#` run and its space; `None` when
/// the line is not a heading (no `#`, no space after the `#` run, more than
/// six `#`, or more than three spaces of leading indent).
#[must_use]
pub fn heading_level(line: &str) -> Option<(u8, &str)> {
    let body = shallow(line)?;
    let depth = body.bytes().take_while(|&b| b == b'#').count();
    if depth == 0 || depth > 6 {
        return None;
    }
    let after = &body[depth..];
    // An ATX heading needs a space after `#` (a bare `###` is an empty heading).
    if after.is_empty() {
        return Some((depth as u8, ""));
    }
    if !after.starts_with(' ') {
        return None;
    }
    // CommonMark's optional closing sequence: a `#` run that is the whole
    // content, or that follows a space, is not content (`## Title ##` →
    // `Title`).
    let content = after.trim_start_matches(' ').trim_end();
    let without_hashes = content.trim_end_matches('#');
    let content = if without_hashes.is_empty() {
        ""
    } else if without_hashes.ends_with(' ') {
        without_hashes.trim_end()
    } else {
        content
    };
    Some((depth as u8, content))
}

// --- GFM pipe tables (`docs/ui/markdown.md`). A table is a header row, a
// **delimiter row** (`|---|:-:|`) and zero or more data rows, all pipe-
// separated. Detection needs one row of lookahead (a header is only a header
// when the next row is a delimiter), and a new row can widen columns already
// emitted, so tables are **not** prefix-stable: the renderer buffers a whole
// table and commits it only once closed (`ui::AssistantRenderer`). The pure
// helpers below parse rows and delimiter rows. ---

/// The per-column text alignment a table delimiter row declares (GFM):
/// `:--` left, `:-:` centre, `--:` right, `---` unspecified.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Alignment {
    /// No colon — the renderer aligns left.
    None,
    /// `:---` — explicitly left.
    Left,
    /// `:--:` — centred.
    Center,
    /// `---:` — right.
    Right,
}

/// The line with up to three leading spaces removed and trailing whitespace
/// trimmed; `None` at four or more columns of indent (a leading tab or four
/// spaces is indented code, never a table). This is the indentation gate every
/// table helper here shares, matching [`fence_parts`].
fn table_body(line: &str) -> Option<&str> {
    let body = shallow(line)?;
    if body.starts_with('\t') {
        return None;
    }
    Some(body.trim_end())
}

/// Does `s` contain a `|` that a backslash does **not** escape — the cell
/// separator of a candidate table row?
fn unescaped_pipe(s: &str) -> bool {
    let mut escaped = false;
    s.chars().any(|ch| {
        if escaped {
            escaped = false;
            false
        } else if ch == '\\' {
            escaped = true;
            false
        } else {
            ch == '|'
        }
    })
}

/// Is `line` a *candidate* table row — after at most three leading spaces, it
/// holds an unescaped `|`? Candidate only: a header row becomes a real table
/// solely when the **next** row is a [`table_delimiter`] (the row of lookahead
/// the renderer handles by buffering — see `docs/ui/markdown.md`).
#[must_use]
pub fn is_table_row(line: &str) -> bool {
    table_body(line).is_some_and(unescaped_pipe)
}

/// Could `line` **open** a table block — a candidate header row that (after at
/// most three spaces of indent) carries a **leading pipe**? GFM makes the
/// leading pipe optional, but accepting the headerless form is incompatible
/// with immutable scrollback while streaming: any growing prose line could
/// become a header the moment a later `|` arrives (`` `span`a `` → `` `span`a | b ``),
/// repainting rows already committed as a grid. A leading `|` instead decides
/// candidacy at the line's **first** character, so ordinary prose commits as it
/// grows and is never reshaped — and it is the form models actually emit. Data
/// rows *inside* a confirmed table still use the lenient [`is_table_row`],
/// including re-joining the tail of a hard break
/// (docs/ui/table-streaming.md).
#[must_use]
pub fn is_table_header_candidate(line: &str) -> bool {
    table_body(line).is_some_and(|body| body.starts_with('|'))
}

/// Split a table row into its **whitespace-trimmed, unescaped** cell texts.
/// An optional leading and trailing pipe is dropped; interior empty cells
/// (`a || b`) are kept; `\|` is a literal pipe inside a cell, not a separator.
/// An indented-code line (never a table row) yields nothing.
#[must_use]
pub fn table_cells(line: &str) -> Vec<String> {
    match table_body(line) {
        Some(body) => cell_texts(body),
        None => Vec::new(),
    }
}

/// Split an already de-indented table row body into trimmed, unescaped cells.
fn cell_texts(body: &str) -> Vec<String> {
    let body = body.strip_prefix('|').unwrap_or(body);
    let mut cells: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut after_backslash = false;
    for ch in body.chars() {
        match (after_backslash, ch) {
            // Only a pipe escape belongs to the table (GFM): it keeps the pipe
            // inside its cell. Every other escape belongs to the inline parser
            // the cell hits next, so the pair passes through untouched —
            // `\*x\*` stays a literal `*x*` and never turns italic.
            (true, '|') => {
                current.push('|');
                after_backslash = false;
            }
            (true, other) => {
                current.push('\\');
                current.push(other);
                after_backslash = false;
            }
            (false, '\\') => after_backslash = true,
            (false, '|') => {
                cells.push(current.trim().to_string());
                current.clear();
            }
            (false, other) => current.push(other),
        }
    }
    if after_backslash {
        current.push('\\'); // a trailing lone backslash is literal
    }
    // Push the last cell unless it is the empty remainder left by a trailing
    // pipe (the optional closing separator). A single cell with no pipe still
    // counts.
    if !current.trim().is_empty() || cells.is_empty() {
        cells.push(current.trim().to_string());
    }
    cells
}

/// If `line` is a table **delimiter row** — after at most three leading
/// spaces, an unescaped pipe plus cells that each match `:?-+:?` (hyphens and
/// optional alignment colons) — return the per-column [`Alignment`], else
/// `None`. Requiring a pipe keeps a bare `---` a [`thematic_break`] rather
/// than a one-column delimiter row (the renderer consults this only after a
/// candidate header, so the header supplies the column count, which must
/// match).
#[must_use]
pub fn table_delimiter(line: &str) -> Option<Vec<Alignment>> {
    let body = table_body(line)?;
    if !unescaped_pipe(body) {
        return None;
    }
    let cells = cell_texts(body);
    if cells.is_empty() {
        return None;
    }
    cells.iter().map(|cell| alignment_of(cell)).collect()
}

/// Read one delimiter cell as an [`Alignment`]; `None` unless it is colons
/// around a non-empty hyphen run.
fn alignment_of(cell: &str) -> Option<Alignment> {
    let left = cell.starts_with(':');
    let right = cell.ends_with(':');
    let core = cell.strip_prefix(':').unwrap_or(cell);
    let core = core.strip_suffix(':').unwrap_or(core);
    if core.is_empty() || !core.bytes().all(|b| b == b'-') {
        return None;
    }
    Some(match (left, right) {
        (true, true) => Alignment::Center,
        (true, false) => Alignment::Left,
        (false, true) => Alignment::Right,
        (false, false) => Alignment::None,
    })
}

// --- Inline markdown (`docs/ui/markdown.md`). Emphasis in prose (`*`/`_`,
// `**`/`__`, and both at once), `~~strike~~`, `` `code` ``, `[text](url)` /
// `![alt](url)`, `<url>` autolinks, backslash escapes and HTML entities all
// parse into a tree of styled spans; `ui` maps each node to a `Style`.
// Emphasis follows CommonMark's **delimiter-run algorithm** — flanking rules,
// the rule of three, a closing `***` split between the two openers it closes —
// which is what pulldown-cmark's pass does, with one relaxation for CJK text
// ([`EmphasisRun::measure`]). Parsing is **inline-local**: unmatched markers
// stay literal, so the styling of a *complete* source line is final (its
// frozen rows are never restyled). A *trailing incomplete* line holding an
// unsettled construct is withheld from scrollback ([`has_open_inline`], wired
// into `ui::StreamRender::commit`) until it settles. ---

/// One inline node of a prose line. `Bold`/`Italic`/`Strike`/`Link` nest (their
/// contents are parsed too), so `**bold _and italic_**` is a `Bold` holding an
/// `Italic`; `Code`, an `Image`'s alt text and a `Url`'s text are literal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Inline {
    /// Literal text (escapes and entities already resolved).
    Text(String),
    /// `**bold**` / `__bold__`.
    Bold(Vec<Inline>),
    /// `*italic*` / `_italic_`.
    Italic(Vec<Inline>),
    /// `~~strikethrough~~`.
    Strike(Vec<Inline>),
    /// `` `inline code` `` — rendered literally, in the code colour.
    Code(String),
    /// `[text](url)` — the text nests, the URL is shown after it.
    Link {
        /// The link's display text (parsed, so nested emphasis works).
        text: Vec<Inline>,
        /// The link target, rendered as ` (url)` after the text.
        url: String,
    },
    /// `![alt](url)` — rendered as its alt text (the URL is discarded).
    Image {
        /// The image's alt text.
        alt: String,
    },
    /// An autolink — `<https://…>` or `<me@example.com>` — shown as its bare
    /// text with the angle brackets dropped, linking to `target` (an address
    /// gains `mailto:`).
    Url {
        /// What the reader sees: the URL or address as written.
        text: String,
        /// What a click opens.
        target: String,
    },
}

/// Parse the prose line `line` into inline nodes (`docs/ui/markdown.md`).
/// Left to right and inline-local: unmatched or non-flanking markers stay
/// literal, so the result for a **complete** line is final (end of line is
/// prefix stability).
#[must_use]
pub fn parse_inline(text: &str) -> Vec<Inline> {
    InlineParser::parse(text).into_nodes()
}

/// Does `text` (a still-growing trailing line) hold an **unsettled** inline
/// construct that later characters could still parse — restyling text already
/// emitted: an emphasis/strike opener with no closer yet, a code span with no
/// closing run, a link or image whose bracket or parenthesis is still open, an
/// autolink or entity still forming. The stream committer withholds such a
/// line whole (like a line inside code) until it settles, keeping scrollback
/// immutable. A `*` that cannot flank (`2 * 3`), an intra-word `_`
/// (`foo_bar`), an escaped marker, or a settled literal `[a]` are **not**
/// unsettled.
#[must_use]
pub fn has_open_inline(text: &str) -> bool {
    // A marker at the **very end** of a growing line is *pending*, not final:
    // an emphasis run's flanking verdict — whether it opens at all — depends
    // on characters that have not streamed in yet (`~~` + `s` hides the tildes
    // and strikes what follows; `~~` + ` ` leaves them literal); a `!` becomes
    // an image opener if a `[` lands next; a trailing backtick may be a
    // closing run the next character **extends** (`` `x` `` + `` ` `` →
    // `` `x`` `` — exact-run matching breaks and the seemingly final span
    // falls back to literal); `\` escapes the next character, `<` may open an
    // autolink, and `&` may open an entity. Either way already-wrapped text
    // would be restyled, so the committer has to withhold the line. A complete
    // line settles these on its own (end of line means no successor), which is
    // why the check lives here and not in [`parse_inline`].
    if matches!(
        text.chars().next_back(),
        Some('*' | '_' | '~' | '!' | '`' | '\\' | '<' | '&')
    ) {
        return true;
    }
    InlineParser::parse(text).unresolved
}

/// One delimiter run (`*`, `_`, or a `~~` pair) and what CommonMark's flanking
/// rules let it do.
#[derive(Debug, Clone, Copy)]
struct EmphasisRun {
    /// The marker character.
    marker: char,
    /// Markers not yet consumed by a match.
    width: usize,
    /// The run's original length (the rule of three reads it).
    original: usize,
    /// Whether the run may open emphasis.
    opens: bool,
    /// Whether the run may close emphasis.
    closes: bool,
}

impl EmphasisRun {
    /// The `marker` run spanning `text[start..end]`, with its abilities read
    /// from the surrounding characters (CommonMark's left/right flanking
    /// rules; the ends of the line count as whitespace). `_` additionally
    /// refuses to open or close inside a word, so `snake_case` stays literal.
    ///
    /// The relaxation: CJK text does not put spaces between words, so a run
    /// whose outer neighbour is a CJK character is exempt from the punctuation
    /// clause on that side — `**标题：**内容` (closing after full-width
    /// punctuation and before CJK letters) and `这是**“引用”**` both still
    /// emphasise, where strict CommonMark would show the markers.
    fn measure(text: &str, start: usize, end: usize, marker: char) -> Self {
        let before = text[..start].chars().next_back();
        let after = text[end..].chars().next();
        let before_space = before.is_none_or(char::is_whitespace);
        let after_space = after.is_none_or(char::is_whitespace);
        let before_punct = before.is_some_and(is_inline_punct);
        let after_punct = after.is_some_and(is_inline_punct);
        let before_cjk = before.is_some_and(is_cjk);
        let after_cjk = after.is_some_and(is_cjk);
        let left = !after_space && (!after_punct || before_space || before_punct || before_cjk);
        let right = !before_space && (!before_punct || after_space || after_punct || after_cjk);
        let (opens, closes) = if marker == '_' {
            (
                left && (!right || before_punct),
                right && (!left || after_punct),
            )
        } else {
            (left, right)
        };
        let width = end - start; // markers are ASCII: bytes == chars
        Self {
            marker,
            width,
            original: width,
            opens,
            closes,
        }
    }
}

/// CommonMark's punctuation class for flanking: ASCII punctuation, or any
/// other character that is neither alphanumeric nor whitespace (Unicode
/// punctuation and symbols — `“`, `：`, an emoji).
fn is_inline_punct(c: char) -> bool {
    c.is_ascii_punctuation() || (!c.is_ascii() && !c.is_alphanumeric() && !c.is_whitespace())
}

/// Code-point ranges treated as CJK — ideographs, kana, hangul, and the CJK
/// and full-width punctuation blocks — read by [`EmphasisRun::measure`]'s
/// relaxation.
const CJK_RANGES: &[RangeInclusive<u32>] = &[
    0x30000..=0x3134F,
    0x20000..=0x2FA1F,
    0x4E00..=0x9FFF,
    0x3400..=0x4DBF,
    0xF900..=0xFAFF,
    0x1100..=0x11FF,
    0xA960..=0xA97F,
    0xAC00..=0xD7FF,
    0x3040..=0x30FF,
    0x2E80..=0x2FDF,
    0x31F0..=0x31FF,
    0x2FF0..=0x2FFF,
    0xFE30..=0xFE4F,
    0xFF00..=0xFFEF,
];

/// Is `c` a CJK character (see [`CJK_RANGES`])?
fn is_cjk(c: char) -> bool {
    let code = c as u32;
    CJK_RANGES.iter().any(|range| range.contains(&code))
}

/// One piece of the line being parsed: text, a finished node, a delimiter run
/// still waiting for a match, or the slot a match emptied.
#[derive(Debug)]
enum Chunk {
    Text(String),
    Node(Inline),
    Delim(EmphasisRun),
    Hole,
}

/// Inline parse of one line: its chunks form an arena-backed linked list (so
/// wrapping a matched span never moves indices), plus CommonMark's delimiter
/// stack and whether anything is still unresolved.
struct InlineParser {
    chunks: Vec<Chunk>,
    prev: Vec<Option<usize>>,
    next: Vec<Option<usize>>,
    head: Option<usize>,
    tail: Option<usize>,
    /// Arena ids of delimiter chunks in line order; `None` once removed.
    delims: Vec<Option<usize>>,
    /// An unresolved construct has been seen (see [`has_open_inline`]).
    unresolved: bool,
}

impl InlineParser {
    /// Tokenise `text` and resolve its emphasis.
    fn parse(text: &str) -> Self {
        let mut parser = Self {
            chunks: Vec::new(),
            prev: Vec::new(),
            next: Vec::new(),
            head: None,
            tail: None,
            delims: Vec::new(),
            unresolved: false,
        };
        let pairs = PairIndex::new(text);
        let mut plain = String::new();
        let mut at = 0;
        while at < text.len() {
            let rest = &text[at..];
            let c = rest.chars().next().expect("at is a char boundary < len");
            match c {
                '\\' => {
                    // A backslash escapes ASCII punctuation: the character is
                    // literal and never a delimiter. Anything else keeps the
                    // backslash.
                    match rest[1..].chars().next() {
                        Some(next) if next.is_ascii_punctuation() => {
                            plain.push(next);
                            at += 1 + next.len_utf8();
                        }
                        _ => {
                            plain.push('\\');
                            at += 1;
                        }
                    }
                }
                '`' => {
                    if let Some((node, next)) = code_at(text, at) {
                        parser.flush_text(&mut plain);
                        parser.push(Chunk::Node(node));
                        at = next;
                    } else {
                        // No closing run of the same length: this run is
                        // literal for now, but a closer may still arrive.
                        let run = rest.bytes().take_while(|&b| b == b'`').count();
                        plain.push_str(&rest[..run]);
                        parser.unresolved = true;
                        at += run;
                    }
                }
                '!' if rest.starts_with("![") => {
                    if let Some((node, next)) = image_at(text, at, &pairs) {
                        parser.flush_text(&mut plain);
                        parser.push(Chunk::Node(node));
                        at = next;
                    } else {
                        parser.unresolved |= link_openable(text, at, &pairs);
                        plain.push('!');
                        at += 1;
                    }
                }
                '[' => {
                    if let Some((node, next)) = link_at(text, at, &pairs) {
                        parser.flush_text(&mut plain);
                        parser.push(Chunk::Node(node));
                        at = next;
                    } else {
                        parser.unresolved |= link_openable(text, at, &pairs);
                        plain.push('[');
                        at += 1;
                    }
                }
                '<' => {
                    if let Some((node, next)) = autolink_at(text, at) {
                        parser.flush_text(&mut plain);
                        parser.push(Chunk::Node(node));
                        at = next;
                    } else {
                        parser.unresolved |= autolink_forming(&rest[1..]);
                        plain.push('<');
                        at += 1;
                    }
                }
                '&' => {
                    if let Some((decoded, len)) = entity_at(rest) {
                        plain.push_str(&decoded);
                        at += len;
                    } else {
                        parser.unresolved |= entity_forming(&rest[1..]);
                        plain.push('&');
                        at += 1;
                    }
                }
                '*' | '_' | '~' => {
                    let run = rest.bytes().take_while(|&b| b == c as u8).count();
                    // Strikethrough is a `~~` pair; any other tilde run is text.
                    let delim = (c != '~' || run == 2)
                        .then(|| EmphasisRun::measure(text, at, at + run, c))
                        .filter(|run| run.opens || run.closes);
                    match delim {
                        Some(run) => {
                            parser.flush_text(&mut plain);
                            let id = parser.push(Chunk::Delim(run));
                            parser.delims.push(Some(id));
                        }
                        None => plain.push_str(&rest[..run]),
                    }
                    at += run;
                }
                _ => {
                    plain.push(c);
                    at += c.len_utf8();
                }
            }
        }
        parser.flush_text(&mut plain);
        parser.resolve_emphasis();
        // Runs that could still open but found no match wait for a closer that
        // may stream in later.
        parser.unresolved |= parser.delims.iter().flatten().any(
            |&id| matches!(parser.chunks[id], Chunk::Delim(run) if run.opens && run.width > 0),
        );
        parser
    }

    /// Append a chunk at the end of the list, returning its arena id.
    fn push(&mut self, chunk: Chunk) -> usize {
        let id = self.chunks.len();
        self.chunks.push(chunk);
        self.prev.push(self.tail);
        self.next.push(None);
        match self.tail {
            Some(tail) => self.next[tail] = Some(id),
            None => self.head = Some(id),
        }
        self.tail = Some(id);
        id
    }

    /// Flush the accumulated plain text as one chunk (no-op when empty).
    fn flush_text(&mut self, plain: &mut String) {
        if !plain.is_empty() {
            self.push(Chunk::Text(std::mem::take(plain)));
        }
    }

    /// The delimiter run behind arena id `id`.
    fn run(&self, id: usize) -> EmphasisRun {
        match self.chunks[id] {
            Chunk::Delim(run) => run,
            _ => unreachable!("the stack holds only delimiter chunks"),
        }
    }

    /// Run CommonMark's `process_emphasis` across the whole delimiter stack:
    /// each closer takes the nearest compatible opener to its left, and the
    /// chunks between the two become a `Bold`/`Italic`/`Strike` node.
    /// `openers_bottom` remembers per closer kind how far back a search
    /// already came up empty, which keeps a line full of unmatched markers
    /// linear.
    fn resolve_emphasis(&mut self) {
        let mut openers_bottom: Vec<((char, bool, usize), usize)> = Vec::new();
        let mut pos = 0;
        while pos < self.delims.len() {
            let Some(closer_id) = self.delims[pos] else {
                pos += 1;
                continue;
            };
            let closer = self.run(closer_id);
            if !closer.closes || closer.width == 0 {
                pos += 1;
                continue;
            }
            let key = (closer.marker, closer.opens, closer.original % 3);
            let bottom = openers_bottom
                .iter()
                .find(|(k, _)| *k == key)
                .map_or(0, |&(_, b)| b);
            let opener = (bottom..pos).rev().find_map(|slot| {
                let id = self.delims[slot]?;
                let run = self.run(id);
                let compatible = run.marker == closer.marker && run.opens && run.width > 0;
                let rule_of_three = (run.closes || closer.opens)
                    && (run.original + closer.original).is_multiple_of(3)
                    && !(run.original.is_multiple_of(3) && closer.original.is_multiple_of(3));
                (compatible && !rule_of_three).then_some((slot, id))
            });
            let Some((slot, opener_id)) = opener else {
                match openers_bottom.iter_mut().find(|(k, _)| *k == key) {
                    Some((_, b)) => *b = pos,
                    None => openers_bottom.push((key, pos)),
                }
                if !closer.opens {
                    self.delims[pos] = None;
                }
                pos += 1;
                continue;
            };
            let opener = self.run(opener_id);
            let used = if closer.marker == '~' || (opener.width >= 2 && closer.width >= 2) {
                2
            } else {
                1
            };
            let children = self.cut_between(opener_id, closer_id);
            let node = match (closer.marker, used) {
                ('~', _) => Inline::Strike(children),
                (_, 2) => Inline::Bold(children),
                _ => Inline::Italic(children),
            };
            self.splice_between(opener_id, closer_id, Chunk::Node(node));
            for hole in &mut self.delims[slot + 1..pos] {
                *hole = None;
            }
            if let Chunk::Delim(run) = &mut self.chunks[opener_id] {
                run.width -= used;
                if run.width == 0 {
                    self.delims[slot] = None;
                }
            }
            if let Chunk::Delim(run) = &mut self.chunks[closer_id] {
                run.width -= used;
                if run.width == 0 {
                    self.delims[pos] = None;
                    pos += 1;
                }
            }
        }
    }

    /// Detach every chunk strictly between arena ids `from` and `to` and
    /// return them as inline nodes (unmatched runs among them are literal text
    /// by now).
    fn cut_between(&mut self, from: usize, to: usize) -> Vec<Inline> {
        let mut out = Vec::new();
        let mut current = self.next[from];
        while let Some(id) = current {
            if id == to {
                break;
            }
            current = self.next[id];
            let chunk = std::mem::replace(&mut self.chunks[id], Chunk::Hole);
            append_chunk(&mut out, chunk);
        }
        self.next[from] = Some(to);
        self.prev[to] = Some(from);
        out
    }

    /// Link a new chunk between adjacent arena ids `from` and `to`.
    fn splice_between(&mut self, from: usize, to: usize, chunk: Chunk) {
        let id = self.chunks.len();
        self.chunks.push(chunk);
        self.prev.push(Some(from));
        self.next.push(Some(to));
        self.next[from] = Some(id);
        self.prev[to] = Some(id);
    }

    /// The finished nodes in line order, adjacent text merged.
    fn into_nodes(mut self) -> Vec<Inline> {
        let mut out = Vec::new();
        let mut current = self.head;
        while let Some(id) = current {
            current = self.next[id];
            let chunk = std::mem::replace(&mut self.chunks[id], Chunk::Hole);
            append_chunk(&mut out, chunk);
        }
        out
    }
}

/// Append `chunk` to `out` as an inline node, merging text into the previous
/// text node: a delimiter run's unconsumed markers are literal text by now.
fn append_chunk(out: &mut Vec<Inline>, chunk: Chunk) {
    let text = match chunk {
        Chunk::Text(text) => text,
        Chunk::Delim(run) if run.width > 0 => run.marker.to_string().repeat(run.width),
        Chunk::Delim(_) | Chunk::Hole => return,
        Chunk::Node(node) => {
            out.push(node);
            return;
        }
    };
    match out.last_mut() {
        Some(Inline::Text(last)) => last.push_str(&text),
        _ => out.push(Inline::Text(text)),
    }
}

/// Parse a code span delimited by backticks starting at byte `i`: a run of N
/// backticks is closed by the next run of **exactly** N. Per CommonMark, one
/// leading and trailing space is stripped (unless the content is all spaces).
fn code_at(text: &str, i: usize) -> Option<(Inline, usize)> {
    let opening = text[i..].bytes().take_while(|&b| b == b'`').count();
    let content_start = i + opening;
    let bytes = text.as_bytes();
    let mut at = content_start;
    while at < text.len() {
        if bytes[at] != b'`' {
            at += 1;
            continue;
        }
        let run = text[at..].bytes().take_while(|&b| b == b'`').count();
        if run == opening {
            let content = strip_code_span(&text[content_start..at]);
            return Some((Inline::Code(content), at + run));
        }
        at += run;
    }
    None
}

/// Strip one leading and trailing space from code-span content unless it is
/// all spaces (CommonMark), so `` ` x ` `` → `x`.
fn strip_code_span(content: &str) -> String {
    let padded = content.len() >= 2 && content.starts_with(' ') && content.ends_with(' ');
    if padded && !content.trim().is_empty() {
        content[1..content.len() - 1].to_string()
    } else {
        content.to_string()
    }
}

/// Every matched `[`…`]` and `(`…`)` pair in a line, found in one pass — depth
/// is tracked per kind and a backslash skips the byte after it — giving the
/// same pairs a forward scan from each opener would. A line of unclosed
/// brackets used to re-scan the rest for every `[` (twice: once to try a link,
/// once to ask whether one could still form), making a 25 KB line of `![` take
/// over a second per render.
struct PairIndex {
    /// `(open, close)` byte offsets of matched `[`/`]`, sorted by opener.
    square: Vec<(usize, usize)>,
    /// The same for `(`/`)`.
    round: Vec<(usize, usize)>,
}

impl PairIndex {
    fn new(text: &str) -> Self {
        let bytes = text.as_bytes();
        let mut square = Vec::new();
        let mut round = Vec::new();
        let mut open_square = Vec::new();
        let mut open_round = Vec::new();
        let mut at = 0;
        while at < bytes.len() {
            match bytes[at] {
                b'\\' => {
                    at += 2; // skip the escaped byte
                    continue;
                }
                b'[' => open_square.push(at),
                b']' => {
                    if let Some(open) = open_square.pop() {
                        square.push((open, at));
                    }
                }
                b'(' => open_round.push(at),
                b')' => {
                    if let Some(open) = open_round.pop() {
                        round.push((open, at));
                    }
                }
                _ => {}
            }
            at += 1;
        }
        square.sort_unstable();
        round.sort_unstable();
        Self { square, round }
    }

    /// The content between the `[` at byte `i` and its matching `]`, plus the
    /// byte index just past the `]`.
    fn square_content<'a>(&self, text: &'a str, i: usize) -> Option<(&'a str, usize)> {
        Self::content(&self.square, text, i)
    }

    /// The content between the `(` at byte `i` and its matching `)`, plus the
    /// byte index just past the `)`.
    fn round_content<'a>(&self, text: &'a str, i: usize) -> Option<(&'a str, usize)> {
        Self::content(&self.round, text, i)
    }

    fn content<'a>(pairs: &[(usize, usize)], text: &'a str, i: usize) -> Option<(&'a str, usize)> {
        let k = pairs.binary_search_by_key(&i, |&(open, _)| open).ok()?;
        let close = pairs[k].1;
        Some((&text[i + 1..close], close + 1))
    }
}

/// Parse a `[text](url)` link at byte `i` (`text[i] == '['`).
fn link_at(text: &str, i: usize, pairs: &PairIndex) -> Option<(Inline, usize)> {
    let (label, after_label) = pairs.square_content(text, i)?;
    let (url, next) = pairs.round_content(text, after_label)?;
    Some((
        Inline::Link {
            text: parse_inline(label),
            url: link_destination(url),
        },
        next,
    ))
}

/// Parse an `![alt](url)` image at byte `i` (`text[i..]` starts with `![`).
fn image_at(text: &str, i: usize, pairs: &PairIndex) -> Option<(Inline, usize)> {
    let (alt, after_alt) = pairs.square_content(text, i + 1)?;
    let (_url, next) = pairs.round_content(text, after_alt)?;
    Some((
        Inline::Image {
            alt: unescape_punct(alt),
        },
        next,
    ))
}

/// The target inside a link's parentheses: a `<…>`-wrapped target, otherwise
/// everything up to the first space — a following optional `"title"` is
/// dropped, as pulldown-cmark's parser drops it — with escapes resolved.
fn link_destination(paren: &str) -> String {
    let paren = paren.trim();
    let dest = match paren.strip_prefix('<').and_then(|p| p.split_once('>')) {
        Some((inner, _)) => inner,
        None => paren.split_whitespace().next().unwrap_or(""),
    };
    unescape_punct(dest)
}

/// `s` with every backslash-escaped ASCII punctuation removed — link targets
/// and alt text keep no escapes their source text needed.
fn unescape_punct(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\'
            && let Some(&next) = chars.peek()
            && next.is_ascii_punctuation()
        {
            out.push(next);
            chars.next();
        } else {
            out.push(c);
        }
    }
    out
}

/// Can the `[`/`![` at byte `i` still grow into a link — is its bracket
/// unclosed, or closed with the `(url)` part still incomplete (or still
/// startable)? Text `[a]` followed by anything but `(` is settled literal, not
/// openable.
fn link_openable(text: &str, i: usize, pairs: &PairIndex) -> bool {
    let open = if text[i..].starts_with('!') { i + 1 } else { i };
    let Some((_, after_label)) = pairs.square_content(text, open) else {
        return true; // the bracket is still unclosed
    };
    match text[after_label..].chars().next() {
        None => true, // a trailing `[label]` — `(` may still follow
        Some('(') => pairs.round_content(text, after_label).is_none(), // `(url` unclosed
        Some(_) => false, // `[label]x` — settled, not a link
    }
}

/// Parse an autolink at byte `i` (`text[i] == '<'`): a URL — a 2–32 character
/// scheme, a `:`, then no space, `<` or `>` — or an email address closed by
/// `>`. Anything else (`<div>`, `a < b`) is not one.
fn autolink_at(text: &str, i: usize) -> Option<(Inline, usize)> {
    let rest = &text[i + 1..];
    // The body ends at the first character an autolink cannot hold, which must
    // be the closing `>` — a scan bounded by one word.
    let end = rest.find(|c: char| c == '>' || c == '<' || c.is_whitespace() || c.is_control())?;
    let body = &rest[..end];
    if !rest[end..].starts_with('>') || body.is_empty() {
        return None;
    }
    let node = if is_uri_autolink(body) {
        Inline::Url {
            text: body.to_string(),
            target: body.to_string(),
        }
    } else if is_email_autolink(body) {
        Inline::Url {
            text: body.to_string(),
            target: format!("mailto:{body}"),
        }
    } else {
        return None;
    };
    Some((node, i + 1 + end + 1))
}

/// Is `body` a CommonMark absolute URI: a 2–32 character scheme (a letter,
/// then letters, digits, `+`, `.` or `-`), a `:`, then the rest?
fn is_uri_autolink(body: &str) -> bool {
    let Some(colon) = body.find(':') else {
        return false;
    };
    scheme_ok(&body[..colon])
}

/// A CommonMark scheme: 2–32 characters, an ASCII letter first, then letters,
/// digits, `+`, `.` or `-`.
fn scheme_ok(scheme: &str) -> bool {
    (2..=32).contains(&scheme.len())
        && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
}

/// May `c` appear in the local part of an email autolink?
fn is_email_local_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || ".!#$%&'*+/=?^_`{|}~-".contains(c)
}

/// Is `body` a CommonMark email autolink: a local part, `@`, then dot-separated
/// labels of letters, digits and inner hyphens?
fn is_email_autolink(body: &str) -> bool {
    let Some((local, domain)) = body.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && local.chars().all(is_email_local_char)
        && !domain.is_empty()
        && domain.split('.').all(label_ok)
}

/// Is one domain label of an email autolink well formed?
fn label_ok(label: &str) -> bool {
    !label.is_empty()
        && label.len() <= 63
        && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        && !label.starts_with('-')
        && !label.ends_with('-')
}

/// Could `rest` — everything after a `<` to the end of the line — still grow
/// into an autolink: no `>` yet, nothing an autolink cannot hold, and still on
/// the way to a scheme or an address?
fn autolink_forming(rest: &str) -> bool {
    if rest
        .chars()
        .any(|c| c == '>' || c == '<' || c.is_whitespace() || c.is_control())
    {
        return false;
    }
    let scheme_prefix = match rest.find(':') {
        Some(colon) => scheme_ok(&rest[..colon]),
        None => {
            rest.len() <= 32
                && rest.chars().next().is_none_or(|c| c.is_ascii_alphabetic())
                && rest
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
        }
    };
    let email_prefix = match rest.split_once('@') {
        Some((local, domain)) => {
            !local.is_empty()
                && local.chars().all(is_email_local_char)
                && domain
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.'))
        }
        None => rest.chars().all(is_email_local_char),
    };
    scheme_prefix || email_prefix
}

/// The named HTML entities that decode in prose — the ones models actually
/// emit. Anything else stays literal, like an unknown `&name;` in CommonMark.
const ENTITIES: &[(&str, &str)] = &[
    ("amp", "&"),
    ("lt", "<"),
    ("gt", ">"),
    ("quot", "\""),
    ("apos", "'"),
    ("nbsp", "\u{a0}"),
    ("copy", "©"),
    ("reg", "®"),
    ("trade", "™"),
    ("hellip", "…"),
    ("mdash", "—"),
    ("ndash", "–"),
    ("lsquo", "‘"),
    ("rsquo", "’"),
    ("ldquo", "“"),
    ("rdquo", "”"),
    ("laquo", "«"),
    ("raquo", "»"),
    ("bull", "•"),
    ("middot", "·"),
    ("times", "×"),
    ("divide", "÷"),
    ("plusmn", "±"),
    ("minus", "−"),
    ("deg", "°"),
    ("micro", "µ"),
    ("para", "¶"),
    ("sect", "§"),
    ("cent", "¢"),
    ("pound", "£"),
    ("euro", "€"),
    ("yen", "¥"),
    ("larr", "←"),
    ("rarr", "→"),
    ("uarr", "↑"),
    ("darr", "↓"),
    ("harr", "↔"),
    ("lArr", "⇐"),
    ("rArr", "⇒"),
    ("hArr", "⇔"),
    ("le", "≤"),
    ("ge", "≥"),
    ("ne", "≠"),
    ("asymp", "≈"),
    ("infin", "∞"),
    ("check", "✓"),
    ("cross", "✗"),
    ("star", "☆"),
    ("hearts", "♥"),
    ("zwj", "\u{200d}"),
    ("zwnj", "\u{200c}"),
    ("ensp", "\u{2002}"),
    ("emsp", "\u{2003}"),
    ("thinsp", "\u{2009}"),
];

/// Parse an entity at the start of `rest` (`rest` starts with `&`): a named
/// entity from [`ENTITIES`], or a decimal (`&#169;`) / hexadecimal
/// (`&#x2014;`) character reference — an invalid or zero code point becomes
/// U+FFFD, as CommonMark says. Returns the text and the entity's byte length.
fn entity_at(rest: &str) -> Option<(String, usize)> {
    // Entity names and numbers are short and ASCII: cap the lookahead so a
    // line of `&` stays linear.
    let body_len = rest[1..]
        .bytes()
        .take(33)
        .take_while(|b| b.is_ascii_alphanumeric() || *b == b'#')
        .count();
    if rest.as_bytes().get(1 + body_len) != Some(&b';') {
        return None;
    }
    let body = &rest[1..1 + body_len];
    let decoded = match body.strip_prefix('#') {
        Some(number) => decode_reference(number)?,
        None => ENTITIES
            .iter()
            .find(|(name, _)| *name == body)
            .map(|(_, value)| (*value).to_string())?,
    };
    Some((decoded, body_len + 2))
}

/// Decode the digits of a numeric character reference (`x2014`, `169`).
fn decode_reference(number: &str) -> Option<String> {
    let (digits, radix) = match number.strip_prefix(['x', 'X']) {
        Some(hex) => (hex, 16),
        None => (number, 10),
    };
    let limit = if radix == 16 { 6 } else { 7 };
    if digits.is_empty() || digits.len() > limit || !digits.chars().all(|c| c.is_digit(radix)) {
        return None;
    }
    let code = u32::from_str_radix(digits, radix).ok()?;
    let decoded = char::from_u32(code)
        .filter(|&c| c != '\0')
        .unwrap_or('\u{fffd}');
    Some(decoded.to_string())
}

/// Could `rest` — everything after `&` to the end of the line — still become
/// an entity once a `;` arrives?
fn entity_forming(rest: &str) -> bool {
    let body = rest
        .strip_prefix('#')
        .map_or(rest, |n| n.strip_prefix(['x', 'X']).unwrap_or(n));
    rest.len() <= 32 && body.chars().all(|c| c.is_ascii_alphanumeric())
}

// --- List items and block quotes (`docs/ui/markdown.md`). Both are
// **line-local** (classified from the line's own prefix), so once a full line
// is rendered it is final — streaming never needs to withhold them. `ui`
// styles the markers and hangs wrapped continuation lines under the text. ---

/// The marker of a list item: a `-`/`*`/`+` bullet, or an ordered `N.`/`N)`
/// number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListMarker {
    /// `-`, `*` or `+` — all render as the same bullet glyph, but the
    /// character is kept: CommonMark starts a new list when it changes.
    Bullet(char),
    /// `N.` or `N)` — the number and its `.`/`)` delimiter.
    Ordered(u64, char),
}

/// One parsed list item: its leading indentation (nesting), its marker, and
/// the text after the marker (leading space removed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListItem<'a> {
    /// Spaces before the marker — nesting depth, preserved when rendering.
    pub indent: usize,
    /// The bullet or ordered marker.
    pub marker: ListMarker,
    /// The item's content (the renderer parses it inline and hangs wraps).
    pub content: &'a str,
}

/// If `line` is a list item — any number of leading spaces, then a `-`/`*`/`+`
/// bullet or an `N.`/`N)` ordered marker **followed by a space** (or nothing)
/// — return its parts. A marker with no space (`-x`, `1.x`) is prose; a bare
/// `---` is a thematic break (its markers are not space-separated); a
/// **tab**-indented line is code, never a list. Callers check
/// [`thematic_break`] first, so `- - -` / `* * *` stay rules.
///
/// Indentation is deliberately unbounded: CommonMark's "four or more spaces is
/// indented code" rule is a *top-level* rule — inside a list, a four-space
/// indented marker is a **nested item**, and the line-local parser cannot see
/// the outer list. Models nest 2 or 4 spaces per level, so capping at 3 would
/// collapse every third level to column 0 (prose wrapping would eat the
/// indentation — a sub-bullet would render *outside* its own parent). The
/// scanner exempts only marker lines so genuine indented code still works
/// ([`parse_blocks`]/[`BlockScanner`]).
#[must_use]
pub fn list_item(line: &str) -> Option<ListItem<'_>> {
    let body = line.trim_start_matches(' ');
    let indent = line.len() - body.len();
    let (marker, after) = marker_and_rest(body)?;
    let content = list_content(after)?;
    Some(ListItem {
        indent,
        marker,
        content,
    })
}

/// Split a bullet or ordered marker off `body`, returning it with the text
/// right after the marker.
fn marker_and_rest(body: &str) -> Option<(ListMarker, &str)> {
    let first = body.chars().next()?;
    if matches!(first, '-' | '*' | '+') {
        return Some((ListMarker::Bullet(first), &body[1..]));
    }
    let digits = body.bytes().take_while(u8::is_ascii_digit).count();
    if !(1..=9).contains(&digits) {
        return None;
    }
    let after_digits = &body[digits..];
    let delimiter = after_digits.chars().next()?;
    if !matches!(delimiter, '.' | ')') {
        return None;
    }
    let number = body[..digits].parse().ok()?;
    Some((ListMarker::Ordered(number, delimiter), &after_digits[1..]))
}

/// The content after a list marker: `Some(text)` when what follows is empty or
/// starts with a space (a real marker), `None` otherwise (`-x` is prose). One
/// leading space is consumed, the rest are trimmed.
fn list_content(after_marker: &str) -> Option<&str> {
    if after_marker.is_empty() {
        return Some("");
    }
    let body = after_marker.strip_prefix(' ')?;
    Some(body.trim_start_matches(' '))
}

/// Is `line` an *incomplete* list marker — leading spaces, then a marker with
/// nothing after it yet: a bare run of 1–9 ASCII digits, the same run closed
/// by `.`/`)`, or a lone `-`/`*`/`+`. What streams in next decides what the
/// line is: a space makes it a list item — a container that styles the marker,
/// separates the item from its multi-line siblings, and indents its following
/// lines — while anything else leaves it prose (`1.5`, `+x`), so the streaming
/// committer withholds it, exactly like [`is_partial_heading`]. Indentation is
/// unbounded to match [`list_item`]: a `    5` can settle into a *nested*
/// `    5. …`.
#[must_use]
pub fn is_partial_list_marker(line: &str) -> bool {
    let body = line.trim_start_matches(' ');
    if matches!(body, "-" | "*" | "+") {
        return true;
    }
    let digits = body.bytes().take_while(u8::is_ascii_digit).count();
    if !(1..=9).contains(&digits) {
        return false;
    }
    let tail = &body[digits..];
    tail.is_empty() || tail == "." || tail == ")"
}

/// Expand tabs to four-column stops inside `line`'s **block prefix** (the
/// indentation, quote markers and list markers the container reads), the way
/// CommonMark and pulldown-cmark read it: `\t- child` under `- parent` nests
/// like `    - child` instead of remaining text that displays its `-`. A tab
/// after the prefix is content and stays as written (code expands its own).
/// Borrows the line when the prefix holds no tab.
#[must_use]
pub fn expand_prefix_tabs(line: &str) -> Cow<'_, str> {
    let prefix = block_prefix_len(line);
    if !line.as_bytes()[..prefix].contains(&b'\t') {
        return Cow::Borrowed(line);
    }
    let mut expanded = String::with_capacity(line.len() + 8);
    let mut column = 0;
    // The prefix is ASCII (spaces, tabs, `>`, markers), so one byte is one
    // column.
    for &byte in &line.as_bytes()[..prefix] {
        if byte == b'\t' {
            let pad = 4 - column % 4;
            expanded.extend(std::iter::repeat_n(' ', pad));
            column += pad;
        } else {
            expanded.push(char::from(byte));
            column += 1;
        }
    }
    expanded.push_str(&line[prefix..]);
    Cow::Owned(expanded)
}

/// Byte length of `line`'s block prefix: runs of spaces and tabs, `>` quote
/// markers, and list markers (`-`, `*`, `+`, `N.`, `N)`) followed by a space,
/// a tab or end of line.
fn block_prefix_len(line: &str) -> usize {
    let bytes = line.as_bytes();
    let mut at = 0;
    loop {
        while matches!(bytes.get(at), Some(b' ' | b'\t')) {
            at += 1;
        }
        let end = if bytes.get(at) == Some(&b'>') {
            at += 1;
            continue;
        } else if matches!(bytes.get(at), Some(b'-' | b'*' | b'+')) {
            at + 1
        } else if let Some(size) = ordered_marker_at(bytes, at) {
            at + size
        } else {
            return at;
        };
        if !matches!(bytes.get(end), None | Some(b' ' | b'\t')) {
            return at;
        }
        at = end;
    }
}

/// Byte length of an ordered list marker (`N.`/`N)`, 1–9 digits) at `at`,
/// including its delimiter.
fn ordered_marker_at(bytes: &[u8], at: usize) -> Option<usize> {
    let digits = bytes[at..]
        .iter()
        .take_while(|b| b.is_ascii_digit())
        .count();
    if !(1..=9).contains(&digits) {
        return None;
    }
    matches!(bytes.get(at + digits), Some(b'.' | b')')).then_some(digits + 1)
}

/// Does the still-growing trailing `line` have a **block prefix** whose next
/// character could still change it — an incomplete list marker, fence,
/// heading run or thematic run — at the top level *or behind the quote and
/// list markers the line already carries* (`> -`, `- 1`, `> > ##`)? The
/// renderer gives a line's container prefix structure (a quote, a lane
/// indented under it, a blank line separating blocks), so no row of that line
/// may enter scrollback before the prefix is decided. Deliberately
/// conservative: a complete thematic run (`---`) at the end still counts as
/// unsettled, because `--- x` would be prose — over-withholding only delays
/// one commit.
#[must_use]
pub fn has_unsettled_block_prefix(line: &str) -> bool {
    let expanded = expand_prefix_tabs(line);
    let mut rest: &str = &expanded;
    loop {
        let body = rest.trim_start_matches(' ');
        if is_partial_list_marker(body)
            || is_partial_fence(body)
            || is_partial_heading(body)
            || marker_run(body).is_some()
        {
            return true;
        }
        if let Some(inner) = body.strip_prefix('>') {
            rest = inner;
            continue;
        }
        match list_item(body) {
            // After a task box the line is paragraph text, whatever it says.
            Some(item) if !item.content.is_empty() && task_box(item.content).0.is_none() => {
                rest = item.content;
            }
            _ => return false,
        }
    }
}

/// Split a GFM task box off list-item content: `[ ]`, `[x]` or `[X]` followed
/// by whitespace — returning whether it is checked and the text after it. A
/// bare `[x]` with nothing after it is not a task box. What follows a task box
/// is the item's paragraph text, never another block marker.
#[must_use]
pub fn task_box(content: &str) -> (Option<bool>, &str) {
    let (done, after) = match content.get(..3) {
        Some("[ ]") => (false, &content[3..]),
        Some("[x]" | "[X]") => (true, &content[3..]),
        _ => return (None, content),
    };
    match after.strip_prefix([' ', '\t']) {
        Some(rest) => (Some(done), rest.trim_start_matches([' ', '\t'])),
        None => (None, content),
    }
}

/// If `line` is a block quote — after at most three leading spaces, a `>` —
/// return its inner text (one optional space after `>` removed). Nested `> >`
/// yields the inner `> …`, which the renderer shows as quoted text.
#[must_use]
pub fn block_quote(line: &str) -> Option<&str> {
    let body = shallow(line)?;
    let inner = body.strip_prefix('>')?;
    Some(inner.strip_prefix(' ').unwrap_or(inner))
}

#[cfg(test)]
mod tests;
