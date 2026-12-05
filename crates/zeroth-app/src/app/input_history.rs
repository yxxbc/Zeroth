//! 跨会话的输入召回：[`InputHistory`] 支撑 ↑/↓，以及建在它上面的 Ctrl+R
//! 反向搜索（[`HistorySearch`]）。参见 `docs/input/input-history.md` 与
//! `docs/input/history-search.md`。

use super::*;

/// 单个会话内 [`InputHistory::entries`] 持有的字节上限。
const INPUT_HISTORY_MAX_BYTES: usize = 4 * 1024 * 1024;
/// [`InputHistory::entries`] 的条数上限。
const INPUT_HISTORY_MAX_ENTRIES: usize = 10_000;
/// 单条记录的内存上限（与磁盘历史存储的上限保持一致）。
const INPUT_HISTORY_ENTRY_CAP_BYTES: usize = 100 * 1024;

/// shell 风格的 ↑/↓ 历史召回——对标 codex 的 `ChatComposerHistory`（用它的
/// 会话内 `local_history`；不做跨会话持久化，也没有 Ctrl+R 搜索——后者见
/// [`HistorySearch`]）。行为说明在 `docs/input/input-history.md`。
#[derive(Debug, Default)]
pub struct InputHistory {
    /// 已记录文本，最旧的在前（最新在末尾）。
    pub(super) entries: Vec<String>,
    /// `entries.iter().map(String::len)` 的累计值。
    total_bytes: usize,
    /// 正在浏览的条目位置；没在浏览时为 `None`。
    cursor: Option<usize>,
    /// 上一次导航写进输入区的内容。[`should_navigate`] 里的门限拿它做比较，
    /// 于是*被编辑过*的召回会被当作新草稿，浏览就此停止。
    ///
    /// [`should_navigate`]: InputHistory::should_navigate
    last_recall: Option<String>,
    /// **本次会话**新记录、边界还没刷进持久化历史文件的条目（最新的在
    /// 末尾）——“核心排队，边界做 I/O”（和 `insert_before` 的待写行同一套
    /// 模式）。真正追加时由 [`record`] 填入，由 [`take_unpersisted`] 取走；
    /// 启动时从磁盘播种的条目从不会进这里。见
    /// `docs/input/history-persistence.md`。
    ///
    /// [`record`]: InputHistory::record
    /// [`take_unpersisted`]: InputHistory::take_unpersisted
    unpersisted: Vec<String>,
    /// 最近一次排给持久化文件（或由它播种进来）的文本——去重目标。它**独立
    /// 于** `entries` 的内存去重，这样一条从不落盘的 [`record_ephemeral`]
    /// 草稿就不会挡住真正提交的写入。见
    /// `docs/input/history-persistence.md`。
    ///
    /// [`record_ephemeral`]: InputHistory::record_ephemeral
    last_persisted: Option<String>,
}

impl InputHistory {
    pub(super) fn reset_navigation(&mut self) {
        self.cursor = None;
        self.last_recall = None;
    }

    /// 记录一次提交的输入、退出浏览，并**排队写进**持久化历史文件。空白文本
    /// 忽略；与最新一条完全相同的记录在内存里合并（codex 的
    /// `record_local_submission`）。落盘去重比较的是 `last_persisted`，**不是**
    /// `entries`——因此从不落盘的 [`record_ephemeral`] 草稿不会挡住真正的写入
    /// （文件自己仍会合并相邻重复）。见
    /// `docs/input/history-persistence.md`。
    ///
    /// [`record_ephemeral`]: InputHistory::record_ephemeral
    pub fn record(&mut self, text: &str) {
        self.record_inner(text);
        if text.is_empty() || self.last_persisted.as_deref() == Some(text) {
            return;
        }
        self.last_persisted = Some(text.to_string());
        if text.len() <= INPUT_HISTORY_ENTRY_CAP_BYTES {
            self.unpersisted.push(text.to_string());
        }
    }

