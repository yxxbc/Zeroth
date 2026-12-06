//! 权限门的后端半边（`docs/state/permissions.md`）：把一次工具调用变成提示框展示的
//! [`PermissionRequest`]，并让工具线程阻塞到用户作答。
//!
//! 这是边界代码——构造 `edit`/`write` 预览意味着读取它将要改动的文件——但预览本身
//! 与完成后的单元格用的是同一套纯渲染
//! （[`zeroth_tools::render_numbered_content`] /
//! [`render_numbered_diff`]），所以提示里展示的就是结果单元格里会出现的东西。

use tokio::sync::mpsc::UnboundedSender;

use crate::hooks::{HookPermissionVerdict, HookSink};
use crate::permission::{
    Approval, CHECK_FAILED_AGAIN_DISPLAY, CHECK_FAILED_AGAIN_RESULT, CHECK_FAILED_DISPLAY,
    CHECK_FAILED_RESULT, CLASSIFIER_ALLOWED_NOTE, ClassifierVerdict, PermissionDecision,
    PermissionGate, PermissionKind, PermissionMode, PermissionRequest, UNATTENDED_DISPLAY,
    UNATTENDED_RESULT, classifier_denial_result, classifier_denied_display, denial_result,
    denied_display, explain_display, explain_result,
};
use crate::stream::{CancelToken, StreamEvent};
use zeroth_tools::{
    self, BashArgs, EditArgs, SessionArgs, ToolCallRequest, WriteArgs, render_numbered_content,
    render_numbered_diff,
};

/// 一个等待中的请求被整轮取消时使用的展示文本与模型文本——调用从未运行，事件又发往
/// 已换掉的通道，所以它只会是一个格式正确的占位符。
const CANCELLED_DISPLAY: &str = "Interrupted by user";

/// **自动模式分类器**接缝（[`approve_call`] 的 `classify` 参数）：拿到请求（命令在
/// `target`，模型写的说明在 `detail`）后返回安全判定；分类器自身失败（网络问题、
/// 回复无法解析）时返回 `Err`，退回普通提示。真实实现是
/// [`crate::classifier::SafetyClassifier`]，测试注入脚本。（显式生命周期让 trait
/// object 便于借用——裸别名会默认成 `'static`，拒绝后端栈上的闭包。）
pub type ClassifyCommand<'a> = dyn Fn(&PermissionRequest) -> Result<ClassifierVerdict, String> + 'a;

/// 运行中的 shell 会话要执行的命令，供提示里那行暗色说明使用
/// （`docs/tools/interactive-shell.md`）。`None` 表示没有会话响应这个 id，既没处
/// 输入，也没什么可批准。
pub type DescribeTool<'a> = dyn Fn(&str) -> Option<String> + 'a;

/// `call` 需要用户批准什么；工具无需批准时返回 `None`——`read`、未知工具，或一个
/// 根本应用不了的 `edit`（它不碰文件就会失败，没什么可批的）。`id` 留空，由调用方
/// 从门里盖章。
///
/// 对**已存在**文件的 `write` 算 [`PermissionKind::Edit`]：展示 diff，和它将产出的
/// `Updated {path} (+A -D)` 单元格一模一样。
#[must_use]
pub fn permission_request(
    call: &ToolCallRequest,
    agent: Option<&str>,
    describe: Option<&DescribeTool<'_>>,
) -> Option<PermissionRequest> {
    permission_request_in(call, agent, describe, None)
}

/// 带会话 `/cd` 目录的 [`permission_request`]（`docs/state/change-directory.md`）：
/// `remember` 预览要指向调用真正会运行的那个目录的项目记忆文件，而不是进程还停在的
/// 启动目录。
#[must_use]
pub fn permission_request_in(
    call: &ToolCallRequest,
    agent: Option<&str>,
    describe: Option<&DescribeTool<'_>>,
    work_dir: Option<&std::path::Path>,
) -> Option<PermissionRequest> {
    let agent = agent.map(str::to_string);
    match call.name.as_str() {
        "write" => write_request(call, agent),
        "edit" => edit_request(call, agent),
        // 模型自己的记忆写入（`docs/state/agent-memory.md` *What the model may
        // write*）：它改的是工作树里的文件，所以像 `edit` 一样发问——`Edit` 种类，
        // 正文是新行。`auto`/`edit` 下不问就执行，`manual` 下问一次，完全沿用
        // `write`/`edit` 已有的那张表。只写项目文件；用户文件从不经工具调用写入。
        crate::agent_memory::REMEMBER_TOOL_NAME => remember_request(call, agent, work_dir),
        "bash" => bash_request(call, agent),
        // 往运行中的会话里键入，和命令一样要问（`docs/tools/bash-tools.md`）——键入
        // 进去的东西同样会执行。`bashwait`、`bashkill`、`bashlist` 永不发问：等待
        // 只读，kill 结束的是模型自己起的命令（↓ 管理器里的停止也不问），list 只
        // 列名字——所以它们按名字落到下面的无提示分支。
        zeroth_tools::BASH_SEND_TOOL => {
            let args: zeroth_tools::SendArgs = zeroth_tools::parse_args(&call.arguments).ok()?;
            let mut request = session_request(&args.session_id, &args.input, agent, describe)?;
            request.call_id = Some(call.id.clone());
            Some(request)
        }
        // 旧工具：只有真的要键入内容时才问。
        zeroth_tools::BASH_SESSION_TOOL_NAME => {
            let args: SessionArgs = zeroth_tools::parse_args(&call.arguments).ok()?;
            let mut request = session_request(
                &args.session_id,
                args.input.as_deref().unwrap_or_default(),
                agent,
                describe,
            )?;
            request.call_id = Some(call.id.clone());
            Some(request)
        }
        _ => None,
    }
}

/// `write` 的请求：已有文件展示 diff（并按 `Edit` 计），新文件展示带编号的正文。
fn write_request(call: &ToolCallRequest, agent: Option<String>) -> Option<PermissionRequest> {
    let args: WriteArgs = zeroth_tools::parse_args(&call.arguments).ok()?;
    let old = std::fs::read_to_string(&args.path).ok();
    let (kind, body) = match &old {
        Some(old) => (
            PermissionKind::Edit,
            render_numbered_diff(&zeroth_tools::diff_lines(old, &args.content)),
        ),
        None => (
            PermissionKind::Write,
            render_numbered_content(&args.content),
        ),
    };
    Some(PermissionRequest {
        id: String::new(),
        call_id: Some(call.id.clone()),
        kind,
        target: args.path,
        body,
        detail: None,
        agent,
        agent_id: None,
    })
}

/// `edit` 的请求：正文是这次编辑实际会造成的 diff；应用不了就没什么可问的。
fn edit_request(call: &ToolCallRequest, agent: Option<String>) -> Option<PermissionRequest> {
    let args: EditArgs = zeroth_tools::parse_args(&call.arguments).ok()?;
    let old = std::fs::read_to_string(&args.path).ok()?;
    let result =
        zeroth_tools::apply_edit(&old, &args.old_string, &args.new_string, args.replace_all)
            .ok()?;
    Some(PermissionRequest {
        id: String::new(),
        call_id: Some(call.id.clone()),
        kind: PermissionKind::Edit,
        target: args.path,
        body: render_numbered_diff(&zeroth_tools::diff_lines(&old, &result.new_content)),
        detail: None,
        agent,
        agent_id: None,
    })
}

/// `remember` 的请求：先校验条目，再定位目标文件，正文是追加后的 diff。
fn remember_request(
    call: &ToolCallRequest,
    agent: Option<String>,
    work_dir: Option<&std::path::Path>,
) -> Option<PermissionRequest> {
    let args: zeroth_tools::RememberArgs = zeroth_tools::parse_args(&call.arguments).ok()?;
    let fact = args.fact.trim();
    // 没什么可批的——执行器会拒绝它，也就没有提示可弹。
    if crate::agent_memory::check_entry(fact).is_err() {
        return None;
    }
    let cwd = work_dir
        .map(std::path::Path::to_path_buf)
        .or_else(|| std::env::current_dir().ok())?;
    let (scope, path, subject) =
        crate::agent_memory::resolve_remember_target(args.scope.as_deref(), &cwd).ok()?;
    let old = std::fs::read_to_string(&path).unwrap_or_default();
    let section = args
        .section
        .as_deref()
        .filter(|section| scope.sections().contains(section))
        .unwrap_or(scope.free_form_section());
    let updated = crate::agent_memory::append_entry(&old, scope, &subject, section, fact);
    Some(PermissionRequest {
        id: String::new(),
        call_id: Some(call.id.clone()),
        kind: PermissionKind::Edit,
        target: path.display().to_string(),
        body: render_numbered_diff(&zeroth_tools::diff_lines(&old, &updated)),
        detail: None,
        agent,
        agent_id: None,
    })
}

/// `bash` 的请求：命令进 `target`，模型写的说明去 `detail`（空白说明丢掉）。
fn bash_request(call: &ToolCallRequest, agent: Option<String>) -> Option<PermissionRequest> {
    let args: BashArgs = zeroth_tools::parse_args(&call.arguments).ok()?;
    Some(PermissionRequest {
        id: String::new(),
        call_id: Some(call.id.clone()),
        kind: PermissionKind::Bash,
        target: args.command,
        body: String::new(),
        detail: args
            .description
            .map(|description| description.trim().to_string())
            .filter(|description| !description.is_empty()),
        agent,
        agent_id: None,
    })
}

/// 往会话 `id` 里键入 `input` 要问用户什么——什么都没键入、或只按了一个单独的
/// Ctrl+C（那是中断，不运行任何东西）时为 `None`；没有会话响应这个 id 时也是
/// `None`（没处输入，自然没什么可批准）。
fn session_request(
    id: &str,
    input: &str,
    agent: Option<String>,
    describe: Option<&DescribeTool<'_>>,
) -> Option<PermissionRequest> {
    let parts = crate::pty::keys::parse_input(input);
    if parts.is_empty() || crate::pty::keys::is_interrupt(&parts) {
        return None;
    }
    let id = id.trim().to_string();
    let command = match describe {
        Some(describe) => Some(describe(&id)?),
        None => None,
    };
    Some(PermissionRequest {
        id: String::new(),
        call_id: None,
        kind: PermissionKind::Session,
        target: id,
        body: crate::pty::keys::display_input(input),
        detail: command,
        agent,
        agent_id: None,
    })
}

