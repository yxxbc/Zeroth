//! 集成测试：一个正在流式写入的 `write` 调用，其内存开销必须与它的单元格
//! **显示**的内容成正比——开头与最新的各十行——而不是与正在写入的文件成
//! 正比。
//!
//! 旧实现把着色过的每一行都留着：每行约 0.9 KB 的样式片段，是文件本身的
//! 约 19 倍，而且只要这次调用还活着就一直留着。glibc 不会把用过的页还给系
//! 统，于是一次 2,000 行的写入会让应用在余下的会话里一直大出约 2.3 MB，
//! 5,000 行的那次则约 5.8 MB。
//!
//! 之所以写成集成测试：读数是进程级的，独占一个测试二进制、旁边没有别的
//! `#[test]` 在跑，才不会被干扰。

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use zeroth::app::App;
use zeroth::stream::ToolCallFragment;

/// 进程的常驻集（字节）；没有 `/proc` 时返回 `None`，此时跳过探测而不是对
/// 着噪声断言。
fn rss_bytes() -> Option<usize> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let field = status.lines().find_map(|l| l.strip_prefix("VmRSS:"))?;
    let kb: usize = field.trim().trim_end_matches(" kB").trim().parse().ok()?;
    Some(kb * 1024)
}

/// 造 `lines` 行普通 Python——每行几个语法 token，正是模型写东西的形状。
fn source(lines: usize) -> String {
    let mut out = String::new();
    for i in 1..=lines {
        out.push_str(&match i % 4 {
            1 => format!("def handler_{i}(alpha, beta, gamma=None):\n"),
            2 => format!("    value = compute(alpha, beta) + {i}  # step {i}\n"),
            3 => format!("    if value > {}: return \"over-{i}\"\n", i * 3),
            _ => format!("    return [value, {i}, 'item-{i}'] if gamma else value\n"),
        });
    }
    out
}

/// 按模型发来的样子编码一次 `write` 调用的参数。
fn write_arguments(path: &str, content: &str) -> String {
    serde_json::to_string(&serde_json::json!({"path": path, "content": content}))
        .expect("the arguments encode")
}

/// 把 `arguments` 每八字节切一片喂进流里，每喂八片就按帧循环的做法重绘一次
/// 实时区域。
fn stream_write(app: &mut App, arguments: &str, area: Rect, buf: &mut Buffer) {
    for (k, piece) in arguments.as_bytes().chunks(8).enumerate() {
        app.push_tool_call_fragment(&ToolCallFragment {
            index: 0,
            name: if k == 0 { "write" } else { "" }.to_string(),
            arguments: String::from_utf8(piece.to_vec()).expect("ASCII"),
        });
        if k % 8 == 0 {
            buf.reset();
            zeroth::ui::render_live(area, buf, app);
        }
    }
    buf.reset();
    zeroth::ui::render_live(area, buf, app);
}

/// 缓冲区上显示的全部内容，逐行拼起来。
fn screen(buf: &Buffer) -> String {
    let area = buf.area;
    let mut out = String::new();
    for y in 0..area.height {
        for x in 0..area.width {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

#[test]
fn a_streaming_write_holds_what_its_cell_shows_not_the_whole_file() {
    if rss_bytes().is_none() {
        eprintln!("no /proc — skipping the resident-memory probe");
        return;
    }
    let area = Rect::new(0, 0, 120, 40);
    let mut buf = Buffer::empty(area);
    let mut app = App::new();

    // 先用一次小写入走同一条路径：分词表和高亮语法是进程级、首次使用时才
    // 加载的，在这个预览出现之前每个被高亮的单元格都在替它们付账。
    app.begin_stream();
    stream_write(
        &mut app,
        &write_arguments("warm.py", &source(20)),
        area,
        &mut buf,
    );
    let _ = app.finish_stream();
    app.begin_stream();

    // 流里模型那一侧的内容先备好再取读数：这里只量应用替它留了多少。
    let content = source(5_000);
    let arguments = write_arguments("big.py", &content);
    let before = rss_bytes().expect("rss");
    stream_write(&mut app, &arguments, area, &mut buf);
    let after = rss_bytes().expect("rss");

    // 确认它确实在预览这个文件：最新的一行就在屏上。
    let shown = screen(&buf);
    assert!(
        shown.contains("5000 ") && shown.contains("Write(big.py)"),
        "the strip does not show the streaming file:\n{shown}"
    );

    // 单元格只显示二十行，旁边还必须留一份解码后的文件和高亮器状态。预算
    // 给到四份文件大小：对上述开销绰绰有余，又只有“逐行全留”那 ~19 份的
    // 五分之一。
    let growth = after.saturating_sub(before);
    let budget = 4 * content.len();
    assert!(
        growth < budget,
        "streaming a {}-byte write grew the resident set by {growth} bytes \
         (budget {budget}) — the preview is holding colours for lines its cell \
         cannot show",
        content.len()
    );
}
