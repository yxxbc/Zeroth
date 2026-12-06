//! **实时流式渲染管线**的压力测试：真实模型回复会经过的每一条路径——敌意
//! 内容（控制字符、CRLF、ANSI 转义、零宽/BiDi 码点、emoji/CJK、畸形 markdown）、
//! 所有分块边界，以及大体积数据。
//!
//! 差分装置仿照 `stream_render.rs` 的语料测试：对每个字符前缀，已提交行必须是
//! 批量渲染稳定前缀的扩展，而且滚动区加条带必须合起来显示完整回复
//! （`committed ++ preview == assistant_lines(prefix)`，即共享前沿）——区别在于
//! 输入是*机器生成*的片段汤，人手没预料到的组合也能被覆盖。相关不变量见
//! `docs/ui/markdown.md` 与 CLAUDE.md 第 2 条。

use super::*;
use crate::ui::live::preview_lines;

/// 确定性伪随机源（xorshift64*）：同一颗种子总能复现失败，打印的种子就是重跑
/// 所需的全部线索。
struct Dice(u64);

impl Dice {
    fn roll(&mut self) -> u64 {
        let mut v = self.0;
        v ^= v >> 12;
        v ^= v << 25;
        v ^= v >> 27;
        self.0 = v;
        v.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, limit: usize) -> usize {
        (self.roll() % limit as u64) as usize
    }
}

/// 恶意流可能逐块送来的片段：散文、未闭合的强调与围栏、表格残片、控制字符、
/// ANSI 颜色、零宽与 BiDi 码点、宽字形，以及各种边界形式的块容器。
const SOUP: &[&str] = &[
    // —— 普通散文与长词 ——
    "plain words here",
    "wrapping prose that runs long enough to cross a narrow width",
    "supercalifragilisticexpialidocious_a_very_long_single_word_that_hard_breaks",
    "snake_case_word_here",
    "Title text",
    "a | b pipe prose",
    "http://example.com/a/very/long/url/that/wraps/across/rows?with=query&and=more",
    // —— 强调与行内标记 ——
    "**bold",
    "**closed bold**",
    "*ital",
    "~~strike",
    "\\*not bold\\*",
    "**bold**.",
    "***both***",
    "**x *y***",
    "`tick",
    "`span`",
    "``double `nested` span``",
    "--",
    "-",
    "---",
    "***",
    "___",
    "===",
    "\\",
    // —— 链接与图片 ——
    "[link](http://e/x)",
    "[open link](http://e/",
    "![img](u)",
    "<http://e.com>",
    "[ref][label]",
    "[a [b] c](u)",
    "[![alt](i)](u)",
    "<me@e.co>",
    "<http://unclosed",
    "&amp;",
    "&#x2014;",
    "&nbs",
    // —— 表格与围栏 ——
    "| a | b |",
    "|---|---|",
    "|:-:|--:|",
    "| cell | 🎮 wide |",
    "| `a|b` | c |",
    "||||",
    "|---|",
    "  ---|---",
    "  1 | 2",
    "  | x | y |",
    "```rust",
    "```",
    "~~~",
    "~~~js",
    "``` `tick` in info",
    "  ```py",
    "  ```",
    "\t```",
    "\t| t | u |",
    // —— 代码与缩进 ——
    "fn call(",
    "let s = \"unterminated",
    "    indented code",
    "\t tab lead",
    "\t\tdeep tab indent",
    "      indented code line",
    "      deep continuation",
    "  lazy continuation",
    "        - eight space bullet",
    // —— 标题与引用 ——
    "# Heading",
    "####",
    "####### seven",
    "## closed ##",
    "  ### short heading",
    "> quote",
    "> > nested quote",
    ">",
    "  > short quote",
    "> - quoted item",
    ">\t- tab in a quote",
    // —— 列表 ——
    "- item",
    "1. numbered",
    "12345",
    "999999999. huge ordinal",
    "1) paren ordinal",
    "1.",
    "10)",
    "+",
    "- - -",
    "- [ ] task",
    "- [x]",
    "1. [x] done",
    "  - two-space child",
    "   1. three-space ordered",
    " - one-space child",
    " 2. one-space ordered",
    "\t- tab child",
    "-\ttab after a marker",
    // —— 宽字形、组合与双向文本 ——
    "🎮🚀",
    "❤️ vs16",
    "👨\u{200D}👩\u{200D}👧\u{200D}👦 family",
    "世界你好",
    "ｶ\u{FF9E} dakuten",
    "e\u{301} combining",
    "a\u{301}\u{302}\u{303} stacked marks",
    "aaa\u{1F3AE}aaa",
    "مرحبا שלום",
    "\u{200B}zero\u{200B}width",
    "\u{202E}rlo\u{202C}",
    "text\u{200D}zwj",
    // —— 控制字符与空白 ——
    "\x1b[31mansi red\x1b[0m",
    "bell\x07 char",
    "nul\0 char",
    "carriage\rreturn",
    "   ",
    "\t",
    // —— 其他块边缘 ——
    "<div>html block</div>",
    "\\| escaped pipe",
];

