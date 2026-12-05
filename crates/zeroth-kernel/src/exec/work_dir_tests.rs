//! 会话的 `/cd` 目录，从执行器工具的角度看
//! （`docs/state/change-directory.md`）：绝对切换、两次调用之间的移动，
//! 以及相对路径相对它解析。

use super::*;
use std::path::Path;
use zeroth_fs::workdir::WorkDir;

fn call(name: &str, args: &str) -> ToolCallRequest {
    ToolCallRequest {
        id: "c".to_string(),
        name: name.to_string(),
        arguments: args.to_string(),
    }
}

fn exec_in(dir: &WorkDir, name: &str, args: &str) -> ToolOutcome {
    RealToolExecutor::new().with_work_dir(dir.clone()).execute(
        &call(name, args),
        &CancelToken::new(),
        &mut |_| {},
    )
}

#[test]
fn write_and_read_land_relative_to_the_work_dir() {
    let one = tempfile::tempdir().unwrap();
    let two = tempfile::tempdir().unwrap();
    let dir = WorkDir::new(one.path());
    let written = exec_in(
        &dir,
        "write",
        &serde_json::json!({"path": "note.txt", "content": "hello\n"}).to_string(),
    );
    assert!(written.ok, "{:?}", written.output);
    assert_eq!(
        std::fs::read_to_string(one.path().join("note.txt")).unwrap(),
        "hello\n",
        "a relative write lands in the session's directory"
    );
    assert!(!two.path().join("note.txt").exists(), "…and nowhere else");
    // 报告点名文件的方式与屏幕一致——相对于同一个
    // 目录。
    assert!(written.output.contains("note.txt"), "{:?}", written.output);
    // 读取用同样的相对名称找到它。
    let read = exec_in(&dir, "read", r#"{"path":"note.txt"}"#);
    assert!(read.ok, "{:?}", read.output);
    assert!(read.output.contains("hello"), "{:?}", read.output);
}

#[test]
fn a_move_between_calls_reaches_the_next_tool_at_once() {
    let one = tempfile::tempdir().unwrap();
    let two = tempfile::tempdir().unwrap();
    let dir = WorkDir::new(one.path());
    let first = exec_in(
        &dir,
        "write",
        &serde_json::json!({"path": "a.txt", "content": "a\n"}).to_string(),
    );
    assert!(first.ok);
    // `/cd`——共享句柄移动；不会重建执行器或后端。
    dir.set(two.path());
    let second = exec_in(
        &dir,
        "write",
        &serde_json::json!({"path": "b.txt", "content": "b\n"}).to_string(),
    );
    assert!(second.ok);
    assert!(one.path().join("a.txt").exists());
    assert!(two.path().join("b.txt").exists());
    assert!(
        !one.path().join("b.txt").exists(),
        "the second write followed the move"
    );
}

#[test]
fn edit_follows_the_work_dir_too() {
    let one = tempfile::tempdir().unwrap();
    std::fs::write(one.path().join("f.txt"), "keep\nold\n").unwrap();
    let dir = WorkDir::new(one.path());
    let edited = exec_in(
        &dir,
        "edit",
        &serde_json::json!({"path": "f.txt", "old_string": "old", "new_string": "new"}).to_string(),
    );
    assert!(edited.ok, "{:?}", edited.output);
    assert_eq!(
        std::fs::read_to_string(one.path().join("f.txt")).unwrap(),
        "keep\nnew\n"
    );
}

#[test]
fn a_bash_command_runs_in_the_work_dir() {
    let one = tempfile::tempdir().unwrap();
    let dir = WorkDir::new(one.path());
    let out = exec_in(&dir, "bash", r#"{"command":"pwd"}"#);
    assert!(out.ok, "{:?}", out.output);
    assert!(
        out.output.contains(&one.path().display().to_string()),
        "the command runs where the session works: {:?}",
        out.output
    );
}

#[test]
fn native_grep_and_glob_find_files_and_matches_and_benchmark_against_bash() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let dir = WorkDir::new(&repo);

    // 1. 验证原生 `glob` 的正确性。
    let t_glob = std::time::Instant::now();
    let glob_out = exec_in(&dir, "glob", r#"{"pattern":"stream/*.rs"}"#);
    let native_glob_ms = t_glob.elapsed();
    assert!(glob_out.ok, "{:?}", glob_out.output);
    assert!(
        glob_out.output.contains("stream/mod.rs"),
        "{}",
        glob_out.output
    );

    // 2. 验证原生 `grep` 的正确性。
    let t_grep = std::time::Instant::now();
    let grep_out = exec_in(
        &dir,
        "grep",
        r#"{"pattern":"fn native_grep_and_glob_find_files","glob":"*.rs"}"#,
    );
    let native_grep_ms = t_grep.elapsed();
    assert!(grep_out.ok, "{:?}", grep_out.output);
    assert!(
        grep_out.output.contains("work_dir_tests.rs:")
            && grep_out
                .output
                .contains("fn native_grep_and_glob_find_files"),
        "{}",
        grep_out.output
    );

    // 3. 与 `bash` 子进程的 `grep -rn` 比较实际耗时。
    let t_bash = std::time::Instant::now();
    let bash_out = exec_in(
        &dir,
        "bash",
        r#"{"command":"grep -rn 'fn native_grep_and_glob_find_files' --include='*.rs' ."}"#,
    );
    let bash_grep_ms = t_bash.elapsed();
    assert!(bash_out.ok, "{:?}", bash_out.output);
    eprintln!(
        "[BENCH] src/ native_glob={:?} native_grep={:?} bash_grep={:?}",
        native_glob_ms, native_grep_ms, bash_grep_ms
    );
}

#[test]
fn native_grep_skips_oversized_files_and_stops_at_limit() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let big = tmp.path().join("huge.txt");
    let small = tmp.path().join("small.txt");
    let mut big_bytes = vec![b'a'; (zeroth_tools_search::MAX_GREP_FILE_BYTES as usize) + 64];
    big_bytes[0..6].copy_from_slice(b"needle");
    std::fs::write(&big, &big_bytes).expect("write big");
    std::fs::write(&small, "needle one\nneedle two\nneedle three\n").expect("write small");

    let dir = WorkDir::new(tmp.path());
    let out = exec_in(&dir, "grep", r#"{"pattern":"needle","limit":2}"#);
    assert!(out.ok, "{:?}", out.output);
    assert!(!out.output.contains("huge.txt"), "{}", out.output);
    assert!(
        out.output.contains("small.txt:1:needle one"),
        "{}",
        out.output
    );
    assert!(
        out.output.contains("small.txt:2:needle two"),
        "{}",
        out.output
    );
    assert!(!out.output.contains("needle three"), "{}", out.output);
}
