//! 从每轮循环末尾的 [`Activity`] 推出要报给 herdr 的状态，并**只在真的变了**时
//! 给出报告。
//!
//! 状态的优先级：开着弹窗就是**阻塞**；否则回合在跑就是**忙碌**；否则一个失败的
//! 回合让它保持**阻塞**，直到下一个回合开始、或者那个回合所在的会话离开屏幕；否则
//! 有子代理在干活就是**忙碌**；都不是才是**空闲**。
//!
//! 再加上一个恢复命令，herdr 就知道怎么把会话带回来。两条都要变，才发一条新报告：
//! 常见路径只是比一比，不拼 JSON、不留分配——这段代码在每个循环底部都跑，包括每
//! 一个流式分片和每一次按键。

use super::{Activity, FAILURE_PREFIX, Report, State, Status, one_line, resume_argv};

/// 一个失败的回合，留作窗格的状态，直到用户走过它。
#[derive(Debug, Clone, PartialEq, Eq)]
struct Failure {
    /// 压成一行的失败消息。
    message: String,
    /// 它在哪个会话里结束的。
    conversation: u64,
}

/// 会话状态的记忆：算出该报什么、并记住上次报过什么。
#[derive(Debug, Clone, Default)]
pub struct Tracker {
    /// 恢复命令的开头；`None` 表示干脆不提供恢复命令。
    resume_bin: Option<String>,
    /// 还没被走过去的失败。
    failure: Option<Failure>,
    /// 上次报出去的状态，以及它点名的会话。
    last: Option<(Status, Option<String>)>,
}

impl Tracker {
    /// 恢复命令以 `resume_bin` 开头的跟踪器。
    #[must_use]
    pub fn new(resume_bin: Option<String>) -> Self {
        Self {
            resume_bin,
            ..Self::default()
        }
    }

    /// 回合以 provider 报错收场（`conversation` 是历史代数，即
    /// [`Activity::conversation`]）：报成阻塞——herdr 会标成需要处理的地方，而空闲
    /// 会宣布活儿干完了——直到下一个回合开始。
    pub fn fail(&mut self, error: &str, conversation: u64) {
        self.failure = Some(Failure {
            message: one_line(&format!("{FAILURE_PREFIX}{error}")),
            conversation,
        });
    }

    /// `activity` 在记录的 `session`（rollout id，会话有文件之后才有）下该报的
    /// 报告；herdr 手里已经是这一份时返回 `None`。
    pub fn update(&mut self, activity: &Activity, session: Option<&str>) -> Option<Report> {
        // 一个回合开始，说明用户（或队列）已经走过那次失败——该由新回合来报了；
        // 失败的回合连同它的会话一起离开屏幕也是。
        let moved_on = activity.turn
            || self
                .failure
                .as_ref()
                .is_some_and(|failure| failure.conversation != activity.conversation);
        if moved_on {
            self.failure = None;
        }
        let (state, message) = self.desired(activity);
        // 常见路径——什么都没变——不拼报告就比较完：这段代码在每个循环迭代都跑，
        // 每一个流式分片与按键都算一次。
        let held = self.last.as_ref().is_some_and(|(status, last_session)| {
            status.state == state
                && status.message.as_deref() == message
                && last_session.as_deref() == session
        });
        if held {
            return None;
        }
        let status = Status {
            state,
            message: message.map(str::to_string),
        };
        let resume = self
            .resume_bin
            .as_deref()
            .and_then(|bin| resume_argv(bin, session));
        self.last = Some((status.clone(), session.map(str::to_string)));
        Some(Report { status, resume })
    }

    /// `activity` 把窗格放到哪个状态，以及解释一次阻塞的那一行：弹窗、回合、
    /// 留住的失败、子代理，依次。
    fn desired<'a>(&'a self, activity: &'a Activity) -> (State, Option<&'a str>) {
        if let Some(waiting) = &activity.waiting {
            (State::Blocked, Some(waiting))
        } else if activity.turn {
            (State::Working, None)
        } else if let Some(failure) = &self.failure {
            (State::Blocked, Some(&failure.message))
        } else if activity.agents {
            (State::Working, None)
        } else {
            (State::Idle, None)
        }
    }
}

/// 下一个请求的序号：`now`——时钟的微秒数，herdr 自己的插件上报器就用这个单位——
/// 或者在时钟没有前进时取“上一个加一”。
///
/// herdr 会丢掉 `seq` 不高于“它对这个窗格、这个 source 记住的最高值”的请求，而且
/// 那个水位在整个窗格生命周期里都留着。所以每个请求都必须压过前一个——同一微秒里
/// 发两个、时钟被拨回去，都得成立——而同一个窗格里的一次重启也必须压过上一个进程，
/// 这是从 1 开始的计数器永远做不到的。时钟给第二种情形兜底，`+ 1` 管第一种。
///
/// 水位是**按 source** 记的，所以只有本 source 自己的单位要紧——而且绝不能换成更粗
/// 的单位：旧水位会压过之后每一个新请求。
#[must_use]
pub const fn next_seq(last: u64, now: u64) -> u64 {
    let after = last.saturating_add(1);
    if now > after { now } else { after }
}
