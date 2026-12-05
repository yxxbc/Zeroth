//! **实时流式渲染管线**的压力测试——真实模型流式回复会走到的表面：
//! 恶意内容（控制字符、CRLF 行尾、ANSI 转义、零宽/BiDi 码点、emoji/CJK、
//! 病态 markdown 片段）、每一个分块边界，以及数据量。
//!
//! 差分装置模仿 `stream_render.rs` 的语料测试——在每个字符前缀处，已提交
//! 的行必须扩展批量渲染的稳定前缀，且滚动区加条带合起来必须显示完整回复
//! （`committed ++ preview == assistant_lines(prefix)`，单前沿契约）——
//! 但跑在*生成*的片段汤上，手写语料没想到的组合同样会被机器检查。
//! 参见 `docs/ui/markdown.md` 与 CLAUDE.md 不变量 2。

use super::*;
use crate::ui::live::preview_lines;

/// xorshift64*——确定性、无依赖的伪随机数发生器，任何失败都能凭打印的
/// 种子复现。
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// 恶意流可能交错送入的片段：未闭合标记、围栏与表格碎片、控制字符、
/// ANSI 颜色转义、零宽与 BiDi 码点、宽字形，以及把它们粘起来的普通散文。
const FRAGMENTS: &[&str] = &[
    "plain words here",
    "wrapping prose that runs long enough to cross a narrow width",
    "**bold",
    "**closed bold**",
    "*ital",
    "`tick",
    "`span`",
    "``double `nested` span``",
    "~~strike",
    "[link](http://e/x)",
    "[open link](http://e/",
    "![img](u)",
    "| a | b |",
    "|---|---|",
    "| cell | 🎮 wide |",
    "|:-:|--:|",
    "```rust",
    "```",
    "~~~",
    "fn call(",
    "let s = \"unterminated",
    "# Heading",
    "####",
    "####### seven",
    "- item",
    "1. numbered",
    "12345",
    "> quote",
    "---",
    "***",
    "___",
    "-",
    "--",
    "    indented code",
    "\t tab lead",
    "🎮🚀",
    "❤️ vs16",
    "👨\u{200D}👩\u{200D}👧\u{200D}👦 family",
    "世界你好",
    "ｶ\u{FF9E} dakuten",
    "e\u{301} combining",
    "مرحبا שלום",
    "\u{200B}zero\u{200B}width",
    "\u{202E}rlo\u{202C}",
    "\x1b[31mansi red\x1b[0m",
    "bell\x07 char",
    "nul\0 char",
    "carriage\rreturn",
    "supercalifragilisticexpialidocious_a_very_long_single_word_that_hard_breaks",
    "http://example.com/a/very/long/url/that/wraps/across/rows?with=query&and=more",
    "a | b pipe prose",
    "\\| escaped pipe",
    // --- 第一批语料从未生成的类别 ---
    "===",            // setext underline (ambiguous with prose)
    "Title text",     // its setext partner
    "\\*not bold\\*", // escaped emphasis stays literal
    "<http://e.com>", // angle autolink
    "[ref][label]",   // reference-style link (no inline target)
    "> > nested quote",
    ">", // bare quote marker
    "\t\tdeep tab indent",
    "999999999. huge ordinal",
    "~~~js",              // tilde fence with an info string
    "``` `tick` in info", // backtick in a backtick info string: NOT a fence
    "| `a|b` | c |",      // a pipe inside a code span in a cell
    "aaa\u{1F3AE}aaa",    // wide glyph mid-word (wrap-boundary straddle)
    "a\u{301}\u{302}\u{303} stacked marks",
    "   ",            // whitespace-only line
    "\t",             // tab-only line
    "[a [b] c](u)",   // nested brackets in link text
    "[![alt](i)](u)", // image inside a link
    "<div>html block</div>",
    "snake_case_word_here",
    "**bold**.", // emphasis closed against punctuation
    "1) paren ordinal",
    "        - eight space bullet",
    "||||",            // pipes only
    "|---|",           // a bare delimiter row with no header
    "text\u{200D}zwj", // a lone ZWJ
    // --- codex 块布局的容器与 CommonMark 行内形式 ---
    "- [ ] task",
    "- [x]",
    "1. [x] done",
    "> - quoted item",
    "  - two-space child",
    "   1. three-space ordered",
    "      deep continuation",
    "  lazy continuation",
    "+",
    "1.",
    "10)",
    "- - -",
    "## closed ##",
    "***both***",
    "**x *y***",
    "\\",
    "&amp;",
    "&#x2014;",
    "&nbs",
    "<me@e.co>",
    "<http://unclosed",
    // --- 缩进不足项文本的块，以及缩进的围栏 ---
    "  ```py",
    "  ```",
    "      indented code line",
    "  > short quote",
    "  ### short heading",
    "  | x | y |",
    " - one-space child",
    " 2. one-space ordered",
    "  ---|---",
    "  1 | 2",
    "\t- tab child",
    ">\t- tab in a quote",
    "-\ttab after a marker",
    "\t```",
    "\t| t | u |",
];

