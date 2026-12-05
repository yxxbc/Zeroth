//! 颜色**调色板** —— 每个 [`Theme`] 一份 —— 以及所有渲染器都读取的当前
//! *活动* 调色板。细节见 `docs/ui/theme.md`。
//!
//! [`super::theme`] 用访问器函数规定每种颜色*用途*（菜单选中项使用的强调色、
//! 工具项目符号的成功绿、`⎿` 边栏的暗色……）；本模块保存每个主题*如何
//! 绘制*这些角色 —— 即下面的 [`Palette`] 表，一项一套设计系统 —— 以及整个
//! `ui` 读取它们所经由的唯一状态：**活动主题**。这是一个线程局部量，由 I/O
//! 边界在启动时以及 `/theme` 切换时设置（[`activate_theme`]）。渲染器在
//! 真正重要的意义上保持纯粹 —— 同样输入，同样行 —— 调色板是边界注入一次
//! 的输入，而不是穿过四百个调用点的参数；用线程局部量而非进程全局量，是
//! 为了让每个测试线程都有自己的一份（`footer` 缓存的规则），也为了让
//! `/theme` 选择器能够通过作用域（[`with_theme`]）在*非*活动主题下渲染
//! 它的预览单元格。

use std::cell::Cell;

use ratatui::style::Color;

use zeroth_app::app::Theme;
use zeroth_text::highlight::CodeTheme;

/// 三字节真彩色 —— 调色板表用它书写，比 `Color::Rgb(...)` 更紧凑。
const fn rgb(r: u8, g: u8, b: u8) -> Color {
    Color::Rgb(r, g, b)
}

/// 一个主题按**角色**排列的颜色。界面绘制的每种颜色都属于这里的一项或
/// 由其派生（派生规则在 [`super::theme`] 的访问器函数里 —— 链接的蓝同时
/// 是列表标记与横幅渐变远端的颜色；运行中的项目符号用 `dim` 闪烁），因此
/// 新主题就是一张二十来项的表，别无其他。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Palette {
    /// 回复正文、编辑器提示符、工具的名称与参数及输出、状态动词的微光峰
    /// —— 最亮的墨色。
    pub text: Color,
    /// 更安静的墨色：未选中的模型 id、设置项的值、彗星的中段尾迹、思考
    /// 标题微光的底色。
    pub text_muted: Color,
    /// `⎿` 边栏下的原始工具输出 —— 比 `text_muted` 低一档、比 `dim` 高一档，
    /// 让日志读起来自成一档，而不是稍微脏一点的回复
    /// （`docs/ui/tool-streaming.md`）。
    pub tool_ink: Color,
    /// 所有次要内容穿的暗色：`⎿` 的拐角与占位符、页脚、提示、计数器、
    /// 等待或静止的运行中项目符号、时间戳。
    pub dim: Color,
    /// 编辑器边框与每个框架视图的边框。
    pub border: Color,
    /// 用户气泡的墨色与底色 —— `❯ …` 块刻意偏暗淡：用户自己的话是屏幕上
    /// 唯一不需要重读的东西。
    pub user_fg: Color,
    pub user_bg: Color,
    /// 展开的工具输出块所用的低调卡片底。
    pub tool_bg: Color,
    /// `/resume` 选择器选中行的浅色底。
    pub selection_bg: Color,
    /// 品牌强调色：所有选择器选中时都用它，还有系统项目符号、行内代码、
    /// 横幅提示、权限提示标题、Ctrl+R 查询、agent 会话视图的编辑器标签
    /// 徽章、页脚的模型名 —— 以及渐变的近端（横幅、每个页面标题、状态
    /// 动词）。
    pub accent: Color,
    /// `accent` 填充之上的墨色（↓ 聚焦时的页脚徽章、当前 ask 问题徽章、
    /// agent 会话视图的编辑器标签）。
    pub on_accent: Color,
    /// 次级强调色：链接的 URL、有序列表的标记、上下文视图的用户标签、页脚
    /// 的 `edit` 模式 —— 以及渐变的远端。
    pub link: Color,
    /// 成功：完成的工具项目符号、diff 的 `+`、活动模型的 ✓、完成的任务、
    /// 顺利的后台通知、页脚与横幅里的路径 —— 以及回复的引用块、codex 的
    /// 绿色。
    pub success: Color,
    /// 失败：错误项目符号、失败的工具、diff 的 `-`、`!` shell 模式的红色、
    /// 页脚的 `master` 模式、以及超过自动压缩阈值的上下文计量条 —— 还有
    /// 向 `dim` 混合后的错误 toast。
    pub error: Color,
    /// 警示：`retrying n/m` 子句、上下文视图的系统标签、ask 回顾的未回答
    /// 警告、超过 75% 的上下文计量条、页脚的 `auto` 模式。
    pub warning: Color,
    /// 上下文视图的工具标签、`/resume` 工具栏的焦点 —— 以及*推理*：状态行
    /// 的 `Thinking for` 子句与页脚的思考模式。
    pub purple: Color,
    /// 带编号 diff 行的底色 —— 新增行、删除行，以及真正发生变化的字符
    /// 下方更亮的标记（`docs/ui/inline-diff.md`）。
    pub diff_add_bg: Color,
    pub diff_del_bg: Color,
    pub diff_add_mark_bg: Color,
    pub diff_del_mark_bg: Color,
    /// `pulse` spinner 样式呼吸的底部（顶部是文本色；运行中的工具项目符号
    /// 本身用 `dim` 闪烁，`docs/ui/tool-pulse.md`）。
    pub pulse_dim: Color,
    /// 代码块与文件单元格着色所用的语法主题 —— 与界面同一族，于是回复里
    /// 的代码与它周围的边框来自同一套设计系统。
    pub code: CodeTheme,
}

