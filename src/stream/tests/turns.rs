//! 纯脚本回合的契约：`turn_events` 产出的完整事件序列。
//!
//! 这些用例只走纯路径（不带闸门、提问通道或子代理注册表），因此每个
//! prompt 都确定地落到某个脚本回合；判定的细节归 `scenario` 的测试，
//! 这里关心的是回合本身长什么样。

use super::*;
use zeroth_model::tools::PathDisplay;

/// 不带图片的默认 `turn_events`，省去每个用例都写一个 `0`。
fn turn(prompt: &str) -> Vec<StreamEvent> {
    turn_events(prompt, 0)
}

/// 一轮里所有 `Chunk` 拼成的用户可见正文。
fn reply(prompt: &str) -> String {
    chunk_text(&turn(prompt))
}

/// 一轮里第一个 `ToolBatch` 宣告的调用表。
fn announced_batch(trace: &[StreamEvent]) -> &[ToolCallSummary] {
    trace
        .iter()
        .find_map(|ev| match ev {
            StreamEvent::ToolBatch(calls) => Some(calls.as_slice()),
            _ => None,
        })
        .expect("this turn announces a tool batch")
}

/// 第一个满足 `want` 的事件下标。
fn first_at(trace: &[StreamEvent], want: impl Fn(&StreamEvent) -> bool) -> Option<usize> {
    trace.iter().position(want)
}

/// 满足 `want` 的事件个数。
fn count_where(trace: &[StreamEvent], want: impl Fn(&StreamEvent) -> bool) -> usize {
    trace.iter().filter(|ev| want(ev)).count()
}

/// 从一批事件里捞出所有正在生成的调用碎片。
fn collect_deltas(trace: &[StreamEvent]) -> Vec<&zeroth_model::events::ToolCallFragment> {
    trace
        .iter()
        .filter_map(|ev| match ev {
            StreamEvent::ToolCallDelta(piece) => Some(piece),
            _ => None,
        })
        .collect()
}

#[test]
fn a_table_prompt_streams_a_pure_table_turn() {
    // 提到 "table" 的 prompt 演一场纯文本表格回合：只有 `Chunk` 和收尾，
    // 用来演示增量表格渲染。页面上下两条文案是产品输出，逐字比对。
    let trace = turn("show me a table");
    let text = chunk_text(&trace);
    assert!(text.contains("| ID | Name |"), "the table header: {text}");
    let tail = text
        .split_once("| 10 | Regex |")
        .expect("the demo table has ten rows")
        .1;
    assert!(
        tail.contains("properly in Markdown.") && tail.contains("/model"),
        "the closing notes follow the last row: {tail}"
    );
    assert_eq!(text, dummy_response("show me a table"));
    assert!(
        count_where(&trace, |ev| matches!(
            ev,
            StreamEvent::ToolBatch(_)
                | StreamEvent::ToolStart { .. }
                | StreamEvent::ThinkingStart
                | StreamEvent::StreamDone
        )) == 1,
        "a table turn carries no thinking or tools at all"
    );
    assert_eq!(trace.last(), Some(&StreamEvent::StreamDone));
}

#[test]
fn turn_events_ends_with_stream_done() {
    for prompt in [
        "x",
        "hello there",
        "show me a table",
        "call agents for weather",
    ] {
        assert_eq!(
            turn(prompt).last(),
            Some(&StreamEvent::StreamDone),
            "the turn for {prompt:?} hands off at the end"
        );
    }
}

#[test]
fn turn_events_chunks_still_reconstruct_the_reply() {
    // 工具事件夹在中间，但只取 `Chunk` 拼起来，必须恰好等于那段罐头回复。
    let prompt = "tell me something";
    assert_eq!(chunk_text(&turn_events(prompt, 0)), dummy_response(prompt));
}

#[test]
fn turn_events_without_images_streams_just_the_reply() {
    // 没有附件时保持老行为：碎片拼起来就是那段罐头回复。
    let prompt = "hello";
    assert_eq!(reply(prompt), dummy_response(prompt));
}

#[test]
fn turn_events_acknowledges_attached_images_up_front() {
    // 离线后端没有视觉，只能用一句话确认附件；这句放在回复最前面，
    // 证明打字的图片通道确实走到了后端。
    let prompt = "what is this";
    let plain = reply(prompt);
    assert_eq!(
        plain,
        dummy_response(prompt),
        "the plain reply is untouched"
    );
    let with_images = format!("Looking at your 2 images. {plain}");
    assert_eq!(chunk_text(&turn_events(prompt, 2)), with_images);
}

