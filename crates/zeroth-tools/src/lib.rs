//! 工具调用的基础原语——**纯逻辑，有单元测试**（见 `docs/tools/tools.md`）。
//!
//! 这里放真实后端向模型提供 `bash` / `read` / `write` / `edit` 等工具时所需的
//! 除 I/O 之外的一切：
//!
//! - 工具**定义**（[`tool_specs`]）——请求 `tools` 数组里的 Chat Completions
//!   `{"type":"function", …}` 条目；
//! - **参数**结构与 JSON 解析（[`BashArgs`] 等）；
//! - **编辑引擎**（[`apply_edit`]）——精确的 `old_string`→`new_string` 替换；
//! - **读取格式化器**（[`format_read`]）——与 write/edit 正文相同的
//!   `{n:>W} {text}` 行号栅栏；
//! - 一个小型行级 **diff**（[`diff_lines`]），驱动 `(+A −D)` 摘要与
//!   diff 着色单元格；
//! - 表头**摘要**（[`summarize_call`]、[`display_name`]）以及面向模型的
//!   **输出框定**/**截断**辅助函数。
//!
//! 真正执行命令、访问文件系统的边界在 `exec`；驱动它的循环在 `agent`。

pub mod host;
mod progress;
pub mod secrets;

pub use progress::ToolProgress;

mod args;
mod diff;
mod edit;
mod file;
mod outcome;
mod output;
mod specs;
mod summary;
mod wait;
mod wakeup;

#[cfg(test)]
mod tests;

pub use args::{
    AgentArgs, AgentIdArgs, AgentOutputArgs, AgentSendArgs, BashArgs, EditArgs, GlobArgs, GrepArgs,
    KillArgs, ReadArgs, RememberArgs, SendArgs, SessionArgs, ShowImageArgs, WaitArgs, WebFetchArgs,
    WebSearchArgs, WriteArgs, parse_args,
};
pub use diff::{
    DIFF_CONTEXT_LINES, DIFF_MAX_LINES, Diff, DiffLine, FILE_STATE_NOTE, diff_lines, diff_summary,
    edit_ack, render_numbered_content, render_numbered_diff, update_report, write_ack,
    write_report,
};
pub use edit::{EditError, EditOp, EditResult, apply_edit, apply_edits};
pub use file::{
    READ_DEFAULT_LIMIT, READ_IMAGE_MAX_BYTES, READ_IMAGE_SOURCE_MAX_BYTES, display_path,
    format_read, image_attachment_note, is_file_tool, is_image_path,
};
pub use outcome::ToolOutcome;
pub use output::{TOOL_OUTPUT_MAX_BYTES, TOOL_ROW_MAX_CHARS, format_exec_output, truncate_output};
pub use specs::{
    AGENT_TOOL_NAME, ASK_TOOL_DISPLAY, ASK_TOOL_NAME, GLOB_TOOL, GREP_TOOL, SHOW_IMAGE_DISPLAY,
    SHOW_IMAGE_TOOL, TOOL_NAMES, WAKEUP_TOOL_NAME, agent_companion_specs, allowed_specs, ask_spec,
    format_hits, is_agent_companion, is_deferred_tool, partition_initial_specs, remember_spec,
    schedule_wakeup_spec, search_deferred_specs, skill_spec, subagent_tool_specs, task_specs,
    tool_search_spec, tool_specs, tool_specs_with_agents, web_specs,
};
pub use summary::{
    WEB_HEADER_URL_CHARS, batch_is_parallelizable, call_description, display_name,
    flatten_one_line, is_parallel_safe, legacy_session_call, session_title, summarize_call,
    summarize_call_naming,
};
pub use wait::{
    AGENT_WAIT_MAX_SECS, BASH_DEFAULT_TIMEOUT_MS, BASH_MAX_TIMEOUT_MS, REAPED_NOTE, SEND_WAIT_MS,
    SESSION_DEFAULT_TIMEOUT_MS, agent_output_wait_ms, bash_wait_ms, session_wait_ms,
    without_trailing_ampersand,
};
pub use wakeup::{WakeupRequest, WakeupSink, run_wakeup};

pub use zeroth_model::tool_names::{
    AGENT_KILL_DISPLAY, AGENT_KILL_TOOL, AGENT_LIST_DISPLAY, AGENT_LIST_TOOL, AGENT_OUTPUT_DISPLAY,
    AGENT_OUTPUT_TOOL, AGENT_SEND_DISPLAY, AGENT_SEND_TOOL, BASH_KILL_DISPLAY, BASH_KILL_TOOL,
    BASH_LIST_DISPLAY, BASH_LIST_TOOL, BASH_SEND_DISPLAY, BASH_SEND_TOOL,
    BASH_SESSION_TOOL_DISPLAY, BASH_SESSION_TOOL_NAME, BASH_WAIT_DISPLAY, BASH_WAIT_TOOL,
    TOOL_SEARCH_DISPLAY, TOOL_SEARCH_TOOL, WEB_FETCH_DISPLAY, WEB_FETCH_TOOL, WEB_SEARCH_DISPLAY,
    WEB_SEARCH_TOOL,
};
pub use zeroth_model::tools::ToolCallRequest;
/// 线上名称与展示名称移到了 `zeroth-model`，这样 hook 匹配器无需依赖本 crate
/// 也能匹配一次调用。
pub use zeroth_model::tools::{absolute_parts, header_path};
pub use zeroth_model::types::{
    READ_IMAGE_HEAD, SHOWN_IMAGE_HEAD, format_read_image, format_read_image_resized,
    format_show_image, human_size, is_bash_family, is_image_read_output, is_image_shown_output,
};
