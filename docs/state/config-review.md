# 启动复核：hooks 必须先被允许才会跑

hooks 会在事件上执行 shell 命令，**不经过权限提示**。所以在任何一轮开始之前，
未经允许的钩子必须在启动复核里被逐条看过。复核是一个全屏的、可以按 Esc 退出的
页面（与 `/hooks`、Ctrl+O 同一套 Sheet 形态）；确认的结果写进
`{config_home}/trust.json`，按**文件绝对路径**分区。

纯逻辑（身份、判定、store 的形状）在 `crates/zeroth-model/src/trust.rs`，
页面状态在 `crates/zeroth-app/src/app/config_review.rs`，文件与决策的应用在
`src/tui/trust.rs`。

## 身份就是内容

一条 hook 的身份是 `(event, matcher, command, timeout_secs)`——**每一部分都算**：

- `command` 改一个字 = 另一条钩子，必须重新允许；
- `timeout_secs` 改了也一样：它决定钩子在失败前能跑多久，是一道安全边界；
- `matcher` 按 runner 读到的样子比较：匹配一切的几种写法先归一成同一种，其余差异
  （包括**首尾空格**）都保留——首尾空格在实际匹配里有意义，复核页会把它显示出来。
- `statusMessage` 只是展示，不参与身份。

`label()` 是复核页上的标题：`PreToolUse · bash`；匹配一切时只写事件名；非默认
超时在后面注明。

## 三种判定

| 判定 | 条件 | 页面上 |
| --- | --- | --- |
| `Trusted` | 本文件的记录里**有**这条身份 | 不出现（已决事项不再问） |
| `Changed` | 记录里有同 event+matcher、但 command 不同的旧钩子 | 显示 `was: <旧命令>` 徽标 |
| `New` | 其余 | 无徽标 |

一条旧记录只配一条新钩子（按顺序配对）。“先删后加”的同一命令因此是 `New`，而不是
“改回原样就放行”——旧命令的批准从未覆盖新命令。

## 复核页

- 一个分区一个来源：先是用户的 `~/.zeroth/hooks.json`，再是项目的
  `{root}/.zeroth/hooks.json`；每区展示解码后的路径（`~` 缩进）。
- `↑/↓` 在条目与两个动作行之间走（回绕）；`空格` 切换高亮项；
  `Enter` 在条目上=确认当前勾选；在动作行上=`Trust selected` / `Review later`。
- **默认全选**：新钩子本来就打算跑，让用户只需取消掉不想要的。
- `Esc`：放弃本页（什么都不写，未信任的钩子本轮不跑；下次启动再问）。
- `Ctrl+C`：退出程序，**不回答任何东西**——与 Esc 的区别是它连"稍后再看"都不记。
- 复核打开期间独占按键；再次打开 `/hooks` 不会替换正在进行的复核，也不会重置
  选择。
- 页尾统计新/改各几条。没有可决事项时**不打开页面**（正常启动不闪一下空 Sheet）。

## 落盘

- 决策先进会话内存里的副本，所以**没有可写 config home 的会话也照样尊重它**；
  只有内存副本生效之后才写 `trust.json`。
- 写入是**读-改-写**：写的是“此刻磁盘上的文件 + 这次改动”，而不是启动时的快照
  ——否则会抹掉另一个会话在此期间记下的决定。
- 文件解析失败时**fail closed**（什么都不信）并报告错误，**绝不覆盖**它——损坏的
  trust 文件不该被一次启动悄悄清空。
- 旧版 `/trust` 时代的记录（项目根 → 文件 → 字节指纹）在读取时保留、逐个项目迁移；
  过时的 `mcp` 键读出即忽略、写入时丢弃，hook 记录不受影响。

## 之后：`/hooks` 随时改主意

`/hooks` 页把同一批身份按事件列出，可以逐条打开/关闭、看命令、撤销信任。撤销会立刻
写盘：下一次启动那条钩子重新作为 `New` 出现。记录的语义是“**以当前文件里跑的钩子
为准**”：从文件里删掉的钩子在下一次写入时消失，删了再加回同样的命令要重新允许。

## 测试对应

`crates/zeroth-model/src/trust.rs`：

- 身份：`a_hook_identity_labels_its_event_and_matcher`、
  `a_matcher_is_kept_exactly_as_the_runner_reads_it`、
  `a_timeout_change_requires_a_new_hook_review`、
  `moving_a_hook_or_spelling_out_its_default_timeout_keeps_its_trust`。
- 判定：`an_empty_store_trusts_no_hook_and_calls_each_one_new`、
  `an_edited_hook_is_changed_and_says_what_it_was`、
  `a_hook_under_another_event_or_matcher_is_new_not_changed`、
  `hooks_are_trusted_per_file`。
- 落盘语义：`recording_hooks_keeps_the_files_trusted_hooks_and_drops_removed_ones`、
  `an_edited_hook_keeps_saying_what_it_was_until_the_new_one_is_trusted`、
  `declining_a_timeout_change_keeps_the_actual_old_identity`、
  `a_hook_can_stop_being_trusted`、`recording_one_file_leaves_every_other_record_alone`。
- 项目边界：`the_home_directory_is_never_a_project`、
  `the_hooks_project_dir_is_the_root_the_project_layer_reads`。

页面：`crates/zeroth-app/src/app/tests/config_review.rs`
（`a_review_opens_on_its_first_item_with_everything_selected`、
`space_toggles_the_highlighted_item_only`、
`the_arrows_walk_the_items_then_the_two_actions_wrapping_at_the_ends`、
`esc_declines_the_page`、`ctrl_c_quits_without_answering_anything`、
`a_page_counts_its_new_and_changed_items`）。

端到端：`scripts/smoke/phases/083-review.sh`、`072-hooks.sh`、`075-hooksmenu.sh`、
`133-hooksession.sh`。
