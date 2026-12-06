//! 工具权限请求：内联审批提示背后的纯词汇，以及后端线程会阻塞等待的那道门。
//! 见 `docs/state/permissions.md`。
//!
//! 这里除了 [`PermissionGate`] 那一小段跨线程协调（`Arc<Mutex<…>> + Condvar`
//! 结构，与 [`crate::background::BackgroundRegistry`] 同类）之外全是纯数据。没有
//! 任何地方读文件系统或环境——边界负责构造 [`PermissionRequest`]，事件循环负责
//! 给出决定。

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
pub use zeroth_model::permission::{
    Approval, CHECK_FAILED_AGAIN_DISPLAY, CHECK_FAILED_AGAIN_RESULT, CHECK_FAILED_DISPLAY,
    CHECK_FAILED_RESULT, CLASSIFIER_ALLOWED_NOTE, CommandScope, OPTION_COUNT, PermissionDecision,
    PermissionMode, UNATTENDED_DISPLAY, UNATTENDED_RESULT, classifier_denial_result,
    classifier_denied_display, command_scope, command_segments, denial_result, denied_display,
    explain_display, explain_result, file_name, hints, mode_by_env, options, question,
    segment_prefix, title,
};
pub use zeroth_model::permission::{PermissionKind, PermissionRequest};

/// [`PermissionGate::wait`] 在阻塞期间多久重查一次取消谓词，好让 Esc/退出能及时
/// 收割正在等待的工具线程。
const WAIT_POLL: Duration = Duration::from_millis(50);

/// 无人值守的门拒绝的一次调用，留给运行结束时的报告。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnattendedRefusal {
    pub request: PermissionRequest,
    /// 工具的 wire 名称——模型调用它时用的名字（`bash`、`write`）。
    pub tool_name: String,
    /// 该调用在 wire 上的 id。
    pub tool_use_id: String,
    /// 模型发送时的参数：占位符，绝不是密钥的值（`docs/state/secrets.md`）。
    pub tool_input: String,
}

/// 用户的选择，交回被阻塞的工具线程。Esc 不在此列：它会放弃请求（事件循环按
/// 普通拒绝释放），转而中断本轮——`docs/state/permissions.md`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassifierVerdict {
    /// `true`——执行调用；`false`——用 `reason` 拒绝。
    pub allow: bool,
    /// 分类器的一句话理由。显示在拒绝单元格上（`Reason: …`），也进模型可见的
    /// 结果；允许时只是参考信息（常常为空）。
    pub reason: String,
}

/// 离线启发式分类器视为安全的程序前缀——只读检查（只读白名单里
/// 刻意挑选的一小部分），加上运行项目自己的测试；足够支撑 dummy 的自动模式演示，
/// 而演示里那份只读清单根本到不了这里（approve 接缝的快路径，`crate::read_only`）。
/// 子命令工具保留动词（[`segment_prefix`] 的形态），所以 `git status` 安全，
/// 光秃秃的 `git`——因而 `git push`——不安全。
const HEURISTIC_SAFE_PREFIXES: &[&str] = &[
    "cat",
    "date",
    "df",
    "du",
    "echo",
    "file",
    "git branch",
    "git diff",
    "git log",
    "git show",
    "git status",
    "grep",
    "head",
    "ls",
    "printf",
    "ps",
    "pwd",
    "pytest",
    "rg",
    "stat",
    "tail",
    "tree",
    "uname",
    "uptime",
    "wc",
    "which",
    "whoami",
];

/// 自动模式分类器的**离线**替身——dummy 后端查询的确定性启发式，让该功能无需网络
/// 就能演示（也便于 smoke 测试，`docs/state/permissions.md`）。只有当一个命令的
/// 每个管道段都归约为已知只读前缀（`HEURISTIC_SAFE_PREFIXES`）时才允许；其余一切
/// ——变更操作、包装器、重定向、替换、空命令——都以简短理由拒绝。真实后端从不使用
/// 它：判定来自 LLM（`crate::classifier`），而 LLM 失败时退回提示词，不是退回这份
/// 清单。
#[must_use]
pub fn auto_verdict(command: &str) -> ClassifierVerdict {
    fn verdict(allow: bool, reason: &str) -> ClassifierVerdict {
        ClassifierVerdict {
            allow,
            reason: reason.to_string(),
        }
    }
    match command_scope(command) {
        CommandScope::Exact(command) if command.is_empty() => verdict(false, "empty command"),
        // 重定向、替换、包装器、环境变量赋值——前缀概括不了的形态，也没法叫只读。
        CommandScope::Exact(_) => verdict(false, "redirection, substitution, or a command wrapper"),
        CommandScope::Prefixes { keys, .. } => {
            if keys.is_empty() {
                return verdict(false, "empty command");
            }
            match keys
                .iter()
                .find(|key| !HEURISTIC_SAFE_PREFIXES.contains(&key.as_str()))
            {
                Some(key) => verdict(false, &format!("`{key}` is not a read-only command")),
                None => verdict(true, "read-only command"),
            }
        }
    }
}

/// 会话的长期授权：[`PermissionMode`] 加上已加入白名单的命令范围。由选项 2 和
/// Shift+Tab 增长，并**按项目持久化**（`permissions.json`，见
/// [`PermissionsFile`]），同一目录下的新会话从上次离开的地方起步。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PermissionRules {
    /// 权限姿态：[`PermissionMode::Edit`] 自动批准所有文件改动（`write`/`edit`
    /// 提示上的选项 2，或 Shift+Tab）；回到 [`PermissionMode::Manual`] 后每次
    /// 文件改动都要再问。命令在两种模式下都照问，直到下面的白名单放行。
    pub mode: PermissionMode,
    /// 白名单命令前缀（[`CommandScope::Prefixes`] 的键）：后续命令的每个段前缀都
    /// 必须在这里，才能不问就执行。
    pub prefixes: BTreeSet<String>,
    /// 白名单精确命令（[`CommandScope::Exact`]）：只按字节完全相等匹配。
    pub exact: BTreeSet<String>,
}

impl PermissionRules {
    /// 现有授权是否已覆盖这个请求？文件改动被 manual 以上的任何模式覆盖；命令只
    /// 被 [`PermissionMode::Master`] 或白名单覆盖——自动模式的分类器是 approve
    /// 接缝里的逐次咨询，从不是长期规则，所以 `allows` 对它会审查的调用仍说“不”。
    #[must_use]
    pub fn allows(&self, request: &PermissionRequest) -> bool {
        if PermissionMode::Master == self.mode {
            return true;
        }
        match request.kind {
            PermissionKind::Write | PermissionKind::Edit => self.mode != PermissionMode::Manual,
            PermissionKind::Bash => self.allows_command(&request.target),
            // 会话输入跟着它那条命令的规则走：`python3 *` 既然信任 python3 的任意
            // 参数，REPL 里的输入也算数。按会话的“别再问”则留在门上，不写进这里
            //（docs/tools/interactive-shell.md）。
            PermissionKind::Session => request
                .detail
                .as_deref()
                .is_some_and(|command| self.allows_command(command)),
        }
    }

    /// 命令白名单是否覆盖 `command`——每一段的都前缀在列，或命令本身命中精确
    /// 规则？
    fn allows_command(&self, command: &str) -> bool {
        match command_scope(command) {
            CommandScope::Prefixes { keys, .. } => {
                !keys.is_empty() && keys.iter().all(|key| self.prefixes.contains(key))
            }
            CommandScope::Exact(command) => self.exact.contains(&command),
        }
    }

    /// 记录选项 2 对这个请求的长期授权——文件提示把模式切到
    /// [`PermissionMode::Edit`]，命令提示把范围存进对应的白名单。
    pub fn remember(&mut self, request: &PermissionRequest) {
        match request.kind {
            // 会话的许可不是持久规则：门自己把它记在内存里
            // （[`PermissionGate::remember`]），`permissions.json` 不添一笔。
            PermissionKind::Session => {}
            PermissionKind::Write | PermissionKind::Edit => self.mode = PermissionMode::Edit,
            PermissionKind::Bash => self.remember_command(&request.target),
        }
    }

    /// 把 `command` 的范围并入白名单：前缀并进前缀集合，精确命令并进精确集合。
    fn remember_command(&mut self, command: &str) {
        match command_scope(command) {
            CommandScope::Prefixes { keys, .. } => self.prefixes.extend(keys),
            CommandScope::Exact(exact) => {
                self.exact.insert(exact);
            }
        }
    }
}

/// 持久化的**前缀**规则所带的标记（`"python3 *"`）；没有它的条目是精确命令。
/// 精确规则只为前缀概括不了的命令存在（重定向、替换、包装器、赋值），而
/// [`command_scope`] 从不会把它们归约成两 token 的 ` *` 尾巴——所以这个标记不会
/// 被误当成有意义的正文。
const PREFIX_RULE_SUFFIX: &str = " *";

