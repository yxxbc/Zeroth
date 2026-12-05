//! herdr 集成：把会话所在的复用器窗格告诉 herdr，说清 agent 在干什么
//! （`docs/architecture/herdr.md`）。
//!
//! herdr 是给编码 agent 用的终端复用器：侧栏把每个窗格里的 agent 显示成**忙碌**、
//! **被阻塞**（等你答复）、**完成**（还没看）或**空闲**，需要你时或完成时通知。
//! 它自带的规则靠读屏幕认 agent；其他 agent 自己上报。
//!
//! 这个模块就是“自己上报”那一半，分成四层：
//!
//! - 本文件：状态模型（[`Activity`]、[`Status`]）、[`pane`] 的环境判定、把 [`App`]
//!   读成 [`Activity`] 的纯函数，以及拼给模型之外的人看的那几行文案。
//! - [`tracker`]：把 [`Activity`] 变成“要不要发、发什么”，只在真的变了时给报告。
//! - [`wire`]：请求的 JSON 形状、回复的判定、序号递增规则。
//! - [`worker`]：一个后台线程拿最新报告去写 socket，失败退避重试，退出时释放窗格。
//!
//! 判定与拼装全是纯函数；只有 [`worker`] 碰时钟、线程与 socket，所以事件循环永远
//! 不会因为 herdr 慢而慢。

use std::path::PathBuf;

pub use zeroth_model::types::{HERDR_ENV, PANE_ID_ENV, SOCKET_PATH_ENV};

use zeroth_app::app::{App, ReviewPage};
use zeroth_context::agents::AgentRun;
use zeroth_kernel::ask::AskQuestion;
use zeroth_kernel::permission::{self, PermissionKind, PermissionRequest};
use zeroth_model::tools::PathDisplay;

mod tracker;
mod wire;
mod worker;

pub use tracker::{Tracker, next_seq};
pub use wire::{release_request, reply_outcome, report_request};
pub use worker::{Reporter, Timing, send, socket_acceptable};

#[cfg(test)]
mod tests;

/// 关掉整个集成的开关：设成 `0`/`false`/`no`/`off` 之一即不启用。
pub const DISABLE_ENV: &str = "ZEROTH_HERDR";

/// 这个插件的 `source`——herdr 按 source 分别记住每个窗格的序号水位。
pub const SOURCE: &str = "zeroth";

/// 这个 agent 在 herdr 里的名字。
pub const AGENT: &str = "zeroth";

/// 一条阻塞消息最多多少个字符——herdr 的侧栏放得下的长度。
pub const MESSAGE_MAX_CHARS: usize = 80;

/// 一次请求（写一行、读一行）最多等这么久。herdr 对上报不设自己的截止时间，
/// 所以每次连接都得自己带表。
pub const REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(500);

/// 退出时等释放请求落地的上限。
pub const RELEASE_WAIT: std::time::Duration = std::time::Duration::from_millis(400);

/// 第一次重试的间隔；之后按失败次数翻倍。
pub const FIRST_RETRY: std::time::Duration = std::time::Duration::from_secs(1);

/// 已送达的报告多久重发一次——herdr 记住的自报状态不会自己过期。
pub const KEEPALIVE: std::time::Duration = std::time::Duration::from_secs(30);

/// `--resume` 后面最多跟几个参数。
pub const RESUME_MAX_ARGS: usize = 64;

/// `--resume` 参数合计最多多少字节。
pub const RESUME_MAX_BYTES: usize = 8 * 1024;

/// 恢复会话用的开关。
const RESUME_FLAG: &str = "--resume";

/// 一次失败回合的消息前缀。
const FAILURE_PREFIX: &str = "Turn failed: ";

/// agent 此刻在做什么，用 herdr 的三个词表达。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// 等着用户的下一条消息——在用户看过之前，herdr 把它显示为“完成”。
    Idle,
    /// 忙：有回合在跑，或者还有子代理在工作。
    Working,
    /// 在等用户：权限询问、问题，或者一个失败的回合。
    Blocked,
}

