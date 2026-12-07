//! 命令行二进制这一层的界面文案（`src/tui/**`），按语言各给一份。
//!
//! 每个字符串一个函数：整个函数体就是对 `super::lang` 的 match，所以漏翻是编译
//! 错误而不是运行时回退，渲染层也仍然是纯函数。
//! **英文分支必须与改动前的字面量逐字节一致**——smoke 套件用 `ZEROTH_LANG=en`
//! 跑，单元测试断言的也是这些原文。

use super::{Lang, lang};

/// 文件恢复期间再次操作时的提示。
pub fn wait_for_restore() -> &'static str {
    match lang() {
        Lang::En => "Wait for the file restore to finish",
        Lang::Zh => "请等待文件恢复完成",
    }
}

/// 写入剪贴板失败时，跟在原因前面的说明。
pub fn copy_failed(reason: &str) -> String {
    match lang() {
        Lang::En => format!("Copy failed: {reason}"),
        Lang::Zh => format!("复制失败：{reason}"),
    }
}

/// `/cd` 的目标不是目录。
pub fn not_a_directory(path: &str) -> String {
    match lang() {
        Lang::En => format!("Not a directory: {path}"),
        Lang::Zh => format!("不是目录：{path}"),
    }
}

/// `/cd` 无法切换到目标目录。
pub fn cannot_move_to(path: &str, err: &str) -> String {
    match lang() {
        Lang::En => format!("Cannot move to {path}: {err}"),
        Lang::Zh => format!("无法切换到 {path}：{err}"),
    }
}

/// `/cd` 成功后的工作目录提示。
pub fn working_directory(display: &str) -> String {
    match lang() {
        Lang::En => format!("Working directory: {display}"),
        Lang::Zh => format!("工作目录：{display}"),
    }
}

/// `/remember` 写入成功后显示的路径。
pub fn remembered_in(shown: &str) -> String {
    match lang() {
        Lang::En => format!("Remembered in {shown}"),
        Lang::Zh => format!("已记录在 {shown}"),
    }
}

/// 目标进行中时拒绝开启循环。
pub fn goal_active() -> &'static str {
    match lang() {
        Lang::En => "A goal is active; run /goal off first",
        Lang::Zh => "目标进行中；请先运行 /goal off",
    }
}

/// 循环进行中时拒绝开启目标。
pub fn loop_active() -> &'static str {
    match lang() {
        Lang::En => "A loop is active; run /loop off first",
        Lang::Zh => "循环进行中；请先运行 /loop off",
    }
}

/// 目标启动提示。
pub fn goal_started() -> &'static str {
    match lang() {
        Lang::En => "Goal started (/goal off to stop)",
        Lang::Zh => "目标已启动（/goal off 停止）",
    }
}

/// 目标停止提示。
pub fn goal_stopped() -> &'static str {
    match lang() {
        Lang::En => "Goal stopped",
        Lang::Zh => "目标已停止",
    }
}

/// `/goal` 的用法说明。
pub fn goal_usage() -> &'static str {
    match lang() {
        Lang::En => "Usage: /goal <objective> | /goal off",
        Lang::Zh => "用法：/goal <objective> | /goal off",
    }
}

/// `/goal` 查询时返回的当前目标和轮次。
pub fn active_goal(round: usize, objective: &str) -> String {
    match lang() {
        Lang::En => format!("Active goal (round {round}): {objective} — /goal off to stop"),
        Lang::Zh => format!("当前目标（第 {round} 轮）：{objective} —— /goal off 停止"),
    }
}

/// 循环停止提示。
pub fn loop_stopped() -> &'static str {
    match lang() {
        Lang::En => "Loop stopped",
        Lang::Zh => "循环已停止",
    }
}

/// 带原因的循环停止提示。
pub fn loop_stopped_reason(reason: &str) -> String {
    match lang() {
        Lang::En => format!("Loop stopped: {reason}"),
        Lang::Zh => format!("循环已停止：{reason}"),
    }
}

/// 自主循环启动提示。
pub fn autonomous_loop_started() -> &'static str {
    match lang() {
        Lang::En => "Autonomous loop started (/loop off to stop)",
        Lang::Zh => "自主循环已启动（/loop off 停止）",
    }
}

/// 固定间隔循环启动提示。
pub fn loop_scheduled(interval_secs: u64) -> String {
    match lang() {
        Lang::En => format!("Loop scheduled every {interval_secs}s (/loop off to stop)"),
        Lang::Zh => format!("循环已安排，每 {interval_secs} 秒一次（/loop off 停止）"),
    }
}

/// 动态循环启动提示。
pub fn dynamic_loop_started() -> &'static str {
    match lang() {
        Lang::En => "Dynamic loop started (/loop off to stop)",
        Lang::Zh => "动态循环已启动（/loop off 停止）",
    }
}

/// 循环达到最大轮数。
pub fn loop_max_rounds() -> &'static str {
    match lang() {
        Lang::En => "Loop reached max rounds",
        Lang::Zh => "循环已达到最大轮数",
    }
}

/// 目标达到最大轮数。
pub fn goal_max_rounds() -> &'static str {
    match lang() {
        Lang::En => "Goal reached max rounds",
        Lang::Zh => "目标已达到最大轮数",
    }
}

/// 动态循环自然结束。
pub fn dynamic_loop_settled() -> &'static str {
    match lang() {
        Lang::En => "Dynamic loop settled",
        Lang::Zh => "动态循环已结束",
    }
}

/// 无法在默认程序中打开文件。
pub fn cannot_open(target: &str) -> String {
    match lang() {
        Lang::En => format!("Can't open {target}"),
        Lang::Zh => format!("无法打开 {target}"),
    }
}

