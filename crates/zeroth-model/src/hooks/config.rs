//! `hooks.json` 的文件格式与 handler 挑选（`docs/tools/hooks.md`）。
//!
//! 结构是 事件 → matcher 组 → handler，与两份参考实现一致：
//!
//! ```json
//! { "hooks": { "PreToolUse": [ { "matcher": "bash|write",
//!     "hooks": [ { "type": "command", "command": "./guard.sh", "timeout": 60 } ] } ] } }
//! ```
//!
//! 解析上有两种刻意区分的态度：
//!
//! - **我们不实现的 handler 类型**（`mcp_tool`、`prompt`、`agent`）和
//!   **我们不建模的事件**是宽容的：照常加载，跳过时给一条警告。codex 也会
//!   解析这些 handler 类型却一个都不实现，而 Claude Code 有二十七个事件、
//!   我们只有十一个，所以一份跨工具共用的配置在这里不能算错误。
//! - **格式坏掉的文件**是错误，不是空配置。把写错的 `hooks.json` 悄悄读成
//!   “没有钩子”，正是用户误以为某道防护在运行、实际却没有的来路。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use super::event::HookEvent;
use super::matcher;

/// 解析后的 `hooks.json`。
///
/// 事件用 map 而不是十一个命名字段，这样我们不认识的键会作为数据原样保留，
/// 而不是让整次解析失败。
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HooksFile {
    /// 有些配置会带的自由文本；读进来但不使用。
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub hooks: BTreeMap<String, Vec<MatcherGroup>>,
}

/// 事件下面的一条 `{ "matcher": …, "hooks": [ … ] }`。
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct MatcherGroup {
    /// 缺失、空串或 `*` 都匹配任何查询——见 [`matcher::matches`]。
    #[serde(default)]
    pub matcher: Option<String>,
    #[serde(default)]
    pub hooks: Vec<HookHandler>,
    /// 这一组读自哪个 `hooks.json`——文件本身从不携带它：
    /// [`HooksFile::with_source`] 会盖章，合并后的配置因此仍知道每个 handler
    /// 来自哪个文件。
    #[serde(skip)]
    pub source: Option<PathBuf>,
}

/// 组里的一个 handler。
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookHandler {
    /// 只实现 `command` 这一种；其余类型照常解析，然后跳过。
    #[serde(rename = "type", default)]
    pub kind: HandlerKind,
    #[serde(default)]
    pub command: Option<String>,
    /// 以秒计。`None` 取 [`CommandHook::DEFAULT_TIMEOUT_SECS`]。
    #[serde(default)]
    pub timeout: Option<u64>,
    /// 钩子运行期间显示的文字。为兼容而解析；实时单元格本身已经说明在等什么。
    #[serde(default)]
    pub status_message: Option<String>,
    /// 发出后不管结果。会解析但**忽略**——v1 的所有钩子都是同步的。
    #[serde(rename = "async", default)]
    pub is_async: bool,
    /// Claude Code 的权限规则预过滤（`"Bash(git *)"`）。我们不求值；照跑
    /// 就等于**超出作者划定的范围**去执行——所以带这个字段的 handler 直接
    /// 跳过并给警告。
    #[serde(rename = "if", default)]
    pub if_condition: Option<String>,
    /// Claude Code 的 shell 选择（`"bash"` / `"powershell"`）。这里一律在
    /// `sh` 下跑；`bash` 足够接近，可以跑，`powershell` 跑不了，跳过并警告。
    #[serde(default)]
    pub shell: Option<String>,
}

/// handler 的 `"type"`。
///
/// 手写 `Deserialize` 而不是 derive：serde 的 `#[serde(other)]` 兜底只在
/// internally tagged 枚举里可用，而这里是从字符串直接反序列化。保留未知名字，
/// 跳过警告才能说清跳的是*哪种*类型。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum HandlerKind {
    /// 一条 shell 命令：唯一会运行的种类。
    #[default]
    Command,
    /// 其他任何值（`mcp_tool`、`prompt`、`agent`）——解析出来，好让与其他
    /// 工具共用的配置能加载，然后跳过并警告。
    Other(String),
}