    /// 记录一条只能在**本会话**召回、**绝不落盘**的输入——比如 Ctrl+C 清掉
    /// 的草稿。codex 把清空的草稿只放在会话内 `local_history`，被放弃的草稿
    /// 因此不会污染跨会话历史文件；这条路径也不推进 `last_persisted`
    /// （`docs/input/history-persistence.md`）。
    pub fn record_ephemeral(&mut self, text: &str) {
        self.record_inner(text);
    }

    /// 两条记录路径共用：退出浏览、跳过空白与相邻重复，其余追加，并守住会话
    /// 的内存/条数上限。
    fn record_inner(&mut self, text: &str) {
        self.cursor = None;
        self.last_recall = None;
        if text.is_empty() {
            return;
        }
        let stored = cap_history_entry(text);
        if self.entries.last().is_some_and(|newest| newest == &stored) {
            return;
        }
        self.total_bytes = self.total_bytes.saturating_add(stored.len());
        self.entries.push(stored);
        self.evict_over_budget();
    }

    /// 从最旧一端淘汰，直到条数与字节数都回到预算之内；至少保留一条。
    fn evict_over_budget(&mut self) {
        loop {
            let too_many = self.entries.len() > INPUT_HISTORY_MAX_ENTRIES;
            let too_big = self.total_bytes > INPUT_HISTORY_MAX_BYTES;
            if self.entries.len() <= 1 || !(too_many || too_big) {
                break;
            }
            let dropped = self.entries.remove(0);
            self.total_bytes = self.total_bytes.saturating_sub(dropped.len());
        }
    }

    /// 启动时用持久化历史文件播种 `entries`（最旧的在前），行为是
    /// [`record`] 的忠实**重放**：每段文本都走同样的跳过空白 + 相邻去重，
    /// 这样一个凌乱或正被并发写入的文件（相邻重复）也会长出与新会话相同的
    /// 干净缓冲区。这些内容本就在磁盘上，所以**不**排队落盘——但最新一条播种
    /// 记录会成为 `last_persisted` 去重目标，与它相同的首次提交因此不会重复
    /// 写入。↑/↓ 召回与 Ctrl+R 搜索都读 `entries`，播种后两者自动覆盖跨会话
    /// 范围。见 `docs/input/history-persistence.md`。
    ///
    /// [`record`]: InputHistory::record
    pub fn seed(&mut self, entries: Vec<String>) {
        for text in entries {
            self.record_inner(&text);
        }
        self.last_persisted = self.entries.last().cloned();
    }

    /// 取走本会话记录、尚未落盘的条目，交给边界追加。见
    /// `docs/input/history-persistence.md`。
    pub fn take_unpersisted(&mut self) -> Vec<String> {
        std::mem::take(&mut self.unpersisted)
    }

    /// ↑/↓ 该浏览历史，还是移动光标？输入区为空时浏览；非空时只有文本恰好
    /// 等于上次召回的内容（未被编辑）且光标在任一端才浏览——打了一半的草稿
    /// 绝不会被覆盖，编辑过的召回里方向键也照常移光标（codex 的
    /// `should_handle_navigation`）。
    #[must_use]
    pub fn should_navigate(&self, text: &str, cursor: usize) -> bool {
        if self.entries.is_empty() {
            return false;
        }
        if text.is_empty() {
            return true;
        }
        let at_edge = cursor == 0 || cursor == text.len();
        at_edge && self.last_recall.as_deref() == Some(text)
    }

    /// 移动到更旧的一条（↑）；从最新一条进入浏览。已在最旧一条时返回
    /// `None`，交给调用方退回光标移动（与 codex 一致）。
    pub fn up(&mut self) -> Option<String> {
        let next = match self.cursor {
            None => self.entries.len().checked_sub(1)?,
            Some(0) => return None,
            Some(current) => current - 1,
        };
        Some(self.seat(next))
    }

