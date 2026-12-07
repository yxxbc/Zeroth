//! 宽度计算与折行原语。
//!
//! 这些用例钉的是**读者在终端上看到的行**：列宽、断点、空白是否保留、
//! 样式是否跟着折行走到续行。断言里的期望字符串原样保留。

use super::*;
use crate::ui::theme::{
    AI_BULLET, BULLET_WIDTH, ERROR_BULLET, INDENT, PROMPT, TOOL_HEADER_ELLIPSIS,
    TOOL_HEADER_MAX_COLS, USER_BULLET, shell_mode_color, tool_args_color, tool_diff_add_bg,
    tool_diff_add_color, tool_diff_del_color, user_bg_color,
};
use crate::ui::tool::{running_command_lines, tool_full_lines};
use crate::ui::wrap::{WrapMode, cols, ellipsize, truncate_cols, wrap_output, wrap_verbatim};

mod truncation {
    use super::*;

    #[test]
    fn ellipsize_marks_a_cut_and_keeps_fitting_text_whole() {
        // 诚实的截断：放得下的文本一个字节不动；放不下的以 `…` 收尾，占满
        // 最后一列——用户因此总能看出这一行被裁过（docs/design.md）。
        assert_eq!(ellipsize("fits", 10), "fits");
        assert_eq!(ellipsize("exactly ten", 11), "exactly ten");
        assert_eq!(ellipsize("this is too long", 7), "this i…");
        assert_eq!(
            cols(&ellipsize("this is too long", 7)),
            7,
            "never overflows"
        );
        // 宽字形：预算是列，所以 … 顶掉的是整个 CJK 格。
        assert_eq!(ellipsize("你好世界", 5), "你好…");
        // 退化预算既不 panic 也不溢出。
        assert_eq!(ellipsize("text", 0), "");
        assert_eq!(ellipsize("text", 1), "…");
    }

    #[test]
    fn truncate_cols_measures_graphemes_not_chars() {
        // ❤️（U+2764 U+FE0F）画出来占 2 列（字符串级宽度，ratatui 同款）；
        // 按字符逐个加宽只算 1，截断结果会撑破预算一倍。
        let hearts = "❤️".repeat(4); // 8 显示列
        assert_eq!(cols(&hearts), 8);
        let kept = truncate_cols(&hearts, 4);
        assert_eq!(cols(&kept), 4, "the kept prefix fits the budget as painted");
        assert_eq!(kept, "❤️".repeat(2));
    }

    #[test]
    fn truncate_cols_never_splits_a_zwj_cluster() {
        let family = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}"; // 👨‍👩‍👧，2 列
        let text = format!("{family} ok");
        assert_eq!(
            truncate_cols(&text, 3),
            format!("{family} "),
            "the whole cluster (2 cols) fits a 3-col budget"
        );
        assert_eq!(
            truncate_cols(&text, 1),
            "",
            "a cluster wider than the budget is dropped whole, never split"
        );
    }
}

mod widths {
    use super::*;

    #[test]
    fn cols_measures_emoji_clusters_as_two_columns() {
        // builtin / string-width 的策略，由 unicode-width 0.2 兑现：每个
        // emoji 簇——VS16 呈现对、ZWJ 序列、肤色修饰、旗帜、键帽——都算
        // **两列**，与现代终端的画法一致。所有表格列计算都压在这上面。
        for (cluster, what) in [
            ("✅", "EAW-wide check mark"),
            ("⚠\u{FE0F}", "VS16 emoji-presentation pair"),
            ("👍🏽", "skin-tone modifier sequence"),
            ("👨\u{200D}👩\u{200D}👧\u{200D}👦", "family ZWJ sequence"),
            ("🇵🇭", "regional-indicator flag pair"),
            ("1\u{FE0F}\u{20E3}", "keycap sequence"),
            ("❤\u{FE0F}\u{200D}🔥", "ZWJ sequence over a VS16 base"),
        ] {
            assert_eq!(cols(cluster), 2, "{what}: {cluster:?}");
        }
    }

    #[test]
    fn bullet_prefixes_all_occupy_bullet_width_columns() {
        let expected = BULLET_WIDTH as usize;
        assert_eq!(cols(PROMPT), expected, "prompt width matches BULLET_WIDTH");
        assert_eq!(
            cols(USER_BULLET),
            expected,
            "user bullet matches BULLET_WIDTH"
        );
        assert_eq!(
            cols(AI_BULLET),
            expected,
            "assistant bullet matches BULLET_WIDTH"
        );
        assert_eq!(
            cols(ERROR_BULLET),
            expected,
            "error bullet matches BULLET_WIDTH"
        );
        assert_eq!(
            cols(INDENT),
            expected,
            "continuation indent matches BULLET_WIDTH"
        );
    }
}

/// 按词折行、折叠空白——消息文本走的路径。
mod text_wrap {
    use super::*;

