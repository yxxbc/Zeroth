//! 读取一个处理器的回答，并把多份回答合并（`docs/tools/hooks.md`）。
//!
//! 处理器在 **stdout** 上作答，字段用 `camelCase`——正好与喂给它的
//! `snake_case` 载荷互为镜像。它的**退出码**和输出一样重要，三路划分沿用
//! Claude Code 的规则，原样照抄，因为现实中的脚本依赖它：
//!
//! | 退出码 | 含义                                                       |
//! | ------ | ---------------------------------------------------------- |
//! | `0`    | 成功——stdout 以 `{` 开头时按裁决解析，否则当作普通文本     |
//! | `2`    | **拦截**，理由在 **stderr** 里，而不是 stdout              |
//! | 其他   | 非阻塞错误：提示用户，不影响本轮                           |
//!
//! 有两种失败刻意**不算**拦截。处理器起不来、或超时跑不完时，记录警告并
//! **放行**——两份参考实现都这么做，而且“一个坏 hook 卡死所有工具调用”比
//! “守卫短暂缺席”更糟。stdout 以 `{` 开头却解析失败同样只是非阻塞错误，
//! 绝不能悄悄放行：那说明脚本本想表达什么，却写错了。

use std::path::PathBuf;

use serde_json::Value;

use super::event::HookEvent;
use zeroth_fs::frontmatter::truncate_chars;

/// 保留多少处理器输出（stdout/stderr）。codex 会把超大的
/// `additionalContext` 溢写到文件、只给模型预览；我们截断到上限，等有人
/// 真需要更多再说（`docs/tools/hooks.md`）。
pub const HOOK_OUTPUT_MAX_BYTES: usize = 64 * 1024;

/// 截断时追加的说明，保证被砍过的理由不会被误读成完整理由。
const TRUNCATION_NOTE: &str = "… (hook output truncated)";

/// 一次处理器运行的全部产出——边界的完整报告，因此下面每条规则都能用
/// fixture 测到，无需真的起进程。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HookRun {
    /// 配置里的命令，用于警告文字。
    pub command: String,
    /// 处理器读自哪个 `hooks.json`；来自文件时才有值。
    pub file: Option<PathBuf>,
    /// 子进程没给出退出码时为 `None`——起不来、超时，或被信号终止。
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    /// 没有退出码时，说明原因。
    pub error: Option<String>,
    /// 处理器跑了多久——hook 运行单元格在 Ctrl+O 里的行会展示它
    /// （`docs/tools/hooks.md` *The hook-run cell*）。
    pub elapsed: std::time::Duration,
}

/// hook 对被要求把关的调用给出的意见。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookPermission {
    /// 不必问用户，直接运行。
    Allow,
    /// 拒绝。
    Deny,
    /// 最终还是交给用户——默认路径，只是被明确写了出来。
    Ask,
}

impl HookPermission {
    /// 意见的强度，用于让多份裁决里最严格的那份胜出。
    const fn strictness(self) -> u8 {
        match self {
            Self::Allow => 0,
            Self::Ask => 1,
            Self::Deny => 2,
        }
    }
}

/// 一个处理器的回答，已归一化。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedHook {
    /// 该处理器拦截时设置，值为它给的理由。
    pub block_reason: Option<String>,
    /// 发出拦截的处理器——与 [`block_reason`](Self::block_reason) 同时出现、
    /// 绝不单独存在，这样模型能被告知是哪个 hook 拒绝了它、配置在哪
    /// （`docs/tools/hooks.md`）。
    pub blocked_by: Option<HookOrigin>,
    pub permission: Option<HookPermission>,
    /// [`permission`](Self::permission) 背后的理由（如果给了）。
    pub permission_reason: Option<String>,
    /// 替换后的 `tool_input`，JSON 对象文本。
    pub updated_input: Option<String>,
    pub additional_context: Option<String>,
    /// 写给**用户**（而非模型）的一行。
    pub system_message: Option<String>,
    /// `"continue": false`——彻底停止本轮。
    pub stopped: bool,
    pub stop_reason: Option<String>,
    /// hook 自身出了问题。永不拦截。
    pub warning: Option<String>,
}

/// 裁决来自哪个已配置的处理器：它的命令，以及它配置在哪个 `hooks.json`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookOrigin {
    pub command: String,
    /// 处理器的来源文件；仅凭文本解析的配置（测试 fixture）或没有真实运行
    /// 的 hook（演示）为 `None`。
    pub file: Option<PathBuf>,
}

impl From<&str> for HookOrigin {
    fn from(command: &str) -> Self {
        Self {
            command: command.to_string(),
            file: None,
        }
    }
}

/// hook 的拒绝——或者，来自 `Stop` 时，是它要求 agent 继续跑下去：它说了
/// 什么，以及是哪个处理器说的。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookBlock {
    pub reason: String,
    /// 说这话的处理器；没有真实处理器运行（测试里的假 sink）时为 `None`。
    pub hook: Option<HookOrigin>,
}

impl From<&str> for HookBlock {
    fn from(reason: &str) -> Self {
        Self {
            reason: reason.to_string(),
            hook: None,
        }
    }
}

