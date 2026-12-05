//! 运行用户的生命周期 hooks —— 边界部分（`docs/tools/hooks.md`）。
//!
//! 纯逻辑部分（[`crate::hooks`]）决定一个事件*选择*哪些 handler、给它们喂*什么* JSON，
//! 以及它们的回答*如何*合并。本模块只负责唯一接触外部世界的部分：启动每个 handler，
//! 把 payload 写入其 stdin，在 deadline 内等待，同时让本轮 turn 的
//! [`CancelToken`] 保持可响应，并捕获返回的内容。
//!
//! 这里有两件承载关键且容易出错的事：
//!
//! 1. **阻塞式 hook 必须轮询 cancel token。** 它们运行在后端自己的 OS 线程上，
//!    在那里阻塞是正常的 —— 权限门今天就停在 `Condvar` 上 —— 但仅因为每次这样的
//!    停留都会重新检查取消。一个不这样做而等待的 hook runner 会在 hook 持续期间
//!    悄然破坏 Esc。下面的等待循环按 `POLL_INTERVAL` 轮询，与 `llm::exec` 使用的
//!    20 ms 节奏相同。
//! 2. **hook 子进程和其他进程一样与终端分离。** 它经由
//!    [`crate::subprocess::spawn_shell_with`]，因此试图读取 `/dev/tty` 的 hook
//!    （一个误入的 `sudo`）会快速失败，而不是在实时区域上打印并与事件循环争夺
//!    键盘。
//!
//! 底部的 [`HookSink`] trait 是 agent loop 看到的接缝。每个方法默认什么都不做，
//! 因此 [`NoHooks`] 零成本，测试不需要 fixture，并且**添加一个事件只是一个带默认
//! 实现的方法加一个调用点**，而不是扩大 `run_agent` 的签名。

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::stream::CancelToken;
use crate::subprocess;
use zeroth_model::hooks::{
    CommandHook, HOOK_OUTPUT_MAX_BYTES, HookBlock, HookContext, HookEvent, HookOrigin, HookOutcome,
    HookPermission, HookReport, HookRun, HookSaid, HooksFile, NO_REASON, ParsedHook, RanHook,
    hook_label, merge, parse_run, truncate_output,
};

use zeroth_tools::{ToolCallRequest, ToolOutcome};

mod state;
use state::StartRun;
mod verdicts;

pub use state::{
    CompactHooks, Conversation, ConversationCell, HookHandles, NoHooks, NotificationLane,
    SessionSources, SessionStartRun,
};
pub use verdicts::{
    HookContexts, HookPermissionVerdict, PostToolVerdict, PreToolVerdict, PromptVerdict,
    StopVerdict, stop_failure_kind,
};

/// 等待循环多久醒来一次，以重新检查 deadline 和本轮的 cancel 标志 ——
/// `llm::exec` 的 `BASH_POLL_INTERVAL`，原因相同：
/// 足够短，Esc 能及时回收；足够长，不至于空转。
const POLL_INTERVAL: Duration = Duration::from_millis(20);

/// 整个 `SessionEnd` 事件的硬性时间预算：退出（或 `/clear`）
/// 绝不能卡在 hook 上 —— Claude Code 将此事件默认设为 1.5 秒，
/// codex 将其限制为 3 秒，而其他每个事件都有 600 秒。
const SESSION_END_BUDGET: Duration = Duration::from_secs(2);

/// hook 的进程退出后，其输出管道还能保持打开多久 ——
/// 这是留给 reader 取走最后字节的时间，而不是留给 hook 遗留下来仍在运行的进程
/// 持有管道的时间，否则它会按其存活时长一直占住事件（以及本轮）
/// （[`PipeCapture::finish`]）。
const PIPE_DRAIN_GRACE: Duration = Duration::from_secs(1);

/// hook 脚本读取的项目根目录变量。`CLAUDE_PROJECT_DIR`
/// 别名是刻意并排放置的：实现 Claude Code 契约的意义在于，
/// 为它编写的脚本可以在这里原封不动地工作，而找到项目根目录是
/// 这类脚本做的第一件事。
const PROJECT_DIR_VARS: &[&str] = &["ZEROTH_PROJECT_DIR", "CLAUDE_PROJECT_DIR"];

/// 权限提示所触发的 `Notification` 标题 —— Claude Code 的。
const PERMISSION_PROMPT_TITLE: &str = "Permission needed";

/// agent loop 和审批门查询的接缝。
///
/// 每个方法都默认“什么都没发生”，这就是为什么 [`NoHooks`] 是一个
/// 单元结构体，以及为什么没有现有测试需要改动。一个新事件就是一个新的
/// 带默认实现的方法加上它的唯一调用点 —— 如果后续改动使这一点不再成立，
/// 那这个改动就是错的（`docs/tools/hooks.md`）。
pub trait HookSink: Send + Sync + std::fmt::Debug {
    /// 在一次调用被提交给权限门之前。
    fn pre_tool_use(&self, _call: &ToolCallRequest, _cancel: &CancelToken) -> PreToolVerdict {
        PreToolVerdict::default()
    }

    /// 在一次调用运行之后，携带它产生的结果。
    fn post_tool_use(
        &self,
        _call: &ToolCallRequest,
        _outcome: &ToolOutcome,
        _cancel: &CancelToken,
    ) -> PostToolVerdict {
        PostToolVerdict::default()
    }

    /// 在一次调用运行并**失败**之后 —— `PostToolUse` 的双胞胎，回答相同
    /// （Claude Code 的 `PostToolUseFailure`；`PostToolUse` 仅为成功时触发）。
    fn post_tool_use_failure(
        &self,
        _call: &ToolCallRequest,
        _outcome: &ToolOutcome,
        _cancel: &CancelToken,
    ) -> PostToolVerdict {
        PostToolVerdict::default()
    }

    /// 代替询问用户。`None` 会落回本来无论如何都会发生的事 ——
    /// 先是 classifier，然后是提示。
    fn permission_request(
        &self,
        _call: &ToolCallRequest,
        _cancel: &CancelToken,
    ) -> Option<HookPermissionVerdict> {
        None
    }

    /// 针对 `call` 的权限提示正在弹出：一旦它**出现在屏幕上**要运行什么 ——
    /// Claude Code 的 `Notification`，`notification_type` 为
    /// `permission_prompt`，即真正在询问人类的时刻（在
    /// classifier 之前查询的 `PermissionRequest` 无法说明这一点）。loop
    /// 打开提示时，门会运行该 job（[`PermissionGate::on_shown`]），
    /// 而从不为一个排队在其他提示之后才被处理的提示运行。仅观察，
    /// 并且绝不能拖住提示：job 在 loop 的线程上运行，因此 command
    /// sink 把 hook 交给它的 notification lane 并立即返回。
    ///
    /// [`PermissionGate::on_shown`]: crate::permission::PermissionGate::on_shown
    fn permission_prompt(
        &self,
        _call: &ToolCallRequest,
        _cancel: &CancelToken,
    ) -> Option<crate::permission::OnShown> {
        None
    }

    /// 一个 subagent 被启动了；返回的 contexts 是供**该** agent 自己的
    /// 对话使用的额外 context，report 则是 hooks 在其自身 transcript 上的 cell
    /// （`docs/tools/hooks.md` *The hook-run cell*）。
    ///
    /// 和这里的每个阻塞方法一样，接收该 agent 自己的 [`CancelToken`]：
    /// subagent 启动期间的 Esc 必须回收它的 hook，而不是等 handler 的
    /// timeout 结束。
    fn subagent_start(
        &self,
        _agent_id: &str,
        _agent_type: &str,
        _cancel: &CancelToken,
    ) -> HookContexts {
        HookContexts::default()
    }

