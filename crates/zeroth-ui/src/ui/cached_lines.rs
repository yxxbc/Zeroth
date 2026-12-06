//! Storage for transcript rows that were already rendered. All span text is
//! appended to one slab and styles are interned, so a page only materialises
//! its visible window and borrows slice text instead of allocating a string
//! for each token.

use std::collections::HashMap;
use std::ops::Range;

use ratatui::layout::Alignment;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

#[derive(Default)]
pub(super) struct CachedLines {
    arena: String,
    /// Per span: its text length, then its style id. Both are base-128
    /// encoded, so a highlighted token usually needs two bytes in total
    /// instead of a String plus a Style (40 bytes before any text).
    span_bytes: Vec<u8>,
    entries: Vec<LineMeta>,
    style_table: Vec<Style>,
    /// One count per style slot, fed by both line styles and span styles.
    /// Trimming a tail can therefore free slots without renumbering the
    /// styles that surviving rows still point at.
    ref_counts: Vec<usize>,
    style_index: HashMap<Style, usize>,
}

struct LineMeta {
    /// Exclusive offsets into the span stream and the text slab. A row with
    /// no spans still starts where the previous row ended.
    spans_end: usize,
    text_end: usize,
    style: usize,
    alignment: Option<Alignment>,
}

impl CachedLines {
    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    fn style_id_for(&mut self, style: Style) -> usize {
        match self.style_index.get(&style) {
            Some(&known) => {
                self.ref_counts[known] += 1;
                known
            }
            None => {
                let fresh = self.style_table.len();
                self.style_table.push(style);
                self.ref_counts.push(1);
                self.style_index.insert(style, fresh);
                fresh
            }
        }
    }

    /// A live tail can add a fresh link or image carrier on every refresh.
    /// Drop the unused suffix of style slots; holes in the middle stay put
    /// whenever later ids are still referenced, keeping every id stable.
    fn drop_trailing_styles(&mut self) {
        while self.ref_counts.last() == Some(&0) {
            let orphan = self
                .style_table
                .pop()
                .expect("every reference count has a style");
            self.ref_counts.pop();
            self.style_index.remove(&orphan);
        }
    }

    pub(super) fn extend(&mut self, lines: impl IntoIterator<Item = Line<'static>>) {
        for line in lines {
            for span in line.spans {
                self.arena.push_str(&span.content);
                let style = self.style_id_for(span.style);
                pack_index(&mut self.span_bytes, span.content.len());
                pack_index(&mut self.span_bytes, style);
            }
            let style = self.style_id_for(line.style);
            self.entries.push(LineMeta {
                spans_end: self.span_bytes.len(),
                text_end: self.arena.len(),
                style,
                alignment: line.alignment,
            });
        }
    }

    pub(super) fn truncate(&mut self, len: usize) {
        if len >= self.entries.len() {
            return;
        }
        let kept_rows = len.checked_sub(1);
        let spans_end = kept_rows.map_or(0, |i| self.entries[i].spans_end);
        let text_end = kept_rows.map_or(0, |i| self.entries[i].text_end);
        for dropped in &self.entries[len..] {
            self.ref_counts[dropped.style] -= 1;
        }
        let mut at = spans_end;
        while at < self.span_bytes.len() {
            // Skip the encoded text length; only the style id is released.
            let _length = unpack_index(&self.span_bytes, &mut at);
            let style = unpack_index(&self.span_bytes, &mut at);
            self.ref_counts[style] -= 1;
        }
        self.arena.truncate(text_end);
        self.span_bytes.truncate(spans_end);
        self.entries.truncate(len);
        self.drop_trailing_styles();
    }

