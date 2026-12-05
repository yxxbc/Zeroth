//! 集成测试：终端中继背后的交互式提示符，用真实执行器跑一遍。
//!
//! 这些 fixture 复现了 Inquirer、Enquirer、prompts 三类库发出的光标隐藏、
//! 菜单折叠与整行擦除序列，因此在 CI 上不需要安装任何 Node 包。
//!
//! 只在 Linux 上编译：中继依赖 `script(1)` 与 Linux 伪终端的语义。

#![cfg(target_os = "linux")]

use std::fs;
use std::process::Command;
use std::sync::mpsc;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use zeroth::background::{BackgroundRegistry, BgEvent};
use zeroth::llm::exec::{RealToolExecutor, ToolExecutor, ToolProgress};
use zeroth::llm::tools::{ToolCallRequest, ToolOutcome};
use zeroth::pty::report::{Frame, Waiting, parse_frame};
use zeroth::stream::CancelToken;

/// 一个临时目录 + 后台注册表 + 真实执行器，凑成一次中继场景。
struct Fixture {
    root: tempfile::TempDir,
    registry: BackgroundRegistry,
    executor: RealToolExecutor,
    _events: UnboundedReceiver<BgEvent>,
}

impl Fixture {
    /// 两个外部程序缺一不可；缺了就返回 `None`，让调用方安静跳过。
    fn new() -> Option<Self> {
        for program in ["python3", "script"] {
            let present = Command::new(program)
                .arg("--version")
                .output()
                .is_ok_and(|output| output.status.success());
            if !present {
                eprintln!("{program} unavailable; skipping relay fixture");
                return None;
            }
        }

        let root = tempfile::tempdir().expect("fixture directory");
        let (events, rx) = unbounded_channel();
        let registry = BackgroundRegistry::new(events, root.path().join("tasks"));
        let executor = RealToolExecutor::new().with_background(registry.clone());
        Some(Self {
            root,
            registry,
            executor,
            _events: rx,
        })
    }

    /// 直接走执行器跑一个工具调用，进度回调留空。
    fn run_tool(&self, name: &str, arguments: Value) -> ToolOutcome {
        self.executor.execute(
            &ToolCallRequest {
                id: name.into(),
                name: name.into(),
                arguments: arguments.to_string(),
            },
            &CancelToken::new(),
            &mut |_| {},
        )
    }

    /// 把 `program` 落成 fixture.py，再套上 `script(1)` 在伪终端里启动。
    fn start_program(&self, program: &str) -> ToolOutcome {
        let path = self.root.path().join("fixture.py");
        fs::write(&path, program).expect("fixture program");
        let inner = format!("python3 {}", quote(&path.to_string_lossy()));
        let command = format!("script -qfec {} /dev/null", quote(&inner));
        self.run_tool("bash", json!({"command": command, "wait": 2}))
    }

    /// 往已启动的会话里打字。
    fn type_into(&self, session: &str, input: &str) -> ToolOutcome {
        self.run_tool("bashsend", json!({"session_id": session, "input": input}))
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.registry.kill_all();
    }
}

/// 单引号安全地包住一段 shell 参数。
fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// 断言输出是“仍在运行”的报告，且等待状态与 `waiting` 一致，返回会话 id。
fn running_session(output: &ToolOutcome, waiting: Waiting) -> String {
    assert!(output.ok, "{}", output.output);
    let frame = output.output.lines().next().and_then(parse_frame);
    match frame {
        Some(Frame::Running {
            session,
            waiting: actual,
        }) => {
            assert_eq!(actual, waiting, "{}", output.output);
            session.to_string()
        }
        other => panic!(
            "expected a running session, got {other:?}: {}",
            output.output
        ),
    }
}

/// 断言程序正常退出（退出码 0）并且走到了 DONE。
fn assert_finished(output: &ToolOutcome) {
    assert!(output.ok, "{}", output.output);
    assert!(
        output.output.starts_with("Exit code: 0\n"),
        "{}",
        output.output
    );
    assert!(output.output.contains("DONE"), "{}", output.output);
}

/// 读一个按键：关掉回显与行缓冲，让 `os.read(0, 1)` 拿到单个字符。
const READ_KEYS: &str = r#"import os, termios
mode = termios.tcgetattr(0)
mode[3] &= ~(termios.ECHO | termios.ICANON)
termios.tcsetattr(0, termios.TCSANOW, mode)
"#;

/// 藏起光标、画一次菜单、回到提示符列，然后等一个键。
const HIDDEN_MENU: &str = r#"os.write(1, b'\x1b[?25l? Choose flavor\r\n> Vanilla\r\n  Chocolate\x1b[2A\x1b[20G')
os.read(0, 1)
os.write(1, b'\r\nDONE\r\n')
"#;

/// 展开的菜单随后被擦掉，在下一个提示符下面留下几行空白残留。
const COLLAPSED_MENU: &str = r#"os.write(1, b'? Choose flavor\r\n> Vanilla\r\n  Chocolate\r\n  Mint\r\n  Coffee\x1b[4A\x1b[20G')
os.read(0, 1)
# Erase the expanded menu, leaving blank retained rows below the next prompt.
os.write(1, b'\x1b[4B\x1b[2K\x1b[F\x1b[2K\x1b[F\x1b[2K\x1b[F\x1b[2K\x1b[F\x1b[2K\x1b[1GSelected Vanilla\r\n\x1b[?25lProject name > ')
os.read(0, 1)
os.write(1, b'\r\nContinue? [y/N] ')
os.read(0, 1)
os.write(1, b'\r\nDONE\r\n')
"#;

