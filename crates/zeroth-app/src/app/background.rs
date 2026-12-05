//! 后台 shell：`run_in_background` 与 Ctrl+B 背后的花名册、↓ 管理条，以及
//! 它们发出的完成通知。见 `docs/tools/background.md`。

use super::*;

/// 纯状态视角下的一个**运行中**后台 shell（进程本身在边界的
/// `background::BackgroundRegistry` 里；启动、输出、退出这些事件会被灌进来）。
/// shell 一旦退出就从列表移除（[`App::bg_exited`]）——留下的记录是那条完成
/// 通知。见 `docs/tools/background.md`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackgroundShell {
    /// 注册表任务 id（`bvyo7tkbe` 之类）。
    pub id: String,
    /// 命令行，↓ 管理器的列表和详情页都会展示。
    pub command: String,
    /// 模型给出的描述（通知缺省时退回命令行）。
    pub description: Option<String>,
    /// 是否由模型启动——是的话完成后会自动拉起一个后续回合；用户启动的
    /// （`!` + Ctrl+B）shell 只提交通知。
    pub from_model: bool,
    /// 启动它的**子代理**（id + 类型）；用于详情页的 `From:` 字段，也决定
    /// 完成记录回灌到哪个 agent 循环（`docs/agents/agent-tool.md`）。`None`
    /// 表示主对话。
    pub origin: Option<zeroth_kernel::background::BgOrigin>,
    /// 实时输出的**尾部**（上限 `BG_TAIL_MAX_BYTES`，按行边界裁剪）——详情页
    /// 输出框跟踪的就是它，完成通知也快照它。完整输出由边界同步写进任务的
    /// 临时输出文件。
    pub output: String,
    /// 已运行时长——边界在每次绘制前注入
    /// （[`App::set_background_runtime`]，`set_status_times` 同款）。
    pub runtime: Duration,
}

/// 后台 shell 在内存里保留的输出尾部大小。从**前端**按行边界裁掉，保证详情
/// 页/完成通知看到的总是最新的行。
const BG_TAIL_MAX_BYTES: usize = 16 * 1024;

/// 完成通知能带进模型上下文的尾部长度——够它作总结，又不会拖累之后每个
/// 回合（完整输出仍在任务的临时输出文件里）。
const BG_NOTICE_TAIL_MAX_BYTES: usize = 4 * 1024;

/// ……以及最多保留这么多行。
const BG_NOTICE_TAIL_MAX_LINES: usize = 30;

/// 一个后台 shell 退出时留下的东西（[`App::bg_exited`]）——先放进
/// `App::pending_bg`，等下一个**安全边界**结算（回合中的工具解决/段落冲刷，
/// 否则回合结束；空闲时立即结算）：循环为它记录一条 [`BackgroundNotice`]，
/// 而它的 [`context_text`](BgCompletion::context_text) 早已贴上注册表的通知板，
/// 供正在跑的 agent 使用。见 `docs/tools/background.md`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BgCompletion {
    pub id: String,
    pub command: String,
    pub description: Option<String>,
    pub from_model: bool,
    /// 启动它的子代理（若有）——边界会先把记录路由进那个 agent 正在跑的
    /// 循环，若它已经结算则退回共享通知板（`docs/agents/agent-tool.md`）。
    pub origin: Option<zeroth_kernel::background::BgOrigin>,
    /// 退出码；进程被信号杀死时为 `None`。
    pub code: Option<i32>,
    /// 是否被用户停掉（管理器里按 `x`，或一次清理击杀）。
    pub killed: bool,
    /// 退出时的输出尾部（已按通知上限裁剪）——会话
    /// [`waiting`](Self::waiting) 时则是它发问时的屏幕。
    pub output_tail: String,
    /// 不是退出：会话停下来问输入，但没人看见（[`App::bg_waiting`]，
    /// `docs/tools/bash-tools.md`），进程继续跑。
    pub waiting: bool,
}

impl BgCompletion {
    /// 通知上显示的描述：模型的 `description` 参数，缺省用命令行。
    #[must_use]
    pub fn display_description(&self) -> &str {
        self.description.as_deref().unwrap_or(&self.command)
    }

