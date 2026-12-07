//! 实时区域的绘制：输入框、流式条带，以及与之共用的队列、吐司、页脚、
//! 选择器和画布。

use super::*;
use crate::ui::live::{preview_lines, preview_tool_lines};
use crate::ui::theme::{
    INPUT_CHROME_ROWS, STATUS_GAP_ROWS, STATUS_ROWS, TOOL_BACKGROUND_HINT,
    TOOL_BACKGROUND_HINT_DELAY, TOOL_PULSE_PERIOD, footer_focus_bg, link_url_color, prompt_color,
    tool_running_color,
};
use crate::ui::wrap::cols;

/// 与输入框一起占用实时区域的各行槽位。未点名的槽位是 0，正像边界在
/// 那个状态下会传给 [`live_height`] 的值。
#[derive(Clone, Copy, Default)]
struct Slots {
    preview: u16,
    hang: u16,
    queue: u16,
    toast: u16,
    band: u16,
    footer: u16,
    agents: u16,
}

impl Slots {
    fn preview(rows: u16) -> Self {
        Self {
            preview: rows,
            ..Self::default()
        }
    }

    fn toast(rows: u16) -> Self {
        Self {
            toast: rows,
            ..Self::default()
        }
    }

    fn footer(rows: u16) -> Self {
        Self {
            footer: rows,
            ..Self::default()
        }
    }
}

/// 边界会为这个状态算出的实时区域高度。
fn region_height(app: &App, width: u16, term_h: u16, status: bool, slots: Slots) -> u16 {
    live_height(
        &app.editor.input,
        width,
        term_h,
        status,
        slots.preview,
        slots.hang,
        slots.queue,
        slots.toast,
        slots.band,
        slots.footer,
        slots.agents,
    )
}

/// 以边界选定的高度建一张画布，并把实时区域画进去。
fn painted(app: &App, width: u16, term_h: u16, status: bool, slots: Slots) -> Buffer {
    let height = region_height(app, width, term_h, status, slots);
    let mut canvas = buffer(width, height);
    render_live(canvas.area, &mut canvas, app);
    canvas
}

/// 画布上每一行的文本，行尾空白保留。
fn text_rows(canvas: &Buffer, width: u16) -> Vec<String> {
    (0..canvas.area.height)
        .map(|y| row(canvas, y, width))
        .collect()
}

/// 所有行拼起来，行间换行，方便整块查找。
fn flattened(canvas: &Buffer, width: u16) -> String {
    text_rows(canvas, width).join("\n")
}

/// 条带里工具预览的纯文本。
fn preview_text(app: &App, width: u16) -> Vec<String> {
    preview_tool_lines(app, width).iter().map(plain).collect()
}

/// 预览里是否出现了（去空白的）Ctrl+B 提示。
fn shows_background_hint(app: &App) -> bool {
    preview_text(app, 60)
        .iter()
        .any(|line| line.trim() == TOOL_BACKGROUND_HINT)
}

/// 批量公告里的一格。
fn summary_call(name: &str, args: &str) -> zeroth_model::events::ToolCallSummary {
    zeroth_model::events::ToolCallSummary {
        call_id: None,
        name: name.to_string(),
        args: args.to_string(),
    }
}

#[test]
fn render_live_tails_a_running_bash_tool_with_its_streamed_output() {
    // 端到端：命令的输出落在运行中的调用上，条带只跟住最新的那一行，
    // 外加 `+N lines (Ns)` 页脚。页脚里的秒数是命令自己的钟，与状态行的
    // 回合钟无关，因此这里把两个钟故意设成不同的值。
    let mut app = App::new();
    app.begin_stream();
    app.start_tool("Bash", "ping -c 10 x", None);
    for n in 1..=9 {
        app.push_tool_output(&format!("line {n}\n"));
    }
    app.set_status_times(Duration::from_secs(60), None);
    app.set_command_elapsed(Some(Duration::from_secs(9)));

    let canvas = painted(&app, 60, 24, true, Slots::preview(preview_rows(&app, 60)));
    let screen = flattened(&canvas, 60);
    assert!(screen.contains("line 9"), "the newest line:\n{screen}");
    assert!(
        !screen.contains("line 4"),
        "a line above the window:\n{screen}"
    );
    assert!(
        screen.contains("+5 lines (9s · wait 2m)"),
        "the tail's own footer:\n{screen}"
    );
}

