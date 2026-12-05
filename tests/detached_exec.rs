//! 集成测试：对着**真正构建出来的二进制**验证终端脱离（`zeroth::subprocess`）。
//!
//! cargo 会把本次构建出的 bin 路径作为 `CARGO_BIN_EXE_zeroth` 交给集成测试，
//! 而它的 `main` 会安装 helper 钩子——所以这里用到的 re-exec 层就是生产环境
//! 那一层，不是替身。
//!
//! 全程离线、确定性（不碰网络、不碰模型）：执行器被直接驱动，和 agent 循环
//! 驱动它的方式一样。它锁住的那个用户可见症状是：一条在 `/dev/tty` 上提问的
//! 命令（`sudo` 读密码）过去会把提示打在 TUI 上并永远卡住；脱离之后，那次
//! 打开立刻失败，调用以提示错误收场。

use std::path::PathBuf;

use zeroth::llm::exec::{RealToolExecutor, ToolExecutor};
use zeroth::llm::tools::{ToolCallRequest, ToolOutcome};
use zeroth::stream::CancelToken;

/// 生产用的脱离 helper：本次测试运行刚刚构建出来的那个 TUI 二进制。
fn helper_binary() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_zeroth"))
}

/// 让真实执行器 + 真实 helper 跑一次 `bash` 工具调用。
fn run_bash(command: &str) -> ToolOutcome {
    let call = ToolCallRequest {
        id: "c".to_string(),
        name: "bash".to_string(),
        arguments: serde_json::json!({ "command": command, "timeout": 30_000 }).to_string(),
    };
    RealToolExecutor::new()
        .with_detach_helper(Some(helper_binary()))
        .execute(&call, &CancelToken::new(), &mut |_| {})
}

/// 探针：能打开 `/dev/tty` 就打印 `GOT_TTY`，否则打印 `NO_TTY`。打开
/// `/dev/tty` 正是密码提示做的第一件事。
const TTY_PROBE: &str =
    "if sh -c ': < /dev/tty' 2>/dev/null; then echo GOT_TTY; else echo NO_TTY; fi";

#[cfg(unix)]
#[test]
fn detached_bash_child_has_no_controlling_terminal() {
    // 在 helper 的新会话里没有控制终端，所以那次打开必须失败——而且是立刻
    // 失败——即便测试自己就跑在真实 tty 上（在终端里 `cargo test`）。少了
    // `setsid` 的话这里会打出 GOT_TTY，那就是 sudo 被劫持的那个 bug。
    let out = run_bash(TTY_PROBE);
    assert!(out.ok, "the probe itself succeeds: {}", out.output);
    assert!(
        out.output.contains("NO_TTY"),
        "the child still reaches a controlling terminal: {}",
        out.output
    );
    assert!(
        !out.output.contains("GOT_TTY"),
        "the child still reaches a controlling terminal: {}",
        out.output
    );
}

#[cfg(unix)]
#[test]
fn helper_reexec_preserves_output_and_exit_status() {
    // re-exec 只是透明管道：stdout 与 stderr 仍走同两条管道（按到达顺序合
    // 并），命令自己的退出码决定结果的成败——工具契约一点没变。
    let out = run_bash("echo through-stdout; echo through-stderr 1>&2; exit 3");
    assert!(!out.ok, "exit 3 resolves the call failed");
    assert!(
        out.output.contains("Exit code: 3"),
        "the command's own status frames the result: {}",
        out.output
    );
    assert!(
        out.output.contains("through-stdout") && out.output.contains("through-stderr"),
        "both pipes survive the re-exec: {}",
        out.output
    );
}

#[cfg(unix)]
#[test]
fn the_helper_reexec_tier_detaches_on_its_own() {
    // 以 macOS 为代表：那里没有 `setsid` 这个程序，所以链条的第二层——TUI
    // 自己的二进制以 helper 模式再执行一次——必须自己完成脱离。这里直接驱
    // 动那一层（`command_for`），绕过 Linux 上通常会胜出的 `setsid` 层。
    use zeroth::subprocess::{DetachTier, command_for};

    let mut child = command_for(&DetachTier::HelperReexec(&helper_binary()), TTY_PROBE)
        .spawn()
        .expect("spawns");
    let mut out = String::new();
    std::io::Read::read_to_string(child.stdout.as_mut().expect("piped stdout"), &mut out)
        .expect("reads output");
    let _ = child.wait();

    assert!(
        out.contains("NO_TTY") && !out.contains("GOT_TTY"),
        "the helper tier detaches on its own: {out:?}"
    );
}

