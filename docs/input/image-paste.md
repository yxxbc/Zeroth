# 粘贴：大段文本与剪贴板图片

两件相关但独立的事：**大段文本**变成 `[Pasted Content N chars]` 占位符，**剪贴板
图片**变成 `[Image #N]` 占位符。两者都让输入框保持可读，发送时再拼回原文/附件。
纯逻辑在 `crates/zeroth-text/src/paste.rs`，剪贴板读取在
`crates/zeroth-media/src/clipboard.rs`，应用侧在
`crates/zeroth-app/src/app/composer.rs`。

## 连击判定

一段粘贴到达时字符之间只隔几毫秒。`PasteBurst` 把相隔 ≤8 ms 的字符连成一串，
连着 ≥3 个就算一次**连击**：事件循环据此**不再为每个字符索要立即重绘**（改成下一
拍），单独一次按键仍然立刻上屏。这必须在“要不要紧急重绘”之前判断——否则一次粘贴
会按约 500 帧/秒重绘。普通的帧请求仍由调度器合并，且连击不会推后任何一帧。

## 大段文本 → 占位符

- 超过 **1000 字符**（`LARGE_PASTE_CHAR_THRESHOLD`）的粘贴不直接塞进输入框，而是
  一个 `[Pasted Content N chars]` 占位符；原文另存，**发送时逐字拼回**（不折行、
  不 sanitize 内容本身）。
- 两次等长的粘贴不能共用一个名字：撞名时加 ` #2`、` #3`……（取已有最大序号 +1）。
- 占位符是一个**原子片**：退格整段删掉、方向键整段跨过、点击落在整段上——所以
  删除与发送时的配对都按占位符进行，不会出现“原文还在、占位符没了”。
- 插入位置是光标处；行尾换行统一成 `\n`（CRLF 归一），tab 与控制字符在 composer 里
  净化（换行保留）。

## 剪贴板图片

`Ctrl+V`（`Ctrl+Alt+V`、macOS 的 `Cmd+V` / `Cmd+Shift+V` 同义）请求一次图片粘贴，
在**工作线程**上读取（阻塞，绝不在原地）：

1. Linux：名字里没有显示服务器的会话（容器、SSH 登录）**先被拦下**，并给出理由
   ——从前它们拿到的是 arboard 的 X11 探测撞上的任何东西。macOS 对应的闸门是窗口
   服务器。
2. Linux 先试 `image/png`：owner 的截图本来就是 PNG，直接把字节流进目录，不经过
   “解码成 RGBA 再编码回去”。超上限是唯一不往下走的拒绝。
3. 剪贴板上是一个**图片文件**（文件管理器里复制的）：复制文件，不解码。
4. 原始像素：重建成图再编码成 PNG。
5. macOS 的 `⌃⇧⌘4` 截图是每通道 16 位浮点 TIFF，arboard 默认拒读——此时让 AppKit
   把同一张图按 PNG 交出来；它也说没有，才是真的没有。

图片落到会话自己的粘贴目录，消息里插入 `[Image #N]` 占位符：

- **序号取已有最大 +1**，不是个数 +1：删掉 `[Image #2]` 之后下一个是 `#4`，不会
  出现重复的 `#3`（删除与发送的配对都按名字）。
- 一个退格删掉整个占位符，**同时**丢掉那条附件记录。
- 提交时占位符留在文本里（模型看得到“这里有张图”），附件路径随消息送出；批次内的
  多段文本按占位符出现顺序**分配**各自的图片（`distribute_images`），同一占位符出现
  两次就有两条记录。

缓存目录按大小上限清理（`IMAGE_CACHE_MAX_BYTES`，缺省 512 MiB，
`ZEROTH_IMAGE_CACHE_MAX_BYTES` 覆盖，`0` 不限），会话结束时旧目录可被回收。

粘贴本身不画图（`docs/ui/images.md`）：用户刚从自己屏幕上选的那张，在他说的话
下面再放一份没有信息量——屏幕上的图来自 `read`/`show_image`。

## 测试对应

- 占位符与分配：`crates/zeroth-text/src/paste.rs` 的单元测试（序号取最大+1、
  重复出现、原子片边界、`distribute_images` 的顺序与兜底）。
- 大段粘贴：`crates/zeroth-app/src/app/tests/composer.rs`
  （`large_paste_shows_a_placeholder_not_the_raw_text`、
  `small_paste_inserts_inline`、`paste_inserts_at_the_cursor`、
  `large_paste_stores_the_raw_text_but_sends_it_verbatim`、
  `large_paste_expands_to_full_text_on_submit`、`two_large_pastes_both_expand_on_submit`）。
- 图片：同一文件（`ctrl_v_requests_an_image_paste`、
  `cmd_v_requests_an_image_paste_rather_than_typing_a_v`、
  `attach_image_inserts_a_placeholder_and_records_the_path`、
  `attach_image_numbers_each_attachment`、
  `one_backspace_removes_the_whole_image_placeholder_and_drops_the_path`、
  `a_kill_over_an_image_placeholder_discards_the_attachment`、
  `submitting_keeps_the_image_placeholder_and_surfaces_the_path`）。
- 剪贴板平台代码：`tests/clipboard_linux.rs`、`tests/clipboard_macos.rs`
  （CI 各自起一个 job）。
