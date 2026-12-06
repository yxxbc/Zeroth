//! 回合生命周期：流式输出、状态计数、中断，以及
//! 落账的摘要（`docs/ui/status-indicator.md`、`docs/input/interrupt.md`）。

use super::*;
use zeroth_kernel::stream::{StreamEvent, TokenUsage, ToolCallFragment, ToolCallSummary};

/// A blank app for one lifecycle case.
fn fresh() -> App {
    App::new()
}

/// One key press with no modifiers.
fn press(code: KeyCode) -> KeyEvent {
    key(code)
}

/// Submit `text` through the ordinary Enter path.
fn send(app: &mut App, text: &str) {
    submit(app, text);
}

/// The lifecycle steps a case strings together, named for what the test is
/// describing rather than for the state machine underneath.
trait RoundDriver {
    fn start_round(&mut self);
    fn chunk(&mut self, text: &str);
    fn end_round(&mut self) -> Option<String>;
    fn break_round(&mut self, error: &str) -> Option<StreamError>;
    fn stop_round(&mut self, secs: u64) -> Option<InterruptedTurn>;
    fn close_round(&mut self, secs: u64) -> Option<TurnSummary>;
    fn add_user(&mut self, text: &str);
    fn mark_prompt(&mut self, text: &str);
    fn begin_tool(&mut self, name: &str, args: &str);
    fn close_tool(&mut self, output: &str, ok: bool);
    fn flush_segment(&mut self) -> Option<String>;
    fn running(&self) -> bool;
    fn snapshot(&self) -> Option<&TurnStatus>;
    fn reply_so_far(&self) -> Option<&str>;
}

impl RoundDriver for App {
    fn start_round(&mut self) {
        self.begin_stream();
    }

    fn chunk(&mut self, text: &str) {
        self.push_chunk(text);
    }

    fn end_round(&mut self) -> Option<String> {
        self.finish_stream()
    }

    fn break_round(&mut self, error: &str) -> Option<StreamError> {
        self.fail_stream(error)
    }

    fn stop_round(&mut self, secs: u64) -> Option<InterruptedTurn> {
        self.interrupt_turn(secs)
    }

    fn close_round(&mut self, secs: u64) -> Option<TurnSummary> {
        self.end_turn(secs)
    }

    fn add_user(&mut self, text: &str) {
        self.record_user_message(text);
    }

    fn mark_prompt(&mut self, text: &str) {
        self.count_user_input(text);
    }

    fn begin_tool(&mut self, name: &str, args: &str) {
        self.start_tool(name, args, None);
    }

    fn close_tool(&mut self, output: &str, ok: bool) {
        self.end_tool(output, ok);
    }

    fn flush_segment(&mut self) -> Option<String> {
        self.flush_streaming_segment()
    }

    fn running(&self) -> bool {
        self.turn_active()
    }

    fn snapshot(&self) -> Option<&TurnStatus> {
        self.status()
    }

    fn reply_so_far(&self) -> Option<&str> {
        self.streaming_text()
    }
}

/// 流式进行中按 Ctrl+C 也只清草稿，不打断回合。
#[test]
fn ctrl_c_clears_the_draft_even_mid_stream() {
    let mut app = fresh();
    app.start_round();
    app.editor.input = TextArea::from_text("draft");
    let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
    assert_eq!(app.on_key(ctrl_c), Action::None);
    assert!(app.editor.input.is_empty());
    assert!(app.running(), "clearing the draft never touches the turn");
}

/// 重发的消息不会在持久化历史里与上一条相邻重复。
#[test]
fn a_resent_message_is_not_re_persisted_adjacently() {
    // 持久化流仍会合并相邻重复（与磁盘历史一致）：连续
    // 两次发送同一文本只写入一次。
    let mut app = fresh();
    send(&mut app, "again");
    send(&mut app, "again");
    assert_eq!(
        app.take_unpersisted_inputs(),
        ["again"],
        "an immediately re-sent message is persisted once, not twice"
    );
}

/// 回合进行中，Esc 先关掉浮层，不会顺带中断回合。
#[test]
fn esc_dismissing_the_band_wins_over_interrupt_mid_turn() {
    let mut app = fresh();
    app.start_round();
    app.on_key(press(KeyCode::Char('?'))); // the toggle works mid-turn too
    assert!(app.shortcuts_open);
    assert_eq!(app.on_key(press(KeyCode::Esc)), Action::None);
    assert!(!app.shortcuts_open);
    assert!(app.running(), "dismissing the band never touches the turn");
    assert_eq!(
        app.on_key(press(KeyCode::Esc)),
        Action::Interrupt,
        "the next Esc interrupts as usual"
    );
}

/// begin_stream 建立空缓冲并进入流式状态。
#[test]
fn begin_stream_starts_empty_streaming_buffer() {
    let mut app = fresh();
    assert!(!app.is_streaming());
    app.start_round();
    assert!(app.is_streaming());
    assert_eq!(app.reply_so_far(), Some(""));
}

/// 多个 chunk 依次累积进流式缓冲区。
#[test]
fn push_chunk_accumulates_into_streaming_buffer() {
    let mut app = fresh();
    app.start_round();
    app.chunk("Hello, ");
    app.chunk("world");
    assert_eq!(app.reply_so_far(), Some("Hello, world"));
}

/// finish_stream 交回全文并清空流式状态。
#[test]
fn finish_stream_returns_text_and_clears_state() {
    let mut app = fresh();
    app.start_round();
    app.chunk("done");
    let finished = app.end_round();
    assert_eq!(finished, Some("done".to_string()));
    assert!(!app.is_streaming());
    assert_eq!(app.reply_so_far(), None);
}

/// 空闲时 finish_stream 返回 None。
#[test]
fn finish_stream_when_idle_returns_none() {
    let mut app = fresh();
    assert_eq!(app.end_round(), None);
}

/// 正常结束把助手消息记入历史。
#[test]
fn finish_stream_records_the_assistant_message_in_history() {
    let mut app = fresh();
    app.start_round();
    app.chunk("hi there");
    app.end_round();
    assert_eq!(
        app.conversation.history.last(),
        Some(&HistoryItem::Message(Message {
            role: Role::Assistant,
            text: "hi there".to_string(),
            timestamp: String::new(),
            images: Vec::new(),
        }))
    );
}

/// 空闲结束不留下任何历史记录。
#[test]
fn finish_stream_when_idle_records_nothing() {
    let mut app = fresh();
    app.end_round();
    assert!(app.conversation.history.is_empty());
}

/// 完整回合按“用户、助手”的顺序记录。
#[test]
fn a_full_turn_records_user_then_assistant_in_order() {
    let mut app = fresh();
    app.add_user("q");
    app.start_round();
    app.chunk("a");
    app.end_round();
    assert_eq!(roles(&app), vec![Role::User, Role::Assistant]);
}

/// 失败时先记部分输出再记错误，并清空状态。
#[test]
fn fail_stream_records_partial_then_error_and_clears_state() {
    let mut app = fresh();
    app.start_round();
    app.chunk("half a rep");
    let breakage = app.break_round("network down").expect("was streaming");
    assert_eq!(breakage.partial.as_deref(), Some("half a rep"));
    assert_eq!(breakage.error, "network down");
    assert!(!app.is_streaming());
    assert_eq!(roles(&app), vec![Role::Assistant, Role::Error]);
    assert_eq!(message_at(&app, 1).text, "network down");
}

/// 没有部分输出时，失败只记错误。
#[test]
fn fail_stream_with_no_partial_records_only_the_error() {
    let mut app = fresh();
    app.start_round(); // errored before any chunk arrived
    let breakage = app.break_round("died early").expect("was streaming");
    assert!(breakage.partial.is_none());
    assert_eq!(roles(&app), vec![Role::Error]);
}

/// 空闲时 fail_stream 返回 None 且不记录。
#[test]
fn fail_stream_when_idle_returns_none_and_records_nothing() {
    let mut app = fresh();
    assert!(app.break_round("ignored").is_none());
    assert!(app.conversation.history.is_empty());
}

/// 失败把运行中的工具标成失败。
#[test]
fn fail_stream_resolves_a_running_tool_as_failed() {
    // 流协议允许以 Error 代替 StreamDone，而工具仍在运行
    // （真实后端在工具中途断网）。和 Esc 中断一样，
    // 回合死亡必须解决这个工具——让它停在
    // Running 会在预览条和转录里各卡一个幽灵，
    // 还会污染之后回合的中断记录。
    let mut app = fresh();
    app.start_round();
    app.begin_tool("Read", "src/app.rs");
    let breakage = app.break_round("network down").expect("was streaming");
    assert!(app.current_tool().is_none(), "no phantom running cell");
    let [cell] = breakage.tools.as_slice() else {
        panic!("the failed cell rides the breakage: {:?}", breakage.tools);
    };
    assert_eq!(cell.status, ToolStatus::Failed);
    assert_eq!(cell.output, ERROR_TOOL_OUTPUT);
    // 历史顺序：失败的工具栏在错误通知之前，
    // 与缩放重绘（及滚动区提交）画出的形状一致。
    assert!(matches!(
        (&app.conversation.history[0], &app.conversation.history[1]),
        (HistoryItem::Tool(t), HistoryItem::Message(m))
            if t.status == ToolStatus::Failed && m.role == Role::Error
    ));
}

/// 失败记录的次序是部分文本、工具、通知。
#[test]
fn fail_stream_orders_partial_then_tool_then_notice() {
    // 工具启动前流出的缓冲文本（实际中
    // ToolStart 会冲刷它，但顺序无论如何成立）——沿用
    // interrupt_turn 的流顺序：部分文本、工具、错误通知。
    let mut app = fresh();
    app.start_round();
    app.chunk("half a rep");
    app.begin_tool("Bash", "ls");
    let breakage = app.break_round("boom").expect("was streaming");
    assert_eq!(breakage.partial.as_deref(), Some("half a rep"));
    assert_eq!(breakage.tools.len(), 1);
    assert!(matches!(
        (&app.conversation.history[0], &app.conversation.history[1], &app.conversation.history[2]),
        (HistoryItem::Message(p), HistoryItem::Tool(_), HistoryItem::Message(e))
            if p.role == Role::Assistant && e.role == Role::Error
    ));
}

/// 没有工具时失败记录不带工具引用。
#[test]
fn fail_stream_without_a_tool_carries_none() {
    let mut app = fresh();
    app.start_round();
    let breakage = app.break_round("died early").expect("was streaming");
    assert!(breakage.tools.is_empty());
}

// --- Esc 中断进行中的回合，风格（docs/input/interrupt.md） ---

/// 回合进行中按 Esc 触发中断。
#[test]
fn esc_interrupts_while_a_turn_is_active() {
    let mut app = fresh();
    app.start_round();
    assert_eq!(app.on_key(press(KeyCode::Esc)), Action::Interrupt);
}

/// 命令面板开着时 Esc 只关面板，哪怕回合在跑。
#[test]
fn esc_with_the_palette_open_only_dismisses_it_even_mid_turn() {
    // 的“浮层优先”规则：关掉面板优先于
    // 中断，回合继续跑。
    let mut app = fresh();
    app.start_round();
    app.on_key(press(KeyCode::Char('/')));
    assert!(app.command_menu.is_some(), "the palette opened");
    assert_eq!(app.on_key(press(KeyCode::Esc)), Action::None);
    assert!(app.command_menu.is_none(), "Esc closed the palette");
    assert!(app.running(), "the turn was not interrupted");
}

/// 后端错误把每个在跑调用都标为随回合死亡。
#[test]
fn a_backend_error_says_each_call_died_with_the_turn() {
    // docs/state/rollout-records.md：运行中的调用记录它跑了多久
    // （运行单元格显示的命令时钟）；从未启动的兄弟
    // 只记录失败原因。
    let mut app = fresh();
    app.start_round();
    app.start_tool_batch(&ping_batch());
    app.begin_tool("Bash", "ping google.com");
    app.set_command_elapsed(Some(Duration::from_millis(2_500)));
    let breakage = app.break_round("network down").expect("was streaming");
    let kind = Some(zeroth_kernel::stream::ToolErrorKind::BackendError);
    assert_eq!(breakage.tools[0].run.error_kind, kind);
    assert_eq!(breakage.tools[0].run.duration_ms, Some(2_500));
    assert_eq!(breakage.tools[0].run.exit_code, None);
    for sibling in &breakage.tools[1..] {
        assert_eq!(
            sibling.run,
            zeroth_kernel::stream::ToolRun::refused(
                zeroth_kernel::stream::ToolErrorKind::BackendError
            ),
            "{sibling:?} never ran"
        );
    }
}

