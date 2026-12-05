//! 助手 markdown 渲染器：围栏代码、标题、列表、引用
//! （`docs/ui/markdown.md`）。
//!
//! 断言钉的是终端上出现的字符与样式：标记是否保留、缩进是否存活、链接片段
//! 是否带完整目标、折行后每行是否仍不越界。期望值原样保留。

use super::*;
use crate::ui::assistant::{
    assistant_lines, code_content_head_rows, code_content_rows, code_content_tail_rows,
    empty_assistant_row, row_is_blank,
};
use crate::ui::theme::{
    AI_BULLET, BULLET_WIDTH, CODE_TAB_WIDTH, THEMATIC_BREAK, ai_color, heading_primary_color,
    heading_secondary_color, inline_code_color, menu_dim_color, menu_selected_color,
};

/// 一条助手回复渲染后的纯文本行。
fn reply_rows(text: &str, width: u16) -> Vec<String> {
    message_lines(Role::Assistant, text, width)
        .iter()
        .map(plain)
        .collect()
}

/// 把一组 span 拍平成 `(内容, 修饰符, 前景色)`，便于逐项查找。
fn span_tuples(lines: &[Line<'_>]) -> Vec<(String, Modifier, Option<Color>)> {
    lines
        .iter()
        .flat_map(|line| line.spans.iter())
        .map(|span| {
            (
                span.content.to_string(),
                span.style.add_modifier,
                span.style.fg,
            )
        })
        .collect()
}

mod inline_and_links {
    use super::*;

    #[test]
    fn emphasis_reaches_bold_italic_struck_and_code() {
        let lines = message_lines(Role::Assistant, "a **b** _i_ ~~s~~ `c`", 80);
        let spans = span_tuples(&lines);
        for (text, modifier) in [
            ("b", Modifier::BOLD),
            ("i", Modifier::ITALIC),
            ("s", Modifier::CROSSED_OUT),
        ] {
            assert!(
                spans
                    .iter()
                    .any(|(t, m, _)| t == text && m.contains(modifier))
            );
        }
        assert!(
            spans
                .iter()
                .any(|(t, _, fg)| t == "c" && *fg == Some(inline_code_color()))
        );
        // 原始标记一律不许漏到屏幕上。
        let joined: String = spans.iter().map(|(t, _, _)| t.as_str()).collect();
        assert!(!joined.contains("**") && !joined.contains("~~") && !joined.contains('`'));
    }

    #[test]
    fn a_link_shows_its_text_then_its_url() {
        let joined: String = message_lines(Role::Assistant, "see [docs](https://x.com) ok", 80)
            .iter()
            .flat_map(|l| l.spans.iter())
            .map(|s| s.content.to_string())
            .collect();
        assert!(joined.contains("docs"), "link text kept: {joined:?}");
        assert!(joined.contains("(https://x.com)"), "url shown: {joined:?}");
        assert!(
            !joined.contains("[docs]"),
            "raw link syntax gone: {joined:?}"
        );
    }

    #[test]
    fn a_hard_wrapped_url_carries_the_whole_target_on_every_row() {
        // 上报的 bug（docs/ui/links.md）：窄终端里回复的 URL 会跨行硬断——
        // `https://github.com/example` 一行、`.test/path` 下一行——点击第一段
        // 曾打开被截断的 URL。每个渲染片段都必须带**完整**目标，穿过整条消息
        // 管线（渲染器、bullet/缩进盖章、折行）。
        let url = "https://github.com/devuser";
        let lines = message_lines(
            Role::Assistant,
            "created by devuser · https://github.com/devuser. That is the loop",
            26,
        );
        let fragments: Vec<(String, String)> = lines
            .iter()
            .flat_map(|l| l.spans.iter())
            .filter_map(|s| {
                zeroth_text::links::style_link(&s.style)
                    .map(|u| (s.content.to_string(), u.to_string()))
            })
            .collect();
        assert!(
            fragments.len() >= 2,
            "the URL hard-breaks across rows at width 26: {lines:?}"
        );
        for (_, target) in &fragments {
            assert_eq!(target, url, "every fragment opens the whole URL");
        }
        let rejoined: String = fragments.iter().map(|(t, _)| t.as_str()).collect();
        assert_eq!(rejoined, url, "the marked fragments are exactly the URL");
    }

    #[test]
    fn a_wrapped_token_url_links_every_fragment_in_every_format() {
        // 合成 token，绝不是真凭证。代码/标题路径以前会绕过 OSC 8，只剩终端
        // 自己的首行 URL 识别。
        let url = format!(
            "https://telemetry.example.test/?token={}",
            "0123456789abcdef".repeat(4)
        );
        for text in [
            format!("Dashboard:\n{url}"),
            format!("Dashboard:\n`{url}`"),
            format!("Dashboard:\n```text\n{url}\n```"),
            format!("Dashboard:\n```rust\nlet dashboard = \"{url}\";\n```"),
            format!("Dashboard:\n\n    {url}"),
            format!("## Dashboard {url}"),
            format!("- `{url}`"),
            format!("> `{url}`"),
            format!("| Dashboard |\n| --- |\n| `{url}` |"),
        ] {
            for width in [26, 80, 100] {
                let lines = message_lines(Role::Assistant, &text, width);
                let mut linked_rows = 0;
                let mut rejoined = String::new();
                let mut carrier = None;
                for line in &lines {
                    let mut linked = false;
                    for span in &line.spans {
                        if let Some(target) = zeroth_text::links::style_link(&span.style) {
                            assert_eq!(target.as_ref(), url, "full target: {text:?}");
                            if let Some(id) = carrier {
                                assert_eq!(span.style.underline_color, Some(id), "one hover group");
                            }
                            carrier = span.style.underline_color;
                            rejoined.push_str(&span.content);
                            linked = true;
                        }
                    }
                    linked_rows += usize::from(linked);
                }
                assert_eq!(
                    rejoined, url,
                    "every URL character links (w={width}): {text:?}"
                );
                assert!(
                    linked_rows >= 2,
                    "exercise a wrapped URL (w={width}): {text:?}"
                );
            }
        }
    }

    #[test]
    fn quoted_code_urls_drop_surrounding_syntax_but_keep_literal_punctuation() {
        let first = "https://one.example.test/?token=0123456789abcdef!";
        let second = "https://two.example.test/path?";
        for code in [
            format!("requests.get('{first}').json()"),
            format!("['{first}','{second}']"),
            format!("requests.get(\"{first}\").json()"),
            format!("[\"{first}\",\"{second}\"]"),
        ] {
            for text in [format!("`{code}`"), format!("```python\n{code}\n```")] {
                let rows = message_lines(Role::Assistant, &text, 26);
                let mut actual = Vec::<(String, String)>::new();
                for span in rows.iter().flat_map(|row| &row.spans) {
                    if let Some(target) = zeroth_text::links::style_link(&span.style) {
                        if let Some((visible, previous)) = actual.last_mut()
                            && previous == target.as_ref()
                        {
                            visible.push_str(&span.content);
                        } else {
                            actual.push((span.content.to_string(), target.to_string()));
                        }
                    }
                }
                let expected: Vec<_> = [first, second]
                    .into_iter()
                    .filter(|url| code.contains(url))
                    .map(|url| (url.to_string(), url.to_string()))
                    .collect();
                assert_eq!(actual, expected, "exact code URL targets: {text:?}");
            }
        }
    }

    #[test]
    fn a_fenced_block_links_each_wrapped_url_line_separately() {
        let urls = (1..=12)
            .map(|n| {
                format!(
                    "https://example.test/dashboard/{n}?token={:0>32}",
                    n.to_string()
                )
            })
            .collect::<Vec<_>>();
        let text = format!("```text\n{}\n```", urls.join("\n"));
        let rows = message_lines(Role::Assistant, &text, 26);
        for url in &urls {
            let fragments: Vec<_> = rows
                .iter()
                .flat_map(|row| &row.spans)
                .filter_map(|span| {
                    zeroth_text::links::style_link(&span.style)
                        .filter(|target| target.as_ref() == url)
                        .map(|_| span.content.as_ref())
                })
                .collect();
            assert_eq!(fragments.concat(), *url, "every character of {url} links");
            assert!(fragments.len() > 1, "the link wraps: {url}");
        }
        let linked: String = rows
            .iter()
            .flat_map(|row| &row.spans)
            .filter(|span| zeroth_text::links::style_link(&span.style).is_some())
            .map(|span| span.content.as_ref())
            .collect();
        assert_eq!(linked, urls.concat(), "no syntax leaks into targets");
    }

    #[test]
    fn a_headings_combining_mark_survives_the_painted_buffer() {
        use ratatui::widgets::{Paragraph, Widget};

        for text in [
            "## \u{0301}Hello",
            "## \u{0301}Hello https://example.test/x",
        ] {
            let lines = message_lines(Role::Assistant, text, 26);
            let mut buffer = Buffer::empty(Rect::new(0, 0, 26, lines.len() as u16));
            Paragraph::new(lines).render(buffer.area, &mut buffer);
            assert_eq!(buffer[(4, 0)].symbol(), " \u{0301}", "{text:?}");
            assert!(buffer[(4, 0)].modifier.contains(Modifier::BOLD));
        }
    }

    #[test]
    fn a_code_labelled_link_marks_only_the_two_names() {
        // 上报的渲染：`` "[`AGENTS.md`](AGENTS.md)" `` 显示为
        // `"AGENTS.md (AGENTS.md)"`——标签保留内联代码色，展示的目标穿链接
        // 装扮，两侧引号与括号仍是普通散文。两个名字都带逐字目标，别的字符都
        // 不带；每个宽度下都是如此，包括会硬断的那个。
        let source = "\"[`AGENTS.md`](AGENTS.md)\"";
        for width in [8, 26, 80] {
            let lines = message_lines(Role::Assistant, source, width);
            let spans: Vec<_> = lines.iter().flat_map(|line| &line.spans).collect();
            let mut linked = String::new();
            let mut parens = String::new();
            for span in &spans {
                if let Some(target) = zeroth_text::links::style_link(&span.style) {
                    assert_eq!(target.as_ref(), "AGENTS.md", "at width {width}");
                    linked.push_str(&span.content);
                }
                if span.content.contains(['(', ')']) {
                    parens.extend(span.content.chars().filter(|c| matches!(c, '(' | ')')));
                    assert_eq!(span.style, Style::default(), "prose at {width}: {span:?}");
                }
            }
            assert_eq!(linked, "AGENTS.mdAGENTS.md", "both names link at {width}");
            assert_eq!(parens, "()", "exactly one pair of parens at {width}");
            // 标签保留自己的内联代码装扮——硬断会把它拆成多个片段，所以按
            // 整段读取颜色，而不是只看一个 span。
            let labelled: String = spans
                .iter()
                .filter(|s| s.style.fg == Some(inline_code_color()))
                .map(|s| s.content.as_ref())
                .collect();
            assert_eq!(
                labelled, "AGENTS.md",
                "the code label at {width}: {spans:?}"
            );
        }
        // 宽到不会硬断时，这一行读起来与括号失去链接装扮之前完全一样——这次
        // 修复没有移动任何字符。
        let joined: String = message_lines(Role::Assistant, source, 80)
            .iter()
            .flat_map(|line| &line.spans)
            .map(|s| s.content.as_ref())
            .collect();
        assert!(
            joined.ends_with("\"AGENTS.md (AGENTS.md)\""),
            "visible text unchanged: {joined:?}"
        );
    }
}

mod block_layout {
    use super::*;

    #[test]
    fn bullet_and_ordered_lists_use_codex_markers() {
        // 任何源标记都渲染成 codex 的 `•`，有序项渲染成 `N.`；另一种类型的
        // 列表另起一列，中间隔一空行（旧渲染器照抄 `- ` 并保留源缩进）。
        assert_eq!(
            reply_rows("- first\n- second\n  - nested\n\n1. one\n2. two", 40),
            vec![
                "● • first",
                "  • second",
                "      • nested",
                "  ",
                "  1. one",
                "  2. two",
            ]
        );
        assert_eq!(
            reply_rows("* star\n* star", 40),
            vec!["● • star", "  • star"]
        );
        assert_eq!(reply_rows("+ plus", 40), vec!["● • plus"]);
    }

    #[test]
    fn a_deep_list_keeps_every_nesting_level() {
        // codex 的几何：无论源缩进多少，每层四列，第三层（4+ 空格）因此仍比
        // 父层更深。
        let expected = vec!["● • a", "      • b", "          • c", "              • d"];
        assert_eq!(reply_rows("- a\n  - b\n    - c\n      - d", 60), expected);
        assert_eq!(
            reply_rows("- a\n    - b\n        - c\n            - d", 60),
            expected,
            "four-space nesting lands on the same columns"
        );
    }

    #[test]
    fn a_nested_item_after_a_blank_stays_a_list_not_indented_code() {
        // 松散列表（父项与子项之间有空行）按四空格嵌套——缩进代码规则绝不能
        // 吞掉它，嵌套列表贴着父项（无空行），与 codex 一致。有序标记保留自己
        // 的强调色。
        let lines = message_lines(Role::Assistant, "- a\n\n    1. b", 60);
        let rendered: Vec<String> = lines.iter().map(plain).collect();
        assert_eq!(rendered, vec!["● • a", "      1. b"], "{rendered:?}");
        assert!(
            lines
                .iter()
                .flat_map(|l| l.spans.iter())
                .any(|s| s.content.as_ref() == "    1. "
                    && s.style.fg == Some(crate::ui::theme::list_marker_color())),
            "the nested ordered marker keeps its list styling"
        );
    }

    #[test]
    fn a_sub_list_short_of_its_parents_text_column_still_nests() {
        // 模型会把子项目缩进在 `1. ` 下两格（`10. ` 下两三格）：短于项的正文
        // 列，于是 CommonMark——以及 codex——把它们拍平成另一个列表、打断编号。
        // 超过父标记两列正是模型的意图：嵌套它。
        assert_eq!(
            reply_rows(
                "1. **Step one**\n  - detail a\n  - detail b\n2. **Step two**\n  - detail c",
                40
            ),
            vec![
                "● 1. Step one",
                "      • detail a",
                "      • detail b",
                "  ",
                "  2. Step two",
                "      • detail c",
            ]
        );
        assert_eq!(
            reply_rows(
                "9. Nine\n10. Ten\n   - sub of ten\n   - another\n11. Eleven",
                40
            ),
            vec![
                "● 9. Nine",
                "  10. Ten",
                "      • sub of ten",
                "      • another",
                "  ",
                "  11. Eleven",
            ]
        );
        assert_eq!(
            reply_rows("9. Nine\n10. Ten\n  - two under ten\n11. Eleven", 40),
            vec![
                "● 9. Nine",
                "  10. Ten",
                "      • two under ten",
                "  ",
                "  11. Eleven",
            ]
        );
        // 只进一列是写潦草的兄弟项，CommonMark 就这么读：嵌套它会重编整个
        // 列表。
        assert_eq!(
            reply_rows("1. First\n 2. Second\n3. Third", 40),
            vec!["● 1. First", "  2. Second", "  3. Third"]
        );
        assert_eq!(
            reply_rows("- parent\n - one space child\n- next", 40),
            vec!["● • parent", "  • one space child", "  • next"]
        );
    }

    #[test]
    fn a_block_short_of_an_items_text_stays_in_the_item() {
        // 围栏、引用或标题开在项的标记与正文之间时同样宽松——`2. Run` 因此
        // 仍是同一列表的第 2 项——而空行之后的段落必须到达正文列。
        assert_eq!(
            reply_rows("1. Install:\n  ```bash\n  npm i\n  ```\n2. Run", 40),
            vec!["● 1. Install:", "  ", "     npm i", "  ", "  2. Run"]
        );
        assert_eq!(
            reply_rows("1. Item\n  > note\n2. Next", 40),
            vec!["● 1. Item", "     > note", "  ", "  2. Next"]
        );
        // 围栏的代码行恰好丢掉围栏行丢掉的缩进，代码因此保留自己的缩进。
        assert_eq!(
            reply_rows(
                "1. Install:\n  ```py\n  def f():\n      return 1\n  ```",
                40
            ),
            vec!["● 1. Install:", "  ", "     def f():", "         return 1"]
        );
        // 打开的表格由后续行在表格缩进处延续，有没有管道都行——分隔行或数据
        // 行不必自己开启块。
        assert_eq!(
            reply_rows("1. Compare:\n  | A | B |\n  ---|---\n  1 | 2\n2. Done", 40),
            vec![
                "● 1. Compare:",
                "     ┌───┬───┐",
                "     │ A │ B │",
                "     ├───┼───┤",
                "     │ 1 │ 2 │",
                "     └───┴───┘",
                "  ",
                "  2. Done",
            ]
        );
        assert_eq!(
            reply_rows("1. Item\n\n  para", 40),
            vec!["● 1. Item", "  ", "  para"],
            "a paragraph after a blank needs the text column"
        );
    }

    #[test]
    fn ordered_lists_renumber_from_their_start_like_codex() {
        assert_eq!(
            reply_rows("1. a\n1. b\n1. c", 40),
            vec!["● 1. a", "  2. b", "  3. c"]
        );
        assert_eq!(reply_rows("3. a\n4. b", 40), vec!["● 3. a", "  4. b"]);
        assert_eq!(reply_rows("1) a\n2) b", 40), vec!["● 1. a", "  2. b"]);
        // 圆点下嵌套的列表坐在第四列，编号在那里右对齐；父项横跨三行，于是
        // 空行把它与下一个兄弟隔开（codex 的 AfterMultiline 间距）。
        assert_eq!(
            reply_rows("- a\n  1. x\n  2. y\n- b", 40),
            vec!["● • a", "      1. x", "      2. y", "  ", "  • b"]
        );
    }

    #[test]
    fn task_items_render_codex_checkboxes() {
        assert_eq!(
            reply_rows("- [ ] todo\n- [x] done\n- [X] caps\n- plain", 40),
            vec!["● ☐ todo", "  ☑ done", "  ☑ caps", "  • plain"]
        );
        assert_eq!(reply_rows("1. [x] shipped", 40), vec!["● 1. ☑ shipped"]);
        assert_eq!(
            reply_rows("- [x]", 40),
            vec!["● • [x]"],
            "a box with nothing after it is literal, as codex leaves it"
        );
        // 方框之后是项的正文，绝不是另一个块标记。
        assert_eq!(reply_rows("- [x] 10)", 40), vec!["● ☑ 10)"]);
        assert_eq!(
            reply_rows("- [ ] # not a heading", 40),
            vec!["● ☐ # not a heading"]
        );
    }

    #[test]
    fn a_wrapped_item_is_set_apart_from_its_next_sibling() {
        // codex 的 AfterMultiline 间距：渲染超过一行的项，与下一个兄弟之间隔一
        // 空行；单行项保持紧贴，项之间源文件里的空行被丢掉（松散列表会被压
        // 紧）。
        assert_eq!(
            reply_rows(
                "1. This item wraps onto another visible rendered line\n2. Next item",
                26
            ),
            vec![
                "● 1. This item wraps onto",
                "     another visible",
                "     rendered line",
                "  ",
                "  2. Next item",
            ]
        );
        assert_eq!(
            reply_rows("- a\n\n- b\n\n- c", 40),
            vec!["● • a", "  • b", "  • c"]
        );
    }

    #[test]
    fn blocks_are_separated_by_exactly_one_blank_line() {
        // codex 在块之间放恰好一空行，无论源文件有多少：标题后的下一块、段落
        // 后的列表、散文后的围栏——连续空行压成一条。软换行仍是换行。
        assert_eq!(
            reply_rows("## Title\nText", 40),
            vec!["● ## Title", "  ", "  Text"]
        );
        assert_eq!(reply_rows("### H\n- a", 40), vec!["● ### H", "  ", "  • a"]);
        assert_eq!(
            reply_rows("Intro:\n- a\n- b", 40),
            vec!["● Intro:", "  ", "  • a", "  • b"]
        );
        assert_eq!(reply_rows("a\n\n\n\nb", 40), vec!["● a", "  ", "  b"]);
        assert_eq!(reply_rows("a\nb", 40), vec!["● a", "  b"]);
        assert_eq!(
            reply_rows("Run:\n```sh\nls\n```\nDone.", 40),
            vec!["● Run:", "  ", "  ls", "  ", "  Done."]
        );
        assert_eq!(
            reply_rows("- a\n## Next", 40),
            vec!["● • a", "  ", "  ## Next"],
            "a heading ends the list"
        );
    }

    #[test]
    fn a_dash_rule_right_after_a_paragraph_renders_as_a_rule() {
        // `text\n---` 在 CommonMark 里是 setext 下划线，但在模型回复里它是一
        // 条丢了空行的分隔线：渲染成横线，而不是把 `---` 露出来。
        assert_eq!(
            reply_rows("Text\n---\nMore", 40),
            vec!["● Text", "  ", "  ———", "  ", "  More"]
        );
    }

    #[test]
    fn text_under_a_list_item_hangs_under_its_text() {
        // 延续行——缩进的，或懒续的（不缩进、前面没空行）——属于该项，吊在它
        // 的正文下，像 codex 的软换行。
        assert_eq!(
            reply_rows("- item\n  more text", 40),
            vec!["● • item", "    more text"]
        );
        assert_eq!(reply_rows("- item\nlazy", 40), vec!["● • item", "    lazy"]);
        // 项里的第二个段落保留自己的空行；项现在横跨三行，兄弟项因此也被隔
        // 开。
        assert_eq!(
            reply_rows("- a\n\n  para\n- b", 40),
            vec!["● • a", "  ", "    para", "  ", "  • b"]
        );
    }

    #[test]
    fn an_indented_paragraph_in_a_list_is_prose_not_code() {
        // `1. ` 下四空格、空行之后是项的下一段——旧的顶层缩进代码规则会把它
        // 渲染成代码。
        let lines = message_lines(Role::Assistant, "1. **Step**\n\n    Explanation here.", 40);
        let rendered: Vec<String> = lines.iter().map(plain).collect();
        assert_eq!(rendered, vec!["● 1. Step", "  ", "     Explanation here."]);
        let span = lines[2]
            .spans
            .iter()
            .find(|s| s.content.contains("Explanation"))
            .expect("the paragraph text");
        assert_eq!(span.style.fg, None, "prose, not the code style");
    }

    #[test]
    fn a_fence_inside_a_list_item_renders_under_its_text() {
        // 嵌套四格以上的围栏（嵌套项之下）仍是围栏——旧渲染器会把反引号显示
        // 出来——它的代码吊在项的正文下。
        assert_eq!(
            reply_rows("- a\n  - b\n\n    ```sh\n    ls\n    ```", 40),
            vec!["● • a", "      • b", "  ", "        ls"]
        );
        assert_eq!(
            reply_rows(
                "1. Install:\n   ```bash\n   cargo install foo\n   ```\n2. Run",
                40
            ),
            vec![
                "● 1. Install:",
                "  ",
                "     cargo install foo",
                "  ",
                "  2. Run",
            ]
        );
    }

    #[test]
    fn a_fence_strips_its_own_indent_from_its_code_lines() {
        // CommonMark：缩进 N 格的围栏从每条代码行开头吃掉至多 N 格，代码因此
        // 坐在围栏的位置——独立缩进围栏落在页边，列表项下的落在项的正文列
        // （代码以前会坐在它右边 N 列）。
        assert_eq!(
            reply_rows("  ```python\n  def f():\n      return 1\n  ```", 40),
            vec!["● def f():", "      return 1"]
        );
        assert_eq!(
            reply_rows(
                "- Install:\n    ```bash\n    npm install\n    ```\n- Next",
                40
            ),
            vec!["● • Install:", "  ", "    npm install", "  ", "  • Next"]
        );
        assert_eq!(
            reply_rows("1. Build:\n    ```sh\n    cargo build\n    ```\n2. Run", 40),
            vec!["● 1. Build:", "  ", "     cargo build", "  ", "  2. Run"]
        );
        // 比围栏缩进更少的代码行保留它自己的缩进。
        assert_eq!(reply_rows("   ```\nflush\n   ```", 40), vec!["● flush"]);
    }

    #[test]
    fn a_blockquote_renders_as_quoted_text() {
        assert_eq!(reply_rows("> quoted text", 40), vec!["● > quoted text"]);
    }

    #[test]
    fn blockquotes_hold_lists_headings_and_paragraphs() {
        // 引用的内容也是 markdown：`> - a` 是引用里的圆点（旧渲染器显示
        // `> - a`），标题保留自己的样式，空 `>` 行分隔引用内的段落。
        assert_eq!(reply_rows("> - a\n> - b", 40), vec!["● > • a", "  > • b"]);
        assert_eq!(
            reply_rows("> ## Note\n> body", 40),
            vec!["● > ## Note", "  > ", "  > body"]
        );
        assert_eq!(
            reply_rows("> a\n>\n> b", 40),
            vec!["● > a", "  > ", "  > b"]
        );
        assert_eq!(
            reply_rows("> q\n\nafter", 40),
            vec!["● > q", "  ", "  after"]
        );
        assert_eq!(
            reply_rows("> a\nlazy", 40),
            vec!["● > a", "  > lazy"],
            "a lazy line continues the quoted paragraph"
        );
        assert_eq!(
            reply_rows("- item\n  > quoted", 40),
            vec!["● • item", "    > quoted"],
            "a quote inside an item hangs under its text"
        );
    }

    #[test]
    fn tabs_in_a_block_prefix_count_to_four_column_stops() {
        // tab 缩进的子列表像空格缩进的孪生兄弟一样嵌套——codex 按 CommonMark
        // 的四列制表位读 tab——而不是把 `-` 显示成文字。
        assert_eq!(
            reply_rows("- parent\n\t- tab child\n- next", 40),
            vec!["● • parent", "      • tab child", "  ", "  • next"]
        );
        // tab 缩进的围栏留在项内，代码保留围栏自身缩进之外的 tab。
        assert_eq!(
            reply_rows("- item\n\t```sh\n\tls\n\t\tindented\n\t```", 40),
            vec!["● • item", "  ", "    ls", "        indented"]
        );
        for (tabbed, spaced) in [
            (
                "1. Step\n\t- detail\n2. Next",
                "1. Step\n    - detail\n2. Next",
            ),
            ("> - a\n>\t- b", "> - a\n>   - b"),
            ("-\ttab after the marker", "- tab after the marker"),
            (
                "- item\n\n\tsecond para\n- next",
                "- item\n\n    second para\n- next",
            ),
            (
                "Text\n\n\tcode\tline\n\nafter",
                "Text\n\n    code\tline\n\nafter",
            ),
        ] {
            assert_eq!(reply_rows(tabbed, 40), reply_rows(spaced, 40), "{tabbed:?}");
        }
    }

    #[test]
    fn a_blockquote_wears_codex_green() {
        // codex 把引用——它的 `>` 列与正文——穿成绿色；其中的内联代码保留
        // 自己的颜色。
        let green = crate::ui::theme::tool_ok_color();
        let lines = message_lines(Role::Assistant, "> quoted `code` text\n> more", 40);
        let spans: Vec<(String, Option<Color>)> = lines
            .iter()
            .flat_map(|l| l.spans.iter())
            .filter(|s| !s.content.trim().is_empty())
            .map(|s| (s.content.trim().to_string(), s.style.fg))
            .collect();
        assert!(
            spans.contains(&(">".to_string(), Some(green))),
            "the `>` column is green: {spans:?}"
        );
        assert!(
            spans.contains(&("quoted".to_string(), Some(green))),
            "the quoted text is green: {spans:?}"
        );
        assert!(
            spans.contains(&("code".to_string(), Some(inline_code_color()))),
            "inline code keeps its colour: {spans:?}"
        );
    }

    #[test]
    fn a_tight_item_keeps_a_quote_heading_or_table_against_its_text() {
        // codex 在段落*结束*时才隔开块，而紧凑列表项的正文从不结束段落——
        // 紧贴它的引用、标题或表格因此贴着（codex 的
        // `blockquote_list_then_nested_blockquote`），代码与横线仍隔一空行。
        // 中间空一行会让项变松散，间隙就回来了。
        assert_eq!(
            reply_rows("- item one\n  > quoted under it\n- item two", 40),
            vec![
                "● • item one",
                "    > quoted under it",
                "  ",
                "  • item two"
            ]
        );
        assert_eq!(
            reply_rows("> - parent\n>   > child", 40),
            vec!["● > • parent", "  >   > child"]
        );
        assert_eq!(
            reply_rows("- item one\n  ### A heading inside\n- item two", 40),
            vec![
                "● • item one",
                "    ### A heading inside",
                "  ",
                "  • item two"
            ]
        );
        assert_eq!(
            reply_rows(
                "1. Compare:\n   | A | B |\n   |---|---|\n   | 1 | 2 |\n2. Done",
                40
            ),
            vec![
                "● 1. Compare:",
                "     ┌───┬───┐",
                "     │ A │ B │",
                "     ├───┼───┤",
                "     │ 1 │ 2 │",
                "     └───┴───┘",
                "  ",
                "  2. Done",
            ]
        );
        assert_eq!(
            reply_rows("- item\n\n  > quoted after a blank", 40),
            vec!["● • item", "  ", "    > quoted after a blank"],
            "a blank line makes the item loose"
        );
        assert_eq!(
            reply_rows("- a\n  - b\n  > after the nested list", 40),
            vec!["● • a", "      • b", "  ", "    > after the nested list"],
            "only the item's own text hugs: a nested list ends a block"
        );
        assert_eq!(
            reply_rows("- a\n  ---", 40),
            vec!["● • a", "  ", "    ———"],
            "a rule keeps its gap"
        );
    }
}

mod code_blocks {
    use super::*;

    #[test]
    fn prose_is_byte_identical_to_the_plain_path() {
        // 无围栏、无标题的助手文本必须与旧输出逐字节一致——markdown 路径对
        // 普通散文透明（回归护栏）。
        let text = "the quick brown fox jumps over the lazy dog and then more";
        let width = 20u16;
        let expected = wrap_text(text, width - BULLET_WIDTH);
        let got: Vec<String> = message_lines(Role::Assistant, text, width)
            .iter()
            .map(plain)
            .collect();
        assert_eq!(got.len(), expected.len());
        assert_eq!(got[0], format!("● {}", expected[0]));
        for (g, e) in got.iter().zip(expected.iter()).skip(1) {
            assert_eq!(g, &format!("  {e}"));
        }
    }

    #[test]
    fn a_code_block_preserves_indentation() {
        // 老 bug：围栏代码必须保留前导空白，不能像散文折行那样压掉。
        let src = "```py\ndef f():\n    return 1\n```";
        let joined: Vec<String> = message_lines(Role::Assistant, src, 80)
            .iter()
            .map(plain)
            .collect();
        assert!(
            joined.iter().any(|l| l.contains("    return 1")),
            "4-space indent kept: {joined:?}"
        );
        assert!(joined.iter().any(|l| l.contains("def f():")), "{joined:?}");
    }

    #[test]
    fn a_code_block_hides_its_fences_and_language_label() {
        let joined: Vec<String> = message_lines(Role::Assistant, "```python\nx = 1\n```", 80)
            .iter()
            .map(plain)
            .collect();
        assert!(
            !joined.iter().any(|l| l.contains("```")),
            "fences hidden: {joined:?}"
        );
        assert!(
            !joined.iter().any(|l| l.contains("python")),
            "language label NOT shown: {joined:?}"
        );
        // 代码本身仍然显示。
        assert!(
            joined.iter().any(|l| l.contains("x = 1")),
            "code shown: {joined:?}"
        );
    }

    #[test]
    fn a_code_row_has_no_gutter_and_uses_the_plain_code_colour() {
        let lines = message_lines(Role::Assistant, "```\nx=1\n```", 80);
        let code = lines
            .iter()
            .find(|l| plain(l).contains("x=1"))
            .expect("a code row");
        assert!(
            !plain(code).contains('▏'),
            "no gutter bar: {:?}",
            plain(code)
        );
        assert!(
            code.spans
                .iter()
                .any(|s| s.style.fg == highlight::plain_style(crate::ui::palette::code_theme()).fg),
            "unhighlighted code text uses the plain (theme-default) code colour"
        );
    }

    #[test]
    fn a_code_block_expands_tabs_so_indentation_survives() {
        // 老 bug：Go 等语言用 tab 缩进；tab 的显示宽度为零，原样渲染会
        // 塌掉。显示时必须换成固定数量的空格（与 codex 一致——固定
        // CODE_TAB_WIDTH 替换，不是制表位对齐）。
        let src = "```go\nfunc main() {\n\tfmt.Println(\"hi\")\n\t\tnested()\n}\n```";
        let lines = message_lines(Role::Assistant, src, 80);
        let row = |needle: &str| -> String {
            plain(lines.iter().find(|l| plain(l).contains(needle)).unwrap())
        };
        let println = row("fmt.Println");
        assert!(!println.contains('\t'), "no raw tab survives: {println:?}");
        // 续行两列缩进，再加一个 tab → CODE_TAB_WIDTH 个空格。
        let one = "  ".to_string() + &" ".repeat(CODE_TAB_WIDTH);
        assert!(
            println.starts_with(&format!("{one}fmt.Println")),
            "one tab expands to {CODE_TAB_WIDTH} spaces of indent: {println:?}"
        );
        // 两个 tab → 双倍缩进，嵌套因此读起来更深。
        let nested = row("nested()");
        let two = "  ".to_string() + &" ".repeat(CODE_TAB_WIDTH * 2);
        assert!(
            nested.starts_with(&format!("{two}nested()")),
            "two tabs expand to {} spaces: {nested:?}",
            CODE_TAB_WIDTH * 2
        );
    }

    #[test]
    fn headings_keep_the_hashes_and_their_per_level_style_like_codex() {
        // codex 保留可见的 `#` 标记，并只按文字*修饰符*装扮整行标题（不覆盖
        // 前景色）：h1 粗体+下划线，h2 粗体，h3 粗体+斜体，h4–6 斜体。见
        // docs/ui/markdown.md 与 codex-rs/.../markdown_render.rs::start_heading。
        let h2 = message_lines(Role::Assistant, "## The Code", 80);
        assert_eq!(plain(&h2[0]), "● ## The Code", "hashes kept, not stripped");

        // 标题正文的 span 带本级的修饰符，且没有 fg 覆盖。
        let style_of = |level: u8| {
            let src = format!("{} Heading", "#".repeat(level as usize));
            let lines = message_lines(Role::Assistant, &src, 80);
            lines[0]
                .spans
                .iter()
                .find(|s| s.content.contains("Heading"))
                .expect("heading text span")
                .style
        };
        for level in 1..=2u8 {
            assert_eq!(
                style_of(level).fg,
                Some(heading_primary_color()),
                "h{level} carries primary accent colour as a scanning anchor"
            );
        }
        assert_eq!(style_of(3).fg, None, "h3 keeps default reply colour");
        for level in 4..=6u8 {
            assert_eq!(
                style_of(level).fg,
                Some(heading_secondary_color()),
                "h{level} steps back to muted colour"
            );
        }
        let m = |level: u8| style_of(level).add_modifier;
        assert!(
            m(1).contains(Modifier::BOLD) && m(1).contains(Modifier::UNDERLINED),
            "h1 bold+underlined"
        );
        assert!(
            m(2).contains(Modifier::BOLD)
                && !m(2).contains(Modifier::ITALIC)
                && !m(2).contains(Modifier::UNDERLINED),
            "h2 bold only"
        );
        assert!(
            m(3).contains(Modifier::BOLD) && m(3).contains(Modifier::ITALIC),
            "h3 bold+italic"
        );
        assert!(
            m(4).contains(Modifier::ITALIC) && !m(4).contains(Modifier::BOLD),
            "h4 italic only"
        );
        assert!(
            m(6).contains(Modifier::ITALIC) && !m(6).contains(Modifier::BOLD),
            "h6 italic"
        );
    }

    #[test]
    fn a_headings_inline_markdown_drops_its_markers() {
        // 模型会把整个标题包进强调（`## **Title**`）。codex 把标题正文当内联
        // markdown 解析，`**` 被吃掉、只剩 `#`——显示成
        // `## **Top 10…**` 正是上报的 bug。本级的装扮仍与内联样式叠加。
        let h2 = message_lines(Role::Assistant, "## **Top 10 PHP Frameworks in 2026**", 80);
        assert_eq!(plain(&h2[0]), "● ## Top 10 PHP Frameworks in 2026");

        let h3 = message_lines(Role::Assistant, "### **1. Laravel**", 80);
        assert_eq!(plain(&h3[0]), "● ### 1. Laravel");
        let laravel = h3[0]
            .spans
            .iter()
            .find(|s| s.content.contains("Laravel"))
            .expect("heading text span");
        assert!(
            laravel
                .style
                .add_modifier
                .contains(Modifier::BOLD | Modifier::ITALIC),
            "h3 keeps bold+italic under the consumed `**`"
        );

        let h4 = message_lines(Role::Assistant, "#### Run `cargo test` *first*", 80);
        assert_eq!(plain(&h4[0]), "● #### Run cargo test first");
        let code = h4[0]
            .spans
            .iter()
            .find(|s| s.content.contains("cargo"))
            .expect("code span");
        assert_eq!(
            code.style.fg,
            Some(inline_code_color()),
            "code keeps its colour"
        );
        assert!(
            code.style.add_modifier.contains(Modifier::ITALIC),
            "and the h4 dress"
        );
    }

    #[test]
    fn a_thematic_break_renders_an_em_dash_rule_like_codex() {
        // 空行之后的 `---`/`***`/`___` 渲染成 codex 的 `———`（Event::Rule），
        // 原始标记消失。
        for src in [
            "intro\n\n---\nmore",
            "intro\n\n***\nmore",
            "intro\n\n___\nmore",
        ] {
            let joined: Vec<String> = message_lines(Role::Assistant, src, 80)
                .iter()
                .map(plain)
                .collect();
            assert!(
                joined.iter().any(|l| l.contains(THEMATIC_BREAK)),
                "em-dash rule rendered for {src:?}: {joined:?}"
            );
            assert!(
                !joined
                    .iter()
                    .any(|l| l.contains("---") || l.contains("***") || l.contains("___")),
                "raw markers gone for {src:?}: {joined:?}"
            );
        }
    }

    #[test]
    fn indented_code_renders_verbatim_like_codex() {
        // 空行之后四空格缩进的一段是缩进代码块：缩进逐字保留（散文反之会压掉
        // 前导空白）。
        let joined: Vec<String> = message_lines(
            Role::Assistant,
            "intro\n\n    x = 1\n        deep()\nback",
            80,
        )
        .iter()
        .map(plain)
        .collect();
        assert!(
            joined.iter().any(|l| l.contains("    x = 1")),
            "4-space indent kept: {joined:?}"
        );
        assert!(
            joined.iter().any(|l| l.contains("        deep()")),
            "8-space indent kept: {joined:?}"
        );
    }

    #[test]
    fn code_is_syntax_highlighted() {
        // 断言真实的多色高亮，但不钉主题的具体 RGB（codex 自己的测试风格）：
        // 每类 token 都有着色，且彼此不同、也与普通散文不同。
        let lines = message_lines(
            Role::Assistant,
            "```python\ndef f():\n    x = \"hi\"  # note\n```",
            80,
        );
        let fg_of = |needle: &str| -> Option<Color> {
            lines
                .iter()
                .flat_map(|l| l.spans.iter())
                .find(|s| s.content.contains(needle))
                .and_then(|s| s.style.fg)
        };
        let kw = fg_of("def");
        let func = fg_of("f");
        let string = fg_of("\"hi\"");
        let comment = fg_of("# note");
        for (name, c) in [
            ("def", kw),
            ("f", func),
            ("\"hi\"", string),
            ("# note", comment),
        ] {
            assert!(c.is_some(), "{name} should be coloured");
        }
        assert_ne!(kw, string, "keyword and string differ");
        assert_ne!(string, comment, "string and comment differ");
        assert_ne!(kw, comment, "keyword and comment differ");
    }

    #[test]
    fn code_fences_stay_literal_for_non_assistant_roles() {
        // 用户粘贴的三反引号绝不能被当成 markdown 处理。
        let joined: Vec<String> = message_lines(Role::User, "```\ncode\n```", 80)
            .iter()
            .map(plain)
            .collect();
        assert!(
            joined.iter().any(|l| l.contains("```")),
            "user fences stay literal: {joined:?}"
        );
    }

    #[test]
    fn a_fence_only_reply_renders_a_lone_bullet_in_batch_and_streaming() {
        // 围栏隐藏、又没有语言标签时，一段**只有**围栏的回复会渲染出零行正文
        // ——但角色 bullet 仍要有归宿，且批量与流式必须一致（否则条带预览会
        // 与回滚缓冲重绘分歧）。
        let full = "```";
        let width = 40;
        let expected: Vec<String> = message_lines(Role::Assistant, full, width)
            .iter()
            .map(plain)
            .collect();
        assert_eq!(
            expected,
            vec!["● ".to_string()],
            "batch: a lone bullet home"
        );

        let mut render = StreamRender::new();
        assert_eq!(
            render
                .preview(full, width, usize::MAX)
                .iter()
                .map(plain)
                .collect::<Vec<_>>(),
            vec!["● ".to_string()],
            "preview matches the batch bullet home"
        );
        let committed: Vec<String> = render.finish(full, width).iter().map(plain).collect();
        assert_eq!(committed, expected, "streamed finish matches batch");
    }

    #[test]
    fn trailing_paragraph_breaks_are_trimmed() {
        // 以空行结尾的回复（模型在工具调用前常发 `…\n\n`）不能渲染出尾部空行：
        // 调用方恰好补一个间隔行，尾部空行会叠起来（三换行 bug）。
        let with: Vec<String> = assistant_lines("Building it.\n\n", 80, AI_BULLET, ai_color())
            .iter()
            .map(plain)
            .collect();
        let without: Vec<String> = assistant_lines("Building it.", 80, AI_BULLET, ai_color())
            .iter()
            .map(plain)
            .collect();
        assert_eq!(with, without, "trailing blank rows are trimmed");
    }

    #[test]
    fn interior_blank_lines_are_kept() {
        // 只裁**尾部**空行——中间空行（分隔两段）原样保留。
        let lines = assistant_lines("One.\n\nTwo.", 80, AI_BULLET, ai_color());
        assert_eq!(lines.len(), 3, "the interior blank is preserved");
        assert!(plain(&lines[0]).contains("One."));
        assert!(plain(&lines[1]).trim().is_empty(), "middle row is blank");
        assert!(plain(&lines[2]).contains("Two."));
    }
}

mod differential {
    use super::*;

    /// 头部与尾部差分测试折行的文本，各以一整段、以及每七个字符换一种样式
    /// 的切分出现，让截断落在片段内部：宽字形可能让一行短一列，组合记号会
    /// 跟着基字符，控制字节也不止一列。
    fn wrap_corpus() -> Vec<(String, Vec<(String, Style)>)> {
        let red = Style::new().fg(Color::Red);
        let blue = Style::new().fg(Color::Blue);
        let texts = [
            String::new(),
            "short".to_string(),
            "{\"k\":1,\"v\":[1,2,3]},".repeat(40),
            "word ".repeat(50),
            "漢字かな".repeat(30),
            "e\u{301}x".repeat(60),
            format!("{}\t{}", "a".repeat(90), "b".repeat(90)),
            format!("{}\u{200b}{}", "c".repeat(72), "d".repeat(80)),
        ];
        let mut fixtures = Vec::new();
        for text in texts {
            let mut split: Vec<(String, Style)> = Vec::new();
            let mut run = String::new();
            for (i, ch) in text.chars().enumerate() {
                run.push(ch);
                if i % 7 == 6 {
                    let style = if split.len().is_multiple_of(2) {
                        red
                    } else {
                        blue
                    };
                    split.push((std::mem::take(&mut run), style));
                }
            }
            if !run.is_empty() {
                split.push((run, red));
            }
            fixtures.push((text.clone(), vec![(text.clone(), red)]));
            fixtures.push((text, split));
        }
        fixtures
    }

    /// [`code_content_head_rows`] 应该给出的答案：整行折好、截到前 `keep` 行，
    /// 以及是否裁掉了后续行。
    fn expected_head(
        segments: &[(String, Style)],
        width: u16,
        keep: usize,
    ) -> (Vec<Vec<Span<'static>>>, bool) {
        let mut rows = code_content_rows(segments, width);
        let cut = rows.len() > keep;
        rows.truncate(keep);
        (rows, cut)
    }

    /// [`code_content_tail_rows`] 应该给出的答案：整行折好、丢掉头部直到最后
    /// `keep` 行，以及丢了多少行。
    fn expected_tail(
        segments: &[(String, Style)],
        width: u16,
        keep: usize,
    ) -> (Vec<Vec<Span<'static>>>, usize) {
        let mut rows = code_content_rows(segments, width);
        let dropped = rows.len().saturating_sub(keep);
        rows.drain(..dropped);
        (rows, dropped)
    }

    #[test]
    fn head_rows_are_the_first_rows_of_the_whole_wrap() {
        // 文件预览只折它展示的行来截断（docs/ui/long-lines.md §8）：贪心断行
        // 只看身后，所以整行折法的头部就是头部的折法。各行必须与整行折法的
        // 前几行完全一致，样式也不例外——满行之后的零宽字符留在那一行——
        // 标志必须说明这一行是否还在继续。
        for (text, segments) in wrap_corpus() {
            for width in [1u16, 7, 72] {
                for keep in [0usize, 1, 3, 10, 10_000] {
                    assert_eq!(
                        code_content_head_rows(&segments, width, keep),
                        expected_head(&segments, width, keep),
                        "{text:?} at width {width}, keeping {keep}"
                    );
                }
            }
        }
    }

    #[test]
    fn tail_rows_are_the_last_rows_of_the_whole_wrap() {
        // 流式文件保留长行的最新几行、不折它的头（docs/ui/long-lines.md §7）：
        // 纯可打印 ASCII 用算术跳过头部，其他文本整行折好再丢。两种路径下各
        // 行都必须与整行折法的最后几行完全一致，样式也不例外。
        for (text, segments) in wrap_corpus() {
            for width in [1u16, 7, 72] {
                for keep in [0usize, 1, 3, 10, 10_000] {
                    assert_eq!(
                        code_content_tail_rows(&segments, width, keep),
                        expected_tail(&segments, width, keep),
                        "{text:?} at width {width}, keeping {keep}"
                    );
                }
            }
        }
    }
}

mod math_and_mermaid {
    use super::*;

    #[test]
    fn inline_and_block_math_render_unicode_while_currency_stays_literal() {
        let md = "Cost is $100 and $200, while $E = mc^2$, $\\alpha_i + \\frac{a}{b} \\le \\infty$.\n\n$$\n\\sum_{i=1}^n x_i^2\n$$";
        let rendered = message_lines(Role::Assistant, md, 80)
            .iter()
            .map(plain)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(rendered.contains("$100 and $200"), "{rendered}");
        assert!(rendered.contains("E = mc²"), "{rendered}");
        assert!(rendered.contains("αᵢ + a/b ≤ ∞"), "{rendered}");
        assert!(rendered.contains("∑ᵢ₌₁ⁿ xᵢ²"), "{rendered}");
    }

    // 该测试由开发者于工作树新增，脱钩改写时恢复（见脱钩工作记录）。
    #[test]
    fn matrix_cases_and_attention_math_render_unicode() {
        // 多行环境（矩阵、cases）必须变成一张对齐的表，而不是每个源行一条
        // 原始 `\begin{..}`；`\top` 与 `\sqrt` 不得把标记漏出来。
        let md = "$$\n\\mathbf{W} = \\begin{pmatrix}\nw_{11} & w_{12} \\\\\nw_{21} & w_{22}\n\\end{pmatrix},\n\\qquad\n\\sum_{n=1}^{N} n = \\frac{N(N+1)}{2}\n$$\n\n$$\nf(x) = \\begin{cases}\nx & x \\ge 0 \\\\\n-x & x < 0\n\\end{cases}\n$$\n\n$$\n\\mathrm{Attention}(Q,K,V) = \\mathrm{softmax}\\!\\left(\\frac{QK^{\\top}}{\\sqrt{d_k}}\\right)V\n$$";
        let rendered = message_lines(Role::Assistant, md, 80)
            .iter()
            .map(plain)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(rendered.contains("W = ⎛ w₁₁  w₁₂ ⎞,"), "{rendered}");
        assert!(rendered.contains("⎝ w₂₁  w₂₂ ⎠"), "{rendered}");
        assert!(rendered.contains("∑ₙ₌₁ᴺ n = N(N+1)/2"), "{rendered}");
        assert!(rendered.contains("f(x) = ⎧ x   x ≥ 0"), "{rendered}");
        assert!(rendered.contains("⎩ -x  x < 0"), "{rendered}");
        assert!(
            rendered.contains("Attention(Q,K,V) = softmax(QKᵀ/√(dₖ))V"),
            "{rendered}"
        );
        for leaked in ["\\begin", "\\end", "\\frac", "\\sqrt", "\\top", "&"] {
            assert!(
                !rendered.contains(leaked),
                "{leaked} leaked into:\n{rendered}"
            );
        }
    }

    #[test]
    fn mermaid_flowchart_and_sequence_render_unicode_diagrams() {
        let flow_single =
            "```mermaid\nflowchart LR\n  A[Client] -->|HTTP| B(API)\n  B --> C[DB]\n```";
        let rendered = message_lines(Role::Assistant, flow_single, 80)
            .iter()
            .map(plain)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(rendered.contains("┌────────┐"), "{rendered}");
        assert!(rendered.contains("│ Client │"), "{rendered}");
        assert!(rendered.contains("─HTTP─▶"), "{rendered}");
        assert!(rendered.contains("│ DB │"), "{rendered}");

        let seq = "```mermaid\nsequenceDiagram\n  User->>API: Login\n  API-->>User: Token\n```";
        let seq_rendered = message_lines(Role::Assistant, seq, 80)
            .iter()
            .map(plain)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(seq_rendered.contains("[User]   [API]"), "{seq_rendered}");
        assert!(
            seq_rendered.contains("User ──▶ API: Login"),
            "{seq_rendered}"
        );
        assert!(
            seq_rendered.contains("API ──▶ User: Token"),
            "{seq_rendered}"
        );
    }
}

mod blank_rows {
    use super::*;

    // 该测试补回脱钩改写时丢失的那一个（原测试未能找回，此为其覆盖的行为：
    // 空回复的归宿行与「三换行」裁剪规则，见脱钩工作记录）。
    #[test]
    fn an_empty_reply_keeps_its_bullet_and_trailing_blanks_are_trimmed() {
        // 模型什么都没说时，气泡里仍要有一个归宿行：只有项目符号，没有正文。
        let bullet = empty_assistant_row(AI_BULLET, ai_color());
        let text: String = bullet
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect();
        assert_eq!(
            text.trim_end(),
            AI_BULLET.trim_end(),
            "the bullet is the row"
        );
        assert!(
            !row_is_blank(&bullet),
            "the bullet row is the message's home and must never be trimmed"
        );

        // 纯空白的续行（源码空行留下的缩进）算空，尾部会被裁掉——这正是
        // 「三换行」不再出现的原因。
        let indented = Line::from(vec![Span::raw("    "), Span::raw("\t")]);
        assert!(row_is_blank(&indented), "whitespace-only rows are blank");

        // 只要有一个非空白字符，就不是空行；把项目符号和空格拼在一起也一样，
        // 否则归宿行会被自己的前导空格误判成空。
        let said = Line::from(vec![Span::raw("    "), Span::raw("ok")]);
        assert!(!row_is_blank(&said));
        let padded_bullet = Line::from(vec![Span::raw(AI_BULLET), Span::raw("   ")]);
        assert!(!row_is_blank(&padded_bullet));

        // 裁剪只作用于**尾部**：中间的空行仍留在渲染结果里
        // （`interior_blank_lines_are_kept` 钉的是同一个约定）。
        let rows = reply_rows("first\n\nsecond\n\n\n", 80);
        let last = rows.last().expect("rows");
        assert!(
            !last.trim().is_empty(),
            "no trailing blank row survives: {rows:?}"
        );
        assert!(
            rows.iter().any(|row| row.trim().is_empty()),
            "the interior blank between paragraphs stays: {rows:?}"
        );
    }
}

mod selection {
    use super::*;

    #[test]
    fn the_whole_selected_row_takes_one_highlight_colour() {
        // 两条命令，第二条高亮。选中行的标记、名字、说明共用高亮色（一致性）；
        // 另一行共用暗色。标记是选择器的 `→`，绝不是输入区的 `❯`。
        let lines = command_menu_lines(&palette("/", 1), 60);
        let marker_fg = |l: &Line| l.spans[0].style.fg; // spans = [标记, 名字, 补齐, 说明]
        let name_fg = |l: &Line| l.spans[1].style.fg;
        let desc_fg = |l: &Line| l.spans[3].style.fg;
        assert_eq!(
            marker_fg(&lines[1]),
            name_fg(&lines[1]),
            "selected marker matches its name colour"
        );
        assert_eq!(
            name_fg(&lines[1]),
            Some(menu_selected_color()),
            "selected name"
        );
        assert_eq!(
            desc_fg(&lines[1]),
            name_fg(&lines[1]),
            "selected name matches its description colour"
        );
        assert_eq!(
            name_fg(&lines[0]),
            Some(menu_dim_color()),
            "other name dimmed"
        );
        assert_eq!(
            desc_fg(&lines[0]),
            name_fg(&lines[0]),
            "unselected name matches its description colour"
        );
        for line in &lines {
            assert!(!plain(line).contains('❯'), "no caret: {:?}", plain(line));
        }
    }
}
