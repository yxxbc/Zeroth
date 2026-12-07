//! 磁盘历史会话扫描与恢复：`--resume {id}` / `--continue` 查找与 `/resume` 选择器列表。
//!
//! 会话文件按日期目录树统一存储在 `{root}/YYYY/MM/DD/rollout-*.jsonl`。
//! 为避免大量会话文件导致扫描变慢或被硬截断，本模块在 `{root}/index.v1.json`
//! 维护一份轻量级本地索引，按文件 `mtime` 增量更新；同时结合 Git 仓库指纹与
//! 目录名称解析稳定的项目标识，使项目文件夹在本地移动后仍能正确归类与续接。

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::{Instant, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use zeroth::app::{CHECKPOINT_RESTORED_NOTICE, CHECKPOINT_REWOUND_NOTICE, ToastKind};
use zeroth::checkpoint;
use zeroth::cli;
use zeroth::session::{self, SessionSnippet, SessionSummary};

use super::Session;

/// `/resume` 目录遍历收集的最大候选路径数上限（仅 readdir，开销极低）。
pub(crate) const RESUME_WALK_CAP: usize = 10_000;

/// 读取 rollout 文件头寻找 `session_meta` 与首条用户输入的最大行数。
pub(crate) const RESUME_HEAD_LINES: usize = 210;

/// 读取 rollout 文件头的字节上限，防止超长无换行文件占用过多内存。
pub(crate) const RESUME_HEAD_BYTES: u64 = 2 * 1024 * 1024;

/// 本地轻量级索引文件名，存放在 sessions 根目录下。
const SESSION_INDEX_FILE: &str = "index.v1.json";
const SESSION_INDEX_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SessionIndex {
    version: u32,
    entries: BTreeMap<String, IndexEntry>,
}

impl Default for SessionIndex {
    fn default() -> Self {
        Self {
            version: SESSION_INDEX_VERSION,
            entries: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct IndexEntry {
    mtime_secs: u64,
    mtime_nanos: u32,
    cwd: String,
    project_id: String,
    project_name: String,
    #[serde(default)]
    model: String,
    #[serde(default)]
    created_epoch_secs: Option<i64>,
    preview: String,
    #[serde(default)]
    has_title: bool,
    #[serde(default)]
    message_count: usize,
    #[serde(default)]
    snippet: Vec<SessionSnippet>,
}

/// 根据工作目录解析稳定的 `(project_id, project_name)`：
/// 优先识别 Git 仓库（`origin` remote URL 归一化，或初始 commit / common git dir），
/// 无 Git 时回退为 `path:<cwd>` 与最后一级目录名。全程只读 `.git` 元文件，不派生子进程。
pub(crate) fn resolve_project_identity(cwd: &Path) -> (String, String) {
    let fallback_name = session::project_name_from_cwd(&cwd.display().to_string());
    if let Some((repo_root, common_git_dir)) = find_git_dirs(cwd) {
        let repo_name = session::project_name_from_cwd(&repo_root.display().to_string());
        let project_name = if repo_name.is_empty() {
            fallback_name
        } else {
            repo_name
        };
        if let Some(remote) = read_git_origin_url(&common_git_dir) {
            return (
                format!("git-remote:{}", normalize_git_remote(&remote)),
                project_name,
            );
        }
        if let Some(root_commit) = read_git_initial_commit(&common_git_dir) {
            return (format!("git-commit:{root_commit}"), project_name);
        }
        if let Some(head_ref) = read_git_head_ref(&common_git_dir) {
            return (format!("git-head:{project_name}:{head_ref}"), project_name);
        }
        return (format!("git-dir:{project_name}"), project_name);
    }
    (format!("path:{}", cwd.display()), fallback_name)
}

/// 向上查找 `.git` 目录或 worktree `.git` 文件，返回 `(repo_root, common_git_dir)`。
fn find_git_dirs(start: &Path) -> Option<(PathBuf, PathBuf)> {
    let mut cur = Some(start);
    while let Some(dir) = cur {
        let dot_git = dir.join(".git");
        if dot_git.is_dir() {
            return Some((dir.to_path_buf(), dot_git));
        }
        if dot_git.is_file() {
            let content = std::fs::read_to_string(&dot_git).ok()?;
            let gitdir_line = content.lines().next()?.trim();
            let raw = gitdir_line.strip_prefix("gitdir:")?.trim();
            let git_dir = if Path::new(raw).is_absolute() {
                PathBuf::from(raw)
            } else {
                dir.join(raw)
            };
            let commondir_file = git_dir.join("commondir");
            if let Ok(common_raw) = std::fs::read_to_string(&commondir_file) {
                let common_trimmed = common_raw.trim();
                let common = if Path::new(common_trimmed).is_absolute() {
                    PathBuf::from(common_trimmed)
                } else {
                    git_dir.join(common_trimmed)
                };
                let repo_root = common
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| dir.to_path_buf());
                return Some((repo_root, common));
            }
            return Some((dir.to_path_buf(), git_dir));
        }
        cur = dir.parent();
    }
    None
}

/// 从 `.git/config` 解析 `[remote "origin"]` 的 `url`。
fn read_git_origin_url(git_dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(git_dir.join("config")).ok()?;
    let mut in_origin = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_origin = trimmed == r#"[remote "origin"]"#;
            continue;
        }
        if in_origin && let Some(rest) = trimmed.strip_prefix("url") {
            let rest = rest.trim_start();
            if let Some(val) = rest.strip_prefix('=') {
                let url = val.trim();
                if !url.is_empty() {
                    return Some(url.to_string());
                }
            }
        }
    }
    None
}

/// 归一化 Git remote URL（忽略协议与末尾 `.git` 差异），作为跨迁移的项目指纹。
fn normalize_git_remote(url: &str) -> String {
    let mut s = url.trim().trim_end_matches('/').to_string();
    if let Some(stripped) = s.strip_suffix(".git") {
        s = stripped.to_string();
    }
    if let Some((_, rest)) = s.split_once("://") {
        let rest = rest.split_once('@').map_or(rest, |(_, r)| r);
        return rest.to_lowercase();
    }
    if let Some((host_part, path_part)) = s.split_once(':') {
        let host = host_part.split_once('@').map_or(host_part, |(_, h)| h);
        return format!("{host}/{path_part}").to_lowercase();
    }
    s.to_lowercase()
}

/// 读取 `.git/logs/HEAD` 首条记录的提交哈希（仓库初始提交，跨分支与目录移动稳定）。
fn read_git_initial_commit(git_dir: &Path) -> Option<String> {
    use std::io::{BufRead, BufReader};
    let file = std::fs::File::open(git_dir.join("logs").join("HEAD")).ok()?;
    let mut line = String::new();
    BufReader::new(file).read_line(&mut line).ok()?;
    let mut parts = line.split_whitespace();
    let _old = parts.next()?;
    let new_oid = parts.next()?;
    if new_oid.len() >= 12 && new_oid.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(new_oid.to_string())
    } else {
        None
    }
}