    /// 模型完成回答 —— 主 sink 触发 `Stop`，
    /// 带 [`for_subagent`](Self::for_subagent) 标记的 sink 触发 `SubagentStop`
    /// （Claude Code 也以同样的方式选择事件：根据是否存在
    /// agent id）。由 `run_agent` 在本轮即将完成时触发 —— 绝不在 cancel、错误、compact
    /// turn 或 `!` shell 时触发。
    ///
    /// [`block`](StopVerdict::block) 会让 agent 继续运行，其下一条 user
    /// message 就是 [`stop_feedback_texts`] 表述的 feedback；
    /// [`report`](StopVerdict::report) 是 hooks 的 cell，无论它们是否
    /// block（`docs/tools/hooks.md` *The hook-run cell*）。
    /// 在同一个 turn 内第二次及之后的触发中，`stop_hook_active` 为 true ——
    /// 这是 loop guard 的标志，hook 自己检查它以避免无限循环（引擎从不拒绝
    /// 再次 block；这正是 Claude Code 的姿态，而 Esc 始终是停止键）。
    fn stop(
        &self,
        _stop_hook_active: bool,
        _last_message: &str,
        _cancel: &CancelToken,
    ) -> StopVerdict {
        StopVerdict::default()
    }

    /// 本轮以错误而非回答结束 —— Claude Code 的
    /// `StopFailure`：`error` 是 [`stop_failure_kind`]（也是 matcher），
    /// `details` 是对话显示的文本。由 `run_agent` 在报告错误之前触发；
    /// 仅限 session 的 turn —— subagent 失败的一轮不算 session 的 turn 结束。
    /// 它的输出不决定任何事；返回的 report 是 hooks 仍然说了什么 ——
    /// 一个 `systemMessage`、一个坏掉的 hook —— 的 cell，或者 `None`。
    fn stop_failure(
        &self,
        _error: &str,
        _details: &str,
        _cancel: &CancelToken,
    ) -> Option<HookReport> {
        None
    }

    /// 即将运行的 turn 的 `SessionStart` context，位于后端线程上本轮的开头。
    /// 边界在跨过 `startup` / `resume` / `clear` 时自己在后台触发该事件
    /// （[`CommandHooks::fire_session_start`]）—— 从不阻塞首帧绘制，
    /// 这是 checkpoint 探测的教训 —— 因此这里等待那些 hooks 并接收它们返回的
    /// 内容，然后运行任何仍在排队的 source（在 hooks 关闭或尚无真实后端时
    /// 跨过的一个）。返回 hooks 的 `additionalContext` 字符串及其 cell；
    /// matcher 按 source 进行选择。
    fn session_start(&self, _cancel: &CancelToken) -> HookContexts {
        HookContexts::default()
    }

    /// 用户提交了 `prompt` —— 在 SessionStart 排空之后、首个请求之前
    /// 立即触发。绝不为 loop 发起的 turn（后台完成的后续）、`/compact`
    /// 摘要、subagent 的 prompt 或 `!` 命令触发 —— 这些都不是用户
    /// prompt（Claude Code 的 bash-mode 也跳过它）。
    fn user_prompt_submit(&self, _prompt: &str, _cancel: &CancelToken) -> PromptVerdict {
        PromptVerdict::default()
    }

    /// 此 sink 的一个视图，它报告自己的调用来自某个 subagent，
    /// 因此 `agent_id` / `agent_type` 能到达它构建的每个 payload。`None` ——
    /// 默认值 —— 表示没有需要重新标记的东西，调用方保留现有的
    /// sink。故意保持 object-safe：后端持有一个 `Arc<dyn HookSink>`，
    /// 必须能够通过它调用此方法。
    fn for_subagent(&self, _agent_id: &str, _agent_type: &str) -> Option<Arc<dyn HookSink>> {
        None
    }

    /// 对话正在关闭（`reason`：`clear` —— 一个 `/clear` 开始新对话 ——
    /// `resume`，一个 `/resume` 切换到另一个，或 `prompt_input_exit`，退出；
    /// 均为 Claude Code 的取值）。仅 envelope，输出被忽略，并且**有界**：
    /// 退出绝不能卡在 hook 上，因此整个事件在硬性预算下运行（Claude Code
    /// 上限为 1.5 秒，codex 限制为 3 秒；我们的是 `SESSION_END_BUDGET`，2 秒）。
    /// 没有 cancel token —— 会话已经过了可取消的阶段。
    fn session_end(&self, _reason: &str) {}

    /// [`turn_start`] 在此 sink 的 prompt 期 context 上盖的事件名 ——
    /// 除 compact wrapper 外处处是 `UserPromptSubmit`，而后者的 "prompt"
    /// hook 实际上是 `PreCompact`（`docs/tools/hooks.md`）。
    fn prompt_hook_label(&self) -> &'static str {
        "UserPromptSubmit"
    }

    /// 用户的主目录；被此 sink 的 hooks 拒绝的调用的 cell 会据此来命名
    /// hook 的 `hooks.json`（`~/.zeroth/hooks.json`）—— 这是启动审查和
    /// `/hooks` 菜单给同一文件使用的写法 —— 而模型保留绝对路径
    /// （[`block_texts`]，`docs/tools/hooks.md` *What the user sees*）。
    /// `None`，即默认值 —— 一个没人告知的 sink —— 按记录原样命名该文件。
    fn home(&self) -> Option<&Path> {
        None
    }
}

/// 空操作 sink：hooks 被禁用的会话（或直接构建后端的内嵌程序）使用它。
/// 每个调用点只花费一次 vtable 派发，别无其他。
/// 真正的 sink：一个已加载的 `hooks.json` 加上 payload 所需的一切。
#[derive(Debug, Clone)]
pub struct CommandHooks {
    file: Arc<HooksFile>,
    context: HookContext,
    /// 从 `main` 传入的 detach-helper 路径 —— 见 [`subprocess`]。
    detach_helper: Option<PathBuf>,
    /// handler 运行的位置。
    cwd: PathBuf,
    /// `*_PROJECT_DIR` 被设置成的值：项目根目录，除非
    /// [`with_project_dir`](Self::with_project_dir) 另有说明，否则它就是 `cwd`。
    project_dir: PathBuf,
    /// 活动的 handle —— gate、conversation、待处理的 session source ——
    /// 在**分发**时解析，因此 payload 报告的是 hook 触发时 session 的状态。
    handles: HookHandles,
    /// 用户的主目录；被拒绝调用的 cell 据此来命名 hook 的文件
    /// （[`HookSink::home`]）；在边界告知之前为 `None`
    /// （[`with_home`](Self::with_home)）。
    home: Option<PathBuf>,
}

impl CommandHooks {
    /// 在 `file` 之上构建一个 sink。当没有任何可能运行的东西时返回 `None`，
    /// 这样调用方保留 [`NoHooks`] 并不付出代价。
    #[must_use]
    pub fn new(
        file: Arc<HooksFile>,
        context: HookContext,
        detach_helper: Option<PathBuf>,
        cwd: PathBuf,
        handles: HookHandles,
    ) -> Option<Self> {
        if file.is_empty() {
            return None;
        }
        Some(Self {
            file,
            context,
            detach_helper,
            project_dir: cwd.clone(),
            cwd,
            handles,
            home: None,
        })
    }

