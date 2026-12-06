//! How subagents reach the screen (`docs/agents/agent-tool.md`).

use super::*;
use crate::ui::agent::{AgentCellView, agent_cell_lines, agent_group_full_lines};
use crate::ui::live::preview_lines;
use crate::ui::theme::{
    TOOL_BULLET, TOOL_PULSE_PERIOD, tool_dim_color, tool_fail_color, tool_ok_color,
    tool_output_color, tool_running_color,
};
use crate::ui::wrap::cols;

/// Flatten rendered lines to plain strings.
fn rows(lines: &[Line]) -> Vec<String> {
    lines.iter().map(plain).collect()
}

/// A group cell carrying `entries`; `background` marks a `run_in_background`
/// launch.
fn group(
    entries: Vec<zeroth_model::types::AgentGroupEntry>,
    background: bool,
) -> zeroth_model::types::AgentGroup {
    zeroth_model::types::AgentGroup {
        agents: entries,
        background,
        batch: None,
        timestamp: String::new(),
    }
}

/// An app already streaming, with a live group announced for `specs`.
fn live(specs: &[zeroth_model::events::AgentSpec]) -> App {
    let mut app = App::new();
    app.begin_stream();
    app.start_agent_group(false, specs);
    app
}

/// A `ToolStart` event as one subagent would report it.
fn started(name: &str, args: &str, detail: Option<&str>) -> zeroth_model::events::StreamEvent {
    zeroth_model::events::StreamEvent::ToolStart {
        args: args.into(),
        call_id: None,
        name: name.into(),
        detail: detail.map(Into::into),
        arguments: None,
    }
}

/// The matching `ToolEnd`.
fn ended(output: &str, ok: bool) -> zeroth_model::events::StreamEvent {
    zeroth_model::events::StreamEvent::ToolEnd {
        output: output.into(),
        call_id: None,
        ok,
        truncated: false,
        run: zeroth_model::events::ToolRun::default(),
    }
}