impl<'de> Deserialize<'de> for HandlerKind {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let name = String::deserialize(deserializer)?;
        Ok(if name == "command" {
            Self::Command
        } else {
            Self::Other(name)
        })
    }
}

/// 一个真的会运行的 handler：`command` 类型，命令存在，并已套上默认值。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandHook {
    pub command: String,
    /// 解析后的超时秒数——永远不是 `None`，runner 因此没有自己的默认值可以
    /// 和这里的值漂移。
    pub timeout_secs: u64,
    pub status_message: Option<String>,
    /// 配置它所在的 `hooks.json`（如果来自文件）。
    pub source: Option<PathBuf>,
}

impl CommandHook {
    /// Claude Code 的 `TOOL_HOOK_EXECUTION_TIMEOUT_MS`——十分钟。之所以长，
    /// 是因为钩子跑一整套测试是正常需求；真正的停止键是轮次里的 Esc，runner
    /// 会轮询它。
    pub const DEFAULT_TIMEOUT_SECS: u64 = 600;
}

/// 一个事件挑出的结果：按顺序要跑的 handler，加上路上发现的配置问题。警告
/// 只提示一次、从不阻塞——一个坏 matcher 不能把能用的 handler 一起拖下水。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Selection {
    pub handlers: Vec<CommandHook>,
    pub warnings: Vec<String>,
}

/// 一个 handler 被跳过的原因。
enum Skip {
    /// 不是 `command` 类型，带着原始类型名。
    ForeignHandler(String),
    /// 带 `if` 条件，带着条件原文。
    Guarded(String),
    /// 要求 powershell。
    PowerShell,
    /// `command` 类型却没给命令。
    NoCommand,
}

impl Skip {
    /// 拼成与旧实现逐字相同的警告文本。
    fn message(&self) -> String {
        match self {
            Self::ForeignHandler(kind) => {
                format!("handler type {kind:?} is not \"command\" — skipped")
            }
            Self::Guarded(condition) => format!(
                "handler has an \"if\" condition ({condition:?}) we don't evaluate — \
                 skipped rather than run unscoped"
            ),
            Self::PowerShell => {
                "handler asks for powershell — skipped (hooks run under sh)".to_string()
            }
            Self::NoCommand => "command handler has no command — skipped".to_string(),
        }
    }
}

impl HooksFile {
    /// 解析一份 `hooks.json` 内容。
    ///
    /// # Errors
    /// 文件不是该结构的合法 JSON 时返回 serde 的报错。调用方把它展示出来，
    /// 然后以“钩子关闭”的状态继续——不像 `PermissionsFile::parse` 那样尽力
    /// 给默认值，因为用户以为在防护、实际却没有，比没有钩子更糟。
    pub fn parse(text: &str) -> Result<Self, String> {
        // 空文件就是空配置，不是解析错误：`: > hooks.json` 正是用户手动关掉
        // 钩子的方式。
        if text.trim().is_empty() {
            return Ok(Self::default());
        }
        serde_json::from_str(text).map_err(|err| err.to_string())
    }

    /// 从 `path` 读来的这一层：每个组都记住它，裁决因此能说出它的钩子配置在
    /// 哪个 `hooks.json`（`docs/tools/hooks.md`）。
    #[must_use]
    pub fn with_source(mut self, path: &Path) -> Self {
        for group in self.hooks.values_mut().flatten() {
            group.source = Some(path.to_path_buf());
        }
        self
    }

