//! hook 的会话状态：无操作 sink、通知通道与共享句柄。

use super::*;

/// 无操作的 sink：关闭 hook 的会话（或直接构建后端的嵌入方）使用。
/// 每次调用只付一次虚表分发，别无其它成本。
#[derive(Debug, Clone, Copy, Default)]
pub struct NoHooks;

impl HookSink for NoHooks {}

/// 压缩轮次的 sink（`docs/tools/hooks.md`）：摘要生成 spawn 会把轮次生命周期
/// 映射到压缩事件上 —— 它的“prompt”hook 是 `PreCompact`（其上下文字符串会成为
/// 额外的摘要指令），完成时则是 `PostCompact`。其余一切保持安静：
/// 压缩后端不提供工具、不排空任何会话来源，也从不触发 `Stop`（包装器的 `stop`
/// **就是** PostCompact，且从不阻止 —— 摘要绝不能被 hook 继续）。
#[derive(Debug)]
pub struct CompactHooks {
    inner: CommandHooks,
    /// `manual` 或 `auto` —— 载荷的 `trigger`，也是它的 matcher。
    trigger: &'static str,
}

impl CompactHooks {
    #[must_use]
    pub fn new(inner: CommandHooks, auto: bool) -> Self {
        Self {
            inner,
            trigger: if auto { "auto" } else { "manual" },
        }
    }
}

impl HookSink for CompactHooks {
    fn user_prompt_submit(&self, _prompt: &str, cancel: &CancelToken) -> PromptVerdict {
        let HookContexts { contexts, report } = self.inner.pre_compact(self.trigger, "", cancel);
        PromptVerdict {
            blocked: None,
            contexts,
            report,
        }
    }

    fn stop(
        &self,
        _stop_hook_active: bool,
        last_message: &str,
        cancel: &CancelToken,
    ) -> StopVerdict {
        StopVerdict {
            block: None,
            report: self.inner.post_compact(self.trigger, last_message, cancel),
        }
    }

    fn prompt_hook_label(&self) -> &'static str {
        "PreCompact"
    }
}

/// 记录器正在写入的对话，如载荷所报告的那样（`docs/tools/hooks.md`）：它的
/// **id** —— rollout 文件的 id，即 `--resume` 使用的句柄，在文件存在之前就已持有，
/// 因此新对话从第一个事件起就有 id —— 以及它的 **文件**，一旦记录了任何内容
/// （延迟创建）。两者一起移动：`/clear` 以没有文件的新 id 开始，`/resume` 采纳
/// 被恢复文件的那一对。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Conversation {
    /// 在记录器发布之前为 `None` —— 载荷此时保留上下文里存储的 id。
    pub id: Option<String>,
    /// 对话还没有文件时为 `None`。
    pub transcript_path: Option<String>,
}

/// 记录器为 hook 载荷发布的 [`Conversation`]。之所以共享，是因为 sink 的生命周期
/// 比文件更长 —— 也比文件更早 —— 并且每次 `/model` 切换都会重建，而对话仍在继续。
pub type ConversationCell = Arc<std::sync::RwLock<Conversation>>;

/// 待处理的 `SessionStart` 来源（`startup` / `resume` / `clear`），由边界排队
/// —— 边界一旦能触发就在后台触发（[`CommandHooks::fire_session_start`]），
/// 并在下一轮开头排空其余无法触发的部分（hook 关闭或尚无真实后端的会话）。
/// 绝不让首帧等待任何东西。
pub type SessionSources = Arc<std::sync::Mutex<Vec<String>>>;

/// 会话打开时边界在后台触发的 `SessionStart` hook，以及它们返回的上下文
/// （`docs/tools/hooks.md`）—— Claude Code 的时机：用户可以立即输入，而第一轮会
/// 等待它们，使其上下文仍然生效。最多只持有一个运行：后续触发（`/clear`、
/// `/resume`）会替换一个没有轮次读取过的运行，因为它的上下文属于已结束的对话。
#[derive(Debug, Clone, Default)]
pub struct SessionStartRun {
    slot: Arc<std::sync::Mutex<Option<StartRun>>>,
}

/// 一次后台触发：它自己的 token（丢弃会杀死它的 hook）以及返回其上下文和
/// 单元格的线程。
#[derive(Debug)]
pub(super) struct StartRun {
    pub(super) cancel: CancelToken,
    pub(super) handle: std::thread::JoinHandle<HookContexts>,
}

impl SessionStartRun {
    fn lock(&self) -> std::sync::MutexGuard<'_, Option<StartRun>> {
        self.slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// 持有 `run`，杀死任何没有轮次读取过的运行的 hook。
    pub(super) fn hold(&self, run: StartRun) {
        if let Some(stale) = self.lock().replace(run) {
            stale.cancel.cancel();
        }
    }

    /// 等待所持有的运行 —— 当 `cancel` 未取消时 —— 并取走它的上下文
    /// 和单元格。被取消的等待会让运行继续被持有：下一轮仍然是第一个响应，
    /// 它也会等待。
    pub(super) fn take(&self, cancel: &CancelToken) -> HookContexts {
        let mut poll = Duration::from_millis(1);
        loop {
            {
                let mut slot = self.lock();
                match slot.as_ref() {
                    None => return HookContexts::default(),
                    Some(run) if run.handle.is_finished() => {
                        let run = slot.take().expect("held, just checked");
                        drop(slot);
                        return run.handle.join().unwrap_or_default();
                    }
                    Some(_) => {}
                }
            }
            if cancel.is_cancelled() {
                return HookContexts::default();
            }
            std::thread::sleep(poll);
            poll = (poll * 2).min(POLL_INTERVAL);
        }
    }

