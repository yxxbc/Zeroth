//! hook 可以挂接的十四个生命周期事件，以及它们在配置里的线上名称。
//!
//! 这些名称沿用 Claude Code `HOOK_EVENTS` 的拼写，同时也是 `hooks.json`
//! `"hooks"` 对象的键。因此它们必须原样写成 `PascalCase` 字符串，不能由
//! 枚举名推导：一旦改名，真实配置会悄悄匹配不上，所以这里逐一列出。

/// 一次生命周期中的挂接点（`docs/tools/hooks.md`）。
///
/// 拼写全部取自 Claude Code：它是其事件集合的子集，并且每个变体都会真正触发
/// （`docs/tools/hooks.md`）。配置里写了我们未建模的事件也能正常加载，只是
/// 永远不会触发。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum HookEvent {
    /// 工具调用之前——可以放行、拒绝、转问用户，或改写输入。
    PreToolUse,
    /// 工具调用之后——可以拦截，或给模型补充上下文。
    PostToolUse,
    /// 工具调用**失败**之后。`PostToolUse` 只覆盖成功的情况；这个变体可以
    /// 给模型补充上下文。
    PostToolUseFailure,
    /// 代替用户审批某次调用——可以放行或拒绝。
    PermissionRequest,
    /// 应用想引起用户注意——`permission_prompt`：审批提示已出现在屏幕上。
    /// 仅观察。
    Notification,
    /// 用户提交了提示词——可以拦截，或追加上下文。
    UserPromptSubmit,
    /// 会话打开。
    SessionStart,
    /// 会话正在关闭。
    SessionEnd,
    /// 模型停止作答——可以让它继续。
    Stop,
    /// 本轮以错误而非回答结束。仅观察。
    StopFailure,
    /// 子代理启动。
    SubagentStart,
    /// 子代理结束——可以让它继续。
    SubagentStop,
    /// 一次 `/compact` 摘要回合之前。
    PreCompact,
    /// 摘要回合落地之后。
    PostCompact,
}

/// 让枚举变体与线上名称只在一处声明：`ALL` 的顺序、`name` 的映射都从同一份
/// 列表展开，避免两张表悄悄走偏。
macro_rules! wire_names {
    ($($variant:ident => $wire:literal),+ $(,)?) => {
        /// 全部事件，顺序与 `hooks::HooksFile` 列出的一致。
        pub const ALL: &'static [Self] = &[$(Self::$variant),+];

        /// 线上名称：既是 `hooks.json` 的键，也是 payload 里的
        /// `hook_event_name`。
        #[must_use]
        pub const fn name(self) -> &'static str {
            match self {
                $(Self::$variant => $wire,)+
            }
        }
    };
}

impl HookEvent {
    wire_names! {
        PreToolUse => "PreToolUse",
        PostToolUse => "PostToolUse",
        PostToolUseFailure => "PostToolUseFailure",
        PermissionRequest => "PermissionRequest",
        Notification => "Notification",
        UserPromptSubmit => "UserPromptSubmit",
        SessionStart => "SessionStart",
        SessionEnd => "SessionEnd",
        Stop => "Stop",
        StopFailure => "StopFailure",
        SubagentStart => "SubagentStart",
        SubagentStop => "SubagentStop",
        PreCompact => "PreCompact",
        PostCompact => "PostCompact",
    }

    /// 把 `hooks.json` 的键解析成事件；不认识的名字返回 `None`。
    ///
    /// Claude Code 有三十多个事件，配置里出现 `FileChanged` 之类必须能正常
    /// 加载，只是永远不触发。
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|event| event.name() == name)
    }

    /// 该事件的匹配串是不是**工具名**。
    ///
    /// 只有这些事件的 matcher 才需要额外识别我们工具的 Claude Code 拼写
    /// （见 `hooks::matcher::claude_code_alias`）；其余事件匹配的是代理类型、
    /// 来源、触发方式之类，没有可借用的别名。
    #[must_use]
    pub const fn matches_tool_names(self) -> bool {
        matches!(
            self,
            Self::PreToolUse
                | Self::PostToolUse
                | Self::PostToolUseFailure
                | Self::PermissionRequest
        )
    }
}

#[cfg(test)]
mod tests {
    use super::HookEvent;

    /// 线上名称的完整清单：既是回归基线，也用来交叉验证 `ALL`。
    const EXPECTED: [(&str, HookEvent); 14] = [
        ("PreToolUse", HookEvent::PreToolUse),
        ("PostToolUse", HookEvent::PostToolUse),
        ("PostToolUseFailure", HookEvent::PostToolUseFailure),
        ("PermissionRequest", HookEvent::PermissionRequest),
        ("Notification", HookEvent::Notification),
        ("UserPromptSubmit", HookEvent::UserPromptSubmit),
        ("SessionStart", HookEvent::SessionStart),
        ("SessionEnd", HookEvent::SessionEnd),
        ("Stop", HookEvent::Stop),
        ("StopFailure", HookEvent::StopFailure),
        ("SubagentStart", HookEvent::SubagentStart),
        ("SubagentStop", HookEvent::SubagentStop),
        ("PreCompact", HookEvent::PreCompact),
        ("PostCompact", HookEvent::PostCompact),
    ];

    #[test]
    fn every_event_round_trips_through_its_wire_name() {
        for &event in HookEvent::ALL {
            assert_eq!(HookEvent::from_name(event.name()), Some(event));
        }
    }

    #[test]
    fn an_event_we_do_not_model_is_not_an_error_just_unknown() {
        assert_eq!(HookEvent::from_name("FileChanged"), None);
        // 大小写敏感：线上名称是精确匹配。
        assert_eq!(HookEvent::from_name("pretooluse"), None);
    }

    #[test]
    fn all_lists_every_variant_exactly_once() {
        assert_eq!(HookEvent::ALL.len(), EXPECTED.len());
        assert_eq!(HookEvent::ALL.len(), 14);

        let mut names: Vec<&str> = HookEvent::ALL.iter().map(|event| event.name()).collect();
        let total = names.len();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), total, "ALL 里有重复项");
    }

    #[test]
    fn the_wire_table_matches_the_enum() {
        let listed: Vec<(&str, HookEvent)> = HookEvent::ALL
            .iter()
            .map(|&event| (event.name(), event))
            .collect();
        assert_eq!(listed, EXPECTED);
    }

    #[test]
    fn claude_codes_failure_and_notification_events_are_modelled() {
        // 为 Claude Code 写的配置会提到这几个；它们过去能加载但从不触发
        // （`docs/tools/hooks.md` 的 *Known gaps*）。
        for name in ["PostToolUseFailure", "StopFailure", "Notification"] {
            assert!(HookEvent::from_name(name).is_some(), "{name} 未建模");
        }
    }

    #[test]
    fn a_failed_calls_event_matches_on_the_tool_like_its_success_twin() {
        assert!(HookEvent::PostToolUseFailure.matches_tool_names());
        // StopFailure 匹配错误类型，Notification 匹配通知类型。
        assert!(!HookEvent::StopFailure.matches_tool_names());
        assert!(!HookEvent::Notification.matches_tool_names());
    }
}
