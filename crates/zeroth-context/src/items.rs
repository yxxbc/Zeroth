//! 不带调用的历史条目怎样变成上下文：文本、通知、`!` 命令、悬空的 shell 头。
//!
//! 带调用的条目由 [`crate::calls`] 一轮一轮地折；这里处理剩下的全部，
//! 外加“这份历史里到底有没有对话”的快速判定。

use zeroth_model::context::ContextRole;
use zeroth_model::types::{HistoryItem, Role};

use crate::origins::{Derived, TextOrigin, push_text, push_user_text};

pub(crate) fn derive_item(out: &mut Derived, history: &[HistoryItem], position: usize) {
    match &history[position] {
        // Hook-injected conversation text (docs/tools/hooks.md): the model read
        // it as a user message mid-turn, so every later turn replays it
        // verbatim in place. A note with no text is the hooks' cell alone —
        // it gave the model nothing, so nothing is replayed (an empty entry
        // would merge into the next user message as a stray blank line).
        HistoryItem::HookNote(note) => {
            if !note.text.is_empty() {
                push_user_text(out, note.text.clone(), vec![], TextOrigin::Notice);
            }
        }
        HistoryItem::Message(message) => match message.role {
            // A pasted picture's placeholder names the file it was saved
            // at *here*, not in the request builder: the derived context
            // is what the model reads, so annotating any lower would
            // leave Ctrl+D showing text the wire never carried
            // (`docs/input/image-paste.md`). Per message, before the merge, so
            // each draft's `[Image #1]` names its own picture.
            Role::User => push_user_text(
                out,
                zeroth_text::paste::annotate_image_placeholders(&message.text, &message.images),
                message.images.clone(),
                TextOrigin::Typed,
            ),
            Role::Assistant => {
                push_text(out, ContextRole::Assistant, message.text.clone(), vec![]);
            }
            Role::Error => push_user_text(
                out,
                format!("[error] {}", message.text),
                vec![],
                TextOrigin::Notice,
            ),
            Role::System => push_user_text(
                out,
                format!("[system] {}", message.text),
                vec![],
                TextOrigin::Notice,
            ),
            Role::Shell => {
                // Its tool cell (recorded when the command resolves)
                // carries the command + output — except for a *dangling*
                // header: the app quit mid-command, so no tool ever
                // landed (docs/state/resume.md). Emit the bare command then, or
                // the run would vanish from the derived context while the
                // transcript still shows it.
                let resolved = matches!(
                    history.get(position + 1),
                    Some(HistoryItem::Tool(tool)) if tool.shell
                );
                if !resolved {
                    push_user_text(
                        out,
                        format!("$ {}", message.text),
                        vec![],
                        TextOrigin::Shell,
                    );
                }
            }
        },
        // The user's local `!` command: a natural shell transcript under
        // the user role (no native `tool` message — the model didn't
        // call it). A backend tool never reaches here: `round_at` takes
        // every call-bearing item.
        HistoryItem::Tool(tool) => {
            let mut text = format!("$ {}", tool.name);
            if !tool.output.is_empty() {
                text.push('\n');
                text.push_str(&tool.output);
            }
            push_user_text(out, text, vec![], TextOrigin::Shell);
        }
        HistoryItem::TaskCall(_) | HistoryItem::AgentGroup(_) => {
            unreachable!("call-bearing items are derived a round at a time")
        }
        HistoryItem::Summary(_) => {} // TUI chrome, not conversation
        // Unreachable through `context_messages` (it splits at the last
        // marker), but the mapping stays total: a marker inside a plain
        // run contributes nothing itself.
        HistoryItem::Compaction(_) => {}
        // A background shell's completion: a bracketed user-role note
        // carrying the outcome AND the output tail — the model reads the
        // result here (the rendered cell shows only the one-line headline).
        // User-role like the other notices: some providers reject a
        // non-leading `system` message. See docs/tools/background.md.
        HistoryItem::Background(notice) => {
            push_user_text(out, notice.context_text(), vec![], TextOrigin::Notice);
        }
        // A background agent's completion: the bracketed user-role note
        // carrying the outcome and the final response, exactly like a
        // background shell's (docs/agents/agent-tool.md).
        HistoryItem::AgentNotice(notice) => {
            push_user_text(out, notice.context_text(), vec![], TextOrigin::Notice);
        }
        // A settled thinking phase is **not** conversation: Chat
        // Completions has nowhere to put a previous round's raw
        // chain-of-thought, and re-sending it would burn context for
        // nothing. The Ctrl+D view showing no trace of it is the truth
        // about what the model receives (docs/ui/thinking-stream.md).
        HistoryItem::Reasoning(_) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::derive::context_messages;
    use crate::derive::derives_conversation;
    use crate::test_support::*;
    use zeroth_model::context::ContextMessage;
    use zeroth_model::status::TurnSummary;
    use zeroth_model::tools::ToolStatus;
    use zeroth_model::types::{HistoryItem, Message, Role};

    #[test]
    fn a_background_notice_becomes_a_bracketed_note_with_the_output_tail() {
        // The completion notice reaches the model as a user-role note carrying
        // the outcome and the final output tail — that's how the model can
        // summarise the result in the automatic follow-up turn
        // (docs/tools/background.md). The rendered cell shows only the headline.
        let history = vec![HistoryItem::Background(
            zeroth_model::types::BackgroundNotice {
                description: "Ping x.com 200 times".to_string(),
                id: "bash_1".to_string(),
                code: Some(0),
                killed: false,
                output_tail: "64 bytes from x.com\n200 packets transmitted".to_string(),
                origin: None,
                waiting: false,
                timestamp: String::new(),
            },
        )];
        let ctx = context_messages(&history);
        assert_eq!(ctx.len(), 1);
        assert_eq!(ctx[0].role, ContextRole::User);
        assert_eq!(
            ctx[0].text,
            "[background] Background command \"Ping x.com 200 times\" \
             completed (exit code 0).\nFinal output (tail):\n\
             64 bytes from x.com\n200 packets transmitted"
        );
    }

    #[test]
    fn a_backgrounded_tool_replays_its_model_facing_launch_text() {
        // A backgrounded bash call is still a native tool-call pair — the
        // stored output IS the model-facing launch text (the interim-output
        // path), so no special casing is needed.
        let history = vec![tool(
            "Bash",
            "ping -c 200 x.com",
            "Command running in the background. Output is streaming to /tmp/a0/s1/bash_1.output.",
            ToolStatus::Backgrounded,
            false,
        )];
        let ctx = context_messages(&history);
        assert_eq!(
            ctx[1],
            ContextMessage::tool_result(
                "call_0",
                "Command running in the background. Output is streaming to /tmp/a0/s1/bash_1.output."
            )
        );
    }

    #[test]
    fn a_dangling_shell_header_still_reaches_the_context() {
        // Quitting mid-`!` command records the Role::Shell header with no
        // tool cell behind it (the tool only lands when the command
        // resolves); after /resume the transcript shows `! make build` but
        // the derived context must not silently omit the run.
        let history = vec![message(Role::Shell, "make build")];
        let ctx = context_messages(&history);
        assert_eq!(
            ctx,
            vec![ContextMessage::new(ContextRole::User, "$ make build")]
        );
    }

    #[test]
    fn a_hook_cell_that_gave_the_model_nothing_changes_nothing_it_reads() {
        // docs/tools/hooks.md *The hook-run cell*: a hook that broke, or said
        // something to the user alone, leaves a cell with no text — and the
        // context is exactly what it would be without the cell.
        let cell = HistoryItem::HookNote(zeroth_model::types::HookNote {
            label: "Stop hook".into(),
            text: String::new(),
            report: Some(zeroth_model::hooks::HookReport {
                event: "Stop".into(),
                hooks: Vec::new(),
                warnings: vec!["hooks.json: a warning".into()],
            }),
            timestamp: String::new(),
        });
        let without = vec![
            message(Role::User, "fix it"),
            message(Role::Assistant, "done"),
        ];
        let mut with = without.clone();
        with.insert(2, cell.clone());
        with.push(message(Role::User, "and the docs"));
        let mut expected = without;
        expected.push(message(Role::User, "and the docs"));
        assert_eq!(context_messages(&with), context_messages(&expected));
        assert!(
            !derives_conversation(&[cell]),
            "a cell alone is no conversation"
        );
    }

    #[test]
    fn a_hook_note_replays_verbatim_as_a_user_message() {
        // The model read it as a user message mid-turn (docs/tools/hooks.md), so
        // every later turn replays exactly that — no prefix, no wrapper: the
        // producer already formatted the wire text.
        let history = vec![
            message(Role::User, "fix it"),
            message(Role::Assistant, "done"),
            HistoryItem::HookNote(zeroth_model::types::HookNote {
                label: "Stop hook".into(),
                text: "Stop hook feedback:\ntests are red".into(),
                report: None,
                timestamp: String::new(),
            }),
            message(Role::Assistant, "fixed for real"),
        ];
        let context = context_messages(&history);
        let roles_texts: Vec<(ContextRole, &str)> =
            context.iter().map(|m| (m.role, m.text.as_str())).collect();
        assert_eq!(
            roles_texts,
            vec![
                (ContextRole::User, "fix it"),
                (ContextRole::Assistant, "done"),
                (ContextRole::User, "Stop hook feedback:\ntests are red"),
                (ContextRole::Assistant, "fixed for real"),
            ]
        );
    }

    #[test]
    fn a_resolved_shell_headers_command_is_not_doubled() {
        // The header before a resolved shell tool stays skipped — only the
        // dangling case emits.
        let history = vec![
            message(Role::Shell, "pwd"),
            tool("pwd", "", "/home/user", ToolStatus::Ok, true),
        ];
        let ctx = context_messages(&history);
        assert_eq!(
            ctx,
            vec![ContextMessage::new(ContextRole::User, "$ pwd\n/home/user")]
        );
    }

    #[test]
    fn a_shell_run_becomes_a_natural_transcript_and_its_header_is_skipped() {
        // begin_shell records the Role::Shell header message *and* the shell
        // tool; only the tool reaches the context (it carries the command), as a
        // `$ command` transcript under the user role — no bracket, no native
        // `tool` message.
        let history = vec![
            message(Role::Shell, "pwd"),
            tool("pwd", "", "/home/user", ToolStatus::Ok, true),
        ];
        let ctx = context_messages(&history);
        assert_eq!(
            ctx,
            vec![ContextMessage::new(ContextRole::User, "$ pwd\n/home/user")]
        );
    }

    #[test]
    fn a_shell_run_with_no_output_is_just_the_command_line() {
        let history = vec![tool("true", "", "", ToolStatus::Ok, true)];
        let ctx = context_messages(&history);
        assert_eq!(ctx, vec![ContextMessage::new(ContextRole::User, "$ true")]);
    }

    #[test]
    fn notices_become_bracketed_user_role_notes() {
        // User-role, not system-role: some OpenAI-compatible providers reject
        // a non-leading `system` message, and adjacent notes merge into one
        // entry (the alternation-safe wire shape).
        let history = vec![
            message(Role::Error, "Conversation interrupted"),
            message(Role::System, "help text"),
        ];
        let ctx = context_messages(&history);
        assert_eq!(
            ctx,
            vec![ContextMessage::new(
                ContextRole::User,
                "[error] Conversation interrupted\n\n[system] help text"
            )]
        );
    }

    #[test]
    fn thinking_phases_are_skipped() {
        // Chat Completions has nowhere to put a previous round's raw
        // chain-of-thought, and re-sending it would burn context for nothing —
        // so the derived context (and the Ctrl+D view) shows no trace of it.
        // See docs/ui/thinking-stream.md.
        let history = vec![
            HistoryItem::Reasoning(zeroth_model::types::Reasoning {
                text: "a long private deliberation".to_string(),
                secs: 65,
                tokens: 1_500,
                timestamp: String::new(),
            }),
            HistoryItem::Message(Message {
                role: Role::Assistant,
                text: "the answer".to_string(),
                timestamp: String::new(),
                images: Vec::new(),
            }),
        ];
        let messages = context_messages(&history);
        assert_eq!(messages.len(), 1, "only the reply is conversation");
        assert_eq!(messages[0].text, "the answer");
    }

    #[test]
    fn turn_summaries_are_skipped() {
        let history = vec![HistoryItem::Summary(TurnSummary {
            verb: "Done",
            tokens: 0,
            estimated: 0,
            cached: 0,
            cache_write: 0,
            secs: 3,
            timestamp: String::new(),
            shells: 0,
        })];
        assert!(context_messages(&history).is_empty());
    }

    #[test]
    fn wire_names_match_the_openai_roles() {
        assert_eq!(ContextRole::System.wire_name(), "system");
        assert_eq!(ContextRole::User.wire_name(), "user");
        assert_eq!(ContextRole::Assistant.wire_name(), "assistant");
        assert_eq!(ContextRole::Tool.wire_name(), "tool");
    }
}
