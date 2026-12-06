//! 应用里每条 shell 命令共用的子进程启动层——模型的 `bash` 工具
//! （`crate::exec`）、它的 `run_in_background` 启动（`crate::background`）、
//! 用户的 `!` shell（`main.rs`）——并且**从 TUI 的控制终端上脱开**
//! （`docs/tools/tty-detach.md` 是完整理由；`docs/tools/tools.md` 和
//! `docs/input/shell-command.md` 是摘要）。
//!
//! 只把 `stdin(Stdio::null())` 是不够的：密码提示符（`sudo`、`ssh`、git 的
//! credential helper）打开的是 **`/dev/tty`**——控制终端，它靠进程**会话**
//! 继承，不靠任何 fd——提示符直接写到屏幕上（盖住运行中的区域），然后阻塞着
//! 读事件循环占着的那块键盘。结果是永远不结束的 `⎿ Running…` 单元格、粘在
//! 输入框旁边的 `[sudo] password for …:`，以及按键在提示符和 crossterm 的
//! `EventStream` 之间逐字节地抢。
//!
//! 修法是让子进程**根本没有控制终端**：`setsid()` 把它移进一个新会话，于是
//! 打开 `/dev/tty` 失败（`ENXIO`），要提示符的程序立刻报错——
//! `sudo: a terminal is required to read the password`——单元格以红色和一条
//! 可操作的信息结束。`setsid()` 必须在**子进程里、
//! 命令之前**跑；经典钩子是 `pre_exec`，但它是 `unsafe`（本 crate 全面禁止）。
//! 因此 [`spawn_detached_shell`] 走一条 [`DetachTier`] 链，最偏好的在前
//! （[`tiers`]）：
//!
//! 1. **`SetsidBinary`**——util-linux 的 `setsid` 可执行文件：
//!    `setsid sh -c {command}`。简单、稳（不依赖我们自己的二进制在会话中途被
//!    重建替换），是 Linux 上日常走的一层。启动方**不能**同时声明进程组：
//!    组首进程无法 `setsid(2)`，那会逼 `setsid` 去 fork（一个我们不跟踪的
//!    pid），而不是原地 exec `sh`。
//! 2. **`HelperReexec`**——把**我们自己的二进制**以辅助模式重新执行：
//!    `{current_exe} {DETACH_ARG} {command}`。`main()` 的第一条语句就是调用
//!    [`run_detached_exec_if_requested`]；辅助模式下它调用安全的
//!    [`rustix::process::setsid`] 封装，并**原地** `exec` `sh -c {command}`
//!    （同一个 pid），永不返回。macOS 和精简镜像——那里没有 `setsid` 可执行
//!    文件——靠它才不至于退化回附着的老毛病。按进程选择启用
//!    （`detach_helper` 由 `main.rs` 一路传下来，启动时用 `current_exe()` 解析
//!    一次）：`cargo test` 的二进制里是 libtest 的 `main`，不是我们的，重新
//!    执行它会跑整套测试而不是命令——所以测试改用 cargo 建在旁边的那个二进制。
//! 3. **`Attached`**——修复前的普通 `sh -c`，在自己的进程组里
//!    （`process_group(0)`），附着终端。最后一招，好让两条脱钩路线都不存在的
//!    地方仍能跑命令。
//!
//! 只有 `NotFound` 的 spawn 错误才会落到下一层（没有 `setsid` 可执行文件；
//! 辅助程序的文件被删了）；其他错误都是真的，直接抛出。每一层都保持组杀工具
//! 和 Ctrl+B 收养所依赖的不变量：**pgid == `child.id()`**——第 1、2 层靠
//! `setsid` 让子进程成为会话**兼进程组**首进程，第 3 层靠 `process_group(0)`
//! ——而且每个子进程拿到同样的 stdio：stdin 是 `/dev/null`（读 stdin 立即
//! EOF，而不是挂着等 TUI 的键盘），stdout/stderr 是管道。
//!
//! 交互式会话（`docs/tools/interactive-shell.md`）要的正好相反——**有**一块
//! 自己的终端，而不是没有终端，因为 `sudo` 的提示符必须到达会话的屏幕，绝不
//! 能到 TUI 的终端上。所以 [`tty_tiers`] 去掉了 `Attached`（附着的 shell 会
//! 把提示符交给用户自己的终端——正是本模块要修的那个 bug），
//! [`tty_command_for`] 则向剩下的每一层都要控制终端：`setsid -c`，或辅助程序
//! 在 [`DETACH_TTY_ARG`] 下，在 `setsid()` 之后对它的 stdin（pty 从端）做
//! `TIOCSCTTY`。
//!
//! 命令跑在哪个 **shell** 下由调用方决定：模型的命令跑在 [`tool_shell`] 下
//! ——装了 `bash` 就用它，因为工具叫 bash，模型也写 bash
//! （`docs/tools/bash-tools.md`）——而 `!` shell 和 hooks 运行器保留
//! [`DEFAULT_SHELL`]，它们的命令一直就是写给 `sh -c` 的。每一层都接收传入的
//! shell（[`command_in`]、[`tty_command_for`]）；辅助程序把它当作可选的第三个
//! 参数。
//!
//! 和 `term.rs` 一样是边界代码：进程 I/O 由下面真跑 `sh` 的测试
//! （`llm::exec` 的模式）、`tests/detached_exec.rs`（通过 `CARGO_BIN_EXE` 跑
//! 真正建出来的二进制）和 `scripts/smoke.sh` 验证；纯决策（[`tiers`]、
//! [`command_for`] 的 argv、[`find_on_path`]）由单元测试覆盖。

use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

/// 选中脱钩执行辅助模式的哨兵首参数——足够生僻，真实 TUI 调用不会撞上。
pub const DETACH_ARG: &str = "__zeroth-detached-exec";

/// 调用方没另指定时命令所跑的 shell：`!` shell 和 hooks 运行器的，它们的
/// 命令一直是 `sh -c`。
pub const DEFAULT_SHELL: &str = "sh";

/// `path` 上第一个 `program`——对 `installed` 说存在的绝对路径项，返回
/// `{entry}/{program}`。相对项和空项跳过：对 POSIX shell 来说空项就是当前
/// 目录，而项目里埋一个程序绝不该变成每条命令的运行环境。
#[must_use]
pub fn find_on_path<F>(program: &str, path: Option<&OsStr>, installed: F) -> Option<PathBuf>
where
    F: Fn(&Path) -> bool,
{
    for dir in std::env::split_paths(path?) {
        // 相对项和空项（POSIX 下即当前目录）一律不要：项目目录里的同名文件
        // 不该悄悄接管每条命令。
        if !dir.is_absolute() {
            continue;
        }
        let candidate = dir.join(program);
        if installed(&candidate) {
            return Some(candidate);
        }
    }
    None
}

