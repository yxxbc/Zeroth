//! 纯脚本回合：`turn_events` 的整个事件顺序。

use super::*;
use zeroth_model::tools::PathDisplay;

#[test]
fn a_table_prompt_streams_a_pure_table_turn() {
    // 提到 "table" 的 prompt 演 markdown 表格演示：纯文本回合——没有思考
    // 阶段、没有工具调用（工具会把回复切开、提前冲刷这个块）——碎片拼起来
    // 就是回复，最后是 StreamDone。回复里是多行 GFM 表格，表格**后面**还有
    // 正文，所以块在推流中途闭合：正是冒烟套件守着的条带收缩几何。
    let events = turn_events("show me a table", 0);
    let text = chunk_text(&events);
    assert_eq!(text, dummy_response("show me a table"));
    assert!(text.contains("| ID | Name |"), "carries the table: {text}");
    let tail = text
        .split_once("| 10 | Regex |")
        .expect("the table's last row")
        .1;
    assert!(
        tail.contains("properly in Markdown.") && tail.contains("/model"),
        "prose follows the table so the block closes mid-stream: {tail}"
    );
    assert!(
        !events.iter().any(|e| matches!(
            e,
            StreamEvent::ToolBatch(_) | StreamEvent::ToolStart { .. } | StreamEvent::ThinkingStart
        )),
        "a table turn is text-only"
    );
    assert!(matches!(events.last(), Some(StreamEvent::StreamDone)));
}

#[test]
fn turn_events_chunks_still_reconstruct_the_reply() {
    // 工具事件夹在中间，但只看 Chunk 事件，拼起来必须恰好是 dummy 的回复。
    let prompt = "tell me something";
    let text = chunk_text(&turn_events(prompt, 0));
    assert_eq!(text, dummy_response(prompt));
}

#[test]
fn a_compact_prompt_plays_a_text_only_summary_turn() {
    // `/compact` 的总结 prompt 绝不能触发脚本化的工具批次或思考阶段——
    // codex 发总结请求时不带工具，离线路径（以及 smoke.sh）驱动的正是这一
    // 支。
    let events = turn_events(crate::context::SUMMARIZATION_PROMPT, 0);
    assert!(
        events
            .iter()
            .all(|e| matches!(e, StreamEvent::Chunk(_) | StreamEvent::StreamDone)),
        "text-only: {events:?}"
    );
    assert!(matches!(events.last(), Some(StreamEvent::StreamDone)));
    let text = chunk_text(&events);
    assert!(
        !text.trim().is_empty(),
        "a non-empty canned summary streams"
    );
}

#[test]
fn turn_events_interleaves_at_least_one_tool_call() {
    let events = turn_events("hi", 0);
    let starts = events
        .iter()
        .filter(|e| matches!(e, StreamEvent::ToolStart { .. }))
        .count();
    // 定案是 `ToolEnd`，或者——文件工具，它们的模型侧确认行与单元格上的
    // 编号正文不同——`ToolAnswered`。
    let ends = events
        .iter()
        .filter(|e| {
            matches!(
                e,
                StreamEvent::ToolEnd { .. } | StreamEvent::ToolAnswered { .. }
            )
        })
        .count();
    assert!(starts >= 1, "a turn runs at least one tool");
    assert_eq!(starts, ends, "every ToolStart has a matching resolution");
}

#[test]
fn turn_events_announces_a_parallel_batch_before_its_tools() {
    // dummy 脚本化一个并行 `Bash` 批次：一个 `ToolBatch`（≥2 个调用）在
    // 第一个 `ToolStart` *之前*发出，UI 因此把还没轮到的调用显示成
    // `⎿ Waiting…`。批次条目里的 `(name, args)` 按顺序等于随后运行它们的
    // `ToolStart`。
    let events = turn_events("hi", 0);
    let batch_pos = events
        .iter()
        .position(|e| matches!(e, StreamEvent::ToolBatch(_)))
        .expect("the dummy announces a parallel batch");
    let StreamEvent::ToolBatch(items) = &events[batch_pos] else {
        unreachable!()
    };
    assert!(items.len() >= 2, "the batch has several parallel calls");
    let first_start = events
        .iter()
        .position(|e| matches!(e, StreamEvent::ToolStart { .. }))
        .expect("the batch runs its tools");
    assert!(
        batch_pos < first_start,
        "the batch is announced before any call starts"
    );
    // 批次条目等于随后 `ToolStart` 的名字/参数。
    let following_starts: Vec<ToolCallSummary> = events[batch_pos + 1..]
        .iter()
        .filter_map(|e| match e {
            StreamEvent::ToolStart { name, args, .. } => Some(ToolCallSummary {
                call_id: None,
                name: name.clone(),
                args: args.clone(),
            }),
            _ => None,
        })
        .take(items.len())
        .collect();
    assert_eq!(
        *items, following_starts,
        "each announced call matches its ToolStart"
    );
}