/// 进度行之后紧跟一个确认提示符，光标始终不亮出来。
const PROGRESS_THEN_QUESTION: &str = r#"os.write(1, b'\x1b[?25lDownload 100%\r\nContinue? [y/N] ')
os.read(0, 1)
os.write(1, b'\r\nDONE\r\n')
"#;

#[test]
fn hidden_menu_behind_a_relay_waits_for_input() {
    let Some(relay) = Fixture::new() else { return };
    let launched = relay.start_program(&format!("{READ_KEYS}{HIDDEN_MENU}"));
    let id = running_session(&launched, Waiting::Input);
    assert!(launched.output.contains("Vanilla"), "{}", launched.output);
    assert_finished(&relay.type_into(&id, "<Enter>"));
}

#[test]
fn collapsed_menu_rows_do_not_hide_later_questions() {
    let Some(relay) = Fixture::new() else { return };
    let launched = relay.start_program(&format!("{READ_KEYS}{COLLAPSED_MENU}"));

    let id = running_session(&launched, Waiting::Input);
    let name = relay.type_into(&id, "<Enter>");
    assert_eq!(running_session(&name, Waiting::Input), id);
    assert!(name.output.contains("Project name"), "{}", name.output);

    let confirm = relay.type_into(&id, "A");
    assert_eq!(running_session(&confirm, Waiting::Input), id);
    assert!(confirm.output.contains("Continue?"), "{}", confirm.output);

    assert_finished(&relay.type_into(&id, "y"));
}

#[test]
fn a_question_after_progress_can_keep_the_cursor_hidden() {
    let Some(relay) = Fixture::new() else { return };
    let launched = relay.start_program(&format!("{READ_KEYS}{PROGRESS_THEN_QUESTION}"));
    let id = running_session(&launched, Waiting::Input);
    assert!(launched.output.contains("Continue?"), "{}", launched.output);
    assert_finished(&relay.type_into(&id, "y"));
}

#[test]
fn paused_progress_frames_behind_a_relay_are_not_questions() {
    // 两帧典型的“卡在进度条上”：都没有问号，都不是提示符。
    for frame in [
        r"\x1b[?25lSyncing databases...\r\nrepo [Co  o  o] 0%",
        r"\x1b[?25lrepo1 100%\r\nrepo2 100%\r\n\x1b[2Arepo1 100%",
    ] {
        let Some(relay) = Fixture::new() else { return };
        // 用 FIFO 在运行报告之后才放行这条被暂停的命令，这样“就绪”和“完成”
        // 都不依赖猜一个睡眠时长。
        let program = format!(
            r#"import os
from pathlib import Path
release = Path(__file__).with_name('release')
os.mkfifo(release)
os.write(1, b'{frame}')
with release.open('rb') as ready:
    ready.read(1)
os.write(1, b'\r\nDONE\r\n')
"#
        );
        let launched = relay.start_program(&program);
        let id = running_session(&launched, Waiting::No);
        assert!(launched.output.contains("repo"), "{}", launched.output);
        fs::write(relay.root.path().join("release"), b"go").expect("release paused work");
        assert_finished(&relay.run_tool("bashwait", json!({"session_id": id, "wait": 5})));
    }
}

#[test]
fn an_answer_waits_past_two_seconds_of_paused_progress() {
    let Some(relay) = Fixture::new() else { return };
    // 先问一句、拿到答案，再画进度条，然后卡住等 FIFO 放行。
    let program = format!(
        "{READ_KEYS}{}",
        r#"from pathlib import Path
release = Path(__file__).with_name('release')
os.mkfifo(release)
os.write(1, b'Continue? [y/N] ')
os.read(0, 1)
os.write(1, b'\r\n\x1b[?25lDownloading [Co  o] 0%')
with release.open('rb') as ready:
    ready.read(1)
os.write(1, b'\rDownloading [####] 100%\r\nDONE\r\n')
"#
    );
    let id = running_session(&relay.start_program(&program), Waiting::Input);

    let (ready, progress) = mpsc::sync_channel(1);
    let release_path = relay.root.path().join("release");
    let release = std::thread::spawn(move || {
        progress
            .recv_timeout(Duration::from_secs(10))
            .expect("the program printed its first progress frame");
        // 旧的输入静默阈值是两秒；这里要等真正的进度帧到了，才开始那必要的
        // 三秒停顿。
        std::thread::sleep(Duration::from_secs(3));
        fs::write(release_path, b"go").expect("release paused work");
    });

    let mut ready = Some(ready);
    let answered = relay.executor.execute(
        &ToolCallRequest {
            id: "answer".into(),
            name: "bashsend".into(),
            arguments: json!({"session_id": id, "input": "y"}).to_string(),
        },
        &CancelToken::new(),
        &mut |event| {
            // 第一次看到 Downloading 帧就放行被卡住的 fixture。
            if let ToolProgress::Screen { settled, live } = event
                && (settled.contains("Downloading") || live.contains("Downloading"))
                && let Some(ready) = ready.take()
            {
                ready.send(()).expect("release observer still waiting");
            }
        },
    );

    release.join().expect("release observer finished");
    assert_finished(&answered);
}
