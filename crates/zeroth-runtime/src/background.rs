//! 后台 shell 的边界注册表：`run_in_background`、Ctrl+B 和 ↓ 管理器都经由它
//! （`docs/tools/background.md`）。
//!
//! [`BackgroundRegistry`] 可以克隆，事件循环、模型工具执行器（`zeroth_kernel::exec`）
//! 以及 `!` shell 运行器（`src/tui/shell.rs`）各持一份。启动一条命令（Ctrl+B 则是
//! 收养）会创建一个**监控线程**来拥有子进程：它把 stdout/stderr 两个管道按到达
//! 顺序拼接，用终端会看到的方式折叠完整行（[`crate::pty::fold`]）并以
//! [`BgEvent::Output`] 流式发出；同时把每个字节复制到会话 `tasks` 目录下的
//! `{id}.output`（`zeroth_fs::scratchpad::tasks_dir`，方便模型直接 `read` 中间
//! 输出）；子进程退出时再发 [`BgEvent::Exited`]。这些事件走独立的 tokio channel，
//! 由专门的 `select!` 分支消费：后台 shell 的寿命超过一轮对话，而每次中断或
//! `/clear` 都会换掉回复 channel，事件必须活过这些更替。
//!
//! 本文件属于终端视口那样的边界层：进程和文件 I/O 由下方真实 `sh` 的生成测试与
//! `scripts/smoke.sh` 覆盖；它喂给 `zeroth_app::app` 的纯状态在其自身模块中。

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

/// 主对话之外的后台 shell 从哪里来：启动它的**子代理**的注册表 id（边界据此
/// 把完成通知送回该代理的运行循环）加上它的类型标签（管理器的 `From:` 与通知
/// 单元格的 ` · from the {type} agent` 都用它）。全为 `None` 就是主对话，也是
/// 这项功能出现之前的样子。详见 `docs/tools/background.md`。
pub use zeroth_model::background::BgOrigin;

mod events;
pub use events::{
    BgEvent, ClaimedExit, EndedSession, LaunchedTask, PendingNotice, SessionHandle, ShellNotice,
    TtyLaunch, TtyLaunchError, WAITING_NOTICE_QUIET,
};

/// [`BackgroundRegistry::register`] 的返回值：任务记录加它的会话状态。
struct Registered {
    task: LaunchedTask,
    io: Arc<SessionIo>,
}

/// 某个 [`UnreadExit`] 的通知目前处于什么状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExitNote {
    /// 事件循环还没有发布它。
    Unposted,
    /// 已以这个 [`PendingNotice::seq`] 放上看板，尚未被读。
    Posted(u64),
    /// 循环发布通知之前，某个伴随调用就报告了该退出：不再欠通知。
    Claimed,
}

/// 一个没有任何调用报告过的退出：监控线程在无人等待时定稿它，或者等待中的调用
/// 报告了别的结果。它的通知未必已经抵达模型，因此它会和会话输出一起保留，直到
/// 通知被读走，或某个指名该会话的伴随调用自行报告该退出
/// （[`BackgroundRegistry::claim_exit`]，`docs/tools/bash-tools.md` *One notice
/// per exit*）。会话可能正好在模型撰写对它的调用时结束，否则那个调用只能回答
/// “这个 id 不存在”。
struct UnreadExit {
    io: Arc<SessionIo>,
    command: String,
    code: Option<i32>,
    killed: bool,
    /// 启动该会话的子代理；主代理为 `None`。通知在其队列发布/路由前一直
    /// 绑在这个所有者上。
    owner: Option<String>,
    note: ExitNote,
}

impl UnreadExit {
    /// 这条通知是否属于 `caller`？未发布的通知归启动者队列，已发布的归主代理
    /// 看板。换别人认领，真正的读者就永远听不到命令的结局。
    fn claimable_by(&self, caller: Option<&str>) -> bool {
        let state = self.note;
        match state {
            ExitNote::Unposted => self.owner.as_deref() == caller,
            ExitNote::Posted(_) => caller.is_none(),
            ExitNote::Claimed => false,
        }
    }
}

/// 看板保留多少条 [`EndedSession`]：最近若干条，是
/// [`MAX_TTY_SESSIONS`] 的好几倍——模型还记得、还能叫出名字的会话都在这儿。
const ENDED_SESSIONS_KEPT: usize = 64;

/// 任务 id 使用的 base36 字符表。
const TASK_ID_ALPHABET: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";

/// 生成内建风格的任务 id：字母 `b` 后跟八个 base36 小写字符（形如
/// `bvyo7tkbe`）。给定 `seed` 时完全确定（纯函数，格式可测试）；注册表每次启动
/// 都喂入新的熵，遇到极罕见的碰撞就重新抽取。参考
/// `docs/tools/background.md`。
fn task_id(seed: u64) -> String {
    let mixed = splitmix64(seed);
    let mut out = String::with_capacity(9);
    out.push('b');
    let mut rest = mixed;
    for _ in 0..8 {
        let digit = (rest % 36) as usize;
        out.push(TASK_ID_ALPHABET[digit] as char);
        rest /= 36;
    }
    out
}

/// 为一次 id 抽取准备熵：SystemTime 纳秒与 pid、启动计数器异或，思路和
/// `session_id` 一样（不必引入 rand）。计数器区分同一时钟滴答内的两次抽取，
/// 再由 [`splitmix64`] 打散，使二者看起来毫无关联。
fn entropy_seed(counter: u64) -> u64 {
    let nanos = match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        Ok(elapsed) => elapsed.as_nanos(),
        Err(_) => 0,
    };
    let low = nanos as u64;
    let high = (nanos >> 64) as u64;
    ((low ^ high) ^ (u64::from(std::process::id()) << 32)) ^ counter
}

