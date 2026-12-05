//! 后台 shell 进程 —— `run_in_background`、Ctrl+B 以及 ↓ 管理器背后的
//! 边界注册表（见 `docs/tools/background.md`）。
//!
//! [`BackgroundRegistry`] 是一个可克隆的句柄，由事件循环、模型工具执行器
//! （`zeroth_kernel::exec`）和 `!` shell 运行器（`src/tui/shell.rs`）共享。启动
//! （或对 Ctrl+B 而言，收养）一条命令会生成一个拥有该子进程的**监控线程**：
//! 它按到达顺序合并 stdout/stderr 管道，把已完成的行以终端会呈现的方式折叠后
//! 流式输出（[`crate::pty::fold`]）为 [`BgEvent::Output`]，将每个字节分流到
//! 会话 `tasks` 目录下任务的 `{id}.output` 文件
//! （`zeroth_fs::scratchpad::tasks_dir`，以便模型可以 `read` 中间输出），并在
//! 子进程死亡时报告 [`BgEvent::Exited`]。事件走它们自己的 tokio channel ——
//! 一个专用的 `select!` 源 —— 因为后台 shell 的生命周期超过轮次：每次
//! 中断/`/clear` 都会替换回复通道，而这些事件必须在那之后存活。
//!
//! 像终端视口一样的边界代码：进程/文件 I/O 由下面的进程生成测试（真实的
//! `sh`，与工具执行器一致）和 `scripts/smoke.sh` 验证；它所喂给的纯状态位于
//! `zeroth_app::app`。

#![cfg_attr(not(unix), allow(dead_code, unused_variables, unused_imports))]

use crate::RoutedNotes;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::File;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;
pub use zeroth_model::types::exit_outcome;

use tokio::sync::mpsc::UnboundedSender;

use crate::pty::keys::InputChunk;
use crate::pty::session::{Finish, SessionIo};
use zeroth_model::cancel::CancelToken;

/// 后台 shell 的启动来源（当不是主对话时）：启动它的**子代理**的注册表 id
/// （以便边界能把完成通知路由回该代理的运行循环）及其类型标签（用于显示 ——
/// 管理器的 `From:` 字段和通知单元格的 ` · from the {type} agent` 后缀）。
/// 处处为 `None` = 主对话，即该功能引入前的形态。见 `docs/tools/background.md`。
pub use zeroth_model::background::BgOrigin;

mod events;
pub use events::{
    BgEvent, ClaimedExit, EndedSession, LaunchedTask, PendingNotice, SessionHandle, ShellNotice,
    TtyLaunch, TtyLaunchError, WAITING_NOTICE_QUIET,
};

/// [`BackgroundRegistry::register`] 的结果 —— 任务及其会话状态。
struct Registered {
    task: LaunchedTask,
    io: Arc<SessionIo>,
}

/// 没有任何调用报告过的退出 —— 监控线程在无人等待时将其定稿，或正在等待的调用
/// 报告了别的东西 —— 其通知可能尚未到达模型。它连同会话的输出一起保留，直到该
/// 通知被读取，或一个指名该会话的伴随调用自行报告了该退出
/// （[`BackgroundRegistry::claim_exit`]，`docs/tools/bash-tools.md` *One notice per
/// exit*）：会话可能在模型正在写对它的调用时结束，否则该调用只能回答：该 id
/// 什么都不存在。
struct UnreadExit {
    io: Arc<SessionIo>,
    command: String,
    code: Option<i32>,
    killed: bool,
    /// 启动该会话的子代理 —— 主代理为 `None` —— 该通知会绑定到其队列，
    /// 直到循环发布或路由它。
    owner: Option<String>,
    note: ExitNote,
}

impl UnreadExit {
    /// 该通知是否归 `caller` 取回 —— 归其读者？未发布的通知绑定到启动者的队列；
    /// 已发布的通知位于主代理的看板上。任何其他人认领它，都会让其读者永远听不到
    /// 命令是如何结束的。
    fn claimable_by(&self, caller: Option<&str>) -> bool {
        match self.note {
            ExitNote::Unposted => self.owner.as_deref() == caller,
            ExitNote::Posted(_) => caller.is_none(),
            ExitNote::Claimed => false,
        }
    }
}

/// 某个 [`UnreadExit`] 的通知所处的状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExitNote {
    /// 事件循环尚未发布它。
    Unposted,
    /// 已作为此 [`PendingNotice::seq`] 放到看板上，未读。
    Posted(u64),
    /// 一个伴随调用在循环发布其通知之前报告了该退出：不欠任何通知。
    Claimed,
}

/// 注册表保留多少个 [`EndedSession`] —— 最新的若干个，是
/// [`MAX_TTY_SESSIONS`] 的数倍：模型仍会指名的会话都是它记得的。
const ENDED_SESSIONS_KEPT: usize = 64;

/// 任务 id 所用的 base36 字母表。
const TASK_ID_ALPHABET: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";

/// 一个 Claude-Code 风格的任务 id —— `b` 前缀 + 8 个 base36 小写字符
/// （`bvyo7tkbe`）。对 `seed` 是确定性的（纯函数，因此格式可测试）；
/// 注册表在每次启动时喂入新的熵，并对罕见的碰撞重新抽取。见
/// `docs/tools/background.md`。
fn task_id(seed: u64) -> String {
    let mut mixed = splitmix64(seed);
    let mut id = String::with_capacity(9);
    id.push('b');
    for _ in 0..8 {
        id.push(TASK_ID_ALPHABET[(mixed % 36) as usize] as char);
        mixed /= 36;
    }
    id
}

/// 一次 id 抽取的新鲜熵：墙上时钟纳秒 ⊕ pid ⊕ 启动计数器 —— 即 `session_id`
/// 模式（足够唯一，不引入 rand 依赖）；计数器让同一时钟滴答内的两次抽取彼此分开，
/// 而 [`splitmix64`] 让它们看起来互不相关。
fn entropy_seed(counter: u64) -> u64 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    let folded = (nanos as u64) ^ ((nanos >> 64) as u64);
    folded ^ (u64::from(std::process::id()) << 32) ^ counter
}

