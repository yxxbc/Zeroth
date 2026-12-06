//! The read-only `/export` page and the plain-text export it hands back.
//! See `docs/ui/export.md`.
//!
//! Presentation follows the `/donate` page: family rules, a two-column inset,
//! the `❯` marker on the highlighted row and a dim hint. The two export
//! targets sit in a list; the one about to be chosen gets its description
//! underneath, `/settings`-style, so rows stay readable in a glance and each
//! row's effect is explained exactly once.
//! [`export_view_lines`] assembles the framed body one line at a time, which
//! makes the height fall out naturally as `lines.len()`.
//!
//! [`export_text`] covers the other direction: whatever the Ctrl+O view shows
//! on screen (built by the same walk) becomes plain text at the requested
//! width. Styles are stripped and nothing else changes, so the result matches
//! what the terminal displayed.

use super::model_view::{model_placeholder_row, model_rule, model_wrapped_rows};
use super::theme::*;
use super::transcript::{agent_transcript_lines, transcript_lines};
use super::wrap::{clamp_spans, cols, ellipsize};
use super::*;

use zeroth_app::app::ExportTarget;

/// The page title (`Export conversation`) drawn in the usual title dress.
fn title_line(width: u16) -> Line<'static> {
    super::header::page_title_line(EXPORT_TITLE, width)
}

/// The four styles a target row can use, chosen by whether it is current.
struct RowDress {
    marker: &'static str,
    marker_style: Style,
    number_style: Style,
    label_style: Style,
}

fn row_dress(selected: bool) -> RowDress {
    if !selected {
        return RowDress {
            marker: "  ",
            marker_style: Style::default(),
            number_style: Style::new().fg(model_meta_color()),
            label_style: Style::new().fg(model_id_color()),
        };
    }
    let accent = Style::new().fg(model_selected_color());
    RowDress {
        marker: HOOKS_MARKER,
        marker_style: accent,
        number_style: accent,
        label_style: accent.add_modifier(Modifier::BOLD),
    }
}

/// One row of the target list: `{marker}{n}. {label}`. The marker, number and
/// label all take the accent while the row is highlighted; otherwise the
/// marker is blank and the rest uses muted ink. No trailing text: the row's
/// effect is described below the list.
fn target_line(index: usize, target: ExportTarget, selected: bool, width: u16) -> Line<'static> {
    let dress = row_dress(selected);
    let number = format!("{}. ", index + 1);
    let prefix_width = cols(MODEL_INDENT) + cols(dress.marker) + cols(&number);
    let label_room = (width as usize).saturating_sub(prefix_width);
    let cells = [
        Span::raw(MODEL_INDENT),
        Span::styled(dress.marker.to_string(), dress.marker_style),
        Span::styled(number, dress.number_style),
        Span::styled(ellipsize(target.label(), label_room), dress.label_style),
    ];
    clamp_spans(cells.to_vec(), width as usize)
}

/// Text for the highlighted target: for the clipboard, where the text lands;
/// for the file, its shape and destination directory. The directory is the
/// session cwd that the footer already shows, so the destination is known
/// before the file exists. Falls back to [`EXPORT_FILE_DESC_DIR_FALLBACK`]
/// while the boundary has not supplied one yet.
fn description(app: &App, target: ExportTarget) -> String {
    if target == ExportTarget::Clipboard {
        return EXPORT_CLIPBOARD_DESC.to_string();
    }
    let session = app.host.session.as_ref();
    let dir = session.map_or(EXPORT_FILE_DESC_DIR_FALLBACK, |s| s.cwd.as_str());
    format!("{EXPORT_FILE_DESC_PREFIX}{dir}.")
}

