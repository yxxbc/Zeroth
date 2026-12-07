# Esc：中断一轮、撤销一次提交、或者退出

Esc 是**一层一层往下剥**的键：先关掉挡住视线的面板，再处理回合，最后才是退出。
完整优先级在 `crates/zeroth-app/src/app/keys.rs` 的 `escape_key`，中断本身在
`crates/zeroth-app/src/app/turn.rs` 的 `interrupt_turn`。

## 顺序

1. 命令面板 → `@` 文件选择 → `$` 技能选择，开着的那个直接关掉，什么都不动。
2. 空输入框的 shell 模式 → 退出 shell 模式。
3. 打开的 agent 会话视图且输入框为空 → 回到主会话（**不**碰 lead 的回合）。
4. 有回合在跑 → **中断**（见下）。
5. 空闲 → Esc-Esc 回溯：第一下准备（只有输入框为空、且有可回的目标时），第二下
   打开转录预览（`docs/input/backtrack.md`）。
6. 输入框为空、没有回溯目标 → 退出对话。

**有草稿时 Esc 什么都不做**：打字永远不会被 Esc 弄丢（清空是 Ctrl+C，退出是
`/quit`）。

## 中断的两种结局

Esc 落到一个活回合上时，先分清这个回合**已经产生了什么**：

### 撤销（`InterruptedTurn::Undone`）

条件全部成立：回合确实还停在用户刚提交的那条消息上（历史尾部是 user），此前没有
任何输出——没有半截流式文本、没有正在流式的 `write` 预览、没有工具在跑或在等、
没有 agent 组；没有中途转交给这个回合的消息、没有排队项；本回合也没有已经投递过
的转向消息。

于是这次提交**整套撤回**：用户消息（一批里可能有多条，按换行拼回）回到输入框，
连同它们的 Ctrl+V 附件；从历史里删掉；**不**记任何提示。`/init` 的回合特殊对待：
撤回的是用户敲的 `/init`，而不是那 1.8 KB 的罐头提示词——重新打开面板即可。

尾部保护是这条分支在**多轮工具循环**下安全的原因：模型已经答过一段、跑过工具之后，
历史尾部是工具或助手消息，条件不成立，走“保留”路径。

### 保留（`InterruptedTurn::Kept`）

已经看到过东西就不能假装没发生：

- 半截流式文本保留（按流顺序，先助手文本，后工具调用）。
- 正在跑的那条调用**以及批里每个 `⎿ Waiting…` 的兄弟**都解析为
  `Interrupted by user`（红单元格，`ToolErrorKind::Interrupted`），全部记进历史；
  下一次请求会把这一轮整批重放，模型知道自己发过什么、被拒了什么。
- 活着的 agent 组随回合停下：成员以中断收场，树形单元格记进历史。
- 记一行 `Interrupted by user` 提示（`!` shell 回合除外——它的单元格已经说明）。
- 一条**回执**：与正常结束同一套格式的回合摘要，统计以 Esc 按下时状态行为准——
  用量帧报出的份额进 `tokens`，未报的估算部分进 `estimated`。回执**先构造、后
  记录**：回合里被扣住的完成通知先落地，回执再写在它们下面。

`/compact` 回合被 Esc：半截摘要丢弃（交换只在 `StreamDone` 时发生，所以旧上下文
原封不动），并且不会在同一回合末尾重新触发（一次用户回合只自动尝试一次）。

关闭进程时走 `interrupt_for_shutdown`：没有输入框可还，所以即使什么都没输出也**不**
撤销，提交保留。

## Ctrl+C 与再次 Esc

- 中断之后紧接着再按 Esc（输入框为空）是 Esc-Esc 回溯，不是再中断一次。
- Ctrl+C 清空草稿并记入 ↑ 历史（`docs/input/input-history.md`），不是中断。

## 与队列的关系

回合中按下 Enter 的转向消息（`docs/input/queue.md`）属于“已经交给这个回合的东西”，
因此撤销分支在它们存在时**不**触发——它们是在 Esc 这一刻才被派发成下一回合的，
把提交一起撤掉会让人以为 Esc 什么都没做。反过来，如果这些消息其实还在等、回合
结束也没取走，`Steered` 事件仍会按正常路径送达。

## 测试对应

`crates/zeroth-app/src/app/tests/turn.rs`：

- 优先与路由：`esc_interrupts_while_a_turn_is_active`、
  `esc_with_the_palette_open_only_dismisses_it_even_mid_turn`、
  `esc_dismissing_the_band_wins_over_interrupt_mid_turn`。
- 保留路径：`interrupt_turn_keeps_the_partial_and_records_the_notice`、
  `interrupt_between_tool_rounds_keeps_the_output_and_records_the_notice`、
  `interrupt_turn_resolves_a_running_tool_as_failed`、
  `interrupt_mid_batch_resolves_the_running_call_and_every_waiting_sibling`、
  `an_interrupt_says_each_call_was_interrupted`。
- 撤销路径：`interrupt_turn_with_no_output_undoes_the_submission`、
  `interrupt_turn_undo_discards_a_mid_turn_drafts_attachments`、
  `interrupt_turn_undo_rejoins_a_batch_with_newlines`、
  `interrupt_turn_undo_only_reclaims_the_current_turns_message`。
- 回执：`an_interrupted_turn_hands_back_its_receipt`、
  `the_interrupted_receipt_is_built_not_recorded`、
  `the_interrupted_receipt_keeps_reported_usage_apart_from_the_estimate`、
  `the_interrupted_receipt_names_the_verb_the_last_frame_drew`。
- 空闲：`interrupt_turn_when_idle_returns_none_and_records_nothing`。

端到端：`scripts/smoke/phases/008-interrupt.sh`、`123-batchinterrupt.sh`。