/// Zeroth —— 产品调色板：品牌青 `#7FE9F5`、长春花色链接、紫罗兰推理色、
/// 深靛底色，以及温暖的琥珀警示色。界面与代码块共享紫罗兰一族
/// （`Dracula`），于是画框与代码读起来是一个产品，而不是给 Catppuccin
/// 套了层皮。
const ZEROTH: Palette = Palette {
    text: rgb(0xE8, 0xEA, 0xF6),
    text_muted: rgb(0xB4, 0xB8, 0xD8),
    tool_ink: rgb(0x9E, 0xA3, 0xC7),
    dim: rgb(0x6C, 0x70, 0x95),
    border: rgb(0x4A, 0x4E, 0x75),
    user_fg: rgb(0xB9, 0xBE, 0xE0),
    user_bg: rgb(0x2A, 0x2C, 0x4A),
    tool_bg: rgb(0x19, 0x1A, 0x2E),
    selection_bg: rgb(0x34, 0x36, 0x5A),
    accent: rgb(0x7F, 0xE9, 0xF5),
    on_accent: rgb(0x0B, 0x0C, 0x16),
    link: rgb(0x9A, 0xA7, 0xFF),
    success: rgb(0x86, 0xE8, 0xB0),
    error: rgb(0xFF, 0x7E, 0x9D),
    warning: rgb(0xF6, 0xC1, 0x77),
    purple: rgb(0xC7, 0xA6, 0xFF),
    diff_add_bg: rgb(0x1F, 0x3D, 0x38),
    diff_del_bg: rgb(0x3D, 0x22, 0x33),
    diff_add_mark_bg: rgb(0x2C, 0x5A, 0x50),
    diff_del_mark_bg: rgb(0x5A, 0x30, 0x45),
    pulse_dim: rgb(0x3D, 0x40, 0x60),
    code: CodeTheme::Dracula,
};

