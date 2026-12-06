//! The `Agent` tool (`docs/agents/agent-tool.md`): its roster, its groups, the
//! notices it emits, and the follow-ups users type into a session.

use super::*;

use AgentStatus;

// ---- fixtures --------------------------------------------------------------

/// A finished agent call as the lead's batch reports it.
fn settled(id: &str, output: &str, ok: bool) -> AgentCallDone {
    AgentCallDone {
        id: id.to_string(),
        output: output.to_string(),
        ok,
    }
}

/// The shared two-agent batch, finished on the lead's behalf.
fn front_group() -> App {
    let mut app = App::new();
    app.begin_stream();
    app.start_agent_group(false, &agent_specs(false));
    app
}

/// Two background agents already launched: their members stay open until each
/// settles.
fn crew() -> App {
    let mut app = App::new();
    app.begin_stream();
    app.start_agent_group(true, &agent_specs(true));
    app.finish_agent_group(
        true,
        &[
            settled("a1", "launched a1", true),
            settled("a2", "launched a2", true),
        ],
    );
    app
}

/// A foreground agent that failed inside a group; the group already finished
/// red, which is how the lead carries on without it.
fn failed_front_agent() -> App {
    let mut app = App::new();
    app.begin_stream();
    app.start_agent_group(false, &agent_specs(false)[..1]);
    app.set_agent_runtime("a1", Duration::from_secs(42));
    assert!(
        app.apply_agent_event("a1", &ev_error("502 Bad Gateway"))
            .is_none(),
        "the group's result already reports the failure"
    );
    app.finish_agent_group(
        false,
        &[settled("a1", "[agent failed: 502 Bad Gateway]", false)],
    );
    app
}

fn listed<'a>(app: &'a App, id: &str) -> &'a AgentRun {
    app.agent(id).expect("the roster ought to list this agent")
}

/// The first group cell recorded in the conversation.
fn stored_group(app: &App) -> &AgentGroup {
    app.conversation
        .history
        .iter()
        .find_map(|item| match item {
            HistoryItem::AgentGroup(group) => Some(group),
            _ => None,
        })
        .expect("a group cell should be in history")
}

/// The reports carried by an agent's hook-note history entries.
fn hook_reports(run: &AgentRun) -> Vec<Option<zeroth_model::hooks::HookReport>> {
    run.history
        .iter()
        .filter_map(|item| match item {
            HistoryItem::HookNote(note) => Some(note.report.clone()),
            _ => None,
        })
        .collect()
}

// ---- stream-event builders -------------------------------------------------

fn ev_chunk(text: &str) -> StreamEvent {
    StreamEvent::Chunk(text.to_string())
}

fn ev_done() -> StreamEvent {
    StreamEvent::StreamDone
}

fn ev_steer(text: &str) -> StreamEvent {
    StreamEvent::Steered {
        text: text.to_string(),
    }
}

fn ev_error(message: &str) -> StreamEvent {
    StreamEvent::Error(message.to_string())
}

fn ev_tool_start(name: &str, args: &str) -> StreamEvent {
    StreamEvent::ToolStart {
        call_id: None,
        name: name.to_string(),
        args: args.to_string(),
        detail: None,
        arguments: None,
    }
}

fn ev_tool_end(output: &str, ok: bool) -> StreamEvent {
    StreamEvent::ToolEnd {
        call_id: None,
        output: output.to_string(),
        ok,
        truncated: false,
        run: zeroth_kernel::stream::ToolRun::default(),
    }
}

fn ev_tool_batch(calls: &[(&str, &str)]) -> StreamEvent {
    StreamEvent::ToolBatch(
        calls
            .iter()
            .map(|(name, args)| ToolCallSummary {
                call_id: None,
                name: (*name).to_string(),
                args: (*args).to_string(),
            })
            .collect(),
    )
}

fn ev_offline(host: &str, attempts: u32) -> StreamEvent {
    StreamEvent::Offline {
        host: host.to_string(),
        attempts,
    }
}

fn ev_usage(input: u64, output: u64) -> StreamEvent {
    StreamEvent::Usage(usage_of(input, output))
}

fn ev_thinking(text: &str) -> StreamEvent {
    StreamEvent::ThinkingChunk(text.to_string())
}

// ---- key helpers -----------------------------------------------------------

fn press(app: &mut App, code: KeyCode) -> Action {
    app.on_key(key(code))
}

fn send_char(app: &mut App, c: char) -> Action {
    press(app, KeyCode::Char(c))
}

/// Types the text one key at a time, so menus open naturally.
fn tap(app: &mut App, text: &str) {
    text.chars().for_each(|c| {
        app.on_key(key(KeyCode::Char(c)));
    });
}

// ===== the roster and group lifecycle =======================================

#[test]
fn a_group_batch_fills_the_roster_and_the_live_cell() {
    let state = front_group();
    assert_eq!(state.agents().len(), 2);
    assert_eq!(state.agents()[0].description, "Fetch Warsaw weather");
    assert_eq!(state.visible_agents().len(), 2);
    let live = state.agent_group().expect("group live");
    assert_eq!(live.ids, vec!["a1", "a2"]);
    assert!(!live.background);
}

#[test]
fn a_hook_note_that_beats_its_launch_waits_for_it() {
    // An agent's thread runs its SubagentStart hook immediately — before the
    // lead announces the launch — so the two channels race and the note can
    // precede the roster entry. It waits for that agent instead of being
    // dropped (`docs/tools/hooks.md`, *The hook-run cell*); other messages
    // for unlisted ids are still discarded (chunks racing a sweep).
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
        state.apply_agent_event("a2", &ev_chunk("stray")),
        None,
        "a chunk for an unlisted id has nowhere to go"
    );

    state.start_agent_group(false, &agent_specs(false));
    assert_eq!(
        hook_reports(&state.agents()[1]),
        vec![Some(report)],
        "the note landed on its own agent"
    );
    assert!(
        hook_reports(&state.agents()[0]).is_empty(),
        "and nowhere else"
    );
    assert_eq!(state.agents()[1].tokens, 0, "the stray chunk was dropped");
    // Delivered once only: the next launch finds no waiter.
    state.start_agent_group(false, &agent_specs(false));
    assert!(hook_reports(&state.agents()[3]).is_empty());
}

