//! `!` 命令的执行器：一条本地命令，当作一个回合来跑。
//!
//! 整个模块只为一件事存在——[`spawn_shell_command`]：后台线程执行
//! `sh -c {command}`，并把结果以 `ToolEnd` / `StreamDone` 这对事件发回**回复通道**。
//! 走模型回复同一条通道，是状态条、Esc 中断、重绘与 Ctrl+B 转后台能在 `!` 命令上
//! 直接生效的原因——别处一行特判都不需要（`docs/input/shell-command.md`）。
//!
//! 三条规则，各来自一个真实缺陷：
//!
//! - **绝不在管道上阻塞。** 两条管道各由自己的线程抽干（[`pump_pipe`]），
//!   否则输出多的命令会写满缓冲区后永远挂住。
//! - **给内存设上限。** 等待循环**保留**的字节边到边裁（[`Capped`]），
//!   `! tree ~/` 也就撑不起 RSS；被丢掉的尾巴不再回来，单元格用一个 `…` 说明。
//! - **杀进程组，不是杀子进程。** 命令若把什么放到后台，管道会被它握着，
//!   因此每条退出路径都经过 [`kill_group`]。
//!
//! 这是 I/O 边界代码，由 `scripts/smoke.sh`（Phase 19）验证。底部那对
//! 「抽干 + 截断」是读取器无关的纯逻辑，所以另有单元测试（见 tests）。

use std::io;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use zeroth::background::BackgroundRegistry;
use zeroth::stream::{CancelToken, StreamEvent};

/// 等待循环轮询子进程的频率——短到 Esc 能迅速杀掉它。
pub(crate) const SHELL_POLL_INTERVAL: Duration = Duration::from_millis(20);

/// 退出路径等待执行器看到取消并杀掉、回收子进程的上限。有界，卡住的 kill
/// 拖不住退出；又明显高于 [`SHELL_POLL_INTERVAL`] 加上 kill/wait 的开销。
pub(crate) const SHELL_QUIT_KILL_WINDOW: Duration = Duration::from_millis(250);

/// 一条 `!` 命令最多在内存里留这么多字节，其余抽干即丢（单元格补一个 `…`）。
/// 这样峰值内存有界，`tree ~/` 之类的输出撑不爆 RSS——早先「把完整输出存文件」
/// 的做法仍然会先读进内存，正是要避免的（codex 同样在内存里截断）。
/// 见 `docs/input/shell-command.md`。
const SHELL_OUTPUT_MAX_BYTES: usize = 100_000;

