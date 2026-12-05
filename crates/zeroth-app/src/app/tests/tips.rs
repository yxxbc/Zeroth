//! spinner 旁的提示条怎么轮换（`docs/ui/tips.md`）：回合何时画出提示、
//! 画哪一条，以及所有让这一行（和游标）保持不动的条件。

use super::*;
use crate::tips::{TIP_DELAY, TIP_ROTATION, TIPS};
use zeroth_state::tasks::TaskStore;

const SECOND: Duration = Duration::from_secs(1);

/// 边界层已把提示游标播种到 `next` 的新 App。
fn seeded(next: usize) -> App {
    let mut app = App::new();
    app.seed_tips(next);
    app
}

/// 按主循环的方式开一个回合：先记用户消息，再开始流式输出。
fn begin_turn(app: &mut App) {
    app.record_user_message("go");
    app.begin_stream();
}

/// 按 `StreamDone` 的方式收尾。
fn end_turn(app: &mut App) {
    app.finish_stream();
    app.end_turn(12);
}

/// 让状态行的时钟走到 `elapsed`，然后读当前显示的提示。
fn tip_at(app: &mut App, elapsed: Duration) -> Option<&'static str> {
    app.set_status_times(elapsed, None);
    app.tip()
}

#[test]
fn no_tip_shows_until_the_boundary_seeds_the_walk() {
    // 单元测试的默认值：与页脚的会话信息一样，游标由边界层注入，因此每个
    // 跑过三秒的回合都保留原本就有的那一条提示。
    let mut app = App::new();
    begin_turn(&mut app);
    app.set_status_times(TIP_DELAY * 4, None);
    assert_eq!(app.tip(), None);
    assert_eq!(app.tip_cursor(), None);
}

#[test]
fn no_tip_shows_before_the_delay() {
    let mut app = seeded(0);
    begin_turn(&mut app);
    app.set_status_times(TIP_DELAY - Duration::from_millis(1), None);
    assert_eq!(app.tip(), None);
    assert_eq!(app.tip_cursor(), Some(0), "nothing was drawn");
}

#[test]
fn the_tip_appears_at_the_delay_and_moves_the_cursor_on() {
    let mut app = seeded(4);
    begin_turn(&mut app);
    assert_eq!(tip_at(&mut app, TIP_DELAY), Some(TIPS[4]));
    assert_eq!(app.tip_cursor(), Some(5));
}

#[test]
fn a_seeded_cursor_past_the_catalog_lands_on_a_tip() {
    // `tips.json` 是按更长的目录写的。
    let mut app = seeded(TIPS.len() + 2);
    begin_turn(&mut app);
    assert_eq!(tip_at(&mut app, TIP_DELAY), Some(TIPS[2]));
    assert_eq!(app.tip_cursor(), Some(3));
}

#[test]
fn the_cursor_wraps_at_the_end_of_the_catalog() {
    let last = TIPS.len() - 1;
    let mut app = seeded(last);
    begin_turn(&mut app);
    assert_eq!(tip_at(&mut app, TIP_DELAY), Some(TIPS[last]));
    assert_eq!(app.tip_cursor(), Some(0));
}

#[test]
fn a_turn_keeps_its_tip_until_the_rotation_draws_the_next() {
    let mut app = seeded(0);
    begin_turn(&mut app);
    assert_eq!(tip_at(&mut app, TIP_DELAY), Some(TIPS[0]));
    // 这一行的每一帧都保留第一次画出的提示，不再画新的。
    app.set_status_times(TIP_DELAY + SECOND * 90, None);
    assert_eq!(app.tip(), Some(TIPS[0]));
    assert_eq!(app.tip_cursor(), Some(1));
    // 出现之后满一个轮换周期，下一条才会接替。
    app.set_status_times(TIP_DELAY + TIP_ROTATION, None);
    assert_eq!(app.tip(), Some(TIPS[1]));
    assert_eq!(app.tip_cursor(), Some(2));
}

