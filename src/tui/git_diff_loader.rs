//! 全屏 diff 审阅的后台线程所用的只读 Git / 文件 I/O。
//!
//! 这里没有任何 UI：只把工作区读成一份 [`DiffSnapshot`]（根目录、分支名、每个
//! 变更文件的行）。所有子进程调用都带同一套硬化参数——不刷新索引、不跑外部
//! diff/textconv/fsmonitor、不起分页器——见 [`git`]。

use std::fs::File;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use zeroth::git_diff::{
    DiffFile, DiffLine, DiffLineKind, DiffSection, DiffSnapshot, parse_patch, parse_status,
};

/// 单个文件预览最多读这么多字节。
const FILE_BYTES: usize = 256 * 1024;
/// 单个文件预览最多留这么多行。
const FILE_LINES: usize = 4_000;
/// 一次快照总共的字节预算。
const SNAPSHOT_BYTES: usize = 4 * 1024 * 1024;
/// 一次快照总共的行预算。
const SNAPSHOT_LINES: usize = 24_000;
/// `git status` 输出最多读这么多。
const STATUS_BYTES: usize = 256 * 1024;
/// 文件列表最多这么多条，多出来的折成一条「还有更多」。
const MAX_FILES: usize = 4_096;
/// 单条 git 命令的时限。
const COMMAND_TIMEOUT: Duration = Duration::from_secs(5);
/// 整份快照的时限。
const SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(15);

// ---------------------------------------------------------------------------
// 入口
// ---------------------------------------------------------------------------

/// 在审阅接管终端**之前**确认所在工作区。失败信息都很短，因为它们会作为
/// 普通提示条展示。
pub(super) fn repository_root(cwd: &Path) -> Result<PathBuf, String> {
    let mut probe = git(cwd);
    probe.args(["rev-parse", "--show-toplevel"]);
    let output = run_bounded(probe, 16 * 1024).map_err(|error| {
        if error.contains("not a git repository") || error.contains("must be run in a work tree") {
            zeroth::i18n::tui::not_a_git_repo()
        } else if error.starts_with(&zeroth::i18n::tui::cannot_run_git("")) {
            zeroth::i18n::tui::git_unavailable()
        } else if error.contains("timed out") {
            zeroth::i18n::tui::git_check_timed_out()
        } else {
            zeroth::i18n::tui::cannot_inspect_git_repo()
        }
        .to_string()
    })?;
    if output.truncated {
        return Err(zeroth::i18n::tui::git_path_too_long().into());
    }
    // `rev-parse` 的答案带一个换行；去掉再当路径。
    let root = output.bytes.strip_suffix(b"\n").unwrap_or(&output.bytes);
    Ok(path_from_bytes(root))
}

/// 在事件循环线程之外调用。读整个工作区的变更。
pub(super) fn load(cwd: &Path) -> Result<DiffSnapshot, String> {
    let started = Instant::now();
    let root = repository_root(cwd)?;
    let branch = branch_name(&root);
    let filters = disabled_filters(&root)?;

    let status = status_listing(&root, &filters)?;
    let mut files = parse_status(&status.bytes);
    let beyond_cap = files.len().saturating_sub(MAX_FILES);
    files.truncate(MAX_FILES);
    // 未暂存 → 已暂存 → 未跟踪，同一段内按路径。
    files.sort_by(|a, b| {
        section_rank(a.section)
            .cmp(&section_rank(b.section))
            .then_with(|| a.path.cmp(&b.path))
    });

    let mut budget = Budget::new(started);
    for file in &mut files {
        if budget.spent() {
            file.truncated = true;
            file.lines
                .push(notice(zeroth::i18n::tui::preview_omitted()));
            continue;
        }
        preview(&root, file, &filters, &mut budget);
    }

    if status.truncated || beyond_cap > 0 {
        files.push(capped_listing());
    }
    Ok(DiffSnapshot {
        root,
        branch,
        files,
    })
}

/// 一次快照的剩余额度。
struct Budget {
    bytes: usize,
    lines: usize,
    deadline: Instant,
}