/// 复制选中文本成功。
pub fn copied_selection() -> &'static str {
    match lang() {
        Lang::En => "Copied selection to clipboard",
        Lang::Zh => "已复制所选内容到剪贴板",
    }
}

/// 复制捐赠地址成功。
pub fn copied_donation_address(ticker: &str) -> String {
    match lang() {
        Lang::En => format!("Copied the {ticker} address to clipboard"),
        Lang::Zh => format!("已将 {ticker} 地址复制到剪贴板"),
    }
}

/// `/export` 复制成功。
pub fn export_copied() -> &'static str {
    match lang() {
        Lang::En => "Copied the conversation to clipboard",
        Lang::Zh => "已将会话复制到剪贴板",
    }
}

/// `/export` 写文件成功。
pub fn export_saved(name: &str) -> String {
    match lang() {
        Lang::En => format!("Saved the conversation to {name}"),
        Lang::Zh => format!("已将会话保存到 {name}"),
    }
}

/// `/export` 写文件失败。
pub fn export_failed(reason: &str) -> String {
    match lang() {
        Lang::En => format!("Export failed: {reason}"),
        Lang::Zh => format!("导出失败：{reason}"),
    }
}

/// `/login` 断开 provider 成功。
pub fn disconnected(name: &str) -> String {
    match lang() {
        Lang::En => format!("Disconnected {name} — run /login to reconnect"),
        Lang::Zh => format!("已断开 {name} —— 运行 /login 重新连接"),
    }
}

/// provider 已不再存在。
pub fn provider_gone(provider: &str) -> String {
    match lang() {
        Lang::En => format!("{provider} is no longer a provider."),
        Lang::Zh => format!("{provider} 已不再是 provider。"),
    }
}

/// 切换加载动画。
pub fn spinner_set(name: &str) -> String {
    match lang() {
        Lang::En => format!("Spinner: {name}"),
        Lang::Zh => format!("加载动画：{name}"),
    }
}

/// 当前后端不支持 agent 对话。
pub fn agent_chat_unavailable() -> &'static str {
    match lang() {
        Lang::En => "Agent chat is not available with this backend",
        Lang::Zh => "当前后端不支持 agent 对话",
    }
}

/// 加载 SKILL.md 失败的提示前缀。
pub fn skill_load_error(path: &str, message: &str) -> String {
    match lang() {
        Lang::En => format!("Skill {path}: {message}"),
        Lang::Zh => format!("技能 {path}：{message}"),
    }
}

/// 加载 agent 定义失败的提示前缀。
pub fn agent_load_error(path: &str, message: &str) -> String {
    match lang() {
        Lang::En => format!("Agent {path}: {message}"),
        Lang::Zh => format!("Agent {path}：{message}"),
    }
}

/// 同类问题还有多少个。
pub fn more_problems(more: usize) -> String {
    match lang() {
        Lang::En => format!(" (+{more} more)"),
        Lang::Zh => format!("（另有 {more} 个）"),
    }
}

/// 无法切换到指定模型。
pub fn cannot_switch_model(id: &str, fix: &str) -> String {
    match lang() {
        Lang::En => format!("Can't switch to {id}: {fix}"),
        Lang::Zh => format!("无法切换到 {id}：{fix}"),
    }
}

/// 无法在指定模型上恢复会话。
pub fn cannot_resume_on(model: &str, fix: &str) -> String {
    match lang() {
        Lang::En => format!("Can't resume on {model}: {fix}"),
        Lang::Zh => format!("无法在 {model} 上恢复：{fix}"),
    }
}

/// 切换速度档位，带说明。
pub fn speed_with_description(label: &str, description: &str) -> String {
    match lang() {
        Lang::En => format!("Speed: {label} — {description}"),
        Lang::Zh => format!("速度：{label} —— {description}"),
    }
}

/// 切换速度档位。
pub fn speed(label: &str) -> String {
    match lang() {
        Lang::En => format!("Speed: {label}"),
        Lang::Zh => format!("速度：{label}"),
    }
}

/// 保存 API key 成功。
pub fn saved_api_key(env_var: &str, provider: &str) -> String {
    match lang() {
        Lang::En => format!("Saved {env_var} — run /model to use {provider}"),
        Lang::Zh => format!("已保存 {env_var} —— 运行 /model 使用 {provider}"),
    }
}

/// 设置某个 provider 所需的 `/login` 步骤。
pub fn login_to_set(env_var: &str) -> String {
    match lang() {
        Lang::En => format!("run /login to set {env_var}"),
        Lang::Zh => format!("运行 /login 设置 {env_var}"),
    }
}

/// 没有配置 provider。
pub fn no_provider_configured() -> &'static str {
    match lang() {
        Lang::En => "No provider configured — set providers.toml / ZEROTH_PROVIDER",
        Lang::Zh => "没有配置 provider —— 请设置 providers.toml 或 ZEROTH_PROVIDER",
    }
}

/// 当前模型不支持图片输入。
pub fn image_input_unsupported(model: &str) -> String {
    match lang() {
        Lang::En => format!("{model} does not support image input"),
        Lang::Zh => format!("{model} 不支持图片输入"),
    }
}

/// 粘贴图片失败。
pub fn paste_image_failed(reason: &str) -> String {
    match lang() {
        Lang::En => format!("Failed to paste image: {reason}"),
        Lang::Zh => format!("粘贴图片失败：{reason}"),
    }
}

/// 读取凭据库失败。
pub fn credential_store_read_failed(error: &str) -> String {
    match lang() {
        Lang::En => format!("Could not read the credential store: {error}"),
        Lang::Zh => format!("无法读取凭据库：{error}"),
    }
}

/// 重新加载 provider 失败，保留已加载的部分。
pub fn providers_kept(reason: &str) -> String {
    match lang() {
        Lang::En => format!("{reason} — keeping the providers already loaded"),
        Lang::Zh => format!("{reason} —— 保留已加载的 provider"),
    }
}

