//! 工具参数结构，以及模型常见“差一点”写法的宽松解析。

use serde::Deserialize;

use crate::wait::{
    AGENT_WAIT_MAX_SECS, effective_bash_wait_ms, effective_session_timeout_ms,
    effective_session_wait_ms, without_trailing_ampersand,
};

#[derive(Deserialize)]
pub struct GrepArgs {
    pub pattern: String,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub glob: Option<String>,
    #[serde(default)]
    pub case_insensitive: Option<bool>,
    #[serde(default)]
    pub limit: Option<usize>,
    /// 每条命中前后各带几行（`-A`/`-B` 的并集，从 0 到 5）。
    ///
    /// 只有命中行时，读的人必须再 `read` 一次才知道上下文——一次工具往返换
    /// 一句话。带上下文能把"这一行属于哪个函数、前后发生了什么"一次说清。
    #[serde(default)]
    pub context: Option<usize>,
    /// 是否包含被 `.gitignore` 忽略及隐藏的文件（仍跳过 `.git/`）。
    #[serde(default, deserialize_with = "lenient::flag")]
    pub include_ignored: bool,
}

#[derive(Deserialize)]
pub struct GlobArgs {
    pub pattern: String,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
    /// 是否包含被 `.gitignore` 忽略及隐藏的文件（仍跳过 `.git/`）。
    #[serde(default, deserialize_with = "lenient::flag")]
    pub include_ignored: bool,
}

/// `web_search` 的参数（`docs/tools/web-search.md`）。
#[derive(Debug, Clone, serde::Deserialize, Default)]
pub struct WebSearchArgs {
    /// 要搜索的内容。
    #[serde(default)]
    pub query: String,
    /// 只保留这些域名。
    #[serde(default)]
    pub allowed_domains: Vec<String>,
    /// 丢弃这些域名。
    #[serde(default)]
    pub blocked_domains: Vec<String>,
}

/// `web_fetch` 的参数。
#[derive(Debug, Clone, serde::Deserialize, Default)]
pub struct WebFetchArgs {
    /// 绝对 URL。
    #[serde(default)]
    pub url: String,
    /// 长文档中的第几页。
    #[serde(default)]
    pub page: Option<usize>,
}

/// 解析后的 `agent` 参数（`docs/agents/agent-tool.md`）。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct AgentArgs {
    pub description: String,
    pub prompt: String,
    /// 特化类型（默认 `general-purpose`）。
    #[serde(default)]
    pub subagent_type: Option<String>,
    /// Schema 默认是 **true**——后台启动。
    #[serde(default)]
    pub run_in_background: Option<bool>,
}

impl AgentArgs {
    /// 实际生效的子 agent 类型。
    #[must_use]
    pub fn agent_type(&self) -> &str {
        self.subagent_type
            .as_deref()
            .filter(|t| !t.trim().is_empty())
            .unwrap_or(zeroth_model::tool_names::GENERAL_PURPOSE)
    }

    /// 实际生效的后台标志（Schema 默认是 `true`）。
    #[must_use]
    pub fn background(&self) -> bool {
        self.run_in_background.unwrap_or(true)
    }
}

/// 解析后的 `agentsend` 参数（`docs/agents/agent-tools.md`）。id 也接受模型
/// 常用的短名，message 也接受模型表达它的其它词——意图明确的调用不会因为
/// 一个拼写就被拒绝（bash 伴随工具同样的规则）。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct AgentSendArgs {
    #[serde(alias = "id", alias = "agentId", alias = "agent")]
    pub agent_id: String,
    #[serde(alias = "text", alias = "prompt", alias = "input")]
    pub message: String,
}

impl AgentSendArgs {
    /// 按原样给出的 id，去掉首尾空白。
    #[must_use]
    pub fn id(&self) -> &str {
        self.agent_id.trim()
    }
}

/// 解析后的 `agentoutput` 参数（`docs/agents/agent-tools.md`）。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct AgentOutputArgs {
    #[serde(alias = "id", alias = "agentId", alias = "agent")]
    pub agent_id: String,
    /// 等待 agent 稳定下来的秒数；缺省或 `0` 表示只看一眼。
    #[serde(default, deserialize_with = "lenient::count")]
    pub wait: Option<u64>,
}