/// 拼接片段用的分隔符：决定块边界落在哪里。
const GLUE: &[&str] = &[" ", "\n", "\n\n", "", "\r\n", "\n\n\n"];

/// 生成一份随机的敌意文档。
fn soup_document(dice: &mut Dice) -> String {
    let pieces = 4 + dice.below(10);
    let mut doc = String::new();
    for step in 0..pieces {
        if step != 0 {
            doc.push_str(GLUE[dice.below(GLUE.len())]);
        }
        doc.push_str(SOUP[dice.below(SOUP.len())]);
    }
    doc
}

/// 一行渲染结果，按**屏幕上会看到的一切**比较：文字、前后景、修饰符，以及
/// `underline_color`——在这里它不是装饰，而是 **OSC 8 链接的载体**（`ui::inline`
/// 用它记录驻留 id，`term::draw_cells` 据此给链接加括号，见 `docs/ui/links.md`）。
/// 若忽略它，批量与流式在链接驻留上的分歧就会被放过：字面相同，但一边建了链接。
type Row = (
    String,
    Option<Color>,
    Modifier,
    Option<Color>,
    Option<Color>,
);

/// 带样式的整行是否为空白（所有 span 都只含空白）。
fn blank_row(row: &[Row]) -> bool {
    row.iter().all(|(text, ..)| text.trim().is_empty())
}

/// 把一行拆成可比较的样式元组。
fn styled(line: &Line) -> Vec<Row> {
    line.spans
        .iter()
        .map(|span| {
            (
                span.content.to_string(),
                span.style.fg,
                span.style.add_modifier,
                span.style.bg,
                span.style.underline_color,
            )
        })
        .collect()
}

/// 批量收集带样式的行。
fn styled_all(lines: &[Line]) -> Vec<Vec<Row>> {
    lines.iter().map(styled).collect()
}

/// 批量收集纯文字的行。
fn plain_all(lines: &[Line]) -> Vec<String> {
    lines.iter().map(plain).collect()
}

/// 在宽度 `width` 下让 [`StreamRender`] 遍历 `full` 的**所有字符前缀**，与批量
/// 渲染逐项比对，检验流式渲染的三条不变量：
///
/// 1. 已提交的每一行都是最终渲染的稳定前缀；
/// 2. **滚动区与条带合起来正好是当前的回复**（`committed ++ preview ==
///    assistant_lines(prefix)`）——这比“预览是后缀”强：后者在最后一行出现于
///    预览时就成立，哪怕它上面的行哪里都没显示；
/// 3. 提交加上 `finish` 能重建整条回复。
///
/// 失败信息带上 `ctx`、前缀、宽度和完整文档，便于复现。
fn assert_stream_matches_batch(full: &str, width: u16, ctx: &str) {
    let expected = styled_all(&message_lines(Role::Assistant, full, width));
    let mut render = StreamRender::new();
    let mut committed: Vec<Vec<Row>> = Vec::new();
    let mut previous_strip = 0usize;
    for cut in 1..=full.len() {
        if !full.is_char_boundary(cut) {
            continue;
        }
        let prefix = &full[..cut];
        let fresh = render.commit(prefix, width);
        let fresh_rows = fresh.len();
        committed.extend(fresh.iter().map(styled));
        assert!(
            committed.len() <= expected.len() && committed[..] == expected[..committed.len()],
            "{ctx}: committed row diverged under {prefix:?} (w={width})\nfull doc: {full:?}\n got {committed:?}\nwant a prefix of {expected:?}"
        );
        let batch = styled_all(&message_lines(Role::Assistant, prefix, width));
        let strip = styled_all(&render.preview(prefix, width, usize::MAX));
        // 不满足于“批量渲染的后缀”：滚动区加条带必须与批量渲染完全相等。
        // 只查后缀会放过两种错误——条带只显示 `commit` 整体扣留的源行中的一行，
        // 中间的行无处可见；或预览重复了滚动区已显示的行。只有等值才真正钉住
        // 共享前沿（`docs/ui/markdown.md`，*Scrollback and the strip share one frontier*）。
        let mut on_screen = committed.clone();
        on_screen.extend(strip.iter().cloned());
        // 唯一的宽容（`matches_up_to_padding`）：两个 token 之间条带用空白行补齐
        // 而不收缩（`docs/ui/slow-stream.md`），而批量渲染会裁掉尾部空行。
        assert!(
            matches_up_to_padding(&on_screen, &batch, |row| blank_row(row)),
            "{ctx}: scrollback + strip must equal the reply so far at {prefix:?} (w={width}):\n             committed {committed:?}\npreview {strip:?}"
        );
        // 没有提交时，条带也绝不能变矮：区域按内容锚定，离开预览的行必须
        // 进入了滚动区，否则边框会向上跳（慢模型在每个围栏处都会现形的抖动，
        // 见 `docs/ui/slow-stream.md`）。
        assert!(
            strip.len() + fresh_rows >= previous_strip,
            "{ctx}: the strip shrank from {previous_strip} to {} rows while only {fresh_rows} row(s) committed at {prefix:?} (w={width}): the box would hop up",
            strip.len()
        );
        previous_strip = strip.len();
    }
    committed.extend(render.finish(full, width).iter().map(styled));
    assert_eq!(
        committed, expected,
        "{ctx}: reconstruct {full:?} (w={width})"
    );
}

