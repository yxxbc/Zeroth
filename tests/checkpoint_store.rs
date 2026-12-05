//! 集成测试：对着临时目录里的**真实 git** 验证检查点存储——也就是纯
//! `checkpoint` 单元测试够不到的边界。
//!
//! 它锁住的用户可见行为：agent 改过、新建过、删除过文件之后，恢复一个更早
//! 的检查点会把工作目录带回**恰好**那个状态（改的撤回、新建的删掉、删掉的
//! 回来），同时绝不碰用户自己的 `.git` 或 vendored 目录。

use std::fs;
use std::path::Path;
use std::time::Duration;

use zeroth::checkpoint::{
    CheckpointRefusal, CheckpointStore, ProbeOutcome, SnapshotBudget, git_available, store_git_dir,
};

/// 一套临时目录：对象库在 `root`，工作树在 `work`，store 指向两者——也就是
/// 生产环境的接法（`CheckpointStore::new` + `init`）。
struct Fixture {
    root: tempfile::TempDir,
    work: tempfile::TempDir,
    store: CheckpointStore,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let store = CheckpointStore::new(Some(root.path()), work.path(), true);
        store.init().expect("init the isolated store");
        Self { root, work, store }
    }

    fn path(&self) -> &Path {
        self.work.path()
    }
}

/// 在 `dir` 下写 `rel`，父目录按需创建。
fn put(dir: &Path, rel: &str, contents: &str) {
    let path = dir.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, contents).unwrap();
}

/// 读回 `dir/rel`；不存在就是 `None`。
fn slurp(dir: &Path, rel: &str) -> Option<String> {
    fs::read_to_string(dir.join(rel)).ok()
}

#[test]
fn restore_returns_the_working_directory_to_an_earlier_snapshot() {
    if !git_available() {
        eprintln!("git not available; skipping");
        return;
    }
    let f = Fixture::new();
    let work = f.path();

    // 原始状态：两个源文件。
    put(work, "src/main.rs", "fn main() {}\n");
    put(work, "README.md", "# project\n");
    let pristine = f.store.snapshot("pristine").expect("snapshot pristine");

    // agent 干活：改一个、加一个、删一个。
    put(work, "src/main.rs", "fn main() { println!(\"hi\"); }\n");
    put(work, "src/extra.rs", "// generated\n");
    fs::remove_file(work.join("README.md")).unwrap();
    let edited = f.store.snapshot("after edits").expect("snapshot edits");

    // 恢复原始状态会把三件事一起撤回：改的复原、新文件消失、删掉的文件回来。
    assert!(f.store.restore(&pristine).expect("restore pristine"));
    assert_eq!(
        slurp(work, "src/main.rs").as_deref(),
        Some("fn main() {}\n")
    );
    assert_eq!(slurp(work, "README.md").as_deref(), Some("# project\n"));
    assert!(!work.join("src/extra.rs").exists(), "new file removed");

    // 再恢复后一个快照，agent 的成果重新落回去。
    assert!(f.store.restore(&edited).expect("restore edited"));
    assert_eq!(
        slurp(work, "src/main.rs").as_deref(),
        Some("fn main() { println!(\"hi\"); }\n")
    );
    assert!(work.join("src/extra.rs").exists(), "new file back");
    assert!(!work.join("README.md").exists(), "deletion reapplied");
}

#[test]
fn a_failed_stage_does_not_report_a_successful_safety_snapshot() {
    if !git_available() {
        return;
    }
    let f = Fixture::new();
    let work = f.path();
    put(work, "important.txt", "original\n");
    f.store.snapshot("original").unwrap();
    put(work, "important.txt", "uncheckpointed edit\n");

    // git 无法 stage 一个还没有任何提交的嵌套仓库，但它仍然可以把已经 stage
    // 好的索引提交掉。这样的提交算不上安全备份。
    let nested = work.join("nested");
    fs::create_dir(&nested).unwrap();
    assert!(
        std::process::Command::new("git")
            .args(["init", "--quiet"])
            .arg(&nested)
            .status()
            .unwrap()
            .success()
    );
    assert_eq!(f.store.snapshot("safety backup"), None);
    assert_eq!(
        slurp(work, "important.txt").as_deref(),
        Some("uncheckpointed edit\n")
    );
}