impl AgentOutputArgs {
    /// 按原样给出的 id，去掉首尾空白。
    #[must_use]
    pub fn id(&self) -> &str {
        self.agent_id.trim()
    }

    /// 实际等待的毫秒数：`wait` 按秒计，默认不等待，最多
    /// [`AGENT_WAIT_MAX_SECS`]。
    #[must_use]
    pub fn wait_ms(&self) -> u64 {
        self.wait
            .unwrap_or(0)
            .min(AGENT_WAIT_MAX_SECS)
            .saturating_mul(1000)
    }
}

/// 只点名一个 agent、不带其它参数的工具的解析结果（`agentkill`）。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct AgentIdArgs {
    #[serde(alias = "id", alias = "agentId", alias = "agent")]
    pub agent_id: String,
}

impl AgentIdArgs {
    /// 按原样给出的 id，去掉首尾空白。
    #[must_use]
    pub fn id(&self) -> &str {
        self.agent_id.trim()
    }
}

/// 解析后的 `bash` 参数（`docs/tools/bash-tools.md`）。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct BashArgs {
    pub command: String,
    /// 调用返回前等待的秒数；`0` 表示在后台启动命令。等待结束不会停止命令。
    #[serde(default, deserialize_with = "lenient::count")]
    pub wait: Option<u64>,
    /// `wait` 之前的拼写——**毫秒**（`timeout`，更早是 `timeout_ms`）。不再
    /// 提供，但仍会读取：hook 的 `updatedInput`、旧测试夹具、模型的习惯。
    #[serde(default, alias = "timeout_ms", deserialize_with = "lenient::count")]
    pub timeout: Option<u64>,
    /// `wait: 0` 之前的拼写——不再提供，但仍会读取。
    #[serde(default, deserialize_with = "lenient::flag")]
    pub run_in_background: bool,
    /// 简短的人类可读描述，显示在 UI 与完成通知中。
    #[serde(default)]
    pub description: Option<String>,
}

impl BashArgs {
    /// 调用是否**在后台**启动命令——`wait: 0`、旧的
    /// `run_in_background: true`，或以孤立 `&` 结尾的命令（这正是模型的意图：
    /// 否则立刻退出的 shell 会停掉它启动的进程）？
    #[must_use]
    pub fn background(&self) -> bool {
        self.wait == Some(0)
            || self.run_in_background
            || without_trailing_ampersand(&self.command) != self.command
    }

    /// 调用是否明确要求后台——`wait: 0` 或旧的
    /// `run_in_background: true`——而不是只靠末尾的 `&`？
    #[must_use]
    pub fn explicit_background(&self) -> bool {
        self.wait == Some(0) || self.run_in_background
    }

    /// 真正运行时的命令：丢掉孤立的末尾 `&`，因为此时调用是一次后台启动
    /// （[`BashArgs::background`]）。
    #[must_use]
    pub fn command(&self) -> &str {
        without_trailing_ampersand(&self.command)
    }

    /// 前台调用等待多久，单位毫秒（`effective_bash_wait_ms`）。
    #[must_use]
    pub fn wait_ms(&self) -> u64 {
        effective_bash_wait_ms(self.wait, self.timeout)
    }
}

/// 解析后的 `bashsend` 参数（`docs/tools/bash-tools.md`）。session id 也接受
/// 模型常用的短名——意图明确的调用不会因为一个拼写就被拒绝。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SendArgs {
    #[serde(
        alias = "id",
        alias = "shell_id",
        alias = "sessionId",
        alias = "bash_id"
    )]
    pub session_id: String,
    /// 要输入的内容（`pty::keys` 记法）。空字符串不输入任何内容，报告会说明
    /// （`pty::report::EMPTY_INPUT_NOTE`）。
    #[serde(default)]
    pub input: String,
}

