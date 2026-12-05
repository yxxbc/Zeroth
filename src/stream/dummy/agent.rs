//! 让**子代理推流自己的会话**的那出离线演示。
//!
//! 其它脚本回合都只给*回复*通道产出一份 `Vec<StreamEvent>`（见
//! [`super::turns`]）。这一出还写**代理**通道：它拉起一个后台子代理，
//! 然后在自己独立的线程里、通过 [`AgentRegistry`] 演完那个代理的一整轮
//! ——先是思考阶段，再逐行推一张 markdown 表格——与
//! `llm::agent::run_agent` 的做法一致。
//!
//! 它存在的理由：代理**会话视图**此前完全没有离线覆盖——dummy 会宣告
//! 代理组，却从不推流任何成员，那个视图画的条带因此没有任何东西能驱动。
//! 两个被报告过的缺陷就住在这个空档里，这一轮演出把它们都覆盖到
//! （`scripts/smoke.sh` 第 95 阶段）：
//!
//! - **成形中的表格。** `StreamRender` 会整块扣住未闭合的表格，所以坏掉
//!   的条带只画出收尾边框，而正常的条带画的是整张网格。
//! - **并行 `write` 批次。** 文件工具走两段式结果
//!   （`StreamEvent::ToolAnswered`），而会话视图的提交分支没有列出它——
//!   单元格进了代理转录却没进回滚区，只有调整尺寸重建视图时才冒出来。

use std::thread;
use std::time::Duration;

use crate::agents::{AgentEvent, AgentRegistry, GENERAL_PURPOSE, RunRecorder};
use crate::permission::{PermissionDecision, PermissionGate, PermissionKind, PermissionRequest};

use super::super::{AgentCallDone, AgentSpec, CancelToken, StreamEvent};
use super::scenario::AgentStage;
use super::script::{handoff, reply_parts};
use super::turns::ScriptedCall;
use super::{CHUNK_DELAY, THINK_CHUNK_DELAY, TOOL_DELAY, nap};
use zeroth_model::demo::chunks;

/// 子代理的任务标签——名单行与会话视图的分隔线都用它。
const DEMO_DESCRIPTION: &str = "Stream a comparison table";

/// 启动它时用的 prompt（也就是它转录里的第一条用户消息）。
const DEMO_PROMPT: &str = "Compare four languages as a markdown table.";

/// 被拉起的代理在发出第一个事件前等多久：留出时间让用户走名单（↓）、
/// 打开会话视图（Enter），*然后*推流才开始。真子代理的第一个 token 本来
/// 也要花这么久。
const DEMO_PRE_ROLL: Duration = Duration::from_millis(1200);

/// 代理回答前“想”的内容——`● Thinking…` 块里每行一条 `⎿` 记录。
const DEMO_THOUGHT: &str = "The user wants a comparison table.\n\
     Four rows, and the grid is the case worth showing: its block is withheld \
     whole until it closes, so every row of it lives in the strip until then.";

/// 子代理**在同一批里**写下的两个文件——正是被报告的缺陷所在的场景：
/// `write` 走两段式结果（`StreamEvent::ToolAnswered`），而会话视图的提交
/// 分支没有列出它，单元格因此进了转录却没进回滚区，直到调整尺寸从历史
/// 重建视图才出现。
const DEMO_FILES: [(&str, &str); 2] = [
    (
        "notes/languages.md",
        "# Languages\n\nFour rows, one grid — see the table below.\n",
    ),
    (
        "notes/sources.md",
        "# Sources\n\nRelease years from each language's own documentation.\n",
    ),
];

/// 代理的回复——一张 GFM 表格，增量渲染器会**整块**扣到收尾行才放出来，
/// 后面再接一句，好让这个块在屏幕上真的闭合。
const DEMO_REPLY: &str = "\
| Language | Year | Paradigm | Typing |\n\
|----------|------|----------|--------|\n\
| Python | 1991 | Multi-paradigm | Dynamic |\n\
| Rust | 2010 | Multi-paradigm | Static |\n\
| Go | 2009 | Procedural | Static |\n\
| Ruby | 1995 | Object-oriented | Dynamic |\n\
\n\
Four rows, one grid.";

