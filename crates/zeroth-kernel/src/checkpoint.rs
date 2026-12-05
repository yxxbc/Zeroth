//! 文件系统检查点——按轮次给工作目录做快照，让回退对话（`/resume`、Esc-Esc
//! 回溯）不仅能倒转聊天记录，还能**把代码**恢复成当时的样子。见
//! `docs/state/checkpoint.md`。
//!
//! 分两层，沿用仓库一贯的切法（纯核心做单测，边界 I/O 交给 smoke/集成测试）：
//!
//! - **纯核心**——[`Checkpoint`] 以及本文件的自由函数：历史与快照的映射
//!   （[`restore_target`]/[`retain_surviving`]）、存储路径推导
//!   （[`store_git_dir`]）、忽略文件内容（[`exclude_file_contents`]）、环境开关
//!   （[`enabled_by_env`]），以及“值不值得快照”这道闸的两半——按类别判定的
//!   [`cwd_scope`]（绝不允许文件系统根、家目录、zeroth 自己的状态目录、伪文件系统
//!   或 `/tmp` 这类共享暂存父目录），和 [`SnapshotBudget`] 的成本上限；另有
//!   [`store_exclude_line`]，确保落在工作树内部的存储不会把自己也快照进去；
//! - **边界**——[`CheckpointStore`]：一个*隔离*的 git 对象库，用自己的 `GIT_DIR`
//!   （从不碰用户的 `.git`、分支或索引），提交记录整个 cwd，能把 cwd 恢复到其中
//!   任一提交，并通过 [`probe`](CheckpointStore::probe) 在**付出代价之前**估算下一
//!   次快照要花多少。由 `tests/checkpoint_store.rs` 和 `scripts/smoke.sh` 验证。
//!
//! 两道闸针对的是同一件事：会话启动时的快照要对整棵树做 `git add -A`，复杂度是
//! O(字节数)。修复前实测一个 235 MB 的工作目录要 9.7 秒；`/tmp` 和 `~/.zeroth`
//! 正是会把启动拖到几十秒的那类目录。存储的串行锁还负责把它与第一轮快照排开。
//!
//! 存储按工作目录分键，因此同一目录下的每次会话共用一个对象库：早先某次运行记录
//! 的检查点，在之后 `/resume` 那场会话时依然可恢复。记录于*另一个*目录的检查点对
//! 本存储来说并不存在，恢复它只会安静地什么都不做
//! （[`CheckpointStore::restore`] 返回 `Ok(false)`）。

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// 一个已记录的检查点：`after` 条历史项结束之后，工作目录的样子是提交 `commit`
/// （隔离存储里的 SHA）。按历史长度而非某一项来键控，这样截断（回溯）时可以丢掉
/// 描述“已不存在的未来”的那些，并在任一回退点挑出幸存者——见 [`restore_target`]。
///
/// [`HistoryItem`]: zeroth_model::types::HistoryItem
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checkpoint {
    /// 本次快照之前的历史项数量——也就是它记录代码状态时对话的长度。
    pub after: usize,
    /// 该快照在隔离存储中产生的提交 SHA。
    pub commit: String,
}

/// 把历史回退到 `target_len` 项时应当恢复的提交：在所有仍然存在的快照里，取
/// `after <= target_len` 的最大者。一个都不符合时返回 `None`（回退到第一个快照
/// 之前，或列表为空）。
///
/// 两种回退都走这里：
/// - **回溯到某条用户消息**（历史位置 `P`）先把历史截到 `P`，再恢复
///   `restore_target(cps, P)`——也就是用户当初发出那条消息时看到的状态（上一轮
///   结束时 `after == P`，首条消息则是最初的 `after == 0` 快照）；
/// - **`/resume`** 恢复 `restore_target(cps, usize::MAX)`——最后一个快照，即保存
///   下来的对话结束时的代码。
///
/// 出现并列（两个快照的 `after` 相同）时取**后**一个：检查点按时间追加，因此同一
/// 时点的最近一次捕获胜出。
#[must_use]
pub fn restore_target(checkpoints: &[Checkpoint], target_len: usize) -> Option<&str> {
    let mut best: Option<&Checkpoint> = None;
    for checkpoint in checkpoints {
        if checkpoint.after > target_len {
            continue;
        }
        if best.is_none_or(|current| current.after <= checkpoint.after) {
            best = Some(checkpoint);
        }
    }
    best.map(|checkpoint| checkpoint.commit.as_str())
}

/// 丢掉描述“历史里已不存在的未来”的检查点：历史截断到 `len` 项（回溯）之后，
/// 任何 `after > len` 的快照都过期了，其余保持原有顺序。与 rollout 文件的截断重写
/// 保持一致，内存里的列表和磁盘上的行才不会错位。
pub fn retain_surviving(checkpoints: &mut Vec<Checkpoint>, len: usize) {
    let kept = std::mem::take(checkpoints)
        .into_iter()
        .filter(|checkpoint| checkpoint.after <= len)
        .collect();
    *checkpoints = kept;
}

/// `cwd` 在 `root` 之下的隔离存储 `GIT_DIR`（例如 `~/.zeroth/checkpoints`）：
/// 每个工作目录一个，用 cwd 的每个非字母数字字符替换成 `-` 来分键
/// （`/home/user/proj` → `-home-user-proj`），同一目录的所有会话共用一个对象库。
/// 纯函数：`root` 由边界注入。
#[must_use]
pub fn store_git_dir(root: &Path, cwd: &Path) -> PathBuf {
    let dashed = cwd
        .to_string_lossy()
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
        .collect::<String>();
    root.join(dashed)
}

