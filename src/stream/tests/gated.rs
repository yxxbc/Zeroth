//! 离线权限演示。

use std::time::Duration;

use tokio::sync::mpsc::unbounded_channel;

use super::*;

/// 手动模式的闸门——冒烟套件就是用这个模式驱动这些演示的。
fn manual_gate() -> crate::permission::PermissionGate {
    let gate = crate::permission::PermissionGate::new();
    gate.set_mode(crate::permission::PermissionMode::Manual);
    gate
}

/// 跑一出 demo：起一个零延迟的 dummy，把每个事件交给 `on_event`（测试在
/// 那里替用户作答），收到 `StreamDone` 就停，返回整串事件。看门狗令牌兜住
/// 挂死的演示，免得测试跟着一起挂。
fn drive(
    dummy: DummyAi,
    prompt: &str,
    watchdog: Duration,
    mut on_event: impl FnMut(&StreamEvent),
) -> Vec<StreamEvent> {
    let cancel = CancelToken::new();
    let fire = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(watchdog);
        fire.cancel();
    });
    let (tx, mut rx) = unbounded_channel();
    let handle = dummy.spawn(prompt.to_string(), vec![], vec![], tx, cancel);
    let mut events = Vec::new();
    while let Some(event) = rx.blocking_recv() {
        on_event(&event);
        let done = matches!(event, StreamEvent::StreamDone);
        events.push(event);
        if done {
            break;
        }
    }
    handle.join().expect("dummy thread");
    events
}

/// 一个事件的紧凑轨迹，断言用的那套缩写：`batch:N`、`ask:target`、
/// `start:args`、`note:text`、`end:ok`、`rejected`、`done`。回复正文不进
/// 轨迹——它有自己的断言。
fn trace(events: &[StreamEvent]) -> Vec<String> {
    let mut steps = Vec::new();
    for event in events {
        let step = match event {
            StreamEvent::Chunk(_) => continue,
            StreamEvent::ToolBatch(calls) => format!("batch:{}", calls.len()),
            StreamEvent::Permission(req) => format!("ask:{}", req.target),
            StreamEvent::AskUser(_) => "ask-user".to_string(),
            StreamEvent::ToolStart { args, .. } => format!("start:{args}"),
            StreamEvent::ToolNote { note, .. } => format!("note:{note}"),
            StreamEvent::ToolEnd { ok, .. } => format!("end:{ok}"),
            StreamEvent::ToolAnswered { .. } => "end:true".to_string(),
            StreamEvent::ToolRejected { .. } => "rejected".to_string(),
            StreamEvent::StreamDone => "done".to_string(),
            other => panic!("unexpected event in a gated demo: {other:?}"),
        };
        steps.push(step);
    }
    steps
}

/// 按类型把事件挑出来。
fn only<'a>(
    events: &'a [StreamEvent],
    pick: impl Fn(&StreamEvent) -> bool,
) -> Vec<&'a StreamEvent> {
    events.iter().filter(|e| pick(e)).collect()
}

#[test]
fn a_parallel_permission_prompt_asks_for_each_command_in_turn() {
    // 真的一批 gated `bash` 调用的离线镜像：两条命令先整体宣告，每条在开始
    // 前发问，下一个请求紧跟前一个单元格的定案，**中间没有任何脚本化停顿**
    // ——遮罩机制必须扛住的那种背靠背提示时序。
    let gate = manual_gate();
    let dummy = DummyAi::with_startup_delay(Duration::ZERO).with_permissions(gate.clone());
    let prompt = "parallel permission demo";
    let events = drive(dummy, prompt, Duration::from_secs(30), |event| {
        if let StreamEvent::Permission(req) = event {
            gate.resolve(&req.id, crate::permission::PermissionDecision::Approve);
        }
    });
    assert_eq!(
        trace(&events),
        vec![
            "batch:2",
            "ask:sudo whoami",
            "start:sudo whoami",
            "end:false",
            "ask:ping -c 4 google.com",
            "start:ping -c 4 google.com",
            "end:true",
            "done",
        ],
        "two gated calls, asked and resolved in order"
    );
    // 每个请求都是 `bash`，而且带着自己的描述——用户读到的就是那句。
    for request in only(&events, |e| matches!(e, StreamEvent::Permission(_))) {
        let StreamEvent::Permission(req) = request else {
            unreachable!()
        };
        assert_eq!(req.kind, crate::permission::PermissionKind::Bash);
        assert!(
            req.detail.as_deref().is_some_and(|d| !d.is_empty()),
            "each command carries its own description"
        );
    }
}