/// Catppuccin Macchiato —— 同样的角色，取自中等偏暗的那款风味。
const MACCHIATO: Palette = Palette {
    text: rgb(0xCA, 0xD3, 0xF5),
    text_muted: rgb(0xB8, 0xC0, 0xE0),
    tool_ink: rgb(0xA6, 0xAF, 0xCB),
    dim: rgb(0x80, 0x87, 0xA2),
    border: rgb(0x93, 0x9A, 0xB7),
    user_fg: rgb(0x93, 0x9A, 0xB7),
    user_bg: rgb(0x36, 0x3A, 0x4F),
    tool_bg: rgb(0x2C, 0x30, 0x43),
    selection_bg: rgb(0x49, 0x4D, 0x64),
    accent: rgb(0x91, 0xD7, 0xE3),
    on_accent: rgb(0x18, 0x19, 0x26),
    link: rgb(0x8A, 0xAD, 0xF4),
    success: rgb(0xA6, 0xDA, 0x95),
    error: rgb(0xED, 0x87, 0x96),
    warning: rgb(0xEE, 0xD4, 0x9F),
    purple: rgb(0xC6, 0xA0, 0xF6),
    diff_add_bg: rgb(0x3B, 0x47, 0x4A),
    diff_del_bg: rgb(0x48, 0x38, 0x4B),
    diff_add_mark_bg: rgb(0x5B, 0x72, 0x60),
    diff_del_mark_bg: rgb(0x78, 0x4F, 0x61),
    pulse_dim: rgb(0x5B, 0x60, 0x78),
    code: CodeTheme::CatppuccinMacchiato,
};

/// Catppuccin Frappé —— 同样的角色，取自最浅的暗色风味。
const FRAPPE: Palette = Palette {
    text: rgb(0xC6, 0xD0, 0xF5),
    text_muted: rgb(0xB5, 0xBF, 0xE2),
    tool_ink: rgb(0xA4, 0xAE, 0xCD),
    dim: rgb(0x83, 0x8B, 0xA7),
    border: rgb(0x94, 0x9C, 0xBB),
    user_fg: rgb(0x94, 0x9C, 0xBB),
    user_bg: rgb(0x41, 0x45, 0x59),
    tool_bg: rgb(0x36, 0x3A, 0x4C),
    selection_bg: rgb(0x51, 0x57, 0x6D),
    accent: rgb(0x99, 0xD1, 0xDB),
    on_accent: rgb(0x23, 0x26, 0x34),
    link: rgb(0x8C, 0xAA, 0xEE),
    success: rgb(0xA6, 0xD1, 0x89),
    error: rgb(0xE7, 0x82, 0x84),
    warning: rgb(0xE5, 0xC8, 0x90),
    purple: rgb(0xCA, 0x9E, 0xE6),
    diff_add_bg: rgb(0x45, 0x50, 0x52),
    diff_del_bg: rgb(0x51, 0x42, 0x51),
    diff_add_mark_bg: rgb(0x62, 0x76, 0x62),
    diff_del_mark_bg: rgb(0x7D, 0x55, 0x60),
    pulse_dim: rgb(0x62, 0x68, 0x80),
    code: CodeTheme::CatppuccinFrappe,
};

/// Catppuccin Latte —— 浅色风味，适配浅色终端：墨色偏深（`text` 为
/// `#4C4F69`），底色与淡色都浅，且所有混合的“亮”端都是*更暗*的颜色 ——
/// 在浅底上那才显眼。强调色 chip 的墨色取 `base`。
const LATTE: Palette = Palette {
    text: rgb(0x4C, 0x4F, 0x69),
    text_muted: rgb(0x5C, 0x5F, 0x77),
    tool_ink: rgb(0x6E, 0x71, 0x89),
    dim: rgb(0x8C, 0x8F, 0xA1),
    border: rgb(0x7C, 0x7F, 0x93),
    user_fg: rgb(0x6C, 0x6F, 0x85),
    user_bg: rgb(0xCC, 0xD0, 0xDA),
    tool_bg: rgb(0xE6, 0xE9, 0xEF),
    selection_bg: rgb(0xBC, 0xC0, 0xCC),
    accent: rgb(0x04, 0xA5, 0xE5),
    on_accent: rgb(0xEF, 0xF1, 0xF5),
    link: rgb(0x1E, 0x66, 0xF5),
    success: rgb(0x40, 0xA0, 0x2B),
    error: rgb(0xD2, 0x0F, 0x39),
    warning: rgb(0xDF, 0x8E, 0x1D),
    purple: rgb(0x88, 0x39, 0xEF),
    diff_add_bg: rgb(0xD0, 0xE2, 0xD1),
    diff_del_bg: rgb(0xEA, 0xC8, 0xD3),
    diff_add_mark_bg: rgb(0xA6, 0xCF, 0xA0),
    diff_del_mark_bg: rgb(0xE3, 0x92, 0xA6),
    pulse_dim: rgb(0xAC, 0xB0, 0xBE),
    code: CodeTheme::CatppuccinLatte,
};

