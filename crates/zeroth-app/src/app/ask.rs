//! 行内 `AskUserQuestion` 模态框：一个待处理的 [`AskRequest`] 把输入区切成的
//! 状态，以及它的按键表。见 `docs/tools/ask.md`。
//!
//! 它是权限提示框的兄弟（[`super::permission`]）：打开期间**独占所有按键**
//! （在 [`on_key`](App::on_key) 顶部改道），`ui::render_ask` 用整个活区替换掉
//! 正常画面——回合正卡在答案上，上方没什么可动的。打开时先收起输入区草稿，
//! 关闭时原样还回；它自己的文本输入（自由填写的 “Other” 行、备注栏）复用
//! [`App::editor`]，与 Tab 的补充栏完全一致。

use std::collections::BTreeSet;

use super::*;

use zeroth_kernel::ask::{AskAnswer, AskDecision, AskQuestion, AskRequest};

/// 问题页上的一行**是什么**——按键表（回车激活什么）和渲染器（这一行画
/// 什么）共用这套词汇。顺序即显示顺序：先是选项，然后是自动追加的自由填写
/// “Other” 行，多选问题还有自己的确认行，最后是 `Chat about this`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AskRow {
    /// 第 i 个 [`zeroth_kernel::ask::AskOption`]。
    Option(usize),
    /// 每个问题都会有的 “Type something.” 自由填写行。
    Other,
    /// 多选问题的无编号 `Submit` 行——确认本题选择并前进。
    Confirm,
    /// `Chat about this`——直接结束整个调用：用户想先聊聊。
    Chat,
}

/// 一个问题页上的全部行，按显示顺序。
#[must_use]
pub fn ask_rows(question: &AskQuestion) -> Vec<AskRow> {
    let mut rows = Vec::with_capacity(question.options.len() + 2);
    rows.extend((0..question.options.len()).map(AskRow::Option));
    rows.push(AskRow::Other);
    if question.multi_select {
        rows.push(AskRow::Confirm);
    }
    rows.push(AskRow::Chat);
    rows
}

/// 按下后可直接激活该行的从 1 开始的数字；多选的 `Submit` 行没有编号，返回
/// `None`。选项占 1…n，Other 行为 n+1，`Chat about this` 为 n+2——与参考
/// 转录里的编号一致。
#[must_use]
pub fn ask_row_number(question: &AskQuestion, row: AskRow) -> Option<usize> {
    let options = question.options.len();
    match row {
        AskRow::Option(index) => Some(index + 1),
        AskRow::Other => Some(options + 1),
        AskRow::Confirm => None,
        AskRow::Chat => Some(options + 2),
    }
}

/// 一道题正在成形的答案。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AskAnswerState {
    /// 已选中的选项下标——单选至多一个，多选不限。
    pub selected: BTreeSet<usize>,
    /// 最近一次被接受的 “Other” 自由文本（重复编辑时保留，重新打开输入框
    /// 还能看到）。
    pub other: String,
    /// “Other” 文本是否算进答案（确实输入并被接受）。
    pub other_chosen: bool,
    /// 通过 `n` 输入的备注（仅预览类问题）——逐字保留；只含空白的备注在提交
    /// 时丢弃。
    pub notes: String,
}

impl AskAnswerState {
    /// 这道题是否已经有答案——选了任一选项，或接受了一段 Other 文本？
    #[must_use]
    pub fn answered(&self) -> bool {
        !self.selected.is_empty() || self.other_chosen
    }
}

/// 模态框打开期间 [`App::editor`] 正在编辑什么。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AskInput {
    /// 没在编辑——按键归选项列表。
    Select,
    /// 自由填写 “Other” 行的输入框。
    Other,
    /// 备注栏（预览类问题上按 `n`）。
    Notes,
}

