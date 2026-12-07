# 头部：一行字标，空屏是另一回事

对话的头部只有**一行**：

```text
  ◯ Zeroth (v0.0.0-dev)
```

环 + 名字（粗体）+ 括号里的版本，缩进与页脚一致。它曾经是 5 行实心块字加右侧元数据
列；那个形状和空屏的壁纸是两套画法，一按回车就像换了个产品。一行的另一个好处是
滚动历史时头部只占一行，不把正文挤下去。实现：
`crates/zeroth-ui/src/ui/header.rs`，名字来自 `zeroth_model::types::APP_NAME`
（一句话里的产品名、横幅、README 徽标都读同一个常量，不会各写一个）。

## 窄屏的让步顺序

1. 放得下完整样式：`◯ Zeroth (v…)`。
2. 不够：先丢环，只留 `Zeroth (v…)`。
3. 再不够：去掉括号，`Zeroth v…`——版本号本身要完整，不能被截成 `(v0.0.0-…`。

## 提示

- 离线演示（没有可用模型）：`Connect a model → /login`，`/login` 用强调色。首启体验
  的 CTA。
- 在线：`/ commands · @ files · ? shortcuts`，符号用强调色、文字 dim（文案在
  `crates/zeroth-state/src/i18n/ui.rs` 的 `header_hints`，中英各一份）。

## 空屏的欢迎区

全屏、空会话、没有侧栏时，头部换成 `welcome_lines`：

- 图形终端优先画 `banner-v2` 壁纸（星空 + 大环 + 吉祥物，本身已含 logo，不再叠）；
- 文字终端退回同构图的 **15×8 文字环**（`▗▄▟▛` 象限块），名字嵌在环心，青色→蓝色
  渐变只上环；
- 宽度不足 `15 + 8` 列时退回一行的 `◯ Zeroth (v…)`，不留半个弧；
- 无论哪种，下面只有两行：tagline 与单行 CTA。**完全静态**，不为空屏排任何动画帧
  （图片 shimmer 会带来重编码/幽灵块风险，收益不值这个开销）。
- 壁纸只能在**固定表面**用：调用方必须确认自己不在滚动帧的作用域里，否则会在
  滚动后留下幽灵块（`docs/ui/images.md`）。

## 转录与重绘

回滚区与 Ctrl+O 转录开头的横幅同样是这个一行字标（`header_lines_plain`），纯文本
单元格，所以在一帧滚动/重绘里也安全。全屏重绘用 `banner_tail` 在重建尾部后把横幅
贴回去——它永远不裁剪，宽度不够时按上面的让步顺序缩。

## 测试对应

`crates/zeroth-ui/src/ui/tests/header.rs`：

- 一行字标与让步：`header_title_is_bold_name_over_dim_version`、
  `header_falls_back_to_a_text_badge_when_very_narrow`、
  `header_without_a_session_still_shows_the_wordmark_and_version`。
- 欢迎区：`welcome_hero_is_a_centered_ring_with_the_name_in_its_heart`、
  `welcome_hero_falls_back_to_the_banner_when_too_narrow`。
- 提示与横幅：`offline_demo_hint_sigil_is_cyan_and_configured_banner_omits_cwd_and_hints`、
  `transcript_opens_with_the_header_banner`、
  `banner_tail_restores_the_banner_over_the_rebuilt_tail`、
  `banner_tail_never_clips`。
- 冒烟套件的保留字符串：`header_avoids_the_smoke_reserved_strings`——横幅的措辞不
  得与相位断言依赖的字符串冲突。