    /// Materialise one window. Every span text is a slice of the slab; styles
    /// carry invisible hyperlink and image markers through unchanged.
    pub(super) fn range(&self, range: Range<usize>) -> Vec<Line<'_>> {
        let first = range.start.checked_sub(1);
        let mut span_at = first.map_or(0, |i| self.entries[i].spans_end);
        let mut text_at = first.map_or(0, |i| self.entries[i].text_end);
        self.entries[range]
            .iter()
            .map(|meta| {
                let mut spans = Vec::new();
                while span_at < meta.spans_end {
                    let size = unpack_index(&self.span_bytes, &mut span_at);
                    let style = unpack_index(&self.span_bytes, &mut span_at);
                    let text_stop = text_at + size;
                    spans.push(Span::styled(
                        &self.arena[text_at..text_stop],
                        self.style_table[style],
                    ));
                    text_at = text_stop;
                }
                Line {
                    spans,
                    style: self.style_table[meta.style],
                    alignment: meta.alignment,
                }
            })
            .collect()
    }

    /// For callers that need rows they can keep: each span text is copied out.
    /// The interactive pager prefers `range`, which allocates one window only.
    pub(super) fn owned_range(&self, range: Range<usize>) -> Vec<Line<'static>> {
        let mut owned = Vec::new();
        for line in self.range(range) {
            let spans = line
                .spans
                .into_iter()
                .map(|span| Span::styled(span.content.into_owned(), span.style))
                .collect();
            owned.push(Line {
                spans,
                style: line.style,
                alignment: line.alignment,
            });
        }
        owned
    }

    /// Backtracking a selection only restyles whole rows, exactly like rows
    /// expanded from memory; span styles shared with them stay as they are.
    pub(super) fn set_reversed(&mut self, range: Range<usize>, reversed: bool) {
        for row in range {
            let before = self.entries[row].style;
            let mut restyled = self.style_table[before];
            restyled.add_modifier.set(Modifier::REVERSED, reversed);
            self.entries[row].style = self.style_id_for(restyled);
            self.ref_counts[before] -= 1;
        }
        self.drop_trailing_styles();
    }

    #[cfg(test)]
    pub(super) fn retained_bytes(&self) -> usize {
        use std::mem::size_of;
        // The map figure assumes a control byte per bucket and counts twice
        // the usable capacity, which is a safe upper bound on unoccupied
        // buckets.
        let map_bytes = self.style_index.capacity() * (size_of::<(Style, usize)>() + 1) * 2;
        self.arena.capacity()
            + self.span_bytes.capacity()
            + self.entries.capacity() * size_of::<LineMeta>()
            + self.style_table.capacity() * size_of::<Style>()
            + self.ref_counts.capacity() * size_of::<usize>()
            + map_bytes
    }
}

/// Encode a usize we generated ourselves as unsigned base 128. Nothing is
/// narrowed: on a 64-bit target even usize::MAX needs at most ten bytes.
fn pack_index(bytes: &mut Vec<u8>, mut value: usize) {
    while value > 0x7f {
        bytes.push((value as u8 & 0x7f) | 0x80);
        value >>= 7;
    }
    bytes.push(value as u8);
}

