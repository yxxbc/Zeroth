//! 颜色主题：整个 TUI 可以换上的调色板目录 —— 每个条目是一套完整设计系统，
//! 既包含界面（强调色、语义色、代码块语法主题），也包含会话当前选中的那套，
//! 以及用来切换的内联 `/theme` 选择器。参见 `docs/ui/theme.md`。
//!
//! 选择器的形态与 `/spinner` 一致 —— 同样的内联边框、同样独占全部按键的
//! 逐字搜索 —— 每行一个主题；但它的预览画在**真实单元格**上：一个用户气泡、
//! 一个 `Edit` diff 单元格、一条带代码块的助手回复，全部由对话自己使用的
//! 构建器渲染，因此选择器展示的内容与按 Enter 后得到的内容不可能不一致。
//! 选择由边界层持久化到 `{config_home}/theme.json`（`tui::config`）；纯粹的
//! 格式在本模块里（[`theme_file_json`] / [`parse_theme_file`]）。
//!
//! 这里的目录只描述**身份** —— 名字、标题、说明、顺序。每个主题具体长什么样
//! （调色板和 syntect 主题）属于视觉层，放在 `ui::theme`（那里的 `palette_of`
//! 把 [`Theme`] 映射为调色板），即 `/spinner` 的规则。

use super::views::TOOL_VIEW_PAGE;
use super::*;

/// PageUp/PageDown 一次移动的行数（与 `/settings` 页面一致）。
const THEME_PAGE: usize = TOOL_VIEW_PAGE;

/// 一种颜色主题 —— 界面调色板（选择器高亮用的强调色、成功/错误/警告色、
/// 暗灰、用户气泡、diff 着色）与配套的代码块语法主题。目录固定，
/// [`Theme::ALL`] 按选择器顺序列出。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Theme {
    /// Zeroth —— 产品自己的调色板：品牌青、紫罗兰与深靛色底。默认值。
    #[default]
    Zeroth,
    /// Catppuccin Macchiato。
    Macchiato,
    /// Catppuccin Frappé。
    Frappe,
    /// Catppuccin Latte —— 浅色版本。
    Latte,
    /// One Dark —— TUI 最初的界面配色，搭配 Atom 的 One Dark 代码主题。
    OneDark,
    /// Dracula。
    Dracula,
    /// Nord。
    Nord,
    /// Gruvbox（深色）。
    Gruvbox,
    /// Solarized（深色）。
    Solarized,
    /// Monokai。
    Monokai,
    /// 终端自己的十六种 ANSI 颜色 —— TUI 跟随终端配置的调色板。
    Ansi,
}

impl Theme {
    /// 全部主题，按 `/theme` 选择器的显示顺序。
    pub const ALL: [Self; 11] = [
        Self::Zeroth,
        Self::Macchiato,
        Self::Frappe,
        Self::Latte,
        Self::OneDark,
        Self::Dracula,
        Self::Nord,
        Self::Gruvbox,
        Self::Solarized,
        Self::Monokai,
        Self::Ansi,
    ];