#[test]
fn fuzz_stream_render_agrees_with_batch_on_hostile_soup() {
    // 300 份随机文档 × 4 种宽度，逐个字符前缀比对：无论片段怎样交错，滚动区
    // 与条带都不得偏离批量渲染。种子固定，失败可点名具体文档。历史上更深的
    // 扫描（不同种子、至多 2500 份 × 9 宽度）随语料扩充持续通过；现在的规模
    // 是为了让套件保持轻快。
    let mut dice = Dice(0x5EED_CAFE_F00D_0001);
    for case in 0..300 {
        let doc = soup_document(&mut dice);
        for width in [2u16, 3, 11, 38] {
            assert_stream_matches_batch(&doc, width, &format!("fuzz case {case}"));
        }
    }
}

#[test]
fn a_streaming_url_never_commits_a_plain_styled_prefix() {
    // 自动链接不稳定的最小复现，由模糊测试发现：裸 URL 逐字符流入。只有协议
    // 和主体都够长才算链接（"ht" 是散文，"http://e" 是链接），整个词随之重新
    // 着色——窄宽度下若把折行前缀当散文提交，之后重绘成蓝色下划线就会污染
    // 不可变的滚动区。行尾仍可能长成 URL 时，尾行必须扣留（`docs/ui/links.md`）。
    let full = "see\nhttp://example.com/path more";
    for width in [3u16, 6, 24] {
        assert_stream_matches_batch(full, width, "streaming url");
    }
    // 行尾标点的岔口：句点在行尾时属于散文（"…e." 折成 "…e"），"…e.com"
    // 一到就并入 URL。
    assert_stream_matches_batch("go to http://e.com/x now", 4, "url dot flip");
}

#[test]
fn a_prose_line_growing_a_pipe_never_becomes_a_table_header() {
    // 无表头表格的追溯翻转，也是模糊测试抓到的：散文行先被提交，随后 ` | b`
    // 流入且下一行是分隔符——按 GFM 允许省略前导竖线的规则，整行会回头变成
    // 表头并按网格重画，已提交的散步行就成了孤儿。任何增长中的散文行都可能
    // 这样，所以表头候选必须带前导 `|`（模型本来就常这么写）：带竖线的散文
    // 在批量与流式下都保持散文，差分不变量每个前缀都成立。
    let doc = "prose grows a pipe | later\n|---|---|\n| 1 | 2 |\nend";
    for width in [2u16, 8, 40] {
        assert_stream_matches_batch(doc, width, "headerless flip");
    }
    let rows = plain_all(&message_lines(Role::Assistant, doc, 40));
    assert!(
        rows.iter()
            .any(|row| row.contains("prose grows a pipe | later")),
        "the pipe-carrying prose line stays literal prose: {rows:?}"
    );
    assert!(
        !rows.iter().any(|row| row.contains('┌')),
        "no grid is fabricated from a headerless candidate: {rows:?}"
    );
    // 紧跟着的前导竖线表格仍照常工作。
    let table = "data:\n| a | b |\n|---|---|\n| 1 | 2 |\ndone";
    for width in [8u16, 40] {
        assert_stream_matches_batch(table, width, "leading-pipe table");
    }
}

#[test]
fn blank_code_rows_before_a_closing_fence_never_over_commit() {
    // 尾部空行的翻转（模糊测试）：空行在未闭合围栏里流入，按内容处理，过去
    // 会立刻提交；收尾围栏随后到达且后面没有内容，这些空行变成消息尾部空行，
    // 批量渲染会裁掉。滚动区于是留下重绘时会被丢弃的空行。前沿空行必须扣留，
    // 直到后面出现非空代码（成为内部空行，两边都保留）或回复结束（`finish`
    // 只在围栏仍打开时保留，与 `assistant_lines` 一致）。
    let cases = [
        (
            "```\nx\n\n\n```",
            "blanks turn trailing at the close → trimmed",
        ),
        ("```\nx\n\n\ny\n```", "interior blanks → kept as code rows"),
        ("intro\n```\ncode\n\n", "reply ends inside the fence → kept"),
        ("a\n\n```\n世界\n**b\n\n```", "the original fuzz shape"),
    ];
    for (doc, label) in cases {
        for width in [2u16, 10, 40] {
            assert_stream_matches_batch(doc, width, label);
        }
    }
}

#[test]
fn crlf_reply_renders_like_its_lf_twin() {
    // 回显 Windows 文件的模型（或把行尾统一成 CRLF 的提供方）会流出 `\r\n`。
    // CRLF 回复的渲染必须与 LF 版本**逐格相同**——`\r` 属于行尾而不是内容：
    // 围栏照常开合，`---` 仍是分隔线，滚动区、Ctrl+O 转录和 `/copy` 单元格里
    // 都不会混进多余的 CR。
    let lf_docs = [
        "a\n\n---\n\nb",
        "```rust\nlet x = 1;\n```\nafter",
        "| a | b |\n|---|---|\n| 1 | 2 |\ndone",
        "# Title\n- item one\n- item two\n> quoted",
        "intro\n\n    indented code\n\nback",
        "***\nmiddle\n___",
    ];
    for lf in lf_docs {
        let crlf = lf.replace('\n', "\r\n");
        for width in [12u16, 40] {
            let want = styled_all(&message_lines(Role::Assistant, lf, width));
            let got = styled_all(&message_lines(Role::Assistant, &crlf, width));
            assert_eq!(
                got, want,
                "CRLF twin diverged from LF for {lf:?} (w={width})"
            );
        }
    }
}

