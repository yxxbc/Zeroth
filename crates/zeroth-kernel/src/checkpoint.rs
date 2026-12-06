//! 文件系统检查点：按轮次给工作目录拍快照，于是回退对话（`/resume`、Esc-Esc
//! 回溯）不仅能倒转聊天记录，也能**把代码**退回当时的样子。详见
//! `docs/state/checkpoint.md`。
//!
//! 照仓库惯例切成两层——纯核心配单测，边界 I/O 交给 smoke/集成测试：
//!
//! - **纯核心**：本文件的自由函数与 [`Checkpoint`]，负责历史与快照之间的映射
//!   （[`restore_target`] / [`retain_surviving`]）、存储路径推导
//!   （[`store_git_dir`]）、忽略清单（[`exclude_file_contents`]）、环境开关
//!   （[`enabled_by_env`]）；“值不值得拍”这道闸也有一半在这里：按类别判定的
//!   [`cwd_scope`]（文件系统根、家目录、zeroth 状态目录、伪文件系统、共享暂存
//!   父目录一律拒绝），以及 [`SnapshotBudget`] 给出的成本上限。另有
//!   [`store_exclude_line`]，保证存储落在工作树内部时不会把自己也拍进去。
//! - **边界**：[`CheckpointStore`] 持有独立的 git 对象库，用自己的 `GIT_DIR`
//!   （绝不触碰用户的 `.git`、分支或索引），把整个 cwd 提交成快照，能恢复到
//!   其中任一提交，并借 [`probe`](CheckpointStore::probe) 在**动手之前**估算
//!   下一次开销。由 `tests/checkpoint_store.rs` 与 `scripts/smoke.sh` 覆盖。
//!
//! 两道闸针对同一类故障：会话启动时的快照要对整棵树做 `git add -A`，代价是
//! O(字节数)。修复前实测 235 MB 的工作目录要 9.7 秒，而 `/tmp`、`~/.zeroth`
//! 正属于会把首帧拖成几十秒的目录。存储的串行锁则把启动快照与首轮快照排开。
//!
//! 存储以工作目录为键，所以同一目录下的各次会话共用一个对象库：早先运行留下
//! 的检查点，在后来 `/resume` 的会话里依旧能恢复。反过来，记录于*别的*目录的
//! 检查点对本存储不存在，恢复它只会安静地返回 `Ok(false)`
//! （[`CheckpointStore::restore`]）。

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// 一个已记录的检查点：`after` 条历史项结束以后，工作目录是提交 `commit`
/// （隔离存储里的 SHA）。之所以按历史长度而不是某一项来键控，是为了让截断
/// （回溯）时能丢掉描述“已不存在的未来”的那些，同时还能在任一回退点挑出
/// 幸存者——见 [`restore_target`]。
///
/// [`HistoryItem`]: zeroth_model::types::HistoryItem
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checkpoint {
    /// 拍下这次快照之前已有的历史项数，也就是对话当时的长度。
    pub after: usize,
    /// 这次快照在隔离存储里生成的提交 SHA。
    pub commit: String,
}

/// 历史要回退到 `target_len` 项时该恢复哪个提交：所有仍存在的快照中
/// `after <= target_len` 的最大者；没有符合条件的就返回 `None`（回退点在
/// 第一个快照之前，或列表为空）。
///
/// 两种回退都经过这里：
///
/// - **回溯到某条用户消息**（历史位置 `P`）：先把历史截到 `P`，再恢复
///   `restore_target(cps, P)`——即用户当初发出那条消息时看到的状态（上一轮
///   结束于 `after == P`，首条消息对应最初的 `after == 0` 快照）；
/// - **`/resume`**：恢复 `restore_target(cps, usize::MAX)`，也就是最后一个
///   快照，保存下来的对话结束时的代码。
///
/// `after` 相同时取**后**记录的那个：检查点按时间追加，同一时点最近一次捕获
/// 应当胜出。
#[must_use]
pub fn restore_target(checkpoints: &[Checkpoint], target_len: usize) -> Option<&str> {
    checkpoints
        .iter()
        .filter(|checkpoint| checkpoint.after <= target_len)
        .max_by_key(|checkpoint| checkpoint.after)
        .map(|checkpoint| checkpoint.commit.as_str())
}

/// 抹掉描述“历史中已不存在的未来”的检查点：历史截断到 `len` 项（回溯）以后，
/// 所有 `after > len` 的快照都作废了，其余保持原有顺序——与 rollout 文件的
/// 截断重写同步，内存列表才不会和磁盘上的行错位。
pub fn retain_surviving(checkpoints: &mut Vec<Checkpoint>, len: usize) {
    checkpoints.retain(|checkpoint| checkpoint.after <= len);
}

/// `cwd` 在 `root`（如 `~/.zeroth/checkpoints`）之下的隔离存储 `GIT_DIR`：
/// 一个工作目录一份，键是 cwd 中每个非字母数字字符换成 `-` 的结果
/// （`/home/user/proj` → `-home-user-proj`），同目录的所有会话共用它。
/// 纯函数，`root` 由边界注入。
#[must_use]
pub fn store_git_dir(root: &Path, cwd: &Path) -> PathBuf {
    let key: String = cwd
        .to_string_lossy()
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
        .collect();
    root.join(key)
}

/// 永远不进入检查点的路径，逐行写进存储的 `info/exclude`。项目自带的
/// `.gitignore` 本就能把多数构建/依赖目录挡在 `git add -A` 之外（影子存储
/// 与普通 git 一样读它）；这份清单是给没有 `.gitignore` 的目录兜底用的。
/// 最要紧的是用户真正的 `.git` 元数据——恢复时的 `git clean` 绝不能把它删掉。
pub const CHECKPOINT_EXCLUDES: &[&str] = &[
    ".git/",
    ".zeroth/",
    // 凭据与密钥材料：既不进快照，恢复时的 `git clean` 也不能删它们。
    ".env",
    ".env.*",
    "*.pem",
    "*.key",
    "id_rsa",
    "id_ed25519",
    "authorized_keys",
    ".ssh/",
    ".aws/",
    ".gnupg/",
    ".git-credentials",
    ".netrc",
    ".npmrc",
    // 构建与依赖产物。
    "node_modules/",
    "target/",
    ".venv/",
    "venv/",
    "__pycache__/",
    ".mypy_cache/",
    ".pytest_cache/",
    ".gradle/",
    ".cache/",
    ".DS_Store",
];

/// 建一个仅当前用户可读的存储目录（Unix 上 0700）：检查点里保存着所有被快照
/// 的文件，可能包括用户还没公开的源码和配置。
fn create_private_dir(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true).mode(0o700);
        builder.create(path)
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(path)
    }
}

/// 尽量解析掉符号链接和 `..`，好比较同一目录的两种写法。
///
/// 路径还不存在时 `canonicalize` 会失败——存储正是在这之后才创建的——所以先
/// 解析最深的已存在祖先，再把剩下的名字原样接上。一路都不存在时退回给定路径，
/// 保留词法上的答案，而不是凭空编一个。
fn resolve_for_compare(path: &Path) -> PathBuf {
    if let Ok(real) = std::fs::canonicalize(path) {
        return real;
    }
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    let mut cursor = path;
    while let (Some(parent), Some(name)) = (cursor.parent(), cursor.file_name()) {
        tail.push(name.to_os_string());
        if let Ok(real) = std::fs::canonicalize(parent) {
            let mut joined = real;
            joined.extend(tail.iter().rev());
            return joined;
        }
        cursor = parent;
    }
    path.to_path_buf()
}

/// 存储 `info/exclude` 的内容：每个 [`CHECKPOINT_EXCLUDES`] 模式一行，末尾有
/// 换行。
#[must_use]
pub fn exclude_file_contents() -> String {
    let mut body = String::new();
    for pattern in CHECKPOINT_EXCLUDES {
        body.push_str(pattern);
        body.push('\n');
    }
    body
}

