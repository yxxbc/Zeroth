//! Backend side of the ask gate (see `docs/tools/ask.md`). A call to
//! `askuserquestion` is turned into the [`AskRequest`] a modal renders, and the
//! calling tool thread parks on the gate until the user decides. It mirrors
//! `zeroth_providers::approval`, except the thing being settled is a question
//! rather than a permission.
//!
//! Only the parking is impure. Questions are parsed, and every sentence the
//! decision turns into, in [`crate::ask`]; so tests can drive the full round
//! trip on an ordinary thread with no terminal attached.

use tokio::sync::mpsc::UnboundedSender;

use crate::ask::{
    AskDecision, AskGate, AskRequest, answered_display, answered_result, chat_display, chat_result,
    declined_display, declined_result, parse_questions, timed_out_display, timed_out_result,
};
use crate::stream::CancelToken;
use zeroth_model::events::{StreamEvent, ToolErrorKind};
use zeroth_tools::{ToolCallRequest, ToolOutcome};

/// Placeholder shown when a turn is torn down while a question waits. The call
/// was never settled, and the event channel it would have written to has already
/// been replaced, so nobody reads this except as a well-shaped stand-in (the
/// same role `CANCELLED_DISPLAY` plays on the approval path).
const CANCELLED_DISPLAY: &str = "Interrupted by user";

/// Carry out one `askuserquestion` call. The arguments are parsed, the modal is
/// announced with [`StreamEvent::AskUser`], and this thread waits on the gate
/// for the user's answer — or for cancellation of the turn. The wait result is
/// then split into a [`ToolOutcome`]: `output` holds the cell text, `context`
/// the text the model reads. `run_agent` reports that as `ToolAnswered` when
/// answers came back, or as `ToolRejected` for a decline, a switch to chat, or a
/// timeout (the last tells the model the user stepped away and should keep
/// working).
///
/// Arguments that do not parse settle as a recoverable error with no modal —
/// exactly like any other tool whose arguments are malformed, the model gets a
/// message and tries again.
#[must_use = "the outcome carries the user's answer"]
pub fn ask_user(
    gate: &AskGate,
    tx: &UnboundedSender<StreamEvent>,
    cancel: &CancelToken,
    call: &ToolCallRequest,
) -> ToolOutcome {
    let parsed = parse_questions(&call.arguments);
    let questions = match parsed {
        Ok(parsed) => parsed,
        Err(message) => return ToolOutcome::error(message),
    };
    let id = gate.next_id();
    let request = AskRequest { id, questions };
    let _ = tx.send(StreamEvent::AskUser(request.clone()));
    let decision = gate.wait(&request.id, &|| cancel.is_cancelled());
    resolve(decision, &request)
}

/// Translate the gate's answer (or lack of one) into the tool's outcome.
/// Declines, chat, timeouts and cancellation are all failures, each carrying the
/// error kind the rollout needs for its records.
fn resolve(decision: Option<AskDecision>, request: &AskRequest) -> ToolOutcome {
    let Some(decision) = decision else {
        // Cancellation reaped the thread (Esc, `/clear`, quit): the turn is
        // going away, and these strings only land on a channel already dropped.
        return failure(
            CANCELLED_DISPLAY.to_string(),
            declined_result(),
            ToolErrorKind::Interrupted,
        );
    };
    match decision {
        AskDecision::Submitted(answers) => {
            ToolOutcome::ok(answered_display(&answers)).with_context(answered_result(&answers))
        }
        // Either way of turning a question down counts as a rejection in the
        // rollout (docs/state/rollout-records.md).
        AskDecision::Declined => failure(
            declined_display(&request.questions),
            declined_result(),
            ToolErrorKind::Rejected,
        ),
        AskDecision::Chat => failure(
            chat_display(&request.questions),
            chat_result(),
            ToolErrorKind::Rejected,
        ),
        // The clock ran out with the user away (docs/tools/ask.md). Nothing was
        // submitted, so the call is red, but the model is told to keep going.
        AskDecision::TimedOut { answers, after } => failure(
            timed_out_display(&request.questions, &answers, after),
            timed_out_result(&answers, after),
            ToolErrorKind::TimedOut,
        ),
    }
}

