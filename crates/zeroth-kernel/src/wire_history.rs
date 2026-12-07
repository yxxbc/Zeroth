//! 让进行中的对话里“已经发出去的前缀”逐字节保持不变。
//!
//! 展示用的历史会重新生成工具 ID，并把并行调用拆成一对对 assistant/结果。两者描述
//! 的是同一段工具对话，可一旦 wire 形态变了，下一次人类轮次就会丢掉提示词缓存命中。
//! 因此只有当重建出的前缀在内容与调用/结果顺序上完全一致时，才复用上一次请求；
//! 否则一律采用新推导出的历史（包括编辑、回退和压缩）。

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use zeroth_providers::wire::{ChatMessage, ContentPart, MessageContent, ProviderReasoning};

/// 只保留一次请求，而不是不断累积历次请求。文本设有上限；图片编码经
/// `AttachmentUrl` 共享，不计入重复副本。
const MAX_RETAINED_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Default)]
pub struct WireHistory {
    messages: Vec<ChatMessage>,
}

impl WireHistory {
    pub fn restore(&mut self, messages: &mut Vec<ChatMessage>) {
        let Some(keep) = shared_prefix(&self.messages, messages) else {
            self.messages.clear();
            return;
        };
        // 原地取回保留的前缀，避免第三次拷贝；同时清掉跨人类轮次的推理状态，
        // 只在同一轮内部的工具链里保留思维链，防止长考惯性越积越多。
        let mut kept = std::mem::take(&mut self.messages);
        for message in &mut kept {
            message.provider_reasoning = None;
        }
        kept.extend(messages.drain(keep..));
        *messages = kept;
    }

    pub fn remember(&mut self, messages: &[ChatMessage]) {
        self.messages = if retained_size(messages) <= MAX_RETAINED_BYTES {
            messages.to_vec()
        } else {
            Vec::new()
        };
    }
}

// ---------------------------------------------------------------------------
// 内存占用估算
// ---------------------------------------------------------------------------

fn retained_size(messages: &[ChatMessage]) -> usize {
    messages.iter().fold(0usize, |total, message| {
        total.saturating_add(message_size(message))
    })
}

fn message_size(message: &ChatMessage) -> usize {
    let fixed = std::mem::size_of::<ChatMessage>()
        .saturating_add(message.role.len())
        .saturating_add(content_size(&message.content))
        .saturating_add(message.tool_call_id.as_ref().map_or(0, String::len))
        .saturating_add(
            message
                .provider_reasoning
                .as_ref()
                .map_or(0, ProviderReasoning::retained_bytes),
        );
    message
        .tool_calls
        .iter()
        .fold(fixed, |total, call| total.saturating_add(call_size(call)))
}

fn call_size(call: &zeroth_providers::wire::ToolCallSpec) -> usize {
    std::mem::size_of_val(call)
        .saturating_add(call.id.len())
        .saturating_add(call.kind.len())
        .saturating_add(call.function.name.len())
        .saturating_add(call.function.arguments.retained_bytes())
}

fn content_size(content: &MessageContent) -> usize {
    match content {
        MessageContent::Text(text) => text.len(),
        MessageContent::Parts(parts) => parts.iter().fold(0usize, |total, part| {
            let own = std::mem::size_of_val(part);
            total.saturating_add(own).saturating_add(match part {
                ContentPart::Text { text, .. } => text.len(),
                // 共享句柄依然占着整块缓冲：要按它实际保留的量计费，而不是只算
                // 它展示出来的部分。
                ContentPart::ImageUrl { image_url } => image_url.url.resident_bytes(),
            })
        }),
    }
}

// ---------------------------------------------------------------------------
// 可比较的片段序列
// ---------------------------------------------------------------------------

/// 比较时允许有差异的只有：工具 ID、批次外壳、相邻普通消息的边界，以及批次调用
/// 之前那段纯空白。参数 JSON 刻意逐字节比较：编辑、hook 改写和有损的旧记录都不能
/// 悄悄把更早的请求复活。
#[derive(Debug, PartialEq, Eq)]
enum Segment<'a> {
    /// 一条普通消息（相邻同角色文本已合并）。
    Plain(&'a str, Cow<'a, MessageContent>),
    /// 并行批次中的一个调用及其结果。
    Invocation {
        kind: &'a str,
        tool: &'a str,
        arguments: &'a str,
        result: &'a MessageContent,
    },
}