/// 永远不进检查点的路径，写进存储的 `info/exclude`。项目自己的 `.gitignore`
/// 本就会把大部分构建/依赖目录挡在 `git add -A` 之外（影子存储像任何 git 命令
/// 一样读它们）；这里是给没有 `.gitignore` 的目录兜底——最重要的，是用户真正的
/// `.git` 元数据，恢复时的 `git clean` 绝不能删掉它。
pub const CHECKPOINT_EXCLUDES: &[&str] = &[
    ".git/",
    ".zeroth/",
    // 凭据和密钥材料永不入快照：恢复时的 `git clean` 不能删它们，存储也不该
    // 复制它们。
    ".env",
    ".env.*",
    "*.pem",
    "*.key",
    "id_rsa",
    "id_ed25519",
    "authorized_keys",
    ".netrc",
    ".npmrc",
    ".git-credentials",
    ".ssh/",
    ".aws/",
    ".gnupg/",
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

/// 建一个只有当前用户能读的存储目录（Unix 上 0700）：检查点存储保存着所有被快照
/// 的文件，其中可能有用户尚未公开的源码和配置。
fn create_private_dir(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path)
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(path)
    }
}

/// 把路径的符号链接和 `..` 尽量解析掉，用来比较同一个目录的两种写法。
///
/// `canonicalize` 在路径尚不存在时会失败——存储是在这之后才创建的——所以先解析
/// 最深的已存在祖先，再把剩下的原样接上。沿途什么都不存在时退回给定路径，保留
/// 词法上的答案，而不是凭空编一个。
fn resolve_for_compare(path: &Path) -> PathBuf {
    if let Ok(resolved) = std::fs::canonicalize(path) {
        return resolved;
    }
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    let mut current = path;
    loop {
        let (Some(parent), Some(name)) = (current.parent(), current.file_name()) else {
            return path.to_path_buf();
        };
        tail.push(name.to_os_string());
        if let Ok(mut resolved) = std::fs::canonicalize(parent) {
            for name in tail.iter().rev() {
                resolved.push(name);
            }
            return resolved;
        }
        current = parent;
    }
}

/// 存储 `info/exclude` 文件的内容——[`CHECKPOINT_EXCLUDES`] 一行一个，末尾带换行。
#[must_use]
pub fn exclude_file_contents() -> String {
    CHECKPOINT_EXCLUDES
        .iter()
        .map(|pattern| format!("{pattern}\n"))
        .collect()
}

/// 本会话为何关闭检查点——边界给出的原因，在首帧以单行 toast 展示给用户。功能
/// *无声地*自我禁用，正是当初那个启动卡顿难以定位的原因：“zeroth 在 `/tmp` 里
/// 要几秒才起来”和“检查点在这里什么也不做”是同一件事的两面。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckpointRefusal {
    /// 文件系统根（`/`、盘符根），或没有父目录的空 cwd。
    FilesystemRoot,
    /// 家目录本身，或它的某个祖先（`/home`）。
    HomeDirectory,
    /// zeroth 自己的状态目录（`~/.zeroth`）及其下一切：rollout、输入历史、
    /// 每个项目的检查点存储都在那里。cwd 只是*包含*本会话的存储不算拒绝——
    /// 那个方向交给 [`store_exclude_line`]。
    StateDirectory,
    /// 共享的暂存或挂载父目录（`/tmp`、`/var/tmp`、`/mnt`、`$TMPDIR`……）。不是
    /// 项目：那里放着别的程序的文件，恢复时的 `git clean -fd` 会删掉它们。
    SharedDirectory,
    /// 伪文件系统（[`SYSTEM_TREES`]——`/proc`、`/sys`、`/dev`、`/run`）及其下
    /// 一切，或系统根（[`SYSTEM_ROOTS`]——`/usr`、`/etc`、`/root`……）本身。
    SystemDirectory,
    /// 这棵树大到不适合每轮快照——预检探针的判定（[`SnapshotBudget`]）。
    TooLarge {
        /// 下一次快照至少要对多少个文件做哈希（探针一旦超限就停，所以这是下界）。
        files: usize,
        /// 这些文件占的字节数。
        bytes: u64,
    },
    /// 扫描都嫌慢，更别说快照。
    TooSlow,
}

impl std::fmt::Display for CheckpointRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let reason = match self {
            Self::FilesystemRoot => "a filesystem root is not a project directory".to_string(),
            Self::HomeDirectory => "the home directory is not a project directory".to_string(),
            Self::StateDirectory => {
                "zeroth's own state directory is not a project directory".to_string()
            }
            Self::SharedDirectory => {
                "a shared scratch directory holds other programs' files".to_string()
            }
            Self::SystemDirectory => "a system directory is not a project directory".to_string(),
            Self::TooLarge { files, bytes } => format!(
                "{files} file{} / {} is too big to snapshot per turn",
                if *files == 1 { "" } else { "s" },
                human_bytes(*bytes)
            ),
            Self::TooSlow => "this directory is too slow to scan, let alone snapshot".to_string(),
        };
        write!(f, "Checkpoints off — {reason}")
    }
}

/// 会话启动快照对整棵树做哈希时显示的那一行——`Snapshotting 326 files (7.9 MB)
/// for checkpoints…`——没什么可说时返回 `None`：刚热过的存储没有新东西，禁用的
/// 存储更是如此，两者探针结果都是零。数字取自预检探针的 [`SnapshotCost`]，也就是
/// `git add -A` 即将付出的量；复数是拒绝 toast 自己的复数规则，字节格式也一样，
/// 两条消息读起来像一家人（`docs/state/checkpoint.md`）。
#[must_use]
pub fn snapshot_notice(cost: &SnapshotCost) -> Option<String> {
    if cost.files == 0 {
        return None;
    }
    Some(format!(
        "Snapshotting {} file{} ({}) for checkpoints…",
        cost.files,
        if cost.files == 1 { "" } else { "s" },
        human_bytes(cost.bytes)
    ))
}

