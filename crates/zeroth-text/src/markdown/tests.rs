use super::*;

#[test]
fn list_item_detects_bullets_and_ordered() {
    let b = list_item("- hello").unwrap();
    assert_eq!(b.indent, 0);
    assert_eq!(b.marker, ListMarker::Bullet('-'));
    assert_eq!(b.content, "hello");
    let n = list_item("  2) world").unwrap();
    assert_eq!(n.indent, 2);
    assert_eq!(n.marker, ListMarker::Ordered(2, ')'));
    assert_eq!(n.content, "world");
    assert_eq!(
        list_item("* star").unwrap().marker,
        ListMarker::Bullet('*'),
        "the bullet's char is kept: CommonMark starts a new list when it changes"
    );
    assert_eq!(
        list_item("10. ten").unwrap().marker,
        ListMarker::Ordered(10, '.')
    );
    // 任务列表项就是普通列表项，其 `[x]` 保持为字面文本。
    assert_eq!(list_item("- [x] done").unwrap().content, "[x] done");
}

#[test]
fn list_item_rejects_non_lists() {
    assert!(list_item("---").is_none(), "thematic break, not a list");
    assert!(list_item("1.no space").is_none());
    assert!(list_item("-nospace").is_none());
    assert!(list_item("plain").is_none());
    assert!(
        list_item("\t- tab indented").is_none(),
        "tab indent is code"
    );
}

#[test]
fn list_item_accepts_deep_nesting_indents() {
    // 三级列表项缩进 4 个以上空格——这是嵌套项，不是缩进代码
    // （模型每级嵌套 2 或 4 个空格；旧的 ≤3 上限会把三级
    // 压到第 0 列，反而缩进到其父项之外）。
    let deep = list_item("    - deep").expect("a 4-space bullet is a nested item");
    assert_eq!(deep.indent, 4);
    assert_eq!(deep.marker, ListMarker::Bullet('-'));
    assert_eq!(deep.content, "deep");
    let deeper = list_item("      3) deeper").expect("a 6-space ordered item");
    assert_eq!(deeper.indent, 6);
    assert_eq!(deeper.marker, ListMarker::Ordered(3, ')'));
    assert_eq!(deeper.content, "deeper");
}

#[test]
fn is_partial_list_marker_flags_bare_digit_runs() {
    assert!(is_partial_list_marker("1"));
    assert!(is_partial_list_marker("10"));
    assert!(is_partial_list_marker("  3"));
    // 标记后面什么都没有时同样未定：一个空格会使其成为列表项
    // （后续行缩进到其下），其他内容则视为普通文本
    // （`1.5`、`+x`）——因此该行暂不能提交。
    assert!(is_partial_list_marker("1."));
    assert!(is_partial_list_marker("12)"));
    assert!(is_partial_list_marker("+"));
    assert!(is_partial_list_marker("-"));
    assert!(is_partial_list_marker("      *"), "at any nesting depth");
    assert!(!is_partial_list_marker("1. x"), "a settled item");
    assert!(!is_partial_list_marker("1.5"), "prose");
    assert!(
        !is_partial_list_marker("--"),
        "a thematic run, not a marker"
    );
    assert!(!is_partial_list_marker("1 x"), "prose");
    assert!(!is_partial_list_marker(""));
    assert!(
        is_partial_list_marker("    5"),
        "a nested ordered marker forms at 4+ spaces too (list_item accepts them)"
    );
    assert!(!is_partial_list_marker("abc"));
}

#[test]
fn a_nested_list_item_after_a_blank_is_not_indented_code() {
    // 缩进代码规则（空行后 ≥4 个空格）不能吞掉松散列表中的
    // 嵌套列表项——行内的 list_item 优先。
    let mut sc = BlockScanner::new();
    assert_eq!(sc.classify("- top"), LineKind::Prose);
    assert_eq!(sc.classify(""), LineKind::Prose);
    assert_eq!(
        sc.classify("    - nested"),
        LineKind::Prose,
        "a nested bullet, not code"
    );
    assert_eq!(
        sc.classify("      1. deeper"),
        LineKind::Prose,
        "a nested ordered item, not code"
    );
    // parse_blocks 的结果一致：整体是一个普通文本块。
    let blocks = parse_blocks("- top\n\n    - nested\n      1. deeper");
    assert_eq!(blocks.len(), 1, "{blocks:?}");
    assert!(matches!(&blocks[0], Block::Prose(_)), "{blocks:?}");
    // 空行之后真正的代码行仍会开启缩进代码块。
    let mut sc = BlockScanner::new();
    assert_eq!(sc.classify("text"), LineKind::Prose);
    assert_eq!(sc.classify(""), LineKind::Prose);
    assert_eq!(sc.classify("    let x = 1;"), LineKind::Code);
    assert_eq!(
        sc.classify("    - inside the open block"),
        LineKind::Code,
        "a bullet-looking line CONTINUES an open indented block"
    );
}