/// 一个待处理的 `AskUserQuestion` 调用，占着输入区的位置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskPrompt {
    /// 后端构造的原样请求。
    pub request: AskRequest,
    /// 当前页：`0..questions.len()` 是各问题的标签页，多问题时
    /// `questions.len()` 是提交页。
    pub tab: usize,
    /// 当前页高亮的行（[`ask_rows`] 的下标；提交页上 0/1 分别是
    /// `Submit answers` / `Cancel`）。
    pub row: usize,
    /// 各题正在形成的答案（与 `request.questions` 一一对应）。
    pub answers: Vec<AskAnswerState>,
    /// [`App::editor`] 正在编辑哪个字段（若有）。
    pub input_mode: AskInput,
    /// 闲置计时器还有多久就把问题按未回答解决——这是边界的读数，每次绘制
    /// 注入（[`App::set_ask_remaining`]），供关闭规则显示倒计时；`None` 表示
    /// 没有计时器在跑（超时关闭，或还没有绘制注入过）。见
    /// `docs/tools/ask.md`。
    pub remaining: Option<Duration>,
    /// 这个提示框顶掉的输入区草稿——关闭时逐字恢复，与权限提示框的暂存方式
    /// 相同。
    saved_input: String,
    saved_cursor: usize,
    saved_shell_mode: bool,
    /// 到目前为止被输入框遮罩过的秘密值——只在提交携带它们时通报，单纯
    /// 保留答案时不通报（`docs/state/secrets.md` 的 *What the user types*）。
    masked: Vec<String>,
}

impl AskPrompt {
    /// 这次调用是否有独立的提交页——只有多个问题才有；单个问题直接从自己
    /// 的页面解决。
    #[must_use]
    pub fn has_submit_tab(&self) -> bool {
        self.request.questions.len() > 1
    }

    /// 顶部标签条显示几个标签（问题数 + 提交页）。
    #[must_use]
    pub fn tab_count(&self) -> usize {
        self.request.questions.len() + usize::from(self.has_submit_tab())
    }

    /// 当前页是否就是提交页？
    #[must_use]
    pub fn on_submit_tab(&self) -> bool {
        self.has_submit_tab() && self.tab == self.request.questions.len()
    }

    /// 当前页展示的问题；提交页上为 `None`。
    #[must_use]
    pub fn current_question(&self) -> Option<&AskQuestion> {
        self.request.questions.get(self.tab)
    }

    /// [`App::editor`] 是否活着（Other 输入框或备注栏）——活着时硬件光标
    /// 重新显示。
    #[must_use]
    pub fn editing(&self) -> bool {
        self.input_mode != AskInput::Select
    }

    /// 像提交时那样列出已作答的问题，按问题顺序——未回答的问题直接缺席。
    fn answered(&self) -> Vec<AskAnswer> {
        self.request
            .questions
            .iter()
            .zip(self.answers.iter())
            .filter(|(_, state)| state.answered())
            .map(|(question, state)| build_answer(question, state))
            .collect()
    }

    /// 当前页有多少行。
    fn row_count(&self) -> usize {
        match self.current_question() {
            Some(question) => ask_rows(question).len(),
            // 提交页：`Submit answers` / `Cancel` 两行。
            None => 2,
        }
    }

    /// 退回上一个标签页（到第一页为止），并复位行高亮。
    fn tab_back(&mut self) {
        self.tab = self.tab.saturating_sub(1);
        self.row = 0;
    }

    /// 前进一个标签页（到最后一页为止），并复位行高亮。
    fn tab_forward(&mut self) {
        self.tab = (self.tab + 1).min(self.tab_count() - 1);
        self.row = 0;
    }
}

impl App {
    /// 若正有 `AskUserQuestion` 调用在等用户，返回打开的模态框。
    #[must_use]
    pub const fn ask(&self) -> Option<&AskPrompt> {
        self.interactions.ask.as_ref()
    }

    /// 为 `request` 升起问题模态框（边界处理
    /// [`zeroth_kernel::stream::StreamEvent::AskUser`] 的入口）。输入区的草稿
    /// 和 `!` shell 模式先被暂存、字段清空——Other/备注输入从空白开始，关闭
    /// 时草稿原样回来。已有任何模态框（这个或权限提示框）打开时又来的请求
    /// 会**排队**，而不是顶掉现有的。
    pub fn open_ask(&mut self, request: AskRequest) {
        if self.interactions.permission.is_some() || self.interactions.ask.is_some() {
            self.interactions.pending_asks.push_back(request);
            return;
        }
        // 模态框接管输入区，挂在它上面的各条带也随之收起——连同底栏的 ↓
        // 选择（权限提示框的规矩，见 `open_permission`）。
        self.shortcuts_open = false;
        self.command_menu = None;
        self.overlays.file_search = None;
        self.overlays.skill_picker = None;
        self.overlays.history_search = None;
        self.composer.backtrack = Backtrack::default();
        self.background_focus = false;
        self.agent_selection = None;
        self.focus_workspace_composer();

        let saved_input = self.editor.input.text().to_string();
        let saved_cursor = self.editor.input.cursor();
        let saved_shell_mode = self.shell_mode;
        self.editor.input.clear();
        self.shell_mode = false;

        self.interactions.ask = Some(AskPrompt {
            answers: vec![AskAnswerState::default(); request.questions.len()],
            request,
            tab: 0,
            row: 0,
            input_mode: AskInput::Select,
            remaining: None,
            saved_input,
            saved_cursor,
            saved_shell_mode,
            masked: Vec::new(),
        });
    }

