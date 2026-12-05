//! 任务工具在 app 侧的记账（`docs/tools/task-tools.md`）：隐藏的
//! [`HistoryItem::TaskCall`] 记录、实时的清单快照，以及三种历史回退对它的
//! 恢复。

use super::*;
use zeroth_state::tasks::TaskStore;

/// 按顺序创建 `subjects`（id 从 1 起）的存储。走真实操作而不是手工拼装，
/// 快照才是真的。
fn store_of(subjects: &[&str]) -> TaskStore {
    let mut store = TaskStore::new();
    for subject in subjects {
        store
            .run_create(&serde_json::json!({"subject": subject, "description": "d"}).to_string())
            .expect("create succeeds");
    }
    store
}

/// 造一条 TaskCall 历史记录 —— 即循环分支写下的形状：显示名、参数摘要、
/// 结果文本、成败、当时的清单快照。
fn task_call(name: &str, args: &str, output: &str, tasks: TaskStore) -> HistoryItem {
    HistoryItem::TaskCall(TaskCallRecord {
        name: name.into(),
        arguments: "{}".to_string(),
        args: args.into(),
        output: output.into(),
        ok: true,
        timestamp: String::new(),
        tasks,
        call_id: None,
        position: None,
        batch: None,
    })
}

/// 在 `app` 上记一次任务调用，快照为 `store`。
fn record(app: &mut App, ok: bool, store: &TaskStore) {
    app.record_task_call(
        "TaskCreate",
        "a subject",
        "{}",
        "Task #1 created successfully: a",
        ok,
        store.clone(),
    );
}

#[test]
fn record_task_call_appends_the_record_and_installs_the_snapshot() {
    let mut app = App::new();
    app.record_user_message("plan it");
    app.begin_stream();
    record(&mut app, true, &store_of(&["Set up project structure"]));
    let Some(HistoryItem::TaskCall(rec)) = app.conversation.history.last() else {
        panic!(
            "a TaskCall record is appended, got {:?}",
            app.conversation.history.last()
        );
    };
    assert_eq!(rec.name, "TaskCreate");
    assert_eq!(rec.args, "a subject");
    assert!(rec.ok);
    assert_eq!(rec.tasks.tasks().len(), 1);
    assert_eq!(
        app.tasks().tasks().len(),
        1,
        "the checklist snapshot updated"
    );
}

#[test]
fn record_task_call_charges_the_result_to_the_tally_like_a_tool() {
    let mut app = App::new();
    app.record_user_message("plan");
    app.begin_stream();
    let before = app.status().unwrap().tokens;
    record(&mut app, true, &store_of(&["a"]));
    let status = app.status().unwrap();
    assert!(status.tokens > before, "the result text is counted");
    assert_eq!(
        status.arrow,
        TokenArrow::Up,
        "a tool result uploads back (↑)"
    );
}

#[test]
fn a_turn_with_a_task_call_interrupts_kept_not_undone() {
    // 撤销分支要求刚提交的用户消息仍是历史末尾；它后面出现任务记录，
    // 说明这一回合已经有了产出，于是 Esc 保留整回合
    // （docs/input/interrupt.md）。
    let mut app = App::new();
    app.record_user_message("plan it");
    app.begin_stream();
    record(&mut app, true, &store_of(&["a"]));
    let interrupted = app.interrupt_turn(0).expect("a live turn was interrupted");
    assert!(
        matches!(interrupted, InterruptedTurn::Kept { .. }),
        "a task record is output — never the undo: {interrupted:?}"
    );
    assert_eq!(app.tasks().tasks().len(), 1, "the checklist survives");
}

