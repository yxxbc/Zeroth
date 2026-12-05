//! `/compact` 的预算规则：摘要桥，以及压缩后仍要重放的那几条用户消息。
//!
//! 全是 codex 的既有约定（`docs/architecture/compact.md`）：字节除以四近似
//! token；超预算的文本掐头去尾、中间留一个计数标记；用户消息从新到旧挑，
//! 挑满为止。纯函数，只在派生时调用。

use zeroth_model::types::{HistoryItem, Role};

use crate::SUMMARY_PREFIX;

/// 压缩后重放近期用户消息的近似 token 预算（codex 的
/// `COMPACT_USER_MESSAGE_MAX_TOKENS`）。
pub(crate) const COMPACT_USER_MESSAGE_MAX_TOKENS: usize = 20_000;

/// 字节↔token 的近似系数（codex 的 `APPROX_BYTES_PER_TOKEN`）。不用 app 自己的
/// 估算：这趟走查每回合开始都要跑，必须 O(len)，codex 也用同一个近似。
const APPROX_BYTES_PER_TOKEN: usize = 4;

pub(crate) const fn approx_token_count(text: &str) -> usize {
    text.len().div_ceil(APPROX_BYTES_PER_TOKEN)
}


pub(crate) fn truncate_middle_to_tokens(text: &str, max_tokens: usize) -> String {
    let max_bytes = max_tokens.saturating_mul(APPROX_BYTES_PER_TOKEN);
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let left_budget = max_bytes / 2;
    let right_budget = max_bytes - left_budget;
    // The widest char-aligned prefix within the left half of the budget…
    let mut prefix_end = 0;
    for (idx, ch) in text.char_indices() {
        let end = idx + ch.len_utf8();
        if end <= left_budget {
            prefix_end = end;
        } else {
            break;
        }
    }
    // …and the widest char-aligned suffix within the right half.
    let tail_target = text.len() - right_budget;
    let mut suffix_start = text.len();
    for (idx, _) in text.char_indices() {
        if idx >= tail_target {
            suffix_start = idx;
            break;
        }
    }
    if suffix_start < prefix_end {
        suffix_start = prefix_end;
    }
    let removed = (text.len() - max_bytes).div_ceil(APPROX_BYTES_PER_TOKEN);
    format!(
        "{}…{removed} tokens truncated…{}",
        &text[..prefix_end],
        &text[suffix_start..]
    )
}


pub(crate) fn budgeted_user_texts(items: &[HistoryItem], budget: usize) -> Vec<String> {
    let mut selected = Vec::new();
    let mut remaining = budget;
    for item in items.iter().rev() {
        let HistoryItem::Message(message) = item else {
            continue;
        };
        if message.role != Role::User {
            continue;
        }
        if remaining == 0 {
            break;
        }
        let tokens = approx_token_count(&message.text);
        if tokens <= remaining {
            selected.push(message.text.clone());
            remaining -= tokens;
        } else {
            selected.push(truncate_middle_to_tokens(&message.text, remaining));
            break;
        }
    }
    selected.reverse();
    selected
}


