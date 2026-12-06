//! Inline background-shell manager band, reached with ↓.
//! Product notes live in `docs/tools/background.md`.

use super::model_view::model_rule;
use super::theme::*;
use super::wrap::{cols, truncate_cols, wrap_output};
use super::*;

/// A dim, `BG_INDENT`-inset line for the ↓ band, clipped to the width.
fn dim_inset(text: &str, width: u16) -> Line<'static> {
    inset(text, Style::new().fg(bg_dim_color()), width)
}

/// An inset line in `style`, clipped to the width.
fn inset(text: &str, style: Style, width: u16) -> Line<'static> {
    let room = (width as usize).saturating_sub(cols(BG_INDENT)).max(1);
    Line::from(vec![
        Span::raw(BG_INDENT),
        Span::styled(truncate_cols(text, room), style),
    ])
}

/// Page heading in the shared title dress
/// ([`page_title_line`](super::header::page_title_line)) — the first row the
/// eye lands on, answering "where am I?".
fn page_heading(text: &str, width: u16) -> Line<'static> {
    super::header::page_title_line(text, width)
}

/// A shell row in the manager list: `❯ {command} (running)`. The selected row
/// is drawn in the palette accent, marker and text alike; the rest stay dim,
/// matching the slash-command palette's colour-only selection.
fn selection_row(shell: &BackgroundShell, selected: bool, width: u16) -> Line<'static> {
    let (marker, tone) = if selected {
        (BG_MARKER, bg_selected_color())
    } else {
        ("  ", bg_dim_color())
    };
    let style = Style::new().fg(tone);
    let reserved = cols(BG_INDENT) + cols(BG_MARKER) + cols(bg_row_suffix());
    let room = (width as usize).saturating_sub(reserved).max(1);
    Line::from(vec![
        Span::raw(BG_INDENT),
        Span::styled(marker.to_string(), style),
        Span::styled(truncate_cols(&shell.command, room), style),
        Span::styled(bg_row_suffix().to_string(), style),
    ])
}

/// The selectable rows visible through the list window.
fn window_rows(shells: &[BackgroundShell], selected: usize, width: u16) -> Vec<Line<'static>> {
    let selected = selected.min(shells.len().saturating_sub(1));
    let start = menu_window(shells.len(), selected, BG_MENU_MAX_ROWS);
    let stop = (start + BG_MENU_MAX_ROWS).min(shells.len());
    shells[start..stop]
        .iter()
        .enumerate()
        .map(|(offset, shell)| selection_row(shell, start + offset == selected, width))
        .collect()
}

/// The list page (or its empty state): title, active count, the windowed
/// selectable rows and the key hints, framed by the picker rules. See
/// `docs/tools/background.md`.
fn list_page(app: &App, selected: usize, width: u16) -> Vec<Line<'static>> {
    let shells = app.background();
    let mut lines = vec![model_rule(width), page_heading(bg_title(), width)];
    if shells.is_empty() {
        lines.extend([
            Line::default(),
            dim_inset(bg_empty(), width),
            Line::default(),
            dim_inset(bg_empty_hints(), width),
        ]);
    } else {
        lines.push(dim_inset(&bg_active_shells(shells.len()), width));
        lines.push(Line::default());
        lines.extend(window_rows(shells, selected, width));
        lines.push(Line::default());
        lines.push(dim_inset(bg_list_hints(), width));
    }
    lines.push(model_rule(width));
    lines
}

/// One label/value field row of the details page.
fn field_row(label: &str, text: &str, width: u16, dim: Style, value: Style) -> Line<'static> {
    let room = (width as usize)
        .saturating_sub(cols(BG_INDENT) + cols(label))
        .max(1);
    Line::from(vec![
        Span::raw(BG_INDENT),
        Span::styled(label.to_string(), dim),
        Span::styled(truncate_cols(text, room), value),
    ])
}

/// The command field, word-wrapped across rows so a long command is never
/// truncated away. The label leads the first row; continuation rows align
/// under the value column, and `wrap_output` keeps the command's own spacing.
fn command_field(command: &str, width: u16, dim: Style, value: Style) -> Vec<Line<'static>> {
    let room = (width as usize)
        .saturating_sub(cols(BG_INDENT) + cols(bg_field_command()))
        .max(1);
    let rows = wrap_output(command, u16::try_from(room).unwrap_or(u16::MAX));
    if rows.is_empty() {
        return vec![field_row(bg_field_command(), "", width, dim, value)];
    }
    let label_pad = format!("{BG_INDENT}{}", " ".repeat(cols(bg_field_command())));
    rows.into_iter()
        .enumerate()
        .map(|(index, row)| {
            if index == 0 {
                Line::from(vec![
                    Span::raw(BG_INDENT),
                    Span::styled(bg_field_command().to_string(), dim),
                    Span::styled(row, value),
                ])
            } else {
                Line::from(vec![Span::raw(label_pad.clone()), Span::styled(row, value)])
            }
        })
        .collect()
}