    /// 在 cell 上从 `home` 命名被拒绝调用的 `hooks.json` ——
    /// 边界传递用户的主目录，就像它传给应用自身的路径显示一样，
    /// 这样 cell 命名该文件的方式与启动审查在其 hook 被信任时一致
    /// （`docs/tools/hooks.md` *What the user sees*）。
    #[must_use]
    pub fn with_home(mut self, home: Option<PathBuf>) -> Self {
        self.home = home;
        self
    }

    /// 将 `dir` 导出为 `$ZEROTH_PROJECT_DIR`（以及 `$CLAUDE_PROJECT_DIR`），
    /// 同时 handler 继续在 `cwd` 中运行 —— 边界传入项目根目录
    /// （[`zeroth_model::trust::hooks_project_dir`]），因此写成
    /// `${ZEROTH_PROJECT_DIR}/.zeroth/hooks/…` 的命令能
    /// 从任何子目录找到项目的脚本。
    #[must_use]
    pub fn with_project_dir(mut self, dir: PathBuf) -> Self {
        self.project_dir = dir;
        self
    }

    /// **现在**的 context：存储的 session 事实，加上从活动 handle 解析出的
    /// permission mode、conversation 的 id 及其 transcript 路径。
    /// 每个 payload 都由此构建，绝不使用冻结的快照。
    fn live_context(&self) -> HookContext {
        let mut context = self.context.clone();
        if let Some(gate) = &self.handles.gate {
            context.permission_mode = Some(gate.mode().label().to_string());
        }
        if let Ok(conversation) = self.handles.conversation.read() {
            if let Some(id) = &conversation.id {
                context.session_id.clone_from(id);
            }
            if let Some(path) = &conversation.transcript_path {
                context.transcript_path = Some(path.clone());
            }
        }
        context
    }

    /// 按顺序运行 `event` 为 `query` 选择的每个 handler，并合并它们的回答。
    /// Handler **顺序**运行：它们本来就可能阻塞彼此的工具调用，有界线程池
    /// 是第二阶段的考虑。
    fn dispatch(
        &self,
        event: HookEvent,
        query: Option<&str>,
        payload: &str,
        cancel: &CancelToken,
    ) -> HookOutcome {
        self.dispatch_runs(event, query, payload, cancel).outcome()
    }

    /// [`dispatch`](Self::dispatch)，保留每个实际运行的 handler 所回答的内容 ——
    /// 对于有 cell 的事件，hooks 的 cell 就是由此构建的（[`hook_report`]）。
    fn dispatch_runs(
        &self,
        event: HookEvent,
        query: Option<&str>,
        payload: &str,
        cancel: &CancelToken,
    ) -> Dispatch {
        let selection = self.file.select(event, query);
        // 已经显示过的 notification 先运行，因此该事件的 hooks 按事情发生的
        // 顺序看到 session（`docs/tools/hooks.md`）—— 除非这里没有可运行的东西，
        // 或者这就是该 lane 自己的分发。
        if event != HookEvent::Notification && !selection.handlers.is_empty() {
            self.handles.notifications.wait_for_earlier(cancel, None);
        }
        let mut runs = Vec::new();
        for handler in &selection.handlers {
            if cancel.is_cancelled() {
                break;
            }
            let run = self.run_handler(handler, payload, cancel);
            let parsed = parse_run(&run, event);
            runs.push((run, parsed));
        }
        Dispatch {
            event,
            runs,
            warnings: selection.warnings,
        }
    }

    /// 一次分发的 hooks 说了什么的 cell（[`hook_report`]），其文件从此
    /// sink 的主目录命名，方式与拒绝的 cell 命名它们相同。
    fn report(&self, dispatch: &Dispatch) -> Option<HookReport> {
        hook_report(
            dispatch.event,
            &dispatch.runs,
            &dispatch.warnings,
            self.home.as_deref(),
        )
    }