    /// 关闭打开的模态框，恢复暂存的草稿。解决路径随后调用
    /// [`open_next_pending`](Self::open_next_pending)，让排队的请求接着打开；
    /// 丢弃路径不调用（排队的请求随它一起作废）。
    fn close_ask(&mut self) {
        let Some(prompt) = self.interactions.ask.take() else {
            return;
        };
        self.editor
            .input
            .set_text_with_cursor(&prompt.saved_input, prompt.saved_cursor);
        self.shell_mode = prompt.saved_shell_mode;
    }

    /// 若有排队的模态框，打开下一个——每个“解决”动作共用的收尾：先是主
    /// 回合的问题（用户手头正在处理的），然后才是其它线程排在后面的权限
    /// 请求。
    pub(super) fn open_next_pending(&mut self) {
        if self.interactions.permission.is_some() || self.interactions.ask.is_some() {
            return;
        }
        if let Some(request) = self.interactions.pending_asks.pop_front() {
            self.open_ask(request);
        } else if let Some(request) = self.interactions.pending_permissions.pop_front() {
            self.open_permission(request);
        }
    }

    /// 丢掉打开的模态框和所有排队请求（`/clear`、权限提示框的 Esc 取消），
    /// 恢复输入区草稿。这些 id 会被记下，供边界**在 gate 上释放**
    /// （[`take_abandoned_asks`](Self::take_abandoned_asks)）为拒绝，免得被
    /// 阻塞的工具线程永远停在那里。
    pub(super) fn discard_asks(&mut self) {
        let queued = std::mem::take(&mut self.interactions.pending_asks);
        self.interactions
            .abandoned_asks
            .extend(queued.into_iter().map(|request| request.id));
        if let Some(prompt) = self.interactions.ask.as_ref() {
            self.interactions
                .abandoned_asks
                .push(prompt.request.id.clone());
            self.close_ask();
        }
    }

    /// 取走未作答就被丢弃的请求 id，交给循环在
    /// [`zeroth_kernel::ask::AskGate`] 上按拒绝解决。没丢弃任何东西的迭代
    /// 拿到空表。
    pub fn take_abandoned_asks(&mut self) -> Vec<String> {
        std::mem::take(&mut self.interactions.abandoned_asks)
    }

    /// 是否有 `AskUserQuestion` 调用在等用户——打开着的模态框，或排在别的
    /// 模态框后面的请求。边界的闲置计时器恰好在此期间运行
    /// （`docs/tools/ask.md`）。
    #[must_use]
    pub fn has_pending_asks(&self) -> bool {
        self.interactions.ask.is_some() || !self.interactions.pending_asks.is_empty()
    }

    /// 给打开的模态框注入闲置计时器的剩余时间，用于倒计时——边界每次绘制
    /// 的读数，与 `set_device_remaining` 同理。没有模态框时什么也不做。
    pub fn set_ask_remaining(&mut self, remaining: Option<Duration>) {
        if let Some(prompt) = self.interactions.ask.as_mut() {
            prompt.remaining = remaining;
        }
    }

    /// 把所有等待中的问题按未回答解决：用户已经闲置了 `after`
    /// （`docs/tools/ask.md`）。打开的模态框保留用户离开前答过的内容——输入
    /// 框里尚未接受的文本不算答案，它的粘贴对也一并作废——然后关闭并交还
    /// 草稿；排队的问题则以空答案解决。返回每个 id 及其决定，供边界投递到
    /// gate，并打开排在它们后面的东西（权限提示框依旧等用户）。
    pub fn expire_asks(&mut self, after: Duration) -> Vec<(String, AskDecision)> {
        let mut out = Vec::new();
        if self
            .interactions
            .ask
            .as_ref()
            .is_some_and(AskPrompt::editing)
        {
            let _ = self.take_entry_text();
        }
        if let Some(prompt) = self.interactions.ask.as_ref() {
            let id = prompt.request.id.clone();
            let answers = prompt.answered();
            self.close_ask();
            out.push((id, AskDecision::TimedOut { answers, after }));
        }
        for request in std::mem::take(&mut self.interactions.pending_asks) {
            out.push((
                request.id,
                AskDecision::TimedOut {
                    answers: Vec::new(),
                    after,
                },
            ));
        }
        self.open_next_pending();
        out
    }

