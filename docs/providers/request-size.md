# 请求体大小：那 10 秒不是模型慢

用户报告：每次回复完再发一句，要等大约 10 秒才有第一个字，怀疑是代码。查下来的
结论是**上传**，不是 provider 的 prefill，也不是缓存失效。

## 证据

1. **缓存是命中的。** 一个真实的 13 MB 会话（`~/.zeroth/sessions/…`）里最后十几条
   `usage` 记录：`input` 57–59 万 token，`cached` 57.4–58.7 万——命中率约 99%。
   所以"没用上 prompt caching"不是原因。
2. **每次请求都要把整份上下文重新上传。** Chat Completions 是无状态的：缓存只省
   模型侧的 prefill，**不省网络上行的字节**。同一个会话折叠前，派生上下文里的
   工具输出合计 **2.13 MB**，加上消息约 **2.15 MB**。
3. **2.15 MB 在 2 Mbit/s 的上行上就是 8.6 秒**；家用/办公宽带的实际上行常在
   1–3 Mbit/s，于是"大约 10 秒"完全对得上。第一字节要等整个请求体传完才会来。

## 为什么之前没被折叠掉

旧规则只折叠**单条超过 4 KiB**、且又老于最近 5 轮的输出。真实会话里 1100 多轮
工具调用，大多数是几百字节到 3 KiB 的小输出——**一条都不折**，于是它们加起来
变成两兆。规则是"挑大的"，而问题在"数量多"。

## 现在的做法：按轮次分层折叠

`crates/zeroth-kernel/src/agent.rs` 的 `prune_old_tool_results`，只作用于**本次请求
的视图**，历史与 rollout 原样不动：

| 距末尾的轮数 | 内容 |
| --- | --- |
| 0–5 | 原样（正在排查的东西，细节都在） |
| 6–20 | 头 512 字节 + 尾 256 字节，中间标出省略字节数 |
| 20 轮以前 | 只留开头 160 字节 |

按**距末尾的轮数**取样，而不是按体积挑：折叠集合必须随上下文增长**单调扩张**，
否则同一个老条目有时折、有时不折，前缀缓存每次都要重算。测试
`older_tool_outputs_are_folded_in_tiers_so_the_request_stays_small` 同时钉住分层和
单调性。

同一个会话上的模拟结果：

```text
rounds=1120  old_total=2,132,761  new_total=210,963  messages=16,586
request before ≈ 2.15 MB -> after ≈ 0.23 MB
```

即上传量约降到原来的 **1/9**，2 Mbit/s 上行下 8.6 s → 0.9 s。

## 自己量一下

```sh
ZEROTH_TIMING=1 zeroth        # 写 <tmp>/zeroth-timing.log
ZEROTH_TIMING=/tmp/t.log zeroth
```

每个回合开始时多两行：

```text
2026-12-08T… request.messages: 1180
2026-12-08T… request.context-bytes: 231,004
```

`request.context-bytes` 就是这一回合要上传的正文大小（图片附件另计）。它应当随
会话增长而变缓；如果它重新长到兆级，说明折叠没生效或者这一轮真读了几兆东西。

## 还能再小的地方（未做）

- **图片附件**：每张按 `data:` URL 内联，一张 1080p 截图的 base64 就有几 MB。多次
  粘贴的会话里这可能比文本还大。做法应当是"同一张图只发一次"（按内容哈希去重），
  而不是每回合重发。
- **provider 侧会话状态**：OpenAI Responses 的 `previous_response_id` 之类可以
  **不重发历史**，那才是根治。要走这条路，上下文派生、回溯、`/compact` 都要跟着
  改，代价不小，先记在这里。
- **压缩阈值**：`auto_compact` 目前是窗口的 90%。上下文在 50%–90% 之间的长会话
  上传量已经很大；降到 70% 能更早把体积压回去，但会牺牲一点历史。

## 测试对应

- 分层与单调性：`crates/zeroth-kernel/src/agent/tests.rs`
  （`older_tool_outputs_are_folded_in_tiers_so_the_request_stays_small`）。
- 旧的"只折大输出"规则：同文件
  （`prune_old_tool_results_folds_only_older_large_outputs`）。
- 请求大小探针：`src/tui/timing.rs` 的 `note`，调用点在 `src/tui/turn.rs` 的
  `launch_user_turn`。