    /// 启动一个 handler，在 stdin 上喂给它 `payload`，然后等待它。
    fn run_handler(&self, handler: &CommandHook, payload: &str, cancel: &CancelToken) -> HookRun {
        let mut run = HookRun {
            command: handler.command.clone(),
            file: handler.source.clone(),
            ..HookRun::default()
        };
        let cwd = self.cwd.clone();
        let project_dir = self.project_dir.clone();
        let spawned = subprocess::spawn_shell_with(
            self.detach_helper.as_deref(),
            &handler.command,
            move |cmd| {
                cmd.stdin(std::process::Stdio::piped()).current_dir(&cwd);
                for var in PROJECT_DIR_VARS {
                    cmd.env(var, &project_dir);
                }
            },
        );
        let mut child = match spawned {
            Ok(child) => child,
            Err(err) => {
                run.error = Some(format!("failed to spawn: {err}"));
                return run;
            }
        };

        // 在它自己的线程上写入 payload 并关闭管道，这样阻塞在 EOF 上的 handler
        // （`cat`、`jq`、`read`）可以继续。`BrokenPipe` 表示
        // handler 未读取输入就退出了，这是合理的 ——
        // 一个只关心*是否*被调用的 guard 从不读取 stdin。
        //
        // 用线程而不是内联 `write_all`：超过管道缓冲区的 payload
        //（一个携带 64 KiB 工具输出的 `PostToolUse`）喂给一个
        // 从不读取 stdin 的 handler 时，内联写入会一直停在那里直到子进程
        // 退出 —— 那是在下面的 deadline 循环之前，因此 Esc 和
        // timeout 都无法回收它。等待循环负责取消；writer
        // 只是在子进程消失时完成（或中断）。
        let stdin_writer = child.stdin.take().map(|mut stdin| {
            let payload = payload.to_string();
            std::thread::spawn(move || {
                let wrote = stdin
                    .write_all(payload.as_bytes())
                    .and_then(|()| stdin.flush());
                match wrote {
                    Ok(()) => None,
                    Err(err) if err.kind() == std::io::ErrorKind::BrokenPipe => None,
                    Err(err) => Some(format!("failed to write payload: {err}")),
                }
            })
        });

        // 在各自的线程上排空两个管道：否则打印超过一个管道缓冲区内容的
        // handler 会与我们的等待死锁。
        let out_reader = PipeCapture::spawn(child.stdout.take());
        let err_reader = PipeCapture::spawn(child.stderr.take());

        let deadline = Duration::from_secs(handler.timeout_secs);
        let started = Instant::now();
        let mut poll = Duration::from_millis(1);
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Some(status),
                Ok(None) => {}
                Err(err) => {
                    // 退出前先回收：遗留运行中的子进程会让
                    // 它的管道一直打开，越过下面的排空 —— codex 出于
                    // 同样的原因在等待出错时杀掉进程。
                    subprocess::kill_process_group(&mut child);
                    run.error = Some(format!("failed to wait: {err}"));
                    break None;
                }
            }
            // Esc、`/clear`、退出：回收整个进程树并停止。本轮
            // 正在被拆除，因此裁决无关紧要 —— 但遗留运行中的
            // hook 会让一个 reader 线程存活并持有管道。
            if cancel.is_cancelled() {
                subprocess::kill_process_group(&mut child);
                run.error = Some("interrupted".to_string());
                break None;
            }
            if started.elapsed() >= deadline {
                subprocess::kill_process_group(&mut child);
                run.error = Some(format!("timed out after {}s", handler.timeout_secs));
                break None;
            }
            std::thread::sleep(poll);
            poll = (poll * 2).min(POLL_INTERVAL);
        };

        // hook 在它自己的进程结束时结束。管道通常随它一起关闭
        // —— 或者随上面的进程组 kill 关闭 —— 但 hook 遗留的
        // 运行中进程会按其存活时长持有它们（没有重定向的
        // `server &`，或一个脱离了进程组的进程）：它已经打印的内容
        // 就是在短暂宽限期内读到的内容，reader 被留下把
        // 其余内容排空丢弃。反之等待它们结束会让事件及其后面的
        // turn 被那个进程的整个生命周期占住 —— 并且越过 Esc，
        // 因为上面的取消轮询那时已经结束了。
        let drained_by = Instant::now() + PIPE_DRAIN_GRACE;
        run.stdout = out_reader.finish(drained_by, cancel);
        run.stderr = err_reader.finish(drained_by, cancel);
        // writer 在子进程的 stdin 关闭时结束 —— 同样的持有者
        // 可能让大 payload 的写入一直停着，因此它得到同样的宽限期。
        let write_error = stdin_writer.and_then(|writer| {
            while !writer.is_finished() && Instant::now() < drained_by && !cancel.is_cancelled() {
                std::thread::sleep(Duration::from_millis(5));
            }
            if writer.is_finished() {
                writer.join().unwrap_or_default()
            } else {
                None
            }
        });
        if run.error.is_none() {
            run.error = write_error;
        }
        if run.error.is_none() {
            run.exit_code = status.and_then(|s| s.code());
            if run.exit_code.is_none() {
                run.error = Some("killed by a signal".to_string());
            }
        }
        run.elapsed = started.elapsed();
        run
    }

    /// 将排队的 `SessionStart` source 排空到它们的 payload 中，payload 针对
    /// **现在**的对话构建 —— 该事件命名刚刚开始的对话。
    fn queued_session_starts(&self) -> Vec<(String, String)> {
        let sources: Vec<String> = match self.handles.sources.lock() {
            Ok(mut queue) => queue.drain(..).collect(),
            Err(_) => Vec::new(),
        };
        let context = self.live_context();
        sources
            .into_iter()
            .map(|source| {
                let payload = zeroth_model::hooks::session_start_payload(&context, &source);
                (source, payload)
            })
            .collect()
    }

    /// **现在**在后台触发排队的 `SessionStart` source ——
    /// Claude Code 的时序（*hooks 在后台运行，因此你可以立刻输入；
    /// Claude 的第一个响应仍然会等待它们*）。它们返回的 context 在
    /// [`HookHandles::started`] 中等待下一个 turn，后者的
    /// [`session_start`](HookSink::session_start) 会先等待这次运行。
    /// 从不阻塞调用方。
    pub fn fire_session_start(&self) {
        let jobs = self.queued_session_starts();
        if jobs.is_empty() {
            return;
        }
        let hooks = self.clone();
        let cancel = CancelToken::new();
        let run_cancel = cancel.clone();
        let handle = std::thread::spawn(move || {
            let mut started = HookContexts::default();
            for (source, payload) in jobs {
                if run_cancel.is_cancelled() {
                    break;
                }
                started = hooks.session_start_source(started, &source, &payload, &run_cancel);
            }
            started
        });
        self.handles.started.hold(StartRun { cancel, handle });
    }

    /// 分发一个 `SessionStart` source，把它的 context 和 cell 折叠进
    /// `started` —— 后台触发和 turn 顶部排空都这样构建。
    fn session_start_source(
        &self,
        mut started: HookContexts,
        source: &str,
        payload: &str,
        cancel: &CancelToken,
    ) -> HookContexts {
        let dispatch = self.dispatch_runs(HookEvent::SessionStart, Some(source), payload, cancel);
        started.report = HookReport::joined(started.report, self.report(&dispatch));
        started
            .contexts
            .extend(dispatch.outcome().additional_context);
        started
    }

    /// `Notification(permission_prompt)`，已分发：payload 在提示显示的此刻
    /// 构建，因此它报告的是当时 session 的状态。
    fn notify_permission_prompt(&self, tool: &str, cancel: &CancelToken) {
        let message = format!(
            "{} needs your permission to use {tool}",
            zeroth_model::types::APP_NAME
        );
        let payload = zeroth_model::hooks::notification_payload(
            &self.live_context(),
            "permission_prompt",
            PERMISSION_PROMPT_TITLE,
            &message,
        );
        let _ = self.dispatch(
            HookEvent::Notification,
            Some("permission_prompt"),
            &payload,
            cancel,
        );
    }

    /// `PreCompact`（`docs/tools/hooks.md`）：由 compact wrapper 在
    /// 摘要生成 spawn 的线程上触发。它不能阻塞 —— **在两个参考实现中都是
    /// 如此**（Claude Code 自己的应用内文档声称 exit 2 会阻止
    /// compaction，但任何调用点都从不读取 `blocked` 字段；
    /// codex 没有针对它的 exit-2 分支）—— 其真正的契约是 stdout /
    /// `additionalContext` 成为摘要 prompt 的额外指令，也就是返回的字符串。
    fn pre_compact(&self, trigger: &str, custom: &str, cancel: &CancelToken) -> HookContexts {
        let payload =
            zeroth_model::hooks::pre_compact_payload(&self.live_context(), trigger, custom);
        let dispatch = self.dispatch_runs(HookEvent::PreCompact, Some(trigger), &payload, cancel);
        HookContexts {
            report: self.report(&dispatch),
            contexts: dispatch.outcome().additional_context,
        }
    }

    /// `PostCompact`（`docs/tools/hooks.md`）：替换对话的摘要，仅 envelope ——
    /// 它不决定任何事，cell 就是其 hooks 仍然说了什么。
    fn post_compact(
        &self,
        trigger: &str,
        summary: &str,
        cancel: &CancelToken,
    ) -> Option<HookReport> {
        let payload =
            zeroth_model::hooks::post_compact_payload(&self.live_context(), trigger, summary);
        let dispatch = self.dispatch_runs(HookEvent::PostCompact, Some(trigger), &payload, cancel);
        self.report(&dispatch)
    }

    /// 一个命名正在行动的 subagent 的 `HookContext`。
    fn tagged(&self, agent_id: &str, agent_type: &str) -> Self {
        let mut clone = self.clone();
        clone.context.agent_id = Some(agent_id.to_string());
        clone.context.agent_type = Some(agent_type.to_string());
        clone
    }
}

/// 一个事件的分发做了什么：每个实际运行的 handler 及其解析后的回答，
/// 按运行顺序，以及途中配置的问题。
#[derive(Debug)]
struct Dispatch {
    event: HookEvent,
    runs: Vec<(HookRun, ParsedHook)>,
    warnings: Vec<String>,
}

impl Dispatch {
    /// 调用方据此行动的合并裁决 —— 配置的 warning 排在 handler 的回答之前，
    /// 这是它们一贯的合并顺序。
    fn outcome(self) -> HookOutcome {
        let warnings = self.warnings.into_iter().map(|warning| ParsedHook {
            warning: Some(warning),
            ..ParsedHook::default()
        });
        merge(
            warnings
                .chain(self.runs.into_iter().map(|(_, parsed)| parsed))
                .collect(),
        )
    }
}

/// handler 输出管道之一，在它自己的线程上读入一个
/// **读取时即在内存中限长**的 buffer（`tui::shell::append_capped` 的
/// 规则 —— 一个狂喷数 GB 的 hook 绝不能使 RSS 飙升）：保留前
/// [`HOOK_OUTPUT_MAX_BYTES`] 个字节，其余排空丢弃，这样
/// writer 从不会因管道满而阻塞，而 [`truncate_output`] 会打上
/// 标记。共享而不是在结束时交回，这样 runner 可以停止
/// 等待一个 hook 遗留的运行中进程可能永远不让其到来的结束
/// （[`finish`](Self::finish)）。不存在的管道读作空。
struct PipeCapture {
    shared: Arc<(std::sync::Mutex<PipeRead>, std::sync::Condvar)>,
}

