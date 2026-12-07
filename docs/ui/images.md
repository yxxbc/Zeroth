# 内联图片：预留格子，边界里画进去

对话里出现图片时，UI 先**预留一块格子**（每行 `cols` 个带标记的空格），再由绘制边界
（`ImageStore::stamp`）把这些格子变成真正的图。这个分工让同一块图片行能走 UI 已有
的每条路径：提交进回滚区、活在实时区域、在 Ctrl+O 转录里展开——它们都是
`Vec<Line>`。纯的格子换算在 `crates/zeroth-media/src/images/geometry.rs`，绘制、
协议与缓存边界在 `store.rs`，附件（Ctrl+V、发给模型）在 `attachment.rs`，行构造在
`crates/zeroth-ui/src/ui/image.rs`。

## 哪些图会画

- **`read` 一个图片文件**、`show_image` 调用：画在图下方（`⎿` 之外的整宽）。
  像素尺寸取自工具自己的事实行，所以重启/`/resume` 之后仍然知道该预留几行。
- **用户消息里的 Ctrl+V 附件不画**：用户刚从自己的屏幕上选的那张图，在他说的话
  下面再放一份毫无信息；发给模型的线上数据照旧带它。
- 全屏模式下滚动帧不预留任何图片格子；稳态（回滚区、会话视图、Ctrl+O）才画。
- 文件在布局时已经不见了（`images::recheck_pictures`）就**预留 0 行**，并在格子上
  记下这件事，而不是留一块空白。

## 占几格

- `image_budget`：`/settings` 的 **Image width** 夹到终端实际宽度、扣掉右侧 2 列
  空隙，再折成一个**正方形像素框**推出行数上限——否则一张 600×4000 的竖图会吃满
  宽度预算再按比例占几百行。
- `fit_cells`：按 `ratatui_image` 的 `Resize::Fit` 同一算法缩放进预算，宽高各自
  向上取整到格子。**不能自创算法**：预留由纯 UI 按图记的像素尺寸算，编码由边界按
  文件算，两边差一格图下面就多一条空行（`fit_cells_agrees_with_the_encoder_to_the_cell`
  用真实编码器对拍）。
- 单张图最多 `IMAGE_MAX_ROWS`（255）行：承载标记的行号只有 8 位，kitty 的 unicode
  占位符也到不了 297 行。
- 终端每格多大从 ioctl 问；问不到时用 `DEFAULT_FONT_SIZE`（10×20），只有**比例**
  重要（行数只取决于比例）。

## 协议检测（先问环境，必要时问终端）

按可信度依次：

1. **环境**：`TERM`/`TERM_PROGRAM` 指名 kitty 系（kitty、ghostty；`KITTY_WINDOW_ID`
   在就算）→ kitty；iTerm2 家族与多路复用器的外层终端交给 `ratatui_image` 自己的
   嗅探；其余是 half-block 兜底。
2. **启动时查询**：只在环境把答案留在 half-block 兜底、且没有 `ZEROTH_IMAGE_PROTOCOL`
   钉住、不在多路复用器里、也不是 `linux`/`dumb` 控制台时才问——因为只有那时答案
   才可能改变什么。多路复用器自己不会回答，tmux 还会把不认识的 APC 串当窗格标题
   收下；认不了转义序列的控制台会把它原样打印。
3. 查询的两种回答：kitty 的 `OK`（把 half-block 升级成 kitty）与 `XTVERSION`
   自报的名字。**WezTerm/Konsole 黑名单**：它们对支持性查询说 OK，却不画 unicode
   占位符——本 crate 唯一发的 kitty 放置方式。黑名单由**回答的那台终端自己**的名字
   决定；它没报名字时才看环境（herdr 会把 `WEZTERM_EXECUTABLE` 留在窗格里，而回答
   它的其实是会画占位符的模拟器）。

覆盖：`ZEROTH_IMAGES=0` 整个关掉；`ZEROTH_IMAGE_PROTOCOL=kitty|iterm2|sixel|halfblocks|none`
直接指定；`ZEROTH_IMAGE_CELL_SIZE=9x18` 给不报像素的终端；`ZEROTH_IMAGE_RETRANSMIT=1`
让每次切屏都重传（给会说 kitty、但 1049 切换会清掉虚拟放置的终端，代价是每次
Ctrl+O 一次上传）。

## 缓存与幽灵块

- 编码结果按**字节**设界（24 MiB）：一次 kitty 放置把整张图存成 base64 RGBA，一张
  120×10×20 的截图就有约 3.8 MB。超预算丢最久没画的那张，再回来只需重编码一次。
- 放置按路径 + 格子大小去重，所以还要按文件大小/mtime 分辨“**原地重写过**的同一
  路径”：agent 把刚展示的猫改成黑白再读一次，缓存若端出旧的，画的就是彩色猫。
- 坏路径只解码失败一次，失败被记住，不会每帧重读。
- 用像素放置的协议（sixel、iTerm2、不透传的复用器里的 kitty 虚拟放置）会在旧位置
  留下图，滚动之后变成幽灵块——所以绘制时只碰本帧真的握着的预留块（从承载标记
  收集），可见块被帧的上下边界裁掉时按带符号位置切片，kitty 跳过占位符、sixel
  带剥离，iTerm2 逐行切。
- 返回全屏（`enter_screen`）通常不需要重传：虚拟放置会留着。黑名单终端除外，由
  `ZEROTH_IMAGE_RETRANSMIT` 兜底。

## 发给模型的图

Ctrl+V 粘贴：文件落在图片缓存目录，消息里是 `[Image #N]` 占位符；**Auto-resize
images** 打开时先缩到最长边 2000 像素、总面积 150 万像素（长海报先撞面积上限），
再编码成 `data:` URL 放进请求。`/settings` 的 **Image width** 只影响屏幕上占几格，
不影响发给模型的像素。

## 测试对应

- 几何（与真实编码器对拍）：`crates/zeroth-media/src/images/tests.rs`
  （`fit_cells_agrees_with_the_encoder_to_the_cell`、
  `a_picture_smaller_than_the_box_keeps_its_natural_size`、
  `the_tighter_of_the_two_axes_decides`、
  `the_budget_never_exceeds_the_terminal_less_its_gutter`、
  `the_row_cap_is_the_column_cap_written_as_a_square_pixel_box`、
  `a_carrier_round_trips_its_id_and_row`）。
- 协议纯判定：`graphics_query_wanted` / `protocol_after_reply` /
  `kitty_from_env` 的单元测试；端到端 `scripts/smoke/phases/107*.sh`（含 107e：
  环境说不清的终端会被按顺序查询）。
- 行构造：`crates/zeroth-ui/src/ui/tests/image.rs`
  （`an_image_read_reserves_a_blank_row_then_the_block`、
  `the_block_is_flush_left_not_indented_into_the_tool_gutter`、
  `a_narrower_terminal_reserves_a_smaller_block`、
  `nothing_is_reserved_when_the_row_is_off_or_the_terminal_cannot_draw`、
  `a_read_that_was_not_an_image_reserves_nothing`、
  `a_pasted_attachment_is_sent_but_not_drawn_under_its_own_bubble`）。
- 编码与缓存：同一 `tests.rs` 里的 placement/cache 测试
  （`the_same_picture_at_the_same_size_is_one_placement`、
  `a_scrolling_frame_reserves_nothing`、
  `a_picture_the_boundary_found_missing_reserves_no_rows`、
  `a_recheck_marks_what_it_cannot_find_and_restores_what_it_can`）。
