//! The startup review's inline page (`docs/state/config-review.md`), a sibling
//! of the hooks menu. [`config_review_lines`] lays the framed body out row by
//! row, so its height is simply `lines.len()`: [`config_review_height`] and
//! [`render_config_review`] cannot drift apart.
//!
//! The page is a checkbox list of hooks that would run, grouped by the file
//! they came from, and every item shows its command **verbatim** above the two
//! action rows and the key hint. The review appears on the very first frame,
//! which means it must never flow into scrollback: a flowed page rebuilds the
//! screen on close and would take the terminal's own scrollback with it. On a
//! terminal that is too short, the page therefore drops rows in stages, like
//! the compact pickers (`docs/ui/view-flow.md`): first the explanation, then
//! folding of the unselected items, then a window over the list around the
//! highlight, then a cap on the highlighted detail, and last the title. The
//! actions and the hint survive every stage.

use super::model_view::{list_window, model_compact_list, model_rule};
use super::theme::*;
use super::wrap::{cols, ellipsize, wrap_output};
use super::*;

use zeroth_app::app::{ItemChange, ReviewChoice, ReviewItem, ReviewPage, ReviewSection};

/// One stage of the shrink ladder: what it still shows.
#[derive(Debug, Clone, Copy)]
struct Rung {
    /// The explanatory paragraph below the title.
    show_info: bool,
    /// Collapse every item except the highlighted one to its title row.
    collapse: bool,
    /// Keep the list to this many items around the highlight, dropping the
    /// per-file headings.
    limit: Option<usize>,
    /// Trim the highlighted item's detail to this many rows.
    cut: Option<usize>,
    show_title: bool,
    /// Wrap the key hint in full; the final stage instead cuts it to a row.
    whole_hint: bool,
}

/// Successive stages from roomy to minimal: explanation, folded items, a
/// window around the highlight, capped detail, then no title and a cut hint.
fn rungs(items: usize) -> Vec<Rung> {
    let roomy = Rung {
        show_info: true,
        collapse: false,
        limit: None,
        cut: None,
        show_title: true,
        whole_hint: true,
    };
    let folded = Rung {
        show_info: false,
        collapse: true,
        ..roomy
    };
    let windowed = Rung {
        show_info: false,
        limit: Some(3.min(items.max(1))),
        ..folded
    };
    let narrow = Rung {
        limit: Some(1),
        ..windowed
    };
    let capped = Rung {
        cut: Some(REVIEW_CAPPED_DETAIL_ROWS),
        ..narrow
    };
    let minimal = Rung {
        cut: Some(1),
        show_title: false,
        whole_hint: false,
        ..capped
    };
    vec![
        roomy,
        Rung {
            show_info: false,
            ..roomy
        },
        windowed,
        narrow,
        capped,
        minimal,
    ]
}

/// Headline text for the page: what is being asked, and how much is new.
fn title_text(page: &ReviewPage) -> String {
    let (new, changed) = page.counts();
    let total = new + changed;
    if changed == 0 {
        return review_new_hooks_found(total);
    }
    if new == 0 {
        return review_hooks_changed(total);
    }
    review_hooks_to_review(total, new, changed)
}

/// The title row, using the pages' title dress. A review with several pages
/// also shows a dim `1/2` counter after the headline.
fn title_row(page: &ReviewPage, position: Option<(usize, usize)>, width: u16) -> Line<'static> {
    let counter = position.map(|(at, of)| format!("{REVIEW_COUNTER_GAP}{at}/{of}"));
    let taken = cols(MODEL_INDENT) + counter.as_deref().map_or(0, cols);
    let room = usize::from(width).saturating_sub(taken).max(1);
    let mut spans = vec![Span::raw(MODEL_INDENT)];
    spans.extend(super::header::page_title_spans(&ellipsize(
        &title_text(page),
        room,
    )));
    if let Some(text) = counter {
        spans.push(Span::styled(text, Style::new().fg(model_meta_color())));
    }
    Line::from(spans)
}

/// Word-wrap `text` to rows inset by the model-view gutter.
fn inset_wrapped(text: &str, style: Style, width: u16) -> Vec<Line<'static>> {
    let room = narrow_width(MODEL_INDENT, width);
    super::wrap::wrap_text(text, room)
        .into_iter()
        .map(|piece| {
            Line::from(vec![Span::raw(MODEL_INDENT), Span::styled(piece, style)])
        })
        .collect()
}

