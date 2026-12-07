//! Link plumbing for terminal output: bare-URL scanning, a process-wide URL
//! interner, the per-cell link marker, and OSC 8 framing (background in
//! `docs/ui/links.md`).
//!
//! The problem this module solves: a long URL hard-breaks over several display
//! rows, and the terminal's own URL detector only sees one row's text, so a
//! click on a continuation fragment opened a partial target. The renderer
//! still holds the complete URL, and the paint path can carry one value per
//! cell. [`linked`] puts the URL into the interner and stores its numeric id in
//! `Style::underline_color` (this crate sets an underline colour nowhere else);
//! the cell emitter in `term` reads the id back through [`carrier_id`] and
//! [`link_url`], removes the marker, and wraps each fragment in
//! [`osc8_open`]/[`OSC8_CLOSE`]. Every fragment then points at the whole URL.
//!
//! All functions here are pure apart from the interner: a global append-only
//! table (mirroring the singleton grammar cache in `highlight`) that belongs to
//! render state, not application state, so re-rendering history yields the
//! same id for the same URL.

use std::collections::HashMap;
use std::ops::Range;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use ratatui::style::{Color, Style};

/// Both accepted schemes, longest first (the scan tries them in this order,
/// so `https://` is never mistaken for `http://` plus an `s`).
const SCHEMES: [&[u8]; 2] = [b"https://", b"http://"];

/// Byte spans of the bare `http://`/`https://` URLs on one prose line.
/// Detection is line-local by design: a streaming prefix must render the same
/// way before and after the next line arrives. A scheme only counts when the
/// byte before it is not alphanumeric (`xhttps://…` stays prose). The body
/// runs over printable non-space characters except `<>"` `` ` `` `|`, and an
/// embedded control byte (say a stray `ESC` from a model) stops it. At the
/// right edge, sentence punctuation (`.,;:!?'"`) and unpaired closing
/// brackets are handed back to the prose: `…/Foo_(bar)` keeps its `)`, whereas
/// a URL inside `(see …)` loses it.
#[must_use]
pub fn find_urls(text: &str) -> Vec<Range<usize>> {
    let mut hits = Vec::new();
    let mut cursor = 0;
    while let Some((scheme_at, body_at)) = scan_scheme(text, cursor) {
        let stop = cut_tail(text, scheme_at, body_end(text, body_at, None));
        // `https://` followed by nothing is a mention of a scheme, not a link.
        if stop > body_at {
            hits.push(scheme_at..stop);
            cursor = stop;
        } else {
            cursor = body_at;
        }
    }
    hits
}

/// Byte spans of **path-looking** tokens on one prose line (see
/// `docs/ui/rich-links.md`): space-separated words rooted at `/`, `./`, `../`
/// or `~/`, or containing a `/` whose final segment has a dot
/// (`src/app/tools.rs`). A numeric `:line[:col]` tail is excluded so it stays
/// plain prose. Anything containing `://` is a URL and loses; glob characters
/// (`*?[]{}`) and backslashes are rejected; tokens that overlap a [`find_urls`]
/// span are dropped. The caller maps the span through its `PathDisplay`; the
/// check here is purely lexical and never stats the filesystem, so paths that
/// do not exist still link (the opener reports the failure).
#[must_use]
pub fn find_paths(text: &str) -> Vec<Range<usize>> {
    let urls = find_urls(text);
    let mut hits = Vec::new();
    let mut token_start = 0;
    for (idx, ch) in text.char_indices() {
        let separator = ch.is_whitespace() || ch.is_control() || is_prose_boundary(ch);
        if !separator {
            continue;
        }
        // In `(39, 12)` or `(第 39 行)` the space sits inside a line reference,
        // so the token must stay whole for `cut_tail` to drop the group.
        if ch.is_whitespace() && token_start < idx && in_line_group(&text[token_start..idx]) {
            continue;
        }
        if token_start < idx {
            path_token(text, token_start, idx, &urls, &mut hits);
        }
        token_start = idx + ch.len_utf8();
    }
    if token_start < text.len() {
        path_token(text, token_start, text.len(), &urls, &mut hits);
    }
    hits
}

/// Inspect one whitespace-delimited candidate: peel prose punctuation off both
/// ends, remove a line/column suffix, and record it when it reads as a path.
fn path_token(
    text: &str,
    start: usize,
    end: usize,
    urls: &[Range<usize>],
    hits: &mut Vec<Range<usize>>,
) {
    let start = skip_opening_marks(text, start, end);
    let mut end = cut_tail(text, start, end);
    end = start + strip_line_suffix(&text[start..end]).len();
    if end <= start {
        return;
    }
    let token = &text[start..end];
    if banned_token(token) || !path_like(token) || !token.chars().any(char::is_alphanumeric) {
        return;
    }
    if urls.iter().any(|url| url.start < end && url.end > start) {
        return;
    }
    hits.push(start..end);
}

/// Advance past opening brackets and quotes that belong to the surrounding
/// sentence rather than to the path.
fn skip_opening_marks(text: &str, mut start: usize, end: usize) -> usize {
    while let Some(ch) = text[start..end].chars().next() {
        let mark = matches!(ch, '(' | '[' | '{' | '\'' | '"' | '`' | '<')
            || matches!(ch, '（' | '【' | '「' | '『' | '《' | '〈' | '“' | '‘')
            || is_prose_boundary(ch);
        if !mark {
            break;
        }
        start += ch.len_utf8();
    }
    start
}

/// Shapes that are never a linkable path: a URL in disguise, a flag, an
/// assignment, or a glob.
fn banned_token(token: &str) -> bool {
    token.contains("://")
        || token.starts_with('-')
        || token.contains('=')
        || token
            .chars()
            .any(|c| matches!(c, '*' | '?' | '[' | ']' | '{' | '}' | '\\'))
}

/// Whether `token` starts like a rooted path (`/`, `./`, `../`, `~/`).
fn rooted(token: &str) -> bool {
    token.starts_with('/')
        || token.starts_with("./")
        || token.starts_with("../")
        || token.starts_with("~/")
}

