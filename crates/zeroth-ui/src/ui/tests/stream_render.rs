//! 增量地把流式内容提交进回滚缓冲（`docs/ui/markdown.md`、`docs/ui/flicker.md`）。

use super::*;

#[test]
fn a_render_reports_whether_the_reply_reached_scrollback() {
    // 撤回一条消息时要交代的事（`docs/providers/offline.md` 的 *A connection lost
    // mid-message*）：已稳定的行必须重建离开；还停在第一行的消息只存在于条带里。
    let mut render = StreamRender::new();
    assert!(!render.has_committed());
    assert!(render.commit("Half a li", 80).is_empty());
    assert!(
        !render.has_committed(),
        "the line still growing is withheld"
    );
    assert!(!render.commit("Half a line.\nAnd mo", 80).is_empty());
    assert!(
        render.has_committed(),
        "the finished line went to scrollback"
    );
    render.reset();
    assert!(
        !render.has_committed(),
        "a reset starts the next message clean"
    );
}

#[test]
fn wrapped_code_and_heading_links_never_split_a_target() {
    let url = format!(
        "https://example.test/?token={}",
        "0123456789abcdef".repeat(4)
    );
    for full in [
        format!("Dashboard:\n`{url}`\nDone."),
        format!("```rust\nlet url = \"{url}\";\n```\nDone."),
        format!("```python\nrequests.get('{url}').json()\n```\nDone."),
        format!("    {url}\nDone."),
        format!("## Dashboard {url}\nDone."),
    ] {
        for width in [8, 26, 80] {
            let mut render = StreamRender::new();
            let mut settled = Vec::new();
            let expected = message_lines(Role::Assistant, &full, width);
            for end in 1..=full.len() {
                let head = &full[..end];
                settled.extend(render.commit(head, width));
                assert_eq!(
                    settled,
                    expected[..settled.len()],
                    "settled targets cannot change (w={width}): {head:?}"
                );
                let mut visible = settled.clone();
                visible.extend(render.preview(head, width, usize::MAX));
                assert!(
                    matches_up_to_padding(
                        &visible,
                        &message_lines(Role::Assistant, head, width),
                        crate::ui::assistant::row_is_blank,
                    ),
                    "live tail matches batch including link carriers: {head:?}"
                );
            }
            settled.extend(render.finish(&full, width));
            assert_eq!(settled, expected);
            let linked: String = settled
                .iter()
                .flat_map(|row| &row.spans)
                .filter_map(|span| {
                    zeroth_text::links::style_link(&span.style).map(|target| {
                        assert_eq!(target.as_ref(), url);
                        span.content.as_ref()
                    })
                })
                .collect();
            assert_eq!(linked, url, "all URL characters retain the final target");
        }
    }
}

#[test]
fn an_indented_url_target_holds_when_code_grows() {
    let full = format!("    https://example.test/?token={}! next", "a".repeat(40));
    let width = 26;
    let expected = message_lines(Role::Assistant, &full, width);
    let mut render = StreamRender::new();
    let mut settled = Vec::new();
    for end in 1..=full.len() {
        settled.extend(render.commit(&full[..end], width));
        assert_eq!(settled, expected[..settled.len()], "at {:?}", &full[..end]);
    }
    settled.extend(render.finish(&full, width));
    assert_eq!(settled, expected);
}

#[test]
fn a_growing_url_repaints_whole_targets() {
    use ratatui::widgets::{Paragraph, Widget};

    // 首行折行后文字不再变，但它指向的超链接仍必须随目标陆续到达而更新，
    // 即便这一帧只重绘差异。
    let short = format!("https://example.test/?token={}", "a".repeat(40));
    let full = format!("{short}{}", "b".repeat(40));
    let width = 26;
    let paint = |url: &str| {
        let mut buffer = Buffer::empty(Rect::new(0, 0, width, 8));
        let painted = message_lines(Role::Assistant, &format!("`{url}`"), width);
        Paragraph::new(painted).render(buffer.area, &mut buffer);
        buffer
    };
    let previous = paint(&short);
    let next = paint(&full);
    let updates = previous.diff(&next);
    for x in 2..width {
        let old_cell = &previous[(x, 0)];
        let new_cell = &next[(x, 0)];
        assert_eq!(old_cell.symbol(), new_cell.symbol(), "unchanged URL head");
        assert_ne!(old_cell.underline_color, new_cell.underline_color);
        assert!(
            updates
                .iter()
                .any(|&(col, row, cell)| col == x && row == 0 && cell == new_cell),
            "carrier-only changes must reach the terminal on the first row"
        );
        let id = zeroth_text::links::carrier_id(new_cell.underline_color).expect("link carrier");
        assert_eq!(
            zeroth_text::links::link_url(id).as_deref(),
            Some(full.as_str())
        );
    }
}

