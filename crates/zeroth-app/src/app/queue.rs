//! 回合进行中的消息队列，分成两条互不干扰的通道（`docs/input/queue.md`）：
//!
//! - **转向（steering）**：模型回合仍在跑时按回车，草稿会交给*当前这个回合*，
//!   入口是 [`App::steer_draft`]。它先在 [`App::steered`] 里候着，等 agent 循环
//!   走到下一个轮次边界、拿到本轮工具结果之后取走；随后
//!   [`App::deliver_steered`] 把它落成一条真正的用户消息。若回合结束也没来取，
//!   这条消息转为下一个回合的输入，由 [`App::reclaim_steered`] 交还。
//! - **后续回合（follow-up）**：Tab 新开一个 [`QueuedTurn`]，`!` 命令也单独占
//!   一个位置；循环每次回合收尾只取一条。

use super::*;

/// 一个排队等待自己时段的回合，对应 codex 里带动作标签的排队消息
/// （`QueuedInputAction`）。队列本身是 `VecDeque<QueuedTurn>`，按 FIFO 每次
/// 回合结束取一项；枚举变体就是派发依据——文本批次送给模型，`!` 命令在本地
/// 执行。细节见 `docs/input/queue.md`。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum QueuedTurn {
    /// 一次回车攒下的一条或多条文本消息，作为一个回合整体（换行拼接）发给
    /// 后端。连续回车会追加到最近的文本批次；**Tab** 则另起一批（独立的后续
    /// 回合）。随草稿一起排队的 Ctrl+V 图片以 `(占位符, 路径)` 顺序保留：批次
    /// 派发时路径走图片通道，Alt+Up 撤回时重新挂回输入区。见
    /// `docs/input/image-paste.md`。
    Messages {
        /// 批次内的消息，最早的在前。
        texts: Vec<String>,
        /// 与这些消息对应的附件，顺序一致。
        images: Vec<(String, PathBuf)>,
    },
    /// 一条独立的 `!` shell 命令，作为单独回合在本地运行（入口
    /// [`App::begin_shell`]）。它**绝不**与相邻项合并——下一条回车文本会另起
    /// 新的 [`Messages`] 批次——与 codex 按完成事件派发 shell 的行为
    /// （`submit_queued_shell_prompt`）一致。
    ///
    /// [`Messages`]: QueuedTurn::Messages
    Shell(String),
}

impl App {
    /// 此刻提交的消息能不能并进正在跑的那个回合？模型回合可以：agent 循环在
    /// 每个轮次边界都会取队列，所以消息能在*本回合内*送到模型
    /// （`docs/input/queue.md`）。
    ///
    /// 有两种回合不行，它们照旧把草稿排成后续回合：
    ///
    /// - **`!` shell 回合**：那边没有对话在等消息；
    /// - **`/compact` 回合**：它的请求是针对被压缩上下文的固定交接提示词，
    ///   不是对话；把用户消息塞进去会弄坏摘要
    ///   （`docs/context/compact.md`）。
    #[must_use]
    pub fn turn_steerable(&self) -> bool {
        if !self.is_streaming() || self.is_compacting() {
            return false;
        }
        !self.turn.status.as_ref().is_some_and(|status| status.shell)
    }

    /// 把输入区草稿交给**正在运行**的回合：它留在 [`steered`](App::steered)
    /// 中（和排队项一样显示在输入框上方），等模型的下一个轮次边界取走。返回
    /// 文本，供边界压入后端线程消费的共享
    /// [`SteerQueue`](zeroth_state::steer::SteerQueue)。
    ///
    /// 有两种草稿不能搭轮次边界的车，应回到后续队列，此时返回 `None`：
    /// **shell 模式**下的 `!` 命令（始终本地、始终独立成回合），以及带
    /// **Ctrl+V 附件**的草稿（边界注入是纯文本 `ChatMessage`，图片需要真实
    /// 回合启动所打开的图片通道——`docs/input/image-paste.md`）。两种情况都
    /// 转交 [`queue_draft`](App::queue_draft)，调用方问一次即可。
    ///
    /// 与普通提交一样，文本会记入 ↑ 历史。
    pub(super) fn steer_draft(&mut self) -> Option<String> {
        if self.shell_mode || !self.images.is_empty() {
            self.queue_draft(/*new_batch*/ false);
            return None;
        }
        let text = self.take_input();
        self.consumed_into_turn();
        self.composer.input_history.record(&text);
        self.steered.push_back(text.clone());
        Some(text)
    }

