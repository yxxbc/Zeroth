//! 子代理的渲染（`docs/agents/agent-tool.md`）。

use super::*;
use crate::ui::agent::{AgentCellView, agent_cell_lines, agent_group_full_lines};
use crate::ui::live::preview_lines;
use crate::ui::theme::{
    TOOL_BULLET, TOOL_PULSE_PERIOD, tool_dim_color, tool_fail_color, tool_ok_color,
    tool_output_color, tool_running_color,
};
use crate::ui::wrap::cols;

/// 把渲染出的行读成纯文本。
fn plain_rows(lines: &[Line]) -> Vec<String> {
    lines.iter().map(plain).collect()
}

/// 一组代理条目。
fn group_of(
    background: bool,
    agents: Vec<zeroth_model::types::AgentGroupEntry>,
) -> zeroth_model::types::AgentGroup {
    zeroth_model::types::AgentGroup {
        agents,
        background,
        batch: None,
        timestamp: String::new(),
    }
}

/// 一段开着的回合，好让代理组以实时单元挂上去。
fn live_group(specs: &[zeroth_model::events::AgentSpec]) -> App {
    let mut app = App::new();
    app.begin_stream();
    app.start_agent_group(false, specs);
    app
}

/// 代理发起的一次工具调用。
fn tool_start(name: &str, args: &str, detail: Option<&str>) -> zeroth_model::events::StreamEvent {
    zeroth_model::events::StreamEvent::ToolStart {
        args: args.into(),
        call_id: None,
        name: name.into(),
        detail: detail.map(Into::into),
        arguments: None,
    }
}

/// 代理的一次工具调用结束。
fn tool_end(output: &str, ok: bool) -> zeroth_model::events::StreamEvent {
    zeroth_model::events::StreamEvent::ToolEnd {
        output: output.into(),
        call_id: None,
        ok,
        truncated: false,
        run: zeroth_model::events::ToolRun::default(),
    }
}

/// 完整的代理通知，只保留用例关心的字段。
fn notice_of(
    id: &str,
    description: &str,
    status: zeroth_model::types::AgentStatus,
    secs: u64,
    result: &str,
    user_messages: Vec<String>,
    resumed: bool,
) -> zeroth_model::types::AgentNotice {
    zeroth_model::types::AgentNotice {
        description: description.into(),
        id: id.into(),
        status,
        secs,
        result: result.into(),
        user_messages,
        resumed,
        timestamp: String::new(),
    }
}

#[test]
fn agent_group_lines_render_the_finished_tree() {
    use zeroth_model::types::AgentStatus;
    let group = group_of(
        false,
        vec![
            agent_entry("a1", "Fetch Warsaw", AgentStatus::Done),
            agent_entry("a2", "Fetch Manila", AgentStatus::Done),
        ],
    );
    let lines = agent_group_lines(&group, 80);
    let texts = plain_rows(&lines);
    assert_eq!(texts[0], "● 2 agents finished (ctrl+o to expand)");
    assert_eq!(texts[1], "   ├ Fetch Warsaw · 2 tool uses · 16.1k tokens");
    assert_eq!(texts[2], "   │ ⎿  Done");
    assert_eq!(texts[3], "   └ Fetch Manila · 2 tool uses · 16.1k tokens");
    assert_eq!(texts[4], "     ⎿  Done");
    // 全部干净 → 绿色圆点；有一个中断 → 红色。
    assert_eq!(lines[0].spans[0].style.fg, Some(tool_ok_color()));
    let mut stopped = group.clone();
    stopped.agents[1].status = AgentStatus::Interrupted;
    let lines = agent_group_lines(&stopped, 80);
    assert_eq!(lines[0].spans[0].style.fg, Some(tool_fail_color()));
    assert_eq!(plain(&lines[4]), "     ⎿  Interrupted");
}

#[test]
fn agent_group_lines_render_the_background_launch() {
    use zeroth_model::types::AgentStatus;
    let group = group_of(
        true,
        vec![
            agent_entry("a1", "Fetch Warsaw", AgentStatus::Running),
            agent_entry("a2", "Fetch Manila", AgentStatus::Running),
        ],
    );
    let texts = plain_rows(&agent_group_lines(&group, 80));
    assert_eq!(
        texts[0],
        "● 2 background agents launched (↓ to manage · ctrl+o to expand)"
    );
    assert_eq!(texts[1], "   ├ Fetch Warsaw");
    assert_eq!(texts[2], "   └ Fetch Manila");
    assert_eq!(texts.len(), 3, "description-only rows, no status");
}

#[test]
fn a_lone_live_agent_renders_the_tool_cell_shape() {
    let mut app = live_group(&[spec("a1", "Fetch Warsaw", false)]);
    // 已宣告、还没有事件：Agent 单元压着 `⎿ Initializing…`。
    let texts = plain_rows(&live_agent_group_lines(&app, 80));
    assert_eq!(texts[0], "● Agent(Fetch Warsaw)");
    assert_eq!(texts[1], "  ⎿  Initializing…");
    // 条带与这一遍历同源定高（框/光标几何契约）。
    assert_eq!(usize::from(preview_rows(&app, 80)), texts.len());
    // 运行中的工具显示树行**同一行压暗的活**——模型给了描述就用它的——
    // 绝不是白色换行的 `Bash(...)` 页头压在 `Running…` 行上
    //（`docs/agents/agent-tool.md`）。
    app.apply_agent_event(
        "a1",
        &tool_start(
            "Bash",
            "sleep 10 && curl -s https://api.open-meteo.com/v1/forecast",
            Some("Fetching Warsaw weather"),
        ),
    );
    let lines = live_agent_group_lines(&app, 44);
    let texts = plain_rows(&lines);
    assert_eq!(texts[0], "● Agent(Fetch Warsaw)");
    assert_eq!(texts[1], "  ⎿  Bash: Fetching Warsaw weather");
    assert_eq!(texts.len(), 2, "one row for the state: {texts:?}");
    assert!(
        lines[1]
            .spans
            .iter()
            .all(|s| s.style.fg == Some(tool_dim_color())),
        "the whole row is dim: {:?}",
        lines[1]
    );
    assert_eq!(usize::from(preview_rows(&app, 44)), texts.len());
    // 两次调用之间，粘住的活行保持——绝不会变成 `Working…`。
    app.apply_agent_event("a1", &tool_end("+19°C", true));
    let texts = plain_rows(&live_agent_group_lines(&app, 80));
    assert_eq!(texts[1], "  ⎿  Bash: Fetching Warsaw weather");
    // ……绘制实时区域也满足那条 debug_assert。
    let area = Rect::new(0, 0, 80, 24);
    let mut buf = Buffer::empty(area);
    render_live(area, &mut buf, &app);
}