/// 主回合的旁白，沿用每个演示回复的两段式结构：启动前一段、空行、启动
/// 后一段。
const DEMO_NARRATION: &str = concat!(
    "Launching one background subagent that streams a table of its own. Press \
     **↓** to walk the roster below, then **Enter** on its row to open its \
     session — you'll watch the grid form there exactly as it does here.\n\n",
    "It is running now. Inside its session view the strip shows the whole \
     forming table, not just the row the block happens to end on: an agent's \
     commits withhold a table until it closes, so every row of it belongs in \
     the strip until then.\n\n",
    handoff!()
);

/// 演这出戏：旁白、拉起代理、在它自己的线程里往代理通道推流*它*的那一
/// 轮、给启动定案、收尾。
///
/// 代理是真的注册过的（[`AgentRegistry::register`]），所以它的 id 与取消
/// 令牌就是名单里的 `x` 和会话视图实际作用的那一份——与真后端拉起代理时
/// 的契约相同。
pub(in crate::stream) fn agent_stream_turn(stage: &AgentStage<'_>) {
    let (before, after) = reply_parts(DEMO_NARRATION);
    if !stream_text(&before, stage.tx, stage.cancel) {
        return;
    }
    let Some((id, agent_cancel)) = launch(
        stage,
        DEMO_DESCRIPTION,
        DEMO_PROMPT,
        /*background=*/ true,
    ) else {
        return;
    };
    spawn_agent_session(stage.agents.clone(), id.clone(), agent_cancel);
    let resolved = stage.tx.send(StreamEvent::AgentGroupDone {
        background: true,
        agents: vec![AgentCallDone {
            // 用真执行器的确认文本（dummy 后端的规矩：离线单元格装的是
            // 真实输出）。
            output: crate::llm::backend::agent_launch_text(&id, DEMO_DESCRIPTION),
            id,
            ok: true,
        }],
    });
    if resolved.is_err() {
        return;
    }
    if stream_text(&after, stage.tx, stage.cancel) {
        let _ = stage.tx.send(StreamEvent::StreamDone);
    }
}

/// 注册一个代理，并把它的批次宣告到回复通道上。通道已挂断时返回 `None`，
/// 调用方应直接收场。
fn launch(
    stage: &AgentStage<'_>,
    description: &str,
    prompt: &str,
    background: bool,
) -> Option<(String, CancelToken)> {
    let (id, cancel) = stage
        .agents
        .register_agent(GENERAL_PURPOSE, description, prompt);
    let spec = AgentSpec {
        id: id.clone(),
        description: description.to_string(),
        agent_type: GENERAL_PURPOSE.to_string(),
        prompt: prompt.to_string(),
        background,
        call_id: None,
        arguments: None,
    };
    stage
        .tx
        .send(StreamEvent::AgentBatch {
            background,
            agents: vec![spec],
        })
        .ok()?;
    Some((id, cancel))
}

/// 按真转发器的方式结束一次脚本运行：结束事件经
/// [`AgentRegistry::settle`] 发出，由它标上运行的名字——通知正是靠这个
/// 名字归属到某次运行。若先于 settle 直接发结束事件，这次结束就没有
/// 归属，循环折叠通知时会把它记到当时正在跑的那次运行上，重启之后就落到
/// 下一次去了。被停止先一步处理的运行，settle 时没有结束事件可发——停止
/// 已经给它的行定了案。
pub(in crate::stream) fn settle_scripted_run(
    registry: &AgentRegistry,
    id: &str,
    outcome: Result<String, String>,
    cancel: &CancelToken,
) {
    let end = if cancel.is_cancelled() {
        None
    } else {
        Some(StreamEvent::StreamDone)
    };
    registry.settle(id, outcome, Vec::new(), end);
}

