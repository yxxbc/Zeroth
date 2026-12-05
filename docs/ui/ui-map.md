# TUI 组件对照表

> 用途：给每个界面区域一个**稳定的 ID**。以后报问题直接说 ID + 现象 + 终端尺寸，
> 例如「F5 在 100 列时 model 段被截断，80×24」。
> ID 不随文案变化；新增或删除表面时，先改这张表。
> 设计规范见 [`redesign.md`](redesign.md)。

## 一图定位

```
┌──────────────────────────────────────────────────────────────┐
│ F9 Welcome（空会话）  /  F2 Conversation（有会话）           │
│                                                              │
│   C1 用户消息      C2 助手正文       C2b 回合旁白            │
│   C3 回合竖线 ── C4 工具分支头 ── C5 工具正文 ── C6 工具脚注 │
│   C7 回合总结      C8 思考块        C9 任务清单   C10 图片    │
│   C11 折叠摘要行（已结束回合，C3–C7 压成一行）               │
│                                          F6 滚动条  F10 未读 │
│  F4 Live Strip（spinner / token / 排队消息 / 任务）           │
│  F3 Composer（输入框）                                       │
│  F7 Session Bar（有 agent 时）                                │
│  F5 Status Bar（model / cwd / branch / context / mode）       │
│  F8 Sidebar（待删除）                                         │
└──────────────────────────────────────────────────────────────┘
```

## 全局与框架

| ID | English | 中文 | 在哪里 / 怎么看到 | 代码入口 | 重设计状态 |
| --- | --- | --- | --- | --- | --- |
| F1 | Frame | 整帧 | 整个备用屏幕 | `src/term.rs`、`src/tui/view.rs` | keep |
| F2 | Conversation | 对话流 | 中间主区域，所有消息 | `crates/zeroth-ui/src/ui/conversation.rs` | done：用满宽度 |
| F3 | Composer | 输入框 | 底部两条横线之间，带 `❯` | `src/tui/view.rs`、`crates/zeroth-ui/src/ui/live.rs` | done：用满宽度 |
| F4 | Live Strip | 运行状态行 | composer 上方：spinner、token、thinking；常驻最多 3 行，见 `redesign.md` §1.11 | `crates/zeroth-ui/src/ui/status.rs`、`ui/layout.rs` | keep → P11 精简 |
| F5 | Status Bar | 底部状态条 | 屏幕最后一行；定稿四项 `model · cwd · branch · gauge` + 右缘权限模式，工作态去品牌 | `crates/zeroth-ui/src/ui/footer.rs` | ◐ P11 精简 |
| F6 | Scrollbar | 滚动条 | 对话区最右一列 | `crates/zeroth-ui/src/ui/scrollbar.rs` | done：贴屏幕右缘 |
| F7 | Session Bar | agent 标签条 | composer 上方，仅在 agent 存在时；`N shells` 与 `↓ to manage` 归这里，footer 不再重复 | `crates/zeroth-ui/src/ui/session_bar.rs` | new role：接替侧栏；P11/P12 收纳 shell 计数 |
| F8 | Sidebar | 右侧栏 | 已删除 | — | **cut** |
| F9 | Welcome | 空屏字标 | 没有会话时的整片区域 | `crates/zeroth-ui/src/ui/header.rs` + `src/tui/view.rs` | done：图片优先、静态 |
| F10 | Off-bottom Badge | 未读指示 | 视口不在底部且有新行时，composer 上方一行 `↓ 12 new · End` | `crates/zeroth-ui/src/ui/status.rs` | **new**（规范见 `redesign.md` §1.8） |

## 对话流