#[test]
fn a_lone_live_agents_tool_row_clips_instead_of_wrapping() {
    // 没有描述的调用穿干净的 `Name: args` 形状；太长时**按宽度裁切**，
    // 而不是在实时计数下把单元撑开换行——整行压暗
    //（`docs/agents/agent-tool.md`）。
    let mut app = live_group(&[spec("a1", "Fetch Warsaw", false)]);
    app.apply_agent_event(
        "a1",
        &tool_start(
            "Bash",
            "sleep 10 && curl -s https://api.open-meteo.com/v1/forecast?latitude=52",
            None,
        ),
    );
    let lines = live_agent_group_lines(&app, 44);
    let texts = plain_rows(&lines);
    assert_eq!(texts.len(), 2, "the header + one clipped row: {texts:?}");
    assert!(
        texts[1].starts_with("  ⎿  Bash: sleep 10 && curl"),
        "{}",
        texts[1]
    );
    assert!(texts[1].ends_with('…'), "the cut is marked: {}", texts[1]);
    assert!(cols(&texts[1]) <= 44, "clipped at the width: {}", texts[1]);
    assert!(
        lines[1]
            .spans
            .iter()
            .all(|s| s.style.fg == Some(tool_dim_color())),
        "the whole row is dim: {:?}",
        lines[1]
    );
    assert_eq!(usize::from(preview_rows(&app, 44)), texts.len());
}

#[test]
fn a_lone_live_agent_shows_what_it_is_saying() {
    // 需求要的那张图（docs/agents/agent-progress.md）：代理说话时，它的行
    // 就是它的话——`Agent: …`，与 `Bash: …`、`Write: …` 并列——压暗，
    // 且像每一行一样裁切而不换行。
    let mut app = live_group(&[spec("a1", "Gather GitHub contexts for user devuser", false)]);
    app.apply_agent_event(
        "a1",
        &zeroth_model::events::StreamEvent::Chunk(
            "The profile lists 42 public repos.\n\nLet me fetch the repositories next.".into(),
        ),
    );
    let lines = live_agent_group_lines(&app, 80);
    let texts = plain_rows(&lines);
    assert_eq!(texts[0], "● Agent(Gather GitHub contexts for user devuser)");
    assert_eq!(texts[1], "  ⎿  Agent: Let me fetch the repositories next.");
    assert_eq!(texts.len(), 2, "one row for the state: {texts:?}");
    assert!(
        lines[1]
            .spans
            .iter()
            .all(|s| s.style.fg == Some(tool_dim_color())),
        "the whole row is dim: {:?}",
        lines[1]
    );
    assert_eq!(usize::from(preview_rows(&app, 80)), texts.len());
    let narrow = plain_rows(&live_agent_group_lines(&app, 30));
    assert!(narrow[1].starts_with("  ⎿  Agent: Let me"), "{}", narrow[1]);
    assert!(narrow[1].ends_with('…'), "the cut is marked: {}", narrow[1]);
    assert!(
        cols(&narrow[1]) <= 30,
        "clipped at the width: {}",
        narrow[1]
    );
}

#[test]
fn a_tree_row_shows_what_its_agent_is_saying_beside_a_siblings_call() {
    let mut app = live_group(&[
        spec("a1", "Fetch Warsaw", false),
        spec("a2", "Fetch Manila", false),
    ]);
    app.apply_agent_event(
        "a1",
        &zeroth_model::events::StreamEvent::Chunk("Checking the Warsaw forecast first.".into()),
    );
    app.apply_agent_event(
        "a2",
        &tool_start(
            "Bash",
            "curl wttr.in/Manila",
            Some("Fetching Manila weather"),
        ),
    );
    let texts = plain_rows(&live_agent_group_lines(&app, 90));
    assert!(
        texts[2].ends_with("⎿  Agent: Checking the Warsaw forecast first."),
        "{}",
        texts[2]
    );
    assert!(
        texts[4].ends_with("⎿  Bash: Fetching Manila weather"),
        "{}",
        texts[4]
    );
}

#[test]
fn a_lone_committed_agent_renders_done_with_the_expand_hint() {
    use zeroth_model::types::AgentStatus;
    let group = group_of(
        false,
        vec![agent_entry(
            "a1",
            "Fetch current weather in Warsaw",
            AgentStatus::Done,
        )],
    );
    let texts = plain_rows(&agent_group_lines(&group, 80));
    assert_eq!(texts[0], "● Agent(Fetch current weather in Warsaw)");
    assert_eq!(texts[1], "  ⎿  Done (2 tool uses · 16.1k tokens · 39s)");
    assert_eq!(texts[2], "  (ctrl+o to expand)");
    // 中断：红色页脚，没有计数。
    let mut stopped = group.clone();
    stopped.agents[0].status = AgentStatus::Interrupted;
    let texts = plain_rows(&agent_group_lines(&stopped, 80));
    assert_eq!(texts[1], "  ⎿  Interrupted");
    // 独自的后台启动保留管理行——尾部的 ctrl+o 提示顺带说明启动单元在
    // transcript 里也能展开。
    let mut launched = group;
    launched.background = true;
    launched.agents[0].status = AgentStatus::Running;
    let texts = plain_rows(&agent_group_lines(&launched, 80));
    assert_eq!(texts[0], "● Agent(Fetch current weather in Warsaw)");
    assert_eq!(
        texts[1],
        "  ⎿  Running in the background (↓ to manage · ctrl+o to expand)"
    );
    assert_eq!(
        texts.len(),
        2,
        "no separate expand row on the backgrounded cell"
    );
}

#[test]
fn agent_durations_humanize_past_a_minute() {
    // 完成短句与完成通知都读 `6m 2s`，绝不是裸的 `362s`——凡是展示运行时
    // 的地方都走状态行的 format_elapsed（用户报告的修复）。
    use zeroth_model::types::AgentStatus;
    let mut entry = agent_entry("a1", "Count 1-100 with sleep", AgentStatus::Done);
    entry.secs = 362;
    let group = group_of(false, vec![entry]);
    let texts = plain_rows(&agent_group_lines(&group, 80));
    assert_eq!(texts[1], "  ⎿  Done (2 tool uses · 16.1k tokens · 6m 2s)");
    let notice = notice_of(
        "a1",
        "Count 1-100 with sleep",
        AgentStatus::Done,
        362,
        "",
        Vec::new(),
        false,
    );
    let texts = plain_rows(&agent_notice_lines(&notice, 100));
    assert_eq!(
        texts[0],
        "● Agent \"Count 1-100 with sleep\" finished · 6m 2s"
    );
}

#[test]
fn a_resume_notice_wears_the_system_notice_bullet() {
    // 用户把已结束的代理重新拉起来（docs/agents/agent-tools.md）：既不是
    // 答复也不是失败，所以既非绿也非红——用系统通知那种信息青色。
    let notice = notice_of(
        "a1",
        "Build the frontend",
        zeroth_model::types::AgentStatus::Failed,
        0,
        "",
        vec!["carry on".into()],
        true,
    );
    let lines = agent_notice_lines(&notice, 100);
    assert_eq!(
        plain(&lines[0]),
        "● Agent \"Build the frontend\" was resumed by user"
    );
    assert_eq!(
        lines[0].spans[0].style.fg,
        Some(crate::ui::theme::system_color())
    );
}