/// [`crate::agent::run_agent`] 的 `approve` 接缝：先看会话规则，规则没覆盖时弹出
/// 提示并**阻塞本线程**，直到用户作答（或整轮被取消）。
///
/// [`PermissionMode::Auto`] 下，规则没覆盖的 shell 命令或会话输入交给**分类器**
/// 而不是用户（`docs/state/permissions.md`）：允许的判定会执行调用，并在单元格上
/// 带 [`CLASSIFIER_ALLOWED_NOTE`]；拒绝则用分类器给的理由同时填两份文本；分类器
/// *失败*则落到下面的普通提示——除非整轮在它返回前已被取消，那就像被收割的门
/// 等待一样收场。
///
/// 没有 `gate` 时——`ZEROTH_PERMISSIONS` 关闭，或嵌入方直接构造了后端——每个调用
/// 都放行，与功能出现之前完全一样。
#[must_use]
#[allow(clippy::too_many_arguments)] // the gate's full seam set (docs/tools/hooks.md)
pub fn approve_call(
    gate: Option<&PermissionGate>,
    classify: Option<&ClassifyCommand<'_>>,
    describe: Option<&DescribeTool<'_>>,
    hooks: &dyn HookSink,
    force_ask: bool,
    tx: &UnboundedSender<StreamEvent>,
    cancel: &CancelToken,
    agent: Option<&str>,
    call: &ToolCallRequest,
    secrets: Option<&zeroth_model::secrets::SecretRegistry>,
) -> Approval {
    approve_call_in(
        gate, classify, describe, hooks, force_ask, tx, cancel, agent, call, secrets, None,
    )
}

/// 收集 `calls` 中需要自动模式分类器做网络检查的 [`PermissionRequest`]（去重后）
/// ——也就是既没被长期规则覆盖、也没走 `reads_only` 快路径的 `Bash`/`Session`
/// 调用。
#[must_use]
pub fn collect_batch_classifier_requests(
    gate: Option<&PermissionGate>,
    describe: Option<&DescribeTool<'_>>,
    calls: &[ToolCallRequest],
    secrets: Option<&zeroth_model::secrets::SecretRegistry>,
    work_dir: Option<&std::path::Path>,
) -> Vec<PermissionRequest> {
    let Some(gate) = gate else {
        return Vec::new();
    };
    if gate.mode() != PermissionMode::Auto || calls.len() < 2 {
        return Vec::new();
    }
    let cwd = work_dir
        .map(std::path::Path::to_path_buf)
        .or_else(|| std::env::current_dir().ok());
    let mut requests: Vec<PermissionRequest> = Vec::new();
    for call in calls {
        let expanded = match secrets.map(|secrets| crate::secret_exec::expand_call(secrets, call)) {
            Some(Ok(expanded)) => expanded,
            Some(Err(_)) => continue,
            None => None,
        };
        let Some(mut request) =
            permission_request_in(expanded.as_ref().unwrap_or(call), None, describe, work_dir)
        else {
            continue;
        };
        if let Some(secrets) = secrets {
            crate::secret_exec::redact_request(secrets, &mut request);
        }
        if !matches!(request.kind, PermissionKind::Bash | PermissionKind::Session)
            || gate.allows(&request)
            || (request.kind == PermissionKind::Bash && reads_only(&request.target, cwd.as_deref()))
        {
            continue;
        }
        let duplicate = requests.iter().any(|existing| {
            existing.kind == request.kind
                && existing.target == request.target
                && existing.body == request.body
        });
        if !duplicate {
            requests.push(request);
        }
    }
    requests
}

/// 带会话 `/cd` 目录的 [`approve_call`]（`docs/state/change-directory.md`）：
/// `remember` 预览和自动模式的只读快路径都要看调用真正会运行的那个目录，而不是
/// 进程还停在的启动目录。`None` 保持进程 cwd，也就是每个测试和嵌入方拿到的形态。
#[must_use]
#[allow(clippy::too_many_arguments)] // the gate's full seam set (docs/tools/hooks.md)
pub fn approve_call_in(
    gate: Option<&PermissionGate>,
    classify: Option<&ClassifyCommand<'_>>,
    describe: Option<&DescribeTool<'_>>,
    hooks: &dyn HookSink,
    force_ask: bool,
    tx: &UnboundedSender<StreamEvent>,
    cancel: &CancelToken,
    agent: Option<&str>,
    call: &ToolCallRequest,
    secrets: Option<&zeroth_model::secrets::SecretRegistry>,
    work_dir: Option<&std::path::Path>,
) -> Approval {
    let Some(gate) = gate else {
        return Approval::Allow;
    };
    // 预览的是真正会运行的那次调用：`old_string` 里带占位符的 `edit` 只有展开后
    // 才应用得上，而预览不出来的调用根本不会发问。提示、白名单和分类器随后读到的
    // 内容会再脱敏回占位符——调用触碰的文件里可能本来就存着值
    // （docs/state/secrets.md）。
    let expanded = match secrets.map(|secrets| crate::secret_exec::expand_call(secrets, call)) {
        // 占位符指向不存在的密钥：这次调用一点都不能跑，也就没什么可问的——在这里
        // 就定下的拒绝，不会被作答与执行之间新保存的密钥抢走。
        Some(Err(refusal)) => {
            return reject(
                refusal.clone(),
                refusal,
                crate::stream::ToolErrorKind::ToolError,
            );
        }
        Some(Ok(expanded)) => expanded,
        None => None,
    };
    // 快路径：Master 模式（且未强制发问）下 write/edit 从不弹提示，于是跳过读文件
    // 和计算带编号的 diff 预览。
    if !force_ask
        && gate.mode() == PermissionMode::Master
        && matches!(call.name.as_str(), "write" | "edit")
    {
        return Approval::Allow;
    }
    let Some(mut request) =
        permission_request_in(expanded.as_ref().unwrap_or(call), agent, describe, work_dir)
    else {
        return Approval::Allow;
    };
    if let Some(secrets) = secrets {
        crate::secret_exec::redact_request(secrets, &mut request);
    }
    // `PreToolUse` hook 的 `permissionDecision: "ask"` 意思是*把这件事交给用户*
    // ——所以这次调用跳过长期白名单，这正是 hook 这么说的意义
    // （`docs/tools/hooks.md`）。
    if !force_ask && gate.allows(&request) {
        return Approval::Allow;
    }
    // 能证明只读的命令不经过自动模式的分类器——的只读快路径
    // （docs/state/permissions.md）：不往返、不花 token、也不加提示，和 `read`
    // 工具自己的姿态一致。它和长期规则站在同一层，回答的是同一个问题“这个能不
    // 问就跑吗”，只是不用模型；强制发问仍然发问，会问的模式继续问——被跳过的只是
    // 自动模式那台机器审查器。
    if !force_ask
        && gate.mode() == PermissionMode::Auto
        && request.kind == PermissionKind::Bash
        && reads_only(&request.target, resolve_work_dir(work_dir).as_deref())
    {
        return Approval::Allow;
    }
    // `PermissionRequest`（docs/tools/hooks.md）恰好站在自动模式分类器的位置——
    // 长期规则之后、用户之前——因为它回答的是同一个问题：*这个能不问就跑吗？*
    // 弃权的 hook 原样落到分类器，再落到提示。
    match hooks.permission_request(call, cancel) {
        Some(HookPermissionVerdict::Allow { note }) => return Approval::AllowNoted { note },
        Some(HookPermissionVerdict::Deny { display, result }) => {
            return reject(display, result, crate::stream::ToolErrorKind::HookBlocked);
        }
        None => {}
    }
    // ……然后是分类器：`ask` 意味着*由人决定*（的 ask 连
    // bypassPermissions 都能压过），所以自动模式的机器审查器连同白名单一起跳过，
    // 调用直接去提示。上面的 PermissionRequest hook 仍然先作答——用户配置的裁决者
    // 压过强制发问，和参考实现里的权限对话框一致。
    let mut check_failed = false;
    if !force_ask
        && gate.mode() == PermissionMode::Auto
        && matches!(request.kind, PermissionKind::Bash | PermissionKind::Session)
        && let Some(classify) = classify
    {
        match classify(&request) {
            Ok(ClassifierVerdict { allow: true, .. }) => {
                return Approval::AllowNoted {
                    note: CLASSIFIER_ALLOWED_NOTE.to_string(),
                };
            }
            Ok(ClassifierVerdict { reason, .. }) => {
                let reason = Some(reason.trim()).filter(|reason| !reason.is_empty());
                return reject(
                    classifier_denied_display(reason),
                    classifier_denial_result(reason),
                    crate::stream::ToolErrorKind::ClassifierDenied,
                );
            }
            // 分类途中的 Esc 像被收割的门等待一样收场——绝不把提示弹进正在拆除的
            // 回合。
            Err(_) if cancel.is_cancelled() => return cancelled(),
            // 分类器失败（网络、回复无法解析）：退回问用户——安全姿态，也是离线
            // 仍能用的姿态。没人可问时，下面的拒绝说的是“检查失败”，而不是“判定
            // 拒绝”。
            Err(_) => check_failed = true,
        }
    }
    // 没人可问——无头运行（docs/cli/headless.md）：凡是不需要人就能决定的事情
    // 上面都已经说过，所以调用在这里、在提示存在之前就被拒绝——不发请求、不等待、
    // 也不发 `Notification`，因为根本没展示给任何人看。门把这次拒绝留给运行报告。
    if gate.refuses_unattended(|| crate::permission::UnattendedRefusal {
        request: request.clone(),
        tool_name: call.name.clone(),
        tool_use_id: call.id.clone(),
        tool_input: call.arguments.clone(),
    }) {
        return unattended_rejection(gate, &request, check_failed);
    }
    request.id = gate.next_id();
    // `Notification(permission_prompt)` 等屏幕上出现提示（docs/tools/hooks.md）：
    // 真正有人被问到的时刻——先于分类器咨询的 `PermissionRequest` 说不出来——是
    // 循环打开提示的时候，不是现在：请求可能排在另一个后面，在那里被无声地解决。
    // 在请求发出之前注册，循环才无法抢先打开它。
    if let Some(notify) = hooks.permission_prompt(call, cancel) {
        gate.on_shown(&request.id, notify);
    }
    let _ = tx.send(StreamEvent::Permission(request.clone()));
    let decision = gate.wait(&request.id, &|| cancel.is_cancelled());
    // 提示从没展示过的东西，随提示一起丢掉。
    gate.forget_shown(&request.id);
    resolve_decision(gate, &request, decision)
}

