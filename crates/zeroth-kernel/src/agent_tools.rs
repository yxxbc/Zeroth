//! `agent` 工具的几位搭档——`agentsend`、`agentoutput`、`agentkill` 和
//! `agentlist`——都作用在共享的 [`AgentRegistry`] 上（`docs/agents/agent-tools.md`）。
//!
//! 它们只属于主代理：子代理永远拿不到。已结束代理的续跑由注入的启动器完成
//! （[`AgentToolContext::resume`]）：生产环境是后端的 `spawn_subagent_run`，测试里
//! 是一个记录器——因此本模块完全不需要模型就能跑。

use std::time::{Duration, Instant};

use crate::agents::{AgentRegistry, AgentState};
use crate::background::BackgroundRegistry;
use crate::exec::ToolProgress;
use crate::stream::CancelToken;
use zeroth_providers::wire::ChatMessage;
use zeroth_tools::{
    self, AgentIdArgs, AgentOutputArgs, AgentSendArgs, ToolCallRequest, ToolOutcome,
};

/// 已结束代理的对话，交给启动器继续（[`AgentToolContext::resume`]）：消息已经在
/// 代理的队列里，续跑的第一轮会把它公布出来。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Continuation {
    pub id: String,
    pub agent_type: String,
    pub messages: Vec<ChatMessage>,
    pub cancel: CancelToken,
}

/// 搭档调用所依赖的环境。
pub struct AgentToolContext<'a> {
    pub registry: &'a AgentRegistry,
    /// 主代理本轮的中断标记——等待中的 `agentoutput` 按 Esc 结束。
    pub cancel: &'a CancelToken,
    /// Ctrl+B 闩锁的持有者：用户一按，等待中的 `agentoutput` 就结束，代理继续跑
    /// （沿用 `bashwait` 的规则）。
    pub background: Option<&'a BackgroundRegistry>,
    /// 启动已结束代理的续跑。
    pub resume: &'a dyn Fn(Continuation),
}

/// 等待中的 `agentoutput` 多久看一次代理——顺带看主代理的中断标记和 Ctrl+B 闩锁。
const WAIT_POLL: Duration = Duration::from_millis(50);

/// `agentsend` 等一个刚被主代理停下的代理放开运行最多多久——被取消的循环一轮内
/// 返回，正在跑的命令则在杀进程的宽限期内结束。
const STOPPING_GRACE: Duration = Duration::from_secs(10);

/// 轮询退避的起点。
const INITIAL_POLL: Duration = Duration::from_millis(2);

/// 每次报告仍在工作的代理时追加的提示——无论只是看一眼，还是等满了时限。
const STILL_RUNNING_NOTE: &str = "[Still running — you are notified when it finishes; \
     agentoutput with `wait` waits for it.]";

/// 用户按 Ctrl+B 结束等待时追加的提示（`bashwait` 的同款）。
const WAIT_ENDED_NOTE: &str = "[The user ended this wait early; the agent keeps running \
     and you are notified when it finishes.]";

/// 报告里带上更早一次运行的通知时，先给出这句引子：那次运行在被报告的这次之前就
/// 结束了，而它的通知一直没送到主代理手里
/// （`docs/agents/agent-tools.md` *One notice per answer*）。
const EARLIER_RUN_NOTE: &str =
    "[Before this run it had ended an earlier one, whose notice had not reached you:]";

/// 有多次更早运行时的引子。
const EARLIER_RUNS_NOTE: &str = "[Before this run it had ended earlier ones, whose notices \
     had not reached you — oldest first:]";