/// 用能保持简短的最大单位表示字节数——toast 只有一行，`470 MB` 比 `493000000`
/// 好。按 `du -h` 的熟悉标签使用二进制单位，于是数字和 `du -sh` 打出来的一致，
/// 也和二进制上限 [`DEFAULT_MAX_BYTES`] 对得上。
fn human_bytes(bytes: u64) -> String {
    const UNITS: [(u64, &str); 4] = [(1 << 30, "GB"), (1 << 20, "MB"), (1 << 10, "kB"), (1, "B")];
    for (scale, unit) in UNITS {
        if bytes < scale {
            continue;
        }
        let whole = bytes / scale;
        return if whole < 10 && scale > 1 {
            format!("{}.{} {unit}", whole, (bytes % scale) * 10 / scale)
        } else {
            format!("{whole} {unit}")
        };
    }
    "0 B".to_string()
}

/// 伪文件系统和运行时暂存区，连同**整棵子树**一起拒绝。它们不是普通文件系统——
/// 不管多深，快照它们都没有意义——而且 `/dev/shm`、`/run/user/N` 里是其他*活着的*
/// 进程的文件，恢复时的 `git clean -fd` 会删掉它们。子树匹配正是这份清单与
/// [`SYSTEM_ROOTS`] 的区别：`/dev/shm` 和 `/dev` 一样错，而 `/etc/nginx` 跟
/// `/etc` 完全是两回事。
pub const SYSTEM_TREES: &[&str] = &["/dev", "/proc", "/run", "/sys"];

/// 系统根，和 [`SHARED_PARENTS`] 一样只拒绝**目录本身**——整个 `/usr` 不属于任何
/// 项目，但 `/usr/local/src/thing` 和 `/etc/nginx` 确实有人放代码；错拒一个合法
/// 项目，比放过一个奇怪的项目更糟。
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
    // macOS 平台
    "/Applications",
    "/Library",
    "/System",
];

/// 共享暂存与挂载父目录：只拒绝该目录**本身**——它属于机器上的每个程序，而不属于
/// 某一个项目——它*内部*的项目（`/tmp/scratch`、`/mnt/data/proj`）照常，检查点
/// 一切如旧。回答“zeroth 在 `/tmp` 里卡顿”的就是这份清单。
pub const SHARED_PARENTS: &[&str] = &[
    "/export",
    "/home",
    "/media",
    "/mnt",
    "/net",
    "/opt",
    "/srv",
    "/tmp",
    "/var",
    "/var/tmp",
    // macOS：`/tmp` 和 `/var` 是指向 `/private` 的符号链接
    "/Users",
    "/Volumes",
    "/private/tmp",
    "/private/var",
    "/private/var/tmp",
];

/// 让检查点存储不进入**自己**快照的那条 `info/exclude`；存储位于工作树之外时
/// （常见布局，没什么可排除的）返回 `None`。
///
/// `checkpoints_root` *在 cwd 内部*正是用户报告 2 GB `~/.zeroth` 的成因：没有这行，
/// 每次 `git add -A` 都会把上一次快照的对象文件重新暂存，被跟踪集合每轮翻倍（实测
/// 四次快照为 59 → 130 → 269 → 528），存储把自己越滚越大。
/// [`CHECKPOINT_EXCLUDES`] 覆盖不了这种情况——那些是*名字*模式，而根目录可以是
/// 用户把 `ZEROTH_CHECKPOINTS_DIR` 指向的任意路径。
///
/// 该行以 `/` **锚定**，只匹配工作树根下这个目录，不会误伤项目深处同名的目录；
/// 四个 gitignore 元字符会被转义，字面路径保持字面（`ck[1]` 里的存储必须排除
/// `ck[1]`，而不是 `ck1`）。
#[must_use]
pub fn store_exclude_line(work_tree: &Path, checkpoints_root: &Path) -> Option<String> {
    // 光做**词法** `strip_prefix` 不够。`ZEROTH_CHECKPOINTS_DIR` 是用户随手输入的，
    // 而 `cwd` 在会话启动时已解析过，于是在 macOS 上 cwd 为 `/private/tmp/proj`、
    // 存储写作 `/tmp/link/ckpts` 时——同一个目录的两种拼法——会被判成在树外。那行
    // 就永远不写，存储被每次快照重新暂存，越滚越大。整个故障就是“一个路径两种
    // 写法”，所以比较必须在解析后的路径上做（`docs/state/checkpoint.md`）。
    let tree = resolve_for_compare(work_tree);
    let root = resolve_for_compare(checkpoints_root);
    let relative = root.strip_prefix(&tree).ok()?;
    if relative.as_os_str().is_empty() {
        return None;
    }
    let mut line = String::from("/");
    for ch in relative.to_string_lossy().chars() {
        match ch {
            // Windows 的分隔符统一成 gitignore 认得的那一种。
            '\\' => line.push('/'),
            '*' | '?' | '[' | ']' => {
                line.push('\\');
                line.push(ch);
            }
            _ => line.push(ch),
        }
    }
    line.push_str("/\n");
    Some(line)
}

/// 范围闸用来衡量 cwd 的那些路径——像时钟一样由边界注入，[`cwd_scope`] 才能保持
/// 纯粹。每个字段都可选：不知道的那一项，对应的规则直接跳过。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CheckpointEnv<'a> {
    /// `$HOME`。
    pub home: Option<&'a Path>,
    /// zeroth 的配置/状态目录（`~/.zeroth`）。
    pub state_dir: Option<&'a Path>,
    /// `$TMPDIR`——`/tmp` 的另一个名字，macOS 上还是每用户路径
    /// （`/var/folders/xx/yyy/T`），任何固定清单都猜不到。
    pub tmp_dir: Option<&'a Path>,
}

