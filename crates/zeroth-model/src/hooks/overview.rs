//! 只读 `/hooks` 菜单背后的纯展示树（`docs/tools/hooks-menu.md`）。
//!
//! [`HooksOverview::from_file`] 把解析好的 [`HooksFile`] 消化成菜单浏览的
//! 结构：按注册顺序列出所有已建模事件，每个事件内部再按匹配串合并分组，
//! 且**保留每一个**处理器——包括我们永不运行的种类，因为浏览器的职责是
//! 报告“配置了什么”，而不是“会运行什么”。
//!
//! 各事件的摘要、说明文字与 matcher 标志描述的都是**本 runner** 的语义
//! （`llm/hooks.rs`），不是参考实现的行为。

use super::config::{HandlerKind, HookHandler, HooksFile, MatcherGroup};
use super::event::HookEvent;

/// 匹配一切的分组（`matcher` 缺省或为空）在菜单里的标签，沿用 Claude Code
/// 的 `(all)`。
pub const MATCHER_ALL_LABEL: &str = "(all)";

/// 没有内容可展示的处理器所用的标签：要么是非 command 种类、其内容字段
/// （`prompt`、`url` 等）不在本配置模型里，要么是缺了 command 的 command
/// 处理器。
pub const HOOK_NO_CONTENT_LABEL: &str = "(not set)";

/// 菜单浏览的 `hooks.json` 摘要。打开菜单时由
/// [`HooksOverview::from_file`] 一次性生成，数据源就是 runner 手里那份解析
/// 结果，因此浏览器与派发器不可能各说各话。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HooksOverview {
    /// 按 [`HookEvent::ALL`] 顺序排列的每个已建模事件——无论有没有 hook，
    /// 十四个事件永远都在，菜单因此能列出“可能触发”的全部事件。
    pub events: Vec<EventOverview>,
}

/// 一个事件配置的 hook，已按 matcher 分组。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventOverview {
    pub event: HookEvent,
    /// 该事件的 matcher 组，保持配置里的顺序（首次出现的位置）；共享同一
    /// 匹配串的组会合并——与参考实现的分组方式一致。
    pub matchers: Vec<MatcherOverview>,
}

/// 一行 matcher：一个事件下共享同一匹配串的所有组。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatcherOverview {
    /// 原始匹配串；空串表示匹配一切（显示为 [`MATCHER_ALL_LABEL`]）。
    pub matcher: String,
    pub hooks: Vec<HookOverview>,
}

/// 一个已配置的处理器，已解析成展示用的字符串。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookOverview {
    /// 处理器的 `"type"`——`command`，或我们只解析、从不运行的种类
    /// （`prompt`、`agent` 等）。
    pub kind: String,
    /// 真正的命令文本（没有则为空串）。详情框永远显示它，而不是状态消息。
    pub content: String,
    /// 设了 `statusMessage` 时它的值——在列表行里代替命令显示（即 Claude
    /// Code 的 `getHookDisplayText`）。
    pub status_message: Option<String>,
    /// 对“能运行的、来自文件”的 hook：那个 `hooks.json` 的路径与 hook 本身，
    /// 也就是信任它时记录的内容（`docs/state/config-review.md`）。从不运行的
    /// 处理器、或读自“无文件”的配置，都是 `None`。
    pub trust_key: Option<(String, crate::trust::HookIdentity)>,
    /// 用户是否信任它（见 [`HooksOverview::with_trust`]）；没有
    /// [`trust_key`](Self::trust_key) 时恒为 `false`。
    pub trusted: bool,
}

impl HooksOverview {
    /// 消化一份已解析的配置。配置里点名、但我们未建模的事件不会出现——
    /// 参考实现同样只遍历自己的注册表。
    #[must_use]
    pub fn from_file(file: &HooksFile) -> Self {
        let events = HookEvent::ALL
            .iter()
            .map(|&event| EventOverview {
                event,
                matchers: matchers_for(event, file),
            })
            .collect();
        Self { events }
    }

    /// 逐个询问 `trusted`，为每个能运行的 hook 补上信任状态：参数是它的文件
    /// 与 hook 本身（`docs/state/config-review.md`）。
    #[must_use]
    pub fn with_trust(
        mut self,
        trusted: &dyn Fn(&str, &crate::trust::HookIdentity) -> bool,
    ) -> Self {
        for hook in self.hooks_mut() {
            hook.trusted = match &hook.trust_key {
                Some((source, identity)) => trusted(source, identity),
                None => false,
            };
        }
        self
    }

