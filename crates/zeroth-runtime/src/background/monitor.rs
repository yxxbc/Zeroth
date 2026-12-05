//! 后台任务的监视线程：子进程输出、终端探测与进程组信号。

use super::*;

/// 任务进程的接线方式：管道（stdout/stderr，stdin 指向
/// `/dev/null`），或自带终端并为输入附带一个写入器。
pub(super) enum Terminal {
    Pipe,
    Tty {
        input: mpsc::Sender<WriteOp>,
        terminal: File,
    },
}

/// 监视线程对注册表的访问，捆绑在一起。
pub(super) struct MonitorHandle {
    pub(super) registry: BackgroundRegistry,
    pub(super) id: String,
    pub(super) io: Arc<SessionIo>,
    /// TTY 会话的写入器——终端查询回复的去向。
    pub(super) input: Option<mpsc::Sender<WriteOp>>,
    /// TTY 会话的终端，用于读取程序是如何读取它的
    /// （[`MonitorHandle::refresh_line_mode`]）。
    pub(super) terminal: Option<File>,
}

impl MonitorHandle {
    /// 接管子进程直到其结束：合并并转发输出、轮询 kill 令牌，并报告退出。
    /// 被接管命令的 `prior` 输出——前台运行器在交接前读取的内容——先行进入
    /// 与其余部分相同的折叠流程。参见模块文档。
    pub(super) fn run(
        self,
        mut child: Child,
        prior: Vec<u8>,
        chunk_rx: mpsc::Receiver<Vec<u8>>,
        kill: CancelToken,
        mut file: Option<File>,
    ) {
        let mut fold = crate::pty::fold::Fold::new();
        let mut screen = ScreenPacer::default();
        let mut probe = self.prober(child.id());
        if !prior.is_empty() {
            self.replay(&prior, &mut fold, file.as_mut());
        }
        let status = loop {
            while let Ok(chunk) = chunk_rx.try_recv() {
                self.absorb(&chunk, &mut fold, file.as_mut(), &mut screen);
            }
            if kill.is_cancelled() {
                kill_group(child.id());
            }
            match child.try_wait() {
                Ok(Some(status)) => {
                    // 命令启动后留在运行的进程（`server
                    // & …`）会在下面随之停止：报告会告诉模型
                    // 如何让一个进程持续运行（docs/tools/bash-tools.md）。
                    if crate::subprocess::group_outlives(&child) {
                        self.io.set_stranded();
                    }
                    break Some(status);
                }
                Ok(None) => match chunk_rx.recv_timeout(MONITOR_POLL_INTERVAL) {
                    Ok(chunk) => self.absorb(&chunk, &mut fold, file.as_mut(), &mut screen),
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        self.refresh_line_mode();
                        self.send_screen(&mut screen, true);
                        if let Some(probe) = probe.as_mut() {
                            probe.refresh(&self.io);
                        }
                        // 在屏幕之后：事件循环从它已经拥有的屏幕上
                        // 读取该问题。
                        if self.input.is_some() && self.io.take_unseen_prompt(WAITING_NOTICE_QUIET)
                        {
                            let _ = self.registry.events.send(BgEvent::Waiting {
                                id: self.id.clone(),
                            });
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        std::thread::sleep(MONITOR_POLL_INTERVAL);
                    }
                },
                Err(_) => break None,
            }
        };
        // 回收任何仍持有管道的残留进程（组 kill 是幂等的），
        // 然后冲刷读取器仍缓冲的内容以及未写完的那一行。
        // 终端的最后输出可能比退出晚一瞬——其读取器会在程序关闭它之后
        // 排空 master——因此 TTY 会话在记录退出前会给它这一瞬间。
        kill_group(child.id());
        let _ = child.kill();
        let _ = child.wait();
        let settle_until = std::time::Instant::now() + TTY_DRAIN_GRACE;
        loop {
            match chunk_rx.recv_timeout(MONITOR_POLL_INTERVAL) {
                Ok(chunk) => self.absorb(&chunk, &mut fold, file.as_mut(), &mut screen),
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if self.input.is_none() || std::time::Instant::now() >= settle_until {
                        break;
                    }
                }
            }
        }
        self.send_output(fold.finish());
        let code = status.and_then(|s| s.code());
        let (rest, finish) = self.io.finish(code);
        if self.input.is_some() {
            if let Some(f) = file.as_mut() {
                let _ = f.write_all(rest.as_bytes());
            }
            self.send_screen(&mut screen, true);
        }
        let mut inner = self.registry.inner.lock().expect("registry lock");
        match finish {
            // 没有人在等待该退出：现在以未观察状态报告它。
            Finish::Now => {
                let task = inner.tasks.remove(&self.id);
                let killed = task.as_ref().is_some_and(|task| task.killed);
                // 与任务移除处于同一把锁中：配套调用绝不会
                // 发现会话已消失而其退出无处可认领。
                if let Some(task) = task.filter(|_| self.io.announced()) {
                    inner.remember_ended(
                        &self.id,
                        EndedSession {
                            code,
                            killed,
                            observed: false,
                            reader: task.launch.origin.as_ref().map(|o| o.agent_id.clone()),
                        },
                    );
                    inner.push_unread_exit(
                        self.id.clone(),
                        UnreadExit {
                            io: Arc::clone(&self.io),
                            command: task.launch.command,
                            code,
                            killed,
                            owner: task.launch.origin.map(|o| o.agent_id),
                            note: ExitNote::Unposted,
                        },
                    );
                }
                drop(inner);
                if self.io.announced() {
                    let _ = self.registry.events.send(BgEvent::Exited {
                        id: self.id,
                        code,
                        killed,
                        observed: false,
                    });
                }
            }
            // 某个 `bash_session` 调用正在等待：它会报告该退出并
            // 将其终结（`BackgroundRegistry::finalize`）。在那之前，
            // 不允许任何 kill 触及该组 id，因为系统可能会复用它。
            Finish::Waiter => {
                if let Some(task) = inner.tasks.get_mut(&self.id) {
                    task.exited = true;
                }
            }
        }
    }

    /// 被接管命令到目前为止的输出——已经在会话中
    /// （[`BackgroundRegistry::register`]）——送往 tee 文件和事件循环的流，
    /// 方式与 [`absorb`](Self::absorb) 发送管道任务输出相同。
    fn replay(&self, chunk: &[u8], fold: &mut crate::pty::fold::Fold, file: Option<&mut File>) {
        if let Some(f) = file {
            let _ = f.write_all(chunk);
        }
        fold.feed(chunk);
        self.send_output(fold.take_settled());
    }

    /// 折叠一个数据块：两个视图（在 TTY 上回答终端的查询）、
    /// tee 文件和事件循环的流。
    fn absorb(
        &self,
        chunk: &[u8],
        fold: &mut crate::pty::fold::Fold,
        file: Option<&mut File>,
        screen: &mut ScreenPacer,
    ) {
        let (replies, committed) = self.io.absorb(chunk);
        let Some(input) = &self.input else {
            // 管道任务：原始字节写入文件（照原样写入的流，
            // 每一个字节），每行结束后按终端显示的样子
            // 送往事件循环。
            if let Some(f) = file {
                let _ = f.write_all(chunk);
            }
            fold.feed(chunk);
            self.send_output(fold.take_settled());
            return;
        };
        // TTY 会话：终端须向程序回复其查询，
        // 文件得到记录中已完成的行（可读文本，而非
        // 转义序列的大杂烩），事件循环得到屏幕。
        if !replies.is_empty() {
            let _ = input.send(WriteOp::Bytes(replies));
        }
        if let Some(f) = file {
            let _ = f.write_all(committed.as_bytes());
        }
        self.refresh_line_mode();
        screen.dirty = true;
        self.send_screen(screen, false);
    }

    /// 告诉会话其程序是如何读取终端的：逐键读取（菜单、编辑器——不是
    /// 将终端保持 raw 的中继，参见 `LineMode::reads_keys`），无论光标
    /// 位于何处都等待按键；关闭回显的整行读取（`LineMode::hides_input`），
    /// 密码提示；或整行读取，任何单键都无法到达——在备用屏幕上绘制的
    /// 显示内容、`gh run watch`（即使程序以 root 运行而探测工具失明，
    /// 这里也都可读，`pty::session`）。在每个输出数据块之后以及每次空闲
    /// 轮询时读取，因此不打印输出就切换的模式会在
    /// [`MONITOR_POLL_INTERVAL`] 内被看到。
    fn refresh_line_mode(&self) {
        #[cfg(unix)]
        if let Some(mode) = self
            .terminal
            .as_ref()
            .and_then(crate::pty::spawn::line_mode)
        {
            self.io.set_line_mode(mode);
        }
    }

    /// TTY 会话的 [`Prober`]：其程序进程及其终端路径。
    /// 管道任务，或没有可命名路径的终端，为 `None`。
    fn prober(&self, pid: u32) -> Option<Prober> {
        #[cfg(unix)]
        {
            let terminal = crate::pty::spawn::terminal_path(self.terminal.as_ref()?)?;
            Some(Prober {
                pid,
                terminal,
                last: None,
                work: crate::pty::probe::Work::default(),
            })
        }
        #[cfg(not(unix))]
        {
            let _ = pid;
            None
        }
    }

    /// 将会话的屏幕发往事件循环——前提是它已改变、会话已通告，
    /// 并且（除非 `now`）上次发送至少是在
    /// [`SCREEN_EVENT_INTERVAL`] 之前。
    fn send_screen(&self, pacer: &mut ScreenPacer, now: bool) {
        if !pacer.dirty || self.input.is_none() || !self.io.announced() {
            return;
        }
        if !now
            && pacer
                .sent
                .is_some_and(|sent| sent.elapsed() < SCREEN_EVENT_INTERVAL)
        {
            return;
        }
        if let Some(text) = self.io.screen_text() {
            let _ = self.registry.events.send(BgEvent::Screen {
                id: self.id.clone(),
                text: self.registry.redact(text),
            });
        }
        pacer.dirty = false;
        pacer.sent = Some(std::time::Instant::now());
    }

    fn send_output(&self, chunk: String) {
        if chunk.is_empty() || !self.io.announced() {
            return;
        }
        // 折叠后的输出以整行到达，因此某一值绝不会
        // 跨越两次发送（docs/state/secrets.md）。
        let _ = self.registry.events.send(BgEvent::Output {
            id: self.id.clone(),
            chunk: self.registry.redact(chunk),
        });
    }
}