#[test]
fn a_parallel_prompt_triggers_the_vivid_three_call_bash_batch() {
    // 提到 "parallel" 的 prompt 选那出醒目的演示：一个 `ToolBatch` 里三条
    // `Bash(ping …)` 调用提前宣告（没轮到的显示 `⎿ Waiting…`），再按序
    // 运行。默认回合保持紧凑的两调用批次。
    let events = turn_events("run three pings in parallel", 0);
    let StreamEvent::ToolBatch(items) = events
        .iter()
        .find(|e| matches!(e, StreamEvent::ToolBatch(_)))
        .expect("a parallel prompt announces a batch")
    else {
        unreachable!()
    };
    assert_eq!(items.len(), 3, "three parallel calls: {items:?}");
    assert!(
        items
            .iter()
            .all(|s| s.name == "Bash" && s.args.contains("ping")),
        "every call is a Bash ping: {items:?}"
    );
    let ends = events
        .iter()
        .filter(|e| matches!(e, StreamEvent::ToolEnd { .. }))
        .count();
    assert_eq!(ends, 3, "all three calls run");
}

#[test]
fn the_default_turn_is_one_errand_in_three_steps() {
    // 回答一切的回合是一个*故事*，不是样品柜：读脚本、改它、跑它——同一个
    // 文件上的三次调用，按这个顺序，最后一条的输出就是中间那条落地的证据。
    // 互相不相干的单元格只是把同样的控件再演一遍，什么也教不会。
    let events = turn_events("hello there", 0);
    let StreamEvent::ToolBatch(items) = events
        .iter()
        .find(|e| matches!(e, StreamEvent::ToolBatch(_)))
        .expect("the default turn still announces a batch")
    else {
        unreachable!()
    };
    let names: Vec<&str> = items.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(
        names,
        ["Read", "Edit", "Bash"],
        "read, edit, run: {items:?}"
    );
    let path = &items[0].args;
    assert_eq!(
        &items[1].args, path,
        "the edit changes the file it just read"
    );
    assert!(
        items[2].args.contains(path.as_str()),
        "the command runs that same file: {items:?}"
    );
}

/// 一轮里工具按顺序定案的全部 `(name, args, output)`——`output` 是**展示**
/// 文本，所以两段式定案（`ToolAnswered`：文件工具的编号正文压过一行确认）
/// 贡献它的 `display`，跟普通 `ToolEnd` 贡献 `output` 一样。
fn settled_calls(events: &[StreamEvent]) -> Vec<(String, String, String)> {
    let mut settled = Vec::new();
    let mut open: Option<(String, String)> = None;
    for event in events {
        match event {
            StreamEvent::ToolStart { name, args, .. } => {
                open = Some((name.clone(), args.clone()));
            }
            StreamEvent::ToolEnd { output, .. }
            | StreamEvent::ToolAnswered {
                display: output, ..
            } => {
                let (name, args) = open.take().expect("a resolution closes a ToolStart");
                settled.push((name, args, output.clone()));
            }
            _ => {}
        }
    }
    settled
}

/// 一轮里名为 `name` 的那次调用（参数与输出）。
fn one_call(events: &[StreamEvent], name: &str) -> (String, String) {
    settled_calls(events)
        .into_iter()
        .find(|(n, ..)| n == name)
        .map(|(_, args, output)| (args, output))
        .unwrap_or_else(|| panic!("the turn ran no {name} call"))
}

#[test]
fn the_read_cell_carries_the_executor_s_numbered_output() {
    // 演示的全部意义就是渲染得跟真代理一样，所以脚本化的 `read` 以**真
    // 执行器的输出**定案：`format_read` 的 `{n:>W} {text}` 行号栏。UI 把
    // 它解析成带编号、带高亮的文件单元格；换成罐头散文就只能落成纯文本
    // 一瞥，用户看到的就是这个差别。
    let (args, output) = one_call(&turn_events("hello there", 0), "Read");
    assert!(
        args.ends_with(".py"),
        "the demo reads the script it goes on to edit and run: {args}"
    );
    let width = output.lines().count().to_string().len().max(1);
    for (i, line) in output.lines().enumerate() {
        let (gutter, rest) = line.split_at(width);
        assert_eq!(
            gutter.trim_start().parse::<usize>().ok(),
            Some(i + 1),
            "line {} is not numbered like format_read: {line:?}",
            i + 1
        );
        assert!(
            rest.starts_with(' '),
            "a single space separates number from text: {line:?}"
        );
    }
    // 文件单元格的内联预览最多十行，演示的脚本故意多跑几行：提交后的单元
    // 格因此带着 `… +N lines (ctrl+o to expand)` 尾巴——回答任何问题的回合
    // 顺带教了这个键，转录里也留着内联单元格不显示的行，正是 `smoke.sh`
    // 要翻到的。
    assert!(
        output.lines().count() > 10,
        "the demo's read caps, so its cell shows the ctrl+o tail"
    );
}