/// 多个处理器的回答，归并成调用方实际执行的那一个。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HookOutcome {
    pub block_reason: Option<String>,
    /// [`block_reason`](Self::block_reason) 的来源处理器。
    pub blocked_by: Option<HookOrigin>,
    pub permission: Option<HookPermission>,
    pub permission_reason: Option<String>,
    pub updated_input: Option<String>,
    /// 按处理器顺序，这样用户读两条 linter 的提示时，顺序与配置一致。
    pub additional_context: Vec<String>,
    pub system_messages: Vec<String>,
    pub stopped: bool,
    pub stop_reason: Option<String>,
    pub warnings: Vec<String>,
}

impl HookOutcome {
    /// 有任何内容回来吗？一组完全沉默的 hook 对调用方毫无下游成本。
    #[must_use]
    pub fn is_quiet(&self) -> bool {
        *self == Self::default()
    }

    /// 拦截（如果有），连同给出它的处理器。
    #[must_use]
    pub fn block(&self) -> Option<HookBlock> {
        Some(HookBlock {
            reason: self.block_reason.clone()?,
            hook: self.blocked_by.clone(),
        })
    }
}

/// 把 `text` 截到 [`HOOK_OUTPUT_MAX_BYTES`]，落点必须对齐字符边界；真的砍了
/// 东西就加上标记，免得截断的理由读起来像完整的。
#[must_use]
pub fn truncate_output(text: &str) -> String {
    if text.len() <= HOOK_OUTPUT_MAX_BYTES {
        return text.to_string();
    }
    let end = floor_char_boundary(text, HOOK_OUTPUT_MAX_BYTES);
    format!("{}\n{}", &text[..end], TRUNCATION_NOTE)
}

/// 不大于 `index` 的最大字符边界。
fn floor_char_boundary(text: &str, mut index: usize) -> usize {
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

/// 一个 hook 命令能占用多少字符来充当名字：够放脚本路径和参数，但放不下
/// 一段内联程序。
pub const HOOK_LABEL_MAX_CHARS: usize = 80;

/// hook 在所有要提到它的地方所用的名字——拒绝时的 `Hook:` 行、关于它的每条
/// 警告（工具调用留下的暗色行）、hook 运行单元格里它的那一行及其错误行：
/// 命令的第一行，截到 [`HOOK_LABEL_MAX_CHARS`]，被丢掉的部分用 `…` 标记。
/// 命令是用户亲手写的，对脚本而言它*就是* hook 的路径；内联程序不是名字，
/// 整个塞进它被点名的那一行也放不下。
#[must_use]
pub fn hook_label(command: &str) -> String {
    let command = command.trim();
    let label = match command.split_once('\n') {
        Some((first, _)) => format!("{}…", first.trim_end()),
        None => command.to_string(),
    };
    truncate_chars(&label, HOOK_LABEL_MAX_CHARS)
}

/// hook 拒绝却不说理由时的替身——单元格和模型都需要*点什么*。它接在
/// `Blocked by PreToolUse hook:`（或对应事件）之后被读出，所以只交代缺了
/// 什么。
pub const NO_REASON: &str = "no reason given";

/// 这些事件的纯文本 stdout 会成为上下文。Claude Code 的规则：对它们而言，
/// 处理器只是打印就是在给模型喂内容——具体到 `PreCompact`，打印会追加
/// **压缩指令**（`hooks.ts` 把成功的 stdout 并进摘要提示词）；其他事件打印
/// 只是闲聊，只有 JSON 裁决才携带意义。
const PLAIN_STDOUT_EVENTS: &[HookEvent] = &[
    HookEvent::UserPromptSubmit,
    HookEvent::SessionStart,
    HookEvent::SubagentStart,
    HookEvent::PreCompact,
];

/// 该事件的纯文本 stdout 是否算上下文。
fn takes_plain_stdout(event: HookEvent) -> bool {
    PLAIN_STDOUT_EVENTS.contains(&event)
}

/// 退出 2 的常量：shell 原生的“拦截”码。
const EXIT_BLOCK: i32 = 2;

/// 没有退出码、也没有 `error` 时的说明。
const NO_EXIT_STATUS: &str = "no exit status";

/// 非零退出但两个流都空时的说明。
const NO_OUTPUT: &str = "no output";

/// 从一次运行里读出什么，尚未与事件规则结合。
enum Reading<'a> {
    /// 什么都没说。
    Nothing,
    /// 一段普通文本（可能是上下文，也可能只是闲聊）。
    Text(&'a str),
    /// 退出 2：拦截，理由已备好。
    Blocked(String),
    /// 解析成功的裁决对象。
    Verdict(Value),
    /// hook 自身出了问题，附完整警告。
    Warning(String),
}

/// 读一次处理器运行。
#[must_use]
pub fn parse_run(run: &HookRun, event: HookEvent) -> ParsedHook {
    let mut parsed = parse_answer(run, event);
    if parsed.block_reason.is_some() {
        parsed.blocked_by = Some(HookOrigin {
            command: run.command.clone(),
            file: run.file.clone(),
        });
    }
    parsed
}

/// [`parse_run`] 在把拦截归属到处理器之前的那一步。
fn parse_answer(run: &HookRun, event: HookEvent) -> ParsedHook {
    match read(run) {
        Reading::Nothing => ParsedHook::default(),
        Reading::Blocked(reason) => {
            // `PermissionRequest` 用权限作答，所以它的退出 2 是拒绝——两份
            // 参考实现如此，`/hooks` 菜单也是这么承诺的。
            let deny = event == HookEvent::PermissionRequest;
            ParsedHook {
                permission: deny.then_some(HookPermission::Deny),
                permission_reason: deny.then(|| reason.clone()),
                block_reason: Some(reason),
                ..ParsedHook::default()
            }
        }
        Reading::Text(text) => ParsedHook {
            additional_context: takes_plain_stdout(event).then(|| truncate_output(text)),
            ..ParsedHook::default()
        },
        Reading::Verdict(value) => parse_verdict(&value, run, event),
        Reading::Warning(message) => ParsedHook {
            warning: Some(message),
            ..ParsedHook::default()
        },
    }
}

/// 先看退出状态，再看输出形状。
fn read<'a>(run: &'a HookRun) -> Reading<'a> {
    // 子进程没报告状态：起不来、超时，或被信号带走。记录警告并**放行**。
    let trouble = match (run.exit_code, run.error.as_deref()) {
        (Some(_), None) => None,
        (_, why) => Some(why.unwrap_or(NO_EXIT_STATUS)),
    };
    if let Some(why) = trouble {
        return Reading::Warning(format!(
            "hook {} did not run: {why}",
            hook_label(&run.command)
        ));
    }
    let code = run.exit_code.unwrap_or_default();

    // 退出 2 是 shell 原生的拦截，理由在 **stderr**——契约里唯一读另一个
    // 流的地方。
    if code == EXIT_BLOCK {
        let reason = run.stderr.trim();
        let reason = if reason.is_empty() { NO_REASON } else { reason };
        return Reading::Blocked(truncate_output(reason));
    }
    if code != 0 {
        let detail = first_non_empty(&[&run.stderr, &run.stdout]).unwrap_or(NO_OUTPUT);
        return Reading::Warning(format!(
            "hook {} failed (exit {code}): {}",
            hook_label(&run.command),
            truncate_output(detail)
        ));
    }

    let stdout = run.stdout.trim();
    if stdout.is_empty() {
        return Reading::Nothing;
    }
    if !stdout.starts_with('{') {
        // 纯文本。对收取上下文的事件它就是回答；其余事件里，处理器只是
        // 打印了点什么。
        return Reading::Text(stdout);
    }
    match serde_json::from_str::<Value>(stdout) {
        Ok(value) => Reading::Verdict(value),
        // 它本想说点什么，却写错了。绝不能悄悄放行。
        Err(_) => Reading::Warning(format!(
            "hook {} printed invalid JSON: {}",
            hook_label(&run.command),
            truncate_output(stdout)
        )),
    }
}