pub(crate) fn summary_bridge(summary: &str) -> String {
    let body = if summary.is_empty() {
        "(no summary available)"
    } else {
        summary
    };
    format!("{SUMMARY_PREFIX}\n{body}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::*;
    use crate::{SUMMARIZATION_PROMPT, SUMMARY_PREFIX};
    use zeroth_model::tools::ToolStatus;
    use zeroth_model::types::Role;

#[test]
    fn a_text_within_the_budget_is_untouched() {
        assert_eq!(truncate_middle_to_tokens("short", 20_000), "short");
    }

#[test]
    fn an_overflowing_user_message_is_middle_truncated_to_the_remaining_budget() {
        let big = "x".repeat(400);
        let items = vec![
            message(Role::User, &big),
            message(Role::User, "abcd"), // 1 token, leaves 9 of 10
        ];
        let texts = budgeted_user_texts(&items, 10);
        assert_eq!(texts.len(), 2);
        assert!(texts[0].contains("tokens truncated…"), "{:?}", texts[0]);
        assert!(texts[0].len() < big.len());
        assert_eq!(texts[1], "abcd");
    }

#[test]
    fn approx_token_count_is_bytes_over_four_rounded_up() {
        // Codex's `approx_token_count` (bytes/4, ceiling) — the budget's unit.
        assert_eq!(approx_token_count(""), 0);
        assert_eq!(approx_token_count("abc"), 1);
        assert_eq!(approx_token_count("abcd"), 1);
        assert_eq!(approx_token_count("abcde"), 2);
    }

#[test]
    fn only_typed_user_messages_enter_the_budget_walk() {
        // Shell transcripts, notices, tool records, and summaries all drop —
        // codex collects only real user messages.
        let items = vec![
            message(Role::User, "keep me"),
            message(Role::Assistant, "reply"),
            message(Role::Error, "bang"),
            message(Role::System, "notice"),
            message(Role::Shell, "pwd"),
            tool("pwd", "", "/home", ToolStatus::Ok, true),
            tool("Read", "f", "L1", ToolStatus::Ok, false),
        ];
        assert_eq!(budgeted_user_texts(&items, 20_000), vec!["keep me"]);
    }

#[test]
    fn the_summarization_prompt_and_prefix_say_what_they_are() {
        // 提示词在脱钩时重写过，所以钉的是它**现在**的开场与结构，不是
        // 上游那句话：压缩提示词要求交出一份交接，摘要前缀则宣告自己
        // 是别的模型的总结。
        assert!(
            SUMMARIZATION_PROMPT.starts_with("This conversation is being compacted"),
            "{SUMMARIZATION_PROMPT:.120}"
        );
        assert!(
            SUMMARIZATION_PROMPT.contains("handoff"),
            "the prompt asks for a handoff: {SUMMARIZATION_PROMPT:.200}"
        );
        assert!(
            SUMMARY_PREFIX.starts_with("A previous model worked on this problem"),
            "{SUMMARY_PREFIX:.120}"
        );
        assert!(
            !SUMMARY_PREFIX.ends_with('\n'),
            "the prefix has no trailing newline — the bridge adds the separator"
        );
    }

#[test]
    fn the_user_message_budget_keeps_the_newest_messages_within_the_cap() {
        // Newest→oldest walk keeping whole messages, re-reversed to
        // chronological order — codex's `build_compacted_history` selection.
        let items = vec![
            message(Role::User, "oldest message dropped"), // over budget
            message(Role::Assistant, "reply"),
            message(Role::User, "abcd"), // 1 token
            message(Role::User, "efgh"), // 1 token
        ];
        assert_eq!(budgeted_user_texts(&items, 2), vec!["abcd", "efgh"]);
    }

#[test]
    fn truncating_to_a_token_budget_keeps_head_and_tail_with_a_marker() {
        // Codex's `truncate_middle_with_token_budget`: half the byte budget from
        // the head, half from the tail, an `…N tokens truncated…` marker between.
        let text = "aaaaaaaaaa..bbbbbbbbbb"; // 22 bytes
        let out = truncate_middle_to_tokens(text, 5); // 20-byte budget
        assert!(out.starts_with("aaaaaaaaaa"), "{out:?}");
        assert!(out.ends_with("bbbbbbbbbb"), "{out:?}");
        assert!(out.contains("tokens truncated…"), "{out:?}");
    }
}

/// 截断与预算在**字符边界**上的行为——用真实的 CJK 与 emoji 文本钉住。
#[cfg(test)]
mod boundaries {
    use super::*;
    use zeroth_model::types::{HistoryItem, Message, Role};

    fn user(text: &str) -> HistoryItem {
        HistoryItem::Message(Message {
            role: Role::User,
            text: text.to_string(),
            timestamp: String::new(),
            images: Vec::new(),
        })
    }

    #[test]
    fn truncation_never_splits_a_multibyte_character() {
        // 每个汉字三字节、每个 emoji 四字节：按字节取半必然落在字符中间，
        // 结果仍必须是合法 UTF-8，且首尾都落在字符边界上。
        for unit in ["汉字", "🦀🚀", "a汉b🦀c"] {
            let text: String = unit.repeat(400);
            let out = truncate_middle_to_tokens(&text, 40);
            assert!(out.len() < text.len(), "it was truncated");
            assert!(out.contains("tokens truncated"), "{out:.80}");
            // 构造 String 本身就要求合法 UTF-8；再确认没有替换字符混进来。
            assert!(!out.contains('\u{FFFD}'), "no lossy replacement: {out:.80}");
            assert!(
                out.starts_with(&text[..out.find('…').expect("marker")].to_string()),
                "the head is a literal prefix"
            );
        }
    }

    #[test]
    fn a_text_exactly_at_the_budget_is_returned_untouched() {
        // 预算按字节算：正好等于上限时不截断，也不加标记。
        let text = "x".repeat(APPROX_BYTES_PER_TOKEN * 10);
        assert_eq!(truncate_middle_to_tokens(&text, 10), text);
        assert_eq!(approx_token_count(&text), 10);
    }

    #[test]
    fn the_budget_walk_stays_within_its_cap_plus_the_marker() {
        // 从新到旧挑，挑中的正文不得超过预算——压缩后的上下文比原来还长
        // 就是最糟的回归。唯一允许超出的部分是截断标记本身（「…N tokens
        // truncated…」），它有固定成本，所以上限是预算加它。
        let history: Vec<HistoryItem> = (0..40)
            .map(|n| user(&"字".repeat(n * 7 + 1)))
            .collect();
        const MARKER_TOKENS: usize = 8;
        for budget in [16usize, 33, 64, 200] {
            let picked = budgeted_user_texts(&history, budget);
            let total: usize = picked.iter().map(|text| approx_token_count(text)).sum();
            assert!(
                total <= budget + MARKER_TOKENS,
                "budget {budget} picked {total} tokens: {picked:?}"
            );
        }
    }

    #[test]
    fn the_walk_keeps_the_newest_first_and_drops_the_oldest() {
        let history: Vec<HistoryItem> = ["oldest", "middle", "newest"]
            .into_iter()
            .map(|text| user(&text.repeat(10)))
            .collect();
        let picked = budgeted_user_texts(&history, approx_token_count(&"newest".repeat(10)));
        assert_eq!(picked.len(), 1, "{picked:?}");
        assert!(picked[0].starts_with("newest"), "{picked:?}");
    }

    #[test]
    fn a_budget_too_small_for_the_marker_still_yields_the_marker() {
        // 截断标记本身有成本：预算小到装不下它时，结果仍是「…N tokens
        // truncated…」而不是空串——空串会让模型以为那一轮什么也没说。
        let text = "x".repeat(4_000);
        let out = truncate_middle_to_tokens(&text, 1);
        assert!(out.contains("tokens truncated"), "{out}");
        assert!(approx_token_count(&out) > 1, "the marker has a floor");
    }

    #[test]
    fn only_user_messages_with_text_are_candidates() {
        let history = vec![
            user("keep me"),
            HistoryItem::Message(Message {
                role: Role::Assistant,
                text: "not me".to_string(),
                timestamp: String::new(),
                images: Vec::new(),
            }),
        ];
        let picked = budgeted_user_texts(&history, 1_000);
        assert_eq!(picked, vec!["keep me".to_string()]);
    }
}
