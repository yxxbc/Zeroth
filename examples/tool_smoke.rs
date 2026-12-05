//! 对着活的 provider 手工跑一遍真实的工具调用循环。不参与 `cargo test`
//! （要联网 + API key）。
//!
//! 用法：
//! ```bash
//! OPENROUTER_API_KEY=sk-... \
//!   ZEROTH_CA_FILE=/root/.ccr/ca-bundle.crt \
//!   cargo run --example tool_smoke -- [model] ["prompt"]
//! ```
//! 默认模型 `openai/gpt-4o-mini`，默认提示词会逼出一次 `bash` 调用。每个
//! `StreamEvent` 一到就打印，ToolStart / ToolEnd / 最终回答的流转一目了然。

use std::time::Duration;

use tokio::sync::mpsc::unbounded_channel;
use zeroth::agents::{AgentEvent, AgentRegistry};
use zeroth::context::{ContextMessage, ContextRole};
use zeroth::llm::LlmBackend;
use zeroth::llm::config::{ProvidersFile, Selection};
use zeroth::stream::{CancelToken, ReplySource, StreamEvent};

/// 暗色一行，不换行。
fn dim_inline(body: impl std::fmt::Display) {
    print!("\x1b[90m{body}\x1b[0m");
}

/// 暗色一行，带换行。
fn dim_line(body: impl std::fmt::Display) {
    println!("\x1b[90m{body}\x1b[0m");
}

/// 空一行，再打暗色一行。
fn dim_block(body: impl std::fmt::Display) {
    println!();
    dim_line(body);
}

/// 立刻把 stdout 推出去（探针是一边收一边看的）。
fn flush() {
    use std::io::Write;
    let _ = std::io::stdout().flush();
}

/// 取前 `n` 行。
fn first_lines(text: &str, n: usize) -> String {
    text.lines().take(n).collect::<Vec<_>>().join("\n")
}

