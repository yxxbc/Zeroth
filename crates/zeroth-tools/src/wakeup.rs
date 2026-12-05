//! 定时唤醒请求：`schedule_wakeup` 工具的类型与执行入口。

use serde::Deserialize;

use crate::args::parse_args;
use crate::outcome::ToolOutcome;

/// `schedule_wakeup` 发出的请求：设置或停止一个 `/loop`。`/goal` 的状态
/// 只能由用户通过 `/goal` 修改，模型不能经这个工具创建、改写或停止它。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WakeupRequest {
    pub delay_seconds: u64,
    pub prompt: Option<String>,
    pub reason: Option<String>,
    pub stop: bool,
}

/// `schedule_wakeup` 用来通知 TUI 事件循环的发送端。
pub type WakeupSink = tokio::sync::mpsc::UnboundedSender<WakeupRequest>;

#[derive(Deserialize)]
struct WakeupArgs {
    #[serde(default)]
    delay_seconds: Option<u64>,
    #[serde(default)]
    prompt: Option<String>,
    #[serde(default)]
    goal: Option<String>,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    stop: bool,
}

/// 执行一次 `schedule_wakeup` 工具调用：把规范化后的请求转发给 TUI
/// 事件循环。
#[must_use]
pub fn run_wakeup(sink: &WakeupSink, arguments: &str) -> ToolOutcome {
    let args: WakeupArgs = match parse_args(arguments) {
        Ok(args) => args,
        Err(err) => return ToolOutcome::error(err),
    };
    if args.goal.is_some() {
        return ToolOutcome::error(
            "goal updates are user-only: ask the user to run /goal; schedule_wakeup only drives /loop",
        );
    }
    let delay_seconds = if args.stop {
        0
    } else {
        args.delay_seconds.unwrap_or(60).clamp(60, 3600)
    };
    let req = WakeupRequest {
        delay_seconds,
        prompt: args.prompt.filter(|p| !p.trim().is_empty()),
        reason: args.reason.filter(|r| !r.trim().is_empty()),
        stop: args.stop,
    };
    let summary = if req.stop {
        "Loop stop requested.".to_string()
    } else {
        format!("Scheduled wakeup in {}s.", req.delay_seconds)
    };
    if sink.send(req).is_err() {
        return ToolOutcome::error("wakeup receiver is closed");
    }
    ToolOutcome::ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sink() -> (
        WakeupSink,
        tokio::sync::mpsc::UnboundedReceiver<WakeupRequest>,
    ) {
        tokio::sync::mpsc::unbounded_channel()
    }

    #[test]
    fn a_goal_update_is_refused_before_it_reaches_the_tui() {
        let (tx, mut rx) = sink();
        let outcome = run_wakeup(&tx, r#"{"goal":"rewrite the goal"}"#);
        assert!(!outcome.ok, "{}", outcome.output);
        assert!(outcome.output.contains("user-only"), "{}", outcome.output);
        assert!(rx.try_recv().is_err(), "nothing was sent");
    }

    #[test]
    fn a_delay_is_clamped_to_the_documented_range() {
        let (tx, mut rx) = sink();
        let _ = run_wakeup(&tx, r#"{"delay_seconds":1}"#);
        assert_eq!(rx.try_recv().unwrap().delay_seconds, 60);
        let _ = run_wakeup(&tx, r#"{"delay_seconds":99999}"#);
        assert_eq!(rx.try_recv().unwrap().delay_seconds, 3600);
    }

    #[test]
    fn a_stop_request_carries_no_delay_and_says_loop_only() {
        let (tx, mut rx) = sink();
        let outcome = run_wakeup(&tx, r#"{"stop":true}"#);
        assert!(outcome.ok, "{}", outcome.output);
        assert!(outcome.output.contains("Loop stop"), "{}", outcome.output);
        assert!(rx.try_recv().unwrap().stop);
    }
}
