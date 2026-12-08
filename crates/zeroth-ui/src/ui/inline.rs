//! Inline-span rendering: one markdown line's `**bold**`, `` `code` ``, links
//! and emphasis turned into styled [`Span`]s, and the word-wrap that keeps those
//! spans intact across a row boundary. See `docs/ui/markdown.md`.

use zeroth_text::links;

use super::theme::*;
use super::wrap::cols;
use super::*;

/// Flatten a parsed inline tree ([`markdown::parse_inline`]) into styled text
/// segments under `base`. Emphasis adds a modifier, `code` a colour, a link its
/// text plus a ` (url)` suffix, an image its alt text. Nesting composes styles.
/// URLs — a `[text](url)` target and every bare `http(s)://…` in plain text —
/// additionally carry the link **carrier** ([`links::linked`]), so each
/// wrapped fragment of a URL still opens the whole target at the paint
/// boundary (`docs/ui/links.md`). Code URLs carry targets too, without changing
/// their literal text or code styling; the suffix's own `(`/`)` stay prose —
/// only the target between them is dressed and marked as a link.
pub(super) fn inline_spans(nodes: &[markdown::Inline], base: Style) -> Vec<(String, Style)> {
    inline_spans_with_paths(nodes, base, None)
}

/// [`inline_spans`] with the session's path policy: file-path-like tokens in
/// prose and code additionally carry a `file://` target when `paths` can place
/// them (`docs/ui/rich-links.md`). `None` is the verbatim policy — the public
/// `message_lines` and every unit test keep their old output.
pub(super) fn inline_spans_with_paths(
    nodes: &[markdown::Inline],
    base: Style,
    paths: Option<&zeroth_model::tools::PathDisplay>,
) -> Vec<(String, Style)> {
    let mut out = Vec::new();
    for node in nodes {
        match node {
            markdown::Inline::Text(t) => {
                if !t.contains('$') {
                    autolink_text(t, base, paths, &mut out);
                } else {
                    for (seg, seg_style) in super::math::split_inline_math(t, base) {
                        if seg_style == base {
                            autolink_text(&seg, seg_style, paths, &mut out);
                        } else {
                            out.push((seg, seg_style));
                        }
                    }
                }
            }
            markdown::Inline::Bold(inner) => {
                out.extend(inline_spans_with_paths(
                    inner,
                    base.add_modifier(Modifier::BOLD),
                    paths,
                ));
            }
            markdown::Inline::Italic(inner) => {
                out.extend(inline_spans_with_paths(
                    inner,
                    base.add_modifier(Modifier::ITALIC),
                    paths,
                ));
            }
            markdown::Inline::Strike(inner) => {
                out.extend(inline_spans_with_paths(
                    inner,
                    base.add_modifier(Modifier::CROSSED_OUT),
                    paths,
                ));
            }
            markdown::Inline::Code(c) => {
                out.extend(linkify_code_segments_with_paths(
                    vec![(c.clone(), base.fg(inline_code_color()))],
                    paths,
                ));
            }
            markdown::Inline::Link { text, url } => {
                // The text keeps its own dress and gains the target; the
                // ` (url)` suffix splits so exactly the URL carries it. The
                // parens are decoration this renderer adds, not link text —
                // they take neither the link dress nor the carrier, so what
                // the eye reads as the link is exactly what a click opens
                // (`docs/ui/links.md` *The decoration parens*).
                let resolved = paths.and_then(|p| resolve_markdown_link_target(url, p));
                let target = resolved.as_deref().unwrap_or(url);
                out.extend(
                    inline_spans_with_paths(text, base, paths)
                        .into_iter()
                        .map(|(t, s)| (t, links::linked(s, target))),
                );
                let url_style = base.fg(link_url_color()).add_modifier(Modifier::UNDERLINED);
                out.push((" (".to_string(), base));
                out.push((url.clone(), links::linked(url_style, target)));
                out.push((")".to_string(), base));
            }
            markdown::Inline::Image { alt } => out.push((alt.clone(), base)),
            markdown::Inline::Url { text, target } => {
                // An autolink shows its bare URL (the `<>` dropped) in the
                // link dress, carrying its target like a bare URL in prose.
                let style = base.fg(link_url_color()).add_modifier(Modifier::UNDERLINED);
                out.push((text.clone(), links::linked(style, target)));
            }
        }
    }
    out
}

