//! 写报告的那个后台线程——事件循环永远不碰 socket（`docs/architecture/herdr.md`）。
//!
//! [`Reporter::post`] 不阻塞地把报告交给它，它一条一条按顺序写，每条带一个更新的
//! [`super::next_seq`]：只有一个写者，所以每个请求都压过前一个。
//!
//! - **只有最新的报告有意义。** 它从一个单格队列里取：herdr 慢的时候连来一串变化，
//!   最后只剩最新的那条，而不是排在后面慢慢写。
//! - **每次失败都不作声、有时限、会自愈。** 一条请求是一次连接、一行出去一行回来，
//!   受 [`Timing::request_timeout`] 限制；失败的按退避重发，成功的按保活重发——herdr
//!   记住的自报状态并不过期。
//! - **释放放在最后。** [`Reporter::release`] 顶掉还没写出去的任报告，之后不再写任何
//!   东西，退出时最多等一个有限的时长让它落地；`Drop` 也做同样的事，所以循环因错误
//!   中途退出时窗格照样交还。

use std::io;
use std::path::Path;
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime};

use super::{
    FIRST_RETRY, KEEPALIVE, Pane, RELEASE_WAIT, REQUEST_TIMEOUT, Report, next_seq, release_request,
    reply_outcome, report_request,
};

/// [`Reporter`] 的线程怎么按拍子走——应用里用 [`Timing::DEFAULT`]，测试把它缩短，
/// 好看清每一次重发。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timing {
    /// 一次请求写出去、以及读回复，各自最多等多久。
    pub request_timeout: Duration,
    /// 失败请求第一次重发之前的等待；再失败一次翻一倍。
    pub first_retry: Duration,
    /// 什么都没变时，当前报告多久重发一次——也是退避的上限。
    pub keepalive: Duration,
}

impl Timing {
    /// 应用里的节奏：[`REQUEST_TIMEOUT`]、[`FIRST_RETRY`]、[`KEEPALIVE`]。
    pub const DEFAULT: Self = Self {
        request_timeout: REQUEST_TIMEOUT,
        first_retry: FIRST_RETRY,
        keepalive: KEEPALIVE,
    };

    /// 连续失败 `failures` 次之后，worker 隔多久再发当前报告：第一次重试的间隔，
    /// 逐次翻倍，封顶在保活——一次都没失败时也就是保活。之所以没变化也要重发，
    /// 是因为 herdr 手里的自报状态不会过期，而一份被它丢掉的报告（就地升级会丢掉
    /// 第三方 agent 的状态，超时也会丢掉一条请求）如果没人补，就会一直摆错到下一次
    /// 变化为止。重发一份没变的状态不会打扰任何人。
    #[must_use]
    pub fn resend_after(&self, failures: u32) -> Duration {
        if failures == 0 {
            return self.keepalive;
        }
        let doubling = 1u32 << failures.saturating_sub(1).min(16);
        self.first_retry
            .saturating_mul(doubling)
            .min(self.keepalive)
    }
}

/// 能不能往这个 socket 写？只能往 socket，而且只能往本进程自己用户拥有的那个——
/// herdr 的 socket 属于它的所有者，而一条报告可能带着某个权限询问里的命令。
#[must_use]
pub const fn socket_acceptable(is_socket: bool, owner: u32, me: u32) -> bool {
    is_socket && owner == me
}

/// 把一条请求写进 herdr 的 socket，再读回它那一行回复：一条请求一次连接（herdr
/// 自己的模型），写与读各自有时限。
///
/// 非 Unix 平台永远失败：herdr 在那边用命名管道，这套集成不会说。
///
/// # Errors
/// socket 不可写/不是本用户的 socket、连接或读写失败、或者 herdr 拒绝了请求。
pub fn send(socket: &Path, request: &str, timeout: Duration) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::io::{BufRead, Read, Write};
        use std::os::unix::fs::{FileTypeExt, MetadataExt};
        // 用 `symlink_metadata`：绝不跟随符号链接（一条指向别处 socket 的链接就是
        // 把命令交给别人的路子）。
        let entry = std::fs::symlink_metadata(socket)?;
        let me = rustix::process::geteuid().as_raw();
        if !socket_acceptable(entry.file_type().is_socket(), entry.uid(), me) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "not a socket this user owns",
            ));
        }
        let mut stream = std::os::unix::net::UnixStream::connect(socket)?;
        stream.set_write_timeout(Some(timeout))?;
        stream.set_read_timeout(Some(timeout))?;
        let mut line = Vec::with_capacity(request.len() + 1);
        line.extend_from_slice(request.as_bytes());
        line.push(b'\n');
        stream.write_all(&line)?;
        let mut reply = Vec::new();
        io::BufReader::new(stream.take(REPLY_MAX_BYTES)).read_until(b'\n', &mut reply)?;
        reply_outcome(&reply).map_err(io::Error::other)
    }
    #[cfg(not(unix))]
    {
        let _ = (socket, request, timeout);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "herdr support needs a Unix socket",
        ))
    }
}

/// 读回回复的上限——herdr 的回复只有短短一行。
const REPLY_MAX_BYTES: u64 = 64 * 1024;

/// worker 唯一的槽：还没发出去的最新报告，以及排上队的释放。报告从不排队——worker
/// 还没拿到的那个直接被替换——释放之后什么都不再取。
#[derive(Debug, Default)]
pub(super) struct Outbox {
    report: Option<Report>,
    release: bool,
    released: bool,
}

/// worker 手里的一件事。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Job {
    /// 发这份报告。
    Report(Report),
    /// 发释放，然后停下。
    Release,
}