#[test]
fn image_acknowledgement_is_singular_for_one_image() {
    let text = chunk_text(&turn_events("x", 1));
    assert!(
        text.starts_with("Looking at your 1 image. "),
        "one attachment is acknowledged in the singular: {text}"
    );
    assert!(
        !text.starts_with("Looking at your 1 images."),
        "no plural after a single image: {text}"
    );
}

#[test]
fn a_compact_prompt_plays_a_text_only_summary_turn() {
    // `/compact` 的固定 prompt 走摘要回合：纯文本，没有思考也没有工具。
    let trace = turn(crate::context::SUMMARIZATION_PROMPT);
    let text = chunk_text(&trace);
    assert!(!text.is_empty(), "the summary has a body");
    assert!(
        trace
            .iter()
            .all(|ev| matches!(ev, StreamEvent::Chunk(_) | StreamEvent::StreamDone)),
        "a compact turn is text only: {trace:?}"
    );
    assert_eq!(trace.last(), Some(&StreamEvent::StreamDone));
}

#[test]
fn turn_events_interleaves_at_least_one_tool_call() {
    // 任何普通回合都至少跑一个工具，而且每一次 `ToolStart` 都会有恰好
    // 一个定案事件与之配对。
    let trace = turn("hello there");
    let starts = count_where(&trace, |ev| matches!(ev, StreamEvent::ToolStart { .. }));
    let resolutions = count_where(&trace, |ev| {
        matches!(
            ev,
            StreamEvent::ToolEnd { .. } | StreamEvent::ToolAnswered { .. }
        )
    });
    assert!(starts >= 1, "the default turn runs at least one tool");
    assert_eq!(
        resolutions, starts,
        "every tool start is resolved exactly once"
    );
}

#[test]
fn turn_events_announces_a_parallel_batch_before_its_tools() {
    // 默认回合的并行 `Bash` 批次会先发一个 `ToolBatch`（至少两个调用），
    // 再逐个 `ToolStart`。界面前置显示 `⎿ Waiting…`，靠的正是这个顺序；
    // 宣告表里的 `(name, args)` 也应当和随后启动的调用逐项一致。
    let trace = turn("hi");
    let batch_at = first_at(&trace, |ev| matches!(ev, StreamEvent::ToolBatch(_)))
        .expect("the dummy announces a batch");
    let calls = announced_batch(&trace);
    assert!(
        calls.len() >= 2,
        "the batch holds several parallel calls: {calls:?}"
    );
    let first_start =
        first_at(&trace, |ev| matches!(ev, StreamEvent::ToolStart { .. })).expect("tools run");
    assert!(
        first_start > batch_at,
        "the announcement precedes the first call"
    );
    let later: Vec<ToolCallSummary> = trace[batch_at + 1..]
        .iter()
        .filter_map(|ev| match ev {
            StreamEvent::ToolStart { name, args, .. } => Some(ToolCallSummary {
                args: args.clone(),
                name: name.clone(),
                call_id: None,
            }),
            _ => None,
        })
        .take(calls.len())
        .collect();
    assert_eq!(
        later, calls,
        "each announced call reappears as its own ToolStart"
    );
}

#[test]
fn a_parallel_prompt_triggers_the_vivid_three_call_bash_batch() {
    // "parallel" 选那出醒目的演示：三条 `Bash(ping …)` 一起宣告、按序运行。
    let trace = turn("run three pings in parallel");
    let calls = announced_batch(&trace);
    assert_eq!(calls.len(), 3, "three parallel calls: {calls:?}");
    assert!(
        calls.iter().all(|c| c.name == "Bash"),
        "all three are Bash calls: {calls:?}"
    );
    assert!(
        calls.iter().all(|c| c.args.contains("ping")),
        "each ping argument is there: {calls:?}"
    );
    let ends = count_where(&trace, |ev| matches!(ev, StreamEvent::ToolEnd { .. }));
    assert_eq!(ends, 3, "all three calls resolve");
}

#[test]
fn the_default_turn_is_one_errand_in_three_steps() {
    // 默认回合讲的是一件完整的差事：读脚本、改脚本、再跑它。三次调用落在
    // 同一个文件上，最后一次的输出就是中间那次改动的证据——这比并排放
    // 三个互不相干的控件更能教人看懂界面。
    let trace = turn("hello there");
    let calls = announced_batch(&trace);
    let names: Vec<&str> = calls.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(
        names,
        ["Read", "Edit", "Bash"],
        "the errand reads, edits, then runs: {calls:?}"
    );
    let target = &calls[0].args;
    assert_eq!(
        &calls[1].args, target,
        "the edit touches the file that was just read"
    );
    assert!(
        calls[2].args.contains(target.as_str()),
        "the command runs the same file: {calls:?}"
    );
}