/// provider 已不再配置。
pub fn provider_not_configured() -> &'static str {
    match lang() {
        Lang::En => "This provider is no longer configured",
        Lang::Zh => "该 provider 已不再配置",
    }
}

/// 删除 provider 连接失败。
pub fn connection_remove_failed(error: &str) -> String {
    match lang() {
        Lang::En => format!("Could not remove this connection: {error}"),
        Lang::Zh => format!("无法删除此连接：{error}"),
    }
}

/// 保存 provider 连接失败。
pub fn connection_save_failed(error: &str) -> String {
    match lang() {
        Lang::En => format!("Could not save this connection: {error}"),
        Lang::Zh => format!("无法保存此连接：{error}"),
    }
}

/// 写入文件失败。
pub fn could_not_write(path: &str, error: &str) -> String {
    match lang() {
        Lang::En => format!("Couldn't write {path}: {error}"),
        Lang::Zh => format!("无法写入 {path}：{error}"),
    }
}

/// providers 文件读取失败。
pub fn providers_file_error(shown: &str, err: &str) -> String {
    match lang() {
        Lang::En => format!("{shown}: {err}"),
        Lang::Zh => format!("{shown}：{err}"),
    }
}

/// provider 文件有问题时回退到内置 provider。
pub fn builtin_providers(reason: &str) -> String {
    match lang() {
        Lang::En => format!("{reason} — using the built-in providers"),
        Lang::Zh => format!("{reason} —— 改用内置 provider"),
    }
}

/// hooks.json 无法解析，本次会话关闭 hooks。
pub fn hooks_file_error(err: &str) -> String {
    match lang() {
        Lang::En => format!("hooks.json: {err} — hooks are off this session"),
        Lang::Zh => format!("hooks.json：{err} —— 本次会话已关闭 hooks"),
    }
}

/// trust.json 无法解析，本次会话不信任其中内容。
pub fn trust_file_error(err: &str) -> String {
    match lang() {
        Lang::En => format!("trust.json: {err} — nothing in it is trusted this session"),
        Lang::Zh => format!("trust.json：{err} —— 本次会话不信任其中任何内容"),
    }
}

/// `/remember` 不在项目内，提示改用全局记忆。
pub fn memory_not_in_project() -> &'static str {
    match lang() {
        Lang::En => "not in a project — /remember --global writes your own memory",
        Lang::Zh => "不在项目中 —— /remember --global 会写入你自己的记忆",
    }
}

/// 没有配置目录，记忆功能关闭。
pub fn memory_no_config_home() -> &'static str {
    match lang() {
        Lang::En => "no config home — memory is off",
        Lang::Zh => "没有配置目录 —— 记忆功能已关闭",
    }
}

/// 记忆文件已满。
pub fn memory_full() -> &'static str {
    match lang() {
        Lang::En => "memory is full — edit the file to make room, then /remember again",
        Lang::Zh => "记忆已满 —— 请编辑文件腾出空间，然后再次 /remember",
    }
}

/// 压缩后的提示：丢了几个最老条目、旧文件备份在哪（`None` 表示备份失败）。
pub fn memory_compacted(dropped: usize, backup: Option<&str>) -> String {
    match (lang(), backup) {
        (Lang::En, Some(path)) => {
            format!("{dropped} oldest entries dropped; previous file saved at {path}")
        }
        (Lang::En, None) => format!("{dropped} oldest entries dropped; backup unavailable"),
        (Lang::Zh, Some(path)) => {
            format!("已丢弃 {dropped} 条最老条目；原文件备份在 {path}")
        }
        (Lang::Zh, None) => format!("已丢弃 {dropped} 条最老条目；备份失败"),
    }
}

/// hooks 的作用域：用户级。
pub fn trust_scope_user() -> &'static str {
    match lang() {
        Lang::En => "User",
        Lang::Zh => "用户",
    }
}

/// hooks 的作用域：项目级。
pub fn trust_scope_project() -> &'static str {
    match lang() {
        Lang::En => "Project",
        Lang::Zh => "项目",
    }
}

/// trust.json 无法保存时提示选择只在本次会话有效。
pub fn trust_not_saved(err: &str) -> String {
    match lang() {
        Lang::En => {
            format!("trust.json: {err} — not saved, so this choice lasts this session only")
        }
        Lang::Zh => format!("trust.json：{err} —— 未保存，因此此次选择仅在本次会话有效"),
    }
}

/// 写入 trust.json 失败时提示选择只在本次会话有效。
pub fn trust_save_failed(err: &str) -> String {
    match lang() {
        Lang::En => {
            format!("Could not save trust.json: {err} — this choice lasts this session only")
        }
        Lang::Zh => format!("无法保存 trust.json：{err} —— 此次选择仅在本次会话有效"),
    }
}

/// 项目 hooks 配置有问题，本次会话关闭项目 hooks。
pub fn project_hooks_off(path: &str, err: &str) -> String {
    match lang() {
        Lang::En => format!("{path}: {err} — project hooks are off this session"),
        Lang::Zh => format!("{path}：{err} —— 本次会话已关闭项目 hooks"),
    }
}

/// 已信任 hook。
pub fn hook_trusted() -> &'static str {
    match lang() {
        Lang::En => "Hook trusted — it runs from now on",
        Lang::Zh => "已信任 hook —— 从现在起会运行",
    }
}

/// 已取消信任 hook。
pub fn hook_untrusted() -> &'static str {
    match lang() {
        Lang::En => "Hook no longer trusted — it does not run",
        Lang::Zh => "已取消信任 hook —— 不会再运行",
    }
}