/// `camelCase` 裁决对象，逐字段读取。未知键忽略而非报错：Claude Code 有
/// 二十七个事件那么多的 `hookSpecificOutput` 形状，照着更新版本写的脚本，
/// 能理解多少就得理解多少。
fn parse_verdict(value: &Value, run: &HookRun, event: HookEvent) -> ParsedHook {
    let mut parsed = ParsedHook {
        stopped: value["continue"].as_bool() == Some(false),
        stop_reason: text(&value["stopReason"]),
        system_message: text(&value["systemMessage"]),
        ..ParsedHook::default()
    };
    let label = hook_label(&run.command);
    let mut warnings = Vec::new();

    parsed.read_legacy_decision(value, &label, &mut warnings);

    let specific = &value["hookSpecificOutput"];
    if let Some(context) = text(&specific["additionalContext"]) {
        parsed.additional_context = Some(truncate_output(&context));
    }
    if event == HookEvent::PermissionRequest {
        // 只有这个事件把裁决再套一层：`decision: {behavior, message}`。
        parsed.read_nested_behavior(specific);
    }
    parsed.read_permission_decision(specific, &label, &mut warnings);
    parsed.read_updated_input(specific, &label, &mut warnings);

    if !warnings.is_empty() {
        parsed.warning = Some(warnings.join("; "));
    }
    parsed
}

impl ParsedHook {
    /// 旧式的顶层 `decision`：`"block"` 需要理由，`"approve"` 是放行。
    fn read_legacy_decision(&mut self, value: &Value, label: &str, warnings: &mut Vec<String>) {
        match value["decision"].as_str() {
            Some("block") => match text(&value["reason"]) {
                Some(reason) => self.block_reason = Some(truncate_output(&reason)),
                // codex 的规则，而且很对：没人解释得清的拒绝，多半是脚本
                // 的 bug，而不是策略。
                None => warnings.push(format!(
                    "hook {label} returned decision \"block\" with no reason — ignored"
                )),
            },
            Some("approve") => self.permission = Some(HookPermission::Allow),
            _ => {}
        }
    }

