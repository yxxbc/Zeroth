//! 工具调用的记账，以及并行批次队列
//! （`docs/tools/tools.md`、`docs/tools/parallel-tools.md`）。

use super::*;

// --- 工具调用 ---

/// start_tool 把新工具标成运行中，此时它还未进历史。
#[test]
fn start_tool_marks_a_running_tool_not_yet_in_history() {
    let mut app = App::new();
    app.start_tool("Bash", "cargo test", None);
    let tool = app.current_tool().expect("a tool is running");
    assert_eq!(tool.name, "Bash");
    assert_eq!(tool.args, "cargo test");
    assert_eq!(tool.status, ToolStatus::Running);
    assert!(
        app.conversation.history.is_empty(),
        "a running tool is not yet history"
    );
}

// --- 调用当时怎么跑的（docs/state/rollout-records.md） ---

fn failed_run() -> zeroth_kernel::stream::ToolRun {
    zeroth_kernel::stream::ToolRun {
        exit_code: Some(101),
        duration_ms: Some(48_213),
        error_kind: Some(zeroth_kernel::stream::ToolErrorKind::ToolError),
    }
}

/// 结算后的调用保留它当时的运行方式。
#[test]
fn the_resolved_call_keeps_how_it_ran() {
    // 结算事件给出事实；rollout 写下的记录
    // 把它们保留下来。
    let mut app = App::new();
    app.start_tool("Bash", "cargo test", None);
    app.set_tool_run(failed_run());
    let resolved = app.end_tool("Exit code: 101", false).expect("a call ran");
    assert_eq!(resolved.run, failed_run());
    let Some(HistoryItem::Tool(recorded)) = app.conversation.history.last() else {
        panic!("the call is history: {:?}", app.conversation.history);
    };
    assert_eq!(recorded.run, failed_run());
}

/// 一次运行事件只落到运行中的那个调用上。
#[test]
fn a_run_reaches_the_running_call_alone() {
    // 没有在飞的东西，或批次里仍在等自己时段的兄弟，都还没
    // 跑：事实属于事件所结算的那个调用。
    let mut app = App::new();
    app.set_tool_run(failed_run());
    assert!(
        app.current_tool().is_none(),
        "nothing to stamp, nothing made"
    );
    app.start_tool_batch(&ping_batch());
    app.set_tool_run(failed_run());
    assert_eq!(
        app.current_tool().unwrap().run,
        zeroth_kernel::stream::ToolRun::default(),
        "a waiting call has not run"
    );
    app.start_tool("Bash", "ping google.com", None);
    app.set_tool_run(failed_run());
    assert_eq!(app.tool_queue()[0].run, failed_run());
    assert_eq!(
        app.tool_queue()[1].run,
        zeroth_kernel::stream::ToolRun::default()
    );
}