#[derive(Default)]
struct PipeRead {
    kept: Vec<u8>,
    /// 管道到达了终点（或从来就不存在）。
    closed: bool,
}

impl PipeCapture {
    fn spawn<R: Read + Send + 'static>(pipe: Option<R>) -> Self {
        let shared = Arc::new((
            std::sync::Mutex::new(PipeRead::default()),
            std::sync::Condvar::new(),
        ));
        let reader = Arc::clone(&shared);
        let close = |reader: &(std::sync::Mutex<PipeRead>, std::sync::Condvar)| {
            reader
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .closed = true;
            reader.1.notify_all();
        };
        match pipe {
            None => close(&reader),
            Some(mut pipe) => {
                std::thread::spawn(move || {
                    let mut chunk = [0u8; 8192];
                    loop {
                        match pipe.read(&mut chunk) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                let mut read = reader
                                    .0
                                    .lock()
                                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                                // 比上限多一个字节，这样 `truncate_output`
                                // 能区分“刚好满”和“溢出”，
                                // 并只标记后者。
                                let room =
                                    (HOOK_OUTPUT_MAX_BYTES + 1).saturating_sub(read.kept.len());
                                read.kept.extend_from_slice(&chunk[..n.min(room)]);
                            }
                        }
                    }
                    close(&reader);
                });
            }
        }
        Self { shared }
    }

    /// 管道关闭时读到的内容 —— 或由 `until`、或由 cancel 先到者决定 ——
    /// 作为经 [`truncate_output`] 标记的有损 `String`。仍在运行的 reader
    /// 则被留下排空其余内容。
    fn finish(&self, until: Instant, cancel: &CancelToken) -> String {
        let (read, closed) = &*self.shared;
        let mut read = read
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while !read.closed && !cancel.is_cancelled() {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            read = closed
                .wait_timeout(read, left.min(POLL_INTERVAL))
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
        truncate_output(&String::from_utf8_lossy(&read.kept))
    }
}

/// `PostToolUse` / `PostToolUseFailure` hook 说了什么，为 loop 折叠。
/// 调用已经运行，所以这里的 `block` 不是拒绝 —— 它是
/// 模型必须阅读的 feedback，附带任何 context 追加在调用自身输出之后
/// （`docs/tools/hooks.md` *What the model reads*）。
fn post_verdict(event: HookEvent, hooked: HookOutcome) -> PostToolVerdict {
    if hooked.is_quiet() {
        return PostToolVerdict::default();
    }
    let added = context_line(event.name(), &hooked.additional_context);
    let feedback = hooked.block().map(|block| {
        format!(
            "{}{}",
            feedback_line(event.name(), &block.reason),
            hook_lines(block.hook.as_ref(), None)
        )
    });
    let context: Vec<String> = feedback.into_iter().chain(added.clone()).collect();
    let mut warnings = hooked.warnings.clone();
    if let Some(reason) = &hooked.block_reason {
        warnings.insert(0, format!("Flagged by {} hook: {reason}", event.name()));
    }
    PostToolVerdict {
        note: note_line(
            event.name(),
            false,
            &warnings,
            added.as_ref(),
            &hooked.system_messages,
        ),
        context: (!context.is_empty()).then(|| context.join("\n\n")),
    }
}

/// 一个决定用来标明其 handler 的行，每行前面先加换行：`Hook:
/// {command}` —— 命令的 label（[`hook_label`]：它的第一行，裁剪后，
/// 用 `…` 标记被丢弃的部分）—— 然后是 `Config: {path}`，即
/// 配置它的 `hooks.json`，在给定 `home` 时从 `home` 命名
/// （[`shown_file`] —— cell 的形式），否则为绝对路径（模型的形式）；
/// 未知 handler 时为空。命令是用户写的东西，因此
/// 它是用户认识这个 hook 的名字，也是 agent 能读取它的路径；
/// 文件则是查看或修改规则的地方（codex 的
/// `hook_run_id` 在 Stop 提示上命名它）。
fn hook_lines(origin: Option<&HookOrigin>, home: Option<&Path>) -> String {
    let Some(origin) = origin else {
        return String::new();
    };
    let mut lines = String::new();
    if !origin.command.trim().is_empty() {
        lines.push_str("\nHook: ");
        lines.push_str(&hook_label(&origin.command));
    }
    if let Some(file) = &origin.file {
        lines.push_str("\nConfig: ");
        lines.push_str(&shown_file(file, home));
    }
    lines
}

/// 屏幕命名配置文件时的 `file`：在 `home` 下为 `~` 相对
/// （`~/.zeroth/hooks.json`），在其他情况下或没有 home 时按原样给出 ——
/// `ui::display_cwd` 的规则，它在启动审查的标题和 `/hooks` 详情页
/// 上命名同一文件（由测试约束而非导入，因为后端不触及任何 renderer）。
/// 不是绝对路径的 `home` —— `$HOME` 已设置但为空 —— 不关联任何东西：
/// 空前缀会从每个路径中剥离，曾产生 `~//home/u/…`。
/// 相对于 home 而绝不相对于 cwd，因为 cell 的文本会被记录：
/// 从另一个目录执行 `/resume` 会按原样重放它。
fn shown_file(file: &Path, home: Option<&Path>) -> String {
    match home
        .filter(|home| home.is_absolute())
        .and_then(|home| file.strip_prefix(home).ok())
    {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Some(rest) => format!("~{}{}", std::path::MAIN_SEPARATOR, rest.display()),
        None => file.display().to_string(),
    }
}

/// hook 添加的 context 在其调用上留下的暗色行 —— `Context added by
/// PostToolUse hook`：哪个事件的 hook 发了言（`docs/tools/hooks.md`
/// *What the user sees*）。离线 demo 用它构建自己的行，因此两者不会
/// 漂移。
#[must_use]
pub fn context_added_note(event: &str) -> String {
    format!("Context added by {event} hook")
}

/// hook 允许不经询问就运行的调用的暗色行 —— `Allowed by
/// PreToolUse hook`，或者当 hook 给出了理由时的
/// `Allowed by PermissionRequest hook: {reason}`：哪个事件的 hook 代替用户
/// 作了回答。
#[must_use]
pub fn allowed_note(event: &str, reason: Option<&str>) -> String {
    match reason {
        Some(reason) => format!("Allowed by {event} hook: {reason}"),
        None => format!("Allowed by {event} hook"),
    }
}

/// block 被阅读时所在的行 —— `Stop hook feedback: {reason}` ——
/// 模型侧（在 hook 的 `Hook:`/`Config:` 行之上）和 hook-run cell 的
/// 行皆如此，因此两者不会漂移。
fn feedback_line(event: &str, reason: &str) -> String {
    format!("{event} hook feedback: {reason}")
}

/// hook-run cell 中 `continue: false` 的行 —— `Stopped by Stop hook:
/// {reason}` —— 与拒绝行的 `{Verb} by {event} hook` 形状相同，当 hook
/// 未给出理由时使用 [`NO_REASON`]。
fn stopped_note(event: &str, reason: Option<&str>) -> String {
    format!("Stopped by {event} hook: {}", reason.unwrap_or(NO_REASON))
}

/// `event` 的 hooks 是否决定 agent 继续：block 是让它继续的 feedback，
/// `continue: false` 则是停止。
const fn decides_continuation(event: HookEvent) -> bool {
    matches!(event, HookEvent::Stop | HookEvent::SubagentStop)
}

