//! 把处理器在 stdout 上的回答读成裁决，并把多份裁决合成一份
//! （`docs/tools/hooks.md`）。
//!
//! 回答的字段是 `camelCase`，与传给处理器的 `snake_case` 载荷正好互为镜像。
//! 退出码与输出一样关键，沿用参考实现的三路约定——现成的脚本都按它写：
//!
//! | 退出码 | 含义                                                         |
//! | ------ | ------------------------------------------------------------ |
//! | `0`    | 成功；stdout 以 `{` 开头则解析成裁决，否则视为一段普通文本   |
//! | `2`    | **拦截**，理由放在 **stderr**，不在 stdout                   |
//! | 其他   | 非阻塞错误：告诉用户，但本轮照常继续                         |
//!
//! 有两类失败故意**不**算拦截：处理器根本没起来，或者超时没跑完——记一条
//! 警告后放行。参考实现都这样，何况让一个坏 hook 卡死所有工具调用，远不如
//! 守卫偶尔缺席。反过来，stdout 以 `{` 开头却解析失败也不能悄悄放行：脚本
//! 明显想表达什么，只是写坏了，这仍属于非阻塞错误。

use std::path::PathBuf;

use serde_json::Value;

use super::event::HookEvent;
use zeroth_fs::frontmatter::truncate_chars;

/// 单个处理器能留下多少输出（stdout 与 stderr 合计）。参考实现会把过大的
/// `additionalContext` 溢写进文件再给模型一个预览；这里先截到上限，真有人
/// 需要更多再补（`docs/tools/hooks.md`）。
pub const HOOK_OUTPUT_MAX_BYTES: usize = 64 * 1024;

/// 真正发生截断时补上的说明，免得半截理由被当成完整理由去读。
const TRUNCATION_NOTE: &str = "… (hook output truncated)";

/// 一次处理器运行产生的全部东西。这里把边界的报告收齐，于是每条规则都能
/// 直接拿 fixture 验证，而不必真的拉起进程。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HookRun {
    /// 配置里写的命令，用于拼警告文字。
    pub command: String,
    /// 这个处理器读自哪个 `hooks.json`；只有来自文件时才有。
    pub file: Option<PathBuf>,
    /// 子进程没有退出码就是 `None`：没启动、超时，或者被信号终止。
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    /// 没有退出码时在这里说明缘由。
    pub error: Option<String>,
    /// 处理器运行了多久；hook 运行单元格在 Ctrl+O 下会展示这一项
    /// （`docs/tools/hooks.md` *The hook-run cell*）。
    pub elapsed: std::time::Duration,
}

/// hook 对被请它把关的那次调用给出的意见。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookPermission {
    /// 别问用户，直接跑。
    Allow,
    /// 不许跑。
    Deny,
    /// 仍然交给用户定夺——默认路径，只是被明确写成了裁决。
    Ask,
}

impl HookPermission {
    /// 意见有多强，用来从多份裁决里挑出最严格的一份。
    const fn strictness(self) -> u8 {
        match self {
            Self::Allow => 0,
            Self::Ask => 1,
            Self::Deny => 2,
        }
    }
}

/// 一个处理器给出的、已归一化的回答。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedHook {
    /// 处理器决定拦截时才有，内容是它给的理由。
    pub block_reason: Option<String>,
    /// 谁发出的拦截。它与 [`block_reason`](Self::block_reason) 同进同退，
    /// 不会单独出现——模型据此知道自己被哪个 hook 拒绝、该去哪儿改配置
    /// （`docs/tools/hooks.md`）。
    pub blocked_by: Option<HookOrigin>,
    pub permission: Option<HookPermission>,
    /// [`permission`](Self::permission) 对应的理由（若有）。
    pub permission_reason: Option<String>,
    /// 改写后的 `tool_input`，以 JSON 对象文本表示。
    pub updated_input: Option<String>,
    pub additional_context: Option<String>,
    /// 给**用户**看、而非给模型看的一行提示。
    pub system_message: Option<String>,
    /// 写了 `"continue": false`：整个回合到此为止。
    pub stopped: bool,
    pub stop_reason: Option<String>,
    /// hook 自己出了毛病。这类问题从不拦截。
    pub warning: Option<String>,
}

/// 一条裁决出自哪个已配置的处理器：它的命令，以及它写在哪个 `hooks.json`
/// 里。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookOrigin {
    pub command: String,
    /// 处理器的来源文件。只从文本解析出来的配置（测试 fixture），或没有
    /// 真正运行的 hook（演示），这里是 `None`。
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

/// 一次拦截；来自 `Stop` 时则表示“让 agent 接着干”。包含对方的话，以及是
/// 哪个处理器说的。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookBlock {
    pub reason: String,
    /// 说出这句话的处理器；没有真实处理器参与（测试里的假 sink）时为
    /// `None`。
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