#[test]
fn the_next_turn_opens_on_the_next_tip() {
    let mut app = seeded(0);
    begin_turn(&mut app);
    assert_eq!(tip_at(&mut app, TIP_DELAY), Some(TIPS[0]));
    end_turn(&mut app);
    assert_eq!(app.tip(), None, "the row goes with the turn");
    begin_turn(&mut app);
    assert_eq!(app.tip(), None, "a new turn waits out the delay again");
    assert_eq!(tip_at(&mut app, TIP_DELAY), Some(TIPS[1]));
}

#[test]
fn a_turn_that_ends_before_the_delay_leaves_the_cursor_alone() {
    // 一连串很快的回答不该在没人看见的情况下耗尽整个目录。
    let mut app = seeded(3);
    begin_turn(&mut app);
    app.set_status_times(SECOND, None);
    end_turn(&mut app);
    assert_eq!(app.tip_cursor(), Some(3));
    begin_turn(&mut app);
    assert_eq!(tip_at(&mut app, TIP_DELAY), Some(TIPS[3]));
}

#[test]
fn no_tip_hangs_under_a_status_line_waiting_for_the_connection() {
    // 主机离线时，状态行下面那一格是 `No connection to …` 提示
    // （docs/providers/offline.md）；旁边再挂一条快捷键提示只会添乱，
    // 所以提示先躲开，等请求通了再原样回来 —— 还是同一条，游标不前进。
    let mut app = seeded(2);
    begin_turn(&mut app);
    assert_eq!(tip_at(&mut app, TIP_DELAY), Some(TIPS[2]));
    app.set_offline("api.venice.ai", 1);
    assert_eq!(app.tip(), None, "the outage row takes the slot");
    assert_eq!(app.tip_cursor(), Some(3), "nothing more was drawn");
    app.push_chunk("back");
    assert_eq!(app.tip(), Some(TIPS[2]), "the same tip returns");
}

#[test]
fn show_tips_off_hides_the_row_and_holds_the_cursor() {
    let mut app = seeded(0);
    app.settings_mut().tips = false;
    begin_turn(&mut app);
    app.set_status_times(TIP_DELAY * 4, None);
    assert_eq!(app.tip(), None);
    assert_eq!(app.tip_cursor(), Some(0));
}

#[test]
fn a_hidden_tip_comes_back_as_the_same_tip() {
    let mut app = seeded(0);
    begin_turn(&mut app);
    assert_eq!(tip_at(&mut app, TIP_DELAY), Some(TIPS[0]));
    // 回合中途关掉：立刻消失，不等下一帧的时钟。
    app.settings_mut().tips = false;
    assert_eq!(app.tip(), None);
    app.set_status_times(TIP_DELAY + SECOND * 10, None);
    // …同一格还没轮换就重新打开：仍是它已经画过的那条，而不是下一条。
    app.settings_mut().tips = true;
    app.set_status_times(TIP_DELAY + SECOND * 20, None);
    assert_eq!(app.tip(), Some(TIPS[0]));
    assert_eq!(app.tip_cursor(), Some(1));
}

#[test]
fn a_slot_first_seen_late_draws_the_cursors_tip() {
    // 回合开始后前几次轮换都被藏起来，它第一次显示的仍是游标处的下一条 ——
    // 没有任何提示在没被看见的情况下被跳过。
    let mut app = seeded(0);
    app.settings_mut().tips = false;
    begin_turn(&mut app);
    app.set_status_times(TIP_DELAY + TIP_ROTATION * 2, None);
    app.settings_mut().tips = true;
    app.set_status_times(TIP_DELAY + TIP_ROTATION * 2 + SECOND, None);
    assert_eq!(app.tip(), Some(TIPS[0]));
    assert_eq!(app.tip_cursor(), Some(1));
}