impl Budget {
    fn new(started: Instant) -> Self {
        Self {
            bytes: SNAPSHOT_BYTES,
            lines: SNAPSHOT_LINES,
            deadline: started + SNAPSHOT_TIMEOUT,
        }
    }

    /// 字节、行或时间任一耗尽，就不再预览后面的文件。
    fn spent(&self) -> bool {
        self.bytes == 0 || self.lines == 0 || Instant::now() >= self.deadline
    }

    /// 这一个文件可用的字节额度：单文件上限与全局余额取小。
    fn file_bytes(&self) -> usize {
        FILE_BYTES.min(self.bytes)
    }

    /// 这一个文件可用的行额度。
    fn file_lines(&self) -> usize {
        FILE_LINES.min(self.lines)
    }

    fn spend_bytes(&mut self, bytes: usize) {
        self.bytes = self.bytes.saturating_sub(bytes);
    }

    fn spend_lines(&mut self, lines: usize) {
        self.lines = self.lines.saturating_sub(lines);
    }
}

/// 填充一个文件的预览，并更新剩余额度。
fn preview(root: &Path, file: &mut DiffFile, filters: &[std::ffi::OsString], budget: &mut Budget) {
    let byte_limit = budget.file_bytes();
    let read = if file.section == DiffSection::Untracked {
        read_untracked(root, file, byte_limit)
    } else {
        read_patch(root, file, byte_limit, filters)
    };
    match read {
        Ok(bytes) => budget.spend_bytes(bytes),
        Err(error) => file.lines.push(notice(error)),
    }

    let line_limit = budget.file_lines();
    if file.lines.len() > line_limit {
        file.lines.truncate(line_limit);
        file.truncated = true;
    }
    budget.spend_lines(file.lines.len());

    file.additions = file
        .lines
        .iter()
        .filter(|line| line.kind == DiffLineKind::Addition)
        .count();
    file.deletions = file
        .lines
        .iter()
        .filter(|line| line.kind == DiffLineKind::Deletion)
        .count();
    if file.truncated {
        file.lines
            .push(notice(zeroth::i18n::tui::preview_truncated()));
    }
    if file.lines.is_empty() {
        file.lines
            .push(notice(zeroth::i18n::tui::metadata_only_change()));
    }
}

/// `git status --porcelain=v1 -z`，在禁用过滤器的参数下。
fn status_listing(root: &Path, filters: &[std::ffi::OsString]) -> Result<Collected, String> {
    let mut command = git(root);
    command.args(filters);
    command.args([
        "status",
        "--porcelain=v1",
        "-z",
        "--untracked-files=all",
        "--ignore-submodules=none",
        "--renames",
    ]);
    run_bounded(command, STATUS_BYTES)
}

/// 列表被截断时补的那一条。
fn capped_listing() -> DiffFile {
    DiffFile {
        path: PathBuf::from(zeroth::i18n::tui::additional_changes()),
        old_path: None,
        section: DiffSection::Untracked,
        status: "!".into(),
        additions: 0,
        deletions: 0,
        lines: vec![notice(zeroth::i18n::tui::file_listing_truncated(MAX_FILES))],
        truncated: true,
    }
}

/// 分段的显示次序。
const fn section_rank(section: DiffSection) -> u8 {
    match section {
        DiffSection::Unstaged => 0,
        DiffSection::Staged => 1,
        DiffSection::Untracked => 2,
    }
}

/// 分支名：符号引用优先，否则短 SHA 的 detached 形式，再否则 unborn。
fn branch_name(root: &Path) -> String {
    let mut symbolic = git(root);
    symbolic.args(["symbolic-ref", "--quiet", "--short", "HEAD"]);
    if let Ok(output) = run_bounded(symbolic, 4096) {
        return String::from_utf8_lossy(&output.bytes).trim_end().to_owned();
    }
    let mut short = git(root);
    short.args(["rev-parse", "--short", "HEAD"]);
    match run_bounded(short, 4096) {
        Ok(output) => {
            zeroth::i18n::tui::detached_head(String::from_utf8_lossy(&output.bytes).trim())
        }
        Err(_) => zeroth::i18n::tui::unborn_branch().into(),
    }
}

