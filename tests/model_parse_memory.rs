//! 集成测试：`/model` 列表的解析开销必须与它**留下**的内容成正比，而不是
//! 与读进来的 body 成正比。
//!
//! 聚合器的 `/v1/models` 响应里，绝大多数字段本应用根本不展示：以
//! OpenRouter 的 417 条记录为例，JSON 共 669 KB，其中 `benchmarks`、
//! `description`、`pricing`、`top_provider`、`links`、`default_parameters`
//! 六项就占了约 380 KB。把整份 body 建成 `serde_json::Value` DOM 曾要多花
//! **约 6.5 MB 常驻内存**——是 body 的十倍——而 glibc 事后一个字节都不会
//! 还给操作系统（几千个小分配交错在一块 arena 里，把它切碎了），于是打开
//! 一次 `/model` 就把应用从 16.3 MB 推到 25 MB，并且一直待在那里。
//!
//! 之所以写成集成测试而不是单元测试，是因为测量本身是进程级的：独占一个
//! 测试二进制的单个 `#[test]`，旁边没有别的测试来污染读数。

/// 进程的常驻集（字节）；`/proc` 不可用时返回 `None`，此时探测跳过，而不是
/// 对着噪声断言。
fn rss_bytes() -> Option<usize> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let field = status.lines().find_map(|l| l.strip_prefix("VmRSS:"))?;
    let kb: usize = field.trim().trim_end_matches(" kB").trim().parse().ok()?;
    Some(kb * 1024)
}

/// 一条模型记录：选择器真正会读的少量字段，加上它从不展示的大块字段，
/// 两者按 OpenRouter 的真实比例配比。
fn aggregator_record(i: usize, desc: &str, bench: &str) -> String {
    format!(
        concat!(
            // 选择器要用的部分：id、名称、上下文长度、模态。
            r#"{{"id":"vendor-{i}/model-{i}","canonical_slug":"vendor-{i}/model-{i}-v3","#,
            r#""name":"Vendor {i}: Model {i}","created":174000000,"context_length":262144,"#,
            r#""hugging_face_id":"vendor-{i}/model-{i}","description":"{desc}","#,
            r#""architecture":{{"modality":"text+image->text","input_modalities":["text","image"],"#,
            r#""output_modalities":["text"],"tokenizer":"Other","instruct_type":null}},"#,
            // 以下全部只被过一遍就丢：定价、上游限制、参数清单、评测、外链。
            r#""pricing":{{"prompt":"0.0000004","completion":"0.0000016","request":"0","image":"0","#,
            r#""web_search":"0","internal_reasoning":"0","input_cache_read":"0.0000001"}},"#,
            r#""top_provider":{{"context_length":262144,"max_completion_tokens":64000,"is_moderated":false}},"#,
            r#""supported_parameters":["max_tokens","temperature","top_p","reasoning","tools","tool_choice","#,
            r#""stop","frequency_penalty","presence_penalty","seed","logit_bias","response_format"],"#,
            r#""reasoning":{{"mandatory":false,"supported_efforts":["low","medium","high"],"default_effort":"medium"}},"#,
            r#""default_parameters":{{"temperature":1.0,"top_p":1.0,"frequency_penalty":0.0}},"#,
            r#""benchmarks":{{"mmlu":0.87,"gpqa":0.55,"humaneval":0.91,"math":0.74,"notes":"{bench}"}},"#,
            r#""links":{{"website":"https://example.invalid/v{i}","docs":"https://example.invalid/d/{i}"}},"#,
            r#""per_request_limits":null,"knowledge_cutoff":"2025-01-01"}}"#
        ),
        i = i,
        desc = desc,
        bench = bench
    )
}

/// 一份贴近真实的聚合器响应体，约 1.6 KB/条，其中绝大部分字段被忽略。
fn aggregator_body(records: usize) -> String {
    let desc = "A capable general-purpose model with a long context window. ".repeat(6);
    let bench = "Scores are self-reported by the vendor and not independently verified. ".repeat(3);
    let mut body = String::from(r#"{"data":["#);
    for i in 0..records {
        if i > 0 {
            body.push(',');
        }
        body.push_str(&aggregator_record(i, &desc, &bench));
    }
    body.push_str("]}");
    body
}

#[test]
fn parsing_a_model_list_does_not_retain_the_fields_it_ignores() {
    if rss_bytes().is_none() {
        eprintln!("no /proc — skipping the resident-memory probe");
        return;
    }

    // 预热解析路径与分配器的 arena，这样下面的读数反映的是这份 body 的
    // 成本，而不是一次性的首次触页。
    let warmup = aggregator_body(20);
    drop(zeroth::llm::models::parse_models(&warmup, "openrouter").expect("parses"));
    drop(warmup);

    let body = aggregator_body(417);
    let body_len = body.len();
    let before = rss_bytes().expect("rss");

    let models = zeroth::llm::models::parse_models(&body, "openrouter").expect("parses");
    let after = rss_bytes().expect("rss");

    assert_eq!(models.len(), 417, "every record is listed");
    assert_eq!(models[0].context, Some(262_144), "the kept fields are read");
    drop(models);

    // 选择器留下的只是 id、名称和一把三档的努力程度，占 body 的几个百分点。
    // 被替换掉的 `serde_json::Value` DOM 会吃掉约十倍 body 的常驻内存且不
    // 归还——那正是一次 `/model` 永久多占 8.7 MB 的来源。这里按“一份 body”
    // 给预算：对逐条解析来说绰绰有余，对 DOM 来说差一个数量级。
    let growth = after.saturating_sub(before);
    assert!(
        growth < body_len,
        "parsing a {body_len}-byte model list grew the resident set by {growth} bytes \
         — the ignored fields are being materialised on the heap"
    );
}