/// 本会话为什么关掉检查点——边界给出的原因，会在首帧用一行 toast 告诉用户。
/// 功能*悄悄*自我禁用，正是当初启动卡顿难以定位的根源：“zeroth 在 `/tmp` 里
/// 要好几秒”和“检查点在这里什么也不做”其实是同一件事。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckpointRefusal {
    /// 文件系统根（`/`、盘符根），或者没有父目录的空 cwd。
    FilesystemRoot,
    /// 家目录本身或其祖先（如 `/home`）。
    HomeDirectory,
    /// zeroth 自己的状态目录（`~/.zeroth`）及其下的一切：rollout、输入历史、
    /// 每个项目的检查点存储都在那儿。cwd 只是*包含*本会话的存储不算拒绝——
    /// 那个方向交给 [`store_exclude_line`]。
    StateDirectory,
    /// 共享的暂存/挂载父目录（`/tmp`、`/var/tmp`、`/mnt`、`$TMPDIR`……）。
    /// 它们不是项目：里面是别的程序的文件，恢复时的 `git clean -fd` 会删掉。
    SharedDirectory,
    /// 伪文件系统（[`SYSTEM_TREES`]——`/proc`、`/sys`、`/dev`、`/run`）及其下
    /// 一切，或者系统根（[`SYSTEM_ROOTS`]——`/usr`、`/etc`、`/root`……）本身。
    SystemDirectory,
    /// 树大到不适合每轮快照——预检探针的判断（[`SnapshotBudget`]）。
    TooLarge {
        /// 下一次快照至少要哈希的文件数（探针一超限就停，所以这是下界）。
        files: usize,
        /// 这些文件合计的字节数。
        bytes: u64,
    },
    /// 光扫描就慢得离谱，遑论快照。
    TooSlow,
}

/// `12 files` / `1 file`——toast 与拒绝理由共用的单复数规则。
fn file_count(files: usize) -> String {
    format!("{files} file{}", if files == 1 { "" } else { "s" })
}

impl std::fmt::Display for CheckpointRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let reason = match self {
            Self::FilesystemRoot => "a filesystem root is not a project directory".to_owned(),
            Self::HomeDirectory => "the home directory is not a project directory".to_owned(),
            Self::StateDirectory => {
                "zeroth's own state directory is not a project directory".to_owned()
            }
            Self::SharedDirectory => {
                "a shared scratch directory holds other programs' files".to_owned()
            }
            Self::SystemDirectory => "a system directory is not a project directory".to_owned(),
            Self::TooLarge { files, bytes } => format!(
                "{} / {} is too big to snapshot per turn",
                file_count(*files),
                human_bytes(*bytes)
            ),
            Self::TooSlow => "this directory is too slow to scan, let alone snapshot".to_owned(),
        };
        write!(f, "Checkpoints off — {reason}")
    }
}

/// 启动快照给整棵树做哈希时的那一行提示——`Snapshotting 326 files (7.9 MB)
/// for checkpoints…`。没什么可说时返回 `None`：刚热过的存储没有新文件，禁用
/// 的存储同样如此，两者探针结果都是零。数字取自预检的 [`SnapshotCost`]，也
/// 就是 `git add -A` 马上要付出的代价；单复数与字节格式和拒绝 toast 共用，
/// 两条消息读起来像一家的（`docs/state/checkpoint.md`）。
#[must_use]
pub fn snapshot_notice(cost: &SnapshotCost) -> Option<String> {
    if cost.files == 0 {
        return None;
    }
    Some(format!(
        "Snapshotting {} ({}) for checkpoints…",
        file_count(cost.files),
        human_bytes(cost.bytes)
    ))
}

/// 用能保持简短的最大单位表示字节数——toast 只有一行，`470 MB` 显然比
/// `493000000` 好读。单位按 `du -h` 的二进制口径，于是数字和 `du -sh` 的
/// 输出一致，也与 [`DEFAULT_MAX_BYTES`] 的上限对得上。
fn human_bytes(bytes: u64) -> String {
    const KB: u64 = 1 << 10;
    const MB: u64 = 1 << 20;
    const GB: u64 = 1 << 30;

    let (scale, unit) = if bytes >= GB {
        (GB, "GB")
    } else if bytes >= MB {
        (MB, "MB")
    } else if bytes >= KB {
        (KB, "kB")
    } else {
        (1, "B")
    };
    let whole = bytes / scale;
    if scale == 1 || whole >= 10 {
        format!("{whole} {unit}")
    } else {
        let tenths = (bytes % scale) * 10 / scale;
        format!("{whole}.{tenths} {unit}")
    }
}

/// 伪文件系统与运行时暂存区，**整棵子树**都拒绝。它们不是普通文件系统，多深
/// 都没有快照的意义；而且 `/dev/shm`、`/run/user/N` 里放着其他*活着的*进程
/// 的文件，恢复时的 `git clean -fd` 会把它们删掉。子树匹配正是本清单与
/// [`SYSTEM_ROOTS`] 的分界：`/dev/shm` 和 `/dev` 一样错，而 `/etc/nginx` 跟
/// `/etc` 完全是两回事。
pub const SYSTEM_TREES: &[&str] = &["/dev", "/proc", "/run", "/sys"];

/// 系统根：与 [`SHARED_PARENTS`] 一样只拒绝**目录本身**。整个 `/usr` 不属于
/// 任何项目，但 `/usr/local/src/thing` 和 `/etc/nginx` 确实有人放代码；错拒
/// 一个合法项目，比放过一个奇怪的项目更糟。
pub const SYSTEM_ROOTS: &[&str] = &[
    "/bin",
    "/boot",
    "/etc",
    "/lib",
    "/lib32",
    "/lib64",
    "/libx32",
    "/root",
    "/sbin",
    "/usr",
    // macOS
    "/Applications",
    "/Library",
    "/System",
];

/// 共享暂存与挂载父目录：只拒绝该目录**本身**——它属于机器上的每一个程序，
/// 不属于某一个项目——它*内部*的项目（`/tmp/scratch`、`/mnt/data/proj`）照常
/// 做检查点。“zeroth 在 `/tmp` 里卡住”的答案就在这份清单里。
pub const SHARED_PARENTS: &[&str] = &[
    "/export",
    "/home",
    "/media",
    "/mnt",
    "/net",
    "/opt",
    "/srv",
    "/tmp",
    "/var/tmp",
    "/var",
    // macOS 上 `/tmp`、`/var` 都是指向 `/private` 的符号链接。
    "/Users",
    "/Volumes",
    "/private/tmp",
    "/private/var/tmp",
    "/private/var",
];

