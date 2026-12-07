# `/cd`：换掉这个会话的工具工作目录

`/cd <path>` 把会话的**工作目录**移到别处——此后每个工具（shell、读、写、搜索、
检查点、scratchpad）都在新位置工作。它不改会话的“项目身份”（横幅、侧栏、`/resume`
的归属仍按启动时的项目），只改工具脚站的地方。实现：
`src/tui/actions.rs` 的 `change_directory`、`crates/zeroth-fs/src/workdir.rs` 的
`WorkDir`。

## 路径怎么读

- `~` / `~/x` 按家目录展开；没有家目录时保持相对路径；
- 绝对路径即它自己，相对路径**接在当前工作目录**后面（不是进程 cwd）；
- 之后必须 `canonicalize` 成功且是目录：`..`、符号链接、尾部斜杠都落到一个真实
  路径上，否则 footer 显示的位置与工具实际所在会分歧；
- 目标不是目录 → `not a directory`；不存在/无权限 → `cannot move to …: {原因}`；
  两者都是红色 toast，工作目录不变。

## 什么时候能改

**回合进行中拒绝**（`/cd is disabled while a task is in progress`）：工具正在跑，
换掉脚下地板会让同一回合前后两半看到不同目录。与 `/resume` 同一条规则。

## 一次移动改哪些东西

`/cd` 不是只改一个字符串，它要同时修好所有**缓存的**“我在哪”：

1. **`WorkDir` 句柄**：一个 `Arc<Mutex<PathBuf>>`，所有工具在调用时读取——共享
   句柄因此天然是“现在”的目录，不需要逐个重传。
2. **图片解析**：相对图片路径按新目录解析。
3. **系统提示词**：环境块里写着 cwd，启动时组合；这里重新组合并重建后端，使
   **下一个请求**就说明工具现在运行的位置，而不只是 footer。
4. **项目记忆**：`repo/src` 与 `repo` 读同一个记忆文件，`~/scratch` 只读用户级
   那个——重新加载，Ctrl+D 与下一回合的估算立刻按新作用域算。
5. **footer 的路径**与对话里每个 `file://` 链接的解析基准；横幅与侧栏保留项目
   路径（它们命名的是**会话**，不是工具）。
6. **git 分支与脏标记**：从新目录读。
7. **路径显示规则**（`PathDisplay`）：新目录下的绝对路径显示成相对路径。
8. **重绘**：全屏尾部的缓存作废。

**提示缓存不受影响**：亲和键按进程而不是按目录，对话本身也没变，所以移动不损失
缓存命中。

## 相关但不同

- `bash` 命令里的 `cd` 只活在那次调用里（每次调用在自己的会话/工作目录里启动，
  基准就是 `WorkDir`），不会改会话。
- 启动时用 `--cd`/在哪个目录启动，决定的是**项目身份**与初始 `WorkDir`；
  `/cd` 之后 `-c` 仍按项目归属找会话。
- 检查点也跟随 `WorkDir`：在新目录里拍快照，而不是原地（`docs/state/checkpoint.md`）。

## 测试对应

- 路径读法：`crates/zeroth-fs/src/workdir.rs`
  （`an_absolute_path_is_itself_and_a_relative_one_joins_the_current_dir`、
  `a_tilde_expands_against_home_and_without_one_stays_relative`、
  `every_clone_sees_the_move`）。
- 命令路由：`crates/zeroth-app/src/app/tests/commands.rs`
  （`cd_is_a_listed_command_that_asks_for_a_path`、
  `cd_with_a_path_hands_the_loop_the_argument`、
  `cd_is_refused_mid_turn_like_resume`）。
- 端到端：`scripts/smoke/phases/165-change-directory.sh`（footer 与工具路径）、
  `109-perdir.sh`（移动后的按目录状态）。