/// 片段 + 完整包含它的消息边界。恢复出来的前缀绝不能把一个新重建的并行批次从
/// 中间截断（否则那条 assistant 消息会丢掉剩下的调用）。
struct Unit<'a> {
    segment: Segment<'a>,
    end: Option<usize>,
}

impl<'a> Unit<'a> {
    fn new(segment: Segment<'a>, end: Option<usize>) -> Self {
        Self { segment, end }
    }
}

/// `context::push_text` 会把相邻的同角色文本消息拼在一起；比较时也照此合并，
/// 但复用仍以原始消息为单位。只有真正发生合并时才分配内存，常见的交替消息都是
/// 借用。
fn merge_plain<'a>(units: &mut Vec<Unit<'a>>, message: &'a ChatMessage, end: Option<usize>) {
    let can_merge = matches!(message.role.as_str(), "user" | "assistant")
        && matches!(message.content, MessageContent::Text(_));
    if can_merge
        && let Some(previous) = units.last_mut()
        && let Segment::Plain(role, held) = &mut previous.segment
        && *role == message.role
        && matches!(held.as_ref(), MessageContent::Text(_))
    {
        let MessageContent::Text(text) = &message.content else {
            unreachable!("上面已确认是纯文本");
        };
        let MessageContent::Text(merged) = held.to_mut() else {
            unreachable!("上面已确认是纯文本");
        };
        merged.push_str(crate::context::MERGE_SEPARATOR);
        merged.push_str(text);
        // 带工具调用的 assistant 文本在批次内部结束。把旧边界清掉，免得只匹配上
        // 这段文本就把工具调用一起丢掉。
        previous.end = end;
        return;
    }
    units.push(Unit::new(
        Segment::Plain(&message.role, Cow::Borrowed(&message.content)),
        end,
    ));
}

fn is_blank_text(content: &MessageContent) -> bool {
    matches!(content, MessageContent::Text(text) if text.trim().is_empty())
}

fn segments(messages: &[ChatMessage]) -> Option<Vec<Unit<'_>>> {
    let mut units = Vec::new();
    let mut index = 0;
    while let Some(message) = messages.get(index) {
        if message.role == "tool" || message.tool_call_id.is_some() {
            return None;
        }
        if message.tool_calls.is_empty() {
            merge_plain(&mut units, message, Some(index + 1));
            index += 1;
            continue;
        }
        // 一条 assistant 消息后面必须紧跟与调用数量相同的工具结果。
        if message.role != "assistant" {
            return None;
        }
        let batch_end = index.checked_add(1 + message.tool_calls.len())?;
        let mut results = BTreeMap::new();
        for result in messages.get(index + 1..batch_end)? {
            if result.role != "tool" || !result.tool_calls.is_empty() {
                return None;
            }
            let id = result.tool_call_id.as_deref()?;
            if results.insert(id, &result.content).is_some() {
                return None;
            }
        }
        // 调用之前只有空白不算一条消息：wire 上会带着模型实际吐出的东西（Responses
        // 和 Messages 上通常是 `\n\n`），而应用不会为纯空白片段记录任何内容
        // （`App::flush_streaming_segment`），回放出来自然是空的。两种情况都说明
        // 这一轮在调用之前没说过话。
        if !is_blank_text(&message.content) {
            merge_plain(&mut units, message, None);
        }
        for call in &message.tool_calls {
            let result = results.remove(call.id.as_str())?;
            units.push(Unit::new(
                Segment::Invocation {
                    kind: &call.kind,
                    tool: &call.function.name,
                    arguments: call.function.arguments.as_str(),
                    result,
                },
                None,
            ));
        }
        units.last_mut()?.end = Some(batch_end);
        index = batch_end;
    }
    Some(units)
}