/// 会话的 `/cd` 目录，回退到进程 cwd——自动模式只读快路径的判定基准。
fn resolve_work_dir(work_dir: Option<&std::path::Path>) -> Option<std::path::PathBuf> {
    work_dir
        .map(std::path::Path::to_path_buf)
        .or_else(|| std::env::current_dir().ok())
}

/// 组装一个红色结局。
fn reject(display: String, result: String, kind: crate::stream::ToolErrorKind) -> Approval {
    Approval::Reject {
        display,
        result,
        kind,
    }
}

/// 整轮被收割时的结局——什么都没跑。
fn cancelled() -> Approval {
    reject(
        CANCELLED_DISPLAY.to_string(),
        denial_result(None),
        crate::stream::ToolErrorKind::Interrupted,
    )
}

/// 无人值守的门拒绝调用时的文本：没失败就是普通拒绝；检查失败过一次则邀请模型
/// 重试一次，之后叫停。
fn unattended_rejection(
    gate: &PermissionGate,
    request: &PermissionRequest,
    check_failed: bool,
) -> Approval {
    let (display, result) = if !check_failed {
        (UNATTENDED_DISPLAY, UNATTENDED_RESULT)
    } else if gate.first_check_failure(request) {
        // 检查失败不是判定：调用可以重试一次……
        (CHECK_FAILED_DISPLAY, CHECK_FAILED_RESULT)
    } else {
        // ……之后模型被告知停下。
        (CHECK_FAILED_AGAIN_DISPLAY, CHECK_FAILED_AGAIN_RESULT)
    };
    reject(
        display.to_string(),
        result.to_string(),
        crate::stream::ToolErrorKind::ApprovalRequired,
    )
}

/// 把用户（或取消）的决定翻译成 [`Approval`]。
fn resolve_decision(
    gate: &PermissionGate,
    request: &PermissionRequest,
    decision: Option<PermissionDecision>,
) -> Approval {
    match decision {
        Some(PermissionDecision::Approve) => Approval::Allow,
        Some(PermissionDecision::ApproveAlways) => {
            gate.remember(request);
            Approval::Allow
        }
        // Tab 修正后的拒绝：键入的指示同时进两份文本——单元格第二行（转录里唯一
        // 的记录）和模型的工具结果（docs/state/permissions.md）。
        Some(PermissionDecision::Deny(feedback)) => reject(
            denied_display(request, feedback.as_deref()),
            denial_result(feedback.as_deref()),
            crate::stream::ToolErrorKind::Rejected,
        ),
        Some(PermissionDecision::Explain) => reject(
            explain_display(),
            explain_result(request),
            crate::stream::ToolErrorKind::Rejected,
        ),
        // 收割等待线程的那次取消（Esc、`/clear`、退出）同样如此：什么都不跑。
        // 回合正在拆除，这些文本只会落到一条被放弃的通道上。
        None => cancelled(),
    }
}

/// `command` 在 `cwd` 里运行时能否证明只读
/// （[`zeroth_fs::read_only::is_read_only`]）——上面自动模式的快路径。唯一的例外
/// 是字面看不出来的：目录按**裸仓库**布局时，那个目录自己的 `config` 决定任何
/// git 命令实际跑什么（`core.fsmonitor`），所以它像任何无法担保的命令一样交给
/// 分类器。
fn reads_only(command: &str, cwd: Option<&std::path::Path>) -> bool {
    if !zeroth_fs::read_only::is_read_only(command) || mentions_sensitive_data(command) {
        return false;
    }
    let runs_git = command.split_whitespace().any(|word| word == "git");
    !(runs_git && cwd.is_some_and(looks_like_bare_repo))
}

/// 命令是否点到了分类器要保护的那类数据：私钥、云凭据、token 存储、dotenv 文件、
/// 环境本身。对其中之一的 cat/base64/strings 读取*词法上只读*，却绝不安全——自动
/// 模式的快路径会跳过分类器“绝不读 `~/.ssh`”的规则（`prompts/classifier.md`），
/// 被提示注入的模型就可能读出一份密钥，再通过被允许的网络调用送出去。漏判是分类器
/// 的职责；这里只拆掉最容易的绕过。
fn mentions_sensitive_data(command: &str) -> bool {
    const NEEDLES: &[&str] = &[
        ".ssh",
        "id_rsa",
        "id_ed25519",
        "authorized_keys",
        ".aws",
        ".azure",
        ".config/gcloud",
        ".kube",
        ".docker/config",
        ".netrc",
        ".npmrc",
        ".pypirc",
        ".git-credentials",
        ".gnupg",
        ".password-store",
        ".env",
        "keychain",
        "/etc/shadow",
        "api_key",
        "api-key",
        "secret",
        "password",
        "credential",
        "token=",
    ];
    let lower = command.to_ascii_lowercase();
    if NEEDLES.iter().any(|needle| lower.contains(needle)) {
        return true;
    }
    command
        .split_whitespace()
        .any(|word| matches!(word, "env" | "printenv"))
}