/// 持久化的权限——`~/.zeroth/permissions.json`——按**项目目录**分键，让“别再问”
/// 和 [`PermissionMode`] 跟着授权时的项目走，和 的按项目设置一致：
///
/// ```json
/// {
///   "projects": {
///     "/srv/demo": {
///       "mode": "edit",
///       "allow_commands": ["git status *", "python3 *"]
///     }
///   }
/// }
/// ```
///
/// 纯格式/解析（`Settings` 那一套，`docs/providers/llm.md`）——文件的读写发生在
/// 边界（`tui::config`）：启动时加载以播种门
/// （[`starting_mode`](Self::starting_mode)），每次变化时重新读取，并只重写本项目
/// 条目里变了的部分（[`record_commands`](Self::record_commands) 或
/// [`record_mode`](Self::record_mode)）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionsFile {
    /// 每个项目目录（其绝对路径）一条。
    #[serde(default)]
    pub projects: BTreeMap<String, ProjectPermissions>,
}

/// 一个项目持久化的权限。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectPermissions {
    /// 白名单命令：`{prefix} *` 行是前缀规则，其余是精确命令
    /// （`PREFIX_RULE_SUFFIX` 编码）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allow_commands: Vec<String>,
    /// 项目保存的 [`PermissionMode`] 标签；缺省即默认的 `auto`
    /// （[`saved_mode`](Self::saved_mode)）。只有偏离默认的模式才写出来——
    /// `manual` 也算。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
}

impl ProjectPermissions {
    /// 保存的模式。键缺失即默认——默认值迁移之前写下的条目也这样读，因为那时
    /// 省略的正是 `manual`——而读不懂的标签退化为 [`PermissionMode::Manual`]：
    /// 手改坏的文件只会问得更多，绝不会更少。
    #[must_use]
    pub fn saved_mode(&self) -> PermissionMode {
        match self.mode.as_deref() {
            None => PermissionMode::default(),
            Some(label) => PermissionMode::parse(label).unwrap_or(PermissionMode::Manual),
        }
    }

    /// 把 `rules` 的白名单转成 [`allow_commands`](Self::allow_commands) 行，排好序。
    fn command_rows(rules: &PermissionRules) -> Vec<String> {
        let mut rows: Vec<String> = rules
            .prefixes
            .iter()
            .map(|prefix| format!("{prefix}{PREFIX_RULE_SUFFIX}"))
            .chain(rules.exact.iter().cloned())
            .collect();
        rows.sort();
        rows
    }

    /// 把 `mode` 转成 [`mode`](Self::mode) 键：默认值不写（不值得落盘），其余写
    /// 标签。
    fn mode_key(mode: PermissionMode) -> Option<String> {
        if mode == PermissionMode::default() {
            None
        } else {
            Some(mode.label().to_string())
        }
    }

    /// 把 [`allow_commands`](Self::allow_commands) 解码成规则的两个集合：
    /// `(prefixes, exact)`。
    #[must_use]
    pub fn command_sets(&self) -> (BTreeSet<String>, BTreeSet<String>) {
        let mut prefixes = BTreeSet::new();
        let mut exact = BTreeSet::new();
        for row in &self.allow_commands {
            let prefix = row
                .strip_suffix(PREFIX_RULE_SUFFIX)
                .filter(|s| !s.is_empty());
            match prefix {
                Some(stem) => {
                    prefixes.insert(stem.to_owned());
                }
                None => {
                    exact.insert(row.clone());
                }
            }
        }
        (prefixes, exact)
    }
}

impl PermissionsFile {
    /// 尽量解析一份 `permissions.json`：格式错误或空 JSON 都得到空文件而不是错误，
    /// 损坏的文件绝不能挡住启动（`Settings::parse` 的姿态）。
    #[must_use]
    pub fn parse(text: &str) -> Self {
        serde_json::from_str(text).unwrap_or_default()
    }

    /// 序列化成漂亮的 JSON 以便写回。字符串映射几乎不可能序列化失败；万一失败就
    /// 退回 `{}`。
    #[must_use]
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".to_string())
    }

    /// 某个项目目录保存的条目（若有）。
    #[must_use]
    pub fn project(&self, dir: &str) -> Option<&ProjectPermissions> {
        self.projects.get(dir)
    }

    /// `dir` 里的会话以哪个模式起步：有本次运行的 `seed`
    /// （`ZEROTH_PERMISSION_MODE`，[`mode_by_env`]）就用它，否则用项目保存的模式，
    /// 再否则用默认值 auto。seed 压过文件，正如每个 `ZEROTH_*` 覆盖项那样，而且
    /// 永不写回（[`record_commands`](Self::record_commands)）。
    #[must_use]
    pub fn starting_mode(&self, dir: &str, seed: Option<PermissionMode>) -> PermissionMode {
        if let Some(seed) = seed {
            return seed;
        }
        self.project(dir)
            .map_or_else(PermissionMode::default, ProjectPermissions::saved_mode)
    }

    /// 把 `rules` 的命令白名单记到 `dir` 名下，**保留**它条目里保存的模式——新规则
    /// 不是模式变更，而实时规则里的模式可能来自项目从未选择过的运行 seed。其他
    /// 项目的条目不动：调用方会先重读文件，所以两个目录里的两个实例不会互相覆盖。
    pub fn record_commands(&mut self, dir: &str, rules: &PermissionRules) {
        let row = self.projects.entry(dir.to_owned()).or_default();
        row.allow_commands = ProjectPermissions::command_rows(rules);
    }

    /// 把 `mode` 记为 `dir` 保存的模式，**保留**它的白名单——用户亲手选的模式
    /// （Shift+Tab、`/settings` 行、文件提示上的选项 2）。默认值靠省略键来记录。
    pub fn record_mode(&mut self, dir: &str, mode: PermissionMode) {
        self.projects.entry(dir.to_string()).or_default().mode = ProjectPermissions::mode_key(mode);
    }
}

/// 通过最近的已存在祖先规范化 `path`，让尚不存在的嵌套目录也能解析掉符号链接的
/// 父级（macOS 上的 `/var`，或工作区里指向外面的链接）。悬空链接挡住解析时返回
/// `None`。
fn resolve_through_existing_ancestor(path: &Path) -> Option<std::path::PathBuf> {
    let mut tail = Vec::new();
    let mut current = path;
    loop {
        if std::fs::symlink_metadata(current).is_ok() {
            let mut resolved = std::fs::canonicalize(current).ok()?;
            for component in tail.into_iter().rev() {
                resolved.push(component);
            }
            return Some(resolved);
        }
        let name = current.file_name()?.to_os_string();
        tail.push(name);
        current = current.parent()?;
    }
}

/// 文件改动是否落在会话工作区**之内**。词法上的 `..` 直接拒绝；已存在的路径（以及
/// 尚不存在路径的最近已存在祖先）会被规范化，于是工作区里的符号链接无法把写入引到
/// 用户家目录。相对路径先对每个根解析，再做检查。
fn file_change_inside(inner: &GateInner, target: &str) -> bool {
    let path = Path::new(target);
    if path
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return false;
    }
    let Some(workspace) = inner.workspace.as_deref() else {
        return false;
    };
    let candidate = if path.is_absolute() {
        path.to_path_buf()
    } else {
        workspace.join(path)
    };
    // 符号链接——悬空与否——一律不算在内：`exists()` 会漏掉悬空的，而写入随后就会
    // 跟着它跑出去。
    if std::fs::symlink_metadata(&candidate).is_ok_and(|meta| meta.file_type().is_symlink()) {
        return false;
    }
    let Some(candidate) = resolve_through_existing_ancestor(&candidate) else {
        return false;
    };
    let root = std::fs::canonicalize(workspace).unwrap_or_else(|_| workspace.to_path_buf());
    candidate.starts_with(&root) && candidate != root
}

/// 被阻塞的工具线程与事件循环共享的状态。
#[derive(Debug, Default)]
struct GateInner {
    rules: PermissionRules,
    /// 是否没人能回答提示——无头运行（[`PermissionGate::set_unattended`]，
    /// `docs/cli/headless.md`）。
    unattended: bool,
    /// 无人值守的门拒绝了什么，按顺序保留，直到被取走用于运行报告
    /// （[`PermissionGate::take_unattended_refusals`]）。
    refused: Vec<UnattendedRefusal>,
    /// 本次无人值守运行中安全检查已经失败过的调用（种类、目标）——每个只获邀重试
    /// 一次（[`PermissionGate::first_check_failure`]）。
    check_failures: HashSet<(PermissionKind, String)>,
    /// 事件循环已投递的决定，按请求 id 键控——每个由唯一一个等待线程取走。
    decisions: HashMap<String, PermissionDecision>,
    /// 用户永久批准了输入的交互会话（“这个会话别再问”）——只存内存里的 id：会话
    /// 随进程结束，它的 id 对下一次运行毫无意义。
    sessions: HashSet<String>,
    /// 会话的工作区根：`write`/`edit` 落在它之外时，即使在 `auto`/`edit` 模式下
    /// 也要问项目（`docs/state/permissions.md`）。`None` 保持旧姿态——没有工作区
    /// 的门（测试、从未设置过的调用方）不限制路径。
    workspace: Option<PathBuf>,
    /// 每个已发出的请求，其线程要求在提示上屏后执行什么
    /// （[`PermissionGate::on_shown`]），按请求 id 键控。
    on_shown: ShownJobs,
}

