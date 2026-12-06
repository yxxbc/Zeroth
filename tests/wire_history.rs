//! End-to-end check of the retained wire prefix (see `docs/providers/prompt-caching.md`,
//! the section on keeping the conversation prefix stable).
//!
//! Each case runs a real [`LlmBackend`] against a loopback stand-in, feeds the
//! resulting events into [`App`] the same way the boundary does, then inspects
//! the request the following turn actually put on the wire. The provider has to
//! recognise its own tool-call id and the exact text of the round — not the
//! `call_0` placeholder nor the trimmed segment reconstructed from display
//! history. The two wires differ at one point: Chat Completions strips leading
//! whitespace from a reply before anyone sees it, while Responses passes the
//! text through untouched.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

use zeroth::app::{App, HistoryItem};
use zeroth::context::{ContextMessage, ContextRole, context_messages};
use zeroth::llm::agent::{CUT_OFF_LABEL, CUT_OFF_NOTE, EMPTY_REPLY_LABEL, EMPTY_REPLY_NOTE};
use zeroth::llm::hooks::{HookSink, PromptVerdict};
use zeroth::llm::{LlmBackend, ModelConfig, WireApi};
use zeroth::stream::{CancelToken, ReplySource, StreamEvent};

/// Every tool round below reads this path, and its encoded form is what the
/// history record is expected to carry verbatim.
const TOOL_ARGS: &str = r#"{"path":"/nonexistent/zeroth-wire-history"}"#;

/// Turn a list of SSE payloads into the body of an `text/event-stream`
/// response; each payload gets one `data:` frame.
fn sse(payloads: &[&str]) -> String {
    payloads
        .iter()
        .map(|payload| format!("data: {payload}\n\n"))
        .collect()
}

/// Chat Completions: the model emits a blank line, then one read call.
fn chat_tool_round() -> String {
    sse(&[
        r#"{"choices":[{"delta":{"content":"\n\n"}}]}"#,
        r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_from_the_provider","type":"function","function":{"name":"read","arguments":"{\"path\":\"/nonexistent/zeroth-wire-history\"}"}}]}}]}"#,
        r#"{"choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
        "[DONE]",
    ])
}

/// Chat Completions: one assistant message carrying two parallel reads.
fn chat_batch_round() -> String {
    sse(&[
        r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_provider_a","type":"function","function":{"name":"read","arguments":"{\"path\":\"/nonexistent/zeroth-a\"}"}}]}}]}"#,
        r#"{"choices":[{"delta":{"tool_calls":[{"index":1,"id":"call_provider_b","type":"function","function":{"name":"read","arguments":"{\"path\":\"/nonexistent/zeroth-b\"}"}}]}}]}"#,
        r#"{"choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
        "[DONE]",
    ])
}

/// Chat Completions: reasoning, no reply and no call, finished by the provider.
fn chat_reasoning_only_round() -> String {
    sse(&[
        r#"{"choices":[{"delta":{"reasoning_content":"Let me look at the model first."}}]}"#,
        r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#,
        "[DONE]",
    ])
}

/// Chat Completions: the provider hits its output cap mid-sentence.
fn chat_cut_off_round() -> String {
    sse(&[
        r#"{"choices":[{"delta":{"content":"The first step is"}}]}"#,
        r#"{"choices":[{"delta":{},"finish_reason":"length"}]}"#,
        "[DONE]",
    ])
}

/// Chat Completions: plain text that closes the turn.
fn chat_text_round() -> String {
    sse(&[
        r#"{"choices":[{"delta":{"content":"done"}}]}"#,
        r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#,
        "[DONE]",
    ])
}