/// `dir` 是否按裸 git 仓库布局——`HEAD` 文件挨着 `objects/` 或 `refs/`，且没有工作
/// 树那种常规的 `.git/HEAD`。
fn looks_like_bare_repo(dir: &std::path::Path) -> bool {
    if dir.join(".git").join("HEAD").is_file() {
        return false;
    }
    dir.join("HEAD").is_file() && (dir.join("objects").is_dir() || dir.join("refs").is_dir())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::hooks::NoHooks;

    fn invoke(name: &str, payload: &str) -> ToolCallRequest {
        ToolCallRequest {
            id: "c".to_string(),
            name: name.to_string(),
            arguments: payload.to_string(),
        }
    }

    #[test]
    fn the_read_only_fast_path_skips_sensitive_data() {
        for command in [
            "cat ~/.ssh/id_rsa",
            "base64 ~/.aws/credentials",
            "cat .env",
            "printenv",
            "echo $OPENAI_API_KEY",
        ] {
            assert!(
                !reads_only(command, None),
                "{command} must go to the classifier"
            );
        }
        assert!(reads_only("cat src/main.rs", None));
        assert!(reads_only("ls -la", None));
    }

    #[test]
    fn a_remember_call_that_cannot_be_write_asks_nothing() {
        // 被拒的条目（`check_entry`）无需发问就定了：执行器反正会拒绝它，给一次
        // 永远不会发生的写入展示 diff，等于问一个没有内容的问题
        // （`docs/state/agent-memory.md`）。
        assert!(
            permission_request(
                &invoke("remember", r#"{"fact":"https://x.test/a"}"#),
                None,
                None
            )
            .is_none()
        );
        assert!(permission_request(&invoke("remember", r#"{"fact":"   "}"#), None, None).is_none());
    }

    #[test]
    fn a_read_never_asks() {
        assert!(permission_request(&invoke("read", r#"{"path":"a.txt"}"#), None, None).is_none());
        assert!(permission_request(&invoke("nonsense", "{}"), None, None).is_none());
    }

    #[test]
    fn a_bash_call_carries_the_command_and_its_description() {
        let prompt = permission_request(
            &invoke(
                "bash",
                r#"{"command":"python3 script.py","description":"Run it"}"#,
            ),
            None,
            None,
        )
        .expect("a command asks");
        assert_eq!(prompt.kind, PermissionKind::Bash);
        assert_eq!(prompt.target, "python3 script.py");
        assert_eq!(prompt.detail.as_deref(), Some("Run it"));
        assert!(prompt.body.is_empty(), "the command is its own body");
        // 空白说明等于没有说明。
        let bare = permission_request(
            &invoke("bash", r#"{"command":"ls","description":"  "}"#),
            Some("general-purpose"),
            None,
        )
        .unwrap();
        assert_eq!(bare.detail, None);
        assert_eq!(bare.agent.as_deref(), Some("general-purpose"));
    }

    #[test]
    fn a_write_to_a_new_file_previews_its_numbered_contents() {
        let scratch = tempfile::tempdir().unwrap();
        let file_path = scratch.path().join("hello.py");
        let payload = serde_json::json!({
            "path": file_path.to_str().unwrap(),
            "content": "one\ntwo\n",
        });
        let prompt =
            permission_request(&invoke("write", &payload.to_string()), None, None).unwrap();
        assert_eq!(prompt.kind, PermissionKind::Write);
        assert_eq!(prompt.body, "1 one\n2 two");
        assert!(!file_path.exists(), "asking must not write anything");
    }

    #[test]
    fn a_write_over_an_existing_file_previews_the_diff_instead() {
        // 结果单元格会是一份 `Updated … (+A -D)` 的 diff，所以提示也展示同样的东西，
        // 而不是整个新文件。
        let scratch = tempfile::tempdir().unwrap();
        let file_path = scratch.path().join("hello.py");
        std::fs::write(&file_path, "one\ntwo\n").unwrap();
        let payload = serde_json::json!({
            "path": file_path.to_str().unwrap(),
            "content": "one\nTWO\n",
        });
        let prompt =
            permission_request(&invoke("write", &payload.to_string()), None, None).unwrap();
        assert_eq!(prompt.kind, PermissionKind::Edit);
        assert!(prompt.body.contains("-two"), "got {}", prompt.body);
        assert!(prompt.body.contains("+TWO"), "got {}", prompt.body);
        assert_eq!(
            std::fs::read_to_string(&file_path).unwrap(),
            "one\ntwo\n",
            "asking must not change the file"
        );
    }

    #[test]
    fn an_edit_previews_the_diff_it_would_apply() {
        let scratch = tempfile::tempdir().unwrap();
        let file_path = scratch.path().join("script.py");
        std::fs::write(&file_path, "alpha\nbeta\ngamma\n").unwrap();
        let payload = serde_json::json!({
            "path": file_path.to_str().unwrap(),
            "old_string": "beta",
            "new_string": "BETA",
        });
        let prompt = permission_request(&invoke("edit", &payload.to_string()), None, None).unwrap();
        assert_eq!(prompt.kind, PermissionKind::Edit);
        assert!(prompt.body.contains("-beta"), "got {}", prompt.body);
        assert!(prompt.body.contains("+BETA"), "got {}", prompt.body);
        assert_eq!(
            std::fs::read_to_string(&file_path).unwrap(),
            "alpha\nbeta\ngamma\n",
            "asking must not change the file"
        );
    }

    #[test]
    fn an_edit_that_cannot_apply_is_not_worth_asking_about() {
        // 它会在不碰文件的情况下以可恢复错误失败，没什么可批的，也没有 diff 可展示。
        let scratch = tempfile::tempdir().unwrap();
        let file_path = scratch.path().join("script.py");
        std::fs::write(&file_path, "alpha\n").unwrap();
        let payload = serde_json::json!({
            "path": file_path.to_str().unwrap(),
            "old_string": "nowhere",
            "new_string": "x",
        });
        assert!(permission_request(&invoke("edit", &payload.to_string()), None, None).is_none());
        // 编辑一个不存在的文件同样如此。
        let missing = serde_json::json!({
            "path": scratch.path().join("gone.py").to_str().unwrap(),
            "old_string": "a",
            "new_string": "b",
        });
        assert!(permission_request(&invoke("edit", &missing.to_string()), None, None).is_none());
    }

    #[test]
    fn no_gate_means_every_call_runs_as_before() {
        let (outbox, mut inbox) = tokio::sync::mpsc::unbounded_channel();
        let answer = approve_call(
            None,
            None,
            None,
            &NoHooks,
            false,
            &outbox,
            &CancelToken::new(),
            None,
            &invoke("bash", r#"{"command":"rm -rf /"}"#),
            None,
        );
        assert_eq!(answer, Approval::Allow);
        assert!(inbox.try_recv().is_err(), "and nothing is asked");
    }

    #[test]
    fn an_allow_listed_call_never_reaches_the_prompt() {
        let (outbox, mut inbox) = tokio::sync::mpsc::unbounded_channel();
        let door = PermissionGate::new();
        let call = invoke("bash", r#"{"command":"cargo test"}"#);
        door.remember(&permission_request(&call, None, None).unwrap());
        assert_eq!(
            approve_call(
                Some(&door),
                None,
                None,
                &NoHooks,
                false,
                &outbox,
                &CancelToken::new(),
                None,
                &call,
                None
            ),
            Approval::Allow
        );
        assert!(inbox.try_recv().is_err(), "no prompt was raised");
    }

    #[test]
    fn a_file_write_in_manual_mode_still_asks() {
        let (outbox, mut inbox) = tokio::sync::mpsc::unbounded_channel();
        let door = door_with(crate::permission::PermissionMode::Manual);
        let stop = CancelToken::new();
        let call = invoke(
            "write",
            r#"{"path":"/home/user/proj/main.rs","content":"fn main() {}"}"#,
        );
        let handle = {
            let (door, outbox, stop, call) =
                (door.clone(), outbox.clone(), stop.clone(), call.clone());
            std::thread::spawn(move || {
                approve_call(
                    Some(&door),
                    None,
                    None,
                    &NoHooks,
                    false,
                    &outbox,
                    &stop,
                    None,
                    &call,
                    None,
                )
            })
        };
        let event = loop {
            if let Ok(event) = inbox.try_recv() {
                break event;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        let StreamEvent::Permission(prompt) = event else {
            panic!("expected a permission prompt, got {event:?}");
        };
        assert_eq!(prompt.target, "/home/user/proj/main.rs");
        door.resolve(&prompt.id, PermissionDecision::Approve);
        assert_eq!(handle.join().unwrap(), Approval::Allow);
    }

    #[test]
    fn a_forced_ask_still_prompts_for_a_temporary_file_write() {
        // PreToolUse hook 的 `permissionDecision: "ask"` 意思是*由人决定*——它压过
        // 长期白名单（docs/tools/hooks.md）。
        let file_path = std::env::temp_dir().join("notes.md");
        let (outbox, mut inbox) = tokio::sync::mpsc::unbounded_channel();
        let door = PermissionGate::new();
        let stop = CancelToken::new();
        stop.cancel(); // reap the wait at once — we only care that it waits
        let answer = approve_call(
            Some(&door),
            None,
            None,
            &NoHooks,
            true,
            &outbox,
            &stop,
            None,
            &invoke(
                "write",
                &serde_json::json!({"path": file_path, "content": "scratch"}).to_string(),
            ),
            None,
        );
        assert!(matches!(answer, Approval::Reject { .. }), "{answer:?}");
        assert!(inbox.try_recv().is_ok(), "the prompt was raised");
    }

    #[test]
    fn a_request_is_raised_and_the_posted_decision_comes_back() {
        let (outbox, mut inbox) = tokio::sync::mpsc::unbounded_channel();
        let door = PermissionGate::new();
        let stop = CancelToken::new();
        let call = invoke("bash", r#"{"command":"python3 script.py"}"#);
        let handle = {
            let (door, outbox, stop, call) =
                (door.clone(), outbox.clone(), stop.clone(), call.clone());
            std::thread::spawn(move || {
                approve_call(
                    Some(&door),
                    None,
                    None,
                    &NoHooks,
                    false,
                    &outbox,
                    &stop,
                    None,
                    &call,
                    None,
                )
            })
        };
        // 事件里带着请求 id；按这个 id 作答就能解除阻塞。
        let event = loop {
            if let Ok(event) = inbox.try_recv() {
                break event;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        let StreamEvent::Permission(prompt) = event else {
            panic!("expected a permission prompt, got {event:?}");
        };
        assert_eq!(prompt.target, "python3 script.py");
        door.resolve(&prompt.id, PermissionDecision::ApproveAlways);
        assert_eq!(handle.join().unwrap(), Approval::Allow);
        // ……而选项 2 记住了这个范围，所以下一次完全相同的调用不再发问。
        assert_eq!(
            approve_call(
                Some(&door),
                None,
                None,
                &NoHooks,
                false,
                &outbox,
                &stop,
                None,
                &call,
                None
            ),
            Approval::Allow
        );
    }

    /// 一个按触发顺序记录权限事件的 sink，
    /// 并用固定脚本回答 `PermissionRequest`。它的通知器记录的是真正运行的时刻——
    /// 提示上屏之后——而不是被交出去的时候。
    #[derive(Debug, Default)]
    struct LoggingHooks {
        reply: Option<HookPermissionVerdict>,
        log: Arc<std::sync::Mutex<Vec<String>>>,
    }

    impl LoggingHooks {
        fn log(&self) -> Vec<String> {
            self.log.lock().expect("not poisoned").clone()
        }
    }

    impl HookSink for LoggingHooks {
        fn permission_request(
            &self,
            call: &ToolCallRequest,
            _cancel: &CancelToken,
        ) -> Option<HookPermissionVerdict> {
            self.log.lock().unwrap().push(format!("prompt {}", call.id));
            self.reply.clone()
        }

        fn permission_prompt(
            &self,
            call: &ToolCallRequest,
            _cancel: &CancelToken,
        ) -> Option<crate::permission::OnShown> {
            let log = Arc::clone(&self.log);
            let line = format!("prompt {}", call.id);
            Some(Box::new(move || log.lock().unwrap().push(line)))
        }
    }

    #[test]
    fn a_permission_request_hooks_deny_is_a_hook_block() {
        // hook 代替用户作答（docs/tools/hooks.md）：这次拒绝属于 hook，没有问任何人
        // （docs/state/rollout-records.md）。
        let call = invoke("bash", r#"{"command":"make deploy"}"#);
        let deny = LoggingHooks {
            reply: Some(HookPermissionVerdict::Deny {
                display: "Blocked by PermissionRequest hook: no deploys".to_string(),
                result: "Blocked by PermissionRequest hook: no deploys".to_string(),
            }),
            ..LoggingHooks::default()
        };
        let (answer, prompted) = observe_prompt(&PermissionGate::new(), &deny, &call, true);
        assert!(!prompted);
        assert!(
            matches!(
                answer,
                Approval::Reject {
                    kind: crate::stream::ToolErrorKind::HookBlocked,
                    ..
                }
            ),
            "{answer:?}"
        );
    }

    #[test]
    fn asking_for_an_explanation_instead_is_the_users_no() {
        // Ctrl+E 作答但不运行调用：它没跑，是因为用户没让它跑
        // （docs/state/permissions.md）。
        let (outbox, mut inbox) = tokio::sync::mpsc::unbounded_channel();
        let door = door_with(crate::permission::PermissionMode::Manual);
        let stop = CancelToken::new();
        let call = invoke("bash", r#"{"command":"make deploy"}"#);
        let handle = {
            let (door, outbox, stop, call) =
                (door.clone(), outbox.clone(), stop.clone(), call.clone());
            std::thread::spawn(move || {
                approve_call(
                    Some(&door),
                    None,
                    None,
                    &NoHooks,
                    false,
                    &outbox,
                    &stop,
                    None,
                    &call,
                    None,
                )
            })
        };
        let prompt = loop {
            if let Ok(StreamEvent::Permission(prompt)) = inbox.try_recv() {
                break prompt;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        door.resolve(&prompt.id, PermissionDecision::Explain);
        let answer = handle.join().unwrap();
        assert!(
            matches!(
                answer,
                Approval::Reject {
                    kind: crate::stream::ToolErrorKind::Rejected,
                    ..
                }
            ),
            "{answer:?}"
        );
    }

    /// 带着 `hooks` 把 `call` 交给 `door`，一旦弹出提示就批准——`show` 为真时
    /// 先像循环打开提示那样标记为上屏——返回批准结果以及是否弹过提示。
    fn observe_prompt(
        door: &PermissionGate,
        hooks: &LoggingHooks,
        call: &ToolCallRequest,
        show: bool,
    ) -> (Approval, bool) {
        let (outbox, mut inbox) = tokio::sync::mpsc::unbounded_channel();
        let stop = CancelToken::new();
        std::thread::scope(|scope| {
            let handle = scope.spawn(|| {
                approve_call(
                    Some(door),
                    None,
                    None,
                    hooks,
                    false,
                    &outbox,
                    &stop,
                    None,
                    call,
                    None,
                )
            });
            let started = std::time::Instant::now();
            let mut prompted = false;
            while !handle.is_finished() {
                if let Ok(StreamEvent::Permission(prompt)) = inbox.try_recv() {
                    prompted = true;
                    if show {
                        door.mark_shown(&prompt.id);
                    }
                    door.resolve(&prompt.id, PermissionDecision::Approve);
                }
                assert!(
                    started.elapsed() < std::time::Duration::from_secs(5),
                    "the answer never settled"
                );
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            (handle.join().unwrap(), prompted)
        })
    }

    #[test]
    fn a_shown_prompt_notifies_and_a_decided_call_does_not() {
        // 的 Notification(permission_prompt) 意味着真正有人在被问：
        // 它在提示上屏之后才触发——此时 PermissionRequest 已经表过态——
        // 而 hook 或白名单决定的调用没有人被问，
        // 因此绝不触发（`docs/tools/hooks.md`）。
        let call = invoke("bash", r#"{"command":"make deploy"}"#);
        let asked = LoggingHooks::default();
        let (answer, prompted) = observe_prompt(&PermissionGate::new(), &asked, &call, true);
        assert_eq!(answer, Approval::Allow);
        assert!(prompted);
        assert_eq!(asked.log(), ["prompt c", "prompt c"]);

        let decided = LoggingHooks {
            reply: Some(HookPermissionVerdict::Allow {
                note: "Allowed by hook".to_string(),
            }),
            ..LoggingHooks::default()
        };
        let (_, prompted) = observe_prompt(&PermissionGate::new(), &decided, &call, true);
        assert!(!prompted);
        assert_eq!(decided.log(), ["prompt c"], "nobody was asked");

        let door = PermissionGate::new();
        door.remember(&permission_request(&call, None, None).unwrap());
        let covered = LoggingHooks::default();
        let (_, prompted) = observe_prompt(&door, &covered, &call, true);
        assert!(!prompted);
        assert!(covered.log().is_empty(), "{:?}", covered.log());
    }

    #[test]
    fn a_prompt_answered_before_it_shows_never_notifies() {
        // 它在一个提示占着屏幕时排队，随后又从队列里被解决——新规则覆盖了它、
        // 它的代理被停、或一次 Esc——提示从未上屏，也就没人被问
        // （`docs/tools/hooks.md`）；此后门里也不为它留任何东西。
        let call = invoke("bash", r#"{"command":"make deploy"}"#);
        let queued = LoggingHooks::default();
        let door = PermissionGate::new();
        let (answer, prompted) = observe_prompt(&door, &queued, &call, false);
        assert_eq!(answer, Approval::Allow);
        assert!(prompted, "the prompt was raised");
        assert_eq!(queued.log(), ["prompt c"]);
        door.mark_shown("perm_0");
        assert_eq!(queued.log(), ["prompt c"], "nothing was left to fire late");
    }

    #[test]
    fn a_rejection_carries_the_short_cell_text_and_the_long_instruction() {
        let (outbox, mut inbox) = tokio::sync::mpsc::unbounded_channel();
        let door = door_with(crate::permission::PermissionMode::Manual);
        let stop = CancelToken::new();
        let scratch = tempfile::tempdir().unwrap();
        let file_path = scratch.path().join("hello.py");
        let payload = serde_json::json!({ "path": file_path.to_str().unwrap(), "content": "x\n" });
        let call = invoke("write", &payload.to_string());
        let handle = {
            let (door, outbox, stop, call) =
                (door.clone(), outbox.clone(), stop.clone(), call.clone());
            std::thread::spawn(move || {
                approve_call(
                    Some(&door),
                    None,
                    None,
                    &NoHooks,
                    false,
                    &outbox,
                    &stop,
                    None,
                    &call,
                    None,
                )
            })
        };
        let prompt = loop {
            if let Ok(StreamEvent::Permission(prompt)) = inbox.try_recv() {
                break prompt;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        door.resolve(
            &prompt.id,
            PermissionDecision::Deny(Some("use pathlib".to_string())),
        );
        let Approval::Reject {
            display,
            result,
            kind,
        } = handle.join().unwrap()
        else {
            panic!("expected a rejection");
        };
        // 用户说了不（docs/state/rollout-records.md）。
        assert_eq!(kind, crate::stream::ToolErrorKind::Rejected);
        // Tab 键入的指示同时进两份文本：单元格第二行（转录里唯一的记录）
        // 和模型的工具结果。
        assert_eq!(
            display,
            "User rejected write to hello.py\nInstructions: use pathlib"
        );
        assert!(result.contains("use pathlib"), "got {result}");
    }

    // ===== 交互会话输入（docs/tools/interactive-shell.md） =====

    #[test]
    fn typing_into_a_session_asks_with_its_command_beside_the_input() {
        let describe = |key: &str| (key == "b7x2k9m1q").then(|| "python3".to_string());
        let prompt = permission_request(
            &invoke(
                "bash_session",
                r#"{"session_id":"b7x2k9m1q","input":"print(1)\n"}"#,
            ),
            Some("general-purpose"),
            Some(&describe),
        )
        .expect("typing asks");
        assert_eq!(prompt.kind, PermissionKind::Session);
        assert_eq!(prompt.target, "b7x2k9m1q");
        assert_eq!(prompt.body, "print(1)⏎", "the input as the cell shows it");
        assert_eq!(prompt.detail.as_deref(), Some("python3"));
        assert_eq!(prompt.agent.as_deref(), Some("general-purpose"));
        // 先键入再 kill：键入这一步仍然要问。
        assert!(
            permission_request(
                &invoke(
                    "bash_session",
                    r#"{"session_id":"b7x2k9m1q","input":"q","kill":true}"#
                ),
                None,
                Some(&describe),
            )
            .is_some()
        );
    }

    #[test]
    fn waiting_ending_and_interrupting_a_session_never_ask() {
        // 什么都没键入：等待只读，kill 结束的是模型自己起的命令，
        // 单独的 Ctrl+C 只是中断——和 ↓ 管理器里的停止一样，
        // 都不问。
        let describe = |_: &str| Some("python3".to_string());
        for payload in [
            r#"{"session_id":"b1"}"#,
            r#"{"session_id":"b1","input":""}"#,
            r#"{"session_id":"b1","kill":true}"#,
            r#"{"session_id":"b1","input":"<C-c>"}"#,
        ] {
            assert!(
                permission_request(&invoke("bash_session", payload), None, Some(&describe))
                    .is_none(),
                "{payload}"
            );
        }
        // 没有会话响应这个 id 就没有可输入之处：
        // 执行器会拒绝调用，也就没什么可批的。
        let nobody = |_: &str| None;
        assert!(
            permission_request(
                &invoke("bash_session", r#"{"session_id":"bnope","input":"y\n"}"#),
                None,
                Some(&nobody),
            )
            .is_none()
        );
    }

    #[test]
    fn auto_mode_classifies_session_input() {
        let (outbox, mut inbox) = tokio::sync::mpsc::unbounded_channel();
        let door = door_with(crate::permission::PermissionMode::Auto);
        let describe = |_: &str| Some("bash -i".to_string());
        let classify = |prompt: &PermissionRequest| {
            assert_eq!(prompt.kind, PermissionKind::Session);
            assert_eq!(prompt.body, "rm -rf ~⏎");
            Ok(ClassifierVerdict {
                allow: false,
                reason: "deletes the home directory".to_string(),
            })
        };
        let answer = approve_call(
            Some(&door),
            Some(&classify),
            Some(&describe),
            &NoHooks,
            false,
            &outbox,
            &CancelToken::new(),
            None,
            &invoke(
                "bash_session",
                r#"{"session_id":"b1","input":"rm -rf ~\n"}"#,
            ),
            None,
        );
        assert!(
            matches!(answer, Approval::Reject { .. }),
            "typed commands meet the classifier like run ones: {answer:?}"
        );
        assert!(inbox.try_recv().is_err(), "the user was never asked");
    }

    // ===== 无人值守的门：无头运行（docs/cli/headless.md） =====

    /// 在 `door` 上对单次调用跑 `approve_call`。无人值守的门必须不等任何人就作答，
    /// 所以一旦回归到弹提示就会卡住：看门狗在几秒后取消本轮，
    /// 把卡死变成一条失败的断言（`Interrupted by user`）。
    fn settle(
        door: &PermissionGate,
        classify: Option<&ClassifyCommand<'_>>,
        force_ask: bool,
        call: &ToolCallRequest,
    ) -> (Approval, bool) {
        let (outbox, mut inbox) = tokio::sync::mpsc::unbounded_channel();
        let stop = CancelToken::new();
        let watchdog = stop.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(5));
            watchdog.cancel();
        });
        let answer = approve_call(
            Some(door),
            classify,
            None,
            &NoHooks,
            force_ask,
            &outbox,
            &stop,
            None,
            call,
            None,
        );
        let raised = matches!(inbox.try_recv(), Ok(StreamEvent::Permission(_)));
        (answer, raised)
    }

    fn headless_gate(mode: crate::permission::PermissionMode) -> PermissionGate {
        let door = door_with(mode);
        door.set_unattended();
        door
    }

    fn refusal_approval() -> Approval {
        Approval::Reject {
            display: UNATTENDED_DISPLAY.to_string(),
            result: UNATTENDED_RESULT.to_string(),
            // 没有人在场可问（docs/state/rollout-records.md）。
            kind: crate::stream::ToolErrorKind::ApprovalRequired,
        }
    }

    #[test]
    fn an_unattended_gate_refuses_what_it_would_ask_and_raises_no_prompt() {
        let door = headless_gate(crate::permission::PermissionMode::Manual);
        let rm = invoke("bash", r#"{"command":"rm -rf build"}"#);
        assert_eq!(settle(&door, None, false, &rm), (refusal_approval(), false));
        let refusals = door.take_unattended_refusals();
        assert_eq!(refusals.len(), 1, "{refusals:?}");
        assert_eq!(refusals[0].request.kind, PermissionKind::Bash);
        assert_eq!(refusals[0].request.target, "rm -rf build");
        // 模型发起时的原样调用——`permission_denials` 报告的内容。
        assert_eq!(refusals[0].tool_name, "bash");
        assert_eq!(refusals[0].tool_use_id, "c");
        assert_eq!(refusals[0].tool_input, r#"{"command":"rm -rf build"}"#);
    }

    #[test]
    fn an_unattended_gate_still_runs_what_needs_nobody() {
        use crate::permission::PermissionMode;
        // 交互式保存下来的规则。
        let door = headless_gate(PermissionMode::Manual);
        door.seed_commands(["cargo test".to_string()], std::iter::empty());
        let test = invoke("bash", r#"{"command":"cargo test"}"#);
        assert_eq!(settle(&door, None, false, &test), (Approval::Allow, false));
        // 自动模式的只读快路径，以及分类器的放行。
        let door = headless_gate(PermissionMode::Auto);
        let ls = invoke("bash", r#"{"command":"ls"}"#);
        assert_eq!(settle(&door, None, false, &ls), (Approval::Allow, false));
        let allow = |_: &PermissionRequest| {
            Ok(ClassifierVerdict {
                allow: true,
                reason: String::new(),
            })
        };
        let make = invoke("bash", r#"{"command":"make"}"#);
        assert_eq!(
            settle(&door, Some(&allow), false, &make),
            (
                Approval::AllowNoted {
                    note: CLASSIFIER_ALLOWED_NOTE.to_string()
                },
                false
            )
        );
        // Master 模式运行一切。
        let door = headless_gate(PermissionMode::Master);
        let rm = invoke("bash", r#"{"command":"rm -rf build"}"#);
        assert_eq!(settle(&door, None, false, &rm), (Approval::Allow, false));
        assert!(door.take_unattended_refusals().is_empty());
    }

    #[test]
    fn an_unattended_gate_refuses_a_forced_ask_and_a_failed_classifier() {
        use crate::permission::{
            CHECK_FAILED_AGAIN_DISPLAY, CHECK_FAILED_AGAIN_RESULT, CHECK_FAILED_DISPLAY,
            CHECK_FAILED_RESULT, PermissionMode,
        };
        // hook 的 `ask` 意味着由人决定——而这里没有人。
        let door = headless_gate(PermissionMode::Manual);
        door.seed_commands(["cargo test".to_string()], std::iter::empty());
        let test = invoke("bash", r#"{"command":"cargo test"}"#);
        assert_eq!(
            settle(&door, None, true, &test),
            (refusal_approval(), false)
        );
        // 检查失败不是判定：TUI 在这里退回发问，
        // 而模型可以重试一次……
        let door = headless_gate(PermissionMode::Auto);
        let broken = |_: &PermissionRequest| Err("offline".to_string());
        let make = invoke("bash", r#"{"command":"make"}"#);
        let failed = |display: &str, result: &str| {
            (
                Approval::Reject {
                    display: display.to_string(),
                    result: result.to_string(),
                    kind: crate::stream::ToolErrorKind::ApprovalRequired,
                },
                false,
            )
        };
        assert_eq!(
            settle(&door, Some(&broken), false, &make),
            failed(CHECK_FAILED_DISPLAY, CHECK_FAILED_RESULT)
        );
        // ……若检查再次失败就被告知停下，
        // 于是持续失败的检查永远不会把它困在循环里。
        for _ in 0..2 {
            assert_eq!(
                settle(&door, Some(&broken), false, &make),
                failed(CHECK_FAILED_AGAIN_DISPLAY, CHECK_FAILED_AGAIN_RESULT)
            );
        }
        // 另一条命令有自己的重试机会。
        let test = invoke("bash", r#"{"command":"make test"}"#);
        assert_eq!(
            settle(&door, Some(&broken), false, &test),
            failed(CHECK_FAILED_DISPLAY, CHECK_FAILED_RESULT)
        );
        // 每次尝试都报告成一次没有运行的调用。
        assert_eq!(door.take_unattended_refusals().len(), 4);
    }

    // ===== 自动模式分类器（docs/state/permissions.md） =====

    /// 预先设为 `mode` 的门，外加每个 approve 测试都要用的管道。
    fn door_with(mode: crate::permission::PermissionMode) -> PermissionGate {
        let door = PermissionGate::new();
        door.set_mode(mode);
        door
    }

    #[test]
    fn auto_mode_runs_a_classifier_allowed_command_with_the_note() {
        let (outbox, mut inbox) = tokio::sync::mpsc::unbounded_channel();
        let door = door_with(crate::permission::PermissionMode::Auto);
        let classify = |prompt: &PermissionRequest| {
            assert_eq!(prompt.target, "cargo test");
            assert_eq!(prompt.detail.as_deref(), Some("Run the tests"));
            Ok(ClassifierVerdict {
                allow: true,
                reason: "runs the project's tests".to_string(),
            })
        };
        let answer = approve_call(
            Some(&door),
            Some(&classify),
            None,
            &NoHooks,
            false,
            &outbox,
            &CancelToken::new(),
            None,
            &invoke(
                "bash",
                r#"{"command":"cargo test","description":"Run the tests"}"#,
            ),
            None,
        );
        assert_eq!(
            answer,
            Approval::AllowNoted {
                note: CLASSIFIER_ALLOWED_NOTE.to_string(),
            }
        );
        assert!(inbox.try_recv().is_err(), "the user was never asked");
    }

    #[test]
    fn auto_mode_runs_a_read_only_command_without_the_classifier() {
        // 的只读快路径（docs/state/permissions.md）：
        // 能证明只读的命令不需要机器审查器——不往返、不花 token——
        // 也不加提示，与 `read` 工具自己的姿态一致。
        let (outbox, mut inbox) = tokio::sync::mpsc::unbounded_channel();
        let door = door_with(crate::permission::PermissionMode::Auto);
        let classify = |_: &PermissionRequest| -> Result<ClassifierVerdict, String> {
            panic!("a read-only command must not reach the classifier")
        };
        for command in [
            "ls -la",
            "grep -rn todo src",
            "git status",
            "cat README.md | head -20",
        ] {
            let payload = serde_json::json!({ "command": command }).to_string();
            let answer = approve_call(
                Some(&door),
                Some(&classify),
                None,
                &NoHooks,
                false,
                &outbox,
                &CancelToken::new(),
                None,
                &invoke("bash", &payload),
                None,
            );
            assert_eq!(answer, Approval::Allow, "{command}");
        }
        assert!(inbox.try_recv().is_err(), "the user was never asked");
    }

    #[test]
    fn auto_mode_still_classifies_what_is_not_provably_read_only() {
        let (outbox, _rx) = tokio::sync::mpsc::unbounded_channel();
        let door = door_with(crate::permission::PermissionMode::Auto);
        let consulted = std::cell::Cell::new(0);
        let classify = |_: &PermissionRequest| {
            consulted.set(consulted.get() + 1);
            Ok(ClassifierVerdict {
                allow: true,
                reason: String::new(),
            })
        };
        for command in [
            "ls > listing.txt",
            "ls *.rs",
            "find . -delete",
            "cd x && git log",
        ] {
            let payload = serde_json::json!({ "command": command }).to_string();
            let _ = approve_call(
                Some(&door),
                Some(&classify),
                None,
                &NoHooks,
                false,
                &outbox,
                &CancelToken::new(),
                None,
                &invoke("bash", &payload),
                None,
            );
        }
        assert_eq!(consulted.get(), 4, "each one went to the classifier");
    }

    #[test]
    fn the_read_only_fast_path_belongs_to_auto_mode_alone() {
        // manual 对每条命令都问，edit 也对每条命令都问——
        // 这是用户选定的姿态；被跳过的只有自动模式那台机器审查器。
        for mode in [
            crate::permission::PermissionMode::Manual,
            crate::permission::PermissionMode::Edit,
        ] {
            let (outbox, mut inbox) = tokio::sync::mpsc::unbounded_channel();
            let door = door_with(mode);
            let stop = CancelToken::new();
            let handle = {
                let (door, outbox, stop) = (door.clone(), outbox.clone(), stop.clone());
                std::thread::spawn(move || {
                    approve_call(
                        Some(&door),
                        None,
                        None,
                        &NoHooks,
                        false,
                        &outbox,
                        &stop,
                        None,
                        &invoke("bash", r#"{"command":"ls -la"}"#),
                        None,
                    )
                })
            };
            let prompt = loop {
                if let Ok(StreamEvent::Permission(prompt)) = inbox.try_recv() {
                    break prompt;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            };
            assert_eq!(prompt.target, "ls -la", "{mode:?} asked");
            door.resolve(&prompt.id, PermissionDecision::Approve);
            assert_eq!(handle.join().unwrap(), Approval::Allow);
        }
    }

    #[test]
    fn a_forced_ask_outranks_the_read_only_fast_path() {
        // `PreToolUse` hook 的 `ask` 意味着由人决定（docs/tools/hooks.md）。
        let (outbox, mut inbox) = tokio::sync::mpsc::unbounded_channel();
        let door = door_with(crate::permission::PermissionMode::Auto);
        let stop = CancelToken::new();
        let handle = {
            let (door, outbox, stop) = (door.clone(), outbox.clone(), stop.clone());
            std::thread::spawn(move || {
                approve_call(
                    Some(&door),
                    None,
                    None,
                    &NoHooks,
                    true,
                    &outbox,
                    &stop,
                    None,
                    &invoke("bash", r#"{"command":"ls -la"}"#),
                    None,
                )
            })
        };
        let prompt = loop {
            if let Ok(StreamEvent::Permission(prompt)) = inbox.try_recv() {
                break prompt;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        door.resolve(&prompt.id, PermissionDecision::Approve);
        assert_eq!(handle.join().unwrap(), Approval::Allow);
    }

    #[test]
    fn a_git_read_in_a_directory_laid_out_as_a_bare_repository_is_no_fast_path() {
        // 裸仓库自己的 `config` 能打开任何 git 命令都会运行的程序
        // （`core.fsmonitor`），所以在这种目录里，一次 `git` 读取
        // 并不能证明只读——这是移植过来的 防护。
        let bare = tempfile::tempdir().unwrap();
        std::fs::write(bare.path().join("HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::create_dir(bare.path().join("objects")).unwrap();
        std::fs::create_dir(bare.path().join("refs")).unwrap();
        assert!(!reads_only("git status", Some(bare.path())));
        assert!(
            reads_only("ls -la", Some(bare.path())),
            "only git is affected"
        );

        let work = tempfile::tempdir().unwrap();
        std::fs::create_dir(work.path().join(".git")).unwrap();
        std::fs::write(work.path().join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(
            work.path().join("HEAD"),
            "a file that happens to be named HEAD",
        )
        .unwrap();
        std::fs::create_dir(work.path().join("objects")).unwrap();
        assert!(
            reads_only("git status", Some(work.path())),
            "a working tree with a real .git is an ordinary repository"
        );
        assert!(reads_only("git status", None), "no cwd to inspect");
    }

    #[test]
    fn auto_mode_rejects_a_classifier_denied_command_with_the_reason() {
        let (outbox, mut inbox) = tokio::sync::mpsc::unbounded_channel();
        let door = door_with(crate::permission::PermissionMode::Auto);
        let classify = |_: &PermissionRequest| {
            Ok(ClassifierVerdict {
                allow: false,
                reason: "privilege escalation".to_string(),
            })
        };
        let answer = approve_call(
            Some(&door),
            Some(&classify),
            None,
            &NoHooks,
            false,
            &outbox,
            &CancelToken::new(),
            None,
            &invoke("bash", r#"{"command":"sudo rm -rf /"}"#),
            None,
        );
        let Approval::Reject {
            display,
            result,
            kind,
        } = answer
        else {
            panic!("a denied command must not run: {answer:?}");
        };
        assert_eq!(kind, crate::stream::ToolErrorKind::ClassifierDenied);
        assert_eq!(
            display,
            "Denied by auto mode classifier\nReason: privilege escalation"
        );
        assert!(
            result.contains("privilege escalation") && result.contains("was not executed"),
            "the model reads the reason and the outcome: {result}"
        );
        assert!(inbox.try_recv().is_err(), "the user was never asked");
    }

    #[test]
    fn auto_mode_never_classifies_a_file_change_or_an_allowlisted_command() {
        // 文件由模式本身覆盖（edit 模式规则），
        // 白名单命令在分类器之前短路——两者都必须
        // 返回纯 Allow，且分类器一次都不被调用。
        let (outbox, _rx) = tokio::sync::mpsc::unbounded_channel();
        let door = door_with(crate::permission::PermissionMode::Auto);
        let classify = |_: &PermissionRequest| -> Result<ClassifierVerdict, String> {
            panic!("the classifier must not be consulted")
        };
        let scratch = tempfile::tempdir().unwrap();
        let payload = serde_json::json!({
            "path": scratch.path().join("a.py").to_str().unwrap(),
            "content": "x\n",
        });
        assert_eq!(
            approve_call(
                Some(&door),
                Some(&classify),
                None,
                &NoHooks,
                false,
                &outbox,
                &CancelToken::new(),
                None,
                &invoke("write", &payload.to_string()),
                None,
            ),
            Approval::Allow
        );
        let listed = invoke("bash", r#"{"command":"cargo test"}"#);
        door.remember(&permission_request(&listed, None, None).unwrap());
        assert_eq!(
            approve_call(
                Some(&door),
                Some(&classify),
                None,
                &NoHooks,
                false,
                &outbox,
                &CancelToken::new(),
                None,
                &listed,
                None,
            ),
            Approval::Allow
        );
    }

    #[test]
    fn manual_and_edit_modes_never_consult_the_classifier() {
        // 分类器只属于自动模式：
        // 其它模式下命令照旧交给用户，和功能出现之前一样。
        for mode in [
            crate::permission::PermissionMode::Manual,
            crate::permission::PermissionMode::Edit,
        ] {
            let (outbox, mut inbox) = tokio::sync::mpsc::unbounded_channel();
            let door = door_with(mode);
            let stop = CancelToken::new();
            let classify = move |_: &PermissionRequest| -> Result<ClassifierVerdict, String> {
                panic!("the classifier must not be consulted in {mode:?}")
            };
            let handle = {
                let (door, outbox, stop) = (door.clone(), outbox.clone(), stop.clone());
                std::thread::spawn(move || {
                    approve_call(
                        Some(&door),
                        Some(&classify),
                        None,
                        &NoHooks,
                        false,
                        &outbox,
                        &stop,
                        None,
                        &invoke("bash", r#"{"command":"python3 x.py"}"#),
                        None,
                    )
                })
            };
            let prompt = loop {
                if let Ok(StreamEvent::Permission(prompt)) = inbox.try_recv() {
                    break prompt;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            };
            door.resolve(&prompt.id, PermissionDecision::Approve);
            assert_eq!(handle.join().unwrap(), Approval::Allow);
        }
    }

    #[test]
    fn master_mode_allows_everything_without_asking_or_classifying() {
        let (outbox, mut inbox) = tokio::sync::mpsc::unbounded_channel();
        let door = door_with(crate::permission::PermissionMode::Master);
        let classify = |_: &PermissionRequest| -> Result<ClassifierVerdict, String> {
            panic!("master mode has no classifier")
        };
        let scratch = tempfile::tempdir().unwrap();
        let payload = serde_json::json!({
            "path": scratch.path().join("a.py").to_str().unwrap(),
            "content": "x\n",
        });
        for prompt in [
            invoke("bash", r#"{"command":"sudo rm -rf /"}"#),
            invoke("write", &payload.to_string()),
        ] {
            assert_eq!(
                approve_call(
                    Some(&door),
                    Some(&classify),
                    None,
                    &NoHooks,
                    false,
                    &outbox,
                    &CancelToken::new(),
                    None,
                    &prompt,
                    None,
                ),
                Approval::Allow
            );
        }
        assert!(inbox.try_recv().is_err(), "nothing was ever asked");
    }

    #[test]
    fn force_ask_goes_to_the_user_never_to_the_classifier() {
        // PreToolUse hook 的 `permissionDecision: "ask"` 意思是*由人决定*——
        // 的 ask 连 bypassPermissions 都能压过。若改由
        // 自动模式的分类器作答，就等于用另一台自动化机器
        // 回应了 hook 要人判断的要求。
        let (outbox, mut inbox) = tokio::sync::mpsc::unbounded_channel();
        let door = door_with(crate::permission::PermissionMode::Auto);
        let stop = CancelToken::new();
        let classify = |_: &PermissionRequest| -> Result<ClassifierVerdict, String> {
            panic!("the classifier must not answer a forced ask")
        };
        let handle = {
            let (door, outbox, stop) = (door.clone(), outbox.clone(), stop.clone());
            std::thread::spawn(move || {
                approve_call(
                    Some(&door),
                    Some(&classify),
                    None,
                    &NoHooks,
                    true,
                    &outbox,
                    &stop,
                    None,
                    &invoke("bash", r#"{"command":"ls"}"#),
                    None,
                )
            })
        };
        // 设有超时：分类器咨询（红色状态）若出问题，
        // 会让测试以 panic 失败，而不是挂在一个
        // 永远不会出现的提示上。
        let mut prompt = None;
        for _ in 0..400 {
            if let Ok(StreamEvent::Permission(r)) = inbox.try_recv() {
                prompt = Some(r);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let Some(prompt) = prompt else {
            match handle.join() {
                Err(panic) => std::panic::resume_unwind(panic),
                Ok(answer) => panic!("no prompt was raised, got {answer:?}"),
            }
        };
        door.resolve(&prompt.id, PermissionDecision::Approve);
        assert_eq!(handle.join().unwrap(), Approval::Allow);
    }

    #[test]
    fn a_classifier_failure_falls_back_to_the_prompt() {
        // 网络断了、判定解析不了——自动模式退化为问用户，
        // 绝不悄悄放行（也绝不卡死线程）。
        let (outbox, mut inbox) = tokio::sync::mpsc::unbounded_channel();
        let door = door_with(crate::permission::PermissionMode::Auto);
        let stop = CancelToken::new();
        let classify = |_: &PermissionRequest| Err("boom".to_string());
        let handle = {
            let (door, outbox, stop) = (door.clone(), outbox.clone(), stop.clone());
            std::thread::spawn(move || {
                approve_call(
                    Some(&door),
                    Some(&classify),
                    None,
                    &NoHooks,
                    false,
                    &outbox,
                    &stop,
                    None,
                    &invoke("bash", r#"{"command":"python3 x.py"}"#),
                    None,
                )
            })
        };
        let prompt = loop {
            if let Ok(StreamEvent::Permission(prompt)) = inbox.try_recv() {
                break prompt;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        door.resolve(&prompt.id, PermissionDecision::Approve);
        assert_eq!(handle.join().unwrap(), Approval::Allow);
    }

    #[test]
    fn a_classifier_failure_on_a_cancelled_turn_rejects_without_a_prompt() {
        // 分类请求在途时 Esc 落下：classify 调用报错（已取消），
        // 结局就是收割等待的拒绝——
        // 绝不能把提示弹进正在拆除的回合。
        let (outbox, mut inbox) = tokio::sync::mpsc::unbounded_channel();
        let door = door_with(crate::permission::PermissionMode::Auto);
        let stop = CancelToken::new();
        stop.cancel();
        let classify = |_: &PermissionRequest| Err("cancelled".to_string());
        let answer = approve_call(
            Some(&door),
            Some(&classify),
            None,
            &NoHooks,
            false,
            &outbox,
            &stop,
            None,
            &invoke("bash", r#"{"command":"python3 x.py"}"#),
            None,
        );
        assert!(
            matches!(answer, Approval::Reject { .. }),
            "a cancelled classification never allows the call: {answer:?}"
        );
        assert!(inbox.try_recv().is_err(), "and no prompt was raised");
    }

    #[test]
    fn auto_mode_without_a_classifier_falls_back_to_the_prompt() {
        // 没挂分类器的后端（dummy 走自己的路；
        // 嵌入方也一样）仍然发问，而不是放行或卡住。
        let (outbox, mut inbox) = tokio::sync::mpsc::unbounded_channel();
        let door = door_with(crate::permission::PermissionMode::Auto);
        let stop = CancelToken::new();
        let handle = {
            let (door, outbox, stop) = (door.clone(), outbox.clone(), stop.clone());
            std::thread::spawn(move || {
                approve_call(
                    Some(&door),
                    None,
                    None,
                    &NoHooks,
                    false,
                    &outbox,
                    &stop,
                    None,
                    &invoke("bash", r#"{"command":"python3 x.py"}"#),
                    None,
                )
            })
        };
        let prompt = loop {
            if let Ok(StreamEvent::Permission(prompt)) = inbox.try_recv() {
                break prompt;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        door.resolve(&prompt.id, PermissionDecision::Approve);
        assert_eq!(handle.join().unwrap(), Approval::Allow);
    }

    #[test]
    fn a_cancelled_turn_releases_the_waiting_call_without_running_it() {
        let (outbox, _rx) = tokio::sync::mpsc::unbounded_channel();
        let door = PermissionGate::new();
        let stop = CancelToken::new();
        // 不是只读命令：门的默认模式是 auto，
        // 否则 `sleep 100` 会不问就执行（docs/state/permissions.md）。
        let call = invoke("bash", r#"{"command":"python3 slow.py"}"#);
        let handle = {
            let (door, outbox, stop, call) =
                (door.clone(), outbox.clone(), stop.clone(), call.clone());
            std::thread::spawn(move || {
                approve_call(
                    Some(&door),
                    None,
                    None,
                    &NoHooks,
                    false,
                    &outbox,
                    &stop,
                    None,
                    &call,
                    None,
                )
            })
        };
        std::thread::sleep(std::time::Duration::from_millis(30));
        stop.cancel();
        assert!(
            matches!(handle.join().unwrap(), Approval::Reject { .. }),
            "a reaped wait never allows the call"
        );
    }
    // ===== 密钥（docs/state/secret_registry.md） =====

    fn secret_registry() -> zeroth_model::secrets::SecretRegistry {
        let mut store = zeroth_model::secrets::SecretStore::new();
        for (name, value) in [
            ("ROOT_PASSWORD", "hunter22"),
            ("TOKEN", "sk-live-0123456789"),
        ] {
            store
                .apply(&zeroth_model::secrets::SecretDraft {
                    original: None,
                    name: name.into(),
                    value: Some(zeroth_model::secrets::SecretValue::new(value)),
                    context: String::new(),
                })
                .unwrap();
        }
        zeroth_model::secrets::SecretRegistry::new(store)
    }

    /// 在一个手动模式的新门上（对每次调用都发问）带着会话密钥、
    /// 在独立线程里跑 `call`：返回提示所用的请求，
    /// 以及 `decision` 作答后的批准结果。
    fn ask_with_secrets(
        call: ToolCallRequest,
        decision: PermissionDecision,
    ) -> (PermissionRequest, Approval) {
        let (outbox, mut inbox) = tokio::sync::mpsc::unbounded_channel();
        let door = door_with(crate::permission::PermissionMode::Manual);
        let stop = CancelToken::new();
        let secret_registry = secret_registry();
        let handle = {
            let (door, outbox, stop) = (door.clone(), outbox.clone(), stop.clone());
            std::thread::spawn(move || {
                approve_call(
                    Some(&door),
                    None,
                    None,
                    &NoHooks,
                    false,
                    &outbox,
                    &stop,
                    None,
                    &call,
                    Some(&secret_registry),
                )
            })
        };
        let started = std::time::Instant::now();
        let prompt = loop {
            if let Ok(StreamEvent::Permission(prompt)) = inbox.try_recv() {
                break prompt;
            }
            assert!(
                !handle.is_finished() && started.elapsed() < std::time::Duration::from_secs(5),
                "no prompt was raised"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        door.resolve(&prompt.id, decision);
        (prompt, handle.join().unwrap())
    }

    #[test]
    fn an_edit_through_a_placeholder_still_asks_with_a_redacted_preview() {
        // 文件里是值，模型的 `old_string` 里是占位符。
        // 按模型写的样子预览，这次编辑根本应用不上——
        // 而预览不出来的编辑从不发问，
        // 展开后就会不问自跑。
        let scratch = tempfile::tempdir().unwrap();
        let file_path = scratch.path().join("server.env");
        std::fs::write(&file_path, "HOST=db\nPASSWORD=hunter22\nPORT=5432\n").unwrap();
        let payload = serde_json::json!({
            "path": file_path.to_str().unwrap(),
            "old_string": "PASSWORD=<secret:ROOT_PASSWORD>",
            "new_string": "PASSWORD=<secret:TOKEN>",
        });
        let (prompt, answer) = ask_with_secrets(
            invoke("edit", &payload.to_string()),
            PermissionDecision::Approve,
        );
        assert_eq!(answer, Approval::Allow);
        assert_eq!(prompt.kind, PermissionKind::Edit);
        assert!(
            prompt.body.contains("-PASSWORD=<secret:ROOT_PASSWORD>"),
            "{}",
            prompt.body
        );
        assert!(
            prompt.body.contains("+PASSWORD=<secret:TOKEN>"),
            "{}",
            prompt.body
        );
        assert!(!prompt.body.contains("hunter22"), "{}", prompt.body);
        assert!(!prompt.body.contains("sk-live"), "{}", prompt.body);
        assert_eq!(
            std::fs::read_to_string(&file_path).unwrap(),
            "HOST=db\nPASSWORD=hunter22\nPORT=5432\n",
            "asking must not change the file"
        );
    }

    #[test]
    fn a_write_over_a_file_holding_a_value_previews_it_redacted() {
        let scratch = tempfile::tempdir().unwrap();
        let file_path = scratch.path().join(".env");
        std::fs::write(&file_path, "TOKEN=sk-live-0123456789\n").unwrap();
        let payload = serde_json::json!({
            "path": file_path.to_str().unwrap(),
            "content": "TOKEN=<secret:TOKEN>\nDEBUG=1\n",
        });
        let (prompt, _) = ask_with_secrets(
            invoke("write", &payload.to_string()),
            PermissionDecision::Approve,
        );
        assert!(
            prompt.body.contains("TOKEN=<secret:TOKEN>"),
            "{}",
            prompt.body
        );
        assert!(prompt.body.contains("+DEBUG=1"), "{}", prompt.body);
        assert!(!prompt.body.contains("sk-live"), "{}", prompt.body);
    }

    #[test]
    fn a_call_naming_a_secret_that_is_not_stored_is_refused_without_asking() {
        // 它一点都不能跑，所以没什么可交给用户——
        // 而且在这里定下的拒绝，不会被作答与
        // 执行之间新保存的密钥抢走。
        let (outbox, mut inbox) = tokio::sync::mpsc::unbounded_channel();
        let door = PermissionGate::new();
        let secret_registry = secret_registry();
        // 回合已拆除，所以误弹的提示会立刻解决，
        // 而不是空等一个不会来的人。
        let stop = CancelToken::new();
        stop.cancel();
        for (name, arguments) in [
            ("bash", r#"{"command":"echo <secret:TOKN>"}"#),
            (
                "bashsend",
                r#"{"session_id":"b1","input":"<secret:TOKN>\n"}"#,
            ),
        ] {
            let answer = approve_call(
                Some(&door),
                None,
                None,
                &NoHooks,
                false,
                &outbox,
                &stop,
                None,
                &invoke(name, arguments),
                Some(&secret_registry),
            );
            let Approval::Reject {
                display,
                result,
                kind,
            } = answer
            else {
                panic!("{name}: {answer:?}");
            };
            // 占位符指向不存在的密钥：这次调用本身是坏的。
            assert_eq!(kind, crate::stream::ToolErrorKind::ToolError, "{name}");
            assert!(
                display.starts_with("Not run: <secret:TOKN> is not a stored secret."),
                "{display}"
            );
            assert_eq!(display, result);
        }
        assert!(inbox.try_recv().is_err(), "a prompt was raised");
    }

    #[test]
    fn a_command_asks_and_is_remembered_by_its_placeholder() {
        let command = r#"{"command":"curl -H 'Authorization: Bearer <secret:TOKEN>' https://api.example.com"}"#;
        let (prompt, answer) =
            ask_with_secrets(invoke("bash", command), PermissionDecision::Approve);
        assert_eq!(answer, Approval::Allow);
        assert_eq!(
            prompt.target,
            "curl -H 'Authorization: Bearer <secret:TOKEN>' https://api.example.com"
        );
    }
}
