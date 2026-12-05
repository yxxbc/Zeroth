//! 每个事件写进处理器 **stdin** 的 JSON（`docs/tools/hooks.md`）。
//!
//! 这里所有字段名都刻意用 `snake_case`：载荷这一半的契约是 `snake_case`，
//! 裁决那一半是 `camelCase`，两份参考实现在这个不对称上完全一致。给 Claude
//! Code 写的 hook 脚本会读 `.tool_name`、`.tool_input`，所以这些拼写正是本
//! 模块存在的意义，测试里也逐字断言。
//!
//! 每份载荷都带同一组基底字段——`session_id`、`transcript_path`、`cwd`、
//! `model`、`permission_mode`，以及可选的 `agent_id` / `agent_type`（它们告诉
//! hook：这次动手的是**子代理**）。

use serde_json::{Map, Value, json};

use super::event::HookEvent;

/// 每份载荷都要重复的会话级事实。在边界处（cwd、模型名与 rollout 路径都已知
/// 的地方）构造一次，再复制进各个事件。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HookContext {
    /// 会话 id——也就是其 rollout 文件的 id、`--resume` 接受的句柄（沿用
    /// Claude Code 的含义：`/clear` 会开一个新的，`/resume` 则采用被恢复文件
    /// 的那个）。录制器移动时，边界会实时发布它（`docs/tools/hooks.md`）；
    /// 这里只是发布之前的兜底值。
    pub session_id: String,
    /// 本次对话正在写入的 rollout 文件；没有在录时为空。想要 transcript 的
    /// hook 从这里取。
    pub transcript_path: Option<String>,
    pub cwd: String,
    pub model: String,
    /// `manual` / `edit` / `auto` / `master`；权限门整体关闭时为 `None`。
    pub permission_mode: Option<String>,
    /// **子代理**动手时设置：Claude Code 自己的规则是，hook 靠 `agent_id`
    /// 是否存在来区分子代理调用与主线程调用。
    pub agent_id: Option<String>,
    pub agent_type: Option<String>,
    /// 会话的 scratchpad（`docs/tools/scratchpad.md`），即 Claude Code 通用的
    /// `scratchpad_dir`——既然 `session_id` 跟着对话走而不是跟着进程走，hook
    /// 就靠它找到会话的临时目录树。会话没有时省略该字段。
    pub scratchpad_dir: Option<String>,
}

/// 载荷构造器：先铺好基底字段，再按事件追加自己的键，最后序列化成一行
/// JSON。键的插入顺序不影响结果（`serde_json::Map` 默认有序）。
struct Payload(Map<String, Value>);

impl Payload {
    /// 铺好所有载荷共有的基底字段，并盖上 `hook_event_name`。
    fn base(ctx: &HookContext, event: HookEvent) -> Self {
        let mut fields = Map::new();
        fields.insert("session_id".into(), json!(ctx.session_id));
        // 没有 rollout 时显式写 null 而不是省略——沿用 codex 的
        // `NullableString`，脚本才能分清“没有 transcript”与“字段缺失，多半是
        // 旧版本”。
        fields.insert("transcript_path".into(), json!(ctx.transcript_path));
        fields.insert("cwd".into(), json!(ctx.cwd));
        fields.insert("model".into(), json!(ctx.model));
        fields.insert(
            "permission_mode".into(),
            json!(ctx.permission_mode.as_deref().unwrap_or("disabled")),
        );
        fields.insert("hook_event_name".into(), json!(event.name()));
        let mut payload = Self(fields);
        // 主代理**省略**这些字段而不是写 null——“存在”本身就是信号。
        payload = payload
            .with_optional("agent_id", ctx.agent_id.as_deref())
            .with_optional("agent_type", ctx.agent_type.as_deref())
            .with_optional("scratchpad_dir", ctx.scratchpad_dir.as_deref());
        payload
    }

    /// 追加一个字段。
    fn with(mut self, key: &str, value: Value) -> Self {
        self.0.insert(key.to_string(), value);
        self
    }