/// `cwd` 到底能不能被快照——环境开关旁边的项目范围闸，也是“zeroth 在这里要几秒
/// 才起来”的一半答案（另一半是 [`SnapshotBudget`]）。
///
/// 会话启动快照会在**第一帧画出来之前**对整棵 cwd 做 `git add -A`，此时处于 raw
/// 模式、Ctrl+C 无效，而哈希是 O(字节数)：实测 235 MB 的 cwd 首帧要 9.7 秒、存储
/// 260 MB。所以只要一个目录压根不是项目就拒绝：
///
/// - **文件系统根**——永远不是项目，在那里 `git clean -fd` 等于清空整个磁盘；
/// - **家目录**及其祖先——用户的整棵树（最初那个“zeroth 在 `~` 里卡死”的 bug）；
/// - **zeroth 自己的状态目录**及其下一切：rollout、输入历史、每个项目的检查点
///   存储都在那里，恢复时的 `git clean -fd` 会删掉其他会话的记录。（cwd 只是
///   *包含*本会话的存储不算拒绝——那个方向由 [`store_exclude_line`] 处理，项目
///   照常做检查点。）
/// - **伪文件系统**及其整棵子树，以及**系统根**目录本身；
/// - **共享暂存/挂载父目录**本身——那里是别的程序的文件。
#[must_use]
pub fn cwd_scope(cwd: &Path, env: &CheckpointEnv<'_>) -> Result<(), CheckpointRefusal> {
    fn known(path: Option<&Path>) -> Option<&Path> {
        path.filter(|path| !path.as_os_str().is_empty())
    }

    // 文件系统根（`/`、盘符根）永远不是项目——空的、无法确定的 cwd（父目录也是
    // `None`）同样永远不快照。
    if cwd.parent().is_none() {
        return Err(CheckpointRefusal::FilesystemRoot);
    }
    // 家目录本身或它的祖先：两者都包含用户的整棵树。
    if known(env.home).is_some_and(|home| home.starts_with(cwd)) {
        return Err(CheckpointRefusal::HomeDirectory);
    }
    if SYSTEM_TREES.iter().any(|tree| cwd.starts_with(tree))
        || SYSTEM_ROOTS.iter().any(|root| cwd == Path::new(root))
    {
        return Err(CheckpointRefusal::SystemDirectory);
    }
    // 放在状态目录规则之前：两者可能同时成立，而这条信息量更大——以 `$TMPDIR`
    // 为根的状态目录会把 `/tmp` 里的每次启动都判成“状态目录”，什么也解释不了。
    if SHARED_PARENTS.iter().any(|shared| cwd == Path::new(shared))
        || known(env.tmp_dir).is_some_and(|tmp| cwd == tmp)
    {
        return Err(CheckpointRefusal::SharedDirectory);
    }
    // 状态目录及其下一切。反方向——存储根在 cwd 内部——不算拒绝：
    // `store_exclude_line` 会把它挡在自己的快照之外，项目照常工作。
    if known(env.state_dir).is_some_and(|state| cwd.starts_with(state)) {
        return Err(CheckpointRefusal::StateDirectory);
    }
    Ok(())
}

// ===== 预检成本预算 =====

/// 下一次快照在自我关闭前最多可以对多少个文件做哈希。源码树远低于它；暂存或状态
/// 目录则一上来就爆表。
pub const DEFAULT_MAX_FILES: u64 = 20_000;

/// 下一次快照在自我关闭前最多可以对多少字节做哈希。
///
/// 冷快照的全部成本就是哈希，且是 O(字节数)——实测 470 MB 要 20 秒——但不同磁盘的
/// 吞吐能差约 20 倍，所以这里刻意**不**按时间标定。它陈述的是“项目是什么”：一个
/// 工作树里超过这么多**未被忽略**的内容，就是数据、媒体或暂存目录，无论磁盘多快，
/// 每轮整树快照都不是给它的工具。副作用是冷快照在普通硬件上被限制在一秒以内，
/// 最慢的盘也就几秒。
pub const DEFAULT_MAX_BYTES: u64 = 256 << 20; // 256 MiB

/// [`CheckpointStore::probe`] 最多可以花多久计数。一棵在这段时间内数不完的树，
/// 本身就说明这次快照不该尝试。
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
        let too_many = self.max_files > 0 && files as u64 > self.max_files;
        let too_big = self.max_bytes > 0 && bytes > self.max_bytes;
        too_many || too_big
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
/// [`WithinBudget`](ProbeOutcome::WithinBudget)，否则计数只是下界：探针一旦撞上
/// 上限就停下，不会把答案已知的遍历走完。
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

/// 解析一个 `ZEROTH_CHECKPOINT_MAX_*` 值：纯数字，或带二进制 `k`/`m`/`g` 后缀的
/// 字节数（大小写不敏感，`512k`、`2G`）。`0` 有意义——表示不限——所以只有缺失或
/// 解析失败才退回 `default`，绝不退成意外关闭的闸。
#[must_use]
pub fn parse_size_limit(value: Option<&str>, default: u64) -> u64 {
    let Some(raw) = value.map(str::trim).filter(|value| !value.is_empty()) else {
        return default;
    };
    let last = raw.as_bytes()[raw.len() - 1].to_ascii_lowercase();
    let (digits, scale) = match last {
        b'k' => (&raw[..raw.len() - 1], 1024),
        b'm' => (&raw[..raw.len() - 1], 1024 * 1024),
        b'g' => (&raw[..raw.len() - 1], 1024 * 1024 * 1024),
        _ => (raw, 1),
    };
    digits
        .trim()
        .parse::<u64>()
        .ok()
        .and_then(|number| number.checked_mul(scale))
        .unwrap_or(default)
}

