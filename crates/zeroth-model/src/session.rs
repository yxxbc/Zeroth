//! `/resume` 选择器的词汇表：单条会话摘要的数据结构及纯格式化函数。
//! rollout 文件的解析与目录扫描位于 `zeroth-kernel` 与边界层；这里是渲染层所需的数据模型。

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// `/resume` 右侧预览窗格中的单轮对话摘录。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSnippet {
    /// 是否为用户（或 `!` shell）输入；`false` 表示助手回复。
    pub is_user: bool,
    /// 压平或截断后的消息文本摘要。
    pub text: String,
}

/// `/resume` 选择器的一行摘要：要恢复的 rollout 文件路径、两个排序键（以“距今秒数”
/// 表示，在打开选择器时冻结）、录制时的 `cwd`、项目归属标识、模型、消息数与预览内容。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SessionSummary {
    /// 该行要恢复的 rollout 文件路径。
    pub path: PathBuf,
    /// 距文件最后修改的秒数 —— `Updated` 排序键（默认排序）及其展示年龄。
    pub updated_secs: u64,
    /// 距会话开始的秒数（meta 行时间戳）—— `Created` 排序键及其展示年龄。
    pub created_secs: u64,
    /// 会话 meta 行记录的工作目录（`Path::display` 格式）。
    pub cwd: String,
    /// 稳定的项目指纹（优先来自 Git 仓库标识，无 Git 时回退为 `path:<cwd>`）。
    pub project_id: String,
    /// 展示用的项目名称（例如仓库/目录名）。
    pub project_name: String,
    /// 记录该会话时使用的模型名称。
    pub model: String,
    /// 会话包含的消息条目数量。
    pub message_count: usize,
    /// 用于右侧预览窗格的对话摘录。
    pub snippet: Vec<SessionSnippet>,
    /// 录制时记录的 `cwd` 在当前磁盘上是否仍然存在。
    pub cwd_exists: bool,
    /// 会话首条用户输入（或后台生成的标题），空白已压平。
    pub preview: String,
}

impl SessionSummary {
    /// 判定该会话是否归属于当前项目：
    /// 1. `cwd` 精确一致；
    /// 2. 拥有非 `path:` 的稳定 `project_id`（如 Git 仓库指纹）且与当前项目一致；
    /// 3. 原 `cwd` 在磁盘上已不存在（项目文件夹被移动）且 `project_name` 与当前项目名一致。
    #[must_use]
    pub fn matches_project(
        &self,
        current_project_id: &str,
        current_project_name: &str,
        current_cwd: &str,
    ) -> bool {
        if self.cwd == current_cwd {
            return true;
        }
        if !current_project_id.is_empty()
            && !self.project_id.is_empty()
            && !self.project_id.starts_with("path:")
            && self.project_id == current_project_id
        {
            return true;
        }
        !self.cwd_exists
            && !current_project_name.is_empty()
            && self.project_name == current_project_name
    }
}

/// 从工作目录路径推导展示用的项目名称（取最后一级目录名）。
#[must_use]
pub fn project_name_from_cwd(cwd: &str) -> String {
    let trimmed = cwd.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return cwd.to_string();
    }
    std::path::Path::new(trimmed)
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or(trimmed)
        .to_string()
}

/// A session's one-line **title**, derived from its first user message: the
/// first sentence or clause, flattened, with a markdown heading/list marker
/// stripped, capped at 48 display columns.
#[must_use]
pub fn title_of(preview: &str) -> String {
    use unicode_width::UnicodeWidthChar;

    const MAX_COLS: usize = 48;
    let text = preview.trim();
    let text = text.trim_start_matches(|c: char| {
        matches!(c, '#' | '-' | '*' | '`' | '>') || c.is_whitespace()
    });
    let mut out = String::new();
    let mut width = 0;
    for ch in text.chars() {
        if width > 0 && matches!(ch, '.' | '!' | '?' | '。' | '！' | '？' | ';' | '；') {
            break;
        }
        let w = UnicodeWidthChar::width(ch).unwrap_or(0);
        if width + w + 1 > MAX_COLS {
            out.push('…');
            break;
        }
        out.push(ch);
        width += w;
    }
    let title = out.trim().trim_end_matches(['，', ',', '、']).trim();
    if title.is_empty() {
        "Untitled session".to_string()
    } else {
        title.to_string()
    }
}

/// Humanize how long ago something happened — single-unit
/// `format_relative_time`.
#[must_use]
pub fn relative_age(secs: u64) -> String {
    if secs == 0 {
        return "now".to_string();
    }
    if secs < 60 {
        return format!("{secs}s ago");
    }
    let minutes = secs / 60;
    if minutes < 60 {
        return format!("{minutes}m ago");
    }
    let hours = minutes / 60;
    if hours < 24 {
        return format!("{hours}h ago");
    }
    format!("{}d ago", hours / 24)
}
