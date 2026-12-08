use super::*;
use crate::hooks::{HookSink, NoHooks, PostToolVerdict, PreToolVerdict};
use std::cell::RefCell;
use tokio::sync::mpsc::unbounded_channel;
use zeroth_providers::ToolCallSpec;

/// 一个不认识任何会话的循环所用的会话查找：每个
/// `bash_session` 头部都保留自己的 id。
fn no_sessions(_: &str) -> Option<String> {
    None
}

fn call(id: &str, name: &str, args: &str) -> ToolCallRequest {
    ToolCallRequest {
        id: id.to_string(),
        name: name.to_string(),
        arguments: args.to_string(),
    }
}

/// 一条回显给定工具调用的 assistant 消息（与真实轮次构建时一致）。
fn assistant_with(calls: &[ToolCallRequest]) -> ChatMessage {
    ChatMessage::assistant_tool_calls(
        "",
        calls
            .iter()
            .map(|c| ToolCallSpec::function(&c.id, &c.name, &c.arguments))
            .collect(),
    )
}

fn drain(rx: &mut tokio::sync::mpsc::UnboundedReceiver<StreamEvent>) -> Vec<StreamEvent> {
    let mut out = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        out.push(ev);
    }
    out
}

/// 移除了各结算事件实测时长的 `events`——那是一个
/// 任何精确比较都无法预测的时钟读数。一次调用的运行结果所包含的
/// 其他信息（退出码、失败类型）仍会参与比较
/// （`docs/state/rollout-records.md`）。
fn unclocked(events: Vec<StreamEvent>) -> Vec<StreamEvent> {
    events
        .into_iter()
        .map(|mut event| {
            if let StreamEvent::ToolEnd { run, .. }
            | StreamEvent::ToolAnswered { run, .. }
            | StreamEvent::ToolRejected { run, .. }
            | StreamEvent::ToolBackgrounded { run, .. } = &mut event
            {
                run.duration_ms = None;
            }
            event
        })
        .collect()
}

/// 假模型结束其回合时给出的一轮结果：一个真实但简短的答案。
/// *空的* `Complete` 是循环会继续推进的一轮，而不是
/// 答案（docs/architecture/unfinished-replies.md），所以一个意在表示“模型
/// 已回答”的 fixture 必须真的说点什么。
fn answered() -> RoundOutcome {
    RoundOutcome::Complete {
        text: "Done.".to_string(),
        provider_reasoning: None,
    }
}

fn skill_fixture(root: &std::path::Path) -> crate::skills::SkillRegistry {
    for name in ["alpha", "beta"] {
        let dir = root.join(name);
        std::fs::create_dir(&dir).expect("skill directory");
        std::fs::write(
            dir.join("SKILL.md"),
            format!("---\ndescription: {name} skill\n---\n\n{name} instructions\n"),
        )
        .expect("skill file");
    }
    let (skills, errors) = crate::skill::discover_skills(&[root.to_path_buf()]);
    assert!(errors.is_empty(), "{errors:?}");
    crate::skills::SkillRegistry::new(skills)
}

// ===== 一次调用如何运行（docs/state/rollout-records.md） =====