#[test]
fn a_silent_running_command_shows_its_clock_and_timeout_live() {
    // 一声不吭的命令不再只报 `⎿ Running…`：运行行带上它已经跑了多久、
    // 还能跑多久，下一行是延迟出现的 Ctrl+B 提示。
    let mut app = App::new();
    app.begin_stream();
    let command = r#"python3 -c "import time; time.sleep(100)""#;
    app.start_tool(
        "Bash",
        command,
        Some(&format!(r#"{{"command":{command:?},"timeout":120000}}"#)),
    );
    app.set_command_elapsed(Some(Duration::from_secs(10)));

    let preview = preview_text(&app, 80);
    assert_eq!(
        preview,
        [
            format!("● Bash({command})"),
            "  ⎿  Running… (10s · wait 2m)".to_string(),
            "     (ctrl+b to run in background)".to_string(),
        ]
    );
    // 条带按同一次遍历定尺寸，多出来的那一行因此真的被预留了。
    assert_eq!(usize::from(preview_rows(&app, 80)), preview.len());
}

#[test]
fn a_running_command_whose_output_fits_shows_the_clock_row_under_it() {
    // 有输出、但窗口里什么都没藏起来：时钟行独自站在输出下面，按模型
    // 给的 `timeout`（这里 600 000 ms）计数。
    let mut app = App::new();
    app.begin_stream();
    app.start_tool(
        "Bash",
        "python3 -u -c \"…\"",
        Some(r#"{"command":"python3 -u -c \"…\"","timeout":600000}"#),
    );
    app.push_tool_output("hello world\n");
    app.set_command_elapsed(Some(Duration::from_secs(10)));

    let preview = preview_text(&app, 80);
    assert_eq!(
        preview[1..],
        [
            "  ⎿  hello world",
            "     (10s · wait 10m)",
            "     (ctrl+b to run in background)",
        ],
        "the clock row belongs under the output: {preview:?}"
    );
    assert_eq!(usize::from(preview_rows(&app, 80)), preview.len());
}

#[test]
fn the_running_tails_footer_counts_from_the_commands_own_start() {
    // 曾经的症状：回合已经跑了一分钟，刚起步的命令却显示 `+N lines (60s)`。
    // 页脚现在只用命令自己的 `ToolStart` 起算的钟（也是延迟提示用的那个），
    // 不经过遮蔽。
    let mut app = App::new();
    app.begin_stream();
    app.set_status_times(Duration::from_secs(60), None);
    app.start_tool(
        "Bash",
        "for i in $(seq 1 100); do echo $i; sleep 1; done",
        None,
    );
    for n in 1..=9 {
        app.push_tool_output(&format!("{n}\n"));
    }
    app.set_command_elapsed(Some(Duration::from_secs(9)));

    let footer = |target: &App| {
        preview_text(target, 60)
            .into_iter()
            .find(|line| line.contains("lines ("))
            .expect("the tail carries its footer")
            .trim()
            .to_string()
    };
    assert_eq!(
        footer(&app),
        "+5 lines (9s · wait 2m)",
        "the command's runtime, not the turn's 60s"
    );
    // 打开设置会遮住 Ctrl+B（提示时钟被清空），但运行中的格子仍留在屏幕
    // 上，页脚因此必须继续走。
    app.open_settings();
    assert_eq!(
        app.background_hint_elapsed(),
        None,
        "the settings picker swallows Ctrl+B"
    );
    assert_eq!(
        footer(&app),
        "+5 lines (9s · wait 2m)",
        "counting continues above the picker"
    );
}

#[test]
fn render_live_draws_the_status_row_while_streaming() {
    let mut app = App::new();
    app.begin_stream();
    app.push_chunk("hi");
    app.set_status_times(Duration::from_secs(3), None);

    let canvas = painted(&app, 40, 24, true, Slots::preview(1));
    let screen = flattened(&canvas, 40);
    assert!(
        screen.contains("Working…") && screen.contains("3s"),
        "the strip carries the live status line:\n{screen}"
    );
}

#[test]
fn the_pre_stream_pause_shows_up_tokens_and_no_preview_bullet() {
    // 提交之后、首块到达之前：输入已经被计入 tally（↑），状态在转，空的
    // 回复区不占任何预览行。
    let mut app = App::new();
    app.begin_stream();
    app.count_user_input("hello there");
    assert_eq!(preview_rows(&app, 60), 0);

    let height = region_height(&app, 60, 24, true, Slots::default());
    assert_eq!(
        height,
        STATUS_ROWS + STATUS_GAP_ROWS + INPUT_CHROME_ROWS + 1,
        "the pause reserves no preview row"
    );
    let mut canvas = buffer(60, height);
    render_live(canvas.area, &mut canvas, &app);

    let top = row(&canvas, 0, 60);
    assert!(
        top.contains('↑') && top.contains("tokens"),
        "the ↑ tally sits on the strip's first row: {top:?}"
    );
    // 没有哪个预览行会以 `● ` 开头。默认的重力轨道是盲文；彗星的 `●`
    // 头也只出现在 `(●•·   )` 里，不在第 0 列。
    for y in 0..height {
        assert!(
            !row(&canvas, y, 60).starts_with("● "),
            "row {y} looks like a preview bullet: {:?}",
            row(&canvas, y, 60)
        );
    }
}

#[test]
fn render_live_grows_the_box_and_wraps_input_across_rows() {
    let mut app = App::new();
    app.editor.input = TextArea::from_text("first\nsecond");
    assert_eq!(
        region_height(&app, 20, 24, false, Slots::default()),
        4,
        "rules on both ends plus one row per draft line"
    );
    let mut canvas = buffer(20, 4);
    render_live(canvas.area, &mut canvas, &app);

    assert_eq!(canvas[(0, 0)].symbol(), "─", "top rule");
    assert!(row(&canvas, 1, 20).contains("❯ first"), "prompted line");
    let continuation = row(&canvas, 2, 20);
    assert!(
        continuation.contains("second") && !continuation.contains('❯'),
        "wrapped line is indented without a prompt: {continuation:?}"
    );
    assert_eq!(
        canvas[(0, 3)].symbol(),
        "─",
        "the bottom rule follows the taller box"
    );
}

#[test]
fn render_live_scrolls_input_to_keep_the_end_visible() {
    // 六行草稿，终端只放得下四行文本：显示的是尾部，而不是开头。
    let draft = (0..6)
        .map(|n| format!("line{n}"))
        .collect::<Vec<_>>()
        .join("\n");
    let mut app = App::new();
    app.editor.input = TextArea::from_text(&draft);

    let term_h = 6;
    assert_eq!(
        region_height(&app, 20, term_h, false, Slots::default()),
        6,
        "the region clamps to the terminal"
    );
    let mut canvas = buffer(20, 6);
    render_live(canvas.area, &mut canvas, &app);

    let visible: String = (1..5).map(|y| row(&canvas, y, 20)).collect();
    assert!(visible.contains("line5"), "the tail is shown: {visible:?}");
    assert!(
        !visible.contains("line0"),
        "the head scrolled away: {visible:?}"
    );
}

#[test]
fn render_live_strip_stacks_preview_gap_status_then_gap_above_the_box() {
    // 流式中的条带是四行：预览、空行、状态、空行，之后才是输入框的上
    // 框线——状态线永远不会贴着框。
    let mut app = App::new();
    app.begin_stream();
    app.push_chunk("streaming reply");
    let mut canvas = buffer(40, 7);
    render_live(canvas.area, &mut canvas, &app);

    assert!(
        row(&canvas, 0, 40).contains("streaming reply"),
        "the preview leads"
    );
    assert!(row(&canvas, 1, 40).trim().is_empty(), "gap after preview");
    let status = row(&canvas, 2, 40);
    assert!(status.contains("Working"), "status row: {status:?}");
    assert!(row(&canvas, 3, 40).trim().is_empty(), "gap after status");
    assert_eq!(
        canvas[(0, 4)].symbol(),
        "─",
        "the top rule sits below the second gap"
    );
}

#[test]
fn render_live_has_no_strip_when_idle() {
    // 闲置时输入框直接接在对话下面；唯一的间隔是上一条消息后的空行。
    let mut app = App::new();
    app.editor.input = TextArea::from_text("hello");
    let mut canvas = buffer(40, 3);
    render_live(canvas.area, &mut canvas, &app);

    assert_eq!(
        canvas[(0, 0)].symbol(),
        "─",
        "row 0 starts the box — nothing above"
    );
    assert!(row(&canvas, 1, 40).contains("❯ hello"), "the input row");
    assert_eq!(canvas[(0, 2)].symbol(), "─", "the bottom rule");
}

#[test]
fn render_live_shows_streaming_text_in_preview_row() {
    let mut app = App::new();
    app.begin_stream();
    app.push_chunk("Hi there");
    // 按边界的方式定尺寸：四行的区域放不下预览、状态和输入框，让路的是
    // 预览。
    let canvas = painted(&app, 40, 24, true, Slots::preview(preview_rows(&app, 40)));

    let preview = row(&canvas, 0, 40);
    assert!(preview.contains('●'), "the assistant bullet: {preview:?}");
    assert!(
        preview.contains("Hi there"),
        "the streamed text: {preview:?}"
    );
}

#[test]
fn render_live_previews_a_running_tool_with_a_blinking_bullet() {
    // 工具运行时，预览行让给它的表头；项目符号按注入的相位在唯一的静止
    // 灰色与空白之间闪烁，表头文字不动。读工具在默认视图里会收进读/搜
    // 组，因此这里打开 verbose 才能看到独立单元格。
    let mut app = App::new();
    app.settings_mut().verbose = true;
    app.begin_stream();
    app.start_tool("Read", "src/main.rs", None);
    let mut canvas = painted(&app, 40, 24, true, Slots::preview(preview_rows(&app, 40)));

    let shown = row(&canvas, 0, 40);
    assert!(
        shown.starts_with("● Read(src/main.rs)"),
        "no pulse injected yet: {shown:?}"
    );
    assert_eq!(
        canvas[(0, 0)].fg,
        tool_running_color(),
        "the visible bullet wears the resting grey"
    );

    app.set_pulse(TOOL_PULSE_PERIOD / 2);
    render_live(canvas.area, &mut canvas, &app);
    let hidden = row(&canvas, 0, 40);
    assert_eq!(
        canvas[(0, 0)].symbol(),
        " ",
        "the other half blanks the bullet: {hidden:?}"
    );
    assert_eq!(canvas[(0, 0)].fg, tool_running_color());
    assert!(
        hidden.starts_with("  Read(src/main.rs)"),
        "the header keeps its column: {hidden:?}"
    );
}

#[test]
fn preview_shows_the_whole_parallel_batch_running_plus_waiting() {
    // 并行批次把每个调用都画出来：排在前面正在跑的那个，加上每个还没
    // 轮到的 `⎿ Waiting…` 兄弟，中间隔空行。
    let mut app = App::new();
    app.begin_stream();
    let batch: Vec<_> = ["ping google.com", "ping facebook.com", "ping x.com"]
        .iter()
        .map(|cmd| summary_call("Bash", cmd))
        .collect();
    app.start_tool_batch(&batch);
    app.start_tool("Bash", "ping google.com", None);
    // 越过提示延迟，让运行格多出 Ctrl+B 那一行。
    app.set_command_elapsed(Some(Duration::from_secs(3)));

    // 三个两行的格子、两个空行分隔，再加运行格的提示行，共九行。
    let rows = preview_rows(&app, 40);
    assert_eq!(
        rows, 9,
        "three cells, two separators and the running cell's hint"
    );
    let canvas = painted(&app, 40, 30, true, Slots::preview(rows));
    let screen = flattened(&canvas, 40);

    assert!(
        screen.contains("ping google.com") && screen.contains("Running…"),
        "the front call shows its header and Running…:\n{screen}"
    );
    assert!(
        screen.contains("ping facebook.com") && screen.contains("ping x.com"),
        "both waiting siblings are visible:\n{screen}"
    );
    assert_eq!(
        screen.matches("Waiting…").count(),
        2,
        "exactly the two unstarted siblings wait:\n{screen}"
    );
}

#[test]
fn render_live_previews_a_running_tool_with_its_running_row() {
    // 后端工具运行时，条带展示整个格子：表头与下面的 `⎿ Running…`。
    let mut app = App::new();
    app.begin_stream();
    app.start_tool("Bash", "sleep 1", None);
    let canvas = painted(&app, 40, 24, true, Slots::preview(preview_rows(&app, 40)));

    let header = row(&canvas, 0, 40);
    assert!(
        header.contains("Bash(sleep 1)"),
        "the header leads: {header:?}"
    );
    let screen = flattened(&canvas, 40);
    assert!(
        screen.contains('⎿') && screen.contains("Running…"),
        "and the Running… row follows:\n{screen}"
    );
}

#[test]
fn render_live_draws_the_queue_above_the_box_as_a_user_message() {
    let mut app = App::new();
    app.begin_stream();
    app.composer.queued.push_back(batch(&["world"]));
    let queued = queued_rows(&app, 40);
    let slots = Slots {
        preview: 1,
        queue: queued,
        ..Slots::default()
    };
    let canvas = painted(&app, 40, 24, true, slots);
    let lines = text_rows(&canvas, 40);

    let rule = lines
        .iter()
        .position(|line| line.contains('─'))
        .expect("a box rule");
    let world = lines
        .iter()
        .position(|line| line.contains("❯ world"))
        .expect("the queued prompt");
    assert!(world < rule, "the queue renders above the box: {lines:?}");
    assert!(
        lines[world].starts_with("  ❯"),
        "inset by two columns: {:?}",
        lines[world]
    );
}

#[test]
fn render_live_paints_the_footer_on_the_last_row() {
    let app = with_session();
    let canvas = painted(&app, 60, 24, false, Slots::footer(1));
    let height = canvas.area.height;
    let last = row(&canvas, height - 1, 60);

    assert!(
        last.contains("✻ dummy_model_name · ~/zeroth"),
        "the session footer closes the region: {last:?}"
    );
    assert!(last.starts_with("  ✻ dummy"), "two-column inset: {last:?}");
    assert_eq!(
        canvas[(0, height - 2)].symbol(),
        "─",
        "the bottom rule sits right above the footer"
    );
}

#[test]
fn render_live_paints_the_toast_directly_above_the_box_when_idle() {
    let mut app = App::new();
    app.show_toast("Copied last message to clipboard", ToastKind::Info);
    let canvas = painted(&app, 60, 24, false, Slots::toast(toast_rows(&app)));

    let first = row(&canvas, 0, 60);
    assert!(
        first.contains("Copied last message to clipboard"),
        "the toast opens the region: {first:?}"
    );
    assert!(first.starts_with("  "), "two-column inset");
    assert_eq!(
        canvas[(0, 1)].symbol(),
        "─",
        "the box's top rule follows immediately"
    );
}

#[test]
fn render_live_paints_the_toast_below_the_status_while_streaming() {
    let mut app = App::new();
    app.begin_stream();
    app.push_chunk("hi");
    app.set_status_times(Duration::from_secs(1), None);
    app.show_toast(
        "/resume is disabled while a task is in progress",
        ToastKind::Info,
    );
    let canvas = painted(&app, 60, 24, true, Slots::toast(toast_rows(&app)));

    // 吐司占条带的最后一行，紧贴输入框上框线，位于状态行下面。
    let height = canvas.area.height;
    let rule = (0..height)
        .find(|&y| row(&canvas, y, 60).chars().all(|c| c == '─'))
        .expect("the box has a top rule");
    assert!(rule >= 1);
    let above = row(&canvas, rule - 1, 60);
    assert!(
        above.contains("/resume is disabled"),
        "the toast hugs the box: {above:?}"
    );
    let screen: String = (0..height).map(|y| row(&canvas, y, 60)).collect();
    assert!(screen.contains("Working…"), "the status stays above it");
}

#[test]
fn the_previewed_match_highlights_the_query_reversed() {
    let app = searching(&["git status"], "stat");
    assert_eq!(app.editor.input.text(), "git status", "the match previews");
    let canvas = painted(&app, 60, 24, false, Slots::footer(1));

    // `❯ git status`：`stat` 起于提示符两列加 `git ` 四列。
    let y = 1;
    assert_eq!(row(&canvas, y, 60).trim_end(), "❯ git status");
    for x in 6..10 {
        assert!(
            canvas[(x, y)].modifier.contains(Modifier::REVERSED),
            "selected column {x} should be reversed"
        );
    }
    assert!(
        !canvas[(2, y)].modifier.contains(Modifier::REVERSED),
        "the prompt column stays plain"
    );
    assert!(
        !canvas[(10, y)].modifier.contains(Modifier::REVERSED),
        "the highlight stops at the last match character"
    );
}

#[test]
fn a_long_shell_output_shows_every_row_inline() {
    // `!` 运行是外壳格子：不折起，每一行都内联，续行对齐在角标下，
    // 没有 `… +N lines (ctrl+o to expand)`。
    let output = (1..=6)
        .map(|n| n.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    let mut call = tool("seq 6", "", ToolStatus::Ok, &output);
    call.shell = true;

    let lines: Vec<String> = tool_lines(&call, 60, &PathDisplay::VERBATIM)
        .iter()
        .map(|line| plain(line).trim_end().to_string())
        .collect();
    assert_eq!(lines.len(), 6, "every row and no hint: {lines:?}");
    assert_eq!(lines[0], "  ⎿  1");
    assert_eq!(lines[1], "     2", "continuation is aligned, cornerless");
    assert_eq!(lines[5], "     6");
    assert!(
        lines.iter().all(|line| !line.contains("ctrl+o")),
        "nothing was folded: {lines:?}"
    );
}

#[test]
fn the_running_shell_preview_is_the_flush_running_peek() {
    let mut app = App::new();
    app.begin_shell("sleep 5");
    app.set_status_times(Duration::from_secs(5), None);
    // `!` 运行的回合钟就是命令钟，两者由 `run_shell` 同时启动。
    app.set_command_elapsed(Some(Duration::from_secs(5)));

    let slots = Slots {
        preview: preview_rows(&app, 60),
        queue: queued_rows(&app, 60),
        footer: footer_rows(&app, 0),
        ..Slots::default()
    };
    let height = region_height(&app, 60, 24, strip_has_status(&app), slots);
    let mut canvas = buffer(60, height);
    render_live(canvas.area, &mut canvas, &app);

    assert_eq!(
        row(&canvas, 0, 60).trim_end(),
        "  ⎿  Running… (5s)",
        "the running peek, flush under the committed `! sleep 5` header"
    );
}

#[test]
fn render_live_paints_the_hint_in_the_footer_slot() {
    let mut app = backtrack_app();
    app.set_session_info("model", "~/repo");
    app.composer.backtrack.primed = true;
    let canvas = painted(&app, 60, 24, false, Slots::footer(1));

    let last = row(&canvas, canvas.area.height - 1, 60);
    assert!(
        last.contains("esc again to edit previous message"),
        "the hint borrows the footer row: {last:?}"
    );
    assert!(!last.contains("model"), "the session footer stepped aside");
}

#[test]
fn render_live_shows_the_model_picker_when_open() {
    let mut app = App::new();
    app.open_model_picker("anthropic/claude-3-haiku");
    app.set_models(three_models());
    // 按自然高度绘制：选择器钉在区域底部，上面的条带拿剩余空间。
    let height = model_picker_height(&app, 60, 40).unwrap();
    let mut canvas = buffer(60, height);
    render_live(canvas.area, &mut canvas, &app);

    // 选择器顶替输入框：上框线、标题在副标题之上、`❯` 搜索行，然后是
    // 模型列表。
    assert!(row(&canvas, 0, 60).starts_with('─'), "top rule");
    assert!(row(&canvas, 1, 60).contains("Select model"), "the title");
    assert!(row(&canvas, 4, 60).contains('❯'), "the search row");
    assert!(
        row(&canvas, 6, 60).contains("anthropic/claude-3-haiku"),
        "a model row"
    );
}

#[test]
fn the_model_picker_keeps_the_running_turn_strip_above_it() {
    // 回合中途打开 `/model` 曾把状态指示和运行格一起吞掉。它只顶替输入
    // 框，条带留在上方。
    let mut app = App::new();
    app.begin_stream();
    app.start_tool("Bash", "seq 1 100", None);
    app.push_tool_output("35\n36\n");
    app.open_model_picker("anthropic/claude-3-haiku");
    app.set_models(three_models());

    let height = model_picker_height(&app, 60, 40).unwrap();
    let mut canvas = buffer(60, height);
    render_live(canvas.area, &mut canvas, &app);
    let lines = text_rows(&canvas, 60);
    let screen = lines.join("\n");

    assert!(
        screen.contains("● Bash(seq 1 100)"),
        "the running cell survives:\n{screen}"
    );
    assert!(screen.contains("36"), "and tails its output:\n{screen}");
    assert!(
        screen.contains("esc to interrupt"),
        "the status line survives:\n{screen}"
    );
    assert!(
        screen.contains("anthropic/claude-3-haiku"),
        "the picker is there too:\n{screen}"
    );
    let cell = lines.iter().position(|l| l.contains("● Bash")).unwrap();
    let picker = lines.iter().position(|l| l.contains('❯')).unwrap();
    assert!(cell < picker, "the strip precedes the picker:\n{screen}");

    let (_, cursor_y) = cursor_position(canvas.area, &app);
    assert_eq!(
        cursor_y as usize, picker,
        "the caret lands on the painted search row"
    );
}

#[test]
fn the_login_flow_keeps_the_running_turn_strip_above_it() {
    // `/login` 同理：它顶替输入框，条带不跟着消失。
    let mut app = login_app_provider();
    app.begin_stream();
    app.push_chunk("checking that for you");

    let height = key_onboarding_height(&app, 60, 40).unwrap();
    let mut canvas = buffer(60, height);
    render_live(canvas.area, &mut canvas, &app);
    let lines = text_rows(&canvas, 60);
    let screen = lines.join("\n");

    assert!(
        screen.contains("esc to interrupt"),
        "the status survives:\n{screen}"
    );
    assert!(
        screen.contains("checking that for you"),
        "the reply preview survives:\n{screen}"
    );
    assert!(screen.contains("OpenRouter"), "the flow draws:\n{screen}");
    let status = lines
        .iter()
        .position(|l| l.contains("esc to interrupt"))
        .unwrap();
    let flow = lines.iter().position(|l| l.contains("OpenRouter")).unwrap();
    assert!(status < flow, "the strip is above the flow:\n{screen}");

    let (_, cursor_y) = cursor_position(canvas.area, &app);
    let caret_row = &lines[cursor_y as usize];
    assert!(
        caret_row.contains('❯'),
        "the caret rests on the filter row: {caret_row:?}"
    );
}

#[test]
fn cursor_position_stays_in_the_live_region_when_the_box_collapses() {
    // 矮终端上一长串队列会把输入框挤得一行不剩；`Rect::inner` 返回零矩形，
    // 硬件光标曾因此跳到屏幕左上角的滚动区上。
    let mut app = App::new();
    for n in 0..20 {
        let text = format!("q{n}");
        app.composer.queued.push_back(batch(&[text.as_str()]));
    }
    let area = Rect::new(0, 5, 30, 15);
    let (_, y) = cursor_position(area, &app);
    assert!(
        y >= area.y,
        "cursor escaped the region at y={y}; region began at {}",
        area.y
    );
}

#[test]
fn the_running_preview_hints_ctrl_b_but_the_committed_cell_does_not() {
    // 提示只属于实时预览；提交后的 `tool_lines` 从不带它。提示要等几秒
    // 才出现，所以注入一个超过延迟的读数。
    let mut app = App::new();
    app.begin_stream();
    app.start_tool("Bash", "ping google.com -c 50", None);
    app.set_command_elapsed(Some(Duration::from_secs(5)));

    let preview = preview_text(&app, 60);
    assert!(
        preview
            .iter()
            .any(|l| l.trim() == "(ctrl+b to run in background)"),
        "the live preview offers Ctrl+B: {preview:?}"
    );
    let committed: Vec<String> =
        tool_lines(app.current_tool().unwrap(), 60, &PathDisplay::VERBATIM)
            .iter()
            .map(plain)
            .collect();
    assert!(
        committed.iter().all(|l| !l.contains("ctrl+b")),
        "the committed cell never carries it: {committed:?}"
    );
}

#[test]
fn the_ctrl_b_hint_waits_a_few_seconds_before_showing() {
    // 几秒内就结束的命令不需要提示。边界每帧注入命令自己的耗时，预览
    // 用它来把提示挡在延迟之后。
    let mut app = App::new();
    app.begin_stream();
    app.start_tool("Bash", "ping google.com -c 50", None);

    assert!(
        !shows_background_hint(&app),
        "no hint on the very first frame"
    );
    app.set_command_elapsed(Some(TOOL_BACKGROUND_HINT_DELAY - Duration::from_millis(1)));
    assert!(
        !shows_background_hint(&app),
        "a command younger than the delay stays clean"
    );
    app.set_command_elapsed(Some(TOOL_BACKGROUND_HINT_DELAY));
    assert!(shows_background_hint(&app), "the hint appears at the delay");
}

#[test]
fn a_running_shell_only_hints_ctrl_b_after_the_delay() {
    // `!` 运行里的回合钟就是命令钟：快命令不闪提示，慢命令延迟后给出。
    let mut app = App::new();
    app.begin_shell("sleep 30");

    app.set_command_elapsed(Some(Duration::from_secs(1)));
    assert!(!shows_background_hint(&app), "a quick `!` stays quiet");
    app.set_command_elapsed(Some(Duration::from_secs(4)));
    assert!(shows_background_hint(&app), "a long `!` offers the handoff");
}

#[test]
fn a_wait_on_a_session_hints_that_ctrl_b_stops_waiting() {
    // 对 `bashwait`/`bashsend`，Ctrl+B 结束的是等待而非命令；`bashkill`
    // 根本不吃这个键，因此什么都不提示。
    let hints_for = |name: &str| {
        let mut app = App::new();
        app.begin_stream();
        app.start_tool(name, "gh run watch 36209800650", None);
        app.set_command_elapsed(Some(TOOL_BACKGROUND_HINT_DELAY));
        preview_text(&app, 60)
            .into_iter()
            .filter(|line| line.contains("ctrl+b"))
            .map(|line| line.trim().to_string())
            .collect::<Vec<_>>()
    };

    for (name, expected) in [
        ("Bash", &["(ctrl+b to run in background)"][..]),
        ("BashWait", &["(ctrl+b to stop waiting)"][..]),
        ("BashSend", &["(ctrl+b to stop waiting)"][..]),
        ("BashKill", &[][..]),
        // 等待中的代理也一样：它还在后台跑。
        ("AgentOutput", &["(ctrl+b to stop waiting)"][..]),
        ("AgentSend", &[][..]),
    ] {
        assert_eq!(hints_for(name), expected, "{name}");
    }
}

#[test]
fn a_waiting_agentoutput_tails_the_agents_calls_under_its_wait_clock() {
    // 主代理从自己的转录里看代理干活：每次调用都流进等待格，像命令一样
    // 被跟住，下面是这次调用要求的等待上限。
    let mut app = App::new();
    app.begin_stream();
    app.start_tool(
        "AgentOutput",
        "Fetch GitHub profile",
        Some(r#"{"agent_id":"a7k2m9x4q","wait":300}"#),
    );
    app.push_tool_screen(
        "Bash(curl -s https://api.github.com/users/devuser)\nBash(curl -s https://api.github.com/users/devuser/repos)\n",
        "",
    );
    app.set_command_elapsed(Some(Duration::from_secs(12)));

    let texts = preview_text(&app, 100);
    assert!(
        texts
            .iter()
            .any(|t| t.contains("Bash(curl -s https://api.github.com/users/devuser/repos)")),
        "the newest call is visible: {texts:?}"
    );
    assert!(
        texts.iter().any(|t| t.contains("(12s · wait 5m)")),
        "the wait clock rides below it: {texts:?}"
    );
}

#[test]
fn a_waiting_batch_sibling_gets_no_ctrl_b_hint() {
    let mut app = App::new();
    app.begin_stream();
    app.start_tool_batch(&[summary_call("Bash", "a"), summary_call("Bash", "b")]);
    app.start_tool("Bash", "a", None);
    // 越过延迟，让正在跑的那个给出提示；关键是 `⎿ Waiting…` 兄弟没有。
    app.set_command_elapsed(Some(Duration::from_secs(5)));

    let preview = preview_text(&app, 60);
    let hints = preview.iter().filter(|l| l.contains("ctrl+b")).count();
    assert_eq!(hints, 1, "only the running call hints: {preview:?}");
}

#[test]
fn render_live_puts_the_shell_count_on_the_footer_row() {
    // 计数在 footer 上（用量旁边），且 ↓ 能把它点亮——不新开一行，所以
    // 一条 shell 启动不会移动对话。
    use zeroth_model::input::{KeyCode, KeyEvent, KeyModifiers};
    let mut app = App::new();
    app.set_fullscreen(true);
    app.set_session_info("kimi-k2", "~/repo");
    app.bg_started("bash_1", "ping x.com", None, true, None);
    app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));

    let canvas = painted(&app, 60, 24, false, Slots::footer(1));
    let bottom = canvas.area.height - 1;
    assert!(
        row(&canvas, bottom, 60).contains("shell"),
        "the footer lost the count"
    );
    let lit = (0..60).any(|x| canvas[(x, bottom)].bg == footer_focus_bg());
    assert!(lit, "the focused count is not painted on the footer");
}

#[test]
fn the_manager_band_replaces_the_composer_in_render_live() {
    let mut app = App::new();
    app.bg_started("bash_1", "ping x.com", None, true, None);
    app.open_background_view();

    let height = background_view_height(&app, 60, 30).unwrap();
    let mut canvas = buffer(60, height);
    render_live(canvas.area, &mut canvas, &app);
    let screen = flattened(&canvas, 60);

    assert!(screen.contains("Background"), "the band draws:\n{screen}");
    assert!(screen.contains("1 active shell"));
    assert!(
        !screen.contains('❯') || screen.contains("❯ ping"),
        "no composer prompt remains:\n{screen}"
    );
}

#[test]
fn the_manager_band_keeps_the_running_tool_strip_above_it() {
    // 回合中途打开 ↓ 管理器曾把运行格和状态行一起盖掉。它只顶替输入框。
    let mut app = App::new();
    app.bg_started("bash_1", "sleep 100", None, true, None);
    app.begin_stream();
    app.start_tool("Bash", "seq 1 100", None);
    app.push_tool_output("35\n36\n");
    app.open_background_view();

    let height = background_view_height(&app, 60, 40).unwrap();
    let mut canvas = buffer(60, height);
    render_live(canvas.area, &mut canvas, &app);
    let lines = text_rows(&canvas, 60);
    let screen = lines.join("\n");

    assert!(
        screen.contains("● Bash(seq 1 100)"),
        "the running cell survives:\n{screen}"
    );
    assert!(screen.contains("36"), "it tails the stream:\n{screen}");
    assert!(
        screen.contains("esc to interrupt"),
        "the status line survives:\n{screen}"
    );
    assert!(
        screen.contains("1 active shell"),
        "the band draws:\n{screen}"
    );
    let cell = lines.iter().position(|l| l.contains("● Bash")).unwrap();
    let band = lines
        .iter()
        .position(|l| l.contains("1 active shell"))
        .unwrap();
    assert!(cell < band, "the strip precedes the band:\n{screen}");
}

// --- 输入框在高预览下存活（`docs/ui/table-streaming.md` 的预览预算） ---

/// 报告里的原始形状：一张宽的 GFM 表流进窄终端，网格比区域还高。
const STREAMING_TABLE: &str = "\
## Stats\n\n\
| Metric | Value |\n\
|---|---|\n\
| Followers | 32 |\n\
| Following | 1 |\n\
| Public repos | 11 |\n\
| Public gists | 0 |\n\
| Account created | 2024-05-29 |\n\
| Last profile update | 2026-07-30 |";

/// 按边界的方式画：前沿先在预算上限内渲染并提交一次，注入高度，再按
/// 拟合结果定区域大小，最后整块绘制。
fn paint_with_budget(app: &mut App, text: &str, width: u16, term_h: u16) -> Buffer {
    let mut render = StreamRender::new();
    let _ = render.commit(text, width);
    let preview = render.preview(text, width, stream_preview_max_rows(app, width, term_h));
    app.set_stream_preview_rows(u16::try_from(preview.len()).unwrap());

    let band = band_rows(app, width);
    let height = live_height(
        &app.editor.input,
        width,
        term_h,
        strip_has_status(app),
        fitted_preview_rows(app, width, term_h),
        crate::ui::tasks::task_rows(app, width),
        queued_rows(app, width),
        toast_rows(app),
        band,
        footer_rows(app, band),
        agent_list_rows(app),
    );
    let mut canvas = buffer(width, height);
    render_live_with_preview(canvas.area, &mut canvas, app, Some(&preview));
    canvas
}

/// 给 `band` 对应的选择器装上最小可用的内容。
fn open_band(app: &mut App, band: &str) {
    match band {
        "/" => app.command_menu = Some(zeroth_app::app::CommandMenu::new(0)),
        "?" => app.shortcuts_open = true,
        "@src" => {
            app.overlays.file_search = Some(FileSearch {
                query: "src".to_string(),
                matches: (0..8)
                    .map(|i| zeroth_text::file_search::FileMatch {
                        path: format!("src/module_{i}/main.rs"),
                        score: 10,
                    })
                    .collect(),
                selected: 0,
                waiting: false,
                truncated: false,
            });
        }
        _ => {}
    }
}

#[test]
fn the_palette_over_a_streaming_table_keeps_the_composer_on_screen() {
    // 报告：小终端上表正在形成，按 `/` 后输入框直到回合结束才回来。原因
    // 是预览按固定的框架余量定尺寸，余量不知道菜单也要占行。
    let (width, term_height) = (51u16, 24u16);
    let mut app = App::new();
    app.begin_stream();
    app.push_chunk(STREAMING_TABLE);
    app.set_status_times(Duration::from_secs(9), None);
    app.editor.input = TextArea::from_text("/");
    open_band(&mut app, "/");

    let canvas = paint_with_budget(&mut app, STREAMING_TABLE, width, term_height);
    let lines = text_rows(&canvas, width);
    let screen = lines.join("\n");

    assert!(
        lines.iter().any(|line| line.starts_with("❯ /")),
        "the composer prompt is on screen:\n{screen}"
    );
    assert_eq!(
        lines
            .iter()
            .filter(|line| line.trim_end() == "─".repeat(width as usize))
            .count(),
        2,
        "both rules of the box are painted:\n{screen}"
    );
    assert!(screen.contains("/clear"), "the palette is below:\n{screen}");
    assert!(
        screen.contains("Working…"),
        "and the turn's status line remains:\n{screen}"
    );
    assert!(
        screen.contains('│'),
        "the forming grid still previews in the leftover rows:\n{screen}"
    );
}

#[test]
fn every_band_and_terminal_size_keeps_the_composer() {
    // 上面那个案例的全面版：三种会长过屏幕的预览（表、思考块、并行批次）
    // 乘以每个能开在框下的 band，再乘以从区域下限到 29 的每个终端高度。
    // 输入框的提示行必须在，区域也不能高过终端——调试断言顺带检查条带
    // 没有画未预留的行。
    let width = 51u16;
    for band in ["", "/", "?", "@src", "$sk"] {
        for kind in 0..3 {
            for term_height in LIVE_MIN_HEIGHT..30 {
                let mut app = App::new();
                app.begin_stream();
                match kind {
                    0 => app.push_chunk(STREAMING_TABLE),
                    1 => {
                        app.begin_reasoning();
                        app.push_thinking(&"a long reasoning line to wrap. ".repeat(20));
                    }
                    _ => {
                        let batch: Vec<_> = (1..=9)
                            .map(|i| summary_call("Bash", &format!("sleep {i}")))
                            .collect();
                        app.start_tool_batch(&batch);
                        app.start_tool("Bash", "sleep 1", None);
                    }
                }
                app.set_status_times(Duration::from_secs(9), None);
                app.editor.input = TextArea::from_text(band);
                open_band(&mut app, band);

                let canvas = paint_with_budget(&mut app, STREAMING_TABLE, width, term_height);
                let lines = text_rows(&canvas, width);
                let ctx = format!("band={band:?} kind={kind} h={term_height}");
                assert!(
                    lines.iter().any(|line| line.starts_with('❯')),
                    "{ctx}: the composer's prompt row vanished:\n{}",
                    lines.join("\n")
                );
                assert!(
                    canvas.area.height <= term_height,
                    "{ctx}: the region outgrew the terminal"
                );
            }
        }
    }
}

// --- 光标自己的一列（`docs/input/textarea.md`） ---

#[test]
fn a_word_that_would_touch_the_box_edge_wraps_instead() {
    // 字段总给光标留一列：草稿永远填不满一整行。`who` 因此换到下一行，
    // 光标跟在它后面；以前填满行会让光标无处安放，包裹时多出空行，看起来
    // 像用户敲了换行。
    let mut app = App::new();
    app.editor
        .input
        .insert_str(&format!("{} who", ".".repeat(66)));
    assert_eq!(
        region_height(&app, 72, 24, false, Slots::default()),
        4,
        "two rules and two text rows — no phantom third"
    );

    let area = Rect::new(0, 0, 72, 4);
    let mut canvas = Buffer::empty(area);
    render_live(area, &mut canvas, &app);
    assert_eq!(
        row(&canvas, 1, 72).trim_end(),
        format!("❯ {}", ".".repeat(66))
    );
    assert_eq!(row(&canvas, 2, 72).trim_end(), "  who");
    assert_eq!(
        cursor_position(area, &app),
        (5, 2),
        "immediately after `who`"
    );
}

#[test]
fn the_caret_never_leaves_the_box_while_typing() {
    // 从一字到两百字，光标始终留在 72 列之内；刚好填满的行也要把最后一
    // 列留给光标。
    let mut app = App::new();
    for n in 1..=200 {
        app.editor.input.insert_char('x');
        let height = region_height(&app, 72, 40, false, Slots::default());
        let area = Rect::new(0, 0, 72, height);
        let (x, _) = cursor_position(area, &app);
        assert!(x < 72, "with {n} chars the caret sits at column {x}");
    }
}

// --- 流进格子的 `write`（`docs/ui/write-streaming.md`） ---

/// 槽位 0 上的一段 streamed `write`。
fn write_fragment(name: &str, arguments: &str) -> zeroth_model::events::ToolCallFragment {
    zeroth_model::events::ToolCallFragment {
        index: 0,
        name: name.to_string(),
        arguments: arguments.to_string(),
    }
}

#[test]
fn a_streaming_write_takes_the_preview_slot_and_is_counted_exactly() {
    let mut app = App::new();
    app.begin_stream();
    app.push_tool_call_fragment(&write_fragment(
        "write",
        r#"{"path":"a.py","content":"one\ntwo\nthr"#,
    ));

    let rows = preview_rows(&app, 60);
    let lines = preview_lines(&app, 60, None, rows);
    assert_eq!(usize::from(rows), lines.len(), "height matches paint");
    let texts: Vec<String> = lines.iter().map(plain).collect();
    assert_eq!(
        texts,
        [
            "● Write(a.py)",
            "  ⎿  Writing 3 lines…",
            "      1 one",
            "      2 two",
            "      3 thr",
        ]
    );
}

#[test]
fn a_streaming_write_shows_in_the_painted_region() {
    let mut app = App::new();
    app.begin_stream();
    app.push_tool_call_fragment(&write_fragment(
        "write",
        r#"{"path":"a.py","content":"print(1)\npri"#,
    ));
    let canvas = painted(&app, 60, 30, true, Slots::preview(preview_rows(&app, 60)));
    let screen = flattened(&canvas, 60);

    assert!(screen.contains("Write(a.py)"), "{screen}");
    assert!(screen.contains("Writing 2 lines…"), "{screen}");
    assert!(screen.contains("1 print(1)"), "{screen}");
}

#[test]
fn a_queued_write_previews_its_head_under_waiting() {
    // 批次公告之后，调用变成排队格；它保留已经流出来的文件名，而不是塌
    // 成一行 `⎿ Waiting…`，解析时也就不必再长回来。
    let mut app = App::new();
    app.begin_stream();
    app.push_tool_call_fragment(&write_fragment(
        "write",
        r#"{"path":"a.py","content":"one\ntwo\n"}"#,
    ));
    app.push_tool_call_fragment(&zeroth_model::events::ToolCallFragment {
        index: 1,
        name: "bash".to_string(),
        arguments: r#"{"command":"ls"}"#.to_string(),
    });
    app.start_tool_batch(&[summary_call("Bash", "ls"), summary_call("Write", "a.py")]);
    app.start_tool("Bash", "ls", None);

    let texts = preview_text(&app, 60);
    let at = texts
        .iter()
        .position(|line| line == "● Write(a.py)")
        .expect("the queued write keeps its header");
    assert_eq!(
        texts[at + 1..],
        ["  ⎿  Waiting…", "      1 one", "      2 two"],
        "{texts:#?}"
    );
}

// --- 输入框里的粘贴图片（`docs/input/image-paste.md`） ---

/// 草稿里写着 `text`、粘贴列表里有 `[Image #1]` 对应的一张图。
fn composer_with_picture(text: &str, path: &str) -> App {
    let mut app = with_session();
    app.editor.input = zeroth_text::textarea::TextArea::from_text(text);
    app.images
        .push(("[Image #1]".to_string(), std::path::PathBuf::from(path)));
    app
}

/// `app` 在 `width` 列、`term_h` 行的终端里的实时区高度。
fn composer_height(app: &App, width: u16, term_h: u16) -> u16 {
    region_height(
        app,
        width,
        term_h,
        false,
        Slots {
            preview: preview_rows(app, width),
            hang: crate::ui::layout::hang_rows(app, width),
            ..Slots::default()
        },
    )
}

#[test]
fn the_composer_lights_a_paste_placeholder_and_carries_its_target() {
    // 占位符是草稿里唯一可点的标记，因此穿链接的装扮、带链接的载体：
    // 终端能打开的 OSC 8 目标，也正是点击时读到的那个目标。
    let app = composer_with_picture("look [Image #1] now", "/tmp/paste-1.png");
    let width = 60u16;
    let height = composer_height(&app, width, 24);
    let mut canvas = buffer(width, height);
    render_live(canvas.area, &mut canvas, &app);

    let y = (0..height)
        .find(|&y| row(&canvas, y, width).contains("[Image #1]"))
        .expect("the placeholder is painted");
    let x0 = row(&canvas, y, width)
        .find("[Image #1]")
        .expect("its column");
    let cell = &canvas[(u16::try_from(x0).unwrap(), y)];
    assert_eq!(cell.fg, link_url_color(), "link ink");
    assert!(
        cell.modifier.contains(Modifier::UNDERLINED),
        "underlined like every link: {cell:?}"
    );
    assert_eq!(
        zeroth_text::links::style_link(&cell.style()).as_deref(),
        Some("file:///tmp/paste-1.png"),
        "the picture's target rides the cell"
    );
    let first = &canvas[(0, y)];
    assert_eq!(
        first.fg,
        prompt_color(),
        "the prompt is not part of the link"
    );
}

#[test]
fn a_click_on_the_placeholder_names_the_picture_and_a_click_beside_it_does_not() {
    let app = composer_with_picture("look [Image #1] now", "/tmp/paste-2.png");
    let width = 60u16;
    let height = composer_height(&app, width, 24);
    let area = Rect::new(0, 0, width, height);

    // 第一行文本：提示符列上的光标位于字节 0。
    let text_row = (0..height)
        .find(|&y| composer_cursor_at(area, &app, 2, y) == Some(0))
        .expect("the text row");
    let col = 2 + u16::try_from(cols("look ")).unwrap();
    assert_eq!(
        composer_image_at(area, &app, col, text_row),
        Some(std::path::PathBuf::from("/tmp/paste-2.png")),
        "clicking the placeholder names its picture"
    );
    assert_eq!(
        composer_image_at(area, &app, col - 1, text_row),
        None,
        "clicking the prose beside it leaves the caret alone"
    );

    // 没有记录路径的占位符（恢复的草稿或手打的文字）什么都不打开。
    let mut bare = composer_with_picture("look [Image #1] now", "/tmp/unused.png");
    bare.images.clear();
    assert_eq!(composer_image_at(area, &bare, col, text_row), None);
}

// --- 全屏模式下对话里的实时格子 ---

#[test]
fn the_screen_owning_conversation_shows_the_thinking_header_and_expands_to_the_whole_thought() {
    // 曾有的抱怨：思考内容被钉在输入框上方的一个固定槽里，只能看到最后
    // 三行。独占屏幕模式下它在回合发生的位置按顺序生长，并跟随对话滚动。
    let mut app = App::new();
    app.begin_stream();
    app.begin_reasoning();
    for n in 1..=12 {
        app.push_thinking(&format!("thought line {n}\n"));
    }
    assert!(
        conversation_live_lines(&app, 80).is_empty(),
        "inline mode keeps the block in the strip"
    );

    app.set_fullscreen(true);
    let collapsed: Vec<String> = conversation_live_lines(&app, 80)
        .iter()
        .map(plain)
        .collect();
    assert!(
        collapsed
            .first()
            .is_some_and(|line| line.contains("Thinking…")),
        "{collapsed:#?}"
    );
    assert_eq!(collapsed.len(), 1, "折叠时只剩标题：{collapsed:#?}");

    let expanded: Vec<String> = conversation_live_lines_with_reasoning_expanded(&app, 80, true)
        .iter()
        .map(plain)
        .collect();
    let body = expanded[1..].join("\n");
    assert!(
        body.contains("thought line 1") && body.contains("thought line 12"),
        "展开后是整段思考，而不是窗口：{body}"
    );
    // 条带的预览槽消失了，自然没有什么能溢出。
    assert_eq!(preview_rows(&app, 80), 0);
    assert!(preview_lines(&app, 80, Some(&[]), 5).is_empty());

    // 结束后让位给已提交的 `Thought for …` 行。
    app.finish_reasoning(3);
    assert!(conversation_live_lines(&app, 80).is_empty());
}

#[test]
fn the_screen_owning_conversation_carries_a_running_tool_cell() {
    let mut app = App::new();
    app.set_fullscreen(true);
    app.begin_stream();
    app.start_tool("Bash", "sleep 100", None);
    for n in 1..=9 {
        app.push_tool_output(&format!("line {n}\n"));
    }

    let texts: Vec<String> = conversation_live_lines(&app, 60)
        .iter()
        .map(plain)
        .collect();
    assert!(
        texts.iter().any(|t| t.contains("Bash(sleep 100)")),
        "the running cell lives in the conversation: {texts:#?}"
    );
    assert!(
        texts.iter().any(|t| t.contains("line 9")),
        "the cell tails its output: {texts:#?}"
    );
    assert_eq!(preview_rows(&app, 60), 0, "the strip reserves nothing");
}

#[test]
fn the_composer_surface_reuses_its_rows_and_invalidates_on_an_edit() {
    // 按界面缓存的第一个例子：两次按键之间的一帧必须从缓存里画出逐字节
    // 相同的输入框，第一次编辑必须让它失效。缓存由调用方持有，测试也像
    // `ConversationView` 那样跨三帧拿着它。
    use crate::ui::scene::SurfaceCache;
    let mut app = App::new();
    app.editor.input.set_text("hello");
    let area = Rect::new(0, 0, 40, 6);
    let paint = |app: &App, cache: &mut SurfaceCache| {
        let mut canvas = Buffer::empty(area);
        render_workspace_live_cached(area, &mut canvas, app, None, cache);
        text_rows(&canvas, area.width).join("\n")
    };

    let mut cache = SurfaceCache::default();
    let first = paint(&app, &mut cache);
    let cached = paint(&app, &mut cache);
    assert_eq!(first, cached, "an unchanged draft reuses the cached rows");

    app.editor.input.insert_char('!');
    let edited = paint(&app, &mut cache);
    assert_ne!(first, edited, "the revision counter invalidates the cache");
    assert!(edited.contains("hello!"), "the edit is painted: {edited:?}");
}

#[test]
fn the_footer_surface_reuses_its_row_and_invalidates_on_state_change() {
    // 回合动画期间页脚是静态的，所以它自成一面：相同状态从缓存画出相同
    // 的一行，权限模式一变就必须失效。
    use zeroth_model::permission::PermissionMode;
    let mut app = App::new();
    app.set_session_info("kimi-k3", "~/x");
    app.set_permission_mode(Some(PermissionMode::Manual));
    let area = Rect::new(0, 0, 60, 6);
    let paint = |app: &App, cache: &mut crate::ui::scene::SurfaceCache| {
        let mut canvas = Buffer::empty(area);
        render_workspace_live_cached(area, &mut canvas, app, None, cache);
        text_rows(&canvas, area.width).join("\n")
    };

    let mut cache = crate::ui::scene::SurfaceCache::default();
    let manual = paint(&app, &mut cache);
    assert!(manual.contains("manual"), "the mode paints: {manual:?}");
    let cached = paint(&app, &mut cache);
    assert_eq!(manual, cached, "an unchanged footer reuses its row");

    app.set_permission_mode(Some(PermissionMode::Auto));
    let automatic = paint(&app, &mut cache);
    assert!(
        automatic.contains("auto") && !automatic.contains("manual"),
        "the mode change invalidates the cache: {automatic:?}"
    );
}

#[test]
fn the_jump_hint_is_a_right_aligned_localized_chip() {
    // 滚到底部的提示：读者向上翻时，它右对齐在对话的最后一行。
    let line = crate::ui::jump_hint_line(0);
    assert_eq!(line.alignment, Some(ratatui::layout::Alignment::Right));
    let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
    assert!(text.contains("Jump to latest message"), "{text}");
    assert!(text.contains("Ctrl+End"), "{text}");

    let zh = zeroth_state::i18n::with_lang(zeroth_state::i18n::Lang::Zh, || {
        crate::ui::jump_hint_line(0)
            .spans
            .iter()
            .map(|s| s.content.as_ref())
            .collect::<String>()
    });
    assert!(zh.contains("跳到最新消息"), "{zh}");
}

#[test]
fn a_selected_draft_paints_reversed_and_the_rest_does_not() {
    // 输入框里的选区（Cmd+A / 拖动）与正文用同一种反色：它是「即将被替换
    // 掉的一段」。这里选中间三个字，两端必须保持原样。
    let mut app = App::new();
    app.editor.input = TextArea::from_text("one two three");
    app.editor.input.set_cursor(4);
    app.editor.input.begin_selection();
    app.editor.input.extend_selection_to(7);
    let canvas = painted(&app, 60, 24, false, Slots::footer(1));

    // "one two three" 从提示符后的第 2 列起：第 4..7 字节是 "two"。
    let y = 1;
    assert_eq!(row(&canvas, y, 60).trim_end(), "❯ one two three");
    for x in 6..9 {
        assert!(
            canvas[(x, y)].modifier.contains(Modifier::REVERSED),
            "selected column {x} is not reversed"
        );
    }
    assert!(
        !canvas[(2, y)].modifier.contains(Modifier::REVERSED),
        "the prompt stays plain"
    );
    assert!(
        !canvas[(9, y)].modifier.contains(Modifier::REVERSED),
        "the selection stops at its last character"
    );
}

#[test]
fn select_all_reverses_the_whole_draft() {
    let mut app = App::new();
    app.editor.input = TextArea::from_text("abc");
    app.editor.input.select_all();
    let canvas = painted(&app, 60, 24, false, Slots::footer(1));

    let y = 1;
    for x in 2..5 {
        assert!(
            canvas[(x, y)].modifier.contains(Modifier::REVERSED),
            "column {x} should be part of the selection"
        );
    }
}