/// 让检查点存储不进入**自己**快照的那条 `info/exclude`；存储位于工作树之外
/// （常见布局，没什么可排除）时返回 `None`。
///
/// `checkpoints_root` *位于 cwd 内部*正是用户报告 2 GB `~/.zeroth` 的成因：
/// 少了这行，每次 `git add -A` 都会把上一轮快照的对象重新暂存，被跟踪集合逐轮
/// 翻倍（实测四次快照为 59 → 130 → 269 → 528），存储把自己越滚越大。
/// [`CHECKPOINT_EXCLUDES`] 覆盖不了这种情形——那些是*名字*模式，而根目录可以
/// 是用户把 `ZEROTH_CHECKPOINTS_DIR` 指过去的任意路径。
///
/// 这一行以 `/` **锚定**，只匹配工作树根下的那个目录，不会误伤项目深处同名
/// 的目录；四个 gitignore 元字符会被转义，字面路径保持字面（`ck[1]` 里的存储
/// 必须排除 `ck[1]`，而不是 `ck1`）。
#[must_use]
pub fn store_exclude_line(work_tree: &Path, checkpoints_root: &Path) -> Option<String> {
    // 光做**词法** `strip_prefix` 不够。`ZEROTH_CHECKPOINTS_DIR` 是用户手输的，
    // 而 `cwd` 在会话启动时已经解析过：macOS 上 cwd 为 `/private/tmp/proj`、
    // 存储写作 `/tmp/link/ckpts`——同一个目录的两种拼法——就会被判成树外。那行
    // 永远不写，存储被每次快照重新暂存，越滚越大。故障的本质就是“一个路径两种
    // 写法”，所以比较必须在解析后的路径上做（`docs/state/checkpoint.md`）。
    let tree = resolve_for_compare(work_tree);
    let root = resolve_for_compare(checkpoints_root);
    let inside = root.strip_prefix(&tree).ok()?.to_path_buf();
    if inside.as_os_str().is_empty() {
        return None;
    }
    let mut line = String::from("/");
    for ch in inside.to_string_lossy().chars() {
        match ch {
            // Windows 的分隔符统一成 gitignore 认识的那种。
            '\\' => line.push('/'),
            '*' | '?' | '[' | ']' => {
                line.push('\\');
                line.push(ch);
            }
            plain => line.push(plain),
        }
    }
    line.push_str("/\n");
    Some(line)
}

/// 范围闸衡量 cwd 时用的那些路径，和时钟一样由边界注入，[`cwd_scope`] 因而
/// 保持纯粹。字段都可选：不知道的那一项，对应规则直接跳过。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CheckpointEnv<'a> {
    /// `$HOME`。
    pub home: Option<&'a Path>,
    /// zeroth 的配置/状态目录（`~/.zeroth`）。
    pub state_dir: Option<&'a Path>,
    /// `$TMPDIR`——`/tmp` 的别名，macOS 上还是每用户路径
    /// （`/var/folders/xx/yyy/T`），任何固定清单都猜不到。
    pub tmp_dir: Option<&'a Path>,
}

/// `cwd` 究竟能不能被快照——环境开关旁边的项目范围闸，也是“zeroth 在这里
/// 要好几秒才起来”的一半答案（另一半是 [`SnapshotBudget`]）。
///
/// 会话启动快照要在**第一帧画出来之前**对整棵 cwd 做 `git add -A`，那时还在
/// raw 模式、Ctrl+C 无效，而哈希是 O(字节数)：实测 235 MB 的 cwd 首帧要 9.7
/// 秒。所以只要目录压根不是项目就拒绝：
///
/// - **文件系统根**——永远不是项目，在那里 `git clean -fd` 等于清盘；
/// - **家目录**及其祖先——用户的整棵树（最初那个“zeroth 在 `~` 里卡死”的
///   bug）；
/// - **zeroth 自己的状态目录**及其下一切：rollout、输入历史、每个项目的检查点
///   存储都在那里，恢复时的 `git clean -fd` 会删掉别的会话的记录。（cwd 只是
///   *包含*本会话的存储不算拒绝——那个方向由 [`store_exclude_line`] 处理，项目
///   照常拍。）
/// - **伪文件系统**及其整棵子树，以及**系统根**目录本身；
/// - **共享暂存/挂载父目录**本身——那里是别的程序的文件。
fn usable(path: Option<&Path>) -> Option<&Path> {
    path.filter(|candidate| !candidate.as_os_str().is_empty())
}

pub fn cwd_scope(cwd: &Path, env: &CheckpointEnv<'_>) -> Result<(), CheckpointRefusal> {
    let home = usable(env.home);
    let state = usable(env.state_dir);
    let tmp = usable(env.tmp_dir);
    let is = |table: &[&str]| table.iter().any(|entry| cwd == Path::new(entry));
    let under = |table: &[&str]| table.iter().any(|entry| cwd.starts_with(entry));

    // 文件系统根（`/`、盘符根）永远不是项目；空的、无法确定的 cwd（父目录为
    // `None`）同样永远不快照。
    if cwd.parent().is_none() {
        return Err(CheckpointRefusal::FilesystemRoot);
    }
    // 家目录本身或其祖先：两者都包含用户的整棵树。
    if home.is_some_and(|home| home.starts_with(cwd)) {
        return Err(CheckpointRefusal::HomeDirectory);
    }
    if under(SYSTEM_TREES) || is(SYSTEM_ROOTS) {
        return Err(CheckpointRefusal::SystemDirectory);
    }
    // 排在状态目录规则之前：两者可能同时成立，而这一条信息量更大——以
    // `$TMPDIR` 为根的状态目录会把 `/tmp` 里的每次启动都判成“状态目录”，
    // 什么也解释不了。
    if is(SHARED_PARENTS) || tmp.is_some_and(|dir| dir == cwd) {
        return Err(CheckpointRefusal::SharedDirectory);
    }
    // 状态目录及其下一切。反方向——存储根在 cwd 内部——不算拒绝：
    // `store_exclude_line` 会把它挡在快照之外，项目照常工作。
    if state.is_some_and(|dir| cwd.starts_with(dir)) {
        return Err(CheckpointRefusal::StateDirectory);
    }
    Ok(())
}

// ===== 预检成本预算 =====

/// 下一次快照在自我关闭前最多哈希多少个文件。源码树远低于它；暂存目录或状态
/// 目录则一上来就爆表。
pub const DEFAULT_MAX_FILES: u64 = 20_000;

/// 下一次快照在自我关闭前最多哈希多少字节。
///
/// 冷快照的全部成本就是哈希，且是 O(字节数)——实测 470 MB 要 20 秒——但不同
/// 磁盘的吞吐能差约 20 倍，所以这里刻意**不**按时间标定。它陈述的是“项目是
/// 什么”：一个工作树里超过这么多**未被忽略**的内容，就是数据、媒体或暂存
/// 目录，无论磁盘多快，每轮整树快照都不是给它的工具。副作用是冷快照在普通
/// 硬件上被限制在一秒以内，最慢的盘也就几秒。
pub const DEFAULT_MAX_BYTES: u64 = 256 << 20; // 256 MiB

/// [`CheckpointStore::probe`] 最多可以花多久计数。一棵在这段时间内数不完的
/// 树，本身就说明这次快照不该尝试。
pub const DEFAULT_PROBE_TIME: std::time::Duration = std::time::Duration::from_millis(500);

/// 一次快照允许付出的上限——启动卡顿防护中“量化”的那一半，[`cwd_scope`] 是
/// “分类”的那一半。上限为 `0` 表示*不限*（沿用 `/settings` **Max tool calls**
/// 的约定）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SnapshotBudget {
    /// 一次快照最多哈希多少文件；`0` 表示不限。
    pub max_files: u64,
    /// 一次快照最多哈希多少字节；`0` 表示不限。
    pub max_bytes: u64,
    /// 探针自身最多花多少墙钟时间。
    pub max_time: std::time::Duration,
}

impl Default for SnapshotBudget {
    fn default() -> Self {
        Self {
            max_files: DEFAULT_MAX_FILES,
            max_bytes: DEFAULT_MAX_BYTES,
            max_time: DEFAULT_PROBE_TIME,
        }
    }
}

impl SnapshotBudget {
    /// `files`/`bytes` 的树是否越过了任一上限。恰好等于上限仍然通过；`0` 完全
    /// 关掉该项上限。
    #[must_use]
    pub fn exceeded(&self, files: usize, bytes: u64) -> bool {
        let over = |cap: u64, seen: u64| cap != 0 && seen > cap;
        over(self.max_files, files as u64) || over(self.max_bytes, bytes)
    }
}

/// [`CheckpointStore::probe`] 以何种方式结束——这和“树有多大”不是同一个问题，
/// 因为截止时间可能先于计数触发。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProbeOutcome {
    /// 在各项上限内数完了。
    #[default]
    WithinBudget,
    /// 文件或字节上限被突破；计数只是下界。
    OverBudget,
    /// [`SnapshotBudget::max_time`] 先到了，树根本没量完。
    OutOfTime,
}