/// 解析后的 `bashwait` 参数（`docs/tools/bash-tools.md`）。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct WaitArgs {
    #[serde(
        alias = "id",
        alias = "shell_id",
        alias = "sessionId",
        alias = "bash_id"
    )]
    pub session_id: String,
    /// 最多等待的秒数；`0` 表示只看一眼。
    #[serde(default, deserialize_with = "lenient::count")]
    pub wait: Option<u64>,
    /// 旧的拼写，单位毫秒。
    #[serde(default, alias = "timeout_ms", deserialize_with = "lenient::count")]
    pub timeout: Option<u64>,
}

impl WaitArgs {
    /// 实际等待的毫秒数（`effective_session_wait_ms`）。
    #[must_use]
    pub fn wait_ms(&self) -> u64 {
        effective_session_wait_ms(self.wait, self.timeout)
    }
}

/// 解析后的 `bashkill` 参数（`docs/tools/bash-tools.md`）。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct KillArgs {
    #[serde(
        alias = "id",
        alias = "shell_id",
        alias = "sessionId",
        alias = "bash_id"
    )]
    pub session_id: String,
}

/// **旧式** `bash_session` 工具的解析结果
/// （`docs/tools/interactive-shell.md`）——仍会执行，但不再提供给模型。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SessionArgs {
    /// `bash` 报告过的 session。也接受 `id` 和 `shell_id`：模型用最自然的短名
    /// 调用时，不应因为拼写而拒绝一个意图明确的请求。
    #[serde(alias = "id", alias = "shell_id", alias = "sessionId")]
    pub session_id: String,
    /// 要输入的内容（`pty::keys` 记法）；纯粹等待时缺省。
    #[serde(default)]
    pub input: Option<String>,
    /// 等待命令响应的毫秒数。
    #[serde(default, alias = "timeout_ms", deserialize_with = "lenient::count")]
    pub timeout: Option<u64>,
    /// 结束命令。也接受 `stop`——但 Schema 里写的是 `kill`，因为模型曾把
    /// `stop` 理解成“停止等待”，在向导答到一半时把它结束了
    /// （docs/tools/interactive-shell.md）。
    #[serde(default, alias = "stop", deserialize_with = "lenient::flag")]
    pub kill: bool,
}

impl SessionArgs {
    /// 实际等待的毫秒数：模型自己的 `timeout`，否则
    /// [`crate::wait::SESSION_DEFAULT_TIMEOUT_MS`]，再钳制到 `1..=`[`crate::wait::BASH_MAX_TIMEOUT_MS`]。
    #[must_use]
    pub fn timeout_ms(&self) -> u64 {
        effective_session_timeout_ms(self.timeout)
    }
}

/// 解析后的 `show_image` 参数。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ShowImageArgs {
    #[serde(alias = "file_path", alias = "filePath")]
    pub path: String,
}

/// 解析后的 `read` 参数。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ReadArgs {
    pub path: String,
    #[serde(default, deserialize_with = "lenient::count_usize")]
    pub offset: Option<usize>,
    #[serde(default, deserialize_with = "lenient::count_usize")]
    pub limit: Option<usize>,
    /// 只给骨架：每个定义一行、带行号，不给正文（`outline` 模块）。
    #[serde(default, deserialize_with = "lenient::flag")]
    pub outline: bool,
}

/// 解析后的 `write` 参数。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct WriteArgs {
    pub path: String,
    pub content: String,
}

/// 解析后的 `edit` 参数。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct EditArgs {
    pub path: String,
    #[serde(default)]
    pub old_string: String,
    #[serde(default)]
    pub new_string: String,
    #[serde(default, deserialize_with = "lenient::flag")]
    pub replace_all: bool,
    /// 可选的多处原子替换列表；非空时优先于单条字段生效。
    #[serde(default)]
    pub edits: Vec<crate::edit::EditOp>,
}