/// 处理一个事件；返回 `false` 表示循环该收尾了。
fn show(event: StreamEvent, reply: &mut String) -> bool {
    match event {
        StreamEvent::Chunk(c) => {
            print!("{c}");
            flush();
            reply.push_str(&c);
        }
        StreamEvent::ToolBackgrounded { id, output, .. } => {
            dim_block(format!("[backgrounded as {id}]"));
            println!("{output}");
        }
        // 这一轮的线路身份（docs/providers/prompt-caching.md）：TUI 把它盖在
        // 自己的记录上，这个 harness 没有记录可盖。
        StreamEvent::RoundCalls(_) => {}
        // task 工具的调用：TUI 里没有单元格，harness 只记一行。
        StreamEvent::TaskCall {
            name, args, output, ..
        } => {
            println!("\n\x1b[90m[{name}({args})]\x1b[0m {output}");
        }
        // 这个 harness 的后端没挂权限闸，所以权限请求（以及自动模式分类器的
        // 备注）永远不会到（docs/state/permissions.md）。
        StreamEvent::Permission(request) => {
            dim_block(format!("[permission requested: {}]", request.target));
        }
        // hook 注入的对话条目 / 被拦下的提示（docs/tools/hooks.md）：
        // harness 只记一行。
        StreamEvent::HookNote { label, text, .. } => dim_block(format!("[{label}] {text}")),
        StreamEvent::PromptBlocked { reason } => {
            dim_block(format!("[prompt blocked by hook: {reason}]"));
        }
        // ……也没有 ask 闸，ask 工具根本不会被提供（docs/tools/ask.md）。
        StreamEvent::AskUser(request) => {
            dim_block(format!(
                "[user asked {} question(s)]",
                request.questions.len()
            ));
        }
        StreamEvent::ToolAnswered { display, .. } => dim_block(format!("[{display}]")),
        StreamEvent::ToolNote { note, .. } => dim_block(format!("[{note}]")),
        StreamEvent::ToolBatch(items) => {
            // 模型一口气要了一批调用；TUI 把还没跑的显示成 `⎿ Waiting…`
            // （docs/tools/parallel-tools.md）。
            dim_block(format!("[batch of {} tool call(s)]", items.len()));
            for call in &items {
                dim_line(format!("  ● {}({})  ⎿ Waiting…", call.name, call.args));
            }
        }
        StreamEvent::AgentBatch { background, agents } => {
            let mode = if background { "background " } else { "" };
            dim_block(format!("[{} {mode}agent(s) launched]", agents.len()));
            for agent in &agents {
                dim_line(format!("  ├ {} ({})", agent.description, agent.id));
            }
        }
        StreamEvent::AgentGroupDone { agents, .. } => {
            dim_block("[agent group resolved]");
            for agent in &agents {
                println!(
                    "\x1b[90m  ⎿ {} ok={}\x1b[0m\n{}",
                    agent.id,
                    agent.ok,
                    first_lines(&agent.output, 6)
                );
            }
        }
        StreamEvent::ToolStart { name, args, .. } => {
            println!("\n\x1b[34m● {name}({args})\x1b[0m");
        }
        StreamEvent::ToolOutput { chunk, .. } => {
            // 工具运行时的实时输出——TUI 在运行中的单元格里追着看
            // （docs/ui/tool-streaming.md）。这里暗色、不换行地打出来。
            dim_inline(&chunk);
            flush();
        }
        StreamEvent::ToolScreen { settled, .. } => {
            // 走终端的命令：打已定稿的部分；活的那几行归 TUI 原地重画
            // （docs/tools/interactive-shell.md）。
            dim_inline(&settled);
            flush();
        }
        StreamEvent::ToolTitle { title, .. } => {
            println!("\x1b[34m  ↳ {title}\x1b[0m");
        }
        StreamEvent::ToolEnd {
            output,
            ok,
            truncated,
            run,
            ..
        } => {
            let color = if ok { "\x1b[32m" } else { "\x1b[31m" };
            // 这次调用是怎么跑的，跟 rollout 记录的一致
            // （docs/state/rollout-records.md）。
            println!(
                "{color}  ⎿ ok={ok} truncated={truncated} exit_code={:?} duration_ms={:?} \
                 error_kind={:?}\x1b[0m\n{}\n  ---",
                run.exit_code,
                run.duration_ms,
                run.error_kind.map(zeroth::stream::ToolErrorKind::wire),
                first_lines(&output, 8),
            );
        }
        StreamEvent::ToolRejected {
            display, result, ..
        } => {
            // 在权限提示处被拒：先是单元格文本，然后是模型读到的更长指令
            // （docs/state/permissions.md）。
            println!("\x1b[31m  ⎿ rejected\x1b[0m\n{display}\n  \x1b[90m→ {result}\x1b[0m\n  ---");
        }
        StreamEvent::Usage(usage) => {
            dim_block(format!(
                "[usage: {} in ({} cached, {} cache-written) + {} out]",
                usage.input, usage.cached, usage.cache_write, usage.output
            ));
        }
        StreamEvent::ThinkingStart => dim_line("[thinking…]"),
        StreamEvent::ThinkingChunk(_) => {}
        StreamEvent::ThinkingEnd => {}
        StreamEvent::ToolCallDelta(frag) => {
            // 模型正在生成工具调用——把流出来的名字/参数碎片暗色打出来
            // （应用会数这些 token，并据此预览 `write`，docs/ui/write-streaming.md）。
            dim_inline(frag.tally_text());
            flush();
        }
        StreamEvent::Retrying { attempt, max } => {
            println!("\x1b[33m[retrying {attempt}/{max}]\x1b[0m");
        }
        StreamEvent::Offline { host, attempts } => {
            println!("\x1b[33m[no connection to {host} — waiting, {attempts} attempts]\x1b[0m");
        }
        // 轮中排队、在轮次边界折进来的消息（docs/input/queue.md）——本探针
        // 不排任何消息，但真来了也打出来，别吞掉。
        StreamEvent::Steered { text } => {
            println!("\x1b[36m[steered] {text}\x1b[0m");
        }
        // 轮次边界读到的后台通知（docs/tools/background.md）——本探针没挂
        // 注册表，但真来了也打出来，别吞掉。
        StreamEvent::NoticeDelivered { seq } => {
            println!("\x1b[36m[notice {seq} delivered]\x1b[0m");
        }
        StreamEvent::Error(msg) => {
            println!("\n\x1b[31m[error] {msg}\x1b[0m");
            return false;
        }
        StreamEvent::StreamDone => {
            dim_block("[done]");
            return false;
        }
    }
    true
}