/// 当某个调用等待一个安静的会话时，监视线程多久探测一次其程序
/// 阻塞在何处（[`crate::pty::probe`]）——每次做少量 `/proc` 读取。
pub(super) const PROBE_INTERVAL: Duration = Duration::from_millis(200);

/// TTY 会话的监视线程向内核询问其程序阻塞在何处所需的信息
/// （`docs/tools/interactive-shell.md`）。
pub(super) struct Prober {
    /// 会话领导者——所遍历进程树的根。
    pid: u32,
    /// 终端的路径（`/dev/pts/N`），即其进程所持有的那个。
    terminal: PathBuf,
    /// 上次探测运行的时间。
    last: Option<std::time::Instant>,
    /// 上次探测时每个进程已使用的 CPU，下一次探测据此衡量工作量
    /// （[`crate::pty::probe::Work`]）。
    work: crate::pty::probe::Work,
}

impl Prober {
    /// 如果会话需要（[`SessionIo::wants_probe`]）且距上次探测已过
    /// [`PROBE_INTERVAL`]，则进行探测，并记录所见内容。
    fn refresh(&mut self, io: &SessionIo) {
        if !io.wants_probe()
            || self
                .last
                .is_some_and(|last| last.elapsed() < PROBE_INTERVAL)
        {
            return;
        }
        self.last = Some(std::time::Instant::now());
        let epoch = io.probe_epoch();
        let probe = crate::pty::probe::probe(self.pid, &self.terminal, &mut self.work);
        io.set_probe_for(epoch, probe);
    }
}