/// 一轮里所有已定案调用的 `(name, args, output)`。`output` 是**展示**
/// 文本：普通 `ToolEnd` 取 `output`，两段式 `ToolAnswered` 取 `display`。
fn settled_calls(trace: &[StreamEvent]) -> Vec<(String, String, String)> {
    let mut pending: Option<(String, String)> = None;
    let mut settled = Vec::new();
    for ev in trace {
        let (name, args, shown) = match ev {
            StreamEvent::ToolStart { name, args, .. } => {
                pending = Some((name.clone(), args.clone()));
                continue;
            }
            StreamEvent::ToolEnd { output, .. } => {
                let (name, args) = pending.take().expect("a ToolEnd closes a ToolStart");
                (name, args, output.clone())
            }
            StreamEvent::ToolAnswered { display, .. } => {
                let (name, args) = pending.take().expect("a ToolAnswered closes a ToolStart");
                (name, args, display.clone())
            }
            _ => continue,
        };
        settled.push((name, args, shown));
    }
    settled
}

/// 一轮里名为 `wanted` 的那次调用，返回 `(args, output)`。
fn one_call(trace: &[StreamEvent], wanted: &str) -> (String, String) {
    match settled_calls(trace)
        .into_iter()
        .find(|(name, _, _)| name == wanted)
    {
        Some((_, args, output)) => (args, output),
        None => panic!("the turn ran no {wanted} call"),
    }
}

#[test]
fn the_read_cell_carries_the_executor_s_numbered_output() {
    // 演示的价值在于跟真代理长得一样：脚本化的 `read` 以真执行器的输出
    // 定案，也就是 `format_read` 的 `{n:>W} {text}` 行号栏。界面的文件
    // 单元格靠它解析出编号与高亮；换成一段散文，就只能退化成纯文本一瞥。
    let (path, body) = one_call(&turn("hello there"), "Read");
    assert!(
        path.ends_with(".py"),
        "the demo reads the script it later edits and runs: {path}"
    );
    let gutter_width = body.lines().count().to_string().len().max(1);
    for (index, row) in body.lines().enumerate() {
        let (number, rest) = row.split_at(gutter_width);
        assert_eq!(
            number.trim_start().parse::<usize>().ok(),
            Some(index + 1),
            "row {} does not match format_read's numbering: {row:?}",
            index + 1
        );
        assert_eq!(
            rest.chars().next(),
            Some(' '),
            "exactly one space follows the number: {row:?}"
        );
    }
    // 文件单元格的内联预览只到十行，演示脚本故意多写几行，因此提交后的
    // 单元格一定带 `… +N lines (ctrl+o to expand)` 尾巴——顺带教了 ctrl+o，
    // 也给 `smoke.sh` 留了可翻的折叠内容。
    assert!(
        body.lines().count() > 10,
        "the read must exceed the ten-line preview"
    );
}

/// 按 80 列渲染 `prompt` 回合里 `wanted` 调用会生成的单元格。
fn cell_lines(prompt: &str, wanted: &str) -> Vec<ratatui::text::Line<'static>> {
    let (args, output) = one_call(&turn(prompt), wanted);
    let call = zeroth_model::tools::ToolCall {
        output,
        args,
        name: wanted.to_string(),
        status: zeroth_model::tools::ToolStatus::Ok,
        call_id: None,
        shell: false,
        timestamp: String::new(),
        truncated: false,
        arguments: None,
        context_output: None,
        approval_note: None,
        batch: None,
        position: None,
        run: crate::stream::ToolRun::default(),
    };
    crate::ui::tool_lines(&call, 80, &PathDisplay::VERBATIM)
}

/// 去掉样式，只留一行渲染文字。
fn text_of(line: &ratatui::text::Line<'_>) -> String {
    line.spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect()
}

/// 把单元格逐行渲染成纯文本，尾部空白先去掉。
fn rows_of<'a>(lines: impl IntoIterator<Item = &'a ratatui::text::Line<'a>>) -> Vec<String> {
    lines
        .into_iter()
        .map(|line| text_of(line).trim_end().to_string())
        .collect()
}