impl EditArgs {
    /// 对给定文件内容应用本参数描述的编辑（单条或批量原子替换）。
    ///
    /// # 错误
    /// 匹配失败、无变化或参数为空时返回 [`crate::EditError`]。
    pub fn apply(&self, content: &str) -> Result<crate::EditResult, crate::EditError> {
        if !self.edits.is_empty() {
            crate::apply_edits(content, &self.edits)
        } else {
            crate::apply_edit(
                content,
                &self.old_string,
                &self.new_string,
                self.replace_all,
            )
        }
    }
}

/// `remember` 工具的参数（`docs/state/agent-memory.md`）。
#[derive(Debug, Clone, serde::Deserialize)]
pub struct RememberArgs {
    /// 事实，一行。写入前会经过 `agent_memory::check_entry` 检查；被拒绝属于
    /// 可恢复的工具错误。
    pub fact: String,
    /// `"project"`（默认）或 `"user"`。
    #[serde(default)]
    pub scope: Option<String>,
    /// 加入记忆文件的哪个小节。缺省 → `Notes`。
    #[serde(default)]
    pub section: Option<String>,
}

/// 模型“差一点”写对时使用的宽容读取器。Schema 声明的是 `number` 和
/// `boolean`，但模型给出的 JSON 并不总按 serde 严格类型的方式书写：
/// grok-4.5 把所有数字写成浮点（`"timeout": 5000.0`——仍是 JSON 数字，
/// `number` 本就允许），另一些会给数字加引号（`"2500"`、`"true"`）。拒绝它们
/// 曾让一次真实运行的全部二十次调用都栽在同一个自己无法修正的错误上。任何
/// 无法表示计数或标志的值仍会被拒绝，并附带原因。
pub(crate) mod lenient {
    use serde::Deserialize;
    use serde::de::{Deserializer, Error};
    use serde_json::Value;

    /// 以 `5000`、`5000.0` 或 `"5000"` 写出的计数（毫秒、行号）；`null` 或
    /// 缺省表示没有。小数会四舍五入。
    pub fn count<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<u64>, D::Error> {
        let number = match Option::<Value>::deserialize(deserializer)? {
            None => return Ok(None),
            Some(Value::Number(n)) if n.as_u64().is_some() => return Ok(n.as_u64()),
            Some(Value::Number(n)) => n.as_f64(),
            Some(Value::String(text)) => text.trim().parse::<f64>().ok(),
            Some(_) => None,
        };
        match number {
            // 超出 u64 范围时转换会饱和；反正所有计数都会被钳制得远低于那里。
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            Some(n) if n.is_finite() && n >= 0.0 => Ok(Some(n.round() as u64)),
            _ => Err(D::Error::custom("expected a non-negative number")),
        }
    }

    /// [`count`]，但返回 `usize`。
    pub fn count_usize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<usize>, D::Error> {
        count(deserializer)?
            .map(|n| usize::try_from(n).map_err(|_| D::Error::custom("the number is too large")))
            .transpose()
    }

    /// 以 `true`、`"true"`、`"True"`（或 `false` …）写出的标志；`null` 或
    /// 缺省为 false。
    pub fn flag<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
        match Option::<Value>::deserialize(deserializer)? {
            None => Ok(false),
            Some(Value::Bool(flag)) => Ok(flag),
            Some(Value::String(text)) if text.trim().eq_ignore_ascii_case("true") => Ok(true),
            Some(Value::String(text)) if text.trim().eq_ignore_ascii_case("false") => Ok(false),
            Some(_) => Err(D::Error::custom("expected true or false")),
        }
    }
}

/// 把工具原始的 JSON `arguments` 字符串解析为类型化结构，并把 serde 错误映射
/// 成简短的面向模型消息（模型会据此重试）。
///
/// # 错误
/// 参数不是合法 JSON 或缺少必填字段时返回人类可读的消息。
pub fn parse_args<T: for<'de> Deserialize<'de>>(arguments: &str) -> Result<T, String> {
    let trimmed = arguments.trim();
    // 无参数的工具有时会收到 ""——按 "{}" 处理。
    let text = if trimmed.is_empty() { "{}" } else { trimmed };
    serde_json::from_str(text).map_err(|e| format!("invalid tool arguments: {e}"))
}
