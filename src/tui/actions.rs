//! 终端事件要求循环执行的操作。
//!
//! `App::on_key` 是纯函数：它更新 composer、移动选择、做决定——
//! 并返回一个描述它自己无法执行的 I/O 的 [`Action`]。本模块
//! 是另一半：[`Session::on_terminal_event`] 路由每次按键、
//! resize 和 bracketed paste，而 [`Session::on_action`] 是从
//! `Action` 到执行它的方法的 routing table。
//!
//! 大多数分支只有一行，因为工作位于拥有它的区域——
//! `turn`、`agent`、`background`、`permission`、`models`、`resume`、`view`。这
//! 正是重点：**添加功能意味着在那里添加一个方法，并在这里添加一行**，
//! 而不是编辑一个 900 行的 match。
//!
//! 留在这里的分支是没有其他归属的那些：退出、`/clear` 重置
//! （它有意一次触及每个子系统）、
//! `/copy` 的剪贴板写入、系统通知，以及 toast。
//!
//! 每次按键都以 [`Session::after_key`] 结束——调度帧、重新推导
//! `@` picker 的查询、删除按键丢弃的任何临时图像。

use ratatui::crossterm::event::{Event, KeyEventKind, MouseButton, MouseEvent, MouseEventKind};

use zeroth::app::{Action, CD_BUSY_NOTICE, COPY_OK_NOTICE, ToastKind, View};
use zeroth::checkpoint;
use zeroth::clipboard;
use zeroth::ui;

use super::turn::TurnInput;
use super::{Session, workers};

mod mouse;

/// 一个动作之后事件循环是否继续运行。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Flow {
    Continue,
    Quit,
}

/// 面向屏幕所有权的模式中，对会话窗口的一次滚动请求
/// （`Session::scroll_full`，`docs/ui/full-screen.md`）。
enum Scroll {
    PageUp,
    PageDown,
    Top,
    Bottom,
    Lines(isize),
}