#[test]
fn crlf_reply_streams_prefix_stable_too() {
    // CRLF 回复流式期间差分不变量同样成立，包括一行的 `\r` 已到、`\n` 未到的
    // 那个中间状态。
    for lf in [
        "a\n\n---\n\nb",
        "```python\ndef f():\n    return 1\n```\ndone",
        "| a | b |\n|---|---|\n| 1 | 2 |\nend",
    ] {
        let crlf = lf.replace('\n', "\r\n");
        for width in [4u16, 24] {
            assert_stream_matches_batch(&crlf, width, "crlf stream");
        }
    }
}

#[test]
fn hostile_control_chars_never_reach_painted_cells() {
    // 已提交行按 `term::write_above` 的方式栅格化（`Paragraph::render` 进
    // `Buffer`），凡落进单元格的字符都不得是 C0 控制符、ESC 或 BiDi 覆盖：
    // 裸 ESC/CR 打到终端会弄乱屏幕（串色、光标乱跳），RLO 还能伪装整行。
    // 目前这靠 ratatui 的零宽过滤保证；此处把性质钉住，以免将来换成自绘时失守。
    let hostile = "prose \x1b[31mred\x1b[0m mid\rcr bell\x07 nul\0 \u{202E}rlo\u{202C}\n\
                   ```sh\necho \x1b[1mbold\x1b[0m\r\ndone\r\n```\n\
                   tail \u{200B}zero\u{200B}";
    for width in [10u16, 40] {
        let painted = message_lines(Role::Assistant, hostile, width);
        let viewport = Rect::new(0, 0, width, painted.len() as u16);
        let mut buffer = Buffer::empty(viewport);
        Paragraph::new(painted).render(viewport, &mut buffer);
        for cell in &buffer.content {
            let symbol = cell.symbol();
            let forbidden = |c: char| {
                c.is_control() || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
            };
            assert!(
                !symbol.chars().any(forbidden),
                "a control/BiDi char reached a painted cell: {symbol:?}"
            );
        }
    }
}

/// 造一条大型围栏代码回复：`painted` 行像模像样的 Rust 代码。
fn big_code_doc(painted: usize) -> String {
    let mut doc = String::from("Here is the generated module:\n```rust\n");
    for i in 0..painted {
        doc.push_str(&format!(
            "fn generated_function_{i}(arg: usize) -> usize {{ arg + {i} }} // line {i}\n"
        ));
    }
    doc.push_str("```\nAll done.\n");
    doc
}

#[test]
fn huge_code_reply_streams_in_linear_time() {
    // 约 250 KB 的语法高亮回复按小块流入时必须保持 O(回复)：每块提交只允许
    // 触碰新到的尾部。宽松的时限不是基准测试，而是抓整篇重渲染的回归——
    // 那种 O(回复²) 的写法在这个体量要跑好几分钟。
    let doc = big_code_doc(3500);
    assert!(doc.len() > 250_000, "the fixture is large: {}", doc.len());
    let width = 80u16;
    let start = std::time::Instant::now();
    let mut render = StreamRender::new();
    let mut rows = 0usize;
    let mut cut = 0usize;
    while cut < doc.len() {
        cut = cut.saturating_add(96).min(doc.len());
        while !doc.is_char_boundary(cut) {
            cut += 1;
        }
        rows += render.commit(&doc[..cut], width).len();
    }
    rows += render.finish(&doc, width).len();
    let elapsed = start.elapsed();
    println!("streamed {} bytes → {rows} rows in {elapsed:?}", doc.len());
    assert_eq!(
        rows,
        message_lines(Role::Assistant, &doc, width).len(),
        "the streamed rows reconstruct the reply"
    );
    assert!(
        elapsed < std::time::Duration::from_secs(20),
        "streaming a 250 KB code reply took {elapsed:?} — the incremental \
         renderer has gone quadratic"
    );
}

