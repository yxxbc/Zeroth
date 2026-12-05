//! The `Agent` tool's roster, groups, and notices (`docs/agents/agent-tool.md`).

use super::*;

use AgentStatus;

/// 一条已结算的 agent 调用结果。
fn call_done(id: impl Into<String>, output: impl Into<String>, ok: bool) -> AgentCallDone {
    AgentCallDone {
        id: id.into(),
        output: output.into(),
        ok,
    }
}

/// 开一个回合并挂上前台测试组。
fn foreground_group() -> App {
    let mut state = App::new();
    state.begin_stream();
    state.start_agent_group(false, &agent_specs(false));
    state
}

/// 后台测试组：先拿到启动结果，成员留到各自结算。
fn background_agents() -> App {
    let mut state = App::new();
    state.begin_stream();
    state.start_agent_group(true, &agent_specs(true));
    state.finish_agent_group(
        true,
        &[
            call_done("a1", "launched a1", true),
            call_done("a2", "launched a2", true),
        ],
    );
    state
}

#[test]
fn the_init_prompt_is_codexs_agents_md_generator() {
    // 固定提示本身就是功能 —— 提交之后全是普通的回合机制。codex 的
    // prompt_for_init_command.md 要求模型生成 AGENTS.md，并放过已有的那个。
    assert!(INIT_PROMPT.contains("AGENTS.md"));
    assert!(
        INIT_PROMPT.contains("do not overwrite"),
        "the prompt guards an existing AGENTS.md"
    );
}

#[test]
fn set_user_instructions_stores_the_agents_md_section() {
    // 边界层注入渲染好的 AGENTS.md 段落（set_system_prompt 的模式）；所有
    // 派生上下文的地方读取它，再由派生逻辑包进 `<system-reminder>`。
    // 见 docs/state/project-doc.md。
    let mut state = App::new();
    assert_eq!(state.user_instructions, None);
    let section =
        "Contents of /repo/AGENTS.md (project instructions, checked into the codebase):\n\nguide";
    state.set_user_instructions(Some(section.to_string()));
    assert_eq!(state.user_instructions.as_deref(), Some(section));
    state.set_user_instructions(None);
    assert_eq!(state.user_instructions, None);
}

#[test]
fn set_listings_stores_the_reminders_listing_sections() {
    // skill 与 agent 类型段落由边界层渲染（`subagents::listing_sections`），
    // 再由派生逻辑接到指令之后。见 docs/tools/skills.md、
    // docs/agents/subagents.md。
    let mut state = App::new();
    assert_eq!(state.listings, None);
    let sections = "The following skills are available for use with the Skill tool:\n\n- x: X";
    state.set_listings(Some(sections.to_string()));
    assert_eq!(state.listings.as_deref(), Some(sections));
    state.set_listings(None);
    assert_eq!(state.listings, None);
}

#[test]
fn agent_batch_seeds_the_roster_and_the_live_group() {
    let state = foreground_group();
    assert_eq!(state.agents().len(), 2);
    assert_eq!(state.agents()[0].description, "Fetch Warsaw weather");
    assert_eq!(state.visible_agents().len(), 2);
    let live = state.agent_group().expect("group live");
    assert_eq!(live.ids, vec!["a1", "a2"]);
    assert!(!live.background);
}

#[test]
fn a_hook_note_that_beats_its_agents_launch_waits_for_it() {
    // agent 的线程一启动就运行它的 SubagentStart hook —— 早于 lead 宣布
    // 启动 —— 两个通道在循环处竞争，因此 hook 的提示可能先于 agent 到达
    // 名册。它会等待该 agent 而不是被丢弃（docs/tools/hooks.md 的
    // *The hook-run cell*）；其它针对名册未列 id 的消息仍然丢弃
    // （与清扫竞争的 chunk）。
    let mut state = App::new();
    state.begin_stream();
    let report = zeroth_model::hooks::HookReport {
        event: "SubagentStart".to_string(),
        hooks: Vec::new(),
        warnings: vec!["hooks.json: a warning".to_string()],
    };
    let note = StreamEvent::HookNote {
        label: "SubagentStart hook".to_string(),
        text: String::new(),
        report: Some(report.clone()),
    };
    assert_eq!(state.apply_agent_event("a2", &note), None);
    assert_eq!(
        state.apply_agent_event("a2", &StreamEvent::Chunk("stray".into())),
        None
    );
    state.start_agent_group(false, &agent_specs(false));
    let notes = |agent: &AgentRun| -> Vec<Option<zeroth_model::hooks::HookReport>> {
        agent
            .history
            .iter()
            .filter_map(|item| match item {
                HistoryItem::HookNote(note) => Some(note.report.clone()),
                _ => None,
            })
            .collect()
    };
    assert_eq!(
        notes(&state.agents()[1]),
        vec![Some(report)],
        "on its agent"
    );
    assert!(notes(&state.agents()[0]).is_empty(), "and only on its own");
    assert_eq!(state.agents()[1].tokens, 0, "the stray chunk was dropped");
    // 只投递一次：第二次宣告找不到任何等待项。
    state.start_agent_group(false, &agent_specs(false));
    assert!(notes(&state.agents()[3]).is_empty());
}

#[test]
fn finish_agent_group_snapshots_the_roster_around_the_outputs() {
    let mut state = foreground_group();
    // a1 在 agent 通道上流式输出一轮工具调用，然后是一条最终回复。
    for event in [
        StreamEvent::ToolStart {
            call_id: None,
            name: "Bash".into(),
            args: "curl wttr.in".into(),
            detail: None,
            arguments: None,
        },
        StreamEvent::ToolEnd {
            call_id: None,
            output: "+19°C".into(),
            ok: true,
            truncated: false,
            run: zeroth_kernel::stream::ToolRun::default(),
        },
        StreamEvent::Chunk("Warsaw is 19°C.".into()),
        StreamEvent::StreamDone,
    ] {
        state.apply_agent_event("a1", &event);
    }
    let group = state.finish_agent_group(
        false,
        &[
            call_done("a1", "Warsaw is 19°C.", true),
            call_done("a2", AGENT_STOPPED_OUTPUT, false),
        ],
    );
    assert!(state.agent_group().is_none(), "live cell cleared");
    assert!(matches!(
        state.conversation.history.last(),
        Some(HistoryItem::AgentGroup(_))
    ));
    assert_eq!(group.agents.len(), 2);
    assert_eq!(group.agents[0].status, AgentStatus::Done);
    assert_eq!(group.agents[0].tool_uses, 1);
    assert_eq!(group.agents[0].result, "Warsaw is 19°C.");
    assert_eq!(group.agents[0].tool_headers, vec!["Bash(curl wttr.in)"]);
    assert_eq!(group.agents[0].output, "Warsaw is 19°C.");
    assert!(!group.ok(), "a2 never finished — the cell is red");
}

#[test]
fn interrupt_resolves_a_live_agent_group_locally() {
    let mut state = App::new();
    state.record_user_message("go");
    state.begin_stream();
    state.push_chunk("spawning ");
    state.flush_streaming_segment();
    state.start_agent_group(false, &agent_specs(false));
    let Some(InterruptedTurn::Kept { agents, notice, .. }) = state.interrupt_turn(0) else {
        panic!("a live group forces the keep path");
    };
    let group = agents.expect("the group resolved with the turn");
    assert!(group.agents.iter().all(|entry| {
        entry.status == AgentStatus::Interrupted && entry.output == AGENT_STOPPED_OUTPUT
    }));
    assert_eq!(notice, Some(INTERRUPT_NOTICE));
    assert!(state.agent_group().is_none());
    // 名册条目也结算了（在清扫之前保持可见）。
    assert!(state.agents().iter().all(|run| run.status.is_final()));
}

#[test]
fn a_live_agent_group_blocks_the_interrupt_undo() {
    let mut state = App::new();
    state.record_user_message("go");
    state.begin_stream();
    // 什么都没流式输出，但分组仍活着：撤销会让它变成孤儿。
    state.start_agent_group(false, &agent_specs(false));
    assert!(matches!(
        state.interrupt_turn(0),
        Some(InterruptedTurn::Kept { .. })
    ));
}