/// Append a plain-text node's segments under `base`, autolinking bare URLs
/// (`docs/ui/links.md`): each detected URL takes the markdown-target dress —
/// [`link_url_color`] + underline, a URL is a URL — plus the carrier that
/// keeps every wrapped fragment opening the whole target; the prose around it
/// is untouched. Path-like tokens in the remaining prose take the same dress
/// with a `file://` target when the session's path policy places them
/// (`docs/ui/rich-links.md`).
fn autolink_text(
    text: &str,
    base: Style,
    paths: Option<&zeroth_model::tools::PathDisplay>,
    out: &mut Vec<(String, Style)>,
) {
    let mut at = 0;
    for range in links::find_urls(text) {
        if range.start > at {
            push_path_text(&text[at..range.start], base, paths, out);
        }
        let url = &text[range.clone()];
        let style = base.fg(link_url_color()).add_modifier(Modifier::UNDERLINED);
        out.push((url.to_string(), links::linked(style, url)));
        at = range.end;
    }
    if at < text.len() {
        push_path_text(&text[at..], base, paths, out);
    }
}

/// Push prose, marking the file paths in it as links when `paths` can resolve
/// them. Without a policy (the public renderers, unit tests) this is one plain
/// segment, byte-identical to before.
fn push_path_text(
    text: &str,
    base: Style,
    paths: Option<&zeroth_model::tools::PathDisplay>,
    out: &mut Vec<(String, Style)>,
) {
    let Some(paths) = paths else {
        out.push((text.to_string(), base));
        return;
    };
    let mut at = 0;
    for range in links::find_paths(text) {
        let Some(url) = paths.file_url(links::strip_line_suffix(&text[range.clone()])) else {
            continue;
        };
        if range.start > at {
            out.push((text[at..range.start].to_string(), base));
        }
        let style = base.fg(link_url_color()).add_modifier(Modifier::UNDERLINED);
        out.push((text[range.clone()].to_string(), links::linked(style, &url)));
        at = range.end;
    }
    if at < text.len() {
        out.push((text[at..].to_string(), base));
    }
}

/// Mark literal code URLs, respecting quote boundaries and preserving trailing
/// punctuation when the literal itself establishes the URL's extent.
pub(super) fn linkify_code_segments(segments: Vec<(String, Style)>) -> Vec<(String, Style)> {
    linkify_targets(segments, |text| {
        links::find_code_urls(text)
            .into_iter()
            .map(|range| {
                let url = text[range.clone()].to_string();
                (range, url)
            })
            .collect()
    })
}

/// [`linkify_code_segments`] for **paths**: a code span's file-path-like token
/// carries a `file://` target when the session's path policy places it, while
/// its literal text and code colour stay untouched (`docs/ui/rich-links.md`).
pub(super) fn linkify_code_segments_with_paths(
    segments: Vec<(String, Style)>,
    paths: Option<&zeroth_model::tools::PathDisplay>,
) -> Vec<(String, Style)> {
    let Some(paths) = paths else {
        return linkify_code_segments(segments);
    };
    linkify_targets(segments, |text| {
        links::find_paths(text)
            .into_iter()
            .filter_map(|range| {
                let url = paths.file_url(links::strip_line_suffix(&text[range.clone()]))?;
                Some((range, url))
            })
            .collect()
    })
}