#[test]
fn a_restore_never_touches_the_users_real_git_or_vendor_dirs() {
    if !git_available() {
        return;
    }
    let f = Fixture::new();
    let work = f.path();

    // 在第一个检查点之前就摆上用户自己的仓库元数据和一份 vendored 目录：它
    // 们必须被排除，这样恢复时的 `git clean` 才会放过它们。
    put(work, ".git/HEAD", "ref: refs/heads/main\n");
    put(work, "node_modules/dep/index.js", "module.exports = 1;\n");
    put(work, "app.py", "print(1)\n");
    let base = f.store.snapshot("base").unwrap();

    // agent 加一个文件；随后回滚到 base。加的那个消失，被排除的 `.git` 与
    // `node_modules` 原样留下。
    put(work, "scratch.txt", "temp\n");
    put(work, "app.py", "print(2)\n");
    f.store.snapshot("work").unwrap();
    assert!(f.store.restore(&base).unwrap());

    assert!(!work.join("scratch.txt").exists(), "agent file rolled back");
    assert_eq!(slurp(work, "app.py").as_deref(), Some("print(1)\n"));
    assert_eq!(
        slurp(work, ".git/HEAD").as_deref(),
        Some("ref: refs/heads/main\n"),
        "the user's real .git is never deleted"
    );
    assert_eq!(
        slurp(work, "node_modules/dep/index.js").as_deref(),
        Some("module.exports = 1;\n"),
        "a vendored dir is never deleted"
    );
}

#[test]
fn restoring_an_unknown_commit_is_a_graceful_no_op() {
    if !git_available() {
        return;
    }
    let f = Fixture::new();
    let work = f.path();
    put(work, "a.txt", "keep me\n");
    f.store.snapshot("only").unwrap();

    // 一个这个 store 从没产出过的 SHA（比如记录于另一个 cwd 的会话）：恢复
    // 保持工作树原样，并报告自己没有生效。
    let unknown = "0000000000000000000000000000000000000000";
    assert!(!f.store.restore(unknown).unwrap(), "unknown commit → false");
    assert_eq!(slurp(work, "a.txt").as_deref(), Some("keep me\n"));
}

#[test]
fn a_disabled_store_is_inert() {
    // 没有 root 就是禁用：每个操作都空转，且不碰磁盘。
    let work = tempfile::tempdir().unwrap();
    let store = CheckpointStore::new(None, work.path(), true);
    assert!(!store.is_enabled());
    assert!(store.init().is_ok());
    assert_eq!(store.snapshot("x"), None);
    assert_eq!(store.restore("deadbeef").ok(), Some(false));
}

// ===== 预检成本探测 =====
//
// 会话起始的那次快照发生在第一帧绘制之前，而 `git add -A` 是 O(字节) 的：
// 一个 235 MB 的工作目录量到 9.7 秒才画出第一帧。`probe` 回答的正是“那要花
// 多少”，但不必真付。

#[test]
fn probe_counts_the_files_a_snapshot_would_stage() {
    if !git_available() {
        return;
    }
    let f = Fixture::new();
    let work = f.path();

    put(work, "a.txt", "0123456789"); // 10 bytes
    put(work, "src/b.rs", "0123456789"); // 10 bytes

    let cost = f.store.probe(&SnapshotBudget::default());
    assert_eq!(cost.files, 2, "both files would be staged");
    assert_eq!(cost.bytes, 20, "and their bytes measured");
    assert_eq!(cost.outcome, ProbeOutcome::WithinBudget);
    assert_eq!(cost.refusal(), None);
}