/// 读取 `.git/HEAD` 指向的分支名或哈希作为兜底标识。
fn read_git_head_ref(git_dir: &Path) -> Option<String> {
    let head = std::fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let trimmed = head.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// 扫描 sessions 目录中所有可恢复的 rollout 文件，按最后修改时间降序返回。
pub(crate) fn list_sessions(root: Option<&Path>, exclude: Option<&Path>) -> Vec<SessionSummary> {
    list_sessions_with_unlabelled(root, exclude).0
}

/// 扫描 sessions 目录并借助 `{root}/index.v1.json` 轻量索引快速返回全量摘要列表，
/// 同时返回尚无自动标题的会话路径列表供后台按需补生成。
pub(crate) fn list_sessions_with_unlabelled(
    root: Option<&Path>,
    exclude: Option<&Path>,
) -> (Vec<SessionSummary>, Vec<PathBuf>) {
    let Some(root) = root else {
        return (Vec::new(), Vec::new());
    };
    let files = rollout_candidates(root);
    let mut index = load_session_index(root);
    let mut dirty = false;

    let mut active_keys = std::collections::HashSet::with_capacity(files.len());
    let mut stamped = Vec::with_capacity(files.len());
    for path in files {
        if exclude.is_some_and(|active| active == path) {
            continue;
        }
        let modified = std::fs::metadata(&path)
            .and_then(|meta| meta.modified())
            .unwrap_or(UNIX_EPOCH);
        let key = index_key(root, &path);
        active_keys.insert(key.clone());
        stamped.push((modified, path, key));
    }

    // 清理磁盘上已删除的历史索引条目。
    let prev_len = index.entries.len();
    index.entries.retain(|k, _| active_keys.contains(k));
    if index.entries.len() != prev_len {
        dirty = true;
    }

    // 按 mtime 降序排列，保证最新修改的会话排在最前。
    stamped.sort_by_key(|a| std::cmp::Reverse(a.0));

    let now = std::time::SystemTime::now();
    let now_epoch = now
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let mut cwd_exists_cache: HashMap<String, bool> = HashMap::new();
    let mut project_cache: HashMap<String, (String, String)> = HashMap::new();
    let mut sessions = Vec::new();
    let mut unlabelled = Vec::new();

    for (modified, path, key) in stamped {
        let (mtime_secs, mtime_nanos) = system_time_parts(modified);
        let cached = index.entries.get(&key).filter(|entry| {
            entry.mtime_secs == mtime_secs
                && entry.mtime_nanos == mtime_nanos
                && !entry.project_id.is_empty()
        });

        let entry = if let Some(hit) = cached {
            hit.clone()
        } else {
            let Some(parsed) =
                parse_index_entry(&path, mtime_secs, mtime_nanos, &mut project_cache)
            else {
                continue;
            };
            index.entries.insert(key, parsed.clone());
            dirty = true;
            parsed
        };

        if !entry.has_title {
            unlabelled.push(path.clone());
        }

        let updated_secs = now.duration_since(modified).map_or(0, |age| age.as_secs());
        let created_secs = entry.created_epoch_secs.map_or(updated_secs, |epoch| {
            u64::try_from(now_epoch - epoch).unwrap_or(0)
        });
        let cwd_exists = *cwd_exists_cache
            .entry(entry.cwd.clone())
            .or_insert_with(|| Path::new(&entry.cwd).exists());

        sessions.push(SessionSummary {
            path,
            updated_secs,
            created_secs,
            cwd: entry.cwd,
            project_id: entry.project_id,
            project_name: entry.project_name,
            model: entry.model,
            message_count: entry.message_count,
            snippet: entry.snippet,
            cwd_exists,
            preview: entry.preview,
        });
    }

    if dirty {
        save_session_index(root, &index);
    }
    (sessions, unlabelled)
}

fn parse_index_entry(
    path: &Path,
    mtime_secs: u64,
    mtime_nanos: u32,
    project_cache: &mut HashMap<String, (String, String)>,
) -> Option<IndexEntry> {
    let head = read_head(path, RESUME_HEAD_LINES, RESUME_HEAD_BYTES)?;
    let (meta, items) = session::parse_session(&head)?;
    let fallback_preview = session::preview_of(&items)?;
    let tail_title = read_tail(path, 4096)
        .and_then(|tail| session::parse_title(&tail))
        .or_else(|| session::parse_title(&head));
    let (preview, has_title) = match tail_title {
        Some(title) => (title, true),
        None => (fallback_preview, false),
    };
    let (message_count, snippet) = session::extract_summary_details(&items);
    let (project_id, project_name) = match (meta.project_id, meta.project_name) {
        (Some(pid), Some(pname)) if !pid.is_empty() && !pname.is_empty() => (pid, pname),
        _ => project_cache
            .entry(meta.cwd.clone())
            .or_insert_with(|| resolve_project_identity(Path::new(&meta.cwd)))
            .clone(),
    };
    let created_epoch_secs = chrono::DateTime::parse_from_rfc3339(&meta.timestamp)
        .ok()
        .map(|dt| dt.timestamp());

    Some(IndexEntry {
        mtime_secs,
        mtime_nanos,
        cwd: meta.cwd,
        project_id,
        project_name,
        model: meta.model,
        created_epoch_secs,
        preview,
        has_title,
        message_count,
        snippet,
    })
}

fn index_key(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .into_owned()
}

fn system_time_parts(t: std::time::SystemTime) -> (u64, u32) {
    t.duration_since(UNIX_EPOCH)
        .map_or((0, 0), |d| (d.as_secs(), d.subsec_nanos()))
}

fn load_session_index(root: &Path) -> SessionIndex {
    let path = root.join(SESSION_INDEX_FILE);
    let Ok(text) = std::fs::read_to_string(path) else {
        return SessionIndex::default();
    };
    match serde_json::from_str::<SessionIndex>(&text) {
        Ok(idx) if idx.version == SESSION_INDEX_VERSION => idx,
        _ => SessionIndex::default(),
    }
}

fn save_session_index(root: &Path, index: &SessionIndex) {
    let Ok(bytes) = serde_json::to_vec(index) else {
        return;
    };
    let tmp = root.join(format!(".{SESSION_INDEX_FILE}.tmp"));
    let target = root.join(SESSION_INDEX_FILE);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    use std::io::Write as _;
    if let Ok(mut f) = options.open(&tmp)
        && f.write_all(&bytes).is_ok()
    {
        let _ = std::fs::rename(&tmp, &target);
    }
}

/// Candidate rollout paths under `root`, newest-first by the date layout
/// (year desc / month desc / day desc / filename desc — the name embeds the
/// stamp), so the [`RESUME_WALK_CAP`] runaway bound keeps the newest files if
/// it ever bites. Readdir only — no file contents are touched. Shared by the
/// `/resume` listing and the CLI id finder (`docs/cli/cli.md`).
fn rollout_candidates(root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    'walk: for year in numeric_dirs_desc(root) {
        for month in numeric_dirs_desc(&year) {
            for day in numeric_dirs_desc(&month) {
                let mut names: Vec<PathBuf> = std::fs::read_dir(&day)
                    .map(|entries| {
                        entries
                            .flatten()
                            .map(|entry| entry.path())
                            .filter(|path| {
                                path.file_name().and_then(|name| name.to_str()).is_some_and(
                                    |name| name.starts_with("rollout-") && name.ends_with(".jsonl"),
                                )
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                names.sort();
                names.reverse();
                files.extend(names);
                if files.len() >= RESUME_WALK_CAP {
                    files.truncate(RESUME_WALK_CAP);
                    break 'walk;
                }
            }
        }
    }
    files
}

/// Resolve `--resume {id}` to a rollout path (`docs/cli/cli.md`), or say why
/// not — [`resolve_cli`] prints it and exits 1. Accepts, in
/// order: an existing **path** (the sessions dir is plain files), an exact
/// rollout **filename**, an exact **id** (the filename segment
/// [`session::rollout_file_id`] extracts — the exit hint prints it), then a
/// **unique id prefix**; several prefix matches are ambiguous, an error
/// rather than a guess.
pub(crate) fn find_session_by_id(root: Option<&Path>, id: &str) -> Result<PathBuf, String> {
    let as_path = Path::new(id);
    if as_path.is_file() {
        return Ok(as_path.to_path_buf());
    }
    let Some(root) = root else {
        return Err(zeroth::i18n::tui::no_sessions_dir().to_string());
    };
    let mut exact = Vec::new();
    let mut prefixed = Vec::new();
    for path in rollout_candidates(root) {
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if name == id {
            exact.push(path);
            continue;
        }
        let Some(file_id) = session::rollout_file_id(name) else {
            continue;
        };
        if file_id == id {
            exact.push(path);
        } else if file_id.starts_with(id) {
            prefixed.push(path);
        }
    }
    let mut matches = if exact.is_empty() { prefixed } else { exact };
    match matches.len() {
        1 => Ok(matches.remove(0)),
        0 => Err(zeroth::i18n::tui::no_session_for_id(
            id,
            &cli::bin_name(std::env::args().next().as_deref()),
        )),
        n => Err(zeroth::i18n::tui::ambiguous_session(id, n)),
    }
}

/// The sessions root: `ZEROTH_SESSIONS_DIR`, else `{config_home}/sessions`
/// — `~/.zeroth/sessions` by default, and *inside* a moved
/// `ZEROTH_CONFIG_DIR`, the way the checkpoints root resolves
/// (`config::checkpoints_root`); `None` disables recording (no HOME and no
/// override). Shared by the [`SessionRecorder`] and the CLI resolution in
/// `main` (`docs/cli/cli.md`). It used to fall back to `$HOME` regardless of the
/// config home, so every session the smoke suite recorded behind its throwaway
/// config dir landed in the developer's own `/resume` picker.
pub(crate) fn sessions_root() -> Option<PathBuf> {
    sessions_root_from(
        std::env::var_os("ZEROTH_SESSIONS_DIR").map(PathBuf::from),
        super::config::config_home(),
    )
}

/// The pure half of [`sessions_root`]: the override wins, else the config
/// home's `sessions/`, else nothing.
fn sessions_root_from(
    override_dir: Option<PathBuf>,
    config_home: Option<PathBuf>,
) -> Option<PathBuf> {
    override_dir.or_else(|| config_home.map(|home| home.join("sessions")))
}

/// The numerically-named subdirectories of `dir`, sorted descending — the
/// `YYYY`/`MM`/`DD` walk visits newest first .
fn numeric_dirs_desc(dir: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<(u32, PathBuf)> = std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .filter_map(|entry| {
                    let number: u32 = entry.file_name().to_str()?.parse().ok()?;
                    entry
                        .file_type()
                        .ok()?
                        .is_dir()
                        .then(|| (number, entry.path()))
                })
                .collect()
        })
        .unwrap_or_default();
    dirs.sort_by_key(|a| std::cmp::Reverse(a.0));
    dirs.into_iter().map(|(_, path)| path).collect()
}

/// Read up to `max_lines` lines of `path`'s head, stopping past the `cap`
/// byte ceiling (so a pathological no-newline file stays bounded). Line-based
/// like head scan, so a long line — a large pasted first message —
/// is read whole; a line cut by the ceiling fails to parse and is skipped by
/// the caller. `None` when the file can't be opened or isn't UTF-8.
fn read_head(path: &Path, max_lines: usize, cap: u64) -> Option<String> {
    use std::io::{BufRead, Read};
    let file = std::fs::File::open(path).ok()?;
    let mut reader = std::io::BufReader::new(file).take(cap);
    let mut head = String::new();
    for _ in 0..max_lines {
        match reader.read_line(&mut head) {
            Ok(0) => break, // EOF (or the ceiling exhausted)
            Ok(_) => {}
            // A ceiling cut inside a multi-byte character makes read_line
            // report InvalidData — keep the (valid) lines already read
            // instead of discarding the whole head, so a session whose
            // preview was already in the buffer still lists.
            Err(_) => break,
        }
    }
    Some(head)
}

/// 供后台标题补全读取 rollout 文件头部。
pub(crate) fn read_head_for_title(path: &Path) -> Option<String> {
    read_head(path, RESUME_HEAD_LINES, RESUME_HEAD_BYTES)
}

/// 只读取文件末尾最多 `cap` 字节，用于快速探测后追加的 `title` 记录。
fn read_tail(path: &Path, cap: u64) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    if len == 0 {
        return None;
    }
    let start = len.saturating_sub(cap);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut buf = Vec::new();
    file.read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf);
    // 若从文件中间截断，跳过第一条可能不完整的半行。
    if start > 0 {
        let rest = text.split_once('\n').map_or("", |(_, r)| r);
        Some(rest.to_string())
    } else {
        Some(text.into_owned())
    }
}