/// Columns still free after `prefix` at the given total width, never zero.
fn width_after(prefix: &str, width: u16) -> usize {
    usize::from(width).saturating_sub(cols(prefix)).max(1)
}

/// [`width_after`] for helpers that measure columns in `u16`.
fn narrow_width(prefix: &str, width: u16) -> u16 {
    u16::try_from(width_after(prefix, width)).unwrap_or(u16::MAX)
}

fn scope_style() -> Style {
    Style::new()
        .fg(model_id_color())
        .add_modifier(Modifier::BOLD)
}

/// A file's heading as spans: `User · ~/.zeroth/hooks.json` when the section
/// carries a scope, otherwise just the path.
fn section_spans(section: &ReviewSection) -> Vec<Span<'static>> {
    let dim = Style::new().fg(model_meta_color());
    let Some(scope) = &section.scope else {
        return vec![Span::styled(section.path.clone(), dim)];
    };
    vec![
        Span::styled(scope.clone(), scope_style()),
        Span::styled(format!("{REVIEW_SCOPE_SEPARATOR}{}", section.path), dim),
    ]
}

/// A file's heading, wrapped whole. Which file a hook belongs to is half of
/// what this page says, and a path's last component is its file name, so the
/// tail must never disappear behind a `…`. The scope word keeps its emphasis
/// on the first row only.
fn section_heading(section: &ReviewSection, width: u16) -> Vec<Line<'static>> {
    let dim = Style::new().fg(model_meta_color());
    let Some(scope) = &section.scope else {
        return wrap_output(&section.path, narrow_width(MODEL_INDENT, width))
            .into_iter()
            .map(|piece| Line::from(vec![Span::raw(MODEL_INDENT), Span::styled(piece, dim)]))
            .collect();
    };
    let text = format!("{scope}{REVIEW_SCOPE_SEPARATOR}{}", section.path);
    wrap_output(&text, narrow_width(MODEL_INDENT, width))
        .into_iter()
        .enumerate()
        .map(|(index, piece)| {
            let mut spans = vec![Span::raw(MODEL_INDENT)];
            if index == 0 && piece.starts_with(scope.as_str()) {
                spans.push(Span::styled(scope.clone(), scope_style()));
                spans.push(Span::styled(piece[scope.len()..].to_string(), dim));
            } else {
                spans.push(Span::styled(piece, dim));
            }
            Line::from(spans)
        })
        .collect()
}

/// Fit `spans` into the room left after `used` columns, ending the last kept
/// span with `…` when something had to be cut.
fn clip_to_room(spans: Vec<Span<'static>>, width: u16, used: usize) -> Vec<Span<'static>> {
    let mut left = usize::from(width).saturating_sub(used);
    let mut kept = Vec::new();
    for span in spans {
        if left == 0 {
            break;
        }
        let size = cols(&span.content);
        if size > left {
            kept.push(Span::styled(ellipsize(&span.content, left), span.style));
            break;
        }
        left -= size;
        kept.push(span);
    }
    kept
}

/// Where an item's detail rows begin: past the marker and checkbox columns,
/// under the title.
fn detail_column() -> usize {
    cols(MODEL_INDENT) + cols(HOOKS_MARKER) + cols(ASK_CHECKED)
}

/// The marker, marker style and label style for a row that is or isn't
/// highlighted. Both the item rows and the action rows dress this way.
fn accent_parts(active: bool) -> (String, Style, Style) {
    if active {
        let accent = Style::new().fg(model_selected_color());
        (
            HOOKS_MARKER.to_string(),
            accent,
            accent.add_modifier(Modifier::BOLD),
        )
    } else {
        (
            " ".repeat(cols(HOOKS_MARKER)),
            Style::default(),
            Style::new().fg(model_id_color()),
        )
    }
}

/// An item's title row: marker, checkbox, title and — for a changed item — its
/// badge. When the row is folded, what the item runs is appended as one
/// `…`-cut row.
fn item_title_row(
    item: &ReviewItem,
    highlighted: bool,
    folded: bool,
    width: u16,
) -> Line<'static> {
    let (marker, marker_style, title_style) = accent_parts(highlighted);
    let (checkbox, checkbox_style) = if item.checked {
        (ASK_CHECKED, Style::new().fg(ask_picked_color()))
    } else {
        (ASK_UNCHECKED, Style::new().fg(model_meta_color()))
    };
    let mut tail = vec![Span::styled(item.title.clone(), title_style)];
    if item.change.is_some() {
        tail.push(Span::styled(
            format!("{REVIEW_BADGE_GAP}{REVIEW_CHANGED_BADGE}"),
            Style::new().fg(ask_warning_color()),
        ));
    }
    if folded && let Some(first) = item.detail.first() {
        tail.push(Span::styled(
            format!("{REVIEW_BADGE_GAP}{first}"),
            Style::new().fg(model_meta_color()),
        ));
    }
    let mut spans = vec![
        Span::raw(MODEL_INDENT),
        Span::styled(marker, marker_style),
        Span::styled(checkbox.to_string(), checkbox_style),
    ];
    spans.extend(clip_to_room(tail, width, detail_column()));
    Line::from(spans)
}

