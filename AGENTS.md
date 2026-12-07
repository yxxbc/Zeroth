# AGENTS.md

**本文件规定：做什么、跑什么、什么算完成。** `CLAUDE.md` 是架构地图；冲突时以本文件为准。

## 0. 两条铁律

### 0.1 注释全中文

- 每个源文件开头必须有中文注释（`//!` 或文件头），第一句说清职责。
- 仓库内所有注释必须是中文：`//`、`///`、`//!`、`/* */`。改动一个文件时，本次触碰范围内的注释一并翻成中文，不接受中英混排。
- 标识符、类型名、日志、协议字段、提交信息、用户可见文案仍用英文；整句引用外部原文放引号。
- 注释写“为什么”和“约束”，不写代码已经说清的事。

### 0.2 程序只有全屏模式

- 交互界面只有全屏：备用屏幕、整帧绘制。`-p` 是无屏运行，不是第二种界面。
- 不读 `ZEROTH_TUI`，不加 `--inline` 一类开关，不用 `set_fullscreen(bool)` 分第二套布局。
- `--inline`、`ZEROTH_TUI=inline`、`ScreenMode::Inline`、`term::Viewport::Inline` 和 `InlineViewport` 的 inline 分支都是**待删除历史**：碰到就删，不修、不扩展、不在新测试里使用。`--fullscreen` 最终也删。
- 布局、滚动、光标都按“整帧 + 自己的滚动窗口”来想；不引入 content-anchored viewport、scrollback commit、purge-rebuild。
- `InlineViewport` 最终改名 `Terminal`/`Screen`；`term.rs` 只负责“备用屏幕 + 差分整帧 + 覆盖层”。

> 一个二进制，一种界面。任何“再加一个模式”的提案默认拒绝。

### 0.3 公开展示仓库与发布边界

- **公开库含源码**：`main` 就是工作树本身，`src/`、`crates/`、`docs/` 一并公开。曾经“只公开 README/assets”的做法已经废弃——一个看不到代码的仓库，在“你是不是抄的”这件事上只能靠嘴说；看得到代码，别人可以自己量。
- **可核验的独立性**：`LICENSE` 只写 `Copyright 2026 BlackCat`；`THIRD_PARTY.md` 只记真正随仓库再分发的第三方作品（字体、品牌图标、移植的技能），每条给出许可证全文的位置。仓库里不放 `NOTICE`。
- **不点名**：文档、注释、提交信息、README 里不出现其他项目或其他维护者的名字——不论是褒是贬。别人的表达不该在这个仓库里，我们的话也不必花在评价别人上。`scripts/decoupling_audit.py <上游> --全部` 是这件事的度量工具，不是宣传工具。
- **发布流程**：本地编译 `dist` / `release` 后通过 `gh release` 或受控工作流上传产物。

### 0.4 机器的负荷纪律：什么时候停，什么时候继续

重活指：`cargo build`/`cargo test`（一次跑满所有核）、`scripts/smoke.sh`（除了
编译，还要开 tmux 与被驱动的进程）、以及“一批一批不停跑”的循环。

**为什么有这一条。** 持续满载本身不损坏机器——芯片到温度上限会自己降频，这是
设计好的保护。真正的代价在两头：一是长期把风扇、供电和温度压在顶格附近，散热
硅脂、风扇轴承、电池这些机械/化学部件的老化会加速，机器寿命的余量是一点点被
吃掉的；二是降频之后，你测到的耗时、超时、偶发失败都不再可信，冒烟套件的计时
断言会开始无缘无故地红。所以规矩不是“别跑”，是**跑一段、等机器凉下来、再跑**。

**判据**（`scripts/load_guard.sh` 实现，默认值可用环境变量覆盖）：

| 信号 | 阈值 | 含义 |
| --- | --- | --- |
| 每核 1 分钟负载平均值（负载 ÷ 核数） | > 0.75 | 满载：**停** |
| 同上 | 0.5–0.75 | 偏忙：放行，但**不许再并行加活** |
| 同上 | < 0.35 | 凉下来了：**继续** |
| `pmset -g therm` 的 `CPU_Speed_Limit` | < 100 | 系统已在降频自保：**停**，与负载数字无关 |
| `kern.memorystatus_vm_pressure_level` | ≥ 2 | 内存压力警告：**停**（1 正常，4 危急）。此时整编会触发换页，冒烟相位的计时断言会假红 |

