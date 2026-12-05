//! 拿真模型压 bash 系列工具（`bash` 及 `bashsend`、`bashwait`、`bashkill`、
//! `bashlist`，见 docs/tools/bash-tools.md）的活体探针。不参与 `cargo test`
//! （要联网、要 API key）。
//!
//! 它像 TUI 那样跑真正的 agent 循环：真系统提示、挂着后台注册表（会话就住在
//! 那里）、工作目录由你指定；每次工具调用都连同**模型侧**结果——模型实际读到
//! 的内容——一起打印，方便观察模型怎么用这些工具，顺便打磨工具描述。
//!
//! ```bash
//! PROVIDER=openrouter MODEL=openai/gpt-4o-mini OPENROUTER_API_KEY=… \
//!   ZEROTH_CA_FILE=/root/.ccr/ca-bundle.crt \
//!   cargo run --example session_probe -- /path/to/workdir "the task"
//! ```
//!
//! `PROVIDER` 取任意内置 provider id（`openrouter`、`ollama_cloud`、
//! `a0_venice` 等），密钥从它 `providers.toml` 条目里点名的环境变量读。

use std::collections::BTreeMap;
use std::io::Write;

use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use zeroth::background::{BackgroundRegistry, BgEvent};
use zeroth::context::{ContextMessage, ContextRole};
use zeroth::llm::LlmBackend;
use zeroth::llm::config::{ProvidersFile, Selection};
use zeroth::stream::{CancelToken, ReplySource, StreamEvent};

/// 模型侧的工具结果：缩在调用下面，暗色。
fn show_result(label: &str, text: &str) {
    println!("\x1b[90m  ⎿ [{label}]\x1b[0m");
    for line in text.lines() {
        println!("\x1b[90m    │ {line}\x1b[0m");
    }
}

/// 青色提示行。
fn notice(body: impl std::fmt::Display) {
    println!("\x1b[36m{body}\x1b[0m");
}

/// 后台线程：把注册表事件逐条翻成一行。
fn watch_registry(mut events: UnboundedReceiver<BgEvent>) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        while let Some(event) = events.blocking_recv() {
            match event {
                BgEvent::Started { id, command, .. } => {
                    notice(format!("  [registry] session {id} listed: {command}"));
                }
                BgEvent::Exited {
                    id,
                    code,
                    killed,
                    observed,
                } => notice(format!(
                    "  [registry] session {id} exited code={code:?} killed={killed} observed={observed}"
                )),
                BgEvent::Waiting { id } => {
                    notice(format!("  [registry] session {id} waiting for input"));
                }
                BgEvent::Output { .. } | BgEvent::Screen { .. } => {}
            }
        }
    })
}

/// 处理一个流事件；返回 `false` 表示这一轮该收尾了。
fn render(event: StreamEvent, calls: &mut BTreeMap<String, usize>) -> bool {
    match event {
        StreamEvent::Chunk(text) => {
            print!("{text}");
            let _ = std::io::stdout().flush();
        }
        // 模型把推理也流出来时一并显示（`SHOW_THINKING`）——它为什么这么做，
        // 正是探针想看的。
        StreamEvent::ThinkingChunk(text) if std::env::var_os("SHOW_THINKING").is_some() => {
            print!("\x1b[35m{text}\x1b[0m");
            let _ = std::io::stdout().flush();
        }
        StreamEvent::ToolStart {
            name, arguments, ..
        } => {
            *calls.entry(name.clone()).or_default() += 1;
            println!(
                "\n\x1b[33m● {name} {}\x1b[0m",
                arguments.unwrap_or_default()
            );
        }
        StreamEvent::ToolEnd { output, ok, .. } => {
            show_result(if ok { "ok" } else { "failed" }, &output);
        }
        // 执行器细化过的标题，以及运行中单元格收到的每次更新——定稿的行追加
        // 上去，活的那几行整体换掉。
        StreamEvent::ToolTitle { title, .. } => notice(format!("  ↳ {title}")),
        StreamEvent::ToolScreen { settled, live, .. } => {
            let tail = live.lines().last().unwrap_or_default();
            println!(
                "\x1b[2m  ~ +{} settled · live: {tail}\x1b[0m",
                settled.lines().count()
            );
        }
        StreamEvent::ToolAnswered { result, .. } => show_result("ok", &result),
        StreamEvent::ToolRejected { result, .. } => show_result("rejected", &result),
        StreamEvent::ToolBackgrounded { output, .. } => show_result("backgrounded", &output),
        StreamEvent::StreamDone => return false,
        StreamEvent::Error(err) => {
            println!("\n\x1b[31m[error] {err}\x1b[0m");
            return false;
        }
        _ => {}
    }
    true
}