/// `event` 的 hooks 是否没有 block 能停止的东西 —— 按 Claude Code
/// 的规则，这些事件的 block（退出码 `2`、`decision: "block"`）只展示给
/// 用户：hook 想说的话，只有它的 cell 能展示。`UserPromptSubmit` 不是
/// 这类事件（它的 block 会拒绝 prompt），`StopFailure` 也不是，它的输出
/// 无处可去。
const fn blocks_nothing(event: HookEvent) -> bool {
    matches!(
        event,
        HookEvent::SessionStart
            | HookEvent::SubagentStart
            | HookEvent::PreCompact
            | HookEvent::PostCompact
    )
}

/// `event` 的 hooks 是否把 context 交给模型 —— 这些事件的
/// `additionalContext`（或普通 stdout）会被对话、agent 或摘要读取。
const fn takes_context(event: HookEvent) -> bool {
    matches!(
        event,
        HookEvent::SessionStart
            | HookEvent::UserPromptSubmit
            | HookEvent::SubagentStart
            | HookEvent::PreCompact
    )
}

/// `event` 的 hooks 做了什么，以其 cell 展示的方式（`docs/tools/hooks.md`
/// *The hook-run cell*）—— 或者当它们没有说任何值得展示的内容时为
/// `None`，因此静默的运行不产生 cell，无论内联还是在 Ctrl+O 中。`runs`
/// 是按顺序运行并带有解析回答的 handler；`warnings` 是途中配置的问题。
///
/// 只有产生效果的内容才是一行。feedback 是第一个 block 的 —— agent
/// 据此继续的那一个，[`merge`] 的规则 —— 而当某个 hook 回答
/// `continue: false` 时就没有 feedback，后者优先级更高；在没什么可
/// block 的地方出现的 block 是给用户的消息（`blocks_nothing`），除非
/// 它没有给出理由；context 只在把 context 传下去的事件中才是一行；
/// `UserPromptSubmit` 的 block 是替换 prompt 的红色提示，从不是一行；
/// 事件不读取的普通 stdout 是闲聊。每个 hook 的命名方式与拒绝的 cell
/// 相同 —— 其命令的 label 及其从 `home` 命名的 `hooks.json`。离线 demo
/// 也在这里构建它的 cell，因此两者不会漂移。
#[must_use]
pub fn hook_report(
    event: HookEvent,
    runs: &[(HookRun, ParsedHook)],
    warnings: &[String],
    home: Option<&Path>,
) -> Option<HookReport> {
    let name = event.name();
    let continues = decides_continuation(event);
    let stopped = continues && runs.iter().any(|(_, parsed)| parsed.stopped);
    let mut feedback_given = false;
    let hooks: Vec<RanHook> = runs
        .iter()
        .map(|(run, parsed)| {
            let mut said = Vec::new();
            if continues && parsed.stopped {
                said.push(HookSaid::Stopped(stopped_note(
                    name,
                    parsed.stop_reason.as_deref(),
                )));
            } else if continues
                && !stopped
                && !feedback_given
                && let Some(reason) = &parsed.block_reason
            {
                feedback_given = true;
                said.push(HookSaid::Feedback(feedback_line(name, reason)));
            }
            if blocks_nothing(event)
                && let Some(reason) = &parsed.block_reason
                && reason != NO_REASON
            {
                said.push(HookSaid::Message(reason.clone()));
            }
            if takes_context(event)
                && let Some(text) = &parsed.additional_context
            {
                said.push(HookSaid::Context {
                    row: context_added_note(name),
                    text: text.clone(),
                });
            }
            if let Some(message) = &parsed.system_message {
                said.push(HookSaid::Message(message.clone()));
            }
            if let Some(warning) = &parsed.warning {
                said.push(HookSaid::error(name, warning));
            }
            RanHook {
                command: hook_label(&run.command),
                config: run.file.as_deref().map(|file| shown_file(file, home)),
                millis: u64::try_from(run.elapsed.as_millis()).unwrap_or(u64::MAX),
                said,
            }
        })
        .collect();
    let said_anything = !warnings.is_empty() || hooks.iter().any(|hook| !hook.said.is_empty());
    said_anything.then(|| HookReport {
        event: name.to_string(),
        hooks,
        warnings: warnings.to_vec(),
    })
}

/// 被拒绝调用携带的一条指令：不要再次发起同一调用，以及
/// 两条前进的道路。
const BLOCKED_NEXT_STEP: &str = "Do not retry the same call; address the reason or ask the user.";

/// hook 拒绝的 cell/模型文本对 —— 与权限门拒绝使用的两文本形状相同，
/// 因此整个记录、transcript 和 `/resume` 路径都复用已有的那套。两者都是
/// codex 的 `Blocked by PreToolUse hook: {reason}`，并在其下命名 hook ——
/// `event` 是其 hook 拒绝的事件，`PreToolUse` 或
/// `PermissionRequest`。cell 从 `home` 命名 hook 的 `hooks.json`
/// （`~/.zeroth/hooks.json`，`docs/tools/hooks.md` *What the user sees*）；
/// 模型读到它的绝对路径以及一行关于该怎么做的说明（*What the model
/// reads*）。
#[must_use]
pub fn block_texts(event: &str, block: &HookBlock, home: Option<&Path>) -> (String, String) {
    let headline = format!("Blocked by {event} hook: {}", block.reason);
    let origin = block.hook.as_ref();
    (
        format!("{headline}{}", hook_lines(origin, home)),
        format!(
            "{headline}{}\n{BLOCKED_NEXT_STEP}",
            hook_lines(origin, None)
        ),
    )
}

/// 本轮开场 hooks 决定了什么（`docs/tools/hooks.md`）：要记录 + 注入的
/// note（先是 SessionStart 的，然后 UserPromptSubmit 的），以及 prompt
/// 被拒绝时的 block 理由。即使发生 block，note 也会返回，这是两个参考
/// 实现的规则。`LlmBackend::spawn` 中的胶水代码把每个 note 作为
/// [`crate::stream::StreamEvent::HookNote`] 发送，并在有文本时把它作为
/// prompt 之后的一条 user message 追加；block 则发送 `PromptBlocked`
/// 并返回。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TurnStart {
    pub notes: Vec<OpeningNote>,
    pub blocked: Option<String>,
}

/// 一个开场事件的 note：它的 transcript label、模型读到的 user 角色
/// wire 文本 —— 当 hooks 什么都没给时为**空** —— 以及 hooks 的 cell
/// （`docs/tools/hooks.md` *The hook-run cell*）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpeningNote {
    pub label: String,
    pub text: String,
    pub report: Option<HookReport>,
}

impl OpeningNote {
    /// 一个事件的 hooks 留下的 note：当它们添加了 context 时是带 label 的
    /// context，只说了些话时仅 cell，什么都没说时为 `None`。
    fn of(event: &str, contexts: &[String], report: Option<HookReport>) -> Option<Self> {
        match context_note_texts(event, contexts) {
            Some((label, text)) => Some(Self {
                label,
                text,
                report,
            }),
            None => report.map(|report| Self {
                label: report.note_label(),
                text: String::new(),
                report: Some(report),
            }),
        }
    }
}

/// 运行本轮的开场 hooks —— SessionStart 排空，然后 UserPromptSubmit ——
/// 并把这些回答折叠成一个 [`TurnStart`]。对 sink 是纯的，因此整个
/// spawn 顶部的流程都能用 fake 测试。
#[must_use]
pub fn turn_start(hooks: &dyn HookSink, prompt: &str, cancel: &CancelToken) -> TurnStart {
    let mut notes = Vec::new();
    let started = hooks.session_start(cancel);
    notes.extend(OpeningNote::of(
        HookEvent::SessionStart.name(),
        &started.contexts,
        started.report,
    ));
    let verdict = hooks.user_prompt_submit(prompt, cancel);
    notes.extend(OpeningNote::of(
        hooks.prompt_hook_label(),
        &verdict.contexts,
        verdict.report,
    ));
    TurnStart {
        notes,
        blocked: verdict.blocked,
    }
}