/// secrets.json 无法加载，本次会话没有 secrets。
pub fn secrets_off(error: &str) -> String {
    match lang() {
        Lang::En => format!("{error} — no secrets this session"),
        Lang::Zh => format!("{error} —— 本次会话没有 secrets"),
    }
}

/// 保存 secret 成功。
pub fn secret_saved(name: &str) -> String {
    match lang() {
        Lang::En => format!("Saved {name}"),
        Lang::Zh => format!("已保存 {name}"),
    }
}

/// 删除 secret 成功。
pub fn secret_deleted(name: &str) -> String {
    match lang() {
        Lang::En => format!("Deleted {name}"),
        Lang::Zh => format!("已删除 {name}"),
    }
}

/// 将文本复制到剪贴板成功。
pub fn copied_text(text: &str) -> String {
    match lang() {
        Lang::En => format!("Copied {text} to clipboard"),
        Lang::Zh => format!("已复制 {text} 到剪贴板"),
    }
}

/// 设置项的启用状态。
pub fn setting_enabled() -> &'static str {
    match lang() {
        Lang::En => "enabled",
        Lang::Zh => "已启用",
    }
}

/// 设置项的停用状态。
pub fn setting_disabled() -> &'static str {
    match lang() {
        Lang::En => "disabled",
        Lang::Zh => "已停用",
    }
}

/// 切换技能后的提示。
pub fn skill_toggled(name: &str, state: &str) -> String {
    match lang() {
        Lang::En => format!("Skill {name}: {state}"),
        Lang::Zh => format!("技能 {name}：{state}"),
    }
}

/// 设置项变更后的提示。
pub fn setting_changed(label: &str, value: &str) -> String {
    match lang() {
        Lang::En => format!("{label}: {value}"),
        Lang::Zh => format!("{label}：{value}"),
    }
}

/// 本项目不再询问这类操作。
pub fn permission_remember_project(label: &str) -> String {
    match lang() {
        Lang::En => format!("Won't ask again for {label} in this project"),
        Lang::Zh => format!("本项目不再询问 {label}"),
    }
}

/// 本次会话不再询问输入。
pub fn permission_remember_session() -> &'static str {
    match lang() {
        Lang::En => "Won't ask again for input to this session",
        Lang::Zh => "本次会话不再询问输入",
    }
}

/// 切换到编辑模式并提示如何切回。
pub fn mode_edit_switch() -> &'static str {
    match lang() {
        Lang::En => "Mode: edit — file edits run without asking (shift+tab to switch back)",
        Lang::Zh => "模式：编辑 —— 文件编辑不再询问（shift+tab 切回）",
    }
}

/// 切换到编辑模式，命令仍会询问。
pub fn mode_edit_keep() -> &'static str {
    match lang() {
        Lang::En => "Mode: edit — file edits run without asking, commands still ask",
        Lang::Zh => "模式：编辑 —— 文件编辑不再询问，命令仍会询问",
    }
}

/// 切换到自动模式。
pub fn mode_auto() -> &'static str {
    match lang() {
        Lang::En => "Mode: auto — file edits run; a classifier reviews commands",
        Lang::Zh => "模式：自动 —— 文件编辑直接运行；命令由分类器审查",
    }
}

/// 切换到完全放行模式。
pub fn mode_master() -> &'static str {
    match lang() {
        Lang::En => "Mode: master — everything runs without asking",
        Lang::Zh => "模式：完全放行 —— 一切都不再询问",
    }
}

/// 切换到手动模式。
pub fn mode_manual() -> &'static str {
    match lang() {
        Lang::En => "Mode: manual — asking before edits and commands",
        Lang::Zh => "模式：手动 —— 编辑和命令前都会询问",
    }
}

/// 没有会话目录。
pub fn no_sessions_dir() -> &'static str {
    match lang() {
        Lang::En => "No sessions directory (set HOME or ZEROTH_SESSIONS_DIR)",
        Lang::Zh => "没有会话目录（请设置 HOME 或 ZEROTH_SESSIONS_DIR）",
    }
}

/// 找不到指定 id 的会话。
pub fn no_session_for_id(id: &str, bin: &str) -> String {
    match lang() {
        Lang::En => {
            format!("No session found for id: {id}\nPick one interactively with: {bin} --resume")
        }
        Lang::Zh => {
            format!("没有找到 id 为 {id} 的会话\n请在交互模式下用 {bin} --resume 选择")
        }
    }
}

/// 会话 id 匹配到多个会话。
pub fn ambiguous_session(id: &str, count: usize) -> String {
    match lang() {
        Lang::En => format!("Ambiguous session id: {id} matches {count} sessions"),
        Lang::Zh => format!("会话 id 不明确：{id} 匹配 {count} 个会话"),
    }
}

/// 加载会话文件失败。
pub fn failed_load_session(path: &str) -> String {
    match lang() {
        Lang::En => format!("Failed to load session: {path}"),
        Lang::Zh => format!("加载会话失败：{path}"),
    }
}

/// 恢复文件失败，因为没有可用的工作树备份。
pub fn files_not_restored() -> &'static str {
    match lang() {
        Lang::En => "Files not restored: could not back up the current worktree",
        Lang::Zh => "文件未恢复：无法备份当前工作树",
    }
}

/// 无法在指定目录中启动。
pub fn cannot_run_in(dir: &str, err: &str) -> String {
    match lang() {
        Lang::En => format!("Cannot run in {dir}: {err}"),
        Lang::Zh => format!("无法在 {dir} 中运行：{err}"),
    }
}

/// 当前目录没有可继续的会话。
pub fn no_conversation_to_continue(cwd: &str) -> String {
    match lang() {
        Lang::En => format!("No conversation found to continue in {cwd}"),
        Lang::Zh => format!("在 {cwd} 中没有找到可继续的对话"),
    }
}