/// Build a failed outcome: `output` is the cell, `context` is what the model
/// reads, and `kind` labels the failure.
fn failure(cell: String, model_text: String, kind: ToolErrorKind) -> ToolOutcome {
    ToolOutcome::error(cell)
        .with_context(model_text)
        .with_error_kind(kind)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::sync::mpsc::UnboundedReceiver;

    use super::*;
    use crate::ask::AskAnswer;

    const VALID_ARGS: &str = concat!(
        r#"{"questions":[{"#,
        r#""question":"Pick one?","header":"Pick","#,
        r#""options":[{"label":"A","description":"first"},"#,
        r#"{"label":"B","description":"second"}],"#,
        r#""multiSelect":false}]}"#
    );

    fn call(args: &str) -> ToolCallRequest {
        ToolCallRequest {
            id: "c".to_string(),
            name: zeroth_tools::ASK_TOOL_NAME.to_string(),
            arguments: args.to_string(),
        }
    }

    /// Run `ask_user` on a background thread and hand back its join handle.
    fn spawn_ask(
        gate: &AskGate,
        tx: &UnboundedSender<StreamEvent>,
        cancel: &CancelToken,
    ) -> std::thread::JoinHandle<ToolOutcome> {
        let (gate, tx, cancel) = (gate.clone(), tx.clone(), cancel.clone());
        std::thread::spawn(move || ask_user(&gate, &tx, &cancel, &call(VALID_ARGS)))
    }

    /// Poll until the worker has announced its modal request; the test thread
    /// and the worker share nothing but this channel.
    fn next_request(rx: &mut UnboundedReceiver<StreamEvent>) -> AskRequest {
        loop {
            if let Ok(StreamEvent::AskUser(request)) = rx.try_recv() {
                return request;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// One single-select answer, for tests that need a filled-in reply.
    fn pick(question: &str, label: &str) -> AskAnswer {
        AskAnswer {
            question: question.to_string(),
            labels: vec![label.to_string()],
            notes: None,
            preview: None,
        }
    }

    /// Submit `args` to a fresh gate and give back the outcome plus the event
    /// receiver, for tests that inspect only what was (or was not) announced.
    fn ask_now(args: &str) -> (ToolOutcome, UnboundedReceiver<StreamEvent>) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let outcome = ask_user(&AskGate::new(), &tx, &CancelToken::new(), &call(args));
        (outcome, rx)
    }

    /// The outcome's one-line summary opens with `headline`.
    #[track_caller]
    fn assert_leads_with(output: &str, headline: &str) {
        assert!(output.starts_with(headline), "got {output}");
    }

    /// The instruction handed back to the model mentions `needle`.
    #[track_caller]
    fn assert_mentions(context: &str, needle: &str) {
        assert!(context.contains(needle), "got {context}");
    }

    #[test]
    fn bad_arguments_resolve_recoverably_without_raising_the_modal() {
        let (outcome, mut events) = ask_now("not json");
        assert!(!outcome.ok);
        assert!(outcome.output.contains("invalid tool arguments"));
        assert!(events.try_recv().is_err(), "nothing was asked");
        assert!(outcome.context.is_none(), "an argument error has one text");
    }

    #[test]
    fn a_request_is_raised_and_the_submitted_answers_come_back_split() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let gate = AskGate::new();
        let waiter = spawn_ask(&gate, &tx, &CancelToken::new());
        let request = next_request(&mut rx);
        assert_eq!(request.questions.len(), 1);
        gate.resolve(
            &request.id,
            AskDecision::Submitted(vec![pick("Pick one?", "A")]),
        );
        let outcome = waiter.join().unwrap();
        assert!(outcome.ok, "a submission is green");
        assert!(outcome.output.contains("· Pick one? → A"));
        assert!(
            outcome.output.starts_with(crate::ask::ANSWERED_HEADLINE),
            "got {}",
            outcome.output
        );
        let context = outcome.context.expect("the model reads the answers JSON");
        let value: serde_json::Value = serde_json::from_str(&context).unwrap();
        assert_eq!(value["answers"]["Pick one?"].as_str(), Some("A"));
    }

    #[test]
    fn a_decline_and_a_chat_resolve_red_with_their_stop_and_wait_results() {
        let cases: [(AskDecision, &str, &str); 2] = [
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
        ];
        for (decision, headline, needle) in cases {
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            let gate = AskGate::new();
            let waiter = spawn_ask(&gate, &tx, &CancelToken::new());
            let request = next_request(&mut rx);
            gate.resolve(&request.id, decision);
            let outcome = waiter.join().unwrap();
            assert!(!outcome.ok, "nothing was answered");
            assert!(
                outcome.output.contains("· Pick one? (A / B)"),
                "the cell names what went unanswered: {}",
                outcome.output
            );
            assert_leads_with(&outcome.output, headline);
            // Turning the question down is a rejection in the rollout
            // (docs/state/rollout-records.md).
            assert_eq!(
                outcome.error_kind,
                Some(zeroth_model::events::ToolErrorKind::Rejected)
            );
            let context = outcome.context.expect("the model reads the instruction");
            assert_mentions(&context, needle);
        }
    }

    #[test]
    fn a_timeout_resolves_red_and_tells_the_model_to_keep_working() {
        // No answer arrived in time (docs/tools/ask.md): the call goes red with
        // the timeout cell, while the model is told to continue — and any
        // answers given before the user left ride along.
        let cases = [
            (Vec::new(), crate::ask::TIMED_OUT_HEADLINE),
            (
                vec![pick("Pick one?", "B")],
                crate::ask::TIMED_OUT_PARTIAL_HEADLINE,
            ),
        ];
        for (answers, headline) in cases {
            let partial = !answers.is_empty();
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            let gate = AskGate::new();
            let waiter = spawn_ask(&gate, &tx, &CancelToken::new());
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
            let kind = outcome.error_kind;
            assert_eq!(kind, Some(zeroth_model::events::ToolErrorKind::TimedOut));
            let row = format!("· Pick one? {}", if partial { "→ B" } else { "(A / B)" });
            assert!(outcome.output.contains(&row), "got {}", outcome.output);
            assert_leads_with(&outcome.output, &format!("{headline} 10m"));
            let context = outcome.context.expect("the model reads the instruction");
            assert!(context.contains("not available"), "got {context}");
            assert_eq!(context.contains(r#""Pick one?":"B""#), partial, "{context}");
            assert!(context.contains("Continue working with"), "got {context}");
        }
    }

    #[test]
    fn a_cancelled_turn_releases_the_waiting_call_without_answers() {
        let (tx, _keep_open) = tokio::sync::mpsc::unbounded_channel();
        let gate = AskGate::new();
        let cancel = CancelToken::new();
        let waiter = spawn_ask(&gate, &tx, &cancel);
        std::thread::sleep(Duration::from_millis(30));
        cancel.cancel();
        let outcome = waiter.join().unwrap();
        assert_eq!(outcome.output, CANCELLED_DISPLAY);
        assert!(!outcome.ok, "a reaped wait never counts as answered");
    }
}