impl State {
    /// herdr 的接口里怎么写。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Working => "working",
            Self::Blocked => "blocked",
        }
    }
}

/// 这个进程所在的窗格。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pane {
    /// herdr 给这个窗格的 id（`w1:p3`），每个请求原样带上。
    pub id: String,
    /// herdr 的接口 socket。
    pub socket: PathBuf,
}

/// 从这个进程的环境里找出 herdr 窗格——`var` 是边界层的环境查询。不在 herdr
/// 里时返回 `None`：除非 [`HERDR_ENV`] 正好是 `1`（herdr 对自己集成的规矩）、
/// 窗格 id 与 socket 都在，并且没有被 [`DISABLE_ENV`] 关掉。
#[must_use]
pub fn pane(var: impl Fn(&str) -> Option<String>) -> Option<Pane> {
    if var(DISABLE_ENV).is_some_and(|value| is_off(&value)) {
        return None;
    }
    // 只认字面量 `1`：别的值无论读起来多像“开”，都不是 herdr 设的。
    if var(HERDR_ENV)?.trim() != "1" {
        return None;
    }
    let id = var(PANE_ID_ENV)?.trim().to_string();
    let socket = var(SOCKET_PATH_ENV)?;
    if id.is_empty() || socket.trim().is_empty() {
        return None;
    }
    Some(Pane {
        id,
        socket: PathBuf::from(socket),
    })
}

/// 每个 `ZEROTH_*` 开关读作“关”的那几种写法。
fn is_off(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "0" | "false" | "no" | "off"
    )
}

/// 会话此刻在做什么——`activity` 在每次循环末尾从 [`App`] 读出来。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Activity {
    /// 有回合在跑：一次回复、一条 `!` 命令、一次压缩，或者一个后台通知引出的
    /// 后续回合。
    pub turn: bool,
    /// 还有子代理在工作（[`agent_busy`]）。
    pub agents: bool,
    /// 一个开着的弹窗——权限询问或问题，不管是谁提出的——在问用户什么，压成一行。
    pub waiting: Option<String>,
    /// 当前是哪个会话（历史代数）。失败只跟它所在的会话走。
    pub conversation: u64,
}

/// 把 `app` 读成 [`Activity`]。
#[must_use]
pub fn activity(app: &App) -> Activity {
    Activity {
        turn: app.turn_active(),
        agents: app.agents().iter().any(agent_busy),
        waiting: waiting_message(app),
        conversation: app.history_generation(),
    }
}

/// 这个会话正在等用户回答什么，压成一行；没有在等时 `None`。
///
/// 三个可能的来源，按屏幕上的先后取：权限询问、问题弹窗、启动时的钩子审查页。
/// 它们问的事情在得到回答之前一件都不会执行，所以“等着”这件事本身就是要点。
fn waiting_message(app: &App) -> Option<String> {
    if let Some(prompt) = app.permission() {
        return Some(one_line(&permission_message(
            &prompt.request,
            app.path_display(),
        )));
    }
    if let Some(prompt) = app.ask() {
        return Some(one_line(&question_message(&prompt.request.questions)));
    }
    let page = app.menus.config_review.as_ref()?.pages.first()?;
    Some(one_line(&review_message(page)))
}

/// 审查页压成一行：每个钩子按它的事件与匹配式列出来。
fn review_message(page: &ReviewPage) -> String {
    let names: Vec<&str> = page.items().map(|item| item.title.as_str()).collect();
    format!("Trust hooks: {}", names.join(", "))
}

/// 这个子代理还在干活吗？已通告或正在跑——或者已经停下但队列里还有话，而那话
/// 会让它重新跑起来：一条它自己循环会取走的引导消息，或者边界在下一个 tick 交过去
/// 的 Tab 后续回合。中间报一次空闲，等于让 herdr 在会话即将继续之前宣布它完成。
#[must_use]
pub fn agent_busy(run: &AgentRun) -> bool {
    !run.status.is_final() || !run.queued.is_empty() || !run.followups.is_empty()
}

