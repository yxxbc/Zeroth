//! 一轮工具调用按 wire 原样回放：调用、结果、图片附件、轮内通知。
//!
//! 历史里一次并行批次是若干条记录，而 provider 看到的是一条助手消息携带
//! 全部调用、随后按模型给的顺序排开的全部结果（`docs/architecture/context.md`）。
//! 这里负责把记录重新折成那个形状——包括模型给的调用序号、批次的边界、
//! 记录里没写参数时按旧表重建。

use std::path::PathBuf;

use zeroth_model::context::{ContextMessage, ContextRole, ContextToolCall};
use zeroth_model::tools::ToolCall;
use zeroth_model::types::{HistoryItem, is_image_read_output, wire_tool_name};
use zeroth_tools::image_attachment_note;

use crate::origins::{Derived, TextOrigin, push_user_text};

pub(crate) fn reconstruct_arguments(tool: &ToolCall) -> String {
    // The model's own arguments, when the call recorded them: nothing to
    // reconstruct, and nothing lost — a `write`'s whole `content`, an
    // `edit`'s two strings, a `bash` call's `timeout` all replay as sent.
    // This is what lets those tools' results collapse to one line: the
    // conversation carries the change on the *call* now, not in the result
    // (`docs/tools/tools.md`). Guarded on parsing as an object, since a validating
    // provider rejects anything else — a damaged record falls through to the
    // per-tool table below, which is also what every pre-field rollout, the
    // `!` shell, and a hand-scripted event take.
    if let Some(arguments) = &tool.arguments
        && serde_json::from_str::<serde_json::Value>(arguments.trim()).is_ok_and(|v| v.is_object())
    {
        return arguments.trim().to_string();
    }
    // The legacy table: what a record with no arguments of its own can be
    // rebuilt into from the one-line summary. Lossy by construction — it is
    // why the arguments are recorded now — but it keeps a pre-field rollout
    // replaying exactly as it always did.
    let key = match tool.name.as_str() {
        "Bash" => "command",
        "Read" | "Write" | "Edit" => "path",
        // A `skill` call's summary *is* the skill name (`docs/tools/skills.md`), so
        // it reconstructs exactly — and it must, since `skill` is a required
        // parameter a validating provider rejects the call without. The
        // optional `args` are lossy the same way `bash`'s `timeout` is;
        // the result below carries the body they already rendered into.
        zeroth_tools_skill::skills::SKILL_TOOL_DISPLAY => "skill",
        _ => return "{}".to_string(),
    };
    serde_json::json!({ key: tool.args }).to_string()
}

#[derive(Default)]
pub(crate) struct CallIds {
    used: std::collections::HashSet<String>,
    next: usize,
}

impl CallIds {
    fn claim(&mut self, recorded: Option<&str>) -> String {
        if let Some(id) = recorded.filter(|id| !id.is_empty() && !self.used.contains(*id)) {
            self.used.insert(id.to_string());
            return id.to_string();
        }
        loop {
            let candidate = format!("call_{}", self.next);
            self.next += 1;
            if self.used.insert(candidate.clone()) {
                return candidate;
            }
        }
    }
}

pub(crate) struct Round<'a> {
    calls: Vec<&'a HistoryItem>,
    deferred: Vec<&'a HistoryItem>,
    pub(crate) end: usize,
}

pub(crate) struct RoundEntry {
    position: Option<usize>,
    call: ContextToolCall,
    result: ContextMessage,
    attachment: Option<(String, PathBuf)>,
}

pub(crate) fn batch_of(item: &HistoryItem) -> Option<u64> {
    match item {
        HistoryItem::Tool(tool) if !tool.shell => tool.batch,
        HistoryItem::TaskCall(record) => record.batch,
        HistoryItem::AgentGroup(group) => group.batch,
        _ => None,
    }
}

pub(crate) fn is_call_bearing(item: &HistoryItem) -> bool {
    matches!(
        item,
        HistoryItem::Tool(tool) if !tool.shell
    ) || matches!(item, HistoryItem::TaskCall(_) | HistoryItem::AgentGroup(_))
}

pub(crate) fn is_deferrable_notice(item: &HistoryItem) -> bool {
    matches!(
        item,
        HistoryItem::Background(_) | HistoryItem::AgentNotice(_)
    )
}

pub(crate) fn round_at(history: &[HistoryItem], position: usize) -> Option<Round<'_>> {
    let first = history.get(position)?;
    if !is_call_bearing(first) {
        return None;
    }
    let mut round = Round {
        calls: vec![first],
        deferred: Vec::new(),
        end: position + 1,
    };
    let Some(batch) = batch_of(first) else {
        return Some(round);
    };
    loop {
        let mut next = round.end;
        while history.get(next).is_some_and(is_deferrable_notice) {
            next += 1;
        }
        match history.get(next) {
            Some(item) if is_call_bearing(item) && batch_of(item) == Some(batch) => {
                round.deferred.extend(&history[round.end..next]);
                round.calls.push(item);
                round.end = next + 1;
            }
            _ => return Some(round),
        }
    }
}