    /// 移动到更新的一条（↓）。越过最新一条返回空串——“清空输入区并结束
    /// 浏览”（codex 的 `navigate_down`）；根本没在浏览时返回 `None`。
    pub fn down(&mut self) -> Option<String> {
        let current = self.cursor?;
        if current + 1 >= self.entries.len() {
            self.cursor = None;
            self.last_recall = None;
            return Some(String::new());
        }
        Some(self.seat(current + 1))
    }

    /// 把浏览光标放到 `index`，并把它记成“刚才写进输入区”的内容。
    fn seat(&mut self, index: usize) -> String {
        let text = self.entries[index].clone();
        self.cursor = Some(index);
        self.last_recall = Some(text.clone());
        text
    }

    /// 文本包含 `query`（不区分大小写）的条目下标，最新的在前；重复文本只
    /// 保留**最新**一次出现——codex 的 Ctrl+R 遍历
    /// （`chat_composer_history.rs::search`：小写化后的子串匹配，`seen_texts`
    /// 去重）。空查询匹配所有条目，不过搜索会话会把它当作 Idle。见
    /// `docs/input/history-search.md`。
    #[must_use]
    pub fn search(&self, query: &str) -> Vec<usize> {
        let needle = query.to_lowercase();
        let mut seen = HashSet::new();
        let mut hits = Vec::new();
        for (index, text) in self.entries.iter().enumerate().rev() {
            if !text.to_lowercase().contains(&needle) {
                continue;
            }
            if seen.insert(text.as_str()) {
                hits.push(index);
            }
        }
        hits
    }

    /// `index` 处的记录文本（0 = 最旧——与 [`search`] 下标一致）。
    ///
    /// [`search`]: InputHistory::search
    #[must_use]
    pub fn entry(&self, index: usize) -> Option<&str> {
        self.entries.get(index).map(String::as_str)
    }

    /// 把 ↑/↓ 浏览定位到 `index`，就像刚召回那条一样：下一次 ↑ 会走到比它更旧
    /// 的一条。接受 Ctrl+R 匹配时落在这里——codex 的搜索也共用这套导航光标
    /// （`search_match` 设置 `history_cursor` + `last_history_text`）。
    pub fn resume_at(&mut self, index: usize) {
        if self.entries.get(index).is_some() {
            self.seat(index);
        }
    }
}

/// 一次打开的 Ctrl+R 反向历史搜索——codex 的 `HistorySearchSession`
/// （`chat_composer/history_search.rs`）。它是 [`App`] 上的 `Some` 时独占所有
/// 按键：字符编辑 [`query`]，Ctrl+R/↑ 与 Ctrl+S/↓ 在匹配间移动，Enter 把预览
/// 的匹配接受为可编辑草稿，Esc/Ctrl+C 恢复 `snapshot`。底栏槽位把它画成
/// `reverse-i-search: {query}`（`ui::search_line`）。见
/// `docs/input/history-search.md`。
///
/// [`query`]: HistorySearch::query
#[derive(Debug)]
pub struct HistorySearch {
    /// 搜索打开前的草稿（文本**和**光标），取消时逐字恢复——查询无匹配时也
    /// 会重新显示它（codex 的 `original_draft`）。
    snapshot: TextArea,
    /// 搜索打开时输入区是否处于 `!` shell 模式。搜索期间该模式挂起（预览显示
    /// 原始条目），取消时随快照恢复；接受时则根据接受的文本重新推导。见
    /// `docs/input/shell-command.md`。
    snapshot_shell: bool,
    /// 搜索活跃期间输入的查询，归底栏所有。
    pub query: String,
    /// 用户可见的阶段：决定底栏提示和预览。
    pub state: SearchState,
}