**什么时候停**：每核负载 > 0.75，或已降频，或内存压力 ≥ 2，或本次重活已经连着
跑了 30 分钟。
停的方式是**等**，不是收工——`scripts/load_guard.sh` 每 10 秒重测一次，负载降到
0.35 以下、内存压力回到 1 就返回 0 继续。等不到（默认预算 30 分钟）就如实报失败，由调用方决定
报错还是跳过；不要用一个 `sleep` 假装等过。

**什么时候继续**：`scripts/load_guard.sh` 返回 0 之后；且一次只开一份重活
（`cargo test` 与 `smoke.sh` 不同时跑）。一份活跑完先 `scripts/load_guard.sh --check`
看一眼，忙就先做不需要编译的事（读代码、改文档、跑 `scripts/decoupling_audit.py`）。

**并行的上限**：批量子代理一台上最多同时两份在做重活；`cargo test` 用默认线程，
`scripts/smoke.sh -j 2` 起步——`-j 8` 在 8 核机器上会把负载顶到 4 以上。

用法：

```bash
scripts/load_guard.sh --check           # 现在能开吗（不等）
scripts/load_guard.sh                   # 等到能开（默认最多 30 分钟）
scripts/load_guard.sh --budget 1800     # 同上，显式给预算
ZEROTH_LOAD_MAX=0.6 scripts/load_guard.sh   # 临时收紧
```

`scripts/smoke.sh` 自己在开工前调一次 `load_guard.sh --budget 600`（CI 上跳过，
`ZEROTH_NO_LOAD_GUARD=1` 可手动关闭）；`cargo test` 没有这一层，由调用者负责。

**改完代码要验证时**：先 `load_guard.sh`，再跑 `cargo test -p <crate>`，再
`smoke.sh -j 2 <phase>`；三者之间各留一次 `--check`。

**搜索结果的大小也是要量的**。`grep`/`glob` 优先走 `rg`（PATH 里有就用），
没有则回退到原生 walker；两条路都必须遵守：逐行裁到 300 字符、遵守
`.gitignore`、跳过 `target/node_modules/.venv/__pycache__`。实测（本仓库）：
`tool_search` 走 rg 是 15 行 / 1.8 KB，旧的原生路径是 100 行 / 482 KB——后者
会被四条 20 KB 的 minified JSON 行吃光预算，真命中被挤掉。

**Linux 专属代码**（`#[cfg(target_os = "linux")]`，绝大部分是 pty）在 mac 上
`cargo clippy` 根本看不到。改完那类文件补一次：

```bash
cargo clippy -p <crate> --all-targets --target x86_64-unknown-linux-gnu -- -D warnings
```

否则 CI 的 `-D warnings` 会替你发现——一次一轮。

## 1. 开工前

1. 读 `CLAUDE.md` 的模块地图，再读本文件。
2. 读目标文件开头的模块文档；它比 `CLAUDE.md` 更接近事实。
3. 跑 `scripts/preflight.sh --smoke`。
4. 非平凡功能：先探索、给 2–3 个方案、和 owner 定稿，再写代码；行为变了同步更新 `docs/`。

**本机注意：** `cargo` 可能不在非登录 shell 的 PATH 里，先
`export PATH="$HOME/.cargo/bin:/opt/homebrew/bin:/opt/homebrew/opt/util-linux/bin:$PATH"`。
`target/` 是指向 mbx 缓存的符号链接，永远不要 `rm -rf target`；坏了用 `cargo clean -p zeroth`。`mbx` 只是缓存包装器。

### 1.1 冒烟套件的五个坑（都踩过）

写或改 `scripts/smoke/phases/*.sh` 之前先看这几条，它们都表现为"偶发失败"，
而根因是脚本自己：

1. **`status` 是 lib.sh 的变量。** 冒烟允许相位 `status=1` 来失败本次运行，
   `smoke_finish` 拿它和 0 比较。用 `status="$(pane …)"` 之类捕获会把一个文本
   塞进去，于是运行时冒 `integer expected`——而且只在文本非空时炸。
