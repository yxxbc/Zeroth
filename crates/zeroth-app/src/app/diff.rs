//! 全屏 Git 审阅页的纯状态与键盘导航。
//!
//! 快照由边界层异步提供（`zeroth_fs::git_diff`），这里只处理“看哪一份、
//! 看哪一段、滚到哪里”。渲染在 `ui::diff_view`，本模块不碰文件系统，
//! 也不读时钟。

use super::*;
use zeroth_fs::git_diff::{DiffFile, DiffLineKind, DiffSection, DiffSnapshot};

/// 文件列表按哪种改动过滤。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DiffFilter {
    /// 全部改动（工作区与暂存区并列，未跟踪也算）。
    #[default]
    All,
    /// 仅工作区（未暂存）。
    Unstaged,
    /// 仅暂存区。
    Staged,
    /// 仅未跟踪文件。
    Untracked,
}

impl DiffFilter {
    /// 过滤器的短标签，画在页眉上。
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Unstaged => "Unstaged",
            Self::Staged => "Staged",
            Self::Untracked => "Untracked",
        }
    }

    /// 这个过滤器是否接受属于 `section` 的文件。
    fn admits(self, section: DiffSection) -> bool {
        match self {
            Self::All => true,
            Self::Unstaged => section == DiffSection::Unstaged,
            Self::Staged => section == DiffSection::Staged,
            Self::Untracked => section == DiffSection::Untracked,
        }
    }

    /// 数字键选中的过滤器：`1`–`4` 依次是全部/工作区/暂存区/未跟踪。
    const fn from_digit(c: char) -> Self {
        match c {
            '2' => Self::Unstaged,
            '3' => Self::Staged,
            '4' => Self::Untracked,
            _ => Self::All,
        }
    }
}

/// 方向键落在哪个窗格；Tab 在两格之间切换。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DiffFocus {
    /// 左侧文件列表。
    #[default]
    Files,
    /// 右侧补丁正文。
    Patch,
}

/// 一次审阅的快照与视口。这里没有任何文件系统访问。
#[derive(Debug, Clone, Default)]
pub struct DiffReview {
    /// 边界层最近一次送到快照；加载中或失败时为 `None`。
    pub snapshot: Option<DiffSnapshot>,
    /// 是否正在等待新快照（`r` 刷新或首次打开）。
    pub loading: bool,
    /// 上次加载的错误（页面上以提示呈现）。
    pub error: Option<String>,
    /// 文件列表的过滤器。
    pub filter: DiffFilter,
    /// 文件名搜索的查询串。
    pub query: String,
    /// 搜索框是否开着（此时按键归文本，而不是视图导航）。
    pub searching: bool,
    /// 文件列表里选中项的下标。
    pub selected: usize,
    /// 当前接收移动键的窗格。
    pub focus: DiffFocus,
    /// 补丁正文的纵向滚动位置（行）。
    pub scroll: usize,
    /// 补丁正文的横向滚动位置（列）。
    pub horizontal: usize,
    /// 视口一次能显示的行数，由渲染边界注入。
    page_rows: usize,
}

/// 一行文本占用的终端列数：制表符按 4 列、换行/回车按 2 列、零宽字符为 0。
fn display_width(line: &str) -> usize {
    line.chars()
        .map(|c| match c {
            '\t' => 4,
            '\n' | '\r' => 2,
            c if c.is_control() => c.escape_default().count(),
            c => unicode_width::UnicodeWidthChar::width(c).unwrap_or(0),
        })
        .sum()
}

impl DiffReview {
    /// 对**完整相对路径**做过滤，包括重命名的来源路径。
    #[must_use]
    pub fn visible_files(&self) -> Vec<&DiffFile> {
        let needle = self.query.to_lowercase();
        let matches_query = |file: &DiffFile| {
            file.path.to_string_lossy().to_lowercase().contains(&needle)
                || file
                    .old_path
                    .as_ref()
                    .is_some_and(|path| path.to_string_lossy().to_lowercase().contains(&needle))
        };
        self.snapshot
            .iter()
            .flat_map(|snapshot| &snapshot.files)
            .filter(|file| self.filter.admits(file.section) && matches_query(file))
            .collect()
    }

    /// 当前选中的文件（没有可见文件时为 `None`）。
    #[must_use]
    pub fn selected_file(&self) -> Option<&DiffFile> {
        self.visible_files().get(self.selected).copied()
    }

    /// 回到列表顶部，并清掉两个方向的滚动。
    fn reset_position(&mut self) {
        self.selected = 0;
        self.scroll = 0;
        self.horizontal = 0;
    }

    /// 选中第 `selected` 个可见文件（越界则夹到最后一个），并重置滚动。
    fn select(&mut self, selected: usize) {
        let count = self.visible_files().len();
        self.selected = selected.min(count.saturating_sub(1));
        self.scroll = 0;
        self.horizontal = 0;
    }