/// Whether `token` should be treated as a file path: either rooted, or a
/// slash-bearing word whose last segment carries an extension dot.
///
/// One rooted shape is **not** a path: a lone `/word` with no further slash and
/// no dot — `/diff`, `/theme`, `/compact`. Those are this app's slash commands,
/// and underlining them as `file:///diff` was a wrong link a click could not
/// open (reported). `./x`, `../x` and `~/x` stay paths: nobody writes a command
/// that way. A bare directory like `/tmp` therefore stays plain too — rare in
/// replies, and a missed link costs a keystroke where a wrong one costs trust.
fn path_like(token: &str) -> bool {
    let last = token.rsplit('/').next().unwrap_or(token);
    if rooted(token) {
        if let Some(rest) = token.strip_prefix('/') {
            return rest.contains('/') || rest.contains('.');
        }
        return true;
    }
    token.contains('/') && last.contains('.')
}

/// `path[:line[:col]]` → `path`. At most two trailing `:digits` groups count
/// as a position; everything else (a clock time, `scheme:` in a URL, a Windows
/// drive letter) comes back untouched.
#[must_use]
pub fn strip_line_suffix(token: &str) -> &str {
    let mut rest = token;
    let mut changed = false;
    for _ in 0..2 {
        let Some((head, tail)) = rest.rsplit_once(':') else {
            break;
        };
        let numeric =
            !head.is_empty() && !tail.is_empty() && tail.chars().all(|c| c.is_ascii_digit());
        if !numeric {
            break;
        }
        rest = head;
        changed = true;
    }
    if changed { rest } else { token }
}

/// Could a path still be **growing** at the end of `text`? Companion of
/// [`has_forming_url`] for the stream committer: the last whitespace-delimited
/// token of a streaming line may still gain characters (`src/ap` →
/// `src/app.rs`), so its line cannot be committed yet. Trailing punctuation
/// that `cut_tail` would return to the prose (`,`, `;`, `:`, `!`, `?` or a
/// closer) seals the token: later text cannot change the link, so the line is
/// settled.
#[must_use]
pub fn has_forming_path(text: &str) -> bool {
    let tail = text.split(char::is_whitespace).next_back().unwrap_or("");
    if tail.is_empty() {
        return false;
    }
    let opened = tail.trim_start_matches(['(', '[', '{', '\'', '"', '`', '<']);
    let token = strip_line_suffix(opened);
    if banned_token(token) {
        return false;
    }
    let last = token.rsplit('/').next().unwrap_or(token);
    // Any slash-bearing tail is still growing an extension, so it is not just
    // tails that already contain a dot. That keeps `and/or` pending until the
    // next word — a deliberately conservative answer one token away from
    // settled.
    let pending = rooted(token) || (token.contains('/') && !last.is_empty());
    pending && !text.ends_with([',', ';', ':', '!', '?', ')', ']', '}', '\'', '"'])
}

/// Whether the whole of `text` is exactly one `http(s)://` URL: the scheme
/// starts at byte 0, a body follows, and every character is a legal URL
/// character (the [`find_urls`] body rule — so no whitespace, control or
/// `<>"` `` ` `` `|`). Such text is linked as-is. [`find_urls`] must trim a
/// final `.`, `!` or unpaired `)` because in prose the sentence owns that
/// character, but here there is no sentence to give it back to. The `/mcp`
/// sign-in page displays precisely this: its authorize URL as a bare text
/// block, where a trimmed target would open something different from what `c`
/// copies and what the browser received (`docs/ui/links.md`).
#[must_use]
pub fn is_whole_url(text: &str) -> bool {
    match scan_scheme(text, 0) {
        Some((at, body)) => at == 0 && body < text.len() && text.chars().all(is_url_char),
        None => false,
    }
}

/// Code-aware sibling of [`find_urls`]. When a URL opens a literal (or is the
/// entire code span) or follows a quote, its final punctuation is kept: a
/// closing matching quote ends it before surrounding code such as `').json()`
/// or a neighbouring string literal. URLs embedded unquoted in code still get
/// the cautious prose-tail treatment.
///
/// Detection stays lexical; string escapes and interpolations are not
/// evaluated into link targets that the source never spelled out.
pub fn find_code_urls(text: &str) -> Vec<Range<usize>> {
    let mut hits = Vec::new();
    let mut cursor = 0;
    while let Some((scheme_at, body_at)) = scan_scheme(text, cursor) {
        let quote = text[..scheme_at]
            .chars()
            .next_back()
            .filter(|c| matches!(c, '\'' | '"' | '`'));
        let mut stop = body_end(text, body_at, quote);
        // Only the prefix decides: code appended later after a space must not
        // reach back and trim a link already written to scrollback.
        let opens_literal = text[..scheme_at].trim().is_empty();
        if quote.is_none() && !opens_literal {
            stop = cut_tail(text, scheme_at, stop);
        }
        if stop > body_at {
            hits.push(scheme_at..stop);
            cursor = stop;
        } else {
            cursor = body_at;
        }
    }
    hits
}

/// End of the printable URL body, optionally stopping at an opening code
/// quote.
fn body_end(text: &str, body: usize, quote: Option<char>) -> usize {
    let mut end = body;
    for (offset, ch) in text[body..].char_indices() {
        if !is_url_char(ch) || quote == Some(ch) {
            break;
        }
        end = body + offset + ch.len_utf8();
    }
    end
}

/// Could a URL still be **forming** at the end of `text`? The stream
/// committer asks this to decide whether the trailing line must be withheld:
/// more input could restyle characters already on screen (the same situation
/// as `markdown::has_open_inline`, but for autolinks — `docs/ui/links.md`).
/// Two tails count as unsettled:
///
/// - the body run after a recognized scheme reaches the line end, because
///   another URL character would extend the link (`http://e` → `http://ex`),
///   latch trimmed punctuation back on (`http://e.` → `http://e.com`), or
///   promote a bare scheme at its first body char. A URL already stopped by
///   whitespace, `<>"` `` ` `` `|` or a control is sealed;
/// - the text ends with a proper prefix of a scheme (`…see ht`), provided it
///   sits at a boundary [`find_urls`] would accept. Fragments in the middle of
///   a word (`blah`) are settled, matching the detector's `xhttps://` rule.
#[must_use]
pub fn has_forming_url(text: &str) -> bool {
    // Only the final scheme's body can touch the line end: an earlier one is
    // either sealed by a stopper or merged into an unbroken URL-character run,
    // where both candidates share the same tail verdict. A single scan plus a
    // single tail check keeps this O(line) instead of O(line × URLs), which
    // matters since the committer calls it for every chunk of a URL-heavy line.
    let mut last_body = None;
    let mut cursor = 0;
    while let Some((_, body_at)) = scan_scheme(text, cursor) {
        last_body = Some(body_at);
        cursor = body_at;
    }
    // `all` on an empty tail is true, which is exactly the bare-scheme case.
    if let Some(body_at) = last_body
        && text[body_at..].chars().all(is_url_char)
    {
        return true;
    }
    scheme_prefix_at_end(text)
}