/// 给定 `ZEROTH_CHECKPOINTS` 的值时检查点是否启用（沿用 `ZEROTH_TOOLS` 开关的
/// 模式）：`0`/`false`/`no`/`off`（大小写不敏感）关闭，其余一律启用——包括未设置。
#[must_use]
pub fn enabled_by_env(value: Option<&str>) -> bool {
    value.is_none_or(|raw| {
        !matches!(
            raw.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "no" | "off"
        )
    })
}

/// `PATH` 上有没有 `git`——边界在启动时探一次，决定检查点能不能运行（缺 git 时
/// 关闭功能，而不是每轮报错）。
///
/// **这是 `PATH` 查找，不是 `git --version` 子进程。** 在八核 Mac 上那次子进程实测
/// 5–6 ms（2026-11-27 测，五次运行各 5.0–6.1 ms），而查找是内存里的目录扫描；后者
/// 在首帧之前跑，前者会在 macOS 的 shim 上卡对话框。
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
/// `GIT_DIR`（位于 `~/.zeroth/checkpoints` 下）上，以 cwd 作为分离的工作树，并有
/// **自己的** config/index，因此从不碰用户真正的 `.git`、暂存区、分支或全局 git
/// 配置。禁用的存储（没有根、缺 git，或 `ZEROTH_CHECKPOINTS=0`）让每个操作都成为
/// 无害的空操作。见 `docs/state/checkpoint.md`。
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
    /// 所有克隆共享的一把锁。启动快照与首轮快照是同一 `GIT_DIR` 上的两个线程；
    /// git 自己的 `index.lock` 只会让输家静默失败，这把锁则把它们排成队
    /// （`docs/state/checkpoint.md`）。
    serial: Arc<Mutex<()>>,
}

impl CheckpointStore {
    /// 构造一个快照 `cwd` 的存储。`root` 是检查点根（`~/.zeroth/checkpoints`，
    /// 或 `ZEROTH_CHECKPOINTS_DIR`），`capable` 表示本机能否快照（PATH 上有
    /// `git`，且 cwd 属于项目）。`root` 为 `None` 或 `capable == false` 会得到一个
    /// 永久禁用的存储；否则初始启用，`/settings` 旋钮可借 [`set_enabled`] 翻转。
    /// 构造是纯的——第一次 I/O 发生在 [`init`]。
    ///
    /// [`init`]: CheckpointStore::init
    /// [`set_enabled`]: CheckpointStore::set_enabled
    #[must_use]
    pub fn new(root: Option<&Path>, cwd: &Path, capable: bool) -> Self {
        let git_dir = root.map_or_else(PathBuf::new, |root| store_git_dir(root, cwd));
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

    /// 会话中途打开或关闭快照——`/settings` 的 **Checkpoints** 旋钮。从来没有能力
    /// 的存储无论怎么要求都保持关闭（`docs/state/settings.md`）。
    pub fn set_enabled(&mut self, on: bool) {
        self.enabled = on && self.capable;
    }

    /// 本次会话彻底停用这个存储——预检 [`probe`] 对“大到不适合每轮快照”的树的
    /// 判定。与 [`set_enabled`] 不同，这会连**能力**一起丢掉，于是 `/settings`
    /// 把该行报告为不可用，而不是提供一个会重新武装“实测会卡启动数秒”的快照的
    /// 开关。
    ///
    /// [`probe`]: CheckpointStore::probe
    /// [`set_enabled`]: CheckpointStore::set_enabled
    pub fn disable(&mut self) {
        self.capable = false;
        self.enabled = false;
    }

    /// 接在隔离存储上的 `git` [`Command`]：私有 `GIT_DIR`、分离的工作树、存储
    /// 本地的索引，以及与用户系统/全局 git 完全隔离的配置（`GIT_CONFIG_NOSYSTEM`，
    /// `GIT_CONFIG_GLOBAL` 指向存储本地——并不存在——的文件），无任何提示，所有
    /// stdio 都脱离终端。
    ///
    /// [`Command`]: std::process::Command
    fn git(&self) -> std::process::Command {
        use std::process::{Command, Stdio};
        let mut cmd = Command::new("git");
        cmd.env("GIT_DIR", &self.git_dir)
            .env("GIT_WORK_TREE", &self.work_tree)
            .env("GIT_INDEX_FILE", self.git_dir.join("index"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.git_dir.join("config.global"))
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .current_dir(&self.work_tree)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        cmd
    }

    /// 隔离存储不存在就初始化它，并（重新）写 `info/exclude`。幂等——每次启动都
    /// 可以安全调用。禁用的存储直接返回 `Ok(())`，不碰磁盘。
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
            .map(|status| status.success())
            .unwrap_or(false);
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
    /// 新暂存的路径，遵守工作树自己的 `.gitignore` 与存储的 `info/exclude`——所以
    /// 一个大部分被忽略的仓库不会被误拒。枚举比暂存便宜约 800 倍（实测 470 MB 的
    /// 树上 26 ms 对 20 s），因为 git 只走目录和 stat、从不读内容；这里再补上
    /// `stat` 得到的大小，于是几个巨大的文件也能被抓到。
    ///
    /// 三重设限——文件上限、字节上限和 [`SnapshotBudget::max_time`]——一旦触发就
    /// 立刻杀掉子进程，病态的树只花掉预算，而不是走完整趟遍历。**热**存储的答案
    /// 天然很小：只列新文件，而那正是这次快照要哈希的东西。
    ///
    /// 禁用的存储，或任何 git 运行失败，都报告一个“装得下”的成本——探针绝不因
    /// 自己的不确定而关闭功能。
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

    /// 读取探针子进程的输出并累计成本；无论走哪条路径都会收割子进程。
    fn measure(&self, mut child: std::process::Child, budget: &SnapshotBudget) -> SnapshotCost {
        use std::io::Read;

        let mut cost = SnapshotCost::default();
        let reap = |child: &mut std::process::Child| {
            let _ = child.kill();
            let _ = child.wait();
        };
        let Some(mut stdout) = child.stdout.take() else {
            reap(&mut child);
            return cost;
        };
        let started = std::time::Instant::now();
        let mut chunk = [0u8; 64 * 1024];
        let mut pending: Vec<u8> = Vec::new();
        'reading: loop {
            match stdout.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(read) => pending.extend_from_slice(&chunk[..read]),
            }
            while let Some(nul) = pending.iter().position(|&byte| byte == 0) {
                let path: Vec<u8> = pending[..nul].to_vec();
                pending.drain(..=nul);
                cost.files += 1;
                cost.bytes += self.entry_size(&path);
                if budget.exceeded(cost.files, cost.bytes) {
                    cost.outcome = ProbeOutcome::OverBudget;
                    break 'reading;
                }
                if started.elapsed() > budget.max_time {
                    cost.outcome = ProbeOutcome::OutOfTime;
                    break 'reading;
                }
            }
        }
        reap(&mut child);
        cost
    }

