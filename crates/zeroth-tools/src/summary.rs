//! 调用摘要、展示名与并行安全判定。

use serde_json::{Value, json};

use crate::args::{
    AgentIdArgs, AgentOutputArgs, AgentSendArgs, KillArgs, SendArgs, SessionArgs, WaitArgs,
    parse_args,
};
use crate::specs::{
    AGENT_TOOL_NAME, ASK_TOOL_DISPLAY, ASK_TOOL_NAME, GLOB_TOOL, GREP_TOOL, SHOW_IMAGE_DISPLAY,
    SHOW_IMAGE_TOOL,
};
use zeroth_model::tool_names::{
    AGENT_KILL_DISPLAY, AGENT_KILL_TOOL, AGENT_LIST_DISPLAY, AGENT_LIST_TOOL, AGENT_OUTPUT_DISPLAY,
    AGENT_OUTPUT_TOOL, AGENT_SEND_DISPLAY, AGENT_SEND_TOOL, BASH_KILL_DISPLAY, BASH_KILL_TOOL,
    BASH_LIST_DISPLAY, BASH_LIST_TOOL, BASH_SEND_DISPLAY, BASH_SEND_TOOL,
    BASH_SESSION_TOOL_DISPLAY, BASH_SESSION_TOOL_NAME, BASH_WAIT_DISPLAY, BASH_WAIT_TOOL,
    TOOL_SEARCH_DISPLAY, TOOL_SEARCH_TOOL, WEB_FETCH_DISPLAY, WEB_FETCH_TOOL, WEB_SEARCH_DISPLAY,
    WEB_SEARCH_TOOL,
};
use zeroth_model::tools::ToolCallRequest;

/// `● WebFetch(…)` 表头在 URL 过长时从中间截断前显示多少字符——足以看到
/// 文档路径的结尾，又不浪费整行（`docs/tools/web-search.md` *Rendering*）。
pub const WEB_HEADER_URL_CHARS: usize = 72;

/// `bash_session` 表头最多显示多少已输入内容——下方输出里的终端回显会显示
/// 全部内容。
const SESSION_INPUT_SUMMARY_CHARS: usize = 120;

/// `bash_session` 表头最多显示多少命令内容（[`session_title`]）。
const SESSION_COMMAND_SUMMARY_CHARS: usize = 60;

/// `agentsend` 消息在单元格表头中最多显示多少——转录和 agent 自己的会话视图
/// 有全部内容。
const AGENT_MESSAGE_SUMMARY_CHARS: usize = 100;

/// 伴随工具的表头最多显示多少 agent 任务描述。
const AGENT_NAME_SUMMARY_CHARS: usize = 60;

/// 这些工具的调用是自包含的进程或文件操作——可以安全地交给 worker，先于模型
/// 给出的顺序执行。其余工具——ask、子 agent 启动、skills、task 调用——保持串行
/// 循环：它们的执行器持有 worker 不得竞争的状态
/// （`docs/tools/parallel-tools.md`）。
#[must_use]
pub fn is_parallel_safe(name: &str) -> bool {
    matches!(
        name,
        "bash" | "read" | "write" | "edit" | GREP_TOOL | GLOB_TOOL | SHOW_IMAGE_TOOL
    )
        // `web_fetch` 也加入：两个不同 URL 的抓取在构造上彼此独立，执行器每次
        // 调用除了 HTTP 客户端和有界页面缓存之外不持有状态
        // （`docs/tools/web-search.md` *Concurrency*，决策 1）。
        || name == WEB_FETCH_TOOL
}

