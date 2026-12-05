//! `/hooks` 菜单：打开后的层级栈与按键映射。
//!
//! 它是第四个替换输入框的内联选择器，与 [`super::model_picker`]、
//! [`super::login`]、[`super::settings`] 并列 —— 在输入框的位置、两个选择器
//! 规则之间渲染，打开期间独占全部按键，关闭后回到输入框。与那三个不同，它
//! **没有文本输入**（导航就是全部语法），因此没有查询串，硬件光标停在边框
//! 角落。它浏览的数据 —— 全部已配置 hook 的 [`HooksOverview`] 摘要，包括
//! 用户文件和项目文件，以及各自的信任状态（`docs/state/config-review.md`）——
//! 在打开时整体注入（[`App::open_hooks_menu`]），即 `/resume` 选择器的边界
//! 接缝；某个 hook 的详情页负责翻转它的信任。参见 `docs/tools/hooks-menu.md`。

use super::*;

use zeroth_model::hooks::{HooksOverview, event_has_matchers};

/// 已打开的 `/hooks` 菜单（关闭时 [`App`] 上为 `None`）：浏览用的摘要快照，
/// 以及当前浏览位置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HooksMenu {
    /// 消化后的 `hooks.json` —— 每个建模事件、它的 matcher 组及其 handler
    /// （[`zeroth_model::hooks::HooksOverview`]）。
    pub overview: HooksOverview,
    /// `Source:` 一行所显示文件的展示路径（没有解析出配置目录时为 `None`）。
    pub source: Option<String>,
    /// 本会话是否真的运行这些 hook —— `false` 时在页眉下显示禁用提示
    /// （`/settings` 关闭，或 `ZEROTH_HOOKS=0`）。
    pub enabled: bool,
    /// 浏览位置 —— Claude Code 的四层状态机。
    pub level: HooksLevel,
}

/// 菜单的层级栈，每次下钻一帧。Esc 弹出一帧；下标指向摘要内部
/// （`events[event]`、`events[event].matchers[matcher]`……）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HooksLevel {
    /// 第一层：十一个事件。
    Events { selected: usize },
    /// 第二层：某个事件的 matcher 行（仅限 dispatch 依赖某种匹配的事件 ——
    /// [`zeroth_model::hooks::event_has_matchers`]）。
    Matchers { event: usize, selected: usize },
    /// 第三层：某个 matcher 行下的 handler（`matcher: Some`）；对没有
    /// matcher 的事件，则是该事件全部 handler 的平铺（`matcher: None`）。
    Hooks {
        event: usize,
        matcher: Option<usize>,
        selected: usize,
    },
    /// 第四层：单个 handler 的详情。没有选择 —— Enter 翻转可运行 hook 的
    /// 信任（`docs/state/config-review.md`），Esc 返回上一层。
    Detail {
        event: usize,
        matcher: Option<usize>,
        hook: usize,
    },
}

impl HooksMenu {
    /// 当前层可选择的行数（详情页为 0；什么都没配置的事件也为 0 —— 空状态）。
    #[must_use]
    pub fn row_count(&self) -> usize {
        match self.level {
            HooksLevel::Events { .. } => self.overview.events.len(),
            HooksLevel::Matchers { event, .. } => self
                .overview
                .events
                .get(event)
                .map_or(0, |entry| entry.matchers.len()),
            HooksLevel::Hooks { event, matcher, .. } => self
                .overview
                .events
                .get(event)
                .map_or(0, |entry| entry.hooks_at(matcher).len()),
            HooksLevel::Detail { .. } => 0,
        }
    }

    /// 当前层的高亮行（详情页为 `None`）。
    #[must_use]
    pub const fn selected(&self) -> Option<usize> {
        match self.level {
            HooksLevel::Events { selected }
            | HooksLevel::Matchers { selected, .. }
            | HooksLevel::Hooks { selected, .. } => Some(selected),
            HooksLevel::Detail { .. } => None,
        }
    }

    /// 把高亮移到 `index`，并夹在现有行内（详情页和空状态里什么都不做）。
    fn select(&mut self, index: usize) {
        let rows = self.row_count();
        if rows == 0 {
            return;
        }
        let last = rows - 1;
        let cursor = match &mut self.level {
            HooksLevel::Events { selected }
            | HooksLevel::Matchers { selected, .. }
            | HooksLevel::Hooks { selected, .. } => Some(selected),
            HooksLevel::Detail { .. } => None,
        };
        if let Some(cursor) = cursor {
            *cursor = index.min(last);
        }
    }

    /// Enter：从高亮行向下钻一层。dispatch 不依赖任何匹配的事件跳过 matcher
    /// 层（Claude Code 的规则）；没有行的层（空状态、详情页）什么都不做。
    fn activate(&mut self) {
        match self.level {
            HooksLevel::Events { selected } => {
                let Some(event) = self.overview.events.get(selected) else {
                    return;
                };
                self.level = match event_has_matchers(event.event) {
                    true => HooksLevel::Matchers {
                        event: selected,
                        selected: 0,
                    },
                    false => HooksLevel::Hooks {
                        event: selected,
                        matcher: None,
                        selected: 0,
                    },
                };
            }
            HooksLevel::Matchers { event, selected } if selected < self.row_count() => {
                self.level = HooksLevel::Hooks {
                    event,
                    matcher: Some(selected),
                    selected: 0,
                };
            }
            HooksLevel::Hooks {
                event,
                matcher,
                selected,
            } if selected < self.row_count() => {
                self.level = HooksLevel::Detail {
                    event,
                    matcher,
                    hook: selected,
                };
            }
            // 越界的下标、详情页：没有可下钻的东西。
            _ => {}
        }
    }

