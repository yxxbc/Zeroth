# `/compact`：把历史折成一句摘要

上下文窗口会被填满，但历史**不重写**。`/compact` 跑一次只读的总结回合，然后在
只追加的历史里落一条 `Compaction` 标记；此后派生上下文时，标记之前的内容换成
“近期用户消息 + 摘要桥”，标记之后照常。旧的记录原样留在 rollout 里，回溯、导出与
排查都还看得到原始对话。实现：`crates/zeroth-app/src/app/compact.rs`（状态机）、
`src/tui/turn.rs`（总结回合）、`crates/zeroth-context/src/derive.rs`（派生形状）、
`crates/zeroth-context/src/compaction.rs`（预算与桥）。

## 总结回合

`/compact`（或自动触发）启动一个普通回合，但有三点不同：

1. **不记录用户消息**。上下文按当前状态派生，末尾追加
   `context::SUMMARIZATION_PROMPT`（`prompts/compact_prompt.md` 原样内嵌）作为
   最后一条 user 消息——真实后端忽略 spawn 的裸 prompt（上下文非空时），dummy
   则据它播放一段固定的摘要。
2. **不发工具**。若解析出了 tools-free 的 compact 后端就用它，否则退回会话后端；
   因此摘要回合里不会出现工具调用，技能清单也不注入（总结者不该被塞一个它没有
   的工具）。
3. **流式内容不进对话**。状态行固定读 `Compacting…`（不轮换动词），chunks 全部
   进缓冲区，绝不渲染；Esc 或后端错误会丢弃缓冲、记一条通知，历史完全不动——
   没有标记，就没有任何“已经压缩过”的假象。

成功时把缓冲拼成摘要，追加一条 `Compaction` 标记：摘要、`before`/`after`
（压缩前后 gauge 的 token 数）、`auto`、耗时与时间戳。回合以标记结束，不再额外
产出助手消息（流为空也照样落一条空摘要标记）。标记在对话里显示为一行
`● Context compacted`（Ctrl+O 里有全文与前后 token）。

## 派生形状

`derive_history_into` 取**最后一条**标记：

```text
[标记之前的近期用户消息]      ← 从新到旧挑，总预算 20,000 token
[摘要桥：SUMMARY_PREFIX + summary]
[标记之后的条目照常派生]
```

- 近期用户消息只收真正的 user 文本（不是摘要），最新的优先，装不下时对当前这条
  做“掐头去尾、中间写 `…N tokens truncated…`”；挑完再按时间正序放回。旧的
  压缩摘要因此不会被当作“用户说过的话”再收集一遍。
- 摘要桥的引子来自 `prompts/compact_summary_prefix.md`，告诉模型这是压缩摘要，
  不是用户新提的要求。
- 早于最后一条标记的标记全部落在“标记之前”，被摘要桥取代——连续压缩只保留最新
  的那份摘要，不会层层嵌套。

字节换算统一用 4 字节≈1 token（`approx_token_count`）：这趟走查每回合都要跑，
必须 O(len)，与 app 自己的估算器无关。

## 自动压缩

`should_auto_compact` 在每回合结束的边界读一次：

- `/settings` 的 **Auto compact** 为开（关掉只影响自动，手动 `/compact` 仍可用）；
- 上下文窗口已知（模型元数据、保存的设置或 `ZEROTH_CONTEXT_WINDOW`；0 视为未知，
  此时 footer 不显示 gauge，也不自动压缩）；
- gauge 超过窗口的 **90%**（`auto_compact_threshold`，`/context` 页读同一个函数，
  所以页面显示的阈值就是循环真正动手的阈值）；
- 当前没有回合在跑、没有流式输出；
- 本用户回合还没有自动尝试过（`auto_compact_blocked`——失败不会被无限重试，下一次
  用户输入解除）；
- 派生出的上下文非空（只有 instructions、没有对话时没什么可总结）。

手动 `/compact` 的拒绝条件用同一个“是否派生出对话”的判断：gauge 显示 0 的那一刻
就是 `Nothing to compact` 的那一刻。回合中途调用会被拒绝并提示，不打断当前回合。

## 测试对应

`crates/zeroth-app/src/app/tests/compact.rs`：

- 调度与拒绝：`slash_compact_dispatches_the_compact_action_when_idle`、
  `compact_mid_turn_is_rejected_with_a_toast`、
  `compact_with_nothing_to_compact_is_rejected_with_a_toast`；
- 缓冲与标记：`compact_chunks_divert_to_the_buffer_and_never_render`、
  `finish_compact_appends_the_marker_and_ends_the_turn_without_a_summary`、
  `a_compact_turn_with_no_streamed_text_still_appends_an_empty_marker`；
- 失败不落标记：`esc_mid_compact_keeps_the_old_history_and_records_the_interrupt_notice`、
  `an_interrupted_compaction_keeps_no_receipt`、
  `a_backend_error_mid_compact_drops_the_buffer_and_records_the_notice`；
- 阈值：`auto_compact_triggers_past_ninety_percent_of_the_window`、
  `auto_compact_does_not_trigger_at_or_below_the_threshold`、
  `the_gauge_reads_zero_exactly_when_there_is_nothing_to_compact`。

派生形状：`crates/zeroth-context/src/derive.rs`
（`a_compaction_marker_derives_the_bridge_in_place_of_the_prior_items` 等）；
预算截断：`compaction.rs` 的单元测试。端到端：`scripts/smoke/phases/050-compact.sh`、
`065-compactdummy.sh`。
