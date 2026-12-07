# Headless：`zeroth -p`

`-p` / `--print` 让同一个会话**没有屏幕**地跑一次：同一个 bootstrap、同样的回合
启动、同样的流折叠、通知结算与后续回合，只是 viewport 不画任何东西、也没有按键
读取器。被替换的只是事件循环的终端那一半——`src/tui/headless.rs` 在回复、后台、
子代理通道与进程信号上 select，把会话**定案**的东西交给
`src/headless.rs` 的 `Reporter`，由它决定写出的每一行。

## 输入：提示词

三处可以给：

- 位置参数 `zeroth -p "…"`；
- stdin（管道或重定向）；
- 两者都给：参数在前，stdin 作为附注（`<stdin>…</stdin>` 包裹）拼在后面。

规则按 stdin 的**类型**（终端的描述符元数据区分：终端 / 普通文件 / 管道 / 其它可能
永不结束的流）：

| stdin 是 | 行为 |
| --- | --- |
| 终端 | 不读——提示词只来自参数 |
| 普通文件 | 读到结尾 |
| 管道 | 读到写端关闭 |
| 其它流 | 只有**在旁边已有提示词**时、且在 `STDIN_WAIT` 内可读，才读一小段；否则警告“stdin 一直没说话”并继续 |

所以一个从不关闭管道的父进程拖不住运行。两者都空 → 用法错误（人类可读的一句话，
stderr，退出码 2）。非法 UTF-8 换成替换字符并报告。

**没有可用模型时直接报错，不退回离线演示**：CI 任务拿着罐头回复“成功”是配置错误能
造成的最坏结果。

## 输出：三种格式

`--output-format text|json|stream-json`（缺省 `text`）：

- **text**：stdout 只有答案本身；stderr 只在出问题或需要留意时说话。
- **json**：一次运行结束时把结果对象写到 stdout（`subtype`、`is_error`、`result`、
  `error`、`session_id`、`model`、用量与耗时），脚本用 `jq .result` 取。
- **stream-json**：逐条 JSONL 事件——`session.started`、`item.started`（工具调用
  开始）、`item.completed`（定案的历史条目）、`result`。

`--verbose` 把每一步写到 stderr（工具标题、重试、断网、警告）；不开时 stderr 安静。
应用自己的警告一律前缀 `zeroth: `，与结果输出分开。

## 什么时候结束、退出码

运行在**自己**判断结束：没有回合在飞、队列为空、没有子代理还在跑——然后停掉仍在跑
的后台命令，按这次运行挣到的状态退出：

| 退出码 | 含义 |
| --- | --- |
| 0 | 成功 |
| 1 | 失败（模型报错、回合失败、答案被截断等） |
| 2 | 用法错误（没有提示词、参数不合法） |
| 130 / 143 | SIGINT / SIGTERM |

**信号是处理过的，不是挨打的**：shell 活在自己的会话里，按 SIGINT 默认动作死掉会
留下孤儿进程。收到信号时按 TUI 的方式关闭（停后台、结束子代理、写一条中断的
结果），然后退出。

## 与 TUI 共用的一切

- 权限模式（`--permission-mode`，只对本运行生效、**不持久化**）、钩子、机密、
  技能、子代理、`--max-turns` 预算、自动压缩，全部走同一条路径。
- `--max-turns` 只数 **lead 的模型回复**：子代理与压缩的请求不花它。
- 会话照常写 rollout，`-p` 之后 `-c`/`-r` 可以接上。
- `--jobs` / `--concurrency` / `--out-dir` 让一个进程跑一批独立会话
  （`docs/cli/batch.md`）。

## 测试对应

- 提示词输入：`src/headless.rs` 的单元测试
  （`a_terminal_is_untouched_unless_dash_asks`、`a_file_is_always_read_to_its_end`、
  `a_pipe_is_read_until_the_writer_finishes`、
  `a_stream_beside_a_prompt_is_read_only_while_it_stays_active`、
  `bad_bytes_become_replacement_chars_and_are_reported`、
  `the_argument_alone_seeds_the_prompt`、`piped_text_beside_an_argument_is_tagged`、
  `piped_text_without_an_argument_is_the_prompt`）。
- 格式标签：`all_formats_round_trip_through_their_labels`、
  `format_labels_are_read_exactly`。
- 报告形状与退出码：同文件的 `Reporter` 测试；端到端 `tests/headless.rs`。
- CLI 语法与帮助页：`tests/cli_help.rs`。
