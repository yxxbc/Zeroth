//! [`DummyAi`] 的回放：启动前的停顿、推流的一轮、取消。

use std::path::PathBuf;
use std::time::{Duration, Instant};

use tokio::sync::mpsc::unbounded_channel;

use super::*;

/// 零延迟的后端，内容类测试因此跑得快。
fn instant() -> DummyAi {
    DummyAi::with_startup_delay(Duration::ZERO)
}

/// 把通道里剩下的事件读完，丢弃。
fn drain(rx: &mut tokio::sync::mpsc::UnboundedReceiver<StreamEvent>) {
    while rx.blocking_recv().is_some() {}
}

#[test]
fn dummy_ai_reports_its_model_name() {
    // 输入框下方的页脚报的是当前后端的模型名；dummy 报自己的占位 id。
    assert_eq!(DummyAi::default().model_name(), "dummy_model_name");
}

#[test]
fn dummy_ai_waits_the_startup_delay_before_the_first_chunk() {
    // 推流之前先停一下，好让状态指示器（转圈、跳动的计时、刚发出的输入
    // 那行 `↑ N tokens`）先露个面。用一个短而确定的延时，断言第一个事件
    // 只会在它之后到（下界——线程是真的在睡）。
    let delay = Duration::from_millis(150);
    let (tx, mut rx) = unbounded_channel();
    let started = Instant::now();
    let handle = DummyAi::with_startup_delay(delay).spawn(
        "hi".to_string(),
        vec![],
        vec![],
        tx,
        CancelToken::new(),
    );
    let first = rx.blocking_recv().expect("a first event arrives");
    assert!(
        started.elapsed() >= delay,
        "the first chunk waits out the startup delay"
    );
    assert!(
        matches!(first, StreamEvent::Chunk(_)),
        "streaming still opens with reply text"
    );
    drain(&mut rx);
    handle.join().unwrap();
}

#[test]
fn a_cancel_during_the_startup_delay_streams_nothing() {
    // 推流前停顿里的 Esc 必须立刻收走线程——可中断的 nap 提前返回，一个
    // 事件也不发。
    let (tx, mut rx) = unbounded_channel();
    let cancel = CancelToken::new();
    let handle = DummyAi::with_startup_delay(Duration::from_secs(30)).spawn(
        "hello".to_string(),
        vec![],
        vec![],
        tx,
        cancel.clone(),
    );
    cancel.cancel();
    handle.join().unwrap();
    assert!(
        rx.try_recv().is_err(),
        "a cancel during the delay streams nothing"
    );
}