// ---------------------------------------------------------------------------
// 两种读取
// ---------------------------------------------------------------------------

/// 已跟踪文件（未暂存 / 已暂存 / 冲突）的补丁。
fn read_patch(
    root: &Path,
    file: &mut DiffFile,
    limit: usize,
    filters: &[std::ffi::OsString],
) -> Result<usize, String> {
    let mut command = git(root);
    command.args(filters);
    command.args([
        "diff",
        "--no-ext-diff",
        "--no-textconv",
        "--no-color",
        "--no-relative",
        "--find-renames=50%",
        "--unified=3",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        "--output-indicator-new=+",
        "--output-indicator-old=-",
        "--output-indicator-context= ",
        "--submodule=short",
        "--ignore-submodules=none",
    ]);
    match file.section {
        DiffSection::Staged => command.arg("--cached"),
        // 冲突里的 `U` 看「我们这边」，并在正文前说明为什么。
        _ if file.status == "U" => {
            file.lines
                .push(notice(zeroth::i18n::tui::unresolved_merge_conflict()));
            command.arg("--ours")
        }
        _ => &mut command,
    };
    command.arg("--").arg(&file.path);
    if let Some(old_path) = &file.old_path {
        command.arg(old_path);
    }

    let mut output = run_bounded(command, limit)?;
    file.truncated = output.truncated;
    // 行数也要有界：一份几乎全是空行的补丁不能因为字节没超就分配几十万行。
    let room = FILE_LINES.saturating_sub(file.lines.len());
    if let Some(cut) = nth_newline(&output.bytes, room.saturating_sub(1))
        && cut + 1 < output.bytes.len()
    {
        output.bytes.truncate(cut + 1);
        file.truncated = true;
    }
    file.lines
        .extend(parse_patch(&String::from_utf8_lossy(&output.bytes)));
    Ok(output.bytes.len())
}

/// 第 `n` 个换行（0 起）的字节位置。
fn nth_newline(bytes: &[u8], n: usize) -> Option<usize> {
    bytes
        .iter()
        .enumerate()
        .filter(|(_, byte)| **byte == b'\n')
        .nth(n)
        .map(|(at, _)| at)
}

/// 未跟踪文件：直接读盘。
fn read_untracked(root: &Path, file: &mut DiffFile, limit: usize) -> Result<usize, String> {
    // Git 的路径相对仓库根。尽管 git 自己不会产出越界路径，接触文件系统之前
    // 仍先挡一道。
    if file.path.is_absolute()
        || file
            .path
            .components()
            .any(|part| matches!(part, Component::ParentDir))
    {
        return Err(zeroth::i18n::tui::path_outside_worktree().into());
    }
    let path = root.join(&file.path);
    let metadata = std::fs::symlink_metadata(&path)
        .map_err(|error| zeroth::i18n::tui::cannot_read_file(&error.to_string()))?;

    if metadata.file_type().is_symlink() {
        let target = std::fs::read_link(&path)
            .map_err(|error| zeroth::i18n::tui::cannot_read_symlink(&error.to_string()))?;
        let text = target.to_string_lossy().into_owned();
        let bytes = text.len();
        file.lines
            .push(notice(zeroth::i18n::tui::symbolic_link_notice()));
        file.lines.push(DiffLine {
            kind: DiffLineKind::Addition,
            old_line: None,
            new_line: Some(1),
            text,
        });
        return Ok(bytes);
    }
    if !metadata.is_file() {
        file.lines.push(notice(if metadata.is_dir() {
            zeroth::i18n::tui::untracked_directory_notice()
        } else {
            zeroth::i18n::tui::special_file_notice()
        }));
        return Ok(0);
    }

    let mut bytes = Vec::new();
    open_regular_file(&path)?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| zeroth::i18n::tui::cannot_read_file(&error.to_string()))?;
    file.truncated = bytes.len() > limit;
    bytes.truncate(limit);

    // 字节上限可能正好切在 UTF-8 码点中间；这不会让一个文本文件变成二进制。
    let text = match std::str::from_utf8(&bytes) {
        Err(error) if file.truncated && error.error_len().is_none() => {
            &bytes[..error.valid_up_to()]
        }
        _ => &bytes[..],
    };
    if text.contains(&0) || std::str::from_utf8(text).is_err() {
        file.lines
            .push(notice(zeroth::i18n::tui::binary_file_notice(
                metadata.len(),
            )));
    } else if bytes.is_empty() {
        file.lines.push(notice(zeroth::i18n::tui::new_empty_file()));
    } else {
        // 上面已校验过 UTF-8；这里的 lossy 只是通往纯解析器的无 panic 桥。
        let text = String::from_utf8_lossy(text);
        let mut lines = text.split_terminator('\n').enumerate();
        file.lines.extend(
            lines
                .by_ref()
                .take(FILE_LINES)
                .map(|(index, line)| DiffLine {
                    kind: DiffLineKind::Addition,
                    old_line: None,
                    new_line: Some(index + 1),
                    text: line.to_owned(),
                }),
        );
        file.truncated |= lines.next().is_some();
        if !file.truncated && !bytes.ends_with(b"\n") {
            file.lines
                .push(notice(zeroth::i18n::tui::no_newline_at_eof()));
        }
    }
    Ok(bytes.len())
}