    /// 给模型看的上下文记录——与稍后结算时为同一完成记录的
    /// [`BackgroundNotice::context_text`] 逐字节一致，这样中途注入给在跑
    /// agent 的记录，和之后每个回合派生上下文回放的那条不会分叉（时间戳只在
    /// 结算时盖，不参与文本）。
    #[must_use]
    pub fn context_text(&self) -> String {
        BackgroundNotice {
            description: self.display_description().to_string(),
            id: self.id.clone(),
            code: self.code,
            killed: self.killed,
            output_tail: self.output_tail.clone(),
            origin: self.origin_label(),
            waiting: self.waiting,
            timestamp: String::new(),
        }
        .context_text()
    }

    /// 启动它的子代理类型标签（若有）——通知展示并持久化这个值。
    #[must_use]
    pub fn origin_label(&self) -> Option<String> {
        self.origin.as_ref().map(|origin| origin.agent_type.clone())
    }
}

/// 为对话保留、等模型来读的一条通知——shell 的 [`BgCompletion`] 或 agent 的
/// [`AgentNotice`]——连同把它送到模型的板记编号
/// （[`PendingNotice::seq`](zeroth_kernel::background::PendingNotice::seq)；
/// 编号为 `None` 时表示没有板记负责：子代理的 shell 只向那个 agent 自己的
/// 队列汇报）。
///
/// 编号决定通知落在对话的哪个位置：在跑的 agent 每读到一条编号板记都会宣告
/// （[`StreamEvent::NoticeDelivered`](zeroth_kernel::stream::StreamEvent::NoticeDelivered)），
/// 循环就在宣告处记录这条保留的通知——转录只有在这里插入，才不算谎称模型
/// 更早就读过了。没人读的则在回合结束时结算，随下一回合的上下文一起送出。
/// 见 `docs/tools/background.md`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Held<T> {
    pub seq: Option<u64>,
    pub notice: T,
}

/// ↓ 后台管理条当前显示哪一页。管理条是**行内**的（像 `/model` 选择器那样
/// 替换输入区，绝非备用屏 [`View`]），打开期间独占所有按键。见
/// `docs/tools/background.md`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackgroundView {
    /// shell 列表（`Background` / `{n} active shells` / 可选行）。打开时至少
    /// 有一个运行中的 shell：条从底栏指示器进入（那需要至少一个），并随最后
    /// 一个退出而关闭（[`bg_exited`](App::bg_exited)）——渲染器的
    /// `No tasks currently running` 页只是空列表打开时的防御性兜底。
    List {
        /// 高亮行（shell 退出时夹紧）。
        selected: usize,
    },
    /// 单个 shell 的详情：状态/运行时长/命令字段，外加一个实时输出框。按 id
    /// 索引，所以*别的* shell 退出不会改这个视图的目标；当这个 shell 退出
    /// 时，视图退回列表——若它是最后一个，则整个管理条关闭。
    Details { id: String },
}

/// 完成通知携带的输出尾部：最后 [`BG_NOTICE_TAIL_MAX_LINES`] 行，再受
/// [`BG_NOTICE_TAIL_MAX_BYTES`] 上限约束（先按行、再按字符边界从前裁剪）——
/// 随通知进入模型上下文的就是它。
fn notice_tail(output: &str) -> String {
    let body = output.trim_end_matches('\n');
    if body.is_empty() {
        return String::new();
    }
    let lines: Vec<&str> = body.split('\n').collect();
    let first_kept = lines.len().saturating_sub(BG_NOTICE_TAIL_MAX_LINES);
    let mut tail = lines[first_kept..].join("\n");
    let overflow = tail.len().saturating_sub(BG_NOTICE_TAIL_MAX_BYTES);
    if overflow > 0 {
        // 从溢出点之后的下一个换行处开始保留；整行都比上限还长时退到字符
        // 边界。
        let boundary = tail[overflow..].find('\n').map_or_else(
            || ceil_char_boundary(&tail, overflow),
            |nl| overflow + nl + 1,
        );
        tail.drain(..boundary);
    }
    tail
}

