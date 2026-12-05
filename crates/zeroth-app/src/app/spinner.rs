//! 状态行的 spinner 样式：可用动画的固定目录、会话当前选中的样式，以及
//! 用来切换样式的内联 `/spinner` 选择器。参见 `docs/ui/spinner.md`。
//!
//! 选择器沿用 `/settings` 菜单的形态：内联面板、独占全部按键、逐行搜索；
//! 每一行对应一种样式，且页面是**实时**的 —— 每行旁边跑着自己的 spinner，
//! 高亮行还会以整条示例状态行的形式预览，两者都按边界注入的帧时钟
//! （[`App::set_pulse`]）推进。`ui` 侧直接复用状态行的渲染器，因此预览与
//! 真实回合不可能出现偏差。选择结果由边界层（`tui::config`）写入
//! `{config_home}/spinner.json`，遵循 `config.json` 的**按工作目录**规则
//! （`docs/state/per-directory-state.md`）；纯粹的格式由 [`LookFile`] 的
//! [`SpinnerFile`] 实例负责。
//!
//! 这里的目录只描述**身份**：名字、说明和顺序。每种样式具体长什么样
//! （帧、节奏、颜色）属于视觉层，和其它视觉决定一起放在 `ui::theme`
//! （`spinner_spans` 把 [`Spinner`] 映射为帧）。

use super::views::TOOL_VIEW_PAGE;
use super::*;

/// PageUp/PageDown 一次跳过的行数（与 `/settings` 页面一致）。
const SPINNER_PAGE: usize = TOOL_VIEW_PAGE;

/// 状态行的一种 spinner 样式 —— 回合进行中撑起
/// `{spinner} {verb}… ({elapsed} · …)` 那一行的动画。目录是固定的，
/// [`Spinner::ALL`] 按选择器里的顺序列出全部样式。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Spinner {
    /// 彗星：在两道暗墙之间做一次 Larson 扫描。目录出现之前状态行就是这个
    /// 样子，列表也仍以它开头；默认值已改为 [`Gravity`](Self::Gravity)。
    Comet,
    /// 一颗球沿盲文轨道跳跃，到墙边反弹 —— 彗星的轨迹，外加四行真正的
    /// 纵向运动。默认值：没有 `spinner.json` 条目时用它。
    #[default]
    Gravity,
    /// 一道波沿同一条盲文轨道滚下，并在墙边反射。
    Wave,
    /// 一点火花绽放成星再收拢，使用横幅的渐变色。
    Sparkle,
    /// 经典盲文点。
    Dots,
    /// 吉祥物自己的象限方块字形，按横幅渐变旋转。
    Blocks,
    /// 一个点由暗到亮地呼吸 —— 运行中工具项目符号的脉搏。
    Pulse,
    /// 一根像电平表一样起落的横条。
    Bars,
    /// 经典的 ASCII 转线，适合缺少上述字形的字体。
    Line,
}

impl Spinner {
    /// 全部样式，按 `/spinner` 选择器的显示顺序。
    pub const ALL: [Self; 9] = [
        Self::Comet,
        Self::Gravity,
        Self::Wave,
        Self::Sparkle,
        Self::Dots,
        Self::Blocks,
        Self::Pulse,
        Self::Bars,
        Self::Line,
    ];

    /// 名字与说明成对给出，供下面两个访问器共用。
    const fn catalog_entry(self) -> (&'static str, &'static str) {
        match self {
            Self::Comet => ("comet", "A comet sweeping between two dim walls"),
            Self::Gravity => ("gravity", "A ball hopping along the track, wall to wall"),
            Self::Wave => ("wave", "A wave rolling down the track and back again"),
            Self::Sparkle => (
                "sparkle",
                "A spark blooming into a star in the banner's cyan",
            ),
            Self::Dots => ("dots", "The classic braille dots, circling"),
            Self::Blocks => (
                "blocks",
                "The mascot's block glyphs, turning in its gradient",
            ),
            Self::Pulse => (
                "pulse",
                "One dot breathing dim to bright, like a running tool",
            ),
            Self::Bars => ("bars", "A bar rising and falling like a level meter"),
            Self::Line => ("line", "The classic spinning line, in any font"),
        }
    }

