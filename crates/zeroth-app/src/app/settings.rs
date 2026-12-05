//! 内联 `/settings` 菜单：打开后的搜索与选择、由实时会话派生的行，以及
//! Enter/空格触发的循环切换。
//!
//! 它是 [`super::model_picker`] 的姊妹 —— 同样的内联形态、同样独占全部按键 ——
//! 数据来自纯粹的 [`crate::settings`] 模型。行是**每次现算、从不存储**的，
//! 因此取值列不可能偏离会话的真实状态。参见 `docs/state/settings.md`。

use super::views::TOOL_VIEW_PAGE;
use super::*;

use crate::settings::{SettingAvailability, SettingKey};

/// PageUp/PageDown 一次移动的行数（与 `/model` 选择器同页大小）。
const SETTINGS_PAGE: usize = TOOL_VIEW_PAGE;

/// 菜单里的一行，由 [`App::setting_rows`] 按需生成。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingRow {
    /// 这一行对应的设置项。
    pub key: SettingKey,
    /// 左列 —— 设置项名称。
    pub label: &'static str,
    /// 右列 —— **生效中**的值；本会话完全无法运行该功能时带
    /// `(unavailable)` 后缀。
    pub value: String,
    /// 该行高亮时显示在列表下方的一行说明。
    pub description: &'static str,
    /// Enter/空格是否真的能切换它。
    pub available: bool,
}

/// 已打开的 `/settings` 菜单状态（关闭时 [`App`] 上为 `None`）。
///
/// 与 [`ModelPicker`] 一样，它在底部实时区域**替换输入框**并在打开期间独占
/// 全部按键；但这里没有需要加载的东西，也就没有加载状态 —— 菜单一打开，
/// 行就已经存在。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SettingsPicker {
    /// 高亮行在当前过滤结果中的下标。
    pub selected: usize,
    /// 逐字搜索的查询串 —— 可打印键（**空格除外**，空格是循环键）追加，
    /// Backspace 弹出，Esc 先清空再关闭。
    pub query: String,
}

impl App {
    /// 会话当前的设置 —— 边界层据此决定是否显示思考过程、是否提供工具、
    /// 是否对工作树做快照等等。
    #[must_use]
    pub const fn settings(&self) -> &crate::settings::SessionSettings {
        &self.settings
    }

    /// 供边界层启动时播种的可变入口（文件 + `ZEROTH_*` 覆盖项）。纯逻辑的
    /// 按键处理不经过这里，而是走菜单自己的 `cycle_selected_setting`。
    pub const fn settings_mut(&mut self) -> &mut crate::settings::SessionSettings {
        &mut self.settings
    }

    /// 注入本宿主实际能运行的功能（`set_clock` 的模式）：边界层无法提供的
    /// 功能显示 `(unavailable)`，并拒绝切换。参见 `docs/state/settings.md`。
    pub const fn set_setting_availability(&mut self, availability: SettingAvailability) {
        self.settings.availability = availability;
    }

    /// 打开内联 `/settings` 菜单。先收起 `?` 面板、命令面板和文件选择器
    /// （它们与被菜单接管的输入框共用位置），但**不**离开
    /// [`View::Conversation`] —— 菜单是内联的，不是覆盖层。
    pub fn open_settings(&mut self) {
        self.shortcuts_open = false;
        self.command_menu = None;
        self.overlays.file_search = None;
        self.overlays.skill_picker = None;
        self.composer.backtrack = Backtrack::default();
        self.menus.settings_picker = Some(SettingsPicker::default());
    }

    /// 收起菜单（查询为空时按 Esc，或 Ctrl+C）：输入框回来。不切换视图 ——
    /// 它从来就不是覆盖层。
    pub fn close_settings(&mut self) {
        self.menus.settings_picker = None;
    }

    /// 菜单当前显示的行：名称或说明包含查询串（不区分大小写的子串；空查询
    /// 则全部）的所有设置项，按注册表顺序。每次调用都从实时状态现算 ——
    /// `/model` 选择器 `matches` 的模式。
    #[must_use]
    pub fn setting_rows(&self) -> Vec<SettingRow> {
        let query = self
            .menus
            .settings_picker
            .as_ref()
            .map(|picker| picker.query.to_lowercase())
            .unwrap_or_default();
        let mode = self.permission_mode();
        SettingKey::ALL
            .iter()
            .filter(|key| {
                query.is_empty()
                    || key.label().to_lowercase().contains(&query)
                    || key.description().to_lowercase().contains(&query)
            })
            .map(|&key| SettingRow {
                key,
                label: key.label(),
                value: self.settings.value_text(key, mode),
                description: key.description(),
                available: self.settings.is_available(key, mode),
            })
            .collect()
    }