    /// 运行中的回合已经把 `text` 收进上下文（[`StreamEvent::Steered`]）：
    /// 不再把它显示在输入框上方，并记成**真正的用户消息**——模型此刻确实
    /// 读到了。
    ///
    /// 先给前面这段流式助手文本收尾（不变式 4：插入之前先冲刷），气泡才会
    /// 落在它后面，重绘时顺序不变。返回值表示是否真的移除了一条等待中的
    /// 记录；无论有没有，消息都要记——模型读到什么，转录就欠用户什么。
    pub fn deliver_steered(&mut self, text: &str) -> bool {
        self.flush_streaming_segment();
        let dropped = self.remove_steered_from_front(text);
        self.record_user_message(text);
        // 上传的文本计入本回合的 `↑` 统计，与回合起始消息一致
        // （`docs/ui/status-indicator.md`）。
        self.count_user_input(text);
        // 本回合已经读过东西了，Esc 中断的撤销不能再把新的历史尾部当成
        // 未被触碰的提交。
        self.steered_this_turn = true;
        dropped
    }

    /// 回合结束却没再走到轮次边界——模型直接给了答案——那么它没收下的内容
    /// 就成为**下一回合**：一个批次放到后续队列的**队首**，排在那些本来就
    /// 打算晚点执行的 Tab 项之前。没有等待项时什么也不做，绝不造出空批次。
    pub fn reclaim_steered(&mut self) {
        if self.steered.is_empty() {
            return;
        }
        let texts: Vec<String> = self.steered.drain(..).collect();
        self.composer.queued.push_front(QueuedTurn::Messages {
            texts,
            images: Vec::new(),
        });
    }

    /// 把一次提交的消息批次排到下一个回合时段。回合结束时的检查点快照尚未
    /// 落地时，边界会调用它，让直接提交像已排队的后续项一样排在快照后面
    /// （`docs/state/checkpoint.md`）。
    pub fn queue_messages(&mut self, texts: Vec<String>, images: Vec<(String, PathBuf)>) {
        if texts.is_empty() {
            return;
        }
        self.composer
            .queued
            .push_back(QueuedTurn::Messages { texts, images });
    }

    /// 在待落地检查点之后排一条独立 `!` 命令，对应
    /// [`queue_messages`](Self::queue_messages) 的 shell 版本。
    pub fn queue_shell_command(&mut self, command: String) {
        self.composer.queued.push_back(QueuedTurn::Shell(command));
    }

    /// 对一条已转向消息按 Alt+Up：把 `text` 放回输入区，供编辑、补充或丢弃。
    /// 边界会先从共享队列收回它
    /// （[`SteerQueue::take_last`](zeroth_state::steer::SteerQueue::take_last)）——
    /// 只有那边知道回合是否已经读过——再把文本交给这里。
    pub fn recall_steered(&mut self, text: &str) {
        self.remove_steered_from_back(text);
        self.recall_input(text);
    }

    /// Alt+Up 的纯逻辑部分：把**最后一条排队的后续项**拉回输入区（见按键
    /// 分支）。单独拆出来，是为了让边界在它想收回的转向消息已被读走时，能
    /// 退回到这一步。
    pub fn recall_last_queued(&mut self) {
        match self.drain_last_batch() {
            // 文本批次按换行拼回（最早的在前），图片附件重新挂上，恢复后的
            // 草稿里占位符背后又有实际图片（docs/input/image-paste.md）。
            Some(QueuedTurn::Messages { texts, images }) => {
                self.recall_input(&texts.join("\n"));
                self.images = images;
            }
            // shell 项重新进入 shell 模式：收回 `!command` 时 bang 会被重新
            // 吸收（sync_shell_mode），输入区再次显示红色 `! command` 提示，
            // 可以编辑或重跑。
            Some(QueuedTurn::Shell(cmd)) => self.recall_input(&format!("!{cmd}")),
            None => {}
        }
    }

