//! 集成测试：真实后端上的 `--max-turns` 预算。这里让一个带 [`RoundBudget`]
//! 的 [`LlmBackend`] 对着回环地址上的替身提供方跑，并数真正发出去的请求。
//!
//! 预算在请求发出之前检查，所以超出上限的那一轮回复永远到不了提供方——
//! 这一轮以预算自己的消息收尾。

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use zeroth::llm::agent::RoundBudget;
use zeroth::llm::{LlmBackend, ModelConfig};
use zeroth::stream::{CancelToken, ReplySource, StreamEvent};

/// 一轮“模型去读一个不存在的文件”——只有一次调用，所以这一轮得再发一个
/// 请求才能收尾。
const TOOL_ROUND: &str = concat!(
    r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","type":"function","#,
    r#""function":{"name":"read","arguments":"{\"path\":\"/nonexistent/zeroth-round-budget\"}"}}]}}]}"#,
    "\n\n",
    r#"data: {"choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
    "\n\n",
    "data: [DONE]\n\n",
);

/// 一轮直接给出答案、结束本轮的回复。
const TEXT_ROUND: &str = concat!(
    r#"data: {"choices":[{"delta":{"content":"done"}}]}"#,
    "\n\n",
    r#"data: {"choices":[{"delta":{},"finish_reason":"stop"}]}"#,
    "\n\n",
    "data: [DONE]\n\n",
);

/// 回环上的替身提供方：每个请求依次回 `rounds` 里的下一轮，用完之后一直重
/// 复最后一轮；同时数它服务了多少个请求。
fn stand_in(rounds: &'static [&'static str]) -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a loopback port");
    let addr = listener.local_addr().expect("an address");
    let served = Arc::new(AtomicUsize::new(0));
    let tally = Arc::clone(&served);

    std::thread::spawn(move || {
        let final_round = rounds.len() - 1;
        for (n, incoming) in listener.incoming().enumerate() {
            let Ok(mut stream) = incoming else { return };
            read_request(&mut stream);
            tally.fetch_add(1, Ordering::SeqCst);
            let _ = stream.write_all(&sse_reply(rounds[n.min(final_round)]));
            let _ = stream.flush();
        }
    });

    (format!("http://{addr}/v1"), served)
}

/// 一条完整的 SSE 响应：固定头部加上 `body` 本身。
fn sse_reply(body: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

/// 从 `stream` 上读走一个请求：先头部，再按 `content-length` 读满正文。
fn read_request(stream: &mut TcpStream) {
    let mut buf = [0u8; 4096];
    let mut seen: Vec<u8> = Vec::new();

    // 头部以空行结束：`\r\n\r\n` 的结尾处就是正文的起点。
    let body_start = loop {
        let n = stream.read(&mut buf).expect("request bytes");
        assert!(n > 0, "the request ended before its headers did");
        seen.extend_from_slice(&buf[..n]);
        if let Some(at) = seen.windows(4).position(|w| w == b"\r\n\r\n") {
            break at + 4;
        }
    };

    let wanted = content_length(&seen[..body_start]);
    while seen.len() < body_start + wanted {
        let n = stream.read(&mut buf).expect("body bytes");
        assert!(n > 0, "the request ended before its body did");
        seen.extend_from_slice(&buf[..n]);
    }
}

/// 从请求头部取出 `content-length`；缺失就按 0 算。
fn content_length(headers: &[u8]) -> usize {
    String::from_utf8_lossy(headers)
        .to_ascii_lowercase()
        .lines()
        .find_map(|line| line.strip_prefix("content-length:"))
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or(0)
}

/// 指向替身提供方、带给定预算的后端；重试关掉，好让请求次数一一对应。
fn backend(base: &str, budget: &RoundBudget) -> LlmBackend {
    let mut cfg = ModelConfig::fallback();
    cfg.api_base = base.to_string();
    cfg.api_key = Some("stand-in".to_string());
    LlmBackend::configure(cfg, Some("be terse".to_string()), true)
        .with_max_retries(0)
        .with_round_budget(budget.clone())
}

/// 跑一轮，收事件直到终态为止。
fn turn(backend: &LlmBackend) -> Vec<StreamEvent> {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let handle = backend.spawn("go".to_string(), vec![], vec![], tx, CancelToken::new());

    let mut events = Vec::new();
    let mut finished = false;
    while !finished {
        let Some(event) = rx.blocking_recv() else {
            break;
        };
        finished = is_terminal(&event);
        events.push(event);
    }

    handle.join().expect("the backend thread joins");
    events
}

/// 本轮是否已经走到终态。
fn is_terminal(event: &StreamEvent) -> bool {
    matches!(event, StreamEvent::StreamDone | StreamEvent::Error(_))
}

/// 事件流的最后一个，也就是终态事件。
fn last(events: &[StreamEvent]) -> &StreamEvent {
    events.last().expect("a terminal event")
}

#[test]
fn a_budget_of_one_reply_never_sends_the_second() {
    let (base, served) = stand_in(&[TOOL_ROUND, TEXT_ROUND]);
    let budget = RoundBudget::new(NonZeroUsize::new(1));
    let events = turn(&backend(&base, &budget));

    // 工具调用那轮已经用掉唯一一次回复，于是收尾的第二个请求被拦下。
    assert!(
        matches!(last(&events), StreamEvent::Error(message)
            if message == "Stopped after 1 model reply — the run's --max-turns limit"),
        "{events:?}"
    );
    assert_eq!(
        served.load(Ordering::SeqCst),
        1,
        "the second request never went out"
    );
    assert_eq!(budget.used(), 1);
    assert!(budget.spent());
}

#[test]
fn a_budget_that_covers_the_turn_lets_it_finish_and_counts_every_reply() {
    let (base, served) = stand_in(&[TOOL_ROUND, TEXT_ROUND]);
    let budget = RoundBudget::new(NonZeroUsize::new(2));
    let events = turn(&backend(&base, &budget));

    assert!(
        matches!(last(&events), StreamEvent::StreamDone),
        "{events:?}"
    );
    assert_eq!(served.load(Ordering::SeqCst), 2);
    assert_eq!(budget.used(), 2);
    assert!(!budget.spent(), "nothing was refused");
}

#[test]
fn the_budget_spans_every_turn_of_the_run() {
    // 提示词那一轮就把预算花光了；同一个后端上的后续轮在发出任何东西之前
    // 就被拒掉。
    let (base, served) = stand_in(&[TOOL_ROUND, TEXT_ROUND]);
    let budget = RoundBudget::new(NonZeroUsize::new(2));
    let backend = backend(&base, &budget);

    assert!(matches!(last(&turn(&backend)), StreamEvent::StreamDone));
    let events = turn(&backend);
    assert!(matches!(last(&events), StreamEvent::Error(_)), "{events:?}");
    assert_eq!(served.load(Ordering::SeqCst), 2);
}
