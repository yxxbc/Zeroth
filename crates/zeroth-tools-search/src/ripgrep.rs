//! `rg` 作为快速通道，原生 walker 作为兜底。
//!
//! 为什么优先 `rg`（实测，本仓库，`unwrap`，预热后三次取最短）：
//!
//! | | 时间 | 可见文件 | 命中输出 |
//! | --- | ---: | ---: | ---: |
//! | `rg -n` | 0.015s | 918 | 1.8 KB |
//! | `grep -rn .` | 52.9s | 35,729 | 31 MB |
//!
//! 差距不在正则引擎，在于 `rg` 读 `.gitignore`：它不进 `node_modules/`、
//! `experiments/`、`dist/`，而原生 walker 只认五个硬编码目录名，于是把
//! `experiments/` 下 20 KB 一行的 JSONL 也搜进来，命中总量从 1.8 KB 涨到 482 KB。
//! 这是 `TTFT` 直接相关的：模型要先读完这 482 KB 才开始想。
//!
//! 所以这里做的是**尽量用 `rg`，没有就用原生的**：
//!
//! - 找 `rg` 只在第一次调用时做一次（`OnceLock`），PATH 里没有就一直是 `None`；
//! - 子进程的输出/错误都设上限（[`MAX_READ_BYTES`]），到顶就杀进程——
//!   一个 20 KB 行列出的结果不会把内存顶爆；
//! - 取消（Esc）能被看见：主线程每 [`POLL`] 查一次 [`CancelToken`]，取消就
//!   `kill` 子进程，再把已经读到的部分丢掉；
//! - 退出码 1 是"没有匹配"（正常），2 是 `rg` 自己出错（罕见的语法分歧），
//!   两种情况都返回 `None` 让调用方走原生路径，绝不会因为 `rg` 有问题而没有结果。
//!
//! 路径一律相对搜索根：子进程的 cwd 就设在根上，所以 `rg --files` 输出
//! `src/a.rs` 而不是绝对路径——和原生 walker 的 `rel` 一致。

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::Duration;

use zeroth_model::cancel::CancelToken;

/// 一次搜索最多读这么多输出字节；到顶就杀子进程。一个 20 KB 的行只需一条就
/// 能吃掉 64 KB 的工具上限，所以这个数要比上限宽松，截断交给调用方按行做。
const MAX_READ_BYTES: usize = 4 * 1024 * 1024;

/// 取消检查的间隔：和 `llm::exec`、`hooks` 一样用 20 ms，Esc 的体感一致。
const POLL: Duration = Duration::from_millis(20);

/// `rg` 的路径，进程生命周期内只解析一次。
fn rg_path() -> Option<&'static PathBuf> {
    static FOUND: OnceLock<Option<PathBuf>> = OnceLock::new();
    FOUND
        .get_or_init(|| {
            // 显式关掉的口子（测试与排障用）。
            if std::env::var_os("ZEROTH_SEARCH").is_some_and(|v| v == "native") {
                return None;
            }
            let path = std::env::var_os("PATH")?;
            std::env::split_paths(&path)
                .map(|dir| dir.join("rg"))
                .find(|candidate| is_executable(candidate))
        })
        .as_ref()
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    path.is_file()
}

/// 两条路都要的开关，放在每次调用的参数前面：
///
/// - `.gitignore` 在非 git 目录里也生效（老版本 `rg` 没有这个开关时跳过）；
/// - 再排除内建的五个目录名。`rg` 只跳过**隐藏**文件和 `.gitignore` 里写的，
///   而 `target/`、`node_modules/` 常常没写进 `.gitignore`（或者 `.gitignore`
///   本身缺失），原生 walker 一直是按名字跳过的——这里把那份保证保留下来。
fn common_args(rg: &Path, include_ignored: bool) -> Vec<String> {
    if include_ignored {
        return vec![
            String::from("--no-ignore"),
            String::from("--hidden"),
            String::from("--glob=!.git"),
        ];
    }
    let mut args = vec![String::from("--no-require-git")];
    if !supports_no_require_git(rg) {
        args.clear();
    }
    for name in ["target", "node_modules", ".venv", "__pycache__"] {
        args.push(format!("--glob=!{name}"));
    }
    args
}

/// `rg` 是否可用——给测试与诊断用。
#[must_use]
pub fn available() -> bool {
    rg_path().is_some()
}

