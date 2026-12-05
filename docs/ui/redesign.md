# 全屏 TUI 重设计

状态：方向已定（2026-12-05）。本文件是**实现规范**；组件 ID 见
[`ui-map.md`](ui-map.md)。所有改动仍受 `AGENTS.md` 的全屏不变量约束。

## 0. 结论

- **一个内容列，一个状态条，没有侧栏。**
- **空屏是“同一个环”的两档**：图形终端显示 `banner-v2.png`（星空 + 大环 + 吉祥物），
  文字终端用同构图的 15×8 文字环（名字嵌在环心）；完全静态，不做 shimmer。
  删例题、最近会话、多行提示。
- **工具卡是回合树**：`│` 串起一次回合，`├─` / `╰─` 是工具分支；
  状态、动词、目标在分支头一行（命令取最后一个 `&&` 段、超宽 `…`），正文按需展开。
- **树只在“跑着”的时候存在**：回合结束即把 C3–C7 压成一行
  `⎿ Ran 6 tools · 12.4s · +48 −12 · ctrl+o`（C11），`ctrl+o` 原位展开。
  用户的注意力只该落在三处：我问了什么、**回合旁白与最终答复（C2b / C2）**、
  这一回合的代价（C11）。
- **主题是产品自己的**：默认 `Zeroth`（品牌 cyan / 紫罗兰 / 深靛），不是通用
  Catppuccin 皮肤；代码块用 Dracula 语法色。
- **覆盖层是一套 Sheet**：命令、模型、设置、恢复、Ctrl+O 共用标题 / 内容 / hint bar。
- **图像有明确的面**：welcome 放 logo 壁纸；`show_image` 在滚动对话里也放
  （用户明确要求）；`read` 的图片仍是文本事实行，避免每个读取都把滚动帧拖进
  ghost 风险。

## 1. 视觉系统

### 1.1 网格与宽度

- **用满终端宽度**：不再保留右侧 measure 留白；滚动条贴在屏幕右缘。
- 内容从第 0 列开始；宽屏由用户自己决定窗口宽度，不用 TUI 再切一刀。
- 所有宽度用 `cols()`；所有交给后端的单元格走 `term::visible_cells`。

### 1.2 空屏（W1–W3）

- W1：**图优先，环兜底**。
  - 终端支持图形协议（`images::graphics_available()`）且 welcome 壁纸已物化时，
    用 `assets/banner-v2.png`：78×13 格（840×280 在 2:1 单元格下的原比例落点，
    8×16 与 10×20 字体都算到这一档）。壁纸本身已含星空、光环和吉祥物，
    不再叠 `logo.png`（省一份解码内存，也不需要图片合成）。图下只留 W2/W3 两行，
    屏上没有第二个焦点。
  - 没有图形协议时用 **15×8 的文字环**，`▗▄▟▛` 这一套 2×2 象限块拼成，
    名字 `Zeroth` 嵌在环心（第 5 行左右两条弧之间），cyan→blue 渐变只上环，
    名字用正文色。壁纸是“大环 + 地平线”，文字环是它在纯文本终端上的等价物。
  - 宽度不足 `15 + 8` 列时退回一行的 `◯ Zeroth (v…)`，不留半个弧。
  - 空屏是固定表面；滚动帧里的 `show_image` 另行允许（见 1.3）。
- W2：一行 tagline，居中，dim。
- W3：一行 CTA，居中；离线是 `Connect a model → /login`，在线是
  `/ commands · @ files · ? shortcuts`；版本号以 dim 后缀附在同一行。
- **全静态**：欢迎页的图片和文字都不动，不为空屏排任何动画帧。owner 的决定：
  图片 shimmer 会带来重编码/ghost 风险，文字 shimmer 也要额外排帧，收益不值这个开销。
  动画只保留在活动回合的既有 spinner 上；空闲仍是 0.00% CPU。
- 空屏一旦有回合（`turn_active()`、streaming、history 非空）就退场；
  不是常驻 banner。图片分支在绘制作用域之外构建；退出时随整帧重绘清除。
- 退场后的会话头部是**一行** `◯ Zeroth (v…)`（离线演示时同一行接 `/login`）：
  环缩到 1 列，和空屏是同一个符号。这里以前是 5 行实心块字加右侧元数据列，
  和壁纸是两套画法，一按回车就像换了个产品；整块删掉，头部只占一行。
  窄到放不下时先丢环、再给版本去掉括号，版本号本身不截断。

### 1.3 工具卡（C3–C6）

本节描述**运行中**的回合；回合结束后的收口见 §1.3.4，旁白见 §1.3.1。

```
├─ ✓ Edit(crates/zeroth-ui/src/ui/badge.rs)
│   Reserves the badge band between conversation and live region.
│
│   592     } else {
│   595 +   // The bundled mascot's fixed badge band, above the live region
│  ╰  +12 lines · ctrl+o
```