/// 打开一个普通文件；`NOFOLLOW` + 打开后再确认类型，防止中间被换掉。
fn open_regular_file(path: &Path) -> Result<File, String> {
    #[cfg(unix)]
    let file = {
        use rustix::fs::{Mode, OFlags, open};
        let fd = open(
            path,
            OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
            Mode::empty(),
        )
        .map_err(|error| zeroth::i18n::tui::cannot_open_file(&error.to_string()))?;
        File::from(fd)
    };
    #[cfg(not(unix))]
    let file = File::open(path)
        .map_err(|error| zeroth::i18n::tui::cannot_open_file(&error.to_string()))?;
    if !file
        .metadata()
        .map_err(|error| zeroth::i18n::tui::cannot_inspect_file(&error.to_string()))?
        .is_file()
    {
        return Err(zeroth::i18n::tui::file_type_changed().into());
    }
    Ok(file)
}

fn notice(text: impl Into<String>) -> DiffLine {
    DiffLine {
        kind: DiffLineKind::Notice,
        old_line: None,
        new_line: None,
        text: text.into(),
    }
}

fn path_from_bytes(bytes: &[u8]) -> PathBuf {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        std::ffi::OsStr::from_bytes(bytes).into()
    }
    #[cfg(not(unix))]
    {
        String::from_utf8_lossy(bytes).into_owned().into()
    }
}

// ---------------------------------------------------------------------------
// 跑 git
// ---------------------------------------------------------------------------

/// 一条硬化的 `git` 命令。
fn git(cwd: &Path) -> Command {
    let mut command = Command::new("git");
    command
        .current_dir(cwd)
        .args([
            "--no-pager",
            "--literal-pathspecs",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.untrackedCache=false",
            "-c",
            "diff.renames=true",
            "-c",
            "diff.suppressBlankEmpty=false",
        ])
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_PAGER", "cat")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // 应用可能是被 git 启动的；这些继承来的值会把 /diff 指到别的工作区或
    // 另一个索引上。
    for variable in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_EXTERNAL_DIFF",
    ] {
        command.env_remove(variable);
    }
    command
}