#[test]
fn finishing_a_group_snapshots_the_roster_around_the_outputs() {
    let mut state = front_group();
    // a1 streams a tool round and then a final reply on the agent channel.
    for event in [
        ev_tool_start("Bash", "curl wttr.in"),
        ev_tool_end("+19°C", true),
        ev_chunk("Warsaw is 19°C."),
        ev_done(),
    ] {
        state.apply_agent_event("a1", &event);
    }
    let group = state.finish_agent_group(
        false,
        &[
            settled("a1", "Warsaw is 19°C.", true),
            settled("a2", AGENT_STOPPED_OUTPUT, false),
        ],
    );
    assert!(state.agent_group().is_none(), "the live cell is cleared");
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
    assert!(!group.ok(), "a2 never finished, so the cell is red");
}

#[test]
fn an_interrupt_settles_a_live_group_in_place() {
    let mut state = App::new();
    state.record_user_message("go");
    state.begin_stream();
    state.push_chunk("spawning ");
    state.flush_streaming_segment();
    state.start_agent_group(false, &agent_specs(false));
    let Some(InterruptedTurn::Kept { agents, notice, .. }) = state.interrupt_turn(0) else {
        panic!("a live group forces the keep path");
    };
    let group = agents.expect("the group resolves together with the turn");
    assert!(
        group
            .agents
            .iter()
            .all(|entry| entry.status == AgentStatus::Interrupted
                && entry.output == AGENT_STOPPED_OUTPUT)
    );
    assert_eq!(notice, Some(INTERRUPT_NOTICE));
    assert!(state.agent_group().is_none());
    // The roster entries settle too (staying visible until the sweep).
    assert!(state.agents().iter().all(|run| run.status.is_final()));
}

#[test]
fn a_live_group_rules_out_the_interrupt_undo() {
    let mut state = App::new();
    state.record_user_message("go");
    state.begin_stream();
    // Nothing streamed, yet the group lives: an undo would orphan it.
    state.start_agent_group(false, &agent_specs(false));
    assert!(matches!(
        state.interrupt_turn(0),
        Some(InterruptedTurn::Kept { .. })
    ));
}

#[test]
fn x_stops_an_agent_and_a_second_x_drops_the_lingering_row() {
    // `x` on a running agent stops it; the row stays red for its stop linger
    // (30s) so the user sees what was halted — another `x` clears it
    // (`docs/agents/agent-tool.md`).
    let mut state = App::new();
    state.begin_stream();
    state.start_agent_group(true, &agent_specs(true));
    state.finish_agent_group(
        true,
        &[
            settled("a1", "launched", true),
            settled("a2", "launched", true),
        ],
    );
    let Some(AgentStop::Stopped(notice)) = state.stop_agent("a1") else {
        panic!("a live agent was stopped");
    };
    let notice = notice.expect("a background stop owes a notice");
    assert_eq!(notice.status, AgentStatus::Interrupted);
    assert!(notice.headline().contains("was stopped by user"));
    let run = listed(&state, "a1");
    assert_eq!(run.status, AgentStatus::Interrupted);
    assert_eq!(
        run.linger(),
        zeroth_kernel::agents::AGENT_STOPPED_LINGER,
        "a user stop keeps its own 30s window"
    );
    assert_eq!(state.visible_agents().len(), 2, "the red row remains");

    assert_eq!(state.stop_agent("a1"), Some(AgentStop::Cleared));
    assert_eq!(state.visible_agents().len(), 1, "the cleared row is gone");
    assert_eq!(
        state.stop_agent("a1"),
        None,
        "nothing left to stop or clear"
    );
}