/// 下一次快照的成本——[`CheckpointStore::probe`] 的判定。除非结果是
/// [`WithinBudget`](ProbeOutcome::WithinBudget)，否则计数只是下界：探针一旦
/// 撞上上限就停下，不会把答案已知的遍历走完。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SnapshotCost {
    /// 快照要哈希的文件数。
    pub files: usize,
    /// 这些文件占的字节数。
    pub bytes: u64,
    /// 探针如何结束。
    pub outcome: ProbeOutcome,
}

impl SnapshotCost {
    /// 这个成本所对应的拒绝理由；装得下则为 `None`。
    #[must_use]
    pub fn refusal(&self) -> Option<CheckpointRefusal> {
        match self.outcome {
            ProbeOutcome::WithinBudget => None,
            ProbeOutcome::OverBudget => Some(CheckpointRefusal::TooLarge {
                files: self.files,
                bytes: self.bytes,
            }),
            ProbeOutcome::OutOfTime => Some(CheckpointRefusal::TooSlow),
        }
    }
}

/// 解析一个 `ZEROTH_CHECKPOINT_MAX_*` 值：纯数字，或带二进制 `k`/`m`/`g` 后缀
/// 的字节数（大小写不敏感，`512k`、`2G`）。`0` 有意义——表示不限——所以只有
/// 缺失或解析失败才退回 `default`，绝不退成意外关闭的闸。
#[must_use]
pub fn parse_size_limit(value: Option<&str>, default: u64) -> u64 {
    let Some(raw) = value.map(str::trim).filter(|raw| !raw.is_empty()) else {
        return default;
    };
    let scale = match raw.as_bytes().last().map(|byte| byte.to_ascii_lowercase()) {
        Some(b'k') => 1 << 10,
        Some(b'm') => 1 << 20,
        Some(b'g') => 1 << 30,
        _ => 1,
    };
    let digits = if scale == 1 {
        raw
    } else {
        &raw[..raw.len() - 1]
    };
    let Ok(number) = digits.trim().parse::<u64>() else {
        return default;
    };
    number.checked_mul(scale).unwrap_or(default)
}

/// 给定 `ZEROTH_CHECKPOINTS` 的值时检查点是否启用（沿用 `ZEROTH_TOOLS` 开关的
/// 模式）：`0`/`false`/`no`/`off`（大小写不敏感）关闭，其余一律启用——包括
/// 未设置。
#[must_use]
pub fn enabled_by_env(value: Option<&str>) -> bool {
    match value {
        None => true,
        Some(raw) => !matches!(
            raw.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "no" | "off"
        ),
    }
}

/// `PATH` 上有没有 `git`——边界在启动时探一次，决定检查点能不能运行（缺 git
/// 时关闭功能，而不是每轮报错）。
///
/// **这是 `PATH` 查找，不是 `git --version` 子进程。** 在八核 Mac 上那次子进程
/// 实测 5–6 ms（2026-11-27 测，五次运行各 5.0–6.1 ms），而查找是内存里的目录
/// 扫描；后者在首帧之前跑，前者会在 macOS 的 shim 上卡对话框。
#[must_use]
pub fn git_available() -> bool {
    crate::subprocess::find_on_path(
        "git",
        std::env::var_os("PATH").as_deref(),
        crate::subprocess::is_executable_file,
    )
    .is_some()
}

/// 检查点功能背后的隔离 git 对象库——I/O 边界。每条 git 命令都跑在私有的
/// `GIT_DIR`（位于 `~/.zeroth/checkpoints` 下）上，以 cwd 作为分离的工作树，
/// 并有**自己的** config/index，因此从不碰用户真正的 `.git`、暂存区、分支或
/// 全局 git 配置。禁用的存储（没有根、缺 git，或 `ZEROTH_CHECKPOINTS=0`）让
/// 每个操作都成为无害的空操作。见 `docs/state/checkpoint.md`。
#[derive(Clone)]
pub struct CheckpointStore {
    /// 私有的对象库目录（`GIT_DIR`）。禁用时为空。
    git_dir: PathBuf,
    /// 内容被快照/恢复的目录（进程 cwd）。
    work_tree: PathBuf,
    /// 操作是否真的做事（有能力**且**已打开）。
    enabled: bool,
    /// 本机究竟能否快照——根存在、git 可用、cwd 属于项目。构造时固定下来：
    /// [`set_enabled`] 只能开关一个*有能力*的存储，`/settings` 的旋钮无法凭空
    /// 造出从来就不可能有的检查点（`docs/state/settings.md`）。
    ///
    /// [`set_enabled`]: CheckpointStore::set_enabled
    capable: bool,
    /// 当检查点根落在工作树内部时，让存储不进入自己快照的
    /// [`store_exclude_line`]；常见布局（存储在别处）为 `None`。
    self_exclude: Option<String>,
    /// 所有克隆共享的一把锁。启动快照与首轮快照是同一 `GIT_DIR` 上的两个
    /// 线程；git 自己的 `index.lock` 只会让输家静默失败，这把锁则把它们排成队
    /// （`docs/state/checkpoint.md`）。
    serial: Arc<Mutex<()>>,
}

impl CheckpointStore {
    /// 构造一个快照 `cwd` 的存储。`root` 是检查点根（`~/.zeroth/checkpoints`，
    /// 或 `ZEROTH_CHECKPOINTS_DIR`），`capable` 表示本机能否快照（PATH 上有
    /// `git`，且 cwd 属于项目）。`root` 为 `None` 或 `capable == false` 会得到
    /// 一个永久禁用的存储；否则初始启用，`/settings` 旋钮可借 [`set_enabled`]
    /// 翻转。构造是纯的——第一次 I/O 发生在 [`init`]。
    ///
    /// [`init`]: CheckpointStore::init
    /// [`set_enabled`]: CheckpointStore::set_enabled
    #[must_use]
    pub fn new(root: Option<&Path>, cwd: &Path, capable: bool) -> Self {
        let git_dir = match root {
            Some(root) => store_git_dir(root, cwd),
            None => PathBuf::new(),
        };
        // 根在工作树内部时，不排除就会被每次快照重新暂存，存储滚进自己
        // （docs/state/checkpoint.md）。
        let self_exclude = root.and_then(|root| store_exclude_line(cwd, root));
        let capable = capable && root.is_some();
        Self {
            enabled: capable,
            capable,
            git_dir,
            work_tree: cwd.to_path_buf(),
            self_exclude,
            serial: Arc::new(Mutex::new(())),
        }
    }

    /// 这个存储是否真的会快照/恢复。
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// 本机是否*可能*快照——忽略 `/settings` 开关，只看能力。禁用时旋钮据此
    /// 显示为不可用，而不是给一个重新武装“实测会卡启动数秒”的快照的开关
    /// （`docs/state/settings.md`）。
    #[must_use]
    pub fn is_capable(&self) -> bool {
        self.capable
    }

    /// 会话中途打开或关闭快照——`/settings` 的 **Checkpoints** 旋钮。从来没有
    /// 能力的存储无论怎么要求都保持关闭（`docs/state/settings.md`）。
    pub fn set_enabled(&mut self, on: bool) {
        self.enabled = on && self.capable;
    }

    /// 本次会话彻底停用这个存储——预检 [`probe`] 对“大到不适合每轮快照”的树
    /// 的判定。与 [`set_enabled`] 不同，这会连**能力**一起丢掉，于是 `/settings`
    /// 把该行报告为不可用，而不是提供一个会重新武装“实测会卡启动数秒”的快照
    /// 的开关。
    ///
    /// [`probe`]: CheckpointStore::probe
    /// [`set_enabled`]: CheckpointStore::set_enabled
    pub fn disable(&mut self) {
        self.capable = false;
        self.enabled = false;
    }