impl Session<'_> {
    /// 处理一个终端事件：一次按键（经由 `App::on_key` 及其返回的
    /// action）、一次 resize，或一次 bracketed paste。其他任何事件——按键
    /// 释放、焦点、鼠标——都会被忽略。
    pub(crate) fn on_terminal_event(&mut self, event: Event) -> std::io::Result<Flow> {
        match event {
            Event::Key(key) if key.kind == KeyEventKind::Press => {
                let key = app_key(key);
                // 一次按键表示用户在场：等待中的问题的空闲
                // 计时会重新开始（docs/tools/ask.md）。
                self.conversation.note_user_activity();
                let action = self.conversation.app.on_key(key);
                // 如果一次发送掩蔽了已输入秘密的值，会说明——先处理，
                // 这样 action 自己的 toast（一次拒绝）才是
                // 最终显示的那个（docs/state/secrets.md）。
                self.toast_masked_secrets();
                let flow = self.on_action(action)?;
                if flow == Flow::Quit {
                    return Ok(Flow::Quit);
                }
                self.after_key(&key);
                Ok(Flow::Continue)
            }
            Event::Resize(width, height) => {
                self.on_resize(width, height)?;
                Ok(Flow::Continue)
            }
            // 真正的 bracketed paste（term::init 会启用它）。大段粘贴
            // 会折叠为 composer 中的 `[Pasted Content N chars]` 占位符，
            // 在发送时再展开——docs/input/paste.md。
            Event::Paste(pasted) => {
                self.conversation.note_user_activity();
                self.on_paste(&pasted);
                Ok(Flow::Continue)
            }
            // 鼠标属于面向屏幕所有权的模式（`docs/ui/full-screen.md`）：内联
            // viewport 从不捕获它，因此这些事件只有在某个帧拥有屏幕时
            // 才会到达。
            Event::Mouse(mouse) => {
                self.on_mouse(mouse)?;
                Ok(Flow::Continue)
            }
            _ => Ok(Flow::Continue),
        }
    }

    /// 执行 `Action` 要求的 I/O。每个 variant 一个分支；工作位于
    /// 拥有该功能的模块中（见模块文档）。
    fn on_action(&mut self, action: Action) -> std::io::Result<Flow> {
        if self.conversation.restore_pending.is_some()
            && matches!(
                action,
                Action::Clear
                    | Action::ConfirmBacktrack
                    | Action::ResumeSession(_)
                    | Action::Compact
                    | Action::Quit
            )
        {
            self.toast(zeroth::i18n::tui::wait_for_restore(), ToastKind::Info);
            return Ok(Flow::Continue);
        }
        match action {
            Action::None => {}
            Action::Quit => {
                // 如果某个 overlay（Ctrl+O transcript 或 /resume picker）还开着，
                // 在循环退出前先回到主屏幕，这样 restore() 会落在
                // 聊天界面上。overlay 显示期间可能有回合已经结束——它的
                // scrollback 提交已排队（invariant 4）——所以像普通 Ctrl+O
                // 返回那样刷新它们并重绘内联视图；否则
                // restore() 会落在过期的实时状态条
                // （"Working… (… tokens)"）上，而不是已提交的
                // "Done for Ns" 摘要。
                if self.conversation.app.nav.view != View::Conversation {
                    self.screen.exit_overlay()?;
                    self.overlay_return_repaint()?;
                }
                // `/login` 设备流程的 worker 会在 poll 上停驻数分钟；
                // 取消它，这样进程才能真正退出（`docs/providers/copilot.md`）。
                self.conversation.cancel_device_login();
                return Ok(Flow::Quit);
            }
            Action::Submit(text) => {
                // 排空提交时暂存的 Ctrl+V 附加图像
                // （docs/input/image-paste.md），以便在回合的已输入
                // image 通道上发送它们。
                let images = self.conversation.app.take_submission_images();
                self.start_turn(TurnInput {
                    texts: vec![text],
                    images,
                });
            }
            Action::PasteImage => {
                // Ctrl+V：剪贴板 I/O 发生在边界（on_key
                // 保持纯净），但它在 worker 线程上，而非这里——大截图的读取 +
                // 解码 + PNG 编码耗时足够长，若内联执行
                // 会冻结状态动画并吞掉按键。
                // 结果到达 image 通道，由它附加
                // 图像或提交红色通知。
                workers::spawn_image_paste(
                    self.conversation.paste_dir.clone(),
                    self.conversation.worker_tx.clone(),
                );
            }
            Action::RunShell(command) => {
                // 空闲 composer 中的 `!command`：先回显，然后在本地
                // 作为回合运行（docs/input/shell-command.md）。复用流式回复
                // 通道 + inflight 句柄，因此状态条、Esc 中断
                // 和 resize 重绘都像 AI 回合一样工作。
                self.run_shell(command);
            }
            // 回合中途按 Enter：把草稿交给已在运行的回合
            // （docs/input/queue.md）。`App` 已把它停放在 `steered` 中供状态条使用；
            // 在这里推入它，才会把它放到后端面前，后端会在下一个轮次
            // 边界取走它，并以
            // `StreamEvent::Steered` 回答。
            Action::Steer(text) => self.conversation.steer.push(&text),
            // Alt+Up 越过空的后续队列，触达已交给运行中回合的消息：
            // 只有共享队列知道该回合是否已读取其中一条，所以由它回答。
            // 仍在等待 → 回到 composer。已读取 → 没有可编辑的内容；
            // 回退逻辑发现队列为空（这就是本分支运行的原因），
            // 于是什么也不做，这是诚实的结果。
            Action::ReclaimSteered => match self.conversation.steer.take_last() {
                Some(text) => self.conversation.app.recall_steered(&text),
                None => self.conversation.app.recall_last_queued(),
            },
            // agent 会话视图内同样的拉回操作，作用于该
            // agent 自己的循环（docs/input/queue.md）。没有 `recall_last_queued`
            // 回退：按键分支已经尝试过该 agent 的后续队列，
            // 绝不能从这里触达主会话的积压。
            Action::ReclaimAgentChat { id } => {
                if let Some(text) = self.conversation.models.backend().reclaim_agent_input(&id) {
                    self.conversation.app.recall_agent_chat(&id, &text);
                }
            }
            Action::Interrupt => self.interrupt_turn()?,
            Action::Compact => {
                // /compact（docs/architecture/compact.md）：运行 codex 的摘要回合——
                // 整个当前上下文加上固定的交接 prompt——回复被转入
                // compact buffer（绝不渲染）；`finish_compact` 在 StreamDone 时附加
                // 标记，推导逻辑从此以后压缩 model 的上下文。该回合
                // 使用普通的 `inflight` 槽位，因此 Esc、/clear 和 quit 会像
                // 对待其他回合一样回收它。
                self.start_compact_turn(/*auto=*/ false);
            }
            Action::Clear => self.clear_conversation()?,
            Action::ChangeDirectory(path) => self.change_directory(&path),
            Action::Remember(scope, fact) => self.remember(scope, &fact),
            Action::Loop(cmd) => self.handle_loop_command(cmd),
            Action::Goal(cmd) => self.handle_goal_command(cmd),
            Action::KillBackground(id) => self.conversation.kill_background(&id),
            Action::MoveToBackground => self.conversation.move_to_background(),
            Action::ScrollPageUp => self.scroll_full(Scroll::PageUp),
            Action::ScrollPageDown => self.scroll_full(Scroll::PageDown),
            Action::ScrollTop => self.scroll_full(Scroll::Top),
            Action::ScrollBottom => self.scroll_full(Scroll::Bottom),
            Action::StopAgent(id) => self.stop_agent(&id)?,
            Action::ViewAgent(_) => self.enter_agent_view()?,
            Action::LeaveAgentView => self.leave_agent_view()?,
            Action::AgentChat { id, text } => self.agent_chat(&id, &text),
            Action::ToggleToolView => self.toggle_tool_view()?,
            Action::OpenDiffReview => self.conversation.open_diff_review(),
            Action::RefreshDiffReview => self.load_diff_review(),
            Action::CloseDiffReview => self.close_diff_review()?,
            Action::ToggleContextDebug => self.toggle_context_debug()?,
            Action::ConfirmBacktrack => self.confirm_backtrack()?,
            Action::OpenResumePicker => self.open_resume_picker()?,
            Action::CloseResumePicker => self.close_resume_picker()?,
            Action::ResumeSession(path) => self.resume_session(path)?,
            Action::ResolvePermission { request, decision } => {
                self.resolve_permission(&request, decision);
            }
            Action::ResolveAsk { id, decision } => {
                // 在 ask gate 上发布用户的答案（或拒绝/聊天），
                // 唤醒停驻在它上面的工具线程——模态框已经
                // 关闭，composer 草稿也已恢复（docs/tools/ask.md）。
                self.conversation.ask.resolve(&id, decision);
                self.frame.schedule_frame();
            }
            Action::SetPermissionMode(mode) => self.set_permission_mode(mode),
            Action::OpenModelPicker => self.open_model_picker(),
            Action::CloseModelPicker => self.conversation.close_model_picker(),
            Action::SelectModel {
                provider,
                id,
                reasoning,
                vision,
                context,
                max_output,
                service_tiers,
            } => self.select_model(
                &provider,
                &id,
                reasoning,
                vision,
                context,
                max_output,
                service_tiers,
            ),
            Action::SetThinking(mode) => self.set_thinking(mode),
            Action::SetSpeed(tier) => self.set_speed(tier),
            Action::OpenKeyOnboarding => self.open_key_onboarding(),
            Action::OpenLogout => self.open_logout(),
            Action::LogoutProvider(provider) => self.logout_provider(&provider)?,
            Action::CloseKeyOnboarding => {
                // Esc/Ctrl+C 关闭了流程。它已经*越过*的设备登录
                // 会改为回答 Action::CancelDeviceLogin，所以这里
                // 没有需要回收的内容；该区域会在下一次绘制时折叠回
                // composer。
            }
            Action::SaveApiKey {
                provider,
                env_var,
                key,
            } => self.save_api_key(&provider, &env_var, &key),
            Action::TestLocalServer { provider, test } => self.test_local_server(&provider, test),
            // 连接测试运行期间按 Esc（或 Ctrl+C）：页面已经
            // 停止等待；worker 的答案绝不能到达。
            Action::CancelServerTest => self.conversation.cancel_device_login(),
            Action::OpenSettings => self.open_settings(),
            Action::CloseSettings => {
                // Esc/Ctrl+C 关闭了菜单：没有需要回收的内容；该区域
                // 会在下一次绘制时折叠回 composer。
            }
            Action::SettingChanged(key) => self.apply_setting(key)?,
            Action::OpenSpinnerPicker => {
                // 纯粹的打开已经发生（catalog 是 const）；
                // after_key 会调度帧，而打开的 picker 自己的
                // 动画重新武装会让其预览持续转动（docs/ui/spinner.md）。
            }
            Action::CloseSpinnerPicker => {
                // Esc/Ctrl+C 关闭了 picker：没有需要回收的内容；
                // 该区域会在下一次绘制时折叠回 composer。
            }
            Action::SelectSpinner(spinner) => self.select_spinner(spinner),
            Action::OpenThemePicker => {
                // 纯粹的打开已经发生（catalog 是 const）；
                // after_key 会调度帧（docs/ui/theme.md）。
            }
            Action::CloseThemePicker => {
                // Esc/Ctrl+C 关闭了 picker：没有需要回收的内容；
                // 该区域会在下一次绘制时折叠回 composer。
            }
            Action::SelectTheme(theme) => self.select_theme(theme)?,
            Action::OpenDonatePicker => {
                // 纯粹的打开已经发生（catalog 是 const——
                // 没有要抓取或注入的内容）；after_key 会调度帧
                // （docs/ui/donate.md）。
            }
            Action::CloseDonatePicker => {
                // Esc/Ctrl+C 关闭了页面：没有需要回收的内容；该区域
                // 会在下一次绘制时折叠回 composer。
            }
            Action::CopyDonationAddress(address) => self.copy_donation_address(address),
            // 纯粹的打开已经发生；边界会重新加载文件，
            // 以便另一个会话保存的秘密也能列出（docs/state/secrets.md）。
            Action::OpenSecretsPage => self.open_secrets_page(),
            Action::CloseSecretsPage => {
                // Esc/Ctrl+C 关闭了页面——连同其草稿；该
                // 区域会在下一次绘制时折叠回 composer。
            }
            Action::SaveSecret(draft) => self.save_secret(&draft),
            Action::DeleteSecret(name) => self.delete_secret(&name),
            Action::CopySecretPlaceholder(name) => self.copy_secret_placeholder(&name),
            // 纯粹的打开已经统计了窗口；边界会在首帧之前
            // 把后端的工具集交给它
            // （docs/architecture/context-usage.md）。
            Action::OpenContextUsage => self.conversation.sync_context_usage(),
            Action::CloseContextUsage => {
                // Esc/Ctrl+C 关闭了页面：没有需要回收的内容；该区域
                // 会在下一次绘制时折叠回 composer。
            }
            Action::OpenExportPicker => {
                // 纯粹的打开已经发生（这些行是 const——
                // 没有要抓取或注入的内容）；after_key 会调度帧
                // （docs/ui/export.md）。
            }
            Action::CloseExportPicker => {
                // Esc/Ctrl+C 关闭了页面：没有需要回收的内容；该区域
                // 会在下一次绘制时折叠回 composer。
            }
            Action::Export(target) => self.export_conversation(target),
            Action::OpenHooksMenu => self.open_hooks_menu(),
            Action::OpenSkillsMenu => self.open_skills_menu(),
            Action::CloseSkillsMenu => {
                // Esc/Ctrl+C 关闭了菜单：没有需要回收的内容；该区域
                // 会在下一次绘制时折叠回 composer。
            }
            Action::SkillToggled { name, enabled } => self.apply_skill_toggle(&name, enabled),
            Action::CloseHooksMenu => {
                // Esc/Ctrl+C 关闭了浏览器：没有需要回收的内容；
                // 该区域会在下一次绘制时折叠回 composer。
            }
            Action::ReviewAnswered(answer) => self.apply_review_answer(answer),
            Action::SetHookTrust {
                source,
                identity,
                trusted,
            } => self.set_hook_trust(&source, identity, trusted),
            Action::Notice(text) => {
                // 一次性系统通知（空 `!` shell 的提示）。辅助方法
                // 会先完成任何进行中的回复片段（与工具调用相同的
                // 排序技巧），这样通知在 scrollback 和历史中
                // 都排在其后。
                self.commit_system_notice(&text);
            }
            Action::Toast(text) => {
                // slash command 的临时信息 toast——一种软拒绝
                // （回合中途运行 /resume、/compact），会在框体上方自行清除，
                // 而不会落入 scrollback。见 docs/ui/toast.md。
                self.toast(text, ToastKind::Info);
            }
            Action::Copy(text) => self.copy_to_clipboard(&text),
        }
        Ok(Flow::Continue)
    }

    /// 每次已处理按键都应完成的簿记：调度其重绘，若当前 `@token`
    /// 发生变化则启动一次文件搜索，并删除按键丢弃的任何附件的
    /// 临时 PNG（原子占位符删除、Ctrl+C 清空、
    /// `/clear` 的队列）——纯核心记录丢弃，文件 I/O
    /// 位于这里（`docs/input/image-paste.md`）。
    fn after_key(&mut self, key: &zeroth_model::input::KeyEvent) {
        self.schedule_for_key(key);
        self.conversation.dispatch_file_search();
        for path in self.conversation.app.take_discarded_images() {
            let _ = std::fs::remove_file(path);
        }
    }

    /// `/copy`：在边界处执行剪贴板 I/O（`run_selected_command`
    /// 保持纯净）。纯核心已经决定*复制什么*——而且，在
    /// 没有可复制内容时，用自己的信息 toast 回答，而不是走到
    /// 这里。结果以临时 toast 呈现，而不是 scrollback 项目。
    /// 见 `docs/ui/copy.md` / `docs/ui/toast.md`。
    fn copy_to_clipboard(&mut self, text: &str) {
        match clipboard::copy_to_clipboard(text) {
            Ok(lease) => {
                // 在应用生命周期内保持原生选择存活
                // （Linux）；在 OSC 52 下为 None。
                self.clipboard_lease = lease;
                self.toast(COPY_OK_NOTICE, ToastKind::Info);
            }
            Err(reason) => self.toast(zeroth::i18n::tui::copy_failed(&reason), ToastKind::Error),
        }
    }

    /// 移动面向屏幕所有权的模式中的会话窗口。内联 viewport 中
    /// 无事可做（它的历史就是终端 scrollback），在首帧测量
    /// 已绘制尾部之前也无事可做。
    fn scroll_full(&mut self, scroll: Scroll) {
        if !self.screen.accepts_pointer() || self.view.full_len == 0 {
            return;
        }
        let conv = self.view.full_conv_h;
        let max_top = self.view.full_len.saturating_sub(conv);
        let current = self.full_top_now();
        let page = conv.saturating_sub(2).max(1) as isize;
        let target = match scroll {
            Scroll::PageUp => current as isize - page,
            Scroll::PageDown => current as isize + page,
            Scroll::Top => 0,
            Scroll::Bottom => max_top as isize,
            Scroll::Lines(lines) => current as isize + lines,
        };
        let target = target.clamp(0, max_top as isize) as usize;
        // 到达底部会恢复 follow-tail；其上的任何位置都会把
        // 视图锚定到该行，因此新输出不会移动它。
        self.view.full_top = ui::scroll_anchor(target, self.view.full_len, conv);
        self.view.full_auto_anchor = false;
        if self.view.full_top.is_none() {
            self.view.full_paused_turn = self.view.full_prompts.last().map(|p| p.start);
        }
        self.view.full_hover = None;
        self.frame.schedule_frame();
    }

    /// 生成中途按 Esc（codex 风格）：停止后端，但绝不在
    /// 循环上 join 它。真实后端可能停驻在阻塞式网络读取中（首个 token
    /// 之前的停顿）长达一个 op-timeout，之后才会观察到
    /// 取消；在那里 join() 会把整个 UI——spinner、计时器、composer——
    /// 冻结那么久（interrupt-lag bug）。取而代之，
    /// [`super::conversation::Conversation::abandon_inflight`] 取消并分离线程，换入
    /// 全新的回复通道，因此它仍发出的任何过期事件（最后一个 chunk，或
    /// 原本会卡住幻影运行工具的 ToolStart）都会落到
    /// 已丢弃的 receiver 上，无法到达下一回合。见 `docs/input/interrupt.md`。
    fn interrupt_turn(&mut self) -> std::io::Result<()> {
        self.interrupt_turn_impl(true)
    }

    /// Logout 会停止工作，但不会自动提交排队的后续消息。
    pub(crate) fn interrupt_for_logout(&mut self) -> std::io::Result<()> {
        self.interrupt_turn_impl(false)
    }

    fn interrupt_turn_impl(&mut self, dispatch: bool) -> std::io::Result<()> {
        // 回合的时钟，在 `abandon_inflight` 停止它之前读取：被保留的
        // 回合的回执会说明该回合运行了多久（docs/input/interrupt.md）。
        let elapsed = self
            .conversation
            .clocks
            .turn_start
            .map_or(0, |start| start.elapsed().as_secs());
        // 运行中命令自己的时钟，现在读取而不是在上一次
        // 绘制时：中断所解析的调用会记录它运行了多久
        // （docs/state/rollout-records.md）。
        self.conversation.app.set_command_elapsed(
            self.conversation
                .clocks
                .command_start
                .map(|start| start.elapsed()),
        );
        // 中途被捕获的 thinking 阶段会先落定，这样其
        // `Thought for …` 单元格位于中断保留的所有内容之前。
        // 记录它也正是本次成为 *Kept* 中断的原因：真实工作已经
        // 流式输出，而 codex 从不收回已流式输出的内容。若没有
        // thinking（或显示关闭）则为 no-op，撤销路径
        // 不受影响。它也会在 `abandon_inflight` 之前运行，后者
        // 会连同其他时钟一起停止 thinking 时钟：若在其后落定，该单元格会读作
        // `Thought for 0s`，无论 model 思考了多久
        // （docs/ui/thinking-stream.md）。
        self.settle_reasoning();
        // 打开的 read/search 组会以其持有的内容关闭——包括
        // 刚落定的 thinking——位于中断残留之上
        // （docs/ui/tool-groups.md）。
        let committing = self.commits_allowed();
        self.close_tool_group(committing, self.screen.screen().width);
        self.conversation.abandon_inflight();
        // 中断会连带关闭实时前台 agent 组，而
        // 其中一个成员可能正是屏幕上的对话——`Error` 分支的规则
        // （`docs/agents/agent-view-streaming.md`）。没有打开 agent 视图时为 no-op，
        // 这是常见情况：在 agent 视图内按 Esc 会改为离开该视图。
        let width = self.screen.screen().width;
        let owed = self.begin_turn_agent_settle(width);
        // 中断只会在会话视图中出现（overlay 中的 Esc 会改为返回），
        // 所以这里不会触及备用屏幕。
        let interrupted = self.conversation.app.interrupt_turn(elapsed);
        self.finish_turn_agent_settle(owed, width);
        match interrupted {
            Some(zeroth::app::InterruptedTurn::Undone) => {
                // 没有流式输出，也没有排队内容：提交被
                // 撤销——interrupt_turn 把消息放回 composer，
                // 并从历史中删除它。重绘不含它的 scrollback（从
                // 截断后的历史执行 purge 重建，类似 /clear——它
                // 会重置 `render` 自身）。没有通知，也没有队列刷新——
                // 空队列是撤销的前提——但回合期间暂存的 background
                // 完成项仍会落定
                // （docs/tools/background.md）。
                self.repaint_conversation()?;
                if dispatch {
                    self.dispatch_after_turn();
                }
            }
            Some(zeroth::app::InterruptedTurn::Kept {
                partial,
                tools,
                notice,
                agents,
                summary,
            }) => {
                // 有内容流式输出——保留它，提交通知（对于 `!`
                // shell 回合为 None，其 `⎿ Interrupted by user` 单元格已经说明了
                // ——req 2）。被解析为中断的实时 agent 组：停止其
                // subagent 线程（被放弃的后端自身的 kill 扫描可能
                // 仍停驻在网络读取中），并提交其红色树单元格
                // （docs/agents/agent-tool.md）。`commit_turn_failure` 的
                // `render.finish(partial)` 需要已提交行缓存保持完整
                // （它只刷新尚未提交的尾部），因此在它之后重置 `render`，
                // 绝不能在之前。
                if let Some(group) = &agents {
                    for entry in &group.agents {
                        let _ = self.conversation.agent_registry.kill(&entry.id);
                        self.conversation.agent_clocks.remove(&entry.id);
                    }
                }
                self.commit_turn_failure(partial, &tools, agents, notice);
                self.view.render.reset();
                // 回执在通知下方关闭回合：没有回合读取的 background
                // 完成项会先在其上方落定——`StreamDone` 顺序——
                // 随后下面的 `dispatch_after_turn` 自身的落定
                // 就找不到剩余内容（docs/input/interrupt.md）。
                self.settle_bg_completions();
                if let Some(summary) = summary {
                    self.commit_turn_summary(summary);
                }
                // 用户中断是为了立即发送排队的后续消息
                // （他们的规格；codex 的 submit-pending-steers-after-interrupt）。
                // 队首条目——第一个队列——现在发出（发送给 model 的文本批次，
                // 或在本地运行的 `!` 命令）；之后的批次会在接下来的
                // 回合结束时迭代。暂存的 background 完成项会先落定，
                // 如同每个回合结束（docs/tools/background.md）。
                if dispatch {
                    self.dispatch_after_turn();
                }
            }
            None => self.view.render.reset(),
        }
        Ok(())
    }

    /// `/clear`：应用状态已被清空（历史、流式缓冲、
    /// 运行中的工具、状态、排队积压）。回合中途它也是一次**杀死**——
    /// 用户要的是全新白板，而不是完成的回合——所以停止后端并
    /// 将其与空白屏幕隔离，然后清除所有比一个回合存活更久的
    /// 子系统，并从零重建屏幕。
    fn clear_conversation(&mut self) -> std::io::Result<()> {
        // `abandon_inflight` 取消并分离后端，交回一个
        // 全新通道（绝不在循环上 join()——interrupt-lag 冻结）：
        // 濒死线程仍发出的任何过期 chunk 或 ToolStart 都会落到
        // 已丢弃的 receiver 上，因此无法重新填充已清空的状态。见
        // docs/input/interrupt.md。
        self.conversation.abandon_inflight();
        self.view.render.reset();
        // ……以及被清除的对话为请求保留编码的图像
        // （`docs/architecture/memory.md`）：现在没有任何东西会重发它们。
        zeroth::images::clear_attachments();
        // 全新白板也会杀死后台 shell（clear_conversation
        // 已经忘记它们，所以它们的 Exited 事件找不到对象，也无须
        // 通知——docs/tools/background.md）。为已清除对话发布的备注
        // 也随之丢弃，否则下一次回合结束会就它们启动一个
        // 幻影后续回合。
        self.conversation.registry.kill_all();
        self.conversation.registry.clear_notices();
        // ……以及回合中途队列：`App::clear_conversation` 丢弃了这些行，
        // 所以濒死后端即将排空的句柄也必须消失，否则
        // 下一回合开始时就会读到刚被清除的对话中的
        // 消息（docs/input/queue.md）。
        let _ = self.conversation.steer.take();
        // ……以及 subagent（docs/agents/agent-tool.md）：被清除的名单会丢弃它们
        // 迟到的事件，registry 也会忘记它们——知道它们 id 的对话
        // 已消失，所以任何东西都不得列出或恢复它们
        // （docs/agents/agent-tools.md）。
        self.conversation.agent_registry.clear();
        self.conversation.agent_clocks.clear();
        self.conversation.agent_expiry.clear();
        self.view.full_reading.clear();
        self.view.full_tail = None;
        self.view.full_top = None;
        self.view.full_auto_anchor = false;
        self.view.full_paused_turn = None;
        self.view.full_expanded.clear();
        self.view.full_anchor = None;
        self.view.full_select = None;
        self.view.full_press = None;
        self.view.full_hover = None;
        self.view.full_bar_drag = None;
        // ……以及 permission gate：`clear_conversation` 丢弃了提示，
        // 被取消的线程会自行回收，所以没有未认领的决策会残留
        // 到下一回合（docs/state/permissions.md）。ask gate 的板子
        // 也同样处理（docs/tools/ask.md）。
        self.conversation.permissions.clear();
        self.conversation.ask.clear();
        self.conversation.loop_deadline = None;
        self.conversation.loop_prompt = None;
        self.conversation.watch_deadline = None;
        // ……以及任务列表：`clear_conversation` 清除了 App 的快照；
        // 共享 registry 随后跟进，使 model 下一次 `tasklist`
        // 保持一致（docs/tools/task-tools.md）。
        self.conversation.sync_task_registry();
        // hooks 的会话边界（docs/tools/hooks.md），Claude Code
        // 对其 /clear 的配对：现在触发 SessionEnd(clear)——在 recorder
        // 继续之前，以便命名结束的对话，且有界，因此
        // /clear 不会挂起——并在新对话获得 id 后于后台触发
        // SessionStart(clear)。
        self.conversation.models.end_conversation("clear");
        // 被清除的对话会启动全新的会话文件（codex 的 /new）；
        // 旧文件保留其原有内容（docs/state/resume.md）。用当前树的
        // 原始快照重新播种 checkpoint 链，以便新会话中的 backtrack
        // 能恢复其起点（docs/state/checkpoint.md）。
        self.conversation.recorder.start_new();
        // 仍在运行的快照描述的是刚被清除的对话。
        self.conversation.invalidate_checkpoints();
        self.conversation.models.begin_conversation("clear");
        if let Some(commit) = self.conversation.checkpoints.snapshot("session start") {
            self.conversation
                .recorder
                .record_checkpoint(checkpoint::Checkpoint { after: 0, commit });
        }
        // 首先清除 scrollback 并清屏（codex 的 /clear），而不只是空白化
        // 可见屏幕——旧对话也必须从 scrollback 中消失，
        // 这样向上滚动时什么也看不到。
        self.repaint_conversation()
    }

    /// `/cd <path>`——移动 **tools** 运行所在的目录
    /// （`docs/state/change-directory.md`）。对话、其 model、其
    /// permissions、其 checkpoints、其 rollout 以及启动时发现的
    /// skills/agents 都仍以启动目录为键；移动的是工作发生的位置：
    /// `bash`、`read`/`write`/`edit`、`!` shell、footer 的
    /// 路径，以及据此解析的 `file://` 链接。
    ///
    /// 不是现有目录的路径会显示红色 toast，且不改变任何东西——
    /// 与回合中途的 `/resume` 相同的软拒绝形态。回合中途
    /// 会直接拒绝移动：运行中回合的工具由后端线程按自己的
    /// 调度解析，一半回合在一个目录、另一半在另一个目录，
    /// 从来不是用户的意图。
    fn change_directory(&mut self, given: &str) {
        // `App` 在返回 action 前会拒绝回合中途的操作；这是
        // 针对跳过按键路径的调用方的双保险。
        if self.conversation.app.turn_active() {
            self.toast(CD_BUSY_NOTICE, ToastKind::Error);
            return;
        }
        let home = zeroth_model::paths::home_dir();
        let target = self.conversation.work_dir.resolve(given, home.as_deref());
        // 通过文件系统规范化：`..`、符号链接和尾部
        // 斜杠都必须落到一个真实目录，否则显示和
        // 工具会对它们所在的位置产生分歧。
        let resolved = match target.canonicalize() {
            Ok(path) if path.is_dir() => path,
            Ok(_) => {
                self.toast(
                    zeroth::i18n::tui::not_a_directory(&target.display().to_string()),
                    ToastKind::Error,
                );
                return;
            }
            Err(err) => {
                self.toast(
                    zeroth::i18n::tui::cannot_move_to(
                        &target.display().to_string(),
                        &err.to_string(),
                    ),
                    ToastKind::Error,
                );
                return;
            }
        };
        self.conversation.work_dir.set(resolved.clone());
        zeroth::images::set_work_dir(Some(resolved.clone()));
        // model 读取的环境块会命名 cwd，而它在启动时
        // 就已组合：在这里重新组合（并重建后端），
        // 使下一个请求就说明工具现在运行的位置，而不只是
        // footer（`docs/state/change-directory.md` *Cache*）。
        self.conversation.models.set_working_dir(&resolved);
        let prompt = self.conversation.models.backend().system_prompt();
        self.conversation.app.set_system_prompt(prompt);
        self.conversation.sync_agent_view_context();
        // 移动会改变适用的项目记忆
        // （docs/state/agent-memory.md）：`repo/src` 和 `repo` 读取同一个文件，
        // `~/scratch` 只读取用户级那个。现在就重新读取，这样 Ctrl+D 会在
        // 下一回合无论如何刷新它之前显示新作用域。
        self.conversation
            .app
            .set_memory(super::config::load_memory_on_demand(&resolved));
        let display = ui::display_cwd(&resolved, home.as_deref());
        self.conversation.work_dir_display = display.clone();
        // footer 的路径以及对话绘制的每个 `file://` 链接
        // 从下一帧起都按新目录解析。banner
        // 和侧边栏保留项目的路径（它们命名的是会话，而非
        // 其工具）；只有 footer 跟随移动。
        self.conversation.app.set_working_dir(display.clone());
        let (git_branch, git_dirty) = super::host::git_status(&resolved);
        self.conversation.app.set_git_status(git_branch, git_dirty);
        self.conversation
            .app
            .set_path_display(zeroth::app::PathDisplay::new(resolved.clone(), home));
        self.view
            .render
            .set_paths(Some(self.conversation.app.path_display().clone()));
        self.view
            .agent_render
            .set_paths(Some(self.conversation.app.path_display().clone()));
        self.view.full_tail = None;
        self.view.full_tail_dirty = true;
        // prompt cache 按进程而非按目录为键，所以
        // 移动不会损失 cache 命中——对话不受影响
        // （`docs/state/change-directory.md` *Cache*）。
        self.toast(
            zeroth::i18n::tui::working_directory(&display),
            ToastKind::Info,
        );
        self.frame.schedule_frame();
    }

    /// `/remember [--global] <fact>`——在边界处把事实追加到 agent 记忆
    /// （`tui::config::remember`），然后重新加载该节，以便下一
    /// 回合就携带它。尽力而为：写入失败只会显示红色 toast，
    /// 别无其他。见 `docs/state/agent-memory.md`。
    fn remember(&mut self, scope: Option<zeroth::agent_memory::Scope>, fact: &str) {
        let cwd = self.conversation.work_dir.path();
        match super::config::remember(&cwd, scope, fact) {
            Ok((path, note)) => {
                let home = zeroth_model::paths::home_dir();
                let shown = ui::display_cwd(&path, home.as_deref());
                self.toast(zeroth::i18n::tui::remembered_in(&shown), ToastKind::Info);
                if let Some(note) = note {
                    self.toast(note, ToastKind::Info);
                }
                // 现在就重新读取，这样 Ctrl+D 和下一回合的 token 估算
                // 已经计入它（`App::set_memory`，启动/回合开始
                // 刷新的孪生）。
                self.conversation
                    .app
                    .set_memory(super::config::load_memory_on_demand(&cwd));
                self.frame.schedule_frame();
            }
            Err(reason) => self.toast(reason, ToastKind::Error),
        }
    }

    /// 终端 resize。任何尺寸变化都从历史重绘（codex
    /// 每次 resize 都从源头重绘）：宽度变化会让折行过期，
    /// 而高度变化会让屏幕内容离开被跟踪的
    /// viewport 行——在过期的行上重绘会留下幻影输入框。
    /// 先清除 scrollback 并清屏（codex 的 resize 重放），
    /// 从历史重建整个对话——否则原地覆盖会把模拟器自身
    /// 重排后的旧内容副本留在
    /// 屏幕上，重复 TUI 文本。只有内联视图会重排；overlay
    /// 只按新尺寸重绘（重排会写入备用屏幕）。
    fn on_resize(&mut self, width: u16, height: u16) -> std::io::Result<()> {
        let size_changed = self.screen.resized(width, height);
        if size_changed && self.conversation.app.nav.view == View::Conversation {
            self.view.full_tab_press = None;
            // 打开的权限提示下方发生 resize 时，会随这次
            // purge 重新安置；重排自身会记录它（`term.take_modal_scrolled`），
            // 因此提示关闭时也会 purge 重建，而不是让框体搁浅
            // （docs/state/permissions.md）。
            self.repaint_active_view()?;
        } else if size_changed {
            // 在 overlay 下内联视图无法重排（那会写入
            // 备用屏幕）——记住在返回时执行 purge 重建，而不是
            // 通常的原地覆盖。overlay 下方打开的提示会由
            // 返回时的重排重新安置，届时会记录它
            // （`term.take_modal_scrolled`）。
            self.overlay_resized = true;
        }
        self.burst.reset();
        self.frame.schedule_frame();
        Ok(())
    }

    /// bracketed paste，路由到用户正在查看的字段。`/login`
    /// 流程接受粘贴（API key 总是粘贴的），`/model`
    /// 过滤器也接受（model id 从 provider 仪表板复制远比
    /// 手动输入常见），所以两者都路由到各自的处理器，粘贴
    /// 绝不会到达下面的 composer 草稿。`/resume` picker 的
    /// 输入即搜索也接受粘贴（codex 会把它们规范化为查询）；
    /// 只有 overlay 会忽略它们，就像在那里打字一样。
    fn on_paste(&mut self, pasted: &str) {
        match self.conversation.app.nav.view {
            // ask 模态框拥有每个按键，因此也拥有粘贴：实时
            // 输入字段接收它们（超过阈值时折叠为
            // 占位符），选项页则吞掉它们（docs/tools/ask.md）。
            View::Conversation if self.conversation.app.ask().is_some() => {
                self.conversation.app.paste_into_ask(pasted);
            }
            View::Conversation if self.conversation.app.overlays.key_onboarding.is_some() => {
                self.conversation.app.paste_into_key_onboarding(pasted);
            }
            View::Conversation if self.conversation.app.overlays.model_picker.is_some() => {
                self.conversation.app.paste_into_model_filter(pasted);
            }
            // `/settings` 菜单也有搜索框，但没有人会粘贴
            // 设置名——吞掉它，而不是让它到达
            // 下面的 composer 草稿（docs/state/settings.md）。
            View::Conversation if self.conversation.app.menus.settings_picker.is_some() => {}
            // ……spinner 样式也不会（docs/ui/spinner.md）。
            View::Conversation if self.conversation.app.menus.spinner_picker.is_some() => {}
            // ……theme 名称也不会（docs/ui/theme.md）……
            View::Conversation if self.conversation.app.menus.theme_picker.is_some() => {}
            // ……而只读的 `/donate` 页面根本没有字段
            // （docs/ui/donate.md）……
            View::Conversation if self.conversation.app.menus.donate_picker.is_some() => {}
            // ……它的兄弟页面 `/export` 也没有（docs/ui/export.md）……
            View::Conversation if self.conversation.app.menus.export_picker.is_some() => {}
            // ……`/context` 页面也没有（docs/architecture/context-usage.md）。
            View::Conversation if self.conversation.app.menus.context_usage.is_some() => {}
            // `/secrets` 表单接受粘贴——凭据被粘贴的次数远多于
            // 手动输入——粘贴进入其聚焦字段，绝不会进入
            // 下面的 composer 草稿（docs/state/secrets.md）。
            View::Conversation if self.conversation.app.secrets_page.is_some() => {
                self.conversation.app.on_paste(pasted);
            }
            View::Conversation => {
                self.conversation.app.on_paste(pasted);
                // 粘贴可能已改变当前 `@token`。
                self.conversation.dispatch_file_search();
            }
            View::ResumePicker => self.conversation.app.paste_into_resume_search(pasted),
            View::DiffReview => self.conversation.app.paste_into_diff_search(pasted),
            View::ToolOutput | View::ContextDebug => {}
        }
        self.burst.reset();
        self.frame.schedule_frame();
    }

    /// Esc-Esc backtrack 已确认：历史已经截断到选中的
    /// 消息，composer 也已预填。在返回内联视图之前，把代码重置到
    /// 该时间点的 checkpoint（`docs/state/checkpoint.md`）。
    ///
    /// 恢复目标是新历史长度处或之前的最新 checkpoint；当前树会先
    /// 备份（可通过存储的 reflog 恢复）。循环底部的 `recorder.sync`
    /// 会看到历史缩短并重写文件，同步丢弃被回绕掉的
    /// checkpoints。
    fn confirm_backtrack(&mut self) -> std::io::Result<()> {
        // 历史已回绕：仍在进行中的快照描述的是
        // 已不存在的对话。
        self.conversation.invalidate_checkpoints();
        // 重置在 worker 上运行（docs/state/checkpoint.md）；其结果
        // 到达时会以 toast 显示，因此本路径不会等待 `git`。
        let _restoring = self
            .conversation
            .restore_checkpoint_at(self.conversation.app.conversation.history.len());
        // `App::confirm_backtrack` 已经把清单回绕到
        // 切割处的快照；共享 registry 随后跟进
        // （docs/tools/task-tools.md）。
        self.conversation.sync_task_registry();
        // 消费 overlay-resized 标志（overlay 下的 resize 不得
        // 泄漏到下一次返回）；反正下面我们会无条件 purge。
        self.overlay_resized = false;
        self.screen.exit_overlay()?;
        // （transcript cache 无需显式清除：截断增加了
        // history generation，因此循环底部的 warm 会重建
        // 保留的前缀。）
        // Backtrack 会截断历史，所以已经显示在屏幕上或排队
        // 进入 scrollback 的行可能属于被丢弃的交互。像 /resume 和 resize 一样
        // purge 重建（重排会丢弃队列）：截断后的
        // 对话会干净地替换屏幕和 scrollback
        // （invariant 3）。
        self.repaint_conversation()?;
        Ok(())
    }
}