/// 启动的 agent 在其 `SubagentStart` hooks 说了些话时开场使用的 note：
/// 它们添加的 context，像 session 自己的那样包装并加 label
/// （[`context_note_texts`]），因为裸的 user message 会被读成启动它的
/// agent 说的话；以及 hooks 为该 agent 自身 transcript 准备的 cell ——
/// 没有添加 context 时仅 cell。对 sink 是纯的，[`turn_start`] 的模式；
/// hooks 什么都没说时为 `None`。
#[must_use]
pub fn subagent_start_note(
    hooks: &dyn HookSink,
    agent_id: &str,
    agent_type: &str,
    cancel: &CancelToken,
) -> Option<OpeningNote> {
    let started = hooks.subagent_start(agent_id, agent_type, cancel);
    OpeningNote::of(
        HookEvent::SubagentStart.name(),
        &started.contexts,
        started.report,
    )
}

/// 模型阅读 `additionalContext` 时的样子 —— Claude Code 的 `{hookName}
/// hook additional context:` label，因为它总是落在其他文本（调用自身的
/// 输出、用户的 prompt）旁边，绝不能与之混淆。
fn context_line(event: &str, contexts: &[String]) -> Option<String> {
    (!contexts.is_empty())
        .then(|| format!("{event} hook additional context: {}", contexts.join("\n")))
}

/// hook 的 `additionalContext` 作为 transcript label + 模型读到的
/// user 角色 wire 文本 —— 带 label 的行包在 system-reminder 包装里，
/// 这样脚本注入的事实绝不会被读成用户自己的话。
#[must_use]
pub fn context_note_texts(event: &str, contexts: &[String]) -> Option<(String, String)> {
    let line = context_line(event, contexts)?;
    Some((
        format!("{event} hook"),
        format!("<system-reminder>\n{line}\n</system-reminder>"),
    ))
}

/// `Stop`/`SubagentStop` block 的继续 feedback，作为 transcript label +
/// 模型读到的逐字 user 角色消息 —— Claude Code 的 `Stop hook feedback:`
/// 开头接 hook 的理由，然后是 hook 本身，codex 的 `hook_prompt` 以同样
/// 的方式命名其来源。dummy 场景也调用它，让离线的 cell 与实时的
/// 逐字节一致。
#[must_use]
pub fn stop_feedback_texts(block: &HookBlock) -> (String, String) {
    (
        "Stop hook".to_string(),
        format!(
            "{}{}",
            feedback_line(HookEvent::Stop.name(), &block.reason),
            hook_lines(block.hook.as_ref(), None)
        ),
    )
}

/// `PreToolUse` hook 的 `updatedInput` 在它重写的调用上留下的暗色行 ——
/// `Rewritten by PreToolUse hook`：cell 展示的是 hook 的参数，
/// 没有这行它们会被读成模型自己的。
fn rewritten_note(event: &str) -> String {
    format!("Rewritten by {event} hook")
}

/// hook 的 context 或 note 在 cell 上留下的暗色 `⎿` 来源行 ——
/// auto-mode classifier 的 `⎿ Allowed by auto mode classifier` 模式，
/// 命名其 hook 重写了调用（排在最前：cell 上的调用不是模型发出的那个）
/// 或添加了 context 的 `event`。
fn note_line(
    event: &str,
    rewritten: bool,
    warnings: &[String],
    context: Option<&String>,
    systems: &[String],
) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if rewritten {
        parts.push(rewritten_note(event));
    }
    if context.is_some() {
        parts.push(context_added_note(event));
    }
    parts.extend(systems.iter().cloned());
    parts.extend(warnings.iter().cloned());
    (!parts.is_empty()).then(|| parts.join(" · "))
}

impl HookSink for CommandHooks {
    fn pre_tool_use(&self, call: &ToolCallRequest, cancel: &CancelToken) -> PreToolVerdict {
        let payload = zeroth_model::hooks::pre_tool_use_payload(
            &self.live_context(),
            &call.name,
            &call.arguments,
            &call.id,
        );
        let outcome = self.dispatch(HookEvent::PreToolUse, Some(&call.name), &payload, cancel);
        if outcome.is_quiet() {
            return PreToolVerdict::default();
        }
        let context = context_line(HookEvent::PreToolUse.name(), &outcome.additional_context);
        let rewritten = outcome.updated_input.is_some();
        PreToolVerdict {
            blocked: outcome.block(),
            pre_approved: outcome.permission == Some(HookPermission::Allow),
            force_ask: outcome.permission == Some(HookPermission::Ask),
            updated_input: outcome.updated_input,
            note: note_line(
                HookEvent::PreToolUse.name(),
                rewritten,
                &outcome.warnings,
                context.as_ref(),
                &outcome.system_messages,
            ),
            context,
        }
    }

    fn post_tool_use(
        &self,
        call: &ToolCallRequest,
        outcome: &ToolOutcome,
        cancel: &CancelToken,
    ) -> PostToolVerdict {
        let payload = zeroth_model::hooks::post_tool_use_payload(
            &self.live_context(),
            &call.name,
            &call.arguments,
            &outcome.output,
            outcome.ok,
            &call.id,
        );
        post_verdict(
            HookEvent::PostToolUse,
            self.dispatch(HookEvent::PostToolUse, Some(&call.name), &payload, cancel),
        )
    }

    fn post_tool_use_failure(
        &self,
        call: &ToolCallRequest,
        outcome: &ToolOutcome,
        cancel: &CancelToken,
    ) -> PostToolVerdict {
        let payload = zeroth_model::hooks::post_tool_use_failure_payload(
            &self.live_context(),
            &call.name,
            &call.arguments,
            &outcome.output,
            &call.id,
        );
        post_verdict(
            HookEvent::PostToolUseFailure,
            self.dispatch(
                HookEvent::PostToolUseFailure,
                Some(&call.name),
                &payload,
                cancel,
            ),
        )
    }

    fn permission_prompt(
        &self,
        call: &ToolCallRequest,
        cancel: &CancelToken,
    ) -> Option<crate::permission::OnShown> {
        // 每个 prompt 都会经过这里，因此对于没有可交付 notifier 的
        // session，不构建任何东西。
        if self
            .file
            .select(HookEvent::Notification, Some("permission_prompt"))
            .handlers
            .is_empty()
        {
            return None;
        }
        let tool = zeroth_tools::display_name(&call.name);
        let hooks = self.clone();
        let cancel = cancel.clone();
        // 在 prompt 打开时于 loop 的线程上运行，这样 hook 本身
        // 进入该 lane：门的等待已经开始，而慢 notifier 运行期间给出的
        // 回答会被采纳，而不是被它堵在后面。同样处于本轮的 token 之下，
        // 因此 Esc 能回收卡住的 notifier，或丢弃仍在排队的
        // notifier（`docs/tools/hooks.md`）。
        let lane = self.handles.notifications.clone();
        Some(Box::new(move || {
            lane.push(
                cancel,
                Box::new(move |cancel| hooks.notify_permission_prompt(&tool, cancel)),
            );
        }))
    }