/// Intersect detected `(range, target)` pairs with **unwrapped**, already-styled
/// runs without changing their bytes or dress, independent of the detector's
/// prose/code boundary rules. Detection sees the whole line, not individual
/// syntax-highlighted segments: a highlighter can split a URL at `://`,
/// punctuation, or query parameters. Every intersecting piece carries the full
/// target before a wrapper breaks it into display rows. Segments must belong to
/// one source line; separate lines are never joined.
fn linkify_targets(
    segments: Vec<(String, Style)>,
    detect: impl Fn(&str) -> Vec<(std::ops::Range<usize>, String)>,
) -> Vec<(String, Style)> {
    let text: String = segments.iter().map(|(text, _)| text.as_str()).collect();
    let ranges = detect(&text);
    if ranges.is_empty() {
        return segments;
    }
    let mut ranges = ranges.into_iter().peekable();
    let mut out = Vec::with_capacity(segments.len());
    let mut offset = 0;
    for (content, style) in segments {
        if content.is_empty() {
            out.push((content, style));
            continue;
        }
        let end = offset + content.len();
        let mut at = offset;
        while let Some((range, target)) = ranges.peek() {
            if range.start >= end {
                break;
            }
            let start = range.start.max(at);
            if at < start {
                out.push((text[at..start].to_string(), style));
            }
            let stop = range.end.min(end);
            out.push((text[start..stop].to_string(), links::linked(style, target)));
            at = stop;
            if range.end <= end {
                ranges.next();
            } else {
                break;
            }
        }
        if at < end {
            out.push((text[at..end].to_string(), style));
        }
        offset = end;
    }
    out
}

/// Word-wrap styled inline `segments` to `width` columns, preserving each run's
/// style across wraps — the span-aware counterpart of [`wrap_text`]. Words (runs
/// of non-whitespace, which may span several styled pieces, e.g. `un**bold**`)
/// stay intact where they fit; a word wider than `width` hard-breaks on grapheme
/// boundaries; whitespace collapses to single base-styled spaces between words.
/// An empty line yields one empty row (matching [`wrap_text`]).
pub(super) fn wrap_inline(segments: &[(String, Style)], width: u16) -> Vec<Vec<Span<'static>>> {
    wrap_inline_hanging(segments, width, width)
}

/// [`wrap_inline`] with a **hanging indent**: the first row is wrapped to
/// `first` columns — the room left beside a lead the caller prints on that row
/// (a tool header's `● {name}`) — and every continuation row to `rest`, the
/// room left beside the indent they are printed at. Equal widths are exactly
/// [`wrap_inline`]. See [`tool_header_lines`](super::tool::tool_header_lines).
pub(super) fn wrap_inline_hanging(
    segments: &[(String, Style)],
    first: u16,
    rest: u16,
) -> Vec<Vec<Span<'static>>> {
    let words = tokenize_words(segments);
    let to_spans = |rows: Vec<Vec<(String, Style)>>| -> Vec<Vec<Span<'static>>> {
        rows.into_iter()
            .map(|r| r.into_iter().map(|(t, s)| Span::styled(t, s)).collect())
            .collect()
    };
    if first == 0 || rest == 0 {
        // No wrapping: one row, words rejoined by single spaces.
        let mut row: Vec<(String, Style)> = Vec::new();
        for (i, word) in words.iter().enumerate() {
            if i > 0 {
                push_piece(&mut row, " ", Style::default());
            }
            for (t, s) in word {
                push_piece(&mut row, t, *s);
            }
        }
        return to_spans(vec![row]);
    }
    let (first, rest) = (first as usize, rest as usize);
    let mut rows: Vec<Vec<(String, Style)>> = Vec::new();
    let mut row: Vec<(String, Style)> = Vec::new();
    let mut row_w = 0usize;
    // 词按东亚文字规则再拆成原子（`crate::ui::wrap::break_atoms`）：中文没有
    // 空格，整句当一个词会让首行只剩前几个字（报告：「如果第 1」独占一行）。
    for word in &words {
        for (index, atom) in split_atoms(word).into_iter().enumerate() {
            let joined = index > 0;
            let width = if rows.is_empty() { first } else { rest };
            let ww: usize = atom.iter().map(|(t, _)| cols(t)).sum();
            if ww > width {
                // A word too wide for any line: hard-break it grapheme by grapheme.
                if row_w > 0 {
                    rows.push(std::mem::take(&mut row));
                    row_w = 0;
                }
                for (t, s) in &atom {
                    for g in t.graphemes(true) {
                        let gw = cols(g);
                        // Re-read the budget per grapheme: the break may have just
                        // left the (possibly narrower) first row.
                        let width = if rows.is_empty() { first } else { rest };
                        if row_w > 0 && row_w + gw > width {
                            rows.push(std::mem::take(&mut row));
                            row_w = 0;
                        }
                        push_piece(&mut row, g, *s);
                        row_w += gw;
                    }
                }
                continue;
            }
            let space = usize::from(!joined && row_w > 0);
            if row_w + space + ww > width && row_w > 0 {
                rows.push(std::mem::take(&mut row));
                row_w = 0;
            } else if space == 1 {
                push_piece(&mut row, " ", Style::default());
                row_w += 1;
            }
            for (t, s) in &atom {
                push_piece(&mut row, t, *s);
            }
            row_w += ww;
        }
    }
    if !row.is_empty() || rows.is_empty() {
        rows.push(row);
    }
    to_spans(rows)
}