- C3：回合竖线 `│`；最后一条分支用 `╰─` 收口。
- C4：`{state} {verb}({target})` 一行；动词用主文字色，目标用 accent。
  状态字形：`✓` done、`⣾` running、`◌` waiting、`✗` failed；颜色只是辅助。
  头部不再换行；完整命令/参数在 Ctrl+O。**统计有意留在 `⎿` 事实行**，
  不再往头部塞右对齐第二列——一行扫描优先，卡片不是表格。
- C5：行号 gutter、整行 tint、改动字符高亮；默认上下文 ±2 行，最多 10 行。
- C6：`+N lines · ctrl+o` 或 `esc to stop`；永远给下一步。
- **头部不做第二列**：耗时/增删/token 统计跟着 `⎿` 事实行走；头部只回答
  “谁、在哪、什么状态”。这是去掉 `Read 1 file` 右对齐统计后的定案。
- 并行批次先宣告；运行中的分支有实时尾部，兄弟项一行等待。
- **为什么命令头只有一行**：卡片是扫描目标，不是 transcript。一个
  `cd … && PATH=… && cargo build` 只在头部留 `cargo build`；超宽用 `…`，
  完整命令在 Ctrl+O。输出默认 3 行 + `… +N lines`，不让长命令把屏幕推满。
- 工具/助手的 `●` **保持字形**：它是状态信号，不是品牌位。
- 全屏卡片的 `⎿` 与 rail 并排太吵：`conversation_lines_carded_fullscreen` 把
  结果角的 `⎿` 抹成空格，rail 是唯一竖线；inline / Ctrl+O 保留旧字形。
- `show_image` 在滚动帧里放图片；`read` 的图片仍是文本事实行。
- 工具卡之间的空行换成暗色 `│`，树干连续，不在卡片交界处断开。

### 1.3.1 回合旁白（C2b）

回合进行中，模型在工具前后交代的那一句（“先看渲染入口”“这个失败与改动无关”）
是**回合内唯一的正文读取点**，必须与 C2 分开：

### 1.3.1a 层级（像 Markdown 标题）

会话按**层级**排版，深度写死在它所属的种类上，不随邻居变化（`LEVEL_INDENT = 2`，
`theme/tools.rs`）：

| 层级 | 缩进 | 内容 |
| --- | --- | --- |
| 0 | 0 列 | 用户消息、回合旁白 `▹`、最终答复 `●`、系统通知 |
| 1 | 2 列 | 思考块（`● Thinking…` / `思考了 Ns`，含展开的正文） |
| 2 | 4 列 | 工具卡与工具组，rail（`├─` / `╰─` / `│`）从第 4 列起 |

```
▹ 先看渲染入口
  ● Thinking… 2s · 231 tokens
    ├─ ✓ Bash(grep -ni "blackcat" Cargo.toml…)
    │    Cargo.toml:5: authors = ["BlackCat"]
    ╰─ ✓ Bash(git status --short | head…)
         D  .DS_Store
▹ 这个失败与改动无关
    ╰─ ✓ Bash(git stash)
● 已改为按宽度折行。
```

- 旁白和最终答复是**最高一级**：它们是这一回合里人真正要读的两样东西，
  所以顶格、满对比正文色。
- 思考比旁白低一级，工具再低一级——「一句交代 → 它引发的动作」，
  rail 的断开因此是**新层级开始**，不是被打断。
- 层级之间：上一项**领着自己的子项**时不留空行（缩进即从属）；同一个工具段里
  两张卡之间留一根缩进的树干（`trunk_line_indented`），`│` 与 `├` 对齐；
  其余（同级、降级）留一个空行。
- 展开态（Ctrl+O / 点击）沿用同一缩进，展开前后不会跳列。
- 窄到放不下（rail 预算 < 8 列）时工具段退回不缩进、不画 rail，不硬挤。
- 旁白永不进折叠行（C11），永不折叠、永不截断。
- 连续两条旁白之间没有工具调用时并成一段。

### 1.3.1b 运行中的思考块

运行中的思考块**只占一行**：`● Thinking… 12s · 1.2k toks`。

- 推理正文默认**不上屏**。运行中屏幕上同时只有一处动画、一处满对比正文色，
  思考不该再开第二个正文区把自己顶到注意力中心（对照旁白的第一节）。
- 完整推理在 Ctrl+O / 点击展开里看（`live_reasoning_lines_with_tokens` 的
  `expanded == Some(true)`），那里是整段、带段落空行。
- 折叠态的重绘成本是 O(1)：不论模型想了多少字，预览槽都只留一行。
- 收口后的 `Thought for Ns` 一行人 dim、不带底色，照旧。

### 1.3.2 层级缩进

三档缩进必须真的不同，否则眼睛分不出层级：