/// 片段之间的连接符——换行形状决定块边界。
const JOINERS: &[&str] = &[" ", "\n", "\n\n", "", "\r\n", "\n\n\n"];

/// 一份生成出来的恶意文档。
fn hostile_doc(rng: &mut Rng) -> String {
    let parts = 4 + rng.below(10);
    let mut doc = String::new();
    for i in 0..parts {
        if i > 0 {
            doc.push_str(JOINERS[rng.below(JOINERS.len())]);
        }
        doc.push_str(FRAGMENTS[rng.below(FRAGMENTS.len())]);
    }
    doc
}

/// 一行渲染结果，按**终端会显示的一切**比较：文本、前后景颜色、修饰符，
/// 以及 `underline_color`——它在这里不是装饰，而是 **OSC 8 链接载体**
/// （`ui::inline` 在其中写入驻留 id，`term::draw_cells` 给标记段加括号——
/// `docs/ui/links.md`）。忽略它的比较器会放过批量与流式在链接驻留上的
/// 分歧：文字相同，而一边建立了链接、另一边没有。
type Row = (
    String,
    Option<Color>,
    Modifier,
    Option<Color>,
    Option<Color>,
);

/// 带样式的行是否视觉上全空——每个 span 都是空白。
fn blank_row(row: &[Row]) -> bool {
    row.iter().all(|(t, ..)| t.trim().is_empty())
}

fn styled(l: &Line) -> Vec<Row> {
    l.spans
        .iter()
        .map(|s| {
            (
                s.content.to_string(),
                s.style.fg,
                s.style.add_modifier,
                s.style.bg,
                s.style.underline_color,
            )
        })
        .collect()
}

/// 在 `width` 下让 [`StreamRender`] 走遍 `full` 的**每个字符前缀**，对照
/// 批量渲染检验三条流式不变量：已提交行扩展最终渲染的稳定前缀；**滚动区
/// 与条带合起来就是此刻的回复**（`committed ++ preview ==
/// assistant_lines(prefix)`——共享前沿契约，严格强于“预览是后缀”：后者
/// 只要最后一行在预览里就成立，哪怕它上面的行哪里都没显示）；且提交加
/// `finish` 能重建整条回复。失败时 panic 会带上种子与文档，便于复现。
fn assert_stream_matches_batch(full: &str, width: u16, ctx: &str) {
    let expected: Vec<Vec<Row>> = message_lines(Role::Assistant, full, width)
        .iter()
        .map(styled)
        .collect();
    let mut paint = StreamRender::new();
    let mut committed: Vec<Vec<Row>> = Vec::new();
    let mut prev_preview_rows = 0usize;
    for end in 1..=full.len() {
        if !full.is_char_boundary(end) {
            continue;
        }
        let prefix = &full[..end];
        let committed_now = paint.commit(prefix, width);
        let committed_now_rows = committed_now.len();
        committed.extend(committed_now.iter().map(styled));
        assert!(
            committed.len() <= expected.len() && committed[..] == expected[..committed.len()],
            "{ctx}: a committed row diverged at {prefix:?} (w={width})\nfull doc: {full:?}\n got {committed:?}\nwant a prefix of {expected:?}"
        );
        let batch_prefix: Vec<Vec<Row>> = message_lines(Role::Assistant, prefix, width)
            .iter()
            .map(styled)
            .collect();
        let got_preview: Vec<Vec<Row>> = paint
            .preview(prefix, width, usize::MAX)
            .iter()
            .map(styled)
            .collect();
        // 不只是批量渲染的*后缀*：已提交行加预览必须精确等于批量渲染。
        // 后缀检查只要预览含最后一行就通过——哪怕滚动区与那一行之间的行
        // 哪里都没有显示（条带只显示 `commit` 整体扣留的源行中的一行），
        // 或预览重复了滚动区已有的行。等值才钉住共享前沿
        // （docs/ui/markdown.md，*Scrollback and the strip share one frontier*）。
        let mut on_screen = committed.clone();
        on_screen.extend(got_preview.iter().cloned());
        // 唯一容忍（`matches_up_to_padding`）：条带在两个 token 之间用空白
        // 行补齐而不是收缩（`docs/ui/slow-stream.md`），而批量渲染会裁掉回复
        // 尾部的空行，因此不保留这些行。
        assert!(
            matches_up_to_padding(&on_screen, &batch_prefix, |r| blank_row(r)),
            "{ctx}: scrollback + strip must be the reply so far at {prefix:?} (w={width}):\n             committed {committed:?}\npreview {got_preview:?}"
        );
        // ……并且条带在没有提交时绝不收缩：区域按内容锚定，离开预览的行
        // 必须是移入滚动区的行，否则边框会向上跳（慢模型在每个围栏处都会
        // 露出的弹跳，`docs/ui/slow-stream.md`）。
        assert!(
            got_preview.len() + committed_now_rows >= prev_preview_rows,
            "{ctx}: the strip shrank from {prev_preview_rows} to {} rows with only {committed_now_rows} row(s) committing at {prefix:?} (w={width}): the box would hop up",
            got_preview.len()
        );
        prev_preview_rows = got_preview.len();
    }
    committed.extend(paint.finish(full, width).iter().map(styled));
    assert_eq!(
        committed, expected,
        "{ctx}: reconstruct {full:?} (w={width})"
    );
}