    /// 探针流里一个工作树相对路径的磁盘大小。用 `symlink_metadata`，于是符号链接
    /// 按链接本身计，绝不跟出树外；读不到的条目算零。
    fn entry_size(&self, path: &[u8]) -> u64 {
        #[cfg(unix)]
        let relative = {
            use std::os::unix::ffi::OsStrExt;
            std::path::PathBuf::from(std::ffi::OsStr::from_bytes(path))
        };
        #[cfg(not(unix))]
        let relative = std::path::PathBuf::from(String::from_utf8_lossy(path).into_owned());
        std::fs::symlink_metadata(self.work_tree.join(relative))
            .map(|metadata| metadata.len())
            .unwrap_or(0)
    }

    /// 把整个工作树快照成一次新提交并返回其 SHA——即记在当前对话长度上的代码状态。
    /// `--allow-empty` 让什么都没改的轮次也对应一个不同且可恢复的 SHA。禁用或任一
    /// git 步骤失败时返回 `None`（记录就此跳过这一点；TUI 绝不因检查点而死）。
    #[must_use]
    pub fn snapshot(&self, message: &str) -> Option<String> {
        if !self.enabled {
            return None;
        }
        let _serial = self.serial.lock().unwrap_or_else(|err| err.into_inner());
        // 暂存了过期或部分内容的索引所做出的提交，并不是当前树的快照——尤其在它
        // 是破坏性恢复前的安全备份时。暂存只要有任何一步失败就拒绝。
        if !self.stage_all()? {
            return None;
        }
        if !self.commit(message)? {
            return None;
        }
        self.head()
    }

    /// `git add -A`；`None` 表示 git 根本无法运行。
    fn stage_all(&self) -> Option<bool> {
        let status = self.git().args(["add", "-A"]).status().ok()?;
        Some(status.success())
    }

    /// 提交暂存区；`None` 表示 git 无法运行。
    fn commit(&self, message: &str) -> Option<bool> {
        let status = self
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
        Some(status.success())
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
        let sha = String::from_utf8(output.stdout).ok()?.trim().to_string();
        if sha.is_empty() { None } else { Some(sha) }
    }

