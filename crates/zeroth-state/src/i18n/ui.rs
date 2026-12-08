//! `zeroth-ui` 渲染出的界面文案：菜单标签、面板标题、空状态、提示语和状态行散文。
//!
//! 每个字符串一个函数：整个函数体就是对 `super::lang` 的 match，所以漏翻是编译
//! 错误而不是运行时回退，渲染层也仍然是纯函数。
//! **英文分支必须与改动前的字面量逐字节一致**——smoke 套件用 `ZEROTH_LANG=en`
//! 跑，单元测试断言的也是这些原文。

use super::{Lang, lang};

// --- 状态行与离线提示 ---

pub fn offline_verb() -> &'static str {
    match lang() {
        Lang::En => "Waiting for internet",
        Lang::Zh => "正在等待网络",
    }
}

pub fn offline_clause() -> &'static str {
    match lang() {
        Lang::En => "offline for ",
        Lang::Zh => "已离线 ",
    }
}

pub fn offline_row_lead() -> &'static str {
    match lang() {
        Lang::En => "No connection to ",
        Lang::Zh => "无法连接到 ",
    }
}

pub fn offline_row_tail() -> &'static str {
    match lang() {
        Lang::En => " — trying again · ",
        Lang::Zh => " — 正在重试 · ",
    }
}

// --- 菜单与补全 ---

pub fn menu_no_match() -> &'static str {
    match lang() {
        Lang::En => "No matching commands",
        Lang::Zh => "没有匹配的命令",
    }
}

pub fn menu_no_match_skills() -> &'static str {
    match lang() {
        Lang::En => "No matching skills",
        Lang::Zh => "没有匹配的技能",
    }
}

pub fn file_menu_searching() -> &'static str {
    match lang() {
        Lang::En => "Searching…",
        Lang::Zh => "搜索中…",
    }
}

pub fn file_menu_no_match() -> &'static str {
    match lang() {
        Lang::En => "No matching files",
        Lang::Zh => "没有匹配的文件",
    }
}

pub fn file_menu_dir_label() -> &'static str {
    match lang() {
        Lang::En => "Dir",
        Lang::Zh => "目录",
    }
}

pub fn file_menu_file_label() -> &'static str {
    match lang() {
        Lang::En => "File",
        Lang::Zh => "文件",
    }
}

pub fn skill_menu_no_match() -> &'static str {
    match lang() {
        Lang::En => "No matching skills",
        Lang::Zh => "没有匹配的技能",
    }
}

const SHORTCUTS_EN: &[(&str, &str)] = &[
    ("/", " for commands"),
    ("!", " for shell command"),
    ("@", " for file paths"),
    ("$", " for skills"),
    ("↑", " for input history"),
    ("ctrl+r", " to search history"),
    ("shift+enter", " for newline"),
    ("ctrl+v", " for image paste"),
    ("ctrl+w/u/k", " to kill text"),
    ("tab", " to queue next turn"),
    ("alt+↑", " to edit queue"),
    ("ctrl+b", " to background"),
    ("ctrl+o", " for transcript"),
    ("ctrl+d", " for llm context"),
    ("ctrl+t", " to cycle thinking"),
    ("shift+tab", " for permissions"),
    ("esc", " to quit"),
    ("ctrl+c", " to quit"),
];

const SHORTCUTS_ZH: &[(&str, &str)] = &[
    ("/", " 命令"),
    ("!", " 执行 shell 命令"),
    ("@", " 文件路径"),
    ("$", " 技能"),
    ("↑", " 输入历史"),
    ("ctrl+r", " 搜索历史"),
    ("shift+enter", " 换行"),
    ("ctrl+v", " 粘贴图片"),
    ("ctrl+w/u/k", " 删除文本"),
    ("tab", " 排队下一轮"),
    ("alt+↑", " 编辑队列"),
    ("ctrl+b", " 转到后台"),
    ("ctrl+o", " 查看记录"),
    ("ctrl+d", " 查看 llm 上下文"),
    ("ctrl+t", " 切换思考"),
    ("shift+tab", " 设置权限"),
    ("esc", " 退出"),
    ("ctrl+c", " 退出"),
];

pub fn shortcuts() -> &'static [(&'static str, &'static str)] {
    match lang() {
        Lang::En => SHORTCUTS_EN,
        Lang::Zh => SHORTCUTS_ZH,
    }
}

const WORKSPACE_SHORTCUTS_EN: &[(&str, &str)] = &[
    ("/", " for commands"),
    ("!", " for shell command"),
    ("@", " for file paths"),
    ("$", " for skills"),
    ("↑", " for input history"),
    ("ctrl+r", " to search history"),
    ("shift+enter", " for newline"),
    ("ctrl+v", " for image paste"),
    ("ctrl+w/u/k", " to kill text"),
    ("tab", " to queue next turn"),
    ("alt+↑", " to edit queue"),
    ("ctrl+b", " to background"),
    ("ctrl+o", " for transcript"),
    ("ctrl+d", " for llm context"),
    ("ctrl+t", " to cycle thinking"),
    ("shift+tab", " for permissions"),
    ("esc", " to quit"),
    ("ctrl+c", " to quit"),
    ("↓ ←/→ Enter ↑", " for sessions"),
];

const WORKSPACE_SHORTCUTS_ZH: &[(&str, &str)] = &[
    ("/", " 命令"),
    ("!", " 执行 shell 命令"),
    ("@", " 文件路径"),
    ("$", " 技能"),
    ("↑", " 输入历史"),
    ("ctrl+r", " 搜索历史"),
    ("shift+enter", " 换行"),
    ("ctrl+v", " 粘贴图片"),
    ("ctrl+w/u/k", " 删除文本"),
    ("tab", " 排队下一轮"),
    ("alt+↑", " 编辑队列"),
    ("ctrl+b", " 转到后台"),
    ("ctrl+o", " 查看记录"),
    ("ctrl+d", " 查看 llm 上下文"),
    ("ctrl+t", " 切换思考"),
    ("shift+tab", " 设置权限"),
    ("esc", " 退出"),
    ("ctrl+c", " 退出"),
    ("↓ ←/→ Enter ↑", " 会话"),
];

pub fn workspace_shortcuts() -> &'static [(&'static str, &'static str)] {
    match lang() {
        Lang::En => WORKSPACE_SHORTCUTS_EN,
        Lang::Zh => WORKSPACE_SHORTCUTS_ZH,
    }
}

pub fn shortcuts_interrupt() -> (&'static str, &'static str) {
    match lang() {
        Lang::En => ("esc", " to interrupt"),
        Lang::Zh => ("esc", " 中断"),
    }
}

pub fn backtrack_hint_label() -> &'static str {
    match lang() {
        Lang::En => " again to edit previous message",
        Lang::Zh => " 再按一次编辑上一条消息",
    }
}

