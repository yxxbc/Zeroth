# Rollout 文件：会话的磁盘格式

一段对话存成 `{sessions_dir}/{YYYY}/{MM}/{DD}/rollout-….jsonl`——一行一个 JSON 记录。
写入是**追加**：每个**完成**的 `HistoryItem` 落一行，流式增量从不落盘。`/resume`
选择器列这些文件，选中后读回。格式、读写与解析在
`crates/zeroth-kernel/src/session.rs`，文件边界在 `src/tui/recorder.rs`。

## 行形状

每行是 `{"type": …, "payload": …}`（serde 的 tag/content）。第一行永远是
`session_meta`：

```json
{"type":"session_meta","payload":{"id":"…","timestamp":"2026-12-07T…Z","cwd":"/…","model":"…","version":"0.0.0-dev","originator":""}}
```

之后的 `type`：

| type | payload | 读回时 |
| --- | --- | --- |
| `message` | 一条已完成的用户/助手消息（含图片占位与时间戳） | 进历史 |
| `tool` | 一次已解析的工具调用：名称、参数、结果、状态、耗时、退出码 | 进历史 |
| `summary` | 回合摘要（动词、耗时、token、仍运行的 shell 数） | 进历史 |
| `background` | 后台 shell 的完成通知 | 进历史 |
| `agent_group` | 一个已解析的子代理组 | 进历史 |
| `agent_notice` | 后台代理的完成通知 | 进历史 |
| `reasoning` | 一个结束的思考相位与它的思维链 | 进历史 |
| `task_call` | 一次任务工具调用与当时的完整清单快照 | 进历史 |
| `hook_note` | 钩子注入的对话文本 + 这次运行的报告 | 进历史 |
| `hook_report` | 只给了用户、没给模型文本的钩子单元格（独立类型，老版本会**跳过**而不是把空消息当 `hook_note` 重放） | 进历史 |
| `compaction` | `/compact` 标记（摘要、前后 token、auto、耗时） | `/resume` 后保持已压缩 |
| `checkpoint` | 一个检查点（`after` + 提交） | `parse_checkpoints` 读，历史跳过 |
| `model` | 会话自己的模型选择 | `parse_model` 读（最后一条为准） |
| `usage` | 一次模型请求的用量（输入含所有缓存读写、输出含推理）与它完成的**历史位置** | `parse_usage` 读，历史跳过 |
| `title` | 自动生成的短标题（后来者为准） | 选择器标题用，历史跳过 |

记录类型刻意用**自己的** serde 类型，应用类型保持无 serde 依赖。

## 向前兼容：跳过，不失败

解析时**畸形行与未知类型都跳过**，不报错（上游的向前兼容规则）：新版本写的记录
在旧版本里就是“不认识的一行”。于是在两种方向上都不会因为格式演进而毁掉一份会话。
唯一的解析失败是**第一行没有可用的 `session_meta`**（空文件或不是 rollout）。

## 半个行

进程在追加中途被杀，最后一行没有换行符。读的时候它不完整，**跳过**；recorder 在
下一次追加前先补一个换行（`torn` 标志由解析器带出），否则新记录会被粘在旧记录尾巴
上，形成一行永远解析不了的内容。

## 写入边界

- `SessionRecorder` 持有文件句柄、会话 id、当前历史代数与**租约**（`{name}.open`
  里是本进程 pid）。一个 rollout 只允许一个写者；`/clear` 与回溯是**整体重写**
  （保留存活的行），所以恢复和写入必须互斥。
- 每行在 `App::history` 增长时就写（完成即写，不等回合结束），进程崩溃最多丢掉
  正在流式的那一条。
- `/clear` 与回溯的重写与租约、检查点、模型的记账一起完成；`/resume` 读回后把
  记录追加到**同一个文件**（不是新文件），id 不变。

## 选择器要的三样

同一个文件开头/结尾给出：**首条用户消息的预览**（空白消息跳过）、**人话年龄**
（`relative_age`）、**最后一条 `title`**（若后台标题生成已经补上）。三者都在读完
文件头部的有限字节内得到（`RESUME_HEAD_LINES`/`RESUME_HEAD_BYTES`，标题另读尾部），
所以打开 `/resume` 不会为了列一个目录而读完整的会话。

## 测试对应

`crates/zeroth-kernel/src/session/tests.rs`：

- 解析健壮性：`malformed_and_unknown_lines_are_skipped_not_fatal`、
  `a_cell_that_gave_the_model_nothing_is_a_record_an_older_build_skips`、
  `an_unknown_summary_verb_falls_back_to_done`、
  `a_whitespace_only_user_message_is_skipped_for_the_preview`。
- 用量记录：`a_usage_line_records_one_requests_counts`、
  `usage_lines_sit_where_their_requests_finished`、
  `usage_reads_back_where_it_sits_and_history_ignores_it`、
  `a_usage_position_counts_only_the_items_history_keeps`、
  `a_usage_line_missing_a_count_reads_it_as_zero`。
- 端到端：`scripts/smoke/phases/037-persist.sh`、`031-resume.sh`、
  `047-ckresume.sh`；只允许一个写者的规则见 `docs/state/resume.md`。