impl super::conversation::Conversation {
    /// 将共享 task registry 同步到 `App` 的清单——在任何历史
    /// 回绕（`/clear`、`/resume` 加载、backtrack 截断）之后，使
    /// model 下一次 `tasklist` 调用与状态条显示的内容一致
    /// （`docs/tools/task-tools.md`）。正向从不需要这样做：
    /// 任务调用*起始于* registry，并通过其 `TaskCall`
    /// 事件到达 `App`。
    pub(crate) fn sync_task_registry(&self) {
        self.task_registry.replace(self.app.tasks().clone());
    }
}

impl Session<'_> {
    fn handle_loop_command(&mut self, cmd: zeroth::app::LoopCommand) {
        use zeroth::app::{AUTONOMOUS_LOOP_PROMPT, LoopCommand, LoopMode, LoopState};
        if !matches!(cmd, LoopCommand::Off) && self.conversation.app.panels.active_goal.is_some() {
            self.toast(zeroth::i18n::tui::goal_active(), ToastKind::Info);
            return;
        }
        match cmd {
            LoopCommand::Off => {
                self.conversation.app.panels.active_loop = None;
                self.conversation.loop_deadline = None;
                self.conversation.loop_prompt = None;
                self.conversation.watch_deadline = None;
                self.toast(zeroth::i18n::tui::loop_stopped(), ToastKind::Info);
            }
            LoopCommand::Autonomous => {
                let prompt = AUTONOMOUS_LOOP_PROMPT.to_string();
                self.conversation.app.panels.active_loop = Some(LoopState {
                    mode: LoopMode::Autonomous,
                    prompt: prompt.clone(),
                    interval_secs: None,
                    wakeup_called_this_turn: false,
                    rounds: 0,
                });
                self.conversation.loop_deadline = None;
                self.conversation.loop_prompt = Some(prompt.clone());
                self.toast(
                    zeroth::i18n::tui::autonomous_loop_started(),
                    ToastKind::Info,
                );
                self.dispatch_scheduled_prompt(prompt);
            }
            LoopCommand::Fixed {
                interval_secs,
                prompt,
            } => {
                self.conversation.app.panels.active_loop = Some(LoopState {
                    mode: LoopMode::Fixed,
                    prompt: prompt.clone(),
                    interval_secs: Some(interval_secs),
                    wakeup_called_this_turn: false,
                    rounds: 0,
                });
                self.conversation.loop_deadline = Some(
                    tokio::time::Instant::now() + std::time::Duration::from_secs(interval_secs),
                );
                self.conversation.loop_prompt = Some(prompt.clone());
                self.toast(
                    zeroth::i18n::tui::loop_scheduled(interval_secs),
                    ToastKind::Info,
                );
                self.dispatch_scheduled_prompt(prompt);
            }
            LoopCommand::Dynamic { prompt } => {
                self.conversation.app.panels.active_loop = Some(LoopState {
                    mode: LoopMode::Dynamic,
                    prompt: prompt.clone(),
                    interval_secs: None,
                    wakeup_called_this_turn: false,
                    rounds: 0,
                });
                self.conversation.loop_deadline = None;
                self.conversation.loop_prompt = Some(prompt.clone());
                self.toast(zeroth::i18n::tui::dynamic_loop_started(), ToastKind::Info);
                self.dispatch_scheduled_prompt(prompt);
            }
        }
    }

    fn handle_goal_command(&mut self, cmd: zeroth::app::GoalCommand) {
        use zeroth::app::{GoalCommand, GoalState};
        match cmd {
            GoalCommand::Help => {
                if let Some(goal) = &self.conversation.app.panels.active_goal {
                    self.toast(
                        zeroth::i18n::tui::active_goal(goal.round, &goal.objective),
                        ToastKind::Info,
                    );
                } else {
                    self.toast(zeroth::i18n::tui::goal_usage(), ToastKind::Info);
                }
            }
            GoalCommand::Off => {
                self.conversation.app.panels.active_goal = None;
                self.conversation.watch_deadline = None;
                self.toast(zeroth::i18n::tui::goal_stopped(), ToastKind::Info);
            }
            GoalCommand::Start(objective) => {
                if self.conversation.app.panels.active_loop.is_some() {
                    self.toast(zeroth::i18n::tui::loop_active(), ToastKind::Info);
                    return;
                }
                let state = GoalState {
                    objective: objective.clone(),
                    round: 1,
                };
                let prompt = state.round_prompt();
                self.conversation.app.panels.active_goal = Some(state);
                self.toast(zeroth::i18n::tui::goal_started(), ToastKind::Info);
                self.dispatch_scheduled_prompt(prompt);
            }
        }
    }

    pub(crate) fn on_wakeup_request(&mut self, req: zeroth::llm::tools::WakeupRequest) {
        if req.stop {
            // `stop` scopes to the loop. A goal is user-owned state: only
            // `/goal off` (or its round ceiling) may clear it.
            if self.conversation.app.panels.active_loop.is_some() {
                self.conversation.app.panels.active_loop = None;
                self.conversation.loop_deadline = None;
                self.conversation.loop_prompt = None;
                if self.conversation.app.panels.active_goal.is_none() {
                    self.conversation.watch_deadline = None;
                }
                if let Some(reason) = req.reason {
                    self.toast(
                        zeroth::i18n::tui::loop_stopped_reason(&reason),
                        ToastKind::Info,
                    );
                } else {
                    self.toast(zeroth::i18n::tui::loop_stopped(), ToastKind::Info);
                }
            }
            return;
        }
        if let Some(state) = self.conversation.app.panels.active_loop.as_mut() {
            state.wakeup_called_this_turn = true;
            if let Some(prompt) = &req.prompt {
                state.prompt = prompt.clone();
            }
        }
        let prompt = req
            .prompt
            .or_else(|| {
                self.conversation
                    .app
                    .panels
                    .active_loop
                    .as_ref()
                    .map(|l| l.prompt.clone())
            })
            .unwrap_or_else(|| zeroth::app::AUTONOMOUS_LOOP_PROMPT.to_string());
        self.conversation.loop_prompt = Some(prompt);
        self.conversation.loop_deadline = Some(
            tokio::time::Instant::now() + std::time::Duration::from_secs(req.delay_seconds.max(60)),
        );
    }

    pub(crate) fn on_loop_due(&mut self) {
        self.conversation.loop_deadline = None;
        let Some(prompt) = self.conversation.loop_prompt.clone() else {
            return;
        };
        if let Some(state) = self.conversation.app.panels.active_loop.as_mut() {
            state.wakeup_called_this_turn = false;
            if !state.tick() {
                self.conversation.app.panels.active_loop = None;
                self.conversation.loop_deadline = None;
                self.conversation.loop_prompt = None;
                self.toast(zeroth::i18n::tui::loop_max_rounds(), ToastKind::Info);
                return;
            }
            if state.mode == zeroth::app::LoopMode::Fixed
                && let Some(secs) = state.interval_secs
            {
                self.conversation.loop_deadline =
                    Some(tokio::time::Instant::now() + std::time::Duration::from_secs(secs));
            }
        }
        self.dispatch_scheduled_prompt(prompt);
    }

    pub(crate) fn on_watch_due(&mut self) {
        self.conversation.watch_deadline = None;
        if self.conversation.inflight.is_some() {
            return;
        }
        if self.conversation.app.panels.active_loop.is_none()
            && self.conversation.app.panels.active_goal.is_none()
        {
            return;
        }
        self.dispatch_scheduled_prompt(
            "Background task produced new output. Check its progress with `bashwait`/`read` and summarize or continue.".to_string(),
        );
    }

    pub(crate) fn dispatch_loop_or_goal_after_turn(&mut self) {
        if let Some(goal) = self.conversation.app.panels.active_goal.as_mut() {
            if goal.round >= zeroth::app::MAX_GOAL_ROUNDS {
                let reached = goal.round >= zeroth::app::MAX_GOAL_ROUNDS;
                self.conversation.app.panels.active_goal = None;
                if reached {
                    self.toast(zeroth::i18n::tui::goal_max_rounds(), ToastKind::Info);
                }
                return;
            }
            goal.round += 1;
            let prompt = goal.round_prompt();
            self.dispatch_scheduled_prompt(prompt);
            return;
        }
        if let Some(state) = self.conversation.app.panels.active_loop.as_mut() {
            if state.mode == zeroth::app::LoopMode::Dynamic && !state.wakeup_called_this_turn {
                self.conversation.app.panels.active_loop = None;
                self.conversation.loop_deadline = None;
                self.conversation.loop_prompt = None;
                self.toast(zeroth::i18n::tui::dynamic_loop_settled(), ToastKind::Info);
            } else {
                state.wakeup_called_this_turn = false;
            }
        }
    }

    fn dispatch_scheduled_prompt(&mut self, prompt: String) {
        if self.conversation.inflight.is_some() {
            self.conversation
                .app
                .composer
                .queued
                .push_back(zeroth::app::QueuedTurn::Messages {
                    texts: vec![prompt],
                    images: Vec::new(),
                });
            self.frame.schedule_frame();
        } else {
            self.start_turn(TurnInput {
                texts: vec![prompt],
                images: Vec::new(),
            });
        }
    }

    /// 武装下一次系统压力采样，并触发平台 probe
    /// （`docs/architecture/pressure.md`）。
    pub(crate) fn on_pressure_due(&mut self) {
        let interval = if cfg!(target_os = "linux") {
            std::time::Duration::from_secs(10)
        } else {
            std::time::Duration::from_secs(30)
        };
        self.conversation.pressure_deadline = if self.conversation.app.turn_active() {
            Some(tokio::time::Instant::now() + interval)
        } else {
            None
        };
        if cfg!(target_os = "linux") {
            let sample = super::host::sample_pressure();
            self.on_pressure_sample(sample);
        } else {
            let tx = self.conversation.pressure_tx.clone();
            std::thread::spawn(move || {
                let _ = tx.send(super::host::sample_pressure());
            });
        }
    }

    /// 评估一次压力采样；若告警，则逐出可重建的渲染缓存
    /// 并向 model 的公告板发布一条非抢占式通知。
    pub(crate) fn on_pressure_sample(
        &mut self,
        sample: Option<zeroth::app::pressure::PressureSample>,
    ) {
        let elapsed = self.conversation.pressure_started_at.elapsed();
        if let Some(alert) = self.conversation.pressure_monitor.observe(sample, elapsed) {
            self.view.live_cache.clear();
            self.view.full_tail = None;
            self.view.full_tail_dirty = true;
            self.view.transcript = Default::default();
            self.view.context = Default::default();
            self.conversation
                .registry
                .post_notice(alert.notice(), false);
        }
    }
}

