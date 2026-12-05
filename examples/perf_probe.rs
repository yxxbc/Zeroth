//! 流式渲染热路径的性能探针（不属于应用本体）。
//!
//! 对照 OLD 的整段重渲（`stable_commit` 与预览每个 chunk/帧都做一遍，
//! 单次 O(reply)，整条流下来 O(reply²)）与 NEW 的增量 `ui::StreamRender`
//! （每次只处理新增文本）。设了 `OPENROUTER_API_KEY` 时 Part B 会驱动一条真实
//! 的 OpenRouter 流。
//!
//! 跑法：cargo run --release --example perf_probe

use std::time::{Duration, Instant};

use zeroth::app::Role;
use zeroth::ui::{self, StreamRender};

const WIDTH: u16 = 100;

/// 一段有分量的大围栏代码块——渲染路径的最坏情况（markdown 块解析 + 逐行
/// 语法高亮 + 按字面折行）。
fn gen_code_reply(functions: usize) -> String {
    let mut reply = String::from("Here is the program you asked for:\n\n```python\n");
    for i in 0..functions {
        reply.push_str(&format!(
            concat!(
                "def function_{i}(a, b, c):  # step {i}\n",
                "    result = a * {i} + b - c   # arithmetic on inputs\n",
                "    values = [x for x in range(10) if x % 2 == 0]\n",
                "    return result + sum(values) + {i}\n",
            ),
            i = i
        ));
    }
    reply.push_str("```\n\nThat's the code you asked for. Let me know if you need changes.\n");
    reply
}

/// OLD 的逐 chunk / 逐帧代价：整条回复从头重渲一遍（`message_lines`，正是
/// `stable_commit` 与状态条预览过去都在做的事）。
fn whole_render_once(reply: &str) -> Duration {
    let start = Instant::now();
    let _ = ui::message_lines(Role::Assistant, reply, WIDTH);
    start.elapsed()
}

/// 同一件事连做 `reps` 次，取平均。
fn mean_cost(mut work: impl FnMut() -> Duration, reps: u32) -> Duration {
    (0..reps).fold(Duration::ZERO, |total, _| total + work()) / reps
}

/// NEW 的稳态单步代价：先喂到倒数 40 字节，再量最后一步的提交加预览。
fn primed_step(reply: &str) -> Duration {
    let mut render = StreamRender::new();
    let cut = reply.len().saturating_sub(40);
    let cut = (0..=cut)
        .rev()
        .find(|&at| reply.is_char_boundary(at))
        .unwrap();
    let _ = render.commit(&reply[..cut], WIDTH);
    let start = Instant::now();
    let _ = render.commit(reply, WIDTH);
    let _ = render.preview(reply, WIDTH, usize::MAX);
    start.elapsed()
}

/// 把回复切成每段 `delta` 个字符，供逐块喂流的循环使用。
fn char_chunks(text: &str, delta: usize) -> Vec<&str> {
    let cuts: Vec<usize> = text
        .char_indices()
        .map(|(at, _)| at)
        .chain([text.len()])
        .collect();
    let last = cuts.len() - 1;
    (0..last)
        .step_by(delta)
        .map(|k| &text[cuts[k]..cuts[(k + delta).min(last)]])
        .collect()
}

/// 超过 32ms 状态帧预算时的标注。
fn budget_flag(cost: Duration) -> &'static str {
    if cost > Duration::from_millis(32) {
        " OVER 32ms"
    } else {
        ""
    }
}

fn part_a() {
    println!("=== Part A: synthetic large code reply (offline) ===");
    println!("width = {WIDTH} cols\n");
    println!(
        "{:>6}  {:>10}  {:>16}  {:>16}",
        "code", "reply", "OLD whole-render", "NEW incremental"
    );
    println!(
        "{:>6}  {:>10}  {:>16}  {:>16}",
        "lines", "bytes", "(per chunk/frame)", "commit + preview"
    );
    println!("{}", "-".repeat(56));

    for &lines in &[50usize, 100, 200, 400, 800, 1200, 1600] {
        let reply = gen_code_reply(lines);
        let old = mean_cost(|| whole_render_once(&reply), 5);
        // NEW：这个尺寸下一次增量提交加一次预览。渲染器先喂到缓冲区状态，
        // 量到的是稳态下单次调用的开销。
        let new = mean_cost(|| primed_step(&reply), 5);
        println!(
            "{:>6}  {:>10}  {:>13.2} ms  {:>13.3} ms",
            lines,
            reply.len(),
            old.as_secs_f64() * 1e3,
            new.as_secs_f64() * 1e3,
        );
    }

    // 把整条回复流完的累计代价，OLD 与 NEW 对比。
    let cum_lines = 400usize;
    let reply = gen_code_reply(cum_lines);
    let delta = 20; // 每个流式 chunk 的字符数（一次多 token 的 SSE 增量）
    let pieces = char_chunks(&reply, delta);

    // NEW：整条流都走 StreamRender。
    let mut render = StreamRender::new();
    let mut buf = String::new();
    let mut new_total = Duration::ZERO;
    for piece in &pieces {
        buf.push_str(piece);
        let start = Instant::now();
        let _ = render.commit(&buf, WIDTH);
        let _ = render.preview(&buf, WIDTH, usize::MAX);
        new_total += start.elapsed();
    }
    let chunks = pieces.len();

    // OLD：每个 chunk 都把整个缓冲区重渲一遍（提交 + 预览）。
    let mut buf = String::new();
    let mut old_total = Duration::ZERO;
    for piece in &pieces {
        buf.push_str(piece);
        let start = Instant::now();
        let _ = ui::message_lines(Role::Assistant, &buf, WIDTH); // 提交时整段重渲
        let _ = ui::message_lines(Role::Assistant, &buf, WIDTH); // 预览再整段重渲
        old_total += start.elapsed();
    }

    println!("\n-- cumulative cost of streaming one {cum_lines}-line reply ({chunks} chunks) --");
    println!(
        "OLD (whole-render each chunk):  {:>9.1} ms  of blocking main-loop CPU",
        old_total.as_secs_f64() * 1e3
    );
    println!(
        "NEW (incremental StreamRender): {:>9.1} ms  ({:.0}x less)",
        new_total.as_secs_f64() * 1e3,
        old_total.as_secs_f64() / new_total.as_secs_f64().max(1e-9),
    );

    // 逐帧预览预算：NEW 必须远低于 32ms 的状态刷新节拍。
    println!("\n-- single preview render vs the 32ms status-frame budget --");
    for &lines in &[200usize, 400, 800, 1200, 1600] {
        let reply = gen_code_reply(lines);
        let old = mean_cost(|| whole_render_once(&reply), 5);
        let new = mean_cost(|| primed_step(&reply), 5);
        println!(
            "{lines:>5} lines: OLD {:>7.2} ms{:<11}  NEW {:>7.3} ms{}",
            old.as_secs_f64() * 1e3,
            budget_flag(old),
            new.as_secs_f64() * 1e3,
            budget_flag(new),
        );
    }
}

