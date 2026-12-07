# 页脚与输入框上方的待办行

页脚是实时区域的最底一行，平时显示会话本身：

```text
  ✻ deepseek-v4.1-flash · …/zeroth-remake · ⎇ main* · ▰▰▱▱▱▱ 34% · 2 shells   manual
```

实现：`crates/zeroth-ui/src/ui/footer.rs`。同一条位置还会被搜索行、shell 提示、
回溯提示与 agent 选择占用——它们出现时页脚让位，高度都是 1 行。

## 段落与顺序

1. **模型**：`✻ {id}`。id 若带 provider 前缀，只显示最后一段（`commandcode/deepseek/
   deepseek-v4.1-flash` → `deepseek-v4.1-flash`）；裸 id 整个显示。可推理的模型在
   名字右边带思考模式（Ctrl+T 轮换），`fast` 速度档同理（标准档不写）。
2. **cwd**：多级路径默认折叠成 `…/{末级目录}`；太窄再压缩成从右往左的保留片段。
3. **分支**：`⎇ main*`，`*` 表示有未提交改动。
4. **上下文计**：`▰▰▰▱▱▱ 34%`，六格；颜色随填充变暖（琥珀 → 红），阈值与自动压缩
   同一个函数（`docs/architecture/compact.md`）。窗口未知时整段省略。
5. **shell 计数**：`1 shell` / `2 shells`——**紧跟在用量旁边**，而不是另起一行。
   多一行就是一次跳屏：一条命令一启动，整条对话被顶上去，读的人会丢位置（用户
   报告）。`Ctrl+B` 聚焦后台时这段反色。
6. **权限模式**（贴右缘）：`manual` / `edit` / `auto` / `master`，颜色随“不问就允许
   什么”变暖。它有自己的区域（不是 ` · ` 段），所以左半截被截断时**永远不牺牲**
   这一格——安全含义不能被省略号吃掉。权限被禁用（`ZEROTH_PERMISSIONS=0`）时整格
   不显示。

段与段之间是 dim 的 ` · `；整条超过宽度时从左截断补 `…`（模式格先扣出来）。

## 草图页脚的变体

- 会话信息尚未注入（启动第一帧）：整条为空，不留空白行。
- 图形终端左侧有一个页脚徽标：模型链从徽标右侧开始（`footer_line_leading`），
  宽度预算仍是整行——徽标只移动起点，不挤压内容。
- 子代理会话视图：显示**那个**代理的模型与它自己的上下文计（`docs/agents/
  agent-context-gauge.md`）；若它的类型钉了另一个模型，就显示那个模型且不带思考
  标记。
- 草稿可转向时（有内容、非 shell、无附件）：整条换成 `Enter steers · Tab queues`
  提示。

## 输入框上方的待办行

排队消息与**尚未交付的转向消息**画在输入框顶边之上（`docs/input/queue.md`），样式
与用户消息一致（`❯ …`）。它们占的行数由 `queued_rows` 精确报告，`live_height` 预留
同样的行数——两者走同一个构建器，所以不可能不一致。

- 队列**不封顶**，积压全部显示；行数用饱和运算（超过 65535 行不会回绕成一个小数）。
- 每帧只构建一次：按“宽度 + 屏幕上哪个对话 + 两个待办集合的确切文本”做指纹记忆，
  内容派生而不是变更计数器——队列是几个模块直接写的普通字段，漏掉一次自增就会
  画出已经不存在的行。测试用“构建次数”这个计数把这个成本钉住
  （`the_pending_rows_are_built_once_per_frame_not_once_per_caller`）。
- 转向消息在上、后续回合在下；代理会话视图显示那个代理自己的两套队列。

## 同槽位的其它行

页脚占的那一行在下列情况被替换（优先级即列出的顺序）：Ctrl+R 搜索行、`!` shell
模式提示、按过一次 Esc 的 `esc again …` 回溯提示、agent 名册选择的提示行。它们都
只在页脚能让位的状态下出现（例如搜索时没有带区打开）。

## 测试对应

`crates/zeroth-ui/src/ui/tests/footer.rs`：

- 布局与模式：`live_layout_splits_the_area_into_the_strip_box_band_and_footer`、
  `the_footer_pins_the_permission_mode_at_the_right_edge`、
  `each_permission_mode_warms_with_what_it_runs_unasked`、
  `a_narrow_footer_truncates_the_left_content_never_the_mode`。
- 上下文计：`the_footer_shows_the_context_gauge_when_the_window_is_known`、
  `the_footer_gauge_humanizes_the_used_tokens_beside_the_window`、
  `the_footer_gauge_shows_a_small_context_bare`、
  `the_footer_omits_the_gauge_without_a_window`、
  `the_footer_gauge_turns_amber_then_red_as_the_window_fills`、
  `an_agent_session_view_gauges_that_agents_own_context`。
- 待办行：`steered_messages_show_above_the_box_until_the_turn_takes_them`、
  `queued_rows_is_zero_empty_and_counts_the_queue`、
  `the_pending_rows_are_built_once_per_frame_not_once_per_caller`、
  `an_agent_session_view_shows_that_agents_own_queue`。