    /// 这一层后面接上 `project` 每个事件的 matcher 组——项目配置的并集
    /// （`docs/state/project-config.md`）：纯追加，loader 多给一个条目而已，
    /// 不需要发明优先级规则。所有冲突下游都由 [`Self::select`] 的规则回答：
    /// 重复项按命令去重（本层的副本在前，因此胜出），任何 block 都赢，
    /// `deny` > `ask` > `allow`，context 直接拼接。
    #[must_use]
    pub fn merged(&self, project: &Self) -> Self {
        let mut union = self.clone();
        if union.description.is_none() {
            union.description.clone_from(&project.description);
        }
        for (event, groups) in &project.hooks {
            union
                .hooks
                .entry(event.clone())
                .or_default()
                .extend(groups.iter().cloned());
        }
        union
    }

    /// 这里是不是没有任何可运行的东西？用来把 `/settings` 行报告成不可用，
    /// 而不是摆一个按了也没反应的开关。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        !self
            .hooks
            .values()
            .flatten()
            .flat_map(|group| &group.hooks)
            .any(|handler| handler.kind == HandlerKind::Command)
    }

    /// `event` 为 `query` 挑出的 handler——工具事件用工具名，其余事件用
    /// source/trigger/reason，无事可匹配的事件为 `None`。
    ///
    /// 重复项会被丢弃（先出现的赢）：同一个 handler 同时列在 `"bash"` 和
    /// `"*"` 下只跑**一次**，与 Claude Code 一致，用户放宽 matcher 时不会
    /// 悄悄把 linter 跑两遍。
    #[must_use]
    pub fn select(&self, event: HookEvent, query: Option<&str>) -> Selection {
        let mut selection = Selection::default();
        for group in self.hooks.get(event.name()).into_iter().flatten() {
            selection.take_group(event, query, group);
        }
        selection
    }
}

impl Selection {
    /// 收下一个 matcher 组：先查正则，再判断是否命中，最后逐个收 handler。
    fn take_group(&mut self, event: HookEvent, query: Option<&str>, group: &MatcherGroup) {
        let pattern = group.matcher.as_deref();
        if matcher::invalid_regex(pattern) {
            self.warnings.push(format!(
                "hooks.json: {} matcher {:?} is not a valid regex — skipped",
                event.name(),
                pattern.unwrap_or_default()
            ));
            return;
        }
        if !group_applies(event, pattern, query) {
            return;
        }
        for handler in &group.hooks {
            self.take_handler(event, group, handler);
        }
    }

    /// 收下一个 handler：解析成可运行形式，盖章来源，提示 async，按命令去重。
    fn take_handler(&mut self, event: HookEvent, group: &MatcherGroup, handler: &HookHandler) {
        match handler.resolve() {
            Ok(mut hook) => {
                hook.source.clone_from(&group.source);
                // `"async": true` 会解析，好让与其他工具共用的配置能加载，
                // 但 v1 的钩子全是同步的。就地跑是对这个尚未支持的标志最
                // 安全的解读——另一条路是跳过用户以为已经生效的防护——所以
                // 如实提示，而不是悄悄改掉时序。
                if handler.is_async {
                    self.warnings.push(format!(
                        "hooks.json: {} handler {:?} is \"async\" — run synchronously",
                        event.name(),
                        hook.command
                    ));
                }
                if !self.handlers.iter().any(|h| h.command == hook.command) {
                    self.handlers.push(hook);
                }
            }
            Err(reason) => self
                .warnings
                .push(format!("hooks.json: {} {reason}", event.name())),
        }
    }
}

/// 这个组是否适用于 `query`。
///
/// 无事可匹配的事件（Stop，SessionEnd 的 reason 除外）跑每个组，有没有
/// matcher 都一样——Claude Code 的规则。工具事件的查询还认它的 Claude Code
/// 拼写（`bash` 的 `Bash`——[`matcher::claude_code_alias`]），为参考实现写的
/// 配置因此能选中同一个工具。
fn group_applies(event: HookEvent, pattern: Option<&str>, query: Option<&str>) -> bool {
    let Some(query) = query else {
        return true;
    };
    if matcher::matches(pattern, query) {
        return true;
    }
    event.matches_tool_names()
        && matcher::claude_code_alias(query).is_some_and(|alias| matcher::matches(pattern, alias))
}

