# 文本视图的流动：底部锚定 + 回滚区

内容驱动的框架视图（`/mcp`、`/hooks`、启动回顾、`↓` 后台管理器……）先把整页
构建成行。页面高于区域时，**从顶部裁剪**会让交互尾部消失：操作行、
`Esc to go back`、底部横线都看不到，也看不出后面还有内容。两条规则解决它，实现在
`crates/zeroth-ui/src/ui/view_flow.rs`，边界层在 `src/tui` 里按签名重绘。

## 规则一：底部锚定

`view_body_skip(total, height)` 就是 `total - height`：绘制时跳过页面顶部，只画
最后 `height` 行（`render_framed_tail`）。能在区域里放下时跳过量是 0，什么都不变。
光标定位（`menu_marker_seat`）减掉同一个跳过量，因此菜单标记与画出的行不会错位。

## 规则二：流动

页面比**整个终端**还高时，跳过的那部分不能丢：`view_flow` 返回 `(lines, signature)`，
边界层把这些行提交到实时区域**上方**——也就是终端真实的回滚区——由终端自己的滚动
去读。屏幕上的页面在区域顶端一分为二：上面是回滚区，下面是底部锚定的尾部。页面
内容一行不少，只是前半段要用滚轮看。

流动有上限（`max_rows`，风格同 `RESIZE_REFLOW_MAX_ROWS`）：只保留**最靠近绘制
尾部**的一段，病态页面不会让一次导航变成无界写入。

## 签名：哪些变化算“另一份页面”

边界层每帧算一次 `view_flow_signature`，与上一帧的签名比较；不同就清除重建并
重新流动。签名由三部分组成：

1. **宽度**与**流动行数**——缩放会改变换行，也就是改变跳过量；
2. 页面自己的依据（`SignBasis`）：
   - `Rows`（绝大多数页面）：签**流动行自身的文本**。页面只在按键时变化，所以
     任何编辑（移动高亮、输入搜索词、翻页）都重新流动一次，屏幕上永远是新内容。
   - `Frozen(key)`（会自己跳动的页面）：签一个**稳定键**。`↓` 管理器的详情页每
     32 ms 推进运行时、跟踪运行中的 shell 输出；`/spinner` 选择器的每一行也在
     按同一节奏转。签行文本等于每秒三十次清屏重建；签稳定键则已提交的顶部**冻结**
     在回滚区，只有换页/缩放/换选中项才重新签名。冻结的一行正是回滚区对其余内容
     所做的，跨过接缝仍然读得完整。
3. 一个判别字节：行签名与冻结键因此永远不会相撞。

哪些页面可流动、各自签什么，是 `visible_page` 里唯一的选择点；优先级与
`render_live_with_preview` 完全一致——屏幕上正在画的那一个才流动。打开的模态
替代下方一切，所以它就是流动的那一个；被它覆盖的视图签名会变（`None`），边界层
因此清掉旧的行。`/model` 之类的选择器页面会先逐级收缩到终端放得下的尺寸
（`compact_page`），所以通常根本不会流动；保留资格只是为了万一某天构建器超出行数
时仍然流动而不是丢行。

## 流式条的流动

没有框架视图在画时，可能溢出的是编辑器上方的**流式条**：一个放不下的运行中工具
单元格及其状态行。`strip_content_rows` 先做一次**便宜的行数比较**（每个绘制 tick
都跑；放得下就不构建）；放不下才 `strip_lines` 构建，并按
`Frozen(strip_flow_key)` 签名——键是“这条条带在说哪件事”（调用/代理/思考的
结构），不含每帧都在滚动的耗尽计时与 token 数。于是流式条**尾随**新内容，挤出去的
头部冻结进回滚区，而不是被丢进任何缓冲区都没有。新调用、调用结束、换回合或缩放
会重新签名并重排。

这与预览槽的十行上限是两件事：预览槽决定“未提交的尾部在屏幕上露几行”，流动决定
“条带构建出来但放不下的行去哪里”。两者都只影响表现，内容都在（前者等块闭合，
后者在回滚区）。

## 测试对应

`crates/zeroth-ui/src/ui/tests/view_flow.rs`：

- 框架视图：`nothing_flows_without_a_tall_framed_view`、
  `tall_page_flows_its_top_rows`、`covering_modal_suppresses_flow`、
  `capped_flow_keeps_newest_rows`、`pickers_shed_where_menus_flow`、
  `tall_permission_prompt_flows_its_top`、`tall_ask_modal_flows_its_top`。
- 冻结签名：`background_details_page_flows_its_top`、
  `details_flowed_top_freezes_during_ticks`、`moving_off_details_re_signs`、
  `manager_list_signs_rows_like_any_menu`。
- 流式条：`squeezed_strip_flows_unpainted_rows`、
  `strip_flow_freezes_during_streaming`、`new_call_and_resize_re_sign_strip_flow`。
