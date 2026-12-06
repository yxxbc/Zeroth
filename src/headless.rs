//! 无头模式的纯核心——`zeroth -p`。
//!
//! `-p`/`--print` 跑一条 prompt，不画屏幕：同一段对话照 TUI 的方式跑，答案
//! 打到 stdout，进度写进 stderr，最后以脚本能分支的退出状态收场。边界层
//! （`tui::headless`）管着进程——流、信号、循环——凡是“不需要进程也能回答”
//! 的问题都来问这里：某个 flag 指的是哪种输出格式、stdin 也带内容时 prompt
//! 是什么、这次运行的答案是什么、每一行输出写什么、以什么状态结束。

use std::time::Duration;

use zeroth_model::types::{HistoryItem, Role};

/// 无头运行怎么报告（`--output-format`）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum OutputFormat {
    /// 只有答案落在 stdout，运行日志走 stderr——shell 管道或 `$(…)` 想要
    /// 的形状。
    #[default]
    Text,
    /// 运行结束时 stdout 上一个 JSON 对象：答案、会话 id、用量、怎么结束的。
    Json,
    /// 运行过程中 stdout 上一行一个 JSON 事件，最后用
    /// [`Json`](Self::Json) 那个对象收尾。
    StreamJson,
}

impl OutputFormat {
    /// 全部格式，顺序与帮助和报错里列的一致。
    pub const ALL: [Self; 3] = [Self::Text, Self::Json, Self::StreamJson];

    /// 指代本格式的 flag 值。
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Json => "json",
            Self::StreamJson => "stream-json",
        }
    }

    /// `--output-format` 的值指的是哪种格式；其它任何值都是 `None`。
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|format| format.label() == value)
    }
}

// ===== prompt：参数、stdin，或两者 =====

/// 与 prompt 参数**并列**给出的 socket 最多沉默多久，超了就不等它继续跑：
/// 父进程握着它却一个字不写——Node 的 `exec`，也就是 n8n 的命令节点——否则
/// 会永远卡住这次运行，当年就是这样挂死的。期间只要有动静——数据或
/// EOF——就读到它的末尾。管道永不被切断：shell 的 `|` 随写入者结束，慢写入
/// 者还没发来的数据一旦切断就丢了。
pub const STDIN_WAIT: Duration = Duration::from_secs(3);

/// 一次运行只剩后台子代理时，等它们多久再停掉、以最后一条回复结束——给
/// 永远跑不完的代理兜个底。
pub const AGENT_WAIT_DEFAULT: Duration = Duration::from_secs(600);

/// 设置 [`agent_wait`] 的环境变量：整数秒，`0` 表示不等。
pub const AGENT_WAIT_ENV: &str = "ZEROTH_HEADLESS_AGENT_WAIT_SECS";

/// 等后台子代理的时长，取自 [`AGENT_WAIT_ENV`] 的值：整数秒，`0` 为不等；
/// 其它任何值都退回 [`AGENT_WAIT_DEFAULT`]。
#[must_use]
pub fn agent_wait(raw: Option<&str>) -> Duration {
    match raw.and_then(|raw| raw.trim().parse::<u64>().ok()) {
        Some(secs) => Duration::from_secs(secs),
        None => AGENT_WAIT_DEFAULT,
    }
}

/// stdin 可以开多久之后，运行才在 stderr 上说它还在等结尾，以及怎么让它
/// 别再等（`< /dev/null`）。
pub const STDIN_NOTE_AFTER: Duration = Duration::from_secs(10);

/// 一次运行最多收多少 stdin——远超任何模型的上下文窗口，这么大的输入是
/// 该报的错，不是该发的 prompt。
pub const STDIN_MAX_BYTES: usize = 8 * 1024 * 1024;

/// 指代 stdin 本身的 prompt 参数：`zeroth -p -`。
pub const STDIN_ARG: &str = "-";

/// 从“读它”的角度看，stdin 是什么。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StdinKind {
    /// 终端——某人的键盘，没人要求就绝不读作 prompt。
    Terminal,
    /// 普通文件（`< task.md`）：有限，不等，整份读完。
    File,
    /// 管道——shell 的 `|`、Python 的 `Popen(stdin=PIPE)`：写入者一结束它
    /// 就结束，不管写得多慢。
    Pipe,
    /// socket、设备——其余一切，可能结束也可能不结束：Node 的 `spawn`/
    /// `exec` 给它们启动的命令一只 socket（n8n 的 Execute Command 节点），
    /// 父进程可以一直握着它，一个字也不说。
    Stream,
}

/// 运行要不要读 stdin，以及怎么读（[`stdin_read`]）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StdinRead {
    /// 别碰它。
    Skip,
    /// 读到末尾，不管多久。
    ToEnd,
    /// 读到末尾；若在给定等待内还没结束，在 stderr 上说一次——握着它不放的
    /// 父进程会看得见地拖住运行。
    ToEndNoting(Duration),
    /// 若在等待内有动静——数据或 EOF——就读到末尾；否则不碰它。
    IfActiveWithin(Duration),
}

/// 给定 prompt 参数与 stdin 的种类，运行怎么读 stdin：终端只在 `-` 明确
/// 要它时才读；文件永远整份读；管道读到末尾，写入者多慢都等；其它流作为
/// prompt 时读全，而旁边还有参数时只在 [`STDIN_WAIT`] 内有动静才读。
#[must_use]
pub fn stdin_read(arg: Option<&str>, kind: StdinKind) -> StdinRead {
    let asked_for = arg == Some(STDIN_ARG);
    let names_stdin = arg.is_none() || asked_for;
    match kind {
        // A file always has an end.
        StdinKind::File => StdinRead::ToEnd,
        // A pipe ends when its writer closes; take it all.
        StdinKind::Pipe => StdinRead::ToEndNoting(STDIN_NOTE_AFTER),
        // A stream whose name is stdin is the prompt itself.
        StdinKind::Stream if names_stdin => StdinRead::ToEndNoting(STDIN_NOTE_AFTER),
        // Otherwise a stream is a supplement: read only what arrives promptly.
        StdinKind::Stream => StdinRead::IfActiveWithin(STDIN_WAIT),
        // `-` explicitly asks for the terminal, cat-style, until Ctrl+D.
        StdinKind::Terminal if asked_for => StdinRead::ToEnd,
        // A plain interactive terminal is never read.
        StdinKind::Terminal => StdinRead::Skip,
    }
}

/// stdin 读进来的东西，已解码成文本（[`decode_stdin`]）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StdinText {
    /// The decoded text; invalid byte sequences became `U+FFFD`.
    pub text: String,
    /// Whether any byte was replaced, so the run can say so.
    pub replaced: bool,
}

/// 解码 stdin 带来的内容：UTF-8，丢掉开头的 BOM，任何非 UTF-8 字节换成
/// `U+FFFD`——一份日志里混进一个坏字节仍然值得读，而运行会说明它被改过。
///
/// 按值接收：输入可能有几 MB，合法 UTF-8 的解码可以复用原缓冲，不必再拷
/// 一份。
#[must_use]
pub fn decode_stdin(bytes: Vec<u8>) -> StdinText {
    const BOM: &str = "\u{feff}";
    let (mut text, replaced) = match String::from_utf8(bytes) {
        Ok(text) => (text, false),
        Err(err) => (String::from_utf8_lossy(err.as_bytes()).into_owned(), true),
    };
    if text.starts_with(BOM) {
        text.drain(..BOM.len());
    }
    StdinText { text, replaced }
}

/// 这次运行要回答的 prompt，由参数和 stdin 的内容合成：只有参数；没有参数
/// （或参数是 `-`）时只有 stdin；两者都有时照 的拼法
/// `{prompt}\n\n<stdin>\n{input}\n</stdin>`——模型因此知道管道里还来了什么。
/// 空白输入什么也不加；什么都没剩时是 `None`。
#[must_use]
pub fn combine_prompt(arg: Option<&str>, stdin: Option<&str>) -> Option<String> {
    let piped = stdin.filter(|text| !text.trim().is_empty());
    let arg = arg.filter(|arg| *arg != STDIN_ARG);
    let Some(arg) = arg else {
        // stdin 就是整个 prompt：末尾的换行是管道给的，不是消息的一部分。
        return piped.map(|text| text.trim_end_matches(['\n', '\r']).to_string());
    };
    match piped {
        None => Some(arg.to_string()),
        Some(input) => {
            let closing = if input.ends_with('\n') { "" } else { "\n" };
            Some(format!("{arg}\n\n<stdin>\n{input}{closing}</stdin>"))
        }
    }
}

// ===== 运行的答案与结束方式 =====

/// 一个没有正文的钩子单元格：模型没从它读到东西。
fn quiet_hook(item: &HistoryItem) -> bool {
    matches!(item, HistoryItem::HookNote(note) if note.text.is_empty())
}

/// `item` 能否跟在一轮答案后面而不算答案的一部分——回合自己的摘要、一次
/// 压缩、回合末尾定案的通知、钩子的单元格、一段思考——那样答案仍是它前面
/// 的东西。
fn follows_reply(item: &HistoryItem) -> bool {
    match item {
        HistoryItem::Summary(_)
        | HistoryItem::Compaction(_)
        | HistoryItem::Background(_)
        | HistoryItem::AgentNotice(_)
        | HistoryItem::Reasoning(_) => true,
        // 没有正文的钩子单元格不算；模型读到了正文的那条是独立的一轮
        // （Stop 钩子换来的续聊）。
        HistoryItem::HookNote(_) => quiet_hook(item),
        HistoryItem::Message(_)
        | HistoryItem::Tool(_)
        | HistoryItem::TaskCall(_)
        | HistoryItem::AgentGroup(_) => false,
    }
}

/// `item` 能否坐在同一段答案的**中间**：模型回复到一半的思考、没有正文的
/// 钩子单元格。
fn inside_reply(item: &HistoryItem) -> bool {
    matches!(item, HistoryItem::Reasoning(_)) || quiet_hook(item)
}

/// 最后一轮既没完成也没失败时，运行报的失败原因。
const UNFINISHED_TURN: &str = "the run ended before its turn did";

/// 这次运行的答案：它最后一条回复——最后一处“不是回复”之后的所有助手
/// 消息，空行相连；能跟在答案后面的东西（回合摘要、末尾定案的通知）直接
/// 看过去。`run` 是本次运行新增的历史，所以续聊带进来的旧回复不会被误认
/// 成它。最后一轮没给答案时是 `None`——它失败了，或者从没回答。
#[must_use]
pub fn final_answer(run: &[HistoryItem]) -> Option<String> {
    let mut end = run.len();
    while end > 0 && follows_reply(&run[end - 1]) {
        end -= 1;
    }
    let mut parts = Vec::new();
    for item in run[..end].iter().rev() {
        match item {
            HistoryItem::Message(message) if message.role == Role::Assistant => {
                let text = message.text.trim();
                if !text.is_empty() {
                    parts.push(text);
                }
            }
            item if inside_reply(item) => {}
            _ => break,
        }
    }
    if parts.is_empty() {
        return None;
    }
    parts.reverse();
    Some(parts.join("\n\n"))
}

/// 无头运行是怎么结束的——退出状态与结果对象的 `subtype` 都按它来。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunOutcome {
    /// 信号打断了运行（信号编号）。
    Interrupted(i32),
    /// 模型还没做完，`--max-turns` 就用完了。
    MaxTurns(String),
    /// 最后一轮失败了：provider，或拦下 prompt 的钩子。
    Failed(String),
    /// 最后一轮完成了。
    Success,
}