| ID | English | 中文 | 在哪里 / 怎么看到 | 代码入口 | 重设计状态 |
| --- | --- | --- | --- | --- | --- |
| C1 | User Turn | 用户消息 | 每次提交的 `❯ …` 块 | `crates/zeroth-ui/src/ui/message.rs` | keep |
| C2 | Assistant Text | 助手正文 | `● …` 段落 | `crates/zeroth-ui/src/ui/assistant.rs` | keep |
| C2c | Steer Wait Row | 等待行 | 框上方，有 steer 消息时：`与 Bash(cargo test) 一起送达 · 已运行 12s · 打断会留下半写产物` + 按键行 | `crates/zeroth-ui/src/ui/footer.rs` | done：`docs/ui/redesign.md` §1.13 |
| C2b | Interim Note | 回合旁白 | 回合进行中、两次工具调用之间的一句交代：`▹ 先看渲染入口`。口语里的“它中途说的那句话”就是它 | `crates/zeroth-ui/src/ui/assistant.rs` | **new**：独立 ID 与样式，见下方「回合旁白」 |
| C3 | Turn Rail | 回合竖线 | 工具回合左侧的 `│` / `├─` / `╰─`，从第 4 列起（工具是第 2 级）；旁白处断开，回合结束消失 | `crates/zeroth-ui/src/ui/conversation.rs` | done：层级化，见 redesign §1.3.1a |
| C4 | Tool Header | 工具分支头 | `├─ ✓ Bash  cargo test`：一行、状态字形、`&&` 链取最后一段、超宽 `…` | `crates/zeroth-ui/src/ui/tool.rs` | done：一行 terse header；完整命令在 Ctrl+O；P8 结束后收进 C11 |
| C5 | Tool Body | 工具正文 | diff、命令输出、文件片段；运行中是 live tail，结束后收进 C11 | `crates/zeroth-ui/src/ui/tool.rs`、`ui/file_cell.rs` | done：`│` 正文 rail；P9 改矩形 tint |
| C6 | Tool Footer | 工具脚注 | `… +N lines · ctrl+o`；或时钟行 `⎿ Running… (22s · wait 1m 50s)` | `crates/zeroth-ui/src/ui/tool.rs` | done |
| C7 | Turn Summary | 回合总结 | `Worked for Ns` / `Review …`；有工具的回合并入 C11 | `crates/zeroth-ui/src/ui/status.rs` | keep → P8 合并 |
| C8 | Thinking Block | 思考块 | 运行中**只有一行** `● Thinking… … toks`；整段推理在 Ctrl+O / 点击展开 | `crates/zeroth-ui/src/ui/reasoning.rs` | change：正文默认不上屏 |
| C9 | Task Checklist | 任务清单 | live strip / 任务面板 | `crates/zeroth-ui/src/ui/tasks.rs` | keep |
| C10 | Image Block | 图片 | 回复里的图片占位 | `crates/zeroth-ui/src/ui/image.rs` | keep |
| C11 | Collapsed Summary | 折叠摘要行 | 回合结束后的 `⎿ Ran 6 tools · 12.4s · +48 −12 · ctrl+o`；`ctrl+o` 或点击在原位展开回 C3–C6 | `crates/zeroth-ui/src/ui/tool.rs` | **new**：见下方「回合状态与折叠」 |

## 回合旁白（C2b）

- **定义**：执行回合里，模型在工具前后说给用户看的一句话。它不是最终答复（C2），
  也不是工具输出（C5），更不是思考（C8）——C8 是推理，C2b 是**结论性的口头交代**。
- **样式**：`▹` 标记（accent 色）+ 正文（`text` 色），0 缩进、全宽。不复用 C2 的
  `●`：实心圆是“正式答复”的信号，混用就分不出哪句是结论。
- **归属**：不受 C3 rail 管辖。rail 在旁白处必须断开，旁白不挂 `│` 前缀。
- **永不折叠**：C11 只收 C3–C6；C2b 是回合内的读取点，必须始终可见。
- 连续两句 C2b 之间没有工具：并成一段，不重复标记。

## 回合状态与折叠（C2b / C3–C7 / C11）

同一批组件的视觉重量**由回合状态决定，不由内容类型决定**：

| 回合状态 | 强化 | 弱化 |
| --- | --- | --- |
| 运行中 | C2b 旁白、正在跑的 C4（spinner + 时钟 + C5 实时尾部） | 已完成的 C4（一行 dim） |
| 已结束 | C2 最终答复、C11 折叠摘要行 | C3 rail 整体消失、C4 头、C5 正文全部收起 |
| 有分支失败 | 那一条（红一行） | 其它一切 |
| 只有一条工具 | 直接一行 C11，**不画树** | C3 rail 本身（一条构不成分支） |

C11 的三种形态：

```
⎿ Ran 6 tools · 12.4s · +48 −12 · ctrl+o      ← 成功
⎿ Ran 1 tool · 2.1s                          ← 单条也折叠
⎿ ✗ 1 failed · 6 tools · 12.4s · ctrl+o      ← 失败：error 红，默认折叠
```

C11 取代 C7：一个回合有工具时，摘要行就是回合总结（不再另画 `Worked for Ns`）；
没有工具的纯对话回合才用 C7 的 `Worked for Ns`。


## 空屏

| ID | English | 中文 | 在哪里 / 怎么看到 | 代码入口 | 重设计状态 |
| --- | --- | --- | --- | --- | --- |
| W1 | Wordmark | 字标 / 壁纸 | 空屏中心；图形协议可用时显示 `banner-v2.png`（含吉祥物/logo，78×13 格），否则 15×8 的文字环、名字嵌在环心 | `crates/zeroth-ui/src/ui/header.rs`（`welcome_lines`） | **new**：图片优先、文字环回退 |
| W2 | Tagline | 定位句 | 字标下方：`an AI coding agent that lives in your terminal` | 同上 | **new** |
| W3 | Welcome CTA | 空屏入口 | 定位句下方：`Connect a model → /login` 或 `/ commands · @ files · ? shortcuts` | 同上 | **new** |

## 覆盖层 / 页面

