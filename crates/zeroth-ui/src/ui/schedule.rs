//! The automation row: what a `/loop` or `/goal` is doing, and when the next
//! wakeup fires (`docs/ui/schedule.md`).
//!
//! ```text
//!   ⎿  ⟳ loop every 5m · next wakeup in 2m 31s · round 3 of 50
//! ```
//!
//! It exists because the frontend used to show **nothing**: a session could be
//! armed for a wakeup in fifty minutes and look exactly like an idle one, and a
//! cancelled loop was indistinguishable from one that never started (reported).
//! Automation the user cannot see is automation they cannot trust — and the
//! cancellation is only legible if the armed state was legible first.
//!
//! **Only in the live region**: a scheduled wakeup is a property of the session
//! in flight, like the status line. It never enters scrollback, Ctrl+O or the
//! rollout, so an ended loop leaves no frozen countdown behind.
//!
//! One row, ellipsized: a countdown that wraps to two rows jitters the strip
//! every second, and the leading clauses (`next wakeup in …`) are the ones
//! worth keeping — the tail (`round …`) goes first.

use zeroth_app::app::{App, MAX_GOAL_ROUNDS, MAX_LOOP_ROUNDS, ScheduleStatus};

use super::file_cell::gutter_row_spans;
use super::theme::*;
use super::wrap::cols;
use super::*;
use zeroth_state::i18n;

/// Rows the strip must reserve for [`schedule_lines`]: exactly one while
/// anything is scheduled, never zero-or-one guessed separately.
pub(super) fn schedule_rows(app: &App, _width: u16) -> u16 {
    u16::from(app.schedule().is_some())
}

/// The row itself, or nothing when no loop/goal is running.
pub(super) fn schedule_lines(app: &App, width: u16) -> Vec<Line<'static>> {
    let Some(state) = app.schedule() else {
        return Vec::new();
    };
    vec![schedule_line(state, width)]
}

/// Build the single row for `state`, clipped to `width`.
#[must_use]
pub fn schedule_line(state: &ScheduleStatus, width: u16) -> Line<'static> {
    let accent = Style::new().fg(status_color());
    let dim = Style::new().fg(menu_dim_color());
    let mark = Style::new().fg(status_detail_color());

    let mut spans: Vec<Span<'static>> = Vec::new();
    // The glyph says *what kind* of automation before the word does: a loop
    // re-arms itself, a goal walks to a finish line.
    let (glyph, tag) = if state.goal_round.is_some() {
        ("◎ ", i18n::ui::schedule_goal_tag())
    } else if state.loop_mode.is_some() {
        ("⟳ ", i18n::ui::schedule_loop_tag())
    } else {
        // A one-shot `schedule_wakeup` with no loop around it.
        ("⏱ ", i18n::ui::schedule_wakeup_tag())
    };
    spans.push(Span::styled(glyph.to_owned(), accent));
    spans.push(Span::styled(tag.to_owned(), accent));

    // Clause order is the degrade order: when the row is clipped it is cut from
    // the right, so the countdown comes first (it is why the row exists), then
    // the round, then the interval that produced the countdown.
    let mut clauses: Vec<String> = Vec::new();
    let bare_wakeup = state.loop_mode.is_none() && state.goal_round.is_none();
    if state.loop_mode.is_some() || bare_wakeup {
        clauses.push(match state.remaining {
            // Whole seconds: a countdown that reads `4m 44.626s` looks like a
            // stopwatch, and it changes every frame the row redraws.
            Some(left) => i18n::ui::schedule_next_wakeup(&format_timeout(
                left.as_secs().saturating_mul(1_000),
            )),
            // A dynamic loop between turns: the boundary has no timer to count
            // down, and inventing one would be worse than saying so.
            None => i18n::ui::schedule_waiting().to_owned(),
        });
        if state.loop_mode.is_some() {
            // `rounds` counts the wakeups already spent, and `on_loop_due` ticks
            // *before* dispatching — so the turn that is running right now is
            // round `rounds`. Not `rounds + 1`: the first round would read 2.
            let round = state.loop_rounds.clamp(1, MAX_LOOP_ROUNDS);
            clauses.push(i18n::ui::schedule_round(round, MAX_LOOP_ROUNDS));
        }
    }
    if let Some(round) = state.goal_round {
        clauses.push(i18n::ui::schedule_round(round, MAX_GOAL_ROUNDS));
    }
    if let Some(interval) = state.loop_interval_secs {
        // `format_timeout`, not `format_elapsed`: a whole number of minutes
        // reads "5m", not "5m 0s".
        clauses.push(i18n::ui::schedule_every(&format_timeout(
            interval.saturating_mul(1_000),
        )));
    }
    for clause in clauses {
        spans.push(Span::styled(" · ", mark));
        spans.push(Span::styled(clause, dim));
    }

    let budget = label_width(width);
    gutter_row_spans(0, clip(spans, budget))
}

/// Cut `line` to `budget` columns, ending in `…` when it did not fit.
///
/// Cuts at a span boundary and inside a span at a **character** boundary, so a
/// wide glyph is never sliced in half.
fn clip(spans: Vec<Span<'static>>, budget: u16) -> Vec<Span<'static>> {
    let budget = usize::from(budget.max(1));
    if spans
        .iter()
        .map(|span| cols(span.content.as_ref()))
        .sum::<usize>()
        <= budget
    {
        return spans;
    }
    let mut kept: Vec<Span<'static>> = Vec::new();
    let mut used = 0usize;
    // One column for the ellipsis itself.
    let room = budget.saturating_sub(1);
    for span in spans {
        let text = span.content.into_owned();
        let width = cols(&text);
        if used + width <= room {
            used += width;
            kept.push(Span::styled(text, span.style));
            continue;
        }
        let mut cut = String::new();
        for ch in text.chars() {
            let mut buf = [0u8; 4];
            let w = cols(ch.encode_utf8(&mut buf));
            if used + w > room {
                break;
            }
            used += w;
            cut.push(ch);
        }
        if !cut.is_empty() {
            kept.push(Span::styled(cut, span.style));
        }
        break;
    }
    kept.push(Span::styled(
        "…".to_owned(),
        Style::new().fg(menu_dim_color()),
    ));
    kept
}

/// Columns available beside the gutter: the terminal width minus `  ⎿  `,
/// at least one so the clipper never sees a zero budget.
fn label_width(width: u16) -> u16 {
    let gutter = cols(TOOL_RESULT_PREFIX);
    let free = usize::from(width).saturating_sub(gutter).max(1);
    u16::try_from(free).unwrap_or(u16::MAX)
}