    fn permission_request(
        &self,
        call: &ToolCallRequest,
        cancel: &CancelToken,
    ) -> Option<HookPermissionVerdict> {
        let payload = zeroth_model::hooks::permission_request_payload(
            &self.live_context(),
            &call.name,
            &call.arguments,
            &call.id,
        );
        let outcome = self.dispatch(
            HookEvent::PermissionRequest,
            Some(&call.name),
            &payload,
            cancel,
        );
        match outcome.permission? {
            HookPermission::Allow => Some(HookPermissionVerdict::Allow {
                // 坏掉的兄弟 hook 的 warning 搭载在 note 上 —— 这是该裁决
                // 唯一的通道 —— 因此“我的 guard 坏了”从不会无声。
                // （无裁决的结果根本没有通道；其 warning 被丢弃，
                // 这是文档记载的 fail-open 姿态。）
                note: std::iter::once(allowed_note(
                    HookEvent::PermissionRequest.name(),
                    outcome.permission_reason.as_deref(),
                ))
                .chain(outcome.warnings)
                .collect::<Vec<_>>()
                .join(" · "),
            }),
            HookPermission::Deny => {
                // deny 总是把它的理由作为 block 的理由，因此
                // 回退分支只是守卫形状。
                let block = outcome.block().unwrap_or_else(|| HookBlock {
                    reason: outcome
                        .permission_reason
                        .unwrap_or_else(|| NO_REASON.to_string()),
                    hook: None,
                });
                let (display, result) = block_texts(
                    HookEvent::PermissionRequest.name(),
                    &block,
                    self.home.as_deref(),
                );
                Some(HookPermissionVerdict::Deny { display, result })
            }
            // 显式的 `ask` 是大声陈述出来的默认路径。
            HookPermission::Ask => None,
        }
    }

    fn subagent_start(
        &self,
        agent_id: &str,
        agent_type: &str,
        cancel: &CancelToken,
    ) -> HookContexts {
        let tagged = self.tagged(agent_id, agent_type);
        let payload = zeroth_model::hooks::subagent_start_payload(
            &tagged.live_context(),
            agent_id,
            agent_type,
        );
        let dispatch =
            tagged.dispatch_runs(HookEvent::SubagentStart, Some(agent_type), &payload, cancel);
        HookContexts {
            report: tagged.report(&dispatch),
            contexts: dispatch.outcome().additional_context,
        }
    }

    fn stop(
        &self,
        stop_hook_active: bool,
        last_message: &str,
        cancel: &CancelToken,
    ) -> StopVerdict {
        // sink 的标记决定事件 —— Claude Code 自己的规则（主 sink 用 `Stop`，
        // 存在 agent id 时用 `SubagentStop`）；subagent 事件按其 agent type
        // 匹配，主 sink 不匹配任何东西。
        let context = self.live_context();
        let (event, query, payload) = match (&context.agent_id, &context.agent_type) {
            (Some(id), Some(kind)) => (
                HookEvent::SubagentStop,
                Some(kind.clone()),
                zeroth_model::hooks::subagent_stop_payload(
                    &context,
                    id,
                    kind,
                    stop_hook_active,
                    last_message,
                ),
            ),
            _ => (
                HookEvent::Stop,
                None,
                zeroth_model::hooks::stop_payload(&context, stop_hook_active, last_message),
            ),
        };
        let dispatch = self.dispatch_runs(event, query.as_deref(), &payload, cancel);
        let report = self.report(&dispatch);
        let outcome = dispatch.outcome();
        // `continue: false` 的优先级高于 block（codex 的聚合规则）：
        // 一个说*停止一切*的 hook 不是在请求再来一轮。
        StopVerdict {
            block: if outcome.stopped {
                None
            } else {
                outcome.block()
            },
            report,
        }
    }

    fn stop_failure(&self, error: &str, details: &str, cancel: &CancelToken) -> Option<HookReport> {
        // session 的 turn，而非 subagent 的一轮：带标记的 sink 是
        // subagent 的（Claude Code 触发其 stop 事件的方式相同）。
        if self.context.agent_id.is_some() {
            return None;
        }
        let payload = zeroth_model::hooks::stop_failure_payload(
            &self.live_context(),
            error,
            details,
            details,
        );
        // 与参考实现一样，输出不决定任何事 —— cell 是 hooks 仍然说了
        // 什么：一条消息、一个坏掉的 hook。
        let dispatch = self.dispatch_runs(HookEvent::StopFailure, Some(error), &payload, cancel);
        self.report(&dispatch)
    }

    fn session_start(&self, cancel: &CancelToken) -> HookContexts {
        // 边界在 session 打开时于后台触发的内容 —— 先等待它
        // （Claude Code 的规则：第一个响应等待其 SessionStart
        // hooks），因此它的 context 属于本轮。
        let mut started = self.handles.started.take(cancel);
        // …然后是任何仍在排队的内容：边界无法触发的一个 source
        // （hooks 关闭、尚无真实后端）在这里运行，即 codex 的排空。
        for (source, payload) in self.queued_session_starts() {
            started = self.session_start_source(started, &source, &payload, cancel);
        }
        started
    }

    fn user_prompt_submit(&self, prompt: &str, cancel: &CancelToken) -> PromptVerdict {
        // loop 发起的 turn 的 prompt 是合成的，不是用户的 ——
        // 边界标记了它，该标记随跳过而清除。
        if self
            .handles
            .synthetic_turn
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            return PromptVerdict::default();
        }
        let payload = zeroth_model::hooks::user_prompt_submit_payload(&self.live_context(), prompt);
        // 无 matcher，两个参考实现的规则：每个配置的 group 都触发。
        let dispatch = self.dispatch_runs(HookEvent::UserPromptSubmit, None, &payload, cancel);
        let report = self.report(&dispatch);
        let outcome = dispatch.outcome();
        let blocked = outcome.block_reason.clone().or_else(|| {
            outcome.stopped.then(|| {
                outcome
                    .stop_reason
                    .clone()
                    .unwrap_or_else(|| NO_REASON.to_string())
            })
        });
        PromptVerdict {
            blocked,
            contexts: outcome.additional_context,
            report,
        }
    }

    fn session_end(&self, reason: &str) {
        let payload = zeroth_model::hooks::session_end_payload(&self.live_context(), reason);
        let selection = self.file.select(HookEvent::SessionEnd, Some(reason));
        let started = Instant::now();
        let cancel = CancelToken::new();
        // 最后，在任何已经显示过的 notification 之后 —— 在该事件
        // 自身的预算内，这样卡住的 notifier 无法卡住退出。
        if !selection.handlers.is_empty() {
            self.handles
                .notifications
                .wait_for_earlier(&cancel, Some(started + SESSION_END_BUDGET));
        }
        for handler in &selection.handlers {
            let remaining = SESSION_END_BUDGET.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                break;
            }
            // 每个 handler 获得事件预算剩余的部分，绝不超过
            // 它自己的 timeout（并且至少是零会破坏的 1 秒下限）。
            let capped = CommandHook {
                timeout_secs: handler.timeout_secs.min(remaining.as_secs().max(1)),
                ..handler.clone()
            };
            let _ = self.run_handler(&capped, &payload, &cancel);
        }
    }

    fn for_subagent(&self, agent_id: &str, agent_type: &str) -> Option<Arc<dyn HookSink>> {
        Some(Arc::new(self.tagged(agent_id, agent_type)))
    }

    fn home(&self) -> Option<&Path> {
        self.home.as_deref()
    }
}

/// `hooks.json` 的路径：`ZEROTH_HOOKS_FILE`，否则
/// `{config_home}/hooks.json`。与其他每个配置文件的解析方式一致。
#[must_use]
pub fn hooks_file_path(config_home: Option<&Path>) -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("ZEROTH_HOOKS_FILE") {
        return Some(PathBuf::from(path));
    }
    config_home.map(|dir| dir.join("hooks.json"))
}

#[cfg(test)]
mod tests;