impl RunOutcome {
    /// 运行历史说它怎么结束的：最后一轮的摘要表示完成，它的错误通知表示
    /// 失败；若耗尽的是 `--max-turns` 预算，则记作 `MaxTurns`。轮次两种
    /// 都没落定的运行，算失败。
    #[must_use]
    pub fn of(run: &[HistoryItem], budget_spent: bool) -> Self {
        let mut verdict: Option<Result<(), String>> = None;
        for item in run.iter().rev() {
            match item {
                HistoryItem::Summary(_) => {
                    verdict = Some(Ok(()));
                    break;
                }
                HistoryItem::Message(message) if message.role == Role::Error => {
                    verdict = Some(Err(message.text.clone()));
                    break;
                }
                _ => {}
            }
        }
        match verdict {
            None => Self::Failed(UNFINISHED_TURN.to_string()),
            Some(Ok(())) => Self::Success,
            Some(Err(message)) if budget_spent => Self::MaxTurns(message),
            Some(Err(message)) => Self::Failed(message),
        }
    }

    /// The process status: `0` completed, `1` failed, `128 + signal` when
    /// interrupted.
    #[must_use]
    pub const fn exit_code(&self) -> i32 {
        if let Self::Interrupted(signal) = self {
            return 128 + *signal;
        }
        match self {
            Self::Success => 0,
            Self::Failed(_) | Self::MaxTurns(_) | Self::Interrupted(_) => 1,
        }
    }

    /// The result object's `subtype`.
    #[must_use]
    pub const fn subtype(&self) -> &'static str {
        match self {
            Self::Interrupted(_) => "error_interrupted",
            Self::MaxTurns(_) => "error_max_turns",
            Self::Failed(_) => "error_during_execution",
            Self::Success => "success",
        }
    }

    /// A failure's message, when there is one.
    #[must_use]
    pub fn error(&self) -> Option<&str> {
        match self {
            Self::Success => None,
            Self::Failed(text) | Self::MaxTurns(text) => Some(text),
            Self::Interrupted(1) => Some("interrupted by SIGHUP"),
            Self::Interrupted(2) => Some("interrupted by SIGINT"),
            Self::Interrupted(15) => Some("interrupted by SIGTERM"),
            Self::Interrupted(_) => Some("interrupted by a signal"),
        }
    }
}

// ===== 运行写出的东西 =====

/// 运行写的一行，以及写到哪条流。报什么由报告器决定；边界层只负责写
/// （stdout 只装答案或 JSON，其余都走 stderr）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Emit {
    Stdout(String),
    Stderr(String),
}

/// 应用自己——不是运行的日志——写进 stderr 的每一行的前缀：一条警告、一次
/// 重试、运行留下的东西。
pub const STDERR_PREFIX: &str = "zeroth: ";

/// 一条写给 stderr 的警告——启动提示、挂起的钩子——任何格式下都写。
#[must_use]
pub fn warning(text: &str) -> Emit {
    Emit::Stderr(format!("{STDERR_PREFIX}{text}"))
}

/// 压根没跑起来的运行写什么——没有模型、没有可续的会话、stdin 读不了：
/// 原因写进 stderr（任何格式），JSON 格式再补上脚本要读的结果对象，让
/// `jq .result` 拿到错误而不是一片空白。
#[must_use]
pub fn not_started(format: OutputFormat, error: &str, duration: Duration) -> Vec<Emit> {
    let mut out = vec![warning(error)];
    if format == OutputFormat::Text {
        return out;
    }
    out.push(Emit::Stdout(event_json(&JsonEvent::Result(ResultWire {
        subtype: RunOutcome::Failed(String::new()).subtype(),
        is_error: true,
        result: "",
        error: Some(error),
        session_id: None,
        model: None,
        num_turns: 0,
        duration_ms: milliseconds(duration),
        usage: RunUsage::default(),
        permission_denials: &[],
    }))));
    out
}

/// 一条提示在无头运行里变成什么：错误永远写 stderr；别的属于步骤日志，只有
/// `--verbose` 才写。
#[must_use]
pub fn toast_line(text: &str, error: bool, verbose: bool) -> Option<Emit> {
    if error || verbose {
        Some(warning(text))
    } else {
        None
    }
}

/// 无头运行因无人可批而拒掉的一次调用——结果对象 `permission_denials` 里
/// 的一条，字段照 builtin：模型怎么叫的这个工具、调用 id、它的输入。
/// `agent` 补上发问的子代理类型；主代理自己的调用没有。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Denial {
    /// 收尾警告里怎么称呼它：`write`、`edit`、`bash` 或 `session`。
    #[serde(skip)]
    pub kind: &'static str,
    /// 文件、命令、会话。
    #[serde(skip)]
    pub target: String,
    /// 模型叫的那个工具。
    pub tool_name: String,
    /// 这条调用的 id。
    pub tool_use_id: String,
    /// 调用的参数，压成一个 JSON 对象——模型给的不是对象时就是 `{}`。
    #[serde(serialize_with = "raw_json")]
    pub tool_input: String,
    /// 发问的子代理类型；主代理自己的调用没有。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
}

impl From<&crate::permission::UnattendedRefusal> for Denial {
    fn from(refusal: &crate::permission::UnattendedRefusal) -> Self {
        use crate::permission::PermissionKind;
        let request = &refusal.request;
        let kind = match request.kind {
            PermissionKind::Write => "write",
            PermissionKind::Edit => "edit",
            PermissionKind::Bash => "bash",
            PermissionKind::Session => "session",
        };
        Self {
            tool_name: refusal.tool_name.clone(),
            tool_use_id: refusal.tool_use_id.clone(),
            tool_input: compact_json(&refusal.tool_input)
                .filter(|input| input.starts_with('{'))
                .unwrap_or_else(|| "{}".to_string()),
            agent: request.agent.clone(),
            kind,
            target: request.target.clone(),
        }
    }
}

/// 把本就是 JSON 的 `text`（经 [`compact_json`] 压实）序列化成它表示的**值**，
/// 而不是它的字符串。
fn raw_json<S: serde::Serializer>(text: &str, serializer: S) -> Result<S::Ok, S::Error> {
    use serde::Serialize;
    serde_json::value::RawValue::from_string(text.to_string())
        .map_err(serde::ser::Error::custom)?
        .serialize(serializer)
}

/// provider 在这次运行上的用量——含子代理。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct RunUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_input_tokens: u64,
    pub cache_write_input_tokens: u64,
}

impl From<crate::context_usage::UsageLedger> for RunUsage {
    fn from(ledger: crate::context_usage::UsageLedger) -> Self {
        Self {
            input_tokens: ledger.input,
            output_tokens: ledger.output,
            cached_input_tokens: ledger.cached,
            cache_write_input_tokens: ledger.cache_write,
        }
    }
}

/// prompt 提交之后，运行告诉报告器的东西。
#[derive(Debug, Clone, Copy)]
pub struct RunStart<'a> {
    /// 应用版本，日志抬头用。
    pub version: &'a str,
    /// 会话 id——`--resume` 收的那个。
    pub session_id: Option<&'a str>,
    pub model: &'a str,
    /// 工作目录，绝对路径——JSON 用。
    pub cwd: &'a str,
    /// ……以及日志里称呼它的样子，`~` 相对路径。
    pub cwd_display: &'a str,
    /// 权限整个关掉时是 `None`。
    pub permission_mode: Option<crate::permission::PermissionMode>,
    /// 这次运行是否在续一段录下来的对话。
    pub resumed: bool,
}

/// 运行结束之后报告器需要的东西。
#[derive(Debug, Clone, Copy)]
pub struct RunEnd<'a> {
    pub outcome: &'a RunOutcome,
    /// 本次历史里的 [`final_answer`]。
    pub answer: Option<&'a str>,
    pub session_id: Option<&'a str>,
    pub model: &'a str,
    /// `--max-turns` 预算数到的模型回复条数。
    pub num_turns: usize,
    pub duration: Duration,
    pub usage: RunUsage,
    pub denials: &'a [Denial],
    /// 结束时仍在跑、随后被停掉的后台命令。
    pub stopped_shells: &'a [String],
    /// 运行等过 [`agent_wait`] 之后仍在跑的后台子代理——被停掉，按描述列
    /// 出。
    pub stopped_agents: &'a [String],
}

/// 把一次无头运行做的事翻译成它要写的行，按一种输出格式。纯函数：边界层
/// 把看到的事件和会话定案的历史喂进来，再把它交回来的行写出去。
#[derive(Debug, Default)]
pub struct Reporter {
    /// 下一个条目的编号——`item_N`，按进程计数。
    item_seq: u64,
    /// 文本日志的答案候选：最后一处“不是回复”之后的回复。
    candidate: Vec<String>,
    /// `candidate` 之后是否定案了只配跟在答案后面的东西。
    candidate_sealed: bool,
    /// 与候选一起等待顺序的日志行。
    deferred: Vec<String>,
    /// 已宣告开始、结果尚未定案的主代理工具调用。
    active_tool: Option<ActiveTool>,
    /// `--verbose`：任何格式下都往 stderr 写步骤日志。
    chatty: bool,
    kind: OutputFormat,
}

/// 一次已开始的工具调用，留到它的记录定案。
#[derive(Debug)]
struct ActiveTool {
    id: String,
    name: String,
    args: String,
    arguments: Option<String>,
}

/// 日志行里调用摘要最多多少列，超出加 `…`。
const ARGS_MAX_COLS: usize = 100;

/// 日志行里输出的第一行最多多少列，超出加 `…`。
const LINE_MAX_COLS: usize = 120;

/// 收尾警告里一个拒绝目标最多多少列。
const TARGET_MAX_COLS: usize = 60;

/// 收尾警告在 `…` 之前点名几条拒绝。
const DENIALS_NAMED: usize = 3;

/// 运行在某个调用底下停住时，流里给它的输出文本。
const INTERRUPT_TEXT: &str = "Interrupted";

impl Reporter {
    /// 按 `format` 写行的报告器；`verbose` 把每一步记到 stderr（`--verbose`）
    /// ——不开时 stderr 只说出了问题或需要留意的事。
    #[must_use]
    pub fn new(format: OutputFormat, verbose: bool) -> Self {
        Self {
            kind: format,
            chatty: verbose,
            ..Self::default()
        }
    }

    /// 运行开始了：日志抬头，流里的 `session.started`。
    pub fn start(&mut self, start: &RunStart<'_>) -> Vec<Emit> {
        let mut out = Vec::new();
        if self.chatty {
            out.push(Emit::Stderr(start_header(start)));
        }
        if self.kind == OutputFormat::StreamJson {
            out.push(Emit::Stdout(event_json(&JsonEvent::SessionStarted {
                session_id: start.session_id,
                model: start.model,
                cwd: start.cwd,
                permission_mode: start
                    .permission_mode
                    .map(crate::permission::PermissionMode::label),
                resumed: start.resumed,
            })));
        }
        out
    }

    /// 主代理的一次工具调用开始了（它的 `ToolStart`）：日志点名，流里开
    /// 条目。
    pub fn tool_started(&mut self, name: &str, args: &str, arguments: Option<&str>) -> Vec<Emit> {
        let open = ActiveTool {
            id: self.new_id(),
            name: name.to_string(),
            args: args.to_string(),
            arguments: arguments.map(str::to_string),
        };
        let mut out = Vec::new();
        if self.chatty {
            // 调用紧随其后：之前压着的回复是旁白。
            out.extend(self.drain_held());
            out.push(Emit::Stderr(call_header(name, args)));
        }
        if self.kind == OutputFormat::StreamJson {
            out.push(Emit::Stdout(event_json(&JsonEvent::ItemStarted {
                item: ItemWire {
                    id: &open.id,
                    body: make_call_body(
                        &open.name,
                        &open.args,
                        open.arguments.as_deref(),
                        "in_progress",
                        None,
                        None,
                    ),
                },
            })));
        }
        self.active_tool = Some(open);
        out
    }