/// `text` 中 `query` 不区分大小写匹配的字节区间——对标 codex 的
/// `case_insensitive_match_ranges`：两边都用 `char::to_lowercase` 折叠，再用
/// 一张区间映射把折叠后命中的位置对回原文字节，即使折叠改变了长度（如 `İ`
/// 会小写成两个字符）。区间互不重叠，从左到右。
fn case_insensitive_match_ranges(text: &str, query: &str) -> Vec<Range<usize>> {
    let needle: String = query.chars().flat_map(char::to_lowercase).collect();
    if needle.is_empty() {
        return Vec::new();
    }

    // 折叠后的全文，以及每个折叠字符来自原文的哪段字节。
    let mut folded = String::new();
    let mut origins: Vec<(Range<usize>, Range<usize>)> = Vec::new();
    for (start, ch) in text.char_indices() {
        let source = start..start + ch.len_utf8();
        for lower in ch.to_lowercase() {
            let from = folded.len();
            folded.push(lower);
            origins.push((from..folded.len(), source.clone()));
        }
    }

    let mut ranges = Vec::new();
    let mut at = 0;
    while let Some(found) = folded.get(at..).and_then(|rest| rest.find(&needle)) {
        let span = at + found..at + found + needle.len();
        let overlaps = |folded: &Range<usize>| folded.end > span.start && folded.start < span.end;
        let head = origins.iter().find(|(folded, _)| overlaps(folded));
        let tail = origins.iter().rev().find(|(folded, _)| overlaps(folded));
        if let (Some((_, head)), Some((_, tail))) = (head, tail) {
            ranges.push(head.start..tail.end);
        }
        at = span.end;
    }
    ranges
}

/// 打开的 [`HistorySearch`] 所处的阶段（codex 的 `HistorySearchStatus`，
/// 去掉 `Searching`——我们没有异步的持久化历史可等）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchState {
    /// 空查询：还没搜过——原草稿仍然显示（按 Ctrl+R 本身不会预览最新条目）。
    Idle,
    /// 输入区预览着一个匹配；`selected` 是“最新在前”的唯一匹配列表
    /// （[`InputHistory::search`]）里的下标。
    Match {
        /// 当前查询匹配列表中的下标（0 = 最新）。
        selected: usize,
    },
    /// 查询没有匹配：原草稿重新显示，但搜索仍开着，可以继续输入。
    NoMatch,
}

impl App {
    /// 这次 ↑/↓ 应该浏览 [`input_history`]，还是移动光标？
    ///
    /// [`input_history`]: App::composer
    pub(super) fn should_browse_history(&self) -> bool {
        let text = self.editor.input.text();
        // 召回 `!command` 时，bang 存在 [`shell_mode`] 里而不是文本里
        // （sync_shell_mode 已经把它吸收），记录条目却带着它——为了做“未被
        // 编辑的召回”比较，把 `!` 前缀补回去，并把输入区的两端映射到记录文本
        // 的两端，否则浏览会永远卡在 shell 条目上。shell 模式下的空输入区与
        // 普通空输入区一样可以浏览。
        //
        // [`shell_mode`]: App::shell_mode
        if self.shell_mode && !text.is_empty() {
            let recorded = format!("!{text}");
            let cursor = self.editor.input.cursor();
            let cursor = if cursor == 0 { 0 } else { cursor + 1 };
            return self
                .composer
                .input_history
                .should_navigate(&recorded, cursor);
        }
        self.composer
            .input_history
            .should_navigate(text, self.editor.input.cursor())
    }

    /// 用召回到的历史条目替换草稿。`set_text` 把光标放到末尾（codex 的召回
    /// 位置），并重新推导命令面板，这样召回一个裸 `/token` 会像刚输入时一样
    /// 重新打开它。shell 模式从头推导——召回的 `!command` 会重新进入该模式
    /// （codex 会重新吸收 bang），普通条目则离开它。
    pub(super) fn recall_input(&mut self, text: &str) {
        self.shell_mode = false;
        // 召回不是打字：既不会弹出 `@` 选择器，也不会弹出 `$` 选择器——把
        // 已开着的都关掉，和搜索快照恢复的处理一致。
        self.overlays.file_search = None;
        self.overlays.skill_picker = None;
        let had_query = command_query(self.editor.input.text()).is_some();
        self.editor.input.set_text(text);
        self.refresh_command_menu(had_query);
        self.sync_shell_mode();
    }