/// One Dark —— TUI 的**原始**外观，逐值保留：白色回复正文、`#8A8A8A`
/// 暗色、横幅渐变两端的 `#56B6C2` 青强调色与 `#61AFEF` 链接蓝、GitHub 的
/// `#3FB950` 成功绿、One Dark 的红/琥珀/紫、codex 的 diff 淡色，以及
/// codex 的 `#888888` 微光灰。只有代码主题变了：换用 Atom 的 One Dark，
/// 而不再让代码块在这套外观下穿 Catppuccin Mocha。
const ONE_DARK: Palette = Palette {
    text: rgb(0xFF, 0xFF, 0xFF),
    text_muted: rgb(0xC8, 0xC8, 0xC8),
    tool_ink: rgb(0xB0, 0xB0, 0xB0),
    dim: rgb(0x8A, 0x8A, 0x8A),
    border: rgb(0xAA, 0xAA, 0xAA),
    user_fg: rgb(0x6E, 0x6E, 0x6E),
    user_bg: rgb(0x2D, 0x2D, 0x2D),
    tool_bg: rgb(0x24, 0x24, 0x24),
    selection_bg: rgb(0x3A, 0x40, 0x46),
    accent: rgb(0x56, 0xB6, 0xC2),
    on_accent: rgb(0x1E, 0x1E, 0x1E),
    link: rgb(0x61, 0xAF, 0xEF),
    success: rgb(0x3F, 0xB9, 0x50),
    error: rgb(0xE0, 0x6C, 0x75),
    warning: rgb(0xE5, 0xC0, 0x7B),
    purple: rgb(0xC6, 0x78, 0xDD),
    diff_add_bg: rgb(0x21, 0x3A, 0x2B),
    diff_del_bg: rgb(0x4A, 0x22, 0x1D),
    diff_add_mark_bg: rgb(0x2E, 0x6F, 0x3E),
    diff_del_mark_bg: rgb(0x8B, 0x2F, 0x27),
    pulse_dim: rgb(0x4A, 0x4A, 0x4A),
    code: CodeTheme::OneDark,
};

/// Dracula —— 青强调色配紫链接（即渐变两端），注释的蓝灰作暗色，当前行
/// 底色作气泡底。
const DRACULA: Palette = Palette {
    text: rgb(0xF8, 0xF8, 0xF2),
    text_muted: rgb(0xCB, 0xD0, 0xDB),
    tool_ink: rgb(0xA9, 0xB0, 0xC4),
    dim: rgb(0x62, 0x72, 0xA4),
    border: rgb(0x7C, 0x83, 0xA9),
    user_fg: rgb(0xAD, 0xB5, 0xCB),
    user_bg: rgb(0x44, 0x47, 0x5A),
    tool_bg: rgb(0x34, 0x37, 0x46),
    selection_bg: rgb(0x56, 0x5A, 0x72),
    accent: rgb(0x8B, 0xE9, 0xFD),
    on_accent: rgb(0x28, 0x2A, 0x36),
    link: rgb(0xBD, 0x93, 0xF9),
    success: rgb(0x50, 0xFA, 0x7B),
    error: rgb(0xFF, 0x55, 0x55),
    warning: rgb(0xFF, 0xB8, 0x6C),
    purple: rgb(0xFF, 0x79, 0xC6),
    diff_add_bg: rgb(0x2F, 0x4F, 0x42),
    diff_del_bg: rgb(0x4F, 0x32, 0x3C),
    diff_add_mark_bg: rgb(0x39, 0x81, 0x53),
    diff_del_mark_bg: rgb(0x82, 0x3C, 0x43),
    pulse_dim: rgb(0x44, 0x47, 0x5A),
    code: CodeTheme::Dracula,
};