/// 把多个处理器的回答合并成调用方真正执行的那一份。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HookOutcome {
    pub block_reason: Option<String>,
    /// [`block_reason`](Self::block_reason) 是哪个处理器说的。
    pub blocked_by: Option<HookOrigin>,
    pub permission: Option<HookPermission>,
    pub permission_reason: Option<String>,
    pub updated_input: Option<String>,
    /// 按处理器的先后累积，这样两条 linter 提示读起来仍与配置顺序一致。
    pub additional_context: Vec<String>,
    pub system_messages: Vec<String>,
    pub stopped: bool,
    pub stop_reason: Option<String>,
    pub warnings: Vec<String>,
}

impl HookOutcome {
    /// 是否没有任何内容返回。一组全都沉默的 hook 不会给调用方带来任何
    /// 下游开销。
    #[must_use]
    pub fn is_quiet(&self) -> bool {
        *self == Self::default()
    }

    /// 拦截（如果有），连同发出它的处理器。
    #[must_use]
    pub fn block(&self) -> Option<HookBlock> {
        Some(HookBlock {
            reason: self.block_reason.clone()?,
            hook: self.blocked_by.clone(),
        })
    }

    /// 把另一份回答并入自己：拦截取最早的，权限取最严格的，其余按顺序
    /// 追加。
    fn absorb(&mut self, hook: ParsedHook) {
        if self.block_reason.is_none() {
            // 理由和它的来源处理器一起搬过来，保证模型看到的解释正是它
            // 被点名的那份 hook 说的。
            self.block_reason = hook.block_reason;
            self.blocked_by = hook.blocked_by;
        }

        // 更严格的意见胜出；强度相同时先到者保留，所以配置顺序决定用户
        // 最终读到谁的理由。
        if let Some(new) = hook.permission {
            let outranks = match self.permission {
                None => true,
                Some(current) => new.strictness() > current.strictness(),
            };
            if outranks {
                self.permission = Some(new);
                self.permission_reason = hook.permission_reason;
            }
        }

        if self.updated_input.is_none() {
            self.updated_input = hook.updated_input;
        }
        self.additional_context.extend(hook.additional_context);
        self.system_messages.extend(hook.system_message);
        self.warnings.extend(hook.warning);
        self.stopped |= hook.stopped;
        if self.stop_reason.is_none() {
            self.stop_reason = hook.stop_reason;
        }
    }
}

/// 把 `text` 限到 [`HOOK_OUTPUT_MAX_BYTES`]，切口落在字符边界上；确实砍掉
/// 了内容就追一条标记，以免读到的理由像是完整的。
#[must_use]
pub fn truncate_output(text: &str) -> String {
    if text.len() <= HOOK_OUTPUT_MAX_BYTES {
        return text.to_owned();
    }
    let cut = last_char_boundary(text, HOOK_OUTPUT_MAX_BYTES);
    let mut out = String::from(&text[..cut]);
    out.push('\n');
    out.push_str(TRUNCATION_NOTE);
    out
}

/// 不超过 `limit` 的最大字符边界。
fn last_char_boundary(text: &str, limit: usize) -> usize {
    (0..=limit)
        .rev()
        .find(|&at| text.is_char_boundary(at))
        .unwrap_or(0)
}

/// 一个 hook 命令拿来当名字最多能用多少字符：足以容下脚本路径与参数，但
/// 塞不进一段内联程序。
pub const HOOK_LABEL_MAX_CHARS: usize = 80;

/// 所有需要提到某个 hook 的位置共用的名字——拒绝时的 `Hook:` 行、关于它的
/// 每条警告（工具调用留下的暗色行）、hook 运行单元格里的那一行和它的错误
/// 行。取命令的第一行，限制在 [`HOOK_LABEL_MAX_CHARS`] 内，多出来的部分用
/// `…` 标出。命令是用户亲手写的，对脚本来说它*就是*这个 hook 的路径；而
/// 内联程序不构成名字，整段塞进被点名的那一行也放不下。
#[must_use]
pub fn hook_label(command: &str) -> String {
    let trimmed = command.trim();
    let first_line = match trimmed.split_once('\n') {
        Some((head, _)) => format!("{}…", head.trim_end()),
        None => trimmed.to_owned(),
    };
    truncate_chars(&first_line, HOOK_LABEL_MAX_CHARS)
}

/// hook 拒绝却不肯说明理由时的替代说法——单元格和模型都需要拿到*点什么*。
/// 它紧跟在 `Blocked by PreToolUse hook:`（或相应事件名）之后，因此只交代
/// 缺的是理由本身即可。
pub const NO_REASON: &str = "no reason given";

/// 这些事件的纯文本 stdout 会变成上下文。规则是：对它们来说，处理器哪怕
/// 只是打印也是在给模型喂内容；其中 `PreCompact` 的打印会变成**压缩指令**
/// （`hooks.ts` 会把成功的 stdout 拼进摘要提示词）。其余事件的打印只算闲聊，
/// 只有 JSON 裁决才承载意义。
fn accepts_plain_stdout(event: HookEvent) -> bool {
    matches!(
        event,
        HookEvent::UserPromptSubmit
            | HookEvent::SessionStart
            | HookEvent::SubagentStart
            | HookEvent::PreCompact
    )
}