| 层 | 列 | 组件 |
| --- | --- | --- |
| 叙事 | 0 | C1、C2、C2b、C11 |
| 分支头 / 脚注 | 2 | C3、C4、C6 |
| 正文 | 4 | C5 |

### 1.3.3 卡片色块的矩形规则

整行 tint 的卡片（C5 的 diff、命令输出、文件片段）必须是**整齐矩形**：

- 先算 `inner`：内容最大显示宽，封顶为可用宽；折行**按 `inner` 折**，
  不是按终端宽折。
- 每一行都补齐空格到 `inner` 再上 tint，右边缘对齐。
- **禁止 text-hugging 的 tint**：只铺到文字末尾会让续行变短、右侧缺角，
  在终端里永远像 bug 不像设计。
- diff 行超宽用 `…` 截断而不折行：折行会破坏 `+` / `−` 的纵向对齐。

### 1.3.4 结束即折叠（C11）

回合结束后，C3–C7 压成一行：

```
⎿ Ran 6 tools · 12.4s · +48 −12 · ctrl+o
⎿ Ran 1 tool · 2.1s
⎿ ✗ 1 failed · 6 tools · 12.4s · ctrl+o
```

- 计数按工具调用数；耗时取回合墙钟；`+N −M` 只统计写盘类工具的 diff。
- **单条工具也折叠**：一条构不成树，画 rail 只是噪音。
- **失败默认折叠为红色一行**：红字本身已是最高优先级信号，不需要靠展开来强调；
  展开看完整输出。**运行中**的失败分支例外——还在跑，保留实时尾部。
- `ctrl+o` 或点击：在原位展开回完整 C3–C6，再按一次收回。展开是**纯状态**，
  不新增导航、不弹面板。
- C11 取代 C7：有工具的回合不再另画 `Worked for Ns`，摘要行就是总结。


### 1.4 状态条（F5）

- 底部一行：品牌、model、cwd、branch、context、mode。
- 窄屏按 `mode → model → ctx → cwd → branch` 丢段；mode 永远最右。
- 没有侧栏；agent/task 只在存在时用一行 session bar（F7）或全屏 `/agents`。

### 1.5 Sheet（O1–O6）

- 一个标题行、内容区、固定 hint bar；所有 picker / 只读页共用。
- 命令面板从 composer **上方**升起；footer 不再被顶掉。
- Ctrl+O 用普通标题 `Transcript`（`/ Transcript` 加斜线铺底），去掉字距拉满的
  `/ T R A N S C R I P T /`。

### 1.6.1 测试基础设施的两个已知坑

写进代码注释（`scripts/smoke/lib.sh` 文件头、`scripts/smoke.sh::smoke_report`、
`crates/zeroth-ui/src/ui/tests/stream_stress.rs`），这里只记结论：

1. **smoke 会撒谎**。整个 teardown 是一个 `EXIT` trap：阶段自己写
   `trap … EXIT` 就把它换掉了——tmux 服务器和临时树留在机器上，而且
   `PASS:`/`FAIL:` 那行**根本不会打印**，runner 于是把退出码 0 当成绿。
   两道保险：`smoke_on_exit` 会重装 trap（`fail`/`wait_pane` 也会顺手确认），
   runner 另外拒绝没有 verdict 行的阶段，并无条件清扫该阶段的 fixture。
2. **帧预算是墙钟测试**。`the_strip_redraw_stays_inside_a_frame_on_a_huge_prose_line`
   的 `worst < 60ms` 在机器忙时会偶发越线；`avg < 25ms` 才是回归信号。

### 1.6 动效与回退

- 同一时刻只有一个活动动画；spinner 的 32ms 节奏不动。
- 所有 `Scene` surface 仍按 key 缓存；新布局不能整帧重排。
- Unicode 不可用时退到 ASCII；新字形必须有回退。

### 1.7 主题（默认 Zeroth）

不再是通用的 Catppuccin 皮肤：默认主题叫 `Zeroth`，用品牌 cyan、紫罗兰和深靛
ground；代码块用 Dracula 的语法色。原 Catppuccin Mocha 条目由它接替，目录仍
是 11 套主题。

| 角色 | 值 | 用途 |
| --- | --- | --- |
| text | `#E8EAF6` | 正文、助手、工具头 |
| text_muted | `#B4B8D8` | 次要值、tagline |
| dim | `#6C7095` | footer、hint、`⎿` |
| accent | `#7FE9F5` | 品牌 cyan、选中、model |
| link | `#9AA7FF` | 链接、第二 accent |
| purple | `#C7A6FF` | thinking、reasoning |
| success | `#86E8B0` | 完成、diff `+` |
| error | `#FF7E9D` | 失败、diff `−` |
| warning | `#F6C177` | retry、auto 模式 |
| user_bg | `#2A2C4A` | 用户气泡 |
| tool_bg | `#191A2E` | 工具卡 ground |