#[test]
fn a_background_agent_completion_returns_its_notice() {
    let mut state = background_agents();
    // 单元格是绿色的、只带描述；名册里的成员仍在运行。
    assert!(state.agents().iter().all(|run| !run.status.is_final()));
    // a1 稍后在 agent 通道上结束。
    state.apply_agent_event("a1", &StreamEvent::Chunk("28°C".into()));
    let notice = state
        .apply_agent_event("a1", &StreamEvent::StreamDone)
        .expect("a background settle owes a notice");
    assert_eq!(notice.id, "a1");
    assert!(notice.ok());
    assert_eq!(notice.result, "28°C");
    assert!(
        notice
            .headline()
            .starts_with("Agent \"Fetch Warsaw weather\" finished")
    );
    // 结算会更新已记录的分组条目，供 Ctrl+O 单元格使用。
    let generation = state.history_generation();
    state.record_agent_notice(&notice);
    state.settle_agent_completion(&notice);
    assert!(state.history_generation() > generation);
    let Some(HistoryItem::AgentGroup(group)) = state
        .conversation
        .history
        .iter()
        .find(|item| matches!(item, HistoryItem::AgentGroup(_)))
    else {
        panic!("group recorded");
    };
    assert_eq!(group.agents[0].status, AgentStatus::Done);
    assert_eq!(group.agents[0].result, "28°C");
    assert_eq!(
        group.agents[0].output, "launched a1",
        "the wire result never changes"
    );
}

#[test]
fn enter_views_an_agent_and_the_composer_chats_with_it() {
    let mut state = foreground_group();
    state.on_key(key(KeyCode::Down));
    state.on_key(key(KeyCode::Down));
    assert_eq!(
        state.on_key(key(KeyCode::Enter)),
        Action::ViewAgent("a1".to_string())
    );
    assert_eq!(state.overlays.agent_view.as_deref(), Some("a1"));
    // 打字并 Enter 就是与被查看的 agent 聊天。消息是进它的队列还是开始一次
    // 续写由注册表决定，所以按键分支只把文本交给边界层
    // （docs/input/queue.md）—— 输入框被消费，记录上暂时什么都不写。
    state.editor.input = TextArea::from_text("and humidity?");
    assert_eq!(
        state.on_key(key(KeyCode::Enter)),
        Action::AgentChat {
            id: "a1".to_string(),
            text: "and humidity?".to_string()
        }
    );
    assert_eq!(state.editor.input.text(), "");
    let run = state.agent("a1").unwrap();
    assert!(
        !run.history.iter().any(|item| matches!(
            item,
            HistoryItem::Message(m) if m.text == "and humidity?"
        )),
        "the boundary records it once the registry says how it landed"
    );
    // 输入框为空时按 Esc 离开视图。
    assert_eq!(state.on_key(key(KeyCode::Esc)), Action::LeaveAgentView);
    assert!(state.overlays.agent_view.is_none());
}

#[test]
fn an_agent_session_view_reports_the_viewed_agents_lost_connection() {
    // 在会话视图里，这条通栏属于那个 agent（docs/providers/offline.md）：
    // 显示的是它的等待，而不是主回合的等待。
    let mut state = foreground_group();
    state.set_offline("main.example", 2);
    state.apply_agent_event(
        "a1",
        &StreamEvent::Offline {
            host: "agent.example".into(),
            attempts: 5,
        },
    );
    assert_eq!(
        state.offline().map(|info| info.host.as_str()),
        Some("main.example")
    );
    state.open_agent_view("a1");
    let viewed = state.offline().expect("the viewed agent is waiting");
    assert_eq!(viewed.host, "agent.example");
    assert_eq!(viewed.attempts, 5);
    state.open_agent_view("a2");
    assert_eq!(state.offline(), None, "a2 is not waiting on anything");
}

#[test]
fn enter_on_main_from_an_agent_view_returns_to_the_main_session() {
    let mut state = foreground_group();
    state.open_agent_view("a1");
    // 视图里按 ↓ 会在**被查看** agent 那一行打开名册选择（进入它本身就是
    // 一次挑选 —— `docs/agents/agent-tool.md`）；↑ 上移到 `● main`，在那里
    // 按 Enter 离开视图。
    state.on_key(key(KeyCode::Down));
    assert_eq!(state.agent_selection(), Some(1));
    state.on_key(key(KeyCode::Up));
    assert_eq!(state.agent_selection(), Some(0));
    assert_eq!(state.on_key(key(KeyCode::Enter)), Action::LeaveAgentView);
    assert!(state.overlays.agent_view.is_none());
    assert_eq!(state.agent_selection(), None);
}

#[test]
fn down_reopens_the_roster_on_the_last_picked_agent() {
    // 名册记住用户上次的位置：↓ 走到某个 agent，Enter 打开它的会话 —— 下次
    // 按 ↓ 回到**那一行**，而不是从 `● main` 重新开始（用户反馈的流程：
    // 在多个 agent 之间切换不该每次花两个键）。
    let mut state = foreground_group();
    state.on_key(key(KeyCode::Down));
    assert_eq!(
        state.agent_selection(),
        Some(0),
        "the first ↓ opens on main"
    );
    state.on_key(key(KeyCode::Down));
    state.on_key(key(KeyCode::Down));
    assert_eq!(
        state.agent_selection(),
        Some(2),
        "…and walks to the 2nd agent"
    );
    assert_eq!(
        state.on_key(key(KeyCode::Enter)),
        Action::ViewAgent("a2".to_string())
    );
    assert_eq!(state.agent_selection(), None, "Enter hands back the keys");
    // ↓ 从记住的那一行继续。
    state.on_key(key(KeyCode::Down));
    assert_eq!(state.agent_selection(), Some(2));
    // Esc 离开后它也仍被记住 —— 选择是游标，不是模式。
    state.on_key(key(KeyCode::Esc));
    state.on_key(key(KeyCode::Down));
    assert_eq!(state.agent_selection(), Some(2));
    // 走回 `● main` 就忘掉它：↓ 重新从主行打开。
    state.on_key(key(KeyCode::Up));
    state.on_key(key(KeyCode::Up));
    assert_eq!(state.agent_selection(), Some(0));
    state.on_key(key(KeyCode::Esc));
    state.on_key(key(KeyCode::Down));
    assert_eq!(state.agent_selection(), Some(0));
}

#[test]
fn the_remembered_row_falls_back_to_main_when_its_agent_is_gone() {
    // 被记住的 agent 若已被扫出名册就不能选中 —— ↓ 退回 `● main` 行，
    // 而不是停留在一个陈旧下标上。
    let mut state = foreground_group();
    state.on_key(key(KeyCode::Down));
    state.on_key(key(KeyCode::Down));
    state.on_key(key(KeyCode::Down));
    assert_eq!(state.agent_selection(), Some(2));
    state.on_key(key(KeyCode::Esc));
    state.remove_agent("a2");
    state.on_key(key(KeyCode::Down));
    assert_eq!(state.agent_selection(), Some(0));
}

#[test]
fn x_interrupts_the_agent_and_a_second_x_clears_the_lingering_row() {
    // 运行中的 agent 按 `x` 停止 —— 那一行**留下**，显示为红色并保留
    // 停止后的停留期（30 秒），让用户看清自己停掉了什么；再按一次 `x`
    // 才是清除。见 `docs/agents/agent-tool.md`。
    let mut state = App::new();
    state.begin_stream();
    state.start_agent_group(true, &agent_specs(true));
    state.finish_agent_group(
        true,
        &[
            call_done("a1", "launched", true),
            call_done("a2", "launched", true),
        ],
    );
    let Some(AgentStop::Stopped(notice)) = state.stop_agent("a1") else {
        panic!("a live agent was stopped");
    };
    let notice = notice.expect("a background stop owes a notice");
    assert_eq!(notice.status, AgentStatus::Interrupted);
    assert!(notice.headline().contains("was stopped by user"));
    let run = state.agent("a1").expect("the stopped row stays listed");
    assert_eq!(run.status, AgentStatus::Interrupted);
    assert_eq!(
        run.linger(),
        zeroth_kernel::agents::AGENT_STOPPED_LINGER,
        "a user stop keeps its own 30s window"
    );
    assert_eq!(state.visible_agents().len(), 2, "the red row stays");
    // 第二次 `x` 把它清掉。
    assert_eq!(state.stop_agent("a1"), Some(AgentStop::Cleared));
    assert_eq!(state.visible_agents().len(), 1, "the cleared row left");
    assert_eq!(
        state.stop_agent("a1"),
        None,
        "nothing left to stop or clear"
    );
}

#[test]
fn clearing_the_viewed_agent_closes_its_session_view() {
    // 会话视图是**从**名册条目渲染的，所以清除条目会连屏幕一起带走
    // （边界层重绘主对话）—— 把 agent 的记录留在一个已不列它的名册上方、
    // 却又不标记任何会话在视图里，是损坏的中间态。之前的停止不改变这点：
    // 那一行还在。
    let mut state = App::new();
    state.begin_stream();
    state.start_agent_group(true, &agent_specs(true));
    state.open_agent_view("a1");
    assert!(matches!(
        state.stop_agent("a1"),
        Some(AgentStop::Stopped(_))
    ));
    assert_eq!(
        state.overlays.agent_view.as_deref(),
        Some("a1"),
        "the stop leaves the view open on the red row"
    );
    assert_eq!(state.stop_agent("a1"), Some(AgentStop::Cleared));
    assert!(
        state.overlays.agent_view.is_none(),
        "the clear closed the view"
    );
    assert_eq!(state.visible_agents().len(), 1);
}