    /// 仅在值存在时追加字段。
    fn with_optional(self, key: &str, value: Option<&str>) -> Self {
        match value {
            Some(value) => self.with(key, json!(value)),
            None => self,
        }
    }

    /// 序列化成一行 JSON 文本。
    fn into_json(self) -> String {
        Value::Object(self.0).to_string()
    }
}

/// 把模型给的参数串解析成 JSON **对象**——线上 `tool_input` 就该是对象。
/// 参数以字符串形式到达；任何不是 JSON 对象的东西（模型输出跑偏）都退化成
/// `{}`，而不是把字段类型换掉、让 `jq '.tool_input.command'` 失效。
fn as_object(arguments: &str) -> Value {
    match serde_json::from_str::<Value>(arguments) {
        Ok(object @ Value::Object(_)) => object,
        _ => Value::Object(Map::new()),
    }
}

/// `PreToolUse` / `PermissionRequest` 共用的工具调用载荷：此时调用**尚未**
/// 运行，`tool_input` 是“将要运行”的内容。
fn tool_call_payload(
    ctx: &HookContext,
    event: HookEvent,
    tool_name: &str,
    arguments: &str,
    tool_use_id: &str,
) -> String {
    Payload::base(ctx, event)
        .with("tool_name", json!(tool_name))
        .with("tool_input", as_object(arguments))
        .with("tool_use_id", json!(tool_use_id))
        .into_json()
}

/// `PreToolUse`——调用运行之前。
#[must_use]
pub fn pre_tool_use_payload(
    ctx: &HookContext,
    tool_name: &str,
    arguments: &str,
    tool_use_id: &str,
) -> String {
    tool_call_payload(
        ctx,
        HookEvent::PreToolUse,
        tool_name,
        arguments,
        tool_use_id,
    )
}

/// `PermissionRequest`——这次调用即将交给用户定夺。
#[must_use]
pub fn permission_request_payload(
    ctx: &HookContext,
    tool_name: &str,
    arguments: &str,
    tool_use_id: &str,
) -> String {
    tool_call_payload(
        ctx,
        HookEvent::PermissionRequest,
        tool_name,
        arguments,
        tool_use_id,
    )
}

/// `PostToolUse`——调用跑完了，`tool_response` 装着它的产出。
///
/// 我们的工具返回文本而不是结构化结果，因此响应是一个对象：文本放在
/// `output`，旁边是 `success` 标志。脚本读到的是稳定形状，而不是“有时是
/// 字符串、有时是对象”。
#[must_use]
pub fn post_tool_use_payload(
    ctx: &HookContext,
    tool_name: &str,
    arguments: &str,
    output: &str,
    ok: bool,
    tool_use_id: &str,
) -> String {
    Payload::base(ctx, HookEvent::PostToolUse)
        .with("tool_name", json!(tool_name))
        .with("tool_input", as_object(arguments))
        .with("tool_response", json!({ "output": output, "success": ok }))
        .with("tool_use_id", json!(tool_use_id))
        .into_json()
}

/// `PostToolUseFailure`——调用跑完但**失败**了（Claude Code 的划分：
/// `PostToolUse` 只负责成功）。`error` 是调用返回的内容——我们的工具把失败
/// 也当文本报告，与单元格显示的一致；`is_interrupt` 恒为 `false`：被取消的
/// 调用在 hook 有机会运行之前就被回收了，这也是参考实现的规则（“取消正在
/// 运行的工具不会触发此 hook”）。
#[must_use]
pub fn post_tool_use_failure_payload(
    ctx: &HookContext,
    tool_name: &str,
    arguments: &str,
    error: &str,
    tool_use_id: &str,
) -> String {
    Payload::base(ctx, HookEvent::PostToolUseFailure)
        .with("tool_name", json!(tool_name))
        .with("tool_input", as_object(arguments))
        .with("tool_use_id", json!(tool_use_id))
        .with("error", json!(error))
        .with("is_interrupt", json!(false))
        .into_json()
}

