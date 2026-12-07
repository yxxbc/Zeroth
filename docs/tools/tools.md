# 工具：模型看到的 schema、延迟加载与执行

工具定义（JSON Schema）在 `crates/zeroth-tools/src/specs.rs`；执行器分在各自的
`zeroth-tools-*` crate；调用如何在循环里跑在
`crates/zeroth-kernel/src/agent.rs`。描述文字本身就是**提示工程**——模型怎么用它，
取决于这里怎么写。参数 Schema 是 OpenAI 兼容提供方都接受的 Structured Outputs
子集。

## 首轮给什么

`tool_specs()` 是基础集：`bash`、`read`、`write`、`edit`、`grep`、`glob`、
`bashsend/bashwait/bashkill/bashlist`、`show_image`。

然后按会话能力追加（每一项都有自己的文档）：

| 来源 | 追加 | 文档 |
| --- | --- | --- |
| 有后台登记表 | bash 的四个伴随工具（在场上有会话时才**下发**） | `docs/tools/bash-tools.md` |
| 有子代理注册表 | `agent` + 四个伴随工具（仅主代理） | `docs/agents/agent-tool.md` |
| 任务清单 | `taskcreate/taskget/tasklist/taskupdate` | `docs/tools/task-tools.md` |
| 记忆 | `remember` | `docs/state/agent-memory.md` |
| 技能 | `skill`（且只在有技能加载时） | `docs/tools/skills.md` |
| 网页 | `web_search` / `web_fetch` | `docs/tools/web-search.md` |

## 延迟工具（`toolsearch`）

一次请求里塞进二十多个 schema 是实打实的 token 成本，而大多数回合只用其中三四个。
所以一部分工具被**推迟**（`is_deferred_tool`）：

- `bashsend` / `bashwait` / `bashkill` / `bashlist`
- `agentsend` / `agentkill` / `agentlist`
- `taskcreate` / `taskget` / `tasklist` / `taskupdate`
- `web_search` / `web_fetch` / `remember`

它们不在首轮数组里；取而代之的是 `toolsearch`，描述里列出可用的名字。模型调用
`toolsearch("web")`（或 `*`）之后，匹配到的 schema 被加载进**后续**请求
（`search_deferred_specs` 做名字/关键词匹配，只加载一次）。结果文本与上述描述一致：
先看 schema 再调用。

例外是**当场需要**的：`bash` 留下一个会话时四个 bash 伴随工具立即进入下一次请求
（`promote_session_companions`），`agent` 的伴随工具在启动/恢复代理时同样下发——
不然模型得先花一步去加载一个它刚刚才需要的东西。

## 工具单元格的标题

每个调用在界面上是一个单元格，标题由 `summarize_call`（`crates/zeroth-tools/src/
summary.rs`）生成：`● Bash(npm test)`、`● Read(src/main.rs)`、`● Edit(file, +3 −1)`。
显示名用 `display_name`（`taskcreate` → `TaskCreate`）；文件路径按会话的路径显示规则
在绘制时再处理（`docs/tools/tools.md` 的 *Path display*）。参数摘要是**为读的人写
的**：命令取最后一段 `&&`，路径取相对形式，超宽加 `…`。

## 输出与上限

- 单次工具输出最多保留 **64 KiB**（`TOOL_OUTPUT_MAX_BYTES`）：长输出的开头与结尾都在，
  中间标出丢了多少（`docs/tools/bash-tools.md`）。
- 搜索类每一行最多 **300 字符**（`TOOL_ROW_MAX_CHARS`），超出折成 `…`。这两个数在
  `crates/zeroth-tools/src/output.rs` 定义一次，工具描述、实现与测试读同一个数——
  改一处忘另一处会被测试抓住。
- 退出码：`bash` 输出以 `Exit code: N` 开头；零且无输出时写 `(no output)`。

## 权限、钩子与并行

每次普通调用在**执行之前**过权限门（`docs/state/permissions.md`）与 `PreToolUse`
钩子（`docs/tools/hooks.md`）；被拒绝的调用**绝不到达执行器**，结果与状态仍被记录。
同一轮的多个调用并行执行（`run_agent_parallel`），结果按**调用顺序**回填，而不是
完成顺序——模型看到的世界因此是确定的。

## 测试对应

- Schema 与延迟加载：`crates/zeroth-tools/src/tests.rs`
  （`partition_initial_specs_and_search_deferred_specs`、
  `the_search_descriptions_match_what_the_tools_do`、
  `a_search_stays_serial_because_its_cooldown_is_shared`、
  `is_deferred_tool` 的名单断言）。
- 标题与显示名：同一文件的 `display_name` / `summarize_call` 断言（
  `assert_eq!(display_name("agent"), "Agent")` 等）。
- 循环、拒绝、并行批：`crates/zeroth-kernel/src/agent/tests.rs`。
- 工具集按类型提供：`crates/zeroth-kernel/src/backend/tests.rs`。