#[test]
fn huge_single_line_reply_stays_responsive() {
    // 病态流：一整条巨大的源行（压缩 JSON、base64 转储）且**没有换行**——
    // 它永远没有“完成”的时刻，每次提交都要重查整个尾行。每块的工作量必须有界，
    // 事件循环才能继续动画：约 130 KB、4000 块的流要远低于时限完成。这是
    // 防止每块 O(行) 的工作把长单行回复变成冻结界面的护栏（修复前总计约 39 秒，
    // 修复后约 0.2 秒）。URL 也混在其中，让“形成中 URL 扣留”的扫描计入实测成本
    // （它在尾行每次提交时都会运行）。
    let word = "{\"u\":\"http://e.com/a\",\"n\":12345}, ";
    let doc: String = word.repeat(3900);
    let width = 80u16;
    let mut render = StreamRender::new();
    let start = std::time::Instant::now();
    let mut worst = std::time::Duration::ZERO;
    let mut rows = 0usize;
    let mut cut = 0usize;
    while cut < doc.len() {
        cut = cut.saturating_add(32).min(doc.len());
        while !doc.is_char_boundary(cut) {
            cut += 1;
        }
        let frame = std::time::Instant::now();
        rows += render.commit(&doc[..cut], width).len();
        worst = worst.max(frame.elapsed());
    }
    rows += render.finish(&doc, width).len();
    let elapsed = start.elapsed();
    println!(
        "single-line: {} bytes, {} commits → {rows} rows in {elapsed:?} (worst commit {worst:?})",
        doc.len(),
        doc.len() / 32,
    );
    assert_eq!(
        rows,
        message_lines(Role::Assistant, &doc, width).len(),
        "the streamed rows reconstruct the reply"
    );
    assert!(
        elapsed < std::time::Duration::from_secs(10),
        "streaming a 130 KB single-line reply took {elapsed:?} — per-chunk \
         work on the trailing line has gone quadratic"
    );
}

#[test]
fn preview_of_a_growing_code_line_is_bounded() {
    // 条带预览每个动画帧都会执行（约 30 次/秒）。巨大的代码行流入时（代码内
    // 的尾行提交被扣留，但仍会喂给预览的克隆），每次预览都要高亮尾行——即便
    // 是夸张的 64 KB 行，也必须轻松落在帧预算内。
    let mut doc = String::from("```json\n");
    doc.push_str(&"{\"k\":123,\"deep\":[1,2,3]},".repeat(2500));
    let width = 80u16;
    let mut render = StreamRender::new();
    let _ = render.commit(&doc, width);
    let frames = 10;
    let start = std::time::Instant::now();
    for _ in 0..frames {
        assert!(!render.preview(&doc, width, 6).is_empty());
    }
    let per_frame = start.elapsed() / frames;
    println!("preview of a 62 KB code line: {per_frame:?} per frame");
    assert!(
        per_frame < std::time::Duration::from_millis(150),
        "a single preview took {per_frame:?} — the strip redraw would starve \
         the event loop"
    );
}

#[test]
fn the_commit_amortizer_never_hides_rows_from_the_screen() {
    // 两处修复之间的互动。尾行很大时 `commit` 会摊销求值（TAIL_EVAL_MIN），
    // 因此在机器转储行上会有一段时间**什么都不提交**——`preview` 正是让这些
    // 行留在屏上的机制，因为它返回整段未提交尾部，而不是只取一行。旧的单行
    // 预览下，摊销器会把增长中的 4 KB+ 行除最后一行外全部抹掉；共享前沿下，
    // 条带恰好补上滚动区缺的部分，回复始终完整。
    //
    // 这里用**真实**的条带上限（而非 usize::MAX）：超过上限后条带尾随，契约
    // 变为“滚动区 + 条带不丢上限刻意滚掉的内容”，即未提交尾部放得下时
    // visible == batch，否则预览始终是批量渲染自己的尾部。
    let width = 60u16;
    let cap = 12usize;
    let mut doc = String::from("intro line\n");
    let sentence = "the quick brown fox jumps over the lazy dog again and again ";
    doc.push_str(&sentence.repeat(120));
    let mut render = StreamRender::new();
    let mut committed: Vec<String> = Vec::new();
    let mut saw_gap = false;
    let mut cut = 0usize;
    while cut < doc.len() {
        cut = cut.saturating_add(64).min(doc.len());
        while !doc.is_char_boundary(cut) {
            cut += 1;
        }
        let prefix = &doc[..cut];
        let before = committed.len();
        committed.extend(plain_all(&render.commit(prefix, width)));
        let sample = plain_all(&render.preview(prefix, width, cap));
        let batch = plain_all(&message_lines(Role::Assistant, prefix, width));
        // 摊销器确实介入了：某块没有提交任何行，而渲染已越过已提交前沿。
        if before == committed.len() && committed.len() < batch.len() {
            saw_gap = true;
        }
        assert!(
            sample.len() <= batch.len() && sample[..] == batch[batch.len() - sample.len()..],
            "the preview must be the batch render's tail at {} bytes: got {sample:?}",
            prefix.len()
        );
        let visible = committed.len() + sample.len();
        assert!(
            visible == batch.len() || sample.len() == cap,
            "rows vanished at {} bytes: {} committed + {} previewed vs {} rendered",
            prefix.len(),
            committed.len(),
            sample.len(),
            batch.len()
        );
    }
    assert!(
        saw_gap,
        "the fixture must actually exercise the amortizer's commit gap"
    );
    committed.extend(plain_all(&render.finish(&doc, width)));
    assert_eq!(
        committed,
        plain_all(&message_lines(Role::Assistant, &doc, width)),
        "the reply still reconstructs exactly"
    );
}

