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
        for format in Self::ALL {
            if format.label() == value {
                return Some(format);
            }
        }
        None
    }
}

// ===== prompt：参数、stdin，或两者 =====

/// 与 prompt 参数**并列**给出的 socket 最多沉默多久，超了就不等它继续跑：
/// 父进程握着它却一个字不写——Node 的 `exec`，也就是 n8n 的命令节点——否则
/// 会永远卡住这次运行，codex 当年就是这样挂死的。期间只要有动静——数据或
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
        // `-` 是明确的要求，`cat` 的规矩：一直打到 Ctrl+D。
        StdinKind::Terminal if asked_for => StdinRead::ToEnd,
        StdinKind::Terminal => StdinRead::Skip,
        StdinKind::File => StdinRead::ToEnd,
        // 管道随写入者结束：慢慢等，不会丢东西。
        StdinKind::Pipe => StdinRead::ToEndNoting(STDIN_NOTE_AFTER),
        StdinKind::Stream if names_stdin => StdinRead::ToEndNoting(STDIN_NOTE_AFTER),
        StdinKind::Stream => StdinRead::IfActiveWithin(STDIN_WAIT),
    }
}

/// stdin 读进来的东西，已解码成文本（[`decode_stdin`]）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StdinText {
    pub text: String,
    /// 是否有非 UTF-8 字节被替换成了 `U+FFFD`。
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
/// （或参数是 `-`）时只有 stdin；两者都有时照 codex 的拼法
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
fn silent_hook(item: &HistoryItem) -> bool {
    matches!(item, HistoryItem::HookNote(note) if note.text.is_empty())
}

/// `item` 能否跟在一轮答案后面而不算答案的一部分——回合自己的摘要、一次
/// 压缩、回合末尾定案的通知、钩子的单元格、一段思考——那样答案仍是它前面
/// 的东西。
fn trails_an_answer(item: &HistoryItem) -> bool {
    match item {
        HistoryItem::Summary(_)
        | HistoryItem::Compaction(_)
        | HistoryItem::Background(_)
        | HistoryItem::AgentNotice(_)
        | HistoryItem::Reasoning(_) => true,
        // 没有正文的钩子单元格不算；模型读到了正文的那条是独立的一轮
        // （Stop 钩子换来的续聊）。
        HistoryItem::HookNote(_) => silent_hook(item),
        HistoryItem::Message(_)
        | HistoryItem::Tool(_)
        | HistoryItem::TaskCall(_)
        | HistoryItem::AgentGroup(_) => false,
    }
}

/// `item` 能否坐在同一段答案的**中间**：模型回复到一半的思考、没有正文的
/// 钩子单元格。
fn within_an_answer(item: &HistoryItem) -> bool {
    matches!(item, HistoryItem::Reasoning(_)) || silent_hook(item)
}

/// 最后一轮既没完成也没失败时，运行报的失败原因。
const UNFINISHED: &str = "the run ended before its turn did";

