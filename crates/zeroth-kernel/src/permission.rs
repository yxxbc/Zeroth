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

/// 离线启发式分类器视为安全的程序前缀——只读检查（Claude Code 只读白名单里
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
        if self.mode == PermissionMode::Master {
            return true;
        }
        match request.kind {
            PermissionKind::Write | PermissionKind::Edit => self.mode != PermissionMode::Manual,
            PermissionKind::Bash => self.allows_command(&request.target),
            // 会话输入由它那条命令所适用的规则覆盖——`python3 *` 信任 python3 的
            // 任意参数，REPL 自然也算——除此之外不覆盖：按会话的“别再问”存在门上，
            // 不在持久化规则里（docs/tools/interactive-shell.md）。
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
            PermissionKind::Write | PermissionKind::Edit => self.mode = PermissionMode::Edit,
            PermissionKind::Bash => match command_scope(&request.target) {
                CommandScope::Prefixes { keys, .. } => self.prefixes.extend(keys),
                CommandScope::Exact(command) => {
                    self.exact.insert(command);
                }
            },
            // 不是规则：会话的授权随会话结束，所以门把它留在内存里
            // （[`PermissionGate::remember`]），什么也不会写进 `permissions.json`。
            PermissionKind::Session => {}
        }
    }
}

/// 持久化的**前缀**规则所带的标记（`"python3 *"`）；没有它的条目是精确命令。
/// 精确规则只为前缀概括不了的命令存在（重定向、替换、包装器、赋值），而
/// [`command_scope`] 从不会把它们归约成两 token 的 ` *` 尾巴——所以这个标记不会
/// 被误当成有意义的正文。
const PREFIX_RULE_SUFFIX: &str = " *";