/// 模型的命令所跑的 shell（`docs/tools/bash-tools.md`）：`PATH` 上第一个
/// `bash`——工具叫 bash，模型写 bash，而 dash（Debian、Ubuntu、Kali 上的
/// `/bin/sh`）不认——否则 [`DEFAULT_SHELL`]。每个进程只查一次。非登录、非
/// 交互地跑（`bash -c`），所以不读任何 profile 或 rc 文件：TUI 启动时的环境
/// 就是每条命令拿到的环境。
#[must_use]
pub fn tool_shell() -> &'static Path {
    static RESOLVED: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    RESOLVED.get_or_init(|| {
        let found = std::env::var_os("PATH")
            .and_then(|path| find_on_path("bash", Some(path.as_os_str()), is_executable_file));
        found.unwrap_or_else(|| PathBuf::from(DEFAULT_SHELL))
    })
}

/// `path` 是本进程可执行的文件吗？（[`find_on_path`] 的调用方找可运行程序时
/// 传进来的 `installed` 判断。）
#[must_use]
pub fn is_executable_file(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        matches!(
            std::fs::metadata(path),
            Ok(meta) if meta.is_file() && meta.permissions().mode() & 0o111 != 0
        )
    }
    #[cfg(not(unix))]
    path.is_file()
}

/// 测试启动辅助程序时用的那个二进制：cargo 建在运行中测试二进制旁边的
/// `zeroth`（[`built_binary_beside`]）——也就是 `main()` 安装的辅助程序，于是
/// 测试能走到没有 `setsid` 可执行文件的机器（macOS）所跑的那一层。测试二进制
/// 自己不能当辅助程序：它的 `main` 是 libtest 的，会跑整套测试而不是命令。
/// 二进制建出来之前是 `None`——`cargo test` 会建它，单跑 `cargo test --lib`
/// 不会（`docs/tools/tty-detach.md` 的 *Testing*）。
#[must_use]
pub fn test_detach_helper() -> Option<&'static Path> {
    static HELPER: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    HELPER
        .get_or_init(|| {
            let exe = std::env::current_exe().ok()?;
            let beside = built_binary_beside(&exe)?;
            is_executable_file(&beside).then_some(beside)
        })
        .as_deref()
}

/// cargo 为 `test_exe` 处的测试二进制留下 `zeroth` 二进制的位置。
///
/// 布局有两代，都得认：
///
/// - `target/debug/deps/zeroth-<hash>`（经典布局）——上跳一层就是
///   `target/debug/zeroth`；
/// - `target/debug/build/<crate>/<hash>/out/zeroth-<hash>`（构建目录布局）
///   ——要上跳四层。
///
/// 所以不猜层数：从测试二进制所在目录一路向上，**第一个**含可执行 `zeroth`
/// 的目录就是答案，走到 `target` 为止。猜错层数的代价很隐蔽——找不到辅助程序
/// 时终端会话会静默退回管道，只在没有 `setsid` 的机器上表现为一堆 tty 测试
/// 失败。
pub fn built_binary_beside(test_exe: &Path) -> Option<PathBuf> {
    let name = format!("zeroth{}", std::env::consts::EXE_SUFFIX);
    let mut dir = test_exe.parent()?;
    loop {
        let candidate = dir.join(&name);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
        // `target` 之上是仓库根，再往上就与这次构建无关了。
        if dir.file_name().is_some_and(|name| name == "target") {
            return None;
        }
        dir = dir.parent()?;
    }
}

/// 启动 shell 子进程的一种方式，按 [`tiers`] 的偏好排序。每一层的完整理由见
/// 模块文档。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DetachTier<'a> {
    /// `setsid sh -c {command}`——util-linux 的二进制；没有控制终端，
    /// 靠它的 `setsid(2)` + exec 得到 pgid == pid。
    SetsidBinary,
    /// `{helper} {DETACH_ARG} {command}`——我们自己二进制的辅助模式
    /// （[`run_detached_exec_if_requested`]）；macOS 上也安全的路线。
    HelperReexec(&'a Path),
    /// 普通 `sh -c {command}` + `process_group(0)`——附着终端，修复前的行为，
    /// 也是最后一招。
    Attached,
}

impl DetachTier<'_> {
    /// 这一层是否就是那个没有脱钩、附着终端的兜底。
    fn is_attached(&self) -> bool {
        matches!(self, Self::Attached)
    }
}

/// 本进程的启动顺序：`SetsidBinary`，装了辅助程序就加 `HelperReexec`，最后
/// `Attached`。永不为空。非 Unix 没有可逃的控制终端（也没有 `setsid`），所以
/// 只有 `Attached`。
#[must_use]
pub fn tiers(detach_helper: Option<&Path>) -> Vec<DetachTier<'_>> {
    #[cfg(unix)]
    {
        std::iter::once(DetachTier::SetsidBinary)
            .chain(detach_helper.map(DetachTier::HelperReexec))
            .chain(std::iter::once(DetachTier::Attached))
            .collect()
    }
    #[cfg(not(unix))]
    {
        let _ = detach_helper;
        vec![DetachTier::Attached]
    }
}

/// 在 `tier` 和 [`DEFAULT_SHELL`] 下为 `command` 建 `Command`，并套上共用的
/// stdio（stdin `/dev/null`，stdout/stderr 走管道）。纯 argv/配置——由调用方
/// （或 [`spawn_detached_shell`]）去 spawn。
#[must_use]
pub fn command_for(tier: &DetachTier<'_>, command: &str) -> Command {
    command_in(tier, Path::new(DEFAULT_SHELL), command)
}

/// 在 `shell` 下的 [`command_for`]——模型的命令用 [`tool_shell`]。
#[must_use]
pub fn command_in(tier: &DetachTier<'_>, shell: &Path, command: &str) -> Command {
    let mut cmd = match tier {
        // 故意不设 process_group：组首进程无法 setsid(2)，那会逼二进制去 fork
        // 而不是 exec——破坏 pgid == child.id()（见模块文档）。
        DetachTier::SetsidBinary => {
            let mut c = Command::new("setsid");
            c.args([shell.as_os_str(), OsStr::new("-c"), OsStr::new(command)]);
            c
        }
        // 同理：辅助程序自己 setsid，所以不能把它当组首进程启动。
        DetachTier::HelperReexec(helper) => {
            let mut c = Command::new(helper);
            c.args([OsStr::new(DETACH_ARG), OsStr::new(command)]);
            push_shell_arg(&mut c, shell);
            c
        }
        DetachTier::Attached => {
            let mut c = Command::new(shell);
            c.args([OsStr::new("-c"), OsStr::new(command)]);
            // 自己的进程组（pgid == pid），组杀工具才能收拾整棵树——脱钩的层
            // 从 setsid 得到这一点。
            #[cfg(unix)]
            {
                use std::os::unix::process::CommandExt;
                c.process_group(0);
            }
            c
        }
    };
    pipe_stdio(&mut cmd);
    strip_child_env(&mut cmd);
    cmd
}