/// 这个会话正被另一个进程写：两个写者会把记录交错的，（`docs/state/resume.md`）。
pub fn session_open_elsewhere(pid: &str) -> String {
    match lang() {
        Lang::En => format!(
            "That conversation is open in another process (pid {pid}). Close it there first, \
             or start a new one here — two writers on one rollout interleave its records."
        ),
        Lang::Zh => format!(
            "那个会话正被另一个进程打开着（pid {pid}）。请先在那里关掉它，或者在这里开一个新会话\
             ——两个写者会把同一份记录交错在一起。"
        ),
    }
}

/// 读取会话文件失败。
pub fn failed_read_session(path: &str, err: &str) -> String {
    match lang() {
        Lang::En => format!("Failed to read session file {path}: {err}"),
        Lang::Zh => format!("读取会话文件 {path} 失败：{err}"),
    }
}

/// 文件不是会话文件。
pub fn not_session_file(path: &str) -> String {
    match lang() {
        Lang::En => format!("Not a session file: {path}"),
        Lang::Zh => format!("不是会话文件：{path}"),
    }
}

/// shell 命令启动失败。
pub fn shell_command_failed(err: &str) -> String {
    match lang() {
        Lang::En => format!("failed to run command: {err}"),
        Lang::Zh => format!("运行命令失败：{err}"),
    }
}

/// 命令已移到后台。
pub fn shell_moved_background() -> &'static str {
    match lang() {
        Lang::En => "[moved to background; the final output will follow when it completes]",
        Lang::Zh => "[已移到后台；完成后会输出最终结果]",
    }
}

/// 等待 shell 命令失败。
pub fn shell_wait_failed(err: &str) -> String {
    match lang() {
        Lang::En => format!("error waiting on command: {err}"),
        Lang::Zh => format!("等待命令时出错：{err}"),
    }
}

/// shell 命令的退出状态。
pub fn shell_exit_status(code: &str) -> String {
    match lang() {
        Lang::En => format!("[exit status: {code}]"),
        Lang::Zh => format!("[退出码：{code}]"),
    }
}

/// `--print` 没有提示词。
pub fn print_needs_prompt() -> &'static str {
    match lang() {
        Lang::En => "--print needs a prompt: pass it as an argument, or pipe it on stdin",
        Lang::Zh => "--print 需要提示词：作为参数传入，或通过 stdin 管道输入",
    }
}

/// 提示词为空。
pub fn prompt_empty() -> &'static str {
    match lang() {
        Lang::En => "the prompt is empty",
        Lang::Zh => "提示词为空",
    }
}

/// 启动会话失败。
pub fn could_not_start_session(err: &str) -> String {
    match lang() {
        Lang::En => format!("could not start the session: {err}"),
        Lang::Zh => format!("无法启动会话：{err}"),
    }
}

/// stdin 等待超时，继续运行。
pub fn stdin_silent(wait_secs: u64) -> String {
    match lang() {
        Lang::En => format!(
            "stdin said nothing for {wait_secs}s, so the run goes on without it \
             (pass - as the prompt to wait for it)"
        ),
        Lang::Zh => format!(
            "stdin 在 {wait_secs} 秒内没有输入，因此本次运行不再等待它\
             （把提示词设为 - 可继续等待）"
        ),
    }
}

/// 读取 stdin 失败。
pub fn read_stdin_failed(err: &str) -> String {
    match lang() {
        Lang::En => format!("Could not read stdin: {err}"),
        Lang::Zh => format!("无法读取 stdin：{err}"),
    }
}

/// stdin 超过上限。
pub fn stdin_too_large(mib: usize) -> String {
    match lang() {
        Lang::En => format!(
            "stdin is over {mib} MiB — save it to a file and name the file in the prompt instead"
        ),
        Lang::Zh => format!("stdin 超过 {mib} MiB —— 请存成文件，并在提示词中引用该文件"),
    }
}

/// stdin 不是合法 UTF-8。
pub fn stdin_not_utf8() -> &'static str {
    match lang() {
        Lang::En => "stdin is not all UTF-8: what is not reads as \u{fffd}",
        Lang::Zh => "stdin 不全是 UTF-8：非 UTF-8 的部分会显示为 \u{fffd}",
    }
}

/// 有 hooks 尚未被信任，本次运行关闭它们。
pub fn hooks_not_trusted(count: usize) -> String {
    match lang() {
        Lang::En => {
            let plural = if count == 1 { "" } else { "s" };
            format!(
                "{count} hook{plural} not trusted yet, so off for this run — run zeroth here \
                 interactively to review them"
            )
        }
        Lang::Zh => format!(
            "{count} 个 hook 尚未被信任，本次运行已关闭 —— 在此目录以交互模式运行 zeroth 进行复核"
        ),
    }
}

/// Git 仓库检查：不是仓库。
pub fn not_a_git_repo() -> &'static str {
    match lang() {
        Lang::En => "Not a Git repository.",
        Lang::Zh => "不是 Git 仓库。",
    }
}

/// Git 无法运行。
pub fn git_unavailable() -> &'static str {
    match lang() {
        Lang::En => "Git is unavailable.",
        Lang::Zh => "Git 不可用。",
    }
}

/// Git 检查超时。
pub fn git_check_timed_out() -> &'static str {
    match lang() {
        Lang::En => "Git check timed out.",
        Lang::Zh => "Git 检查超时。",
    }
}

/// 无法检查 Git 仓库。
pub fn cannot_inspect_git_repo() -> &'static str {
    match lang() {
        Lang::En => "Cannot inspect Git repository.",
        Lang::Zh => "无法检查 Git 仓库。",
    }
}

/// Git 工作树路径过长。
pub fn git_path_too_long() -> &'static str {
    match lang() {
        Lang::En => "Git's working-tree path is too long to display.",
        Lang::Zh => "Git 工作树路径太长，无法显示。",
    }
}