/// The tool round again, this time on the Responses wire
/// (`docs/providers/chatgpt.md`): the blank lead is an output-text delta and
/// the call arrives complete on a finished item.
fn responses_tool_round() -> String {
    sse(&[
        r#"{"type":"response.output_text.delta","delta":"\n\n"}"#,
        r#"{"type":"response.output_item.done","item":{"type":"function_call","id":"fc_1","call_id":"call_from_the_provider","name":"read","arguments":"{\"path\":\"/nonexistent/zeroth-wire-history\"}"}}"#,
        r#"{"type":"response.completed","response":{"status":"completed","usage":{"input_tokens":10,"output_tokens":5,"total_tokens":15}}}"#,
    ])
}

/// Responses wire: plain text that closes the turn.
fn responses_text_round() -> String {
    sse(&[
        r#"{"type":"response.output_text.delta","delta":"done"}"#,
        r#"{"type":"response.completed","response":{"status":"completed","usage":{"input_tokens":12,"output_tokens":1,"total_tokens":13}}}"#,
    ])
}

/// A loopback stand-in. It reads one request per canned body, records the
/// JSON, and answers with that body as an event stream. Returns its base URL
/// and the shared request log.
fn mock_provider(bodies: Vec<String>) -> (String, Arc<Mutex<Vec<serde_json::Value>>>) {
    let socket = TcpListener::bind("127.0.0.1:0").expect("a free loopback port");
    let endpoint = format!(
        "http://{}/v1",
        socket.local_addr().expect("the socket's address")
    );
    let log = Arc::new(Mutex::new(Vec::new()));
    let recorder = Arc::clone(&log);
    std::thread::spawn(move || {
        for body in bodies {
            let (mut conn, _) = socket.accept().expect("an incoming connection");
            let request = capture_http_body(&mut conn);
            recorder.lock().expect("the request log").push(request);
            let head = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            conn.write_all(head.as_bytes())
                .and_then(|()| conn.write_all(body.as_bytes()))
                .expect("the response is written");
            conn.flush().expect("the response is flushed");
        }
    });
    (endpoint, log)
}

/// Read a single HTTP request from `conn` and parse its JSON body: first the
/// header block, then exactly `content-length` bytes.
fn capture_http_body(conn: &mut TcpStream) -> serde_json::Value {
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    let body_start = loop {
        let got = conn.read(&mut buf).expect("bytes from the client");
        assert!(got > 0, "the connection closed inside the headers");
        raw.extend_from_slice(&buf[..got]);
        if let Some(at) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break at + 4;
        }
    };
    let header_text = String::from_utf8_lossy(&raw[..body_start]).to_ascii_lowercase();
    let declared: usize = header_text
        .lines()
        .find_map(|line| line.strip_prefix("content-length:"))
        .and_then(|value| value.trim().parse().ok())
        .expect("a content-length header");
    while raw.len() < body_start + declared {
        let got = conn.read(&mut buf).expect("body bytes");
        assert!(got > 0, "the connection closed inside the body");
        raw.extend_from_slice(&buf[..got]);
    }
    serde_json::from_slice(&raw[body_start..body_start + declared]).expect("a JSON request body")
}

/// Drive one turn: the backend runs over the context derived from the app and
/// we collect events through the terminal marker.
fn run_turn(backend: &LlmBackend, text: &str, context: Vec<ContextMessage>) -> Vec<StreamEvent> {
    let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
    let worker = backend.spawn(
        text.to_string(),
        vec![],
        context,
        sender,
        CancelToken::new(),
    );
    let mut collected = Vec::new();
    while let Some(event) = receiver.blocking_recv() {
        let done = matches!(
            event,
            StreamEvent::StreamDone | StreamEvent::Error(_) | StreamEvent::PromptBlocked { .. }
        );
        collected.push(event);
        if done {
            break;
        }
    }
    worker.join().expect("the backend worker joins");
    collected
}