#[test]
fn fuzz_stream_render_agrees_with_batch_on_hostile_soup() {
    // 300 份生成文档 × 4 种宽度，各自的每个字符前缀：无论恶意流交错什么
    // 片段汤，滚动区与条带都不得偏离批量渲染。确定性（带种子），失败会
    // 点名具体文档。（一次性更深的扫描随语料与断言增强持续通过：旧后缀
    // 检查下两个种子 2000 份 × 8 宽度；改为整条回复等值后 1500 × 8；加入
    // setext/转义/自动链接/引用链接/嵌套引用/ZWJ/叠置标记类后 2500 × 9；
    // 两个种子加入 codex 块布局容器——引用里套列表、任务框、惰性与续行——
    // 及 CommonMark 行内形式后 2500 × 9；三个种子加入缩进不足项文本的块、
    // 制表符缩进项与围栏后 2500 × 9。当前提交的规模让套件保持快速。）
    let mut rng = Rng(0x5EED_CAFE_F00D_0001);
    for case in 0..300 {
        let doc = hostile_doc(&mut rng);
        for width in [2u16, 3, 11, 38] {
            assert_stream_matches_batch(&doc, width, &format!("fuzz case {case}"));
        }
    }
}

#[test]
fn a_streaming_url_never_commits_a_plain_styled_prefix() {
    // 模糊测试发现的自动链接不稳定性的最小复现：裸 URL 逐字符流入。只有
    // 协议加主体足够多时才判定为链接（"ht" 是散文，"http://e" 是链接），
    // 并把整个词重新着色——因此在窄宽度下，以普通散文提交的折行前缀行
    // 之后会被重绘成蓝色加下划线（不可变滚动区被污染）。行尾仍可能形成
    // URL 时，尾行必须扣留（docs/ui/links.md）。
    let full = "see\nhttp://example.com/path more";
    for width in [3u16, 6, 24] {
        assert_stream_matches_batch(full, width, "streaming url");
    }
    // 行尾标点的翻转：点在行尾时属于散文（"…e." 裁成 "…e"），但
    // "…e.com" 到达后它并入 URL。
    assert_stream_matches_batch("go to http://e.com/x now", 4, "url dot flip");
}

#[test]
fn a_prose_line_growing_a_pipe_never_becomes_a_table_header() {
    // 模糊测试抓到的无头表格翻转：散文行逐步提交，随后 ` | b` 流入且
    // 下一行是表格分隔符——按 GFM 的前导竖线可选规则，整行会追溯性地变成
    // 表格表头并以网格渲染，令已提交的散步行变成孤儿。任何增长中的散文行
    // 都可能这样翻转，因此表头候选必须带前导 `|`（模型本来就这么写）：
    // 带竖线的散文行在批量与流式下都保持散文，差分不变量在每个前缀成立。
    let doc = "prose grows a pipe | later\n|---|---|\n| 1 | 2 |\nend";
    for width in [2u16, 8, 40] {
        assert_stream_matches_batch(doc, width, "headerless flip");
    }
    // 最终渲染里该行必须作为散文显示——绝不能变成网格。
    let rows: Vec<String> = message_lines(Role::Assistant, doc, 40)
        .iter()
        .map(plain)
        .collect();
    assert!(
        rows.iter()
            .any(|r| r.contains("prose grows a pipe | later")),
        "the pipe-carrying prose line stays literal prose: {rows:?}"
    );
    assert!(
        !rows.iter().any(|r| r.contains('┌')),
        "no grid is fabricated from a headerless candidate: {rows:?}"
    );
    // 紧接其后的前导竖线表格仍正常工作（受支持的形式）。
    let table = "data:\n| a | b |\n|---|---|\n| 1 | 2 |\ndone";
    for width in [8u16, 40] {
        assert_stream_matches_batch(table, width, "leading-pipe table");
    }
}

#[test]
fn blank_code_rows_before_a_closing_fence_never_over_commit() {
    // 模糊测试抓到的尾部空行翻转：空行在未闭合围栏内流入（属于内容——
    // 过去会立即提交），随后收尾围栏到达且其后什么都没有，这些空行于是
    // 变成消息尾部空行——批量渲染会裁掉它们。滚动区届时留下重绘会丢弃的
    // 空行。前沿空行必须扣留，直到后面跟着非空代码（属于内部，两者都保留）
    // 或回复结束（`finish` 仅在围栏仍打开时保留，与 `assistant_lines` 一致）。
    for doc in [
        "```\nx\n\n\n```",            // blanks turn trailing at the close → trimmed
        "```\nx\n\n\ny\n```",         // interior blanks → kept as code rows
        "intro\n```\ncode\n\n",       // reply ends inside the fence → kept
        "a\n\n```\n世界\n**b\n\n```", // the original fuzz shape
    ] {
        for width in [2u16, 10, 40] {
            assert_stream_matches_batch(doc, width, "fence blanks");
        }
    }
}