/// 在代理通道上推流被拉起代理的那一轮：预滚、思考阶段、逐词表格，最后
/// 定案。
///
/// 独立线程、独立取消令牌——子代理本来就是这样：它比拉起它的那一轮活得
/// 久，名单上的 `x` 通过注册表发出的令牌停下它。
fn spawn_agent_session(registry: AgentRegistry, id: String, cancel: CancelToken) {
    thread::spawn(move || {
        nap(DEMO_PRE_ROLL, &cancel);
        let send = |event: StreamEvent, pause: Duration| -> bool {
            if cancel.is_cancelled() {
                return false;
            }
            registry.send(AgentEvent::Stream {
                id: id.clone(),
                event,
            });
            nap(pause, &cancel);
            !cancel.is_cancelled()
        };
        if !send(StreamEvent::ThinkingStart, THINK_CHUNK_DELAY) {
            return;
        }
        for piece in chunks(DEMO_THOUGHT) {
            if !send(StreamEvent::ThinkingChunk(piece), THINK_CHUNK_DELAY) {
                return;
            }
        }
        if !send(StreamEvent::ThinkingEnd, THINK_CHUNK_DELAY) {
            return;
        }
        // 两个 `write` 组成的**并行批次**：先整体宣告，还没轮到的那条在
        // 会话视图条带里显示 `⎿ Waiting…`，然后按顺序执行。每条都以
        // `ToolAnswered` 定案——文件工具的两段式结果——正是视图没能提交
        // 的那种事件。
        let calls: Vec<ScriptedCall> = DEMO_FILES
            .iter()
            .map(|&(path, content)| ScriptedCall::write(path, content))
            .collect();
        let announced = calls.iter().map(ScriptedCall::summary).collect();
        if !send(StreamEvent::ToolBatch(announced), TOOL_DELAY) {
            return;
        }
        for call in &calls {
            if !send(call.start(), TOOL_DELAY) || !send(call.end(), CHUNK_DELAY) {
                return;
            }
        }
        // 批次定案，也就是一个**回合边界**：真子代理的循环在这里把它
        // 干活期间用户敲进会话的内容取出来，折进下一次请求。在这里宣告
        // 这些输入，代理视图自己的轮中队列才能离线驱动——输入框上方那行
        // 会变成这份转录上的用户气泡。
        for text in registry.take_pending_inputs(&id) {
            if !send(StreamEvent::Steered { text }, CHUNK_DELAY) {
                return;
            }
        }
        for piece in chunks(DEMO_REPLY) {
            if !send(StreamEvent::Chunk(piece), CHUNK_DELAY) {
                return;
            }
        }
        // 关闭槽位，让名单的停止/清扫与后续续聊都看到一次已完成的运行，
        // 跟真后端等待循环留下的状态一致。
        settle_scripted_run(&registry, &id, Ok(DEMO_REPLY.to_string()), &cancel);
    });
}

/// 演示代理对**续聊**的回应——用户在它定案之后才送进会话的消息。故意
/// 写得很短：这趟离线往返要演的是机制（气泡、推流、代理自己转录上的
/// `Done for Ns` 回执），不是第二段演示回复。
const DEMO_CONTINUATION: &str = "\
Noted — a real subagent would rebuild the table with that row. This one is \
scripted, so it can only show you the shape: your message reached its \
conversation, and this reply is its next turn.";

/// 回答在演示代理**定案之后**送进它会话的聊天消息：在自己的线程里、跟
/// [`spawn_agent_session`] 演第一轮一样，往代理通道上推一小段续聊回合。
/// 它是 `LlmBackend::spawn_agent_chat` 续聊路径的离线半边，代理会话视图
/// 的聊天因此无需网络也能驱动。
pub(super) fn spawn_chat_continuation(registry: AgentRegistry, id: String, cancel: CancelToken) {
    thread::spawn(move || {
        nap(CHUNK_DELAY, &cancel);
        for piece in chunks(DEMO_CONTINUATION) {
            if cancel.is_cancelled() {
                return;
            }
            registry.send(AgentEvent::Stream {
                id: id.clone(),
                event: StreamEvent::Chunk(piece),
            });
            nap(CHUNK_DELAY, &cancel);
        }
        if cancel.is_cancelled() {
            return;
        }
        settle_scripted_run(&registry, &id, Ok(DEMO_CONTINUATION.to_string()), &cancel);
    });
}