    /// 自上次调用以来会话定案的历史——不会再被收回的部分。
    pub fn settled(&mut self, items: &[HistoryItem]) -> Vec<Emit> {
        let mut out = Vec::new();
        for item in items {
            // 这条记录定案的主代理调用，若它的开始宣告过——那时日志点过名，
            // 流里开过条目。
            let announced = if matches!(item, HistoryItem::Tool(_)) {
                self.active_tool.take()
            } else {
                None
            };
            if self.chatty {
                self.report_item(item, announced.is_some(), &mut out);
            }
            if self.kind == OutputFormat::StreamJson {
                self.stream_report(item, announced.map(|open| open.id), &mut out);
            }
        }
        out
    }

    /// 一次请求失败、正在重发——步骤日志的消息：重试成功不需要任何人做
    /// 什么，重试失败会带着错误结束运行。
    pub fn retrying(&mut self, attempt: u32, max: u32) -> Vec<Emit> {
        if !self.chatty {
            return Vec::new();
        }
        vec![warning(&format!(
            "the request failed — retrying ({attempt}/{max})"
        ))]
    }

    /// 连不上 provider：每次中断只说一次，在第一次失败的尝试上。
    pub fn offline(&mut self, host: &str, attempts: u32) -> Vec<Emit> {
        if attempts != 1 {
            return Vec::new();
        }
        vec![warning(&format!(
            "no connection to {host} — waiting for it"
        ))]
    }

    /// 运行结束：答案或结果，以及它留下的东西。
    pub fn finish(&mut self, end: &RunEnd<'_>) -> Vec<Emit> {
        let mut out = Vec::new();
        let open = self.active_tool.take();
        let success = *end.outcome == RunOutcome::Success;
        if self.chatty {
            if open.is_some() {
                out.push(Emit::Stderr(format!(
                    "  ⎿ {}",
                    INTERRUPT_TEXT.to_lowercase()
                )));
            }
            // 没成功的运行不打印答案，所以日志压着的东西终究是旁白。
            if success {
                out.extend(self.deferred.drain(..).map(Emit::Stderr));
                self.candidate.clear();
            } else {
                out.extend(self.drain_held());
            }
        }
        out.extend(residue(end));
        if self.chatty {
            out.push(Emit::Stderr(end_footer(end)));
        } else if let Some(error) = end.outcome.error() {
            // 安静模式下，出了错的运行仍然要说哪里错了。
            out.push(warning(error));
        }
        match self.kind {
            OutputFormat::Text => {
                if success && let Some(answer) = end.answer {
                    out.push(Emit::Stdout(answer.to_string()));
                }
            }
            OutputFormat::Json => out.push(Emit::Stdout(result_json(end))),
            OutputFormat::StreamJson => {
                if let Some(open) = open {
                    out.push(Emit::Stdout(event_json(&JsonEvent::ItemCompleted {
                        item: ItemWire {
                            id: &open.id,
                            body: make_call_body(
                                &open.name,
                                &open.args,
                                open.arguments.as_deref(),
                                "failed",
                                Some(INTERRUPT_TEXT),
                                None,
                            ),
                        },
                    })));
                }
                out.push(Emit::Stdout(result_json(end)));
            }
        }
        out
    }

    fn new_id(&mut self) -> String {
        let id = format!("item_{}", self.item_seq);
        self.item_seq += 1;
        id
    }

    /// 把压着的回复当旁白放出来，再放它们之后定案的行——保持日志顺序——
    /// 然后另起一个候选。
    fn drain_held(&mut self) -> Vec<Emit> {
        self.candidate_sealed = false;
        let mut emits: Vec<Emit> = Vec::new();
        for line in self.candidate.drain(..) {
            emits.push(Emit::Stderr(line));
        }
        for line in self.deferred.drain(..) {
            emits.push(Emit::Stderr(line));
        }
        emits
    }

    /// 把一条定案的历史记进步骤日志；`announced` 表示它定案的那个调用开始
    /// 时已经点过名。
    fn report_item(&mut self, item: &HistoryItem, announced: bool, out: &mut Vec<Emit>) {
        match item {
            HistoryItem::Message(message) if message.role == Role::Assistant => {
                let text = message.text.trim();
                if text.is_empty() {
                    return;
                }
                if self.candidate_sealed {
                    out.extend(self.drain_held());
                }
                self.candidate.push(text.to_string());
            }
            item if inside_reply(item) => {}
            item if follows_reply(item) => {
                let line = last_line_of(item);
                if self.candidate.is_empty() {
                    out.extend(line.map(Emit::Stderr));
                } else {
                    self.candidate_sealed = true;
                    self.deferred.extend(line);
                }
            }
            item => {
                out.extend(self.drain_held());
                out.extend(
                    Self::lines_for(item, announced)
                        .into_iter()
                        .map(Emit::Stderr),
                );
            }
        }
    }

    /// 既不是回复、也不是“可跟在答案后”的条目，它的日志行。
    fn lines_for(item: &HistoryItem, announced: bool) -> Vec<String> {
        match item {
            HistoryItem::Tool(call) => {
                let mut lines = Vec::new();
                if !announced {
                    lines.push(call_header(&call.name, &call.args));
                }
                lines.push(result_preview(call));
                lines
            }
            HistoryItem::TaskCall(record) => {
                let first = initial_line(&record.output).unwrap_or_default();
                let status = if record.ok {
                    first
                } else {
                    format!("failed: {first}")
                };
                vec![
                    call_header(&record.name, &record.args),
                    format!("  ⎿ {status}"),
                ]
            }
            HistoryItem::AgentGroup(group) => group
                .agents
                .iter()
                .flat_map(|agent| {
                    [
                        format!(
                            "● Agent({})",
                            truncate_cols(&agent.description, ARGS_MAX_COLS)
                        ),
                        format!("  ⎿ {}", agent_line(agent)),
                    ]
                })
                .collect(),
            HistoryItem::HookNote(note) => vec![format!("● {}", note.label)],
            HistoryItem::Message(message) => match message.role {
                Role::Error => vec![format!("Error: {}", message.text.trim())],
                Role::System => vec![message.text.trim().to_string()],
                Role::User | Role::Shell | Role::Assistant => Vec::new(),
            },
            HistoryItem::Summary(_)
            | HistoryItem::Background(_)
            | HistoryItem::AgentNotice(_)
            | HistoryItem::Reasoning(_)
            | HistoryItem::Compaction(_) => last_line_of(item).into_iter().collect(),
        }
    }

    /// 把一条定案的历史写进事件流；`announced` 是调用开始时开过的条目 id。
    fn stream_report(
        &mut self,
        item: &HistoryItem,
        announced: Option<String>,
        out: &mut Vec<Emit>,
    ) {
        let completed = |body: ItemKind<'_>, id: &str| {
            event_json(&JsonEvent::ItemCompleted {
                item: ItemWire { id, body },
            })
        };
        match item {
            HistoryItem::Summary(summary) => {
                out.push(Emit::Stdout(event_json(&JsonEvent::TurnCompleted {
                    duration_ms: summary.secs.saturating_mul(1000),
                    usage: TurnTallies {
                        total_tokens: summary.tokens as u64,
                        cached_input_tokens: summary.cached as u64,
                        cache_write_input_tokens: summary.cache_write as u64,
                    },
                })))
            }
            HistoryItem::Message(message) if message.role == Role::Error => {
                out.push(Emit::Stdout(event_json(&JsonEvent::TurnFailed {
                    error: ErrorWire {
                        message: &message.text,
                    },
                })));
            }
            HistoryItem::Message(message) if message.role == Role::Shell => {}
            HistoryItem::Tool(call) => {
                let id = match announced {
                    Some(id) => id,
                    None => self.new_id(),
                };
                let body = make_call_body(
                    &call.name,
                    &call.args,
                    call.arguments.as_deref(),
                    status_word(call),
                    Some(call.context_text()),
                    call.approval_note.as_deref(),
                );
                out.push(Emit::Stdout(completed(body, &id)));
            }
            item => {
                if let Some(body) = body_of(item) {
                    let id = self.new_id();
                    out.push(Emit::Stdout(completed(body, &id)));
                }
            }
        }
    }
}

/// 流里工具调用的条目体——开始与定案两处都走它。
fn make_call_body<'a>(
    name: &'a str,
    summary: &'a str,
    arguments: Option<&'a str>,
    status: &'static str,
    output: Option<&'a str>,
    note: Option<&'a str>,
) -> ItemKind<'a> {
    ItemKind::ToolCall {
        name: transport_name(name),
        summary,
        arguments: arguments.and_then(raw_args_json),
        status,
        output,
        note,
    }
}

/// 工具调用在流里的名字——模型叫它的那个，从会话记录的屏幕标签还原。
fn transport_name(label: &str) -> std::borrow::Cow<'static, str> {
    std::borrow::Cow::Owned(crate::context::wire_tool_name(label))
}

/// 除工具调用、轮次结束和 `!` 命令（返回 `None`）之外一切条目的流条目——
/// 那几种由 [`Reporter::stream_report`] 自己的分支处理。
fn body_of(item: &HistoryItem) -> Option<ItemKind<'_>> {
    let body = match item {
        HistoryItem::Message(message) => match message.role {
            Role::Assistant => ItemKind::AgentMessage {
                text: &message.text,
            },
            Role::User => ItemKind::UserMessage {
                text: &message.text,
            },
            Role::System => ItemKind::Notice {
                text: &message.text,
            },
            Role::Shell | Role::Error => return None,
        },
        HistoryItem::Reasoning(reasoning) => ItemKind::Reasoning {
            text: &reasoning.text,
        },
        HistoryItem::AgentGroup(group) => ItemKind::Subagents {
            background: group.background,
            agents: group
                .agents
                .iter()
                .map(|agent| SubagentWire {
                    id: &agent.id,
                    agent_type: &agent.agent_type,
                    description: &agent.description,
                    status: agent_word(agent.status),
                    result: &agent.result,
                    tool_uses: agent.tool_uses,
                    duration_ms: agent.secs.saturating_mul(1000),
                })
                .collect(),
        },
        HistoryItem::Background(notice) => ItemKind::BackgroundNotice {
            shell_id: &notice.id,
            description: &notice.description,
            exit_code: notice.code,
            killed: notice.killed,
            waiting: notice.waiting,
        },
        HistoryItem::AgentNotice(notice) => ItemKind::AgentNotice {
            agent_id: &notice.id,
            description: &notice.description,
            status: agent_word(notice.status),
            result: &notice.result,
        },
        HistoryItem::Compaction(compaction) => ItemKind::Compaction {
            auto: compaction.auto,
            before: compaction.before,
            after: compaction.after,
            summary: &compaction.summary,
        },
        HistoryItem::HookNote(note) => ItemKind::Hook {
            label: &note.label,
            text: &note.text,
        },
        HistoryItem::Tool(_) | HistoryItem::TaskCall(_) | HistoryItem::Summary(_) => return None,
    };
    Some(body)
}

/// The stream status for a tool call: never-run calls (refused at the gate or
/// stopped by a hook/classifier) are `declined`; their context output is what
/// the model read, not a result.
fn status_word(call: &zeroth_model::tools::ToolCall) -> &'static str {
    use zeroth_model::tools::ToolStatus;
    match call.status {
        ToolStatus::Ok | ToolStatus::Running | ToolStatus::Waiting => "completed",
        ToolStatus::Backgrounded => "background",
        ToolStatus::Failed if call.context_output.is_none() => "failed",
        ToolStatus::Failed => "declined",
    }
}