#[test]
fn the_auto_demo_classifies_instead_of_asking_in_auto_mode() {
    // auto 模式的离线镜像：闸门处在 `Auto` 时，只读的列目录走快车道——不过
    // 分类器、不留备注；测试运行由离线启发式分类器替用户拍板，带
    // `ToolNote` 跑完；删除被分类器的文本拒掉；全程**一个** `Permission`
    // 事件都不发。
    let gate = crate::permission::PermissionGate::new();
    gate.set_mode(crate::permission::PermissionMode::Auto);
    let dummy = DummyAi::with_startup_delay(Duration::ZERO).with_permissions(gate.clone());
    let events = drive(
        dummy,
        "auto permission demo",
        Duration::from_secs(30),
        |_| {},
    );
    assert_eq!(
        trace(&events),
        vec![
            "batch:3",
            "start:ls -la",
            "end:true",
            "start:pytest -q",
            "note:Allowed by auto mode classifier",
            "end:true",
            "start:rm -rf /tmp/scratch",
            "rejected",
            "done",
        ],
        "the fast path and the classifier decided every call without the user"
    );
    assert!(
        only(&events, |e| matches!(e, StreamEvent::Permission(_))).is_empty(),
        "auto mode must never raise a prompt"
    );
    let StreamEvent::ToolRejected {
        display, result, ..
    } = *only(&events, |e| matches!(e, StreamEvent::ToolRejected { .. }))
        .first()
        .expect("the delete is refused")
    else {
        unreachable!()
    };
    assert!(
        display.starts_with("Denied by auto mode classifier"),
        "got {display}"
    );
    assert!(
        result.contains("was not executed"),
        "the model reads the denial: {result}"
    );
}

#[test]
fn the_auto_demo_still_asks_outside_auto_mode() {
    // 同一 prompt 在 `Manual` 下会问到用户——所以冒烟可以启动演示、Shift+Tab
    // 翻个模式，看差别。
    let gate = manual_gate();
    let dummy = DummyAi::with_startup_delay(Duration::ZERO).with_permissions(gate.clone());
    let events = drive(
        dummy,
        "auto permission demo",
        Duration::from_secs(30),
        |event| {
            if let StreamEvent::Permission(req) = event {
                gate.resolve(&req.id, crate::permission::PermissionDecision::Approve);
            }
        },
    );
    assert_eq!(
        only(&events, |e| matches!(e, StreamEvent::Permission(_))).len(),
        3,
        "every command prompts in manual mode, the read-only one too"
    );
    assert!(
        only(&events, |e| matches!(e, StreamEvent::ToolNote { .. })).is_empty(),
        "no classifier note when the user approved"
    );
}

#[test]
fn the_auto_demo_runs_everything_silently_in_master_mode() {
    let gate = crate::permission::PermissionGate::new();
    gate.set_mode(crate::permission::PermissionMode::Master);
    let dummy = DummyAi::with_startup_delay(Duration::ZERO).with_permissions(gate.clone());
    let events = drive(
        dummy,
        "auto permission demo",
        Duration::from_secs(30),
        |_| {},
    );
    assert!(
        only(&events, |e| matches!(
            e,
            StreamEvent::Permission(_)
                | StreamEvent::ToolRejected { .. }
                | StreamEvent::ToolNote { .. }
        ))
        .is_empty(),
        "master mode neither asks, nor refuses, nor notes: {events:?}"
    );
    assert_eq!(
        only(&events, |e| matches!(e, StreamEvent::ToolEnd { .. })).len(),
        3,
        "every call ran unasked"
    );
}