#[test]
fn a_multi_agent_tree_keeps_the_sticky_tool_activity() {
    let mut app = live_group(&[
        spec("a1", "Fetch Warsaw", false),
        spec("a2", "Write a game", false),
    ]);
    app.apply_agent_event(
        "a1",
        &tool_start(
            "Bash",
            "curl wttr.in/Warsaw",
            Some("Fetching Warsaw weather"),
        ),
    );
    for event in [
        tool_start("Write", "game.py", None),
        // 调用解决——活行留下（粘住，两次调用之间没有 `Working…`）。
        tool_end("Created game.py (10 lines)", true),
    ] {
        app.apply_agent_event("a2", &event);
    }
    let texts = plain_rows(&live_agent_group_lines(&app, 90));
    assert_eq!(texts[0], "● Running 2 agents… (ctrl+o to expand)");
    assert!(
        texts[2].ends_with("⎿  Bash: Fetching Warsaw weather"),
        "{}",
        texts[2]
    );
    // 调用没有描述 → 干净的 `Name: args` 形状。
    assert!(texts[4].ends_with("⎿  Write: game.py"), "{}", texts[4]);
}

#[test]
fn a_live_agent_groups_bullet_blinks_like_a_running_tool() {
    // 树的页头是这一回合“正在发生”的圆点，因此与运行中工具单元按同一时钟
    // 闪烁——混合回合里两者同屏，不能闪错拍（`docs/ui/tool-pulse.md`）：
    // 先显示静息灰，再藏进等宽空白里，页头文字因此从不移位。
    let mut app = live_group(&[
        spec("a1", "Fetch Warsaw", false),
        spec("a2", "Fetch Oslo", false),
    ]);
    let bullet = |app: &App| {
        let line = live_agent_group_lines(app, 90).swap_remove(0);
        (
            line.spans[0].content.to_string(),
            line.spans[0].style.fg,
            plain(&line),
        )
    };
    let (glyph, color, text) = bullet(&app);
    assert_eq!(glyph, TOOL_BULLET);
    assert_eq!(color, Some(tool_running_color()));
    assert!(text.starts_with("● Running 2 agents…"), "{text:?}");
    app.set_pulse(TOOL_PULSE_PERIOD / 2);
    let (glyph, color, text) = bullet(&app);
    assert_eq!(glyph, "  ", "the hidden half blanks the bullet");
    assert_eq!(
        color,
        Some(tool_running_color()),
        "the blank keeps the one grey"
    );
    assert!(text.starts_with("  Running 2 agents…"), "{text:?}");
}

#[test]
fn agent_cell_lines_expand_prompt_response_and_done() {
    use zeroth_model::types::AgentStatus;
    let group = group_of(
        false,
        vec![agent_entry("a1", "Fetch Warsaw", AgentStatus::Done)],
    );
    let texts = plain_rows(&agent_group_full_lines(&group, 100, &PathDisplay::VERBATIM));
    // id 挂在页头上：主代理用 id 指代代理（docs/agents/agent-tools.md），
    // 用户在这里才能对上号。
    assert_eq!(texts[0], "● Agent(Fetch Warsaw) · a1");
    assert_eq!(texts[1], "  ⎿  Prompt:");
    assert_eq!(texts[2], "       What is the weather in Fetch Warsaw?");
    assert!(texts.contains(&"     Bash(curl wttr.in)".to_string()));
    assert!(texts.contains(&"  ⎿  Response:".to_string()));
    assert!(texts.contains(&"       It is 19°C.".to_string()));
    assert!(
        texts
            .last()
            .unwrap()
            .contains("Done (2 tool uses · 16.1k tokens · 39s)")
    );
    // 被中断的代理改以裸的 Interrupted 页脚收尾。
    let mut stopped = group;
    stopped.agents[0].status = AgentStatus::Interrupted;
    let texts = plain_rows(&agent_group_full_lines(
        &stopped,
        100,
        &PathDisplay::VERBATIM,
    ));
    assert_eq!(texts.last().unwrap(), "  ⎿  Interrupted");
}

#[test]
fn the_transcript_expands_agent_groups_and_notices() {
    use zeroth_model::types::AgentStatus;
    let mut app = App::new();
    app.conversation
        .history
        .push(HistoryItem::AgentGroup(group_of(
            false,
            vec![agent_entry("a1", "Fetch Warsaw", AgentStatus::Done)],
        )));
    app.conversation
        .history
        .push(HistoryItem::AgentNotice(notice_of(
            "a1",
            "Fetch Warsaw",
            AgentStatus::Done,
            35,
            "19°C",
            Vec::new(),
            false,
        )));
    let texts = plain_rows(&transcript_lines(&app, 100));
    assert!(texts.contains(&"● Agent(Fetch Warsaw) · a1".to_string()));
    assert!(
        texts
            .iter()
            .any(|t| t == "● Agent \"Fetch Warsaw\" finished · 35s")
    );
}

#[test]
fn the_footer_roster_lists_main_and_the_agents() {
    let mut app = App::new();
    app.begin_stream();
    app.start_agent_group(
        false,
        &[zeroth_model::events::AgentSpec {
            description: "Fetch current weather and time in Warsaw".into(),
            agent_type: "general-purpose".into(),
            id: "a1".into(),
            prompt: "warsaw?".into(),
            background: false,
            arguments: None,
            call_id: None,
        }],
    );
    app.set_agent_runtime("a1", Duration::from_secs(48));
    assert_eq!(agent_list_rows(&app), 3, "blank + main + one agent");
    let texts = plain_rows(&agent_list_lines(&app, 100));
    assert_eq!(texts[0], "");
    assert_eq!(texts[1], "  ● main");
    assert!(
        texts[2].starts_with("  ◯ general-purpose  Fetch current weather and time in Warsaw"),
        "{}",
        texts[2]
    );
    assert!(texts[2].ends_with(" 48s"), "{}", texts[2]);
    // 窄宽度截断描述，绝不截断尾部的时长。
    let narrow = plain_rows(&agent_list_lines(&app, 46));
    assert!(narrow[2].contains('…'), "{}", narrow[2]);
    assert!(narrow[2].ends_with(" 48s"), "{}", narrow[2]);
}

#[test]
fn the_agent_view_swaps_the_strip_to_the_agents_stream() {
    let mut app = App::new();
    app.set_session_info("dummy_model_name", "~/repo");
    app.begin_stream();
    app.start_agent_group(
        false,
        &[zeroth_model::events::AgentSpec {
            description: "Fetch Warsaw".into(),
            agent_type: "general-purpose".into(),
            id: "a1".into(),
            prompt: "warsaw?".into(),
            background: false,
            arguments: None,
            call_id: None,
        }],
    );
    app.apply_agent_event("a1", &tool_start("Bash", "curl wttr.in", None));
    app.open_agent_view("a1");
    // 预览预览的是**代理的**运行中工具，不是主组。
    let area = Rect::new(0, 0, 80, 24);
    let mut buf = Buffer::empty(area);
    render_live(area, &mut buf, &app);
    let all: String = (0..24).map(|y| row(&buf, y, 80) + "\n").collect();
    assert!(all.contains("Bash(curl wttr.in)"), "{all}");
    // 标签**嵌在**顶部分隔线里——`─ Fetch Warsaw ─`，文字之后留一格再续上
    // 分隔线，读起来是框的一部分而不是挂在末尾（docs/agents/agent-tool.md）。
    let rule_row = (0..24)
        .map(|y| row(&buf, y, 80))
        .find(|r| r.contains("Fetch Warsaw") && r.contains('─'))
        .expect("the box rule carries the label");
    assert!(
        rule_row.trim_end().ends_with("─ Fetch Warsaw ─"),
        "the rule closes after the label: {rule_row}"
    );
    assert!(
        all.contains("  ● general-purpose"),
        "the roster's filled bullet marks the viewed agent: {all}"
    );
    assert!(
        all.contains("  ◯ main"),
        "main demotes to the dim ring while an agent view is open: {all}"
    );
}