/// 运行 Git 失败的前缀。
pub fn cannot_run_git(error: &str) -> String {
    match lang() {
        Lang::En => format!("Cannot run Git: {error}"),
        Lang::Zh => format!("无法运行 Git：{error}"),
    }
}

/// 分离 HEAD 的短提交号。
pub fn detached_head(short: &str) -> String {
    match lang() {
        Lang::En => format!("detached · {short}"),
        Lang::Zh => format!("分离 HEAD · {short}"),
    }
}

/// 尚无提交的分支。
pub fn unborn_branch() -> &'static str {
    match lang() {
        Lang::En => "unborn branch",
        Lang::Zh => "尚无提交的分支",
    }
}

/// 预览因审查上限被省略。
pub fn preview_omitted() -> &'static str {
    match lang() {
        Lang::En => {
            "Preview omitted: the review's size or time limit was reached. File remains changed."
        }
        Lang::Zh => "预览已省略：已达到审查的大小或时间上限。文件仍处于已更改状态。",
    }
}

/// 预览在审查上限处被截断。
pub fn preview_truncated() -> &'static str {
    match lang() {
        Lang::En => {
            "Preview truncated at the review limit; line totals cover the displayed changes only."
        }
        Lang::Zh => "预览在审查上限处被截断；行数统计只覆盖已显示的变化。",
    }
}

/// 仅元数据变化或扫描后文件又变了。
pub fn metadata_only_change() -> &'static str {
    match lang() {
        Lang::En => "Metadata-only change, empty file, or file changed since the scan.",
        Lang::Zh => "仅元数据变化、空文件，或扫描后文件又发生了变化。",
    }
}

/// 文件列表被截断的占位行。
pub fn additional_changes() -> &'static str {
    match lang() {
        Lang::En => "[additional changes]",
        Lang::Zh => "[其他更改]",
    }
}

/// 文件列表因审查上限被截断。
pub fn file_listing_truncated(max_files: usize) -> String {
    match lang() {
        Lang::En => format!(
            "File listing truncated at {max_files} entries / 256 KiB of Git status. Additional \
             changes exist; inspect them with git status."
        ),
        Lang::Zh => format!(
            "文件列表已截断：{max_files} 个条目 / 256 KiB 的 Git 状态。仍有其他变化；请用 git status 查看。"
        ),
    }
}

/// 未解决的合并冲突。
pub fn unresolved_merge_conflict() -> &'static str {
    match lang() {
        Lang::En => "Unresolved merge conflict · comparing the working tree with our side.",
        Lang::Zh => "未解决的合并冲突 · 正在将工作树与己方版本比较。",
    }
}

/// 不能预览工作树之外的路径。
pub fn path_outside_worktree() -> &'static str {
    match lang() {
        Lang::En => "Cannot preview a path outside the Git working tree.",
        Lang::Zh => "无法预览 Git 工作树之外的路径。",
    }
}

/// 读取文件失败。
pub fn cannot_read_file(error: &str) -> String {
    match lang() {
        Lang::En => format!("Cannot read file: {error}"),
        Lang::Zh => format!("无法读取文件：{error}"),
    }
}

/// 读取符号链接失败。
pub fn cannot_read_symlink(error: &str) -> String {
    match lang() {
        Lang::En => format!("Cannot read symlink: {error}"),
        Lang::Zh => format!("无法读取符号链接：{error}"),
    }
}

/// 符号链接只显示目标。
pub fn symbolic_link_notice() -> &'static str {
    match lang() {
        Lang::En => "Symbolic link · target shown without following it.",
        Lang::Zh => "符号链接 · 只显示目标，不跟随。",
    }
}

/// 未跟踪目录或嵌套仓库。
pub fn untracked_directory_notice() -> &'static str {
    match lang() {
        Lang::En => "Untracked directory or nested Git repository · content preview unavailable.",
        Lang::Zh => "未跟踪的目录或嵌套 Git 仓库 · 无法预览内容。",
    }
}

/// 特殊文件。
pub fn special_file_notice() -> &'static str {
    match lang() {
        Lang::En => "Special file · content preview unavailable.",
        Lang::Zh => "特殊文件 · 无法预览内容。",
    }
}

/// 二进制文件。
pub fn binary_file_notice(bytes: u64) -> String {
    match lang() {
        Lang::En => format!("Binary file · {bytes} bytes (content preview unavailable)."),
        Lang::Zh => format!("二进制文件 · {bytes} 字节（无法预览内容）。"),
    }
}

/// 新的空文件。
pub fn new_empty_file() -> &'static str {
    match lang() {
        Lang::En => "New empty file.",
        Lang::Zh => "新的空文件。",
    }
}

/// 文件末尾没有换行。
pub fn no_newline_at_eof() -> &'static str {
    match lang() {
        Lang::En => "No newline at end of file.",
        Lang::Zh => "文件末尾没有换行。",
    }
}

/// 打开文件失败。
pub fn cannot_open_file(error: &str) -> String {
    match lang() {
        Lang::En => format!("Cannot open file: {error}"),
        Lang::Zh => format!("无法打开文件：{error}"),
    }
}

/// 检查文件失败。
pub fn cannot_inspect_file(error: &str) -> String {
    match lang() {
        Lang::En => format!("Cannot inspect file: {error}"),
        Lang::Zh => format!("无法检查文件：{error}"),
    }
}

/// 扫描期间文件类型变了。
pub fn file_type_changed() -> &'static str {
    match lang() {
        Lang::En => "File type changed during scan; refresh to inspect it.",
        Lang::Zh => "扫描期间文件类型发生了变化；请刷新后重试。",
    }
}

/// Git 配置过大。
pub fn git_config_too_large() -> &'static str {
    match lang() {
        Lang::En => "Git configuration is too large to inspect safely.",
        Lang::Zh => "Git 配置过大，无法安全检查。",
    }
}