/// Does `text` end with a proper, not-yet-complete prefix of `http://` or
/// `https://`, opening at a boundary [`scan_scheme`] accepts? That is the
/// tail [`has_forming_url`] still has to account for. Works on bytes, since a
/// scheme is ASCII.
fn scheme_prefix_at_end(text: &str) -> bool {
    let bytes = text.as_bytes();
    for scheme in SCHEMES {
        for take in 1..scheme.len() {
            if take > bytes.len() {
                break;
            }
            let at = bytes.len() - take;
            let same = bytes[at..].eq_ignore_ascii_case(&scheme[..take]);
            let boundary = at == 0 || !bytes[at - 1].is_ascii_alphanumeric();
            if same && boundary {
                return true;
            }
        }
    }
    false
}

/// The first `http(s)://` at or after byte `from` whose preceding byte is not
/// alphanumeric, returned as `(scheme_offset, body_offset)`. Scanning is
/// byte-wise because the scheme itself is ASCII, so any match offset falls on
/// a character boundary and no slice can split a multi-byte character.
fn scan_scheme(text: &str, from: usize) -> Option<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut at = from;
    while at < bytes.len() {
        if let Some(len) = scheme_len_at(&bytes[at..]) {
            // Checking one ASCII byte suffices for the boundary: continuation
            // bytes of a multi-byte char are never ASCII alphanumeric.
            if at == 0 || !bytes[at - 1].is_ascii_alphanumeric() {
                return Some((at, at + len));
            }
            at += len;
        } else {
            at += 1;
        }
    }
    None
}

/// Length of a scheme opening exactly at the start of `rest`, case-insensitive.
fn scheme_len_at(rest: &[u8]) -> Option<usize> {
    SCHEMES
        .iter()
        .find(|scheme| {
            rest.len() >= scheme.len() && rest[..scheme.len()].eq_ignore_ascii_case(scheme)
        })
        .map(|scheme| scheme.len())
}

/// May `c` occur inside a URL? Printable, non-space, and not one of the
/// delimiter characters prose uses around URLs (`<url>`, `"url"`, `` `url` ``,
/// a table's `|`). Control characters are refused so an escape byte can never
/// reach a link target.
fn is_url_char(c: char) -> bool {
    // A body may hold non-ASCII letters (an IRI path, `https://x.com/日本語`),
    // but never CJK punctuation: that is prose, and a URL pressed against a
    // Chinese sentence without a space (`https://a.b/x。然后继续`) used to
    // swallow the sentence into its target (reported — the link then opened
    // something no one wrote).
    !c.is_whitespace()
        && !c.is_control()
        && !matches!(c, '<' | '>' | '"' | '`' | '|')
        && !is_cjk_punct(c)
}

/// CJK sentence punctuation: the characters that end a link in Chinese prose.
fn is_cjk_punct(c: char) -> bool {
    matches!(
        c,
        '。' | '，'
            | '、'
            | '；'
            | '：'
            | '！'
            | '？'
            | '）'
            | '】'
            | '」'
            | '』'
            | '》'
            | '〉'
            | '”'
            | '’'
    )
}

/// Move the candidate's right edge left over closing punctuation and unpaired
/// closers (the rule documented on [`find_urls`]).
fn cut_tail(text: &str, start: usize, mut end: usize) -> usize {
    loop {
        let Some(last) = text[start..end].chars().next_back() else {
            return end;
        };
        let slice = &text[start..end];
        // A whole `(第39行)` / `(39, 12)` group goes in one step; the
        // single-character rule below would leave the digits behind.
        if trailing_line_group(slice) {
            end = start + slice.rfind('(').unwrap_or(0);
            continue;
        }
        if !closer_is_prose(slice, last) {
            return end;
        }
        end -= last.len_utf8();
    }
}

/// Is `last`, sitting at the end of `slice`, a character the surrounding prose
/// owns rather than the URL?
fn closer_is_prose(slice: &str, last: char) -> bool {
    match last {
        ')' => unbalanced(slice, '(', ')') || trailing_line_group(slice),
        ']' => unbalanced(slice, '[', ']'),
        '}' => unbalanced(slice, '{', '}'),
        '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '"' | '`' | '…' => true,
        '）' | '】' | '」' | '』' | '》' | '〉' | '”' | '’' | '。' | '，' | '、' | '；' | '：'
        | '！' | '？' => true,
        _ => false,
    }
}

/// Does `s` close `close` more often than it opens `open`? Then its final
/// closer belongs to the enclosing prose, not to the URL.
fn unbalanced(s: &str, open: char, close: char) -> bool {
    let depth = s.chars().fold(0i32, |depth, c| {
        if c == open {
            depth + 1
        } else if c == close {
            depth - 1
        } else {
            depth
        }
    });
    depth < 0
}

/// Does `inner` (the text inside a parenthetical) consist only of digits,
/// spaces, separators and the CJK line markers `第/行/列/页` — i.e. does it
/// read as a source position?
fn line_reference(inner: &str) -> bool {
    inner.chars().all(|c| {
        c.is_ascii_digit()
            || c.is_whitespace()
            || matches!(c, ',' | ':' | '-' | '#' | 'L' | 'l')
            || matches!(c, '第' | '行' | '列' | '页')
    })
}

/// Are we still inside a line-reference group that started at the last `(` of
/// `segment`? A prose aside like `(see the note)` contains letters and spaces
/// but also fails the marker test, so it is not swallowed.
fn in_line_group(segment: &str) -> bool {
    segment
        .rfind('(')
        .is_some_and(|open| line_reference(&segment[open + 1..]))
}