    /// 补丁能滚到的最大行：总行数减去一屏高度（至少留一屏）。
    fn max_scroll(&self) -> usize {
        self.selected_file().map_or(0, |file| {
            file.lines.len().saturating_sub(self.page_rows.max(1))
        })
    }

    /// 补丁能滚到的最大列：所有行里最宽的一行。
    fn max_horizontal(&self) -> usize {
        self.selected_file().map_or(0, |file| {
            file.lines
                .iter()
                .map(|line| display_width(&line.text))
                .max()
                .unwrap_or(0)
        })
    }

    /// 在文件列表里上下移动选中项，或在补丁里上下滚动 —— 取决于当前窗格。
    /// `usize::MAX` 即“跳到尽头”，由饱和运算处理。
    fn move_rows(&mut self, down: bool, rows: usize) {
        if self.focus == DiffFocus::Files {
            let next = match down {
                true => self.selected.saturating_add(rows),
                false => self.selected.saturating_sub(rows),
            };
            self.select(next);
        } else {
            self.scroll = match down {
                true => self.scroll.saturating_add(rows).min(self.max_scroll()),
                false => self.scroll.saturating_sub(rows),
            };
        }
    }

    /// 跳到上一个/下一个 hunk 头（`n`/`N`），并把焦点交给补丁。
    fn jump_hunk(&mut self, next: bool) {
        let Some(file) = self.selected_file() else {
            return;
        };
        let mut hunks = file
            .lines
            .iter()
            .enumerate()
            .filter_map(|(row, line)| (line.kind == DiffLineKind::Hunk).then_some(row));
        let target = match next {
            true => hunks.find(|row| *row > self.scroll),
            false => hunks.rfind(|row| *row < self.scroll),
        };
        if let Some(target) = target {
            self.scroll = target.min(self.max_scroll());
            self.focus = DiffFocus::Patch;
        }
    }
}

impl App {
    /// 当前审阅页（未打开时为 `None`）。
    #[must_use]
    pub fn diff_review(&self) -> Option<&DiffReview> {
        self.panels.diff_review.as_ref()
    }

    /// 开始一次新审阅，快照由边界层异步补上。
    pub fn open_diff_review(&mut self) {
        self.panels.diff_review = Some(DiffReview {
            loading: true,
            page_rows: 1,
            ..DiffReview::default()
        });
        self.nav.view = View::DiffReview;
    }

    /// 关闭审阅页，回到对话。
    pub fn close_diff_review(&mut self) {
        self.panels.diff_review = None;
        self.nav.view = View::Conversation;
    }

    /// 换上新快照：尽量保留选中的路径/区段，刷新或缩放后把位置夹回范围。
    pub fn set_diff_snapshot(&mut self, snapshot: DiffSnapshot) {
        let Some(review) = self.panels.diff_review.as_mut() else {
            return;
        };
        let previous = review
            .selected_file()
            .map(|file| (file.path.clone(), file.section));
        review.snapshot = Some(snapshot);
        review.horizontal = 0;
        review.loading = false;
        review.error = None;
        let restored = previous.and_then(|(path, section)| {
            review
                .visible_files()
                .iter()
                .position(|file| file.path == path && file.section == section)
        });
        match restored {
            Some(selected) => review.selected = selected,
            None => {
                let selected = review.selected;
                review.select(selected);
            }
        }
        review.scroll = review.scroll.min(review.max_scroll());
    }

    /// 记录一次加载失败；页面留在原地显示错误。
    pub fn set_diff_error(&mut self, error: String) {
        if let Some(review) = self.panels.diff_review.as_mut() {
            review.loading = false;
            review.error = Some(error);
        }
    }

    /// 注入几何信息（由渲染边界提供），让按键处理保持纯粹。窗口缩小时
    /// 滚动位置随之夹回。
    pub fn settle_diff_scroll(&mut self, page_rows: usize) {
        if let Some(review) = self.panels.diff_review.as_mut() {
            review.page_rows = page_rows.max(1);
            review.scroll = review.scroll.min(review.max_scroll());
        }
    }

    /// 括号粘贴只属于文件名搜索，绝不进入输入框；控制字符被丢弃。
    pub fn paste_into_diff_search(&mut self, text: &str) {
        let Some(review) = self
            .panels
            .diff_review
            .as_mut()
            .filter(|review| review.searching)
        else {
            return;
        };
        review
            .query
            .extend(text.chars().filter(|c| !c.is_control()));
        review.reset_position();
    }