/// Apply events the way `tui::stream` applies a tool turn: text before a call
/// becomes its own segment (whitespace-only text records nothing), the batch
/// is announced, each call resolves to a history record keeping the model's
/// verbatim arguments, the closing reply lands on `StreamDone`, and announced
/// call ids are opened before their cells.
fn apply_events(app: &mut App, events: Vec<StreamEvent>) {
    for event in events {
        match event {
            StreamEvent::Chunk(text) => app.push_chunk(&text),
            StreamEvent::RoundCalls(ids) => app.open_round(ids),
            StreamEvent::ToolBatch(cells) => app.start_tool_batch(&cells),
            StreamEvent::ToolStart {
                call_id,
                name,
                args,
                arguments,
                ..
            } => {
                app.flush_streaming_segment();
                // Resolve by wire id, mirroring `tui::stream`: with a parallel
                // batch every cell is already queued, so the id-less form
                // would always hit the queue front and could give one call
                // another call's arguments.
                app.start_tool_for(call_id.as_deref(), &name, &args, arguments.as_deref());
            }
            StreamEvent::ToolEnd {
                call_id,
                output,
                ok,
                ..
            } => {
                app.end_tool_for(call_id.as_deref(), &output, ok);
            }
            StreamEvent::ToolAnswered {
                call_id,
                display,
                result,
                ..
            } => {
                app.answer_tool_for(call_id.as_deref(), &display, &result);
            }
            StreamEvent::ToolRejected {
                call_id,
                display,
                result,
                ..
            } => {
                app.reject_tool_for(call_id.as_deref(), &display, &result);
            }
            StreamEvent::HookNote {
                label,
                text,
                report,
            } => {
                app.flush_streaming_segment();
                app.record_hook_note(&label, &text, report);
            }
            StreamEvent::StreamDone => {
                app.finish_stream();
                app.end_turn(0);
            }
            StreamEvent::Error(reason) => panic!("backend error: {reason}"),
            _ => {}
        }
    }
}

/// A backend on `wire` aimed at the stand-in at `base`. Tools are enabled and
/// retries are off: a stand-in that misbehaves should fail loudly instead of
/// backing off.
fn backend_for(wire: WireApi, base: &str) -> LlmBackend {
    let mut config = ModelConfig::fallback();
    config.api_base = base.to_string();
    config.api_key = Some("stand-in".to_string());
    config.wire_api = wire;
    LlmBackend::configure(config, Some("be terse".to_string()), true).with_max_retries(0)
}