#[test]
fn crlf_reply_renders_like_its_lf_twin() {
    // 回显 Windows 文件的模型（或统一成 CRLF 的提供方）会流出 `\r\n`
    // 行尾。CRLF 回复的渲染必须与其 LF 孪生**完全相同**——`\r` 属于行尾
    // 而非内容：围栏照常开合，`---` 仍是分隔线，任何行文本都不会把多余的
    // CR 带进滚动区、Ctrl+O 转录或 `/copy` 单元格。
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
            let want: Vec<Vec<Row>> = message_lines(Role::Assistant, lf, width)
                .iter()
                .map(styled)
                .collect();
            let got: Vec<Vec<Row>> = message_lines(Role::Assistant, &crlf, width)
                .iter()
                .map(styled)
                .collect();
            assert_eq!(
                got, want,
                "CRLF twin diverged from LF for {lf:?} (w={width})"
            );
        }
    }
}

#[test]
fn crlf_reply_streams_prefix_stable_too() {
    // CRLF 回复流式期间差分不变量必须成立——包括一行的 `\r` 已到而
    // `\n` 未到的时刻。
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
    // 已提交行完全按 `term::write_above` 的方式栅格化——`Paragraph::render`
    // 进 `Buffer`——任何单元格都不得携带 C0 控制符、ESC 或 BiDi 覆盖：
    // 原始 ESC/CR 抵达终端会破坏屏幕（串色、光标跳跃），RLO 还能在视觉上
    // 伪装一行。今天由 ratatui 的零宽过滤保证；本测试把这一性质钉住，防止
    // 将来换成自定义绘制时失守。
    let hostile = "prose \x1b[31mred\x1b[0m mid\rcr bell\x07 nul\0 \u{202E}rlo\u{202C}\n\
                   ```sh\necho \x1b[1mbold\x1b[0m\r\ndone\r\n```\n\
                   tail \u{200B}zero\u{200B}";
    for width in [10u16, 40] {
        let painted = message_lines(Role::Assistant, hostile, width);
        let height = painted.len() as u16;
        let viewport = Rect::new(0, 0, width, height);
        let mut buffer = Buffer::empty(viewport);
        Paragraph::new(painted).render(viewport, &mut buffer);
        for cell in &buffer.content {
            let symbol = cell.symbol();
            assert!(
                !symbol.chars().any(|c| {
                    c.is_control() || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
                }),
                "a control/BiDi char reached a painted cell: {symbol:?}"
            );
        }
    }
}