#[test]
fn a_purge_rebuild_plus_the_strip_still_shows_the_whole_reply() {
    // 清除重建路径，屏上前沿测试没有覆盖。清除重建（`/clear`、每次 resize、
    // 历史回退）会丢掉终端滚动区，从 `committed_rows`——**曾经**提交过的行——
    // 重新渲染，同时条带在旁边重绘 `preview`。重建后的屏幕因此是
    // `committed_rows ++ preview`，它必须和实时屏幕一样等于批量渲染；这里若
    // 不一致，回复中途 resize 就会悄悄丢行或重复，而实时断言发现不了
    // （它们从不调用 `committed_rows`）。
    //
    // 嫁接到共享前沿之前的渲染器（b98de61）上，第 0 个用例就会失败：重建屏幕
    // 比批量渲染少两行空行。
    let mut dice = Dice(0xABCD_0000_1234_9999);
    for case in 0..60 {
        let doc = soup_document(&mut dice);
        for width in [3u16, 9, 30] {
            let mut render = StreamRender::new();
            for cut in 1..=doc.len() {
                if !doc.is_char_boundary(cut) {
                    continue;
                }
                let prefix = &doc[..cut];
                let _ = render.commit(prefix, width);
                let _ = render.preview(prefix, width, usize::MAX);
                let mut screen = plain_all(&render.committed_rows(prefix, width));
                screen.extend(plain_all(&render.preview(prefix, width, usize::MAX)));
                let batch = plain_all(&message_lines(Role::Assistant, prefix, width));
                assert!(
                    matches_up_to_padding(&screen, &batch, |row| blank_text(row)),
                    "case {case}: a rebuild at {prefix:?} (w={width}) does not \
                     reconstruct the reply: {screen:?} vs {batch:?}"
                );
            }
        }
    }
}

#[test]
fn a_mid_stream_width_change_reconstructs_the_reply() {
    // 回复流式期间真实 resize：缓存以宽度为键，新宽度下的首次调用会从头重建
    // ——`committed` 归零、`committed_rows` 为空，这正是清除重建后边界层要
    // 重新提交整个半成品的原因（`docs/ui/flicker.md`）。无论如何，流在新宽度
    // 下继续并结束后，抵达滚动区的行必须等于该宽度的批量渲染，旧宽度的片段
    // 一点都不能残留。
    let doc = "intro paragraph that wraps\n\
               ```rust\n\
               fn wide_function_name(a: u32) -> u32 { a }\n\
               ```\n\
               | a | b |\n\
               |---|---|\n\
               | 1 | 2 |\n\
               tail line here";
    for (before, after) in [(60u16, 24u16), (24, 60), (80, 7)] {
        let mut split = doc.len() / 2;
        while !doc.is_char_boundary(split) {
            split += 1;
        }
        let mut render = StreamRender::new();
        // 先用旧宽度送入前半段。
        let mut cut = 0usize;
        while cut < split {
            cut = cut.saturating_add(7).min(split);
            while !doc.is_char_boundary(cut) {
                cut += 1;
            }
            let _ = render.commit(&doc[..cut], before);
            let _ = render.preview(&doc[..cut], before, 8);
        }
        // resize：缓存按新宽度重建，已提交内容清空，边界层会全部重新提交。
        let mut committed = plain_all(&render.committed_rows(&doc[..cut], after));
        assert!(
            committed.is_empty(),
            "a width change invalidates the committed frontier ({before}→{after})"
        );
        while cut < doc.len() {
            cut = cut.saturating_add(7).min(doc.len());
            while !doc.is_char_boundary(cut) {
                cut += 1;
            }
            committed.extend(plain_all(&render.commit(&doc[..cut], after)));
        }
        committed.extend(plain_all(&render.finish(doc, after)));
        let batch = plain_all(&message_lines(Role::Assistant, doc, after));
        assert_eq!(
            committed, batch,
            "the reply must reconstruct at the new width ({before}→{after})"
        );
        // 夹具必须在新宽度下真正渲染出两种扣留构造——围栏与*表格*（以前一个
        // 多余的缩进把表格变成缩进代码，用例就悄悄失效了）。
        assert!(
            batch.iter().any(|row| row.contains('\u{2502}')),
            "the fixture renders a table grid at width {after}: {batch:?}"
        );
    }
}

#[test]
fn a_degenerate_terminal_width_is_survivable() {
    // 平铺式窗口管理器在动画中可能报出 0 列屏幕，`term` 已对 0 行做了防护。
    // 渲染路径在那里绝不能 panic（绘制中 panic 会杀死 TUI 并让终端失去控制），
    // 而且提交的内容仍须与批量渲染一致，这样 resize 回正常宽度时能从一致的
    // 状态重建。
    let mut dice = Dice(0x1111_2222_3333_4444);
    for case in 0..40 {
        let doc = soup_document(&mut dice);
        for width in [0u16, 1] {
            let mut render = StreamRender::new();
            let mut committed: Vec<String> = Vec::new();
            for cut in 1..=doc.len() {
                if !doc.is_char_boundary(cut) {
                    continue;
                }
                let prefix = &doc[..cut];
                committed.extend(plain_all(&render.commit(prefix, width)));
                let _ = render.preview(prefix, width, 4);
            }
            committed.extend(plain_all(&render.finish(&doc, width)));
            assert_eq!(
                committed,
                plain_all(&message_lines(Role::Assistant, &doc, width)),
                "case {case}: width {width} must still reconstruct the reply"
            );
        }
    }
}