pub fn shortcuts_backtrack() -> (&'static str, &'static str) {
    match lang() {
        Lang::En => ("esc esc", " to edit previous"),
        Lang::Zh => ("esc esc", " 编辑上一条"),
    }
}

pub fn queued_current_label() -> &'static str {
    match lang() {
        Lang::En => "Pending current turn",
        Lang::Zh => "等待本轮结束",
    }
}

pub fn queued_next_label() -> &'static str {
    match lang() {
        Lang::En => "Queued next turn",
        Lang::Zh => "排队下一轮",
    }
}

pub fn footer_steer_queue_hint() -> &'static str {
    match lang() {
        Lang::En => "Enter steers · Tab queues",
        Lang::Zh => "Enter 插话 · Tab 排队",
    }
}

pub fn tool_run_exit_label() -> &'static str {
    match lang() {
        Lang::En => "exit ",
        Lang::Zh => "退出码 ",
    }
}

pub fn turn_review_hint() -> &'static str {
    match lang() {
        Lang::En => "Review the current worktree with /diff",
        Lang::Zh => "用 /diff 查看当前工作区改动",
    }
}

pub fn search_prompt() -> &'static str {
    match lang() {
        Lang::En => "reverse-i-search: ",
        Lang::Zh => "反向搜索： ",
    }
}

pub fn search_no_match() -> &'static str {
    match lang() {
        Lang::En => "  no match",
        Lang::Zh => "  无匹配",
    }
}

pub fn shell_mode_label() -> &'static str {
    match lang() {
        Lang::En => "Shell mode",
        Lang::Zh => "Shell 模式",
    }
}

// --- 顶栏 ---

const HEADER_HINTS_EN: &[(&str, &str)] = &[("/", "commands"), ("@", "files"), ("?", "shortcuts")];
const HEADER_HINTS_ZH: &[(&str, &str)] = &[("/", "命令"), ("@", "文件"), ("?", "快捷键")];

pub fn header_hints() -> &'static [(&'static str, &'static str)] {
    match lang() {
        Lang::En => HEADER_HINTS_EN,
        Lang::Zh => HEADER_HINTS_ZH,
    }
}

pub fn update_card_title() -> &'static str {
    match lang() {
        Lang::En => "Update available",
        Lang::Zh => "有可用更新",
    }
}

pub fn welcome_tagline() -> &'static str {
    match lang() {
        Lang::En => "an AI coding agent that lives in your terminal",
        Lang::Zh => "住在终端里的 AI 编程代理",
    }
}

// --- 子代理 ---

pub fn agent_manage_hint() -> &'static str {
    match lang() {
        Lang::En => " (↓ to manage · ctrl+o to expand)",
        Lang::Zh => "（↓ 管理 · ctrl+o 展开）",
    }
}

pub fn agent_backgrounded() -> &'static str {
    match lang() {
        Lang::En => "Running in the background (↓ to manage · ctrl+o to expand)",
        Lang::Zh => "正在后台运行（↓ 管理 · ctrl+o 展开）",
    }
}

pub fn agent_prompt_label() -> &'static str {
    match lang() {
        Lang::En => "Prompt:",
        Lang::Zh => "提示：",
    }
}

pub fn agent_response_label() -> &'static str {
    match lang() {
        Lang::En => "Response:",
        Lang::Zh => "回复：",
    }
}

pub fn agent_main_label() -> &'static str {
    match lang() {
        Lang::En => "main",
        Lang::Zh => "主会话",
    }
}

const AGENT_HINT_MAIN_EN: &[(&str, &str)] = &[("↑/↓", " to select"), ("Enter", " to view")];
const AGENT_HINT_MAIN_ZH: &[(&str, &str)] = &[("↑/↓", " 选择"), ("Enter", " 查看")];
const AGENT_HINT_AGENT_EN: &[(&str, &str)] = &[("Enter", " to view"), ("x", " to stop")];
const AGENT_HINT_AGENT_ZH: &[(&str, &str)] = &[("Enter", " 查看"), ("x", " 停止")];
const AGENT_HINT_AGENT_DONE_EN: &[(&str, &str)] = &[("Enter", " to view"), ("x", " to clear")];
const AGENT_HINT_AGENT_DONE_ZH: &[(&str, &str)] = &[("Enter", " 查看"), ("x", " 清除")];

pub fn agent_hint_main() -> &'static [(&'static str, &'static str)] {
    match lang() {
        Lang::En => AGENT_HINT_MAIN_EN,
        Lang::Zh => AGENT_HINT_MAIN_ZH,
    }
}

pub fn agent_hint_agent() -> &'static [(&'static str, &'static str)] {
    match lang() {
        Lang::En => AGENT_HINT_AGENT_EN,
        Lang::Zh => AGENT_HINT_AGENT_ZH,
    }
}

pub fn agent_hint_agent_done() -> &'static [(&'static str, &'static str)] {
    match lang() {
        Lang::En => AGENT_HINT_AGENT_DONE_EN,
        Lang::Zh => AGENT_HINT_AGENT_DONE_ZH,
    }
}

// --- 权限提示 ---

pub fn permission_notice() -> &'static str {
    match lang() {
        Lang::En => "This command requires approval",
        Lang::Zh => "此命令需要批准",
    }
}

pub fn permission_agent_clause(agent: &str) -> String {
    match lang() {
        Lang::En => format!(" · from the {agent} agent"),
        Lang::Zh => format!(" · 来自 {agent} 子代理"),
    }
}

const PERMISSION_AMEND_HINTS_EN: &[(&str, &str)] = &[
    ("Enter", " to reject with this feedback"),
    ("Esc", " to go back"),
];
const PERMISSION_AMEND_HINTS_ZH: &[(&str, &str)] = &[("Enter", " 带上反馈拒绝"), ("Esc", " 返回")];

pub fn permission_amend_hints() -> &'static [(&'static str, &'static str)] {
    match lang() {
        Lang::En => PERMISSION_AMEND_HINTS_EN,
        Lang::Zh => PERMISSION_AMEND_HINTS_ZH,
    }
}

pub fn permission_into_session(target: &str) -> String {
    match lang() {
        Lang::En => format!("into session {target}"),
        Lang::Zh => format!("会话 {target} 内"),
    }
}

pub fn permission_into_program(program: &str, target: &str) -> String {
    match lang() {
        Lang::En => format!("into {program} · session {target}"),
        Lang::Zh => format!("{program} · 会话 {target} 内"),
    }
}

pub fn permission_more_waiting(hidden: usize) -> String {
    match lang() {
        Lang::En => format!("… +{hidden} more waiting"),
        Lang::Zh => format!("… 还有 {hidden} 个等待中"),
    }
}

pub fn permission_hidden_lines(hidden: usize) -> String {
    match lang() {
        Lang::En => format!("… +{hidden} line{}", if hidden == 1 { "" } else { "s" }),
        Lang::Zh => format!("… 还有 {hidden} 行"),
    }
}

pub fn permission_session_scope() -> &'static str {
    match lang() {
        Lang::En => "this session",
        Lang::Zh => "本会话",
    }
}