    /// 一个提交的提示词该以什么样子被召回：预置的 `/init`、`/bug` 提示词
    /// （用户从没逐字输入过）召回成命令行——`/init`，或由保存的报告得到的
    /// `/bug <problem>`——而不是把用户没见过的几千字节灌回输入区。其它提交
    /// 一律逐字召回。中断撤销与 hook 拦截路径会用到它
    /// （`docs/state/init.md`、`docs/state/bug.md`）。
    pub(super) fn recall_label(&self, text: &str) -> String {
        if text == super::INIT_PROMPT.trim_end() {
            return "/init".to_string();
        }
        match &self.last_bug_report {
            Some(report) if text == super::bug_prompt(report) => format!("/bug {report}"),
            _ => text.to_string(),
        }
    }

    /// 打开 Ctrl+R 反向历史搜索：快照草稿——文本与光标（codex 的
    /// `snapshot_draft`）——关掉命令面板（从此按键归搜索），并以空查询进入
    /// Idle：什么都没输入之前不预览任何东西。见
    /// `docs/input/history-search.md`。
    pub(super) fn begin_history_search(&mut self) {
        self.command_menu = None;
        self.overlays.file_search = None; // 从此按键归搜索
        self.overlays.skill_picker = None;
        self.overlays.history_search = Some(HistorySearch {
            snapshot: self.editor.input.clone(),
            snapshot_shell: self.shell_mode,
            query: String::new(),
            state: SearchState::Idle,
        });
        // 搜索占着输入区期间挂起 shell 模式：预览的是原始文本（`❯ !cmd`），
        // 不是 shell 模式草稿。取消时随快照恢复标志；接受时重新推导。
        self.shell_mode = false;
    }

    /// 搜索打开时的所有按键——codex 的 `handle_history_search_key`：全部在
    /// 此消费，普通输入区处理（以及全局 Ctrl+C/Ctrl+O 分支）都不会在搜索中途
    /// 看到按键。
    pub(super) fn on_key_search(&mut self, key: KeyEvent) -> Action {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);

        // 全局浮层开关仍然有效，但先取消搜索，预览才不会泄漏进浮层（或留在
        // 它下面）。
        if ctrl && key.code == KeyCode::Char('o') {
            self.cancel_history_search();
            self.toggle_tool_view();
            return Action::ToggleToolView;
        }

        // Ctrl+R/↑ 走向更旧的匹配，Ctrl+S/↓ 回到更新的匹配。
        let older = (ctrl && key.code == KeyCode::Char('r')) || key.code == KeyCode::Up;
        if older {
            self.step_history_search(true);
            return Action::None;
        }
        let newer = (ctrl && key.code == KeyCode::Char('s')) || key.code == KeyCode::Down;
        if newer {
            self.step_history_search(false);
            return Action::None;
        }