/// 把 `text` 逐词推到回复通道上，节奏与脚本回放一致。接收端消失或回合被
/// 取消时返回 `false`，调用方安静收场。
fn stream_text(
    text: &str,
    tx: &tokio::sync::mpsc::UnboundedSender<StreamEvent>,
    cancel: &CancelToken,
) -> bool {
    for piece in chunks(text) {
        if cancel.is_cancelled() || tx.send(StreamEvent::Chunk(piece)).is_err() {
            return false;
        }
        nap(CHUNK_DELAY, cancel);
    }
    !cancel.is_cancelled()
}

// --- 会发问的子代理 ---------------------------------------------------------
//
// 被报告的缺陷，离线可复现：在手动模式下站在子代理的会话视图里，它的
// `bash` 请求弹在了*主代理*的 `● Agent(…)` / `⎿ Working…` 单元格上——
// 主条带那棵独苗代理树，而这个屏幕根本不显示它——而不是弹在它自己的
// `● Bash(ls -la)` / `⎿ Waiting…` 和批次兄弟之上。
//
// 三个细节让它复现，三者也都是真后端的形状：启动是**前台**的（后台组
// 立即定案，没有活的主代理单元格可遮）；调用在执行前先作为**并行批次**
// 宣告；请求在 `ToolStart` **之前**发出——审批接缝自己的顺序，被问到的
// 调用因此真的还显示着 `⎿ Waiting…`。

/// gated 演示的任务标签——名单行、会话视图分隔线，以及主代理那边活着的
/// `● Agent({description})` 单元格都用它。
const GATED_DESCRIPTION: &str = "Run ls -la via subagent";

/// 启动它时用的 prompt（它转录里的第一条用户消息）。
const GATED_PROMPT: &str = "Run `ls -la` and `pwd`, then report what you saw.";

/// 它的并行批次：两条命令一起宣告，逐条发问。
const GATED_COMMANDS: [(&str, &str); 2] = [
    (
        "ls -la",
        "total 12\ndrwxr-xr-x  3 user user 4096 Jan  1 00:00 .\n\
         -rw-r--r--  1 user user   42 Jan  1 00:00 notes.md",
    ),
    ("pwd", "/home/user/repo"),
];

/// 前台组运行期间启动方轮询注册表的间隔——`llm::backend` 自己的等待节奏。
const GATED_WAIT_POLL: Duration = Duration::from_millis(30);

/// 这个代理在发出第一次请求前等多久。故意比 [`DEMO_PRE_ROLL`] 长：用户
/// 必须赶在第一个提示弹出*之前*到达会话视图，而提示是模态的——太早弹出
/// 会吞掉 ↓ ↓ Enter 这一串操作，并在那次 Enter 上替自己作答。
const GATED_PRE_ROLL: Duration = Duration::from_millis(3500);

/// 批次定案后代理的回答。
const GATED_REPLY: &str = "One directory, one file, and the working directory \
     is `/home/user/repo`. Both commands went through the permission prompt \
     first — inside this session view it asks about **my** call, not the cell \
     that launched me.";

/// 主回合的旁白，两段式结构同前。
const GATED_NARRATION: &str = concat!(
    "Launching one **foreground** subagent that runs a parallel `bash` batch. \
     In manual mode each of its commands asks first. Press **↓** to walk the \
     roster below, then **Enter** on its row to open its session — the prompt \
     that opens there is about *its* call.\n\n",
    "That is the point of the context cells above a prompt: they are the \
     conversation on screen. In the main view you see the lead's `Agent(…)` \
     cell; inside the agent's own session you see its `Bash(…)` cell over each \
     waiting sibling of the batch.\n\n",
    handoff!()
);

