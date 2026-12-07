# 离线后端（dummy）

`ZEROTH_DUMMY=1`（或没有可用模型时的首启演示）让会话跑在 `DummyAi` 上：不需要
真模型、不需要网络，就能把每个 UI 能力演一遍，而且节奏足够确定，冒烟套件可以
对它断言。它**不是**模型：没有推理能力、不会真的执行工具——`Read`/`Bash` 是一条
脚本化的 `ToolStart`/`ToolEnd`，权限演示则在真实的 gate 上阻塞，好让界面走完
它的交互。

代码在 `src/stream/dummy/`，四个文件刻意分开：

| 文件 | 职责 |
| --- | --- |
| `scenario.rs` | prompt → 哪一出戏的**有序表**；加一出戏 = 加一条 + 写一个回合函数 |
| `script.rs` | 固定台词（表格、diff、交接句）与流式辅助 |
| `turns.rs` | **纯**回合（`Cue → Vec<StreamEvent>`），测试可以逐事件走 |
| `gated.rs` | 在权限/提问闸门上暂停的回合 |

## 场景表

`SCENARIOS` 的顺序就是匹配顺序，越窄的 cue 越靠前；表尾那条匹配一切，所以
`select` 对任何 prompt 都是全函数。`Cue` 提供三种判断：

- `mentions("table")`：prompt 里出现该词（不分大小写）；
- `starts_with(marker)`：给机器生成的请求用（比如 `/compact` 的总结 prompt），
  模糊匹配会把用户真在问同一话题的问题也劫走；
- `images()`：这一回合贴了几张 Ctrl+V 图片。

每条记录另带一个**只有测试编译**的 `name` 和一个必须选中它的示例 prompt。测试
会拒绝被前一条 cue 遮住的记录，也会拒绝没有示例的新记录——加戏的人不会悄悄
写出一条永远走不到的分支。

四种 `Play`：

- `Script`：纯事件序列，离线测试直接走 `turn_events(prompt, images)`。
- `Gated`：在真实 `PermissionGate` 上等，适合审批的选项、Tab 改写、auto 分类。
- `Asked`：在 `AskGate` 上等，`AskUserQuestion` 的表单往返。
- `Agent`：需要 agent 注册表在场，用来演子代理与它自己的权限提示。

`select` 只在对应的闸门/注册表挂上时才考虑这些记录；`turn_events` 什么都没挂，
于是**任何 prompt 都落进 `Script`**——这条性质让离线测试永远确定。需要“卡在
提示上”的相位走 `DummyAi::spawn`（`scripts/smoke.sh` 用的就是它）。

## 节奏

`DummyAi` 按人类可读的节奏推流，常量在 `mod.rs`：

| 常量 | 缺省 | 用途 |
| --- | --- | --- |
| `STARTUP_DELAY` | 3 s | 首帧之前的停顿，模拟思考；`ZEROTH_STARTUP_DELAY_MS` 可覆盖，测试用很短的 |
| `CHUNK_DELAY` | 45 ms | 每个文本片段 |
| `TOOL_DELAY` | 450 ms | 工具单元格在运行与完成之间 |
| `THINK_CHUNK_DELAY` | 150 ms | 推理片段 |

取消标志在每个 `nap` 之间检查：Esc 之后不再有事件，回合安静地结束，而不是把
剩余脚本一股脑推完。

## 加一出戏

1. 在 `turns.rs`（或 `gated.rs` / `agent.rs`）写一个回合函数；
2. 在 `SCENARIOS` 里按具体度插一条 `Scenario`，给它 `#[cfg(test)] name` 与一个
   能唯一选中它的示例 prompt；
3. 跑 `crates/zeroth-kernel`/`src/stream` 的测试：示例与唯一性由表自身验证；
4. 如果是用户可见的演示，把它写进 `src/stream/dummy/script.rs` 的台词并在冒烟
   相位里断言（那里的字符串就是产品文本）。

## 测试对应

- 场景表的覆盖与唯一性：`src/stream/tests/scenario.rs`
  （`every_scenario_is_reachable_by_its_example`、`scenario_names_are_unique`、
  `the_last_scenario_really_catches_everything`；另有
  `a_gated_scenario_is_only_selected_when_a_gate_is_attached`）。
- 纯回合的逐事件形状：`src/stream/tests/dummy.rs`（含默认回合、表格、并行批、
  子代理组、gated 往返）。
- 端到端：`scripts/smoke.sh` 的全部相位都跑在 dummy 上；`ZEROTH_DUMMY=1` 也
  是 README 的首启体验。