fn agent_word(status: crate::agents::AgentStatus) -> &'static str {
    use crate::agents::AgentStatus;
    match status {
        AgentStatus::Interrupted => "interrupted",
        AgentStatus::Failed => "failed",
        AgentStatus::Done => "completed",
        AgentStatus::Running => "running",
        AgentStatus::Pending => "pending",
    }
}

fn agent_line(agent: &zeroth_model::types::AgentGroupEntry) -> String {
    use crate::agents::AgentStatus;
    match agent.status {
        AgentStatus::Done => {
            let uses = agent.tool_uses;
            let plural = if uses == 1 { "" } else { "s" };
            format!(
                "done · {uses} tool use{plural} · {}",
                zeroth_model::types::format_elapsed(agent.secs)
            )
        }
        AgentStatus::Failed => match initial_line(&agent.result) {
            Some(line) => format!("failed: {line}"),
            None => "failed".to_string(),
        },
        AgentStatus::Interrupted => "interrupted".to_string(),
        AgentStatus::Pending | AgentStatus::Running => "running in the background".to_string(),
    }
}

/// 能跟在答案后面的东西的日志行——日志不写的那些（回合摘要、思考、没有
/// 正文的钩子单元格）是 `None`。
fn last_line_of(item: &HistoryItem) -> Option<String> {
    match item {
        HistoryItem::Compaction(compaction) => {
            let fmt =
                |n: u64| crate::ui::format_token_count(usize::try_from(n).unwrap_or(usize::MAX));
            Some(format!(
                "● Context compacted · {} → {} tokens",
                fmt(compaction.before),
                fmt(compaction.after)
            ))
        }
        HistoryItem::Background(notice) => {
            let outcome = if notice.waiting {
                "is waiting for input".to_string()
            } else if notice.killed {
                "was stopped".to_string()
            } else {
                match notice.code {
                    Some(0) => "completed".to_string(),
                    Some(code) => format!("failed with exit {code}"),
                    None => "ended by a signal".to_string(),
                }
            };
            let text = truncate_cols(&notice.description, ARGS_MAX_COLS);
            Some(format!("● Background command \"{text}\" {outcome}"))
        }
        HistoryItem::AgentNotice(notice) => {
            use crate::agents::AgentStatus;
            let outcome = if notice.resumed {
                "was resumed by the user".to_string()
            } else {
                let ended = match notice.status {
                    AgentStatus::Done => "finished",
                    AgentStatus::Failed => "failed",
                    AgentStatus::Interrupted => "was stopped",
                    AgentStatus::Pending | AgentStatus::Running => "is running",
                };
                format!(
                    "{ended} · {}",
                    zeroth_model::types::format_elapsed(notice.secs)
                )
            };
            let text = truncate_cols(&notice.description, ARGS_MAX_COLS);
            Some(format!("● Agent \"{text}\" {outcome}"))
        }
        _ => None,
    }
}

/// The first log line: what is running, where, and on which model.
fn start_header(start: &RunStart<'_>) -> String {
    let mut line = format!(
        "zeroth {} · {} · {}",
        start.version, start.model, start.cwd_display
    );
    if let Some(mode) = start.permission_mode {
        line.push_str(" · ");
        line.push_str(mode.label());
    }
    if let Some(id) = start.session_id {
        line.push_str(" · session ");
        line.push_str(id);
    }
    line
}

/// `● Bash(cargo test)` — the TUI cell's header collapsed to one log-width
/// line.
fn call_header(name: &str, args: &str) -> String {
    let mut rest = args.lines();
    let head = rest.next().unwrap_or_default();
    let mut summary = truncate_cols(head, ARGS_MAX_COLS);
    if rest.next().is_some() {
        summary.push('…');
    }
    format!("● {}({summary})", crate::llm::tools::display_name(name))
}

/// `  ⎿ exit 0 · 238 lines`——一次调用的结局，压成一行。
fn result_preview(call: &zeroth_model::tools::ToolCall) -> String {
    use zeroth_model::tools::ToolStatus;
    let shown = match call.status {
        ToolStatus::Backgrounded => "running in the background".to_string(),
        ToolStatus::Failed if call.context_output.is_some() => {
            initial_line(&call.output).unwrap_or_else(|| "not run".to_string())
        }
        // A read's output is the numbered body itself: say how much was read.
        ToolStatus::Ok
            if call.name.eq_ignore_ascii_case("read") && !call.output.starts_with("Read ") =>
        {
            let count = call.output.lines().count();
            if count == 1 {
                "read 1 line".to_string()
            } else {
                format!("read {count} lines")
            }
        }
        _ => match exit_code_in(&call.output) {
            None => {
                let first = initial_line(&call.output).unwrap_or_else(|| "(no output)".to_string());
                if call.status == ToolStatus::Failed {
                    format!("failed: {first}")
                } else {
                    first
                }
            }
            Some((code, 0)) => format!("exit {code} · no output"),
            Some((code, 1)) => format!("exit {code} · 1 line"),
            Some((code, n)) => format!("exit {code} · {n} lines"),
        },
    };
    format!("  ⎿ {shown}")
}

fn exit_code_in(output: &str) -> Option<(i64, usize)> {
    let (first, rest) = output.split_once('\n').unwrap_or((output, ""));
    let code = first.strip_prefix("Exit code: ")?.trim().parse().ok()?;
    Some((code, rest.lines().count()))
}

/// `text` 里第一条有内容的行，去掉两端空白并按日志宽度截断。
fn initial_line(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
    Some(truncate_cols(line, LINE_MAX_COLS))
}

/// `s` 在终端里的显示宽度——这里所有宽度计算都走它，绝不用
/// `chars().count()`，CJK 与 emoji 才量得准。
fn display_cols(s: &str) -> usize {
    use unicode_width::UnicodeWidthStr;
    s.width()
}

/// 把 `text` 截到 `max` 个显示列，截断处用一列宽的 `…` 收尾。
fn truncate_cols(text: &str, max: usize) -> String {
    use unicode_width::UnicodeWidthChar;
    if display_cols(text) <= max {
        return text.to_string();
    }
    let mut out = String::new();
    let mut used = 0;
    for c in text.chars() {
        let step = c.width().unwrap_or(0);
        if used + step >= max {
            break;
        }
        used += step;
        out.push(c);
    }
    out.push('…');
    out
}

/// 一次运行的结束在任何格式下都欠 stderr 的警告：没人能批的调用，被停掉的
/// 后台命令与代理。
fn residue(end: &RunEnd<'_>) -> Vec<Emit> {
    let mut emits = Vec::new();
    if let Some(notice) = denial_notice(end.denials) {
        emits.push(notice);
    }
    if let Some(notice) = halt_notice(end.stopped_shells, "background command", None) {
        emits.push(notice);
    }
    if let Some(notice) = halt_notice(end.stopped_agents, "background agent", Some(AGENT_WAIT_ENV))
    {
        emits.push(notice);
    }
    emits
}

/// The closing warning for calls nobody could approve: name the first
/// [`DENIALS_NAMED`] and append `…` when more were refused.
fn denial_notice(denials: &[Denial]) -> Option<Emit> {
    if denials.is_empty() {
        return None;
    }
    let mut named = Vec::new();
    for denial in denials.iter().take(DENIALS_NAMED) {
        let target = truncate_cols(&denial.target, TARGET_MAX_COLS);
        named.push(format!("{} {target}", denial.kind));
    }
    if denials.len() > DENIALS_NAMED {
        named.push("…".to_string());
    }
    let count = denials.len();
    let plural = if count == 1 { "" } else { "s" };
    let list = named.join(", ");
    Some(warning(&format!(
        "{count} tool call{plural} needed approval and did not run: {list} \
         (--permission-mode decides what runs unasked)"
    )))
}

/// The closing warning for stopped background commands or agents; when
/// `wait_env` is given, say how to tune the wait.
fn halt_notice(items: &[String], what: &str, wait_env: Option<&str>) -> Option<Emit> {
    if items.is_empty() {
        return None;
    }
    let count = items.len();
    let plural = if count == 1 { "" } else { "s" };
    let listed = items
        .iter()
        .map(|item| truncate_cols(item, TARGET_MAX_COLS))
        .collect::<Vec<_>>()
        .join(", ");
    let tail = wait_env
        .map(|var| format!(" ({var} sets how long a run waits for them)"))
        .unwrap_or_default();
    Some(warning(&format!(
        "stopped {count} {what}{plural} still running: {listed}{tail}"
    )))
}

/// The log's last line: how the run ended, how long it took, what it spent.
fn end_footer(end: &RunEnd<'_>) -> String {
    let verb = match end.outcome {
        RunOutcome::Interrupted(_) => "Interrupted after",
        RunOutcome::MaxTurns(_) => "Stopped by --max-turns after",
        RunOutcome::Failed(_) => "Failed after",
        RunOutcome::Success => "Done in",
    };
    let elapsed = zeroth_model::types::format_elapsed(end.duration.as_secs());
    let mut line = format!("{verb} {elapsed}");
    if end.num_turns > 0 {
        let suffix = if end.num_turns == 1 { "y" } else { "ies" };
        line.push_str(&format!(" · {} model repl{suffix}", end.num_turns));
    }
    let total = end
        .usage
        .input_tokens
        .saturating_add(end.usage.output_tokens);
    if total > 0 {
        let count =
            |n: u64| crate::ui::format_token_count(usize::try_from(n).unwrap_or(usize::MAX));
        line.push_str(&format!(" · {} tokens", count(total)));
        if end.usage.cached_input_tokens > 0 {
            let cached = count(end.usage.cached_input_tokens);
            line.push_str(&format!(" ({cached} cached)"));
        }
    }
    line
}

