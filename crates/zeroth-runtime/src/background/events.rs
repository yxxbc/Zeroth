//! 后台事件与面向调用方/模型的结果类型。

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use crate::pty::session::SessionIo;
use zeroth_model::background::BgOrigin;

/// 注册表向事件循环报告的 shell 情况。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BgEvent {
    /// 一个 shell 已启动（或通过 Ctrl+B 接管），现在正在运行。
    Started {
        id: String,
        command: String,
        /// 模型提供的 `description` 参数（如有）。
        description: Option<String>,
        /// 是否由模型启动——它的完成会自动开启一个后续回合
        /// （`docs/tools/background.md`）。
        from_model: bool,
        /// 启动它的子代理（如果有）（`None` 表示主对话）。
        origin: Option<BgOrigin>,
    },
    /// 运行中 shell 的已完成行——按终端显示它们的方式折叠，
    /// 因此 `\r` 进度条会以完成状态到达一次，且不带转义序列
    /// （`docs/tools/interactive-shell.md`）；命令未写完的那一行
    /// 会在其退出时到达。
    Output { id: String, chunk: String },
    /// **TTY 会话**的当前屏幕——整体内容，而非增量：↓ 管理器
    /// 显示终端会显示的内容（`docs/tools/interactive-shell.md`）。
    /// 输出流动时限流发送，输出静止后再发送一次。
    Screen { id: String, text: String },
    /// shell 已退出：它的 `code`（被信号杀死时为 `None`）、
    /// 是否是注册表自己的 [`crate::background::BackgroundRegistry::kill`] 所为，以及
    /// 模型是否已经**观察到**该退出——某个 `bash_session`
    /// 调用报告了它——若是则不再欠完成通知
    /// （`docs/tools/interactive-shell.md`）。
    Exited {
        id: String,
        code: Option<i32>,
        killed: bool,
        observed: bool,
    },
    /// 一个无人等待的 TTY 会话停下来**请求输入**，该输入是在模型上次查看之后
    /// 打印的——在提示符处安静了 [`WAITING_NOTICE_QUIET`]——随后继续运行
    /// （`docs/tools/bash-tools.md`）。只发送一次，直到模型查看过该会话
    /// （[`SessionIo::take_unseen_prompt`]）才会再次发送。
    Waiting { id: String },
}

/// 成功启动的后台任务，用于面向模型的工具结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchedTask {
    /// 任务 id（`bvyo7tkbe`，……）——仅内部使用；启动文本改用会话的
    /// 过渡输出路径来称呼该 shell。
    pub id: String,
    /// 过渡输出的流去向——模型可以在运行中 `read` 它。
    pub output_path: PathBuf,
}

/// 已启动的 TTY 会话：任务，以及其启动调用所等待的会话状态——直接交出，
/// 这样调用无需在注册表中查找它（在注册表中，一个已经退出的命令可能已被移除）。
#[derive(Debug)]
pub struct TtyLaunch {
    pub task: LaunchedTask,
    pub io: Arc<SessionIo>,
}

/// [`crate::background::BackgroundRegistry::launch_tty`] 未能启动会话的原因。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TtyLaunchError {
    /// 此处无法为该命令提供终端——非 Unix 平台，或 `setsid` 与 helper
    /// 都无法使其成为控制终端。调用方改为在管道上运行它
    /// （`docs/tools/bash-tools.md`）。
    NoTerminal(String),
    /// 本可以启动会话却未启动：面向模型的原因（已在运行的过多，并会列出）。
    Refused(String),
}

