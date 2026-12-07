//! 流式请求的重试策略。
//!
//! 网络并不可靠，一次流式尝试可能以传输错误收场（例如
//! `request failed: error sending request for url…`），也可能拿到一个可重试
//! 的服务端状态（429、5xx）。本模块里负责“这次失败值不值得再试”
//! （[`is_retryable`]）、“再试之前等多久”（[`retry_backoff`]）、以及“驱动
//! 循环下一步做什么”（[`next_step`]）的部分都是纯函数；[`run_stream`] 只是
//! 一个很薄的驱动器，按顺序串起这些尝试，并把每次重试通过事件通道播报出去。
//! 只有真正消耗时间的等待（[`sleep_cancellable`]）会碰时钟，其余全部可以用
//! 假实现做单元测试，不触网。
//!
//! 失败分两类，策略也分两套。**能应答但应答很糟**的主机（`503`、交换途中
//! 被重置、卡住）走有界重试：隔一小段退避再试几次，仍不行就把错误抛出来。
//! 这其中包括回复读到一半连接断掉的情况——请求会重新发出，而随后的
//! [`StreamEvent::Retrying`] 会作废那次失败的尝试，于是它已经流出的内容被撤销
//! 而非重复（见 `docs/providers/offline.md` 的 *A connection lost mid-reply*）。
//! **完全连不上**的主机（[`LlmError::Unreachable`]：本机离线，或主机离线）
//! 不占预算、不等截止时间：驱动器先播报断网（[`StreamEvent::Offline`]），等
//! 几秒（[`offline_backoff`]），然后再试，直到连上为止——Esc 才是出口，而
//! 最终接通的那一次就是真正开始流式输出的一次。详见
//! `docs/providers/offline.md`。

use std::time::Duration;

use tokio::sync::mpsc::UnboundedSender;

use zeroth_model::cancel::CancelToken;
use zeroth_model::events::StreamEvent;
pub use zeroth_model::limits::MAX_RETRIES;

use crate::wire::LlmError;

// `MAX_RETRIES` 就是用户口中的“重试 3 次”：总尝试数为 1 次首发加上最多
// 三次重试，重试过程在界面上显示为 `retrying 1/3 … 3/3`。

/// 一次流式尝试的结果，以重试驱动器关心的形式呈现（成功负载会被丢掉，
/// 驱动器只需要知道处置方式）。
pub enum AttemptResult {
    /// 流正常结束。
    Ok,
    /// 被取消（Esc / 退出）：静默停下，永远不重试。
    Cancelled,
    /// 这次尝试失败，附带错误。
    Failed(LlmError),
}

/// 一次尝试之后驱动器应采取的动作。
#[derive(Debug, PartialEq, Eq)]
pub enum RetryStep {
    /// 结束循环，按结果行事（发送 `StreamDone` / `Error` / 什么都不发）。
    Proceed,
    /// 播报第 `number` 次重试，等待 `wait`，然后再次尝试。
    Retry { number: u32, wait: Duration },
    /// 连不上 `host`：以连续失败的次数（`attempt`，从 1 起）播报断网并等待
    /// `wait`，之后继续尝试——这**不计入**有界重试预算
    /// （见 `docs/providers/offline.md`）。
    AwaitConnection {
        attempt: u32,
        wait: Duration,
        host: String,
    },
}

/// 一条流走到哪一步了，供 [`next_step`] 读取：有界重试已经花掉几次，以及
/// 自上次主机应答以来连续失败了几次连接。两者分开记，因为回答的是不同问题
/// ——连不上的主机不该消耗本该留给“应答很糟”的主机的预算。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Attempts {
    /// 已经花掉的有界重试次数（`retrying {n}/{max}` 里的 `n`）。
    pub retried: u32,
    /// 连续失败的连接次数——只要主机有过任何应答就清零，哪怕应答是错误。
    pub unreachable: u32,
}