fn main() {
    let mut argv = std::env::args().skip(1);
    let model = argv
        .next()
        .unwrap_or_else(|| "openai/gpt-4o-mini".to_string());
    let prompt = argv.next().unwrap_or_else(|| {
        "Use the bash tool to run `ls` in the current directory, then tell me in one \
         sentence what kind of project this is."
            .to_string()
    });

    let key = std::env::var("OPENROUTER_API_KEY")
        .expect("set OPENROUTER_API_KEY to run the live tool smoke");

    let providers = ProvidersFile::builtin();
    let selection = Selection {
        provider_id: "openrouter".to_string(),
        model: model.clone(),
        api_key: Some(key),
        temperature: Some(0.0),
        thinking: None,
        vision: None,
        context: None,
        max_output: None,
        api_base: None,
        // 与线上形状一致（main.rs::session_cache_key）：每进程一个亲和键，
        // 多轮的对话就钉在同一份热缓存上（docs/providers/prompt-caching.md）。
        cache_key: Some(format!("tool-smoke-{}", std::process::id())),
        service_tier: None,
    };
    let cfg = providers
        .model_config(&selection)
        .expect("openrouter is a built-in provider");

    println!("== model: {model} ==\n== prompt: {prompt}\n");

    // 子代理注册表（docs/agents/agent-tool.md）：打开 `agent` 工具，并让一个
    // 排空线程把每个子代理的事件暗色打印出来、按 id 标注。
    let (agent_tx, mut agent_rx) = unbounded_channel::<AgentEvent>();
    let agent_registry = AgentRegistry::new(agent_tx);
    let _agent_drain = std::thread::spawn(move || {
        while let Some(AgentEvent::Stream { id, event }) = agent_rx.blocking_recv() {
            match event {
                StreamEvent::Chunk(c) => dim_inline(format!("[{id}] {c}")),
                StreamEvent::ToolStart { name, args, .. } => {
                    dim_block(format!("[{id}] ● {name}({args})"));
                }
                StreamEvent::ToolEnd { ok, .. } => dim_line(format!("[{id}] ⎿ ok={ok}")),
                StreamEvent::StreamDone => dim_block(format!("[{id}] done")),
                StreamEvent::Error(e) => dim_block(format!("[{id}] error: {e}")),
                _ => {}
            }
            flush();
        }
    });

    let backend = LlmBackend::new(cfg).with_agents(agent_registry);
    assert!(backend.tools_enabled(), "tools should be on by default");

    let (tx, mut rx) = unbounded_channel();
    let cancel = CancelToken::new();
    // 上下文以当前这条用户消息收尾（应用也是这么拼的）。
    let context = vec![ContextMessage::new(ContextRole::User, &prompt)];
    let handle = backend.spawn(prompt, vec![], context, tx, cancel);

    let mut reply = String::new();
    while let Some(event) = rx.blocking_recv() {
        if !show(event, &mut reply) {
            break;
        }
    }
    // 给后端线程一点收尾的余地，再 join。
    let _ = handle.join();
    std::thread::sleep(Duration::from_millis(50));
}