    /// 丢弃所持有的运行，杀死它的 hook：它们返回的内容不再适用于会话
    /// （`/clear`、切换、退出）。
    fn discard(&self) {
        if let Some(run) = self.lock().take() {
            run.cancel.cancel();
        }
    }
}

/// 会话的 `Notification` hook，**一次一个，按它们的提示词显示的顺序**运行，
/// 并且先于它们之后触发的任何 hook 事件（`docs/tools/hooks.md`）。通知器绝不能
/// 卡住它对应的提示词，因此它不能在发起询问的线程上运行；在没有顺序的情况下
/// 在别处运行，一个慢的会在它所宣告的调用的 `PostToolUse` 之后落地 —— 或在
/// 下一个提示词的之后 —— 而一个维持状态的 hook 会在错误的那一个上结束。
/// 一个工作线程在有任务时排空队列；一个有待运行 handler 的分发会先等待
/// 此前交付的所有通知。
#[derive(Debug, Clone, Default)]
pub struct NotificationLane {
    shared: Arc<(std::sync::Mutex<LaneState>, std::sync::Condvar)>,
}

/// lane 持有的内容：它的队列，以及等待中的分发所比较的两个计数 ——
/// `finished` 追上它所看到的 `enqueued`。
#[derive(Default)]
struct LaneState {
    queue: std::collections::VecDeque<LaneJob>,
    enqueued: u64,
    finished: u64,
    /// 一个工作线程正在排空队列。
    draining: bool,
}

impl std::fmt::Debug for LaneState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LaneState")
            .field("queued", &self.queue.len())
            .field("enqueued", &self.enqueued)
            .field("finished", &self.finished)
            .finish()
    }
}

/// 一条通知：它所属轮次的 token —— 轮次在排队期间结束的任务什么也不运行 ——
/// 以及该分发。
struct LaneJob {
    cancel: CancelToken,
    run: Box<dyn FnOnce(&CancelToken) + Send>,
}

impl NotificationLane {
    fn lock(&self) -> std::sync::MutexGuard<'_, LaneState> {
        self.shared
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// 将 `run` 排在已交付的通知之后，若没有正在排空的工作线程则启动一个。
    /// 永不阻塞：由循环的线程调用。
    pub(super) fn push(&self, cancel: CancelToken, run: Box<dyn FnOnce(&CancelToken) + Send>) {
        let start = {
            let mut state = self.lock();
            state.queue.push_back(LaneJob { cancel, run });
            state.enqueued += 1;
            !std::mem::replace(&mut state.draining, true)
        };
        if start {
            let lane = self.clone();
            std::thread::spawn(move || lane.drain());
        }
    }

    /// 工作线程：按顺序运行队列直到为空。
    fn drain(&self) {
        loop {
            let job = {
                let mut state = self.lock();
                let Some(job) = state.queue.pop_front() else {
                    state.draining = false;
                    return;
                };
                job
            };
            if !job.cancel.is_cancelled() {
                let LaneJob { cancel, run } = job;
                // 一次发生 panic 的分发绝不能拖累之后每一个。
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&cancel)));
            }
            self.lock().finished += 1;
            self.shared.1.notify_all();
        }
    }

    /// 等待截至本次调用已交付给 lane 的每一条通知 ——
    /// 在 `cancel` 时放弃，或在 `until` 时放弃。
    pub(super) fn wait_for_earlier(&self, cancel: &CancelToken, until: Option<Instant>) {
        let mut state = self.lock();
        let target = state.enqueued;
        while state.finished < target && !cancel.is_cancelled() {
            let mut step = POLL_INTERVAL;
            if let Some(until) = until {
                let left = until.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return;
                }
                step = step.min(left);
            }
            state = self
                .shared
                .1
                .wait_timeout(state, step)
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
    }
}

/// [`CommandHooks`] 每次分发时解析的实时句柄 —— 与边界共享，使载荷报告会话
/// **当前**的状态，而不是构建 sink 时的状态（`/model` 切换会重建 sink；这些
/// 句柄在重建后仍然存在）。
#[derive(Debug, Clone, Default)]
pub struct HookHandles {
    /// 权限闸门，每个载荷都读取，因此一次 Shift+Tab 循环能抵达下一次调用。
    /// `None`（闸门关闭，嵌入方）保留上下文自己的值。
    pub gate: Option<crate::permission::PermissionGate>,
    /// 对话的 id 和 rollout 路径，如记录器所发布的那样。
    pub conversation: ConversationCell,
    /// 排队的 `SessionStart` 来源。
    pub sources: SessionSources,
    /// 在后台触发的 `SessionStart` hook，等待下一轮取走它们的上下文。
    pub started: SessionStartRun,
    /// 会话的 `Notification` hook，按它们的提示词显示的顺序。
    pub notifications: NotificationLane,
    /// 由边界在分发 **循环发起** 的轮次（后台完成的后续）之前设置：
    /// 下一次 `user_prompt_submit` 会被跳过 —— 该提示词是合成的，不是用户的。
    /// 跳过时清除。
    pub synthetic_turn: Arc<std::sync::atomic::AtomicBool>,
}

impl HookHandles {
    /// 遗忘没有轮次读取过的后台 `SessionStart` —— 它所属的对话正在结束
    /// （`/clear`、`/resume`、退出）—— 若其 hook 仍在运行则杀死它们。
    /// Claude Code 的规则：它们返回的内容不再适用于该会话。
    pub fn discard_session_start(&self) {
        self.started.discard();
    }
}