    /// 有多少个能运行的 hook 尚未被信任——因此不会运行。这是 `/hooks`
    /// 顶栏提示的数字。
    #[must_use]
    pub fn untrusted(&self) -> usize {
        self.hooks()
            .filter(|hook| hook.trust_key.is_some() && !hook.trusted)
            .count()
    }

    /// 已建模事件下配置的处理器总数——`{N} hooks configured` 里的 N。
    #[must_use]
    pub fn total(&self) -> usize {
        self.events.iter().map(EventOverview::count).sum()
    }

    /// 遍历所有事件、所有 matcher 行里的全部 hook。
    fn hooks(&self) -> impl Iterator<Item = &HookOverview> {
        self.events
            .iter()
            .flat_map(|event| &event.matchers)
            .flat_map(|matcher| &matcher.hooks)
    }

    /// [`hooks`](Self::hooks) 的可变版本。
    fn hooks_mut(&mut self) -> impl Iterator<Item = &mut HookOverview> {
        self.events
            .iter_mut()
            .flat_map(|event| &mut event.matchers)
            .flat_map(|matcher| &mut matcher.hooks)
    }
}

/// 把一个事件配置的分组整理成菜单行：按匹配串合并，行序取首次出现的顺序，
/// 同一行内保持配置顺序。
fn matchers_for(event: HookEvent, file: &HooksFile) -> Vec<MatcherOverview> {
    let mut rows: Vec<MatcherOverview> = Vec::new();
    let groups = file.hooks.get(event.name()).map_or(&[][..], Vec::as_slice);
    for group in groups {
        let matcher = group.matcher.clone().unwrap_or_default();
        let row = match rows.iter().position(|row| row.matcher == matcher) {
            Some(index) => index,
            None => {
                rows.push(MatcherOverview {
                    matcher,
                    hooks: Vec::new(),
                });
                rows.len() - 1
            }
        };
        rows[row].hooks.extend(
            group
                .hooks
                .iter()
                .map(|handler| hook_overview(event, group, handler)),
        );
    }
    rows
}

/// 把一个处理器解析成展示结构。
fn hook_overview(event: HookEvent, group: &MatcherGroup, handler: &HookHandler) -> HookOverview {
    HookOverview {
        kind: match &handler.kind {
            HandlerKind::Command => "command".to_string(),
            HandlerKind::Other(name) => name.clone(),
        },
        content: handler
            .command
            .as_deref()
            .map(str::trim)
            .unwrap_or_default()
            .to_string(),
        status_message: handler
            .status_message
            .clone()
            .filter(|message| !message.trim().is_empty()),
        trust_key: trust_key(event, group, handler),
        trusted: false,
    }
}

/// 能运行的 hook 的信任标识：必须既来自某个文件，又能算出身份。
fn trust_key(
    event: HookEvent,
    group: &MatcherGroup,
    handler: &HookHandler,
) -> Option<(String, crate::trust::HookIdentity)> {
    let source = group.source.as_ref()?;
    let identity = crate::trust::hook_identity(event.name(), group, handler)?;
    Some((source.display().to_string(), identity))
}

impl EventOverview {
    /// 该事件各 matcher 行下的处理器数——事件行尾的 `({count})`。
    #[must_use]
    pub fn count(&self) -> usize {
        self.matchers
            .iter()
            .map(|matcher| matcher.hooks.len())
            .sum()
    }

    /// 第三层要列出的处理器：`Some(index)` 取某一行（越界则为空）；
    /// `None` 用于没有 matcher 层级的事件，按行序摊平全部处理器。
    #[must_use]
    pub fn hooks_at(&self, matcher: Option<usize>) -> Vec<&HookOverview> {
        match matcher {
            Some(index) => self
                .matchers
                .get(index)
                .into_iter()
                .flat_map(|row| &row.hooks)
                .collect(),
            None => self.matchers.iter().flat_map(|row| &row.hooks).collect(),
        }
    }
}

impl MatcherOverview {
    /// 行标签：原始匹配串；空串则显示 [`MATCHER_ALL_LABEL`]。
    #[must_use]
    pub fn label(&self) -> &str {
        if self.matcher.is_empty() {
            MATCHER_ALL_LABEL
        } else {
            self.matcher.as_str()
        }
    }
}