pub fn permission_edits_scope() -> &'static str {
    match lang() {
        Lang::En => "all edits",
        Lang::Zh => "所有编辑",
    }
}

// --- 提问 ---

pub fn ask_other_label() -> &'static str {
    match lang() {
        Lang::En => "Type something.",
        Lang::Zh => "输入内容。",
    }
}

pub fn ask_confirm_label() -> &'static str {
    match lang() {
        Lang::En => "Submit",
        Lang::Zh => "提交",
    }
}

pub fn ask_chat_label() -> &'static str {
    match lang() {
        Lang::En => "Chat about this",
        Lang::Zh => "就此讨论",
    }
}

pub fn ask_notes_label() -> &'static str {
    match lang() {
        Lang::En => "Notes: ",
        Lang::Zh => "备注： ",
    }
}

pub fn ask_notes_placeholder() -> &'static str {
    match lang() {
        Lang::En => "press n to add notes",
        Lang::Zh => "按 n 添加备注",
    }
}

pub fn ask_review_title() -> &'static str {
    match lang() {
        Lang::En => "Review your answers",
        Lang::Zh => "检查你的回答",
    }
}

pub fn ask_review_question() -> &'static str {
    match lang() {
        Lang::En => "Ready to submit your answers?",
        Lang::Zh => "确定提交回答吗？",
    }
}

pub fn ask_submit_label() -> &'static str {
    match lang() {
        Lang::En => "Submit answers",
        Lang::Zh => "提交回答",
    }
}

pub fn ask_cancel_label() -> &'static str {
    match lang() {
        Lang::En => "Cancel",
        Lang::Zh => "取消",
    }
}

pub fn ask_warning() -> &'static str {
    match lang() {
        Lang::En => "⚠ You have not answered all questions",
        Lang::Zh => "⚠ 还有问题未回答",
    }
}

pub fn ask_timeout_prefix() -> &'static str {
    match lang() {
        Lang::En => "Timeout: ",
        Lang::Zh => "超时：",
    }
}

// --- 工具单元格 ---

pub fn expand_hint() -> &'static str {
    match lang() {
        Lang::En => " (ctrl+o to expand)",
        Lang::Zh => "（ctrl+o 展开）",
    }
}

pub fn hook_cell_ran() -> &'static str {
    match lang() {
        Lang::En => "Ran ",
        Lang::Zh => "运行了 ",
    }
}

pub fn hook_cell_rest(event: &str, count: usize) -> String {
    match lang() {
        Lang::En => format!(" {event} hook{}", if count == 1 { "" } else { "s" }),
        Lang::Zh => format!(" 个 {event} hook"),
    }
}

pub fn hook_cell_config() -> &'static str {
    match lang() {
        Lang::En => "Config: ",
        Lang::Zh => "配置：",
    }
}

pub fn search_label() -> &'static str {
    match lang() {
        Lang::En => "Search",
        Lang::Zh => "搜索",
    }
}

pub fn search_files_label() -> &'static str {
    match lang() {
        Lang::En => "Files",
        Lang::Zh => "文件",
    }
}

pub fn search_no_matches() -> &'static str {
    match lang() {
        Lang::En => "No matches",
        Lang::Zh => "无匹配",
    }
}

pub fn search_retained_label() -> &'static str {
    match lang() {
        Lang::En => "retained results",
        Lang::Zh => "保留结果",
    }
}

pub fn search_output_label() -> &'static str {
    match lang() {
        Lang::En => "Output",
        Lang::Zh => "输出",
    }
}

pub fn search_command_label() -> &'static str {
    match lang() {
        Lang::En => "Command",
        Lang::Zh => "命令",
    }
}

pub fn web_fetch_summary() -> &'static str {
    match lang() {
        Lang::En => "Read ",
        Lang::Zh => "读取 ",
    }
}

pub fn web_fetch_rows_unit() -> &'static str {
    match lang() {
        Lang::En => " rows",
        Lang::Zh => " 行",
    }
}

pub fn web_fetch_chars_unit() -> &'static str {
    match lang() {
        Lang::En => " chars",
        Lang::Zh => " 字符",
    }
}

pub fn tool_no_output() -> &'static str {
    match lang() {
        Lang::En => "(no output)",
        Lang::Zh => "(无输出)",
    }
}

pub fn reasoning_running() -> &'static str {
    match lang() {
        Lang::En => "Thinking…",
        Lang::Zh => "思考中…",
    }
}

pub fn reasoning_done() -> &'static str {
    match lang() {
        Lang::En => "Thought for ",
        Lang::Zh => "思考了 ",
    }
}

pub fn tool_backgrounded() -> &'static str {
    match lang() {
        Lang::En => "Running in the background (↓ to manage)",
        Lang::Zh => "正在后台运行（↓ 管理）",
    }
}

pub fn tool_background_hint() -> &'static str {
    match lang() {
        Lang::En => "(ctrl+b to run in background)",
        Lang::Zh => "(ctrl+b 转到后台运行)",
    }
}

pub fn tool_stop_waiting_hint() -> &'static str {
    match lang() {
        Lang::En => "(ctrl+b to stop waiting)",
        Lang::Zh => "(ctrl+b 停止等待)",
    }
}

pub fn tool_timeout_label() -> &'static str {
    match lang() {
        Lang::En => "wait ",
        Lang::Zh => "等待 ",
    }
}

pub fn tool_running() -> &'static str {
    match lang() {
        Lang::En => "Running…",
        Lang::Zh => "运行中…",
    }
}

pub fn tool_waiting() -> &'static str {
    match lang() {
        Lang::En => "Waiting…",
        Lang::Zh => "等待中…",
    }
}

pub fn tool_writing(lines: usize) -> String {
    match lang() {
        Lang::En => match lines {
            0 => "Writing…".to_string(),
            1 => "Writing 1 line…".to_string(),
            n => format!("Writing {n} lines…"),
        },
        Lang::Zh => match lines {
            0 => "正在写入…".to_string(),
            1 => "正在写入 1 行…".to_string(),
            n => format!("正在写入 {n} 行…"),
        },
    }
}

pub fn tip_label() -> &'static str {
    match lang() {
        Lang::En => "Tip: ",
        Lang::Zh => "提示： ",
    }
}

pub fn session_waiting_row() -> &'static str {
    match lang() {
        Lang::En => "Waiting for input",
        Lang::Zh => "等待输入",
    }
}

pub fn session_password_row() -> &'static str {
    match lang() {
        Lang::En => "Waiting for a password",
        Lang::Zh => "等待输入密码",
    }
}

pub fn session_running_row() -> &'static str {
    match lang() {
        Lang::En => "Still running",
        Lang::Zh => "仍在运行",
    }
}

pub fn session_stopped_row() -> &'static str {
    match lang() {
        Lang::En => "Stopped",
        Lang::Zh => "已停止",
    }
}