/// 一条权限询问压成一行：标题加上它指的东西——文件名按屏幕上的写法（`paths`），
/// 命令原样，会话则用它要跑的程序。
fn permission_message(request: &PermissionRequest, paths: &PathDisplay) -> String {
    let subject = match request.kind {
        PermissionKind::Write | PermissionKind::Edit => paths.display(&request.target),
        PermissionKind::Bash => request.target.clone(),
        PermissionKind::Session => request
            .detail
            .clone()
            .unwrap_or_else(|| request.target.clone()),
    };
    format!("{}: {subject}", permission::title(request.kind))
}

/// 一个问题弹窗压成一行：第一条问题，后面还有几条。
fn question_message(questions: &[AskQuestion]) -> String {
    let first = questions.first().map_or("", |q| q.question.as_str());
    match questions.len() {
        0 | 1 => format!("Question: {first}"),
        n => format!("Question: {first} (+{} more)", n - 1),
    }
}

/// `text` 压成一行——每一段空白或控制字符都变成一个空格，于是命令行里的终端转义
/// 序列绝不会跑到 herdr 的屏幕上——再截到 [`MESSAGE_MAX_CHARS`] 个字符，结尾留
/// `…`。
fn one_line(text: &str) -> String {
    let joined = text
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if joined.chars().count() <= MESSAGE_MAX_CHARS {
        return joined;
    }
    let mut cut: String = joined.chars().take(MESSAGE_MAX_CHARS - 1).collect();
    cut.push('…');
    cut
}

/// 要上报给 herdr 的一个状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    /// 三个词之一。
    pub state: State,
    /// 阻塞时给用户看的那一行；其他状态是 `None`。
    pub message: Option<String>,
}

/// herdr 重启之后用来把这个会话带回来的命令：有记录的会话是
/// `{bin} --resume {id}`（退出提示里给的就是这条，`docs/cli/cli.md`），第一条消息
/// 之前或 `/clear` 之后是 `{bin}` 本身——那时它回来就是一个全新会话。`bin` 不是
/// herdr 会运行的命令名时返回 `None`。
///
/// 照抄 herdr 的校验规则，是因为一条被拒的命令会连它搭车的那条状态报告一起丢掉：
/// 任何带单引号或控制字符的词都不行，词数不超过 [`RESUME_MAX_ARGS`]、词之间不超过
/// [`RESUME_MAX_BYTES`] 字节。坏掉的会话 id 只是不带，于是退化成一次全新启动。
#[must_use]
pub fn resume_argv(bin: &str, session: Option<&str>) -> Option<Vec<String>> {
    if !plain_command(bin) {
        return None;
    }
    let resumable = session.filter(|id| {
        !id.is_empty()
            && !id.chars().any(|c| c == '\'' || c.is_control())
            && bin.len() + RESUME_FLAG.len() + id.len() <= RESUME_MAX_BYTES
    });
    let mut argv = vec![bin.to_string()];
    if let Some(id) = resumable {
        argv.extend([RESUME_FLAG.to_string(), id.to_string()]);
    }
    let bytes: usize = argv.iter().map(String::len).sum();
    (argv.len() <= RESUME_MAX_ARGS && bytes <= RESUME_MAX_BYTES).then_some(argv)
}

/// herdr 会不会把 `name` 当成恢复命令的第一个词？它把命令打进窗格的 shell，由
/// `PATH` 去找：字母、数字、`_`、`.`、`-`，且不以 `-` 开头——**绝不是一条路径**。
fn plain_command(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

/// 一次上报：状态，加上能重启这个会话的命令。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    /// 状态与阻塞消息。
    pub status: Status,
    /// 恢复命令；没有就不带。
    pub resume: Option<Vec<String>>,
}