#[test]
fn the_roster_highlight_follows_the_viewed_session_and_the_marker_the_selection() {
    // 用户报告的修复（docs/agents/agent-tool.md）：实心 `●` 与亮行标的是
    // **正在看的会话**——进入某个代理的会话视图后，高亮落在那个代理身上，
    // 不落在 `main` 上——而 `❯` 只属于当前 ↑/↓ 选择，Enter/Esc 把按键交还
    // 输入框时它就离开。
    let mut app = live_group(&[spec("a1", "Count 1 to 100 with 1 second sleep", false)]);
    // 主会话在视图中：`● main` 白色粗体，代理行是压暗的 `◯`，且——没有
    // 活动选择时——任何地方都没有 `❯`。
    let texts = plain_rows(&agent_list_lines(&app, 100));
    assert_eq!(texts[1], "  ● main");
    assert!(texts[2].starts_with("  ◯ general-purpose"), "{}", texts[2]);
    assert!(
        !texts.iter().any(|t| t.contains('❯')),
        "no selection marker at rest: {texts:?}"
    );
    // 进入代理的会话视图，高亮随之移动。
    app.open_agent_view("a1");
    let lines = agent_list_lines(&app, 100);
    let texts = plain_rows(&lines);
    assert_eq!(texts[1], "  ◯ main", "main loses the filled bullet");
    assert!(
        texts[2].starts_with("  ● general-purpose"),
        "the viewed agent gains it: {}",
        texts[2]
    );
    assert!(
        !texts.iter().any(|t| t.contains('❯')),
        "entering the view returns the keys to the composer — the ❯ leaves \
         with the selection: {texts:?}"
    );
    // 被查看的行是亮的；main 压暗。
    assert_eq!(lines[1].spans[1].style.fg, Some(tool_dim_color()));
    assert_eq!(lines[2].spans[1].style.fg, Some(tool_output_color()));
    // 活动的 ↓ 选择仍会在选中行上显示 `❯`（以及青色）——视图内第一次 ↓ 正好
    // 落在被查看的代理上（记住的选择），第二次 ↓ 已无处可去。
    use zeroth_model::input::{KeyCode, KeyEvent, KeyModifiers};
    app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    assert_eq!(app.agent_selection(), Some(1));
    let texts = plain_rows(&agent_list_lines(&app, 100));
    assert!(texts[2].starts_with("❯ ● general-purpose"), "{}", texts[2]);
}

#[test]
fn a_finished_roster_rows_bullet_is_green_for_its_linger() {
    // 停留窗口（docs/agents/agent-tool.md）是为了让人**读得到**这一行——
    // 已结束代理的 `◯` 在等扫动走完期间穿工具绿（被中止则红），且绿色
    // 压过选择色。
    let mut app = live_group(&[spec("a1", "Fetch Warsaw", false)]);
    app.apply_agent_event(
        "a1",
        &zeroth_model::events::StreamEvent::Chunk("19°C".into()),
    );
    app.apply_agent_event("a1", &zeroth_model::events::StreamEvent::StreamDone);
    let lines = agent_list_lines(&app, 100);
    assert!(plain(&lines[2]).starts_with("  ◯ general-purpose"));
    assert_eq!(
        lines[2].spans[1].style.fg,
        Some(tool_ok_color()),
        "a done agent's bullet turns green"
    );
    // 选中该行时，圆点仍保留裁决色。
    use zeroth_model::input::{KeyCode, KeyEvent, KeyModifiers};
    app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    let lines = agent_list_lines(&app, 100);
    assert!(plain(&lines[2]).starts_with("❯ ◯ general-purpose"));
    assert_eq!(lines[2].spans[1].style.fg, Some(tool_ok_color()));
    // 被 x 停掉的兄弟改穿失败红。
    let mut app = live_group(&[spec("a1", "Fetch Warsaw", false)]);
    assert!(matches!(
        app.stop_agent("a1"),
        Some(zeroth_model::types::AgentStop::Stopped(_))
    ));
    let lines = agent_list_lines(&app, 100);
    assert_eq!(
        lines[2].spans[1].style.fg,
        Some(tool_fail_color()),
        "a stopped agent's bullet turns red"
    );
}

// ===== Agent 工具的单元与名册（docs/agents/agent-tool.md） =====

fn agent_entry(
    id: &str,
    desc: &str,
    status: zeroth_model::types::AgentStatus,
) -> zeroth_model::types::AgentGroupEntry {
    zeroth_model::types::AgentGroupEntry {
        description: desc.to_string(),
        agent_type: "general-purpose".to_string(),
        id: id.to_string(),
        status,
        prompt: format!("What is the weather in {desc}?"),
        tokens: 16_100,
        tool_uses: 2,
        secs: 39,
        output: "It is 19°C.".to_string(),
        result: "It is 19°C.".to_string(),
        tool_headers: vec!["Bash(curl wttr.in)".to_string()],
        arguments: None,
        call_id: None,
        position: None,
    }
}

// ===== 代理会话视图的流式条带（docs/agents/agent-view-streaming.md） =====

/// 代理 `a1` 在自己的会话视图里、正回复 `text` 的应用。
fn streaming_agent_view(text: &str) -> App {
    let mut app = live_group(&[spec("a1", "Table demo", false)]);
    app.apply_agent_event(
        "a1",
        &zeroth_model::events::StreamEvent::Chunk(text.to_string()),
    );
    app.open_agent_view("a1");
    app
}

/// 流到一半的 markdown 表格——用户报告的那个场景。
const FORMING_TABLE: &str = "\
| Language | Year | Typing |
|----------|------|--------|
| Python | 1991 | Dynamic |
| Rust | 2010 | Static |
| Go";

