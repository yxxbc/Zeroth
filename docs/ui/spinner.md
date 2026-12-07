# `/spinner`：转圈样式的目录与选择器

状态行开头的转圈可以换成九种样式之一。选中的样式存在
`{config_home}/spinner.json`（`{"spinner": "gravity"}`），缺省 **gravity**。
状态行本身的构成见 `docs/ui/status-indicator.md`；这里只讲目录与选择器。实现：
`crates/zeroth-app/src/app/spinner.rs`（枚举、名字、说明、持久化键）、
`crates/zeroth-ui/src/ui/spinner_view.rs`（选择器）。

## 目录

按选择器顺序：

| 名字 | 说明 |
| --- | --- |
| `comet` | 在两道暗墙之间做一次扫描（最初的样式，目录仍以它开头） |
| `gravity` | 一颗球沿盲文轨道跳跃、到墙边反弹（**默认**） |
| `wave` | 一道波沿轨道滚下并反射 |
| `sparkle` | 一点火花在横幅的青色里绽开成星 |
| `dots` | 经典盲文点 |
| `blocks` | 吉祥物的象限方块，按横幅渐变转 |
| `pulse` | 一个点由暗到亮地呼吸——运行中工具子弹的脉搏 |
| `bars` | 一根像电平表一样起落的横条 |
| `line` | 经典 ASCII 转线（没有上述字形的字体用） |

名字小写、互不相同（记录在文件里、选择器里显示都用它），`from_name` 不区分
大小写——所以手工编辑文件时 `Gravity` 也认。说明短到在 80 列终端的预览栏里
一眼读完。

## 选择器

与 `/theme` 同一套布局（边框、`Select spinner` 标题 + 一行说明、`❯` 搜索行、
`(n/total)`、五行窗口、选中项 `→`、其余缩进对齐），但它是**活的**：

- 每一行带自己的 spinner，跟着共享的帧时钟转；
- 标题下是一条完整的示例状态行——用**状态行自己的渲染器**构造
  （`styled_status_line` 与其 `spinner_spans`），从选择器打开时开始计时，所以
  数字会累加、每 30 s 动词轮换，与真实回合别无二致；
- 终端放得下时预览在列表**旁边**，更窄时叠到下方；列表列按整个目录定宽，动画
  期间边框与预览列纹丝不动；
- 页面高度不随时钟或选中项变化（彗星八格宽、其余一格，但每种样式都恰好一行）。

`↑/↓` 移动、`PageUp/PageDown` 翻页、逐字搜索、`Enter` 选中并立即重绘状态行。

## 持久化

`spinner.json` 与 theme/settings 一样，是“**最近一次**选择”的单独文件：

- 读回失败或名字未知 → 保留默认（损坏的偏好文件绝不能阻碍启动）；
- 写出的 JSON 能原样读回（`the_spinner_file_round_trips_under_its_own_key`）。

## 测试对应

- 目录：`crates/zeroth-app/src/app/tests/spinner.rs`
  （`the_catalog_holds_the_nine_styles_in_picker_order`、
  `gravity_is_the_default_style`、
  `every_style_has_a_distinct_lowercase_name_and_a_description`、
  `from_name_round_trips_case_insensitively`、
  `the_spinner_file_round_trips_under_its_own_key`、
  `a_missing_or_corrupt_spinner_file_reads_as_nothing_chosen`）。
- 选择器：`crates/zeroth-ui/src/ui/tests/spinner_view.rs`
  （`the_page_is_titled_and_its_five_rows_wear_the_pickers_arrow`、
  `every_row_carries_its_own_live_glyph`、
  `a_wide_terminal_lays_the_preview_beside_the_list`、
  `a_narrow_terminal_stacks_the_preview_under_the_list`、
  `the_glyph_column_holds_still_as_a_search_narrows_the_list`）。
- 端到端：`scripts/smoke/phases/110-spinner.sh`、`135-spinnercell.sh`。