/// 持久化的权限——`~/.zeroth/permissions.json`——按**项目目录**分键，让“别再问”
/// 和 [`PermissionMode`] 跟着授权时的项目走，和 Claude Code 的按项目设置一致：
///
/// ```json
/// {
///   "projects": {
///     "/home/user/project": {
///       "allow_commands": ["python3 *", "git status *"],
///       "mode": "edit"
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
        for entry in &self.allow_commands {
            match entry.strip_suffix(PREFIX_RULE_SUFFIX) {
                Some(prefix) if !prefix.is_empty() => {
                    prefixes.insert(prefix.to_string());
                }
                _ => {
                    exact.insert(entry.clone());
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
        self.projects
            .entry(dir.to_string())
            .or_default()
            .allow_commands = ProjectPermissions::command_rows(rules);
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
        f.debug_set().entries(self.0.keys()).finish()
    }
}

/// 权限握手：工具线程提问、阻塞，被事件循环的决定唤醒。可克隆——每个克隆共享同一
/// 套规则和同一块决定板。见 `docs/state/permissions.md`。
#[derive(Debug, Clone, Default)]
pub struct PermissionGate {
    inner: Arc<Mutex<GateInner>>,
    posted: Arc<Condvar>,
    next: Arc<AtomicU64>,
}

impl PermissionGate {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 一个新的请求 id，在本门内唯一。
    #[must_use]
    pub fn next_id(&self) -> String {
        format!("perm_{}", self.next.fetch_add(1, Ordering::Relaxed))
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
        if request.kind == PermissionKind::Session {
            inner.sessions.insert(request.target.clone());
        } else {
            inner.rules.remember(request);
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
        inner.rules.prefixes.extend(prefixes);
        inner.rules.exact.extend(exact);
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
            let (next, _) = self
                .posted
                .wait_timeout(guard, WAIT_POLL)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard = next;
        }
    }

    /// 等 `id` 的提示上屏（[`mark_shown`]）后执行 `job`——若请求先结束
    /// （[`forget_shown`]）则永不执行：一个排在别的提示之后、随后又被新规则覆盖、
    /// 随其代理撤回或取消的提示，从未真正问过任何人。请在请求发出**之前**注册，
    /// 循环才不会没看见就打开它。
    ///
    /// [`mark_shown`]: Self::mark_shown
    /// [`forget_shown`]: Self::forget_shown
    pub fn on_shown(&self, id: &str, job: OnShown) {
        self.lock().on_shown.0.insert(id.to_string(), job);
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
        if inner.unattended {
            inner.refused.push(refusal());
        }
        inner.unattended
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
    use super::*;

    fn request(kind: PermissionKind, target: &str) -> PermissionRequest {
        PermissionRequest {
            call_id: None,
            id: "perm_0".to_string(),
            kind,
            target: target.to_string(),
            body: String::new(),
            detail: None,
            agent: None,
            agent_id: None,
        }
    }

    // --- 无人值守的门：无头运行（docs/cli/headless.md） ---

    /// 模型以调用 `id` 发起、目标是 `target` 的一次拒绝。
    fn refusal(kind: PermissionKind, target: &str, id: &str) -> UnattendedRefusal {
        UnattendedRefusal {
            request: request(kind, target),
            tool_name: "bash".to_string(),
            tool_use_id: id.to_string(),
            tool_input: format!(r#"{{"command":"{target}"}}"#),
        }
    }

    #[test]
    fn an_attended_gate_refuses_nothing_and_builds_no_record() {
        let gate = PermissionGate::new();
        let mut built = false;
        assert!(!gate.refuses_unattended(|| {
            built = true;
            refusal(PermissionKind::Bash, "rm -rf build", "call_1")
        }));
        assert!(!built, "an attended gate keeps nothing, so builds nothing");
        assert!(gate.take_unattended_refusals().is_empty());
    }

    #[test]
    fn an_unattended_gate_refuses_and_keeps_every_refusal_in_order() {
        let gate = PermissionGate::new();
        gate.set_unattended();
        let first = refusal(PermissionKind::Bash, "rm -rf build", "call_1");
        let second = refusal(PermissionKind::Write, "/home/u/proj/a.rs", "call_2");
        assert!(gate.refuses_unattended(|| first.clone()));
        // 每个克隆共享同一道门——子代理的线程同样会被拒绝。
        assert!(gate.clone().refuses_unattended(|| second.clone()));
        assert_eq!(gate.take_unattended_refusals(), vec![first, second]);
        assert!(gate.take_unattended_refusals().is_empty(), "taken once");
    }

    #[test]
    fn a_failed_safety_check_tells_the_model_to_retry_once_then_stop() {
        assert_eq!(
            CHECK_FAILED_DISPLAY,
            "Not run: the safety check failed (headless run)"
        );
        for needle in [
            "not executed",
            "failed with an error",
            "not a denial",
            "nobody else can approve",
            "retry this exact call once",
            "do not retry it",
        ] {
            assert!(
                CHECK_FAILED_RESULT.contains(needle),
                "{needle}: {CHECK_FAILED_RESULT}"
            );
        }
        assert_eq!(
            CHECK_FAILED_AGAIN_DISPLAY,
            "Not run: the safety check failed again (headless run)"
        );
        for needle in [
            "not executed",
            "failed again",
            "nobody else can approve",
            "Do not retry it",
        ] {
            assert!(
                CHECK_FAILED_AGAIN_RESULT.contains(needle),
                "{needle}: {CHECK_FAILED_AGAIN_RESULT}"
            );
        }
        // 第二次作答不再邀请重试。
        assert!(!CHECK_FAILED_AGAIN_RESULT.contains("once"));
    }

    #[test]
    fn a_failed_safety_check_invites_one_retry_per_call() {
        let gate = PermissionGate::new();
        gate.set_unattended();
        let make = request(PermissionKind::Bash, "make");
        assert!(
            gate.first_check_failure(&make),
            "the first failure invites one"
        );
        assert!(!gate.first_check_failure(&make), "a repeat does not");
        assert!(!gate.first_check_failure(&make));
        // 另一次调用有自己的重试机会。
        assert!(gate.first_check_failure(&request(PermissionKind::Bash, "make test")));
    }

    #[test]
    fn an_unattended_refusal_tells_the_model_nobody_can_approve_it() {
        assert_eq!(UNATTENDED_DISPLAY, "Not run: needs approval (headless run)");
        for needle in [
            "non-interactive",
            "not executed",
            "Do not retry",
            "--permission-mode",
        ] {
            assert!(
                UNATTENDED_RESULT.contains(needle),
                "{needle}: {UNATTENDED_RESULT}"
            );
        }
    }

    #[test]
    fn auto_and_edit_do_not_write_outside_the_workspace() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let gate = PermissionGate::new();
        gate.set_workspace(Some(root.clone()));
        gate.lock().rules.mode = PermissionMode::Auto;
        assert!(
            gate.allows(&request(
                PermissionKind::Write,
                root.join("src/main.rs").to_str().unwrap()
            )),
            "a write inside the workspace keeps auto's fast path"
        );
        assert!(
            !gate.allows(&request(
                PermissionKind::Write,
                outside.path().join("evil.txt").to_str().unwrap()
            )),
            "a write outside the workspace must ask"
        );
        // 出现 `..` 一律拒绝，不做词法解析：模型
        // 并不需要它，保守的答案就是发问。
        let escape = format!("{}/../escape.txt", root.display());
        assert!(!gate.allows(&request(PermissionKind::Write, &escape)));
        // 工作区内指向外面的符号链接会被
        // 规范化检查跟住，无法把写入偷渡到用户家目录。
        let link = root.join("link");
        std::os::unix::fs::symlink(outside.path(), &link).unwrap();
        assert!(!gate.allows(&request(
            PermissionKind::Write,
            link.join("x.txt").to_str().unwrap()
        )));
        // 逃逸符号链接之下尚不存在的嵌套子目录，
        // 也要靠规范化最近的已存在祖先抓住。
        assert!(
            !gate.allows(&request(
                PermissionKind::Write,
                link.join("nested/x.txt").to_str().unwrap()
            )),
            "nested non-existent directory under escaping symlink must ask"
        );
        // `edit` 模式的“总是编辑”针对项目，不针对家目录。
        gate.lock().rules.mode = PermissionMode::Edit;
        assert!(!gate.allows(&request(
            PermissionKind::Write,
            outside.path().join("still.txt").to_str().unwrap()
        )));
        // Master 是显式的“一切皆可”姿态。
        gate.lock().rules.mode = PermissionMode::Master;
        assert!(gate.allows(&request(
            PermissionKind::Write,
            outside.path().join("master.txt").to_str().unwrap()
        )));
    }

    #[test]
    fn nested_new_dir_under_symlinked_root_stays_inside_workspace() {
        let tmp = tempfile::tempdir().unwrap();
        let real_ws = tmp.path().canonicalize().unwrap().join("real_ws");
        std::fs::create_dir_all(&real_ws).unwrap();
        let ws_alias = tmp.path().join("ws_alias");
        std::os::unix::fs::symlink(&real_ws, &ws_alias).unwrap();

        let gate = PermissionGate::new();
        gate.set_workspace(Some(ws_alias.clone()));
        gate.lock().rules.mode = PermissionMode::Auto;

        assert!(
            gate.allows(&request(
                PermissionKind::Write,
                ws_alias.join("new_dir/sub/file.txt").to_str().unwrap()
            )),
            "nested new directories inside a symlinked workspace root (like /var on macOS) stay inside"
        );
    }

    // --- 提示文本 ---

    #[test]
    fn each_kind_has_its_own_title_and_question() {
        assert_eq!(title(PermissionKind::Write), "Create file");
        assert_eq!(title(PermissionKind::Edit), "Edit file");
        assert_eq!(title(PermissionKind::Bash), "Bash command");
        assert_eq!(
            question(&request(PermissionKind::Write, "src/hello.py")),
            "Do you want to create hello.py?"
        );
        assert_eq!(
            question(&request(PermissionKind::Edit, "src/script.py")),
            "Do you want to make this edit to script.py?"
        );
        assert_eq!(
            question(&request(PermissionKind::Bash, "ls -la")),
            "Do you want to proceed?"
        );
    }

    #[test]
    fn the_second_option_names_what_it_remembers() {
        // 编辑选项带着自己的快捷键——Shift+Tab，模式切换——
        // 选中它就等于切到 edit 模式（docs/state/permissions.md）。
        let edits = options(&request(PermissionKind::Write, "hello.py"), None);
        assert_eq!(edits[0], "Yes");
        assert_eq!(
            edits[1],
            "Yes, allow all edits during this session (shift+tab)"
        );
        assert_eq!(edits[2], "No");
        // 命令提示写明它将保存的规则——最后一段的程序名，
        // 加 `*` 表示“任意参数”，也就是 Claude Code 的 `prefix:*`——
        // 没有 `(a)` 快捷键（只有 2/↑↓+Enter 能选中它）。
        let bash = options(
            &request(PermissionKind::Bash, r#"echo "" | python3 script.py"#),
            None,
        );
        assert_eq!(bash[1], "Yes, and don't ask again for: python3 *");
        // 仅精确匹配的范围（这里是重定向）展示整条命令，不带星号——
        // 比这条逐字节相同的命令更宽的东西一概不存。
        let exact = options(
            &request(PermissionKind::Bash, "python3 x.py > out.txt"),
            None,
        );
        assert_eq!(
            exact[1],
            "Yes, and don't ask again for: python3 x.py > out.txt"
        );
    }

    #[test]
    fn only_a_command_prompt_offers_ctrl_e() {
        assert_eq!(
            hints(&request(PermissionKind::Bash, "ls"))
                .iter()
                .map(|(k, _)| *k)
                .collect::<Vec<_>>(),
            vec!["Esc", "Tab", "ctrl+e"]
        );
        assert_eq!(
            hints(&request(PermissionKind::Edit, "a.py"))
                .iter()
                .map(|(k, _)| *k)
                .collect::<Vec<_>>(),
            vec!["Esc", "Tab"]
        );
    }

    #[test]
    fn a_rejection_shows_a_short_cell_and_tells_the_model_to_stop() {
        assert_eq!(
            denied_display(&request(PermissionKind::Write, "src/hello.py"), None),
            "User rejected write to hello.py"
        );
        assert_eq!(
            denied_display(&request(PermissionKind::Bash, "rm -rf /"), None),
            "User rejected command"
        );
        let plain = denial_result(None);
        assert!(plain.contains("doesn't want to proceed"), "got {plain}");
        assert!(!plain.contains("instructions instead"), "got {plain}");
        let amended = denial_result(Some("just print it instead"));
        assert!(
            amended.ends_with("instructions instead: just print it instead"),
            "got {amended}"
        );
        // 只有空白的反馈等于没有反馈。
        assert_eq!(denial_result(Some("   ")), plain);
    }

    #[test]
    fn an_amended_rejection_records_the_typed_instructions_on_the_cell_too() {
        // Tab 的反馈是用户所打内容的唯一痕迹——不写进单元格，
        // 转录就只会说调用被拒绝，
        // 对原因只字不提。它作为第二行跟在拒绝标题之下。
        let display = denied_display(
            &request(PermissionKind::Write, "src/hello.py"),
            Some("just print it instead"),
        );
        assert_eq!(
            display,
            "User rejected write to hello.py\nInstructions: just print it instead"
        );
        // 只有空白的反馈等于没有反馈——保留朴素的一行。
        assert_eq!(
            denied_display(&request(PermissionKind::Bash, "rm -rf /"), Some("  ")),
            "User rejected command"
        );
    }

    #[test]
    fn ctrl_e_asks_the_model_to_explain_the_exact_command() {
        let result = explain_result(&request(PermissionKind::Bash, "python3 script.py"));
        assert!(result.contains("Do NOT run it yet"), "got {result}");
        assert!(result.contains("`python3 script.py`"), "got {result}");
    }

    // --- 命令范围 ---

    #[test]
    fn a_command_splits_into_segments_around_operators_but_not_inside_quotes() {
        assert_eq!(
            command_segments(r#"echo "a | b" && ls -la; pwd"#),
            vec![r#"echo "a | b""#, "ls -la", "pwd"]
        );
        assert_eq!(command_segments("  "), Vec::<String>::new());
    }

    #[test]
    fn a_segment_reduces_to_its_program_word() {
        // 文件参数只是参数，不属于规则——批准
        // `python3 script.py` 会给出 `python3 *`，即 Claude Code 的 `python3:*`
        // （旧前缀保留了脚本名，于是每个新文件都要再问一次）。
        assert_eq!(segment_prefix("python3 script.py"), Some("python3".into()));
        assert_eq!(segment_prefix("mkdir foo"), Some("mkdir".into()));
        assert_eq!(segment_prefix("ls -la"), Some("ls".into()));
        assert_eq!(segment_prefix("pwd"), Some("pwd".into()));
        assert_eq!(
            segment_prefix("./deploy.sh prod"),
            Some("./deploy.sh".into())
        );
        assert_eq!(segment_prefix(""), None);
    }

    #[test]
    fn a_subcommand_tool_keeps_its_verb_in_the_prefix() {
        // `git *` 会覆盖 `git push --force`；精选的子命令工具
        // 保留动词，规则才和动作一样窄。
        assert_eq!(
            segment_prefix("git status --short"),
            Some("git status".into())
        );
        assert_eq!(segment_prefix("cargo test"), Some("cargo test".into()));
        assert_eq!(segment_prefix("npm run build"), Some("npm run".into()));
        // ……但仅当第二个 token 读起来像动词：那里若是标志或路径，
        // 就只是参数，规则退回程序本身。
        assert_eq!(segment_prefix("git -C /tmp status"), Some("git".into()));
        assert_eq!(segment_prefix("go ./cmd/serve"), Some("go".into()));
    }

    #[test]
    fn an_env_assignment_or_command_wrapper_degrades_to_the_exact_command() {
        // `FOO=1 …` 能改变程序的行为（PATH=…），而包装器的
        // “参数”本身就是命令（`sudo rm`、`sh -c '…'`）：
        // 像 `sudo` 这样的前缀会把它能携带的一切都加入白名单。
        // 不存在诚实的前缀，所以只有逐字节相同的命令才匹配。
        assert_eq!(segment_prefix("FOO=1 python3 x.py"), None);
        assert_eq!(segment_prefix("sudo apt install x"), None);
        assert_eq!(segment_prefix("sh -c 'rm -rf /'"), None);
        assert_eq!(segment_prefix("xargs rm"), None);
        assert_eq!(
            command_scope("FOO=1 ls"),
            CommandScope::Exact("FOO=1 ls".to_string())
        );
        assert_eq!(
            command_scope("ls && sudo rm x"),
            CommandScope::Exact("ls && sudo rm x".to_string()),
            "one unsummarizable segment degrades the whole command"
        );
    }

    #[test]
    fn the_scope_keeps_every_segments_prefix_but_labels_the_last() {
        let scope = command_scope(r#"echo "" | python3 script.py"#);
        assert_eq!(scope.label(), "python3");
        assert_eq!(
            scope.keys(),
            vec!["echo".to_string(), "python3".to_string()],
            "every segment is remembered, so the identical command never re-asks"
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
            "an exact rule promises nothing broader, so no star"
        );
    }

    #[test]
    fn a_redirect_degrades_the_scope_to_the_exact_command() {
        // 前缀会丢掉要紧的部分，所以干脆不做概括。
        let scope = command_scope("python3 script.py > /etc/passwd");
        assert_eq!(
            scope,
            CommandScope::Exact("python3 script.py > /etc/passwd".to_string())
        );
        assert_eq!(scope.label(), "python3 script.py > /etc/passwd");
        assert!(matches!(
            command_scope("echo `whoami`"),
            CommandScope::Exact(_)
        ));
        assert!(matches!(
            command_scope("echo $(whoami)"),
            CommandScope::Exact(_)
        ));
    }

    #[test]
    fn quoted_redirect_characters_are_literal_not_redirects() {
        // 引号内的 `>` 不重定向——旧的裸 `contains('>')`
        // 毫无理由地把 `echo "a > b"` 降级成精确匹配。但
        // 替换在双引号里仍然生效（`"$(whoami)"` 会执行），
        // 所以只有单引号能拆除它们。
        assert!(matches!(
            command_scope(r#"echo "a > b""#),
            CommandScope::Prefixes { .. }
        ));
        assert!(matches!(
            command_scope("echo '$(whoami)'"),
            CommandScope::Prefixes { .. }
        ));
        assert!(matches!(
            command_scope(r#"echo "$(whoami)""#),
            CommandScope::Exact(_)
        ));
        assert!(matches!(
            command_scope(r#"echo "`whoami`""#),
            CommandScope::Exact(_)
        ));
    }

    #[test]
    fn a_command_splits_where_bash_splits_it() {
        // 转义的引号是字面字符，开启一个词的 `#`
        // 注释掉该行余下内容，而 `$'…'` 接受反斜杠
        // 转义：每一种情形里，`rm -rf ~` 都是独立的一条命令。
        assert_eq!(
            command_segments(r#"echo \"; rm -rf ~; echo \""#),
            vec![r#"echo \""#, "rm -rf ~", r#"echo \""#]
        );
        assert_eq!(
            command_segments("echo #'\nrm -rf ~\n#'"),
            vec!["echo", "rm -rf ~"]
        );
        assert_eq!(
            command_segments(r"echo $'\'' ; rm -rf ~ ; echo '\'"),
            vec![r"echo $'\''", "rm -rf ~", r"echo '\'"]
        );
        // 续行符整体删除，所以它后面的 `#` 仍能
        // 开启一个词。
        assert_eq!(
            command_segments("ls \\\n#'\nrm -rf ~\n#'"),
            vec!["ls \\", "rm -rf ~"]
        );
        // ……别处则不然：词内部的 `#`、转义的 `;`，以及
        // 双引号里转义的引号，全都是字面。
        assert_eq!(command_segments("echo a#b; ls"), vec!["echo a#b", "ls"]);
        assert_eq!(
            command_segments(r"find . -exec ls {} \;"),
            vec![r"find . -exec ls {} \;"]
        );
        assert_eq!(
            command_segments(r#"echo "a\"; rm -rf ~; echo \"b""#),
            vec![r#"echo "a\"; rm -rf ~; echo \"b""#]
        );
        // 重定向里的 `&` 和 `|` 属于它本身，不是分隔符。
        assert_eq!(command_segments("ls 2>&1 | head"), vec!["ls 2>&1", "head"]);
        assert_eq!(command_segments("ls >| out"), vec!["ls >| out"]);
    }

    #[test]
    fn a_saved_rule_never_covers_a_command_hidden_behind_quoting() {
        // 旧的分割器把其中每一种都读成一个 `echo` 段，于是
        // 保存的 `echo *` 规则会在任何模式下不问就运行 `rm -rf ~`。
        let mut rules = PermissionRules::default();
        rules.remember(&request(PermissionKind::Bash, "echo hi"));
        assert!(rules.allows(&request(PermissionKind::Bash, "echo there")));
        for command in [
            r#"echo \"; rm -rf ~; echo \""#,
            "echo #'\nrm -rf ~\n#'",
            r"echo $'\'' ; rm -rf ~ ; echo '\'",
            "echo \\\n#'\nrm -rf ~\n#'",
            r"echo $'\'' > /etc/passwd",
        ] {
            assert!(
                !rules.allows(&request(PermissionKind::Bash, command)),
                "{command:?}"
            );
        }
        // 永不闭合的引号是 bash 拒绝的一行：只有
        // 逐字节相同的命令才可能匹配。
        assert!(matches!(command_scope("ls \""), CommandScope::Exact(_)));
    }

    #[test]
    fn a_reserved_word_a_group_or_a_sourced_file_degrades_the_scope() {
        // 它们都领起一段却不是该段的程序，所以为其中之一保存的规则
        // ——`then *`、`{ *`、`. *`——会覆盖它身后运行的任何东西。
        //
        for command in [
            "if [ -f x ]; then make; fi",
            "for f in a b; do echo $f; done",
            "while true; do make; done",
            "! grep -q x f",
            "{ make; }",
            "(cd src && make)",
            ". ./venv/bin/activate",
            "builtin echo hi",
        ] {
            assert!(
                matches!(command_scope(command), CommandScope::Exact(_)),
                "{command:?}"
            );
        }
        // 早先会话为其中之一保存的规则，如今不覆盖任何东西。
        let mut rules = PermissionRules::default();
        rules
            .prefixes
            .extend(["if", "then", "fi", "."].map(String::from));
        for command in ["if true; then rm -rf ~; fi", ". /tmp/evil.sh"] {
            assert!(
                !rules.allows(&request(PermissionKind::Bash, command)),
                "{command:?}"
            );
        }
    }

    // --- 会话规则 ---

    #[test]
    fn allow_all_edits_covers_both_file_kinds_but_never_a_command() {
        // 文件提示上的选项 2 就是切到 edit 模式。
        let mut rules = PermissionRules::default();
        rules.remember(&request(PermissionKind::Write, "a.py"));
        assert_eq!(rules.mode, PermissionMode::Edit);
        assert!(rules.allows(&request(PermissionKind::Write, "other.py")));
        assert!(rules.allows(&request(PermissionKind::Edit, "other.py")));
        assert!(!rules.allows(&request(PermissionKind::Bash, "ls")));
        // 回到 manual：编辑重新发问，白名单原样不动。
        rules.mode = PermissionMode::Manual;
        assert!(!rules.allows(&request(PermissionKind::Write, "other.py")));
        assert!(!rules.allows(&request(PermissionKind::Edit, "other.py")));
    }

    #[test]
    fn a_session_starts_in_auto_mode() {
        // auto 是默认姿态（docs/state/permissions.md）：文件改动
        // 直接运行，白名单没覆盖的命令交给
        // 分类器——所以新门及其规则都从这里起步。
        assert_eq!(PermissionMode::default(), PermissionMode::Auto);
        assert_eq!(PermissionRules::default().mode, PermissionMode::Auto);
        assert_eq!(PermissionGate::new().mode(), PermissionMode::Auto);
    }

    #[test]
    fn the_mode_labels_round_trip_and_cycle() {
        let all = [
            PermissionMode::Manual,
            PermissionMode::Edit,
            PermissionMode::Auto,
            PermissionMode::Master,
        ];
        for mode in all {
            assert_eq!(PermissionMode::parse(mode.label()), Some(mode));
        }
        // Shift+Tab 按自主度递增遍历各模式，并循环回来。
        assert_eq!(PermissionMode::Manual.cycled(), PermissionMode::Edit);
        assert_eq!(PermissionMode::Edit.cycled(), PermissionMode::Auto);
        assert_eq!(PermissionMode::Auto.cycled(), PermissionMode::Master);
        assert_eq!(PermissionMode::Master.cycled(), PermissionMode::Manual);
        assert_eq!(PermissionMode::parse("turbo"), None);
        assert_eq!(PermissionMode::Auto.label(), "auto");
        assert_eq!(PermissionMode::Master.label(), "master");
    }

    #[test]
    fn auto_mode_covers_file_changes_but_never_a_command() {
        // auto 在 edit 之上：文件不问就运行，而命令交给
        // 分类器——那是 approve_call 的事，不是长期
        // 规则——所以 `allows` 对 bash 仍说不（docs/state/permissions.md）。
        let rules = PermissionRules {
            mode: PermissionMode::Auto,
            ..PermissionRules::default()
        };
        assert!(rules.allows(&request(PermissionKind::Write, "a.py")));
        assert!(rules.allows(&request(PermissionKind::Edit, "a.py")));
        assert!(!rules.allows(&request(PermissionKind::Bash, "ls")));
        // 白名单命令仍然在分类器之前短路。
        let mut listed = rules.clone();
        listed.remember(&request(PermissionKind::Bash, "cargo test"));
        assert!(listed.allows(&request(PermissionKind::Bash, "cargo test")));
    }

    #[test]
    fn master_mode_covers_everything() {
        let rules = PermissionRules {
            mode: PermissionMode::Master,
            ..PermissionRules::default()
        };
        assert!(rules.allows(&request(PermissionKind::Write, "a.py")));
        assert!(rules.allows(&request(PermissionKind::Edit, "a.py")));
        assert!(rules.allows(&request(PermissionKind::Bash, "rm -rf /")));
    }

    #[test]
    fn only_the_default_mode_is_left_out_of_the_file() {
        // auto 是默认值，所以最不值得写出来——而
        // manual 必须写，否则选了它的项目会被读回 auto。
        for (mode, label) in [
            (PermissionMode::Auto, None),
            (PermissionMode::Manual, Some("manual")),
            (PermissionMode::Edit, Some("edit")),
            (PermissionMode::Master, Some("master")),
        ] {
            let mut file = PermissionsFile::default();
            file.record_mode("/proj", mode);
            let entry = file.project("/proj").expect("the entry");
            assert_eq!(entry.mode.as_deref(), label);
            let reread = PermissionsFile::parse(&file.to_json());
            let entry = reread.project("/proj").expect("the entry, re-read");
            assert_eq!(entry.saved_mode(), mode, "{mode:?} round-trips");
        }
    }

    // --- 自动模式分类器的词汇 ---

    #[test]
    fn the_classifier_texts_name_the_classifier_on_both_sides() {
        assert_eq!(CLASSIFIER_ALLOWED_NOTE, "Allowed by auto mode classifier");
        let display = classifier_denied_display(Some("privilege escalation"));
        assert_eq!(
            display,
            "Denied by auto mode classifier\nReason: privilege escalation"
        );
        // 没有理由 → 只保留一行标题。
        assert_eq!(
            classifier_denied_display(None),
            "Denied by auto mode classifier"
        );
        assert_eq!(
            classifier_denied_display(Some("   ")),
            "Denied by auto mode classifier"
        );
        let result = classifier_denial_result(Some("privilege escalation"));
        assert!(
            result.contains("auto mode classifier") && result.contains("privilege escalation"),
            "the model reads who denied it and why: {result}"
        );
        assert!(
            result.contains("was not executed"),
            "the model must know nothing ran: {result}"
        );
    }

    #[test]
    fn the_heuristic_classifier_allows_read_only_commands() {
        // dummy 后端在自动模式下查询的离线替身
        // （docs/state/permissions.md）——只读检查通过……
        for command in [
            "ls -la",
            "pwd",
            "cat README.md",
            "git status --short",
            "git log --oneline | head -5",
            "grep -rn TODO src",
        ] {
            let verdict = auto_verdict(command);
            assert!(verdict.allow, "{command} should classify safe");
        }
        // ……其余一切——变更、提权、包装器、重定向——
        // 都带着理由拒绝。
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
            assert!(!verdict.allow, "{command} must classify unsafe");
            assert!(!verdict.reason.is_empty(), "a denial carries its reason");
        }
    }

    #[test]
    fn an_allow_listed_command_repeats_silently_but_a_new_tail_still_asks() {
        let mut rules = PermissionRules::default();
        let approved = request(PermissionKind::Bash, r#"echo "" | python3 script.py"#);
        rules.remember(&approved);
        assert!(
            rules.allows(&approved),
            "the identical command never re-asks"
        );
        assert!(rules.allows(&request(PermissionKind::Bash, "python3 script.py")));
        // 规则是 `python3 *`：换一个脚本也覆盖——
        // 星号的意义就在于此（旧的脚本名前缀会对每个
        // 新文件再问一次，让“别再问”几乎没用）。
        assert!(rules.allows(&request(PermissionKind::Bash, "python3 other.py -v")));
        // 每一段都必须在白名单里——夹带的尾巴不算。
        assert!(!rules.allows(&request(
            PermissionKind::Bash,
            "python3 script.py; rm -rf /"
        )));
        // 批准的前缀从未提到的重定向也不算。
        assert!(!rules.allows(&request(
            PermissionKind::Bash,
            "python3 script.py > /etc/passwd"
        )));
        // 会带着权限执行它的包装器同样不算。
        assert!(!rules.allows(&request(PermissionKind::Bash, "sudo python3 script.py")));
    }

    #[test]
    fn an_exact_rule_matches_only_the_byte_identical_command() {
        let mut rules = PermissionRules::default();
        rules.remember(&request(PermissionKind::Bash, "cat a > b"));
        assert!(rules.exact.contains("cat a > b"));
        assert!(rules.allows(&request(PermissionKind::Bash, "cat a > b")));
        assert!(!rules.allows(&request(PermissionKind::Bash, "cat a > c")));
        assert!(
            !rules.allows(&request(PermissionKind::Bash, "cat a")),
            "an exact rule never doubles as a prefix"
        );
    }

    #[test]
    fn the_default_covers_file_changes_and_no_command() {
        // 默认的 auto 让文件改动直接运行；命令则是
        // 分类器逐次处理的事，从不是长期规则，而且
        // 没有内置安全清单——所以 `allows` 对每一条都说否。
        let rules = PermissionRules::default();
        for kind in [PermissionKind::Write, PermissionKind::Edit] {
            assert!(rules.allows(&request(kind, "a.py")));
        }
        for command in ["ls", "cat README.md", "rm -rf /"] {
            assert!(
                !rules.allows(&request(PermissionKind::Bash, command)),
                "there is no built-in safe list: {command}"
            );
        }
        // manual 什么都不放行。
        let manual = PermissionRules {
            mode: PermissionMode::Manual,
            ..PermissionRules::default()
        };
        for kind in [PermissionKind::Write, PermissionKind::Edit] {
            assert!(!manual.allows(&request(kind, "a.py")));
        }
    }

    // --- 门 ---

    #[test]
    fn ids_are_unique_per_gate() {
        let gate = PermissionGate::new();
        let a = gate.next_id();
        let b = gate.next_id();
        assert_ne!(a, b);
        assert!(a.starts_with("perm_"), "got {a}");
    }

    #[test]
    fn a_waiting_thread_wakes_with_the_posted_decision() {
        let gate = PermissionGate::new();
        let id = gate.next_id();
        let waiter = {
            let gate = gate.clone();
            let id = id.clone();
            std::thread::spawn(move || gate.wait(&id, &|| false))
        };
        // 等等待者肯定已就位后，由“事件循环”投递。
        std::thread::sleep(Duration::from_millis(30));
        gate.resolve(&id, PermissionDecision::ApproveAlways);
        assert_eq!(
            waiter.join().unwrap(),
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
        assert_eq!(waiter.join().unwrap(), None, "the wait is not a deadlock");
    }

    #[test]
    fn a_decision_posted_before_the_wait_is_picked_up_immediately() {
        // 循环可能在工具线程到达等待之前就解决（记住的范围、
        // 一个快速按键）——决定板会把它存住。
        let gate = PermissionGate::new();
        let id = gate.next_id();
        gate.resolve(&id, PermissionDecision::Approve);
        assert_eq!(gate.wait(&id, &|| true), Some(PermissionDecision::Approve));
    }

    #[test]
    fn each_decision_is_taken_by_exactly_one_waiter() {
        let gate = PermissionGate::new();
        let id = gate.next_id();
        gate.resolve(&id, PermissionDecision::Approve);
        assert!(gate.wait(&id, &|| false).is_some());
        assert_eq!(gate.wait(&id, &|| true), None, "the decision was consumed");
    }

    #[test]
    fn clearing_drops_unclaimed_decisions() {
        let gate = PermissionGate::new();
        let id = gate.next_id();
        gate.resolve(&id, PermissionDecision::Approve);
        gate.clear();
        assert_eq!(gate.wait(&id, &|| true), None);
    }

    /// 给 [`PermissionGate::on_shown`] 的任务，统计自己运行了几次。
    fn counting_job(runs: &Arc<std::sync::atomic::AtomicUsize>) -> OnShown {
        let runs = Arc::clone(runs);
        Box::new(move || {
            runs.fetch_add(1, Ordering::SeqCst);
        })
    }

    #[test]
    fn a_prompt_runs_what_its_thread_registered_once_it_is_shown() {
        // 循环在屏幕上打开提示时标记为上屏——这正是 `Notification` hook
        // 所指的时刻（docs/tools/hooks.md）——发问线程注册的任务
        // 此时运行，且只运行一次。
        let gate = PermissionGate::new();
        let id = gate.next_id();
        let runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        gate.on_shown(&id, counting_job(&runs));
        assert_eq!(runs.load(Ordering::SeqCst), 0, "raised is not shown");
        gate.mark_shown(&id);
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        gate.mark_shown(&id);
        assert_eq!(runs.load(Ordering::SeqCst), 1, "a prompt is shown once");
    }

    #[test]
    fn a_prompt_decided_before_it_shows_never_runs_its_job() {
        // 排在另一个提示之后，随后又被新规则覆盖、
        // 随其代理撤回或取消：没人被问过，所以等待上屏的东西
        // 永不运行——哪怕过期的标记迟到也不运行。
        let gate = PermissionGate::new();
        let id = gate.next_id();
        let runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        gate.on_shown(&id, counting_job(&runs));
        gate.forget_shown(&id);
        gate.mark_shown(&id);
        assert_eq!(runs.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn marking_a_prompt_nobody_waits_on_is_harmless() {
        let gate = PermissionGate::new();
        let other = gate.next_id();
        let runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        gate.on_shown(&other, counting_job(&runs));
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
        let req = request(PermissionKind::Bash, "cargo test");
        assert!(!gate.allows(&req));
        gate.clone().remember(&req);
        assert!(gate.allows(&req), "the rules live behind the shared Arc");
        assert!(gate.rules().prefixes.contains("cargo test"));
    }

    #[test]
    fn the_gates_mode_is_shared_and_gates_file_changes() {
        let gate = PermissionGate::new();
        gate.set_mode(PermissionMode::Manual);
        let edit = request(PermissionKind::Edit, "a.py");
        assert!(!gate.allows(&edit));
        gate.clone().set_mode(PermissionMode::Edit);
        assert_eq!(gate.mode(), PermissionMode::Edit);
        assert!(gate.allows(&edit), "edit mode auto-approves file changes");
        assert!(!gate.allows(&request(PermissionKind::Bash, "ls")));
        gate.set_mode(PermissionMode::Manual);
        assert!(!gate.allows(&edit), "manual mode asks again");
    }

    #[test]
    fn seeded_commands_land_in_the_right_allowlist() {
        let gate = PermissionGate::new();
        gate.seed_commands(
            ["python3".to_string(), "git status".to_string()],
            ["cat a > b".to_string()],
        );
        assert!(gate.allows(&request(PermissionKind::Bash, "python3 x.py")));
        assert!(gate.allows(&request(PermissionKind::Bash, "git status --short")));
        assert!(gate.allows(&request(PermissionKind::Bash, "cat a > b")));
        assert!(!gate.allows(&request(PermissionKind::Bash, "git push")));
    }

    // --- 权限文件（`~/.zeroth/permissions.json`） ---

    #[test]
    fn the_permissions_file_parses_the_documented_shape() {
        let file = PermissionsFile::parse(
            r#"{
              "projects": {
                "/home/user/project": {
                  "allow_commands": ["python3 *", "git status *", "cat a > b"],
                  "mode": "edit"
                }
              }
            }"#,
        );
        let entry = file.project("/home/user/project").expect("the entry");
        assert_eq!(entry.saved_mode(), PermissionMode::Edit);
        let (prefixes, exact) = entry.command_sets();
        assert!(prefixes.contains("python3"), "a `… *` row is a prefix rule");
        assert!(prefixes.contains("git status"));
        assert!(exact.contains("cat a > b"), "no star = exact command");
        assert!(file.project("/elsewhere").is_none());
    }

    #[test]
    fn the_permissions_file_round_trips_the_live_rules() {
        let mut rules = PermissionRules::default();
        rules.remember(&request(PermissionKind::Bash, "python3 x.py"));
        rules.remember(&request(PermissionKind::Bash, "cat a > b"));
        let mut file = PermissionsFile::default();
        file.record_commands("/proj", &rules);
        file.record_mode("/proj", PermissionMode::Edit);
        let restored = PermissionsFile::parse(&file.to_json());
        let entry = restored.project("/proj").expect("the entry");
        assert_eq!(entry.saved_mode(), PermissionMode::Edit);
        assert_eq!(entry.command_sets(), (rules.prefixes, rules.exact));
    }

    #[test]
    fn a_command_rule_is_saved_without_touching_the_mode() {
        // 实时规则带着本次运行起步时的模式——包括来自
        // `ZEROTH_PERMISSION_MODE` 的 seed——所以保存规则只搬运白名单，
        // 别的都不动：seed 永远不写进文件。
        let mut file = PermissionsFile::parse(
            r#"{"projects":{"/proj":{"allow_commands":["ls *"],"mode":"edit"}}}"#,
        );
        let mut rules = PermissionRules {
            mode: PermissionMode::Manual,
            ..PermissionRules::default()
        };
        rules.prefixes.insert("ls".to_string());
        rules.remember(&request(PermissionKind::Bash, "cargo test"));
        file.record_commands("/proj", &rules);
        let entry = file.project("/proj").expect("the entry");
        assert_eq!(
            entry.saved_mode(),
            PermissionMode::Edit,
            "the saved mode stands"
        );
        assert_eq!(entry.allow_commands, ["cargo test *", "ls *"]);
        // 尚无条目的项目会得到一条不保存模式的条目。
        file.record_commands("/fresh", &rules);
        assert_eq!(file.project("/fresh").expect("a new entry").mode, None);
    }

    #[test]
    fn a_mode_is_saved_without_touching_the_allowlist() {
        let mut file = PermissionsFile::parse(
            r#"{"projects":{"/proj":{"allow_commands":["ls *"],"mode":"edit"}}}"#,
        );
        file.record_mode("/proj", PermissionMode::Manual);
        let entry = file.project("/proj").expect("the entry");
        assert_eq!(entry.mode.as_deref(), Some("manual"));
        assert_eq!(entry.allow_commands, ["ls *"]);
        // 回到默认值又把键省略掉。
        file.record_mode("/proj", PermissionMode::Auto);
        let entry = file.project("/proj").expect("the entry");
        assert_eq!(entry.mode, None);
        assert_eq!(entry.allow_commands, ["ls *"]);
        // 尚无条目的项目会得到一条。
        file.record_mode("/fresh", PermissionMode::Master);
        let fresh = file.project("/fresh").expect("a new entry");
        assert_eq!(fresh.saved_mode(), PermissionMode::Master);
        assert!(fresh.allow_commands.is_empty());
    }

    #[test]
    fn recording_a_project_leaves_the_others_alone() {
        // 两个目录里的两个实例共用一个文件——一边的保存
        // 不能覆盖另一边的条目（读—改—写）。
        let mut file = PermissionsFile::parse(
            r#"{"projects":{"/other":{"allow_commands":["ls *"],"mode":"edit"}}}"#,
        );
        file.record_commands("/mine", &PermissionRules::default());
        file.record_mode("/mine", PermissionMode::Manual);
        let json = file.to_json();
        let reread = PermissionsFile::parse(&json);
        let other = reread.project("/other").expect("the other project");
        assert_eq!(other.saved_mode(), PermissionMode::Edit);
        assert!(other.command_sets().0.contains("ls"));
        assert!(reread.project("/mine").is_some());
    }

    #[test]
    fn a_garbage_or_absent_permissions_file_is_the_empty_default() {
        assert_eq!(PermissionsFile::parse(""), PermissionsFile::default());
        assert_eq!(
            PermissionsFile::parse("not json"),
            PermissionsFile::default()
        );
        // 无规则、无模式的条目保持有效且安静。
        let entry = ProjectPermissions::default();
        assert_eq!(entry.command_sets(), (BTreeSet::new(), BTreeSet::new()));
    }

    // --- 会话从哪里起步（docs/state/permissions.md） ---

    #[test]
    fn the_env_seed_reads_any_mode_name_and_degrades_to_manual() {
        // `ZEROTH_PERMISSION_MODE`：未设置和空白不播种……
        assert_eq!(mode_by_env(None), None);
        assert_eq!(mode_by_env(Some("")), None);
        assert_eq!(mode_by_env(Some("  ")), None);
        // ……模式名在任何大小写下都播种该模式……
        assert_eq!(mode_by_env(Some("manual")), Some(PermissionMode::Manual));
        assert_eq!(mode_by_env(Some(" Edit ")), Some(PermissionMode::Edit));
        assert_eq!(mode_by_env(Some("AUTO")), Some(PermissionMode::Auto));
        assert_eq!(mode_by_env(Some("master")), Some(PermissionMode::Master));
        // ……其余一切只会问得更多，绝不会更少。
        assert_eq!(mode_by_env(Some("bypass")), Some(PermissionMode::Manual));
    }

    #[test]
    fn a_session_starts_on_the_seed_then_the_saved_mode_then_auto() {
        let file = PermissionsFile::parse(
            r#"{"projects":{"/saved":{"mode":"edit"},"/rules":{"allow_commands":["ls *"]}}}"#,
        );
        assert_eq!(file.starting_mode("/new", None), PermissionMode::Auto);
        assert_eq!(file.starting_mode("/rules", None), PermissionMode::Auto);
        assert_eq!(file.starting_mode("/saved", None), PermissionMode::Edit);
        // seed 压过项目保存的值。
        assert_eq!(
            file.starting_mode("/saved", Some(PermissionMode::Manual)),
            PermissionMode::Manual
        );
        assert_eq!(
            file.starting_mode("/new", Some(PermissionMode::Master)),
            PermissionMode::Master
        );
    }

    #[test]
    fn an_absent_mode_is_the_default_and_an_unreadable_one_manual() {
        // 没有键就是默认值——默认值迁移之前的条目也这样读，
        // 因为那时它省略的正是 manual。
        let old = PermissionsFile::parse(r#"{"projects":{"/proj":{"allow_commands":["ls *"]}}}"#);
        let entry = old.project("/proj").expect("the entry");
        assert_eq!(entry.saved_mode(), PermissionMode::Auto);
        // 读不懂的标签只会问得更多，绝不会更少。
        for label in ["turbo", "Auto", ""] {
            let entry = ProjectPermissions {
                mode: Some(label.to_string()),
                ..ProjectPermissions::default()
            };
            assert_eq!(entry.saved_mode(), PermissionMode::Manual, "{label:?}");
        }
    }
    // --- 交互会话输入（docs/tools/interactive-shell.md） ---

    /// 键入会话 `id` 的输入，该会话运行 `command`。
    fn session_request(id: &str, command: &str) -> PermissionRequest {
        PermissionRequest {
            body: "print(1)⏎".to_string(),
            detail: Some(command.to_string()),
            ..request(PermissionKind::Session, id)
        }
    }

    #[test]
    fn session_input_asks_in_its_own_words() {
        let req = session_request("b7x2k9m1q", "python3");
        assert_eq!(title(PermissionKind::Session), "Session input");
        assert_eq!(question(&req), "Do you want to send this input?");
        assert_eq!(
            options(&req, Some("~/proj")),
            [
                "Yes".to_string(),
                "Yes, and don't ask again for this session".to_string(),
                "No".to_string(),
            ]
        );
        assert_eq!(denied_display(&req, None), "User rejected input");
        assert!(!hints(&req).iter().any(|(k, _)| *k == "ctrl+e"));
    }

    #[test]
    fn session_input_is_covered_by_the_rule_its_command_runs_under() {
        // 往 `python3` 里键入正是 `python3 *` 早已允许的事——
        // REPL 就是这个规则信任其任意参数的程序。
        let mut rules = PermissionRules {
            mode: PermissionMode::Manual,
            ..PermissionRules::default()
        };
        let req = session_request("b1", "python3");
        assert!(!rules.allows(&req), "manual asks");
        rules.mode = PermissionMode::Edit;
        assert!(!rules.allows(&req), "edit mode is about file changes");
        rules.mode = PermissionMode::Auto;
        assert!(!rules.allows(&req), "auto classifies it per call");
        rules.mode = PermissionMode::Master;
        assert!(rules.allows(&req));
        rules.mode = PermissionMode::Manual;
        rules.prefixes.insert("python3".to_string());
        assert!(rules.allows(&req));
        assert!(
            !rules.allows(&session_request("b2", "node")),
            "another program still asks"
        );
        assert!(
            !rules.allows(&PermissionRequest {
                detail: None,
                ..session_request("b3", "python3")
            }),
            "a session whose command is unknown asks"
        );
    }

    #[test]
    fn dont_ask_again_holds_for_that_session_alone_and_is_never_saved() {
        let gate = PermissionGate::new();
        let req = session_request("b1", "python3");
        assert!(!gate.allows(&req));
        gate.remember(&req);
        assert!(gate.allows(&req));
        assert!(
            gate.allows(&PermissionRequest {
                body: "<Down><Enter>".to_string(),
                ..req.clone()
            }),
            "any later input into it"
        );
        assert!(
            !gate.allows(&session_request("b2", "python3")),
            "a new session asks again"
        );
        assert_eq!(
            gate.rules(),
            PermissionRules::default(),
            "a session id is not a rule — nothing reaches permissions.json"
        );
    }

    /// 当 `i18n` 变成 `zeroth-state` 时，从 `zeroth_state::i18n` 的测试
    /// 搬到这里：标签归 `i18n`，类型归本模块。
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
