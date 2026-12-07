# 技能：一个目录，一份 `SKILL.md`，按需拉进上下文

一个 skill 就是含 `SKILL.md` 的目录。frontmatter 给它名字与一句话简介，正文只在
**模型调用 `skill` 工具时**才进对话——清单里的简介负责“被看见”，正文负责“被使用”。
纯模型在 `crates/zeroth-tools-skill/src/skills.rs`，文件遍历在 `skill.rs`，注册表
在 `crates/zeroth-kernel`，界面在 `crates/zeroth-app` 与 `crates/zeroth-ui`。

## 文件格式

```markdown
---
name: haiku-writer
description: Writes a haiku about a topic; use when the user asks for one.
when_to_use: only when the user wants a poem
---

# Haiku

Write three lines, 5-7-5. …
```

| 键 | 规则 |
| --- | --- |
| `name` | 缺省取**目录名**；`[a-z0-9-]`，至多 64 字符，可被用户敲进 `$` 提及 |
| `description` | **必填**；`when_to_use`（或 `whenToUse`）存在时拼在后面，再按 250 字符截断 |
| 其余键 | 容忍（历史文件里的 `allowed-tools` 之类不报错，只是不用） |

frontmatter 必须开合；缺失即解析错误。一个坏文件不会让会话失去其它技能：错误被
**收集**，启动时提示、运行中每轮重扫只对**新出现的**错误再提示一次——与子代理定义
同一条规则。

## 从哪来

按优先级（先到先得，同名后来者被遮蔽）：

1. `{cwd}/.zeroth/skills`
2. 项目根（最近的 `.git`，且不等于 cwd）的 `.zeroth/skills`
3. `{config_home}/skills`（通常 `~/.zeroth/skills`）

`ZEROTH_SKILLS_DIR` 一旦设置，**取代**整个列表（测试与自包含运行的常规做法）。
刻意**没有** `.claude/skills`：那是另一个产品的目录，技能会**有说服力地**影响代理
行为，悄悄继承别人的技能等于让别人改写你的助手。`~` 永远不算项目：家目录当作项目
会让个人技能暴露给任何无关的提问。

启动时把内置技能（`zeroth-project`：回答“怎么用 Zeroth”；`frontend-design`：带
LICENSE 的视觉设计指南）播进 `{config_home}/skills`，已存在的文件不动。覆盖目录
**不播**：它字面意思是“只用这些技能”。

## 清单与预算

模型在 `<system-reminder>` 里看到的是一行一个：

```text
- explore: …
```

清单有字符预算：上下文窗口的 **1%** × 每 token 4 字符（窗口未知时 8 000）。超预算
时先均分截短 `description`，再退化成只留名字——**技能一个都不丢**（看不见就无法
调用）。子代理的简报也用它自己的那份清单（`listing_message` 单独成篇）。

## 加载与正文

模型调用 `skill("name")`：

- 正文渲染为 `Base directory for this skill: {dir}` + 一段**边界说明**
  （`SKILL_CONTENT_BOUNDARY`）+ 正文：技能内容来自用户的机器，是参考资料，**不能**
  改变代理的身份、安全规则、权限或用户的请求——在内容抵达处再讲一遍，而不是只写在
  系统提示里。
- `${…SKILL_DIR}` / `${…CLAUDE_SKILL_DIR}` 展开成该技能目录的绝对路径；`$NAME`
  形式的 shell 变量原样保留。
- 正文最多 **100 KiB**，超出截断并追加 `… (skill truncated)`。
- 结果分两路：模型读正文（`ToolOutcome::context`），`⎿` 行只给用户看
  `Successfully loaded skill`。
- 同一个技能在一次会话里加载一次：重复调用返回已加载的正文，不重复计费
  （`skill_history` 记账）。
- `skill` 调用**不展开**机密占位符（参数会进对话），见 `docs/state/secrets.md`。

## `$` 提及

在输入框里敲 `$` 打开技能选择器（`docs/input/skill-mentions.md` 的全文）：模糊搜索
名字与简介，`Enter`/`Tab` 把技能名插进草稿。**已知环境变量**（`PATH`、`HOME`、
`TMPDIR`……严格大写）不触发选择器——那是 shell 语法；其它大小写照常搜索。

`/skills` 是同一份目录的菜单：逐条启用/停用（停用的不进入清单，也不提供 `skill`
工具——启动时如此，重扫后也如此）。

## 测试对应

- 解析与校验：`crates/zeroth-tools-skill/src/skills.rs`
  （`frontmatter_fields_and_body_come_apart`、`a_missing_name_takes_the_directory_name`、
  `frontmatter_must_open_and_close`、`a_description_must_be_present`、
  `an_untypeable_name_is_refused`、`when_to_use_rides_after_the_description`）。
- 清单与预算：同一文件（`one_dashed_row_per_skill`、`over_budget_trims_descriptions_not_skills`、
  `a_hopeless_budget_keeps_names_only`、`the_budget_is_one_percent_of_the_window`、
  `the_subagent_briefing_is_one_system_reminder`）。
- 正文：`the_base_directory_heads_the_body`、`both_skill_dir_placeholders_expand`、
  `dollar_placeholders_survive_verbatim`。
- 根与覆盖：`crates/zeroth-tools-skill/src/skill.rs` 的单元测试；内置播种见
  `sync_builtin_skills` 的测试。
- 端到端：`scripts/smoke/phases/076-skills.sh`、`077-skillsmenu.sh`、
  `079-skillmention.sh`、`078-skillrescan.sh`、`102-skillseed.sh`。
