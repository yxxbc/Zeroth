# 后台 shell：跑得比一轮对话更久

一条命令被推到后台之后，它有自己的进程、自己的输出、自己的寿命——长过一轮对话，
长过 `/clear`，长过后端重建。这一页写它怎么活下来、模型怎么用它、用户怎么看见它。

实现：`crates/zeroth-runtime/src/background.rs`（进程与事件）、
`crates/zeroth-app/src/app/background.rs`（纯状态与键位）、
`crates/zeroth-ui/src/ui/background_view.rs`（↓ 管理器）。

## 两条路

| 路径 | 由谁启动 | 有终端吗 | 上限 |
| --- | --- | --- | --- |
| `run_in_background` / Ctrl+B | 模型工具、`!` 命令 | 没有，管道 | 无硬上限 |
| TTY 会话（`bash_session`） | 模型工具 | 有，伪终端 | `MAX_TTY_SESSIONS = 16` |

超出 16 个 TTY 会话时，启动请求被**拒绝并列出正在运行的会话**——不是让被遗忘的
REPL 无限堆积。

## 寿命：为什么事件走独立通道

后台 shell 的事件（`BgEvent`）走自己的 tokio channel，而不是回复 channel：

- 回复 channel 每次中断、每次 `/clear`、每次后端重建都会换掉；
- 后台 shell 的寿命超过这些更替，所以它的事件必须活过它们。

事件循环里是一个专门的 `select!` 分支在处理它们。

## 事件

| 事件 | 何时 | 携带什么 |
| --- | --- | --- |
| `Started` | 启动或 Ctrl+B 接管 | id、命令、`description`、是否模型发起、以及启动它的子代理 |
| `Output` | 有已完成的行 | 按终端折叠过的行（`\r` 进度条只以完成状态到达一次，不带转义） |
| `Screen` | TTY 会话的当前屏幕 | **整屏**，不是增量；输出流动时最多每 100 ms 一次 |
| `Exited` | 子进程退出 | 退出码（被信号杀死时为 `None`）、是否本注册表 `kill` 的、模型是否已观察到 |
| `Waiting` | 无人等待的 TTY 会话停在提示符处要输入 | 只在安静一段时间后发一次，模型看过才会再发 |

## 输出去哪

1. **会话的 `tasks` 目录**：每个 shell 一个 `{id}.output`，所以**模型可以在运行中
   `read` 中间输出**，不必等它结束。路径由
   `zeroth_fs::scratchpad::tasks_dir` 决定（`{temp}/zeroth-{uid}/{session}/tasks/`）。
2. **界面**：折叠过的行流进单元格。
3. **管理器**：TTY 会话另有一份整屏快照。

## 模型的四个工具

**它们会自己出现。** 这四个是延迟工具，初始请求里没有；一旦某次 `bash` 把命令留在了
运行中（`ToolOutcome.session`）或要求了后台启动（`background`），agent 循环就把它们
提升进下一请求的工具表。没有这一步，模型读到的提示写着"用 bashwait"，而它手里的
工具表里根本没有这个名字——实测的下一个动作就是 `bash "sleep 20"` 硬等。
（`promote_session_companions`，`crates/zeroth-kernel/src/backend.rs`。）

纯 `sleep N` 会被**拒绝**：它花掉一整个工具回合却什么也问不到，而且多个会话在跑时
它连在等谁都说不清。拒绝文本会列出运行中的会话 id，指明 `bashwait`。包在真实工作
里的 sleep（`sleep 2 && curl …`）不受影响。

配套工具是延迟加载的（`tool_search` 之后才出现），因为大部分回合用不到：

| 工具 | 作用 |
| --- | --- |
| `bashsend` | 往还在运行的会话里写输入（正文，或 `<Enter>` 这样的键名） |
| `bashwait` | 等它（输出、退出、静止） |
| `bashkill` | 停它 |
| `bashlist` | 列出在跑的 |

## 谁被通知，以及为什么

- **模型发起的** shell 退出后会自动开一个后续回合，把结果告诉模型——否则模型
  发起的任务等于丢进黑洞。
- **子代理发起的** shell：完成通知送回**那个子代理**的运行循环（`BgOrigin` 的
  `agent_id`），管理器的 `From:` 与通知单元格的 `· from the {type} agent` 用它的
  类型标签。
- **已经被观察到的退出**不再欠通知（`Exited` 的 `observed`），所以 `bashwait`
  报过之后不会再重复一遍。

## 用户看到的

- 单元格收敛成固定一行：`⎿ Running in the background (↓ to manage)`。
- 全屏下，计数在 **session bar**（`● main · 1 shell`），不在 footer 里
  （`docs/ui/redesign.md` §1.11）。↓ 点亮那个计数，Enter 打开管理器。
- 管理器：列表页（`Background`／`N active shell(s)`／`(running)`／键位提示）→
  详情页（`Shell details`、`Status:`、`Runtime:`、输出框）。
- `x` 停止：提交一条红色 `was stopped by the user` 通知；最后一个 shell 停掉时
  管理器自己退出，回到输入框，而不是留在空列表上。
- 没有 agent 条时，`N shells` 只在有后台任务时出现——底部常驻预算只有三行
  （§1.11）。

## `!` 命令与 Ctrl+B

`!` 开始一条 shell 命令；Ctrl+B 把它推到后台（也就是被注册表**收养**）。提示
（`(ctrl+b to run in background)`）故意迟几秒出现，这样一条立刻结束的命令不会闪一下
提示。

## 测试对应

- 注册表本身（启动、收养、信号、kill、事件顺序、输出折叠）：`crates/zeroth-runtime/src/background/tests.rs`；
- 纯状态与键位：`crates/zeroth-app/src/app/tests/background.rs`、`tests/keys.rs`；
- 端到端：`scripts/smoke/phases/042-background.sh`、`043-bgkill.sh`、`105-bgflow.sh`。