impl Attempts {
    /// 记下一次有界重试：第 `number` 次已用掉，且主机已经应答过（尽管很糟），
    /// 所以之后若再断网，应算作新的一轮。
    fn spend_retry(&mut self, number: u32) {
        self.retried = number;
        self.unreachable = 0;
    }
}

/// 一次失败的处置分类，四类分别驱动 [`next_step`] 的不同分支。
#[derive(Debug, Clone, PartialEq, Eq)]
enum Fault {
    /// 请求已经连上，但连接中途断了。
    Broken,
    /// 完全没连上——附带要在提示里点名的 host。
    NoRoute(String),
    /// 稍后重试有可能成功的服务端状态。
    Flaky,
    /// 其余情况：再试也只是同样失败。
    Hopeless,
}

/// 判断一个错误属于哪一类。传输层失败和瞬态服务端状态（`408` 请求超时、
/// `429` 限流、`5xx` 族）值得重试；客户端错误（`4xx` 的鉴权/未找到/坏请求）、
/// 解码失败和取消都不值得。
fn classify(err: &LlmError) -> Fault {
    match err {
        LlmError::Http(_) => Fault::Broken,
        LlmError::Unreachable { host, .. } => Fault::NoRoute(host.clone()),
        LlmError::Api { status, .. } if is_transient_status(*status) => Fault::Flaky,
        LlmError::Api { .. } | LlmError::Decode(_) | LlmError::Cancelled => Fault::Hopeless,
    }
}

/// 换一次新尝试很可能成功的状态码：请求超时、限流，以及 `5xx` 族。
fn is_transient_status(status: u16) -> bool {
    matches!(status, 408 | 429 | 500 | 502 | 503 | 504)
}

/// 这个失败值得再试吗？规则见本模块的 `classify`（私有的判定函数）。
#[must_use]
pub fn is_retryable(err: &LlmError) -> bool {
    matches!(
        classify(err),
        Fault::Broken | Fault::NoRoute(_) | Fault::Flaky
    )
}

/// 第一次重试前的退避时长；之后每次重试翻倍。
const BACKOFF_BASE: Duration = Duration::from_millis(500);
/// 单次退避的上限，避免重试次数很大时等上无限久。
const BACKOFF_CAP: Duration = Duration::from_secs(8);
/// 超过这个翻倍次数就截断：实际早就到顶了，循环也必须对荒唐输入保持有界。
const MAX_DOUBLINGS: u32 = 32;

/// 等待 `base`，从第二步起每步翻倍，且不超过 `cap`。
fn doubling_backoff(base: Duration, cap: Duration, step: u32) -> Duration {
    let doublings = step.saturating_sub(1).min(MAX_DOUBLINGS);
    let factor = 2u32.saturating_pow(doublings);
    base.saturating_mul(factor).min(cap)
}

/// 第 `retry_number` 次重试（从 1 起）之前的退避：从 `BACKOFF_BASE` 开始
/// 指数增长，每次翻倍，封顶为 `BACKOFF_CAP`——于是三次重试分别等
/// 500 毫秒、1 秒、2 秒。
#[must_use]
pub fn retry_backoff(retry_number: u32) -> Duration {
    doubling_backoff(BACKOFF_BASE, BACKOFF_CAP, retry_number)
}

/// 断网后的第一次等待；此后每次失败都翻倍，直到
/// [`OFFLINE_BACKOFF_CAP`]。
const OFFLINE_BACKOFF_BASE: Duration = Duration::from_secs(1);
/// 离线期间两次连接尝试之间最长的等待。故意设得很短：断网时一次失败的连接
/// 几乎不花成本，而网络恢复后这一轮应当在几秒内接上。
pub const OFFLINE_BACKOFF_CAP: Duration = Duration::from_secs(5);

/// 主机连不上时，第 `attempt` 次连接尝试（从 1 起）之前的等待：
/// 1 秒、2 秒、4 秒，此后一律 [`OFFLINE_BACKOFF_CAP`]，直到断网结束。
#[must_use]
pub fn offline_backoff(attempt: u32) -> Duration {
    doubling_backoff(OFFLINE_BACKOFF_BASE, OFFLINE_BACKOFF_CAP, attempt)
}