#[test]
fn probe_honours_gitignore_and_the_stores_own_excludes() {
    if !git_available() {
        return;
    }
    let f = Fixture::new();
    let work = f.path();

    // 用 git 而不是自己走目录枚举，正是为了这一点：一个体量主要落在
    // gitignore 里的仓库（`dist/`、数据目录）不能被判为超重——那些东西
    // `git add -A` 根本不会背。
    put(work, ".gitignore", "dist/\n");
    put(work, "keep.txt", "x");
    for i in 0..50 {
        put(work, &format!("dist/blob-{i}.bin"), &"y".repeat(4096));
    }
    // `info/exclude` 里那张兜底清单（node_modules/、target/ 等）同理。
    for i in 0..50 {
        put(
            work,
            &format!("node_modules/pkg/f{i}.js"),
            &"z".repeat(4096),
        );
    }

    let cost = f.store.probe(&SnapshotBudget::default());
    assert_eq!(
        cost.files, 2,
        "only .gitignore and keep.txt — the ignored trees are invisible"
    );
    assert!(cost.bytes < 100, "and their bytes are not counted either");
}

#[test]
fn probe_stops_early_and_refuses_a_tree_past_the_cap() {
    if !git_available() {
        return;
    }
    let f = Fixture::new();
    let work = f.path();

    for i in 0..200 {
        put(work, &format!("d{}/f{i}.txt", i % 8), "content");
    }
    let budget = SnapshotBudget {
        max_files: 10,
        max_bytes: 0, // 不设字节上限——这条测的是文件数上限
        max_time: Duration::from_secs(5),
    };
    let cost = f.store.probe(&budget);
    assert_eq!(
        cost.outcome,
        ProbeOutcome::OverBudget,
        "200 files blows a 10-file cap"
    );
    assert!(
        cost.files <= 20,
        "the probe stops at the cap instead of walking all 200 (counted {})",
        cost.files
    );
    assert_eq!(
        cost.refusal(),
        Some(CheckpointRefusal::TooLarge {
            files: cost.files,
            bytes: cost.bytes,
        }),
    );
}

#[test]
fn probe_refuses_a_few_enormous_files_the_file_cap_would_miss() {
    if !git_available() {
        return;
    }
    let f = Fixture::new();
    let work = f.path();

    // 三个文件、每个 64 KiB——只靠文件数上限会把一整棵媒体目录放过去，所以
    // 触发的必须是字节上限。
    for i in 0..3 {
        put(work, &format!("video-{i}.bin"), &"v".repeat(64 * 1024));
    }
    let budget = SnapshotBudget {
        max_files: 0, // 不设文件数上限
        max_bytes: 100 * 1024,
        max_time: Duration::from_secs(5),
    };
    assert_eq!(
        f.store.probe(&budget).outcome,
        ProbeOutcome::OverBudget,
        "192 KiB blows a 100 KiB cap"
    );
}

#[test]
fn probe_shrinks_once_the_store_is_warm() {
    if !git_available() {
        return;
    }
    let f = Fixture::new();
    let work = f.path();

    for i in 0..30 {
        put(work, &format!("f{i}.txt"), "content");
    }
    assert_eq!(f.store.probe(&SnapshotBudget::default()).files, 30);
    f.store.snapshot("cold").expect("first snapshot");

    // 热起来的 store 做快照时只哈希新增的部分——探测现在报的正是这个数，于
    // 是一棵“很大但早被收下”的树可以跨会话保住它的检查点。
    assert_eq!(f.store.probe(&SnapshotBudget::default()).files, 0);
    put(work, "new.txt", "x");
    assert_eq!(f.store.probe(&SnapshotBudget::default()).files, 1);
}

#[test]
fn a_disabled_stores_probe_is_inert() {
    let work = tempfile::tempdir().unwrap();
    let store = CheckpointStore::new(None, work.path(), true);
    let cost = store.probe(&SnapshotBudget::default());
    assert_eq!(cost, zeroth::checkpoint::SnapshotCost::default());
    assert_eq!(cost.refusal(), None);
}

