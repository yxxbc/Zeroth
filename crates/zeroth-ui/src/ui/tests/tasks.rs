//! 任务工具的实时清单（`docs/tools/task-tools.md`）：状态行下方的
//! `⎿ ◻ subject` 行、它们的样式、条数上限，以及它们占用的条带几何。

use super::*;
use crate::ui::tasks::task_lines;
use crate::ui::theme::{TASK_MAX_ROWS, task_completed_color, tool_dim_color};
use zeroth_state::tasks::TaskStore;

/// 一个装好这些主题的清单。
fn ledger(subjects: &[&str]) -> TaskStore {
    let mut store = TaskStore::new();
    for subject in subjects {
        let args = serde_json::json!({"subject": subject, "description": "d"}).to_string();
        store.run_create(&args).expect("create succeeds");
    }
    store
}

/// 空白画布。
fn blank(width: u16, height: u16) -> Buffer {
    Buffer::empty(Rect::new(0, 0, width, height))
}

/// 画布第 `y` 行的文字，右侧留白裁掉。
fn row_text(buf: &Buffer, y: u16, width: u16) -> String {
    let symbols: String = (0..width)
        .map(|x| buf[(x, y)].symbol().to_string())
        .collect();
    symbols.trim_end().to_string()
}

/// 清单各行的文字。
fn checklist(store: &TaskStore, width: u16) -> Vec<String> {
    checklist_lines(store, width).iter().map(plain).collect()
}

/// 一个正跑到一半的回合，`subject` 已建好。
fn mid_turn_with(app: &mut App, subject: &str) {
    app.record_user_message("plan");
    app.begin_stream();
    let note = format!("Task #1 created successfully: {subject}");
    app.record_task_call("TaskCreate", subject, "{}", &note, true, ledger(&[subject]));
}

/// 把整份清单编辑好（`taskId` 从 1 起）再交给回合。
fn with_store(app: &mut App, store: TaskStore, label: &str, note: &str) {
    app.record_task_call("TaskUpdate", label, "{}", note, true, store);
}

mod checklist {
    use super::*;

