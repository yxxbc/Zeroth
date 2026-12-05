//! Prompt caching, request side.
//!
//! OpenAI-compatible providers cache two different ways. Most of them
//! (OpenAI, DeepSeek, Grok, Gemini 2.5, and Venice, which stamps Anthropic's
//! markers onto the Claude models it fronts) cache any repeated prefix by
//! themselves. Anthropic — and Qwen when it is reached through an
//! OpenRouter-style aggregator — caches only the part of the prompt that ends
//! at a text block carrying `cache_control: {"type": "ephemeral"}`.
//!
//! [`needs_cache_breakpoints`] classifies a model id into one of those two
//! worlds. [`apply_cache_breakpoints`] then stamps the round's copy of the
//! messages with the markers: the markers live on the typed
//! [`crate::wire::ChatMessage`]s, so the request body is still serialized
//! straight off them and a pasted image's base64 is never duplicated into a
//! request tree (`docs/architecture/memory.md`); messages of an
//! implicitly-caching provider are left byte-for-byte alone. Both functions
//! are pure and unit-tested; the marker placement was checked live against
//! OpenRouter's Anthropic routing, where a second breakpointed request read
//! its whole prefix from cache for roughly a tenth of the input price.

use super::{CacheControl, ChatMessage, ContentPart, MessageContent};

/// Hard ceiling on `cache_control` markers in one request — Anthropic stops
/// at four. [`apply_cache_breakpoints`] never places more than three, so this
/// is the bound any later placement change has to respect.
pub const MAX_BREAKPOINTS: usize = 4;

/// True when the model id belongs to the explicit-caching world and therefore
/// needs `cache_control` markers to save anything.
///
/// Recognised are OpenRouter's namespaced ids for `anthropic` and `qwen`, plus
/// their `~vendor/model-latest` aliases — an alias resolves to the same
/// routing (`~anthropic/claude-haiku-latest` answered as
/// `anthropic/claude-haiku-4.5` on Amazon Bedrock when checked live), and a
/// routing that was missed here paid full price on every agentic round.
/// Everything else stays untouched: OpenAI/DeepSeek/Gemini-2.5 ids cache on
/// their own, and Venice's bare `claude-*` ids already arrive with Venice's
/// markers (adding ours could exceed the four-marker limit).
#[must_use]
pub fn needs_cache_breakpoints(model: &str) -> bool {
    let lowered = model.to_ascii_lowercase();
    let name = lowered.strip_prefix('~').unwrap_or(lowered.as_str());
    matches!(
        name.split_once('/').map(|(vendor, _)| vendor),
        Some("anthropic" | "qwen")
    )
}

/// Stamp `messages` — the round's own copy of the conversation as the
/// provider will see it — with at most three ephemeral breakpoints:
///
/// 1. the **system message**, the long stable prefix (persona + environment)
///    that every request shares;
/// 2. the **last cacheable message**, a breakpoint that walks forward with
///    the conversation so each agentic round writes everything so far and the
///    next one reads it back;
/// 3. the **frontier of the previous request** — the last cacheable message
///    before the newest assistant turn. It may be a tool result rather than a
///    user message: keeping that boundary lets the provider find the previous
///    write even when the new suffix outruns its bounded lookback.
///
/// Plain-string content becomes a one-text-part array (the only shape able to
/// carry a marker). An array gets the marker on its last non-empty text part;
/// image parts never take one, and their bytes are shared, not copied. Empty
/// content is skipped outright, since an empty marked text block is rejected.
/// Markers already present are cleared first, so preparing the same copy
/// twice stays idempotent instead of accumulating.
pub fn apply_cache_breakpoints(messages: &mut [ChatMessage]) {
    for message in messages.iter_mut() {
        clear_marker(message);
    }
    for index in anchor_indices(messages) {
        mark(&mut messages[index]);
    }
}

