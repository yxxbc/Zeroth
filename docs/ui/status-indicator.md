# 状态行与转圈：一行说清“在做什么、多久、多少 token”

输入框上方那一条：

```text
(●•·   ) Pondering… (12s · ↓ 1.2k tokens · esc to interrupt)
```

三部分：**转圈**（spinner，样式可换）、**流光动词**（每 30 s 换一个）、
**指标**（耗时、token、必要时重试/断网/等待时限）。实现：`crates/zeroth-ui/src/ui/status.rs`，
样式与动词表在 `crates/zeroth-ui/src/ui/spinner_view.rs`、
`crates/zeroth-app/src/app/spinner.rs`、`crates/zeroth-model/src/types.rs`。

## 转圈

- 默认 **gravity**：一颗球沿盲文轨道跳跃，到墙边反弹。目录里还有 `comet`（最初的
  Larson 扫描）、`wave`、`sparkle`、`dots`、`blocks`（吉祥物的象限方块）、`pulse`
  （工具子弹的呼吸）、`bars`、`line`（无特殊字形的字体用 ASCII）。
- 选择存进 `{config_home}/spinner.json`（`{"spinner": "gravity"}`），坏文件按默认
  启动——偏好文件不能阻碍启动。
- `/spinner` 是**活页**：列表里选中哪一行，页顶的样板就按那个样式转，所以挑选时
  看到的就是选中后的样子。它与 `/theme` 同一套选择器布局（边框、`❯` 搜索行、
  `(n/total)`、五行窗口），但内容在动，因此签名按行而**冻结**（`docs/ui/view-flow.md`）。
- 每个样式**逐帧确定**：帧由边界传入的 `elapsed`（亚秒精度）算出，而不是读进程
  时钟——测试与录制因此可重复。

## 动词与流光

- 十个动词成对出现：`Working/Worked`、`Generating/Generated`、`Pondering/Pondered`、
  `Cooking/Cooked`、`Brewing/Brewed`、`Crunching/Crunched`、`Conjuring/Conjured`、
  `Churning/Churned`、`Computing/Computed`、`Synthesizing/Synthesized`。
- 一个回合从**上一次用过的下一个**开始（`App` 的动词游标），每 30 s（`VERB_ROTATION`）
  换下一个；回合结束时摘要用**最后戴过的那一个的过去式**：`Worked for 12s`。
  确定性（不用随机数），所以演示有变化而测试仍可断言。
- 动词本身走**流光**：静息色是标题的那道渐变（按动词宽度铺开），一条升余弦亮带
  周期性地扫过。这是纯函数：相位来自传入的 `elapsed`。**只用于实时区域**——把这些
  span 提交进回滚区会把扫动永久冻结在半途。
- `!` shell 回合不显示状态行：它的耗时在 `⎿ Running… (Ns)` 预览里；`/compact` 用固定
  动词 `Compacting…`，不轮换。

## 指标子句

按出现顺序，每段都省到不再需要为止：

| 子句 | 何时出现 |
| --- | --- |
| `({elapsed}s)` | 总是（`format_elapsed`：一分钟内只写秒，之后 `1m 2s`、`1h 1m`） |
| `· ↓/↑ {n} tokens` | 本回合有 token；箭头区分输入/输出方向 |
| `· retrying {n}/{max}` | 重试中（`docs/providers/offline.md`） |
| `· wait {duration}` | 被等的东西有明确时限时（`format_timeout`：`2m`、`1m 50s`、`1.5s`——时限整体读，不写 `2m 0s`） |
| `· esc to interrupt` | 可中断时；宽度不够时最先被牺牲 |

提交成历史后同一行换成压暗的摘要：`✻ Worked for 12s`，后面接 `· N shells still
running`、`· ↑/↓ tokens` 等实际发生的子句。摘要里的动词是静态字符串（从
`STATUS_VERBS` 反查），rollout 因此能原样恢复。

`/settings`、`/model` 等整页菜单替换输入区时，状态行**保留在它们的上方**（预览
让位、状态不让位——用户要知道回合还在跑，`docs/ui/table-streaming.md`）。

## 测试对应

- 文案与样式：`crates/zeroth-ui/src/ui/tests/status.rs`
  （`status_line_just_submitted_shows_only_the_verb_and_seconds`、
  `status_line_humanizes_a_long_elapsed_into_minutes_and_seconds`、
  `status_line_shows_thinking_only_while_thinking`、
  `format_elapsed_*` / `format_timeout_*`）。
- 动词轮换与摘要用过去式：`crates/zeroth-model/src/types.rs` 的
  `StatusVerb::at` 测试；应用侧 `crates/zeroth-app/src/app/tests/` 的回合测试。
- 选择器：`crates/zeroth-ui/src/ui/tests/spinner_view.rs`。
- 端到端：`scripts/smoke/phases/066-thinking.sh`、`110-spinner.sh`、
  `135-spinnercell.sh`。