#[test]
fn the_hooks_demo_s_refusal_names_the_event_the_hook_and_its_file() {
    // 离线拒绝要跟线上那条一样：红色单元格说清哪个事件的钩子拒的、钩子
    // 脚本在哪、配置在哪——三行全内联，不折进提示后面；"别重试"只说给
    // 模型看。
    let trace = turn("show me the hooks demo");
    let (display, result) = trace
        .iter()
        .find_map(|ev| match ev {
            StreamEvent::ToolRejected {
                display, result, ..
            } => Some((display.clone(), result.clone())),
            _ => None,
        })
        .expect("the demo refuses exactly one call");
    assert!(
        result.ends_with("\nDo not retry the same call; address the reason or ask the user."),
        "the model is told not to retry: {result}"
    );
    let call = zeroth_model::tools::ToolCall {
        args: "rm -rf build/".to_string(),
        name: "Bash".to_string(),
        output: display,
        context_output: Some(result),
        status: zeroth_model::tools::ToolStatus::Failed,
        timestamp: String::new(),
        call_id: None,
        shell: false,
        truncated: false,
        arguments: None,
        approval_note: None,
        batch: None,
        position: None,
        run: crate::stream::ToolRun::default(),
    };
    let rows = rows_of(crate::ui::tool_lines(&call, 80, &PathDisplay::VERBATIM).iter());
    assert_eq!(
        rows,
        [
            "✗ Bash(rm -rf build/)",
            "  ⎿  Blocked by PreToolUse hook: no destructive deletes outside ./tmp",
            "     Hook: ~/.zeroth/hooks/no-deletes.sh",
            "     Config: ~/.zeroth/hooks.json",
        ]
    );
    // 真正跑起来的那次调用带着 PostToolUse 钩子的备注，文本跟线上运行器
    // 生成的一致。
    let post = crate::llm::hooks::context_added_note("PostToolUse");
    assert_eq!(post, "Context added by PostToolUse hook");
    assert!(
        trace.iter().any(|ev| matches!(
            ev,
            StreamEvent::ToolNote { note, .. } if *note == post
        )),
        "the live call carries the PostToolUse note: {trace:?}"
    );
}

#[test]
fn the_hooks_demo_s_stop_hook_keeps_it_going_under_the_live_cell() {
    // 收尾的 Stop 钩子跟线上一样会拦一下：反馈文本、报告单元格都来自线上
    // 构建器与渲染器；它换来的续跑回合紧随其后，最后以交接收尾。
    let trace = turn("show me the hooks demo");
    let at = first_at(&trace, |ev| matches!(ev, StreamEvent::HookNote { .. }))
        .expect("the Stop hook speaks");
    let StreamEvent::HookNote {
        label,
        text,
        report,
    } = &trace[at]
    else {
        unreachable!("matched HookNote above");
    };
    assert_eq!(label, "Stop hook");
    assert!(
        text.starts_with("Stop hook feedback: "),
        "the feedback is labelled: {text}"
    );
    assert!(
        text.ends_with("\nHook: ~/.zeroth/hooks/stop.sh\nConfig: ~/.zeroth/hooks.json"),
        "the feedback names the hook and its config: {text}"
    );
    let report = report.as_ref().expect("the report block is shown");
    let rows = rows_of(crate::ui::hook_report_lines(report, 100).iter());
    assert_eq!(rows[0], "● Ran 1 Stop hook (ctrl+o to expand)");
    assert_eq!(
        rows[1],
        format!("  ⎿  {}", text.lines().next().unwrap()),
        "the row summarizes the first line the model reads"
    );
    assert!(
        trace[at + 1..]
            .iter()
            .any(|ev| matches!(ev, StreamEvent::Chunk(_))),
        "the hook bought another round: {trace:?}"
    );
    assert_eq!(trace.last(), Some(&StreamEvent::StreamDone));
}

#[test]
fn the_demo_s_read_really_renders_as_a_numbered_file_cell() {
    // 上面那条链的终点：脚本输出必须经得起文件单元格的解析，否则它会
    // 悄悄退回纯文本一瞥，演示就画错了。
    let lines = cell_lines("hello there", "Read");
    assert_eq!(text_of(&lines[0]), "● Read(about.py)");
    assert_eq!(
        text_of(&lines[1]),
        "  ⎿  Read 16 lines",
        "the summary comes from the file cell, not a text peek"
    );
    // 行号是暗的，源码按路径后缀做语法高亮；这两点把文件单元格和纯文本
    // 一瞥区分开。
    let source_row = &lines[11]; // 源码第 10 行：`def card() -> str:`
    assert_eq!(
        source_row.spans[1].content.trim(),
        "10",
        "a dim line number"
    );
    let keyword = source_row
        .spans
        .iter()
        .find(|span| span.content.as_ref() == "def")
        .expect("`def` is its own span");
    assert!(keyword.style.fg.is_some(), "the keyword is coloured");
    assert_ne!(
        keyword.style.fg, source_row.spans[1].style.fg,
        "keyword and line number use different colours"
    );
    // 预览只显示十行，尾巴提示 ctrl+o；其余内容留在转录里。
    assert_eq!(
        lines.len(),
        13,
        "header + summary + ten peek rows + the more-lines tail"
    );
    let tail = text_of(lines.last().expect("the tail row"));
    assert!(
        tail.contains("+6 lines (ctrl+o to expand)"),
        "the tail counts the hidden rows: {tail:?}"
    );
}