### 1.8 视口状态机（F6 / F10）

会话视口只有一个状态，四种取值。**滚动本身永远只由用户的手驱动**，唯一允许的
程序性移动是下面的 `Reading(stream_start)`：

| 状态 | 进入方式 | 新行到达时 |
| --- | --- | --- |
| `Following` | 新回合开始、End、任一“回底部”动作 | 视口随内容上推（真正的跟随） |
| `Reading(stream_start)` | **流式正文长过一个视口时自动进入** | 视口不动，内容在下方继续流出 |
| `Pinned(top)` | 滚轮、PgUp/PgDn、点击展开、拖选 | 纹丝不动（不漂移） |
| `Reading(anchor)` | 显式“跳到本回合开头” | 钉在 anchor |

#### 流式阅读锚定（保留，并升格为显式状态）

**流式回复超过一个视口后，视口钉在本回合回复的首行**，正文继续向下流。理由和
DeepSeek 网页端一致：人从上往下读，如果视口一直跟到底部，每来一段就把已经读到的
开头顶出屏幕，用户只能反复向上翻，读不成段。`src/tui/view.rs::update_turn_top_anchor`
现在就是这个行为，**保留它**，但要把它从“副作用”改成“显式状态”。

它的三条独立判定（防止被别的因素带偏）：

1. **只在进入流式时判定一次**：条件是本回合回复已越过一屏（`tail_len - conv_area >
   reply_start`），且本回合尚未锚定过。进入 `Reading(stream_start)` 后，后续每次
   追加 chunk、插入工具卡、出现 C2b 旁白，都**不重新判定**。
2. **锚点按内容位置记，不按行号**：锚的是“本回合回复首行”这个逻辑位置
   （`prompt.end`），工具卡或旁白插入改变行号时，锚点跟着走，视口不漂。
3. **只有用户的滚动能离开这个状态**：滚轮/PgUp/拖选 → `Pinned`；End → `Following`。
   焦点变化、窗口重绘、展开/折叠、新 chunk 到达都不改变状态。

回合结束时**不自动回到底部**：阅读位置留在原处，由 F10 提示下方还有新内容。

- **焦点变化不触发任何跳转**：切 tab 回来，`Following` 仍是 `Following`，
  `Reading` 仍是 `Reading`。
- **F10 未读指示**：只要状态不是 `Following` 且 `len` 增长，composer 上方显示
  `↓ 12 new · End`；`End` 一键回 `Following` 并清计数。
- **`Following` 时不做滚动动画**，内容上推即上推。
- **滚轮一格 = 一行**（`touch_scroll_multiplier` 的语义）：kitty 的高精度触控板
  把「手指移动一行」翻成一个滚轮事件，滚轮鼠标则由终端按 `wheel_scroll_multiplier`
  拆成多个事件送达；应用再乘 3 就是一次轻扫跳三倍距离——和 vim 的
  `mousescroll=ver:1` 是同一个理由。
- **拖选 / 模态 / sheet 打开期间不移动视口**，避免与鼠标和光标抢。

### 1.9 流式与运行态

- spinner 是**状态驱动**：工具在跑就转，不看有没有输出（`bash` 阻塞到超时、
  只在结束时打印的脚本，期间 live tail 为空，用户只能靠 spinner + clock row
  判断“还活着”）。
- live tail 只留最后 3 行 + `… +N lines`；输出一次性到达时直接出现，
  不补放动画、不逐字回放。
- 长公式、命令行等需要原样保留空白的块用 `wrap_output`（按空格/运算符折），
  不用 prose 折行；对齐表（矩阵）整行保留不折，避免拆坏括号。

### 1.10 折叠与展开的交互

- 折叠行（C11）是**唯一**的折叠入口，展开目标就是它自己的 C3–C6。
- 展开状态按 `(回合序号, 分支序号)` 记；新回合不重置已展开的旧回合
  （历史阅读不被打断），但**滚动从不因为展开/折叠而跳**——用
  `scroll_anchor` 保持被点击项的第一行停在原屏幕行。
- 键盘 `ctrl+o` 与鼠标点击等价；`Esc` 只收当前展开项，不清别的。
- 折叠行的文本**不换行**；超宽用 `…`，完整计数在展开态可见。

### 1.11 底部纵向预算（F4 / F5 / F7 / F10）

composer 之上的一列最多容纳 **3 行常驻信息**，其余按需出现。超过就是杂乱，
因为它们在同一个竖列里争夺同一份注意力。

常驻（最多 3 行，按优先级取前 3）：

1. **状态行**（F4）：`⣾ Working… (5s · ↓ 120 tokens · esc to interrupt)`
2. **未读指示**（F10）：`↓ 12 new · End`，仅在 `!Following` 且有新行
3. **agent 条**（F7）：仅在存在 agent 时

