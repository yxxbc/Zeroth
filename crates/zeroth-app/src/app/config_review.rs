//! 启动时的配置复核：在 hooks 真正运行之前先问用户（`docs/state/config-review.md`）。
//!
//! 它和 `/hooks` 同属“替换输入区”的整页浮层——不接受文本输入，光标藏在
//! `❯` 上，打开期间独占所有按键。页面内容由边界根据加载结果构造（
//! `open_hooks_menu` 这个注入点），当前是等待信任的 hooks。每页按来源文件
//! 分组，列出可勾选项，下面再挂两行动作。回答一页会返回
//! [`Action::ReviewAnswered`] 并推进到下一页；至于答案意味着什么——记录
//! 什么、启动什么——交给边界执行。

use super::*;

use zeroth_model::trust::HookIdentity;

/// 一页复核要决定的对象类别。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewKind {
    /// 等待信任的 hooks：用户自己的与项目里的。
    Hooks,
}

/// 条目身份，边界据此记录答案。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewKey {
    /// 一个 hook：配置它的 `hooks.json` 绝对路径，以及 hook 本身。
    Hook {
        source: String,
        identity: HookIdentity,
    },
}

/// 一个待决定的条目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewItem {
    pub key: ReviewKey,
    /// 条目标题，形如 `PreToolUse · bash`。
    pub title: String,
    /// 原样展示的执行内容：hook 的命令。
    pub detail: Vec<String>,
    /// **变更过**的条目是怎么变的；新条目为 `None`。
    pub change: Option<ItemChange>,
    /// 是否已勾选。
    pub checked: bool,
}

/// 变更条目对“原先是什么”的描述。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ItemChange {
    /// hook 被编辑：之前运行的命令，即它的 `was:` 行。
    Was(String),
}

/// 同一个文件贡献的条目，归在它的标题下。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewSection {
    /// 路径前面的作用域词（`User`、`Project`），当一页混合了多个作用域时
    /// 才有。
    pub scope: Option<String>,
    /// 文件的展示路径。
    pub path: String,
    pub items: Vec<ReviewItem>,
}

/// 每页条目下方的两行动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewChoice {
    /// `Trust selected and continue`。
    Confirm,
    /// `Continue without trusting`。
    Decline,
}

/// 复核中的一页。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewPage {
    pub kind: ReviewKind,
    pub sections: Vec<ReviewSection>,
    /// 高亮行：先数各分区的条目，条目之后是两行动作。
    pub selected: usize,
}

impl ReviewPage {
    /// 用 `sections` 构造一页，高亮第一行。
    #[must_use]
    pub const fn new(kind: ReviewKind, sections: Vec<ReviewSection>) -> Self {
        Self {
            kind,
            sections,
            selected: 0,
        }
    }

    /// 按显示顺序遍历每个条目。
    pub fn items(&self) -> impl Iterator<Item = &ReviewItem> {
        self.sections
            .iter()
            .flat_map(|section| section.items.iter())
    }

    /// 这一页一共问多少个条目。
    #[must_use]
    pub fn item_count(&self) -> usize {
        self.sections
            .iter()
            .map(|section| section.items.len())
            .sum()
    }

    /// 这一页的总行数：全部条目，加上两行动作。
    #[must_use]
    pub fn row_count(&self) -> usize {
        self.item_count() + 2
    }

    /// 第 `row` 行若是动作行则返回对应动作；条目行返回 `None`。
    #[must_use]
    pub fn action_at(&self, row: usize) -> Option<ReviewChoice> {
        match row.checked_sub(self.item_count())? {
            0 => Some(ReviewChoice::Confirm),
            1 => Some(ReviewChoice::Decline),
            _ => None,
        }
    }

    /// 新条目与变更条目各有多少——用作页面标题。
    #[must_use]
    pub fn counts(&self) -> (usize, usize) {
        let changed = self.items().filter(|item| item.change.is_some()).count();
        (self.item_count() - changed, changed)
    }

    fn item_mut(&mut self, index: usize) -> Option<&mut ReviewItem> {
        self.sections
            .iter_mut()
            .flat_map(|section| section.items.iter_mut())
            .nth(index)
    }

    /// 生成这页的答案，`confirmed` 决定是否信任。
    fn answer(&self, confirmed: bool) -> ReviewAnswer {
        let choices = self
            .items()
            .map(|item| (item.key.clone(), item.checked))
            .collect();
        ReviewAnswer {
            kind: self.kind,
            confirmed,
            choices,
        }
    }
}

/// 进行中的复核（关闭时 [`App`] 上为 `None`）：队首是屏幕上那页，后面是
/// 尚未轮到的页。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigReview {
    pub pages: Vec<ReviewPage>,
    /// 复核一共有过多少页——标题旁的 `1/2` 就靠它。
    pub total: usize,
    /// 是用户主动打开的（`/settings` 里打开 **Hooks**，面对等待信任的
    /// hooks），而非会话启动时自动打开。这类复核的 Ctrl+C 按选择器的规矩
    /// 只关闭它，不退出程序。
    pub requested: bool,
}