#[test]
fn a_table_previews_while_forming_and_commits_whole() {
    // 核心行为（`docs/ui/table-streaming.md`）：打开的表格什么都不进回滚缓冲
    // （定列宽需要每一行），而条带预览**整张**成形的网格——于是「已稳定 ++ 尾部」
    // 等于每个 head 的批量渲染（消息始终完整可见，只是分在回滚缓冲与条带两处），
    // 整张网格在闭合时按所有行定宽一次性提交。
    let full = "here:\n| A | B |\n|---|---|\n| 1 | 2 |\n| 3 | a wider cell |\n| 5 | 6 |\ndone";
    let width = 40;
    let batch: Vec<String> = message_lines(Role::Assistant, full, width)
        .iter()
        .map(plain)
        .collect();
    let mut render = StreamRender::new();
    let mut settled: Vec<String> = Vec::new();
    let mut previewed_forming_grid = false;
    for end in 1..=full.len() {
        if !full.is_char_boundary(end) {
            continue;
        }
        let head = &full[..end];
        settled.extend(render.commit(head, width).iter().map(plain));
        let tail: Vec<String> = render
            .preview(head, width, usize::MAX)
            .iter()
            .map(plain)
            .collect();
        // 回滚缓冲里绝不出现打开表格的碎片。
        if !head.contains("done") {
            assert!(
                !settled.iter().any(|r| r.contains('│')),
                "no table row commits before the close: {settled:?}"
            );
        }
        // 表格进行中，条带显示整张成形的网格——边框、表头与截至目前的行
        // （含刚到达的那一行）。
        if head.ends_with("| 3 | a wider cell |") {
            assert!(
                tail.iter().any(|r| r.contains('┌'))
                    && tail.iter().any(|r| r.contains("a wider cell")),
                "the forming grid previews whole: {tail:?}"
            );
            previewed_forming_grid = true;
        }
        // 完全可见性：表格打开时，回滚缓冲加条带能重建该 head 的批量渲染。
        if opens_a_table(head) {
            let batch_prefix: Vec<String> = message_lines(Role::Assistant, head, width)
                .iter()
                .map(plain)
                .collect();
            let mut visible = settled.clone();
            visible.extend(tail);
            assert_eq!(
                visible, batch_prefix,
                "scrollback + strip show the whole render at {head:?}"
            );
        }
    }
    settled.extend(render.finish(full, width).iter().map(plain));
    assert_eq!(settled, batch, "the whole grid commits at the close");
    assert!(previewed_forming_grid);
    // 而闭合把列宽定给了**最宽**的那一行，不是第一行。
    assert!(
        settled.iter().any(|r| r.contains("│ a wider cell │")),
        "columns fit the widest row: {settled:?}"
    );
}

#[test]
fn a_table_is_withheld_until_it_closes() {
    // 表格不是 head 稳定的，因此打开期间什么都不稳定；`finish` 整块冲刷，
    // 与批量渲染完全一致。
    let width = 40;
    let open = "| a | b |\n|---|---|\n| 1 | 2 |"; // header + delim + a row, unclosed
    let mut render = StreamRender::new();
    assert!(
        render.commit(open, width).is_empty(),
        "an open table commits nothing to scrollback"
    );
    let flushed = render.finish(open, width);
    assert_eq!(
        flushed,
        message_lines(Role::Assistant, open, width),
        "finish flushes the buffered table, matching the batch render"
    );
}

#[test]
fn streamed_code_never_recolours_settled_rows() {
    // 比代码宽度更长的代码行会折成多行；高亮器的一个字符前瞻（调用的 `(`）
    // 绝不能在本已稳定的行上重新着色。比较送入提交的 span 颜色（不只是文字）
    // 与最终渲染。
    let full = "```py\nsome_really_long_function_name_here()\n```";
    let width = 22; // content_width 20 → the long name wraps
    let styled = |l: &Line| -> Vec<(String, Option<Color>)> {
        l.spans
            .iter()
            .map(|s| (s.content.to_string(), s.style.fg))
            .collect()
    };
    let expected: Vec<Vec<(String, Option<Color>)>> = message_lines(Role::Assistant, full, width)
        .iter()
        .map(styled)
        .collect();

    // 逐字符流式送入，让某次提交边界落在标识符中间。
    let mut render = StreamRender::new();
    let mut got: Vec<Vec<(String, Option<Color>)>> = Vec::new();
    for end in 1..=full.len() {
        if !full.is_char_boundary(end) {
            continue;
        }
        got.extend(render.commit(&full[..end], width).iter().map(styled));
    }
    got.extend(render.finish(full, width).iter().map(styled));

    assert_eq!(got, expected, "a settled code row must never recolour");
}

#[test]
fn incremental_commits_rebuild_a_fenced_reply() {
    // 关键的 head 稳定性集成测试：逐块流式送入含围栏代码块的消息；已稳定的
    // 绘制加最终冲刷必须逐字等于完整消息，于是回滚缓冲永远不会与
    // resize/Ctrl+O 重绘不一致。
    let full = "Here is code:\n```python\ndef f():\n    return 1\n\n    x = 2\n```\nDone.";
    let width = 24;
    let expected: Vec<String> = message_lines(Role::Assistant, full, width)
        .iter()
        .map(plain)
        .collect();

    let mut render = StreamRender::new();
    let mut got: Vec<String> = Vec::new();
    let mut acc = String::new();
    for chunk in zeroth_model::demo::chunks(full) {
        acc.push_str(&chunk);
        got.extend(render.commit(&acc, width).iter().map(plain));
    }
    got.extend(render.finish(&acc, width).iter().map(plain));

    assert_eq!(got, expected, "fed commits reconstruct the code message");
}

// --- 流式提交的记账 ---