/// 决定一次尝试之后做什么。
///
/// - 没失败（`Ok` / `Cancelled`），或者关闭了重试（`max == 0`）：继续。
/// - 这次尝试**已经输出内容**：只有在连接中途断掉、且仍处于有界重试范围内
///   时才重发。字节已经流出后再从头开始会重复内容，因此
///   [`StreamEvent::Retrying`] 的播报会**作废**那次失败的尝试——每个消费者
///   都会在下次尝试吐出第一个字节前收回自己展示的内容。提供方在回复途中
///   自己报告的错误则直接抛出。
/// - 这次尝试没有输出：连不上的主机会被**等待**
///   （[`RetryStep::AwaitConnection`]，记在 `attempts.unreachable` 上，不花
///   预算）；其他可重试失败则在 `attempts.retried < max` 时走有界重试。
#[must_use]
pub fn next_step(result: &AttemptResult, attempts: Attempts, emitted: bool, max: u32) -> RetryStep {
    if max == 0 {
        return RetryStep::Proceed;
    }
    let err = match result {
        AttemptResult::Failed(err) if is_retryable(err) => err,
        _ => return RetryStep::Proceed,
    };
    // 断开连接之后回复的重启只对“已经连上又断开”有意义；而连不上的主机
    // 只有在什么都没输出过时才值得等待（有内容时重发会重复字节）。
    let verdict = classify(err);
    let may_resend =
        (!emitted && matches!(verdict, Fault::Flaky)) || matches!(verdict, Fault::Broken);
    if may_resend {
        if attempts.retried >= max {
            return RetryStep::Proceed;
        }
        let number = attempts.retried + 1;
        return RetryStep::Retry {
            number,
            wait: retry_backoff(number),
        };
    }
    match verdict {
        Fault::NoRoute(host) if !emitted => {
            let attempt = attempts.unreachable + 1;
            RetryStep::AwaitConnection {
                attempt,
                wait: offline_backoff(attempt),
                host,
            }
        }
        _ => RetryStep::Proceed,
    }
}

/// 带重试地跑完一轮流式回复。
///
/// `attempt` 负责一次流式尝试——它自己发送 `Chunk`/`Thinking*` 事件，并返回
/// 结果和是否输出过内容——`sleep` 则是可中断的等待。遇到可重试失败
/// （由 [`next_step`] 判定：没有输出过的失败，或回复中途断连）时，驱动器先
/// 播报 [`StreamEvent::Retrying`]——它作废失败尝试的输出——再等待，然后重新
/// 调用 `attempt`，最多 `max` 次。最后按结局发送终止事件 `StreamDone`（成功）
/// / `Error`（放弃），取消则什么都不发。对 `attempt`/`sleep` 做泛型，正是为了
/// 能用假实现做无网络的单元测试。
pub fn run_stream<A, S>(
    tx: &UnboundedSender<StreamEvent>,
    cancel: &CancelToken,
    max: u32,
    attempt: A,
    sleep: S,
) where
    A: FnMut() -> (AttemptResult, bool),
    S: Fn(Duration, &CancelToken),
{
    // 终止事件只看 [`run_attempts`] 返回的最终处置；取消是静默停止
    // （循环的中断路径负责提交提示，与 dummy 的实现保持一致）。
    let terminal = match run_attempts(tx, cancel, max, attempt, sleep) {
        AttemptResult::Ok => Some(StreamEvent::StreamDone),
        AttemptResult::Failed(err) => Some(StreamEvent::Error(err.to_string())),
        AttemptResult::Cancelled => None,
    };
    if let Some(event) = terminal {
        let _ = tx.send(event);
    }
}