        match key.code {
            // Esc 与 Ctrl+C 都取消并恢复快照草稿：Ctrl+C 既不清草稿也不退出，
            // Esc 也到不了中断/退出分支（与关闭命令面板的处理一致）。
            KeyCode::Esc => {
                self.cancel_history_search();
                Action::None
            }
            KeyCode::Char('c') if ctrl => {
                self.cancel_history_search();
                Action::None
            }
            KeyCode::Enter => {
                self.accept_history_search();
                Action::None
            }
            // Backspace（或经典别名 Ctrl+H）弹掉查询的最后一个字符；Ctrl+U
            // 清空；普通字符追加。每次编辑都从最新条目重新搜索。
            KeyCode::Backspace => self.edit_search_query(|query| {
                query.pop();
            }),
            KeyCode::Char('h') if ctrl => self.edit_search_query(|query| {
                query.pop();
            }),
            KeyCode::Char('u') if ctrl => self.edit_search_query(String::clear),
            KeyCode::Char(c)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                self.edit_search_query(|query| query.push(c))
            }
            // 其余按键一律吞掉（codex 对未知按键也照吞不误）。
            _ => Action::None,
        }
    }

    /// 对查询应用 `edit`，再从最新条目重新搜索（codex 的
    /// `update_history_search_query`——每次查询编辑都重新开始）。
    pub(super) fn edit_search_query(&mut self, edit: impl FnOnce(&mut String)) -> Action {
        if let Some(search) = self.overlays.history_search.as_mut() {
            edit(&mut search.query);
            self.rerun_history_search();
        }
        Action::None
    }

    /// 查询编辑后重跑搜索，从最新的匹配重新开始。空查询回到 Idle，并显示原
    /// 草稿。
    fn rerun_history_search(&mut self) {
        let Some(search) = self.overlays.history_search.as_ref() else {
            return;
        };
        if search.query.is_empty() {
            self.restore_search_snapshot();
            if let Some(search) = self.overlays.history_search.as_mut() {
                search.state = SearchState::Idle;
            }
            return;
        }
        let matches = self.composer.input_history.search(&search.query);
        self.show_search_match(&matches, 0);
    }

    /// 把预览的匹配向更旧/更新挪一步，两端都夹住，保留当前匹配（codex 的
    /// `AtBoundary`——列表到头时绝不闪现“无匹配”）。空查询下按键保持 Idle：
    /// 按 Ctrl+R 本身不会预览最新的条目。
    fn step_history_search(&mut self, older: bool) {
        let Some(search) = self.overlays.history_search.as_ref() else {
            return;
        };
        if search.query.is_empty() {
            return;
        }
        let matches = self.composer.input_history.search(&search.query);
        let selected = match search.state {
            SearchState::Match { selected } if older => {
                (selected + 1).min(matches.len().saturating_sub(1))
            }
            SearchState::Match { selected } => selected.saturating_sub(1),
            // NoMatch：匹配列表仍是空的（查询自上次落空后没变），下面会重新
            // 显示 NoMatch。
            _ => 0,
        };
        self.show_search_match(&matches, selected);
    }

    /// 在输入区预览 `matches`（条目下标，最新在前）中的第 `selected` 个——
    /// 没有可预览的则显示 NoMatch：原草稿回来，但搜索仍开着以便继续输入
    /// （codex 的 `apply_history_search_result`）。
    fn show_search_match(&mut self, matches: &[usize], selected: usize) {
        let hit = matches
            .get(selected)
            .and_then(|&index| self.composer.input_history.entry(index))
            .map(str::to_string);
        match hit {
            Some(text) => {
                // 光标放在末尾——codex 的召回位置。
                self.editor.input.set_text(&text);
                if let Some(search) = self.overlays.history_search.as_mut() {
                    search.state = SearchState::Match { selected };
                }
            }
            None => {
                self.restore_search_snapshot();
                if let Some(search) = self.overlays.history_search.as_mut() {
                    search.state = SearchState::NoMatch;
                }
            }
        }
    }

    /// 取消搜索，把打开前的草稿——文本**与**光标——原样恢复（codex 的
    /// `cancel_history_search` → `restore_draft`）。
    fn cancel_history_search(&mut self) {
        if let Some(search) = self.overlays.history_search.take() {
            self.editor.input = search.snapshot;
            self.shell_mode = search.snapshot_shell;
            self.reconcile_images_with_input();
        }
    }

    /// 接受预览的匹配（Enter）：搜索关闭，文本留作普通可编辑草稿（光标已在
    /// 末尾），↑/↓ 浏览定位到被接受的条目——下一次 ↑ 从它继续往*更旧*走，
    /// codex 的共享历史光标——命令面板像 ↑ 召回那样重新推导，于是接受裸
    /// `/token` 会重新打开它。Idle/NoMatch 上的 Enter 被吞掉：只有真实匹配才
    /// 能接受。
    fn accept_history_search(&mut self) {
        let Some(search) = self.overlays.history_search.as_ref() else {
            return;
        };
        let SearchState::Match { selected } = search.state else {
            return;
        };
        let entry = self
            .composer
            .input_history
            .search(&search.query)
            .get(selected)
            .copied();
        let Some(entry) = entry else {
            return;
        };
        self.overlays.history_search = None;
        self.composer.input_history.resume_at(entry);
        // 接受的条目替换了搜索前的草稿，原本支撑它的粘贴对随之失去锚点——
        // 丢掉它们（边界会删除变成孤儿的临时文件），陈旧附件才不会悄悄搭上
        // 下一次提交；接受文本里任何 `[Image #N]` 都只是没有后备的标记
        // （docs/input/image-paste.md）。与中断撤销、回溯替换草稿的路径一致。
        self.discard_attachments();
        self.refresh_command_menu(false);
        // 接受的 `!entry` 重新进入 shell 模式（召回规则）。
        self.sync_shell_mode();
    }

    /// 在不关闭搜索的情况下重新显示搜索前的草稿——查询无匹配（以及查询被
    /// 清回空）时显示的内容。
    fn restore_search_snapshot(&mut self) {
        if let Some(search) = self.overlays.history_search.as_ref() {
            self.editor.input = search.snapshot.clone();
            self.reconcile_images_with_input();
        }
    }

    /// 查询在输入区文本中出现的字节区间，**只在预览着匹配时**给出——搜索一
    /// 关闭，接受的文本就是普通草稿，这里便什么也不返回（codex 的
    /// `history_search_highlight_ranges`）。`ui::render_live` 会用反显+加粗
    /// 画出这些区间。
    #[must_use]
    pub fn search_highlight_ranges(&self) -> Vec<Range<usize>> {
        let Some(search) = self.overlays.history_search.as_ref() else {
            return Vec::new();
        };
        let previewing = matches!(search.state, SearchState::Match { .. });
        if !previewing || search.query.is_empty() {
            return Vec::new();
        }
        case_insensitive_match_ranges(self.editor.input.text(), &search.query)
    }
}