    /// 把工作树恢复到 `commit`：受跟踪文件重置到该提交，此后新建的文件删除
    /// （`git clean`，遵守排除规则，所以用户的 `.git`/依赖目录绝不会被删）。
    /// 成功返回 `Ok(true)`，提交对本存储未知（记录于别的 cwd，或检查点已禁用）返回
    /// `Ok(false)`，spawn git 的 I/O 失败返回 `Err`。**会破坏**当前工作树——调用方
    /// 先做一次备份快照（可通过存储的 reflog 找回）。
    pub fn restore(&self, commit: &str) -> std::io::Result<bool> {
        if !self.enabled {
            return Ok(false);
        }
        let _serial = self.serial.lock().unwrap_or_else(|err| err.into_inner());
        // 这个 SHA 必须是本存储（按 cwd 隔离）里存在的提交。
        let known = self
            .git()
            .args(["cat-file", "-e", &format!("{commit}^{{commit}}")])
            .status()?
            .success();
        if !known {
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn cp(after: usize, commit: &str) -> Checkpoint {
        Checkpoint {
            after,
            commit: commit.to_string(),
        }
    }

    #[test]
    fn restore_target_picks_the_latest_snapshot_at_or_before_the_rewind() {
        let cps = [cp(0, "pristine"), cp(2, "after-one"), cp(4, "after-two")];
        for (target, expected) in [
            // /resume（usize::MAX）→ 最后一个快照。
            (usize::MAX, "after-two"),
            // 回溯到位置 4 → 捕获于 4 的快照。
            (4, "after-two"),
            // 回溯到位置 2 → 第一轮结束时的快照。
            (2, "after-one"),
            // 回溯到位置 3（两个快照之间）→ 位置 2 那个。
            (3, "after-one"),
            // 回溯到第一条消息 → 最初那份快照。
            (0, "pristine"),
        ] {
            assert_eq!(restore_target(&cps, target), Some(expected), "{target}");
        }
    }

    #[test]
    fn restore_target_is_none_when_nothing_qualifies() {
        assert_eq!(restore_target(&[], 5), None);
        // 只有较晚的快照（没有最初那份），而回退点在其之前。
        assert_eq!(restore_target(&[cp(3, "a")], 2), None);
    }

    #[test]
    fn restore_target_breaks_ties_toward_the_most_recent() {
        // 两个快照长度相同——后记录的胜出。
        let cps = [cp(2, "old"), cp(2, "new")];
        assert_eq!(restore_target(&cps, 2), Some("new"));
        assert_eq!(restore_target(&cps, usize::MAX), Some("new"));
    }

    #[test]
    fn retain_surviving_drops_snapshots_past_the_truncation() {
        let mut cps = vec![cp(0, "a"), cp(2, "b"), cp(4, "c"), cp(6, "d")];
        retain_surviving(&mut cps, 3);
        assert_eq!(cps, vec![cp(0, "a"), cp(2, "b")]);
        retain_surviving(&mut cps, 0);
        assert_eq!(cps, vec![cp(0, "a")]);
    }

    #[test]
    fn store_git_dir_dashes_the_cwd_into_one_segment() {
        let dir = store_git_dir(
            Path::new("/home/user/.zeroth/checkpoints"),
            Path::new("/home/user/my proj"),
        );
        assert_eq!(
            dir,
            PathBuf::from("/home/user/.zeroth/checkpoints/-home-user-my-proj")
        );
    }

    #[test]
    fn exclude_file_always_shields_the_users_real_git() {
        let body = exclude_file_contents();
        assert!(body.contains(".git/\n"), "the user's .git must be excluded");
        assert!(body.ends_with('\n'));
        // 每个模式一行。
        assert_eq!(body.lines().count(), CHECKPOINT_EXCLUDES.len());
    }

    #[test]
    fn enabled_by_env_defaults_on_and_reads_the_disabling_words() {
        assert!(enabled_by_env(None));
        assert!(enabled_by_env(Some("1")));
        assert!(enabled_by_env(Some("yes")));
        for off in ["0", "false", "no", "off", "OFF", " False "] {
            assert!(!enabled_by_env(Some(off)), "{off:?} should disable");
        }
    }

    // ===== cwd_scope（“zeroth 在大目录里卡死”那道闸） =====

    /// 常见布局：`$HOME=/home/user`，状态目录 `~/.zeroth`，存储根
    /// `~/.zeroth/checkpoints`，`$TMPDIR` 未设置。
    fn env() -> CheckpointEnv<'static> {
        CheckpointEnv {
            home: Some(Path::new("/home/user")),
            state_dir: Some(Path::new("/home/user/.zeroth")),
            tmp_dir: None,
        }
    }

    #[track_caller]
    fn refusal(cwd: &str) -> CheckpointRefusal {
        cwd_scope(Path::new(cwd), &env()).expect_err("should be refused")
    }

    #[track_caller]
    fn allowed(cwd: &str) {
        assert_eq!(cwd_scope(Path::new(cwd), &env()), Ok(()), "{cwd} refused");
    }

    #[test]
    fn cwd_scope_accepts_project_directories() {
        allowed("/home/user/proj");
        allowed("/home/user/code/deep/nested");
        // 共享目录*内部*的暂存项目没问题——只拒绝共享父目录本身（smoke 套件的
        // `mktemp -d` 工作目录）。
        allowed("/tmp/scratch");
        allowed("/var/tmp/build-42");
        allowed("/mnt/data/proj");
        allowed("/media/usb/proj");
        allowed("/srv/www/site");
        allowed("/opt/vendor/app");
        // `/home/username` 是 `/home/user` 的*兄弟*，不是家目录本身——按组件匹配，
        // 不是按前缀匹配。
        allowed("/home/username");
        // `/var` 下的项目（不是 `/var` 本身）照常做检查点。
        allowed("/var/www/app");
    }

    #[test]
    fn cwd_scope_refuses_the_home_directory_and_its_ancestors() {
        assert_eq!(refusal("/home/user"), CheckpointRefusal::HomeDirectory);
        // 家目录的祖先包含家目录——快照它们更糟。
        assert_eq!(refusal("/home"), CheckpointRefusal::HomeDirectory);
        // `$HOME` 末尾带斜杠（很常见）也必须匹配。
        let trailing = CheckpointEnv {
            home: Some(Path::new("/home/user/")),
            ..env()
        };
        assert_eq!(
            cwd_scope(Path::new("/home/user"), &trailing),
            Err(CheckpointRefusal::HomeDirectory)
        );
    }

    #[test]
    fn cwd_scope_refuses_filesystem_roots_even_without_a_home() {
        assert_eq!(refusal("/"), CheckpointRefusal::FilesystemRoot);
        let bare = CheckpointEnv::default();
        assert_eq!(
            cwd_scope(Path::new("/"), &bare),
            Err(CheckpointRefusal::FilesystemRoot)
        );
        // 无法确定的 cwd（空路径，没有父目录）永远不快照。
        assert_eq!(
            cwd_scope(Path::new(""), &bare),
            Err(CheckpointRefusal::FilesystemRoot)
        );
    }

    #[test]
    fn cwd_scope_refuses_the_apps_own_state_directory_and_everything_under_it() {
        // `~/.zeroth` 里放着 rollout、后台任务日志——以及检查点存储本身。快照它
        // 等于让存储每轮把自己的对象再哈希一遍：被跟踪文件数每次翻倍，存储无限
        // 膨胀（用户报告的 2 GB `.zeroth`）。
        assert_eq!(
            refusal("/home/user/.zeroth"),
            CheckpointRefusal::StateDirectory
        );
        assert_eq!(
            refusal("/home/user/.zeroth/sessions"),
            CheckpointRefusal::StateDirectory
        );
        assert_eq!(
            refusal("/home/user/.zeroth/checkpoints/-home-user-proj"),
            CheckpointRefusal::StateDirectory
        );
    }

    #[test]
    fn a_cwd_that_contains_the_store_still_checkpoints() {
        // 自我包含 bug 的另一个方向由 `store_exclude_line` 而非拒绝来回答：把
        // ZEROTH_CHECKPOINTS_DIR 放在项目*内部*是一种配置选择，为此夺走整个功能
        // 比单纯不暂存存储更糟。
        allowed("/home/user/proj");
        // ……而存储会把自己挡在快照之外。
        assert_eq!(
            store_exclude_line(
                Path::new("/home/user/proj"),
                Path::new("/home/user/proj/.checkpoints")
            ),
            Some("/.checkpoints/\n".to_string())
        );
    }

    // ===== store_exclude_line（存储绝不暂存自己） =====

    #[test]
    fn store_exclude_line_anchors_a_root_inside_the_work_tree() {
        // 以开头的 `/` 锚定，只匹配工作树根下*那个*目录，不会误伤项目深处同名的
        // 目录。
        assert_eq!(
            store_exclude_line(
                Path::new("/home/user/proj"),
                Path::new("/home/user/proj/.ck")
            ),
            Some("/.ck/\n".to_string())
        );
        assert_eq!(
            store_exclude_line(
                Path::new("/home/user/proj"),
                Path::new("/home/user/proj/build/snapshots")
            ),
            Some("/build/snapshots/\n".to_string())
        );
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
        // 常见布局——没什么可排除的。
        assert_eq!(
            store_exclude_line(
                Path::new("/home/user/proj"),
                Path::new("/home/user/.zeroth/checkpoints")
            ),
            None
        );
        // 名字只是前缀相同的兄弟目录并不在树内。
        assert_eq!(
            store_exclude_line(
                Path::new("/home/user/proj"),
                Path::new("/home/user/project-ck")
            ),
            None
        );
        // 工作树本身不是工作树*之内*的路径。
        assert_eq!(
            store_exclude_line(Path::new("/home/user/proj"), Path::new("/home/user/proj")),
            None
        );
    }

    #[test]
    fn store_exclude_line_escapes_gitignore_metacharacters() {
        // 字面路径必须保持字面：`[`、`]`、`*`、`?` 在 exclude 文件里是通配语法，
        // 否则名为 `ck[1]` 的项目目录会排除掉 `ck1` 而不是它自己。
        assert_eq!(
            store_exclude_line(Path::new("/p"), Path::new("/p/ck[1]")),
            Some("/ck\\[1\\]/\n".to_string())
        );
        assert_eq!(
            store_exclude_line(Path::new("/p"), Path::new("/p/a*b?c")),
            Some("/a\\*b\\?c/\n".to_string())
        );
    }

    #[test]
    fn cwd_scope_refuses_shared_scratch_parents_themselves() {
        // `/tmp` 是每个程序的暂存区：哈希它会卡启动好几秒，恢复时的
        // `git clean -fd` 还会删掉别的进程的文件。
        for shared in [
            "/tmp", "/var/tmp", "/var", "/opt", "/srv", "/mnt", "/media", "/Users", "/Volumes",
        ] {
            assert_eq!(
                refusal(shared),
                CheckpointRefusal::SharedDirectory,
                "{shared} must be refused"
            );
        }
    }

    #[test]
    fn cwd_scope_refuses_the_platform_tmpdir_itself_but_not_a_project_in_it() {
        // macOS 的每用户 `$TMPDIR`（`/var/folders/xx/yyy/T/`）是 `/tmp` 的另一个
        // 名字，任何固定清单都叫不出它。
        let tmp = Path::new("/var/folders/8k/qq/T");
        let with_tmpdir = CheckpointEnv {
            tmp_dir: Some(tmp),
            ..env()
        };
        assert_eq!(
            cwd_scope(tmp, &with_tmpdir),
            Err(CheckpointRefusal::SharedDirectory)
        );
        // 它内部的 `mktemp -d` 工作目录是普通项目。
        assert_eq!(
            cwd_scope(Path::new("/var/folders/8k/qq/T/tmp.AbC"), &with_tmpdir),
            Ok(())
        );
        // 空的 `$TMPDIR` 不保护任何东西（否则会禁掉所有路径）。
        let degenerate = CheckpointEnv {
            tmp_dir: Some(Path::new("")),
            ..env()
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
                refusal(tree),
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
                refusal(root),
                CheckpointRefusal::SystemDirectory,
                "{root} must be refused"
            );
        }
        allowed("/usr/local/src/myproject");
        allowed("/etc/nginx");
        allowed("/root/proj");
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
        for refusal in [
            CheckpointRefusal::FilesystemRoot,
            CheckpointRefusal::HomeDirectory,
            CheckpointRefusal::StateDirectory,
            CheckpointRefusal::SharedDirectory,
            CheckpointRefusal::SystemDirectory,
            CheckpointRefusal::TooLarge {
                files: 12_000,
                bytes: 493_000_000,
            },
        ] {
            let text = refusal.to_string();
            assert!(text.starts_with("Checkpoints off — "), "{text}");
            assert_eq!(text.lines().count(), 1, "{text}");
        }
        assert_eq!(
            CheckpointRefusal::TooLarge {
                files: 12_000,
                bytes: 493_000_000,
            }
            .to_string(),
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
        assert_eq!(parse_size_limit(Some("20000"), 7), 20_000);
        assert_eq!(parse_size_limit(Some("512k"), 7), 512 * 1024);
        assert_eq!(parse_size_limit(Some("64M"), 7), 64 * 1024 * 1024);
        assert_eq!(parse_size_limit(Some(" 2g "), 7), 2 * 1024 * 1024 * 1024);
        // `0` 有意义（不限）——绝不是默认值。
        assert_eq!(parse_size_limit(Some("0"), 7), 0);
        // 未设置或不可解析时退回默认值，而不是悄悄关掉闸。
        assert_eq!(parse_size_limit(None, 7), 7);
        assert_eq!(parse_size_limit(Some("lots"), 7), 7);
        assert_eq!(parse_size_limit(Some(""), 7), 7);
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