/// 中断把每个在跑调用都标为被打断。
#[test]
fn an_interrupt_says_each_call_was_interrupted() {
    let mut app = fresh();
    app.start_round();
    app.start_tool_batch(&ping_batch());
    app.begin_tool("Bash", "ping google.com");
    app.set_command_elapsed(Some(Duration::from_millis(900)));
    let InterruptedTurn::Kept { tools, .. } = app.stop_round(1).expect("a turn was active") else {
        panic!("a running call is kept, not undone");
    };
    let kind = Some(zeroth_kernel::stream::ToolErrorKind::Interrupted);
    assert_eq!(tools[0].run.error_kind, kind);
    assert_eq!(tools[0].run.duration_ms, Some(900));
    assert!(
        tools[1..].iter().all(|call| call.run
            == zeroth_kernel::stream::ToolRun::refused(
                zeroth_kernel::stream::ToolErrorKind::Interrupted
            )),
        "{tools:?}"
    );
    // rollout 写下的记录与此相同。
    let recorded: Vec<_> = app
        .conversation
        .history
        .iter()
        .filter_map(|item| match item {
            HistoryItem::Tool(call) => Some(call.run.error_kind),
            _ => None,
        })
        .collect();
    assert_eq!(recorded, vec![kind; 3]);
}

/// 中断保留部分输出，并记录中断通知。
#[test]
fn interrupt_turn_keeps_the_partial_and_records_the_notice() {
    let mut app = fresh();
    app.start_round();
    app.chunk("half a rep");
    let InterruptedTurn::Kept {
        partial,
        tools,
        notice: memo,
        ..
    } = app.stop_round(0).expect("a turn was active")
    else {
        panic!("a streamed partial is kept, not undone");
    };
    assert_eq!(partial.as_deref(), Some("half a rep"));
    assert!(tools.is_empty(), "no cell was running");
    assert_eq!(memo, Some(INTERRUPT_NOTICE), "a normal turn's memo");
    assert!(!app.is_streaming());
    assert!(!app.running(), "the live status cleared");
    assert_eq!(roles(&app), vec![Role::Assistant, Role::Error]);
    assert_eq!(message_at(&app, 0).text, "half a rep");
    assert_eq!(message_at(&app, 1).text, INTERRUPT_NOTICE);
}

/// 没有任何输出时，中断撤回本次提交。
#[test]
fn interrupt_turn_with_no_output_undoes_the_submission() {
    // 用户提交 “Hi”，后端什么都没产出，随后按 Esc：
    // 不出现 `Conversation interrupted` 通知，整个回合被
    // 撤销——“Hi”回到输入区并离开历史，
    // 什么也不记录（docs/input/interrupt.md 的“尚无输出”情形）。
    let mut app = fresh();
    app.add_user("Hi");
    app.start_round();
    app.mark_prompt("Hi");
    let outcome = app.stop_round(0).expect("a turn was active");
    assert_eq!(outcome, InterruptedTurn::Undone);
    assert_eq!(
        app.editor.input.text(),
        "Hi",
        "the message is back in the composer"
    );
    assert!(
        app.conversation.history.is_empty(),
        "the user message is dropped from history"
    );
    assert!(!app.running(), "the live status cleared");
    assert!(!app.is_streaming());
}

/// 工具轮次之间中断仍保留输出并记录通知。
#[test]
fn interrupt_between_tool_rounds_keeps_the_output_and_records_the_notice() {
    // 真实后端的多轮工具循环可能让流式缓冲在空态
    // （Some("")）且没有运行中工具，而此时更早一轮
    // 已把助手段落和工具写进历史。在进入下一轮前的
    // 间隙按 Esc 绝不能撤销回合（那会丢掉通知、
    // 孤立已提交输出并抹掉草稿）——它
    // 必须走保留路径并记录中断通知。
    let mut app = fresh();
    app.add_user("fix the bug");
    app.start_round();
    // 第 1 轮：一段助手文本，然后一个已完成的工具。
    app.chunk("let me look");
    app.flush_segment(); // records the segment, leaves streaming = Some("")
    app.begin_tool("Read", "src/app.rs");
    app.close_tool("fn main() {}", true); // pushes HistoryItem::Tool, current_tool = None
    // 第 2 轮即将开始；本轮尚未流出任何内容。
    assert!(
        app.is_streaming(),
        "the stream is still open between rounds"
    );
    assert!(app.current_tool().is_none());

    let outcome = app.stop_round(0).expect("a turn was active");
    match outcome {
        InterruptedTurn::Kept { notice: memo, .. } => {
            assert_eq!(
                memo,
                Some(INTERRUPT_NOTICE),
                "a turn that already produced output records the interrupt memo"
            );
        }
        InterruptedTurn::Undone => panic!("must not undo a turn that already committed output"),
    }
    // 已提交的第 1 轮输出保留，另加中断通知。
    assert!(
        app.conversation
            .history
            .iter()
            .any(|h| matches!(h, HistoryItem::Message(m) if m.role == Role::Error)),
        "the interrupt memo is in history"
    );
    assert!(
        app.editor.input.text().is_empty(),
        "the composer draft is left untouched (not clobbered by a bogus recall)"
    );
}

/// 中断撤销会丢弃本回合草稿的附件。
#[test]
fn interrupt_turn_undo_discards_a_mid_turn_drafts_attachments() {
    // recall_input 会覆盖回合中敲下的草稿；它的
    // 附件绝不能作为不可见配对残留——它们被丢弃
    // （临时文件交给边界删除）。
    let mut app = fresh();
    app.add_user("Hi");
    app.start_round();
    app.attach_image(PathBuf::from("/tmp/draft.png")); // typed mid-turn
    assert_eq!(app.stop_round(0), Some(InterruptedTurn::Undone));
    assert_eq!(app.editor.input.text(), "Hi");
    assert!(app.images.is_empty(), "no unanchored pairs survive");
    assert_eq!(
        app.take_discarded_images(),
        vec![PathBuf::from("/tmp/draft.png")],
        "the clobbered draft's temp file is queued for deletion"
    );
}

/// 中断撤销把一批消息按换行重新拼回草稿。
#[test]
fn interrupt_turn_undo_rejoins_a_batch_with_newlines() {
    // 排队批次把多条用户消息作为一个回合发出；撤销时
    // 按换行重新拼回。
    let mut app = fresh();
    app.add_user("first");
    app.add_user("second");
    app.start_round();
    assert_eq!(app.stop_round(0), Some(InterruptedTurn::Undone));
    assert_eq!(app.editor.input.text(), "first\nsecond");
    assert!(app.conversation.history.is_empty());
}

/// 中断撤销只收回本回合自己的那条消息。
#[test]
fn interrupt_turn_undo_only_reclaims_the_current_turns_message() {
    // 已完成的上一回合不动；只回滚刚提交的
    // 消息（尾部用户消息属于当前回合）。
    let mut app = fresh();
    app.add_user("old");
    app.record_message(Role::Assistant, "a reply");
    app.add_user("new");
    app.start_round();
    assert_eq!(app.stop_round(0), Some(InterruptedTurn::Undone));
    assert_eq!(app.editor.input.text(), "new");
    assert_eq!(
        roles(&app),
        vec![Role::User, Role::Assistant],
        "only the new user message was removed"
    );
    assert_eq!(message_at(&app, 0).text, "old");
}

/// 中断把运行中的工具标为失败。
#[test]
fn interrupt_turn_resolves_a_running_tool_as_failed() {
    let mut app = fresh();
    app.start_round();
    app.chunk("before the cell ");
    app.begin_tool("Bash", "sleep 100"); // flush happens loop-side; buffer keeps streaming
    let InterruptedTurn::Kept { tools, .. } = app.stop_round(0).expect("a turn was active") else {
        panic!("streamed output is kept, not undone");
    };
    let [cell] = tools.as_slice() else {
        panic!("the running cell was resolved: {tools:?}");
    };
    assert_eq!(cell.status, ToolStatus::Failed);
    assert_eq!(cell.output, INTERRUPT_TOOL_OUTPUT);
    assert!(app.current_tool().is_none(), "no cell left running");
    assert!(
        app.conversation
            .history
            .iter()
            .any(|item| matches!(item, HistoryItem::Tool(t) if t.status == ToolStatus::Failed)),
        "the cancelled cell is recorded in history"
    );
}

/// 按顺序取出 `app` 历史里的工具记录。
fn tool_records(app: &App) -> Vec<&ToolCall> {
    app.conversation
        .history
        .iter()
        .filter_map(|item| match item {
            HistoryItem::Tool(cell) => Some(cell),
            _ => None,
        })
        .collect()
}

/// 批次中途中断同时解决运行中的调用和所有等待的兄弟。
#[test]
fn interrupt_mid_batch_resolves_the_running_call_and_every_waiting_sibling() {
    // 并行批次中按 Esc：运行中（队首）的调用以及
    // 排在它后面每个 `⎿ Waiting…` 兄弟都按 `Interrupted by user` 解决，
    // 保持批次顺序，且逐个记录——这样转录为模型发起的每个
    // 调用保留单元格，下一回合的上下文也能
    // 重放整轮（docs/input/interrupt.md、docs/tools/parallel-tools.md）。
    // 丢掉兄弟会把模型做过的调用从后续一切中抹去
    // （Esc 之后的内容）。
    let mut app = fresh();
    app.start_round();
    app.start_tool_batch(&ping_batch());
    app.begin_tool("Bash", "ping google.com"); // the front is now Running
    let InterruptedTurn::Kept {
        tools,
        notice: memo,
        ..
    } = app.stop_round(0).expect("a turn was active")
    else {
        panic!("a running cell means output streamed — kept, not undone");
    };
    let resolved: Vec<(&str, ToolStatus, &str)> = tools
        .iter()
        .map(|cell| (cell.args.as_str(), cell.status, cell.output.as_str()))
        .collect();
    assert_eq!(
        resolved,
        vec![
            ("ping google.com", ToolStatus::Failed, INTERRUPT_TOOL_OUTPUT),
            (
                "ping facebook.com",
                ToolStatus::Failed,
                INTERRUPT_TOOL_OUTPUT
            ),
            ("ping x.com", ToolStatus::Failed, INTERRUPT_TOOL_OUTPUT),
        ]
    );
    assert!(app.tool_queue().is_empty(), "nothing is left live");
    assert_eq!(
        tool_records(&app),
        tools.iter().collect::<Vec<_>>(),
        "every call is recorded, in the batch's order"
    );
    assert_eq!(memo, Some(INTERRUPT_NOTICE));
    assert!(
        matches!(app.conversation.history.last(), Some(HistoryItem::Message(m)) if m.role == Role::Error),
        "the memo closes the turn, after every cell: {:?}",
        app.conversation.history
    );
}

/// 整批都在等待时，中断解决每一个调用。
#[test]
fn interrupt_while_the_whole_batch_still_waits_resolves_every_call() {
    // 批准接缝先于调用的 ToolStart，所以队首调用
    // 等待权限提示（或自动模式的分类器）时，批次里每个
    // 单元格仍显示 `⎿ Waiting…`（即报告的情形）。此处 Esc 也是
    // 普通中断：批次已在屏幕上，因此回合保留而
    // 不撤销，每个调用都解决，包括队首。
    let mut app = fresh();
    app.add_user("ping them all");
    app.start_round();
    app.start_tool_batch(&ping_batch());
    let Some(InterruptedTurn::Kept {
        tools,
        notice: memo,
        ..
    }) = app.stop_round(0)
    else {
        panic!("an announced batch is output — kept, not undone");
    };
    assert_eq!(tools.len(), 3, "{tools:?}");
    assert!(
        tools
            .iter()
            .all(|cell| cell.status == ToolStatus::Failed && cell.output == INTERRUPT_TOOL_OUTPUT),
        "{tools:?}"
    );
    assert_eq!(tool_records(&app).len(), 3);
    assert_eq!(memo, Some(INTERRUPT_NOTICE));
    assert_eq!(
        app.editor.input.text(),
        "",
        "nothing was pulled back into the composer"
    );
}

/// 失败时解决批次里的所有调用。
#[test]
fn fail_stream_mid_batch_resolves_every_call_in_the_batch() {
    // 中断的错误路径孪生：后端在批次中途死亡，会让
    // 运行调用和每个 `⎿ Waiting…` 兄弟欠下永远不会到来的
    // ToolEnd。它们全部按 `Interrupted by a backend error` 解决，
    // 排在红色通知之前，而不是让兄弟消失。
    let mut app = fresh();
    app.start_round();
    app.start_tool_batch(&ping_batch());
    app.begin_tool("Bash", "ping google.com");
    let breakage = app.break_round("network down").expect("was streaming");
    let args: Vec<&str> = breakage
        .tools
        .iter()
        .map(|cell| cell.args.as_str())
        .collect();
    assert_eq!(args, ["ping google.com", "ping facebook.com", "ping x.com"]);
    assert!(
        breakage
            .tools
            .iter()
            .all(|cell| cell.status == ToolStatus::Failed && cell.output == ERROR_TOOL_OUTPUT),
        "{:?}",
        breakage.tools
    );
    assert!(app.tool_queue().is_empty(), "no phantom waiting cell");
    let shape: Vec<bool> = app
        .conversation
        .history
        .iter()
        .map(|item| matches!(item, HistoryItem::Tool(_)))
        .collect();
    assert_eq!(
        shape,
        [true, true, true, false],
        "three cells, then the memo"
    );
}

/// 中断一个流出过内容的回合，交回保留路径构造的
/// 回执（`docs/input/interrupt.md`，“被中断的回合保留的
/// 回执”）。
fn finish_and_keep(app: &mut App, elapsed_secs: u64) -> Option<TurnSummary> {
    let InterruptedTurn::Kept {
        summary: receipt, ..
    } = app.stop_round(elapsed_secs).expect("a turn was active")
    else {
        panic!("a turn that produced output is kept, not undone");
    };
    receipt
}