/// 构造一条大型围栏代码回复：`lines` 行像样的 Rust 风格代码。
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
    // ~250 KB 的语法高亮回复分成小块流入时必须保持 O(回复)：每次分块提交
    // 只能触碰新到的尾部。宽松的上限不是基准测试——它抓的是不小心退回
    // O(回复²) 的整篇重渲染（这个体量下要花几分钟）。
    let doc = big_code_doc(3500);
    assert!(doc.len() > 250_000, "the fixture is large: {}", doc.len());
    let width = 80u16;
    let start = std::time::Instant::now();
    let mut paint = StreamRender::new();
    let mut committed = 0usize;
    let mut end = 0usize;
    while end < doc.len() {
        end = (end + 96).min(doc.len());
        while !doc.is_char_boundary(end) {
            end += 1;
        }
        committed += paint.commit(&doc[..end], width).len();
    }
    committed += paint.finish(&doc, width).len();
    let elapsed = start.elapsed();
    println!(
        "streamed {} bytes → {committed} rows in {elapsed:?}",
        doc.len()
    );
    assert_eq!(
        committed,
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
    // 病态流：一条巨大的源行（压缩 JSON、base64 转储）且**没有换行**——
    // 它没有任何“完成”之处，因此每次提交都会重查整个尾行。每块工作量必须
    // 有界，事件循环才能持续动画：整条 ~130 KB / 4000 块的流必须远低于
    // 上限完成，且任何一次晚到的提交都不得撑爆帧预算。这是防止每块 O(行)
    // 的工作把长单行回复变成冻结界面的护栏（修复前总计 ~39 秒，修复后
    // ~0.2 秒）。URL 也在其中，使“形成中 URL 扣留”扫描计入每块实测成本
    //（它在尾行每次求值提交时都会运行）。
    let word = "{\"u\":\"http://e.com/a\",\"n\":12345}, ";
    let doc: String = word.repeat(3900); // ~130 KB, one line
    let width = 80u16;
    let mut paint = StreamRender::new();
    let start = std::time::Instant::now();
    let mut worst = std::time::Duration::ZERO;
    let mut committed = 0usize;
    let mut end = 0usize;
    while end < doc.len() {
        end = (end + 32).min(doc.len());
        while !doc.is_char_boundary(end) {
            end += 1;
        }
        let t = std::time::Instant::now();
        committed += paint.commit(&doc[..end], width).len();
        worst = worst.max(t.elapsed());
    }
    committed += paint.finish(&doc, width).len();
    let elapsed = start.elapsed();
    println!(
        "single-line: {} bytes, {} commits → {committed} rows in {elapsed:?} (worst commit {worst:?})",
        doc.len(),
        doc.len() / 32,
    );
    assert_eq!(
        committed,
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
    // 条带预览每个动画帧都跑（约 30 次/秒）。巨大代码行流入时（代码内尾部
    // 提交时被扣留，但仍喂给预览的克隆），每次预览都要对尾行做语法高亮——
    // 即便是荒谬的 64 KB 行，也必须舒适地待在帧预算内。
    let mut doc = String::from("```json\n");
    doc.push_str(&"{\"k\":123,\"deep\":[1,2,3]},".repeat(2500)); // ~62 KB line
    let width = 80u16;
    let mut paint = StreamRender::new();
    let _ = paint.commit(&doc, width);
    let start = std::time::Instant::now();
    let frames = 10;
    for _ in 0..frames {
        let rows = paint.preview(&doc, width, 6);
        assert!(!rows.is_empty());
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
    // 本工作两半之间的互动。尾行巨大后 `commit` 会摊销求值
    // （TAIL_EVAL_MIN），因此在机器转储行上它会故意一段时间**什么都不提交**
    // ——`preview` 正是让这些行留在屏上的东西，因为它返回整段未提交尾部，
    // 而不是自己取一行。旧单行预览下，摊销器会把增长中的 4 KB+ 行除最后
    // 一行外全部抹掉；共享前沿下，条带恰好显示滚动区缺少的部分，回复因此
    // 保持完整。
    //
    // 用**真实**条带上限（而非 usize::MAX）检查：超过上限后条带尾随，契约
    // 是“滚动区 + 条带不丢失上限刻意滚掉的任何东西”，即未提交尾部放得下时
    // visible == batch，否则预览始终是批量渲染自己的尾部。
    let width = 60u16;
    let cap = 12usize;
    let mut doc = String::from("intro line\n");
    // 一条远超 TAIL_EVAL_MIN（4 KB）的散文行，分块流入。
    let sentence = "the quick brown fox jumps over the lazy dog again and again ";
    doc.push_str(&sentence.repeat(120)); // ~7 KB, no newline
    let mut paint = StreamRender::new();
    let mut committed: Vec<String> = Vec::new();
    let mut saw_amortized_gap = false;
    let mut end = 0usize;
    while end < doc.len() {
        end = (end + 64).min(doc.len());
        while !doc.is_char_boundary(end) {
            end += 1;
        }
        let prefix = &doc[..end];
        let new_rows = paint.commit(prefix, width);
        let committed_before = committed.len();
        committed.extend(new_rows.iter().map(plain));
        let sample: Vec<String> = paint
            .preview(prefix, width, cap)
            .iter()
            .map(plain)
            .collect();
        let batch: Vec<String> = message_lines(Role::Assistant, prefix, width)
            .iter()
            .map(plain)
            .collect();
        // 摊销器确实介入了（某块什么都没提交，而渲染已越过已提交前沿）。
        if committed_before == committed.len() && committed.len() < batch.len() {
            saw_amortized_gap = true;
        }
        // 预览始终是批量渲染自己的尾部——不重复滚动区已有的行，也不凭空
        // 捏造。
        assert!(
            sample.len() <= batch.len() && sample[..] == batch[batch.len() - sample.len()..],
            "the preview must be the batch render's tail at {} bytes: got {sample:?}",
            prefix.len()
        );
        // 两者之间不丢内容：滚动区 + 条带覆盖整个渲染，除非条带自身上限
        // 刻意滚掉的行。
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
        saw_amortized_gap,
        "the fixture must actually exercise the amortizer's commit gap"
    );
    committed.extend(paint.finish(&doc, width).iter().map(plain));
    assert_eq!(
        committed,
        message_lines(Role::Assistant, &doc, width)
            .iter()
            .map(plain)
            .collect::<Vec<_>>(),
        "the reply still reconstructs exactly"
    );
}

#[test]
fn a_purge_rebuild_plus_the_strip_still_shows_the_whole_reply() {
    // 尺寸变化路径，屏上前沿测试没有覆盖。清除重建（`/clear`、每次 resize、
    // 历史回退）会丢掉终端滚动区，并从 `committed_rows`——**曾经**提交过的
    // 行——重新渲染，同时条带在旁边重绘 `preview`。重建后的屏幕因此是
    // `committed_rows ++ preview`，它必须和实时屏幕一样等于批量渲染：这里
    // 不一致意味着回复中途 resize 会悄悄丢行或重复，而实时流式断言看不到
    // （它们从不调用 `committed_rows`）。
    //
    // 它确实会咬人：嫁接到前沿之前的渲染器（b98de61）上，用例 0 就失败，
    // 重建屏幕比批量渲染少两行空行。
    let mut rng = Rng(0xABCD_0000_1234_9999);
    for case in 0..60 {
        let doc = hostile_doc(&mut rng);
        for width in [3u16, 9, 30] {
            let mut paint = StreamRender::new();
            for end in 1..=doc.len() {
                if !doc.is_char_boundary(end) {
                    continue;
                }
                let prefix = &doc[..end];
                let _ = paint.commit(prefix, width);
                let _ = paint.preview(prefix, width, usize::MAX);
                // 此刻取到的重建结果。
                let mut screen: Vec<String> = paint
                    .committed_rows(prefix, width)
                    .iter()
                    .map(plain)
                    .collect();
                screen.extend(paint.preview(prefix, width, usize::MAX).iter().map(plain));
                let batch: Vec<String> = message_lines(Role::Assistant, prefix, width)
                    .iter()
                    .map(plain)
                    .collect();
                assert!(
                    matches_up_to_padding(&screen, &batch, |s| blank_text(s)),
                    "case {case}: a rebuild at {prefix:?} (w={width}) does not \
                     reconstruct the reply: {screen:?} vs {batch:?}"
                );
            }
        }
    }
}

#[test]
fn a_mid_stream_width_change_reconstructs_the_reply() {
    // 回复流式期间真实 resize：缓存按宽度作键，新宽度下首次调用会从头
    // 重建——`committed` 归零、`committed_rows` 为空，这正是清除重建后
    // 边界层要重新提交整个半成品的原因（`docs/ui/flicker.md`）。无论如何
    // 必须成立：流在新宽度下继续并结束后，抵达滚动区的行就是该宽度下的
    // 批量渲染——旧宽度渲染的任何片段都不会残留。
    let doc = "intro paragraph that wraps\n\
               ```rust\n\
               fn wide_function_name(a: u32) -> u32 { a }\n\
               ```\n\
               | a | b |\n\
               |---|---|\n\
               | 1 | 2 |\n\
               tail line here";
    for (before, after) in [(60u16, 24u16), (24, 60), (80, 7)] {
        let split = doc.len() / 2;
        let mut split = split;
        while !doc.is_char_boundary(split) {
            split += 1;
        }
        let mut paint = StreamRender::new();
        // 按旧宽度流入前半段。
        let mut end = 0usize;
        while end < split {
            end = (end + 7).min(split);
            while !doc.is_char_boundary(end) {
                end += 1;
            }
            let _ = paint.commit(&doc[..end], before);
            let _ = paint.preview(&doc[..end], before, 8);
        }
        // resize 发生：缓存在新宽度下重建，因此不再有任何已提交内容，
        // 边界层会全部重新提交。从这里开始像重建那样收集。
        let mut committed: Vec<String> = paint
            .committed_rows(&doc[..end], after)
            .iter()
            .map(plain)
            .collect();
        assert!(
            committed.is_empty(),
            "a width change invalidates the committed frontier ({before}→{after})"
        );
        // 按新宽度流入剩余部分。
        while end < doc.len() {
            end = (end + 7).min(doc.len());
            while !doc.is_char_boundary(end) {
                end += 1;
            }
            committed.extend(paint.commit(&doc[..end], after).iter().map(plain));
        }
        committed.extend(paint.finish(doc, after).iter().map(plain));
        let batch: Vec<String> = message_lines(Role::Assistant, doc, after)
            .iter()
            .map(plain)
            .collect();
        assert_eq!(
            committed, batch,
            "the reply must reconstruct at the new width ({before}→{after})"
        );
        // 夹具必须在新宽度下真正覆盖两种扣留构造——围栏与*表格*（一个
        // 多余缩进曾把表格变成缩进代码，用例于是悄悄失效）。
        assert!(
            batch.iter().any(|r| r.contains('\u{2502}')),
            "the fixture renders a table grid at width {after}: {batch:?}"
        );
    }
}

#[test]
fn a_degenerate_terminal_width_is_survivable() {
    // 平铺窗口管理器在动画中可能报告 0 列屏幕，`term` 已对 0 行做了防护。
    // 渲染路径在那里绝不能 panic（绘制中的 panic 会杀死 TUI 并让终端失控），
    // 而它提交的内容仍须与批量渲染一致——这样 resize 回真实宽度时能从一致
    // 的状态重建。
    let mut rng = Rng(0x1111_2222_3333_4444);
    for case in 0..40 {
        let doc = hostile_doc(&mut rng);
        for width in [0u16, 1] {
            let mut paint = StreamRender::new();
            let mut committed: Vec<String> = Vec::new();
            for end in 1..=doc.len() {
                if !doc.is_char_boundary(end) {
                    continue;
                }
                let prefix = &doc[..end];
                committed.extend(paint.commit(prefix, width).iter().map(plain));
                let _ = paint.preview(prefix, width, 4);
            }
            committed.extend(paint.finish(&doc, width).iter().map(plain));
            assert_eq!(
                committed,
                message_lines(Role::Assistant, &doc, width)
                    .iter()
                    .map(plain)
                    .collect::<Vec<_>>(),
                "case {case}: width {width} must still reconstruct the reply"
            );
        }
    }
}

#[test]
fn the_strip_redraw_stays_inside_a_frame_on_a_huge_prose_line() {
    // 巨大行故事的另一半，`huge_single_line_reply_stays_responsive` 没有
    // 测量：那个测试只驱动 `commit`，其求值已摊销。绘制 tick 还会调用
    // `preview`，其 memo 键带尾部长度——因此每个落在新分块上的帧都会重渲染
    // 整个尾行。
    //
    // 巨大的**散文**行是最坏情况：4 KB 的 syntect 上限只约束代码行，而散文
    // 要在整行上走 `parse_inline`/`wrap_inline`，那是无上限的 O(行)。一般
    // 无法增量缓存——后到的强调标记会重排已经折好的文本，这正是 `commit`
    // 扣留此类行的原因——所以这是**已知的线性界**，在此钉住而不是设法消除：
    // 130 KB 单行回复每帧花几毫秒，相对 ~32 ms 的动画节奏仍有余量，下面的
    // 上限会抓住把它变成可见冻结的回归。
    //
    // **这条测的是墙钟预算，不是逻辑**（`docs/ui/redesign.md` §1.6 的性能门禁）：
    // 同一台机器上并行跑别的任务、或整套单元测试用 `-j` 抢 CPU 时，最坏那一帧
    // 会偶发越过 60 ms；单独跑、或机器空闲时稳定通过。看到它失败先重跑一次再判断
    // ——真正要当回归处理的是 `avg` 那条（25 ms 的平均值不是抖动能翻过去的）。
    let word = "the quick brown fox jumps over the lazy dog and keeps going ";
    let doc: String = word.repeat(2200); // ~130 KB, one prose line
    assert!(doc.len() > 120_000, "the fixture is huge: {}", doc.len());
    let width = 80u16;
    let mut paint = StreamRender::new();
    let mut end = 0usize;
    let mut frames = 0u32;
    let mut total = std::time::Duration::ZERO;
    let mut worst = std::time::Duration::ZERO;
    while end < doc.len() {
        end = (end + 512).min(doc.len());
        while !doc.is_char_boundary(end) {
            end += 1;
        }
        let prefix = &doc[..end];
        let _ = paint.commit(prefix, width);
        let t = std::time::Instant::now();
        let _ = paint.preview(prefix, width, 8);
        let d = t.elapsed();
        total += d;
        worst = worst.max(d);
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

/// [`assert_stream_matches_batch`] 在代理视图中的孪生：把 `full` 流入一个
/// 会话视图已打开的 `AgentRun`，通过该视图所用的渲染提交，并在每个字符
/// 前缀处断言 `committed ++ strip == 此刻的回复`。
///
/// 该视图自带主条带分支的一份拷贝，落后的正是这份拷贝——子代理正在形成的
/// 表格曾在屏幕上哪里都不显示（`docs/agents/agent-view-streaming.md`）。
/// 契约与主视图相同（CLAUDE.md 不变量 2），因此同样接受生成的片段汤，并
/// 走真实的 `preview_lines` 分发（按 `App::viewed_agent` 路由）。
fn assert_agent_view_matches_batch(full: &str, width: u16, ctx: &str) {
    let mut subject = App::new();
    subject.begin_stream();
    subject.start_agent_group(false, &[spec("a1", "Hostile soup", false)]);
    subject.open_agent_view("a1");
    let mut paint = StreamRender::new();
    let mut committed: Vec<Vec<Row>> = Vec::new();
    let mut sent = 0usize;
    for end in 1..=full.len() {
        if !full.is_char_boundary(end) {
            continue;
        }
        subject.apply_agent_event(
            "a1",
            &zeroth_model::events::StreamEvent::Chunk(full[sent..end].to_string()),
        );
        sent = end;
        let prefix = &full[..end];
        committed.extend(paint.commit(prefix, width).iter().map(styled));
        let sample = paint.preview(prefix, width, usize::MAX);
        // 边界层每帧注入前沿高度；条带正好预留这么多
        // （`App::set_stream_preview_rows`）。
        subject.set_stream_preview_rows(u16::try_from(sample.len()).unwrap());
        let mut on_screen = committed.clone();
        on_screen.extend(
            preview_lines(
                &subject,
                width,
                Some(&sample),
                preview_rows(&subject, width),
            )
            .iter()
            .map(styled),
        );
        let batch: Vec<Vec<Row>> = message_lines(Role::Assistant, prefix, width)
            .iter()
            .map(styled)
            .collect();
        assert!(
            matches_up_to_padding(&on_screen, &batch, |r| blank_row(r)),
            "{ctx}: the agent view's scrollback + strip must be its reply so far at {prefix:?} (w={width}): {on_screen:?} vs {batch:?}"
        );
    }
    committed.extend(paint.finish(full, width).iter().map(styled));
    let expected: Vec<Vec<Row>> = message_lines(Role::Assistant, full, width)
        .iter()
        .map(styled)
        .collect();
    assert_eq!(
        committed, expected,
        "{ctx}: reconstruct {full:?} (w={width})"
    );
}

#[test]
fn fuzz_the_agent_view_frontier_agrees_with_batch_on_hostile_soup() {
    let mut rng = Rng(0x5EED_A9E7_1234_5678);
    for doc in 0..40 {
        let full = hostile_doc(&mut rng);
        for &width in &[20u16, 44, 80] {
            assert_agent_view_matches_batch(&full, width, &format!("agent doc {doc}"));
        }
    }
}

#[test]
fn an_agent_views_live_tool_cell_outranks_its_streaming_frontier() {
    // 条带的分支顺序与主视图一致：真正在执行中的才是用户在等的。先流过
    // 文本、随后宣布某个批次的子代理会预览该批次——它扣留的文本并未丢失，
    // 已在折叠声明的 flush 点定稿（`AgentRun::will_flush_segment`）。
    let mut subject = App::new();
    subject.begin_stream();
    subject.start_agent_group(false, &[spec("a1", "Mixed round", false)]);
    subject.apply_agent_event(
        "a1",
        &zeroth_model::events::StreamEvent::Chunk("thinking out loud".to_string()),
    );
    subject.apply_agent_event(
        "a1",
        &zeroth_model::events::StreamEvent::ToolBatch(vec![
            zeroth_model::events::ToolCallSummary {
                call_id: None,
                name: "Bash".to_string(),
                args: "ls".to_string(),
            },
        ]),
    );
    subject.open_agent_view("a1");
    let rows: Vec<String> = preview_lines(&subject, 60, None, preview_rows(&subject, 60))
        .iter()
        .map(plain)
        .collect();
    assert_eq!(rows[0], "● Bash(ls)", "{rows:?}");
    assert_eq!(rows[1], "  ⎿  Waiting…");
    let run = subject.agent("a1").expect("the roster entry");
    assert!(run.streaming.is_none(), "the segment was finalised");
}

#[test]
fn the_markdown_tour_streams_prefix_stable_at_every_width() {
    // 慢流压力演示的文档（`docs/ui/slow-stream.md`）：渲染器认识的每一种
    // 块，都在 `scripts/smoke.sh` 第 121 阶段逐 token 流入的那条长纯文本
    // 回复里。冒烟阶段证明*边界*在慢速下撑得住；这里让同一文档接受纯差分
    // 不变量，三种宽度下每个字符前缀——阶段所用的 80 列（rust 签名是扣留的
    // 两行代码），以及两种更窄的宽度（表格退回记录、项目符号折行）。
    let doc = zeroth_model::demo::MARKDOWN_TOUR;
    for width in [20u16, 40, 80] {
        assert_stream_matches_batch(doc, width, "markdown tour");
    }
}

#[test]
fn the_markdown_tour_never_previews_a_committed_row_token_by_token() {
    // 边界层自身的节奏：每流入一片就 `commit`，随后条带的 `preview` 被
    // 夹到 80×24 终端活区能预留的容量——跑在假模型流出的精确 token 尺寸
    // 分片上（`stream::tokens`），边界落点因此与慢模型一致。任何一步都
    // 不允许非空预览行已经躺在滚动区里（慢流的重复行形态，在每秒几个
    // token 时会长时间留在屏上任人阅读），且受限预览必须始终是未受限预览
    // 的最新若干行（尾随，绝不取头部）。
    let doc = zeroth_model::demo::MARKDOWN_TOUR;
    let width = 80;
    let cap = 14; // an 80×24 screen less the status, gaps, box and footer
    let mut paint = StreamRender::new();
    let mut committed: Vec<Vec<Row>> = Vec::new();
    let mut acc = String::new();
    let mut previewed_rows = 0usize;
    for piece in zeroth_model::demo::tokens(doc) {
        acc.push_str(&piece);
        committed.extend(paint.commit(&acc, width).iter().map(styled));
        let full = paint.preview(&acc, width, usize::MAX);
        let capped = paint.preview(&acc, width, cap);
        assert!(capped.len() <= cap, "the cap bounds the strip");
        let tail: Vec<Vec<Row>> = full
            .iter()
            .skip(full.len().saturating_sub(cap))
            .map(styled)
            .collect();
        let capped_rows: Vec<Vec<Row>> = capped.iter().map(styled).collect();
        assert_eq!(
            capped_rows, tail,
            "the capped preview tail-follows at {acc:?}"
        );
        previewed_rows += capped.len();
        for row in &capped_rows {
            if row.iter().any(|(t, ..)| !t.trim().is_empty()) {
                assert!(
                    !committed.contains(row),
                    "preview row {row:?} is already in scrollback at {acc:?}"
                );
            }
        }
    }
    committed.extend(paint.finish(&acc, width).iter().map(styled));
    let expected: Vec<Vec<Row>> = message_lines(Role::Assistant, doc, width)
        .iter()
        .map(styled)
        .collect();
    assert_eq!(
        committed, expected,
        "the token-paced stream reconstructs the tour"
    );
    assert!(
        previewed_rows > 0,
        "the strip previewed something along the way"
    );
}
