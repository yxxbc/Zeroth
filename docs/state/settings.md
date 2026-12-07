# `/settings`：按目录记住的会话旋钮

`/settings` 打开一个内联菜单，逐项切换**本会话**的行为：显示思考、工具组、图片、
重试次数、自动压缩、checkpoint、hooks、上下文文档、温度、工具轮数上限、提问超时、
权限模式、界面语言等。数据模型是纯的（`crates/zeroth-model/src/settings.rs`），
菜单在 `crates/zeroth-app/src/app/settings.rs`，读写与环境覆盖在
`src/tui/config.rs`。

## 作用域：工作目录

设置在 `{config_home}/settings.json`，但值是**按绝对工作目录**分开的：

```json
{
  "tools": true,                       // 文件顶层的 seed
  "projects": {
    "/Users/me/repo": { "verbose": true, "auto_compact": false }
  }
}
```

- 一个目录第一次被打开时，取顶层 `seed`（新装时就是默认值）。`seed` 由用户手改，
  app 不重写它；改 seed 只会影响还没有自己条目的目录。
- 切换一个旋钮时，先取该目录自己的条目（没有就取 seed），只复制**那一个键**的
  值，再把结果存回该目录的条目。把旋钮转回默认值也照样存——那是一次选择，不是
  “没选过”；删掉条目会让 seed 重新浮现，语义不同。
- 未改过的字段不写盘（`skip_serializing_if`），所以文件只记录用户真正动过的值。
- 文件损坏或不是 JSON 时按默认值启动，而不是拒绝启动；未知字段被 serde 忽略。

## 环境变量覆盖

`ZEROTH_*`（如 `ZEROTH_TOOLS=0`、`ZEROTH_CHECKPOINTS=1`）在启动时叠加在文件值
之上，优先级最高。它们**不会被写回**：切换旋钮时 `copy_value` 只从 `source`
取那一个键的值，覆盖项因此不会“粘”进文件；下一次没有这个环境变量时，文件里
仍是用户自己的选择。

## 菜单

- `/settings`（或命令面板）打开；它在底部实时区域**替换输入框**并在打开期间独占
  按键，形态与 `/model` 相同。
- 行是**每次现算**的：左列名称、右列**生效中**的值、高亮行下方一行说明。取值
  列因此不可能与会话真实状态漂移。
- `↑/↓` 移动，`PageUp/PageDown` 翻页，`Home/End` 到头/到尾；可打印键逐字过滤
  （空格除外）；`Backspace` 退格，`Esc` 先清空查询、空查询时关闭；`Ctrl+C` 关闭，
  不会退出会话。
- `Enter` 或**空格**推进高亮项。菜单保持打开，一次来访可以调好几个旋钮。
- 不可用的项（本会话没有 gate、没装 hooks、没加载技能、没有图片能力……）带
  `(unavailable)` 后缀，按下去是一句说明原因的 toast，而不是静默无反应。
- **权限模式**不走纯数据路径：它返回 `Action::SetPermissionMode`，与 Shift+Tab
  是同一个状态、两扇门（会扫描并覆盖被搁置的请求，并持久化到项目条目）。
- 切换 `verbose` 会立即重排工具组：打开的工具组持有的读取被重建渲染；反过来，
  运行中回合已提交的读取会成为它持有的打开组。

## 与自动压缩的关系

`Auto compact` 只控制循环是否**自己**启动压缩；关掉它，手动 `/compact` 仍可用。
阈值是上下文窗口的 90%，与 `/context` 页读同一个函数（`docs/architecture/compact.md`）。
上下文窗口未知（0）时 gauge 不显示，自动压缩也不会发生。

## 测试对应

- 纯模型（旋钮的取值序列、按目录的复制语义、文件 JSON 形状、环境覆盖不粘回）：
  `crates/zeroth-model/src/settings.rs` 的单元测试。
- 菜单行为（搜索、循环、不可用项、权限模式走另一条路、`verbose` 重排工具组）：
  `crates/zeroth-app/src/app/tests/settings.rs`。
- 加载与覆盖：`src/tui/config.rs` 的 `load_settings_file` /
  `apply_setting_overrides` 测试。
- 端到端：`scripts/smoke/phases/067-settings.sh`（搜索与循环切换）。