    /// 接在隔离存储上的 `git` [`Command`]：私有 `GIT_DIR`、分离的工作树、存储
    /// 本地的索引，以及与用户系统/全局 git 完全隔离的配置（`GIT_CONFIG_NOSYSTEM`，
    /// `GIT_CONFIG_GLOBAL` 指向存储本地——并不存在——的文件），无任何提示，
    /// 所有 stdio 都脱离终端。
    ///
    /// [`Command`]: std::process::Command
    fn git(&self) -> std::process::Command {
        use std::process::{Command, Stdio};
        let mut cmd = Command::new("git");
        for (name, value) in [
            ("GIT_DIR", self.git_dir.clone()),
            ("GIT_WORK_TREE", self.work_tree.clone()),
            ("GIT_INDEX_FILE", self.git_dir.join("index")),
            ("GIT_CONFIG_GLOBAL", self.git_dir.join("config.global")),
        ] {
            cmd.env(name, value);
        }
        cmd.env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .current_dir(&self.work_tree)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        cmd
    }

    /// 隔离存储不存在就初始化它，并（重新）写 `info/exclude`。幂等——每次启动
    /// 都可以安全调用。禁用的存储直接返回 `Ok(())`，不碰磁盘。
    pub fn init(&self) -> std::io::Result<()> {
        if !self.enabled {
            return Ok(());
        }
        create_private_dir(&self.git_dir)?;
        if !self.git_dir.join("HEAD").is_file() {
            self.bootstrap()?;
        }
        self.write_excludes()
    }

    /// 首次 `git init` 与存储本地配置。
    fn bootstrap(&self) -> std::io::Result<()> {
        // 固定的初始分支让 HEAD 在第一次提交时有效，不受用户
        // `init.defaultBranch` 影响；git 太老不认该参数时再退回。
        let inited = self
            .git()
            .args(["init", "--quiet", "--initial-branch=checkpoints"])
            .status()
            .is_ok_and(|status| status.success());
        if !inited {
            self.git().args(["init", "--quiet"]).status()?;
        }
        // 存储本地配置：身份，让 `commit` 无需用户自己的身份；关掉签名与 hook
        // （绝不挂起或 fork）；关掉自动 gc（让每次快照在恢复所执行的 reset 之后
        // 依然可达）。
        for (key, value) in [
            ("user.email", "checkpoints@zeroth.local"),
            ("user.name", "zeroth checkpoints"),
            ("commit.gpgsign", "false"),
            ("gc.auto", "0"),
            ("core.autocrlf", "false"),
            ("core.hooksPath", "/dev/null"),
        ] {
            let _ = self.git().args(["config", key, value]).status();
        }
        Ok(())
    }

    /// （重新）写存储的 `info/exclude`——这张黑名单让快照保持快速，更重要的是
    /// 让恢复时的 `git clean` 远离用户真正的 `.git` 和依赖目录。
    fn write_excludes(&self) -> std::io::Result<()> {
        let info = self.git_dir.join("info");
        create_private_dir(&info)?;
        let mut body = exclude_file_contents();
        if let Some(line) = &self.self_exclude {
            body.push_str(line);
        }
        std::fs::write(info.join("exclude"), body)
    }

    /// 下一次快照需要哈希什么，在**不**真正哈希的前提下量出来——[`SnapshotBudget`]
    /// 背后的预检探针。
    ///
    /// `git ls-files --others --exclude-standard -z` 精确列出 `git add -A` 将会
    /// 新暂存的路径，遵守工作树自己的 `.gitignore` 与存储的 `info/exclude`——
    /// 所以一个大部分被忽略的仓库不会被误拒。枚举比暂存便宜约 800 倍（实测
    /// 470 MB 的树上 26 ms 对 20 s），因为 git 只走目录和 stat、从不读内容；
    /// 这里再补上 `stat` 得到的大小，于是几个巨大的文件也能被抓到。
    ///
    /// 三重设限——文件上限、字节上限和 [`SnapshotBudget::max_time`]——一旦触发
    /// 就立刻杀掉子进程，病态的树只花掉预算，而不是走完整趟遍历。**热**存储的
    /// 答案天然很小：只列新文件，而那正是这次快照要哈希的东西。
    ///
    /// 禁用的存储，或任何 git 运行失败，都报告一个“装得下”的成本——探针绝不
    /// 因自己的不确定而关闭功能。
    #[must_use]
    pub fn probe(&self, budget: &SnapshotBudget) -> SnapshotCost {
        if !self.enabled {
            return SnapshotCost::default();
        }
        let child = self
            .git()
            .args(["ls-files", "--others", "--exclude-standard", "-z"])
            .stdout(std::process::Stdio::piped())
            .spawn();
        match child {
            Ok(child) => self.measure(child, budget),
            Err(_) => SnapshotCost::default(),
        }
    }

    /// 收割探针子进程：无论走哪条路径都先杀后等，不留僵尸。
    fn reap(child: &mut std::process::Child) {
        let _ = child.kill();
        let _ = child.wait();
    }