/// A settled-notice fixture; the timestamp is irrelevant to every caller.
fn notice(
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

/// A `ToolBatch` event over the given `(name, args)` pairs.
fn batch_calls(pairs: &[(&str, &str)]) -> zeroth_model::events::StreamEvent {
    zeroth_model::events::StreamEvent::ToolBatch(
        pairs
            .iter()
            .map(|(name, args)| zeroth_model::events::ToolCallSummary {
                args: (*args).into(),
                call_id: None,
                name: (*name).into(),
            })
            .collect(),
    )
}

/// A settled group entry with the weather fixture's numbers.
fn entry(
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

/// A subagent stream already open in its own session view.
fn streaming_view(text: &str) -> App {
    let mut app = live(&[spec("a1", "Table demo", false)]);
    app.apply_agent_event(
        "a1",
        &zeroth_model::events::StreamEvent::Chunk(text.to_string()),
    );
    app.open_agent_view("a1");
    app
}

/// The verb pair the agent session view's status wears for `id`.
fn view_verbs(app: &App, id: &str) -> (&'static str, &'static str) {
    let status = agent_view_status(app.agent(id).expect("listed"));
    (status.verb, status.done_verb)
}

/// The summary an agent recorded for itself when it settled.
fn view_summary(app: &App, id: &str) -> zeroth_model::status::TurnSummary {
    match app.agent(id).expect("listed").history.last() {
        Some(HistoryItem::Summary(summary)) => summary.clone(),
        other => panic!("settling must record a summary, found {other:?}"),
    }
}

/// Assert that the strip reserves exactly `count` rows for this app.
fn assert_reserved(mut app: App, count: usize, width: u16) {
    app.set_stream_preview_rows(u16::try_from(count).unwrap());
    assert_eq!(usize::from(preview_rows(&app, width)), count);
}

/// The session path policy used by the path tests: launched in
/// `/home/devuser/Codes/tests`, home at `/home/devuser`.
fn session_paths() -> PathDisplay {
    PathDisplay::new(
        "/home/devuser/Codes/tests",
        Some(std::path::PathBuf::from("/home/devuser")),
    )
}

// ===== tree cells =====

#[test]
fn agent_group_lines_render_the_finished_tree() {
    use zeroth_model::types::AgentStatus;
    let finished = group(
        vec![
            entry("a1", "Fetch Warsaw", AgentStatus::Done),
            entry("a2", "Fetch Manila", AgentStatus::Done),
        ],
        false,
    );
    let rendered = rows(&agent_group_lines(&finished, 80));
    assert_eq!(rendered[0], "● 2 agents finished (ctrl+o to expand)");
    assert_eq!(
        rendered[1],
        "   ├ Fetch Warsaw · 2 tool uses · 16.1k tokens"
    );
    assert_eq!(rendered[2], "   │ ⎿  Done");
    assert_eq!(
        rendered[3],
        "   └ Fetch Manila · 2 tool uses · 16.1k tokens"
    );
    assert_eq!(rendered[4], "     ⎿  Done");
    // All clean → green dot; one interruption turns it red.
    let header = agent_group_lines(&finished, 80);
    assert_eq!(header[0].spans[0].style.fg, Some(tool_ok_color()));
    let mut halted = finished;
    halted.agents[1].status = AgentStatus::Interrupted;
    let redrawn = agent_group_lines(&halted, 80);
    assert_eq!(redrawn[0].spans[0].style.fg, Some(tool_fail_color()));
    assert_eq!(plain(&redrawn[4]), "     ⎿  Interrupted");
}

#[test]
fn agent_group_lines_render_the_background_launch() {
    use zeroth_model::types::AgentStatus;
    let launched = group(
        vec![
            entry("a1", "Fetch Warsaw", AgentStatus::Running),
            entry("a2", "Fetch Manila", AgentStatus::Running),
        ],
        true,
    );
    let rendered = rows(&agent_group_lines(&launched, 80));
    assert_eq!(
        rendered[0],
        "● 2 background agents launched (↓ to manage · ctrl+o to expand)"
    );
    assert_eq!(rendered[1], "   ├ Fetch Warsaw");
    assert_eq!(rendered[2], "   └ Fetch Manila");
    assert_eq!(rendered.len(), 3, "rows carry descriptions, not status");
}

#[test]
fn a_lone_committed_agent_renders_done_with_the_expand_hint() {
    use zeroth_model::types::AgentStatus;
    let settled = group(
        vec![entry(
            "a1",
            "Fetch current weather in Warsaw",
            AgentStatus::Done,
        )],
        false,
    );
    let rendered = rows(&agent_group_lines(&settled, 80));
    assert_eq!(rendered[0], "● Agent(Fetch current weather in Warsaw)");
    assert_eq!(rendered[1], "  ⎿  Done (2 tool uses · 16.1k tokens · 39s)");
    assert_eq!(rendered[2], "  (ctrl+o to expand)");
    // Interrupted: a red footer without the counts.
    let mut halted = settled.clone();
    halted.agents[0].status = AgentStatus::Interrupted;
    let rendered = rows(&agent_group_lines(&halted, 80));
    assert_eq!(rendered[1], "  ⎿  Interrupted");
    // A lone background launch keeps the manage row; its trailing ctrl+o hint
    // also says the cell expands in the transcript.
    let mut launch = settled;
    launch.background = true;
    launch.agents[0].status = AgentStatus::Running;
    let rendered = rows(&agent_group_lines(&launch, 80));
    assert_eq!(rendered[0], "● Agent(Fetch current weather in Warsaw)");
    assert_eq!(
        rendered[1],
        "  ⎿  Running in the background (↓ to manage · ctrl+o to expand)"
    );
    assert_eq!(
        rendered.len(),
        2,
        "the backgrounded cell has no separate expand row"
    );
}

#[test]
fn agent_durations_humanize_past_a_minute() {
    // Both the done phrase and the completion notice read `6m 2s`, never a
    // bare `362s`: everywhere a runtime is shown it goes through the status
    // line's format_elapsed (the reported fix).
    use zeroth_model::types::AgentStatus;
    let mut slow = entry("a1", "Count 1-100 with sleep", AgentStatus::Done);
    slow.secs = 362;
    let rendered = rows(&agent_group_lines(&group(vec![slow], false), 80));
    assert_eq!(
        rendered[1],
        "  ⎿  Done (2 tool uses · 16.1k tokens · 6m 2s)"
    );
    let finished = notice(
        "a1",
        "Count 1-100 with sleep",
        AgentStatus::Done,
        362,
        "",
        Vec::new(),
        false,
    );
    assert_eq!(
        rows(&agent_notice_lines(&finished, 100))[0],
        "● Agent \"Count 1-100 with sleep\" finished · 6m 2s"
    );
}

#[test]
fn a_resume_notice_wears_the_system_notice_bullet() {
    // Pulling a finished agent back up (docs/agents/agent-tools.md) is neither
    // an answer nor a failure, so it is neither green nor red — it uses the
    // informational cyan of system notices.
    let resumed = notice(
        "a1",
        "Build the frontend",
        zeroth_model::types::AgentStatus::Failed,
        0,
        "",
        vec!["carry on".into()],
        true,
    );
    let lines = agent_notice_lines(&resumed, 100);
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
fn agent_cell_lines_expand_prompt_response_and_done() {
    use zeroth_model::types::AgentStatus;
    let settled = group(vec![entry("a1", "Fetch Warsaw", AgentStatus::Done)], false);
    let rendered = rows(&agent_group_full_lines(
        &settled,
        100,
        &PathDisplay::VERBATIM,
    ));
    // The id rides the header so it matches the main agent's references
    // (docs/agents/agent-tools.md).
    assert_eq!(rendered[0], "● Agent(Fetch Warsaw) · a1");
    assert_eq!(rendered[1], "  ⎿  Prompt:");
    assert_eq!(rendered[2], "       What is the weather in Fetch Warsaw?");
    assert!(rendered.contains(&"     Bash(curl wttr.in)".to_string()));
    assert!(rendered.contains(&"  ⎿  Response:".to_string()));
    assert!(rendered.contains(&"       It is 19°C.".to_string()));
    assert!(
        rendered
            .last()
            .unwrap()
            .contains("Done (2 tool uses · 16.1k tokens · 39s)")
    );
    // An interrupted agent instead closes on a bare Interrupted footer.
    let mut halted = settled;
    halted.agents[0].status = AgentStatus::Interrupted;
    let rendered = rows(&agent_group_full_lines(
        &halted,
        100,
        &PathDisplay::VERBATIM,
    ));
    assert_eq!(rendered.last().unwrap(), "  ⎿  Interrupted");
}

#[test]
fn the_transcript_expands_agent_groups_and_notices() {
    use zeroth_model::types::AgentStatus;
    let mut app = App::new();
    app.conversation.history.push(HistoryItem::AgentGroup(group(
        vec![entry("a1", "Fetch Warsaw", AgentStatus::Done)],
        false,
    )));
    app.conversation
        .history
        .push(HistoryItem::AgentNotice(notice(
            "a1",
            "Fetch Warsaw",
            AgentStatus::Done,
            35,
            "19°C",
            Vec::new(),
            false,
        )));
    let rendered = rows(&transcript_lines(&app, 100));
    assert!(rendered.contains(&"● Agent(Fetch Warsaw) · a1".to_string()));
    assert!(
        rendered
            .iter()
            .any(|t| t == "● Agent \"Fetch Warsaw\" finished · 35s")
    );
}

// ===== live cells =====

#[test]
fn a_lone_live_agent_renders_the_tool_cell_shape() {
    let mut app = live(&[spec("a1", "Fetch Warsaw", false)]);
    // Announced but eventless: the cell holds `⎿ Initializing…`.
    let before = rows(&live_agent_group_lines(&app, 80));
    assert_eq!(before[0], "● Agent(Fetch Warsaw)");
    assert_eq!(before[1], "  ⎿  Initializing…");
    // The strip and this walk agree on height (the box/cursor contract).
    assert_eq!(usize::from(preview_rows(&app, 80)), before.len());
    // A running tool shows the *same* dim activity line as the tree — the
    // model's description when it gave one — never a white wrapped
    // `Bash(...)` header above `Running…` (docs/agents/agent-tool.md).
    app.apply_agent_event(
        "a1",
        &started(
            "Bash",
            "sleep 10 && curl -s https://api.open-meteo.com/v1/forecast",
            Some("Fetching Warsaw weather"),
        ),
    );
    let lines = live_agent_group_lines(&app, 44);
    let after = rows(&lines);
    assert_eq!(after[0], "● Agent(Fetch Warsaw)");
    assert_eq!(after[1], "  ⎿  Bash: Fetching Warsaw weather");
    assert_eq!(after.len(), 2, "one row for the state: {after:?}");
    assert!(
        lines[1]
            .spans
            .iter()
            .all(|s| s.style.fg == Some(tool_dim_color())),
        "the whole row is dim: {:?}",
        lines[1]
    );
    assert_eq!(usize::from(preview_rows(&app, 44)), after.len());
    // Between calls the sticky activity row stays — it never becomes
    // `Working…`.
    app.apply_agent_event("a1", &ended("+19°C", true));
    assert_eq!(
        rows(&live_agent_group_lines(&app, 80))[1],
        "  ⎿  Bash: Fetching Warsaw weather"
    );
    // …and painting the live region satisfies that debug_assert too.
    let area = Rect::new(0, 0, 80, 24);
    let mut buf = Buffer::empty(area);
    render_live(area, &mut buf, &app);
}

#[test]
fn a_lone_live_agents_tool_row_clips_instead_of_wrapping() {
    // A call without a description wears the plain `Name: args` shape; when
    // too long it is **clipped**, not wrapped into extra rows under the live
    // counter — and the row stays dim (docs/agents/agent-tool.md).
    let mut app = live(&[spec("a1", "Fetch Warsaw", false)]);
    app.apply_agent_event(
        "a1",
        &started(
            "Bash",
            "sleep 10 && curl -s https://api.open-meteo.com/v1/forecast?latitude=52",
            None,
        ),
    );
    let lines = live_agent_group_lines(&app, 44);
    let rendered = rows(&lines);
    assert_eq!(
        rendered.len(),
        2,
        "header plus one clipped row: {rendered:?}"
    );
    assert!(
        rendered[1].starts_with("  ⎿  Bash: sleep 10 && curl"),
        "{}",
        rendered[1]
    );
    assert!(
        rendered[1].ends_with('…'),
        "the cut is marked: {}",
        rendered[1]
    );
    assert!(
        cols(&rendered[1]) <= 44,
        "clipped at the width: {}",
        rendered[1]
    );
    assert!(
        lines[1]
            .spans
            .iter()
            .all(|s| s.style.fg == Some(tool_dim_color())),
        "the whole row is dim: {:?}",
        lines[1]
    );
    assert_eq!(usize::from(preview_rows(&app, 44)), rendered.len());
}

#[test]
fn a_lone_live_agent_shows_what_it_is_saying() {
    // The picture the request asked for (docs/agents/agent-progress.md): while
    // an agent talks, its row is what it said — `Agent: …`, alongside
    // `Bash: …` and `Write: …` — dimmed and clipped like every other row.
    let mut app = live(&[spec("a1", "Gather GitHub contexts for user devuser", false)]);
    app.apply_agent_event(
        "a1",
        &zeroth_model::events::StreamEvent::Chunk(
            "The profile lists 42 public repos.\n\nLet me fetch the repositories next.".into(),
        ),
    );
    let lines = live_agent_group_lines(&app, 80);
    let shown = rows(&lines);
    assert_eq!(shown[0], "● Agent(Gather GitHub contexts for user devuser)");
    assert_eq!(shown[1], "  ⎿  Agent: Let me fetch the repositories next.");
    assert_eq!(shown.len(), 2, "one row for the state: {shown:?}");
    assert!(
        lines[1]
            .spans
            .iter()
            .all(|s| s.style.fg == Some(tool_dim_color())),
        "the whole row is dim: {:?}",
        lines[1]
    );
    assert_eq!(usize::from(preview_rows(&app, 80)), shown.len());
    let narrow = rows(&live_agent_group_lines(&app, 30));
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
    let mut app = live(&[
        spec("a1", "Fetch Warsaw", false),
        spec("a2", "Fetch Manila", false),
    ]);
    app.apply_agent_event(
        "a1",
        &zeroth_model::events::StreamEvent::Chunk("Checking the Warsaw forecast first.".into()),
    );
    app.apply_agent_event(
        "a2",
        &started(
            "Bash",
            "curl wttr.in/Manila",
            Some("Fetching Manila weather"),
        ),
    );
    let shown = rows(&live_agent_group_lines(&app, 90));
    assert!(
        shown[2].ends_with("⎿  Agent: Checking the Warsaw forecast first."),
        "{}",
        shown[2]
    );
    assert!(
        shown[4].ends_with("⎿  Bash: Fetching Manila weather"),
        "{}",
        shown[4]
    );
}

#[test]
fn a_multi_agent_tree_keeps_the_sticky_tool_activity() {
    let mut app = live(&[
        spec("a1", "Fetch Warsaw", false),
        spec("a2", "Write a game", false),
    ]);
    app.apply_agent_event(
        "a1",
        &started(
            "Bash",
            "curl wttr.in/Warsaw",
            Some("Fetching Warsaw weather"),
        ),
    );
    for event in [
        started("Write", "game.py", None),
        // Resolving the call leaves the activity row in place — sticky, with no
        // `Working…` between calls.
        ended("Created game.py (10 lines)", true),
    ] {
        app.apply_agent_event("a2", &event);
    }
    let shown = rows(&live_agent_group_lines(&app, 90));
    assert_eq!(shown[0], "● Running 2 agents… (ctrl+o to expand)");
    assert!(
        shown[2].ends_with("⎿  Bash: Fetching Warsaw weather"),
        "{}",
        shown[2]
    );
    // A call without a description gets the plain `Name: args` shape.
    assert!(shown[4].ends_with("⎿  Write: game.py"), "{}", shown[4]);
}

#[test]
fn a_live_agent_groups_bullet_blinks_like_a_running_tool() {
    // The tree header is this turn's "something happening" dot, so it blinks
    // on the same clock as a running tool cell — mixed turns show both at
    // once and must not drift (`docs/ui/tool-pulse.md`): first the resting
    // grey, then a width-matched blank, so the header text never shifts.
    let mut app = live(&[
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

// ===== footer roster =====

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
    let rendered = rows(&agent_list_lines(&app, 100));
    assert_eq!(rendered[0], "");
    assert_eq!(rendered[1], "  ● main");
    assert!(
        rendered[2].starts_with("  ◯ general-purpose  Fetch current weather and time in Warsaw"),
        "{}",
        rendered[2]
    );
    assert!(rendered[2].ends_with(" 48s"), "{}", rendered[2]);
    // A narrow width clips the description but never the trailing runtime.
    let narrow = rows(&agent_list_lines(&app, 46));
    assert!(narrow[2].contains('…'), "{}", narrow[2]);
    assert!(narrow[2].ends_with(" 48s"), "{}", narrow[2]);
}

#[test]
fn the_roster_highlight_follows_the_viewed_session_and_the_marker_the_selection() {
    // The reported fix (docs/agents/agent-tool.md): the filled `●` and the
    // bright row mark the **session being viewed** — opening an agent's view
    // moves the highlight onto that agent, off `main` — while `❯` belongs only
    // to the current ↑/↓ selection and leaves when Enter/Esc hands the keys
    // back to the composer.
    let mut app = live(&[spec("a1", "Count 1 to 100 with 1 second sleep", false)]);
    // Main is the viewed session: `● main` in white bold, the agent row a dim
    // `◯`, and — with no active selection — no `❯` anywhere.
    let rendered = rows(&agent_list_lines(&app, 100));
    assert_eq!(rendered[1], "  ● main");
    assert!(
        rendered[2].starts_with("  ◯ general-purpose"),
        "{}",
        rendered[2]
    );
    assert!(
        !rendered.iter().any(|t| t.contains('❯')),
        "no selection marker at rest: {rendered:?}"
    );
    // Open the agent's session view; the highlight follows.
    app.open_agent_view("a1");
    let lines = agent_list_lines(&app, 100);
    let rendered = rows(&lines);
    assert_eq!(rendered[1], "  ◯ main", "main loses the filled bullet");
    assert!(
        rendered[2].starts_with("  ● general-purpose"),
        "the viewed agent gains it: {}",
        rendered[2]
    );
    assert!(
        !rendered.iter().any(|t| t.contains('❯')),
        "entering the view returns the keys to the composer — the ❯ leaves \
         with the selection: {rendered:?}"
    );
    // The viewed row is lit; main is dim.
    assert_eq!(lines[1].spans[1].style.fg, Some(tool_dim_color()));
    assert_eq!(lines[2].spans[1].style.fg, Some(tool_output_color()));
    // An active ↓ selection still shows `❯` (in cyan) on the selected row —
    // inside the view the first ↓ lands on the viewed agent (the remembered
    // selection), and the second has nowhere left to go.
    use zeroth_model::input::{KeyCode, KeyEvent, KeyModifiers};
    app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    assert_eq!(app.agent_selection(), Some(1));
    let rendered = rows(&agent_list_lines(&app, 100));
    assert!(
        rendered[2].starts_with("❯ ● general-purpose"),
        "{}",
        rendered[2]
    );
}

#[test]
fn a_finished_roster_rows_bullet_is_green_for_its_linger() {
    // The linger window (docs/agents/agent-tool.md) exists so the row can be
    // **read**: while it waits out the sweep a finished agent's `◯` wears the
    // tool green (red if it was stopped), and green wins over the selection
    // colour.
    let mut app = live(&[spec("a1", "Fetch Warsaw", false)]);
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
    // Selecting the row keeps the verdict colour on the dot.
    use zeroth_model::input::{KeyCode, KeyEvent, KeyModifiers};
    app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    let lines = agent_list_lines(&app, 100);
    assert!(plain(&lines[2]).starts_with("❯ ◯ general-purpose"));
    assert_eq!(lines[2].spans[1].style.fg, Some(tool_ok_color()));
    // A sibling stopped with x switches to the failure red.
    let mut app = live(&[spec("a1", "Fetch Warsaw", false)]);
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
    app.apply_agent_event("a1", &started("Bash", "curl wttr.in", None));
    app.open_agent_view("a1");
    // The preview shows the **agent's** running tool, not the main group's.
    let area = Rect::new(0, 0, 80, 24);
    let mut buf = Buffer::empty(area);
    render_live(area, &mut buf, &app);
    let all: String = (0..24).map(|y| row(&buf, y, 80) + "\n").collect();
    assert!(all.contains("Bash(curl wttr.in)"), "{all}");
    // The label is **embedded in** the top rule — `─ Fetch Warsaw ─`, with one
    // space after the text before the rule resumes, so it reads as part of
    // the frame rather than hanging off its end
    // (docs/agents/agent-tool.md).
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
fn a_long_agent_description_is_clipped_so_the_composer_rule_survives() {
    // The reported bug: a verbose `description` filled the whole top rule, and
    // ratatui's right-aligned title pushed an over-wide row off its **left**
    // edge, so the frame read as a sentence plus a lone `─` — the head of the
    // description gone, the rule gone. The label is now clipped to at most
    // half the rule and ends in `…` (docs/agents/agent-tool.md).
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
    // The composer's top rule is the row directly above the `❯` prompt.
    let rendered: Vec<String> = (0..24).map(|y| row(&buf, y, 76)).collect();
    let prompt = rendered
        .iter()
        .position(|r| r.starts_with('❯'))
        .expect("the composer prompt");
    // Half of 76 columns is still a rule; the label keeps the description's
    // **head**, ends in `…`, and the trailing rule still closes the frame.
    assert_eq!(
        rendered[prompt - 1].trim_end(),
        format!("{} An agent tasked with confirming it… ─", "─".repeat(38))
    );
}

#[test]
fn the_composer_label_keeps_a_short_description_whole_and_gives_up_on_a_narrow_rule() {
    use crate::ui::agent::agent_view_rule_label;
    let long = "An agent tasked with confirming its status and acknowledging \
                the requested description length";
    // Within budget nothing is clipped — the ordinary case pads both sides for
    // the rule.
    assert_eq!(
        agent_view_rule_label("Fetch Warsaw", 80).as_deref(),
        Some(" Fetch Warsaw ")
    );
    // A rule wide enough for the sentence shows the whole sentence.
    assert_eq!(
        agent_view_rule_label(long, 400).as_deref(),
        Some(format!(" {long} ").as_str())
    );
    // Past budget the **head** survives (the reason the agent exists), marked
    // with `…`, and the whole label — padding and trailing rule included —
    // stays within half the rule at every width.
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
    // A rule too narrow for the mark **and** one real character beside it
    // shows no label at all: a lone ` … ─` points at nothing, and the frame
    // is worth more than the hint.
    assert_eq!(agent_view_rule_label(long, 9), None);
    assert_eq!(agent_view_rule_label(long, 8), None);
    assert_eq!(agent_view_rule_label(long, 6), None);
    assert_eq!(agent_view_rule_label(long, 0), None);
    // …but a description that **fits** still shows at that width: the space is
    // reserved for the mark, and with nothing to clip it need not be spent
    // (width 8 → a one-column budget).
    assert_eq!(agent_view_rule_label("x", 8).as_deref(), Some(" x "));
}

#[test]
fn the_composer_label_is_a_lit_chip_in_the_themes_accent() {
    // The fill the user asked for: the `── Greet user ─` label on an agent
    // session view's top rule becomes a **chip** — the theme accent underneath
    // and the on-accent ink on top, dressed exactly like a focused footer chip
    // — so "which conversation is this composer feeding" is readable at a
    // glance instead of dim text in a dim rule. The fill covers only the
    // label's own padding: the rule before it and its trailing rule keep the
    // border colour and no background (docs/agents/agent-tool.md).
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
        let rendered: Vec<String> = (0..24).map(|y| row(buf, y, 76)).collect();
        let prompt = rendered
            .iter()
            .position(|r| r.starts_with('❯'))
            .expect("the composer prompt");
        let y = u16::try_from(prompt - 1).expect("a small row");
        assert_eq!(
            rendered[usize::from(y)].trim_end(),
            format!("{} Greet user ─", "─".repeat(63)),
            "the row's text is what it always was"
        );
        y
    };
    let mut buf = Buffer::empty(area);
    let y = render(&mut buf);
    // A 63-cell rule, a 12-column ` Greet user ` chip, then the trailing rule.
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
    // The chip follows the **active** theme — here Mocha's sky on crust — and
    // every theme in the catalog takes its own pair once active, from its
    // table even for ANSI's named cyan/black. The ink is never the fill: a
    // chip with its own colours would ignore the theme.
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

// ===== the agent session view's streaming strip
// (docs/agents/agent-view-streaming.md) =====

/// A half-streamed markdown table — the scene from the user's report.
const FORMING_TABLE: &str = "\
| Language | Year | Typing |
|----------|------|--------|
| Python | 1991 | Dynamic |
| Rust | 2010 | Static |
| Go";

#[test]
fn an_agent_views_strip_previews_the_rows_its_commits_withheld() {
    // The reported bug (docs/agents/agent-view-streaming.md): the view's
    // commits go through `StreamRender`, which withholds a forming table
    // **whole** — so the strip must show that whole block, not whichever single
    // row the batch renderer happened to stop on. `committed ++ preview` is
    // the reply, matching the main view exactly (CLAUDE.md invariant 2).
    let width = 44;
    let mut app = streaming_view(FORMING_TABLE);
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

    // What the boundary injects each frame so the strip reserves the rows it
    // is about to paint (`App::set_stream_preview_rows`).
    app.set_stream_preview_rows(u16::try_from(preview.len()).unwrap());
    let lines = preview_lines(&app, width, Some(&preview), preview_rows(&app, width));
    let shown = rows(&lines);
    assert_eq!(lines.len(), preview.len(), "the whole frontier: {shown:?}");
    // The earlier shipped behaviour, pinned as a contrast: the batch renderer
    // fallback keeps only one row — the table's closing border — so every row
    // above it is missing on screen.
    assert_eq!(
        preview_lines(&app, width, None, preview_rows(&app, width)).len(),
        1,
        "the fallback is the old one-row render"
    );
    assert!(
        shown.iter().any(|t| t.contains("Python")),
        "the grid's rows show, not just its border: {shown:?}"
    );
    // …and the strip reserves exactly the rows it paints (that debug_assert).
    assert_reserved(app, preview.len(), width);
}

#[test]
fn an_agent_views_running_command_tails_its_streamed_output() {
    // Aligned with the main view (docs/ui/tool-streaming.md): a subagent's
    // running `bash` call follows its output in the strip — newest line plus a
    // `+N lines (Ns)` footer — instead of the plain `⎿ Running…` preview.
    use zeroth_model::events::StreamEvent;
    let mut app = live(&[spec("a1", "Ping", false)]);
    app.apply_agent_event("a1", &started("Bash", "ping -c 10 x", None));
    for i in 1..=9 {
        app.apply_agent_event(
            "a1",
            &StreamEvent::ToolOutput {
                chunk: format!("line {i}\n"),
                call_id: None,
            },
        );
    }
    // The footer's `(Ns)` is **the command's** clock — injected per agent like
    // the thinking phase's (`set_agent_command_elapsed`) — never the agent's
    // whole runtime (which its status line shows): a call begun after a minute
    // used to open on `+N lines (60s)`.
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

#[test]
fn an_agent_views_status_verb_rotates_with_its_runtime() {
    // The session view's status rotates verbs on the agent's own clock — the
    // main line's rule (docs/ui/status-indicator.md).
    let mut app = live(&[spec("a1", "Rotate", false)]);
    assert_eq!(
        view_verbs(&app, "a1"),
        ("Working", "Worked"),
        "an agent opens on the first verb"
    );
    app.set_agent_runtime("a1", Duration::from_millis(29_999));
    assert_eq!(view_verbs(&app, "a1").0, "Working");
    app.set_agent_runtime("a1", Duration::from_secs(30));
    assert_eq!(view_verbs(&app, "a1"), ("Generating", "Generated"));
}

#[test]
fn an_agent_turns_summary_names_the_verb_its_view_wore() {
    use zeroth_model::events::StreamEvent;
    let mut app = live(&[spec("a1", "Rotate", false)]);
    app.set_agent_runtime("a1", Duration::from_secs(45)); // `Generating…`
    app.apply_agent_event("a1", &StreamEvent::Chunk("It is 19°C.".into()));
    app.apply_agent_event("a1", &StreamEvent::StreamDone);
    let summary = view_summary(&app, "a1");
    assert_eq!(
        summary.verb, "Generated",
        "the line last said `Generating…`"
    );
    assert_eq!(summary.secs, 45);
}

#[test]
fn an_events_runtime_freeze_never_moves_the_agents_verb() {
    // The boundary pins the runtime as each event lands, so the settle records
    // the exact elapsed — but only a painted frame moves the verb: a turn that
    // ends milliseconds past the rotation without a frame in between still
    // records the verb its view showed.
    use zeroth_model::events::StreamEvent;
    let mut app = live(&[spec("a1", "Rotate", false)]);
    app.set_agent_runtime("a1", Duration::from_millis(29_990)); // the last frame
    app.freeze_agent_runtime("a1", Duration::from_millis(30_010)); // StreamDone lands
    app.apply_agent_event("a1", &StreamEvent::StreamDone);
    let summary = view_summary(&app, "a1");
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
    let mut app = live(&[spec("a1", "Rotate", false)]);
    app.set_agent_runtime("a1", Duration::from_secs(45));
    app.apply_agent_event("a1", &StreamEvent::StreamDone);
    app.agent_chat("a1", "and in Manila?");
    assert_eq!(
        view_verbs(&app, "a1").0,
        "Pondering",
        "never the verb the summary above it just named"
    );
}

#[test]
fn an_agent_views_strip_previews_its_thinking_block() {
    // A reasoning agent shows the same live `● Thinking…` block as the main
    // view, and its status line says `Thinking for Ns`
    // (docs/ui/thinking-stream.md, docs/agents/agent-view-streaming.md).
    use zeroth_model::events::StreamEvent;
    let mut app = live(&[spec("a1", "Think", false)]);
    app.begin_agent_reasoning("a1");
    app.apply_agent_event("a1", &StreamEvent::ThinkingChunk("weighing options".into()));
    app.set_agent_thinking("a1", Duration::from_secs(3));
    app.open_agent_view("a1");
    let lines = preview_lines(&app, 60, None, preview_rows(&app, 60));
    let shown = rows(&lines);
    assert!(shown[0].starts_with("● Thinking…"), "{shown:?}");
    assert!(
        !shown.iter().any(|t| t.contains("weighing options")),
        "运行中的思考块只占标题一行，正文留给 Ctrl+O：{shown:?}"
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
    // The session view's synthesized status is built from this run, so a wait
    // shows here exactly as it does on the main turn
    // (docs/providers/offline.md).
    let mut app = live(&[spec("a1", "Fetch Warsaw", false)]);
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

#[test]
fn an_agent_views_strip_shows_every_waiting_sibling_of_a_parallel_batch() {
    // The main strip paints a parallel batch as the running call over each dim
    // `⎿ Waiting…` sibling, blank-separated
    // (docs/tools/parallel-tools.md). The agent session view puts the same
    // picture on the agent's own queue: its `ToolBatch` fills
    // `AgentRun::tool_queue` exactly as the main turn fills `App::tool_queue`,
    // and `agent_view_preview_lines` walks it through the shared
    // `live_call_lines`.
    let mut app = live(&[spec("a1", "Parallel demo", false)]);
    app.apply_agent_event(
        "a1",
        &batch_calls(&[
            ("Bash", "echo AAA"),
            ("Bash", "echo BBB"),
            ("Bash", "echo CCC"),
        ]),
    );
    app.open_agent_view("a1");
    let width = 60;
    let shown = rows(&preview_lines(&app, width, None, preview_rows(&app, width)));
    assert_eq!(
        shown,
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
    // The reserved count must match the painted one (the strip's
    // `debug_assert`), on the agent branch as on the main one.
    assert_eq!(
        usize::from(preview_rows(&app, width)),
        shown.len(),
        "preview_rows sizes from the same walk"
    );
}

#[test]
fn an_agent_views_running_call_leads_its_waiting_siblings() {
    // Execution inside an agent is ordered exactly as in the main view: only
    // the queue head runs; the rest keep waiting.
    let mut app = live(&[spec("a1", "Parallel demo", false)]);
    app.apply_agent_event(
        "a1",
        &batch_calls(&[("Bash", "echo AAA"), ("Read", "notes.md")]),
    );
    app.apply_agent_event("a1", &started("Bash", "echo AAA", None));
    app.open_agent_view("a1");
    let shown = rows(&preview_lines(&app, 60, None, preview_rows(&app, 60)));
    assert_eq!(shown[0], "● Bash(echo AAA)");
    // The agent's running command carries the same clock phrase as the main
    // strip — zero here, since no per-agent command clock was injected — and
    // counts against its timeout (docs/ui/tool-streaming.md).
    assert_eq!(shown[1], "  ⎿  Running… (0s · wait 2m)", "{shown:?}");
    assert_eq!(shown[3], "● Read(notes.md)");
    assert_eq!(shown[4], "  ⎿  Waiting…", "{shown:?}");
}

#[test]
fn an_agents_ctrl_o_cell_lists_only_the_calls_it_ran() {
    // The cell's `tool_headers` carry no state of their own
    // (`docs/agents/agent-tool.md`: "the nested tool headers the agent ran"),
    // so listing a `⎿ Waiting…` sibling would read as if the agent had run it —
    // and it might never run at all. The running call does count: what it is
    // doing now is also part of what it has done.
    let mut app = live(&[spec("a1", "Batch demo", false)]);
    app.apply_agent_event(
        "a1",
        &batch_calls(&[("Bash", "echo running"), ("Bash", "echo waiting")]),
    );
    app.apply_agent_event("a1", &started("Bash", "echo running", None));
    let run = app.agent("a1").expect("the roster entry");
    let cell = AgentCellView::of_run(run);
    assert_eq!(
        cell.tool_headers,
        vec!["Bash(echo running)".to_string()],
        "only the running call is listed"
    );
}

#[test]
fn an_agent_views_strip_streams_the_subagents_write_like_the_main_one() {
    // Aligned with the main view (docs/ui/write-streaming.md): a subagent's
    // file write enters its session view's cell through the same builder.
    use zeroth_model::events::{StreamEvent, ToolCallFragment};
    let mut app = live(&[spec("a1", "Scaffold", false)]);
    app.apply_agent_event(
        "a1",
        &StreamEvent::ToolCallDelta(ToolCallFragment {
            index: 0,
            name: "write".to_string(),
            arguments: r#"{"path":"a.py","content":"one\ntwo"#.to_string(),
        }),
    );
    app.open_agent_view("a1");
    let reserved = preview_rows(&app, 60);
    let lines = preview_lines(&app, 60, None, reserved);
    assert_eq!(usize::from(reserved), lines.len(), "the count is the paint");
    assert_eq!(
        rows(&lines),
        [
            "● Write(a.py)",
            "  ⎿  Writing 2 lines…",
            "      1 one",
            "      2 two",
        ]
    );
}

// ===== file-tool path display in agent surfaces (docs/tools/tools.md) =====

#[test]
fn a_live_agents_file_activity_row_shortens_its_path() {
    // The sticky `Write: {path}` row reads by the same rule as a cell header —
    // `~/hello.py`, never the record's `/home/devuser/…` — for a lone cell and
    // every tree row alike. The run's own `last_activity` keeps the raw path.
    let mut app = App::new();
    app.set_path_display(session_paths());
    app.begin_stream();
    app.start_agent_group(false, &[spec("a1", "Write the notes", false)]);
    app.apply_agent_event("a1", &started("Write", "/home/devuser/hello.py", None));
    let lone = rows(&live_agent_group_lines(&app, 80));
    assert_eq!(lone[1], "  ⎿  Write: ~/hello.py", "{lone:?}");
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
        &started("Read", "/home/devuser/Codes/tests/src/app.rs", None),
    );
    // A bash description is prose, not a path — even when it mentions one it
    // is left alone.
    app.apply_agent_event(
        "a2",
        &started(
            "Bash",
            "cat /home/devuser/Codes/tests/x",
            Some("Reading /home/devuser/Codes/tests/x"),
        ),
    );
    let tree = rows(&live_agent_group_lines(&app, 100));
    assert!(
        tree.iter().any(|t| t.contains("Read: src/app.rs")),
        "the tree row shortens the read's path: {tree:?}"
    );
    assert!(
        tree.iter()
            .any(|t| t.contains("Bash: Reading /home/devuser/Codes/tests/x")),
        "a description passes through: {tree:?}"
    );
}

#[test]
fn the_transcripts_nested_agent_headers_shorten_their_paths() {
    // A Ctrl+O expansion lists the nested calls an agent ran as `Name(args)`
    // headers: file-tool ones shorten like the main transcript's cell headers;
    // every other tool keeps the record verbatim.
    let settled = zeroth_model::types::AgentGroupEntry {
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
    let shown = rows(&agent_cell_lines(
        &AgentCellView::of_entry(&settled, false),
        80,
        &session_paths(),
    ));
    assert!(
        shown.iter().any(|t| t.trim() == "Write(notes.md)"),
        "{shown:?}"
    );
    assert!(
        shown.iter().any(|t| t.trim() == "Edit(~/notes.md)"),
        "{shown:?}"
    );
    assert!(
        shown
            .iter()
            .any(|t| t.trim() == "Bash(cat /home/devuser/Codes/tests/notes.md)"),
        "{shown:?}"
    );
    // The verbatim policy renders the record exactly.
    let raw = rows(&agent_cell_lines(
        &AgentCellView::of_entry(&settled, false),
        80,
        &PathDisplay::VERBATIM,
    ));
    assert!(
        raw.iter()
            .any(|t| t.trim() == "Write(/home/devuser/Codes/tests/notes.md)"),
        "{raw:?}"
    );
}

#[test]
fn a_live_agent_cells_nested_headers_shorten_from_the_record() {
    // The transcript tail builds its live cell from the agent's own tool calls
    // — the record, not a preformatted string — and shows file-tool paths by
    // the session policy, exactly like a committed entry.
    let mut app = App::new();
    app.set_path_display(session_paths());
    app.begin_stream();
    app.start_agent_group(false, &[spec("a1", "Write the notes", false)]);
    app.apply_agent_event("a1", &started("Write", "/home/devuser/notes.md", None));
    app.apply_agent_event("a1", &ended("Wrote 1 line to ../../notes.md\n1 x", true));
    app.apply_agent_event(
        "a1",
        &started("Read", "/home/devuser/Codes/tests/a.rs", None),
    );
    let run = app.agent("a1").expect("the run is on the roster");
    let shown = rows(&agent_cell_lines(
        &AgentCellView::of_run(run),
        80,
        app.path_display(),
    ));
    assert!(
        shown.iter().any(|t| t.trim() == "Write(~/notes.md)"),
        "{shown:?}"
    );
    assert!(
        shown.iter().any(|t| t.trim() == "Read(a.rs)"),
        "the running call too: {shown:?}"
    );
}