/// 循环为 `prompt` 回合里名为 `name` 的调用会建的单元格，按 80 列渲染。
fn cell_lines(prompt: &str, name: &str) -> Vec<ratatui::text::Line<'static>> {
    let (args, output) = one_call(&turn_events(prompt, 0), name);
    let call = zeroth_model::tools::ToolCall {
        name: name.to_string(),
        args,
        status: zeroth_model::tools::ToolStatus::Ok,
        output,
        timestamp: String::new(),
        shell: false,
        truncated: false,
        context_output: None,
        arguments: None,
        approval_note: None,
        batch: None,
        call_id: None,
        position: None,
        run: crate::stream::ToolRun::default(),
    };
    crate::ui::tool_lines(&call, 80, &PathDisplay::VERBATIM)
}

/// 一行渲染出来的文字，样式丢掉。
fn text_of(line: &ratatui::text::Line<'_>) -> String {
    line.spans.iter().map(|s| s.content.to_string()).collect()
}

#[test]
fn the_hooks_demo_s_refusal_names_the_event_the_hook_and_its_file() {
    // 离线拒绝就是线上那一条：红色单元格说清是哪个事件的钩子拒的、哪个
    // 钩子、配在哪个 `hooks.json` 里——三行全内联，从不折进提示后面——
    // 而“别重试”的指示只给模型。
    let events = turn_events("show me the hooks demo", 0);
    let (display, result) = events
        .iter()
        .find_map(|e| match e {
            StreamEvent::ToolRejected {
                display, result, ..
            } => Some((display.clone(), result.clone())),
            _ => None,
        })
        .expect("the demo refuses one call");
    assert!(
        result.ends_with("\nDo not retry the same call; address the reason or ask the user."),
        "{result}"
    );
    let call = zeroth_model::tools::ToolCall {
        name: "Bash".to_string(),
        args: "rm -rf build/".to_string(),
        status: zeroth_model::tools::ToolStatus::Failed,
        output: display,
        timestamp: String::new(),
        shell: false,
        truncated: false,
        context_output: Some(result),
        arguments: None,
        approval_note: None,
        batch: None,
        call_id: None,
        position: None,
        run: crate::stream::ToolRun::default(),
    };
    let rows: Vec<String> = crate::ui::tool_lines(&call, 80, &PathDisplay::VERBATIM)
        .iter()
        .map(text_of)
        .collect();
    assert_eq!(
        rows,
        [
            "✗ Bash(rm -rf build/)",
            "  ⎿  Blocked by PreToolUse hook: no destructive deletes outside ./tmp",
            "     Hook: ~/.zeroth/hooks/no-deletes.sh",
            "     Config: ~/.zeroth/hooks.json",
        ]
    );
    // 真跑的那次调用带着 PostToolUse 钩子的那一行，事件名跟线上运行器一样。
    assert!(
        events
            .iter()
            .any(|e| matches!(e, StreamEvent::ToolNote { note: n, .. }
            if *n == crate::llm::hooks::context_added_note("PostToolUse"))),
        "{events:?}"
    );
    assert_eq!(
        crate::llm::hooks::context_added_note("PostToolUse"),
        "Context added by PostToolUse hook"
    );
}

#[test]
fn the_hooks_demo_s_stop_hook_keeps_it_going_under_the_live_cell() {
    // 演示收尾的 Stop 钩子跟真的一样拦一下：反馈是线上那两段文本，单元格
    // 是线上构建器的报告、线上渲染器画的——它换来的那一轮紧随其后推流，
    // 以交接收尾。
    let events = turn_events("show me the hooks demo", 0);
    let at = events
        .iter()
        .position(|e| matches!(e, StreamEvent::HookNote { .. }))
        .expect("the demo's Stop hook speaks");
    let StreamEvent::HookNote {
        label,
        text,
        report,
    } = &events[at]
    else {
        unreachable!("found above");
    };
    assert_eq!(label, "Stop hook");
    assert!(
        text.starts_with("Stop hook feedback: ")
            && text.ends_with("\nHook: ~/.zeroth/hooks/stop.sh\nConfig: ~/.zeroth/hooks.json"),
        "the model's feedback, naming the hook: {text}"
    );
    let report = report.as_ref().expect("the block is shown");
    let rows: Vec<String> = crate::ui::hook_report_lines(report, 100)
        .iter()
        .map(|line| text_of(line).trim_end().to_string())
        .collect();
    assert_eq!(rows[0], "● Ran 1 Stop hook (ctrl+o to expand)");
    assert_eq!(
        rows[1],
        format!("  ⎿  {}", text.lines().next().unwrap()),
        "the row is the first line the model reads"
    );
    assert!(
        events[at + 1..]
            .iter()
            .any(|e| matches!(e, StreamEvent::Chunk(_))),
        "the block bought a round: {events:?}"
    );
    assert!(matches!(events.last(), Some(StreamEvent::StreamDone)));
}