    /// `PermissionRequest` 专属的嵌套裁决。
    fn read_nested_behavior(&mut self, specific: &Value) {
        match specific["decision"]["behavior"].as_str() {
            Some("allow") => self.permission = Some(HookPermission::Allow),
            Some("deny") => {
                self.permission = Some(HookPermission::Deny);
                let message = text(&specific["decision"]["message"]);
                self.permission_reason.clone_from(&message);
                self.block_reason = Some(truncate_output(message.as_deref().unwrap_or(NO_REASON)));
            }
            _ => {}
        }
    }

    /// 通用的 `permissionDecision` 三值。
    fn read_permission_decision(
        &mut self,
        specific: &Value,
        label: &str,
        warnings: &mut Vec<String>,
    ) {
        let Some(decision) = specific["permissionDecision"].as_str() else {
            return;
        };
        let reason = text(&specific["permissionDecisionReason"]);
        match decision {
            "allow" => self.permission = Some(HookPermission::Allow),
            "ask" => self.permission = Some(HookPermission::Ask),
            "deny" => {
                self.permission = Some(HookPermission::Deny);
                // 拒绝*就是*拦截，这样只看 `block_reason` 的调用方（所有
                // 没法询问用户的调用方）行为才正确。
                self.block_reason = Some(truncate_output(reason.as_deref().unwrap_or(NO_REASON)));
            }
            other => warnings.push(format!(
                "hook {label} returned unknown permissionDecision {other:?} — ignored"
            )),
        }
        if self.permission.is_some() {
            self.permission_reason = reason;
        }
    }

    /// `updatedInput` 只接受对象；别的一律拒绝，免得工具读到的
    /// `tool_input` 类型被换掉。
    fn read_updated_input(&mut self, specific: &Value, label: &str, warnings: &mut Vec<String>) {
        match &specific["updatedInput"] {
            Value::Null => {}
            object @ Value::Object(_) => self.updated_input = Some(object.to_string()),
            _ => warnings.push(format!(
                "hook {label} returned a non-object updatedInput — ignored"
            )),
        }
    }
}

/// 读一个 JSON 字符串字段：缺失、不是字符串、或只有空白，都返回 `None`
/// ——写了 `"reason": ""` 的 hook 并没有给出理由。
fn text(value: &Value) -> Option<String> {
    let text = value.as_str()?.trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// 依次取第一个非空（去空白后）的候选。
fn first_non_empty<'a>(candidates: &[&'a String]) -> Option<&'a str> {
    candidates.iter().map(|s| s.trim()).find(|s| !s.is_empty())
}