pub(crate) fn derive_round(out: &mut Derived, round: &Round<'_>, ids: &mut CallIds) {
    let mut entries = Vec::new();
    for item in &round.calls {
        record_calls(item, ids, &mut entries);
    }
    // The wire's order is the model's, and the records say where each call
    // sat (`ToolCall::position`); the recorded order stands where they
    // don't — a batch no round announced, a rollout written before the
    // field — and a positioned call sorts ahead of one without, which an
    // announced round never mixes. Stable, so ties keep the recorded order.
    entries.sort_by_key(|entry| entry.position.map_or((1, 0), |position| (0, position)));
    let mut calls = Vec::with_capacity(entries.len());
    let mut results = Vec::with_capacity(entries.len());
    let mut attachments = Vec::new();
    for entry in entries {
        calls.push(entry.call);
        results.push(entry.result);
        attachments.extend(entry.attachment);
    }
    if !calls.is_empty() {
        match out.last_mut() {
            Some(last) if last.role == ContextRole::Assistant && last.tool_call_id.is_none() => {
                last.tool_calls.extend(calls);
            }
            _ => out.push(ContextMessage::assistant_tool_calls("", calls)),
        }
        out.extend(results);
    }
    for (note, path) in attachments {
        push_user_text(out, note, vec![path], TextOrigin::Attachment);
    }
    for item in &round.deferred {
        match item {
            HistoryItem::Background(notice) => {
                push_user_text(out, notice.context_text(), vec![], TextOrigin::Notice);
            }
            HistoryItem::AgentNotice(notice) => {
                push_user_text(out, notice.context_text(), vec![], TextOrigin::Notice);
            }
            _ => {}
        }
    }
}

pub(crate) fn record_calls(item: &HistoryItem, ids: &mut CallIds, entries: &mut Vec<RoundEntry>) {
    match item {
        HistoryItem::Tool(tool) => {
            let id = ids.claim(tool.call_id.as_deref());
            // A legacy `bash_session` call replays as the tool that does the
            // same thing now, so the request names only tools it offers
            // (`docs/tools/bash-tools.md`).
            let (name, arguments) = if tool.name == zeroth_tools::BASH_SESSION_TOOL_DISPLAY {
                let (name, arguments) =
                    zeroth_tools::legacy_session_call(&reconstruct_arguments(tool));
                (name.to_string(), arguments)
            } else {
                (wire_tool_name(&tool.name), reconstruct_arguments(tool))
            };
            let call = ContextToolCall::new(id.clone(), name, arguments);
            // The **model-facing** result, not the cell text: a permission
            // rejection's display is a one-liner while the model read the
            // full stop-and-wait instruction — with Tab's amend feedback
            // appended. Replaying the display would drop what the user
            // asked for from every later turn (`docs/state/permissions.md`).
            let result = ContextMessage::tool_result(id, tool.context_text());
            // An image `read` (docs/tools/tools.md): the live agent loop attached
            // the pixels as a follow-up user message; replay the same shape
            // so later turns keep seeing them. The stored args are the path
            // — the backend re-encodes it each request (a gone file becomes
            // an `[image unavailable]` note there).
            let attachment = (tool.name == "Read" && is_image_read_output(&tool.output))
                .then(|| (image_attachment_note(&tool.args), PathBuf::from(&tool.args)));
            entries.push(RoundEntry {
                position: tool.position,
                call,
                result,
                attachment,
            });
        }
        // A task tool call (`docs/tools/task-tools.md`): invisible inline, but the
        // model made the call and read the result — replay the same native
        // pair every other tool gets, so later turns keep its memory of the
        // plan — carrying the model's own arguments, the same way an
        // ordinary tool record now does. A record written before the field
        // existed — or one whose arguments didn't parse — replays as `{}`,
        // which is what it always did.
        HistoryItem::TaskCall(record) => {
            let id = ids.claim(record.call_id.as_deref());
            let arguments = Some(record.arguments.trim())
                .filter(|a| serde_json::from_str::<serde_json::Value>(a).is_ok())
                .unwrap_or("{}");
            entries.push(RoundEntry {
                position: record.position,
                call: ContextToolCall::new(id.clone(), wire_tool_name(&record.name), arguments),
                result: ContextMessage::tool_result(id, record.output.clone()),
                attachment: None,
            });
        }
        // A resolved subagent group (`docs/agents/agent-tool.md`): the parent made
        // one `agent` call per entry and received one result — the native
        // tool-call pair replays exactly that, each result carrying the
        // **immutable** model-facing `output` (the framed response / launch
        // acknowledgement / stopped note the model actually read — never
        // the display fields a later completion updates).
        HistoryItem::AgentGroup(group) => {
            for agent in &group.agents {
                let id = ids.claim(agent.call_id.as_deref());
                entries.push(RoundEntry {
                    position: agent.position,
                    call: ContextToolCall::new(id.clone(), "agent", agent_arguments(agent, group)),
                    result: ContextMessage::tool_result(id, agent.output.clone()),
                    attachment: None,
                });
            }
        }
        _ => {}
    }
}