    /// 选择器里显示、`spinner.json` 里记录的小写名字。
    #[must_use]
    pub const fn name(self) -> &'static str {
        self.catalog_entry().0
    }

    /// 预览标题下的一行说明 —— 短到在标准 80 列终端的预览栏里能一眼读完。
    #[must_use]
    pub const fn description(self) -> &'static str {
        self.catalog_entry().1
    }

    /// 目录里名为 `name` 的样式（不区分大小写）；`spinner.json` 读回时
    /// 用到这里（[`Look::from_name`]）。
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|style| style.name().eq_ignore_ascii_case(name))
    }
}

/// 目录在 `spinner.json` 里的部分：记录选择所用的键，名字映射沿用上面的实现
/// （`docs/state/per-directory-state.md`）。
impl Look for Spinner {
    const KEY: &'static str = "spinner";

    fn name(self) -> &'static str {
        Self::name(self)
    }

    fn from_name(name: &str) -> Option<Self> {
        Self::from_name(name)
    }
}

/// `/spinner` 选择器的一行：样式本身，以及它是否就是会话当前的样式
/// （对勾，即 `/model` 选择器里的活动标记）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpinnerRow {
    /// 这一行对应的样式。
    pub spinner: Spinner,
    /// 是否是会话当前使用的样式。
    pub active: bool,
}

/// 已打开的 `/spinner` 选择器状态（关闭时 [`App`] 上为 `None`）。
///
/// 与 `/settings` 一样，它**替换**底部实时区域里的输入框，并在打开期间
/// 独占所有按键；目录是常量，所以无需加载，也没有加载状态。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SpinnerPicker {
    /// 当前过滤结果中高亮行的下标。
    pub selected: usize,
    /// 逐字搜索的查询串 —— 可打印键（**空格除外**，空格用于选择，即
    /// `/settings` 的语法）追加，Backspace 弹出，Esc 先清空再关闭。
    pub query: String,
    /// 选择器打开那一刻的帧时钟（[`App::pulse`]）。页面预览从这里开始计时，
    /// 因此示例状态行出现时显示 `0s`，浏览期间一路计数 —— 相当于一个刚开始
    /// 的回合，而不是从主循环启动起就在走的时钟。
    pub opened_at: Duration,
}

impl App {
    /// 会话当前的状态行 spinner 样式 —— 回合运行时状态行以它开场。
    #[must_use]
    pub const fn spinner(&self) -> Spinner {
        self.spinner
    }

    /// 设置 spinner 样式（边界层启动时从 `spinner.json` 播种，或选择器里
    /// 按 Enter）。纯实时状态，状态行从不提交，所以切换在下一帧即可见。
    pub const fn set_spinner(&mut self, spinner: Spinner) {
        self.spinner = spinner;
    }

    /// 打开内联 `/spinner` 选择器，高亮停在当前样式上。会先收起 `?` 面板、
    /// 命令面板和文件选择器（它们与选择器共用输入框）—— 即 `/settings`
    /// 打开时的规则。
    pub fn open_spinner_picker(&mut self) {
        self.shortcuts_open = false;
        self.command_menu = None;
        self.overlays.file_search = None;
        self.overlays.skill_picker = None;
        self.composer.backtrack = Backtrack::default();
        let selected = Spinner::ALL
            .iter()
            .position(|&style| style == self.spinner)
            .unwrap_or(0);
        self.menus.spinner_picker = Some(SpinnerPicker {
            selected,
            query: String::new(),
            opened_at: self.pulse,
        });
    }

    /// 关闭选择器（查询为空时按 Esc，或按 Ctrl+C）：输入框回来。不切换视图 ——
    /// 它从来就不是覆盖层。
    pub fn close_spinner_picker(&mut self) {
        self.menus.spinner_picker = None;
    }