/// Git 标准输出不可用。
pub fn git_stdout_unavailable() -> &'static str {
    match lang() {
        Lang::En => "Git stdout is unavailable.",
        Lang::Zh => "Git 标准输出不可用。",
    }
}

/// Git 标准错误不可用。
pub fn git_stderr_unavailable() -> &'static str {
    match lang() {
        Lang::En => "Git stderr is unavailable.",
        Lang::Zh => "Git 标准错误不可用。",
    }
}

/// 读取 Git 输出的线程意外退出。
pub fn git_output_reader_stopped() -> &'static str {
    match lang() {
        Lang::En => "Git output reader stopped unexpectedly.",
        Lang::Zh => "Git 输出读取线程意外退出。",
    }
}

/// 读取 Git 标准输出失败。
pub fn cannot_read_git_output(error: &str) -> String {
    match lang() {
        Lang::En => format!("Cannot read Git output: {error}"),
        Lang::Zh => format!("无法读取 Git 输出：{error}"),
    }
}

/// 读取 Git 错误输出的线程意外退出。
pub fn git_error_reader_stopped() -> &'static str {
    match lang() {
        Lang::En => "Git error reader stopped unexpectedly.",
        Lang::Zh => "Git 错误输出读取线程意外退出。",
    }
}

/// 读取 Git 标准错误失败。
pub fn cannot_read_git_errors(error: &str) -> String {
    match lang() {
        Lang::En => format!("Cannot read Git errors: {error}"),
        Lang::Zh => format!("无法读取 Git 错误输出：{error}"),
    }
}

/// Git 检查超时，建议刷新。
pub fn git_inspection_timed_out() -> &'static str {
    match lang() {
        Lang::En => "Git inspection timed out; refresh to try again.",
        Lang::Zh => "Git 检查超时；请刷新后重试。",
    }
}

/// 等待 Git 进程失败。
pub fn cannot_wait_for_git(error: &str) -> String {
    match lang() {
        Lang::En => format!("Cannot wait for Git: {error}"),
        Lang::Zh => format!("等待 Git 失败：{error}"),
    }
}

/// Git 无法检查这些更改。
pub fn git_could_not_inspect() -> &'static str {
    match lang() {
        Lang::En => "Git could not inspect these changes.",
        Lang::Zh => "Git 无法检查这些更改。",
    }
}

/// 无法确定二进制文件的位置。
pub fn update_cannot_locate(bin: &str, err: &str) -> String {
    match lang() {
        Lang::En => format!("{bin} update: cannot tell where this binary is: {err}"),
        Lang::Zh => format!("{bin} update：无法确定此二进制文件的位置：{err}"),
    }
}

/// 二进制位于 cargo 构建目录。
pub fn update_cargo_build(bin: &str, path: &str) -> String {
    match lang() {
        Lang::En => format!(
            "{bin} update: {path} is a cargo build directory, not an install — update the \
             checkout instead:\n  git pull && cargo build --release"
        ),
        Lang::Zh => format!(
            "{bin} update：{path} 是 cargo 构建目录，不是安装位置 —— 请改为更新代码仓库：\n  git pull && cargo build --release"
        ),
    }
}

/// 由包管理器安装，应使用包管理器更新。
pub fn update_package_manager(bin: &str, manager: &str, path: &str, command: &str) -> String {
    match lang() {
        Lang::En => format!(
            "{bin} update: {manager} installed {path} — update it with {manager} instead:\n  {command}"
        ),
        Lang::Zh => format!(
            "{bin} update：{path} 由 {manager} 安装 —— 请改用 {manager} 更新：\n  {command}"
        ),
    }
}

/// 二进制没有父目录。
pub fn update_no_parent(bin: &str, path: &str) -> String {
    match lang() {
        Lang::En => format!("{bin} update: {path} has no parent directory"),
        Lang::Zh => format!("{bin} update：{path} 没有父目录"),
    }
}

/// update 子命令的通用错误。
pub fn update_error(bin: &str, err: &str) -> String {
    match lang() {
        Lang::En => format!("{bin} update: {err}"),
        Lang::Zh => format!("{bin} update：{err}"),
    }
}

/// 正在检查新版本。
pub fn update_checking(repo: &str, channel: &str) -> String {
    match lang() {
        Lang::En => format!("Checking {repo} for a newer release ({channel} channel)…"),
        Lang::Zh => format!("正在检查 {repo} 是否有新版本（{channel} 渠道）…"),
    }
}

/// 检查新版本失败。
pub fn update_check_failed(bin: &str, err: &str) -> String {
    match lang() {
        Lang::En => format!("{bin} update: could not check for a release: {err}"),
        Lang::Zh => format!("{bin} update：无法检查新版本：{err}"),
    }
}

/// 已经是最新版本。
pub fn update_newest(bin: &str, current: &str) -> String {
    match lang() {
        Lang::En => format!("{bin} {current} is the newest release."),
        Lang::Zh => format!("{bin} {current} 已是最新版本。"),
    }
}

/// 发现新版本并准备安装。
pub fn update_available(bin: &str, latest: &str, current: &str, dir: &str) -> String {
    match lang() {
        Lang::En => {
            format!("{bin} v{latest} is out — this is v{current}. Installing it over {dir}.")
        }
        Lang::Zh => format!("{bin} v{latest} 已发布 —— 当前是 v{current}。正在覆盖安装到 {dir}。"),
    }
}

/// 获取安装脚本失败。
pub fn update_fetch_installer_failed(bin: &str, err: &str) -> String {
    match lang() {
        Lang::En => format!("{bin} update: could not fetch the installer: {err}"),
        Lang::Zh => format!("{bin} update：无法获取安装脚本：{err}"),
    }
}