pub(crate) fn agent_arguments(
    entry: &zeroth_model::types::AgentGroupEntry,
    group: &zeroth_model::types::AgentGroup,
) -> String {
    // The model's own arguments when the launch recorded them (the round
    // announced its calls), so the replay is what the provider saw byte for
    // byte; the rebuilt object below is what a record made before the field
    // existed replays as. Guarded on parsing as an object, like every other
    // recorded argument string.
    if let Some(arguments) = &entry.arguments
        && serde_json::from_str::<serde_json::Value>(arguments.trim()).is_ok_and(|v| v.is_object())
    {
        return arguments.trim().to_string();
    }
    serde_json::json!({
        "description": entry.description,
        "prompt": entry.prompt,
        "subagent_type": entry.agent_type,
        "run_in_background": group.background,
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::derive::context_messages;
    use crate::test_support::*;
    use zeroth_model::tools::ToolStatus;
    use zeroth_model::types::{HistoryItem, Message, Role};

    #[test]
    fn a_backend_tool_becomes_a_native_call_plus_tool_result() {
        // No preceding assistant text: a fresh empty-content assistant message
        // carries the tool call, and a `tool`-role result follows, paired by id.
        let history = vec![tool(
            "Read",
            "src/main.rs",
            "fn main() {}",
            ToolStatus::Ok,
            false,
        )];
        let ctx = context_messages(&history);
        assert_eq!(
            ctx,
            vec![
                ContextMessage::assistant_tool_calls(
                    "",
                    vec![ContextToolCall::new(
                        "call_0",
                        "read",
                        r#"{"path":"src/main.rs"}"#
                    )]
                ),
                ContextMessage::tool_result("call_0", "fn main() {}"),
            ]
        );
    }

    #[test]
    fn a_bash_echo_of_the_marker_is_not_an_attachment() {
        // Only a `read` cell can carry an image — a bash command whose output
        // merely starts with the marker text must not inject a phantom note.
        let history = vec![tool(
            "Bash",
            "cat log.txt",
            "Read image assets/shot.png (PNG, 3x2, 90 B)",
            ToolStatus::Ok,
            false,
        )];
        let ctx = context_messages(&history);
        assert_eq!(ctx.len(), 2, "no note for a bash cell: {ctx:?}");
    }

    #[test]
    fn a_bash_tool_reconstructs_a_command_argument() {
        let history = vec![tool(
            "Bash",
            "grep -n TODO",
            "no matches",
            ToolStatus::Ok,
            false,
        )];
        let ctx = context_messages(&history);
        assert_eq!(ctx[0].role, ContextRole::Assistant);
        assert_eq!(
            ctx[0].tool_calls,
            vec![ContextToolCall::new(
                "call_0",
                "bash",
                r#"{"command":"grep -n TODO"}"#
            )]
        );
        assert_eq!(ctx[1], ContextMessage::tool_result("call_0", "no matches"));
    }

    #[test]
    fn a_batch_replays_as_one_assistant_message_carrying_its_recorded_ids() {
        // A parallel batch is one assistant message on the wire, its calls
        // under the provider's own ids; the records carry both, so the
        // derived context sends the provider the prefix it already cached
        // rather than one call per message under `call_N` ids.
        let history = vec![
            message(Role::User, "read both"),
            message(Role::Assistant, "Reading both."),
            batched("Read", "a.rs", "source A", 1, "call_provider_a"),
            batched("Read", "b.rs", "source B", 1, "call_provider_b"),
            message(Role::Assistant, "Both fine."),
        ];
        let ctx = context_messages(&history);
        assert_eq!(ctx.len(), 5, "{ctx:?}");
        assert_eq!(ctx[1].role, ContextRole::Assistant);
        assert_eq!(ctx[1].text, "Reading both.");
        assert_eq!(
            ctx[1].tool_calls,
            vec![
                ContextToolCall::new("call_provider_a", "read", r#"{"path":"a.rs"}"#),
                ContextToolCall::new("call_provider_b", "read", r#"{"path":"b.rs"}"#),
            ]
        );
        assert_eq!(
            ctx[2],
            ContextMessage::tool_result("call_provider_a", "source A")
        );
        assert_eq!(
            ctx[3],
            ContextMessage::tool_result("call_provider_b", "source B")
        );
        assert_eq!(ctx[4].text, "Both fine.");
    }

    #[test]
    fn a_call_without_recorded_arguments_falls_back_to_the_old_reconstruction() {
        // Rollouts written before the field, the `!` shell, the offline
        // dummy: the per-tool table still answers, so an old session replays
        // exactly as it did.
        let history = vec![tool(
            "Write",
            "hello.py",
            "Wrote 1 line",
            ToolStatus::Ok,
            false,
        )];
        let ctx = context_messages(&history);
        assert_eq!(ctx[0].tool_calls[0].arguments, r#"{"path":"hello.py"}"#);
    }

    #[test]
    fn a_companion_call_replays_under_its_own_wire_name_with_its_arguments() {
        // `BashSend` lowercases to `bashsend`, the name the model called — the
        // task tools' convention, so the replay needs no table for it
        // (docs/tools/bash-tools.md).
        let arguments = r#"{"session_id":"b7x2k9m1q","input":"print(1)<Enter>"}"#;
        let history = vec![tool_with_arguments(
            zeroth_tools::BASH_SEND_DISPLAY,
            "b7x2k9m1q ← print(1)⏎",
            arguments,
            "Running (session b7x2k9m1q, waiting for input)\n>>> print(1)\n1\n>>>",
        )];
        let ctx = context_messages(&history);
        assert_eq!(ctx[0].tool_calls[0].name, zeroth_tools::BASH_SEND_TOOL);
        assert_eq!(ctx[0].tool_calls[0].arguments, arguments);
    }

    #[test]
    fn a_failed_tool_conveys_the_failure_in_the_result_content() {
        // The native shape carries no ok/failed tag — the error rides in the
        // tool result content (as the executor framed it), where the model reads
        // it, and the red cell is a TUI-only concern.
        let history = vec![tool(
            "Bash",
            "grep -n TODO",
            "Exit code: 1\nno matches",
            ToolStatus::Failed,
            false,
        )];
        let ctx = context_messages(&history);
        assert_eq!(ctx[1].role, ContextRole::Tool);
        assert_eq!(ctx[1].text, "Exit code: 1\nno matches");
    }

    #[test]
    fn a_legacy_session_call_replays_as_the_tool_that_does_it_now() {
        // `bash_session` is executed but no longer offered: a resumed
        // conversation's request must name only tools it offers, or a
        // validating provider rejects the round (docs/tools/bash-tools.md).
        let replayed = |arguments: &str| {
            let history = vec![tool_with_arguments(
                zeroth_tools::BASH_SESSION_TOOL_DISPLAY,
                "b1",
                arguments,
                "Running (session b1)\n(no new output)",
            )];
            let ctx = context_messages(&history);
            let call = &ctx[0].tool_calls[0];
            (call.name.clone(), call.arguments.clone())
        };
        assert_eq!(
            replayed(r#"{"session_id":"b1","input":"print(1)\n"}"#),
            (
                "bashsend".to_string(),
                r#"{"session_id":"b1","input":"print(1)\n"}"#.to_string()
            )
        );
        assert_eq!(
            replayed(r#"{"session_id":"b1","timeout":30000}"#),
            (
                "bashwait".to_string(),
                r#"{"session_id":"b1","wait":30}"#.to_string()
            )
        );
        assert_eq!(
            replayed(r#"{"session_id":"b1","input":"q","kill":true}"#),
            ("bashkill".to_string(), r#"{"session_id":"b1"}"#.to_string())
        );
    }

    #[test]
    fn a_notice_committed_inside_a_batch_replays_after_it() {
        // A completion cell can commit between two cells of one batch (a
        // tool resolution is a safe boundary, docs/tools/background.md), but the
        // model read that note at the next round's top — after every result
        // — so the replay keeps the batch whole and the note behind it.
        let history = vec![
            message(Role::User, "go"),
            batched("Bash", "ls", "a", 1, "call_a"),
            HistoryItem::AgentNotice(zeroth_model::types::AgentNotice {
                id: "a1".into(),
                description: "Fetch Warsaw".into(),
                status: zeroth_model::types::AgentStatus::Done,
                secs: 35,
                result: "19°C".into(),
                timestamp: String::new(),
                user_messages: Vec::new(),
                resumed: false,
            }),
            batched("Bash", "pwd", "/x", 1, "call_b"),
        ];
        let ctx = context_messages(&history);
        assert_eq!(ctx.len(), 5, "{ctx:?}");
        assert_eq!(ctx[1].tool_calls.len(), 2);
        assert_eq!(ctx[2], ContextMessage::tool_result("call_a", "a"));
        assert_eq!(ctx[3], ContextMessage::tool_result("call_b", "/x"));
        assert_eq!(ctx[4].role, ContextRole::User);
        assert!(ctx[4].text.contains("19°C"), "{ctx:?}");
    }

    #[test]
    fn a_recorded_id_already_used_is_replaced_by_a_synthetic_one() {
        // Two records claiming one id cannot both keep it — a provider pairs
        // results by id — so the second falls back to a synthesized id that
        // no other call in the derivation carries.
        let history = vec![
            message(Role::User, "go"),
            batched("Bash", "ls", "a", 1, "call_0"),
            batched("Bash", "pwd", "/x", 2, "call_0"),
        ];
        let ctx = context_messages(&history);
        let first = ctx[1].tool_calls[0].id.clone();
        let second = ctx[3].tool_calls[0].id.clone();
        assert_eq!(first, "call_0");
        assert_ne!(second, first);
        assert_eq!(ctx[2].tool_call_id.as_deref(), Some(first.as_str()));
        assert_eq!(ctx[4].tool_call_id.as_deref(), Some(second.as_str()));
    }

    #[test]
    fn a_rejected_tool_replays_the_model_facing_result_not_the_cell_text() {
        // A permission rejection resolves with TWO texts (`docs/state/permissions.md`):
        // the short red cell output the user reads, and the longer stop-and-wait
        // instruction the *model* read as the tool result — with Tab's amend
        // feedback appended. The replay must be the latter, or the next turn
        // silently drops what the user asked for.
        let history = vec![rejected_tool(
            "Write",
            "hello.py",
            "User rejected write to hello.py",
            "The user doesn't want to proceed with this tool use.\nThe user provided the \
             following instructions instead: just print it instead",
        )];
        let ctx = context_messages(&history);
        assert_eq!(ctx[1].role, ContextRole::Tool);
        assert_eq!(
            ctx[1].text,
            "The user doesn't want to proceed with this tool use.\nThe user provided the \
             following instructions instead: just print it instead"
        );
    }

    #[test]
    fn a_round_replays_its_calls_in_the_models_order_not_the_records() {
        // The wire had [bash, agent, read] in one assistant message. The
        // records land agent-first (a group resolves before the round's
        // ordinary calls run), so without the position the replay would
        // send [agent, bash, read] — a different prefix from the one the
        // provider cached (docs/providers/prompt-caching.md).
        let arguments = r#"{"description":"Fetch","prompt":"p","subagent_type":"explore"}"#;
        let mut bash = batched("Bash", "ls", "files", 1, "call_bash");
        let mut read = batched("Read", "a.rs", "source", 1, "call_read");
        for (item, position) in [(&mut bash, 0), (&mut read, 2)] {
            let HistoryItem::Tool(tool) = item else {
                unreachable!()
            };
            tool.position = Some(position);
        }
        let history = vec![
            message(Role::User, "go"),
            HistoryItem::AgentGroup(zeroth_model::types::AgentGroup {
                background: false,
                agents: vec![zeroth_model::types::AgentGroupEntry {
                    id: "a1".into(),
                    description: "Fetch".into(),
                    agent_type: "explore".into(),
                    prompt: "p".into(),
                    status: zeroth_model::types::AgentStatus::Done,
                    tool_uses: 0,
                    tokens: 0,
                    secs: 0,
                    result: String::new(),
                    tool_headers: Vec::new(),
                    output: "framed response".into(),
                    call_id: Some("call_agent".into()),
                    arguments: Some(arguments.into()),
                    position: Some(1),
                }],
                timestamp: String::new(),
                batch: Some(1),
            }),
            bash,
            read,
        ];
        let ctx = context_messages(&history);
        assert_eq!(ctx.len(), 5, "{ctx:?}");
        let ids: Vec<&str> = ctx[1]
            .tool_calls
            .iter()
            .map(|call| call.id.as_str())
            .collect();
        assert_eq!(ids, ["call_bash", "call_agent", "call_read"]);
        assert_eq!(ctx[2], ContextMessage::tool_result("call_bash", "files"));
        assert_eq!(
            ctx[3],
            ContextMessage::tool_result("call_agent", "framed response")
        );
        assert_eq!(ctx[4], ContextMessage::tool_result("call_read", "source"));
    }

    #[test]
    fn a_skill_call_replays_with_the_skill_it_loaded() {
        // Caught live: the replay carried `skill({})`, so a later round saw
        // the model call the tool with no arguments — and a validating
        // provider rejects that outright, `skill` being required. The stored
        // summary IS the name (`summarize_call`), so it reconstructs exactly;
        // the optional `args` are lossy the same way `bash`'s `timeout`
        // is, and the result below carries the rendered body they produced.
        let history = vec![tool(
            "Skill",
            "haiku-writer",
            zeroth_tools_skill::skills::SKILL_LOADED_DISPLAY,
            ToolStatus::Ok,
            false,
        )];
        let ctx = context_messages(&history);
        assert_eq!(ctx[0].tool_calls.len(), 1, "{ctx:?}");
        assert_eq!(
            ctx[0].tool_calls[0].name,
            zeroth_tools_skill::skills::SKILL_TOOL_NAME
        );
        assert_eq!(
            ctx[0].tool_calls[0].arguments,
            r#"{"skill":"haiku-writer"}"#
        );
    }

    #[test]
    fn a_task_call_in_the_batch_rides_the_same_assistant_message() {
        let arguments = r#"{"taskId":"1","status":"completed"}"#;
        let history = vec![
            message(Role::User, "go"),
            batched("Bash", "cargo test", "ok", 1, "call_bash"),
            HistoryItem::TaskCall(zeroth_model::tasks::TaskCallRecord {
                name: "TaskUpdate".to_string(),
                args: "#1 → completed".to_string(),
                arguments: arguments.to_string(),
                output: "Updated task #1 status".to_string(),
                ok: true,
                timestamp: String::new(),
                tasks: zeroth_state::tasks::TaskStore::new(),
                call_id: Some("call_task".to_string()),
                position: None,
                batch: Some(1),
            }),
        ];
        let ctx = context_messages(&history);
        assert_eq!(ctx.len(), 4, "{ctx:?}");
        assert_eq!(
            ctx[1].tool_calls,
            vec![
                ContextToolCall::new("call_bash", "bash", r#"{"command":"cargo test"}"#),
                ContextToolCall::new("call_task", "taskupdate", arguments),
            ]
        );
        assert_eq!(ctx[2], ContextMessage::tool_result("call_bash", "ok"));
        assert_eq!(
            ctx[3],
            ContextMessage::tool_result("call_task", "Updated task #1 status")
        );
    }

    #[test]
    fn a_task_call_replays_as_the_native_pair_the_model_keeps() {
        // A task tool call is invisible inline (docs/tools/task-tools.md) but the
        // model made the call and read the result — the derived context
        // replays the same native pair every other tool gets, carrying the
        // **arguments it actually sent** so its own plan (subjects,
        // descriptions, the dependency it wired) stays in the conversation
        // rather than only in a result line. Interleaved with text, it folds
        // onto the open assistant segment like any tool call.
        let mut store = zeroth_state::tasks::TaskStore::new();
        let arguments = r#"{"subject":"Add tests","description":"d"}"#;
        let output = store.run_create(arguments).unwrap();
        let history = vec![
            message(Role::User, "plan it"),
            message(Role::Assistant, "On it."),
            HistoryItem::TaskCall(zeroth_model::tasks::TaskCallRecord {
                name: "TaskCreate".to_string(),
                args: "Add tests".to_string(),
                arguments: arguments.to_string(),
                output: output.clone(),
                ok: true,
                timestamp: String::new(),
                tasks: store,
                call_id: None,
                position: None,
                batch: None,
            }),
        ];
        let ctx = context_messages(&history);
        assert_eq!(ctx[1].role, ContextRole::Assistant);
        assert_eq!(
            ctx[1].tool_calls,
            vec![ContextToolCall::new("call_0", "taskcreate", arguments)],
            "the call replays with the arguments the model sent"
        );
        assert_eq!(
            ctx[2],
            ContextMessage::tool_result("call_0", "Task #1 created successfully: Add tests")
        );
    }

    #[test]
    fn a_text_read_replays_without_an_attachment() {
        let history = vec![tool(
            "Read",
            "src/main.rs",
            "1 fn main() {}",
            ToolStatus::Ok,
            false,
        )];
        let ctx = context_messages(&history);
        assert_eq!(ctx.len(), 2, "no injected note for a text read: {ctx:?}");
    }

    #[test]
    fn a_tool_folds_onto_the_preceding_assistant_text() {
        // The assistant text that streamed before the call and the call itself
        // become one assistant message (content + tool_calls) — the canonical
        // Chat Completions shape.
        let history = vec![
            message(Role::Assistant, "let me check"),
            tool("Read", "f", "L1", ToolStatus::Ok, false),
        ];
        let ctx = context_messages(&history);
        assert_eq!(
            ctx,
            vec![
                ContextMessage::assistant_tool_calls(
                    "let me check",
                    vec![ContextToolCall::new("call_0", "read", r#"{"path":"f"}"#)]
                ),
                ContextMessage::tool_result("call_0", "L1"),
            ]
        );
    }

    #[test]
    fn a_tool_with_no_output_still_pairs_an_empty_result() {
        let history = vec![tool("Read", "a.txt", "", ToolStatus::Ok, false)];
        let ctx = context_messages(&history);
        assert_eq!(ctx.len(), 2);
        assert_eq!(ctx[1], ContextMessage::tool_result("call_0", ""));
    }

    #[test]
    fn a_write_replays_with_the_content_it_actually_sent() {
        // The bug: the stored summary is only the *path*, so the replay was
        // `write({"path": …})` — the model watching itself write a file with
        // no content, while the whole content rode the result as a numbered
        // body. The verbatim arguments make the replay lossless, which is
        // what lets the result collapse to one line (`docs/tools/tools.md`).
        let arguments = r#"{"path":"/tmp/a.py","content":"print(1)\n"}"#;
        let history = vec![tool_with_arguments(
            "Write",
            "/tmp/a.py",
            arguments,
            "Wrote 1 line to a.py\n1 print(1)",
        )];
        let ctx = context_messages(&history);
        assert_eq!(ctx[0].tool_calls[0].name, "write");
        assert_eq!(ctx[0].tool_calls[0].arguments, arguments);
        assert_eq!(
            ctx[1].text, "Wrote 1 line to a.py\n1 print(1)",
            "the result is whatever was recorded — the executor decides its size"
        );
    }

    #[test]
    fn an_agent_group_in_the_batch_replays_its_verbatim_arguments_and_id() {
        // The launch's own arguments replay as the model sent them (a
        // rebuilt object never matches the wire byte for byte), under the
        // provider's id, inside the round's one assistant message.
        let arguments = r#"{"description":"Fetch","prompt":"p","subagent_type":"explore"}"#;
        let history = vec![
            message(Role::User, "go"),
            HistoryItem::AgentGroup(zeroth_model::types::AgentGroup {
                background: false,
                agents: vec![zeroth_model::types::AgentGroupEntry {
                    id: "a1".into(),
                    description: "Fetch".into(),
                    agent_type: "explore".into(),
                    prompt: "p".into(),
                    status: zeroth_model::types::AgentStatus::Done,
                    tool_uses: 0,
                    tokens: 0,
                    secs: 0,
                    result: String::new(),
                    tool_headers: Vec::new(),
                    output: "framed response".into(),
                    call_id: Some("call_agent".into()),
                    position: None,
                    arguments: Some(arguments.into()),
                }],
                timestamp: String::new(),
                batch: Some(1),
            }),
            batched("Bash", "ls", "files", 1, "call_bash"),
        ];
        let ctx = context_messages(&history);
        assert_eq!(ctx.len(), 4, "{ctx:?}");
        assert_eq!(
            ctx[1].tool_calls,
            vec![
                ContextToolCall::new("call_agent", "agent", arguments),
                ContextToolCall::new("call_bash", "bash", r#"{"command":"ls"}"#),
            ]
        );
        assert_eq!(
            ctx[2],
            ContextMessage::tool_result("call_agent", "framed response")
        );
        assert_eq!(ctx[3], ContextMessage::tool_result("call_bash", "files"));
    }

    #[test]
    fn an_agent_group_replays_native_agent_calls_and_results() {
        use zeroth_model::types::AgentStatus;
        let entry = |id: &str, desc: &str, output: &str| zeroth_model::types::AgentGroupEntry {
            id: id.to_string(),
            description: desc.to_string(),
            agent_type: "general-purpose".to_string(),
            prompt: format!("weather in {desc}?"),
            status: AgentStatus::Done,
            tool_uses: 1,
            tokens: 100,
            secs: 5,
            result: "later display update".to_string(),
            tool_headers: vec![],
            output: output.to_string(),
            call_id: None,
            position: None,
            arguments: None,
        };
        let history = vec![
            HistoryItem::Message(Message {
                role: Role::User,
                text: "check both".into(),
                timestamp: String::new(),
                images: vec![],
            }),
            HistoryItem::AgentGroup(zeroth_model::types::AgentGroup {
                background: false,
                agents: vec![entry("a1", "Warsaw", "19°C"), entry("a2", "Manila", "28°C")],
                timestamp: String::new(),
                batch: None,
            }),
        ];
        let messages = context_messages(&history);
        assert_eq!(messages.len(), 4, "user, assistant calls, two results");
        assert_eq!(messages[1].role, ContextRole::Assistant);
        assert_eq!(messages[1].tool_calls.len(), 2);
        assert_eq!(messages[1].tool_calls[0].name, "agent");
        let args: serde_json::Value =
            serde_json::from_str(&messages[1].tool_calls[0].arguments).unwrap();
        assert_eq!(args["description"], "Warsaw");
        assert_eq!(args["prompt"], "weather in Warsaw?");
        assert_eq!(args["run_in_background"], false);
        // Each result answers its call — carrying the immutable wire output,
        // never the display fields a later completion updates.
        assert_eq!(messages[2].role, ContextRole::Tool);
        assert_eq!(
            messages[2].tool_call_id,
            messages[1].tool_calls[0].id.clone().into()
        );
        assert_eq!(messages[2].text, "19°C");
        assert_eq!(messages[3].text, "28°C");
    }

    #[test]
    fn an_agent_notice_replays_as_a_bracketed_user_note() {
        use zeroth_model::types::AgentStatus;
        let history = vec![HistoryItem::AgentNotice(zeroth_model::types::AgentNotice {
            id: "a1".into(),
            description: "Fetch Warsaw".into(),
            status: AgentStatus::Done,
            secs: 35,
            result: "19°C and sunny".into(),
            timestamp: String::new(),
            user_messages: Vec::new(),
            resumed: false,
        })];
        let messages = context_messages(&history);
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].role, ContextRole::User);
        assert!(
            messages[0]
                .text
                .starts_with("[background agent] Agent \"Fetch Warsaw\"")
        );
        assert!(messages[0].text.contains("19°C and sunny"));
    }

    #[test]
    fn an_edit_replays_with_both_strings_and_the_replace_all_flag() {
        let arguments = r#"{"path":"/tmp/n.txt","old_string":"Rivero","new_string":"Rivera","replace_all":true}"#;
        let history = vec![tool_with_arguments("Edit", "/tmp/n.txt", arguments, "ok")];
        let ctx = context_messages(&history);
        assert_eq!(ctx[0].tool_calls[0].arguments, arguments);
    }

    #[test]
    fn an_image_read_replays_its_attachment_as_a_user_note() {
        // The live turn attached the pixels as a follow-up user message
        // (llm::agent); the replay must reconstruct the same wire shape from
        // the stored record — the note text via the shared
        // `llm::zeroth_tools::image_attachment_note`, the path as an `images`
        // attachment the backend re-encodes each turn (a gone file becomes an
        // `[image unavailable]` note there). See docs/tools/tools.md.
        let history = vec![tool(
            "Read",
            "assets/shot.png",
            "Read image assets/shot.png (PNG, 3x2, 90 B)\n\
             The image is attached as the next user message.",
            ToolStatus::Ok,
            false,
        )];
        let ctx = context_messages(&history);
        assert_eq!(ctx.len(), 3, "call + result + attachment note: {ctx:?}");
        assert_eq!(ctx[1].role, ContextRole::Tool);
        let note = &ctx[2];
        assert_eq!(note.role, ContextRole::User);
        assert_eq!(
            note.text,
            zeroth_tools::image_attachment_note("assets/shot.png"),
            "the note text matches the live turn's exactly"
        );
        assert_eq!(note.images, vec![PathBuf::from("assets/shot.png")]);
        assert!(note.tool_calls.is_empty() && note.tool_call_id.is_none());
    }

    #[test]
    fn an_ordinary_tool_replays_its_own_output() {
        // The split only exists for a rejection: every other call's display
        // text *is* what the model read, so `context_output` stays None.
        let history = vec![tool("Read", "a.txt", "L1", ToolStatus::Ok, false)];
        let ctx = context_messages(&history);
        assert_eq!(ctx[1], ContextMessage::tool_result("call_0", "L1"));
    }

    #[test]
    fn consecutive_tools_each_get_their_own_call_and_result_with_distinct_ids() {
        // The dummy's Read-then-Bash shape: each tool gets its own assistant
        // message + result, ids synthesized in order.
        let history = vec![
            message(Role::Assistant, "first"),
            tool("Read", "src/main.rs", "L1", ToolStatus::Ok, false),
            tool(
                "Bash",
                "grep -n TODO",
                "no matches",
                ToolStatus::Failed,
                false,
            ),
            message(Role::Assistant, "second"),
        ];
        let ctx = context_messages(&history);
        assert_eq!(
            ctx,
            vec![
                ContextMessage::assistant_tool_calls(
                    "first",
                    vec![ContextToolCall::new(
                        "call_0",
                        "read",
                        r#"{"path":"src/main.rs"}"#
                    )]
                ),
                ContextMessage::tool_result("call_0", "L1"),
                ContextMessage::assistant_tool_calls(
                    "",
                    vec![ContextToolCall::new(
                        "call_1",
                        "bash",
                        r#"{"command":"grep -n TODO"}"#
                    )]
                ),
                ContextMessage::tool_result("call_1", "no matches"),
                ContextMessage::new(ContextRole::Assistant, "second"),
            ]
        );
    }

    #[test]
    fn records_from_different_batches_stay_separate_rounds() {
        let history = vec![
            message(Role::User, "go"),
            batched("Bash", "ls", "a", 1, "call_first"),
            batched("Bash", "pwd", "/x", 2, "call_second"),
        ];
        let ctx = context_messages(&history);
        assert_eq!(ctx.len(), 5, "{ctx:?}");
        assert_eq!(ctx[1].tool_calls.len(), 1);
        assert_eq!(ctx[1].tool_calls[0].id, "call_first");
        assert_eq!(ctx[2], ContextMessage::tool_result("call_first", "a"));
        assert_eq!(ctx[3].tool_calls.len(), 1);
        assert_eq!(ctx[3].tool_calls[0].id, "call_second");
        assert_eq!(ctx[4], ContextMessage::tool_result("call_second", "/x"));
    }

    #[test]
    fn records_without_a_position_keep_their_recorded_order() {
        // A batch no round announced (the offline dummy) and every rollout
        // written before the field: the records say nothing about the
        // wire's order, so the replay keeps theirs — exactly as before.
        let history = vec![
            message(Role::User, "go"),
            batched("Bash", "ls", "a", 1, "call_first"),
            batched("Bash", "pwd", "/x", 1, "call_second"),
        ];
        let ctx = context_messages(&history);
        let ids: Vec<&str> = ctx[1]
            .tool_calls
            .iter()
            .map(|call| call.id.as_str())
            .collect();
        assert_eq!(ids, ["call_first", "call_second"]);
    }

    #[test]
    fn the_users_next_message_merges_into_the_attachment_note() {
        // Alternation safety: the injected note and the user's next typed
        // message collapse into one user entry (like every other adjacent
        // same-role pair), the attachment riding along.
        let history = vec![
            tool(
                "Read",
                "shot.png",
                "Read image shot.png (PNG, 1x1, 68 B)",
                ToolStatus::Ok,
                false,
            ),
            message(Role::User, "what color is it?"),
        ];
        let ctx = context_messages(&history);
        assert_eq!(ctx.len(), 3, "call + result + merged user entry: {ctx:?}");
        let merged = &ctx[2];
        assert_eq!(merged.role, ContextRole::User);
        assert!(merged.text.ends_with("what color is it?"), "{merged:?}");
        assert_eq!(merged.images, vec![PathBuf::from("shot.png")]);
    }

    #[test]
    fn unparseable_recorded_arguments_fall_back_rather_than_break_the_request() {
        // A validating provider rejects a tool call whose arguments are not a
        // JSON object, so a damaged record degrades to the reconstruction.
        let history = vec![tool_with_arguments("Bash", "ls", "not json", "ok")];
        let ctx = context_messages(&history);
        assert_eq!(ctx[0].tool_calls[0].arguments, r#"{"command":"ls"}"#);
    }
}
