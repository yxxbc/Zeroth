//! ask 门的后端半边（`docs/tools/ask.md`）：把一次 `askuserquestion` 调用变成
//! 模态框展示的 [`AskRequest`]，并让工具线程一直阻塞到用户作出决定——它是
//! `zeroth_providers::approval` 的姊妹模块，只不过处理的是提问而非权限。
//!
//! 除阻塞本身之外全是纯逻辑：解析和决议产出的所有文案都在 [`crate::ask`] 里，
//! 所以整条往返流程都能用普通线程做单测，不需要终端。

use tokio::sync::mpsc::UnboundedSender;

use crate::ask::{
    AskDecision, AskGate, AskRequest, answered_display, answered_result, chat_display, chat_result,
    declined_display, declined_result, parse_questions, timed_out_display, timed_out_result,
};
use crate::stream::CancelToken;
use zeroth_model::events::{StreamEvent, ToolErrorKind};
use zeroth_tools::{ToolCallRequest, ToolOutcome};

/// 回合在等待提问时被取消，此时记录的展示文本。该调用从未真正解决，事件又发往
/// 已被换掉的通道，所以它只会是一个格式正确的占位符（与 approval 接缝的
/// `CANCELLED_DISPLAY` 对应）。
const CANCELLED_DISPLAY: &str = "Interrupted by user";

/// 执行一次 `askuserquestion` 调用：解析问题、弹出模态框
/// （[`StreamEvent::AskUser`]），**阻塞当前线程**在门上等待用户决定（或回合被
/// 取消），再把决定映射为拆分后的 [`ToolOutcome`]——`output` 是单元格展示文本，
/// `context` 是给模型看的结果——由 `run_agent` 呈现为 `ToolAnswered`（已提交）或
/// `ToolRejected`（拒绝 / 转为聊天 / 超时；最后一种会告诉模型用户暂时不在，让它
/// 继续干活）。
///
/// 参数无法解析时按可恢复错误解决，不弹任何东西——模型读到消息后重试，和其它工具
/// 的参数失败一样。
#[must_use]
pub fn ask_user(
    gate: &AskGate,
    tx: &UnboundedSender<StreamEvent>,
    cancel: &CancelToken,
    call: &ToolCallRequest,
) -> ToolOutcome {
    let questions = match parse_questions(&call.arguments) {
        Ok(parsed) => parsed,
        Err(message) => return ToolOutcome::error(message),
    };
    let request = AskRequest {
        id: gate.next_id(),
        questions,
    };
    let _ = tx.send(StreamEvent::AskUser(request.clone()));
    let decision = gate.wait(&request.id, &|| cancel.is_cancelled());
    resolve(decision, &request)
}

/// 把一个等待结果翻译成工具结局。红色结局（拒绝、聊天、超时、取消）额外带上
/// 错误种类，供 rollout 区分。
fn resolve(decision: Option<AskDecision>, request: &AskRequest) -> ToolOutcome {
    let Some(decision) = decision else {
        // 收割等待线程的那次取消（Esc、`/clear`、退出）：回合正在拆除，这些文本
        // 只会落到一条已被放弃的通道上。
        return red(
            CANCELLED_DISPLAY.to_string(),
            declined_result(),
            ToolErrorKind::Interrupted,
        );
    };
    match decision {
        AskDecision::Submitted(answers) => {
            ToolOutcome::ok(answered_display(&answers)).with_context(answered_result(&answers))
        }
        // 用户以任一种方式拒绝了问题，rollout 都会记成一次拒绝
        // （docs/state/rollout-records.md）。
        AskDecision::Declined => red(
            declined_display(&request.questions),
            declined_result(),
            ToolErrorKind::Rejected,
        ),
        AskDecision::Chat => red(
            chat_display(&request.questions),
            chat_result(),
            ToolErrorKind::Rejected,
        ),
        // 用户离开、时间耗尽（docs/tools/ask.md）：什么都没提交所以是红色，同时
        // 告诉模型继续工作。
        AskDecision::TimedOut { answers, after } => red(
            timed_out_display(&request.questions, &answers, after),
            timed_out_result(&answers, after),
            ToolErrorKind::TimedOut,
        ),
    }
}

