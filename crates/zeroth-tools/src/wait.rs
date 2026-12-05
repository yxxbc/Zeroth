//! 等待时长策略：模型给的 `wait`/`timeout` 如何换算成毫秒。

use serde::Deserialize;

use crate::args::{AgentOutputArgs, lenient, parse_args};
use zeroth_model::tool_names::{BASH_KILL_TOOL, BASH_SEND_TOOL, BASH_WAIT_TOOL};

/// 模型没有指定 `wait` 时，一次 `bash` 调用等待命令多久
/// （`docs/tools/bash-tools.md`）——足以跑完一次构建或测试。等待结束不会
/// 停止命令。
pub const BASH_DEFAULT_TIMEOUT_MS: u64 = 120_000;

/// 模型给出的 `wait`（或旧字段 `timeout`）会被钳制到的上限。
pub const BASH_MAX_TIMEOUT_MS: u64 = 600_000;

/// 模型没有指定 `timeout` 时，一次旧式 `bash_session` 调用等待命令响应多久。
pub const SESSION_DEFAULT_TIMEOUT_MS: u64 = 10_000;

/// 一次 `bashsend` 调用等待程序回应所输入内容的时间——REPL 的回应远快于此；
/// 程序再次等待输入或退出时调用会提前返回。这个值不由模型选择：更长的等待
/// 属于 `bashwait`。
pub const SEND_WAIT_MS: u64 = 10_000;

/// `agentoutput` 调用等待 agent 稳定下来的最长时间——与 bash 工具的上限相同，
/// 单位是秒。
pub const AGENT_WAIT_MAX_SECS: u64 = 600;

/// 从记录下来的参数读取一次 `agentoutput` 调用的等待毫秒数——
/// [`AgentOutputArgs::wait_ms`] 的规则，让运行中单元格的时钟与执行器实际
/// 等待的时间完全一致（`bash_wait_ms` 的对应物）。参数解析失败或没有参数时
/// 不等待。
#[must_use]
pub fn agent_output_wait_ms(arguments: Option<&str>) -> u64 {
    arguments
        .and_then(|arguments| parse_args::<AgentOutputArgs>(arguments).ok())
        .map_or(0, |args| args.wait_ms())
}

/// 命令留下了仍在运行的进程（`server & …`）且该进程随命令结束时，一次
/// `bash` 调用面向模型的结果会追加的说明（docs/tools/bash-tools.md）。
pub const REAPED_NOTE: &str = "Note: a process this command started in the background (`&`) \
    was stopped when the command finished. To keep one running, start it in its own bash \
    call with wait: 0.";

/// 去掉末尾 `&` 后的 `command`——用于本就准备在后台运行的命令：末尾的 `&`
/// 会让它被后台化两次，任务自己的 shell 会立刻退出，任务回收时又停掉它启动的
/// 进程。只处理结尾处孤立的 `&`；`&&`、转义的 `\&` 以及重定向的 `>&` 保持
/// 原样。
#[must_use]
pub fn without_trailing_ampersand(command: &str) -> &str {
    let trimmed = command.trim_end();
    let Some(rest) = trimmed.strip_suffix('&') else {
        return command;
    };
    let rest = rest.trim_end();
    if rest.is_empty() || rest.ends_with(['&', '\\', '>', '<', '|']) {
        return command;
    }
    rest
}

/// 所有 `bash` 等待背后的唯一规则：模型的 `wait`（秒），否则旧的 `timeout`
/// （毫秒），否则 [`BASH_DEFAULT_TIMEOUT_MS`]——再钳制到
/// `1..=`[`BASH_MAX_TIMEOUT_MS`]。执行器（[`crate::args::BashArgs::wait_ms`]）和运行中
/// 单元格的时钟行（[`bash_wait_ms`]）共用它，所以单元格报出的就是执行器
/// 等待的。
pub(crate) fn effective_bash_wait_ms(wait: Option<u64>, timeout: Option<u64>) -> u64 {
    wait.map(|secs| secs.saturating_mul(1000))
        .or(timeout)
        .unwrap_or(BASH_DEFAULT_TIMEOUT_MS)
        .clamp(1, BASH_MAX_TIMEOUT_MS)
}

