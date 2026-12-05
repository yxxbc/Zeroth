//! 文件工具辅助：读取格式化、路径展示与图片判定。

use zeroth_model::tools::absolute_parts;

use crate::specs::SHOW_IMAGE_DISPLAY;

/// 模型省略 `limit` 时 `read` 工具的默认行数上限。
pub const READ_DEFAULT_LIMIT: usize = 2_000;

/// 把文件内容格式化为 `read` 工具使用的带行号文本，支持从 1 开始的 `offset`
/// 与行数 `limit`。每行是 `{n:>W} {text}`——行号按显示范围内最大的数字右对齐，
/// 一个空格，然后是正文——与 `write`/`edit` 正文完全**相同**的栅栏格式
/// （[`crate::diff::render_numbered_content`]/
/// [`crate::diff::render_numbered_diff`]）。这样模型读到的编号一致，便于定位
/// 行（`edit` 本身匹配精确字符串，从不使用行号）；TUI 也把 `read` 与
/// `write`/`edit` 渲染成同一种带编号、带语法高亮的单元格
/// （`ui::file_cell_lines`）。范围为空（offset 超过文件末尾）时返回一句占位
/// 提示。
#[must_use]
pub fn format_read(content: &str, offset: Option<usize>, limit: Option<usize>) -> String {
    let start = offset.unwrap_or(1).max(1); // 1-based
    let limit = limit.unwrap_or(READ_DEFAULT_LIMIT);
    // `lines()` 会丢掉一个末尾换行，这正是我们要的（空的最后一行不是真正要
    // 编号的行）。只计数，不收集：收集每行的 `Vec<&str>` 会在文件字节之外每行
    // 多花 16 字节——200 万行的日志就是 32 MB 纯切片头——只为取一个窗口；
    // 两次廉价扫描除了编号窗口本身不需要任何额外分配。
    let total = content.lines().count();
    if start > total {
        return format!(
            "(file has {total} line{}; offset {start} is past the end)",
            if total == 1 { "" } else { "s" }
        );
    }
    let end = start.saturating_add(limit).min(total + 1);
    // 每个行号按显示范围内最后（最大）的数字右对齐，让栅栏正好是需要的宽度
    // ——与 write/edit 正文相同的规则，也是两者能渲染得完全一致的原因。
    let width = (end - 1).max(1).to_string().len();
    let mut out = String::new();
    for (i, line) in content
        .lines()
        .skip(start - 1)
        .take(end - start)
        .enumerate()
    {
        let n = start + i;
        out.push_str(&format!("{n:>width$} {line}\n"));
    }
    // 去掉末尾换行，让正文块干净地结束。
    if out.ends_with('\n') {
        out.pop();
    }
    out
}

/// 文件工具 `path` 在摘要行中的紧凑显示形式——Claude Code 的观感：`cwd` 下的
/// 文件显示相对路径（`src/main.rs`），外面的文件用 `../` 向上爬
/// （`../../README.md`）。工具 Schema 要求模型给**绝对**路径，而
/// `● Write({path})` 表头原样回显参数，所以角落那一行改用这个更短的形式，
/// 避免重复整个前缀。纯词法处理——`.`/`..` 折叠，从不查询符号链接；相对输入
/// 本就是相对 cwd 的，只做规范化；与 `cwd` 根不同的绝对路径（Windows 盘符
/// 不一致）保持原样。
#[must_use]
pub fn display_path(path: &str, cwd: &std::path::Path) -> String {
    use std::path::Component;
    let p = std::path::Path::new(path);
    if !p.is_absolute() {
        // 已是 cwd 相对路径：折叠 `.` 和 `x/..`，保留开头的 `..`。
        let mut parts: Vec<String> = Vec::new();
        for component in p.components() {
            match component {
                Component::CurDir => {}
                Component::ParentDir => {
                    if parts.last().is_some_and(|last| last != "..") {
                        parts.pop();
                    } else {
                        parts.push("..".to_string());
                    }
                }
                other => parts.push(other.as_os_str().to_string_lossy().into_owned()),
            }
        }
        return if parts.is_empty() {
            ".".to_string()
        } else {
            parts.join("/")
        };
    }
    let (Some((path_root, path_parts)), Some((cwd_root, cwd_parts))) =
        (absolute_parts(p), absolute_parts(cwd))
    else {
        return path.to_string(); // a relative cwd — nothing to relate to
    };
    if path_root != cwd_root {
        return path.to_string(); // different roots: keep the absolute path
    }
    let common = path_parts
        .iter()
        .zip(&cwd_parts)
        .take_while(|(a, b)| a == b)
        .count();
    let mut out: Vec<String> = vec!["..".to_string(); cwd_parts.len() - common];
    out.extend(path_parts[common..].iter().cloned());
    if out.is_empty() {
        ".".to_string()
    } else {
        out.join("/")
    }
}

/// 这个**显示**名是否属于 `args` 摘要为路径的文件工具——`Read`/`Write`/`Edit`，
/// 即 `ui::file_cell` 渲染为编号文件变更、表头通过 [`crate::header_path`] 展示
/// 路径的那几种单元格？`Bash` 的摘要是命令，其他工具的摘要是叙述或 JSON。
#[must_use]
pub fn is_file_tool(display_name: &str) -> bool {
    matches!(display_name, "Read" | "Write" | "Edit" | SHOW_IMAGE_DISPLAY)
}

/// 一次图片 `read` 的原始字节上限——3.75 MB，这样 base64 形式（4/3 膨胀）
/// 仍低于主流提供方最严格的单图 5 MB 限制。Claude Code 的 Read 使用同一个
/// 上限。超过时读取失败，并给出可恢复消息，让模型先缩小图片。
pub const READ_IMAGE_MAX_BYTES: usize = 3 * 1024 * 1024 + 768 * 1024;

/// `read` 在嗅探前愿意加载的最大图片**文件**。超过它的源文件会依据元数据
/// 直接拒绝：完整解码会为一个根本无法附加的图片分配文件（以及 RGBA）内存。
/// 上限以内的文件仍会自动缩放。
pub const READ_IMAGE_SOURCE_MAX_BYTES: usize = 64 * 1024 * 1024;

/// 这个路径是否指向 `read` 工具应以视觉形式返回的图片？按扩展名判断
/// （大小写不敏感），覆盖所有支持视觉的 OpenAI 兼容端点都接受的四种格式。
/// 纯函数——执行器在附加前会嗅探真实字节（`llm::exec`）。
#[must_use]
pub fn is_image_path(path: &str) -> bool {
    let ext = std::path::Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    matches!(
        ext.as_deref(),
        Some("png" | "jpg" | "jpeg" | "gif" | "webp")
    )
}

/// 携带一次图片读取像素的用户角色消息文本——像其他注入提示一样带方括号前缀
/// （`[error]`/`[background]`），并写出路径，让模型把它与上面的工具结果配对。
/// 实时 agent 循环与上下文重放共用它，使两边的线上消息形状一致。
#[must_use]
pub fn image_attachment_note(path: &str) -> String {
    format!(
        "[image] The image file {path} from the read tool call above is attached to this message."
    )
}