/// 演 gated 演示：旁白、拉起**一个前台代理**、照
/// `llm::backend::run_agent_calls` 的方式等它（轮询注册表，Esc 时杀掉），
/// 然后给组定案并收尾。
pub(in crate::stream) fn agent_permission_turn(stage: &AgentStage<'_>) {
    let (before, after) = reply_parts(GATED_NARRATION);
    if !stream_text(&before, stage.tx, stage.cancel) {
        return;
    }
    let Some((id, agent_cancel)) = launch(
        stage,
        GATED_DESCRIPTION,
        GATED_PROMPT,
        /*background=*/ false,
    ) else {
        return;
    };
    spawn_gated_agent_session(
        stage.agents.clone(),
        stage.gate.cloned(),
        id.clone(),
        agent_cancel,
    );
    // 下一层的前台等待循环：轮询到代理定案为止；在*启动方*回合上按 Esc
    // 会杀掉它。
    while !stage.agents.is_done(&id) {
        if stage.cancel.is_cancelled() {
            let _ = stage.agents.kill(&id);
            return;
        }
        nap(GATED_WAIT_POLL, stage.cancel);
    }
    let (output, ok) = match stage.agents.outcome(&id) {
        Some(Ok(text)) => (text, true),
        Some(Err(error)) => (format!("[agent failed: {error}]"), false),
        None => (zeroth_model::types::AGENT_STOPPED_OUTPUT.to_string(), false),
    };
    let resolved = stage.tx.send(StreamEvent::AgentGroupDone {
        background: false,
        agents: vec![AgentCallDone { id, output, ok }],
    });
    if resolved.is_err() {
        return;
    }
    if stream_text(&after, stage.tx, stage.cancel) {
        let _ = stage.tx.send(StreamEvent::StreamDone);
    }
}

/// 在代理通道上推流 gated 代理的那一轮：预滚、宣告批次，然后每条命令在
/// 共享闸门上发问后才运行。
///
/// `Permission` 事件跟子代理报告的一切一样走**代理**通道——
/// `tui::agent::Session::on_agent_event` 会把它摘出来、弹出那个共享提示，
/// 与真转发器的做法一致。
fn spawn_gated_agent_session(
    registry: AgentRegistry,
    gate: Option<PermissionGate>,
    id: String,
    cancel: CancelToken,
) {
    thread::spawn(move || {
        let outcome = gated_agent_round(&registry, gate.as_ref(), &id, &cancel);
        // 每一条退出路径都**必须**关闭槽位——真的 `spawn_subagent_run`
        // 如此，而且*前台*启动方是靠轮询 `is_done` 给组定案的。若提前
        // return 跳过这一步，启动回合就会为一个早已停下的代理空转。
        // （被杀掉的槽位保留它自己的结果。）
        settle_scripted_run(&registry, &id, outcome, &cancel);
    });
}

/// gated 代理的一轮，返回槽位定案时用的结果——跑完是 `Ok(reply)`，被
/// 用户停下是 `Err`，即真后端那两种结局。
fn gated_agent_round(
    registry: &AgentRegistry,
    gate: Option<&PermissionGate>,
    id: &str,
    cancel: &CancelToken,
) -> Result<String, String> {
    const STOPPED: &str = "stopped by the user";
    nap(GATED_PRE_ROLL, cancel);
    let send = |event: StreamEvent, pause: Duration| -> bool {
        if cancel.is_cancelled() {
            return false;
        }
        registry.send(AgentEvent::Stream {
            id: id.to_string(),
            event,
        });
        nap(pause, cancel);
        !cancel.is_cancelled()
    };
    let calls: Vec<ScriptedCall> = GATED_COMMANDS
        .iter()
        .map(|&(command, output)| ScriptedCall::command(command, output, 0))
        .collect();
    let announced = calls.iter().map(ScriptedCall::summary).collect();
    if !send(StreamEvent::ToolBatch(announced), TOOL_DELAY) {
        return Err(STOPPED.to_string());
    }
    for (call, (command, _)) in calls.iter().zip(GATED_COMMANDS) {
        // 审批接缝：在 `ToolStart` **之前**发问，所以提示所指的单元格在
        // 发问期间仍是 `⎿ Waiting…`。
        let refusal = match gate {
            None => None,
            Some(gate) => match ask_shared_gate(gate, registry, id, command, cancel) {
                Verdict::Cancelled => return Err(STOPPED.to_string()),
                Verdict::Allowed => None,
                Verdict::Refused(texts) => Some(texts),
            },
        };
        if !send(call.start(), TOOL_DELAY) {
            return Err(STOPPED.to_string());
        }
        let resolution = match refusal {
            None => call.end(),
            Some((display, result)) => StreamEvent::ToolRejected {
                call_id: None,
                display,
                result,
                truncated: false,
                run: crate::stream::ToolRun::default(),
            },
        };
        if !send(resolution, CHUNK_DELAY) {
            return Err(STOPPED.to_string());
        }
    }
    for piece in chunks(GATED_REPLY) {
        if !send(StreamEvent::Chunk(piece), CHUNK_DELAY) {
            return Err(STOPPED.to_string());
        }
    }
    Ok(GATED_REPLY.to_string())
}