#[test]
fn the_file_change_demo_renders_a_capped_write_and_a_tinted_diff() {
    // 可选演示才是渲染大段文件正文的地方：一个截断并带 `… +N lines
    // (ctrl+o to expand)` 尾巴的 `Write`，加上一个 `+`/`-` 行带底色的 `Edit`。
    let write = cell_lines("show me a diff", "Write");
    assert_eq!(text_of(&write[0]), "● Write(fizzbuzz.py)");
    let head = text_of(&write[1]);
    assert!(
        head.starts_with("  ⎿  Wrote ") && head.ends_with(" lines to fizzbuzz.py"),
        "the executor's written head: {head:?}"
    );
    assert!(
        text_of(write.last().expect("a capped cell has a tail"))
            .contains("lines (ctrl+o to expand)"),
        "the capped body teaches ctrl+o: {:?}",
        text_of(write.last().unwrap())
    );

    let edit = cell_lines("show me a diff", "Edit");
    assert_eq!(text_of(&edit[0]), "● Edit(fizzbuzz.py)");
    assert_eq!(text_of(&edit[1]), "  ⎿  Updated fizzbuzz.py (+3 -1)");
    let added = edit
        .iter()
        .find(|line| text_of(line).contains("print(\"FizzBuzz\")"))
        .expect("the added row is rendered");
    let removed = edit
        .iter()
        .find(|line| text_of(line).contains("if i % 3 == 0:") && text_of(line).contains('-'))
        .expect("the removed row is rendered");
    let tint = |line: &ratatui::text::Line<'_>| line.spans.iter().find_map(|span| span.style.bg);
    assert!(tint(added).is_some(), "the added row has the green tint");
    assert!(tint(removed).is_some(), "the removed row has the red tint");
    assert_ne!(tint(added), tint(removed), "the two tints are distinct");
}

#[test]
fn every_bash_cell_carries_the_executor_s_exit_code_frame() {
    // 真 `bash` 结果是 `Exit code: N\n{output}` 的外框：模型读它，单元格
    // 去掉它并改用圆点表示成败。自己编脚注（比如 "exit status 68"）会把
    // 脚注印进单元格，也会让离线 Ctrl+D 看到真执行器从不产生的结果。
    for prompt in ["hello there", "run three pings in parallel"] {
        for (name, args, output) in settled_calls(&turn(prompt)) {
            if name != "Bash" {
                continue;
            }
            let code = output
                .strip_prefix("Exit code: ")
                .and_then(|rest| rest.split('\n').next())
                .unwrap_or_else(|| panic!("Bash({args}) lacks the executor frame: {output}"));
            assert!(
                code.parse::<u8>().is_ok(),
                "Bash({args}) has a non-numeric exit code: {output}"
            );
        }
    }
}

#[test]
fn the_scripted_file_calls_carry_their_arguments_and_resolve_with_the_ack() {
    // 单元格之外还要跟线上一致：脚本化的 `Write`/`Edit` 带着真调用那样的
    // 逐字参数（离线 Ctrl+D 才能回放出同样形状），并用真执行器的两段式
    // `ToolAnswered` 定案——编号正文留在单元格，一行给模型。
    let trace = turn("show me a diff");
    let mut answers = Vec::new();
    let mut open: Option<(String, String)> = None;
    for ev in &trace {
        match ev {
            StreamEvent::ToolStart {
                name, arguments, ..
            } => {
                let arguments = arguments
                    .clone()
                    .unwrap_or_else(|| panic!("the scripted {name} call carries arguments"));
                open = Some((name.clone(), arguments));
            }
            StreamEvent::ToolAnswered {
                display, result, ..
            } => {
                let (name, arguments) = open.take().expect("a resolution closes a start");
                answers.push((name, arguments, display.clone(), result.clone()));
            }
            StreamEvent::ToolEnd { .. } => open = None,
            _ => {}
        }
    }
    let names: Vec<&str> = answers.iter().map(|(name, ..)| name.as_str()).collect();
    assert_eq!(
        names,
        ["Write", "Edit"],
        "only the two file tools split their result: {answers:?}"
    );
    for (name, arguments, display, result) in &answers {
        let parsed: serde_json::Value =
            serde_json::from_str(arguments).unwrap_or_else(|err| panic!("{name} args: {err}"));
        assert!(
            parsed
                .get("path")
                .and_then(serde_json::Value::as_str)
                .is_some(),
            "{name} carries its path: {arguments}"
        );
        let body_key = if name == "Write" {
            "content"
        } else {
            "old_string"
        };
        assert!(
            parsed.get(body_key).is_some(),
            "{name} carries {body_key}, the whole point: {arguments}"
        );
        assert!(
            display.lines().count() > 1,
            "the cell keeps every numbered row: {display:?}"
        );
        assert_eq!(
            result.lines().count(),
            1,
            "the model reads a single line: {result:?}"
        );
        assert!(
            result.ends_with(crate::llm::tools::FILE_STATE_NOTE),
            "and it closes on the in-context claim: {result:?}"
        );
    }
}