按需，不算常驻（各自只在对应状态出现，且相互不叠）：

| 行 | 出现条件 | 上限 |
| --- | --- | --- |
| 流式预览 | 输出正在增长 | 3 行，超出 `… +N lines` |
| 任务清单 | 本回合有 task 工具 | 3 项 |
| 排队消息 | 有排队 turn | 条数即上限 |
| toast | 瞬时通知 | 1 行 |
| tip | 状态行下方，见 §1.12 | 1 行 |
| 离线/搜索/回溯提示 | 各自占用 strip 或 footer 槽 | 1 行 |

底部状态条（F5）只保留**四项**，顺序固定：

```
✻ model [mode] [fast] · cwd · ⎇ branch*    ▰▰▰ 34%    完全放行
```

- **`◈ Zeroth` 品牌从工作态 footer 移除**：它没有任何会话信息，只在欢迎屏
  （F9）和会话头部那一行出现；工作态省下的列给 cwd。
- `N shells` 不再进 footer：它属于 F7 agent 条；没有 agent 条时不显示，
  避免同一件事在两个地方说。
- `↓ to manage` 只出现在**当前可操作的那一项**上，不在 footer 重复。
- 权限模式钉右缘，保持；它本身就是“现在会怎么执行”的回答，不再有别的提示行解释它。

### 1.12 文案去重规则

同一条提示只在**它所指对象的最近作用域**出现一次，跨作用域不重复：

| 提示 | 唯一归属 | 删掉的重复处 |
| --- | --- | --- |
| `ctrl+o to expand` | 每个折叠行**自己的脚注**（C6 / C11）；同屏多个折叠行时只在**最后一个**带 `ctrl+o` | 工具组行、`web_fetch` 事实行、thinking summary、agent 组行各自再挂一次 |
| `esc to interrupt` | 状态行（F4） | 工具运行行的重复文案 |
| `↓ to manage` | 当前可聚焦的那一项（agent 条或 background 工具行） | footer 的 shell 段 |
| `shift+tab` 权限 | footer 右缘的权限模式标签本身 | `TIPS` 里的 `Press shift+tab to switch …` |
| `ctrl+t` thinking | footer 模型旁的 thinking 模式 | `TIPS` 里的 `Press ctrl+t to change how hard …` |
| `ctrl+o` 看全部 | 工具脚注（C6） | `TIPS[1]` `Press ctrl+o to see the whole transcript …` |
| context 用量 | footer gauge（`▰▰▰ 34%`） | `TIPS` 里再讲 `/compact` 的那条只在接近预算时出现，不轮播 |
| 品牌 `◈ Zeroth` | 欢迎屏（F9） | 工作态 footer |

- **`TIPS` 目录去重**：`crates/zeroth-model/src/tips.rs::TIPS` 中，凡是解释
  **常驻 UI 元素**的条目（权限模式、thinking 模式、ctrl+o）删除——常驻元素自己
  会说话，再轮播一遍只是噪音。`TIPS` 只保留“一次性的、看不到的功能”。
- **tips.json 覆盖仍生效**：用户自定义的 tip 不参与此去重（那是用户自己的话）。
- **同屏不重复**：同一屏内同一文案最多一次；同一回合内已经显示过的 tip 不再显示。

### 1.13 回合进行中的输入：三种意图，三个键

模型回合在跑时，用户在输入框按 Enter 的语义**必须写在界面上**，否则一个沉默的
等待就会被当成卡死，用户转而去找 Esc——而 Esc 会杀掉正在跑的命令。

| 意图 | 键 | 落地时机 | 代价 |
| --- | --- | --- | --- |
| 注入本回合（steer） | `Enter`（默认） | 下一个轮次边界 | 无；等当前工具调用 |
| 另起一个后续回合 | `Tab` | 本回合结束后 | 无；多一个回合 |
| 立即发送（打断） | `Ctrl+Enter`（通用回退 `Ctrl+G`） | 立刻；取消当前工具 | **按下方代价分级** |
| 停止 | `Esc` | 立刻 | 停止整个回合，不发送 |

#### 等待行必须回答“正在跑什么”

只写“已运行 12s”不够——用户要知道**打断的代价**才能决定。所以等待行由三段
组成，缺一不可：

```
  与 Bash(cargo test) 一起送达 · 已运行 12s · 打断会留下半写产物
  ❯ 先别跑那个构建了
  Enter 注入 · Tab 排队 · ctrl+enter / ctrl+g 立即发送
```

1. **在等谁**：当前工具名 + 目标（`cargo test`、`Read(ui/tool.rs)`、`Bash(npm i)`）。
   没有这一项，用户不知道自己在跟什么抢时间。
2. **等了多久**：该工具调用已运行的秒数（不是回合总时长）。
3. **打断会怎样**：一句代价，来自下表的工具分类，而不是通用警告。

#### 打断代价分级