#[test]
fn an_agent_views_strip_previews_the_rows_its_commits_withheld() {
    // 报告的 bug（docs/agents/agent-view-streaming.md）：视图的提交走
    // `StreamRender`，而它把一张成形的表格**整块**扣住——所以条带必须显示
    // 这一整块，而不是批量渲染恰好停住的那一行。`committed ++ preview` 就是
    // 回复，在这个视图里与主视图完全一致（CLAUDE.md 不变量 2）。
    let width = 44;
    let mut app = streaming_agent_view(FORMING_TABLE);
    let text = app
        .agent("a1")
        .and_then(|run| run.streaming.clone())
        .expect("the agent is mid-reply");

    let mut render = StreamRender::new();
    let committed = render.commit(&text, width);
    let preview = render.preview(&text, width, 20);
    assert!(
        committed.is_empty(),
        "the open table is withheld whole: {committed:?}"
    );
    assert!(preview.len() > 1, "the forming grid is many rows");

    // 边界每帧注入的内容，好让条带预留它即将绘制的行
    //（`App::set_stream_preview_rows`）。
    app.set_stream_preview_rows(u16::try_from(preview.len()).unwrap());
    let lines = preview_lines(&app, width, Some(&preview), preview_rows(&app, width));
    let texts = plain_rows(&lines);
    assert_eq!(lines.len(), preview.len(), "the whole frontier: {texts:?}");
    // 此前发布的行为钉作对照：批量渲染回退只留一行——表格的收尾边框——
    // 于是它上面的每一行在屏幕上都不存在。
    assert_eq!(
        preview_lines(&app, width, None, preview_rows(&app, width)).len(),
        1,
        "the fallback is the old one-row render"
    );
    assert!(
        texts.iter().any(|t| t.contains("Python")),
        "the grid's rows show, not just its border: {texts:?}"
    );
    // ……而且条带预留的正是它绘制的行数（那条 debug_assert）。
    app_with_injected_rows(app, preview.len(), width);
}

/// `preview_rows` 对被查看的代理必须报告注入的计数，和主会话一样——单独
/// 拆出来，断言只写一次。
fn app_with_injected_rows(mut app: App, rows: usize, width: u16) {
    app.set_stream_preview_rows(u16::try_from(rows).unwrap());
    assert_eq!(usize::from(preview_rows(&app, width)), rows);
}

#[test]
fn an_agent_views_running_command_tails_its_streamed_output() {
    // 与主视图对齐（docs/ui/tool-streaming.md）：子代理运行中的 `bash` 调用
    // 在条带里跟随输出——最新的行加上 `+N lines (Ns)` 页脚——而不是朴素的
    // `⎿ Running…` 预览。
    use zeroth_model::events::StreamEvent;
    let mut app = live_group(&[spec("a1", "Ping", false)]);
    app.apply_agent_event("a1", &tool_start("Bash", "ping -c 10 x", None));
    for i in 1..=9 {
        app.apply_agent_event(
            "a1",
            &StreamEvent::ToolOutput {
                chunk: format!("line {i}\n"),
                call_id: None,
            },
        );
    }
    // 页脚的 `(Ns)` 是**命令自己**的时钟——像思考阶段一样按代理注入
    //（`set_agent_command_elapsed`）——绝不是代理的整个运行时长（那是它
    // 状态行显示的）：代理在一分钟后才发起的调用，以前会从
    // `+N lines (60s)` 开场。
    app.set_agent_runtime("a1", Duration::from_secs(60));
    app.set_agent_command_elapsed("a1", Duration::from_secs(9));
    app.open_agent_view("a1");
    let lines = preview_lines(&app, 60, None, preview_rows(&app, 60));
    let all: String = lines.iter().map(|l| plain(l) + "\n").collect();
    assert!(all.contains("line 9"), "the newest line tails: {all:?}");
    assert!(!all.contains("line 4"), "older lines are hidden: {all:?}");
    assert!(
        all.contains("+5 lines (9s · wait 2m)"),
        "the footer counts the command's own runtime, against its timeout: {all:?}"
    );
    assert_eq!(usize::from(preview_rows(&app, 60)), lines.len());
    let run = app.agent("a1").expect("listed");
    assert_eq!(
        agent_view_status(run).elapsed,
        Duration::from_secs(60),
        "the status line still carries the agent's runtime"
    );
}

/// 代理会话视图的状态行在 `id` 上穿的动词对。
fn agent_view_verbs(app: &App, id: &str) -> (&'static str, &'static str) {
    let status = agent_view_status(app.agent(id).expect("listed"));
    (status.verb, status.done_verb)
}

/// 代理最近一次结算记录在它自己 transcript 上的摘要。
fn agent_summary(app: &App, id: &str) -> zeroth_model::status::TurnSummary {
    match app.agent(id).expect("listed").history.last() {
        Some(HistoryItem::Summary(summary)) => summary.clone(),
        other => panic!("the settle records a summary: {other:?}"),
    }
}

#[test]
fn an_agent_views_status_verb_rotates_with_its_runtime() {
    // 会话视图的状态行按代理自己的时钟轮换动词——主状态行的规则
    //（docs/ui/status-indicator.md）。
    let mut app = live_group(&[spec("a1", "Rotate", false)]);
    assert_eq!(
        agent_view_verbs(&app, "a1"),
        ("Working", "Worked"),
        "an agent opens on the first verb"
    );
    app.set_agent_runtime("a1", Duration::from_millis(29_999));
    assert_eq!(agent_view_verbs(&app, "a1").0, "Working");
    app.set_agent_runtime("a1", Duration::from_secs(30));
    assert_eq!(agent_view_verbs(&app, "a1"), ("Generating", "Generated"));
}

#[test]
fn an_agent_turns_summary_names_the_verb_its_view_wore() {
    use zeroth_model::events::StreamEvent;
    let mut app = live_group(&[spec("a1", "Rotate", false)]);
    app.set_agent_runtime("a1", Duration::from_secs(45)); // `Generating…`
    app.apply_agent_event("a1", &StreamEvent::Chunk("It is 19°C.".into()));
    app.apply_agent_event("a1", &StreamEvent::StreamDone);
    let summary = agent_summary(&app, "a1");
    assert_eq!(
        summary.verb, "Generated",
        "the line last said `Generating…`"
    );
    assert_eq!(summary.secs, 45);
}

#[test]
fn an_events_runtime_freeze_never_moves_the_agents_verb() {
    // 边界在每个事件落地时钉住运行时，于是结算记录精确的耗时——但只有画
    // 出来的帧才会移动动词：一个在轮换点之后几毫秒结束、期间没画过帧的
    // 回合，记的仍是它视图显示过的动词。
    use zeroth_model::events::StreamEvent;
    let mut app = live_group(&[spec("a1", "Rotate", false)]);
    app.set_agent_runtime("a1", Duration::from_millis(29_990)); // the last frame
    app.freeze_agent_runtime("a1", Duration::from_millis(30_010)); // StreamDone lands
    app.apply_agent_event("a1", &StreamEvent::StreamDone);
    let summary = agent_summary(&app, "a1");
    assert_eq!(
        summary.verb, "Worked",
        "the view never showed `Generating…`"
    );
    assert_eq!(
        summary.secs, 30,
        "the settle still records its exact elapsed"
    );
}

#[test]
fn an_agents_chat_continuation_opens_on_the_verb_after_the_last_one_shown() {
    use zeroth_model::events::StreamEvent;
    let mut app = live_group(&[spec("a1", "Rotate", false)]);
    app.set_agent_runtime("a1", Duration::from_secs(45));
    app.apply_agent_event("a1", &StreamEvent::StreamDone);
    app.agent_chat("a1", "and in Manila?");
    assert_eq!(
        agent_view_verbs(&app, "a1").0,
        "Pondering",
        "never the verb the summary above it just named"
    );
}