/// 执行一次搭档调用（`docs/agents/agent-tools.md`）。`on_output` 把等待中的
/// `agentoutput` 观察到的调用流式送出，让运行中的单元格显示代理在做什么。
pub fn run_agent_tool(
    ctx: &AgentToolContext<'_>,
    call: &ToolCallRequest,
    on_output: &mut dyn FnMut(ToolProgress<'_>),
) -> ToolOutcome {
    match call.name.as_str() {
        zeroth_tools::AGENT_SEND_TOOL => zeroth_tools::parse_args::<AgentSendArgs>(&call.arguments)
            .map_or_else(ToolOutcome::error, |args| send(ctx, &args)),
        zeroth_tools::AGENT_OUTPUT_TOOL => {
            zeroth_tools::parse_args::<AgentOutputArgs>(&call.arguments)
                .map_or_else(ToolOutcome::error, |args| output(ctx, &args, on_output))
        }
        zeroth_tools::AGENT_KILL_TOOL => zeroth_tools::parse_args::<AgentIdArgs>(&call.arguments)
            .map_or_else(ToolOutcome::error, |args| kill(ctx, args.id())),
        zeroth_tools::AGENT_LIST_TOOL => {
            ToolOutcome::ok(crate::agents::list_report(&ctx.registry.snapshots()))
        }
        other => ToolOutcome::error(format!("unknown tool: {other}")),
    }
}

/// 睡一小会儿再翻倍，但不超过 [`WAIT_POLL`]。
fn back_off(poll: &mut Duration) {
    std::thread::sleep(*poll);
    *poll = (*poll * 2).min(WAIT_POLL);
}

/// `agentsend`：投进运行中代理的队列，或交给已结束代理续跑——由注册表决定是哪
/// 一种，因为只有它知道循环是否还在跑。
fn send(ctx: &AgentToolContext<'_>, args: &AgentSendArgs) -> ToolOutcome {
    let id = args.id();
    if args.message.trim().is_empty() {
        return ToolOutcome::error(
            "`message` is empty — say what the agent should do next.".to_string(),
        );
    }
    let deadline = Instant::now() + STOPPING_GRACE;
    let mut poll = INITIAL_POLL;
    loop {
        match ctx.registry.resume(id, &args.message) {
            crate::agents::Resume::Queued => {
                return ToolOutcome::ok(format!(
                    "Sent to agent {id}: it reads your message after its current step. You \
                     will be notified with its response when it finishes."
                ));
            }
            crate::agents::Resume::Continue {
                messages,
                cancel,
                agent_type,
            } => {
                (ctx.resume)(Continuation {
                    id: id.to_string(),
                    agent_type,
                    messages,
                    cancel,
                });
                return ToolOutcome::ok(format!(
                    "Agent {id} resumed with your message and is working in the background. \
                     You will be notified with its response when it finishes."
                ));
            }
            crate::agents::Resume::StoppedByUser => {
                return ToolOutcome::error(format!(
                    "Agent {id} was stopped by the user and cannot be resumed — launch a new \
                     agent if the task still needs doing."
                ));
            }
            crate::agents::Resume::Unknown => return unknown_agent(ctx.registry, id),
            crate::agents::Resume::Stopping => {
                // 它还在收尾：稍等重试，除非本轮已被中断或宽限期用尽。
                if ctx.cancel.is_cancelled() || Instant::now() >= deadline {
                    return ToolOutcome::error(format!(
                        "Agent {id} is still stopping — send the message again in a moment."
                    ));
                }
                back_off(&mut poll);
            }
        }
    }
}

/// `agentoutput`：立即给出报告；若带了 `wait` 且代理仍在跑，则等它结束、等超时、
/// 等主代理被中断，或等用户按 Ctrl+B。等待会向注册表**登记**，所以它看到的结束
/// 就由这里报告，不会再被通知一遍（`docs/agents/agent-tools.md` *One notice per
/// answer*）。
fn output(
    ctx: &AgentToolContext<'_>,
    args: &AgentOutputArgs,
    on_output: &mut dyn FnMut(ToolProgress<'_>),
) -> ToolOutcome {
    let id = args.id();
    let Some(snapshot) = ctx.registry.snapshot(id) else {
        return unknown_agent(ctx.registry, id);
    };
    let wait = Duration::from_millis(args.wait_ms());
    if wait.is_zero() || snapshot.state != AgentState::Running {
        return reported(ctx, &snapshot, false);
    }
    if !ctx.registry.begin_wait(id) {
        return unknown_agent(ctx.registry, id);
    }
    // 开始等待之前按下的 Ctrl+B 不属于任何等待——`bash` 运行器的规则
    // （docs/tools/background.md）。
    if let Some(background) = ctx.background {
        background.clear_background_request();
    }
    let ended_by_user = watch(ctx, id, &snapshot, wait, on_output);
    // 被取消的调用不向主代理交付任何东西，因此通知仍然欠着。
    let reporting = !ctx.cancel.is_cancelled();
    let Some(snapshot) = ctx.registry.end_wait(id, reporting) else {
        return unknown_agent(ctx.registry, id);
    };
    if !reporting {
        return ToolOutcome::ok(report(&snapshot, ended_by_user));
    }
    reported(ctx, &snapshot, ended_by_user)
}

/// 盯着代理直到它停下、等待超时、主代理被中断或用户按下 Ctrl+B；返回后者是否发生。
///
/// 等待开始**之前**代理做过的事属于报告；单元格只流式显示被观察期间它新发起、
/// 新说出、新读到的内容。
fn watch(
    ctx: &AgentToolContext<'_>,
    id: &str,
    snapshot: &crate::agents::AgentSnapshot,
    wait: Duration,
    on_output: &mut dyn FnMut(ToolProgress<'_>),
) -> bool {
    let deadline = Instant::now() + wait;
    let mut cursor = crate::agents::ProgressCursor::at(snapshot);
    let mut poll = INITIAL_POLL;
    while let Some(progress) = ctx.registry.progress(id, &mut cursor) {
        // 距上次查看以来的动作，一行一条，按发生顺序——运行中的单元格逐行跟进
        // （docs/agents/agent-progress.md）。
        for line in &progress.lines {
            on_output(ToolProgress::Screen {
                settled: &format!("{line}\n"),
                live: "",
            });
        }
        if !progress.running || ctx.cancel.is_cancelled() || Instant::now() >= deadline {
            return false;
        }
        if ctx
            .background
            .is_some_and(BackgroundRegistry::take_background_request)
        {
            return true;
        }
        back_off(&mut poll);
    }
    false
}

/// 交付报告——对已结束的代理还要告知注册表，好让说出同一件事的完成通知被取消或
/// 撤回（`docs/agents/agent-tools.md` *One notice per answer*）。等待中亲眼看到
/// 结束的已由登记标记为已读；这里补上它刚错过的、以及在主代理查看之前就落地的。
/// 仍未被读走的更早运行通知会从注册表取回，作为更早的回答跟在报告后面。
fn reported(
    ctx: &AgentToolContext<'_>,
    snapshot: &crate::agents::AgentSnapshot,
    ended_by_user: bool,
) -> ToolOutcome {
    let earlier = match snapshot.state {
        AgentState::Running => Vec::new(),
        _ => ctx
            .registry
            .report_settled(&snapshot.id, snapshot.run, ctx.background),
    };
    let mut text = report(snapshot, ended_by_user);
    if !earlier.is_empty() {
        text.push_str("\n\n");
        text.push_str(if earlier.len() == 1 {
            EARLIER_RUN_NOTE
        } else {
            EARLIER_RUNS_NOTE
        });
        text.push('\n');
        text.push_str(&earlier.join("\n\n"));
    }
    ToolOutcome::ok(text)
}

/// `agentoutput` 的结果：报告本身，外加——代理仍在工作时——一句说明它还在跑以及
/// 怎么等它。每次查看都要带上这句：曾经有模型只看一眼、没带 `wait`，就告诉用户
/// 代理已经停了。`ended_by_user` 把提示换成“用户结束了这次等待”的版本。
fn report(snapshot: &crate::agents::AgentSnapshot, ended_by_user: bool) -> String {
    let mut text = crate::agents::output_report(snapshot);
    if snapshot.state != AgentState::Running {
        return text;
    }
    text.push_str("\n\n");
    text.push_str(if ended_by_user {
        WAIT_ENDED_NOTE
    } else {
        STILL_RUNNING_NOTE
    });
    text
}

/// `agentkill`：主代理叫停，结果就是代理的报告与它走到哪一步。已经结束的保持原样。
/// 叫停也会清板：两种结果都说明运行已结束，所以仍在宣称“用户启动了这次运行”的
/// 提示要撤回（[`AgentRegistry::stop`]）。
fn kill(ctx: &AgentToolContext<'_>, id: &str) -> ToolOutcome {
    let Some(stop) = ctx.registry.stop(id, ctx.background) else {
        return unknown_agent(ctx.registry, id);
    };
    let Some(snapshot) = ctx.registry.snapshot(id) else {
        return unknown_agent(ctx.registry, id);
    };
    if !stop.was_live {
        return ToolOutcome::ok(format!(
            "Agent {id} is not running — nothing was stopped.\n{}",
            snapshot.frame()
        ));
    }
    ToolOutcome::ok(crate::agents::output_report(&snapshot))
}

/// 没有任何代理回应这个 id 时的错误——顺带列出确实存在的代理，让丢了线索的模型
/// （经过 `/compact` 或 `/resume`）能找回来而不是瞎猜（`bashwait` 的规则）。
fn unknown_agent(registry: &AgentRegistry, id: &str) -> ToolOutcome {
    let head = format!(
        "No agent {id} here — agents end with /clear or a restart, and only the {} most \
         recently finished are kept.",
        crate::agents::AGENT_RETAINED_MAX
    );
    let known: Vec<String> = registry
        .snapshots()
        .into_iter()
        .map(|snapshot| match snapshot.description.as_str() {
            "" => snapshot.id,
            description => format!("{} ({description})", snapshot.id),
        })
        .collect();
    if known.is_empty() {
        return ToolOutcome::error(format!("{head} No agents in this session."));
    }
    ToolOutcome::error(format!("{head} Agents: {}.", known.join(", ")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::{AgentEvent, GENERAL_PURPOSE};
    use crate::stream::StreamEvent;
    use std::cell::RefCell;
    use tokio::sync::mpsc::UnboundedReceiver;

    fn registry() -> (AgentRegistry, UnboundedReceiver<AgentEvent>) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        (AgentRegistry::new(tx), rx)
    }

    fn drain(rx: &mut UnboundedReceiver<AgentEvent>) -> Vec<AgentEvent> {
        let mut events = Vec::new();
        while let Ok(event) = rx.try_recv() {
            events.push(event);
        }
        events
    }

    fn call(name: &str, arguments: serde_json::Value) -> ToolCallRequest {
        ToolCallRequest {
            id: "c1".into(),
            name: name.into(),
            arguments: arguments.to_string(),
        }
    }

    /// 一次搭档调用的完整产物：结局、启动器收到的续跑、流式送出的行。
    struct Invocation {
        outcome: ToolOutcome,
        started: Vec<Continuation>,
        streamed: Vec<String>,
    }

    /// 用记录型启动器执行 `call`。
    fn invoke(
        registry: &AgentRegistry,
        cancel: &CancelToken,
        background: Option<&BackgroundRegistry>,
        call: &ToolCallRequest,
    ) -> Invocation {
        let started = RefCell::new(Vec::new());
        let resume = |continuation: Continuation| started.borrow_mut().push(continuation);
        let ctx = AgentToolContext {
            registry,
            cancel,
            background,
            resume: &resume,
        };
        let mut streamed = Vec::new();
        let outcome = run_agent_tool(&ctx, call, &mut |progress| {
            if let ToolProgress::Screen { settled, .. } = progress {
                streamed.push(settled.to_string());
            }
        });
        Invocation {
            outcome,
            started: started.into_inner(),
            streamed,
        }
    }

    /// 在临时目录里起一个背景注册表。
    fn background() -> BackgroundRegistry {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        BackgroundRegistry::new(tx, std::env::temp_dir())
    }

    #[test]
    fn agentsend_queues_into_a_running_agent() {
        let (registry, _rx) = registry();
        let (id, _cancel) = registry.register_agent(GENERAL_PURPOSE, "Fetch profile", "p");
        let sent = invoke(
            &registry,
            &CancelToken::new(),
            None,
            &call(
                zeroth_tools::AGENT_SEND_TOOL,
                serde_json::json!({"agent_id": id, "message": "also check gists"}),
            ),
        );
        assert!(sent.outcome.ok, "{}", sent.outcome.output);
        assert!(sent.outcome.output.contains(&id), "{}", sent.outcome.output);
        assert!(
            sent.outcome.output.contains("current step"),
            "{}",
            sent.outcome.output
        );
        assert!(sent.started.is_empty(), "a running agent needs no new run");
        assert_eq!(registry.take_pending_inputs(&id), ["also check gists"]);
    }

    #[test]
    fn agentsend_resumes_a_settled_agent_through_the_launcher() {
        // 这个功能存在的理由：结束的代理保留上下文，消息让它接着干。
        let (registry, _rx) = registry();
        let (id, _cancel) = registry.register_agent("explore", "Fetch profile", "p");
        registry.finish(&id, Ok("done".into()), vec![ChatMessage::user("p")]);
        let sent = invoke(
            &registry,
            &CancelToken::new(),
            None,
            &call(
                zeroth_tools::AGENT_SEND_TOOL,
                serde_json::json!({"agent_id": id, "message": "now list the repos"}),
            ),
        );
        assert!(sent.outcome.ok, "{}", sent.outcome.output);
        assert!(
            sent.outcome.output.contains("resumed"),
            "{}",
            sent.outcome.output
        );
        assert!(
            sent.outcome.output.contains("notified"),
            "{}",
            sent.outcome.output
        );
        let [continuation] = sent.started.as_slice() else {
            panic!("one continuation started: {:?}", sent.started);
        };
        assert_eq!(continuation.id, id);
        assert_eq!(continuation.agent_type, "explore");
        assert_eq!(continuation.messages, [ChatMessage::user("p")]);
        assert_eq!(registry.take_pending_inputs(&id), ["now list the repos"]);
    }

    #[test]
    fn agentsend_refuses_an_agent_the_user_stopped() {
        let (registry, _rx) = registry();
        let (id, _cancel) = registry.register_agent(GENERAL_PURPOSE, "d", "p");
        let _ = registry.kill(&id);
        registry.finish(&id, Err("stopped".into()), vec![ChatMessage::user("p")]);
        let sent = invoke(
            &registry,
            &CancelToken::new(),
            None,
            &call(
                zeroth_tools::AGENT_SEND_TOOL,
                serde_json::json!({"agent_id": id, "message": "go on"}),
            ),
        );
        assert!(!sent.outcome.ok);
        assert!(
            sent.outcome.output.contains("stopped by the user"),
            "{}",
            sent.outcome.output
        );
        assert!(sent.started.is_empty());
    }

    #[test]
    fn agentsend_waits_for_a_stopping_agent_to_let_go() {
        // 一条消息里先 kill 再 send：停止落地，代理线程要过一会儿才返回，send 等它
        // 返回后再续跑。
        let (registry, _rx) = registry();
        let (id, _cancel) = registry.register_agent(GENERAL_PURPOSE, "d", "p");
        let _ = registry.stop(&id, None);
        let finisher = {
            let registry = registry.clone();
            let id = id.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(60));
                registry.finish(&id, Err("stopped".into()), vec![ChatMessage::user("p")]);
            })
        };
        let sent = invoke(
            &registry,
            &CancelToken::new(),
            None,
            &call(
                zeroth_tools::AGENT_SEND_TOOL,
                serde_json::json!({"agent_id": id, "message": "do this instead"}),
            ),
        );
        finisher.join().unwrap();
        assert!(sent.outcome.ok, "{}", sent.outcome.output);
        assert_eq!(sent.started.len(), 1);
    }

    #[test]
    fn a_call_naming_no_agent_here_lists_the_ones_that_are() {
        let (registry, _rx) = registry();
        let (id, _cancel) = registry.register_agent(GENERAL_PURPOSE, "Fetch profile", "p");
        for name in [
            zeroth_tools::AGENT_SEND_TOOL,
            zeroth_tools::AGENT_OUTPUT_TOOL,
            zeroth_tools::AGENT_KILL_TOOL,
        ] {
            let sent = invoke(
                &registry,
                &CancelToken::new(),
                None,
                &call(
                    name,
                    serde_json::json!({"agent_id": "a000nope0", "message": "hi"}),
                ),
            );
            assert!(!sent.outcome.ok, "{name}");
            assert!(
                sent.outcome.output.contains("a000nope0"),
                "{name}: {}",
                sent.outcome.output
            );
            assert!(
                sent.outcome.output.contains(&id) && sent.outcome.output.contains("Fetch profile"),
                "{name} names the real agents: {}",
                sent.outcome.output
            );
        }
    }

    #[test]
    fn an_empty_message_sends_nothing() {
        let (registry, _rx) = registry();
        let (id, _cancel) = registry.register_agent(GENERAL_PURPOSE, "d", "p");
        let sent = invoke(
            &registry,
            &CancelToken::new(),
            None,
            &call(
                zeroth_tools::AGENT_SEND_TOOL,
                serde_json::json!({"agent_id": id, "message": "  "}),
            ),
        );
        assert!(!sent.outcome.ok);
        assert!(registry.take_pending_inputs(&id).is_empty());
    }

    #[test]
    fn agentoutput_reports_progress_at_once_by_default() {
        let (registry, _rx) = registry();
        let (id, _cancel) = registry.register_agent(GENERAL_PURPOSE, "Fetch profile", "p");
        registry.record_call(&id, "Bash(curl -s https://api.github.com/users/devuser)");
        let started = Instant::now();
        let looked = invoke(
            &registry,
            &CancelToken::new(),
            None,
            &call(
                zeroth_tools::AGENT_OUTPUT_TOOL,
                serde_json::json!({"agent_id": id}),
            ),
        );
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "no wait asked for"
        );
        assert!(looked.outcome.ok, "{}", looked.outcome.output);
        // 看一个运行中的代理，要说明它还在跑、以及怎么等它——曾有模型只看一眼、
        // 没带 `wait`，就告诉用户代理已经停了。
        assert_eq!(
            looked.outcome.output,
            format!(
                "{}\n\n{STILL_RUNNING_NOTE}",
                crate::agents::output_report(&registry.snapshot(&id).unwrap())
            )
        );
        // 已结束的代理，报告就是全部。
        registry.finish(&id, Ok("done".into()), Vec::new());
        let settled = invoke(
            &registry,
            &CancelToken::new(),
            None,
            &call(
                zeroth_tools::AGENT_OUTPUT_TOOL,
                serde_json::json!({"agent_id": id}),
            ),
        );
        assert_eq!(
            settled.outcome.output,
            crate::agents::output_report(&registry.snapshot(&id).unwrap())
        );
    }

    #[test]
    fn a_waiting_agentoutput_reports_the_settle_and_owes_no_notice() {
        let (registry, mut rx) = registry();
        let (id, _cancel) = registry.register_agent(GENERAL_PURPOSE, "Fetch profile", "p");
        registry.record_call(&id, "Bash(curl one)");
        let worker = {
            let registry = registry.clone();
            let id = id.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(80));
                registry.record_call(&id, "Bash(curl two\n  --silent)");
                std::thread::sleep(Duration::from_millis(80));
                registry.settle(
                    &id,
                    Ok("It has 12 repos.".into()),
                    Vec::new(),
                    Some(StreamEvent::StreamDone),
                );
            })
        };
        let waited = invoke(
            &registry,
            &CancelToken::new(),
            None,
            &call(
                zeroth_tools::AGENT_OUTPUT_TOOL,
                serde_json::json!({"agent_id": id, "wait": 30}),
            ),
        );
        worker.join().unwrap();
        assert!(waited.outcome.ok, "{}", waited.outcome.output);
        assert!(
            waited.outcome.output.starts_with("Done (agent"),
            "{}",
            waited.outcome.output
        );
        assert!(
            waited.outcome.output.ends_with("It has 12 repos."),
            "{}",
            waited.outcome.output
        );
        assert_eq!(
            waited.streamed,
            ["Bash(curl two --silent)\n"],
            "each call streams once, on one line, as it starts — the ones before \
             the wait are the report's, never shown as new"
        );
        assert_eq!(
            drain(&mut rx),
            [AgentEvent::Settled {
                id,
                event: StreamEvent::StreamDone,
                observed: true,
                run: 0,
            }],
            "the report was the notice"
        );
    }

    #[test]
    fn agentoutput_hands_the_lead_what_the_agent_said_on_its_way() {
        // docs/agents/agent-progress.md：主代理读到的是代理自己讲述的进展，而不只是
        // 它调用了什么。
        let (registry, _rx) = registry();
        let (id, _cancel) = registry.register_agent(GENERAL_PURPOSE, "Fetch profile", "p");
        registry.record_update(&id, "I'll start with the profile.");
        registry.record_call(&id, "Bash(curl -s https://api.github.com/users/devuser)");
        registry.record_update(&id, "It lists 42 public repos.");
        let looked = invoke(
            &registry,
            &CancelToken::new(),
            None,
            &call(
                zeroth_tools::AGENT_OUTPUT_TOOL,
                serde_json::json!({"agent_id": id}),
            ),
        );
        assert!(looked.outcome.ok, "{}", looked.outcome.output);
        let lines: Vec<&str> = looked.outcome.output.lines().collect();
        assert_eq!(
            lines[1..4],
            [
                "Agent: I'll start with the profile.",
                "Bash(curl -s https://api.github.com/users/devuser)",
                "Agent: It lists 42 public repos.",
            ],
            "{}",
            looked.outcome.output
        );
    }

    #[test]
    fn a_waiting_agentoutput_streams_the_agents_updates_among_its_calls() {
        let (registry, _rx) = registry();
        let (id, _cancel) = registry.register_agent(GENERAL_PURPOSE, "Fetch profile", "p");
        registry.record_update(&id, "I'll start with the profile.");
        registry.record_call(&id, "Bash(curl one)");
        let worker = {
            let registry = registry.clone();
            let id = id.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(80));
                registry.record_update(&id, "Found the profile.\n\nNow the repositories.");
                registry.record_call(&id, "Bash(curl two)");
                // 被观察期间读到的消息也算它做过的事：循环会取走它，转发器把公告
                // 一并转出。
                assert!(registry.queue_input(&id, "also the stars"));
                let _ = registry.take_pending_inputs(&id);
                registry.announce_read(&id);
                std::thread::sleep(Duration::from_millis(80));
                registry.settle(
                    &id,
                    Ok("It has 12 repos.".into()),
                    Vec::new(),
                    Some(StreamEvent::StreamDone),
                );
            })
        };
        let waited = invoke(
            &registry,
            &CancelToken::new(),
            None,
            &call(
                zeroth_tools::AGENT_OUTPUT_TOOL,
                serde_json::json!({"agent_id": id, "wait": 30}),
            ),
        );
        worker.join().unwrap();
        assert_eq!(
            waited.streamed,
            [
                "Agent: Found the profile. Now the repositories.\n",
                "Bash(curl two)\n",
                "— message received —\n"
            ],
            "what the agent says, starts and reads while watched streams in \
             its place, one line each — what it did before the wait is the \
             report's"
        );
        assert!(
            waited.outcome.output.contains(
                "Agent: I'll start with the profile.\nBash(curl one)\n\
                 Agent: Found the profile.\n  Now the repositories.\nBash(curl two)\n\
                 — message received —\n"
            ),
            "{}",
            waited.outcome.output
        );
    }

    /// 一个完成通知发出去却没人看到的代理——等待刚错过的结束，或在主代理查看之前
    /// 就落地的结束。
    fn settled_unobserved() -> (AgentRegistry, String, BackgroundRegistry) {
        let (registry, _rx) = registry();
        let (id, _cancel) = registry.register_agent(GENERAL_PURPOSE, "d", "p");
        registry.settle(
            &id,
            Ok("It has 12 repos.".into()),
            vec![ChatMessage::user("p")],
            Some(StreamEvent::StreamDone),
        );
        let background = background();
        (registry, id, background)
    }

    #[test]
    fn a_report_that_beats_the_notice_cancels_it() {
        // 结束刚好在等待登记之前落地，于是通知发出去没人看到；报告把答案交给主
        // 代理，循环此后就不能再发任何东西
        // （docs/agents/agent-tools.md *One notice per answer*）。
        let (registry, id, background) = settled_unobserved();
        let looked = invoke(
            &registry,
            &CancelToken::new(),
            Some(&background),
            &call(
                zeroth_tools::AGENT_OUTPUT_TOOL,
                serde_json::json!({"agent_id": id, "wait": 60}),
            ),
        );
        assert!(
            looked.outcome.output.ends_with("It has 12 repos."),
            "{}",
            looked.outcome.output
        );
        assert_eq!(
            registry.post_notice(&id, 0, &background, Some("note".into())),
            crate::agents::NoticePost::Covered
        );
        assert!(background.take_pending_notices().is_empty());
    }

    #[test]
    fn a_report_takes_back_a_notice_the_lead_has_not_read() {
        let (registry, id, background) = settled_unobserved();
        let crate::agents::NoticePost::Posted(Some(seq)) =
            registry.post_notice(&id, 0, &background, Some("note".into()))
        else {
            panic!("the settle owed a notice");
        };
        let looked = invoke(
            &registry,
            &CancelToken::new(),
            Some(&background),
            &call(
                zeroth_tools::AGENT_OUTPUT_TOOL,
                serde_json::json!({"agent_id": id}),
            ),
        );
        assert!(
            looked.outcome.output.ends_with("It has 12 repos."),
            "{}",
            looked.outcome.output
        );
        assert!(
            background.take_pending_notices().is_empty(),
            "off the board"
        );
        assert!(background.take_retracted(seq), "and its cell is not owed");
    }

    /// 一个失败的代理，在主代理轮次进行中被用户用 “continue with React” 拉回来——
    /// “它又在跑了”的通知已发出但未被读走。
    fn resumed_by_user() -> (AgentRegistry, String, BackgroundRegistry, u64) {
        let (registry, _rx) = registry();
        let (id, _cancel) = registry.register_agent(GENERAL_PURPOSE, "d", "p");
        registry.finish(&id, Err("refused".into()), vec![ChatMessage::user("p")]);
        let background = background();
        let _ = registry.begin_continuation(&id).expect("settled");
        registry.note_user_message(&id, "continue with React");
        let seq = registry
            .post_resume_notice(&id, &background, "running again".into())
            .expect("the run is going");
        (registry, id, background, seq)
    }

    #[test]
    fn a_look_at_the_resumed_runs_end_takes_back_the_note_that_it_runs() {
        // 续跑结束，而主代理在循环处理结束事件之前就看一眼：报告把答案交给它，
        // 于是“代理又在跑”的通知绝不能随后送到
        // （docs/agents/agent-tools.md *A resume is news when it starts*）。
        let (registry, id, background, seq) = resumed_by_user();
        registry.settle(
            &id,
            Ok("Frontend created.".into()),
            vec![ChatMessage::user("p")],
            Some(StreamEvent::StreamDone),
        );
        let looked = invoke(
            &registry,
            &CancelToken::new(),
            Some(&background),
            &call(
                zeroth_tools::AGENT_OUTPUT_TOOL,
                serde_json::json!({"agent_id": id}),
            ),
        );
        assert!(
            looked.outcome.output.ends_with("Frontend created."),
            "{}",
            looked.outcome.output
        );
        assert!(background.take_pending_notices().is_empty());
        assert!(background.take_retracted(seq), "and its cell is not owed");
        assert_eq!(
            registry.post_notice(&id, 1, &background, Some("note".into())),
            crate::agents::NoticePost::Covered
        );
    }

    #[test]
    fn agentkill_takes_back_the_note_that_the_user_resumed_the_run() {
        // 主代理在读到通知之前就叫停了代理：停止的报告就是这次运行的结束（里面
        // 标出了用户那条消息），而主代理自己发起的停止之后不会再有通知，所以
        // “又在跑了，会通知你”绝不能随后送到（docs/agents/agent-tools.md）。
        let (registry, id, background, seq) = resumed_by_user();
        let killed = invoke(
            &registry,
            &CancelToken::new(),
            Some(&background),
            &call(
                zeroth_tools::AGENT_KILL_TOOL,
                serde_json::json!({"agent_id": id}),
            ),
        );
        assert!(
            killed.outcome.output.starts_with("Stopped (agent"),
            "{}",
            killed.outcome.output
        );
        assert!(
            killed
                .outcome
                .output
                .contains("— message from the user: continue with React —"),
            "{}",
            killed.outcome.output
        );
        assert!(background.take_pending_notices().is_empty());
        assert!(background.take_retracted(seq), "and its cell is not owed");
    }

    #[test]
    fn agentkill_of_a_resumed_agent_already_done_takes_back_its_note() {
        // 续跑在主代理读到通知之前就结束了：kill 什么也没停，报告说代理已完成，
        // 于是“它又在跑”的通知不能跟在后面（docs/agents/agent-tools.md）。
        let (registry, id, background, seq) = resumed_by_user();
        registry.finish(
            &id,
            Ok("Frontend created.".into()),
            vec![ChatMessage::user("p")],
        );
        let killed = invoke(
            &registry,
            &CancelToken::new(),
            Some(&background),
            &call(
                zeroth_tools::AGENT_KILL_TOOL,
                serde_json::json!({"agent_id": id}),
            ),
        );
        assert!(
            killed.outcome.output.contains("is not running"),
            "{}",
            killed.outcome.output
        );
        assert!(background.take_pending_notices().is_empty());
        assert!(background.take_retracted(seq), "and its cell is not owed");
    }

    #[test]
    fn a_report_carries_an_earlier_runs_unread_answer_after_its_own() {
        // 报告覆盖的是最近一次运行；它之前那次结束得没人读，于是那份通知——已从
        // 板上取下——作为更早的回答跟在报告之后，而不是像从前那样被丢掉
        // （docs/agents/agent-tools.md *One notice per answer*）。
        let (registry, _rx) = registry();
        let (id, _cancel) = registry.register_agent(GENERAL_PURPOSE, "Create the frontend", "p");
        let background = background();
        registry.settle(
            &id,
            Ok("Frontend created.".into()),
            vec![ChatMessage::user("p")],
            Some(StreamEvent::StreamDone),
        );
        let earlier = "[background agent] Agent \"Create the frontend\" completed.\n\
                       Final response:\nFrontend created.";
        let crate::agents::NoticePost::Posted(Some(seq)) =
            registry.post_notice(&id, 0, &background, Some(earlier.into()))
        else {
            panic!("the first run owed a notice");
        };
        let _ = registry.begin_continuation(&id).expect("settled");
        registry.settle(
            &id,
            Ok("Added tests.".into()),
            vec![ChatMessage::user("p")],
            Some(StreamEvent::StreamDone),
        );
        let looked = invoke(
            &registry,
            &CancelToken::new(),
            Some(&background),
            &call(
                zeroth_tools::AGENT_OUTPUT_TOOL,
                serde_json::json!({"agent_id": id}),
            ),
        );
        let output = &looked.outcome.output;
        let own = output
            .find("Final response:\nAdded tests.")
            .unwrap_or_else(|| panic!("the report's own answer: {output}"));
        let lead_in = output
            .find(EARLIER_RUN_NOTE)
            .unwrap_or_else(|| panic!("the earlier answer is introduced: {output}"));
        let carried = output
            .find(earlier)
            .unwrap_or_else(|| panic!("the earlier answer is carried: {output}"));
        assert!(own < lead_in && lead_in < carried, "{output}");
        assert!(background.take_pending_notices().is_empty());
        assert!(background.take_retracted(seq), "and its cell is not owed");
    }

    #[test]
    fn a_running_agents_report_cancels_no_notice() {
        let (registry, _rx) = registry();
        let (id, _cancel) = registry.register_agent(GENERAL_PURPOSE, "d", "p");
        let background = background();
        let _ = invoke(
            &registry,
            &CancelToken::new(),
            Some(&background),
            &call(
                zeroth_tools::AGENT_OUTPUT_TOOL,
                serde_json::json!({"agent_id": id}),
            ),
        );
        registry.settle(
            &id,
            Ok("later".into()),
            vec![ChatMessage::user("p")],
            Some(StreamEvent::StreamDone),
        );
        assert!(
            matches!(
                registry.post_notice(&id, 0, &background, Some("note".into())),
                crate::agents::NoticePost::Posted(Some(_))
            ),
            "the answer it did not report is still noticed"
        );
    }

    #[test]
    fn ctrl_b_ends_a_wait_with_the_agent_running_on() {
        let (registry, _rx) = registry();
        let (id, _cancel) = registry.register_agent(GENERAL_PURPOSE, "d", "p");
        let (bg_tx, _bg_rx) = tokio::sync::mpsc::unbounded_channel();
        let dir = std::env::temp_dir().join("zeroth-agent-tools-test");
        let background = BackgroundRegistry::new(bg_tx, dir);
        let latch = background.clone();
        let presser = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(80));
            latch.request_background();
        });
        let started = Instant::now();
        let waited = invoke(
            &registry,
            &CancelToken::new(),
            Some(&background),
            &call(
                zeroth_tools::AGENT_OUTPUT_TOOL,
                serde_json::json!({"agent_id": id, "wait": 600}),
            ),
        );
        presser.join().unwrap();
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the key ended it"
        );
        assert!(waited.outcome.ok, "{}", waited.outcome.output);
        assert!(
            waited.outcome.output.starts_with("Running (agent"),
            "{}",
            waited.outcome.output
        );
        assert!(
            waited.outcome.output.contains("ended this wait"),
            "{}",
            waited.outcome.output
        );
        assert!(!registry.is_done(&id), "the agent runs on");
    }

    #[test]
    fn a_cancelled_wait_leaves_the_completion_notice_owed() {
        let (registry, mut rx) = registry();
        let (id, _cancel) = registry.register_agent(GENERAL_PURPOSE, "d", "p");
        let cancel = CancelToken::new();
        cancel.cancel();
        let _ = invoke(
            &registry,
            &cancel,
            None,
            &call(
                zeroth_tools::AGENT_OUTPUT_TOOL,
                serde_json::json!({"agent_id": id, "wait": 600}),
            ),
        );
        registry.settle(
            &id,
            Ok("done".into()),
            Vec::new(),
            Some(StreamEvent::StreamDone),
        );
        assert_eq!(
            drain(&mut rx),
            [AgentEvent::Settled {
                id,
                event: StreamEvent::StreamDone,
                observed: false,
                run: 0,
            }]
        );
    }

    #[test]
    fn agentkill_stops_a_running_agent_and_reports_where_it_got_to() {
        let (registry, mut rx) = registry();
        let (id, agent_cancel) = registry.register_agent(GENERAL_PURPOSE, "Fetch profile", "p");
        registry.record_call(&id, "Bash(curl one)");
        let killed = invoke(
            &registry,
            &CancelToken::new(),
            None,
            &call(
                zeroth_tools::AGENT_KILL_TOOL,
                serde_json::json!({"agent_id": id}),
            ),
        );
        assert!(killed.outcome.ok, "{}", killed.outcome.output);
        assert!(agent_cancel.is_cancelled(), "its loop is cancelled");
        assert!(
            killed.outcome.output.starts_with("Stopped (agent"),
            "{}",
            killed.outcome.output
        );
        assert!(
            killed.outcome.output.contains("Bash(curl one)"),
            "{}",
            killed.outcome.output
        );
        assert!(
            killed.outcome.output.contains("agentsend resumes it"),
            "{}",
            killed.outcome.output
        );
        assert_eq!(drain(&mut rx), [AgentEvent::Stopped { id }]);
    }

    #[test]
    fn agentkill_on_a_settled_agent_stops_nothing() {
        let (registry, mut rx) = registry();
        let (id, _cancel) = registry.register_agent(GENERAL_PURPOSE, "d", "p");
        registry.finish(&id, Ok("done".into()), Vec::new());
        let killed = invoke(
            &registry,
            &CancelToken::new(),
            None,
            &call(
                zeroth_tools::AGENT_KILL_TOOL,
                serde_json::json!({"agent_id": id}),
            ),
        );
        assert!(killed.outcome.ok, "{}", killed.outcome.output);
        assert!(
            killed.outcome.output.contains("not running"),
            "{}",
            killed.outcome.output
        );
        assert!(drain(&mut rx).is_empty(), "nothing to tell the roster");
        assert!(matches!(
            registry.snapshot(&id).unwrap().state,
            AgentState::Done(_)
        ));
    }

    #[test]
    fn agentlist_names_every_agent() {
        let (registry, _rx) = registry();
        let (first, _c1) = registry.register_agent(GENERAL_PURPOSE, "Fetch profile", "p");
        let (second, _c2) = registry.register_agent("explore", "Search the repo", "p");
        let listed = invoke(
            &registry,
            &CancelToken::new(),
            None,
            &call(zeroth_tools::AGENT_LIST_TOOL, serde_json::json!({})),
        );
        assert!(listed.outcome.ok);
        assert_eq!(
            listed.outcome.output,
            crate::agents::list_report(&registry.snapshots())
        );
        assert!(listed.outcome.output.contains(&first) && listed.outcome.output.contains(&second));
    }
}