impl HookOverview {
    /// 列表行文字：优先状态消息，其次命令，都没有则显示
    /// [`HOOK_NO_CONTENT_LABEL`]。
    #[must_use]
    pub fn display(&self) -> &str {
        match &self.status_message {
            Some(message) => message,
            None if self.content.is_empty() => HOOK_NO_CONTENT_LABEL,
            None => &self.content,
        }
    }
}

const PRE_TOOL_USE_SUMMARY: &str = "Before tool execution";
const POST_TOOL_USE_SUMMARY: &str = "After tool execution";
const POST_TOOL_USE_FAILURE_SUMMARY: &str = "After a tool call fails";
const PERMISSION_REQUEST_SUMMARY: &str = "When a tool call needs permission";
const NOTIFICATION_SUMMARY: &str = "When the app needs your attention";
const USER_PROMPT_SUBMIT_SUMMARY: &str = "When the user submits a prompt";
const SESSION_START_SUMMARY: &str = "When a session starts";
const SESSION_END_SUMMARY: &str = "When the session ends";
const STOP_SUMMARY: &str = "When the model finishes its reply";
const STOP_FAILURE_SUMMARY: &str = "When a turn ends on an error";
const SUBAGENT_START_SUMMARY: &str = "When a subagent is launched";
const SUBAGENT_STOP_SUMMARY: &str = "When a subagent finishes";
const PRE_COMPACT_SUMMARY: &str = "Before context compaction";
const POST_COMPACT_SUMMARY: &str = "After context compaction";

/// 事件的一句话摘要——事件列表的说明列。
#[must_use]
pub const fn event_summary(event: HookEvent) -> &'static str {
    match event {
        HookEvent::PreToolUse => PRE_TOOL_USE_SUMMARY,
        HookEvent::PostToolUse => POST_TOOL_USE_SUMMARY,
        HookEvent::PostToolUseFailure => POST_TOOL_USE_FAILURE_SUMMARY,
        HookEvent::PermissionRequest => PERMISSION_REQUEST_SUMMARY,
        HookEvent::Notification => NOTIFICATION_SUMMARY,
        HookEvent::UserPromptSubmit => USER_PROMPT_SUBMIT_SUMMARY,
        HookEvent::SessionStart => SESSION_START_SUMMARY,
        HookEvent::SessionEnd => SESSION_END_SUMMARY,
        HookEvent::Stop => STOP_SUMMARY,
        HookEvent::StopFailure => STOP_FAILURE_SUMMARY,
        HookEvent::SubagentStart => SUBAGENT_START_SUMMARY,
        HookEvent::SubagentStop => SUBAGENT_STOP_SUMMARY,
        HookEvent::PreCompact => PRE_COMPACT_SUMMARY,
        HookEvent::PostCompact => POST_COMPACT_SUMMARY,
    }
}

// 说明文字按行拼接：一行退出码语义对应一行文本，便于对照维护；拼出来的
// 内容与原先的单个长字符串逐字节一致。
const PRE_TOOL_USE_DESC: &str = concat!(
    "Input to command is the tool call as snake_case JSON (tool_name, tool_input).\n",
    "Exit code 0 - stdout JSON may allow, deny, ask, or rewrite the call\n",
    "Exit code 2 - block the tool call; stderr is the reason the model reads\n",
    "Other exit codes - non-blocking error; the call still runs",
);

const POST_TOOL_USE_DESC: &str = concat!(
    "Input to command is JSON with tool_name, tool_input, and tool_response; runs only after a call that succeeded.\n",
    "Exit code 0 - stdout JSON may block or feed the model extra context\n",
    "Exit code 2 - block; stderr is shown to the model\n",
    "Other exit codes - non-blocking error",
);

const POST_TOOL_USE_FAILURE_DESC: &str = concat!(
    "Input to command is JSON with tool_name, tool_input, and error; runs only after a call that failed.\n",
    "Exit code 0 - stdout JSON may block or feed the model extra context\n",
    "Exit code 2 - block; stderr is shown to the model\n",
    "Other exit codes - non-blocking error",
);

const PERMISSION_REQUEST_DESC: &str = concat!(
    "Runs where the permission prompt or auto-mode classifier would ask.\n",
    "Exit code 0 - stdout JSON may allow or deny in the user's stead (\"ask\" falls back to the prompt)\n",
    "Exit code 2 - deny with stderr as the reason\n",
    "Other exit codes - non-blocking error; the normal prompt asks",
);

const NOTIFICATION_DESC: &str = concat!(
    "Runs when a permission prompt opens, without holding it up; the matcher selects the type (permission_prompt).\n",
    "Fire-and-forget - output and exit codes are ignored",
);