/// Nord —— 霜青（`nord8`）强调色配霜蓝（`nord9`）链接，雪暴墨色，
/// 极夜底色与极光色调。
const NORD: Palette = Palette {
    text: rgb(0xEC, 0xEF, 0xF4),
    text_muted: rgb(0xD8, 0xDE, 0xE9),
    tool_ink: rgb(0xB4, 0xBC, 0xC9),
    dim: rgb(0x7B, 0x88, 0xA1),
    border: rgb(0x61, 0x6E, 0x88),
    user_fg: rgb(0x92, 0x9A, 0xAA),
    user_bg: rgb(0x3B, 0x42, 0x52),
    tool_bg: rgb(0x33, 0x39, 0x47),
    selection_bg: rgb(0x4C, 0x56, 0x6A),
    accent: rgb(0x88, 0xC0, 0xD0),
    on_accent: rgb(0x2E, 0x34, 0x40),
    link: rgb(0x81, 0xA1, 0xC1),
    success: rgb(0xA3, 0xBE, 0x8C),
    error: rgb(0xBF, 0x61, 0x6A),
    warning: rgb(0xEB, 0xCB, 0x8B),
    purple: rgb(0xB4, 0x8E, 0xAD),
    diff_add_bg: rgb(0x43, 0x4D, 0x4E),
    diff_del_bg: rgb(0x48, 0x3C, 0x48),
    diff_add_mark_bg: rgb(0x5F, 0x6E, 0x60),
    diff_del_mark_bg: rgb(0x6B, 0x47, 0x52),
    pulse_dim: rgb(0x4C, 0x56, 0x6A),
    code: CodeTheme::Nord,
};

/// Gruvbox Dark（medium）—— 水绿强调色配蓝链接，温暖的 `fg`/`fg2`
/// 墨色，`gray` 作暗色，`bg1`/`bg2` 作底色。
const GRUVBOX: Palette = Palette {
    text: rgb(0xEB, 0xDB, 0xB2),
    text_muted: rgb(0xD5, 0xC4, 0xA1),
    tool_ink: rgb(0xB8, 0xA9, 0x8F),
    dim: rgb(0x92, 0x83, 0x74),
    border: rgb(0xA8, 0x99, 0x84),
    user_fg: rgb(0xA8, 0x99, 0x84),
    user_bg: rgb(0x3C, 0x38, 0x36),
    tool_bg: rgb(0x32, 0x30, 0x2F),
    selection_bg: rgb(0x50, 0x49, 0x45),
    accent: rgb(0x8E, 0xC0, 0x7C),
    on_accent: rgb(0x28, 0x28, 0x28),
    link: rgb(0x83, 0xA5, 0x98),
    success: rgb(0xB8, 0xBB, 0x26),
    error: rgb(0xFB, 0x49, 0x34),
    warning: rgb(0xFA, 0xBD, 0x2F),
    purple: rgb(0xD3, 0x86, 0x9B),
    diff_add_bg: rgb(0x42, 0x42, 0x28),
    diff_del_bg: rgb(0x4E, 0x2E, 0x2A),
    diff_add_mark_bg: rgb(0x64, 0x66, 0x27),
    diff_del_mark_bg: rgb(0x81, 0x36, 0x2D),
    pulse_dim: rgb(0x66, 0x5C, 0x54),
    code: CodeTheme::GruvboxDark,
};

/// Solarized Dark —— `base1`/`base0` 墨色，`base01`/`base00` 作暗色与
/// 边框，`base02` 底色，青强调色配蓝链接。它的 `base03` 是暗到发黑的蓝，
/// 所以 diff 淡色混入四分之一该色相（标记混一半），而其他主题混 18%
/// （标记 42%）。
const SOLARIZED: Palette = Palette {
    text: rgb(0x93, 0xA1, 0xA1),
    text_muted: rgb(0x83, 0x94, 0x96),
    tool_ink: rgb(0x6E, 0x82, 0x85),
    dim: rgb(0x58, 0x6E, 0x75),
    border: rgb(0x65, 0x7B, 0x83),
    user_fg: rgb(0x65, 0x7B, 0x83),
    user_bg: rgb(0x07, 0x36, 0x42),
    tool_bg: rgb(0x04, 0x2F, 0x3A),
    selection_bg: rgb(0x1F, 0x47, 0x51),
    accent: rgb(0x2A, 0xA1, 0x98),
    on_accent: rgb(0x00, 0x2B, 0x36),
    link: rgb(0x26, 0x8B, 0xD2),
    success: rgb(0x85, 0x99, 0x00),
    error: rgb(0xDC, 0x32, 0x2F),
    warning: rgb(0xB5, 0x89, 0x00),
    purple: rgb(0x6C, 0x71, 0xC4),
    diff_add_bg: rgb(0x21, 0x46, 0x28),
    diff_del_bg: rgb(0x37, 0x2D, 0x34),
    diff_add_mark_bg: rgb(0x42, 0x62, 0x1B),
    diff_del_mark_bg: rgb(0x6E, 0x2E, 0x32),
    pulse_dim: rgb(0x3F, 0x5A, 0x60),
    code: CodeTheme::SolarizedDark,
};