/// 已完成 shell 在注册表通知板上的面向模型便笺，等待投递：事件循环
/// 在处理某 shell 的 `Exited` 事件时立即发布一条，**在途代理**在其每轮
/// 开始前取走通知板——因此被 `kill` 的服务器会在同一回合内被模型知晓——
/// 而回合边界处仍留在通知板上的便笺（模型从未看到它们）则改为驱动
/// 自动后续回合。参见 `docs/tools/background.md`。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PendingNotice {
    /// 便笺在通知板上的编号，按发布顺序——在途代理的投递回显所引用的编号
    /// （`StreamEvent::NoticeDelivered`，位于内核的流协议中），
    /// 这样循环会恰好在模型读取它的位置记录所持有的便笺单元
    /// （`docs/tools/background.md`）。
    pub seq: u64,
    /// 完整的上下文便笺（`BgCompletion::context_text`——已结算通知
    /// 会将其同一文本重放到之后每个回合的派生上下文中）。
    pub context: String,
    /// 该 shell 是否由模型启动（未被取走的此类便笺正是自动后续回合的依据）。
    pub from_model: bool,
    /// 这是哪个子代理的完成——其他情况为 `None`。当 `agentoutput` 报告先
    /// 把同一答案交给主代理时，它据此撤回（`docs/agents/agent-tools.md`
    /// *One notice per answer*）。
    pub agent: Option<String>,
    /// 该便笺所报告的退出（或提示符）属于哪个会话。先报告同一内容的
    /// 配套调用据此将其收回（`docs/tools/bash-tools.md` *One notice per exit*）。
    pub shell: Option<String>,
    /// 该便笺所称用户重新启动的那个子代理运行——其他情况为 `None`。
    /// 与 [`agent`](Self::agent) 分开保存：一旦主代理收到**那次**运行的
    /// 结束，该便笺即过期，而对在此之前那次运行的报告则不会动它
    /// （`docs/agents/agent-tools.md` *A resume is news when it starts*）。
    pub resumed: Option<String>,
    /// 对于代理便笺——[`agent`](Self::agent) 或 [`resumed`](Self::resumed)——
    /// 它所涉及的运行：完成所结束的那次运行，或恢复所开始的那次运行。
    /// 一份报告涵盖一次运行，因此它收回该次运行的完成，并把更早的几次
    /// 交还以继续携带（`docs/agents/agent-tools.md` *One notice per answer*）。
    pub run: Option<u64>,
}

/// 配套调用在其自身结果中报告的退出（[`crate::background::BackgroundRegistry::claim_exit`]）：
/// 该会话的输出（用于涵盖该退出的查看），以及它是如何结束的。
#[derive(Debug, Clone)]
pub struct ClaimedExit {
    pub io: Arc<SessionIo>,
    /// 该会话运行的命令——调用头部所命名的内容。
    pub command: String,
    /// 退出码——信号使其结束时为 `None`。
    pub code: Option<i32>,
    /// 是否由注册表自身的 kill 结束——用户的 `x`。
    pub killed: bool,
}

/// 已结束的会话，被记住，以便仍然引用它的配套调用在没有自己的
/// 退出可认领时（[`crate::background::BackgroundRegistry::ended`]、
/// `docs/tools/bash-tools.md` *One notice per exit*）说明它是如何结束的——
/// 以及它属于谁：其便笺已被读取，或是另一个对话要读的。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndedSession {
    /// 退出码——信号使其结束时为 `None`。
    pub code: Option<i32>,
    /// 是否由注册表自身的 kill 结束。
    pub killed: bool,
    /// 某个调用的报告是否涵盖了该退出（`bashwait` 中的 `Exit code: N`）——
    /// 未欠任何便笺。
    pub observed: bool,
    /// 便笺属于谁：启动它的子代理的，或 `None`——主代理的；无法再听到它的
    /// 启动者也会留给主代理。
    pub reader: Option<String>,
}

/// 当会话便笺进入启动子代理自己的队列时，它是否仍被欠
/// （[`crate::background::BackgroundRegistry::take_shell_notice`]）。
#[derive(Debug)]
pub enum ShellNotice {
    /// 某个配套调用已经报告了便笺所述内容：不欠任何便笺。
    Covered,
    /// 欠——以该便笺编号表示，取自通知板自身的计数（循环据此持有便笺单元），
    /// 对于退出还带上认领所需的内容：二者随便笺一起传递，以便启动者自己的
    /// 调用可以将其从队列中收回。
    Owed { seq: u64, exit: Option<ClaimedExit> },
}

/// 后台会话在提示符处必须安静多久，才会告诉模型它正在等待
/// （[`BgEvent::Waiting`]）——纯等待自身的耐心
/// （[`crate::pty::settle::WAIT_PROMPT_QUIET`]）：足够长，使得在输出中途
/// 暂停的程序不会被误认为在提问。
pub const WAITING_NOTICE_QUIET: Duration = crate::pty::settle::WAIT_PROMPT_QUIET;

/// 模型工具执行器所触及的运行中会话（[`crate::background::BackgroundRegistry::session`]）。
#[derive(Clone)]
pub struct SessionHandle {
    /// 共享的输出视图与退出握手。
    pub io: Arc<SessionIo>,
    /// 它运行的命令——权限提示和错误消息所命名的内容。
    pub command: String,
}

impl std::fmt::Debug for SessionHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionHandle")
            .field("command", &self.command)
            .finish_non_exhaustive()
    }
}