/// 一条 gated 命令从共享提示那里拿到的答复。
enum Verdict {
    /// 放行（已批准，或已有常驻规则覆盖）。
    Allowed,
    /// 拒绝：单元格文本与面向模型的说明。
    Refused((String, String)),
    /// 回合被从脚下取消——停下。
    Cancelled,
}

/// 在**代理**通道上发出 `command` 的请求，并阻塞在共享闸门上直到用户
/// 回答——[`gated::Stage::ask`] 的同款流程，只是走子代理自己的通道，并
/// 带上它的 `agent` 归属，好让提示标题显示
/// `· from the general-purpose agent`。
fn ask_shared_gate(
    gate: &PermissionGate,
    registry: &AgentRegistry,
    id: &str,
    command: &str,
    cancel: &CancelToken,
) -> Verdict {
    let mut request = PermissionRequest {
        call_id: None,
        id: gate.next_id(),
        kind: PermissionKind::Bash,
        target: command.to_string(),
        body: String::new(),
        detail: None,
        agent: Some(GENERAL_PURPOSE.to_string()),
        // 这里只写类型名；究竟是**哪一次**运行问的，由边界去盖章——只有
        // 代理通道知道 id。
        agent_id: None,
    };
    if gate.allows(&request) {
        return Verdict::Allowed;
    }
    // 没人可问——无头运行：在请求发往那个不会弹提示的通道之前就拒掉。
    if gate.refuses_unattended(|| super::gated::unattended_refusal(&request)) {
        return Verdict::Refused(super::gated::unattended());
    }
    registry.send(AgentEvent::Stream {
        id: id.to_string(),
        event: StreamEvent::Permission(request.clone()),
    });
    let answer = gate.wait(&request.id, &|| cancel.is_cancelled());
    match answer {
        Some(PermissionDecision::Approve) => Verdict::Allowed,
        Some(PermissionDecision::ApproveAlways) => {
            request.id.clear();
            gate.remember(&request);
            Verdict::Allowed
        }
        Some(PermissionDecision::Deny(feedback)) => Verdict::Refused((
            crate::permission::denied_display(&request, feedback.as_deref()),
            crate::permission::denial_result(feedback.as_deref()),
        )),
        Some(PermissionDecision::Explain) => Verdict::Refused((
            crate::permission::explain_display(),
            crate::permission::explain_result(&request),
        )),
        None => Verdict::Cancelled,
    }
}

// --- 主代理“使唤”它的代理 ---------------------------------------------------
//
// 代理工具，离线可驱动：主代理拉起一个后台代理，用 `agentoutput` 等它，
// 用 `agentsend` 送一条追问——这会恢复它存下的对话——再等一次，然后
// 列清单。每个配套调用都过**真执行器**、对着真注册表跑，所以每个单元格
// 装的都是真调用会有的东西（dummy 后端的规矩）；代理的运行经
// [`AgentRegistry::settle`] 定案，等待者协议（主代理已读到的答案不会再
// 变成通知）因此也在这里生效。

/// 追问演示的任务标签——名单行，以及每个配套单元格里对代理的称呼。
const FOLLOW_UP_DESCRIPTION: &str = "Read the release notes";

/// 启动它时用的 prompt。
const FOLLOW_UP_PROMPT: &str =
    "Read CHANGELOG.md and say in one line what the latest release added.";

/// 第一次运行在调用之前说的话——一条进度更新，第一次等待会推流它，它的
/// 报告也会把它列在调用之前。
const FOLLOW_UP_INTRO: &str = "I'll read the top of the changelog first.";

/// 第一次运行唯一的那条命令——报告会列出的调用。
const FOLLOW_UP_COMMAND: &str = "head -12 CHANGELOG.md";

/// 那条命令的输出。
const FOLLOW_UP_COMMAND_OUTPUT: &str =
    "# Changelog\n\n## [0.11.0]\n\n### Added\n\n- A lost connection no longer fails the turn.";