    /// 选择器当前显示的行：名字或说明包含查询串（不区分大小写的子串；
    /// 空查询则全部）的所有样式，按目录顺序排列 —— 即 `/settings` 菜单的
    /// 过滤规则。
    #[must_use]
    pub fn spinner_rows(&self) -> Vec<SpinnerRow> {
        let needle = self
            .menus
            .spinner_picker
            .as_ref()
            .map(|picker| picker.query.to_lowercase())
            .unwrap_or_default();
        Spinner::ALL
            .into_iter()
            .filter(|style| {
                needle.is_empty()
                    || style.name().contains(&needle)
                    || style.description().to_lowercase().contains(&needle)
            })
            .map(|spinner| SpinnerRow {
                spinner,
                active: spinner == self.spinner,
            })
            .collect()
    }

    /// 高亮的样式 —— 选择器打开且查询命中至少一行时才有值。
    #[must_use]
    pub fn highlighted_spinner(&self) -> Option<Spinner> {
        let picker = self.menus.spinner_picker.as_ref()?;
        let rows = self.spinner_rows();
        let index = picker.selected.min(rows.len().saturating_sub(1));
        rows.get(index).map(|row| row.spinner)
    }

    /// 选择器在帧时钟上已打开的时长 —— 页面实时预览（以及每行的 spinner）
    /// 以此为动画基准，所以示例行像刚开始的回合一样从 `0s` 计起。选择器
    /// 关闭时为零。见 [`SpinnerPicker::opened_at`]。
    #[must_use]
    pub fn spinner_preview_elapsed(&self) -> Duration {
        self.menus
            .spinner_picker
            .as_ref()
            .map_or(Duration::ZERO, |picker| {
                self.pulse.saturating_sub(picker.opened_at)
            })
    }

    /// Enter/空格：采用高亮样式并关闭。纯状态变更在此完成；主循环负责持久化
    /// 并用 toast 确认（[`Action::SelectSpinner`]）。
    fn select_highlighted_spinner(&mut self) -> Action {
        let Some(spinner) = self.highlighted_spinner() else {
            return Action::None;
        };
        self.spinner = spinner;
        self.menus.spinner_picker = None;
        Action::SelectSpinner(spinner)
    }

    /// 内联 `/spinner` 选择器打开时的按键处理 —— 沿用 `/settings` 菜单的
    /// 语法（Enter 与空格都能选中，因此空格永远不会进入搜索）。打开期间
    /// **独占**所有按键（在 [`on_key`] 顶部路由）。
    ///
    /// [`on_key`]: App::on_key
    pub(super) fn on_key_spinner_picker(&mut self, key: KeyEvent) -> Action {
        // Ctrl+C 关闭选择器（不会退出 —— 它独占按键期间，清空输入框/退出的
        // 规则不适用），与 `/settings` 菜单一致。
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.close_spinner_picker();
            return Action::CloseSpinnerPicker;
        }
        // 预览已经展示了落点，选中就是选择器唯一的职责。
        if matches!(key.code, KeyCode::Enter | KeyCode::Char(' ')) {
            return self.select_highlighted_spinner();
        }
        // 空查询下的 Esc 直接关闭；有查询则只是清空它（见下面的分支）。
        if key.code == KeyCode::Esc
            && self
                .menus
                .spinner_picker
                .as_ref()
                .is_some_and(|picker| picker.query.is_empty())
        {
            self.close_spinner_picker();
            return Action::CloseSpinnerPicker;
        }
        let rows = self.spinner_rows().len();
        let last = rows.saturating_sub(1);
        let Some(picker) = self.menus.spinner_picker.as_mut() else {
            return Action::None;
        };
        match key.code {
            KeyCode::Up => picker.selected = wrap_step(picker.selected, rows, -1),
            KeyCode::Down => picker.selected = wrap_step(picker.selected, rows, 1),
            KeyCode::PageUp => picker.selected = picker.selected.saturating_sub(SPINNER_PAGE),
            KeyCode::PageDown => picker.selected = (picker.selected + SPINNER_PAGE).min(last),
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