    #[test]
    fn checklist_rows_wear_the_gutter_and_the_status_glyphs() {
        let mut store = ledger(&["Set up project structure", "Write core logic", "Add tests"]);
        store
            .run_update(r#"{"taskId":"1","status":"in_progress"}"#)
            .unwrap();
        store
            .run_update(r#"{"taskId":"3","status":"completed"}"#)
            .unwrap();
        let lines = checklist_lines(&store, 60);
        let texts: Vec<String> = lines.iter().map(plain).collect();
        assert_eq!(
            texts,
            vec![
                "  ⎿  ◼ Set up project structure".to_string(),
                "     ◻ Write core logic".to_string(),
                "     ✔ Add tests".to_string(),
            ],
            "the reference layout: corner on row one, aligned glyphs below"
        );
        // 进行中加粗；已完成划线并转暗；完成的记号是绿色。
        let bold = &lines[0].spans[2];
        assert!(bold.style.add_modifier.contains(Modifier::BOLD));
        let struck = &lines[2].spans[2];
        assert!(struck.style.add_modifier.contains(Modifier::CROSSED_OUT));
        assert_eq!(struck.style.fg, Some(tool_dim_color()));
        assert_eq!(lines[2].spans[1].style.fg, Some(task_completed_color()));
    }

    #[test]
    fn a_blocked_task_names_its_open_blockers_dim() {
        let mut store = ledger(&["Set up project structure", "Write core logic", "Add tests"]);
        store
            .run_update(r#"{"taskId":"2","addBlockedBy":["1"]}"#)
            .unwrap();
        store
            .run_update(r#"{"taskId":"3","addBlockedBy":["2"]}"#)
            .unwrap();
        let texts = checklist(&store, 60);
        assert_eq!(texts[1], "     ◻ Write core logic › blocked by #1");
        assert_eq!(texts[2], "     ◻ Add tests › blocked by #2");
        // 完成 #1 之后，下一次渲染时 #2 的后缀就消失了。
        store
            .run_update(r#"{"taskId":"1","status":"completed"}"#)
            .unwrap();
        let texts = checklist(&store, 60);
        assert_eq!(texts[1], "     ◻ Write core logic");
        // 被阻挡的主题与后缀都是暗色（卡住的工作读起来是退后的）。
        let lines = checklist_lines(&store, 60);
        let blocked_subject = &lines[2].spans[2];
        assert_eq!(blocked_subject.style.fg, Some(tool_dim_color()));
    }

    #[test]
    fn a_long_subject_truncates_to_one_row() {
        let store = ledger(&["A very long subject that cannot possibly fit the width"]);
        let lines = checklist_lines(&store, 30);
        assert_eq!(lines.len(), 1, "one row per task, never a wrap");
        let text = plain(&lines[0]);
        assert!(text.ends_with('…'), "got {text:?}");
        assert!(
            crate::ui::wrap::cols(&text) <= 30,
            "the row fits the width: {text:?}"
        );
    }
}

mod cap {
    use super::*;

    #[test]
    fn past_the_cap_the_list_prioritises_and_folds_the_rest() {
        let mut store = ledger(&[
            "t1", "t2", "t3", "t4", "t5", "t6", "t7", "t8", "t9", "t10", "t11", "t12",
        ]);
        // t1..t4 已完成；t5 进行中；t6 被 t5 挡住；其余待办。
        for id in 1..=4 {
            store
                .run_update(&format!(r#"{{"taskId":"{id}","status":"completed"}}"#))
                .unwrap();
        }
        store
            .run_update(r#"{"taskId":"5","status":"in_progress"}"#)
            .unwrap();
        store
            .run_update(r#"{"taskId":"6","addBlockedBy":["5"]}"#)
            .unwrap();
        let lines = checklist_lines(&store, 60);
        assert_eq!(
            lines.len(),
            TASK_MAX_ROWS + 1,
            "the cap plus the summary row"
        );
        let texts: Vec<String> = lines.iter().map(plain).collect();
        assert!(
            texts[0].contains("◼ t5"),
            "what is happening now leads: {texts:?}"
        );
        let summary = texts.last().unwrap();
        assert!(
            summary.contains("… +") && summary.contains("completed"),
            "the fold names what it hides: {summary:?}"
        );
        // 摘要行是暗色。
        let last = lines.last().unwrap();
        assert_eq!(last.spans[1].style.fg, Some(tool_dim_color()));
    }
}

mod lifecycle {
    use super::*;

    #[test]
    fn task_rows_gates_on_an_active_main_turn() {
        let mut app = App::new();
        // 空闲但有待办：什么都不显示（清单只是回合期的展示）。
        app.record_user_message("plan");
        app.begin_stream();
        app.record_task_call(
            "TaskCreate",
            "a",
            "{}",
            "Task #1 created successfully: a",
            true,
            ledger(&["a"]),
        );
        assert_eq!(task_rows(&app, 60), 1, "a live turn shows the list");
        app.finish_stream();
        app.end_turn(1);
        // 未完成的任务在静止时仍然可见——作为独立的块，带上计数行就是两行
        // （docs/tools/task-tools.md）。
        assert_eq!(task_rows(&app, 60), 2, "the resting block shows open work");
        // ……而会退役的清单（每个任务都做完了）则什么都不显示。
        app.begin_stream();
        let mut done = app.tasks().clone();
        done.run_update(r#"{"taskId":"1","status":"completed"}"#)
            .unwrap();
        with_store(&mut app, done, "#1 → completed", "Updated task #1 status");
        app.finish_stream();
        app.end_turn(1);
        assert!(app.retire_finished_tasks());
        assert_eq!(task_rows(&app, 60), 0);
    }

    #[test]
    fn a_finished_plan_shows_through_its_turn_then_is_gone_for_good() {
        // 用户报告：第 N 回合把所有任务都打上了勾，第 N+1 回合却还显示着全绿的
        // 清单——而且新建一个任务时，旧的勾又跟着回来了。计划在回合边界退役，
        // 所以它是*消失*，不是藏起来：静止时什么都不剩，下一个计划独自站立。
        let mut app = App::new();
        app.record_user_message("do it");
        app.begin_stream();
        let mut store = ledger(&["a", "b"]);
        for id in 1..=2 {
            store
                .run_update(&format!(r#"{{"taskId":"{id}","status":"completed"}}"#))
                .unwrap();
        }
        with_store(&mut app, store, "#2 → completed", "Updated task #2 status");
        assert_eq!(
            task_rows(&app, 60),
            2,
            "the finishing turn keeps the all-green moment"
        );
        app.finish_stream();
        app.end_turn(1);
        // 回合结束的边界让它退役（循环的分派处）。
        assert!(app.retire_finished_tasks(), "a finished plan retires");
        assert_eq!(task_rows(&app, 60), 0, "nothing lingers at rest");
        assert!(app.tasks().is_empty(), "gone, not merely hidden");
        // 下一回合的新计划独自站立——旧的勾再也回不来。
        app.record_user_message("one more thing");
        app.begin_stream();
        let mut fresh =
            zeroth_state::tasks::TaskStore::from_parts(vec![], app.tasks().high_water());
        fresh
            .run_create(r#"{"subject":"Review demo output with user","description":"d"}"#)
            .unwrap();
        with_store(
            &mut app,
            fresh,
            "Review demo output with user",
            "Task #3 created successfully: Review demo output with user",
        );
        let texts = checklist(app.tasks(), 60);
        assert_eq!(
            texts,
            vec!["  ⎿  ◻ Review demo output with user".to_string()],
            "only the new task shows"
        );
    }

    #[test]
    fn an_open_plan_keeps_showing_at_rest_and_on_later_turns() {
        // 参照：一个留下工作的回合会在输入框上方显示独立块，下一回合则在转轮
        // 下方显示同样的行。
        let mut app = App::new();
        app.record_user_message("plan");
        app.begin_stream();
        app.record_task_call(
            "TaskCreate",
            "Review demo output with user",
            "{}",
            "Task #1 created successfully: Review demo output with user",
            true,
            ledger(&["Review demo output with user"]),
        );
        app.finish_stream();
        app.end_turn(1);
        assert!(
            !app.retire_finished_tasks(),
            "an open plan survives the boundary"
        );
        // 静止时：独立的计数行压在唯一的行上。
        let idle: Vec<String> = task_lines(&app, 60).iter().map(plain).collect();
        assert_eq!(
            idle,
            vec![
                "  1 tasks (0 done, 1 open)".to_string(),
                "  ◻ Review demo output with user".to_string(),
            ],
            "the resting screen keeps the remaining work in view"
        );
        // 下一回合：同一行回到转轮下方的缩进槽里。
        app.record_user_message("continue..");
        app.begin_stream();
        let live: Vec<String> = task_lines(&app, 60).iter().map(plain).collect();
        assert_eq!(
            live,
            vec!["  ⎿  ◻ Review demo output with user".to_string()]
        );
    }

    #[test]
    fn the_idle_count_line_names_in_progress_work_too() {
        let mut store = ledger(&["a", "b", "c"]);
        store
            .run_update(r#"{"taskId":"1","status":"completed"}"#)
            .unwrap();
        store
            .run_update(r#"{"taskId":"2","status":"in_progress"}"#)
            .unwrap();
        // 三个数字把清单正好分完——正在跑的那个算作进行中，而不再同时算作
        // 未开始（Claude Code 那里印的是 `pendingCount`，1+1+2 会在三个任务
        // 的清单上声称有四个任务的工作量）。
        assert_eq!(
            plain(&idle_task_lines(&store, 60)[0]),
            "  3 tasks (1 done, 1 in progress, 1 open)"
        );
        // 没有正在跑的任务时，这个子句整段消失。
        store
            .run_update(r#"{"taskId":"2","status":"pending"}"#)
            .unwrap();
        assert_eq!(
            plain(&idle_task_lines(&store, 60)[0]),
            "  3 tasks (1 done, 2 open)"
        );
    }
}

mod render {
    use super::*;

    #[test]
    fn render_live_paints_the_idle_block_above_the_box() {
        let mut app = App::new();
        mid_turn_with(&mut app, "Review demo output with user");
        app.finish_stream();
        app.end_turn(1);
        let width = 60;
        let rows = task_rows(&app, width);
        let h = live_height(&app.editor.input, width, 24, false, 0, rows, 0, 0, 0, 0, 0);
        let mut buf = blank(width, h);
        render_live(buf.area, &mut buf, &app);
        assert_eq!(row_text(&buf, 0, width), "  1 tasks (0 done, 1 open)");
        assert_eq!(row_text(&buf, 1, width), "  ◻ Review demo output with user");
        assert_eq!(row_text(&buf, 2, width), "", "a gap clears the box's rule");
        assert!(row_text(&buf, 3, width).starts_with('─'));
    }

    #[test]
    fn render_live_stacks_the_checklist_directly_under_the_status() {
        let mut app = App::new();
        app.record_user_message("plan");
        app.begin_stream();
        let mut store = ledger(&["Set up project structure", "Write core logic"]);
        store
            .run_update(r#"{"taskId":"2","addBlockedBy":["1"]}"#)
            .unwrap();
        store
            .run_update(r#"{"taskId":"1","status":"in_progress"}"#)
            .unwrap();
        with_store(
            &mut app,
            store,
            "#1 → in_progress",
            "Updated task #1 status",
        );
        app.set_status_times(Duration::from_secs(3), None);
        let width = 60;
        let h = live_height(
            &app.editor.input,
            width,
            24,
            true,
            0,
            task_rows(&app, width),
            0,
            0,
            0,
            0,
            0,
        );
        let mut buf = blank(width, h);
        render_live(buf.area, &mut buf, &app);
        // 第 0 行：状态行拿进行中的主题当动词（没设 activeForm，于是主题顶
        // 上来）。
        let status = row_text(&buf, 0, width);
        assert!(
            status.contains("Set up project structure…"),
            "the spinner wears the active task: {status:?}"
        );
        // 第 1-2 行：清单紧贴在状态行下（中间没有空隙）。
        assert_eq!(row_text(&buf, 1, width), "  ⎿  ◼ Set up project structure");
        assert_eq!(
            row_text(&buf, 2, width),
            "     ◻ Write core logic › blocked by #1"
        );
        // 第 3 行：状态槽的尾部空隙，然后是输入框的顶横线。
        assert_eq!(row_text(&buf, 3, width), "");
        assert!(row_text(&buf, 4, width).starts_with('─'));
    }
}

mod status_verb {
    use super::*;

    #[test]
    fn the_status_verb_prefers_the_active_form_and_reverts_when_done() {
        let mut app = App::new();
        app.record_user_message("go");
        app.begin_stream();
        let mut store = TaskStore::new();
        store
            .run_create(r#"{"subject":"Run tests","description":"d","activeForm":"Running tests"}"#)
            .unwrap();
        store
            .run_update(r#"{"taskId":"1","status":"in_progress"}"#)
            .unwrap();
        with_store(
            &mut app,
            store,
            "#1 → in_progress",
            "Updated task #1 status",
        );
        let text = plain(&status_line_with_verb(
            app.status().unwrap(),
            app.task_verb(),
            200,
        ));
        assert!(
            text.contains("Running tests…"),
            "the activeForm is the verb: {text:?}"
        );
        // 完成 → 回合自己的动词回来。
        let mut done = app.tasks().clone();
        done.run_update(r#"{"taskId":"1","status":"completed"}"#)
            .unwrap();
        with_store(&mut app, done, "#1 → completed", "Updated task #1 status");
        let text = plain(&status_line_with_verb(
            app.status().unwrap(),
            app.task_verb(),
            200,
        ));
        assert!(
            text.contains("Working…"),
            "the turn verb stands again: {text:?}"
        );
    }
}