impl ConfigReview {
    /// 屏幕上这页在 [`total`](Self::total) 中排第几，从 1 起算。
    #[must_use]
    pub fn position(&self) -> usize {
        self.total + 1 - self.pages.len()
    }
}

/// 用户对一页的回答。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewAnswer {
    pub kind: ReviewKind,
    /// `true`——选择成立（在条目或第一行动作上回车）。`false`——拒绝
    /// （第二行动作、Esc、Ctrl+C）。
    pub confirmed: bool,
    /// 这页问过的每个条目，以及它是否被选中。
    pub choices: Vec<(ReviewKey, bool)>,
}

impl App {
    /// 用 `pages` 打开复核——启动复核由会话自行打开——并像所有选择器那样
    /// 放弃共用输入区的浮层。没有条目的页会被丢掉；一页不剩就什么都不打开。
    /// 已经开着复核时，新页排到屏幕那页之后——同一种类只保留一次。
    pub fn open_config_review(&mut self, pages: Vec<ReviewPage>) {
        self.open_review(pages, false);
    }

    /// 用户主动请求的复核（[`ConfigReview::requested`]）所用的
    /// [`open_config_review`](Self::open_config_review)。
    pub fn open_requested_review(&mut self, pages: Vec<ReviewPage>) {
        self.open_review(pages, true);
    }

    fn open_review(&mut self, pages: Vec<ReviewPage>, requested: bool) {
        let mut pages: Vec<ReviewPage> = pages
            .into_iter()
            .filter(|page| page.item_count() > 0)
            .collect();
        if let Some(review) = &mut self.menus.config_review {
            // 已在显示：同种类只排一次，页数累计。
            pages.retain(|page| review.pages.iter().all(|queued| queued.kind != page.kind));
            review.total += pages.len();
            review.pages.extend(pages);
            return;
        }
        if pages.is_empty() {
            return;
        }
        self.shortcuts_open = false;
        self.command_menu = None;
        self.overlays.file_search = None;
        self.overlays.skill_picker = None;
        self.composer.backtrack = Backtrack::default();
        let total = pages.len();
        self.menus.config_review = Some(ConfigReview {
            total,
            pages,
            requested,
        });
    }

    /// 回答屏幕上这页并推进到下一页——最后一页答完就关闭复核。
    fn answer_review_page(&mut self, confirmed: bool) -> Action {
        let Some(review) = self.menus.config_review.as_mut() else {
            return Action::None;
        };
        if review.pages.is_empty() {
            self.menus.config_review = None;
            return Action::None;
        }
        let page = review.pages.remove(0);
        if review.pages.is_empty() {
            self.menus.config_review = None;
        }
        Action::ReviewAnswered(page.answer(confirmed))
    }

    /// 复核打开期间的按键。它接管**所有**按键（在 [`on_key`] 靠前处分流）：
    /// ↑/↓ 在条目与两行动作间移动，到两端回绕；Home/End 直接跳；空格切换
    /// 高亮条目；回车在条目或第一行动作上表示确认选择，在第二行动作上表示
    /// 拒绝；Esc 拒绝。
    ///
    /// 启动复核上的 Ctrl+C 不回答任何问题直接退出——用户本不打算面对这个
    /// 复核时的出口：问到的什么都不运行，下次启动再问一次。若是用户主动
    /// 打开的复核，Ctrl+C 则按选择器的规矩把复核关掉、不作回答。
    ///
    /// [`on_key`]: App::on_key
    pub(super) fn on_key_config_review(&mut self, key: KeyEvent) -> Action {
        if is_ctrl_c(&key) {
            let requested = self
                .menus
                .config_review
                .as_ref()
                .is_some_and(|r| r.requested);
            if !requested {
                return Action::Quit;
            }
            self.menus.config_review = None;
            return Action::None;
        }

        let Some(page) = self
            .menus
            .config_review
            .as_mut()
            .and_then(|review| review.pages.first_mut())
        else {
            return Action::None;
        };

        match key.code {
            KeyCode::Enter => {
                let confirmed = page.action_at(page.selected) != Some(ReviewChoice::Decline);
                return self.answer_review_page(confirmed);
            }
            KeyCode::Esc => return self.answer_review_page(false),
            KeyCode::Char(' ') if space_is_plain(&key) => {
                if let Some(item) = page.item_mut(page.selected) {
                    item.checked = !item.checked;
                }
            }
            KeyCode::Up => page.selected = wrap_step(page.selected, page.row_count(), -1),
            KeyCode::Down => page.selected = wrap_step(page.selected, page.row_count(), 1),
            KeyCode::Home => page.selected = 0,
            KeyCode::End => page.selected = page.row_count() - 1,
            _ => {}
        }
        Action::None
    }
}

/// Ctrl+C：带 CONTROL 修饰的 `c`。
fn is_ctrl_c(key: &KeyEvent) -> bool {
    key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c')
}

/// 空格只有在不带 Ctrl/Alt 时才算“切换勾选”。
fn space_is_plain(key: &KeyEvent) -> bool {
    !key.modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
}