#[test]
fn a_staggered_permission_demo_asks_a_tall_write_then_a_tiny_one() {
    // 被报告过的“提示下方留空”形状的离线镜像：一批两个 gated `write`，提示
    // 高度天差地别——第一个的正文长到在任何正常终端里都会触顶（提示撑满
    // 一屏），第二个只有一行——而且第一个单元格定案到第二个请求之间**没有
    // 脚本化停顿**，循环因此会在一个帧间隙里看到固定模态区猛地收缩（冒烟
    // 套件的 staggered 阶段端到端跑这条）。手动模式，写盘才会问；默认的
    // auto 会直接跑。
    let gate = manual_gate();
    let dummy = DummyAi::with_startup_delay(Duration::ZERO).with_permissions(gate.clone());
    let events = drive(
        dummy,
        "staggered permission demo",
        Duration::from_secs(30),
        |event| {
            if let StreamEvent::Permission(req) = event {
                gate.resolve(&req.id, crate::permission::PermissionDecision::Approve);
            }
        },
    );
    assert_eq!(
        trace(&events),
        vec![
            "batch:2",
            "ask:big_module.py",
            "start:big_module.py",
            "end:true",
            "ask:tiny_note.py",
            "start:tiny_note.py",
            "end:true",
            "done",
        ],
        "two gated writes, asked and resolved in order"
    );
    let bodies: Vec<usize> = only(&events, |e| matches!(e, StreamEvent::Permission(_)))
        .iter()
        .map(|event| {
            let StreamEvent::Permission(req) = event else {
                unreachable!()
            };
            assert_eq!(req.kind, crate::permission::PermissionKind::Write);
            req.body.lines().count()
        })
        .collect();
    assert!(
        bodies[0] >= 50,
        "the first prompt's body caps any sane terminal, got {} lines",
        bodies[0]
    );
    assert_eq!(bodies[1], 1, "the second prompt is a single line");
    // 批准的 `write` 以真执行器那种两段式结果定案：编号正文留在单元格上，
    // 模型读一行确认。
    for event in only(&events, |e| matches!(e, StreamEvent::ToolAnswered { .. })) {
        let StreamEvent::ToolAnswered {
            display, result, ..
        } = event
        else {
            unreachable!()
        };
        assert!(display.starts_with("Wrote "), "the cell keeps the body");
        assert!(
            result.starts_with("File created successfully at: "),
            "the model reads the ack: {result}"
        );
    }
}