/// 对抗性差分测试：对若干难点消息与多个宽度，逐字符驱动 [`StreamRender`]
/// 并断言 (a) 已提交 + `finish` 精确重建批量 [`message_lines`] 渲染
/// （文字、颜色、**修饰符**——标题级别只差粗体/斜体，只比较 fg 会漏掉级别
/// 翻转），(b) 稳定行永不改变，(c) `tail(head)` 等于该 head 批量渲染的最后
/// 一行。这是防止不可变回滚缓冲被破坏的守卫：增量渲染绝不能与批量渲染分叉。
#[test]
fn every_prefix_matches_the_batch_render() {
    let styled = |l: &Line| -> Vec<(String, Option<Color>, Modifier)> {
        l.spans
            .iter()
            .map(|s| (s.content.to_string(), s.style.fg, s.style.add_modifier))
            .collect()
    };
    let corpus = [
        // 会折行多次的散文。
        "the quick brown fox jumps over the lazy dog and keeps on running along",
        // 散文、围栏代码块、再散文。
        "Intro line here.\n```python\ndef f(x):\n    return x + 1\n```\nOutro line.",
        // 一长代码行，其调用的 `(` 落在折行边界之后——重着色陷阱
        // （标识符只有在 `(` 到达时才变蓝）。
        "```rust\nfn some_really_long_function_name_that_wraps(argument: i32) -> i32 {\n    argument\n}\n```",
        // Python 三引号多行字符串（高亮跨绘制延续）。
        "```python\ndoc = \"\"\"first\nsecond line\nthird\"\"\"\nx = f(1)\n```",
        // C 块注释跨绘制延续。
        "```c\nint a; /* open\nstill comment\nclose */ int b;\n```",
        // Rust 生命周期（`'a` 不能开启字符串）+ 字符字面量。
        "```rust\nimpl<'a> Foo<'a> {\n    let c = 'x';\n}\n```",
        // 波浪线围栏、缩进围栏、代码里的空行。
        "~~~\nplain code\n\nmore\n~~~",
        "   ```\nindented fence body\n   ```",
        // ATX 标题与散文、裸代码块交错。
        "# Title\nsome text under it\n## Sub heading here that is quite long and wraps\n```\ncode\n```",
        // 整条消息就是一个代码块；末尾围栏不闭合。
        "```go\npackage main\nfunc main() {}",
        // 制表符缩进的 Go 代码：渲染路径上制表符展开为空格，因此每个 head 的
        // 已提交都必须仍与批量渲染一致（逐行纯变换，head 稳定）。
        "```go\nfunc main() {\n\tif x {\n\t\tfmt.Println(\"hi\")\n\t}\n}\n```",
        // 连续围栏（开即合）与空散文。
        "a\n\n```\n```\n\nb",
        // 多字节 UTF-8：散文与字符串里的 emoji 与中文，检验逐 head 的字符边界处理。
        "greeting 🎮 hello 世界 more text to wrap around\n```python\nprint(\"🎮 世界!\")\n```\ndone 🚀",
        // 四空格缩进代码块：此前有空行时逐字渲染为纯文本；稳定行在流入时保持不变。
        "intro line\n\n    def f(x):\n        return x + 1\nback to prose",
        // 长缩进代码行在窄宽度下硬断，块内还有空行（保留为代码），随后散文结束它。
        "note\n\n    a_really_long_indented_code_line_that_wraps_several_times = 42\n\n    tail\ndone",
        // 主题分隔线（空行后的 `---` 与 `***`）渲染为 `———`。
        "one\n\n---\n\ntwo",
        "a\n\n***\nb",
        // 缩进代码后接主题分隔线与更多散文。
        "lead\n\n    code_here()\n\n---\n\ntrailer",
        // 深标题：尾行只由 `#` 组成时其级别（→样式）未定——再加 `#` 会加深，
        // 第 7 个会翻成散文——所以内容宽 1 时其折行必须扣留
        // （`markdown::is_partial_heading`），与围栏同理。
        "lead\n###### deep heading level six",
        // 七井号翻转：`#######` 是散文而非标题。
        "a\n####### not a heading",
        // 尾部段落空行（模型在工具调用前输出 `…\n\n`）：每个 head 都要裁掉尾部
        // 空行，且已稳定的行绝不能因此回退。
        "building the thing now.\n\n",
        "first paragraph.\n\nsecond paragraph.\n\n",
        // 末尾仍打开的围栏**内部**的空行是内容而非尾部空行——必须保留
        // （`!in_code` 裁剪门）。
        "intro\n```\ncode\n\n",
        // --- GFM 表格（`docs/ui/markdown.md`）：整块缓冲、闭合才稳定，因此每个
        // head 与宽度下已提交都必须仍等于批量渲染（含极小宽度下的列收缩）。---
        "intro\n\n| Name | Type | Notes |\n|------|------|-------|\n| Alpha | String | Example row |\n| Beta | Number | Another row |\n\nafter",
        // 消息结束于一张表（无收尾行）——`finish` 冲刷它。
        "here is data:\n| a | b |\n|:--|--:|\n| 1 | 2 |",
        // 逐列对齐（左/中/右），随后散文收尾。
        "| L | C | R |\n| :-- | :-: | --: |\n| x | yy | zzz |\ntail",
        // 带竖线但**不是**表格的散文行（后面没有分隔行）：按纯散文全文显示，
        // 缓冲一行后冲刷。
        "use a | b pipe here\nnext line of prose",
        // 候选表头的分隔行列数不符 → 全是散文。
        "| a | b | c |\n|---|---|\nnot a table",
        // 表格后紧跟代码围栏（CodeStart 时冲刷）。
        "| a | b |\n|---|---|\n| 1 | 2 |\n```\ncode\n```",
        // 单列表格，然后散文。
        "| Item |\n|------|\n| one |\n| two |\ndone",
        // 长单元格表格必须在窄宽度下折成更高的行：逐行流入的提交加最终冲刷
        // 在每个 head/宽度下仍必须等于批量渲染，于是逐行流入与单元格折行保持 head 稳定。
        "data:\n\n| Name | Email | Role |\n|------|-------|------|\n| John Doe | john.doe@example.com | Developer |\n| Jane Smith | jane@corp.io | Manager |\n\nend",
        // 单元格含内联 markdown（`` `code` ``、**bold**）：单元格像散文一样内联解析，
        // 列按全宽定尺，因此扣留整表的已提交仍必须逐 head/宽度匹配批量
        // （含窄宽收缩）。
        "files:\n\n| Database | Modified |\n|----------|----------|\n| `core.db` | **Jul 13** |\n| plain.db | today |\n\nend",
        // 单元格长到在较窄扫描宽度下网格太挤而翻成 codex 风格键/值**记录**
        // （`docs/ui/table-streaming.md`）：该块（非首条记录前有 `─`）与网格一样
        // 整块缓冲、整体稳定，因此已提交加最终冲刷仍必须逐 head/宽度等于批量渲染。
        "summary:\n\n| Component | Description of the thing |\n|-----------|--------------------------|\n| Parser | Reads and validates the input tokens |\n| Renderer | Draws styled cells into the terminal |\n\ndone",
        // 硬换行的行（模型复述终端折行的源码）：带竖线的碎片（`96.4 ms |`、
        // `15.0 ms |`）不以 `|` 开头，会重新接回上一行
        // （`docs/ui/table-streaming.md`）——接合成形期间每个 head 的已提交与尾部
        // 都必须匹配批量渲染（含碎片中途、竖线尚未到达、尾部仍读作散文时）。
        "pings:\n\n| Host | Loss | RTT |\n|------|------|-----|\n| google | 0% | 86.8 /\n96.4 ms |\n| fb | 0% |\n15.0 ms |\n\ndone",
        // --- 内联强调（`docs/ui/markdown.md`）：行内局部，因此完整行的样式是最终的
        // （冻结行永不重排），尾部有未闭合记号时才扣留（`has_open_inline`）。
        // 已提交必须在每个 head/宽度匹配批量，含记号显现时的翻转与词中样式变化。---
        "first line **bold** here\nsecond *italic* line\nthird `code` end",
        // 强调提前闭合，随后长纯文本逐行流入。
        "this **bold** part settles then a long plain tail that wraps across several rows here",
        // 自身跨行折行的粗体短语（窄宽度硬断）。
        "**wide bold phrase that wraps across multiple rows** then plain tail here",
        // 跨折行的嵌套强调、代码 span、链接与图片。
        "nested **bold with _italic_ inside** and a `code span`\nsee [the docs](https://example.com/x) or ![pic](https://img/y.png) inline",
        // 非强调记号保持字面：带空格的 `*`、snake_case 的 `_`。
        "compute 2 * 3 and read foo_bar_baz then stop\ndone",
        // 删除线与内联代码相邻，随后收尾段落。
        "~~removed~~ and `kept` values differ\n\nsummary paragraph after a blank",
        // --- 列表与引用（`docs/ui/markdown.md`）：行内局部，冻结行永不重排；
        // 已提交必须在每个 head/宽度匹配批量，含 `-` 与半截主题分隔线的交接、
        // 悬挂缩进折行，以及带内联强调的列表文本。---
        "- first item\n- second item\n  - nested item\ndone",
        "1. one\n2. two\n10. ten\ntail",
        // 深嵌套：4 空格第三级（6 空格第四级）是嵌套项而不是缩进代码——
        // 紧凑列表保留每一级的缩进。
        "- top\n  - mid\n    - deep\n      - deeper\nend",
        // 松散嵌套列表：过去空行会把 4 空格项交给缩进代码规则；带列表记号的
        // 绘制行豁免于开启缩进块，因此在每个 head 都是（带样式的）列表项。
        "- a\n\n    - loose nested\n\n      2. deep ordered\nend",
        // 流式中途成形的嵌套有序记号：head `    5`（4+ 空格后的裸数字）必须扣留到
        // `.` 确认——否则会与最终列表渲染分叉（`is_partial_list_marker` 也管深缩进）。
        "quiz\n\n    5. five\n    6. six\nend",
        // 项目符号/缩进代码的悬崖：`    -` 预览为空嵌套项，但补全的 `    --…` 不是
        // 列表项——空行之后它开启缩进代码块。每个 head 都必须仍与自身批量渲染一致。
        "x\n\n    -- weird\nend",
        "> a quoted line\n> continued quote\n\nafter the quote",
        "- a bullet with **bold** and `code` that wraps over rows\n- next item",
        "intro\n\n- [x] done task\n- [ ] pending task\n\nafter",
        "* star bullet\n+ plus bullet\ndone",
        // --- Codex 块版式（`docs/ui/markdown.md` 的 *Block layout*）：容器栈、
        // 各作用域的最后一块与待定空行都逐行串联，它们发出的分隔符（块前、
        // 多行项与其兄弟之间）必须与批量渲染在同一位置提交，每个 head/宽度皆然。---
        "1. an item long enough to wrap at the narrow widths here\n1. next\n1. last\n\nafter",
        // 松散列表会压紧；第二段仍留在项内。
        "- a\n\n  second paragraph of a\n- b\n\n- c\nend",
        // 懒续行不改缩进地延续项的段落。
        "- item\nlazy line continues\n- next",
        // 引用里放标题、列表、空 `>` 与懒续行。
        "> ## Note\n> - one\n> - two\n>\n> body\nlazy\n\nafter",
        // 嵌套项下（4+ 空格）的围栏仍是围栏。
        "- a\n  - b\n\n    ```sh\n    ls -la\n    ```\n- c",
        // 项内缩进不足的围栏块仍是代码。
        "1. Install:\n   ```bash\nnpm install\n   ```\n2. Run",
        // 块间距：标题、段落后的列表、段落行后紧跟横线、懒续后结束的列表。
        "## Title\nText\n### Sub\n- a\nPara after list\n---\nMore",
        // 有序列表与引用里的任务框。
        "1. [x] done\n2. [ ] todo\n> - [x] quoted task",
        // CommonMark 内联：三重记号、拆开的闭合符、转义、实体、自动链接。
        "***bold italic*** and **x *y*** with \\*escaped\\* &amp; <https://e.com/x> &#169; end",
        // 空项与各种记号形状，然后切换类型的嵌套列表。
        "-\n- \n1.\n+ plus\n2) paren\n- a\n  1. x\n  - y\n- b",
        // 任务框的文字是段落文字：其后的 `10)` 不构成嵌套列表（模糊测试发现——
        // 任务框曾让记号循环继续跑）。
        "- [x] 10)\n- [ ] # not a heading\nend",
        // 围栏把自己的缩进从代码中剥离，顶层与项内皆然。
        "  ```python\n  def f():\n      return 1\n  ```\nafter",
        // 紧凑项让引用、标题或表格贴着自己的文字；空行使它重新变松散。
        "- item\n  > quoted\n- next\n  ### Sub\n- table\n  | a | b |\n  |---|---|\n  | 1 | 2 |\n- loose\n\n  > apart",
        // 缩进不到项文字位置（越过其记号）的子列表、围栏或引用仍留在项内，
        // 围栏代码保留自己的缩进；那里的段落行是懒续行。
        "1. **Step one**\n  - detail a\n  - detail b\n2. Install:\n  ```py\n  def f():\n      return 1\n  ```\n3. Note\n  > careful\n  lazy text\n10. Ten\n   - sub of ten",
        // 打开的表格以其缩进延续无竖线的行；一列缩进则是同级，保持编号。
        "1. Compare:\n  | A | B |\n  ---|---\n  1 | 2\n 2. Second\n3. Third",
        // 行首块部的制表符按 4 列制表位计：制表符嵌套项、被引用的项、记号后的
        // 制表符，以及代码保留自身制表符的制表符围栏。
        "- parent\n\t- tab child\n\t\t- deeper\n- next\n> - a\n>\t- b\n\n-\tafter marker\n\t```sh\n\tls\n\t\tindented\n\t```\ndone",
    ];

    for full in corpus {
        // 也纳入病态窄宽（内容宽 1–2），此时半截围栏记号会折成 ≥2 行——不变量
        // 在彼处同样成立（`markdown::is_partial_fence`），不只是可用宽度。
        for width in [3u16, 4, 5, 10, 16, 24, 40] {
            let expected: Vec<Vec<(String, Option<Color>, Modifier)>> =
                message_lines(Role::Assistant, full, width)
                    .iter()
                    .map(styled)
                    .collect();

            let mut render = StreamRender::new();
            let mut settled: Vec<Vec<(String, Option<Color>, Modifier)>> = Vec::new();
            for end in 1..=full.len() {
                if !full.is_char_boundary(end) {
                    continue;
                }
                let head = &full[..end];
                // 真实流式顺序：`commit` 在块到达时运行，绘制的 `tail` 在其后。
                // (a)/(b) 提交的行延展最终渲染的稳定头部。
                settled.extend(render.commit(head, width).iter().map(styled));
                assert_eq!(
                    settled[..],
                    expected[..settled.len()],
                    "a settled row diverged while streaming {full:?} (w={width})"
                );
                // (c) 尾部是本 head 批量渲染的**后缀**——表格外是最后一行，表格打开时是
                // 整段未提交的尾巴（成形中的块）（`docs/ui/table-streaming.md`）。
                let batch_prefix: Vec<Vec<(String, Option<Color>, Modifier)>> =
                    message_lines(Role::Assistant, head, width)
                        .iter()
                        .map(styled)
                        .collect();
                let got_preview: Vec<Vec<(String, Option<Color>, Modifier)>> = render
                    .preview(head, width, usize::MAX)
                    .iter()
                    .map(styled)
                    .collect();
                // ……允许条带的空白填充行越过批量渲染末尾（`docs/ui/slow-stream.md`）。
                let content = got_preview
                    .iter()
                    .rposition(|row| row.iter().any(|(t, ..)| !t.trim().is_empty()))
                    .map_or(0, |i| i + 1);
                let is_suffix = |got: &[Vec<(String, Option<Color>, Modifier)>]| {
                    got.len() <= batch_prefix.len()
                        && got[..] == batch_prefix[batch_prefix.len() - got.len()..]
                };
                assert!(
                    is_suffix(&got_preview) || is_suffix(&got_preview[..content]),
                    "tail must be a suffix of the batch render at {head:?} (w={width}):\n got {got_preview:?}\nwant a tail of {batch_prefix:?}"
                );
                // (d) 表格打开时，回滚缓冲加条带一起显示**整张**渲染——表格虽尚未稳定，
                // 却已看得见在流。条带越出块的空白填充行（`docs/ui/slow-stream.md`）
                // 不算内容，因此不计。
                if opens_a_table(head) {
                    assert_eq!(
                        settled.len() + content,
                        batch_prefix.len(),
                        "open table: settled + tail must span the whole render at {head:?} (w={width})"
                    );
                }
            }
            settled.extend(render.finish(full, width).iter().map(styled));
            assert_eq!(settled, expected, "reconstruct {full:?} (w={width})");
        }
    }
}