/// 组装一个红色结局：展示文本进 `output`，模型文本进 `context`。
fn red(output: String, context: String, kind: ToolErrorKind) -> ToolOutcome {
    ToolOutcome::error(output)
        .with_context(context)
        .with_error_kind(kind)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::sync::mpsc::UnboundedReceiver;

    use super::*;
    use crate::ask::AskAnswer;

    const VALID_ARGS: &str = r#"{"questions":[{
        "question":"Pick one?",
        "header":"Pick",
        "options":[
            {"label":"A","description":"first"},
            {"label":"B","description":"second"}
        ],
        "multiSelect":false
    }]}"#;

    fn call(args: &str) -> ToolCallRequest {
        ToolCallRequest {
            id: "c".to_string(),
            name: zeroth_tools::ASK_TOOL_NAME.to_string(),
            arguments: args.to_string(),
        }
    }

    /// 起一个后台线程跑 `ask_user`，返回其句柄。
    fn spawn_ask(
        gate: &AskGate,
        tx: &UnboundedSender<StreamEvent>,
        cancel: &CancelToken,
    ) -> std::thread::JoinHandle<ToolOutcome> {
        let (gate, tx, cancel) = (gate.clone(), tx.clone(), cancel.clone());
        std::thread::spawn(move || ask_user(&gate, &tx, &cancel, &call(VALID_ARGS)))
    }

    /// 等到模态框请求出现为止（测试线程与工作线程之间用轮询同步）。
    fn next_request(rx: &mut UnboundedReceiver<StreamEvent>) -> AskRequest {
        loop {
            if let Ok(StreamEvent::AskUser(request)) = rx.try_recv() {
                return request;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// 一条单题单选答案，方便各测试复用。
    fn pick(question: &str, label: &str) -> AskAnswer {
        AskAnswer {
            question: question.to_string(),
            labels: vec![label.to_string()],
            notes: None,
            preview: None,
        }
    }

    #[test]
    fn bad_arguments_resolve_recoverably_without_raising_the_modal() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let gate = AskGate::new();
        let outcome = ask_user(&gate, &tx, &CancelToken::new(), &call("not json"));
        assert!(!outcome.ok);
        assert!(outcome.output.contains("invalid tool arguments"));
        assert!(outcome.context.is_none(), "an argument error has one text");
        assert!(rx.try_recv().is_err(), "nothing was asked");
    }

    #[test]
    fn a_request_is_raised_and_the_submitted_answers_come_back_split() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let gate = AskGate::new();
        let cancel = CancelToken::new();
        let waiter = spawn_ask(&gate, &tx, &cancel);
        let request = next_request(&mut rx);
        assert_eq!(request.questions.len(), 1);
        gate.resolve(
            &request.id,
            AskDecision::Submitted(vec![pick("Pick one?", "A")]),
        );
        let outcome = waiter.join().unwrap();
        assert!(outcome.ok, "a submission is green");
        assert!(
            outcome.output.starts_with(crate::ask::ANSWERED_HEADLINE),
            "got {}",
            outcome.output
        );
        assert!(outcome.output.contains("· Pick one? → A"));
        let context = outcome.context.expect("the model reads the answers JSON");
        let value: serde_json::Value = serde_json::from_str(&context).unwrap();
        assert_eq!(value["answers"]["Pick one?"], "A");
    }

    #[test]
    fn a_decline_and_a_chat_resolve_red_with_their_stop_and_wait_results() {
        for (decision, headline, needle) in [
            (
                AskDecision::Declined,
                crate::ask::DECLINED_HEADLINE,
                "declined",
            ),
            (
                AskDecision::Chat,
                crate::ask::CHAT_HEADLINE,
                "Chat about this",
            ),
        ] {
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            let gate = AskGate::new();
            let cancel = CancelToken::new();
            let waiter = spawn_ask(&gate, &tx, &cancel);
            let request = next_request(&mut rx);
            gate.resolve(&request.id, decision);
            let outcome = waiter.join().unwrap();
            assert!(!outcome.ok, "nothing was answered");
            // 用户拒绝了问题（docs/state/rollout-records.md）。
            assert_eq!(
                outcome.error_kind,
                Some(zeroth_model::events::ToolErrorKind::Rejected)
            );
            assert!(
                outcome.output.starts_with(headline),
                "got {}",
                outcome.output
            );
            assert!(
                outcome.output.contains("· Pick one? (A / B)"),
                "the cell names what went unanswered: {}",
                outcome.output
            );
            let context = outcome.context.expect("the model reads the instruction");
            assert!(context.contains(needle), "got {context}");
        }
    }

    #[test]
    fn a_timeout_resolves_red_and_tells_the_model_to_keep_working() {
        // 没人及时回答（docs/tools/ask.md）：调用以超时单元格变红，模型读到的是
        // “继续工作”的指令；用户离开前给出的答案也会一并送达。
        for (answers, headline) in [
            (Vec::new(), crate::ask::TIMED_OUT_HEADLINE),
            (
                vec![pick("Pick one?", "B")],
                crate::ask::TIMED_OUT_PARTIAL_HEADLINE,
            ),
        ] {
            let partial = !answers.is_empty();
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            let gate = AskGate::new();
            let cancel = CancelToken::new();
            let waiter = spawn_ask(&gate, &tx, &cancel);
            let request = next_request(&mut rx);
            gate.resolve(
                &request.id,
                AskDecision::TimedOut {
                    answers,
                    after: Duration::from_secs(600),
                },
            );
            let outcome = waiter.join().unwrap();
            assert!(!outcome.ok, "nothing was submitted");
            assert_eq!(
                outcome.error_kind,
                Some(zeroth_model::events::ToolErrorKind::TimedOut)
            );
            assert!(
                outcome.output.starts_with(&format!("{headline} 10m")),
                "got {}",
                outcome.output
            );
            let row = if partial {
                "· Pick one? → B"
            } else {
                "· Pick one? (A / B)"
            };
            assert!(outcome.output.contains(row), "got {}", outcome.output);
            let context = outcome.context.expect("the model reads the instruction");
            assert!(context.contains("not available"), "got {context}");
            assert!(context.contains("Continue working with"), "got {context}");
            assert_eq!(context.contains(r#""Pick one?":"B""#), partial, "{context}");
        }
    }

    #[test]
    fn a_cancelled_turn_releases_the_waiting_call_without_answers() {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let gate = AskGate::new();
        let cancel = CancelToken::new();
        let waiter = spawn_ask(&gate, &tx, &cancel);
        std::thread::sleep(Duration::from_millis(30));
        cancel.cancel();
        let outcome = waiter.join().unwrap();
        assert!(!outcome.ok, "a reaped wait never counts as answered");
        assert_eq!(outcome.output, CANCELLED_DISPLAY);
    }
}