/// 毫秒数，超出 `u64` 时饱和。
fn milliseconds(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// `result` 对象——`json` 格式的全部输出，也是流的最后一行。
fn result_json(end: &RunEnd<'_>) -> String {
    let answer = match end.outcome {
        RunOutcome::Success => end.answer.unwrap_or_default(),
        _ => "",
    };
    event_json(&JsonEvent::Result(ResultWire {
        subtype: end.outcome.subtype(),
        is_error: *end.outcome != RunOutcome::Success,
        result: answer,
        error: end.outcome.error(),
        session_id: end.session_id,
        model: Some(end.model),
        num_turns: end.num_turns,
        duration_ms: milliseconds(end.duration),
        usage: end.usage,
        permission_denials: end.denials,
    }))
}

/// 一个事件作为它的 JSON 行。序列化这些形状不会失败；真失败了也仍是一行，
/// 的规矩。
fn event_json(event: &JsonEvent<'_>) -> String {
    serde_json::to_string(event).unwrap_or_else(|err| {
        format!("{{\"type\":\"error\",\"message\":\"failed to serialize an event: {err}\"}}")
    })
}

/// 调用的逐字参数作为可内嵌的 JSON 值，压成一行（[`compact_json`]）；不是
/// JSON 时是 `None`。
fn raw_args_json(arguments: &str) -> Option<Box<serde_json::value::RawValue>> {
    let compact = compact_json(arguments)?;
    serde_json::value::RawValue::from_string(compact).ok()
}

/// 把一份 JSON 文档压成一行——token 之间的空白去掉，字符串逐字节保留——
/// 无论模型发来什么，工具调用的参数都能嵌进单行事件。`raw` 不是 JSON 时
/// 是 `None`。
#[must_use]
pub fn compact_json(raw: &str) -> Option<String> {
    // Validate without building a tree: a borrowed raw value scans the text.
    serde_json::from_str::<&serde_json::value::RawValue>(raw).ok()?;
    let mut squashed = String::with_capacity(raw.len());
    let mut in_text = false;
    let mut after_slash = false;
    for c in raw.chars() {
        if in_text {
            squashed.push(c);
            if after_slash {
                after_slash = false;
            } else if c == '\\' {
                after_slash = true;
            } else if c == '"' {
                in_text = false;
            }
            continue;
        }
        if c == '"' {
            in_text = true;
            squashed.push(c);
        } else if !c.is_whitespace() {
            squashed.push(c);
        }
    }
    Some(squashed)
}

// ----- JSON shapes -----

#[derive(serde::Serialize)]
#[serde(tag = "type")]
enum JsonEvent<'a> {
    #[serde(rename = "session.started")]
    SessionStarted {
        session_id: Option<&'a str>,
        model: &'a str,
        cwd: &'a str,
        permission_mode: Option<&'static str>,
        resumed: bool,
    },
    #[serde(rename = "result")]
    Result(ResultWire<'a>),
    #[serde(rename = "item.started")]
    ItemStarted { item: ItemWire<'a> },
    #[serde(rename = "item.completed")]
    ItemCompleted { item: ItemWire<'a> },
    #[serde(rename = "turn.completed")]
    TurnCompleted {
        duration_ms: u64,
        usage: TurnTallies,
    },
    #[serde(rename = "turn.failed")]
    TurnFailed { error: ErrorWire<'a> },
}

#[derive(serde::Serialize)]
struct ItemWire<'a> {
    id: &'a str,
    #[serde(flatten)]
    body: ItemKind<'a>,
}

#[derive(serde::Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ItemKind<'a> {
    Notice {
        text: &'a str,
    },
    UserMessage {
        text: &'a str,
    },
    AgentMessage {
        text: &'a str,
    },
    Reasoning {
        text: &'a str,
    },
    ToolCall {
        /// The tool the model named (`bash`, `web_search`), never the label
        /// shown on screen.
        status: &'static str,
        name: std::borrow::Cow<'a, str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        note: Option<&'a str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        output: Option<&'a str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        arguments: Option<Box<serde_json::value::RawValue>>,
        summary: &'a str,
    },
    Subagents {
        agents: Vec<SubagentWire<'a>>,
        background: bool,
    },
    // 绝不能有名为 `id` 的字段：信封展平进来的 `id` 是条目自己的。
    BackgroundNotice {
        waiting: bool,
        killed: bool,
        exit_code: Option<i32>,
        description: &'a str,
        shell_id: &'a str,
    },
    AgentNotice {
        result: &'a str,
        status: &'static str,
        description: &'a str,
        agent_id: &'a str,
    },
    Compaction {
        summary: &'a str,
        after: u64,
        before: u64,
        auto: bool,
    },
    Hook {
        text: &'a str,
        label: &'a str,
    },
}

#[derive(serde::Serialize)]
struct SubagentWire<'a> {
    description: &'a str,
    #[serde(rename = "type")]
    agent_type: &'a str,
    id: &'a str,
    result: &'a str,
    status: &'static str,
    duration_ms: u64,
    tool_uses: usize,
}

#[derive(serde::Serialize)]
struct TurnTallies {
    total_tokens: u64,
    cached_input_tokens: u64,
    cache_write_input_tokens: u64,
}

#[derive(serde::Serialize)]
struct ErrorWire<'a> {
    message: &'a str,
}

