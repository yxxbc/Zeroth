# `askuserquestion`：问用户，然后等

模型在一轮回复中途提出 1–4 道选择题；输入区变成一个内联面板（与权限确认框同源，
独占按键，打开前的草稿借走、关闭时还回），工具线程**停住**，直到用户提交、拒绝、
选择“聊聊这个”，或空闲计时耗尽。数据与闸门在 `crates/zeroth-tools-ask`，后端侧
在 `crates/zeroth-kernel/src/ask_gate.rs`，界面状态在
`crates/zeroth-app/src/app/ask.rs`，绘制在 `crates/zeroth-ui/src/ui/ask_view.rs`。

## 参数与校验

```json
{"questions": [{
  "question": "Which style?",
  "header": "Style",
  "options": [
    {"label": "Grid", "description": "…"},
    {"label": "Records", "description": "…", "preview": "…"}
  ],
  "multiSelect": false
}]}
```

- 题数 1–4；每题选项 2–4；题干、`header`、选项 `label`/`description` 不得为空。
- 越界或 JSON 坏掉：**没有面板**，返回一条可恢复错误（就是普通工具参数错的形态），
  模型改好再来。
- 任一选项带 `preview` 时，面板启用并排预览栏，并开放 `n` 备注输入。
- `multiSelect: true` 时选项是勾选行，多一个确认行；`Other` 行始终在最后。

## 面板的按键

- 数字键直接激活对应行（`1`…`n` 是选项，`n+1` 是 `Other`）。
- `↑/↓` 在行间移动并回绕；`Tab`/`Shift+Tab`（或左右箭头）在题目的页签条之间走。
- 单题的 `Enter` 直接提交当前高亮项；多题时先答完当前题，`Enter` 翻到下一题，
  最后一题之后是**提交页**（列出每题答案与 `Cancel` 行）。
- 在 `Other` 行上打字是自由答案（与选项一样作为 label 提交）；重复编辑保留文本，
  但离开输入框不会自动勾选它。备注输入支持 Shift+Enter / Ctrl+J 换行；大段粘贴先
  显示占位符再展开。
- `Esc` / `Ctrl+C`：拒答（草稿还回）。提交页的 `Cancel` 也一样。
- 空提交会落在**第一道未答的题**上，而不是什么都不做。

## 四种结局，四种说法

| 结局 | 面板（单元格） | 给模型的文本 |
| --- | --- | --- |
| 提交 | `User answered Zeroth's questions:` + `· 问题 → 答案` | 用 JSON `answers` 逐题给出（含 `notes`/`preview` 的 annotations）；`ToolAnswered` |
| 拒绝 | `User declined to answer questions` | 停下手上的事，等用户下一步；**不要重复问题** |
| 聊聊这个 | `User wants to chat about this` | 停手，等用户的消息，从那句继续 |
| 超时 | `User did not answer within 10m`（部分作答时另有标题） | 用户不在：按你的判断继续，并说明假设；在用户发话前别再问 |

标题里的产品名是**本产品**的（`APP_NAME`，测试锁定）：移植过来的标题曾把用户
刚回答的问题记到另一个代理名下。

超时的时钟是**空闲计时**：每次按键都重新开始（`/settings` 的 **Ask timeout**，
缺省 10 分钟，`0` 表示永远等）。等待中的工具线程每 50 ms 复查一次取消条件，Esc 或
退出能立刻让它离开。

## 并发与取消

- 同一时刻只显示一个请求；后到的请求排队，前一个解决后再弹。每次请求有自己的
  gate id，两轮之间的答案不会串。
- 回合被拆掉（Esc、`/clear`、退出）时，等待线程得到取消，结局标为 `Interrupted`；
  那些文本只会落到已经丢弃的通道上。
- 拒绝、聊聊、超时都记为工具失败（红单元格），错误种类分别是 Rejected /
  Rejected / TimedOut——rollout 记的就是这个。

## 测试对应

- 数据与文案：`crates/zeroth-tools-ask/src/lib.rs`（边界校验、四种面板与结果文本、
  标题里的产品名）。
- 后端往返：`crates/zeroth-kernel/src/ask_gate.rs` 的测试（提交、拒绝、
  聊聊、超时、取消，均无终端）。
- 界面：`crates/zeroth-app/src/app/tests/ask.rs`
  （`a_lone_question_submits_on_the_highlighted_option`、
  `a_single_answer_advances_through_tabs_and_the_submit_page`、
  `free_text_on_the_other_row_becomes_the_answer`、
  `n_opens_notes_with_previews_and_attaches_them`、
  `opening_borrows_the_draft_and_closing_hands_it_back`）。
- 端到端：`scripts/smoke/phases/068-ask.sh`、`128-asktimeout.sh`。