/// SplitMix64：经典的一次性混合器。连续的种子（启动计数器）经它处理后输出
/// 互不相关，id 因此不会读起来像递增序列。
fn splitmix64(mut z: u64) -> u64 {
    z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// 没有输出时，监控线程轮询子进程与 kill 标志的间隔：足够短，退出和停止
/// 请求能尽快浮现。
const MONITOR_POLL_INTERVAL: Duration = Duration::from_millis(20);

/// 共享状态里一条已注册任务的样子（子进程由监控线程持有）。
struct Task {
    /// 子进程的进程组 id（等于它的 pid，因为它领导自己的进程组）；一次 kill
    /// 据此收割整棵树，与 `llm::exec` 的组 kill 一致。
    pgid: u32,
    /// [`BackgroundRegistry::kill`] 设置它，监控线程轮询后杀掉整个组；这是
    /// 直接 unix 组 kill 之外的可移植后备。
    kill: CancelToken,
    /// 进程死亡之前由 [`BackgroundRegistry::kill`] 置位，监控线程据此报告
    /// `killed: true`（用户停止，而不是失败）。
    killed: bool,
    /// 进程已经退出，正等某个 `bash_session` 调用定稿。此后任何 kill 都不得
    /// 再指向可能被复用的组 id。
    exited: bool,
    /// 监控线程与模型调用共享的状态：输出的两个视图，以及退出握手
    /// （`pty::session`）。
    io: Arc<SessionIo>,
    /// TTY 会话的写入端，输入只能从这里进入终端；管道任务为 `None`，其 stdin
    /// 是 `/dev/null`。
    input: Option<mpsc::Sender<WriteOp>>,
    /// TTY 会话终端 master 的句柄，留着供读取程序的
    /// [`LineMode`](crate::pty::spawn::LineMode)：模型键入的内容是否已被读取。
    terminal: Option<File>,
    /// 启动时的事实，供之后的公告使用（一个 `tty` 调用只有在会话活得比调用更久
    /// 时才公告它）。
    launch: Launch,
    /// 任务启动的时间，`bashlist` 用它显示已运行时长。
    started: std::time::Instant,
}

impl Task {
    /// 该任务的停止请求发往哪里；在注册表锁内取得，锁释放后才执行。
    fn stop_target(&self) -> StopTarget {
        match self.terminal.as_ref() {
            Some(terminal) => StopTarget::Session {
                sid: self.pgid,
                terminal: terminal.try_clone().ok(),
            },
            None => StopTarget::Group(self.pgid),
        }
    }
}

/// 停止请求的去向（见 [`BackgroundRegistry::signal`] 与
/// [`BackgroundRegistry::kill`]）。
enum StopTarget {
    /// 管道任务：它的进程组。
    Group(u32),
    /// TTY 会话：会话中的每一个进程。停止期间一直持有终端 master 句柄，免得
    /// 会话进程用于定位的名字在这期间被交给另一个终端（[`signal_session`]）。
    Session { sid: u32, terminal: Option<File> },
}

impl StopTarget {
    fn signal(&self, signal: &str) {
        if let Self::Group(pgid) = self {
            return signal_group(*pgid, signal);
        }
        let Self::Session { sid, terminal } = self else {
            return;
        };
        signal_session(*sid, terminal.as_ref(), signal);
    }

    fn kill(&self) {
        if let Self::Group(pgid) = self {
            return kill_group(*pgid);
        }
        let Self::Session { sid, terminal } = self else {
            return;
        };
        kill_session(*sid, terminal.as_ref());
    }
}

/// [`BgEvent::Started`] 对一条任务的描述。
#[derive(Clone)]
struct Launch {
    origin: Option<BgOrigin>,
    command: String,
    from_model: bool,
    description: Option<String>,
}

/// 一次 TTY 写入：终端查询的原始回复字节，或某次调用键入的按键。按键按人的
/// 节奏输入（[`type_keys`]），发完后通知会话已键入（[`SessionIo::typed`]）。
#[derive(Debug)]
enum WriteOp {
    Bytes(Vec<u8>),
    Keys {
        chunks: Vec<InputChunk>,
        io: Arc<SessionIo>,
    },
}

/// 写入端多久检查一次程序是否已读走键入的按键（[`type_keys`]）。
const KEY_READ_POLL: Duration = Duration::from_micros(250);

/// 同时允许存在的 TTY 会话上限。超出的请求会被拒绝并附上运行中的列表，而不是
/// 让被遗忘的 REPL 无限堆积（`docs/tools/interactive-shell.md`）。
pub const MAX_TTY_SESSIONS: usize = 16;

/// 输出流动时，TTY 屏幕最多多久推送给 ↓ 管理器一次。每次都是整屏重发，因此
/// 大流量下限制在每秒十次，而不是每个 chunk 一次。
const SCREEN_EVENT_INTERVAL: Duration = Duration::from_millis(100);

/// 被抬起的 Ctrl+B 闩锁指向谁。批量命令可以并发之前它只是个 bool，谁先轮询谁
/// 取走；并发调用出现后，TUI 知道提示画在哪个单元格下，因此可以只给那个调用，
/// 不打扰兄弟运行器。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
enum BackgroundRequest {
    /// 闩锁未抬起。
    #[default]
    Lowered,
    /// 任何前台运行都可以取走：代理组的等待循环、`!` shell，或没有指明调用 id 的
    /// 单元格。
    Any,
    /// 只有该调用的运行器能取走——提示就画在它的单元格下。
    Call(String),
}

struct Inner {
    /// 启动计数器：混入每次 id 抽取的熵，使同一时钟滴答内的两次启动也不同。
    next_id: u64,
    tasks: HashMap<String, Task>,
    /// Ctrl+B 闩锁，由前台命令运行时抬起、运行器的轮询循环消费
    /// （`docs/tools/background.md`）。
    background_request: BackgroundRequest,
    /// 完成通知看板（见 [`PendingNotice`]）。
    pending_notices: Vec<PendingNotice>,
    /// 最近一个 [`PendingNotice::seq`]。
    notice_seq: u64,
    /// 有些报告还没被任何模型读到就从看板撤回了
    /// （[`retract_agent_notice`](BackgroundRegistry::retract_agent_notice)）。
    /// 循环为它们保留的单元格不再欠发（[`take_retracted`](BackgroundRegistry::take_retracted)）。
    /// 按编号记录，因此一次撤回只影响它取回的那一条。
    retracted: HashSet<u64>,
    /// 尚无调用报告过的退出，以会话 id 为键，直到通知被读走（见
    /// [`UnreadExit`]）。
    unread_exits: HashMap<String, UnreadExit>,
    /// 最近结束的会话，越早的越靠前（见 [`EndedSession`]）。
    ended: VecDeque<(String, EndedSession)>,
    /// `{id}.output` 中间文件放在哪里。
    dir: PathBuf,
}

impl Inner {
    /// 给一条通知分配编号并放上看板：编号填进
    /// [`seq`](PendingNotice::seq)，然后返回它。
    fn push_notice(&mut self, mut notice: PendingNotice) -> u64 {
        self.notice_seq += 1;
        notice.seq = self.notice_seq;
        self.pending_notices.push(notice);
        self.notice_seq
    }

    /// 取走看板上所有尚未被取走、且匹配 `matches` 的通知，并把它们的编号记为
    /// 已撤回。返回此前看板上是否存在任何通知。
    fn retract(&mut self, matches: impl Fn(&PendingNotice) -> bool) -> bool {
        let before = self.pending_notices.len();
        let retracted = &mut self.retracted;
        self.pending_notices.retain(|notice| {
            if matches(notice) {
                retracted.insert(notice.seq);
                false
            } else {
                true
            }
        });
        before != self.pending_notices.len()
    }

    /// 记下会话 `id` 如何结束；记录数超过 [`ENDED_SESSIONS_KEPT`] 时丢掉最旧的。
    fn remember_ended(&mut self, id: &str, ended: EndedSession) {
        if self.ended.len() >= ENDED_SESSIONS_KEPT {
            self.ended.pop_front();
        }
        self.ended.push_back((id.into(), ended));
    }

    /// 撤回会话 `id` 的所有通知（[`retract`](Self::retract)）。
    fn retract_shell(&mut self, id: &str) -> bool {
        self.retract(|notice| notice.shell.as_deref() == Some(id))
    }

    /// 放进一个未读退出，同时限制保留的 `Arc<SessionIo>` 数量，使长期运行的
    /// 会话即使遇到许多已退出的后台 shell 也保持有界。
    fn push_unread_exit(&mut self, id: String, exit: UnreadExit) {
        const UNREAD_EXITS_MAX: usize = 32;
        if self.unread_exits.contains_key(&id) {
            self.unread_exits.insert(id, exit);
            return;
        }
        if self.unread_exits.len() >= UNREAD_EXITS_MAX {
            let victim = self
                .unread_exits
                .iter()
                .find(|(_, exit)| !matches!(exit.note, ExitNote::Unposted))
                .or_else(|| self.unread_exits.iter().next())
                .map(|(id, _)| id.clone());
            if let Some(victim) = victim {
                self.unread_exits.remove(&victim);
            }
        }
        self.unread_exits.insert(id, exit);
    }
}

/// 共享的后台 shell 注册表（模块文档里有整体说明）。
#[derive(Clone)]
pub struct BackgroundRegistry {
    inner: Arc<Mutex<Inner>>,
    events: UnboundedSender<BgEvent>,
    /// 终端分离辅助程序（`crate::subprocess`），启动时由 `main.rs` 传入。注册表
    /// 本来就是每个运行器共享的 shell 基础设施句柄，因此也带上它：[`launch`]
    /// 经它生成进程，执行器和 `!` 运行器则通过 [`detach_helper`] 取回。
    ///
    /// [`launch`]: BackgroundRegistry::launch
    /// [`detach_helper`]: BackgroundRegistry::detach_helper
    detach: Option<PathBuf>,
    /// 命令是否可以拥有自己的终端，默认允许（`docs/tools/bash-tools.md`）；
    /// 关闭后每条命令都走管道
    /// （[`without_terminals`](BackgroundRegistry::without_terminals)）。
    terminals: bool,
    /// 用户的密钥（`docs/state/secrets.md`），附加后任务报告的一切离开注册表
    /// 之前都会脱敏（[`with_secrets`](BackgroundRegistry::with_secrets)）。
    secrets: Option<zeroth_model::secrets::SecretRegistry>,
    /// 会话的子代理，附加后子代理的 shell 把退出报给该代理自己的队列，由它自己
    /// 的调用在那里认领（[`claim_exit`](BackgroundRegistry::claim_exit)、
    /// [`with_routed_notes`](BackgroundRegistry::with_routed_notes)）。注册表不
    /// 知道代理类型，只持有这个接缝。
    notes: Option<std::sync::Arc<dyn RoutedNotes>>,
    /// 会话的 `/cd` 句柄；`None` 表示沿用进程 cwd。
    work_dir: Option<zeroth_fs::workdir::WorkDir>,
}

impl std::fmt::Debug for BackgroundRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut debug = f.debug_struct("BackgroundRegistry");
        debug.finish_non_exhaustive()
    }
}