/// 被中断的回合交回自己的回执。
#[test]
fn an_interrupted_turn_hands_back_its_receipt() {
    // 对流出过内容的回合按 Esc：与正常回合结束时相同的摘要——
    // 该行所穿动词的过去式、边界的耗时，以及
    // 该行显示的计数——交给边界记录在通知下方，
    // 于是停止回合不再抹掉它已付出的代价。
    let mut app = fresh();
    app.set_clock(|| STAMP.to_string());
    app.add_user("Hi");
    app.start_round();
    app.mark_prompt("Hi");
    let done_verb = app.snapshot().unwrap().done_verb;
    app.chunk("half a rep");
    let tally = app.snapshot().unwrap().tokens;
    let receipt = finish_and_keep(&mut app, 8).expect("a kept turn keeps its receipt");
    assert_eq!(receipt.verb, done_verb, "the verb the line wore");
    assert_eq!(receipt.secs, 8, "the boundary-supplied duration");
    assert_eq!(receipt.timestamp, STAMP, "stamped like every recorded item");
    assert_eq!(receipt.tokens, 0, "no usage frame reported anything");
    assert_eq!(
        receipt.estimated, tally,
        "the line's whole tally, every token of it the app's estimate"
    );
    assert!(!app.running(), "the live status still clears");
}

/// 中断回执只构造，不写进历史。
#[test]
fn the_interrupted_receipt_is_built_not_recorded() {
    // take_turn_summary 的拆分：边界要等回合中扣住的
    // 后台完成记录结算之后才记录回执，这样它们就像
    // 落在正常回合摘要上方那样排在回执上方。
    let mut app = fresh();
    app.start_round();
    app.chunk("text");
    let receipt = finish_and_keep(&mut app, 3).expect("a receipt");
    assert!(
        !app.conversation
            .history
            .iter()
            .any(|item| matches!(item, HistoryItem::Summary(_))),
        "interrupt_turn records the memo, not the receipt"
    );
    app.record_turn_summary(receipt.clone());
    assert!(
        matches!(
            app.conversation.history.as_slice(),
            [
                HistoryItem::Message(partial),
                HistoryItem::Message(memo),
                HistoryItem::Summary(closing),
            ] if partial.role == Role::Assistant
                && memo.text == INTERRUPT_NOTICE
                && *closing == receipt
        ),
        "the partial, the memo, then the receipt closing the turn: {:?}",
        app.conversation.history
    );
}

/// 回执把上报用量和估算用量分开保存。
#[test]
fn the_interrupted_receipt_keeps_reported_usage_apart_from_the_estimate() {
    // 一轮结束——它那一帧把计数吸附到提供方自己的
    // 数字——下一轮一直流到 Esc。那一轮从不
    // 上报，所以它那份只能是估算：回执保留
    // 提供方的 token 原值，其余记为 `estimated`，
    // 缓存两半只来自那一帧（docs/providers/prompt-caching.md）。
    let mut app = fresh();
    app.start_round();
    app.apply_usage(&zeroth_kernel::stream::TokenUsage {
        input: 20_000,
        output: 300,
        cached: 8_000,
        cache_write: 1_200,
        ..zeroth_kernel::stream::TokenUsage::default()
    });
    app.chunk("the next round's half a reply");
    let tally = app.snapshot().unwrap().tokens;
    let receipt = finish_and_keep(&mut app, 41).expect("a receipt");
    assert_eq!(receipt.tokens, 20_300, "what the frame reported");
    assert!(receipt.estimated > 0, "the cut round streamed");
    assert_eq!(
        receipt.tokens + receipt.estimated,
        tally,
        "the two halves add up to the line's tally"
    );
    assert_eq!((receipt.cached, receipt.cache_write), (8_000, 1_200));
}

/// 自上次绘制后没有新内容时，中断不做估算。
#[test]
fn an_interrupt_with_nothing_streamed_since_the_frame_estimates_nothing() {
    // 单独调用运行中、其轮次的帧已吸附计数后按 Esc：
    // 回执上每个 token 都来自提供方。若在调用解决后
    // 再取回执，就会把 `Interrupted by user` 的答复
    // 算进去——那是下一请求的上传，不是本回合的。
    let mut app = fresh();
    app.start_round();
    app.chunk("let me run it");
    app.flush_segment();
    app.apply_usage(&usage_of(12_000, 150));
    app.begin_tool("Bash", "sleep 100");
    let receipt = finish_and_keep(&mut app, 30).expect("a receipt");
    assert_eq!((receipt.tokens, receipt.estimated), (12_150, 0));
}

/// 回执沿用最后一帧画出的动词。
#[test]
fn the_interrupted_receipt_names_the_verb_the_last_frame_drew() {
    // 正常回合的规则：边界时钟可能越过了没有帧画出的
    // 轮换，回执仍点名屏幕上那个动词。
    let mut app = fresh();
    app.start_round();
    app.chunk("text");
    verbs_at(&mut app, Duration::from_millis(29_990));
    let receipt = finish_and_keep(&mut app, 30).expect("a receipt");
    assert_eq!(
        receipt.verb, "Worked",
        "the line never showed `Generating…`"
    );
    assert_eq!(receipt.secs, 30, "the time is still the turn's own");
}

/// 回执统计仍在运行的后台 shell。
#[test]
fn the_interrupted_receipt_counts_the_shells_still_running() {
    let mut app = app_with_shells(&["a", "b"]);
    app.start_round();
    app.chunk("text");
    let receipt = finish_and_keep(&mut app, 5).expect("a receipt");
    assert_eq!(
        receipt.shells, 2,
        "Worked for 5s · … · 2 shells still running"
    );
}

/// 正常结束的回合不做估算。
#[test]
fn a_finished_turn_estimates_nothing() {
    // 回执从不是猜测（docs/providers/prompt-caching.md）：正常
    // 回合的 token 只来自帧——没有帧就留空——所以它
    // 没有估算份额，无论实时计数曾显示什么。
    let mut app = fresh();
    app.start_round();
    app.chunk("a reply");
    app.end_round();
    assert_eq!(app.close_round(4).expect("a receipt").estimated, 0);
}

/// 空闲时中断返回 None 且不记录。
#[test]
fn interrupt_turn_when_idle_returns_none_and_records_nothing() {
    let mut app = fresh();
    assert!(app.stop_round(0).is_none());
    assert!(app.conversation.history.is_empty());
}

/// 中断记录盖上时钟时间戳。
#[test]
fn interrupt_turn_stamps_the_records_with_the_clock() {
    let mut app = fresh();
    app.set_clock(|| "03:20 AM".to_string());
    app.start_round();
    app.chunk("partial");
    app.stop_round(0).expect("a turn was active");
    assert_eq!(message_at(&app, 0).timestamp, "03:20 AM");
    assert_eq!(message_at(&app, 1).timestamp, "03:20 AM");
}

/// 冲刷流式段落记下文本，并重开一个空缓冲。
#[test]
fn flush_streaming_segment_records_text_and_reopens_an_empty_buffer() {
    let mut app = fresh();
    app.start_round();
    app.chunk("before the cell");
    let flushed = app.flush_segment().expect("buffered text");
    assert_eq!(flushed, "before the cell");
    // 流保持打开，并换一个空缓冲给下一段。
    assert!(app.is_streaming());
    assert_eq!(app.reply_so_far(), Some(""));
    assert_eq!(
        app.conversation.history.last(),
        Some(&HistoryItem::Message(Message {
            role: Role::Assistant,
            text: "before the cell".to_string(),
            timestamp: String::new(),
            images: Vec::new(),
        }))
    );
}

/// 空缓冲冲刷不记录。
#[test]
fn flush_streaming_segment_with_an_empty_buffer_records_nothing() {
    let mut app = fresh();
    app.start_round(); // empty buffer
    assert!(app.flush_segment().is_none());
    assert!(
        app.conversation.history.is_empty(),
        "nothing buffered, nothing recorded"
    );
    assert!(app.is_streaming(), "the stream stays open");
}

/// 空闲时冲刷返回 None。
#[test]
fn flush_streaming_segment_when_idle_returns_none() {
    let mut app = fresh();
    assert!(app.flush_segment().is_none());
}

/// 结束时末段为空则不记录。
#[test]
fn finish_stream_with_an_empty_final_segment_records_nothing() {
    // 工具调用之后立刻结束的回合（没有尾随文本）不能
    // 留下幽灵般的空助手消息。
    let mut app = fresh();
    app.start_round();
    assert!(app.end_round().is_none());
    assert!(app.conversation.history.is_empty());
    assert!(!app.is_streaming());
}

/// 文本与工具调用按实际发生顺序交错记录。
#[test]
fn a_turn_interleaves_text_and_a_tool_call_in_order() {
    // 文本 → 工具 → 文本，和 dummy 后端流出的顺序一致。历史
    // 必须按顺序保存两段助手文本，工具夹在中间。
    let mut app = fresh();
    app.start_round();
    app.chunk("let me check");
    app.flush_segment(); // text before the cell becomes its own message
    app.begin_tool("Bash", "ls");
    app.close_tool("a\nb", true);
    app.chunk("all done");
    app.end_round();

    match app.conversation.history.as_slice() {
        [
            HistoryItem::Message(first),
            HistoryItem::Tool(cell),
            HistoryItem::Message(last),
        ] => {
            assert_eq!(first.text, "let me check");
            assert_eq!(first.role, Role::Assistant);
            assert_eq!(cell.name, "Bash");
            assert_eq!(cell.status, ToolStatus::Ok);
            assert_eq!(last.text, "all done");
        }
        other => panic!("unexpected interleaving: {other:?}"),
    }
}

/// Tab 排下的后续项每次只取走一个回合。
#[test]
fn tab_follow_ups_drain_one_turn_at_a_time() {
    // 每批自成一个回合：取队首先拿到被收回的消息
    // （它们属于刚结束的回合），然后是 Tab 后续项——
    // 顺序回合，而不是合并成一团。
    let mut app = fresh();
    app.start_round();
    app.editor.input = TextArea::from_text("later");
    app.on_key(press(KeyCode::Tab));
    app.editor.input = TextArea::from_text("first");
    app.on_key(press(KeyCode::Enter));
    app.reclaim_steered();
    assert_eq!(
        app.drain_next_batch(),
        Some(batch(&["first"])),
        "the first queue goes first"
    );
    assert_eq!(
        app.drain_next_batch(),
        Some(batch(&["later"])),
        "the Tab follow-up next"
    );
    assert!(app.drain_next_batch().is_none());
}

/// 回合中在空输入区按 Tab 什么也不做。
#[test]
fn tab_on_an_empty_composer_mid_turn_is_a_no_op() {
    let mut app = fresh();
    app.start_round();
    assert_eq!(app.on_key(press(KeyCode::Tab)), Action::None);
    assert!(
        app.composer.queued.is_empty(),
        "nothing to queue from an empty composer"
    );
}

/// Esc 的粘滞性：同一 token 内继续打字不会重开浮层。
#[test]
fn esc_is_sticky_typing_within_the_same_token_does_not_reopen() {
    let mut app = fresh();
    type_str(&mut app, "/he");
    app.on_key(press(KeyCode::Esc)); // dismiss
    assert!(app.command_menu.is_none());
    app.on_key(press(KeyCode::Char('l'))); // still within "/hel"
    assert!(
        app.command_menu.is_none(),
        "stays dismissed while editing the same token"
    );
}

/// 回合中 /clear 清掉流式状态且不记录。
#[test]
fn clear_mid_turn_wipes_the_streaming_state_and_records_nothing() {
    // 回合中 `/clear` 是一次击杀：循环取消并回收
    // 后端（main.rs）；应用侧不能留下半点
    // 半途回合的痕迹——没有部分文本、运行中工具、实时状态
    // 或中断通知——否则新账面并不干净。
    let mut app = fresh();
    app.add_user("old message");
    app.start_round();
    app.chunk("half a rep");
    app.begin_tool("read_file", "src/app.rs");
    type_str(&mut app, "/clear");
    assert_eq!(app.on_key(press(KeyCode::Enter)), Action::Clear);
    assert!(
        app.conversation.history.is_empty(),
        "no partial/memo/receipt recorded"
    );
    assert!(!app.is_streaming(), "the streaming buffer was dropped");
    assert!(!app.running(), "the live status cleared");
    assert!(app.current_tool().is_none(), "the running cell was dropped");
}

/// 撤销 /init 回合恢复命令行，而不是那段长提示词。
#[test]
fn esc_undo_of_an_init_turn_restores_the_command_not_the_prompt() {
    // 流开始前按 Esc 会把提交撤销回
    // 输入区（docs/input/interrupt.md）。对 /init 回合，用户输入的是
    // `/init`，不是那 1.8KB 预置提示词——把用户从未持有的文本
    // 灌回输入区（紧接着 Ctrl+C 还会把它
    // 记进 ↑ 召回）会破坏“不召回”的保证，因此撤销
    // 恢复命令本身并重开面板：正是提交前的
    // 原状。
    let mut app = fresh();
    type_str(&mut app, "/init");
    let Action::Submit(text) = app.on_key(press(KeyCode::Enter)) else {
        panic!("idle /init submits");
    };
    app.add_user(&text); // mirror start_turn's recording
    app.start_round();
    assert_eq!(app.stop_round(0), Some(InterruptedTurn::Undone));
    assert_eq!(
        app.editor.input.text(),
        "/init",
        "the command, not the prompt"
    );
    assert!(
        app.command_menu.is_some(),
        "the palette reopens on the recalled command"
    );
    assert!(
        app.conversation.history.is_empty(),
        "the submission rolled back"
    );
}