/// `s` 中不早于 `at` 的最小字符边界（不引依赖的 `str::ceil_char_boundary`，
/// 标准库那个还没稳定）。
fn ceil_char_boundary(s: &str, at: usize) -> usize {
    let mut at = at.min(s.len());
    while at < s.len() && !s.is_char_boundary(at) {
        at += 1;
    }
    at
}

impl App {
    /// 运行中的后台 shell，最早的在前（见 `docs/tools/background.md`）。
    #[must_use]
    pub fn background(&self) -> &[BackgroundShell] {
        &self.background
    }

    /// 注册表 id 对应的运行中 shell（若还在跑）。
    #[must_use]
    pub fn background_shell(&self, id: &str) -> Option<&BackgroundShell> {
        self.background.iter().find(|shell| shell.id == id)
    }

    /// 底栏的 shell 指示器是否点亮（按过 ↓、等着回车）？点亮期间
    /// `ui::footer_line` 用青色画那一段。
    ///
    /// `ui::footer_line`
    #[must_use]
    pub const fn background_focused(&self) -> bool {
        self.background_focus
    }

    /// 有后台 shell 启动了（注册表的 `BgEvent::Started`）：登记到列表，让底栏
    /// 计数、摘要后缀和 ↓ 管理器都能看到——无论当前是什么会话视图都用这同一
    /// 份列表，所以子代理启动的也会叠进同一个计数（`origin` 说明归属）。
    pub fn bg_started(
        &mut self,
        id: &str,
        command: &str,
        description: Option<String>,
        from_model: bool,
        origin: Option<zeroth_kernel::background::BgOrigin>,
    ) {
        self.background.push(BackgroundShell {
            id: id.to_string(),
            command: command.to_string(),
            description,
            from_model,
            origin,
            output: String::new(),
            runtime: Duration::ZERO,
        });
    }

    /// 追加一段后台 shell 的实时输出（注册表的 `BgEvent::Output`），只留最新
    /// `BG_TAIL_MAX_BYTES`——从前面按行边界裁，详情视图因此总是整行整行地
    /// 跟踪。未知 id（与 shell 移除赛跑的输出块）直接丢弃。
    pub fn bg_output(&mut self, id: &str, chunk: &str) {
        let Some(shell) = self.background.iter_mut().find(|shell| shell.id == id) else {
            return;
        };
        shell.output.push_str(chunk);
        let over = shell.output.len().saturating_sub(BG_TAIL_MAX_BYTES);
        if over == 0 {
            return;
        }
        // 裁到切点之后的下一处换行，尾部就不会从半行开始；单行超过整个上限
        // 时退到字符边界。
        let boundary = shell.output[over..].find('\n').map_or_else(
            || ceil_char_boundary(&shell.output, over),
            |nl| over + nl + 1,
        );
        shell.output.drain(..boundary);
    }

    /// 用 TTY 会话当前的整屏内容替换它的输出（注册表的
    /// `BgEvent::Screen`——`docs/tools/interactive-shell.md`）：终端是一幅
    /// 画面而非日志，每一屏都覆盖上一屏，详情框显示的就和终端看到的一样。
    /// 未知 id（与 shell 移除赛跑的屏幕更新）直接丢弃。
    pub fn bg_screen(&mut self, id: &str, text: &str) {
        let found = self.background.iter_mut().find(|shell| shell.id == id);
        if let Some(shell) = found {
            shell.output.clear();
            shell.output.push_str(text);
        }
    }

    /// 绘制前注入后台 shell 的运行时长（[`set_status_times`](App::set_status_times)
    /// 同款——启动时钟在边界手里）。未知 id 忽略。
    pub fn set_background_runtime(&mut self, id: &str, runtime: Duration) {
        let found = self.background.iter_mut().find(|shell| shell.id == id);
        if let Some(shell) = found {
            shell.runtime = runtime;
        }
    }