    /// 选择器里显示、`theme.json` 里记录的小写名字。
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Zeroth => "zeroth",
            Self::Macchiato => "macchiato",
            Self::Frappe => "frappe",
            Self::Latte => "latte",
            Self::OneDark => "onedark",
            Self::Dracula => "dracula",
            Self::Nord => "nord",
            Self::Gruvbox => "gruvbox",
            Self::Solarized => "solarized",
            Self::Monokai => "monokai",
            Self::Ansi => "ansi",
        }
    }

    /// 主题的正式名称 —— 说明文本以它开头，于是光秃秃的行名会在预览下方
    /// 得到解释。
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Zeroth => "Zeroth",
            Self::Macchiato => "Catppuccin Macchiato",
            Self::Frappe => "Catppuccin Frappé",
            Self::Latte => "Catppuccin Latte",
            Self::OneDark => "One Dark",
            Self::Dracula => "Dracula",
            Self::Nord => "Nord",
            Self::Gruvbox => "Gruvbox Dark",
            Self::Solarized => "Solarized Dark",
            Self::Monokai => "Monokai",
            Self::Ansi => "Terminal",
        }
    }

    /// 预览下方的一行说明 —— 标题在前，随后是这个主题的独特之处。
    #[must_use]
    pub const fn description(self) -> &'static str {
        match self {
            Self::Zeroth => "Zeroth — brand cyan, violet and deep indigo (the default)",
            Self::Macchiato => "Catppuccin Macchiato — the medium-dark flavour",
            Self::Frappe => "Catppuccin Frappé — the lightest of the dark flavours",
            Self::Latte => "Catppuccin Latte — the light flavour, for a light terminal",
            Self::OneDark => "One Dark — Atom's classic palette, this TUI's original look",
            Self::Dracula => "Dracula — vivid purple, pink and cyan on a dark ground",
            Self::Nord => "Nord — arctic, bluish and calm",
            Self::Gruvbox => "Gruvbox Dark — retro groove, warm and earthy",
            Self::Solarized => "Solarized Dark — Ethan Schoonover's precision palette",
            Self::Monokai => "Monokai — the classic editor palette",
            Self::Ansi => {
                "Terminal — the terminal's own 16 ANSI colours, so the TUI follows its theme"
            }
        }
    }

    /// 这个主题是否面向**浅色**终端背景 —— 它的文字偏深、着色偏淡，放在
    /// 深色终端上会显得发白。
    #[must_use]
    pub const fn is_light(self) -> bool {
        matches!(self, Self::Latte)
    }

    /// 目录里名为 `name` 的主题（不区分大小写）—— `theme.json` 读回时走这里。
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|theme| theme.name().eq_ignore_ascii_case(name))
    }
}

/// 记录主题的 `theme.json` 内容 —— `{"theme": "zeroth"}`。名字都是静态小写
/// ASCII，因此字面量拼接无需转义（`spinner.json` 的形态，`docs/ui/spinner.md`）。
#[must_use]
pub fn theme_file_json(theme: Theme) -> String {
    format!("{{\n  \"theme\": \"{}\"\n}}\n", theme.name())
}

/// 读回 `theme.json`。解析失败或名字未知时返回 `None` —— 边界层保留默认值
/// （损坏的偏好文件绝不能阻碍启动）。
#[must_use]
pub fn parse_theme_file(text: &str) -> Option<Theme> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    Theme::from_name(value.get("theme")?.as_str()?)
}

/// `/theme` 选择器的一行：主题本身，以及它是否就是会话当前的主题
/// （对勾，即 `/model` 选择器里的活动标记）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThemeRow {
    /// 这一行对应的主题。
    pub theme: Theme,
    /// 是否是会话当前使用的主题。
    pub active: bool,
}

/// 已打开的 `/theme` 选择器状态（关闭时 [`App`] 上为 `None`）。
///
/// 与 [`SpinnerPicker`] 一样，它在底部实时区域**替换输入框**并在打开期间
/// 独占全部按键；目录是常量，所以无需加载，也没有状态。与 spinner 页面不同，
/// 它是静止的 —— 没有任何东西在走 —— 因此不携带时钟。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ThemePicker {
    /// 高亮行在当前过滤结果中的下标。
    pub selected: usize,
    /// 逐字搜索的查询串 —— 可打印键（**空格除外**，空格用于选择，即
    /// `/settings` 的语法）追加，Backspace 弹出，Esc 先清空再关闭。
    pub query: String,
}

impl App {
    /// 会话的颜色主题 —— 边界层激活后（`ui::activate_theme`；纯状态与全局
    /// 调色板在边界层保持一致，`docs/ui/theme.md`）每一行渲染时穿的颜色。
    #[must_use]
    pub const fn theme(&self) -> Theme {
        self.theme
    }

    /// 设置主题（边界层启动时从 `theme.json` 播种，以及选择器里按 Enter）。
    /// 只改纯状态：渲染器读取的调色板由边界层激活，边界层同时会清屏重建，
    /// 让所有已提交的行一起换色。
    pub const fn set_theme(&mut self, theme: Theme) {
        self.theme = theme;
    }

    /// 打开内联 `/theme` 选择器，高亮停在当前主题上。会先收起 `?` 面板、
    /// 命令面板和文件选择器（它们与选择器共用输入框）—— 即 `/settings`
    /// 打开时的规则。
    pub fn open_theme_picker(&mut self) {
        self.shortcuts_open = false;
        self.command_menu = None;
        self.overlays.file_search = None;
        self.overlays.skill_picker = None;
        self.composer.backtrack = Backtrack::default();
        let selected = Theme::ALL
            .iter()
            .position(|&theme| theme == self.theme)
            .unwrap_or(0);
        self.menus.theme_picker = Some(ThemePicker {
            selected,
            query: String::new(),
        });
    }