#[test]
fn dummy_ai_emits_all_chunks_and_tool_calls_then_done() {
    let (tx, mut rx) = unbounded_channel();
    let prompt = "hi".to_string();
    let expected = dummy_response(&prompt);
    let handle = instant().spawn(prompt, vec![], vec![], tx, CancelToken::new());

    // 一轮默认回合里各种事件的计数，逐项对着契约检查。
    let mut streamed = String::new();
    let mut saw_done = false;
    let mut batches = 0;
    let mut batched = 0;
    let mut starts = 0;
    let mut ends = 0;
    let mut live_output = 0;
    let mut think_open = 0;
    let mut think_pieces = 0;
    let mut think_close = 0;
    let mut deltas = 0;
    // 这里没有运行时，`blocking_recv` 等得起每个带延时的事件；`None` 表示
    // 后端把发送端丢了。
    while let Some(event) = rx.blocking_recv() {
        match event {
            StreamEvent::Chunk(c) => streamed.push_str(&c),
            StreamEvent::ToolBatch(items) => {
                batches += 1;
                batched = items.len();
            }
            StreamEvent::ToolStart { .. } => starts += 1,
            StreamEvent::ToolEnd { .. } => ends += 1,
            StreamEvent::ToolOutput { .. } => live_output += 1,
            StreamEvent::ToolScreen { .. } | StreamEvent::ToolTitle { .. } => {
                panic!("the default demo runs no terminal session")
            }
            StreamEvent::AgentBatch { .. }
            | StreamEvent::AgentGroupDone { .. }
            | StreamEvent::RoundCalls(_) => {}
            StreamEvent::HookNote { .. } | StreamEvent::PromptBlocked { .. } => {}
            StreamEvent::ThinkingStart => think_open += 1,
            StreamEvent::ThinkingChunk(_) => think_pieces += 1,
            StreamEvent::ThinkingEnd => think_close += 1,
            StreamEvent::ToolCallDelta(_) => deltas += 1,
            // 默认回合从不碰任务清单；任务演示另有自己的套件覆盖。
            StreamEvent::TaskCall { .. } => {}
            StreamEvent::StreamDone => {
                saw_done = true;
                break;
            }
            StreamEvent::Retrying { .. } => panic!("the dummy never retries"),
            StreamEvent::Offline { .. } => panic!("the dummy never loses a connection"),
            StreamEvent::Usage(_) => panic!("the dummy never reports usage"),
            StreamEvent::Permission(_) => {
                panic!("no gate attached — the dummy never asks")
            }
            StreamEvent::AskUser(_) => {
                panic!("no ask gate attached — the dummy never questions")
            }
            StreamEvent::ToolBackgrounded { .. } => {
                panic!("the dummy never backgrounds a tool")
            }
            StreamEvent::ToolRejected { .. } => {
                panic!("no gate attached — nothing is ever rejected")
            }
            // 文件工具的两段式结果：ask 工具要闸门，`write`/`edit` 的确认
            // 行却不用——它像 `ToolEnd` 一样关闭自己的调用。
            StreamEvent::ToolAnswered {
                display, result, ..
            } => {
                assert!(!display.is_empty(), "the cell keeps the numbered body");
                assert!(!result.is_empty(), "the model reads the ack");
                ends += 1;
            }
            StreamEvent::ToolNote { .. } => {
                panic!("no gate attached — the classifier never speaks")
            }
            StreamEvent::Steered { .. } => panic!("nothing was queued into this turn"),
            StreamEvent::NoticeDelivered { .. } => {
                panic!("no registry attached — there is no board to read")
            }
            StreamEvent::Error(e) => panic!("dummy never errors, got {e:?}"),
        }
    }
    handle.join().unwrap();

    assert!(saw_done, "stream must end with StreamDone");
    assert_eq!(streamed, expected, "chunks still reconstruct the reply");
    assert!(starts >= 1, "the dummy streams at least one tool call");
    assert_eq!(starts, ends, "every tool that starts also resolves");
    assert!(
        live_output >= 1,
        "the dummy streams live tool output (docs/ui/tool-streaming.md)"
    );
    assert_eq!(batches, 1, "the dummy announces its parallel batch once");
    assert!(
        batched >= 2,
        "the announced batch has several parallel calls"
    );
    assert!(
        deltas >= 1,
        "the dummy generates each tool call first (ticking the tally)"
    );
    assert_eq!(think_open, 1, "the dummy thinks once");
    assert!(think_pieces >= 1, "reasoning deltas stream while thinking");
    assert_eq!(think_open, think_close, "every think that starts also ends");
}

#[test]
fn dummy_ai_acknowledges_attached_images_it_was_spawned_with() {
    // 图片通道真的通到了后端：带着两个路径启动，dummy 的回复就以那句确认
    // 开头。
    let (tx, mut rx) = unbounded_channel();
    let images = vec![PathBuf::from("/tmp/a.png"), PathBuf::from("/tmp/b.png")];
    let handle = instant().spawn(
        "describe".to_string(),
        images,
        vec![],
        tx,
        CancelToken::new(),
    );
    let mut streamed = String::new();
    while let Some(event) = rx.blocking_recv() {
        match event {
            StreamEvent::Chunk(c) => streamed.push_str(&c),
            StreamEvent::StreamDone => break,
            _ => {}
        }
    }
    handle.join().unwrap();
    assert!(
        streamed.starts_with("Looking at your 2 images. "),
        "the dummy acknowledges the two images up front, got {streamed:?}"
    );
}

#[test]
fn dummy_ai_sends_nothing_when_cancelled_before_it_starts() {
    let (tx, mut rx) = unbounded_channel();
    let cancel = CancelToken::new();
    cancel.cancel();
    DummyAi::default()
        .spawn("hello".to_string(), vec![], vec![], tx, cancel)
        .join()
        .unwrap();
    // 在第一个 Chunk 之前就取消 → 既没有 Chunk 也没有 StreamDone。
    assert!(
        rx.try_recv().is_err(),
        "a cancelled backend streams nothing"
    );
}