/// Which messages carry a marker, in ascending order and without duplicates.
fn anchor_indices(messages: &[ChatMessage]) -> Vec<usize> {
    let Some(frontier) = messages.iter().rposition(markable) else {
        return Vec::new();
    };
    let mut anchors = Vec::with_capacity(3);
    if let Some(system) = messages
        .iter()
        .position(|message| message.role == "system" && markable(message))
    {
        anchors.push(system);
    }
    anchors.push(frontier);
    if let Some(previous) = previous_request_frontier(messages, frontier) {
        anchors.push(previous);
    }
    anchors.sort_unstable();
    anchors.dedup();
    debug_assert!(anchors.len() < MAX_BREAKPOINTS);
    anchors
}

/// The last markable message before the newest assistant turn, falling back
/// to the last markable user message before `frontier` when the request
/// carries no assistant turn yet.
fn previous_request_frontier(messages: &[ChatMessage], frontier: usize) -> Option<usize> {
    messages
        .iter()
        .rposition(|message| message.role == "assistant")
        .and_then(|assistant| messages[..assistant].iter().rposition(markable))
        .or_else(|| {
            messages[..frontier]
                .iter()
                .rposition(|message| message.role == "user" && markable(message))
        })
}

/// Can this message take a marker? — non-empty string content, or an array
/// holding at least one non-empty text part.
fn markable(message: &ChatMessage) -> bool {
    match &message.content {
        MessageContent::Text(text) => has_text(text),
        MessageContent::Parts(parts) => parts.iter().any(is_markable_text_part),
    }
}

/// Is this part a text part with something in it?
fn is_markable_text_part(part: &ContentPart) -> bool {
    matches!(part, ContentPart::Text { text, .. } if has_text(text))
}

/// Content counts only when it is more than whitespace.
fn has_text(text: &str) -> bool {
    !text.trim().is_empty()
}

/// Drop any marker this message already has, wherever it sits.
fn clear_marker(message: &mut ChatMessage) {
    if let MessageContent::Parts(parts) = &mut message.content {
        for part in parts.iter_mut() {
            if let ContentPart::Text { cache_control, .. } = part {
                *cache_control = None;
            }
        }
    }
}