/// Does `s` end with a balanced parenthetical that is a **source position**
/// (`math.rs(第39行)`, `math.rs(39, 12)`, `math.rs(39)`)? Such a group holds
/// only digits, spaces and markers; a real file name's own `(...)`
/// (``foo(1).txt``) contains `.` or `/` and survives untouched.
fn trailing_line_group(s: &str) -> bool {
    let Some(open) = s.rfind('(') else {
        return false;
    };
    if !s.ends_with(')') {
        return false;
    }
    let inner = &s[open + 1..s.len() - 1];
    !inner.is_empty() && line_reference(inner)
}

/// Full-width/CJK punctuation that starts or ends a sentence around a path but
/// is never part of it: `，。、；：！？…（）【】「」『』《》〈〉“”‘’`, plus `·` and
/// `～`. Splitting on these matters because replies write `见 src/main.rs，然后`
/// without a space; before the split the whole clause became a `file://` target
/// and the OS opener said the file did not exist.
fn is_prose_boundary(c: char) -> bool {
    matches!(
        c,
        '，' | '。'
            | '、'
            | '；'
            | '：'
            | '！'
            | '？'
            | '…'
            | '·'
            | '～'
            | '（'
            | '）'
            | '【'
            | '】'
            | '「'
            | '」'
            | '『'
            | '』'
            | '《'
            | '》'
            | '〈'
            | '〉'
            | '“'
            | '”'
            | '‘'
            | '’'
    )
}

// --- URL interner and the per-cell marker ---

/// Ids use 24 bits (they travel inside an RGB triple) and start at 1; id `0`
/// (plain black) means "no link", so a genuine `Rgb(0, 0, 0)` underline can
/// never be read as one.
///
/// The **highest bit is owned elsewhere**: the same channel carries the
/// per-cell marker for inline images (`images::geometry::IMAGE_CARRIER_FLAG`),
/// which is why the space is split and a picture can never decode as a URL.
/// Ids stop at `0x7F_FFFF`: eight million distinct URLs per session, far more
/// than any conversation will see.
const LINK_ID_MAX: u32 = 0x7F_FFFF;

/// The process-global URL table, append-only and used as a render cache rather
/// than application state. `targets` and `by_url` grow together:
/// `targets[id - 1]` is the URL behind `id`.
struct Interner {
    by_url: HashMap<Arc<str>, u32>,
    targets: Vec<Arc<str>>,
}

fn interner() -> &'static Mutex<Interner> {
    static INTERNER: OnceLock<Mutex<Interner>> = OnceLock::new();
    INTERNER.get_or_init(|| {
        Mutex::new(Interner {
            by_url: HashMap::new(),
            targets: Vec::new(),
        })
    })
}

/// Ceiling on the number of distinct URLs retained in the global table, so a
/// long session with noisy output cannot grow memory without limit.
const INTERNER_MAX_ENTRIES: usize = 16_384;

/// Register `url` and return its stable id: one URL, one id, for the lifetime
/// of the process. `None` once [`LINK_ID_MAX`] or [`INTERNER_MAX_ENTRIES`]
/// distinct URLs exist; the text then simply goes unmarked — wrapping is
/// unaffected and the terminal's own URL detection still works.
fn intern(url: &str) -> Option<u32> {
    let mut table = interner().lock().ok()?;
    if let Some(&known) = table.by_url.get(url) {
        return Some(known);
    }
    if table.targets.len() >= INTERNER_MAX_ENTRIES {
        return None;
    }
    let id = u32::try_from(table.targets.len()).ok()?.checked_add(1)?;
    if id > LINK_ID_MAX {
        return None;
    }
    let stored: Arc<str> = Arc::from(url);
    table.targets.push(Arc::clone(&stored));
    table.by_url.insert(stored, id);
    Some(id)
}

/// Look up the URL behind an interned id — the reverse of [`carrier_id`].
/// `None` for an id this process never handed out; the paint boundary then
/// removes the marker without emitting a link.
#[must_use]
pub fn link_url(id: u32) -> Option<Arc<str>> {
    if id == 0 {
        return None;
    }
    let table = interner().lock().ok()?;
    table.targets.get(id as usize - 1).cloned()
}

/// Attach `url` to `style` as its link target: the URL is interned and the id
/// is written into the underline colour, the one per-cell channel that
/// survives `Span` → `Cell` → every paint path. The paint boundary removes it
/// before the terminal sees it, so it never shows up as a colour. The style
/// comes back unchanged when the interner is full.
#[must_use]
pub fn linked(style: Style, url: &str) -> Style {
    match intern(url) {
        Some(id) => style.underline_color(Color::Rgb((id >> 16) as u8, (id >> 8) as u8, id as u8)),
        None => style,
    }
}

/// Read a cell's underline colour back as the link id it carries — the exact
/// inverse of [`linked`]. Only a non-zero RGB triple **under the image flag**
/// decodes; other colour variants (and `Rgb(0, 0, 0)`, the reserved id) are
/// ordinary colours, and anything with `IMAGE_CARRIER_FLAG` set is an image
/// block's marker (`docs/ui/images.md`).
#[must_use]
pub fn carrier_id(underline_color: Color) -> Option<u32> {
    let Color::Rgb(r, g, b) = underline_color else {
        return None;
    };
    let id = (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b);
    (id != 0 && id <= LINK_ID_MAX).then_some(id)
}

/// The link target carried by a marked `style` — a convenience for tests and
/// inspection that chains [`carrier_id`] and [`link_url`] over
/// `style.underline_color`.
#[must_use]
pub fn style_link(style: &Style) -> Option<Arc<str>> {
    style
        .underline_color
        .and_then(carrier_id)
        .and_then(link_url)
}

// --- OSC 8 framing ---

/// Bytes that end an open hyperlink: `ESC ] 8 ; ; ST`.
pub const OSC8_CLOSE: &str = "\x1b]8;;\x1b\\";

