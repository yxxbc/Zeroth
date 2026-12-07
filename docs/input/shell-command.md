# `!` 命令：本地跑，但当成一个回合

在输入框里敲 `!`，第一下就把 composer 切成 shell 模式：`!` 移出文本，页脚换成红色的
`Shell mode` 标记，回车就**在本机**执行，不经过模型。但它仍然
是**一个回合**——这是整个设计的支点：状态行、Esc 中断、重绘、Ctrl+B 转后台、
排队、钩子都能直接生效，因为这条命令走的是与模型回复**同一条事件通道**。
实现：`src/tui/shell.rs`（执行器）、`crates/zeroth-app/src/app/composer.rs`
（输入模式）、`src/tui/turn.rs` 的 `run_shell`。

## 进入与退出

- 空 composer 上敲 `!`：进入 shell 模式，`!` 从文本里挪走（光标随之后退一格）。
  `?` 调色板、`@` 文件选择、agent 会话视图里都不会触发（那些上下文里 `!` 是字面
  文本）。
- 退格删到空：退出 shell 模式。`Esc`（composer 空）同样退出。
- 提交时文本按 `!command` 记入 ↑ 历史（整条记，撤销后也是 `!command`）。
- 命令本身以 `❯ !command` 的行（`Role::Shell`，红色）写进历史与回滚区；**没有**
  尾随空行——`⎿` 输出紧贴在下面，形成执行单元格。

## 一个回合，但没有模型

`run_shell` 的顺序：

1. 若后台的检查点快照还在读树，先排队（与普通回合同一规则）；
2. `begin_shell` 记录单元格头；
3. 起一个回合时钟；
4. 在后台线程执行 `sh -c {command}`，结果以 `ToolEnd` / `StreamDone` 发回**回复
   通道**。

因此：

- 状态行在跑，`!` 回合**隐藏**状态行（`strip_has_status` 为假）：耗时改由
  `⎿ Running… (Ns)` 预览展示，`查询` 式的短命令不会闪一下状态。
- Esc 走普通中断路径；被中断的调用解析为 `Interrupted by user`。
- 回合结束时**不写** `Worked for Ns` 摘要——单元格本身就是记录（与工具单元格
  一致；`end_turn` 对 shell 回合刻意返回 `None`）。
- 回合中 `Enter` 的文本仍然**排队**（`docs/input/queue.md`）：`!` 命令还在跑时，
  下一句不是转向，而是后续回合。

## 执行器的三条规则

每条都来自一个真实缺陷（`src/tui/shell.rs` 的模块注释）：

1. **绝不在管道上阻塞**：stdout/stderr 各由自己的线程抽干。输出多的命令否则会写满
   管道缓冲后永久挂住。
2. **给内存设上限**：等待循环保留的字节边到边裁（`SHELL_OUTPUT_MAX_BYTES`，
   100 000），超出的部分抽干即丢，单元格补一个 `…`。`! tree ~/` 因此撑不起 RSS。
   早期“把完整输出存文件”的做法仍会先读进内存，正是要避免的。
3. **杀进程组，不是杀子进程**：命令若把什么放到后台，管道会被它握着；每条退出
   路径都经过 `kill_group`。

轮询周期 20 ms：Esc 能迅速停下命令；退出路径再给执行器 250 ms 去杀与回收，卡住的
kill 拖不住退出。

## 凭据

命令里的 `<secret:NAME>` 占位符在**执行时**展开（`docs/state/secrets.md`）：真实
值只进入这一次 `sh -c`，单元格、历史与 Ctrl+B 交接保留命令的字面写法。占位符指向
未保存的名字时**什么也不跑**，单元格说明有哪些凭据可用。

## Ctrl+B 与后台

命令还在跑时按 Ctrl+B：它被转进后台注册表，改以会话的形式继续（`bashwait`/
`bashsend`/`bashkill` 都认），结果文本说明“用户在后台接手了，它没失败”。命令开始
之前按下的 Ctrl+B 会被清掉，免得立刻命中下一条命令。`wait`/超时与 `bash` 工具
共用同一套会话机制（`docs/tools/bash-tools.md`、`docs/tools/background.md`）。

## 排队与 `!`

- 回合中敲 `!` 再回车：作为**独立**的 shell 回合排进队列，绝不与相邻文本合并
  （`docs/input/queue.md`）。
- `Alt+Up` 把排队的 shell 回合拉回输入框，并重新进入 shell 模式。

## 测试对应

- 输入模式：`crates/zeroth-app/src/app/tests/composer.rs`
  （`typing_a_bang_into_an_empty_composer_enters_shell_mode`、
  `backspace_on_an_empty_shell_composer_exits_shell_mode`、
  `a_paste_mid_search_never_flips_shell_mode`）。
- 排队：`crates/zeroth-app/src/app/tests/queue.rs`
  （`a_bang_command_mid_turn_queues_as_a_standalone_shell_entry`、
  `a_queued_shell_entry_is_never_merged_with_text`、
  `two_mid_turn_shell_commands_queue_as_separate_entries`、
  `alt_up_pulls_a_queued_shell_entry_back_into_shell_mode`、
  `enter_during_a_shell_turn_still_queues_a_follow_up`）。
- 执行器（截断与抽干纯逻辑）：`src/tui/shell.rs` 的单元测试
  （`landing_exactly_on_the_limit_is_not_truncation`、
  `a_cut_inside_one_chunk_keeps_the_head_and_flags_it`、
  `chunks_after_the_limit_are_drained_and_discarded`、
  `an_interrupted_read_is_retried_not_taken_as_eof`）。
- 端到端：`scripts/smoke/phases/019-shell.sh`、`024-shellqueue.sh`。