2. **`pane_has` 的 capture 选项后面必须跟 `--`。** `pane_has "$s" -S -40 -F x`
   会把 `-S -40` 当成 grep 的参数。**这时候两台机器行为相反，最要命**：
   - Linux 的 GNU grep 拒绝 `-S`（`invalid option -- 'S'`，退出 2），断言静默
     变成"没有匹配"；
   - macOS 的 BSD grep 2.6.0 **静默忽略未知选项**——`grep -Z` 也照样跑——而
     `-40` 被当成"上下文 40 行"，于是本地一切正常。

   所以这类 bug 只会在 CI 里出现，本地复现不了。`lib.sh` 现在不依赖 grep 的
   报错，自己拒绝 `-S`：这是平台无关的那道闸。

   顺带一个同类陷阱：`-S` 在 **ripgrep** 里是 `--smart-case`，不是错误。同一个
   flag 在三个工具里三种含义（报错 / 忽略 / 有语义），所以 grep 选项只写在
   `--` 之后。
3. **等待用 `wait_*`，不要 `sleep`。** 首帧、选择器、回合结束都有对应 helper；
   固定 `sleep` 在 CI runner 上一定太短。`SMOKE_STARTUP_WAIT`（默认 30s）是
   `launch` 等的首帧上限，不是延迟。
4. **套件现在跑在 inline 上，这是刻意的。** 程序默认是全屏（AGENTS §0.2），
   但本节这套 164 个相位是围绕 inline 的终端 scrollback 写的：`capture-pane -S`
   能读到已提交的历史。全屏模式下没有终端 scrollback（备用屏），同一批断言会
   大面积失败——那是"删掉 inline"这一刀要连带迁移的工作，不是 flaky。在迁移
   完成前，`CFG_ENV` 保留 `ZEROTH_TUI=inline`，别单独删它。
5. **`launch -c` 的 cwd 决定路径怎么显示。** 断言 footer 尾部（`· N shells`、
   上下文条）的相位必须跑在 `work_dir` 里，否则深路径会把那一段挤出 40 列。

### 1.2 文档引用是债，不是装饰

代码注释里写着 `docs/tools/hooks.md` 这类路径，而 `§1` 让每个新会话先读它。
**目前 151 个被引用的文档不存在**——这就是同一个行为被反复重新发现的原因。

```bash
scripts/docs_audit.py          # 汇总：缺多少、按目录分布、最常被引用的前 20 条
scripts/docs_audit.py --明细   # 每条缺失 + 谁在引用
```

规矩：

- 新写注释时，**只引用查得到的文档**；还没写的就写清楚行为本身，不要留一个
  空指针让人去猜。
- 补文档时以代码为准，可以写"代码未定义/未实现"，不要写愿景当现状。
- 一次只补一个子系统，补完把这处引用坐实（`docs_audit.py` 里不再出现它）。

## 2. 变更 → 最小检查

先跑能失败的那一个，不要一上来跑全套。

| 改了什么 | 至少跑 |
| --- | --- |
| 纯注释、文档 | `cargo fmt --all --check` |
| `zeroth-text` / `zeroth-model` / `zeroth-app` 纯逻辑 | `cargo test -p <crate> --lib <module>::` |
| `zeroth-ui` 换行、主题、渲染 | 上一条 + `cargo test -p zeroth-ui --lib ui::` + 相关 smoke 阶段 |
| `term.rs`、`src/tui/` 边界 | `cargo build` + `scripts/smoke.sh <phase>` |
| CLI、参数、帮助页 | `cargo test --lib cli::` + `cargo test --test cli_help` |
| provider、wire 格式 | `cargo test -p zeroth-providers`；有凭据才跑 live 测试，没跑就说明没跑 |
| 依赖方向、crate 拆分 | `cargo test --test crate_boundaries` + `cargo test --test api_surface` |
| 提交前 | `cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace` |