/// 只有等待字段，供时钟行使用：一次类型化解析，跳过 `command`（大调用里可能
/// 有上千字节的 heredoc），也不复制它；完整反序列化 [`BashArgs`] 会在实时
/// 单元格每一帧动画重绘时分配命令字符串。
#[derive(Deserialize)]
struct WaitFields {
    #[serde(default, deserialize_with = "lenient::count")]
    wait: Option<u64>,
    #[serde(default, alias = "timeout_ms", deserialize_with = "lenient::count")]
    timeout: Option<u64>,
}

impl WaitFields {
    fn of(arguments: Option<&str>) -> Self {
        arguments
            .and_then(|args| parse_args::<Self>(args).ok())
            .unwrap_or(Self {
                wait: None,
                timeout: None,
            })
    }
}

/// 一次 `bash` 调用带着这些原样 `arguments` 时，返回前等待多少毫秒——
/// [`crate::args::BashArgs::wait_ms`] 的规则从等待字段读出，让实时单元格能在时钟旁报出它
/// （`(22s · wait 1m 50s)`，`docs/ui/tool-streaming.md`）。没有参数记录
/// （`None`——dummy 后端的脚本调用、应用合成的调用）或参数不是对象时取默认值：
/// 执行器对未指定等待的调用正是这样处理的，绝不隐藏额外条件。
#[must_use]
pub fn bash_wait_ms(arguments: Option<&str>) -> u64 {
    let fields = WaitFields::of(arguments);
    effective_bash_wait_ms(fields.wait, fields.timeout)
}

/// [`bash_wait_ms`] 在“调用正在运行的会话”场景下的对应物，按线上 `name`
/// 分派：`bashsend` 固定的 [`SEND_WAIT_MS`]、`bashwait` 自己的 `wait`（默认
/// [`BASH_DEFAULT_TIMEOUT_MS`]）、旧式 `bash_session` 的 `timeout`（默认
/// [`SESSION_DEFAULT_TIMEOUT_MS`]）——让运行中单元格的时钟报出执行器实际等待
/// 的时间。
#[must_use]
pub fn session_wait_ms(name: &str, arguments: Option<&str>) -> u64 {
    let fields = WaitFields::of(arguments);
    match name {
        BASH_SEND_TOOL | BASH_KILL_TOOL => SEND_WAIT_MS,
        BASH_WAIT_TOOL => effective_session_wait_ms(fields.wait, fields.timeout),
        _ => effective_session_timeout_ms(fields.timeout),
    }
}

/// 一次 `bashwait` 的等待：`wait`（秒）——允许 `0`，表示立即看一眼就返回——
/// 否则旧的 `timeout`（毫秒），否则 [`BASH_DEFAULT_TIMEOUT_MS`]，最多
/// [`BASH_MAX_TIMEOUT_MS`]。
pub(crate) fn effective_session_wait_ms(wait: Option<u64>, timeout: Option<u64>) -> u64 {
    wait.map(|secs| secs.saturating_mul(1000))
        .or(timeout)
        .unwrap_or(BASH_DEFAULT_TIMEOUT_MS)
        .min(BASH_MAX_TIMEOUT_MS)
}

/// 所有旧式 `bash_session` 等待背后的唯一规则：模型自己的 `timeout`，否则
/// [`SESSION_DEFAULT_TIMEOUT_MS`]，再钳制到 `1..=`[`BASH_MAX_TIMEOUT_MS`]。
pub(crate) fn effective_session_timeout_ms(timeout: Option<u64>) -> u64 {
    timeout
        .unwrap_or(SESSION_DEFAULT_TIMEOUT_MS)
        .clamp(1, BASH_MAX_TIMEOUT_MS)
}
