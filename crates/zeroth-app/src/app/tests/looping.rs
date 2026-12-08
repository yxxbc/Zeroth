//! 自动化行的状态（`docs/ui/schedule.md`）：`/loop`、`/goal` 在条带上怎么被
//! 呈现，以及"取消"之后它确实消失。
//!
//! 这一页存在的理由：前端**什么都不显示**。一个五十分钟后才唤醒的会话、一个
//! 空闲会话、一个已经被取消的会话，在屏幕上长得一模一样。

use super::*;
use crate::app::{GoalState, LoopMode, LoopState};

fn fixed_loop(rounds: usize) -> LoopState {
    LoopState {
        mode: LoopMode::Fixed,
        prompt: "check the build".into(),
        interval_secs: Some(300),
        wakeup_called_this_turn: false,
        rounds,
    }
}

#[test]
fn nothing_scheduled_means_nothing_to_show() {
    let mut app = App::new();
    app.refresh_schedule_view(None);
    assert!(app.schedule().is_none());
}

#[test]
fn an_armed_loop_carries_the_countdown_the_round_and_the_interval() {
    let mut app = App::new();
    app.panels.active_loop = Some(fixed_loop(3));
    app.refresh_schedule_view(Some(std::time::Duration::from_secs(90)));
    let view = app.schedule().expect("a running loop is shown");
    assert_eq!(view.loop_mode, Some(LoopMode::Fixed));
    assert_eq!(view.loop_rounds, 3);
    assert_eq!(view.loop_interval_secs, Some(300));
    assert_eq!(view.remaining, Some(std::time::Duration::from_secs(90)));
    assert_eq!(view.goal_round, None);
}

#[test]
fn a_goal_never_borrows_a_countdown() {
    // 目标没有自己的定时器：边界即使还拿着上一轮的值，也不该把它安到目标头上。
    let mut app = App::new();
    app.panels.active_goal = Some(GoalState {
        objective: "ship it".into(),
        round: 4,
    });
    app.refresh_schedule_view(Some(std::time::Duration::from_secs(42)));
    let view = app.schedule().expect("a running goal is shown");
    assert_eq!(view.goal_round, Some(4));
    assert_eq!(view.remaining, None, "a goal arms no wakeup");
    assert_eq!(view.loop_mode, None);
}

#[test]
fn cancelling_the_loop_clears_the_row_on_the_next_frame() {
    // "取消"就是模型调 `schedule_wakeup(stop=true)`：下一帧边界交回 None，行
    // 随之消失——这是用户能看见"它真的停了"的唯一方式。
    let mut app = App::new();
    app.panels.active_loop = Some(fixed_loop(1));
    app.refresh_schedule_view(Some(std::time::Duration::from_secs(30)));
    assert!(app.schedule().is_some());

    app.panels.active_loop = None;
    app.refresh_schedule_view(None);
    assert!(
        app.schedule().is_none(),
        "a stopped loop leaves nothing behind"
    );
}

#[test]
fn a_finished_round_keeps_the_row_alive_until_the_loop_ends() {
    // 每轮跑完还要排下一次唤醒：行必须一直在，不能回合结束就闪一下。
    let mut app = App::new();
    app.panels.active_loop = Some(fixed_loop(2));
    app.refresh_schedule_view(None);
    assert_eq!(
        app.schedule().map(|view| view.remaining),
        Some(None),
        "still shown, just without a timer between turns"
    );
}

#[test]
fn a_bare_wakeup_is_not_dropped() {
    // 没有 `/loop` 的一次性唤醒也是定时器：它必须出现在条带上，否则它跟
    // "什么都没排" 在屏幕上一模一样。
    let mut app = App::new();
    app.refresh_schedule_view(Some(std::time::Duration::from_secs(120)));
    let view = app.schedule().expect("a bare wakeup is shown");
    assert_eq!(view.loop_mode, None);
    assert_eq!(view.goal_round, None);
    assert_eq!(view.remaining, Some(std::time::Duration::from_secs(120)));
}