/// SplitMix64 —— 经典的一次性混合器：连续的种子（启动计数器）输出看起来
/// 互不相关，因此 id 永远不会读起来像一个序列。
fn splitmix64(seed: u64) -> u64 {
    let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// 当没有输出到达时，监控线程每隔多久醒来轮询其子进程 / kill 标志 ——
/// 足够短，使退出和 kill 能及时浮现。
const MONITOR_POLL_INTERVAL: Duration = Duration::from_millis(20);

/// 一个已注册任务在共享状态中的样子（子进程本身由其监控线程拥有）。
struct Task {
    /// 子进程的进程组 id（== 其 pid —— 它领导自己的进程组），因此一次 kill
    /// 能收割整棵进程树，与 `llm::exec` 的组 kill 完全一致。
    pgid: u32,
    /// 由 [`BackgroundRegistry::kill`] 触发；监控线程轮询它并 kill 整个组 ——
    /// 这是直接 unix 组 kill 之外的可移植路径。
    kill: CancelToken,
    /// 由 [`BackgroundRegistry::kill`] 在进程死亡前设置，使监控线程报告
    /// `killed: true`（用户停止，而非失败）。
    killed: bool,
    /// 进程已退出 —— 其退出正等待某个 `bash_session` 调用定稿 —— 因此任何 kill
    /// 都不得再指向（可复用的）组 id。
    exited: bool,
    /// 监控线程与模型的调用共享的东西：输出的两个视图，以及退出握手
    /// （`pty::session`）。
    io: Arc<SessionIo>,
    /// 一个 TTY 会话的写入端 —— 输入到达其终端的唯一途径。
    /// 管道任务为 `None`，其 stdin 是 `/dev/null`。
    input: Option<mpsc::Sender<WriteOp>>,
    /// 一个 TTY 会话的终端（其 master 上的一个句柄），保留用于读取程序的
    /// [`LineMode`](crate::pty::spawn::LineMode) —— 模型键入的内容是否已到达它。
    terminal: Option<File>,
    /// 启动事实，保留用于稍后的公告（一个 `tty` 调用仅在其会话存活超过该调用后
    /// 才公告它）。
    launch: Launch,
    /// 任务启动的时刻 —— `bashlist` 显示它已运行多久。
    started: std::time::Instant,
}

impl Task {
    /// 此任务的停止请求去向 —— 在注册表锁下获取，释放后再执行。
    fn stop_target(&self) -> StopTarget {
        match &self.terminal {
            Some(terminal) => StopTarget::Session {
                sid: self.pgid,
                terminal: terminal.try_clone().ok(),
            },
            None => StopTarget::Group(self.pgid),
        }
    }
}

/// 停止请求的去向（[`BackgroundRegistry::signal`]、[`BackgroundRegistry::kill`]）。
enum StopTarget {
    /// 一个管道任务：其进程组。
    Group(u32),
    /// 一个 TTY 会话：其中的每个进程。其终端（master 上的一个句柄）在停止执行
    /// 期间一直持有，这样会话进程赖以被找到的名字不会在此期间被传给另一个终端
    /// （[`signal_session`]）。
    Session { sid: u32, terminal: Option<File> },
}

impl StopTarget {
    fn signal(&self, signal: &str) {
        match self {
            Self::Group(pgid) => signal_group(*pgid, signal),
            Self::Session { sid, terminal } => signal_session(*sid, terminal.as_ref(), signal),
        }
    }

    fn kill(&self) {
        match self {
            Self::Group(pgid) => kill_group(*pgid),
            Self::Session { sid, terminal } => kill_session(*sid, terminal.as_ref()),
        }
    }
}

/// 一个 [`BgEvent::Started`] 对任务的描述。
#[derive(Clone)]
struct Launch {
    command: String,
    description: Option<String>,
    from_model: bool,
    origin: Option<BgOrigin>,
}

/// 对 TTY 会话终端的一次写入：原样字节（终端的查询回复），或某次调用键入的键
/// —— 按人会键入的方式键入（[`type_keys`]），键发出后会话收到通知
/// （[`SessionIo::typed`]）。
#[derive(Debug)]
enum WriteOp {
    Bytes(Vec<u8>),
    Keys {
        chunks: Vec<InputChunk>,
        io: Arc<SessionIo>,
    },
}

/// 写入端每隔多久询问程序是否已读取它键入的键（[`type_keys`]）。
const KEY_READ_POLL: Duration = Duration::from_micros(250);

/// 可同时运行的最大 TTY 会话数。多一个会被拒绝，并附上正在运行的列表，
/// 而不是任由被遗忘的 REPL 无人看管地堆积（`docs/tools/interactive-shell.md`）。
pub const MAX_TTY_SESSIONS: usize = 16;

/// 输出流动时，TTY 会话的屏幕最多每隔多久发送给 ↓ 管理器一次 ——
/// 每次都是整屏重发，因此一次洪流每秒最多十次，而不是每个 chunk 一次。
const SCREEN_EVENT_INTERVAL: Duration = Duration::from_millis(100);

/// 被抬起的 Ctrl+B 闩锁指向什么。在批量可以同时运行多条命令之前，该闩锁只是
/// 一个 bool，第一个轮询的运行器会取走它；有了重叠调用后，TUI 知道它把提示画在
/// **哪个单元格**下，因此能说明这一点，而不去打扰兄弟运行器。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
enum BackgroundRequest {
    /// 没有闩锁。
    #[default]
    Lowered,
    /// 任何前台运行都可以取走它 —— 代理组的等待循环、`!` shell，或单元格不指名
    /// 调用 id 的命令。
    Any,
    /// 只有该调用的运行可以取走它：提示画在其运行单元格下方的那个调用。
    Call(String),
}

struct Inner {
    /// 启动计数器 —— 混入每次 id 抽取的熵种子，使同一时钟滴答内的两次启动仍不同。
    next_id: u64,
    tasks: HashMap<String, Task>,
    /// Ctrl+B 闩锁：前台命令运行时循环抬起它；运行器的轮询循环消费它
    /// （见 `docs/tools/background.md`）。
    background_request: BackgroundRequest,
    /// 完成通知看板（见 [`PendingNotice`]）。
    pending_notices: Vec<PendingNotice>,
    /// 最近一次发放的 [`PendingNotice::seq`]。
    notice_seq: u64,
    /// 某些报告在任何模型读到之前从看板取回的通知
    /// （[`retract_agent_notice`](BackgroundRegistry::retract_agent_notice)）：
    /// 循环为它们持有的单元格也不再欠发
    /// （[`take_retracted`](BackgroundRegistry::take_retracted)）。以编号记录，
    /// 因此一次撤回只会损失它取回的那条通知。
    retracted: HashSet<u64>,
    /// 没有任何调用报告过的退出，按会话 id 索引，直到其通知被读取
    /// （见 [`UnreadExit`]）。
    unread_exits: HashMap<String, UnreadExit>,
    /// 最新结束的会话，最旧的在前（见 [`EndedSession`]）。
    ended: VecDeque<(String, EndedSession)>,
    /// `{id}.output` 中间文件所在的位置。
    dir: PathBuf,
}

impl Inner {
    /// 给一条通知编号并放到看板上 —— `notice` 按发布者的标记，其
    /// [`seq`](PendingNotice::seq) 在此分配。
    fn push_notice(&mut self, mut notice: PendingNotice) -> u64 {
        self.notice_seq += 1;
        notice.seq = self.notice_seq;
        self.pending_notices.push(notice);
        self.notice_seq
    }

    /// 把看板上所有尚未被取走且满足 `matches` 的通知取走，并记住每条的编号为
    /// 已撤回。返回是否曾有任何通知在那里。
    fn retract(&mut self, matches: impl Fn(&PendingNotice) -> bool) -> bool {
        let before = self.pending_notices.len();
        let retracted = &mut self.retracted;
        self.pending_notices.retain(|notice| {
            let take = matches(notice);
            if take {
                retracted.insert(notice.seq);
            }
            !take
        });
        self.pending_notices.len() != before
    }

    /// 记住会话 `id` 是如何结束的，并忘记超过 [`ENDED_SESSIONS_KEPT`] 的最旧记录。
    fn remember_ended(&mut self, id: &str, ended: EndedSession) {
        if self.ended.len() == ENDED_SESSIONS_KEPT {
            self.ended.pop_front();
        }
        self.ended.push_back((id.to_string(), ended));
    }

    /// [`retract`](Self::retract) 会话 `id` 的所有通知。
    fn retract_shell(&mut self, id: &str) -> bool {
        self.retract(|notice| notice.shell.as_deref() == Some(id))
    }

    /// 插入一个未读退出，同时限制保留的 `Arc<SessionIo>` 句柄数量，
    /// 使长期运行的会话即使有许多已退出的后台 shell 也保持有界。
    fn push_unread_exit(&mut self, id: String, exit: UnreadExit) {
        const UNREAD_EXITS_MAX: usize = 32;
        if !self.unread_exits.contains_key(&id)
            && self.unread_exits.len() >= UNREAD_EXITS_MAX
            && let Some(evict_id) = self
                .unread_exits
                .iter()
                .find(|(_, e)| !matches!(e.note, ExitNote::Unposted))
                .or_else(|| self.unread_exits.iter().next())
                .map(|(k, _)| k.clone())
        {
            self.unread_exits.remove(&evict_id);
        }
        self.unread_exits.insert(id, exit);
    }
}

/// 共享的后台 shell 注册表（见模块文档）。
#[derive(Clone)]
pub struct BackgroundRegistry {
    inner: Arc<Mutex<Inner>>,
    events: UnboundedSender<BgEvent>,
    /// 终端分离辅助程序（`crate::subprocess`），由 `main.rs` 传入。注册表是每个
    /// 运行器都已共享的 shell 基础设施句柄，因此它也携带该辅助程序：[`launch`]
    /// 通过它生成进程，执行器 / `!` 运行器则通过 [`detach_helper`] 读回它。
    ///
    /// [`launch`]: BackgroundRegistry::launch
    /// [`detach_helper`]: BackgroundRegistry::detach_helper
    detach: Option<PathBuf>,
    /// 是否允许命令拥有自己的终端 —— 默认开启（`docs/tools/bash-tools.md`）；
    /// 关闭后，所有命令都在管道上运行
    /// （[`without_terminals`](BackgroundRegistry::without_terminals)）。
    terminals: bool,
    /// 用户的密钥（`docs/state/secrets.md`），在附加后：任务报告的内容在离开
    /// 注册表之前会被脱敏（[`with_secrets`](BackgroundRegistry::with_secrets)）。
    secrets: Option<zeroth_model::secrets::SecretRegistry>,
    /// 会话的子代理，在附加后：子代理的 shell 把它的退出报告给该代理自己的队列，
    /// 因此该代理自己的调用就在那里认领它
    /// （[`claim_exit`](BackgroundRegistry::claim_exit)、
    /// [`with_routed_notes`](BackgroundRegistry::with_routed_notes)）。
    /// 注册表从不指名代理类型；它持有接缝。
    notes: Option<std::sync::Arc<dyn RoutedNotes>>,
    /// 命令运行所在的目录 —— 会话的 `/cd` 句柄（`docs/state/change-directory.md`）。
    /// `None` 表示进程 cwd。
    work_dir: Option<zeroth_fs::workdir::WorkDir>,
}

impl std::fmt::Debug for BackgroundRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BackgroundRegistry").finish_non_exhaustive()
    }
}