/// Monokai —— 青强调色配紫链接，注释的棕灰作暗色，行高亮底色作气泡底；
/// 它只有六个色相，于是“紫”角色由黄色担任，橙色留给警示。
const MONOKAI: Palette = Palette {
    text: rgb(0xF8, 0xF8, 0xF2),
    text_muted: rgb(0xCF, 0xCF, 0xC2),
    tool_ink: rgb(0xA8, 0xA8, 0x9A),
    dim: rgb(0x75, 0x71, 0x5E),
    border: rgb(0x90, 0x90, 0x8A),
    user_fg: rgb(0xB6, 0xB4, 0xA8),
    user_bg: rgb(0x3E, 0x3D, 0x32),
    tool_bg: rgb(0x30, 0x31, 0x2A),
    selection_bg: rgb(0x49, 0x48, 0x3E),
    accent: rgb(0x66, 0xD9, 0xEF),
    on_accent: rgb(0x27, 0x28, 0x22),
    link: rgb(0xAE, 0x81, 0xFF),
    success: rgb(0xA6, 0xE2, 0x2E),
    error: rgb(0xF9, 0x26, 0x72),
    warning: rgb(0xFD, 0x97, 0x1F),
    purple: rgb(0xE6, 0xDB, 0x74),
    diff_add_bg: rgb(0x3E, 0x49, 0x24),
    diff_del_bg: rgb(0x4D, 0x28, 0x30),
    diff_add_mark_bg: rgb(0x5C, 0x76, 0x27),
    diff_del_mark_bg: rgb(0x7F, 0x27, 0x44),
    pulse_dim: rgb(0x49, 0x48, 0x3E),
    code: CodeTheme::Monokai,
};

/// 终端自带的十六色 —— 不含任何 RGB，于是 TUI 穿上终端配置成什么样就是
/// 什么样，即 Claude Code 的“仅 ANSI 颜色”模式。十六色调色板表达不了的
/// 就宁可不表达：diff 行保留终端底色（只有标记着色，都落在亮黑上，让一行的
/// 正负号说明它是哪种），渐变与微光在其两端之间取步进而非混合
/// （[`super::wrap::lerp_color`]），`pulse` spinner 保持静止，因为它的呼吸
/// 两端是同一个亮黑 —— 而运行中的项目符号照旧闪烁，闪烁本就不需要第二种
/// 色调。回复正文是终端的默认前景色，这正是重点所在。
const ANSI: Palette = Palette {
    text: Color::Reset,
    text_muted: Color::Gray,
    tool_ink: Color::Gray,
    dim: Color::DarkGray,
    border: Color::Gray,
    user_fg: Color::Gray,
    user_bg: Color::DarkGray,
    tool_bg: Color::Reset,
    selection_bg: Color::DarkGray,
    accent: Color::Cyan,
    on_accent: Color::Black,
    link: Color::Blue,
    success: Color::Green,
    error: Color::Red,
    warning: Color::Yellow,
    purple: Color::Magenta,
    diff_add_bg: Color::Reset,
    diff_del_bg: Color::Reset,
    diff_add_mark_bg: Color::DarkGray,
    diff_del_mark_bg: Color::DarkGray,
    pulse_dim: Color::DarkGray,
    code: CodeTheme::Ansi,
};