#[test]
fn the_demo_s_read_really_renders_as_a_numbered_file_cell() {
    // 上面那条链的终点：脚本化的输出必须扛得住文件单元格的解析，否则单元格
    // 会悄悄退回老式纯文本一瞥，演示就画错了设计。
    let lines = cell_lines("hello there", "Read");
    assert_eq!(text_of(&lines[0]), "● Read(about.py)");
    assert_eq!(
        text_of(&lines[1]),
        "  ⎿  Read 16 lines",
        "the synthesized file-cell summary, not a text peek"
    );
    // 行号是暗的，源码按语法高亮（Catppuccin Mocha，按路径的 `.py` 后缀）
    // ——这两条样式事实把文件单元格跟纯文本一瞥区分开。
    let row = &lines[11]; // 源码第 10 行：`def card() -> str:`
    assert_eq!(row.spans[1].content.trim(), "10", "a dim line number");
    let keyword = row
        .spans
        .iter()
        .find(|s| s.content.as_ref() == "def")
        .expect("the `def` keyword is its own segment");
    assert!(keyword.style.fg.is_some(), "the keyword is coloured");
    assert_ne!(
        keyword.style.fg, row.spans[1].style.fg,
        "the keyword and the dim line number are distinct colours"
    );
    // 预览截到十行，尾巴教 ctrl+o：其余内容留在转录里（冒烟套件翻到的
    // `if __name__` 守卫）。
    assert_eq!(
        lines.len(),
        2 + 10 + 1,
        "header + summary + the ten-row peek + the more-lines tail"
    );
    assert!(
        text_of(lines.last().expect("the tail")).contains("+6 lines (ctrl+o to expand)"),
        "{:?}",
        text_of(lines.last().unwrap())
    );
}

#[test]
fn the_file_change_demo_renders_a_capped_write_and_a_tinted_diff() {
    // 可选演示才是*高*文件正文的住处：一个截到预览、带 `… +N lines
    // (ctrl+o to expand)` 尾巴的 `Write`，以及一个 `+`/`-` 行带 diff 底色的
    // `Edit`。
    let write = cell_lines("show me a diff", "Write");
    assert_eq!(text_of(&write[0]), "● Write(fizzbuzz.py)");
    assert!(
        text_of(&write[1]).starts_with("  ⎿  Wrote ")
            && text_of(&write[1]).ends_with(" lines to fizzbuzz.py"),
        "the executor's written head: {:?}",
        text_of(&write[1])
    );
    assert!(
        text_of(write.last().expect("a capped cell has a tail"))
            .contains("lines (ctrl+o to expand)"),
        "the capped body's tail teaches ctrl+o: {:?}",
        text_of(write.last().unwrap())
    );

    let edit = cell_lines("show me a diff", "Edit");
    assert_eq!(text_of(&edit[0]), "● Edit(fizzbuzz.py)");
    assert_eq!(text_of(&edit[1]), "  ⎿  Updated fizzbuzz.py (+3 -1)");
    let added = edit
        .iter()
        .find(|l| text_of(l).contains("print(\"FizzBuzz\")"))
        .expect("the added row");
    let removed = edit
        .iter()
        .find(|l| text_of(l).contains("if i % 3 == 0:") && text_of(l).contains('-'))
        .expect("the removed row");
    let bg = |line: &ratatui::text::Line<'_>| line.spans.iter().find_map(|s| s.style.bg);
    assert!(bg(added).is_some(), "the added row carries the green tint");
    assert!(
        bg(removed).is_some(),
        "the removed row carries the red tint"
    );
    assert_ne!(bg(added), bg(removed), "the two tints differ");
}