/// TTY 会话屏幕上次发送的时间，以及此后是否改变过。
#[derive(Default)]
pub(super) struct ScreenPacer {
    sent: Option<std::time::Instant>,
    dirty: bool,
}

/// TTY 会话的监视线程在退出后为终端中残留的输出继续读取的时长——
/// master 会在程序消失后排空。
pub(super) const TTY_DRAIN_GRACE: Duration = Duration::from_millis(150);

/// TTY 会话的写入线程：按顺序处理每个 [`WriteOp`]，直到会话任务被丢弃
/// （通道关闭）或终端拒绝写入（会话已消失）。
pub(super) fn write_terminal(mut terminal: File, ops: &mpsc::Receiver<WriteOp>) {
    while let Ok(op) = ops.recv() {
        let written = match op {
            WriteOp::Bytes(bytes) => terminal.write_all(&bytes).is_ok(),
            WriteOp::Keys { chunks, io } => {
                let typed = type_keys(&mut terminal, &chunks);
                io.typed();
                typed
            }
        };
        if !written {
            break;
        }
    }
    // 永远不会被输入的按键也不算正在输入。
    for op in ops.try_iter() {
        if let WriteOp::Keys { io, .. } = op {
            io.typed();
        }
    }
}

/// 像人打字那样将 `chunks` 输入到 `terminal`
/// （`pty::keys::Pace`）：在程序读取上一次写入后才进行每次写入
/// ——通过终端的输入队列询问（`pty::spawn::InputQueue`）——并且在
/// 队列无法代表程序作答的地方至少间隔 [`KEY_PAUSE`]：无法询问队列，
/// 或中继持有终端（`pty::spawn::LineMode::relays`），在后者的情形下
/// 每个键一落下就被取走并交给视线之外的程序。若程序在
/// [`KEY_READ_WAIT`] 内未读取某次写入，则视为没有在读：其余按键
/// 作为 typeahead 每隔 [`KEY_PAUSE`] 发出。一个后面还有按键的单独 Esc
/// 会超过其读取时间再保持 [`ESC_PAUSE`]。终端拒绝写入时返回 `false`——
/// 会话已消失。
///
/// [`KEY_PAUSE`]: crate::pty::keys::KEY_PAUSE
/// [`KEY_READ_WAIT`]: crate::pty::keys::KEY_READ_WAIT
/// [`ESC_PAUSE`]: crate::pty::keys::ESC_PAUSE
pub(super) fn type_keys(terminal: &mut File, chunks: &[InputChunk]) -> bool {
    use crate::pty::keys::{ESC_PAUSE, KEY_PAUSE, Pace};
    #[cfg(unix)]
    let mut queue = crate::pty::spawn::InputQueue::of(terminal);
    for chunk in chunks {
        if terminal.write_all(&chunk.bytes).is_err() {
            return false;
        }
        if chunk.then == Pace::Last {
            continue;
        }
        let written = std::time::Instant::now();
        #[cfg(unix)]
        let seen = {
            if queue.as_ref().is_some_and(|queue| !read_in_time(queue)) {
                queue = None;
            }
            queue.is_some()
                && !crate::pty::spawn::line_mode(terminal)
                    .is_some_and(crate::pty::spawn::LineMode::relays)
        };
        #[cfg(not(unix))]
        let seen = false;
        if !seen {
            std::thread::sleep(KEY_PAUSE.saturating_sub(written.elapsed()));
        }
        if chunk.then == Pace::Esc {
            std::thread::sleep(ESC_PAUSE);
        }
    }
    true
}

