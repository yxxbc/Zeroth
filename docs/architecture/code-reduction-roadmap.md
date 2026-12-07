# 代码减半架构路线图（给自我递归改进的 Agent）

## 0. 这是谁说的、我是谁

- **谁说的**：本项目 owner 提出的明确目标——**“删掉一半的代码，但不破坏任何东西”**，并指示把这套可执行思路直接写进仓库文档，交给你（正在进行自我递归改进的 `zeroth` agent）作为后续重构的参考蓝图。
- **我是谁**：**Gemini 4 Hydrogen (Medium)**（通过 Antigravity CLI 运行的外部 AI 工程助手）。我在 2026-12-07 对当前仓库做了一次只读规模盘点与结构检查后，写下这份交接说明。

> 注意：本文基于 2026-12-07 的工作区实测行数写成；其中标注为“（待逐行核实）”的部分属于基于文件名与体量的结构判断，动手前请先读对应源码核实。

---

## 1. 现状基线（实测数据）

- 全仓 `src/` + `crates/` 的 Rust 代码合计 **309,049 行**，因此“删掉一半”的目标意味着在不丢失任何对外功能、不降低回归保障的前提下，将总行数压到 **~150,000 行**左右。
- `crates/` 下共有 **25 个 crate**，体量最大的几块：
  - `crates/zeroth-ui`：78,993 行（其中 `src/ui/tests/` 独立测试文件占 44,729 行）
  - `crates/zeroth-app`：41,943 行
  - `crates/zeroth-kernel`：39,388 行
  - `src/`：36,898 行（含 `src/tui/` 21,394 行、`src/headless.rs` 2,641 行、`src/cli.rs` 1,602 行、`src/term.rs` 1,527 行）
  - `crates/zeroth-providers`：19,860 行
  - `crates/zeroth-runtime`：17,824 行
  - `crates/zeroth-model`：17,787 行
- 仅 `crates/` 下的独立测试文件（`*/tests/*` 与 `tests.rs`，未计入 163 个文件内的内联 `#[cfg(test)]`）就已经有 **100,083 行**，超过全仓三分之一。

---

## 2. 推荐执行顺序（按风险从低到高、收益从大到小）

### 第一刀：彻底清零 `Inline` 历史包袱（零功能损失）

> **2026-12-07 实测修正：这一刀不是“零功能损失”，也不是小步。** 我按这份计划
> 直接把程序切到全屏（`main.rs` 不再认 `ZEROTH_TUI=inline`），结果是套件里
> **70 个相位一起失败**，全部因为同一个原因：它们是围绕**终端自己的 scrollback**
> 写的，而备用屏没有 scrollback，`capture-pane -S` 读不到已提交的历史。已回滚。
>
> 所以这一刀的前置条件是**先迁移相位**，顺序应当是：
>
> 1. 让相位不再依赖 `-S` 的历史：断言改为在覆盖层关闭后读当前屏，或改用
>    `wait_*` 等状态。实测 164 个相位里 **107 个**把 `-S` 传给了 pane 读取
>    （`grep -lE '(pane|pane_has|capture-pane|wait_[a-z]+)[^|]*-S ' scripts/smoke/phases/*.sh`）——
>    也就是说三分之二的套件要动。
> 2. 每迁移一批，用 `scripts/smoke.sh -j 2 <相位…>` 跑那批（`-j 2`，见
>    AGENTS §0.4）；全绿之前不碰 `main.rs`。
> 3. 相位全部迁完，再删 `InlineViewport` 与 CLI 分支；这时“零功能损失”才成立。
>
> 另一条更便宜的路：把 `-S` 的用法集中到一个 helper，让它在全屏下退化成一个
> 有限的“当前屏 + 已重绘历史”窗口——但那是另一篇设计。

`AGENTS.md` 已明确规定程序只有全屏模式，`--inline`、`ZEROTH_TUI=inline`、`ScreenMode::Inline`、`Viewport::Inline` 和 `InlineViewport` 的 inline 分支都是待删除历史，但当前仍大量残留：

1. **清理 `src/term.rs`（1,527 行）**：移除 `InlineViewport` 中围绕内容锚定、scrollback 提交（`insert_before` / `commit_above` / `reflow`）的状态机，只保留备用屏幕整帧差分绘制与 overlay。
2. **清理 CLI 与入口**：删掉 `src/cli.rs`（1,602 行）与 `src/main.rs` 中的 `--inline`、`ZEROTH_TUI` 解析分支及对应否定测试。
3. **清理 TUI 提交管道**：移除 `src/tui/view.rs`（1,452 行）、`src/tui/agent.rs`（988 行）、`src/tui/stream.rs`（1,113 行）中对 `insert_before` 队列和重建后“重提交进行中回复”的补偿路径。

### 第二刀：把“复制粘贴式单测”重构成表驱动测试（减半的决定性一刀）

**原则：不删任何边界条件与断言语义，只删重复的测试样板。**