    #[test]
    fn wraps_on_word_boundaries() {
        assert_eq!(wrap_text("hello world", 5), vec!["hello", "world"]);
    }

    #[test]
    fn leaves_fitting_text_on_one_line() {
        assert_eq!(wrap_text("hello world", 11), vec!["hello world"]);
    }

    #[test]
    fn hard_breaks_words_longer_than_the_width() {
        assert_eq!(wrap_text("aaaaaa", 3), vec!["aaa", "aaa"]);
        assert_eq!(wrap_text("abcdefg", 3), vec!["abc", "def", "g"]);
    }

    #[test]
    fn preserves_blank_lines() {
        assert_eq!(wrap_text("a\n\nb", 10), vec!["a", "", "b"]);
    }

    #[test]
    fn an_empty_string_is_one_blank_line() {
        assert_eq!(wrap_text("", 10), vec![""]);
    }

    #[test]
    fn zero_width_disables_wrapping() {
        assert_eq!(wrap_text("a b", 0), vec!["a b"]);
    }

    #[test]
    fn chinese_fills_each_line_instead_of_dropping_to_the_next() {
        // 报告：中文没有空格，整句被当成一个"词"，首行只剩前几个字，
        // 其余全挤在第二行。东亚文字在任意两字之间都可以断。
        let wrapped = wrap_text(
            "如果第 1 点里还看到「两段折成一行」或者某段仍摊开着，把截图发我。",
            40,
        );
        assert_eq!(
            wrapped,
            vec![
                "如果第 1 点里还看到「两段折成一行」或者",
                "某段仍摊开着，把截图发我。"
            ]
        );
    }

    #[test]
    fn closing_punctuation_never_starts_a_line() {
        // 避头尾：`。`、`」`、`，` 跟着前一个字走，不落在行首。
        for width in 6..20u16 {
            for row in wrap_text("测试完成，这一轮是三段工具，每段之间一句旁白。", width)
            {
                let first = row.chars().next().unwrap();
                assert!(
                    !matches!(first, '。' | '，' | '、' | '」' | '）' | '？' | '！'),
                    "row {row:?} starts with closing punctuation at width {width}"
                );
            }
        }
    }

    #[test]
    fn latin_words_are_still_never_split() {
        // 只有在空格处断行这一条对拉丁文照旧：中文规则不得把词劈开。
        assert_eq!(
            wrap_text("alpha beta gamma delta", 12),
            vec!["alpha beta", "gamma delta"]
        );
    }

    #[test]
    fn an_exact_multiple_leaves_no_phantom_line() {
        // 长度恰为宽度整数倍的词，既不能留下末尾空行，也不能丢掉最后一个满块。
        assert_eq!(wrap_text("aaaaaaaaa", 3), vec!["aaa", "aaa", "aaa"]);
    }

    #[test]
    fn a_following_word_packs_onto_a_hard_break_remainder() {
        // "abcdefg"（7）在宽度 5 下硬断成 "abcde" + 余段 "fg"。下一个词 "h"
        // 在输入里由空白分隔，"fg h" 中的空格是真实的——普通贪心打包（类似
        // `fold`），不是凭空造出的词边界。
        assert_eq!(wrap_text("abcdefg h", 5), vec!["abcde", "fg h"]);
    }

    #[test]
    fn an_exact_multiple_remainder_does_not_absorb_the_next_word() {
        // "aaaaaa" 恰是 3 的倍数 → 两个满行，没有缓冲，后面的 "bb" 正确另起
        // 一行。
        assert_eq!(wrap_text("aaaaaa bb", 3), vec!["aaa", "aaa", "bb"]);
    }

    #[test]
    fn wide_chars_measure_two_columns() {
        // CJK 字形各占 2 个终端列，宽度 4 只放得下两个——不是按字符数算的四个。
        assert_eq!(wrap_text("你好世界", 4), vec!["你好", "世界"]);
    }

    #[test]
    fn a_zero_width_combining_mark_measures_zero_columns() {
        // "e" 加组合重音符只有一列宽，因此放得进宽度 1 的行，不会被当成两个
        // 字符硬断成两行。
        assert_eq!(wrap_text("e\u{0301}", 1), vec!["e\u{0301}"]);
    }

    #[test]
    fn a_hard_break_keeps_zwj_emoji_clusters_whole() {
        // 家庭 emoji 是一个字素簇（四个 emoji 由 U+200D 连接）。硬断只能落在
        // 字素边界上——绝不在簇内断，否则行尾会留下裸 ZWJ，渲染出碎字形。
        const FAMILY: &str = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}\u{200D}\u{1F466}";
        let text = FAMILY.repeat(50);
        let lines = wrap_text(&text, 78);
        assert!(lines.len() > 1, "the run is hard-broken across lines");
        for line in &lines {
            assert!(
                !line.ends_with('\u{200D}'),
                "no line ends mid-cluster on a joiner: {line:?}"
            );
            assert!(
                line.len() % FAMILY.len() == 0
                    && line.matches(FAMILY).count() * FAMILY.len() == line.len(),
                "every line is whole clusters only: {line:?}"
            );
        }
        assert_eq!(lines.concat(), text, "no text lost by the break");
    }
}