#[test]
fn incremental_commits_rebuild_the_whole_reply() {
    // 逐词流式送入消息，边送边提交稳定行，确认已稳定行（加最终冲刷）
    // 精确等于完整消息——无空缺、无重复、无乱序。
    let full = "the quick brown fox jumps over the lazy dog and then \
                some extra words to force several wrapped painted here";
    let width = 20;
    let expected: Vec<String> = message_lines(Role::Assistant, full, width)
        .iter()
        .map(plain)
        .collect();

    let mut render = StreamRender::new();
    let mut got: Vec<String> = Vec::new();
    let mut acc = String::new();
    for chunk in zeroth_model::demo::chunks(full) {
        acc.push_str(&chunk);
        got.extend(render.commit(&acc, width).iter().map(plain));
    }
    got.extend(render.finish(&acc, width).iter().map(plain));

    assert_eq!(got, expected);
}

/// 对一条消息的**每个 head**（逐字符）穷尽驱动 [`StreamRender`]，证明两条
/// 让不可变回滚缓冲保持健全的不变量（CLAUDE.md 不变量 2）：稳定行**绝不**
/// 重发或改变；稳定行加最终冲刷精确重建整条消息。涵盖散文消息与围栏代码
/// 消息（高亮携带的情形）。
#[test]
fn every_prefix_is_stable() {
    // 比较完整的带样式行（文字 + 每个 span 的 fg），扫描才能抓住重着色——
    // 例如代码标识符在调用 `(` 到达时才变蓝，而不只是文字变化。
    let styled = |l: &Line| -> Vec<(String, Option<Color>)> {
        l.spans
            .iter()
            .map(|s| (s.content.to_string(), s.style.fg))
            .collect()
    };
    for full in [
        "a short prose message that wraps a few times across the width here",
        "intro line\n```python\ndef long_function_name_here(x):\n    s = \"\"\"multi\n    line\"\"\"\n    return s\n```\nend",
    ] {
        let width = 18;
        let expected: Vec<Vec<(String, Option<Color>)>> =
            message_lines(Role::Assistant, full, width)
                .iter()
                .map(styled)
                .collect();

        let mut render = StreamRender::new();
        let mut settled: Vec<Vec<(String, Option<Color>)>> = Vec::new();
        for end in 1..full.len() {
            if !full.is_char_boundary(end) {
                continue;
            }
            settled.extend(render.commit(&full[..end], width).iter().map(styled));
            // 目前稳定的一切都必须是最终渲染的稳定前缀——绝不是之后会改文字或颜色的行。
            assert_eq!(
                settled[..],
                expected[..settled.len()],
                "a settled row changed while streaming {full:?}"
            );
        }
        settled.extend(render.finish(full, width).iter().map(styled));
        assert_eq!(settled, expected, "reconstruct {full:?}");
    }
}