/// 命令子进程共用的 stdio：stdin 读 `/dev/null`，stdout/stderr 交给调用方
/// 读。
fn pipe_stdio(cmd: &mut Command) {
    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());
}

/// 从子进程环境里去掉不该继承的东西。herdr 的窗格是 TUI 自己的：嵌套 agent
/// 的 herdr hook 会把它接管，之后 herdr 丢掉 TUI 发的每一份报告
/// （`docs/architecture/herdr.md`）——终端那条路也这样去掉它
/// （`pty::spawn::FOREIGN_TERMINAL_VARS`）。已退役的启动开关也不能变成子 shell
/// 里的路径别名。
fn strip_child_env(cmd: &mut Command) {
    cmd.env_remove(zeroth_model::types::PANE_ID_ENV);
    cmd.env_remove("ZEROTH_SCRATCHPAD")
        .env_remove("ZEROTH_SCRATCHPAD_DIR");
}

/// **TTY** 辅助模式的哨兵首参数——[`DETACH_ARG`] 在交互式会话里的孪生
/// （`docs/tools/interactive-shell.md`）：`setsid` 之后，stdin——启动方交给子
/// 进程的伪终端——被设成新会话的控制终端，于是 `/dev/tty` 上的提示符到达会话，
/// 而不是失败。
pub const DETACH_TTY_ARG: &str = "__zeroth-detached-tty-exec";

/// **TTY 会话**的启动顺序：`setsid` 二进制，装了辅助程序就再加它——后面没有
/// 了。[`tiers`] 的最后一招、附着的 `sh`，会把密码提示符交给用户自己的终端；
/// 两条路都找不到的会话宁可被拒绝。非 Unix 上为空，那里没有伪终端可给。
#[must_use]
pub fn tty_tiers(detach_helper: Option<&Path>) -> Vec<DetachTier<'_>> {
    tiers(detach_helper)
        .into_iter()
        .filter(|tier| !tier.is_attached())
        .collect()
}

/// 在 `tier` 和 `shell` 下启动 `command`、作为新会话首进程的 `Command`，该
/// 会话的控制终端是它的 **stdin**——`setsid -c {shell} -c {command}`
/// （util-linux 和 BusyBox 的 `-c`/`--ctty`），或辅助程序的
/// [`DETACH_TTY_ARG`] 模式。stdio 由调用方（终端从端）决定；附着的层没有这种
/// 形态，返回 `None`。
#[must_use]
pub fn tty_command_for(tier: &DetachTier<'_>, shell: &Path, command: &str) -> Option<Command> {
    match tier {
        // 附着的层没有 TTY 形态：它会把提示符交到用户的终端上。
        DetachTier::Attached => None,
        DetachTier::HelperReexec(helper) => {
            let mut c = Command::new(helper);
            c.args([OsStr::new(DETACH_TTY_ARG), OsStr::new(command)]);
            push_shell_arg(&mut c, shell);
            Some(c)
        }
        // 不设 process_group，理由同 `command_for`：组首进程无法 setsid(2)。
        DetachTier::SetsidBinary => {
            let mut c = Command::new("setsid");
            c.args([
                OsStr::new("-c"),
                shell.as_os_str(),
                OsStr::new("-c"),
                OsStr::new(command),
            ]);
            Some(c)
        }
    }
}

/// 辅助程序可选的第三个参数：它要变成的那个 shell——不是 [`DEFAULT_SHELL`]
/// 时才传，于是 `!` shell 的辅助调用读起来和以前一模一样。
fn push_shell_arg(cmd: &mut Command, shell: &Path) {
    if shell != Path::new(DEFAULT_SHELL) {
        cmd.arg(shell);
    }
}

/// 在 `sh -c` 下启动 `command`，尽可能从控制终端脱开——[`tiers`] 链，**只在**
/// `NotFound` 时往下落（缺 `setsid` 可执行文件；`detach_helper` 的文件在会话
/// 中途被替换或删除）。其他 spawn 错误立刻抛出——把它藏在一次降级重试后面，
/// 只会掩盖真正的失败。
///
/// 每一层返回的子进程，其 `id()` 都是它的进程组号，调用方用
/// `kill -KILL -{child.id()}` 收拾整棵树；stdin 是 `/dev/null`，stdout/stderr
/// 是管道，由调用方抽干。
///
/// # 错误
/// 连最后一层都启动不了时的底层 spawn 错误。
pub fn spawn_detached_shell(detach_helper: Option<&Path>, command: &str) -> io::Result<Child> {
    spawn_shell_with(detach_helper, command, |_| {})
}

/// 在 `shell` 下的 [`spawn_detached_shell`]——模型的命令用 [`tool_shell`]
/// （`docs/tools/bash-tools.md`）。
///
/// # 错误
/// 连最后一层都启动不了时的底层 spawn 错误。
pub fn spawn_detached_in(
    detach_helper: Option<&Path>,
    shell: &Path,
    command: &str,
) -> io::Result<Child> {
    spawn_tiers(detach_helper, shell, command, |_| {})
}

/// 在 `dir` 里跑的 [`spawn_detached_in`]——`/cd` 把会话工具指向的目录
/// （`docs/state/change-directory.md`）。子进程的 cwd 在**每一层**都设，好让
/// `setsid` 和辅助程序两条路也从附着那条路同样的地方开始。
///
/// # 错误
/// 连最后一层都启动不了时的底层 spawn 错误。
pub fn spawn_detached_in_dir(
    detach_helper: Option<&Path>,
    shell: &Path,
    command: &str,
    dir: &Path,
) -> io::Result<Child> {
    spawn_tiers(detach_helper, shell, command, |cmd| {
        cmd.current_dir(dir);
    })
}

/// 允许调用方先调整每一层 `Command` 的 [`spawn_detached_shell`]——同样的层级
/// 遍历、同样的下落规则、同样的 `pgid == child.id()` 不变量，但 stdio（或
/// cwd、或环境）由调用方定。
///
/// 这是给 **lifecycle hooks** 运行器用的（`docs/tools/hooks.md`）：它需要
/// `stdin` 是**管道**而不是 `/dev/null`——事件负载写在那里——再加上会话的
/// cwd 和 `*_PROJECT_DIR` 变量。hook 和别的命令一样是 shell 命令，所以不能
/// 成为那个保留控制终端、能用 `sudo` 提示符劫持 TUI 的例外；走层级链正是为了
/// 防住这一点。
///
/// `configure` 在共用 stdio 应用**之后**、spawn 之前，对每一层的 `Command`
/// 跑一次，所以它能覆盖其中任何一项。
///
/// # 错误
/// 连最后一层都启动不了时的底层 spawn 错误。
pub fn spawn_shell_with(
    detach_helper: Option<&Path>,
    command: &str,
    configure: impl Fn(&mut Command),
) -> io::Result<Child> {
    spawn_tiers(detach_helper, Path::new(DEFAULT_SHELL), command, configure)
}