#[cfg(unix)]
#[test]
fn the_helper_becomes_the_shell_it_is_named() {
    // helper 的第三个可选参数：模型给的命令在 bash 下跑，而 dash——Debian、
    // Ubuntu、Kali 上的 `/bin/sh`——不认下面这段语法。机器上没有 bash 时工
    // 具 shell 就是 `sh`，那就没有什么可证明的了。
    use zeroth::subprocess::{DEFAULT_SHELL, DetachTier, command_in, tool_shell};

    if tool_shell() == std::path::Path::new(DEFAULT_SHELL) {
        return;
    }
    let out = command_in(
        &DetachTier::HelperReexec(&helper_binary()),
        tool_shell(),
        "[[ 1 == 1 ]] && echo {1..3}",
    )
    .output()
    .expect("runs through the helper tier");

    assert_eq!(String::from_utf8_lossy(&out.stdout), "1 2 3\n");
}

#[cfg(unix)]
#[test]
fn a_password_prompt_fails_fast_instead_of_hanging() {
    // 用户可见的回归，逐机制复现：`read x < /dev/tty` 就是 sudo 读密码。挂
    // 在上面时它永远阻塞（`Running…` 单元格一直不落地，提示还粘在输入框
    // 上）；脱离之后打开就报错，调用在一秒之内以失败收场——不涉及任何超时。
    let start = std::time::Instant::now();
    let out = run_bash("read x < /dev/tty && echo READ_A_BYTE");
    let elapsed = start.elapsed();

    assert!(!out.ok, "the prompt read must fail: {}", out.output);
    assert!(
        !out.output.contains("READ_A_BYTE"),
        "the child read from a terminal: {}",
        out.output
    );
    assert!(
        !out.output.contains("timed out"),
        "the read blocked until the timeout — that IS the hijack bug: {}",
        out.output
    );
    assert!(
        elapsed < std::time::Duration::from_secs(5),
        "the prompt path took {elapsed:?} — it must fail fast"
    );
}

#[cfg(unix)]
#[test]
fn the_tty_helper_tier_gives_the_session_its_own_controlling_terminal() {
    // 上一条的交互式会话版：在没有 `setsid` 程序的机器上，helper re-exec 是
    // `tty: true` 的命令拿到控制终端的唯一途径。单独对着真实二进制跑，
    // `/dev/tty` 必须连到会话自己的终端——一个模型能回答的密码提示——而不
    // 是失败。
    use std::io::{Read, Write};
    use zeroth::subprocess::DetachTier;

    let mut session = zeroth::pty::spawn::spawn_in(
        &[DetachTier::HelperReexec(&helper_binary())],
        "printf 'pw: ' > /dev/tty; read p < /dev/tty; echo got-$p; tty",
    )
    .expect("spawns through the helper tier");
    let mut reader = session.master.try_clone().expect("clones");
    let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        while let Ok(n) = reader.read(&mut buf) {
            if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });

    // 等到提示出现就作答，等到“答案回显 + tty 名称”都出现就收工；十秒是整
    // 个会话的上限。
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut out = Vec::new();
    let mut answered = false;
    while std::time::Instant::now() < deadline {
        if let Ok(chunk) = rx.recv_timeout(std::time::Duration::from_millis(50)) {
            out.extend_from_slice(&chunk);
        }
        let text = String::from_utf8_lossy(&out);
        if !answered && text.contains("pw: ") {
            session.master.write_all(b"secret\r").expect("types");
            answered = true;
        }
        if text.contains("/dev/") && text.contains("got-secret") {
            break;
        }
    }
    let _ = session.child.wait();

    let text = String::from_utf8_lossy(&out);
    assert!(
        text.contains("got-secret"),
        "the prompt read our answer: {text:?}"
    );
    assert!(
        !text.contains("not a tty"),
        "stdin is the terminal: {text:?}"
    );
}
