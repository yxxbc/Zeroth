# 任务清单工具：`taskcreate` / `taskget` / `tasklist` / `taskupdate`

模型用四个工具维护一张**清单**（待办 → 进行中 → 完成），界面把它画成状态行
下方的 checklist，进行中那条的 `activeForm` 还会变成 spinner 的动词。纯逻辑与
结果文案在 `crates/zeroth-state/src/tasks.rs`，执行适配在
`crates/zeroth-tools-tasks/src/lib.rs`，清单与历史的衔接在
`crates/zeroth-app/src/app/tasks.rs`。

## 四个调用

| 工具 | 参数 | 成功时给模型的话 |
| --- | --- | --- |
| `taskcreate` | `subject`（必填）、`description`、`activeForm`、`blockedBy`、`blocks` | `Task #3 created successfully: {subject}` |
| `taskget` | `taskId` | `Task #3: …` / `Status:` / `Description:`，有依赖再加 `Blocked by:` / `Blocks:` |
| `tasklist` | — | 每条一行 `#3 [pending] {subject}`，未完成的阻塞者附 `[blocked by #2]`；空清单 `No tasks found` |
| `taskupdate` | `taskId`，可选 `subject`/`description`/`activeForm`/`status`/`addBlocks`/`addBlockedBy` | 只报**真正变了**的字段，如 `Updated task #3 status` |

- **id** 是单调递增的 `#1`、`#2`……删除后不回收。
- **状态**只有 `pending` / `in_progress` / `completed` 三种会存下来。`deleted`
  是 `taskupdate` 的一个**动作**：删掉那条，并把它的 id 从其余任务的 `blocked_by`
  里抹掉。
- **依赖**两个方向：`blockedBy` 表示“我先要等这些”，`blocks` 表示“我挡着这些”；
  写一边时另一边自动接好。
- **原子校验**：参数坏、id 不存在、状态取值非法、把自己当依赖，都返回模型能读到
  并自行改错的失败文本，且**什么都不改**。先验依赖再创建，一个坏 id 不会留下半条
  任务。

结果文本是**给模型看的契约**：字段和顺序固定，模型照着它推进下一步，改措辞等于
改协议。

## 历史里怎么存

每次任务调用在对话里留下一条 `HistoryItem::TaskCall`：调用名、参数、结果、成功与
否、当时的**完整清单快照**、时间戳。它：

- **内联不显示**——用户看到的是 checklist，而不是一串工具单元格；
- 仍是一条普通调用：Ctrl+O 里能展开（`TaskCallRecord::as_tool_call`），派生上下文
  会把它再发给模型（它记得自己建过任务），rollout 原样保存；
- `/resume` 与 Esc-Esc 回溯之后，用**截断点之前最后一条记录的快照**重建清单，
  并把共享注册表同步过去，下一次 `tasklist` 与界面因此一致。

每轮开始时，`StreamEvent::TaskCall` 先告诉界面“这是任务调用”，清单因此跟着流式
更新，而不是等工具结束才跳一下。

## checklist

- 画在状态行下方；每条一行，进行中的带 spinner、完成的有勾；被挡住的注明阻塞者。
- **进行中那条的 `activeForm`**（缺省用 subject）就是整轮 spinner 的动词；完成任务
  时动词立即改变，因为它是按需读的而不是缓存。
- 回合结束时，如果所有任务都完成，**整张清单退场**：它不再出现在流式条里，也不会
  在下一轮复活；之后模型再建计划是一张新表，而不是旧完成行加一条新任务。完成状态
  在结束它的那一轮里仍然可见。
- 还有未完成的工作时，清单跨轮存活（“继续”语义）。
- `/clear`、`/resume`、回溯都会同步或清空清单。

## 测试对应

- 纯模型与文案：`crates/zeroth-state/src/tasks.rs` 的单元测试（创建、依赖、删除、
  原子校验、`activeForm` 取值、`tasklist` 的 `[blocked by …]`）。
- 适配层：`crates/zeroth-tools-tasks/src/lib.rs`。
- 历史与界面：`crates/zeroth-app/src/app/tests/tasks.rs`
  （`record_task_call_appends_the_record_and_installs_the_snapshot`、
  `a_resumed_or_rewound_finished_plan_stays_retired`、
  `task_verb_is_the_running_forms_label_while_a_task_is_in_progress`、
  `load_session_restores_the_last_records_snapshot`）。
- 端到端：`scripts/smoke/phases/069-tasks.sh`、`070-tasksdone.sh`。