/// 回合中 /init 的 Tab 用来循环选项，而不是排队字面量。
#[test]
fn init_mid_turn_tab_cycles_instead_of_queueing_literal() {
    // 面板打开时 Tab 属于标签条，而回合中它
    // 又是“排为新批次”键——menu_open 分支必须继续
    // 获胜，否则 `/init` 上按 Tab 会把字面文本悄悄排成
    // 给模型的消息。回车是接受键，繁忙时以
    // 提示拒绝。
    let mut app = fresh();
    app.add_user("hello");
    app.start_round();
    type_str(&mut app, "/init");
    assert_eq!(app.on_key(press(KeyCode::Tab)), Action::None);
    assert!(
        app.composer.queued.is_empty(),
        "the literal \"/init\" was not queued as a message"
    );
    assert_eq!(
        app.on_key(press(KeyCode::Enter)),
        Action::Toast(INIT_BUSY_NOTICE.to_string()),
    );
}

/// 回合进行中 /init 被拒绝并给出提示。
#[test]
fn init_mid_turn_is_rejected_with_a_toast() {
    // 里 /init 的 available_during_task 为 false——提交会
    // 与运行中的流赛跑出第二个回合。我们按
    // /compact 的提示模式拒绝；运行中的回合不受影响。
    let mut app = fresh();
    app.add_user("hello");
    app.start_round();
    type_str(&mut app, "/init");
    assert_eq!(
        app.on_key(press(KeyCode::Enter)),
        Action::Toast(INIT_BUSY_NOTICE.to_string()),
    );
    assert!(app.running(), "the running turn is untouched");
}

/// apply_usage 用用量帧更新上下文大小。
#[test]
fn apply_usage_tracks_the_context_size_from_the_usage_frame() {
    // 这一轮的 `input` 是整个重发的上下文，由提供方
    // 计数——在别的东西并入之前就是仪表读数
    // （docs/architecture/token-estimate.md）。
    let mut app = fresh();
    app.add_user("hello");
    app.start_round();
    app.apply_usage(&usage_of(5_000, 200));
    assert_eq!(app.context_used(), 5_000);
}

/// 没有用量帧的回合在结束时估算上下文。
#[test]
fn a_turn_with_no_usage_frame_estimates_the_context_at_turn_end() {
    // dummy 不发用量——估算顶上，让仪表（以及
    // 自动触发）离线也能工作。
    let mut app = fresh();
    app.add_user("hello there");
    app.start_round();
    app.chunk("a reply");
    app.end_round();
    app.close_round(1);
    assert!(app.context_used() > 0);
}

/// 上下文估算把用户指令计入。
#[test]
fn the_context_estimate_counts_the_user_instructions() {
    // 指令随每个请求发送，所以底栏仪表的离线
    // 估算必须像系统提示词一样计入它们。
    let run_turn = |instructions: Option<&str>| {
        let mut app = fresh();
        app.set_user_instructions(instructions.map(str::to_string));
        app.add_user("hello there");
        app.start_round();
        app.chunk("a reply");
        app.end_round();
        app.close_round(1);
        app.context_used()
    };
    let without = run_turn(None);
    let with = run_turn(Some("a long AGENTS.md contributor guide to count"));
    assert!(with > without, "{with} vs {without}");
}

/// 返回最后一条助手消息的文本。
#[test]
fn last_assistant_text_returns_the_last_assistant_message() {
    let mut app = fresh();
    app.add_user("q1");
    app.start_round();
    app.chunk("first answer");
    app.end_round();
    app.add_user("q2");
    app.start_round();
    app.chunk("second answer");
    app.end_round();
    assert_eq!(app.last_assistant_text().as_deref(), Some("second answer"));
}

/// 跳过尾部的非助手记录。
#[test]
fn last_assistant_text_skips_trailing_non_assistant_items() {
    // 后来的用户消息、工具调用或系统通知不能遮住
    // 最后一条*助手*消息——`/copy` 复制模型的最后回复。
    let mut app = fresh();
    app.start_round();
    app.chunk("the answer");
    app.end_round();
    app.begin_tool("Read", "f");
    app.close_tool("out", true);
    app.add_user("a follow-up");
    app.record_system_message("a memo");
    assert_eq!(app.last_assistant_text().as_deref(), Some("the answer"));
}

/// 回车执行 /copy，交回最后一条助手文本。
#[test]
fn enter_runs_copy_returning_the_last_assistant_text() {
    let mut app = fresh();
    app.start_round();
    app.chunk("copy this answer");
    app.end_round();
    type_str(&mut app, "/copy");
    assert_eq!(
        app.on_key(press(KeyCode::Enter)),
        Action::Copy("copy this answer".to_string())
    );
    assert!(app.editor.input.is_empty(), "the command was consumed");
    assert!(app.command_menu.is_none());
}

/// 没有助手消息时 /copy 只给提示。
#[test]
fn copy_with_no_assistant_message_is_a_toast() {
    // 无可复制与 `/export`、`/compact` 的空情形一样——软
    // 拒绝，用户不必保留，所以用同样的普通信息提示，
    // 而非红色失败（docs/ui/toast.md）。
    let mut app = fresh();
    app.add_user("just me");
    type_str(&mut app, "/copy");
    assert_eq!(
        app.on_key(press(KeyCode::Enter)),
        Action::Toast(COPY_EMPTY_NOTICE.to_string())
    );
    assert!(app.editor.input.is_empty(), "the /copy token was consumed");
}

/// 回合中 /copy 直接派发，而不是排队。
#[test]
fn copy_dispatches_mid_turn_instead_of_queuing() {
    // `/copy` 在任务中可用：面板回车优先于
    // 回合中队列，复制最后一条*已完成*的回答（不是
    // 流式缓冲）。
    let mut app = fresh();
    app.start_round();
    app.chunk("earlier answer");
    app.end_round();
    app.start_round();
    app.chunk("streaming, not yet recorded");
    type_str(&mut app, "/copy");
    assert_eq!(
        app.on_key(press(KeyCode::Enter)),
        Action::Copy("earlier answer".to_string()),
        "the palette runs /copy mid-turn rather than queuing it"
    );
    assert!(app.composer.queued.is_empty(), "nothing was queued");
}

// --- 实时状态指示（见 docs/ui/status-indicator.md） ---

/// 空闲没有状态，begin_stream 才建立状态。
#[test]
fn idle_has_no_status_and_begin_stream_starts_one() {
    let mut app = fresh();
    assert!(!app.running(), "no turn in flight when idle");
    assert!(app.snapshot().is_none());
    app.start_round();
    assert!(app.running(), "a turn is in flight while streaming");
    let status = app.snapshot().expect("a status once streaming");
    assert!(
        STATUS_VERBS.iter().any(|verb| verb.working == status.verb),
        "a working verb is chosen: {:?}",
        status.verb
    );
    assert_eq!(status.tokens, 0, "no tokens counted yet (the '0s' state)");
    assert_eq!(status.arrow, TokenArrow::Down);
    assert_eq!(status.thinking, None, "not thinking yet");
}

/// 每个状态动词都有自己的过去式配对。
#[test]
fn every_status_verb_pairs_with_its_own_past_tense() {
    // 摘要读取该行所穿的条目，所以一个条目的两种形式
    // 必须同属一个动词——改表绝不能留下 `Brewing…` 结算成
    // `Cooked for 12s` 的情况——且任何形式都不得重复，否则
    // 轮换可能连续显示同一个词
    // （docs/ui/status-indicator.md）。表以中性词 `Working` 开头，
    // 会话首回合、代理回合和 /spinner 预览都从它开始。
    assert_eq!(
        STATUS_VERBS[0],
        StatusVerb {
            working: "Working",
            done: "Worked",
        }
    );
    for (i, verb) in STATUS_VERBS.iter().enumerate() {
        let stem = verb.working.strip_suffix("ing").expect("a live -ing form");
        assert!(
            verb.done.starts_with(stem) && verb.done.ends_with("ed"),
            "{verb:?} pairs one verb with its own past tense"
        );
        assert!(
            STATUS_VERBS[i + 1..]
                .iter()
                .all(|other| other.working != verb.working && other.done != verb.done),
            "{verb:?} appears once"
        );
    }
}

/// 冒烟脚本的摘要模式遵循动词表。
#[test]
fn the_smoke_scripts_summary_patterns_follow_the_verb_table() {
    // 冒烟脚本用一条点名所有过去式的模式等待“回合已结算”
    // ——超过 30 秒的回合结束动词与开始时不同——
    // 而在一屏上区分回合的各个阶段也点名每个回合自己的
    // 动词。这里增删或重排动词而那边没跟上，
    // 就会让阶段超时或结算到错误回合，所以每一份
    // 副本都钉在动词表上。
    let past: Vec<&str> = STATUS_VERBS.iter().map(|verb| verb.done).collect();
    // 每份副本都必须用同一个变量名与同一串值：名字一旦分叉，改一处就会
    // 让另一处的阶段超时，而这种失败极难定位。
    let pattern_value = format!("({}) for [0-9]", past.join("|"));
    let pattern = format!("SUMMARY_RE='{pattern_value}'");
    let mut required: Vec<(&str, String)> = [
        "scripts/smoke/lib.sh",
        "scripts/live_smoke.sh",
        "scripts/cursor_hide_check.sh",
        "scripts/paste_mem.sh",
    ]
    .into_iter()
    .map(|script| (script, pattern.clone()))
    .collect();
    for (turn, done) in past.iter().take(3).enumerate() {
        required.push((
            "scripts/smoke/lib.sh",
            format!("SUMMARY_TURN{}=\"{done} for\"", turn + 1),
        ));
    }
    for (script, line) in required {
        let path = format!("{}/../../{script}", env!("CARGO_MANIFEST_DIR"));
        let text = std::fs::read_to_string(&path).expect("the script exists");
        let found = text.lines().any(|candidate| candidate.trim_start() == line);
        assert!(found, "{script} must define {line}");
    }
}

/// 摘要是那一行所显示动词的过去式。
#[test]
fn the_summary_is_the_past_tense_of_the_verb_the_line_wore() {
    // 这是一致性，不是再掷一次骰子：显示 `Working…` 的行
    // 结算为 `Worked for …`，沿表依此类推，每个动词
    // 跑一个短回合（docs/ui/status-indicator.md）。
    let mut app = fresh();
    for verb in STATUS_VERBS {
        app.start_round();
        assert_eq!(app.snapshot().unwrap().verb, verb.working);
        app.chunk("a reply");
        app.end_round();
        let receipt = app.close_round(12).expect("a turn was active");
        assert_eq!(receipt.verb, verb.done, "the past tense of {verb:?}");
    }
}

/// 逐回合动词随回合更替。
#[test]
fn the_per_turn_verb_changes_from_one_turn_to_the_next() {
    // 确定但有变化：连续回合依次选取注册表里的下一个
    // 动词，演示不至于单调。
    let mut app = fresh();
    app.start_round();
    let first = app.snapshot().unwrap().verb;
    app.end_round();
    app.close_round(1);
    app.start_round();
    let second = app.snapshot().unwrap().verb;
    assert_ne!(first, second, "the next turn picks a different verb");
    assert_eq!(first, STATUS_VERBS[0].working);
    assert_eq!(second, STATUS_VERBS[1].working);
}

/// 按边界每次绘制前的方式注入 `elapsed`，再读取该行
/// 随后显示的动词对。
fn verbs_at(app: &mut App, elapsed: Duration) -> (&'static str, &'static str) {
    app.set_status_times(elapsed, None);
    let status = app.snapshot().expect("a turn in flight");
    (status.verb, status.done_verb)
}

/// 状态动词每三十秒轮换一次。
#[test]
fn the_status_verb_moves_on_every_thirty_seconds() {
    // 回合自己的时钟驱动轮换：短回合保持一个动词，
    // 长回合每半分钟换一个新词（docs/ui/status-indicator.md）。
    let mut app = fresh();
    app.start_round();
    assert_eq!(
        verbs_at(&mut app, Duration::from_millis(29_999)),
        ("Working", "Worked"),
        "the opening verb holds for the whole first half minute"
    );
    assert_eq!(
        verbs_at(&mut app, Duration::from_secs(30)),
        ("Generating", "Generated")
    );
    assert_eq!(
        verbs_at(&mut app, Duration::from_secs(65)),
        ("Pondering", "Pondered")
    );
}