/// The non-empty set of output lines, ignoring a trailing newline.
fn output_rows(output: &str) -> Vec<&str> {
    let trimmed = output.trim_end_matches('\n');
    if trimmed.is_empty() {
        Vec::new()
    } else {
        trimmed.split('\n').collect()
    }
}

/// The rounded output box tailing the last `BG_OUTPUT_ROWS` lines of the live
/// output, with blank padding rows below.
fn output_box(output: &str, width: u16, dim: Style, body: Style) -> Vec<Line<'static>> {
    let box_width = (width as usize).saturating_sub(cols(BG_INDENT) + 2).max(6);
    let inner = box_width - 2; // without the │ borders
    let text_room = inner.saturating_sub(2).max(1); // without one space per side
    let horizontal = "─".repeat(inner);

    let mut lines = vec![Line::from(vec![
        Span::raw(BG_INDENT),
        Span::styled(format!("╭{horizontal}╮"), dim),
    ])];
    let all = output_rows(output);
    let shown = all.len().min(BG_OUTPUT_ROWS);
    let tail = &all[all.len() - shown..];
    for index in 0..BG_OUTPUT_ROWS {
        let text = tail.get(index).copied().unwrap_or("");
        let clipped = truncate_cols(text, text_room);
        let pad = " ".repeat(text_room.saturating_sub(cols(&clipped)));
        lines.push(Line::from(vec![
            Span::raw(BG_INDENT),
            Span::styled("│ ".to_string(), dim),
            Span::styled(clipped, body),
            Span::raw(pad),
            Span::styled(" │".to_string(), dim),
        ]));
    }
    lines.push(Line::from(vec![
        Span::raw(BG_INDENT),
        Span::styled(format!("╰{horizontal}╯"), dim),
    ]));
    lines
}

/// The details page for one shell: status, runtime (humanized via
/// [`format_elapsed`]), origin and command fields; a subagent-launched shell
/// also shows `From: {type} agent`. The rounded output box tails the live
/// output, followed by a `Showing N lines` caption and the key hints. See
/// `docs/tools/background.md`.
fn details_page(shell: &BackgroundShell, width: u16) -> Vec<Line<'static>> {
    let dim = Style::new().fg(bg_dim_color());
    let value = Style::new().fg(ai_color());
    let mut lines = vec![
        model_rule(width),
        page_heading(bg_details_title(), width),
        Line::default(),
        field_row(bg_field_status(), bg_status_running(), width, dim, value),
        field_row(
            bg_field_runtime(),
            &format_elapsed(shell.runtime.as_secs()),
            width,
            dim,
            value,
        ),
    ];
    if let Some(origin) = &shell.origin {
        lines.push(field_row(
            bg_field_from(),
            &format!("{} agent", origin.agent_type),
            width,
            dim,
            value,
        ));
    }
    lines.extend(command_field(&shell.command, width, dim, value));
    lines.push(Line::default());
    lines.push(dim_inset(bg_output_label(), width));
    lines.extend(output_box(
        &shell.output,
        width,
        dim,
        Style::new().fg(tool_output_color()),
    ));
    let shown = output_rows(&shell.output).len().min(BG_OUTPUT_ROWS);
    lines.push(dim_inset(&bg_showing_lines(shown), width));
    lines.push(Line::default());
    lines.push(dim_inset(bg_details_hints(), width));
    lines.push(model_rule(width));
    lines
}

/// Every line of the open ↓ manager band, top rule to bottom rule — the one
/// source [`render_background_view`] paints and [`background_view_height`]
/// counts (rows never wrap, so the count is width-independent). Empty while
/// the band is closed. See `docs/tools/background.md`.
#[must_use]
pub fn background_view_lines(app: &App, width: u16) -> Vec<Line<'static>> {
    match &app.panels.background_view {
        None => Vec::new(),
        Some(BackgroundView::List { selected }) => list_page(app, *selected, width),
        Some(BackgroundView::Details { id }) => match app.background_shell(id) {
            Some(shell) => details_page(shell, width),
            // Defensive fallback: `bg_exited` retargets the view, so a missing
            // shell here just means showing the list.
            None => list_page(app, 0, width),
        },
    }
}

/// Render the inline ↓ background manager band into the live region, in place
/// of the composer — the `/model` picker pattern. Pure; `render_live` paints
/// the result. See `docs/tools/background.md`.
pub fn render_background_view(area: Rect, buf: &mut Buffer, app: &App) {
    // Bottom anchoring keeps the interactive tail visible when the terminal
    // is short, and the rows anchoring skips flow into real scrollback like
    // every other framed view — without it the details page's top rule, title
    // and fields vanished into no buffer and the conversation ran into a
    // headless box (`docs/ui/view-flow.md`). The details page live-tails a
    // running shell, so its flow is signed on the shell (`FlowSign::Frozen`)
    // rather than on its rows: the flowed top freezes in scrollback instead of
    // purge-rebuilding the screen each tick.
    super::view_flow::render_framed_tail(area, buf, background_view_lines(app, area.width));
}
