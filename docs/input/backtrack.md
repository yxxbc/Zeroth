# Esc-Esc 回溯：把某条用户消息拉回来重写

想改上一条消息，不必重开会话：**空闲、输入框为空时**按一次 Esc，底行出现
`esc again to edit previous message`；再按一次 Esc，打开 Ctrl+O 转录并把**最新一条
用户消息**高亮；`←`/`→`（或 Esc / Shift+Esc）在用户消息之间走动，`Enter` 确认。

确认时：那条消息**及其之后的一切**从历史里删掉，消息文本（连同它的 Ctrl+V 附件）
回到输入框，转录关闭，界面按截断后的历史重建。没有“分叉会话”要处理——一个回合
只有一条提示，截断历史**就是**完整的回溯。实现：
`crates/zeroth-app/src/app/backtrack.rs`。

## 三个状态

`Backtrack`：

- `primed`：第一次 Esc 上膛；**任何非 Esc 键**都会卸下它。
- `selected`：预览打开时高亮的是第几条用户消息（从旧到新，0 起）。
- `scroll_pending`：打开或移动时请求把高亮滚进视野；下一次 overlay 绘制消费它，
  之后不再与用户自己的滚动打架。

## 谁算“上一条消息”

只有 `Role::User` 的**提示词**：`!` shell 的头虽然也是用户敲的，但它不是提示词，
从不成为目标。没有可回溯目标时，空闲的 Esc 保持它本来的含义——退出。

## 什么时候不上膛

- 输入框里有草稿：Esc 在别处本来就不做事，这里也一样（草稿永远不会被 Esc 弄丢）。
- 有回合在跑：Esc 是**中断**（`docs/input/interrupt.md`），不是回溯。
- 模态在等用户：工具权限提示或 `AskUserQuestion` 打开时，后台代理可能在没有回合的
  情况下把它们抬起来；此时 Esc 若上膛，确认会截断历史并覆写模态借走的草稿——有东西
  被阻塞在用户身上时，没有什么是可回溯的。
- agent 会话视图、`/context` 页打开时：从只读页里打开的 overlay 只是“看一眼”，它的
  Esc 回到那一页。

这些条件集中在 `overlay_esc_backtracks`，Ctrl+O 的 Esc 键臂与它底部的提示行
（`esc to edit prev` vs `esc to quit`）读同一个谓词——提示承诺什么，按键就做什么。

## 确认时做的每一步

1. 截断历史（`position` 之前保留），历史代数 +1；
2. 丢掉打开的工具组（下一帧的重建会渲染它持有的内容）；
3. 清单回到截断点之前最后一条任务记录的快照（`docs/tools/task-tools.md`），边界
   随后同步共享注册表；
4. `undo_floor` 设为新的历史尾部——中断撤销不能把更早的批次兄弟当成可撤销的提交；
5. gauge 按截断后的对话重算，`last_usage` 清空（上一次请求描述的是已被回退的那份）；
6. 关闭预览，文本（与附件）放回输入框：草稿原有的附件对被丢弃，被回溯消息的附件
   按占位符出现顺序重新配对；**之后那些被丢掉的消息**的附件再无人引用，排进临时
   文件删除队列；
7. **检查点**：边界把工作目录恢复到那条消息时的快照（`docs/state/checkpoint.md`），
   toast 说 `Reset files to the checkpoint for that message`。

`/resume` 打开时会卸下已上膛的回溯；权限提示打开时 Esc 不会进入回溯（有测试钉住）。

## 与中断撤销的区别

Esc-Esc 是**用户主动**选择一条消息重写；Esc 的中断撤销（`docs/input/interrupt.md`）
只撤回“什么都没产出”的那次提交，且只在回合刚刚开始时。两者的边界由 `undo_floor`
隔开：回溯之后，中断撤销不会越过它。

## 测试对应

`crates/zeroth-app/src/app/tests/backtrack.rs`：
`esc_with_a_previous_user_message_primes_instead_of_quitting`、
`esc_with_a_draft_neither_primes_nor_quits`、
`esc_with_a_draft_and_no_history_does_not_quit_either`、
`shell_headers_are_not_backtrack_targets`、
`applying_a_backtrack_scroll_disengages_tail_follow`、
`interrupt_undo_stops_at_a_backtrack_rewind_boundary`、
`overlay_esc_backtracks_exactly_when_esc_would_not_quit`。

相邻规则：`crates/zeroth-app/src/app/tests/permission.rs`
（`a_prompt_blocks_overlay_esc_backtracking`）、
`crates/zeroth-app/src/app/tests/resume.rs`
（`open_resume_picker_enters_the_view_and_disarms_a_primed_backtrack`）、
`crates/zeroth-app/src/app/tests/tasks.rs`
（`a_backtrack_rewind_resets_the_list_to_the_snapshot_at_the_cut`）。

端到端：`scripts/smoke/phases/030-backtrack.sh`、`046-ckbacktrack.sh`。