#[test]
fn the_strip_redraw_stays_inside_a_frame_on_a_huge_prose_line() {
    // 巨大行故事的另一半，`huge_single_line_reply_stays_responsive` 没有测量：
    // 那个测试只驱动 `commit`，其求值已摊销。绘制 tick 还会调用 `preview`，
    // 而它的 memo 键带尾部长度——每个落在新分块上的帧都会重渲染整条尾行。
    //
    // 巨大的**散文**行是最坏情况：4 KB 的 syntect 上限只管代码行，散文要在
    // 整行上跑 `parse_inline`/`wrap_inline`，那是无上限的 O(行)。一般没法增量
    // 缓存——后到的强调标记会重排已折好的文本，这正是 `commit` 扣留这类行的
    // 原因——所以这是**已知的线性界**，在此钉住而非消除：130 KB 单行回复每帧
    // 几毫秒，相对约 32 ms 的动画节奏仍有余量，下面的上限会抓住退化成可见冻结
    // 的改动。
    //
    // **这条测的是墙钟预算，不是逻辑**（`docs/ui/redesign.md` §1.6 的性能门禁）：
    // 同机并行跑别的任务、或整套测试用 `-j` 抢 CPU 时，最坏那一帧会偶发越过
    // 60 ms；单独跑或机器空闲时稳定通过。看到失败先重跑一次再判断——真正该当
    // 回归处理的 `avg` 那条（25 ms 的平均值不是抖动能翻过去的）。
    let word = "the quick brown fox jumps over the lazy dog and keeps going ";
    let doc: String = word.repeat(2200);
    assert!(doc.len() > 120_000, "the fixture is huge: {}", doc.len());
    let width = 80u16;
    let mut render = StreamRender::new();
    let mut cut = 0usize;
    let mut frames = 0u32;
    let mut total = std::time::Duration::ZERO;
    let mut worst = std::time::Duration::ZERO;
    while cut < doc.len() {
        cut = cut.saturating_add(512).min(doc.len());
        while !doc.is_char_boundary(cut) {
            cut += 1;
        }
        let prefix = &doc[..cut];
        let _ = render.commit(prefix, width);
        let frame = std::time::Instant::now();
        let _ = render.preview(prefix, width, 8);
        let took = frame.elapsed();
        total += took;
        worst = worst.max(took);
        frames += 1;
    }
    let avg = total / frames.max(1);
    println!("huge prose line: {frames} frames, avg {avg:?}, worst {worst:?}");
    assert!(
        avg < std::time::Duration::from_millis(25),
        "the average strip redraw on a 130 KB prose line is {avg:?} — the \
         per-frame preview has regressed badly"
    );
    assert!(
        worst < std::time::Duration::from_millis(60),
        "a single strip redraw took {worst:?} — the draw tick would visibly \
         stall the status animation"
    );
}

// ===== 子代理会话视图的前沿（docs/agents/agent-view-streaming.md） =====

/// [`assert_stream_matches_batch`] 在代理视图里的对应物：把 `full` 逐字符喂进
/// 一个已打开会话视图的 `AgentRun`，用该视图自己的渲染路径提交，并在每个前缀
/// 断言 `committed ++ strip == 此刻的回复`。
///
/// 该视图维护着主条带分支的一份拷贝，出问题的正是这份拷贝——子代理正在形成的
/// 表格一度在屏上哪里都看不到（`docs/agents/agent-view-streaming.md`）。契约与
/// 主视图一致（CLAUDE.md 第 2 条），所以同样吃生成的片段汤，并走真实的
/// `preview_lines` 分发（按 `App::viewed_agent` 路由）。
fn assert_agent_view_matches_batch(full: &str, width: u16, ctx: &str) {
    let mut app = App::new();
    app.begin_stream();
    app.start_agent_group(false, &[spec("a1", "Hostile soup", false)]);
    app.open_agent_view("a1");
    let mut render = StreamRender::new();
    let mut committed: Vec<Vec<Row>> = Vec::new();
    let mut sent = 0usize;
    for cut in 1..=full.len() {
        if !full.is_char_boundary(cut) {
            continue;
        }
        app.apply_agent_event(
            "a1",
            &zeroth_model::events::StreamEvent::Chunk(full[sent..cut].to_string()),
        );
        sent = cut;
        let prefix = &full[..cut];
        committed.extend(render.commit(prefix, width).iter().map(styled));
        let sample = render.preview(prefix, width, usize::MAX);
        // 边界层每帧注入前沿高度；条带会预留同样多的行
        // （`App::set_stream_preview_rows`）。
        app.set_stream_preview_rows(u16::try_from(sample.len()).unwrap());
        let mut on_screen = committed.clone();
        on_screen.extend(
            preview_lines(&app, width, Some(&sample), preview_rows(&app, width))
                .iter()
                .map(styled),
        );
        let batch = styled_all(&message_lines(Role::Assistant, prefix, width));
        assert!(
            matches_up_to_padding(&on_screen, &batch, |row| blank_row(row)),
            "{ctx}: the agent view's scrollback + strip must be its reply so far at {prefix:?} (w={width}): {on_screen:?} vs {batch:?}"
        );
    }
    committed.extend(render.finish(full, width).iter().map(styled));
    let expected = styled_all(&message_lines(Role::Assistant, full, width));
    assert_eq!(
        committed, expected,
        "{ctx}: reconstruct {full:?} (w={width})"
    );
}