/// 它的第一次回答——第一次等待报告出的最终回复。
const FOLLOW_UP_FIRST_REPLY: &str = "The latest release stops a lost connection from \
     failing the turn: it waits for the network and carries on.";

/// 主代理的追问——`agentsend` 用它恢复代理。
const FOLLOW_UP_MESSAGE: &str = "And what did it add for questions nobody answers?";

/// 它对追问的回答，出自同一段对话。
const FOLLOW_UP_SECOND_REPLY: &str = "A question nobody answers for ten minutes now \
     closes by itself, and the agent keeps working on its best judgment.";

/// 代理第一次运行在发出调用前花多久——足够长，让主代理的第一次
/// `agentoutput` 看得出在等。
const FOLLOW_UP_PRE_ROLL: Duration = Duration::from_millis(900);

/// 主代理每次等待的上限（秒）——远超演示代理所需，所以等待总是结束于
/// 定案，而不是时钟。
const FOLLOW_UP_WAIT_SECS: u64 = 60;

const FOLLOW_UP_NARRATION: &str = concat!(
    "I'll launch an agent to read the changelog, wait on it with `agentoutput`, \
     then send it a follow-up with `agentsend` — a finished agent resumes with \
     its context intact — and wait on that answer too.\n\n",
    "Both answers came from the same agent, and neither came back a second \
     time as a notice: the waits had already reported them.\n\n",
    handoff!()
);

/// 演追问演示（见上方分节注释）。
pub(in crate::stream) fn agent_follow_up_turn(stage: &AgentStage<'_>) {
    let (before, after) = reply_parts(FOLLOW_UP_NARRATION);
    if !stream_text(&before, stage.tx, stage.cancel) {
        return;
    }
    let Some((id, agent_cancel)) = launch(
        stage,
        FOLLOW_UP_DESCRIPTION,
        FOLLOW_UP_PROMPT,
        /*background=*/ true,
    ) else {
        return;
    };
    spawn_follow_up_run(stage.agents.clone(), id.clone(), agent_cancel, true);
    let resolved = stage.tx.send(StreamEvent::AgentGroupDone {
        background: true,
        agents: vec![AgentCallDone {
            output: crate::llm::backend::agent_launch_text(&id, FOLLOW_UP_DESCRIPTION),
            id: id.clone(),
            ok: true,
        }],
    });
    if resolved.is_err() {
        return;
    }
    let wait = serde_json::json!({ "agent_id": id, "wait": FOLLOW_UP_WAIT_SECS });
    let steps = [
        (crate::llm::tools::AGENT_OUTPUT_TOOL, wait.clone()),
        (
            crate::llm::tools::AGENT_SEND_TOOL,
            serde_json::json!({ "agent_id": id, "message": FOLLOW_UP_MESSAGE }),
        ),
        (crate::llm::tools::AGENT_OUTPUT_TOOL, wait),
        (crate::llm::tools::AGENT_LIST_TOOL, serde_json::json!({})),
    ];
    for (name, arguments) in steps {
        if !lead_call(stage, name, &arguments.to_string()) {
            return;
        }
    }
    if stream_text(&after, stage.tx, stage.cancel) {
        let _ = stage.tx.send(StreamEvent::StreamDone);
    }
}