/// 调用统计压成一行 `name×n`。
fn tally(calls: &BTreeMap<String, usize>) -> String {
    calls
        .iter()
        .map(|(name, n)| format!("{name}×{n}"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn main() {
    let mut argv = std::env::args().skip(1);
    let workdir = argv
        .next()
        .expect("usage: session_probe <workdir> <prompt>");
    let prompt = argv
        .next()
        .expect("usage: session_probe <workdir> <prompt>");
    let provider_id = std::env::var("PROVIDER").unwrap_or_else(|_| "openrouter".to_string());
    let model = std::env::var("MODEL").expect("set MODEL");

    let providers = ProvidersFile::builtin();
    let provider = providers.get(&provider_id).expect("a built-in provider id");
    let key_env = provider.key_env(&provider_id);
    let key = std::env::var(&key_env).unwrap_or_else(|_| panic!("set {key_env}"));
    let selection = Selection {
        provider_id: provider_id.clone(),
        model: model.clone(),
        api_key: Some(key),
        temperature: None,
        thinking: None,
        vision: None,
        context: None,
        max_output: None,
        api_base: None,
        cache_key: Some(format!("session-probe-{}", std::process::id())),
        service_tier: None,
    };
    let cfg = providers.model_config(&selection).expect("a model config");

    std::env::set_current_dir(&workdir).expect("the workdir exists");
    let cwd = std::env::current_dir().expect("a cwd");
    // 探针里的命令是真跑的，所以用户就是真实用户：模型会不会想到 sudo
    // 全看这一点（docs/architecture/environment.md）。
    let euid = rustix::process::geteuid().as_raw();
    let user = zeroth::llm::backend::user_label(Some(euid), std::env::var("USER").ok().as_deref());
    let system = zeroth::llm::backend::augment_with_environment(
        zeroth::llm::backend::DEFAULT_SYSTEM_PROMPT,
        "Wednesday 2026-09-23",
        "linux",
        &user,
        &cwd.display().to_string(),
    );

    let (bg_tx, bg_rx) = unbounded_channel::<BgEvent>();
    let scratch = std::env::temp_dir().join(format!("session-probe-{}", std::process::id()));
    let registry = BackgroundRegistry::new(bg_tx, scratch);
    let _bg_printer = watch_registry(bg_rx);

    let backend =
        LlmBackend::with_system_prompt(cfg, Some(system)).with_background(registry.clone());
    println!(
        "== {provider_id} / {model}\n== in {}\n== {prompt}\n",
        cwd.display()
    );

    let (tx, mut rx) = unbounded_channel();
    let context = vec![ContextMessage::new(ContextRole::User, &prompt)];
    let started = std::time::Instant::now();
    let handle = backend.spawn(prompt, vec![], context, tx, CancelToken::new());
    let mut calls: BTreeMap<String, usize> = BTreeMap::new();
    while let Some(event) = rx.blocking_recv() {
        if !render(event, &mut calls) {
            break;
        }
    }
    let _ = handle.join();
    registry.kill_all();
    println!(
        "\n\n== {:.1}s · calls: {}",
        started.elapsed().as_secs_f64(),
        tally(&calls)
    );
}