/// 抽一次管道读到 EOF，把原始字节块交给等待循环按到达顺序合并。
/// 接收端已断开时提前收手。
fn pump_pipe(mut pipe: impl io::Read, sink: &std::sync::mpsc::Sender<Vec<u8>>) {
    let mut scratch = vec![0u8; 64 * 1024];
    loop {
        match pipe.read(&mut scratch) {
            // EOF
            Ok(0) => break,
            Ok(read) => {
                if sink.send(scratch[..read].to_vec()).is_err() {
                    break;
                }
            }
            // 信号打断了这一次读：重试，不能当作 EOF。
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
}

/// 有上限的输出缓冲：超过 `limit` 的部分丢掉并记下「截断过」。
/// 无论命令吐多少字节，占用都不超过 `limit`。
#[derive(Debug)]
struct Capped {
    bytes: Vec<u8>,
    limit: usize,
    overflowed: bool,
}

impl Capped {
    fn new(limit: usize) -> Self {
        Self {
            bytes: Vec::new(),
            limit,
            overflowed: false,
        }
    }

    /// 并入一块输出。放不下的部分被丢弃；只要丢过任何字节就置位。
    fn push(&mut self, chunk: &[u8]) {
        if self.bytes.len() >= self.limit {
            if !chunk.is_empty() {
                self.overflowed = true;
            }
            return;
        }
        let room = self.limit - self.bytes.len();
        let take = room.min(chunk.len());
        self.bytes.extend_from_slice(&chunk[..take]);
        if take < chunk.len() {
            self.overflowed = true;
        }
    }

    fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }
}

/// 杀掉 `!` 命令的整个进程组，再回收直接子进程。同
/// `llm::exec` 的做法：crate 禁用 `unsafe`，所以交给 shell 的 `kill -KILL -pgid`。
/// 尽力而为。
fn kill_group(child: &mut std::process::Child) {
    #[cfg(unix)]
    {
        let pgid = child.id();
        let _ = std::process::Command::new("sh")
            .arg("-c")
            .arg(format!("kill -KILL -{pgid} 2>/dev/null"))
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// 在后台线程里以 `sh -c` 执行 `command`，结果以 `ToolEnd` / `StreamDone`
/// 发回回复通道（命令本身早已由
/// [`App::begin_shell`](zeroth::app::App::begin_shell) 显示为运行中的工具）。
///
/// 两个读取线程抽干 stdout/stderr，原始块由等待循环按**到达顺序**并入有上限的
/// 缓冲（[`Capped`]）；循环轮询 `cancel`，于是 Esc 会杀掉并回收子进程；也轮询
/// 注册表的 Ctrl+B 闩，于是运行中的命令能被**转进后台**，改以
/// `ToolBackgrounded` 收尾（`docs/tools/background.md`）。子进程自成一个进程组
/// （与模型的 bash 执行器一致），所以 kill 连它放到后台的孙进程一起收。
///
/// 非零退出会追加 `[exit status: N]` 并把单元格判红。
pub(crate) fn spawn_shell_command(
    command: String,
    tx: tokio::sync::mpsc::UnboundedSender<StreamEvent>,
    cancel: CancelToken,
    registry: BackgroundRegistry,
) -> JoinHandle<()> {
    std::thread::spawn(move || {
        // 在这个命令开始**之前**按下的 Ctrl+B 不属于任何东西。
        registry.clear_background_request();

        // 用户的凭据（docs/state/secrets.md）：命令里的占位符以它的值执行——
        // 那是唯一一份持有该值的副本——而单元格、历史与 Ctrl+B 交接保留命令
        // 的字面写法。占位符指向未保存的名字时什么也不跑：单元格会说明有哪些
        // 凭据。
        let secrets = registry.secrets().cloned();
        let expanded = match secrets
            .as_ref()
            .map(|secrets| secrets.expand_checked(&command))
        {
            Some(Err(refusal)) => {
                emit(
                    &tx,
                    StreamEvent::ToolEnd {
                        call_id: None,
                        output: refusal,
                        ok: false,
                        truncated: false,
                        run: zeroth::stream::ToolRun::refused(
                            zeroth::stream::ToolErrorKind::ToolError,
                        ),
                    },
                );
                emit(&tx, StreamEvent::StreamDone);
                return;
            }
            Some(Ok(expanded)) => Some(expanded),
            None => None,
        };

        // 会话的 `/cd` 目录（docs/state/change-directory.md）：与模型工具读的是
        // 同一个句柄，于是 `! pwd` 和 `bash` 调用对「工作在哪儿」永远不会各说各话。
        let dir = registry.work_dir();
        // 进程组与终端归属（以及 stdio）都来自 `subprocess::spawn_detached_shell`：
        // 自成进程组，kill（Esc、退出、注册表）能收掉整棵树；没有控制终端，
        // 于是密码提示（`! sudo …`）会快速失败，而不是盖在 TUI 上写。
        let mut child = match zeroth::subprocess::spawn_detached_shell_in(
            registry.detach_helper().as_deref(),
            expanded.as_deref().unwrap_or(&command),
            &dir,
        ) {
            Ok(child) => child,
            Err(err) => {
                emit(
                    &tx,
                    StreamEvent::ToolEnd {
                        call_id: None,
                        output: zeroth::i18n::tui::shell_command_failed(&err.to_string()),
                        ok: false,
                        truncated: false,
                        run: zeroth::stream::ToolRun::refused(
                            zeroth::stream::ToolErrorKind::ToolError,
                        ),
                    },
                );
                emit(&tx, StreamEvent::StreamDone);
                return;
            }
        };

        // 两条管道各在自己的线程上抽干：写得多的命令不会因为缓冲区满而阻塞
        // （从而永远退不出去）；下面的循环只**保留**有上限的量。
        let (chunk_tx, chunk_rx) = std::sync::mpsc::channel::<Vec<u8>>();
        // 两条管道类型不同，各起一个抽干线程；句柄丢掉即分离，线程读到 EOF
        // 自然结束。
        let mut drains = Vec::new();
        if let Some(stdout) = child.stdout.take() {
            let sink = chunk_tx.clone();
            drains.push(std::thread::spawn(move || pump_pipe(stdout, &sink)));
        }
        if let Some(stderr) = child.stderr.take() {
            let sink = chunk_tx.clone();
            drains.push(std::thread::spawn(move || pump_pipe(stderr, &sink)));
        }
        drop(chunk_tx);
        drop(drains);

        // 命令的运行时长，从 spawn 到退出——rollout 的 `tool` 行记的就是它。
        let started = Instant::now();
        let elapsed = || Some(zeroth::stream::ToolRun::millis(started.elapsed()));
        let mut output = Capped::new(SHELL_OUTPUT_MAX_BYTES);

        // 等子进程；轮询是为了让 Esc（cancel）与 Ctrl+B 能及时生效。
        let status = loop {
            while let Ok(chunk) = chunk_rx.try_recv() {
                output.push(&chunk);
            }
            if cancel.is_cancelled() {
                // 中断路径（App::interrupt_turn）从这里接管 UI：把工具判失败、
                // 提交提示。杀掉整个组（否则被重新挂到别处的孙进程会握着管道），
                // 什么也不发，立即返回，好让退出路径的有界等待尽快解开。抽干
                // 线程会在 EOF 处自行结束。
                kill_group(&mut child);
                return;
            }
            // Ctrl+B：运行中把这一趟交给后台注册表——它重放已读到的内容，
            // 并继续从我们的管道通道流式收取。单元格判为已转后台；shell 回合
            // 照常无摘要收尾（docs/tools/background.md）。
            if registry.take_background_request() {
                let task = registry.adopt(
                    &command,
                    None,
                    false,
                    child,
                    chunk_rx,
                    output.into_bytes(),
                );
                emit(
                    &tx,
                    StreamEvent::ToolBackgrounded {
                        call_id: None,
                        id: task.id.clone(),
                        output: zeroth::i18n::tui::shell_moved_background().to_string(),
                        run: zeroth::stream::ToolRun {
                            duration_ms: elapsed(),
                            ..zeroth::stream::ToolRun::default()
                        },
                    },
                );
                emit(&tx, StreamEvent::StreamDone);
                return;
            }
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => match chunk_rx.recv_timeout(SHELL_POLL_INTERVAL) {
                    Ok(chunk) => output.push(&chunk),
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                    // 两个读取线程都已结束，但子进程还在跑：让出一小会儿。
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                        std::thread::sleep(SHELL_POLL_INTERVAL);
                    }
                },
                Err(err) => {
                    kill_group(&mut child);
                    emit(
                        &tx,
                        StreamEvent::ToolEnd {
                            call_id: None,
                            output: zeroth::i18n::tui::shell_wait_failed(&err.to_string()),
                            ok: false,
                            truncated: false,
                            run: zeroth::stream::ToolRun {
                                duration_ms: elapsed(),
                                ..zeroth::stream::ToolRun::refused(
                                    zeroth::stream::ToolErrorKind::ToolError,
                                )
                            },
                        },
                    );
                    emit(&tx, StreamEvent::StreamDone);
                    return;
                }
            }
        };

        // 即使干净退出，也要收掉命令放到后台的东西——它握着管道，曾让单元格
        // 一直等到那个掉队进程死掉；随后把读取线程还留在缓冲里的字节吸收掉
        // （组没了之后它们就到了 EOF）。
        kill_group(&mut child);
        while let Ok(chunk) = chunk_rx.recv_timeout(SHELL_POLL_INTERVAL) {
            output.push(&chunk);
        }

        // 终端上会看到的样子（`pty::fold`）：`\r` 进度条只留最后一帧，颜色转义
        // 消失——单元格与模型读的是文本，不是画它的那些帧
        // （docs/input/shell-command.md）。UTF-8 有损：命令可能吐非 UTF-8 字节，
        // 截断也可能切开一个多字节字符（→ 一个 U+FFFD）。
        let mut fold = zeroth::pty::fold::Fold::with_line_cap(SHELL_OUTPUT_MAX_BYTES);
        fold.feed(&output.bytes);
        let truncated = output.overflowed || fold.overflowed();
        let mut text = fold.finish();
        // …读之前先脱敏，因为被截断时值只会留下前半段
        // （docs/state/secrets.md）。
        if let Some(secrets) = &secrets {
            text = if truncated {
                secrets.redact_cut_tail(&text)
            } else {
                secrets.redact(&text)
            };
        }
        let ok = status.success();
        if !ok {
            let code = status.code().map_or_else(|| "signal".to_string(), |c| c.to_string());
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(&zeroth::i18n::tui::shell_exit_status(&code));
        }
        emit(
            &tx,
            StreamEvent::ToolEnd {
                call_id: None,
                output: text,
                ok,
                truncated,
                run: zeroth::stream::ToolRun {
                    exit_code: status.code(),
                    duration_ms: elapsed(),
                    error_kind: (!ok).then_some(zeroth::stream::ToolErrorKind::ToolError),
                },
            },
        );
        emit(&tx, StreamEvent::StreamDone);
    })
}

/// 发一条事件，接收端已经走了就安静放弃（退出路径上很常见）。
fn emit(tx: &tokio::sync::mpsc::UnboundedSender<StreamEvent>, event: StreamEvent) {
    let _ = tx.send(event);
}

#[cfg(test)]
mod tests {
    use std::io;

    use super::{Capped, pump_pipe};

    /// 每次 `read` 只交出一块（远小于抽干的 64 KiB 缓冲，因此每块都整块到达），
    /// 然后 EOF——让测试精确控制输入怎样跨读切分。
    struct ChunkedReader {
        chunks: Vec<Vec<u8>>,
        served: usize,
    }

    impl ChunkedReader {
        fn new(chunks: &[&[u8]]) -> Self {
            Self {
                chunks: chunks.iter().map(|c| c.to_vec()).collect(),
                served: 0,
            }
        }
    }

    impl io::Read for ChunkedReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let Some(chunk) = self.chunks.get(self.served) else {
                return Ok(0); // 最后一块之后：EOF
            };
            self.served += 1;
            let n = chunk.len().min(buf.len());
            buf[..n].copy_from_slice(&chunk[..n]);
            Ok(n)
        }
    }

    /// 第一次读返回 `Interrupted`（读的中途来了信号），第二次交出数据，然后 EOF。
    struct InterruptedOnce {
        data: Vec<u8>,
        calls: usize,
    }

    impl io::Read for InterruptedOnce {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.calls += 1;
            match self.calls {
                1 => Err(io::Error::from(io::ErrorKind::Interrupted)),
                2 => {
                    let n = self.data.len().min(buf.len());
                    buf[..n].copy_from_slice(&self.data[..n]);
                    Ok(n)
                }
                _ => Ok(0),
            }
        }
    }

    /// 让 `reader` 走一遍执行器等待循环用的「抽干 + 截断」。
    fn drained(reader: impl io::Read, limit: usize) -> (Vec<u8>, bool) {
        let (tx, rx) = std::sync::mpsc::channel();
        pump_pipe(reader, &tx);
        drop(tx);
        let mut capped = Capped::new(limit);
        while let Ok(chunk) = rx.try_recv() {
            capped.push(&chunk);
        }
        let overflowed = capped.overflowed;
        (capped.into_bytes(), overflowed)
    }

    #[test]
    fn nothing_in_nothing_out_and_no_truncation() {
        let (bytes, truncated) = drained(io::Cursor::new(Vec::<u8>::new()), 10);
        assert!(bytes.is_empty());
        assert!(!truncated);
    }

    #[test]
    fn landing_exactly_on_the_limit_is_not_truncation() {
        // 一个字节都没丢，单元格就不该出现 `…`。
        let (bytes, truncated) = drained(io::Cursor::new(vec![b'a'; 10]), 10);
        assert_eq!(bytes, vec![b'a'; 10]);
        assert!(!truncated);
    }

    #[test]
    fn a_single_byte_past_the_limit_cuts_to_the_limit() {
        let (bytes, truncated) = drained(io::Cursor::new(vec![b'a'; 11]), 10);
        assert_eq!(bytes.len(), 10);
        assert!(truncated);
    }

    #[test]
    fn a_cut_inside_one_chunk_keeps_the_head_and_flags_it() {
        // 一次读交出 8 字节，而限额只容 5 个：头部逐字节保留，块内被切，
        // 截断标志置位。
        let (bytes, truncated) = drained(io::Cursor::new(b"abcdefgh".to_vec()), 5);
        assert_eq!(bytes, b"abcde");
        assert!(truncated);
    }

    #[test]
    fn chunks_after_the_limit_are_drained_and_discarded() {
        // 第一块正好落在限额上（没有块内截断），于是只有「继续抽干」这一步
        // 才能把后面的块标记为已丢。
        let mut reader = ChunkedReader::new(&[b"abcd", b"efgh", b"ijkl"]);
        let (bytes, truncated) = drained(&mut reader, 4);
        assert_eq!(bytes, b"abcd");
        assert!(truncated);
        // …而且读取器确实被抽到了 EOF（子进程才不会因为管道满而阻塞），
        // 不是限额一满就丢下不管。
        assert_eq!(reader.served, 3);
    }

    #[test]
    fn input_bigger_than_the_read_buffer_is_drained_over_several_reads() {
        // 大于抽干的 64 KiB，跨若干次真实读取；只留前 `limit` 个字节。
        let (bytes, truncated) = drained(io::Cursor::new(vec![b'x'; 200_000]), 100);
        assert_eq!(bytes, vec![b'x'; 100]);
        assert!(truncated);
    }

    #[test]
    fn an_interrupted_read_is_retried_not_taken_as_eof() {
        let reader = InterruptedOnce {
            data: b"abc".to_vec(),
            calls: 0,
        };
        let (bytes, truncated) = drained(reader, 10);
        assert_eq!(bytes, b"abc");
        assert!(!truncated);
    }
}