/// 等待程序读取刚输入到 `queue` 终端的内容——队列再次为空
/// （仍在送往队列途中的按键也算在队列中）——若在
/// [`KEY_READ_WAIT`](crate::pty::keys::KEY_READ_WAIT) 内没有读取，或终端
/// 无法作答，则返回 `false`。
#[cfg(unix)]
pub(super) fn read_in_time(queue: &crate::pty::spawn::InputQueue) -> bool {
    let typed = std::time::Instant::now();
    loop {
        match queue.pending() {
            None => return false,
            Some(0) => return true,
            Some(_) if typed.elapsed() >= crate::pty::keys::KEY_READ_WAIT => return false,
            Some(_) => std::thread::sleep(KEY_READ_POLL),
        }
    }
}

/// 将 `pipe` 读到 EOF，转发原始数据块（`llm::exec` 形态）。
/// 接收方挂断时提前停止。
pub(super) fn drain_pipe(mut pipe: impl Read, tx: &mpsc::Sender<Vec<u8>>) {
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        match pipe.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                if tx.send(chunk[..n].to_vec()).is_err() {
                    break;
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
}

/// 在启动任何读/写线程之前准备所有可能失败的句柄。
#[cfg(unix)]
pub(super) fn prepare_pty_handles(
    session: &mut crate::pty::spawn::PtyProcess,
    mut clone: impl FnMut(&File) -> std::io::Result<File>,
) -> Result<(File, File), TtyLaunchError> {
    let handles = (|| Ok((clone(&session.master)?, clone(&session.master)?)))();
    handles.map_err(|err: std::io::Error| {
        stop_untracked_pty(session);
        TtyLaunchError::Refused(format!("failed to set up the command's terminal: {err}"))
    })
}

/// 停止一个在注册前初始化失败的 PTY 会话。进程已经启动，
/// 因此必须在此杀死并回收；若向调用方返回无终端错误，
/// 会使其第二次运行该命令。
#[cfg(unix)]
pub(super) fn stop_untracked_pty(session: &mut crate::pty::spawn::PtyProcess) {
    kill_session(session.child.id(), Some(&session.master));
    kill_group(session.child.id());
    let _ = session.child.kill();
    let _ = session.child.wait();
}

/// 向整个进程组 `pgid` 发送 SIGKILL——`llm::exec` 的做法（本 crate 禁止
/// `unsafe`，因此由 shell 的 POSIX `kill` 内建命令完成；helper `sh`
/// 在自己的组中启动，绝不会向自身发信号）。尽力而为。
#[cfg(unix)]
pub(super) fn kill_group(pgid: u32) {
    signal_group(pgid, "KILL");
}

/// 向整个进程组 `pgid` 发送 `signal`（`kill -s` 接受的名称：`INT`、`KILL`）。
/// 尽力而为。
#[cfg(unix)]
pub(super) fn signal_group(pgid: u32, signal: &str) {
    let _ = Command::new("sh")
        .arg("-c")
        .arg(format!("kill -{signal} -{pgid} 2>/dev/null"))
        .status();
}

/// 向**会话** `sid` 中的所有内容发送 SIGKILL——TTY 会话的各个作业，
/// 交互式 shell 会把它们放进各自的进程组，组 kill 无法触及——
/// 然后是其领导者的进程组。`terminal` 是会话终端的句柄，
/// 由调用方持有直到本函数返回（[`signal_session`]）。
#[cfg(unix)]
pub(super) fn kill_session(sid: u32, terminal: Option<&File>) {
    let path = terminal.and_then(crate::pty::spawn::terminal_path);
    kill_session_with(PKILL, sid, path.as_deref().and_then(terminal_name));
}

/// [`kill_session`] 的变体，其中 `pkill` 是作为 `pkill` 运行的命令。
/// 会话先行：在以其终端命名它的地方（macOS），只有领导者还活着时
/// 才能这样命名——领导者已死的会话没有终端——因此先做组 kill
/// 会让所有其他作业继续运行。
#[cfg(unix)]
pub(super) fn kill_session_with(pkill: &[&str], sid: u32, terminal: Option<&str>) {
    signal_session_with(pkill, sid, terminal, "KILL");
    kill_group(sid);
}

/// 向**会话** `sid` 中的所有内容发送 `signal`——停止请求也能
/// 到达 TTY 会话的作业（`docs/tools/bash-tools.md`）。`terminal` 是会话
/// 终端的句柄，调用方持有它直到本函数返回：只要它仍打开，
/// 它所用的名称就不会传给另一个程序打开的终端。
#[cfg(unix)]
pub(super) fn signal_session(sid: u32, terminal: Option<&File>, signal: &str) {
    let path = terminal.and_then(crate::pty::spawn::terminal_path);
    signal_session_with(PKILL, sid, path.as_deref().and_then(terminal_name), signal);
}

/// 停止操作作为 `pkill` 运行的命令——`PATH` 上的那个。测试则
/// 向 `_with` 形式传入一个替身。
#[cfg(unix)]
pub(super) const PKILL: &[&str] = &["pkill"];

/// [`signal_session`] 的变体，其中 `pkill` 是作为 `pkill` 运行的命令，
/// 会话则以其终端被 `ps -t` 采用的名称表示（`pts/3`、`ttys003`）。
///
/// `pkill -s` 在 `pkill` 支持的地方命名会话：procps、BusyBox 和 BSD 系。
/// macOS 的不支持——Apple 编译它时没有 `-s`，因此请求会话时它会以退出码 2
/// 退出且不发送任何信号——在那里改由会话的终端来命名它：只要领导者还活着，
/// 会话中的每个进程都以该终端作为控制终端，而会话之外的进程则不能。
/// `ps -t` 会列出它们（[`terminal_pids`]）；macOS 的 `pkill -t` 不行，
/// 因为在 macOS 26 上它匹配不到任何东西，尽管 `ps -t` 列出了终端的进程。
/// 若两者都无法作答（没有 `pkill`、没有 `ps`、领导者已消失），则由领导者的
/// 进程组接收信号。三者中只有一个会发送信号，因此没有进程会收到两次信号——
/// 对许多程序而言，第二次 `SIGINT` 意味着*强制退出*。
#[cfg(unix)]
pub(super) fn signal_session_with(pkill: &[&str], sid: u32, terminal: Option<&str>, signal: &str) {
    let named = Command::new(pkill[0])
        .args(&pkill[1..])
        .arg(format!("-{signal}"))
        .args(["-s", &sid.to_string()])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    if pkill_answered(named.ok().and_then(|status| status.code())) {
        return;
    }
    if let Some(pids) = terminal.and_then(terminal_pids)
        && !pids.is_empty()
    {
        signal_pids(&pids, signal);
        return;
    }
    signal_group(sid, signal);
}

/// `ps -t` 为 `path` 处的终端采用的名称：`/dev` 之下的路径
/// （Linux 上为 `pts/3`，macOS 上为 `ttys003`）。不在其下的路径返回
/// `None`，没有 `ps` 能解析。
#[cfg(unix)]
pub(super) fn terminal_name(path: &std::path::Path) -> Option<&str> {
    path.strip_prefix("/dev")
        .ok()?
        .to_str()
        .filter(|name| !name.is_empty())
}

/// 控制终端为 `terminal`（其 [`terminal_name`]）的进程——在会话领导者
/// 存活期间，即该会话的每个进程——如 `ps -t` 所列：内核自身的过滤，
/// procps 和 macOS 的答复相同。当 `ps` 无法作答，或没有列出可匹配的
/// 内容时，为 `None`。
#[cfg(unix)]
pub(super) fn terminal_pids(terminal: &str) -> Option<Vec<u32>> {
    let listing = Command::new("ps")
        .args(["-t", terminal, "-o", "pid="])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    listing
        .status
        .success()
        .then(|| listed_pids(&String::from_utf8_lossy(&listing.stdout)))
}

/// `ps -o pid=` 列表所命名的进程 id，每行一个。
#[cfg(unix)]
pub(super) fn listed_pids(listing: &str) -> Vec<u32> {
    listing
        .lines()
        .filter_map(|line| line.trim().parse().ok())
        .collect()
}

/// 向 `pids` 中的每个进程发送 `signal`（`kill -s` 接受的名称）——
/// 使用 shell 的 `kill`，与 [`signal_group`] 的发送方式相同。自列出以来
/// 已退出的进程会被 `kill` 跳过，不会阻止其余进程。
#[cfg(unix)]
pub(super) fn signal_pids(pids: &[u32], signal: &str) {
    let _ = Command::new("sh")
        .arg("-c")
        .arg(format!("kill -{signal} \"$@\" 2>/dev/null"))
        .arg("sh")
        .args(pids.iter().map(u32::to_string))
        .status();
}

/// `pkill` 是否接受了请求——向匹配项发送了信号（退出码 0），还是
/// 没有找到可发送信号的对象（1）？其他任何情况都表示未完成：
/// 用法错误（2——macOS 的 `pkill` 被要求 `-s`）、失败（3），
/// 或没有可运行的 `pkill`。
#[cfg(unix)]
pub(super) fn pkill_answered(code: Option<i32>) -> bool {
    matches!(code, Some(0 | 1))
}

/// 非 Unix 回退：没有进程组——监视线程自己的 `child.kill()`
/// （经由 kill 令牌）回收直接子进程。
#[cfg(not(unix))]
pub(super) fn kill_group(_pgid: u32) {}

/// 非 Unix 回退：没有可发送信号的进程组。
#[cfg(not(unix))]
pub(super) fn signal_group(_pgid: u32, _signal: &str) {}

/// 非 Unix 回退：没有可清扫的会话。
#[cfg(not(unix))]
pub(super) fn kill_session(_sid: u32, _terminal: Option<&File>) {}

/// 非 Unix 回退：没有可发送信号的会话。
#[cfg(not(unix))]
pub(super) fn signal_session(_sid: u32, _terminal: Option<&File>, _signal: &str) {}