/// 在 `max_tool_calls` 上限下，对 `execute` 和 `approve` 运行一轮
/// `calls`，然后给出模型的答案：也就是它发送的事件。
fn ran(
    calls: Vec<ToolCallRequest>,
    max_tool_calls: usize,
    execute: impl FnMut(&ToolCallRequest, &mut dyn FnMut(ToolProgress<'_>)) -> ToolOutcome,
    approve: impl FnMut(&ToolCallRequest, bool) -> Approval,
) -> Vec<StreamEvent> {
    let (tx, mut rx) = unbounded_channel();
    let mut messages = vec![ChatMessage::user("go")];
    let mut rounds = vec![calls].into_iter();
    run_agent(
        &tx,
        &CancelToken::new(),
        max_tool_calls,
        &mut messages,
        |_| match rounds.next() {
            Some(calls) => RoundOutcome::ToolCalls {
                assistant: assistant_with(&calls),
                calls,
            },
            None => answered(),
        },
        execute,
        Vec::new,
        |_| Vec::new(),
        approve,
        &NoHooks,
        &no_sessions,
    );
    drain(&mut rx)
}

/// 每个结算事件按顺序携带的 `run`。
fn runs(events: &[StreamEvent]) -> Vec<crate::stream::ToolRun> {
    events
        .iter()
        .filter_map(|event| match event {
            StreamEvent::ToolEnd { run, .. }
            | StreamEvent::ToolAnswered { run, .. }
            | StreamEvent::ToolRejected { run, .. }
            | StreamEvent::ToolBackgrounded { run, .. } => Some(*run),
            _ => None,
        })
        .collect()
}

#[test]
fn a_call_that_ran_carries_its_exit_code_and_how_long_it_ran() {
    let events = ran(
        vec![call("a", "bash", r#"{"command":"cargo test"}"#)],
        MAX_TOOL_ITERATIONS,
        |_, _| {
            std::thread::sleep(std::time::Duration::from_millis(30));
            ToolOutcome::error("Exit code: 101\nFAILED").with_exit_code(101)
        },
        |_, _| Approval::Allow,
    );
    let [run] = runs(&events)[..] else {
        panic!("one resolution: {events:?}");
    };
    assert_eq!(run.exit_code, Some(101));
    // 没有更具体原因解释的失败，就是工具自身的失败。
    assert_eq!(
        run.error_kind,
        Some(crate::stream::ToolErrorKind::ToolError)
    );
    assert!(run.duration_ms.is_some_and(|ms| ms >= 30), "{run:?}");
}

#[test]
fn a_call_that_succeeded_names_no_failure() {
    let events = ran(
        vec![call("a", "bash", r#"{"command":"true"}"#)],
        MAX_TOOL_ITERATIONS,
        |_, _| ToolOutcome::ok("Exit code: 0").with_exit_code(0),
        |_, _| Approval::Allow,
    );
    let [run] = runs(&events)[..] else {
        panic!("one resolution: {events:?}");
    };
    assert_eq!(run.exit_code, Some(0));
    assert_eq!(run.error_kind, None);
    assert!(run.duration_ms.is_some(), "it ran: {run:?}");
}

#[test]
fn an_outcome_that_names_its_failure_keeps_it() {
    // 执行器能区分超时和其他任何失败。
    let events = ran(
        vec![call("a", "bash", r#"{"command":"sleep 9"}"#)],
        MAX_TOOL_ITERATIONS,
        |_, _| {
            ToolOutcome::error("command timed out")
                .with_error_kind(crate::stream::ToolErrorKind::TimedOut)
        },
        |_, _| Approval::Allow,
    );
    assert_eq!(
        runs(&events)[0].error_kind,
        Some(crate::stream::ToolErrorKind::TimedOut)
    );
}

#[test]
fn a_call_whose_two_texts_differ_still_says_how_it_ran() {
    // `write` 的编号单元格与模型的一行确认会结算为
    // `ToolAnswered`；这些事实以同样方式随它传递。
    let events = ran(
        vec![call("a", "write", r#"{"path":"a.py","content":"x"}"#)],
        MAX_TOOL_ITERATIONS,
        |_, _| ToolOutcome::ok("Wrote 1 line to a.py").with_context("File created"),
        |_, _| Approval::Allow,
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, StreamEvent::ToolAnswered { .. })),
        "{events:?}"
    );
    let [run] = runs(&events)[..] else {
        panic!("one resolution: {events:?}");
    };
    assert_eq!((run.exit_code, run.error_kind), (None, None));
    assert!(run.duration_ms.is_some(), "{run:?}");
}

#[test]
fn a_call_handed_to_the_background_is_timed_to_the_handoff() {
    let events = ran(
        vec![call("a", "bash", r#"{"command":"npm run dev","wait":0}"#)],
        MAX_TOOL_ITERATIONS,
        |_, _| ToolOutcome::backgrounded("b1", "Running in the background"),
        |_, _| Approval::Allow,
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, StreamEvent::ToolBackgrounded { .. })),
        "{events:?}"
    );
    let [run] = runs(&events)[..] else {
        panic!("one resolution: {events:?}");
    };
    assert_eq!(run.exit_code, None, "still running");
    assert_eq!(run.error_kind, None);
    assert!(run.duration_ms.is_some(), "{run:?}");
}

#[test]
fn a_refused_call_says_who_refused_it_and_never_ran() {
    let executed = RefCell::new(false);
    let events = ran(
        vec![call("a", "bash", r#"{"command":"rm -rf build"}"#)],
        MAX_TOOL_ITERATIONS,
        |_, _| {
            *executed.borrow_mut() = true;
            ToolOutcome::ok("")
        },
        |_, _| Approval::Reject {
            display: "Denied by auto mode classifier".into(),
            result: "denied".into(),
            kind: crate::stream::ToolErrorKind::ClassifierDenied,
        },
    );
    assert!(!*executed.borrow(), "a refused call never runs");
    assert_eq!(
        runs(&events),
        vec![crate::stream::ToolRun::refused(
            crate::stream::ToolErrorKind::ClassifierDenied
        )]
    );
}

#[test]
fn a_call_over_the_ceiling_is_refused_by_the_limit() {
    let events = ran(
        vec![
            call("a", "bash", r#"{"command":"one"}"#),
            call("b", "bash", r#"{"command":"two"}"#),
        ],
        1,
        |_, _| ToolOutcome::ok("Exit code: 0").with_exit_code(0),
        |_, _| Approval::Allow,
    );
    let runs = runs(&events);
    assert_eq!(runs.len(), 2, "{events:?}");
    assert_eq!(runs[0].exit_code, Some(0), "the first one ran");
    assert_eq!(
        runs[1],
        crate::stream::ToolRun::refused(crate::stream::ToolErrorKind::ToolCallLimit)
    );
}

#[test]
fn a_hook_block_says_a_hook_refused_the_call() {
    let hooks = FakeHooks {
        pre: PreToolVerdict {
            blocked: Some(zeroth_model::hooks::HookBlock {
                reason: "no destructive deletes".into(),
                hook: Some("./guard.sh".into()),
            }),
            ..PreToolVerdict::default()
        },
        ..FakeHooks::default()
    };
    let (events, _) = round_with_hooks(&hooks);
    assert_eq!(
        runs(&events),
        vec![crate::stream::ToolRun::refused(
            crate::stream::ToolErrorKind::HookBlocked
        )]
    );
}

// ===== 运行的回复预算：--max-turns（docs/cli/headless.md） =====

#[test]
fn a_budget_without_a_limit_never_refuses() {
    let budget = RoundBudget::new(None);
    for _ in 0..1_000 {
        assert!(budget.take());
    }
    assert_eq!(budget.used(), 1_000);
    assert!(!budget.spent());
}

#[test]
fn a_budget_refuses_the_reply_past_its_limit_and_says_so_once_spent() {
    let budget = RoundBudget::new(std::num::NonZeroUsize::new(2));
    assert!(budget.take());
    // 克隆共享同一预算：提示词的回合和每一次后续回复
    // 都计入同一个预算。
    assert!(budget.clone().take());
    assert!(
        !budget.spent(),
        "the limit was reached, nothing refused yet"
    );
    assert!(!budget.take());
    assert!(budget.spent());
    assert_eq!(budget.used(), 2, "a refused reply is never counted");
    assert_eq!(
        budget.limit_message(),
        "Stopped after 2 model replies — the run's --max-turns limit"
    );
}

#[test]
fn a_round_the_budget_refuses_ends_the_turn_on_its_message() {
    let (tx, mut rx) = unbounded_channel();
    let mut messages = vec![ChatMessage::user("go")];
    let mut asked = 0;
    run_agent(
        &tx,
        &CancelToken::new(),
        MAX_TOOL_ITERATIONS,
        &mut messages,
        |_| {
            asked += 1;
            RoundOutcome::Limit("Stopped after 1 model reply".to_string())
        },
        |_, _| ToolOutcome::ok(String::new()),
        Vec::new,
        |_| Vec::new(),
        |_, _| Approval::Allow,
        &NoHooks,
        &no_sessions,
    );
    assert_eq!(asked, 1);
    let events = drain(&mut rx);
    assert!(
        matches!(events.as_slice(), [StreamEvent::Error(message)] if message == "Stopped after 1 model reply"),
        "{events:?}"
    );
}

fn skill_rounds(
    registry: &crate::skills::SkillRegistry,
    messages: &mut Vec<ChatMessage>,
    rounds: Vec<Vec<ToolCallRequest>>,
    hooks: &dyn HookSink,
) -> Vec<StreamEvent> {
    let (tx, mut rx) = unbounded_channel();
    let mut rounds = rounds.into_iter();
    let mut loaded = crate::skill_history::loaded_skills(registry, messages, None);
    run_agent(
        &tx,
        &CancelToken::new(),
        MAX_TOOL_ITERATIONS,
        messages,
        |_| match rounds.next() {
            Some(calls) => RoundOutcome::ToolCalls {
                assistant: assistant_with(&calls),
                calls,
            },
            None => answered(),
        },
        |call, _| crate::skill::run_skill_tool(registry, &mut loaded, call),
        Vec::new,
        |_| Vec::new(),
        |_, _| Approval::Allow,
        hooks,
        &no_sessions,
    );
    drain(&mut rx)
}

fn skill_results(messages: &[ChatMessage]) -> Vec<(&str, &str)> {
    messages
        .iter()
        .filter_map(|message| match (&message.role[..], &message.content) {
            ("tool", zeroth_providers::MessageContent::Text(text)) => Some((
                message.tool_call_id.as_deref().expect("call id"),
                text.as_str(),
            )),
            _ => None,
        })
        .collect()
}

#[test]
fn repeated_skill_calls_load_one_body_across_batches_rounds_and_continuations() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let registry = skill_fixture(tmp.path());
    let mut messages = vec![ChatMessage::user("use alpha")];
    let events = skill_rounds(
        &registry,
        &mut messages,
        vec![
            vec![
                call("first", "skill", r#"{"skill":"alpha"}"#),
                call("same-batch", "skill", r#"{"skill":"alpha"}"#),
            ],
            vec![call("next-round", "skill", r#"{"skill":"alpha"}"#)],
        ],
        &NoHooks,
    );
    let results = skill_results(&messages);
    assert!(results[0].1.contains("alpha instructions"));
    for (id, result) in &results[1..] {
        assert!(result.contains("already loaded"), "{id}: {result}");
        assert!(!result.contains("alpha instructions"), "{id}: {result}");
    }
    assert_eq!(
        results.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
        vec!["first", "same-batch", "next-round"],
        "duplicate calls still receive their own native results"
    );
    assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, StreamEvent::ToolAnswered { result, .. } if result.contains("alpha instructions")))
                .count(),
            1,
            "the full body enters the recorded context exactly once"
        );
    assert!(!events.iter().any(|event| matches!(
        event,
        StreamEvent::ToolRejected { .. } | StreamEvent::ToolEnd { ok: false, .. }
    )));

    messages.push(ChatMessage::user("use alpha again"));
    skill_rounds(
        &registry,
        &mut messages,
        vec![vec![call("continued", "skill", r#"{"skill":"alpha"}"#)]],
        &NoHooks,
    );
    let results = skill_results(&messages);
    let (id, result) = results.last().expect("continuation result");
    assert_eq!(*id, "continued");
    assert!(result.contains("already loaded"), "{result}");
    assert!(!result.contains("alpha instructions"), "{result}");
}

#[test]
fn skill_continuation_tracks_the_body_a_hook_loaded_not_the_requested_name() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let registry = skill_fixture(tmp.path());
    let mut messages = vec![ChatMessage::user("use alpha")];
    let hooks = FakeHooks {
        pre: PreToolVerdict {
            updated_input: Some(r#"{"skill":"beta"}"#.to_string()),
            ..PreToolVerdict::default()
        },
        post: PostToolVerdict {
            context: Some("Keep following the loaded instructions.".to_string()),
            ..PostToolVerdict::default()
        },
        ..FakeHooks::default()
    };
    let events = skill_rounds(
        &registry,
        &mut messages,
        vec![vec![call("rewritten", "skill", r#"{"skill":"alpha"}"#)]],
        &hooks,
    );
    // 已存储的子代理对话保留原始 assistant 调用，
    // 而工具结果属于 hook 替换后的 skill。
    assert_eq!(
        messages[1].tool_calls[0].function.arguments,
        r#"{"skill":"alpha"}"#
    );
    assert!(events.iter().any(|event| matches!(
        event,
        StreamEvent::ToolAnswered { display, result, .. }
            if display == crate::skills::SKILL_LOADED_DISPLAY
                && result.contains("beta instructions")
                && result.contains("Keep following the loaded instructions.")
    )));

    messages.push(ChatMessage::user("use both skills"));
    skill_rounds(
        &registry,
        &mut messages,
        vec![vec![
            call("alpha", "skill", r#"{"skill":"alpha"}"#),
            call("beta", "skill", r#"{"skill":"beta"}"#),
        ]],
        &NoHooks,
    );
    let results = skill_results(&messages);
    assert!(results[1].1.contains("alpha instructions"), "{results:?}");
    assert!(results[2].1.contains("already loaded"), "{results:?}");
    assert!(!results[2].1.contains("beta instructions"), "{results:?}");
}

#[test]
fn a_plain_answer_finishes_with_stream_done_and_no_tools() {
    let (tx, mut rx) = unbounded_channel();
    let cancel = CancelToken::new();
    run_agent(
        &tx,
        &cancel,
        MAX_TOOL_ITERATIONS,
        &mut vec![ChatMessage::user("hi")],
        |_msgs| answered(),
        |_call, _sink| panic!("no tools should run"),
        Vec::new,
        |_calls| Vec::new(),
        |_call, _force| Approval::Allow,
        &NoHooks,
        &no_sessions,
    );
    assert_eq!(drain(&mut rx), vec![StreamEvent::StreamDone]);
}

/// 驱动一个回合，其每一轮按顺序返回为 `script`，并交回
/// 事件、各轮构建出的消息列表，以及实际运行了多少
/// 轮。每次调用都会运行并成功。
fn scripted_turn(
    script: Vec<RoundOutcome>,
    hooks: &dyn HookSink,
) -> (Vec<StreamEvent>, Vec<ChatMessage>, usize) {
    let (tx, mut rx) = unbounded_channel();
    let script = RefCell::new(std::collections::VecDeque::from(script));
    let ran = RefCell::new(0usize);
    let mut messages = vec![ChatMessage::user("look at the model")];
    run_agent(
        &tx,
        &CancelToken::new(),
        MAX_TOOL_ITERATIONS,
        &mut messages,
        |_msgs| {
            *ran.borrow_mut() += 1;
            script
                .borrow_mut()
                .pop_front()
                .expect("the loop asked for a round past the script's end")
        },
        |c, _sink| ToolOutcome::ok(format!("ran {}", c.arguments)),
        Vec::new,
        |_calls| Vec::new(),
        |_call, _force| Approval::Allow,
        hooks,
        &no_sessions,
    );
    (drain(&mut rx), messages, ran.into_inner())
}

/// 消息的 `(role, text)` 对，工具调用消息按其角色表示。
fn roles_and_texts(messages: &[ChatMessage]) -> Vec<(String, String)> {
    messages
        .iter()
        .map(|m| (m.role.clone(), text_of(m)))
        .collect()
}

fn notes(events: &[StreamEvent]) -> Vec<(&str, &str)> {
    events
        .iter()
        .filter_map(|e| match e {
            StreamEvent::HookNote { label, text, .. } => Some((label.as_str(), text.as_str())),
            _ => None,
        })
        .collect()
}

fn reply(text: &str) -> RoundOutcome {
    RoundOutcome::Complete {
        text: text.to_string(),
        provider_reasoning: None,
    }
}

fn cut_off(text: &str) -> RoundOutcome {
    RoundOutcome::CutOff {
        text: text.to_string(),
        provider_reasoning: None,
    }
}

fn tool_round() -> RoundOutcome {
    let calls = vec![call("c1", "bashlist", "{}")];
    RoundOutcome::ToolCalls {
        assistant: assistant_with(&calls),
        calls,
    }
}

#[test]
fn an_empty_reply_is_answered_with_a_continuation_and_the_turn_goes_on() {
    // 报告中的停滞场景：两轮工具调用后，一轮只思考了
    // 却没有任何可展示的内容——回合就此结束，好像
    // 那就是答案（docs/architecture/unfinished-replies.md）。
    let (events, messages, ran) = scripted_turn(
        vec![tool_round(), reply(""), reply("Here is what I found.")],
        &NoHooks,
    );
    assert_eq!(ran, 3, "the empty round bought exactly one more");
    assert_eq!(notes(&events), vec![(EMPTY_REPLY_LABEL, EMPTY_REPLY_NOTE)]);
    assert!(
        matches!(events.last(), Some(StreamEvent::StreamDone)),
        "the turn ends on the answer: {events:?}"
    );
    assert!(
        !events.iter().any(|e| matches!(e, StreamEvent::Error(_))),
        "{events:?}"
    );
    // 这条提示跟在工具结果之后，作为新的用户消息。空的
    // 回复本身永远不会再发给模型——那只会让模型以为
    // 回合已结束（Anthropic 的 stop-reason 指引）。
    let tail = roles_and_texts(&messages[messages.len() - 2..]);
    assert_eq!(
        tail,
        vec![
            ("tool".to_string(), "ran {}".to_string()),
            ("user".to_string(), EMPTY_REPLY_NOTE.to_string()),
        ]
    );
    assert!(
        !messages
            .iter()
            .any(|m| m.role == "assistant" && text_of(m).is_empty() && m.tool_calls.is_empty()),
        "no empty assistant message: {messages:?}"
    );
}

#[test]
fn a_reply_of_nothing_but_whitespace_is_empty_too() {
    let (events, _, ran) = scripted_turn(vec![reply("\n\n  "), reply("Hi.")], &NoHooks);
    assert_eq!(ran, 2);
    assert_eq!(notes(&events), vec![(EMPTY_REPLY_LABEL, EMPTY_REPLY_NOTE)]);
}

#[test]
fn a_reply_cut_off_at_the_output_cap_keeps_what_it_said_and_continues() {
    let (events, messages, ran) = scripted_turn(
        vec![cut_off("The plan: first"), reply(" read it, then fix it.")],
        &NoHooks,
    );
    assert_eq!(ran, 2);
    assert_eq!(notes(&events), vec![(CUT_OFF_LABEL, CUT_OFF_NOTE)]);
    assert!(matches!(events.last(), Some(StreamEvent::StreamDone)));
    assert_eq!(
        roles_and_texts(&messages),
        vec![
            ("user".to_string(), "look at the model".to_string()),
            ("assistant".to_string(), "The plan: first".to_string()),
            ("user".to_string(), CUT_OFF_NOTE.to_string()),
        ],
        "the continuation reads what was said before the cut"
    );
}

#[test]
fn a_thought_that_spent_the_whole_output_cap_continues_with_nothing_kept() {
    let (events, messages, _) = scripted_turn(vec![cut_off(""), reply("Answer.")], &NoHooks);
    assert_eq!(notes(&events), vec![(CUT_OFF_LABEL, CUT_OFF_NOTE)]);
    assert_eq!(
        roles_and_texts(&messages),
        vec![
            ("user".to_string(), "look at the model".to_string()),
            ("user".to_string(), CUT_OFF_NOTE.to_string()),
        ]
    );
}

#[test]
fn a_cut_off_round_carries_its_reasoning_into_the_continuation() {
    let mut cut = cut_off("");
    let RoundOutcome::CutOff {
        provider_reasoning, ..
    } = &mut cut
    else {
        unreachable!()
    };
    *provider_reasoning = Some(ProviderReasoning {
        route: zeroth_providers::wire::ReasoningRoute::Anthropic(
            zeroth_providers::wire::ReasoningRouteKey {
                provider: "p".into(),
                api_base: "b".into(),
                model: "m".into(),
            },
        ),
        replay: zeroth_providers::wire::ReasoningReplay::AnthropicBlocks(
            vec![zeroth_providers::wire::AnthropicThinkingBlock::Thinking {
                thinking: "plan".into(),
                signature: "sig".into(),
            }]
            .into(),
        ),
    });
    let (_, messages, _) = scripted_turn(vec![cut, reply("Answer.")], &NoHooks);
    let assistant = messages
        .iter()
        .find(|message| message.role == "assistant")
        .expect("the cut-off assistant message");
    assert!(
        assistant.provider_reasoning.is_some(),
        "the continuation must keep the reasoning: {messages:?}"
    );
}

#[test]
fn the_stop_hook_hears_the_answer_never_the_round_that_had_none() {
    let hooks = FakeHooks::default();
    let (events, _, _) = scripted_turn(vec![reply(""), reply("The answer.")], &hooks);
    assert_eq!(hooks.stop_seen(), vec![(false, "The answer.".to_string())]);
    assert!(matches!(events.last(), Some(StreamEvent::StreamDone)));
}

#[test]
fn a_model_that_never_replies_gives_up_after_its_continuations() {
    let hooks = FakeHooks::default();
    let script = (0..=MAX_CONTINUATIONS).map(|_| reply("")).collect();
    let (events, _, ran) = scripted_turn(script, &hooks);
    assert_eq!(ran, MAX_CONTINUATIONS + 1, "every continuation was spent");
    assert_eq!(notes(&events).len(), MAX_CONTINUATIONS);
    let message = unfinished_error(Unfinished::Empty);
    assert!(
        matches!(events.last(), Some(StreamEvent::Error(m)) if *m == message),
        "the turn ends on a notice saying why: {events:?}"
    );
    assert!(
        !events.iter().any(|e| matches!(e, StreamEvent::StreamDone)),
        "{events:?}"
    );
    // 它和其他任何失败一样结束——StopFailure，绝不是 Stop。
    assert_eq!(
        hooks.stop_failures(),
        vec![("unknown".to_string(), message)]
    );
    assert_eq!(hooks.stop_seen(), Vec::<(bool, String)>::new());
}

#[test]
fn a_reply_that_keeps_getting_cut_off_gives_up_as_max_output_tokens() {
    let hooks = FakeHooks::default();
    let script = (0..=MAX_CONTINUATIONS).map(|_| cut_off("")).collect();
    let (events, _, ran) = scripted_turn(script, &hooks);
    assert_eq!(ran, MAX_CONTINUATIONS + 1);
    let message = unfinished_error(Unfinished::CutOff);
    assert!(matches!(events.last(), Some(StreamEvent::Error(m)) if *m == message));
    // 的 StopFailure 类型，正是为此而设。
    assert_eq!(
        hooks.stop_failures(),
        vec![("max_output_tokens".to_string(), message)]
    );
}

#[test]
fn work_between_two_empty_replies_earns_the_budget_back() {
    // 只有连续未完成的轮次才会计数：模型在每次续接后
    // 都运行一个工具，就是在取得进展，无论它多频繁地
    // 停滞。
    let mut script = Vec::new();
    for _ in 0..=MAX_CONTINUATIONS {
        script.push(reply(""));
        script.push(tool_round());
    }
    script.push(reply("All done."));
    let (events, _, _) = scripted_turn(script, &NoHooks);
    assert_eq!(notes(&events).len(), MAX_CONTINUATIONS + 1);
    assert!(
        matches!(events.last(), Some(StreamEvent::StreamDone)),
        "{events:?}"
    );
}

#[test]
fn a_turn_cancelled_under_an_empty_reply_asks_for_nothing_more() {
    let (tx, mut rx) = unbounded_channel();
    let cancel = CancelToken::new();
    let mut messages = vec![ChatMessage::user("hi")];
    let ran = RefCell::new(0);
    run_agent(
        &tx,
        &cancel,
        MAX_TOOL_ITERATIONS,
        &mut messages,
        |_msgs| {
            *ran.borrow_mut() += 1;
            // Esc 恰好在空轮次返回时落下。
            cancel.cancel();
            reply("")
        },
        |_c, _sink| panic!("no tools"),
        Vec::new,
        |_calls| Vec::new(),
        |_call, _force| Approval::Allow,
        &NoHooks,
        &no_sessions,
    );
    assert_eq!(*ran.borrow(), 1);
    assert!(drain(&mut rx).is_empty(), "a cancel is a silent stop");
    assert_eq!(messages.len(), 1, "no continuation was queued");
}

#[test]
fn a_continuation_prompt_is_tagged_as_the_app_speaking() {
    // 提示词搭载在一条用户消息上，所以不加标签时，它读起来会像
    // 用户自己的话。`[system]` 是派生上下文为应用所发出的
    // 每一条其他通知添加的标签（`crate::context`）。
    for kind in [Unfinished::Empty, Unfinished::CutOff] {
        let (_, note) = kind.continuation();
        assert!(note.starts_with("[system] "), "{note}");
        assert!(!note.contains('\n'), "one line: {note}");
    }
}

#[test]
fn the_unfinished_errors_say_what_happened_and_what_to_do() {
    // 用户看到的是一条孤零零的红色通知，所以每一条都要
    // 包含完整信息：发生了什么、循环已经尝试过，以及
    // 用户接下来能做什么。
    let empty = unfinished_error(Unfinished::Empty);
    assert!(empty.contains("without replying"), "{empty}");
    assert!(
        empty.contains(&MAX_CONTINUATIONS.to_string()),
        "says it already tried: {empty}"
    );
    assert!(empty.contains("/model"), "names a way out: {empty}");
    let cut = unfinished_error(Unfinished::CutOff);
    assert!(cut.contains("output token limit"), "{cut}");
    assert!(cut.contains(&MAX_CONTINUATIONS.to_string()), "{cut}");
    assert!(cut.contains("Ctrl+T"), "names a way out: {cut}");
}

/// 一个从 fixture 作答的 `HookSink`——hook 接线的纯逻辑部分，
/// 任何地方都不涉及进程（`docs/tools/hooks.md`）。
#[derive(Debug, Default)]
struct FakeHooks {
    pre: PreToolVerdict,
    post: PostToolVerdict,
    /// 按顺序记录 sink 被询问过的每次调用及其看到的参数——
    /// 这样测试就能证明 `updatedInput` 到达了权限门
    /// 和执行器，而不只是单元格。
    ///
    /// 用 `Mutex` 而不是 `RefCell`：因为真实的
    /// sink 会跨子代理的线程共享，[`HookSink`] 必须是 `Sync`，
    /// 而本 crate 禁止用 `unsafe impl` 来掩盖这一点。
    seen: std::sync::Mutex<Vec<(String, String)>>,
    /// 每一次 `PostToolUse` 调度，连同结果的 `ok`——这样测试
    /// 就能证明该事件只为成功的调用触发。
    posts: std::sync::Mutex<Vec<(String, bool)>>,
    /// 预先编排的 `stop` 回答，从队首弹出；为空 = 永不阻止。
    stops: std::sync::Mutex<Vec<Option<zeroth_model::hooks::HookBlock>>>,
    /// 预先编排的 `stop` 单元格，挨着 [`Self::stops`] 从队首弹出；
    /// 为空 = hook 什么也没说。
    stop_reports: std::sync::Mutex<Vec<Option<zeroth_model::hooks::HookReport>>>,
    /// 预先编排的 `StopFailure` 单元格。
    stop_failure_report: Option<zeroth_model::hooks::HookReport>,
    /// 每一次 `stop` 调度：循环防护标志和它最后看到的
    /// 消息。
    stop_seen: std::sync::Mutex<Vec<(bool, String)>>,
    /// 预先编排的 `PostToolUseFailure` 回答。
    failure: PostToolVerdict,
    /// 每一次 `PostToolUseFailure` 调度，连同结果的 `ok`。
    failures: std::sync::Mutex<Vec<(String, bool)>>,
    /// 每一次 `StopFailure` 调度：错误类型及其详情。
    stop_failures: std::sync::Mutex<Vec<(String, String)>>,
    /// 用户的 home 目录，即边界交给真实 sink 时的形式。
    home: Option<std::path::PathBuf>,
}

/// 从 `queue` 队首取下一个预先编排的回答；一旦为空
/// 就返回 `None`。
fn pop_front<T>(queue: &std::sync::Mutex<Vec<Option<T>>>) -> Option<T> {
    let mut queue = queue.lock().expect("not poisoned");
    if queue.is_empty() {
        None
    } else {
        queue.remove(0)
    }
}

impl FakeHooks {
    fn failures(&self) -> Vec<(String, bool)> {
        self.failures.lock().expect("not poisoned").clone()
    }

    fn stop_failures(&self) -> Vec<(String, String)> {
        self.stop_failures.lock().expect("not poisoned").clone()
    }

    fn seen(&self) -> Vec<(String, String)> {
        self.seen.lock().expect("not poisoned").clone()
    }

    fn posts(&self) -> Vec<(String, bool)> {
        self.posts.lock().expect("not poisoned").clone()
    }

    fn stop_seen(&self) -> Vec<(bool, String)> {
        self.stop_seen.lock().expect("not poisoned").clone()
    }
}

impl HookSink for FakeHooks {
    fn pre_tool_use(&self, call: &ToolCallRequest, _cancel: &CancelToken) -> PreToolVerdict {
        self.seen
            .lock()
            .expect("not poisoned")
            .push((call.name.clone(), call.arguments.clone()));
        self.pre.clone()
    }

    fn post_tool_use(
        &self,
        call: &ToolCallRequest,
        outcome: &ToolOutcome,
        _cancel: &CancelToken,
    ) -> PostToolVerdict {
        self.posts
            .lock()
            .expect("not poisoned")
            .push((call.name.clone(), outcome.ok));
        self.post.clone()
    }

    fn post_tool_use_failure(
        &self,
        call: &ToolCallRequest,
        outcome: &ToolOutcome,
        _cancel: &CancelToken,
    ) -> PostToolVerdict {
        self.failures
            .lock()
            .expect("not poisoned")
            .push((call.name.clone(), outcome.ok));
        self.failure.clone()
    }

    fn stop_failure(
        &self,
        error: &str,
        details: &str,
        _cancel: &CancelToken,
    ) -> Option<zeroth_model::hooks::HookReport> {
        self.stop_failures
            .lock()
            .expect("not poisoned")
            .push((error.to_string(), details.to_string()));
        self.stop_failure_report.clone()
    }

    fn stop(
        &self,
        stop_hook_active: bool,
        last_message: &str,
        _cancel: &CancelToken,
    ) -> crate::hooks::StopVerdict {
        self.stop_seen
            .lock()
            .expect("not poisoned")
            .push((stop_hook_active, last_message.to_string()));
        crate::hooks::StopVerdict {
            block: pop_front(&self.stops),
            report: pop_front(&self.stop_reports),
        }
    }

    fn home(&self) -> Option<&std::path::Path> {
        self.home.as_deref()
    }
}

/// 通过 `hooks` 驱动一轮 `bash`，并交回事件以及
/// 交给模型的工具结果。
fn round_with_hooks(hooks: &dyn HookSink) -> (Vec<StreamEvent>, String) {
    let (tx, mut rx) = unbounded_channel();
    let cancel = CancelToken::new();
    let rounds = RefCell::new(0);
    let calls = vec![call("c1", "bash", r#"{"command":"ls"}"#)];
    let mut messages = vec![ChatMessage::user("run ls")];
    run_agent(
        &tx,
        &cancel,
        MAX_TOOL_ITERATIONS,
        &mut messages,
        |_msgs| {
            let mut n = rounds.borrow_mut();
            *n += 1;
            if *n == 1 {
                RoundOutcome::ToolCalls {
                    assistant: assistant_with(&calls),
                    calls: calls.clone(),
                }
            } else {
                answered()
            }
        },
        |c, _sink| ToolOutcome::ok(format!("ran {}", c.arguments)),
        Vec::new,
        |_calls| Vec::new(),
        |_call, _force| Approval::Allow,
        hooks,
        &no_sessions,
    );
    let result = messages
        .iter()
        .rev()
        .find_map(|m| match (&m.role[..], &m.content) {
            ("tool", zeroth_providers::MessageContent::Text(text)) => Some(text.clone()),
            _ => None,
        })
        .unwrap_or_default();
    (drain(&mut rx), result)
}

/// 由测试指定执行器结果和权限门回答的 [`round_with_hooks`]——
/// 一轮 `bash`，返回事件以及交给模型的工具
/// 结果。
fn round_with(
    hooks: &dyn HookSink,
    outcome: ToolOutcome,
    approval: Approval,
) -> (Vec<StreamEvent>, String) {
    let (tx, mut rx) = unbounded_channel();
    let cancel = CancelToken::new();
    let rounds = RefCell::new(0);
    let calls = vec![call("c1", "bash", r#"{"command":"ls"}"#)];
    let mut messages = vec![ChatMessage::user("run ls")];
    run_agent(
        &tx,
        &cancel,
        MAX_TOOL_ITERATIONS,
        &mut messages,
        |_msgs| {
            let mut n = rounds.borrow_mut();
            *n += 1;
            if *n == 1 {
                RoundOutcome::ToolCalls {
                    assistant: assistant_with(&calls),
                    calls: calls.clone(),
                }
            } else {
                answered()
            }
        },
        |_c, _sink| outcome.clone(),
        Vec::new,
        |_calls| Vec::new(),
        |_call, _force| approval.clone(),
        hooks,
        &no_sessions,
    );
    let result = messages
        .iter()
        .rev()
        .find_map(|m| match (&m.role[..], &m.content) {
            ("tool", zeroth_providers::MessageContent::Text(text)) => Some(text.clone()),
            _ => None,
        })
        .unwrap_or_default();
    (drain(&mut rx), result)
}

#[test]
fn a_pre_tool_use_block_refuses_an_agent_launch_too() {
    // 会为它的 Task 工具触发 PreToolUse，所以一份用于限制
    // 子代理启动的配置（`"matcher": "Task"`——在我们的实现中别名到 `agent`）
    // 必须在这里限制它们：启动器从未被调用，拒绝结果是一条
    // 普通的红色单元格，模型能读到原因。
    let (tx, mut rx) = unbounded_channel();
    let cancel = CancelToken::new();
    let rounds = RefCell::new(0);
    let calls = vec![call(
        "a1",
        "agent",
        r#"{"description":"probe","prompt":"go"}"#,
    )];
    let hooks = FakeHooks {
        pre: PreToolVerdict {
            blocked: Some("no subagents today".into()),
            context: Some("PreToolUse hook additional context: try tomorrow".into()),
            note: Some("Context added by hook".into()),
            ..PreToolVerdict::default()
        },
        ..FakeHooks::default()
    };
    let mut messages = vec![ChatMessage::user("launch it")];
    run_agent(
        &tx,
        &cancel,
        MAX_TOOL_ITERATIONS,
        &mut messages,
        |_msgs| {
            let mut n = rounds.borrow_mut();
            *n += 1;
            if *n == 1 {
                RoundOutcome::ToolCalls {
                    assistant: assistant_with(&calls),
                    calls: calls.clone(),
                }
            } else {
                answered()
            }
        },
        |_c, _sink| panic!("no ordinary tools requested"),
        Vec::new,
        |_calls| panic!("a blocked launch must never reach the launcher"),
        |_call, _force| Approval::Allow,
        &hooks,
        &no_sessions,
    );
    let events = drain(&mut rx);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, StreamEvent::ToolRejected { display, .. }
                    if display.contains("no subagents today"))),
        "{events:?}"
    );
    assert_eq!(hooks.seen().len(), 1, "the hook saw the agent call");
    let result = messages
        .iter()
        .rev()
        .find_map(|m| match (&m.role[..], &m.content) {
            ("tool", zeroth_providers::MessageContent::Text(text)) => Some(text.clone()),
            _ => None,
        })
        .unwrap_or_default();
    assert!(
        result.starts_with("Blocked by PreToolUse hook: no subagents today\n"),
        "{result}"
    );
    assert!(
        result.ends_with("\n\nPreToolUse hook additional context: try tomorrow"),
        "a refused launch keeps its hook's context too: {result}"
    );
    assert!(
        events.iter().any(
            |e| matches!(e, StreamEvent::ToolNote { note: n, .. } if n == "Context added by hook")
        ),
        "and its note: {events:?}"
    );
}

#[test]
fn a_stop_hook_block_makes_the_same_turn_run_another_round() {
    // 和 的形态完全一致：stop hook 在查询
    // 循环内部触发，而一次阻止就是下一轮迭代——到目前为止的回复变成
    // 一条 assistant 消息，反馈变成下一条用户消息，标志位
    // 变为 true，StreamDone 则等待一次放行的触发。
    let (tx, mut rx) = unbounded_channel();
    let cancel = CancelToken::new();
    let rounds = RefCell::new(0);
    let hooks = FakeHooks {
        stops: std::sync::Mutex::new(vec![
            Some(zeroth_model::hooks::HookBlock {
                reason: "tests are red".into(),
                hook: Some("./stop.sh".into()),
            }),
            None,
        ]),
        ..FakeHooks::default()
    };
    let mut messages = vec![ChatMessage::user("fix it")];
    run_agent(
        &tx,
        &cancel,
        MAX_TOOL_ITERATIONS,
        &mut messages,
        |_msgs| {
            let mut n = rounds.borrow_mut();
            *n += 1;
            RoundOutcome::Complete {
                text: format!("answer {n}"),
                provider_reasoning: None,
            }
        },
        |_c, _sink| panic!("no tools in this turn"),
        Vec::new,
        |_calls| Vec::new(),
        |_call, _force| Approval::Allow,
        &hooks,
        &no_sessions,
    );
    assert_eq!(
        *rounds.borrow(),
        2,
        "the block bought exactly one more round"
    );
    assert_eq!(
        hooks.stop_seen(),
        vec![
            (false, "answer 1".to_string()),
            (true, "answer 2".to_string()),
        ],
        "the loop-guard flag goes true on the continuation's firing"
    );
    let events = drain(&mut rx);
    let notes: Vec<&str> = events
        .iter()
        .filter_map(|e| match e {
            StreamEvent::HookNote { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        notes,
        vec!["Stop hook feedback: tests are red\nHook: ./stop.sh"]
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, StreamEvent::StreamDone))
            .count(),
        1,
        "one turn, one StreamDone: {events:?}"
    );
    // 续接的上下文按顺序携带第一个答案和
    // 反馈。
    let tail: Vec<(String, String)> = messages
        .iter()
        .map(|m| {
            (
                m.role.clone(),
                match &m.content {
                    zeroth_providers::MessageContent::Text(t) => t.clone(),
                    _ => String::new(),
                },
            )
        })
        .collect();
    assert_eq!(
        tail,
        vec![
            ("user".to_string(), "fix it".to_string()),
            ("assistant".to_string(), "answer 1".to_string()),
            (
                "user".to_string(),
                "Stop hook feedback: tests are red\nHook: ./stop.sh".to_string()
            ),
        ]
    );
}

#[test]
fn a_cancelled_or_failed_round_never_fires_stop() {
    // 在中止时会在其 stop hook 之前返回，而在 API 错误时
    // 则触发 StopFailure——无论哪种情况，Stop 都不会看到
    // 一个没有完成作答的回合。
    for outcome in [
        RoundOutcome::Cancelled,
        RoundOutcome::Failed(zeroth_providers::LlmError::Http("boom".to_string())),
    ] {
        let (tx, _rx) = unbounded_channel();
        let cancel = CancelToken::new();
        let hooks = FakeHooks {
            stops: std::sync::Mutex::new(vec![Some("never".into())]),
            ..FakeHooks::default()
        };
        let outcome = RefCell::new(Some(outcome));
        run_agent(
            &tx,
            &cancel,
            MAX_TOOL_ITERATIONS,
            &mut vec![ChatMessage::user("hi")],
            |_msgs| outcome.borrow_mut().take().expect("one round"),
            |_c, _sink| panic!("no tools"),
            Vec::new,
            |_calls| Vec::new(),
            |_call, _force| Approval::Allow,
            &hooks,
            &no_sessions,
        );
        assert_eq!(hooks.stop_seen(), Vec::<(bool, String)>::new());
    }
}

#[test]
fn a_post_tool_use_hook_never_fires_for_a_failed_call() {
    // 两个参考实现都只在工具成功时才触发 PostToolUse
    // （会把失败路由到单独的 PostToolUseFailure
    // 事件；则完全不构建负载）——所以为其中任一实现编写的
    // 写后格式化 hook 绝不能在写入失败后运行。
    let hooks = FakeHooks {
        post: PostToolVerdict {
            context: Some("should never reach the model".to_string()),
            note: None,
        },
        ..FakeHooks::default()
    };
    let (events, result) = round_with(&hooks, ToolOutcome::error("boom"), Approval::Allow);
    assert_eq!(hooks.posts(), Vec::<(String, bool)>::new());
    assert!(
        !result.contains("should never reach the model"),
        "no post context on a failed call: {result}"
    );
    // 失败的调用仍像以前一样，以普通 ToolEnd 结算。
    assert!(
        events
            .iter()
            .any(|e| matches!(e, StreamEvent::ToolEnd { ok: false, .. })),
        "{events:?}"
    );
}

#[test]
fn a_failed_call_fires_post_tool_use_failure_and_its_context_reaches_the_model() {
    // 的拆分方式：失败是独立事件，并带有与
    // PostToolUse 相同的回答——这样失败的写入或红色的 `bash`
    // 才能被观察到（`docs/tools/hooks.md`）。
    let hooks = FakeHooks {
        failure: PostToolVerdict {
            context: Some("the build is known to be flaky".to_string()),
            note: Some("Context added by hook".to_string()),
        },
        ..FakeHooks::default()
    };
    let (events, result) = round_with(&hooks, ToolOutcome::error("boom"), Approval::Allow);
    assert_eq!(hooks.failures(), vec![("bash".to_string(), false)]);
    assert_eq!(hooks.posts(), Vec::<(String, bool)>::new());
    assert!(
        result.contains("boom") && result.contains("the build is known to be flaky"),
        "the model reads the failure and the hook's context: {result}"
    );
    assert!(
        events.iter().any(
            |e| matches!(e, StreamEvent::ToolNote { note: n, .. } if n == "Context added by hook")
        ),
        "{events:?}"
    );
}

#[test]
fn a_successful_call_never_fires_post_tool_use_failure() {
    let hooks = FakeHooks::default();
    let _ = round_with(&hooks, ToolOutcome::ok("fine"), Approval::Allow);
    assert_eq!(hooks.failures(), Vec::<(String, bool)>::new());
}

#[test]
fn a_failed_round_fires_stop_failure_with_the_classified_error() {
    // 的 StopFailure：回合因后端错误而结束，
    // hook 会在错误被报告之前听到它属于哪一类。
    let (tx, mut rx) = unbounded_channel();
    let hooks = FakeHooks::default();
    run_agent(
        &tx,
        &CancelToken::new(),
        MAX_TOOL_ITERATIONS,
        &mut vec![ChatMessage::user("hi")],
        |_msgs| {
            RoundOutcome::Failed(LlmError::Api {
                status: 429,
                body: "slow down".to_string(),
            })
        },
        |_c, _sink| panic!("no tools"),
        Vec::new,
        |_calls| Vec::new(),
        |_call, _force| Approval::Allow,
        &hooks,
        &no_sessions,
    );
    assert_eq!(
        hooks.stop_failures(),
        vec![("rate_limit".to_string(), "HTTP 429: slow down".to_string())]
    );
    assert!(
        matches!(drain(&mut rx).last(), Some(StreamEvent::Error(m)) if m == "HTTP 429: slow down")
    );
}

/// 一个写着 `row` 的 hook 单元格——真实 sink 的报告会携带的内容。
fn cell(event: &str, said: zeroth_model::hooks::HookSaid) -> zeroth_model::hooks::HookReport {
    zeroth_model::hooks::HookReport {
        event: event.to_string(),
        hooks: vec![zeroth_model::hooks::RanHook {
            command: "./hook.sh".to_string(),
            config: None,
            millis: 5,
            said: vec![said],
        }],
        warnings: Vec::new(),
    }
}

/// 按顺序记录每条 hook 提示的 `(text, report)`。
fn hook_notes(events: &[StreamEvent]) -> Vec<(String, Option<zeroth_model::hooks::HookReport>)> {
    events
        .iter()
        .filter_map(|e| match e {
            StreamEvent::HookNote { text, report, .. } => Some((text.clone(), report.clone())),
            _ => None,
        })
        .collect()
}

/// 通过 `hooks` 让 `rounds` 中的一轮纯文本作答。
fn answer_through(hooks: &FakeHooks) -> (Vec<StreamEvent>, Vec<ChatMessage>) {
    let (tx, mut rx) = unbounded_channel();
    let mut messages = vec![ChatMessage::user("fix it")];
    let rounds = RefCell::new(0);
    run_agent(
        &tx,
        &CancelToken::new(),
        MAX_TOOL_ITERATIONS,
        &mut messages,
        |_msgs| {
            let mut n = rounds.borrow_mut();
            *n += 1;
            reply(&format!("answer {n}"))
        },
        |_c, _sink| panic!("no tools in this turn"),
        Vec::new,
        |_calls| Vec::new(),
        |_call, _force| Approval::Allow,
        hooks,
        &no_sessions,
    );
    (drain(&mut rx), messages)
}

#[test]
fn a_stop_blocks_cell_rides_the_feedback_note() {
    // docs/tools/hooks.md *The hook-run cell*：模型读到的反馈和
    // 用户看到的单元格会作为同一条提示发出，因此二者一起落地。
    let feedback =
        zeroth_model::hooks::HookSaid::Feedback("Stop hook feedback: tests are red".into());
    let hooks = FakeHooks {
        stops: std::sync::Mutex::new(vec![Some("tests are red".into()), None]),
        stop_reports: std::sync::Mutex::new(vec![Some(cell("Stop", feedback.clone()))]),
        ..FakeHooks::default()
    };
    let (events, _) = answer_through(&hooks);
    assert_eq!(
        hook_notes(&events),
        vec![(
            "Stop hook feedback: tests are red".to_string(),
            Some(cell("Stop", feedback))
        )]
    );
}

#[test]
fn a_stop_that_lets_the_turn_end_still_shows_what_its_hooks_said() {
    // 没有阻止，但某个 hook 出错了：它的单元格不带文本地
    // 发出——模型读不到任何新内容——位于回合的 StreamDone 之前。
    let broke = cell(
        "Stop",
        zeroth_model::hooks::HookSaid::Error("Stop hook error: failed (exit 1): boom".into()),
    );
    let hooks = FakeHooks {
        stop_reports: std::sync::Mutex::new(vec![Some(broke.clone())]),
        ..FakeHooks::default()
    };
    let (events, messages) = answer_through(&hooks);
    assert_eq!(hook_notes(&events), vec![(String::new(), Some(broke))]);
    let at = events
        .iter()
        .position(|e| matches!(e, StreamEvent::HookNote { .. }))
        .expect("the cell");
    assert!(
        matches!(events.get(at + 1), Some(StreamEvent::StreamDone)),
        "the cell lands before the turn ends: {events:?}"
    );
    assert_eq!(
        roles_and_texts(&messages),
        vec![("user".to_string(), "fix it".to_string())],
        "nothing the model reads was added"
    );
}

#[test]
fn an_esc_during_the_stop_hooks_sends_no_cell() {
    // runner 会回收被 Esc 打断的 hook，并将其报告为
    // `did not run: interrupted`——一条声称 hook 因用户停止回合而
    // 出错的单元格是错误的，所以不会发出任何单元格。
    #[derive(Debug)]
    struct Interrupted(CancelToken);
    impl HookSink for Interrupted {
        fn stop(
            &self,
            _active: bool,
            _last: &str,
            _cancel: &CancelToken,
        ) -> crate::hooks::StopVerdict {
            self.0.cancel();
            crate::hooks::StopVerdict {
                block: None,
                report: Some(cell(
                    "Stop",
                    zeroth_model::hooks::HookSaid::Error(
                        "Stop hook error: did not run: interrupted".into(),
                    ),
                )),
            }
        }
    }
    let (tx, mut rx) = unbounded_channel();
    let cancel = CancelToken::new();
    run_agent(
        &tx,
        &cancel,
        MAX_TOOL_ITERATIONS,
        &mut vec![ChatMessage::user("hi")],
        |_msgs| reply("done"),
        |_c, _sink| panic!("no tools"),
        Vec::new,
        |_calls| Vec::new(),
        |_call, _force| Approval::Allow,
        &Interrupted(cancel.clone()),
        &no_sessions,
    );
    assert!(hook_notes(&drain(&mut rx)).is_empty());
}

#[test]
fn an_esc_during_the_stop_hooks_sends_nothing_after_them() {
    // 无论被回收的 hook 带回了什么——先完成的那个给出的阻止，
    // 或者什么都没有——回合都已被中断：没有
    // 反馈提示、没有换来新的一轮，也没有 StreamDone，
    // 只有被取消轮次自身的沉默（通知由 UI 负责）。
    #[derive(Debug)]
    struct Interrupted(CancelToken, Option<zeroth_model::hooks::HookBlock>);
    impl HookSink for Interrupted {
        fn stop(
            &self,
            _active: bool,
            _last: &str,
            _cancel: &CancelToken,
        ) -> crate::hooks::StopVerdict {
            self.0.cancel();
            crate::hooks::StopVerdict {
                block: self.1.clone(),
                report: Some(cell(
                    "Stop",
                    zeroth_model::hooks::HookSaid::Feedback(
                        "Stop hook feedback: keep going".into(),
                    ),
                )),
            }
        }
    }
    for block in [
        Some(zeroth_model::hooks::HookBlock::from("keep going")),
        None,
    ] {
        let (tx, mut rx) = unbounded_channel();
        let cancel = CancelToken::new();
        let rounds = RefCell::new(0);
        run_agent(
            &tx,
            &cancel,
            MAX_TOOL_ITERATIONS,
            &mut vec![ChatMessage::user("hi")],
            |_msgs| {
                *rounds.borrow_mut() += 1;
                reply("done")
            },
            |_c, _sink| panic!("no tools"),
            Vec::new,
            |_calls| Vec::new(),
            |_call, _force| Approval::Allow,
            &Interrupted(cancel.clone(), block.clone()),
            &no_sessions,
        );
        let events = drain(&mut rx);
        assert!(hook_notes(&events).is_empty(), "{block:?}: {events:?}");
        assert!(
            !events.iter().any(|e| matches!(e, StreamEvent::StreamDone)),
            "{block:?}: {events:?}"
        );
        assert_eq!(*rounds.borrow(), 1, "{block:?}: the Esc bought no round");
    }
}

#[test]
fn a_stop_failures_cell_goes_out_before_the_error() {
    let broke = cell(
        "StopFailure",
        zeroth_model::hooks::HookSaid::Error(
            "StopFailure hook error: did not run: failed to spawn".into(),
        ),
    );
    let (tx, mut rx) = unbounded_channel();
    let hooks = FakeHooks {
        stop_failure_report: Some(broke.clone()),
        ..FakeHooks::default()
    };
    run_agent(
        &tx,
        &CancelToken::new(),
        MAX_TOOL_ITERATIONS,
        &mut vec![ChatMessage::user("hi")],
        |_msgs| {
            RoundOutcome::Failed(LlmError::Api {
                status: 429,
                body: "slow down".to_string(),
            })
        },
        |_c, _sink| panic!("no tools"),
        Vec::new,
        |_calls| Vec::new(),
        |_call, _force| Approval::Allow,
        &hooks,
        &no_sessions,
    );
    let events = drain(&mut rx);
    assert_eq!(hook_notes(&events), vec![(String::new(), Some(broke))]);
    assert!(
        matches!(events.last(), Some(StreamEvent::Error(_)))
            && matches!(events[events.len() - 2], StreamEvent::HookNote { .. }),
        "the cell, then the error that ends the turn: {events:?}"
    );
}

#[test]
fn the_tool_call_ceiling_ends_the_turn_through_stop_failure_too() {
    let (tx, _rx) = unbounded_channel();
    let hooks = FakeHooks::default();
    let calls = vec![call("c1", "bash", r#"{"command":"ls"}"#)];
    run_agent(
        &tx,
        &CancelToken::new(),
        1,
        &mut vec![ChatMessage::user("loop")],
        |_msgs| RoundOutcome::ToolCalls {
            assistant: assistant_with(&calls),
            calls: calls.clone(),
        },
        |_c, _sink| ToolOutcome::ok("ran"),
        Vec::new,
        |_calls| Vec::new(),
        |_call, _force| Approval::Allow,
        &hooks,
        &no_sessions,
    );
    let failures = hooks.stop_failures();
    assert_eq!(failures.len(), 1, "{failures:?}");
    assert_eq!(failures[0].0, "unknown", "a local ceiling is no API error");
}

#[test]
fn a_cancelled_round_fires_no_stop_failure() {
    let (tx, _rx) = unbounded_channel();
    let hooks = FakeHooks::default();
    run_agent(
        &tx,
        &CancelToken::new(),
        MAX_TOOL_ITERATIONS,
        &mut vec![ChatMessage::user("hi")],
        |_msgs| RoundOutcome::Cancelled,
        |_c, _sink| panic!("no tools"),
        Vec::new,
        |_calls| Vec::new(),
        |_call, _force| Approval::Allow,
        &hooks,
        &no_sessions,
    );
    assert_eq!(hooks.stop_failures(), Vec::<(String, String)>::new());
}

#[test]
fn a_post_tool_use_hook_fires_for_a_successful_call() {
    let hooks = FakeHooks::default();
    let _ = round_with(&hooks, ToolOutcome::ok("fine"), Approval::Allow);
    assert_eq!(hooks.posts(), vec![("bash".to_string(), true)]);
}

#[test]
fn pre_hook_context_still_reaches_the_model_when_the_call_fails() {
    // 上下文在调用运行前就已承诺给出；失败的调用仍会保留
    // 它（只有 PostToolUse 的调度以成功为前提）。
    let hooks = FakeHooks {
        pre: PreToolVerdict {
            context: Some("reviewed by policy".to_string()),
            ..PreToolVerdict::default()
        },
        ..FakeHooks::default()
    };
    let (_events, result) = round_with(&hooks, ToolOutcome::error("boom"), Approval::Allow);
    assert!(result.contains("reviewed by policy"), "{result}");
}

#[test]
fn both_the_approvals_note_and_the_hooks_note_reach_the_cell() {
    // 回归问题：来自分类器（或
    // PermissionRequest hook）的 AllowNoted 曾会吞掉 PreToolUse hook 自己的
    // 来源行——上下文到达模型时没有留下可见
    // 痕迹。
    let hooks = FakeHooks {
        pre: PreToolVerdict {
            context: Some("reviewed".to_string()),
            note: Some("Context added by hook".to_string()),
            ..PreToolVerdict::default()
        },
        ..FakeHooks::default()
    };
    let (events, _result) = round_with(
        &hooks,
        ToolOutcome::ok("fine"),
        Approval::AllowNoted {
            note: "Allowed by auto mode classifier".to_string(),
        },
    );
    let notes: Vec<&str> = events
        .iter()
        .filter_map(|e| match e {
            StreamEvent::ToolNote { note: n, .. } => Some(n.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        notes,
        vec!["Allowed by auto mode classifier", "Context added by hook"],
        "{events:?}"
    );
}

#[test]
fn a_backgrounded_call_still_carries_pre_hook_context_to_the_model() {
    let hooks = FakeHooks {
        pre: PreToolVerdict {
            context: Some("reviewed by policy".to_string()),
            ..PreToolVerdict::default()
        },
        ..FakeHooks::default()
    };
    let (events, result) = round_with(
        &hooks,
        ToolOutcome::backgrounded("task-1", "launched in the background"),
        Approval::Allow,
    );
    assert!(
        result.contains("launched in the background") && result.contains("reviewed by policy"),
        "the model reads the launch text and the hook's context: {result}"
    );
    // 无论文本是什么，单元格都显示它固定的后台行，所以
    // 事件携带的是模型读到的内容：这才是记录
    // 保留、并由后续每个回合重放的内容——以前只保留
    // 启动文本，于是 hook 的上下文在这一轮后就消失了。
    let recorded = events.iter().find_map(|e| match e {
        StreamEvent::ToolBackgrounded { output, .. } => Some(output.as_str()),
        _ => None,
    });
    assert_eq!(recorded, Some(result.as_str()), "{events:?}");
    // 而且 PostToolUse 保持沉默：调用尚未完成。
    assert_eq!(hooks.posts(), Vec::<(String, bool)>::new());
}

#[test]
fn a_pre_tool_use_block_refuses_the_call_through_the_rejection_path() {
    let hooks = FakeHooks {
        pre: PreToolVerdict {
            blocked: Some(zeroth_model::hooks::HookBlock {
                reason: "no destructive deletes".into(),
                hook: Some("./guard.sh".into()),
            }),
            ..PreToolVerdict::default()
        },
        ..FakeHooks::default()
    };
    let (events, result) = round_with_hooks(&hooks);
    // 单元格仍会落地——先是 Start，然后是双文本拒绝，绝不会是
    // ToolEnd——所以历史、会话记录和 /resume 都能看到它。
    assert!(
        events
            .iter()
            .any(|e| matches!(e, StreamEvent::ToolStart { .. })),
        "the refused call still shows: {events:?}"
    );
    let Some(StreamEvent::ToolRejected { display, .. }) = events
        .iter()
        .find(|e| matches!(e, StreamEvent::ToolRejected { .. }))
    else {
        panic!("a hook block resolves as a rejection: {events:?}");
    };
    assert!(display.contains("no destructive deletes"), "{display}");
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, StreamEvent::ToolEnd { .. })),
        "a blocked call never runs: {events:?}"
    );
    assert_eq!(
        result,
        "Blocked by PreToolUse hook: no destructive deletes\n\
             Hook: ./guard.sh\n\
             Do not retry the same call; address the reason or ask the user.",
        "the model is told why, by which hook, and what to do"
    );
}

#[test]
fn a_pre_tool_use_refusal_names_its_event_hook_and_file_on_the_cell() {
    // 用户对红色单元格提出的要求：是哪个事件的 hook 拒绝了、
    // 哪个 hook，以及它配置在哪里——配置文件名从用户的 home 目录
    // 起显示，就像启动审查中那样；而模型读到的是它可以
    // 打开的绝对路径。
    let hooks = FakeHooks {
        pre: PreToolVerdict {
            blocked: Some(zeroth_model::hooks::HookBlock {
                reason: "Use pnpm instead of npm.".into(),
                hook: Some(zeroth_model::hooks::HookOrigin {
                    command: "~/.zeroth/hooks/pnpm-only.sh".into(),
                    file: Some("/home/u/.zeroth/hooks.json".into()),
                }),
            }),
            ..PreToolVerdict::default()
        },
        home: Some("/home/u".into()),
        ..FakeHooks::default()
    };
    let (events, result) = round_with_hooks(&hooks);
    let display = events
        .iter()
        .find_map(|e| match e {
            StreamEvent::ToolRejected { display, .. } => Some(display.as_str()),
            _ => None,
        })
        .expect("a hook block resolves as a rejection");
    assert_eq!(
        display,
        "Blocked by PreToolUse hook: Use pnpm instead of npm.\n\
             Hook: ~/.zeroth/hooks/pnpm-only.sh\n\
             Config: ~/.zeroth/hooks.json"
    );
    assert!(
        result.contains("\nConfig: /home/u/.zeroth/hooks.json\n"),
        "the model reads the absolute path: {result}"
    );
    assert!(
        !display.contains("Do not retry"),
        "the instruction is the model's alone: {display}"
    );
}

#[test]
fn a_pre_approving_hook_names_its_event_on_the_cells_row() {
    // `permissionDecision: "allow"` 会在不经过权限门的情况下运行调用；
    // 暗色行说明某个 hook 放行了它——以及是哪个事件的 hook，
    // 而 `PermissionRequest` hook 的 allow 会改为在行上标明那个事件。
    let quiet = FakeHooks {
        pre: PreToolVerdict {
            pre_approved: true,
            ..PreToolVerdict::default()
        },
        ..FakeHooks::default()
    };
    let (events, _) = round_with_hooks(&quiet);
    let notes: Vec<&str> = events
        .iter()
        .filter_map(|e| match e {
            StreamEvent::ToolNote { note, .. } => Some(note.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(notes, ["Allowed by PreToolUse hook"]);

    let spoke = FakeHooks {
        pre: PreToolVerdict {
            pre_approved: true,
            note: Some("Context added by PreToolUse hook".into()),
            ..PreToolVerdict::default()
        },
        ..FakeHooks::default()
    };
    let (events, _) = round_with_hooks(&spoke);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, StreamEvent::ToolNote { note: n, .. }
                if n == "Allowed by PreToolUse hook · Context added by PreToolUse hook")),
        "{events:?}"
    );
}

#[test]
fn a_blocking_hook_that_also_spoke_is_heard_on_both_counts() {
    // hook 可以拒绝一次调用，同时添加上下文或提示——例如兄弟
    // 处理器的警告、它的 systemMessage。以前这种拒绝会把
    // 两者都丢掉：现在模型会在拒绝之后读到上下文，而
    // 红色单元格会在其暗色行上携带提示。
    let hooks = FakeHooks {
        pre: PreToolVerdict {
            blocked: Some(zeroth_model::hooks::HookBlock {
                reason: "no destructive deletes".into(),
                hook: Some("./guard.sh".into()),
            }),
            context: Some("PreToolUse hook additional context: use trash-cli".into()),
            note: Some("Context added by hook · hook ./lint.sh failed (exit 1)".into()),
            ..PreToolVerdict::default()
        },
        ..FakeHooks::default()
    };
    let (events, result) = round_with_hooks(&hooks);
    assert!(
        result.starts_with("Blocked by PreToolUse hook: no destructive deletes\n"),
        "{result}"
    );
    assert!(
        result.ends_with("\n\nPreToolUse hook additional context: use trash-cli"),
        "the context follows the refusal: {result}"
    );
    let kinds: Vec<&str> = events
        .iter()
        .filter_map(|e| match e {
            StreamEvent::ToolStart { .. } => Some("start"),
            StreamEvent::ToolNote { note: n, .. } if n.contains("./lint.sh") => Some("note"),
            StreamEvent::ToolRejected { .. } => Some("rejected"),
            _ => None,
        })
        .collect();
    assert_eq!(
        kinds,
        ["start", "note", "rejected"],
        "the note lands on the cell before it resolves: {events:?}"
    );
}

#[test]
fn an_updated_input_is_what_actually_runs() {
    let hooks = FakeHooks {
        pre: PreToolVerdict {
            updated_input: Some(r#"{"command":"ls -la"}"#.to_string()),
            ..PreToolVerdict::default()
        },
        ..FakeHooks::default()
    };
    let (_events, result) = round_with_hooks(&hooks);
    assert!(
        result.contains("ls -la"),
        "the executor saw the rewritten arguments: {result}"
    );
}

#[test]
fn a_pre_tool_use_context_reaches_the_model_but_not_the_cell() {
    let hooks = FakeHooks {
        pre: PreToolVerdict {
            context: Some("reviewed by policy".to_string()),
            note: Some("Context added by hook".to_string()),
            ..PreToolVerdict::default()
        },
        ..FakeHooks::default()
    };
    let (events, result) = round_with_hooks(&hooks);
    assert!(
        result.contains("reviewed by policy"),
        "the model reads it: {result}"
    );
    // 单元格保留工具自己的输出；提示是可见的痕迹。
    let Some(StreamEvent::ToolAnswered { display, .. }) = events
        .iter()
        .find(|e| matches!(e, StreamEvent::ToolAnswered { .. }))
    else {
        panic!("the two-text split carries the context: {events:?}");
    };
    assert!(
        !display.contains("reviewed by policy"),
        "the cell stays the tool's own output: {display}"
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, StreamEvent::ToolNote { note: n, .. } if n.contains("hook"))),
        "the user sees a provenance row: {events:?}"
    );
}

#[test]
fn a_post_tool_use_note_appends_after_the_tool_ran() {
    let hooks = FakeHooks {
        post: PostToolVerdict {
            context: Some("the linter reformatted it".to_string()),
            note: Some("Context added by hook".to_string()),
        },
        ..FakeHooks::default()
    };
    let (_events, result) = round_with_hooks(&hooks);
    assert!(
        result.starts_with("ran "),
        "the tool's own output leads: {result}"
    );
    assert!(
        result.contains("the linter reformatted it"),
        "the hook's note follows: {result}"
    );
}

#[test]
fn a_hook_amended_call_keeps_its_truncation_marker() {
    // 将 hook 上下文合并到结果上，会把普通的 ToolEnd 换成
    // 双文本的 ToolAnswered/ToolRejected 组合。它们仍须携带
    // `truncated`，否则被截断的 `bash` 输出会悄悄丢失其
    // 展开单元格所追加的 `…`（这正是本例要锁定的回归）。
    for ok in [true, false] {
        let (tx, mut rx) = unbounded_channel();
        let cancel = CancelToken::new();
        let rounds = RefCell::new(0);
        let calls = vec![call("c1", "bash", r#"{"command":"yes"}"#)];
        // 成功的调用由 PostToolUse hook 修改；失败的
        // 调用则由 PreToolUse 上下文修改（PostToolUse 绝不会为
        // 失败触发）——两条路径都会通过双文本事件重定向结算结果，
        // 并且都必须保留该标志。
        let hooks = FakeHooks {
            post: PostToolVerdict {
                context: ok.then(|| "a note".to_string()),
                note: None,
            },
            pre: PreToolVerdict {
                context: (!ok).then(|| "a note".to_string()),
                ..PreToolVerdict::default()
            },
            ..FakeHooks::default()
        };
        run_agent(
            &tx,
            &cancel,
            MAX_TOOL_ITERATIONS,
            &mut vec![ChatMessage::user("run it")],
            |_msgs| {
                let mut n = rounds.borrow_mut();
                *n += 1;
                if *n == 1 {
                    RoundOutcome::ToolCalls {
                        assistant: assistant_with(&calls),
                        calls: calls.clone(),
                    }
                } else {
                    answered()
                }
            },
            |_c, _sink| ToolOutcome {
                ok,
                ..ToolOutcome::ok("a very long output".to_string()).with_truncated(true)
            },
            Vec::new,
            |_calls| Vec::new(),
            |_call, _force| Approval::Allow,
            &hooks,
            &no_sessions,
        );
        let events = drain(&mut rx);
        let truncated = events.iter().find_map(|e| match e {
            StreamEvent::ToolAnswered { truncated, .. }
            | StreamEvent::ToolRejected { truncated, .. } => Some(*truncated),
            _ => None,
        });
        assert_eq!(
            truncated,
            Some(true),
            "ok={ok}: the amended resolution lost the truncation flag: {events:?}"
        );
    }
}

#[test]
fn a_silent_sink_changes_nothing_at_all() {
    let (with_hooks, result_hooked) = round_with_hooks(&FakeHooks::default());
    let (without, result_plain) = round_with_hooks(&NoHooks);
    assert_eq!(with_hooks, without);
    assert_eq!(result_hooked, result_plain);
    // 而普通路径仍然是 ToolEnd，不是双文本拆分。
    assert!(
        without
            .iter()
            .any(|e| matches!(e, StreamEvent::ToolEnd { .. })),
        "{without:?}"
    );
}

#[test]
fn the_hook_sees_the_call_before_anything_has_run() {
    let hooks = FakeHooks::default();
    let _ = round_with_hooks(&hooks);
    assert_eq!(
        hooks.seen(),
        vec![("bash".to_string(), r#"{"command":"ls"}"#.to_string())]
    );
}

#[test]
fn a_tool_round_emits_start_end_then_a_final_done() {
    let (tx, mut rx) = unbounded_channel();
    let cancel = CancelToken::new();
    let rounds = RefCell::new(0);
    let calls = vec![call("c1", "bash", r#"{"command":"ls"}"#)];
    run_agent(
        &tx,
        &cancel,
        MAX_TOOL_ITERATIONS,
        &mut vec![ChatMessage::user("run ls")],
        |_msgs| {
            let mut n = rounds.borrow_mut();
            *n += 1;
            if *n == 1 {
                RoundOutcome::ToolCalls {
                    assistant: assistant_with(&calls),
                    calls: calls.clone(),
                }
            } else {
                answered()
            }
        },
        |c, _sink| ToolOutcome::ok(format!("ran {}", c.name)),
        Vec::new,
        |_calls| Vec::new(),
        |_call, _force| Approval::Allow,
        &NoHooks,
        &no_sessions,
    );
    let events = unclocked(drain(&mut rx));
    assert_eq!(
        events,
        vec![
            // 该轮的传输标识最先出现（docs/providers/prompt-caching.md），
            // 模型自己的参数也随之而来——一个永远未到达其 ToolStart
            // 的调用就是以此记录的（docs/input/interrupt.md）。
            StreamEvent::RoundCalls(vec![RoundCall {
                id: "c1".to_string(),
                name: "bash".to_string(),
                arguments: r#"{"command":"ls"}"#.to_string(),
            }]),
            // 整个批次会预先宣布（这里是一批一个），这样
            // UI 就能在执行前按顺序显示每个请求的调用，尚未运行的
            // 显示为 `⎿ Waiting…`。参见
            // `docs/tools/parallel-tools.md`。
            StreamEvent::ToolBatch(vec![ToolCallSummary {
                call_id: Some("c1".to_string()),
                name: "Bash".to_string(),
                args: "ls".to_string(),
            }]),
            StreamEvent::ToolStart {
                call_id: Some("c1".to_string()),
                name: "Bash".to_string(),
                args: "ls".to_string(),
                detail: None,
                arguments: Some(r#"{"command":"ls"}"#.to_string()),
            },
            StreamEvent::ToolEnd {
                call_id: Some("c1".to_string()),
                output: "ran bash".to_string(),
                ok: true,
                truncated: false,
                run: crate::stream::ToolRun::default(),
            },
            StreamEvent::StreamDone,
        ]
    );
    assert_eq!(
        *rounds.borrow(),
        2,
        "a second round produced the final answer"
    );
}

#[test]
fn a_split_outcome_resolves_answered_or_rejected_and_the_model_reads_the_context() {
    // ask 工具的结算方式（docs/tools/ask.md）：执行器交回一个
    // 显示文本和一个不同的、面向模型的上下文。成功的结果走
    // ToolAnswered（绿色），失败的结果走 ToolRejected（红色）——绝不会是
    // 普通的 ToolEnd——而存储的工具结果是 CONTEXT 文本。
    for (ok, expected) in [
        (
            true,
            StreamEvent::ToolAnswered {
                call_id: Some("c1".to_string()),
                display: "User answered Zeroth's questions:\n· Q → A".to_string(),
                result: r#"{"answers":{"Q":"A"}}"#.to_string(),
                truncated: false,
                run: crate::stream::ToolRun::default(),
            },
        ),
        (
            false,
            StreamEvent::ToolRejected {
                call_id: Some("c1".to_string()),
                display: "User answered Zeroth's questions:\n· Q → A".to_string(),
                result: r#"{"answers":{"Q":"A"}}"#.to_string(),
                truncated: false,
                // 它运行了并且失败了：这是工具自身的失败。
                run: crate::stream::ToolRun {
                    error_kind: Some(crate::stream::ToolErrorKind::ToolError),
                    ..crate::stream::ToolRun::default()
                },
            },
        ),
    ] {
        let (tx, mut rx) = unbounded_channel();
        let cancel = CancelToken::new();
        let rounds = RefCell::new(0);
        let calls = vec![call("c1", "askuserquestion", r#"{"questions":[]}"#)];
        let mut messages = vec![ChatMessage::user("ask me")];
        run_agent(
            &tx,
            &cancel,
            MAX_TOOL_ITERATIONS,
            &mut messages,
            |_msgs| {
                let mut n = rounds.borrow_mut();
                *n += 1;
                if *n == 1 {
                    RoundOutcome::ToolCalls {
                        assistant: assistant_with(&calls),
                        calls: calls.clone(),
                    }
                } else {
                    answered()
                }
            },
            |_c, _sink| {
                let outcome = ToolOutcome {
                    output: "User answered Zeroth's questions:\n· Q → A".to_string(),
                    ok,
                    truncated: false,
                    background: None,
                    session: None,
                    image: None,
                    tasks: None,
                    context: None,
                    exit_code: None,
                    error_kind: None,
                };
                outcome.with_context(r#"{"answers":{"Q":"A"}}"#)
            },
            Vec::new,
            |_calls| Vec::new(),
            |_call, _force| Approval::Allow,
            &NoHooks,
            &no_sessions,
        );
        let events = unclocked(drain(&mut rx));
        assert!(
            events.contains(&expected),
            "ok={ok}: expected {expected:?} in {events:?}"
        );
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, StreamEvent::ToolEnd { .. })),
            "a split outcome never resolves through ToolEnd: {events:?}"
        );
        // 存储的工具结果是面向模型的上下文文本，而不是
        // 单元格显示内容——后续轮次和记录下来的对话携带的
        // 是模型实际读到的内容。
        let result = messages
            .iter()
            .find(|m| m.tool_call_id.as_deref() == Some("c1"))
            .expect("the call was answered");
        assert_eq!(
            result.content,
            zeroth_providers::MessageContent::Text(r#"{"answers":{"Q":"A"}}"#.to_string())
        );
    }
}

#[test]
fn a_tool_that_streams_output_emits_toolscreen_between_start_and_end() {
    // 执行器的 `on_output` sink 会严格在调用的 ToolStart 和 ToolEnd
    // 之间以 ToolScreen 事件呈现，因此运行中的单元格会随着输出
    // 产生而持续显示它。参见 `docs/ui/tool-streaming.md`。
    let (tx, mut rx) = unbounded_channel();
    let cancel = CancelToken::new();
    let rounds = RefCell::new(0);
    let calls = vec![call("c1", "bash", r#"{"command":"printf 'a\nb\n'"}"#)];
    run_agent(
        &tx,
        &cancel,
        MAX_TOOL_ITERATIONS,
        &mut vec![ChatMessage::user("run it")],
        |_msgs| {
            let mut n = rounds.borrow_mut();
            *n += 1;
            if *n == 1 {
                RoundOutcome::ToolCalls {
                    assistant: assistant_with(&calls),
                    calls: calls.clone(),
                }
            } else {
                answered()
            }
        },
        |_c, sink| {
            sink(ToolProgress::Screen {
                settled: "a\n",
                live: "b",
            });
            sink(ToolProgress::Screen {
                settled: "b\n",
                live: "",
            });
            ToolOutcome::ok("Exit code: 0\na\nb")
        },
        Vec::new,
        |_calls| Vec::new(),
        |_call, _force| Approval::Allow,
        &NoHooks,
        &no_sessions,
    );
    let events = drain(&mut rx);
    let start = events
        .iter()
        .position(|e| matches!(e, StreamEvent::ToolStart { .. }))
        .expect("the tool started");
    let end = events
        .iter()
        .position(|e| matches!(e, StreamEvent::ToolEnd { .. }))
        .expect("the tool ended");
    let screens: Vec<(&str, &str)> = events
        .iter()
        .filter_map(|e| match e {
            StreamEvent::ToolScreen { settled, live, .. } => {
                Some((settled.as_str(), live.as_str()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        screens,
        vec![("a\n", "b"), ("b\n", "")],
        "the sink's updates stream as ToolScreen: {events:?}"
    );
    let all_between = events
        .iter()
        .enumerate()
        .filter(|(_, e)| matches!(e, StreamEvent::ToolScreen { .. }))
        .all(|(i, _)| start < i && i < end);
    assert!(all_between, "live output streams between start and end");
}

#[test]
fn a_terminal_backed_tool_streams_screen_and_title_events() {
    // 终端会话的实时输出及其细化后的头部会以 ToolScreen 和
    // ToolTitle 的形式到达 UI，位于调用的开始和结束之间
    // （docs/tools/interactive-shell.md）。
    let (tx, mut rx) = unbounded_channel();
    let cancel = CancelToken::new();
    let rounds = RefCell::new(0);
    let calls = vec![call("c1", "bash_session", r#"{"session_id":"b1"}"#)];
    run_agent(
        &tx,
        &cancel,
        MAX_TOOL_ITERATIONS,
        &mut vec![ChatMessage::user("wait on it")],
        |_msgs| {
            let mut n = rounds.borrow_mut();
            *n += 1;
            if *n == 1 {
                RoundOutcome::ToolCalls {
                    assistant: assistant_with(&calls),
                    calls: calls.clone(),
                }
            } else {
                answered()
            }
        },
        |_c, sink| {
            sink(ToolProgress::Title("sudo pacman -Syy"));
            sink(ToolProgress::Screen {
                settled: ":: Synchronizing\n",
                live: " extra  45%",
            });
            ToolOutcome::ok("Exit code: 0\n extra 100%")
        },
        Vec::new,
        |_calls| Vec::new(),
        |_call, _force| Approval::Allow,
        &NoHooks,
        &no_sessions,
    );
    let events = drain(&mut rx);
    let start = events
        .iter()
        .position(|e| matches!(e, StreamEvent::ToolStart { .. }))
        .expect("the tool started");
    let end = events
        .iter()
        .position(|e| matches!(e, StreamEvent::ToolEnd { .. }))
        .expect("the tool ended");
    let title = events
        .iter()
        .position(
            |e| matches!(e, StreamEvent::ToolTitle { title: t, .. } if t == "sudo pacman -Syy"),
        )
        .expect("the refined header streamed");
    let screen = events
        .iter()
        .position(|e| {
            matches!(e, StreamEvent::ToolScreen { settled, live, .. }
                    if settled == ":: Synchronizing\n" && live == " extra  45%")
        })
        .expect("the screen streamed");
    assert!(
        start < title && title < screen && screen < end,
        "{events:?}"
    );
}

#[test]
fn a_multi_call_round_announces_the_whole_batch_before_running_any() {
    // 一个并行批次：模型一次请求三个调用。循环会
    // 在第一个 ToolStart 之前宣布整个批次（全部三个，按顺序，使用显示
    // `(name, args)`），这样 UI 就能显示每个
    // 调用——尚未运行的显示为 `⎿ Waiting…`——然后按顺序运行它们。
    // 参见 `docs/tools/parallel-tools.md`。
    let (tx, mut rx) = unbounded_channel();
    let cancel = CancelToken::new();
    let rounds = RefCell::new(0);
    let calls = vec![
        call("c1", "bash", r#"{"command":"ping google.com"}"#),
        call("c2", "bash", r#"{"command":"ping facebook.com"}"#),
        call("c3", "bash", r#"{"command":"ping x.com"}"#),
    ];
    run_agent(
        &tx,
        &cancel,
        MAX_TOOL_ITERATIONS,
        &mut vec![ChatMessage::user("ping them")],
        |_msgs| {
            let mut n = rounds.borrow_mut();
            *n += 1;
            if *n == 1 {
                RoundOutcome::ToolCalls {
                    assistant: assistant_with(&calls),
                    calls: calls.clone(),
                }
            } else {
                answered()
            }
        },
        |c, _sink| ToolOutcome::ok(format!("ran {}", c.arguments)),
        Vec::new,
        |_calls| Vec::new(),
        |_call, _force| Approval::Allow,
        &NoHooks,
        &no_sessions,
    );
    let events = drain(&mut rx);
    // 紧接在该轮的标识之后（该标识另有专门测试），批次会被
    // 宣布，按请求顺序携带全部三个调用，作为它们的
    // 头部 `(name, args)`。
    let summary = |id: &str, cmd: &str| ToolCallSummary {
        call_id: Some(id.to_string()),
        name: "Bash".to_string(),
        args: cmd.to_string(),
    };
    assert!(
        matches!(events.first(), Some(StreamEvent::RoundCalls(round)) if round.len() == 3),
        "the round's identity leads: {events:?}"
    );
    assert_eq!(
        events.get(1),
        Some(&StreamEvent::ToolBatch(vec![
            summary("c1", "ping google.com"),
            summary("c2", "ping facebook.com"),
            summary("c3", "ping x.com"),
        ])),
        "the batch is announced next, with every call: {events:?}"
    );
    // 恰好一次批次宣布，然后是三个 Start/End 对。
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, StreamEvent::ToolBatch(_)))
            .count(),
        1,
        "one batch announce for the round"
    );
    let starts = events
        .iter()
        .filter(|e| matches!(e, StreamEvent::ToolStart { .. }))
        .count();
    let ends = events
        .iter()
        .filter(|e| matches!(e, StreamEvent::ToolEnd { .. }))
        .count();
    assert_eq!((starts, ends), (3, 3), "all three calls run: {events:?}");
    // 宣布先于每一个 ToolStart（在批次
    // 显示出来之前，什么都不会运行）。
    let batch_pos = events
        .iter()
        .position(|e| matches!(e, StreamEvent::ToolBatch(_)))
        .unwrap();
    let first_start = events
        .iter()
        .position(|e| matches!(e, StreamEvent::ToolStart { .. }))
        .unwrap();
    assert!(
        batch_pos < first_start,
        "the batch is announced before any call starts"
    );
}

#[test]
fn tool_results_are_appended_so_the_next_round_sees_them() {
    let (tx, mut rx) = unbounded_channel();
    let cancel = CancelToken::new();
    let rounds = RefCell::new(0);
    let seen_lens = RefCell::new(Vec::new());
    let calls = vec![call("c1", "read", r#"{"path":"a"}"#)];
    run_agent(
        &tx,
        &cancel,
        MAX_TOOL_ITERATIONS,
        &mut vec![ChatMessage::user("read a")],
        |msgs| {
            seen_lens.borrow_mut().push(msgs.len());
            let mut n = rounds.borrow_mut();
            *n += 1;
            if *n == 1 {
                RoundOutcome::ToolCalls {
                    assistant: assistant_with(&calls),
                    calls: calls.clone(),
                }
            } else {
                answered()
            }
        },
        |_c, _sink| ToolOutcome::ok("file contents"),
        Vec::new,
        |_calls| Vec::new(),
        |_call, _force| Approval::Allow,
        &NoHooks,
        &no_sessions,
    );
    drain(&mut rx);
    // 第 1 轮看到 [user]；第 2 轮看到 [user, assistant(tool_calls), tool]。
    assert_eq!(*seen_lens.borrow(), vec![1, 3]);
}

#[test]
fn a_failed_round_surfaces_an_error_and_stops() {
    let (tx, mut rx) = unbounded_channel();
    let cancel = CancelToken::new();
    run_agent(
        &tx,
        &cancel,
        MAX_TOOL_ITERATIONS,
        &mut vec![ChatMessage::user("x")],
        |_msgs| RoundOutcome::Failed(LlmError::Http("boom".to_string())),
        |_c, _sink| panic!("no tools"),
        Vec::new,
        |_calls| Vec::new(),
        |_call, _force| Approval::Allow,
        &NoHooks,
        &no_sessions,
    );
    let events = drain(&mut rx);
    assert_eq!(events.len(), 1);
    assert!(matches!(&events[0], StreamEvent::Error(m) if m.contains("boom")));
}

#[test]
fn a_cancelled_round_streams_nothing() {
    let (tx, mut rx) = unbounded_channel();
    let cancel = CancelToken::new();
    run_agent(
        &tx,
        &cancel,
        MAX_TOOL_ITERATIONS,
        &mut vec![ChatMessage::user("x")],
        |_msgs| RoundOutcome::Cancelled,
        |_c, _sink| panic!("no tools"),
        Vec::new,
        |_calls| Vec::new(),
        |_call, _force| Approval::Allow,
        &NoHooks,
        &no_sessions,
    );
    assert!(drain(&mut rx).is_empty(), "a cancel is a silent stop");
}

#[test]
fn a_cancel_before_the_first_round_streams_nothing() {
    let (tx, mut rx) = unbounded_channel();
    let cancel = CancelToken::new();
    cancel.cancel();
    run_agent(
        &tx,
        &cancel,
        MAX_TOOL_ITERATIONS,
        &mut vec![ChatMessage::user("x")],
        |_msgs| panic!("round should not run once cancelled"),
        |_c, _sink| panic!("no tools"),
        Vec::new,
        |_calls| Vec::new(),
        |_call, _force| Approval::Allow,
        &NoHooks,
        &no_sessions,
    );
    assert!(drain(&mut rx).is_empty());
}

#[test]
fn a_cancel_between_tools_stops_before_running_the_rest() {
    let (tx, mut rx) = unbounded_channel();
    let cancel = CancelToken::new();
    let calls = vec![
        call("c1", "bash", r#"{"command":"a"}"#),
        call("c2", "bash", r#"{"command":"b"}"#),
    ];
    let ran = RefCell::new(0);
    run_agent(
        &tx,
        &cancel,
        MAX_TOOL_ITERATIONS,
        &mut vec![ChatMessage::user("x")],
        |_msgs| RoundOutcome::ToolCalls {
            assistant: assistant_with(&calls),
            calls: calls.clone(),
        },
        |c, _sink| {
            *ran.borrow_mut() += 1;
            // 在第一个工具运行后取消。
            cancel.cancel();
            ToolOutcome::ok(format!("ran {}", c.arguments))
        },
        Vec::new,
        |_calls| Vec::new(),
        |_call, _force| Approval::Allow,
        &NoHooks,
        &no_sessions,
    );
    assert_eq!(
        *ran.borrow(),
        1,
        "the second tool never ran after the cancel"
    );
    // 第一个工具的 start/end 已发出，随后是静默停止。
    let events = drain(&mut rx);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, StreamEvent::ToolStart { .. }))
    );
    assert!(!events.iter().any(|e| matches!(e, StreamEvent::StreamDone)));
}

#[test]
fn a_call_the_cancel_left_unexecuted_is_answered_as_interrupted() {
    // 取消后，已存储的列表仍然格式良好——每个调用
    // 都有回答——而从未运行的调用会按照
    // 会话记录显示的样子回答，即 `Interrupted by user`：子代理的聊天
    // 续接会从此列表恢复，因此它的模型读到的内容与它的
    // 会话视图一致（docs/input/interrupt.md）。
    let (tx, _rx) = unbounded_channel();
    let cancel = CancelToken::new();
    let calls = vec![
        call("c1", "bash", r#"{"command":"a"}"#),
        call("c2", "bash", r#"{"command":"b"}"#),
    ];
    let mut messages = vec![ChatMessage::user("x")];
    run_agent(
        &tx,
        &cancel,
        MAX_TOOL_ITERATIONS,
        &mut messages,
        |_msgs| RoundOutcome::ToolCalls {
            assistant: assistant_with(&calls),
            calls: calls.clone(),
        },
        |_c, _sink| {
            cancel.cancel();
            ToolOutcome::error(zeroth_model::tools::INTERRUPT_TOOL_OUTPUT)
        },
        Vec::new,
        |_calls| Vec::new(),
        |_call, _force| Approval::Allow,
        &NoHooks,
        &no_sessions,
    );
    let results: Vec<&ChatMessage> = messages.iter().filter(|m| m.role == "tool").collect();
    assert_eq!(
        results,
        vec![
            &ChatMessage::tool_result("c1", zeroth_model::tools::INTERRUPT_TOOL_OUTPUT),
            &ChatMessage::tool_result("c2", zeroth_model::tools::INTERRUPT_TOOL_OUTPUT),
        ]
    );
}

#[test]
fn the_call_cap_stops_a_runaway_loop() {
    let (tx, mut rx) = unbounded_channel();
    let cancel = CancelToken::new();
    let calls = vec![call("c", "bash", r#"{"command":"loop"}"#)];
    // 每一轮都请求另一个工具——上限必须打破这一循环。
    run_agent(
        &tx,
        &cancel,
        3,
        &mut vec![ChatMessage::user("x")],
        |_msgs| RoundOutcome::ToolCalls {
            assistant: assistant_with(&calls),
            calls: calls.clone(),
        },
        |_c, _sink| ToolOutcome::ok("again"),
        Vec::new,
        |_calls| Vec::new(),
        |_call, _force| Approval::Allow,
        &NoHooks,
        &no_sessions,
    );
    let events = drain(&mut rx);
    let errors: Vec<_> = events
        .iter()
        .filter(|e| matches!(e, StreamEvent::Error(_)))
        .collect();
    assert_eq!(errors.len(), 1);
    assert!(matches!(&errors[0], StreamEvent::Error(m) if m.contains("3 tool calls")));
    // 恰好运行了 3 轮工具调用。
    let ends = events
        .iter()
        .filter(|e| matches!(e, StreamEvent::ToolEnd { .. }))
        .count();
    assert_eq!(ends, 3);
}

#[test]
fn the_limit_error_explains_itself_and_points_at_the_setting() {
    // 用户看到的是它作为一条没有其他内容的红色通知，所以
    // 它必须承载完整信息：什么被停止了、为什么
    // 停止，以及如何更改（docs/state/settings.md）。
    let msg = limit_error(5);
    assert!(
        msg.contains("5 tool calls"),
        "names the ceiling it hit: {msg}"
    );
    assert!(
        msg.contains("Max tool calls"),
        "names the setting row by its label: {msg}"
    );
    assert!(msg.contains("/settings"), "names the command: {msg}");
    assert!(
        msg.contains('0'),
        "says how to lift the limit entirely: {msg}"
    );
}

#[test]
fn the_refusal_states_the_fact_and_nothing_else() {
    // 一行文字，同时出现在单元格和上下文中。建议属于
    // 回合的收尾错误，而该错误也会到达模型——一条 `Role::Error`
    // 通知会派生为 `[error] …` 用户条目（`crate::context`）——
    // 所以在这里重复它会把同一件事说两遍，每个被
    // 拒绝的兄弟调用各一次。一个被上限拦下、含三个调用的批次会为此
    // 在屏幕和上下文窗口上各花掉三段文字（docs/state/settings.md）。
    assert_eq!(
        TOOL_LIMIT_OUTPUT,
        "Not run: this turn had already spent its tool-call limit."
    );
    for noise in ["/settings", "Max tool calls", "user"] {
        assert!(
            !TOOL_LIMIT_OUTPUT.contains(noise),
            "the advice lives in the closing error, not here: {noise:?}"
        );
    }
    // ……而收尾错误正是它所在的地方。
    assert!(limit_error(5).contains("/settings"));
}

#[test]
fn the_cap_counts_tool_calls_not_rounds() {
    // 用户反馈：“Max tool calls 5”仍然运行了超过五次。
    // 一轮可以请求整个并行批次（docs/tools/parallel-tools.md），
    // 所以按轮计数会让一轮把整个预算花掉好几
    // 倍。上限必须约束调用本身。
    let (tx, mut rx) = unbounded_channel();
    let cancel = CancelToken::new();
    let calls = vec![
        call("a", "bash", r#"{"command":"one"}"#),
        call("b", "bash", r#"{"command":"two"}"#),
        call("c", "bash", r#"{"command":"three"}"#),
    ];
    let mut messages = vec![ChatMessage::user("x")];
    run_agent(
        &tx,
        &cancel,
        5,
        &mut messages,
        |_msgs| RoundOutcome::ToolCalls {
            assistant: assistant_with(&calls),
            calls: calls.clone(),
        },
        |_c, _sink| ToolOutcome::ok("again"),
        Vec::new,
        |_calls| Vec::new(),
        |_call, _force| Approval::Allow,
        &NoHooks,
        &no_sessions,
    );
    let events = drain(&mut rx);
    let ran = events
        .iter()
        .filter(|e| matches!(e, StreamEvent::ToolEnd { ok: true, .. }))
        .count();
    // 第 1 轮花掉 5 次中的 3 次；第 2 轮负担得起其 3 次中的 2 次，所以
    // 第三次被拒绝，回合结束。正好是预算，绝不超过。
    assert_eq!(ran, 5, "a cap of 5 runs exactly 5 tool calls");
    let refused = events
        .iter()
        .filter(|e| {
            matches!(e, StreamEvent::ToolEnd { ok: false, output, .. }
                    if output == TOOL_LIMIT_OUTPUT)
        })
        .count();
    assert_eq!(refused, 1, "the over-budget call shows why it didn't run");
    assert!(
        matches!(events.last(), Some(StreamEvent::Error(m)) if m.contains("5 tool calls")),
        "the turn ends on the limit error: {:?}",
        events.last()
    );
    // 每个请求的调用都有回答，所以存储的列表对
    // `/resume` 或代理续接仍然有效（严格的 provider 会拒绝
    // 带有缺失 `tool` 结果的 assistant `tool_calls` 消息）。
    let requested: usize = messages.iter().map(|m| m.tool_calls.len()).sum();
    let answered = messages.iter().filter(|m| m.role == "tool").count();
    assert_eq!(
        requested, answered,
        "every tool_call has a matching tool result"
    );
}

#[test]
fn a_zero_cap_means_no_limit() {
    // `/settings` 中 **Max tool calls** 开关的默认值（docs/state/settings.md）：
    // 0 会完全取消兜底限制，因此长时间的 agentic 任务永远不会在
    // 中途被切断。运行比我们提供的任何上限都多的轮次，然后结束。
    let (tx, mut rx) = unbounded_channel();
    let cancel = CancelToken::new();
    let rounds = RefCell::new(0);
    let calls = vec![call("c", "bash", r#"{"command":"step"}"#)];
    run_agent(
        &tx,
        &cancel,
        0,
        &mut vec![ChatMessage::user("x")],
        |_msgs| {
            let mut n = rounds.borrow_mut();
            *n += 1;
            if *n <= 25 {
                RoundOutcome::ToolCalls {
                    assistant: assistant_with(&calls),
                    calls: calls.clone(),
                }
            } else {
                answered()
            }
        },
        |_c, _sink| ToolOutcome::ok("done"),
        Vec::new,
        |_calls| Vec::new(),
        |_call, _force| Approval::Allow,
        &NoHooks,
        &no_sessions,
    );
    let events = drain(&mut rx);
    assert!(
        !events.iter().any(|e| matches!(e, StreamEvent::Error(_))),
        "an uncapped run never trips the backstop"
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, StreamEvent::ToolEnd { .. }))
            .count(),
        25,
        "every round it asked for ran"
    );
    assert!(events.iter().any(|e| matches!(e, StreamEvent::StreamDone)));
}

#[test]
fn a_final_answer_after_exactly_max_tool_calls_completes() {
    // 上限约束的是工具调用，而不是最终答案（docs/tools/tools.md）：
    // 预算花完后，模型仍会得到一次请求机会，那里
    // 的纯文本回复会结束回合——只有再请求一次工具
    // 才会触发错误。
    let (tx, mut rx) = unbounded_channel();
    let cancel = CancelToken::new();
    let rounds = RefCell::new(0);
    let calls = vec![call("c", "bash", r#"{"command":"step"}"#)];
    run_agent(
        &tx,
        &cancel,
        2,
        &mut vec![ChatMessage::user("x")],
        |_msgs| {
            let mut n = rounds.borrow_mut();
            *n += 1;
            if *n <= 2 {
                RoundOutcome::ToolCalls {
                    assistant: assistant_with(&calls),
                    calls: calls.clone(),
                }
            } else {
                answered()
            }
        },
        |_c, _sink| ToolOutcome::ok("done"),
        Vec::new,
        |_calls| Vec::new(),
        |_call, _force| Approval::Allow,
        &NoHooks,
        &no_sessions,
    );
    let events = drain(&mut rx);
    assert!(
        events.iter().any(|e| matches!(e, StreamEvent::StreamDone)),
        "a Complete round after max tool rounds still finishes: {events:?}"
    );
    assert!(
        !events.iter().any(|e| matches!(e, StreamEvent::Error(_))),
        "no cap error for a turn that answered: {events:?}"
    );
}

/// 消息的纯文本，用于顺序断言。
fn text_of(msg: &ChatMessage) -> String {
    match &msg.content {
        zeroth_providers::MessageContent::Text(t) => t.clone(),
        zeroth_providers::MessageContent::Parts(_) => panic!("no multimodal messages here"),
    }
}

#[test]
fn notices_posted_between_rounds_inject_as_user_messages() {
    // 一个在回合中途退出的后台 shell——被模型自己的
    // bash `kill`、管理器的 `x`，或自然死亡终止——必须在
    // 回合内到达模型：循环会在每轮开头取出待处理的提示，
    // 并在上一轮工具结果之后，把每条提示作为 user 角色消息
    // 追加进去（与 `context_messages` 重放进后续回合的
    // 形式相同），所以下一次请求就已经携带该结果。
    // 参见 docs/tools/background.md。
    let (tx, mut rx) = unbounded_channel();
    let cancel = CancelToken::new();
    let rounds = RefCell::new(0);
    let calls = vec![call("c1", "bash", r#"{"command":"kill 408085; sleep 1"}"#)];
    let seen_round2: RefCell<Vec<(String, String)>> = RefCell::new(Vec::new());
    let note = "[background] Background command \"Start the API server\" \
                    was terminated by a signal.";
    run_agent(
        &tx,
        &cancel,
        MAX_TOOL_ITERATIONS,
        &mut vec![ChatMessage::user("kill the server")],
        |msgs| {
            let mut n = rounds.borrow_mut();
            *n += 1;
            if *n == 1 {
                RoundOutcome::ToolCalls {
                    assistant: assistant_with(&calls),
                    calls: calls.clone(),
                }
            } else {
                *seen_round2.borrow_mut() =
                    msgs.iter().map(|m| (m.role.clone(), text_of(m))).collect();
                answered()
            }
        },
        |_c, _sink| ToolOutcome::ok("Exit code: 0"),
        || {
            // 退出发生在 kill 命令运行期间：到构建第 2 轮请求时，
            // 看板已经有了这条提示。
            if *rounds.borrow() == 1 {
                vec![PendingInput::Notice {
                    seq: 1,
                    text: note.to_string(),
                }]
            } else {
                Vec::new()
            }
        },
        |_calls| Vec::new(),
        |_call, _force| Approval::Allow,
        &NoHooks,
        &no_sessions,
    );
    drain(&mut rx);
    let seen = seen_round2.borrow();
    assert_eq!(
        seen.last(),
        Some(&("user".to_string(), note.to_string())),
        "the note is the round's last message — a user-role entry after \
             the tool results: {seen:?}"
    );
    assert_eq!(
        seen.iter()
            .map(|(role, _)| role.as_str())
            .collect::<Vec<_>>(),
        vec!["user", "assistant", "tool", "user"],
        "user → assistant(tool_calls) → tool result → the injected note"
    );
}

#[test]
fn a_taken_notice_is_announced_where_the_model_reads_it() {
    // 循环在 agent 取走后台通知的地方将其记录进对话，
    // 而不是在 TUI 最先到达的某个工具边界处：一条在模型
    // 生成调用期间落地的提示，只会在该调用的结果之后
    // 到达模型，而把它记录在调用之前，会让会话记录
    // （以及后续每个回合的上下文）声称模型忽略了它。
    // 因此，取走操作会在回复通道上按顺序宣布——
    // 位于该轮工具结果之后，在下一轮流式发送
    // 任何内容之前。
    let (tx, mut rx) = unbounded_channel();
    let cancel = CancelToken::new();
    let rounds = RefCell::new(0);
    let calls = vec![call("c1", "bashsend", r#"{"session_id":"b1","input":"y"}"#)];
    run_agent(
        &tx,
        &cancel,
        MAX_TOOL_ITERATIONS,
        &mut vec![ChatMessage::user("remove it")],
        |_msgs| {
            let mut n = rounds.borrow_mut();
            *n += 1;
            if *n == 1 {
                RoundOutcome::ToolCalls {
                    assistant: assistant_with(&calls),
                    calls: calls.clone(),
                }
            } else {
                answered()
            }
        },
        |_c, _sink| ToolOutcome::ok("Exit code: 0"),
        || {
            if *rounds.borrow() == 1 {
                vec![PendingInput::Notice {
                    seq: 7,
                    text: "[background] note".to_string(),
                }]
            } else {
                Vec::new()
            }
        },
        |_calls| Vec::new(),
        |_call, _force| Approval::Allow,
        &NoHooks,
        &no_sessions,
    );
    let events = drain(&mut rx);
    let delivered = events
        .iter()
        .position(|event| *event == StreamEvent::NoticeDelivered { seq: 7 })
        .expect("the take is announced with the note's seq");
    let resolved = events
        .iter()
        .position(|event| matches!(event, StreamEvent::ToolEnd { .. }))
        .expect("the call resolved");
    assert!(
        resolved < delivered,
        "announced after the round's tool result, where the model reads it: {events:?}"
    );
    assert_eq!(
        events.last(),
        Some(&StreamEvent::StreamDone),
        "and before the next round's own events"
    );
}

#[test]
fn a_notice_pending_at_turn_start_rides_the_first_round() {
    // 在一个回合派发后、其第一次请求前落地的完成通知，
    // 会在第一次到达循环顶部时被取走——模型不需要
    // 任何工具轮次就能听到它。
    let (tx, mut rx) = unbounded_channel();
    let cancel = CancelToken::new();
    let pending = RefCell::new(Some("[background] note".to_string()));
    let seen = RefCell::new(Vec::new());
    run_agent(
        &tx,
        &cancel,
        MAX_TOOL_ITERATIONS,
        &mut vec![ChatMessage::user("hi")],
        |msgs| {
            *seen.borrow_mut() = msgs.iter().map(|m| (m.role.clone(), text_of(m))).collect();
            answered()
        },
        |_c, _sink| panic!("no tools requested"),
        || {
            pending
                .borrow_mut()
                .take()
                .map(|text| PendingInput::Notice { seq: 1, text })
                .into_iter()
                .collect()
        },
        |_calls| Vec::new(),
        |_call, _force| Approval::Allow,
        &NoHooks,
        &no_sessions,
    );
    drain(&mut rx);
    assert_eq!(
        *seen.borrow(),
        vec![
            ("user".to_string(), "hi".to_string()),
            ("user".to_string(), "[background] note".to_string()),
        ]
    );
}

#[test]
fn a_steered_message_lands_in_the_next_rounds_context() {
    // 回合中队列的全部意义（docs/input/queue.md）：用户在回合运行期间
    // 提交的消息会在下一个轮次边界到达模型——就在该轮
    // 工具结果之后——而不是等到回合结束。它和
    // 其他任何消息一样是一条 user 角色消息，而且循环会被告知
    // 它已落地（`Steered`），这样内嵌的排队行就能变成
    // 真正的用户气泡。
    let (tx, mut rx) = unbounded_channel();
    let cancel = CancelToken::new();
    let rounds = RefCell::new(0);
    let calls = vec![call("c1", "bash", r#"{"command":"ls"}"#)];
    let seen_round2: RefCell<Vec<(String, String)>> = RefCell::new(Vec::new());
    run_agent(
        &tx,
        &cancel,
        MAX_TOOL_ITERATIONS,
        &mut vec![ChatMessage::user("list the repo")],
        |msgs| {
            let mut n = rounds.borrow_mut();
            *n += 1;
            if *n == 1 {
                RoundOutcome::ToolCalls {
                    assistant: assistant_with(&calls),
                    calls: calls.clone(),
                }
            } else {
                *seen_round2.borrow_mut() =
                    msgs.iter().map(|m| (m.role.clone(), text_of(m))).collect();
                answered()
            }
        },
        |_c, _sink| ToolOutcome::ok("Exit code: 0"),
        || {
            // 在 `ls` 运行期间输入：正等待在第 2 轮顶部。
            if *rounds.borrow() == 1 {
                vec![PendingInput::User("also check the tests".to_string())]
            } else {
                Vec::new()
            }
        },
        |_calls| Vec::new(),
        |_call, _force| Approval::Allow,
        &NoHooks,
        &no_sessions,
    );
    let seen = seen_round2.borrow();
    assert_eq!(
        seen.last(),
        Some(&("user".to_string(), "also check the tests".to_string())),
        "the steered message is the last thing round 2 sends"
    );
    assert!(
        seen.iter().any(|(role, _)| role == "tool"),
        "…and it sits after the round's tool result, not in front of it"
    );
    assert!(
        drain(&mut rx).contains(&StreamEvent::Steered {
            text: "also check the tests".to_string(),
        }),
        "the loop hears that the message was taken into the turn"
    );
}

#[test]
fn a_notice_leads_a_steered_message_in_the_same_round() {
    // 两个接缝汇入同一轮。后台完成是一个结果——
    // 它应跟随其后的工具结果——而用户自己的
    // 消息是最后说出的话，所以它排在最后。
    let (tx, mut rx) = unbounded_channel();
    let cancel = CancelToken::new();
    let taken = RefCell::new(false);
    let seen = RefCell::new(Vec::new());
    run_agent(
        &tx,
        &cancel,
        MAX_TOOL_ITERATIONS,
        &mut vec![ChatMessage::user("hi")],
        |msgs| {
            *seen.borrow_mut() = msgs.iter().map(|m| (m.role.clone(), text_of(m))).collect();
            answered()
        },
        |_c, _sink| panic!("no tools requested"),
        || {
            if std::mem::replace(&mut *taken.borrow_mut(), true) {
                return Vec::new();
            }
            vec![
                PendingInput::User("and deploy it".to_string()),
                PendingInput::Notice {
                    seq: 1,
                    text: "[background] note".to_string(),
                },
            ]
        },
        |_calls| Vec::new(),
        |_call, _force| Approval::Allow,
        &NoHooks,
        &no_sessions,
    );
    assert_eq!(
        *seen.borrow(),
        vec![
            ("user".to_string(), "hi".to_string()),
            ("user".to_string(), "[background] note".to_string()),
            ("user".to_string(), "and deploy it".to_string()),
        ],
        "notices first, the user's own message last — whatever order they arrived in"
    );
    let events = drain(&mut rx);
    assert!(
        events.contains(&StreamEvent::Steered {
            text: "and deploy it".to_string(),
        }),
        "only the user's message is announced"
    );
    assert!(
        !events.contains(&StreamEvent::Steered {
            text: "[background] note".to_string(),
        }),
        "a background notice is not a user bubble"
    );
}

#[test]
fn a_cancelled_turn_takes_no_notices() {
    // 取走操作位于取消检查之后：一个被放弃（按了 Esc）的回合的
    // 分离线程绝不能偷走本该属于边界自动后续
    // 回合的提示。
    let (tx, mut rx) = unbounded_channel();
    let cancel = CancelToken::new();
    cancel.cancel();
    run_agent(
        &tx,
        &cancel,
        MAX_TOOL_ITERATIONS,
        &mut vec![ChatMessage::user("x")],
        |_msgs| panic!("no round once cancelled"),
        |_c, _sink| panic!("no tools"),
        || panic!("no notice take once cancelled"),
        |_calls| Vec::new(),
        |_call, _force| Approval::Allow,
        &NoHooks,
        &no_sessions,
    );
    assert!(drain(&mut rx).is_empty());
}

#[test]
fn an_image_read_outcome_attaches_a_user_image_message_after_the_results() {
    // 一次图片 `read`（docs/tools/tools.md）：工具结果保持为简短的
    // 文本，而像素则随一条后续的 USER 消息一起传递——这是
    // 每个兼容 OpenAI 的 provider 都接受的唯一
    // 多模态形态（tool 角色消息会拒绝图片部分）。如果该轮中
    // 还有同级调用，结果会保持连续（严格的 provider 要求每个
    // tool_call 紧接在 assistant 消息之后得到回答），而
    // 附件则跟在它们之后。
    use zeroth_providers::wire::{ContentPart, MessageContent};
    let (tx, mut rx) = unbounded_channel();
    let cancel = CancelToken::new();
    let rounds = RefCell::new(0);
    let calls = vec![
        call("c1", "read", r#"{"path":"shot.png"}"#),
        call("c2", "bash", r#"{"command":"ls"}"#),
    ];
    let seen_round2: RefCell<Vec<ChatMessage>> = RefCell::new(Vec::new());
    run_agent(
        &tx,
        &cancel,
        MAX_TOOL_ITERATIONS,
        &mut vec![ChatMessage::user("look at shot.png")],
        |msgs| {
            let mut n = rounds.borrow_mut();
            *n += 1;
            if *n == 1 {
                RoundOutcome::ToolCalls {
                    assistant: assistant_with(&calls),
                    calls: calls.clone(),
                }
            } else {
                *seen_round2.borrow_mut() = msgs.to_vec();
                answered()
            }
        },
        |c, _sink| {
            if c.name == "read" {
                ToolOutcome::ok(
                    "Read image shot.png (PNG, 3x2, 90 B)\n\
                         The image is attached as the next user message.",
                )
                .with_image("data:image/png;base64,AAAA")
            } else {
                ToolOutcome::ok("Exit code: 0\nfiles")
            }
        },
        Vec::new,
        |_calls| Vec::new(),
        |_call, _force| Approval::Allow,
        &NoHooks,
        &no_sessions,
    );
    drain(&mut rx);
    let seen = seen_round2.borrow();
    let roles: Vec<&str> = seen.iter().map(|m| m.role.as_str()).collect();
    assert_eq!(
        roles,
        vec!["user", "assistant", "tool", "tool", "user"],
        "the results stay contiguous; the attachment follows them"
    );
    let attachment = seen.last().unwrap();
    let MessageContent::Parts(parts) = &attachment.content else {
        panic!("the attachment is a multimodal parts message: {attachment:?}");
    };
    assert_eq!(parts.len(), 2, "one text note + one image: {parts:?}");
    let ContentPart::Text { text, .. } = &parts[0] else {
        panic!("a text note leads: {parts:?}");
    };
    assert!(text.starts_with("[image] "), "got {text}");
    assert!(text.contains("shot.png"), "the note names the path: {text}");
    let ContentPart::ImageUrl { image_url } = &parts[1] else {
        panic!("the pixels follow the note: {parts:?}");
    };
    assert_eq!(image_url.url.to_data_url(), "data:image/png;base64,AAAA");
    // 工具结果本身仍保持单元格所显示的纯文本。
    assert_eq!(seen[2].role, "tool");
    assert!(
        matches!(&seen[2].content, MessageContent::Text(t) if t.starts_with("Read image ")),
        "the result content is the text facts: {:?}",
        seen[2]
    );
}

#[test]
fn an_imageless_round_attaches_nothing() {
    // 零图片路径与引入该功能之前逐字节一致。
    let (tx, mut rx) = unbounded_channel();
    let cancel = CancelToken::new();
    let rounds = RefCell::new(0);
    let calls = vec![call("c1", "read", r#"{"path":"a.txt"}"#)];
    let seen_round2: RefCell<Vec<ChatMessage>> = RefCell::new(Vec::new());
    run_agent(
        &tx,
        &cancel,
        MAX_TOOL_ITERATIONS,
        &mut vec![ChatMessage::user("read a.txt")],
        |msgs| {
            let mut n = rounds.borrow_mut();
            *n += 1;
            if *n == 1 {
                RoundOutcome::ToolCalls {
                    assistant: assistant_with(&calls),
                    calls: calls.clone(),
                }
            } else {
                *seen_round2.borrow_mut() = msgs.to_vec();
                answered()
            }
        },
        |_c, _sink| ToolOutcome::ok("1 alpha"),
        Vec::new,
        |_calls| Vec::new(),
        |_call, _force| Approval::Allow,
        &NoHooks,
        &no_sessions,
    );
    drain(&mut rx);
    let roles: Vec<String> = seen_round2
        .borrow()
        .iter()
        .map(|m| m.role.clone())
        .collect();
    assert_eq!(roles, vec!["user", "assistant", "tool"]);
}

#[test]
fn a_backgrounded_outcome_emits_tool_backgrounded_and_still_feeds_the_result() {
    // `run_in_background`（或 Ctrl+B 交接）：执行器返回一个
    // 后台结果——循环通过 ToolBackgrounded 结算单元格
    // （绝不是 ToolEnd），同时启动文本仍会成为下一轮
    // 读到的工具结果消息（docs/tools/background.md）。
    let (tx, mut rx) = unbounded_channel();
    let cancel = CancelToken::new();
    let rounds = RefCell::new(0);
    let seen_lens = RefCell::new(Vec::new());
    let calls = vec![call(
        "c1",
        "bash",
        r#"{"command":"ping x.com","run_in_background":true}"#,
    )];
    run_agent(
        &tx,
        &cancel,
        MAX_TOOL_ITERATIONS,
        &mut vec![ChatMessage::user("ping in background")],
        |msgs| {
            seen_lens.borrow_mut().push(msgs.len());
            let mut n = rounds.borrow_mut();
            *n += 1;
            if *n == 1 {
                RoundOutcome::ToolCalls {
                    assistant: assistant_with(&calls),
                    calls: calls.clone(),
                }
            } else {
                answered()
            }
        },
        |_c, _sink| ToolOutcome::backgrounded("bash_1", "Command running with ID: bash_1"),
        Vec::new,
        |_calls| Vec::new(),
        |_call, _force| Approval::Allow,
        &NoHooks,
        &no_sessions,
    );
    let events = drain(&mut rx);
    assert!(
        events.iter().any(|e| matches!(
            e,
            StreamEvent::ToolBackgrounded { id, output, .. }
                if id == "bash_1" && output.contains("bash_1")
        )),
        "the call resolves as backgrounded: {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, StreamEvent::ToolEnd { .. })),
        "no ToolEnd for a backgrounded call: {events:?}"
    );
    assert!(events.iter().any(|e| matches!(e, StreamEvent::StreamDone)));
    // 第 2 轮看到 [user, assistant(tool_calls), tool result]——循环继续运行。
    assert_eq!(*seen_lens.borrow(), vec![1, 3]);
}

#[test]
fn a_rejected_call_never_runs_but_still_resolves_red_for_the_user() {
    // 权限门（docs/state/permissions.md）：执行器从未被
    // 到达，单元格仍会提交（Start + 一个携带简短显示文本的
    // 红色 End），而模型读到的是更长的指令。
    let (tx, mut rx) = unbounded_channel();
    let cancel = CancelToken::new();
    let rounds = RefCell::new(0);
    let calls = vec![call("c1", "write", r#"{"path":"hello.py","content":"x"}"#)];
    let mut messages = vec![ChatMessage::user("write hello.py")];
    run_agent(
        &tx,
        &cancel,
        MAX_TOOL_ITERATIONS,
        &mut messages,
        |_msgs| {
            let mut n = rounds.borrow_mut();
            *n += 1;
            if *n == 1 {
                RoundOutcome::ToolCalls {
                    assistant: assistant_with(&calls),
                    calls: calls.clone(),
                }
            } else {
                answered()
            }
        },
        |_c, _sink| panic!("a rejected call must never execute"),
        Vec::new,
        |_calls| Vec::new(),
        |_call, _force| Approval::Reject {
            display: "User rejected write to hello.py".to_string(),
            result: "The user doesn't want to proceed…".to_string(),
            kind: crate::stream::ToolErrorKind::Rejected,
        },
        &NoHooks,
        &no_sessions,
    );
    let events = drain(&mut rx);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, StreamEvent::ToolStart { .. })),
        "the cell is still announced: {events:?}"
    );
    // 是 ToolRejected，不是 ToolEnd：它同时携带单元格文本和
    // 面向模型的结果，所以记录下来的调用保留模型读到的内容，
    // 后续回合会重放它（docs/state/permissions.md）。
    assert!(
        events.iter().any(|e| matches!(
            e,
            StreamEvent::ToolRejected { display, result, .. }
                if display == "User rejected write to hello.py"
                    && result == "The user doesn't want to proceed…"
        )),
        "…and resolves as a rejection carrying both texts: {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, StreamEvent::ToolEnd { .. })),
        "a refused call never ends like an executed one: {events:?}"
    );
    // 模型的工具结果是更长的指令，而不是单元格文本。
    let result = messages
        .iter()
        .find(|m| m.role == "tool")
        .expect("the call was answered");
    assert!(
        matches!(&result.content, zeroth_providers::MessageContent::Text(t)
                if t.starts_with("The user doesn't want to proceed")),
        "got {result:?}"
    );
    assert!(events.iter().any(|e| matches!(e, StreamEvent::StreamDone)));
}

#[test]
fn a_session_calls_header_names_its_command_before_it_is_approved() {
    // 权限提示会说明按键将发往哪个程序；它下方的
    // 单元格——在提示打开前宣布，并在用户拒绝时以红色提交，
    // 而拒绝绝不会到达执行器——也会从同一查找中
    // 说明该程序（docs/tools/bash-tools.md）。
    let (tx, mut rx) = unbounded_channel();
    let cancel = CancelToken::new();
    let rounds = RefCell::new(0);
    let calls = vec![call(
        "c1",
        zeroth_tools::BASH_SEND_TOOL,
        r#"{"session_id":"b5xg4o2w0","input":"password123<Enter>"}"#,
    )];
    let mut messages = vec![ChatMessage::user("try password123")];
    run_agent(
        &tx,
        &cancel,
        MAX_TOOL_ITERATIONS,
        &mut messages,
        |_msgs| {
            let mut n = rounds.borrow_mut();
            *n += 1;
            if *n == 1 {
                RoundOutcome::ToolCalls {
                    assistant: assistant_with(&calls),
                    calls: calls.clone(),
                }
            } else {
                answered()
            }
        },
        |_c, _sink| panic!("a rejected call must never execute"),
        Vec::new,
        |_calls| Vec::new(),
        |_call, _force| Approval::Reject {
            display: "User rejected input".to_string(),
            result: "The user doesn't want to proceed…".to_string(),
            kind: crate::stream::ToolErrorKind::Rejected,
        },
        &NoHooks,
        &|id: &str| (id == "b5xg4o2w0").then(|| "sudo pacman -Syy".to_string()),
    );
    let events = drain(&mut rx);
    let header = "sudo pacman -Syy ← password123⏎";
    assert!(
        events.iter().any(|e| matches!(
            e,
            StreamEvent::ToolBatch(items) if items.len() == 1 && items[0].args == header
        )),
        "announced by its command: {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, StreamEvent::ToolStart { args, .. } if args == header)),
        "…and started so, refused or not: {events:?}"
    );
}

#[test]
fn a_noted_approval_emits_the_note_after_start_and_still_runs_the_call() {
    // 自动模式分类器的允许（docs/state/permissions.md）：调用会
    // 与普通 Allow 完全一样地运行，只是在其 ToolStart 和执行
    // 之间多出一个 ToolNote 事件，好让已结算的单元格
    // 能追加来源行。
    let (tx, mut rx) = unbounded_channel();
    let cancel = CancelToken::new();
    let rounds = RefCell::new(0);
    let calls = vec![call("c1", "bash", r#"{"command":"ls -la"}"#)];
    run_agent(
        &tx,
        &cancel,
        MAX_TOOL_ITERATIONS,
        &mut vec![ChatMessage::user("list files")],
        |_msgs| {
            let mut n = rounds.borrow_mut();
            *n += 1;
            if *n == 1 {
                RoundOutcome::ToolCalls {
                    assistant: assistant_with(&calls),
                    calls: calls.clone(),
                }
            } else {
                answered()
            }
        },
        |_c, _sink| ToolOutcome::ok("Exit code: 0\ntotal 40"),
        Vec::new,
        |_calls| Vec::new(),
        |_call, _force| Approval::AllowNoted {
            note: "Allowed by auto mode classifier".to_string(),
        },
        &NoHooks,
        &no_sessions,
    );
    let events = drain(&mut rx);
    let start = events
        .iter()
        .position(|e| matches!(e, StreamEvent::ToolStart { .. }))
        .expect("the call starts");
    let note = events
            .iter()
            .position(
                |e| matches!(e, StreamEvent::ToolNote { note: n, .. } if n == "Allowed by auto mode classifier"),
            )
            .expect("the note is emitted");
    let end = events
        .iter()
        .position(|e| matches!(e, StreamEvent::ToolEnd { ok: true, .. }))
        .expect("the call still runs to its end");
    assert!(start < note && note < end, "start → note → end: {events:?}");
    assert!(events.iter().any(|e| matches!(e, StreamEvent::StreamDone)));
}

#[test]
fn approval_is_asked_before_the_tool_starts() {
    // 顺序很重要：提示出现时不能有任何东西在运行，所以
    // 权限门会在 ToolStart 事件之前被询问。
    let (tx, mut rx) = unbounded_channel();
    let cancel = CancelToken::new();
    let rounds = RefCell::new(0);
    let log: RefCell<Vec<&'static str>> = RefCell::new(Vec::new());
    let calls = vec![call("c1", "bash", r#"{"command":"ls"}"#)];
    run_agent(
        &tx,
        &cancel,
        MAX_TOOL_ITERATIONS,
        &mut vec![ChatMessage::user("ls")],
        |_msgs| {
            let mut n = rounds.borrow_mut();
            *n += 1;
            if *n == 1 {
                RoundOutcome::ToolCalls {
                    assistant: assistant_with(&calls),
                    calls: calls.clone(),
                }
            } else {
                answered()
            }
        },
        |_c, _sink| {
            log.borrow_mut().push("execute");
            ToolOutcome::ok("files")
        },
        Vec::new,
        |_calls| Vec::new(),
        |_call, _force| {
            log.borrow_mut().push("approve");
            Approval::Allow
        },
        &NoHooks,
        &no_sessions,
    );
    drain(&mut rx);
    assert_eq!(*log.borrow(), vec!["approve", "execute"]);
}

#[test]
fn a_task_call_resolves_through_one_taskcall_event_and_no_cells() {
    // 任务工具在任何地方都不渲染工具单元格（docs/tools/task-tools.md）：
    // 没有批次宣布，没有 Start/End 对——只有一个 TaskCall 事件
    // 携带显示头部、结果文本和调用后的
    // 快照。结果仍会作为工具消息反馈回去。
    let (tx, mut rx) = unbounded_channel();
    let cancel = CancelToken::new();
    let rounds = RefCell::new(0);
    let calls = vec![call(
        "c1",
        "taskcreate",
        r#"{"subject":"Set up project structure","description":"d"}"#,
    )];
    let mut messages = vec![ChatMessage::user("plan it")];
    run_agent(
        &tx,
        &cancel,
        MAX_TOOL_ITERATIONS,
        &mut messages,
        |_msgs| {
            let mut n = rounds.borrow_mut();
            *n += 1;
            if *n == 1 {
                RoundOutcome::ToolCalls {
                    assistant: assistant_with(&calls),
                    calls: calls.clone(),
                }
            } else {
                answered()
            }
        },
        |c, _sink| {
            let mut store = zeroth_state::tasks::TaskStore::new();
            let text = store.run_tool(&c.name, &c.arguments).unwrap();
            ToolOutcome::ok(text).with_tasks(store)
        },
        Vec::new,
        |_calls| Vec::new(),
        |_call, _force| panic!("task calls never consult the permission gate"),
        &NoHooks,
        &no_sessions,
    );
    let events = drain(&mut rx);
    assert!(
        !events.iter().any(|e| matches!(
            e,
            StreamEvent::ToolBatch(_) | StreamEvent::ToolStart { .. } | StreamEvent::ToolEnd { .. }
        )),
        "no cell events for a task call: {events:?}"
    );
    let task_call = events
        .iter()
        .find(|e| matches!(e, StreamEvent::TaskCall { .. }))
        .expect("one TaskCall event");
    let StreamEvent::TaskCall {
        arguments,
        name,
        args,
        output,
        ok,
        tasks,
    } = task_call
    else {
        unreachable!()
    };
    assert_eq!(name, "TaskCreate");
    assert_eq!(args, "Set up project structure");
    assert_eq!(
        arguments, r#"{"subject":"Set up project structure","description":"d"}"#,
        "the raw arguments ride along so the context can replay the call"
    );
    assert_eq!(
        output,
        "Task #1 created successfully: Set up project structure"
    );
    assert!(ok);
    assert_eq!(tasks.tasks().len(), 1, "the post-call snapshot rides along");
    // 模型仍会像读取任何工具一样读取该结果。
    let result = messages
        .iter()
        .find(|m| m.tool_call_id.as_deref() == Some("c1"))
        .expect("the call was answered");
    assert_eq!(
        result.content,
        zeroth_providers::MessageContent::Text(
            "Task #1 created successfully: Set up project structure".to_string()
        )
    );
    assert!(events.iter().any(|e| matches!(e, StreamEvent::StreamDone)));
}

#[test]
fn a_tool_round_announces_every_call_id_first_in_the_models_order() {
    // 在批次宣布、单元格或任何结果之前：该轮的各种
    // 调用——可见的、任务的、被拒绝的普通调用——都会
    // 在 provider 给它们的 id 下，按模型的顺序出现
    // （docs/providers/prompt-caching.md）。
    let (tx, mut rx) = unbounded_channel();
    let cancel = CancelToken::new();
    let calls = vec![
        call("call_bash", "bash", r#"{"command":"ls"}"#),
        call(
            "call_task",
            "taskupdate",
            r#"{"taskId":"1","status":"completed"}"#,
        ),
        call("call_read", "read", r#"{"path":"a.rs"}"#),
    ];
    let rounds = RefCell::new(0);
    run_agent(
        &tx,
        &cancel,
        MAX_TOOL_ITERATIONS,
        &mut vec![ChatMessage::user("go")],
        |_msgs| {
            let mut n = rounds.borrow_mut();
            *n += 1;
            if *n == 1 {
                RoundOutcome::ToolCalls {
                    assistant: assistant_with(&calls),
                    calls: calls.clone(),
                }
            } else {
                answered()
            }
        },
        |c, _sink| {
            if zeroth_state::tasks::is_task_tool(&c.name) {
                ToolOutcome::ok("Updated task #1 status")
                    .with_tasks(zeroth_state::tasks::TaskStore::new())
            } else {
                ToolOutcome::ok("fine")
            }
        },
        Vec::new,
        |_calls| Vec::new(),
        |_call, _force| Approval::Allow,
        &NoHooks,
        &no_sessions,
    );
    let events = drain(&mut rx);
    let StreamEvent::RoundCalls(round) = &events[0] else {
        panic!("the round is announced first: {events:?}");
    };
    let ids: Vec<&str> = round.iter().map(|call| call.id.as_str()).collect();
    assert_eq!(ids, ["call_bash", "call_task", "call_read"]);
    let names: Vec<&str> = round.iter().map(|call| call.name.as_str()).collect();
    assert_eq!(names, ["bash", "taskupdate", "read"]);
    assert!(
        matches!(events[1], StreamEvent::ToolBatch(_)),
        "the batch announcement follows: {events:?}"
    );
}

#[test]
fn a_mixed_round_announces_only_the_visible_calls() {
    // [taskupdate, bash] 在同一轮中：批次宣布只携带
    // bash 调用（绝不能为不可见调用创建 Waiting
    // 单元格），而 TaskCall 会在 bash 开始前结算——
    // 遵循模型自己的顺序。
    let (tx, mut rx) = unbounded_channel();
    let cancel = CancelToken::new();
    let rounds = RefCell::new(0);
    let calls = vec![
        call("c1", "taskupdate", r#"{"taskId":"1","status":"completed"}"#),
        call("c2", "bash", r#"{"command":"ls"}"#),
    ];
    run_agent(
        &tx,
        &cancel,
        MAX_TOOL_ITERATIONS,
        &mut vec![ChatMessage::user("go")],
        |_msgs| {
            let mut n = rounds.borrow_mut();
            *n += 1;
            if *n == 1 {
                RoundOutcome::ToolCalls {
                    assistant: assistant_with(&calls),
                    calls: calls.clone(),
                }
            } else {
                answered()
            }
        },
        |c, _sink| {
            if zeroth_state::tasks::is_task_tool(&c.name) {
                ToolOutcome::error("Task #1 not found")
                    .with_tasks(zeroth_state::tasks::TaskStore::new())
            } else {
                ToolOutcome::ok("Exit code: 0")
            }
        },
        Vec::new,
        |_calls| Vec::new(),
        |_call, _force| Approval::Allow,
        &NoHooks,
        &no_sessions,
    );
    let events = drain(&mut rx);
    let batch = events
        .iter()
        .find_map(|e| match e {
            StreamEvent::ToolBatch(items) => Some(items.clone()),
            _ => None,
        })
        .expect("the visible call is announced");
    assert_eq!(batch.len(), 1, "only bash is announced: {batch:?}");
    assert_eq!(batch[0].name, "Bash");
    let task_pos = events
        .iter()
        .position(|e| matches!(e, StreamEvent::TaskCall { .. }))
        .expect("the task call resolves");
    let start_pos = events
        .iter()
        .position(|e| matches!(e, StreamEvent::ToolStart { .. }))
        .expect("bash runs");
    assert!(
        task_pos < start_pos,
        "the task op lands before bash, the model's order: {events:?}"
    );
    // 失败的操作仍然是 TaskCall（给模型的红色文本），绝不是
    // ToolEnd 单元格。
    assert!(matches!(
        &events[task_pos],
        StreamEvent::TaskCall { ok: false, .. }
    ));
}

#[test]
fn a_task_call_past_the_budget_is_answered_without_any_event() {
    // 任务调用和每个调用一样会花掉 Max-tool-calls 预算；超出后
    // 它们会用限制文本得到回答，但由于没有单元格，不会
    // 发出任何东西（被拒绝的代理调用规则）。
    let (tx, mut rx) = unbounded_channel();
    let cancel = CancelToken::new();
    let calls = vec![
        call("c1", "taskcreate", r#"{"subject":"a","description":"d"}"#),
        call("c2", "taskcreate", r#"{"subject":"b","description":"d"}"#),
    ];
    let mut messages = vec![ChatMessage::user("plan")];
    run_agent(
        &tx,
        &cancel,
        1,
        &mut messages,
        |_msgs| RoundOutcome::ToolCalls {
            assistant: assistant_with(&calls),
            calls: calls.clone(),
        },
        |c, _sink| {
            let mut store = zeroth_state::tasks::TaskStore::new();
            let text = store.run_tool(&c.name, &c.arguments).unwrap();
            ToolOutcome::ok(text).with_tasks(store)
        },
        Vec::new,
        |_calls| Vec::new(),
        |_call, _force| Approval::Allow,
        &NoHooks,
        &no_sessions,
    );
    let events = drain(&mut rx);
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, StreamEvent::TaskCall { .. }))
            .count(),
        1,
        "only the affordable call ran: {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, StreamEvent::ToolStart { .. })),
        "the refused task call shows no cell: {events:?}"
    );
    let refused = messages
        .iter()
        .find(|m| m.tool_call_id.as_deref() == Some("c2"))
        .expect("the refused call is still answered");
    assert_eq!(
        refused.content,
        zeroth_providers::MessageContent::Text(TOOL_LIMIT_OUTPUT.to_string())
    );
}

#[test]
fn agent_calls_route_to_the_launcher_and_results_keep_call_order() {
    let (tx, mut rx) = unbounded_channel();
    let cancel = CancelToken::new();
    let rounds = RefCell::new(0);
    let calls = vec![
        call("c1", "agent", r#"{"description":"d","prompt":"p"}"#),
        call("c2", "bash", r#"{"command":"ls"}"#),
    ];
    let mut messages = vec![ChatMessage::user("go")];
    run_agent(
        &tx,
        &cancel,
        MAX_TOOL_ITERATIONS,
        &mut messages,
        |_msgs| {
            let mut n = rounds.borrow_mut();
            *n += 1;
            if *n == 1 {
                RoundOutcome::ToolCalls {
                    assistant: assistant_with(&calls),
                    calls: calls.clone(),
                }
            } else {
                answered()
            }
        },
        |c, _sink| {
            assert_eq!(c.name, "bash", "agent calls never reach the executor");
            ToolOutcome::ok("listing")
        },
        Vec::new,
        |agent_calls| {
            assert_eq!(agent_calls.len(), 1);
            assert_eq!(agent_calls[0].id, "c1");
            vec![("c1".to_string(), "agent result".to_string())]
        },
        |_call, _force| Approval::Allow,
        &NoHooks,
        &no_sessions,
    );
    let events = drain(&mut rx);
    // 普通批次只宣布 bash 调用。
    assert!(events.iter().any(|e| matches!(
        e,
        StreamEvent::ToolBatch(items) if items.len() == 1 && items[0].name == "Bash"
    )));
    // 工具结果按照模型原始的调用顺序追加。
    let results: Vec<(String, String)> = messages
        .iter()
        .filter(|m| m.role == "tool")
        .map(|m| {
            (
                m.tool_call_id.clone().unwrap(),
                match &m.content {
                    zeroth_providers::MessageContent::Text(t) => t.clone(),
                    zeroth_providers::MessageContent::Parts(_) => String::new(),
                },
            )
        })
        .collect();
    assert_eq!(
        results,
        vec![
            ("c1".to_string(), "agent result".to_string()),
            ("c2".to_string(), "listing".to_string()),
        ]
    );
}

#[test]
fn a_parallel_batch_overlaps_its_calls_and_resolves_them_in_order() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    let (tx, mut rx) = unbounded_channel();
    let cancel = CancelToken::new();
    let calls = [
        ToolCallRequest {
            id: "a".to_string(),
            name: "bash".to_string(),
            arguments: r#"{"command":"a"}"#.to_string(),
        },
        ToolCallRequest {
            id: "b".to_string(),
            name: "bash".to_string(),
            arguments: r#"{"command":"b"}"#.to_string(),
        },
    ];
    let refs: Vec<&ToolCallRequest> = calls.iter().collect();
    let live = AtomicUsize::new(0);
    let peak = AtomicUsize::new(0);
    let execute = |call: &ToolCallRequest, _sink: &mut dyn FnMut(ToolProgress<'_>)| {
        let now = live.fetch_add(1, Ordering::SeqCst) + 1;
        peak.fetch_max(now, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(80));
        live.fetch_sub(1, Ordering::SeqCst);
        ToolOutcome::ok(format!("out {}", call.id))
    };
    let recorded = std::sync::Mutex::new(Vec::new());
    let record = |call: &ToolCallRequest| {
        if let Ok(mut recorded) = recorded.lock() {
            recorded.push(call.id.clone());
        }
    };
    let tools = ParallelTools {
        execute: &execute,
        record: &record,
        workers: 2,
    };
    let mut approve = |_: &ToolCallRequest, _: bool| Approval::Allow;
    let mut results = Vec::new();
    let mut attachments = Vec::new();
    let cancelled = run_parallel_batch(
        &refs,
        &tx,
        &cancel,
        &mut approve,
        &NoHooks,
        &|_: &str| -> Option<String> { None },
        tools,
        &mut results,
        &mut attachments,
    );
    assert!(!cancelled);
    assert_eq!(peak.load(Ordering::SeqCst), 2, "the two calls must overlap");
    assert_eq!(
        results,
        vec![
            ("a".to_string(), "out a".to_string()),
            ("b".to_string(), "out b".to_string()),
        ],
        "the model's order, not the completion order"
    );
    drop(tx);
    let mut events = Vec::new();
    while let Ok(event) = rx.try_recv() {
        events.push(event);
    }
    // 每个 worker 都宣布它实际启动的调用，所以当批次
    // 重叠时，两个单元格都处于 `Running`——而且每个 start 都标明
    // 自己的调用，这样 UI 就能把后续每个数据块路由到正确的单元格。
    let mut starts: Vec<(&str, Option<&str>)> = events
        .iter()
        .filter_map(|event| match event {
            StreamEvent::ToolStart { call_id, args, .. } => {
                Some((args.as_str(), call_id.as_deref()))
            }
            _ => None,
        })
        .collect();
    starts.sort();
    assert_eq!(
        starts,
        [("a", Some("a")), ("b", Some("b"))],
        "one start per call, each carrying its wire id"
    );
    let first_end = events
        .iter()
        .position(|event| matches!(event, StreamEvent::ToolEnd { .. }))
        .expect("the batch resolved");
    let last_start = events
        .iter()
        .rposition(|event| matches!(event, StreamEvent::ToolStart { .. }))
        .expect("the batch started");
    assert!(
        last_start < first_end,
        "every call shows Running before the model-order resolutions: {events:?}"
    );
    let ends: Vec<(&str, Option<&str>)> = events
        .iter()
        .filter_map(|event| match event {
            StreamEvent::ToolEnd {
                call_id, output, ..
            } => Some((output.as_str(), call_id.as_deref())),
            _ => None,
        })
        .collect();
    assert_eq!(
        ends,
        [("out a", Some("a")), ("out b", Some("b"))],
        "and resolve in the model's order, each with its id"
    );
    assert_eq!(
        *recorded.lock().unwrap(),
        ["a", "b"],
        "the classifier log is written in the model's order, not worker order"
    );
}

#[test]
fn mixed_batch_parallelizes_contiguous_reads_before_bash() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let (tx, _rx) = unbounded_channel();
    let cancel = CancelToken::new();
    let mut messages = vec![ChatMessage::user("check")];
    let round_idx = AtomicUsize::new(0);
    let calls = vec![
        ToolCallRequest {
            id: "r1".to_string(),
            name: "read".to_string(),
            arguments: r#"{"path":"/tmp/a.rs"}"#.to_string(),
        },
        ToolCallRequest {
            id: "r2".to_string(),
            name: "read".to_string(),
            arguments: r#"{"path":"/tmp/b.rs"}"#.to_string(),
        },
        ToolCallRequest {
            id: "b1".to_string(),
            name: "bash".to_string(),
            arguments: r#"{"command":"echo ok"}"#.to_string(),
        },
    ];
    let live = AtomicUsize::new(0);
    let peak = AtomicUsize::new(0);
    let order = std::sync::Mutex::new(Vec::new());
    let execute = |call: &ToolCallRequest, _sink: &mut dyn FnMut(ToolProgress<'_>)| {
        let now = live.fetch_add(1, Ordering::SeqCst) + 1;
        peak.fetch_max(now, Ordering::SeqCst);
        std::thread::sleep(std::time::Duration::from_millis(60));
        live.fetch_sub(1, Ordering::SeqCst);
        if let Ok(mut o) = order.lock() {
            o.push(call.id.clone());
        }
        ToolOutcome::ok(format!("ok {}", call.id))
    };
    let tools = ParallelTools {
        execute: &execute,
        record: &|_| {},
        workers: 2,
    };
    run_agent_parallel(
        &tx,
        &cancel,
        10,
        &mut messages,
        |_| {
            if round_idx.fetch_add(1, Ordering::SeqCst) == 0 {
                RoundOutcome::ToolCalls {
                    assistant: ChatMessage::assistant(""),
                    calls: calls.clone(),
                }
            } else {
                RoundOutcome::Complete {
                    text: "done".to_string(),
                    provider_reasoning: None,
                }
            }
        },
        execute,
        Vec::new,
        |_| Vec::new(),
        |_, _| Approval::Allow,
        &NoHooks,
        &|_| None,
        tools,
    );
    assert_eq!(peak.load(Ordering::SeqCst), 2, "the two reads must overlap");
    let executed = order.lock().unwrap();
    assert_eq!(executed.last().map(String::as_str), Some("b1"));
}

#[test]
fn prune_old_tool_results_folds_only_older_large_outputs() {
    let big = "a".repeat(10_000);
    let recent_big = "b".repeat(10_000);
    let call_spec = |id: &str| zeroth_providers::wire::ToolCallSpec::function(id, "read", "{}");
    // 超过 48 KB 预算且超过最近 5 个工具轮次时，才折叠最早期的大输出。
    let msgs = vec![
        ChatMessage::user("start"),
        ChatMessage::assistant_tool_calls("", vec![call_spec("c1"), call_spec("c2")]),
        ChatMessage::tool_result("c1", &big),
        ChatMessage::tool_result("c2", "short"),
        ChatMessage::assistant_tool_calls("", vec![call_spec("c3")]),
        ChatMessage::tool_result("c3", &recent_big),
        ChatMessage::assistant_tool_calls("", vec![call_spec("c4")]),
        ChatMessage::tool_result("c4", &recent_big),
        ChatMessage::assistant_tool_calls("", vec![call_spec("c5")]),
        ChatMessage::tool_result("c5", &recent_big),
        ChatMessage::assistant_tool_calls("", vec![call_spec("c6")]),
        ChatMessage::tool_result("c6", &recent_big),
        ChatMessage::assistant_tool_calls("", vec![call_spec("c7")]),
        ChatMessage::tool_result("c7", &recent_big),
    ];
    let pruned = super::prune_old_tool_results(&msgs).expect("c1 should be folded");
    fn text_of(msg: &ChatMessage) -> &str {
        match &msg.content {
            zeroth_providers::MessageContent::Text(s) => s.as_str(),
            _ => panic!("expected text content"),
        }
    }
    let c1 = text_of(&pruned[2]);
    assert!(c1.contains("omitted"), "older large tool output is folded");
    assert!(c1.len() < big.len());
    assert_eq!(text_of(&pruned[3]), "short");
    assert_eq!(text_of(&pruned[5]), recent_big);
    assert_eq!(text_of(&pruned[13]), recent_big);
}

#[test]
fn repeat_tracker_warns_on_duplicate_readonly_calls() {
    let mut tracker = super::RepeatTracker::default();
    let call = ToolCallRequest {
        id: "1".into(),
        name: "Read".into(),
        arguments: r#"{"path":"src/main.rs","offset":1,"limit":100}"#.into(),
    };
    assert!(tracker.record_and_note(&call).is_none());
    let note = tracker.record_and_note(&call);
    assert!(note.is_some(), "second identical Read should trigger note");
}

#[test]
fn older_tool_outputs_are_folded_in_tiers_so_the_request_stays_small() {
    // 用户报的 10 秒不是 provider 慢，是请求体大：整份上下文每回合都要上传，
    // 而缓存只省 prefill、不省上传。老输出必须按"距末尾多少轮"分层折叠，
    // 而且折叠结果随上下文增长**不变**（前缀缓存才对得上）。
    fn text_of(msg: &ChatMessage) -> &str {
        match &msg.content {
            zeroth_providers::MessageContent::Text(s) => s.as_str(),
            _ => panic!("expected text content"),
        }
    }
    let body = "x".repeat(2_000);
    let build = |rounds: usize| {
        let mut msgs = vec![ChatMessage::user("start")];
        for round in 0..rounds {
            msgs.push(ChatMessage::assistant_tool_calls(
                "",
                vec![zeroth_providers::wire::ToolCallSpec::function(
                    format!("c{round}"),
                    "read",
                    "{}",
                )],
            ));
            msgs.push(ChatMessage::tool_result(format!("c{round}"), &body));
        }
        msgs
    };
    let tool_index = |round: usize| 2 + round * 2;
    let msgs = build(30);
    let pruned = super::prune_old_tool_results(&msgs).expect("the request is over budget");
    // 最早的一层：只留开头。
    assert!(
        text_of(&pruned[tool_index(0)]).len() <= super::FAR_TOOL_HEAD_BYTES + 80,
        "the oldest output keeps its head only: {}",
        text_of(&pruned[tool_index(0)]).len()
    );
    // 近层（第 6–20 轮前）：头 + 尾。
    assert!(
        text_of(&pruned[tool_index(12)]).len()
            <= super::NEAR_TOOL_HEAD_BYTES + super::NEAR_TOOL_TAIL_BYTES + 80
    );
    // 最近 5 轮原样。
    assert_eq!(text_of(&pruned[tool_index(29)]), body);
    assert_eq!(text_of(&pruned[tool_index(25)]), body);
    // 单调：上下文再长一轮，同一个老条目的折叠文本逐字相同。
    let grown = build(31);
    let pruned_more = super::prune_old_tool_results(&grown).expect("still over budget");
    assert_eq!(
        text_of(&pruned_more[tool_index(3)]),
        text_of(&pruned[tool_index(3)]),
        "an old fold must not change as the context grows"
    );
}