pub fn session_row_id() -> &'static str {
    match lang() {
        Lang::En => " · session ",
        Lang::Zh => " · 会话 ",
    }
}

// --- 后台任务视图 ---

pub fn bg_title() -> &'static str {
    match lang() {
        Lang::En => "Background",
        Lang::Zh => "后台",
    }
}

pub fn bg_details_title() -> &'static str {
    match lang() {
        Lang::En => "Shell details",
        Lang::Zh => "Shell 详情",
    }
}

pub fn bg_empty() -> &'static str {
    match lang() {
        Lang::En => "No tasks currently running",
        Lang::Zh => "当前没有正在运行的任务",
    }
}

pub fn bg_list_hints() -> &'static str {
    match lang() {
        Lang::En => "↑/↓ to select · Enter to view · x to stop · Esc to close",
        Lang::Zh => "↑/↓ 选择 · Enter 查看 · x 停止 · Esc 关闭",
    }
}

pub fn bg_empty_hints() -> &'static str {
    match lang() {
        Lang::En => "↑/↓ to select · Enter to view · Esc to close",
        Lang::Zh => "↑/↓ 选择 · Enter 查看 · Esc 关闭",
    }
}

pub fn bg_details_hints() -> &'static str {
    match lang() {
        Lang::En => "← to go back · Esc/Enter/Space to close · x to stop",
        Lang::Zh => "← 返回 · Esc/Enter/Space 关闭 · x 停止",
    }
}

pub fn bg_row_suffix() -> &'static str {
    match lang() {
        Lang::En => " (running)",
        Lang::Zh => "（运行中）",
    }
}

pub fn bg_field_status() -> &'static str {
    match lang() {
        Lang::En => "Status:   ",
        Lang::Zh => "状态：    ",
    }
}

pub fn bg_field_runtime() -> &'static str {
    match lang() {
        Lang::En => "Runtime:  ",
        Lang::Zh => "运行时长：",
    }
}

pub fn bg_field_command() -> &'static str {
    match lang() {
        Lang::En => "Command:  ",
        Lang::Zh => "命令：    ",
    }
}

pub fn bg_field_from() -> &'static str {
    match lang() {
        Lang::En => "From:     ",
        Lang::Zh => "来自：    ",
    }
}

pub fn bg_output_label() -> &'static str {
    match lang() {
        Lang::En => "Output:",
        Lang::Zh => "输出：",
    }
}

pub fn bg_status_running() -> &'static str {
    match lang() {
        Lang::En => "running",
        Lang::Zh => "运行中",
    }
}

// --- 状态条 ---

pub fn status_tokens(count: &str) -> String {
    match lang() {
        Lang::En => format!("{count} tokens"),
        Lang::Zh => format!("{count} 个 token"),
    }
}

pub fn status_retrying(attempt: u32, max: u32) -> String {
    match lang() {
        Lang::En => format!("retrying {attempt}/{max}"),
        Lang::Zh => format!("正在重试 {attempt}/{max}"),
    }
}

pub fn status_thinking_for(elapsed: &str) -> String {
    match lang() {
        Lang::En => format!("Thinking for {elapsed}"),
        Lang::Zh => format!("思考了 {elapsed}"),
    }
}

pub fn status_turn_summary(verb: &str, elapsed: &str) -> String {
    match lang() {
        Lang::En => format!("{verb} for {elapsed}"),
        Lang::Zh => format!("{verb}，耗时 {elapsed}"),
    }
}

pub fn status_shells_running(count: usize) -> String {
    match lang() {
        Lang::En => format!(
            "{count} shell{} still running",
            if count == 1 { "" } else { "s" }
        ),
        Lang::Zh => format!("{count} 个 shell 仍在运行"),
    }
}

// --- 自动化（定时唤醒 / 循环 / 目标） ---

/// `/loop` 行首的标签。
pub fn schedule_loop_tag() -> &'static str {
    match lang() {
        Lang::En => "loop",
        Lang::Zh => "循环",
    }
}

/// 单次唤醒（没有 `/loop`）行首的标签。
pub fn schedule_wakeup_tag() -> &'static str {
    match lang() {
        Lang::En => "wakeup",
        Lang::Zh => "唤醒",
    }
}

/// `/goal` 行首的标签。
pub fn schedule_goal_tag() -> &'static str {
    match lang() {
        Lang::En => "goal",
        Lang::Zh => "目标",
    }
}

/// 固定间隔的说明。
pub fn schedule_every(interval: &str) -> String {
    match lang() {
        Lang::En => format!("every {interval}"),
        Lang::Zh => format!("每 {interval}"),
    }
}

/// 已武装的定时唤醒还剩多久。
pub fn schedule_next_wakeup(remaining: &str) -> String {
    match lang() {
        Lang::En => format!("next wakeup in {remaining}"),
        Lang::Zh => format!("下次唤醒 {remaining}"),
    }
}

/// 循环在跑，但此刻没有武装的定时器（回合正在跑，或动态循环还没排下一次）。
pub fn schedule_waiting() -> &'static str {
    match lang() {
        Lang::En => "waiting for the next wakeup",
        Lang::Zh => "等待下次唤醒",
    }
}

/// 循环/目标跑到第几轮。
pub fn schedule_round(round: usize, cap: usize) -> String {
    match lang() {
        Lang::En => format!("round {round} of {cap}"),
        Lang::Zh => format!("第 {round}/{cap} 轮"),
    }
}

/// 定时唤醒里的取消提示：告诉用户谁能让它停下。
pub fn schedule_cancel_hint() -> &'static str {
    match lang() {
        Lang::En => "the model stops it with schedule_wakeup stop=true",
        Lang::Zh => "由模型用 schedule_wakeup stop=true 停止",
    }
}

// --- 杂项提示 ---

pub fn compacted_notice() -> &'static str {
    match lang() {
        Lang::En => "Context compacted",
        Lang::Zh => "上下文已压缩",
    }
}

pub fn shell_connect_model() -> &'static str {
    match lang() {
        Lang::En => "Connect a model → ",
        Lang::Zh => "连接模型 → ",
    }
}

// --- Hooks 视图 ---

pub fn hooks_hook_noun(n: usize) -> String {
    match lang() {
        Lang::En => format!("{n} hook{}", if n == 1 { "" } else { "s" }),
        Lang::Zh => format!("{n} 个 hook"),
    }
}

pub fn hooks_configured(noun: &str) -> String {
    match lang() {
        Lang::En => format!("{noun} configured"),
        Lang::Zh => format!("已配置 {noun}"),
    }
}

pub fn hooks_untrusted_note(is: &str, does: &str, which: &str, noun: &str) -> String {
    match lang() {
        Lang::En => format!(
            "{noun} {is} not trusted and {does} not run — open {which} and press Enter to trust it"
        ),
        Lang::Zh => format!("{noun} 未受信任，不会运行 —— 打开 {which} 并按 Enter 信任它"),
    }
}

