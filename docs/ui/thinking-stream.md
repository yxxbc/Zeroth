# 思考流：活着时是一块，结束后是一行

模型的思维链（reasoning / chain-of-thought）在它**正在想**的时候以工具单元格的形状
出现：`● Thinking…` 头 + `⎿` 槽里暗色斜体的正文，圆点随帧闪，标签**流光**。相位一
结束，这个形状整个消失，只留一行无子弹的
`Thought for 3s · 228 tokens (ctrl+o to expand)`——dim，与 `Done for Ns` 同一套
"回合元信息"的装扮。理由很简单：**重量与动效属于还在发生的事**，已经想完的东西是
旁白。实现：`crates/zeroth-ui/src/ui/reasoning.rs`，提交与节拍在
`src/tui/stream.rs`。

## 三种形态

| 位置 | 形态 |
| --- | --- |
| 流式条（相位进行中） | `● Thinking…` 头 + 正文（暗色斜体，`⎿` 槽折行） |
| 回滚区 / 重绘（已提交） | 一行 `Thought for …`（无子弹、全 dim） |
| Ctrl+O 转录（展开） | 标签行 + 完整思维链（dim、无底色，空白边缘裁掉、段间空行保留） |

**任何提交行都不含思维链正文**——`reasoning_lines` 只为历史生成那一行。这保证了
两种视图的关系与工具调用完全一致：内联折叠、Ctrl+O 展开。想完的正文留在
`Reasoning` 历史项里，Ctrl+O 才读它；因此它跨 `/resume` 保留，也进 rollout。

## 一行上的数字

- `Thought for {elapsed}`：本相位从 `ThinkingStart` 到结束（`ThinkingEnd`、Esc 中断、
  后端错误——三个出口走同一个 `settle_reasoning`）。
- `· {n} tokens`：该相位的思维 token 数；未知时整段隐藏，而不是显示 0。
- `(ctrl+o to expand)`：宽度不够时最先被牺牲。

## 与回复的顺序

模型可以在开始作答**之后**再想一段。所以：

- **先冲刷再插入**（不定式 4）：相位出现时，把其前的助手文本定稿；相位结束时同理，
  再追加 `Reasoning` 历史项。否则单元格会插进正在流式的那段文字里，历史与回滚区
  顺序不一致，缩放重绘会重排。
- **先重钉再提交**（不定式 3）：提交单元格会移除活块的行，盒子不能因此抬离底部。
- 相位**没有产出任何文本**（显示关闭，或后端没发正文）时什么都不做——不冲刷、不
  记录、不分割段落。

## 显示开关

`/settings` 的 **Hide thinking**（`ZEROTH_SHOW_THINKING=0`）在**每个相位开始时读一
次**，所以中途切换立即作用于下一个相位：

- 显示关闭：不打开活块、相位不分割回复（隐藏的相位没有可见的头，分开就没有理由），
  也**不记录** `Reasoning` 项（`settle_reasoning` 见到空正文就退出）。Ctrl+T 的选择
  （下一次请求的 thinking 模式）与它是两件事。
- 显示打开：正常记录。即使相位最终为空，分割已发生——头是可见的，所以那是诚实的
  分割（真实后端只在有 reasoning delta 时才开相位）。

`ThinkingChunk` 无论显示与否都计入本回合的 token 统计，只是不渲染。

## 与工具组的关系

思考相位会打断读/搜批次：组外的思考保留自己的一行，组**内**的思考在组闭合后只留
组那一行（`docs/ui/tool-groups.md`）。这是同一个原则——已经发生的事不该继续占屏。

## 测试对应

`crates/zeroth-ui/src/ui/tests/reasoning.rs`：

- 折叠行：`the_collapsed_line_reads_thought_for_elapsed_tokens_and_the_expand_hint`、
  `the_collapsed_line_hides_an_unknown_token_count`、
  `the_settled_line_carries_no_bullet`、`the_settled_line_is_dim_throughout`、
  `the_live_block_is_one_header_row`、`a_long_think_never_grows_the_collapsed_block`。
- 展开：`the_transcript_expands_the_whole_chain_of_thought`、
  `the_expansion_drops_the_thoughts_blank_edges_but_keeps_its_paragraph_breaks`、
  `the_transcript_label_is_the_same_dim_line_with_no_background`、
  `a_thought_closing_on_blank_lines_sits_one_blank_row_above_the_next_cell`。

提交路径与顺序：`crates/zeroth-app/src/app/tests/reasoning.rs`；
端到端：`scripts/smoke/phases/066-thinking.sh`。