#[test]
fn a_resumed_or_rewound_finished_plan_stays_retired() {
    // 回退落在两个回合之间，所以当时已经完成的清单现在仍是完成的 ——
    // 恢复它的勾选等于把回合边界刚刚退役的内容又放回来
    // （docs/tools/task-tools.md）。
    let mut app = App::new();
    let mut finished = store_of(&["a", "b"]);
    for id in 1..=2 {
        finished
            .run_update(&format!(r#"{{"taskId":"{id}","status":"completed"}}"#))
            .unwrap();
    }
    app.load_session(vec![task_call(
        "TaskUpdate",
        "#2 → completed",
        "Updated task #2 status",
        finished,
    )]);
    assert!(app.tasks().is_empty(), "a finished plan does not come back");
    assert_eq!(
        app.tasks().high_water(),
        2,
        "…but its ids are still spent, so the next plan continues at #3"
    );
    // 未完成的清单则整体恢复。
    app.load_session(vec![task_call(
        "TaskCreate",
        "b",
        "Task #2 created successfully: b",
        store_of(&["a", "b"]),
    )]);
    assert_eq!(app.tasks().tasks().len(), 2);
}

#[test]
fn task_verb_is_the_running_forms_label_while_a_task_is_in_progress() {
    let mut app = App::new();
    let mut running = store_of(&["Write tests"]);
    running
        .run_update(r#"{"taskId":"1","status":"in_progress"}"#)
        .unwrap();
    app.record_user_message("go");
    app.begin_stream();
    app.record_task_call(
        "TaskUpdate",
        "#1 → in_progress",
        "{}",
        "Updated task #1 status",
        true,
        running,
    );
    assert_eq!(app.task_verb(), Some("Write tests"));
    // 任务完成后覆盖消失，回合自己的动词重新生效。
    let mut done = app.tasks().clone();
    done.run_update(r#"{"taskId":"1","status":"completed"}"#)
        .unwrap();
    app.record_task_call(
        "TaskUpdate",
        "#1 → completed",
        "{}",
        "Updated task #1 status",
        true,
        done,
    );
    assert_eq!(app.task_verb(), None);
}

#[test]
fn clear_conversation_wipes_the_task_list() {
    let mut app = App::new();
    app.record_user_message("plan");
    app.begin_stream();
    record(&mut app, true, &store_of(&["a"]));
    app.clear_conversation();
    assert!(app.tasks().is_empty(), "a cleared slate holds no tasks");
}

#[test]
fn load_session_restores_the_last_records_snapshot() {
    let mut app = App::new();
    app.load_session(vec![
        task_call(
            "TaskCreate",
            "a",
            "Task #1 created successfully: a",
            store_of(&["a"]),
        ),
        task_call(
            "TaskCreate",
            "b",
            "Task #2 created successfully: b",
            store_of(&["a", "b"]),
        ),
    ]);
    assert_eq!(
        app.tasks().tasks().len(),
        2,
        "the LAST record's snapshot is the resumed state"
    );
    assert_eq!(
        app.tasks().high_water(),
        2,
        "ids keep counting after a resume"
    );
    // 没有任务记录的历史加载后是空清单。
    app.load_session(vec![HistoryItem::Message(Message {
        role: Role::User,
        text: "hi".into(),
        timestamp: String::new(),
        images: Vec::new(),
    })]);
    assert!(app.tasks().is_empty());
}

#[test]
fn a_backtrack_rewind_resets_the_list_to_the_snapshot_at_the_cut() {
    let mut app = App::new();
    // 第一回合：一条用户消息，然后创建一个任务。
    app.record_user_message("first");
    app.begin_stream();
    record(&mut app, true, &store_of(&["a"]));
    app.finish_stream();
    app.end_turn(1);
    // 第二回合：又一条用户消息，再创建第二个任务。
    app.record_user_message("second");
    app.begin_stream();
    app.record_task_call(
        "TaskCreate",
        "b",
        "{}",
        "Task #2 created successfully: b",
        true,
        store_of(&["a", "b"]),
    );
    app.finish_stream();
    app.end_turn(1);
    assert_eq!(app.tasks().tasks().len(), 2);
    // Esc-Esc 回到第二条用户消息：它之后的内容全部丢弃，清单回到切点之前
    // 的快照 —— 只剩一个任务。
    app.on_key(key(KeyCode::Esc));
    app.on_key(key(KeyCode::Esc));
    let action = app.on_key(key(KeyCode::Enter));
    assert!(matches!(action, Action::ConfirmBacktrack), "got {action:?}");
    assert_eq!(
        app.tasks().tasks().len(),
        1,
        "the checklist rewound with the conversation"
    );
    // 再回退到所有任务记录之前，清单清空。（确认会把回退到的消息放回
    // 输入框；输入框里有草稿时 Esc 不生效，所以先丢掉它。）
    let _ = app.editor.input.take();
    app.on_key(key(KeyCode::Esc));
    app.on_key(key(KeyCode::Esc));
    let action = app.on_key(key(KeyCode::Enter));
    assert!(matches!(action, Action::ConfirmBacktrack), "got {action:?}");
    assert!(app.tasks().is_empty());
}
