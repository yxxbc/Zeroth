//! 不接模型，直接按脚本驱动 bash 系列工具（`bash` 及 `bashsend`、
//! `bashwait`、`bashkill`、`bashlist`，见 docs/tools/bash-tools.md，底层引擎
//! 见 docs/tools/interactive-shell.md）：脚本每行一次工具调用，走真实执行器
//! （挂着后台注册表），打印模型会看到的结果以及这次调用花了多久。
//! 不参与 `cargo test`。
//!
//! ```bash
//! cargo run --example pty_drive -- steps.jsonl
//! ```
//!
//! 每步形如 `{"tool": "bash" | "bashsend" | …, "args": {…}}`，一行一个；
//! 空行与 `#` 开头的行跳过。args 里任何位置的 `$S` 都会替换成「最近一份
//! 运行中报告点名的会话 id」或「后台启动（`wait: 0`）返回的 id」，所以脚本
//! 可以先把程序起起来、再往里面敲字，事先并不需要知道 id。`{"sleep": ms}`
//! 在两步之间停顿（模拟模型思考）。

use std::io::BufRead;
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use zeroth::background::{BackgroundRegistry, BgEvent};
use zeroth::llm::exec::{RealToolExecutor, ToolExecutor, ToolProgress};
use zeroth::llm::tools::ToolCallRequest;
use zeroth::pty::report::{Frame, parse_frame};
use zeroth::stream::CancelToken;

/// 青色的一行提示（注册表事件、进度标题都用它）。
fn notice(body: impl std::fmt::Display) {
    println!("\x1b[36m{body}\x1b[0m");
}

/// 后台线程：把注册表事件逐条翻成人看的一行。
fn watch_registry(mut events: UnboundedReceiver<BgEvent>) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        while let Some(event) = events.blocking_recv() {
            match event {
                BgEvent::Started { id, command, .. } => {
                    notice(format!("  [registry] {id} listed: {command}"));
                }
                BgEvent::Exited {
                    id,
                    code,
                    killed,
                    observed,
                } => notice(format!(
                    "  [registry] {id} exited code={code:?} killed={killed} observed={observed}"
                )),
                BgEvent::Waiting { id } => {
                    notice(format!("  [registry] {id} waiting for input"));
                }
                BgEvent::Output { .. } | BgEvent::Screen { .. } => {}
            }
        }
    })
}

/// 跑一步脚本；这一步若点名或带出了会话 id，就把它交回去。
fn run_step(
    executor: &RealToolExecutor,
    cancel: &CancelToken,
    index: usize,
    step: &Value,
    session: &str,
) -> Option<String> {
    let tool = step["tool"].as_str().expect("a tool").to_string();
    let args = step["args"].to_string().replace("$S", session);
    println!("\n\x1b[33m● {tool} {args}\x1b[0m");

    let call = ToolCallRequest {
        id: format!("call-{index}"),
        name: tool,
        arguments: args,
    };
    let started = Instant::now();
    let mut updates = 0usize;
    let mut title = None;
    let outcome = executor.execute(&call, cancel, &mut |progress| match progress {
        ToolProgress::Screen { .. } => updates += 1,
        ToolProgress::Title(t) => title = Some(t.to_string()),
    });
    let elapsed = started.elapsed();

    if let Some(title) = title {
        notice(format!("  ↳ {title}"));
    }
    let text = outcome.context.as_deref().unwrap_or(&outcome.output);
    println!(
        "\x1b[90m  ⎿ [{}] {:.2}s, {updates} stream updates\x1b[0m",
        if outcome.ok { "ok" } else { "failed" },
        elapsed.as_secs_f64()
    );
    for line in text.lines() {
        println!("\x1b[90m    │\x1b[0m {line}");
    }

    match text.lines().next().and_then(parse_frame) {
        Some(Frame::Running { session: id, .. } | Frame::Stopped { session: id }) => {
            Some(id.to_string())
        }
        _ => outcome.background.clone(),
    }
}

fn main() {
    let steps_path = std::env::args()
        .nth(1)
        .expect("usage: pty_drive <steps.jsonl>");
    let steps = std::fs::File::open(&steps_path).expect("the steps file");

    let (event_tx, event_rx) = unbounded_channel::<BgEvent>();
    let scratch = std::env::temp_dir().join(format!("pty-drive-{}", std::process::id()));
    let registry = BackgroundRegistry::new(event_tx, scratch);
    let _printer = watch_registry(event_rx);

    let executor = RealToolExecutor::new().with_background(registry.clone());
    let cancel = CancelToken::new();
    let mut session = String::new();

    for (index, raw) in std::io::BufReader::new(steps).lines().enumerate() {
        let raw = raw.expect("a line");
        let raw = raw.trim();
        if raw.is_empty() || raw.starts_with('#') {
            continue;
        }
        let step: Value = serde_json::from_str(raw)
            .unwrap_or_else(|err| panic!("step {}: {err}: {raw}", index + 1));
        if let Some(ms) = step.get("sleep").and_then(Value::as_u64) {
            std::thread::sleep(Duration::from_millis(ms));
            continue;
        }
        if let Some(next) = run_step(&executor, &cancel, index, &step, &session) {
            session = next;
        }
    }
    registry.kill_all();
}