/// 在 `dir` 里的 [`spawn_detached_shell`]——`!` shell 的 `/cd` 形态
/// （`docs/state/change-directory.md`）。
///
/// # 错误
/// 连最后一层都启动不了时的底层 spawn 错误。
pub fn spawn_detached_shell_in(
    detach_helper: Option<&Path>,
    command: &str,
    dir: &Path,
) -> io::Result<Child> {
    spawn_tiers(detach_helper, Path::new(DEFAULT_SHELL), command, |cmd| {
        cmd.current_dir(dir);
    })
}

/// 所有脱钩 spawn 共用的层级遍历，跑在 `shell` 下。
fn spawn_tiers<F>(
    detach_helper: Option<&Path>,
    shell: &Path,
    command: &str,
    configure: F,
) -> io::Result<Child>
where
    F: Fn(&mut Command),
{
    let order = tiers(detach_helper);
    let last = order.len().saturating_sub(1);
    for (index, tier) in order.iter().enumerate() {
        match spawn_tier(tier, shell, command, &configure) {
            Ok(child) => return Ok(child),
            // 只有“这一层不存在”才值得往下一层落；最后一层不存在则是最终
            // 错误，照常抛出。
            Err(err) if index < last && err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => return Err(err),
        }
    }
    unreachable!("tiers() 永不为空")
}

/// 用一层建好的 `Command` 去 spawn。
fn spawn_tier(
    tier: &DetachTier<'_>,
    shell: &Path,
    command: &str,
    configure: &impl Fn(&mut Command),
) -> io::Result<Child> {
    let mut cmd = command_in(tier, shell, command);
    configure(&mut cmd);
    cmd.spawn()
}

/// 杀掉 `child` 的整个进程组并回收它。这里每个子进程都经
/// [`spawn_detached_shell`] / [`spawn_shell_with`] 启动，自己领着一个组
/// （pgid == pid——脱钩层靠 `setsid`，附着层靠 `process_group(0)`），所以
/// **负 pid** 指向整棵树——命令 fork 或放到后台的进程都会被收拾，否则它们会
/// 一直握着 stdout/stderr 管道，让读线程的 join 挂住（超时就白设了）。尽力而
/// 为；错误忽略。
///
/// 本 crate `forbid` 了 `unsafe`，没法直接调 `libc::kill(-pid, …)`；改用
/// shell 的 POSIX `kill` 内建命令，它把负操作数当作进程组
/// （`sh -c "kill -KILL -<pgid>"`）。这个辅助 `sh` 在自己的组里启动，永远不会
/// 信号到自己。
///
/// `bash` 工具的超时/取消路径（`crate::exec`）和 hooks 运行器的
/// （`crate::hooks`）共用它——同一个不变量，就该用同一个收拾者，而不是两份会
/// 走偏的副本。
#[cfg(unix)]
pub fn kill_process_group(child: &mut Child) {
    let signal = format!("kill -KILL -{} 2>/dev/null", child.id());
    let _ = Command::new("sh").args(["-c", &signal]).status();
    let _ = child.kill(); // 直接子进程也收掉（已经没了就是空操作）
    let _ = child.wait();
}

/// `child` 自己退出之后，它的进程组里还留着进程吗——命令启动后丢下没管的
/// 那个（`sleep 30 &`）？这个组是命令独占的（[`kill_process_group`]），所以
/// 里面还在跑的就是 [`kill_process_group`] 马上要停掉的东西。信号 0 的探测
/// 什么都不发，但也会发现没回收的僵尸。Linux 上，在判定组还活着之前先查它们的
/// 线程：一个退出的辅助程序不算后台工作，而主线程调过 `pthread_exit` 的进程
/// 仍可能有 worker。状态读不出来时保留信号 0 的保守结论。清理并不依赖这个
/// 提示。
#[cfg(unix)]
#[must_use]
pub fn group_outlives(child: &Child) -> bool {
    let Some(raw) = i32::try_from(child.id()).ok() else {
        return false;
    };
    let Some(pgid) = rustix::process::Pid::from_raw(raw) else {
        return false;
    };
    rustix::process::test_kill_process_group(pgid).is_ok() && group_runs(child.id())
}

#[cfg(target_os = "linux")]
fn group_runs(pgid: u32) -> bool {
    group_runs_in(Path::new("/proc"), pgid)
}

/// 只有一个被完整观察到的“全组线程都退出”才能否定信号 0。消失的 stat 条目
/// 是正常的退出竞争；其他读取失败或格式错误的记录可能藏着活成员，于是保留
/// 警告。
#[cfg(target_os = "linux")]
fn group_runs_in(proc_root: &Path, pgid: u32) -> bool {
    let Ok(entries) = std::fs::read_dir(proc_root) else {
        return true;
    };
    // `ReadDir::any` 要 `&mut self`：它内部有游标。
    let mut entries = entries;
    entries.any(|entry| member_may_run(entry, pgid))
}

/// 一个 `/proc` 条目是否可能属于 `pgid` 且仍有活线程。读不到、看不全就当作
/// “可能”，宁可多留一条警告，也不漏掉真在跑的后台进程。
#[cfg(target_os = "linux")]
fn member_may_run(entry: io::Result<std::fs::DirEntry>, pgid: u32) -> bool {
    let Ok(entry) = entry else {
        return true;
    };
    if entry
        .file_name()
        .to_str()
        .and_then(|name| name.parse::<u32>().ok())
        .is_none()
    {
        return false;
    }
    let stat = match std::fs::read_to_string(entry.path().join("stat")) {
        Ok(stat) => stat,
        Err(error) => return error.kind() != io::ErrorKind::NotFound,
    };
    match crate::pty::probe::stat_group(&stat) {
        Some(group) if group != pgid => return false,
        None => return true,
        Some(_) => {}
    }
    if !thread_exited(&stat) {
        return true;
    }
    let Ok(tasks) = std::fs::read_dir(entry.path().join("task")) else {
        return true;
    };
    let mut saw_exited_thread = false;
    for task in tasks {
        let Ok(task) = task else {
            return true;
        };
        match std::fs::read_to_string(task.path().join("stat")) {
            Ok(stat) if thread_exited(&stat) => saw_exited_thread = true,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            _ => return true,
        }
    }
    // 死掉的组首进程可能让它的 task 目录不可读或为空，即使 worker 还活着。
    // 两者都不能证明组已死。
    !saw_exited_thread
}