/// 即使加了 `--no-textconv`，diff/status 仍可能触发配置里的 clean filter。
/// 只覆盖那些会**启动程序**的键，行尾、重命名、属性与二进制判定照旧。
fn disabled_filters(root: &Path) -> Result<Vec<std::ffi::OsString>, String> {
    let mut command = git(root);
    command.args(["config", "--null", "--name-only", "--list"]);
    let output = run_bounded(command, 64 * 1024)?;
    if output.truncated {
        return Err(zeroth::i18n::tui::git_config_too_large().into());
    }
    let mut arguments = Vec::new();
    for key in output.bytes.split(|byte| *byte == 0) {
        if !key.starts_with(b"filter.") {
            continue;
        }
        let Some(suffix) = key.rsplit(|byte| *byte == b'.').next() else {
            continue;
        };
        if matches!(suffix, b"clean" | b"smudge" | b"process" | b"required") {
            let mut setting = path_from_bytes(key).into_os_string();
            setting.push(if suffix == b"required" { "=false" } else { "=" });
            arguments.push("-c".into());
            arguments.push(setting);
        }
    }
    Ok(arguments)
}

/// 一次有界收集的结果。
struct Collected {
    bytes: Vec<u8>,
    truncated: bool,
}

/// 并发抽干两条管道，只保留请求的前缀。产出超过上限的进程**被杀掉**，
/// 而不是任由它继续填内存。
fn run_bounded(mut command: Command, limit: usize) -> Result<Collected, String> {
    let mut child = command
        .spawn()
        .map_err(|error| zeroth::i18n::tui::cannot_run_git(&error.to_string()))?;
    let stdout = child
        .stdout
        .take()
        .ok_or(zeroth::i18n::tui::git_stdout_unavailable())?;
    let stderr = child
        .stderr
        .take()
        .ok_or(zeroth::i18n::tui::git_stderr_unavailable())?;

    // 两条管道共用一个「超限」旗标：任一超了就把子进程杀掉。
    let exceeded = Arc::new(AtomicBool::new(false));
    let out_flag = Arc::clone(&exceeded);
    let out_thread = thread::spawn(move || collect_prefix(stdout, limit, &out_flag));
    let err_flag = Arc::clone(&exceeded);
    let err_thread = thread::spawn(move || collect_prefix(stderr, 16 * 1024, &err_flag));

    let started = Instant::now();
    let mut timed_out = false;
    let status = loop {
        if exceeded.load(Ordering::Relaxed) || started.elapsed() >= COMMAND_TIMEOUT {
            timed_out = started.elapsed() >= COMMAND_TIMEOUT;
            let _ = child.kill();
            break child.wait();
        }
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) => thread::sleep(Duration::from_millis(5)),
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                break Err(error);
            }
        }
    };

    let output = out_thread
        .join()
        .map_err(|_| zeroth::i18n::tui::git_output_reader_stopped())?
        .map_err(|error| zeroth::i18n::tui::cannot_read_git_output(&error.to_string()))?;
    let errors = err_thread
        .join()
        .map_err(|_| zeroth::i18n::tui::git_error_reader_stopped())?
        .map_err(|error| zeroth::i18n::tui::cannot_read_git_errors(&error.to_string()))?;

    if timed_out {
        return Err(zeroth::i18n::tui::git_inspection_timed_out().into());
    }
    let status =
        status.map_err(|error| zeroth::i18n::tui::cannot_wait_for_git(&error.to_string()))?;
    if !status.success() && !output.truncated {
        let error = String::from_utf8_lossy(&errors.bytes);
        let error = error.trim();
        return Err(if error.is_empty() {
            zeroth::i18n::tui::git_could_not_inspect().into()
        } else {
            // 失败原因最多带 500 个字符，够看清不必刷屏。
            error.chars().take(500).collect()
        });
    }
    Ok(output)
}

/// 只保留前 `limit` 个字节；超出的部分丢弃并置旗标。
fn collect_prefix(
    mut reader: impl Read,
    limit: usize,
    exceeded: &AtomicBool,
) -> std::io::Result<Collected> {
    let mut bytes = Vec::new();
    let mut buffer = [0_u8; 8192];
    let mut truncated = false;
    loop {
        let count = reader.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        let keep = count.min(limit.saturating_sub(bytes.len()));
        bytes.extend_from_slice(&buffer[..keep]);
        if keep < count {
            truncated = true;
            exceeded.store(true, Ordering::Relaxed);
        }
    }
    Ok(Collected { bytes, truncated })
}