    /// 用 `decision` 解决打开的模态框：关闭它（恢复草稿）、打开下一个排队
    /// 模态框，并把要投递到 gate 的 id 交给循环。
    fn resolve_ask(&mut self, decision: AskDecision) -> Action {
        let Some(prompt) = self.interactions.ask.as_ref() else {
            return Action::None;
        };
        let id = prompt.request.id.clone();
        // 输入框里遮罩过的值只在携带它的答案真正发出时通报——且只通报提交
        // 仍然点名的秘密，因为答案在 Esc 后可能被改掉，已不再包含它们。
        let sent: Vec<String> = match &decision {
            AskDecision::Submitted(answers) => prompt
                .masked
                .iter()
                .filter(|name| answers_carry(answers, name))
                .cloned()
                .collect(),
            _ => Vec::new(),
        };
        self.note_masked(&sent);
        self.close_ask();
        self.open_next_pending();
        Action::ResolveAsk { id, decision }
    }

    /// 根据已作答的问题构造提交——还什么都没答时返回 `None`（并跳到第一个
    /// 未答页面）：空提交没有意义，模态框于是把用户领到那道题上。
    fn try_submit_ask(&mut self) -> Action {
        let Some(prompt) = self.interactions.ask.as_ref() else {
            return Action::None;
        };
        let answers = prompt.answered();
        if answers.is_empty() {
            if let Some(prompt) = self.interactions.ask.as_mut() {
                prompt.tab = prompt
                    .answers
                    .iter()
                    .position(|state| !state.answered())
                    .unwrap_or(0);
                prompt.row = 0;
            }
            return Action::None;
        }
        self.resolve_ask(AskDecision::Submitted(answers))
    }

    /// 越过当前问题——单选选中与多选确认共用的收尾：还有页面就切到下一个
    /// 标签；只有一个问题就直接提交（没有提交页可去）。
    fn advance_ask(&mut self) -> Action {
        let Some(prompt) = self.interactions.ask.as_mut() else {
            return Action::None;
        };
        if prompt.has_submit_tab() {
            prompt.tab_forward();
            Action::None
        } else {
            self.try_submit_ask()
        }
    }

    /// 激活高亮的行（回车，或数字跳转）。
    fn activate_ask_row(&mut self, row: AskRow) -> Action {
        let Some(prompt) = self.interactions.ask.as_mut() else {
            return Action::None;
        };
        let tab = prompt.tab;
        let Some(question) = prompt.request.questions.get(tab) else {
            return Action::None;
        };
        let multi = question.multi_select;
        match row {
            AskRow::Option(index) => {
                let state = &mut prompt.answers[tab];
                if multi {
                    // 切换——勾选框翻转，页面不动。
                    if !state.selected.remove(&index) {
                        state.selected.insert(index);
                    }
                    return Action::None;
                }
                state.selected = BTreeSet::from([index]);
                state.other_chosen = false;
                self.advance_ask()
            }
            AskRow::Other => {
                // 打开自由填写框，填入之前写过的内容。
                let draft = prompt.answers[tab].other.clone();
                prompt.input_mode = AskInput::Other;
                self.editor.input.set_text_with_cursor(&draft, draft.len());
                Action::None
            }
            AskRow::Confirm => self.advance_ask(),
            AskRow::Chat => self.resolve_ask(AskDecision::Chat),
        }
    }