    /// 详情页上的 Enter：翻转该 hook 的信任 —— 所有指向同一 hook 的行一起
    /// 改，页面与列表因此始终一致 —— 并返回要记录的内容。没有可记录内容的
    /// hook（永远不会运行，或不是从任何文件读来的）返回 `None`。
    fn toggle_trust(
        &mut self,
        event: usize,
        matcher: Option<usize>,
        hook: usize,
    ) -> Option<Action> {
        let (source, identity) = self
            .overview
            .events
            .get(event)?
            .hooks_at(matcher)
            .get(hook)?
            .trust_key
            .clone()?;
        let wanted = Some((source.clone(), identity.clone()));
        let trust_runs = |row: &zeroth_model::hooks::HookOverview| row.trust_key == wanted;
        let any_trusted = self
            .overview
            .events
            .iter()
            .flat_map(|event| &event.matchers)
            .flat_map(|matcher| &matcher.hooks)
            .any(|row| trust_runs(row) && row.trusted);
        let trusted = !any_trusted;
        for row in self
            .overview
            .events
            .iter_mut()
            .flat_map(|event| &mut event.matchers)
            .flat_map(|matcher| &mut matcher.hooks)
            .filter(|row| trust_runs(row))
        {
            row.trusted = trusted;
        }
        Some(Action::SetHookTrust {
            source,
            identity,
            trusted,
        })
    }

    /// Esc：弹出一帧，恢复父层的选择。已经在事件层时返回 `false` —— 由调用方
    /// 关闭菜单。
    fn back(&mut self) -> bool {
        let parent = match self.level {
            HooksLevel::Events { .. } => return false,
            HooksLevel::Matchers { event, .. } => HooksLevel::Events { selected: event },
            HooksLevel::Hooks { event, matcher, .. } => match matcher {
                Some(selected) => HooksLevel::Matchers { event, selected },
                // 没有 matcher 的事件是从它自己的行直接钻下来的。
                None => HooksLevel::Events { selected: event },
            },
            HooksLevel::Detail {
                event,
                matcher,
                hook,
            } => HooksLevel::Hooks {
                event,
                matcher,
                selected: hook,
            },
        };
        self.level = parent;
        true
    }
}

impl App {
    /// 用边界层提供的摘要打开 `/hooks` 菜单（`/resume` 选择器的注入接缝：
    /// 纯命令只返回意图，主循环从实时 `HookSetup` 推导数据）。和其它选择器
    /// 一样，收起共用输入框的那些面板。
    pub fn open_hooks_menu(
        &mut self,
        overview: HooksOverview,
        source: Option<String>,
        enabled: bool,
    ) {
        self.shortcuts_open = false;
        self.command_menu = None;
        self.overlays.file_search = None;
        self.overlays.skill_picker = None;
        self.composer.backtrack = Backtrack::default();
        self.menus.hooks_menu = Some(HooksMenu {
            overview,
            source,
            enabled,
            level: HooksLevel::Events { selected: 0 },
        });
    }

    /// 收起菜单（事件层按 Esc，或 Ctrl+C）：输入框回来。不切换视图 ——
    /// 它从来就不是覆盖层。
    pub fn close_hooks_menu(&mut self) {
        self.menus.hooks_menu = None;
    }

    /// `/hooks` 菜单打开时的按键处理。**独占**所有按键（在 [`on_key`] 顶部
    /// 路由）：↑/↓ 在两端环绕，Home/End 跳到首尾，数字 1–9 跳到对应行并
    /// 激活，Enter 下钻 —— 在 hook 详情页则翻转信任 —— Esc 上浮（在顶层则
    /// 关闭），Ctrl+C 关闭。
    ///
    /// [`on_key`]: App::on_key
    pub(super) fn on_key_hooks(&mut self, key: KeyEvent) -> Action {
        // Ctrl+C 关闭菜单（绝不退出 —— 选择器家族的规则）。
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.close_hooks_menu();
            return Action::CloseHooksMenu;
        }
        // 空查询/Esc 在事件层关闭：先在这里判定，避免持着菜单借用去关它。
        let at_root = matches!(
            self.menus.hooks_menu.as_ref().map(|menu| menu.level),
            Some(HooksLevel::Events { .. })
        );
        if key.code == KeyCode::Esc && at_root {
            self.close_hooks_menu();
            return Action::CloseHooksMenu;
        }
        let Some(menu) = self.menus.hooks_menu.as_mut() else {
            return Action::None;
        };
        match key.code {
            KeyCode::Up => {
                let row = menu.selected().unwrap_or(0);
                menu.select(wrap_step(row, menu.row_count(), -1));
            }
            KeyCode::Down => {
                let row = menu.selected().unwrap_or(0);
                menu.select(wrap_step(row, menu.row_count(), 1));
            }
            KeyCode::Home => menu.select(0),
            KeyCode::End => menu.select(usize::MAX),
            // hook 详情页上的 Enter 翻转信任（`docs/state/config-review.md`），
            // 其它地方则下钻。
            KeyCode::Enter => {
                if let HooksLevel::Detail {
                    event,
                    matcher,
                    hook,
                } = menu.level
                {
                    return menu
                        .toggle_trust(event, matcher, hook)
                        .unwrap_or(Action::None);
                }
                menu.activate();
            }
            // 数字键跳到绝对行并激活（询问弹窗的规则 —— Claude Code 的数字
            // 选择）。超出行的数字不代表任何目标，直接忽略。
            KeyCode::Char(c @ '1'..='9')
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                let index = (c as usize) - ('1' as usize);
                if index < menu.row_count() {
                    menu.select(index);
                    menu.activate();
                }
            }
            KeyCode::Esc => {
                menu.back();
            }
            _ => {}
        }
        Action::None
    }
}
