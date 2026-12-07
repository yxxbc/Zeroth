# 交互式 shell：把终端当屏幕来读

`bash` 在**自己的伪终端**里跑，这带来了一个真实终端会有的东西：`sudo` 的密码提示、
`git` 的编辑器、`vim`/`btop` 的全屏界面、`npm` 的进度条。代价是必须**理解终端**
——什么时候程序在等你回答、屏幕上现在是什么、模型该发什么字节。实现主要在
`crates/zeroth-runtime/src/pty/`，输入记法在 `crates/zeroth-model/src/keys.rs`。

## 一块屏幕，而不是一条流

`Screen`（`pty/screen.rs`）是按伪终端尺寸（缺省 120×40）、没有回滚缓冲的 `vt100`
模拟器。它做三件事：

1. **呈现**：程序在备用屏上时，模型拿到它的每一行（↓ 后台管理器总是拿到）；光标
   停在哪儿也一起给——一次调用据此分辨“提示符在等回答”和“程序正处在两行输出
   之间”。
2. **回答查询**：真终端会回应光标位置报告（`ESC [ 6 n`）、设备属性（`ESC [ c`）、
   颜色查询。`vim`、`prompt_toolkit` 这类 REPL 会发问，有的会**等很久**，等一个管道
   永远不发的答复。`Screen::feed` 按查询到达的顺序生成答复，由会话写回程序；每条在
   查询到达的那一刻算好，所以光标报告说的是当时的光标位置。
3. **补 `vt100` 的缺口**（`Rewriter`，在模拟器**之前**处理）：无 UTF-8 locale 时
   画框用的 DEC 线绘制字符集；REP（`CSI n b`，ncurses 用它重复字符——少了它缩进
   和列间空白会消失、整行左滑）；插入模式（`CSI 4 h`）；关闭自动换行
   （`CSI ? 7 l`）；程序设置的制表位与 CBT/CHT；光标移动别名（HVP、HPA、HPR、VPR、
   IND、NEL、SCOSC）；screen/tmux 的窗口标题（`ESC k`）。

这份清单不是猜的：**与 tmux 的差分校验**（`scripts/pty_oracle.sh` +
`examples/pty_oracle.rs`）让程序在会话模拟器里跑、录下每个字节、回放进一个 120×40
的 tmux 窗格，再逐行比较两块屏幕与光标。差异出现，就说明某个转义序列一方看懂了、
另一方没有。新程序出现新序列时，这条脚本先报出来，再改 `Rewriter`。

## 输入记法

```json
{"session_id": "bash1", "input": "ihello<Esc>:wq<Enter>"}
```

- 尖括号里的**键名**：`<Enter>`、`<Tab>`、`<Esc>`、`<BS>`、`<Up>`、`<C-c>`、
  `<M-x>`、`<S-Up>`、`<F5>`……大小写不敏感，别名都认（`<CR>`、`<RETURN>`、
  `<PgUp>`）。名字对不上的尖括号**原样保留**，所以 `a<b`、`<div>`、
  `if a<b and c>d:` 仍是普通文本。
- 为什么不用转义码：模型写 `\u0003` 不可靠，但很熟 Vim/tmux 的键名；而且同一个
  字符串能把打字与按键交替起来。
- 第二遍解析才处理“模型多转义一层”: 仅当整段输入没有任何一处键名、且以转义的
  控制字符结尾时，才按 `\n`/`\r`/`\t`/`\e`/`\xNN`/`\uNNNN` 还原一次——否则
  `print("a\nb")` 会被悄悄改写。
- 三种补偿，都是线上故障换来的：HTML 转义过的输入（`&lt;Esc&gt;`）；只由 `^O`
  这类程序自述键名组成的输入；模型在 `<Enter>` 后按 JSON 版式留下的换行
  （`line<Enter>\n` 不该多按一次回车）。
- **按键编码随终端模式**：应用程序光标键模式（`vim` 设置后方向键发 `ESC O A`
  而不是 `ESC [ A`）、括号粘贴（多行缩进块整段贴进程序，shell 不贴）。模式由
  `Screen` 读出（`application_cursor`、`bracketed_paste`），随每次调用交给编码器。

## 何时算“这次调用结束了”

固定等待是个坑：短的会让模型在循环里轮询，长的让每次敲进 REPL 都要等满时钟。所以
调用在程序**安定（settles）**时返回，只根据会话观察到的事实判断（`pty/settle.rs`，
纯逻辑、可无进程测试）：

1. 程序**退出**了——但调用刚发的按键还没写完时不算；
2. 它切到了备用屏（全屏程序）且自调用最后一个键起已过了 `SCREEN_BUSY`；
3. 它在等输入：光标停在一行**已经画出来**的文字后面（提示符），不是两行输出之间；
4. 它读阻塞且没有任何输出——管道式的等待；
5. 它已经安静了一段 `LINE_QUIET`（启动后的第一次是更长的 `LAUNCH_QUIET`）；
6. 刚切进备用屏、还没画东西的屏幕给 `CHECK_QUIET` 的时间出现；
7. 隐藏输入行（密码）在任何一种调用里都算提示；
8. 超时兜底。

“键盘还在写”压过所有规则——否则一次 `ihello` 的首字母就会被当成答案。

## 落进对话

- 输出以**行**为单位：`\r` 重画只留最终状态（`pty/fold.rs` 的 `HeadTail` 与
  `Fold`），颜色转义剥掉，tab 展开，宽字符按列计。
- 长输出限 64 KiB，头 ¼、尾 ¾，中间标出丢了多少（`docs/tools/bash-tools.md`）。
- 运行中的单元格按行追加、未结束的行原位重画（`docs/ui/tool-streaming.md`）；
  窗口跟着**还在动**的行（`LiveTail.anchor`），所以 `pacman` 的并行下载、`docker
  pull` 的层，在完成的兄弟行上方一直可见。
- Ctrl+B 把还没结束的命令交到后台，后台管理器（`↓`）在模拟器里看它的屏幕，并可以
  继续 `bashsend`（`docs/tools/background.md`）。

## 测试对应

- 屏幕：`crates/zeroth-runtime/src/pty/screen.rs`（`cursor_line_is_the_row_under_the_cursor`、
  `written_rows_are_trimmed_and_the_blank_tail_dropped`、
  `alternate_screen_keeps_its_own_canvas`、`cursor_reports_name_the_place_the_query_stood`）。
- 安定判定：`crates/zeroth-runtime/src/pty/settle.rs`
  （`an_exit_ends_every_kind_of_call`、`keys_still_being_written_hold_every_rule`、
  `a_blocked_read_is_a_prompt_without_any_output`、
  `a_hidden_line_is_a_password_prompt_in_any_kind_of_call`、
  `a_full_screen_clock_answers_once_it_has_had_its_time`、
  `a_prompt_settles_after_the_short_quiet`）。
- 输入记法：`crates/zeroth-model/src/keys.rs`
  （`html_escapes_are_decoded_before_parsing`、`html_lookalikes_stay_literal`、
  `enter_tags_match_newlines_in_paste_layout`、`indented_block_is_pasted_to_a_program_reader`、
  `shell_reader_gets_no_bracket_paste`、`reader_classification_covers_shells_relays_and_programs`）。
- 差分校验：`scripts/pty_oracle.sh 'btop'`（屏幕+光标一致才退出 0）。
- 端到端：`scripts/smoke/phases/019-shell.sh`、`024-shellqueue.sh`、`105-bgflow.sh`。