pub fn hooks_event_field() -> &'static str {
    match lang() {
        Lang::En => "Event:",
        Lang::Zh => "事件：",
    }
}

pub fn hooks_matcher_field() -> &'static str {
    match lang() {
        Lang::En => "Matcher:",
        Lang::Zh => "匹配：",
    }
}

pub fn hooks_type_field() -> &'static str {
    match lang() {
        Lang::En => "Type:",
        Lang::Zh => "类型：",
    }
}

pub fn hooks_source_field() -> &'static str {
    match lang() {
        Lang::En => "Source:",
        Lang::Zh => "来源：",
    }
}

pub fn hooks_trust_field() -> &'static str {
    match lang() {
        Lang::En => "Trust:",
        Lang::Zh => "信任：",
    }
}

pub fn hooks_command_field() -> &'static str {
    match lang() {
        Lang::En => "Command:",
        Lang::Zh => "命令：",
    }
}

pub fn hooks_status_message(message: &str) -> String {
    match lang() {
        Lang::En => format!("Status message: {message}"),
        Lang::Zh => format!("状态消息：{message}"),
    }
}

pub fn hooks_matchers_title(event: &str) -> String {
    match lang() {
        Lang::En => format!("{event} - Matchers"),
        Lang::Zh => format!("{event} - 匹配器"),
    }
}

pub fn hooks_matcher_heading(event: &str, matcher: &str) -> String {
    match lang() {
        Lang::En => format!("{event} - Matcher: {matcher}"),
        Lang::Zh => format!("{event} - 匹配：{matcher}"),
    }
}

// --- 其余页面 ---

pub fn more_hidden(hidden: usize) -> String {
    match lang() {
        Lang::En => format!(" +{hidden} more"),
        Lang::Zh => format!(" 还有 {hidden} 个"),
    }
}

// --- 差异视图 ---

pub fn diff_reading_title() -> &'static str {
    match lang() {
        Lang::En => "Reading Git changes…",
        Lang::Zh => "正在读取 Git 改动…",
    }
}

pub fn diff_reading_body() -> &'static str {
    match lang() {
        Lang::En => "Inspecting the working tree and index.",
        Lang::Zh => "正在检查工作区与索引。",
    }
}

pub fn diff_unable_title() -> &'static str {
    match lang() {
        Lang::En => "Unable to load Git changes",
        Lang::Zh => "无法加载 Git 改动",
    }
}

pub fn diff_clean_title() -> &'static str {
    match lang() {
        Lang::En => "Working tree clean",
        Lang::Zh => "工作区干净",
    }
}

pub fn diff_clean_body() -> &'static str {
    match lang() {
        Lang::En => "No staged, unstaged, or untracked changes.",
        Lang::Zh => "没有已暂存、未暂存或未跟踪的改动。",
    }
}

pub fn diff_no_match_body() -> &'static str {
    match lang() {
        Lang::En => "Change the filter or clear your search to see more changes.",
        Lang::Zh => "修改筛选条件或清除搜索以查看更多改动。",
    }
}

pub fn diff_change_count(count: usize) -> String {
    match lang() {
        Lang::En => format!("{count} {}", if count == 1 { "change" } else { "changes" }),
        Lang::Zh => format!("{count} 处改动"),
    }
}

pub fn diff_git_changes_heading() -> &'static str {
    match lang() {
        Lang::En => "  Git changes",
        Lang::Zh => "  Git 改动",
    }
}

pub fn diff_preview_totals() -> &'static str {
    match lang() {
        Lang::En => "  preview totals",
        Lang::Zh => "  预览合计",
    }
}

pub fn diff_working_tree_index() -> &'static str {
    match lang() {
        Lang::En => "Working tree and index",
        Lang::Zh => "工作区与索引",
    }
}

pub fn diff_filters_range() -> &'static str {
    match lang() {
        Lang::En => " 1–4 filters",
        Lang::Zh => " 1–4 个筛选",
    }
}

pub fn diff_filter_placeholder() -> &'static str {
    match lang() {
        Lang::En => "Filter files…   / to search",
        Lang::Zh => "筛选文件…   / 搜索",
    }
}

pub fn diff_refreshing() -> &'static str {
    match lang() {
        Lang::En => "Refreshing… ",
        Lang::Zh => "正在刷新… ",
    }
}

pub fn diff_files_pane() -> &'static str {
    match lang() {
        Lang::En => "Files",
        Lang::Zh => "文件",
    }
}

pub fn diff_patch_pane() -> &'static str {
    match lang() {
        Lang::En => "Patch",
        Lang::Zh => "补丁",
    }
}

pub fn diff_no_textual_changes() -> &'static str {
    match lang() {
        Lang::En => "No textual changes",
        Lang::Zh => "没有文本改动",
    }
}

pub fn diff_no_textual_body() -> &'static str {
    match lang() {
        Lang::En => "This change has no text patch to display.",
        Lang::Zh => "此改动没有可显示的文本补丁。",
    }
}

pub fn diff_files_focus() -> &'static str {
    match lang() {
        Lang::En => "Files focus",
        Lang::Zh => "文件焦点",
    }
}

pub fn diff_patch_focus() -> &'static str {
    match lang() {
        Lang::En => "Patch focus",
        Lang::Zh => "补丁焦点",
    }
}

// --- 登录 / 导出 / 恢复 ---

pub fn login_enter_key(name: &str) -> String {
    match lang() {
        Lang::En => format!("Enter your {name} key"),
        Lang::Zh => format!("输入你的 {name} key"),
    }
}

pub fn login_enter_api_key(name: &str) -> String {
    match lang() {
        Lang::En => format!("Enter your {name} API key"),
        Lang::Zh => format!("输入你的 {name} API key"),
    }
}

pub fn login_enter_api_token(name: &str) -> String {
    match lang() {
        Lang::En => format!("Enter your {name} API token"),
        Lang::Zh => format!("输入你的 {name} API token"),
    }
}

pub fn login_enter_server_url(name: &str) -> String {
    match lang() {
        Lang::En => format!("Enter your {name} server URL"),
        Lang::Zh => format!("输入你的 {name} 服务器 URL"),
    }
}

pub fn login_cancel() -> &'static str {
    match lang() {
        Lang::En => "Cancel",
        Lang::Zh => "取消",
    }
}

pub fn login_choose_action(action: &str, name: &str) -> String {
    match lang() {
        Lang::En => format!("{action} · {name}?"),
        Lang::Zh => format!("{action} · {name}？"),
    }
}

pub fn login_provider_fallback() -> &'static str {
    match lang() {
        Lang::En => "the provider",
        Lang::Zh => "提供方",
    }
}

pub fn resume_filter_cwd() -> &'static str {
    match lang() {
        Lang::En => "Cwd",
        Lang::Zh => "目录",
    }
}

pub fn resume_filter_all() -> &'static str {
    match lang() {
        Lang::En => "All",
        Lang::Zh => "全部",
    }
}