#[test]
fn the_file_demo_says_which_mode_would_have_asked() {
    // 文件调用是脚本化的，所以回复得说清真调用何时会先问：是手动模式，
    // 不是默认。会话从 auto 起步，那里的文件变更不问就跑；旧文案承诺的
    // 提示，用户的会话根本不会出现。
    let text = reply("show me a diff");
    assert!(
        text.contains("default **auto** mode"),
        "the default mode does not ask: {text}"
    );
    assert!(
        text.contains("**manual** mode"),
        "manual mode is the one that asks: {text}"
    );
}

#[test]
fn a_diff_prompt_scripts_the_write_then_edit_demo() {
    // 文件变更设计需要一个离线演示：`Write` 列出整个新文件，`Edit` 只给
    // 改动的 hunk，界面再把 `+`/`-` 行染绿染红。输出由执行器自己的渲染器
    // 生成，所以单元格就是线上那些。
    let tools = settled_calls(&turn("show me a diff"));
    let names: Vec<&str> = tools.iter().map(|(name, ..)| name.as_str()).collect();
    assert_eq!(
        names,
        ["Write", "Edit", "Bash"],
        "the demo writes, edits, then runs: {tools:?}"
    );
    let (_, path, created) = &tools[0];
    assert!(
        created.starts_with("Wrote "),
        "the Write reports the executor's head: {created}"
    );
    let first_line = created.lines().next().unwrap_or_default();
    assert!(
        first_line.ends_with(&format!(" lines to {path}")),
        "the head names the written path: {first_line}"
    );
    assert!(
        created
            .lines()
            .skip(1)
            .all(|line| line.trim_start().starts_with(|c: char| c.is_ascii_digit())),
        "the created body is numbered content: {created}"
    );
    let (_, _, updated) = &tools[1];
    assert!(
        updated.starts_with(&format!("Updated {path} (+")),
        "the Edit reports the executor's updated head: {updated}"
    );
    let body: Vec<&str> = updated.lines().skip(1).collect();
    let hunk_row = |prefix: &str| {
        body.iter().any(|line| {
            line.trim_start()
                .trim_start_matches(char::is_numeric)
                .starts_with(prefix)
        })
    };
    assert!(hunk_row(" +"), "the diff has an added row: {updated}");
    assert!(hunk_row(" -"), "the diff has a removed row: {updated}");
}

#[test]
fn turn_events_includes_one_paired_thinking_phase_before_the_tools() {
    let trace = turn("hi");
    let starts = count_where(&trace, |ev| matches!(ev, StreamEvent::ThinkingStart));
    let ends = count_where(&trace, |ev| matches!(ev, StreamEvent::ThinkingEnd));
    assert_eq!(starts, 1, "exactly one thinking phase");
    assert_eq!(ends, starts, "thinking starts and ends in pairs");

    let begin = first_at(&trace, |ev| matches!(ev, StreamEvent::ThinkingStart)).unwrap();
    let finish = first_at(&trace, |ev| matches!(ev, StreamEvent::ThinkingEnd)).unwrap();
    let tool_at = first_at(&trace, |ev| matches!(ev, StreamEvent::ToolStart { .. })).unwrap();
    assert!(begin < finish, "the phase ends after it starts");
    assert!(
        finish < tool_at,
        "thinking resolves before the first tool, keeping tool start/end adjacent"
    );
}

#[test]
fn turn_events_streams_thinking_chunks_inside_the_thinking_phase() {
    // 推理文本以 `ThinkingChunk` 严格走在 Start/End 之间：渲染器不显示它，
    // 但它计入活的 token 统计，跟真 API 的 reasoning delta 一样。
    let trace = turn("hi");
    let begin = first_at(&trace, |ev| matches!(ev, StreamEvent::ThinkingStart)).unwrap();
    let finish = first_at(&trace, |ev| matches!(ev, StreamEvent::ThinkingEnd)).unwrap();
    let inside: Vec<usize> = trace
        .iter()
        .enumerate()
        .filter(|(_, ev)| matches!(ev, StreamEvent::ThinkingChunk(_)))
        .map(|(at, _)| at)
        .collect();
    assert!(
        !inside.is_empty(),
        "the dummy streams reasoning text while it thinks"
    );
    assert!(
        inside.iter().all(|at| begin < *at && *at < finish),
        "every reasoning chunk sits inside the pair: {inside:?}"
    );
}