/// 将终端按键事件转换为应用所用的前端中立事件
/// （`zeroth_model::input`）。model 不携带的编码变为 `Null`，应用
/// 会忽略它；这是唯一的转换点。
fn app_key(key: ratatui::crossterm::event::KeyEvent) -> zeroth_model::input::KeyEvent {
    use ratatui::crossterm::event::{KeyCode as C, KeyModifiers as M};
    use zeroth_model::input::{KeyCode as K, KeyEvent, KeyModifiers as KM};

    let code = match key.code {
        C::Char(c) => K::Char(c),
        C::Enter => K::Enter,
        C::Esc => K::Esc,
        C::Backspace => K::Backspace,
        C::Delete => K::Delete,
        C::Up => K::Up,
        C::Down => K::Down,
        C::Left => K::Left,
        C::Right => K::Right,
        C::Home => K::Home,
        C::End => K::End,
        C::PageUp => K::PageUp,
        C::PageDown => K::PageDown,
        C::Tab => K::Tab,
        C::BackTab => K::BackTab,
        C::F(n) => K::F(n),
        _ => K::Null,
    };
    let mut modifiers = KM::NONE;
    for (from, to) in [
        (M::SHIFT, KM::SHIFT),
        (M::CONTROL, KM::CONTROL),
        (M::ALT, KM::ALT),
        (M::SUPER, KM::SUPER),
    ] {
        if key.modifiers.contains(from) {
            modifiers = modifiers | to;
        }
    }
    KeyEvent::new(code, modifiers)
}