    /// 取出队首批次——下一回合的消息——交给循环在当前回合结束时发送；
    /// 队列为空则返回 `None`。每批自成一个回合，因此每次回合结束取一项，
    /// 就按顺序遍历 Tab 分开的后续输入；批次内部的消息（连续回车）用换行
    /// 拼成那一个回合（`start_turn`）。见 `docs/input/queue.md`。
    #[must_use]
    pub fn drain_next_batch(&mut self) -> Option<QueuedTurn> {
        self.composer.queued.pop_front()
    }

    /// 取**最后**一个排队批次（`pop_back`），供 Alt+Up 只把最近那个回合
    /// 批次拉回输入区，成为一份可编辑草稿——消息按换行拼接，更早的批次留在
    /// 队列里（codex 的 `edit_queued_message` 也是弹最近的项）。队列为空时
    /// 返回 `None`。
    pub(super) fn drain_last_batch(&mut self) -> Option<QueuedTurn> {
        self.composer.queued.pop_back()
    }

    /// 回合流式进行时把输入区草稿排队。`new_batch` 区分回车与 Tab 的语义：
    /// 回车（`false`）追加到当前正在攒的批次，连续回车合为一个下回合；**Tab
    /// （`true`）另起一批**，让这条消息在已排队批次之后独立成为一个后续回合。
    /// 队列为空时两种都新建批次。**shell 模式草稿**则不同，它排成独立的
    /// [`QueuedTurn::Shell`] 项（[`queue_shell`]），本地执行、绝不合并——所以
    /// 这里只处理 [`QueuedTurn::Messages`] 批次。文本照例记入 ↑ 历史。
    ///
    /// [`queue_shell`]: App::queue_shell
    pub(super) fn queue_draft(&mut self, new_batch: bool) {
        if self.shell_mode {
            return self.queue_shell();
        }
        // 草稿的图片附件跟着批次走——要在 take_input 清空输入区之前取走，
        // 与空闲提交路径完全相同（docs/input/image-paste.md）。
        let images = std::mem::take(&mut self.images);
        let text = self.take_input();
        self.consumed_into_turn();
        self.composer.input_history.record(&text);

        let append_to_batch = !new_batch
            && matches!(
                self.composer.queued.back(),
                Some(QueuedTurn::Messages { .. })
            );
        if append_to_batch {
            if let Some(QueuedTurn::Messages {
                texts,
                images: batch_images,
            }) = self.composer.queued.back_mut()
            {
                texts.push(text);
                batch_images.extend(images);
            }
            return;
        }
        self.composer.queued.push_back(QueuedTurn::Messages {
            texts: vec![text],
            images,
        });
    }

    /// 把 shell 模式草稿排成独立的 [`QueuedTurn::Shell`] 项——队列排到它时
    /// 作为单独回合在本地运行（`main.rs` 的 `flush_next_queued` →
    /// `run_shell`），**绝不**与相邻批次合并（对应 codex 在排队 `RunShell`
    /// 动作上的 `submit_queued_shell_prompt`：队尾是 `Shell`，下一条回车文本
    /// 自然另起批次）。退出 shell 模式，并像空闲时的 [`Action::RunShell`]
    /// 路径一样把完整 `!command` 记入 ↑ 历史。见
    /// `docs/input/shell-command.md`。
    fn queue_shell(&mut self) {
        let raw = self.take_input();
        self.shell_mode = false;
        self.composer.input_history.record(&format!("!{raw}"));
        self.composer
            .queued
            .push_back(QueuedTurn::Shell(raw.trim().to_string()));
    }

    /// 从等待转向的记录里拿掉**最早**一条 `text`，返回是否真的找到并移除。
    fn remove_steered_from_front(&mut self, text: &str) -> bool {
        let found = self.steered.iter().position(|pending| pending == text);
        if let Some(index) = found {
            self.steered.remove(index);
        }
        found.is_some()
    }

    /// 从等待转向的记录里拿掉**最近**一条 `text`，返回是否真的找到并移除。
    fn remove_steered_from_back(&mut self, text: &str) -> bool {
        let found = self.steered.iter().rposition(|pending| pending == text);
        if let Some(index) = found {
            self.steered.remove(index);
        }
        found.is_some()
    }

    /// 输入区被收进回合/队列后，顺带关掉挂在它上面的浮层。
    fn consumed_into_turn(&mut self) {
        self.overlays.file_search = None;
        self.overlays.skill_picker = None;
    }
}