    /// 后台 shell 退出了（注册表的 `BgEvent::Exited`）：把它从列表移除，并
    /// 返回完成记录交给循环结算——回合进行中则推迟到下一个安全边界
    /// （[`defer_bg_completion`](App::defer_bg_completion)），否则立即结算。
    /// 正盯着这个 shell 的详情视图退回列表（列表选中项也重新夹紧），而**最后
    /// 一个** shell 退出会直接关掉管理条——管理器只展示运行中的 shell，没东西
    /// 可管时输入区就该回来，而不是留一页空页面（docs/tools/background.md）；
    /// 未知 id 返回 `None`（已被清掉——比如被 `/clear` 扫过——不再欠通知）。
    pub fn bg_exited(&mut self, id: &str, code: Option<i32>, killed: bool) -> Option<BgCompletion> {
        let index = self.background.iter().position(|shell| shell.id == id)?;
        let shell = self.background.remove(index);
        if self.background.is_empty() {
            // 最后一个 shell 走了，底栏指示器一起熄灭——没东西可点亮——它作为
            // 入口的管理条也随之下线：管理器看的是*运行中*的 shell，比它们
            // 活得更久的那一页只会是等人关的死胡同（docs/tools/background.md）。
            self.background_focus = false;
            self.panels.background_view = None;
        } else {
            self.repoint_after_exit(id, index);
        }
        Some(BgCompletion {
            id: shell.id,
            command: shell.command,
            description: shell.description,
            from_model: shell.from_model,
            origin: shell.origin,
            code,
            killed,
            output_tail: notice_tail(&shell.output),
            waiting: false,
        })
    }

    /// 一个 shell 退出、列表还剩别的 shell 时，修正视图与选中项。
    fn repoint_after_exit(&mut self, removed: &str, removed_at: usize) {
        let last = self.background.len() - 1;
        match &mut self.panels.background_view {
            Some(BackgroundView::Details { id: watched }) if watched == removed => {
                self.panels.background_view = Some(BackgroundView::List {
                    selected: removed_at.min(last),
                });
            }
            Some(BackgroundView::List { selected }) => {
                *selected = (*selected).min(last);
            }
            _ => {}
        }
    }

    /// 后台会话停下来问输入，但没人看见（注册表的 `BgEvent::Waiting`，
    /// `docs/tools/bash-tools.md`）：产出和完成记录一样，交给循环结算——为
    /// 模型贴上通知，并在下一个安全边界记录——同时 shell **留在**列表里，
    /// 继续运行。未知 id 返回 `None`。
    #[must_use]
    pub fn bg_waiting(&self, id: &str) -> Option<BgCompletion> {
        let shell = self.background_shell(id)?;
        Some(BgCompletion {
            id: shell.id.clone(),
            command: shell.command.clone(),
            description: shell.description.clone(),
            from_model: shell.from_model,
            origin: shell.origin.clone(),
            code: None,
            killed: false,
            output_tail: notice_tail(&shell.output),
            waiting: true,
        })
    }

    /// 把回合中途落地的完成记录先扣住，等模型来读——`seq` 是把它送过去的
    /// 板记编号（[`Held`]）。
    pub fn defer_bg_completion(&mut self, completion: BgCompletion, seq: Option<u64>) {
        self.roster.pending_bg.push_back(Held {
            seq,
            notice: completion,
        });
    }

    /// 取出编号 `seq` 的板记所载的保留完成记录——在跑的 agent 刚读到了它
    /// （`StreamEvent::NoticeDelivered`），就在此处结算。没有对应保留项时
    /// 返回 `None`。
    pub fn take_delivered_bg_completion(&mut self, seq: u64) -> Option<BgCompletion> {
        let index = self
            .roster
            .pending_bg
            .iter()
            .position(|held| held.seq == Some(seq))?;
        self.roster.pending_bg.remove(index).map(|held| held.notice)
    }

    /// 排空所有保留的完成记录（没有时为空）——即没人读过的那批：循环在每个
    /// 回合结束（`StreamDone`、`Error`、Esc 中断一视同仁）以及空闲到达时结算，
    /// 让它们随下一回合的上下文送出。见 `docs/tools/background.md`。
    pub fn take_pending_bg_completions(&mut self) -> Vec<Held<BgCompletion>> {
        self.roster.pending_bg.drain(..).collect()
    }

