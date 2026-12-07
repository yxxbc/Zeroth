# 主题：角色，不是颜色值

TUI 的每一处样式都从 `crates/zeroth-ui/src/ui/theme/` 取。**颜色以“角色”的形式
暴露成函数**——`tool_ok_color()`（工具完成的子弹）、`menu_selected_color()`（所有
选择器的高亮）、`error_color()`、`user_bubble_bg()`……每个函数读当前主题的
`Palette`，所以 `/theme` 一换，所有调用点同时换色，而没有任何调用点知道这件事。
**调用点里永远不该出现字面量 `Color::Rgb`**；新颜色 = 调色板上一个新角色 + 这里
一个访问器。

## 目录

`Theme`（`crates/zeroth-app/src/app/theme.rs`，只描述身份：名字、标题、说明、顺序）
共 11 套，默认 **Zeroth**：

| 名字 | 标题 | 说明 |
| --- | --- | --- |
| `zeroth` | Zeroth | 产品自己的调色板：品牌青、紫罗兰、深靛 |
| `macchiato` / `frappe` / `latte` | Catppuccin | 中暗 / 最亮的暗色 / 浅色 |
| `onedark` | One Dark | TUI 最初的界面配色 |
| `dracula` | Dracula | 紫红青的强烈对比 |
| `nord` | Nord | 冷静的北境蓝 |
| `gruvbox` | Gruvbox Dark | 复古暖色 |
| `solarized` | Solarized Dark | Schoonover 的精确配色 |
| `monokai` | Monokai | 编辑器经典 |
| `ansi` | Terminal | **跟随终端自己的 16 色** |

每套主题都是**完整设计系统**：界面角色 + 配套的 syntect 语法主题。`ansi` 用终端
配置的十六色，所以 TUI 会随用户的终端主题走——这是唯一一套“不是我们的颜色”。

## 角色清单（摘要）

- **界面**：accent、link、success、warning、error、dim、header 文字、tool_ok、
  tool_fail、tool_running、system、user 气泡前景/底色、diff 增删底色、
  menu 选中、inline code、border、scrollbar、footer 路径、banner 渐变两端……
- **语义**：终端里同一个“红”可能同时是错误与删除；角色把它们分开，主题可以让它们
  不同。
- **语法**：围栏代码块按语言高亮（`docs/ui/markdown.md`），颜色来自该主题的
  syntect 主题，而不是 16 色硬编码。

角色的文档注释里偶尔写“cyan”“green”，描述的是**角色**在原始 One Dark 配色下的
形态；实际颜色由调色板给出，每个主题用同类色。

## 选择器 `/theme`

- 内联页（替换输入框，独占按键），与 `/spinner` 同一形态：`Select theme` 标题 +
  一行说明、`❯` 搜索行、每套主题一行，行上带**五个色块**（强调/链接/成功/警告/
  错误）；当前会话的主题行尾带绿色 `✓`。
- 右侧（窄终端为下方）是**真实单元格**预览：一个用户气泡、一个 `Edit` diff 单元格、
  一条带代码块的助手回复，全部用对话自己的构建器渲染，套上**高亮主题**的调色板。
  因此预览不可能与按 Enter 后得到的东西不一致。
- 列表列宽按**整个目录**算死（最长名字 + 间距），搜索或滚动时色块与预览不挪位；
  页面高度跨选择保持稳定，没有计时器，所以按行记录流签名。
- 终端很矮时逐级紧凑：预览先让位，再是说明，直到只剩搜索行——光标永远有落脚处。
- `↑/↓` 移动、`PageUp/PageDown` 翻页、逐字搜索（`Backspace` 退格，`Esc` 先清空
  查询再关闭）、`Enter` 选中并立即重绘整屏。

## 持久化

选中的主题写进 `{config_home}/theme.json`（`{"theme": "nord"}`）。读回失败或名字
未知时保留默认值——损坏的偏好文件**绝不能阻碍启动**。`/settings` 里的
**Markdown Catppuccin** 开关可以让围栏代码块始终用 Catppuccin Mocha，忽略当前主题
的语法配色（给偏好那套代码色的用户）。

## 测试对应

- 选择器：`crates/zeroth-ui/src/ui/tests/theme_view.rs`
  （`the_page_is_framed_with_search_rows_preview_and_hint`、
  `every_row_wears_its_own_swatch`、
  `the_preview_wears_the_highlighted_theme_and_the_frame_the_active_one`、
  `the_diff_rows_wear_the_highlighted_themes_tints`、
  `a_standard_terminal_gets_the_side_by_side_page_and_a_narrow_one_stacks`、
  `the_preview_column_holds_still_as_the_list_moves_and_filters`、
  `the_page_height_is_stable_across_selections`）。
- 角色覆盖：`crates/zeroth-ui/src/ui/tests/context_usage_view.rs` 的
  `every_category_has_its_own_colour_in_every_theme`（每个类别在每套主题下都有自己的
  颜色——防的是两套颜色塌成同一个）。
- 文件：`crates/zeroth-app/src/app/tests/theme.rs`
  （`the_theme_file_round_trips`、`a_missing_or_corrupt_theme_file_reads_as_none`）。