/// 退出 2——shell 原生的“拦截”码。
const EXIT_BLOCK: i32 = 2;

/// 既没有退出码、也没有 `error` 时的说明。
const NO_EXIT_STATUS: &str = "no exit status";

/// 非零退出、两个流却都空着时的说明。
const NO_OUTPUT: &str = "no output";

/// 一次运行读出来的东西，尚未套用事件相关的规则。
enum Observation<'a> {
    /// 什么也没说。
    Silent,
    /// 一段普通文本（可能是上下文，也可能只是闲聊）。
    Prose(&'a str),
    /// 退出 2：拦截，理由已经备好。
    Denied(String),
    /// 解析成功的裁决对象。
    Ruling(Value),
    /// hook 自己出了问题，附带完整警告。
    Trouble(String),
}

/// 读一次处理器运行。
#[must_use]
pub fn parse_run(run: &HookRun, event: HookEvent) -> ParsedHook {
    let mut parsed = read_run(run, event);
    if parsed.block_reason.is_some() {
        parsed.blocked_by = Some(HookOrigin {
            command: run.command.clone(),
            file: run.file.clone(),
        });
    }
    parsed
}

/// [`parse_run`] 中尚未把拦截归到处理器名下的那一步。
fn read_run(run: &HookRun, event: HookEvent) -> ParsedHook {
    match inspect(run) {
        Observation::Silent => ParsedHook::default(),
        Observation::Denied(reason) => {
            // `PermissionRequest` 是用权限来作答的，所以对它而言退出 2 就是
            // 拒绝——参考实现如此，`/hooks` 菜单也这样承诺。
            let denies = event == HookEvent::PermissionRequest;
            ParsedHook {
                permission: denies.then_some(HookPermission::Deny),
                permission_reason: denies.then(|| reason.clone()),
                block_reason: Some(reason),
                ..ParsedHook::default()
            }
        }
        Observation::Prose(text) => ParsedHook {
            additional_context: accepts_plain_stdout(event).then(|| truncate_output(text)),
            ..ParsedHook::default()
        },
        Observation::Ruling(value) => {
            let mut parsed = ParsedHook::default();
            apply_verdict(&mut parsed, &value, run, event);
            parsed
        }
        Observation::Trouble(message) => ParsedHook {
            warning: Some(message),
            ..ParsedHook::default()
        },
    }
}

/// 判读顺序：先看退出状态，再看输出长什么样。
fn inspect(run: &HookRun) -> Observation<'_> {
    // 子进程没报状态：没起来、超时，或被信号带走。记警告然后**放行**。
    if run.exit_code.is_none() || run.error.is_some() {
        let why = run.error.as_deref().unwrap_or(NO_EXIT_STATUS);
        return Observation::Trouble(format!(
            "hook {} did not run: {why}",
            hook_label(&run.command)
        ));
    }
    let code = run.exit_code.unwrap_or_default();

    // 退出 2 是 shell 原生的拦截，理由在 **stderr** 里——整个契约中唯一去
    // 读另一个流的地方。
    if code == EXIT_BLOCK {
        let trimmed = run.stderr.trim();
        let reason = if trimmed.is_empty() {
            NO_REASON
        } else {
            trimmed
        };
        return Observation::Denied(truncate_output(reason));
    }

    if code != 0 {
        let detail = first_present(&[&run.stderr, &run.stdout]).unwrap_or(NO_OUTPUT);
        return Observation::Trouble(format!(
            "hook {} failed (exit {code}): {}",
            hook_label(&run.command),
            truncate_output(detail)
        ));
    }

    let stdout = run.stdout.trim();
    if stdout.is_empty() {
        return Observation::Silent;
    }
    if !stdout.starts_with('{') {
        // 普通文本。收取上下文的事件把它当回答，其余事件里处理器只是顺手
        // 打印了些什么。
        return Observation::Prose(stdout);
    }
    match serde_json::from_str::<Value>(stdout) {
        Ok(value) => Observation::Ruling(value),
        // 它显然想说点什么，只是写坏了。绝不能悄悄放行。
        Err(_) => Observation::Trouble(format!(
            "hook {} printed invalid JSON: {}",
            hook_label(&run.command),
            truncate_output(stdout)
        )),
    }
}

