# Markdown：见什么画什么，数据先于像素

助手回复按 GFM 的一小块渲染。**解析在 `crates/zeroth-text/src/markdown.rs`
（纯文本、无样式），绘制在 `crates/zeroth-ui/src/ui/assistant.rs`**——因此同一份
解析既供滚动区、流式预览，也供 Issue 收件箱的 `@代号` 匹配
（`docs/integrations/github-inbox.md`）。

## 块结构

`parse_blocks` 把一段文本切成 `Prose` / `Code { lang }`。切分的边界：

- 围栏代码块（``` 或 ~~~，至少三个，收尾必须同字符且不短于开头）与**缩进代码**
  （空行之后四个空格或一个 tab）——块内原样保留，围栏行本身不输出；
- 空行分块；段内的 `\n` 保留在 `Prose` 里（渲染器按行折）。

`BlockScanner` 与 `parse_blocks` 同源，但只见到目前为止的行，供**流式**用：它告诉
提交器“这一行会不会是一个还在增长的块的起点”（围栏/缩进代码、表格、列表），
于是已提交的行不会被后来的内容重新塑造（前缀稳定）。

## 引内元素

`parse_inline` 返回树：`Text` / `Bold` / `Italic` / `Strike`（三者可嵌套）/
`Code` / `Link { text, url }` / `Image { alt }` / `Url`。规则都从 CommonMark 取：

- 强调的 flanking 判定按字符类；`2 * 3` 不是强调，词内 `_`（`foo_bar`）不是。
- 未闭合的标记保持字面——完整的一行一旦解析就是最终结果。
- `[text](url)` 渲染成文本后跟 ` (url)`；URL 在折行后每一行都带目标（点击任一
  片段都开同一处）；`<https://…>` 与 `<me@example.com>` 去掉尖括号。
- 转义与 HTML 实体已解析；`` `code` `` 字面、不嵌套。

`has_open_inline` 判断“这一行还有没闭合的内联结构”（强调开无闭、代码 span 未收、
链接括号未合、实体未完成）——流式提交器据此**整行扣留**，直到它定型。

## 渲染的元素

| 元素 | 呈现 |
| --- | --- |
| 段落 | 满宽折行（`cols()` 计显示宽度，宽字形两列） |
| 标题 | 按级着色，**保留 `#`**；行内标记仍解析 |
| 列表 | `•` / `1.`；按缩进嵌套；任务框 `☐`/`☑`；项正文挂在项的文字列下 |
| 分隔线 | 一条 `—` 组成的规则 |
| 引用 | 绿调强调；可包含列表、标题、段落（嵌套 `> >` 保留内层 `>`） |
| 代码块 | 语法高亮（按语言的极小词表），tab 展开，围栏与语言标签不显示 |
| 表格 | `docs/ui/table-streaming.md`：网格或键/值记录 |
| 内联数学 | `$…$` / `\(…\)` 渲染成 Unicode（`α`、`∑`、分式、矩阵），货币 `$100` 不动 |
| 显示数学 | `$$…$$` 围栏（语言 `math`/`latex`）按多行环境渲染 |
| Mermaid | `flowchart`/`graph` 与 `sequenceDiagram` 渲染成 Unicode 框线图；解析不了或放不进宽度就**退回普通代码** |

强调、行内代码、链接的颜色每个主题各一套（`docs/ui/theme.md`）。

## 硬换行与不可断的 token

- 源码里的硬换行是**真的换行**；渲染器只在空格处分行，绝不把一个词劈成两半——
  唯一例外是比整行还长的 token（URL、长路径）：它按显示宽度硬断，每一段都带
  同一个链接目标。
- 中文/emoji 的宽度用 `cols()`；制表符按四列步进。裸 `\r` 丢弃。
- 尾部空段落在提交前裁掉；块之间恰好一个空行。

## 与角色无关

代码围栏只在**助手**消息里高亮/折叠；用户消息与工具输出按字面显示（
`code_fences_stay_literal_for_non_assistant_roles`）。

## 测试对应

解析（`crates/zeroth-text/src/markdown.rs` 的 `tests`）：表格分隔、列表标记、围栏
开合、实体、`has_open_inline` 的各种未完成形态。

渲染（`crates/zeroth-ui/src/ui/tests/assistant.rs`，全部按最终缓冲区断言）：

- 内联：`emphasis_reaches_bold_italic_struck_and_code`、
  `a_link_shows_its_text_then_its_url`、`a_hard_wrapped_url_carries_the_whole_target_on_every_row`、
  `a_code_labelled_link_marks_only_the_two_names`。
- 块：`bullet_and_ordered_lists_use_expected_markers`、
  `ordered_lists_renumber_from_their_start`、`task_items_render_checkboxes`、
  `blocks_are_separated_by_exactly_one_blank_line`、
  `a_blockquote_renders_as_quoted_text`、`a_blockquote_wears_accent_green`、
  `headings_keep_the_hashes_and_their_per_level_style`、
  `a_thematic_break_renders_an_em_dash_rule`、
  `indented_code_renders_verbatim`、`code_is_syntax_highlighted`、
  `code_fences_stay_literal_for_non_assistant_roles`。
- 数学与图：`inline_and_block_math_render_unicode_while_currency_stays_literal`、
  `matrix_cases_and_attention_math_render_unicode`、
  `mermaid_flowchart_and_sequence_render_unicode_diagrams`。
- 流先前缀稳定：`crates/zeroth-ui/src/ui/tests/stream_render.rs`
  （`every_prefix_matches_the_batch_render`、`every_prefix_is_stable`）。