/// 整个批次是否可以交给 worker 池。每次调用都必须 [`is_parallel_safe`]，且
/// 不得有两次调用触碰同一份状态：
///
/// - 含 `bash` 的批次只有在**每一次**调用都是 `bash` 时才并行——shell 能读写
///   文件调用点名的任何路径，模型可能刚写了一个文件就是给这条命令运行的；
/// - 两次文件调用点名同一路径（规范化之后）时保持串行：`write`/`edit` 是未加锁
///   的读-改-写，同一个文件的两次编辑会竞争并悄悄丢掉一次。
///
/// 闸门无法分类的调用——参数解析失败、缺少 `path`——走串行，在那里工具自身的
/// 错误回答是确定性的。
#[must_use]
pub fn batch_is_parallelizable(calls: &[&ToolCallRequest]) -> bool {
    if calls.len() < 2 || !calls.iter().all(|call| is_parallel_safe(&call.name)) {
        return false;
    }
    if calls.iter().any(|call| call.name == "bash") {
        return calls.iter().all(|call| call.name == "bash");
    }
    // 抓取与文件工具混在一起时保持串行：它读取的页面可能正是另一次调用在写的
    // 文件，只有模型的顺序能说明谁先谁后。
    if calls.iter().any(|call| call.name == WEB_FETCH_TOOL)
        && calls.iter().any(|call| call.name != WEB_FETCH_TOOL)
    {
        return false;
    }
    let mut read_paths: Vec<String> = Vec::with_capacity(calls.len());
    let mut write_paths: Vec<String> = Vec::with_capacity(calls.len());
    let mut has_search = false;
    for call in calls {
        if matches!(call.name.as_str(), GREP_TOOL | GLOB_TOOL) {
            // 纯只读搜索/glob：与 `read`、`grep`、`glob` 自由并行；只在
            // `write`/`edit` 旁边才保持串行。
            if !write_paths.is_empty() {
                return false;
            }
            has_search = true;
            continue;
        }
        let Some(path) = call_path(call) else {
            return false;
        };
        if matches!(call.name.as_str(), "read" | SHOW_IMAGE_TOOL) {
            // 同一文件的多次读取没有数据竞争；只有该路径上的并发 write/edit
            // 才强制串行。
            if write_paths.contains(&path) {
                return false;
            }
            read_paths.push(path);
        } else {
            if has_search || write_paths.contains(&path) || read_paths.contains(&path) {
                return false;
            }
            write_paths.push(path);
        }
    }
    true
}

/// `web_fetch` 调用点名的 `url`，用于与文件路径相同的一条冲突规则——同一页面
/// 的两次抓取（例如 `page: 2` 跟进）按模型顺序执行，绝不竞争。
fn call_url(call: &ToolCallRequest) -> Option<String> {
    let arguments: Value = serde_json::from_str(call.arguments.trim()).ok()?;
    arguments
        .get("url")?
        .as_str()
        .map(|url| url.trim().to_string())
}

/// 文件工具的 `path` 参数，在文件系统允许的范围内尽量规范化，使 `/repo/a`
/// 与 `/repo/./a`（或符号链接目录）能碰撞在一起。
fn call_path(call: &ToolCallRequest) -> Option<String> {
    if call.name == WEB_FETCH_TOOL {
        return call_url(call);
    }
    let arguments: Value = serde_json::from_str(call.arguments.trim()).ok()?;
    let path = arguments.get("path")?.as_str()?;
    let path = std::path::Path::new(path);
    if let Ok(path) = path.canonicalize() {
        return Some(path.to_string_lossy().into_owned());
    }
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name())
        && let Ok(parent) = parent.canonicalize()
    {
        return Some(parent.join(name).to_string_lossy().into_owned());
    }
    Some(path.to_string_lossy().into_owned())
}

/// 模型工具在 `● name(args)` 单元格表头中显示的展示名（首字母大写）；无法
/// 识别的名称回退为原始名称。
#[must_use]
pub fn display_name(name: &str) -> String {
    if let Some(display) = zeroth_state::tasks::task_display_name(name) {
        return display.to_string();
    }
    match name {
        "bash" => "Bash".to_string(),
        "read" => "Read".to_string(),
        SHOW_IMAGE_TOOL => SHOW_IMAGE_DISPLAY.to_string(),
        "write" => "Write".to_string(),
        "edit" => "Edit".to_string(),
        GREP_TOOL => "Grep".to_string(),
        GLOB_TOOL => "Glob".to_string(),
        AGENT_TOOL_NAME => "Agent".to_string(),
        ASK_TOOL_NAME => ASK_TOOL_DISPLAY.to_string(),
        zeroth_model::tool_names::SKILL_TOOL_NAME => {
            zeroth_model::tool_names::SKILL_TOOL_DISPLAY.to_string()
        }
        zeroth_model::tool_names::REMEMBER_TOOL_NAME => {
            zeroth_model::tool_names::REMEMBER_TOOL_DISPLAY.to_string()
        }
        WEB_SEARCH_TOOL => WEB_SEARCH_DISPLAY.to_string(),
        WEB_FETCH_TOOL => WEB_FETCH_DISPLAY.to_string(),
        BASH_SEND_TOOL => BASH_SEND_DISPLAY.to_string(),
        BASH_WAIT_TOOL => BASH_WAIT_DISPLAY.to_string(),
        BASH_KILL_TOOL => BASH_KILL_DISPLAY.to_string(),
        BASH_LIST_TOOL => BASH_LIST_DISPLAY.to_string(),
        BASH_SESSION_TOOL_NAME => BASH_SESSION_TOOL_DISPLAY.to_string(),
        AGENT_SEND_TOOL => AGENT_SEND_DISPLAY.to_string(),
        AGENT_OUTPUT_TOOL => AGENT_OUTPUT_DISPLAY.to_string(),
        AGENT_KILL_TOOL => AGENT_KILL_DISPLAY.to_string(),
        AGENT_LIST_TOOL => AGENT_LIST_DISPLAY.to_string(),
        TOOL_SEARCH_TOOL => TOOL_SEARCH_DISPLAY.to_string(),
        other => other.to_string(),
    }
}