/// `rg` 是否支持 `--no-require-git`（14 起）。有它，`.gitignore` 在**不是** git
/// 仓库的目录里也生效——容器、临时树、导出的 tarball 都有 `.gitignore` 而没有
/// `.git`。老版本（13 及以前）不认这个参数，传了会以 2 退出，所以先探一次。
fn supports_no_require_git(rg: &Path) -> bool {
    static KNOWN: OnceLock<bool> = OnceLock::new();
    *KNOWN.get_or_init(|| {
        Command::new(rg)
            .args(["--no-require-git", "--version"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    })
}

/// 一次成功（退出码 0 或 1）的 `rg` 运行：标准输出的行。
///
/// `None` 表示"这次交给原生路径"：没有 `rg`、被取消、或者 `rg` 自己报了错
/// （退出码 2）。`Ok(空)` 则是"跑了，确实没有匹配"。
struct Run {
    lines: Vec<String>,
    /// 因为到达 [`MAX_READ_BYTES`] 而被杀。
    capped: bool,
}

fn run(root: &Path, args: &[String], include_ignored: bool, cancel: &CancelToken) -> Option<Run> {
    let rg = rg_path()?;
    let mut child = Command::new(rg)
        .current_dir(root)
        .args(common_args(rg, include_ignored))
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;

    // 读在一个独立线程里：不读的话，64 KB 的管道缓冲一满，子进程就阻塞，
    // 而我们还在等它退出——典型的死锁。
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 16 * 1024];
        let mut capped = false;
        loop {
            match stdout.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let room = MAX_READ_BYTES.saturating_sub(buf.len());
                    if n >= room {
                        buf.extend_from_slice(&chunk[..room]);
                        capped = true;
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
            }
        }
        (buf, capped)
    });

    // 主线程负责两件事：看见取消就杀，看见到达上限就杀。
    let status = loop {
        if cancel.is_cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            let _ = reader.join();
            return None;
        }
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => std::thread::sleep(POLL),
            Err(_) => {
                let _ = child.kill();
                let _ = reader.join();
                return None;
            }
        }
    };

    let (bytes, capped) = reader.join().ok()?;
    if capped {
        let _ = child.kill();
        let _ = child.wait();
    }
    let status = status?;
    // 0：有匹配；1：没有匹配；其他（2 是 `rg` 的参数/语法错误）：交给原生路径。
    if !matches!(status.code(), Some(0) | Some(1)) {
        return None;
    }
    let text = String::from_utf8_lossy(&bytes);
    Some(Run {
        lines: text.lines().map(str::to_owned).collect(),
        capped,
    })
}

/// 用 `rg` 列出 `root` 下的文件，路径相对 `root`。默认尊重 `.gitignore`、跳过隐藏
/// 文件与二进制；`include_ignored` 为真时一并列出被忽略或隐藏的文件（仍跳过 `.git/`）。
pub fn files(
    root: &Path,
    limit: usize,
    include_ignored: bool,
    cancel: &CancelToken,
) -> Option<Vec<String>> {
    let run = run(root, &["--files".to_string()], include_ignored, cancel)?;
    if run.capped {
        // 文件多到读不完：调用方要的是"前 N 个"，这里截断即可。
    }
    let mut files: Vec<String> = run.lines;
    files.sort();
    files.truncate(limit);
    Some(files)
}