impl HookHandler {
    /// 这个 handler 会跑的完整命令（已去首尾空白）；runner 会跳过它时返回
    /// `None`——另一种 handler 类型、没有命令、带 `if` 条件、`powershell`
    /// shell。信任审查问的就是这个（`docs/state/config-review.md`）：被跳过的
    /// handler 根本不会运行，信任它也就没有意义。
    #[must_use]
    pub fn runnable_command(&self) -> Option<String> {
        self.resolve().ok().map(|hook| hook.command)
    }

    /// runner 会执行的 handler 的实际超时。
    #[must_use]
    pub fn runnable_timeout_secs(&self) -> Option<u64> {
        self.resolve().ok().map(|hook| hook.timeout_secs)
    }

    /// 可运行形式，或者跳过它的理由。
    fn resolve(&self) -> Result<CommandHook, String> {
        self.rejection()?;
        Ok(CommandHook {
            command: self.clean_command()?,
            timeout_secs: self.effective_timeout(),
            status_message: self.status_message.clone(),
            source: None,
        })
    }

    /// 先看有没有一票否决的字段。
    fn rejection(&self) -> Result<(), String> {
        if let HandlerKind::Other(name) = &self.kind {
            return Err(Skip::ForeignHandler(name.clone()).message());
        }
        if let Some(condition) = &self.if_condition {
            return Err(Skip::Guarded(condition.clone()).message());
        }
        if self.shell.as_deref() == Some("powershell") {
            return Err(Skip::PowerShell.message());
        }
        Ok(())
    }

    /// 去掉首尾空白的命令；空白或缺失都算没有命令。
    fn clean_command(&self) -> Result<String, String> {
        self.command
            .as_deref()
            .map(str::trim)
            .filter(|command| !command.is_empty())
            .map(str::to_string)
            .ok_or_else(|| Skip::NoCommand.message())
    }

    /// 配置里的超时，0 视为未设置，回落到默认值。
    fn effective_timeout(&self) -> u64 {
        self.timeout
            .filter(|secs| *secs > 0)
            .unwrap_or(CommandHook::DEFAULT_TIMEOUT_SECS)
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::*;

    const SAMPLE: &str = r#"{
      "description": "guards",
      "hooks": {
        "PreToolUse": [
          {
            "matcher": "bash|write",
            "hooks": [
              { "type": "command", "command": "./guard.sh", "timeout": 10,
                "statusMessage": "checking…" }
            ]
          }
        ]
      }
    }"#;

    fn parse(text: &str) -> HooksFile {
        HooksFile::parse(text).expect("fixture should parse")
    }