#[test]
fn block_quote_strips_the_marker() {
    assert_eq!(block_quote("> quoted"), Some("quoted"));
    assert_eq!(block_quote(">no space"), Some("no space"));
    assert_eq!(block_quote(">"), Some(""));
    assert_eq!(block_quote("  > indented"), Some("indented"));
    assert_eq!(block_quote("not a quote"), None);
    assert_eq!(block_quote("    > code"), None, "4-space is code");
}

#[test]
fn parse_inline_keeps_plain_text_as_one_node() {
    assert_eq!(
        parse_inline("just plain text"),
        vec![Inline::Text("just plain text".into())]
    );
    assert_eq!(parse_inline(""), vec![]);
}

#[test]
fn parse_inline_splits_bold_italic_strike() {
    use Inline::{Bold, Italic, Strike, Text};
    assert_eq!(
        parse_inline("a **b** c"),
        vec![
            Text("a ".into()),
            Bold(vec![Text("b".into())]),
            Text(" c".into())
        ]
    );
    assert_eq!(
        parse_inline("*i* x"),
        vec![Italic(vec![Text("i".into())]), Text(" x".into())]
    );
    assert_eq!(parse_inline("~~s~~"), vec![Strike(vec![Text("s".into())])]);
    // 在 `**` 上粗体优先于斜体。
    assert_eq!(parse_inline("__b__"), vec![Bold(vec![Text("b".into())])]);
}

#[test]
fn parse_inline_handles_code_links_images() {
    use Inline::{Code, Image, Link, Text};
    assert_eq!(
        parse_inline("run `x = 1` now"),
        vec![
            Text("run ".into()),
            Code("x = 1".into()),
            Text(" now".into())
        ]
    );
    assert_eq!(
        parse_inline("[docs](https://x.com)"),
        vec![Link {
            text: vec![Text("docs".into())],
            url: "https://x.com".into()
        }]
    );
    assert_eq!(
        parse_inline("![alt text](https://img.png)"),
        vec![Image {
            alt: "alt text".into()
        }]
    );
}

#[test]
fn parse_inline_leaves_unclosed_or_literal_markers_as_text() {
    // 未闭合的标记保持字面。
    assert_eq!(parse_inline("a **b"), vec![Inline::Text("a **b".into())]);
    assert_eq!(parse_inline("`open"), vec![Inline::Text("`open".into())]);
    // 词内下划线（snake_case）不是强调。
    assert_eq!(
        parse_inline("call foo_bar_baz()"),
        vec![Inline::Text("call foo_bar_baz()".into())]
    );
    // 两侧有空格包围的 `*`（乘法）不是强调。
    assert_eq!(
        parse_inline("2 * 3 = 6"),
        vec![Inline::Text("2 * 3 = 6".into())]
    );
}

#[test]
fn parse_inline_nests_emphasis() {
    use Inline::{Bold, Italic, Text};
    assert_eq!(
        parse_inline("**bold _and italic_**"),
        vec![Bold(vec![
            Text("bold ".into()),
            Italic(vec![Text("and italic".into())]),
        ])]
    );
}

#[test]
fn parse_inline_resolves_triple_and_nested_runs_like_commonmark() {
    use Inline::{Bold, Italic, Text};
    // `***x***` 是强调包裹粗体（CommonMark / pulldown-cmark），
    // 而旧的最长标记优先匹配器会把 `*x*` 显示为粗体。
    let bold_italic = vec![Italic(vec![Bold(vec![Text("x".into())])])];
    assert_eq!(parse_inline("***x***"), bold_italic);
    assert_eq!(parse_inline("___x___"), bold_italic);
    // 结尾的 `***` 运行会在它闭合的两个开启标记之间拆分。
    assert_eq!(
        parse_inline("**x *y***"),
        vec![Bold(vec![
            Text("x ".into()),
            Italic(vec![Text("y".into())])
        ])]
    );
    assert_eq!(
        parse_inline("*x **y***"),
        vec![Italic(vec![
            Text("x ".into()),
            Bold(vec![Text("y".into())])
        ])]
    );
    // 较长运行中剩余的标记保持字面。
    assert_eq!(
        parse_inline("**x*"),
        vec![Text("*".into()), Italic(vec![Text("x".into())])]
    );
}