/// stat 里的状态是不是“已退出/已死”。
#[cfg(target_os = "linux")]
fn thread_exited(stat: &str) -> bool {
    let Some((_, fields)) = stat.rsplit_once(')') else {
        return false;
    };
    matches!(fields.split_whitespace().next(), Some("Z" | "X"))
}

/// 别处没有进程表能确认组里只剩僵尸。
#[cfg(all(unix, not(target_os = "linux")))]
fn group_runs(_pgid: u32) -> bool {
    true
}

/// 非 Unix 兜底：没有进程组会比命令活得更久。
#[cfg(not(unix))]
#[must_use]
pub fn group_outlives(_child: &Child) -> bool {
    false
}

/// Windows 兜底，直到 Job Object 的接缝落地：`taskkill /T` 遍历进程树，shell
/// 的孙进程因此被停掉而不是变成孤儿；之后回收直接子进程。
/// （`CreateJobObject` + `AssignProcessToJobObject` 配
/// `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` 是下一步——
/// `docs/architecture/workspace-crates.md` 的 *Platform seam*。）
#[cfg(windows)]
pub fn kill_process_group(child: &mut Child) {
    let pid = child.id().to_string();
    let _ = Command::new("taskkill")
        .args(["/PID", &pid, "/T", "/F"])
        .status();
    let _ = child.kill();
    let _ = child.wait();
}

