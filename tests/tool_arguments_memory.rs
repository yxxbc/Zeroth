//! 集成测试：同一份编码任务的多次请求快照必须共享生成出来的工具参数，
//! 而不是各自复制一份大字符串。
//!
//! 读数取自整个进程的常驻内存，因此单独放在一个测试二进制里，避免别的
//! 测试在同进程里干扰测量。

use zeroth::llm::{ChatMessage, ToolCallSpec};

/// 单行生成代码的模板；重复它把参数撑到源码量级。
const SOURCE_ROW: &str = "const task = { title: 'Plan project', done: false };\\n";

/// 目标大小（6 MiB 上下），比任何真实的单文件写入都大。
const SOURCE_BYTES: usize = 6 * 1024 * 1024;

/// 从 `/proc/self/status` 读 VmRSS 并换算成字节；非 Linux 上返回 `None`，
/// 调用方据此跳过探测而不是对着噪声断言。
fn rss_bytes() -> Option<usize> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let field = status
        .lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))?;
    let kib: usize = field.split_whitespace().next()?.parse().ok()?;
    Some(kib * 1024)
}

/// 构造一份 `write` 工具调用的参数：一个 `tasks.tsx` 的 JSON 外壳，正文
/// 反复填充到 [`SOURCE_BYTES`] 以上。
fn generated_write_arguments() -> String {
    let mut out = String::with_capacity(SOURCE_BYTES + 128);
    out.push_str(r#"{"path":"tasks.tsx","content":""#);
    while out.len() < SOURCE_BYTES {
        out.push_str(SOURCE_ROW);
    }
    out.push_str("\"}");
    out
}

#[test]
fn request_snapshots_share_large_write_arguments() {
    if rss_bytes().is_none() {
        eprintln!("no /proc — skipping the resident-memory probe");
        return;
    }

    // 在取基线读数之前先把这份大参数一次性备好：这里若还留着临时缓冲，
    // 它们会替被测量的那几次复制买单，读数就失真了。
    let call = ToolCallSpec::function("write_tasks", "write", generated_write_arguments());
    let messages = vec![ChatMessage::assistant_tool_calls("", vec![call])];
    let before = rss_bytes().expect("RSS");

    // 活跃对话会被复制成保留的 wire 前缀、每一轮的请求体、以及显式的
    // prompt-caching 标记；这些副本在测量时全都还活着。
    let snapshots: Vec<_> = (0..4).map(|_| messages.clone()).collect();
    let growth = rss_bytes().expect("RSS").saturating_sub(before);

    for snapshot in &snapshots {
        assert_eq!(snapshot, &messages, "the verbatim arguments stay intact");
    }

    eprintln!("four source-sized request snapshots: {growth} bytes resident growth");
    // 共享语义下四份快照只增加指针级开销；一旦每个请求都复制生成源码，
    // 增量会以 MiB 计。
    assert!(
        growth < 2 * 1024 * 1024,
        "four snapshots grew RSS by {growth} bytes — generated source is \
         being copied for each request instead of shared"
    );
}