// ===== the loop's `/resume` + backtrack arms =====

impl Session<'_> {
    /// `/resume` from an idle composer (`docs/state/resume.md`): scan the sessions dir
    /// here at the boundary — excluding the file being written — then swap to the
    /// picker on the alternate screen, painted at once (the Ctrl+O
    /// no-black-flash pattern).
    pub(crate) fn open_resume_picker(&mut self) -> std::io::Result<()> {
        let (sessions, unlabelled) = list_sessions_with_unlabelled(
            self.conversation.recorder.root(),
            self.conversation.recorder.active_path(),
        );
        if let Some(prev) = self.conversation.title_backfill_cancel.take() {
            prev.cancel();
        }
        if !unlabelled.is_empty()
            && let Some(cfg) = self.conversation.models.title_model_config()
        {
            let cancel = zeroth::stream::CancelToken::new();
            self.conversation.title_backfill_cancel = Some(cancel.clone());
            super::workers::spawn_backfill_titles(
                cfg,
                unlabelled,
                cancel,
                self.conversation.worker_tx.clone(),
            );
        }
        // 打开那一刻正被别的进程写着的 rollout：列表里标出来，回车仍由租约
        // 拒绝（docs/state/resume.md）。
        let held: std::collections::BTreeMap<_, _> = sessions
            .iter()
            .filter_map(|s| {
                super::lease::SessionLease::occupied_by(&s.path).map(|pid| (s.path.clone(), pid))
            })
            .collect();
        // 传入当前工作目录及其稳定的项目指纹与项目名称，支持跨路径归类与默认项目过滤。
        let cwd = self.conversation.cwd.display().to_string();
        let (project_id, project_name) = resolve_project_identity(&self.conversation.cwd);
        self.conversation.app.open_resume_picker_for_project(
            sessions,
            cwd,
            project_id,
            project_name,
        );
        if let Some(picker) = self.conversation.app.overlays.resume_picker.as_mut() {
            picker.held = held;
        }
        self.screen.enter_overlay()?;
        self.draw_resume_picker()
    }

    /// Esc/Ctrl+C dismissed the picker: the view is already back on the
    /// conversation — leave the overlay and catch up, the Ctrl+O return.
    pub(crate) fn close_resume_picker(&mut self) -> std::io::Result<()> {
        if let Some(cancel) = self.conversation.title_backfill_cancel.take() {
            cancel.cancel();
        }
        // A bare `--resume` boot held its `SessionStart` for the pick; with
        // none made, the fresh conversation it lands in is the one that
        // begins, so its `startup` fires now, in the background
        // (docs/tools/hooks.md). A no-op when nothing is queued — a picker opened
        // mid-session closes on a conversation that already began.
        self.conversation.models.fire_session_start();
        self.screen.exit_overlay()?;
        self.overlay_return_repaint()
    }

    /// Enter on a picker row: read + parse the rollout here (the I/O). Success
    /// swaps the conversation and adopts the file for further recording; failure
    /// leaves the current conversation unharmed under a red notice .
    /// Either way the overlay closes and the inline view catches up.
    pub(crate) fn resume_session(&mut self, path: std::path::PathBuf) -> std::io::Result<()> {
        if let Some(cancel) = self.conversation.title_backfill_cancel.take() {
            cancel.cancel();
        }
        let loaded = session::parse_session_file(&path).ok().flatten();
        let Some(parsed) = loaded else {
            self.conversation.app.close_resume_picker();
            self.screen.exit_overlay()?;
            self.overlay_return_repaint()?;
            self.commit_error_notice(&zeroth::i18n::tui::failed_load_session(
                &path.display().to_string(),
            ));
            return Ok(());
        };
        // Two writers on one rollout would interleave their records, so the file
        // is claimed **before** anything of the current conversation is swapped
        // out: a refusal must leave the user where they were, not on a half-
        // replaced history (`docs/state/resume.md`).
        let lease = match super::lease::SessionLease::claim(&path) {
            Ok(lease) => lease,
            Err(reason) => {
                self.toast(reason, ToastKind::Error);
                return Ok(());
            }
        };
        let zeroth::session::ParsedSession {
            meta,
            items,
            checkpoints: session_checkpoints,
            model: recorded_model,
            usage,
            has_title,
            torn,
        } = parsed;
        self.conversation.title_requested = has_title;
        let count = items.len();
        // The conversation being replaced ends for the hooks — SessionEnd
        // (resume), reason for a switch — before anything of it
        // is swapped out, so the event names it (docs/tools/hooks.md).
        self.conversation.models.end_conversation("resume");
        // A snapshot from the conversation being replaced is stale.
        self.conversation.invalidate_checkpoints();
        // The code reset runs on a worker; `on_restore_done` toasts it.
        let _restoring = self
            .conversation
            .restore_final_checkpoint(&session_checkpoints);
        // The loaded pictures — a paste's size, a file gone since the session
        // was recorded — are looked for by the purge rebuild below, which is
        // what lays the history out (`docs/ui/images.md`).
        self.conversation.app.load_session(items);
        // The checklist came back with the conversation (the last task
        // record's snapshot) — the shared registry follows, so the model's
        // next `tasklist` sees the resumed tasks (docs/tools/task-tools.md).
        self.conversation.sync_task_registry();
        // The model side of the resume (docs/state/session-model.md): the
        // conversation comes back on the model its file records — before the
        // recorder adopts the file, which is told whether that record is
        // what the session now runs.
        let model = self.restore_session_model(recorded_model.as_ref());
        // A file whose last line lost its newline (a torn write) must not have
        // the next append glued onto it — the recorder prefixes the repair. The
        // parsed checkpoints are adopted too so later turns extend the same chain
        // and a backtrack restores against them.
        self.conversation.recorder.adopt(
            path,
            lease,
            meta,
            count,
            torn,
            session_checkpoints,
            // Each request's usage line stays where it sat
            // (docs/state/rollout-records.md).
            usage,
            self.conversation.app.history_generation(),
            recorded_model,
            model.honoured,
        );
        self.conversation.record_session_model(false);
        // …and the resumed one begins: SessionStart(resume), in the background
        // now that the recorder names its id (docs/tools/hooks.md).
        self.conversation.models.begin_conversation("resume");
        self.screen.exit_overlay()?;
        // A resumed session REPLACES the whole conversation: purge-rebuild
        // (like /clear) so the loaded history fills scrollback — a plain
        // catch-up would leave the old chat above it, and the resumed
        // session's earlier turns were never committed in this run. An open
        // agent session view closes: the user picked a conversation, so the
        // main screen is what they land on (the roster keeps its agents). A
        // resize that landed under the picker is consumed by the purge.
        self.overlay_resized = false;
        self.conversation.app.close_agent_view();
        self.repaint_conversation()?;
        // 交互式 /resume 解析完长会话并绘出首帧后，把瞬时释放的大块堆内存归还操作系统。
        let _ = zeroth_heap::trim();
        // Last, so the actionable failure outranks the confirmation.
        if let Some(failure) = model.failure {
            self.toast(failure, ToastKind::Error);
        }
        Ok(())
    }

    /// A restore landed. Applies only when it is the newest one asked for and
    /// the conversation has not been rewound again since — the second check is
    /// what makes a restore that finishes after a *newer* one started harmless
    /// (the token is bumped by every request, and the newer one joined this
    /// handle before starting, so at most one is ever in flight).
    pub(crate) fn on_restore_done(&mut self, done: super::turn::RestoreDone) {
        let Some(pending) = self.conversation.restore_pending.as_ref() else {
            return;
        };
        if pending.token != done.token || done.token != self.conversation.restore_token {
            return;
        }
        let pending = self
            .conversation
            .restore_pending
            .take()
            .expect("matched pending restore");
        let _ = pending.handle.join();
        super::timing::record("checkpoint.restore-wait", pending.began.elapsed());
        if !done.backup_succeeded {
            self.toast(zeroth::i18n::tui::files_not_restored(), ToastKind::Error);
        } else if done.restored {
            self.toast(done.notice, zeroth::app::ToastKind::Info);
        }
        if !self.conversation.app.turn_active() {
            self.settle_bg_completions();
            let unheard = self.conversation.registry.take_pending_notices();
            self.dispatch_after_checkpoint(unheard);
        }
    }
}