    /// 搜索框开着时的按键：文字归查询串，Esc 先退出搜索（保留视图），
    /// Enter 只收起搜索框，Backspace 删除字符。每个操作都把列表位置拉回
    /// 顶部 —— 过滤结果变了，旧下标没有意义。
    fn on_key_diff_search(&mut self, key: KeyEvent) -> Action {
        let Some(review) = self
            .panels
            .diff_review
            .as_mut()
            .filter(|review| review.searching)
        else {
            return Action::None;
        };
        match key.code {
            KeyCode::Esc => {
                review.searching = false;
                review.query.clear();
                review.reset_position();
            }
            KeyCode::Enter => review.searching = false,
            KeyCode::Backspace => {
                review.query.pop();
                review.reset_position();
            }
            KeyCode::Char(c)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                review.query.push(c);
                review.reset_position();
            }
            _ => {}
        }
        Action::None
    }

    /// 审阅页的视图导航（搜索框关着时）。返回 `None` 的按键只改变审阅内部
    /// 状态；只有刷新需要主循环去取新快照。
    fn on_key_diff_view(&mut self, key: KeyEvent) -> Action {
        let Some(review) = self.panels.diff_review.as_mut() else {
            return Action::None;
        };
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => {
                self.close_diff_review();
                return Action::CloseDiffReview;
            }
            KeyCode::Char('r') if !review.loading => {
                review.loading = true;
                review.error = None;
                return Action::RefreshDiffReview;
            }
            KeyCode::Char('/') => review.searching = true,
            KeyCode::Tab | KeyCode::BackTab => {
                review.focus = match review.focus {
                    DiffFocus::Files => DiffFocus::Patch,
                    DiffFocus::Patch => DiffFocus::Files,
                };
            }
            KeyCode::Enter => review.focus = DiffFocus::Patch,
            KeyCode::Char(c @ '1'..='4') => {
                review.filter = DiffFilter::from_digit(c);
                review.reset_position();
            }
            KeyCode::Up | KeyCode::Char('k') => review.move_rows(false, 1),
            KeyCode::Down | KeyCode::Char('j') => review.move_rows(true, 1),
            KeyCode::PageUp | KeyCode::PageDown => {
                let rows = match review.focus {
                    DiffFocus::Files => (review.page_rows / 2).max(1),
                    DiffFocus::Patch => review.page_rows,
                };
                review.move_rows(key.code == KeyCode::PageDown, rows);
            }
            KeyCode::Home | KeyCode::Char('g') => review.move_rows(false, usize::MAX),
            KeyCode::End | KeyCode::Char('G') => review.move_rows(true, usize::MAX),
            KeyCode::Left | KeyCode::Char('h') => {
                review.horizontal = review.horizontal.saturating_sub(4);
            }
            KeyCode::Right | KeyCode::Char('l') => {
                let max = review.max_horizontal();
                review.horizontal = review.horizontal.saturating_add(4).min(max);
            }
            KeyCode::Char(']') => {
                let selected = review.selected.saturating_add(1);
                review.select(selected);
            }
            KeyCode::Char('[') => {
                let selected = review.selected.saturating_sub(1);
                review.select(selected);
            }
            KeyCode::Char('n') => review.jump_hunk(true),
            KeyCode::Char('N') => review.jump_hunk(false),
            _ => {}
        }
        Action::None
    }

    /// 审阅页打开时的按键入口。顺序即优先级：Ctrl+C 关闭；搜索框开着时
    /// 文本独占一切；带 Control 的组合键一律吞掉，免得漏到应用级快捷键；
    /// 其余才是视图导航。
    pub(super) fn on_key_diff_review(&mut self, key: KeyEvent) -> Action {
        if self.panels.diff_review.is_none() {
            self.nav.view = View::Conversation;
            return Action::CloseDiffReview;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.close_diff_review();
            return Action::CloseDiffReview;
        }
        if self
            .panels
            .diff_review
            .as_ref()
            .is_some_and(|review| review.searching)
        {
            return self.on_key_diff_search(key);
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            return Action::None;
        }
        self.on_key_diff_view(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeroth_fs::git_diff::parse_patch;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn snapshot() -> DiffSnapshot {
        let entries = [
            ("src/a.rs", DiffSection::Unstaged),
            ("src/a.rs", DiffSection::Staged),
            ("notes.md", DiffSection::Untracked),
        ];
        let patch = "@@ -1,2 +1,2 @@\n context\n-old\n+new\n@@ -9 +9 @@\n-end\n+last\n";
        DiffSnapshot {
            root: PathBuf::from("/project"),
            branch: "main".into(),
            files: entries
                .into_iter()
                .map(|(path, section)| DiffFile {
                    path: path.into(),
                    old_path: None,
                    section,
                    status: "M".into(),
                    additions: 2,
                    deletions: 1,
                    lines: parse_patch(patch),
                    truncated: false,
                })
                .collect(),
        }
    }

    fn ready() -> App {
        let mut app = App::new();
        app.open_diff_review();
        app.set_diff_snapshot(snapshot());
        app.settle_diff_scroll(2);
        app
    }

    #[test]
    fn slash_diff_dispatches_without_starting_a_turn() {
        let mut app = App::new();
        for c in "/diff".chars() {
            app.on_key(key(KeyCode::Char(c)));
        }
        assert_eq!(app.on_key(key(KeyCode::Enter)), Action::OpenDiffReview);
        assert!(!app.turn_active());
        assert!(app.editor.input.text().is_empty());
    }

    #[test]
    fn filters_keep_index_and_worktree_as_distinct_entries() {
        let mut app = ready();
        assert_eq!(app.diff_review().unwrap().visible_files().len(), 3);
        app.on_key(key(KeyCode::Char('3')));
        let review = app.diff_review().unwrap();
        assert_eq!(review.visible_files().len(), 1);
        assert_eq!(review.selected_file().unwrap().section, DiffSection::Staged);
        app.on_key(key(KeyCode::Char('4')));
        assert_eq!(
            app.diff_review().unwrap().selected_file().unwrap().path,
            PathBuf::from("notes.md")
        );
        app.on_key(key(KeyCode::Char('1')));
        assert_eq!(app.diff_review().unwrap().visible_files().len(), 3);
    }

    #[test]
    fn search_owns_text_and_escape_before_view_keys() {
        let mut app = ready();
        app.on_key(key(KeyCode::Char('/')));
        app.paste_into_diff_search("NOTES\n");
        app.on_key(key(KeyCode::Char('q')));
        assert_eq!(app.diff_review().unwrap().query, "NOTESq");
        assert!(app.diff_review().unwrap().visible_files().is_empty());
        app.on_key(key(KeyCode::Backspace));
        assert_eq!(app.diff_review().unwrap().visible_files().len(), 1);
        app.on_key(key(KeyCode::Esc));
        assert_eq!(app.nav.view, View::DiffReview);
        assert!(app.diff_review().unwrap().query.is_empty());
        assert!(app.editor.input.text().is_empty());
        assert_eq!(app.on_key(key(KeyCode::Esc)), Action::CloseDiffReview);
        assert_eq!(app.nav.view, View::Conversation);
        assert!(app.diff_review().is_none());
    }

    #[test]
    fn pane_navigation_hunks_and_resize_clamp_the_patch() {
        let mut app = ready();
        app.on_key(key(KeyCode::Down));
        assert_eq!(app.diff_review().unwrap().selected, 1);
        app.on_key(key(KeyCode::Enter));
        app.on_key(key(KeyCode::Char('n')));
        assert_eq!(app.diff_review().unwrap().scroll, 4);
        app.on_key(key(KeyCode::Char('N')));
        assert_eq!(app.diff_review().unwrap().scroll, 0);
        app.on_key(key(KeyCode::End));
        assert_eq!(app.diff_review().unwrap().scroll, 5);
        app.settle_diff_scroll(100);
        assert_eq!(app.diff_review().unwrap().scroll, 0);
        app.on_key(key(KeyCode::Char(']')));
        assert_eq!(app.diff_review().unwrap().selected, 2);
        app.on_key(key(KeyCode::Char(']')));
        assert_eq!(app.diff_review().unwrap().selected, 2);
    }

    #[test]
    fn refresh_preserves_identity_and_missing_selection_is_clamped() {
        let mut app = ready();
        app.on_key(key(KeyCode::Down));
        assert_eq!(
            app.on_key(key(KeyCode::Char('r'))),
            Action::RefreshDiffReview
        );
        assert_eq!(app.on_key(key(KeyCode::Char('r'))), Action::None);
        let mut updated = snapshot();
        updated.files.remove(0);
        app.set_diff_snapshot(updated);
        assert_eq!(app.diff_review().unwrap().selected, 0);
        assert_eq!(
            app.diff_review().unwrap().selected_file().unwrap().section,
            DiffSection::Staged
        );
        let mut empty = snapshot();
        empty.files.clear();
        app.set_diff_snapshot(empty);
        for code in [
            KeyCode::Down,
            KeyCode::End,
            KeyCode::PageDown,
            KeyCode::Char('n'),
            KeyCode::Right,
        ] {
            app.on_key(key(code));
        }
        assert!(app.diff_review().unwrap().selected_file().is_none());
        assert_eq!(app.diff_review().unwrap().scroll, 0);
    }

    #[test]
    fn loading_review_can_close_and_ctrl_keys_do_not_leak() {
        let mut app = App::new();
        app.open_diff_review();
        for c in ['o', 'd'] {
            assert_eq!(
                app.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)),
                Action::None
            );
            assert_eq!(app.nav.view, View::DiffReview);
        }
        assert_eq!(
            app.on_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            Action::CloseDiffReview
        );
        app.set_diff_snapshot(snapshot());
        assert!(app.diff_review().is_none());
        assert_eq!(app.nav.view, View::Conversation);
    }
}