#[derive(serde::Serialize)]
struct ResultWire<'a> {
    subtype: &'static str,
    is_error: bool,
    result: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<&'a str>,
    session_id: Option<&'a str>,
    /// 从未启动的运行是 `null`——它可能压根没有模型。
    model: Option<&'a str>,
    num_turns: usize,
    duration_ms: u64,
    usage: RunUsage,
    permission_denials: &'a [Denial],
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_formats_round_trip_through_their_labels() {
        for format in OutputFormat::ALL {
            assert_eq!(OutputFormat::parse(format.label()), Some(format));
        }
    }

    #[test]
    fn format_labels_are_read_exactly() {
        for bad in ["", "JSON", "jsonl", "stream_json", "streamjson", " text"] {
            assert_eq!(OutputFormat::parse(bad), None, "{bad:?}");
        }
    }

    // ===== prompt assembly =====

    #[test]
    fn a_terminal_is_untouched_unless_dash_asks() {
        assert_eq!(
            stdin_read(Some("fix it"), StdinKind::Terminal),
            StdinRead::Skip
        );
        assert_eq!(stdin_read(None, StdinKind::Terminal), StdinRead::Skip);
        // `-` is the explicit cat-style request: read until Ctrl+D.
        assert_eq!(stdin_read(Some("-"), StdinKind::Terminal), StdinRead::ToEnd);
    }

    #[test]
    fn a_file_is_always_read_to_its_end() {
        for arg in [Some("summarize"), None, Some("-")] {
            assert_eq!(
                stdin_read(arg, StdinKind::File),
                StdinRead::ToEnd,
                "{arg:?}"
            );
        }
    }

    #[test]
    fn a_pipe_is_read_until_the_writer_finishes() {
        for arg in [Some("summarize this"), None, Some("-")] {
            assert_eq!(
                stdin_read(arg, StdinKind::Pipe),
                StdinRead::ToEndNoting(STDIN_NOTE_AFTER),
                "{arg:?}"
            );
        }
    }

    #[test]
    fn a_stream_beside_a_prompt_is_read_only_while_it_stays_active() {
        // A socket may be held open by a parent that never writes; without a
        // prompt it is the prompt, so it is drained.
        assert_eq!(
            stdin_read(Some("review this diff"), StdinKind::Stream),
            StdinRead::IfActiveWithin(STDIN_WAIT)
        );
        for arg in [None, Some("-")] {
            assert_eq!(
                stdin_read(arg, StdinKind::Stream),
                StdinRead::ToEndNoting(STDIN_NOTE_AFTER),
                "{arg:?}"
            );
        }
    }

    #[test]
    fn stdin_decodes_utf8_and_drops_a_bom() {
        let plain = decode_stdin(b"plain\n".to_vec());
        assert_eq!((plain.text.as_str(), plain.replaced), ("plain\n", false));
        let bom = decode_stdin("\u{feff}caf\u{e9}".as_bytes().to_vec());
        assert_eq!((bom.text.as_str(), bom.replaced), ("caf\u{e9}", false));
    }

    #[test]
    fn bad_bytes_become_replacement_chars_and_are_reported() {
        let mixed = decode_stdin(b"\xef\xbb\xbfok\xffno\n".to_vec());
        assert_eq!(mixed.text, "ok\u{fffd}no\n");
        assert!(mixed.replaced);
    }

    #[test]
    fn the_argument_alone_seeds_the_prompt() {
        assert_eq!(
            combine_prompt(Some("fix it"), None).as_deref(),
            Some("fix it")
        );
        assert_eq!(
            combine_prompt(Some("fix it"), Some(" \n\t\n")).as_deref(),
            Some("fix it")
        );
    }

    #[test]
    fn piped_text_beside_an_argument_is_tagged() {
        assert_eq!(
            combine_prompt(Some("Review this diff"), Some("+a\n-b\n")).as_deref(),
            Some("Review this diff\n\n<stdin>\n+a\n-b\n</stdin>")
        );
        assert_eq!(
            combine_prompt(Some("Explain"), Some("x = 1")).as_deref(),
            Some("Explain\n\n<stdin>\nx = 1\n</stdin>")
        );
    }

    #[test]
    fn piped_text_without_an_argument_is_the_prompt() {
        assert_eq!(
            combine_prompt(None, Some("Run the tests\n")).as_deref(),
            Some("Run the tests")
        );
        assert_eq!(
            combine_prompt(Some(STDIN_ARG), Some("Run the tests")).as_deref(),
            Some("Run the tests")
        );
    }

    #[test]
    fn empty_input_produces_no_prompt() {
        assert_eq!(combine_prompt(None, None), None);
        assert_eq!(combine_prompt(None, Some("  \n")), None);
        assert_eq!(combine_prompt(Some(STDIN_ARG), None), None);
        assert_eq!(combine_prompt(Some(STDIN_ARG), Some("")), None);
    }

    // ===== answer and outcome =====

    use zeroth_model::status::TurnSummary;
    use zeroth_model::tools::{ToolCall, ToolStatus};
    use zeroth_model::types::{BackgroundNotice, Compaction, HookNote, Message, Reasoning};

    fn message(role: Role, text: &str) -> HistoryItem {
        HistoryItem::Message(Message {
            images: Vec::new(),
            timestamp: String::new(),
            role,
            text: text.to_string(),
        })
    }

    fn from_user(text: &str) -> HistoryItem {
        message(Role::User, text)
    }

    fn from_assistant(text: &str) -> HistoryItem {
        message(Role::Assistant, text)
    }

    fn from_error(text: &str) -> HistoryItem {
        message(Role::Error, text)
    }

    fn tool_item(name: &str, status: ToolStatus, output: &str) -> HistoryItem {
        HistoryItem::Tool(ToolCall {
            output: output.to_string(),
            status,
            name: name.to_string(),
            args: "cargo test".to_string(),
            run: crate::stream::ToolRun::default(),
            position: None,
            call_id: None,
            batch: None,
            arguments: None,
            approval_note: None,
            context_output: None,
            truncated: false,
            shell: false,
            timestamp: String::new(),
        })
    }

    fn summary_item(secs: u64) -> HistoryItem {
        HistoryItem::Summary(TurnSummary {
            secs,
            verb: "Worked",
            tokens: 0,
            shells: 0,
            cache_write: 0,
            cached: 0,
            estimated: 0,
            timestamp: String::new(),
        })
    }

    fn reasoning_item() -> HistoryItem {
        HistoryItem::Reasoning(Reasoning {
            text: "think".to_string(),
            timestamp: String::new(),
            tokens: 3,
            secs: 1,
        })
    }

    fn hook_item(text: &str) -> HistoryItem {
        HistoryItem::HookNote(HookNote {
            text: text.to_string(),
            label: "Stop hook".to_string(),
            report: None,
            timestamp: String::new(),
        })
    }

    fn background_item() -> HistoryItem {
        HistoryItem::Background(BackgroundNotice {
            id: "b1".to_string(),
            description: "npm test".to_string(),
            waiting: false,
            killed: false,
            code: Some(0),
            origin: None,
            output_tail: String::new(),
            timestamp: String::new(),
        })
    }

    fn compaction_item() -> HistoryItem {
        HistoryItem::Compaction(Compaction {
            before: 9000,
            after: 900,
            auto: true,
            secs: 4,
            summary: "so far".to_string(),
            timestamp: String::new(),
        })
    }

    #[test]
    fn the_final_reply_is_the_answer() {
        let run = [
            from_user("fix it"),
            from_assistant("Fixed."),
            summary_item(3),
        ];
        assert_eq!(final_answer(&run).as_deref(), Some("Fixed."));
    }

    #[test]
    fn prose_before_a_tool_is_not_the_answer() {
        let run = [
            from_user("fix it"),
            from_assistant("Running the tests first."),
            tool_item("bash", ToolStatus::Ok, "Exit code: 0"),
            from_assistant("All green."),
            summary_item(9),
        ];
        assert_eq!(final_answer(&run).as_deref(), Some("All green."));
    }

    #[test]
    fn one_answer_survives_a_reasoning_gap() {
        let run = [
            from_user("q"),
            from_assistant("First half."),
            reasoning_item(),
            from_assistant("Second."),
            summary_item(2),
        ];
        assert_eq!(
            final_answer(&run).as_deref(),
            Some("First half.\n\nSecond.")
        );
    }

    #[test]
    fn trailing_settled_items_are_ignored() {
        let run = [
            from_user("q"),
            from_assistant("Answer."),
            background_item(),
            hook_item(""),
            summary_item(2),
            compaction_item(),
        ];
        assert_eq!(final_answer(&run).as_deref(), Some("Answer."));
    }

    #[test]
    fn a_later_turn_supplies_the_answer() {
        let run = [
            from_user("launch the critic"),
            from_assistant("Launched; waiting."),
            background_item(),
            summary_item(2),
            from_assistant("The critic found two bugs."),
            summary_item(5),
        ];
        assert_eq!(
            final_answer(&run).as_deref(),
            Some("The critic found two bugs.")
        );
    }

    #[test]
    fn a_stop_hook_continuation_answers_itself() {
        let run = [
            from_user("q"),
            from_assistant("Done?"),
            hook_item("Stop hook feedback: run the tests"),
            from_assistant("Tests pass."),
            summary_item(4),
        ];
        assert_eq!(final_answer(&run).as_deref(), Some("Tests pass."));
    }

    #[test]
    fn a_failed_turn_leaves_no_answer() {
        let run = [
            from_user("q"),
            from_assistant("Partial"),
            from_error("request failed: HTTP 500"),
        ];
        assert_eq!(final_answer(&run), None);
        assert_eq!(final_answer(&[from_user("q")]), None);
        assert_eq!(final_answer(&[]), None);
    }

    #[test]
    fn a_completed_final_turn_succeeds() {
        let run = [from_user("q"), from_assistant("A"), summary_item(1)];
        assert_eq!(RunOutcome::of(&run, false), RunOutcome::Success);
        // Items after the turn end do not change how it ended.
        let run = [
            from_user("q"),
            from_assistant("A"),
            summary_item(1),
            background_item(),
            compaction_item(),
        ];
        assert_eq!(RunOutcome::of(&run, false), RunOutcome::Success);
    }

    #[test]
    fn a_failed_final_turn_fails_the_run() {
        let run = [
            from_user("q"),
            from_assistant("A"),
            summary_item(1),
            from_error("request failed: HTTP 500"),
        ];
        assert_eq!(
            RunOutcome::of(&run, false),
            RunOutcome::Failed("request failed: HTTP 500".to_string())
        );
        assert_eq!(
            RunOutcome::of(&run, true),
            RunOutcome::MaxTurns("request failed: HTTP 500".to_string())
        );
    }

    #[test]
    fn an_exhausted_budget_with_a_finished_turn_succeeds() {
        let run = [from_user("q"), from_assistant("A"), summary_item(1)];
        assert_eq!(RunOutcome::of(&run, true), RunOutcome::Success);
    }

    #[test]
    fn a_turn_that_never_ended_fails() {
        let outcome = RunOutcome::of(&[from_user("q"), from_assistant("A")], false);
        assert!(matches!(outcome, RunOutcome::Failed(_)), "{outcome:?}");
        assert!(outcome.error().is_some_and(|e| !e.is_empty()));
    }

    #[test]
    fn outcomes_carry_their_exit_code_and_subtype() {
        fn check(outcome: RunOutcome, code: i32, subtype: &str, error: Option<&str>) {
            assert_eq!(outcome.exit_code(), code, "{outcome:?}");
            assert_eq!(outcome.subtype(), subtype, "{outcome:?}");
            assert_eq!(outcome.error(), error, "{outcome:?}");
        }
        check(
            RunOutcome::Interrupted(15),
            143,
            "error_interrupted",
            Some("interrupted by SIGTERM"),
        );
        check(
            RunOutcome::Interrupted(2),
            130,
            "error_interrupted",
            Some("interrupted by SIGINT"),
        );
        check(
            RunOutcome::MaxTurns("limit".into()),
            1,
            "error_max_turns",
            Some("limit"),
        );
        check(
            RunOutcome::Failed("boom".into()),
            1,
            "error_during_execution",
            Some("boom"),
        );
        check(RunOutcome::Success, 0, "success", None);
    }

    // ===== reporter =====

    use crate::agents::AgentStatus;
    use crate::permission::{PermissionKind, PermissionMode, PermissionRequest};
    use zeroth_model::types::{AgentGroup, AgentGroupEntry, AgentNotice};

    fn start_fixture() -> RunStart<'static> {
        RunStart {
            model: "gpt-5.5",
            version: "0.18.0",
            resumed: false,
            permission_mode: Some(PermissionMode::Auto),
            cwd_display: "~/proj",
            cwd: "/home/u/proj",
            session_id: Some("18a9-1a2b"),
        }
    }

    fn end_fixture<'a>(outcome: &'a RunOutcome, answer: Option<&'a str>) -> RunEnd<'a> {
        RunEnd {
            usage: RunUsage {
                output_tokens: 2_000,
                input_tokens: 40_000,
                cache_write_input_tokens: 0,
                cached_input_tokens: 31_000,
            },
            num_turns: 3,
            duration: Duration::from_secs(72),
            model: "gpt-5.5",
            session_id: Some("18a9-1a2b"),
            answer,
            outcome,
            denials: &[],
            stopped_agents: &[],
            stopped_shells: &[],
        }
    }

    fn stderr_lines(emits: &[Emit]) -> Vec<String> {
        emits
            .iter()
            .filter_map(|emit| match emit {
                Emit::Stderr(line) => Some(line.clone()),
                Emit::Stdout(_) => None,
            })
            .collect()
    }

    fn stdout_lines(emits: &[Emit]) -> Vec<String> {
        emits
            .iter()
            .filter_map(|emit| match emit {
                Emit::Stdout(line) => Some(line.clone()),
                Emit::Stderr(_) => None,
            })
            .collect()
    }

    fn json_value(line: &str) -> serde_json::Value {
        serde_json::from_str(line).unwrap_or_else(|err| panic!("{err}: {line}"))
    }

    fn declined_tool(name: &str, display: &str) -> HistoryItem {
        let HistoryItem::Tool(mut record) = tool_item(name, ToolStatus::Failed, display) else {
            unreachable!()
        };
        record.context_output = Some("The call was not run.".to_string());
        HistoryItem::Tool(record)
    }

    fn tool_with_args(item: HistoryItem, arguments: &str) -> HistoryItem {
        let HistoryItem::Tool(mut record) = item else {
            unreachable!()
        };
        record.arguments = Some(arguments.to_string());
        HistoryItem::Tool(record)
    }

    fn refusal(
        kind: PermissionKind,
        target: &str,
        agent: Option<&str>,
    ) -> crate::permission::UnattendedRefusal {
        crate::permission::UnattendedRefusal {
            tool_input: format!("{{\n  \"command\": \"{target}\"\n}}"),
            tool_use_id: "call_7".into(),
            tool_name: "bash".into(),
            request: PermissionRequest {
                target: target.into(),
                kind,
                id: "p1".into(),
                body: String::new(),
                detail: None,
                agent: agent.map(Into::into),
                agent_id: agent.map(|_| "a1".into()),
                call_id: None,
            },
        }
    }

    #[test]
    fn a_warning_is_one_prefixed_stderr_line() {
        assert_eq!(
            warning("providers.toml: bad"),
            Emit::Stderr("zeroth: providers.toml: bad".into())
        );
    }

    #[test]
    fn a_text_run_logs_to_stderr_and_prints_only_the_answer() {
        let mut reporter = Reporter::new(OutputFormat::Text, true);
        let mut emits = reporter.start(&start_fixture());
        emits.extend(reporter.settled(&[from_user("fix it")]));
        emits.extend(reporter.settled(&[from_assistant("Running the tests first.")]));
        emits.extend(reporter.tool_started(
            "bash",
            "cargo test",
            Some(r#"{"command":"cargo test"}"#),
        ));
        emits.extend(reporter.settled(&[tool_item(
            "bash",
            ToolStatus::Failed,
            "Exit code: 101\nfailed\nparse::empty\n",
        )]));
        emits.extend(reporter.settled(&[
            from_assistant("Fixed the empty-input panic."),
            summary_item(72),
        ]));
        let outcome = RunOutcome::Success;
        emits.extend(reporter.finish(&end_fixture(&outcome, Some("Fixed the empty-input panic."))));
        assert_eq!(
            stderr_lines(&emits),
            vec![
                "zeroth 0.18.0 · gpt-5.5 · ~/proj · auto · session 18a9-1a2b",
                "Running the tests first.",
                "● Bash(cargo test)",
                "  ⎿ exit 101 · 2 lines",
                "Done in 1m 12s · 3 model replies · 42k tokens (31k cached)",
            ]
        );
        assert_eq!(stdout_lines(&emits), vec!["Fixed the empty-input panic."]);
    }

    #[test]
    fn an_unnannounced_tool_is_logged_complete() {
        let mut reporter = Reporter::new(OutputFormat::Text, true);
        let emits = reporter.settled(&[tool_item("bash", ToolStatus::Ok, "Exit code: 0\nok")]);
        assert_eq!(
            stderr_lines(&emits),
            vec!["● Bash(cargo test)", "  ⎿ exit 0 · 1 line"]
        );
    }

    #[test]
    fn a_file_read_logs_its_size() {
        let mut reporter = Reporter::new(OutputFormat::Text, true);
        let _ = reporter.start(&start_fixture());
        let emits = reporter.settled(&[tool_item("read", ToolStatus::Ok, "Read 12 lines")]);
        let lines = stderr_lines(&emits);
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines[1].contains("12 lines"), "{lines:?}");
    }

    #[test]
    fn declined_backgrounded_and_silent_calls_read_as_such() {
        let mut reporter = Reporter::new(OutputFormat::Text, true);
        let emits = reporter.settled(&[
            declined_tool("bash", "Not run: needs approval (headless run)"),
            tool_item(
                "bash",
                ToolStatus::Backgrounded,
                "Command running in background",
            ),
            tool_item("bash", ToolStatus::Ok, "Exit code: 0"),
            tool_item("edit", ToolStatus::Failed, "Error: old_string not found"),
        ]);
        assert_eq!(
            stderr_lines(&emits),
            vec![
                "● Bash(cargo test)",
                "  ⎿ Not run: needs approval (headless run)",
                "● Bash(cargo test)",
                "  ⎿ running in the background",
                "● Bash(cargo test)",
                "  ⎿ exit 0 · no output",
                "● Edit(cargo test)",
                "  ⎿ failed: Error: old_string not found",
            ]
        );
    }

    #[test]
    fn a_long_or_multiline_header_becomes_one_short_line() {
        let long = "x".repeat(400);
        assert_eq!(truncate_cols(&long, 30).chars().count(), 30);
        assert!(truncate_cols(&long, 30).ends_with('…'));
        let multi = "first line\nsecond line";
        assert_eq!(initial_line(multi).as_deref(), Some("first line"));
        assert_eq!(initial_line("single").as_deref(), Some("single"));
    }

    #[test]
    fn a_notice_after_a_reply_keeps_its_place_once_the_reply_proves_narration() {
        let mut reporter = Reporter::new(OutputFormat::Text, true);
        let _ = reporter.start(&start_fixture());
        let _ = reporter.settled(&[from_user("q"), from_assistant("Narration.")]);
        let lines = stderr_lines(&reporter.settled(&[
            background_item(),
            from_assistant("The answer."),
            summary_item(1),
        ]));
        assert!(lines.iter().any(|l| l.contains("npm test")), "{lines:?}");
    }

    #[test]
    fn a_failed_run_logs_its_error_and_prints_no_answer() {
        let mut reporter = Reporter::new(OutputFormat::Text, true);
        let mut emits = reporter.settled(&[
            from_user("q"),
            from_assistant("Partial"),
            from_error("request failed: HTTP 500"),
        ]);
        let outcome = RunOutcome::Failed("request failed: HTTP 500".into());
        emits.extend(reporter.finish(&end_fixture(&outcome, None)));
        assert_eq!(
            stderr_lines(&emits),
            vec![
                "Partial",
                "Error: request failed: HTTP 500",
                "Failed after 1m 12s · 3 model replies · 42k tokens (31k cached)",
            ]
        );
        assert!(stdout_lines(&emits).is_empty(), "{emits:?}");
    }

    #[test]
    fn the_footer_names_how_the_run_ended() {
        let footer = |outcome: RunOutcome, turns: usize, usage: RunUsage| {
            let mut end = end_fixture(&outcome, None);
            end.num_turns = turns;
            end.usage = usage;
            stderr_lines(&Reporter::new(OutputFormat::Text, true).finish(&end))
                .last()
                .cloned()
                .unwrap()
        };
        assert_eq!(
            footer(RunOutcome::MaxTurns("limit".into()), 1, RunUsage::default()),
            "Stopped by --max-turns after 1m 12s · 1 model reply"
        );
        assert_eq!(
            footer(RunOutcome::Interrupted(2), 0, RunUsage::default()),
            "Interrupted after 1m 12s"
        );
    }

    #[test]
    fn a_tool_is_named_the_way_the_model_called_it() {
        let mut reporter = Reporter::new(OutputFormat::StreamJson, false);
        let _ = reporter.start(&start_fixture());
        let lines = stdout_lines(&reporter.tool_started("web_search", "rust", None));
        let item = json_value(&lines[0]);
        assert_eq!(item["item"]["name"], "web_search");
        assert_eq!(item["item"]["summary"], "rust");
    }

    #[test]
    fn leftovers_are_reported_on_stderr_in_every_format() {
        let denials = [
            Denial::from(&refusal(PermissionKind::Bash, "rm -rf build", None)),
            Denial::from(&refusal(
                PermissionKind::Write,
                "/home/u/proj/a.rs",
                Some("general-purpose"),
            )),
        ];
        let shells = ["npm run dev".to_string()];
        let agents = ["Review the diff".to_string()];
        for format in OutputFormat::ALL {
            let outcome = RunOutcome::Success;
            let mut end = end_fixture(&outcome, Some("ok"));
            end.denials = &denials;
            end.stopped_shells = &shells;
            end.stopped_agents = &agents;
            let lines = stderr_lines(&Reporter::new(format, false).finish(&end));
            let expected_denial = "zeroth: 2 tool calls needed approval and did not run: bash \
                                   rm -rf build, write /home/u/proj/a.rs \
                                   (--permission-mode decides what runs unasked)"
                .to_string();
            let expected_shell =
                "zeroth: stopped 1 background command still running: npm run dev".to_string();
            let expected_agent = "zeroth: stopped 1 background agent still running: Review the diff \
                                  (ZEROTH_HEADLESS_AGENT_WAIT_SECS sets how long a run waits for them)"
                .to_string();
            assert!(lines.contains(&expected_denial), "{format:?}: {lines:?}");
            assert!(lines.contains(&expected_shell), "{format:?}: {lines:?}");
            assert!(lines.contains(&expected_agent), "{format:?}: {lines:?}");
        }
    }

    #[test]
    fn a_run_that_never_started_explains_and_still_emits_a_result() {
        let error = "no model is configured";
        let took = Duration::from_millis(5);
        assert_eq!(
            not_started(OutputFormat::Text, error, took),
            [warning(error)]
        );
        for format in [OutputFormat::Json, OutputFormat::StreamJson] {
            let emits = not_started(format, error, took);
            assert_eq!(
                stderr_lines(&emits).as_slice(),
                [format!("zeroth: {error}")],
                "{format:?}"
            );
            let lines = stdout_lines(&emits);
            assert_eq!(lines.len(), 1, "{format:?}: {lines:?}");
            let result = json_value(&lines[0]);
            assert_eq!(result["type"], "result");
            assert_eq!(result["subtype"], "error_during_execution");
            assert_eq!(result["is_error"], true);
            assert_eq!(result["result"], "");
            assert_eq!(result["error"], error);
            assert_eq!(result["session_id"], serde_json::Value::Null);
            assert_eq!(result["model"], serde_json::Value::Null);
            assert_eq!(result["num_turns"], 0);
            assert_eq!(result["duration_ms"], 5);
            assert_eq!(result["permission_denials"], serde_json::json!([]));
        }
    }

    #[test]
    fn background_agent_wait_defaults_to_ten_minutes() {
        assert_eq!(agent_wait(None), Duration::from_secs(600));
        assert_eq!(agent_wait(Some("30")), Duration::from_secs(30));
        assert_eq!(agent_wait(Some(" 30 ")), Duration::from_secs(30));
        assert_eq!(agent_wait(Some("0")), Duration::ZERO, "0 waits not at all");
        for bad in ["", "ten", "-5", "1.5"] {
            assert_eq!(agent_wait(Some(bad)), AGENT_WAIT_DEFAULT, "{bad:?}");
        }
    }

    #[test]
    fn a_toast_is_shown_for_errors_or_when_verbose() {
        assert_eq!(
            toast_line("providers.toml: bad", true, false),
            Some(warning("providers.toml: bad"))
        );
        assert_eq!(
            toast_line("Thinking: high", false, true),
            Some(warning("Thinking: high"))
        );
        assert_eq!(toast_line("Thinking: high", false, false), None);
    }

    #[test]
    fn retries_are_verbose_only_but_outages_always_speak_once() {
        let retry = "zeroth: the request failed — retrying (2/5)";
        let mut quiet = Reporter::new(OutputFormat::StreamJson, false);
        assert_eq!(quiet.retrying(2, 5), Vec::<Emit>::new());
        let mut loud = Reporter::new(OutputFormat::StreamJson, true);
        assert_eq!(loud.retrying(2, 5).as_slice(), [Emit::Stderr(retry.into())]);
        for mut reporter in [quiet, loud] {
            let offline = "zeroth: no connection to api.openai.com — waiting for it";
            assert_eq!(
                reporter.offline("api.openai.com", 1).as_slice(),
                [Emit::Stderr(offline.into())]
            );
            assert_eq!(reporter.offline("api.openai.com", 2), Vec::<Emit>::new());
        }
    }

    /// One whole run through the reporter: started, read, one command, an
    /// answer, then finished with `outcome`.
    fn whole_run(format: OutputFormat, verbose: bool, outcome: &RunOutcome) -> Vec<Emit> {
        let mut reporter = Reporter::new(format, verbose);
        let mut emits = reporter.start(&start_fixture());
        emits.extend(reporter.settled(&[from_user("q"), from_assistant("Let me look.")]));
        emits.extend(reporter.tool_started("Bash", "ls", Some(r#"{"command":"ls"}"#)));
        emits.extend(reporter.settled(&[
            tool_item("Bash", ToolStatus::Ok, "Exit code: 0\nCargo.toml\n"),
            from_assistant("Answer."),
            summary_item(1),
        ]));
        let answer = (*outcome == RunOutcome::Success).then_some("Answer.");
        emits.extend(reporter.finish(&end_fixture(outcome, answer)));
        emits
    }

    #[test]
    fn a_quiet_text_run_prints_the_answer_only() {
        let emits = whole_run(OutputFormat::Text, false, &RunOutcome::Success);
        assert_eq!(emits, vec![Emit::Stdout("Answer.".into())]);
    }

    #[test]
    fn a_failed_quiet_run_explains_on_stderr_in_every_format() {
        let outcome = RunOutcome::Failed("HTTP 400: bad request".into());
        for format in OutputFormat::ALL {
            assert_eq!(
                stderr_lines(&whole_run(format, false, &outcome)),
                vec!["zeroth: HTTP 400: bad request".to_string()],
                "{format:?}"
            );
        }
        // Verbose logs the footer's failure line, not a second copy.
        let lines = stderr_lines(&whole_run(OutputFormat::Text, true, &outcome));
        assert!(
            !lines.iter().any(|l| l.starts_with("zeroth: HTTP 400")),
            "{lines:?}"
        );
        assert!(
            lines.iter().any(|l| l.starts_with("Failed after")),
            "{lines:?}"
        );
    }

    #[test]
    fn verbose_logs_each_step_in_every_format() {
        for format in OutputFormat::ALL {
            let emits = whole_run(format, true, &RunOutcome::Success);
            let lines = stderr_lines(&emits);
            let ctx = format!("{format:?}: {lines:?}");
            let first = lines.first().expect("a start header");
            assert!(first.starts_with("zeroth 0.18.0 · gpt-5.5"), "{ctx}");
            assert!(lines.contains(&"Let me look.".to_string()), "{ctx}");
            assert!(lines.contains(&"● Bash(ls)".to_string()), "{ctx}");
            assert!(lines.last().unwrap().starts_with("Done in"), "{ctx}");
            assert!(!lines.contains(&"Answer.".to_string()), "{ctx}");
            let quiet = whole_run(format, false, &RunOutcome::Success);
            assert_eq!(stdout_lines(&emits), stdout_lines(&quiet), "{format:?}");
        }
    }

    #[test]
    fn the_log_withholds_exactly_the_final_answer() {
        let scenarios = [
            vec![from_user("q"), from_assistant("A"), summary_item(1)],
            vec![
                from_user("q"),
                from_assistant("A"),
                tool_item("bash", ToolStatus::Ok, "Exit code: 0"),
                from_assistant("B"),
                summary_item(1),
            ],
            vec![
                from_user("q"),
                from_assistant("A"),
                reasoning_item(),
                from_assistant("B"),
                summary_item(1),
            ],
            vec![
                from_user("q"),
                from_assistant("A"),
                background_item(),
                summary_item(1),
                from_assistant("B"),
                summary_item(1),
            ],
            vec![
                from_user("q"),
                from_assistant("A"),
                hook_item("Stop hook feedback: x"),
                from_assistant("B"),
                summary_item(1),
            ],
            vec![from_user("q"), from_assistant("A"), from_error("boom")],
        ];
        for run in scenarios {
            let mut reporter = Reporter::new(OutputFormat::Text, true);
            let mut logged = Vec::new();
            for item in &run {
                for line in stderr_lines(&reporter.settled(std::slice::from_ref(item))) {
                    logged.push(line);
                }
            }
            let answer = final_answer(&run);
            for item in &run {
                let HistoryItem::Message(m) = item else {
                    continue;
                };
                if m.role != Role::Assistant {
                    continue;
                }
                let kept = answer.as_deref().is_some_and(|a| a.contains(&m.text));
                assert_eq!(
                    logged.contains(&m.text),
                    !kept,
                    "{:?} in {run:?}: logged {logged:?}",
                    m.text
                );
            }
        }
    }

    #[test]
    fn stream_json_starts_with_the_session_and_pairs_tool_start_with_completion() {
        let mut reporter = Reporter::new(OutputFormat::StreamJson, false);
        let mut emits = reporter.start(&start_fixture());
        emits.append(&mut reporter.settled(&[from_user("fix it")]));
        let args = "{\n  \"command\": \"cargo test\"\n}";
        emits.append(&mut reporter.tool_started("bash", "cargo test", Some(args)));
        emits.append(&mut reporter.settled(&[tool_with_args(
            tool_item("bash", ToolStatus::Ok, "Exit code: 0\nok"),
            args,
        )]));
        assert!(stderr_lines(&emits).is_empty(), "{emits:?}");
        let lines = stdout_lines(&emits);
        let events: Vec<_> = lines.iter().map(|l| json_value(l)).collect();
        assert!(lines.iter().all(|l| !l.contains('\n')), "{lines:?}");
        let item = |n: usize| &events[n]["item"];
        assert_eq!(events[0]["type"], "session.started");
        assert_eq!(events[0]["session_id"], "18a9-1a2b");
        assert_eq!(events[0]["model"], "gpt-5.5");
        assert_eq!(events[0]["cwd"], "/home/u/proj");
        assert_eq!(events[0]["permission_mode"], "auto");
        assert_eq!(events[0]["resumed"], false);
        assert_eq!(
            (item(1)["id"].as_str(), item(1)["type"].as_str()),
            (Some("item_0"), Some("user_message"))
        );
        assert_eq!(item(1)["text"], "fix it");
        assert_eq!(events[2]["type"], "item.started");
        assert_eq!(item(2)["id"], "item_1");
        assert_eq!(item(2)["type"], "tool_call");
        assert_eq!(item(2)["name"], "bash");
        assert_eq!(item(2)["summary"], "cargo test");
        assert_eq!(item(2)["arguments"]["command"], "cargo test");
        assert_eq!(item(2)["status"], "in_progress");
        assert_eq!(events[3]["type"], "item.completed");
        assert_eq!(item(3)["id"], "item_1");
        assert_eq!(item(3)["status"], "completed");
        assert_eq!(item(3)["output"], "Exit code: 0\nok");
        assert!(
            lines[3].starts_with(
                r#"{"type":"item.completed","item":{"id":"item_1","type":"tool_call""#
            ),
            "{}",
            lines[3]
        );
    }

    #[test]
    fn every_history_kind_has_a_stream_shape() {
        let mut reporter = Reporter::new(OutputFormat::StreamJson, false);
        let group = HistoryItem::AgentGroup(AgentGroup {
            batch: None,
            timestamp: String::new(),
            background: false,
            agents: vec![AgentGroupEntry {
                prompt: "review".into(),
                id: "a1".into(),
                agent_type: "critic".into(),
                description: "Review the diff".into(),
                status: AgentStatus::Done,
                result: "Two bugs.".into(),
                output: "Two bugs.".into(),
                secs: 31,
                tokens: 1200,
                tool_uses: 4,
                tool_headers: Vec::new(),
                call_id: None,
                arguments: None,
                position: None,
            }],
        });
        let notice = HistoryItem::AgentNotice(AgentNotice {
            status: AgentStatus::Failed,
            resumed: false,
            result: "provider error".into(),
            secs: 9,
            id: "a2".into(),
            description: "Fuzz the parser".into(),
            timestamp: String::new(),
            user_messages: Vec::new(),
        });
        let items = [
            from_assistant("A"),
            reasoning_item(),
            declined_tool("bash", "Not run: needs approval (headless run)"),
            group,
            background_item(),
            notice,
            compaction_item(),
            hook_item("Stop hook feedback: run the tests"),
            message(Role::System, "Checkpoint restored"),
        ];
        let events: Vec<serde_json::Value> = stdout_lines(&reporter.settled(&items))
            .iter()
            .map(|l| json_value(l))
            .collect();
        let get = |n: usize| &events[n]["item"];
        assert_eq!(get(0)["type"], "agent_message");
        assert_eq!(
            (get(1)["type"].as_str(), get(1)["text"].as_str()),
            (Some("reasoning"), Some("think"))
        );
        assert_eq!(get(2)["type"], "tool_call");
        assert_eq!(get(2)["status"], "declined");
        assert_eq!(get(2)["output"], "The call was not run.");
        assert_eq!(get(3)["type"], "subagents");
        assert_eq!(get(3)["background"], false);
        let agent = &get(3)["agents"][0];
        assert_eq!(agent["id"], "a1");
        assert_eq!(agent["type"], "critic");
        assert_eq!(agent["description"], "Review the diff");
        assert_eq!(agent["status"], "completed");
        assert_eq!(agent["result"], "Two bugs.");
        assert_eq!(get(4)["type"], "background_notice");
        assert_eq!(get(4)["description"], "npm test");
        assert_eq!(get(4)["exit_code"], 0);
        assert_eq!(get(4)["shell_id"], "b1");
        assert_eq!(get(5)["type"], "agent_notice");
        assert_eq!(get(5)["status"], "failed");
        assert_eq!(get(5)["agent_id"], "a2");
        assert_eq!(get(6)["type"], "compaction");
        assert_eq!(get(6)["before"], 9000);
        assert_eq!(get(6)["after"], 900);
        assert_eq!(get(7)["type"], "hook");
        assert_eq!(get(7)["label"], "Stop hook");
        assert_eq!(get(8)["type"], "notice");
        assert_eq!(get(8)["text"], "Checkpoint restored");
        for (n, event) in events.iter().enumerate() {
            assert_eq!(event["item"]["id"], format!("item_{n}"));
        }
    }

    #[test]
    fn a_turn_closes_as_completed_or_failed() {
        let mut reporter = Reporter::new(OutputFormat::StreamJson, false);
        let HistoryItem::Summary(mut done) = summary_item(71) else {
            unreachable!()
        };
        done.tokens = 42_000;
        done.cached = 31_000;
        let events: Vec<serde_json::Value> = stdout_lines(&reporter.settled(&[
            HistoryItem::Summary(done),
            from_error("request failed: HTTP 500"),
        ]))
        .iter()
        .map(|l| json_value(l))
        .collect();
        assert_eq!(events[0]["type"], "turn.completed");
        assert_eq!(events[0]["duration_ms"], 71_000);
        assert_eq!(events[0]["usage"]["total_tokens"], 42_000);
        assert_eq!(events[0]["usage"]["cached_input_tokens"], 31_000);
        assert_eq!(events[1]["type"], "turn.failed");
        assert_eq!(events[1]["error"]["message"], "request failed: HTTP 500");
    }

    #[test]
    fn an_open_tool_finishes_interrupted_before_the_result() {
        let mut reporter = Reporter::new(OutputFormat::StreamJson, false);
        let _ = reporter.tool_started("bash", "sleep 60", None);
        let outcome = RunOutcome::Interrupted(2);
        let lines = stdout_lines(&reporter.finish(&end_fixture(&outcome, None)));
        let events: Vec<_> = lines.iter().map(|l| json_value(l)).collect();
        assert_eq!(events.len(), 2, "{events:?}");
        assert_eq!(events[0]["type"], "item.completed");
        assert_eq!(
            (
                events[0]["item"]["id"].as_str(),
                events[0]["item"]["status"].as_str(),
                events[0]["item"]["output"].as_str()
            ),
            (Some("item_0"), Some("failed"), Some("Interrupted"))
        );
        assert_eq!(events[1]["type"], "result");
        assert_eq!(events[1]["subtype"], "error_interrupted");
    }

    #[test]
    fn json_emits_exactly_one_result_object() {
        let mut reporter = Reporter::new(OutputFormat::Json, false);
        let mut emits = reporter.start(&start_fixture());
        emits.extend(reporter.tool_started("bash", "ls", None));
        emits.extend(reporter.settled(&[from_user("q"), from_assistant("A"), summary_item(1)]));
        let denials = [Denial::from(&refusal(PermissionKind::Bash, "rm x", None))];
        let outcome = RunOutcome::Success;
        let mut end = end_fixture(&outcome, Some("A"));
        end.denials = &denials;
        emits.extend(reporter.finish(&end));
        let out = stdout_lines(&emits);
        assert_eq!(out.len(), 1, "{out:?}");
        let result = json_value(&out[0]);
        assert_eq!(
            (
                result["type"].as_str(),
                result["subtype"].as_str(),
                result["is_error"].as_bool()
            ),
            (Some("result"), Some("success"), Some(false))
        );
        assert_eq!(
            (result["result"].as_str(), result["session_id"].as_str()),
            (Some("A"), Some("18a9-1a2b"))
        );
        assert!(result.get("error").is_none(), "{result}");
        assert_eq!(result["model"], "gpt-5.5");
        assert_eq!(result["num_turns"], 3);
        assert_eq!(result["duration_ms"], 72_000);
        assert_eq!(result["usage"]["input_tokens"], 40_000);
        assert_eq!(result["usage"]["output_tokens"], 2_000);
        assert_eq!(result["usage"]["cached_input_tokens"], 31_000);
        assert_eq!(result["usage"]["cache_write_input_tokens"], 0);
        let denial = &result["permission_denials"][0];
        assert_eq!(
            (
                denial["tool_name"].as_str(),
                denial["tool_use_id"].as_str(),
                denial["tool_input"]["command"].as_str()
            ),
            (Some("bash"), Some("call_7"), Some("rm x"))
        );
        assert!(denial.get("agent").is_none(), "{denial}");
        assert!(
            out[0].starts_with(r#"{"type":"result","subtype":"success","is_error":false"#),
            "{}",
            out[0]
        );
    }

    #[test]
    fn a_failed_result_has_its_error_and_an_empty_result() {
        let outcome = RunOutcome::MaxTurns("Stopped after 3 model replies".into());
        let mut end = end_fixture(&outcome, None);
        end.session_id = None;
        let result =
            json_value(&stdout_lines(&Reporter::new(OutputFormat::Json, false).finish(&end))[0]);
        assert_eq!(result["subtype"], "error_max_turns");
        assert_eq!(result["is_error"], true);
        assert_eq!(result["result"], "");
        assert_eq!(result["error"], "Stopped after 3 model replies");
        assert!(result["session_id"].is_null());
    }

    #[test]
    fn a_denial_uses_claude_code_shapes() {
        let lead = Denial::from(&refusal(PermissionKind::Bash, "rm -rf build", None));
        let encoded = serde_json::to_string(&lead).expect("serializes");
        assert_eq!(
            encoded,
            r#"{"tool_name":"bash","tool_use_id":"call_7","tool_input":{"command":"rm -rf build"}}"#
        );
        let sub = Denial::from(&refusal(
            PermissionKind::Bash,
            "rm -rf build",
            Some("explore"),
        ));
        let value = serde_json::to_value(&sub).expect("serializes");
        assert_eq!(value["agent"], "explore");
        for (kind, label) in [
            (PermissionKind::Session, "session"),
            (PermissionKind::Write, "write"),
            (PermissionKind::Edit, "edit"),
            (PermissionKind::Bash, "bash"),
        ] {
            let denial = Denial::from(&refusal(kind, "rm -rf build", None));
            assert_eq!(denial.kind, label);
            assert_eq!(denial.target, "rm -rf build");
        }
    }

    #[test]
    fn a_denial_with_non_object_input_reports_an_empty_object() {
        for input in ["not json", "[1, 2]", "\"rm\"", ""] {
            let mut refused = refusal(PermissionKind::Bash, "rm", None);
            refused.tool_input = input.to_string();
            let denial = serde_json::to_value(Denial::from(&refused)).expect("serializes");
            assert_eq!(denial["tool_input"], serde_json::json!({}), "{input:?}");
        }
    }

    #[test]
    fn compact_json_removes_only_inter_token_whitespace() {
        assert_eq!(
            compact_json("{\n  \"a\": [1, 2],\n  \"b\": \"x  y\\n\\\"z\"\n}").as_deref(),
            Some(r#"{"a":[1,2],"b":"x  y\n\"z"}"#)
        );
        assert_eq!(compact_json("not json"), None);
        assert_eq!(compact_json(""), None);
    }

    #[test]
    fn truncation_counts_display_columns() {
        assert_eq!(truncate_cols("short", 10), "short");
        assert_eq!(truncate_cols("exactly10!", 10), "exactly10!");
        assert_eq!(truncate_cols("eleven columns", 10), "eleven co…");
        assert_eq!(truncate_cols("漢字漢字漢字", 9), "漢字漢字…");
        assert_eq!(display_cols(&truncate_cols("漢字漢字漢字", 9)), 9);
    }
}