/// 轮换绕动词表回环。
#[test]
fn the_rotation_wraps_around_the_table() {
    let mut app = fresh();
    app.start_round();
    let lap = VERB_ROTATION * u32::try_from(STATUS_VERBS.len()).expect("a short table");
    assert_eq!(verbs_at(&mut app, lap).0, STATUS_VERBS[0].working);
    assert_eq!(
        verbs_at(&mut app, lap + VERB_ROTATION).0,
        STATUS_VERBS[1].working
    );
}

/// 摘要跟随轮换到的那个动词。
#[test]
fn the_summary_follows_the_verb_the_line_rotated_to() {
    let mut app = fresh();
    app.start_round();
    verbs_at(&mut app, Duration::from_secs(45));
    app.end_round();
    let receipt = app.close_round(45).expect("a turn was active");
    assert_eq!(
        receipt.verb, "Generated",
        "the line last said `Generating…`"
    );
}

/// 摘要点名最后一帧画出的动词。
#[test]
fn the_summary_names_the_verb_the_last_frame_drew() {
    // 边界在回合结束时的时钟可能越过了没有帧画出的
    // 轮换；摘要仍点名屏幕上显示的东西。
    let mut app = fresh();
    app.start_round();
    verbs_at(&mut app, Duration::from_millis(29_990));
    app.end_round();
    let receipt = app.close_round(30).expect("a turn was active");
    assert_eq!(
        receipt.verb, "Worked",
        "the line never showed `Generating…`"
    );
    assert_eq!(receipt.secs, 30, "the time is still the turn's own");
}

/// 下一回合从上次显示的动词之后开始。
#[test]
fn the_next_turn_opens_on_the_verb_after_the_last_one_shown() {
    // 轮换到 `Generating…` 的回合把 `Pondering…` 交给下一个——
    // 绝不复用上方摘要刚点名的动词。
    let mut app = fresh();
    app.start_round();
    verbs_at(&mut app, Duration::from_secs(45));
    app.end_round();
    app.close_round(45);
    app.start_round();
    assert_eq!(app.snapshot().unwrap().verb, "Pondering");
}

/// 被中断的回合也把最后的动词交给下一回合。
#[test]
fn an_interrupted_turn_hands_on_its_last_verb_too() {
    // 行走随行内容移动，而不是随哪个回合结束运行——
    // 被中断回合的回执也像正常回合摘要那样
    // 点名它移到的动词。
    let mut app = fresh();
    app.start_round();
    app.chunk("partial");
    verbs_at(&mut app, Duration::from_secs(31));
    let receipt = finish_and_keep(&mut app, 31).expect("a receipt");
    assert_eq!(
        receipt.verb, "Generated",
        "the line last said `Generating…`"
    );
    app.start_round();
    assert_eq!(app.snapshot().unwrap().verb, "Pondering");
}

/// 固定动词的回合不轮换，也不推进行走。
#[test]
fn fixed_verb_turns_never_rotate_nor_move_the_walk() {
    // `Running…` 与 `Compacting…` 命名的是操作而非心情：时钟
    // 从不让它们前进，它们把行走停在最后一个 AI 回合
    // 离开的位置。
    let mut app = fresh();
    app.begin_shell("sleep 95");
    assert_eq!(verbs_at(&mut app, Duration::from_secs(95)).0, SHELL_VERB);
    app.close_tool("", true);
    app.end_round();
    app.close_round(95);
    app.begin_compact(false);
    assert_eq!(verbs_at(&mut app, Duration::from_secs(95)).0, COMPACT_VERB);
    app.finish_compact(95);
    app.start_round();
    assert_eq!(app.snapshot().unwrap().verb, STATUS_VERBS[0].working);
}

/// 流式 chunk 让 ↓ 方向的 token 计数增长。
#[test]
fn push_chunk_grows_the_token_tally_pointing_down() {
    let mut app = fresh();
    app.start_round();
    app.chunk("some words here");
    let before = app.snapshot().unwrap().tokens;
    assert!(before > 0, "streamed text counts tokens");
    assert_eq!(app.snapshot().unwrap().arrow, TokenArrow::Down);
    app.chunk(" and more");
    assert!(
        app.snapshot().unwrap().tokens > before,
        "the tally only grows"
    );
}

/// 用户输入增加 ↑ 方向的 token 计数。
#[test]
fn count_user_input_adds_tokens_pointing_the_arrow_up() {
    // 用户刚发出的消息按上传输入计入计数
    // （箭头 ↑），于是模型在首个 chunk 前预热时
    // 状态显示 `↑ N tokens`。
    let mut app = fresh();
    app.start_round();
    app.mark_prompt("a user message worth several tokens");
    let status = app.snapshot().unwrap();
    assert!(status.tokens > 0, "the user message is counted");
    assert_eq!(status.arrow, TokenArrow::Up, "uploaded input → ↑");
}

/// 没有活动回合时，用户输入不计数。
#[test]
fn count_user_input_is_a_noop_when_no_turn_is_active() {
    let mut app = fresh();
    app.mark_prompt("nothing is streaming yet");
    assert!(app.turn.status.is_none(), "no status to count into");
}

/// 用户输入之后，第一个 chunk 把箭头翻回 ↓。
#[test]
fn the_first_chunk_flips_the_arrow_back_down_after_the_user_input() {
    let mut app = fresh();
    app.start_round();
    app.mark_prompt("hello");
    let input_tokens = app.snapshot().unwrap().tokens;
    assert_eq!(app.snapshot().unwrap().arrow, TokenArrow::Up);
    app.chunk("hi there");
    let status = app.snapshot().unwrap();
    assert_eq!(status.arrow, TokenArrow::Down, "streaming output → ↓");
    assert!(
        status.tokens > input_tokens,
        "the reply's tokens add on top of the counted input"
    );
}

/// 工具增加计数并把箭头翻到 ↑，但不重置累计。
#[test]
fn a_tool_adds_to_the_tally_and_flips_the_arrow_up_without_resetting() {
    // “不要从响应计数重置已有 token 数，只累加
    // 并使用上箭头”——工具输出被*加到*累计值上。
    let mut app = fresh();
    app.start_round();
    app.chunk("the streamed reply so far");
    let after_text = app.snapshot().unwrap().tokens;
    app.begin_tool("Read", "f");
    app.close_tool("a multi line\ntool output blob", true);
    let status = app.snapshot().unwrap();
    assert!(
        status.tokens > after_text,
        "the cell's output is added on top: {} !> {after_text}",
        status.tokens
    );
    assert_eq!(status.arrow, TokenArrow::Up, "arrow flips up after a cell");
}

/// 工具之后恢复流式，箭头转回 ↓。
#[test]
fn streaming_again_after_a_tool_points_the_arrow_back_down() {
    let mut app = fresh();
    app.start_round();
    app.begin_tool("Read", "f");
    app.close_tool("out", true);
    assert_eq!(app.snapshot().unwrap().arrow, TokenArrow::Up);
    app.chunk("more reply text");
    assert_eq!(
        app.snapshot().unwrap().arrow,
        TokenArrow::Down,
        "resuming the reply points the arrow back down"
    );
}

/// 思考 chunk 增长 ↓ 计数，且不改动回复。
#[test]
fn thinking_chunks_grow_the_tally_pointing_down_without_touching_the_reply() {
    // 推理增量像回复文本一样计入实时计数（它们也是
    // 流式输出，所以用 ↓——即便紧随工具的 ↑），但文本
    // 本身不透明：从不进入回复缓冲。
    let mut app = fresh();
    app.start_round();
    app.chunk("reply so far ");
    app.begin_tool("Read", "f");
    app.close_tool("out", true);
    let before = app.snapshot().unwrap().tokens;
    assert_eq!(app.snapshot().unwrap().arrow, TokenArrow::Up);
    app.push_thinking("weighing the options carefully");
    let status = app.snapshot().unwrap();
    assert!(status.tokens > before, "reasoning text counts tokens");
    assert_eq!(status.arrow, TokenArrow::Down, "thinking streams down");
    assert_eq!(
        app.reply_so_far(),
        Some("reply so far "),
        "the reply buffer is untouched by reasoning text"
    );
}

/// 空闲时 push_thinking 无效果。
#[test]
fn push_thinking_is_a_no_op_when_idle() {
    let mut app = fresh();
    app.push_thinking("stray reasoning after the turn ended");
    assert!(app.snapshot().is_none(), "no status conjured up");
    assert_eq!(app.reply_so_far(), None);
}