    /// 读取探针子进程的输出并累计成本；无论走哪条路径都会收割子进程。
    fn measure(&self, mut child: std::process::Child, budget: &SnapshotBudget) -> SnapshotCost {
        use std::io::Read;

        let mut cost = SnapshotCost::default();
        let Some(mut pipe) = child.stdout.take() else {
            Self::reap(&mut child);
            return cost;
        };
        let started = std::time::Instant::now();
        let mut buffer = [0u8; 64 * 1024];
        let mut buffered: Vec<u8> = Vec::new();
        'scan: loop {
            match pipe.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(taken) => buffered.extend_from_slice(&buffer[..taken]),
            }
            while let Some(end) = buffered.iter().position(|byte| *byte == 0) {
                let path: Vec<u8> = buffered[..end].to_vec();
                buffered.drain(..=end);
                cost.files += 1;
                cost.bytes += self.entry_size(&path);
                if budget.exceeded(cost.files, cost.bytes) {
                    cost.outcome = ProbeOutcome::OverBudget;
                    break 'scan;
                }
                if started.elapsed() > budget.max_time {
                    cost.outcome = ProbeOutcome::OutOfTime;
                    break 'scan;
                }
            }
        }
        Self::reap(&mut child);
        cost
    }

    /// 探针流里一个工作树相对路径的磁盘大小。用 `symlink_metadata`，于是符号
    /// 链接按链接本身计，绝不跟出树外；读不到的条目算零。
    fn entry_size(&self, path: &[u8]) -> u64 {
        #[cfg(unix)]
        let relative = {
            use std::os::unix::ffi::OsStrExt;
            PathBuf::from(std::ffi::OsStr::from_bytes(path))
        };
        #[cfg(not(unix))]
        let relative = PathBuf::from(String::from_utf8_lossy(path).into_owned());
        std::fs::symlink_metadata(self.work_tree.join(relative))
            .map_or(0, |metadata| metadata.len())
    }

    /// 把整个工作树快照成一次新提交并返回其 SHA——即记在当前对话长度上的代码
    /// 状态。`--allow-empty` 让什么都没改的轮次也对应一个不同且可恢复的 SHA。
    /// 禁用或任一 git 步骤失败时返回 `None`（记录就此跳过这一点；TUI 绝不因
    /// 检查点而死）。
    #[must_use]
    pub fn snapshot(&self, message: &str) -> Option<String> {
        if !self.enabled {
            return None;
        }
        let _serial = self.serial.lock().unwrap_or_else(|err| err.into_inner());
        // 暂存了过期或部分内容的索引所做出的提交，并不是当前树的快照——尤其在
        // 它是破坏性恢复前的安全备份时。暂存只要有任何一步失败就拒绝。
        if !self.stage_and_commit(message)? {
            return None;
        }
        self.head()
    }

    /// `git add -A` 随后提交暂存区，一次锁内完成；`None` 表示 git 根本无法
    /// 运行，内部任一步失败则是 `Some(false)`。
    fn stage_and_commit(&self, message: &str) -> Option<bool> {
        let staged = self.git().args(["add", "-A"]).status().ok()?;
        if !staged.success() {
            return Some(false);
        }
        let committed = self
            .git()
            .args([
                "commit",
                "--quiet",
                "--allow-empty",
                "--no-verify",
                "-m",
                message,
            ])
            .status()
            .ok()?;
        Some(committed.success())
    }

    /// 当前 `HEAD` 的 SHA，读不到时为 `None`。`git()` 默认把 stdout 设为 null
    /// （对调用 `status()` 的地方是对的），所以这里要重新接上管道——
    /// `Command::output` 会保留显式设置的 stdout，而 null 会悄悄吞掉 SHA。
    fn head(&self) -> Option<String> {
        let output = self
            .git()
            .args(["rev-parse", "HEAD"])
            .stdout(std::process::Stdio::piped())
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let sha = String::from_utf8(output.stdout).ok()?;
        let sha = sha.trim().to_owned();
        (!sha.is_empty()).then_some(sha)
    }

    /// 把工作树恢复到 `commit`：受跟踪文件重置到该提交，此后新建的文件删除
    /// （`git clean`，遵守排除规则，所以用户的 `.git`/依赖目录绝不会被删）。
    /// 成功返回 `Ok(true)`，提交对本存储未知（记录于别的 cwd，或检查点已禁用）
    /// 返回 `Ok(false)`，spawn git 的 I/O 失败返回 `Err`。**会破坏**当前工作
    /// 树——调用方先做一次备份快照（可通过存储的 reflog 找回）。
    pub fn restore(&self, commit: &str) -> std::io::Result<bool> {
        if !self.enabled {
            return Ok(false);
        }
        let _serial = self.serial.lock().unwrap_or_else(|err| err.into_inner());
        // 这个 SHA 必须是本存储（按 cwd 隔离）里存在的提交。
        if !self.known_commit(commit)? {
            return Ok(false);
        }
        let reset = self
            .git()
            .args(["reset", "--quiet", "--hard", commit])
            .status()?
            .success();
        if !reset {
            return Ok(false);
        }
        // 删掉快照之后新增的文件；`-d` 处理目录，不带 `-x`，于是被忽略/排除的
        // 路径（用户的 .git、依赖目录）得以保留。
        let _ = self.git().args(["clean", "-fdq"]).status()?;
        Ok(true)
    }

    /// `commit` 是不是本存储里的一个提交？
    fn known_commit(&self, commit: &str) -> std::io::Result<bool> {
        let probe = format!("{commit}^{{commit}}");
        let status = self.git().args(["cat-file", "-e", &probe]).status()?;
        Ok(status.success())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn cp(after: usize, commit: &str) -> Checkpoint {
        Checkpoint {
            after,
            commit: commit.to_owned(),
        }
    }

    #[test]
    fn restore_target_picks_the_latest_snapshot_at_or_before_the_rewind() {
        let history = [cp(0, "pristine"), cp(2, "after-one"), cp(4, "after-two")];
        for (target, expected) in [
            // /resume（usize::MAX）→ 最后一个快照。
            (usize::MAX, "after-two"),
            // 回溯到位置 4 → 捕获于 4 的快照。
            (4, "after-two"),
            // 回溯到位置 3（两个快照之间）→ 位置 2 那个。
            (3, "after-one"),
            (2, "after-one"),
            // 回溯到第一条消息 → 最初那份快照。
            (1, "pristine"),
            (0, "pristine"),
        ] {
            assert_eq!(restore_target(&history, target), Some(expected), "{target}");
        }
    }

    #[test]
    fn restore_target_is_none_when_nothing_qualifies() {
        assert_eq!(restore_target(&[], 5), None);
        // 只有较晚的快照（没有最初那份），而回退点在其之前。
        let late_only = [cp(3, "a")];
        assert_eq!(restore_target(&late_only, 2), None);
    }

    #[test]
    fn restore_target_breaks_ties_toward_the_most_recent() {
        // 两个快照长度相同——后记录的胜出。
        let rival = [cp(2, "old"), cp(2, "new")];
        assert_eq!(restore_target(&rival, 2), Some("new"));
        assert_eq!(restore_target(&rival, usize::MAX), Some("new"));
    }

    #[test]
    fn retain_surviving_drops_snapshots_past_the_truncation() {
        let mut cps = vec![cp(0, "a"), cp(2, "b"), cp(4, "c"), cp(6, "d")];
        retain_surviving(&mut cps, 3);
        assert_eq!(cps.len(), 2);
        assert_eq!(cps, vec![cp(0, "a"), cp(2, "b")]);
        retain_surviving(&mut cps, 0);
        assert_eq!(cps.as_slice(), [cp(0, "a")]);
    }

    #[test]
    fn store_git_dir_dashes_the_cwd_into_one_segment() {
        let root = Path::new("/home/user/.zeroth/checkpoints");
        let cwd = Path::new("/home/user/my proj");
        assert_eq!(
            store_git_dir(root, cwd),
            PathBuf::from("/home/user/.zeroth/checkpoints/-home-user-my-proj")
        );
    }

    #[test]
    fn exclude_file_always_shields_the_users_real_git() {
        let body = exclude_file_contents();
        assert!(body.contains(".git/\n"), "the user's .git must be excluded");
        assert!(body.ends_with('\n'));
        // 每个模式一行，且原样照抄清单。
        assert_eq!(body.lines().collect::<Vec<_>>(), CHECKPOINT_EXCLUDES);
    }

    #[test]
    fn enabled_by_env_defaults_on_and_reads_the_disabling_words() {
        for on in [None, Some("1"), Some("yes"), Some("")] {
            assert!(enabled_by_env(on), "{on:?} should enable");
        }
        for off in ["0", "false", "no", "off", "OFF", " False "] {
            assert!(!enabled_by_env(Some(off)), "{off:?} should disable");
        }
    }

    // ===== cwd_scope（“zeroth 在大目录里卡死”那道闸） =====

    /// 常见布局：`$HOME=/home/user`，状态目录 `~/.zeroth`，存储根
    /// `~/.zeroth/checkpoints`，`$TMPDIR` 未设置。
    fn sample_env() -> CheckpointEnv<'static> {
        CheckpointEnv {
            home: Some(Path::new("/home/user")),
            state_dir: Some(Path::new("/home/user/.zeroth")),
            tmp_dir: None,
        }
    }

    #[track_caller]
    fn refusal_for(cwd: &str) -> CheckpointRefusal {
        cwd_scope(Path::new(cwd), &sample_env()).expect_err("should be refused")
    }

    #[track_caller]
    fn allowed(cwd: &str) {
        assert_eq!(
            cwd_scope(Path::new(cwd), &sample_env()),
            Ok(()),
            "{cwd} refused"
        );
    }

    #[test]
    fn cwd_scope_accepts_project_directories() {
        for project in [
            "/home/user/proj",
            "/home/user/code/deep/nested",
            // 共享目录*内部*的项目没问题——只拒绝共享父目录本身（smoke 套件的
            // `mktemp -d` 工作目录）。
            "/tmp/scratch",
            "/var/tmp/build-42",
            "/mnt/data/proj",
            "/media/usb/proj",
            "/srv/www/site",
            "/opt/vendor/app",
            // `/home/username` 是 `/home/user` 的*兄弟*，不是家目录本身——按组件
            // 匹配，不是按前缀匹配。
            "/home/username",
            // `/var` 下的项目（不是 `/var` 本身）照常做检查点。
            "/var/www/app",
        ] {
            allowed(project);
        }
    }

    #[test]
    fn cwd_scope_refuses_the_home_directory_and_its_ancestors() {
        assert_eq!(refusal_for("/home/user"), CheckpointRefusal::HomeDirectory);
        // 家目录的祖先包含家目录——快照它们更糟。
        assert_eq!(refusal_for("/home"), CheckpointRefusal::HomeDirectory);
        // `$HOME` 末尾带斜杠（很常见）也必须匹配。
        let trailing = CheckpointEnv {
            home: Some(Path::new("/home/user/")),
            ..sample_env()
        };
        assert_eq!(
            cwd_scope(Path::new("/home/user"), &trailing),
            Err(CheckpointRefusal::HomeDirectory)
        );
    }

    #[test]
    fn cwd_scope_refuses_filesystem_roots_even_without_a_home() {
        assert_eq!(refusal_for("/"), CheckpointRefusal::FilesystemRoot);
        // 无法确定的 cwd（空路径，没有父目录）永远不快照。
        let bare = CheckpointEnv::default();
        for root in ["/", ""] {
            assert_eq!(
                cwd_scope(Path::new(root), &bare),
                Err(CheckpointRefusal::FilesystemRoot),
                "{root:?}"
            );
        }
    }

    #[test]
    fn cwd_scope_refuses_the_apps_own_state_directory_and_everything_under_it() {
        // `~/.zeroth` 里放着 rollout、后台任务日志——以及检查点存储本身。快照它
        // 等于让存储每轮把自己的对象再哈希一遍：被跟踪文件数每次翻倍，存储无限
        // 膨胀（用户报告的 2 GB `.zeroth`）。
        for inside in [
            "/home/user/.zeroth",
            "/home/user/.zeroth/sessions",
            "/home/user/.zeroth/checkpoints/-home-user-proj",
        ] {
            assert_eq!(
                refusal_for(inside),
                CheckpointRefusal::StateDirectory,
                "{inside}"
            );
        }
    }

    #[test]
    fn a_cwd_that_contains_the_store_still_checkpoints() {
        // 自我包含 bug 的另一个方向由 `store_exclude_line` 而非拒绝来回答：把
        // ZEROTH_CHECKPOINTS_DIR 放在项目*内部*是一种配置选择，为此夺走整个功能
        // 比单纯不暂存存储更糟。
        allowed("/home/user/proj");
        let work_tree = Path::new("/home/user/proj");
        assert_eq!(
            store_exclude_line(work_tree, &work_tree.join(".checkpoints")),
            Some("/.checkpoints/\n".to_string())
        );
    }

    // ===== store_exclude_line（存储绝不暂存自己） =====

    #[test]
    fn store_exclude_line_anchors_a_root_inside_the_work_tree() {
        // 以开头的 `/` 锚定，只匹配工作树根下*那个*目录，不会误伤项目深处同名
        // 的目录。
        let tree = Path::new("/home/user/proj");
        for (store, expected) in [
            ("/home/user/proj/.ck", "/.ck/\n"),
            ("/home/user/proj/build/snapshots", "/build/snapshots/\n"),
        ] {
            assert_eq!(
                store_exclude_line(tree, Path::new(store)).as_deref(),
                Some(expected),
                "{store}"
            );
        }
    }

    #[test]
    fn a_symlinked_spelling_of_one_path_still_excludes_the_store() {
        // 这里钉住的故障：`ZEROTH_CHECKPOINTS_DIR` 是用户随手输入的，而 `cwd` 在
        // 启动时已解析，于是在 macOS 上 cwd 为 `/private/tmp/proj`、
        // 存储写作 `/tmp/link/ckpts` 时，两者其实是同一个目录。词法比较会判成
        // “在树外”，不写排除行，存储被每次快照重新暂存直到滚进自己。
        let tmp = tempfile::tempdir().expect("tempdir");
        let project = tmp.path().join("project");
        std::fs::create_dir_all(&project).expect("mkdir");
        let link = tmp.path().join("link");
        std::os::unix::fs::symlink(&project, &link).expect("symlink");

        // cwd 已解析，存储则经由链接命名。
        let real_cwd = std::fs::canonicalize(&project).expect("canonical");
        let store = link.join("ckpts");
        let line = store_exclude_line(&real_cwd, &store)
            .expect("the store is inside the tree whichever way it is spelled");
        assert_eq!(line, "/ckpts/\n");
    }

    #[test]
    fn a_store_that_really_is_outside_still_gets_no_line() {
        // 修复不能把每条路径都变成排除项。
        let tmp = tempfile::tempdir().expect("tempdir");
        let project = tmp.path().join("project");
        let elsewhere = tmp.path().join("elsewhere");
        std::fs::create_dir_all(&project).expect("mkdir");
        std::fs::create_dir_all(&elsewhere).expect("mkdir");
        assert_eq!(store_exclude_line(&project, &elsewhere), None);
    }

    #[test]
    fn a_store_path_that_does_not_exist_yet_is_still_placed() {
        // 存储在这之后才创建，所以对它 `canonicalize` 会失败；解析的是最深的已
        // 存在祖先。
        let tmp = tempfile::tempdir().expect("tempdir");
        let project = tmp.path().join("project");
        std::fs::create_dir_all(&project).expect("mkdir");
        let store = project.join("deep").join("not-yet").join("ckpts");
        assert_eq!(
            store_exclude_line(&project, &store),
            Some("/deep/not-yet/ckpts/\n".to_string())
        );
    }

    #[test]
    fn store_exclude_line_is_none_when_the_store_is_outside_the_work_tree() {
        // 常见布局——没什么可排除的；名字只是前缀相同的兄弟目录并不在树内；
        // 工作树本身不是工作树*之内*的路径。
        let tree = Path::new("/home/user/proj");
        for outside in [
            "/home/user/.zeroth/checkpoints",
            "/home/user/project-ck",
            "/home/user/proj",
        ] {
            assert_eq!(
                store_exclude_line(tree, Path::new(outside)),
                None,
                "{outside}"
            );
        }
    }

    #[test]
    fn store_exclude_line_escapes_gitignore_metacharacters() {
        // 字面路径必须保持字面：`[`、`]`、`*`、`?` 在 exclude 文件里是通配语法，
        // 否则名为 `ck[1]` 的项目目录会排除掉 `ck1` 而不是它自己。
        for (store, expected) in [("/p/ck[1]", "/ck\\[1\\]/\n"), ("/p/a*b?c", "/a\\*b\\?c/\n")] {
            assert_eq!(
                store_exclude_line(Path::new("/p"), Path::new(store)).as_deref(),
                Some(expected),
                "{store}"
            );
        }
    }

    #[test]
    fn cwd_scope_refuses_shared_scratch_parents_themselves() {
        // `/tmp` 是每个程序的暂存区：哈希它会卡启动好几秒，恢复时的
        // `git clean -fd` 还会删掉别的进程的文件。
        for shared in [
            "/tmp", "/var/tmp", "/var", "/opt", "/srv", "/mnt", "/media", "/Users", "/Volumes",
        ] {
            assert_eq!(
                refusal_for(shared),
                CheckpointRefusal::SharedDirectory,
                "{shared} must be refused"
            );
        }
    }

    #[test]
    fn cwd_scope_refuses_the_platform_tmpdir_itself_but_not_a_project_in_it() {
        // macOS 的每用户 `$TMPDIR`（`/var/folders/xx/yyy/T/`）是 `/tmp` 的另一个
        // 名字，任何固定清单都叫不出它。
        let platform_tmp = Path::new("/var/folders/8k/qq/T");
        let with_tmpdir = CheckpointEnv {
            tmp_dir: Some(platform_tmp),
            ..sample_env()
        };
        assert_eq!(
            cwd_scope(platform_tmp, &with_tmpdir),
            Err(CheckpointRefusal::SharedDirectory)
        );
        // 它内部的 `mktemp -d` 工作目录是普通项目。
        let scratch = platform_tmp.join("tmp.AbC");
        assert_eq!(cwd_scope(&scratch, &with_tmpdir), Ok(()));
        // 空的 `$TMPDIR` 不保护任何东西（否则会禁掉所有路径）。
        let degenerate = CheckpointEnv {
            tmp_dir: Some(Path::new("")),
            ..sample_env()
        };
        assert_eq!(cwd_scope(Path::new("/home/user/proj"), &degenerate), Ok(()));
    }

    #[test]
    fn cwd_scope_refuses_pseudo_filesystems_and_everything_under_them() {
        // 这些压根不是普通文件系统：快照它们没有意义，而 `/dev/shm`、`/run` 是
        // 共享暂存区，里面是其他活进程的文件。按子树匹配，因为 `/dev/shm` 和
        // `/proc/1` 和它们的根一样错。
        for tree in [
            "/proc",
            "/proc/1",
            "/sys",
            "/sys/kernel",
            "/dev",
            "/dev/shm",
            "/run",
            "/run/user/1000",
        ] {
            assert_eq!(
                refusal_for(tree),
                CheckpointRefusal::SystemDirectory,
                "{tree} must be refused"
            );
        }
    }

    #[test]
    fn cwd_scope_refuses_system_roots_but_not_projects_inside_them() {
        // `/usr`、`/etc` 之流作为*目录*被拒绝——没人会把整个 `/usr` 当项目——但
        // 确实有人把代码放在 `/usr/local/src`、把 `/etc/nginx` 纳入版本控制，所以
        // 子树归他们。
        for root in ["/usr", "/etc", "/boot", "/bin", "/sbin", "/lib64", "/root"] {
            assert_eq!(
                refusal_for(root),
                CheckpointRefusal::SystemDirectory,
                "{root} must be refused"
            );
        }
        for project in ["/usr/local/src/myproject", "/etc/nginx", "/root/proj"] {
            allowed(project);
        }
    }

    #[test]
    fn cwd_scope_ignores_a_degenerate_home() {
        // `HOME=""` 除根规则外不保护任何东西。
        let degenerate = CheckpointEnv {
            home: Some(Path::new("")),
            state_dir: None,
            tmp_dir: None,
        };
        assert_eq!(cwd_scope(Path::new("/data/x"), &degenerate), Ok(()));
    }

    #[test]
    fn every_refusal_explains_itself_in_one_line() {
        // 边界弹出的 toast——功能绝不能一声不吭地消失（用户报告的“它就是卡/什么
        // 也不做”）。
        let sample = CheckpointRefusal::TooLarge {
            files: 12_000,
            bytes: 493_000_000,
        };
        for refusal in [
            CheckpointRefusal::FilesystemRoot,
            CheckpointRefusal::HomeDirectory,
            CheckpointRefusal::StateDirectory,
            CheckpointRefusal::SharedDirectory,
            CheckpointRefusal::SystemDirectory,
            sample,
        ] {
            let text = refusal.to_string();
            assert!(text.starts_with("Checkpoints off — "), "{text}");
            assert_eq!(text.lines().count(), 1, "{text}");
        }
        assert_eq!(
            sample.to_string(),
            "Checkpoints off — 12000 files / 470 MB is too big to snapshot per turn",
        );
        assert_eq!(
            CheckpointRefusal::TooLarge {
                files: 1,
                bytes: 900,
            }
            .to_string(),
            "Checkpoints off — 1 file / 900 B is too big to snapshot per turn",
        );
    }

    #[test]
    fn snapshot_notice_names_what_the_snapshot_will_hash() {
        // 预检公告（docs/state/checkpoint.md）：`git add -A` 是 O(字节数)，而会话
        // 启动快照在第一帧画出之前就跑，所以即将付出的几秒钟先报出来。
        let cost = SnapshotCost {
            files: 326,
            bytes: 8_336_000,
            outcome: ProbeOutcome::WithinBudget,
        };
        assert_eq!(
            snapshot_notice(&cost).as_deref(),
            Some("Snapshotting 326 files (7.9 MB) for checkpoints…")
        );
    }

    #[test]
    fn a_single_file_snapshot_notice_is_not_pluralised() {
        let cost = SnapshotCost {
            files: 1,
            bytes: 11,
            outcome: ProbeOutcome::WithinBudget,
        };
        assert_eq!(
            snapshot_notice(&cost).as_deref(),
            Some("Snapshotting 1 file (11 B) for checkpoints…")
        );
    }

    #[test]
    fn a_warm_store_with_nothing_new_says_nothing() {
        // 在没变过的 cwd 里重启，探针结果为零（存储已经装下了一切）——禁用的存储
        // 探针也返回同样的默认值——于是普通重启保持安静。
        assert_eq!(snapshot_notice(&SnapshotCost::default()), None);
    }

    // ===== 预检成本预算 =====

    #[test]
    fn a_probe_that_ran_out_of_time_says_so_instead_of_guessing_a_size() {
        // 截止时间先触发，说明树慢到*数*不完，与它多大无关——把目前数到的几个
        // 文件当作理由（“31 个文件太大”）是在撒谎。
        let timed_out = SnapshotCost {
            files: 31,
            bytes: 2048,
            outcome: ProbeOutcome::OutOfTime,
        };
        assert_eq!(
            timed_out.refusal(),
            Some(CheckpointRefusal::TooSlow),
            "a deadline is its own reason"
        );
        assert_eq!(
            CheckpointRefusal::TooSlow.to_string(),
            "Checkpoints off — this directory is too slow to scan, let alone snapshot",
        );
    }

    #[test]
    fn the_budget_flags_a_tree_past_either_cap() {
        let budget = SnapshotBudget {
            max_files: 100,
            max_bytes: 1_000,
            max_time: Duration::from_millis(500),
        };
        assert!(!budget.exceeded(99, 999));
        assert!(!budget.exceeded(100, 1_000), "the cap itself still fits");
        assert!(budget.exceeded(101, 0), "too many files");
        assert!(budget.exceeded(0, 1_001), "too many bytes");
    }

    #[test]
    fn a_zero_cap_means_no_limit() {
        // `/settings` **Max tool calls** 的约定：0 就是“没有上限”。
        let budget = SnapshotBudget {
            max_files: 0,
            max_bytes: 0,
            max_time: Duration::from_millis(500),
        };
        assert!(!budget.exceeded(usize::MAX, u64::MAX));
    }

    #[test]
    fn parse_size_limit_reads_plain_numbers_and_binary_suffixes() {
        for (text, expected) in [
            ("20000", 20_000),
            ("512k", 512 * 1024),
            ("64M", 64 * 1024 * 1024),
            (" 2g ", 2 * 1024 * 1024 * 1024),
            // `0` 有意义（不限）——绝不是默认值。
            ("0", 0),
        ] {
            assert_eq!(parse_size_limit(Some(text), 7), expected, "{text:?}");
        }
        // 未设置或不可解析时退回默认值，而不是悄悄关掉闸。
        for missing in [None, Some("lots"), Some("")] {
            assert_eq!(parse_size_limit(missing, 7), 7, "{missing:?}");
        }
    }
}

#[cfg(test)]
mod availability_tests {
    //! `git_available` 是一次 `PATH` 查找——首帧路径上的契约
    //! （`docs/ops/startup.md`）。

    #[test]
    fn git_availability_follows_the_path_not_a_child_process() {
        // 测试二进制运行在装了 `git` 的地方（CI 和本套件支持的所有开发机），所以
        // 查找必须找到它——而且不能 spawn：那次 spawn 在首帧里要 5–6 ms，在 macOS
        // 的 shim 上还可能卡对话框。
        assert!(
            crate::checkpoint::git_available(),
            "git is on PATH here; the lookup must agree"
        );
    }
}