- `cargo test -p <crate> --lib <module>::` 是内循环；`cargo test --workspace` 只在准备说“做完了”时跑一次。
- **裸 `cargo test` / `cargo clippy` / `cargo fmt` 只作用于根包**（`default-members = ["."]`），`crates/*` 会被静默跳过。永远带 `--workspace` 或显式 `-p <crate>`。
- smoke 是终端边界唯一的验证手段；`scripts/smoke.sh --list` 列出阶段、标签和耗时，按需只跑相关阶段。
- 任何“看起来只是文档”的改动，也不能让 `cargo fmt --all --check` 变红。

## 3. 常用命令

```bash
cargo run                                   # 全屏 TUI
cargo test -p <crate> --lib <module>::      # 纯模块回环
cargo test -p zeroth-ui --lib ui::          # 渲染/换行/主题
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace                      # 收尾跑一次
cargo doc --workspace --no-deps
cargo build && scripts/smoke.sh <id>        # 终端边界
scripts/smoke.sh --list                     # 阶段、标签、耗时
scripts/preflight.sh --smoke                # 本机是否够跑门禁
```

根包是前端，`crates/` 是分层。`cargo build --release` 在 `target/release/zeroth`；发布档案用 `dist` profile。`crates/` 与 `src/` 不冲突，但包选择会冲突：不带 `--workspace` / `-p` 的 cargo 只选中根包。

## 4. Linux vs macOS

`scripts/preflight.sh --smoke` 会逐项检查。

| 现象 | 原因与处理 |
| --- | --- |
| 46 个 lib 测试报 “no way to give the command a terminal of its own” | macOS 没有 `setsid`。`brew install util-linux`，把 `/opt/homebrew/opt/util-linux/bin` 放进 PATH。 |
| `scripts/smoke.sh` 报 `declare: -A: invalid option` | `/bin/bash` 是 3.2；用 `brew install bash` 后的 bash 运行。 |
| smoke 读取器偶发错行 | macOS 的 BSD `sed`/`grep`；改过读取器后跑 `bash scripts/smoke/selftest.sh`。 |
| `stty -g` 与之前不同 / `cargo` 找不到 / smoke 起不来 | `PENDIN` 位不是 bug；PATH 见第 1 节；smoke 需要 `tmux`。 |

Apple Silicon 与 Intel 都是发布目标；不要假设 `aarch64`。

## 5. 架构边界

- **词汇层**：`zeroth-model`、`zeroth-state`、`zeroth-ipc`、`zeroth-kernel`。只有数据形状与协议，不碰终端、网络、文件系统。
- **纯逻辑层**：`zeroth-text`、`zeroth-app`、`zeroth-context`、`zeroth-ui`、`zeroth-fs`、`zeroth-web`。可单测，不应知道进程、终端或 provider。
- **边界层**：`zeroth-providers`、`zeroth-runtime`、`zeroth-host`、`zeroth-media`、`zeroth-tools-*`。I/O 在这里，纯核心在上层。
- **前端**：仓库根的 `zeroth` 包，组合各层，拥有 CLI、TUI 和 headless 入口。
- `tests/crate_boundaries.rs` 锁依赖边；`tests/api_surface.rs` 锁公开符号。新增 crate、依赖或删除门面导出前先看它们。
- `src/main.rs` 是薄壳：detached-exec 钩子、CLI 解析、打开全屏 viewport、跑事件循环。`src/tui/` 是二进制私有的异步循环与终端边界。后端接缝是 `stream::ReplySource`。

## 6. 全屏模式的不变量

1. **stdin 只有一个读者。** `InlineViewport::init_full` 在 crossterm `EventStream` 之前同步完成唯一一次 DSR/游标查询；其它终端询问搭同一次读。detached-exec 钩子必须留在 `main()` 第一条语句。
2. **一帧一画。** 所有绘制走 `draw_full` / `draw_full_with_tail`：整帧差分、一次 flush、包在同步更新里。不要在帧外直接写 stdout，也不要按行“补画”。
3. **重建就是整帧重画。** 尺寸变化、`/clear`、rewind、`/resume` 都从历史重新生成整帧；全屏没有 scrollback commit，`insert_before` 在 full 下什么也不做，对话由 tail 每帧重建。
4. **工具调用与文本交错。** `ToolStart` 先把之前的助手文本收束成独立历史项；并行批次先宣告（`ToolBatch`）再顺序执行；正在跑的显示实时输出，兄弟项显示等待。Ctrl+O 由 `ui::TranscriptCache` 增量构建。
5. **宽度、图片、链接走统一通道。** 宽度用 `cols()`，不用 `chars().count()`；交给后端的每个单元格都经过 `term::visible_cells`；图片先 `images::place` 预留、再在绘制边界 `ImageStore::stamp`；主题色只在 `ui/palette.rs` 出现。
6. **输入框是 `textarea::TextArea`。** 不用 `String` 直接改；宽度用 `ui::layout::text_field_width`，保证光标有格可站。
7. **不构造整棵 `Value`，不按帧分配图片大小的内存。** 读几个字段就只读几个字段；网络读有上限；请求体流式发送；图片按适配尺寸解码。