/// 工具参数生成增长 ↓ 计数，且不改动回复。
#[test]
fn push_tool_call_progress_grows_the_tally_pointing_down_without_touching_the_reply() {
    // 模型*生成*工具调用时，流出的名称/参数
    // 片段计入计数（箭头 ↓——模型输出），让状态
    // 持续跳动，但不透明的 JSON 从不进入回复缓冲。
    let mut app = fresh();
    app.start_round();
    app.chunk("let me check ");
    let before = app.snapshot().unwrap().tokens;
    app.push_tool_call_progress(r#"bash{"command":"ls -la"}"#);
    let status = app.snapshot().unwrap();
    assert!(
        status.tokens > before,
        "the cell-call fragment counts tokens"
    );
    assert_eq!(status.arrow, TokenArrow::Down, "generation streams down");
    assert_eq!(
        app.reply_so_far(),
        Some("let me check "),
        "the reply buffer is untouched by cell-call JSON"
    );
}

/// 空闲时工具参数生成无效果。
#[test]
fn push_tool_call_progress_is_a_no_op_when_idle() {
    let mut app = fresh();
    app.push_tool_call_progress(r#"{"command":"ls"}"#);
    assert!(app.snapshot().is_none(), "no status conjured up");
    assert_eq!(app.reply_so_far(), None);
}

/// apply_usage 把计数吸附到真实总量。
#[test]
fn apply_usage_snaps_the_tally_to_the_real_total() {
    // 提供方的用量帧计入估算从未见过的东西（系统提示词、
    // 重发的上下文），所以它*替换*跳动的估算，
    // 而不是累加——之后的估算再叠在
    // 吸附后的基数上（docs/providers/prompt-caching.md）。
    use zeroth_kernel::stream::TokenUsage;
    let mut app = fresh();
    app.start_round();
    app.chunk("a streamed reply estimate ");
    app.apply_usage(&TokenUsage {
        input: 8080,
        output: 20,
        cached: 8063,
        cache_write: 0,
        ..TokenUsage::default()
    });
    assert_eq!(
        app.snapshot().unwrap().tokens,
        8100,
        "the tally snapped to the real input+output"
    );
    let before = app.snapshot().unwrap().tokens;
    app.chunk("next round streaming ");
    assert!(
        app.snapshot().unwrap().tokens > before,
        "the next round's estimate ticks on top of the snapped base"
    );
}

/// apply_usage 跨 agent 轮次累加。
#[test]
fn apply_usage_accumulates_across_agent_rounds() {
    // 代理回合每轮上报一个用量帧；计数是
    // 计费总和，而非仅最后一轮。
    use zeroth_kernel::stream::TokenUsage;
    let mut app = fresh();
    app.start_round();
    let round = |input, output, cached| TokenUsage {
        input,
        output,
        cached,
        cache_write: 0,
        ..TokenUsage::default()
    };
    app.apply_usage(&round(1000, 50, 0));
    app.apply_usage(&round(1200, 30, 900));
    assert_eq!(app.snapshot().unwrap().tokens, 2280, "both rounds billed");
}

/// 空闲时 apply_usage 无效果。
#[test]
fn apply_usage_is_a_no_op_when_idle() {
    use zeroth_kernel::stream::TokenUsage;
    let mut app = fresh();
    app.apply_usage(&TokenUsage {
        input: 10,
        output: 10,
        cached: 0,
        cache_write: 0,
        ..TokenUsage::default()
    });
    assert!(app.snapshot().is_none(), "no status conjured up");
    app.start_round();
    assert_eq!(
        app.snapshot().unwrap().tokens,
        0,
        "an idle report never leaks into the next turn"
    );
}

/// 回合摘要携带真实用量。
#[test]
fn the_turn_summary_carries_the_real_usage() {
    // 落账的 `Done for Ns` 摘要附上计费 token 及其
    // 缓存份额（若提供方上报了用量）——而下一
    // 回合从零开始（累加器按回合计）。
    use zeroth_kernel::stream::TokenUsage;
    let mut app = fresh();
    app.start_round();
    app.apply_usage(&TokenUsage {
        input: 8080,
        output: 123,
        cached: 8063,
        cache_write: 17,
        ..TokenUsage::default()
    });
    let receipt = app.close_round(12).expect("a turn was active");
    assert_eq!(receipt.tokens, 8203);
    assert_eq!(receipt.cached, 8063);
    assert_eq!(
        receipt.cache_write, 17,
        "the written share rides the receipt too"
    );

    app.start_round();
    let receipt = app.close_round(1).expect("second turn");
    assert_eq!(receipt.tokens, 0, "a usage-less turn reports none");
    assert_eq!(receipt.cached, 0);
    assert_eq!(receipt.cache_write, 0);
}

/// set_status_times 把边界时间写进状态。
#[test]
fn set_status_times_writes_the_boundary_times_onto_the_status() {
    let mut app = fresh();
    app.start_round();
    app.set_status_times(Duration::from_secs(7), Some(Duration::from_secs(2)));
    let status = app.snapshot().unwrap();
    assert_eq!(status.elapsed, Duration::from_secs(7));
    assert_eq!(status.thinking, Some(Duration::from_secs(2)));
    // 思考结束 → 后缀消失。
    app.set_status_times(Duration::from_secs(8), None);
    assert_eq!(app.snapshot().unwrap().thinking, None);
}

/// 空闲时 set_status_times 无效果。
#[test]
fn set_status_times_is_a_no_op_when_idle() {
    let mut app = fresh();
    // 没有回合 → 无处可写。
    app.set_status_times(Duration::from_secs(5), Some(Duration::from_secs(1)));
    assert!(app.snapshot().is_none());
}

/// 新回合没有重试标记。
#[test]
fn a_fresh_turn_has_no_retry() {
    let mut app = fresh();
    app.start_round();
    assert_eq!(app.snapshot().unwrap().retry, None);
}

/// set_retry 在状态上记录当前是第几次尝试。
#[test]
fn set_retry_records_the_attempt_on_the_status() {
    let mut app = fresh();
    app.start_round();
    app.set_retry(2, 3);
    assert_eq!(
        app.snapshot().unwrap().retry,
        Some(RetryInfo { attempt: 2, max: 3 })
    );
}

/// 空闲时 set_retry 无效果。
#[test]
fn set_retry_is_a_no_op_when_idle() {
    let mut app = fresh();
    app.set_retry(1, 3);
    assert!(app.snapshot().is_none());
}

/// 一旦有流式内容就清掉重试标记。
#[test]
fn streamed_content_clears_the_retry_indicator() {
    // 重试意味着请求在出任何字节前失败；一旦内容流出，
    // 尝试就算成功，实时“重试中”指示必须清除。
    let mut app = fresh();
    app.start_round();
    app.set_retry(1, 3);
    app.chunk("hello");
    assert_eq!(app.snapshot().unwrap().retry, None, "a chunk clears it");

    app.set_retry(2, 3);
    app.push_thinking("hmm");
    assert_eq!(
        app.snapshot().unwrap().retry,
        None,
        "a reasoning delta clears it too"
    );
}

// ===== 断线（docs/providers/offline.md） =====

/// 新回合不是离线状态。
#[test]
fn a_fresh_turn_is_not_offline() {
    let mut app = fresh();
    app.start_round();
    assert_eq!(app.snapshot().unwrap().offline, None);
    assert_eq!(app.offline(), None);
}

/// set_offline 记录主机、次数和等待起点。
#[test]
fn set_offline_records_the_host_the_count_and_when_the_wait_began() {
    let mut app = fresh();
    app.start_round();
    app.set_status_times(Duration::from_secs(12), None);
    app.set_offline("api.venice.ai", 1);
    assert_eq!(
        app.offline(),
        Some(&OfflineInfo {
            host: "api.venice.ai".into(),
            attempts: 1,
            began: Duration::from_secs(12),
        })
    );
    // 之后每次失败的尝试都推进次数，并保留这一段断线的
    // 起点，于是 `offline for Ns` 衡量整段故障。
    app.set_status_times(Duration::from_secs(20), None);
    app.set_offline("api.venice.ai", 2);
    let info = app.offline().expect("still offline");
    assert_eq!(info.attempts, 2);
    assert_eq!(info.began, Duration::from_secs(12));
    assert_eq!(
        info.duration(Duration::from_secs(45)),
        Duration::from_secs(33),
        "how long the host has been gone, read off the turn's clock"
    );
}

/// 空闲时 set_offline 无效果。
#[test]
fn set_offline_is_a_no_op_when_idle() {
    let mut app = fresh();
    app.set_offline("api.venice.ai", 1);
    assert!(app.snapshot().is_none());
    assert_eq!(app.offline(), None);
}

/// 请求成功送出就结束等待。
#[test]
fn the_request_getting_through_ends_the_wait() {
    // 第一个回来的东西无论是什么——回复文本、推理增量、
    // 正在生成的工具调用，还是一整批公告（整批送达的
    // 线路不先流增量）——都表示主机回应了。
    type Clear = fn(&mut App);
    let clears: [(&str, Clear); 5] = [
        ("a chunk", |app| app.chunk("hello")),
        ("a reasoning delta", |app| app.push_thinking("hmm")),
        ("a cell-call delta", |app| {
            app.push_tool_call_progress("{\"co")
        }),
        ("a batch announcement", |app| {
            app.start_tool_batch(&[ToolCallSummary {
                call_id: None,
                name: "Bash".into(),
                args: "ls".into(),
            }]);
        }),
        ("a lone call", |app| app.begin_tool("Bash", "ls")),
    ];
    for (what, clear) in clears {
        let mut app = fresh();
        app.start_round();
        app.set_offline("api.venice.ai", 3);
        assert!(app.offline().is_some());
        clear(&mut app);
        assert_eq!(app.offline(), None, "{what} ends the wait");
    }
}

/// 断线与有限重试绝不会同时显示。
#[test]
fn a_lost_connection_and_a_bounded_retry_never_show_together() {
    // 二者是驱动的两种策略，一个请求同时只处于
    // 其中一种：最新公告即状态。
    let mut app = fresh();
    app.start_round();
    app.set_retry(1, 3);
    app.set_offline("api.venice.ai", 1);
    assert_eq!(
        app.snapshot().unwrap().retry,
        None,
        "the outage replaces the retry clause"
    );
    assert!(app.offline().is_some());
    app.set_retry(1, 3);
    assert_eq!(
        app.offline(),
        None,
        "the host answered: a retry replaces the wait"
    );
    assert_eq!(
        app.snapshot().unwrap().retry,
        Some(RetryInfo { attempt: 1, max: 3 })
    );
}

// ===== 回复中途断线（docs/providers/offline.md） =====

/// 按边界（`tui::stream`）的方式折叠一个回复事件，覆盖这些测试
/// 所流的那些事件：先由 [`App::track_attempt`] 记账，再
/// 应用——开启思考显示，让一个阶段打开并结算。
fn feed_event(app: &mut App, event: StreamEvent) {
    app.track_attempt(&event);
    match event {
        StreamEvent::Chunk(text) => app.chunk(&text),
        StreamEvent::ThinkingStart => {
            app.flush_segment();
            app.begin_reasoning();
        }
        StreamEvent::ThinkingChunk(text) => app.push_thinking(&text),
        StreamEvent::ThinkingEnd => {
            app.flush_segment();
            app.finish_reasoning(2);
        }
        StreamEvent::ToolCallDelta(piece) => {
            if app.push_tool_call_fragment(&piece) {
                app.flush_segment();
            }
        }
        StreamEvent::Usage(usage) => app.apply_usage(&usage),
        StreamEvent::ToolBatch(items) => {
            app.flush_segment();
            app.start_tool_batch(&items);
        }
        StreamEvent::ToolStart {
            name,
            args,
            arguments,
            ..
        } => {
            app.flush_segment();
            app.start_tool(&name, &args, arguments.as_deref());
        }
        StreamEvent::ToolEnd { output, ok, .. } => {
            app.close_tool(&output, ok);
        }
        other => panic!("these tests do not stream {other:?}"),
    }
}

/// 基于用户消息开启回合，第一个请求正在流式。
fn streaming_turn() -> App {
    let mut app = fresh();
    app.add_user("explain the parser");
    app.start_round();
    app
}

/// 历史，每项一行——撤回可以取回什么、不能取回什么。
fn transcript(app: &App) -> Vec<String> {
    app.conversation
        .history
        .iter()
        .map(|item| match item {
            HistoryItem::Message(message) => format!("{:?}: {}", message.role, message.text),
            HistoryItem::Reasoning(thought) => format!("thought: {}", thought.text),
            HistoryItem::Tool(call) => format!("cell: {}", call.name),
            _ => "other".to_string(),
        })
        .collect()
}

/// 重试撤回失败尝试流出的回复。
#[test]
fn a_retry_withdraws_the_reply_the_failed_attempt_streamed() {
    let mut app = streaming_turn();
    feed_event(&mut app, StreamEvent::Chunk("Half a rep".into()));
    assert_eq!(
        app.withdraw_attempt(),
        Withdrawn {
            records: 0,
            live: true
        }
    );
    assert_eq!(
        app.reply_so_far(),
        Some(""),
        "the stream stays open for the attempt that follows"
    );
    assert_eq!(transcript(&app), ["User: explain the parser"]);
    // 下一次尝试流进干净缓冲：没有可重复的东西。
    feed_event(&mut app, StreamEvent::Chunk("The whole reply.".into()));
    assert_eq!(app.reply_so_far(), Some("The whole reply."));
}

/// 重试收回失败尝试已经记录的内容。
#[test]
fn a_retry_takes_back_what_the_failed_attempt_recorded() {
    // 思考阶段定稿的文本及它结算出的思考都是该尝试
    // 写下的历史：随它一起被撤回，于是替代它们的回复
    // 是后续上下文唯一重放的内容。
    let mut app = streaming_turn();
    let generation = app.history_generation();
    feed_event(&mut app, StreamEvent::Chunk("First, ".into()));
    feed_event(&mut app, StreamEvent::ThinkingStart);
    feed_event(&mut app, StreamEvent::ThinkingChunk("weighing it".into()));
    feed_event(&mut app, StreamEvent::ThinkingEnd);
    feed_event(&mut app, StreamEvent::Chunk("so the".into()));
    assert_eq!(
        transcript(&app),
        [
            "User: explain the parser",
            "Assistant: First, ",
            "thought: weighing it"
        ]
    );
    assert_eq!(
        app.withdraw_attempt(),
        Withdrawn {
            records: 2,
            live: true
        }
    );
    assert_eq!(transcript(&app), ["User: explain the parser"]);
    assert_eq!(app.reply_so_far(), Some(""));
    assert!(
        app.history_generation() > generation,
        "a non-append mutation: the Ctrl+O cache and the rollout rewrite must see it"
    );
}

/// 重试丢弃未闭合的思考与正在生成的调用。
#[test]
fn a_retry_drops_an_open_thought_and_a_call_being_generated() {
    let mut app = streaming_turn();
    feed_event(&mut app, StreamEvent::ThinkingStart);
    feed_event(&mut app, StreamEvent::ThinkingChunk("weighing".into()));
    assert!(app.withdraw_attempt().live);
    assert_eq!(app.reasoning(), None, "dropped, never settled into a cell");
    assert_eq!(transcript(&app), ["User: explain the parser"]);

    let arguments = r##"{"path": "notes.md", "content": "# Notes\n"}"##;
    let (head, tail) = arguments.split_at(arguments.len() / 2);
    for (name, piece) in [("write", head), ("", tail)] {
        feed_event(
            &mut app,
            StreamEvent::ToolCallDelta(ToolCallFragment {
                index: 0,
                name: name.into(),
                arguments: piece.into(),
            }),
        );
    }
    assert!(
        app.tool_drafts().previews().next().is_some(),
        "the write previews"
    );
    assert!(app.withdraw_attempt().live);
    assert!(
        app.tool_drafts().is_empty(),
        "the half-made call goes with the attempt"
    );
}

/// 重试不会回溯进更早的轮次。
#[test]
fn a_retry_never_reaches_back_into_an_earlier_round() {
    // 第一轮说了话、调用了工具并拿到结果；第二轮
    // 的请求随后断线。只撤回第二轮
    // 的回复。
    let mut app = streaming_turn();
    feed_event(&mut app, StreamEvent::Chunk("Let me look.".into()));
    feed_event(
        &mut app,
        StreamEvent::ToolBatch(vec![ToolCallSummary {
            call_id: None,
            name: "Bash".into(),
            args: "ls".into(),
        }]),
    );
    feed_event(
        &mut app,
        StreamEvent::ToolStart {
            call_id: None,
            name: "Bash".into(),
            args: "ls".into(),
            detail: None,
            arguments: None,
        },
    );
    feed_event(
        &mut app,
        StreamEvent::ToolEnd {
            call_id: None,
            output: "src\n".into(),
            ok: true,
            truncated: false,
            run: zeroth_kernel::stream::ToolRun::default(),
        },
    );
    feed_event(&mut app, StreamEvent::Chunk("The tree has".into()));
    assert_eq!(
        app.withdraw_attempt(),
        Withdrawn {
            records: 0,
            live: true
        }
    );
    assert_eq!(
        transcript(&app),
        [
            "User: explain the parser",
            "Assistant: Let me look.",
            "cell: Bash"
        ]
    );
}

/// 轮次边界即便什么都没记录，也关闭撤回标记。
#[test]
fn a_round_boundary_closes_the_mark_even_when_it_records_nothing() {
    // 一轮先思考、说话，然后停在用量帧上：
    // 该帧就是那个请求的结束。之后流式的新尝试
    // 是另一个请求，它的撤回不会动已完成轮次的文本
    // 和思考。
    let mut app = streaming_turn();
    feed_event(&mut app, StreamEvent::Chunk("Part one.".into()));
    feed_event(&mut app, StreamEvent::ThinkingStart);
    feed_event(&mut app, StreamEvent::ThinkingChunk("weighing".into()));
    feed_event(&mut app, StreamEvent::ThinkingEnd);
    feed_event(&mut app, StreamEvent::Usage(TokenUsage::default()));
    feed_event(&mut app, StreamEvent::Chunk("Half".into()));
    assert_eq!(
        app.withdraw_attempt(),
        Withdrawn {
            records: 0,
            live: true
        }
    );
    assert_eq!(
        transcript(&app),
        [
            "User: explain the parser",
            "Assistant: Part one.",
            "thought: weighing"
        ]
    );
}

/// 已定稿的历史止于重试仍可撤回的位置。
#[test]
fn the_settled_history_stops_where_a_retry_could_take_back() {
    // 无头运行可以打印什么（docs/cli/headless.md）：尝试做出的
    // 记录在尝试结束前都是暂定的，因为重试会撤回
    // 它们；之前的一切都已定稿。
    let mut app = streaming_turn();
    assert_eq!(app.settled_history_len(), 1, "the prompt is settled");
    feed_event(&mut app, StreamEvent::Chunk("First, ".into()));
    feed_event(&mut app, StreamEvent::ThinkingStart);
    feed_event(&mut app, StreamEvent::ThinkingChunk("weighing it".into()));
    feed_event(&mut app, StreamEvent::ThinkingEnd);
    assert_eq!(
        app.conversation.history.len(),
        3,
        "the attempt recorded text and a thought"
    );
    assert_eq!(
        app.settled_history_len(),
        1,
        "…which a retry could still withdraw"
    );
    // 尝试结束——它那轮的调用已公告——它记录的东西
    // 再也收不回。
    app.track_attempt(&StreamEvent::RoundCalls(Vec::new()));
    assert_eq!(app.settled_history_len(), 3);
}

/// 任何内容之前的重试不撤回东西。
#[test]
fn a_retry_before_any_content_withdraws_nothing() {
    // 一个什么都没送到的请求做有限重试：同样的事件，
    // 没有可收回的东西。
    let mut app = streaming_turn();
    let generation = app.history_generation();
    let withdrawn = app.withdraw_attempt();
    assert_eq!(withdrawn, Withdrawn::default());
    assert!(!withdrawn.anything());
    assert_eq!(transcript(&app), ["User: explain the parser"]);
    assert_eq!(app.history_generation(), generation);
}

/// 被撤回的思考不能成为替代轮次的吸附目标。
#[test]
fn a_withdrawn_thought_is_no_snap_target_for_the_round_that_replaces_it() {
    // 提供方的推理 token 属于成功送出的那次尝试：
    // 被撤回的思考不能继续占用它们。
    let mut app = streaming_turn();
    feed_event(&mut app, StreamEvent::ThinkingStart);
    feed_event(&mut app, StreamEvent::ThinkingChunk("first try".into()));
    feed_event(&mut app, StreamEvent::ThinkingEnd);
    feed_event(&mut app, StreamEvent::Chunk("Half".into()));
    let _ = app.withdraw_attempt();
    feed_event(&mut app, StreamEvent::ThinkingStart);
    feed_event(&mut app, StreamEvent::ThinkingChunk("second try".into()));
    feed_event(&mut app, StreamEvent::ThinkingEnd);
    feed_event(
        &mut app,
        StreamEvent::Usage(TokenUsage {
            input: 100,
            output: 60,
            reasoning: 40,
            ..TokenUsage::default()
        }),
    );
    let thoughts: Vec<usize> = app
        .conversation
        .history
        .iter()
        .filter_map(|item| match item {
            HistoryItem::Reasoning(thought) => Some(thought.tokens),
            _ => None,
        })
        .collect();
    assert_eq!(
        thoughts,
        [40],
        "the one thought left takes the round's count"
    );
}

/// 重试会重新开始压缩摘要。
#[test]
fn a_retry_restarts_a_compaction_summary() {
    // 摘要不可见地流入自己的缓冲；被丢弃的摘要
    // 重新开始，而不是让半份摘要粘在整份上。
    let mut app = fresh();
    app.add_user("hello");
    app.begin_compact(false);
    feed_event(&mut app, StreamEvent::Chunk("Half a summ".into()));
    assert!(
        !app.withdraw_attempt().anything(),
        "nothing the user could see went"
    );
    feed_event(&mut app, StreamEvent::Chunk("The whole receipt.".into()));
    let compaction = app.finish_compact(3).expect("the receipt lands");
    assert_eq!(compaction.summary, "The whole receipt.");
}

/// 撤回绝不弹出没有尝试记录过的条目。
#[test]
fn a_withdrawal_never_pops_an_item_no_attempt_records() {
    // 一次尝试只记录回复文本和思考。万一标记
    // 过期——某个轮次边界折叠时未被跟踪——撤回也
    // 会停在第一条其它类型的项：它可能取得太少，
    // 但绝不取走工具单元格、通知或用户自己的消息。
    let mut app = streaming_turn();
    feed_event(&mut app, StreamEvent::Chunk("Let me look.".into()));
    app.flush_segment();
    app.begin_tool("Bash", "ls");
    app.close_tool("src\n", true);
    app.chunk("The tree has");
    let _ = app.withdraw_attempt();
    assert_eq!(
        transcript(&app),
        [
            "User: explain the parser",
            "Assistant: Let me look.",
            "cell: Bash"
        ]
    );
}

/// end_turn 记录摘要并清除状态。
#[test]
fn end_turn_records_a_summary_and_clears_the_status() {
    let mut app = fresh();
    app.start_round();
    let done_verb = app.snapshot().unwrap().done_verb;
    app.chunk("a reply");
    app.end_round();
    let receipt = app.close_round(20).expect("a turn was active");
    assert_eq!(receipt.verb, done_verb, "the receipt uses the done verb");
    assert_eq!(receipt.secs, 20, "the boundary-supplied duration");
    assert_eq!(
        app.conversation.history.last(),
        Some(&HistoryItem::Summary(receipt.clone())),
        "the receipt is recorded in history so it survives a resize"
    );
    assert!(!app.running(), "the status clears when the turn ends");
}

/// 空闲时 end_turn 返回 None 且不记录。
#[test]
fn end_turn_when_idle_returns_none_and_records_nothing() {
    let mut app = fresh();
    assert!(app.close_round(3).is_none());
    assert!(app.conversation.history.is_empty());
}

/// take_turn_summary 只构造不落账，record 才写入。
#[test]
fn take_turn_summary_builds_without_recording_then_record_pushes() {
    // end_turn 背后的拆分（docs/tools/background.md）：take_turn_summary
    // 清除状态并构造摘要，但*不*记录，这样
    // 边界可以在两者之间结算回合结束时待处理的后台
    // 完成记录——让通知在历史里落在 Done 摘要之上。
    // 随后 record_turn_summary 才把它压入。
    let mut app = fresh();
    app.start_round();
    let receipt = app.take_turn_summary(5).expect("a turn was active");
    assert!(!app.running(), "the status is cleared");
    assert!(
        !app.conversation
            .history
            .iter()
            .any(|i| matches!(i, HistoryItem::Summary(_))),
        "take_turn_summary does not record the receipt"
    );
    app.record_turn_summary(receipt.clone());
    assert_eq!(
        app.conversation.history.last(),
        Some(&HistoryItem::Summary(receipt)),
        "record_turn_summary pushes it into history"
    );
}

/// 空闲或 shell 回合没有可取的摘要。
#[test]
fn take_turn_summary_is_none_for_an_idle_or_shell_turn() {
    let mut idle = fresh();
    assert!(idle.take_turn_summary(1).is_none(), "no turn active");
    let mut shell = fresh();
    shell.begin_shell("sleep 1");
    assert!(
        shell.take_turn_summary(1).is_none(),
        "a `!` shell turn has no Done receipt — its cell is the record"
    );
    assert!(!shell.running(), "but the status still clears");
}

/// 回合结束时的待结算完成记录排在摘要之上。
#[test]
fn a_completion_pending_at_turn_end_records_above_the_summary() {
    // 回合结束的结算顺序（docs/tools/background.md）：一个后台
    // shell 在最后一段助手文本期间结束——其后没有工具
    // 调用可结算——它的通知仍必须落在 Done 摘要
    // 之上，历史与（按同一顺序）滚动区都是，
    // 与回合中工具边界的放置一致。这里重放
    // StreamDone 分支运行的确切应用调用序列。
    let mut app = fresh();
    app.set_clock(|| STAMP.to_string());
    app.add_user("start the server then stop it");
    app.start_round();
    app.bg_started(
        "bash_1",
        "python3 server.py",
        Some("API server".into()),
        true,
        None,
    );
    let completion = app.bg_exited("bash_1", None, false).expect("it finished");
    app.defer_bg_completion(completion, Some(1));
    app.chunk("Done — the server was stopped.");
    let _ = app.end_round();
    // StreamDone 序列：构造摘要（状态已清、尚未
    // 记录），结算扣住的完成记录，再记录摘要。
    let receipt = app.take_turn_summary(7).expect("a turn was active");
    for held in app.take_pending_bg_completions() {
        app.record_background_notice(&held.notice);
    }
    app.record_turn_summary(receipt);
    let kinds: Vec<&str> = app
        .conversation
        .history
        .iter()
        .map(|item| match item {
            HistoryItem::Message(_) => "message",
            HistoryItem::Tool(_) => "cell",
            HistoryItem::Background(_) => "background",
            HistoryItem::Summary(_) => "receipt",
            HistoryItem::AgentGroup(_) => "agent_group",
            HistoryItem::AgentNotice(_) => "agent_notice",
            HistoryItem::Compaction(_) => "compaction",
            HistoryItem::Reasoning(_) => "reasoning",
            HistoryItem::TaskCall(_) => "task_call",
            HistoryItem::HookNote(_) => "hook_note",
        })
        .collect();
    assert_eq!(
        kinds,
        vec!["message", "message", "background", "receipt"],
        "user, assistant reply, THEN the memo, THEN the Done receipt"
    );
}

/// end_turn 用时钟作为摘要时间戳。
#[test]
fn end_turn_uses_the_clock_for_the_summary_timestamp() {
    let mut app = fresh();
    app.set_clock(|| STAMP.to_string());
    app.start_round();
    app.end_round();
    let receipt = app.close_round(5).unwrap();
    assert_eq!(receipt.timestamp, STAMP, "stamped like every recorded item");
}

/// 失败清掉状态，但不留摘要。
#[test]
fn fail_stream_clears_the_status_without_a_summary() {
    let mut app = fresh();
    app.start_round();
    app.chunk("half a reply");
    app.break_round("network down").expect("was streaming");
    assert!(!app.running(), "an error clears the live status");
    assert!(
        !app.conversation
            .history
            .iter()
            .any(|i| matches!(i, HistoryItem::Summary(_))),
        "no Done receipt is recorded for a failed turn"
    );
}

/// 完整回合按用户、助手、摘要的顺序记录。
#[test]
fn a_full_turn_records_user_assistant_then_a_summary_in_order() {
    let mut app = fresh();
    app.add_user("q");
    app.start_round();
    app.chunk("a");
    app.end_round();
    app.close_round(3);
    match app.conversation.history.as_slice() {
        [
            HistoryItem::Message(u),
            HistoryItem::Message(a),
            HistoryItem::Summary(s),
        ] => {
            assert_eq!(u.role, Role::User);
            assert_eq!(a.role, Role::Assistant);
            assert_eq!(s.verb, STATUS_VERBS[0].done);
        }
        other => panic!("unexpected history: {other:?}"),
    }
}

/// 搜索按最新在前的顺序列出匹配条目。
#[test]
fn search_lists_matching_entries_newest_first() {
    let history = history_of(&["git status", "cargo build", "git push"]);
    assert_eq!(history.search("git"), vec![2, 0]);
    assert_eq!(history.entry(2), Some("git push"));
    assert_eq!(history.entry(0), Some("git status"));
}

/// Ctrl+U 清空查询回到 Idle，并恢复草稿。
#[test]
fn ctrl_u_clears_the_query_back_to_idle_and_restores_the_draft() {
    let mut app = searchable_app(&["git status"]);
    app.editor.input = TextArea::from_text("a draft");
    app.on_key(ctrl('r'));
    type_query(&mut app, "git");
    assert_eq!(app.editor.input.text(), "git status");
    app.on_key(ctrl('u'));
    let search = app.overlays.history_search.as_ref().expect("search open");
    assert_eq!(search.query, "");
    assert_eq!(search.state, SearchState::Idle);
    assert_eq!(app.editor.input.text(), "a draft");
}

/// 回合中 Esc 取消搜索，而不是取消回合。
#[test]
fn esc_mid_turn_cancels_the_search_not_the_turn() {
    let mut app = searchable_app(&["git status"]);
    app.start_round();
    app.on_key(ctrl('r'));
    assert_eq!(
        app.on_key(press(KeyCode::Esc)),
        Action::None,
        "search-cancel wins over interrupt, like palette-dismiss"
    );
    assert!(app.overlays.history_search.is_none());
    assert!(app.is_streaming(), "the turn keeps streaming");
}

/// 高亮区间不区分大小写地覆盖查询。
#[test]
fn highlight_ranges_cover_the_query_in_the_preview_case_insensitively() {
    let mut app = searchable_app(&["Git status on git repo"]);
    app.on_key(ctrl('r'));
    type_query(&mut app, "git");
    let text = app.editor.input.text();
    let ranges = app.search_highlight_ranges();
    let covered: Vec<&str> = ranges.iter().map(|r| &text[r.clone()]).collect();
    assert_eq!(covered, vec!["Git", "git"]);
}

/// begin_shell 记录命令，并把它当作本回合的工具来跑。
#[test]
fn begin_shell_records_the_command_and_runs_it_as_the_turn_tool() {
    let mut app = fresh();
    app.begin_shell("ls -la");
    assert!(app.running(), "the status strip shows");
    assert!(
        app.is_streaming(),
        "an empty stream buffer so the strip shows and mid-run Enter queues"
    );
    // 命令本身就是单元格表头——一条 Role::Shell 消息
    // 预先记录，运行中缩放也能重绘它。
    match app.conversation.history.as_slice() {
        [HistoryItem::Message(m)] => {
            assert_eq!(m.role, Role::Shell);
            assert_eq!(m.text, "ls -la");
        }
        other => panic!("unexpected history: {other:?}"),
    }
    let cell = app.current_tool().expect("the command runs as a cell");
    assert_eq!(cell.name, "ls -la");
    assert!(cell.shell, "marked shell so it renders headerless (⎿ only)");
    assert_eq!(cell.status, ToolStatus::Running);
    let status = app.snapshot().expect("a live status");
    assert_eq!(status.verb, SHELL_VERB);
    assert!(status.shell);
}

/// shell 回合结束不留摘要，也不留幽灵消息。
#[test]
fn a_shell_turn_ends_without_a_summary_or_phantom_message() {
    let mut app = fresh();
    app.begin_shell("echo hi");
    app.close_tool("hi", true);
    assert!(app.end_round().is_none(), "no assistant text to record");
    assert!(
        app.close_round(2).is_none(),
        "no `Ran for Ns` line — the cell itself is the record"
    );
    assert!(!app.running(), "the status is still cleared");
    // history = [Message(Shell), Tool]——mock 的两行单元格。
    match app.conversation.history.as_slice() {
        [HistoryItem::Message(m), HistoryItem::Tool(t)] => {
            assert_eq!(m.role, Role::Shell);
            assert_eq!(t.name, "echo hi");
        }
        other => panic!("unexpected history: {other:?}"),
    }
}

/// 中断 shell 回合会把命令标为失败。
#[test]
fn interrupting_a_shell_turn_resolves_the_command_as_failed() {
    let mut app = fresh();
    app.begin_shell("sleep 5");
    let InterruptedTurn::Kept {
        tools,
        notice: memo,
        ..
    } = app.stop_round(0).expect("a turn was in flight")
    else {
        panic!("a shell turn has a running cell, so it is kept, not undone");
    };
    let [cell] = tools.as_slice() else {
        panic!("the running command is resolved: {tools:?}");
    };
    assert_eq!(cell.name, "sleep 5");
    assert_eq!(cell.status, ToolStatus::Failed);
    assert_eq!(cell.output, INTERRUPT_TOOL_OUTPUT);
    assert!(app.current_tool().is_none());
    assert!(!app.running());
    // 需求 2：`⎿ Interrupted by user` 单元格就是记录——shell 回合
    // 不提交多余的 `Conversation interrupted` 通知。
    assert_eq!(memo, None, "shell interrupt commits no memo");
    assert!(
        !roles(&app).contains(&Role::Error),
        "no `Conversation interrupted` error message for a shell interrupt"
    );
}

/// 被中断的 shell 回合不保留回执。
#[test]
fn an_interrupted_shell_turn_keeps_no_receipt() {
    // 这里同样以单元格为记录：完成的 `!` 命令也没有摘要
    // （docs/input/shell-command.md）。
    let mut app = fresh();
    app.begin_shell("sleep 5");
    assert_eq!(finish_and_keep(&mut app, 4), None);
}

/// 历史里只有非用户记录时，Esc 仍然退出。
#[test]
fn esc_with_only_non_user_history_still_quits() {
    // 没有可回溯的内容——只有摘要/错误/系统记录的历史里
    // 没有用户提示可编辑，所以 Esc 保持旧的空闲含义：退出。
    let mut app = fresh();
    app.start_round();
    app.end_round();
    app.close_round(1); // history holds just the turn receipt
    assert_eq!(app.on_key(press(KeyCode::Esc)), Action::Quit);
    assert!(!app.composer.backtrack.primed);
}

/// 回合中 Esc 依旧中断，而不是进入双击预备。
#[test]
fn esc_mid_turn_still_interrupts_not_primes() {
    let mut app = fresh();
    exchange(&mut app, "hello", "hi");
    app.start_round();
    assert_eq!(app.on_key(press(KeyCode::Esc)), Action::Interrupt);
    assert!(
        !app.composer.backtrack.primed,
        "interrupt wins while a turn runs"
    );
}

/// 浮层打开时，Esc 仍只关闭浮层。
#[test]
fn esc_in_the_overlay_still_closes_it_mid_turn() {
    // 回合流式期间转录不能在飞行中倒回；
    // Esc 仍表示“回到对话”（中断始终是
    // 对话视图的手势）。
    let mut app = fresh();
    exchange(&mut app, "hello", "hi");
    app.start_round();
    app.on_key(ctrl('o'));
    assert_eq!(app.on_key(press(KeyCode::Esc)), Action::ToggleToolView);
    assert_eq!(app.nav.view, View::Conversation);
    assert_eq!(app.composer.backtrack.selected, None);
}

/// set_thinking 播种思考状态。
#[test]
fn set_thinking_seeds_the_state() {
    let mut app = fresh();
    assert!(app.thinking.is_none(), "unknown/unsupported by default");
    app.set_thinking(Some((
        trio_support(),
        ThinkingMode::Effort(ReasoningEffort::Medium),
    )));
    let state = app.thinking.as_ref().expect("seeded");
    assert_eq!(
        state.mode,
        Some(ThinkingMode::Effort(ReasoningEffort::Medium))
    );
    assert_eq!(state.support, trio_support());
    app.set_thinking(None);
    assert!(
        app.thinking.is_none(),
        "a switch to a non-reasoner clears it"
    );
}

/// Ctrl+T 绝不选中后端未宣告的模式。
#[test]
fn ctrl_t_never_selects_a_mode_the_backend_did_not_advertise() {
    let mut app = fresh();
    let support = ReasoningSupport {
        efforts: vec![ReasoningEffort::Low, ReasoningEffort::High],
        can_disable: false,
        default_effort: None,
    };
    app.set_thinking_selection(Some((
        support,
        Some(ThinkingMode::Effort(ReasoningEffort::Max)),
    )));
    assert_eq!(app.thinking.as_ref().unwrap().mode, None);
    for expected in [
        ReasoningEffort::Low,
        ReasoningEffort::High,
        ReasoningEffort::Low,
    ] {
        assert_eq!(
            app.on_key(ctrl('t')),
            Action::SetThinking(ThinkingMode::Effort(expected))
        );
    }
}

/// Ctrl+T 循环切换思考模式。
#[test]
fn ctrl_t_cycles_the_thinking_mode() {
    // Ctrl+T——循环从 Shift+Tab 移了过来，后者现在循环
    // 权限模式（docs/providers/reasoning.md）。
    let mut app = fresh();
    app.set_thinking(Some((
        trio_support(),
        ThinkingMode::Effort(ReasoningEffort::Medium),
    )));
    assert_eq!(
        app.on_key(ctrl('t')),
        Action::SetThinking(ThinkingMode::Effort(ReasoningEffort::High)),
        "medium steps to high"
    );
    assert_eq!(
        app.thinking.as_ref().unwrap().mode,
        Some(ThinkingMode::Effort(ReasoningEffort::High)),
        "the state advanced too"
    );
    assert_eq!(
        app.on_key(ctrl('t')),
        Action::SetThinking(ThinkingMode::Off),
        "high wraps to off"
    );
    assert_eq!(
        app.on_key(ctrl('t')),
        Action::SetThinking(ThinkingMode::Effort(ReasoningEffort::Low)),
        "off steps to low"
    );
}

/// Shift+Tab 不改动草稿。
#[test]
fn backtab_keeps_the_draft_intact() {
    // 模式循环只读取会话状态——已输入的草稿不受影响，
    // 无论 Shift+Tab 的两种写法还是 Ctrl+T。
    let mut app = fresh();
    app.set_permission_mode(Some(PermissionMode::Manual));
    app.set_thinking(Some((trio_support(), ThinkingMode::Off)));
    type_chars(&mut app, "keep me");
    app.on_key(backtab());
    assert_eq!(app.editor.input.text(), "keep me");
    app.on_key(ctrl('t'));
    assert_eq!(app.editor.input.text(), "keep me");
}

/// 回合中 Ctrl+T 为下一回合循环模式。
#[test]
fn ctrl_t_mid_turn_cycles_for_the_next_turn() {
    // 和 /model 一样，循环从不碰运行中的回合——新模式
    // 只是搭上下一请求。
    let mut app = fresh();
    app.set_thinking(Some((
        trio_support(),
        ThinkingMode::Effort(ReasoningEffort::Medium),
    )));
    app.start_round();
    assert_eq!(
        app.on_key(ctrl('t')),
        Action::SetThinking(ThinkingMode::Effort(ReasoningEffort::High))
    );
    assert!(app.running(), "the turn keeps running underneath");
}

/// 回合中 `/model` 照样打开选择器。
#[test]
fn slash_model_opens_the_picker_mid_turn() {
    // /model 只替换输入区，从不碰运行回合，所以无论回合
    // 状态都会打开（docs/ui/toast.md）。抓取由*循环*完成。
    let mut app = fresh();
    app.start_round();
    type_chars(&mut app, "/model");
    assert_eq!(app.on_key(press(KeyCode::Enter)), Action::OpenModelPicker);
    assert!(app.running(), "the turn keeps running underneath");
}

/// end_turn 快照当时运行中的 shell 数量。
#[test]
fn end_turn_snapshots_the_running_shell_count() {
    let mut app = app_with_shells(&["a", "b", "c"]);
    app.start_round();
    let receipt = app.close_round(22).expect("a receipt");
    assert_eq!(receipt.shells, 3, "Done for 22s · 3 shells still running");
    // 没有运行中的 shell 时后缀保持关闭。
    let mut idle = fresh();
    idle.start_round();
    assert_eq!(idle.close_round(2).unwrap().shells, 0);
}

/// hook 记录排在已冲刷的段落之后。
#[test]
fn record_hook_note_slots_after_the_flushed_segment() {
    // Stop 续跑的舞步（docs/tools/hooks.md）：循环冲刷
    // 流式文本、记录备注，下一轮再流一个新段落——
    // 三条历史项按顺序排列，缓冲保持打开。
    let mut app = fresh();
    app.add_user("fix it");
    app.start_round();
    app.chunk("first answer");
    app.flush_segment();
    app.record_hook_note("Stop hook", "Stop hook feedback:\ntests are red", None);
    app.chunk("second answer");
    app.end_round();
    let kinds: Vec<String> = app
        .conversation
        .history
        .iter()
        .map(|item| match item {
            HistoryItem::Message(m) => format!("{:?}:{}", m.role, m.text),
            HistoryItem::HookNote(n) => format!("hook:{}", n.label),
            other => format!("{other:?}"),
        })
        .collect();
    assert_eq!(
        kinds,
        vec![
            "User:fix it",
            "Assistant:first answer",
            "hook:Stop hook",
            "Assistant:second answer",
        ]
    );
}

/// 被拦截的提示词回滚提交，但保留 hook 记录。
#[test]
fn block_prompt_rolls_the_submission_back_and_keeps_hook_notes() {
    // UserPromptSubmit 拦截（docs/tools/hooks.md）：提示词离开历史
    // （被 hook 审查掉的内容不会进入后续上下文），文本回到
    // 输入区，其后记录的 SessionStart hook 备注
    // 保留，红色通知只携带原因。
    let mut app = fresh();
    app.add_user("here is my secret");
    app.start_round();
    app.record_hook_note("SessionStart hook", "the build id is ZX-4417", None);
    let generation = app.history_generation();
    assert!(app.block_prompt("no secrets in prompts"));
    assert_eq!(
        app.editor.input.text(),
        "here is my secret",
        "back in the composer"
    );
    let kinds: Vec<String> = app
        .conversation
        .history
        .iter()
        .map(|item| match item {
            HistoryItem::Message(m) => format!("{:?}:{}", m.role, m.text),
            HistoryItem::HookNote(n) => format!("hook:{}", n.label),
            other => format!("{other:?}"),
        })
        .collect();
    assert_eq!(
        kinds,
        vec![
            "hook:SessionStart hook".to_string(),
            "Error:Prompt blocked by UserPromptSubmit hook: no secrets in prompts".to_string(),
        ],
        "the prompt is gone, the note and the reason-only memo remain"
    );
    assert!(
        app.history_generation() > generation,
        "a non-append mutation bumps the transcript cache's generation"
    );
    assert!(!app.is_streaming(), "the turn is over");
    assert!(app.turn.status.is_none(), "no receipt will be recorded");
    // 过期事件（没有打开的回合）不产生回滚。
    assert!(!app.block_prompt("again"));
}