/// 词边界、保留空白——工具抓到的 stdout 走的路径。
mod output_wrap {
    use super::*;

    #[test]
    fn breaks_at_word_boundaries_keeping_the_space() {
        let rows = wrap_output("sudo: a terminal is required", 12);
        assert!(rows.len() > 1, "the line wraps: {rows:?}");
        for row in &rows {
            assert!(cols(row) <= 12, "no row overflows: {rows:?}");
        }
        for row in &rows[1..] {
            assert!(
                !row.starts_with(' '),
                "continuations start at a word: {rows:?}"
            );
        }
        // 边界空格留在当前行尾，各行拼回去与原文逐字节相同。
        assert_eq!(rows.concat(), "sudo: a terminal is required");
        for row in &rows[..rows.len() - 1] {
            assert!(
                row.ends_with(' '),
                "each break lands just past a space: {rows:?}"
            );
        }
    }

    #[test]
    fn keeps_internal_space_runs_that_fit() {
        // 放得下的列对齐输出原样保留——逐字节。
        assert_eq!(
            wrap_output("-rw-r--r--  1 user   42 a.txt", 60),
            vec!["-rw-r--r--  1 user   42 a.txt"]
        );
    }

    #[test]
    fn hard_breaks_an_overlong_word() {
        // 单个词比宽度还长，没有空格可断——像 wrap_verbatim 一样按字素硬断。
        let rows = wrap_output(&"x".repeat(25), 10);
        assert_eq!(rows, vec!["x".repeat(10), "x".repeat(10), "x".repeat(5)]);
    }

    #[test]
    fn keeps_leading_indentation() {
        assert_eq!(
            wrap_output("    indented text", 40),
            vec!["    indented text"]
        );
    }

    #[test]
    fn preserves_empty_lines() {
        assert_eq!(wrap_output("a\n\nb", 10), vec!["a", "", "b"]);
    }

    #[test]
    fn zero_width_disables_wrapping() {
        assert_eq!(wrap_output("a b c", 0), vec!["a b c"]);
    }

    #[test]
    fn never_emits_a_whitespace_only_row_at_an_exact_fit() {
        // 恰好在宽度处结束的词，后随一个空格和另一个满宽词时，边界空格曾会
        // 单独成行——`ls`/`cat` 输出中间凭空多一行空白（提示还会数进去）。
        // 现在断点把边界空白吃掉。
        assert_eq!(wrap_output("hello world", 5), vec!["hello", "world"]);
        // 断点处更长的空白串整段吃掉，绝不带过去。
        assert_eq!(wrap_output("abcd   ef", 4), vec!["abcd", "ef"]);
    }

    #[test]
    fn continuations_never_start_with_the_break_space() {
        // 同样的恰好填满、后面跟一个短词：空格曾落到下一行开头，把 `ef`
        // 推进一列。
        assert_eq!(wrap_output("abcd ef", 4), vec!["abcd", "ef"]);
        assert_eq!(wrap_output("total 12", 5), vec!["total", "12"]);
    }

    #[test]
    fn keeps_the_break_space_when_it_fits() {
        // 没变：放得下的空格留在行尾，在词边界断开的行仍以源文本里的空格
        // 收尾。
        assert_eq!(wrap_output("abc def", 4), vec!["abc ", "def"]);
        assert_eq!(wrap_output("ab   cd", 4), vec!["ab  ", "cd"]);
    }

    #[test]
    fn drops_trailing_whitespace_that_overflows_an_exact_fit() {
        // 恰满行之后的尾随空格没有行可去：行就在满行处结束，不多出一个空行。
        assert_eq!(wrap_output("abcd  ", 4), vec!["abcd"]);
    }

    #[test]
    fn fills_the_row_before_a_token_wider_than_any_row() {
        // Ink 的折行（wrap-ansi 的 hard 模式）：任何行都放不下的 token，在
        // 下移会多花一行时就地断开。`ab ` + 17 个 x 在 10 列下：本行 7 个 +
        // 10 个 = 两行，而下移要三行。
        assert_eq!(
            wrap_output(&format!("ab {}", "x".repeat(17)), 10),
            vec![format!("ab {}", "x".repeat(7)), "x".repeat(10)]
        );
    }

    #[test]
    fn moves_an_over_wide_token_down_when_that_costs_nothing() {
        // 平局：`ab ` + 20 个 x 两种走法都是三行，于是 token 另起一行——更
        // 干净，也是 wrap-ansi 的做法。
        assert_eq!(
            wrap_output(&format!("ab {}", "x".repeat(20)), 10),
            vec!["ab ".to_string(), "x".repeat(10), "x".repeat(10)]
        );
    }

