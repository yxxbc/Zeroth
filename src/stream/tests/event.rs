//! 回复协议自身的词汇表（[`crate::stream::StreamEvent`]）。

use super::*;
use crate::stream::{TokenUsage, ToolCallFragment, ToolCallSummary, ToolErrorKind, ToolRun};

#[test]
fn only_what_a_streaming_request_emits_is_attempt_output() {
    // 重试要作废的，是“一次请求在流式过程中吐出的东西”：正文、思考阶段、
    // 模型还在生成的调用片段；凡是标记“一段结束、下一段开始”的都不算。
    let mid_stream = [
        StreamEvent::Chunk("Half a rep".into()),
        StreamEvent::ThinkingStart,
        StreamEvent::ThinkingChunk("weighing".into()),
        StreamEvent::ThinkingEnd,
        StreamEvent::ToolCallDelta(ToolCallFragment {
            index: 0,
            name: "write".into(),
            arguments: "{\"pa".into(),
        }),
    ];
    for event in mid_stream {
        assert!(event.is_attempt_output(), "{event:?} is attempt output");
    }

    // 边界事件：重试、离线、用量、轮次/批次、工具起止、插话、通知、
    // 钩子备注、错误与流结束。
    let usage = StreamEvent::Usage(TokenUsage::default());
    let boundaries = [
        StreamEvent::Retrying { attempt: 1, max: 3 },
        StreamEvent::Offline {
            host: "api.venice.ai".into(),
            attempts: 1,
        },
        usage,
        StreamEvent::RoundCalls(Vec::new()),
        StreamEvent::ToolBatch(vec![ToolCallSummary {
            call_id: None,
            name: "Bash".into(),
            args: "ls".into(),
        }]),
        StreamEvent::ToolStart {
            call_id: None,
            name: "Bash".into(),
            args: "ls".into(),
            detail: None,
            arguments: None,
        },
        StreamEvent::ToolEnd {
            call_id: None,
            output: "src".into(),
            ok: true,
            truncated: false,
            run: crate::stream::ToolRun::default(),
        },
        StreamEvent::Steered {
            text: "and the tests".into(),
        },
        StreamEvent::NoticeDelivered { seq: 1 },
        StreamEvent::HookNote {
            label: "Stop hook".into(),
            text: "keep going".into(),
            report: None,
        },
        StreamEvent::Error("boom".into()),
        StreamEvent::StreamDone,
    ];
    for event in boundaries {
        assert!(
            !event.is_attempt_output(),
            "{event:?} is not attempt output"
        );
    }
}

// ===== 一次调用是怎么跑完的 =====

#[test]
fn every_error_kind_reads_back_from_its_rollout_name() {
    // 每种原因只有一个拼写；codex 有的沿用 codex 的写法；写出去的名字
    // 必须能读回同一种原因。
    let spelled: Vec<&str> = ToolErrorKind::ALL.iter().map(|kind| kind.wire()).collect();
    let expected = [
        "tool_error",
        "timed_out",
        "interrupted",
        "rejected",
        "classifier_denied",
        "hook_blocked",
        "approval_required",
        "tool_call_limit",
        "backend_error",
    ];
    assert_eq!(spelled, expected);

    for kind in ToolErrorKind::ALL {
        assert_eq!(
            ToolErrorKind::from_wire(kind.wire()),
            Some(kind),
            "{kind:?}"
        );
    }
}

#[test]
fn a_name_this_build_does_not_know_is_no_kind() {
    // 新版本写下的原因，在旧版本里读成“没有”，而不是读成别的原因。
    let unknown = ["sandbox_denied", "", "Tool_Error"];
    for name in unknown {
        assert_eq!(ToolErrorKind::from_wire(name), None, "{name:?}");
    }
}

#[test]
fn a_refused_call_names_why_and_never_ran() {
    // 从未执行的调用没有退出码、没有耗时，只剩下原因。
    let refused = ToolRun::refused(ToolErrorKind::Rejected);
    assert_eq!(
        refused,
        ToolRun {
            exit_code: None,
            duration_ms: None,
            error_kind: Some(ToolErrorKind::Rejected),
        }
    );
    assert_eq!(ToolRun::default().error_kind, None);
}

#[test]
fn a_duration_is_whole_milliseconds() {
    use std::time::Duration;
    let samples = [
        (Duration::from_micros(48_213_999), 48_213),
        (Duration::ZERO, 0),
        (Duration::MAX, u64::MAX),
    ];
    for (elapsed, millis) in samples {
        assert_eq!(ToolRun::millis(elapsed), millis, "{elapsed:?}");
    }
}