每个工具在执行时带一个静态分级，**由工具自己声明**，不由界面猜：

| 分级 | 工具 | 打架与后果 | 界面文案 |
| --- | --- | --- | --- |
| `Free` | `read`/`grep`/`glob`/`web_fetch`/`search`/`skill` | 只读，取消即丢弃 | `可随时打断` |
| `Costly` | `bash`（build/test/install）、`write`/`edit`、`task` | 半写状态：增量产物、改了一半的文件、跑了一半的测试 | `打断会留下半写产物` |
| `Stuck` | 等待用户自己的权限确认、`ask`、`wait` | 打断等于否掉自己的回答 | `正在等你的确认` |
| `Blocking` | `/compact`、`!` shell 回合 | 注入会污染压缩输入或绕过 shell 语义 | 不显示 steer，只显示 `排队 / 停止` |

- `Costly` 且**可后台**（`Ctrl+B` 能转后台的 `bash`）时，文案改为
  `cargo test 转后台继续跑`，`Ctrl+Enter` 就不再是破坏性操作。
- `Free` 时不必劝，直接把 `Ctrl+Enter` 写成默认可见的下一步。
- 实现：代价分级由 `zeroth_model::tools::ToolCall::interrupt_cost()` 给出，
  `Costly` 且 `backgroundable()` 降级为「转后台继续跑」。三段文案走
  `i18n::ui::steer_*`，不硬编码。
- `Stuck` 时**不要**建议打断：先让用户看见那条确认提示，打断只会让他重来一遍。

#### 其余规则

- **Esc 只做停止，不兼职发送**。两个语义挤在一个键上是事故来源。
- **`ctrl+enter` 依赖扩展按键上报**，和 `shift+enter` 用同一套（`docs/input/shift-enter.md`）。
  **`ctrl+g` 是它的通用回退**：普通控制字符，不需要任何上报能力。空闲时与普通
  Enter 一致（提交），回合内与 `ctrl+enter` 一致（排队 + 打断）。
- 实测（2026-12-05，macOS 自带的 Terminal.app，`python3` 以 raw 模式读 pty）：
  按下 `ctrl+enter` 时 pty **一个字节都收不到**（Terminal.app 自己把它吃掉，并
  弹出它的右键式菜单），`ctrl+shift+enter` 同样为空；`shift+enter` 送 `ESC CR`
  （crossterm 解析为 Alt+Enter，正好落进换行），`option+enter` 送裸 `CR`。
  也就是说在 Terminal.app 里 `ctrl+enter` 不是「降级成 Enter」，而是**根本到不了
  应用**——所以不能只靠它，字节级可送达的 `ctrl+g` 才是那里的默认下一步。
- 等待行说不出「在等谁」（没有正在跑的调用）时退回静态标签，仍保留按键说明行。
- **上下文不会被“强行发送”破坏**：steer 就是插入一条用户消息。被破坏的是工具
  调用的原子性——被杀的 `cargo build` 可能留下半写的增量产物。
- 被中断的工具在转录里留 `Interrupted by user`，并保留它已产出的输出，
  不能显示成“没有发生”。
- 等待行的三段文案都必须走 i18n 目录，不硬编码；工具名和参数保持原文。

## 2. 落地顺序

