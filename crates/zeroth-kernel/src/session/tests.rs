use super::*;

use zeroth_providers::settings::ModelSelection;
use zeroth_providers::settings::ThinkingSettings;

fn meta() -> SessionMeta {
    SessionMeta {
        id: "abc123".into(),
        timestamp: "2026-07-06T10:00:00.000Z".into(),
        cwd: "/home/user/repo".into(),
        model: "dummy_model_name".into(),
        originator: "zeroth".into(),
        version: "0.1.0".into(),
        project_id: None,
        project_name: None,
    }
}

fn message(role: Role, text: &str) -> HistoryItem {
    HistoryItem::Message(Message {
        role,
        text: text.into(),
        timestamp: "03:20 PM".into(),
        images: Vec::new(),
    })
}

// ===== 行格式（docs/state/resume.md） =====

#[test]
fn meta_line_is_a_tagged_session_meta_json_line() {
    let line = meta_line(&meta(), "2026-07-06T10:00:00.000Z");
    let value: serde_json::Value = serde_json::from_str(&line).expect("valid JSON");
    assert_eq!(value["type"], "session_meta");
    assert_eq!(value["timestamp"], "2026-07-06T10:00:00.000Z");
    assert_eq!(value["payload"]["id"], "abc123");
    assert_eq!(value["payload"]["cwd"], "/home/user/repo");
    assert_eq!(value["payload"]["model"], "dummy_model_name");
    // 单行 JSONL：不内嵌换行符。
    assert!(!line.contains('\n'));
}

#[test]
fn message_line_records_role_text_and_stamp() {
    let line = item_line(&message(Role::User, "hello there"), "t1");
    let value: serde_json::Value = serde_json::from_str(&line).expect("valid JSON");
    assert_eq!(value["type"], "message");
    assert_eq!(value["timestamp"], "t1");
    assert_eq!(value["payload"]["role"], "user");
    assert_eq!(value["payload"]["text"], "hello there");
    assert_eq!(value["payload"]["timestamp"], "03:20 PM");
}

#[test]
fn user_message_images_round_trip() {
    // Ctrl+V 附件的路径随消息记录一同持久化，这样 /resume
    // 就能为对话上下文恢复它们（docs/architecture/context.md）。
    let item = HistoryItem::Message(Message {
        role: Role::User,
        text: "[Image #1] what is this?".into(),
        timestamp: "03:20 PM".into(),
        images: vec![PathBuf::from("/tmp/zeroth-clipboard-a.png")],
    });
    let (_, parsed) = parse_session(&file_of(std::slice::from_ref(&item))).expect("parses");
    assert_eq!(parsed, vec![item]);
}

#[test]
fn a_hook_note_round_trips() {
    // Hook 注入的对话文本会被持久化，这样 /resume 派生出的
    // 上下文仍然带着模型在该轮中途读到的内容（docs/tools/hooks.md）。
    let item = HistoryItem::HookNote(zeroth_model::types::HookNote {
        label: "Stop hook".into(),
        text: "Stop hook feedback:\ntests are red".into(),
        report: None,
        timestamp: "03:20 PM".into(),
    });
    let line = item_line(&item, "t");
    let value: serde_json::Value = serde_json::from_str(&line).expect("valid JSON");
    assert_eq!(value["type"], "hook_note");
    assert_eq!(value["payload"]["label"], "Stop hook");
    assert!(
        value["payload"].get("report").is_none(),
        "no report, no key: {line}"
    );
    let (_, parsed) = parse_session(&file_of(std::slice::from_ref(&item))).expect("parses");
    assert_eq!(parsed, vec![item]);
}

/// 一个 Stop hook 的单元格：一个 hook 完成了拦截，另一个则在旁边出错。
fn stop_report() -> zeroth_model::hooks::HookReport {
    use zeroth_model::hooks::{HookReport, HookSaid, RanHook};
    HookReport {
        event: "Stop".into(),
        hooks: vec![
            RanHook {
                command: "./check-git.sh".into(),
                config: Some("~/.zeroth/hooks.json".into()),
                millis: 412,
                said: vec![HookSaid::Feedback(
                    "Stop hook feedback: commit first".into(),
                )],
            },
            RanHook {
                command: "./notify.sh".into(),
                config: None,
                millis: 0,
                said: vec![
                    HookSaid::Context {
                        row: "Context added by Stop hook".into(),
                        text: "a context".into(),
                    },
                    HookSaid::Stopped("Stopped by Stop hook: done".into()),
                    HookSaid::Message("Formatted 3 files".into()),
                    HookSaid::Error("Stop hook error: did not run: failed to spawn".into()),
                ],
            },
        ],
        warnings: vec!["hooks.json: a warning".into()],
    }
}

#[test]
fn a_hook_notes_cell_rides_beside_the_text_an_older_build_replays() {
    // docs/tools/hooks.md 的 *The hook-run cell* 一节：report 会被持久化，好让
    // `/resume` 绘制出同一个单元格——每一行的文字都原样呈现——而一个携带
    // 文本的 note 会保留它的 `hook_note` 记录，其中文本在早于该单元格的
    // build 中仍能被重放（它会忽略 report）。
    let item = HistoryItem::HookNote(zeroth_model::types::HookNote {
        label: "Stop hook".into(),
        text: "Stop hook feedback: commit first".into(),
        report: Some(stop_report()),
        timestamp: "03:20 PM".into(),
    });
    let line = item_line(&item, "t");
    let value: serde_json::Value = serde_json::from_str(&line).expect("valid JSON");
    assert_eq!(value["type"], "hook_note");
    assert_eq!(value["payload"]["text"], "Stop hook feedback: commit first");
    assert_eq!(
        value["payload"]["report"]["hooks"][0]["said"][0],
        serde_json::json!({"kind": "feedback", "row": "Stop hook feedback: commit first"})
    );
    let (_, parsed) = parse_session(&file_of(std::slice::from_ref(&item))).expect("parses");
    assert_eq!(parsed, vec![item]);

    // 旧版 build 写下的记录——没有 report 键——仍然能被读取。
    let old = r#"{"timestamp":"t","type":"hook_note","payload":{"label":"Stop hook","text":"keep going","timestamp":"03:20 PM"}}"#;
    let (_, parsed) =
        parse_session(&format!("{}\n{old}\n", meta_line(&meta(), "t0"))).expect("parses");
    assert_eq!(
        parsed,
        vec![HistoryItem::HookNote(zeroth_model::types::HookNote {
            label: "Stop hook".into(),
            text: "keep going".into(),
            report: None,
            timestamp: "03:20 PM".into(),
        })]
    );
}

#[test]
fn a_cell_that_gave_the_model_nothing_is_a_record_an_older_build_skips() {
    // 旧版 build 会把 `hook_note` 文本当作一条用户消息来读；一个不含文本的单元格
    // 会重放出一条空消息，因此它自成一类。
    let item = HistoryItem::HookNote(zeroth_model::types::HookNote {
        label: "Stop hook".into(),
        text: String::new(),
        report: Some(stop_report()),
        timestamp: "03:20 PM".into(),
    });
    let line = item_line(&item, "t");
    let value: serde_json::Value = serde_json::from_str(&line).expect("valid JSON");
    assert_eq!(value["type"], "hook_report");
    let (_, parsed) = parse_session(&file_of(std::slice::from_ref(&item))).expect("parses");
    assert_eq!(parsed, vec![item]);
}

#[test]
fn a_compaction_marker_round_trips() {
    // /compact 标记会被持久化，好让 /resume 保持压缩状态
    // （docs/architecture/compact.md）；summary——以及仪表盘的压缩前后 token
    // 计数 + auto 标签 + 该轮耗时——就是 payload。
    let item = HistoryItem::Compaction(zeroth_model::types::Compaction {
        summary: "we did the thing".into(),
        timestamp: "03:20 PM".into(),
        before: 88_000,
        after: 2_100,
        auto: true,
        secs: 36,
    });
    let line = item_line(&item, "t");
    let value: serde_json::Value = serde_json::from_str(&line).expect("valid JSON");
    assert_eq!(value["type"], "compaction");
    assert_eq!(value["payload"]["summary"], "we did the thing");
    assert_eq!(value["payload"]["secs"], 36);
    let (_, parsed) = parse_session(&file_of(std::slice::from_ref(&item))).expect("parses");
    assert_eq!(parsed, vec![item]);
}

#[test]
fn a_thinking_phase_round_trips() {
    // 一个定稿的思考会被持久化，这样 /resume 既能带回
    // `Thought for …` 单元格，也能带回其 Ctrl+O 展开所显示的
    // 思维链（docs/ui/thinking-stream.md）。
    let item = HistoryItem::Reasoning(zeroth_model::types::Reasoning {
        text: "I should read the file first.".into(),
        secs: 65,
        tokens: 1_500,
        timestamp: "03:20 PM".into(),
    });
    let line = item_line(&item, "t");
    let value: serde_json::Value = serde_json::from_str(&line).expect("valid JSON");
    assert_eq!(value["type"], "reasoning");
    assert_eq!(value["payload"]["text"], "I should read the file first.");
    assert_eq!(value["payload"]["secs"], 65);
    assert_eq!(value["payload"]["tokens"], 1_500);
    let (_, parsed) = parse_session(&file_of(std::slice::from_ref(&item))).expect("parses");
    assert_eq!(parsed, vec![item]);
}