/// Open a hyperlink to `url`: `ESC ] 8 ; id=az{id} ; {url} ST`. The `id=`
/// parameter ties the fragments of a wrapped link together so terminals that
/// support grouping highlight them as one, and the interner makes the value
/// stable per URL. Every byte a terminal might misread — controls, space, DEL,
/// non-ASCII — is percent-encoded (the kitty rule), so a hostile "URL" cannot
/// inject an escape; `%` is passed through, so an already-encoded URL is not
/// encoded twice.
#[must_use]
pub fn osc8_open(id: u32, url: &str) -> String {
    let mut frame = String::with_capacity(url.len() + 24);
    frame.push_str("\x1b]8;id=az");
    frame.push_str(&id.to_string());
    frame.push(';');
    for byte in url.bytes() {
        if (0x21..=0x7e).contains(&byte) {
            frame.push(char::from(byte));
        } else {
            push_hex_byte(&mut frame, byte);
        }
    }
    frame.push_str("\x1b\\");
    frame
}

/// Append `byte` as an uppercase `%XX` escape.
fn push_hex_byte(out: &mut String, byte: u8) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    out.push('%');
    out.push(char::from(HEX[usize::from(byte >> 4)]));
    out.push(char::from(HEX[usize::from(byte & 0x0f)]));
}

// --- `file://` targets ---

/// The `file://` URI for `path` — what a `● Read/Write/Edit({path})` header's
/// path points at (`docs/ui/links.md`, *The file tool header*), so clicking
/// opens the file as displayed. A relative `path` first resolves against `cwd`
/// (the session's, from `app::PathDisplay`); `None` if it cannot be placed —
/// a relative path with no absolute `cwd`, or an empty path. Normalization is
/// lexical, the same way `header_path` reads a path: `.` disappears, `..`
/// collapses and saturates at the root, symlinks are never resolved. Encoding
/// follows `Path.as_uri()`: `/` and the unreserved `A-Za-z0-9-._~` stay, every
/// other byte (space, `#`, `?`, `%`, each UTF-8 byte of a non-ASCII name) is
/// `%XX`, so the terminal decodes the exact name and nothing inside it can
/// read as a fragment or query. [`osc8_open`] lets `%` through, so the two
/// encodings compose.
#[must_use]
pub fn file_url(path: &str, cwd: Option<&Path>) -> Option<String> {
    if path.is_empty() || path == "~" || path.starts_with("~/") {
        return None;
    }
    let resolved = resolve_path(Path::new(path), cwd)?;
    let (drive, segments) = split_components(&resolved);
    let mut url = String::from("file://");
    if !drive.is_empty() {
        // A Windows drive keeps its own spelling: `file:///C:/…`.
        url.push('/');
        url.push_str(&drive);
    }
    if segments.is_empty() {
        url.push('/');
    }
    for segment in &segments {
        url.push('/');
        push_percent_encoded(&mut url, segment);
    }
    Some(url)
}

/// Anchor `given` against an absolute `cwd` when it is relative.
fn resolve_path(given: &Path, cwd: Option<&Path>) -> Option<PathBuf> {
    if given.is_absolute() {
        return Some(given.to_path_buf());
    }
    let base = cwd.filter(|cwd| cwd.is_absolute())?;
    Some(base.join(given))
}

/// Flatten `path` into an optional Windows drive prefix and a list of ordinary
/// segments, dropping `.` and collapsing `..` (a climb past the root is a
/// no-op).
fn split_components(path: &Path) -> (String, Vec<String>) {
    let mut drive = String::new();
    let mut segments = Vec::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => drive = prefix.as_os_str().to_string_lossy().into_owned(),
            Component::ParentDir => {
                segments.pop();
            }
            Component::Normal(segment) => segments.push(segment.to_string_lossy().into_owned()),
            Component::RootDir | Component::CurDir => {}
        }
    }
    (drive, segments)
}

/// Append `segment` percent-encoded for a `file://` path: unreserved bytes
/// (`A-Za-z0-9-._~`) verbatim, every other UTF-8 byte as uppercase `%XX` —
/// the per-byte form every decoder understands.
fn push_percent_encoded(out: &mut String, segment: &str) {
    for &byte in segment.as_bytes() {
        let plain = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~');
        if plain {
            out.push(char::from(byte));
        } else {
            push_hex_byte(out, byte);
        }
    }
}

// --- Environment gate ---

/// Environment switch: set it to a falsy value to turn OSC 8 emission off for
/// a terminal that mishandles it (the carrier is still stripped, since it must
/// never paint as a colour). On by default.
pub const HYPERLINKS_ENV: &str = "ZEROTH_HYPERLINKS";