#[test]
fn the_dummy_takes_a_queued_message_once_its_tool_round_resolves() {
    // 真回合边界的离线镜像：脚本回合跑到一半排进队列的消息，在它整批工具
    // 都定案之后才宣告——`run_agent` 只在本轮最后一个结果之后读待取输入
    // ——而不是回合末尾，所以整段轮中队列都能离线驱动。若在一批调用的中间
    // 取走，这条消息会被记进模型根本没看到它的那一轮。
    let queue = crate::steer::SteerQueue::new();
    queue.push("also check the tests");
    let (tx, mut rx) = unbounded_channel();
    let handle = instant().with_steer(queue.clone()).spawn(
        "hi".to_string(),
        vec![],
        vec![],
        tx,
        CancelToken::new(),
    );

    let mut steered_after = None;
    let mut batch = 0;
    let mut resolved = 0;
    while let Some(event) = rx.blocking_recv() {
        match event {
            StreamEvent::ToolBatch(calls) => batch = calls.len(),
            StreamEvent::ToolEnd { .. } | StreamEvent::ToolAnswered { .. } => resolved += 1,
            StreamEvent::Steered { text } => steered_after = Some((text, resolved)),
            _ => {}
        }
    }
    handle.join().expect("dummy thread");
    assert!(batch > 1, "the default turn runs a parallel batch");
    assert_eq!(
        steered_after,
        Some(("also check the tests".to_string(), batch)),
        "taken once the whole batch resolved — never between its calls"
    );
    assert!(
        queue.is_empty(),
        "and drained, so the turn end reclaims nothing"
    );
}

#[test]
fn the_dummy_reads_the_notice_board_once_its_tool_round_resolves() {
    // `run_agent` 读通知板的离线镜像：脚本回合跑到一半贴上的后台备注，在
    // 本轮工具都定案之后被读到，并带着编号宣告——排在队列消息之前，真循环
    // 就是这个顺序——所以轮中到达的通知在离线演示里落在真模型会读到它的
    // 位置：整批之后，绝不在调用之间。
    let (bg_tx, _bg_rx) = unbounded_channel();
    let board = crate::background::BackgroundRegistry::new(bg_tx, std::env::temp_dir());
    let seq = board.post_notice("[background] note".to_string(), true);
    let queue = crate::steer::SteerQueue::new();
    queue.push("also check the tests");
    let (tx, mut rx) = unbounded_channel();
    let handle = instant()
        .with_steer(queue)
        .with_background(board.clone())
        .spawn("hi".to_string(), vec![], vec![], tx, CancelToken::new());
    let mut order = Vec::new();
    let mut batch = 0;
    let mut resolved = 0;
    while let Some(event) = rx.blocking_recv() {
        match event {
            StreamEvent::ToolBatch(calls) => batch = calls.len(),
            StreamEvent::ToolEnd { .. } | StreamEvent::ToolAnswered { .. } => resolved += 1,
            StreamEvent::NoticeDelivered { seq } => order.push(format!("notice {seq} @{resolved}")),
            StreamEvent::Steered { text } => order.push(format!("steered {text} @{resolved}")),
            _ => {}
        }
    }
    handle.join().expect("dummy thread");
    assert!(batch > 1, "the default turn runs a parallel batch");
    assert_eq!(
        order,
        vec![
            format!("notice {seq} @{batch}"),
            format!("steered also check the tests @{batch}")
        ],
        "read once the whole batch resolved, the notice before the user's message"
    );
    assert!(
        board.take_pending_notices().is_empty(),
        "and taken, so the turn end owes no follow-up for it"
    );
}

#[test]
fn the_dummy_queues_a_chat_message_into_a_running_agent() {
    // `LlmBackend::spawn_agent_chat` 的离线镜像：注册表说了算，正在跑的
    // 代理会话把消息收进自己的队列，等下一个回合边界。没有它，代理视图的
    // 队列就完全没有离线覆盖——dummy 以前拒掉每一次续聊。
    let (agent_tx, _agent_rx) = unbounded_channel();
    let registry = crate::agents::AgentRegistry::new(agent_tx);
    let (id, _cancel) = registry.register(crate::agents::GENERAL_PURPOSE);
    let dummy = instant().with_agents(registry.clone());
    assert_eq!(
        dummy.spawn_agent_chat(&id, "also add Elixir"),
        crate::stream::AgentChatDelivery::Queued
    );
    assert_eq!(registry.take_pending_inputs(&id), vec!["also add Elixir"]);
}

#[test]
fn the_dummy_declines_a_chat_with_no_subagents_attached() {
    let dummy = instant();
    assert_eq!(
        dummy.spawn_agent_chat("a1", "hello"),
        crate::stream::AgentChatDelivery::Declined
    );
}