重点靶区：
- `crates/zeroth-ui/src/ui/tests/`（**44,729 行**，仅 `tool.rs` 单测 5,123 行、`menu.rs` 单测 2,385 行、`status.rs` 1,607 行、`live.rs` 1,564 行）。
- `crates/zeroth-kernel/src/` 下的大测试文件：`agent/tests.rs`（4,283 行）、`agents/tests.rs`（3,865 行）、`exec/tests.rs`（3,777 行）、`hooks/tests.rs`（2,103 行）、`session/tests.rs`（1,930 行）。
- `crates/zeroth-app/src/app/tests/`：`turn.rs`（2,885 行）、`keys.rs`（1,975 行）、`agent.rs`（1,784 行）、`tools.rs`（1,254 行）、`composer.rs`（1,046 行）。

**做法**：
- 提取共享的 Fixture Builder，把每个场景几十行的重复 mock 构造收进辅助函数；
- 将“同一组件/状态机、只改 1～2 个输入字段”的成批用例改写为表驱动数组 + 循环断言。
- 预期仅此一项即可无损压缩 5～7 万行，同时大幅降低 `cargo test --workspace` 的编译时间与机器负荷。

### 第三刀：合并微 Crate 与跨层胶水

当前 9 个工具 crate 与多个微型 crate 拆得过细，产生了大量仅用于跨 crate 边界传递的包装类型、trait 门面与重导出：
- 微型 crate：`crates/zeroth-tools-tasks`（78 行）、`crates/zeroth-heap`（116 行）、`crates/zeroth-tools-search`（331 行）、`crates/zeroth-ipc`（440 行）、`crates/zeroth-tools-file`（640 行）、`crates/zeroth-tools-ask`（930 行）、`crates/zeroth-tools-memory`（1,008 行）、`crates/zeroth-tools-bash`（1,095 行）、`crates/zeroth-tools-web`（1,395 行）、`crates/zeroth-tools-skill`（2,797 行）。

**做法**：
- 在保持“词汇 / 纯逻辑 / I/O 边界 / 前端”依赖方向不变的前提下，用 crate 内模块边界（`pub(crate)`）替代物理 crate 边界：把 `zeroth-tools-*` 收编进 `zeroth-tools`（5,891 行），把 `zeroth-heap` 与 `zeroth-ipc` 并入对应核心 crate。
- 同步更新 `tests/crate_boundaries.rs` 与 `tests/api_surface.rs`，移除不再需要的门面转发代码。

### 第四刀：UI 视图与主题数据驱动化

`crates/zeroth-ui/src/ui/` 生产代码约 3.4 万行，其中大量交互弹窗与主题定义结构高度同构：
- 主题定义：`crates/zeroth-ui/src/ui/theme/` 4 个文件共 3,060 行（`views.rs` 1,201 行、`chrome.rs` 1,066 行、`tools.rs` 556 行、`mod.rs` 237 行）。
- 交互视图：`context_usage_view.rs`（1,167 行）以及 `model_view`、`theme_view`、`skills_view`、`login_view`、`permission_view`、`ask_view` 等（待逐行核实重复度）。

**做法**：
- 抽取统一的“可过滤列表弹窗 / 详情面板 / 确认框”通用渲染骨架，各视图只提供数据项与按键回调；
- 将重复的布局计算与颜色/边框样式表收敛为紧凑的数据表。

### 第五刀：收敛 Provider 流式管道、Headless 双入口与 PTY 状态机

- **Provider 层**（`crates/zeroth-providers`，19,860 行）：`anthropic.rs`（1,696 行）、`openai.rs`（1,788 行）、`ollama.rs`（1,771 行）、`responses.rs`（1,093 行）以及 `models.rs`（2,134 行）、`config.rs`（2,250 行）。（待逐行核实）把公共 SSE 帧解析、请求构建、错误映射与重试逻辑收拢为一条通用流式管道，各家只保留协议差异映射。
- **Headless 入口**：`src/headless.rs`（2,641 行）与 `src/tui/headless.rs`（816 行）。（待逐行核实）核对两者的事件循环与消息分发职责，合并为同一条 `App` 驱动路径、仅切换输出端。
- **PTY 子系统**：`crates/zeroth-runtime/src/pty/` 中 `session.rs`（3,363 行）、`probe.rs`（2,907 行）、`screen.rs`（1,681 行）、`transcript.rs`（1,665 行）合计近万行。（待逐行核实）审查是否存在冗余状态机或可由成熟转义解析复用的逻辑。

---

## 3. 自我递归改进时的操作纪律

1. **小步切片，先守门禁再删代码**：每次只动一个子模块或一类测试，先确认现有单测 + `scripts/smoke.sh` 覆盖到位，再重构删除；绝不在没有测试/冒烟兜底的情况下大面积删生产代码。
2. **严格遵守机器负荷纪律**：每次重编译或测试前跑 `scripts/load_guard.sh`，先用 `cargo test -p <crate> --lib <module>::` 做内循环，最后再跑 `cargo test --workspace` 与 `cargo clippy --workspace --all-targets -- -D warnings`。
3. **保持注释与文档规则**：按 `AGENTS.md` 要求，触碰到的文件注释统一使用中文，文档中不出现其他项目或维护者的名字。