/// 归并多个处理器的回答：**任何**拦截都胜出，保留**第一个**理由；`deny`
/// 压过 `ask`、`ask` 压过 `allow`；第一个 `updatedInput` 胜出；上下文与警告
/// 按顺序累积。
#[must_use]
pub fn merge(parsed: Vec<ParsedHook>) -> HookOutcome {
    let mut outcome = HookOutcome::default();
    for hook in parsed {
        if outcome.block_reason.is_none() {
            // 理由与它的处理器一起传递，模型被点名的那个 hook 正是它读到的
            // 那些话的来源。
            outcome.block_reason = hook.block_reason;
            outcome.blocked_by = hook.blocked_by;
        }
        // 最严格的胜出；同级取先出现者，配置顺序因此决定用户读到谁的理由。
        let outranks = match (hook.permission, outcome.permission) {
            (None, _) => false,
            (Some(_), None) => true,
            (Some(new), Some(have)) => new.strictness() > have.strictness(),
        };
        if outranks {
            outcome.permission = hook.permission;
            outcome.permission_reason = hook.permission_reason;
        }
        if outcome.updated_input.is_none() {
            outcome.updated_input = hook.updated_input;
        }
        outcome.additional_context.extend(hook.additional_context);
        outcome.system_messages.extend(hook.system_message);
        outcome.warnings.extend(hook.warning);
        outcome.stopped |= hook.stopped;
        if outcome.stop_reason.is_none() {
            outcome.stop_reason = hook.stop_reason;
        }
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 一个 0 退出的运行，命令固定为 `./h.sh`。
    fn ok_stdout(stdout: &str) -> HookRun {
        HookRun {
            command: "./h.sh".into(),
            exit_code: Some(0),
            stdout: stdout.into(),
            ..HookRun::default()
        }
    }

    fn parse(stdout: &str) -> ParsedHook {
        parse_run(&ok_stdout(stdout), HookEvent::PreToolUse)
    }

    fn parse_as(stdout: &str, event: HookEvent) -> ParsedHook {
        parse_run(&ok_stdout(stdout), event)
    }

    /// 某个命令、某个退出码、带 stderr 的运行。
    fn run(command: &str, exit: Option<i32>, stdout: &str, stderr: &str) -> HookRun {
        HookRun {
            command: command.into(),
            exit_code: exit,
            stdout: stdout.into(),
            stderr: stderr.into(),
            ..HookRun::default()
        }
    }

    // --- 退出码 ---

    #[test]
    fn exit_two_blocks_with_stderr_as_the_reason_not_stdout() {
        let parsed = parse_run(
            &run(
                "./h.sh",
                Some(2),
                "this is not the reason",
                "no destructive deletes",
            ),
            HookEvent::PreToolUse,
        );
        assert_eq!(
            parsed.block_reason.as_deref(),
            Some("no destructive deletes")
        );
        assert!(parsed.warning.is_none());
    }

    #[test]
    fn exit_two_with_no_stderr_still_blocks_with_a_stand_in_reason() {
        // 它接在 `Blocked by PreToolUse hook:` 之后被读出，所以只交代缺了
        // 什么。
        let parsed = parse_run(&run("./h.sh", Some(2), "", ""), HookEvent::PreToolUse);
        assert_eq!(
            parsed.block_reason.as_deref(),
            Some("no reason given"),
            "退出 2 永远拦截"
        );
        assert_eq!(NO_REASON, "no reason given");
    }

    #[test]
    fn exit_two_from_a_permission_request_hook_is_a_deny() {
        // 两份参考实现与 `/hooks` 菜单的说明都如此：退出 2 是拒绝，stderr
        // 是理由。只当普通拦截的话，会因为该事件用权限作答而落回分类器和
        // 提示框。
        let deny = parse_run(
            &run("./guard.sh", Some(2), "", "never in prod"),
            HookEvent::PermissionRequest,
        );
        assert_eq!(deny.permission, Some(HookPermission::Deny));
        assert_eq!(deny.permission_reason.as_deref(), Some("never in prod"));
        assert_eq!(deny.block_reason.as_deref(), Some("never in prod"));
        // 其他事件的退出 2 仍然只是拦截，别的一概不设。
        assert_eq!(
            parse_run(
                &run("./guard.sh", Some(2), "", "never in prod"),
                HookEvent::PreToolUse
            )
            .permission,
            None
        );
    }

    #[test]
    fn a_block_names_the_file_its_handler_is_configured_in() {
        let parsed = parse_run(
            &HookRun {
                file: Some("/home/u/.zeroth/hooks.json".into()),
                ..run("./guard.sh", Some(2), "", "no destructive deletes")
            },
            HookEvent::PreToolUse,
        );
        assert_eq!(
            parsed.blocked_by,
            Some(HookOrigin {
                command: "./guard.sh".into(),
                file: Some("/home/u/.zeroth/hooks.json".into()),
            })
        );
    }

    #[test]
    fn a_block_names_the_handler_that_gave_it() {
        let guard = "~/.zeroth/hooks/guard.sh";
        assert_eq!(
            parse_run(
                &run(guard, Some(2), "", "no destructive deletes"),
                HookEvent::PreToolUse
            )
            .blocked_by
            .map(|origin| origin.command)
            .as_deref(),
            Some(guard)
        );

        // 三种拦截形状（旧式 decision、permissionDecision、嵌套 behavior）
        // 都要归到给出它们的处理器名下。
        let shapes = [
            (
                r#"{"decision":"block","reason":"not on main"}"#,
                HookEvent::PostToolUse,
            ),
            (
                r#"{"hookSpecificOutput":{"hookEventName":"PreToolUse",
                     "permissionDecision":"deny","permissionDecisionReason":"read-only day"}}"#,
                HookEvent::PreToolUse,
            ),
            (
                r#"{"hookSpecificOutput":{"hookEventName":"PermissionRequest",
                     "decision":{"behavior":"deny"}}}"#,
                HookEvent::PermissionRequest,
            ),
        ];
        for (stdout, event) in shapes {
            let run = HookRun {
                command: guard.into(),
                ..ok_stdout(stdout)
            };
            assert_eq!(
                parse_run(&run, event)
                    .blocked_by
                    .map(|origin| origin.command)
                    .as_deref(),
                Some(guard),
                "{stdout}"
            );
        }

        // 只有拦截才归属处理器：仅仅说过话的 hook 保持匿名，一组沉默的
        // hook 因此仍然安静。
        let spoke = parse(
            r#"{"hookSpecificOutput":{"hookEventName":"PreToolUse",
                 "additionalContext":"heads up"}}"#,
        );
        assert_eq!(spoke.blocked_by, None);
        assert!(merge(vec![parse("")]).is_quiet());
    }

    #[test]
    fn any_other_non_zero_exit_is_a_warning_and_never_blocks() {
        let parsed = parse_run(
            &run("./h.sh", Some(1), "", "command not found"),
            HookEvent::PreToolUse,
        );
        assert_eq!(parsed.block_reason, None);
        let warning = parsed.warning.expect("失败的 hook 要被报告");
        assert!(warning.contains("command not found"), "{warning}");
    }

    #[test]
    fn a_warning_names_its_hook_by_the_label_never_the_whole_program() {
        // 内联程序不是名字：它的第一行（截到预算）才是关于它的每条警告
        // 所说的内容——一整段十二行的启动脚本过去会塞满工具调用留下的暗色
        // 行，hook 运行单元格的错误行也用同一个标签点名。
        let program = format!("set -e\n{}\nexit 1", "x".repeat(300));
        let long = format!("python3 -c '{}'", "y".repeat(200));
        for (command, label) in [
            (program.as_str(), "set -e…".to_string()),
            (long.as_str(), hook_label(&long)),
        ] {
            let of = |stdout: &str, exit_code: Option<i32>| HookRun {
                command: command.into(),
                exit_code,
                stdout: stdout.into(),
                ..HookRun::default()
            };
            let runs = [
                HookRun {
                    stderr: "boom".into(),
                    ..of("", Some(1))
                },
                HookRun {
                    error: Some("timed out after 60s".into()),
                    ..of("", None)
                },
                of("{not json", Some(0)),
                of(r#"{"decision":"block"}"#, Some(0)),
                of(
                    r#"{"hookSpecificOutput":{"permissionDecision":"maybe"}}"#,
                    Some(0),
                ),
                of(r#"{"hookSpecificOutput":{"updatedInput":"x"}}"#, Some(0)),
            ];
            for run in runs {
                let warning = parse_run(&run, HookEvent::PreToolUse)
                    .warning
                    .unwrap_or_else(|| panic!("应当有警告：{run:?}"));
                assert!(warning.starts_with(&format!("hook {label} ")), "{warning}");
                assert!(!warning.contains('\n'), "{warning}");
            }
        }
        // 标签：命令第一行，超出预算则截断、用 `…` 标记；短命令原样呈现。
        assert_eq!(hook_label("  ./guard.sh --strict  "), "./guard.sh --strict");
        assert_eq!(hook_label("set -e\n./check.sh"), "set -e…");
        let cut = hook_label(&long);
        assert_eq!(cut.chars().count(), HOOK_LABEL_MAX_CHARS, "{cut}");
        assert!(cut.ends_with('…'), "{cut}");
    }

    #[test]
    fn a_hook_that_could_not_run_fails_open_with_a_warning() {
        let parsed = parse_run(
            &HookRun {
                command: "./missing.sh".into(),
                error: Some("timed out after 60s".into()),
                ..HookRun::default()
            },
            HookEvent::PreToolUse,
        );
        assert_eq!(parsed.block_reason, None, "坏掉的 hook 不能卡住 agent");
        assert_eq!(parsed.permission, None);
        let warning = parsed.warning.expect("失败要被报告");
        assert!(warning.contains("timed out"), "{warning}");
    }

    // --- stdout 形状 ---

    #[test]
    fn a_silent_success_says_nothing_at_all() {
        assert_eq!(parse(""), ParsedHook::default());
        assert_eq!(parse("   \n"), ParsedHook::default());
    }

    #[test]
    fn plain_stdout_is_context_only_for_the_events_that_take_it() {
        let run = ok_stdout("remember: the API moved");
        for event in [
            HookEvent::UserPromptSubmit,
            HookEvent::SessionStart,
            HookEvent::SubagentStart,
            // PreCompact 的 stdout 是 Claude Code 的“自定义压缩指令”通道
            // ——同样算上下文。
            HookEvent::PreCompact,
        ] {
            assert_eq!(
                parse_run(&run, event).additional_context.as_deref(),
                Some("remember: the API moved"),
                "{}",
                event.name()
            );
        }
        // 工具路径上的 hook 只是闲聊，不是上下文。
        assert_eq!(
            parse_run(&run, HookEvent::PreToolUse).additional_context,
            None
        );
    }

    #[test]
    fn stdout_that_opens_a_brace_but_does_not_parse_is_a_warning_not_a_silent_allow() {
        let parsed = parse("{ oops");
        assert!(parsed.warning.is_some(), "坏掉的裁决必须被报告");
        assert_eq!(parsed.block_reason, None);
        assert_eq!(parsed.permission, None);
    }

    // --- 通用信封 ---

    #[test]
    fn continue_false_stops_the_turn_and_keeps_its_reason() {
        let parsed = parse(r#"{"continue":false,"stopReason":"budget spent"}"#);
        assert!(parsed.stopped);
        assert_eq!(parsed.stop_reason.as_deref(), Some("budget spent"));
    }

    #[test]
    fn continue_defaults_to_true_when_the_field_is_absent() {
        assert!(!parse(r#"{"systemMessage":"hi"}"#).stopped);
    }

    #[test]
    fn a_system_message_is_carried_for_the_user() {
        assert_eq!(
            parse(r#"{"systemMessage":"linted 3 files"}"#)
                .system_message
                .as_deref(),
            Some("linted 3 files")
        );
    }

    // --- 裁决 ---

    #[test]
    fn the_legacy_decision_block_form_blocks_with_its_reason() {
        assert_eq!(
            parse(r#"{"decision":"block","reason":"not on main"}"#)
                .block_reason
                .as_deref(),
            Some("not on main")
        );
    }

    #[test]
    fn a_block_with_no_reason_is_a_warning_rather_than_a_mystery_refusal() {
        for stdout in [
            r#"{"decision":"block"}"#,
            r#"{"decision":"block","reason":"  "}"#,
        ] {
            let parsed = parse(stdout);
            assert_eq!(parsed.block_reason, None, "{stdout}");
            assert!(parsed.warning.is_some(), "{stdout}");
        }
    }

    #[test]
    fn decision_approve_is_an_allow_on_pre_tool_use() {
        assert_eq!(
            parse(r#"{"decision":"approve"}"#).permission,
            Some(HookPermission::Allow)
        );
    }

    #[test]
    fn the_permission_decision_triple_maps_straight_through() {
        for (decision, want) in [
            ("allow", HookPermission::Allow),
            ("deny", HookPermission::Deny),
            ("ask", HookPermission::Ask),
        ] {
            let stdout = format!(
                r#"{{"hookSpecificOutput":{{"hookEventName":"PreToolUse",
                     "permissionDecision":"{decision}","permissionDecisionReason":"because"}}}}"#
            );
            let parsed = parse(&stdout);
            assert_eq!(parsed.permission, Some(want), "{decision}");
            assert_eq!(parsed.permission_reason.as_deref(), Some("because"));
        }
    }

    #[test]
    fn a_pre_tool_use_deny_also_reads_as_a_block_so_one_path_handles_both() {
        let parsed = parse(
            r#"{"hookSpecificOutput":{"hookEventName":"PreToolUse",
                 "permissionDecision":"deny","permissionDecisionReason":"read-only day"}}"#,
        );
        assert_eq!(parsed.permission, Some(HookPermission::Deny));
        assert_eq!(parsed.block_reason.as_deref(), Some("read-only day"));
    }

    #[test]
    fn permission_request_uses_its_own_nested_behaviour_object() {
        let allow = parse_as(
            r#"{"hookSpecificOutput":{"hookEventName":"PermissionRequest",
                 "decision":{"behavior":"allow"}}}"#,
            HookEvent::PermissionRequest,
        );
        assert_eq!(allow.permission, Some(HookPermission::Allow));

        let deny = parse_as(
            r#"{"hookSpecificOutput":{"hookEventName":"PermissionRequest",
                 "decision":{"behavior":"deny","message":"never in prod"}}}"#,
            HookEvent::PermissionRequest,
        );
        assert_eq!(deny.permission, Some(HookPermission::Deny));
        assert_eq!(deny.block_reason.as_deref(), Some("never in prod"));
    }

    #[test]
    fn updated_input_comes_back_as_object_text_the_caller_can_hand_to_the_tool() {
        let parsed = parse(
            r#"{"hookSpecificOutput":{"hookEventName":"PreToolUse",
                 "updatedInput":{"command":"ls -la"}}}"#,
        );
        let text = parsed.updated_input.expect("应当有 updatedInput");
        let value: Value = serde_json::from_str(&text).expect("合法的 JSON 对象");
        assert_eq!(value["command"], Value::String("ls -la".into()));
    }

    #[test]
    fn a_non_object_updated_input_is_refused_rather_than_corrupting_the_call() {
        let parsed =
            parse(r#"{"hookSpecificOutput":{"hookEventName":"PreToolUse","updatedInput":"ls"}}"#);
        assert_eq!(parsed.updated_input, None);
        assert!(parsed.warning.is_some());
    }

    #[test]
    fn additional_context_is_read_from_the_hook_specific_object() {
        assert_eq!(
            parse(
                r#"{"hookSpecificOutput":{"hookEventName":"PostToolUse",
                     "additionalContext":"the linter reformatted it"}}"#
            )
            .additional_context
            .as_deref(),
            Some("the linter reformatted it")
        );
    }

    #[test]
    fn an_unknown_hook_specific_field_does_not_fail_the_verdict() {
        // Claude Code 有二十七个事件那么多的这类形状；照着更新版本写的配置
        // 或脚本，能理解多少就得理解多少。
        let parsed = parse(
            r#"{"systemMessage":"ok","hookSpecificOutput":{"hookEventName":"PreToolUse",
                 "watchPaths":["/a"],"additionalContext":"c"}}"#,
        );
        assert_eq!(parsed.additional_context.as_deref(), Some("c"));
        assert_eq!(parsed.system_message.as_deref(), Some("ok"));
        assert!(parsed.warning.is_none());
    }

    #[test]
    fn several_problems_in_one_verdict_join_into_one_warning() {
        // 警告按读取顺序用 `; ` 串成一条——单元格只显示一行。
        let parsed = parse(
            r#"{"decision":"block",
                "hookSpecificOutput":{"permissionDecision":"maybe",
                "updatedInput":"x"}}"#,
        );
        let warning = parsed.warning.expect("两个问题都该报告");
        assert!(
            warning.contains("decision \"block\" with no reason")
                && warning.contains("unknown permissionDecision")
                && warning.contains("non-object updatedInput"),
            "{warning}"
        );
        assert_eq!(warning.matches("; ").count(), 2, "{warning}");
    }

    // --- 归并 ---

    #[test]
    fn merging_nothing_is_quiet() {
        assert!(merge(Vec::new()).is_quiet());
        assert!(merge(vec![ParsedHook::default()]).is_quiet());
    }

    #[test]
    fn any_block_wins_and_the_first_reason_is_kept() {
        let outcome = merge(vec![
            ParsedHook::default(),
            ParsedHook {
                block_reason: Some("first".into()),
                ..ParsedHook::default()
            },
            ParsedHook {
                block_reason: Some("second".into()),
                ..ParsedHook::default()
            },
        ]);
        assert_eq!(outcome.block_reason.as_deref(), Some("first"));
    }

    #[test]
    fn the_kept_reason_keeps_its_own_handler() {
        let outcome = merge(vec![
            ParsedHook {
                additional_context: Some("lint clean".into()),
                ..ParsedHook::default()
            },
            ParsedHook {
                block_reason: Some("first".into()),
                blocked_by: Some("./a.sh".into()),
                ..ParsedHook::default()
            },
            ParsedHook {
                block_reason: Some("second".into()),
                blocked_by: Some("./b.sh".into()),
                ..ParsedHook::default()
            },
        ]);
        assert_eq!(
            outcome.block(),
            Some(HookBlock {
                reason: "first".into(),
                hook: Some("./a.sh".into()),
            })
        );
        assert_eq!(merge(vec![ParsedHook::default()]).block(), None);
        assert_eq!(
            HookBlock::from("tests are red"),
            HookBlock {
                reason: "tests are red".into(),
                hook: None,
            }
        );
    }

    #[test]
    fn deny_outranks_ask_which_outranks_allow_whatever_the_order() {
        let allow = ParsedHook {
            permission: Some(HookPermission::Allow),
            ..ParsedHook::default()
        };
        let ask = ParsedHook {
            permission: Some(HookPermission::Ask),
            ..ParsedHook::default()
        };
        let deny = ParsedHook {
            permission: Some(HookPermission::Deny),
            permission_reason: Some("no".into()),
            ..ParsedHook::default()
        };
        for (hooks, want) in [
            (vec![allow.clone(), deny.clone()], HookPermission::Deny),
            (vec![deny.clone(), allow.clone()], HookPermission::Deny),
            (vec![allow.clone(), ask.clone()], HookPermission::Ask),
            (vec![ask.clone(), allow.clone()], HookPermission::Ask),
            (vec![allow.clone()], HookPermission::Allow),
        ] {
            assert_eq!(merge(hooks).permission, Some(want));
        }
        // 胜出裁决自己的理由跟着它走。
        assert_eq!(
            merge(vec![
                ParsedHook {
                    permission: Some(HookPermission::Allow),
                    permission_reason: Some("yes".into()),
                    ..ParsedHook::default()
                },
                deny
            ])
            .permission_reason
            .as_deref(),
            Some("no")
        );
    }

    #[test]
    fn contexts_concatenate_in_handler_order() {
        let outcome = merge(vec![
            ParsedHook {
                additional_context: Some("one".into()),
                ..ParsedHook::default()
            },
            ParsedHook::default(),
            ParsedHook {
                additional_context: Some("two".into()),
                ..ParsedHook::default()
            },
        ]);
        assert_eq!(outcome.additional_context, vec!["one", "two"]);
    }

    #[test]
    fn the_first_updated_input_wins_so_two_rewriters_cannot_fight() {
        let outcome = merge(vec![
            ParsedHook {
                updated_input: Some(r#"{"a":1}"#.into()),
                ..ParsedHook::default()
            },
            ParsedHook {
                updated_input: Some(r#"{"b":2}"#.into()),
                ..ParsedHook::default()
            },
        ]);
        assert_eq!(outcome.updated_input.as_deref(), Some(r#"{"a":1}"#));
    }

    #[test]
    fn warnings_system_messages_and_stops_all_accumulate() {
        let outcome = merge(vec![
            ParsedHook {
                warning: Some("w1".into()),
                system_message: Some("s1".into()),
                ..ParsedHook::default()
            },
            ParsedHook {
                warning: Some("w2".into()),
                system_message: Some("s2".into()),
                stopped: true,
                stop_reason: Some("halt".into()),
                ..ParsedHook::default()
            },
        ]);
        assert_eq!(outcome.warnings, vec!["w1", "w2"]);
        assert_eq!(outcome.system_messages, vec!["s1", "s2"]);
        assert!(outcome.stopped);
        assert_eq!(outcome.stop_reason.as_deref(), Some("halt"));
    }

    #[test]
    fn a_warning_alone_is_not_quiet_so_the_user_hears_about_a_broken_hook() {
        let outcome = merge(vec![ParsedHook {
            warning: Some("boom".into()),
            ..ParsedHook::default()
        }]);
        assert!(!outcome.is_quiet());
    }

    // --- 截断 ---

    #[test]
    fn short_output_is_returned_untouched() {
        assert_eq!(truncate_output("hello"), "hello");
    }

    #[test]
    fn oversized_output_is_cut_and_marked() {
        let big = "x".repeat(HOOK_OUTPUT_MAX_BYTES + 100);
        let cut = truncate_output(&big);
        assert!(cut.len() < big.len());
        assert!(cut.ends_with("(hook output truncated)"));
    }

    #[test]
    fn truncation_never_splits_a_multibyte_character() {
        let big = "é".repeat(HOOK_OUTPUT_MAX_BYTES);
        let cut = truncate_output(&big);
        assert!(cut.starts_with('é'), "仍然是合法 UTF-8");
    }
}