#[test]
fn turn_events_resolve_each_tool_before_the_next_starts() {
    // 工具不嵌套：一个 `ToolStart` 之后、定案之前，只允许它自己的
    // `ToolOutput`，绝不能出现第二个 `ToolStart`，所以界面同一时刻只跟
    // 一个运行中的工具。
    let trace = turn("anything");
    let mut running = false;
    for ev in &trace {
        match ev {
            StreamEvent::ToolStart { .. } => {
                assert!(!running, "a tool starts only after the previous settled");
                running = true;
            }
            StreamEvent::ToolEnd { .. } | StreamEvent::ToolAnswered { .. } => {
                assert!(running, "a resolution closes a running tool");
                running = false;
            }
            StreamEvent::ToolOutput { .. } => {
                assert!(running, "live output only flows while a tool runs");
            }
            _ => {}
        }
    }
    assert!(!running, "no tool is left hanging at the end");
}

#[test]
fn turn_events_streams_each_bash_output_before_its_end() {
    // 每次 `Bash` 调用都在 Start 与 End 之间用 `ToolOutput` 碎片推输出；
    // 推的是命令打印的内容，外框只在定案时加上。`ToolEnd` 的正文再带上
    // 外框，作为完整的权威单元格。
    let trace = turn("run three pings in parallel");
    let mut live = String::new();
    let mut resolved = 0;
    for ev in &trace {
        match ev {
            StreamEvent::ToolOutput { chunk, .. } => live.push_str(chunk),
            StreamEvent::ToolEnd { output, .. } => {
                let (frame, body) = output
                    .split_once('\n')
                    .expect("a framed command result has a body");
                assert!(
                    frame.starts_with("Exit code: "),
                    "every Bash result is framed: {output}"
                );
                assert_eq!(live, body, "the live tail rebuilds the final cell");
                live.clear();
                resolved += 1;
            }
            _ => {}
        }
    }
    assert_eq!(resolved, 3, "all three Bash cells stream and resolve");
}

#[test]
fn turn_events_generates_each_tool_call_before_it_starts() {
    // 每个 `ToolStart` 之前都有 `ToolCallDelta` 碎片，模拟模型正在生成调用；
    // 这些碎片也绝不夹在 Start 与 End 之间——生成期统计增长，工具仍一次
    // 只定案一个。
    let trace = turn("anything");
    let deltas = collect_deltas(&trace);
    assert!(
        !deltas.is_empty(),
        "the dummy streams tool-call generation pieces"
    );
    let mut running = false;
    for ev in &trace {
        match ev {
            StreamEvent::ToolStart { .. } => running = true,
            StreamEvent::ToolEnd { .. } => running = false,
            StreamEvent::ToolCallDelta(_) => assert!(
                !running,
                "a generation piece never streams while a tool runs"
            ),
            _ => {}
        }
    }
}

#[test]
fn the_demo_shows_both_a_success_and_a_failure() {
    // 两种单元格颜色都要演到，但分属不同回合。默认回合是一件办得成的
    // 差事，硬塞失败会破坏它的叙事；红色住在并行批次里，第三条 ping
    // 解析不了主机。
    let successes = |prompt: &str| {
        count_where(&turn(prompt), |ev| {
            matches!(ev, StreamEvent::ToolEnd { ok: true, .. })
        })
    };
    let failures = |prompt: &str| {
        count_where(&turn(prompt), |ev| {
            matches!(ev, StreamEvent::ToolEnd { ok: false, .. })
        })
    };
    assert!(successes("x") >= 1, "the default errand has a green cell");
    assert_eq!(failures("x"), 0, "and nothing in it fails");
    assert!(
        successes("run three pings in parallel") >= 1,
        "the parallel batch has a green cell"
    );
    assert!(
        failures("run three pings in parallel") >= 1,
        "and a red one"
    );
}

#[test]
fn an_agents_prompt_scripts_the_two_agent_demo() {
    let trace = turn("call agents for weather");
    let (background, agents) = trace
        .iter()
        .find_map(|ev| match ev {
            StreamEvent::AgentBatch { background, agents } => Some((*background, agents)),
            _ => None,
        })
        .expect("the demo announces a group");
    assert!(!background, "foreground by default");
    assert_eq!(agents.len(), 2, "two subagents are launched");
    assert!(agents[0].description.contains("Warsaw"));
    assert!(agents[0].id.starts_with('a'));
    let done = trace
        .iter()
        .find_map(|ev| match ev {
            StreamEvent::AgentGroupDone { agents, .. } => Some(agents),
            _ => None,
        })
        .expect("the demo resolves the group");
    assert_eq!(done.len(), 2);
    assert!(done.iter().all(|entry| entry.ok));
    assert_eq!(trace.last(), Some(&StreamEvent::StreamDone));

    // 带 "background" 的 prompt 以后台模式启动，给出的是启动文本。
    let background_trace = turn("call background agents");
    assert!(background_trace.iter().any(|ev| matches!(
        ev,
        StreamEvent::AgentBatch {
            background: true,
            ..
        }
    )));

    // `/init` 的固定 prompt 写着 AGENTS.md——永远不演这出。
    let init_trace = turn("Generate a file named AGENTS.md");
    assert!(
        !init_trace
            .iter()
            .any(|ev| matches!(ev, StreamEvent::AgentBatch { .. })),
        "the init prompt does not launch agents"
    );
}