/// 已发出的提示真正上屏后要执行什么——由发出它的线程注册
/// （[`PermissionGate::on_shown`]），由打开它的事件循环执行
/// （[`PermissionGate::mark_shown`]）。执行发生在循环自己的线程上，所以真正的
/// 工作必须转交别处并立刻返回。
pub type OnShown = Box<dyn FnOnce() + Send>;

/// 按请求 id 存放的 [`OnShown`] 任务——包一层 newtype，好让 [`GateInner`] 保住
/// `Debug`，而装箱的闭包没法提供它。
#[derive(Default)]
struct ShownJobs(HashMap<String, OnShown>);

impl std::fmt::Debug for ShownJobs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let waiting: Vec<&String> = self.0.keys().collect();
        write!(f, "ShownJobs({waiting:?})")
    }
}

/// 权限握手：工具线程提问、阻塞，被事件循环的决定唤醒。可克隆——每个克隆共享同一
/// 套规则和同一块决定板。见 `docs/state/permissions.md`。
#[derive(Debug, Clone, Default)]
pub struct PermissionGate {
    inner: Arc<Mutex<GateInner>>,
    next: Arc<AtomicU64>,
    posted: Arc<Condvar>,
}

impl PermissionGate {
    /// 一个新的请求 id，在本门内唯一。
    #[must_use]
    pub fn next_id(&self) -> String {
        let number = self.next.fetch_add(1, Ordering::Relaxed);
        format!("perm_{number}")
    }

    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: Arc::default(),
            next: Arc::default(),
            posted: Arc::default(),
        }
    }

    /// 这个请求是否已被长期授权覆盖（于是根本不会弹提示）？
    #[must_use]
    pub fn allows(&self, request: &PermissionRequest) -> bool {
        let inner = self.lock();
        let covered = inner.rules.allows(request)
            || (request.kind == PermissionKind::Session
                && inner.sessions.contains(&request.target));
        // 路径牢笼：工作区之外的文件改动即使在 `auto`/`edit` 模式下也必须走提示
        // （无人值守时走拒绝）。克隆来的仓库里的 AGENTS.md 可以诱导一次对
        // `~/.bashrc`、`.git/hooks/*` 或 `authorized_keys` 的静默写入；模式的
        // “总是编辑”针对的是项目，不是用户的家（`docs/state/permissions.md`）。
        if !covered
            || inner.rules.mode == PermissionMode::Master
            || !matches!(request.kind, PermissionKind::Write | PermissionKind::Edit)
            || inner.workspace.is_none()
            || file_change_inside(&inner, &request.target)
        {
            return covered;
        }
        false
    }

    /// 把门指向本会话的工作区根——边界在启动时调用；`None` 恢复旧的、不加牢笼的
    /// 姿态（单测）。
    pub fn set_workspace(&self, dir: Option<PathBuf>) {
        self.lock().workspace = dir;
    }

    /// 记录选项 2 的长期授权——一条规则；对会话输入则是会话本身，随它运行而存在。
    pub fn remember(&self, request: &PermissionRequest) {
        let mut inner = self.lock();
        match request.kind {
            PermissionKind::Session => {
                inner.sessions.insert(request.target.clone());
            }
            _ => inner.rules.remember(request),
        }
    }

    /// 会话的 [`PermissionMode`]（页脚右缘那一段）。
    #[must_use]
    pub fn mode(&self) -> PermissionMode {
        self.lock().rules.mode
    }

    /// 设置权限模式——Shift+Tab 切换，或启动时从项目 `permissions.json` 条目播种。
    /// 对下一次 `approve` 咨询立即生效：切到 [`PermissionMode::Edit`] 之后发出的
    /// `write` 绝不再问。
    pub fn set_mode(&self, mode: PermissionMode) {
        self.lock().rules.mode = mode;
    }

    /// 播种命令白名单（启动时加载 `permissions.json`——
    /// [`ProjectPermissions::command_sets`]）。
    pub fn seed_commands(
        &self,
        prefixes: impl IntoIterator<Item = String>,
        exact: impl IntoIterator<Item = String>,
    ) {
        let mut inner = self.lock();
        let rules = &mut inner.rules;
        rules.prefixes.extend(prefixes);
        rules.exact.extend(exact);
    }

    /// 投递用户对 `id` 的决定，唤醒等待它的线程。
    pub fn resolve(&self, id: &str, decision: PermissionDecision) {
        self.lock().decisions.insert(id.to_string(), decision);
        self.posted.notify_all();
    }

    /// 阻塞到 `id` 被解决；一旦 `cancelled` 返回真就带着 `None` 放弃——于是
    /// Esc/退出能收割正在等待的工具线程。等待是带短超时的条件变量，正因如此才能在
    /// 取消方毫不知情的情况下反复重查谓词。
    #[must_use]
    pub fn wait(&self, id: &str, cancelled: &dyn Fn() -> bool) -> Option<PermissionDecision> {
        let mut guard = self.lock();
        loop {
            if let Some(decision) = guard.decisions.remove(id) {
                return Some(decision);
            }
            if cancelled() {
                return None;
            }
            let waited = self.posted.wait_timeout(guard, WAIT_POLL);
            let (reacquired, _) = waited.unwrap_or_else(std::sync::PoisonError::into_inner);
            guard = reacquired;
        }
    }

    /// 注册 `job`，等 `id` 的提示真正上屏（[`mark_shown`]）后执行。若它先被
    /// [`forget_shown`] 收走，任务就永无机会——那种提示还排在别的提示后面，
    /// 可能随即被新规则覆盖、被代理撤回或取消，总之没问过任何人。注册务必发生在
    /// 请求发出之前，否则循环可能看不到它。
    ///
    /// [`mark_shown`]: Self::mark_shown
    /// [`forget_shown`]: Self::forget_shown
    pub fn on_shown(&self, id: &str, job: OnShown) {
        self.lock().on_shown.0.insert(id.to_owned(), job);
    }

    /// 循环已把 `id` 的提示放上屏：执行它线程注册的任务，且只执行一次——在门的锁
    /// 之外，因为那是注册者的代码。
    pub fn mark_shown(&self, id: &str) {
        if let Some(job) = self.lock().on_shown.0.remove(id) {
            job();
        }
    }

    /// `id` 的请求结束了：丢掉它那个从未执行的提示任务。
    pub fn forget_shown(&self, id: &str) {
        drop(self.lock().on_shown.0.remove(id));
    }

    /// 让门进入**无人值守**状态——无头运行（`docs/cli/headless.md`）：本该向用户
    /// 弹提示的地方没人能答，于是改为拒绝（[`refuses_unattended`]）。单向：没有
    /// 屏幕的运行永远不会长出屏幕。
    ///
    /// [`refuses_unattended`]: Self::refuses_unattended
    pub fn set_unattended(&self) {
        self.lock().unattended = true;
    }

    /// 无人值守的门的 approve 接缝最后一步：拒绝调用——把 `refusal` 构造的记录
    /// 留下来供运行报告——而不是弹提示。有人值守时返回 `false`，提示照常；只有
    /// 记录真的会被保留时才调用 `refusal`。
    #[must_use]
    pub fn refuses_unattended(&self, refusal: impl FnOnce() -> UnattendedRefusal) -> bool {
        let mut inner = self.lock();
        let headless = inner.unattended;
        if headless {
            inner.refused.push(refusal());
        }
        headless
    }

    /// 记下自动模式的安全检查在本次无人值守运行中于 `request` 上失败过
    /// （`docs/cli/headless.md` *Permissions*）：这个调用第一次失败返回 `true`
    /// ——模型获邀重试一次——之后每次都返回 `false`，并被告知停下，于是一个持续
    /// 失败的检查永远不会把模型困在循环里。
    #[must_use]
    pub fn first_check_failure(&self, request: &PermissionRequest) -> bool {
        self.lock()
            .check_failures
            .insert((request.kind, request.target.clone()))
    }

    /// 自上次取走以来这个无人值守的门拒绝过的每个调用，按顺序——即本次运行的
    /// `permission_denials`。
    #[must_use]
    pub fn take_unattended_refusals(&self) -> Vec<UnattendedRefusal> {
        std::mem::take(&mut self.lock().refused)
    }

    /// 丢掉所有已投递但未被领取的决定（`/clear`、中断）：等待中的线程会另行取消，
    /// 绝不能捡到一份竞态闯入的过期答案。
    pub fn clear(&self) {
        self.lock().decisions.clear();
    }

    /// 会话规则，供测试与边界自省。
    #[must_use]
    pub fn rules(&self) -> PermissionRules {
        self.lock().rules.clone()
    }

    /// 内部状态，从被污染的互斥锁中恢复（持有者 panic 并不会让数据结构性损坏——
    /// 丢掉一个决定，总好过卡死每个工具线程）。
    fn lock(&self) -> std::sync::MutexGuard<'_, GateInner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use super::*;

    // --- 小工具 ---

    fn req(kind: PermissionKind, target: &str) -> PermissionRequest {
        PermissionRequest {
            id: String::from("perm_test"),
            call_id: None,
            kind,
            target: target.to_owned(),
            detail: None,
            body: String::new(),
            agent: None,
            agent_id: None,
        }
    }

    fn bash(command: &str) -> PermissionRequest {
        req(PermissionKind::Bash, command)
    }

    fn edit_of(path: &str) -> PermissionRequest {
        req(PermissionKind::Edit, path)
    }

    fn write_to(path: &str) -> PermissionRequest {
        req(PermissionKind::Write, path)
    }

    fn gate_at(mode: PermissionMode) -> PermissionGate {
        let gate = PermissionGate::new();
        gate.set_mode(mode);
        gate
    }

    /// `id` 代表的调用被无人值守的门拒绝时留下的记录。
    fn denial(kind: PermissionKind, target: &str, id: &str) -> UnattendedRefusal {
        UnattendedRefusal {
            request: req(kind, target),
            tool_name: "bash".to_string(),
            tool_use_id: id.to_string(),
            tool_input: format!(r#"{{"command":"{target}"}}"#),
        }
    }

    /// 数一数自己被调用了几次的 [`OnShown`] 任务。
    fn ticks(counter: &Arc<AtomicUsize>) -> OnShown {
        let counter = Arc::clone(counter);
        Box::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        })
    }

    // --- 无人值守的门 ---

    #[test]
    fn an_attended_gate_refuses_nothing_and_builds_no_record() {
        let gate = PermissionGate::new();
        let mut built = 0;
        let refused = gate.refuses_unattended(|| {
            built += 1;
            denial(PermissionKind::Bash, "rm -rf build", "call_1")
        });
        assert!(!refused, "an attended gate never refuses");
        assert_eq!(built, 0, "nothing is needed, so nothing is built");
        assert!(gate.take_unattended_refusals().is_empty());
    }

    #[test]
    fn an_unattended_gate_refuses_and_keeps_every_refusal_in_order() {
        let gate = PermissionGate::new();
        gate.set_unattended();
        let first = denial(PermissionKind::Bash, "rm -rf build", "call_1");
        let second = denial(PermissionKind::Write, "/home/u/proj/a.rs", "call_2");
        assert!(gate.refuses_unattended(|| first.clone()));
        // 克隆共用同一道门，所以子代理的线程也照拒。
        assert!(gate.clone().refuses_unattended(|| second.clone()));
        assert_eq!(gate.take_unattended_refusals(), [first, second]);
        assert!(gate.take_unattended_refusals().is_empty(), "only once");
    }

    #[test]
    fn a_failed_safety_check_tells_the_model_to_retry_once_then_stop() {
        assert_eq!(
            CHECK_FAILED_DISPLAY,
            "Not run: the safety check failed (headless run)"
        );
        let first_round = [
            "failed with an error",
            "not executed",
            "retry this exact call once",
            "not a denial",
            "nobody else can approve",
            "do not retry it",
        ];
        for word in first_round {
            assert!(
                CHECK_FAILED_RESULT.contains(word),
                "missing {word:?} in {CHECK_FAILED_RESULT}"
            );
        }
        assert_eq!(
            CHECK_FAILED_AGAIN_DISPLAY,
            "Not run: the safety check failed again (headless run)"
        );
        for word in [
            "failed again",
            "nobody else can approve",
            "not executed",
            "Do not retry it",
        ] {
            assert!(
                CHECK_FAILED_AGAIN_RESULT.contains(word),
                "missing {word:?} in {CHECK_FAILED_AGAIN_RESULT}"
            );
        }
        assert!(
            !CHECK_FAILED_AGAIN_RESULT.contains("once"),
            "the second answer no longer offers a retry"
        );
    }

    #[test]
    fn a_failed_safety_check_invites_one_retry_per_call() {
        let gate = PermissionGate::new();
        gate.set_unattended();
        let make = bash("make");
        assert!(gate.first_check_failure(&make), "first failure: retry");
        assert!(!gate.first_check_failure(&make), "second failure: stop");
        assert!(!gate.first_check_failure(&make));
        // 另一条命令另有一次机会。
        assert!(gate.first_check_failure(&bash("make test")));
    }

    #[test]
    fn an_unattended_refusal_tells_the_model_nobody_can_approve_it() {
        assert_eq!(UNATTENDED_DISPLAY, "Not run: needs approval (headless run)");
        for word in [
            "non-interactive",
            "not executed",
            "Do not retry",
            "--permission-mode",
        ] {
            assert!(
                UNATTENDED_RESULT.contains(word),
                "missing {word:?} in {UNATTENDED_RESULT}"
            );
        }
    }

    // --- 工作区边界 ---

    #[test]
    fn auto_and_edit_do_not_write_outside_the_workspace() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let gate = PermissionGate::new();
        gate.set_workspace(Some(root.clone()));
        gate.lock().rules.mode = PermissionMode::Auto;

        let inside = root.join("src/main.rs");
        assert!(
            gate.allows(&write_to(inside.to_str().unwrap())),
            "auto still fast-paths a write inside the workspace"
        );
        let outside = elsewhere.path().join("evil.txt");
        assert!(
            !gate.allows(&write_to(outside.to_str().unwrap())),
            "a write outside the workspace has to ask"
        );

        // 含 `..` 的路径不做词法折叠，直接发问——保守比聪明安全。
        let climb = format!("{}/../escape.txt", root.display());
        assert!(!gate.allows(&write_to(&climb)));

        // 指向工作区外的符号链接由规范化检查识破。
        let link = root.join("link");
        std::os::unix::fs::symlink(elsewhere.path(), &link).unwrap();
        let through_link = link.join("x.txt");
        assert!(!gate.allows(&write_to(through_link.to_str().unwrap())));

        // 逃逸链接下尚不存在的嵌套目录也藏不住：最近的已存在祖先会被规范化。
        let nested = link.join("nested/x.txt");
        assert!(
            !gate.allows(&write_to(nested.to_str().unwrap())),
            "a missing nested dir below an escaping symlink must ask"
        );

        // edit 的“总是编辑”只属于项目，不覆盖家目录。
        gate.lock().rules.mode = PermissionMode::Edit;
        let still_outside = elsewhere.path().join("still.txt");
        assert!(!gate.allows(&write_to(still_outside.to_str().unwrap())));

        // master 才是显式的“一切皆可”。
        gate.lock().rules.mode = PermissionMode::Master;
        let master_target = elsewhere.path().join("master.txt");
        assert!(gate.allows(&write_to(master_target.to_str().unwrap())));
    }

    #[test]
    fn nested_new_dir_under_symlinked_root_stays_inside_workspace() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().canonicalize().unwrap().join("real_ws");
        std::fs::create_dir_all(&real).unwrap();
        let alias = tmp.path().join("ws_alias");
        std::os::unix::fs::symlink(&real, &alias).unwrap();

        let gate = PermissionGate::new();
        gate.set_workspace(Some(alias.clone()));
        gate.set_mode(PermissionMode::Auto);

        let target = alias.join("new_dir/sub/file.txt");
        assert!(
            gate.allows(&write_to(target.to_str().unwrap())),
            "new nested dirs under a symlinked workspace root (as /var on macOS) remain inside"
        );
    }

    // --- 提示上的文字 ---

    #[test]
    fn each_kind_has_its_own_title_and_question() {
        let titles = [
            (PermissionKind::Write, "Create file"),
            (PermissionKind::Edit, "Edit file"),
            (PermissionKind::Bash, "Bash command"),
        ];
        for (kind, expected) in titles {
            assert_eq!(title(kind), expected);
        }
        let questions = [
            (write_to("src/hello.py"), "Do you want to create hello.py?"),
            (
                edit_of("src/script.py"),
                "Do you want to make this edit to script.py?",
            ),
            (bash("ls -la"), "Do you want to proceed?"),
        ];
        for (request, expected) in questions {
            assert_eq!(question(&request), expected);
        }
    }

    #[test]
    fn the_second_option_names_what_it_remembers() {
        // 编辑提示的第二个选项带 Shift+Tab 快捷键：选中即切到 edit 模式。
        let edits = options(&write_to("hello.py"), None);
        assert_eq!(edits.len(), 3);
        assert_eq!(edits[0], "Yes");
        assert_eq!(
            edits[1],
            "Yes, allow all edits during this session (shift+tab)"
        );
        assert_eq!(edits[2], "No");

        // 命令提示写着它将保存的规则：最后一段的程序名加 `*`。
        let commands = options(&bash(r#"echo "" | python3 script.py"#), None);
        assert_eq!(commands[1], "Yes, and don't ask again for: python3 *");

        // 精确范围（这里是重定向）原样展示整条命令，没有星号。
        let exact = options(&bash("python3 x.py > out.txt"), None);
        assert_eq!(
            exact[1],
            "Yes, and don't ask again for: python3 x.py > out.txt"
        );
    }

    #[test]
    fn only_a_command_prompt_offers_ctrl_e() {
        let command_keys: Vec<&str> = hints(&bash("ls")).iter().map(|(key, _)| *key).collect();
        assert_eq!(command_keys, ["Esc", "Tab", "ctrl+e"]);
        let edit_keys: Vec<&str> = hints(&edit_of("a.py"))
            .iter()
            .map(|(key, _)| *key)
            .collect();
        assert_eq!(edit_keys, ["Esc", "Tab"]);
    }

    #[test]
    fn a_rejection_shows_a_short_cell_and_tells_the_model_to_stop() {
        let file_cell = denied_display(&write_to("src/hello.py"), None);
        assert_eq!(file_cell, "User rejected write to hello.py");
        let command_cell = denied_display(&bash("rm -rf /"), None);
        assert_eq!(command_cell, "User rejected command");

        let plain = denial_result(None);
        assert!(
            plain.contains("doesn't want to proceed"),
            "the model is told the user said no: {plain}"
        );
        assert!(
            !plain.contains("instructions instead"),
            "no feedback means no instructions clause: {plain}"
        );

        let amended = denial_result(Some("just print it instead"));
        assert!(
            amended.ends_with("instructions instead: just print it instead"),
            "typed feedback is quoted back verbatim: {amended}"
        );
        // 只敲了空白，与没敲一样。
        assert_eq!(denial_result(Some("   ")), plain);
    }

    #[test]
    fn an_amended_rejection_records_the_typed_instructions_on_the_cell_too() {
        // Tab 的反馈是用户原话的唯一痕迹；单元格第二行把它记下来。
        let cell = denied_display(&write_to("src/hello.py"), Some("just print it instead"));
        assert_eq!(
            cell,
            "User rejected write to hello.py\nInstructions: just print it instead"
        );
        // 纯空白仍是一行朴素拒绝。
        let blank = denied_display(&bash("rm -rf /"), Some("  "));
        assert_eq!(blank, "User rejected command");
    }

    #[test]
    fn ctrl_e_asks_the_model_to_explain_the_exact_command() {
        let text = explain_result(&bash("python3 script.py"));
        assert!(text.contains("Do NOT run it yet"), "got {text}");
        assert!(text.contains("`python3 script.py`"), "got {text}");
    }

    // --- 命令范围 ---

    #[test]
    fn a_command_splits_into_segments_around_operators_but_not_inside_quotes() {
        assert_eq!(
            command_segments(r#"echo "a | b" && ls -la; pwd"#),
            [r#"echo "a | b""#, "ls -la", "pwd"]
        );
        assert_eq!(command_segments("  "), Vec::<String>::new());
    }

    #[test]
    fn a_segment_reduces_to_its_program_word() {
        // 文件参数不算规则的一部分：批准 `python3 script.py` 记住的是
        // `python3 *`，不是脚本名——否则每个新脚本都要重新问。
        let cases = [
            ("python3 script.py", "python3"),
            ("mkdir foo", "mkdir"),
            ("ls -la", "ls"),
            ("pwd", "pwd"),
            ("./deploy.sh prod", "./deploy.sh"),
        ];
        for (segment, prefix) in cases {
            assert_eq!(segment_prefix(segment), Some(prefix.into()), "{segment}");
        }
        assert_eq!(segment_prefix(""), None);
    }

    #[test]
    fn a_subcommand_tool_keeps_its_verb_in_the_prefix() {
        // 精选的子命令工具把动词留在前缀里，规则才与动作同宽：
        // `git *` 会连 `git push --force` 一起放行。
        assert_eq!(
            segment_prefix("git status --short"),
            Some("git status".into())
        );
        assert_eq!(segment_prefix("cargo test"), Some("cargo test".into()));
        assert_eq!(segment_prefix("npm run build"), Some("npm run".into()));
        // 第二个词若是标志或路径，就只是参数，退回程序名。
        assert_eq!(segment_prefix("git -C /tmp status"), Some("git".into()));
        assert_eq!(segment_prefix("go ./cmd/serve"), Some("go".into()));
    }

    #[test]
    fn an_env_assignment_or_command_wrapper_degrades_to_the_exact_command() {
        // `FOO=1 …` 能改程序行为；包装器的参数本身就是命令。两者都
        // 没有诚实的前缀，只认逐字节相同的命令。
        for segment in [
            "FOO=1 python3 x.py",
            "sudo apt install x",
            "sh -c 'rm -rf /'",
            "xargs rm",
        ] {
            assert_eq!(segment_prefix(segment), None, "{segment}");
        }
        for raw in ["FOO=1 ls", "ls && sudo rm x"] {
            assert_eq!(
                command_scope(raw),
                CommandScope::Exact(raw.to_owned()),
                "one unsummarizable segment degrades the whole command: {raw}"
            );
        }
    }

    #[test]
    fn the_scope_keeps_every_segments_prefix_but_labels_the_last() {
        let scope = command_scope(r#"echo "" | python3 script.py"#);
        assert_eq!(scope.label(), "python3", "the label names the last segment");
        let remembered = scope.keys();
        assert_eq!(remembered.len(), 2);
        assert!(
            remembered.contains(&"echo".to_string()) && remembered.contains(&"python3".to_string()),
            "every segment is remembered so the same command never re-asks: {remembered:?}"
        );
    }

    #[test]
    fn a_prefix_rule_displays_with_a_star_and_an_exact_one_verbatim() {
        assert_eq!(command_scope("python3 script.py").display(), "python3 *");
        assert_eq!(
            command_scope("git status --short").display(),
            "git status *"
        );
        assert_eq!(
            command_scope("cat a > b").display(),
            "cat a > b",
            "an exact rule promises nothing wider, so no star"
        );
    }

    #[test]
    fn a_redirect_degrades_the_scope_to_the_exact_command() {
        // 前缀会丢掉要紧的部分，所以不做概括。
        let scope = command_scope("python3 script.py > /etc/passwd");
        assert_eq!(
            scope,
            CommandScope::Exact("python3 script.py > /etc/passwd".to_string())
        );
        assert_eq!(scope.label(), "python3 script.py > /etc/passwd");
        for command in ["echo `whoami`", "echo $(whoami)"] {
            assert!(
                matches!(command_scope(command), CommandScope::Exact(_)),
                "{command}"
            );
        }
    }

    #[test]
    fn quoted_redirect_characters_are_literal_not_redirects() {
        // 引号里的 `>` 只是字符；但双引号中仍会做替换，所以只有
        // 单引号能挡住 `$(…)` 和反引号。
        for safe in [r#"echo "a > b""#, "echo '$(whoami)'"] {
            assert!(
                matches!(command_scope(safe), CommandScope::Prefixes { .. }),
                "{safe}"
            );
        }
        for unsafe_ in [r#"echo "$(whoami)""#, r#"echo "`whoami`""#] {
            assert!(
                matches!(command_scope(unsafe_), CommandScope::Exact(_)),
                "{unsafe_}"
            );
        }
    }

    #[test]
    fn a_command_splits_where_bash_splits_it() {
        // 转义引号、词首 `#` 注释、`$'…'` 里的反斜杠转义：三种情形下
        // `rm -rf ~` 都是独立命令。
        let escaped = r#"echo \"; rm -rf ~; echo \""#;
        assert_eq!(
            command_segments(escaped),
            [r#"echo \""#, "rm -rf ~", r#"echo \""#]
        );
        assert_eq!(
            command_segments("echo #'\nrm -rf ~\n#'"),
            ["echo", "rm -rf ~"]
        );
        let dollars = r"echo $'\'' ; rm -rf ~ ; echo '\'";
        assert_eq!(
            command_segments(dollars),
            [r"echo $'\''", "rm -rf ~", r"echo '\'"]
        );
        // 续行把反斜杠与换行一起吃掉，后面的 `#` 依旧是词首。
        assert_eq!(
            command_segments("ls \\\n#'\nrm -rf ~\n#'"),
            ["ls \\", "rm -rf ~"]
        );
        // 词中 `#`、转义 `;`、双引号内转义引号——全是字面。
        assert_eq!(command_segments("echo a#b; ls"), ["echo a#b", "ls"]);
        assert_eq!(
            command_segments(r"find . -exec ls {} \;"),
            [r"find . -exec ls {} \;"]
        );
        assert_eq!(
            command_segments(r#"echo "a\"; rm -rf ~; echo \"b""#),
            [r#"echo "a\"; rm -rf ~; echo \"b""#]
        );
        // 重定向里的 `&`、`|` 属于重定向本身。
        assert_eq!(command_segments("ls 2>&1 | head"), ["ls 2>&1", "head"]);
        assert_eq!(command_segments("ls >| out"), ["ls >| out"]);
    }

    #[test]
    fn a_saved_rule_never_covers_a_command_hidden_behind_quoting() {
        // 旧分割器会把下面每条都读成一个 `echo` 段，于是 `echo *` 规则
        // 会在任何模式下静默运行 `rm -rf ~`。
        let mut rules = PermissionRules::default();
        rules.remember(&bash("echo hi"));
        assert!(rules.allows(&bash("echo there")));
        let hidden = [
            r#"echo \"; rm -rf ~; echo \""#,
            "echo #'\nrm -rf ~\n#'",
            r"echo $'\'' ; rm -rf ~ ; echo '\'",
            "echo \\\n#'\nrm -rf ~\n#'",
            r"echo $'\'' > /etc/passwd",
        ];
        for command in hidden {
            assert!(!rules.allows(&bash(command)), "{command:?}");
        }
        // 未闭合的引号是 bash 会拒绝的一行，只可能精确匹配。
        assert!(matches!(command_scope("ls \""), CommandScope::Exact(_)));
    }

    #[test]
    fn a_reserved_word_a_group_or_a_sourced_file_degrades_the_scope() {
        // 这些词领起一段，却不是该段真正的程序；为它们存规则
        // （`then *`、`{ *`、`. *`）会放行身后的一切。
        let leading = [
            "while true; do make; done",
            "if [ -f x ]; then make; fi",
            "! grep -q x f",
            "for f in a b; do echo $f; done",
            "(cd src && make)",
            "builtin echo hi",
            ". ./venv/bin/activate",
            "{ make; }",
        ];
        for command in leading {
            assert!(
                matches!(command_scope(command), CommandScope::Exact(_)),
                "{command:?}"
            );
        }
        // 旧会话存下的这类前缀如今什么也不覆盖。
        let mut rules = PermissionRules::default();
        rules
            .prefixes
            .extend(["if", "then", "fi", "."].map(String::from));
        for command in ["if true; then rm -rf ~; fi", ". /tmp/evil.sh"] {
            assert!(!rules.allows(&bash(command)), "{command:?}");
        }
    }

    // --- 会话规则 ---

    #[test]
    fn allow_all_edits_covers_both_file_kinds_but_never_a_command() {
        // 文件提示的选项 2 等价于切到 edit 模式。
        let mut rules = PermissionRules::default();
        rules.remember(&write_to("a.py"));
        assert_eq!(rules.mode, PermissionMode::Edit);
        assert!(rules.allows(&write_to("other.py")));
        assert!(rules.allows(&edit_of("other.py")));
        assert!(!rules.allows(&bash("ls")));
        // 回到 manual 后编辑重新发问，白名单原样保留。
        rules.mode = PermissionMode::Manual;
        assert!(!rules.allows(&write_to("other.py")));
        assert!(!rules.allows(&edit_of("other.py")));
    }

    #[test]
    fn a_session_starts_in_auto_mode() {
        // auto 是默认姿态：文件改动直接运行，未列入白名单的命令交给
        // 分类器——新门与其规则都从这里起步。
        assert_eq!(PermissionMode::Auto, PermissionMode::default());
        assert_eq!(
            PermissionMode::Auto,
            PermissionRules::default().mode,
            "fresh rules"
        );
        assert_eq!(
            PermissionGate::new().mode(),
            PermissionMode::Auto,
            "a fresh gate"
        );
    }

    #[test]
    fn the_mode_labels_round_trip_and_cycle() {
        let ladder = [
            PermissionMode::Manual,
            PermissionMode::Edit,
            PermissionMode::Auto,
            PermissionMode::Master,
        ];
        for mode in ladder {
            assert_eq!(PermissionMode::parse(mode.label()), Some(mode), "{mode:?}");
        }
        // Shift+Tab 从最保守走到最放手，再绕回起点。
        let cycle = [
            (PermissionMode::Manual, PermissionMode::Edit),
            (PermissionMode::Edit, PermissionMode::Auto),
            (PermissionMode::Auto, PermissionMode::Master),
            (PermissionMode::Master, PermissionMode::Manual),
        ];
        for (from, to) in cycle {
            assert_eq!(from.cycled(), to);
        }
        assert_eq!(None, PermissionMode::parse("turbo"));
        assert_eq!("auto", PermissionMode::Auto.label());
        assert_eq!("master", PermissionMode::Master.label());
    }

    #[test]
    fn auto_mode_covers_file_changes_but_never_a_command() {
        // auto 在 edit 之上：文件不问就过；命令仍归分类器逐次判断，
        // 那是 approve_call 的事，不是长期规则。
        let rules = PermissionRules {
            mode: PermissionMode::Auto,
            ..PermissionRules::default()
        };
        assert!(rules.allows(&write_to("a.py")));
        assert!(rules.allows(&edit_of("a.py")));
        assert!(!rules.allows(&bash("ls")));
        // 白名单命令仍在分类器之前短路。
        let mut listed = rules.clone();
        listed.remember(&bash("cargo test"));
        assert!(listed.allows(&bash("cargo test")));
    }

    #[test]
    fn master_mode_covers_everything() {
        let rules = PermissionRules {
            mode: PermissionMode::Master,
            prefixes: BTreeSet::new(),
            exact: BTreeSet::new(),
        };
        assert!(rules.allows(&write_to("a.py")));
        assert!(rules.allows(&edit_of("a.py")));
        assert!(rules.allows(&bash("rm -rf /")));
    }

    #[test]
    fn only_the_default_mode_is_left_out_of_the_file() {
        // auto 是默认值，最不值得写；manual 必须写，否则选了它的项目
        // 会读回 auto。
        let expectations = [
            (PermissionMode::Auto, None),
            (PermissionMode::Manual, Some("manual")),
            (PermissionMode::Edit, Some("edit")),
            (PermissionMode::Master, Some("master")),
        ];
        for (mode, serialized) in expectations {
            let mut file = PermissionsFile::default();
            file.record_mode("/proj", mode);
            let entry = file.project("/proj").expect("the entry");
            assert_eq!(entry.mode.as_deref(), serialized, "{mode:?}");
            let reread = PermissionsFile::parse(&file.to_json());
            let entry = reread.project("/proj").expect("the re-read entry");
            assert_eq!(entry.saved_mode(), mode, "{mode:?} round-trips");
        }
    }

    // --- 自动模式分类器的词汇 ---

    #[test]
    fn the_classifier_texts_name_the_classifier_on_both_sides() {
        assert_eq!(CLASSIFIER_ALLOWED_NOTE, "Allowed by auto mode classifier");
        assert_eq!(
            classifier_denied_display(Some("privilege escalation")),
            "Denied by auto mode classifier\nReason: privilege escalation"
        );
        // 没有理由时只剩标题。
        for blank in [None, Some("   ")] {
            assert_eq!(
                classifier_denied_display(blank),
                "Denied by auto mode classifier"
            );
        }
        let text = classifier_denial_result(Some("privilege escalation"));
        assert!(
            text.contains("auto mode classifier") && text.contains("privilege escalation"),
            "the model learns who denied it and why: {text}"
        );
        assert!(
            text.contains("was not executed"),
            "the model must know nothing ran: {text}"
        );
    }

    #[test]
    fn the_heuristic_classifier_allows_read_only_commands() {
        // 自动模式下 dummy 后端查询的离线替身：只读命令通过……
        for command in [
            "ls -la",
            "pwd",
            "cat README.md",
            "git status --short",
            "git log --oneline | head -5",
            "grep -rn TODO src",
        ] {
            assert!(auto_verdict(command).allow, "{command} should be safe");
        }
        // ……其余一切带着理由被拒。
        for command in [
            "rm -rf /",
            "sudo apt install x",
            "python3 script.py",
            "cat a > b",
            "ls; rm -rf /",
            "echo $(whoami)",
            "",
        ] {
            let verdict = auto_verdict(command);
            assert!(!verdict.allow, "{command} must be unsafe");
            assert!(!verdict.reason.is_empty(), "a denial states its reason");
        }
    }

    #[test]
    fn an_allow_listed_command_repeats_silently_but_a_new_tail_still_asks() {
        let mut rules = PermissionRules::default();
        let approved = bash(r#"echo "" | python3 script.py"#);
        rules.remember(&approved);
        assert!(
            rules.allows(&approved),
            "the identical command never re-asks"
        );
        assert!(rules.allows(&bash("python3 script.py")));
        // 规则是 `python3 *`，所以别的脚本也覆盖——星号正是为此。
        assert!(rules.allows(&bash("python3 other.py -v")));
        // 每一段都要在白名单里；夹带的尾巴不算。
        assert!(!rules.allows(&bash("python3 script.py; rm -rf /")));
        // 批准的前缀没提到的重定向不算。
        assert!(!rules.allows(&bash("python3 script.py > /etc/passwd")));
        // 借批准的程序提权的包装器也不算。
        assert!(!rules.allows(&bash("sudo python3 script.py")));
    }

    #[test]
    fn an_exact_rule_matches_only_the_byte_identical_command() {
        let mut rules = PermissionRules::default();
        rules.remember(&bash("cat a > b"));
        assert!(rules.exact.contains("cat a > b"));
        assert!(rules.allows(&bash("cat a > b")));
        assert!(!rules.allows(&bash("cat a > c")));
        assert!(
            !rules.allows(&bash("cat a")),
            "an exact rule never doubles as a prefix"
        );
    }

    #[test]
    fn the_default_covers_file_changes_and_no_command() {
        // 默认 auto 直接放行文件改动；命令永远是分类器逐次的事，
        // 没有内置安全清单，所以 `allows` 对每条命令都说否。
        let rules = PermissionRules::default();
        for kind in [PermissionKind::Write, PermissionKind::Edit] {
            assert!(rules.allows(&req(kind, "a.py")));
        }
        for command in ["ls", "cat README.md", "rm -rf /"] {
            assert!(
                !rules.allows(&bash(command)),
                "there is no built-in safe list: {command}"
            );
        }
        // manual 什么都不放行。
        let manual = PermissionRules {
            mode: PermissionMode::Manual,
            ..PermissionRules::default()
        };
        for kind in [PermissionKind::Write, PermissionKind::Edit] {
            assert!(!manual.allows(&req(kind, "a.py")));
        }
    }

    // --- 门 ---

    #[test]
    fn ids_are_unique_per_gate() {
        let gate = PermissionGate::new();
        let first = gate.next_id();
        let second = gate.next_id();
        assert_ne!(first, second);
        assert!(first.starts_with("perm_"), "got {first}");
    }

    #[test]
    fn a_waiting_thread_wakes_with_the_posted_decision() {
        let door = PermissionGate::new();
        let token = door.next_id();
        let blocked = {
            let door = door.clone();
            let token = token.clone();
            std::thread::spawn(move || door.wait(&token, &|| false))
        };
        // 先让等待线程睡下，再由“事件循环”投递决定。
        std::thread::sleep(Duration::from_millis(30));
        door.resolve(&token, PermissionDecision::ApproveAlways);
        assert_eq!(
            blocked.join().unwrap(),
            Some(PermissionDecision::ApproveAlways)
        );
    }

    #[test]
    fn a_cancelled_wait_gives_up_instead_of_wedging_the_thread() {
        let gate = PermissionGate::new();
        let id = gate.next_id();
        let cancelled = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let waiter = {
            let gate = gate.clone();
            let id = id.clone();
            let flag = cancelled.clone();
            std::thread::spawn(move || gate.wait(&id, &|| flag.load(Ordering::Relaxed)))
        };
        std::thread::sleep(Duration::from_millis(30));
        cancelled.store(true, Ordering::Relaxed);
        assert_eq!(waiter.join().unwrap(), None, "the wait must not deadlock");
    }

    #[test]
    fn a_decision_posted_before_the_wait_is_picked_up_immediately() {
        // 事件循环可能抢在工具线程阻塞之前作答（已记住的范围、快速按键），
        // 因此决定板得先把决定保存下来。
        let door = PermissionGate::new();
        let token = door.next_id();
        door.resolve(&token, PermissionDecision::Approve);
        assert_eq!(
            door.wait(&token, &|| true),
            Some(PermissionDecision::Approve)
        );
    }

    #[test]
    fn each_decision_is_taken_by_exactly_one_waiter() {
        let door = PermissionGate::new();
        let token = door.next_id();
        door.resolve(&token, PermissionDecision::Approve);
        assert!(door.wait(&token, &|| false).is_some());
        assert_eq!(
            door.wait(&token, &|| true),
            None,
            "the first waiter already took it"
        );
    }

    #[test]
    fn clearing_drops_unclaimed_decisions() {
        let door = PermissionGate::new();
        let token = door.next_id();
        door.resolve(&token, PermissionDecision::Approve);
        door.clear();
        assert_eq!(door.wait(&token, &|| true), None);
    }

    #[test]
    fn a_prompt_runs_what_its_thread_registered_once_it_is_shown() {
        // 循环把提示画到屏幕上时标记上屏——也就是 `Notification` hook 的
        // 时刻——发问线程登记的任务此时运行，且只运行一次。
        let gate = PermissionGate::new();
        let id = gate.next_id();
        let runs = Arc::new(AtomicUsize::new(0));
        gate.on_shown(&id, ticks(&runs));
        assert_eq!(runs.load(Ordering::SeqCst), 0, "raised is not yet shown");
        gate.mark_shown(&id);
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        gate.mark_shown(&id);
        assert_eq!(runs.load(Ordering::SeqCst), 1, "a prompt is shown once");
    }

    #[test]
    fn a_prompt_decided_before_it_shows_never_runs_its_job() {
        // 排在别的提示之后，随后被新规则覆盖、随代理撤回或取消：没人
        // 被问过，所以等待上屏的任务永不运行，哪怕过期的标记迟到。
        let gate = PermissionGate::new();
        let id = gate.next_id();
        let runs = Arc::new(AtomicUsize::new(0));
        gate.on_shown(&id, ticks(&runs));
        gate.forget_shown(&id);
        gate.mark_shown(&id);
        assert_eq!(runs.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn marking_a_prompt_nobody_waits_on_is_harmless() {
        let gate = PermissionGate::new();
        let other = gate.next_id();
        let runs = Arc::new(AtomicUsize::new(0));
        gate.on_shown(&other, ticks(&runs));
        gate.mark_shown("perm_unknown");
        gate.forget_shown("perm_unknown");
        assert_eq!(
            runs.load(Ordering::SeqCst),
            0,
            "another prompt's job stays put"
        );
        gate.mark_shown(&other);
        assert_eq!(runs.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn remembering_through_the_gate_is_shared_by_every_clone() {
        let gate = PermissionGate::new();
        let request = bash("cargo test");
        assert!(!gate.allows(&request));
        gate.clone().remember(&request);
        assert!(
            gate.allows(&request),
            "the rules live behind the shared Arc"
        );
        assert!(gate.rules().prefixes.contains("cargo test"));
    }

    #[test]
    fn the_gates_mode_is_shared_and_gates_file_changes() {
        let gate = gate_at(PermissionMode::Manual);
        let edit = edit_of("a.py");
        assert!(!gate.allows(&edit));
        gate.clone().set_mode(PermissionMode::Edit);
        assert_eq!(gate.mode(), PermissionMode::Edit);
        assert!(gate.allows(&edit), "edit mode approves file changes");
        assert!(!gate.allows(&bash("ls")));
        gate.set_mode(PermissionMode::Manual);
        assert!(!gate.allows(&edit), "manual asks again");
    }

    #[test]
    fn seeded_commands_land_in_the_right_allowlist() {
        let gate = PermissionGate::new();
        gate.seed_commands(
            ["python3".to_string(), "git status".to_string()],
            ["cat a > b".to_string()],
        );
        assert!(gate.allows(&bash("python3 x.py")));
        assert!(gate.allows(&bash("git status --short")));
        assert!(gate.allows(&bash("cat a > b")));
        assert!(!gate.allows(&bash("git push")));
    }

    // --- 权限文件（`~/.zeroth/permissions.json`） ---

    #[test]
    fn the_permissions_file_parses_the_documented_shape() {
        let file = PermissionsFile::parse(
            r#"{
              "projects": {
                "/var/work/demo": {
                  "mode": "edit",
                  "allow_commands": ["git status *", "cat a > b", "python3 *"]
                }
              }
            }"#,
        );
        let entry = file.project("/var/work/demo").expect("the entry");
        assert_eq!(entry.saved_mode(), PermissionMode::Edit);
        let (prefixes, exact) = entry.command_sets();
        assert!(prefixes.contains("python3"), "a `… *` row is a prefix rule");
        assert!(prefixes.contains("git status"));
        assert!(
            exact.contains("cat a > b"),
            "no star means an exact command"
        );
        assert!(file.project("/elsewhere").is_none());
    }

    #[test]
    fn the_permissions_file_round_trips_the_live_rules() {
        let mut rules = PermissionRules::default();
        rules.remember(&bash("python3 x.py"));
        rules.remember(&bash("cat a > b"));
        let mut saved = PermissionsFile::default();
        saved.record_commands("/proj", &rules);
        saved.record_mode("/proj", PermissionMode::Edit);
        let reloaded = PermissionsFile::parse(&saved.to_json());
        let entry = reloaded.project("/proj").expect("the entry");
        assert_eq!(PermissionMode::Edit, entry.saved_mode());
        assert_eq!((rules.prefixes, rules.exact), entry.command_sets());
    }

    #[test]
    fn a_command_rule_is_saved_without_touching_the_mode() {
        // 实时规则带着本次启动的模式（可能是环境 seed），存规则只搬白名单，
        // 不写模式：seed 永远不进文件。
        let mut file = PermissionsFile::parse(
            r#"{"projects":{"/proj":{"allow_commands":["ls *"],"mode":"edit"}}}"#,
        );
        let mut rules = PermissionRules {
            mode: PermissionMode::Manual,
            ..PermissionRules::default()
        };
        rules.prefixes.insert(String::from("ls"));
        rules.remember(&bash("cargo test"));
        file.record_commands("/proj", &rules);
        let entry = file.project("/proj").expect("the entry");
        assert_eq!(
            entry.saved_mode(),
            PermissionMode::Edit,
            "the saved mode stands"
        );
        assert_eq!(entry.allow_commands, ["cargo test *", "ls *"]);
        // 还没有条目的项目得到一条、不带模式。
        file.record_commands("/fresh", &rules);
        let fresh = file.project("/fresh").expect("a new entry");
        assert_eq!(None, fresh.mode, "a new entry stores no mode");
    }

    #[test]
    fn a_mode_is_saved_without_touching_the_allowlist() {
        let mut file = PermissionsFile::parse(
            r#"{"projects":{"/proj":{"allow_commands":["ls *"],"mode":"edit"}}}"#,
        );
        file.record_mode("/proj", PermissionMode::Manual);
        let entry = file.project("/proj").expect("the entry");
        assert_eq!(Some("manual"), entry.mode.as_deref(), "written as a label");
        assert_eq!(vec!["ls *".to_owned()], entry.allow_commands);
        // 回到默认值又把键去掉。
        file.record_mode("/proj", PermissionMode::Auto);
        let entry = file.project("/proj").expect("the entry");
        assert_eq!(entry.mode, None);
        assert_eq!(entry.allow_commands, ["ls *"]);
        // 新项目得到自己的条目。
        file.record_mode("/fresh", PermissionMode::Master);
        let fresh = file.project("/fresh").expect("a new entry");
        assert!(fresh.allow_commands.is_empty(), "no rules yet");
        assert_eq!(PermissionMode::Master, fresh.saved_mode());
    }

    #[test]
    fn recording_a_project_leaves_the_others_alone() {
        // 两个目录的两个实例共用一个文件，一边的保存不能覆盖另一边
        //（读—改—写）。
        let mut file = PermissionsFile::parse(
            r#"{"projects":{"/other":{"allow_commands":["ls *"],"mode":"edit"}}}"#,
        );
        file.record_commands("/mine", &PermissionRules::default());
        file.record_mode("/mine", PermissionMode::Manual);
        let reread = PermissionsFile::parse(&file.to_json());
        let other = reread.project("/other").expect("the other project");
        assert!(
            other.command_sets().0.contains("ls"),
            "its allowlist survived"
        );
        assert_eq!(PermissionMode::Edit, other.saved_mode());
        assert!(reread.project("/mine").is_some(), "and mine was added");
    }

    #[test]
    fn a_garbage_or_absent_permissions_file_is_the_empty_default() {
        assert_eq!(PermissionsFile::parse(""), PermissionsFile::default());
        assert_eq!(
            PermissionsFile::parse("not json"),
            PermissionsFile::default()
        );
        // 无规则、无模式的条目依然有效且安静。
        let entry = ProjectPermissions::default();
        assert_eq!(entry.command_sets(), (BTreeSet::new(), BTreeSet::new()));
    }

    // --- 会话从哪里起步 ---

    #[test]
    fn the_env_seed_reads_any_mode_name_and_degrades_to_manual() {
        // `ZEROTH_PERMISSION_MODE`：未设置或空白不播种。
        for unset in [None, Some(""), Some("  ")] {
            assert_eq!(mode_by_env(unset), None);
        }
        // 模式名不分大小写都认。
        let seeded = [
            ("manual", PermissionMode::Manual),
            (" Edit ", PermissionMode::Edit),
            ("AUTO", PermissionMode::Auto),
            ("master", PermissionMode::Master),
        ];
        for (raw, mode) in seeded {
            assert_eq!(mode_by_env(Some(raw)), Some(mode), "{raw:?}");
        }
        // 其余输入只会问得更多。
        assert_eq!(mode_by_env(Some("bypass")), Some(PermissionMode::Manual));
    }

    #[test]
    fn a_session_starts_on_the_seed_then_the_saved_mode_then_auto() {
        let file = PermissionsFile::parse(
            r#"{"projects":{"/saved":{"mode":"edit"},"/rules":{"allow_commands":["ls *"]}}}"#,
        );
        let start = |dir: &str, seed| file.starting_mode(dir, seed);
        assert_eq!(PermissionMode::Auto, start("/new", None));
        assert_eq!(PermissionMode::Auto, start("/rules", None));
        assert_eq!(PermissionMode::Edit, start("/saved", None));
        // 环境 seed 压过项目保存的值。
        assert_eq!(
            PermissionMode::Manual,
            start("/saved", Some(PermissionMode::Manual))
        );
        assert_eq!(
            PermissionMode::Master,
            start("/new", Some(PermissionMode::Master))
        );
    }

    #[test]
    fn an_absent_mode_is_the_default_and_an_unreadable_one_manual() {
        // 没有键就是默认值；迁移前的条目省略的正是 manual，因此也这样读。
        let old = PermissionsFile::parse(r#"{"projects":{"/proj":{"allow_commands":["ls *"]}}}"#);
        let entry = old.project("/proj").expect("the entry");
        assert_eq!(entry.saved_mode(), PermissionMode::Auto);
        // 读不懂的标签只让人多被问几次。
        for label in ["", "turbo", "Auto"] {
            let entry = ProjectPermissions {
                mode: Some(String::from(label)),
                ..ProjectPermissions::default()
            };
            assert_eq!(PermissionMode::Manual, entry.saved_mode(), "{label:?}");
        }
    }

    // --- 交互会话输入 ---

    /// 往会话 `id` 键入输入，该会话正在运行 `command`。
    fn session_input(id: &str, command: &str) -> PermissionRequest {
        PermissionRequest {
            body: "print(1)⏎".to_string(),
            detail: Some(command.to_string()),
            ..req(PermissionKind::Session, id)
        }
    }

    #[test]
    fn session_input_asks_in_its_own_words() {
        let request = session_input("b7x2k9m1q", "python3");
        assert_eq!(title(PermissionKind::Session), "Session input");
        assert_eq!(question(&request), "Do you want to send this input?");
        assert_eq!(
            options(&request, Some("~/proj")),
            [
                "Yes".to_string(),
                "Yes, and don't ask again for this session".to_string(),
                "No".to_string(),
            ]
        );
        assert_eq!(denied_display(&request, None), "User rejected input");
        assert!(!hints(&request).iter().any(|(key, _)| *key == "ctrl+e"));
    }

    #[test]
    fn session_input_is_covered_by_the_rule_its_command_runs_under() {
        // 往 `python3` 里键入正是 `python3 *` 允许的事——REPL 就是
        // 规则所信任的程序。
        let mut rules = PermissionRules {
            mode: PermissionMode::Manual,
            ..PermissionRules::default()
        };
        let request = session_input("b1", "python3");
        assert!(!rules.allows(&request), "manual asks");
        rules.mode = PermissionMode::Edit;
        assert!(!rules.allows(&request), "edit mode is about file changes");
        rules.mode = PermissionMode::Auto;
        assert!(!rules.allows(&request), "auto classifies it per call");
        rules.mode = PermissionMode::Master;
        assert!(rules.allows(&request));
        rules.mode = PermissionMode::Manual;
        rules.prefixes.insert("python3".to_string());
        assert!(rules.allows(&request));
        assert!(
            !rules.allows(&session_input("b2", "node")),
            "another program still asks"
        );
        assert!(
            !rules.allows(&PermissionRequest {
                detail: None,
                ..session_input("b3", "python3")
            }),
            "a session whose command is unknown asks"
        );
    }

    #[test]
    fn dont_ask_again_holds_for_that_session_alone_and_is_never_saved() {
        let gate = PermissionGate::new();
        let request = session_input("b1", "python3");
        assert!(!gate.allows(&request));
        gate.remember(&request);
        assert!(gate.allows(&request));
        assert!(
            gate.allows(&PermissionRequest {
                body: "<Down><Enter>".to_string(),
                ..request.clone()
            }),
            "any later input into it"
        );
        assert!(
            !gate.allows(&session_input("b2", "python3")),
            "a new session asks again"
        );
        assert_eq!(
            gate.rules(),
            PermissionRules::default(),
            "a session id is not a rule: nothing reaches permissions.json"
        );
    }

    /// 随 `i18n` 迁到 `zeroth-state` 时从那边的测试搬来：文案归 `i18n`，
    /// 类型仍归本模块。
    #[test]
    fn a_permission_mode_displays_in_the_active_language_but_persists_its_canonical_one() {
        use zeroth_state::i18n::{Lang, with_lang};
        assert_eq!(
            with_lang(Lang::Zh, || PermissionMode::Auto.display_label()),
            "自动"
        );
        assert_eq!(PermissionMode::Auto.label(), "auto");
        assert_eq!(PermissionMode::parse("auto"), Some(PermissionMode::Auto));
    }
}