| 阶段 | 内容 | 主要文件 | 验收 |
| --- | --- | --- | --- |
| P0 | 本文 + `ui-map.md` | `docs/ui/` | 表能定位每个区域 |
| P1 | 空屏字标（文字环，名字嵌环心） | `ui/header.rs`、`src/tui/view.rs` | `ui::` 单测 + smoke 156 |
| P1b | 空屏 banner-v2 壁纸分支 | `ui/header.rs`、`zeroth-media`、`src/tui/settings.rs` | 图形终端截图 + 非图形回退 + idle CPU 0.00 |
| P2 | 删侧栏（F8） | settings / ui / tui / smoke 156 | 默认无侧栏，无残留设置 |
| P3 | 工具卡 branch grammar | `ui/tool.rs`、`ui/file_cell.rs`、`ui/conversation.rs` | 三张锁定测试 + smoke |
| P4 | 全宽 + 滚动条右缘 | `ui/layout.rs`、`src/term.rs` | 宽屏无右侧空列 |
| P5 | 状态条重做 | `ui/footer.rs` | 80/100/140 列快照 |
| P6 | Sheet 统一 | `ui/menu.rs`、`ui/model_view.rs`、`ui/settings_view.rs` | 面板位置 + footer 保留 |
| P7 ✅ | C2b 旁白：独立 ID 与样式，rail 在旁白处断开 | `ui/assistant.rs`、`ui/conversation.rs` | 旁白测试 + 缩进三档快照 |
| P8 ✅ | C11 折叠摘要行：结束即折叠、单条也折叠、失败红一行、`ctrl+o` 原位展开；C7 合并进 C11 | `ui/tool.rs`、`ui/assistant.rs`、`ui/conversation.rs` | 折叠/展开/失败三组锁定测试 + 展开后滚动不跳 |
| P9 ✅ | 卡片矩形规则：`inner` 折行 + 逐行补齐 tint；diff 超宽截断 | `ui/file_cell.rs`、`ui/tool.rs` | 3 行卡片换行快照：右边缘齐平 |
| P10 ✅ | 视口状态机：保留并升格流式阅读锚定（`Reading(stream_start)`）、锚点按内容位置记、加 F10 未读指示与 `End` 回底 | `src/tui/view.rs`、`src/tui/actions.rs`、`ui/status.rs` | 长回复流式时停在首行、不跟底；滚轮离开锚定后不漂移；切 tab 回来状态不变；F10 计数正确 |
| P11 ✅ | 底部纵向预算：常驻 ≤3 行、footer 只留四项、工作态去品牌、shell 计数移入 F7 | `ui/footer.rs`、`ui/live.rs`、`ui/layout.rs`、`ui/agent.rs` | 80×24 工作态竖列 ≤3 行；footer 在 80 列不截断 cwd |
| P13 ✅ | 回合内输入三意图：`Ctrl+Enter` 立即发送、等待行写明工具名/已运行/打断代价、能后台就不杀、Esc 只做停止 | `crates/zeroth-app/src/app/keys.rs`、`ui/footer.rs`、`src/tui/stream.rs`、`crates/zeroth-model/src/tools.rs`（代价分级） | 已落地：`ctrl_enter_*` 三条 app 测试、`interrupt_cost_tests` 五条、`the_steer_row_*` 四条 UI 测试；smoke 21/12 通过 |
| P12 ✅ | 文案去重：单折叠行挂 `ctrl+o`、`TIPS` 删常驻元素条目、footer/agent 的 `↓ to manage` 归一处 | `ui/tool.rs`、`ui/tool_group.rs`、`ui/agent.rs`、`crates/zeroth-model/src/tips.rs` | 同屏同一文案只出现一次的快照测试；`TIPS` 长度与去重后一致 |

## 3. 风险

- **性能红线**：welcome 全静态，不排动画帧；图片按拟合尺寸解码
  （`images::place_in`），只物化/解码一份；第一回合开始释放 encoded cache；
  空闲不挂定时器，CPU 0.00%。官方内存口径是 `scripts/perf/measure.sh` 的
  physical footprint（macOS），不是 `ps` RSS。
- smoke 有 164 个阶段，大量精确字符串断言（`❯`、`⎿`、`model · … manual`、
  spinner）。版式改动要按阶段同步更新，不要一次全改。
- 全屏模式只有一个：不新增 `--inline` 一类开关；碰到 inline 分支就删。
- 滚动帧里的图片仍是 ghost 源：只让 `show_image` 进入，`read` 保持文本；
  真机（kitty/iTerm2/sixel）需要实际滚动验证。
- 全屏帧的 `scrolling_frame` 作用域已撤掉；`conversation_lines_carded_fullscreen`
  用 `show_image_only` 过滤，只有用户明确要求的图才 `place`。
- **line builder 不许打印**：全屏用 buffer diff 画帧，终端不知道外部写入；
  一行 `eprintln!` 会从光标处写进画面并让后续 diff 永久错位（`image_lines` 的
  `DBG` 行就是这样把 composer 和工具卡搅乱的，已删）。诊断只放测试。

## 4. 性能门禁（每阶段跑）

```bash
scripts/perf/dist.sh
scripts/perf/measure.sh --bin target/aarch64-apple-darwin/dist/zeroth --scenarios idle
```

2026-12-05 基线（macOS arm64，dist + build-std）：

- dist 二进制 **5.86 MiB**
- idle **physical footprint 3264K**（Activity Monitor 的 Memory，官方主指标）
- idle `ps` RSS 11232K（含 clean shared pages，不作为主指标）
- idle CPU **0.0%**
- 相比 5.81 MiB / 3024K 的上一版，主题 + 全宽 + 全屏 show_image 增加约 0.05 MiB /
  240K；仍在 4 MB 以内，空闲 CPU 仍为 0.0%

P2 删侧栏、P3 工具卡、P4 measure 都要复跑；不能给空闲帧加任何定时器或整帧重排。
welcome 的图片只在图形终端出现，tmux 的 idle 口径测的是 ASCII 回退；原生图片的
footprint 需要在 kitty/iTerm 真机上补测。

## 5. 进度（2026-12-05）

- ✅ P1 / P1b：welcome 已经是图片优先（`banner-v2.png`）、ASCII 回退、全静态。
- ✅ P2：侧栏、设置项、`ZEROTH_SIDEBAR`、渲染 surface 与 smoke 断言全部删除；
  全屏只剩一条内容列。