#[test]
fn a_task_call_line_round_trips_the_call_and_its_snapshot() {
    // 该记录携带调用后的快照——任务以及 id
    // 高水位标记——因此 `/resume` 能精确恢复清单
    // （docs/tools/task-tools.md）。
    let mut store = zeroth_state::tasks::TaskStore::new();
    store
            .run_create(
                r#"{"subject":"Write tests","description":"cover the store","activeForm":"Writing tests"}"#,
            )
            .unwrap();
    store
        .run_create(r#"{"subject":"Ship it","description":"d"}"#)
        .unwrap();
    store
        .run_update(r#"{"taskId":"2","addBlockedBy":["1"],"status":"in_progress"}"#)
        .unwrap();
    let item = HistoryItem::TaskCall(zeroth_model::tasks::TaskCallRecord {
        arguments: r#"{"taskId":"1","status":"completed"}"#.to_string(),
        name: "TaskUpdate".into(),
        args: "#2 → in_progress".into(),
        output: "Updated task #2 status, blockedBy".into(),
        ok: true,
        timestamp: "03:20 PM".into(),
        tasks: store,
        call_id: None,
        position: None,
        batch: None,
    });
    let line = item_line(&item, "t");
    let value: serde_json::Value = serde_json::from_str(&line).expect("valid JSON");
    assert_eq!(value["type"], "task_call");
    assert_eq!(value["payload"]["name"], "TaskUpdate");
    assert_eq!(value["payload"]["next_id"], 2);
    assert_eq!(value["payload"]["tasks"][0]["subject"], "Write tests");
    assert_eq!(value["payload"]["tasks"][0]["active_form"], "Writing tests");
    assert_eq!(value["payload"]["tasks"][1]["status"], "in_progress");
    assert_eq!(value["payload"]["tasks"][1]["blocked_by"][0], 1);
    // 原始 arguments 也随记录一同保存，这样恢复后的会话
    // 派生上下文会按模型当初的调用方式重放该调用
    // （docs/tools/task-tools.md）。
    assert_eq!(
        value["payload"]["arguments"],
        r#"{"taskId":"1","status":"completed"}"#
    );
    let (_, parsed) = parse_session(&file_of(std::slice::from_ref(&item))).expect("parses");
    assert_eq!(parsed, vec![item]);
}

#[test]
fn wire_identity_round_trips_on_every_call_record() {
    // provider 的 call id、该轮的 batch 以及 agent 调用的
    // 逐字 arguments，正是恢复后的会话派生上下文能够
    // 匹配 provider 缓存前缀的关键
    // （docs/providers/prompt-caching.md）：这些全都经受住了 rollout。
    let tool = HistoryItem::Tool(ToolCall {
        name: "Bash".into(),
        args: "ls".into(),
        status: ToolStatus::Ok,
        output: "a".into(),
        timestamp: "t".into(),
        shell: false,
        truncated: false,
        context_output: None,
        arguments: Some(r#"{"command":"ls"}"#.into()),
        approval_note: None,
        batch: Some(4),
        call_id: Some("call_provider_1".into()),
        position: Some(2),
        run: crate::stream::ToolRun::default(),
    });
    let task = HistoryItem::TaskCall(zeroth_model::tasks::TaskCallRecord {
        name: "TaskUpdate".into(),
        args: "#1 → completed".into(),
        arguments: r#"{"taskId":"1","status":"completed"}"#.into(),
        output: "Updated task #1 status".into(),
        ok: true,
        timestamp: "t".into(),
        tasks: zeroth_state::tasks::TaskStore::new(),
        call_id: Some("call_provider_2".into()),
        batch: Some(4),
        position: Some(0),
    });
    let group = HistoryItem::AgentGroup(AgentGroup {
        background: false,
        agents: vec![AgentGroupEntry {
            id: "a1".into(),
            description: "Fetch".into(),
            agent_type: "explore".into(),
            prompt: "p".into(),
            status: AgentStatus::Done,
            tool_uses: 1,
            tokens: 2,
            secs: 3,
            result: "r".into(),
            tool_headers: Vec::new(),
            output: "framed".into(),
            call_id: Some("call_provider_3".into()),
            arguments: Some(
                r#"{"description":"Fetch","prompt":"p","subagent_type":"explore"}"#.into(),
            ),
            position: Some(1),
        }],
        timestamp: "t".into(),
        batch: Some(4),
    });
    for item in [tool, task, group] {
        let (_, parsed) = parse_session(&file_of(std::slice::from_ref(&item))).expect("parses");
        assert_eq!(parsed, vec![item]);
    }
}

#[test]
fn a_task_call_written_before_the_arguments_field_still_parses() {
    // 旧的 rollout 没有 `arguments`——它们必须能加载（重放为
    // `{}`，和当时一模一样），而不是让整个文件失败。
    let line = serde_json::json!({
        "type": "task_call",
        "timestamp": "t",
        "payload": {
            "name": "TaskCreate",
            "args": "Write tests",
            "ok": true,
            "output": "Task #1 created successfully: Write tests",
            "timestamp": "03:20 PM",
            "tasks": [{
                "id": 1,
                "subject": "Write tests",
                "description": "d",
                "status": "pending",
                "blocked_by": [],
            }],
            "next_id": 1,
        }
    })
    .to_string();
    let text = format!("{}\n{line}\n", meta_line(&meta(), "t0"));
    let (_, parsed) = parse_session(&text).expect("an old rollout still parses");
    let [HistoryItem::TaskCall(record)] = parsed.as_slice() else {
        panic!("one task call, got {parsed:?}");
    };
    assert!(record.arguments.is_empty(), "absent, not invented");
    assert_eq!(record.tasks.tasks().len(), 1, "the snapshot still loads");
}

#[test]
fn a_task_call_snapshot_keeps_its_high_water_mark_past_deletions() {
    // 一个存活 id 都低于标记的 store（最后的任务已被删除）
    // 必须能在不重用 id 的情况下恢复。
    let mut store = zeroth_state::tasks::TaskStore::new();
    store
        .run_create(r#"{"subject":"a","description":"d"}"#)
        .unwrap();
    store
        .run_create(r#"{"subject":"b","description":"d"}"#)
        .unwrap();
    store
        .run_update(r#"{"taskId":"2","status":"deleted"}"#)
        .unwrap();
    let item = HistoryItem::TaskCall(zeroth_model::tasks::TaskCallRecord {
        arguments: r#"{"taskId":"1","status":"completed"}"#.to_string(),
        name: "TaskUpdate".into(),
        args: "#2 → deleted".into(),
        output: "Updated task #2 deleted".into(),
        ok: true,
        timestamp: String::new(),
        tasks: store,
        call_id: None,
        position: None,
        batch: None,
    });
    let (_, parsed) = parse_session(&file_of(std::slice::from_ref(&item))).expect("parses");
    let [HistoryItem::TaskCall(record)] = parsed.as_slice() else {
        panic!("one task call parses, got {parsed:?}");
    };
    assert_eq!(record.tasks.high_water(), 2, "the mark survives the trip");
}

#[test]
fn a_reasoning_line_without_counts_parses_with_defaults() {
    // 前向兼容约定：缺少可选计数的记录
    // 会以 0 加载，这只会隐藏单元格中的相应子句。
    let old = r#"{"timestamp":"t","type":"reasoning","payload":{"text":"hm","timestamp":""}}"#;
    let text = format!("{}\n{old}\n", meta_line(&meta(), "t0"));
    let (_, parsed) = parse_session(&text).expect("parses");
    let [HistoryItem::Reasoning(reasoning)] = parsed.as_slice() else {
        panic!("expected one reasoning item, got {parsed:?}");
    };
    assert_eq!(reasoning.text, "hm");
    assert_eq!(reasoning.secs, 0);
    assert_eq!(reasoning.tokens, 0);
}

#[test]
fn a_compaction_line_without_token_info_parses_with_defaults() {
    // 在仪表盘字段之前写下的 rollout 仍能加载（前向兼容
    // 约定）——计数默认为 0，auto 为 false，
    // 该轮耗时为 0（隐藏其子句）。
    let old = r#"{"timestamp":"t","type":"compaction","payload":{"summary":"s","timestamp":""}}"#;
    let text = format!("{}\n{old}\n", meta_line(&meta(), "t0"));
    let (_, parsed) = parse_session(&text).expect("parses");
    let [HistoryItem::Compaction(compaction)] = parsed.as_slice() else {
        panic!("one compaction parses, got {parsed:?}");
    };
    assert_eq!(compaction.summary, "s");
    assert_eq!((compaction.before, compaction.after), (0, 0));
    assert!(!compaction.auto);
    assert_eq!(compaction.secs, 0);
}

#[test]
fn a_message_line_without_images_still_parses() {
    // 在 images 字段之前写下的 rollout 文件会完全省略它——
    // 它们必须仍能加载（前向兼容约定）。
    let old = r#"{"timestamp":"t","type":"message","payload":{"role":"user","text":"hi","timestamp":""}}"#;
    let text = format!("{}\n{old}\n", meta_line(&meta(), "t0"));
    let (_, parsed) = parse_session(&text).expect("parses");
    let [HistoryItem::Message(message)] = parsed.as_slice() else {
        panic!("one message parses, got {parsed:?}");
    };
    assert_eq!(message.text, "hi");
    assert!(message.images.is_empty());
}

#[test]
fn a_non_utf8_image_path_records_lossily_instead_of_panicking() {
    // 序列化非 UTF8 的 PathBuf 会触发 serde_json 错误——它绝不能
    // 破坏 `line` 的不可失败性，也不能让记录器在会话中途 panic。
    // 有损路径只会在之后打开失败（[image unavailable]）。
    use std::os::unix::ffi::OsStrExt;
    let bad = PathBuf::from(std::ffi::OsStr::from_bytes(b"/tmp/bad-\xff.png"));
    let item = HistoryItem::Message(Message {
        role: Role::User,
        text: "[Image #1]".into(),
        timestamp: String::new(),
        images: vec![bad],
    });
    let line = item_line(&item, "t"); // 绝不能 panic
    let value: serde_json::Value = serde_json::from_str(&line).expect("valid JSON");
    let recorded = value["payload"]["images"][0].as_str().expect("a string");
    assert!(recorded.starts_with("/tmp/bad-"), "{recorded:?}");
}

#[test]
fn an_imageless_message_line_keeps_the_old_shape() {
    // 没有图片时线上格式不含 `images` 键，因此在常见情况下
    // 文件仍与 pre-images 格式逐字节一致。
    let line = item_line(&message(Role::User, "hi"), "t");
    assert!(!line.contains("images"), "no empty images key: {line}");
}

#[test]
fn multiline_and_quoted_text_stays_one_jsonl_line() {
    // 这正是引入 serde_json 的全部理由：任意用户文本——引号、
    // 换行、unicode——都必须无需手写转义即可保留。
    let tricky = "line one\nline \"two\" — emoji 🎉, CJK 汉字";
    let line = item_line(&message(Role::Assistant, tricky), "t");
    assert!(!line.contains('\n'), "JSONL lines never embed newlines");
    let value: serde_json::Value = serde_json::from_str(&line).expect("valid JSON");
    assert_eq!(value["payload"]["text"], tricky);
}

// ===== 经 parse_session 的往返 =====

/// 按记录器写文件的方式，从 `items` 构建出的会话文件。
fn file_of(items: &[HistoryItem]) -> String {
    let mut text = meta_line(&meta(), "t0");
    text.push('\n');
    for item in items {
        text.push_str(&item_line(item, "t"));
        text.push('\n');
    }
    text
}

// ===== 每个模型请求一行（docs/state/rollout-records.md） =====

fn request(after: usize, input: u64, output: u64) -> RequestUsage {
    RequestUsage {
        after,
        usage: crate::stream::TokenUsage {
            input,
            output,
            cached: input / 2,
            cache_write: 7,
            reasoning: output / 4,
        },
        agent: None,
        compact: false,
    }
}

/// 历史记录中的一次工具轮次：提示词、请求调用的回复、
/// 该调用、回答，以及该轮的 summary。
fn tool_round() -> Vec<HistoryItem> {
    vec![
        message(Role::User, "run the tests"),
        message(Role::Assistant, "Running them."),
        HistoryItem::Tool(ToolCall {
            name: "Bash".into(),
            args: "cargo test".into(),
            status: ToolStatus::Ok,
            output: "Exit code: 0".into(),
            timestamp: String::new(),
            shell: false,
            truncated: false,
            context_output: None,
            arguments: None,
            approval_note: None,
            batch: None,
            call_id: None,
            position: None,
            run: crate::stream::ToolRun::default(),
        }),
        message(Role::Assistant, "All green."),
        HistoryItem::Summary(TurnSummary {
            verb: "Worked",
            secs: 4,
            timestamp: String::new(),
            shells: 0,
            tokens: 0,
            estimated: 0,
            cached: 0,
            cache_write: 0,
        }),
    ]
}

/// `text` 中每一行的 `type`，按顺序。
fn kinds(text: &str) -> Vec<String> {
    text.lines()
        .map(|line| {
            let value: serde_json::Value = serde_json::from_str(line).expect("valid JSON");
            value["type"].as_str().unwrap_or_default().to_string()
        })
        .collect()
}

#[test]
fn a_usage_line_records_one_requests_counts() {
    let line = usage_line(&request(1, 18_240, 312), "t");
    let value: serde_json::Value = serde_json::from_str(&line).expect("valid JSON");
    assert_eq!(value["type"], "usage");
    assert_eq!(value["timestamp"], "t");
    let payload = &value["payload"];
    assert_eq!(payload["input"], 18_240);
    assert_eq!(payload["output"], 312);
    assert_eq!(payload["cached"], 9_120);
    assert_eq!(payload["cache_write"], 7);
    assert_eq!(payload["reasoning"], 78);
    // 对话自身的请求不指名任何 agent，而位置
    // 就是文件自身的顺序，绝不是某个字段。
    assert!(payload.get("agent").is_none(), "{line}");
    assert!(payload.get("after").is_none(), "{line}");
    assert!(!line.contains('\n'));
}

#[test]
fn every_count_is_written_even_a_zero() {
    // 读取方不需要任何默认值。
    let line = usage_line(&request(0, 0, 0), "t");
    let value: serde_json::Value = serde_json::from_str(&line).expect("valid JSON");
    for count in ["input", "output", "cached", "cache_write", "reasoning"] {
        assert!(value["payload"][count].is_u64(), "{count}: {line}");
    }
}

#[test]
fn a_subagents_request_names_the_agent() {
    let mut record = request(2, 900, 40);
    record.agent = Some("agent_7".into());
    let value: serde_json::Value =
        serde_json::from_str(&usage_line(&record, "t")).expect("valid JSON");
    assert_eq!(value["payload"]["agent"], "agent_7");
}

#[test]
fn a_compactions_request_says_so() {
    // 一次 `/compact` 摘要请求的花费和任何请求一样，但
    // 不属于任何一轮的 `summary`：这个标签让脚本能把它区分出来，
    // 而不必从它之后的 `compaction` 行去推断。
    let mut record = request(4, 80_000, 2_000);
    record.compact = true;
    let line = usage_line(&record, "t");
    let value: serde_json::Value = serde_json::from_str(&line).expect("valid JSON");
    assert_eq!(value["payload"]["compact"], true);
    let plain: serde_json::Value =
        serde_json::from_str(&usage_line(&request(4, 10, 1), "t")).expect("valid JSON");
    assert!(
        plain["payload"].get("compact").is_none(),
        "an ordinary request carries no tag: {plain}"
    );
    // ……而且它还能被读回——这里它被放在其前面的零个条目之后。
    let text = format!("{}\n{line}\n", meta_line(&meta(), "t0"));
    assert_eq!(
        parse_usage(&text),
        vec![RequestUsage { after: 0, ..record }]
    );
}

// ===== 一次重写及其保留的 usage（docs/state/rollout-records.md） =====

fn agent_request(after: usize) -> RequestUsage {
    RequestUsage {
        agent: Some("agent_7".into()),
        ..request(after, 900, 40)
    }
}

#[test]
fn a_rewrite_keeps_every_request_whose_place_survives() {
    let mut usage = vec![request(1, 10, 1), agent_request(2), request(3, 20, 2)];
    let kept = usage.clone();
    retain_usage(&mut usage, 3);
    assert_eq!(usage, kept);
}

#[test]
fn the_conversations_own_requests_go_with_the_turns_a_rewrite_cuts() {
    // 回溯会收回这些轮次，连同产生它们的请求
    // 一起收回，就像那些轮次自身的行也消失一样。
    let mut usage = vec![request(1, 10, 1), request(5, 20, 2), request(8, 30, 3)];
    retain_usage(&mut usage, 4);
    assert_eq!(usage, vec![request(1, 10, 1)]);
}

#[test]
fn a_subagents_request_outlives_a_rewrite_that_cuts_its_place() {
    // 一次重试的撤回、一次未完成的提交或一次回溯，都可能截掉
    // 某个后台 agent 请求完成时所处的位置；但该请求
    // 照样被计费了，所以它的行会保留下来，放在末尾。
    let mut usage = vec![request(1, 10, 1), agent_request(6), agent_request(9)];
    retain_usage(&mut usage, 4);
    assert_eq!(
        usage,
        vec![request(1, 10, 1), agent_request(4), agent_request(4)]
    );
}

#[test]
fn usage_lines_sit_where_their_requests_finished() {
    // 请求调用的那个请求排在它前面；读取其结果的请求
    // 排在它后面——因此一步的开销可直接按文件顺序读出。
    let text = history_lines(
        &tool_round(),
        0,
        &[request(1, 1_000, 30), request(3, 1_400, 20)],
        "t",
    );
    assert_eq!(
        kinds(&text),
        [
            "message", "usage", "message", "tool", "usage", "message", "summary",
        ]
    );
}

#[test]
fn an_append_places_usage_among_the_new_items_only() {
    // 记录器只追加自上次写入以来新增的内容：从 `first` 起的条目，
    // 以及此后记录的 usage——一个在最后一个条目之后完成的
    // 请求会落在末尾。
    let history = tool_round();
    let text = history_lines(
        &history[3..],
        3,
        &[request(3, 1_400, 20), request(5, 1_500, 10)],
        "t",
    );
    assert_eq!(kinds(&text), ["usage", "message", "summary", "usage"]);
    // ……而没有 usage 时就只有条目本身，和以前一样。
    assert_eq!(
        history_lines(&history, 0, &[], "t"),
        history
            .iter()
            .map(|item| format!("{}\n", item_line(item, "t")))
            .collect::<String>()
    );
}

#[test]
fn usage_reads_back_where_it_sits_and_history_ignores_it() {
    // 恢复会采用文件中的 usage，这样以后的重写能让每一行
    // 保持原位；对话本身不会因它们而改变。
    let records = vec![request(1, 1_000, 30), request(3, 1_400, 20)];
    let mut text = meta_line(&meta(), "t0");
    text.push('\n');
    text.push_str(&history_lines(&tool_round(), 0, &records, "t"));
    assert_eq!(parse_usage(&text), records);
    let (_, items) = parse_session(&text).expect("parses");
    assert_eq!(items, tool_round(), "an older reader's view: no usage");
    // 根据读回的内容重写，文件保持不变。
    let mut rewritten = meta_line(&meta(), "t0");
    rewritten.push('\n');
    rewritten.push_str(&history_lines(&items, 0, &parse_usage(&text), "t"));
    assert_eq!(rewritten, text);
}

#[test]
fn a_usage_position_counts_only_the_items_history_keeps() {
    // 格式错误的行、未知类型的记录、本 build 不认识的角色的
    // 消息，以及一个 sidecar，都不是历史条目，因此它们
    // 不会移动任何 usage 行的位置。
    let text = [
            meta_line(&meta(), "t0"),
            item_line(&message(Role::User, "go"), "t"),
            "not json".to_string(),
            r#"{"timestamp":"t","type":"from_the_future","payload":{}}"#.to_string(),
            r#"{"timestamp":"t","type":"message","payload":{"role":"robot","text":"x","timestamp":""}}"#
                .to_string(),
            checkpoint_line(
                &Checkpoint {
                    after: 1,
                    commit: "abc".into(),
                },
                "t",
            ),
            usage_line(&request(0, 10, 1), "t"),
            item_line(&message(Role::Assistant, "done"), "t"),
        ]
        .join("\n");
    let usage = parse_usage(&text);
    assert_eq!(usage.len(), 1);
    assert_eq!(usage[0].after, 1, "after the one item before it");
}

#[test]
fn a_usage_line_missing_a_count_reads_it_as_zero() {
    let text = format!(
        "{}\n{}\n",
        meta_line(&meta(), "t0"),
        r#"{"timestamp":"t","type":"usage","payload":{"input":5,"output":2,"extra":true}}"#
    );
    let usage = parse_usage(&text);
    let [record] = usage.as_slice() else {
        panic!("one record: {usage:?}");
    };
    assert_eq!(
        record.usage,
        crate::stream::TokenUsage {
            input: 5,
            output: 2,
            ..crate::stream::TokenUsage::default()
        }
    );
    assert_eq!((record.after, record.agent.as_deref()), (0, None));
}

// ===== checkpoint（docs/state/checkpoint.md） =====

#[test]
fn checkpoint_line_is_a_tagged_json_line() {
    let cp = Checkpoint {
        after: 4,
        commit: "deadbeef".into(),
    };
    let line = checkpoint_line(&cp, "t9");
    let value: serde_json::Value = serde_json::from_str(&line).expect("valid JSON");
    assert_eq!(value["type"], "checkpoint");
    assert_eq!(value["timestamp"], "t9");
    assert_eq!(value["payload"]["commit"], "deadbeef");
    assert_eq!(value["payload"]["after"], 4);
    assert!(!line.contains('\n'));
}

#[test]
fn parse_checkpoints_extracts_them_in_file_order() {
    // 一个贴近真实的文件：meta、一轮对话、它的 checkpoint，以及另一个 checkpoint。
    let mut text = file_of(&[message(Role::User, "hi"), message(Role::Assistant, "yo")]);
    text.push_str(&checkpoint_line(
        &Checkpoint {
            after: 0,
            commit: "pristine".into(),
        },
        "t",
    ));
    text.push('\n');
    text.push_str(&checkpoint_line(
        &Checkpoint {
            after: 2,
            commit: "after-turn".into(),
        },
        "t",
    ));
    text.push('\n');
    assert_eq!(
        parse_checkpoints(&text),
        vec![
            Checkpoint {
                after: 0,
                commit: "pristine".into()
            },
            Checkpoint {
                after: 2,
                commit: "after-turn".into()
            },
        ]
    );
}

#[test]
fn checkpoint_lines_are_invisible_to_the_transcript_parse() {
    // 条目之间的 checkpoint 行绝不能变成历史条目——
    // 无论是否存在 checkpoint，恢复加载的都是同一份 transcript。
    let items = vec![message(Role::User, "hi"), message(Role::Assistant, "yo")];
    let mut text = file_of(&items);
    text.push_str(&checkpoint_line(
        &Checkpoint {
            after: 2,
            commit: "abc".into(),
        },
        "t",
    ));
    text.push('\n');
    let (_, parsed) = parse_session(&text).expect("parses");
    assert_eq!(parsed, items, "checkpoints don't leak into the transcript");
    // ……但 sidecar 能看到它们。
    assert_eq!(parse_checkpoints(&text).len(), 1);
}

#[test]
fn every_role_round_trips() {
    let items = vec![
        message(Role::User, "hi"),
        message(Role::Assistant, "hello"),
        message(Role::System, "notice"),
        message(Role::Error, "boom"),
        message(Role::Shell, "pwd"),
    ];
    let (parsed_meta, parsed) = parse_session(&file_of(&items)).expect("parses");
    assert_eq!(parsed_meta, meta());
    assert_eq!(parsed, items);
}

#[test]
fn finished_tools_round_trip_ok_failed_and_truncated() {
    let ok_tool = HistoryItem::Tool(ToolCall {
        name: "search".into(),
        args: "query".into(),
        status: ToolStatus::Ok,
        output: "row one\nrow two".into(),
        timestamp: "03:21 PM".into(),
        shell: false,
        truncated: false,
        context_output: None,
        arguments: None,
        approval_note: None,
        batch: None,
        call_id: None,
        position: None,
        run: crate::stream::ToolRun::default(),
    });
    let failed_shell = HistoryItem::Tool(ToolCall {
        name: "tree ~/".into(),
        args: String::new(),
        status: ToolStatus::Failed,
        output: "huge\u{2026}".into(),
        timestamp: String::new(),
        shell: true,
        truncated: true,
        context_output: None,
        arguments: None,
        approval_note: None,
        batch: None,
        call_id: None,
        position: None,
        run: crate::stream::ToolRun::default(),
    });
    let (_, parsed) =
        parse_session(&file_of(&[ok_tool.clone(), failed_shell.clone()])).expect("parses");
    assert_eq!(parsed, vec![ok_tool, failed_shell]);
}

#[test]
fn a_rejected_tool_round_trips_its_model_facing_result() {
    // 没有这一点，amend 反馈能熬过会话，却熬不过对它的
    // `/resume`：重新加载的上下文会重放那个单行单元格，
    // 模型就会丢失这些指令（docs/state/permissions.md）。
    let rejected = HistoryItem::Tool(ToolCall {
        name: "Write".into(),
        args: "hello.py".into(),
        status: ToolStatus::Failed,
        output: "User rejected write to hello.py\nInstructions: use pathlib".into(),
        timestamp: "03:21 PM".into(),
        shell: false,
        truncated: false,
        context_output: Some(
            "The user doesn't want to proceed with this tool use. …\nThe user provided the \
                 following instructions instead: use pathlib"
                .into(),
        ),
        arguments: None,
        approval_note: None,
        batch: None,
        call_id: None,
        position: None,
        run: crate::stream::ToolRun::default(),
    });
    let (_, parsed) = parse_session(&file_of(std::slice::from_ref(&rejected))).expect("parses");
    assert_eq!(parsed, vec![rejected]);
}

#[test]
fn a_tool_call_round_trips_the_arguments_the_model_sent() {
    // 恢复后的会话必须重放*整个*调用：没有 arguments，
    // 一次 `write` 回来时只剩 `{"path": …}`，而它写入的内容
    // ——短确认已不再重复——就永远从对话中消失了
    // （`docs/architecture/context.md`）。
    let arguments = r#"{"path":"a.py","content":"print(1)\n"}"#;
    let tool = HistoryItem::Tool(ToolCall {
        name: "Write".into(),
        args: "a.py".into(),
        arguments: Some(arguments.into()),
        status: ToolStatus::Ok,
        output: "Wrote 1 line to a.py\n1 print(1)".into(),
        timestamp: "03:21 PM".into(),
        shell: false,
        truncated: false,
        context_output: Some("File created successfully at: a.py".into()),
        approval_note: None,
        batch: None,
        call_id: None,
        position: None,
        run: crate::stream::ToolRun::default(),
    });
    let file = file_of(std::slice::from_ref(&tool));
    let (_, parsed) = parse_session(&file).expect("parses");
    assert_eq!(parsed, vec![tool]);
    // 不含 arguments 的调用保持字段出现之前的行形态，因此旧读取方和
    // 旧文件在双向都保持兼容。
    assert!(
        !file_of(&[HistoryItem::Tool(ToolCall {
            name: "Bash".into(),
            args: "ls".into(),
            arguments: None,
            status: ToolStatus::Ok,
            output: "Exit code: 0".into(),
            timestamp: String::new(),
            shell: false,
            truncated: false,
            context_output: None,
            approval_note: None,
            batch: None,
            call_id: None,
            position: None,
            run: crate::stream::ToolRun::default(),
        })])
        .contains("arguments"),
        "an empty field is omitted from the record"
    );
}

// ===== 一次调用的执行情况（docs/state/rollout-records.md） =====

/// 一次实际运行过且失败的 `bash` 调用：rollout 的读取方想统计的东西
/// ——它的退出码、运行时长以及失败原因。
fn failed_command() -> HistoryItem {
    HistoryItem::Tool(ToolCall {
        name: "Bash".into(),
        args: "cargo test".into(),
        status: ToolStatus::Failed,
        output: "Exit code: 101\ntest result: FAILED".into(),
        timestamp: "03:21 PM".into(),
        shell: false,
        truncated: false,
        context_output: None,
        arguments: None,
        approval_note: None,
        batch: None,
        call_id: None,
        position: None,
        run: crate::stream::ToolRun {
            exit_code: Some(101),
            duration_ms: Some(48_213),
            error_kind: Some(crate::stream::ToolErrorKind::ToolError),
        },
    })
}

#[test]
fn a_tool_line_records_how_the_call_ran() {
    // 失败率或逐步分析需要读取的事实，以数据形式提供，
    // 而不是对 `Exit code: N` 框架做正则匹配。
    let line = item_line(&failed_command(), "t");
    let value: serde_json::Value = serde_json::from_str(&line).expect("valid JSON");
    assert_eq!(value["payload"]["exit_code"], 101);
    assert_eq!(value["payload"]["duration_ms"], 48_213);
    assert_eq!(value["payload"]["error_kind"], "tool_error");
    // ……与每个读取方都已拥有的字段并列。
    assert_eq!(value["payload"]["ok"], false);
    assert_eq!(
        value["payload"]["output"],
        "Exit code: 101\ntest result: FAILED"
    );
}

#[test]
fn how_a_call_ran_survives_a_resume() {
    let tool = failed_command();
    let (_, parsed) = parse_session(&file_of(std::slice::from_ref(&tool))).expect("parses");
    assert_eq!(parsed, vec![tool]);
}

#[test]
fn a_call_with_no_facts_keeps_the_old_line_shape() {
    // 缺失的事实会被省略，因此旧读取方看到的是它熟悉的行。
    let HistoryItem::Tool(mut call) = failed_command() else {
        unreachable!()
    };
    call.run = crate::stream::ToolRun::default();
    let line = item_line(&HistoryItem::Tool(call), "t");
    for field in ["exit_code", "duration_ms", "error_kind"] {
        assert!(!line.contains(field), "{field} omitted: {line}");
    }
}

#[test]
fn a_tool_line_from_before_the_facts_reads_with_none() {
    let line = r#"{"timestamp":"t","type":"tool","payload":{"name":"Bash","args":"ls","ok":true,"output":"Exit code: 0","timestamp":"","shell":false,"truncated":false}}"#;
    let (_, items) =
        parse_session(&format!("{}\n{line}\n", meta_line(&meta(), "t0"))).expect("parses");
    let [HistoryItem::Tool(call)] = items.as_slice() else {
        panic!("one tool: {items:?}")
    };
    assert_eq!(call.run, crate::stream::ToolRun::default());
}

#[test]
fn an_error_kind_this_build_does_not_know_reads_as_none() {
    // 更新版 build 中的 kind 会丢弃该字段，但绝不会丢弃整行。
    let line = r#"{"timestamp":"t","type":"tool","payload":{"name":"Bash","args":"ls","ok":false,"exit_code":2,"duration_ms":7,"error_kind":"sandbox_denied","output":"Exit code: 2","timestamp":"","shell":false,"truncated":false}}"#;
    let (_, items) =
        parse_session(&format!("{}\n{line}\n", meta_line(&meta(), "t0"))).expect("parses");
    let [HistoryItem::Tool(call)] = items.as_slice() else {
        panic!("one tool: {items:?}")
    };
    assert_eq!(
        call.run,
        crate::stream::ToolRun {
            exit_code: Some(2),
            duration_ms: Some(7),
            error_kind: None,
        }
    );
}

#[test]
fn a_classifier_allowed_tool_round_trips_its_note() {
    // `⎿ Allowed by auto mode classifier` 行必须能熬过 /resume
    // ——它是 transcript 中唯一记录着该调用未经人工批准的
    // 地方（docs/state/permissions.md）。
    let tool = HistoryItem::Tool(ToolCall {
        name: "Bash".into(),
        args: "ls -la".into(),
        status: ToolStatus::Ok,
        output: "Exit code: 0\ntotal 40".into(),
        timestamp: "03:21 PM".into(),
        shell: false,
        truncated: false,
        context_output: None,
        arguments: None,
        approval_note: Some("Allowed by auto mode classifier".into()),
        batch: None,
        call_id: None,
        position: None,
        run: crate::stream::ToolRun::default(),
    });
    let (_, parsed) = parse_session(&file_of(std::slice::from_ref(&tool))).expect("parses");
    assert_eq!(parsed, vec![tool]);
    // ……而无人备注的调用保持特性引入前的行形态。
    let plain = HistoryItem::Tool(ToolCall {
        name: "Bash".into(),
        args: "ls".into(),
        status: ToolStatus::Ok,
        output: "Exit code: 0".into(),
        timestamp: String::new(),
        shell: false,
        truncated: false,
        context_output: None,
        arguments: None,
        approval_note: None,
        batch: None,
        call_id: None,
        position: None,
        run: crate::stream::ToolRun::default(),
    });
    assert!(!item_line(&plain, "t").contains("approval_note"));
}

#[test]
fn an_ordinary_tool_line_omits_the_context_output_field() {
    // 前向兼容（`backgrounded` 规则）：该字段只在
    // 携带内容时才出现，因此普通 rollout 行保持
    // 旧 build 已经能解析的精确形态。
    let tool = HistoryItem::Tool(ToolCall {
        name: "Bash".into(),
        args: "ls".into(),
        status: ToolStatus::Ok,
        output: "Exit code: 0".into(),
        timestamp: String::new(),
        shell: false,
        truncated: false,
        context_output: None,
        arguments: None,
        approval_note: None,
        batch: None,
        call_id: None,
        position: None,
        run: crate::stream::ToolRun::default(),
    });
    let line = item_line(&tool, "t");
    assert!(!line.contains("context_output"), "not recorded: {line}");
}

#[test]
fn every_status_verbs_past_tense_survives_a_round_trip() {
    // summary 使用该行所用动词的过去式
    // （`Worked for 12s`），恢复后的 transcript 也必须说出同样的内容——
    // 按值恢复到其静态量（STATUS_VERBS 是一个 `const`，因此
    // 无法断言指针同一性）。
    for verb in STATUS_VERBS {
        let summary = HistoryItem::Summary(TurnSummary {
            verb: verb.done,
            secs: 7,
            timestamp: "03:22 PM".into(),
            shells: 0,
            tokens: 0,
            estimated: 0,
            cached: 0,
            cache_write: 0,
        });
        let (_, parsed) = parse_session(&file_of(std::slice::from_ref(&summary))).expect("parses");
        assert_eq!(parsed, vec![summary]);
    }
}

#[test]
fn a_legacy_summary_verb_still_loads_as_recorded() {
    // 在动词配对之前写下的 rollout 记录的是 `Finished`、
    // `Wrapped up`……——恢复后的旧对话读起来完全
    // 和以前一样。
    for verb in ["Done", "Finished", "Completed", "Wrapped up", "Ready"] {
        let file = format!(
            "{}\n{}\n",
            meta_line(&meta(), "t0"),
            format_args!(
                r#"{{"timestamp":"t","type":"summary","payload":{{"verb":"{verb}","secs":3,"timestamp":""}}}}"#
            ),
        );
        let (_, parsed) = parse_session(&file).expect("parses");
        let HistoryItem::Summary(s) = &parsed[0] else {
            panic!("expected a summary");
        };
        assert_eq!(s.verb, verb);
    }
}

#[test]
fn an_unknown_summary_verb_falls_back_to_done() {
    // 由使用不同动词的 build 写下的文件仍能加载。
    let file = format!(
        "{}\n{}\n",
        meta_line(&meta(), "t0"),
        r#"{"timestamp":"t","type":"summary","payload":{"verb":"Vanished","secs":3,"timestamp":""}}"#,
    );
    let (_, parsed) = parse_session(&file).expect("parses");
    let HistoryItem::Summary(s) = &parsed[0] else {
        panic!("expected a summary");
    };
    assert_eq!(s.verb, "Done");
    assert_eq!(s.secs, 3);
}

#[test]
fn malformed_and_unknown_lines_are_skipped_not_fatal() {
    // 的前向兼容读取器：垃圾内容、空行、未知
    // 记录类型以及未知角色全部跳过；好的条目会保留下来。
    let file = format!(
        "{}\n{{\n\n{}\nnot json at all\n{}\n{}\n",
        meta_line(&meta(), "t0"),
        r#"{"timestamp":"t","type":"world_state","payload":{"future":true}}"#,
        r#"{"timestamp":"t","type":"message","payload":{"role":"overseer","text":"?","timestamp":""}}"#,
        item_line(&message(Role::User, "kept"), "t"),
    );
    let (_, parsed) = parse_session(&file).expect("parses");
    assert_eq!(parsed, vec![message(Role::User, "kept")]);
}

#[test]
fn a_file_without_a_meta_line_is_none() {
    let file = format!("{}\n", item_line(&message(Role::User, "hi"), "t"));
    assert_eq!(parse_session(&file), None);
    assert_eq!(parse_session(""), None);
    assert_eq!(parse_session("garbage\n"), None);
}

// ===== picker 预览（docs/state/resume.md） =====

#[test]
fn preview_is_the_first_user_message_flattened() {
    let items = vec![
        message(Role::System, "notice first"),
        message(Role::User, "fix the\n  wrap   bug"),
        message(Role::User, "second question"),
    ];
    assert_eq!(preview_of(&items).as_deref(), Some("fix the wrap bug"));
}

#[test]
fn a_shell_header_previews_with_its_bang() {
    let items = vec![message(Role::Shell, "cargo test")];
    assert_eq!(preview_of(&items).as_deref(), Some("! cargo test"));
}

#[test]
fn a_session_with_no_user_input_has_no_preview() {
    let items = vec![
        message(Role::Assistant, "unprompted?"),
        message(Role::Error, "boom"),
    ];
    assert_eq!(preview_of(&items), None);
    assert_eq!(preview_of(&[]), None);
}

#[test]
fn a_whitespace_only_user_message_is_skipped_for_the_preview() {
    // 一条纯空白的首条消息（空白粘贴也可能进入记录）绝不能
    // 把预览占为一个空的——且无法搜索的——字符串；
    // 寻找会继续到下一个真正的用户输入。
    let items = vec![
        message(Role::User, " \n \t "),
        message(Role::User, "real question"),
    ];
    assert_eq!(preview_of(&items).as_deref(), Some("real question"));
    // 整个会话只有空白输入 ⇒ 完全没有预览
    // （该会话永远不会被列出，和没有用户输入一样）。
    assert_eq!(preview_of(&[message(Role::User, "  ")]), None);
    assert_eq!(preview_of(&[message(Role::Shell, " \n")]), None);
}

// ===== title_of（/resume 行） =====

#[test]
fn a_title_is_the_first_sentence_without_markdown_noise() {
    assert_eq!(title_of("## Fix the wrap bug"), "Fix the wrap bug");
    assert_eq!(
        title_of("Fix the footer marker. Then release"),
        "Fix the footer marker"
    );
    assert_eq!(title_of("修复底栏标记。然后发版"), "修复底栏标记");
    assert_eq!(title_of("-   trim me  "), "trim me");
    assert_eq!(title_of(""), "Untitled session");
}

#[test]
fn a_long_title_is_capped_by_display_columns_not_bytes() {
    // CJK 每个字符占两列：48 列等于其中 24 个，然后再加上
    // 省略号；若按字节上限则会截在不同位置。
    let title = title_of(&"修".repeat(40));
    assert_eq!(title.chars().filter(|c| *c == '修').count(), 23);
    assert!(title.ends_with('…'), "{title}");
    let ascii = title_of(&"a".repeat(80));
    assert!(ascii.ends_with('…'), "{ascii}");
    assert!(
        unicode_width::UnicodeWidthStr::width(ascii.as_str()) <= 48,
        "{ascii}"
    );
}

// ===== relative_age =====

#[test]
fn relative_age_buckets_match_expected() {
    assert_eq!(relative_age(0), "now");
    assert_eq!(relative_age(1), "1s ago");
    assert_eq!(relative_age(59), "59s ago");
    assert_eq!(relative_age(60), "1m ago");
    assert_eq!(relative_age(3_599), "59m ago");
    assert_eq!(relative_age(3_600), "1h ago");
    assert_eq!(relative_age(86_399), "23h ago");
    assert_eq!(relative_age(86_400), "1d ago");
    assert_eq!(relative_age(864_000), "10d ago");
}

// ===== 文件路径 =====

#[test]
fn rollout_rel_path_pads_and_dashes_the_stamp() {
    assert_eq!(
        rollout_rel_path((2026, 7, 6), (3, 4, 5), "1a2b-3c"),
        PathBuf::from("2026/07/06/rollout-2026-07-06T03-04-05-1a2b-3c.jsonl"),
    );
}

// ===== CLI id 查找（docs/cli/cli.md） =====

#[test]
fn rollout_file_id_inverts_rollout_rel_path() {
    // 记录器嵌入的 id——包括它自身的 `-`——会完整地
    // 返回，因此 `--resume {id}` 可以只凭文件名匹配。
    let rel = rollout_rel_path((2026, 7, 31), (9, 5, 3), "18a9f2c33d41e5b6-1a2b");
    let name = rel.file_name().and_then(|n| n.to_str()).expect("a name");
    assert_eq!(rollout_file_id(name), Some("18a9f2c33d41e5b6-1a2b"));
}

#[test]
fn rollout_file_id_rejects_foreign_names() {
    // 没有前缀/后缀、戳记格式错误或缺失，或者 id 为空——
    // 这些都不应产生 id（垃圾匹配会恢复
    // 错误的文件）。
    assert_eq!(rollout_file_id("session.jsonl"), None);
    assert_eq!(rollout_file_id("rollout-notes.jsonl"), None);
    assert_eq!(rollout_file_id("rollout-2026-07-31T09-05-03-abc.txt"), None);
    assert_eq!(rollout_file_id("rollout-2026-07-31T09-05-03-.jsonl"), None);
    assert_eq!(
        rollout_file_id("rollout-2026-07-31X09-05-03-abc.jsonl"),
        None
    );
    assert_eq!(
        rollout_file_id("rollout-2026-07-31T09:05:03-abc.jsonl"),
        None
    );
    assert_eq!(
        rollout_file_id("rollout-2026-07-3aT09-05-03-abc.jsonl"),
        None
    );
    assert_eq!(
        rollout_file_id("rollout-2026-07-31T09-05-03_abc.jsonl"),
        None
    );
    assert_eq!(rollout_file_id("rollout-2026-07-31T09-05-0-a.jsonl"), None);
}

// ===== --continue 的选择（docs/cli/cli.md） =====

fn summary(path: &str, updated: u64, cwd: &str) -> SessionSummary {
    SessionSummary {
        path: PathBuf::from(path),
        updated_secs: updated,
        created_secs: updated,
        cwd: cwd.into(),
        cwd_exists: true,
        preview: "hi".into(),
        ..Default::default()
    }
}

#[test]
fn latest_for_cwd_picks_the_newest_updated_matching_row() {
    // 时龄以“多少秒前”计：最新的会话其值最小（SMALLEST）。
    let sessions = vec![
        summary("/s/old.jsonl", 500, "/home/user/repo"),
        summary("/s/other.jsonl", 10, "/elsewhere"),
        summary("/s/new.jsonl", 60, "/home/user/repo"),
    ];
    assert_eq!(
        latest_for_cwd(&sessions, "/home/user/repo"),
        Some(Path::new("/s/new.jsonl")),
    );
}

#[test]
fn latest_for_cwd_is_none_without_a_matching_cwd() {
    // 其他目录的会话绝不会在这里被继续（空扫描
    // 也不会继续任何东西）——调用方会改为报错。
    let sessions = vec![summary("/s/a.jsonl", 5, "/elsewhere")];
    assert_eq!(latest_for_cwd(&sessions, "/home/user/repo"), None);
    assert_eq!(latest_for_cwd(&[], "/home/user/repo"), None);
}

// ===== 后台 shell（docs/tools/background.md） =====

#[test]
fn a_backgrounded_tool_round_trips_its_status() {
    let tool = HistoryItem::Tool(ToolCall {
        name: "Bash".into(),
        args: "ping -c 200 x.com".into(),
        status: ToolStatus::Backgrounded,
        output:
            "Command running in the background. Output is streaming to /tmp/a0/s1/bash_1.output."
                .into(),
        timestamp: "03:20 PM".into(),
        shell: false,
        truncated: false,
        context_output: None,
        arguments: None,
        approval_note: None,
        batch: None,
        call_id: None,
        position: None,
        run: crate::stream::ToolRun::default(),
    });
    let line = item_line(&tool, "t");
    let value: serde_json::Value = serde_json::from_str(&line).expect("valid JSON");
    assert_eq!(value["payload"]["backgrounded"], true);
    let (_, parsed) = parse_session(&file_of(std::slice::from_ref(&tool))).expect("parses");
    assert_eq!(parsed, vec![tool]);
}

#[test]
fn a_normal_tool_line_omits_the_backgrounded_field() {
    // 在该特性之前写下的文件保持其精确形态——而旧
    // 行（不含该字段）仍会解析为未后台化。
    let tool = HistoryItem::Tool(ToolCall {
        name: "Bash".into(),
        args: "ls".into(),
        status: ToolStatus::Ok,
        output: "Exit code: 0".into(),
        timestamp: String::new(),
        shell: false,
        truncated: false,
        context_output: None,
        arguments: None,
        approval_note: None,
        batch: None,
        call_id: None,
        position: None,
        run: crate::stream::ToolRun::default(),
    });
    let line = item_line(&tool, "t");
    assert!(
        !line.contains("backgrounded"),
        "the field is skipped when false: {line}"
    );
    let old_line = r#"{"timestamp":"t","type":"tool","payload":{"name":"Bash","args":"ls","ok":true,"output":"Exit code: 0","timestamp":"","shell":false,"truncated":false}}"#;
    let text = format!("{}\n{old_line}\n", meta_line(&meta(), "t0"));
    let (_, parsed) = parse_session(&text).expect("parses");
    assert_eq!(parsed, vec![tool]);
}

#[test]
fn a_background_notice_round_trips() {
    let notice = HistoryItem::Background(zeroth_model::types::BackgroundNotice {
        description: "Ping x.com 200 times".into(),
        id: "bash_1".into(),
        code: Some(0),
        killed: false,
        output_tail: "64 bytes from x.com\n200 packets transmitted".into(),
        origin: None,
        waiting: false,
        timestamp: "03:21 PM".into(),
    });
    let line = item_line(&notice, "t");
    let value: serde_json::Value = serde_json::from_str(&line).expect("valid JSON");
    assert_eq!(value["type"], "background");
    assert_eq!(value["payload"]["id"], "bash_1");
    assert!(
        !line.contains("origin"),
        "a main-conversation notice keeps the pre-origin shape: {line}"
    );
    let (_, parsed) = parse_session(&file_of(std::slice::from_ref(&notice))).expect("parses");
    assert_eq!(parsed, vec![notice]);
}

#[test]
fn a_subagent_launched_notice_round_trips_its_origin() {
    // 启动器标签会被持久化，这样 /resume 仍能显示它是谁的
    // shell（docs/agents/agent-tool.md）。
    let notice = HistoryItem::Background(zeroth_model::types::BackgroundNotice {
        description: "Count 1-100".into(),
        id: "b12345678".into(),
        code: Some(0),
        killed: false,
        output_tail: "100".into(),
        origin: Some("general-purpose".into()),
        waiting: false,
        timestamp: String::new(),
    });
    let line = item_line(&notice, "t");
    let value: serde_json::Value = serde_json::from_str(&line).expect("valid JSON");
    assert_eq!(value["payload"]["origin"], "general-purpose");
    let (_, parsed) = parse_session(&file_of(std::slice::from_ref(&notice))).expect("parses");
    assert_eq!(parsed, vec![notice]);
}

#[test]
fn a_killed_signal_notice_round_trips_the_none_code() {
    let notice = HistoryItem::Background(zeroth_model::types::BackgroundNotice {
        description: "sleep 100".into(),
        id: "bash_2".into(),
        code: None,
        killed: true,
        output_tail: String::new(),
        origin: None,
        waiting: false,
        timestamp: String::new(),
    });
    let (_, parsed) = parse_session(&file_of(std::slice::from_ref(&notice))).expect("parses");
    assert_eq!(parsed, vec![notice]);
}

#[test]
fn a_waiting_notice_round_trips_and_an_ending_one_keeps_its_shape() {
    // 一个停下来请求输入的会话（docs/tools/bash-tools.md）在 `/resume`
    // 之后仍会这么显示；完成态的记录则保持原样。
    let waiting = HistoryItem::Background(zeroth_model::types::BackgroundNotice {
        description: "npm create vite".into(),
        id: "b1".into(),
        code: None,
        killed: false,
        output_tail: "Ok to proceed? (y)".into(),
        origin: None,
        waiting: true,
        timestamp: String::new(),
    });
    let (_, parsed) = parse_session(&file_of(std::slice::from_ref(&waiting))).expect("parses");
    assert_eq!(parsed, vec![waiting]);
    let ended = HistoryItem::Background(zeroth_model::types::BackgroundNotice {
        description: "sleep 1".into(),
        id: "b2".into(),
        code: Some(0),
        killed: false,
        output_tail: String::new(),
        origin: None,
        waiting: false,
        timestamp: String::new(),
    });
    assert!(!item_line(&ended, "t").contains("waiting"));
}

#[test]
fn summary_shells_are_not_persisted() {
    // 恢复后的会话的 shell 已不复存在——解析出的 summary 绝不能
    // 声称它们仍在运行。
    let summary = HistoryItem::Summary(TurnSummary {
        verb: STATUS_VERBS[0].done,
        secs: 22,
        timestamp: String::new(),
        shells: 3,
        tokens: 0,
        estimated: 0,
        cached: 0,
        cache_write: 0,
    });
    let line = item_line(&summary, "t");
    assert!(!line.contains("shells"), "not recorded: {line}");
    let (_, parsed) = parse_session(&file_of(std::slice::from_ref(&summary))).expect("parses");
    let HistoryItem::Summary(parsed) = &parsed[0] else {
        panic!("a summary parses back");
    };
    assert_eq!(parsed.shells, 0);
}

#[test]
fn summary_usage_round_trips() {
    // 真实计费的 token 是该轮的事实（不同于瞬时的
    // shell 计数）——恢复后的 transcript 会保留它们
    // （docs/providers/prompt-caching.md）。
    let summary = HistoryItem::Summary(TurnSummary {
        verb: STATUS_VERBS[1].done,
        secs: 9,
        timestamp: String::new(),
        shells: 0,
        tokens: 8_203,
        estimated: 0,
        cached: 8_063,
        cache_write: 1_204,
    });
    let (_, parsed) = parse_session(&file_of(std::slice::from_ref(&summary))).expect("parses");
    assert_eq!(parsed, vec![summary]);
}

#[test]
fn an_interrupted_summarys_estimate_round_trips() {
    // 没有任何 usage 帧报告的那部分量（docs/input/interrupt.md）是
    // 记录的一部分，因此恢复后的中断轮次会保留其 `≈`。
    let summary = HistoryItem::Summary(TurnSummary {
        verb: STATUS_VERBS[0].done,
        secs: 8,
        timestamp: String::new(),
        shells: 0,
        tokens: 20_000,
        estimated: 4_300,
        cached: 8_000,
        cache_write: 0,
    });
    let (_, parsed) = parse_session(&file_of(std::slice::from_ref(&summary))).expect("parses");
    assert_eq!(parsed, vec![summary]);
}

#[test]
fn a_summary_with_nothing_estimated_writes_the_line_it_always_did() {
    // 每个已结束的轮次都不估算任何东西，其行保持
    // 旧 build 写入和读取的形态。
    let summary = HistoryItem::Summary(TurnSummary {
        verb: STATUS_VERBS[0].done,
        secs: 3,
        timestamp: String::new(),
        shells: 0,
        tokens: 900,
        estimated: 0,
        cached: 0,
        cache_write: 0,
    });
    let file = file_of(std::slice::from_ref(&summary));
    assert!(!file.contains("estimated"), "{file}");
}

#[test]
fn a_summary_line_recorded_before_usage_existed_still_parses() {
    // 旧 build 写下的 rollout 没有 tokens/cached 键——它们
    // 以零值加载，绝不会报错。
    let mut text = format!("{}\n", meta_line(&meta(), "t"));
    text.push_str(
            "{\"timestamp\":\"t\",\"type\":\"summary\",\"payload\":{\"verb\":\"Done\",\"secs\":4,\"timestamp\":\"\"}}\n",
        );
    let (_, parsed) = parse_session(&text).expect("an old line parses");
    let HistoryItem::Summary(parsed) = &parsed[0] else {
        panic!("a summary parses back");
    };
    assert_eq!((parsed.tokens, parsed.cached), (0, 0));
    assert_eq!(parsed.secs, 4);
}

#[test]
fn agent_records_round_trip() {
    let group = HistoryItem::AgentGroup(AgentGroup {
        background: true,
        agents: vec![AgentGroupEntry {
            id: "a1".into(),
            description: "Fetch Warsaw".into(),
            agent_type: "general-purpose".into(),
            prompt: "weather?".into(),
            status: AgentStatus::Done,
            tool_uses: 2,
            tokens: 1600,
            secs: 39,
            result: "19°C".into(),
            tool_headers: vec!["Bash(curl)".into()],
            output: "launched".into(),
            call_id: None,
            position: None,
            arguments: None,
        }],
        timestamp: "t".into(),
        batch: None,
    });
    let notice = HistoryItem::AgentNotice(AgentNotice {
        id: "a1".into(),
        description: "Fetch Warsaw".into(),
        status: AgentStatus::Interrupted,
        secs: 12,
        result: String::new(),
        timestamp: "t".into(),
        user_messages: vec!["also check Manila".into()],
        resumed: false,
    });
    let text = format!(
        "{}\n{}\n{}\n",
        meta_line(&meta(), "s"),
        item_line(&group, "s"),
        item_line(&notice, "s"),
    );
    let (_, items) = parse_session(&text).expect("parses");
    assert_eq!(items.len(), 2);
    assert_eq!(items[0], group);
    assert_eq!(items[1], notice);
    // 一条未指名任何用户消息的 notice 不会写任何字段——这是比它
    // 更早的每个 rollout 都具有的形态，读回时表示没有指名任何消息。
    let HistoryItem::AgentNotice(plain) = &notice else {
        unreachable!()
    };
    let plain = HistoryItem::AgentNotice(AgentNotice {
        user_messages: Vec::new(),
        ..plain.clone()
    });
    let line = item_line(&plain, "s");
    assert!(!line.contains("user_messages"), "{line}");
    let (_, items) =
        parse_session(&format!("{}\n{line}\n", meta_line(&meta(), "s"))).expect("parses");
    assert_eq!(items, [plain]);
    // 记录为仍在运行的状态读回时变成 interrupted（agent
    // 无法跨越会话存活）。
    let running = item_line(
        &HistoryItem::AgentGroup(AgentGroup {
            background: true,
            agents: vec![AgentGroupEntry {
                status: AgentStatus::Running,
                ..match &group {
                    HistoryItem::AgentGroup(g) => g.agents[0].clone(),
                    _ => unreachable!(),
                }
            }],
            timestamp: "t".into(),
            batch: None,
        }),
        "s",
    );
    let text = format!("{}\n{running}\n", meta_line(&meta(), "s"));
    let (_, items) = parse_session(&text).expect("parses");
    let HistoryItem::AgentGroup(g) = &items[0] else {
        panic!()
    };
    assert_eq!(g.agents[0].status, AgentStatus::Interrupted);
}

#[test]
fn a_resume_notice_round_trips_with_how_the_run_before_it_ended() {
    // 用户重新启动了一个已定稿 agent 的说明
    // （docs/agents/agent-tools.md）会保留其 kind 以及 lead 最后一次
    // 获悉的结果，这样恢复后的会话会重放同一条说明。
    let resumed = HistoryItem::AgentNotice(AgentNotice {
        id: "a1".into(),
        description: "Build the frontend".into(),
        status: AgentStatus::Failed,
        secs: 0,
        result: String::new(),
        timestamp: "t".into(),
        user_messages: vec!["carry on".into()],
        resumed: true,
    });
    let line = item_line(&resumed, "s");
    assert!(line.contains("\"resumed\":true"), "{line}");
    let (_, items) =
        parse_session(&format!("{}\n{line}\n", meta_line(&meta(), "s"))).expect("parses");
    assert_eq!(items, std::slice::from_ref(&resumed));
    // 完成态 notice 不写任何字段——这是每个更早 rollout 都具有的
    // 形态，读回时表示一次完成。
    let HistoryItem::AgentNotice(notice) = &resumed else {
        unreachable!()
    };
    let completion = HistoryItem::AgentNotice(AgentNotice {
        resumed: false,
        ..notice.clone()
    });
    let line = item_line(&completion, "s");
    assert!(!line.contains("resumed"), "{line}");
    let (_, items) =
        parse_session(&format!("{}\n{line}\n", meta_line(&meta(), "s"))).expect("parses");
    assert_eq!(items, [completion]);
}
// ===== 会话自身的模型（docs/state/session-model.md） =====

fn selection() -> ModelSelection {
    ModelSelection::new("openrouter", "vendor/model-1")
        .with_vision(Some(true))
        .with_context(Some(128_000))
}

#[test]
fn model_line_is_a_tagged_json_line_carrying_the_selection() {
    let line = model_line(&selection(), "t9");
    let value: serde_json::Value = serde_json::from_str(&line).expect("valid JSON");
    assert_eq!(value["type"], "model");
    assert_eq!(value["timestamp"], "t9");
    assert_eq!(value["payload"]["provider"], "openrouter");
    assert_eq!(value["payload"]["model"], "vendor/model-1");
    assert_eq!(value["payload"]["vision"], true);
    assert_eq!(value["payload"]["context"], 128_000);
    assert!(
        value["payload"].get("thinking").is_none(),
        "an unknown fact stays off the line — config.json's own rule: {line}"
    );
    assert!(!line.contains('\n'));
}

#[test]
fn parse_model_reads_the_newest_record_back_whole() {
    // 一次 `/model` 切换（或一次 Ctrl+T 循环，或探测得到的答案）
    // 会追加（APPENDS）一条记录，而不是重写文件，所以最后一条
    // 就是会话的模型——连同会话对它了解到的一切
    // （包括 thinking blob）都被往返保留。
    let first = ModelSelection::new("p", "old");
    let last = selection().with_thinking(Some(ThinkingSettings::unsupported()));
    let mut text = file_of(&[message(Role::User, "hi")]);
    text.push_str(&model_line(&first, "t"));
    text.push('\n');
    text.push_str(&item_line(&message(Role::Assistant, "yo"), "t"));
    text.push('\n');
    text.push_str(&model_line(&last, "t"));
    text.push('\n');
    assert_eq!(parse_model(&text), Some(last));
}

#[test]
fn a_file_without_a_model_record_has_no_session_model() {
    // 在 dummy 上记录的 rollout，或由记录出现之前的 build
    // 写出的 rollout：没有什么可恢复——会话保留其模型。
    assert_eq!(parse_model(&file_of(&[message(Role::User, "hi")])), None);
    assert_eq!(parse_model(""), None);
    assert_eq!(parse_model("not json\n{\"type\":\"model\"}\n"), None);
}

#[test]
fn model_lines_are_invisible_to_the_transcript_and_checkpoint_parses() {
    // checkpoint 规则：条目之间的 sidecar 记录绝不能
    // 变成历史条目，而另一个 sidecar 也不能看到它。
    let items = vec![message(Role::User, "hi"), message(Role::Assistant, "yo")];
    let mut text = file_of(&items);
    text.push_str(&model_line(&selection(), "t"));
    text.push('\n');
    let (_, parsed) = parse_session(&text).expect("parses");
    assert_eq!(
        parsed, items,
        "the model record doesn't leak into the transcript"
    );
    assert!(parse_checkpoints(&text).is_empty());
}

#[test]
fn single_pass_reader_matches_legacy_four_pass_parsers() {
    let items = vec![message(Role::User, "hi"), message(Role::Assistant, "yo")];
    let mut text = file_of(&items);
    text.push_str(&checkpoint_line(
        &Checkpoint {
            after: 1,
            commit: "deadbeef".into(),
        },
        "t1",
    ));
    text.push('\n');
    text.push_str(&model_line(&selection(), "t2"));
    text.push('\n');
    text.push_str(&usage_line(&request(2, 10, 20), "t3"));
    // 故意省略末尾换行以验证 torn 检测。

    let (expected_meta, expected_items) = parse_session(&text).expect("legacy parse_session");
    let expected_checkpoints = parse_checkpoints(&text);
    let expected_model = parse_model(&text);
    let expected_usage = parse_usage(&text);

    let parsed = parse_session_reader(std::io::Cursor::new(text.as_bytes()))
        .expect("io ok")
        .expect("meta present");
    assert_eq!(parsed.meta, expected_meta);
    assert_eq!(parsed.items, expected_items);
    assert_eq!(parsed.checkpoints, expected_checkpoints);
    assert_eq!(parsed.model, expected_model);
    assert_eq!(parsed.usage, expected_usage);
    assert!(parsed.torn);
    assert!(!parsed.has_title);
}

#[test]
fn title_sidecar_round_trips_and_latest_wins_without_touching_history() {
    let items = vec![
        message(Role::User, "fix the 107ms stall in stream_render"),
        message(Role::Assistant, "Sure, let's check preview_tail_window."),
    ];
    let mut text = file_of(&items);
    text.push_str(&title_line("Old title", "t1"));
    text.push('\n');
    text.push_str(&title_line("  \"Fix stream_render stall\"  ", "t2"));
    text.push('\n');

    assert_eq!(
        parse_title(&text).as_deref(),
        Some("Fix stream_render stall")
    );
    let parsed = parse_session_reader(std::io::Cursor::new(text.as_bytes()))
        .expect("io ok")
        .expect("meta");
    assert!(parsed.has_title);
    assert_eq!(parsed.items, items);
    let (u, a) = first_turn_texts(&parsed.items).expect("first turn");
    assert!(u.contains("107ms stall"));
    assert!(a.contains("preview_tail_window"));
}

#[test]
fn latest_for_project_matches_moved_directory_by_project_id() {
    let sessions = vec![
        SessionSummary {
            path: PathBuf::from("/s/old_moved.jsonl"),
            updated_secs: 30,
            created_secs: 30,
            cwd: "/old/path/repo".into(),
            project_id: "git-remote:github.com/org/repo".into(),
            project_name: "repo".into(),
            cwd_exists: false,
            preview: "old".into(),
            ..Default::default()
        },
        SessionSummary {
            path: PathBuf::from("/s/other.jsonl"),
            updated_secs: 10,
            created_secs: 10,
            cwd: "/other/repo".into(),
            project_id: "git-remote:github.com/org/other".into(),
            project_name: "other".into(),
            cwd_exists: true,
            preview: "other".into(),
            ..Default::default()
        },
    ];
    assert_eq!(
        latest_for_project(
            &sessions,
            "git-remote:github.com/org/repo",
            "repo",
            "/new/path/repo"
        ),
        Some(Path::new("/s/old_moved.jsonl"))
    );
}

#[test]
fn extract_summary_details_counts_messages_and_builds_snippets() {
    let items = vec![
        message(Role::User, "first question"),
        message(Role::Assistant, "first answer"),
        message(Role::Shell, "cargo test"),
    ];
    let (count, snippet) = extract_summary_details(&items);
    assert_eq!(count, 3);
    assert_eq!(snippet.len(), 3);
    assert!(snippet[0].is_user);
    assert!(!snippet[1].is_user);
    assert_eq!(snippet[2].text, "! cargo test");
}

#[test]
fn a_title_append_never_lands_inside_another_writer_s_line() {
    // 真实缺陷（`tests/headless.rs` 偶发）：标题由后台线程追加，recorder 同时
    // 在回合线程追加。`writeln!` 会分两次 `write`（行、换行），`O_APPEND` 下
    // 另一次写入可以正好落在两者之间，拼出一行"合法 JSON + 尾随垃圾"——读的
    // 时候整行解析失败。现在每次追加是**一次** `write_all`，`O_APPEND` 保证
    // 两次追加不会交错。
    let dir = std::env::temp_dir().join(format!(
        "zeroth-title-race-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let path = dir.join("rollout.jsonl");
    std::fs::write(&path, "").expect("empty rollout");

    let writers: Vec<_> = (0..4)
        .map(|thread| {
            let path = path.clone();
            std::thread::spawn(move || {
                for i in 0..50 {
                    super::append_session_title(
                        &path,
                        &format!("thread {thread} title {i}"),
                        "2026-12-08T00:00:00Z",
                    )
                    .expect("append");
                }
            })
        })
        .collect();
    for writer in writers {
        writer.join().expect("writer thread");
    }

    let text = std::fs::read_to_string(&path).expect("read back");
    for line in text.lines() {
        serde_json::from_str::<serde_json::Value>(line)
            .unwrap_or_else(|error| panic!("a torn line: {error} in {line:?}"));
    }
    assert_eq!(text.lines().count(), 200, "every append is one line");
    std::fs::remove_dir_all(&dir).ok();
}