pub fn resume_sort_updated() -> &'static str {
    match lang() {
        Lang::En => "Updated",
        Lang::Zh => "更新时间",
    }
}

pub fn resume_sort_created() -> &'static str {
    match lang() {
        Lang::En => "Created",
        Lang::Zh => "创建时间",
    }
}

pub fn resume_filter_field() -> &'static str {
    match lang() {
        Lang::En => "Filter:",
        Lang::Zh => "筛选：",
    }
}

pub fn resume_sort_field() -> &'static str {
    match lang() {
        Lang::En => "Sort:",
        Lang::Zh => "排序：",
    }
}

// --- 后台 / 技能 / 模型 ---

pub fn bg_active_shells(count: usize) -> String {
    match lang() {
        Lang::En => format!("{count} active shell{}", if count == 1 { "" } else { "s" }),
        Lang::Zh => format!("{count} 个活动 shell"),
    }
}

pub fn bg_showing_lines(shown: usize) -> String {
    match lang() {
        Lang::En => format!("Showing {shown} line{}", if shown == 1 { "" } else { "s" }),
        Lang::Zh => format!("显示 {shown} 行"),
    }
}

pub fn skills_count(n: usize) -> String {
    match lang() {
        Lang::En => format!("{n} skill{}", if n == 1 { "" } else { "s" }),
        Lang::Zh => format!("{n} 个技能"),
    }
}

pub fn model_more(arrow: &str, hidden: usize, direction: &str) -> String {
    match lang() {
        Lang::En => format!("{arrow}{hidden} more {direction}"),
        Lang::Zh => format!("{arrow}{direction}还有 {hidden} 个"),
    }
}

pub fn model_direction_above() -> &'static str {
    match lang() {
        Lang::En => "above",
        Lang::Zh => "上方",
    }
}

pub fn model_direction_below() -> &'static str {
    match lang() {
        Lang::En => "below",
        Lang::Zh => "下方",
    }
}

pub fn model_error(message: &str) -> String {
    match lang() {
        Lang::En => format!("Error: {message}"),
        Lang::Zh => format!("错误：{message}"),
    }
}

pub fn model_unavailable(provider: &str) -> String {
    match lang() {
        Lang::En => format!("{provider} unavailable"),
        Lang::Zh => format!("{provider} 不可用"),
    }
}

pub fn model_providers_unavailable(count: usize) -> String {
    match lang() {
        Lang::En => format!("{count} providers unavailable"),
        Lang::Zh => format!("{count} 个提供方不可用"),
    }
}

pub fn context_tool_calls(n: usize) -> String {
    match lang() {
        Lang::En => format!("{n} tool call{}", if n == 1 { "" } else { "s" }),
        Lang::Zh => format!("{n} 个工具调用"),
    }
}

pub fn context_images(n: usize) -> String {
    match lang() {
        Lang::En => format!("{n} image{}", if n == 1 { "" } else { "s" }),
        Lang::Zh => format!("{n} 张图片"),
    }
}

pub fn context_messages(n: usize) -> String {
    match lang() {
        Lang::En => format!("{n} message{}", if n == 1 { "" } else { "s" }),
        Lang::Zh => format!("{n} 条消息"),
    }
}

pub fn context_token_unit(n: usize) -> &'static str {
    match lang() {
        Lang::En => {
            if n == 1 {
                "token"
            } else {
                "tokens"
            }
        }
        Lang::Zh => "个 token",
    }
}

pub fn usage_in_separator() -> &'static str {
    match lang() {
        Lang::En => " in · ",
        Lang::Zh => " 输入 · ",
    }
}

pub fn usage_out_label() -> &'static str {
    match lang() {
        Lang::En => " out",
        Lang::Zh => " 输出",
    }
}

pub fn usage_cache_read(count: &str) -> String {
    match lang() {
        Lang::En => format!("{count} read"),
        Lang::Zh => format!("{count} 读取"),
    }
}

pub fn usage_cache_written(count: &str) -> String {
    match lang() {
        Lang::En => format!("{count} written"),
        Lang::Zh => format!("{count} 写入"),
    }
}

pub fn usage_no_cache_reads() -> &'static str {
    match lang() {
        Lang::En => "no cache reads",
        Lang::Zh => "无缓存读取",
    }
}

pub fn usage_of_window(window: &str) -> String {
    match lang() {
        Lang::En => format!(" of {window} tokens ("),
        Lang::Zh => format!(" / {window} 个 token（"),
    }
}

pub fn usage_cached_label() -> &'static str {
    match lang() {
        Lang::En => " cached",
        Lang::Zh => " 已缓存",
    }
}

pub fn usage_request_separator(count: u64) -> String {
    match lang() {
        Lang::En => format!(" request{} · ", if count == 1 { "" } else { "s" }),
        Lang::Zh => " 个请求 · ".to_string(),
    }
}

pub fn usage_more(hidden: usize) -> String {
    match lang() {
        Lang::En => format!("… {hidden} more"),
        Lang::Zh => format!("… 还有 {hidden} 个"),
    }
}

pub fn ask_question_heading(n: usize) -> String {
    match lang() {
        Lang::En => format!("Question {n}"),
        Lang::Zh => format!("问题 {n}"),
    }
}

fn hint(key: &'static str, en: &'static str, zh: &'static str) -> (&'static str, &'static str) {
    match lang() {
        Lang::En => (key, en),
        Lang::Zh => (key, zh),
    }
}

pub fn ask_hint_accept() -> (&'static str, &'static str) {
    hint("Enter", " to accept", " 接受")
}

pub fn ask_hint_newline() -> (&'static str, &'static str) {
    hint("Shift+Enter", " for newline", " 换行")
}

pub fn ask_hint_back() -> (&'static str, &'static str) {
    hint("Esc", " to go back", " 返回")
}

pub fn ask_hint_save_back() -> (&'static str, &'static str) {
    hint("Enter/Esc", " to save and go back", " 保存并返回")
}

pub fn ask_hint_select() -> (&'static str, &'static str) {
    hint("Enter", " to select", " 选择")
}

pub fn ask_hint_navigate_tab() -> (&'static str, &'static str) {
    hint("Tab/Arrow keys", " to navigate", " 导航")
}

pub fn ask_hint_navigate_arrows() -> (&'static str, &'static str) {
    hint("↑/↓", " to navigate", " 导航")
}

pub fn ask_hint_add_notes() -> (&'static str, &'static str) {
    hint("n", " to add notes", " 添加备注")
}

pub fn ask_hint_cancel() -> (&'static str, &'static str) {
    hint("Esc", " to cancel", " 取消")
}

pub fn agent_count(n: usize) -> String {
    match lang() {
        Lang::En => format!("{n} agent{}", if n == 1 { "" } else { "s" }),
        Lang::Zh => format!("{n} 个代理"),
    }
}