/// Should hyperlink emission be **disabled** for [`HYPERLINKS_ENV`]'s value?
/// The usual falsy spellings (`0`/`false`/`no`/`off`, any case, surrounding
/// whitespace ignored) disable it; every other value — unset included — leaves
/// it on. Pure, so it is unit-tested here while reading the variable stays at
/// the boundary (`term`'s init).
#[must_use]
pub fn hyperlinks_disabled(value: Option<&str>) -> bool {
    let Some(raw) = value else {
        return false;
    };
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "0" | "false" | "no" | "off"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url_slices(text: &str) -> Vec<&str> {
        find_urls(text)
            .into_iter()
            .map(|span| &text[span])
            .collect()
    }

    fn path_slices(text: &str) -> Vec<&str> {
        find_paths(text)
            .into_iter()
            .map(|span| &text[span])
            .collect()
    }

    #[test]
    fn cjk_sentence_punctuation_ends_the_path() {
        // Replies glue the next clause to a path without a space; letting the
        // clause into the target made the opener report a missing file.
        assert_eq!(path_slices("见 src/main.rs，然后运行"), ["src/main.rs"]);
        assert_eq!(path_slices("路径：src/main.rs。"), ["src/main.rs"]);
        assert_eq!(
            path_slices("运行 scripts/preflight.sh、然后看结果"),
            ["scripts/preflight.sh"]
        );
        assert_eq!(
            path_slices("打开 docs/ui/ui-map.md「组件表」"),
            ["docs/ui/ui-map.md"]
        );
        assert_eq!(path_slices("看 `src/main.rs` 即可"), ["src/main.rs"]);
        assert_eq!(path_slices("见 src/main.rs（第 39 行）"), ["src/main.rs"]);
        assert_eq!(
            path_slices("改 crates/zeroth-ui/src/ui/math.rs(第39行)"),
            ["crates/zeroth-ui/src/ui/math.rs"]
        );
        assert_eq!(path_slices("复现：src/main.rs(39, 12)。"), ["src/main.rs"]);
    }

    #[test]
    fn windows_drive_colon_survives_but_the_fullwidth_colon_does_not() {
        assert_eq!(
            path_slices("C:/Users/x/a.txt 和 C:/b"),
            ["C:/Users/x/a.txt"]
        );
        assert_eq!(path_slices("见 C:/Users/x/a.txt。"), ["C:/Users/x/a.txt"]);
    }

    #[test]
    fn prose_parentheticals_survive_the_line_group_rule() {
        assert_eq!(
            path_slices("see src/main.rs (see the note)"),
            ["src/main.rs"],
            "not a line reference, so the path ends before the group"
        );
        assert_eq!(
            path_slices("see src/main.rs(see the note)"),
            ["src/main.rs(see"],
            "cut only when the group actually looks like a line reference"
        );
    }

    #[test]
    fn text_holding_exactly_one_url_is_linked_whole() {
        // `find_urls` returns a final `.`/`!`/`)` to the sentence; text that
        // *is* the URL has no sentence, so its last character stays.
        for text in [
            "https://as.test/authorize?client_id=c1&state=xyz",
            "https://as.test/authorize?resource=https%3A%2F%2Fmcp.test.",
            "https://as.test/o(auth)/authorize?client_id=c1)",
            "https://as.test/authorize?state=s!",
            "http://127.0.0.1:8080/authorize?x=1",
            "HTTPS://AS.TEST/A",
        ] {
            assert!(is_whole_url(text), "{text:?}");
        }
    }

    #[test]
    fn text_with_anything_besides_one_url_is_not_whole() {
        let rejected = [
            "https://as.test/a and more",
            " https://as.test/a",
            "https://as.test/a\nnext",
            "",
            "https://as.test/<a>",
            "https://",
            "see https://as.test/a",
            "https://as.test/a\u{1b}]8;;x",
            "xhttps://as.test/a",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "ftp://as.test/a",
        ];
        for text in rejected {
            assert!(!is_whole_url(text), "{text:?}");
        }
    }

    #[test]
    fn code_urls_keep_literal_punctuation_and_prose_rules_still_apply() {
        let quoted = [
            ("'https://e.test/x!').json()", vec!["https://e.test/x!"]),
            ("\"https://e.test/x?\"", vec!["https://e.test/x?"]),
            ("`https://e.test/x;`", vec!["https://e.test/x;"]),
            ("  https://e.test/x!  ", vec!["https://e.test/x!"]),
            (
                "['https://one.test/a','https://two.test/b']",
                vec!["https://one.test/a", "https://two.test/b"],
            ),
            ("https://e.test/x'", vec!["https://e.test/x'"]),
            ("'https://e.test/x\nnext'", vec!["https://e.test/x"]),
            ("'https://e.test/x\x1b]8;;bad'", vec!["https://e.test/x"]),
            ("'https://'", vec![]),
            ("'nothhttps://e.test/x'", vec![]),
        ];
        for (text, expected) in quoted {
            let got: Vec<_> = find_code_urls(text)
                .into_iter()
                .map(|span| &text[span])
                .collect();
            assert_eq!(got, expected, "{text:?}");
        }
        assert_eq!(
            url_slices("https://e.test/x!"),
            ["https://e.test/x"],
            "prose still hands the bang back"
        );
    }

    #[test]
    fn a_growing_url_tail_is_unsettled() {
        // From the first scheme byte onward, every prefix could still be
        // extended into a different link.
        let unsettled = [
            "h",
            "http",
            "http:",
            "https:/",
            "HTTPS:/",
            "http://e.",
            "see http://example.com/path",
            "(http://e",
            "x http",
            "ht",
            "http://",
            "http://e",
            "htt",
            "http:/",
        ];
        for tail in unsettled {
            assert!(has_forming_url(tail), "{tail:?} could still grow a URL");
        }
    }

    #[test]
    fn a_sealed_or_impossible_url_tail_is_settled() {
        let settled = [
            "plain words",
            "",
            "see http://example.com/x done",
            "http://e |",
            "blah",
            "words myhttp",
        ];
        for tail in settled {
            assert!(!has_forming_url(tail), "{tail:?} is settled");
        }
    }

    #[test]
    fn bare_url_is_found_inside_a_sentence() {
        assert_eq!(
            url_slices("the credit lives at https://github.com/devuser for real"),
            ["https://github.com/devuser"]
        );
        assert_eq!(
            url_slices("see http://example.com now"),
            ["http://example.com"]
        );
    }

    #[test]
    fn scheme_needs_a_boundary_but_ignores_case() {
        assert_eq!(url_slices("go HTTPS://X.COM/y"), ["HTTPS://X.COM/y"]);
        assert!(url_slices("nothttps://x.com").is_empty());
        assert_eq!(url_slices("(https://x.com/y)"), ["https://x.com/y"]);
        assert_eq!(url_slices("→https://x.com/y"), ["https://x.com/y"]);
    }

    #[test]
    fn a_scheme_by_itself_is_not_a_link() {
        assert!(url_slices("the https:// prefix alone").is_empty());
        assert!(url_slices("https://").is_empty());
    }

    #[test]
    fn chinese_prose_pressed_against_a_url_stays_out_of_the_link() {
        // 报告：中文句子紧贴地址时（没有空格），整句被吞进链接目标，点开是
        // 一个没人写过的地址。
        assert_eq!(
            url_slices("见 https://zeroth.yxxbc.bid。然后继续。"),
            ["https://zeroth.yxxbc.bid"]
        );
        assert_eq!(
            url_slices("见 https://zeroth.yxxbc.bid，再往下"),
            ["https://zeroth.yxxbc.bid"]
        );
        assert_eq!(url_slices("（见 https://x.com/y）"), ["https://x.com/y"]);
        // IRI 路径里的字母仍是地址的一部分。
        assert_eq!(url_slices("https://x.com/日本語"), ["https://x.com/日本語"]);
    }

    #[test]
    fn a_slash_command_is_not_a_path_but_a_file_is() {
        // 报告：`/diff`、`/theme` 被当成文件链接，点开是 `file:///diff`。
        assert!(path_slices("用 /diff 查看改动").is_empty());
        assert!(path_slices("再 /theme 换一下").is_empty());
        // 真正的路径照旧：多段、带扩展名、`~/` 与 `./` 开头。
        assert_eq!(path_slices("见 /usr/bin/env"), ["/usr/bin/env"]);
        assert_eq!(path_slices("见 /etc/hosts。"), ["/etc/hosts"]);
        assert_eq!(path_slices("见 ~/bin"), ["~/bin"]);
        assert_eq!(path_slices("见 ./script"), ["./script"]);
        assert_eq!(path_slices("见 /tmp"), Vec::<&str>::new());
    }

    #[test]
    fn sentence_punctuation_after_a_url_remains_prose() {
        assert_eq!(
            url_slices("at https://github.com/devuser. That is"),
            ["https://github.com/devuser"]
        );
        assert_eq!(url_slices("see https://x.com/y, then"), ["https://x.com/y"]);
        assert_eq!(url_slices("really https://x.com/y?!"), ["https://x.com/y"]);
        assert_eq!(url_slices("'https://x.com/y'"), ["https://x.com/y"]);
        assert_eq!(
            url_slices("ends with colon https://x.com/y:"),
            ["https://x.com/y"]
        );
    }

    #[test]
    fn balanced_parentheses_stay_in_the_url() {
        assert_eq!(
            url_slices("read https://en.wikipedia.org/wiki/Foo_(bar) today"),
            ["https://en.wikipedia.org/wiki/Foo_(bar)"]
        );
        assert_eq!(url_slices("(see https://x.com/y)"), ["https://x.com/y"]);
        assert_eq!(url_slices("[https://x.com/y]"), ["https://x.com/y"]);
    }

    #[test]
    fn delimiters_and_controls_end_the_body() {
        assert_eq!(url_slices("<https://x.com/y> ok"), ["https://x.com/y"]);
        assert_eq!(url_slices("\"https://x.com/y\" ok"), ["https://x.com/y"]);
        assert_eq!(url_slices("a|https://x.com/y|b"), ["https://x.com/y"]);
        assert_eq!(
            url_slices("https://x.com/y\u{1b}]8;;evil"),
            ["https://x.com/y"],
            "an escape byte never enters a target"
        );
    }

    #[test]
    fn every_url_is_found_with_exact_byte_ranges() {
        let text = "a https://one.example/x then http://two.example/y.";
        let spans = find_urls(text);
        let found: Vec<&str> = spans.iter().map(|span| &text[span.clone()]).collect();
        assert_eq!(found, ["https://one.example/x", "http://two.example/y"]);
        let unicode = "→ https://x.com/日本語 ←";
        assert_eq!(url_slices(unicode), ["https://x.com/日本語"]);
    }

    #[test]
    fn multibyte_text_is_never_sliced_mid_character() {
        // The scheme window has to be tested byte-wise; slicing `text[i..i+8]`
        // would land inside 世 (three bytes) and panic — a real CJK table bug.
        assert!(url_slices("世界世界").is_empty());
        assert!(url_slices("h世界世界世界").is_empty());
        assert_eq!(
            url_slices("日本語 https://x.com/y 日本語"),
            ["https://x.com/y"]
        );
    }

    #[test]
    fn one_url_gets_one_id_for_the_process_lifetime() {
        let first = linked(Style::new(), "https://stable.example/a");
        let again = linked(Style::new(), "https://stable.example/a");
        let other = linked(Style::new(), "https://stable.example/other");
        assert_eq!(
            again.underline_color, first.underline_color,
            "same URL, same id"
        );
        assert_ne!(
            first.underline_color, other.underline_color,
            "other URL, other id"
        );
        assert!(first.underline_color.is_some(), "the marker is stamped");
    }

    #[test]
    fn the_marker_roundtrips_through_the_style() {
        let url = "https://roundtrip.example/path?q=1";
        let style = linked(
            Style::new().add_modifier(ratatui::style::Modifier::BOLD),
            url,
        );
        assert_eq!(style_link(&style).as_deref(), Some(url));
        assert!(style.add_modifier.contains(ratatui::style::Modifier::BOLD));
    }

    #[test]
    fn only_nonzero_rgb_underlines_decode() {
        assert_eq!(carrier_id(Color::Rgb(0, 0, 0)), None, "id 0 means no link");
        assert_eq!(carrier_id(Color::Indexed(7)), None);
        assert_eq!(carrier_id(Color::Cyan), None);
        assert_eq!(carrier_id(Color::Reset), None);
        assert_eq!(carrier_id(Color::Rgb(0, 0, 3)), Some(3));
        assert_eq!(carrier_id(Color::Rgb(1, 2, 3)), Some(0x01_02_03));
        // The top bit is the inline image marker, so it must not decode here.
        assert_eq!(carrier_id(Color::Rgb(0x80, 0x01, 0x00)), None);
        assert_eq!(carrier_id(Color::Rgb(0xFF, 0xFF, 0xFF)), None);
        assert_eq!(
            carrier_id(Color::Rgb(0x7F, 0xFF, 0xFF)),
            Some(LINK_ID_MAX),
            "the largest id under the flag still decodes"
        );
    }

    #[test]
    fn unknown_ids_resolve_to_nothing() {
        assert_eq!(link_url(LINK_ID_MAX), None, "never interned here");
        assert_eq!(link_url(0), None);
        let raw = Style::new().underline_color(Color::Rgb(0xAB, 0xCD, 0xEF));
        assert_eq!(style_link(&raw), None, "a plain colour is not a link");
    }

    #[test]
    fn osc8_wraps_the_target() {
        let open = osc8_open(7, "https://x.com/y");
        assert_eq!(open, "\x1b]8;id=az7;https://x.com/y\x1b\\");
        assert_eq!(OSC8_CLOSE, "\x1b]8;;\x1b\\");
    }

    #[test]
    fn osc8_escapes_bytes_a_terminal_could_misread() {
        let open = osc8_open(1, "https://x.com/a b\u{1b}c\u{7f}日%20");
        // The URI field — between the params' `;` and the closing ST — must
        // never hold a raw escape byte, whatever the "URL" text tried.
        let uri = open
            .strip_prefix("\x1b]8;id=az1;")
            .and_then(|s| s.strip_suffix("\x1b\\"))
            .expect("the frame around the URI");
        assert!(!uri.contains('\u{1b}'), "no embedded escape: {uri:?}");
        assert!(open.contains("a%20b%1Bc%7F"), "encoded bytes: {open:?}");
        assert!(open.contains("%E6%97%A5"), "UTF-8 bytes encoded: {open:?}");
        assert!(
            open.ends_with("%20\x1b\\"),
            "the %% passes through: {open:?}"
        );
    }

    #[test]
    fn hyperlinks_are_on_by_default() {
        assert!(!hyperlinks_disabled(None));
        assert!(!hyperlinks_disabled(Some("")));
        assert!(!hyperlinks_disabled(Some("1")));
        assert!(!hyperlinks_disabled(Some("yes")));
    }

    #[test]
    fn falsy_env_values_disable_hyperlinks() {
        assert!(hyperlinks_disabled(Some("0")));
        assert!(hyperlinks_disabled(Some("OFF ")));
        assert!(hyperlinks_disabled(Some("false")));
        assert!(hyperlinks_disabled(Some("No")));
    }

    #[test]
    fn an_absolute_path_becomes_a_file_url() {
        assert_eq!(
            file_url("/tmp/notes.txt", None).as_deref(),
            Some("file:///tmp/notes.txt")
        );
        assert_eq!(
            file_url("/tmp/notes.txt", Some(Path::new("/home/u/proj"))).as_deref(),
            Some("file:///tmp/notes.txt"),
            "cwd is irrelevant to an absolute path"
        );
    }

    #[test]
    fn a_relative_path_resolves_against_the_cwd_and_needs_one() {
        let cwd = Path::new("/home/devuser/Codes/tests");
        assert_eq!(
            file_url("hello.py", Some(cwd)).as_deref(),
            Some("file:///home/devuser/Codes/tests/hello.py")
        );
        assert_eq!(
            file_url("../sib/f.txt", Some(cwd)).as_deref(),
            Some("file:///home/devuser/Codes/sib/f.txt")
        );
        assert_eq!(
            file_url("./src/../hello.py", Some(cwd)).as_deref(),
            Some("file:///home/devuser/Codes/tests/hello.py")
        );
        assert_eq!(
            file_url("hello.py", Some(Path::new("relative"))),
            None,
            "a relative cwd is no anchor either"
        );
        assert_eq!(
            file_url("hello.py", None),
            None,
            "nothing to resolve against"
        );
        assert_eq!(file_url("", Some(cwd)), None, "no path, no link");
        assert_eq!(
            file_url("~/notes.txt", Some(cwd)),
            None,
            "tilde path must not be joined onto cwd"
        );
        assert_eq!(
            file_url("~", Some(cwd)),
            None,
            "tilde needs home expansion by the caller"
        );
    }

    #[test]
    fn a_file_url_is_normalized_lexically() {
        assert_eq!(
            file_url("/tmp/./a/../x.py", None).as_deref(),
            Some("file:///tmp/x.py")
        );
        assert_eq!(file_url("/", None).as_deref(), Some("file:///"));
        assert_eq!(
            file_url("/tmp/dir/", None).as_deref(),
            Some("file:///tmp/dir")
        );
        assert_eq!(
            file_url("/../..", None).as_deref(),
            Some("file:///"),
            "a climb saturates at the root"
        );
    }

    #[test]
    fn a_file_url_percent_encodes_all_but_the_unreserved_bytes() {
        // `#` and `?` must not read as a fragment or query; a space and each
        // UTF-8 byte of a non-ASCII name are escaped too, so the terminal can
        // decode the exact file name back.
        assert_eq!(
            file_url("/tmp/my file#1?.txt", None).as_deref(),
            Some("file:///tmp/my%20file%231%3F.txt")
        );
        assert_eq!(
            file_url("/tmp/café.txt", None).as_deref(),
            Some("file:///tmp/caf%C3%A9.txt")
        );
        assert_eq!(
            file_url("/tmp/100%.txt", None).as_deref(),
            Some("file:///tmp/100%25.txt")
        );
        assert_eq!(
            file_url("/home/u/a-b_c.d~e", None).as_deref(),
            Some("file:///home/u/a-b_c.d~e")
        );
    }

    #[test]
    fn a_file_url_rides_the_osc8_frame_without_double_encoding() {
        let url = file_url("/tmp/my file.txt", None).expect("an absolute path links");
        assert_eq!(
            osc8_open(3, &url),
            "\x1b]8;id=az3;file:///tmp/my%20file.txt\x1b\\"
        );
    }

    #[test]
    fn paths_are_detected_conservatively() {
        assert_eq!(
            path_slices("edited src/app/tools.rs and ./scripts/run.sh."),
            ["src/app/tools.rs", "./scripts/run.sh"]
        );
        assert_eq!(path_slices("see (src/app.rs) now"), ["src/app.rs"]);
        assert_eq!(path_slices("read ~/notes/today.md,"), ["~/notes/today.md"]);
        assert_eq!(path_slices("at /tmp/x.txt:42:7"), ["/tmp/x.txt"]);
        // Not paths: prose fractions, bare names, globs, URLs, flags.
        assert!(path_slices("and/or 1/2 README.md src/*.rs --path=src/x.rs").is_empty());
        assert!(
            path_slices("see https://example.com/a.rs").is_empty(),
            "a URL is never a path"
        );
    }

    #[test]
    fn line_suffixes_are_stripped_only_when_numeric() {
        assert_eq!(strip_line_suffix("src/app.rs:12"), "src/app.rs");
        assert_eq!(strip_line_suffix("src/app.rs:12:3"), "src/app.rs");
        assert_eq!(strip_line_suffix("a:12:b"), "a:12:b");
        assert_eq!(strip_line_suffix("C:/x"), "C:/x", "a drive is not a suffix");
        assert_eq!(strip_line_suffix("no-colon"), "no-colon");
    }

    #[test]
    fn a_forming_path_withholds_the_line_until_a_stopper() {
        for tail in [
            "edited src/ap",
            "see ./scr",
            "at ~/notes/today",
            "path /tmp/x.rs",
        ] {
            assert!(has_forming_path(tail), "{tail:?} could still grow a path");
        }
        for tail in [
            "edited src/app.rs ",
            "edited src/app.rs,",
            "at /tmp/x.rs:",
            "and/or is prose",
            "see https://example.com/a.rs",
            "nothing here",
        ] {
            assert!(!has_forming_path(tail), "{tail:?} is settled");
        }
    }
}