#[test]
fn an_agent_views_strip_previews_its_thinking_block() {
    // 带推理的子代理显示与主视图相同的实时 `● Thinking…` 块，状态行也说
    // `Thinking for Ns`（docs/ui/thinking-stream.md、
    // docs/agents/agent-view-streaming.md）。
    use zeroth_model::events::StreamEvent;
    let mut app = live_group(&[spec("a1", "Think", false)]);
    app.begin_agent_reasoning("a1");
    app.apply_agent_event("a1", &StreamEvent::ThinkingChunk("weighing options".into()));
    app.set_agent_thinking("a1", Duration::from_secs(3));
    app.open_agent_view("a1");
    let lines = preview_lines(&app, 60, None, preview_rows(&app, 60));
    let texts = plain_rows(&lines);
    assert!(texts[0].starts_with("● Thinking…"), "{texts:?}");
    assert!(
        !texts.iter().any(|t| t.contains("weighing options")),
        "运行中的思考块只占标题一行，正文留给 Ctrl+O：{texts:?}"
    );
    assert_eq!(usize::from(preview_rows(&app, 60)), lines.len());
    let run = app.agent("a1").expect("listed");
    assert_eq!(
        agent_view_status(run).thinking,
        Some(Duration::from_secs(3)),
        "the strip's status carries the phase's elapsed"
    );
}

#[test]
fn an_agent_views_status_carries_its_lost_connection() {
    // 会话视图合成的状态由这次运行构建，所以等待会像主回合一样显示在这里
    //（docs/providers/offline.md）。
    let mut app = live_group(&[spec("a1", "Fetch Warsaw", false)]);
    app.set_agent_runtime("a1", Duration::from_secs(9));
    app.apply_agent_event(
        "a1",
        &zeroth_model::events::StreamEvent::Offline {
            attempts: 4,
            host: "api.venice.ai".into(),
        },
    );
    let run = app.agent("a1").expect("listed");
    let status = agent_view_status(run);
    assert_eq!(status.offline, run.offline);
    assert_eq!(
        status.offline.as_ref().map(|o| (o.attempts, o.began)),
        Some((4, Duration::from_secs(9)))
    );
}

/// 三条并行 `Bash` 调用组成的批次。
fn three_call_batch() -> zeroth_model::events::StreamEvent {
    zeroth_model::events::StreamEvent::ToolBatch(vec![
        zeroth_model::events::ToolCallSummary {
            args: "echo AAA".into(),
            call_id: None,
            name: "Bash".into(),
        },
        zeroth_model::events::ToolCallSummary {
            args: "echo BBB".into(),
            call_id: None,
            name: "Bash".into(),
        },
        zeroth_model::events::ToolCallSummary {
            args: "echo CCC".into(),
            call_id: None,
            name: "Bash".into(),
        },
    ])
}

#[test]
fn an_agent_views_strip_shows_every_waiting_sibling_of_a_parallel_batch() {
    // 主条带把并行批次画成运行中的调用压着每个压暗的 `⎿ Waiting…` 兄弟，
    // 之间留空行（docs/tools/parallel-tools.md）。代理会话视图只是把同一
    // 画面套在代理自己的队列上：它的 `ToolBatch` 填 `AgentRun::tool_queue`，
    // 与主回合填 `App::tool_queue` 完全一样，`agent_view_preview_lines`
    // 经共享的 `live_call_lines` 遍历它。
    let mut app = live_group(&[spec("a1", "Parallel demo", false)]);
    app.apply_agent_event("a1", &three_call_batch());
    app.open_agent_view("a1");
    let width = 60;
    let lines = plain_rows(&preview_lines(&app, width, None, preview_rows(&app, width)));
    assert_eq!(
        lines,
        vec![
            "● Bash(echo AAA)".to_string(),
            "  ⎿  Waiting…".to_string(),
            String::new(),
            "● Bash(echo BBB)".to_string(),
            "  ⎿  Waiting…".to_string(),
            String::new(),
            "● Bash(echo CCC)".to_string(),
            "  ⎿  Waiting…".to_string(),
        ],
        "the whole batch previews, blank-separated"
    );
    // 预留的行与实际绘制的行必须一致（条带的 `debug_assert`），代理分支
    // 与主分支都一样。
    assert_eq!(
        usize::from(preview_rows(&app, width)),
        lines.len(),
        "preview_rows sizes from the same walk"
    );
}

#[test]
fn an_agent_views_running_call_leads_its_waiting_siblings() {
    // 代理内部的顺序执行，与主视图完全一致：只有队首的调用会运行，其余
    // 继续等待。
    let mut app = live_group(&[spec("a1", "Parallel demo", false)]);
    app.apply_agent_event(
        "a1",
        &zeroth_model::events::StreamEvent::ToolBatch(vec![
            zeroth_model::events::ToolCallSummary {
                args: "echo AAA".into(),
                call_id: None,
                name: "Bash".into(),
            },
            zeroth_model::events::ToolCallSummary {
                args: "notes.md".into(),
                call_id: None,
                name: "Read".into(),
            },
        ]),
    );
    app.apply_agent_event("a1", &tool_start("Bash", "echo AAA", None));
    app.open_agent_view("a1");
    let lines = plain_rows(&preview_lines(&app, 60, None, preview_rows(&app, 60)));
    assert_eq!(lines[0], "● Bash(echo AAA)");
    // 代理运行中的命令带着与主条带相同的时钟短句——这里是零，因为没注入
    // 逐代理的命令时钟——并对着它运行的超时
    //（docs/ui/tool-streaming.md）。
    assert_eq!(lines[1], "  ⎿  Running… (0s · wait 2m)", "{lines:?}");
    assert_eq!(lines[3], "● Read(notes.md)");
    assert_eq!(lines[4], "  ⎿  Waiting…", "{lines:?}");
}

#[test]
fn an_agents_ctrl_o_cell_lists_only_the_calls_it_ran() {
    // 单元的 `tool_headers` 自身不带状态（`docs/agents/agent-tool.md`：
    // “the nested tool headers the agent ran”），所以尚未开始的
    // `⎿ Waiting…` 兄弟若列进去，读起来就像代理运行过它——而它可能永远
    // 不会运行。运行中的调用仍算数：它此刻在做什么，也是它做过的事的一
    // 部分。
    let mut app = live_group(&[spec("a1", "Batch demo", false)]);
    app.apply_agent_event(
        "a1",
        &zeroth_model::events::StreamEvent::ToolBatch(vec![
            zeroth_model::events::ToolCallSummary {
                args: "echo running".to_string(),
                call_id: None,
                name: "Bash".to_string(),
            },
            zeroth_model::events::ToolCallSummary {
                args: "echo waiting".to_string(),
                call_id: None,
                name: "Bash".to_string(),
            },
        ]),
    );
    app.apply_agent_event("a1", &tool_start("Bash", "echo running", None));
    let run = app.agent("a1").expect("the roster entry");
    let cell = crate::ui::agent::AgentCellView::of_run(run);
    assert_eq!(
        cell.tool_headers,
        vec!["Bash(echo running)".to_string()],
        "only the running call is listed"
    );
}