fn restore_only_after_backup(
    backup_succeeded: bool,
    restore: impl FnOnce() -> std::io::Result<bool>,
) -> bool {
    if !backup_succeeded {
        return false;
    }
    restore().unwrap_or(false)
}

impl super::conversation::Conversation {
    /// Back up the current tree under `label`, then restore `target` **on a
    /// worker thread**. A missing target, an unknown commit, or a disabled store
    /// all leave the working directory untouched.
    ///
    /// The reset is `git reset --hard` plus `git clean -fdq` over the whole work
    /// tree — measured 1.5 s on a dirty 20 000-file tree
    /// (`docs/state/checkpoint.md`) — so running it inline froze the loop for
    /// that long at a backtrack and at a `/resume`. History is already rewound,
    /// but new turns wait in the input queue until [`Session::restore_rx`]
    /// reports completion. [`Session::on_restore_done`] then dispatches them
    /// and toasts the outcome. Returns whether a
    /// restore started, so a caller can skip its own "nothing to do" notice.
    ///
    /// Any restore still in flight is joined first: two `git` processes must not
    /// hold the store's index lock at once (the reason
    /// [`super::conversation::Conversation::invalidate_checkpoints`] joins the snapshot).
    fn restore_to(
        &mut self,
        target: Option<&str>,
        label: &'static str,
        notice: &'static str,
    ) -> bool {
        let Some(commit) = target
            .filter(|_| self.checkpoints.is_enabled())
            .map(str::to_string)
        else {
            return false;
        };
        if let Some(pending) = self.restore_pending.take() {
            let _ = pending.handle.join();
        }
        self.restore_token = self.restore_token.wrapping_add(1);
        let token = self.restore_token;
        let store = self.checkpoints.clone();
        let tx = self.restore_tx.clone();
        let handle = std::thread::spawn(move || {
            let began = Instant::now();
            let backup_succeeded = store.snapshot(label).is_some();
            let restored = restore_only_after_backup(backup_succeeded, || store.restore(&commit));
            super::timing::record("checkpoint.restore", began.elapsed());
            let _ = tx.send(super::turn::RestoreDone {
                token,
                restored,
                backup_succeeded,
                notice,
            });
        });
        self.restore_pending = Some(super::turn::PendingRestore {
            token,
            began: Instant::now(),
            handle,
        });
        true
    }