/// `theme` 所使用的调色板。
#[must_use]
pub(super) const fn palette_of(theme: Theme) -> &'static Palette {
    match theme {
        Theme::Zeroth => &ZEROTH,
        Theme::Macchiato => &MACCHIATO,
        Theme::Frappe => &FRAPPE,
        Theme::Latte => &LATTE,
        Theme::OneDark => &ONE_DARK,
        Theme::Dracula => &DRACULA,
        Theme::Nord => &NORD,
        Theme::Gruvbox => &GRUVBOX,
        Theme::Solarized => &SOLARIZED,
        Theme::Monokai => &MONOKAI,
        Theme::Ansi => &ANSI,
    }
}

thread_local! {
    /// 显式的**代码主题**覆盖，与界面主题相互独立：`/settings` 的
    /// *Markdown Catppuccin* 行会把 Catppuccin Mocha 设在这里。`None`
    /// 表示跟随调色板（`docs/ui/markdown.md`）。
    static CODE_OVERRIDE: Cell<Option<CodeTheme>> = const { Cell::new(None) };
}

/// 围栏代码块与文件单元格做语法高亮所用的代码主题：有显式覆盖就用覆盖，
/// 否则用活动调色板自带的。
#[must_use]
pub(super) fn code_theme() -> CodeTheme {
    CODE_OVERRIDE
        .with(Cell::get)
        .unwrap_or_else(|| palette().code)
}

/// 设置（或清除）代码主题覆盖。边界层在启动时以及 *Markdown Catppuccin*
/// 设置每次变更时调用。
pub fn set_code_theme(code: Option<CodeTheme>) {
    CODE_OVERRIDE.with(|cell| cell.set(code));
}

thread_local! {
    /// 本线程上每个渲染器绘制时所用的主题。事件循环在一个线程上绘制，
    /// 因此一个单元格就是应用的全部状态；每个测试线程各有一份，默认以
    /// 默认主题初始化，所以某个在别的主题下渲染的测试（经由
    /// [`with_theme`]）不会打扰其他测试。
    static CURRENT: Cell<Theme> = const { Cell::new(Theme::Zeroth) };
}

/// 渲染器当前绘制所用的主题。
#[must_use]
pub fn active_theme() -> Theme {
    CURRENT.with(Cell::get)
}

/// 从此刻起，让 `theme` 成为本线程上每个渲染器绘制所用的主题 —— 由边界层
/// 调用：启动时（构建横幅之前），以及 `/theme` 切换时（用新主题重绘对话的
/// 清除重建之前，`docs/ui/theme.md`）。纯粹的
/// [`zeroth_app::app::App::theme`] 记录同一个选择；两者在那里保持相等。
pub fn activate_theme(theme: Theme) {
    CURRENT.with(|current| current.set(theme));
}

/// 具名颜色的亮色孪生（`Red` → `LightRed`），或颜色本身：终端十六色主题借此
/// 为某个色相取得第二种色调，而 RGB 主题会直接混合出一种
/// （`docs/ui/theme.md`）。
#[must_use]
pub(super) const fn bright(color: Color) -> Color {
    match color {
        Color::Red => Color::LightRed,
        Color::Green => Color::LightGreen,
        Color::Yellow => Color::LightYellow,
        Color::Blue => Color::LightBlue,
        Color::Magenta => Color::LightMagenta,
        Color::Cyan => Color::LightCyan,
        Color::Gray => Color::White,
        Color::DarkGray => Color::Gray,
        other => other,
    }
}

/// 在 `theme` 活动的情况下运行 `f`，随后恢复此前的活动主题 —— `/theme`
/// 选择器借此在高亮主题下渲染预览单元格，而屏幕其余部分保持会话主题
/// （`docs/ui/theme.md`）；测试也借此在某个主题下渲染而不泄漏它。panic 时
/// 同样会恢复，因此闭包内失败的断言不会给同一线程上后续的测试重新染色。
pub fn with_theme<T>(theme: Theme, f: impl FnOnce() -> T) -> T {
    struct Restore(Theme);
    impl Drop for Restore {
        fn drop(&mut self) {
            activate_theme(self.0);
        }
    }
    let _previous = Restore(active_theme());
    activate_theme(theme);
    f()
}

/// 活动主题的调色板 —— [`super::theme`] 里每个颜色访问器读取的就是它。
#[must_use]
pub(super) fn palette() -> &'static Palette {
    palette_of(active_theme())
}