    /// 问题模态框打开期间的按键——它全部接管。
    ///
    /// 页面：←/→（以及 Tab/Shift+Tab）在问题标签与提交页之间移动；↑/↓ 移动
    /// 行，到两端回绕；回车激活高亮行；数字直接激活带编号的行；预览类问题上
    /// `n` 打开备注栏；Esc **拒绝**整个调用（回合继续——模型会被告知用户拒绝
    /// 了）。在 Other/备注输入中，输入区照常工作：回车接受，Esc 退回并保留
    /// 文本。
    pub(super) fn on_key_ask(&mut self, key: KeyEvent) -> Action {
        // 先处理 Ctrl+O / Ctrl+D，沿用兄弟模态框里权限提示框的规矩：关于对话
        // 的问题不该锁住展示它的两个只读视图（它们只滚动，被阻塞的工具线程
        // 继续等待，回来时模态框仍在）。也排在输入框之前——这两个键都不是
        // 编辑键。
        if let Some(action) = self.on_key_overlay_toggle(key) {
            return action;
        }
        if self
            .interactions
            .ask
            .as_ref()
            .is_some_and(AskPrompt::editing)
        {
            return self.on_key_ask_input(key);
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        // 这里的 Ctrl+C 等同 Esc：模态框独占该键，于是它既不清草稿（草稿已
        // 暂存），也不会在提问中途退出。
        if ctrl && key.code == KeyCode::Char('c') {
            return self.resolve_ask(AskDecision::Declined);
        }
        if ctrl {
            return Action::None;
        }
        let Some(prompt) = self.interactions.ask.as_mut() else {
            return Action::None;
        };
        match key.code {
            KeyCode::Up => {
                prompt.row = wrap_step(prompt.row, prompt.row_count(), -1);
                Action::None
            }
            KeyCode::Down => {
                prompt.row = wrap_step(prompt.row, prompt.row_count(), 1);
                Action::None
            }
            KeyCode::Left | KeyCode::BackTab => {
                prompt.tab_back();
                Action::None
            }
            KeyCode::Tab if key.modifiers.contains(KeyModifiers::SHIFT) => {
                prompt.tab_back();
                Action::None
            }
            KeyCode::Right => {
                prompt.tab_forward();
                Action::None
            }
            // Tab 越过最后一页回到第一页，单靠它就能循环整个标签条。
            KeyCode::Tab => {
                prompt.tab = (prompt.tab + 1) % prompt.tab_count();
                prompt.row = 0;
                Action::None
            }
            KeyCode::Enter => {
                if prompt.on_submit_tab() {
                    return match prompt.row {
                        0 => self.try_submit_ask(),
                        _ => self.resolve_ask(AskDecision::Declined),
                    };
                }
                let Some(question) = prompt.current_question() else {
                    return Action::None;
                };
                match ask_rows(question).get(prompt.row).copied() {
                    Some(row) => self.activate_ask_row(row),
                    None => Action::None,
                }
            }
            KeyCode::Char(c) if c.is_ascii_digit() => {
                let digit = usize::from(c as u8 - b'0');
                if prompt.on_submit_tab() {
                    return match digit {
                        1 => self.try_submit_ask(),
                        2 => self.resolve_ask(AskDecision::Declined),
                        _ => Action::None,
                    };
                }
                let Some(question) = prompt.current_question() else {
                    return Action::None;
                };
                let rows = ask_rows(question);
                let hit = rows
                    .iter()
                    .enumerate()
                    .find(|(_, row)| ask_row_number(question, **row) == Some(digit));
                let Some((at, row)) = hit.map(|(at, row)| (at, *row)) else {
                    return Action::None;
                };
                // 先把高亮移到被激活的行，勾选切换后 `❯` 正好停在数字指的
                // 位置。
                prompt.row = at;
                self.activate_ask_row(row)
            }
            // `n` 打开备注栏——仅预览类问题，提示里会给出该键
            // （`docs/tools/ask.md`）。
            KeyCode::Char('n') => {
                let tab = prompt.tab;
                if prompt
                    .current_question()
                    .is_some_and(AskQuestion::has_previews)
                {
                    let draft = prompt.answers[tab].notes.clone();
                    prompt.input_mode = AskInput::Notes;
                    self.editor.input.set_text_with_cursor(&draft, draft.len());
                }
                Action::None
            }
            KeyCode::Esc => self.resolve_ask(AskDecision::Declined),
            _ => Action::None,
        }
    }

    /// 模态框打开期间收到括号粘贴（`docs/tools/ask.md`）：活着的输入框
    /// （Other 行、备注行）完全像输入区那样接收——超过阈值的粘贴折叠成
    /// `[Pasted Content N chars]` 占位符，输入框关闭时再展开回真实文本。在
    /// 选项页上粘贴不算打字，直接吞掉，不许偷偷塞进隐藏的输入区。
    pub fn paste_into_ask(&mut self, pasted: &str) {
        if self
            .interactions
            .ask
            .as_ref()
            .is_some_and(AskPrompt::editing)
        {
            self.insert_paste_at_cursor(pasted);
        }
    }

    /// 退出时取走输入框的文本：把所有大块粘贴的占位符换回真实内容，并
    /// **消耗**恰好匹配上的粘贴对——暂存的输入区草稿的对必须熬过模态框，
    /// 留给草稿自己最终发送（`docs/input/paste.md`）——随后把每个已存秘密
    /// 值替换成占位符，因为答案要发给模型，输入框和复核页看到的应与 agent
    /// 读到的相同。被遮罩的秘密留在 prompt 上，等提交时通报
    /// （`docs/state/secrets.md` 的 *What the user types*）。
    fn take_entry_text(&mut self) -> String {
        let text = self.editor.input.take();
        let text = zeroth_text::paste::expand_pastes_consuming(&text, &mut self.pasted);
        let (text, masked) = self.mask_typed(text);
        if let Some(prompt) = self.interactions.ask.as_mut() {
            for name in masked {
                if !prompt.masked.contains(&name) {
                    prompt.masked.push(name);
                }
            }
        }
        text
    }

    /// Other/备注输入框里的按键：输入区正常编辑（Shift+Enter / Ctrl+J 插入
    /// 换行，大块粘贴折叠为占位符），回车接受，Esc 退回——两者都把已输入的
    /// 文本（展开后）留在状态上，重新打开输入框还能看到。
    fn on_key_ask_input(&mut self, key: KeyEvent) -> Action {
        let Some(prompt) = self.interactions.ask.as_mut() else {
            return Action::None;
        };
        let tab = prompt.tab;
        let mode = prompt.input_mode;
        match key.code {
            KeyCode::Esc => {
                let text = self.take_entry_text();
                let Some(prompt) = self.interactions.ask.as_mut() else {
                    return Action::None;
                };
                match mode {
                    // Esc 保留草稿（参考行为：打好的备注留在可见处），但不算
                    // 选中它。
                    AskInput::Other => prompt.answers[tab].other = text,
                    AskInput::Notes => prompt.answers[tab].notes = text,
                    AskInput::Select => {}
                }
                prompt.input_mode = AskInput::Select;
                Action::None
            }
            KeyCode::Enter if !key.modifiers.contains(KeyModifiers::SHIFT) => {
                let text = self.take_entry_text();
                let Some(prompt) = self.interactions.ask.as_mut() else {
                    return Action::None;
                };
                prompt.input_mode = AskInput::Select;
                match mode {
                    AskInput::Other => {
                        let multi = prompt
                            .current_question()
                            .is_some_and(|question| question.multi_select);
                        let state = &mut prompt.answers[tab];
                        state.other_chosen = !text.trim().is_empty();
                        state.other = text;
                        if state.other_chosen && !multi {
                            // 单选答案：自定义文本取代任何已选选项，页面前进。
                            state.selected.clear();
                            return self.advance_ask();
                        }
                        Action::None
                    }
                    AskInput::Notes => {
                        prompt.answers[tab].notes = text;
                        Action::None
                    }
                    AskInput::Select => Action::None,
                }
            }
            _ => {
                self.edit_amend(key);
                Action::None
            }
        }
    }
}

/// `answers` 里是否提到 `name` 的占位符——标签或备注中都算。
fn answers_carry(answers: &[AskAnswer], name: &str) -> bool {
    let placeholder = zeroth_model::secrets::placeholder(name);
    answers.iter().any(|answer| {
        let in_labels = answer
            .labels
            .iter()
            .any(|label| label.contains(&placeholder));
        let in_notes = answer
            .notes
            .as_deref()
            .is_some_and(|notes| notes.contains(&placeholder));
        in_labels || in_notes
    })
}

/// 把一道题的 [`AskAnswerState`] 定稿成 [`AskAnswer`]：按选项顺序排列的选中
/// 标签（被接受的 Other 文本放最后），去掉首尾空白的备注，以及——预览类问题
/// ——第一个选中选项的预览（schema 描述的注解）。
fn build_answer(question: &AskQuestion, state: &AskAnswerState) -> AskAnswer {
    let mut labels: Vec<String> = state
        .selected
        .iter()
        .filter_map(|&index| {
            question
                .options
                .get(index)
                .map(|option| option.label.clone())
        })
        .collect();
    if state.other_chosen {
        labels.push(state.other.trim().to_string());
    }
    let preview = state.selected.iter().find_map(|&index| {
        question
            .options
            .get(index)
            .and_then(|option| option.preview.clone())
    });
    AskAnswer {
        question: question.question.clone(),
        labels,
        notes: Some(state.notes.trim().to_string()).filter(|note| !note.is_empty()),
        preview,
    }
}