impl BackgroundRegistry {
    /// 一个在 `events` 上报告并把输出文件分流到 `dir` 的注册表
    /// （在首次启动时惰性创建；失败只是跳过文件）。
    #[must_use]
    pub fn new(events: UnboundedSender<BgEvent>, dir: PathBuf) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                next_id: 0,
                tasks: HashMap::new(),
                background_request: BackgroundRequest::Lowered,
                pending_notices: Vec::new(),
                notice_seq: 0,
                retracted: HashSet::new(),
                unread_exits: HashMap::new(),
                ended: VecDeque::new(),
                dir,
            })),
            events,
            detach: None,
            terminals: true,
            secrets: None,
            notes: None,
            work_dir: None,
        }
    }

    /// 让此注册表启动的每个 shell 都指向会话的工作目录
    /// （`docs/state/change-directory.md`）：在每次启动时读取，因此会话中途的
    /// `/cd` 会影响到下一条命令。
    #[must_use]
    pub fn with_work_dir(mut self, dir: zeroth_fs::workdir::WorkDir) -> Self {
        self.work_dir = Some(dir);
        self
    }

    /// 现在启动的进程所运行的目录：会话的 `/cd` 句柄，否则进程 cwd。公开是因为
    /// `!` 运行器也会读取它，这样两个 shell 永远不会产生分歧
    /// （`docs/state/change-directory.md`）。
    #[must_use]
    pub fn work_dir(&self) -> std::path::PathBuf {
        self.work_dir.as_ref().map_or_else(
            || std::env::current_dir().unwrap_or_default(),
            |dir| dir.path(),
        )
    }

    /// 附加用户的密钥（`docs/state/secrets.md`）：任务的命令保持脱敏 —— 列表、
    /// 管理器与通知读取模型写入的占位符 —— 其输出和屏幕在前往事件循环的途中
    /// 脱敏。
    #[must_use]
    pub fn with_secrets(mut self, secrets: zeroth_model::secrets::SecretRegistry) -> Self {
        self.secrets = Some(secrets);
        self
    }

    /// 附加会话的子代理：子代理的 shell 向该代理自己的队列报告，因此该代理的认领
    /// 会在那里找到其退出（[`claim_exit`](Self::claim_exit)，
    /// `docs/tools/bash-tools.md` *One notice per exit*）。
    #[must_use]
    pub fn with_routed_notes(mut self, notes: std::sync::Arc<dyn RoutedNotes>) -> Self {
        self.notes = Some(notes);
        self
    }

    /// 已附加的密钥 —— 每个运行器都已共享的 shell 基础设施句柄像携带分离辅助程序
    /// 一样携带它们，因此执行器、`!` 运行器和每个 backend 构建都到达同一个存储
    /// （`docs/state/secrets.md`）。
    #[must_use]
    pub fn secrets(&self) -> Option<&zeroth_model::secrets::SecretRegistry> {
        self.secrets.as_ref()
    }

    /// 把已附加密钥的值从 `text` 中脱敏后的结果 —— 未附加时就是它本身。
    fn redact(&self, text: String) -> String {
        match &self.secrets {
            Some(secrets) => secrets.redact(&text),
            None => text,
        }
    }

    /// 一个不给任何命令终端的注册表：所有命令都在管道上运行，就像终端成为默认
    /// 之前那样（`docs/tools/bash-tools.md`）—— 供想要如此的嵌入方使用，也供
    /// 后备方案自己的测试使用。于是 [`launch_tty`](Self::launch_tty) 会返回
    /// [`TtyLaunchError::NoTerminal`]。
    #[must_use]
    pub fn without_terminals(mut self) -> Self {
        self.terminals = false;
        self
    }

    /// 安装终端分离辅助程序 —— TUI 自己的二进制（`crate::subprocess`），这是在
    /// `setsid` 二进制缺失（macOS）时仍能让 `/dev/tty` 密码提示（`sudo`）快速失败
    /// 的后备层级。`main.rs` 在启动时解析一次 `current_exe`，测试则安装 cargo 在
    /// 它们旁边构建的二进制；没有它，链条只是更短。
    #[must_use]
    pub fn with_detach_helper(mut self, helper: Option<PathBuf>) -> Self {
        self.detach = helper;
        self
    }

    /// 此注册表生成进程时经由的终端分离辅助程序，供其他运行器（模型工具执行器、
    /// `!` shell）也经由它生成进程。
    #[must_use]
    pub fn detach_helper(&self) -> Option<PathBuf> {
        self.detach.clone()
    }

    /// 将 `command` 作为后台任务生成：模型的 shell
    /// （[`crate::subprocess::tool_shell`]）在自己的进程组中（以便一次 kill
    /// 收割整棵树），在自己的线程上监控。返回面向模型结果的中间输出路径。
    ///
    /// # Errors
    /// shell 无法启动时返回生成错误文本。
    pub fn launch(
        &self,
        command: &str,
        description: Option<String>,
        from_model: bool,
    ) -> Result<LaunchedTask, String> {
        self.launch_from(command, description, from_model, None)
    }

    /// 带启动子代理归属的 [`launch`](BackgroundRegistry::launch)：`origin` 随
    /// `Started` 事件进入共享 shell 列表，因此每个会话视图都能显示该 shell 从何
    /// 而来，边界也能把它的完成通知路由回启动者（`docs/tools/background.md`）。
    ///
    /// # Errors
    /// shell 无法启动时返回生成错误文本。
    pub fn launch_from(
        &self,
        command: &str,
        description: Option<String>,
        from_model: bool,
        origin: Option<BgOrigin>,
    ) -> Result<LaunchedTask, String> {
        // 组 + 终端成员资格（以及 stdio）来自
        // `subprocess::spawn_detached_shell`：它自己的进程组（pgid == pid），
        // 使 kill() 也能收割孙进程；没有控制终端，使 `/dev/tty` 提示会报错而不是
        // 把任务卡死（见 `crate::subprocess`，即 `llm::exec` 模式）。
        let dir = self.work_dir();
        let mut child = crate::subprocess::spawn_detached_in_dir(
            self.detach.as_deref(),
            crate::subprocess::tool_shell(),
            command,
            &dir,
        )
        .map_err(|err| format!("failed to run command: {err}"))?;

        // 在各自的线程上排空两个管道（健谈的命令绝不能因管道写满而阻塞），
        // 把原始 chunk 转发给监控线程按到达顺序合并 —— 与 `llm::exec::run_bash`
        // 同一形态。
        let (chunk_tx, chunk_rx) = mpsc::channel::<Vec<u8>>();
        if let Some(pipe) = child.stdout.take() {
            let tx = chunk_tx.clone();
            std::thread::spawn(move || drain_pipe(pipe, &tx));
        }
        if let Some(pipe) = child.stderr.take() {
            let tx = chunk_tx.clone();
            std::thread::spawn(move || drain_pipe(pipe, &tx));
        }
        drop(chunk_tx);

        Ok(self
            .register(
                Launch {
                    command: command.to_string(),
                    description,
                    from_model,
                    origin,
                },
                child,
                chunk_rx,
                Vec::new(),
                Terminal::Pipe,
                true,
            )
            .task)
    }

    /// 在一个**自己的伪终端**中启动 `command` —— 一个由模型用 `bash_session`
    /// 键入的交互式会话（`docs/tools/interactive-shell.md`）。会话立即注册，但
    /// **公告**（`Started`）只在 `announce` 指示时进行：一个在前台等待的 `tty`
    /// 调用仅在其存活超过该调用时才公告它（[`announce`](Self::announce)），
    /// 因此在自己调用内就完成的命令根本不会出现在页脚或管理器中。
    ///
    /// # Errors
    /// [`TtyLaunchError::Refused`] 并附面向模型的理由 —— 已在运行的会话太多，
    /// 并列出它们 —— 或在此处无法给命令终端时返回
    /// [`TtyLaunchError::NoTerminal`]。
    pub fn launch_tty(
        &self,
        command: &str,
        description: Option<String>,
        origin: Option<BgOrigin>,
        announce: bool,
    ) -> Result<TtyLaunch, TtyLaunchError> {
        self.launch_tty_in(command, description, origin, announce, None)
    }

    /// [`launch_tty`](BackgroundRegistry::launch_tty)，会话启动在 `dir` 中 ——
    /// 即运行中调用的执行器为此命令解析出的目录。`None` 表示注册表自己的
    /// `/cd` 句柄，否则为进程 cwd（`docs/state/change-directory.md`）。
    ///
    /// # Errors
    /// 同 [`launch_tty`](BackgroundRegistry::launch_tty)。
    pub fn launch_tty_in(
        &self,
        command: &str,
        description: Option<String>,
        origin: Option<BgOrigin>,
        announce: bool,
        dir: Option<&std::path::Path>,
    ) -> Result<TtyLaunch, TtyLaunchError> {
        if !self.terminals {
            return Err(TtyLaunchError::NoTerminal(
                "this registry gives no command a terminal".to_string(),
            ));
        }
        let running = self.running_ttys();
        if running.len() >= MAX_TTY_SESSIONS {
            let list: Vec<String> = running
                .iter()
                .map(|(id, command)| format!("{id} ({command})"))
                .collect();
            return Err(TtyLaunchError::Refused(format!(
                "{MAX_TTY_SESSIONS} sessions are already running — stop one with bashkill \
                 first: {}",
                list.join(", ")
            )));
        }
        #[cfg(unix)]
        {
            let no_terminal = |err: std::io::Error| {
                TtyLaunchError::NoTerminal(format!(
                    "failed to start the command in a terminal: {err}"
                ))
            };
            let dir = dir.map_or_else(|| self.work_dir(), std::path::Path::to_path_buf);
            let mut session =
                crate::pty::spawn::spawn_dir(self.detach.as_deref(), command, Some(&dir))
                    .map_err(no_terminal)?;
            // 命令一旦启动，设置失败就绝不能被报告为“没有终端”：否则调用方会在
            // 管道上第二次运行该命令。改为拆掉已启动的会话。
            let (reader, probe) = prepare_pty_handles(&mut session, File::try_clone)?;
            // 终端的输出：单一流（stdout 与 stderr 共享终端），读取直到会话放开
            // 它（`EIO`）。
            let (chunk_tx, chunk_rx) = mpsc::channel::<Vec<u8>>();
            std::thread::spawn(move || drain_pipe(reader, &chunk_tx));
            // 它的输入：一个写入线程，因为当程序未在读取时终端写入会阻塞，
            // 而任何调用都不能持有状态阻塞。
            let (input_tx, input_rx) = mpsc::channel::<WriteOp>();
            let writer = session.master;
            std::thread::spawn(move || write_terminal(writer, &input_rx));
            let registered = self.register(
                Launch {
                    command: command.to_string(),
                    description,
                    from_model: true,
                    origin,
                },
                session.child,
                chunk_rx,
                Vec::new(),
                Terminal::Tty {
                    input: input_tx,
                    terminal: probe,
                },
                announce,
            );
            Ok(TtyLaunch {
                task: registered.task,
                io: registered.io,
            })
        }
        #[cfg(not(unix))]
        {
            let _ = (command, description, origin, announce);
            Err(TtyLaunchError::NoTerminal(
                "a terminal needs a Unix pseudo-terminal".to_string(),
            ))
        }
    }

    /// 收养一个**正在运行的**前台命令（Ctrl+B 转移）：在运行中途接管其子进程和
    /// 管道 channel，把迄今已读的输出（`prior`）重放进任务的流 + 文件，确保不
    /// 丢失。调用方自己的管道读取线程继续喂给 `chunk_rx`，并在 EOF 时自行退出。
    /// 始终归主对话所有（只有主轮次的前台运行器会轮询 Ctrl+B 闩锁 —— 子代理的
    /// 执行器从不移交）。见 `docs/tools/background.md`。
    pub fn adopt(
        &self,
        command: &str,
        description: Option<String>,
        from_model: bool,
        child: Child,
        chunk_rx: mpsc::Receiver<Vec<u8>>,
        prior: Vec<u8>,
    ) -> LaunchedTask {
        self.register(
            Launch {
                command: command.to_string(),
                description,
                from_model,
                origin: None,
            },
            child,
            chunk_rx,
            prior,
            Terminal::Pipe,
            true,
        )
        .task
    }

    /// [`launch_from`]/[`launch_tty`]/[`adopt`] 共用的尾部：分配 id、打开中间
    /// 输出文件、记录任务、公告它（当有要求时），并把子进程交给其监控线程。
    ///
    /// [`launch_from`]: BackgroundRegistry::launch_from
    /// [`launch_tty`]: BackgroundRegistry::launch_tty
    /// [`adopt`]: BackgroundRegistry::adopt
    fn register(
        &self,
        mut launch: Launch,
        child: Child,
        chunk_rx: mpsc::Receiver<Vec<u8>>,
        prior: Vec<u8>,
        terminal: Terminal,
        announce: bool,
    ) -> Registered {
        // 命令是展开后运行的，其描述也是如此（执行器会展开调用中的每个字符串）；
        // 从这之后所有指名它们的地方 —— 列表、管理器、提示详情、完成通知和模型的
        // 通知 —— 都读取模型写入的占位符（docs/state/secrets.md）。
        launch.command = self.redact(launch.command);
        launch.description = launch.description.map(|text| self.redact(text));
        let kill = CancelToken::new();
        let (input, terminal, tty) = match terminal {
            Terminal::Pipe => (None, None, false),
            Terminal::Tty { input, terminal } => (Some(input), Some(terminal), true),
        };
        // 监控线程在输出到达时读取终端的行模式；它有自己的句柄，
        // 因此做这件事时从不需要获取注册表锁。
        let monitor_terminal = terminal.as_ref().and_then(|t| t.try_clone().ok());
        // 一个由其启动调用等待的 TTY 会话生来就是等待者，因此早在调用到达其等待
        // 之前发生的退出仍归该调用报告（`pty::session`）。
        let io = Arc::new(if tty && !announce {
            SessionIo::waited(tty)
        } else {
            SessionIo::new(tty)
        });
        // 被收养命令迄今的输出已在会话中，任何人都能查看：移交它的调用已把它作为
        // 模型所见报告过，之后的查看只是新增部分（docs/tools/bash-tools.md）。
        // 监控线程把它重放到文件和事件循环，而不是第二次放进会话。
        if !prior.is_empty() {
            let _ = io.absorb(&prior);
        }
        let (id, output_path) = {
            let mut inner = self.inner.lock().expect("registry lock");
            // 抽取一个新的 Claude-Code 风格 id，若与仍在运行的任务发生
            // （极其罕见的）碰撞则重新抽取。
            let id = loop {
                inner.next_id += 1;
                let candidate = task_id(entropy_seed(inner.next_id));
                if !inner.tasks.contains_key(&candidate) {
                    break candidate;
                }
            };
            let path = inner.dir.join(format!("{id}.output"));
            inner.tasks.insert(
                id.clone(),
                Task {
                    pgid: child.id(),
                    kill: kill.clone(),
                    killed: false,
                    exited: false,
                    io: Arc::clone(&io),
                    input: input.clone(),
                    terminal,
                    launch: launch.clone(),
                    started: std::time::Instant::now(),
                },
            );
            (id, path)
        };
        // 尽力而为的分流（tee）文件 —— 失败只会失去中间读取路径。
        if let Some(parent) = output_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        // 仅属主可读：日志是原始输出，命令可能把密钥值打印进去
        // （docs/state/secrets.md）—— 位于临时目录下，那里默认权限会让每个用户
        // 都能读取。
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(&output_path).ok();
        // 一个必须截断输出的报告会用整份文件来指名它
        // （`pty::fold::HeadTail`，docs/tools/bash-tools.md）。
        if file.is_some() {
            io.set_log(output_path.clone());
        }
        if announce {
            self.announce(&id);
        }
        let monitor = MonitorHandle {
            registry: self.clone(),
            id: id.clone(),
            io: Arc::clone(&io),
            input,
            terminal: monitor_terminal,
        };
        std::thread::spawn(move || monitor.run(child, prior, chunk_rx, kill, file));
        Registered {
            task: LaunchedTask { id, output_path },
            io,
        }
    }

    /// 告知事件循环一个未公告就注册的任务（一个存活超过其调用的 `tty` 会话）：
    /// 先 `Started`，然后 —— 对于 TTY 会话 —— 发送它当前的屏幕。已公告或已
    /// 消失的任务不发送任何内容。
    pub fn announce(&self, id: &str) {
        let Some((io, launch)) = self
            .inner
            .lock()
            .expect("registry lock")
            .tasks
            .get(id)
            .map(|task| (Arc::clone(&task.io), task.launch.clone()))
        else {
            return;
        };
        if !io.announce() {
            return;
        }
        let _ = self.events.send(BgEvent::Started {
            id: id.to_string(),
            command: launch.command,
            description: launch.description,
            from_model: launch.from_model,
            origin: launch.origin,
        });
        if let Some(text) = io.screen_text() {
            let _ = self.events.send(BgEvent::Screen {
                id: id.to_string(),
                text: self.redact(text),
            });
        }
    }

    /// 一个正在运行的会话，供模型工具执行器的 `bash_session` 使用 ——
    /// 当没有任务拥有此 id 时（已结束，或从未存在）为 `None`。
    #[must_use]
    pub fn session(&self, id: &str) -> Option<SessionHandle> {
        let inner = self.inner.lock().expect("registry lock");
        inner.tasks.get(id).map(|task| SessionHandle {
            io: Arc::clone(&task.io),
            command: task.launch.command.clone(),
        })
    }

    /// TTY 会话程序读取其终端的方式（`pty::spawn::line_mode`）—— 管道任务或
    /// 已消失的会话为 `None`。
    #[must_use]
    pub fn line_mode(&self, id: &str) -> Option<crate::pty::spawn::LineMode> {
        #[cfg(unix)]
        {
            let inner = self.inner.lock().expect("registry lock");
            let terminal = inner.tasks.get(id)?.terminal.as_ref()?;
            crate::pty::spawn::line_mode(terminal)
        }
        #[cfg(not(unix))]
        {
            let _ = id;
            None
        }
    }

    /// 每个正在运行的任务，形如 `(id, command)`，最旧的 id 在前 —— 未知会话错误
    /// 会列出这些，以便模型找到正确的那一个。
    #[must_use]
    pub fn sessions(&self) -> Vec<(String, String)> {
        let inner = self.inner.lock().expect("registry lock");
        let mut list: Vec<(String, String)> = inner
            .tasks
            .iter()
            .filter(|(_, task)| !task.exited)
            .map(|(id, task)| (id.clone(), task.launch.command.clone()))
            .collect();
        list.sort();
        list
    }

    /// 存活超过其调用的正在运行的 TTY 会话，形如 `(id, command)` ——
    /// 会话上限统计并列出它们。仍在自己的 `bash` 调用内的命令不算：每个命令都在
    /// 终端中运行（`docs/tools/bash-tools.md`），一批子代理的普通命令绝不能因为
    /// 它们并不是的会话来被拒绝。
    fn running_ttys(&self) -> Vec<(String, String)> {
        let candidates: Vec<(String, String, Arc<SessionIo>)> = {
            let inner = self.inner.lock().expect("registry lock");
            inner
                .tasks
                .iter()
                .filter(|(_, task)| !task.exited && task.input.is_some())
                .map(|(id, task)| {
                    (
                        id.clone(),
                        task.launch.command.clone(),
                        Arc::clone(&task.io),
                    )
                })
                .collect()
        };
        let mut list: Vec<(String, String)> = candidates
            .into_iter()
            .filter(|(_, _, io)| io.announced())
            .map(|(id, command, _)| (id, command))
            .collect();
        list.sort();
        list
    }

    /// 每个正在运行的任务，以 `bashlist` 命名它们的方式
    /// （`docs/tools/bash-tools.md`）：id、命令、已运行时长，以及是否停在提示符处
    /// —— 最旧的 id 在前。
    #[must_use]
    pub fn running(&self) -> Vec<crate::pty::report::Listed> {
        use crate::pty::report::{Listed, Waiting};
        use crate::pty::settle::WaitKind;
        let tasks: Vec<(String, String, std::time::Instant, Arc<SessionIo>)> = {
            let inner = self.inner.lock().expect("registry lock");
            inner
                .tasks
                .iter()
                .filter(|(_, task)| !task.exited)
                .map(|(id, task)| {
                    (
                        id.clone(),
                        task.launch.command.clone(),
                        task.started,
                        Arc::clone(&task.io),
                    )
                })
                .collect()
        };
        let mut list: Vec<Listed> = tasks
            .into_iter()
            .map(|(id, command, started, io)| Listed {
                id,
                command,
                running_for: started.elapsed(),
                waiting: Waiting::of(io.waiting(WaitKind::Input, io.mark()), io.password_prompt()),
            })
            .collect();
        list.sort_by_key(|a| std::cmp::Reverse(a.running_for));
        list
    }

    /// 请求运行中任务的每个进程以 `signal` 停止（`kill -s` 接受的名字：`INT`、
    /// `TERM`）—— TTY 会话为整个会话，管道任务为进程组 —— 并按请求标记为已停止，
    /// 使其退出读作停止而非失败（`docs/tools/bash-tools.md`）。
    pub fn signal(&self, id: &str, signal: &str) {
        let target = {
            let mut inner = self.inner.lock().expect("registry lock");
            let Some(task) = inner.tasks.get_mut(id) else {
                return;
            };
            if task.exited {
                return;
            }
            task.killed = true;
            task.stop_target()
        };
        target.signal(signal);
    }

    /// 向 TTY 会话键入：按顺序输入 `chunks`，在 chunk 要求处暂停（`pty::keys`）。
    ///
    /// # Errors
    /// 会话已消失或没有终端时返回面向模型的理由。
    pub fn send_input(&self, id: &str, chunks: Vec<InputChunk>) -> Result<(), String> {
        let (input, io, node_repl) = {
            let inner = self.inner.lock().expect("registry lock");
            let task = inner
                .tasks
                .get(id)
                .filter(|task| !task.exited)
                .ok_or_else(|| format!("session {id} is not running"))?;
            let input = task.input.clone().ok_or_else(|| {
                format!(
                    "session {id} has no terminal to type into — it runs on a pipe (its \
                     stdin is /dev/null); you can still wait on it with bashwait, send <C-c> \
                     with bashsend, or stop it with bashkill"
                )
            })?;
            #[cfg(unix)]
            let node_repl = task
                .terminal
                .as_ref()
                .is_some_and(crate::pty::spawn::foreground_node_repl);
            #[cfg(not(unix))]
            let node_repl = false;
            (input, Arc::clone(&task.io), node_repl)
        };
        // 输入开始一个新的重绘 epoch。Node 的 REPL 会保留已提交的行，直到其
        // 下一个提示符（`pty::session`）。
        let typed: Vec<u8> = chunks
            .iter()
            .flat_map(|chunk| chunk.bytes.clone())
            .collect();
        if node_repl {
            io.note_repl_input(&typed);
        } else {
            io.note_input(&typed);
        }
        io.typing_for(crate::pty::keys::typing_bound(&chunks));
        let keys = WriteOp::Keys {
            chunks,
            io: Arc::clone(&io),
        };
        if input.send(keys).is_err() {
            io.typed();
            return Err(format!("session {id} is no longer accepting input"));
        }
        Ok(())
    }

    /// 谁读取键入会话 `id` 的内容：其终端的前台程序
    /// （`pty::spawn::foreground_program`）—— 管道任务、已消失的会话，或系统不愿
    /// 说明时为 [`Reader::Unknown`]。
    ///
    /// [`Reader::Unknown`]: crate::pty::keys::Reader::Unknown
    #[must_use]
    pub fn reader(&self, id: &str) -> crate::pty::keys::Reader {
        #[cfg(unix)]
        {
            let inner = self.inner.lock().expect("registry lock");
            inner
                .tasks
                .get(id)
                .and_then(|task| task.terminal.as_ref())
                .and_then(crate::pty::spawn::foreground_program)
                .map_or(crate::pty::keys::Reader::Unknown, |program| {
                    crate::pty::keys::Reader::of(&program)
                })
        }
        #[cfg(not(unix))]
        {
            let _ = id;
            crate::pty::keys::Reader::Unknown
        }
    }

    /// 像 Ctrl+C 那样中断任务 —— 向其进程组发送 `SIGINT`。`<C-c>` 就是这样到达
    /// 没有终端可键入的管道任务的。
    pub fn interrupt(&self, id: &str) {
        let pgid = {
            let inner = self.inner.lock().expect("registry lock");
            match inner.tasks.get(id).filter(|task| !task.exited) {
                Some(task) => task.pgid,
                None => return,
            }
        };
        signal_group(pgid, "INT");
    }

    /// 定稿一个留给等待中的调用去报告的退出
    /// （`pty::session::SessionIo::end_wait`）：移除任务，并且 —— 如果事件循环
    /// 知道它 —— 发送其 `Exited`，`observed` 表示模型是否已读取它。
    pub fn finalize(&self, id: &str, observed: bool) {
        let mut inner = self.inner.lock().expect("registry lock");
        let Some(task) = inner.tasks.remove(id) else {
            return;
        };
        if !task.io.announced() {
            return;
        }
        let code = task.io.exit().flatten();
        let owner = task.launch.origin.as_ref().map(|o| o.agent_id.clone());
        inner.remember_ended(
            id,
            EndedSession {
                code,
                killed: task.killed,
                observed,
                reader: owner,
            },
        );
        if !observed {
            inner.push_unread_exit(
                id.to_string(),
                UnreadExit {
                    io: Arc::clone(&task.io),
                    command: task.launch.command.clone(),
                    code,
                    killed: task.killed,
                    owner: task.launch.origin.as_ref().map(|o| o.agent_id.clone()),
                    note: ExitNote::Unposted,
                },
            );
        }
        drop(inner);
        let _ = self.events.send(BgEvent::Exited {
            id: id.to_string(),
            code,
            killed: task.killed,
            observed,
        });
    }

    /// 停止一个后台任务：标记为用户 kill，并同步 SIGKILL 其整个进程组 ——
    /// TTY 会话为整个会话 —— 以监控线程的 kill token 作为可移植的后备。随后监控
    /// 线程报告 `Exited {killed: true}`。
    ///
    /// 只有在 kill 完成后才触发 token：监控线程会在一次轮询内响应它，kill 领导者
    /// 的进程组；而在通过终端找到会话的地方（macOS），已死亡的领导者没有会话 ——
    /// 事后的清扫什么也找不到，而 shell 那些位于自己进程组中的作业仍然存活。
    pub fn kill(&self, id: &str) {
        let (target, backstop) = {
            let mut inner = self.inner.lock().expect("registry lock");
            let Some(task) = inner.tasks.get_mut(id) else {
                return;
            };
            if task.exited {
                return;
            }
            task.killed = true;
            (task.stop_target(), task.kill.clone())
        };
        target.kill();
        backstop.cancel();
    }

    /// 停止每个正在运行的任务 —— 退出与 `/clear` 时的清扫。同步执行（直接的组
    /// kill），因此退出路径不会让一个 `ping` 成为孤儿。每个任务的 kill token 在
    /// 其 kill 之后触发，如同 [`kill`](Self::kill)。
    pub fn kill_all(&self) {
        let targets: Vec<(StopTarget, CancelToken)> = {
            let mut inner = self.inner.lock().expect("registry lock");
            inner
                .tasks
                .values_mut()
                .filter(|task| !task.exited)
                .map(|task| {
                    task.killed = true;
                    (task.stop_target(), task.kill.clone())
                })
                .collect()
        };
        for (target, backstop) in targets {
            target.kill();
            backstop.cancel();
        }
    }

    /// 为**任何**前台运行抬起 Ctrl+B 闩锁：下一个轮询的运行器（代理组的等待
    /// 循环、`!` shell、单元格不指名调用 id 的命令）通过
    /// [`take_background_request`] 消费它并把自己交出去。
    ///
    /// [`take_background_request`]: BackgroundRegistry::take_background_request
    pub fn request_background(&self) {
        self.inner.lock().expect("registry lock").background_request = BackgroundRequest::Any;
    }

    /// 仅为调用 `call_id` 抬起 Ctrl+B 闩锁：只有该调用的运行器会取走它。
    /// 当多条命令同时运行且提示画在某个单元格下方时，TUI 抬起的正是它 ——
    /// 兄弟调用继续运行。
    pub fn request_background_for(&self, call_id: &str) {
        self.inner.lock().expect("registry lock").background_request =
            BackgroundRequest::Call(call_id.to_string());
    }

    /// 消费**全局** Ctrl+B 闩锁（返回是否有待处理的）。针对特定调用的闩锁
    /// 留给该调用的运行器。
    #[must_use]
    pub fn take_background_request(&self) -> bool {
        let mut inner = self.inner.lock().expect("registry lock");
        if inner.background_request == BackgroundRequest::Any {
            inner.background_request = BackgroundRequest::Lowered;
            true
        } else {
            false
        }
    }

    /// 当 Ctrl+B 闩锁指向 `call_id`（或为全局）时消费它：
    /// 本次运行是否是用户要求转入后台的那一个。
    #[must_use]
    pub fn take_background_request_for(&self, call_id: &str) -> bool {
        let mut inner = self.inner.lock().expect("registry lock");
        match std::mem::take(&mut inner.background_request) {
            BackgroundRequest::Lowered => false,
            BackgroundRequest::Any => true,
            BackgroundRequest::Call(target) if target == call_id => true,
            request @ BackgroundRequest::Call(_) => {
                inner.background_request = request;
                false
            }
        }
    }

    /// 丢弃过期的 Ctrl+B 闩锁 —— 每个前台命令在启动时都会清除它，
    /// 因此错过一条命令的按键不会把下一条转入后台。
    pub fn clear_background_request(&self) {
        self.inner.lock().expect("registry lock").background_request = BackgroundRequest::Lowered;
    }

    /// 把一条面向模型的通知发布到通知看板上，不带任何标记 ——
    /// 任何报告都无法取回它。返回该通知的 [`seq`](PendingNotice::seq)。
    pub fn post_notice(&self, context: String, from_model: bool) -> u64 {
        let mut inner = self.inner.lock().expect("registry lock");
        inner.push_notice(PendingNotice {
            context,
            from_model,
            ..PendingNotice::default()
        })
    }

    /// 发布子代理的完成通知，标记其 id 和 `run`，即它结束的那次运行 ——
    /// 由该运行的 settle 指名（内核中的 `AgentRegistry::post_notice`），
    /// 或由用户的停止指名。返回该通知的 [`seq`](PendingNotice::seq)。
    pub fn post_agent_notice(&self, context: String, agent: &str, run: Option<u64>) -> u64 {
        let mut inner = self.inner.lock().expect("registry lock");
        inner.push_notice(PendingNotice {
            context,
            from_model: true,
            agent: Some(agent.to_string()),
            run,
            ..PendingNotice::default()
        })
    }

    /// 发布“用户再次启动了已 settle 的代理 `agent`”这一通知
    /// （`docs/agents/agent-tools.md`），标记为 [`resumed`](PendingNotice::resumed)
    /// 而不是其完成，并且**不**欠任何自动后续轮次 —— 在该运行自己的完成通知
    /// 带来后续轮次之前，没有什么可回答的（内核中的
    /// `AgentRegistry::post_resume_notice` 是唯一的调用者）。返回该通知的
    /// [`seq`](PendingNotice::seq)。
    pub fn post_agent_resume_notice(&self, context: String, agent: &str, run: u64) -> u64 {
        let mut inner = self.inner.lock().expect("registry lock");
        inner.push_notice(PendingNotice {
            context,
            resumed: Some(agent.to_string()),
            run: Some(run),
            ..PendingNotice::default()
        })
    }

    /// 发布会话 `id` 退出的通知 —— 事件循环处理没有任何调用观察到的 `Exited`
    /// 事件时发布 —— 标记该会话，以便先报告该退出的伴随调用能取回它
    /// （[`claim_exit`](Self::claim_exit)）。返回其编号；当此类调用已经报告过它
    /// 时为 `None`：既不欠通知，也不欠通知单元格。在注册表锁下进行，与认领一样，
    /// 因此两者永远不会交叉。
    pub fn post_exit_notice(&self, id: &str, context: String, from_model: bool) -> Option<u64> {
        let mut inner = self.inner.lock().expect("registry lock");
        if inner
            .unread_exits
            .get(id)
            .is_some_and(|exit| exit.note == ExitNote::Claimed)
        {
            inner.unread_exits.remove(id);
            return None;
        }
        let seq = inner.push_notice(PendingNotice {
            context,
            from_model,
            shell: Some(id.to_string()),
            ..PendingNotice::default()
        });
        if let Some(exit) = inner.unread_exits.get_mut(id) {
            exit.note = ExitNote::Posted(seq);
        }
        // 放到看板上，由主代理读取 —— 当子代理的启动者再也听不到它时，
        // 子代理的也如此。
        if let Some((_, ended)) = inner.ended.iter_mut().rev().find(|(ended, _)| ended == id) {
            ended.reader = None;
        }
        Some(seq)
    }

    /// 发布会话 `id` 停下来请求无人看见的输入这一通知，标记该会话 ——
    /// 一个查看它的伴随调用会取回该通知
    /// （[`retract_shell_notices`](Self::retract_shell_notices)）。返回其编号；
    /// 当模型自提示被告知以来已查看过该会话时为 `None`：它已看见该通知要说的
    /// 话。
    pub fn post_waiting_notice(&self, id: &str, context: String, from_model: bool) -> Option<u64> {
        let mut inner = self.inner.lock().expect("registry lock");
        if inner
            .tasks
            .get(id)
            .is_some_and(|task| task.io.prompt_seen())
        {
            return None;
        }
        Some(inner.push_notice(PendingNotice {
            context,
            from_model,
            shell: Some(id.to_string()),
            ..PendingNotice::default()
        }))
    }

    /// 会话 `id` 的通知正前往启动子代理自己的队列
    /// （`docs/agents/agent-tool.md`）—— 内核中的 `AgentRegistry::route_shell_note`
    /// 在持有该队列锁时询问：它是否仍被欠发？伴随调用已报告的退出不是，
    /// 模型此后已查看过的提示也不是。欠发的退出会带着认领所需的一切离开此看板，
    /// 并随通知一起传递：启动者自己的调用随后从其队列认领它
    /// （[`claim_exit`](Self::claim_exit)）。
    pub fn take_shell_notice(&self, id: &str, waiting: bool) -> ShellNotice {
        let mut inner = self.inner.lock().expect("registry lock");
        let exit = if waiting {
            if inner
                .tasks
                .get(id)
                .is_some_and(|task| task.io.prompt_seen())
            {
                return ShellNotice::Covered;
            }
            None
        } else {
            match inner.unread_exits.remove(id) {
                Some(exit) if exit.note == ExitNote::Claimed => return ShellNotice::Covered,
                Some(exit) => Some(ClaimedExit {
                    io: exit.io,
                    command: exit.command,
                    code: exit.code,
                    killed: exit.killed,
                }),
                None => None,
            }
        };
        inner.notice_seq += 1;
        ShellNotice::Owed {
            seq: inner.notice_seq,
            exit,
        }
    }

    /// 一个伴随调用指名了不再运行的会话 `id`：如果它以没有任何模型听说过的退出
    /// 结束 —— 其通知未发布，或已发布但未读 —— 该调用就自行报告该退出，因此取回
    /// 那条通知（连同该会话任何等待中的通知），并交出报告所需的东西。没有什么可
    /// 报告时为 `None`：退出的通知已被读取、已有调用认领了它，或没有会话拥有此
    /// id（`docs/tools/bash-tools.md` *One notice per exit*）。
    ///
    /// `caller` 是发起调用的子代理，主代理为 `None`。只有通知自己的读者才能认领
    /// 它：主代理认领其看板上的通知，子代理认领它启动的 shell 的通知 —— 尚未
    /// 发布，或已在其自己的队列中。任何其他人取回通知，都会让其读者永远听不到
    /// 命令是如何结束的。
    pub fn claim_exit(&self, id: &str, caller: Option<&str>) -> Option<ClaimedExit> {
        if let Some(claimed) = self.claim_board_exit(id, caller) {
            return claimed;
        }
        // 先释放看板锁：代理的锁总是在此锁之前获取，绝不嵌套在它里面。
        // 通知的编号会加入看板的已撤回集合，因此为它持有的单元格也会一并消失。
        let (exit, seq) = self.notes.as_ref()?.claim_routed_exit(caller?, id)?;
        self.inner
            .lock()
            .expect("registry lock")
            .retracted
            .insert(seq);
        Some(exit)
    }

    /// 在此看板自己的未读退出上执行 [`claim_exit`](Self::claim_exit)：
    /// 当会话在此没有未读退出时为 `None`，否则为认领的答案 ——
    /// 当通知不归 `caller` 取回时为“无”。
    fn claim_board_exit(&self, id: &str, caller: Option<&str>) -> Option<Option<ClaimedExit>> {
        let mut guard = self.inner.lock().expect("registry lock");
        let inner = &mut *guard;
        let exit = inner.unread_exits.get_mut(id)?;
        if !exit.claimable_by(caller) {
            return Some(None);
        }
        let note = exit.note;
        let claimed = ClaimedExit {
            io: Arc::clone(&exit.io),
            command: exit.command.clone(),
            code: exit.code,
            killed: exit.killed,
        };
        if note == ExitNote::Unposted {
            // 循环稍后发布时发现它已被认领，于是什么也不发布。
            exit.note = ExitNote::Claimed;
        } else {
            inner.unread_exits.remove(id);
        }
        inner.retract_shell(id);
        Some(Some(claimed))
    }

    /// 会话 `id` 是如何结束的（当它属于最新结束的一批时）—— 一个没有退出可认领
    /// 的伴随调用会这样说，而不是干巴巴地说“没有此会话”
    /// （`docs/tools/bash-tools.md` *One notice per exit*）。仍在运行、早已消失，
    /// 或从未存在过的 id 为 `None`。
    #[must_use]
    pub fn ended(&self, id: &str) -> Option<EndedSession> {
        let inner = self.inner.lock().expect("registry lock");
        inner
            .ended
            .iter()
            .rev()
            .find(|(ended, _)| ended == id)
            .map(|(_, ended)| ended.clone())
    }

    /// 忘记会话 `id` 的未读退出：永远不会再为它发布通知了
    /// （`/clear` 在其退出到达前清扫了该 shell），因此任何认领都不得让它的输出
    /// 继续存活。
    pub fn forget_exit(&self, id: &str) {
        self.inner
            .lock()
            .expect("registry lock")
            .unread_exits
            .remove(id);
    }

    /// 取回会话 `id` 的未读通知 —— 一个伴随调用刚刚查看了它，因此
    /// “…… 正在等待输入”这类通知不会说出模型尚未看见的内容，且只会在此后到达
    /// 模型。它们的编号被记为已撤回，因此循环会丢弃为它们持有的单元格
    /// （[`take_retracted`](Self::take_retracted)）。
    ///
    /// 只处理 `caller` 自己的通知 —— 主代理（`None`）的是看板上的，子代理的是
    /// 路由到其队列的：任何其他读取关于该会话通知的人，都还没有看见这次查看所
    /// 显示的内容。
    pub fn retract_shell_notices(&self, id: &str, caller: Option<&str>) {
        let Some(agent) = caller else {
            self.inner.lock().expect("registry lock").retract_shell(id);
            return;
        };
        // 先取代理的锁，在获取此看板锁之前释放。
        let Some(notes) = self.notes.as_ref() else {
            return;
        };
        let seqs = notes.withdraw_routed_notes(agent, id);
        if !seqs.is_empty() {
            self.inner
                .lock()
                .expect("registry lock")
                .retracted
                .extend(seqs);
        }
    }

    /// 把 `agent` 的第 `run` 次运行的完成通知从看板上取回（未被取走的）——
    /// 一份 `agentoutput` 报告已把它们的内容交给主代理 —— 并记住它们的编号，
    /// 以便循环丢弃为它们持有的单元格（[`take_retracted`](Self::take_retracted)）。
    /// 返回是否仍有任何通知在那里。更早运行的完成通知
    /// （[`take_earlier_agent_notices`](Self::take_earlier_agent_notices)）和
    /// “用户再次启动它”的通知
    /// （[`retract_agent_resume_notice`](Self::retract_agent_resume_notice)）
    /// 都不在其中。
    pub fn retract_agent_notice(&self, agent: &str, run: u64) -> bool {
        self.inner
            .lock()
            .expect("registry lock")
            .retract(|notice| notice.agent.as_deref() == Some(agent) && notice.run == Some(run))
    }

    /// 把 `agent` 在 `run` 之前的各次运行的完成通知从看板上取走（未被取走的），
    /// 并按最旧在前的顺序返回其内容 —— 一份关于 `run` 的报告会携带它们，因为每
    /// 一条都是主代理尚未读过的答案，且出现在它所报告的那条之前
    /// （`docs/agents/agent-tools.md` *One notice per answer*）。它们的编号像
    /// [`retract_agent_notice`](Self::retract_agent_notice) 的一样被记住，
    /// 因此它们的单元格也会被丢弃。
    pub fn take_earlier_agent_notices(&self, agent: &str, run: u64) -> Vec<String> {
        let mut inner = self.inner.lock().expect("registry lock");
        let taken: Vec<PendingNotice> = inner
            .pending_notices
            .extract_if(.., |notice| {
                notice.agent.as_deref() == Some(agent) && notice.run.is_some_and(|of| of < run)
            })
            .collect();
        inner
            .retracted
            .extend(taken.iter().map(|notice| notice.seq));
        taken.into_iter().map(|notice| notice.context).collect()
    }

    /// 把“用户再次启动了 `agent`”的通知从看板上取回（未被取走的）—— 主代理已
    /// 收到该次运行的结束，因此该通知之后只会告诉它代理在运行且会有通知到来 ——
    /// 像 [`retract_agent_notice`] 一样记住其编号。返回是否仍有一条在那里。
    /// 代理注册表在其自己的锁下决定何时执行
    /// （`docs/agents/agent-tools.md` *A resume is news when it starts*）。
    ///
    /// [`retract_agent_notice`]: Self::retract_agent_notice
    pub fn retract_agent_resume_notice(&self, agent: &str) -> bool {
        self.inner
            .lock()
            .expect("registry lock")
            .retract(|notice| notice.resumed.as_deref() == Some(agent))
    }

    /// 通知 `seq` 是否在模型读到之前已从看板取回？循环在轮次结束时 settle 每个
    /// 持有的通知单元格时询问一次：`true` 表示该单元格会记录一条无人发送的通知。
    #[must_use]
    pub fn take_retracted(&self, seq: u64) -> bool {
        self.inner
            .lock()
            .expect("registry lock")
            .retracted
            .remove(&seq)
    }

    /// 忘记所有通知 —— 已发布的、已撤回的 —— 用于 `/clear`：
    /// 被清空的对话不欠通知，也不欠后续轮次。
    pub fn clear_notices(&self) {
        let mut inner = self.inner.lock().expect("registry lock");
        inner.pending_notices.clear();
        inner.retracted.clear();
        inner.unread_exits.clear();
    }

    /// 按到达顺序取走所有已发布的通知，每条恰好投递一次 —— 每轮之前是进行中的
    /// 代理，或轮次边界的分发（其未被取走的、模型发起的通知值得自动后续轮次）。
    /// 通知在此被取走的退出已被听说，因此不再可认领。
    #[must_use]
    pub fn take_pending_notices(&self) -> Vec<PendingNotice> {
        let mut guard = self.inner.lock().expect("registry lock");
        let inner = &mut *guard;
        let taken = std::mem::take(&mut inner.pending_notices);
        // 通知在此被读取的退出已被听说：此后指名其会话的调用不会报告任何新东西。
        for note in &taken {
            if let Some(id) = &note.shell
                && inner
                    .unread_exits
                    .get(id)
                    .is_some_and(|exit| exit.note == ExitNote::Posted(note.seq))
            {
                inner.unread_exits.remove(id);
            }
        }
        taken
    }
}

mod monitor;
use monitor::*;

#[cfg(test)]
mod tests;