impl Outbox {
    /// 排一份报告，顶掉 worker 还没发出去的那份——herdr 要的是当前状态，不是历史。
    /// 释放已经排上之后一律忽略：排在它后面的报告会替一个正在退出的进程把窗格又认领
    /// 回去。
    pub(super) fn post(&mut self, report: Report) {
        if !self.released {
            self.report = Some(report);
        }
    }

    /// 排上释放，丢掉还没发的报告：最后一件活，只排一次。
    pub(super) fn release(&mut self) {
        if !self.released {
            self.released = true;
            self.release = true;
            self.report = None;
        }
    }

    /// 下一件活：排了释放就是释放，否则是最新的那份报告。
    pub(super) fn take(&mut self) -> Option<Job> {
        if std::mem::take(&mut self.release) {
            return Some(Job::Release);
        }
        self.report.take().map(Job::Report)
    }
}

/// 写报告的那个线程。
#[derive(Debug)]
pub struct Reporter {
    mailbox: Arc<Mailbox>,
    /// worker 干完时发一次信号——释放写完，或者队列没了；由第一次
    /// [`release`](Self::release) 取走。
    done: Option<mpsc::Receiver<()>>,
}

/// worker 要排空的那个槽，连同它的锁与唤醒。
#[derive(Debug, Default)]
struct Mailbox {
    outbox: Mutex<Outbox>,
    ready: Condvar,
}

impl Reporter {
    /// `pane` 的报告线程，按应用的 [`Timing::DEFAULT`]。线程起不来时 `None`。
    #[must_use]
    pub fn spawn(pane: Pane) -> Option<Self> {
        Self::spawn_with(pane, Timing::DEFAULT)
    }

    /// 按 `timing` 跑的 [`spawn`](Self::spawn)。
    #[must_use]
    pub fn spawn_with(pane: Pane, timing: Timing) -> Option<Self> {
        let mailbox = Arc::new(Mailbox::default());
        let (done_tx, done) = mpsc::channel();
        let worker = Arc::clone(&mailbox);
        std::thread::Builder::new()
            .name("herdr".to_string())
            .spawn(move || {
                run_worker(&pane, &worker, timing);
                let _ = done_tx.send(());
            })
            .ok()?;
        Some(Self {
            mailbox,
            done: Some(done),
        })
    }

    /// 把 `report` 交给 worker——不阻塞——顶掉它还没写出去的那份。释放之后忽略。
    pub fn post(&self, report: Report) {
        if let Ok(mut outbox) = self.mailbox.outbox.lock() {
            outbox.post(report);
        }
        self.mailbox.ready.notify_one();
    }

    /// 把窗格交还给 herdr，最多等 `wait` 让 worker 写出去：释放顶掉 worker 还没发的
    /// 报告，之后不再报任何东西。只有第一次调用做事。
    pub fn release(&mut self, wait: Duration) {
        let Some(done) = self.done.take() else {
            return;
        };
        if let Ok(mut outbox) = self.mailbox.outbox.lock() {
            outbox.release();
        }
        self.mailbox.ready.notify_one();
        let _ = done.recv_timeout(wait);
    }
}

impl Drop for Reporter {
    fn drop(&mut self) {
        self.release(RELEASE_WAIT);
    }
}

/// worker：取下一件活去写——或者在重发到点之前没等到新活时，把当前报告再写一遍
/// ——直到释放。
fn run_worker(pane: &Pane, mailbox: &Mailbox, timing: Timing) {
    let mut seq = 0u64;
    let mut current: Option<Report> = None;
    let mut failures = 0u32;
    let mut due = Instant::now() + timing.resend_after(0);
    loop {
        let report = match next_work(mailbox, due, current.is_some()) {
            None => return,
            Some(Work::Post(Job::Release)) => {
                seq = next_seq(seq, unix_micros());
                let request = release_request(pane, seq);
                let _ = send(&pane.socket, &request, timing.request_timeout);
                return;
            }
            Some(Work::Post(Job::Report(report))) => report,
            Some(Work::Resend) => match current.take() {
                Some(report) => report,
                None => continue,
            },
        };
        seq = next_seq(seq, unix_micros());
        let request = report_request(pane, &report, seq);
        // 被拒或超时的按退避重试；送达的歇到保活。
        failures = if send(&pane.socket, &request, timing.request_timeout).is_ok() {
            0
        } else {
            failures.saturating_add(1)
        };
        current = Some(report);
        due = Instant::now() + timing.resend_after(failures);
    }
}

/// worker 接下来做什么。
enum Work {
    /// 写下一件循环排上的活。
    Post(Job),
    /// 把当前报告再写一遍：重发到点时没有新东西。
    Resend,
}

/// 等到有活为止：排上的某件活，或者——`due` 到点且手里还有报告可重复——一次重发。
/// 队列被毒化时返回 `None`（拿锁的 worker 线程 panic 了，已经没有谁需要上报）。
fn next_work(mailbox: &Mailbox, due: Instant, resendable: bool) -> Option<Work> {
    let mut outbox = mailbox.outbox.lock().ok()?;
    loop {
        if let Some(job) = outbox.take() {
            return Some(Work::Post(job));
        }
        let now = Instant::now();
        if resendable && now >= due {
            return Some(Work::Resend);
        }
        outbox = if resendable {
            mailbox.ready.wait_timeout(outbox, due - now).ok()?.0
        } else {
            mailbox.ready.wait(outbox).ok()?
        };
    }
}

/// Unix 纪元以来的微秒数——[`next_seq`] 跟随的时钟，于是同一个窗格里重启的进程能压过
/// 它之前的那个。
fn unix_micros() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_micros()).unwrap_or(u64::MAX)
        })
}