impl BackgroundRegistry {
    /// 创建注册表：事件发往 `events`，输出文件分流到 `dir`（目录在首次启动时
    /// 惰性创建，失败也只是不写文件）。
    #[must_use]
    pub fn new(events: UnboundedSender<BgEvent>, dir: PathBuf) -> Self {
        let inner = Inner {
            next_id: 0,
            tasks: HashMap::new(),
            background_request: BackgroundRequest::Lowered,
            pending_notices: Vec::new(),
            notice_seq: 0,
            retracted: HashSet::new(),
            unread_exits: HashMap::new(),
            ended: VecDeque::new(),
            dir,
        };
        Self {
            inner: Arc::new(Mutex::new(inner)),
            events,
            detach: None,
            terminals: true,
            secrets: None,
            notes: None,
            work_dir: None,
        }
    }

    /// 指向会话工作目录（`docs/state/change-directory.md`）：每次启动都会重新
    /// 读取，所以会话中途 `/cd` 会影响下一条命令。
    #[must_use]
    pub fn with_work_dir(mut self, dir: zeroth_fs::workdir::WorkDir) -> Self {
        self.work_dir = Some(dir);
        self
    }

    /// 此刻启动的进程应该在哪里运行：会话 `/cd` 给出的目录，没有就是进程 cwd。
    /// 公开是因为 `!` 运行器也读它，两个 shell 才不会跑偏
    /// （`docs/state/change-directory.md`）。
    #[must_use]
    pub fn work_dir(&self) -> std::path::PathBuf {
        match self.work_dir.as_ref() {
            Some(dir) => dir.path(),
            None => std::env::current_dir().unwrap_or_default(),
        }
    }

    /// 附加用户密钥（`docs/state/secrets.md`）：任务的命令保持脱敏（列表、管理器
    /// 和通知只看模型写入的占位符），输出与屏幕在送往事件循环前也会脱敏。
    #[must_use]
    pub fn with_secrets(mut self, secrets: zeroth_model::secrets::SecretRegistry) -> Self {
        self.secrets = Some(secrets);
        self
    }

    /// 附加会话的子代理：子代理的 shell 把退出报到该代理自己的队列，于是该代理的
    /// 认领能在那里找到它（[`claim_exit`](Self::claim_exit)、
    /// `docs/tools/bash-tools.md` *One notice per exit*）。
    #[must_use]
    pub fn with_routed_notes(mut self, notes: std::sync::Arc<dyn RoutedNotes>) -> Self {
        self.notes = Some(notes);
        self
    }

    /// 已附加的密钥。每个运行器共享的 shell 基础设施句柄像带着分离辅助程序一样
    /// 带着密钥，因此执行器、`!` 运行器和各 backend 看到同一份存储
    /// （`docs/state/secrets.md`）。
    #[must_use]
    pub fn secrets(&self) -> Option<&zeroth_model::secrets::SecretRegistry> {
        self.secrets.as_ref()
    }

    /// 把 `text` 中已附加密钥的值遮盖掉；没有附加密钥时原样返回。
    fn redact(&self, text: String) -> String {
        match self.secrets.as_ref() {
            Some(secrets) => secrets.redact(&text),
            None => text,
        }
    }

    /// 一个不给任何命令终端的注册表：全部走管道，回到终端成为默认之前的样子
    /// （`docs/tools/bash-tools.md`）。供需要这种行为的嵌入方和后备测试使用；
    /// [`launch_tty`](Self::launch_tty) 会因此返回
    /// [`TtyLaunchError::NoTerminal`]。
    #[must_use]
    pub fn without_terminals(mut self) -> Self {
        self.terminals = false;
        self
    }

    /// 安装终端分离辅助程序——也就是 TUI 自己的二进制（`crate::subprocess`）。
    /// 在缺少 `setsid`（macOS）时，它让 `/dev/tty` 密码提示（`sudo`）迅速失败，
    /// 是链条上的后备层。`main.rs` 启动时解析一次 `current_exe`；测试则安装
    /// cargo 建在它们旁边的二进制。没有它，链条只是更短。
    #[must_use]
    pub fn with_detach_helper(mut self, helper: Option<PathBuf>) -> Self {
        self.detach = helper;
        self
    }

    /// 注册表生成进程时使用的终端分离辅助程序，供其它运行器（模型工具执行器、
    /// `!` shell）也经它生成进程。
    #[must_use]
    pub fn detach_helper(&self) -> Option<PathBuf> {
        self.detach.clone()
    }

    /// 把 `command` 作为后台任务启动：使用模型的 shell
    /// （[`crate::subprocess::tool_shell`]），让它领导自己的进程组（一次 kill
    /// 带走整棵树），并在独立线程上监控。返回中间输出路径，供模型结果引用。
    ///
    /// # Errors
    /// shell 启动失败时返回生成的错误文本。
    pub fn launch(
        &self,
        command: &str,
        description: Option<String>,
        from_model: bool,
    ) -> Result<LaunchedTask, String> {
        let origin = None;
        self.launch_from(command, description, from_model, origin)
    }