/// 把单条历史记录截到 `INPUT_HISTORY_ENTRY_CAP_BYTES`，切在 UTF-8 边界上，
/// 免得几 MB 的粘贴长期留在 `InputHistory` 里。
fn cap_history_entry(text: &str) -> String {
    if text.len() <= INPUT_HISTORY_ENTRY_CAP_BYTES {
        return text.to_string();
    }
    let mut end = INPUT_HISTORY_ENTRY_CAP_BYTES;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}… [truncated {} bytes]", &text[..end], text.len() - end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_history_caps_single_entry_and_evicts_oldest_past_byte_budget() {
        let mut history = InputHistory::default();

        // 单条超长文本会被截断，并留下截断说明。
        let huge = "a".repeat(INPUT_HISTORY_ENTRY_CAP_BYTES + 500);
        history.record(&huge);
        assert!(history.entries[0].len() < huge.len());
        assert!(history.entries[0].contains("truncated 500 bytes"));

        // 不断塞入 90 KiB 的条目直到超过 4 MiB；总字节数必须保持有界。
        let chunk = "b".repeat(90 * 1024);
        for i in 0..60 {
            history.record(&format!("{i:02}{chunk}"));
        }
        assert!(history.total_bytes <= INPUT_HISTORY_MAX_BYTES);
        assert!(history.entries.len() < 60);
    }
}