#[test]
fn a_long_agent_description_is_clipped_so_the_composer_rule_survives() {
    // 报告的 bug：啰嗦的 `description` 占满整条顶部分隔线，而 ratatui 右
    // 对齐的标题会把过宽的行从**左端**滑出去，于是框读起来像一句话加一个
    // 孤零零的 `─`——描述的头部没了，分隔线也全没了。标签现在最多裁到
    // 分隔线的一半，并以 `…` 收尾（docs/agents/agent-tool.md）。
    let mut app = App::new();
    app.set_session_info("dummy_model_name", "~/repo");
    app.begin_stream();
    app.start_agent_group(
        false,
        &[zeroth_model::events::AgentSpec {
            description: "An agent tasked with confirming its status and \
                          acknowledging the requested description length"
                .into(),
            agent_type: "general-purpose".into(),
            id: "a1".into(),
            background: false,
            prompt: "status?".into(),
            arguments: None,
            call_id: None,
        }],
    );
    app.open_agent_view("a1");
    let area = Rect::new(0, 0, 76, 24);
    let mut buf = Buffer::empty(area);
    render_live(area, &mut buf, &app);
    // 输入框的顶部分隔线就是 `❯` 提示正上方那一行。
    let rows: Vec<String> = (0..24).map(|y| row(&buf, y, 76)).collect();
    let prompt = rows
        .iter()
        .position(|r| r.starts_with('❯'))
        .expect("the composer prompt");
    // 76 列分隔线的一半仍是分隔线；标签保留描述的**头部**，以 `…` 收尾，
    // 尾部的分隔线也仍把框关好。
    assert_eq!(
        rows[prompt - 1].trim_end(),
        format!("{} An agent tasked with confirming it… ─", "─".repeat(38))
    );
}

#[test]
fn the_composer_label_keeps_a_short_description_whole_and_gives_up_on_a_narrow_rule() {
    use crate::ui::agent::agent_view_rule_label;
    let long = "An agent tasked with confirming its status and acknowledging \
                the requested description length";
    // 预算之内不裁——普通情况，为了分隔线补上两侧空格。
    assert_eq!(
        agent_view_rule_label("Fetch Warsaw", 80).as_deref(),
        Some(" Fetch Warsaw ")
    );
    // 宽到放得下整句的分隔线就显示整句。
    assert_eq!(
        agent_view_rule_label(long, 400).as_deref(),
        Some(format!(" {long} ").as_str())
    );
    // 超出预算就保留**头部**（代理存在的理由），以 `…` 收尾，而整个标签
    // ——连同两侧补白与尾部分隔线——在每种宽度下都留在分隔线的一半以内。
    for width in [12u16, 24, 40, 60, 76, 80] {
        let label = agent_view_rule_label(long, width).expect("wide enough for a label");
        assert!(
            long.starts_with(label.trim().trim_end_matches('…')),
            "clipped from the end at {width}: {label:?}"
        );
        assert!(
            label.ends_with("… "),
            "the cut is marked at {width}: {label:?}"
        );
        assert!(
            cols(&label) + cols("─") <= usize::from(width) / 2,
            "at most half the rule at {width}: {label:?}"
        );
    }
    // 放不下标记**和**它旁边一个真字符的分隔线干脆不显示标签：孤零零的
    // ` … ─` 什么也指代不了，框比提示更值钱。
    assert_eq!(agent_view_rule_label(long, 9), None);
    assert_eq!(agent_view_rule_label(long, 8), None);
    assert_eq!(agent_view_rule_label(long, 6), None);
    assert_eq!(agent_view_rule_label(long, 0), None);
    // ……但**塞得下**的描述在那个宽度依然显示：要留空间的是标记，没东西
    // 可裁时也就不必花这份空间（宽度 8 → 一列的预算）。
    assert_eq!(agent_view_rule_label("x", 8).as_deref(), Some(" x "));
}

#[test]
fn the_composer_label_is_a_lit_chip_in_the_themes_accent() {
    // 用户点名要的填充：代理会话视图顶部分隔线上的 `── Greet user ─` 标签
    // 做成**色片**——主题强调色垫底、压着 on-accent 的墨色，和 ↓ 聚焦的
    // 页脚色片同一身装扮——于是“输入框正在喂哪个对话”这一行一眼可读，而
    // 不是压在压暗分隔线里的压暗文字。填充只盖标签自己的两侧补白：与前方
    // 分隔线、后方尾部分隔线都不相干，它们保留边框色、不铺底色
    //（docs/agents/agent-tool.md）。
    use crate::ui::palette::{palette_of, with_theme};
    use crate::ui::theme::{agent_view_label_bg, agent_view_label_fg, border_color};
    use zeroth_app::app::Theme;
    let mut app = App::new();
    app.set_session_info("dummy_model_name", "~/repo");
    app.begin_stream();
    app.start_agent_group(false, &[spec("a1", "Greet user", false)]);
    app.open_agent_view("a1");
    let area = Rect::new(0, 0, 76, 24);
    let render = |buf: &mut Buffer| {
        render_live(area, buf, &app);
        let rows: Vec<String> = (0..24).map(|y| row(buf, y, 76)).collect();
        let prompt = rows
            .iter()
            .position(|r| r.starts_with('❯'))
            .expect("the composer prompt");
        let y = u16::try_from(prompt - 1).expect("a small row");
        assert_eq!(
            rows[usize::from(y)].trim_end(),
            format!("{} Greet user ─", "─".repeat(63)),
            "the row's text is what it always was"
        );
        y
    };
    let mut buf = Buffer::empty(area);
    let y = render(&mut buf);
    // 63 格分隔线、12 列的 ` Greet user ` 标签、尾部分隔线。
    for x in 63..75u16 {
        let cell = &buf[(x, y)];
        assert_eq!(cell.bg, agent_view_label_bg(), "the fill at {x}: {cell:?}");
        assert_eq!(cell.fg, agent_view_label_fg(), "the ink at {x}: {cell:?}");
    }
    for x in (0..63u16).chain(75..76) {
        let cell = &buf[(x, y)];
        assert_eq!(cell.symbol(), "─", "a rule cell at {x}");
        assert_eq!(cell.fg, border_color(), "the rule's colour at {x}");
        assert_eq!(cell.bg, Color::Reset, "no fill outside the label at {x}");
    }
    // 色片属于**当前生效**的主题——这里是 Mocha 的 crust 上垫 sky——且目录
    // 里每个主题一旦生效都从自己的表取色，ANSI 的具名青黑也不例外，墨色
    // 永远不是填充色：自带颜色的色片会是无视主题的颜色。
    let mocha = palette_of(Theme::Zeroth);
    assert_eq!(buf[(63, y)].bg, mocha.accent);
    assert_eq!(buf[(63, y)].fg, mocha.on_accent);
    for theme in Theme::ALL {
        with_theme(theme, || {
            let mut buf = Buffer::empty(area);
            let y = render(&mut buf);
            let p = palette_of(theme);
            let cell = &buf[(63, y)];
            assert_eq!(cell.bg, p.accent, "{theme:?}: the fill is the accent");
            assert_eq!(cell.fg, p.on_accent, "{theme:?}: the ink is on_accent");
            assert_ne!(cell.fg, cell.bg, "{theme:?}: the ink must show on the fill");
            assert_eq!(
                buf[(62, y)].bg,
                Color::Reset,
                "{theme:?}: the rule stays bare"
            );
        });
    }
}