/// 主代理的一次配套调用：按 `llm::agent::run_agent` 定案普通调用的方式
/// 宣告并定案——过**真**执行器，等待期间的进度推进正在运行的单元格，
/// 定案的代理续聊由本演示自己的启动器拉起。回合被取消或接收端消失时
/// 返回 `false`。
fn lead_call(stage: &AgentStage<'_>, name: &str, arguments: &str) -> bool {
    let lookup = |id: &str| stage.agents.description(id);
    let display = crate::llm::tools::display_name(name);
    let args = crate::llm::tools::summarize_call_naming(name, arguments, &lookup);
    let announced = stage.tx.send(StreamEvent::ToolBatch(vec![
        crate::stream::ToolCallSummary {
            name: display.clone(),
            args: args.clone(),
            call_id: None,
        },
    ]));
    let started = stage.tx.send(StreamEvent::ToolStart {
        call_id: None,
        name: display,
        args,
        detail: None,
        arguments: Some(arguments.to_string()),
    });
    if announced.is_err() || started.is_err() {
        return false;
    }
    let registry = stage.agents.clone();
    let resume = move |continuation: crate::llm::agent_tools::Continuation| {
        spawn_follow_up_run(
            registry.clone(),
            continuation.id,
            continuation.cancel,
            false,
        );
    };
    let ctx = crate::llm::agent_tools::AgentToolContext {
        registry: stage.agents,
        cancel: stage.cancel,
        background: None,
        resume: &resume,
    };
    let call = crate::llm::tools::ToolCallRequest {
        id: format!("dummy-{name}"),
        name: name.to_string(),
        arguments: arguments.to_string(),
    };
    let outcome = crate::llm::agent_tools::run_agent_tool(&ctx, &call, &mut |progress| {
        if let crate::llm::exec::ToolProgress::Screen { settled, live } = progress {
            let _ = stage.tx.send(StreamEvent::ToolScreen {
                call_id: None,
                settled: settled.to_string(),
                live: live.to_string(),
            });
        }
    });
    if stage.cancel.is_cancelled() {
        return false;
    }
    let ended = stage.tx.send(StreamEvent::ToolEnd {
        call_id: None,
        output: outcome.output,
        ok: outcome.ok,
        truncated: false,
        run: crate::stream::ToolRun::default(),
    });
    nap(TOOL_DELAY, stage.cancel);
    ended.is_ok() && !stage.cancel.is_cancelled()
}

/// 在代理通道上演追问演示的代理的一次运行——启动那次（它准备做什么、
/// 一次调用、然后回答）或续聊那次（主代理的消息按循环读到它的样子宣告
/// 出来，然后是回答）——并经注册表定案，由它把终局事件交给正在等待的
/// `agentoutput`，而不是直接丢给名单。
///
/// 每个事件都过一遍 [`RunRecorder`]——真转发器自己的记账——所以报告里
/// 列出的调用与进度更新，记录方式与真运行完全一致。
fn spawn_follow_up_run(registry: AgentRegistry, id: String, cancel: CancelToken, launch: bool) {
    thread::spawn(move || {
        let mut recorder = RunRecorder::new(registry.clone(), id.clone());
        let mut send = |event: StreamEvent, pause: Duration| -> bool {
            if cancel.is_cancelled() {
                return false;
            }
            recorder.observe(&event);
            registry.send(AgentEvent::Stream {
                id: id.clone(),
                event,
            });
            nap(pause, &cancel);
            !cancel.is_cancelled()
        };
        let pre_roll = if launch {
            FOLLOW_UP_PRE_ROLL
        } else {
            CHUNK_DELAY
        };
        nap(pre_roll, &cancel);
        let reply = if launch {
            for piece in chunks(FOLLOW_UP_INTRO) {
                if !send(StreamEvent::Chunk(piece), CHUNK_DELAY) {
                    return;
                }
            }
            let call = ScriptedCall::command(FOLLOW_UP_COMMAND, FOLLOW_UP_COMMAND_OUTPUT, 0);
            if !send(StreamEvent::ToolBatch(vec![call.summary()]), TOOL_DELAY)
                || !send(call.start(), TOOL_DELAY)
                || !send(call.end(), CHUNK_DELAY)
            {
                return;
            }
            FOLLOW_UP_FIRST_REPLY
        } else {
            // 续聊的第一个回合边界：主代理送来的消息在这里被读到，并原样
            // 宣告。
            for text in registry.take_pending_inputs(&id) {
                if !send(StreamEvent::Steered { text }, CHUNK_DELAY) {
                    return;
                }
            }
            FOLLOW_UP_SECOND_REPLY
        };
        for piece in chunks(reply) {
            if !send(StreamEvent::Chunk(piece), CHUNK_DELAY) {
                return;
            }
        }
        registry.settle(
            &id,
            Ok(reply.to_string()),
            vec![crate::llm::ChatMessage::user(FOLLOW_UP_PROMPT)],
            Some(StreamEvent::StreamDone),
        );
    });
}