    /// 关闭选择器（查询为空时按 Esc，或按 Ctrl+C）：输入框回来。不切换视图 ——
    /// 它从来就不是覆盖层。
    pub fn close_theme_picker(&mut self) {
        self.menus.theme_picker = None;
    }

    /// 选择器当前显示的行：名字、标题或说明包含查询串（不区分大小写的子串；
    /// 空查询则全部）的所有主题，按目录顺序 —— 即 `/settings` 菜单的过滤规则。
    #[must_use]
    pub fn theme_rows(&self) -> Vec<ThemeRow> {
        let query = self
            .menus
            .theme_picker
            .as_ref()
            .map(|picker| picker.query.to_lowercase())
            .unwrap_or_default();
        Theme::ALL
            .into_iter()
            .filter(|theme| {
                query.is_empty()
                    || theme.name().contains(&query)
                    || theme.title().to_lowercase().contains(&query)
                    || theme.description().to_lowercase().contains(&query)
            })
            .map(|theme| ThemeRow {
                theme,
                active: theme == self.theme,
            })
            .collect()
    }

    /// 高亮的主题 —— 选择器打开且查询命中至少一行时才有值。
    #[must_use]
    pub fn highlighted_theme(&self) -> Option<Theme> {
        let picker = self.menus.theme_picker.as_ref()?;
        let rows = self.theme_rows();
        let index = picker.selected.min(rows.len().saturating_sub(1));
        rows.get(index).map(|row| row.theme)
    }

    /// Enter/空格：采用高亮主题并关闭。纯状态在这里落地；主循环负责激活
    /// 调色板、持久化选择、清屏重建并用 toast 确认（[`Action::SelectTheme`]）。
    fn select_highlighted_theme(&mut self) -> Action {
        let Some(theme) = self.highlighted_theme() else {
            return Action::None;
        };
        self.theme = theme;
        self.menus.theme_picker = None;
        Action::SelectTheme(theme)
    }

    /// 内联 `/theme` 选择器打开时的按键处理 —— 沿用 `/settings` 菜单的语法
    /// （Enter 与空格都能选中，因此空格永远不会进入搜索）。打开期间**独占**
    /// 所有按键（在 [`on_key`] 顶部路由）。
    ///
    /// [`on_key`]: App::on_key
    pub(super) fn on_key_theme_picker(&mut self, key: KeyEvent) -> Action {
        // Ctrl+C 关闭选择器（绝不退出 —— 它独占按键期间，清空输入框/退出的
        // 规则不适用），与 `/settings` 菜单一致。
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.close_theme_picker();
            return Action::CloseThemePicker;
        }
        // 空查询下的 Esc 直接关闭；有查询则只是清空它。
        if key.code == KeyCode::Esc
            && self
                .menus
                .theme_picker
                .as_ref()
                .is_some_and(|picker| picker.query.is_empty())
        {
            self.close_theme_picker();
            return Action::CloseThemePicker;
        }
        // 预览已经展示了落点，选中就是选择器唯一的职责。
        if matches!(key.code, KeyCode::Enter | KeyCode::Char(' ')) {
            return self.select_highlighted_theme();
        }
        let len = self.theme_rows().len();
        let last = len.saturating_sub(1);
        let Some(picker) = self.menus.theme_picker.as_mut() else {
            return Action::None;
        };
        match key.code {
            KeyCode::Up => picker.selected = wrap_step(picker.selected, len, -1),
            KeyCode::Down => picker.selected = wrap_step(picker.selected, len, 1),
            KeyCode::PageUp => picker.selected = picker.selected.saturating_sub(THEME_PAGE),
            KeyCode::PageDown => picker.selected = (picker.selected + THEME_PAGE).min(last),
            KeyCode::Home => picker.selected = 0,
            KeyCode::End => picker.selected = last,
            KeyCode::Esc => {
                picker.query.clear();
                picker.selected = 0;
            }
            KeyCode::Backspace => {
                picker.query.pop();
                picker.selected = 0;
            }
            KeyCode::Char(c)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                picker.query.push(c);
                picker.selected = 0;
            }
            _ => {}
        }
        Action::None
    }
}