/// 其他非 Unix 目标没有进程组——杀掉并回收直接子进程即可。
#[cfg(all(not(unix), not(windows)))]
pub fn kill_process_group(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// 辅助模式的 `main()` 钩子：当进程以 `{exe} {DETACH_ARG} {command} [shell]`
/// 被调用时，从终端脱开并变成 `{shell} -c {command}`——没点名 shell 就是
/// `sh`——永不返回。其他任何调用形态下都是空操作。它必须在任何终端或运行时
/// 初始化**之前**跑——任何东西都不能先碰 stdin/stdout（包括不变量 1 的光标
/// 查询）。
pub fn run_detached_exec_if_requested() {
    let mut args = std::env::args_os().skip(1);
    let tty = match args.next() {
        Some(first) if first == DETACH_ARG => false,
        Some(first) if first == DETACH_TTY_ARG => true,
        _ => return,
    };
    let command = match args.next() {
        Some(command) => command,
        // 畸形的辅助调用绝不能落下去、把 TUI 启动进调用方的管道里——让这次
        // spawn 失败。
        None => {
            eprintln!("zeroth: {DETACH_ARG} requires a command");
            std::process::exit(2);
        }
    };
    let shell = args.next().unwrap_or_else(|| OsString::from(DEFAULT_SHELL));
    become_shell(&shell, &command, tty);
}

/// 从终端脱开，原地变成 shell 里的命令。
fn become_shell(shell: &OsStr, command: &OsStr, tty: bool) -> ! {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // 切断控制终端：新会话没有控制终端，于是命令打开 `/dev/tty` 会快速
        // 失败（ENXIO），而不是盖着 TUI 要提示符。尽力而为——setsid 失败就
        // 拒绝跑命令帮不了任何人，而且启动方从不把本进程变成组首进程，所以
        // 实际上总会成功。
        let _ = rustix::process::setsid();
        // TTY 模式（`docs/tools/interactive-shell.md`）：会话要回一块终端——
        // 启动方放在 stdin 上的伪终端——好让 `/dev/tty` 到达会话自己的屏幕，
        // 永远不是 TUI 的。对 fd 0 的 ioctl 不会从它读走东西。和 setsid 一样
        // 尽力而为：没有它程序仍有 stdio 的终端，只是没有 `/dev/tty`，打开时
        // 就像脱钩的一样快速失败。
        if tty {
            let _ = rustix::process::ioctl_tiocsctty(std::io::stdin());
        }
        // 原地变成 shell（同一个 pid）：父进程的 `child.id()` **就是**这个
        // shell——而且 setsid 之后，它就是组杀工具瞄准的会话 + 进程组首进程。
        let err = Command::new(shell).arg("-c").arg(command).exec();
        // exec 只在失败时返回。
        eprintln!("zeroth: failed to exec {}: {err}", shell.to_string_lossy());
        std::process::exit(127);
    }
    #[cfg(not(unix))]
    {
        // 没有控制终端可逃（非 Unix 也没有 TTY 会话）；跑命令并把退出状态
        // 原样交给等待的父进程。
        let _ = tty;
        match Command::new(shell).arg("-c").arg(command).status() {
            Ok(status) => std::process::exit(status.code().unwrap_or(1)),
            Err(err) => {
                eprintln!("zeroth: failed to run {}: {err}", shell.to_string_lossy());
                std::process::exit(127);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::{OsStr, OsString};
    use std::io::Read;
    use std::path::PathBuf;

    /// 取出 `cmd` 的程序名和参数表。
    fn parts(cmd: &Command) -> (String, Vec<OsString>) {
        let program = cmd.get_program().to_string_lossy().into_owned();
        let rest = cmd.get_args().map(OsStr::to_os_string).collect();
        (program, rest)
    }

    /// 把字面量参数表变成 `OsString` 列表，方便与 [`parts`] 比较。
    fn expect_args(args: &[&str]) -> Vec<OsString> {
        args.iter().map(OsString::from).collect()
    }

    /// 读空子进程的 stdout 管道。
    fn read_all(child: &mut Child) -> String {
        let mut text = String::new();
        child
            .stdout
            .take()
            .expect("stdout must be piped")
            .read_to_string(&mut text)
            .expect("stdout must be readable");
        text
    }

    fn tty_command(tier: &DetachTier<'_>, shell: &Path, command: &str) -> Command {
        tty_command_for(tier, shell, command).expect("the tier has a tty form")
    }

    fn helper() -> &'static Path {
        Path::new("/opt/bin/zeroth")
    }

    #[cfg(unix)]
    #[test]
    fn the_tier_order_is_setsid_helper_attached() {
        assert_eq!(
            tiers(None),
            [DetachTier::SetsidBinary, DetachTier::Attached]
        );
        assert_eq!(
            tiers(Some(helper())),
            [
                DetachTier::SetsidBinary,
                DetachTier::HelperReexec(helper()),
                DetachTier::Attached,
            ]
        );
    }

    #[test]
    fn setsid_wraps_the_shell_and_command() {
        let (program, rest) = parts(&command_for(&DetachTier::SetsidBinary, "echo hi"));
        assert_eq!(program, "setsid");
        assert_eq!(rest, expect_args(&["sh", "-c", "echo hi"]));
    }

    #[test]
    fn the_helper_tier_speaks_the_reexec_protocol() {
        // 启动方必须说出 `main()` 钩子解析的 argv 协议：`{helper} {DETACH_ARG}
        // {command}`，命令字符串原样传递。
        let (program, rest) = parts(&command_for(
            &DetachTier::HelperReexec(helper()),
            "sudo -v 'a b'",
        ));
        assert_eq!(program, "/opt/bin/zeroth");
        assert_eq!(rest, expect_args(&[DETACH_ARG, "sudo -v 'a b'"]));
    }

    #[cfg(unix)]
    #[test]
    fn tty_tiers_stop_before_the_attached_fallback() {
        // 附着的 shell 会把密码提示符交给**用户**的终端——这正是脱钩链要
        // 避免的——所以找不到脱钩路线的 TTY 会话宁可被拒绝，也不附着
        // （`docs/tools/interactive-shell.md`）。
        assert_eq!(tty_tiers(None), [DetachTier::SetsidBinary]);
        assert_eq!(
            tty_tiers(Some(helper())),
            [DetachTier::SetsidBinary, DetachTier::HelperReexec(helper()),]
        );
    }

    #[test]
    fn the_setsid_tty_tier_asks_for_the_ctty() {
        let cmd = tty_command(&DetachTier::SetsidBinary, Path::new("sh"), "python3 -q");
        let (program, rest) = parts(&cmd);
        assert_eq!(program, "setsid");
        assert_eq!(rest, expect_args(&["-c", "sh", "-c", "python3 -q"]));
    }

    #[test]
    fn the_helper_tty_tier_has_its_own_sentinel() {
        // 与 `DETACH_ARG` 分开的第二个哨兵：辅助程序据此知道 setsid 之后要把
        // stdin（伪终端）设成控制终端。
        let cmd = tty_command(
            &DetachTier::HelperReexec(helper()),
            Path::new("sh"),
            "vim notes.txt",
        );
        let (program, rest) = parts(&cmd);
        assert_eq!(program, "/opt/bin/zeroth");
        assert_eq!(rest, expect_args(&[DETACH_TTY_ARG, "vim notes.txt"]));
        assert_ne!(DETACH_ARG, DETACH_TTY_ARG);
    }

    #[test]
    fn the_attached_tier_has_no_tty_form() {
        assert!(tty_command_for(&DetachTier::Attached, Path::new("sh"), "sh").is_none());
    }

    /// 在 `path` 放一个可执行占位文件（父目录按需创建）。
    fn plant(path: &Path) {
        std::fs::create_dir_all(path.parent().expect("path has a parent")).unwrap();
        std::fs::write(path, b"#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    #[test]
    fn the_test_helper_is_found_in_both_cargo_layouts() {
        // `main()` 把自己的二进制装成辅助程序；测试二进制的 `main` 属于
        // libtest，所以测试得用 cargo 建出的那个 `zeroth`。两代布局都要认：
        // 经典 `target/<profile>/deps/` 和构建目录布局
        // `target/<profile>/build/<crate>/<hash>/out/`。
        //
        // 判据是“那里确实有一个可执行文件 zeroth”，所以这里老老实实建目录树
        // ——拿假路径断言只会测到字符串拼接，而真正会出错的是拼接之外那一步。
        let tmp = tempfile::tempdir().expect("a tempdir");
        let root = tmp.path();
        let exe = format!("zeroth{}", std::env::consts::EXE_SUFFIX);
        let built = root.join("target/debug").join(&exe);
        plant(&built);

        // 经典布局：测试二进制位于 `deps/`，二进制的副本在其上一层。
        let from_deps = root.join("target/debug/deps/zeroth-0123abcd");
        std::fs::create_dir_all(from_deps.parent().expect("deps")).unwrap();
        assert_eq!(built_binary_beside(&from_deps), Some(built.clone()));

        // 构建目录布局：从 `build/<crate>/<hash>/out/` 上跳四层。
        let nested = root.join("target/debug/build/zeroth-kernel/abc123/out/zeroth_kernel-abc123");
        std::fs::create_dir_all(nested.parent().expect("out")).unwrap();
        assert_eq!(built_binary_beside(&nested), Some(built.clone()));

        // 测试二进制旁边已有副本时，优先用它。
        let beside = root.join("bin").join(&exe);
        plant(&beside);
        assert_eq!(
            built_binary_beside(&root.join("bin/zeroth-0123abcd")),
            Some(beside)
        );

        // 上溯到 `target` 也找不到，就是没有。
        std::fs::remove_file(&built).unwrap();
        assert_eq!(built_binary_beside(&from_deps), None);
        // 连父目录都没有的路径同样给不出结果。
        assert_eq!(built_binary_beside(Path::new("/")), None);
    }

    #[test]
    fn tool_shell_takes_the_first_absolute_bash() {
        let path = OsString::from("relative:/opt/none::/usr/local/bin:/usr/bin");
        // 只把这两个位置当作已安装 bash；`/opt/none` 不存在，空项应被跳过。
        let installed_at = |candidate: &Path| {
            candidate == Path::new("/usr/local/bin/bash") || candidate == Path::new("/usr/bin/bash")
        };
        assert_eq!(
            find_on_path("bash", Some(&path), installed_at),
            Some(PathBuf::from("/usr/local/bin/bash"))
        );
        // 只搜绝对路径项：按 POSIX，空项等于当前目录；项目里埋一个 `bash`
        // 绝不该成为每条命令的运行环境。
        let anywhere = |candidate: &Path| {
            candidate == Path::new("relative/bash") || candidate == Path::new("bash")
        };
        assert_eq!(find_on_path("bash", Some(&path), anywhere), None);
        assert_eq!(find_on_path("bash", None, |_| true), None);
    }

    #[test]
    fn a_child_never_inherits_the_herdr_pane() {
        // 窗格标记属于 TUI：往里报告的嵌套 agent 会把它抢走，之后 herdr 就
        // 收不到 zeroth 的任何报告（`docs/architecture/herdr.md`）。herdr 自己
        // 的标记和 socket 则保留——那是它给弹窗准备的环境，所以其 CLI 与 agent
        // skill 仍然可用。
        let pane = OsStr::new(zeroth_model::types::PANE_ID_ENV);
        for tier in tiers(Some(helper())) {
            let cmd = command_in(&tier, Path::new("sh"), "true");
            let env: Vec<_> = cmd.get_envs().collect();
            assert!(env.contains(&(pane, None)), "{tier:?}: {env:?}");
            let herdr_keys = [
                zeroth_model::types::HERDR_ENV,
                zeroth_model::types::SOCKET_PATH_ENV,
            ];
            assert!(
                !env.iter()
                    .any(|(name, _)| herdr_keys.contains(&name.to_string_lossy().as_ref())),
                "{tier:?}: {env:?}"
            );
        }
    }

    #[test]
    fn every_tier_runs_the_shell_it_is_handed() {
        let bash = Path::new("/usr/bin/bash");
        let (program, rest) = parts(&command_in(&DetachTier::SetsidBinary, bash, "echo hi"));
        assert_eq!(program, "setsid");
        assert_eq!(rest, expect_args(&["/usr/bin/bash", "-c", "echo hi"]));

        let (program, rest) = parts(&command_in(&DetachTier::Attached, bash, "echo hi"));
        assert_eq!(program, "/usr/bin/bash");
        assert_eq!(rest, expect_args(&["-c", "echo hi"]));

        // 辅助程序还要知道该变成哪个 shell——作为第三个参数；普通的 `sh`
        // 永远不需要，所以 `!` shell 的协议保持不变。
        let (_, rest) = parts(&command_in(
            &DetachTier::HelperReexec(helper()),
            bash,
            "echo hi",
        ));
        assert_eq!(rest, expect_args(&[DETACH_ARG, "echo hi", "/usr/bin/bash"]));
        let (_, rest) = parts(&command_in(
            &DetachTier::HelperReexec(helper()),
            Path::new("sh"),
            "echo hi",
        ));
        assert_eq!(rest, expect_args(&[DETACH_ARG, "echo hi"]));
    }

    #[test]
    fn every_tty_tier_runs_the_shell_it_is_handed() {
        let bash = Path::new("/usr/bin/bash");
        let (program, rest) = parts(&tty_command(&DetachTier::SetsidBinary, bash, "python3 -q"));
        assert_eq!(program, "setsid");
        assert_eq!(
            rest,
            expect_args(&["-c", "/usr/bin/bash", "-c", "python3 -q"])
        );

        let (_, rest) = parts(&tty_command(
            &DetachTier::HelperReexec(helper()),
            bash,
            "vim",
        ));
        assert_eq!(rest, expect_args(&[DETACH_TTY_ARG, "vim", "/usr/bin/bash"]));
    }

    #[test]
    fn the_tool_shell_understands_bash_syntax() {
        // 工具名承诺的语义（`docs/tools/bash-tools.md`）：`[[ ]]`、花括号展开
        // 和 `source` 都是 bash 语法；dash（Debian、Ubuntu、Kali 的 `/bin/sh`）
        // 三样都不认。
        if tool_shell() == Path::new(DEFAULT_SHELL) {
            return; // 本机没有 bash，退回的是老 shell
        }
        let mut child = spawn_detached_in(
            None,
            tool_shell(),
            "[[ 1 == 1 ]] && echo {1..3}; source /dev/null && echo sourced",
        )
        .expect("detached spawn succeeds");
        let output = read_all(&mut child);
        let _ = child.wait();
        assert_eq!(output, "1 2 3\nsourced\n");
    }

    #[test]
    fn the_attached_tier_is_plain_sh() {
        let (program, rest) = parts(&command_for(&DetachTier::Attached, "echo hi"));
        assert_eq!(program, "sh");
        assert_eq!(rest, expect_args(&["-c", "echo hi"]));
    }

    #[test]
    fn spawn_shell_with_can_hand_back_a_stdin_pipe() {
        // hooks 运行器的全部要求：共用的 stdin 是 `/dev/null`，而 `configure`
        // 必须能把它换成管道——负载就写在管道里。让 `cat` 往返一行，证明管道
        // 真实存在且抵达了命令。
        use std::io::Write;
        let payload = "{\"hook_event_name\":\"PreToolUse\"}";
        let mut child = spawn_shell_with(None, "cat", |cmd| {
            cmd.stdin(Stdio::piped());
        })
        .expect("shell spawns");
        child
            .stdin
            .take()
            .expect("configure requested a stdin pipe")
            .write_all(payload.as_bytes())
            .expect("the payload is written");
        let output = child.wait_with_output().expect("the child exits");
        assert!(output.status.success());
        assert_eq!(String::from_utf8_lossy(&output.stdout), payload);
    }

    #[test]
    fn spawn_shell_with_applies_cwd_and_environment() {
        let dir = std::env::temp_dir();
        let probe = "seen";
        let mut child = spawn_shell_with(None, "pwd; printf '%s' \"$HOOK_PROBE\"", |cmd| {
            cmd.current_dir(&dir).env("HOOK_PROBE", probe);
        })
        .expect("shell spawns");
        let output = read_all(&mut child);
        let _ = child.wait();
        assert!(
            output.contains(probe),
            "HOOK_PROBE must reach the child: {output:?}"
        );
    }

    #[test]
    fn a_detached_child_still_reads_eof_on_stdin() {
        // 其他子进程的体验不能变：读 stdin 应立刻看到 EOF，而不是阻塞。
        let mut child = spawn_detached_shell(None, "cat; echo done").expect("detached spawn");
        let output = read_all(&mut child);
        let _ = child.wait();
        assert_eq!(output.trim(), "done");
    }

    #[test]
    fn the_attached_tier_really_runs() {
        // 不止 argv 形状：最后一招必须真能 spawn 并带回退出码（`exit 7`
        // 什么都不写，所以等状态时不会卡在被接管的 stdio 上）。
        let status = command_for(&DetachTier::Attached, "exit 7")
            .status()
            .expect("attached spawn runs");
        assert_eq!(status.code(), Some(7));
    }

    /// 整条链真正的产物：命令跑在**自己的会话**里（会话首进程的 `/proc`
    /// session 字段等于自己的 pid）——只有脱钩 spawn 能给出这一点，也正是这次
    /// 修复的意义。读取 `/proc/$$/stat` 的 session 字段：comm 括号之后第 4 个
    /// 记号（`… (comm) state ppid pgrp session …`；pgrp 是第 3 个，附着层里也
    /// 等于 `$$`，只有 session 能区分两者），再与 `$$` 比较。
    #[cfg(target_os = "linux")]
    #[test]
    fn a_detached_command_is_a_session_leader() {
        let mut child = spawn_detached_shell(
            test_detach_helper(),
            r#"stat=$(cat /proc/$$/stat); rest=${stat##*) }; set -- $rest; [ "$4" = "$$" ] && echo LEADER || echo MEMBER"#,
        )
        .expect("detached spawn succeeds");
        let output = read_all(&mut child);
        let _ = child.wait();
        assert_eq!(
            output.trim(),
            "LEADER",
            "detached commands must lead their own session with no controlling tty"
        );
    }

    /// 命令的 stdout 和**退出状态**要穿过 `setsid`/`sh` 各层。`setsid`（它
    /// 从不以组首进程身份启动）原地 exec `sh`；若包装器改成 fork 再 wait，
    /// 退出码就会被吞掉，模型读到的 `Exit code: N` 框架随之出错。
    #[test]
    fn output_and_exit_status_survive_the_chain() {
        let mut child = spawn_detached_shell(None, "echo hi; exit 7").expect("detached spawn");
        let output = read_all(&mut child);
        let status = child.wait().expect("child exits");
        assert_eq!(output.trim(), "hi");
        assert_eq!(status.code(), Some(7), "exit status crosses every tier");
    }

    /// 启动一个 python3 夹具；机器上没有 python3 时返回 `None`（测试跳过）。
    #[cfg(target_os = "linux")]
    fn python_fixture(script: &str) -> Option<Child> {
        use std::os::unix::process::CommandExt;
        match Command::new("python3")
            .args(["-c", script])
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
        {
            Ok(child) => Some(child),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => panic!("python3 fixture failed to start: {error}"),
        }
    }

    /// 读到夹具打印的 `ready` 行。
    #[cfg(target_os = "linux")]
    fn await_ready(child: &mut Child) -> String {
        use std::io::{BufRead, BufReader};
        let mut line = String::new();
        BufReader::new(child.stdout.take().expect("piped output"))
            .read_line(&mut line)
            .expect("fixture announces readiness");
        line
    }

    /// 给夹具的 stdin 写一个字节，放它继续跑。
    #[cfg(target_os = "linux")]
    fn release(child: &mut Child, why: &str) {
        use std::io::Write;
        child
            .stdin
            .take()
            .expect("piped input")
            .write_all(b"x")
            .unwrap_or_else(|error| panic!("{why}: {error}"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_zombie_only_group_has_no_work_left() {
        // 让僵尸的父进程活在原组之外，好让测试自己回收它，而不是丢给 init。
        // 那时 child.id() 指向的组里只剩这个尚未回收的子进程。
        let script = r"import os, sys
parent = os.fork()
if parent == 0:
    os._exit(0)
os.setpgid(0, os.getpgid(os.getppid()))
os.waitid(os.P_PID, parent, os.WEXITED | os.WNOWAIT)
print('ready', flush=True)
sys.stdin.buffer.read(1)
os.waitpid(parent, 0)
";
        let Some(mut child) = python_fixture(script) else {
            return;
        };
        let ready = await_ready(&mut child);
        let outlives = group_outlives(&child);
        release(&mut child, "let the parent reap its child");
        let status = child.wait().expect("fixture exits");
        assert_eq!(ready, "ready\n", "fixture reached the zombie-only state");
        assert!(
            status.success(),
            "fixture cleaned up after itself: {status}"
        );
        assert!(!outlives, "a group of zombies has no work left to stop");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_live_worker_outlives_its_exited_main_thread() {
        use std::time::{Duration, Instant};

        let script = r"import ctypes, os, sys, threading
def worker():
    print('ready', flush=True)
    sys.stdin.buffer.read(1)
    os._exit(0)
threading.Thread(target=worker).start()
ctypes.CDLL(None).pthread_exit(None)
";
        let Some(mut child) = python_fixture(script) else {
            return;
        };
        let ready = await_ready(&mut child);
        // 等到组首进程的主线程真正走到 pthread_exit（仍可能有活 worker）。
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut main_exited = false;
        while Instant::now() < deadline {
            let stat = std::fs::read_to_string(format!("/proc/{}/stat", child.id()))
                .expect("fixture stays alive");
            if thread_exited(&stat) {
                main_exited = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let outlives = group_outlives(&child);
        release(&mut child, "let the worker finish");
        let status = child.wait().expect("fixture exits");
        assert_eq!(ready, "ready\n");
        assert!(
            status.success(),
            "fixture cleaned up after itself: {status}"
        );
        assert!(main_exited, "main thread reached pthread_exit");
        assert!(
            outlives,
            "an exited main thread must not end its still-running workers"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn unreadable_group_evidence_counts_as_running() {
        let proc_root = tempfile::tempdir().expect("proc fixture");
        let process = proc_root.path().join("11");
        let task = process.join("task/11");
        let root = proc_root.path();
        std::fs::create_dir_all(&task).expect("create the task directory");

        // comm 里可以出现空格和右括号。
        let exited = "11 (helper ) name) Z 1 55 55 0";
        std::fs::write(process.join("stat"), exited).expect("write the process stat");
        std::fs::write(task.join("stat"), exited).expect("write the task stat");
        let runs = |pgid| group_runs_in(root, pgid);
        assert!(!runs(55), "a fully exited group is gone");
        assert!(!runs(66), "a foreign pgid is not this group");

        std::fs::write(task.join("stat"), "11 (helper) S 1 55 55 0").expect("write a live task");
        assert!(runs(55), "a live task keeps the group alive");

        std::fs::write(task.join("stat"), "unreadable fields").expect("write a broken task stat");
        assert!(runs(55), "unparsable task state counts as alive");

        // 用目录顶替 stat 文件，即使 root 也读不出来——比 chmod 造的权限夹具
        // 可靠。
        std::fs::remove_file(task.join("stat")).expect("drop the task stat");
        std::fs::create_dir(task.join("stat")).expect("put a directory where stat was");
        assert!(runs(55), "unreadable task stat counts as alive");

        std::fs::remove_dir_all(process.join("task")).expect("hide the task directory");
        assert!(runs(55), "missing task directory counts as alive");
        std::fs::create_dir(process.join("task")).expect("create an empty task directory");
        assert!(runs(55), "an empty task directory still counts as alive");

        std::fs::remove_file(process.join("stat")).expect("drop the process stat");
        std::fs::create_dir(process.join("stat")).expect("put a directory where stat was");
        assert!(runs(55), "unreadable process stat counts as alive");
        assert!(runs(55), "a missing /proc root counts as alive");
    }

    /// 脱钩层里同样 pgid == `child.id()`，所以 `kill -KILL -pgid` 能收拾放到
    /// 后台的孙进程——每个调用方的组杀和 Ctrl+B 收养都依赖这个不变量。
    /// `sleep 30 & wait` 让 `sleep` 握着管道；组杀必须干脆地结束它。
    #[cfg(unix)]
    #[test]
    fn the_group_kill_reaps_a_background_grandchild() {
        let mut child = spawn_detached_shell(None, "sleep 30 & wait").expect("detached spawn");
        let start = std::time::Instant::now();
        kill_process_group(&mut child);
        assert!(
            start.elapsed() < std::time::Duration::from_secs(5),
            "the entire process group must die on kill -pgid"
        );
    }
}
