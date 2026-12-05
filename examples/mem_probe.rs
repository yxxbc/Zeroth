//! 量 `/model` 选择器抓取并解析 `/v1/models` 时的内存代价（不属于应用本体）。
//!
//! 对照两种解析形状：OLD 把整个响应落成一棵 `serde_json::Value` 树（每个模型
//! 一条 `Value` 记录，全部同时攥在手里）；NEW 是
//! [`zeroth::llm::models::parse_models`] 的逐记录解析（同一时刻只有一条记录的
//! 树活着）。让 `/model` 常驻内存涨掉几 MB 的正是那棵树：聚合站的目录动辄几
//! 百条、每条约 1.7 KB JSON，而一个 `Value` 占的小块堆内存是它 JSON 文本的好
//! 几倍——解析完释放了，glibc 也把块留在 arena 里，于是这个尖峰**留在** RSS
//! 上。选择器真正留下的东西（[`zeroth::llm::ModelEntry`]）每条只有几百字节。
//!
//! 设了 `OPENROUTER_API_KEY` 时 Part B 会跑一次真实的 OpenRouter 抓取。
//!
//! 跑法：`cargo run --release --example mem_probe [captured-models.json] [--dom]`
//!
//! 不给路径时现造一份 OpenRouter 形状的响应，刚 clone 下来也能跑。默认先量 NEW
//! 支（数字干净），再在同一进程里量 OLD 支——后者的读数会被 NEW 支释放的块
//! 补贴；想要能引用的 OLD 数字就跑 `--dom`，它在新进程里只量整棵 `Value` 树
//! （`docs/architecture/memory.md`）。
//!
//! 报表只在 Linux 上有效（读 `/proc/self/status`），别处打印 n/a。

use std::fmt::Write as _;

use zeroth::llm::models::parse_models;

/// 从 `/proc/self/status` 里取一个 KiB 字段（`VmRSS` 是当前常驻，`VmHWM` 是
/// 常驻峰值——瞬时尖峰最后就留在这里）。
fn proc_kb(field: &str) -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|l| l.starts_with(field))?;
    line.split_whitespace().nth(1)?.parse().ok()
}

/// KiB → MB。
fn to_mb(kb: u64) -> f64 {
    kb as f64 / 1024.0
}

/// 某一刻的内存读数。
struct Meter {
    rss: u64,
    hwm: u64,
}

impl Meter {
    /// 现读一次；读不到的平台两项都是 0。
    fn now() -> Self {
        Self {
            rss: proc_kb("VmRSS:").unwrap_or(0),
            hwm: proc_kb("VmHWM:").unwrap_or(0),
        }
    }

    /// 有没有可用的读数。
    fn usable(&self) -> bool {
        self.rss != 0
    }

    /// 打一行：当前 RSS、相对 `base` 的增量、当前峰值、峰值的增量。
    fn report(&self, label: &str, base: &Self) {
        println!(
            "{label:<44} RSS {:>6.1} MB (+{:>5.1})   peak {:>6.1} MB (+{:>5.1})",
            to_mb(self.rss),
            to_mb(self.rss.saturating_sub(base.rss)),
            to_mb(self.hwm),
            to_mb(self.hwm.saturating_sub(base.hwm)),
        );
    }
}