    #[test]
    fn still_moves_a_word_that_fits_a_row_down_whole() {
        // 对每个*放得进*一行的词都不变：整体下移。
        assert_eq!(wrap_output("abcdef ghijkl", 10), vec!["abcdef ", "ghijkl"]);
    }
}

/// 硬断、保留空白——diff 正文与代码走的路径。
mod verbatim_wrap {
    use super::*;

    #[test]
    fn preserves_leading_indentation() {
        assert_eq!(
            wrap_verbatim("    fn main() {", 40),
            vec!["    fn main() {"]
        );
    }

    #[test]
    fn preserves_internal_space_runs() {
        // `ls -l` / `tree` 输出靠空格串对齐列；放得下的行每个字节都要原样
        // 存活。
        assert_eq!(
            wrap_verbatim("-rw-r--r--  1 user   42 a.txt\n│   ├── b", 60),
            vec!["-rw-r--r--  1 user   42 a.txt", "│   ├── b"]
        );
    }

    #[test]
    fn preserves_empty_lines() {
        assert_eq!(wrap_verbatim("a\n\nb", 10), vec!["a", "", "b"]);
    }

    #[test]
    fn hard_breaks_wide_chars_on_column_boundaries() {
        // CJK 字形各占两列，宽度 4 只放得下两个——断点与 wrap_text 一样按
        // 显示宽度切。
        assert_eq!(wrap_verbatim("你好世界", 4), vec!["你好", "世界"]);
    }

    #[test]
    fn hard_breaks_on_grapheme_boundaries() {
        // ZWJ 家庭 emoji 簇绝不在连接符中间被劈开。
        const FAMILY: &str = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}\u{200D}\u{1F466}";
        let text = FAMILY.repeat(10);
        let lines = wrap_verbatim(&text, 8);
        assert!(lines.len() > 1, "hard-broken across lines");
        for line in &lines {
            assert!(
                !line.ends_with('\u{200D}'),
                "no line ends mid-cluster: {line:?}"
            );
        }
        assert_eq!(lines.concat(), text, "no text lost by the break");
    }

    #[test]
    fn keeps_spaces_at_a_hard_break() {
        // 与 wrap_text 不同：断点不造词边界、也不丢空白，折出的各段拼回去
        // 就是原行。
        let line = "  indented   with  runs  and  more  padding  ";
        let lines = wrap_verbatim(line, 10);
        assert!(lines.len() > 1);
        assert_eq!(lines.concat(), line);
    }

    #[test]
    fn zero_width_does_not_wrap() {
        assert_eq!(wrap_verbatim("a  b", 0), vec!["a  b"]);
    }
}

/// `WrapMode`：折行 / 计数 / 裁剪三者的对账（docs/ui/long-lines.md）。
mod wrap_mode_counts {
    use super::*;