#[test]
fn x_clears_a_naturally_finished_row_too() {
    // 已完成的 agent 以绿色停留；对它按 `x` 是同样的清除（每个结算行都
    // 提示 `x to clear`）。
    let mut state = App::new();
    state.begin_stream();
    state.start_agent_group(true, &agent_specs(true));
    state.apply_agent_event("a1", &StreamEvent::Chunk("done".into()));
    state.apply_agent_event("a1", &StreamEvent::StreamDone);
    let run = state.agent("a1").expect("listed");
    assert!(run.status.is_final());
    assert_eq!(
        run.linger(),
        zeroth_kernel::agents::AGENT_LINGER,
        "a natural finish wears its own linger window"
    );
    assert_eq!(state.stop_agent("a1"), Some(AgentStop::Cleared));
    assert_eq!(state.visible_agents().len(), 1);
}

#[test]
fn a_naturally_finished_agent_lingers_long_enough_to_be_read() {
    // 在分组单元格落地之前，绿色行是名册里该 agent 运行过的唯一证据 ——
    // 几秒内就清扫会让它在用户读到之前消失（组中途时，分组单元格还不存在）。
    // 自然完成保留与用户停止相同的 30 秒窗口，只是原因不同。
    // 见 `docs/agents/agent-tool.md`。
    let mut state = App::new();
    state.begin_stream();
    state.start_agent_group(true, &agent_specs(true));
    state.apply_agent_event("a1", &StreamEvent::Chunk("done".into()));
    state.apply_agent_event("a1", &StreamEvent::StreamDone);
    let run = state.agent("a1").expect("listed");
    assert!(run.status.is_final(), "the run settled");
    assert!(
        run.linger() >= std::time::Duration::from_secs(30),
        "a finished row must stay long enough to be read, got {:?}",
        run.linger()
    );
}

#[test]
fn up_from_the_main_row_steps_back_onto_the_shell_indicator() {
    // ↓ 的路径是 输入框 → shell 指示器 → 名册；↑ 必须沿同一条路走回去
    // （用户要求的流程）：从 `● main` 落在页脚点亮的 `{n} shell` 段上 ——
    // 而不是直接回到文本框 —— 再按一次 ↑ 才撤掉指示器回到输入框。
    let mut state = foreground_group();
    state.bg_started("b1", "ping google.com", None, true, None);
    // ↓ lights the indicator; a second ↓ enters the roster.
    state.on_key(key(KeyCode::Down));
    assert!(state.background_focused(), "↓ lights the shell indicator");
    state.on_key(key(KeyCode::Down));
    assert_eq!(state.agent_selection(), Some(0));
    assert!(!state.background_focused());
    // ↑ from `● main` steps back onto the indicator…
    state.on_key(key(KeyCode::Up));
    assert_eq!(state.agent_selection(), None);
    assert!(
        state.background_focused(),
        "↑ from the main row lands on the shell indicator"
    );
    // …and a second ↑ returns to the composer.
    state.on_key(key(KeyCode::Up));
    assert!(!state.background_focused());
    assert_eq!(state.agent_selection(), None);
}

#[test]
fn up_from_the_main_row_without_shells_returns_to_the_composer() {
    // 没有 shell 在跑就没有指示器可落 —— 从 `● main` 按 ↑ 像以前一样
    // 退出选择、回到输入框。
    let mut state = foreground_group();
    state.on_key(key(KeyCode::Down));
    assert_eq!(
        state.agent_selection(),
        Some(0),
        "no shells: ↓ goes straight to the roster"
    );
    state.on_key(key(KeyCode::Up));
    assert_eq!(state.agent_selection(), None);
    assert!(
        !state.background_focused(),
        "nothing to land on — back to the composer"
    );
}

#[test]
fn agent_notice_texts_humanize_the_runtime() {
    // `362s` 在渲染标题和给模型看的上下文说明里都读作 `6m 2s`
    // （format_elapsed 的契约 —— 用户反馈后的修正）；不足一分钟则仍是
    // 纯秒数。
    let notice = crate::app::AgentNotice {
        id: "a1".into(),
        description: "Count 1-100 with sleep".into(),
        status: AgentStatus::Done,
        secs: 362,
        result: "done".into(),
        timestamp: String::new(),
        user_messages: Vec::new(),
        resumed: false,
    };
    assert_eq!(
        notice.headline(),
        "Agent \"Count 1-100 with sleep\" finished · 6m 2s"
    );
    assert!(
        notice.context_text().contains("completed in 6m 2s"),
        "{}",
        notice.context_text()
    );
    // 说明在任务旁边点出 agent 的 id：`agentsend` 续写的正是它报告的
    // 那段对话（docs/agents/agent-tools.md）。
    assert!(
        notice
            .context_text()
            .starts_with("[background agent] Agent \"Count 1-100 with sleep\" (a1) completed"),
        "{}",
        notice.context_text()
    );
    let quick = crate::app::AgentNotice { secs: 35, ..notice };
    assert_eq!(
        quick.headline(),
        "Agent \"Count 1-100 with sleep\" finished · 35s"
    );
}

#[test]
fn the_agent_view_keeps_the_full_composer() {
    let mut state = foreground_group();
    state.open_agent_view("a1");
    // 斜杠面板像主会话一样打开……
    state.on_key(key(KeyCode::Char('/')));
    assert!(
        state.command_menu.is_some(),
        "the palette opens in an agent view"
    );
    state.on_key(key(KeyCode::Esc)); // dismiss the palette
    state.on_key(key(KeyCode::Backspace)); // empty the composer again
    // …the `?` shortcuts band toggles…
    state.on_key(key(KeyCode::Char('?')));
    assert!(state.shortcuts_open);
    state.on_key(key(KeyCode::Esc));
    assert!(!state.shortcuts_open);
    // …Ctrl+R opens the history search…
    state.on_key(ctrl('r'));
    assert!(state.overlays.history_search.is_some());
    state.on_key(key(KeyCode::Esc));
    // ……而 Ctrl+O / Ctrl+D 切换各自的覆盖层（展示该 agent 的记录/上下文 ——
    // 底层仍是 agent 视图）。
    assert_eq!(state.on_key(ctrl('o')), Action::ToggleToolView);
    assert_eq!(state.nav.view, View::ToolOutput);
    assert_eq!(state.on_key(ctrl('o')), Action::ToggleToolView);
    assert_eq!(state.on_key(ctrl('d')), Action::ToggleContextDebug);
    assert_eq!(state.nav.view, View::ContextDebug);
    assert_eq!(state.on_key(ctrl('d')), Action::ToggleContextDebug);
    assert_eq!(
        state.overlays.agent_view.as_deref(),
        Some("a1"),
        "the view survived"
    );
    // 开头的 `!` 仍是普通聊天文本 —— agent 会话里没有 shell 模式
    // （草稿是给 agent 聊天的）。
    state.on_key(key(KeyCode::Char('!')));
    assert!(!state.shell_mode);
    assert_eq!(state.editor.input.text(), "!");
}

#[test]
fn clear_wipes_the_roster_and_the_live_group() {
    let mut state = foreground_group();
    // 逐字敲命令让面板打开（直接设置会绕过它）；回合中途的 /clear 是
    // 终止，agent 也不例外。
    for c in "/clear".chars() {
        state.on_key(key(KeyCode::Char(c)));
    }
    assert_eq!(state.on_key(key(KeyCode::Enter)), Action::Clear);
    assert!(state.agents().is_empty());
    assert!(state.agent_group().is_none());
    assert!(state.overlays.agent_view.is_none());
}

// ===== The agent session view's `/copy` and thinking (docs/agents/agent-view-streaming.md) =====