/// Decode the span stream this module wrote; external bytes never reach it.
fn unpack_index(bytes: &[u8], cursor: &mut usize) -> usize {
    let mut value = 0usize;
    let mut shift = 0u32;
    loop {
        let byte = bytes[*cursor];
        *cursor += 1;
        value |= usize::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return value;
        }
        shift += 7;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::layout::Alignment;
    use ratatui::style::{Color, Modifier, Style};
    use ratatui::text::{Line, Span};
    use std::borrow::Cow;
    use std::mem::size_of;

    /// Every style facet we store, exercised at once.
    fn busy_style() -> Style {
        Style::new()
            .fg(Color::Rgb(1, 2, 3))
            .bg(Color::Indexed(17))
            .underline_color(Color::Rgb(0x80, 1, 2))
            .add_modifier(Modifier::BOLD | Modifier::ITALIC)
            .remove_modifier(Modifier::DIM)
    }

    /// Three rows: an empty default line, a right-aligned line with emoji, and
    /// a centred line whose combining sequence splits across two spans.
    fn sample_rows() -> Vec<Line<'static>> {
        let style = busy_style();
        let mut rows = vec![Line::default()];
        rows.push(
            Line::from(vec![Span::raw(""), Span::styled("你好 👩‍💻", style)])
                .style(Style::new().fg(Color::Yellow))
                .alignment(Alignment::Right),
        );
        rows.push(
            Line::from(vec![Span::styled("e\u{301}", style), Span::raw("")])
                .alignment(Alignment::Center),
        );
        rows
    }

    fn filled() -> (Vec<Line<'static>>, CachedLines) {
        let rows = sample_rows();
        let mut store = CachedLines::default();
        store.extend(rows.clone());
        (rows, store)
    }

    fn all_borrowed(lines: &[Line<'_>]) -> bool {
        for line in lines {
            for span in &line.spans {
                if !matches!(span.content, Cow::Borrowed(_)) {
                    return false;
                }
            }
        }
        true
    }

    #[test]
    fn round_trip_preserves_every_span_and_line_property() {
        let (rows, store) = filled();
        assert_eq!(store.len(), rows.len());
        assert_eq!(store.range(0..store.len()), rows);
        assert_eq!(store.owned_range(1..3), rows[1..3]);
        assert!(store.range(0..0).is_empty());
        assert!(all_borrowed(&store.range(1..3)));
    }

    #[test]
    fn truncate_then_append_keeps_text_and_span_boundaries() {
        let (rows, mut store) = filled();
        store.truncate(2);
        store.extend([Line::from("replacement")]);
        assert_eq!(store.range(0..2), rows[..2]);
        assert_eq!(store.range(2..3), [Line::from("replacement")]);
        store.truncate(99); // longer than the store: no-op
        assert_eq!(store.len(), 3);
        store.clear();
        assert_eq!(store.len(), 0);
        store.extend([Line::from("fresh")]);
        assert_eq!(store.range(0..1), [Line::from("fresh")]);
    }

    #[test]
    fn long_unicode_spans_and_many_carrier_styles_round_trip() {
        let rows: Vec<Line<'static>> = (0..300u16)
            .map(|id| {
                let carrier =
                    Style::new().underline_color(Color::Rgb(0x80, (id >> 8) as u8, id as u8));
                Line::from(vec![Span::styled("界👩‍💻".repeat(100), carrier)])
            })
            .collect();
        let mut store = CachedLines::default();
        store.extend(rows.clone());
        assert_eq!(store.range(120..140), rows[120..140]);
        assert_eq!(store.owned_range(280..300), rows[280..300]);
    }

    #[test]
    fn backtrack_restyles_rows_without_touching_span_styles() {
        let (rows, mut store) = filled();
        store.set_reversed(1..3, true);
        let window = store.range(0..3);
        assert_eq!(window[0], rows[0]);
        for (got, want) in window[1..].iter().zip(&rows[1..]) {
            assert_eq!(got.spans, want.spans);
            assert_eq!(got.alignment, want.alignment);
            assert_eq!(got.style, want.style.add_modifier(Modifier::REVERSED));
        }
        store.set_reversed(1..3, false);
        assert_eq!(store.range(0..3), rows);
    }

    #[test]
    fn discarded_live_tails_release_unique_link_and_image_styles() {
        let (frozen, mut store) = filled();
        let baseline_styles = store.style_table.len();
        let baseline_bytes = store.retained_bytes();
        for id in 1..2_000u16 {
            let prefix = if id % 2 == 0 { 0x80 } else { 0x01 };
            let carrier =
                Style::new().underline_color(Color::Rgb(prefix, (id >> 8) as u8, id as u8));
            store.extend([Line::from(vec![
                Span::styled("你好 👩‍💻", carrier),
                Span::styled("", carrier),
            ])
            .style(carrier)]);
            // Applying and withdrawing the same selection twice must not lose
            // the counts shared between this row and its two spans.
            for state in [true, true, false, false] {
                store.set_reversed(3..4, state);
            }
            store.truncate(3);
        }
        assert_eq!(store.range(0..3), frozen);
        assert_eq!(
            store.style_table.len(),
            baseline_styles,
            "discarded live tails left {} stale styles",
            store.style_table.len() - baseline_styles
        );
        assert_eq!(store.style_index.len(), baseline_styles);
        assert!(store.retained_bytes() < baseline_bytes + 2_048);
    }

    #[test]
    fn a_zero_reference_middle_style_keeps_its_id_when_reused() {
        let row_style = Style::new().fg(Color::Green);
        let row = Line::from("你好").style(row_style);
        let mut store = CachedLines::default();
        store.extend([row.clone()]);
        let first_id = store.style_index[&row_style];
        store.set_reversed(0..1, true);
        // A later style is still referenced, so the now-unreferenced row
        // style cannot be removed and no other id may shift.
        assert_eq!(store.style_index[&row_style], first_id);
        store.extend([Line::from(Span::styled("shared", row_style)).style(row_style)]);
        assert_eq!(store.style_index[&row_style], first_id);
        store.set_reversed(0..1, false);
        store.truncate(1);
        assert_eq!(store.range(0..1), [row]);
        store.truncate(0);
        assert!(store.style_table.is_empty());
        assert!(store.style_index.is_empty());
        store.extend(sample_rows());
        assert_eq!(store.range(0..3), sample_rows());
    }

    #[test]
    fn truncation_releases_styles_with_multibyte_varint_ids_and_lengths() {
        let (frozen, mut store) = filled();
        let baseline_styles = store.style_table.len();
        let tail = (0..300u16).map(|id| {
            let carrier = Style::new().underline_color(Color::Rgb(0x80, (id >> 8) as u8, id as u8));
            Line::from(Span::styled("界👩‍💻".repeat(100), carrier)).style(carrier)
        });
        store.extend(tail);
        assert!(store.style_table.len() > 128);
        store.truncate(frozen.len());
        assert_eq!(store.range(0..frozen.len()), frozen);
        assert_eq!(store.style_table.len(), baseline_styles);
        store.extend([Line::from("replacement 👩‍💻")]);
        assert_eq!(store.range(3..4), [Line::from("replacement 👩‍💻")]);
    }

    #[test]
    fn repeated_code_styles_cost_less_than_a_third_of_expanded_rows() {
        fn token(text: String, style: Style) -> Span<'static> {
            Span::styled(text, style)
        }
        let rows: Vec<Line<'static>> = (0..2_000)
            .map(|_| {
                let parts = vec![
                    token("      ".into(), Style::new()),
                    token("123 ".into(), Style::new().fg(Color::DarkGray)),
                    token("const".into(), Style::new().fg(Color::Magenta)),
                    token(" item ".into(), Style::new()),
                    token("=".into(), Style::new().fg(Color::Cyan)),
                    token(" ".into(), Style::new()),
                    token("\"task\"".into(), Style::new().fg(Color::Green)),
                    token(";".into(), Style::new()),
                ];
                Line::from(parts)
            })
            .collect();
        let mut expanded = rows.capacity() * size_of::<Line<'static>>();
        for line in &rows {
            expanded += line.spans.capacity() * size_of::<Span<'static>>();
            for span in &line.spans {
                if let Cow::Owned(text) = &span.content {
                    expanded += text.capacity();
                }
            }
        }
        let mut store = CachedLines::default();
        store.extend(rows);
        assert!(
            store.retained_bytes() * 3 < expanded,
            "compact {} bytes vs expanded {expanded}",
            store.retained_bytes()
        );
        let retained = store.retained_bytes();
        // Paging borrows only the requested rows; it never expands or grows
        // the stored transcript.
        assert_eq!(store.range(900..940).len(), 40);
        assert_eq!(store.retained_bytes(), retained);
    }

    #[test]
    fn compact_indices_keep_the_full_usize_range() {
        let samples = [
            0usize,
            1,
            127,
            128,
            16_383,
            16_384,
            u32::MAX as usize,
            usize::MAX,
        ];
        let mut stream = Vec::new();
        samples
            .iter()
            .for_each(|&value| pack_index(&mut stream, value));
        let mut at = 0;
        for (index, want) in samples.iter().enumerate() {
            assert_eq!(unpack_index(&stream, &mut at), *want, "sample {index}");
        }
        assert_eq!(at, stream.len());
    }
}