#[test]
fn the_dummys_chat_continuation_ends_as_its_settle_naming_its_run() {
    // 一次运行的结束以它的 settle 到达循环，settle 点名这次运行，通知也
    // 按它归属。演示的脚本运行以前先在通道上发结束事件、再 settle——一个
    // 不点名任何运行的结束，循环折叠它时就记到当时正在跑的那次头上：
    // 重启之后就落到下一次去了。
    use crate::agents::{AgentEvent, AgentRegistry, GENERAL_PURPOSE};
    let (agent_tx, mut agent_rx) = unbounded_channel();
    let registry = AgentRegistry::new(agent_tx);
    let (id, _cancel) = registry.register(GENERAL_PURPOSE);
    registry.settle(
        &id,
        Ok("first".into()),
        vec![crate::llm::ChatMessage::user("p")],
        None,
    );
    let dummy = instant().with_agents(registry.clone());
    assert_eq!(
        dummy.spawn_agent_chat(&id, "and the docs"),
        crate::stream::AgentChatDelivery::Started
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    let (event, observed, run) = loop {
        match agent_rx.try_recv() {
            Ok(AgentEvent::Settled {
                event,
                observed,
                run,
                ..
            }) => break (event, observed, run),
            Ok(AgentEvent::Stream {
                event: StreamEvent::StreamDone,
                ..
            }) => panic!("the continuation's end went out apart from its settle, naming no run"),
            Ok(_) => {}
            Err(_) => {
                assert!(Instant::now() < deadline, "never ended");
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    };
    assert!(matches!(event, StreamEvent::StreamDone), "{event:?}");
    assert!(!observed, "nothing waited on it, so it owes a notice");
    assert_eq!(run, 1, "the continuation is the agent's second run");
}

#[test]
fn a_scripted_run_settles_with_its_end_unless_a_stop_came_first() {
    // 每次演示运行都照真转发器的方式结束：结束事件经注册表的 settle 发出，
    // 点名这次运行。先被停止处理过的运行 settle 时无结束事件可发——停止
    // 已经给它的行定了案。
    use super::super::dummy::agent::settle_scripted_run;
    use crate::agents::{AgentEvent, AgentRegistry, GENERAL_PURPOSE};
    let (agent_tx, mut agent_rx) = unbounded_channel();
    let registry = AgentRegistry::new(agent_tx);
    let (id, cancel) = registry.register(GENERAL_PURPOSE);
    settle_scripted_run(&registry, &id, Ok("done".into()), &cancel);
    assert!(registry.is_done(&id));
    assert!(
        matches!(
            agent_rx.try_recv(),
            Ok(AgentEvent::Settled {
                event: StreamEvent::StreamDone,
                observed: false,
                run: 0,
                ..
            })
        ),
        "the end goes out with its settle, naming the run"
    );
    let (stopped, cancel) = registry.register(GENERAL_PURPOSE);
    let _ = registry.kill(&stopped);
    settle_scripted_run(&registry, &stopped, Ok("late".into()), &cancel);
    assert!(agent_rx.try_recv().is_err(), "a stopped run sends no end");
}

#[test]
fn dummy_ai_paces_its_chunks_by_the_configured_chunk_delay() {
    // 慢模型每秒吐几个 token，`ZEROTH_CHUNK_DELAY_MS` 的全部意义就是让
    // dummy 也这样，好让 TUI 能以那个节奏被观察、被冒烟测试。演一个纯文本
    // 回合，每块故意停顿，断言相邻块至少隔那么久；收几块就取消，测试保持
    // 简短。
    let delay = Duration::from_millis(60);
    let (tx, mut rx) = unbounded_channel();
    let cancel = CancelToken::new();
    let handle = instant().with_chunk_delay(delay).spawn(
        "stream some markdown".to_string(),
        vec![],
        vec![],
        tx,
        cancel.clone(),
    );
    let mut stamps = Vec::new();
    while stamps.len() < 4 {
        match rx.blocking_recv() {
            Some(StreamEvent::Chunk(_)) => stamps.push(Instant::now()),
            Some(_) => {}
            None => break,
        }
    }
    cancel.cancel();
    drain(&mut rx);
    handle.join().unwrap();
    assert_eq!(stamps.len(), 4, "four chunks arrived before the cancel");
    for pair in stamps.windows(2) {
        let gap = pair[1].duration_since(pair[0]);
        assert!(
            gap >= delay,
            "chunks arrived {gap:?} apart, under the {delay:?} chunk delay"
        );
    }
}

#[test]
fn the_follow_up_demo_works_its_agent_through_the_real_companions() {
    // 离线版的代理工具：主代理拉起后台代理、等它、送一条追问让它恢复对话、
    // 再等一次、最后列清单——每个配套调用都由**真**执行器定案（dummy 后端
    // 的规矩：离线单元格装的是线上输出），两次等待都被观察到，所以两个答案
    // 都不会再变成通知。
    use crate::agents::{AGENT_FOLLOW_UP_MARK, AgentEvent};
    let (agent_tx, mut agent_rx) = unbounded_channel();
    let registry = crate::agents::AgentRegistry::new(agent_tx);
    let (tx, mut rx) = unbounded_channel();
    let handle = instant().with_agents(registry.clone()).spawn(
        "send an agent a follow-up".to_string(),
        vec![],
        vec![],
        tx,
        CancelToken::new(),
    );
    let mut calls: Vec<(String, String, bool)> = Vec::new();
    let mut running = None;
    let mut launched = None;
    // 第一次等待的单元格在代理干活期间推流了什么。
    let mut streamed = String::new();
    while let Some(event) = rx.blocking_recv() {
        match event {
            StreamEvent::AgentGroupDone { agents, .. } => {
                launched = agents.first().map(|done| done.output.clone());
            }
            StreamEvent::ToolStart { name, .. } => running = Some(name),
            StreamEvent::ToolScreen { settled, .. } if calls.is_empty() => {
                streamed.push_str(&settled);
            }
            StreamEvent::ToolEnd { output, ok, .. } => {
                calls.push((running.take().expect("started"), output, ok));
            }
            _ => {}
        }
    }
    handle.join().expect("dummy thread");
    let launched = launched.expect("the launch resolved");
    assert!(launched.contains("launched as a"), "{launched}");
    let names: Vec<&str> = calls.iter().map(|(name, _, _)| name.as_str()).collect();
    assert_eq!(
        names,
        ["AgentOutput", "AgentSend", "AgentOutput", "AgentList"]
    );
    assert!(calls.iter().all(|(_, _, ok)| *ok), "{calls:?}");
    assert!(calls[0].1.starts_with("Done (agent a"), "{}", calls[0].1);
    // 代理在调用之前说的话列在调用之前，第一次等待把两者按发生的顺序都
    // 推了出去。
    let steps = "Agent: I'll read the top of the changelog first.\n\
                 Bash(head -12 CHANGELOG.md)\n";
    assert!(calls[0].1.contains(steps), "{}", calls[0].1);
    assert_eq!(streamed, steps, "the first wait streamed both lines");
    assert!(calls[1].1.contains("resumed"), "{}", calls[1].1);
    assert!(
        calls[2].1.contains(AGENT_FOLLOW_UP_MARK),
        "the second report marks where the follow-up arrived: {}",
        calls[2].1
    );
    assert!(calls[3].1.starts_with("1 agent:"), "{}", calls[3].1);
    let mut observed = 0;
    let mut resumed = false;
    let mut steered = false;
    // 代理通道跟真运行一样，把话先于调用送到：前台组的行读到的就是它。
    let mut said = String::new();
    let mut said_before_call = None;
    while let Ok(event) = agent_rx.try_recv() {
        match event {
            AgentEvent::Stream {
                event: StreamEvent::Chunk(text),
                ..
            } if said_before_call.is_none() => said.push_str(&text),
            AgentEvent::Stream {
                event: StreamEvent::ToolBatch(_),
                ..
            } if said_before_call.is_none() => said_before_call = Some(said.clone()),
            AgentEvent::Settled { observed: true, .. } => observed += 1,
            AgentEvent::Settled {
                observed: false, ..
            } => {
                panic!("an answer the lead read was owed a notice anyway");
            }
            AgentEvent::Resumed { .. } => resumed = true,
            AgentEvent::Stream {
                event: StreamEvent::Steered { .. },
                ..
            } => steered = true,
            _ => {}
        }
    }
    assert_eq!(observed, 2, "both waits reported their answer");
    assert!(resumed, "the roster is told of the continuation");
    assert!(steered, "…whose first round announces the message");
    assert_eq!(
        said_before_call.as_deref(),
        Some("I'll read the top of the changelog first.")
    );
}