#[test]
fn fuzz_the_agent_view_frontier_agrees_with_batch_on_hostile_soup() {
    let mut dice = Dice(0x5EED_A9E7_1234_5678);
    for doc in 0..40 {
        let full = soup_document(&mut dice);
        for width in [20u16, 44, 80] {
            assert_agent_view_matches_batch(&full, width, &format!("agent doc {doc}"));
        }
    }
}

#[test]
fn an_agent_views_live_tool_cell_outranks_its_streaming_frontier() {
    // 条带的分支顺序与主视图相同：真正在执行中的内容才是用户在等的。先流过
    // 文本、随后宣布一个批次的子代理会预览该批次——它扣留的文本没有丢，已在
    // 折叠声明的 flush 点定稿（`AgentRun::will_flush_segment`）。
    let mut app = App::new();
    app.begin_stream();
    app.start_agent_group(false, &[spec("a1", "Mixed round", false)]);
    app.apply_agent_event(
        "a1",
        &zeroth_model::events::StreamEvent::Chunk("thinking out loud".to_string()),
    );
    app.apply_agent_event(
        "a1",
        &zeroth_model::events::StreamEvent::ToolBatch(vec![
            zeroth_model::events::ToolCallSummary {
                call_id: None,
                name: "Bash".to_string(),
                args: "ls".to_string(),
            },
        ]),
    );
    app.open_agent_view("a1");
    let rows = plain_all(&preview_lines(&app, 60, None, preview_rows(&app, 60)));
    assert_eq!(rows[0], "● Bash(ls)", "{rows:?}");
    assert_eq!(rows[1], "  ⎿  Waiting…");
    let run = app.agent("a1").expect("the roster entry");
    assert!(run.streaming.is_none(), "the segment was finalised");
}

#[test]
fn the_markdown_tour_streams_prefix_stable_at_every_width() {
    // 慢流压力演示所用的文档（`docs/ui/slow-stream.md`）：渲染器认识的每种块
    // 都出现在 `scripts/smoke.sh` 第 121 阶段逐 token 流入的那条长纯文本回复里。
    // 冒烟阶段证明*边界*在慢速下撑得住；这里让同一文档接受纯差分不变量，三种
    // 宽度、每个字符前缀——80 列是阶段用的宽度（rust 签名会扣留两行代码），
    // 另外两种更窄（表格退回记录、项目符号折行）。
    let doc = zeroth_model::demo::MARKDOWN_TOUR;
    for width in [20u16, 40, 80] {
        assert_stream_matches_batch(doc, width, "markdown tour");
    }
}

#[test]
fn the_markdown_tour_never_previews_a_committed_row_token_by_token() {
    // 边界层自己的节奏：每流入一片就 `commit`，随后条带的 `preview` 被夹到
    // 80×24 终端活动区能预留的容量——跑在假模型流出的真实 token 尺寸分片上
    // （`stream::tokens`），边界落点因此与慢模型一致。任何时刻都不允许非空的
    // 预览行已经躺在滚动区里（慢流时重复行会在屏上停留很久，让人反复读到），
    // 且受限预览必须始终是未受限预览的最后若干行（尾随，不能取头部）。
    let doc = zeroth_model::demo::MARKDOWN_TOUR;
    let width = 80;
    let cap = 14; // an 80×24 screen less the status, gaps, box and footer
    let mut render = StreamRender::new();
    let mut committed: Vec<Vec<Row>> = Vec::new();
    let mut acc = String::new();
    let mut previewed = 0usize;
    for piece in zeroth_model::demo::tokens(doc) {
        acc.push_str(&piece);
        committed.extend(render.commit(&acc, width).iter().map(styled));
        let full = render.preview(&acc, width, usize::MAX);
        let capped = render.preview(&acc, width, cap);
        assert!(capped.len() <= cap, "the cap bounds the strip");
        let tail = styled_all(&full[full.len().saturating_sub(cap)..]);
        let capped_rows = styled_all(&capped);
        assert_eq!(
            capped_rows, tail,
            "the capped preview tail-follows at {acc:?}"
        );
        previewed += capped.len();
        for row in &capped_rows {
            if row.iter().any(|(text, ..)| !text.trim().is_empty()) {
                assert!(
                    !committed.contains(row),
                    "preview row {row:?} is already in scrollback at {acc:?}"
                );
            }
        }
    }
    committed.extend(render.finish(&acc, width).iter().map(styled));
    let expected = styled_all(&message_lines(Role::Assistant, doc, width));
    assert_eq!(
        committed, expected,
        "the token-paced stream reconstructs the tour"
    );
    assert!(previewed > 0, "the strip previewed something along the way");
}