#[test]
fn every_bash_cell_carries_the_executor_s_exit_code_frame() {
    // 真 `bash` 结果是 `Exit code: N\n{output}` 的外框——外框是模型读的，
    // 单元格不管码值都把它去掉，圆点说明成败。自己发明脚注（"exit status
    // 68"）的脚本命令会把脚注印进单元格，还给离线 Ctrl+D 一份真执行器从不
    // 发的结果。
    for prompt in ["hello there", "run three pings in parallel"] {
        for (name, args, output) in settled_calls(&turn_events(prompt, 0)) {
            if name != "Bash" {
                continue;
            }
            let code = output
                .strip_prefix("Exit code: ")
                .and_then(|rest| rest.split('\n').next())
                .unwrap_or_else(|| panic!("Bash({args}) is unframed: {output}"));
            assert!(
                code.parse::<u8>().is_ok(),
                "Bash({args}) has no numeric exit code: {output}"
            );
        }
    }
}

#[test]
fn the_scripted_file_calls_carry_their_arguments_and_resolve_with_the_ack() {
    // 单元格之外的演示/线上一致性：脚本化的 `Write`/`Edit` 带着真调用会有
    // 的逐字参数（离线 Ctrl+D 因此回放出同样的形状），并以真执行器发的
    // 两段式 `ToolAnswered` 定案——编号正文留在单元格，一行给模型。
    let events = turn_events("show me a diff", 0);
    let mut seen = Vec::new();
    let mut open: Option<(String, String)> = None;
    for event in &events {
        match event {
            StreamEvent::ToolStart {
                name, arguments, ..
            } => {
                let arguments = arguments
                    .clone()
                    .unwrap_or_else(|| panic!("a scripted {name} call carries its arguments"));
                open = Some((name.clone(), arguments));
            }
            StreamEvent::ToolAnswered {
                display, result, ..
            } => {
                let (name, arguments) = open.take().expect("a resolution closes a start");
                seen.push((name, arguments, display.clone(), result.clone()));
            }
            StreamEvent::ToolEnd { .. } => {
                open = None;
            }
            _ => {}
        }
    }
    let names: Vec<&str> = seen.iter().map(|(n, ..)| n.as_str()).collect();
    assert_eq!(
        names,
        ["Write", "Edit"],
        "only the file tools split: {seen:?}"
    );
    for (name, arguments, display, result) in &seen {
        let parsed: serde_json::Value =
            serde_json::from_str(arguments).unwrap_or_else(|e| panic!("{name} args: {e}"));
        assert!(
            parsed
                .get("path")
                .and_then(serde_json::Value::as_str)
                .is_some(),
            "{name} carries its path: {arguments}"
        );
        let payload = if name == "Write" {
            "content"
        } else {
            "old_string"
        };
        assert!(
            parsed.get(payload).is_some(),
            "{name} carries its {payload} — the whole point: {arguments}"
        );
        assert!(
            display.lines().count() > 1,
            "the cell keeps the numbered body: {display:?}"
        );
        assert_eq!(
            result.lines().count(),
            1,
            "the model reads one line: {result:?}"
        );
        assert!(
            result.ends_with(crate::llm::tools::FILE_STATE_NOTE),
            "…closing on the in-context claim: {result:?}"
        );
    }
}

#[test]
fn the_file_demo_says_which_mode_would_have_asked() {
    // 演示的调用是脚本化的，所以回复要说清真调用什么时候会先问：手动模式，
    // 不是默认。会话从 auto 开始，那里的文件变更不问就跑，而这条回复以前
    // 承诺的提示，用户的会话根本不会出现。
    let text = chunk_text(&turn_events("show me a diff", 0));
    assert!(text.contains("default **auto** mode"), "{text}");
    assert!(text.contains("**manual** mode"), "{text}");
}

#[test]
fn a_diff_prompt_scripts_the_write_then_edit_demo() {
    // 文件变更设计否则没有离线演示：`Write` 把整个新文件编号列出，`Edit`
    // 只给改动的 hunk，带单元格染绿染红的 `+`/`-`。脚本化的输出由执行器
    // 自己的渲染器生成，所以单元格就是线上那些。
    let events = turn_events("show me a diff", 0);
    let tools = settled_calls(&events);
    let names: Vec<&str> = tools.iter().map(|(n, ..)| n.as_str()).collect();
    assert_eq!(
        names,
        ["Write", "Edit", "Bash"],
        "the demo writes a file, edits it, then runs it"
    );
    let (_, path, created) = &tools[0];
    assert!(
        created.starts_with("Wrote ")
            && created
                .lines()
                .next()
                .is_some_and(|head| head.ends_with(&format!(" lines to {path}"))),
        "the Write reports the executor's written head: {created}"
    );
    assert!(
        created
            .lines()
            .skip(1)
            .all(|l| l.trim_start().starts_with(|c: char| c.is_ascii_digit())),
        "the created body is numbered content: {created}"
    );
    let (_, _, updated) = &tools[1];
    assert!(
        updated.starts_with(&format!("Updated {path} (+")),
        "the Edit reports the executor's updated head: {updated}"
    );
    let body: Vec<&str> = updated.lines().skip(1).collect();
    assert!(
        body.iter().any(|l| l
            .trim_start()
            .trim_start_matches(char::is_numeric)
            .starts_with(" +")),
        "the diff body carries an added row: {updated}"
    );
    assert!(
        body.iter().any(|l| l
            .trim_start()
            .trim_start_matches(char::is_numeric)
            .starts_with(" -")),
        "the diff body carries a removed row: {updated}"
    );
}

