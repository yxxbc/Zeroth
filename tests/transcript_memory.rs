//! 集成测试：预热过的 Ctrl+O 记录视图，在经历多轮代码生成之后，仍必须只
//! 保留压缩后的行，而不是把每一份输出都摊开留存。
//!
//! 常驻内存读数是进程级的，所以本文件单独成二进制、单独运行。

use zeroth::app::App;
use zeroth::llm::tools::{DIFF_MAX_LINES, write_report};
use zeroth::ui::TranscriptCache;

/// 记录的渲染宽度。
const WIDTH: u16 = 120;
/// 参与测量的代码生成轮数。
const TURNS: usize = 12;

/// 读 VmRSS 并换算成字节；没有 `/proc` 时返回 `None`，探测随即跳过。
fn rss_bytes() -> Option<usize> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let field = status
        .lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))?;
    Some(field.split_whitespace().next()?.parse::<usize>().ok()? * 1024)
}

/// 造一份 `lines` 行的 TS 源文件正文。
fn source(lines: usize) -> String {
    (0..lines)
        .map(|i| {
            format!("    return {{ id: {i}, title: 'Task {i}', done: false, priority: 2 }};\n")
        })
        .collect()
}

/// 让 `app` 完整走一次 Write 工具的开始与结束，写入 `tasks-{file}.ts`。
fn record_write(app: &mut App, file: usize, content: &str) {
    let path = format!("tasks-{file}.ts");
    app.start_tool("Write", &path, None);
    app.end_tool(&write_report(&path, content), true);
}

#[test]
fn warmed_codegen_transcript_retains_compact_rows_across_turns() {
    let Some(_) = rss_bytes() else {
        eprintln!("no /proc — skipping the resident-memory probe");
        return;
    };

    let mut app = App::new();
    let mut cache = TranscriptCache::new();
    // 先让语法高亮与主题加载完，之后的增长才只反映记录本身。
    record_write(&mut app, 0, &source(10));
    cache.warm(&app, WIDTH);

    let content = source(800);
    let before = rss_bytes().expect("rss");
    for file in 1..=TURNS {
        record_write(&mut app, file, &content);
        cache.warm(&app, WIDTH);
    }
    let after = rss_bytes().expect("rss");
    let growth = after.saturating_sub(before);

    // 预算覆盖编号输出、压缩后的 span/text，以及渲染单条记录时分配器留下
    // 的余量。旧实现为每个语法 token 单独存 Line/Span/String，要超出好几
    // 倍；但为了压进预算而丢弃输出是不允许的。
    let budget = 7 * TURNS * content.len();
    eprintln!("transcript: {growth} resident bytes; budget {budget}");
    assert!(
        growth < budget,
        "warming 12 code-generation results grew RSS by {growth} bytes \
         (budget {budget}) — expanded transcript spans are retained"
    );

    // 写入报告自己已经把编号正文截到 DIFF_MAX_LINES；压缩之后每一条记录
    // （连同它的截断提示）都必须还在。
    assert!(cache.line_count(&app, WIDTH) > TURNS * DIFF_MAX_LINES);
    let lines = cache.lines(&app, WIDTH);
    let text: String = lines.iter().map(ToString::to_string).collect();
    for file in 1..=TURNS {
        assert!(text.contains(&format!("Write(tasks-{file}.ts)")));
    }
    assert_eq!(text.matches("… 400 more lines").count(), TURNS);
}