    /// [`launch`](BackgroundRegistry::launch) 的带归属版本：`origin` 随
    /// `Started` 事件进入共享 shell 列表，各会话视图因此能显示 shell 来自哪里，
    /// 边界也能把完成通知路由回启动者（`docs/tools/background.md`）。
    ///
    /// # Errors
    /// shell 启动失败时返回生成的错误文本。
    pub fn launch_from(
        &self,
        command: &str,
        description: Option<String>,
        from_model: bool,
        origin: Option<BgOrigin>,
    ) -> Result<LaunchedTask, String> {
        // 进程组和终端成员资格（以及 stdio）由
        // `subprocess::spawn_detached_shell` 安排：独立的进程组（pgid == pid），
        // kill() 才能连孙进程一起收割；没有控制终端，`/dev/tty` 提示会直接报错，
        // 而不会把任务卡死（参见 `crate::subprocess`，即 `llm::exec` 的模式）。
        let dir = self.work_dir();
        let mut child = crate::subprocess::spawn_detached_in_dir(
            self.detach.as_deref(),
            crate::subprocess::tool_shell(),
            command,
            &dir,
        )
        .map_err(|err| format!("failed to run command: {err}"))?;

        // 两个管道各用一条线程排空，防止能说会道的命令被写满的管道阻塞；原始
        // chunk 交给监控线程按到达顺序合并，形状与 `llm::exec::run_bash` 一致。
        let (chunk_tx, chunk_rx) = mpsc::channel::<Vec<u8>>();
        if let Some(stdout) = child.stdout.take() {
            let tx = chunk_tx.clone();
            std::thread::spawn(move || drain_pipe(stdout, &tx));
        }
        if let Some(stderr) = child.stderr.take() {
            let tx = chunk_tx.clone();
            std::thread::spawn(move || drain_pipe(stderr, &tx));
        }
        drop(chunk_tx);

        let registered = self.register(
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
        );
        Ok(registered.task)
    }

    /// 在**独立的伪终端**里启动 `command`——供模型通过 `bash_session` 键入的
    /// 交互式会话（`docs/tools/interactive-shell.md`）。会话立刻注册，但是否
    /// **公告**（`Started`）由 `announce` 决定：前台等待中的 `tty` 调用只有在
    /// 会话活得比它更久时才公告（[`announce`](Self::announce)），于是调用内就
    /// 结束的命令不会出现在页脚或管理器里。
    ///
    /// # Errors
    /// 已在运行的会话过多时返回 [`TtyLaunchError::Refused`] 及列表；此处无法
    /// 给命令分配终端时返回 [`TtyLaunchError::NoTerminal`]。
    pub fn launch_tty(
        &self,
        command: &str,
        description: Option<String>,
        origin: Option<BgOrigin>,
        announce: bool,
    ) -> Result<TtyLaunch, TtyLaunchError> {
        self.launch_tty_in(command, description, origin, announce, None)
    }