#[test]
fn turn_events_includes_one_paired_thinking_phase_before_the_tools() {
    let events = turn_events("hi", 0);
    let starts = events
        .iter()
        .filter(|e| matches!(e, StreamEvent::ThinkingStart))
        .count();
    let ends = events
        .iter()
        .filter(|e| matches!(e, StreamEvent::ThinkingEnd))
        .count();
    assert_eq!(starts, 1, "the turn thinks exactly once");
    assert_eq!(ends, 1, "every ThinkingStart has a matching ThinkingEnd");

    let start = events
        .iter()
        .position(|e| matches!(e, StreamEvent::ThinkingStart))
        .unwrap();
    let end = events
        .iter()
        .position(|e| matches!(e, StreamEvent::ThinkingEnd))
        .unwrap();
    let first_tool = events
        .iter()
        .position(|e| matches!(e, StreamEvent::ToolStart { .. }))
        .unwrap();
    assert!(start < end, "thinking starts before it ends");
    assert!(
        end < first_tool,
        "thinking resolves before the first tool, so tool start/end stay adjacent"
    );
}

#[test]
fn turn_events_streams_thinking_chunks_inside_the_thinking_phase() {
    // 推理文本以 ThinkingChunk 事件严格走在 Start/End 之间——对渲染器不透明
    // （从不显示），但会计进活的 token 统计，跟真 API 的 reasoning delta
    // 一样。
    let events = turn_events("hi", 0);
    let start = events
        .iter()
        .position(|e| matches!(e, StreamEvent::ThinkingStart))
        .unwrap();
    let end = events
        .iter()
        .position(|e| matches!(e, StreamEvent::ThinkingEnd))
        .unwrap();
    let chunk_positions: Vec<usize> = events
        .iter()
        .enumerate()
        .filter(|(_, e)| matches!(e, StreamEvent::ThinkingChunk(_)))
        .map(|(i, _)| i)
        .collect();
    assert!(
        !chunk_positions.is_empty(),
        "the dummy streams reasoning text while it thinks"
    );
    assert!(
        chunk_positions.iter().all(|&i| start < i && i < end),
        "every ThinkingChunk sits inside the Start/End pair"
    );
}

#[test]
fn turn_events_resolve_each_tool_before_the_next_starts() {
    // 工具不嵌套：`ToolStart` 之后、定案的 `ToolEnd` 之前，只允许出现它自己
    // 的实时 `ToolOutput`，绝不会有第二个 `ToolStart`——循环因此同一时刻
    // 只跟一个运行中的工具。
    let events = turn_events("anything", 0);
    let mut running = false;
    for event in &events {
        match event {
            StreamEvent::ToolStart { .. } => {
                assert!(!running, "a tool starts only after the previous one ended");
                running = true;
            }
            StreamEvent::ToolEnd { .. } | StreamEvent::ToolAnswered { .. } => {
                assert!(running, "a resolution closes a running tool");
                running = false;
            }
            StreamEvent::ToolOutput { .. } => {
                assert!(running, "live output only streams while a tool runs");
            }
            _ => {}
        }
    }
    assert!(!running, "every tool that started also ended");
}

#[test]
fn turn_events_streams_each_bash_output_before_its_end() {
    // 每次 `Bash` 调用在 Start 与 End 之间把输出以 `ToolOutput` 碎片推出去。
    // 推的是命令*打印*的东西——执行器只在定案时才加上 `Exit code: N` 外框，
    // 所以实时尾巴只显示命令输出。`ToolEnd` 再带上加了外框的正文（权威的
    // 完整单元格）。
    let events = turn_events("run three pings in parallel", 0);
    let mut streamed = String::new();
    let mut resolved = 0;
    for event in &events {
        match event {
            StreamEvent::ToolOutput { chunk, .. } => streamed.push_str(chunk),
            StreamEvent::ToolEnd { output, .. } => {
                let (frame, body) = output
                    .split_once('\n')
                    .expect("a framed command result has a body");
                assert!(frame.starts_with("Exit code: "), "unframed: {output}");
                assert_eq!(streamed, body, "the tail reconstructs the final cell");
                streamed.clear();
                resolved += 1;
            }
            _ => {}
        }
    }
    assert_eq!(resolved, 3, "all three Bash cells streamed then resolved");
}