    #[test]
    fn rows_counts_exactly_what_wrap_would_build() {
        // 计数器与折行器是同一次扫描的两个视图，`+N lines` 提示因此绝不会
        // 数出另一个折行器会产出的行数。性质：任何模式、文本、宽度下，
        // `rows` == `wrap(...).len()`。
        let corpus = [
            "",
            "short",
            "a  b   c",
            "the quick brown fox jumps over the lazy dog",
            "sudo: a terminal is required to read the password; either use the -S \
             option or configure an askpass helper",
            &"x".repeat(600),
            &"0123456789 ".repeat(20),
            "  indented   columns   stay   put  ",
            "你好世界 CJK is two columns wide 你好世界",
            "line one\nline two\n\nline four",
            "trailing space at the break ",
            &format!("{}\n{}", "y".repeat(120), "z"),
        ];
        for mode in [WrapMode::Output, WrapMode::Verbatim] {
            for text in corpus {
                for width in [0u16, 1, 2, 5, 13, 35, 80] {
                    assert_eq!(
                        mode.rows(text, width),
                        mode.wrap(text, width).len(),
                        "{mode:?} at width {width} on {text:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn rows_agrees_with_the_free_wrappers() {
        // 其他渲染器调用的自由函数就是这些模式本身，Ctrl+O 视图的行数与预览
        // 提示量的因此是同一件事。
        let text = "a long enough line to wrap a few times at a narrow width";
        assert_eq!(WrapMode::Output.wrap(text, 13), wrap_output(text, 13));
        assert_eq!(WrapMode::Verbatim.wrap(text, 13), wrap_verbatim(text, 13));
    }

    #[test]
    fn rows_agrees_with_wrap_at_an_exact_fit() {
        for (text, width) in [
            ("hello world", 5u16),
            ("abcd ef", 4),
            ("abcd   ef", 4),
            ("abcd  ", 4),
        ] {
            assert_eq!(
                WrapMode::Output.rows(text, width),
                wrap_output(text, width).len(),
                "{text:?} @ {width}"
            );
        }
    }

    #[test]
    fn rows_agrees_with_wrap_when_a_token_fills_the_row() {
        for (text, width) in [
            (format!("ab {}", "x".repeat(17)), 10u16),
            (format!("ab {}", "x".repeat(20)), 10),
            (format!("curl -s \"{}\" | head", "y".repeat(140)), 66),
            (format!("a b c {} d", "z".repeat(31)), 12),
        ] {
            assert_eq!(
                WrapMode::Output.rows(&text, width),
                wrap_output(&text, width).len(),
                "{text:?} @ {width}"
            );
            assert_eq!(
                wrap_output(&text, width).concat().replace(' ', ""),
                text.replace(' ', ""),
                "no character lost: {text:?} @ {width}"
            );
        }
    }
}

/// 渲染层：消息、工具卡片、头部与输入区的几何。
mod rendered {
    use super::*;

    #[test]
    fn inline_emphasis_survives_a_wrap_boundary() {
        // 折行的粗体片段，每个折出来的词都保留样式。
        let lines = message_lines(Role::Assistant, "**alpha beta gamma delta**", 12);
        assert!(lines.len() >= 2, "wrapped into multiple rows");
        for line in &lines {
            for span in &line.spans {
                let text = span.content.as_ref();
                if text.trim().is_empty() || text == "● " {
                    continue;
                }
                assert!(
                    span.style.add_modifier.contains(Modifier::BOLD),
                    "{text:?} should stay bold across the wrap"
                );
            }
        }
    }

    #[test]
    fn a_list_item_wraps_with_a_hanging_indent() {
        // 长条目在文本下面折，而不是缩回标记列。
        let rows: Vec<String> = message_lines(Role::Assistant, "- alpha beta gamma delta", 12)
            .iter()
            .map(plain)
            .collect();
        // 内容宽 10："• " 标记占 2，文本得 8。
        assert_eq!(
            rows,
            vec!["● • alpha", "    beta", "    gamma", "    delta"]
        );
    }

    #[test]
    fn over_width_code_hard_breaks_keeping_whitespace() {
        // 比代码区宽的行硬断（不折叠词）；首行保留前导缩进。没有语言标签、
        // 没有槽，渲染出的行就是折过的代码（挂在圆点/缩进下）。
        let src = "```\n        eight_spaces_then_a_very_long_token_here\n```";
        let lines = message_lines(Role::Assistant, src, 22);
        let code: Vec<String> = lines.iter().map(plain).collect();
        // 至少两行折过的代码（现在没有标签行）。
        assert!(code.len() >= 2, "hard-broke into rows: {code:?}");
        assert!(
            code.iter().any(|line| line.contains("        eight")),
            "leading spaces survive on the first code row: {code:?}"
        );
    }

    #[test]
    fn a_long_output_line_wraps_instead_of_clipping() {
        // 已完成（已提交）的 bash 单元必须像 Ctrl+O 视图那样折长输出行，
        // 不能在宽度处裁掉——文字曾会越过终端边缘消失（上报的 bug；
        // docs/ui/tool-streaming.md）。
        let long = "0123456789".repeat(6); // 60 列
        let lines = tool_lines(
            &tool("Bash", "cat log", ToolStatus::Ok, &long),
            40,
            &PathDisplay::VERBATIM,
        );
        // 宽 40 − 5 列的 `  ⎿  ` 槽 = 35 内容列 → 两行；只有一条源行 → 无提示。
        let body: Vec<String> = lines[1..].iter().map(plain).collect();
        assert_eq!(body.len(), 2, "the 60-col line wraps to two rows: {body:?}");
        let joined: String = body
            .iter()
            .map(|line| line.chars().skip(5).collect::<String>()) // 去掉 5 列槽
            .collect::<Vec<_>>()
            .concat();
        assert_eq!(joined, long, "every column is preserved, not clipped");
        for line in &lines {
            assert!(
                cols(&plain(line)) <= 40,
                "no row overflows the width: {line:?}"
            );
        }
    }

    #[test]
    fn a_finished_shell_cell_wraps_and_shows_every_source_line() {
        // 上报的 bug 逐机制复现：`! sudo …` 单元的首条输出行比终端宽时，
        // 文字曾越过边缘丢失。两行都必须完整可见、折行，且没有展开提示
        // （它们放得进行预算）。
        let out = "sudo: a terminal is required to read the password; either use the -S option\n\
                   sudo: a password is required";
        let mut cell = tool("sudo pacman -Rns steam", "", ToolStatus::Ok, out);
        cell.shell = true;
        let lines: Vec<String> = tool_lines(&cell, 50, &PathDisplay::VERBATIM)
            .iter()
            .map(plain)
            .collect();
        let joined = lines.join("\n");
        assert!(
            joined.contains("either use the -S option"),
            "the full first line survives the wrap: {joined:?}"
        );
        assert!(
            joined.contains("a password is required"),
            "the second line still shows: {joined:?}"
        );
        assert!(
            !joined.contains("ctrl+o to expand"),
            "both lines fit the budget — no hint: {joined:?}"
        );
        for line in &lines {
            assert!(cols(line) <= 50, "no row overflows the width: {line:?}");
        }
    }

    #[test]
    fn a_long_running_tail_line_wraps_instead_of_clipping() {
        // 内联流式尾巴必须像 Ctrl+O 视图那样折行（wrap_verbatim——
        // docs/ui/tool-streaming.md），而不能在宽度处悄悄裁掉：每一列流过来
        // 的内容都要留在实时单元里。
        let long = "0123456789".repeat(6); // 60 列
        let cell = tool("Bash", "cat log", ToolStatus::Running, &long);
        let lines = running_command_lines(
            &cell,
            &zeroth_model::tools::LiveTail::default(),
            Duration::from_secs(1),
            Duration::ZERO,
            40,
            &PathDisplay::VERBATIM,
        );
        // 宽 40 − 5 列的 `  ⎿  ` 槽 = 35 内容列 → 两行，然后是时钟行
        // （docs/ui/tool-streaming.md）。
        let body: Vec<String> = lines[1..].iter().map(plain).collect();
        assert_eq!(
            body.len(),
            3,
            "the 60-col line wraps to two rows over the clock row: {body:?}"
        );
        // 去掉每行的 5 字符 `  ⎿  ` 槽 / 续行缩进。
        let joined: String = body[..2]
            .iter()
            .map(|line| line.chars().skip(5).collect::<String>())
            .collect::<Vec<_>>()
            .concat();
        assert_eq!(joined, long, "no column is dropped: {body:?}");
    }

    #[test]
    fn a_wrapped_running_tail_is_counted_by_preview_rows() {
        // 尾巴折行时，条带定高与实际绘制仍一致：preview_rows 数的是折后的
        // 行（头 + 窗口内的尾巴 + 时钟行 + Ctrl+B 提示），不是每条源行一行。
        let mut app = App::new();
        // 逐次调用的单元：读取类命令否则会收进 read/search 组的单元
        // （docs/ui/tool-groups.md）。
        app.settings_mut().verbose = true;
        app.begin_stream();
        app.start_tool("Bash", "cat log", None);
        // 超过提示延迟，Ctrl+B 提示行才算进预览。
        app.set_command_elapsed(Some(Duration::from_secs(3)));
        app.push_tool_output(&"y".repeat(70)); // 35 内容列 → 两行
        assert_eq!(
            preview_rows(&app, 40),
            5,
            "header + 2 wrapped tail rows + the clock row + the Ctrl+B hint"
        );
    }

    #[test]
    fn a_long_header_is_cut_to_one_terse_row() {
        // 很长的 `Bash(…)` 命令绝不把卡片撑高：一行简短头，以 `…)` 收尾；
        // 完整命令在 Ctrl+O 里。
        let cmd = "curl -s \"wttr.in/Warsaw?format=%C+%t+%w+%h\" 2>/dev/null \
                   || echo \"wttr.in unavailable, trying alternative...\"";
        let lines = tool_lines(
            &tool("Bash", cmd, ToolStatus::Ok, "out"),
            80,
            &PathDisplay::VERBATIM,
        );
        let header: Vec<String> = lines
            .iter()
            .take_while(|line| !plain(line).contains('⎿'))
            .map(plain)
            .collect();
        assert_eq!(header.len(), 1, "one terse header row: {header:?}");
        assert!(header[0].starts_with("● Bash(curl -s"), "{header:?}");
        assert!(header[0].ends_with("…)"), "{header:?}");
        for line in &lines {
            assert!(
                cols(&plain(line)) <= 80,
                "row stays within the width: {:?}",
                plain(line)
            );
        }
    }

    #[test]
    fn a_very_long_header_is_truncated_with_an_ellipsis() {
        // 超长命令在 TOOL_HEADER_MAX_COLS 列处内联截断，余下部分换成 `…)`
        // ；完整内容仍在 Ctrl+O 视图里。这里用单条
        // 长命令，而不是 `&&` 链：链的摘要是最后一段，很短；这条必须被裁。
        let cmd = format!("echo {}", "x".repeat(200));
        assert!(
            cols(&cmd) > TOOL_HEADER_MAX_COLS,
            "the fixture is over budget"
        );
        let lines = tool_lines(
            &tool("Bash", cmd.as_str(), ToolStatus::Ok, "out"),
            100,
            &PathDisplay::VERBATIM,
        );
        let header: Vec<String> = lines
            .iter()
            .take_while(|line| !plain(line).contains('⎿'))
            .map(plain)
            .collect();
        let shown: String = header
            .iter()
            .map(|row| row.trim_start())
            .collect::<Vec<_>>()
            .concat();
        // 行会丢掉断点处的空格，比较时也去掉空格。100 列的卡片在这里预算
        // 更紧；更宽的卡片能用到 120 列的文本预算。
        let flat = shown.replace(' ', "");
        assert!(
            flat.starts_with("●Bash(echoxxx"),
            "the command head is kept: {header:?}"
        );
        assert!(
            flat.ends_with(&format!("{TOOL_HEADER_ELLIPSIS})")),
            "the cut marker and close paren end the row: {header:?}"
        );
        assert_eq!(header.len(), 1, "one terse row: {header:?}");
        // 截断的 `…` 与参数同色（粗体白），不是暗灰。
        let ell_line = lines
            .iter()
            .find(|line| plain(line).contains(TOOL_HEADER_ELLIPSIS))
            .unwrap();
        let ell = ell_line
            .spans
            .iter()
            .find(|span| span.content.contains(TOOL_HEADER_ELLIPSIS))
            .unwrap();
        assert_eq!(
            ell.style.fg,
            Some(tool_args_color()),
            "the truncation … matches the args colour, not grey"
        );
        // 仍不会裁出宽度之外。
        for line in &lines {
            assert!(
                cols(&plain(line)) <= 100,
                "row stays within the width: {:?}",
                plain(line)
            );
        }
    }

    #[test]
    fn edit_continuation_rows_keep_their_source_lines_colour() {
        // Ctrl+O 视图里，比宽度长的 `+` 行会折成几行。新增行的每个折行都要
        // 保持绿色（删除行红色）——若按每个显示行自己的首字符着色，没有标记
        // 的续行会变暗（或着错色）。
        let added = format!("+{}", "x".repeat(60));
        let removed = format!("-{}", "y".repeat(60));
        let output = format!("Updated a.rs (+1 -1)\n{added}\n{removed}");
        let width = 24; // 正文宽约 20 → 61 字符的行折成多行
        let lines = tool_full_lines(
            &tool("Edit", "a.rs", ToolStatus::Ok, &output),
            width,
            &PathDisplay::VERBATIM,
        );
        let content_fg = |line: &Line| line.spans.last().unwrap().style.fg;
        let add_rows: Vec<_> = lines
            .iter()
            .filter(|line| plain(line).contains('x'))
            .collect();
        let del_rows: Vec<_> = lines
            .iter()
            .filter(|line| plain(line).contains('y'))
            .collect();
        assert!(
            add_rows.len() > 1,
            "the added line wrapped into multiple rows"
        );
        assert!(
            del_rows.len() > 1,
            "the removed line wrapped into multiple rows"
        );
        for row in add_rows {
            assert_eq!(
                content_fg(row),
                Some(tool_diff_add_color()),
                "every wrapped +row is green"
            );
        }
        for row in del_rows {
            assert_eq!(
                content_fg(row),
                Some(tool_diff_del_color()),
                "every wrapped -row is red"
            );
        }
    }

    #[test]
    fn file_cell_wraps_long_rows_under_the_content_column() {
        // 长的带编号行折行（不是截断）；续行对齐到内容列并保留本行底色，
        // 且没有行溢出。
        let output = format!("Updated a.rs (+1 -0)\n1 +{}", "x".repeat(60));
        let width = 30u16;
        let lines = tool_full_lines(
            &tool("Edit", "a.rs", ToolStatus::Ok, &output),
            width,
            &PathDisplay::VERBATIM,
        );
        let rows: Vec<_> = lines
            .iter()
            .filter(|line| plain(line).contains('x'))
            .collect();
        assert!(rows.len() > 1, "the 60-char row wrapped");
        let continuation = plain(rows[1]);
        // 6（编号缩进）+ cols("1 +") = 9 个空白列，然后是内容。
        assert!(
            continuation.starts_with("         x"),
            "got {continuation:?}"
        );
        for row in &rows {
            assert!(
                row.spans
                    .iter()
                    .skip(1)
                    .all(|span| span.style.bg == Some(tool_diff_add_bg())),
                "every wrapped row keeps the add tint"
            );
            assert!(cols(&plain(row)) <= width as usize);
        }
    }

    #[test]
    fn a_peek_line_wraps_within_the_width_preserving_content() {
        // 预览行绝不溢出终端宽度（按列）——而且比宽度长时**折行**而不是
        // 裁掉，内容不丢失。50 列的行在宽 30（25 内容列）下行预算够 → 折成
        // 两行，无提示，每列都保留。
        let long = "abcdefghij".repeat(5); // 50 列
        let lines = tool_lines(
            &tool("Bash", "y", ToolStatus::Ok, &long),
            30,
            &PathDisplay::VERBATIM,
        );
        for line in &lines {
            assert!(cols(&plain(line)) <= 30, "no line exceeds the width");
        }
        let body: Vec<String> = lines[1..].iter().map(plain).collect();
        assert_eq!(body.len(), 2, "the 50-col line wraps to two rows: {body:?}");
        let joined: String = body
            .iter()
            .map(|line| line.chars().skip(5).collect::<String>()) // 去掉 5 列槽
            .collect::<Vec<_>>()
            .concat();
        assert_eq!(joined, long, "every column is preserved by the wrap");
    }

    #[test]
    fn a_shell_tools_full_output_keeps_its_whitespace_verbatim() {
        // `ls -l` 的列 / `tree` 的引导线 / 缩进代码在展开（Ctrl+O）视图里必须
        // 逐字节存活：收起的预览视图逐字显示这些行（`truncate_cols`），
        // “完整输出”视图绝不能因为压缩空格串而*更不*忠实。
        let mut cell = tool(
            "tree",
            "",
            ToolStatus::Ok,
            "/home/me\n│   ├── a\n    indented   run",
        );
        cell.shell = true;
        let lines: Vec<String> = tool_full_lines(&cell, 80, &PathDisplay::VERBATIM)
            .iter()
            .map(plain)
            .collect();
        assert_eq!(
            lines,
            vec!["  ⎿  /home/me", "     │   ├── a", "         indented   run",],
            "every output line verbatim under the corner"
        );
    }

    #[test]
    fn a_truncated_shell_output_appends_a_marker_in_the_full_view() {
        // 超上限输出被裁到头部；展开（Ctrl+O）视图在最后保留行之后补一条暗色
        // `…`，让用户看到还有内容被丢掉（已不可恢复——没有可展开的东西）。
        let mut cell = tool("tree ~/", "", ToolStatus::Ok, "/home/me\n├── a\n├── b");
        cell.shell = true;
        cell.truncated = true;
        let lines: Vec<String> = tool_full_lines(&cell, 70, &PathDisplay::VERBATIM)
            .iter()
            .map(|line| plain(line).trim_end().to_string())
            .collect();
        assert_eq!(lines[0], "  ⎿  /home/me");
        assert_eq!(lines[1], "     ├── a");
        assert_eq!(lines[2], "     ├── b");
        assert_eq!(
            lines[3], "     …",
            "the truncation marker, aligned under the corner: {lines:?}"
        );
    }

    #[test]
    fn a_complete_shell_output_has_no_truncation_marker() {
        // 输出完整保留时不补 `…` 标记。
        let mut cell = tool("ls", "", ToolStatus::Ok, "a\nb");
        cell.shell = true;
        let lines: Vec<String> = tool_full_lines(&cell, 70, &PathDisplay::VERBATIM)
            .iter()
            .map(|line| plain(line).trim_end().to_string())
            .collect();
        assert_eq!(
            lines,
            vec!["  ⎿  a", "     b"],
            "no trailing marker: {lines:?}"
        );
    }

    #[test]
    fn the_cursor_sits_on_the_last_wrapped_input_row() {
        // "ab\ncd" → 两行；光标跟在缩进的 "cd" 后面（x = 2 + 2），落在第二
        // 条文本行（y = 2）。
        let mut app = App::new();
        app.editor.input = TextArea::from_text("ab\ncd");
        let area = Rect::new(
            0,
            0,
            20,
            live_height(&app.editor.input, 20, 24, false, 0, 0, 0, 0, 0, 0, 0),
        );
        assert_eq!(cursor_position(area, &app), (4, 2));
    }

    #[test]
    fn a_shell_header_message_renders_like_a_user_line_with_a_bang() {
        let lines = message_lines(Role::Shell, "pwd", 40);
        assert_eq!(plain(&lines[0]).trim_end(), "! pwd");
        // 感叹号是 shell 强调色；整行是暗色用户块，补满内容宽度（模拟稿里的
        // “暗色整行”）。
        assert_eq!(lines[0].spans[0].style.fg, Some(shell_mode_color()));
        assert_eq!(lines[0].style.bg, Some(user_bg_color()));
        assert_eq!(cols(&plain(&lines[0])), 40, "padded to the full width");
    }

    #[test]
    fn the_header_keeps_the_badge_at_mid_width() {
        // 50 列是冒烟套件缩放的目标（Phase 45）：词标在那里挤不进元数据
        // 旁边，于是由单行徽章承载。
        let width = 50;
        let lines = header_lines(&with_session(), width);
        let text = lines.iter().map(plain).collect::<Vec<_>>().join("\n");
        assert!(text.contains("Zeroth"), "the badge kept: {text:?}");
        assert!(
            text.contains(zeroth_model::APP_VERSION),
            "version kept: {text:?}"
        );
        assert!(
            !text.contains("~/zeroth"),
            "the banner no longer repeats the footer's cwd: {text:?}"
        );
        for line in &lines {
            assert!(
                cols(&plain(line)) <= width as usize,
                "fits {width}: {line:?}"
            );
        }
    }

    #[test]
    fn the_header_never_exceeds_the_width() {
        let app = with_session();
        for width in [16u16, 20, 24, 39, 40, 50, 73, 75, 80, 120] {
            for line in header_lines(&app, width) {
                assert!(
                    cols(&plain(&line)) <= width as usize,
                    "width {width}: row {:?} overflows",
                    plain(&line)
                );
            }
        }
    }
}
