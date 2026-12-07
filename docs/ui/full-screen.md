# 全屏与内联：两种 viewport

`zeroth` 有两种拥有终端的方式，由 `src/term.rs` 的 `Viewport` 决定：

| 模式 | 会话在哪 | 进入方式 |
| --- | --- | --- |
| **Inline** | 终端自己的 scrollback 里（已提交的行） | `--inline`、`ZEROTH_TUI=inline` |
| **Full**（默认） | 整个 alternate screen，应用每帧从头画 | 默认、`--fullscreen`、`ZEROTH_TUI=full` |

`ZEROTH_TUI` 是**值选择器**，不是真值门控：`full`/`inline` 含义明确，**其它任何值
都表示不作请求**——拼错会落到默认值而不是报错，绝不会把用户困在他不想要的模式里。
CLI 的 `--inline`/`--fullscreen` 优先于环境变量，两者都不给才用默认。

## Inline：自定义的、可增长的内联 viewport

ratatui 自带的 `Viewport::Inline(h)` 在启动时固定高度（字段私有，`Terminal::resize`
会复用它），内联区域因此永远不能长大。本仓库在 `CrosstermBackend` 之上自己维护一个
很小的 viewport，复用 sink 的 cell→ANSI 绘制、向上滚动（把最旧的行推进真实
scrollback）与清屏，但**自己记账** viewport 矩形，于是每帧都能把它重新钉到新的高度。

两个操作：

- `insert_before` 把已完成的对话行**排队**，等写入 viewport 上方；真正的写在下一帧
  `draw`/`reflow` 里、与实时区域重绘**同一次同步更新**中完成（先画后清，tmux 安全）。
- `draw` 刷新排队的行、把 viewport 重新钉到新高度、**顶部锚定**（向下生长，只有会
  溢出底部时才整屏上滚，并清掉收缩腾出的行）、重绘实时区域、放好硬件光标——一次
  原子帧。scrolback 增长与盒子重绘因此不会出现“已提交但盒子缺失”的中间态
  （流式闪烁）。

这一模式里 compaction、工具组、长输出都靠**滚动缓冲**承载内容；代价是随机访问
（回看很远的历史）交给终端自己。

## Full：拥有屏幕

`init_full` 用与 inline 相同的 raw mode、启动查询和模式进入，然后切到 alternate
screen，把整个终端作为 viewport。每一帧由调用方**合成**并从 `App`/历史绘制，像
overlay 一样做 diff 绘制（`draw_full`）。会话**不再提交到 scrollback**：对话本身
就是屏幕上的内容，滚动由应用处理。Ctrl+O / Ctrl+D / `/resume` 这些页面仍用同一套
overlay 切换（唯一区别是它们不再“离开”全屏，而是切换背后的页面）。

`ALT_SCREEN_ACTIVE` 在整个会话期间保持为 true，因此 panic hook 与 `restore` 都会
像 overlay 一样离开 alternate screen——崩溃不会把用户留在没有提示符的黑屏里。

## 阅读位置：锚在答复的首字

全屏模式下视口停在哪儿由**内容位置**决定，不由行号——中间插进工具卡、旁白或折叠
摘要时行号会变，内容位置不会。规则（`src/tui/view.rs` 的 `update_turn_top_anchor`）：

- **只看答复**。一个用了十个工具的回合，回合开头是用户提问，答复在十张工具卡
  下面；把回合开头留在屏顶等于让人先读一遍过程。所以自动锚定落在**本回合答复的
  首行**：正在流式时是流式段起点，答复已落地时是那条助手消息。工具段在它上面
  收成一行（`docs/ui/redesign.md` §1.3.4）。
- **答复超过一屏才锚**。答复短到一个屏幕放得下时，起点落到底部钳位之下，视图
  直接回到底部（跟随尾部）——不在上方留白，也不把短答复顶到屏幕最上面。
- **过程一开始就让位**。答复之后又开始调工具、思考或出旁白时，锚点立刻释放、
  视图回到跟随尾部——否则从别的标签页切回来的人会看到停在原处的旧画面，新调用
  全在视口下方。同一回合里**下一段**长答复仍会重新从首字锚起。
- **用户动手即释放**。一旦滚动（视口不再是跟随状态），本回合余下时间不再自动
  锚定；新回合开始才重新允许。被用户滚走后，同一回合不会再把视图拽回答复顶部。
- 当前回合的**提问行**会被钉在滚动区上方（`docs/ui/conversation-tool-details-and-pin.md`），
  所以答复首字是滚动区的第一行——提问与答复各自待在自己的位置。

## 共同的保证

两种模式共用同一批不变量（`AGENTS.md` 的 UI 不变量）：

1. **一帧是原子的**：同步更新括号之内，绝无中间态。
2. **光标只在最终位置显示**：每帧主题期间隐藏，定位后再 Show；不显示光标的帧
   （权限提示、菜单）跳过 Show。这样 resize/`/clear` 归位时不会拖出 cursor-trail。
3. **overlay 覆盖期间提交的内容不会丢**：inline 模式下它们**排队**在这里，返回时
   一次 `draw` 冲进实时区域上方；`reflow`（resize、`/clear`、历史回退）丢弃队列
   并清除重建尾部，因为它会从历史里重新生成全部内容。
4. **启动失败终端原样**：raw mode 精确恢复，连 macOS 的 `PENDIN` 位都清了
   （`stty -g` 前后一致）。
5. **图片只在固定表面绘制**：alternate screen 上滚动帧不预留图片格子
   （`docs/ui/images.md`）。

## 冒烟套件为什么跑在 inline

冒烟相位靠终端**已提交的历史**（tmux `capture-pane -S`）读结果；alternate screen 没有
scrollback。所以套件刻意设 `ZEROTH_TUI=inline`，164 个相位里有 107 个用 `-S`。
要删除 inline 模式，必须先把这批相位迁移到读屏幕而不是读 scrollback——这是一次
迁移，不是删一个设置。

## 测试对应

- 值选择器：`src/term.rs` 的 `viewport_value` 单元测试（`full`/`inline`/未知值）。
- 边界行为（帧原子性、重钉、光标、恢复、overlay 积压）：`scripts/smoke.sh` 与
  `scripts/smoke/phases/` 的对应相位（内联布局、Ctrl+O 往返、resize、`/clear`），
  以及 `tests/` 下的集成测试；`src/term.rs` 是 I/O 边界，按项目约定由 smoke 验证。
- 全屏 UI：`scripts/smoke/phases/156-fullscreen.sh`。