/// 逐字段读取 `camelCase` 裁决对象。未知键忽略而不报错：`hookSpecificOutput`
/// 的形状跟二十七个事件一样多，照着更新版本写的脚本，能读懂多少就读懂多少。
fn apply_verdict(parsed: &mut ParsedHook, value: &Value, run: &HookRun, event: HookEvent) {
    parsed.stopped = value["continue"].as_bool() == Some(false);
    parsed.stop_reason = text(&value["stopReason"]);
    parsed.system_message = text(&value["systemMessage"]);

    let label = hook_label(&run.command);
    let mut warnings = Vec::new();

    read_legacy_decision(parsed, value, &label, &mut warnings);

    let specific = &value["hookSpecificOutput"];
    if let Some(context) = text(&specific["additionalContext"]) {
        parsed.additional_context = Some(truncate_output(&context));
    }
    if event == HookEvent::PermissionRequest {
        // 只有这个事件把裁决又包了一层：`decision: {behavior, message}`。
        read_nested_behavior(parsed, specific);
    }
    read_permission_decision(parsed, specific, &label, &mut warnings);
    read_updated_input(parsed, specific, &label, &mut warnings);

    if !warnings.is_empty() {
        parsed.warning = Some(warnings.join("; "));
    }
}

/// 旧式顶层 `decision`：`"block"` 必须带理由，`"approve"` 则表示放行。
fn read_legacy_decision(
    parsed: &mut ParsedHook,
    value: &Value,
    label: &str,
    warnings: &mut Vec<String>,
) {
    match value["decision"].as_str() {
        Some("block") => {
            if let Some(reason) = text(&value["reason"]) {
                parsed.block_reason = Some(truncate_output(&reason));
            } else {
                // 参考实现如此，而且有道理：一个没人解释得清的拒绝，多半是
                // 脚本写错了，而不是真在讲策略。
                warnings.push(format!(
                    "hook {label} returned decision \"block\" with no reason — ignored"
                ));
            }
        }
        Some("approve") => parsed.permission = Some(HookPermission::Allow),
        _ => {}
    }
}

/// `PermissionRequest` 专用的嵌套裁决。
fn read_nested_behavior(parsed: &mut ParsedHook, specific: &Value) {
    match specific["decision"]["behavior"].as_str() {
        Some("allow") => parsed.permission = Some(HookPermission::Allow),
        Some("deny") => {
            parsed.permission = Some(HookPermission::Deny);
            let message = text(&specific["decision"]["message"]);
            parsed.permission_reason.clone_from(&message);
            parsed.block_reason = Some(truncate_output(message.as_deref().unwrap_or(NO_REASON)));
        }
        _ => {}
    }
}

/// 通用的三值 `permissionDecision`。
fn read_permission_decision(
    parsed: &mut ParsedHook,
    specific: &Value,
    label: &str,
    warnings: &mut Vec<String>,
) {
    let Some(decision) = specific["permissionDecision"].as_str() else {
        return;
    };
    let reason = text(&specific["permissionDecisionReason"]);
    match decision {
        "allow" => parsed.permission = Some(HookPermission::Allow),
        "ask" => parsed.permission = Some(HookPermission::Ask),
        "deny" => {
            parsed.permission = Some(HookPermission::Deny);
            // 拒绝*就是*拦截；只检查 `block_reason` 的调用方（即那些没法
            // 询问用户的调用方）因此也能得到正确行为。
            parsed.block_reason = Some(truncate_output(reason.as_deref().unwrap_or(NO_REASON)));
        }
        other => warnings.push(format!(
            "hook {label} returned unknown permissionDecision {other:?} — ignored"
        )),
    }
    if parsed.permission.is_some() {
        parsed.permission_reason = reason;
    }
}

/// `updatedInput` 只收对象；别的类型一律退回，免得工具拿到的 `tool_input`
/// 被换成了另一种形状。
fn read_updated_input(
    parsed: &mut ParsedHook,
    specific: &Value,
    label: &str,
    warnings: &mut Vec<String>,
) {
    match &specific["updatedInput"] {
        Value::Null => {}
        object @ Value::Object(_) => parsed.updated_input = Some(object.to_string()),
        _ => warnings.push(format!(
            "hook {label} returned a non-object updatedInput — ignored"
        )),
    }
}

/// 读一个 JSON 字符串字段：缺失、类型不对、或全是空白，都算 `None`——写了
/// `"reason": ""` 的 hook 实际上并没有给出理由。
fn text(value: &Value) -> Option<String> {
    let body = value.as_str()?.trim();
    if body.is_empty() {
        None
    } else {
        Some(body.to_owned())
    }
}

/// 取第一个去空白后非空的候选。
fn first_present<'a>(candidates: &[&'a String]) -> Option<&'a str> {
    candidates
        .iter()
        .map(|candidate| candidate.trim())
        .find(|candidate| !candidate.is_empty())
}