    /// 把一条完成的 [`BackgroundNotice`] 记进历史（和所有记录项一样盖时间
    /// 戳），并返回给循环提交到滚动区。这条通知正是重绘时重排、Ctrl+O 转录里
    /// 列出、并随派生上下文送给模型的东西。
    pub fn record_background_notice(&mut self, completion: &BgCompletion) -> BackgroundNotice {
        let notice = BackgroundNotice {
            description: completion.display_description().to_string(),
            id: completion.id.clone(),
            code: completion.code,
            killed: completion.killed,
            output_tail: completion.output_tail.clone(),
            origin: completion.origin_label(),
            waiting: completion.waiting,
            timestamp: self.now_stamp(),
        };
        self.conversation
            .history
            .push(HistoryItem::Background(notice.clone()));
        notice
    }

    /// Ctrl+B 能把当前命令挪到后台吗？当前端工具是**运行中的命令**时为真——
    /// 模型的 `bash` 调用（含 `tty`）、等会话的 `bash_session` 调用（等待结束，
    /// 会话继续跑——`docs/tools/interactive-shell.md`）、或 `!` shell 回合：
    /// 只有这些执行者会轮询注册表的后台请求——**或者**有一个前台 agent 组在
    /// 跑（它的等待循环轮询同一个开关，并把组里剩下的交出去，
    /// `docs/agents/agent-tool.md`）**或者**有 `agentoutput` 在等 agent（等待
    /// 结束，agent 继续跑——`docs/agents/agent-tools.md`）。见
    /// `docs/tools/background.md`。
    #[must_use]
    pub fn can_move_to_background(&self) -> bool {
        let group_runs_foreground = self
            .turn
            .agent_group
            .as_ref()
            .is_some_and(|group| !group.background);
        if group_runs_foreground {
            return true;
        }
        self.turn
            .tool_queue
            .front()
            .is_some_and(tool_can_go_background)
    }

    /// ↓ 该不该点亮底栏的 shell 指示器？只有输入区看起来空闲（空、不在 shell
    /// 模式、没有命令面板/文件条）且确实有 shell 在**跑**时才点亮：高亮落在
    /// 底栏 `{n} shell(s)` 那一段上，没有那一段就没什么可点亮，↓ 保持它原本的
    /// 历史召回/光标含义。管理器没有隐藏快捷键——不显示计数，就没有入口。
    pub(super) fn background_focusable(&self) -> bool {
        let clean_slate = self.editor.input.is_empty()
            && !self.shell_mode
            && self.command_menu.is_none()
            && self.overlays.file_search.is_none();
        clean_slate && !self.background.is_empty()
    }

    /// 在 shell 列表上打开 ↓ 管理条，同时收起所有共用输入区的东西（快捷键条；
    /// 选择器各自管自己的键，此刻不可能开着）——包括管理条要取代的底栏高亮。
    pub fn open_background_view(&mut self) {
        self.shortcuts_open = false;
        self.composer.backtrack = Backtrack::default();
        self.background_focus = false;
        self.panels.background_view = Some(BackgroundView::List { selected: 0 });
    }

    /// 底栏 shell 指示器点亮时的按键——这是 ↓ 在管理条打开*之前*的一步
    /// （Claude-Code 风格，`docs/tools/background.md`）。`Enter` 打开指示器
    /// 指向的管理器；`Esc`、`↑`、`Ctrl+C` 取消高亮；再按一次 `↓` 保持高亮
    /// （只有这一个指示器）。其它按键返回 `None`——高亮先清掉，按键继续干它
    /// 本来的事（codex 的“活动后复位”，`?` 条的规矩）。
    pub(super) fn on_key_background_focus(&mut self, key: KeyEvent) -> Option<Action> {
        if is_ctrl_char(&key, 'c') {
            self.background_focus = false;
            return Some(Action::None);
        }
        let plain_enter = key.code == KeyCode::Enter
            && !key
                .modifiers
                .intersects(KeyModifiers::ALT | KeyModifiers::SHIFT);
        if plain_enter {
            self.open_background_view();
            return Some(Action::None);
        }
        match key.code {
            // 第二次 ↓ 会越过后台指示器，落到 agent 花名册的选择上（若有——
            // `docs/agents/agent-tool.md`）：有上次选中的 agent 就落它那行，
            // 否则落 `● main`；没有花名册则保持高亮（反正只有一个指示器）。
            KeyCode::Down => {
                if self.agent_selectable() {
                    self.background_focus = false;
                    self.agent_selection = Some(self.agent_selection_start());
                }
                Some(Action::None)
            }
            KeyCode::Esc | KeyCode::Up => {
                self.background_focus = false;
                Some(Action::None)
            }
            _ => {
                self.background_focus = false;
                None
            }
        }
    }

