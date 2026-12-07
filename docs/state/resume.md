# 会话的保存、继续与占用

一个会话写在 `{sessions_dir}/{YYYY}/{MM}/{DD}/rollout-….jsonl`，一行一条记录。
这一页写三件事：`-c`/`-r` 怎么找到它、文件里有什么、以及**为什么同一时刻只能有
一个写者**。

## 找到它

- `-c`（`--continue`）：按**项目归属**挑最近更新的会话——优先 Git 项目指纹，
  其次项目名，最后精确 cwd。所以在一个子目录里 `-c` 找不到父目录里开的会话，
  这是刻意的：项目身份跟着仓库走，不跟着 cwd 走。
- `-r {id}`：按 id 找。id 是文件名里那段，`/resume` 列表也用它。
- 裸 `-r`：开 `/resume` 选择器，启动的第一屏就是它。

两者都在**终端启动之前**解析并读取文件：出错时是一行 stderr，而不是闪一下的 TUI
（`src/tui/startup.rs`）。

## 文件里有什么

| 行 | 内容 |
| --- | --- |
| `session_meta` | 会话 id、cwd、模型、时间戳——第一行，也是重写时的锚 |
| `message` | 用户/助手的消息 |
| `tool` | 一次工具调用与它的结果（含退出码） |
| `usage` | 上一次请求的用量（输入/输出/缓存） |
| `summary` | 回合摘要 |
| `checkpoint` | 工作树的快照（`docs/state/checkpoint.md`） |
| `model` | 模型选择（`docs/state/session-model.md`） |

写入是**追加**：一次回合的条目按顺序落盘，`/clear` 与回溯会整体重写（保留存活
的行）。文件末尾的半个行由下一次追加修补（前置一个换行），读的时候跳过。

## 只允许一个写者

两个进程同时往一个 rollout 追加，记录会交错，谁也拼不回完整对话。所以：

- 打开一个会话的写权时，recorder 在 rollout 旁边写一个 `{name}.open`，内容是
  **自己的 pid**；
- `-c` / `-r` 在启动前先看这个标记：pid 还活着 → 拒绝，并说明是哪个 pid；
  pid 已不在（上一个进程被强杀）→ 当作过期标记直接接管；
- 正常退出时 recorder 释放标记（`Drop`）。

实测（2026-12-07）：TUI 里开一个会话，同时 `-c` 会得到
`那个会话正被另一个进程打开着（pid …）`，而 rollout 停在 2 行——没有被交错。
把标记里的 pid 改成一个不存在的值，`-c` 又能继续，说明过期接管有效。

`/resume` 列表同样用 `SessionLease::occupied_by` 扫一遍：打开那一刻被别的进程写着的
条目带 `[in use]` 标签，宽屏预览窗格写明持有者的 pid。打开选择器才扫，是一次快照；
`Enter` 仍然以 `claim` 为准。选择器里选中这样的条目**不会**清掉当前对话：租约在
`load_session` 之前就被申请，被拒绝时只弹 toast，界面停在原处
（`src/tui/resume.rs`，测试 `a_session_held_elsewhere_is_marked_in_use`）。

多客户端共享一个会话属于 `docs/architecture/multi-client.md`，不是这里的锁能解决的。

## 继续之后

`-c` 不是"接上正在跑的那一轮"，而是**读一份快照**：那一轮如果是活的，它的进程
继续在写；这也是为什么要有上面的锁——不让第二个写者进来，而不是假装能加入它。

## 测试对应

- 标记的占用/过期/释放：`src/tui/lease.rs` 的单元测试；
- 解析与最近会话的挑选：`crates/zeroth-kernel/src/session.rs`、
  `src/tui/resume.rs`；
- 端到端：`scripts/smoke/phases/031-resume.sh`、`037-persist.sh`、`047-ckresume.sh`。