#[test]
fn parse_inline_follows_commonmark_flanking() {
    use Inline::{Bold, Text};
    assert_eq!(
        parse_inline("**Status:** Most popular"),
        vec![
            Bold(vec![Text("Status:".into())]),
            Text(" Most popular".into())
        ]
    );
    assert_eq!(
        parse_inline("a**b**c"),
        vec![
            Text("a".into()),
            Bold(vec![Text("b".into())]),
            Text("c".into())
        ],
        "intraword `*` emphasis"
    );
    assert_eq!(
        parse_inline("snake_case_name_"),
        vec![Text("snake_case_name_".into())],
        "intraword `_` is never emphasis"
    );
    assert_eq!(
        parse_inline("**foo:**bar"),
        vec![Text("**foo:**bar".into())],
        "a closer after punctuation needs a space or punctuation after it"
    );
    // CJK 文本词间没有空格，因此紧邻 CJK 字母的全角标点之后的闭合标记
    // （或其前面的开启标记）仍然算数——即常见的 `**标题：**内容` 形式。
    assert_eq!(
        parse_inline("**注意：**这是"),
        vec![Bold(vec![Text("注意：".into())]), Text("这是".into())]
    );
    assert_eq!(
        parse_inline("这是**“引用”**吧"),
        vec![
            Text("这是".into()),
            Bold(vec![Text("“引用”".into())]),
            Text("吧".into())
        ]
    );
}