/// 合并多个处理器的回答：**任何**拦截都胜出，并采用**第一个**理由；`deny`
/// 强于 `ask`，`ask` 强于 `allow`；`updatedInput` 取第一个；上下文和警告按
/// 顺序累加。
#[must_use]
pub fn merge(parsed: Vec<ParsedHook>) -> HookOutcome {
    let mut outcome = HookOutcome::default();
    for hook in parsed {
        outcome.absorb(hook);
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 成功退出（0）的一次运行，命令统一写成 `./h.sh`。
    fn success(stdout: &str) -> HookRun {
        HookRun {
            command: "./h.sh".into(),
            exit_code: Some(0),
            stdout: stdout.into(),
            ..HookRun::default()
        }
    }

    fn verdict_of(stdout: &str) -> ParsedHook {
        verdict_for(stdout, HookEvent::PreToolUse)
    }

    fn verdict_for(stdout: &str, event: HookEvent) -> ParsedHook {
        parse_run(&success(stdout), event)
    }

    /// 给定命令、退出码和 stderr 的一次运行。
    fn proc(command: &str, exit: Option<i32>, stdout: &str, stderr: &str) -> HookRun {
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
        let got = parse_run(
            &proc(
                "./h.sh",
                Some(2),
                "this is not the reason",
                "no destructive deletes",
            ),
            HookEvent::PreToolUse,
        );
        let reason = got.block_reason.as_deref();
        assert_eq!(reason, Some("no destructive deletes"));
        assert!(got.warning.is_none());
    }

    #[test]
    fn exit_two_with_no_stderr_still_blocks_with_a_stand_in_reason() {
        // 这句话紧跟在 `Blocked by PreToolUse hook:` 之后，所以只需交代
        // 缺的是哪一部分。
        let got = parse_run(&proc("./h.sh", Some(2), "", ""), HookEvent::PreToolUse);
        assert_eq!(
            got.block_reason.as_deref(),
            Some("no reason given"),
            "退出 2 永远拦截"
        );
        assert_eq!(NO_REASON, "no reason given");
    }

    #[test]
    fn exit_two_from_a_permission_request_hook_is_a_deny() {
        // 两份参考实现和 `/hooks` 菜单都这么说：退出 2 意味着拒绝，stderr
        // 是理由。若只当作普通拦截，该事件改用权限作答，就会落回分类器和
        // 提示框。
        let deny = parse_run(
            &proc("./guard.sh", Some(2), "", "never in prod"),
            HookEvent::PermissionRequest,
        );
        assert_eq!(deny.permission, Some(HookPermission::Deny));
        assert_eq!(deny.permission_reason.as_deref(), Some("never in prod"));
        assert_eq!(deny.block_reason.as_deref(), Some("never in prod"));

        // 换到别的事件，退出 2 仍旧只是拦截，权限字段不该被填。
        let plain = parse_run(
            &proc("./guard.sh", Some(2), "", "never in prod"),
            HookEvent::PreToolUse,
        );
        assert_eq!(plain.permission, None);
    }

    #[test]
    fn a_block_names_the_file_its_handler_is_configured_in() {
        let got = parse_run(
            &HookRun {
                file: Some("/home/u/.zeroth/hooks.json".into()),
                ..proc("./guard.sh", Some(2), "", "no destructive deletes")
            },
            HookEvent::PreToolUse,
        );
        let origin = HookOrigin {
            command: "./guard.sh".into(),
            file: Some("/home/u/.zeroth/hooks.json".into()),
        };
        assert_eq!(got.blocked_by, Some(origin));
    }

    #[test]
    fn a_block_names_the_handler_that_gave_it() {
        let guard = "~/.zeroth/hooks/guard.sh";
        let blamed = |stdout: &str, event| {
            parse_run(
                &HookRun {
                    command: guard.into(),
                    ..success(stdout)
                },
                event,
            )
            .blocked_by
            .map(|origin| origin.command)
        };

        let refused = parse_run(
            &proc(guard, Some(2), "", "no destructive deletes"),
            HookEvent::PreToolUse,
        );
        assert_eq!(
            refused.blocked_by.map(|origin| origin.command).as_deref(),
            Some(guard)
        );

        // 旧式 decision、permissionDecision、嵌套 behavior——三种拦截写法都
        // 必须归到给出它的处理器名下。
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
            assert_eq!(blamed(stdout, event).as_deref(), Some(guard), "{stdout}");
        }

        // 归属只属于拦截：单纯说过话的 hook 不署名，因此一组沉默的 hook
        // 合并后仍然是安静的。
        let spoke = verdict_of(
            r#"{"hookSpecificOutput":{"hookEventName":"PreToolUse",
                 "additionalContext":"heads up"}}"#,
        );
        assert_eq!(spoke.blocked_by, None);
        assert!(merge(vec![verdict_of("")]).is_quiet());
    }

    #[test]
    fn any_other_non_zero_exit_is_a_warning_and_never_blocks() {
        let got = parse_run(
            &proc("./h.sh", Some(1), "", "command not found"),
            HookEvent::PreToolUse,
        );
        assert_eq!(got.block_reason, None, "只有退出 2 才拦截");
        let message = got.warning.expect("失败的 hook 要被报告");
        assert!(message.contains("command not found"), "{message}");
    }

    #[test]
    fn a_warning_names_its_hook_by_the_label_never_the_whole_program() {
        // 一整段内联程序不构成名字；它的第一行（截到预算内）才是每条警告
        // 指向的对象——否则十二行的启动脚本会撑满工具调用下面的暗色行。
        // hook 运行单元格的错误行也复用同一个标签。
        let program = format!("set -e\n{}\nexit 1", "x".repeat(300));
        let long = format!("python3 -c '{}'", "y".repeat(200));
        for (command, label) in [
            (program.as_str(), "set -e…".to_string()),
            (long.as_str(), hook_label(&long)),
        ] {
            let with = |stdout: &str, exit_code: Option<i32>| HookRun {
                command: command.into(),
                exit_code,
                stdout: stdout.into(),
                ..HookRun::default()
            };
            let cases = [
                HookRun {
                    stderr: "boom".into(),
                    ..with("", Some(1))
                },
                HookRun {
                    error: Some("timed out after 60s".into()),
                    ..with("", None)
                },
                with("{not json", Some(0)),
                with(r#"{"decision":"block"}"#, Some(0)),
                with(
                    r#"{"hookSpecificOutput":{"permissionDecision":"maybe"}}"#,
                    Some(0),
                ),
                with(r#"{"hookSpecificOutput":{"updatedInput":"x"}}"#, Some(0)),
            ];
            for case in cases {
                let message = parse_run(&case, HookEvent::PreToolUse)
                    .warning
                    .unwrap_or_else(|| panic!("应当有警告：{case:?}"));
                assert!(message.starts_with(&format!("hook {label} ")), "{message}");
                assert!(!message.contains('\n'), "{message}");
            }
        }

        // 标签的规则：命令首行，超过预算就截断并以 `…` 结尾；短命令保持原样。
        assert_eq!(hook_label("  ./guard.sh --strict  "), "./guard.sh --strict");
        assert_eq!(hook_label("set -e\n./check.sh"), "set -e…");
        let cut = hook_label(&long);
        assert_eq!(cut.chars().count(), HOOK_LABEL_MAX_CHARS, "{cut}");
        assert!(cut.ends_with('…'), "{cut}");
    }

    #[test]
    fn a_hook_that_could_not_run_fails_open_with_a_warning() {
        let got = parse_run(
            &HookRun {
                command: "./missing.sh".into(),
                error: Some("timed out after 60s".into()),
                ..HookRun::default()
            },
            HookEvent::PreToolUse,
        );
        assert_eq!(got.block_reason, None, "坏掉的 hook 不能卡住 agent");
        assert_eq!(got.permission, None);
        let message = got.warning.expect("失败要被报告");
        assert!(message.contains("timed out"), "{message}");
    }

    // --- stdout 形状 ---

    #[test]
    fn a_silent_success_says_nothing_at_all() {
        let empty = ParsedHook::default();
        assert_eq!(verdict_of(""), empty);
        assert_eq!(verdict_of("   \n"), empty);
    }

    #[test]
    fn plain_stdout_is_context_only_for_the_events_that_take_it() {
        let fixture = success("remember: the API moved");
        let taking = [
            HookEvent::UserPromptSubmit,
            HookEvent::SessionStart,
            HookEvent::SubagentStart,
            // PreCompact 的 stdout 走“自定义压缩指令”通道，同样算上下文。
            HookEvent::PreCompact,
        ];
        for event in taking {
            let got = parse_run(&fixture, event);
            assert_eq!(
                got.additional_context.as_deref(),
                Some("remember: the API moved"),
                "{}",
                event.name()
            );
        }

        // 工具路径上的 hook 只是在闲聊，不算上下文。
        let tool_path = parse_run(&fixture, HookEvent::PreToolUse);
        assert_eq!(tool_path.additional_context, None);
    }

    #[test]
    fn stdout_that_opens_a_brace_but_does_not_parse_is_a_warning_not_a_silent_allow() {
        let got = verdict_of("{ oops");
        assert!(got.warning.is_some(), "坏掉的裁决必须被报告");
        assert_eq!(got.block_reason, None);
        assert_eq!(got.permission, None);
    }

    // --- 通用信封 ---

    #[test]
    fn continue_false_stops_the_turn_and_keeps_its_reason() {
        let got = verdict_of(r#"{"continue":false,"stopReason":"budget spent"}"#);
        assert!(got.stopped);
        assert_eq!(got.stop_reason.as_deref(), Some("budget spent"));
    }

    #[test]
    fn continue_defaults_to_true_when_the_field_is_absent() {
        let got = verdict_of(r#"{"systemMessage":"hi"}"#);
        assert!(!got.stopped);
    }

    #[test]
    fn a_system_message_is_carried_for_the_user() {
        let got = verdict_of(r#"{"systemMessage":"linted 3 files"}"#);
        assert_eq!(got.system_message.as_deref(), Some("linted 3 files"));
    }

    // --- 裁决 ---

    #[test]
    fn the_legacy_decision_block_form_blocks_with_its_reason() {
        let got = verdict_of(r#"{"decision":"block","reason":"not on main"}"#);
        assert_eq!(got.block_reason.as_deref(), Some("not on main"));
    }

    #[test]
    fn a_block_with_no_reason_is_a_warning_rather_than_a_mystery_refusal() {
        let cases = [
            r#"{"decision":"block"}"#,
            r#"{"decision":"block","reason":"  "}"#,
        ];
        for stdout in cases {
            let got = verdict_of(stdout);
            assert_eq!(got.block_reason, None, "{stdout}");
            assert!(got.warning.is_some(), "{stdout}");
        }
    }

    #[test]
    fn decision_approve_is_an_allow_on_pre_tool_use() {
        let got = verdict_of(r#"{"decision":"approve"}"#);
        assert_eq!(got.permission, Some(HookPermission::Allow));
    }

    #[test]
    fn the_permission_decision_triple_maps_straight_through() {
        let expected = [
            ("allow", HookPermission::Allow),
            ("deny", HookPermission::Deny),
            ("ask", HookPermission::Ask),
        ];
        for (decision, want) in expected {
            let stdout = format!(
                r#"{{"hookSpecificOutput":{{"hookEventName":"PreToolUse",
                     "permissionDecision":"{decision}","permissionDecisionReason":"because"}}}}"#
            );
            let got = verdict_of(&stdout);
            assert_eq!(got.permission, Some(want), "{decision}");
            assert_eq!(got.permission_reason.as_deref(), Some("because"));
        }
    }

    #[test]
    fn a_pre_tool_use_deny_also_reads_as_a_block_so_one_path_handles_both() {
        let got = verdict_of(
            r#"{"hookSpecificOutput":{"hookEventName":"PreToolUse",
                 "permissionDecision":"deny","permissionDecisionReason":"read-only day"}}"#,
        );
        assert_eq!(got.permission, Some(HookPermission::Deny));
        assert_eq!(got.block_reason.as_deref(), Some("read-only day"));
    }

    #[test]
    fn permission_request_uses_its_own_nested_behaviour_object() {
        let allow = verdict_for(
            r#"{"hookSpecificOutput":{"hookEventName":"PermissionRequest",
                 "decision":{"behavior":"allow"}}}"#,
            HookEvent::PermissionRequest,
        );
        assert_eq!(allow.permission, Some(HookPermission::Allow));

        let deny = verdict_for(
            r#"{"hookSpecificOutput":{"hookEventName":"PermissionRequest",
                 "decision":{"behavior":"deny","message":"never in prod"}}}"#,
            HookEvent::PermissionRequest,
        );
        assert_eq!(deny.permission, Some(HookPermission::Deny));
        assert_eq!(deny.block_reason.as_deref(), Some("never in prod"));
    }

    #[test]
    fn updated_input_comes_back_as_object_text_the_caller_can_hand_to_the_tool() {
        let got = verdict_of(
            r#"{"hookSpecificOutput":{"hookEventName":"PreToolUse",
                 "updatedInput":{"command":"ls -la"}}}"#,
        );
        let rewritten = got.updated_input.expect("应当有 updatedInput");
        let parsed: Value = serde_json::from_str(&rewritten).expect("合法的 JSON 对象");
        assert_eq!(parsed["command"], Value::String("ls -la".into()));
    }

    #[test]
    fn a_non_object_updated_input_is_refused_rather_than_corrupting_the_call() {
        let got = verdict_of(
            r#"{"hookSpecificOutput":{"hookEventName":"PreToolUse","updatedInput":"ls"}}"#,
        );
        assert_eq!(got.updated_input, None);
        assert!(got.warning.is_some());
    }

    #[test]
    fn additional_context_is_read_from_the_hook_specific_object() {
        let got = verdict_of(
            r#"{"hookSpecificOutput":{"hookEventName":"PostToolUse",
                 "additionalContext":"the linter reformatted it"}}"#,
        );
        assert_eq!(
            got.additional_context.as_deref(),
            Some("the linter reformatted it")
        );
    }

    #[test]
    fn an_unknown_hook_specific_field_does_not_fail_the_verdict() {
        // 这类对象有二十七个事件那么多；照着更新版本写的配置或脚本，能
        // 读懂多少就该读懂多少。
        let got = verdict_of(
            r#"{"systemMessage":"ok","hookSpecificOutput":{"hookEventName":"PreToolUse",
                 "watchPaths":["/a"],"additionalContext":"c"}}"#,
        );
        assert_eq!(got.additional_context.as_deref(), Some("c"));
        assert_eq!(got.system_message.as_deref(), Some("ok"));
        assert!(got.warning.is_none());
    }

    #[test]
    fn several_problems_in_one_verdict_join_into_one_warning() {
        // 单元格只放得下一行，所以问题按读取顺序以 `; ` 串起来。
        let got = verdict_of(
            r#"{"decision":"block",
                "hookSpecificOutput":{"permissionDecision":"maybe",
                "updatedInput":"x"}}"#,
        );
        let message = got.warning.expect("两个问题都该报告");
        let names_all = message.contains("decision \"block\" with no reason")
            && message.contains("unknown permissionDecision")
            && message.contains("non-object updatedInput");
        assert!(names_all, "{message}");
        assert_eq!(message.matches("; ").count(), 2, "{message}");
    }

    // --- 归并 ---

    #[test]
    fn merging_nothing_is_quiet() {
        assert!(merge(Vec::new()).is_quiet());
        assert!(merge(vec![ParsedHook::default()]).is_quiet());
    }

    #[test]
    fn any_block_wins_and_the_first_reason_is_kept() {
        let blocked = |reason: &str| ParsedHook {
            block_reason: Some(reason.into()),
            ..ParsedHook::default()
        };
        let merged = merge(vec![
            ParsedHook::default(),
            blocked("first"),
            blocked("second"),
        ]);
        assert_eq!(merged.block_reason.as_deref(), Some("first"));
    }

    #[test]
    fn the_kept_reason_keeps_its_own_handler() {
        let merged = merge(vec![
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
        let kept = HookBlock {
            reason: "first".into(),
            hook: Some("./a.sh".into()),
        };
        assert_eq!(merged.block(), Some(kept));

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
        let permit = |decision, reason: Option<&str>| ParsedHook {
            permission: Some(decision),
            permission_reason: reason.map(str::to_owned),
            ..ParsedHook::default()
        };
        let allow = permit(HookPermission::Allow, None);
        let ask = permit(HookPermission::Ask, None);
        let deny = permit(HookPermission::Deny, Some("no"));

        let orders = [
            (vec![allow.clone(), deny.clone()], HookPermission::Deny),
            (vec![deny.clone(), allow.clone()], HookPermission::Deny),
            (vec![allow.clone(), ask.clone()], HookPermission::Ask),
            (vec![ask.clone(), allow.clone()], HookPermission::Ask),
            (vec![allow.clone()], HookPermission::Allow),
        ];
        for (hooks, want) in orders {
            assert_eq!(merge(hooks).permission, Some(want));
        }

        // 胜出者的理由随它一起留下。
        let winner = merge(vec![allow, deny]);
        assert_eq!(winner.permission_reason.as_deref(), Some("no"));
    }

    #[test]
    fn contexts_concatenate_in_handler_order() {
        let with_context = |body: &str| ParsedHook {
            additional_context: Some(body.into()),
            ..ParsedHook::default()
        };
        let merged = merge(vec![
            with_context("one"),
            ParsedHook::default(),
            with_context("two"),
        ]);
        assert_eq!(merged.additional_context, vec!["one", "two"]);
    }

    #[test]
    fn the_first_updated_input_wins_so_two_rewriters_cannot_fight() {
        let rewriting = |json: &str| ParsedHook {
            updated_input: Some(json.into()),
            ..ParsedHook::default()
        };
        let merged = merge(vec![rewriting(r#"{"a":1}"#), rewriting(r#"{"b":2}"#)]);
        assert_eq!(merged.updated_input.as_deref(), Some(r#"{"a":1}"#));
    }

    #[test]
    fn warnings_system_messages_and_stops_all_accumulate() {
        let first = ParsedHook {
            warning: Some("w1".into()),
            system_message: Some("s1".into()),
            ..ParsedHook::default()
        };
        let second = ParsedHook {
            warning: Some("w2".into()),
            system_message: Some("s2".into()),
            stopped: true,
            stop_reason: Some("halt".into()),
            ..ParsedHook::default()
        };
        let merged = merge(vec![first, second]);
        assert_eq!(merged.warnings, vec!["w1", "w2"]);
        assert_eq!(merged.system_messages, vec!["s1", "s2"]);
        assert!(merged.stopped);
        assert_eq!(merged.stop_reason.as_deref(), Some("halt"));
    }

    #[test]
    fn a_warning_alone_is_not_quiet_so_the_user_hears_about_a_broken_hook() {
        let merged = merge(vec![ParsedHook {
            warning: Some("boom".into()),
            ..ParsedHook::default()
        }]);
        assert!(!merged.is_quiet());
    }

    // --- 截断 ---

    #[test]
    fn short_output_is_returned_untouched() {
        assert_eq!(truncate_output("hello"), "hello");
    }

    #[test]
    fn oversized_output_is_cut_and_marked() {
        let big = "x".repeat(HOOK_OUTPUT_MAX_BYTES + 100);
        let shortened = truncate_output(&big);
        assert!(shortened.len() < big.len());
        assert!(shortened.ends_with("(hook output truncated)"));
    }

    #[test]
    fn truncation_never_splits_a_multibyte_character() {
        let big = "é".repeat(HOOK_OUTPUT_MAX_BYTES);
        let shortened = truncate_output(&big);
        assert!(shortened.starts_with('é'), "仍然是合法 UTF-8");
    }
}