/// Put the ephemeral marker on one already-[`markable`] message: string
/// content is rebuilt as the one-part array, and an array takes the marker on
/// its last non-empty text part, keeping the part order intact.
fn mark(message: &mut ChatMessage) {
    match &mut message.content {
        MessageContent::Text(text) => {
            let only = ContentPart::Text {
                text: std::mem::take(text),
                cache_control: Some(CacheControl::EPHEMERAL),
            };
            message.content = MessageContent::Parts(vec![only]);
        }
        MessageContent::Parts(parts) => {
            if let Some(ContentPart::Text { cache_control, .. }) = parts
                .iter_mut()
                .rev()
                .find(|part| is_markable_text_part(part))
            {
                *cache_control = Some(CacheControl::EPHEMERAL);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use zeroth_model::types::AttachmentUrl;

    use super::*;
    use crate::wire::ToolCallSpec;

    /// The wire shape of `text` once it has been marked.
    fn marked_text(text: &str) -> Value {
        json!([{ "type": "text", "text": text, "cache_control": { "type": "ephemeral" } }])
    }

    /// A message's content as it goes over the wire.
    fn wire(message: &ChatMessage) -> Value {
        serde_json::to_value(&message.content).unwrap()
    }

    fn assistant_tool_call() -> ChatMessage {
        ChatMessage::assistant_tool_calls("", vec![ToolCallSpec::function("c1", "bash", "{}")])
    }

    /// Index of every message carrying a marker.
    fn marked_positions(messages: &[ChatMessage]) -> Vec<usize> {
        messages
            .iter()
            .enumerate()
            .flat_map(|(index, message)| match &message.content {
                MessageContent::Text(_) => Vec::new(),
                MessageContent::Parts(parts) => parts
                    .iter()
                    .filter_map(|part| {
                        matches!(
                            part,
                            ContentPart::Text {
                                cache_control: Some(_),
                                ..
                            }
                        )
                        .then_some(index)
                    })
                    .collect(),
            })
            .collect()
    }

    #[test]
    fn namespaced_anthropic_and_qwen_need_markers() {
        for model in [
            "anthropic/claude-haiku-4.5",
            "anthropic/claude-sonnet-4.6",
            "qwen/qwen3.6-flash",
            "Anthropic/Claude-Opus-4.8",
        ] {
            assert!(needs_cache_breakpoints(model), "{model}");
        }
    }

    #[test]
    fn latest_aliases_are_classified_like_their_vendor() {
        for model in [
            "~anthropic/claude-haiku-latest",
            "~anthropic/claude-sonnet-latest",
            "~Anthropic/Claude-Opus-Latest",
        ] {
            assert!(needs_cache_breakpoints(model), "{model}");
        }
        for model in [
            "~openai/gpt-mini-latest",
            "~deepseek/deepseek-v4-flash-latest",
            "~",
        ] {
            assert!(!needs_cache_breakpoints(model), "{model}");
        }
    }

    #[test]
    fn implicit_caching_ids_are_left_alone() {
        for model in [
            "openai/gpt-4o-mini",
            "deepseek/deepseek-chat",
            "google/gemini-2.5-flash",
            "claude-opus-4-5",
            "qwen3-6-27b",
            "",
        ] {
            assert!(!needs_cache_breakpoints(model), "{model}");
        }
    }

    #[test]
    fn system_and_frontier_are_marked_in_between_left_plain() {
        let mut conversation = vec![
            ChatMessage::system("persona"),
            ChatMessage::user("hi"),
            ChatMessage::assistant("hello!"),
            ChatMessage::user("and again"),
        ];
        apply_cache_breakpoints(&mut conversation);
        assert_eq!(wire(&conversation[0]), marked_text("persona"));
        assert_eq!(wire(&conversation[3]), marked_text("and again"));
        assert_eq!(wire(&conversation[2]), json!("hello!"));
    }

    #[test]
    fn the_third_marker_lands_on_the_previous_user_turn() {
        let mut conversation = vec![
            ChatMessage::system("persona"),
            ChatMessage::user("first"),
            ChatMessage::assistant("one"),
            ChatMessage::user("second"),
        ];
        apply_cache_breakpoints(&mut conversation);
        assert_eq!(wire(&conversation[1]), marked_text("first"));
        assert_eq!(wire(&conversation[3]), marked_text("second"));
    }

    #[test]
    fn a_long_conversation_never_exceeds_three_markers() {
        let mut conversation = Vec::new();
        conversation.push(ChatMessage::system("persona"));
        for turn in ["a", "b", "c", "d", "e", "f", "g"] {
            conversation.push(if ["b", "d", "f"].contains(&turn) {
                ChatMessage::assistant(turn)
            } else {
                ChatMessage::user(turn)
            });
        }
        apply_cache_breakpoints(&mut conversation);
        assert_eq!(marked_positions(&conversation), [0, 5, 7]);
        assert!(matches!(conversation[1].content, MessageContent::Text(_)));
    }

    #[test]
    fn a_tool_result_frontier_is_marked_but_empty_tool_call_content_is_not() {
        let mut conversation = vec![
            ChatMessage::system("persona"),
            ChatMessage::user("run it"),
            assistant_tool_call(),
            ChatMessage::tool_result("c1", "Exit code: 0"),
        ];
        apply_cache_breakpoints(&mut conversation);
        assert_eq!(wire(&conversation[3]), marked_text("Exit code: 0"));
        assert_eq!(wire(&conversation[1]), marked_text("run it"));
        assert_eq!(
            wire(&conversation[2]),
            json!(""),
            "providers reject an empty marked text block"
        );
    }

    #[test]
    fn an_empty_trailing_assistant_falls_back_to_the_last_user_message() {
        let mut conversation = vec![ChatMessage::user("hi"), assistant_tool_call()];
        apply_cache_breakpoints(&mut conversation);
        assert_eq!(wire(&conversation[0]), marked_text("hi"));
        assert_eq!(wire(&conversation[1]), json!(""));
    }

    #[test]
    fn a_parts_message_takes_the_marker_on_its_last_text_part() {
        let mut conversation = vec![ChatMessage::with_parts(
            "user",
            vec![
                ContentPart::text("look at this"),
                ContentPart::image("data:image/png;base64,AA"),
            ],
        )];
        apply_cache_breakpoints(&mut conversation);
        assert_eq!(
            wire(&conversation[0]),
            json!([
                { "type": "text", "text": "look at this", "cache_control": { "type": "ephemeral" } },
                { "type": "image_url", "image_url": { "url": "data:image/png;base64,AA" } },
            ])
        );
    }

    #[test]
    fn an_image_only_message_is_not_markable() {
        let mut conversation = vec![
            ChatMessage::user("hi"),
            ChatMessage::with_parts("user", vec![ContentPart::image("data:image/png;base64,AA")]),
        ];
        apply_cache_breakpoints(&mut conversation);
        assert_eq!(wire(&conversation[0]), marked_text("hi"));
        assert!(
            wire(&conversation[1]).as_array().unwrap()[0]
                .get("cache_control")
                .is_none()
        );
    }

    #[test]
    fn lone_system_message_gets_exactly_one_marker() {
        let mut conversation = vec![ChatMessage::system("persona")];
        apply_cache_breakpoints(&mut conversation);
        assert_eq!(wire(&conversation[0]), marked_text("persona"));
        assert_eq!(marked_positions(&conversation), [0]);
    }

    #[test]
    fn whitespace_only_content_is_skipped() {
        let mut conversation = vec![
            ChatMessage::system("   "),
            ChatMessage::with_parts("user", vec![ContentPart::text(" ")]),
            ChatMessage::user("real"),
        ];
        apply_cache_breakpoints(&mut conversation);
        assert_eq!(wire(&conversation[0]), json!("   "));
        assert!(wire(&conversation[1])[0].get("cache_control").is_none());
        assert_eq!(wire(&conversation[2]), marked_text("real"));
    }

    #[test]
    fn repeated_preparation_is_idempotent_and_drops_stale_markers() {
        let mut conversation = vec![ChatMessage::system("persona"), ChatMessage::user("first")];
        for round in 0..64 {
            apply_cache_breakpoints(&mut conversation);
            let prepared = conversation.clone();
            apply_cache_breakpoints(&mut conversation);
            assert_eq!(conversation, prepared);
            assert!(marked_positions(&conversation).len() <= 3);
            conversation.push(ChatMessage::assistant(format!("answer {round}")));
            conversation.push(ChatMessage::user(format!("question {round}")));
        }
        // 一个不再符合放置条件、但仍带旧标记的空白块，必须被清掉。
        conversation.push(ChatMessage::with_parts(
            "user",
            vec![ContentPart::Text {
                text: " ".to_string(),
                cache_control: Some(CacheControl::EPHEMERAL),
            }],
        ));
        apply_cache_breakpoints(&mut conversation);
        assert!(marked_positions(&conversation).len() <= 3);
        assert!(
            wire(conversation.last().unwrap())[0]
                .get("cache_control")
                .is_none()
        );
        assert!(wire(&conversation[1])[0].get("cache_control").is_none());
    }

    // ---- 前缀缓存模拟 ----
    //
    // 一个确定性的判定器：内容块就是缓存键，只有带标记的前缀才会被写入，
    // 后续请求只能在本块或它前面 19 个位置读到上一次的写入。token 阈值、
    // TTL、路由都不在这个请求形状测试的范围内。每个工具块单独计位（比
    // Claude API 把连续工具块折叠成一位更严格）。

    type Block = (String, Option<String>, Value);

    /// 一条消息展开成的内容块，以及被标记的块在 1-based 序列中的位置。
    fn cache_blocks(messages: &[ChatMessage]) -> (Vec<Block>, Vec<usize>) {
        let mut blocks: Vec<Block> = Vec::new();
        let mut writes = Vec::new();
        for message in messages {
            let parts = match &message.content {
                MessageContent::Text(text) => vec![ContentPart::text(text)],
                MessageContent::Parts(parts) => parts.clone(),
            };
            for part in parts {
                let mut value = serde_json::to_value(&part).unwrap();
                let marked = value
                    .as_object_mut()
                    .unwrap()
                    .remove("cache_control")
                    .is_some();
                blocks.push((message.role.clone(), message.tool_call_id.clone(), value));
                if marked {
                    writes.push(blocks.len());
                }
            }
            for call in &message.tool_calls {
                blocks.push((
                    message.role.clone(),
                    message.tool_call_id.clone(),
                    serde_json::to_value(call).unwrap(),
                ));
            }
        }
        (blocks, writes)
    }

    /// 当前请求能从上一个请求的写入里读回的最长前缀。
    fn reachable_prefix(previous: &[ChatMessage], current: &[ChatMessage]) -> usize {
        let (written, writes) = cache_blocks(previous);
        let (asked, lookups) = cache_blocks(current);
        let readable = |&end: &usize| {
            lookups
                .iter()
                .any(|&lookup| lookup >= end && lookup - end < 20)
                && asked.get(..end) == Some(&written[..end])
        };
        writes
            .into_iter()
            .filter(|end| readable(end))
            .max()
            .unwrap_or(0)
    }

    #[test]
    fn long_tool_rounds_keep_the_previous_request_frontier_reachable() {
        // 模型化一个只有 20 个位置回看窗口的提供方：当下一批结果把上一轮
        // 的写入推出窗口后，只锚定 user 消息的旧做法就再也读不回来了。
        // 无论批多大，都显式保留上一轮的前沿。
        for batch in [1usize, 19, 20, 21, 64] {
            let mut history = vec![ChatMessage::system("persona"), ChatMessage::user("run it")];
            for round in 0..32 {
                let previous_frontier = history.len() - 1;
                let mut prior = history.clone();
                apply_cache_breakpoints(&mut prior);
                assert!(marked_positions(&prior).contains(&previous_frontier));
                let expected = cache_blocks(&prior).0.len();

                let calls: Vec<_> = (0..batch)
                    .map(|call| ToolCallSpec::function(format!("r{round}-c{call}"), "bash", "{}"))
                    .collect();
                history.push(ChatMessage::assistant_tool_calls("checking", calls.clone()));
                for call in calls {
                    history.push(ChatMessage::tool_result(
                        &call.id,
                        format!("result {}", call.id),
                    ));
                }
                let mut request = history.clone();
                apply_cache_breakpoints(&mut request);
                assert_eq!(
                    marked_positions(&request),
                    [0, previous_frontier, history.len() - 1],
                    "round {round}, batch {batch}: 上一轮的写入必须仍可读"
                );
                assert_eq!(
                    wire(&prior[previous_frontier]),
                    wire(&request[previous_frontier])
                );
                assert_eq!(reachable_prefix(&prior, &request), expected);
            }
        }
    }

    #[test]
    fn a_large_followup_after_tools_keeps_the_last_tool_result_anchor() {
        let mut conversation = vec![
            ChatMessage::system("persona"),
            ChatMessage::user("run it"),
            assistant_tool_call(),
            ChatMessage::tool_result("c1", "large result"),
            ChatMessage::assistant("done"),
            ChatMessage::with_parts(
                "user",
                (0..64)
                    .map(|index| ContentPart::text(format!("followup part {index}")))
                    .collect(),
            ),
        ];
        let mut previous = conversation[..4].to_vec();
        apply_cache_breakpoints(&mut previous);
        let expected = cache_blocks(&previous).0.len();
        apply_cache_breakpoints(&mut conversation);
        // 与 Claude API 折叠连续工具块不同，这些文本块各占一个回看位，
        // 前沿的查找够不到上一个工具结果，除非它自己也带标记。
        assert_eq!(marked_positions(&conversation), [0, 3, 5]);
        assert_eq!(reachable_prefix(&previous, &conversation), expected);
    }

    #[test]
    fn markers_share_the_image_bytes_instead_of_copying_them() {
        let original = ChatMessage::with_parts(
            "user",
            vec![
                ContentPart::text("look"),
                ContentPart::image("data:image/png;base64,AA"),
            ],
        );
        let mut conversation = vec![original.clone()];
        apply_cache_breakpoints(&mut conversation);
        let url_of = |message: &ChatMessage| match &message.content {
            MessageContent::Parts(parts) => match &parts[1] {
                ContentPart::ImageUrl { image_url } => image_url.url.clone(),
                other => panic!("{other:?}"),
            },
            other => panic!("{other:?}"),
        };
        assert!(AttachmentUrl::ptr_eq(
            &url_of(&original),
            &url_of(&conversation[0])
        ));
    }
}