#[test]
fn turn_events_generates_each_tool_call_before_it_starts() {
    // 每个 `ToolStart` 之前都有 `ToolCallDelta` 碎片（模型在“生成”调用），
    // 且绝不夹在 Start 与它的 End 之间——统计在生成期间增长，工具仍一次
    // 只定案一个。
    let events = turn_events("anything", 0);
    let deltas = events
        .iter()
        .filter(|e| matches!(e, StreamEvent::ToolCallDelta(_)))
        .count();
    assert!(
        deltas >= 1,
        "the dummy streams tool-call generation fragments"
    );
    let mut running = false;
    for event in &events {
        match event {
            StreamEvent::ToolStart { .. } => running = true,
            StreamEvent::ToolEnd { .. } => running = false,
            StreamEvent::ToolCallDelta(_) => assert!(
                !running,
                "a generation fragment never streams while a tool is running"
            ),
            _ => {}
        }
    }
}

#[test]
fn the_demo_shows_both_a_success_and_a_failure() {
    // 演示得把两种单元格颜色都演到，但它们属于不同的回合。默认回合是一件
    // *办得成*的差事——读/改/跑中间硬塞一个失败的调用只会搅乱它讲的故事
    // ——所以红色住在并行批次里，第三条 ping 解析不了主机。
    let outcomes = |prompt: &str| -> (usize, usize) {
        let events = turn_events(prompt, 0);
        (
            events
                .iter()
                .filter(|e| matches!(e, StreamEvent::ToolEnd { ok: true, .. }))
                .count(),
            events
                .iter()
                .filter(|e| matches!(e, StreamEvent::ToolEnd { ok: false, .. }))
                .count(),
        )
    };
    let (oks, fails) = outcomes("x");
    assert!(oks >= 1, "the default turn's steps succeed (green)");
    assert_eq!(fails, 0, "and none of them fails: the errand works");
    let (oks, fails) = outcomes("run three pings in parallel");
    assert!(oks >= 1, "the parallel batch has a green cell");
    assert!(fails >= 1, "and a red one");
}

#[test]
fn turn_events_ends_with_stream_done() {
    assert_eq!(turn_events("x", 0).last(), Some(&StreamEvent::StreamDone));
}

#[test]
fn turn_events_without_images_streams_just_the_reply() {
    // image_count 为 0 是老行为：碎片拼起来就是回复。
    let prompt = "hello";
    assert_eq!(chunk_text(&turn_events(prompt, 0)), dummy_response(prompt));
}

#[test]
fn turn_events_acknowledges_attached_images_up_front() {
    // dummy 没有视觉，于是改为确认附件——开头一块，证明打字的图片通道真的
    // 到了后端。
    let prompt = "what is this";
    assert_eq!(
        chunk_text(&turn_events(prompt, 2)),
        format!("Looking at your 2 images. {}", dummy_response(prompt))
    );
}

#[test]
fn image_acknowledgement_is_singular_for_one_image() {
    assert!(chunk_text(&turn_events("x", 1)).starts_with("Looking at your 1 image. "));
}

#[test]
fn an_agents_prompt_scripts_the_two_agent_demo() {
    let events = turn_events("call agents for weather", 0);
    let batch = events.iter().find_map(|e| match e {
        StreamEvent::AgentBatch { background, agents } => Some((background, agents)),
        _ => None,
    });
    let (background, agents) = batch.expect("the demo announces a group");
    assert!(!background, "foreground by default");
    assert_eq!(agents.len(), 2);
    assert!(agents[0].description.contains("Warsaw"));
    assert!(agents[0].id.starts_with('a'));
    let done = events.iter().find_map(|e| match e {
        StreamEvent::AgentGroupDone { agents, .. } => Some(agents),
        _ => None,
    });
    let done = done.expect("the demo resolves the group");
    assert_eq!(done.len(), 2);
    assert!(done.iter().all(|d| d.ok));
    assert_eq!(events.last(), Some(&StreamEvent::StreamDone));
    // 带 "background" 的 prompt 以后台模式启动，给的是启动文本。
    let events = turn_events("call background agents", 0);
    assert!(events.iter().any(|e| matches!(
        e,
        StreamEvent::AgentBatch {
            background: true,
            ..
        }
    )));
    // `/init` 的固定 prompt 写着 AGENTS.md——永远不演这出。
    let events = turn_events("Generate a file named AGENTS.md", 0);
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, StreamEvent::AgentBatch { .. }))
    );
}

