//! 转轮下方的提示行（`docs/ui/tips.md`）：仿 Claude Code 的暗色 `⎿  Tip: …`，
//! 挂在状态行下、工具输出所用的同一条缩进槽里。
//!
//! ```text
//! ⣤⣀⣀⣀⣀⣀⣀⣀ Working… (5s · ↓ 120 tokens · esc to interrupt)
//!   ⎿  Tip: Press ctrl+o to see the whole transcript and every tool's output
//! ```
//!
//! **仅存在于实时区**：这一行属于流式条带，别处不构造它，所以它随回合一起消失，
//! 从不进入回滚缓冲、Ctrl+O 转录或 rollout。显示哪条提示、何时显示，由 `App`
//! 上的纯遍历（[`App::tip`]）决定；本模块只负责排版。

use super::file_cell::gutter_row_styled;
use super::theme::*;
use super::wrap::cols;
use super::*;

/// `app` 在 `width` 下占用的条带行数：没有提示为 0，否则恰等于
/// [`status_tip_lines`] 的行数。这是 [`hang_rows`] 中提示的那一半，会与待办
/// 清单一起穿过 `live_height`/`live_layout`/`cursor_position`。
#[must_use]
pub fn tip_rows(app: &App, width: u16) -> u16 {
    let count = status_tip_lines(app, width).len();
    match u16::try_from(count) {
        Ok(rows) => rows,
        Err(_) => u16::MAX,
    }
}

/// `app` 在 `width` 下要画到状态行下方的内容：有提示时是提示的各行，否则为空。
/// 预留的行数与真正绘制的行数因此都出自 [`App::tip`] 的同一个答案。
pub(super) fn status_tip_lines(app: &App, width: u16) -> Vec<Line<'static>> {
    let Some(tip) = app.tip() else {
        return Vec::new();
    };
    tip_lines(tip, width)
}

/// 把 `tip` 排成挂在状态行下的若干行：整行暗色，内容为 `  ⎿  Tip: {tip}`。
/// 这是 Claude Code 的装扮——提示贴着活干，绝不与工作本身抢眼。终端窄到一行
/// 放不下时，在缩进槽内折行（80 列下提示语料保证只占一行），续行与标签左对齐，
/// 和工具输出对齐到自己的折角一样。
#[must_use]
pub fn tip_lines(tip: &str, width: u16) -> Vec<Line<'static>> {
    let ink = Style::new().fg(tip_color());
    let body = format!("{TIP_LABEL}{tip}");
    wrap_text(&body, label_width(width))
        .into_iter()
        .enumerate()
        .map(|(row, line)| gutter_row_styled(row, line, ink))
        .collect()
}

/// 标签之后可用的折行宽度：终端宽度减去缩进槽，至少留一列，免得
/// `wrap_text` 收到 0。
fn label_width(width: u16) -> u16 {
    let gutter = cols(TOOL_RESULT_PREFIX);
    let free = usize::from(width).saturating_sub(gutter).max(1);
    u16::try_from(free).unwrap_or(u16::MAX)
}