/// 写安装脚本到临时文件失败。
pub fn update_temp_write_failed(bin: &str, err: &str) -> String {
    match lang() {
        Lang::En => format!("{bin} update: could not write the installer to a temp file: {err}"),
        Lang::Zh => format!("{bin} update：无法将安装脚本写入临时文件：{err}"),
    }
}

/// 运行安装脚本失败。
pub fn update_run_installer_failed(bin: &str, err: &str) -> String {
    match lang() {
        Lang::En => format!("{bin} update: could not run sh: {err}"),
        Lang::Zh => format!("{bin} update：无法运行 sh：{err}"),
    }
}

/// 批处理未设置 --jobs。
pub fn jobs_flag_missing() -> &'static str {
    match lang() {
        Lang::En => "zeroth: --jobs was not set",
        Lang::Zh => "zeroth：未设置 --jobs",
    }
}

/// 读取 jobs 文件失败。
pub fn jobs_read_failed(path: &str, err: &str) -> String {
    match lang() {
        Lang::En => format!("could not read {path}: {err}"),
        Lang::Zh => format!("无法读取 {path}：{err}"),
    }
}

/// jobs 文件中的提示词为空。
pub fn job_prompt_empty(path: &str, number: usize) -> String {
    match lang() {
        Lang::En => format!("{path}:{number}: prompt must not be empty"),
        Lang::Zh => format!("{path}:{number}：prompt 不能为空"),
    }
}

/// jobs 文件中的 id 重复。
pub fn job_id_duplicate(path: &str, number: usize, id: &str) -> String {
    match lang() {
        Lang::En => format!("{path}:{number}: duplicate job id \"{id}\""),
        Lang::Zh => format!("{path}:{number}：job id \"{id}\" 重复"),
    }
}

/// jobs 文件中没有任何 job。
pub fn jobs_file_empty(path: &str) -> String {
    match lang() {
        Lang::En => format!("{path} has no jobs"),
        Lang::Zh => format!("{path} 中没有任何 job"),
    }
}

/// 创建输出目录失败。
pub fn jobs_create_dir_failed(path: &str, err: &str) -> String {
    match lang() {
        Lang::En => format!("could not create {path}: {err}"),
        Lang::Zh => format!("无法创建 {path}：{err}"),
    }
}

/// 序列化 job 结果失败。
pub fn job_result_serialize_failed(err: &str) -> String {
    match lang() {
        Lang::En => format!("zeroth: could not serialize a job result: {err}"),
        Lang::Zh => format!("zeroth：无法序列化 job 结果：{err}"),
    }
}

/// 启动 job 运行时失败。
pub fn job_runtime_start_failed(err: &str) -> String {
    match lang() {
        Lang::En => format!("zeroth: could not start a job runtime: {err}"),
        Lang::Zh => format!("zeroth：无法启动 job 运行时：{err}"),
    }
}

/// 写 job 日志失败。
pub fn job_log_write_failed(path: &str, err: &str) -> String {
    match lang() {
        Lang::En => format!("zeroth: could not write {path}: {err}"),
        Lang::Zh => format!("zeroth：无法写入 {path}：{err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{Lang, with_lang};

    /// 抽查静态字符串：中文非空且不同，英文逐字节还原。
    #[test]
    fn static_strings_have_both_languages() {
        // 一个「无参取串函数 + 它的英文原文」的抽查表。
        type Check = (fn() -> &'static str, &'static str);
        let checks: &[Check] = &[
            (wait_for_restore, "Wait for the file restore to finish"),
            (loop_stopped, "Loop stopped"),
            (hook_trusted, "Hook trusted — it runs from now on"),
            (export_copied, "Copied the conversation to clipboard"),
            (not_a_git_repo, "Not a Git repository."),
            (jobs_flag_missing, "zeroth: --jobs was not set"),
        ];
        for &(func, english) in checks {
            assert_eq!(func(), english);
            let chinese = with_lang(Lang::Zh, func);
            assert!(!chinese.is_empty());
            assert_ne!(chinese, english);
        }
        assert_eq!(lang(), Lang::En, "作用域结束后恢复原语言");
    }

    /// 抽查带参数的字符串。
    #[test]
    fn formatted_strings_have_both_languages() {
        assert_eq!(copy_failed("denied"), "Copy failed: denied");
        assert_eq!(
            with_lang(Lang::Zh, || copy_failed("denied")),
            "复制失败：denied"
        );

        assert_eq!(
            cannot_switch_model("gpt-5", "run /login to set OPENAI_API_KEY"),
            "Can't switch to gpt-5: run /login to set OPENAI_API_KEY"
        );
        let zh = with_lang(Lang::Zh, || {
            cannot_switch_model("gpt-5", "运行 /login 设置 OPENAI_API_KEY")
        });
        assert!(!zh.is_empty());
        assert_ne!(
            zh,
            "Can't switch to gpt-5: run /login to set OPENAI_API_KEY"
        );

        assert_eq!(
            active_goal(2, "ship it"),
            "Active goal (round 2): ship it — /goal off to stop"
        );
        assert_ne!(
            with_lang(Lang::Zh, || active_goal(2, "ship it")),
            "Active goal (round 2): ship it — /goal off to stop"
        );

        assert_eq!(
            hooks_not_trusted(1),
            "1 hook not trusted yet, so off for this run — run zeroth here interactively to review them"
        );
        assert_eq!(
            hooks_not_trusted(2),
            "2 hooks not trusted yet, so off for this run — run zeroth here interactively to review them"
        );
        assert_ne!(
            with_lang(Lang::Zh, || hooks_not_trusted(2)),
            hooks_not_trusted(2)
        );

        assert_eq!(lang(), Lang::En, "作用域结束后恢复原语言");
    }
}
