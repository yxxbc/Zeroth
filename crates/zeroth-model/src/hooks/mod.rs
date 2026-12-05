//! 生命周期钩子：把用户自己的命令嵌进 agent 的生命周期
//! （`docs/tools/hooks.md`）。
//!
//! 本模块只承担**纯逻辑**那一半：`hooks.json` 的格式、事件如何挑出要跑的
//! handler、每个事件写进 handler stdin 的 JSON，以及 handler stdout 解析出的
//! 裁决（连同把多个裁决并成一条的规则）。这里不碰进程——handler 抓到的
//! stdout 以 `String` 形式送进来——所以每条规则都能拿固定样本做单元测试，
//! 与 `session`、`history` 各自处理 JSONL 格式时的切分方式相同。真正拉起
//! 进程属于边界层的职责（`llm::hooks`）。
//!
//! 线上协议照搬 **Claude Code**，没有另起炉灶；codex 的 `hooks` crate 对着
//! 的也是同一份协议（它的引擎类型名字就叫 `ClaudeHooksEngine`）。因此，为
//! 这两者写的钩子脚本放到这里可以原样使用。协议两半的拼写并不一致，两份
//! 参考实现都承认这种不对称，所以这里也照原样保留：**payload 是
//! `snake_case`**，**裁决是 `camelCase`**。
//!
//! - `event`   —— 十一个 [`HookEvent`] 以及它们的线上名称。
//! - `config`  —— `hooks.json` 的格式，以及 handler 的挑选。
//! - `matcher` —— 一次匹配查询会选中哪些 handler。
//! - `payload` —— 各事件写到 stdin 的 JSON。
//! - `verdict` —— 解析单个 handler 的回答，并合并多个回答。
//! - `overview` —— 只读 `/hooks` 菜单所浏览的展示树
//!   （`docs/tools/hooks-menu.md`）。
//! - `report`  —— 一次事件的钩子做了什么，也就是对话里
//!   `● Ran 1 Stop hook` 单元格呈现的内容（`docs/tools/hooks.md`
//!   *The hook-run cell*）。

mod config;
mod event;
mod matcher;
mod overview;
mod payload;
mod report;
mod verdict;

pub use self::config::{CommandHook, HandlerKind, HookHandler, HooksFile, MatcherGroup, Selection};
pub use self::event::HookEvent;
pub use self::matcher::{claude_code_alias, constraint, invalid_regex, matches};
pub use self::overview::{
    EventOverview, HOOK_NO_CONTENT_LABEL, HookOverview, HooksOverview, MATCHER_ALL_LABEL,
    MatcherOverview, event_description, event_has_matchers, event_summary,
};
pub use self::payload::{
    HookContext, notification_payload, permission_request_payload, post_compact_payload,
    post_tool_use_failure_payload, post_tool_use_payload, pre_compact_payload,
    pre_tool_use_payload, session_end_payload, session_start_payload, stop_failure_payload,
    stop_payload, subagent_start_payload, subagent_stop_payload, user_prompt_submit_payload,
};
pub use self::report::{HookReport, HookSaid, RanHook};
pub use self::verdict::{
    HOOK_LABEL_MAX_CHARS, HOOK_OUTPUT_MAX_BYTES, HookBlock, HookOrigin, HookOutcome,
    HookPermission, HookRun, NO_REASON, ParsedHook, hook_label, merge, parse_run, truncate_output,
};