/// 造一份 OpenRouter 形状的 `/v1/models` 响应：`n` 条记录，带上真实目录里
/// 那些占地方的字段（description、pricing、architecture、top_provider、
/// supported_parameters），每条约 1.7 KB JSON。
fn gen_body(n: usize) -> String {
    let record = |i: usize| {
        let desc = format!(
            "Model {i} is a large language model tuned for chat and tool use. \
             It supports long-context reasoning over code and prose, function \
             calling, and structured outputs. "
        )
        .repeat(4);
        format!(
            r#"{{"id":"vendor-{i}/model-{i}","canonical_slug":"vendor-{i}/model-{i}","hugging_face_id":"vendor-{i}/model-{i}","name":"Vendor {i}: Model {i}","created":1700000000,"description":{desc:?},"context_length":131072,"architecture":{{"modality":"text->text","input_modalities":["text"],"output_modalities":["text"],"tokenizer":"Other","instruct_type":null}},"pricing":{{"prompt":"0.0000005","completion":"0.0000015","request":"0","image":"0","web_search":"0","internal_reasoning":"0"}},"top_provider":{{"context_length":131072,"max_completion_tokens":16384,"is_moderated":false}},"per_request_limits":null,"supported_parameters":["max_tokens","temperature","top_p","tools","tool_choice","stop","frequency_penalty","presence_penalty","seed","response_format","structured_outputs"],"default_parameters":{{"temperature":null,"top_p":null,"frequency_penalty":null}}}}"#
        )
    };
    let mut body = String::from(r#"{"object":"list","data":["#);
    for i in 0..n {
        if i > 0 {
            body.push(',');
        }
        let _ = write!(body, "{}", record(i));
    }
    body.push_str("]}");
    body
}

fn part_a(body: &str) {
    println!(
        "=== Part A: parse a {} KB models body ===\n",
        body.len() / 1024
    );
    let base = Meter::now();
    if !base.usable() {
        println!("(/proc/self/status not readable — n/a on this platform)");
        return;
    }
    base.report("baseline", &base);

    // 先量 NEW：出厂解析器，同一时刻只有一条记录的树活着。放前面是为了
    // 不让 OLD 支释放出来的 arena 补贴它。
    let entries = parse_models(body, "probe").expect("parse");
    Meter::now().report(
        &format!("NEW parse_models — {} entries held", entries.len()),
        &base,
    );
    let retained: usize = entries
        .iter()
        .map(|e| e.id.len() + e.provider.len() + e.display_name.len() + 64)
        .sum();
    println!(
        "{:<44} ~{} KB of ModelEntry rows\n",
        "  (what the picker keeps)",
        retained / 1024
    );
    drop(entries);

    // OLD 形状：整个响应一棵 serde_json::Value 树，所有记录同时落地——这就是
    // `parse_models` 过去内部攥着的东西。
    let tree: serde_json::Value = serde_json::from_str(body).expect("parse");
    Meter::now().report("OLD whole-list Value tree held", &base);
    drop(tree);
    Meter::now().report("OLD tree dropped (arena keeps the spike)", &base);
}

fn part_b() {
    use zeroth::llm::ModelConfig;
    use zeroth::llm::models::fetch_models;
    use zeroth::stream::CancelToken;

    let Ok(key) = std::env::var("OPENROUTER_API_KEY") else {
        println!("\n=== Part B skipped (set OPENROUTER_API_KEY to run the live fetch) ===");
        return;
    };
    println!("\n=== Part B: live OpenRouter /v1/models fetch ===\n");

    let mut cfg = ModelConfig::fallback();
    cfg.provider_id = "openrouter".into();
    cfg.provider_name = "OpenRouter".into();
    cfg.api_base = "https://openrouter.ai/api/v1".into();
    cfg.api_model_base = "https://openrouter.ai/api/v1".into();
    cfg.api_key = Some(key);

    let base = Meter::now();
    base.report("baseline", &base);
    match fetch_models(&cfg, &CancelToken::new()) {
        Ok(entries) => {
            Meter::now().report(
                &format!("fetched + parsed — {} entries held", entries.len()),
                &base,
            );
            drop(entries);
            Meter::now().report("entries dropped", &base);
        }
        Err(e) => println!("fetch failed: {e}"),
    }
}

/// 只量 OLD 支，读数不受同进程其它分配干扰：整个响应一棵
/// `serde_json::Value` 树，也就是 `parse_models` 过去内部攥着的东西。
fn part_dom(body: &str) {
    println!(
        "=== --dom: whole-list Value tree, isolated ({} KB body) ===\n",
        body.len() / 1024
    );
    let base = Meter::now();
    if !base.usable() {
        println!("(/proc/self/status not readable — n/a on this platform)");
        return;
    }
    base.report("baseline", &base);

    let tree: serde_json::Value = serde_json::from_str(body).expect("parse");
    let records = tree
        .get("data")
        .and_then(serde_json::Value::as_array)
        .map_or(0, Vec::len);
    Meter::now().report(&format!("whole-list tree held — {records} records"), &base);
    drop(tree);
    Meter::now().report("tree dropped (arena keeps the spike)", &base);
}

fn main() {
    let mut path = None;
    let mut dom_only = false;
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--dom" => dom_only = true,
            other => path = Some(other.to_string()),
        }
    }
    let body = match path {
        Some(path) => {
            std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("can't read {path}: {e}"))
        }
        None => gen_body(420),
    };
    if dom_only {
        part_dom(&body);
        return;
    }
    part_a(&body);
    part_b();
}