- ✅ P3：工具卡是 `├─/╰─` 分支 + `✓/✗/◌/●` 状态 + `│` 正文 rail；
  折叠的 read/search 组也带 `✓` 分支；助手文本后用 `│` 接到第一张卡。
  命令头压成**一行**：取第一个 `&&` 链的**最后一段**（`cd … && PATH=… && cargo build`
  读成 `cargo build`）、单行摘要、超宽 `…` 截断；完整命令只在 Ctrl+O。
  输出默认 3 行 + `… +N lines`。统计有意留在 `⎿` 事实行，头部不做第二列。
- ✅ P12：`(ctrl+o to expand)` 同一回合只挂在**最后一张自己挂了提示**的折叠卡上
  （`docs/ui/redesign.md` §1.12）：后一张没有提示时前一张保留，否则整段一条不剩。
  `N shells` 归 F7、footer 去掉品牌同属这一条。另修了队列行的 memo 键——它漏了
  语言、当前工具、秒数与可后台性，换语言/换工具时会返回上一帧的行。
- ✅ P11：全屏工作态的 footer 只有四段（model · cwd · branch · gauge）+ 右缘模式：
  `◈ Zeroth` 只在欢迎屏，`N shells` 移进 F7 agent 条（没有 agent 也占那一行，
  否则计数无处可显）。inline 模式没有 F7，计数仍留在 footer——每个模式恰好一处。
- ✅ P9：卡片矩形规则落地。卡片一旦有底色（diff 的增删行），整张卡的每一行都补
  同一个 ground（`tool::card_ground` + `apply_tool_card_bg`），标题与 `⎿` 事实行
  不再留成裸行；`paint_card_backgrounds` 改为「取行内第一个卡片色板里的底色」，
  行内 `mark_bg` 只是提亮、不再把整行踢出填充，右侧留白填满到边（最右一列仍是
  高对比 rail）。普通命令输出没有 ground，不会被硬套成卡片。
- ✅ P7：回合旁白（C2b）有独立身份——工具前那句用空心 `▹` + 正文色，
  收尾的正式答复仍是 `●`；判别是「这条助手消息之后、下一个用户消息之前还有工具调用」，
  所以纯对话回合不受影响。rail 在旁白处自然断开（旁白 0 缩进、不属于工具段）。
- ✅ P8：已结束的回合把 C3–C7 收成一行 C11（`⎿ Ran N tools · Ns · ctrl+o`），
  单条工具也折叠；有失败时整行红字并把失败数提前；点击这一行原位展开/收起
  （展开身份是回合的第一个工具，走既有的 `full_expanded`）；展开态仍保留
  `Review the current worktree with /diff` 这一步，C7 的 `Worked for Ns` 不再重复。
  点击展开/折叠沿用 `expanded_anchor_top`，被点项不动。
- ✅ P10：流式阅读锚定升格为显式状态——每帧从「本回合回复首行」（`prompt.end`）
  重算 `full_top`，中间插入工具卡/旁白/摘要不漂移；F10 未读指示带上计数
  （`↓ 12 new · Ctrl+End`），离开底部时按尾部增量累加，回底清零。
- ✅ P4：对话/composer/picker 全部用满终端宽度；滚动条贴在屏幕右缘，右侧不再留空列。
- ✅ P6：命令面板/`@`/`?` 已移到 composer 上方，footer 保留；
  palette / `@` / skills 与 shortcuts 都用满 band 宽度；
  `/settings`、`/model`、`/theme`、`/skills`、`/hooks` 等 composer-replacing 页面
  也用满宽度；Ctrl+O 标题改成普通 `Transcript`。
- ✅ P5：状态条是分段的一行——`◈ Zeroth` 品牌（空屏/空历史不重复）、`✻` 模型
  + thinking/speed 后缀、cwd（窄屏压缩成 `…/tail`）、`⎇ branch*`、六格 context
  bar、shell 计数、右缘 pinned mode；溢出先压 cwd，再整段省略，mode 永不丢。
  UI 测试 70 条 footer/live 全绿；smoke 51 已跟到新 bar。
- ✅ 主题：默认 `Theme::Zeroth`（品牌 cyan `#7FE9F5`、紫罗兰 `#C7A6FF`、深靛 ground；
  代码 Dracula）；原 Catppuccin Mocha 条目由它接替，仍是 11 套主题。
- ✅ show_image：全屏滚动对话也放图；`read` 的图片保持文本。删除了 `image_lines`
  里的 `DBG` stderr 输出——它会让 fullscreen 的 buffer diff 永久错位。
- 2026-12-05 全量 smoke：153 passed / 8 failed / 3 skipped；8 个失败均为工作区
  未完成的 provider / login / footer gauge / update WIP（140 116 111 141 33 51 139 136），
  本轮的 156、166、146、111b、57、118、64、107d 等全部通过。
