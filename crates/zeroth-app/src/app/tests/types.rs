//! 对话值类型及其小行为。

use super::*;

/// 历史项的时钟戳 —— 十种变体各取各的字段。
fn stamp_of(item: &HistoryItem) -> &str {
    match item {
        HistoryItem::Message(m) => &m.timestamp,
        HistoryItem::Tool(t) => &t.timestamp,
        HistoryItem::Summary(s) => &s.timestamp,
        HistoryItem::Background(n) => &n.timestamp,
        HistoryItem::AgentGroup(g) => &g.timestamp,
        HistoryItem::AgentNotice(n) => &n.timestamp,
        HistoryItem::Compaction(c) => &c.timestamp,
        HistoryItem::Reasoning(r) => &r.timestamp,
        HistoryItem::TaskCall(t) => &t.timestamp,
        HistoryItem::HookNote(n) => &n.timestamp,
    }
}

#[test]
fn record_user_message_appends_to_history() {
    let mut state = App::new();
    state.record_user_message("hello");
    assert_eq!(state.conversation.history.len(), 1);
    assert_eq!(message_at(&state, 0).role, Role::User);
    assert_eq!(message_at(&state, 0).text, "hello");
}

#[test]
fn record_system_message_appends_a_system_role_message() {
    let mut state = App::new();
    state.record_system_message("a notice");
    assert_eq!(
        state.conversation.history.last(),
        Some(&HistoryItem::Message(Message {
            role: Role::System,
            text: "a notice".to_string(),
            timestamp: String::new(),
            images: Vec::new(),
        }))
    );
}

#[test]
fn show_toast_holds_the_text_and_kind_without_recording_history() {
    let mut state = App::new();
    state.show_toast("Copied last message to clipboard", ToastKind::Info);
    let toast = state.toast().expect("a toast is live");
    assert_eq!(toast.text, "Copied last message to clipboard");
    assert_eq!(toast.kind, ToastKind::Info);
    assert!(
        state.conversation.history.is_empty(),
        "a toast is UI, never a conversation entry"
    );
}

#[test]
fn show_toast_overwrites_the_previous_one() {
    let mut state = App::new();
    state.show_toast("first", ToastKind::Info);
    state.show_toast("second", ToastKind::Error);
    let toast = state.toast().expect("a toast is live");
    assert_eq!(toast.text, "second");
    assert_eq!(toast.kind, ToastKind::Error);
}

#[test]
fn clear_toast_removes_it() {
    let mut state = App::new();
    state.show_toast("hi", ToastKind::Info);
    state.clear_toast();
    assert!(state.toast().is_none());
}

#[test]
fn clear_conversation_drops_a_live_toast() {
    let mut state = App::new();
    state.show_toast("Copied", ToastKind::Info);
    state.clear_conversation();
    assert!(state.toast().is_none(), "a cleared slate shows nothing");
}

#[test]
fn set_clock_stamps_every_recorded_message_and_tool() {
    let mut state = App::new();
    state.set_clock(|| STAMP.to_string());

    state.record_user_message("hi");
    state.begin_stream();
    state.push_chunk("answer");
    state.finish_stream();
    state.start_tool("Read", "f", None);
    state.end_tool("out", true);

    assert_eq!(state.conversation.history.len(), 3, "user, assistant, tool");
    let stamps: Vec<&str> = state.conversation.history.iter().map(stamp_of).collect();
    assert!(
        stamps.iter().all(|stamp| *stamp == STAMP),
        "every recorded item carries the clock's stamp"
    );
}

#[test]
fn without_a_clock_recorded_timestamps_are_empty() {
    // 单元测试使用的纯默认：没有注入时钟 → 空时间戳，于是 Message/ToolCall
    // 上的既有相等断言仍然成立。
    let mut state = App::new();
    state.record_user_message("hi");
    assert_eq!(message_at(&state, 0).timestamp, "");
}

#[test]
fn count_tokens_is_zero_for_empty_and_grows_with_length() {
    assert_eq!(count_tokens(""), 0);
    assert!(count_tokens("a") >= 1);
    assert!(count_tokens("a much longer string") > count_tokens("a"));
}

#[test]
fn esc_clears_the_query_first_and_closes_second() {
    let mut state = picker_app(&[("a", "hello")]);
    type_chars(&mut state, "zzz");
    assert_eq!(state.on_key(key(KeyCode::Esc)), Action::None);
    assert_eq!(state.nav.view, View::ResumePicker, "first Esc only clears");
    assert!(
        state
            .overlays
            .resume_picker
            .as_ref()
            .unwrap()
            .query
            .is_empty()
    );
    assert_eq!(state.on_key(key(KeyCode::Esc)), Action::CloseResumePicker);
    assert_eq!(state.nav.view, View::Conversation);
    assert!(state.overlays.resume_picker.is_none());
}

#[test]
fn load_session_installs_history_and_returns_to_the_conversation() {
    let mut state = picker_app(&[("a", "hello")]);
    // 双保险：死回合留下的东西绝不能跨过一次替换存活（回合也不可能是
    // “活动中”的 —— `/resume` 在任务中途会被拒绝）。
    state.begin_stream();
    state.push_chunk("partial");
    let items = vec![
        HistoryItem::Message(Message {
            role: Role::User,
            text: "hello".into(),
            timestamp: String::new(),
            images: Vec::new(),
        }),
        HistoryItem::Message(Message {
            role: Role::Assistant,
            text: "hi".into(),
            timestamp: String::new(),
            images: Vec::new(),
        }),
    ];
    state.load_session(items.clone());
    assert_eq!(state.conversation.history, items);
    assert_eq!(state.nav.view, View::Conversation);
    assert!(state.overlays.resume_picker.is_none());
    assert!(!state.is_streaming(), "no stream survives the swap");
    assert!(state.status().is_none(), "no status survives the swap");
}

// ===== wrap_step（共享的 ↑/↓ 选择步进）=====

#[test]
fn wrap_step_steps_and_wraps_at_both_ends() {
    assert_eq!(wrap_step(0, 3, 1), 1, "an ordinary step");
    assert_eq!(
        wrap_step(2, 3, 1),
        0,
        "down from the last wraps to the first"
    );
    assert_eq!(
        wrap_step(0, 3, -1),
        2,
        "up from the first wraps to the last"
    );
    assert_eq!(wrap_step(0, 1, 1), 0, "a lone row wraps onto itself");
    assert_eq!(wrap_step(0, 1, -1), 0);
    assert_eq!(wrap_step(0, 0, 1), 0, "an empty list pins the selection");
    assert_eq!(wrap_step(3, 0, -1), 0);
    assert_eq!(
        wrap_step(9, 3, 1),
        0,
        "a stale index steps from the last real row"
    );
    assert_eq!(wrap_step(9, 3, -1), 1);
}
