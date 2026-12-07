# 权限模式与命令白名单

四种模式、四种回答、一个按项目分键的文件。这一页写的是**代码现在的行为**；
实现见 `crates/zeroth-model/src/permission.rs`（纯逻辑）、
`crates/zeroth-kernel/src/permission.rs`（文件与规则）、
`src/tui/permission.rs`（循环里的闸门）、
`crates/zeroth-ui/src/ui/permission_view.rs`（那一屏）。

## 四种模式

| 模式 | `write`/`edit` | `bash` |
| --- | --- | --- |
| `manual` | **问** | **问**（白名单外） |
| `edit` | 放行 | 问（白名单外） |
| `auto`（默认） | 放行 | 交给**自动模式分类器**（见下） |
| `master` | 放行 | 放行 |

- 读不出来的模式标签一律退化为 `manual`——"读不懂就问得多"，不是问得少。
- 会话启动时的模式优先级：`--permission-mode` > `ZEROTH_PERMISSION_MODE` >
  项目保存的模式 > 默认 `auto`。seed **不进文件**：只影响本次运行。
- `ZEROTH_PERMISSIONS=0` 表示**没有闸门**：不问、全跑，脚底不显示模式——因为
  "有模式但没人问"是假话。

### `auto` 里的分类器

`bash` 调用在 `auto` 下不进用户界面，而是先问一个安静的 LLM 安全判定：

- 判定允许：调用照跑，单元格带 `CLASSIFIER_ALLOWED_NOTE`；
- 判定拒绝：以分类器给的理由拒绝；
- 分类器自己失败：退回普通的用户提问。

模型与提示词见 `crates/zeroth-kernel/src/classifier.rs`。

## 四种回答

| 回答 | 来源 | 效果 |
| --- | --- | --- |
| `Approve` | 选项 1 | 本次跑，下次再问 |
| `ApproveAlways` | 选项 2 | 跑，并把**范围**记进规则（见下一节） |
| `Deny(reason)` | 选项 3 / Tab 改写拒绝 | 不跑；模型被告知停下等待，附上理由 |
| `Explain` | `bash` 上按 Ctrl+E | 不跑，先让模型解释这条命令 |

`ApproveAlways` 的范围取决于调用种类：

- `bash`：把**命令前缀**（或整条精确命令）写进 allowlist；
- `write`/`edit`：等同切到 `edit` 模式，并把模式存盘；
- `session`（`bashsend` 往交互会话里写）：只在本次会话内记住，**不写文件**。

## 持久化：`{config_home}/permissions.json`

按**项目目录的绝对路径**分键，所以"别再问"和模式跟着你授权的那个项目走：

```json
{
  "projects": {
    "/Users/me/code/proj": {
      "allow_commands": ["cargo test *", "ls"],
      "mode": "edit"
    }
  }
}
```

规则：

- `allow_commands` 里以 ` *` 结尾的行是**前缀规则**（`cargo test *` 放行
  `cargo test` 加任意参数），其余是**精确命令**；
- `mode` 只在偏离默认 `auto` 时写出；键缺失即 `auto`；
- 写入是**读-改-写**：只改本项目这一段，别的项目与别的功能（`config.json`、
  `hooks.json`、`trust.json`）原样保留；
- 权限位：文件 `0600`（`recorder::write_private`，与 rollout 共用同一个写入
  助手）；目录沿用 umask。

## 闸门在循环里的四件事

1. **阻塞**：调用在自己的线程上停在 `PermissionGate` 上，直到有人回答。界面不受
   影响；Esc 取消会让等待方被释放。
2. **"别再问"要扫队列**：并行子代理会在任一回答落地之前全部发问，所以一条新规则
   必须同时批准**已经在等**的请求（`approve_covered`）。否则三个 agent 跑同一条
   命令，你说"别再问"之后还要再点两次。
3. **被丢弃的请求要释放**：Esc 或 `/clear` 丢掉的提示会让线程永远停着。取消的回合
   自己会收尾，后台 agent 没有东西取消它，所以循环底部显式拒绝它们
   （`release_abandoned`）。
4. **"已经给人看了"要上报**：请求可能排在别人后面、在看不见的地方被定案，所以
   `mark_shown` 是唯一能说清"这一屏是给谁看的"的地方——`Notification` hook 靠它。

## 用户看到什么

- 底部右缘钉着当前模式；它是"现在会怎么执行"的唯一回答，没有第二行解释。
- 提示本身是一个模态：标题、缩进的命令或 diff、三个选项、以及键位提示
  （`crates/zeroth-ui/src/ui/permission_view.rs`）。
- 拒绝的单元格是红的短句；给**模型**的那段更长（"停下等待"），两者故意不同。

## 不使用权限门时

`-p`（headless）没有用户可以问，于是：

- 放行的照跑；
- 需要问的直接拒绝，并把"本来会显示什么"记进 `permission_denials` 报告
  （`docs/cli/headless.md`）。

## 测试对应

- 模式与 seed 的解析：`crates/zeroth-model/src/permission.rs` 的单元测试；
- 文件的分键、前缀编码、读不懂的标签退化：`crates/zeroth-kernel/src/permission.rs`；
- 扫队列、释放、`mark_shown`：`crates/zeroth-app/src/app/tests/permission.rs`；
- 端到端（模式切换、白名单、覆盖提示）：`scripts/smoke/phases/055-permission.sh`、
  `058-permission-flush.sh`、`060-permresize.sh`、`062-permoverlay.sh`、
  `064-automode.sh`、`098-agentperm.sh`。