/// 跑完整个重试序列，并**返回**最终处置而不发送终止事件；途中会播报每次
/// [`StreamEvent::Retrying`] 和每次 [`StreamEvent::Offline`]。它是
/// [`run_stream`] 可复用的内核；智能体工具循环（`crate::wire::agent::run_agent`）
/// 直接使用它，因为*它*才决定一轮何时真正结束（成功完成、但请求了工具调用的
/// 一轮并不是终点）。同样对 `attempt`/`sleep` 泛型，方便用假实现测试。取消
/// ——无论发生在尝试中、退避等待中，还是等连接时——都返回
/// [`AttemptResult::Cancelled`]。
pub fn run_attempts<A, S>(
    tx: &UnboundedSender<StreamEvent>,
    cancel: &CancelToken,
    max: u32,
    mut attempt: A,
    sleep: S,
) -> AttemptResult
where
    A: FnMut() -> (AttemptResult, bool),
    S: Fn(Duration, &CancelToken),
{
    let mut attempts = Attempts::default();
    loop {
        // 每次尝试只按它自己的输出来评判：失败之后播报的 `Retrying` 会作废
        // 这次输出，消费者随之收回已展示内容，因此上一次尝试不会留下可重复
        // 的内容（见 `docs/providers/offline.md` 的 *A connection lost mid-reply*）。
        let (result, emitted) = attempt();
        let pause = match next_step(&result, attempts, emitted, max) {
            RetryStep::Proceed => return result,
            RetryStep::Retry { number, wait } => {
                attempts.spend_retry(number);
                let _ = tx.send(StreamEvent::Retrying {
                    attempt: number,
                    max,
                });
                wait
            }
            RetryStep::AwaitConnection {
                attempt: number,
                wait,
                host,
            } => {
                attempts.unreachable = number;
                let _ = tx.send(StreamEvent::Offline {
                    host,
                    attempts: number,
                });
                wait
            }
        };
        sleep(pause, cancel);
        // 等待期间被取消就在这里收尾——静默停止，和尝试中途取消完全一样。
        if cancel.is_cancelled() {
            return AttemptResult::Cancelled;
        }
    }
}

