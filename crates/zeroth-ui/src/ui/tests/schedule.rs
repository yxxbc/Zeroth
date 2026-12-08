//! The automation row (`docs/ui/schedule.md`): what a `/loop` or `/goal` is
//! doing, how long until the armed wakeup, and how it degrades on a narrow
//! terminal.
//!
//! The bug this page exists for: the frontend showed **nothing**. A session
//! armed for a wakeup in fifty minutes, an idle one, and a cancelled one looked
//! identical — so the tests below pin the three states apart.

use super::*;
use crate::ui::schedule::{schedule_line, schedule_rows};
use zeroth_app::app::{GoalState, LoopMode, LoopState, ScheduleStatus};

/// A loop with `rounds` spent, fixed interval `interval`, `left` on the timer.
fn fixed_loop(interval: u64, rounds: usize, left: Option<u64>) -> ScheduleStatus {
    ScheduleStatus::from_state(
        Some(&LoopState {
            mode: LoopMode::Fixed,
            prompt: "check".into(),
            interval_secs: Some(interval),
            wakeup_called_this_turn: true,
            rounds,
        }),
        None,
        left.map(std::time::Duration::from_secs),
    )
    .expect("a running loop is shown")
}

/// The row's text at `width`, gutter trimmed.
fn row(state: &ScheduleStatus, width: u16) -> String {
    let line = schedule_line(state, width);
    plain(&line).trim_start().to_owned()
}

#[test]
fn a_fixed_loop_names_its_interval_the_countdown_and_the_round() {
    let line = row(&fixed_loop(300, 2, Some(151)), 100);
    assert!(line.contains("loop"), "{line}");
    assert!(line.contains("every 5m"), "{line}");
    assert!(line.contains("next wakeup in 2m 31s"), "{line}");
    assert!(line.contains("round 2 of 50"), "{line}");
}

#[test]
fn a_loop_without_an_armed_timer_says_it_is_waiting() {
    // A dynamic loop between turns: there is no deadline, and inventing a
    // countdown would be worse than admitting there is none.
    let state = ScheduleStatus::from_state(
        Some(&LoopState {
            mode: LoopMode::Dynamic,
            prompt: "check".into(),
            interval_secs: None,
            wakeup_called_this_turn: true,
            rounds: 4,
        }),
        None,
        None,
    )
    .expect("a running loop is shown");
    let line = row(&state, 100);
    assert!(line.contains("waiting for the next wakeup"), "{line}");
    assert!(!line.contains("next wakeup in"), "{line}");
    assert!(line.contains("round 4 of 50"), "{line}");
}

#[test]
fn the_first_round_reads_one_not_two() {
    // `rounds` ticks *before* the prompt is dispatched, so the turn running now
    // is round 1 — the row used to be off by one.
    let line = row(&fixed_loop(60, 1, Some(30)), 100);
    assert!(line.contains("round 1 of 50"), "{line}");
}

#[test]
fn a_goal_shows_its_round_and_never_a_countdown() {
    let state = ScheduleStatus::from_state(
        None,
        Some(&GoalState {
            objective: "ship it".into(),
            round: 3,
        }),
        // Even if the boundary hands over a leftover deadline, a goal has no
        // timer of its own — showing one would be a lie.
        Some(std::time::Duration::from_secs(42)),
    )
    .expect("a running goal is shown");
    let line = row(&state, 100);
    assert!(line.contains("goal"), "{line}");
    assert!(line.contains("round 3 of 20"), "{line}");
    assert!(!line.contains("next wakeup"), "{line}");
}

#[test]
fn nothing_is_scheduled_so_no_row_is_reserved() {
    assert!(ScheduleStatus::from_state(None, None, None).is_none());
    let app = App::new();
    assert_eq!(
        schedule_rows(&app, 80),
        0,
        "an idle session reserves nothing"
    );
    assert!(schedule_line(&fixed_loop(300, 1, Some(60)), 80).spans.len() > 1);
}

#[test]
fn a_narrow_terminal_keeps_the_countdown_and_drops_the_round() {
    // The countdown is why the row exists; the round is the first thing to go.
    let state = fixed_loop(300, 12, Some(151));
    for width in [30u16, 38] {
        let line = row(&state, width);
        assert!(line.ends_with('…'), "width {width} truncated: {line:?}");
        assert!(
            line.contains("next wakeup in"),
            "width {width} kept the countdown: {line:?}"
        );
        assert!(
            !line.contains("round"),
            "width {width} dropped the round: {line:?}"
        );
    }
    // 再宽一点，round 开始进来——但仍然是因为倒计时先占位。
    let wide = row(&state, 46);
    assert!(wide.contains("next wakeup in 2m 31s"), "{wide}");
    assert!(wide.ends_with('…'), "{wide}");
    // 极窄时连倒计时都只剩开头，但仍然是它在前面——不是先被 `every 5m` 占掉。
    for width in [20u16, 24] {
        let line = row(&state, width);
        assert!(line.ends_with('…'), "width {width} truncated: {line:?}");
        assert!(!line.contains("round"), "width {width}: {line:?}");
        assert!(!line.contains("every"), "width {width}: {line:?}");
        assert!(line.contains("next"), "width {width}: {line:?}");
    }
}

#[test]
fn the_row_is_dim_and_its_tag_is_lit() {
    let line = schedule_line(&fixed_loop(300, 1, Some(60)), 100);
    // The gutter plus a lit tag and dim clauses: at least three spans, and the
    // tag is not the same colour as the details.
    let lit = line
        .spans
        .iter()
        .find(|span| span.content.contains("loop"))
        .expect("the tag is its own span");
    let dim = line
        .spans
        .iter()
        .find(|span| span.content.contains("next wakeup"))
        .expect("the clause is its own span");
    assert_ne!(
        lit.style.fg, dim.style.fg,
        "the tag stands apart from the details"
    );
}

#[test]
fn the_row_takes_one_line_from_the_strip() {
    // Geometry: an armed loop reserves exactly one hang row, and the preview
    // budget pays for it — the two must agree or the composer jumps.
    let mut app = App::new();
    let before = crate::ui::layout::hang_rows(&app, 80);
    app.panels.active_loop = Some(LoopState {
        mode: LoopMode::Fixed,
        prompt: "check".into(),
        interval_secs: Some(300),
        wakeup_called_this_turn: true,
        rounds: 1,
    });
    app.refresh_schedule_view(Some(std::time::Duration::from_secs(120)));
    let after = crate::ui::layout::hang_rows(&app, 80);
    assert_eq!(after, before + 1, "one row, no more");

    // Cancelled by the model: the row and its reservation both go.
    app.panels.active_loop = None;
    app.refresh_schedule_view(None);
    assert_eq!(crate::ui::layout::hang_rows(&app, 80), before);
}

#[test]
fn a_bare_wakeup_without_a_loop_is_shown_on_its_own() {
    // `schedule_wakeup` can arm one shot with no `/loop` around it. That timer
    // used to be invisible too, so it gets its own tag and its own row.
    let state = ScheduleStatus::from_state(None, None, Some(std::time::Duration::from_secs(600)))
        .expect("a bare wakeup is shown");
    let line = row(&state, 100);
    assert!(line.contains("wakeup"), "{line}");
    assert!(line.contains("next wakeup in 10m"), "{line}");
    assert!(!line.contains("round"), "a one-shot has no rounds: {line}");
    assert!(
        !line.contains("every"),
        "a one-shot has no interval: {line}"
    );
}