#[test]
fn the_task_checklist_takes_the_tips_slot() {
    // 计划挂在 spinner 旁边，而不是放在提示行：它更有用。
    let mut app = seeded(0);
    begin_turn(&mut app);
    let mut store = TaskStore::new();
    store
        .run_create(r#"{"subject": "Write tests", "description": "d"}"#)
        .expect("create succeeds");
    app.record_task_call(
        "TaskCreate",
        "Write tests",
        "{}",
        "Task #1 created successfully: Write tests",
        true,
        store,
    );
    app.set_status_times(TIP_DELAY * 4, None);
    assert_eq!(app.tip(), None);
    assert_eq!(app.tip_cursor(), Some(0), "an unseen tip is not spent");
}

#[test]
fn a_shell_turn_shows_no_tip() {
    // `!` 回合没有状态行可挂。
    let mut app = seeded(0);
    app.begin_shell("sleep 10");
    app.set_status_times(TIP_DELAY * 4, None);
    assert_eq!(app.tip(), None);
    assert_eq!(app.tip_cursor(), Some(0));
}

#[test]
fn an_agent_session_view_shows_no_tip() {
    // 它的状态行属于子代理。
    let mut app = seeded(0);
    begin_turn(&mut app);
    app.start_agent_group(false, &agent_specs(false));
    app.open_agent_view("a1");
    app.set_status_times(TIP_DELAY * 4, None);
    assert_eq!(app.tip(), None);
    assert_eq!(app.tip_cursor(), Some(0));
}

#[test]
fn a_compact_turn_shows_a_tip() {
    // 摘要可能要花一阵，而它的状态行就是普通状态行。
    let mut app = seeded(6);
    app.begin_compact(false);
    assert_eq!(tip_at(&mut app, TIP_DELAY), Some(TIPS[6]));
}

#[test]
fn a_modal_prompt_holds_the_tip_back_until_it_closes() {
    // 权限询问替换整个实时区域，提示条也在内：在它下面画出的提示会白白
    // 被消耗掉，从头到尾没人看见。
    let mut app = seeded(0);
    begin_turn(&mut app);
    app.open_permission(zeroth_kernel::permission::PermissionRequest {
        call_id: None,
        id: "p1".to_string(),
        kind: zeroth_kernel::permission::PermissionKind::Write,
        target: "hello.py".to_string(),
        body: String::new(),
        detail: None,
        agent: None,
        agent_id: None,
    });
    app.set_status_times(TIP_DELAY * 4, None);
    assert_eq!(app.tip(), None);
    assert_eq!(app.tip_cursor(), Some(0), "nothing was on screen to see");
    // 回答之后，下一帧才画出被拦下的提示。
    app.on_key(key(KeyCode::Enter));
    assert!(!app.modal_open());
    app.set_status_times(TIP_DELAY * 4 + SECOND, None);
    assert_eq!(app.tip(), Some(TIPS[0]));
    assert_eq!(app.tip_cursor(), Some(1));
}

#[test]
fn an_overlay_holds_the_tip_back_until_the_conversation_returns() {
    // Ctrl+O 与 Ctrl+D 在备用屏上盖住内联区域。
    let mut app = seeded(0);
    begin_turn(&mut app);
    app.nav.view = View::ToolOutput;
    app.set_status_times(TIP_DELAY * 4, None);
    assert_eq!(app.tip(), None);
    assert_eq!(app.tip_cursor(), Some(0));
    app.nav.view = View::Conversation;
    app.set_status_times(TIP_DELAY * 4 + SECOND, None);
    assert_eq!(app.tip(), Some(TIPS[0]));
    assert_eq!(app.tip_cursor(), Some(1));
}

#[test]
fn every_command_a_tip_names_is_in_the_palette() {
    for tip in zeroth_model::tips::TIPS {
        for token in tip.split_whitespace() {
            let Some(name) = token.strip_prefix('/') else {
                continue;
            };
            let name = name.trim_end_matches(|c: char| !c.is_ascii_alphanumeric());
            assert!(
                crate::app::COMMANDS.iter().any(|c| c.name == name),
                "`/{name}` in {tip:?} is not a command"
            );
        }
    }
}