#[test]
fn a_markdown_prompt_streams_a_long_structured_document_token_by_token() {
    // 慢速推流压力演示：提到 "markdown" 的 prompt 演纯文本回合——没有思考
    // 阶段、没有工具调用，整份文档是**一条**消息，增量渲染器因此从第一个
    // 字符到最后一个都带着每种块——碎片是 token 大小而不是词，边界落在
    // 标记内部、跨过换行，跟真模型的 token 一样。渲染器认识的每种 markdown
    // 元素都在里面，而且跟每个面向用户的演示一样以交接收尾。
    let events = turn_events("stream some markdown to me", 0);
    let text = chunk_text(&events);
    assert_eq!(text, MARKDOWN_TOUR, "the chunks reconstruct the document");
    assert!(
        events
            .iter()
            .all(|e| matches!(e, StreamEvent::Chunk(_) | StreamEvent::StreamDone)),
        "a markdown turn is text-only: {events:?}"
    );
    assert!(matches!(events.last(), Some(StreamEvent::StreamDone)));
    let pieces = events.len() - 1;
    assert!(
        pieces > chunks(MARKDOWN_TOUR).len(),
        "the document streams in token-sized pieces, finer than words ({pieces} pieces)"
    );
    for needle in [
        "# ",
        "\n## ",
        "\n### ",
        "**",
        "*italic*",
        "~~",
        "`inline code`",
        "](https://",
        "\n- ",
        "\n  - ",
        // 一份重复 `8.` 的有序列表：codex 的重编号画出 8、9、10，所以它
        // 也带着两位数序号。
        "\n8. ",
        "- [x] ",
        "- [ ] ",
        "\n> ",
        "```python\n",
        "```rust\n",
        "\n| ",
        "|---",
        "\n---\n",
        "✅",
        "https://",
    ] {
        assert!(
            MARKDOWN_TOUR.contains(needle),
            "the tour is missing the {needle:?} element"
        );
    }
    // 围栏**内部**的空行（是内容，绝不是段落分隔）与一条在八十列处折行的
    // 代码行（被扣住的多行）：条带必须整块接住的两种形状。
    assert!(
        MARKDOWN_TOUR.contains("\n\n    return"),
        "a blank line inside a fence"
    );
    assert!(
        MARKDOWN_TOUR.lines().any(|l| l.chars().count() > 80),
        "a code line that wraps at eighty columns"
    );
}

#[test]
fn the_markdown_tour_acknowledges_images_and_hands_off() {
    // 两张图片让回复以确认开头，排在文档前面（每个演示都守的图片通道
    // 规矩）。
    let text = chunk_text(&turn_events("stream some markdown to me", 2));
    assert!(text.starts_with("Looking at your 2 images. "));
    assert!(text.ends_with(MARKDOWN_TOUR));
}

#[test]
fn every_content_line_of_the_markdown_tour_is_distinct() {
    // 冒烟套件靠给定案转录的每一行各数一次，证明没有东西推了两遍：这只在
    // 没有两行源码渲染相同时成立，所以文档里每条非空行都不同——表格分隔
    // 行与围栏标记除外，它们是结构。
    let mut seen = std::collections::HashSet::new();
    for line in MARKDOWN_TOUR.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("```") || trimmed.starts_with("|-") {
            continue;
        }
        assert!(
            seen.insert(trimmed),
            "a repeated line in the tour: {trimmed:?}"
        );
    }
}

#[test]
fn the_file_change_demo_streams_its_write_like_a_live_model() {
    // 离线演示必须把文件流进单元格的样子演出来，所以它的 `write` 按真模型
    // 的生成方式生成：调用在自己的槽位下点名，然后是 token 大小的真 JSON
    // 参数碎片——解出来正是这次调用随后写下的那个文件。
    let events = turn_events("show me a diff", 0);
    let mut drafts = zeroth_model::drafts::ToolDrafts::default();
    let mut pieces = 0usize;
    for event in &events {
        if matches!(event, StreamEvent::ToolBatch(_)) {
            break;
        }
        if let StreamEvent::ToolCallDelta(piece) = event {
            pieces += 1;
            drafts.push(piece);
        }
    }
    let write = drafts.previews().next().expect("the write previews");
    assert_eq!(write.path(), Some("fizzbuzz.py"));
    let written = events
        .iter()
        .find_map(|event| match event {
            StreamEvent::ToolStart {
                name, arguments, ..
            } if name == "Write" => arguments.clone(),
            _ => None,
        })
        .expect("the write runs");
    let content: serde_json::Value = serde_json::from_str(&written).expect("JSON arguments");
    assert_eq!(
        write.content(),
        content["content"].as_str().expect("content")
    );
    assert!(write.finished(), "the content closed before the batch");
    assert!(
        pieces > 40,
        "the content streams in many small pieces, not one ({pieces})"
    );
}