/// Refuses exactly one prompt through the `UserPromptSubmit` hook
/// (`docs/tools/hooks.md`).
#[derive(Debug)]
struct RefusePrompt(&'static str);

impl HookSink for RefusePrompt {
    fn user_prompt_submit(&self, prompt: &str, _cancel: &CancelToken) -> PromptVerdict {
        PromptVerdict {
            blocked: (prompt == self.0).then(|| "not now".to_string()),
            ..PromptVerdict::default()
        }
    }
}

/// Run two human turns on `wire` — a tool round plus reply, then a reply — and
/// return the request that closed the first turn together with the one that
/// opened the second.
fn two_round_trip(wire: WireApi, bodies: Vec<String>) -> (serde_json::Value, serde_json::Value) {
    let (base, log) = mock_provider(bodies);
    let backend = backend_for(wire, &base);
    let mut app = App::new();

    app.record_user_message("look at the file");
    app.begin_stream();
    let events = run_turn(
        &backend,
        "look at the file",
        context_messages(&app.conversation.history),
    );
    apply_events(&mut app, events);
    assert!(
        matches!(
            &app.conversation.history[1],
            HistoryItem::Tool(tool) if tool.arguments.as_deref() == Some(TOOL_ARGS)
        ),
        "the record keeps the call arguments verbatim: {:?}",
        app.conversation.history
    );
    let recorded = app
        .conversation
        .history
        .iter()
        .filter(|entry| !matches!(entry, HistoryItem::Summary(_)))
        .count();
    assert_eq!(
        recorded, 3,
        "prompt, call and reply; the blank lead adds no segment: {:?}",
        app.conversation.history
    );

    app.record_user_message("and now?");
    app.begin_stream();
    let events = run_turn(
        &backend,
        "and now?",
        context_messages(&app.conversation.history),
    );
    apply_events(&mut app, events);

    let log = log.lock().expect("the request log");
    assert_eq!(
        log.len(),
        3,
        "two rounds in the first turn, one in the second"
    );
    (log[1].clone(), log[2].clone())
}

#[test]
fn chat_completions_resends_the_prefix_the_provider_emitted() {
    let (first_close, second_open) = two_round_trip(
        WireApi::Chat,
        vec![chat_tool_round(), chat_text_round(), chat_text_round()],
    );
    // The second round of turn one is what the provider remembers: its own
    // call id with empty content, because this wire trims the opening
    // whitespace before the app or the echo can observe it.
    let echo = first_close["messages"]
        .as_array()
        .expect("a messages array");
    assert_eq!(echo[2]["tool_calls"][0]["id"], "call_from_the_provider");
    assert_eq!(echo[2]["content"], "");
    assert_eq!(echo[3]["role"], "tool");

    let replay = second_open["messages"]
        .as_array()
        .expect("a messages array");
    assert_eq!(
        replay.len(),
        6,
        "system, prompt, call, result, reply, new prompt: {second_open}"
    );
    assert_eq!(
        replay[2], echo[2],
        "the provider's call survives byte for byte"
    );
    assert_eq!(replay[3], echo[3], "and so does its result");
    assert_eq!(replay[4]["content"], "done");
    assert_eq!(replay[5]["content"], "and now?");
}

#[test]
fn responses_resends_the_prefix_the_provider_emitted() {
    let (first_close, second_open) = two_round_trip(
        WireApi::Responses,
        vec![
            responses_tool_round(),
            responses_text_round(),
            responses_text_round(),
        ],
    );
    // On this wire the blank lead is passed through raw: the echo has it as
    // an assistant message before the call, whereas the app — which records
    // no whitespace-only segment — replays only the call. It is still the
    // provider's copy of the round that should be reused.
    let echo = first_close["input"].as_array().expect("an input array");
    assert_eq!(echo[1]["role"], "assistant");
    assert_eq!(echo[1]["content"][0]["text"], "\n\n");
    assert_eq!(echo[2]["type"], "function_call");
    assert_eq!(echo[2]["call_id"], "call_from_the_provider");
    assert_eq!(echo[3]["type"], "function_call_output");

    let replay = second_open["input"].as_array().expect("an input array");
    assert_eq!(
        replay.len(),
        6,
        "prompt, blank lead, call, result, reply, new prompt: {second_open}"
    );
    assert_eq!(
        &replay[..4],
        &echo[..4],
        "the provider's prefix survives byte for byte"
    );
    assert_eq!(replay[4]["content"][0]["text"], "done");
    assert_eq!(replay[5]["content"][0]["text"], "and now?");
}

/// Pick the continuation note a turn carried, identified by its label.
fn continuation_note(events: &[StreamEvent]) -> Option<(String, String)> {
    events.iter().find_map(|event| match event {
        StreamEvent::HookNote { label, text, .. } => Some((label.clone(), text.clone())),
        _ => None,
    })
}

#[test]
fn an_empty_reply_is_continued_and_that_prompt_is_replayed() {
    // The reported bug (docs/architecture/unfinished-replies.md): the round
    // brings back reasoning and nothing else. The turn must not end there —
    // the next request carries a continuation prompt, and the reply after it
    // ends the turn. Because that prompt is recorded, the following human
    // turn can send the conversation exactly as the provider saw it.
    let (base, log) = mock_provider(vec![
        chat_reasoning_only_round(),
        chat_text_round(),
        chat_text_round(),
    ]);
    let backend = backend_for(WireApi::Chat, &base);
    let mut app = App::new();

    app.record_user_message("what is wrong with the model?");
    app.begin_stream();
    let events = run_turn(
        &backend,
        "what is wrong with the model?",
        context_messages(&app.conversation.history),
    );
    assert_eq!(
        continuation_note(&events),
        Some((EMPTY_REPLY_LABEL.to_string(), EMPTY_REPLY_NOTE.to_string())),
        "an empty round earns a continuation: {events:?}"
    );
    assert!(
        matches!(events.last(), Some(StreamEvent::StreamDone)),
        "the reply to that prompt closes the turn: {events:?}"
    );
    apply_events(&mut app, events);

    let follow_up = log.lock().expect("the request log")[1].clone();
    let sent = follow_up["messages"].as_array().expect("a messages array");
    assert_eq!(
        sent.len(),
        3,
        "system, question, prompt — the empty reply contributes nothing: {follow_up}"
    );
    assert_eq!(sent[1]["content"], "what is wrong with the model?");
    assert_eq!(sent[2]["role"], "user");
    assert_eq!(sent[2]["content"], EMPTY_REPLY_NOTE);

    app.record_user_message("and now?");
    app.begin_stream();
    let events = run_turn(
        &backend,
        "and now?",
        context_messages(&app.conversation.history),
    );
    apply_events(&mut app, events);
    let last = log.lock().expect("the request log")[2].clone();
    let replay = last["messages"].as_array().expect("a messages array");
    // The records fold the question and the continuation prompt into a single
    // user entry; the retained prefix preserves the provider's two.
    assert_eq!(
        &replay[..3],
        &sent[..3],
        "the prompt reappears where the provider saw it, byte for byte: {last}"
    );
    assert_eq!(replay[3]["content"], "done");
    assert_eq!(replay[4]["content"], "and now?");
}

#[test]
fn a_cut_off_reply_replays_from_records_after_a_backend_rebuild() {
    // Keep what was said before the cap and append the prompt. The second
    // human turn uses a rebuilt backend — no retained request, as after a
    // `/model` switch or `/resume` — so the records alone must reproduce the
    // request the provider saw (docs/architecture/unfinished-replies.md).
    let (base, log) = mock_provider(vec![
        chat_cut_off_round(),
        chat_text_round(),
        chat_text_round(),
    ]);
    let original = backend_for(WireApi::Chat, &base);
    let mut app = App::new();

    app.record_user_message("walk me through it");
    app.begin_stream();
    let events = run_turn(
        &original,
        "walk me through it",
        context_messages(&app.conversation.history),
    );
    assert_eq!(
        continuation_note(&events),
        Some((CUT_OFF_LABEL.to_string(), CUT_OFF_NOTE.to_string())),
        "a capped round earns a continuation: {events:?}"
    );
    assert!(
        matches!(events.last(), Some(StreamEvent::StreamDone)),
        "{events:?}"
    );
    apply_events(&mut app, events);

    let follow_up = log.lock().expect("the request log")[1].clone();
    let sent = follow_up["messages"].as_array().expect("a messages array");
    assert_eq!(
        sent.len(),
        4,
        "system, question, partial text, prompt: {follow_up}"
    );
    assert_eq!(sent[2]["role"], "assistant");
    assert_eq!(sent[2]["content"], "The first step is");
    assert_eq!(sent[3]["role"], "user");
    assert_eq!(sent[3]["content"], CUT_OFF_NOTE);

    let rebuilt = backend_for(WireApi::Chat, &base);
    app.record_user_message("and now?");
    app.begin_stream();
    let events = run_turn(
        &rebuilt,
        "and now?",
        context_messages(&app.conversation.history),
    );
    apply_events(&mut app, events);
    let last = log.lock().expect("the request log")[2].clone();
    let replay = last["messages"].as_array().expect("a messages array");
    assert_eq!(
        &replay[..4],
        &sent[..4],
        "the capped reply and the prompt survive byte for byte: {last}"
    );
    assert_eq!(replay[4]["content"], "done");
    assert_eq!(replay[5]["content"], "and now?");
}

#[test]
fn a_rebuilt_backend_still_sends_the_providers_parallel_batch() {
    // Nothing is retained here: the second turn runs on a fresh backend,
    // what a `/model` switch, a settings rebuild or a `/resume` leaves, yet
    // the first turn's parallel batch must still go out as the provider saw
    // it — a single assistant message, both calls, the provider's ids. The
    // records carry that identity, so the derived context alone reproduces
    // the wire (docs/providers/prompt-caching.md).
    let (base, log) = mock_provider(vec![
        chat_batch_round(),
        chat_text_round(),
        chat_text_round(),
    ]);
    let original = backend_for(WireApi::Chat, &base);
    let mut app = App::new();

    app.record_user_message("read both");
    app.begin_stream();
    let events = run_turn(
        &original,
        "read both",
        context_messages(&app.conversation.history),
    );
    apply_events(&mut app, events);
    let follow_up = log.lock().expect("the request log")[1].clone();
    let calls = follow_up["messages"][2]["tool_calls"]
        .as_array()
        .expect("the batch occupies one assistant message");
    assert_eq!(calls.len(), 2, "{follow_up}");
    assert_eq!(calls[0]["id"], "call_provider_a");
    assert_eq!(calls[1]["id"], "call_provider_b");

    let rebuilt = backend_for(WireApi::Chat, &base);
    app.record_user_message("and now?");
    app.begin_stream();
    let events = run_turn(
        &rebuilt,
        "and now?",
        context_messages(&app.conversation.history),
    );
    apply_events(&mut app, events);
    let last = log.lock().expect("the request log")[2].clone();
    let replay = last["messages"].as_array().expect("a messages array");
    assert_eq!(
        replay.len(),
        7,
        "system, prompt, batch, two results, reply, new prompt: {last}"
    );
    assert_eq!(replay[2], follow_up["messages"][2], "the batch, verbatim");
    assert_eq!(replay[3], follow_up["messages"][3], "the first result");
    assert_eq!(replay[4], follow_up["messages"][4], "the second result");
    assert_eq!(replay[5]["content"], "done");
}

#[test]
fn a_blocked_prompt_preserves_the_retained_prefix() {
    // The Responses wire echoes the model's blank lead as a message item that
    // the records cannot rebuild, so only the retained prefix can restore it.
    // A `UserPromptSubmit` block ends a turn before any request leaves; it
    // must not consume that prefix, otherwise the next real turn sends a
    // different conversation (docs/providers/prompt-caching.md).
    let (base, log) = mock_provider(vec![
        responses_tool_round(),
        responses_text_round(),
        responses_text_round(),
    ]);
    let backend =
        backend_for(WireApi::Responses, &base).with_hooks(Arc::new(RefusePrompt("not yet")));
    let mut app = App::new();

    app.record_user_message("look at the file");
    app.begin_stream();
    let events = run_turn(
        &backend,
        "look at the file",
        context_messages(&app.conversation.history),
    );
    apply_events(&mut app, events);
    let first = log.lock().expect("the request log")[1].clone();
    assert_eq!(first["input"][1]["content"][0]["text"], "\n\n");

    // The blocked submission: the boundary rolls it back out of history, so
    // its prompt exists only inside this one context.
    let mut with_blocked = context_messages(&app.conversation.history);
    with_blocked.push(ContextMessage::new(ContextRole::User, "not yet"));
    let events = run_turn(&backend, "not yet", with_blocked);
    assert!(
        matches!(events.last(), Some(StreamEvent::PromptBlocked { .. })),
        "{events:?}"
    );
    assert_eq!(
        log.lock().expect("the request log").len(),
        2,
        "a blocked prompt sends no request"
    );

    app.record_user_message("and now?");
    app.begin_stream();
    let events = run_turn(
        &backend,
        "and now?",
        context_messages(&app.conversation.history),
    );
    apply_events(&mut app, events);
    let last = log.lock().expect("the request log")[2].clone();
    let replay = last["input"].as_array().expect("an input array");
    let prefix = first["input"].as_array().expect("an input array");
    assert_eq!(
        &replay[..4],
        &prefix[..4],
        "the provider's prefix outlives the block"
    );
}
