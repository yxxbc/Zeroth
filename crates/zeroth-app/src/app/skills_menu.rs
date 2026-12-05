//! 内联 `/skills` 菜单：浏览已发现的 skill，并逐个开关。
//!
//! composer 的第五个内联替换面板；它刻意做成 [`super::settings`] 菜单的
//! 孪生体，而不是另起一种形态 —— 同样的边框、同样的 `❯` 逐字搜索、
//! 同样的 `{label}  {value}` 两列、同样的 Enter/空格切换。区别只在于行
//! *是什么*：每行是一个已发现的 skill（而不是一个旋钮），列表下方显示
//! skill 自己的 `description`，于是这个选择器同时也是一个浏览器，能回答
//! “这个 skill 是做什么的？”。
//!
//! 行是**每次现算、从不存储**的（[`App::skill_menu_rows`]），数据来自
//! 打开时边界层注入的快照，因此取值列不可能偏离会话实际提供给模型的东西。
//! 参见 `docs/tools/skills.md`。

use super::views::TOOL_VIEW_PAGE;
use super::*;

use zeroth_kernel::skills::SkillMetadata;

/// PageUp/PageDown 一次移动的行数（与 `/settings` 菜单同页大小）。
const SKILLS_PAGE: usize = TOOL_VIEW_PAGE;

/// 菜单里的一行，由 [`App::skill_menu_rows`] 按需生成。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillMenuRow {
    /// skill 的调用名 —— 左列，也是切换时所用的名字。
    pub name: String,
    /// skill 自己的一行说明；该行高亮时显示在列表下方。
    pub description: String,
    /// 模型当前是否被提供了这个 skill。
    pub enabled: bool,
}

/// 已打开的 `/skills` 菜单状态（关闭时 [`App`] 上为 `None`）。
///
/// 它自己持有 skill 清单，而不是去够注册表：纯逻辑内核从不接触边界层的共享
/// 句柄，所以快照在打开时整体注入 —— 即 `/hooks` 菜单的接缝
/// （`docs/tools/hooks-menu.md`）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SkillsMenu {
    /// 全部已发现的 skill，按优先级排列 —— **包括被关掉的**，因为一个被
    /// 关掉的 skill 恰恰是你需要看见才能重新打开的那个。
    pub skills: Vec<SkillMetadata>,
    /// 当前被关掉的名字集合。
    pub disabled: std::collections::BTreeSet<String>,
    /// 本会话是否整体启用了 skills（`/settings` 里的 **Skills** 行，
    /// `ZEROTH_SKILLS`）。为 `false` 时显示提示，而不是默默列出一堆点了
    /// 也没反应的行 —— `/hooks` 菜单的规则。
    pub session_enabled: bool,
    /// skill 的查找根目录，边界层已把 `~` 相对化。什么都没找到时显示它，
    /// 因为“我的 skill 怎么不在？”是空列表唯一会引出的问题。
    pub roots: Vec<String>,
    /// 高亮行在当前过滤结果中的下标。
    pub selected: usize,
    /// 逐字搜索的查询串 —— 可打印键（**空格除外**，空格是切换键）追加，
    /// Backspace 弹出，Esc 先清空再关闭。
    pub query: String,
}

impl SkillsMenu {
    /// 已发现的 skill 里开着几个 —— 页眉的
    /// `{n} skills · {k} enabled`。
    ///
    /// 顺着 `skills` 数，而不是算 `skills - disabled`：关闭集合里会保留本机
    /// 未安装的名字（`skills.json` 也可能服务于另一台机器上的检出，
    /// `docs/tools/skills.md`），这些不能算到本机头上。
    #[must_use]
    pub fn enabled_count(&self) -> usize {
        self.skills
            .iter()
            .filter(|skill| self.is_enabled(&skill.name))
            .count()
    }

    /// `name` 当前是否开着（不在关闭集合里）。
    fn is_enabled(&self, name: &str) -> bool {
        !self.disabled.contains(name)
    }
}

impl App {
    /// 用边界层的快照打开内联 `/skills` 菜单。先收起 `?` 面板、命令面板和
    /// 文件选择器（它们与被菜单接管的输入框共用位置），但不离开
    /// [`View::Conversation`] —— 菜单是内联的，不是覆盖层。
    pub fn open_skills_menu(
        &mut self,
        skills: Vec<SkillMetadata>,
        disabled: std::collections::BTreeSet<String>,
        session_enabled: bool,
        roots: Vec<String>,
    ) {
        self.shortcuts_open = false;
        self.command_menu = None;
        self.overlays.file_search = None;
        self.overlays.skill_picker = None;
        self.composer.backtrack = Backtrack::default();
        self.menus.skills_menu = Some(SkillsMenu {
            skills,
            disabled,
            session_enabled,
            roots,
            selected: 0,
            query: String::new(),
        });
    }