/// 调用参数里由模型提供的人类可读描述（如果有）——`bash` 调用可选的
/// `description` 参数（`agent` 调用的 `description` 本身就是它的摘要）。其他
/// 工具一律为 `None`。agent 花名册的树行优先用它作为 `{Name}: {detail}` 活动
/// 行（`docs/agents/agent-tool.md`）。
#[must_use]
pub fn call_description(name: &str, arguments: &str) -> Option<String> {
    if name != "bash" {
        return None;
    }
    let value: Value = serde_json::from_str(arguments.trim()).ok()?;
    value
        .get("description")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .map(str::to_string)
}

/// 工具调用的一行简短摘要，用于单元格表头的 `(args)`——`bash` 显示命令，文件
/// 工具显示路径。参数解析失败时回退为原始参数压平后的片段。
#[must_use]
pub fn summarize_call(name: &str, arguments: &str) -> String {
    let value: Option<Value> = serde_json::from_str(arguments.trim()).ok();
    let field = |key: &str| -> Option<String> {
        value
            .as_ref()
            .and_then(|v| v.get(key))
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    // `bash` 命令保留空白：换行分隔语句，引号内连续的空格是数据，所以过去
    // `cd foo\nls` 被压平成 `cd foo ls`，显示的是**另一条**命令。单元格表头
    // 会逐行渲染（`ui::tool_header_lines`）；单行界面——agent 花名册的活动行、
    // 分类器的动作列表——自己用 [`flatten_one_line`] 压平。
    if name == "bash"
        && let Some(command) = field("command")
    {
        return command.trim().to_string();
    }
    // `● BashSend(b7x2k9m1q ← print(1)⏎)`、`● BashWait(b7x2k9m1q)`——哪个
    // 会话，以及向它输入了什么（单行，`pty::keys` 的显示形式）。手边有注册表
    // 时，会话改用它运行的命令来命名
    // （[`summarize_call_naming`]，docs/tools/bash-tools.md）。
    if let Some((id, input, kill)) = session_call_parts(name, arguments) {
        return session_summary(&id, input.as_deref(), kill);
    }
    // `● AgentSend(a7k2m9x4q ← also check gists)`、
    // `● AgentOutput(a7k2m9x4q)`——哪个 agent，以及向它发送了什么，单行显示。
    // 手边有注册表时，agent 改用它的任务来命名
    // （[`summarize_call_naming`]，docs/agents/agent-tools.md）。
    if let Some((id, message)) = agent_call_parts(name, arguments) {
        return agent_summary(&id, message.as_deref());
    }
    if name == BASH_LIST_TOOL || name == AGENT_LIST_TOOL {
        return String::new();
    }
    let summary = match name {
        // 上面已处理；无法解析的调用回退到下面的压平逻辑。
        "bash" => None,
        "read" | "write" | "edit" | SHOW_IMAGE_TOOL => field("path"),
        GREP_TOOL => field("pattern").map(|p| match field("path") {
            Some(path) => format!("{p} in {path}"),
            None => p,
        }),
        GLOB_TOOL => field("pattern"),
        AGENT_TOOL_NAME => field("description"),
        // `● Skill(dataviz)`——只显示名称，与参考实现一致。可选的 `args` 不
        // 进入表头：它们是正文，而单元格只有一行（`docs/tools/skills.md`）。
        zeroth_model::tool_names::SKILL_TOOL_NAME => field("skill"),
        zeroth_model::tool_names::REMEMBER_TOOL_NAME => field("fact"),
        // task 工具的表头（仅 Ctrl+O——inline 下不渲染，
        // docs/tools/task-tools.md）：create 显示 subject，get/update 显示
        // `#id`（update 还会附加状态变化——`#1 → completed`），list 不显示。
        zeroth_state::tasks::TASK_CREATE_TOOL => field("subject"),
        zeroth_state::tasks::TASK_LIST_TOOL => Some(String::new()),
        zeroth_state::tasks::TASK_GET_TOOL => {
            field("taskId").map(|id| format!("#{}", id.trim_start_matches('#')))
        }
        zeroth_state::tasks::TASK_UPDATE_TOOL => field("taskId").map(|id| {
            let id = format!("#{}", id.trim_start_matches('#'));
            match field("status") {
                Some(status) => format!("{id} → {status}"),
                None => id,
            }
        }),
        // ask 工具的表头摘要为第一个问题（以及还有几个）——调用等待用户时
        // Ctrl+O 转录显示的内容（`docs/tools/ask.md`）。
        // `● WebSearch(rust async runtime comparison)`、
        // `● WebFetch(https://doc.rust-lang.org/std/vec/…)`——查询或 URL，过长
        // 时从中间截断（`docs/tools/web-search.md` *Rendering*）。
        WEB_SEARCH_TOOL => field("query"),
        WEB_FETCH_TOOL => field("url").map(|url| shorten_url(&url)),
        ASK_TOOL_NAME => value
            .as_ref()
            .and_then(|v| v.get("questions"))
            .and_then(Value::as_array)
            .and_then(|qs| {
                let first = qs.first()?.get("question")?.as_str()?.to_string();
                Some(match qs.len() {
                    0 | 1 => first,
                    n => format!("{first} (+{} more)", n - 1),
                })
            }),
        _ => None,
    };
    let summary = summary.unwrap_or_else(|| arguments.trim().to_string());
    flatten_one_line(&summary)
}

/// 为单行表头从中间缩短的 URL：协议与主机完整保留，路径保留头尾，中间用 `…`
/// 连接，这样读者关心的尾部（`Vec.html`、查询的最后一段）仍然可见。短 URL
/// 原样返回。
#[must_use]
pub(crate) fn shorten_url(url: &str) -> String {
    let url = url.trim();
    const KEEP: usize = WEB_HEADER_URL_CHARS;
    if url.chars().count() <= KEEP {
        return url.to_string();
    }
    // `…` 也计入预算，与本 crate 的其他截断一致。
    let keep = KEEP.saturating_sub(1);
    let head: String = url.chars().take(keep / 2).collect();
    let tail: String = url
        .chars()
        .rev()
        .take(keep - keep / 2)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    format!("{head}…{tail}")
}

/// [`summarize_call`]，但当 `lookup` 知道某个 `bash_session` 调用的 id 时，
/// 用该会话运行的命令来命名——即 [`session_title`]，也是执行器随后精炼表头的
/// 结果。这样从调用被宣布的那一刻起，表头就写出了按键会送往哪个程序：在它的
/// 权限提示上方，以及在用户拒绝、根本到达不了执行器的单元格上
/// （`docs/tools/interactive-shell.md`）。agent 伴随工具也用同样方式按任务
/// 命名——`lookup` 对 agent id 回答它的 description
/// （`docs/agents/agent-tools.md`；两类 id 从不冲突，会话 id 以 `b` 开头，
/// agent id 以 `a` 开头）。查不到的 id 保持原样。
#[must_use]
pub fn summarize_call_naming(
    name: &str,
    arguments: &str,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> String {
    if let Some((id, input, kill)) = session_call_parts(name, arguments)
        && let Some(command) = lookup(&id)
    {
        return session_title(&command, input.as_deref(), kill);
    }
    if let Some((id, message)) = agent_call_parts(name, arguments)
        && let Some(task) = lookup(&id)
    {
        let task = cut_chars(&flatten_one_line(&task), AGENT_NAME_SUMMARY_CHARS);
        return agent_summary(&task, message.as_deref());
    }
    summarize_call(name, arguments)
}

/// 只点名一个 agent 的伴随工具调用，拆成各部分：id，以及 `agentsend` 发送的
/// 消息。其他工具（`agentlist` 不点名）或参数解析失败时为 `None`。
fn agent_call_parts(name: &str, arguments: &str) -> Option<(String, Option<String>)> {
    match name {
        AGENT_SEND_TOOL => {
            let args = parse_args::<AgentSendArgs>(arguments).ok()?;
            Some((args.id().to_string(), Some(args.message)))
        }
        AGENT_OUTPUT_TOOL => {
            let args = parse_args::<AgentOutputArgs>(arguments).ok()?;
            Some((args.id().to_string(), None))
        }
        AGENT_KILL_TOOL => {
            let args = parse_args::<AgentIdArgs>(arguments).ok()?;
            Some((args.id().to_string(), None))
        }
        _ => None,
    }
}

/// `{who} ← {message}`，或只有 `{who}`——消息压成一行并截断。
fn agent_summary(who: &str, message: Option<&str>) -> String {
    match message
        .map(flatten_one_line)
        .filter(|message| !message.is_empty())
    {
        Some(message) => format!(
            "{who} ← {}",
            cut_chars(&message, AGENT_MESSAGE_SUMMARY_CHARS)
        ),
        None => who.to_string(),
    }
}

/// 针对运行中会话的调用，拆成各部分：session id、输入内容（`bashsend`、旧式
/// `bash_session` 的 `input`），以及是否是该旧式工具的 `kill`——它的表头会
/// 说明，而 `bashkill` 的名字本身已经说明了。其他工具或参数解析失败时为
/// `None`。
fn session_call_parts(name: &str, arguments: &str) -> Option<(String, Option<String>, bool)> {
    match name {
        BASH_SEND_TOOL => {
            let args = parse_args::<SendArgs>(arguments).ok()?;
            Some((args.session_id.trim().to_string(), Some(args.input), false))
        }
        BASH_WAIT_TOOL => {
            let args = parse_args::<WaitArgs>(arguments).ok()?;
            Some((args.session_id.trim().to_string(), None, false))
        }
        BASH_KILL_TOOL => {
            let args = parse_args::<KillArgs>(arguments).ok()?;
            Some((args.session_id.trim().to_string(), None, false))
        }
        BASH_SESSION_TOOL_NAME => {
            let args = parse_args::<SessionArgs>(arguments).ok()?;
            Some((args.session_id.trim().to_string(), args.input, args.kill))
        }
        _ => None,
    }
}

/// 一条记录下来的旧式 `bash_session` 调用，转换成现在完成同一件事的工具
/// （`docs/tools/bash-tools.md`）——这样恢复的会话请求只点名它提供的工具：
/// kill 转成 `bashkill`，输入转成 `bashsend`，其余转成 `bashwait`。参数解析
/// 失败时保留旧名称。
#[must_use]
pub fn legacy_session_call(arguments: &str) -> (&'static str, String) {
    let Ok(args) = parse_args::<SessionArgs>(arguments) else {
        return (BASH_SESSION_TOOL_NAME, arguments.to_string());
    };
    let id = args.session_id.trim();
    if args.kill {
        return (BASH_KILL_TOOL, json!({ "session_id": id }).to_string());
    }
    match args.input.filter(|input| !input.is_empty()) {
        Some(input) => (
            BASH_SEND_TOOL,
            json!({ "session_id": id, "input": input }).to_string(),
        ),
        None => {
            let mut call = json!({ "session_id": id });
            if let Some(ms) = args.timeout {
                call["wait"] = json!(ms.div_ceil(1000));
            }
            (BASH_WAIT_TOOL, call.to_string())
        }
    }
}

/// 执行器知道会话后，一次 session 调用的表头
/// （`docs/tools/bash-tools.md`，作为调用的精炼标题发送）：会话运行的命令
/// ——压成一行，截到 60 字符——然后是该调用输入的内容（旧式工具还会附加
/// `· kill`）。
#[must_use]
pub fn session_title(command: &str, input: Option<&str>, kill: bool) -> String {
    let who = cut_chars(&flatten_one_line(command), SESSION_COMMAND_SUMMARY_CHARS);
    session_summary(&who, input, kill)
}

/// `{who} ← {keys}`、`{who} · kill`、两者都有，或纯等待时只有 `{who}`——
/// 按键压成一行，使用 `pty::keys` 的显示形式。
fn session_summary(who: &str, input: Option<&str>, kill: bool) -> String {
    let typed = input
        .filter(|input| !input.is_empty())
        .map(|input| {
            let keys = zeroth_model::keys::display_input(input);
            format!(" ← {}", cut_chars(&keys, SESSION_INPUT_SUMMARY_CHARS))
        })
        .unwrap_or_default();
    let kill = if kill { " · kill" } else { "" };
    format!("{who}{typed}{kill}")
}

/// 把 `text` 保留在 `max` 个字符以内，截断处用 `…` 标记。
fn cut_chars(text: &str, max: usize) -> String {
    let mut chars = text.chars();
    let head: String = chars.by_ref().take(max).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

/// 把可能多行的字符串压成单行空格分隔文本——这是单行界面眼中的摘要：
/// [`summarize_call`] 保留原文（`bash` 命令的换行与连续空格），而 agent
/// 花名册裁剪后的 `{Name}: {args}` 活动行与自动模式分类器的 `Name(args)`
/// 动作列表需要压平。
#[must_use]
pub fn flatten_one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}