#[test]
fn a_markdown_prompt_streams_a_long_structured_document_token_by_token() {
    // 慢速推流压力演示：提到 "markdown" 的 prompt 走纯文本回合——无思考、
    // 无工具，整份文档是**一条**消息，增量渲染器从第一个字符到最后一个
    // 都带着每种块。碎片是 token 大小而非词，边界会落在标记内部、跨过
    // 换行，跟真模型的 token 一样。文档里包含渲染器认识的每种 markdown
    // 元素，并以交接收尾。
    let trace = turn("stream some markdown to me");
    let text = chunk_text(&trace);
    assert_eq!(text, MARKDOWN_TOUR, "the chunks rebuild the document");
    assert!(
        trace
            .iter()
            .all(|ev| matches!(ev, StreamEvent::Chunk(_) | StreamEvent::StreamDone)),
        "a markdown turn is text only: {trace:?}"
    );
    assert_eq!(trace.last(), Some(&StreamEvent::StreamDone));
    let pieces = trace.len() - 1;
    assert!(
        pieces > chunks(MARKDOWN_TOUR).len(),
        "the document streams finer than words ({pieces} pieces)"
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
        // 重复 `8.` 的有序列表会重编号成 8、9、10，因此也带两位数序号。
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
    // 围栏内部的空行（内容，不是段落分隔）和一条八十列处折行的代码行
    // （被扣住的多行）：条带必须整块接住的两种形状。
    assert!(
        MARKDOWN_TOUR.contains("\n\n    return"),
        "a blank line inside a fence"
    );
    assert!(
        MARKDOWN_TOUR.lines().any(|line| line.chars().count() > 80),
        "a code line long enough to wrap at eighty columns"
    );
}

#[test]
fn the_markdown_tour_acknowledges_images_and_hands_off() {
    // 两张图片让回复以确认开头，排在文档前面——每个演示都守的图片通道
    // 规矩。
    let text = chunk_text(&turn_events("stream some markdown to me", 2));
    assert!(text.starts_with("Looking at your 2 images. "));
    assert!(text.ends_with(MARKDOWN_TOUR));
}

#[test]
fn every_content_line_of_the_markdown_tour_is_distinct() {
    // 冒烟套件靠“定案转录的每行各数一次”证明没有内容推了两遍，这只有在
    // 没有两行源码渲染相同时才成立，所以文档里每条非空行都必须不同；
    // 表格分隔行与围栏标记是结构，例外。
    let mut seen = std::collections::HashSet::new();
    for line in MARKDOWN_TOUR.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("```") || trimmed.starts_with("|-") {
            continue;
        }
        assert!(
            seen.insert(trimmed),
            "the tour repeats a content line: {trimmed:?}"
        );
    }
}

#[test]
fn the_file_change_demo_streams_its_write_like_a_live_model() {
    // 离线演示也要演出“文件流进单元格”的过程，所以它的 `write` 按真模型
    // 的生成方式来：先在自己的槽位下点名调用，再推 token 大小的 JSON
    // 参数碎片——解出来正是这次调用随后写下的文件。
    let trace = turn("show me a diff");
    let mut drafts = zeroth_model::drafts::ToolDrafts::default();
    let mut pieces = 0usize;
    for ev in &trace {
        if matches!(ev, StreamEvent::ToolBatch(_)) {
            break;
        }
        if let StreamEvent::ToolCallDelta(piece) = ev {
            pieces += 1;
            drafts.push(piece);
        }
    }
    let write = drafts.previews().next().expect("the write previews");
    assert_eq!(write.path(), Some("fizzbuzz.py"));
    let written = trace
        .iter()
        .find_map(|ev| match ev {
            StreamEvent::ToolStart {
                name, arguments, ..
            } if name == "Write" => arguments.clone(),
            _ => None,
        })
        .expect("the write runs");
    let content: serde_json::Value =
        serde_json::from_str(&written).expect("the write arguments are JSON");
    assert_eq!(
        write.content(),
        content["content"].as_str().expect("content")
    );
    assert!(write.finished(), "the content closes before the batch");
    assert!(
        pieces > 40,
        "the content arrives as many small pieces, not one ({pieces})"
    );
}