/// Assemble the whole framed page: top rule, title, dim blurb, the target
/// rows, the description of the highlighted target, the key hint and a
/// closing rule. Blocks are joined with exactly one blank line, following the
/// `/login` page rule: blank rows never stack and never touch a rule
/// (`docs/ui/view-flow.md`, *The frame hugs its content*). Both
/// [`render_export_picker`] (which paints bottom-anchored) and
/// `export_menu_rows` derive their answer from this list, so the reserved
/// height always equals the painted rows. An empty vector means the page is
/// closed.
#[must_use]
pub fn export_view_lines(app: &App, width: u16) -> Vec<Line<'static>> {
    let Some(picker) = app.menus.export_picker.as_ref() else {
        return Vec::new();
    };
    let selected = picker.selected;
    let mut rows: Vec<Line<'static>> = Vec::with_capacity(ExportTarget::ALL.len());
    for (index, target) in ExportTarget::ALL.iter().enumerate() {
        rows.push(target_line(index, *target, index == selected, width));
    }
    let highlighted = ExportTarget::ALL
        .get(selected)
        .copied()
        .unwrap_or(ExportTarget::Clipboard);
    let hint = model_placeholder_row(EXPORT_HINT, model_meta_color(), width);
    let blocks = [
        vec![title_line(width)],
        model_wrapped_rows(EXPORT_BLURB, model_meta_color(), width),
        rows,
        model_wrapped_rows(&description(app, highlighted), model_meta_color(), width),
        vec![hint],
    ];

    let mut page = vec![model_rule(width)];
    let mut opened = false;
    for block in blocks {
        if block.is_empty() {
            continue;
        }
        if opened {
            page.push(Line::default());
        }
        page.extend(block);
        opened = true;
    }
    page.push(model_rule(width));
    page
}

/// How many rows the page's own frame takes: the line count of
/// [`export_view_lines`]. Used by [`export_picker_height`] for the space
/// reserved under the strip, and by [`render_live`] for
/// [`render_export_picker`].
pub(super) fn export_menu_rows(app: &App, width: u16) -> u16 {
    u16::try_from(export_view_lines(app, width).len()).unwrap_or(u16::MAX)
}

/// Inline live-region height while `/export` is open; `None` when it is not,
/// letting the caller fall back to [`live_height`]. As with the sibling
/// pickers it takes the composer's place and nothing else's: the streaming
/// strip above keeps its rows, so opening `/export` mid-turn does not hide
/// the running turn. Limited by the terminal height.
#[must_use]
pub fn export_picker_height(app: &App, width: u16, term_height: u16) -> Option<u16> {
    if app.menus.export_picker.is_none() {
        return None;
    }
    let rows = export_menu_rows(app, width);
    Some(super::layout::view_height(app, width, rows, term_height))
}

/// Paint the inline `/export` page into the live region in the composer's
/// place: title, blurb, both rows, description and hint between the family's
/// rules, anchored at the bottom. If the area is squeezed, the rows, hint and
/// closing rule stay visible while the skipped top scrolls into scrollback
/// (`docs/ui/view-flow.md`). Pure; `render_live` does the painting. See
/// `docs/ui/export.md`.
pub fn render_export_picker(area: Rect, buf: &mut Buffer, app: &App) {
    super::view_flow::render_framed_tail(area, buf, export_view_lines(app, area.width));
}

/// The conversation currently on screen as plain text, `width` columns wide:
/// the Ctrl+O page's own rows from top to bottom. That starts with the
/// startup banner (mascot beside `Zeroth (v…)`, the cwd, and the
/// `/ commands   @ files   ? shortcuts` hint) and continues with every
/// message and every tool call's full output in order, including the live
/// tail mid-turn. Inside a subagent session view it is that agent's
/// transcript, otherwise the main one (the `/copy` rule). Styles are dropped;
/// each row loses any padding it carries on screen (a full-width user bubble,
/// a right-aligned stamp, the banner's padded rows). Trailing blank rows are
/// discarded and the text ends with exactly one newline. An empty
/// conversation is never exported, so the pager's `Nothing here yet.`
/// placeholder is unreachable.
#[must_use]
pub fn export_text(app: &App, width: u16) -> String {
    let shown = agent_transcript_lines(app, width).unwrap_or_else(|| transcript_lines(app, width));
    let rows: Vec<String> = shown
        .iter()
        .map(|line| {
            let joined: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
            joined.trim_end().to_string()
        })
        .collect();
    let Some(last) = rows.iter().rposition(|row| !row.is_empty()) else {
        return String::new();
    };
    let mut text = rows[..=last].join("\n");
    text.push('\n');
    text
}