pub fn agent_done(tool_uses: usize, tokens: &str, elapsed: &str) -> String {
    match lang() {
        Lang::En => format!(
            "Done ({tool_uses} tool use{} · {tokens} tokens · {elapsed})",
            if tool_uses == 1 { "" } else { "s" }
        ),
        Lang::Zh => format!("完成（{tool_uses} 次工具调用 · {tokens} 个 token · {elapsed}）"),
    }
}

pub fn agent_launched(count: usize) -> String {
    match lang() {
        Lang::En => format!(
            "{count} background agent{} launched",
            if count == 1 { "" } else { "s" }
        ),
        Lang::Zh => format!("已启动 {count} 个后台代理"),
    }
}

pub fn agent_finished(phrase: &str) -> String {
    match lang() {
        Lang::En => format!("{phrase} finished"),
        Lang::Zh => format!("{phrase} 已完成"),
    }
}

pub fn agent_running(phrase: &str) -> String {
    match lang() {
        Lang::En => format!("Running {phrase}…"),
        Lang::Zh => format!("{phrase} 正在运行…"),
    }
}

pub fn agent_initializing() -> &'static str {
    match lang() {
        Lang::En => "Initializing…",
        Lang::Zh => "正在初始化…",
    }
}

pub fn agent_label() -> &'static str {
    match lang() {
        Lang::En => "Agent",
        Lang::Zh => "代理",
    }
}

pub fn agent_interrupted() -> &'static str {
    match lang() {
        Lang::En => "Interrupted",
        Lang::Zh => "已中断",
    }
}

pub fn agent_failed() -> &'static str {
    match lang() {
        Lang::En => "Failed",
        Lang::Zh => "失败",
    }
}

pub fn agent_tool_uses(n: usize) -> String {
    match lang() {
        Lang::En => format!(" · {n} tool use{}", if n == 1 { "" } else { "s" }),
        Lang::Zh => format!(" · {n} 次工具调用"),
    }
}

pub fn agent_tokens(count: &str) -> String {
    match lang() {
        Lang::En => format!(" · {count} tokens"),
        Lang::Zh => format!(" · {count} 个 token"),
    }
}

pub fn offline_attempts(n: u32) -> String {
    match lang() {
        Lang::En => format!("{n} attempt{}", if n == 1 { "" } else { "s" }),
        Lang::Zh => format!("第 {n} 次"),
    }
}

pub fn review_new_hooks_found(n: usize) -> String {
    match lang() {
        Lang::En => format!("{n} new hook{} found", if n == 1 { "" } else { "s" }),
        Lang::Zh => format!("发现 {n} 个新 hook"),
    }
}

pub fn review_hooks_changed(n: usize) -> String {
    match lang() {
        Lang::En => format!("{n} hook{} changed", if n == 1 { "" } else { "s" }),
        Lang::Zh => format!("{n} 个 hook 已更改"),
    }
}

pub fn review_hooks_to_review(all: usize, new: usize, changed: usize) -> String {
    match lang() {
        Lang::En => format!("{all} hooks to review · {new} new, {changed} changed"),
        Lang::Zh => format!("{all} 个 hook 待检查 · 新增 {new}，更改 {changed}"),
    }
}

pub fn file_read_lines(n: usize) -> String {
    match lang() {
        Lang::En => format!("Read {n} line{}", if n == 1 { "" } else { "s" }),
        Lang::Zh => format!("读取 {n} 行"),
    }
}

pub fn search_match_count(n: usize) -> String {
    match lang() {
        Lang::En => format!("{n} match{}", if n == 1 { "" } else { "es" }),
        Lang::Zh => format!("{n} 个匹配"),
    }
}

pub fn search_file_count(n: usize) -> String {
    match lang() {
        Lang::En => format!("{n} file{}", if n == 1 { "" } else { "s" }),
        Lang::Zh => format!("{n} 个文件"),
    }
}

pub fn search_result_count(n: usize) -> String {
    match lang() {
        Lang::En => format!("{n} result{}", if n == 1 { "" } else { "s" }),
        Lang::Zh => format!("{n} 个结果"),
    }
}

pub fn reasoning_expand_hint() -> &'static str {
    match lang() {
        Lang::En => " (click to expand)",
        Lang::Zh => "（点击展开）",
    }
}

pub fn reasoning_collapse_hint() -> &'static str {
    match lang() {
        Lang::En => " (click to collapse)",
        Lang::Zh => "（点击折叠）",
    }
}

pub fn tasks_total_label() -> &'static str {
    match lang() {
        Lang::En => " tasks (",
        Lang::Zh => " 个任务（",
    }
}

pub fn tasks_done_label() -> &'static str {
    match lang() {
        Lang::En => " done, ",
        Lang::Zh => " 完成，",
    }
}

pub fn tasks_in_progress_label() -> &'static str {
    match lang() {
        Lang::En => " in progress, ",
        Lang::Zh => " 进行中，",
    }
}

pub fn tasks_open_label() -> &'static str {
    match lang() {
        Lang::En => " open)",
        Lang::Zh => " 待办）",
    }
}

pub fn task_status_in_progress() -> &'static str {
    match lang() {
        Lang::En => "in progress",
        Lang::Zh => "进行中",
    }
}

pub fn task_status_pending() -> &'static str {
    match lang() {
        Lang::En => "pending",
        Lang::Zh => "待办",
    }
}

pub fn task_status_completed() -> &'static str {
    match lang() {
        Lang::En => "completed",
        Lang::Zh => "已完成",
    }
}

pub fn task_blocked_by() -> &'static str {
    match lang() {
        Lang::En => " blocked by ",
        Lang::Zh => " 被阻塞于 ",
    }
}

pub fn scratchpad_edits(n: usize) -> String {
    match lang() {
        Lang::En => format!("scratchpad edit{}", if n == 1 { "" } else { "s" }),
        Lang::Zh => "暂存区编辑".to_string(),
    }
}

pub fn tool_errors(n: usize) -> String {
    match lang() {
        Lang::En => format!("{n} err"),
        Lang::Zh => format!("{n} 个错误"),
    }
}

pub fn tool_group_clock(time: &str, printed: usize) -> String {
    match lang() {
        Lang::En => match printed {
            1 => format!(" ({time} · 1 line)"),
            n => format!(" ({time} · {n} lines)"),
        },
        Lang::Zh => match printed {
            1 => format!(" ({time} · 1 行)"),
            n => format!(" ({time} · {n} 行)"),
        },
    }
}

pub fn tool_more_lines_clock(hidden: usize, clock: &str) -> String {
    match lang() {
        Lang::En => format!("+{hidden} lines {clock}"),
        Lang::Zh => format!("+{hidden} 行 {clock}"),
    }
}

pub fn group_search_noun(n: usize) -> String {
    match lang() {
        Lang::En => format!("search{}", if n == 1 { "" } else { "es" }),
        Lang::Zh => "搜索".to_string(),
    }
}

pub fn group_file_noun(n: usize) -> String {
    match lang() {
        Lang::En => format!("file{}", if n == 1 { "" } else { "s" }),
        Lang::Zh => "文件".to_string(),
    }
}

