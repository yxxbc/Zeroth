# Hooks：用户自己的命令，接进工具循环

一句话：`hooks.json` 里的事件 → shell 命令 → 它的输出决定这次调用能不能跑、模型
能不能看到额外上下文。纯逻辑在 `crates/zeroth-model/src/hooks/`，执行在
`crates/zeroth-kernel/src/hooks.rs`，启动时的信任审查在 `src/tui/trust.rs`。

## 文件在哪

- 用户级：`{config_home}/hooks.json`（`ZEROTH_HOOKS_FILE` 可覆盖整个路径）；
- 项目级：`{项目根}/.zeroth/hooks.json`，只在 `ZEROTH_PROJECT_CONFIG` 开着时读；
- 两者合并时**项目在后**（后写覆盖先写），每个 handler 记住自己来自哪个文件，
  拒绝的单元格因此能指名那个文件。

关掉：`ZEROTH_HOOKS=0`（`/settings` 的 Hooks 行是同一个开关）。

```json
{
  "hooks": {
    "PreToolUse": [
      {
        "matcher": "Bash",
        "hooks": [{ "type": "command", "command": "./guard.sh", "timeout": 10 }]
      }
    ]
  }
}
```

## 事件

十四个，线上名称既是 `hooks.json` 的键，也是 payload 里的 `hook_event_name`：

| 事件 | 能做什么 |
| --- | --- |
| `PreToolUse` | 放行 / 拒绝 / 转问用户 / 改写输入 |
| `PostToolUse` | 拦截，或给模型补上下文 |
| `PostToolUseFailure` | 同上，但只覆盖**失败**的调用 |
| `PermissionRequest` | 代替用户审批某次调用 |
| `Notification` | 仅观察（提示已出现在屏幕上） |
| `UserPromptSubmit` | 拦截提示词，或追加上下文 |
| `SessionStart` / `SessionEnd` | 会话打开 / 正在关闭 |
| `Stop` | 模型停止作答——**可以让它继续** |
| `StopFailure` | 本轮以错误结束，仅观察 |
| `SubagentStart` / `SubagentStop` | 子代理；`Stop` 那条也可以让它继续 |
| `PreCompact` / `PostCompact` | 摘要回合前后 |

不认识的事件名照常加载，永远不触发——配置里出现别家的 `FileChanged` 不该让整个
文件读不进来。

## 匹配

- `matcher` 缺失、空串或 `*` 匹配任何查询；写成别的就是对一个串做匹配。
- 只有"匹配的是工具名"的那几个事件（`PreToolUse`、`PostToolUse`、
  `PostToolUseFailure`、`PermissionRequest`）会额外认我们的工具拼写
  （`hooks::matcher::claude_code_alias`）；其余事件匹配的是代理类型、来源之类，
  没有可借用的别名。

## 跑一次 hook 的规矩

- **只实现 `type: "command"`**；其他类型解析后跳过。
- **一律在 `sh` 下跑**。`shell: "bash"` 可以接受，`powershell` 跳过并警告。
- **带 `if` 条件的一律跳过并警告**：那是别家的权限规则预过滤，不求值就执行等于
  超出作者划定的范围。
- **`async: true` 解析但忽略**：v1 的 hook 全部同步。
- **超时**：`timeout` 秒；缺省 `CommandHook::DEFAULT_TIMEOUT_SECS` = **600**（十分钟）。
- **与终端分离**：hook 子进程走 `subprocess::spawn_shell_with`，试图读 `/dev/tty`
  的 hook（误入的 `sudo`）会快速失败，而不是在实时区域上打印、和事件循环抢键盘。
- **阻塞期间要能被 Esc 打断**：等待循环按 20 ms 轮询取消令牌，与 `llm::exec` 同节奏。

## 回答怎么读

hook 在 stdout 上写一个 JSON 对象（或纯文本 = 一条消息）。关键是 `decision`：

| `decision` | 含义 |
| --- | --- |
| `block` | 拒绝这次调用，`reason` 给模型看（必须带理由） |
| `deny` | 新版写法，等价于拒绝；可带 `permissionDecisionReason` |
| `approve` | 代替用户放行（`PermissionRequest`） |
| 缺省 | 不表态，交给既有流程 |

补充上下文的字段把文字挂到这次调用的结果上；`systemMessage` 成为一条给用户的提示。
输出太大时按 `HOOK_OUTPUT_MAX_BYTES` 截断。

## 用户看到什么

- **启动审查**：第一次见到某个 hook（或它的命令变了）时，启动前有一页让你逐条
  勾选信任；`Esc` 跳过信任继续；`/hooks` 事后可以改。信任记录在
  `{config_home}/trust.json`，键是**文件的字节哈希**——所以改一句命令就要重新确认。
- 被拒绝的调用：红色单元格，写明事件、hook、以及它来自哪个 `hooks.json`；输出栏
  里没有"命令自己跑出来的东西"，因为命令根本没跑。
- 通过的调用：单元格下方一行暗色的来源标注（`Context added by PostToolUse hook`）。
- `Stop` hook：`● Ran 1 Stop hook (ctrl+o to expand)`，Ctrl+O 里看它说了什么。
- **只对模型说的话不进记录**：`context_output` 走工具结果，不进 scrollback。

## 审批接缝的两种用法

`PermissionRequest` hook 让用户**不看见**这次审批就直接定案。它的回答与手动点选
走同一条路（`PermissionDecision`），所以"别再问"仍然写进规则、"拒绝"仍然让模型
停下等待。

## 测试对应

- 事件名、匹配、handler 过滤：`crates/zeroth-model/src/hooks/` 的单元测试；
- 执行、超时、取消、输出截断：`crates/zeroth-kernel/src/hooks/tests.rs`；
- 端到端：`scripts/smoke/phases/072-hooks.sh`、`133-hooksession.sh`、
  `134-hooknotify.sh`、`134b-projecthookdir.sh`、`150-hookcells.sh`、
  `151-subagenthookcell.sh`、`083-review.sh`（信任审查）。