// ===== store 绝不给自己做快照 =====

/// 这个 store 已经 stage 过的路径，用与 store 自己相同的隔离
/// `GIT_DIR`/work-tree 接法读回来。
fn tracked_paths(root: &Path, work: &Path) -> Vec<String> {
    let git_dir = store_git_dir(root, work);
    let out = std::process::Command::new("git")
        .args(["ls-files"])
        .env("GIT_DIR", &git_dir)
        .env("GIT_WORK_TREE", work)
        .env("GIT_INDEX_FILE", git_dir.join("index"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", git_dir.join("config.global"))
        .current_dir(work)
        .output()
        .expect("list the store's tracked paths");
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::to_string)
        .collect()
}

#[test]
fn a_store_inside_its_own_work_tree_never_stages_itself() {
    if !git_available() {
        return;
    }
    // 被报上来的那 2 GB `~/.zeroth` 背后的机制：检查点根目录放在 cwd *下面*
    // 时，每次 `git add -A` 都会把上一个快照的对象文件重新 stage 一遍，被
    // 跟踪的集合便一轮一轮地滚雪球。这里的根目录特意避开
    // `CHECKPOINT_EXCLUDES` 已经覆盖的名字——因为对任何被用户指进项目里的
    // `ZEROTH_CHECKPOINTS_DIR`，这条都得成立。
    let work = tempfile::tempdir().unwrap();
    let work_path = work.path();
    let root = work_path.join("build/snapshots");
    let store = CheckpointStore::new(Some(&root), work_path, true);
    store.init().expect("init the isolated store");

    put(work_path, "app.py", "print(1)\n");
    store.snapshot("first").expect("first snapshot");
    put(work_path, "app.py", "print(2)\n");
    store.snapshot("second").expect("second snapshot");
    store.snapshot("third").expect("third snapshot");

    let tracked = tracked_paths(&root, work_path);
    assert!(
        tracked.iter().any(|p| p == "app.py"),
        "the project file is still captured: {tracked:?}"
    );
    assert!(
        !tracked.iter().any(|p| p.starts_with("build/")),
        "the store must never stage its own objects: {tracked:?}"
    );
    // 探测也得同意——它不能把 store 自己的增长算到项目头上，否则一个忙起来
    // 的 store 迟早会拒绝自己的项目。
    assert_eq!(store.probe(&SnapshotBudget::default()).files, 0);
}

#[test]
fn a_store_outside_the_work_tree_needs_no_self_exclude() {
    if !git_available() {
        return;
    }
    // 最寻常的布局：不额外写任何东西，项目照旧被完整收下。
    let f = Fixture::new();
    let work = f.path();
    put(work, "app.py", "print(1)\n");
    f.store.snapshot("only").expect("snapshot");
    assert_eq!(
        tracked_paths(f.root.path(), work),
        vec!["app.py".to_string()]
    );
}

#[test]
fn probe_reports_running_out_of_time_as_its_own_verdict() {
    if !git_available() {
        return;
    }
    // 零期限会在第一个条目上就触发，于是这条路径是确定性的，不必去和真实
    // 时钟赛跑。这个区分很重要：超时的探测对树的大小一无所知，把它恰好数
    // 到的那两个文件报成“太大”就是撒谎——`TooSlow` 是它自己的理由。
    let f = Fixture::new();
    let work = f.path();
    put(work, "a.txt", "x");
    put(work, "b.txt", "y");

    let cost = f.store.probe(&SnapshotBudget {
        max_files: 0, // 任何大小上限都碰不到——只有时钟
        max_bytes: 0,
        max_time: Duration::ZERO,
    });
    assert_eq!(cost.outcome, ProbeOutcome::OutOfTime);
    assert_eq!(cost.refusal(), Some(CheckpointRefusal::TooSlow));
}