// ===== 代理界面上的文件工具路径显示（docs/tools/tools.md） =====

/// 示例的会话策略：在 `~/Codes/tests` 启动。
fn session_paths() -> PathDisplay {
    PathDisplay::new(
        "/home/devuser/Codes/tests",
        Some(std::path::PathBuf::from("/home/devuser")),
    )
}

#[test]
fn a_live_agents_file_activity_row_shortens_its_path() {
    // 粘住的 `Write: {path}` 行按单元页头同一条规则读——`~/hello.py`，
    // 绝不是记录里的 `/home/devuser/…`——独自的单元与每一棵树行都一样。
    // 运行自己的 `last_activity` 保留原样路径。
    let mut app = App::new();
    app.set_path_display(session_paths());
    app.begin_stream();
    app.start_agent_group(false, &[spec("a1", "Write the notes", false)]);
    app.apply_agent_event("a1", &tool_start("Write", "/home/devuser/hello.py", None));
    let texts = plain_rows(&live_agent_group_lines(&app, 80));
    assert_eq!(texts[1], "  ⎿  Write: ~/hello.py", "{texts:?}");
    assert_eq!(
        app.agent("a1").unwrap().activity(),
        "Write: /home/devuser/hello.py",
        "the record keeps the absolute path"
    );

    let mut app = App::new();
    app.set_path_display(session_paths());
    app.begin_stream();
    app.start_agent_group(
        false,
        &[
            spec("a1", "Write the notes", false),
            spec("a2", "Check the tests", false),
        ],
    );
    app.apply_agent_event(
        "a1",
        &tool_start("Read", "/home/devuser/Codes/tests/src/app.rs", None),
    );
    // bash 的描述是散文，不是路径——即使提到路径也不动它。
    app.apply_agent_event(
        "a2",
        &tool_start(
            "Bash",
            "cat /home/devuser/Codes/tests/x",
            Some("Reading /home/devuser/Codes/tests/x"),
        ),
    );
    let texts = plain_rows(&live_agent_group_lines(&app, 100));
    assert!(
        texts.iter().any(|t| t.contains("Read: src/app.rs")),
        "the tree row shortens the read's path: {texts:?}"
    );
    assert!(
        texts
            .iter()
            .any(|t| t.contains("Bash: Reading /home/devuser/Codes/tests/x")),
        "a description passes through: {texts:?}"
    );
}

#[test]
fn the_transcripts_nested_agent_headers_shorten_their_paths() {
    // Ctrl+O 展开会把代理跑过的嵌套调用列成 `Name(args)` 页头：文件工具的
    // 像主 transcript 的单元页头一样缩短，其余工具保持记录原样。
    let entry = zeroth_model::types::AgentGroupEntry {
        id: "a1".to_string(),
        description: "Write the notes".to_string(),
        agent_type: "general-purpose".to_string(),
        prompt: "Write the notes".to_string(),
        status: zeroth_model::types::AgentStatus::Done,
        tokens: 1_000,
        tool_uses: 3,
        secs: 9,
        result: "Done.".to_string(),
        output: "Done.".to_string(),
        tool_headers: vec![
            "Write(/home/devuser/Codes/tests/notes.md)".to_string(),
            "Edit(/home/devuser/notes.md)".to_string(),
            "Bash(cat /home/devuser/Codes/tests/notes.md)".to_string(),
        ],
        arguments: None,
        call_id: None,
        position: None,
    };
    let texts = plain_rows(&agent_cell_lines(
        &AgentCellView::of_entry(&entry, false),
        80,
        &session_paths(),
    ));
    assert!(
        texts.iter().any(|t| t.trim() == "Write(notes.md)"),
        "{texts:?}"
    );
    assert!(
        texts.iter().any(|t| t.trim() == "Edit(~/notes.md)"),
        "{texts:?}"
    );
    assert!(
        texts
            .iter()
            .any(|t| t.trim() == "Bash(cat /home/devuser/Codes/tests/notes.md)"),
        "{texts:?}"
    );
    // 原样策略精确渲染记录。
    let texts = plain_rows(&agent_cell_lines(
        &AgentCellView::of_entry(&entry, false),
        80,
        &PathDisplay::VERBATIM,
    ));
    assert!(
        texts
            .iter()
            .any(|t| t.trim() == "Write(/home/devuser/Codes/tests/notes.md)"),
        "{texts:?}"
    );
}

#[test]
fn a_live_agent_cells_nested_headers_shorten_from_the_record() {
    // transcript 尾部用代理自己的工具调用构建实时单元——记录，而不是格式化
    // 好的字符串——并按会话规则显示文件工具的路径，和已提交的条目一致。
    let mut app = App::new();
    app.set_path_display(session_paths());
    app.begin_stream();
    app.start_agent_group(false, &[spec("a1", "Write the notes", false)]);
    app.apply_agent_event("a1", &tool_start("Write", "/home/devuser/notes.md", None));
    app.apply_agent_event("a1", &tool_end("Wrote 1 line to ../../notes.md\n1 x", true));
    app.apply_agent_event(
        "a1",
        &tool_start("Read", "/home/devuser/Codes/tests/a.rs", None),
    );
    let run = app.agent("a1").expect("the run is on the roster");
    let texts = plain_rows(&agent_cell_lines(
        &AgentCellView::of_run(run),
        80,
        app.path_display(),
    ));
    assert!(
        texts.iter().any(|t| t.trim() == "Write(~/notes.md)"),
        "{texts:?}"
    );
    assert!(
        texts.iter().any(|t| t.trim() == "Read(a.rs)"),
        "the running call too: {texts:?}"
    );
}

#[test]
fn an_agent_views_strip_streams_the_subagents_write_like_the_main_one() {
    // 与主视图对齐（docs/ui/write-streaming.md）：子代理的文件写进它会话
    // 视图里的单元，走同一个构建器。
    use zeroth_model::events::{StreamEvent, ToolCallFragment};
    let mut app = live_group(&[spec("a1", "Scaffold", false)]);
    app.apply_agent_event(
        "a1",
        &StreamEvent::ToolCallDelta(ToolCallFragment {
            index: 0,
            name: "write".to_string(),
            arguments: r#"{"path":"a.py","content":"one\ntwo"#.to_string(),
        }),
    );
    app.open_agent_view("a1");
    let rows = preview_rows(&app, 60);
    let lines = preview_lines(&app, 60, None, rows);
    assert_eq!(usize::from(rows), lines.len(), "the count is the paint");
    assert_eq!(
        plain_rows(&lines),
        [
            "● Write(a.py)",
            "  ⎿  Writing 2 lines…",
            "      1 one",
            "      2 two",
        ]
    );
}