/// `StopFailure`——本轮以错误而非回答收场（字段取自 Claude Code）：
/// `error` 是分类后的类型（`rate_limit`、`server_error`、……、`unknown`），
/// 同时也是匹配串；`error_details` 是提供方自己的说明；`last_assistant_message`
/// 是会话里展示的错误文本，对本事件而言就是错误本身。
#[must_use]
pub fn stop_failure_payload(
    ctx: &HookContext,
    error: &str,
    error_details: &str,
    last_message: &str,
) -> String {
    Payload::base(ctx, HookEvent::StopFailure)
        .with("error", json!(error))
        .with("error_details", json!(error_details))
        .with("last_assistant_message", json!(last_message))
        .into_json()
}

/// `Notification`——Claude Code 的 `{notification_type, title, message}`；
/// 本应用目前只会发出 `permission_prompt` 这一种。
#[must_use]
pub fn notification_payload(
    ctx: &HookContext,
    notification_type: &str,
    title: &str,
    message: &str,
) -> String {
    Payload::base(ctx, HookEvent::Notification)
        .with("notification_type", json!(notification_type))
        .with("title", json!(title))
        .with("message", json!(message))
        .into_json()
}

/// `UserPromptSubmit`——用户提交了 `prompt`。
#[must_use]
pub fn user_prompt_submit_payload(ctx: &HookContext, prompt: &str) -> String {
    Payload::base(ctx, HookEvent::UserPromptSubmit)
        .with("prompt", json!(prompt))
        .into_json()
}

/// `SessionStart`——`source` 取 `startup` / `resume` / `clear`。
#[must_use]
pub fn session_start_payload(ctx: &HookContext, source: &str) -> String {
    Payload::base(ctx, HookEvent::SessionStart)
        .with("source", json!(source))
        .into_json()
}

/// `SessionEnd`——`reason` 取 `clear` / `resume` / `other`。
#[must_use]
pub fn session_end_payload(ctx: &HookContext, reason: &str) -> String {
    Payload::base(ctx, HookEvent::SessionEnd)
        .with("reason", json!(reason))
        .into_json()
}

/// `Stop`——模型答完了。若本轮正是由某个 `Stop` hook 的拦截启动的，
/// `stop_hook_active` 为真，hook 靠它避免无限循环。
#[must_use]
pub fn stop_payload(ctx: &HookContext, stop_hook_active: bool, last_message: &str) -> String {
    Payload::base(ctx, HookEvent::Stop)
        .with("stop_hook_active", json!(stop_hook_active))
        .with("last_assistant_message", json!(last_message))
        .into_json()
}

/// `SubagentStart`——启动了一个子代理。
#[must_use]
pub fn subagent_start_payload(ctx: &HookContext, agent_id: &str, agent_type: &str) -> String {
    Payload::base(ctx, HookEvent::SubagentStart)
        .with("agent_id", json!(agent_id))
        .with("agent_type", json!(agent_type))
        .into_json()
}

/// `SubagentStop`——子代理答完了。与 [`stop_payload`] 一样，
/// `stop_hook_active` 在此次触发源自某个 `SubagentStop` 拦截带来的续跑时为真
/// ——循环守卫的标志，hook 靠它避免无限循环。只有**自然**结束才会触发（两份
/// 参考实现都跳过中断与 API 错误），所以旧的 `success` 扩展不携带任何信息，
/// 已经移除。
#[must_use]
pub fn subagent_stop_payload(
    ctx: &HookContext,
    agent_id: &str,
    agent_type: &str,
    stop_hook_active: bool,
    last_message: &str,
) -> String {
    Payload::base(ctx, HookEvent::SubagentStop)
        .with("stop_hook_active", json!(stop_hook_active))
        .with("agent_id", json!(agent_id))
        .with("agent_type", json!(agent_type))
        .with("last_assistant_message", json!(last_message))
        .into_json()
}