const USER_PROMPT_SUBMIT_DESC: &str = concat!(
    "Input to command is JSON with the submitted prompt text.\n",
    "Exit code 0 - stdout JSON may block the prompt or add context\n",
    "Exit code 2 - block the prompt; stderr is the reason shown\n",
    "Other exit codes - non-blocking error; the prompt goes through",
);

const SESSION_START_DESC: &str = concat!(
    "Runs in the background as the session opens (launch, /resume, /clear) and the first turn waits for it; the matcher selects the source.\n",
    "Exit code 0 - stdout becomes context for the model\n",
    "Exit code 2 - nothing to block; stderr is shown to the user\n",
    "Other exit codes - non-blocking error",
);

const SESSION_END_DESC: &str = concat!(
    "Runs as the conversation closes (/clear, /resume, quit); the matcher selects the reason.\n",
    "Fire-and-forget under a 2s budget - output and exit codes are ignored",
);

const STOP_DESC: &str = concat!(
    "Runs when the model stops answering; an interrupt never fires it.\n",
    "Exit code 0 - a stdout JSON block makes the model keep going (the reason becomes the next user message)\n",
    "Exit code 2 - continue the turn with stderr as the feedback\n",
    "Other exit codes - non-blocking error; the turn ends",
);

const STOP_FAILURE_DESC: &str = concat!(
    "Runs when a turn ends on an error instead of an answer; the matcher selects the error type (rate_limit, server_error, ...).\n",
    "Fire-and-forget - output and exit codes are ignored",
);

const SUBAGENT_START_DESC: &str = concat!(
    "Runs when an Agent-tool subagent launches; the matcher selects the agent type.\n",
    "Exit code 0 - stdout becomes context for the subagent\n",
    "Exit code 2 - nothing to block; stderr is shown to the user\n",
    "Other exit codes - non-blocking error",
);

const SUBAGENT_STOP_DESC: &str = concat!(
    "Runs when a subagent finishes; the matcher selects the agent type.\n",
    "Exit code 0 - a stdout JSON block makes the subagent keep going\n",
    "Exit code 2 - continue its loop with stderr as the feedback\n",
    "Other exit codes - non-blocking error; the subagent finishes",
);

const PRE_COMPACT_DESC: &str = concat!(
    "Runs before a /compact summarization; the matcher selects the trigger (manual, auto).\n",
    "Exit code 0 - stdout becomes extra compaction instructions\n",
    "Exit code 2 - the compaction still runs; stderr is shown to the user\n",
    "Other exit codes - non-blocking error",
);

const POST_COMPACT_DESC: &str = concat!(
    "Runs after a compaction lands; the matcher selects the trigger (manual, auto).\n",
    "Fire-and-forget - nothing it prints reaches the model\n",
    "Exit code 2 - stderr is shown to the user",
);

/// 事件的多行说明：stdin 载荷与退出码语义，按**本** runner 的实现
/// （`docs/tools/hooks.md`），显示在 matcher/hook 标题下方。行与行之间用
/// `\n` 分隔。
#[must_use]
pub const fn event_description(event: HookEvent) -> &'static str {
    match event {
        HookEvent::PreToolUse => PRE_TOOL_USE_DESC,
        HookEvent::PostToolUse => POST_TOOL_USE_DESC,
        HookEvent::PostToolUseFailure => POST_TOOL_USE_FAILURE_DESC,
        HookEvent::PermissionRequest => PERMISSION_REQUEST_DESC,
        HookEvent::Notification => NOTIFICATION_DESC,
        HookEvent::UserPromptSubmit => USER_PROMPT_SUBMIT_DESC,
        HookEvent::SessionStart => SESSION_START_DESC,
        HookEvent::SessionEnd => SESSION_END_DESC,
        HookEvent::Stop => STOP_DESC,
        HookEvent::StopFailure => STOP_FAILURE_DESC,
        HookEvent::SubagentStart => SUBAGENT_START_DESC,
        HookEvent::SubagentStop => SUBAGENT_STOP_DESC,
        HookEvent::PreCompact => PRE_COMPACT_DESC,
        HookEvent::PostCompact => POST_COMPACT_DESC,
    }
}

