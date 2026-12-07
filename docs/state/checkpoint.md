# 检查点：把代码也退回当时

回溯对话（Esc-Esc 到某条用户消息）和 `/resume` 不只需要倒转聊天记录，还要把**工作
目录**退回当时的样子。检查点就是按轮次给 cwd 拍的文件系统快照。默认关闭，按目录在
`/settings` 的 **Checkpoints** 项（或 `ZEROTH_CHECKPOINTS=1`）开启。实现：
`crates/zeroth-kernel/src/checkpoint.rs`（纯核心 + 存储）、`src/tui/turn.rs`
（何时拍、何时恢复）、`src/tui/conversation.rs`（状态）。

## 存什么、存在哪

- 一个检查点是 `(after, commit)`：`after` 是拍快照时历史的**项数**，`commit` 是
  隔离存储里的一个提交。
- 存储按工作目录为键：`{checkpoints_root}/{把 cwd 的非字母数字换成 -}`，里面是
  一个**自己的 git 对象库**（独立 `GIT_DIR`，绝不触碰用户的 `.git`、分支或索引）。
  同一目录的多次会话共用一个库，早先留下的检查点在后来 `/resume` 的会话里仍可恢复；
  别的目录记的检查点在这个库里不存在，恢复它安静地返回 `false`。
- `git add -A` 前写一份 `info/exclude` 兜底：`.git/`、`.zeroth/`、`.env`、`*.pem`、
  `*.key` 等永不进快照，恢复时的 `git clean` 也不会删它们。项目自己的 `.gitignore`
  照常生效。

## 两道闸：值不值得拍

对整个树做 `git add -A` 是 O(字节数)。修复前实测：235 MB 的目录首帧要多等 9.7 秒，
而在 `/tmp`、`~/.zeroth` 里启动会把首帧拖成几十秒。所以：

1. **范围闸**（`cwd_scope`）拒绝：文件系统根、家目录本身或其祖先、`/tmp` 等共享
   暂存目录、zeroth 自己的状态目录、伪文件系统，以及“把整棵用户树都拍进去”的
   任何方向。被拒绝时功能**明说**（首帧一行 toast 说明原因），不悄悄自禁——无声
   禁用正是当初定位不到启动卡顿的根源。
2. **预算闸**（`SnapshotBudget` + `probe`）：动手之前先估算文件数、字节与耗时，
   超过上限就跳过。存储的串行锁把启动快照与首轮快照排开，两次 `git` 不会撞车。

## 什么时候拍、什么时候恢复

- **启动**：会话开始、首帧之前一拍（对话长度 0），于是“回到最开始”有东西可回。
- **每轮结束**：回合的收尾分派里再拍一次，标在 `after = 当时历史项数`。
- **回溯到某条用户消息**（历史位置 `P`）：先把历史截到 `P`，取所有 `after ≤ P`
  中**最大**的快照恢复——用户发出那条消息时看到的状态；`after` 相同取后记录的。
  历史截断后，`after > 截断点` 的快照作废并从列表里抹掉，与 rollout 的重写同步。
- **`/resume`**：恢复最后一个快照，即保存的对话结束时的代码。
- 恢复在后台线程做，完成时把历史代数（epoch）与结果带回主循环；期间用户又回溯，
  过期的完成会被丢弃。恢复失败只 toast，不阻断对话。

快照失败同样安静：检查点从不是“回合能不能跑”的条件。

## 与其它功能的边界

- 检查点存的是**工作目录**，不是对话；对话由 rollout 保存（`docs/state/resume.md`）。
- 两套存储都在 `~/.zeroth` 下，可以被 `ZEROTH_CHECKPOINTS_DIR` 分别改到别处
  （冒烟套件正是这样把每次运行隔离开）。
- `git clean` 只清快照里记录过的路径，凭据文件被 exclude 保护。

## 测试对应

- 映射与闸门：`crates/zeroth-kernel/src/checkpoint.rs` 的单元测试（
  `restore_target` 的取大、截断清理、`cwd_scope` 的每一类拒绝、exclude 内容、
  预算）。
- 存储（真实的独立 `GIT_DIR`）：`tests/checkpoint_store.rs`
  （`restore_returns_the_working_directory_to_an_earlier_snapshot` 等）。
- 端到端：`scripts/smoke/phases/046-ckbacktrack.sh`、`047-ckresume.sh`、
  `049-ckhome.sh`、`071-ckscope.sh`。
