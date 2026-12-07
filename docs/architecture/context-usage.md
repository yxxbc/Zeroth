# `/context`：上下文窗口去哪了

`/context` 是一页**只读的账本**：下一次请求会带上的每个字节，按类别分账，加上
provider 报告的用量与自动压缩的余量。它不改变任何状态，可以在回合中途打开，打开
期间**实时**刷新。实现分层：形状在 `crates/zeroth-model/src/context_usage.rs`
（渲染器只依赖它，不依赖引擎），计数在 `crates/zeroth-kernel/src/context_usage.rs`
（`breakdown`），活页状态在 `crates/zeroth-app/src/app/context_usage.rs`，绘制在
`crates/zeroth-ui/src/ui/context_usage_view.rs`。

## 分账的类别

`Category` 的顺序就是请求里的顺序：

| 类别 | 内容 |
| --- | --- |
| `SystemPrompt` | 系统提示词，按标题切成可展开的块 |
| `SystemTools` | 内置工具的 schema，**按序列化后的样子**数 |
| `ProjectDocs` | reminder 里的 `AGENTS.md` 指令 |
| `Skills` | reminder 里的技能清单 |
| `AgentTypes` | reminder 里的子代理类型清单 |
| `Secrets` | reminder 里的密名与上下文（**从不含值**） |
| `Messages` | 派生后的对话 |

`Messages` 再拆成可展开的明细行：`Your messages`、`Shell commands`、`App
notices`、`Summary`、`Replies`、`Tool calls`、`Tool results`、`Images`、
`Reminder`。拆分靠**来源**（`TextOrigin`：Typed / Shell / Notice / Attachment /
Summary / Reminder），用户消息整条按用户文本计，再把派生来源从那一份里扣回来，
因此明细相加恰好等于消息总量。

窗口大小已知时，图例末尾再加两行：**Free**（窗口减已用）与 **AutoCompact**
（自动压缩的余量，= 窗口的 90% 处；子代理不自动压缩，故不显示）。没有窗口
（未知模型元数据）时两行都不出现——页面不编造分母。

## 数的是同一个请求

`breakdown` 收到的 `Sources` 就是请求要发送的东西：系统提示词、**恰好这样序列化**
的工具 schema、派生上下文开头的 `<system-reminder>`、派生消息。不是“历史的估算”，
而是“这一次请求的内容”。子代理的会话视图里数的是那个代理自己的提示词、它类型
专属的工具、它的简报与转录。

计数单位是 **provider 的 token**，与页脚 gauge 一致：先从 provider 的用量报告学到
一个校正比（见 `docs/architecture/token-estimate.md`），再乘上去。备忘录缓存的是
**原始估算**，校正在外面套，因此新学到的比例不会迫使重新分词；页面的签名覆盖
会话身份、提示词文本、工具集修订与校正比，变了才重算。

## 刷新与导航

- `/context` 打开页面（内联，替换输入框，不占 overlay）；回合中途也可用，主循环
  每轮在页开着时调一次 `refresh_context_usage`，输入没变时只付几个哈希比较。
- 打开时高亮**最大的类别**；用户用 `↑/↓` 移开之后高亮跟随用户，只有那一行消失
  （类别去世、窗口变未知）才回到最大类别。
- 正文逐行：每个类别一行色块 + 名称 + token 数 + 占比；高亮行下方是它的明细
  （宽终端放右栏，窄终端叠在下面；过长的明细折叠尾部成一行）。
- 顶部的条带按类别分格，格子按份额分配且永不丢失（`allot_cells`）；过阈值后
  出现斜线格；整个窗口越满，条带越暖（琥珀 → 红）。每个主题下类别各有自己的
  颜色。
- `Esc`/`Ctrl+C` 关闭，视图不变——它从来不是 overlay。

## 测试对应

- 分账与文案：`crates/zeroth-kernel/src/context_usage.rs`（提示词按标题切块、
  reminder 各段归位、来源扣减、明细相加等于总数）。
- 页面状态：`crates/zeroth-app/src/app/tests/context_usage.rs`（打开即最大类别、
  变化后重算、高亮保持、工具集变更使签名失效）。
- 渲染：`crates/zeroth-ui/src/ui/tests/context_usage_view.rs`
  （`the_full_page_wears_its_frame_and_every_section`、
  `every_run_on_the_bar_is_its_own_share_of_the_window`、
  `the_share_turns_amber_then_red_as_the_window_fills`、
  `the_page_opens_on_the_largest_category_with_its_parts_beside_the_legend`、
  `a_narrow_terminal_stacks_the_detail_under_the_legend`）。