#[test]
fn last_assistant_text_follows_the_viewed_agent() {
    // `/copy` 复制屏幕上显示的内容：在 agent 会话视图里，屏幕就是那个
    // **agent** 的对话，所以最后一条助手消息是它自己的 —— 不是用户没在看的
    // lead 的（用户报告的 bug，docs/agents/agent-view-streaming.md）。
    let mut state = App::new();
    state.begin_stream();
    state.push_chunk("the lead's answer");
    state.finish_stream();
    state.start_agent_group(false, &agent_specs(false));
    state.apply_agent_event("a1", &StreamEvent::Chunk("the agent's answer".into()));
    state.apply_agent_event("a1", &StreamEvent::StreamDone);
    assert_eq!(
        state.last_assistant_text().as_deref(),
        Some("the lead's answer"),
        "the main view copies the main conversation"
    );
    state.open_agent_view("a1");
    assert_eq!(
        state.last_assistant_text().as_deref(),
        Some("the agent's answer"),
        "the agent view copies the agent's"
    );
    // …and `/copy` through the palette carries it.
    for c in "/copy".chars() {
        state.on_key(key(KeyCode::Char(c)));
    }
    assert_eq!(
        state.on_key(key(KeyCode::Enter)),
        Action::Copy("the agent's answer".to_string())
    );
}

#[test]
fn the_context_gauge_follows_the_viewed_agent() {
    // 页脚仪表描述的是**屏幕上**的对话
    // （docs/agents/agent-context-gauge.md）：主视图时读主会话，打开 agent
    // 会话视图后读被查看的 agent —— 各自对着自己的窗口，各自取最后一帧的
    // `input`。
    let mut state = App::new();
    state.set_context_window(Some(1_000_000));
    state.record_user_message("hello");
    state.begin_stream();
    state.apply_usage(&usage_of(23_000, 700));
    state.start_agent_group(false, &agent_specs(false));
    state.apply_agent_event(
        "a1",
        &zeroth_kernel::stream::StreamEvent::Usage(usage_of(64_000, 900)),
    );
    assert_eq!(state.context_gauge(), Some((23_000, 1_000_000)));
    state.set_agent_context_window(Some(1_000_000));
    state.open_agent_view("a1");
    assert_eq!(
        state.context_gauge(),
        Some((64_000, 1_000_000)),
        "the agent's own, not the lead's"
    );
    state.close_agent_view();
    assert_eq!(state.context_gauge(), Some((23_000, 1_000_000)));
}

#[test]
fn a_viewed_agent_with_no_known_window_has_no_gauge() {
    // 类型固定到另一个模型的 agent，跑在会话可能不认识的窗口上：不显示
    // 仪表 —— 与主页脚在缺窗口时隐藏自己完全一致 —— 而不是拿 lead 的
    // 分母去配 agent 的计数。
    let mut state = App::new();
    state.set_context_window(Some(1_000_000));
    state.begin_stream();
    state.start_agent_group(false, &agent_specs(false));
    state.apply_agent_event(
        "a1",
        &zeroth_kernel::stream::StreamEvent::Usage(usage_of(64_000, 900)),
    );
    state.set_agent_context_window(None);
    state.open_agent_view("a1");
    assert_eq!(state.context_gauge(), None);
}

#[test]
fn the_viewed_agents_pinned_model_shows_only_inside_its_view() {
    let mut state = foreground_group();
    state.set_agent_model(Some("kimi-k3".to_string()));
    assert_eq!(state.viewed_agent_model(), None, "no view, no agent model");
    state.open_agent_view("a1");
    assert_eq!(state.viewed_agent_model(), Some("kimi-k3"));
    state.set_agent_model(None);
    assert_eq!(
        state.viewed_agent_model(),
        None,
        "an inheriting type runs on the session's model"
    );
}

#[test]
fn an_agent_with_nothing_to_copy_reports_the_empty_case() {
    // 新启动的 agent 只有它的提示（一条 **user** 消息）—— 走空路径，而不是
    // 让 lead 的答案漏进视图。
    let mut state = App::new();
    state.begin_stream();
    state.push_chunk("the lead's answer");
    state.finish_stream();
    state.start_agent_group(false, &agent_specs(false));
    state.open_agent_view("a1");
    assert!(state.last_assistant_text().is_none());
    // …and `/copy` there reports it with the main view's info toast.
    for c in "/copy".chars() {
        state.on_key(key(KeyCode::Char(c)));
    }
    assert_eq!(
        state.on_key(key(KeyCode::Enter)),
        Action::Toast(COPY_EMPTY_NOTICE.to_string())
    );
}

#[test]
fn an_agents_thinking_phase_settles_onto_its_own_transcript() {
    // 主会话的形态（docs/ui/thinking-stream.md）搬到 agent 的记录上：只有
    // 边界层要求时才打开缓冲（显示闸门），增量累积，结算把单元格记在它所
    // 引导的回复**之前**。
    let mut state = foreground_group();
    state.apply_agent_event("a1", &StreamEvent::ThinkingChunk("unseen".into()));
    assert!(
        state.agent_reasoning("a1").is_none(),
        "no phase open — the delta is counted and dropped"
    );
    state.begin_agent_reasoning("a1");
    state.apply_agent_event("a1", &StreamEvent::ThinkingChunk("weighing it".into()));
    assert_eq!(state.agent_reasoning("a1"), Some("weighing it"));
    let settled = state
        .finish_agent_reasoning("a1", 3)
        .expect("a phase with text settles");
    assert_eq!(settled.text, "weighing it");
    assert_eq!(settled.secs, 3);
    state.apply_agent_event("a1", &StreamEvent::Chunk("the answer".into()));
    state.apply_agent_event("a1", &StreamEvent::StreamDone);
    let history = &state.agent("a1").expect("listed").history;
    let kinds: Vec<&str> = history
        .iter()
        .map(|item| match item {
            HistoryItem::Message(m) if m.role == Role::User => "user",
            HistoryItem::Message(_) => "assistant",
            HistoryItem::Reasoning(_) => "reasoning",
            HistoryItem::Summary(_) => "summary",
            _ => "other",
        })
        .collect();
    assert_eq!(kinds, ["user", "reasoning", "assistant", "summary"]);
}

#[test]
fn withdrawing_an_agents_failed_attempt_reports_what_went() {
    // 会话视图在折叠之前先跑撤回，好知道屏幕上要收回什么
    // （docs/providers/offline.md *A connection lost mid-reply*）；名册缓存
    // 会听到这件事，而没流式输出过、或不在名册上的 agent 没有东西可还。
    let mut state = foreground_group();
    assert_eq!(state.withdraw_agent_attempt("a1"), Withdrawn::default());
    state.apply_agent_event("a1", &StreamEvent::Chunk("Half a rep".into()));
    let generation = state.agents_generation();
    assert_eq!(
        state.withdraw_agent_attempt("a1"),
        Withdrawn {
            records: 0,
            live: true
        }
    );
    assert!(state.agents_generation() > generation);
    assert_eq!(state.agent("a1").expect("listed").streaming, None);
    assert_eq!(state.withdraw_agent_attempt("nobody"), Withdrawn::default());
}

#[test]
fn an_empty_agent_thinking_phase_records_nothing() {
    // 提供方打开又关掉一个没有任何增量的阶段：不要 `Thought for 0s` 噪声
    // （主会话的规则）。
    let mut state = foreground_group();
    state.begin_agent_reasoning("a1");
    assert!(state.finish_agent_reasoning("a1", 0).is_none());
    let history = &state.agent("a1").expect("listed").history;
    assert_eq!(history.len(), 1, "only the prompt: {history:?}");
}

// ===== chatting with a running agent: its own mid-turn queue (docs/input/queue.md) =====

#[test]
fn a_message_typed_into_a_running_agents_session_waits_on_its_queue() {
    // 边界层问的是注册表而不是名册 —— 只有注册表知道循环是否还在跑 ——
    // 排队的消息显示在输入框上方，直到那个循环的下一个回合边界取走它。
    let mut state = foreground_group();
    let generation = state.agents_generation();
    state.queue_agent_chat("a1", "also check Manila");
    assert_eq!(
        state.agent("a1").expect("the row").queued,
        ["also check Manila"]
    );
    assert!(
        state.agents_generation() > generation,
        "the transcript cache is told the agent's view changed"
    );
}

#[test]
fn the_agents_round_boundary_delivers_its_queued_message() {
    let mut state = foreground_group();
    state.queue_agent_chat("a1", "also check Manila");
    state.apply_agent_event(
        "a1",
        &zeroth_kernel::stream::StreamEvent::Steered {
            text: "also check Manila".to_string(),
        },
    );
    let run = state.agent("a1").expect("the row");
    assert!(run.queued.is_empty());
    assert!(
        matches!(
            run.history.last(),
            Some(HistoryItem::Message(m))
                if m.role == Role::User && m.text == "also check Manila"
        ),
        "it lands on that agent's transcript, not the main one"
    );
    assert!(
        !state.conversation.history.iter().any(|item| matches!(
            item,
            HistoryItem::Message(m) if m.text == "also check Manila"
        )),
        "the main conversation is untouched"
    );
}