    /// 关闭 ↓ 管理条；下次绘制输入区就回来。
    pub fn close_background_view(&mut self) {
        self.panels.background_view = None;
    }

    /// ↓ 后台管理器打开时的按键——它独占**所有**键（在
    /// [`on_key`](App::on_key) 顶部改道），与 `/model` 选择器一样。列表：↑/↓
    /// 到两端回绕，Enter 查看高亮 shell，`x` 停掉它，Esc/Ctrl+C 关闭。详情：
    /// ← 回列表，Esc/Enter/Space 关闭，`x` 停掉。见
    /// `docs/tools/background.md`。
    pub(super) fn on_key_background(&mut self, key: KeyEvent) -> Action {
        if is_ctrl_char(&key, 'c') {
            self.close_background_view();
            return Action::None;
        }
        let Some(view) = self.panels.background_view.as_ref() else {
            return Action::None;
        };
        match view {
            BackgroundView::List { selected } => {
                let selected = *selected;
                self.on_key_background_list(key, selected)
            }
            BackgroundView::Details { id } => {
                let id = id.clone();
                self.on_key_background_details(key, &id)
            }
        }
    }

    /// 管理条列表页的按键；`selected` 是当前高亮行。
    fn on_key_background_list(&mut self, key: KeyEvent, selected: usize) -> Action {
        let len = self.background.len();
        let mut selected = selected;
        match key.code {
            KeyCode::Up => selected = wrap_step(selected, len, -1),
            KeyCode::Down => selected = wrap_step(selected, len, 1),
            KeyCode::Enter => {
                if let Some(shell) = self.background.get(selected) {
                    let id = shell.id.clone();
                    self.panels.background_view = Some(BackgroundView::Details { id });
                }
                return Action::None;
            }
            KeyCode::Char('x') => {
                if let Some(shell) = self.background.get(selected) {
                    return Action::KillBackground(shell.id.clone());
                }
                return Action::None;
            }
            KeyCode::Esc => {
                self.close_background_view();
                return Action::None;
            }
            _ => return Action::None,
        }
        if let Some(BackgroundView::List { selected: at }) = self.panels.background_view.as_mut() {
            *at = selected;
        }
        Action::None
    }

    /// 管理条详情页的按键；`id` 是正在看的 shell。
    fn on_key_background_details(&mut self, key: KeyEvent, id: &str) -> Action {
        match key.code {
            KeyCode::Left => {
                let selected = self
                    .background
                    .iter()
                    .position(|shell| shell.id == id)
                    .unwrap_or(0);
                self.panels.background_view = Some(BackgroundView::List { selected });
            }
            KeyCode::Esc | KeyCode::Enter | KeyCode::Char(' ') => self.close_background_view(),
            KeyCode::Char('x') => return Action::KillBackground(id.to_string()),
            _ => {}
        }
        Action::None
    }
}

/// 前台工具是否属于“可以挪到后台”的那几类（见
/// [`can_move_to_background`](App::can_move_to_background)）。
fn tool_can_go_background(tool: &ToolCall) -> bool {
    if tool.status != ToolStatus::Running {
        return false;
    }
    tool.shell
        || matches!(
            tool.name.as_str(),
            "Bash"
                | zeroth_tools::BASH_SEND_DISPLAY
                | zeroth_tools::BASH_WAIT_DISPLAY
                | zeroth_tools::BASH_SESSION_TOOL_DISPLAY
                | zeroth_tools::AGENT_OUTPUT_DISPLAY
        )
}

/// Ctrl+`c`（带 CONTROL 修饰）。
fn is_ctrl_char(key: &KeyEvent, c: char) -> bool {
    key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char(c)
}