/// 派发器是否会为该事件传入匹配查询——也就是菜单里带 matcher 层级、详情页
/// 显示 `Matcher:` 行的事件。它对应 `llm/hooks.rs` 的各派发点：工具类事件
/// 匹配工具名，子代理事件匹配代理类型，`SessionStart` 匹配来源，
/// `SessionEnd` 匹配原因，compact 事件匹配触发方式；而 `Stop` 与
/// `UserPromptSubmit` 无论有没有 matcher 都运行自己的分组。
#[must_use]
pub const fn event_has_matchers(event: HookEvent) -> bool {
    !matches!(event, HookEvent::Stop | HookEvent::UserPromptSubmit)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 两个已建模事件、三个分组（其中两个共享 matcher）、四个处理器：
    /// 一个是从不运行的种类，一个带状态消息，另有一个未建模事件下的处理器。
    const SAMPLE: &str = r#"{
      "hooks": {
        "PreToolUse": [
          { "matcher": "bash",
            "hooks": [
              { "type": "command", "command": "./guard.sh",
                "statusMessage": "checking…" },
              { "type": "prompt" }
            ] },
          { "hooks": [ { "type": "command", "command": "./always.sh" } ] },
          { "matcher": "bash",
            "hooks": [ { "type": "command", "command": "./second.sh" } ] }
        ],
        "Stop": [
          { "hooks": [ { "type": "command", "command": "./done.sh" } ] }
        ],
        "FileChanged": [
          { "hooks": [ { "type": "command", "command": "./never.sh" } ] }
        ]
      }
    }"#;

    fn parsed() -> HooksFile {
        HooksFile::parse(SAMPLE).expect("fixture 应能解析")
    }

    fn overview() -> HooksOverview {
        HooksOverview::from_file(&parsed())
    }

    fn event(overview: &HooksOverview, wanted: HookEvent) -> &EventOverview {
        overview
            .events
            .iter()
            .find(|event| event.event == wanted)
            .expect("每个已建模事件都应列出")
    }

    fn contents(row: &MatcherOverview) -> Vec<&str> {
        row.hooks.iter().map(|hook| hook.content.as_str()).collect()
    }

    #[test]
    fn every_modelled_event_is_listed_in_registry_order_hooks_or_none() {
        let listed: Vec<HookEvent> = overview().events.iter().map(|event| event.event).collect();
        assert_eq!(listed, HookEvent::ALL);
    }

    #[test]
    fn the_total_counts_every_handler_of_every_kind_under_modelled_events() {
        // PreToolUse 下 4 个（含被跳过的 `prompt` 种类——它确实被配置了，
        // 浏览器报告的就是配置），Stop 下 1 个；FileChanged 属于未建模事件，
        // 与 runner 不会触发它一样，永远不显示。
        assert_eq!(overview().total(), 5);
    }

    #[test]
    fn groups_sharing_a_matcher_merge_into_one_row_in_first_appearance_order() {
        let overview = overview();
        let pre = event(&overview, HookEvent::PreToolUse);
        let labels: Vec<&str> = pre.matchers.iter().map(MatcherOverview::label).collect();
        assert_eq!(labels, ["bash", MATCHER_ALL_LABEL]);
        assert_eq!(
            contents(&pre.matchers[0]),
            ["./guard.sh", "", "./second.sh"],
            "第二个 bash 组的处理器并入第一行；prompt 种类没有命令可显示"
        );
        assert_eq!(pre.count(), 4);
    }

    #[test]
    fn hooks_at_indexes_one_matcher_row_or_flattens_the_whole_event() {
        let overview = overview();
        let pre = event(&overview, HookEvent::PreToolUse);
        assert_eq!(pre.hooks_at(Some(0)).len(), 3);
        assert_eq!(pre.hooks_at(Some(1)).len(), 1);
        assert!(pre.hooks_at(Some(9)).is_empty(), "越界就是空");
        let flat: Vec<&str> = pre
            .hooks_at(None)
            .iter()
            .map(|hook| hook.content.as_str())
            .collect();
        assert_eq!(flat, ["./guard.sh", "", "./second.sh", "./always.sh"]);
    }

    #[test]
    fn a_handler_resolves_to_kind_content_and_status_message() {
        let overview = overview();
        let pre = event(&overview, HookEvent::PreToolUse);
        let guard = &pre.matchers[0].hooks[0];
        assert_eq!(guard.kind, "command");
        assert_eq!(guard.content, "./guard.sh");
        assert_eq!(guard.status_message.as_deref(), Some("checking…"));

        let skipped = &pre.matchers[0].hooks[1];
        assert_eq!(skipped.kind, "prompt");
        assert_eq!(skipped.content, "");
        assert_eq!(skipped.status_message, None);
    }

    #[test]
    fn the_list_row_shows_the_status_message_else_the_command_else_a_placeholder() {
        let overview = overview();
        let pre = event(&overview, HookEvent::PreToolUse);
        assert_eq!(
            pre.matchers[0].hooks[0].display(),
            "checking…",
            "getHookDisplayText：状态消息代替命令"
        );
        assert_eq!(pre.matchers[0].hooks[2].display(), "./second.sh");
        assert_eq!(pre.matchers[0].hooks[1].display(), HOOK_NO_CONTENT_LABEL);
    }

    #[test]
    fn a_runnable_hook_carries_its_file_identity_and_trust() {
        // `/hooks` 展示与切换的东西（`docs/state/config-review.md`）：能运行
        // 的 hook 报出自己的文件与自身，以及用户是否信任它；永不运行的处理器
        // 两样都没有。
        let source = std::path::Path::new("/home/u/.zeroth/hooks.json");
        let file = parsed().with_source(source);
        let overview = HooksOverview::from_file(&file).with_trust(&|path, hook| {
            path == source.display().to_string() && hook.command == "./guard.sh"
        });

        let pre = event(&overview, HookEvent::PreToolUse);
        let guard = &pre.matchers[0].hooks[0];
        let (path, identity) = guard.trust_key.as_ref().expect("可运行的 hook");
        assert_eq!(path, "/home/u/.zeroth/hooks.json");
        assert_eq!(identity.label(), "PreToolUse · bash");
        assert_eq!(identity.command, "./guard.sh");
        assert!(guard.trusted);

        let second = &pre.matchers[0].hooks[2];
        assert!(second.trust_key.is_some());
        assert!(!second.trusted, "并非每个 hook 都被信任");

        let prompt = &pre.matchers[0].hooks[1];
        assert!(prompt.trust_key.is_none(), "prompt hook 永不运行");
        assert!(!prompt.trusted);

        // 读自“无文件”的配置没有文件可记，因此也没有信任标识。
        let bare = HooksOverview::from_file(&parsed());
        assert!(
            event(&bare, HookEvent::Stop).matchers[0].hooks[0]
                .trust_key
                .is_none()
        );
        assert_eq!(
            overview.untrusted(),
            3,
            "./always.sh、./second.sh、./done.sh"
        );
    }

    #[test]
    fn an_empty_file_still_lists_every_event_at_zero() {
        let overview = HooksOverview::from_file(&HooksFile::default());
        assert_eq!(overview.events.len(), HookEvent::ALL.len());
        assert_eq!(overview.total(), 0);
        assert!(
            overview
                .events
                .iter()
                .all(|event| event.matchers.is_empty())
        );
    }

    #[test]
    fn every_event_carries_a_summary_and_a_multi_line_description() {
        for &event in HookEvent::ALL {
            assert!(
                !event_summary(event).is_empty(),
                "{} 没有摘要",
                event.name()
            );
            assert!(
                event_description(event).contains('\n'),
                "{} 的说明不是多行",
                event.name()
            );
        }
    }

    #[test]
    fn descriptions_keep_their_exact_words_and_line_breaks() {
        // 说明文字是逐行 `concat!` 拼出来的；抽查首尾，确保拼接没有吃掉或
        // 多出换行。
        assert_eq!(
            event_description(HookEvent::PreToolUse),
            "Input to command is the tool call as snake_case JSON (tool_name, tool_input).\n\
             Exit code 0 - stdout JSON may allow, deny, ask, or rewrite the call\n\
             Exit code 2 - block the tool call; stderr is the reason the model reads\n\
             Other exit codes - non-blocking error; the call still runs"
        );
        assert_eq!(
            event_description(HookEvent::Notification),
            "Runs when a permission prompt opens, without holding it up; the matcher \
             selects the type (permission_prompt).\n\
             Fire-and-forget - output and exit codes are ignored"
        );
        assert!(event_description(HookEvent::Stop).ends_with("the turn ends"));
        assert!(!event_description(HookEvent::Stop).ends_with('\n'));
    }

    #[test]
    fn the_matcher_flag_mirrors_the_dispatchers_query() {
        // 派发时不传查询的两个事件，无论有没有 matcher 都会运行分组
        // （`llm/hooks.rs`），菜单因此从不给它们 matcher 层级。
        for &event in HookEvent::ALL {
            let expected = !matches!(event, HookEvent::Stop | HookEvent::UserPromptSubmit);
            assert_eq!(
                event_has_matchers(event),
                expected,
                "{} 的 matcher 标志",
                event.name()
            );
        }
    }
}