## 7. 代码风格

- 格式化以 `rustfmt` 为准；`warnings = "deny"` + `clippy::all = "deny"`。不要用 `#[allow]` 压警告；先改代码，确实改不了再说明原因。
- 不写 `unsafe`（workspace 已 `forbid`）。命名用英文；注释用中文；日志与用户可见文案用英文。
- 新增颜色 = 在 `ui/palette.rs` 的每个主题表里加一个角色，不在调用点写 `Color::Rgb`。
- 新增品牌图标 = 在品牌表里加一条映射，不在调用点内联查表。
- 工具参数说明短而具体：路径参数写 “the absolute path to …”，然后停。
- agent 自己的名字只有一个常量：`zeroth::APP_NAME`。`README.md` 是门面，机制写 `docs/`，变化写 `CHANGELOG.md`。

## 8. 测试与验证

- **TDD**：先写一个看着它失败的测试，再写生产代码。`src/main.rs` 和 `src/tui/` 是例外：用应用本身和 smoke 验证。
- 修 bug 先复现：单测能复现就单测，终端行为就加/改一个 smoke 阶段。
- 测试名和断言消息用英文；测试里的注释用中文。
- smoke 阶段在 `scripts/smoke/phases/NNN-slug.sh`，可单独跑：`bash scripts/smoke/phases/055-permissions.sh`。需要串行的阶段在文件头写 `# smoke: tags=serial`。
- 改 smoke 运行器本身，跑 `bash scripts/smoke/selftest.sh`。live 测试需要真实凭据；没跑就写“未跑”。

## 9. 文档与提交

- 设计先于代码：非平凡改动先在 `docs/` 写清楚，再实现。
- `CHANGELOG.md` 记录变化，不写成提交列表。
- 提交信息用英文，一行说清“改了什么、为什么”：`fix: resolve show_image relative paths against work_dir`。
- 一个提交只做一件事；重构与行为变化分开。不提交 `target/`、`.DS_Store`、本地配置或任何凭据。

## 10. 自我修改与小编辑

- 小编辑直接做；不要重新规划整个项目，也不要把项目规则当成每轮重审的 checklist。
- 第一个改动清楚后立即编辑；不要先长时间推理。想得更多不会减少必须完成的工作。
- 小、清晰、单文件的编辑立即做；只有多文件、不可逆、共享或安全敏感的操作才先询问。
- **验证一次就停**：用最直接的检查（一次 `read`/`grep`/`git diff`/测试）确认改动；通过就结束。只有检查失败，才继续定位。
- 后续追问不等于之前做错了；不要重审已正确语句的措辞、验证方式或已声明的限制。
- 小任务和验证自己做，不要派给 subagent。
- 改 harness 自身只做最小面；不要递归推理“这次改动会如何影响当前正在运行的进程”。
- 简单编辑不要用 `max` effort；优先 `low` / `medium`。需要深度推理的任务再手动提高。

## 11. 交付前自检

- [ ] 新文件开头是中文注释，本次触碰的注释没有英文混排。
- [ ] 没有新增第二种界面模式、没有新增 `--inline` 一类开关。
- [ ] 相关单测通过；没跑的部分写明了原因。
- [ ] `cargo fmt --all --check`、`cargo clippy --workspace --all-targets -- -D warnings` 通过。
- [ ] 收尾跑过 `cargo test --workspace`（或说明为什么没跑）；行为变化已写进 `docs/` 与 `CHANGELOG.md`。