fn shared_prefix(previous: &[ChatMessage], current: &[ChatMessage]) -> Option<usize> {
    if previous.is_empty() {
        return None;
    }
    let retained = segments(previous)?;
    let rebuilt = segments(current)?;
    if retained.len() > rebuilt.len() {
        return None;
    }
    if retained
        .iter()
        .zip(&rebuilt)
        .any(|(old, new)| old.segment != new.segment)
    {
        return None;
    }
    let boundary = rebuilt.get(retained.len().checked_sub(1)?)?.end?;
    // 被取消或受工具次数限制的回合，可能在后缀里留下新重建的调用。拼接之后，它们
    // 的合成 ID 不能与提供方保留下来的 ID 相撞——哪怕两边单独看都合法。
    let suffix_ids: BTreeSet<&str> = current[boundary..]
        .iter()
        .flat_map(|message| message.tool_calls.iter().map(|call| call.id.as_str()))
        .collect();
    let collision = previous
        .iter()
        .flat_map(|message| &message.tool_calls)
        .any(|call| suffix_ids.contains(call.id.as_str()));
    if collision {
        return None;
    }
    Some(boundary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeroth_providers::wire::{ContentPart, ToolCallSpec};

    fn call(id: &str, name: &str, args: &str) -> ToolCallSpec {
        ToolCallSpec::function(id, name, args)
    }

    /// 已发出的一轮：并行两个 `read`，调用 ID 来自提供方。
    fn prior_request() -> Vec<ChatMessage> {
        let mut sent = vec![
            ChatMessage::system("stable system"),
            ChatMessage::user("inspect the source"),
        ];
        sent.push(ChatMessage::assistant_tool_calls(
            "Reading both files.",
            [
                call("provider_A", "read", r#"{"path":"a.rs"}"#),
                call("provider_B", "read", r#"{"path":"b.rs"}"#),
            ]
            .to_vec(),
        ));
        sent.push(ChatMessage::tool_result("provider_A", "source A"));
        sent.push(ChatMessage::tool_result("provider_B", "source B"));
        sent
    }

    fn recorded_message(
        role: zeroth_model::types::Role,
        text: &str,
    ) -> zeroth_model::types::HistoryItem {
        use zeroth_model::types::{HistoryItem, Message};
        HistoryItem::Message(Message {
            images: Vec::new(),
            timestamp: String::new(),
            text: text.into(),
            role,
        })
    }

    fn recorded_read(path: &str, output: &str) -> zeroth_model::types::HistoryItem {
        use zeroth_model::tools::{ToolCall, ToolStatus};
        use zeroth_model::types::HistoryItem;
        HistoryItem::Tool(ToolCall {
            arguments: Some(format!(r#"{{"path":"{path}"}}"#)),
            output: output.into(),
            args: path.into(),
            name: "Read".into(),
            position: None,
            run: crate::stream::ToolRun::default(),
            batch: Some(0),
            call_id: None,
            approval_note: None,
            context_output: None,
            truncated: false,
            shell: false,
            timestamp: String::new(),
            status: ToolStatus::Ok,
        })
    }

    /// 展示历史重建出的同一段前缀：调用 ID 由应用生成，并行批次被拆成单条。
    fn replayed_request() -> Vec<ChatMessage> {
        use zeroth_model::types::Role;
        let history = vec![
            recorded_message(Role::User, "inspect the source"),
            recorded_message(Role::Assistant, "Reading both files."),
            recorded_read("a.rs", "source A"),
            recorded_read("b.rs", "source B"),
            recorded_message(Role::Assistant, "Both files are fine."),
            recorded_message(Role::User, "now run the checks"),
        ];
        crate::backend::build_messages(
            Some("stable system"),
            "now run the checks",
            &crate::context::context_messages(&history),
            |_| None::<String>,
        )
    }

    fn with_reasoning(message: &mut ChatMessage, text: &str) {
        use zeroth_providers::wire::{ReasoningReplay, ReasoningRoute, ReasoningRouteKey};
        message.provider_reasoning = Some(ProviderReasoning {
            route: ReasoningRoute::Responses(ReasoningRouteKey {
                model: "m".into(),
                api_base: "b".into(),
                provider: "p".into(),
            }),
            replay: ReasoningReplay::Text(text.into()),
        });
    }

    #[test]
    fn next_human_turn_strips_the_previous_rounds_provider_reasoning() {
        // 跨人类轮次恢复时保留工具 ID 与批次结构，但清掉上一轮的推理状态，
        // 免得草稿本越滚越长、诱导越来越长的思考。
        let mut prior = prior_request();
        let batch = prior
            .iter_mut()
            .find(|message| !message.tool_calls.is_empty())
            .expect("the batch has an assistant");
        with_reasoning(batch, "plan");
        let mut rebuilt = replayed_request();
        let mut cache = WireHistory::default();
        cache.remember(&prior);
        cache.restore(&mut rebuilt);
        assert!(
            rebuilt[..prior.len()]
                .iter()
                .all(|message| message.provider_reasoning.is_none()),
            "跨轮前缀应剥离上一轮的推理状态"
        );
    }

    #[test]
    fn next_human_turn_keeps_original_ids_and_parallel_batch_bytes() {
        let prior = prior_request();
        let mut rebuilt = replayed_request();
        let prefix = prior.len();
        assert_ne!(prior.as_slice(), &rebuilt[..prefix]);
        let mut cache = WireHistory::default();
        cache.remember(&prior);
        cache.restore(&mut rebuilt);
        assert_eq!(prior.as_slice(), &rebuilt[..prefix]);
        assert_eq!(
            MessageContent::Text("Both files are fine.".into()),
            rebuilt[prefix].content
        );
        assert_eq!(
            MessageContent::Text("now run the checks".into()),
            rebuilt.last().unwrap().content
        );
    }

    #[test]
    fn opening_hook_notes_keep_the_exact_prefix_after_history_merges_user_messages() {
        use zeroth_model::types::{HistoryItem, HookNote, Role};
        // hook 在历史里各是一条 user 消息，拼上下文时却被并成一条；只要合并后
        // 的文本一致，前缀仍然能复用。
        let prior = vec![
            ChatMessage::user("prompt hook context"),
            ChatMessage::user("session hook context"),
            ChatMessage::user("inspect the source"),
            ChatMessage::system("stable system"),
        ];
        let prior = {
            let mut ordered = prior;
            ordered.reverse();
            ordered
        };
        let hook = |text: &str| {
            HistoryItem::HookNote(HookNote {
                report: None,
                text: text.into(),
                label: "hook".into(),
                timestamp: String::new(),
            })
        };
        let context = crate::context::context_messages(&[
            recorded_message(Role::User, "inspect the source"),
            hook("session hook context"),
            hook("prompt hook context"),
            recorded_message(Role::Assistant, "Looks good."),
            recorded_message(Role::User, "run the checks"),
        ]);
        assert_eq!(
            "inspect the source\n\nsession hook context\n\nprompt hook context",
            context[0].text
        );
        let mut rebuilt = crate::backend::build_messages(
            Some("stable system"),
            "run the checks",
            &context,
            |_| None::<String>,
        );
        let tail = rebuilt[2..].to_vec();
        let mut cache = WireHistory::default();
        cache.remember(&prior);
        cache.restore(&mut rebuilt);
        assert_eq!(prior.as_slice(), &rebuilt[..prior.len()]);
        assert_eq!(tail.as_slice(), &rebuilt[prior.len()..]);
    }

    #[test]
    fn merged_plain_runs_never_restore_a_partial_message_or_tool_batch() {
        // 两条消息合并之后，前缀不能只截到合并结果的一半……
        let recorded = [ChatMessage::user("prompt"), ChatMessage::user("hook")];
        let rebuilt = [ChatMessage::user("prompt\n\nhook\n\nnew instruction")];
        assert_eq!(None, shared_prefix(&recorded, &rebuilt));
        // ……也不能单独匹配带调用的 assistant 文本，把调用留在前缀之外。
        let recorded = [ChatMessage::new("assistant", "intro\n\nreading")];
        let rebuilt = [
            ChatMessage::new("assistant", "intro"),
            ChatMessage::assistant_tool_calls("reading", vec![call("id", "read", "{}")]),
            ChatMessage::tool_result("id", "source"),
        ];
        assert_eq!(None, shared_prefix(&recorded, &rebuilt));
    }

    /// 调用之前的一段文本，加上它的单个结果。
    fn read_round(before_calls: &str, id: &str) -> [ChatMessage; 2] {
        [
            ChatMessage::assistant_tool_calls(
                before_calls,
                vec![call(id, "read", r#"{"path":"a.rs"}"#)],
            ),
            ChatMessage::tool_result(id, "source A"),
        ]
    }

    #[test]
    fn newline_only_assistant_text_before_calls_matches_the_recorded_empty_one() {
        // 模型在调用前只吐了 `\n\n`：Responses / Messages 两条 wire 都会把它原样
        // 带回来，而应用不为纯空白片段记录 assistant 消息
        // （`App::flush_streaming_segment` 会丢掉），回放就是空的。同一轮仍应
        // 复用提供方那份。
        let mut previous = vec![ChatMessage::system("stable"), ChatMessage::user("inspect")];
        previous.extend(read_round("\n\n", "provider_A"));
        let mut current = vec![ChatMessage::system("stable"), ChatMessage::user("inspect")];
        current.extend(read_round("", "call_0"));
        current.push(ChatMessage::new("assistant", "done"));
        current.push(ChatMessage::user("next"));
        assert_eq!(Some(4), shared_prefix(&previous, &current));
        let mut cache = WireHistory::default();
        cache.remember(&previous);
        cache.restore(&mut current);
        assert_eq!(previous.as_slice(), &current[..4]);
        assert_eq!(MessageContent::Text("done".into()), current[4].content);
        // 调用之前说过话，那些字就是内容；回放丢掉了它们就是另一段对话。
        let mut spoken = vec![ChatMessage::system("stable"), ChatMessage::user("inspect")];
        spoken.extend(read_round("Reading.", "provider_A"));
        assert_eq!(None, shared_prefix(&spoken, &current));
    }

    #[test]
    fn retained_provider_ids_must_not_collide_with_reconstructed_suffix_calls() {
        let previous = vec![
            ChatMessage::user("inspect"),
            ChatMessage::assistant_tool_calls("", vec![call("call_1", "read", "{}")]),
            ChatMessage::tool_result("call_1", "source"),
        ];
        let mut current = vec![
            ChatMessage::user("inspect"),
            ChatMessage::assistant_tool_calls("", vec![call("call_0", "read", "{}")]),
            ChatMessage::tool_result("call_0", "source"),
            ChatMessage::assistant_tool_calls("", vec![call("call_1", "bash", "{}")]),
            ChatMessage::tool_result("call_1", "stopped"),
        ];
        let mut cache = WireHistory::default();
        cache.remember(&previous);
        let untouched = current.clone();
        cache.restore(&mut current);
        assert_eq!(untouched, current);
        current[3].tool_calls[0].id = "call_2".into();
        current[4].tool_call_id = Some("call_2".into());
        assert_eq!(Some(3), shared_prefix(&previous, &current));
    }

    #[test]
    fn changed_reordered_or_truncated_context_never_restores_old_content() {
        let prior = prior_request();
        let original = replayed_request();
        // 保留前缀里的每个位置（系统提示、用户提示、批次的两个结果）都改一遍；
        // 批次之后的回复属于后缀，允许不同。
        let mut cases: Vec<Vec<ChatMessage>> = Vec::new();
        for index in [4, 0, 3, 1] {
            let mut variant = original.clone();
            variant[index].content = MessageContent::Text("changed".into());
            cases.push(variant);
        }
        let mut arguments_changed = original.clone();
        arguments_changed[2].tool_calls[0].function.arguments = r#"{"path":"new.rs"}"#.into();
        cases.push(arguments_changed);
        // 截断、换对话、乱序，也都不许复用。
        cases.push(original[..4].to_vec());
        cases.push(vec![ChatMessage::user("fresh conversation")]);
        let mut shuffled = original.clone();
        shuffled[2..6].rotate_left(2);
        cases.push(shuffled);
        for mut candidate in cases {
            let derived = candidate.clone();
            let mut cache = WireHistory::default();
            cache.remember(&prior);
            cache.restore(&mut candidate);
            assert_eq!(derived, candidate);
            assert!(cache.messages.is_empty());
        }
    }

    #[test]
    fn incomplete_duplicate_or_unmatched_tool_results_fail_closed() {
        let prior = prior_request();
        // 缺结果、ID 重复、ID 不认识：三种残缺批次都必须整批拒绝。
        let missing = prior[..4].to_vec();
        let mut duplicate = prior.clone();
        duplicate[4].tool_call_id = Some("provider_A".into());
        let mut unknown = prior.clone();
        unknown[4].tool_call_id = Some("unknown".into());
        for damaged in [missing, duplicate, unknown] {
            assert_eq!(None, shared_prefix(&prior, &damaged));
        }
    }

    #[test]
    fn matching_prefix_cannot_cut_a_parallel_batch_in_half() {
        // 旧前缀缺了一个调用，匹配只能停在批次之前。
        let mut shortened = prior_request();
        shortened[2].tool_calls.truncate(1);
        shortened.truncate(4);
        assert_eq!(None, shared_prefix(&shortened, &prior_request()));
    }

    #[test]
    fn repeated_human_turns_keep_the_entire_growing_tool_prefix_stable() {
        let mut sent = vec![ChatMessage::system("stable"), ChatMessage::user("turn 0")];
        let mut replay = sent.clone();
        let mut cache = WireHistory::default();
        // 64 轮、每轮 16 个并行调用；每次回放都换一套 ID，就像 App 为人类轮次
        // 重建整段历史时那样。
        for turn in 0..64u64 {
            let calls: Vec<ToolCallSpec> = (0..16u64)
                .map(|offset| {
                    call(
                        &format!("wire-{turn}-{offset}"),
                        "read",
                        &format!(r#"{{"path":"{turn}/{offset}.rs"}}"#),
                    )
                })
                .collect();
            sent.push(ChatMessage::assistant_tool_calls("", calls.clone()));
            for (offset, spec) in calls.iter().enumerate() {
                let payload = format!("source for {turn}/{offset}");
                sent.push(ChatMessage::tool_result(&spec.id, &payload));
                let synthetic = format!("call_{}", turn * 16 + offset as u64);
                replay.extend([
                    ChatMessage::assistant_tool_calls(
                        "",
                        vec![call(&synthetic, "read", &spec.function.arguments)],
                    ),
                    ChatMessage::tool_result(synthetic, payload),
                ]);
            }
            cache.remember(&sent);
            let tail = [
                ChatMessage::new("assistant", format!("done {turn}")),
                ChatMessage::user(format!("turn {}", turn + 1)),
            ];
            replay.extend(tail.clone());
            let mut next = replay.clone();
            cache.restore(&mut next);
            assert_eq!(sent.as_slice(), &next[..sent.len()], "turn {turn}");
            sent.extend(tail);
            assert_eq!(sent, next);
        }
    }

    #[test]
    fn mixed_task_and_ordinary_calls_match_only_with_the_same_order_and_arguments() {
        let mut previous = prior_request();
        previous[2].tool_calls[0].function.name = "tasklist".into();
        previous[2].tool_calls[0].function.arguments = "{}".into();
        let mut current = replayed_request();
        current[2].tool_calls[0].function.name = "tasklist".into();
        current[2].tool_calls[0].function.arguments = "{}".into();
        assert_eq!(Some(5), shared_prefix(&previous, &current));
        // 代理启动可能按执行顺序记录，重建出的默认参数也可能变；两者都不是
        // 回放另一段上下文的许可。
        current[2..6].rotate_left(2);
        assert_eq!(None, shared_prefix(&previous, &current));
        current[2..6].rotate_left(2);
        current[2].tool_calls[0].function.arguments = "{ }".into();
        assert_eq!(None, shared_prefix(&previous, &current));
    }

    #[test]
    fn images_are_shared_and_changed_images_invalidate_the_prefix() {
        let url = zeroth_model::types::AttachmentUrl::from("data:image/png;base64,old");
        let prior = vec![ChatMessage::with_parts(
            "user",
            vec![ContentPart::image(url.clone())],
        )];
        let mut cache = WireHistory::default();
        cache.remember(&prior);
        // 留下的必须是同一个共享句柄，不能又拷一份编码。
        let MessageContent::Parts(parts) = &cache.messages[0].content else {
            panic!()
        };
        let ContentPart::ImageUrl { image_url } = &parts[0] else {
            panic!()
        };
        assert!(zeroth_model::types::AttachmentUrl::ptr_eq(
            &url,
            &image_url.url
        ));
        // 图换了，前缀就作废。
        let mut rebuilt = vec![ChatMessage::with_parts(
            "user",
            vec![ContentPart::image("data:image/png;base64,new")],
        )];
        let untouched = rebuilt.clone();
        cache.restore(&mut rebuilt);
        assert_eq!(untouched, rebuilt);
    }

    #[test]
    fn retained_request_has_a_memory_bound() {
        let mut cache = WireHistory::default();
        cache.remember(&prior_request());
        assert!(!cache.messages.is_empty());
        let oversized = ChatMessage::user("x".repeat(MAX_RETAINED_BYTES + 1));
        cache.remember(&[oversized]);
        assert!(cache.messages.is_empty());
    }

    #[test]
    fn retained_tool_arguments_charge_their_spare_capacity() {
        // 短字符串也可能背着一块超预算的缓冲：按容量计，不按长度。
        let mut arguments = String::with_capacity(MAX_RETAINED_BYTES + 1);
        arguments.push_str("{}");
        let request = vec![ChatMessage::assistant_tool_calls(
            "",
            vec![ToolCallSpec::function("call_1", "write", arguments)],
        )];
        let mut cache = WireHistory::default();
        cache.remember(&request);
        assert!(
            cache.messages.is_empty(),
            "sharing a short JSON string must not retain an over-budget buffer"
        );
    }
}