pub fn group_directory_noun(n: usize) -> String {
    match lang() {
        Lang::En => format!("director{}", if n == 1 { "y" } else { "ies" }),
        Lang::Zh => "目录".to_string(),
    }
}

pub fn group_verb_edit(active: bool) -> &'static str {
    match (lang(), active) {
        (Lang::En, true) => "making",
        (Lang::En, false) => "made",
        (Lang::Zh, true) => "正在编辑",
        (Lang::Zh, false) => "已编辑",
    }
}

pub fn group_verb_search(active: bool) -> &'static str {
    match (lang(), active) {
        (Lang::En, true) => "running",
        (Lang::En, false) => "ran",
        (Lang::Zh, true) => "正在搜索",
        (Lang::Zh, false) => "已搜索",
    }
}

pub fn group_verb_read(active: bool) -> &'static str {
    match (lang(), active) {
        (Lang::En, true) => "reading",
        (Lang::En, false) => "read",
        (Lang::Zh, true) => "正在读取",
        (Lang::Zh, false) => "已读取",
    }
}

pub fn group_verb_list(active: bool) -> &'static str {
    match (lang(), active) {
        (Lang::En, true) => "listing",
        (Lang::En, false) => "listed",
        (Lang::Zh, true) => "正在列出",
        (Lang::Zh, false) => "已列出",
    }
}

pub fn resume_filter_field_spaced() -> &'static str {
    match lang() {
        Lang::En => "Filter: ",
        Lang::Zh => "筛选：",
    }
}

pub fn resume_sort_field_spaced() -> &'static str {
    match lang() {
        Lang::En => "Sort: ",
        Lang::Zh => "排序：",
    }
}

/// F10 未读指示：`12 new` / `12 条新内容`。
pub fn jump_unseen(rows: u64) -> String {
    match lang() {
        Lang::En => format!("{rows} new"),
        Lang::Zh => format!("{rows} 条新内容"),
    }
}

// --- C11 折叠摘要行（docs/ui/redesign.md §1.3.4）---

/// 已结束回合的摘要行：多少工具、跑了几秒、怎么展开。
pub fn collapsed_turn(tools: usize, secs: u64) -> String {
    match lang() {
        Lang::En => {
            let noun = if tools == 1 { "tool" } else { "tools" };
            format!("Ran {tools} {noun} · {secs}s · ctrl+o to expand")
        }
        Lang::Zh => format!("执行了 {tools} 个工具 · {secs}s · ctrl+o 展开"),
    }
}

/// 有工具失败的回合：失败数提到最前，整行红字。
pub fn collapsed_turn_failed(failed: usize, tools: usize, secs: u64) -> String {
    match lang() {
        Lang::En => {
            let noun = if tools == 1 { "tool" } else { "tools" };
            format!("✗ {failed} failed · Ran {tools} {noun} · {secs}s · ctrl+o to expand")
        }
        Lang::Zh => format!("✗ {failed} 个失败 · 执行了 {tools} 个工具 · {secs}s · ctrl+o 展开"),
    }
}

// --- 回合进行中的等待行（docs/ui/redesign.md §1.13）---

/// 等待行的第一段：steer 的消息在等哪个工具。
pub fn steer_waits_on(tool: &str) -> String {
    match lang() {
        Lang::En => format!("with {tool}"),
        Lang::Zh => format!("与 {tool} 一起送达"),
    }
}

/// 等待行的第二段：该工具已经运行了多久。
pub fn steer_running_for(secs: u64) -> String {
    match lang() {
        Lang::En => format!("running {secs}s"),
        Lang::Zh => format!("已运行 {secs}s"),
    }
}

/// 等待行的第三段：打断的代价。只读工具不必劝，直接说可以打断。
pub fn steer_cost_free() -> &'static str {
    match lang() {
        Lang::En => "safe to interrupt",
        Lang::Zh => "可随时打断",
    }
}

/// 会写盘或长时间运行的工具：杀掉会留下半写产物。
pub fn steer_cost_costly() -> &'static str {
    match lang() {
        Lang::En => "interrupting leaves half-written state",
        Lang::Zh => "打断会留下半写产物",
    }
}

/// 能转后台的命令：打断不损失任何东西，因为进程继续跑。
pub fn steer_cost_background() -> &'static str {
    match lang() {
        Lang::En => "moves to the background instead",
        Lang::Zh => "转后台继续跑，不会中断",
    }
}

/// 正在等用户回答：反过来劝用户先回答。
pub fn steer_cost_stuck() -> &'static str {
    match lang() {
        Lang::En => "waiting for your answer",
        Lang::Zh => "正在等你的确认",
    }
}

/// 等待行下面的按键说明。`ctrl+g` 是 `ctrl+enter` 的通用回退：Apple Terminal
/// 不实现扩展按键上报，会把 `ctrl+enter` 吞掉（`docs/ui/redesign.md` §1.13）。
pub fn steer_keys() -> &'static str {
    match lang() {
        Lang::En => "Enter inject · Tab queue · ctrl+enter / ctrl+g send now",
        Lang::Zh => "Enter 注入 · Tab 排队 · ctrl+enter / ctrl+g 立即发送",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::with_lang;

    #[test]
    fn english_matches_the_original_literals() {
        assert_eq!(with_lang(Lang::En, menu_no_match), "No matching commands");
        assert_eq!(with_lang(Lang::En, file_menu_no_match), "No matching files");
        assert_eq!(with_lang(Lang::En, expand_hint), " (ctrl+o to expand)");
        assert_eq!(with_lang(Lang::En, reasoning_done), "Thought for ");
        assert_eq!(with_lang(Lang::En, || tool_writing(2)), "Writing 2 lines…");
        assert_eq!(
            with_lang(Lang::En, || status_shells_running(1)),
            "1 shell still running"
        );
        assert_eq!(
            with_lang(Lang::En, || permission_agent_clause("scout")),
            " · from the scout agent"
        );
        assert_eq!(with_lang(Lang::En, shortcuts)[0], ("/", " for commands"));
    }

    #[test]
    fn chinese_is_present_and_differs() {
        assert!(with_lang(Lang::Zh, || !menu_no_match().is_empty()));
        assert_ne!(
            with_lang(Lang::En, menu_no_match),
            with_lang(Lang::Zh, menu_no_match)
        );
        assert_ne!(
            with_lang(Lang::En, file_menu_no_match),
            with_lang(Lang::Zh, file_menu_no_match)
        );
        assert_ne!(
            with_lang(Lang::En, || tool_writing(3)),
            with_lang(Lang::Zh, || tool_writing(3))
        );
        assert_ne!(
            with_lang(Lang::En, || permission_agent_clause("scout")),
            with_lang(Lang::Zh, || permission_agent_clause("scout"))
        );
        assert!(with_lang(Lang::Zh, || !ask_review_title().is_empty()));
    }
}
