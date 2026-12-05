//! 会话屏幕的差分校验（见 `docs/tools/interactive-shell.md`）：按会话的尺寸
//! 起一个伪终端跑程序，把脚本里的按键敲进去，**逐字节记录**它写出来的东西，
//! 再打印会话模拟器的最终屏幕；`scripts/pty_oracle.sh` 会把同一份字节回放进
//! tmux，两边一 diff，差出来的就是某个模拟器认、另一个不认的转义序列。
//! 不参与 `cargo test`。
//!
//! ```bash
//! cargo run --example pty_oracle -- 'btop' steps.jsonl raw.bin > ours.txt
//! ```
//!
//! 每步是 `{"keys": "<Down>q"}`（`bashsend` 的记法，也正是会话自己的写法）
//! 或 `{"sleep": ms}`，一行一个；不给 steps 文件时程序自己跑两秒。最后一步
//! 之后先留一秒让它自行退出，再强杀。设 `ORACLE_TRACE=1` 会把每次写、每次
//! 读、每个查询应答都记到 stderr。

use std::io::{BufRead, Read, Write};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;
use zeroth::pty::keys::{ESC_PAUSE, KEY_PAUSE, Pace, encode, parse_input};
use zeroth::pty::screen::Screen;
use zeroth::pty::spawn::spawn;

/// 是否打开了逐字节跟踪。
fn tracing() -> bool {
    std::env::var_os("ORACLE_TRACE").is_some()
}

/// 读脚本：空行与 `#` 注释跳过；没给文件就只睡两秒。
fn load_script(path: Option<String>) -> Vec<Value> {
    let Some(path) = path else {
        return vec![serde_json::json!({"sleep": 2000})];
    };
    std::io::BufReader::new(std::fs::File::open(path).expect("steps"))
        .lines()
        .map(|line| line.expect("a line"))
        .filter(|line| !line.trim().is_empty() && !line.trim_start().starts_with('#'))
        .map(|line| serde_json::from_str(&line).expect("a step"))
        .collect()
}

/// 按会话当前模式敲入按键序列，块与块之间照会话的节奏停一下。
fn type_keys(writer: &mut impl Write, screen: &Mutex<Screen>, keys: &str) {
    let modes = screen.lock().unwrap().modes();
    for chunk in encode(&parse_input(keys), modes) {
        writer.write_all(&chunk.bytes).expect("typed");
        if tracing() {
            eprintln!("IN {:?}", String::from_utf8_lossy(&chunk.bytes));
        }
        // 会话的写入端是「读一块、等一等、再写下一块」；固定的间隔足以录到
        // 程序对这些按键的回答。
        match chunk.then {
            Pace::Last => {}
            Pace::Read => std::thread::sleep(KEY_PAUSE),
            Pace::Esc => std::thread::sleep(KEY_PAUSE + ESC_PAUSE),
        }
    }
}

/// 读端线程：把字节记进存档、喂给屏幕模拟器，并回写终端查询的应答。
fn spawn_pump(
    mut reader: impl Read + Send + 'static,
    replies: impl Write + Send + 'static,
    screen: Arc<Mutex<Screen>>,
    raw: Arc<Mutex<Vec<u8>>>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut replies = replies;
        let mut buf = [0u8; 8192];
        loop {
            let read = match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            let chunk = &buf[..read];
            raw.lock().unwrap().extend_from_slice(chunk);
            let reply = screen.lock().unwrap().feed(chunk);
            if tracing() {
                eprintln!(
                    "OUT {:?}",
                    String::from_utf8_lossy(chunk)
                        .chars()
                        .take(300)
                        .collect::<String>()
                );
                if !reply.is_empty() {
                    eprintln!("REPLY {:?}", String::from_utf8_lossy(&reply));
                }
            }
            if !reply.is_empty() {
                let _ = replies.write_all(&reply);
            }
        }
    })
}

fn main() {
    let mut argv = std::env::args().skip(1);
    let command = argv
        .next()
        .expect("usage: pty_oracle <command> [steps] [raw]");
    let steps = argv.next().filter(|path| path != "-");
    let raw_path = argv.next().unwrap_or_else(|| "pty_oracle.raw".to_string());

    let mut process = spawn(None, &command).expect("the program starts");
    let screen = Arc::new(Mutex::new(Screen::default()));
    let raw = Arc::new(Mutex::new(Vec::<u8>::new()));
    let mut writer = process.master.try_clone().expect("a writer");
    let pump = spawn_pump(
        process.master.try_clone().expect("a reader"),
        process.master.try_clone().expect("a reply writer"),
        Arc::clone(&screen),
        Arc::clone(&raw),
    );

    for step in load_script(steps) {
        if let Some(ms) = step.get("sleep").and_then(Value::as_u64) {
            std::thread::sleep(Duration::from_millis(ms));
        } else if let Some(keys) = step.get("keys").and_then(Value::as_str) {
            type_keys(&mut writer, &screen, keys);
        }
    }

    let deadline = Instant::now() + Duration::from_secs(1);
    while Instant::now() < deadline && process.child.try_wait().ok().flatten().is_none() {
        std::thread::sleep(Duration::from_millis(20));
    }
    // 杀整个会话而不只是组长：程序可能起在 `sh -c` 底下。
    let _ = std::process::Command::new("kill")
        .args(["-KILL", "--", &format!("-{}", process.child.id())])
        .stderr(std::process::Stdio::null())
        .status();
    let _ = process.child.wait();
    drop(writer);
    let _ = pump.join();

    std::fs::write(&raw_path, &*raw.lock().unwrap()).expect("the recording");
    let snapshot = screen.lock().unwrap().snapshot();
    for row in &snapshot.rows {
        println!("{row}");
    }
    eprintln!(
        "cursor {:?}, alternate {}, {} bytes recorded to {raw_path}",
        snapshot.cursor,
        snapshot.alternate,
        raw.lock().unwrap().len()
    );
}