    /// 收起菜单（查询为空时按 Esc，或 Ctrl+C）：输入框回来。不切换视图 ——
    /// 它从来就不是覆盖层。
    pub fn close_skills_menu(&mut self) {
        self.menus.skills_menu = None;
    }

    /// 菜单当前显示的行：名字或说明包含查询串（不区分大小写的子串；空查询
    /// 则全部）的所有 skill，按发现顺序。每次调用现算 —— `/settings` 菜单
    /// `setting_rows` 的模式。
    #[must_use]
    pub fn skill_menu_rows(&self) -> Vec<SkillMenuRow> {
        let Some(menu) = self.menus.skills_menu.as_ref() else {
            return Vec::new();
        };
        let query = menu.query.to_lowercase();
        menu.skills
            .iter()
            .filter(|skill| query.is_empty() || skill_matches(skill, &query))
            .map(|skill| SkillMenuRow {
                name: skill.name.clone(),
                description: skill.description.clone(),
                enabled: menu.is_enabled(&skill.name),
            })
            .collect()
    }

    /// 高亮的行 —— 菜单打开且查询至少命中一行时才有值。
    #[must_use]
    pub fn highlighted_skill(&self) -> Option<SkillMenuRow> {
        let menu = self.menus.skills_menu.as_ref()?;
        self.skill_menu_rows().into_iter().nth(menu.selected)
    }

    /// Enter/空格：翻转高亮 skill 的开关，并告诉主循环让会话真正接受这个
    /// 状态（注册表、列表、文件）。
    ///
    /// 菜单自己的关闭集合先动，行的取值列因此能在同一帧更新 —— 随后主循环
    /// 把同一个改动应用到共享注册表。两半是*同一个*决定，不可能分歧：
    /// 动作本身携带名字和新状态。
    fn toggle_selected_skill(&mut self) -> Action {
        let Some(row) = self.highlighted_skill() else {
            return Action::None;
        };
        let Some(menu) = self.menus.skills_menu.as_mut() else {
            return Action::None;
        };
        let enabled = match row.enabled {
            true => {
                menu.disabled.insert(row.name.clone());
                false
            }
            false => {
                menu.disabled.remove(&row.name);
                true
            }
        };
        Action::SkillToggled {
            name: row.name,
            enabled,
        }
    }

    /// 内联 `/skills` 菜单打开时的按键处理 —— 与 `/settings` 菜单的语法完全
    /// 相同，包括**空格**作为第二个切换键（因此普通空格永远不会进入搜索）。
    /// 打开期间**独占**所有按键（在 [`on_key`] 顶部路由）。
    ///
    /// [`on_key`]: App::on_key
    pub(super) fn on_key_skills(&mut self, key: KeyEvent) -> Action {
        // Ctrl+C 关闭菜单（绝不退出 —— 它独占按键期间，清空输入框/退出的
        // 规则不适用），与每个同类选择器一致。
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.close_skills_menu();
            return Action::CloseSkillsMenu;
        }
        // 空查询下的 Esc 直接关闭；有查询则只是清空它。
        if key.code == KeyCode::Esc
            && self
                .menus
                .skills_menu
                .as_ref()
                .is_some_and(|menu| menu.query.is_empty())
        {
            self.close_skills_menu();
            return Action::CloseSkillsMenu;
        }
        // Enter 和空格都切换 —— 菜单保持打开，一次来访可以设置多个 skill。
        if matches!(key.code, KeyCode::Enter | KeyCode::Char(' ')) {
            return self.toggle_selected_skill();
        }
        let len = self.skill_menu_rows().len();
        let last = len.saturating_sub(1);
        let Some(menu) = self.menus.skills_menu.as_mut() else {
            return Action::None;
        };
        match key.code {
            KeyCode::Up => menu.selected = wrap_step(menu.selected, len, -1),
            KeyCode::Down => menu.selected = wrap_step(menu.selected, len, 1),
            KeyCode::PageUp => menu.selected = menu.selected.saturating_sub(SKILLS_PAGE),
            KeyCode::PageDown => menu.selected = (menu.selected + SKILLS_PAGE).min(last),
            KeyCode::Home => menu.selected = 0,
            KeyCode::End => menu.selected = last,
            KeyCode::Esc | KeyCode::Backspace => {
                if key.code == KeyCode::Esc {
                    menu.query.clear();
                } else {
                    menu.query.pop();
                }
                menu.selected = 0;
            }
            KeyCode::Char(c)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                menu.query.push(c);
                menu.selected = 0;
            }
            _ => {}
        }
        Action::None
    }
}

/// 名字或说明是否包含（已小写的）查询串。
fn skill_matches(skill: &SkillMetadata, query: &str) -> bool {
    skill.name.to_lowercase().contains(query) || skill.description.to_lowercase().contains(query)
}