/// 这次运行的答案：它最后一条回复——最后一处“不是回复”之后的所有助手
/// 消息，空行相连；能跟在答案后面的东西（回合摘要、末尾定案的通知）直接
/// 看过去。`run` 是本次运行新增的历史，所以续聊带进来的旧回复不会被误认
/// 成它。最后一轮没给答案时是 `None`——它失败了，或者从没回答。
#[must_use]
pub fn final_answer(run: &[HistoryItem]) -> Option<String> {
    let mut end = run.len();
    while end > 0 && trails_an_answer(&run[end - 1]) {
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
            item if within_an_answer(item) => {}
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
    /// 最后一轮完成了。
    Success,
    /// 最后一轮失败了：provider，或拦下 prompt 的钩子。
    Failed(String),
    /// 模型还没做完，`--max-turns` 就用完了。
    MaxTurns(String),
    /// 信号打断了运行（信号编号）。
    Interrupted(i32),
}

impl RunOutcome {
    /// 运行历史说它怎么结束的：最后一轮的摘要表示完成，它的错误通知表示
    /// 失败；若耗尽的是 `--max-turns` 预算，则记作 `MaxTurns`。轮次两种
    /// 都没落定的运行，算失败。
    #[must_use]
    pub fn of(run: &[HistoryItem], budget_spent: bool) -> Self {
        // 最新一条说明“这一轮怎么结束”的记录：摘要，或失败、prompt 被拦、
        // 中断留下的红色通知。
        let ended = run.iter().rev().find_map(|item| match item {
            HistoryItem::Summary(_) => Some(Ok(())),
            HistoryItem::Message(message) if message.role == Role::Error => {
                Some(Err(message.text.clone()))
            }
            _ => None,
        });
        match ended {
            Some(Ok(())) => Self::Success,
            Some(Err(message)) if budget_spent => Self::MaxTurns(message),
            Some(Err(message)) => Self::Failed(message),
            None => Self::Failed(UNFINISHED.to_string()),
        }
    }

    /// 进程的退出状态：完成 `0`，失败 `1`，被打断 `128 + 信号`。
    #[must_use]
    pub const fn exit_code(&self) -> i32 {
        match self {
            Self::Success => 0,
            Self::Failed(_) | Self::MaxTurns(_) => 1,
            Self::Interrupted(signal) => 128 + *signal,
        }
    }

    /// 结果对象的 `subtype`——Claude Code 的词汇。
    #[must_use]
    pub const fn subtype(&self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Failed(_) => "error_during_execution",
            Self::MaxTurns(_) => "error_max_turns",
            Self::Interrupted(_) => "error_interrupted",
        }
    }

    /// 失败的消息，运行有得给的时候。
    #[must_use]
    pub fn error(&self) -> Option<&str> {
        match self {
            Self::Success => None,
            Self::Failed(message) | Self::MaxTurns(message) => Some(message),
            Self::Interrupted(2) => Some("interrupted by SIGINT"),
            Self::Interrupted(15) => Some("interrupted by SIGTERM"),
            Self::Interrupted(1) => Some("interrupted by SIGHUP"),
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
    out.push(Emit::Stdout(event_line(&JsonEvent::Result(ResultBody {
        subtype: RunOutcome::Failed(String::new()).subtype(),
        is_error: true,
        result: "",
        error: Some(error),
        session_id: None,
        model: None,
        num_turns: 0,
        duration_ms: millis(duration),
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
/// 的一条，字段照 Claude Code：模型怎么叫的这个工具、调用 id、它的输入。
/// `agent` 补上发问的子代理类型；主代理自己的调用没有。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Denial {
    pub tool_name: String,
    pub tool_use_id: String,
    /// 调用的参数，压成一个 JSON 对象——模型给的不是对象时就是 `{}`。
    #[serde(serialize_with = "raw_json")]
    pub tool_input: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// 收尾警告里怎么称呼它：`write`、`edit`、`bash` 或 `session`。
    #[serde(skip)]
    pub kind: &'static str,
    /// 文件、命令、会话。
    #[serde(skip)]
    pub target: String,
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
    format: OutputFormat,
    /// `--verbose`：任何格式下都往 stderr 写步骤日志。
    verbose: bool,
    /// 下一个条目的编号——`item_N`，按进程计数（codex 的 id 规则）。
    next_item: u64,
    /// 已宣告开始、结果尚未定案的主代理工具调用——同一时刻只有一个，因为
    /// 它的调用是依次跑的。
    open_tool: Option<OpenTool>,
    /// 文本日志的答案候选：最后一处“不是回复”之后的回复。一旦有东西证明
    /// 它们不是答案，就作为旁白打出来——若它们确实是答案，就永远不打
    /// （[`final_answer`]）。
    held: Vec<String>,
    /// `held` 之后是否定案了只能跟在答案后面的东西（回合摘要、通知）——
    /// 此后再来一条回复就另起候选，同时证明 `held` 是旁白。
    held_closed: bool,
    /// `held` 之后定案的东西的日志行，跟着 `held` 一起等，好让日志保持运行
    /// 的顺序。
    after: Vec<String>,
}

/// 一次已开始的工具调用，留到它的记录定案。
#[derive(Debug)]
struct OpenTool {
    id: String,
    name: String,
    args: String,
    arguments: Option<String>,
}

/// 日志行里调用摘要最多多少列，超出加 `…`。
const LOG_ARGS_MAX_COLS: usize = 100;

/// 日志行里输出的第一行最多多少列，超出加 `…`。
const LOG_LINE_MAX_COLS: usize = 120;

/// 收尾警告里一个拒绝目标最多多少列。
const LOG_TARGET_MAX_COLS: usize = 60;

/// 收尾警告在 `…` 之前点名几条拒绝。
const LOG_DENIALS_NAMED: usize = 3;

/// 运行在某个调用底下停住时，流里给它的输出文本。
const INTERRUPTED_OUTPUT: &str = "Interrupted";

impl Reporter {
    /// 按 `format` 写行的报告器；`verbose` 把每一步记到 stderr（`--verbose`）
    /// ——不开时 stderr 只说出了问题或需要留意的事。
    #[must_use]
    pub fn new(format: OutputFormat, verbose: bool) -> Self {
        Self {
            format,
            verbose,
            ..Self::default()
        }
    }

    /// 运行开始了：日志抬头，流里的 `session.started`。
    pub fn start(&mut self, start: &RunStart<'_>) -> Vec<Emit> {
        let mut out = Vec::new();
        if self.verbose {
            out.push(Emit::Stderr(header_line(start)));
        }
        if self.format == OutputFormat::StreamJson {
            out.push(Emit::Stdout(event_line(&JsonEvent::SessionStarted {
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
        let open = OpenTool {
            id: self.next_id(),
            name: name.to_string(),
            args: args.to_string(),
            arguments: arguments.map(str::to_string),
        };
        let mut out = Vec::new();
        if self.verbose {
            // 调用紧随其后：之前压着的回复是旁白。
            out.extend(self.flush_held());
            out.push(Emit::Stderr(tool_header(name, args)));
        }
        if self.format == OutputFormat::StreamJson {
            out.push(Emit::Stdout(event_line(&JsonEvent::ItemStarted {
                item: ItemEnvelope {
                    id: &open.id,
                    body: tool_call_body(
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
        self.open_tool = Some(open);
        out
    }

    /// 自上次调用以来会话定案的历史——不会再被收回的部分。
    pub fn settled(&mut self, items: &[HistoryItem]) -> Vec<Emit> {
        let mut out = Vec::new();
        for item in items {
            // 这条记录定案的主代理调用，若它的开始宣告过——那时日志点过名，
            // 流里开过条目。
            let announced = if matches!(item, HistoryItem::Tool(_)) {
                self.open_tool.take()
            } else {
                None
            };
            if self.verbose {
                self.log_item(item, announced.is_some(), &mut out);
            }
            if self.format == OutputFormat::StreamJson {
                self.stream_item(item, announced.map(|open| open.id), &mut out);
            }
        }
        out
    }

    /// 一次请求失败、正在重发——步骤日志的消息：重试成功不需要任何人做
    /// 什么，重试失败会带着错误结束运行。
    pub fn retrying(&mut self, attempt: u32, max: u32) -> Vec<Emit> {
        if !self.verbose {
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
        let open = self.open_tool.take();
        let success = *end.outcome == RunOutcome::Success;
        if self.verbose {
            if open.is_some() {
                out.push(Emit::Stderr(format!(
                    "  ⎿ {}",
                    INTERRUPTED_OUTPUT.to_lowercase()
                )));
            }
            // 没成功的运行不打印答案，所以日志压着的东西终究是旁白。
            if success {
                out.extend(self.after.drain(..).map(Emit::Stderr));
                self.held.clear();
            } else {
                out.extend(self.flush_held());
            }
        }
        out.extend(left_behind(end));
        if self.verbose {
            out.push(Emit::Stderr(footer_line(end)));
        } else if let Some(error) = end.outcome.error() {
            // 安静模式下，出了错的运行仍然要说哪里错了。
            out.push(warning(error));
        }
        match self.format {
            OutputFormat::Text => {
                if success && let Some(answer) = end.answer {
                    out.push(Emit::Stdout(answer.to_string()));
                }
            }
            OutputFormat::Json => out.push(Emit::Stdout(result_line(end))),
            OutputFormat::StreamJson => {
                if let Some(open) = open {
                    out.push(Emit::Stdout(event_line(&JsonEvent::ItemCompleted {
                        item: ItemEnvelope {
                            id: &open.id,
                            body: tool_call_body(
                                &open.name,
                                &open.args,
                                open.arguments.as_deref(),
                                "failed",
                                Some(INTERRUPTED_OUTPUT),
                                None,
                            ),
                        },
                    })));
                }
                out.push(Emit::Stdout(result_line(end)));
            }
        }
        out
    }

    fn next_id(&mut self) -> String {
        let id = format!("item_{}", self.next_item);
        self.next_item += 1;
        id
    }

    /// 把压着的回复当旁白放出来，再放它们之后定案的行——保持日志顺序——
    /// 然后另起一个候选。
    fn flush_held(&mut self) -> Vec<Emit> {
        self.held_closed = false;
        self.held
            .drain(..)
            .chain(self.after.drain(..))
            .map(Emit::Stderr)
            .collect()
    }

    /// 把一条定案的历史记进步骤日志；`announced` 表示它定案的那个调用开始
    /// 时已经点过名。
    fn log_item(&mut self, item: &HistoryItem, announced: bool, out: &mut Vec<Emit>) {
        match item {
            HistoryItem::Message(message) if message.role == Role::Assistant => {
                let text = message.text.trim();
                if text.is_empty() {
                    return;
                }
                if self.held_closed {
                    out.extend(self.flush_held());
                }
                self.held.push(text.to_string());
            }
            item if within_an_answer(item) => {}
            item if trails_an_answer(item) => {
                let line = trailing_line(item);
                if self.held.is_empty() {
                    out.extend(line.map(Emit::Stderr));
                } else {
                    self.held_closed = true;
                    self.after.extend(line);
                }
            }
            item => {
                out.extend(self.flush_held());
                out.extend(
                    Self::item_lines(item, announced)
                        .into_iter()
                        .map(Emit::Stderr),
                );
            }
        }
    }

    /// 既不是回复、也不是“可跟在答案后”的条目，它的日志行。
    fn item_lines(item: &HistoryItem, announced: bool) -> Vec<String> {
        match item {
            HistoryItem::Tool(call) => {
                let mut lines = Vec::new();
                if !announced {
                    lines.push(tool_header(&call.name, &call.args));
                }
                lines.push(tool_result_line(call));
                lines
            }
            HistoryItem::TaskCall(record) => {
                let first = first_line(&record.output).unwrap_or_default();
                let status = if record.ok {
                    first
                } else {
                    format!("failed: {first}")
                };
                vec![
                    tool_header(&record.name, &record.args),
                    format!("  ⎿ {status}"),
                ]
            }
            HistoryItem::AgentGroup(group) => group
                .agents
                .iter()
                .flat_map(|agent| {
                    [
                        format!("● Agent({})", cut(&agent.description, LOG_ARGS_MAX_COLS)),
                        format!("  ⎿ {}", agent_status_text(agent)),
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
            | HistoryItem::Compaction(_) => trailing_line(item).into_iter().collect(),
        }
    }

    /// 把一条定案的历史写进事件流；`announced` 是调用开始时开过的条目 id。
    fn stream_item(&mut self, item: &HistoryItem, announced: Option<String>, out: &mut Vec<Emit>) {
        let completed = |body: ItemBody<'_>, id: &str| {
            event_line(&JsonEvent::ItemCompleted {
                item: ItemEnvelope { id, body },
            })
        };
        match item {
            HistoryItem::Summary(summary) => {
                out.push(Emit::Stdout(event_line(&JsonEvent::TurnCompleted {
                    duration_ms: summary.secs.saturating_mul(1000),
                    usage: TurnUsage {
                        total_tokens: summary.tokens as u64,
                        cached_input_tokens: summary.cached as u64,
                        cache_write_input_tokens: summary.cache_write as u64,
                    },
                })))
            }
            HistoryItem::Message(message) if message.role == Role::Error => {
                out.push(Emit::Stdout(event_line(&JsonEvent::TurnFailed {
                    error: ErrorBody {
                        message: &message.text,
                    },
                })));
            }
            HistoryItem::Message(message) if message.role == Role::Shell => {}
            HistoryItem::Tool(call) => {
                let id = match announced {
                    Some(id) => id,
                    None => self.next_id(),
                };
                let body = tool_call_body(
                    &call.name,
                    &call.args,
                    call.arguments.as_deref(),
                    tool_status_label(call),
                    Some(call.context_text()),
                    call.approval_note.as_deref(),
                );
                out.push(Emit::Stdout(completed(body, &id)));
            }
            item => {
                if let Some(body) = item_body(item) {
                    let id = self.next_id();
                    out.push(Emit::Stdout(completed(body, &id)));
                }
            }
        }
    }
}

/// 流里工具调用的条目体——开始与定案两处都走它。
fn tool_call_body<'a>(
    name: &'a str,
    summary: &'a str,
    arguments: Option<&'a str>,
    status: &'static str,
    output: Option<&'a str>,
    note: Option<&'a str>,
) -> ItemBody<'a> {
    ItemBody::ToolCall {
        name: wire_name(name),
        summary,
        arguments: arguments.and_then(raw_arguments),
        status,
        output,
        note,
    }
}

/// 工具调用在流里的名字——模型叫它的那个，从会话记录的屏幕标签还原。
fn wire_name(label: &str) -> std::borrow::Cow<'static, str> {
    std::borrow::Cow::Owned(crate::context::wire_tool_name(label))
}

/// 除工具调用、轮次结束和 `!` 命令（返回 `None`）之外一切条目的流条目——
/// 那几种由 [`Reporter::stream_item`] 自己的分支处理。
fn item_body(item: &HistoryItem) -> Option<ItemBody<'_>> {
    Some(match item {
        HistoryItem::Message(message) => match message.role {
            Role::User => ItemBody::UserMessage {
                text: &message.text,
            },
            Role::Assistant => ItemBody::AgentMessage {
                text: &message.text,
            },
            Role::System => ItemBody::Notice {
                text: &message.text,
            },
            Role::Error | Role::Shell => return None,
        },
        HistoryItem::Reasoning(reasoning) => ItemBody::Reasoning {
            text: &reasoning.text,
        },
        HistoryItem::TaskCall(record) => ItemBody::ToolCall {
            name: wire_name(&record.name),
            summary: &record.args,
            arguments: raw_arguments(&record.arguments),
            status: if record.ok { "completed" } else { "failed" },
            output: Some(&record.output),
            note: None,
        },
        HistoryItem::AgentGroup(group) => ItemBody::Subagents {
            background: group.background,
            agents: group
                .agents
                .iter()
                .map(|agent| SubagentItem {
                    id: &agent.id,
                    agent_type: &agent.agent_type,
                    description: &agent.description,
                    status: agent_status_label(agent.status),
                    result: &agent.result,
                    tool_uses: agent.tool_uses,
                    duration_ms: agent.secs.saturating_mul(1000),
                })
                .collect(),
        },
        HistoryItem::Background(notice) => ItemBody::BackgroundNotice {
            shell_id: &notice.id,
            description: &notice.description,
            exit_code: notice.code,
            killed: notice.killed,
            waiting: notice.waiting,
        },
        HistoryItem::AgentNotice(notice) => ItemBody::AgentNotice {
            agent_id: &notice.id,
            description: &notice.description,
            status: agent_status_label(notice.status),
            result: &notice.result,
        },
        HistoryItem::Compaction(compaction) => ItemBody::Compaction {
            auto: compaction.auto,
            before: compaction.before,
            after: compaction.after,
            summary: &compaction.summary,
        },
        HistoryItem::HookNote(note) => ItemBody::Hook {
            label: &note.label,
            text: &note.text,
        },
        HistoryItem::Tool(_) | HistoryItem::Summary(_) => return None,
    })
}

/// 工具调用的 `status`：从未运行的是 `declined`——在闸门被拒，或被钩子、
/// 分类器拦下，它的记录里装着模型读到的文本而不是输出。
fn tool_status_label(call: &zeroth_model::tools::ToolCall) -> &'static str {
    use zeroth_model::tools::ToolStatus;
    match call.status {
        ToolStatus::Failed if call.context_output.is_some() => "declined",
        ToolStatus::Failed => "failed",
        ToolStatus::Backgrounded => "background",
        ToolStatus::Ok | ToolStatus::Running | ToolStatus::Waiting => "completed",
    }
}

fn agent_status_label(status: crate::agents::AgentStatus) -> &'static str {
    use crate::agents::AgentStatus;
    match status {
        AgentStatus::Pending => "pending",
        AgentStatus::Running => "running",
        AgentStatus::Done => "completed",
        AgentStatus::Failed => "failed",
        AgentStatus::Interrupted => "interrupted",
    }
}

/// 一组定案之后，某个子代理在日志里的 `⎿` 文本。
fn agent_status_text(agent: &zeroth_model::types::AgentGroupEntry) -> String {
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
        AgentStatus::Failed => match first_line(&agent.result) {
            Some(line) => format!("failed: {line}"),
            None => "failed".to_string(),
        },
        AgentStatus::Interrupted => "interrupted".to_string(),
        AgentStatus::Pending | AgentStatus::Running => "running in the background".to_string(),
    }
}

/// 能跟在答案后面的东西的日志行——日志不写的那些（回合摘要、思考、没有
/// 正文的钩子单元格）是 `None`。
fn trailing_line(item: &HistoryItem) -> Option<String> {
    match item {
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
            Some(format!(
                "● Background command \"{}\" {outcome}",
                cut(&notice.description, LOG_ARGS_MAX_COLS)
            ))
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
            Some(format!(
                "● Agent \"{}\" {outcome}",
                cut(&notice.description, LOG_ARGS_MAX_COLS)
            ))
        }
        HistoryItem::Compaction(compaction) => {
            let tokens = |count: u64| {
                crate::ui::format_token_count(usize::try_from(count).unwrap_or(usize::MAX))
            };
            Some(format!(
                "● Context compacted · {} → {} tokens",
                tokens(compaction.before),
                tokens(compaction.after)
            ))
        }
        _ => None,
    }
}

/// 日志第一行：在跑什么、在哪、用什么模型。
fn header_line(start: &RunStart<'_>) -> String {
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

/// `● Bash(cargo test)`——TUI 单元格的表头，压成一行，按日志宽度截断。
fn tool_header(name: &str, args: &str) -> String {
    let mut lines = args.lines();
    let first = lines.next().unwrap_or_default();
    let summary = cut(first, LOG_ARGS_MAX_COLS);
    let summary = if lines.next().is_some() {
        format!("{summary}…")
    } else {
        summary
    };
    format!("● {}({summary})", crate::llm::tools::display_name(name))
}

/// `  ⎿ exit 0 · 238 lines`——一次调用的结局，压成一行。
fn tool_result_line(call: &zeroth_model::tools::ToolCall) -> String {
    use zeroth_model::tools::ToolStatus;
    let text = if call.status == ToolStatus::Backgrounded {
        "running in the background".to_string()
    } else if call.status == ToolStatus::Failed && call.context_output.is_some() {
        first_line(&call.output).unwrap_or_else(|| "not run".to_string())
    } else if call.status == ToolStatus::Ok
        && call.name.eq_ignore_ascii_case("read")
        && !call.output.starts_with("Read ")
    {
        // 文件读取的输出就是编号正文：说它读了多少，单元格自己的角落也
        // 是这样合成的（图片读取自报家门）。
        match call.output.lines().count() {
            1 => "read 1 line".to_string(),
            lines => format!("read {lines} lines"),
        }
    } else {
        match exit_frame(&call.output) {
            Some((code, 0)) => format!("exit {code} · no output"),
            Some((code, 1)) => format!("exit {code} · 1 line"),
            Some((code, lines)) => format!("exit {code} · {lines} lines"),
            None => {
                let first = first_line(&call.output).unwrap_or_else(|| "(no output)".to_string());
                if call.status == ToolStatus::Failed {
                    format!("failed: {first}")
                } else {
                    first
                }
            }
        }
    };
    format!("  ⎿ {text}")
}

/// 命令的 `Exit code: N` 外框（`llm::exec`），以及它后面跟了几行输出。
fn exit_frame(output: &str) -> Option<(i64, usize)> {
    let (first, rest) = output.split_once('\n').unwrap_or((output, ""));
    let code = first.strip_prefix("Exit code: ")?.trim().parse().ok()?;
    Some((code, rest.lines().count()))
}

/// `text` 里第一条有内容的行，去掉两端空白并按日志宽度截断。
fn first_line(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
    Some(cut(line, LOG_LINE_MAX_COLS))
}

/// `s` 在终端里的显示宽度——这里所有宽度计算都走它，绝不用
/// `chars().count()`，CJK 与 emoji 才量得准。
fn cols(s: &str) -> usize {
    use unicode_width::UnicodeWidthStr;
    s.width()
}

/// 把 `text` 截到 `max` 个显示列，截断处用一列宽的 `…` 收尾。
fn cut(text: &str, max: usize) -> String {
    use unicode_width::UnicodeWidthChar;
    if cols(text) <= max {
        return text.to_string();
    }
    let mut out = String::new();
    let mut used = 0;
    for ch in text.chars() {
        let width = ch.width().unwrap_or(0);
        // 给 `…` 留一列。
        if used + width + 1 > max {
            break;
        }
        used += width;
        out.push(ch);
    }
    out.push('…');
    out
}

/// 一次运行的结束在任何格式下都欠 stderr 的警告：没人能批的调用，被停掉的
/// 后台命令与代理。
fn left_behind(end: &RunEnd<'_>) -> Vec<Emit> {
    let mut out = Vec::new();
    out.extend(denials_warning(end.denials));
    out.extend(stopped_warning(
        &end.stopped_shells,
        "background command",
        None,
    ));
    out.extend(stopped_warning(
        &end.stopped_agents,
        "background agent",
        Some(AGENT_WAIT_ENV),
    ));
    out
}

/// 无人可批的调用的收尾警告：先点名前 [`LOG_DENIALS_NAMED`] 条，多了补
/// `…`。
fn denials_warning(denials: &[Denial]) -> Option<Emit> {
    if denials.is_empty() {
        return None;
    }
    let mut named: Vec<String> = denials
        .iter()
        .take(LOG_DENIALS_NAMED)
        .map(|denial| {
            format!(
                "{} {}",
                denial.kind,
                cut(&denial.target, LOG_TARGET_MAX_COLS)
            )
        })
        .collect();
    if denials.len() > LOG_DENIALS_NAMED {
        named.push("…".to_string());
    }
    let n = denials.len();
    let plural = if n == 1 { "" } else { "s" };
    Some(warning(&format!(
        "{n} tool call{plural} needed approval and did not run: {} (--permission-mode decides \
         what runs unasked)",
        named.join(", ")
    )))
}

/// 被停掉的后台命令/代理的收尾警告；`wait_env` 给出时补一句怎么调等待时长。
fn stopped_warning(items: &[String], what: &str, wait_env: Option<&str>) -> Option<Emit> {
    if items.is_empty() {
        return None;
    }
    let n = items.len();
    let plural = if n == 1 { "" } else { "s" };
    let listed = items
        .iter()
        .map(|item| cut(item, LOG_TARGET_MAX_COLS))
        .collect::<Vec<_>>()
        .join(", ");
    let tail = match wait_env {
        Some(var) => format!(" ({var} sets how long a run waits for them)"),
        None => String::new(),
    };
    Some(warning(&format!(
        "stopped {n} {what}{plural} still running: {listed}{tail}"
    )))
}

/// 日志最后一行：怎么结束的、花了多久、用了多少。
fn footer_line(end: &RunEnd<'_>) -> String {
    let verb = match end.outcome {
        RunOutcome::Success => "Done in",
        RunOutcome::Failed(_) => "Failed after",
        RunOutcome::MaxTurns(_) => "Stopped by --max-turns after",
        RunOutcome::Interrupted(_) => "Interrupted after",
    };
    let mut line = format!(
        "{verb} {}",
        zeroth_model::types::format_elapsed(end.duration.as_secs())
    );
    if end.num_turns > 0 {
        let plural = if end.num_turns == 1 { "y" } else { "ies" };
        line.push_str(&format!(" · {} model repl{plural}", end.num_turns));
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
            line.push_str(&format!(
                " ({} cached)",
                count(end.usage.cached_input_tokens)
            ));
        }
    }
    line
}

/// 毫秒数，超出 `u64` 时饱和。
fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// `result` 对象——`json` 格式的全部输出，也是流的最后一行。
fn result_line(end: &RunEnd<'_>) -> String {
    let answer = match end.outcome {
        RunOutcome::Success => end.answer.unwrap_or_default(),
        _ => "",
    };
    event_line(&JsonEvent::Result(ResultBody {
        subtype: end.outcome.subtype(),
        is_error: *end.outcome != RunOutcome::Success,
        result: answer,
        error: end.outcome.error(),
        session_id: end.session_id,
        model: Some(end.model),
        num_turns: end.num_turns,
        duration_ms: millis(end.duration),
        usage: end.usage,
        permission_denials: end.denials,
    }))
}

/// 一个事件作为它的 JSON 行。序列化这些形状不会失败；真失败了也仍是一行，
/// codex 的规矩。
fn event_line(event: &JsonEvent<'_>) -> String {
    serde_json::to_string(event).unwrap_or_else(|err| {
        format!("{{\"type\":\"error\",\"message\":\"failed to serialize an event: {err}\"}}")
    })
}

/// 调用的逐字参数作为可内嵌的 JSON 值，压成一行（[`compact_json`]）；不是
/// JSON 时是 `None`。
fn raw_arguments(arguments: &str) -> Option<Box<serde_json::value::RawValue>> {
    let compact = compact_json(arguments)?;
    serde_json::value::RawValue::from_string(compact).ok()
}

/// 把一份 JSON 文档压成一行——token 之间的空白去掉，字符串逐字节保留——
/// 无论模型发来什么，工具调用的参数都能嵌进单行事件。`raw` 不是 JSON 时
/// 是 `None`。
#[must_use]
pub fn compact_json(raw: &str) -> Option<String> {
    // 先校验、不建树：借用的 raw value 只是把文本扫一遍。
    serde_json::from_str::<&serde_json::value::RawValue>(raw).ok()?;
    let mut out = String::with_capacity(raw.len());
    let mut in_string = false;
    let mut escaped = false;
    for ch in raw.chars() {
        if in_string {
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
        } else if ch == '"' {
            in_string = true;
            out.push(ch);
        } else if !ch.is_whitespace() {
            out.push(ch);
        }
    }
    Some(out)
}

// ----- JSON 形状 -----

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
    #[serde(rename = "item.started")]
    ItemStarted { item: ItemEnvelope<'a> },
    #[serde(rename = "item.completed")]
    ItemCompleted { item: ItemEnvelope<'a> },
    #[serde(rename = "turn.completed")]
    TurnCompleted { duration_ms: u64, usage: TurnUsage },
    #[serde(rename = "turn.failed")]
    TurnFailed { error: ErrorBody<'a> },
    #[serde(rename = "result")]
    Result(ResultBody<'a>),
}

#[derive(serde::Serialize)]
struct ItemEnvelope<'a> {
    id: &'a str,
    #[serde(flatten)]
    body: ItemBody<'a>,
}

#[derive(serde::Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ItemBody<'a> {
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
        /// 模型叫的那个工具（`bash`、`web_search`）——绝不是屏幕上的标签。
        name: std::borrow::Cow<'a, str>,
        summary: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        arguments: Option<Box<serde_json::value::RawValue>>,
        status: &'static str,
        #[serde(skip_serializing_if = "Option::is_none")]
        output: Option<&'a str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        note: Option<&'a str>,
    },
    Subagents {
        background: bool,
        agents: Vec<SubagentItem<'a>>,
    },
    // 绝不能有名为 `id` 的字段：信封展平进来的 `id` 是条目自己的，再来一个
    // 就是重复键（codex 的 `web_search`）。
    BackgroundNotice {
        shell_id: &'a str,
        description: &'a str,
        exit_code: Option<i32>,
        killed: bool,
        waiting: bool,
    },
    AgentNotice {
        agent_id: &'a str,
        description: &'a str,
        status: &'static str,
        result: &'a str,
    },
    Compaction {
        auto: bool,
        before: u64,
        after: u64,
        summary: &'a str,
    },
    Hook {
        label: &'a str,
        text: &'a str,
    },
    Notice {
        text: &'a str,
    },
}

#[derive(serde::Serialize)]
struct SubagentItem<'a> {
    id: &'a str,
    #[serde(rename = "type")]
    agent_type: &'a str,
    description: &'a str,
    status: &'static str,
    result: &'a str,
    tool_uses: usize,
    duration_ms: u64,
}

#[derive(serde::Serialize)]
struct TurnUsage {
    total_tokens: u64,
    cached_input_tokens: u64,
    cache_write_input_tokens: u64,
}

#[derive(serde::Serialize)]
struct ErrorBody<'a> {
    message: &'a str,
}

#[derive(serde::Serialize)]
struct ResultBody<'a> {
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
    fn every_format_parses_back_from_its_own_label() {
        for format in OutputFormat::ALL {
            assert_eq!(OutputFormat::parse(format.label()), Some(format));
        }
    }

    #[test]
    fn a_format_label_is_exact() {
        // 拼错是用法错误，报错时列出可选值，绝不靠猜。
        for wrong in ["", "JSON", "jsonl", "stream_json", "streamjson", " text"] {
            assert_eq!(OutputFormat::parse(wrong), None, "{wrong:?}");
        }
    }

    // ===== prompt =====

    #[test]
    fn a_terminal_is_never_read_unless_dash_asks_for_it() {
        assert_eq!(
            stdin_read(Some("fix it"), StdinKind::Terminal),
            StdinRead::Skip
        );
        assert_eq!(stdin_read(None, StdinKind::Terminal), StdinRead::Skip);
        // `-` 是明确的要求：`cat` 的规矩，一直打到 Ctrl+D。
        assert_eq!(stdin_read(Some("-"), StdinKind::Terminal), StdinRead::ToEnd);
    }

    #[test]
    fn a_file_is_read_whole_whatever_the_argument() {
        for arg in [Some("summarize"), None, Some("-")] {
            assert_eq!(
                stdin_read(arg, StdinKind::File),
                StdinRead::ToEnd,
                "{arg:?}"
            );
        }
    }

    #[test]
    fn a_pipe_is_read_to_its_end_whatever_the_argument() {
        // shell 的 `|` 随写入者结束：前面那条命令多慢都不丢东西；管道过了
        // 好一阵还开着，会在 stderr 上说一声。
        for arg in [Some("summarize this"), None, Some("-")] {
            assert_eq!(
                stdin_read(arg, StdinKind::Pipe),
                StdinRead::ToEndNoting(STDIN_NOTE_AFTER),
                "{arg:?}"
            );
        }
    }

    #[test]
    fn a_stream_beside_an_argument_is_read_only_if_it_says_something_in_time() {
        // socket——Node 给它启动的命令配的那个（n8n 就是）——可能被一个从不
        // 写字的父进程一直握着。
        assert_eq!(
            stdin_read(Some("review this diff"), StdinKind::Stream),
            StdinRead::IfActiveWithin(STDIN_WAIT)
        );
        // 没有参数时流本身就是 prompt：读到末尾。
        for arg in [None, Some("-")] {
            assert_eq!(
                stdin_read(arg, StdinKind::Stream),
                StdinRead::ToEndNoting(STDIN_NOTE_AFTER),
                "{arg:?}"
            );
        }
    }

    #[test]
    fn stdin_decodes_as_utf8_without_its_byte_order_mark() {
        let plain = decode_stdin(b"plain\n".to_vec());
        assert_eq!((plain.text.as_str(), plain.replaced), ("plain\n", false));
        let bom = decode_stdin("\u{feff}caf\u{e9}".as_bytes().to_vec());
        assert_eq!((bom.text.as_str(), bom.replaced), ("caf\u{e9}", false));
    }

    #[test]
    fn stdin_that_is_not_all_utf8_keeps_what_is_and_says_so() {
        // 混进一个坏字节的日志仍然值得读。
        let mixed = decode_stdin(b"\xef\xbb\xbfok\xffno\n".to_vec());
        assert_eq!(mixed.text, "ok\u{fffd}no\n");
        assert!(mixed.replaced);
    }

    #[test]
    fn the_argument_alone_is_the_prompt() {
        assert_eq!(
            combine_prompt(Some("fix it"), None).as_deref(),
            Some("fix it")
        );
        // 空白输入什么也不加。
        assert_eq!(
            combine_prompt(Some("fix it"), Some(" \n\t\n")).as_deref(),
            Some("fix it")
        );
    }

    #[test]
    fn stdin_beside_an_argument_rides_in_a_tagged_block() {
        assert_eq!(
            combine_prompt(Some("Review this diff"), Some("+a\n-b\n")).as_deref(),
            Some("Review this diff\n\n<stdin>\n+a\n-b\n</stdin>")
        );
        // 末尾没有换行的输入也会自己占一行收尾。
        assert_eq!(
            combine_prompt(Some("Explain"), Some("x = 1")).as_deref(),
            Some("Explain\n\n<stdin>\nx = 1\n</stdin>")
        );
    }

    #[test]
    fn without_an_argument_stdin_is_the_prompt() {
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
    fn nothing_to_answer_is_none() {
        assert_eq!(combine_prompt(None, None), None);
        assert_eq!(combine_prompt(None, Some("  \n")), None);
        assert_eq!(combine_prompt(Some(STDIN_ARG), None), None);
        assert_eq!(combine_prompt(Some(STDIN_ARG), Some("")), None);
    }

    // ===== 答案与结局 =====

    use zeroth_model::status::TurnSummary;
    use zeroth_model::tools::{ToolCall, ToolStatus};
    use zeroth_model::types::{BackgroundNotice, Compaction, HookNote, Message, Reasoning};

    fn msg(role: Role, text: &str) -> HistoryItem {
        HistoryItem::Message(Message {
            role,
            text: text.to_string(),
            timestamp: String::new(),
            images: Vec::new(),
        })
    }

    fn user(text: &str) -> HistoryItem {
        msg(Role::User, text)
    }

    fn reply(text: &str) -> HistoryItem {
        msg(Role::Assistant, text)
    }

    fn failure(text: &str) -> HistoryItem {
        msg(Role::Error, text)
    }

    fn call(name: &str, status: ToolStatus, output: &str) -> HistoryItem {
        HistoryItem::Tool(ToolCall {
            name: name.to_string(),
            args: "cargo test".to_string(),
            status,
            output: output.to_string(),
            timestamp: String::new(),
            shell: false,
            truncated: false,
            context_output: None,
            approval_note: None,
            arguments: None,
            batch: None,
            call_id: None,
            position: None,
            run: crate::stream::ToolRun::default(),
        })
    }

    fn turn_summary(secs: u64) -> HistoryItem {
        HistoryItem::Summary(TurnSummary {
            verb: "Worked",
            secs,
            timestamp: String::new(),
            shells: 0,
            tokens: 0,
            estimated: 0,
            cached: 0,
            cache_write: 0,
        })
    }

    fn thinking() -> HistoryItem {
        HistoryItem::Reasoning(Reasoning {
            text: "think".to_string(),
            secs: 1,
            tokens: 3,
            timestamp: String::new(),
        })
    }

    fn hook_note(text: &str) -> HistoryItem {
        HistoryItem::HookNote(HookNote {
            label: "Stop hook".to_string(),
            text: text.to_string(),
            report: None,
            timestamp: String::new(),
        })
    }

    fn bg_notice() -> HistoryItem {
        HistoryItem::Background(BackgroundNotice {
            description: "npm test".to_string(),
            id: "b1".to_string(),
            code: Some(0),
            killed: false,
            output_tail: String::new(),
            origin: None,
            waiting: false,
            timestamp: String::new(),
        })
    }

    fn compact_note() -> HistoryItem {
        HistoryItem::Compaction(Compaction {
            summary: "so far".to_string(),
            timestamp: String::new(),
            before: 9000,
            after: 900,
            auto: true,
            secs: 4,
        })
    }

    #[test]
    fn the_answer_is_the_last_reply() {
        let run = [user("fix it"), reply("Fixed."), turn_summary(3)];
        assert_eq!(final_answer(&run).as_deref(), Some("Fixed."));
    }

    #[test]
    fn narration_before_a_tool_call_is_not_the_answer() {
        let run = [
            user("fix it"),
            reply("Running the tests first."),
            call("bash", ToolStatus::Ok, "Exit code: 0"),
            reply("All green."),
            turn_summary(9),
        ];
        assert_eq!(final_answer(&run).as_deref(), Some("All green."));
    }

    #[test]
    fn a_reply_split_by_a_thought_is_one_answer() {
        let run = [
            user("q"),
            reply("First half."),
            thinking(),
            reply("Second."),
            turn_summary(2),
        ];
        assert_eq!(
            final_answer(&run).as_deref(),
            Some("First half.\n\nSecond.")
        );
    }

    #[test]
    fn what_settles_after_an_answer_is_looked_past() {
        let run = [
            user("q"),
            reply("Answer."),
            bg_notice(),
            hook_note(""),
            turn_summary(2),
            compact_note(),
        ];
        assert_eq!(final_answer(&run).as_deref(), Some("Answer."));
    }

    #[test]
    fn a_follow_up_turn_answers_for_the_run() {
        // 后台任务的完成另起了一轮：它的回复才是答案，前一轮的是旁白——
        // 两者绝不拼接。
        let run = [
            user("launch the critic"),
            reply("Launched; waiting."),
            bg_notice(),
            turn_summary(2),
            reply("The critic found two bugs."),
            turn_summary(5),
        ];
        assert_eq!(
            final_answer(&run).as_deref(),
            Some("The critic found two bugs.")
        );
    }

    #[test]
    fn a_stop_hook_continuation_answers_with_its_own_reply() {
        let run = [
            user("q"),
            reply("Done?"),
            hook_note("Stop hook feedback: run the tests"),
            reply("Tests pass."),
            turn_summary(4),
        ];
        assert_eq!(final_answer(&run).as_deref(), Some("Tests pass."));
    }

    #[test]
    fn a_failed_turn_has_no_answer() {
        let run = [
            user("q"),
            reply("Partial"),
            failure("request failed: HTTP 500"),
        ];
        assert_eq!(final_answer(&run), None);
        assert_eq!(final_answer(&[user("q")]), None);
        assert_eq!(final_answer(&[]), None);
    }

    #[test]
    fn a_completed_last_turn_is_a_success() {
        let run = [user("q"), reply("A"), turn_summary(1)];
        assert_eq!(RunOutcome::of(&run, false), RunOutcome::Success);
        // 跟在回合末尾的东西不改变它怎么结束的。
        let run = [
            user("q"),
            reply("A"),
            turn_summary(1),
            bg_notice(),
            compact_note(),
        ];
        assert_eq!(RunOutcome::of(&run, false), RunOutcome::Success);
    }

    #[test]
    fn a_failed_last_turn_fails_the_run_with_its_message() {
        let run = [
            user("q"),
            reply("A"),
            turn_summary(1),
            failure("request failed: HTTP 500"),
        ];
        assert_eq!(
            RunOutcome::of(&run, false),
            RunOutcome::Failed("request failed: HTTP 500".to_string())
        );
        // ……预算耗尽时，原因记作上限。
        assert_eq!(
            RunOutcome::of(&run, true),
            RunOutcome::MaxTurns("request failed: HTTP 500".to_string())
        );
    }

    #[test]
    fn a_spent_budget_on_a_completed_run_is_still_a_success() {
        // 最后一条回复正好是预算里的最后一条：模型及时答完了。
        let run = [user("q"), reply("A"), turn_summary(1)];
        assert_eq!(RunOutcome::of(&run, true), RunOutcome::Success);
    }

    #[test]
    fn a_run_whose_turn_never_ended_failed() {
        let outcome = RunOutcome::of(&[user("q"), reply("A")], false);
        assert!(matches!(outcome, RunOutcome::Failed(_)), "{outcome:?}");
        assert!(outcome.error().is_some_and(|e| !e.is_empty()));
    }

    #[test]
    fn each_outcome_has_its_exit_status_and_subtype() {
        let cases = [
            (RunOutcome::Success, 0, "success", None),
            (
                RunOutcome::Failed("boom".into()),
                1,
                "error_during_execution",
                Some("boom"),
            ),
            (
                RunOutcome::MaxTurns("limit".into()),
                1,
                "error_max_turns",
                Some("limit"),
            ),
            (
                RunOutcome::Interrupted(2),
                130,
                "error_interrupted",
                Some("interrupted by SIGINT"),
            ),
            (
                RunOutcome::Interrupted(15),
                143,
                "error_interrupted",
                Some("interrupted by SIGTERM"),
            ),
        ];
        for (outcome, code, subtype, error) in cases {
            assert_eq!(outcome.exit_code(), code, "{outcome:?}");
            assert_eq!(outcome.subtype(), subtype, "{outcome:?}");
            assert_eq!(outcome.error(), error, "{outcome:?}");
        }
    }

    // ===== 报告器 =====

    use crate::agents::AgentStatus;
    use crate::permission::{PermissionKind, PermissionMode, PermissionRequest};
    use zeroth_model::types::{AgentGroup, AgentGroupEntry, AgentNotice};

    fn run_start() -> RunStart<'static> {
        RunStart {
            version: "0.18.0",
            session_id: Some("18a9-1a2b"),
            model: "gpt-5.5",
            cwd: "/home/u/proj",
            cwd_display: "~/proj",
            permission_mode: Some(PermissionMode::Auto),
            resumed: false,
        }
    }

    fn run_end<'a>(outcome: &'a RunOutcome, answer: Option<&'a str>) -> RunEnd<'a> {
        RunEnd {
            outcome,
            answer,
            session_id: Some("18a9-1a2b"),
            model: "gpt-5.5",
            num_turns: 3,
            duration: Duration::from_secs(72),
            usage: RunUsage {
                input_tokens: 40_000,
                output_tokens: 2_000,
                cached_input_tokens: 31_000,
                cache_write_input_tokens: 0,
            },
            denials: &[],
            stopped_shells: &[],
            stopped_agents: &[],
        }
    }

    /// 只看 stderr 的行。
    fn err_lines(emits: &[Emit]) -> Vec<String> {
        emits
            .iter()
            .filter_map(|emit| match emit {
                Emit::Stderr(line) => Some(line.clone()),
                Emit::Stdout(_) => None,
            })
            .collect()
    }

    /// 只看 stdout 的行。
    fn out_lines(emits: &[Emit]) -> Vec<String> {
        emits
            .iter()
            .filter_map(|emit| match emit {
                Emit::Stdout(line) => Some(line.clone()),
                Emit::Stderr(_) => None,
            })
            .collect()
    }

    fn as_json(line: &str) -> serde_json::Value {
        serde_json::from_str(line).unwrap_or_else(|err| panic!("{err}: {line}"))
    }

    fn refused_call(name: &str, display: &str) -> HistoryItem {
        let HistoryItem::Tool(mut call) = call(name, ToolStatus::Failed, display) else {
            unreachable!()
        };
        call.context_output = Some("The call was not run.".to_string());
        HistoryItem::Tool(call)
    }

    fn with_args(item: HistoryItem, arguments: &str) -> HistoryItem {
        let HistoryItem::Tool(mut call) = item else {
            unreachable!()
        };
        call.arguments = Some(arguments.to_string());
        HistoryItem::Tool(call)
    }

    #[test]
    fn a_warning_is_a_prefixed_stderr_line() {
        assert_eq!(
            warning("2 hooks wait for review"),
            Emit::Stderr("zeroth: 2 hooks wait for review".to_string())
        );
    }

    #[test]
    fn a_text_run_logs_its_work_to_stderr_and_prints_only_the_answer() {
        let mut reporter = Reporter::new(OutputFormat::Text, true);
        let mut emits = reporter.start(&run_start());
        emits.extend(reporter.settled(&[user("fix it")]));
        // 旁白随工具调用开始而定案成旁白……
        emits.extend(reporter.settled(&[reply("Running the tests first.")]));
        emits.extend(reporter.tool_started(
            "bash",
            "cargo test",
            Some(r#"{"command":"cargo test"}"#),
        ));
        emits.extend(reporter.settled(&[call(
            "bash",
            ToolStatus::Failed,
            "Exit code: 101\nfailed\nparse::empty\n",
        )]));
        emits.extend(reporter.settled(&[reply("Fixed the empty-input panic."), turn_summary(72)]));
        let outcome = RunOutcome::Success;
        emits.extend(reporter.finish(&run_end(&outcome, Some("Fixed the empty-input panic."))));
        assert_eq!(
            err_lines(&emits),
            vec![
                "zeroth 0.18.0 · gpt-5.5 · ~/proj · auto · session 18a9-1a2b",
                "Running the tests first.",
                "● Bash(cargo test)",
                "  ⎿ exit 101 · 2 lines",
                "Done in 1m 12s · 3 model replies · 42k tokens (31k cached)",
            ]
        );
        assert_eq!(out_lines(&emits), vec!["Fixed the empty-input panic."]);
    }

    #[test]
    fn a_tool_that_never_announced_its_start_is_logged_whole() {
        let mut reporter = Reporter::new(OutputFormat::Text, true);
        let emits = reporter.settled(&[call("bash", ToolStatus::Ok, "Exit code: 0\nok")]);
        assert_eq!(
            err_lines(&emits),
            vec!["● Bash(cargo test)", "  ⎿ exit 0 · 1 line"]
        );
    }

    #[test]
    fn a_file_read_logs_how_much_it_read() {
        // 读取工具的输出就是编号正文；单元格角落的 `Read 12 lines` 是合成
        // 的，日志里的也是。
        let mut reporter = Reporter::new(OutputFormat::Text, true);
        let emits = reporter.settled(&[
            call("read", ToolStatus::Ok, "1 fn main() {\n2     run();\n3 }"),
            call("Read", ToolStatus::Ok, "1 one line"),
            call("read", ToolStatus::Ok, "Read image (png, 640x480, 12 KB)"),
        ]);
        assert_eq!(
            err_lines(&emits),
            vec![
                "● Read(cargo test)",
                "  ⎿ read 3 lines",
                "● Read(cargo test)",
                "  ⎿ read 1 line",
                "● Read(cargo test)",
                "  ⎿ Read image (png, 640x480, 12 KB)",
            ]
        );
    }

    #[test]
    fn declined_backgrounded_and_silent_calls_read_as_such() {
        let mut reporter = Reporter::new(OutputFormat::Text, true);
        let emits = reporter.settled(&[
            refused_call("bash", "Not run: needs approval (headless run)"),
            call(
                "bash",
                ToolStatus::Backgrounded,
                "Command running in background",
            ),
            call("bash", ToolStatus::Ok, "Exit code: 0"),
            call("edit", ToolStatus::Failed, "Error: old_string not found"),
        ]);
        assert_eq!(
            err_lines(&emits),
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
    fn a_long_or_multiline_header_is_cut_to_one_line() {
        let mut reporter = Reporter::new(OutputFormat::Text, true);
        let long = "x".repeat(300);
        let line = &err_lines(&reporter.tool_started("bash", &long, None))[0];
        assert!(line.ends_with("…)") && line.chars().count() < 140, "{line}");
        let line = &err_lines(&reporter.tool_started("bash", "cat <<EOF\nhi\nEOF", None))[0];
        assert_eq!(line, "● Bash(cat <<EOF…)");
    }

    #[test]
    fn a_notice_after_a_reply_keeps_its_place_once_the_reply_proves_narration() {
        let mut reporter = Reporter::new(OutputFormat::Text, true);
        let mut emits = reporter.settled(&[
            user("q"),
            reply("Waiting on the build."),
            bg_notice(),
            turn_summary(2),
        ]);
        // 在后续出现之前，这条回复可能是答案：压着。
        assert!(err_lines(&emits).is_empty(), "{emits:?}");
        emits.extend(reporter.settled(&[reply("The build passed.")]));
        assert_eq!(
            err_lines(&emits),
            vec![
                "Waiting on the build.",
                "● Background command \"npm test\" completed",
            ]
        );
        let outcome = RunOutcome::Success;
        let finished = reporter.finish(&run_end(&outcome, Some("The build passed.")));
        assert_eq!(out_lines(&finished), vec!["The build passed."]);
    }

    #[test]
    fn a_failed_run_logs_its_error_and_prints_no_answer() {
        let mut reporter = Reporter::new(OutputFormat::Text, true);
        let mut emits = reporter.settled(&[
            user("q"),
            reply("Partial"),
            failure("request failed: HTTP 500"),
        ]);
        let outcome = RunOutcome::Failed("request failed: HTTP 500".into());
        emits.extend(reporter.finish(&run_end(&outcome, None)));
        assert_eq!(
            err_lines(&emits),
            vec![
                "Partial",
                "Error: request failed: HTTP 500",
                "Failed after 1m 12s · 3 model replies · 42k tokens (31k cached)",
            ]
        );
        assert!(out_lines(&emits).is_empty(), "{emits:?}");
    }

    #[test]
    fn the_footer_names_how_the_run_ended() {
        let footer = |outcome: RunOutcome, turns: usize, usage: RunUsage| {
            let mut end = run_end(&outcome, None);
            end.num_turns = turns;
            end.usage = usage;
            err_lines(&Reporter::new(OutputFormat::Text, true).finish(&end))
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

    /// 闸门对一次被拒调用的记录，就像模型的 `call_7` 发起的——输入是美化过
    /// 的，有些模型就这么发参数。
    fn refusal(
        kind: PermissionKind,
        target: &str,
        agent: Option<&str>,
    ) -> crate::permission::UnattendedRefusal {
        crate::permission::UnattendedRefusal {
            request: PermissionRequest {
                call_id: None,
                id: "p1".into(),
                kind,
                target: target.into(),
                body: String::new(),
                detail: None,
                agent: agent.map(Into::into),
                agent_id: agent.map(|_| "a1".into()),
            },
            tool_name: "bash".into(),
            tool_use_id: "call_7".into(),
            tool_input: format!("{{\n  \"command\": \"{target}\"\n}}"),
        }
    }

    #[test]
    fn a_tool_call_is_named_as_the_model_called_it() {
        // 线上流与会话历史带的是屏幕标签；流里每个工具按模型叫它的名字
        // 称呼。
        let label = crate::llm::tools::display_name;
        let mut reporter = Reporter::new(OutputFormat::StreamJson, false);
        let started = out_lines(&reporter.tool_started(&label("bash"), "ls", None));
        assert_eq!(as_json(&started[0])["item"]["name"], "bash");
        let settled = out_lines(&reporter.settled(&[call(&label("bash"), ToolStatus::Ok, "ok")]));
        assert_eq!(as_json(&settled[0])["item"]["name"], "bash");
        // 带下划线的线上名，从屏幕标签也能还原。
        let wire = "web_search";
        let search = out_lines(&reporter.settled(&[call(&label(wire), ToolStatus::Ok, "{}")]));
        assert_eq!(as_json(&search[0])["item"]["name"], wire);
        // 调用还开着就被停掉的运行，也这样称呼它。
        reporter.tool_started(&label("write"), "a.txt", None);
        let outcome = RunOutcome::Interrupted(15);
        let end = run_end(&outcome, None);
        let closed = out_lines(&reporter.finish(&end));
        assert_eq!(as_json(&closed[0])["item"]["name"], "write");
    }

    #[test]
    fn what_a_run_left_behind_is_said_on_stderr_in_every_format() {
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
            let mut end = run_end(&outcome, Some("ok"));
            end.denials = &denials;
            end.stopped_shells = &shells;
            end.stopped_agents = &agents;
            let lines = err_lines(&Reporter::new(format, false).finish(&end));
            assert!(
                lines.contains(
                    &"zeroth: 2 tool calls needed approval and did not run: bash rm -rf build, \
                      write /home/u/proj/a.rs (--permission-mode decides what runs unasked)"
                        .to_string()
                ),
                "{format:?}: {lines:?}"
            );
            assert!(
                lines.contains(
                    &"zeroth: stopped 1 background command still running: npm run dev".to_string()
                ),
                "{format:?}: {lines:?}"
            );
            assert!(
                lines.contains(
                    &"zeroth: stopped 1 background agent still running: Review the diff \
                      (ZEROTH_HEADLESS_AGENT_WAIT_SECS sets how long a run waits for them)"
                        .to_string()
                ),
                "{format:?}: {lines:?}"
            );
        }
    }

    #[test]
    fn a_run_that_never_started_says_why_and_still_hands_scripts_a_result() {
        let error = "no model is configured";
        let took = Duration::from_millis(5);
        // 文本格式：原因写 stderr——stdout 没有答案可带。
        assert_eq!(
            not_started(OutputFormat::Text, error, took),
            vec![warning(error)]
        );
        for format in [OutputFormat::Json, OutputFormat::StreamJson] {
            let out = not_started(format, error, took);
            assert_eq!(
                err_lines(&out),
                vec![format!("zeroth: {error}")],
                "{format:?}"
            );
            let lines = out_lines(&out);
            assert_eq!(lines.len(), 1, "{format:?}: {lines:?}");
            let result = as_json(&lines[0]);
            assert_eq!(result["type"], "result");
            assert_eq!(result["subtype"], "error_during_execution");
            assert_eq!(result["is_error"], true);
            assert_eq!(result["result"], "");
            assert_eq!(result["error"], error);
            assert!(result["session_id"].is_null(), "{result}");
            assert!(result["model"].is_null(), "{result}");
            assert_eq!(result["num_turns"], 0);
            assert_eq!(result["duration_ms"], 5);
            assert_eq!(result["permission_denials"], serde_json::json!([]));
        }
    }

    #[test]
    fn the_wait_on_background_agents_is_ten_minutes_unless_set() {
        assert_eq!(agent_wait(None), Duration::from_secs(600));
        assert_eq!(agent_wait(Some("30")), Duration::from_secs(30));
        assert_eq!(agent_wait(Some(" 30 ")), Duration::from_secs(30));
        assert_eq!(agent_wait(Some("0")), Duration::ZERO, "0 waits not at all");
        for bad in ["", "ten", "-5", "1.5"] {
            assert_eq!(agent_wait(Some(bad)), AGENT_WAIT_DEFAULT, "{bad:?}");
        }
    }

    #[test]
    fn a_toast_reaches_stderr_when_it_is_an_error_or_the_run_is_verbose() {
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
    fn a_retry_is_logged_when_verbose_and_an_outage_always_once() {
        // 重试成功不算新闻：只有步骤日志会提。
        let mut quiet = Reporter::new(OutputFormat::StreamJson, false);
        assert!(quiet.retrying(2, 5).is_empty());
        let mut verbose = Reporter::new(OutputFormat::StreamJson, true);
        assert_eq!(
            verbose.retrying(2, 5),
            vec![Emit::Stderr(
                "zeroth: the request failed — retrying (2/5)".into()
            )]
        );
        // 断网可能一直拖着运行：两种模式都要说。
        for mut reporter in [quiet, verbose] {
            assert_eq!(
                reporter.offline("api.openai.com", 1),
                vec![Emit::Stderr(
                    "zeroth: no connection to api.openai.com — waiting for it".into()
                )]
            );
            assert!(reporter.offline("api.openai.com", 2).is_empty());
        }
    }

    /// 一次完整运行里报告器写出的全部内容：读了、说了、跑了一条命令、答了
    /// ——然后以 `outcome` 结束。
    fn full_run(format: OutputFormat, verbose: bool, outcome: &RunOutcome) -> Vec<Emit> {
        let mut reporter = Reporter::new(format, verbose);
        let mut out = reporter.start(&run_start());
        out.extend(reporter.settled(&[user("q"), reply("Let me look.")]));
        out.extend(reporter.tool_started("Bash", "ls", Some(r#"{"command":"ls"}"#)));
        out.extend(reporter.settled(&[
            call("Bash", ToolStatus::Ok, "Exit code: 0\nCargo.toml\n"),
            reply("Answer."),
            turn_summary(1),
        ]));
        let answer = (*outcome == RunOutcome::Success).then_some("Answer.");
        out.extend(reporter.finish(&run_end(outcome, answer)));
        out
    }

    #[test]
    fn a_quiet_text_run_prints_its_answer_and_nothing_else() {
        let out = full_run(OutputFormat::Text, false, &RunOutcome::Success);
        assert_eq!(out, vec![Emit::Stdout("Answer.".into())]);
    }

    #[test]
    fn a_quiet_run_that_failed_says_why_on_stderr_in_every_format() {
        let outcome = RunOutcome::Failed("HTTP 400: bad request".into());
        for format in OutputFormat::ALL {
            let lines = err_lines(&full_run(format, false, &outcome));
            assert_eq!(
                lines,
                vec!["zeroth: HTTP 400: bad request".to_string()],
                "{format:?}"
            );
        }
        // 开 Verbose 时，日志自己的错误行和页脚会说——且只说一次。
        let lines = err_lines(&full_run(OutputFormat::Text, true, &outcome));
        assert!(
            !lines
                .iter()
                .any(|line| line.starts_with("zeroth: HTTP 400")),
            "{lines:?}"
        );
        assert!(
            lines.iter().any(|line| line.starts_with("Failed after")),
            "{lines:?}"
        );
    }

    #[test]
    fn verbose_logs_each_step_to_stderr_in_every_format() {
        for format in OutputFormat::ALL {
            let out = full_run(format, true, &RunOutcome::Success);
            let lines = err_lines(&out);
            assert!(
                lines[0].starts_with("zeroth 0.18.0 · gpt-5.5"),
                "{format:?}: {lines:?}"
            );
            assert!(
                lines.contains(&"Let me look.".to_string()),
                "{format:?}: {lines:?}"
            );
            assert!(
                lines.contains(&"● Bash(ls)".to_string()),
                "{format:?}: {lines:?}"
            );
            assert!(
                lines.last().is_some_and(|l| l.starts_with("Done in")),
                "{format:?}: {lines:?}"
            );
            // 答案是 stdout 的，绝不进日志。
            assert!(
                !lines.contains(&"Answer.".to_string()),
                "{format:?}: {lines:?}"
            );
            // stdout 只由格式决定，stderr 说什么都一样。
            let quiet = full_run(format, false, &RunOutcome::Success);
            assert_eq!(out_lines(&out), out_lines(&quiet), "{format:?}");
        }
    }

    #[test]
    fn the_answer_the_log_holds_back_is_the_final_answer() {
        // 无论运行是什么形状，日志从没当作旁白打出来的那条回复，正是
        // `final_answer` 返回的东西。
        let runs: Vec<Vec<HistoryItem>> = vec![
            vec![user("q"), reply("A"), turn_summary(1)],
            vec![
                user("q"),
                reply("A"),
                call("bash", ToolStatus::Ok, "Exit code: 0"),
                reply("B"),
                turn_summary(1),
            ],
            vec![
                user("q"),
                reply("A"),
                thinking(),
                reply("B"),
                turn_summary(1),
            ],
            vec![
                user("q"),
                reply("A"),
                bg_notice(),
                turn_summary(1),
                reply("B"),
                turn_summary(1),
            ],
            vec![
                user("q"),
                reply("A"),
                hook_note("Stop hook feedback: x"),
                reply("B"),
                turn_summary(1),
            ],
            vec![user("q"), reply("A"), failure("boom")],
        ];
        for run in runs {
            let mut reporter = Reporter::new(OutputFormat::Text, true);
            let mut logged = Vec::new();
            for item in &run {
                logged.extend(err_lines(&reporter.settled(std::slice::from_ref(item))));
            }
            let answer = final_answer(&run);
            for item in &run {
                if let HistoryItem::Message(m) = item
                    && m.role == Role::Assistant
                {
                    let in_answer = answer.as_deref().is_some_and(|a| a.contains(&m.text));
                    assert_eq!(
                        logged.contains(&m.text),
                        !in_answer,
                        "{:?} in {run:?}: logged {logged:?}",
                        m.text
                    );
                }
            }
        }
    }

    #[test]
    fn stream_json_opens_with_the_session_and_pairs_a_tool_with_its_completion() {
        let mut reporter = Reporter::new(OutputFormat::StreamJson, false);
        let mut emits = reporter.start(&run_start());
        emits.extend(reporter.settled(&[user("fix it")]));
        emits.extend(reporter.tool_started(
            "bash",
            "cargo test",
            Some("{\n  \"command\": \"cargo test\"\n}"),
        ));
        emits.extend(reporter.settled(&[with_args(
            call("bash", ToolStatus::Ok, "Exit code: 0\nok"),
            "{\n  \"command\": \"cargo test\"\n}",
        )]));
        assert!(err_lines(&emits).is_empty(), "{emits:?}");
        let lines = out_lines(&emits);
        assert!(lines.iter().all(|line| !line.contains('\n')), "{lines:?}");
        let events: Vec<serde_json::Value> = lines.iter().map(|l| as_json(l)).collect();
        assert_eq!(events[0]["type"], "session.started");
        assert_eq!(events[0]["session_id"], "18a9-1a2b");
        assert_eq!(events[0]["model"], "gpt-5.5");
        assert_eq!(events[0]["cwd"], "/home/u/proj");
        assert_eq!(events[0]["permission_mode"], "auto");
        assert_eq!(events[0]["resumed"], false);
        assert_eq!(events[1]["type"], "item.completed");
        assert_eq!(events[1]["item"]["id"], "item_0");
        assert_eq!(events[1]["item"]["type"], "user_message");
        assert_eq!(events[1]["item"]["text"], "fix it");
        assert_eq!(events[2]["type"], "item.started");
        assert_eq!(events[2]["item"]["id"], "item_1");
        assert_eq!(events[2]["item"]["type"], "tool_call");
        assert_eq!(events[2]["item"]["name"], "bash");
        assert_eq!(events[2]["item"]["summary"], "cargo test");
        assert_eq!(events[2]["item"]["arguments"]["command"], "cargo test");
        assert_eq!(events[2]["item"]["status"], "in_progress");
        assert_eq!(events[3]["type"], "item.completed");
        assert_eq!(events[3]["item"]["id"], "item_1", "the same item completes");
        assert_eq!(events[3]["item"]["status"], "completed");
        assert_eq!(events[3]["item"]["output"], "Exit code: 0\nok");
        // `id` 在前、`type` 在后——codex 的排布。
        assert!(
            lines[3].starts_with(
                r#"{"type":"item.completed","item":{"id":"item_1","type":"tool_call""#
            ),
            "{}",
            lines[3]
        );
    }

    #[test]
    fn every_history_item_maps_to_its_stream_item() {
        let mut reporter = Reporter::new(OutputFormat::StreamJson, false);
        let group = HistoryItem::AgentGroup(AgentGroup {
            background: false,
            agents: vec![AgentGroupEntry {
                id: "a1".into(),
                description: "Review the diff".into(),
                agent_type: "critic".into(),
                prompt: "review".into(),
                status: AgentStatus::Done,
                tool_uses: 4,
                tokens: 1200,
                secs: 31,
                result: "Two bugs.".into(),
                tool_headers: Vec::new(),
                output: "Two bugs.".into(),
                call_id: None,
                arguments: None,
                position: None,
            }],
            batch: None,
            timestamp: String::new(),
        });
        let notice = HistoryItem::AgentNotice(AgentNotice {
            id: "a2".into(),
            description: "Fuzz the parser".into(),
            status: AgentStatus::Failed,
            secs: 9,
            result: "provider error".into(),
            timestamp: String::new(),
            user_messages: Vec::new(),
            resumed: false,
        });
        let items = [
            reply("A"),
            thinking(),
            refused_call("bash", "Not run: needs approval (headless run)"),
            group,
            bg_notice(),
            notice,
            compact_note(),
            hook_note("Stop hook feedback: run the tests"),
            msg(Role::System, "Checkpoint restored"),
        ];
        let events: Vec<serde_json::Value> = out_lines(&reporter.settled(&items))
            .iter()
            .map(|l| as_json(l))
            .collect();
        let item = |n: usize| &events[n]["item"];
        assert_eq!(item(0)["type"], "agent_message");
        assert_eq!(item(1)["type"], "reasoning");
        assert_eq!(item(1)["text"], "think");
        assert_eq!(item(2)["type"], "tool_call");
        assert_eq!(item(2)["status"], "declined");
        assert_eq!(
            item(2)["output"],
            "The call was not run.",
            "what the model read"
        );
        assert_eq!(item(3)["type"], "subagents");
        assert_eq!(item(3)["background"], false);
        assert_eq!(item(3)["agents"][0]["id"], "a1");
        assert_eq!(item(3)["agents"][0]["type"], "critic");
        assert_eq!(item(3)["agents"][0]["description"], "Review the diff");
        assert_eq!(item(3)["agents"][0]["status"], "completed");
        assert_eq!(item(3)["agents"][0]["result"], "Two bugs.");
        assert_eq!(item(4)["type"], "background_notice");
        assert_eq!(item(4)["description"], "npm test");
        assert_eq!(item(4)["exit_code"], 0);
        assert_eq!(item(4)["shell_id"], "b1");
        assert_eq!(item(5)["type"], "agent_notice");
        assert_eq!(item(5)["status"], "failed");
        assert_eq!(item(5)["agent_id"], "a2");
        assert_eq!(item(6)["type"], "compaction");
        assert_eq!(item(6)["before"], 9000);
        assert_eq!(item(6)["after"], 900);
        assert_eq!(item(7)["type"], "hook");
        assert_eq!(item(7)["label"], "Stop hook");
        assert_eq!(item(8)["type"], "notice");
        assert_eq!(item(8)["text"], "Checkpoint restored");
        let ids: Vec<&str> = events
            .iter()
            .map(|e| e["item"]["id"].as_str().unwrap())
            .collect();
        assert_eq!(
            ids,
            [
                "item_0", "item_1", "item_2", "item_3", "item_4", "item_5", "item_6", "item_7",
                "item_8"
            ]
        );
    }

    #[test]
    fn a_turn_ends_in_turn_completed_or_turn_failed() {
        let mut reporter = Reporter::new(OutputFormat::StreamJson, false);
        let HistoryItem::Summary(mut done) = turn_summary(71) else {
            unreachable!()
        };
        done.tokens = 42_000;
        done.cached = 31_000;
        let events: Vec<serde_json::Value> = out_lines(&reporter.settled(&[
            HistoryItem::Summary(done),
            failure("request failed: HTTP 500"),
        ]))
        .iter()
        .map(|l| as_json(l))
        .collect();
        assert_eq!(events[0]["type"], "turn.completed");
        assert_eq!(events[0]["duration_ms"], 71_000);
        assert_eq!(events[0]["usage"]["total_tokens"], 42_000);
        assert_eq!(events[0]["usage"]["cached_input_tokens"], 31_000);
        assert_eq!(events[1]["type"], "turn.failed");
        assert_eq!(events[1]["error"]["message"], "request failed: HTTP 500");
    }

    #[test]
    fn a_tool_still_open_at_the_end_completes_as_interrupted_before_the_result() {
        let mut reporter = Reporter::new(OutputFormat::StreamJson, false);
        let _ = reporter.tool_started("bash", "sleep 60", None);
        let outcome = RunOutcome::Interrupted(2);
        let events: Vec<serde_json::Value> = out_lines(&reporter.finish(&run_end(&outcome, None)))
            .iter()
            .map(|l| as_json(l))
            .collect();
        assert_eq!(events[0]["type"], "item.completed");
        assert_eq!(events[0]["item"]["id"], "item_0");
        assert_eq!(events[0]["item"]["status"], "failed");
        assert_eq!(events[0]["item"]["output"], "Interrupted");
        assert_eq!(events[1]["type"], "result");
        assert_eq!(events[1]["subtype"], "error_interrupted");
    }

    #[test]
    fn json_prints_one_result_object_and_nothing_else() {
        let mut reporter = Reporter::new(OutputFormat::Json, false);
        let mut emits = reporter.start(&run_start());
        emits.extend(reporter.tool_started("bash", "ls", None));
        emits.extend(reporter.settled(&[user("q"), reply("A"), turn_summary(1)]));
        let denials = [Denial::from(&refusal(PermissionKind::Bash, "rm x", None))];
        let outcome = RunOutcome::Success;
        let mut end = run_end(&outcome, Some("A"));
        end.denials = &denials;
        emits.extend(reporter.finish(&end));
        let out = out_lines(&emits);
        assert_eq!(out.len(), 1, "{out:?}");
        let result = as_json(&out[0]);
        assert_eq!(result["type"], "result");
        assert_eq!(result["subtype"], "success");
        assert_eq!(result["is_error"], false);
        assert_eq!(result["result"], "A");
        assert!(result.get("error").is_none(), "{result}");
        assert_eq!(result["session_id"], "18a9-1a2b");
        assert_eq!(result["model"], "gpt-5.5");
        assert_eq!(result["num_turns"], 3);
        assert_eq!(result["duration_ms"], 72_000);
        assert_eq!(result["usage"]["input_tokens"], 40_000);
        assert_eq!(result["usage"]["output_tokens"], 2_000);
        assert_eq!(result["usage"]["cached_input_tokens"], 31_000);
        assert_eq!(result["usage"]["cache_write_input_tokens"], 0);
        let denial = &result["permission_denials"][0];
        assert_eq!(denial["tool_name"], "bash");
        assert_eq!(denial["tool_use_id"], "call_7");
        assert_eq!(denial["tool_input"]["command"], "rm x");
        assert!(denial.get("agent").is_none(), "{denial}");
        assert!(
            out[0].starts_with(r#"{"type":"result","subtype":"success","is_error":false"#),
            "{}",
            out[0]
        );
    }

    #[test]
    fn a_failed_result_carries_its_error_and_an_empty_result() {
        let outcome = RunOutcome::MaxTurns("Stopped after 3 model replies".into());
        let mut end = run_end(&outcome, None);
        end.session_id = None;
        let result = as_json(&out_lines(&Reporter::new(OutputFormat::Json, false).finish(&end))[0]);
        assert_eq!(result["subtype"], "error_max_turns");
        assert_eq!(result["is_error"], true);
        assert_eq!(result["result"], "");
        assert_eq!(result["error"], "Stopped after 3 model replies");
        assert!(result["session_id"].is_null());
    }

    #[test]
    fn a_denial_reports_the_call_in_claude_codes_terms() {
        // 主代理自己的调用：Claude Code 的条目形状，输入被压实。
        let lead = Denial::from(&refusal(PermissionKind::Bash, "rm -rf build", None));
        assert_eq!(
            serde_json::to_string(&lead).expect("serializes"),
            r#"{"tool_name":"bash","tool_use_id":"call_7","tool_input":{"command":"rm -rf build"}}"#
        );
        // 子代理发起的：发问的代理类型挂在旁边。
        let sub = Denial::from(&refusal(
            PermissionKind::Bash,
            "rm -rf build",
            Some("explore"),
        ));
        assert_eq!(
            serde_json::to_value(&sub).expect("serializes")["agent"],
            "explore"
        );
        // 收尾警告仍按老样子称呼每种调用。
        let kinds = [
            (PermissionKind::Write, "write"),
            (PermissionKind::Edit, "edit"),
            (PermissionKind::Bash, "bash"),
            (PermissionKind::Session, "session"),
        ];
        for (kind, label) in kinds {
            let denial = Denial::from(&refusal(kind, "rm -rf build", None));
            assert_eq!(
                (denial.kind, denial.target.as_str()),
                (label, "rm -rf build")
            );
        }
    }

    #[test]
    fn a_denial_whose_input_is_not_an_object_reports_an_empty_one() {
        for input in ["not json", "[1, 2]", "\"rm\"", ""] {
            let mut refused = refusal(PermissionKind::Bash, "rm", None);
            refused.tool_input = input.to_string();
            let denial = serde_json::to_value(Denial::from(&refused)).expect("serializes");
            assert_eq!(denial["tool_input"], serde_json::json!({}), "{input:?}");
        }
    }

    #[test]
    fn compact_json_drops_the_whitespace_between_tokens_only() {
        assert_eq!(
            compact_json("{\n  \"a\": [1, 2],\n  \"b\": \"x  y\\n\\\"z\"\n}").as_deref(),
            Some(r#"{"a":[1,2],"b":"x  y\n\"z"}"#)
        );
        assert_eq!(compact_json("not json"), None);
        assert_eq!(compact_json(""), None);
    }

    #[test]
    fn cut_measures_display_columns_and_marks_the_cut() {
        assert_eq!(cut("short", 10), "short");
        assert_eq!(cut("exactly10!", 10), "exactly10!");
        assert_eq!(cut("eleven cols", 10), "eleven co…");
        // 宽字符占两列：四个字八列，再加一个省略号。
        assert_eq!(cut("漢字漢字漢字", 9), "漢字漢字…");
        assert_eq!(cols(&cut("漢字漢字漢字", 9)), 9);
    }
}