#[test]
fn the_last_line_is_withheld() {
    // "hi there" 只占一行 → 尚无稳定内容。
    let mut render = StreamRender::new();
    assert!(render.commit("hi there", 80).is_empty());
}

#[test]
fn the_tail_never_shows_a_settled_row() {
    // 慢流重复行 bug 的回归：以换行结尾的块完成了一行，`commit` 不得在条带仍
    // 预览它时冲刷进回滚缓冲，否则该行显示两次（一次稳定、一次预览）直到下一块
    // 到达。按真实顺序（先 commit 再 tail）驱动每个 head，断言尾部绝不是已稳定行。
    let styled = |l: &Line| -> Vec<(String, Option<Color>)> {
        l.spans
            .iter()
            .map(|s| (s.content.to_string(), s.style.fg))
            .collect()
    };
    let width = 24;
    for full in [
        "first line here\nsecond line here\n\nthird paragraph line",
        "- bullet one\n- bullet two\n- bullet three\n",
        "some words that wrap a little here\n\nnext paragraph body\n",
        "## Heading Row\n\nbody text below it\n",
        // 流式表格：其行逐步提交，所以尾部（最后送入的内容行）绝不能与已稳定行
        // 重复（`docs/ui/table-streaming.md`）。
        "here:\n| A | B |\n|---|---|\n| 1 | 2 |\n| 3 | 4 |\ndone\n",
    ] {
        let mut render = StreamRender::new();
        let mut settled: Vec<Vec<(String, Option<Color>)>> = Vec::new();
        for end in 1..=full.len() {
            if !full.is_char_boundary(end) {
                continue;
            }
            let head = &full[..end];
            settled.extend(render.commit(head, width).iter().map(styled));
            for p in render.preview(head, width, usize::MAX) {
                let p = styled(&p);
                // 非空的尾部行不得已坐在回滚缓冲里。
                if p.iter().any(|(t, _)| !t.trim().is_empty()) {
                    assert!(
                        !settled.contains(&p),
                        "tail {p:?} duplicates a settled row streaming {full:?} at {head:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn the_tail_is_the_unsettled_remainder() {
    // 条带尾部 = 批量渲染减去回滚缓冲已持有的部分——廉价算得。过去它取
    // "最后一个完整行"，与提交边界无关，于是扣留的多行行会丢行，收尾 ``` 会
    // 重显示已稳定行（见 `tail_and_scrollback_show_the_whole_reply`）。
    // 在一条增长的代码消息上检验——两种算法分歧之处。
    let full = "Here:\n```rust\nfn main() {\n    println!(\"hi\");\n}\n```";
    let width = 30;
    let mut render = StreamRender::new();
    let mut settled: Vec<String> = Vec::new();
    for end in 1..=full.len() {
        if !full.is_char_boundary(end) {
            continue;
        }
        let acc = &full[..end];
        settled.extend(render.commit(acc, width).iter().map(plain));
        let got: Vec<String> = render
            .preview(acc, width, usize::MAX)
            .iter()
            .map(plain)
            .collect();

        let mut expected: Vec<String> = message_lines(Role::Assistant, acc, width)
            .iter()
            .map(plain)
            .collect();
        // 此处不裁剪：`message_lines` 已丢弃围栏外的消息尾空行，并保留围栏内的——
        // 正是尾部遵循的规则。唯一通融是条带的空白填充，保留它才不会在两个记号
        // 之间收缩（`docs/ui/slow-stream.md`）。
        expected.drain(..settled.len().min(expected.len()));
        assert!(
            matches_up_to_padding(&got, &expected, |s| blank_text(s)),
            "tail mismatch at {acc:?}: {got:?} vs {expected:?}"
        );
    }
    // 推进尾部绝不扰动提交：两者合起来仍精确重建整条消息。
    settled.extend(render.finish(full, width).iter().map(plain));
    assert_eq!(
        settled,
        message_lines(Role::Assistant, full, width)
            .iter()
            .map(plain)
            .collect::<Vec<_>>()
    );
}

#[test]
fn a_width_change_rebuilds_the_strip() {
    // 流式中途改宽（resize）必须从头重建缓存——无残留行、无 panic——
    // 与边界的 `reset` 加重新提交一致。
    let text = "the quick brown fox jumps over the lazy dog";
    let mut render = StreamRender::new();
    let narrow = render.commit(text, 6);
    assert!(!narrow.is_empty(), "a narrow wrap commits several painted");

    // 更宽地重折：缓存重建；已稳定 + finish 仍等于新宽度下的整条消息。
    let wide_commit = render.commit(text, 80);
    let wide_finish = render.finish(text, 80);
    let got: Vec<String> = wide_commit
        .iter()
        .chain(wide_finish.iter())
        .map(plain)
        .collect();
    let expected: Vec<String> = message_lines(Role::Assistant, text, 80)
        .iter()
        .map(plain)
        .collect();
    assert_eq!(got, expected, "rebuilt at the new width");
}

#[test]
fn a_trailing_paragraph_break_is_trimmed() {
    // 逐字符流式送入 "text.\n\n"（模型在工具调用前的真实输出）再 finish，
    // 不得提交尾部空行——否则边界的单个间隔会叠成三个（报告过的 bug）。
    let full = "Building it.\n\n";
    let width = 80;
    let mut render = StreamRender::new();
    let mut got: Vec<String> = Vec::new();
    for end in 1..=full.len() {
        if !full.is_char_boundary(end) {
            continue;
        }
        got.extend(render.commit(&full[..end], width).iter().map(plain));
    }
    got.extend(render.finish(full, width).iter().map(plain));
    assert_eq!(
        got,
        vec!["● Building it.".to_string()],
        "no trailing blanks"
    );
}

#[test]
fn an_open_line_repaints_its_settled_rows() {
    // 稳定计数可能指到 `frozen` 之外（尚未见到换行的散文行的折行）——这些行
    // 也已进入回滚缓冲，重绘必须重现它们。
    let width = 18;
    let before = "a long prose line that wraps into a good number of rows here";
    let mut render = StreamRender::new();
    let settled: Vec<String> = render.commit(before, width).iter().map(plain).collect();
    assert!(
        settled.len() > 1,
        "several wrapped rows are stable: {settled:?}"
    );
    let full = format!("{before} and more");
    let tail: Vec<String> = repaint_tail(
        &[],
        Some(&full),
        &mut render,
        width,
        100,
        &PathDisplay::VERBATIM,
        true,
    )
    .iter()
    .map(plain)
    .collect();
    assert_eq!(tail, settled);
}

/// `head` 是否结束在**打开的** GFM 表格里——最后一个非空源行仍是表格行/
/// 分隔行/表头，且块确实开过：尾部连续的表格行必须以表头候选开头
/// （`markdown::is_table_header_candidate`），因为只带竖线的散文行如今
/// 不再开启表格（流式稳定语法）。差分测试用它正好跳过尾部相等检查——
/// 那里流式尾部有意显示最后内容行，而不是批量冲刷出的底边。
fn opens_a_table(head: &str) -> bool {
    let painted: Vec<&str> = head.split('\n').filter(|l| !l.trim().is_empty()).collect();
    let run_start = painted
        .iter()
        .rposition(|l| !markdown::is_table_row(l))
        .map_or(0, |i| i + 1);
    run_start < painted.len() && markdown::is_table_header_candidate(painted[run_start])
}

/// 丢弃尾部的全空白行，使屏幕（回滚 + 条带）与批量渲染的比较不被任何
/// 一侧尚未释放的段落空行干扰。
fn trim_trailing_blanks(rows: &mut Vec<String>) {
    while rows.last().is_some_and(|r| r.trim().is_empty()) {
        rows.pop();
    }
}

/// 差分不变量驱动的全部消息。每条都以 [`StreamRender::commit`] 会扣留的
/// 状态收尾——打开的围栏、未闭合的内联记号、成形中的表格——正是回滚缓冲
/// 与条带可能分歧之处。
const SPLIT_CORPUS: &[(&str, &str)] = &[
    (
        "prose",
        "the quick brown fox jumps over the lazy dog repeatedly today ok",
    ),
    (
        "paragraphs",
        "first paragraph here that wraps a bit\n\nsecond paragraph follows along",
    ),
    (
        "bold",
        "some **bold text here** and more prose following along after it",
    ),
    (
        "code span",
        "you can call the `calculate_the_thing` helper to do that now",
    ),
    (
        "link",
        "please read [the official documentation](https://example.com/docs) first",
    ),
    (
        "heading",
        "## A rather long heading that wraps across several rows\nbody",
    ),
    (
        "list",
        "- first item here\n- second item that wraps a little\n- third",
    ),
    (
        "fence",
        "text\n```python\ndef calculate(a, b):\n    return a + b\n```\nafter",
    ),
    (
        "long code line",
        "```rust\nfn very_long_function_name_with_a_really_long_signature(input: &str) -> String {\n    todo!()\n}\n```",
    ),
    (
        "table",
        "intro\n\n| col | val |\n|-----|-----|\n| x | y |\n\noutro",
    ),
    ("rule", "para one here\n\n---\n\npara two here"),
    ("quote", "> quoted line one here\n> quoted line two\nnormal"),
    ("cjk", "中文测试内容这是一个很长的句子用来测试换行行为"),
    (
        "emoji",
        "hello 👋 world 🌍 test 🎉 of emoji wrapping here now",
    ),
];

#[test]
fn tail_and_scrollback_show_the_whole_reply() {
    // `a_table_previews_while_forming_and_commits_whole` 对成形表格陈述的不变量，
    // 推广到每条消息：任何时刻已稳定行加条带尾部都恰是"截至目前"的批量渲染——
    // 屏幕上没有重复，也没有缺失。
    //
    // 在此成立之前，两半都曾可达。`commit` 按**源行**扣留（整行围栏代码、
    // 带未闭合 `**`/`[` 的行），而 `tail` 自行挑**一行**：扣留行折成 N 行时只显示
    // 最后一行（其余 N-1 行在该行稳定前根本不在屏上），扣留行渲染成**零**行时
    // （收尾 ```）又回退到已稳定的最后一行（每个围栏代码块闭合的瞬间都把最后
    // 一行代码画了两遍）。
    for (name, full) in SPLIT_CORPUS {
        for width in [20u16, 40, 80] {
            let mut render = StreamRender::new();
            let mut settled: Vec<String> = Vec::new();
            for end in 1..=full.len() {
                if !full.is_char_boundary(end) {
                    continue;
                }
                let head = &full[..end];
                settled.extend(render.commit(head, width).iter().map(plain));
                let tail: Vec<String> = render
                    .preview(head, width, usize::MAX)
                    .iter()
                    .map(plain)
                    .collect();

                let mut want: Vec<String> = message_lines(Role::Assistant, head, width)
                    .iter()
                    .map(plain)
                    .collect();
                trim_trailing_blanks(&mut want);
                let mut have = settled.clone();
                have.extend(tail.iter().cloned());
                trim_trailing_blanks(&mut have);

                assert_eq!(
                    have, want,
                    "[{name}] width {width}: screen != message after {head:?}\n\
                     settled: {settled:?}\npreview: {tail:?}"
                );
            }
        }
    }
}

#[test]
fn a_wrapped_code_line_previews_all_rows() {
    // 围栏内的长代码行整行扣留（颜色要到行尾才定），所以条带是它唯一能出现的
    // 地方。只预览最后一行会藏住其余部分——宽度 40 下一个宽 `vec![…]` 字面量
    // 有 28 行从屏上消失，然后又一次性落下。
    let full =
        "```rust\nfn very_long_function_name_with_a_really_long_signature(x: &str) -> String {";
    let width = 40;
    let mut render = StreamRender::new();
    let settled = render.commit(full, width);
    assert!(
        settled.is_empty(),
        "the open code line is withheld from scrollback: {settled:?}"
    );
    let tail: Vec<String> = render
        .preview(full, width, usize::MAX)
        .iter()
        .map(plain)
        .collect();
    assert!(
        tail.len() > 1,
        "every wrapped row of the withheld line previews, not just its last: {tail:?}"
    );
    assert_eq!(
        tail,
        message_lines(Role::Assistant, full, width)
            .iter()
            .map(plain)
            .collect::<Vec<_>>(),
        "the strip shows the whole message while nothing has settled"
    );
}

#[test]
fn a_closing_fence_never_previews_a_settled_row() {
    // 镜像情形：尾行是收尾 ```，渲染成**零**行。旧回退伸手去够最后的冻结行——
    // 已在回滚缓冲里——于是块的最后一行代码被画两次，一次稳定、一次在条带里，
    // 每个围栏代码块都如此。
    let full = "```py\nx = 1\n```";
    let width = 40;
    let mut render = StreamRender::new();
    let settled: Vec<String> = render.commit(full, width).iter().map(plain).collect();
    assert_eq!(settled, vec!["● x = 1".to_string()]);
    let tail: Vec<String> = render
        .preview(full, width, usize::MAX)
        .iter()
        .map(plain)
        .collect();
    assert!(
        tail.iter().all(|row| row.trim().is_empty()),
        "nothing is left uncommitted, so the strip previews no content: {tail:?}"
    );
}

#[test]
fn the_strip_never_shrinks_between_tokens() {
    // 区域以内容为锚，离开条带的行必须是移入回滚缓冲的行——否则盒子会向上跳、
    // 一个记号后又落回，慢模型下这种弹跳看得见（`docs/ui/slow-stream.md`）。
    // 两种形状正是如此，且都发生在代码围栏逐字符送入时：收尾 ``` 让尾部无内容
    // （槽位与间隔消失——两行），段落空行后的开头 ``` 让原本 `` `` `` 占着的行
    // 空出来（一行）。按边界节奏驱动——逐字符 commit 再 tail——要求尾部丢失的
    // 行不超过该步稳定的行。
    // 表格是第三种形状：窄宽度下，表头在分隔行流入时折作散文，分隔行确认后
    // 塌成更短的网格，首行到达时网格又翻成键/值记录。
    for full in [
        "Intro line.\n\n```py\nx = 1\n```\n\n```rs\nlet y = 2;\n```\n\nOutro.",
        "## A table\n\n| Element | Rendered as | Streams as |\n|---------|-------------|------------|\n| Heading | bold text | one line |\n| Fence | code | held whole |\n\ndone",
    ] {
        for width in [20u16, 40, 80] {
            let mut render = StreamRender::new();
            let mut prev_rows = 0usize;
            for end in 1..=full.len() {
                let head = &full[..end];
                let committed_now = render.commit(head, width).len();
                let rows = render.preview(head, width, usize::MAX).len();
                assert!(
                    rows + committed_now >= prev_rows,
                    "w={width}: the strip shrank from {prev_rows} to {rows} rows with \
                     {committed_now} row(s) committing at {head:?} — the box would hop up"
                );
                prev_rows = rows;
            }
        }
    }
}

#[test]
fn a_fence_line_previews_one_blank_row() {
    // 弹跳背后的两种围栏状态，按形状钉住。收尾 ``` 在每行代码都稳定后预览一个
    // 空行——下一行将落的位置——而不是什么都没有；段落空行后的开头 ``` 保留
    // 一个记号之前 `` `` `` 散文占着的行。按边界节奏逐 head 送入（每次 commit，
    // 再画尾），因为填充所依赖的地板是**上一次**尾部的高度，所以这里必须像
    // 记号之间那样在片段之间绘制条带。
    let width = 40;
    let stream = |render: &mut StreamRender, text: &str| {
        let mut rows = Vec::new();
        for end in 1..=text.len() {
            let _ = render.commit(&text[..end], width);
            rows = render.preview(&text[..end], width, usize::MAX);
        }
        rows.iter().map(plain).collect::<Vec<_>>()
    };
    let mut render = StreamRender::new();
    let closed = stream(&mut render, "```py\nx = 1\n```\n");
    assert_eq!(
        closed,
        vec!["  ".to_string()],
        "the closing fence: one blank row"
    );
    let mut render = StreamRender::new();
    let opener = stream(&mut render, "Intro.\n\n```");
    assert_eq!(
        opener,
        vec!["  ".to_string(), "  ".to_string()],
        "the opener after a paragraph break: the break's blank row and the placeholder"
    );
    // ……而占位符是几何而不是内容：下一行占据它的位置，不叠在它下面。
    let mut render = StreamRender::new();
    let next = stream(&mut render, "```py\nx = 1\n```\nnext");
    assert_eq!(next, vec!["  next".to_string()]);
    // 项目符号归位的情形不受影响：尚未稳定任何东西的消息预览自己的符号，
    // 而不是裸空行。
    let mut render = StreamRender::new();
    let first = stream(&mut render, "```py");
    assert_eq!(first, vec!["● ".to_string()]);
}

#[test]
fn a_tall_unsettled_tail_follows_the_row_cap() {
    // `max_rows` 过去只限制成形表格的尾部——唯一可能长得超过条带的情形。
    // 现在任何扣留的源行都可能如此：窄宽度下的长代码行，或 purge 重建后
    // 重置前沿的整段半截消息（`repaint_conversation`）。上限也必须约束它们，
    // 否则 `preview_rows` 预留的行数会超过终端，把盒子挤出屏幕；
    // `ui::stream_preview_max_rows` 正是边界所传的值。
    let full = format!("```py\nx = [{}]", "1234567890, ".repeat(60));
    let width = 30;
    let mut render = StreamRender::new();
    let settled = render.commit(&full, width);
    assert!(settled.is_empty(), "the open code line is withheld whole");
    let uncapped = render.preview(&full, width, usize::MAX);
    assert!(
        uncapped.len() > 6,
        "the withheld line really does wrap tall: {}",
        uncapped.len()
    );
    let capped: Vec<String> = render.preview(&full, width, 6).iter().map(plain).collect();
    assert_eq!(capped.len(), 6, "the cap bounds the strip");
    assert_eq!(
        capped,
        uncapped
            .iter()
            .skip(uncapped.len() - 6)
            .map(plain)
            .collect::<Vec<_>>(),
        "it tail-follows — the NEWEST rows survive, the top scrolls out"
    );
}