#[test]
fn a_message_reaches_an_agents_transcript_by_exactly_one_path() {
    // 能把 user 角色消息放进 agent 记录的只有两处：续写记录器
    // （`agent_chat` —— 运行本身带着消息，不会有东西再宣告它）和投递回声。
    // 两处都用的调用方会把它记两遍，而且是永久的 —— 历史、rollout、上下文
    // 重放与每次重建里都有。把子代理启动的 shell 的完成通知同时走接缝
    // **和** `agent_chat` 的旧行为正是如此（docs/input/queue.md），所以队列
    // 路径在回声到达前必须什么都不记。
    let note = "[background] Background command \"npm test\" completed.";
    let mut state = foreground_group();
    state.queue_agent_chat("a1", note);
    state.apply_agent_event(
        "a1",
        &zeroth_kernel::stream::StreamEvent::Steered {
            text: note.to_string(),
        },
    );
    let landed = state
        .agent("a1")
        .expect("the row")
        .history
        .iter()
        .filter(|item| matches!(item, HistoryItem::Message(m) if m.text == note))
        .count();
    assert_eq!(landed, 1, "the echo records it, and only the echo");
}

#[test]
fn a_foreground_groups_resolution_settles_its_members_live_calls() {
    // 组从调用结果结算的成员 —— 它自己的终止事件从未到达（被杀的循环不返回
    // 事件；离线假实现干脆什么都不发）—— 必须像其它任何结算一样收尾：正在
    // 运行的调用和它后面的 `⎿ Waiting…` 兄弟在记录上落定
    // （docs/input/interrupt.md），队列清空。只翻状态会留下一个“已完成”却
    // 仍持有活动单元格的 agent，会话预览里是一个永远落不定的
    // `⎿ Running…`，下一次聊天的批次也排在它后面。
    let mut state = foreground_group();
    for event in [
        StreamEvent::ToolBatch(vec![
            ToolCallSummary {
                call_id: None,
                name: "Bash".into(),
                args: "sleep 30".into(),
            },
            ToolCallSummary {
                call_id: None,
                name: "Read".into(),
                args: "main.rs".into(),
            },
        ]),
        StreamEvent::ToolStart {
            call_id: None,
            name: "Bash".into(),
            args: "sleep 30".into(),
            detail: None,
            arguments: None,
        },
    ] {
        state.apply_agent_event("a1", &event);
    }
    assert_eq!(state.agent("a1").unwrap().tool_queue.len(), 2, "mid-round");
    state.finish_agent_group(
        false,
        &[
            call_done("a1", AGENT_STOPPED_OUTPUT, false),
            call_done("a2", AGENT_STOPPED_OUTPUT, false),
        ],
    );
    let run = state.agent("a1").expect("the roster entry");
    assert_eq!(run.status, AgentStatus::Interrupted);
    assert!(
        run.tool_queue.is_empty(),
        "a settled agent owns no live cells: {:?}",
        run.tool_queue
    );
    let resolved: Vec<(&str, ToolStatus, &str)> = run
        .history
        .iter()
        .filter_map(|item| match item {
            HistoryItem::Tool(tool) => {
                Some((tool.name.as_str(), tool.status, tool.output.as_str()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        resolved,
        vec![
            (
                "Bash",
                ToolStatus::Failed,
                crate::app::INTERRUPT_TOOL_OUTPUT
            ),
            (
                "Read",
                ToolStatus::Failed,
                crate::app::INTERRUPT_TOOL_OUTPUT
            ),
        ],
        "the running call and its waiting sibling resolved onto its transcript"
    );
}

// ===== the agent view's follow-up queue: Tab, one level down (docs/input/queue.md) =====

#[test]
fn tab_in_an_agent_view_queues_a_follow_up_for_that_agent() {
    // 这里钉住的 bug：Tab 读的是**主**会话的 `is_streaming()`，并把消息推进
    // **主**会话的 `queued`，于是在子代理会话里敲的消息会作为 lead 对话的
    // follow-up 回合运行。
    let mut state = foreground_group();
    state.open_agent_view("a1");
    let generation = state.agents_generation();
    state.editor.input = TextArea::from_text("also add Elixir");
    assert_eq!(state.on_key(key(KeyCode::Tab)), Action::None);
    assert_eq!(
        state.editor.input.text(),
        "",
        "Tab consumes the composer like Enter"
    );
    assert_eq!(
        state.agent("a1").expect("the row").followups,
        ["also add Elixir"],
        "it queues a follow-up turn for the viewed agent"
    );
    assert!(
        state.composer.queued.is_empty() && state.steered.is_empty(),
        "the main session's queue is untouched"
    );
    assert!(
        state.agents_generation() > generation,
        "the transcript cache is told the agent's view changed"
    );
}

#[test]
fn each_tab_in_an_agent_view_opens_its_own_follow_up_turn() {
    let mut state = foreground_group();
    state.open_agent_view("a1");
    for text in ["first", "second"] {
        state.editor.input = TextArea::from_text(text);
        state.on_key(key(KeyCode::Tab));
    }
    assert_eq!(
        state.agent("a1").expect("the row").followups,
        ["first", "second"],
        "one entry per Tab, in submission order"
    );
}

#[test]
fn tab_in_an_agent_view_whose_agent_settled_is_a_no_op() {
    // 主会话的规则下沉一层：Tab 只对**运行中**的回合排队，空闲时按 Tab
    // 保留草稿（docs/input/queue.md）。
    let mut state = foreground_group();
    state.apply_agent_event("a1", &StreamEvent::StreamDone);
    state.open_agent_view("a1");
    state.editor.input = TextArea::from_text("too late");
    assert_eq!(state.on_key(key(KeyCode::Tab)), Action::None);
    assert!(state.agent("a1").expect("the row").followups.is_empty());
    assert!(
        state.composer.queued.is_empty(),
        "and never the main session's queue"
    );
    assert_eq!(state.editor.input.text(), "too late", "the draft survives");
}

#[test]
fn the_agent_view_dispatches_one_follow_up_per_settle() {
    // `take_agent_followup` is what the boundary drains at the agent's settle
    // — one entry per turn, exactly like `drain_next_batch` (docs/input/queue.md).
    let mut state = foreground_group();
    state.open_agent_view("a1");
    for text in ["first", "second"] {
        state.editor.input = TextArea::from_text(text);
        state.on_key(key(KeyCode::Tab));
    }
    assert_eq!(state.take_agent_followup("a1").as_deref(), Some("first"));
    assert_eq!(state.take_agent_followup("a1").as_deref(), Some("second"));
    assert_eq!(state.take_agent_followup("a1"), None, "drained");
}

#[test]
fn alt_up_in_an_agent_view_pulls_back_that_agents_follow_up() {
    // …and never a main-session batch, which is what it used to reach.
    let mut state = foreground_group();
    state
        .composer
        .queued
        .push_back(batch(&["a main follow-up"]));
    state.open_agent_view("a1");
    state.editor.input = TextArea::from_text("also add Elixir");
    state.on_key(key(KeyCode::Tab));
    assert_eq!(state.on_key(alt(KeyCode::Up)), Action::None);
    assert_eq!(
        state.editor.input.text(),
        "also add Elixir",
        "back in the composer"
    );
    assert!(state.agent("a1").expect("the row").followups.is_empty());
    assert_eq!(
        state.composer.queued.len(),
        1,
        "the main session's batch stayed queued"
    );
}

#[test]
fn alt_up_in_an_agent_view_never_reaches_the_main_queue() {
    let mut state = foreground_group();
    state
        .composer
        .queued
        .push_back(batch(&["a main follow-up"]));
    state.open_agent_view("a1");
    assert_eq!(state.on_key(alt(KeyCode::Up)), Action::None);
    assert_eq!(state.editor.input.text(), "", "nothing came back");
    assert_eq!(
        state.composer.queued.len(),
        1,
        "the main batch is untouched"
    );
}

#[test]
fn stopping_an_agent_drops_its_follow_ups() {
    // 它的循环被取消，续写永远不会运行它们 —— `interrupt` 早已对 steer
    // 的行应用同一条规则（docs/input/queue.md）。
    let mut state = foreground_group();
    state.open_agent_view("a1");
    state.editor.input = TextArea::from_text("never mind");
    state.on_key(key(KeyCode::Tab));
    state.stop_agent("a1");
    assert!(state.agent("a1").expect("the row").followups.is_empty());
}

#[test]
fn alt_up_in_an_agent_view_reaches_its_unread_steered_message() {
    // 没有 follow-up 时，Alt+Up 去问 agent 循环还没读的消息 —— 主会话
    // 落到 `Action::ReclaimSteered` 的规则，下沉一层。只有注册表知道它还
    // 能不能被拿回，所以键只负责发问。
    let mut state = foreground_group();
    state.open_agent_view("a1");
    state.queue_agent_chat("a1", "also check Manila");
    assert_eq!(
        state.on_key(alt(KeyCode::Up)),
        Action::ReclaimAgentChat {
            id: "a1".to_string()
        }
    );
    // 边界层的回答把它放回输入框并丢掉那一行。
    state.recall_agent_chat("a1", "also check Manila");
    assert_eq!(state.editor.input.text(), "also check Manila");
    assert!(state.agent("a1").expect("the row").queued.is_empty());
}

#[test]
fn alt_up_in_an_agent_view_prefers_the_follow_up_queue() {
    // 刻意排下的积压优先，正如主会话偏好 `queued` 胜过 steer 的消息。
    let mut state = foreground_group();
    state.open_agent_view("a1");
    state.queue_agent_chat("a1", "steered");
    state.editor.input = TextArea::from_text("a follow up");
    state.on_key(key(KeyCode::Tab));
    assert_eq!(state.on_key(alt(KeyCode::Up)), Action::None);
    assert_eq!(state.editor.input.text(), "a follow up");
    assert_eq!(
        state.agent("a1").expect("the row").queued,
        ["steered"],
        "the steered row is untouched"
    );
}

#[test]
fn a_nested_tool_header_splits_back_into_its_name_and_path() {
    // `tool_header_text` 写出 Ctrl+O agent 单元格里嵌套的 `Name(args)`
    // 单行；`file_tool_header` 是它在三个文件工具上的逆操作，于是单元格能按
    // 会话规则显示记录过的表头路径（docs/tools/tools.md "Path display"），
    // 而 ui 无需重新解析这门语法。
    for (name, path) in [
        ("Write", "/home/u/repo/a.py"),
        ("Read", "/home/u/x (copy).py"),
        ("Edit", ""),
    ] {
        let text = agent::tool_header_text(name, path);
        assert_eq!(text, format!("{name}({path})"));
        assert_eq!(agent::file_tool_header(&text), Some((name, path)), "{text}");
    }
    // 其它工具的表头按记录原样渲染 —— 包括名字或参数自带括号的。
    assert_eq!(agent::file_tool_header("Bash(echo (hi))"), None);
    assert_eq!(
        agent::file_tool_header(r#"deepwiki - ask_question (MCP)({"q":"x"})"#),
        None
    );
    assert_eq!(agent::file_tool_header("Write(a.py"), None, "unclosed");
    assert_eq!(
        agent::file_tool_header("Writer(a.py)"),
        None,
        "a prefix is not the name"
    );
}

#[test]
fn an_agents_command_clock_is_injected_per_agent_and_cleared_per_frame() {
    // `set_agent_thinking`/`clear_agent_thinking` 的逐 agent 孪生
    // （docs/agents/agent-view-streaming.md）：绘制前边界层清掉每个 agent 的
    // command elapsed，再从各自的时钟重注入仍运行中的命令，于是已经结束的
    // 命令（时钟没了）会丢掉 `(Ns)` 而不是冻在那里，一个 agent 的时钟也
    // 永远到不了另一个的页脚。
    let mut state = foreground_group();
    state.set_agent_command_elapsed("a1", Duration::from_secs(9));
    assert_eq!(
        state.agent("a1").expect("listed").command_elapsed,
        Some(Duration::from_secs(9))
    );
    assert_eq!(
        state.agent("a2").expect("listed").command_elapsed,
        None,
        "only the named agent's clock is set"
    );
    state.set_agent_command_elapsed("zz", Duration::from_secs(1));
    state.clear_agent_command_elapsed();
    assert_eq!(
        state.agent("a1").expect("listed").command_elapsed,
        None,
        "the per-frame clear drops every clock"
    );
}

#[test]
fn an_agent_launch_carries_the_call_it_answers_into_the_group_record() {
    // 启动的 spec 记下提供方的 id 与模型的原样参数；分块在那个公告的回合里
    // 结算时，把两者连同回合批次一起带进记录
    // （docs/providers/prompt-caching.md）。
    let arguments = r#"{"description":"Fetch","prompt":"p","subagent_type":"explore"}"#;
    let mut state = App::new();
    state.begin_stream();
    state.open_round(vec![zeroth_kernel::stream::RoundCall {
        id: "call_agent".to_string(),
        name: "agent".to_string(),
        arguments: arguments.to_string(),
    }]);
    let batch = state.open_round_batch().expect("a round is open");
    state.start_agent_group(
        false,
        &[AgentSpec {
            id: "a1".to_string(),
            description: "Fetch".to_string(),
            agent_type: "explore".to_string(),
            prompt: "p".to_string(),
            background: false,
            call_id: Some("call_agent".to_string()),
            arguments: Some(arguments.to_string()),
        }],
    );
    let group = state.finish_agent_group(false, &[call_done("a1", "framed", true)]);
    assert_eq!(group.batch, Some(batch));
    assert_eq!(group.agents[0].call_id.as_deref(), Some("call_agent"));
    assert_eq!(group.agents[0].arguments.as_deref(), Some(arguments));
    assert!(
        matches!(state.conversation.history.last(), Some(HistoryItem::AgentGroup(recorded)) if recorded == &group),
        "{:?}",
        state.conversation.history
    );
}

// --- The lead's companions (`docs/agents/agent-tools.md`) ---

/// 两个测试 agent 的后台组，已启动并结算 —— `agentsend`/`agentoutput`/
/// `agentkill` 面对的状态。
fn launched_background_agents() -> App {
    background_agents()
}

#[test]
fn an_observed_settle_owes_no_notice_but_still_updates_its_group_entry() {
    // 等待中的 `agentoutput` 已经把结果交给 lead —— 再发通知就是重复。
    let mut state = launched_background_agents();
    state.apply_agent_event("a1", &StreamEvent::Chunk("28°C".into()));
    let notice = state.apply_agent_settled("a1", &StreamEvent::StreamDone, true);
    assert!(notice.is_none(), "observed: nothing owed");
    assert_eq!(
        state.agent("a1").map(|run| run.status),
        Some(AgentStatus::Done)
    );
    let Some(HistoryItem::AgentGroup(group)) = state
        .conversation
        .history
        .iter()
        .find(|item| matches!(item, HistoryItem::AgentGroup(_)))
    else {
        panic!("group recorded");
    };
    assert_eq!(
        group.agents[0].status,
        AgentStatus::Done,
        "the Ctrl+O cell learns the outcome all the same"
    );
    assert_eq!(group.agents[0].result, "28°C");
    // 没人观察时，就是普通的后台完成。
    state.apply_agent_event("a2", &StreamEvent::Chunk("31°C".into()));
    assert!(
        state
            .apply_agent_settled("a2", &StreamEvent::StreamDone, false)
            .is_some()
    );
}

#[test]
fn the_leads_stop_settles_the_row_without_claiming_the_user_stopped_it() {
    let mut state = launched_background_agents();
    state.apply_agent_event("a1", &StreamEvent::Chunk("working".into()));
    assert!(state.stop_agent_by_lead("a1"));
    let run = state.agent("a1").expect("still on the roster");
    assert_eq!(run.status, AgentStatus::Interrupted);
    assert!(!run.stopped_by_user, "the user's `x to clear` is not owed");
    assert_eq!(run.linger(), zeroth_kernel::agents::AGENT_LINGER);
    assert!(!state.stop_agent_by_lead("a1"), "nothing left to stop");
    assert!(!state.stop_agent_by_lead("nope"));
}

#[test]
fn a_stopped_agents_prompts_leave_the_screen_and_the_rest_stay() {
    // 被停止的 agent 永远不会运行它请求的东西
    // （docs/state/permissions.md）：它打开的询问关闭 —— 排队的下一个顶上来
    // —— 它排队中的全部丢掉，像任何放弃的请求一样释放。另一个 agent 的不动。
    let asked_by = |id: &str, agent: &str| zeroth_kernel::permission::PermissionRequest {
        call_id: None,
        id: id.into(),
        kind: zeroth_kernel::permission::PermissionKind::Bash,
        target: "ls".into(),
        body: String::new(),
        detail: None,
        agent: Some("general-purpose".into()),
        agent_id: Some(agent.into()),
    };
    let mut state = launched_background_agents();
    state.open_permission(asked_by("p1", "a1"));
    state.open_permission(asked_by("p2", "a2"));
    state.open_permission(asked_by("p3", "a1"));
    assert!(state.stop_agent_by_lead("a1"));
    assert_eq!(
        state.permission().map(|prompt| prompt.request.id.as_str()),
        Some("p2"),
        "the other agent's prompt opens in its place"
    );
    assert!(
        state.pending_permissions().is_empty(),
        "a1's queued one dropped"
    );
    let mut released = state.take_abandoned_permissions();
    released.sort();
    assert_eq!(released, ["p1", "p3"]);
    // 用户的 `x` 也以同样方式撤回它们。
    assert!(matches!(
        state.stop_agent("a2"),
        Some(crate::app::AgentStop::Stopped(_))
    ));
    assert!(state.permission().is_none());
    assert_eq!(state.take_abandoned_permissions(), ["p2"]);
}

#[test]
fn a_resumed_agent_reopens_its_row_and_owes_the_lead_its_answer() {
    // **前台** agent 的结算由分组携带，而不是通知 —— 但分组一旦结算，续写
    // 的答案就只能以通知到达 lead。
    let mut state = foreground_group();
    state.apply_agent_event("a1", &StreamEvent::Chunk("28°C".into()));
    assert!(
        state
            .apply_agent_event("a1", &StreamEvent::StreamDone)
            .is_none()
    );
    state.resume_agent("a1", "Fetch Warsaw weather", "general-purpose", "p");
    state.apply_agent_event(
        "a1",
        &StreamEvent::Steered {
            text: "and tomorrow?".into(),
        },
    );
    let run = state.agent("a1").expect("on the roster");
    assert_eq!(run.status, AgentStatus::Running);
    assert!(
        matches!(
            run.history.last(),
            Some(HistoryItem::Message(m)) if m.role == Role::User && m.text == "and tomorrow?"
        ),
        "the lead's message lands on the agent's transcript"
    );
    state.apply_agent_event("a1", &StreamEvent::Chunk("31°C".into()));
    let notice = state
        .apply_agent_event("a1", &StreamEvent::StreamDone)
        .expect("the follow-up's answer is noticed");
    assert_eq!(notice.result, "31°C");
}

#[test]
fn a_swept_agent_comes_back_with_its_whole_transcript() {
    let mut state = launched_background_agents();
    state.apply_agent_event("a1", &StreamEvent::Chunk("28°C".into()));
    let _ = state.apply_agent_event("a1", &StreamEvent::StreamDone);
    let transcript = state.agent("a1").unwrap().history.clone();
    state.remove_agent("a1");
    assert!(state.agent("a1").is_none(), "swept off the roster");
    state.resume_agent("a1", "Fetch Warsaw weather", "general-purpose", "p");
    let run = state.agent("a1").expect("back on the roster");
    assert_eq!(run.history, transcript, "with everything it said");
    assert!(run.background);
}

#[test]
fn an_agent_long_retired_comes_back_on_its_prompt_alone() {
    let mut state = App::new();
    state.resume_agent("a9", "Search the repo", "explore", "Find the parser");
    let run = state
        .agent("a9")
        .expect("rebuilt from what the registry kept");
    assert_eq!(run.description, "Search the repo");
    assert_eq!(run.agent_type, "explore");
    assert!(run.background, "its answer is owed to the lead");
    assert!(
        matches!(
            run.history.as_slice(),
            [HistoryItem::Message(m)] if m.text == "Find the parser"
        ),
        "{:?}",
        run.history
    );
}

#[test]
fn retirement_keeps_only_the_newest_swept_agents() {
    let mut state = App::new();
    let specs: Vec<AgentSpec> = (0..=zeroth_kernel::agents::AGENT_RETAINED_MAX)
        .map(|n| AgentSpec {
            id: format!("a{n}"),
            description: format!("task {n}"),
            agent_type: zeroth_kernel::agents::GENERAL_PURPOSE.to_string(),
            prompt: "p".into(),
            background: true,
            call_id: None,
            arguments: None,
        })
        .collect();
    state.begin_stream();
    state.start_agent_group(true, &specs);
    for spec in &specs {
        state.remove_agent(&spec.id);
    }
    assert_eq!(
        state.roster.retired_agents.len(),
        zeroth_kernel::agents::AGENT_RETAINED_MAX
    );
    assert!(
        !state.roster.retired_agents.iter().any(|run| run.id == "a0"),
        "the oldest is let go"
    );
    state.clear_conversation();
    assert!(
        state.roster.retired_agents.is_empty(),
        "/clear forgets them all"
    );
}

// --- The user's own messages to an agent (`docs/agents/agent-tools.md`) ---

#[test]
fn a_message_the_user_typed_into_an_agent_is_named_in_its_notice() {
    // 用户在会话视图里与后台 agent 聊天：lead 的通知必须说明这是用户写的，
    // lead 从没写过。
    let mut state = launched_background_agents();
    state.queue_agent_chat("a1", "also check Manila");
    state.apply_agent_event(
        "a1",
        &StreamEvent::Steered {
            text: "also check Manila".into(),
        },
    );
    state.apply_agent_event("a1", &StreamEvent::Chunk("31°C".into()));
    let notice = state
        .apply_agent_event("a1", &StreamEvent::StreamDone)
        .expect("a background settle owes a notice");
    assert_eq!(notice.user_messages, ["also check Manila"]);
    let text = notice.context_text();
    assert!(
        text.contains("The user messaged this agent directly")
            && text.contains("- also check Manila"),
        "{text}"
    );
}

#[test]
fn the_leads_own_follow_up_is_never_attributed_to_the_user() {
    let mut state = launched_background_agents();
    state.apply_agent_event("a1", &StreamEvent::StreamDone);
    state.resume_agent("a1", "Fetch Warsaw weather", "general-purpose", "p");
    state.apply_agent_event(
        "a1",
        &StreamEvent::Steered {
            text: "and tomorrow?".into(),
        },
    );
    let notice = state
        .apply_agent_event("a1", &StreamEvent::StreamDone)
        .expect("noticed");
    assert!(notice.user_messages.is_empty(), "the lead sent it");
    assert!(!notice.context_text().contains("The user messaged"));
}

#[test]
fn a_user_chat_with_a_settled_foreground_agent_owes_the_lead_a_notice() {
    // 前台 agent 的答案经它的分组到达 lead —— 但分组结算之后用户发起的
    // 聊天没有别的回程，没有通知 lead 就永远不知道这场对话发生过。
    let mut state = foreground_group();
    for id in ["a1", "a2"] {
        state.apply_agent_event(id, &StreamEvent::StreamDone);
    }
    state.finish_agent_group(
        false,
        &[call_done("a1", "done", true), call_done("a2", "done", true)],
    );
    state.agent_chat("a1", "and tomorrow?");
    let run = state.agent("a1").expect("on the roster");
    assert_eq!(run.status, AgentStatus::Running);
    state.apply_agent_event("a1", &StreamEvent::Chunk("31°C".into()));
    let notice = state
        .apply_agent_event("a1", &StreamEvent::StreamDone)
        .expect("the user's conversation is reported to the lead");
    assert_eq!(notice.user_messages, ["and tomorrow?"]);
    assert_eq!(notice.result, "31°C");
}

#[test]
fn a_foreground_agent_steered_in_its_live_group_resolves_with_the_group() {
    // 还在组里：组的结果带着答案（也会自己点名用户的消息），所以不欠通知。
    let mut state = foreground_group();
    state.queue_agent_chat("a1", "also check Manila");
    state.apply_agent_event(
        "a1",
        &StreamEvent::Steered {
            text: "also check Manila".into(),
        },
    );
    assert!(
        state
            .apply_agent_event("a1", &StreamEvent::StreamDone)
            .is_none()
    );
}

#[test]
fn each_notice_names_only_the_messages_its_own_run_answered() {
    let mut state = launched_background_agents();
    state.queue_agent_chat("a1", "also check Manila");
    state.apply_agent_event(
        "a1",
        &StreamEvent::Steered {
            text: "also check Manila".into(),
        },
    );
    let first = state
        .apply_agent_event("a1", &StreamEvent::StreamDone)
        .expect("noticed");
    assert_eq!(first.user_messages, ["also check Manila"]);
    state.agent_chat("a1", "and Cebu?");
    let second = state
        .apply_agent_event("a1", &StreamEvent::StreamDone)
        .expect("noticed");
    assert_eq!(second.user_messages, ["and Cebu?"]);
}

#[test]
fn a_user_stop_after_a_chat_names_the_chat() {
    let mut state = launched_background_agents();
    state.queue_agent_chat("a1", "also check Manila");
    state.apply_agent_event(
        "a1",
        &StreamEvent::Steered {
            text: "also check Manila".into(),
        },
    );
    let Some(AgentStop::Stopped(Some(notice))) = state.stop_agent("a1") else {
        panic!("a running background agent's stop owes a notice");
    };
    assert_eq!(notice.user_messages, ["also check Manila"]);
}

#[test]
fn the_notice_lists_each_user_message_under_the_outcome() {
    let notice = crate::app::AgentNotice {
        id: "a1".into(),
        description: "Fetch weather".into(),
        status: AgentStatus::Done,
        secs: 35,
        result: "31°C".into(),
        timestamp: String::new(),
        user_messages: vec!["also check Manila".into(), "two\nlines".into()],
        resumed: false,
    };
    assert_eq!(
        notice.context_text(),
        "[background agent] Agent \"Fetch weather\" (a1) completed in 35s.\n\
         The user messaged this agent directly in its session view — these \
         came from the user, not from you:\n\
         - also check Manila\n\
         - two\n  lines\n\
         Final response:\n31°C"
    );
}

// --- A settled agent the user starts again (`docs/agents/agent-tools.md`) ---

/// 一个在 lead 回合里失败的孤立前台 agent，分组已经以失败结算 —— lead 就
/// 这样在它缺席的情况下继续。
fn failed_foreground_agent() -> App {
    let mut state = App::new();
    state.begin_stream();
    state.start_agent_group(false, &agent_specs(false)[..1]);
    state.set_agent_runtime("a1", std::time::Duration::from_secs(42));
    assert!(
        state
            .apply_agent_event("a1", &StreamEvent::Error("502 Bad Gateway".into()))
            .is_none(),
        "its group's result carries the failure"
    );
    state.finish_agent_group(
        false,
        &[call_done("a1", "[agent failed: 502 Bad Gateway]", false)],
    );
    state
}

#[test]
fn a_user_message_that_resumes_a_failed_agent_tells_the_lead_at_once() {
    // 被报告的缺口：lead 读到 `[agent failed: …]` 后继续，随后用户在会话
    // 视图里给 agent 发消息、它又接过任务 —— lead 却要等那次运行结束才听说，
    // 于是一直以为 agent 失败了。让已结算 agent 复活的那条消息，在运行开始
    // 时就欠 lead 一个通知。
    let mut state = failed_foreground_agent();
    let notice = state
        .agent_chat("a1", "the gateway is back, carry on")
        .expect("a settled agent the user resumed owes the lead a notice");
    assert!(notice.resumed);
    assert_eq!(notice.id, "a1");
    assert_eq!(
        notice.status,
        AgentStatus::Failed,
        "how the run before it ended — what the lead last heard"
    );
    assert_eq!(notice.user_messages, ["the gateway is back, carry on"]);
    assert_eq!(
        notice.headline(),
        "Agent \"Fetch Warsaw weather\" was resumed by user"
    );
    let text = notice.context_text();
    assert!(
        text.starts_with(
            "[background agent] Agent \"Fetch Warsaw weather\" (a1) is running again: \
             the user resumed it after it failed."
        ),
        "{text}"
    );
    assert!(text.contains("- the gateway is back, carry on"), "{text}");
    assert!(!text.contains("Final response"), "no answer yet: {text}");
    assert_eq!(
        state.agent("a1").expect("on the roster").status,
        AgentStatus::Running,
        "the continuation runs"
    );
}

#[test]
fn reviving_a_finished_agent_tells_the_lead_too() {
    // 不只有失败会过时：用户还在聊的已完成 agent 又工作了，而拿着它答案的
    // lead 不能把它正在碰的文件当成已定局。
    let mut state = App::new();
    state.begin_stream();
    state.start_agent_group(false, &agent_specs(false)[..1]);
    state.apply_agent_event("a1", &StreamEvent::Chunk("31°C".into()));
    state.apply_agent_event("a1", &StreamEvent::StreamDone);
    state.finish_agent_group(false, &[call_done("a1", "31°C", true)]);
    let notice = state
        .agent_chat("a1", "and tomorrow?")
        .expect("a finished agent the user resumed owes the lead a notice");
    assert!(notice.resumed);
    assert_eq!(notice.status, AgentStatus::Done);
    assert!(
        notice.context_text().contains("after it finished."),
        "{}",
        notice.context_text()
    );
}

#[test]
fn a_resume_the_lead_still_waits_on_is_carried_by_its_group() {
    // 前台组里仍在等待的成员：lead 的等待循环把续写运行的答案当作成员的
    // 结果，并自己点名用户的消息 —— 通知会告诉它两遍。
    let mut state = foreground_group();
    state.apply_agent_event("a1", &StreamEvent::Error("502 Bad Gateway".into()));
    assert!(state.agent_chat("a1", "carry on").is_none());
    assert_eq!(
        state.agent("a1").expect("on the roster").status,
        AgentStatus::Running,
        "the run still starts"
    );
}

#[test]
fn a_message_landing_after_the_agent_settled_tells_the_lead_it_resumed() {
    // 在 agent 写最后一条回复时敲入：排队、运行结算时仍未读，agent 自己的
    // 线程用它开始下一次运行（docs/input/queue.md）。lead 已经听说 agent
    // 结束，所以也必须听说用户又启动了它。
    let mut state = launched_background_agents();
    state.queue_agent_chat("a1", "also check Manila");
    let finished = state
        .apply_agent_event("a1", &StreamEvent::StreamDone)
        .expect("a background settle owes a notice");
    assert!(!finished.resumed);
    let notice = state
        .apply_agent_event(
            "a1",
            &StreamEvent::Steered {
                text: "also check Manila".into(),
            },
        )
        .expect("the user's message started it again");
    assert!(notice.resumed);
    assert_eq!(notice.status, AgentStatus::Done);
    assert_eq!(notice.user_messages, ["also check Manila"]);
    assert!(
        notice.context_text().contains("after it finished."),
        "{}",
        notice.context_text()
    );
}

#[test]
fn the_leads_own_resume_owes_it_no_resume_notice() {
    // `agentsend` started the run: the lead knows.
    let mut state = launched_background_agents();
    state.apply_agent_event("a1", &StreamEvent::StreamDone);
    state.resume_agent("a1", "Fetch Warsaw weather", "general-purpose", "p");
    assert!(
        state
            .apply_agent_event(
                "a1",
                &StreamEvent::Steered {
                    text: "and tomorrow?".into(),
                },
            )
            .is_none()
    );
}

#[test]
fn a_chat_with_an_agent_still_at_work_owes_no_resume_notice() {
    // 什么都没结算，所以 lead 的印象 —— agent 正在做它的任务 —— 仍然成立；
    // 答案的通知会点名那条消息。
    let mut state = launched_background_agents();
    assert!(state.agent_chat("a1", "also check Manila").is_none());
}

#[test]
fn a_resume_leaves_the_recorded_group_entry_as_its_last_run_ended() {
    // Ctrl+O 单元格保留 lead 读到的结果，直到续写运行报告自己的：续写不是
    // 结果。
    let mut state = failed_foreground_agent();
    let notice = state.agent_chat("a1", "carry on").expect("owed");
    let generation = state.history_generation();
    state.settle_agent_completion(&notice);
    assert_eq!(
        state.history_generation(),
        generation,
        "nothing to re-render"
    );
    let Some(HistoryItem::AgentGroup(group)) = state
        .conversation
        .history
        .iter()
        .find(|item| matches!(item, HistoryItem::AgentGroup(_)))
    else {
        panic!("group recorded");
    };
    assert_eq!(group.agents[0].status, AgentStatus::Failed);
    assert_eq!(group.agents[0].secs, 42);
}

#[test]
fn a_resume_notice_says_the_agent_works_again_and_quotes_the_user() {
    let notice = |status| crate::app::AgentNotice {
        id: "a1".into(),
        description: "Build the frontend".into(),
        status,
        secs: 0,
        result: String::new(),
        timestamp: String::new(),
        user_messages: vec!["the API key is set now".into()],
        resumed: true,
    };
    assert_eq!(
        notice(AgentStatus::Failed).context_text(),
        "[background agent] Agent \"Build the frontend\" (a1) is running again: the \
         user resumed it after it failed. It continues its own conversation, and you \
         will be notified with its final response when it finishes. Leave its task to \
         it — don't redo the work or launch another agent for it; if you need its \
         result to go on, agentoutput with `wait` blocks until it finishes.\n\
         The user messaged this agent directly in its session view — these came from \
         the user, not from you:\n\
         - the API key is set now"
    );
    for (status, after) in [
        (AgentStatus::Done, "after it finished."),
        (AgentStatus::Interrupted, "after it was stopped."),
    ] {
        let text = notice(status).context_text();
        assert!(text.contains(after), "{text}");
    }
    assert_eq!(
        notice(AgentStatus::Done).headline(),
        "Agent \"Build the frontend\" was resumed by user"
    );
}