/// An item's detail rows: every line it runs, word-wrapped with spaces kept
/// (a command's tail is the part worth reading), plus a `was:` row for a
/// changed item. Every row starts under the title.
fn item_body_rows(item: &ReviewItem, width: u16) -> Vec<Line<'static>> {
    let gutter = " ".repeat(detail_column());
    let room = narrow_width(&gutter, width);
    let mut rows = Vec::new();
    let mut emit = |text: &str, style: Style| {
        for piece in wrap_output(text, room) {
            rows.push(Line::from(vec![
                Span::raw(gutter.clone()),
                Span::styled(piece, style),
            ]));
        }
    };
    for line in &item.detail {
        emit(line, Style::default());
    }
    if let Some(ItemChange::Was(previous)) = &item.change {
        emit(
            &format!("{REVIEW_WAS_PREFIX}{previous}"),
            Style::new().fg(model_meta_color()),
        );
    }
    rows
}

/// `rows` cut down to `cap` rows; the last remaining row is `…`-ended when
/// anything was dropped.
fn truncated(mut rows: Vec<Line<'static>>, cap: usize, width: u16) -> Vec<Line<'static>> {
    if rows.len() <= cap {
        return rows;
    }
    rows.truncate(cap.max(1));
    if let Some(last) = rows.last_mut() {
        let joined: String = last.spans.iter().map(|span| span.content.as_ref()).collect();
        let style = last.spans.last().map_or_default(|span| span.style);
        let inset = detail_column();
        let body = joined.get(inset..).unwrap_or_default().trim_end();
        let room = usize::from(width).saturating_sub(inset).max(1);
        let marked = format!("{body}…");
        let shown = if cols(body) < room {
            marked
        } else {
            ellipsize(&marked, room)
        };
        *last = Line::from(vec![
            Span::raw(" ".repeat(inset)),
            Span::styled(shown, style),
        ]);
    }
    rows
}

/// The confirm and skip rows, the highlighted one carrying the marker.
fn choice_rows(page: &ReviewPage, width: u16) -> Vec<Line<'static>> {
    let room = width_after(
        &format!("{MODEL_INDENT}{}", " ".repeat(cols(HOOKS_MARKER))),
        width,
    );
    [
        (ReviewChoice::Confirm, REVIEW_TRUST_LABEL),
        (ReviewChoice::Decline, REVIEW_SKIP_LABEL),
    ]
    .into_iter()
    .map(|(choice, label)| {
        let (marker, marker_style, label_style) =
            accent_parts(page.action_at(page.selected) == Some(choice));
        Line::from(vec![
            Span::raw(MODEL_INDENT),
            Span::styled(marker, marker_style),
            Span::styled(ellipsize(label, room), label_style),
        ])
    })
    .collect()
}

/// The key hint: wrapped whole, because it explains what Esc does — except on
/// the last rung, where only a single cut row is affordable.
fn hint_rows(whole: bool, width: u16) -> Vec<Line<'static>> {
    let style = Style::new().fg(model_meta_color());
    if whole {
        return inset_wrapped(REVIEW_HOOKS_HINT, style, width);
    }
    vec![Line::from(vec![
        Span::raw(MODEL_INDENT),
        Span::styled(
            ellipsize(REVIEW_HOOKS_HINT, width_after(MODEL_INDENT, width)),
            style,
        ),
    ])]
}

/// Every section/item pair in display order.
fn flattened<'a>(page: &'a ReviewPage) -> Vec<(&'a ReviewSection, &'a ReviewItem)> {
    page.sections
        .iter()
        .flat_map(|section| section.items.iter().map(move |item| (section, item)))
        .collect()
}