/// 最多睡 `dur`，切成很短的片段，一旦 `cancel` 触发就立刻返回——这样退避
/// 期间的 Esc/退出能及时生效（与 dummy 的 `nap` 行为一致）。这是边界代码：
/// 本模块唯一真正使用时钟的地方。
pub fn sleep_cancellable(dur: Duration, cancel: &CancelToken) {
    const SLICE: Duration = Duration::from_millis(50);
    let mut left = dur;
    loop {
        if cancel.is_cancelled() {
            break;
        }
        let chunk = SLICE.min(left);
        if chunk.is_zero() {
            break;
        }
        std::thread::sleep(chunk);
        left -= chunk;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

    const MAX: u32 = MAX_RETRIES;
    const VENICE: &str = "api.venice.ai";

    fn transport(message: &str) -> AttemptResult {
        AttemptResult::Failed(LlmError::Http(message.into()))
    }

    fn status(code: u16) -> AttemptResult {
        AttemptResult::Failed(LlmError::Api {
            status: code,
            body: String::new(),
        })
    }

    fn no_route(host: &str) -> AttemptResult {
        AttemptResult::Failed(LlmError::Unreachable {
            host: host.into(),
            message: "tcp connect error: Network is unreachable".into(),
        })
    }

    /// 已经花掉 `retried` 次有界重试，且没有连接失败。
    const fn after(retried: u32) -> Attempts {
        Attempts {
            retried,
            unreachable: 0,
        }
    }

    /// 回复读到一半时连接断掉，驱动看到的正是用户报告里那段原话。
    fn dropped_reply() -> AttemptResult {
        AttemptResult::Failed(LlmError::Http(
            "request or response body error: error reading a body from connection: \
             Connection timed out (os error 110)"
                .into(),
        ))
    }

    fn wait_step(number: u32) -> RetryStep {
        RetryStep::Retry {
            number,
            wait: retry_backoff(number),
        }
    }

    fn outage_step(attempt: u32, wait: Duration) -> RetryStep {
        RetryStep::AwaitConnection {
            attempt,
            wait,
            host: VENICE.into(),
        }
    }

    // ---- 判定与策略 ----

    #[test]
    fn transport_and_unreachable_failures_are_retryable() {
        assert!(is_retryable(&LlmError::Http(
            "error sending request".into()
        )));
        assert!(is_retryable(&LlmError::Unreachable {
            host: VENICE.into(),
            message: "refused".into(),
        }));
    }

    #[test]
    fn transient_statuses_are_retryable() {
        let codes = [504, 429, 408, 503, 500, 502];
        for code in codes {
            let err = LlmError::Api {
                status: code,
                body: String::new(),
            };
            assert!(is_retryable(&err), "HTTP {code} should retry");
        }
    }

    #[test]
    fn client_errors_and_non_transport_failures_are_not() {
        for code in [422, 404, 403, 401, 400] {
            let err = LlmError::Api {
                status: code,
                body: String::new(),
            };
            assert!(!is_retryable(&err), "HTTP {code} should not retry");
        }
        // 解码错误和主动取消都不该被当作网络抖动。
        assert!(!is_retryable(&LlmError::Cancelled));
        assert!(!is_retryable(&LlmError::Decode("bad shape".into())));
    }

    #[test]
    fn the_retry_backoff_doubles_and_caps() {
        let expected = [
            (1, Duration::from_millis(500)),
            (2, Duration::from_secs(1)),
            (3, Duration::from_secs(2)),
        ];
        for (step, wait) in expected {
            assert_eq!(retry_backoff(step), wait);
        }
        // 再往后的重试不会越过上限（也不会溢出）。
        assert!(retry_backoff(100) <= Duration::from_secs(8));
        assert_eq!(retry_backoff(u32::MAX), BACKOFF_CAP);
    }

    #[test]
    fn the_offline_backoff_doubles_to_a_low_cap() {
        // 上限故意设得低：网络恢复后这一轮应在几秒内接上，而断网期间失败的
        // 连接几乎不花成本。
        let expected = [
            (1, Duration::from_secs(1)),
            (2, Duration::from_secs(2)),
            (3, Duration::from_secs(4)),
            (4, OFFLINE_BACKOFF_CAP),
            (100, OFFLINE_BACKOFF_CAP),
        ];
        for (attempt, wait) in expected {
            assert_eq!(offline_backoff(attempt), wait, "attempt {attempt}");
        }
        assert!(OFFLINE_BACKOFF_CAP <= Duration::from_secs(5));
    }

    #[test]
    fn an_unreachable_host_is_waited_for_not_charged_a_retry() {
        assert_eq!(
            next_step(&no_route(VENICE), after(0), false, MAX),
            outage_step(1, offline_backoff(1))
        );
    }

    #[test]
    fn the_wait_for_a_connection_is_unbounded() {
        // 预算花光、又接连失败一百次连接之后，答案仍然是继续等——预算留给
        // 应答很糟的主机，而不是连不上的主机（见
        // `docs/providers/offline.md`）。
        let attempts = Attempts {
            retried: MAX,
            unreachable: 100,
        };
        assert_eq!(
            next_step(&no_route(VENICE), attempts, false, MAX),
            outage_step(101, OFFLINE_BACKOFF_CAP)
        );
    }

    #[test]
    fn retries_turned_off_surface_a_lost_connection_at_once() {
        // `Error retry` 为 0 意味着永不重试——断连也不例外。
        assert_eq!(
            next_step(&no_route(VENICE), after(0), false, 0),
            RetryStep::Proceed
        );
    }

    #[test]
    fn a_connection_lost_after_content_streamed_is_surfaced() {
        // 只有没有输出过内容的请求才能重发；字节流出后再断掉会重复内容
        // （这是有界规则的另一半）。
        assert_eq!(
            next_step(&no_route(VENICE), after(0), true, MAX),
            RetryStep::Proceed
        );
    }

    #[test]
    fn a_content_free_transport_failure_takes_the_first_retry() {
        assert_eq!(
            next_step(&transport("boom"), after(0), false, MAX),
            wait_step(1)
        );
    }

    #[test]
    fn a_reply_whose_connection_dropped_is_restarted() {
        // 内容已经流出，重发本会重复——除非重试先把它撤回，而 `Retrying`
        // 正是这一播报（见 `docs/providers/offline.md` 的
        // *A connection lost mid-reply*）。编号和退避与普通重试相同。
        assert_eq!(
            next_step(&dropped_reply(), after(0), true, MAX),
            wait_step(1)
        );
    }

    #[test]
    fn restarting_a_dropped_reply_spends_the_bounded_budget() {
        // 每次重启都从第一个 token 重新生成这一轮：预算照常限制次数，
        // 而 `0` 仍然表示永不重试。
        assert_eq!(
            next_step(&dropped_reply(), after(MAX), true, MAX),
            RetryStep::Proceed
        );
        assert_eq!(
            next_step(&dropped_reply(), after(0), true, 0),
            RetryStep::Proceed
        );
    }

    #[test]
    fn a_failure_the_provider_reported_mid_reply_is_surfaced() {
        // 只有断开连接才会重启回复：提供方在流内发来的错误、或无法解码的
        // 响应体，都是信息，照旧连同已有部分一起抛出。
        let in_band = AttemptResult::Failed(LlmError::Api {
            status: 0,
            body: "Model unloaded.".into(),
        });
        assert_eq!(next_step(&in_band, after(0), true, MAX), RetryStep::Proceed);
        let bad_frame = AttemptResult::Failed(LlmError::Decode("bad frame".into()));
        assert_eq!(
            next_step(&bad_frame, after(0), true, MAX),
            RetryStep::Proceed
        );
    }

    #[test]
    fn no_retry_once_the_budget_is_exhausted() {
        assert_eq!(
            next_step(&transport("boom"), after(MAX), false, MAX),
            RetryStep::Proceed
        );
    }

    #[test]
    fn a_non_retryable_error_is_not_retried() {
        assert_eq!(
            next_step(&status(401), after(0), false, MAX),
            RetryStep::Proceed
        );
    }

    #[test]
    fn success_and_cancel_proceed() {
        for outcome in [AttemptResult::Ok, AttemptResult::Cancelled] {
            assert_eq!(
                next_step(&outcome, after(0), false, MAX),
                RetryStep::Proceed
            );
        }
    }

    // ---- 驱动测试 ----

    /// 空等待，让驱动测试不必真的睡。
    fn no_wait(_: Duration, _: &CancelToken) {}

    /// 一次退避就把取消标志点亮，模拟用户按 Esc。
    fn cancel_on_wait(_: Duration, cancel: &CancelToken) {
        cancel.cancel();
    }

    /// 一次封装的驱动运行：记录尝试次数，并把通道里的事件按序收集起来。
    struct Outcome {
        calls: u32,
        events: Vec<StreamEvent>,
    }

    /// `body` 收到从 1 起算的尝试序号和发送端；返回值照 `run_stream` 的约定。
    fn drive<F, S>(max: u32, mut body: F, sleep: S) -> Outcome
    where
        F: FnMut(u32, &UnboundedSender<StreamEvent>) -> (AttemptResult, bool),
        S: Fn(Duration, &CancelToken),
    {
        let (tx, mut rx) = unbounded_channel::<StreamEvent>();
        let cancel = CancelToken::new();
        let mut calls = 0u32;
        run_stream(
            &tx,
            &cancel,
            max,
            || {
                calls += 1;
                body(calls, &tx)
            },
            sleep,
        );
        Outcome {
            calls,
            events: std::iter::from_fn(|| rx.try_recv().ok()).collect(),
        }
    }

    /// 用默认的空等待跑一轮。
    fn drive_now<F>(max: u32, body: F) -> Outcome
    where
        F: FnMut(u32, &UnboundedSender<StreamEvent>) -> (AttemptResult, bool),
    {
        drive(max, body, no_wait)
    }

    fn retrying(number: u32) -> StreamEvent {
        StreamEvent::Retrying {
            attempt: number,
            max: MAX,
        }
    }

    fn offline(attempt: u32) -> StreamEvent {
        StreamEvent::Offline {
            host: VENICE.into(),
            attempts: attempt,
        }
    }

    fn chunk(text: &str) -> StreamEvent {
        StreamEvent::Chunk(text.into())
    }

    #[test]
    fn a_clean_attempt_sends_stream_done_once() {
        let outcome = drive_now(MAX, |_, tx| {
            let _ = tx.send(chunk("hi"));
            (AttemptResult::Ok, true)
        });
        assert_eq!(outcome.calls, 1);
        assert_eq!(outcome.events, [chunk("hi"), StreamEvent::StreamDone]);
    }

    #[test]
    fn a_content_free_failure_retries_then_succeeds() {
        let outcome = drive_now(MAX, |call, tx| {
            if call > 1 {
                let _ = tx.send(chunk("recovered"));
                (AttemptResult::Ok, true)
            } else {
                (transport("send failed"), false)
            }
        });
        assert_eq!(outcome.calls, 2);
        assert_eq!(
            outcome.events,
            [retrying(1), chunk("recovered"), StreamEvent::StreamDone]
        );
    }

    #[test]
    fn exhausting_the_retries_surfaces_the_error() {
        let outcome = drive_now(MAX, |_, _| (transport("still down"), false));
        assert_eq!(outcome.calls, 1 + MAX, "initial + MAX retries");
        assert_eq!(
            &outcome.events[..MAX as usize],
            [retrying(1), retrying(2), retrying(3)]
        );
        assert!(matches!(outcome.events.last(), Some(StreamEvent::Error(_))));
    }

    #[test]
    fn a_connection_lost_mid_reply_restarts_the_round() {
        // 回复已经开始时连接断了：驱动器播报重试（消费者借此撤回残缺内容），
        // 然后重新发请求；接通的那次完整地流式输出。
        let outcome = drive_now(MAX, |call, tx| match call {
            1 => {
                let _ = tx.send(chunk("Half a rep"));
                (dropped_reply(), true)
            }
            _ => {
                let _ = tx.send(chunk("The whole reply."));
                (AttemptResult::Ok, true)
            }
        });
        assert_eq!(outcome.calls, 2, "the dropped reply was sent again, once");
        assert_eq!(
            outcome.events,
            [
                chunk("Half a rep"),
                retrying(1),
                chunk("The whole reply."),
                StreamEvent::StreamDone,
            ]
        );
    }

    #[test]
    fn a_restarted_attempt_is_judged_on_its_own_output() {
        // 重启撤回了第一次尝试流出的内容，因此没有可重复的东西：第二次尝试
        // 在第一个字节前遇到 503，就像普通无内容失败一样走有界重试。
        let outcome = drive_now(MAX, |call, tx| match call {
            1 => {
                let _ = tx.send(chunk("Half"));
                (dropped_reply(), true)
            }
            2 => (status(503), false),
            _ => {
                let _ = tx.send(chunk("Whole"));
                (AttemptResult::Ok, true)
            }
        });
        assert_eq!(outcome.calls, 3);
        assert_eq!(
            outcome.events,
            [
                chunk("Half"),
                retrying(1),
                retrying(2),
                chunk("Whole"),
                StreamEvent::StreamDone,
            ]
        );
    }

    #[test]
    fn a_reply_that_keeps_dropping_surfaces_the_transport_error() {
        // 每次尝试都断掉的连接会耗光预算，然后说明原因——用传输层自己的措辞，
        // 并和以往一样保留最后一次尝试的残缺内容。
        let outcome = drive_now(MAX, |_, tx| {
            let _ = tx.send(chunk("Half"));
            (dropped_reply(), true)
        });
        assert_eq!(outcome.calls, 1 + MAX);
        let retries = outcome
            .events
            .iter()
            .filter(|event| matches!(event, StreamEvent::Retrying { .. }))
            .count();
        assert_eq!(retries, MAX as usize);
        match outcome.events.last() {
            Some(StreamEvent::Error(message)) => assert!(
                message.ends_with("Connection timed out (os error 110)"),
                "{message}"
            ),
            other => panic!("expected the surfaced error last, got {other:?}"),
        }
    }

    #[test]
    fn a_cancel_during_backoff_stops_silently() {
        let outcome = drive(MAX, |_, _| (transport("down"), false), cancel_on_wait);
        assert_eq!(outcome.calls, 1, "no further attempts after the cancel");
        // 等待前已播报 Retrying；随后取消静默收尾，没有 Error。
        assert_eq!(outcome.events, [retrying(1)]);
    }

    #[test]
    fn a_lost_connection_waits_without_spending_the_budget_and_recovers() {
        // 断网时间比整个有界预算允许的还长，然后网络恢复：请求顺利通过，
        // 每次等待都带连续计数和所等待的主机。
        let outages = MAX + 2;
        let outcome = drive_now(MAX, |call, tx| {
            if call <= outages {
                (no_route(VENICE), false)
            } else {
                let _ = tx.send(chunk("back"));
                (AttemptResult::Ok, true)
            }
        });
        assert_eq!(
            outcome.calls,
            outages + 1,
            "one attempt per outage, then success"
        );
        let mut expected: Vec<StreamEvent> = (1..=outages).map(offline).collect();
        expected.extend([chunk("back"), StreamEvent::StreamDone]);
        assert_eq!(outcome.events, expected);
    }

    #[test]
    fn a_host_that_answers_badly_after_an_outage_takes_the_bounded_retry() {
        // 先断网，之后能连上但报 503：有界重试从第 1 次开始——断网没有花掉
        // 任何预算——而主机一旦有过应答，断网计数就重新开始。
        let outcome = drive_now(MAX, |call, tx| match call {
            1 | 3 => (no_route(VENICE), false),
            2 => (status(503), false),
            _ => {
                let _ = tx.send(chunk("ok"));
                (AttemptResult::Ok, true)
            }
        });
        assert_eq!(
            outcome.events,
            [
                offline(1),
                retrying(1),
                offline(1),
                chunk("ok"),
                StreamEvent::StreamDone,
            ]
        );
    }

    #[test]
    fn a_cancel_while_waiting_for_the_connection_stops_silently() {
        // 离线时按 Esc：不再尝试，也没有 Error——结局由循环的中断路径处理
        // （提交内容会被交还）。
        let outcome = drive(MAX, |_, _| (no_route(VENICE), false), cancel_on_wait);
        assert_eq!(outcome.calls, 1);
        assert_eq!(outcome.events, [offline(1)]);
    }

    #[test]
    fn with_retries_off_a_lost_connection_is_the_surfaced_error() {
        let outcome = drive_now(0, |_, _| (no_route(VENICE), false));
        assert_eq!(outcome.calls, 1, "never retried");
        match outcome.events.as_slice() {
            [StreamEvent::Error(message)] => assert!(
                message.starts_with("could not reach api.venice.ai"),
                "{message}"
            ),
            other => panic!("expected the surfaced error alone, got {other:?}"),
        }
    }

    #[test]
    fn a_non_retryable_failure_surfaces_immediately() {
        let outcome = drive_now(MAX, |_, _| {
            (
                AttemptResult::Failed(LlmError::Api {
                    status: 401,
                    body: "bad key".into(),
                }),
                false,
            )
        });
        assert_eq!(outcome.calls, 1, "an auth error is not retried");
        assert!(matches!(outcome.events.as_slice(), [StreamEvent::Error(_)]));
    }
}