/// start_tool 把原始参数原样记在调用上。
#[test]
fn start_tool_records_the_verbatim_arguments_on_the_call() {
    // 表头摘要故意是有损的（`● Write(a.py)`），所以原始
    // 参数随行保存——派生上下文重放的就是它们
    // （`docs/architecture/context.md`）。它也必须落到批次的兄弟上：没有
    // 轮次公告的批次（离线 dummy）只带摘要，于是它
    // 排队的 `Waiting` 单元格要等自己的 ToolStart 把它翻成
    // `Running` 时才填充（有公告的轮次会预先填好——见
    // `an_announced_round_gives_each_waiting_call_the_models_own_arguments`）。
    let arguments = r#"{"path":"a.py","content":"print(1)\n"}"#;
    let mut app = App::new();
    app.start_tool("Write", "a.py", Some(arguments));
    assert_eq!(
        app.current_tool().unwrap().arguments.as_deref(),
        Some(arguments)
    );
    let recorded = app.end_tool("Wrote 1 line to a.py", true).unwrap();
    assert_eq!(
        recorded.arguments.as_deref(),
        Some(arguments),
        "the record keeps them"
    );

    let mut app = App::new();
    app.start_tool_batch(&ping_batch());
    assert_eq!(
        app.current_tool().unwrap().arguments,
        None,
        "announced, not run"
    );
    app.start_tool(
        "Bash",
        "ping google.com",
        Some(r#"{"command":"ping google.com"}"#),
    );
    assert_eq!(
        app.current_tool().unwrap().arguments.as_deref(),
        Some(r#"{"command":"ping google.com"}"#),
        "…and the sibling that starts takes its own"
    );
}

/// 批量启动把每个调用排成等待状态。
#[test]
fn start_tool_batch_queues_every_call_as_waiting() {
    // 并行批次预先登记所有调用，全部 `Waiting`，让实时区
    // 能逐个显示——尚未运行的显示为 `⎿ Waiting…`。
    // 队首是第一个调用（即将运行）；此时都还没进历史。
    let mut app = App::new();
    app.start_tool_batch(&ping_batch());
    assert_eq!(app.tool_queue().len(), 3, "all three calls are live");
    assert!(
        app.tool_queue()
            .iter()
            .all(|t| t.status == ToolStatus::Waiting),
        "every batched call starts Waiting"
    );
    let front = app
        .current_tool()
        .expect("the front call is the current one");
    assert_eq!(front.args, "ping google.com");
    assert!(
        app.conversation.history.is_empty(),
        "a queued batch is not yet history"
    );
}

/// start_tool 把队首等待调用翻成运行中，不新增条目。
#[test]
fn start_tool_flips_the_front_waiting_call_to_running_without_adding_one() {
    // 执行批次的第一个调用把队首 `Waiting`→`Running`（不会
    // 压入第二个调用）：兄弟保持 `Waiting`。
    let mut app = App::new();
    app.start_tool_batch(&ping_batch());
    app.start_tool("Bash", "ping google.com", None);
    assert_eq!(app.tool_queue().len(), 3, "no extra call was pushed");
    assert_eq!(app.current_tool().unwrap().status, ToolStatus::Running);
    assert_eq!(
        app.tool_queue()[1].status,
        ToolStatus::Waiting,
        "the siblings are still waiting"
    );
    assert_eq!(app.tool_queue()[2].status, ToolStatus::Waiting);
}

/// end_tool 弹出队首，下一个批次调用成为当前。
#[test]
fn end_tool_pops_the_front_and_the_next_batch_call_becomes_current() {
    // 完成运行中的调用会把它移出实时候列并记录，
    // 下一个 `Waiting` 兄弟成为队首（即将运行）。
    let mut app = App::new();
    app.start_tool_batch(&ping_batch());
    app.start_tool("Bash", "ping google.com", None);
    let finished = app.end_tool("pong", true).expect("the front call finished");
    assert_eq!(finished.args, "ping google.com");
    assert_eq!(finished.status, ToolStatus::Ok);
    assert_eq!(
        app.tool_queue().len(),
        2,
        "the finished call left the queue"
    );
    assert_eq!(
        app.current_tool().unwrap().args,
        "ping facebook.com",
        "the next sibling is now the front"
    );
    assert_eq!(app.current_tool().unwrap().status, ToolStatus::Waiting);
    assert!(
        matches!(app.conversation.history.last(), Some(HistoryItem::Tool(t)) if t.args == "ping google.com"),
        "the finished call is recorded in history"
    );
}

/// 没有批次时，单独的 start_tool 直接压入一个运行中调用。
#[test]
fn a_lone_start_tool_without_a_batch_pushes_a_running_call() {
    // 单工具路径（`!` shell、dummy 单独的 Read）
    // 不变：没有排队批次时，start_tool 压入一个 Running 调用。
    let mut app = App::new();
    app.start_tool("Read", "src/main.rs", None);
    assert_eq!(app.tool_queue().len(), 1);
    assert_eq!(app.current_tool().unwrap().status, ToolStatus::Running);
}

/// end_tool 记录成功的工具调用并清空槽位。
#[test]
fn end_tool_records_a_successful_tool_call_and_clears_the_slot() {
    let mut app = App::new();
    app.start_tool("Read", "src/main.rs", None);
    let finished = app
        .end_tool("line1\nline2", true)
        .expect("a tool was running");
    assert_eq!(finished.status, ToolStatus::Ok);
    assert!(app.current_tool().is_none(), "running slot cleared");
    assert_eq!(
        app.conversation.history.last(),
        Some(&HistoryItem::Tool(ToolCall {
            name: "Read".to_string(),
            args: "src/main.rs".to_string(),
            status: ToolStatus::Ok,
            output: "line1\nline2".to_string(),
            timestamp: String::new(),
            shell: false,
            truncated: false,
            context_output: None,
            arguments: None,
            approval_note: None,
            batch: None,
            call_id: None,
            position: None,
            run: zeroth_kernel::stream::ToolRun::default(),
        }))
    );
}

/// 拒绝工具时，给模型的结果与单元格文本分开保存。
#[test]
fn reject_tool_keeps_the_model_facing_result_beside_the_cell_text() {
    // 权限拒绝像任何失败一样以红色结算，但带两条
    // 文本：用户看到的短单元格行，以及模型读到的较长指令。
    // 只有都保留，派生上下文才能重放真正
    // 发出的内容——包括 Tab 修订的反馈（docs/state/permissions.md）。
    let mut app = App::new();
    app.start_tool("Write", "hello.py", None);
    let finished = app
        .reject_tool(
            "User rejected write to hello.py\nInstructions: just print it",
            "The user doesn't want to proceed with this tool use. …",
        )
        .expect("a tool was running");
    assert_eq!(finished.status, ToolStatus::Failed);
    assert_eq!(
        finished.output,
        "User rejected write to hello.py\nInstructions: just print it"
    );
    assert_eq!(
        finished.context_text(),
        "The user doesn't want to proceed with this tool use. …"
    );
    assert!(app.current_tool().is_none(), "running slot cleared");
    assert_eq!(
        app.conversation.history.last(),
        Some(&HistoryItem::Tool(finished))
    );
}

/// 普通调用把自身输出当作给模型的文本。
#[test]
fn an_ordinary_call_reads_its_own_output_as_the_model_facing_text() {
    // 这个拆分只用于拒绝：其它调用的单元格文本*就是*
    // 模型读到的内容，所以 `context_text` 直接回落到 `output`。
    let mut app = App::new();
    app.start_tool("Read", "a.txt", None);
    let finished = app.end_tool("L1", true).expect("a tool was running");
    assert_eq!(finished.context_output, None);
    assert_eq!(finished.context_text(), "L1");
}

/// 拒绝的 token 计数按模型实际读到的文本计算。
#[test]
fn a_rejections_token_tally_charges_the_text_the_model_reads() {
    // 计数统计下一请求会上传什么。对拒绝来说，那是
    // 长指令，而不是一行单元格（docs/ui/status-indicator.md）。
    let long = "The user doesn't want to proceed with this tool use. The tool use was rejected. \
                STOP what you are doing and wait for the user to tell you how to proceed.";
    let mut app = App::new();
    app.begin_stream();
    app.start_tool("Write", "hello.py", None);
    app.reject_tool("User rejected write to hello.py", long);
    let charged = app.status().expect("a turn is active").tokens;
    assert_eq!(charged, crate::app::count_tokens(long));
}

/// end_tool 把失败标红。
#[test]
fn end_tool_marks_a_failure_red() {
    let mut app = App::new();
    app.start_tool("Bash", "false", None);
    let finished = app.end_tool("boom", false).expect("a tool was running");
    assert_eq!(finished.status, ToolStatus::Failed);
}

/// 空闲时 end_tool 返回 None 且不记录。
#[test]
fn end_tool_when_idle_returns_none_and_records_nothing() {
    let mut app = App::new();
    assert!(app.end_tool("ignored", true).is_none());
    assert!(app.conversation.history.is_empty());
}

/// set_tool_truncated 标记运行中的工具，end_tool 保留这个标记。
#[test]
fn set_tool_truncated_marks_the_running_tool_and_end_tool_keeps_it() {
    let mut app = App::new();
    app.begin_shell("tree ~/");
    app.set_tool_truncated();
    let finished = app
        .end_tool("/home/me\n├── a", true)
        .expect("a tool was running");
    assert!(finished.truncated, "the over-cap flag survives end_tool");
}

/// 没有运行中工具时 set_tool_truncated 无效果。
#[test]
fn set_tool_truncated_is_a_noop_when_no_tool_is_running() {
    let mut app = App::new();
    app.set_tool_truncated(); // must not panic
    assert!(app.current_tool().is_none());
}

/// set_tool_note 随运行中的调用一起进入历史。
#[test]
fn set_tool_note_rides_the_running_call_into_history() {
    // 自动模式分类器的备注（docs/state/permissions.md）：在
    // 运行调用 ToolStart 之后立刻记录，由 end_tool 保留，让
    // 落账的单元格（以及它的 /resume）能追加来源行。
    let mut app = App::new();
    app.start_tool("Bash", "ls -la", None);
    app.set_tool_note("Allowed by auto mode classifier");
    let finished = app.end_tool("Exit code: 0\ntotal 40", true).expect("ran");
    assert_eq!(
        finished.approval_note.as_deref(),
        Some("Allowed by auto mode classifier")
    );
    let Some(HistoryItem::Tool(recorded)) = app.conversation.history.last() else {
        panic!("the finished call is recorded");
    };
    assert_eq!(
        recorded.approval_note.as_deref(),
        Some("Allowed by auto mode classifier")
    );
}

/// 一个调用收集的每条备注都留在自己那行。
#[test]
fn every_note_a_call_collects_stays_on_its_row() {
    // 一个调用可以收集多条备注——先是批准，然后 PreToolUse
    // hook 的，再是 PostToolUse hook 的——单元格那一行暗色文字保留
    // 全部且有序，而不是只剩最后一条。
    let mut app = App::new();
    app.start_tool("Bash", "ls -la", None);
    app.set_tool_note("Allowed by auto mode classifier");
    app.set_tool_note("Context added by hook");
    app.set_tool_note("Flagged by hook: lint failed");
    let finished = app.end_tool("Exit code: 0\ntotal 40", true).expect("ran");
    assert_eq!(
        finished.approval_note.as_deref(),
        Some(
            "Allowed by auto mode classifier · Context added by hook · Flagged by hook: lint failed"
        )
    );
}

/// set_tool_note 忽略等待中的兄弟与空闲队列。
#[test]
fn set_tool_note_ignores_a_waiting_sibling_and_an_idle_queue() {
    // 备注总在它自己调用的 ToolStart 之后——队首仍在
    // Waiting 的批次（以及空队列）不能接住它。
    let mut app = App::new();
    app.set_tool_note("stray"); // must not panic
    app.start_tool_batch(&ping_batch());
    app.set_tool_note("stray");
    assert!(
        app.tool_queue().iter().all(|t| t.approval_note.is_none()),
        "a Waiting front takes no note"
    );
}

/// push_tool_output 追加到运行中工具的尾部。
#[test]
fn push_tool_output_tails_the_running_tool() {
    // 实时流式：每个 ToolOutput 片段追加到运行调用的
    // 输出，让单元格跟踪尾部（docs/ui/tool-streaming.md）。
    let mut app = App::new();
    app.start_tool("Bash", "ping -c 2 x", None);
    app.push_tool_output("line 1\n");
    app.push_tool_output("line 2\n");
    assert_eq!(app.current_tool().unwrap().output, "line 1\nline 2\n");
}

/// 没有运行中工具时 push_tool_output 无效果。
#[test]
fn push_tool_output_is_a_noop_when_no_tool_is_running() {
    let mut app = App::new();
    app.push_tool_output("stray"); // must not panic
    assert!(app.current_tool().is_none());
}

/// push_tool_output 不碰批次里等待的兄弟。
#[test]
fn push_tool_output_does_not_tail_a_waiting_batch_sibling() {
    // 只有队首、*运行中*的调用跟踪输出——Waiting 的批次兄弟
    // （尚未执行）从不是目标，尽管在 start_tool 翻转前的一瞬
    // 它就是队首。队列只运行自己的
    // 队首，所以流出的输出属于运行中的调用。
    let mut app = App::new();
    app.start_tool_batch(&ping_batch());
    app.push_tool_output("early"); // front is Waiting, not Running yet
    assert!(
        app.current_tool().unwrap().output.is_empty(),
        "a Waiting sibling does not accumulate output"
    );
}

/// 屏幕更新追加已定稿文本，并替换实时尾部。
#[test]
fn a_screen_update_appends_settled_text_and_replaces_the_live_tail() {
    // 终端会话流的是屏幕（docs/tools/interactive-shell.md）：
    // 已定稿文本是最终的并追加，实时行替换上一次更新
    // 送出的那些——进度条就是一行原地变化。
    let mut app = App::new();
    app.start_tool("Bash", "sudo pacman -Syy", None);
    app.push_tool_screen("", " extra  10%");
    app.push_tool_screen("", " extra  50%");
    assert_eq!(app.current_tool().unwrap().output, " extra  50%");
    app.push_tool_screen(
        ":: Synchronizing package databases...\n",
        " extra 100%\n multilib 100%",
    );
    assert_eq!(
        app.current_tool().unwrap().output,
        ":: Synchronizing package databases...\n extra 100%\n multilib 100%"
    );
}

/// 新调用不带实时尾部。
#[test]
fn a_new_call_starts_with_no_live_tail() {
    let mut app = App::new();
    app.start_tool("Bash", "one", None);
    app.push_tool_screen("", "the first call's screen");
    app.end_tool("Exit code: 0\nthe first call's screen", true);
    app.start_tool("Bash", "two", None);
    app.push_tool_screen("", "x");
    assert_eq!(
        app.current_tool().unwrap().output,
        "x",
        "the last call's live length cuts nothing from this one"
    );
}

/// 屏幕更新只落到运行中的调用。
#[test]
fn a_screen_update_only_reaches_a_running_call() {
    let mut app = App::new();
    app.push_tool_screen("a\n", "b"); // no call at all: no panic
    app.start_tool_batch(&ping_batch());
    app.push_tool_screen("a\n", "b");
    assert!(
        app.current_tool().unwrap().output.is_empty(),
        "a Waiting sibling has not started"
    );
}

/// 运行中调用的每次变化都提升修订号。
#[test]
fn every_change_to_the_running_call_bumps_its_revision() {
    // 同长度重绘（45% → 46%）不改变转录缓存关注的
    // 长度；修订号才是告诉它变化的信号。
    let mut app = App::new();
    app.start_tool("Bash", "x", None);
    let started = app.tool_revision();
    app.push_tool_screen("", "45%");
    let first = app.tool_revision();
    app.push_tool_screen("", "46%");
    assert!(first > started);
    assert!(app.tool_revision() > first);
    app.set_tool_title("y");
    assert!(app.tool_revision() > first + 1);
}

/// 精炼后的标题替换运行中调用的表头。
#[test]
fn a_refined_title_replaces_the_running_calls_header() {
    let mut app = App::new();
    app.start_tool("BashSession", "b7x2k9m1q ← y⏎", None);
    app.set_tool_title("sudo pacman -Syy ← y⏎");
    assert_eq!(app.current_tool().unwrap().args, "sudo pacman -Syy ← y⏎");
    app.end_tool("Exit code: 0\ndone", true);
    app.set_tool_title("stray"); // nothing running: no panic, nothing changed
    assert!(app.current_tool().is_none());
}

/// apply_tool_screen 只替换实时尾部。
#[test]
fn apply_tool_screen_swaps_only_the_live_tail() {
    let mut output = String::from("settled\n");
    let live = crate::app::apply_tool_screen(&mut output, 0, "", "é live");
    assert_eq!(output, "settled\né live");
    let live = crate::app::apply_tool_screen(&mut output, live, "more\n", "next");
    assert_eq!(output, "settled\nmore\nnext");
    assert_eq!(live, "next".len());
}

/// push_tool_output 不增加 token 计数。
#[test]
fn push_tool_output_does_not_charge_the_token_tally() {
    // 计数只在 end_tool 里按权威的 ToolEnd 输出扣一次——
    // 绝不按流式片段扣（那会重复计数）。
    let mut app = App::new();
    app.begin_stream();
    app.start_tool("Bash", "echo hi", None);
    app.push_tool_output("hi\n");
    assert_eq!(
        app.status().unwrap().tokens,
        0,
        "streaming does not charge tokens"
    );
    app.end_tool("Exit code: 0\nhi", true);
    assert!(
        app.status().unwrap().tokens > 0,
        "end_tool charges the final output once"
    );
}

/// 工具转入后台时，队首调用按“已后台化”结算。
#[test]
fn background_tool_resolves_the_front_call_as_backgrounded() {
    let mut app = App::new();
    app.begin_stream();
    app.start_tool("Bash", "ping x.com", None);
    let tool = app
        .background_tool(
            "Command running in the background. Output is streaming to /tmp/a0/s1/bash_1.output.",
        )
        .expect("resolves the running call");
    assert_eq!(tool.status, ToolStatus::Backgrounded);
    assert_eq!(
        tool.output,
        "Command running in the background. Output is streaming to /tmp/a0/s1/bash_1.output."
    );
    assert!(
        app.current_tool().is_none(),
        "the live queue is empty again"
    );
    assert_eq!(
        app.conversation.history.last(),
        Some(&HistoryItem::Tool(tool)),
        "the backgrounded cell is history — it repaints and rides context"
    );
}

// --- 文件工具的路径显示（docs/tools/tools.md “Path display”） ---

/// 示例中的会话策略：启动目录
/// `~/Codes/tests`，home 为 `/home/devuser`。
fn paths() -> PathDisplay {
    PathDisplay::new(
        "/home/devuser/Codes/tests",
        Some(std::path::PathBuf::from("/home/devuser")),
    )
}

/// cwd 之下的路径显示为相对路径。
#[test]
fn a_path_under_the_cwd_reads_relative_to_it() {
    let paths = paths();
    assert_eq!(
        paths.display("/home/devuser/Codes/tests/hello.py"),
        "hello.py"
    );
    assert_eq!(
        paths.display("/home/devuser/Codes/tests/hello/hello.py"),
        "hello/hello.py"
    );
    assert_eq!(paths.display("/home/devuser/Codes/tests"), ".");
    // 尾随分隔符与点段按词法折叠。
    assert_eq!(paths.display("/home/devuser/Codes/tests/dir/"), "dir");
    assert_eq!(
        paths.display("/home/devuser/Codes/tests/./a/../hello.py"),
        "hello.py"
    );
}

/// cwd 之外、home 之下的路径用 ~ 相对显示。
#[test]
fn a_path_outside_the_cwd_but_under_home_reads_tilde_relative() {
    let paths = paths();
    assert_eq!(paths.display("/home/devuser/hello.py"), "~/hello.py");
    // 近在隔壁也一样——规则看的是“在哪”，不是“多远”：
    // `../other/x.py` 的爬升不如 `~/Codes/other/x.py` 说得清楚。
    assert_eq!(
        paths.display("/home/devuser/Codes/other/x.py"),
        "~/Codes/other/x.py"
    );
    assert_eq!(paths.display("/home/devuser"), "~");
}

/// home 之外的路径显示为绝对路径。
#[test]
fn a_path_outside_home_reads_absolute() {
    let paths = paths();
    assert_eq!(paths.display("/tmp/x.py"), "/tmp/x.py");
    assert_eq!(paths.display("/etc/hosts"), "/etc/hosts");
    assert_eq!(paths.display("/tmp/./a/../x.py"), "/tmp/x.py");
    // 别人的 home 不是 `~`——名字只是以 home 开头的目录
    // 也不是（按路径分量判断包含）。
    assert_eq!(paths.display("/home/other/x.py"), "/home/other/x.py");
    assert_eq!(paths.display("/home/devuserx/f"), "/home/devuserx/f");
}

/// 相对路径先相对 cwd 解析。
#[test]
fn a_relative_path_resolves_against_the_cwd_first() {
    let paths = paths();
    assert_eq!(paths.display("hello.py"), "hello.py");
    assert_eq!(paths.display("./src/../hello.py"), "hello.py");
    // 爬出 cwd 的路径落在哪就是哪，并按与绝对路径相同的
    // 规则显示。
    assert_eq!(paths.display("../sib/f.txt"), "~/Codes/sib/f.txt");
    assert_eq!(paths.display("."), ".");
}

/// 没有 home 时跳过 ~ 规则。
#[test]
fn without_a_home_the_tilde_rule_is_skipped() {
    let paths = PathDisplay::new("/home/devuser/Codes/tests", None);
    assert_eq!(
        paths.display("/home/devuser/hello.py"),
        "/home/devuser/hello.py"
    );
    assert_eq!(
        paths.display("/home/devuser/Codes/tests/hello.py"),
        "hello.py"
    );
}

/// verbatim 策略把每条路径原样保留。
#[test]
fn the_verbatim_policy_leaves_every_path_as_given() {
    // 单元测试的默认值（也是 cwd 不可读的会话所采用的
    // 策略）：表头原样回显参数。
    for path in [
        "/home/devuser/Codes/tests/hello.py",
        "/home/devuser/hello.py",
        "/tmp/./x.py",
        "../rel/path.txt",
    ] {
        assert_eq!(PathDisplay::VERBATIM.display(path), path);
        assert_eq!(PathDisplay::default().display(path), path);
    }
    // 相对 cwd 无从对照：同样原样显示。
    assert_eq!(
        PathDisplay::new("relative", None).display("/tmp/x.py"),
        "/tmp/x.py"
    );
}

/// 策略认识会话的 scratchpad 与 sessions 布局。
#[test]
fn the_policy_knows_the_sessions_scratchpad_and_any_sessions_layout() {
    // 本会话自己的位置，无论 ZEROTH_SCRATCHPAD_DIR 把它放到哪……
    let paths = paths().with_scratchpad(Some("/home/devuser/scratch".into()));
    assert!(paths.in_scratchpad("/home/devuser/scratch/guess.py"));
    assert!(!paths.in_scratchpad("/home/devuser/scratch"));
    assert!(!paths.in_scratchpad("/home/devuser/hello.py"));
    assert!(
        !paths.in_scratchpad("guess.py"),
        "a relative path is the project's"
    );
    // ……以及按布局属于任何会话的位置，这样被恢复的对话仍认得
    // 更早进程写在那里的文件。
    assert!(PathDisplay::VERBATIM.in_scratchpad("/tmp/zeroth-0/a-1/scratchpad/x.py"));
    assert!(!PathDisplay::VERBATIM.in_scratchpad("/tmp/x.py"));
    // 相对目录根本算不上 scratchpad。
    assert!(
        !PathDisplay::VERBATIM
            .with_scratchpad(Some("scratch".into()))
            .in_scratchpad("scratch/x.py")
    );
}

/// 边界注入之前，应用保持 verbatim 策略。
#[test]
fn the_app_holds_the_verbatim_policy_until_the_boundary_injects_one() {
    let mut app = App::new();
    assert_eq!(*app.path_display(), PathDisplay::VERBATIM);
    app.set_path_display(paths());
    assert_eq!(
        app.path_display().display("/home/devuser/hello.py"),
        "~/hello.py"
    );
}

/// 表头链接指向文件的绝对 URL。
#[test]
fn the_header_link_is_the_files_absolute_url() {
    // `● Write(hello.py)` 表头的 `file://` 目标指向整份
    // 文件，无论该行显示多短的形式（docs/ui/links.md）。
    let paths = paths();
    assert_eq!(
        paths
            .file_url("/home/devuser/Codes/tests/hello.py")
            .as_deref(),
        Some("file:///home/devuser/Codes/tests/hello.py")
    );
    assert_eq!(
        paths.file_url("hello.py").as_deref(),
        Some("file:///home/devuser/Codes/tests/hello.py"),
        "a relative argument resolves against the cwd"
    );
    assert_eq!(
        paths.file_url("/home/devuser/hello.py").as_deref(),
        Some("file:///home/devuser/hello.py"),
        "the `~` form still links the absolute file"
    );
    assert_eq!(paths.file_url(""), None);
    assert_eq!(
        paths.file_url("~/notes.txt").as_deref(),
        Some("file:///home/devuser/notes.txt"),
        "a `~/` path expands against home rather than joining onto cwd"
    );
    assert_eq!(paths.file_url("~").as_deref(), Some("file:///home/devuser"),);
    assert_eq!(
        PathDisplay::new("/repo", None).file_url("~/notes.txt"),
        None,
        "without home, a `~/` path cannot resolve"
    );
}

/// verbatim 策略只链接它能定位的路径。
#[test]
fn the_verbatim_policy_links_only_what_it_can_place() {
    // 没有 cwd：绝对路径自成位置，相对路径则无处可依。
    assert_eq!(
        PathDisplay::VERBATIM.file_url("/tmp/x.py").as_deref(),
        Some("file:///tmp/x.py")
    );
    assert_eq!(PathDisplay::VERBATIM.file_url("rel/x.py"), None);
    assert_eq!(
        PathDisplay::new("relative", None).file_url("rel/x.py"),
        None
    );
}

/// 后端在该轮单元格之前公告的线上身份。
fn round_call(id: &str, name: &str) -> zeroth_kernel::stream::RoundCall {
    round_call_with(id, name, "{}")
}

/// [`round_call`] 给出模型为调用写下的原始参数。
fn round_call_with(id: &str, name: &str, arguments: &str) -> zeroth_kernel::stream::RoundCall {
    zeroth_kernel::stream::RoundCall {
        id: id.to_string(),
        name: name.to_string(),
        arguments: arguments.to_string(),
    }
}

fn summary(name: &str, args: &str) -> ToolCallSummary {
    ToolCallSummary {
        call_id: None,
        name: name.to_string(),
        args: args.to_string(),
    }
}

/// 宣告轮次给每条记录盖上 provider id 和同一个批次号。
#[test]
fn an_announced_round_stamps_the_provider_ids_and_one_batch_on_every_record() {
    // 模型所做的一轮：bash 调用、task 调用、read——按这个
    // 顺序。批次公告列出两个可见调用；task
    // 调用走自己的事件结算。每条记录最终都带上
    // 提供方给调用的 id，以及该轮唯一的批次 id
    // （docs/providers/prompt-caching.md）。
    let mut app = App::new();
    app.begin_stream();
    app.open_round(vec![
        round_call("call_x", "bash"),
        round_call("call_t", "taskupdate"),
        round_call("call_y", "read"),
    ]);
    let batch = app.open_round_batch().expect("a round is open");
    app.start_tool_batch(&[summary("Bash", "ls"), summary("Read", "a.rs")]);
    app.start_tool("Bash", "ls", Some(r#"{"command":"ls"}"#));
    app.end_tool("a", true);
    app.record_task_call(
        "TaskUpdate",
        "#1 → completed",
        r#"{"taskId":"1","status":"completed"}"#,
        "Updated task #1 status",
        true,
        zeroth_state::tasks::TaskStore::new(),
    );
    app.start_tool("Read", "a.rs", Some(r#"{"path":"a.rs"}"#));
    app.end_tool("source", true);
    let identities: Vec<(Option<String>, Option<u64>)> = app
        .conversation
        .history
        .iter()
        .filter_map(|item| match item {
            HistoryItem::Tool(tool) => Some((tool.call_id.clone(), tool.batch)),
            HistoryItem::TaskCall(record) => Some((record.call_id.clone(), record.batch)),
            _ => None,
        })
        .collect();
    assert_eq!(
        identities,
        vec![
            (Some("call_x".to_string()), Some(batch)),
            (Some("call_t".to_string()), Some(batch)),
            (Some("call_y".to_string()), Some(batch)),
        ],
        "{:?}",
        app.conversation.history
    );
}

/// 宣告轮次给每条记录盖上它在模型顺序中的位置。
#[test]
fn an_announced_round_stamps_each_records_position_in_the_models_order() {
    // 模型的一轮：[bash, agent, taskupdate, read]。agent 组
    // 先结算，task 调用走自己的事件，于是记录
    // 以另一种顺序落地——每条都带上模型给该调用的
    // 下标，重放因此能还原线上的顺序
    // （docs/providers/prompt-caching.md）。
    let mut app = App::new();
    app.begin_stream();
    app.open_round(vec![
        round_call("call_b", "bash"),
        round_call("call_a", "agent"),
        round_call("call_t", "taskupdate"),
        round_call("call_r", "read"),
    ]);
    let mut specs = agent_specs(false);
    specs.truncate(1);
    specs[0].call_id = Some("call_a".to_string());
    app.start_agent_group(false, &specs);
    assert_eq!(
        app.agents()[0].position,
        Some(1),
        "the launch's index in the round"
    );
    app.finish_agent_group(
        false,
        &[AgentCallDone {
            id: "a1".into(),
            output: "done".into(),
            ok: true,
        }],
    );
    app.start_tool_batch(&[summary("Bash", "ls"), summary("Read", "a.rs")]);
    app.start_tool("Bash", "ls", Some(r#"{"command":"ls"}"#));
    app.end_tool("a", true);
    app.record_task_call(
        "TaskUpdate",
        "#1 → completed",
        r#"{"taskId":"1","status":"completed"}"#,
        "Updated task #1 status",
        true,
        zeroth_state::tasks::TaskStore::new(),
    );
    app.start_tool("Read", "a.rs", Some(r#"{"path":"a.rs"}"#));
    app.end_tool("source", true);
    let positions: Vec<(Option<String>, Option<usize>)> = app
        .conversation
        .history
        .iter()
        .flat_map(|item| match item {
            HistoryItem::Tool(tool) => vec![(tool.call_id.clone(), tool.position)],
            HistoryItem::TaskCall(record) => vec![(record.call_id.clone(), record.position)],
            HistoryItem::AgentGroup(group) => group
                .agents
                .iter()
                .map(|entry| (entry.call_id.clone(), entry.position))
                .collect(),
            _ => Vec::new(),
        })
        .collect();
    assert_eq!(
        positions,
        vec![
            (Some("call_a".to_string()), Some(1)),
            (Some("call_b".to_string()), Some(0)),
            (Some("call_t".to_string()), Some(2)),
            (Some("call_r".to_string()), Some(3)),
        ],
        "{:?}",
        app.conversation.history
    );
}

/// 宣告轮次把模型自己的参数发给每个等待调用。
#[test]
fn an_announced_round_gives_each_waiting_call_the_models_own_arguments() {
    // 批次公告只带表头摘要；它之前的轮次
    // 带着模型的原始参数，于是一个从未走到自己
    // ToolStart 的调用，也能准确记录模型
    // 要求的内容（docs/input/interrupt.md）。
    let ping = r#"{"command":"ping google.com -c 10","timeout":60000}"#;
    let ls = r#"{"command":"ls -la","description":"List files"}"#;
    let mut app = App::new();
    app.begin_stream();
    app.open_round(vec![
        round_call_with("call_ping", "bash", ping),
        round_call_with("call_ls", "bash", ls),
    ]);
    app.start_tool_batch(&[
        summary("Bash", "ping google.com -c 10"),
        summary("Bash", "ls -la"),
    ]);
    let arguments: Vec<Option<&str>> = app
        .tool_queue()
        .iter()
        .map(|call| call.arguments.as_deref())
        .collect();
    assert_eq!(arguments, [Some(ping), Some(ls)]);
    // hook 的 `updatedInput` 会改写实际运行的内容：调用自己的 ToolStart
    // 仍有最终决定权。
    let rewritten = r#"{"command":"ping google.com -c 3"}"#;
    app.start_tool("Bash", "ping google.com -c 3", Some(rewritten));
    assert_eq!(
        app.current_tool()
            .and_then(|call| call.arguments.as_deref()),
        Some(rewritten)
    );
}

/// 中断的轮次也会重放模型做过的每个调用。
#[test]
fn an_interrupted_round_replays_every_call_the_model_made() {
    // 模型的并行轮次：两个 bash 调用。第一个在运行，
    // Esc 落下时第二个仍是 `⎿ Waiting…`。下一请求必须
    // 仍带上两个调用——一条助手消息，使用提供方自己的
    // id 和模型自己的参数——各自得到 `Interrupted by
    // user` 的答复，然后是通知。上下文里缺掉的调用，就是模型
    // 不再知道自己做过的调用（docs/input/interrupt.md）。
    let ping = r#"{"command":"ping google.com -c 10","timeout":60000}"#;
    let ls = r#"{"command":"ls -la","description":"List files"}"#;
    let mut app = App::new();
    app.record_user_message("ping google, then list the files");
    app.begin_stream();
    app.open_round(vec![
        round_call_with("call_ping", "bash", ping),
        round_call_with("call_ls", "bash", ls),
    ]);
    app.start_tool_batch(&[
        summary("Bash", "ping google.com -c 10"),
        summary("Bash", "ls -la"),
    ]);
    app.start_tool("Bash", "ping google.com -c 10", Some(ping));
    app.interrupt_turn(0).expect("a turn was active");

    use zeroth_context::{ContextMessage, ContextRole, ContextToolCall};
    assert_eq!(
        zeroth_context::context_messages(&app.conversation.history),
        vec![
            ContextMessage::new(ContextRole::User, "ping google, then list the files"),
            ContextMessage::assistant_tool_calls(
                "",
                vec![
                    ContextToolCall::new("call_ping", "bash", ping),
                    ContextToolCall::new("call_ls", "bash", ls),
                ],
            ),
            ContextMessage::tool_result("call_ping", INTERRUPT_TOOL_OUTPUT),
            ContextMessage::tool_result("call_ls", INTERRUPT_TOOL_OUTPUT),
            ContextMessage::new(ContextRole::User, format!("[error] {INTERRUPT_NOTICE}")),
        ]
    );
}

/// 没有轮次的批次公告不带 id。
#[test]
fn a_batch_announced_without_a_round_carries_no_ids() {
    // 离线 dummy 公告批次但从不公告轮次：它的记录
    // 保持无戳，并按合成 id 重放，一如既往。
    let mut app = App::new();
    app.begin_stream();
    app.start_tool_batch(&[summary("Bash", "ls")]);
    app.start_tool("Bash", "ls", None);
    app.end_tool("a", true);
    let HistoryItem::Tool(tool) = &app.conversation.history[0] else {
        panic!("a tool record: {:?}", app.conversation.history);
    };
    assert_eq!(tool.call_id, None);
    assert_eq!(tool.batch, Some(1));
    assert_eq!(tool.position, None);
}

/// 每个宣告轮次自成一个批次，新回合忘掉上一个。
#[test]
fn each_announced_round_is_its_own_batch_and_a_new_turn_forgets_the_last() {
    let mut app = App::new();
    app.begin_stream();
    app.open_round(vec![round_call("call_1", "bash")]);
    app.start_tool_batch(&[summary("Bash", "ls")]);
    app.start_tool("Bash", "ls", None);
    app.end_tool("a", true);
    app.open_round(vec![round_call("call_2", "bash")]);
    app.start_tool_batch(&[summary("Bash", "pwd")]);
    app.start_tool("Bash", "pwd", None);
    app.end_tool("/x", true);
    let batches: Vec<Option<u64>> = app
        .conversation
        .history
        .iter()
        .filter_map(|item| match item {
            HistoryItem::Tool(tool) => Some(tool.batch),
            _ => None,
        })
        .collect();
    assert_eq!(batches.len(), 2);
    assert_ne!(
        batches[0], batches[1],
        "two rounds, two batches: {batches:?}"
    );
    app.begin_stream();
    assert_eq!(app.open_round_batch(), None, "a new turn opens on no round");
}

// --- 实时尾部：哪些行仍在动（docs/ui/tool-streaming.md） ---

/// 实时尾部只重盖被重绘的那行，其余保留。
#[test]
fn live_tail_stamps_a_redrawn_row_and_keeps_the_rest() {
    // pacman 的进度条：下面已完成的那条保留最后一次
    // 变化的戳，而上面那条正在重绘。
    let mut tail = LiveTail::default();
    let mut out = String::new();
    tail.apply(
        &mut out,
        "",
        " core 10%\n extra 100%",
        Duration::from_secs(1),
    );
    tail.apply(
        &mut out,
        "",
        " core 50%\n extra 100%",
        Duration::from_secs(4),
    );
    assert_eq!(out, " core 50%\n extra 100%");
    assert_eq!(
        tail.changed(),
        &[Duration::from_secs(4), Duration::from_secs(1)]
    );
}

/// 实时尾部把窗口锚在仍在动的最低行。
#[test]
fn live_tail_anchors_the_window_on_the_lowest_row_still_moving() {
    let mut tail = LiveTail::default();
    let mut out = String::new();
    tail.apply(
        &mut out,
        ":: Synchronizing\n",
        " core 10%\n extra 10%\n multilib 100%",
        Duration::from_secs(1),
    );
    // 最新变化覆盖的范围内，每一行都还在动：
    // 窗口止于最后一行，也就是今天的尾部。
    assert_eq!(tail.anchor(4), 3);
    tail.apply(
        &mut out,
        "",
        " core 60%\n extra 60%\n multilib 100%",
        Duration::from_secs(4),
    );
    // multilib 比最新变化早三秒停下：窗口
    // 止于 extra，仍在动的最低行。
    assert_eq!(tail.anchor(4), 2);
    // 没有活动行：到末尾为止。
    assert_eq!(LiveTail::default().anchor(4), 3);
    assert_eq!(LiveTail::default().anchor(0), 0);
}

/// 实时尾部跟随最新活动，而不是时钟。
#[test]
fn live_tail_follows_the_newest_activity_not_the_clock() {
    // 下载卡住：十秒没有行变化。参照点是
    // 最新变化，所以窗口保持，而不是掉到末尾、等数据
    // 再流时又弹回来。
    let mut tail = LiveTail::default();
    let mut out = String::new();
    tail.apply(
        &mut out,
        "",
        " core 10%\n extra 100%",
        Duration::from_secs(1),
    );
    tail.apply(
        &mut out,
        "",
        " core 50%\n extra 100%",
        Duration::from_secs(4),
    );
    assert_eq!(tail.anchor(2), 0);
    // 十秒静默什么也不改：同样的行，同样的戳。
    tail.apply(
        &mut out,
        "",
        " core 50%\n extra 100%",
        Duration::from_secs(14),
    );
    assert_eq!(tail.anchor(2), 0);
}

/// 定稿行会平移实时尾部用来比较的行号。
#[test]
fn live_tail_settled_lines_shift_the_rows_it_compares() {
    // 滚出可达范围的行会定稿；它之后的行仍是
    // 同一批行，整体上移一位，戳不变。
    let mut tail = LiveTail::default();
    let mut out = String::new();
    tail.apply(&mut out, "", "a\nb\nc", Duration::from_secs(1));
    tail.apply(&mut out, "a\n", "b\nc\nd", Duration::from_secs(5));
    assert_eq!(out, "a\nb\nc\nd");
    assert_eq!(
        tail.changed(),
        &[
            Duration::from_secs(1),
            Duration::from_secs(1),
            Duration::from_secs(5)
        ]
    );
}

/// 屏幕更新盖上命令的时钟。
#[test]
fn a_screen_update_is_stamped_with_the_commands_clock() {
    let mut app = App::new();
    app.start_tool("Bash", "sudo pacman -Syy", None);
    app.set_command_elapsed(Some(Duration::from_secs(1)));
    app.push_tool_screen("", " core 10%\n extra 100%");
    app.set_command_elapsed(Some(Duration::from_secs(4)));
    app.push_tool_screen("", " core 20%\n extra 100%");
    assert_eq!(
        app.live_tail().anchor(2),
        0,
        "the window follows the row still moving"
    );
    // 下一个调用从零开始——时钟也是，于是上一个
    // 命令的读数绝不会盖到新调用的头几行。
    app.end_tool("Exit code: 0", true);
    app.start_tool("Bash", "ls", None);
    assert_eq!(
        app.command_elapsed(),
        None,
        "a new command has run no time yet"
    );
    assert_eq!(*app.live_tail(), LiveTail::default());
}

/// 追加输出会把实时行定稿。
#[test]
fn appended_output_settles_the_live_rows() {
    // 后端混用两种形式：实时行之后追加的文本
    // 让它们定稿，于是下一次屏幕更新不替换它们中的任何内容。
    let mut app = App::new();
    app.start_tool("Bash", "x", None);
    app.push_tool_screen("", "45%");
    app.push_tool_output("\ndone\n");
    app.push_tool_screen("", "next");
    assert_eq!(app.current_tool().unwrap().output, "45%\ndone\nnext");
}

// --- 并发调用，按 id 路由（docs/tools/parallel-tools.md） ---

fn id_batch() -> Vec<ToolCallSummary> {
    ["c1", "c2", "c3"]
        .iter()
        .map(|id| ToolCallSummary {
            call_id: Some((*id).to_string()),
            name: "Bash".to_string(),
            args: format!("run {id}"),
        })
        .collect()
}

/// 一批 id 可以同时运行多个单元格。
#[test]
fn a_batch_of_ids_runs_several_cells_at_once() {
    // 每个 worker 启动时公告自己的调用：多个单元格
    // 同时 `Running`，各自对应自己 id 的名字。
    let mut app = App::new();
    app.start_tool_batch(&id_batch());
    app.start_tool_for(Some("c2"), "Bash", "run c2", None);
    app.start_tool_for(Some("c1"), "Bash", "run c1", None);
    assert_eq!(app.tool_queue().len(), 3, "no extra cells were pushed");
    assert_eq!(app.tool_queue()[0].status, ToolStatus::Running);
    assert_eq!(app.tool_queue()[1].status, ToolStatus::Running);
    assert_eq!(app.tool_queue()[2].status, ToolStatus::Waiting);
}

/// 实时输出落在它 id 指名的单元格上。
#[test]
fn live_output_lands_on_the_cell_its_id_names() {
    let mut app = App::new();
    app.start_tool_batch(&id_batch());
    app.start_tool_for(Some("c1"), "Bash", "run c1", None);
    app.start_tool_for(Some("c2"), "Bash", "run c2", None);
    app.push_tool_output_for(Some("c1"), "one\n");
    app.push_tool_output_for(Some("c2"), "two\n");
    app.push_tool_output_for(Some("c1"), "more\n");
    assert_eq!(app.tool_queue()[0].output, "one\nmore\n");
    assert_eq!(app.tool_queue()[1].output, "two\n");
    // 屏幕行也按调用区分：c1 实时块的重绘绝不
    // 替换 c2 的。
    app.push_tool_screen_for(Some("c1"), "", "10%");
    app.push_tool_screen_for(Some("c2"), "", "20%");
    app.push_tool_screen_for(Some("c1"), "", "30%");
    assert_eq!(app.tool_queue()[0].output, "one\nmore\n30%");
    assert_eq!(app.tool_queue()[1].output, "two\n20%");
}

/// 带 id 的启动压入一个可按 id 路由的独立单元格。
#[test]
fn a_start_with_an_id_pushes_a_lone_cell_it_can_route_to() {
    // 没有批次公告它：id 仍然盖在新调用上，于是它
    // 后续片段落在它上面。
    let mut app = App::new();
    app.start_tool_for(Some("solo"), "Bash", "ls", None);
    assert_eq!(app.tool_queue().len(), 1);
    assert_eq!(app.current_tool().unwrap().call_id.as_deref(), Some("solo"));
    app.push_tool_output_for(Some("solo"), "ok\n");
    assert_eq!(app.current_tool().unwrap().output, "ok\n");
}

/// 同一 id 的第二次启动不再新增单元格。
#[test]
fn a_second_start_for_the_same_id_does_not_add_a_cell() {
    let mut app = App::new();
    app.start_tool_batch(&id_batch());
    app.start_tool_for(Some("c1"), "Bash", "run c1", None);
    app.start_tool_for(Some("c1"), "Bash", "run c1", None);
    assert_eq!(app.tool_queue().len(), 3);
}

/// 按 id 结算的调用不影响仍在运行的兄弟。
#[test]
fn a_call_resolves_by_id_while_its_siblings_keep_running() {
    let mut app = App::new();
    app.start_tool_batch(&id_batch());
    app.start_tool_for(Some("c1"), "Bash", "run c1", None);
    app.start_tool_for(Some("c2"), "Bash", "run c2", None);
    app.set_tool_run_for(Some("c2"), failed_run());
    let resolved = app
        .end_tool_for(Some("c2"), "Exit code: 1", false)
        .expect("c2 was live");
    assert_eq!(resolved.run, failed_run());
    assert_eq!(resolved.call_id.as_deref(), Some("c2"));
    // 记录已落地、c2 的单元格已消失；c1 仍在运行，c3
    // 仍在等自己的时段。
    assert!(
        matches!(app.conversation.history.last(), Some(HistoryItem::Tool(t)) if t.call_id.as_deref() == Some("c2"))
    );
    assert_eq!(app.tool_queue().len(), 2);
    assert_eq!(app.tool_queue()[0].status, ToolStatus::Running);
    assert_eq!(app.tool_queue()[0].call_id.as_deref(), Some("c1"));
    assert_eq!(app.tool_queue()[1].status, ToolStatus::Waiting);
}

/// 结算一个已不在活动的 id 是无操作。
#[test]
fn a_resolution_for_an_id_no_longer_live_is_a_noop() {
    // Esc 已先结算了队列；迟到的事件绝不能造出
    // 幽灵单元格或重复记录。
    let mut app = App::new();
    app.start_tool_batch(&id_batch());
    app.fail_live_queue(
        INTERRUPT_TOOL_OUTPUT,
        zeroth_kernel::stream::ToolErrorKind::Interrupted,
    );
    let history = app.conversation.history.len();
    assert!(app.end_tool_for(Some("c1"), "late", true).is_none());
    assert!(app.reject_tool_for(Some("c2"), "late", "late").is_none());
    assert_eq!(app.conversation.history.len(), history);
    assert!(app.tool_queue().is_empty());
}

/// Ctrl+B 按 id 瞄准第一个运行中的命令。
#[test]
fn ctrl_b_targets_the_first_running_command_by_id() {
    // 提示画在每个运行中的命令下方；按键点名其中
    // 第一个，兄弟的运行器从不会吞掉这个闩。
    let mut app = App::new();
    app.start_tool_batch(&id_batch());
    app.start_tool_for(Some("c2"), "Bash", "run c2", None);
    app.start_tool_for(Some("c1"), "Bash", "run c1", None);
    assert_eq!(
        app.background_target(),
        Some("c1"),
        "the queue's first running command, not the worker that started last"
    );
    app.end_tool_for(Some("c1"), "done", true);
    assert_eq!(app.background_target(), Some("c2"));
    app.end_tool_for(Some("c2"), "done", true);
    assert_eq!(app.background_target(), None, "nothing left to background");
}
