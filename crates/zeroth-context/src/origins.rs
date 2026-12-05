//! 派生上下文里“谁说了什么”的记账：用户角色的文本来自哪里，以及合并规则。
//!
//! 一个用户消息可能由好几段拼成（键入、`!` 命令、通知、图片附件、摘要桥），
//! `/context` 页要按来源拆分用户那份窗口占用（`docs/architecture/context-usage.md`）。
//! 这里只放记账所需的最小状态：`Derived` 连同可选的区间表，两个压入助手。

use std::path::PathBuf;

use zeroth_model::context::{ContextMessage, ContextRole};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextOrigin {
    /// What the user typed (after a `/compact`, a recent one the shape kept).
    Typed,
    /// A `!` command the user ran, with its output.
    Shell,
    /// The app's own note to the model: an `[error]` or `[system]` notice, a
    /// background shell's or agent's completion, a hook's injected text.
    Notice,
    /// The note an image read's pixels ride with.
    Attachment,
    /// The bridge carrying the newest `/compact` summary.
    Summary,
    /// The `<system-reminder>` the window opens with.
    Reminder,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextSegment {
    /// The index of the message it landed in.
    pub message: usize,
    /// Its byte range in that message's text.
    pub range: std::ops::Range<usize>,
    /// Where it came from.
    pub origin: TextOrigin,
}

/// 相邻同角色纯文本合并时用的分隔——wire 历史回放里，助手文本块与它的
/// 工具调用之间就是这个空行（provider 的形状）。
pub const MERGE_SEPARATOR: &str = "\n\n";

pub(crate) struct Derived {
    pub(crate) messages: Vec<ContextMessage>,
    pub(crate) origins: Option<Vec<TextSegment>>,
}

impl std::ops::Deref for Derived {
    type Target = Vec<ContextMessage>;

    fn deref(&self) -> &Self::Target {
        &self.messages
    }
}

impl std::ops::DerefMut for Derived {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.messages
    }
}

pub(crate) fn push_text(
    out: &mut Vec<ContextMessage>,
    role: ContextRole,
    text: String,
    images: Vec<PathBuf>,
) -> (usize, std::ops::Range<usize>) {
    if let Some(last) = out.last_mut()
        && last.role == role
        && last.tool_calls.is_empty()
        && last.tool_call_id.is_none()
    {
        last.text.push_str(MERGE_SEPARATOR);
        let start = last.text.len();
        last.text.push_str(&text);
        last.images.extend(images);
        return (out.len() - 1, start..start + text.len());
    }
    let len = text.len();
    out.push(ContextMessage {
        role,
        text,
        images,
        tool_calls: Vec::new(),
        tool_call_id: None,
    });
    (out.len() - 1, 0..len)
}