/// 用 `rg` 搜 `pattern`，输出 `rel:line:text` 形状的行（和原生路径一致）。
///
/// `literal` 为真时按固定字符串搜（更快，也不会被正则元字符伤到）。
/// 不把 `glob` 过滤和截断下推给 `rg`：与原生回退路径共用 `glob_match` 与
/// `collapse` 可保证跨平台/双后端通配语义完全一致，且 `MAX_READ_BYTES` 已
/// 兜住管道上限，相对于单轮模型推理耗时，此处十余毫秒的包装开销不值得
/// 引入两套通配语法分歧。
pub fn grep(
    root: &Path,
    pattern: &str,
    literal: bool,
    case_insensitive: bool,
    include_ignored: bool,
    context: usize,
    cancel: &CancelToken,
) -> Option<Vec<String>> {
    let mut args = vec![
        "--no-heading".to_string(),
        "--line-number".to_string(),
        "--with-filename".to_string(),
        "--color=never".to_string(),
        "--no-messages".to_string(),
    ];
    if literal {
        args.push("--fixed-strings".to_string());
    }
    if case_insensitive {
        args.push("--ignore-case".to_string());
    }
    if context > 0 {
        // Context rows use a `-` field separator by default (`file-12-text`),
        // which would break the `rel:line:text` shape every caller expects. Pin
        // both separators to `:` so one file's rows stay uniform.
        args.push(format!("--context={context}"));
        args.push("--field-match-separator=:".to_string());
        args.push("--field-context-separator=:".to_string());
    }
    // `--` 之后才是模式：模型写的模式以 `-` 开头也不会被当成参数。
    args.push("--".to_string());
    args.push(pattern.to_string());
    let run = run(root, &args, include_ignored, cancel)?;
    // With context, rg separates non-contiguous groups with a `--` line; it is
    // punctuation, not a match, and the callers count rows.
    Some(run.lines.into_iter().filter(|line| line != "--").collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tree shaped like a real repository: one source file, one ignored build
    /// directory, one file with a 20 KB minified line.
    fn fixture() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("a temp dir");
        let root = dir.path();
        std::fs::create_dir_all(root.join("src")).expect("src");
        std::fs::create_dir_all(root.join("build")).expect("build");
        std::fs::write(root.join(".gitignore"), "build/\n").expect("gitignore");
        std::fs::write(root.join("src/a.rs"), "fn main() { let hit = 1; }\n").expect("a.rs");
        std::fs::write(root.join("build/gen.js"), "let hit = 2;\n").expect("gen.js");
        let fat: String = std::iter::repeat_n('x', 20 * 1024).collect();
        std::fs::write(root.join("fat.jsonl"), format!("hit {fat}\n")).expect("fat");
        dir
    }

    #[test]
    fn files_are_relative_to_the_root() {
        if !available() {
            return; // no rg on this machine: the native walker is what runs.
        }
        let dir = fixture();
        let found = files(dir.path(), 100, false, &CancelToken::new()).expect("rg ran");
        assert!(found.iter().any(|f| f == "src/a.rs"), "{found:?}");
        assert!(
            !found.iter().any(|f| f.starts_with("build/")),
            "rg must read .gitignore: {found:?}"
        );
    }

    #[test]
    fn grep_matches_and_skips_ignored_files() {
        if !available() {
            return;
        }
        let dir = fixture();
        let rows = grep(
            dir.path(),
            "hit",
            true,
            false,
            false,
            0,
            &CancelToken::new(),
        )
        .expect("rg ran");
        let joined = rows.join("\n");
        assert!(joined.contains("src/a.rs:1:"), "{joined}");
        assert!(joined.contains("fat.jsonl:1:"), "{joined}");
        assert!(!joined.contains("build/gen.js"), "{joined}");
    }

    #[test]
    fn a_literal_pattern_with_metacharacters_is_not_a_regex() {
        if !available() {
            return;
        }
        let dir = fixture();
        std::fs::write(dir.path().join("lit.txt"), "a.b\naxb\n").expect("lit");
        let rows = grep(
            dir.path(),
            "a.b",
            true,
            false,
            false,
            0,
            &CancelToken::new(),
        )
        .expect("rg ran");
        let joined = rows.join("\n");
        assert!(joined.contains("lit.txt:1:a.b"), "{joined}");
        assert!(
            !joined.contains("axb"),
            "a literal dot matched any character: {joined}"
        );
    }

    #[test]
    fn a_cancelled_search_returns_nothing_rather_than_waiting() {
        if !available() {
            return;
        }
        let dir = fixture();
        let cancel = CancelToken::new();
        cancel.cancel();
        assert!(
            grep(dir.path(), "hit", true, false, false, 0, &cancel).is_none(),
            "a cancellation must fall through, not stream a result"
        );
    }

    #[test]
    fn an_invalid_regex_falls_back_instead_of_erroring() {
        if !available() {
            return;
        }
        let dir = fixture();
        // rg exits 2 on a bad pattern; the native path reports it to the model.
        assert!(grep(dir.path(), "(", false, false, false, 0, &CancelToken::new()).is_none());
    }

    #[test]
    fn include_ignored_searches_gitignored_and_hidden_files_but_skips_git_dir() {
        if !available() {
            return;
        }
        let dir = fixture();
        std::fs::create_dir_all(dir.path().join(".git")).expect(".git");
        std::fs::create_dir_all(dir.path().join(".hidden")).expect(".hidden");
        std::fs::write(dir.path().join(".git/config"), "hit\n").expect("git config");
        std::fs::write(dir.path().join(".hidden/secret.rs"), "let hit = 3;\n").expect("hidden");

        let found = files(dir.path(), 100, true, &CancelToken::new()).expect("rg ran");
        assert!(found.iter().any(|f| f == "build/gen.js"), "{found:?}");
        assert!(found.iter().any(|f| f == ".hidden/secret.rs"), "{found:?}");
        assert!(!found.iter().any(|f| f.starts_with(".git/")), "{found:?}");

        let rows =
            grep(dir.path(), "hit", true, false, true, 0, &CancelToken::new()).expect("rg ran");
        let joined = rows.join("\n");
        assert!(joined.contains("build/gen.js:1:"), "{joined}");
        assert!(joined.contains(".hidden/secret.rs:1:"), "{joined}");
        assert!(!joined.contains(".git/"), "{joined}");
    }
}