#[test]
fn the_ask_demo_raises_the_questions_and_resolves_with_the_answers() {
    // 离线的 `AskUserQuestion` 往返：开场白推流、调用宣告、`AskUser` 请求
    // 弹出模态框，提交的答案让单元格经 `ToolAnswered` 记绿——展示文本与
    // 给模型的 JSON 都出自真映射。
    let gate = crate::ask::AskGate::new();
    let dummy = DummyAi::with_startup_delay(Duration::ZERO).with_ask(gate.clone());
    let events = drive(
        dummy,
        "ask me some questions",
        Duration::from_secs(30),
        |event| {
            if let StreamEvent::AskUser(request) = event {
                gate.resolve(
                    &request.id,
                    crate::ask::AskDecision::Submitted(vec![crate::ask::AskAnswer {
                        question: request.questions[0].question.clone(),
                        labels: vec!["Black".to_string()],
                        notes: None,
                        preview: None,
                    }]),
                );
            }
        },
    );
    let StreamEvent::ToolBatch(items) = *only(&events, |e| matches!(e, StreamEvent::ToolBatch(_)))
        .first()
        .expect("the call is announced")
    else {
        unreachable!()
    };
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].name, "AskUserQuestion");
    assert!(
        items[0].args.contains("coffee"),
        "the header summarizes the first question: {}",
        items[0].args
    );
    let StreamEvent::AskUser(request) = *only(&events, |e| matches!(e, StreamEvent::AskUser(_)))
        .first()
        .expect("the form is raised")
    else {
        unreachable!()
    };
    assert_eq!(request.questions.len(), 3, "the demo's three questions");
    assert!(request.questions[1].multi_select);
    assert!(request.questions[2].has_previews());
    let StreamEvent::ToolStart { name, .. } =
        *only(&events, |e| matches!(e, StreamEvent::ToolStart { .. }))
            .first()
            .expect("the cell starts")
    else {
        unreachable!()
    };
    assert_eq!(name, "AskUserQuestion");
    let StreamEvent::ToolAnswered {
        display, result, ..
    } = *only(&events, |e| matches!(e, StreamEvent::ToolAnswered { .. }))
        .first()
        .expect("the submission resolved the cell")
    else {
        unreachable!()
    };
    assert!(
        display.starts_with(crate::ask::ANSWERED_HEADLINE),
        "got {display}"
    );
    assert!(display.contains("→ Black"), "got {display}");
    let value: serde_json::Value = serde_json::from_str(result).unwrap();
    assert_eq!(
        value["answers"]["What's your favorite way to drink coffee?"],
        "Black"
    );
    let answered_at = events
        .iter()
        .position(|e| matches!(e, StreamEvent::ToolAnswered { .. }))
        .expect("answered");
    let closing: String = events[answered_at..]
        .iter()
        .filter_map(|e| match e {
            StreamEvent::Chunk(c) => Some(c.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        closing
            .trim_end()
            .ends_with(crate::stream::dummy::script::HANDOFF),
        "the demo closes on the hand-off: {closing}"
    );
}

#[test]
fn declining_the_ask_demo_resolves_red_and_still_closes_the_turn() {
    let gate = crate::ask::AskGate::new();
    let dummy = DummyAi::with_startup_delay(Duration::ZERO).with_ask(gate.clone());
    let events = drive(
        dummy,
        "ask me a question",
        Duration::from_secs(30),
        |event| {
            if let StreamEvent::AskUser(request) = event {
                gate.resolve(&request.id, crate::ask::AskDecision::Declined);
            }
        },
    );
    let StreamEvent::ToolRejected {
        display, result, ..
    } = *only(&events, |e| matches!(e, StreamEvent::ToolRejected { .. }))
        .first()
        .expect("a decline resolves the cell red")
    else {
        unreachable!()
    };
    assert!(
        display.starts_with(crate::ask::DECLINED_HEADLINE),
        "got {display}"
    );
    assert!(
        result.contains("STOP"),
        "the model reads stop-and-wait: {result}"
    );
}

#[test]
fn a_timed_out_ask_demo_carries_on_without_the_user() {
    // 空闲计时器走完之前没人回答：单元格带着超时标题记红，模型读到“继续
    // 干活”，演示的收尾说自己接着干而不是停下。
    let gate = crate::ask::AskGate::new();
    let dummy = DummyAi::with_startup_delay(Duration::ZERO).with_ask(gate.clone());
    let events = drive(
        dummy,
        "ask me a question",
        Duration::from_secs(30),
        |event| {
            if let StreamEvent::AskUser(request) = event {
                gate.resolve(
                    &request.id,
                    crate::ask::AskDecision::TimedOut {
                        answers: Vec::new(),
                        after: Duration::from_secs(600),
                    },
                );
            }
        },
    );
    let StreamEvent::ToolRejected {
        display, result, ..
    } = *only(&events, |e| matches!(e, StreamEvent::ToolRejected { .. }))
        .first()
        .expect("a timeout resolves the cell red")
    else {
        unreachable!()
    };
    assert!(
        display.starts_with(crate::ask::TIMED_OUT_HEADLINE),
        "got {display}"
    );
    assert!(result.contains("Continue working with"), "got {result}");
    let rejected_at = events
        .iter()
        .position(|e| matches!(e, StreamEvent::ToolRejected { .. }))
        .expect("rejected");
    let closing: String = events[rejected_at..]
        .iter()
        .filter_map(|e| match e {
            StreamEvent::Chunk(c) => Some(c.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        closing.contains("carrying on without you"),
        "the demo says it went on alone: {closing}"
    );
    assert!(
        !closing.contains("safest"),
        "the demo narrates what the model was told, nothing more: {closing}"
    );
    assert!(
        closing
            .trim_end()
            .ends_with(crate::stream::dummy::script::HANDOFF),
        "the demo closes on the hand-off: {closing}"
    );
}

/// 无头运行的闸门：手动模式，而且没人可答。
fn unattended_gate() -> crate::permission::PermissionGate {
    let gate = manual_gate();
    gate.set_unattended();
    gate
}

#[test]
fn an_unattended_gate_refuses_the_demos_calls_without_asking() {
    // 无头运行的提示没人能答，所以演示的 gated 调用照真审批接缝的方式被
    // 拒：不弹请求，每次拒绝留给运行的 `permission_denials`。
    let gate = unattended_gate();
    let dummy = DummyAi::with_startup_delay(Duration::ZERO).with_permissions(gate.clone());
    let events = drive(
        dummy,
        "parallel permission demo",
        Duration::from_secs(10),
        |_| {},
    );
    let rejected: Vec<String> = only(&events, |e| matches!(e, StreamEvent::ToolRejected { .. }))
        .iter()
        .map(|event| match event {
            StreamEvent::ToolRejected { display, .. } => display.clone(),
            _ => unreachable!(),
        })
        .collect();
    assert_eq!(
        rejected,
        vec![crate::permission::UNATTENDED_DISPLAY.to_string(); 2]
    );
    let refused: Vec<(String, String)> = gate
        .take_unattended_refusals()
        .into_iter()
        .map(|refusal| (refusal.tool_name, refusal.request.target))
        .collect();
    assert_eq!(
        refused,
        vec![
            ("bash".to_string(), "sudo whoami".to_string()),
            ("bash".to_string(), "ping -c 4 google.com".to_string()),
        ]
    );
}

#[test]
fn an_unattended_gate_refuses_the_demo_subagents_call_too() {
    // 子代理的请求走代理通道，而无头运行的循环没有提示可弹：闸门在请求发
    // 出去之前就把它拒了。
    use crate::agents::{AgentEvent, AgentRegistry};
    let gate = unattended_gate();
    let (agent_tx, mut agent_rx) = unbounded_channel();
    let registry = AgentRegistry::new(agent_tx);
    let dummy = DummyAi::with_startup_delay(Duration::ZERO)
        .with_permissions(gate.clone())
        .with_agents(registry);
    // 这出戏是给人看的节奏——旁白、代理的预滚、代理跑完之后剩下的旁白：
    // 前后十几秒，所以看门狗只是兜住挂死。十秒每次都把它截断；六十秒在
    // 满载的 CI 上仍会在代理发问之前切断，所以给慢机器留够余地。
    let events = drive(
        dummy,
        "launch a subagent that needs permission",
        Duration::from_secs(180),
        |_| {},
    );
    assert_eq!(events.last(), Some(&StreamEvent::StreamDone));
    while let Ok(event) = agent_rx.try_recv() {
        if let AgentEvent::Stream {
            event: StreamEvent::Permission(request),
            ..
        } = event
        {
            panic!("the subagent raised a request: {request:?}");
        }
    }
    // 代理的两条 gated 命令，各自点名。
    let refused: Vec<(String, String, Option<String>)> = gate
        .take_unattended_refusals()
        .into_iter()
        .map(|refusal| {
            (
                refusal.tool_name,
                refusal.request.target,
                refusal.request.agent,
            )
        })
        .collect();
    let agent = Some("general-purpose".to_string());
    assert_eq!(
        refused,
        vec![
            ("bash".to_string(), "ls -la".to_string(), agent.clone()),
            ("bash".to_string(), "pwd".to_string(), agent),
        ]
    );
}