/// Split styled `segments` into words — each a run of non-whitespace pieces
/// (`Vec<(text, style)>`) that may cross piece/style boundaries — dropping the
/// whitespace between them ([`wrap_inline`] re-inserts single spaces).
pub(super) fn tokenize_words(segments: &[(String, Style)]) -> Vec<Vec<(String, Style)>> {
    let mut words: Vec<Vec<(String, Style)>> = Vec::new();
    let mut word: Vec<(String, Style)> = Vec::new();
    let mut piece = String::new();
    let mut piece_style = Style::default();
    for (text, style) in segments {
        for ch in text.chars() {
            if ch.is_whitespace() {
                if !piece.is_empty() {
                    word.push((std::mem::take(&mut piece), piece_style));
                }
                if !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
            } else {
                if !piece.is_empty() && *style != piece_style {
                    word.push((std::mem::take(&mut piece), piece_style));
                }
                piece_style = *style;
                piece.push(ch);
            }
        }
    }
    if !piece.is_empty() {
        word.push((piece, piece_style));
    }
    if !word.is_empty() {
        words.push(word);
    }
    words
}

/// Split one styled word into [`wrap::break_atoms`] atoms, keeping each
/// character's style: Latin runs stay whole, CJK characters stand alone.
fn split_atoms(word: &[(String, Style)]) -> Vec<Vec<(String, Style)>> {
    let text: String = word.iter().map(|(t, _)| t.as_str()).collect();
    let mut atoms = Vec::new();
    let mut at = 0usize;
    for slice in crate::ui::wrap::break_atoms(&text) {
        let end = at + slice.len();
        let mut atom: Vec<(String, Style)> = Vec::new();
        // 游标是片段在整词里的绝对偏移，必须从 0 起算。从 `at` 起算会把每个
        // 片段末端整体挪前 `at` 字节，切片端点落到多字节字符中间（报告：
        // `end byte index 137 is not a char boundary`，断在 '“' 里）。
        let mut cursor = 0usize;
        for (piece, style) in word {
            let piece_end = cursor + piece.len();
            if piece_end <= cursor {
                continue;
            }
            let from = cursor.max(at);
            let to = piece_end.min(end);
            if from < to {
                push_piece(&mut atom, &text[from..to], *style);
            }
            cursor = piece_end;
        }
        at = end;
        atoms.push(atom);
    }
    atoms
}

fn resolve_markdown_link_target(
    url: &str,
    paths: &zeroth_model::tools::PathDisplay,
) -> Option<String> {
    if url.contains("://") {
        return None;
    }
    if let Some((head, _)) = url.split_once(':')
        && !head.is_empty()
        && !head.contains('/')
        && !head.contains('\\')
        && head.starts_with(|c: char| c.is_ascii_alphabetic())
        && head
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    {
        return None;
    }
    let clean = url.split(['#', '?']).next().unwrap_or(url);
    paths.file_url(links::strip_line_suffix(clean))
}

/// Append `text` to a row of styled pieces, coalescing with the last piece when
/// the style matches so a run of same-styled graphemes stays one span.
fn push_piece(row: &mut Vec<(String, Style)>, text: &str, style: Style) {
    if let Some((last_text, last_style)) = row.last_mut()
        && *last_style == style
    {
        last_text.push_str(text);
        return;
    }
    row.push((text.to_string(), style));
}
