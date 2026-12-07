# 流式里的 GFM 表格

状态模型：**打开的表格是尾部，不是历史**。表格在闭合之前不向回滚缓冲提交任何
东西，流式条在预览槽里画出它正在成形的样子；闭合时整块交给唯一的渲染器。这条
规则让“前缀稳定”成为平凡事实：后到的宽行不会让已画出的行失效，因为一行都还
没被画进历史。实现见 `crates/zeroth-ui/src/ui/assistant.rs` 的 `TableState`、
`crates/zeroth-ui/src/ui/stream_render.rs` 的 `preview`，渲染器在
`crates/zeroth-ui/src/ui/table.rs`。

## 状态机

`TableState` 有三态：

- `None` — 不在表格里。
- `PendingHeader(line)` — 这一行*看起来*像表头（`markdown::is_table_header_candidate`，
  要求前导管道），暂存等下一行。GFM 的表格需要一行前瞻：只有匹配的分隔行
  （`markdown::table_delimiter`，列数必须相同）才把它确认为表头。
- `Buffering { header, aligns, gathered }` — 表头与分隔行已确认，数据行的**原始
  源码行**按序累积。此状态**什么都不产出**。

不延续表格的行、消息结束、或 `flush` 都会闭合块：`flush_table` 把
`(header, aligns, gathered)` 交给 `table_block_rows` 一次性渲染。行是剥掉容器
前缀之后的源码行，所以列表项里的表格画在该项正文下面。

模型复述终端折行时，可能在一行**中**插入换行；`join_wrapped_table_row` 认出
“首竖线行 + 不以竖线开头的碎片”并接回去，条件是接完不超过分隔行的列数。超出
列数的碎片被视为真正的一行（与 GFM 一致）。

## 一个渲染器

批量路径、流式的 `flush`、以及成形中的预览都只经过
`table_block_rows(header, aligns, rows, content_width)`。三者因此不可能互相矛盾
——预览与最终提交是同一份代码的两次调用。

列宽先按**表头与每一个数据行**的自然宽度（`cols`，显示列，不是字节或字符数）
求值，再适配 `content_width`：短词先安置，剩余列按需求分配，任何单元格折行而
不截断、不加省略号。

两种形态，同一份数据：

- **网格**（默认）— 开框、表头、每一条数据行都带自己的框与行间分隔，末尾闭合。
- **键/值记录**（`table_should_use_records`）— 当任一列窄到装不下一个可读的
  词（`TABLE_SCANNABLE_COL`）且该列的内容要折成多行（`TABLE_RECORDS_MIN_LINES`）
  时，改画每行一条的 `标签: 值` 记录块，记录之间以短横线相隔。不画盒线，不
  截断。极窄终端下字段还会叠放（标签独占一行、取值缩进折行）。

宽字形（CJK、emoji）按两列计：`cols` / `segments_cols` 量的是显示宽度，所以
右框线不会因为一个宽字符而错位。这是“emoji 把表格切坏”那个报告的回归点。

## 预览槽是有预算的

流式条只有预览是可伸缩的：状态行、挂起行、排队消息、toast、输入框边框与折行、
带、页脚、agent 名册都是先付清的固定行。`preview_budget` 返回付清这些、再扣掉
槽尾间隔后的余量。**可任意长的尾部**——流式回复与成形中的表格——以
`PREVIEW_MAX_ROWS`（10）封顶；工具调用、并行批次、思考块这类**活单元格**不封顶：
一个单元自带表头、折角与 `⎿ Writing N lines…` 提示，按十行从头部裁会把提示一起
裁掉，反而看不出文件还在写。活单元格放不下的部分由 `ui::view_flow` 冻结进回滚区
（见 `docs/ui/view-flow.md`）。

封顶是**交互**决定，不只是几何：实时区在长流式回合里若不封顶会吃掉整屏，光标
钉在最底部，屏幕上方一行已提交历史都不剩，终端的滚轮也就无处可滚（用户报告）。
代价要说清：**未提交**的预览超出十行时，上面的行暂时不可见——它们既不在回滚
缓冲里，也没有另一条读数路径，直到块闭合时整块提交才全部出现（内容不丢，只是
晚一点看到）。已提交的行当然仍在回滚缓冲里。窄终端上预览会自动缩到预算以内，
输入框因此永远在场——表格中途打开 `/`、`?` 或 `@` 时，带、状态行与 composer
必须共存。

预览**尾随**：超出槽位的部分从上往下丢，最新行留在屏幕上
（`StreamRender::preview` 在克隆上渲染尾部，最后 `drain` 掉头部，
`stream_preview_max_rows` 是上限）。行数另外有一个只升不降的地板
（`min_rows`，以空行补齐），防止令牌到了、盒子却矮一行的跳动。
工具调用这类**活单元格**另走一条：`strip_content_preview_rows` 仍按完整行数
构建条带内容，放不下的行由 `ui::view_flow` 冻结进回滚缓冲，而不是被丢掉。

## 测试对应

- 成形时预览、闭合时整块提交、打开期间不提交：
  `a_table_previews_while_forming_and_commits_whole`、
  `a_table_is_withheld_until_it_closes`（`tests/stream_render.rs`）。
- 每个前缀与批量渲染一致、前缀稳定：`every_prefix_matches_the_batch_render`、
  `every_prefix_is_stable`。
- 网格、对齐、折行、记录式回退：`tests/table.rs`（`draws_a_bordered_grid`、
  `a_very_narrow_table_becomes_key_value_records`、
  `a_record_block_is_colon_key_value` 等）。
- 预算与封顶：`the_preview_budget_pays_the_band_before_the_preview`、
  `a_forming_table_under_the_palette_keeps_the_composer`、
  `stream_preview_max_rows_leaves_room_for_the_chrome`
  （`tests/layout.rs`）；端到端 `scripts/smoke/phases/099-bandpreview.sh`。