/// The page at one rung of the ladder.
fn compose_page(
    page: &ReviewPage,
    position: Option<(usize, usize)>,
    rung: Rung,
    width: u16,
) -> Vec<Line<'static>> {
    let dim = Style::new().fg(model_meta_color());
    let mut lines = vec![model_rule(width)];
    if rung.show_title {
        lines.push(title_row(page, position, width));
        if rung.show_info {
            lines.extend(inset_wrapped(REVIEW_HOOKS_INFO, dim, width));
        }
    }

    if rung.limit.is_none() {
        if rung.show_title {
            lines.push(Line::default());
        }
        let mut index = 0;
        for (position, section) in page.sections.iter().enumerate() {
            if position > 0 {
                lines.push(Line::default());
            }
            lines.extend(section_heading(section, width));
            for item in &section.items {
                let highlighted = index == page.selected;
                let folded = rung.collapse && !highlighted;
                lines.push(item_title_row(item, highlighted, folded, width));
                if !folded {
                    lines.extend(item_body_rows(item, width));
                }
                index += 1;
            }
        }
        lines.push(Line::default());
    } else {
        let items = flattened(page);
        // An action row counts as one more item for the window's focus.
        let focus = page.selected.min(items.len().saturating_sub(1));
        let shown = rung.limit.unwrap_or(1);
        let (above, range, below) = list_window(items.len(), focus, shown);
        let mut window = Vec::new();
        for index in range {
            let (section, item) = items[index];
            let highlighted = index == page.selected;
            window.push(item_title_row(item, highlighted, !highlighted, width));
            if !highlighted {
                continue;
            }
            let mut rows = item_body_rows(item, width);
            if let Some(cap) = rung.cut {
                rows = truncated(rows, cap, width);
            } else {
                // Without headings the item has to name its file itself.
                let inset = detail_column();
                let mut source = vec![
                    Span::raw(" ".repeat(inset)),
                    Span::styled(REVIEW_FROM_PREFIX.to_string(), dim),
                ];
                source.extend(clip_to_room(
                    section_spans(section),
                    width,
                    inset + cols(REVIEW_FROM_PREFIX),
                ));
                rows.push(Line::from(source));
            }
            window.extend(rows);
        }
        if rung.show_title && shown < items.len() {
            // The list uses the reserved overflow pair under the title and
            // never puts it against a rule (`docs/ui/view-flow.md` *The frame
            // hugs its content*).
            lines.extend(model_compact_list(above, window, below, width));
        } else {
            if rung.show_title {
                lines.push(Line::default());
            }
            lines.extend(window);
            lines.push(Line::default());
        }
    }

    lines.extend(choice_rows(page, width));
    lines.push(Line::default());
    lines.extend(hint_rows(rung.whole_hint, width));
    lines.push(model_rule(width));
    lines
}

/// The framed page sized for a terminal `height` rows tall: the first rung of
/// the ladder whose page fits (`model_view::first_page_that_fits`'s rule).
/// Empty when no review is open.
#[must_use]
pub fn config_review_lines(app: &App, width: u16, height: u16) -> Vec<Line<'static>> {
    let Some(review) = &app.menus.config_review else {
        return Vec::new();
    };
    let Some(page) = review.pages.first() else {
        return Vec::new();
    };
    let position = (review.total > 1).then(|| (review.position(), review.total));
    let mut lines = Vec::new();
    for rung in rungs(page.item_count()) {
        lines = compose_page(page, position, rung, width);
        if lines.len() <= usize::from(height) {
            break;
        }
    }
    lines
}

/// The live-region height while the review is open; `None` when it is not.
/// The hooks menu's rule applies: the streaming strip keeps its rows above the
/// page, the body is the built line count, clamped to the terminal.
#[must_use]
pub fn config_review_height(app: &App, width: u16, term_height: u16) -> Option<u16> {
    app.menus.config_review.as_ref()?;
    let body =
        u16::try_from(config_review_lines(app, width, term_height).len()).unwrap_or(u16::MAX);
    Some(super::layout::view_height(app, width, body, term_height))
}

/// Paint the review into the live region in place of the composer,
/// bottom-anchored like every framed view (`docs/ui/view-flow.md`); its ladder
/// normally makes anchoring moot. Pure — `render_live` does the painting.
pub fn render_config_review(area: Rect, buf: &mut Buffer, app: &App) {
    super::view_flow::render_framed_tail(
        area,
        buf,
        config_review_lines(app, area.width, area.height),
    );
}