#[test]
fn clearing_the_viewed_agent_takes_its_session_view_with_it() {
    // The session view renders **from** a roster entry, so clearing that entry
    // must close the screen (the boundary repaints the main conversation).
    // Keeping the record above a roster that no longer lists it, with no view
    // marked, would be a broken middle state. The earlier stop is irrelevant:
    // the row is still there.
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
fn x_also_clears_a_row_that_finished_on_its_own() {
    // A finished agent lingers green; `x` clears it the same way (every
    // settled row offers `x to clear`).
    let mut state = App::new();
    state.begin_stream();
    state.start_agent_group(true, &agent_specs(true));
    state.apply_agent_event("a1", &ev_chunk("done"));
    state.apply_agent_event("a1", &ev_done());
    let run = listed(&state, "a1");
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
fn a_finished_row_lingers_long_enough_to_be_read() {
    // Until the group cell lands, the green row is the only evidence in the
    // roster that the agent ever ran — sweeping within seconds would erase it
    // before the user reads it (mid-group there is no cell yet). A natural
    // finish keeps the same 30s window as a user stop, for a different
    // reason. See `docs/agents/agent-tool.md`.
    let mut state = App::new();
    state.begin_stream();
    state.start_agent_group(true, &agent_specs(true));
    state.apply_agent_event("a1", &ev_chunk("done"));
    state.apply_agent_event("a1", &ev_done());
    let run = listed(&state, "a1");
    assert!(run.status.is_final(), "the run settled");
    assert!(
        run.linger() >= Duration::from_secs(30),
        "a finished row must stay readable, got {:?}",
        run.linger()
    );
}

#[test]
fn clearing_wipes_the_roster_and_the_live_group() {
    let mut state = front_group();
    // Type the command so the palette opens (setting the text would bypass
    // it); a mid-turn /clear is a termination, agents included.
    tap(&mut state, "/clear");
    assert_eq!(press(&mut state, KeyCode::Enter), Action::Clear);
    assert!(state.agents().is_empty());
    assert!(state.agent_group().is_none());
    assert!(state.overlays.agent_view.is_none());
}

// ===== roster navigation ====================================================

#[test]
fn enter_opens_an_agent_and_the_composer_chats_with_it() {
    let mut state = front_group();
    press(&mut state, KeyCode::Down);
    press(&mut state, KeyCode::Down);
    assert_eq!(
        press(&mut state, KeyCode::Enter),
        Action::ViewAgent("a1".to_string())
    );
    assert_eq!(state.overlays.agent_view.as_deref(), Some("a1"));

    // Typing and Enter chats with the viewed agent. Whether the text queues
    // or starts a continuation is the registry's call, so the key branch only
    // hands it to the boundary (`docs/input/queue.md`) — the composer is
    // consumed and nothing is written to the record yet.
    state.editor.input = TextArea::from_text("and humidity?");
    assert_eq!(
        press(&mut state, KeyCode::Enter),
        Action::AgentChat {
            id: "a1".to_string(),
            text: "and humidity?".to_string()
        }
    );
    assert_eq!(state.editor.input.text(), "");
    let run = listed(&state, "a1");
    assert!(
        !run.history.iter().any(|item| matches!(
            item,
            HistoryItem::Message(m) if m.text == "and humidity?"
        )),
        "the boundary records it once the registry reports how it landed"
    );
    // With the composer empty, Esc leaves the view.
    assert_eq!(press(&mut state, KeyCode::Esc), Action::LeaveAgentView);
    assert!(state.overlays.agent_view.is_none());
}

#[test]
fn a_session_view_shows_the_viewed_agents_connection_trouble() {
    // Inside a session view the banner belongs to that agent
    // (`docs/providers/offline.md`): it reports that agent's wait, not the
    // main turn's.
    let mut state = front_group();
    state.set_offline("main.example", 2);
    state.apply_agent_event("a1", &ev_offline("agent.example", 5));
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
fn enter_on_main_from_an_agent_view_goes_back_to_the_main_session() {
    let mut state = front_group();
    state.open_agent_view("a1");
    // Inside the view, ↓ opens the roster picker on the row of the **viewed**
    // agent (entering it was itself a pick — `docs/agents/agent-tool.md`);
    // ↑ moves to `● main`, where Enter leaves the view.
    press(&mut state, KeyCode::Down);
    assert_eq!(state.agent_selection(), Some(1));
    press(&mut state, KeyCode::Up);
    assert_eq!(state.agent_selection(), Some(0));
    assert_eq!(press(&mut state, KeyCode::Enter), Action::LeaveAgentView);
    assert!(state.overlays.agent_view.is_none());
    assert_eq!(state.agent_selection(), None);
}

#[test]
fn down_reopens_the_roster_on_the_last_picked_agent() {
    // The roster remembers where the user was: walk to an agent with ↓,
    // Enter opens it — the next ↓ returns to **that row**, not `● main`
    // (user feedback: switching between agents should not cost two keys
    // every time).
    let mut state = front_group();
    press(&mut state, KeyCode::Down);
    assert_eq!(
        state.agent_selection(),
        Some(0),
        "the first ↓ opens on main"
    );
    press(&mut state, KeyCode::Down);
    press(&mut state, KeyCode::Down);
    assert_eq!(
        state.agent_selection(),
        Some(2),
        "…and walks to the 2nd agent"
    );
    assert_eq!(
        press(&mut state, KeyCode::Enter),
        Action::ViewAgent("a2".to_string())
    );
    assert_eq!(state.agent_selection(), None, "Enter hands back the keys");

    press(&mut state, KeyCode::Down);
    assert_eq!(state.agent_selection(), Some(2), "↓ resumes from the row");
    // Esc leaves, and the row is still remembered — selection is a cursor,
    // not a mode.
    press(&mut state, KeyCode::Esc);
    press(&mut state, KeyCode::Down);
    assert_eq!(state.agent_selection(), Some(2));
    // Walking back up to `● main` forgets it: ↓ starts from main again.
    press(&mut state, KeyCode::Up);
    press(&mut state, KeyCode::Up);
    assert_eq!(state.agent_selection(), Some(0));
    press(&mut state, KeyCode::Esc);
    press(&mut state, KeyCode::Down);
    assert_eq!(state.agent_selection(), Some(0));
}

#[test]
fn a_remembered_row_whose_agent_vanished_falls_back_to_main() {
    // A remembered agent that the roster swept can no longer be selected: ↓
    // falls back to `● main` instead of staying on a stale index.
    let mut state = front_group();
    for _ in 0..3 {
        press(&mut state, KeyCode::Down);
    }
    assert_eq!(state.agent_selection(), Some(2));
    press(&mut state, KeyCode::Esc);
    state.remove_agent("a2");
    press(&mut state, KeyCode::Down);
    assert_eq!(state.agent_selection(), Some(0));
}

#[test]
fn up_from_main_steps_onto_the_shell_indicator_first() {
    // ↓ runs composer → shell indicator → roster; ↑ must retrace the same path
    // (user request): from `● main` it lands on the lit `{n} shell` footer
    // segment, and only another ↑ drops the indicator and returns to the
    // composer.
    let mut state = front_group();
    state.bg_started("b1", "ping google.com", None, true, None);
    press(&mut state, KeyCode::Down);
    assert!(state.background_focused(), "↓ lights the shell indicator");
    press(&mut state, KeyCode::Down);
    assert_eq!(state.agent_selection(), Some(0));
    assert!(!state.background_focused());

    press(&mut state, KeyCode::Up);
    assert_eq!(state.agent_selection(), None);
    assert!(
        state.background_focused(),
        "↑ from the main row lands on the shell indicator"
    );
    press(&mut state, KeyCode::Up);
    assert!(!state.background_focused());
    assert_eq!(state.agent_selection(), None);
}

#[test]
fn up_from_main_without_shells_returns_to_the_composer() {
    // With no shell running there is no indicator to land on: ↑ from
    // `● main` closes the selection and returns to the composer, as before.
    let mut state = front_group();
    press(&mut state, KeyCode::Down);
    assert_eq!(
        state.agent_selection(),
        Some(0),
        "no shells: ↓ goes straight to the roster"
    );
    press(&mut state, KeyCode::Up);
    assert_eq!(state.agent_selection(), None);
    assert!(
        !state.background_focused(),
        "nothing to land on — back to the composer"
    );
}

#[test]
fn the_agent_view_keeps_the_full_composer() {
    let mut state = front_group();
    state.open_agent_view("a1");
    // The slash palette opens as in the main session…
    send_char(&mut state, '/');
    assert!(
        state.command_menu.is_some(),
        "the palette opens in an agent view"
    );
    press(&mut state, KeyCode::Esc); // dismiss the palette
    press(&mut state, KeyCode::Backspace); // empty the composer again
    // …the `?` shortcuts band toggles…
    send_char(&mut state, '?');
    assert!(state.shortcuts_open);
    press(&mut state, KeyCode::Esc);
    assert!(!state.shortcuts_open);
    // …Ctrl+R opens history search…
    state.on_key(ctrl('r'));
    assert!(state.overlays.history_search.is_some());
    press(&mut state, KeyCode::Esc);
    // …and Ctrl+O / Ctrl+D toggle their overlays (showing that agent's
    // record/context — underneath it is still the agent view).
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
    // A leading `!` stays ordinary chat text — agent sessions have no shell
    // mode (the draft is meant for the agent).
    send_char(&mut state, '!');
    assert!(!state.shell_mode);
    assert_eq!(state.editor.input.text(), "!");
}

// ===== a background agent settling =========================================

#[test]
fn a_background_completion_hands_back_its_notice() {
    let mut state = crew();
    // The cell is green and description-only; the roster members still run.
    assert!(state.agents().iter().all(|run| !run.status.is_final()));
    // a1 finishes on the agent channel a bit later.
    state.apply_agent_event("a1", &ev_chunk("28°C"));
    let notice = state
        .apply_agent_event("a1", &ev_done())
        .expect("a background settle owes a notice");
    assert_eq!(notice.id, "a1");
    assert!(notice.ok());
    assert_eq!(notice.result, "28°C");
    assert!(
        notice
            .headline()
            .starts_with("Agent \"Fetch Warsaw weather\" finished")
    );

    // Settling updates the recorded group entry used by the Ctrl+O cell.
    let generation = state.history_generation();
    state.record_agent_notice(&notice);
    state.settle_agent_completion(&notice);
    assert!(state.history_generation() > generation);
    let group = stored_group(&state);
    assert_eq!(group.agents[0].status, AgentStatus::Done);
    assert_eq!(group.agents[0].result, "28°C");
    assert_eq!(
        group.agents[0].output, "launched a1",
        "the wire result never changes"
    );
}

#[test]
fn an_observed_settle_owes_no_notice_yet_still_updates_its_cell() {
    // A waiting `agentoutput` already handed the result to the lead — another
    // notice would duplicate it.
    let mut state = crew();
    state.apply_agent_event("a1", &ev_chunk("28°C"));
    let notice = state.apply_agent_settled("a1", &ev_done(), true);
    assert!(notice.is_none(), "observed: nothing owed");
    assert_eq!(
        state.agent("a1").map(|run| run.status),
        Some(AgentStatus::Done)
    );
    let group = stored_group(&state);
    assert_eq!(
        group.agents[0].status,
        AgentStatus::Done,
        "the Ctrl+O cell learns the outcome all the same"
    );
    assert_eq!(group.agents[0].result, "28°C");

    // With nobody observing, it is an ordinary background completion.
    state.apply_agent_event("a2", &ev_chunk("31°C"));
    assert!(state.apply_agent_settled("a2", &ev_done(), false).is_some());
}

#[test]
fn a_stop_from_the_lead_does_not_claim_the_user_stopped_it() {
    let mut state = crew();
    state.apply_agent_event("a1", &ev_chunk("working"));
    assert!(state.stop_agent_by_lead("a1"));
    let run = listed(&state, "a1");
    assert_eq!(run.status, AgentStatus::Interrupted);
    assert!(!run.stopped_by_user, "the user's `x to clear` is not owed");
    assert_eq!(run.linger(), zeroth_kernel::agents::AGENT_LINGER);
    assert!(!state.stop_agent_by_lead("a1"), "nothing left to stop");
    assert!(!state.stop_agent_by_lead("nope"));
}

#[test]
fn a_stopped_agents_prompts_leave_the_screen_and_others_stay() {
    // A stopped agent will never run what it asked for
    // (`docs/state/permissions.md`): its prompt closes — the next queued one
    // takes over — and its queued prompts are all dropped and released like
    // any abandoned request. Another agent's are untouched.
    fn asked_by(id: &str, agent: &str) -> zeroth_kernel::permission::PermissionRequest {
        zeroth_kernel::permission::PermissionRequest {
            call_id: None,
            id: id.into(),
            kind: zeroth_kernel::permission::PermissionKind::Bash,
            target: "ls".into(),
            body: String::new(),
            detail: None,
            agent: Some("general-purpose".into()),
            agent_id: Some(agent.into()),
        }
    }
    let mut state = crew();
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

    // The user's `x` retracts them the same way.
    assert!(matches!(
        state.stop_agent("a2"),
        Some(crate::app::AgentStop::Stopped(_))
    ));
    assert!(state.permission().is_none());
    assert_eq!(state.take_abandoned_permissions(), ["p2"]);
}

// ===== resume / retire =====================================================

#[test]
fn a_resumed_agent_reopens_its_row_and_owes_the_lead_an_answer() {
    // A **foreground** agent's settlement is carried by its group, not a
    // notice — but once the group has settled, a continuation's answer can
    // only reach the lead as a notice.
    let mut state = front_group();
    state.apply_agent_event("a1", &ev_chunk("28°C"));
    assert!(state.apply_agent_event("a1", &ev_done()).is_none());
    state.resume_agent("a1", "Fetch Warsaw weather", "general-purpose", "p");
    state.apply_agent_event("a1", &ev_steer("and tomorrow?"));
    let run = listed(&state, "a1");
    assert_eq!(run.status, AgentStatus::Running);
    assert!(
        matches!(
            run.history.last(),
            Some(HistoryItem::Message(m)) if m.role == Role::User && m.text == "and tomorrow?"
        ),
        "the lead's message lands on the agent's transcript"
    );
    state.apply_agent_event("a1", &ev_chunk("31°C"));
    let notice = state
        .apply_agent_event("a1", &ev_done())
        .expect("the follow-up's answer is noticed");
    assert_eq!(notice.result, "31°C");
}

#[test]
fn a_swept_agent_returns_with_its_whole_transcript() {
    let mut state = crew();
    state.apply_agent_event("a1", &ev_chunk("28°C"));
    let _ = state.apply_agent_event("a1", &ev_done());
    let transcript = state.agent("a1").unwrap().history.clone();
    state.remove_agent("a1");
    assert!(state.agent("a1").is_none(), "swept off the roster");
    state.resume_agent("a1", "Fetch Warsaw weather", "general-purpose", "p");
    let run = listed(&state, "a1");
    assert_eq!(run.history, transcript, "with everything it said");
    assert!(run.background);
}

#[test]
fn an_agent_retired_long_ago_returns_from_its_prompt_alone() {
    let mut state = App::new();
    state.resume_agent("a9", "Search the repo", "explore", "Find the parser");
    let run = listed(&state, "a9");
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
    specs.iter().for_each(|spec| {
        state.remove_agent(&spec.id);
    });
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

// ===== the session view's copy, gauge and thinking =========================

#[test]
fn last_assistant_text_follows_the_viewed_agent() {
    // `/copy` copies what the screen shows: inside an agent session view the
    // screen is that **agent's** conversation, so the last assistant message
    // is its own — not the lead's, which the user is not looking at (reported
    // bug, docs/agents/agent-view-streaming.md).
    let mut state = App::new();
    state.begin_stream();
    state.push_chunk("the lead's answer");
    state.finish_stream();
    state.start_agent_group(false, &agent_specs(false));
    state.apply_agent_event("a1", &ev_chunk("the agent's answer"));
    state.apply_agent_event("a1", &ev_done());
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
    tap(&mut state, "/copy");
    assert_eq!(
        press(&mut state, KeyCode::Enter),
        Action::Copy("the agent's answer".to_string())
    );
}

#[test]
fn the_context_gauge_follows_the_viewed_agent() {
    // The footer gauge describes the conversation **on screen**
    // (docs/agents/agent-context-gauge.md): the main view reads the main
    // session, an agent view reads the viewed agent — each against its own
    // window, each from its last frame's `input`.
    let mut state = App::new();
    state.set_context_window(Some(1_000_000));
    state.record_user_message("hello");
    state.begin_stream();
    state.apply_usage(&usage_of(23_000, 700));
    state.start_agent_group(false, &agent_specs(false));
    state.apply_agent_event("a1", &ev_usage(64_000, 900));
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
fn a_viewed_agent_without_a_known_window_has_no_gauge() {
    // An agent pinned to another type may run against a window this session
    // does not know: show no gauge — exactly like the main footer hiding
    // itself without a window — rather than pairing the agent's count with
    // the lead's denominator.
    let mut state = App::new();
    state.set_context_window(Some(1_000_000));
    state.begin_stream();
    state.start_agent_group(false, &agent_specs(false));
    state.apply_agent_event("a1", &ev_usage(64_000, 900));
    state.set_agent_context_window(None);
    state.open_agent_view("a1");
    assert_eq!(state.context_gauge(), None);
}

#[test]
fn a_viewed_agents_pinned_model_shows_only_inside_its_view() {
    let mut state = front_group();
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
    // A fresh agent holds only its prompt (a **user** message) — the empty
    // path, not the lead's answer leaking into the view.
    let mut state = App::new();
    state.begin_stream();
    state.push_chunk("the lead's answer");
    state.finish_stream();
    state.start_agent_group(false, &agent_specs(false));
    state.open_agent_view("a1");
    assert!(state.last_assistant_text().is_none());
    // …and `/copy` there reports it with the main view's info toast.
    tap(&mut state, "/copy");
    assert_eq!(
        press(&mut state, KeyCode::Enter),
        Action::Toast(COPY_EMPTY_NOTICE.to_string())
    );
}

#[test]
fn an_agents_thinking_phase_settles_onto_its_own_transcript() {
    // The main session's shape (docs/ui/thinking-stream.md) moved onto an
    // agent's record: the buffer opens only when the boundary asks (the
    // display gate), deltas accumulate, and settling puts the cell **before**
    // the reply it prefaced.
    let mut state = front_group();
    state.apply_agent_event("a1", &ev_thinking("unseen"));
    assert!(
        state.agent_reasoning("a1").is_none(),
        "no phase open — the delta is counted and dropped"
    );
    state.begin_agent_reasoning("a1");
    state.apply_agent_event("a1", &ev_thinking("weighing it"));
    assert_eq!(state.agent_reasoning("a1"), Some("weighing it"));
    let settled = state
        .finish_agent_reasoning("a1", 3)
        .expect("a phase with text settles");
    assert_eq!(settled.text, "weighing it");
    assert_eq!(settled.secs, 3);
    state.apply_agent_event("a1", &ev_chunk("the answer"));
    state.apply_agent_event("a1", &ev_done());
    let kinds: Vec<&str> = listed(&state, "a1")
        .history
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
fn an_empty_thinking_phase_records_nothing() {
    // The provider opens and closes a phase with no deltas: no `Thought for
    // 0s` noise (the main session's rule).
    let mut state = front_group();
    state.begin_agent_reasoning("a1");
    assert!(state.finish_agent_reasoning("a1", 0).is_none());
    let history = &listed(&state, "a1").history;
    assert_eq!(history.len(), 1, "only the prompt: {history:?}");
}

#[test]
fn withdrawing_a_failed_attempt_reports_what_left_the_screen() {
    // The session view runs the withdrawal before folding, so it knows what
    // to take back (docs/providers/offline.md, *A connection lost mid-reply*);
    // the roster cache hears about it, and an agent that streamed nothing or
    // is not listed has nothing to give back.
    let mut state = front_group();
    assert_eq!(state.withdraw_agent_attempt("a1"), Withdrawn::default());
    state.apply_agent_event("a1", &ev_chunk("Half a rep"));
    let generation = state.agents_generation();
    assert_eq!(
        state.withdraw_agent_attempt("a1"),
        Withdrawn {
            records: 0,
            live: true
        }
    );
    assert!(state.agents_generation() > generation);
    assert_eq!(listed(&state, "a1").streaming, None);
    assert_eq!(state.withdraw_agent_attempt("nobody"), Withdrawn::default());
}

// ===== chatting with a running agent =======================================

#[test]
fn text_typed_into_a_running_session_waits_on_that_agents_queue() {
    // The boundary asks the registry, not the roster — only the registry knows
    // whether the loop is still running — and the queued text shows above the
    // composer until that loop's next round boundary takes it.
    let mut state = front_group();
    let generation = state.agents_generation();
    state.queue_agent_chat("a1", "also check Manila");
    assert_eq!(listed(&state, "a1").queued, ["also check Manila"]);
    assert!(
        state.agents_generation() > generation,
        "the transcript cache is told the agent's view changed"
    );
}

#[test]
fn the_round_boundary_delivers_the_queued_message() {
    let mut state = front_group();
    state.queue_agent_chat("a1", "also check Manila");
    state.apply_agent_event("a1", &ev_steer("also check Manila"));
    let run = listed(&state, "a1");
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
fn a_message_reaches_an_agents_transcript_through_exactly_one_path() {
    // Only two places may put a user message into an agent's record: the
    // continuation recorder (`agent_chat` — the run carries the message, so
    // nothing announces it again) and the delivery echo. A caller using both
    // would record it twice, permanently — in history, rollout, context
    // replay and every rebuild. The old behavior of routing a subagent shell's
    // completion notice through **both** the seam and `agent_chat` did exactly
    // that (docs/input/queue.md), so the queue path must record nothing until
    // the echo arrives.
    let note = "[background] Background command \"npm test\" completed.";
    let mut state = front_group();
    state.queue_agent_chat("a1", note);
    state.apply_agent_event("a1", &ev_steer(note));
    let landed = listed(&state, "a1")
        .history
        .iter()
        .filter(|item| matches!(item, HistoryItem::Message(m) if m.text == note))
        .count();
    assert_eq!(landed, 1, "the echo records it, and only the echo");
}

#[test]
fn a_foreground_groups_resolution_settles_its_members_live_calls() {
    // A member resolved from its group's results — its own terminal event
    // never arrived (a killed loop returns none; offline fakes send nothing) —
    // must finish like any other settlement: the running call and the
    // `⎿ Waiting…` sibling behind it land on the record
    // (docs/input/interrupt.md), and the queue empties. Flipping only the
    // status would leave a "finished" agent still holding live cells: a
    // `⎿ Running…` that never settles in the session preview, with the next
    // chat's batch queued behind it.
    let mut state = front_group();
    for event in [
        ev_tool_batch(&[("Bash", "sleep 30"), ("Read", "main.rs")]),
        ev_tool_start("Bash", "sleep 30"),
    ] {
        state.apply_agent_event("a1", &event);
    }
    assert_eq!(listed(&state, "a1").tool_queue.len(), 2, "mid-round");
    state.finish_agent_group(
        false,
        &[
            settled("a1", AGENT_STOPPED_OUTPUT, false),
            settled("a2", AGENT_STOPPED_OUTPUT, false),
        ],
    );
    let run = listed(&state, "a1");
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
        "the running call and its waiting sibling resolved onto the transcript"
    );
}

// ===== the agent view's follow-up queue ====================================

#[test]
fn tab_in_an_agent_view_queues_a_follow_up_for_that_agent() {
    // The bug pinned here: Tab read the **main** session's `is_streaming()`
    // and pushed into the **main** session's `queued`, so a message typed in a
    // subagent's session ran as a follow-up turn of the lead's conversation.
    let mut state = front_group();
    state.open_agent_view("a1");
    let generation = state.agents_generation();
    state.editor.input = TextArea::from_text("also add Elixir");
    assert_eq!(press(&mut state, KeyCode::Tab), Action::None);
    assert_eq!(
        state.editor.input.text(),
        "",
        "Tab consumes the composer like Enter"
    );
    assert_eq!(
        listed(&state, "a1").followups,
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
fn every_tab_in_an_agent_view_opens_its_own_turn() {
    let mut state = front_group();
    state.open_agent_view("a1");
    for text in ["first", "second"] {
        state.editor.input = TextArea::from_text(text);
        press(&mut state, KeyCode::Tab);
    }
    assert_eq!(
        listed(&state, "a1").followups,
        ["first", "second"],
        "one entry per Tab, in submission order"
    );
}

#[test]
fn tab_in_a_settled_agents_view_does_nothing() {
    // The main session's rule, one level down: Tab queues only for a
    // **running** turn; when idle it keeps the draft (docs/input/queue.md).
    let mut state = front_group();
    state.apply_agent_event("a1", &ev_done());
    state.open_agent_view("a1");
    state.editor.input = TextArea::from_text("too late");
    assert_eq!(press(&mut state, KeyCode::Tab), Action::None);
    assert!(listed(&state, "a1").followups.is_empty());
    assert!(
        state.composer.queued.is_empty(),
        "and never the main session's queue"
    );
    assert_eq!(state.editor.input.text(), "too late", "the draft survives");
}

#[test]
fn one_follow_up_dispatches_per_settle() {
    // `take_agent_followup` is what the boundary drains at the agent's settle
    // — one entry per turn, exactly like `drain_next_batch`
    // (docs/input/queue.md).
    let mut state = front_group();
    state.open_agent_view("a1");
    for text in ["first", "second"] {
        state.editor.input = TextArea::from_text(text);
        press(&mut state, KeyCode::Tab);
    }
    assert_eq!(state.take_agent_followup("a1").as_deref(), Some("first"));
    assert_eq!(state.take_agent_followup("a1").as_deref(), Some("second"));
    assert_eq!(state.take_agent_followup("a1"), None, "drained");
}

#[test]
fn alt_up_in_an_agent_view_pulls_back_that_agents_follow_up() {
    // …and never a main-session batch, which is what it used to reach.
    let mut state = front_group();
    state
        .composer
        .queued
        .push_back(batch(&["a main follow-up"]));
    state.open_agent_view("a1");
    state.editor.input = TextArea::from_text("also add Elixir");
    press(&mut state, KeyCode::Tab);
    assert_eq!(state.on_key(alt(KeyCode::Up)), Action::None);
    assert_eq!(
        state.editor.input.text(),
        "also add Elixir",
        "back in the composer"
    );
    assert!(listed(&state, "a1").followups.is_empty());
    assert_eq!(
        state.composer.queued.len(),
        1,
        "the main session's batch stayed queued"
    );
}

#[test]
fn alt_up_in_an_agent_view_never_reaches_the_main_queue() {
    let mut state = front_group();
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
    // Its loop is cancelled, so the continuations will never run —
    // `interrupt` already applies the same rule to the steer rows
    // (docs/input/queue.md).
    let mut state = front_group();
    state.open_agent_view("a1");
    state.editor.input = TextArea::from_text("never mind");
    press(&mut state, KeyCode::Tab);
    state.stop_agent("a1");
    assert!(listed(&state, "a1").followups.is_empty());
}

#[test]
fn alt_up_in_an_agent_view_reaches_its_unread_steered_message() {
    // With no follow-up, Alt+Up asks for the message the agent's loop has not
    // read yet — the main session's `Action::ReclaimSteered` rule, one level
    // down. Only the registry knows whether it can still be reclaimed, so the
    // key just asks.
    let mut state = front_group();
    state.open_agent_view("a1");
    state.queue_agent_chat("a1", "also check Manila");
    assert_eq!(
        state.on_key(alt(KeyCode::Up)),
        Action::ReclaimAgentChat {
            id: "a1".to_string()
        }
    );
    // The boundary's answer puts it back in the composer and drops the row.
    state.recall_agent_chat("a1", "also check Manila");
    assert_eq!(state.editor.input.text(), "also check Manila");
    assert!(listed(&state, "a1").queued.is_empty());
}

#[test]
fn alt_up_in_an_agent_view_prefers_the_follow_up_queue() {
    // Deliberately parked backlog wins, just as the main session prefers
    // `queued` over steered messages.
    let mut state = front_group();
    state.open_agent_view("a1");
    state.queue_agent_chat("a1", "steered");
    state.editor.input = TextArea::from_text("a follow up");
    press(&mut state, KeyCode::Tab);
    assert_eq!(state.on_key(alt(KeyCode::Up)), Action::None);
    assert_eq!(state.editor.input.text(), "a follow up");
    assert_eq!(
        listed(&state, "a1").queued,
        ["steered"],
        "the steered row is untouched"
    );
}
// ===== small helpers on records ============================================

#[test]
fn a_nested_tool_header_splits_back_into_name_and_path() {
    // `tool_header_text` writes the nested `Name(args)` line for a Ctrl+O
    // agent cell; `file_tool_header` inverts it for the three file tools, so
    // the cell can display the recorded path under the session's rules
    // (docs/tools/tools.md "Path display") without the ui reparsing the
    // syntax.
    for (name, path) in [
        ("Write", "/home/u/repo/a.py"),
        ("Read", "/home/u/x (copy).py"),
        ("Edit", ""),
    ] {
        let text = agent::tool_header_text(name, path);
        assert_eq!(text, format!("{name}({path})"));
        assert_eq!(agent::file_tool_header(&text), Some((name, path)), "{text}");
    }
    // Other tools' headers render as recorded — including names or arguments
    // that carry parentheses.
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
    // The per-agent twin of `set_agent_thinking`/`clear_agent_thinking`
    // (docs/agents/agent-view-streaming.md): before painting, the boundary
    // clears every agent's command elapsed and re-injects the still-running
    // commands from their own clocks, so a command that ended (clock gone)
    // loses its `(Ns)` instead of freezing there, and one agent's clock never
    // reaches another's footer.
    let mut state = front_group();
    state.set_agent_command_elapsed("a1", Duration::from_secs(9));
    assert_eq!(
        listed(&state, "a1").command_elapsed,
        Some(Duration::from_secs(9))
    );
    assert_eq!(
        listed(&state, "a2").command_elapsed,
        None,
        "only the named agent's clock is set"
    );
    state.set_agent_command_elapsed("zz", Duration::from_secs(1));
    state.clear_agent_command_elapsed();
    assert_eq!(
        listed(&state, "a1").command_elapsed,
        None,
        "the per-frame clear drops every clock"
    );
}

#[test]
fn an_agent_launch_carries_its_call_into_the_group_record() {
    // A launch's spec keeps the provider's id and the model's verbatim
    // arguments; when the batch resolves in the announcing round, both go
    // into the record together with the round's batch
    // (docs/providers/prompt-caching.md).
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
    let group = state.finish_agent_group(false, &[settled("a1", "framed", true)]);
    assert_eq!(group.batch, Some(batch));
    assert_eq!(group.agents[0].call_id.as_deref(), Some("call_agent"));
    assert_eq!(group.agents[0].arguments.as_deref(), Some(arguments));
    assert!(
        matches!(
            state.conversation.history.last(),
            Some(HistoryItem::AgentGroup(recorded)) if recorded == &group
        ),
        "{:?}",
        state.conversation.history
    );
}

// ===== notice text and attribution ========================================

#[test]
fn notice_texts_humanize_elapsed_time() {
    // `362s` reads as `6m 2s` both in the headline and in the context note
    // the model sees (`format_elapsed`'s contract — fixed after user
    // feedback); under a minute it stays plain seconds.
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
    // The note names the agent's id next to its task: `agentsend`
    // continues exactly the conversation it reports
    // (docs/agents/agent-tools.md).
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
fn a_message_typed_by_the_user_is_named_in_the_notice() {
    // The user chats with a background agent in its session view: the lead's
    // notice must say the message was theirs, since the lead never wrote it.
    let mut state = crew();
    state.queue_agent_chat("a1", "also check Manila");
    state.apply_agent_event("a1", &ev_steer("also check Manila"));
    state.apply_agent_event("a1", &ev_chunk("31°C"));
    let notice = state
        .apply_agent_event("a1", &ev_done())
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
    let mut state = crew();
    state.apply_agent_event("a1", &ev_done());
    state.resume_agent("a1", "Fetch Warsaw weather", "general-purpose", "p");
    state.apply_agent_event("a1", &ev_steer("and tomorrow?"));
    let notice = state.apply_agent_event("a1", &ev_done()).expect("noticed");
    assert!(notice.user_messages.is_empty(), "the lead sent it");
    assert!(!notice.context_text().contains("The user messaged"));
}

#[test]
fn a_user_chat_with_a_settled_foreground_agent_owes_the_lead_a_notice() {
    // A foreground agent's answer reaches the lead through its group — but a
    // chat the user starts after the group settled has no other return path,
    // so without a notice the lead would never learn it happened.
    let mut state = front_group();
    for id in ["a1", "a2"] {
        state.apply_agent_event(id, &ev_done());
    }
    state.finish_agent_group(
        false,
        &[settled("a1", "done", true), settled("a2", "done", true)],
    );
    state.agent_chat("a1", "and tomorrow?");
    let run = listed(&state, "a1");
    assert_eq!(run.status, AgentStatus::Running);
    state.apply_agent_event("a1", &ev_chunk("31°C"));
    let notice = state
        .apply_agent_event("a1", &ev_done())
        .expect("the user's conversation is reported to the lead");
    assert_eq!(notice.user_messages, ["and tomorrow?"]);
    assert_eq!(notice.result, "31°C");
}

#[test]
fn a_foreground_agent_steered_in_its_live_group_resolves_with_it() {
    // Still in the group: the group's result carries the answer (and names
    // the user's message itself), so no notice is owed.
    let mut state = front_group();
    state.queue_agent_chat("a1", "also check Manila");
    state.apply_agent_event("a1", &ev_steer("also check Manila"));
    assert!(state.apply_agent_event("a1", &ev_done()).is_none());
}

#[test]
fn each_notice_names_only_the_messages_its_run_answered() {
    let mut state = crew();
    state.queue_agent_chat("a1", "also check Manila");
    state.apply_agent_event("a1", &ev_steer("also check Manila"));
    let first = state.apply_agent_event("a1", &ev_done()).expect("noticed");
    assert_eq!(first.user_messages, ["also check Manila"]);
    state.agent_chat("a1", "and Cebu?");
    let second = state.apply_agent_event("a1", &ev_done()).expect("noticed");
    assert_eq!(second.user_messages, ["and Cebu?"]);
}

#[test]
fn a_user_stop_after_a_chat_names_the_chat() {
    let mut state = crew();
    state.queue_agent_chat("a1", "also check Manila");
    state.apply_agent_event("a1", &ev_steer("also check Manila"));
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
        concat!(
            "[background agent] Agent \"Fetch weather\" (a1) completed in 35s.\n",
            "The user messaged this agent directly in its session view — these ",
            "came from the user, not from you:\n",
            "- also check Manila\n",
            "- two\n  lines\n",
            "Final response:\n31°C"
        )
    );
}

// ===== a settled agent the user starts again ===============================

#[test]
fn a_user_message_that_resumes_a_failed_agent_tells_the_lead_at_once() {
    // The reported gap: the lead read `[agent failed: …]` and moved on; then
    // the user messaged the agent from its session view and it picked the
    // task back up — yet the lead only hears at the end of that run, and
    // meanwhile believes the agent is dead. The message that revives a
    // settled agent owes the lead a notice as soon as the run starts.
    let mut state = failed_front_agent();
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
        listed(&state, "a1").status,
        AgentStatus::Running,
        "the continuation runs"
    );
}

#[test]
fn reviving_a_finished_agent_tells_the_lead_too() {
    // Failure is not the only stale outcome: an agent the user is still
    // chatting with has gone back to work, and the lead holding its answer
    // must not treat the files it is touching as settled.
    let mut state = App::new();
    state.begin_stream();
    state.start_agent_group(false, &agent_specs(false)[..1]);
    state.apply_agent_event("a1", &ev_chunk("31°C"));
    state.apply_agent_event("a1", &ev_done());
    state.finish_agent_group(false, &[settled("a1", "31°C", true)]);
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
    // A member of a foreground group that is still awaited: the lead's wait
    // loop takes the continuation's answer as the member's result and names
    // the user's message itself — a notice would tell it twice.
    let mut state = front_group();
    state.apply_agent_event("a1", &ev_error("502 Bad Gateway"));
    assert!(state.agent_chat("a1", "carry on").is_none());
    assert_eq!(
        listed(&state, "a1").status,
        AgentStatus::Running,
        "the run still starts"
    );
}

#[test]
fn a_message_landing_after_the_agent_settled_tells_the_lead_it_resumed() {
    // Typed while the agent was writing its final reply: queued, still unread
    // at settle, and the agent's own thread uses it to start the next run
    // (docs/input/queue.md). The lead already heard the agent finish, so it
    // must also hear that the user started it again.
    let mut state = crew();
    state.queue_agent_chat("a1", "also check Manila");
    let finished = state
        .apply_agent_event("a1", &ev_done())
        .expect("a background settle owes a notice");
    assert!(!finished.resumed);
    let notice = state
        .apply_agent_event("a1", &ev_steer("also check Manila"))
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
    let mut state = crew();
    state.apply_agent_event("a1", &ev_done());
    state.resume_agent("a1", "Fetch Warsaw weather", "general-purpose", "p");
    assert!(
        state
            .apply_agent_event("a1", &ev_steer("and tomorrow?"))
            .is_none()
    );
}

#[test]
fn a_chat_with_an_agent_still_at_work_owes_no_resume_notice() {
    // Nothing settled, so the lead's picture — the agent is on its task —
    // still holds; the answer's notice will name the message.
    let mut state = crew();
    assert!(state.agent_chat("a1", "also check Manila").is_none());
}

#[test]
fn a_resume_leaves_the_recorded_group_entry_as_its_last_run_ended() {
    // The Ctrl+O cell keeps the result the lead read until the continuation
    // reports its own: a resume is not a result.
    let mut state = failed_front_agent();
    let notice = state.agent_chat("a1", "carry on").expect("owed");
    let generation = state.history_generation();
    state.settle_agent_completion(&notice);
    assert_eq!(
        state.history_generation(),
        generation,
        "nothing to re-render"
    );
    let group = stored_group(&state);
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
        concat!(
            "[background agent] Agent \"Build the frontend\" (a1) is running again: the ",
            "user resumed it after it failed. It continues its own conversation, and you ",
            "will be notified with its final response when it finishes. Leave its task to ",
            "it — don't redo the work or launch another agent for it; if you need its ",
            "result to go on, agentoutput with `wait` blocks until it finishes.\n",
            "The user messaged this agent directly in its session view — these came from ",
            "the user, not from you:\n- the API key is set now"
        )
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

// ===== the static prompts ==================================================

#[test]
fn the_init_prompt_is_the_agents_md_generator() {
    // The prompt is itself the feature — the turn machinery after submission
    // is all ordinary. `prompt_for_init_command.md` tells the model to write
    // AGENTS.md and to spare an existing one.
    assert!(INIT_PROMPT.contains("AGENTS.md"));
    assert!(
        INIT_PROMPT.contains("do not overwrite"),
        "the prompt guards an existing AGENTS.md"
    );
}

#[test]
fn set_user_instructions_stores_the_agents_md_section() {
    // The boundary injects the rendered AGENTS.md section (`set_system_prompt`'s
    // pattern); every context derivation reads it and wraps it in
    // `<system-reminder>`. See docs/state/project-doc.md.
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
    // The boundary renders the skill and agent-type sections
    // (`subagents::listing_sections`), and derivation appends them after the
    // instructions. See docs/tools/skills.md and docs/agents/subagents.md.
    let mut state = App::new();
    assert_eq!(state.listings, None);
    let sections = "The following skills are available for use with the Skill tool:\n\n- x: X";
    state.set_listings(Some(sections.to_string()));
    assert_eq!(state.listings.as_deref(), Some(sections));
    state.set_listings(None);
    assert_eq!(state.listings, None);
}