pub(crate) fn push_user_text(
    out: &mut Derived,
    text: String,
    images: Vec<PathBuf>,
    origin: TextOrigin,
) {
    let (message, range) = push_text(out, ContextRole::User, text, images);
    if let Some(origins) = &mut out.origins {
        origins.push(TextSegment {
            message,
            range,
            origin,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SUMMARY_PREFIX;
    use crate::derive::context_messages;
    use crate::test_support::*;
    use zeroth_model::tools::ToolStatus;
    use zeroth_model::types::{HistoryItem, Message, Role};

    #[test]
    fn a_compactions_texts_are_typed_and_its_bridge_the_summary() {
        // After a `/compact`, the recent user texts the shape keeps are still
        // the user's, and the bridge from the *last* marker is the summary.
        let history = vec![
            message(Role::User, "first ask"),
            compaction("the first"),
            message(Role::User, "then more"),
            compaction("the second"),
            message(Role::User, "next"),
        ];
        let origins = named(&history);
        let summary: Vec<&(usize, String, TextOrigin)> = origins
            .iter()
            .filter(|(.., origin)| *origin == TextOrigin::Summary)
            .collect();
        assert_eq!(summary.len(), 1, "{origins:?}");
        assert_eq!(summary[0].1, format!("{SUMMARY_PREFIX}\nthe second"));
        assert!(
            origins
                .iter()
                .filter(|(.., origin)| *origin == TextOrigin::Typed)
                .any(|(_, text, _)| text == "then more"),
            "{origins:?}"
        );
        assert!(
            origins
                .iter()
                .any(|(_, text, origin)| text == "next" && *origin == TextOrigin::Typed),
            "{origins:?}"
        );
    }

    #[test]
    fn a_user_message_carries_its_image_attachments() {
        let history = vec![HistoryItem::Message(Message {
            role: Role::User,
            text: "[Image #1] what is this?".to_string(),
            timestamp: String::new(),
            images: vec![PathBuf::from("/tmp/shot.png")],
        })];
        let ctx = context_messages(&history);
        assert_eq!(ctx.len(), 1);
        assert_eq!(ctx[0].role, ContextRole::User);
        // The derived context *is* the wire text, so the placeholder names
        // the file the picture was saved at here — not one layer lower in
        // the request builder, where Ctrl+D could not see it
        // (`docs/input/image-paste.md`).
        assert_eq!(ctx[0].text, "[Image #1: /tmp/shot.png] what is this?");
        assert_eq!(ctx[0].images, vec![PathBuf::from("/tmp/shot.png")]);
    }

    #[test]
    fn merged_user_entries_concatenate_their_image_attachments() {
        // A batch's messages merge into one user entry; both attachments ride.
        let history = vec![
            HistoryItem::Message(Message {
                role: Role::User,
                text: "[Image #1] first".to_string(),
                timestamp: String::new(),
                images: vec![PathBuf::from("/a.png")],
            }),
            HistoryItem::Message(Message {
                role: Role::User,
                text: "[Image #1] second".to_string(),
                timestamp: String::new(),
                images: vec![PathBuf::from("/b.png")],
            }),
        ];
        let ctx = context_messages(&history);
        assert_eq!(ctx.len(), 1);
        assert_eq!(
            ctx[0].text, "[Image #1: /a.png] first\n\n[Image #1: /b.png] second",
            "each draft's placeholder names its own picture — the annotation \
             runs per message, before the merge"
        );
        assert_eq!(
            ctx[0].images,
            vec![PathBuf::from("/a.png"), PathBuf::from("/b.png")]
        );
    }

    #[test]
    fn origins_name_where_each_user_text_came_from() {
        // What `/context` splits the user's share of the window by
        // (docs/architecture/context-usage.md). The derivation merges adjacent user-role
        // texts into one message — a `!` command, the app's notice and the
        // next typed message land in the same one — so where each came from
        // is noted as it is pushed.
        let history = vec![
            message(Role::User, "hello"),
            message(Role::Assistant, "hi"),
            message(Role::Shell, "ls"),
            tool("ls", "", "file.txt", ToolStatus::Ok, true),
            message(Role::System, "Copied"),
            message(Role::Error, "Conversation interrupted"),
            message(Role::User, "and now"),
        ];
        assert_eq!(
            named(&history),
            vec![
                (0, "hello".to_string(), TextOrigin::Typed),
                (2, "$ ls\nfile.txt".to_string(), TextOrigin::Shell),
                (2, "[system] Copied".to_string(), TextOrigin::Notice),
                (
                    2,
                    "[error] Conversation interrupted".to_string(),
                    TextOrigin::Notice
                ),
                (2, "and now".to_string(), TextOrigin::Typed),
            ]
        );
    }

    #[test]
    fn user_and_assistant_text_map_verbatim_in_order() {
        let history = vec![
            message(Role::User, "hello there"),
            message(Role::Assistant, "hi! how can I help?"),
            message(Role::User, "what's 2+2?"),
        ];
        let ctx = context_messages(&history);
        assert_eq!(
            ctx,
            vec![
                ContextMessage::new(ContextRole::User, "hello there"),
                ContextMessage::new(ContextRole::Assistant, "hi! how can I help?"),
                ContextMessage::new(ContextRole::User, "what's 2+2?"),
            ]
        );
    }
}

/// 区间记账的结构不变量：`/context` 页按它拆分用户那份窗口占用，所以
/// 区间必须严格落在消息内、互不重叠、按序排列。
#[cfg(test)]
mod tiling {
    use super::*;
    use crate::derive::context_messages_with_origins;
    use crate::test_support::*;
    use zeroth_model::context::ContextRole;
    use zeroth_model::types::{HistoryItem, Role};

    /// 一条把多种来源塞进同一用户消息的历史：键入、`!` 命令、钩子注记、
    /// 压缩桥，中间夹着助手回复与工具调用，好让合并真的发生。
    fn mixed() -> Vec<HistoryItem> {
        vec![
            message(Role::User, "first question"),
            message(Role::Assistant, "an answer"),
            tool(
                "bash",
                "pwd",
                "/tmp",
                zeroth_model::tools::ToolStatus::Ok,
                true,
            ),
            message(Role::User, "second question"),
            HistoryItem::HookNote(zeroth_model::types::HookNote {
                text: "hook context".to_string(),
                label: "Stop hook".to_string(),
                report: None,
                timestamp: String::new(),
            }),
            message(Role::User, "third question"),
        ]
    }

    #[test]
    fn every_segment_lies_inside_its_message_and_in_ascending_order() {
        let (messages, origins) = context_messages_with_origins(&mixed());
        let mut last = (0usize, 0usize);
        for segment in &origins {
            assert!(segment.message < messages.len(), "{segment:?}");
            let text = &messages[segment.message].text;
            assert!(
                segment.range.start <= segment.range.end && segment.range.end <= text.len(),
                "out of bounds: {segment:?} of {text:?}"
            );
            assert!(
                text.is_char_boundary(segment.range.start)
                    && text.is_char_boundary(segment.range.end),
                "a range must not split a character: {segment:?}"
            );
            let key = (segment.message, segment.range.start);
            assert!(key >= last, "segments must ascend: {last:?} then {key:?}");
            last = key;
        }
    }

    #[test]
    fn segments_of_one_message_never_overlap() {
        let (messages, origins) = context_messages_with_origins(&mixed());
        for index in 0..messages.len() {
            let mut ranges: Vec<_> = origins
                .iter()
                .filter(|segment| segment.message == index)
                .map(|segment| segment.range.clone())
                .collect();
            ranges.sort_by_key(|range| range.start);
            for pair in ranges.windows(2) {
                assert!(
                    pair[0].end <= pair[1].start,
                    "overlapping segments in message {index}: {pair:?}"
                );
            }
        }
    }

    #[test]
    fn the_segments_explain_most_of_every_user_message() {
        // 区间之外只剩合并用的分隔符（`\n\n`）。若有一段正文没人认领，
        // `/context` 的拆分就会和实际占用对不上。
        let (messages, origins) = context_messages_with_origins(&mixed());
        for (index, message) in messages.iter().enumerate() {
            if message.role != ContextRole::User {
                continue;
            }
            let claimed: usize = origins
                .iter()
                .filter(|segment| segment.message == index)
                .map(|segment| segment.range.len())
                .sum();
            let gaps = message.text.len().saturating_sub(claimed);
            let separators = origins
                .iter()
                .filter(|segment| segment.message == index)
                .count()
                .saturating_sub(1)
                * MERGE_SEPARATOR.len();
            assert!(
                gaps <= separators,
                "message {index} has {gaps} unclaimed bytes beyond {separators} separators: {:?}",
                message.text
            );
        }
    }

    #[test]
    fn a_message_with_no_user_text_contributes_no_segments() {
        let (messages, origins) =
            context_messages_with_origins(&[message(Role::Assistant, "only an answer")]);
        assert_eq!(messages.len(), 1);
        assert!(origins.is_empty(), "{origins:?}");
    }
}