| ID | English | 中文 | 在哪里 / 怎么看到 | 代码入口 | 重设计状态 |
| --- | --- | --- | --- | --- | --- |
| O1 | Command Sheet | 命令面板 | 输入 `/`；composer 上方，状态条保留 | `crates/zeroth-ui/src/ui/menu.rs` | done：above |
| O2 | Model Picker | 模型选择 | `/model` | `crates/zeroth-ui/src/ui/model_view.rs` | sheet：用满宽度 |
| O3 | Settings | 设置 | `/settings` | `crates/zeroth-ui/src/ui/settings_view.rs` | sheet：用满宽度 |
| O4 | Permission Modal | 权限确认 | 工具需要批准时，替换 live region | `crates/zeroth-ui/src/ui/permission_view.rs` | sheet：用满宽度 |
| O5 | Transcript | 完整记录 | `Ctrl+O` | `crates/zeroth-ui/src/ui/transcript.rs` | change：全屏记录 |
| O6 | Resume | 恢复会话 | `/resume` | `crates/zeroth-ui/src/ui/resume_view.rs` | full-screen page |
| O7 | Agent View | 子代理页 | 打开一个 agent 的会话 | `crates/zeroth-ui/src/ui/agent.rs` | keep |
| O8 | Diff View | 差异页 | `/diff` | `crates/zeroth-ui/src/ui/diff_view.rs` | keep |
| O9 | Login | 登录 | `/login` | `crates/zeroth-ui/src/ui/login_view.rs` | keep |
| O10 | Toast | 提示 | composer 上方一闪而过的提示 | `crates/zeroth-ui/src/ui/footer.rs` | keep |

## 输入带

| ID | English | 中文 | 在哪里 / 怎么看到 | 代码入口 | 重设计状态 |
| --- | --- | --- | --- | --- | --- |
| I1 | Palette | 命令补全 | 输入 `/` 时的列表（composer 上方，用满 band） | `crates/zeroth-ui/src/ui/menu.rs` | done：above |
| I2 | File Picker | `@` 文件 | 输入 `@` 时的列表（composer 上方，用满 band） | `crates/zeroth-ui/src/ui/menu.rs` | done：above |
| I3 | Shortcuts | 快捷键页 | 输入 `?`（composer 上方，网格保持全宽） | `crates/zeroth-ui/src/ui/menu.rs` | done：above |
| I4 | Queue Rows | 排队消息 | `Tab` / 回合中 `Enter` 后，box 上方 | `crates/zeroth-ui/src/ui/footer.rs` | keep |
| I5 | Search Line | 历史搜索 | `Ctrl+R` | `crates/zeroth-ui/src/ui/footer.rs`、`ui/search.rs` | keep |

## 运行态信号（C4 / C5 / F4）

口径统一，避免“那个转圈的东西”各叫各的：

- **spinner**：C4 头部的 `⣾`，全应用**唯一**的活动动画（9 种画法，
  `crates/zeroth-ui/src/ui/theme/chrome.rs::spinner_spans`，32ms 一帧）。
  它是**状态驱动**的：工具在跑就转，跟它有没有吐出字节无关。
- **live tail（实时尾部）**：C5 里随输出增长的那几行——`cargo test` 的
  `test result: ok` 一行行往下滚就是它。默认只留最后 3 行 + `… +N lines`。
- **clock row（时钟行）**：`⎿ Running… (22s · wait 1m 50s)`。命令自身的耗时在前，
  本次调用的等待上限在后；shell 回合里状态行被隐藏，耗时只能从这行读
  （`tool.rs::shell_running_line`、`command_clock_clause`）。
- **没有增量输出的工具也要转**：`bash` 阻塞到超时、临时 python 脚本只在结束
  时一次打印——这类调用期间 live tail 是空的，用户唯一能看出“还活着”的就是
  spinner + clock row。因此**禁止**用“有没有输出”来决定 spinner 的可见性。
- **输出一次性到达**：live tail 直接出现完整 3 行，不补放动画，不逐字回放。

## 图像与圆点

- **C4 的工具圆点**（`●` / `✓` / `⣾` / `◌` / `✗`）是**状态信号**，不随终端协议换成
  logo；滚动中的对话也不放图片（`images::scrolling_frame` 会拒绝 `place`）。
- **W1 的品牌位**可以分支：`images::graphics_available()` 且
  `welcome_image_path()` 有图时用 `banner-v2.png`（星空壁纸 + 吉祥物/logo 一体图），
  否则回退 15×8 的文字环（`▗▄▟▛` 象限块，名字在环心）。不叠 `logo.png`，
  省一份解码内存。这条分支只用于 welcome 这种固定表面；P1b 已接。
  **全静态**：图片和文字都不做 shimmer/跳动，空屏不排动画帧。
- **同一个环贯穿两态**：空屏的大环缩成会话头部的一行 `◯ Zeroth (v…)`。
  发出第一条消息后头部**不再出现块字**，所以空屏 → 对话之间没有换画法。
- 图片只放在固定表面（welcome、Ctrl+O、未删的侧栏）；`F2` 对话流里保持字形。

## 报问题的最小格式

```
ID + 终端尺寸 + 现象 + 复现步骤
例：F3 在 80×24 时输入框的第二行被截断；输入三行文本即可。
```

最好附 `tmux capture-pane -p` 的一段，或者截图。没有 ID 时，用「位置 + 看到的字」描述也可以，表会继续补。