    /// [`launch_tty`](BackgroundRegistry::launch_tty) 的指定目录版本：`dir` 是
    /// 执行器为这条命令解析出的目录；`None` 表示使用注册表的 `/cd` 句柄，其次
    /// 才是进程 cwd（`docs/state/change-directory.md`）。
    ///
    /// # Errors
    /// 与 [`launch_tty`](BackgroundRegistry::launch_tty) 相同。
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
                "this registry gives no command a terminal".into(),
            ));
        }
        let running = self.running_ttys();
        if running.len() >= MAX_TTY_SESSIONS {
            let listing: Vec<String> = running
                .iter()
                .map(|(id, command)| format!("{id} ({command})"))
                .collect();
            return Err(TtyLaunchError::Refused(format!(
                "{MAX_TTY_SESSIONS} sessions are already running — stop one with bashkill \
                 first: {}",
                listing.join(", ")
            )));
        }
        #[cfg(unix)]
        {
            let no_terminal = |err: std::io::Error| {
                let message = format!("failed to start the command in a terminal: {err}");
                TtyLaunchError::NoTerminal(message)
            };
            let dir = match dir {
                Some(dir) => dir.to_path_buf(),
                None => self.work_dir(),
            };
            let mut session =
                crate::pty::spawn::spawn_dir(self.detach.as_deref(), command, Some(&dir))
                    .map_err(no_terminal)?;
            // 命令已经跑起来了：此时设置失败绝不能报成“没有终端”，否则调用方会
            // 在管道上再跑一遍。改为拆掉已启动的会话。
            let (reader, probe) = prepare_pty_handles(&mut session, File::try_clone)?;
            // 终端输出是单一流（stdout 与 stderr 共用），读到会话放开它（EIO）
            // 为止。
            let (chunk_tx, chunk_rx) = mpsc::channel::<Vec<u8>>();
            std::thread::spawn(move || drain_pipe(reader, &chunk_tx));
            // 输入交给写入线程：程序不读时终端写入会阻塞，而调用方绝不能在持有
            // 状态时卡住。
            let (input_tx, input_rx) = mpsc::channel::<WriteOp>();
            let writer = session.master;
            std::thread::spawn(move || write_terminal(writer, &input_rx));
            let launch = Launch {
                origin,
                command: command.to_owned(),
                from_model: true,
                description,
            };
            let terminal = Terminal::Tty {
                input: input_tx,
                terminal: probe,
            };
            let registered = self.register(
                launch,
                session.child,
                chunk_rx,
                Vec::new(),
                terminal,
                announce,
            );
            let task = registered.task;
            let io = registered.io;
            Ok(TtyLaunch { task, io })
        }
        #[cfg(not(unix))]
        {
            let _unused = (command, description, origin, announce);
            Err(TtyLaunchError::NoTerminal(
                "a terminal needs a Unix pseudo-terminal".into(),
            ))
        }
    }

    /// 收养一个**正在运行**的前台命令（Ctrl+B 转移）：中途接管它的子进程与
    /// 管道 channel，把已经读到的输出（`prior`）补进任务的文件和流，保证不丢。
    /// 调用方原来的管道读取线程继续喂 `chunk_rx`，读到 EOF 后自行结束。归属
    /// 永远是主对话（只有主轮次的前台运行器轮询 Ctrl+B 闩锁，子代理执行器不会
    /// 移交）。见 `docs/tools/background.md`。
    pub fn adopt(
        &self,
        command: &str,
        description: Option<String>,
        from_model: bool,
        child: Child,
        chunk_rx: mpsc::Receiver<Vec<u8>>,
        prior: Vec<u8>,
    ) -> LaunchedTask {
        let launch = Launch {
            command: command.to_string(),
            description,
            from_model,
            origin: None,
        };
        self.register(launch, child, chunk_rx, prior, Terminal::Pipe, true)
            .task
    }

    /// [`launch_from`]/[`launch_tty`]/[`adopt`] 的共同收尾：生成 id、打开中间
    /// 输出文件、登记任务、按需公告，并把子进程交给监控线程。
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
        // 命令和描述都是展开后才执行的（执行器会展开调用里的每个字符串）；从此
        // 之后凡是提到它们的地方——列表、管理器、提示详情、完成通知和模型通知
        // ——都只看模型写下的占位符（docs/state/secrets.md）。
        launch.command = self.redact(launch.command);
        launch.description = launch.description.map(|text| self.redact(text));
        let kill = CancelToken::new();
        let (input, terminal, tty) = match terminal {
            Terminal::Pipe => (None, None, false),
            Terminal::Tty { input, terminal } => (Some(input), Some(terminal), true),
        };
        // 监控线程在输出到达时读取终端的行模式；它拿自己的句柄，做这件事时不必
        // 碰注册表锁。
        let monitor_terminal = match terminal.as_ref() {
            Some(terminal) => terminal.try_clone().ok(),
            None => None,
        };
        // 被启动调用等待着的 TTY 会话生来就是等待者：早在调用进入等待之前发生的
        // 退出，仍然归这个调用报告（`pty::session`）。
        let io = Arc::new(if tty && !announce {
            SessionIo::waited(tty)
        } else {
            SessionIo::new(tty)
        });
        // 收养时此前的输出已经在会话里，任何查看者都能看到：移交它的调用已经把它
        // 当作模型所见报告过，之后的查看只是增量（docs/tools/bash-tools.md）。
        // 监控线程把它补进文件和事件循环，而不是再放一次进会话。
        if !prior.is_empty() {
            let _ = io.absorb(&prior);
        }
        let (id, output_path) = {
            let mut inner = self.inner.lock().expect("registry lock");
            // 抽一个内建风格的 id；与仍在运行的任务碰撞（极其罕见）就重抽。
            inner.next_id += 1;
            let mut candidate = task_id(entropy_seed(inner.next_id));
            while inner.tasks.contains_key(&candidate) {
                inner.next_id += 1;
                candidate = task_id(entropy_seed(inner.next_id));
            }
            let id = candidate;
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
        // 分流（tee）文件尽力而为：失败不过是少了中间读取这一条路径。
        if let Some(parent) = output_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        // 只有属主可读：日志是原始输出，命令可能把密钥值打印进去
        // （docs/state/secrets.md），而临时目录的默认权限会让所有用户都读得到。
        let mut options = std::fs::OpenOptions::new();
        options.write(true);
        options.create(true);
        options.truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(&output_path).ok();
        // 需要截断输出的报告会用整份文件来指代它
        // （`pty::fold::HeadTail`，docs/tools/bash-tools.md）。
        let monitor = MonitorHandle {
            registry: self.clone(),
            id: id.clone(),
            io: Arc::clone(&io),
            input,
            terminal: monitor_terminal,
        };
        if announce {
            self.announce(&id);
        }
        if file.is_some() {
            io.set_log(output_path.clone());
        }
        std::thread::spawn(move || monitor.run(child, prior, chunk_rx, kill, file));
        Registered {
            task: LaunchedTask { id, output_path },
            io,
        }
    }

    /// 向事件循环公告一个尚未公告就注册的任务（例如活得比调用更久的 `tty`
    /// 会话）：先发 `Started`，TTY 会话再补发当前屏幕。已公告或已消失的任务
    /// 什么也不发。
    pub fn announce(&self, id: &str) {
        let found = {
            let inner = self.inner.lock().expect("registry lock");
            inner
                .tasks
                .get(id)
                .map(|task| (Arc::clone(&task.io), task.launch.clone()))
        };
        let Some((io, launch)) = found else {
            return;
        };
        if !io.announce() {
            return;
        }
        let started = BgEvent::Started {
            id: id.to_string(),
            command: launch.command,
            description: launch.description,
            from_model: launch.from_model,
            origin: launch.origin,
        };
        let _ = self.events.send(started);
        if let Some(text) = io.screen_text() {
            let screen = BgEvent::Screen {
                id: id.to_string(),
                text: self.redact(text),
            };
            let _ = self.events.send(screen);
        }
    }

    /// 供模型工具执行器的 `bash_session` 使用：一个正在运行的会话；没有任务
    /// 拥有这个 id（已结束或从未存在）时为 `None`。
    #[must_use]
    pub fn session(&self, id: &str) -> Option<SessionHandle> {
        let inner = self.inner.lock().expect("registry lock");
        let task = inner.tasks.get(id)?;
        Some(SessionHandle {
            io: Arc::clone(&task.io),
            command: task.launch.command.clone(),
        })
    }

    /// TTY 会话中的程序读取终端的方式（`pty::spawn::line_mode`）；管道任务或
    /// 已消失的会话为 `None`。
    #[must_use]
    pub fn line_mode(&self, id: &str) -> Option<crate::pty::spawn::LineMode> {
        #[cfg(unix)]
        {
            let inner = self.inner.lock().expect("registry lock");
            let task = inner.tasks.get(id)?;
            let terminal = task.terminal.as_ref()?;
            crate::pty::spawn::line_mode(terminal)
        }
        #[cfg(not(unix))]
        {
            let _ = id;
            None
        }
    }

    /// 所有正在运行的任务，`(id, command)` 形式，旧 id 在前——未知会话的错误
    /// 会列出这些，帮模型找到正确的那个。
    #[must_use]
    pub fn sessions(&self) -> Vec<(String, String)> {
        let inner = self.inner.lock().expect("registry lock");
        let mut list = Vec::new();
        for (id, task) in &inner.tasks {
            if task.exited {
                continue;
            }
            list.push((id.clone(), task.launch.command.clone()));
        }
        list.sort();
        list
    }

    /// 活得比调用更久的 TTY 会话，`(id, command)` 形式；会话上限靠它统计和
    /// 列出。仍在自己 `bash` 调用里的命令不算——每个命令都跑在终端里
    /// （`docs/tools/bash-tools.md`），子代理的一批普通命令不能因为并非会话而
    /// 被拒。
    fn running_ttys(&self) -> Vec<(String, String)> {
        let mut candidates = Vec::new();
        {
            let inner = self.inner.lock().expect("registry lock");
            for (id, task) in &inner.tasks {
                if task.exited || task.input.is_none() {
                    continue;
                }
                candidates.push((
                    id.clone(),
                    task.launch.command.clone(),
                    Arc::clone(&task.io),
                ));
            }
        }
        let mut list = Vec::new();
        for (id, command, io) in candidates {
            if io.announced() {
                list.push((id, command));
            }
        }
        list.sort();
        list
    }

    /// 所有正在运行的任务，按 `bashlist` 的叫法
    /// （`docs/tools/bash-tools.md`）：id、命令、已运行时长、是否停在提示符，
    /// 旧 id 在前。
    #[must_use]
    pub fn running(&self) -> Vec<crate::pty::report::Listed> {
        use crate::pty::report::{Listed, Waiting};
        use crate::pty::settle::WaitKind;
        let mut tasks = Vec::new();
        {
            let inner = self.inner.lock().expect("registry lock");
            for (id, task) in &inner.tasks {
                if task.exited {
                    continue;
                }
                tasks.push((
                    id.clone(),
                    task.launch.command.clone(),
                    task.started,
                    Arc::clone(&task.io),
                ));
            }
        }
        let mut list: Vec<Listed> = Vec::new();
        for (id, command, started, io) in tasks {
            let waiting = Waiting::of(
                io.waiting(WaitKind::Input, io.mark()),
                io.password_prompt(),
            );
            list.push(Listed {
                id,
                command,
                running_for: started.elapsed(),
                waiting,
            });
        }
        list.sort_by_key(|entry| std::cmp::Reverse(entry.running_for));
        list
    }

    /// 请求运行中的任务以 `signal` 停止这是一个 `kill -s` 认得的名字，比如 `INT`、
    /// `TERM`；TTY 会话发给整个会话，管道任务发给进程组。任务同时被标记为已停止，
    /// 于是它的退出读作“停止”而不是“失败”（`docs/tools/bash-tools.md`）。
    pub fn signal(&self, id: &str, signal: &str) {
        let mut inner = self.inner.lock().expect("registry lock");
        let Some(task) = inner.tasks.get_mut(id) else {
            return;
        };
        if task.exited {
            return;
        }
        task.killed = true;
        let target = task.stop_target();
        drop(inner);
        target.signal(signal);
    }

    /// 向 TTY 会话键入 `chunks`：按顺序输入，遇到 chunk 要求就暂停
    /// （`pty::keys`）。
    ///
    /// # Errors
    /// 会话已消失或没有终端时，返回面向模型的说明。
    pub fn send_input(&self, id: &str, chunks: Vec<InputChunk>) -> Result<(), String> {
        let (input, io, node_repl) = {
            let inner = self.inner.lock().expect("registry lock");
            let Some(task) = inner.tasks.get(id).filter(|task| !task.exited) else {
                return Err(format!("session {id} is not running"));
            };
            let Some(input) = task.input.clone() else {
                return Err(format!(
                    "session {id} has no terminal to type into — it runs on a pipe (its \
                     stdin is /dev/null); you can still wait on it with bashwait, send <C-c> \
                     with bashsend, or stop it with bashkill"
                ));
            };
            #[cfg(unix)]
            let node_repl = task
                .terminal
                .as_ref()
                .is_some_and(crate::pty::spawn::foreground_node_repl);
            #[cfg(not(unix))]
            let node_repl = false;
            (input, Arc::clone(&task.io), node_repl)
        };
        // 一次输入开启新的重绘 epoch。Node REPL 会保留已提交的行，直到下一个
        // 提示符出现（`pty::session`）。
        let mut typed: Vec<u8> = Vec::new();
        for chunk in &chunks {
            typed.extend_from_slice(&chunk.bytes);
        }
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
        match input.send(keys) {
            Ok(()) => Ok(()),
            Err(_) => {
                io.typed();
                Err(format!("session {id} is no longer accepting input"))
            }
        }
    }

    /// 谁在读取已键入的会话 `id`：该终端的前台程序
    /// （`pty::spawn::foreground_program`）。管道任务、已消失的会话，或系统不肯
    /// 说明时，得到 [`Reader::Unknown`]。
    ///
    /// [`Reader::Unknown`]: crate::pty::keys::Reader::Unknown
    #[must_use]
    pub fn reader(&self, id: &str) -> crate::pty::keys::Reader {
        #[cfg(unix)]
        {
            let inner = self.inner.lock().expect("registry lock");
            let program = inner
                .tasks
                .get(id)
                .and_then(|task| task.terminal.as_ref())
                .and_then(crate::pty::spawn::foreground_program);
            match program {
                Some(program) => crate::pty::keys::Reader::of(&program),
                None => crate::pty::keys::Reader::Unknown,
            }
        }
        #[cfg(not(unix))]
        {
            let _ = id;
            crate::pty::keys::Reader::Unknown
        }
    }

    /// 像 Ctrl+C 一样中断任务：向它的进程组发 `SIGINT`。没有终端可键入的管道
    /// 任务就是这样收到 `<C-c>` 的。
    pub fn interrupt(&self, id: &str) {
        let pgid = {
            let inner = self.inner.lock().expect("registry lock");
            let Some(task) = inner.tasks.get(id).filter(|task| !task.exited) else {
                return;
            };
            task.pgid
        };
        signal_group(pgid, "INT");
    }

    /// 定稿一个留给等待调用报告的退出
    /// （`pty::session::SessionIo::end_wait`）：移除任务，如果事件循环知道它，
    /// 就发 `Exited`，其中 `observed` 表示模型是否已经读过。
    pub fn finalize(&self, id: &str, observed: bool) {
        let mut inner = self.inner.lock().expect("registry lock");
        let task = match inner.tasks.remove(id) {
            Some(task) => task,
            None => return,
        };
        if !task.io.announced() {
            return;
        }
        let code = task.io.exit().flatten();
        let owner = task.launch.origin.as_ref().map(|origin| origin.agent_id.clone());
        let ended = EndedSession {
            reader: owner,
            observed,
            killed: task.killed,
            code,
        };
        inner.remember_ended(id, ended);
        if !observed {
            let owner = task.launch.origin.as_ref().map(|origin| origin.agent_id.clone());
            let unread = UnreadExit {
                note: ExitNote::Unposted,
                owner,
                command: task.launch.command.clone(),
                io: Arc::clone(&task.io),
                code,
                killed: task.killed,
            };
            inner.push_unread_exit(id.to_string(), unread);
        }
        drop(inner);
        let exited = BgEvent::Exited {
            id: id.to_string(),
            code,
            killed: task.killed,
            observed,
        };
        let _ = self.events.send(exited);
    }

    /// 停止一个后台任务：标记为用户 kill，并同步 `SIGKILL` 整个进程组（TTY
    /// 会话则是整个会话）；监控线程的 kill token 是可移植后备。随后监控线程
    /// 报告 `Exited {killed: true}`。
    ///
    /// token 只在 kill 完成后才触发：监控线程会在一轮轮询内响应它并杀掉领导者
    /// 的组；而在通过终端定位会话的平台（macOS）上，领导者已死就没有会话可言，
    /// 事后的清扫什么也找不到，shell 里那些自成一组的作业仍会活着。
    pub fn kill(&self, id: &str) {
        let mut inner = self.inner.lock().expect("registry lock");
        let Some(task) = inner.tasks.get_mut(id) else {
            return;
        };
        if task.exited {
            return;
        }
        task.killed = true;
        let target = task.stop_target();
        let backstop = task.kill.clone();
        drop(inner);
        target.kill();
        backstop.cancel();
    }

    /// 停止所有正在运行的任务——退出或 `/clear` 时的清扫。同步执行（直接组
    /// kill），退出路径才不会留下一个孤儿 `ping`。每个任务的 kill token 在
    /// 其 kill 之后触发，顺序同 [`kill`](Self::kill)。
    pub fn kill_all(&self) {
        let mut targets: Vec<(StopTarget, CancelToken)> = Vec::new();
        {
            let mut inner = self.inner.lock().expect("registry lock");
            for task in inner.tasks.values_mut() {
                if task.exited {
                    continue;
                }
                task.killed = true;
                targets.push((task.stop_target(), task.kill.clone()));
            }
        }
        for (target, backstop) in targets {
            target.kill();
            backstop.cancel();
        }
    }

    /// 为**任何**前台运行抬起 Ctrl+B 闩锁：下一个轮询的运行器（代理组等待
    /// 循环、`!` shell、没有指名调用 id 的单元格）通过
    /// [`take_background_request`] 取走它并把自己交出去。
    ///
    /// [`take_background_request`]: BackgroundRegistry::take_background_request
    pub fn request_background(&self) {
        self.inner
            .lock()
            .expect("registry lock")
            .background_request = BackgroundRequest::Any;
    }

    /// 只为调用 `call_id` 抬起 Ctrl+B 闩锁：只有那个调用的运行器会取走它。
    /// 多条命令同时运行时，提示画在哪个单元格下，TUI 就为哪个调用抬起它；
    /// 兄弟调用照常运行。
    pub fn request_background_for(&self, call_id: &str) {
        self.inner
            .lock()
            .expect("registry lock")
            .background_request = BackgroundRequest::Call(call_id.to_string());
    }

    /// 取走**全局** Ctrl+B 闩锁，返回此前是否有待处理的。指名调用的闩锁会
    /// 留给那个调用的运行器。
    #[must_use]
    pub fn take_background_request(&self) -> bool {
        let mut inner = self.inner.lock().expect("registry lock");
        if inner.background_request != BackgroundRequest::Any {
            return false;
        }
        inner.background_request = BackgroundRequest::Lowered;
        true
    }

    /// 当 Ctrl+B 闩锁指向 `call_id`（或者是全局的）时取走它：本次运行正是用户
    /// 要求转入后台的那个。
    #[must_use]
    pub fn take_background_request_for(&self, call_id: &str) -> bool {
        let mut inner = self.inner.lock().expect("registry lock");
        match std::mem::take(&mut inner.background_request) {
            BackgroundRequest::Lowered => false,
            BackgroundRequest::Any => true,
            BackgroundRequest::Call(target) if target == call_id => true,
            other @ BackgroundRequest::Call(_) => {
                inner.background_request = other;
                false
            }
        }
    }

    /// 丢掉过期的 Ctrl+B 闩锁：每条前台命令启动时都会清除它，所以错过一条
    /// 命令的按键不会把下一条送进后台。
    pub fn clear_background_request(&self) {
        self.inner
            .lock()
            .expect("registry lock")
            .background_request = BackgroundRequest::Lowered;
    }

    /// 把一条面向模型的通知发布到看板，不带任何标记——任何报告都取不回它。
    /// 返回它的 [`seq`](PendingNotice::seq)。
    pub fn post_notice(&self, context: String, from_model: bool) -> u64 {
        let mut inner = self.inner.lock().expect("registry lock");
        let notice = PendingNotice {
            context,
            from_model,
            ..PendingNotice::default()
        };
        inner.push_notice(notice)
    }

    /// 发布子代理的完成通知，并标上代理 id 和结束的运行 `run`：由该运行的
    /// settle 指名（内核中的 `AgentRegistry::post_notice`），或由用户停止指名。
    /// 返回它的 [`seq`](PendingNotice::seq)。
    pub fn post_agent_notice(&self, context: String, agent: &str, run: Option<u64>) -> u64 {
        let mut inner = self.inner.lock().expect("registry lock");
        let notice = PendingNotice {
            context,
            from_model: true,
            agent: Some(agent.to_string()),
            run,
            ..PendingNotice::default()
        };
        inner.push_notice(notice)
    }

    /// 发布“用户又启动了已经 settle 的代理 `agent`”这条通知
    /// （`docs/agents/agent-tools.md`）。它标记在
    /// [`resumed`](PendingNotice::resumed) 上，表示不是完成，也**不**欠任何自动
    /// 后续轮次：在该运行自己的完成通知带来后续轮次前，没什么可回答的（内核里
    /// 的 `AgentRegistry::post_resume_notice` 是唯一调用者）。返回它的
    /// [`seq`](PendingNotice::seq)。
    pub fn post_agent_resume_notice(&self, context: String, agent: &str, run: u64) -> u64 {
        let mut inner = self.inner.lock().expect("registry lock");
        let notice = PendingNotice {
            context,
            resumed: Some(agent.to_string()),
            run: Some(run),
            ..PendingNotice::default()
        };
        inner.push_notice(notice)
    }

    /// 发布会话 `id` 退出的通知；事件循环处理一个没有调用观察到的 `Exited` 时
    /// 调用它。通知标上会话，使先报告该退出的伴随调用能把它取回
    /// （[`claim_exit`](Self::claim_exit)）。返回编号；若这类调用已经报告过，
    /// 返回 `None`——既不欠通知，也不欠通知单元格。整个过程在注册表锁内完成，
    /// 与认领相同，所以两者不会交错。
    pub fn post_exit_notice(&self, id: &str, context: String, from_model: bool) -> Option<u64> {
        let mut inner = self.inner.lock().expect("registry lock");
        let already_claimed = matches!(
            inner.unread_exits.get(id).map(|exit| exit.note),
            Some(ExitNote::Claimed)
        );
        if already_claimed {
            inner.unread_exits.remove(id);
            return None;
        }
        let notice = PendingNotice {
            shell: Some(id.to_string()),
            context,
            from_model,
            ..PendingNotice::default()
        };
        let seq = inner.push_notice(notice);
        if let Some(exit) = inner.unread_exits.get_mut(id) {
            exit.note = ExitNote::Posted(seq);
        }
        // 已放到看板上，由主代理读取——如果子代理的启动者再也听不到，子代理的
        // 通知也一样。
        for (ended_id, ended) in inner.ended.iter_mut().rev() {
            if ended_id == id {
                ended.reader = None;
                break;
            }
        }
        Some(seq)
    }

    /// 发布会话 `id` 停着等待无人看见的输入这一通知，并标记该会话——查看它的
    /// 伴随调用会取回通知
    /// （[`retract_shell_notices`](Self::retract_shell_notices)）。返回编号；
    /// 若模型在上次提示之后已经查看过该会话，返回 `None`：通知要说的话它已经
    /// 看见了。
    pub fn post_waiting_notice(&self, id: &str, context: String, from_model: bool) -> Option<u64> {
        let mut inner = self.inner.lock().expect("registry lock");
        let already_seen = inner
            .tasks
            .get(id)
            .is_some_and(|task| task.io.prompt_seen());
        if already_seen {
            return None;
        }
        let notice = PendingNotice {
            context,
            from_model,
            shell: Some(id.to_string()),
            ..PendingNotice::default()
        };
        Some(inner.push_notice(notice))
    }

    /// 会话 `id` 的通知正要送往启动子代理自己的队列
    /// （`docs/agents/agent-tool.md`）：内核的 `AgentRegistry::route_shell_note`
    /// 在持有该队列锁时询问，判断是否还欠它。伴随调用已报告的退出不算欠；
    /// 模型此后看过的提示也不算。欠着的退出带着认领所需的一切离开看板，并随
    /// 通知传递，启动者自己的调用随后从队列认领它
    /// （[`claim_exit`](Self::claim_exit)）。
    pub fn take_shell_notice(&self, id: &str, waiting: bool) -> ShellNotice {
        let mut inner = self.inner.lock().expect("registry lock");
        let owed_exit = if waiting {
            let seen = inner
                .tasks
                .get(id)
                .is_some_and(|task| task.io.prompt_seen());
            if seen {
                return ShellNotice::Covered;
            }
            None
        } else {
            let removed = inner.unread_exits.remove(id);
            match removed {
                Some(exit) if exit.note == ExitNote::Claimed => return ShellNotice::Covered,
                Some(exit) => Some(ClaimedExit {
                    command: exit.command,
                    io: exit.io,
                    killed: exit.killed,
                    code: exit.code,
                }),
                None => None,
            }
        };
        inner.notice_seq += 1;
        let seq = inner.notice_seq;
        ShellNotice::Owed {
            exit: owed_exit,
            seq,
        }
    }

    /// 一个伴随调用指名了不再运行的会话 `id`。若它以无人听说过的退出结束
    /// ——通知尚未发布，或已发布但未被读——该调用就自行报告退出：取回那条
    /// 通知（连同会话的任何等待通知），并交出报告所需的信息。没有可报告内容时
    /// 返回 `None`：通知已被读、已有调用认领，或根本没有这个 id
    /// （`docs/tools/bash-tools.md` *One notice per exit*）。
    ///
    /// `caller` 是发起调用的子代理，主代理为 `None`。只有通知真正的读者才能
    /// 认领：主代理认领看板上的，子代理认领它启动的 shell 的——无论尚未发布，
    /// 还是已进入自己的队列。别人取走通知，读者就永远听不到命令的结局。
    pub fn claim_exit(&self, id: &str, caller: Option<&str>) -> Option<ClaimedExit> {
        if let Some(claimed) = self.claim_board_exit(id, caller) {
            return claimed;
        }
        // 先放掉看板锁：代理的锁总是在它之前获取，绝不能嵌套在这里面。
        // 通知编号会加入已撤回集合，于是为它持有的单元格也一起消失。
        let (exit, seq) = self.notes.as_ref()?.claim_routed_exit(caller?, id)?;
        self.inner
            .lock()
            .expect("registry lock")
            .retracted
            .insert(seq);
        Some(exit)
    }

    /// 在本看板自己的未读退出上执行 [`claim_exit`](Self::claim_exit)：会话在此
    /// 没有未读退出时为 `None`；否则给出认领结果——通知不属于 `caller` 时是
    /// “无”。
    fn claim_board_exit(&self, id: &str, caller: Option<&str>) -> Option<Option<ClaimedExit>> {
        let mut guard = self.inner.lock().expect("registry lock");
        let inner = &mut *guard;
        let Some(exit) = inner.unread_exits.get_mut(id) else {
            return None;
        };
        if !exit.claimable_by(caller) {
            return Some(None);
        }
        let claimable_note = exit.note;
        let claimed = ClaimedExit {
            command: exit.command.clone(),
            killed: exit.killed,
            io: Arc::clone(&exit.io),
            code: exit.code,
        };
        if claimable_note == ExitNote::Unposted {
            // 循环以后发布时会发现它已被认领，于是不再发布。
            exit.note = ExitNote::Claimed;
        } else {
            inner.unread_exits.remove(id);
        }
        inner.retract_shell(id);
        Some(Some(claimed))
    }

    /// 会话 `id` 如何结束（若它还在最近结束的一批里）。没有退出可认领的伴随
    /// 调用借此说明情况，而不是只回一句“没有此会话”
    /// （`docs/tools/bash-tools.md` *One notice per exit*）。仍在运行、早已
    /// 消失或从未存在的 id 返回 `None`。
    #[must_use]
    pub fn ended(&self, id: &str) -> Option<EndedSession> {
        let inner = self.inner.lock().expect("registry lock");
        for (ended_id, ended) in inner.ended.iter().rev() {
            if ended_id == id {
                return Some(ended.clone());
            }
        }
        None
    }

    /// 丢掉会话 `id` 的未读退出：不会再为它发布通知（`/clear` 在退出到达前
    /// 清掉了该 shell），因此任何认领都不得让它的输出继续留存。
    pub fn forget_exit(&self, id: &str) {
        let mut inner = self.inner.lock().expect("registry lock");
        inner.unread_exits.remove(id);
    }

    /// 取回会话 `id` 的未读通知：一个伴随调用刚刚查看过它，因此诸如“正在等待
    /// 输入”的通知不会泄露模型尚未看到的内容，只会在之后到达模型。编号记为
    /// 已撤回，循环据此丢弃为它们保留的单元格
    /// （[`take_retracted`](Self::take_retracted)）。
    ///
    /// 只处理 `caller` 自己的通知：主代理（`None`）的看板上，子代理的在其
    /// 队列里。其他读这条会话通知的人，都还没看见这次查看所显示的内容。
    pub fn retract_shell_notices(&self, id: &str, caller: Option<&str>) {
        let Some(agent) = caller else {
            self.inner.lock().expect("registry lock").retract_shell(id);
            return;
        };
        // 先拿代理的锁，并在拿本看板锁之前放掉。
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

    /// 从看板取回 `agent` 第 `run` 次运行的完成通知（尚未被取走的）：一份
    /// `agentoutput` 报告已经把内容交给主代理。记住编号，循环据此丢弃对应的
    /// 单元格（[`take_retracted`](Self::take_retracted)）。返回之前是否还有
    /// 任何通知。更早运行的完成通知
    /// （[`take_earlier_agent_notices`](Self::take_earlier_agent_notices)）和
    /// “用户再次启动”通知
    /// （[`retract_agent_resume_notice`](Self::retract_agent_resume_notice)）
    /// 不在此列。
    pub fn retract_agent_notice(&self, agent: &str, run: u64) -> bool {
        self.inner.lock().expect("registry lock").retract(|notice| {
            notice.agent.as_deref() == Some(agent) && notice.run == Some(run)
        })
    }

    /// 从看板取走 `agent` 在 `run` 之前各次运行的完成通知（尚未被取走的），
    /// 按最旧在前返回内容。关于 `run` 的报告会带上它们，因为每条都是主代理
    /// 尚未读到的答案，并出现在它报告的那条之前
    /// （`docs/agents/agent-tools.md` *One notice per answer*）。编号像
    /// [`retract_agent_notice`](Self::retract_agent_notice) 一样被记住，其
    /// 单元格随之丢弃。
    pub fn take_earlier_agent_notices(&self, agent: &str, run: u64) -> Vec<String> {
        let mut inner = self.inner.lock().expect("registry lock");
        let queued = std::mem::take(&mut inner.pending_notices);
        let mut keep = Vec::new();
        let mut taken = Vec::new();
        for notice in queued {
            let earlier = notice.agent.as_deref() == Some(agent)
                && notice.run.is_some_and(|of| of < run);
            if earlier {
                taken.push(notice);
            } else {
                keep.push(notice);
            }
        }
        inner.pending_notices = keep;
        for notice in &taken {
            inner.retracted.insert(notice.seq);
        }
        taken.into_iter().map(|notice| notice.context).collect()
    }

    /// 从看板取回“用户又启动了 `agent`”的通知（尚未被取走的）：主代理已经
    /// 收到那次运行的结局，这条通知之后只会告诉它代理在运行、之后还会有消息。
    /// 编号像 [`retract_agent_notice`] 一样记住。返回之前是否还有一条。代理
    /// 注册表在自己的锁下决定何时执行
    /// （`docs/agents/agent-tools.md` *A resume is news when it starts*）。
    ///
    /// [`retract_agent_notice`]: Self::retract_agent_notice
    pub fn retract_agent_resume_notice(&self, agent: &str) -> bool {
        let mut inner = self.inner.lock().expect("registry lock");
        inner.retract(|notice| notice.resumed.as_deref() == Some(agent))
    }

    /// 通知 `seq` 是否在模型读到之前就从看板取回了？循环在一轮结束时 settle
    /// 每个持有的通知单元格时问一次：`true` 表示该单元格要记录一条没人发出的
    /// 通知。
    #[must_use]
    pub fn take_retracted(&self, seq: u64) -> bool {
        self.inner
            .lock()
            .expect("registry lock")
            .retracted
            .remove(&seq)
    }

    /// 忘掉所有通知——已发布的与已撤回的——供 `/clear` 使用：被清空的对话
    /// 不欠通知，也不欠后续轮次。
    pub fn clear_notices(&self) {
        let mut inner = self.inner.lock().expect("registry lock");
        inner.unread_exits.clear();
        inner.pending_notices.clear();
        inner.retracted.clear();
    }

    /// 按到达顺序取走所有已发布通知，每条只投递一次——用于每轮开始前的进行中
    /// 代理，或轮次边界的分发（其中尚未取走、由模型发起的通知值得自动后续
    /// 轮次）。通知在这里被取走的退出就算已听说，不再可认领。
    #[must_use]
    pub fn take_pending_notices(&self) -> Vec<PendingNotice> {
        let mut guard = self.inner.lock().expect("registry lock");
        let inner = &mut *guard;
        let taken = std::mem::take(&mut inner.pending_notices);
        // 在这里被读到的退出已经听说：之后指名其会话的调用不会报告新东西。
        for note in &taken {
            let Some(id) = &note.shell else {
                continue;
            };
            let posted_here = inner
                .unread_exits
                .get(id)
                .is_some_and(|exit| exit.note == ExitNote::Posted(note.seq));
            if posted_here {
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