#[test]
fn parse_inline_backslash_escapes_drop_the_backslash() {
    use Inline::{Code, Text};
    assert_eq!(
        parse_inline(r"\*not italic\*"),
        vec![Text("*not italic*".into())]
    );
    assert_eq!(parse_inline(r"1\. item"), vec![Text("1. item".into())]);
    assert_eq!(parse_inline(r"a\_b\_c"), vec![Text("a_b_c".into())]);
    assert_eq!(parse_inline(r"\\"), vec![Text(r"\".into())]);
    assert_eq!(
        parse_inline(r"C:\path\to"),
        vec![Text(r"C:\path\to".into())],
        "a backslash before a non-punctuation char is literal"
    );
    assert_eq!(
        parse_inline(r"\`not code\`"),
        vec![Text("`not code`".into())]
    );
    assert_eq!(
        parse_inline(r"`a\*b`"),
        vec![Code(r"a\*b".into())],
        "escapes are literal inside code"
    );
}

#[test]
fn parse_inline_angle_autolinks_drop_the_brackets() {
    use Inline::{Text, Url};
    assert_eq!(
        parse_inline("see <https://x.com/a>."),
        vec![
            Text("see ".into()),
            Url {
                text: "https://x.com/a".into(),
                target: "https://x.com/a".into()
            },
            Text(".".into())
        ]
    );
    assert_eq!(
        parse_inline("<me@example.com>"),
        vec![Url {
            text: "me@example.com".into(),
            target: "mailto:me@example.com".into()
        }]
    );
    assert_eq!(parse_inline("<div>"), vec![Text("<div>".into())]);
    assert_eq!(parse_inline("a < b > c"), vec![Text("a < b > c".into())]);
    assert_eq!(
        parse_inline("<https://x.com/a b>"),
        vec![Text("<https://x.com/a b>".into())],
        "an autolink holds no space"
    );
}

#[test]
fn parse_inline_decodes_html_entities() {
    use Inline::Text;
    assert_eq!(
        parse_inline("Tom &amp; Jerry"),
        vec![Text("Tom & Jerry".into())]
    );
    assert_eq!(parse_inline("&lt;tag&gt;"), vec![Text("<tag>".into())]);
    assert_eq!(parse_inline("&#169; &#x2014;"), vec![Text("© —".into())]);
    assert_eq!(parse_inline("a&nbsp;b"), vec![Text("a\u{a0}b".into())]);
    assert_eq!(
        parse_inline("&bogus; AT&T"),
        vec![Text("&bogus; AT&T".into())]
    );
    assert_eq!(parse_inline("&#0;"), vec![Text("\u{fffd}".into())]);
}

#[test]
fn parse_inline_stays_linear_on_a_line_of_unmatched_markers() {
    // 每个找不到开启标记的闭合标记都会提升 `openers_bottom`，因此一行
    // 从不配对的巨大标记串（压缩后的 blob、glob 列表）只需
    // 一遍扫描，而不是每个标记都回溯一次。
    let closers = "a* ".repeat(60_000);
    let mixed = "a*a ".repeat(60_000);
    let started = std::time::Instant::now();
    assert_eq!(parse_inline(&closers), vec![Inline::Text(closers.clone())]);
    assert_eq!(parse_inline(&mixed).len(), 60_000 + 1);
    assert!(!has_open_inline(&closers));
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "took {:?}",
        started.elapsed()
    );
}

#[test]
fn parse_inline_stays_linear_on_a_line_of_unclosed_brackets() {
    // 过去每个未能开启链接的 `[` 都会重新扫描该行剩余部分，
    // 且要扫两遍（一遍尝试匹配链接，一遍判断它是否仍可能
    // 成形）——一行 25 KB 的 `![` 每次渲染要花一秒多，
    // 而流式回复的每个分块都要承担这个开销。现在
    // 方括号和圆括号每行只匹配一次。
    let lines = [
        ("![a ".repeat(6_000), true),
        ("[a ".repeat(8_000), true),
        ("[a](b ".repeat(4_000), true),
        ("(a [b] ".repeat(4_000), false),
    ];
    let started = std::time::Instant::now();
    for (line, open) in &lines {
        assert_eq!(parse_inline(line), vec![Inline::Text(line.clone())]);
        assert_eq!(has_open_inline(line), *open, "{}", &line[..12]);
    }
    assert!(
        started.elapsed() < std::time::Duration::from_millis(500),
        "took {:?}",
        started.elapsed()
    );
}

#[test]
fn has_open_inline_tracks_the_new_inline_forms() {
    assert!(has_open_inline("a ***b"), "an unmatched triple opener");
    assert!(
        has_open_inline(r"trailing \"),
        "the next char may be escaped"
    );
    assert!(
        !has_open_inline(r"\*not open"),
        "an escaped marker opens nothing"
    );
    assert!(
        has_open_inline("see <https://x"),
        "an autolink still forming"
    );
    assert!(
        has_open_inline("mail <me@exa"),
        "an email autolink still forming"
    );
    assert!(!has_open_inline("a < b"), "a spaced `<` is settled");
    assert!(has_open_inline("Tom &amp"), "an entity still forming");
    assert!(has_open_inline("Tom &"), "a trailing `&` may start one");
    assert!(!has_open_inline("Tom & Jerry"));
    assert!(!has_open_inline("**Status:** done"));
}

#[test]
fn has_open_inline_flags_unsettled_trailing_lines() {
    // 未闭合的分隔符仍可能改变前面文本的样式 → 暂不输出。
    assert!(has_open_inline("a **b"));
    assert!(has_open_inline("run `code"));
    assert!(has_open_inline("see ~~strike"));
    assert!(has_open_inline("a [link"));
    assert!(has_open_inline("a [link](htt"));
    assert!(has_open_inline("start *em"));
    // 结尾的标记串是未定的，而非已定：它的 flanking 情况——
    // 即它究竟能否开启——取决于下一个字符（"a ~~" +
    // "strike~~" 会隐藏波浪线；"a ~~ b" 则保持字面），因此
    // 仍在增长的行若以其结尾就必须暂不输出。结尾的 `!` 同理，
    // 后续的 `[` 会把它变成图片开启标记。
    assert!(has_open_inline("a ~~"));
    assert!(has_open_inline("a ~"));
    assert!(has_open_inline("emoji🎮~~"));
    assert!(has_open_inline("a **"));
    assert!(has_open_inline("a *"));
    assert!(has_open_inline("word_"));
    assert!(has_open_inline("wow!"));
    // 结尾的反引号可能是闭合运行，下一个字符会将其延长
    // （`` `x` `` + `` ` `` 会破坏精确运行匹配 → 又变回字面）。
    assert!(has_open_inline("run `x`"));
    assert!(has_open_inline("`tick *ital `"));
    // 已定的行（已闭合，或没有真正的开启标记）可以按行安全地流式输出。
    assert!(!has_open_inline("a **b** c"));
    assert!(!has_open_inline("plain prose here"));
    assert!(!has_open_inline("2 * 3 = 6"));
    assert!(!has_open_inline("foo_bar_baz"));
    assert!(!has_open_inline("[link](url) done"));
    assert!(!has_open_inline(""));
}

#[test]
fn table_delimiter_parses_per_column_alignment() {
    use Alignment::{Center, Left, None as NoAlign, Right};
    assert_eq!(table_delimiter("|---|---|"), Some(vec![NoAlign, NoAlign]));
    assert_eq!(
        table_delimiter("|:--|:-:|--:|"),
        Some(vec![Left, Center, Right])
    );
    // 首尾的竖线是可选的。
    assert_eq!(table_delimiter("--- | ---"), Some(vec![NoAlign, NoAlign]));
    assert_eq!(table_delimiter(" | :---: | "), Some(vec![Center]));
    // 最多三个前导空格仍然算数（块级缩进规则）。
    assert_eq!(table_delimiter("   |---|"), Some(vec![NoAlign]));
}

#[test]
fn table_delimiter_rejects_non_delimiter_rows() {
    assert_eq!(table_delimiter("| a | b |"), None, "has text");
    assert_eq!(table_delimiter("plain"), None, "no pipes");
    assert_eq!(table_delimiter("| -x- |"), None, "non-dash content");
    assert_eq!(table_delimiter("|::|"), None, "no dashes");
    assert_eq!(table_delimiter(""), None);
    assert_eq!(table_delimiter("    |---|"), None, "4-space indent is code");
}

#[test]
fn table_cells_splits_trims_and_unescapes() {
    assert_eq!(table_cells("| a | b | c |"), vec!["a", "b", "c"]);
    assert_eq!(table_cells("a | b"), vec!["a", "b"], "no surrounding pipes");
    assert_eq!(table_cells("|  x  |"), vec!["x"], "cells are trimmed");
    assert_eq!(
        table_cells(r"| a \| b | c |"),
        vec!["a | b", "c"],
        "an escaped pipe stays inside its cell, unescaped"
    );
    assert_eq!(
        table_cells(r"| \*x\* | \\| c |"),
        vec![r"\*x\*", r"\\", "c"],
        "other escapes are left whole for the inline parser"
    );
}

#[test]
fn is_table_row_detects_pipe_lines() {
    assert!(is_table_row("| a | b |"));
    assert!(is_table_row("a | b"));
    assert!(!is_table_row("no pipes here"));
    assert!(!is_table_row(""));
    // 表头候选的判定更严格：必须有前导竖线，因此普通文本行
    // 在流式输出过程中绝不会事后变成表头
    // （见 is_table_header_candidate）。
    assert!(is_table_header_candidate("| a | b |"));
    assert!(is_table_header_candidate("  | indented |"));
    assert!(!is_table_header_candidate("a | b"));
    assert!(!is_table_header_candidate("prose grows a pipe | later"));
    assert!(!is_table_header_candidate("    | deep indent |"));
    assert!(
        !is_table_row(r"escaped \| only"),
        "a lone escaped pipe is prose"
    );
    assert!(
        !is_table_row("    | a |"),
        "4-space indent is code, not a table"
    );
}

fn code(lang: Option<&str>, lines: &[&str]) -> Block {
    Block::Code {
        lang: lang.map(str::to_string),
        lines: lines.iter().map(|s| s.to_string()).collect(),
    }
}

#[test]
fn block_scanner_classifies_lines_like_parse_blocks() {
    use LineKind::{Code, CodeEnd, CodeStart, Prose};
    let text = "before\n```rust\nfn main() {}\n```\nafter";
    let mut sc = BlockScanner::new();
    let kinds: Vec<LineKind> = text.split('\n').map(|l| sc.classify(l)).collect();
    assert_eq!(
        kinds,
        vec![Prose, CodeStart(Some("rust".into())), Code, CodeEnd, Prose,]
    );
}

#[test]
fn block_scanner_agrees_with_parse_blocks_on_code_membership() {
    // 对每个样本，扫描器逐行给出的判定（该行是否为代码内容？）
    // 必须与 `parse_blocks` 放入 `Code` 块的内容一致——两个
    // 围栏状态机不能出现分歧，否则渲染器会提交基于 `parse_blocks`
    // 的测试从未预期过的行。
    for text in [
        "plain only",
        "a\n```\ncode\n```\nb",
        "```python\nx = 1\ny = 2\n```",
        "~~~\n```\nnested\n~~~\ntail",
        "intro\n```py\nunterminated",
        "   ```\nindented fence\n   ```",
        // 缩进（4 空格）代码块——扫描器和 parse_blocks 也必须
        // 对其成员判定一致（空行后开始、空行续接、
        // 段落中断判定、结尾块）。
        "intro\n\n    indented\n    code\nback",
        "    leading code\ndone",
        "para\n    lazy continuation not code",
        "    a\n\n    b\nx",
        "\ttab code after start\nprose",
    ] {
        // parse_blocks：按源行展平为 (is_code, line)。
        let expected: Vec<bool> = parse_blocks(text)
            .into_iter()
            .flat_map(|b| match b {
                Block::Prose(s) => s.split('\n').map(|_| false).collect::<Vec<_>>(),
                Block::Code { lines, .. } => lines.iter().map(|_| true).collect(),
            })
            .collect();
        // scanner：一行是“代码内容”当且仅当它是 Code（围栏分隔符
        // 会被 parse_blocks 丢弃，因此它们没有展平后的行）。
        let mut sc = BlockScanner::new();
        let got: Vec<bool> = text
            .split('\n')
            .filter_map(|l| match sc.classify(l) {
                LineKind::Code => Some(true),
                LineKind::Prose => Some(false),
                LineKind::CodeStart(_) | LineKind::CodeEnd => None,
            })
            .collect();
        assert_eq!(got, expected, "text={text:?}");
    }
}

#[test]
fn fence_free_text_is_one_prose_block() {
    assert_eq!(
        parse_blocks("hello world\nsecond line"),
        vec![Block::Prose("hello world\nsecond line".into())]
    );
}

#[test]
fn a_fenced_block_splits_prose_around_it() {
    let text = "before\n```rust\nfn main() {}\n```\nafter";
    assert_eq!(
        parse_blocks(text),
        vec![
            Block::Prose("before".into()),
            code(Some("rust"), &["fn main() {}"]),
            Block::Prose("after".into()),
        ]
    );
}

#[test]
fn code_indentation_is_preserved_byte_for_byte() {
    let text = "```py\ndef f():\n    return 1\n```";
    assert_eq!(
        parse_blocks(text),
        vec![code(Some("py"), &["def f():", "    return 1"])]
    );
}

#[test]
fn blank_lines_inside_code_are_kept() {
    let text = "```\na\n\nb\n```";
    assert_eq!(parse_blocks(text), vec![code(None, &["a", "", "b"])]);
}

#[test]
fn an_unterminated_fence_still_yields_a_code_block() {
    let text = "intro\n```python\nx = 1";
    assert_eq!(
        parse_blocks(text),
        vec![
            Block::Prose("intro".into()),
            code(Some("python"), &["x = 1"]),
        ]
    );
}

#[test]
fn tilde_fences_and_indented_fences_are_recognized() {
    assert_eq!(parse_blocks("~~~\na\n~~~"), vec![code(None, &["a"])]);
    // 最多三个前导空格仍能开启围栏。
    assert_eq!(parse_blocks("   ```\na\n   ```"), vec![code(None, &["a"])]);
}

#[test]
fn a_backtick_line_inside_a_tilde_block_is_not_a_close() {
    // 闭合围栏必须与开启标记属于同一类。
    let text = "~~~\n```\ncode\n~~~";
    assert_eq!(parse_blocks(text), vec![code(None, &["```", "code"])]);
}

#[test]
fn empty_prose_runs_are_omitted() {
    // 整体恰好是一个代码块的文本只会产生 Code 块。
    assert_eq!(parse_blocks("```\na\n```"), vec![code(None, &["a"])]);
}

#[test]
fn a_four_space_indent_after_a_blank_is_an_indented_code_block() {
    // 前面有空行时，≥4 个空格的连续缩进是一个代码块（lang 为 None），
    // 原样保留；第一条非缩进行结束它。
    let text = "intro\n\n    let x = 1;\n    let y = 2;\nback to prose";
    assert_eq!(
        parse_blocks(text),
        vec![
            Block::Prose("intro\n".into()),
            code(None, &["    let x = 1;", "    let y = 2;"]),
            Block::Prose("back to prose".into()),
        ]
    );
}

#[test]
fn a_leading_indented_line_is_code_at_start_of_text() {
    // 文本开头视为空行边界，因此开头处的缩进连续行
    // 会开启缩进代码块。
    assert_eq!(
        parse_blocks("    code here\ntail"),
        vec![code(None, &["    code here"]), Block::Prose("tail".into()),]
    );
}

#[test]
fn an_indented_line_continuing_a_paragraph_is_not_code() {
    // 缩进行之前没有空行 → 属于惰性段落续接，因此
    // 它保持为普通文本（缩进代码块不能中断段落）。
    let text = "a paragraph\n    still the paragraph";
    assert_eq!(
        parse_blocks(text),
        vec![Block::Prose("a paragraph\n    still the paragraph".into())]
    );
}

#[test]
fn a_tab_indent_after_a_blank_is_an_indented_code_block() {
    assert_eq!(
        parse_blocks("x\n\n\ttab_code()"),
        vec![Block::Prose("x\n".into()), code(None, &["\ttab_code()"]),]
    );
}

#[test]
fn blank_lines_inside_an_indented_block_stay_code() {
    let text = "    a\n\n    b\nx";
    assert_eq!(
        parse_blocks(text),
        vec![
            code(None, &["    a", "", "    b"]),
            Block::Prose("x".into())
        ]
    );
}

#[test]
fn thematic_break_detects_rules_and_rejects_non_rules() {
    assert_eq!(thematic_break("---"), Some('-'));
    assert_eq!(thematic_break("***"), Some('*'));
    assert_eq!(thematic_break("___"), Some('_'));
    assert_eq!(thematic_break("- - -"), Some('-'));
    assert_eq!(thematic_break("  ***  "), Some('*'));
    assert_eq!(thematic_break("-----"), Some('-'));
    // 不是分隔线：
    assert_eq!(thematic_break("--"), None, "only two markers");
    assert_eq!(thematic_break("- item"), None, "list item, not a rule");
    assert_eq!(thematic_break("---x"), None, "trailing non-marker");
    assert_eq!(thematic_break("    ---"), None, "4-space indent is code");
    assert_eq!(thematic_break("| a | b |"), None, "table row");
    assert_eq!(thematic_break(""), None);
    assert_eq!(
        thematic_break("=="),
        None,
        "'=' is not a thematic-break marker"
    );
}

#[test]
fn is_partial_thematic_break_detects_unsettled_rule_runs() {
    // 1–2 个标记（可带空格）仍可能增长为 ≥3 个的分隔线。
    assert!(is_partial_thematic_break("-"));
    assert!(is_partial_thematic_break("--"));
    assert!(is_partial_thematic_break("**"));
    assert!(is_partial_thematic_break("__"));
    assert!(is_partial_thematic_break("- "));
    assert!(is_partial_thematic_break("- -"));
    assert!(is_partial_thematic_break("  --"));
    // 3 个及以上标记已是确定的分隔线，不是部分状态。
    assert!(!is_partial_thematic_break("---"));
    assert!(!is_partial_thematic_break("***"));
    // 非标记字符会将其确定为普通文本（例如列表项）。
    assert!(!is_partial_thematic_break("- x"));
    assert!(!is_partial_thematic_break("-x"));
    assert!(!is_partial_thematic_break("hello"));
    assert!(!is_partial_thematic_break(""));
    // 4 个及以上空格缩进是缩进代码，绝不是分隔线。
    assert!(!is_partial_thematic_break("    --"));
}

#[test]
fn is_partial_fence_detects_unsettled_marker_runs() {
    // 1–2 个单独的标记（可带 ≤3 个空格缩进）仍可能成为围栏。
    assert!(is_partial_fence("`"));
    assert!(is_partial_fence("``"));
    assert!(is_partial_fence("~"));
    assert!(is_partial_fence("~~"));
    assert!(is_partial_fence("  ``"));
    // 3 个及以上标记已是完整的围栏开启（确定的 CodeStart）。
    assert!(!is_partial_fence("```"));
    assert!(!is_partial_fence("~~~"));
    // 标记之后的任何内容都会让运行停留在 3 以下 → 确定为普通文本。
    assert!(!is_partial_fence("``x"));
    assert!(!is_partial_fence("`` "));
    assert!(!is_partial_fence("x`"));
    // 普通文本和空行是确定的。
    assert!(!is_partial_fence("hello"));
    assert!(!is_partial_fence(""));
    // 4 个及以上空格缩进是缩进代码，绝不是围栏。
    assert!(!is_partial_fence("    ``"));
}

#[test]
fn fence_lang_takes_the_first_token() {
    assert_eq!(fence_lang("rust"), Some("rust".into()));
    assert_eq!(fence_lang("rust,no_run"), Some("rust".into()));
    assert_eq!(fence_lang("rust title=demo"), Some("rust".into()));
    assert_eq!(fence_lang("python3"), Some("python3".into()));
    assert_eq!(fence_lang(""), None);
    assert_eq!(fence_lang("   "), None);
}

#[test]
fn heading_levels_strip_the_markers() {
    assert_eq!(heading_level("# Title"), Some((1, "Title")));
    assert_eq!(heading_level("### The Code"), Some((3, "The Code")));
    assert_eq!(heading_level("###### Deep"), Some((6, "Deep")));
}

#[test]
fn heading_level_drops_a_closing_hash_sequence() {
    // CommonMark 的可选闭合 `#`（空格之后）不是内容。
    assert_eq!(heading_level("## Title ##"), Some((2, "Title")));
    assert_eq!(heading_level("# Title #####  "), Some((1, "Title")));
    assert_eq!(heading_level("### ###"), Some((3, "")));
    assert_eq!(heading_level("## C#"), Some((2, "C#")), "no space, content");
    assert_eq!(heading_level("## Issue #5"), Some((2, "Issue #5")));
}

#[test]
fn task_box_needs_whitespace_after_it() {
    assert_eq!(task_box("[ ] todo"), (Some(false), "todo"));
    assert_eq!(task_box("[x] done"), (Some(true), "done"));
    assert_eq!(task_box("[X]  caps"), (Some(true), "caps"));
    assert_eq!(task_box("[x] "), (Some(true), ""));
    assert_eq!(task_box("[x]"), (None, "[x]"), "nothing after: literal");
    assert_eq!(task_box("[x](u)"), (None, "[x](u)"), "a link");
    assert_eq!(task_box("[y] no"), (None, "[y] no"));
    assert_eq!(task_box("世界"), (None, "世界"));
}

#[test]
fn has_unsettled_block_prefix_looks_inside_quotes_and_items() {
    // 结尾行，其块结构仍可能被下一个字符改变——无论是在顶层，
    // 还是在其已有的 `>` 和列表标记之后。
    for line in [
        "-", "1.", "+", "  2)", "> -", "> > 1.", "- 1", "> ##", "  ##", "- **", "> ``", "---",
        "- ---", "* * *",
    ] {
        assert!(has_unsettled_block_prefix(line), "{line:?}");
    }
    for line in [
        "- x",
        "> text",
        "1. item",
        "> - item",
        "plain",
        "",
        "- [x] done",
        "- [x] 10",
    ] {
        assert!(!has_unsettled_block_prefix(line), "{line:?}");
    }
}

#[test]
fn expand_prefix_tabs_counts_to_four_column_stops() {
    // 缩进中的制表符、`>` 之后的制表符或列表标记之后的制表符
    // 会前进到下一个四列的整数倍位置（CommonMark）。
    for (line, expanded) in [
        ("\t- a", "    - a"),
        ("  \t- a", "    - a"),
        ("\t\t1. a", "        1. a"),
        (">\t- b", ">   - b"),
        ("> \t- b", ">   - b"),
        ("-\tfoo", "-   foo"),
        ("1.\tfoo", "1.  foo"),
        ("\tcode\twith a tab", "    code\twith a tab"),
    ] {
        assert_eq!(expand_prefix_tabs(line), expanded, "{line:?}");
    }
    // 前缀之后的制表符是内容，前缀中没有制表符的行
    // 会原样返回。
    for line in ["a\tb", "plain", "- x\ty", "1.5\tx", ""] {
        assert!(
            matches!(expand_prefix_tabs(line), Cow::Borrowed(same) if same == line),
            "{line:?}"
        );
    }
}

#[test]
fn has_unsettled_block_prefix_reads_tabs_as_indentation() {
    for line in ["\t-", "\t1.", ">\t-", "-\t1", "\t##"] {
        assert!(has_unsettled_block_prefix(line), "{line:?}");
    }
    assert!(!has_unsettled_block_prefix("\t- item"));
}

#[test]
fn not_a_heading_without_a_space_or_too_many_hashes() {
    assert_eq!(heading_level("###no space"), None);
    assert_eq!(heading_level("####### too deep"), None);
    assert_eq!(heading_level("plain text"), None);
    assert_eq!(heading_level("`# in code`"), None);
}

#[test]
fn heading_allows_up_to_three_leading_spaces() {
    assert_eq!(heading_level("  ## Indented"), Some((2, "Indented")));
    // 四个前导空格是缩进代码，不是标题。
    assert_eq!(heading_level("    # Not a heading"), None);
}

#[test]
fn backtick_fence_info_string_may_not_contain_backticks() {
    // CommonMark：*反引号*围栏的 info string 不能包含
    // 反引号（这样的行是行内代码，不是围栏）。把它当作
    // 开启标记会把回复的其余部分吞成一个未终止的块。
    let blocks = parse_blocks("```rust`inline`\nstill prose");
    assert!(
        blocks.iter().all(|b| matches!(b, Block::Prose(_))),
        "a backtick run with a backtick in its info string is prose: {blocks:?}"
    );
    // 波浪线围栏的 info string 可以包含反引号（规范如此）。
    let blocks = parse_blocks("~~~py`x\ncode\n~~~");
    assert!(
        blocks.iter().any(|b| matches!(b, Block::Code { .. })),
        "a tilde fence still opens: {blocks:?}"
    );
}

#[test]
fn a_leading_tab_is_never_a_thematic_break() {
    // 前导制表符是 ≥4 列缩进——缩进代码，不是分隔线。
    assert_eq!(thematic_break("\t---"), None);
    assert_eq!(thematic_break(" \t***"), None);
    assert!(!is_partial_thematic_break("\t--"));
    // 标记之间的内部制表符仍然可以（规范如此）。
    assert_eq!(thematic_break("- \t- \t-"), Some('-'));
}

#[test]
fn is_partial_heading_holds_only_while_a_bare_hash_run() {
    // 结尾的全 # 行是一个级别未定的标题：再来一个
    // '#' 会加深（样式不同），第 7 个则会把它变为普通文本——
    // 渲染器必须像对待部分围栏一样暂不输出它。
    for run in ["#", "##", "######", "  ###"] {
        assert!(is_partial_heading(run), "{run:?} could still deepen");
    }
    // 确定：层级过深无法作为标题、运行之后有空格/文本、普通文本，
    // 或 4 个及以上空格缩进（缩进代码，绝不是标题）。
    for done in ["#######", "# title", "## ", "##x", "plain", "", "    #"] {
        assert!(!is_partial_heading(done), "{done:?} is settled");
    }
}

#[test]
fn prefix_stability_no_committed_line_ever_changes() {
    // 忠实模拟 `ui::stable_commit`：回复流式输出时，每次渲染
    // 提交除最后一条展平行之外的所有行，并跟踪单调递增的
    // `committed` 高水位计数。本测试证明一行一旦提交到
    // scrollback，就绝不会被重写——即使开启围栏、代码行和
    // 闭合围栏是逐字符流入的。
    let full = "intro\n```python\ndef f():\n    return 1\n```\ndone";
    // 回复的块级展平视图——(is_code, line)——每条各对应一行
    // 输出的代理（标题/换行不会改变论证）。
    let flatten = |t: &str| -> Vec<(bool, String)> {
        parse_blocks(t)
            .into_iter()
            .flat_map(|b| match b {
                Block::Prose(s) => s
                    .split('\n')
                    .map(|l| (false, l.to_string()))
                    .collect::<Vec<_>>(),
                Block::Code { lines, .. } => lines.into_iter().map(|l| (true, l)).collect(),
            })
            .collect()
    };
    let mut committed: Vec<(bool, String)> = Vec::new();
    for end in 1..=full.len() {
        if !full.is_char_boundary(end) {
            continue;
        }
        let lines = flatten(&full[..end]);
        let stable = lines.len().saturating_sub(1); // 暂不输出最后一行
        for (i, line) in lines.iter().enumerate().take(stable) {
            match committed.get(i) {
                Some(frozen) => assert_eq!(frozen, line, "committed line {i} changed"),
                None => committed.push(line.clone()),
            }
        }
    }
}