    /// 一个只有一条 `PreToolUse` 组、命令固定为 `./x.sh` 的配置，matcher 由
    /// 调用方给出。
    fn with_matcher(matcher: &str) -> HooksFile {
        let json = format!(
            r#"{{"hooks":{{"PreToolUse":[{{"matcher":{m},"hooks":[
                 {{"type":"command","command":"./x.sh"}}]}}]}}}}"#,
            m = serde_json::to_string(matcher).unwrap()
        );
        parse(&json)
    }

    /// 该 matcher 是否在 `query` 下选中唯一那条 handler。
    fn selects(matcher: &str, query: &str) -> bool {
        with_matcher(matcher)
            .select(HookEvent::PreToolUse, Some(query))
            .handlers
            .len()
            == 1
    }

    #[test]
    fn the_documented_file_shape_parses_with_every_field() {
        let parsed = parse(SAMPLE);
        assert_eq!(parsed.description.as_deref(), Some("guards"));
        let picked = parsed.select(HookEvent::PreToolUse, Some("bash"));
        assert_eq!(picked.warnings, Vec::<String>::new());
        assert_eq!(
            picked.handlers,
            vec![CommandHook {
                command: "./guard.sh".to_string(),
                timeout_secs: 10,
                status_message: Some("checking…".to_string()),
                source: None,
            }]
        );
    }

    #[test]
    fn a_selected_handler_knows_the_file_it_came_from() {
        // 用户的文件和受信任项目的文件，按 loader 的方式合并：每个 handler
        // 都记住它读自哪个 hooks.json，裁决因此能告诉模型钩子配置在哪。
        let user = Path::new("/home/u/.zeroth/hooks.json");
        let project = Path::new("/repo/.zeroth/hooks.json");
        let combined = parse(SAMPLE).with_source(user).merged(
            &parse(
                r#"{"hooks":{"PreToolUse":[{"hooks":[
                     {"type":"command","command":"./project.sh"}]}]}}"#,
            )
            .with_source(project),
        );
        let files: Vec<(String, Option<PathBuf>)> = combined
            .select(HookEvent::PreToolUse, Some("bash"))
            .handlers
            .into_iter()
            .map(|hook| (hook.command, hook.source))
            .collect();
        assert_eq!(
            files,
            vec![
                ("./guard.sh".to_string(), Some(user.to_path_buf())),
                ("./project.sh".to_string(), Some(project.to_path_buf())),
            ]
        );
        // 只从文本解析出来的配置不属于任何文件。
        let sourced = parse(SAMPLE)
            .select(HookEvent::PreToolUse, Some("bash"))
            .handlers[0]
            .source
            .clone();
        assert_eq!(sourced, None);
    }

    #[test]
    fn a_non_matching_query_selects_nothing() {
        let picked = parse(SAMPLE).select(HookEvent::PreToolUse, Some("read"));
        assert!(picked.handlers.is_empty());
    }

    #[test]
    fn an_event_with_no_entry_selects_nothing() {
        let picked = parse(SAMPLE).select(HookEvent::PostToolUse, Some("bash"));
        assert!(picked.handlers.is_empty());
    }

    #[test]
    fn an_absent_timeout_takes_the_default() {
        let parsed =
            parse(r#"{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"./x.sh"}]}]}}"#);
        let picked = parsed.select(HookEvent::Stop, None);
        assert_eq!(
            picked.handlers[0].timeout_secs,
            CommandHook::DEFAULT_TIMEOUT_SECS
        );
    }

    #[test]
    fn an_event_with_no_match_query_runs_every_group_matcher_or_not() {
        // Stop 没有可匹配的东西；组上的 matcher 不能因此悄悄把它关掉。
        let parsed = parse(
            r#"{"hooks":{"Stop":[{"matcher":"whatever","hooks":[
                 {"type":"command","command":"./x.sh"}]}]}}"#,
        );
        assert_eq!(parsed.select(HookEvent::Stop, None).handlers.len(), 1);
    }

    #[test]
    fn a_handler_type_we_do_not_implement_is_skipped_with_a_warning() {
        let parsed = parse(
            r#"{"hooks":{"PreToolUse":[{"hooks":[
                 {"type":"mcp_tool","command":"ignored"},
                 {"type":"command","command":"./ok.sh"}]}]}}"#,
        );
        let picked = parsed.select(HookEvent::PreToolUse, Some("bash"));
        assert_eq!(picked.handlers.len(), 1, "the command handler still runs");
        assert_eq!(picked.handlers[0].command, "./ok.sh");
        assert_eq!(picked.warnings.len(), 1);
        assert!(
            picked.warnings[0].contains("not \"command\""),
            "{:?}",
            picked.warnings
        );
    }

    #[test]
    fn an_event_name_we_do_not_model_loads_fine_and_never_fires() {
        let parsed = parse(
            r#"{"hooks":{"FileChanged":[{"hooks":[{"type":"command","command":"./x.sh"}]}]}}"#,
        );
        for &event in HookEvent::ALL {
            assert!(parsed.select(event, Some("bash")).handlers.is_empty());
        }
    }

    #[test]
    fn a_command_handler_with_no_command_is_skipped_with_a_warning() {
        let parsed = parse(r#"{"hooks":{"PreToolUse":[{"hooks":[{"type":"command"}]}]}}"#);
        let picked = parsed.select(HookEvent::PreToolUse, Some("bash"));
        assert!(picked.handlers.is_empty());
        assert_eq!(picked.warnings.len(), 1);
        assert!(picked.warnings[0].contains("no command"));
    }

    #[test]
    fn an_uncompilable_matcher_is_skipped_and_warned_not_silently_matched() {
        let parsed = parse(
            r#"{"hooks":{"PreToolUse":[
                 {"matcher":"[","hooks":[{"type":"command","command":"./bad.sh"}]},
                 {"matcher":"bash","hooks":[{"type":"command","command":"./ok.sh"}]}]}}"#,
        );
        let picked = parsed.select(HookEvent::PreToolUse, Some("bash"));
        assert_eq!(picked.handlers.len(), 1);
        assert_eq!(picked.handlers[0].command, "./ok.sh");
        assert_eq!(picked.warnings.len(), 1);
        assert!(picked.warnings[0].contains("not a valid regex"));
    }

    #[test]
    fn the_same_command_matched_twice_runs_once() {
        let parsed = parse(
            r#"{"hooks":{"PreToolUse":[
                 {"matcher":"bash","hooks":[{"type":"command","command":"./lint.sh"}]},
                 {"matcher":"*","hooks":[{"type":"command","command":"./lint.sh"}]}]}}"#,
        );
        let picked = parsed.select(HookEvent::PreToolUse, Some("bash"));
        assert_eq!(picked.handlers.len(), 1);
    }

    #[test]
    fn handlers_keep_their_configured_order_across_groups() {
        let parsed = parse(
            r#"{"hooks":{"PreToolUse":[
                 {"matcher":"bash","hooks":[{"type":"command","command":"./a.sh"}]},
                 {"matcher":"*","hooks":[{"type":"command","command":"./b.sh"}]}]}}"#,
        );
        let picked = parsed.select(HookEvent::PreToolUse, Some("bash"));
        let commands: Vec<&str> = picked
            .handlers
            .iter()
            .map(|handler| handler.command.as_str())
            .collect();
        assert_eq!(commands, vec!["./a.sh", "./b.sh"]);
    }

    #[test]
    fn a_claude_code_spelling_selects_this_apps_tool() {
        // 移植的全部意义在于：为 Claude Code 写的配置在这里原样可用——而
        // 实际配置里最常见的 matcher 就是 `"Bash"`。仍然逐个别名精确相等，
        // 但每个别名也认我们工具的 Claude Code 拼写。
        let cases = [
            ("Bash", "bash"),
            ("Write|Edit", "edit"),
            ("^Bash$", "bash"),
            ("Task", "agent"),
            ("Read", "read"),
            // `Skill` 是参考实现里技能加载器的拼写；审查会话拉进哪些技能的
            // 防护就是照它写的（`docs/tools/skills.md`）。
            ("Skill", "skill"),
            // 参考实现里没有对应拼写——用单元格标题里的名字，也就是用户看到
            // 的名字——各 companion 一一对应（docs/tools/bash-tools.md）。
            ("BashSend", "bashsend"),
            ("BashWait", "bashwait"),
            ("BashKill", "bashkill"),
            ("BashList", "bashlist"),
            ("BashSession", "bash_session"),
            // agent 的 companion 同理（docs/agents/agent-tools.md）。
            ("AgentSend", "agentsend"),
            ("AgentOutput", "agentoutput"),
            ("AgentKill", "agentkill"),
            ("AgentList", "agentlist"),
        ];
        for (matcher, query) in cases {
            assert!(selects(matcher, query), "{matcher:?} must select {query:?}");
        }
        // 仍然是精确匹配：别名只是第二个精确名字，不是前缀规则。
        assert!(
            !selects("Bash", "bashoutput"),
            "a guard on `Bash` is a guard on commands, not on every companion"
        );
        assert!(
            !selects("Bash", "bashsend"),
            "a guard on `Bash` is a guard on commands, not on every companion"
        );
    }

    #[test]
    fn agent_types_are_never_aliased() {
        // 别名表映射的是*工具名*；SubagentStart 的 matcher 卡的是 agent 类型，
        // 后者没有可借用的 Claude Code 拼写。
        let parsed = parse(
            r#"{"hooks":{"SubagentStart":[{"matcher":"Explore","hooks":[
                 {"type":"command","command":"./x.sh"}]}]}}"#,
        );
        assert!(
            parsed
                .select(HookEvent::SubagentStart, Some("explore"))
                .handlers
                .is_empty(),
            "agent types match case-sensitively, no aliases"
        );
    }

    #[test]
    fn a_handler_with_an_if_condition_is_skipped_not_run_unscoped() {
        // Claude Code 的 `if` 字段是权限规则预过滤（`"Bash(git *)"`）。我们
        // 不求值；照跑就会*超出作者划定的范围*，保守的读法是跳过并说明。
        let parsed = parse(
            r#"{"hooks":{"PreToolUse":[{"hooks":[
                 {"type":"command","command":"./scoped.sh","if":"Bash(git *)"},
                 {"type":"command","command":"./ok.sh"}]}]}}"#,
        );
        let picked = parsed.select(HookEvent::PreToolUse, Some("bash"));
        assert_eq!(picked.handlers.len(), 1);
        assert_eq!(picked.handlers[0].command, "./ok.sh");
        assert_eq!(picked.warnings.len(), 1);
        assert!(
            picked.warnings[0].contains("\"if\""),
            "{:?}",
            picked.warnings
        );
    }

    #[test]
    fn a_powershell_handler_is_skipped_and_a_bash_one_runs() {
        let parsed = parse(
            r#"{"hooks":{"PreToolUse":[{"hooks":[
                 {"type":"command","command":"./win.ps1","shell":"powershell"},
                 {"type":"command","command":"./nix.sh","shell":"bash"}]}]}}"#,
        );
        let picked = parsed.select(HookEvent::PreToolUse, Some("bash"));
        assert_eq!(picked.handlers.len(), 1);
        assert_eq!(picked.handlers[0].command, "./nix.sh");
        assert_eq!(picked.warnings.len(), 1);
        assert!(
            picked.warnings[0].contains("powershell"),
            "{:?}",
            picked.warnings
        );
    }

    #[test]
    fn runnable_command_is_the_command_a_handler_would_run() {
        // 信任审查问的就是这个（`docs/state/config-review.md`）：正好是
        // runner 会跑的那些 handler，命令就是它实际会跑的样子。
        let parsed = parse(
            r#"{"hooks":{"Stop":[{"hooks":[
                {"type":"command","command":"  ./fmt.sh  "},
                {"type":"command","command":"   "},
                {"type":"prompt","command":"./never.sh"},
                {"type":"command","command":"./scoped.sh","if":"Bash(git *)"},
                {"type":"command","command":"./ps.ps1","shell":"powershell"},
                {"type":"command","command":"./bash.sh","shell":"bash"}
            ]}]}}"#,
        );
        let commands: Vec<Option<String>> = parsed.hooks["Stop"][0]
            .hooks
            .iter()
            .map(HookHandler::runnable_command)
            .collect();
        assert_eq!(
            commands,
            vec![
                Some("./fmt.sh".to_string()),
                None,
                None,
                None,
                None,
                Some("./bash.sh".to_string()),
            ]
        );
    }

    #[test]
    fn an_empty_file_is_an_empty_config_not_an_error() {
        assert_eq!(HooksFile::parse(""), Ok(HooksFile::default()));
        assert_eq!(HooksFile::parse("  \n "), Ok(HooksFile::default()));
        assert_eq!(HooksFile::parse("{}"), Ok(HooksFile::default()));
    }

    #[test]
    fn a_malformed_file_is_an_error_not_a_silent_empty_config() {
        assert!(HooksFile::parse("{ not json").is_err());
        // 写错的键也能抓到——deny_unknown_fields——用户把 "hooks" 写成
        // "hook" 时会听到报错。
        assert!(HooksFile::parse(r#"{"hook":{}}"#).is_err());
    }

    #[test]
    fn is_empty_reports_whether_anything_can_actually_run() {
        assert!(HooksFile::default().is_empty());
        assert!(parse(r#"{"hooks":{"PreToolUse":[]}}"#).is_empty());
        assert!(parse(r#"{"hooks":{"PreToolUse":[{"hooks":[{"type":"prompt"}]}]}}"#).is_empty());
        assert!(!parse(SAMPLE).is_empty());
    }

    #[test]
    fn merged_unions_the_events_of_both_layers() {
        let user = parse(SAMPLE);
        let project =
            parse(r#"{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"./fmt.sh"}]}]}}"#);
        let combined = user.merged(&project);
        // 用户的事件原样保留……
        assert_eq!(
            combined
                .select(HookEvent::PreToolUse, Some("bash"))
                .handlers[0]
                .command,
            "./guard.sh"
        );
        // ……项目的事件只是 loader 多给的一个条目。
        assert_eq!(
            combined.select(HookEvent::Stop, None).handlers[0].command,
            "./fmt.sh"
        );
        assert!(!combined.is_empty());
    }

    #[test]
    fn merged_appends_project_groups_after_the_users() {
        let user = parse(SAMPLE);
        let project = parse(
            r#"{"hooks":{"PreToolUse":[{"matcher":"bash","hooks":[{"type":"command","command":"./extra.sh"}]}]}}"#,
        );
        let combined = user.merged(&project);
        let commands: Vec<String> = combined
            .select(HookEvent::PreToolUse, Some("bash"))
            .handlers
            .into_iter()
            .map(|handler| handler.command)
            .collect();
        // 并集顺序：用户层在前，项目层追加在后。
        assert_eq!(commands, vec!["./guard.sh", "./extra.sh"]);
    }

    #[test]
    fn a_command_listed_by_both_layers_still_runs_once() {
        let user = parse(SAMPLE);
        let project = parse(
            r#"{"hooks":{"PreToolUse":[{"matcher":"*","hooks":[{"type":"command","command":"./guard.sh"}]}]}}"#,
        );
        let combined = user.merged(&project);
        // `select` 的按命令去重也回答了跨层重复：用户那份（在前）胜出，
        // 防护只跑一次。
        assert_eq!(
            combined
                .select(HookEvent::PreToolUse, Some("bash"))
                .handlers,
            vec![CommandHook {
                command: "./guard.sh".to_string(),
                timeout_secs: 10,
                status_message: Some("checking…".to_string()),
                source: None,
            }]
        );
    }

    #[test]
    fn merged_keeps_the_first_description_present() {
        let user = parse(SAMPLE);
        let project = parse(r#"{"description":"project guards","hooks":{}}"#);
        assert_eq!(user.merged(&project).description.as_deref(), Some("guards"));
        // 用户没有描述时，项目的补上。
        assert_eq!(
            HooksFile::default().merged(&project).description.as_deref(),
            Some("project guards")
        );
    }

    #[test]
    fn merging_two_empty_layers_is_still_empty() {
        let combined = HooksFile::default().merged(&HooksFile::default());
        assert!(combined.is_empty());
    }
}