/// Part B 攒下的计时。
#[derive(Default)]
struct Timing {
    commit: Duration,
    preview: Duration,
    deltas: u64,
    first_ten: Duration,
    recent: Vec<Duration>,
}

impl Timing {
    /// 记下这一帧的提交与预览耗时。
    fn add(&mut self, commit: Duration, preview: Duration) {
        self.commit += commit;
        self.preview += preview;
        self.deltas += 1;
        let step = commit + preview;
        if self.deltas <= 10 {
            self.first_ten += step;
        }
        self.recent.push(step);
        if self.recent.len() > 10 {
            self.recent.remove(0);
        }
    }

    /// 打印整轮统计。
    fn report(&self, reply: &str, wall: Duration) {
        let render_total = self.commit + self.preview;
        let recent_sum: Duration = self.recent.iter().sum();
        println!("reply bytes:             {}", reply.len());
        println!("reply lines:             {}", reply.lines().count());
        println!("deltas:                  {}", self.deltas);
        println!("wall clock:              {:.2} s", wall.as_secs_f64());
        println!(
            "render CPU (commit+preview): {:.1} ms  ({:.2}% of wall)",
            render_total.as_secs_f64() * 1e3,
            render_total.as_secs_f64() / wall.as_secs_f64() * 100.0
        );
        if self.deltas >= 20 {
            println!(
                "per-delta render: first 10 avg {:.4} ms  vs  last 10 avg {:.4} ms  (growth = {:.2}x)",
                self.first_ten.as_secs_f64() / 10.0 * 1e3,
                recent_sum.as_secs_f64() / self.recent.len() as f64 * 1e3,
                (recent_sum.as_secs_f64() / self.recent.len() as f64)
                    / (self.first_ten.as_secs_f64() / 10.0).max(1e-9)
            );
        }
    }
}

fn part_b() {
    use zeroth::llm::ModelConfig;
    use zeroth::llm::openai::OpenAiClient;
    use zeroth::stream::CancelToken;

    let Ok(key) = std::env::var("OPENROUTER_API_KEY") else {
        println!("\n=== Part B skipped (set OPENROUTER_API_KEY to run the live test) ===");
        return;
    };
    let model = std::env::var("PROBE_MODEL").unwrap_or_else(|_| "openai/gpt-4o-mini".to_string());
    println!("\n=== Part B: live OpenRouter stream ({model}) ===");

    let mut cfg = ModelConfig::fallback();
    cfg.provider_id = "openrouter".into();
    cfg.provider_name = "OpenRouter".into();
    cfg.model = model;
    cfg.api_base = "https://openrouter.ai/api/v1".into();
    cfg.api_model_base = "https://openrouter.ai/api/v1".into();
    cfg.api_key = Some(key);
    cfg.temperature = Some(0.3);

    let client = OpenAiClient::new(cfg);
    let cancel = CancelToken::new();
    let messages = vec![
        zeroth::llm::ChatMessage::system(
            "You are a coding assistant. Reply with a single large fenced code block and minimal prose.",
        ),
        zeroth::llm::ChatMessage::user(
            "Write a complete Python implementation of a terminal Snake game using curses, \
             with about 250 lines of well-commented code. Output only one ```python code block.",
        ),
    ];

    // 照 agent 循环的做法用 NEW 的 StreamRender：每个 delta 提交一次、预览一次。
    let mut render = StreamRender::new();
    let mut buf = String::new();
    let mut timing = Timing::default();

    let wall_start = Instant::now();
    let result = client.stream_chat(messages, &cancel, |d| {
        if d.response.is_empty() {
            return;
        }
        buf.push_str(&d.response);

        let start = Instant::now();
        let _ = render.commit(&buf, WIDTH);
        let commit = start.elapsed();

        let start = Instant::now();
        let _ = render.preview(&buf, WIDTH, usize::MAX);
        let preview = start.elapsed();

        timing.add(commit, preview);
    });
    let wall = wall_start.elapsed();

    if let Err(e) = result {
        println!("stream error: {e}");
        return;
    }
    timing.report(&buf, wall);
}

fn main() {
    part_a();
    part_b();
}
