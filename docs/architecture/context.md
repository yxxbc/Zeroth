# 上下文：从历史派生出的那份“模型看到的东西”

真实后端每个回合都要拿到**整份**对话。那份对话不是一个独立的存储——它是从
`App::history`（TUI 唯一的事实来源）**派生**出来的：`/clear`、Esc-Esc 回溯、中断
回滚、`/resume` 载入之后历史都是对的，于是上下文永远不可能和用户看到的东西分叉。
纯函数，可单测；派生在边界处、每次 `ReplySource::spawn` 之前跑。实现：
`crates/zeroth-context/src/{derive,calls,items,origins,compaction}.rs`。

## 入口

| 函数 | 用途 |
| --- | --- |
| `context_messages(history)` | 纯历史 |
| `context_messages_full(instructions, memory, listings, history)` | 回合请求：前置 `<system-reminder>`（AGENTS.md / 记忆 / 技能与代理清单） |
| `context_messages_behind(leading, history)` | 已渲染好的前置片段（压缩回合） |
| `context_messages_with_origins(history)` | 附带每个用户文本片段的**来源**，供 `/context` 拆分 |
| `derives_conversation(history)` | 有没有可总结的对话（自动压缩的判据） |

前置片段为空时不产生 reminder；记忆夹在指令与清单之间。reminder 作为一条用户角色
消息放在最前（不是 system：部分提供方拒绝非开头的 system 消息）。

## 每一类历史条目怎么变

| 历史条目 | 派生为 |
| --- | --- |
| 用户消息 | 原文（粘贴图片在**这里**注解成路径，所以 Ctrl+D 显示的就是线上带的） |
| 助手消息 | 原文 |
| 后端工具调用 | **原生** `assistant.tool_calls` + `tool` 角色结果，一轮一条助手消息 |
| `!` 命令 | 用户角色下的自然记录 `$ command` + 输出 |
| 错误 / 系统通知 | `[error] …` / `[system] …` 用户角色注记 |
| 后台 shell / 代理完成 | 带结果与输出尾部的方括号注记（模型在这里读到结果） |
| 钩子注入的文本 | 原文，用户角色（模型当初就是当中途用户消息读的） |
| 任务清单 / 回合摘要 | **不发送**（界面装饰，不是对话） |
| 思考相位 | **不发送**（Chat Completions 没有地方放上一轮的思维链） |
| 压缩标记 | 由 `derive_history_into` 特判（见下） |

`derives_conversation` 与完整派生必须对每一种条目给出一致的答案；有一条测试遍历
所有条目种类对拍（`derives_conversation_agrees_with_the_full_derivation_for_every_item_kind`）。

## 工具轮

一次并行批次在历史里是若干条记录，provider 看到的必须是：一条助手消息携带本轮
**全部**调用（模型给的顺序与 id），随后按同一顺序排开全部结果。

- **id**：记录里有就用，重名/缺失时按 `call_0`、`call_1` 从当前会话的已用集合里
  分配——同一份上下文里不会出现两个同 id 的结果。
- **参数**：记录里存着模型原文（`write` 的整个 `content`、`edit` 两个字符串、
  `bash` 的 `timeout`）就原样回放；旧 rollout 没有这个字段，才退化到旧的一行摘要
  重建表（有损，所以现在记录参数）。修复过的记录仍要过一遍：解析出来必须是对象，
  验证型的提供方会拒绝别的。
- **图片结果**：`read` 返回图片时，结果文本里带附件注记；只有真正的图片结果才
  加，`bash` 里 `echo` 出来的同样字符串不算（`a_bash_echo_of_the_marker_is_not_an_attachment`）。
- **轮内到达的转向消息**：落在它当时所在的两轮之间（`a_message_steered_mid_turn_
  replays_between_the_rounds_it_landed_between`）。

## 压缩标记

`derive_history_into` 取**最后一条** `Compaction`：它之前的内容换成“预算内的近期用户
文本 + 摘要桥”，之后照常。更早的标记都在“之前”里，被摘要桥取代——连续压缩不会
层层嵌套。细节与预算见 `docs/architecture/compact.md`。

## 来源记账

`origins` 在派生时顺手记下每个用户文本片段来自哪里（`Typed` / `Shell` / `Notice` /
`Attachment` / `Summary` / `Reminder`），相邻同来源的片段合并（`MERGE_SEPARATOR`）。
`/context` 的“消息”明细行就是用它把总量拆开的（`docs/architecture/context-usage.md`）——
派生与记账是同一趟，所以两处数字不会漂移。

## 测试对应

- 形状与顺序：`crates/zeroth-context/src/derive.rs`
  （`a_full_turn_derives_a_valid_native_tool_sequence`、
  `a_compaction_marker_derives_the_bridge_in_place_of_the_prior_items`、
  `a_marker_first_in_history_derives_just_the_bridge`、
  `a_message_steered_mid_turn_replays_between_the_rounds_it_landed_between`、
  `memory_sits_between_the_instructions_and_the_listings`、
  `none_or_blank_instructions_leave_the_derivation_untouched`、
  `derives_conversation_agrees_with_the_full_derivation_for_every_item_kind`）。
- 工具轮：`crates/zeroth-context/src/calls.rs`
  （`a_batch_replays_as_one_assistant_message_carrying_its_recorded_ids`、
  `a_call_without_recorded_arguments_falls_back_to_the_old_reconstruction`、
  `a_companion_call_replays_under_its_own_wire_name_with_its_arguments`、
  `a_bash_echo_of_the_marker_is_not_an_attachment`）。
- 条目映射：`crates/zeroth-context/src/items.rs` 的单元测试。