    /// Restore the working directory to a loaded session's **final** checkpoint —
    /// the `/resume` code reset, against the chain parsed out of that file.
    pub(crate) fn restore_final_checkpoint(
        &mut self,
        checkpoints: &[checkpoint::Checkpoint],
    ) -> bool {
        self.restore_to(
            checkpoint::restore_target(checkpoints, usize::MAX),
            "before resume restore",
            CHECKPOINT_RESTORED_NOTICE,
        )
    }

    /// Restore the working directory to the latest checkpoint at or before
    /// `history_len` — the Esc-Esc backtrack's code reset, against the chain this
    /// session recorded (`docs/state/checkpoint.md`). The current tree is snapshotted
    /// first, so the rewind is recoverable through the store's reflog. `false`
    /// when there is nothing to restore to.
    pub(crate) fn restore_checkpoint_at(&mut self, history_len: usize) -> bool {
        let target = checkpoint::restore_target(self.recorder.checkpoints(), history_len)
            .map(str::to_string);
        self.restore_to(
            target.as_deref(),
            "before backtrack restore",
            CHECKPOINT_REWOUND_NOTICE,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_backup_prevents_destructive_restore() {
        let mut restore_called = false;
        let restored = restore_only_after_backup(false, || {
            restore_called = true;
            Ok(true)
        });
        assert!(!restored);
        assert!(
            !restore_called,
            "restore must not run without a recovery snapshot"
        );
    }

    #[test]
    fn sessions_root_follows_the_config_home_when_nothing_overrides_it() {
        // A moved `ZEROTH_CONFIG_DIR` takes its rollouts with it, the way
        // the checkpoints root already does: recording into `$HOME/.zeroth`
        // behind a redirected config home is how the smoke suite's throwaway
        // sessions leaked into the developer's own `/resume` picker.
        let home = PathBuf::from("/cfg-home");
        assert_eq!(
            sessions_root_from(None, Some(home.clone())),
            Some(home.join("sessions"))
        );
    }

    #[test]
    fn sessions_root_override_outranks_the_config_home() {
        assert_eq!(
            sessions_root_from(
                Some(PathBuf::from("/elsewhere")),
                Some(PathBuf::from("/cfg-home"))
            ),
            Some(PathBuf::from("/elsewhere"))
        );
    }

    #[test]
    fn sessions_root_is_none_without_an_override_or_a_config_home() {
        assert_eq!(sessions_root_from(None, None), None);
    }
}
