# 子代理定义（`agents/*.md`）

`agent` 工具的 `subagent_type` 指向一份 Markdown 文件。文件决定这个类型叫什么、
给模型看的一句话简介、它跑在哪个模型上、它能用哪些工具，以及它的人设。工具本身
的用法见 `docs/agents/agent-tool.md`。

## 文件格式

YAML frontmatter 加可选正文：

```markdown
---
name: reviewer
description: Reviews a diff and reports risks; use after a change is complete.
model: inherit
tools: Read, Grep, Bash
---

You are a careful reviewer. Read the diff before judging it. …
```

| 键 | 作用 | 缺省 |
| --- | --- | --- |
| `name` | 即 `subagent_type`；缺省取文件名主干 | 文件主干 |
| `description` | 清单里的一句话，帮助模型挑类型 | 空（仍会列出） |
| `model` | `inherit` 用会话模型；其他值是该类型固定使用的模型 id | `inherit` |
| `tools` | 工具白名单：展示名、线上名、`*` 结尾的通配 | 全部 |

`tools:` 接受三种写法（逗号分隔、`[Bash, Read]`、YAML 块序列），因为差别是作者
的书写习惯而不是意图。匹配大小写不敏感；`task*` 覆盖所有 task 工具；一个 `*`
（或空值）表示全部工具。

正文（去掉 frontmatter 之后的内容）**替换**该类型的基础人设，而不是追加：一个
自带人设的类型因此不会被会话的通用提示词稀释；没有正文时沿用会话的基础提示词。
两者都会再叠上一段 `<system-reminder>` 说明可用类型与工具（`agent_section`、
`listing_sections`）。

## 从哪来

搜索顺序（`subagent::agent_roots`，**先到先得**，同名后来者被遮蔽）：

1. `{cwd}/.zeroth/agents`
2. 项目根（最近的 `.git`，且不等于 cwd）的 `.zeroth/agents`
3. `{config_home}/agents`（通常 `~/.zeroth/agents`）

`ZEROTH_AGENTS_DIR` 一旦设置，**取代**整个列表——测试与自包含运行因此只读自己
的目录。启动时把内置的 `general-purpose`/`explore` 播进用户目录（已存在的文件
不动，编辑过的默认值保留），让默认类型是可编辑的文件而不是二进制里的一个
`match`；运行时若文件缺失，内置副本仍以最低优先级兜底，`general-purpose` 因此
永远存在。

**刻意没有** `.claude/agents`：`SKILL.md` 是惰性文本，而代理文件会选模型、选
工具白名单，悄悄继承别的产品的代理会改变任务使用的模型和它能碰的东西。

## 解析错误

坏的 frontmatter、读不了的文件不会让整个会话失去其余定义：错误被**收集**，
启动时提示、运行中每轮重扫只对“新出现的错误”再提示一次。一个类型解析失败时它的
名字不被占用，其他根里的同名定义（或内置兜底）仍可用。

## 清单与预算

模型看到的是一行一个类型：

```text
- explore: Read-only search agent for broad fan-out searches… (Tools: …)
- general-purpose: … (Tools: *)
```

清单有字符预算。超预算时先均分截短 `description`，再退化成只留 `- name (Tools: …)`
——但**类型一个都不丢**：看不见的类型就无法被选中，而 `(Tools: …)` 后缀很短，
始终保留，因为“有哪些工具”是选择类型的另一半依据。

## 工具白名单的执行

白名单不只在“给模型看哪些 spec”处生效，还在**执行处**再查一次
（`AgentTools::allows`）。模型可以点名一个它从未拿到过的工具（有些提供方会直接
透传调用），这时返回的是**可恢复错误**，说明是哪个类型少给了它什么
（`withheld_tool_message`），代理可以在同一轮里另寻他路。未知的 `subagent_type`
同样以可恢复错误列出可用类型，而不是悄悄退回 `general-purpose`。

## 测试对应

- 解析、白名单语法、清单降级、提示词拼装：`crates/zeroth-kernel/src/subagents.rs`
  的单元测试（`an_allowlist_admits_its_own_names_case_insensitively`、
  `the_summary_is_the_allowlist_as_written`、
  `a_withheld_tool_names_itself_and_the_type_that_lacks_it` 等）。
- 根的优先级与 `ZEROTH_AGENTS_DIR`：`crates/zeroth-kernel/src/subagent.rs`
  （`the_roots_run_cwd_then_project_then_config_home` 等）。
- 工具集与简报确实按类型提供：
  `crates/zeroth-kernel/src/backend/tests.rs`
  （`a_subagents_tool_set_follows_its_types_allowlist`、
  `a_types_briefing_follows_its_tools_allowlist`）。