/// `PreCompact`——`trigger` 取 `manual` 或 `auto`。
#[must_use]
pub fn pre_compact_payload(ctx: &HookContext, trigger: &str, custom_instructions: &str) -> String {
    Payload::base(ctx, HookEvent::PreCompact)
        .with("trigger", json!(trigger))
        .with("custom_instructions", json!(custom_instructions))
        .into_json()
}

/// `PostCompact`——替换掉原对话的那份摘要。
#[must_use]
pub fn post_compact_payload(ctx: &HookContext, trigger: &str, summary: &str) -> String {
    Payload::base(ctx, HookEvent::PostCompact)
        .with("trigger", json!(trigger))
        .with("compact_summary", json!(summary))
        .into_json()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> HookContext {
        HookContext {
            session_id: "sess-1".into(),
            transcript_path: Some("/r/sess-1.jsonl".into()),
            cwd: "/work".into(),
            model: "gpt-x".into(),
            permission_mode: Some("manual".into()),
            agent_id: None,
            agent_type: None,
            scratchpad_dir: None,
        }
    }

    fn parse(text: &str) -> Value {
        serde_json::from_str(text).expect("载荷必须是合法 JSON")
    }

    fn fields(value: &Value) -> &serde_json::Map<String, Value> {
        value.as_object().expect("载荷必须是 JSON 对象")
    }

    /// 断言所有载荷共有的那组字段，并核对事件名。
    fn assert_base(value: &Value, event: &str) {
        assert_eq!(value["session_id"], json!("sess-1"));
        assert_eq!(value["transcript_path"], json!("/r/sess-1.jsonl"));
        assert_eq!(value["cwd"], json!("/work"));
        assert_eq!(value["model"], json!("gpt-x"));
        assert_eq!(value["permission_mode"], json!("manual"));
        assert_eq!(value["hook_event_name"], json!(event));
    }

    #[test]
    fn every_payload_carries_the_snake_case_base() {
        assert_base(
            &parse(&pre_tool_use_payload(&ctx(), "bash", "{}", "call-1")),
            "PreToolUse",
        );
    }

    #[test]
    fn an_absent_transcript_is_null_not_missing() {
        let c = HookContext {
            transcript_path: None,
            ..ctx()
        };
        let value = parse(&session_start_payload(&c, "startup"));
        assert_eq!(value["transcript_path"], Value::Null);
        assert!(fields(&value).contains_key("transcript_path"));
    }

    #[test]
    fn the_main_agent_omits_agent_fields_and_a_subagent_carries_them() {
        let main = parse(&pre_tool_use_payload(&ctx(), "bash", "{}", "c"));
        assert!(!fields(&main).contains_key("agent_id"), "存在即信号");
        assert!(!fields(&main).contains_key("agent_type"));

        let sub = parse(&pre_tool_use_payload(
            &HookContext {
                agent_id: Some("agent-7".into()),
                agent_type: Some("general-purpose".into()),
                ..ctx()
            },
            "bash",
            "{}",
            "c",
        ));
        assert_eq!(sub["agent_id"], json!("agent-7"));
        assert_eq!(sub["agent_type"], json!("general-purpose"));
    }

    #[test]
    fn the_scratchpad_rides_the_base_only_when_the_session_has_one() {
        // Claude Code 通用的 `scratchpad_dir`：既然 `session_id` 跟着对话走
        // （`/clear` 或 `/resume` 会换掉它，目录树却留着），hook 就靠这个字段
        // 找到会话的临时树。
        let without = parse(&stop_payload(&ctx(), false, ""));
        assert!(
            !fields(&without).contains_key("scratchpad_dir"),
            "没有 scratchpad 就没有字段"
        );

        let with = parse(&stop_payload(
            &HookContext {
                scratchpad_dir: Some("/tmp/zeroth-1000/s1/scratchpad".into()),
                ..ctx()
            },
            false,
            "",
        ));
        assert_eq!(
            with["scratchpad_dir"],
            json!("/tmp/zeroth-1000/s1/scratchpad")
        );
    }

    #[test]
    fn a_disabled_permission_gate_still_reports_a_mode_string() {
        let c = HookContext {
            permission_mode: None,
            ..ctx()
        };
        let value = parse(&pre_tool_use_payload(&c, "bash", "{}", "c"));
        assert_eq!(value["permission_mode"], json!("disabled"));
    }

    #[test]
    fn tool_input_is_the_parsed_object_a_script_can_index() {
        let value = parse(&pre_tool_use_payload(
            &ctx(),
            "bash",
            r#"{"command":"rm -rf /","timeout":1000}"#,
            "call-9",
        ));
        assert_eq!(value["tool_name"], json!("bash"));
        assert_eq!(value["tool_input"]["command"], json!("rm -rf /"));
        assert_eq!(value["tool_input"]["timeout"], json!(1000));
        assert_eq!(value["tool_use_id"], json!("call-9"));
    }

    #[test]
    fn unparseable_arguments_degrade_to_an_empty_object_not_a_string() {
        for arguments in ["", "not json", "[1,2]", "\"a string\""] {
            let value = parse(&pre_tool_use_payload(&ctx(), "bash", arguments, "c"));
            assert_eq!(
                value["tool_input"],
                json!({}),
                "{arguments:?} 必须仍然是对象"
            );
        }
    }

    #[test]
    fn post_tool_use_reports_the_output_and_the_success_flag() {
        let value = parse(&post_tool_use_payload(
            &ctx(),
            "bash",
            r#"{"command":"ls"}"#,
            "a\nb\n",
            true,
            "call-2",
        ));
        assert_eq!(value["hook_event_name"], json!("PostToolUse"));
        assert_eq!(value["tool_response"]["output"], json!("a\nb\n"));
        assert_eq!(value["tool_response"]["success"], json!(true));

        let failed = parse(&post_tool_use_payload(
            &ctx(),
            "bash",
            "{}",
            "boom",
            false,
            "c",
        ));
        assert_eq!(failed["tool_response"]["success"], json!(false));
    }

    #[test]
    fn each_remaining_event_stamps_its_own_name_and_fields() {
        let c = ctx();
        let named = [
            (
                permission_request_payload(&c, "bash", "{}", "c"),
                "PermissionRequest",
            ),
            (user_prompt_submit_payload(&c, "hi"), "UserPromptSubmit"),
            (session_start_payload(&c, "startup"), "SessionStart"),
            (session_end_payload(&c, "other"), "SessionEnd"),
            (stop_payload(&c, false, "done"), "Stop"),
            (subagent_start_payload(&c, "a1", "explore"), "SubagentStart"),
            (
                subagent_stop_payload(&c, "a1", "explore", false, "found it"),
                "SubagentStop",
            ),
            (pre_compact_payload(&c, "manual", ""), "PreCompact"),
            (post_compact_payload(&c, "auto", "summary"), "PostCompact"),
        ];
        for (text, name) in named {
            assert_eq!(parse(&text)["hook_event_name"], json!(name));
        }

        assert_eq!(
            parse(&user_prompt_submit_payload(&c, "hi"))["prompt"],
            json!("hi")
        );
        assert_eq!(
            parse(&session_start_payload(&c, "resume"))["source"],
            json!("resume")
        );
        assert_eq!(
            parse(&session_end_payload(&c, "clear"))["reason"],
            json!("clear")
        );

        let stop = parse(&stop_payload(&c, true, "the answer"));
        assert_eq!(stop["stop_hook_active"], json!(true));
        assert_eq!(stop["last_assistant_message"], json!("the answer"));

        let sub = parse(&subagent_stop_payload(&c, "a1", "explore", false, "found"));
        assert_eq!(sub["agent_id"], json!("a1"));
        assert_eq!(sub["agent_type"], json!("explore"));
        assert_eq!(sub["last_assistant_message"], json!("found"));
        assert_eq!(sub["stop_hook_active"], json!(false));
        // 循环守卫对子代理同样有效：某次 SubagentStop 拦截带来的续跑之后再次
        // 触发，这个标志就是真。
        assert_eq!(
            parse(&subagent_stop_payload(&c, "a1", "explore", true, "more"))["stop_hook_active"],
            json!(true)
        );
        // 旧的 `success` 扩展已移除：事件只在自然结束时触发，它不携带信息。
        assert!(
            !fields(&parse(&subagent_stop_payload(
                &c, "a1", "explore", false, "found"
            )))
            .contains_key("success")
        );

        let pre = parse(&pre_compact_payload(&c, "manual", "keep the API notes"));
        assert_eq!(pre["trigger"], json!("manual"));
        assert_eq!(pre["custom_instructions"], json!("keep the API notes"));
        assert_eq!(
            parse(&post_compact_payload(&c, "auto", "s"))["compact_summary"],
            json!("s")
        );
    }

    #[test]
    fn a_subagents_own_fields_win_over_the_contexts() {
        // SubagentStart 讲的就是某个代理，所以即便启动上下文里什么都没带，
        // 显式给出的 id 也必须落地。
        let value = parse(&subagent_start_payload(&ctx(), "a2", "explore"));
        assert_eq!(value["agent_id"], json!("a2"));
        assert_eq!(value["agent_type"], json!("explore"));
    }

    #[test]
    fn a_failed_call_reports_its_error_where_a_success_reports_its_response() {
        // Claude Code 的 PostToolUseFailure：用 `error` 而不是 `tool_response`，
        // 并带 `is_interrupt`——这里恒为 false，因为被取消的调用在 hook 运行前
        // 就被回收了（参考实现自己的规则：取消正在运行的工具不触发此 hook）。
        let value = parse(&post_tool_use_failure_payload(
            &ctx(),
            "bash",
            r#"{"command":"make"}"#,
            "Exit code: 2\nmake: *** [all] Error 1",
            "call-3",
        ));
        assert_eq!(value["hook_event_name"], json!("PostToolUseFailure"));
        assert_eq!(value["tool_name"], json!("bash"));
        assert_eq!(value["tool_input"], json!({"command": "make"}));
        assert_eq!(value["tool_use_id"], json!("call-3"));
        assert_eq!(
            value["error"],
            json!("Exit code: 2\nmake: *** [all] Error 1")
        );
        assert_eq!(value["is_interrupt"], json!(false));
        assert!(!fields(&value).contains_key("tool_response"));
    }

    #[test]
    fn a_stop_failure_names_the_error_type_its_details_and_the_shown_text() {
        // Claude Code 的 StopFailure：`error` 是类型（也是匹配串），
        // `error_details` 是提供方的说明，`last_assistant_message` 是会话里
        // 展示的错误文本——对本事件来说就是错误本身，而不是回答。
        let value = parse(&stop_failure_payload(
            &ctx(),
            "rate_limit",
            "HTTP 429: slow down",
            "HTTP 429: slow down",
        ));
        assert_eq!(value["hook_event_name"], json!("StopFailure"));
        assert_eq!(value["error"], json!("rate_limit"));
        assert_eq!(value["error_details"], json!("HTTP 429: slow down"));
        assert_eq!(
            value["last_assistant_message"],
            json!("HTTP 429: slow down")
        );
    }

    #[test]
    fn a_notification_carries_claude_codes_type_title_and_message() {
        let value = parse(&notification_payload(
            &ctx(),
            "permission_prompt",
            "Permission needed",
            "Zeroth needs your permission to use Bash",
        ));
        assert_eq!(value["hook_event_name"], json!("Notification"));
        assert_eq!(value["notification_type"], json!("permission_prompt"));
        assert_eq!(value["title"], json!("Permission needed"));
        assert_eq!(
            value["message"],
            json!("Zeroth needs your permission to use Bash")
        );
    }

    #[test]
    fn payloads_are_one_line_so_a_handler_can_read_a_single_record() {
        let text = pre_tool_use_payload(&ctx(), "bash", r#"{"command":"a\nb"}"#, "c");
        assert!(!text.contains('\n'), "内嵌换行必须保持转义");
    }
}