    /// 高亮的行 —— 菜单打开且查询至少命中一行时才有值。
    #[must_use]
    pub fn highlighted_setting(&self) -> Option<SettingRow> {
        let picker = self.menus.settings_picker.as_ref()?;
        self.setting_rows().into_iter().nth(picker.selected)
    }

    /// Enter/空格：推进高亮的设置项，并告诉主循环需要重新应用什么。
    ///
    /// 有两个旋钮不属于纯数据块，因此改走别的路径：**权限模式**返回既有的
    /// [`Action::SetPermissionMode`]（同一个状态、两扇门 —— Shift+Tab 的路径
    /// 镜像那道闸门、扫过被覆盖的请求并持久化项目条目）；而*不可用*的设置项
    /// 会用 toast 说明原因，不会默默无反应。其余设置都在这里推进，再由边界层
    /// 应用（[`Action::SettingChanged`]）。
    fn cycle_selected_setting(&mut self) -> Action {
        let Some(row) = self.highlighted_setting() else {
            return Action::None;
        };
        if row.key == SettingKey::PermissionMode {
            return self.toggle_permission_mode();
        }
        if !row.available {
            // 句子围绕标签组织，而不是接在标签后面，因此单数行和复数行读起来
            // 都通顺（"Can't change Checkpoints…" / "…Permission mode…"）。
            return Action::Toast(zeroth_state::i18n::app::settings_cannot_change(row.label));
        }
        if !self.settings.cycle(row.key) {
            return Action::None;
        }
        // 每次调用如今都是独立的 cell：打开的工具组原先持有的读取由行触发的
        // 重建渲染出来；反过来，运行中的回合提交为 cell 的读取会成为它持有的
        // 打开组（docs/ui/tool-groups.md）。
        if row.key == SettingKey::Verbose {
            if self.settings.verbose {
                self.drop_tool_group();
            } else {
                self.hold_trailing_group();
            }
        }
        Action::SettingChanged(row.key)
    }

    /// 内联 `/settings` 菜单打开时的按键处理。沿用 `/model` 选择器的语法，
    /// 另有**空格**作为第二个循环键 —— 正因如此，普通空格永远不会进入搜索。
    /// 打开期间**独占**所有按键（在 [`on_key`] 顶部路由）。
    ///
    /// [`on_key`]: App::on_key
    pub(super) fn on_key_settings(&mut self, key: KeyEvent) -> Action {
        // Ctrl+C 关闭菜单（绝不退出 —— 它独占按键期间，清空输入框/退出的
        // 规则不适用），与 `/model` 选择器一致。
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.close_settings();
            return Action::CloseSettings;
        }
        // 空查询下的 Esc 直接关闭；有查询则只是清空它。
        if key.code == KeyCode::Esc
            && self
                .menus
                .settings_picker
                .as_ref()
                .is_some_and(|picker| picker.query.is_empty())
        {
            self.close_settings();
            return Action::CloseSettings;
        }
        // Enter 和空格都切换 —— 菜单保持打开，一次来访可以调好多个旋钮。
        if matches!(key.code, KeyCode::Enter | KeyCode::Char(' ')) {
            return self.cycle_selected_setting();
        }
        let len = self.setting_rows().len();
        let last = len.saturating_sub(1);
        let Some(picker) = self.menus.settings_picker.as_mut() else {
            return Action::None;
        };
        match key.code {
            KeyCode::Up => picker.selected = wrap_step(picker.selected, len, -1),
            KeyCode::Down => picker.selected = wrap_step(picker.selected, len, 1),
            KeyCode::PageUp => picker.selected = picker.selected.saturating_sub(SETTINGS_PAGE),
            KeyCode::PageDown => picker.selected = (picker.selected + SETTINGS_PAGE).min(last),
            KeyCode::Home => picker.selected = 0,
            KeyCode::End => picker.selected = last,
            KeyCode::Esc | KeyCode::Backspace => {
                if key.code == KeyCode::Esc {
                    picker.query.clear();
                } else {
                    picker.query.pop();
                }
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
