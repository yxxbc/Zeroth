//! 实时区域的几何：有多高、缩放时重新钉在哪里、光标位于其中何处。
//!
//! 纯策略 —— `term.rs` 调用这些函数并自行完成终端 I/O（`docs/design.md`）。
//! 这里度量的是流式条（`docs/ui/status-indicator.md`）、各类带
//! （`docs/ui/shortcuts.md`、`docs/input/file-search.md`）以及页脚
//! （`docs/ui/footer.md`）。

use std::sync::Arc;

use super::agent::agent_preview_rows;
use super::live::preview_tool_lines;
use super::theme::*;
use super::wrap::cols;
use super::*;

/// 输入框上方流式条的行数。流式条有两个彼此独立的槽，各自带一段尾部间隔：
///
/// - **状态行**（`has_status`：有轮次在进行*且*不是 `!` shell 轮次 —— shell
///   运行会完全隐藏 spinner 状态，改在 `⎿ Running… (Ns)` 预览里显示经过时间，
///   见 [`strip_has_status`] 与 `docs/input/shell-command.md`）；
/// - **预览**（`preview_rows` 条内容行：缓冲区非空的回复预览一行；运行中的
///   后端工具预览它*整枚*折叠单元格 —— 折行的 `● name(args)` 头**加上**它
///   的 `⎿ Running…` 行，长命令因此不被裁剪且运行状态可见；运行中的 `!`
///   shell 命令预览一行 `⎿ Running… (Ns)` —— 见 [`preview_rows`]）。
///
/// 于是正常的流式轮次是 预览 + 间隔 + 状态 + 间隔；流式开始前的停顿只有
/// 状态 + 间隔（没有空预览行，与 codex 一致）；shell 运行只有一行预览 +
/// 间隔（无状态）；空闲时整体坍缩为零。**挂起行**（`hang_rows` ——
/// [`hang_rows`]：任务清单，`docs/tools/task-tools.md`，否则 spinner 提示，
/// `docs/ui/tips.md`）位于状态槽内、状态行正下方、其尾部间隔之上，于是它们
/// 的 `⎿` 行在视觉上像工具输出挂在头部下那样挂在 spinner 下（没有活动轮次
/// 且没有列表时为 0 —— 清单与 `has_status` 用同一个门）。**排队消息**
/// （`queued_rows`）叠在这一切之下、流式条与输入框顶边之间 —— 由
/// [`live_height`]/[`live_layout`] 单独相加，因为其高度取决于队列。
pub(super) const fn strip_rows(has_status: bool, preview_rows: u16, hang_rows: u16) -> u16 {
    let preview = if preview_rows > 0 {
        preview_rows + GAP_ROWS
    } else {
        0
    };
    // 状态槽在 spinner 下承载清单 —— 或提示；没有状态行时，同一个槽只放
    // **空闲**任务块（计数行 + 明细行），并保留尾部间隔，输入框不会紧贴它。
    // 两者都没有时都坍缩为零。
    let status = if has_status {
        STATUS_ROWS + hang_rows + STATUS_GAP_ROWS
    } else if hang_rows > 0 {
        hang_rows + STATUS_GAP_ROWS
    } else {
        0
    };
    preview + status
}

/// 流式条内容在 `width` 下对 `app` *想要*的 **preview** 内容行数（流式前
/// 停顿或空闲时为 0，流式条于是丢掉预览槽及其间隔，而不是留下多余空白 ——
/// codex 的行为）。运行中的后端工具预览它*整枚*折叠单元格（折行的头 +
/// `⎿ Running…`），长命令因此不会在实时预览中被裁且运行状态可见；运行中的
/// `!` shell 命令与流式回复只预览一行。
///
/// 这是内容所要求的行数，在矮终端上会超过区域能给的行数：对话视图改用
/// [`fitted_preview_rows`] 定尺寸，也就是它被 [`preview_budget`] 钳制后的
/// 结果。必须与 `preview_lines` 在自行裁剪之前构建的内容完全一致（两者共用
/// 这套遍历，因此由构造保持一致）。
#[must_use]
pub fn preview_rows(app: &App, width: u16) -> u16 {
    // 独占屏幕模式下，对话就是尾部，实时单元格也包含在内
    // （[`super::live::conversation_live_lines`]）：输入框上方的流式条在那里
    // 没有预览槽，因此不预留。agent 会话视图保留自己的流式条
    // （`docs/agents/agent-view-streaming.md`）。
    if app.fullscreen() && app.viewed_agent().is_none() {
        return 0;
    }
    // agent 会话视图预览*被查看 agent* 的流 —— 它的实时工具单元格、思考块，
    // 或回复尚未提交的前沿（docs/agents/agent-tool.md、
    // docs/agents/agent-view-streaming.md）。该分支与下面主分支同构，由
    // `agent_preview_rows` 负责。
    if let Some(run) = app.viewed_agent() {
        return agent_preview_rows(app, run, width);
    }
    // 活动 agent 组预览它整棵树的单元格（混合轮次同时跑两者时优先于工具队列
    // —— docs/agents/agent-tool.md）；活动工具队列预览每次调用的单元格
    // （**并行批次**显示运行中的那个 + 每个 `⎿ Waiting…` 兄弟，以空行分隔）；
    // `!` shell 运行则预览它单独一行 `⎿ Running… (Ns)`。尺寸取自流式条绘制
    // 所用的同一遍遍历（[`preview_tool_lines`]），计数与绘制因此一致。
    if app.agent_group().is_some() || !app.tool_queue().is_empty() {
        return u16::try_from(preview_tool_lines(app, width).len()).unwrap_or(u16::MAX);
    }
    // 仍在生成的 `write` 预览它的流式单元格（docs/ui/write-streaming.md），
    // 尺寸取自流式条绘制所用的遍历。
    if app.tool_drafts().previews().next().is_some() {
        let lines = super::live::drafting_lines(app, width);
        return u16::try_from(lines.len()).unwrap_or(u16::MAX);
    }
    // 打开的读取/搜索组独自占据这个槽 —— 轮次之间以及思考期间都是如此，
    // 组还在时思考不开块（docs/ui/tool-groups.md *Thoughts*）；否则打开的
    // 思考阶段预览它的实时块，即 `● Thinking…` 头加上它展示的尾部
    // （docs/ui/thinking-stream.md）。尺寸取自流式条绘制的同一批遍历，
    // 两者因此由构造保持一致。
    let group = super::live::open_group_lines(app, width).len();
    if group > 0 {
        return u16::try_from(group).unwrap_or(u16::MAX);
    }
    if let Some(text) = app.reasoning() {
        let block = super::reasoning::live_reasoning_lines(text, app.pulse(), width);
        return u16::try_from(block.len()).unwrap_or(u16::MAX);
    }
    // 流式回复预览回滚区尚未持有的行 —— 普通正文是最后一行，被扣留的源行是
    // 它折出的每一行，正在成形的表格则是整张 —— 并用空行填充到一个 token
    // 之前的高度减去此后已提交的行数，于是闭合的 ``` 或重新排布的表格永不
    // 掉行、不会让盒子弹跳（docs/ui/slow-stream.md）。只有边界层的
    // `StreamRender` 知道那个高度，所以它每帧通过
    // [`App::set_stream_preview_rows`] 注入计数（`set_status_times` 模式；
    // docs/ui/table-streaming.md），这里原样上报 —— 此处再加下限会预留一行
    // [`preview_lines`] 并不绘制的行，触发它的 `debug_assert`。首次绘制注入
    // 之前为 1（`App::begin_stream` 的默认值），这也是 `None` 渲染回退所绘制
    // 的。流式前停顿 / 空闲不预留。
    if app.streaming_text().is_some_and(|t| !t.is_empty()) {
        app.stream_preview_rows()
    } else {
        0
    }
}

/// 流式条的**预览槽**在 `height` 行的实时区域内最多可占的行数 —— 整条管线
/// 花费的唯一预算（docs/ui/table-streaming.md *The preview slot is
/// budgeted*）。
///
/// 预览是区域里唯一有弹性的行：其余一切由帧无法与之协商的状态决定 —— 状态
/// 行与任务清单、排队消息、toast、输入框的两条边框及其折行、其下的带、页脚、
/// agent 名册。因此预算就是付清这些之后剩下的部分，再减去槽自身的尾部间隔；
/// 一点不剩时为 0，整个槽随之丢掉。
///
/// **固定**额度正是被上报的 bug：旧上限只数输入框、状态行和页脚，把区域全部
/// 余量花在正在成形的表格上，于是在表格中途打开 `/` 调色板会要求终端没有的
/// 行数，输入框被挤出屏幕直到轮次结束。
///
/// `height` 是实时区域可占的行数 —— 边界层处是屏幕高度，渲染内部是区域自己的
/// `area.height`，两者由构造一致：未钳制的区域恰为其各部分之和，于是预算回到
/// 内容的完整要求；被钳制的就是终端高度。
///
/// 替换输入框的视图（`/model`、`/settings`、↓ 管理器带……）在这里为输入框的
/// 外框付费，而不是为它自己那一帧的行数付费 —— 它靠 `view_split` 保住那一帧，
/// 后者钉住主体并挤压流式条，因此这个预算所防的输入框被逐出在那里不会发生。
#[must_use]
pub fn preview_budget(app: &App, width: u16, height: u16) -> u16 {
    budget_left(height, non_preview_rows(app, width))
}

/// 对话视图的实时区域在预览槽之**外**欠下的每一行：状态行及其挂起行与间隔、
/// 排队消息、toast、输入框的两条边框及其折行、其下的带、页脚以及 agent 名册。
/// [`live_height`] 把预览槽加到的就是这个和；只写一次，预算才不会偏离它所
/// 减去的和。
///
/// 全程饱和运算：队列与输入都没有上限（一段召回的多兆字节粘贴会折成数万行），
/// 饱和的总和只意味着完全没有预算。
///
/// 这是该和的唯一写法，由 [`RowCounts`] 喂入，绘制的多个读取者无法推导两遍。
/// 那次改动前实测：普通帧 53 ns，四消息队列上打开调色板时 13 µs
/// （`queued_lines` 要渲染每条消息）—— 每帧两次，因为 `live_rows` 会把它刚
/// 加过的每个计数再推导一遍（`docs/architecture/input-latency.md` 原因 3）。
fn non_preview_rows(app: &App, width: u16) -> u16 {
    RowCounts::of(app, width).non_preview(app, width)
}

/// 流式条**除预览槽之外**自身的行：状态行及其挂起行（清单或提示）与尾部
/// 间隔、排队消息以及 toast。[`strip_above_rows`] 就是它加上预览槽；
/// `render_strip_above` 从 [`view_split`] 留给流式条的行数里减去它。
pub(super) fn strip_other_rows(app: &App, width: u16) -> u16 {
    strip_other_rows_from(
        strip_has_status(app),
        hang_rows(app, width),
        queued_rows(app, width),
        toast_rows(app),
    )
}

fn strip_other_rows_from(has_status: bool, hang: u16, queued: u16, toast: u16) -> u16 {
    strip_rows(has_status, 0, hang)
        .saturating_add(queued)
        .saturating_add(toast)
}

/// 实时区域一帧所依据的八个行计数，只推导**一次**。`live_rows` 过去会推导
/// 两遍 —— 一遍在 `fitted_preview_rows` 的 [`non_preview_rows`] 里，一遍用于
/// [`LiveRows`] 字段 —— 这正是 `docs/architecture/input-latency.md` 原因 3
/// 测到的第二个 13 µs。
struct RowCounts {
    has_status: bool,
    hang: u16,
    queued: u16,
    toast: u16,
    band: u16,
    footer: u16,
    agent: u16,
}

impl RowCounts {
    fn of(app: &App, width: u16) -> Self {
        let band = band_rows(app, width);
        Self {
            has_status: strip_has_status(app),
            hang: hang_rows(app, width),
            queued: queued_rows(app, width),
            toast: toast_rows(app),
            band,
            footer: footer_rows(app, band),
            agent: agent_list_rows(app),
        }
    }

    /// 实时区域在预览槽之外欠下的每一行。
    fn non_preview(&self, app: &App, width: u16) -> u16 {
        strip_other_rows_from(self.has_status, self.hang, self.queued, self.toast)
            .saturating_add(INPUT_CHROME_ROWS)
            .saturating_add(
                u16::try_from(app.editor.input.row_count(field_width(width))).unwrap_or(u16::MAX),
            )
            .saturating_add(self.band)
            .saturating_add(self.footer)
            .saturating_add(self.agent)
    }
}

/// 付清 `other`（预览槽之旁每一行）之后 `height` 内留给预览槽的行数，
/// 含槽自身的尾部间隔。
const fn budget_left(height: u16, other: u16) -> u16 {
    height.saturating_sub(other.saturating_add(GAP_ROWS))
}

/// 把 `want` 钳制到 [`budget_left`]：预览在其余行已被占用的区域里的适配值。
/// [`fitted_preview_rows`] 是对对话视图装饰行做这件事；`render_strip_above`
/// 则是对 [`view_split`] 留给替换输入框视图的流式条行做同一件事。
pub(super) const fn fit_preview_rows(height: u16, want: u16, other: u16) -> u16 {
    let room = budget_left(height, other);
    if want < room { want } else { room }
}

/// 输入框与预览行的宽度：现在用满整个终端，不再保留右侧 measure 留白。
#[must_use]
pub const fn composer_width(screen_width: u16) -> u16 {
    screen_width
}

/// **实时区域**绘制所用的列 —— 流式条、输入框、带、页脚与名册。输入框本身
/// 更窄（见 [`composer_width`]）；流式条/带/页脚保持完整区域宽度。
#[must_use]
pub fn live_text_width(_app: &App, screen_width: u16) -> u16 {
    screen_width
}

/// 整个实时区域的高度，八个行计数只推导**一次**。边界层调用它，而不是自己
/// 拼装各个辅助函数 —— 那样每帧会重复重建同样的计数。
#[must_use]
pub fn live_region_rows(app: &App, width: u16, height: u16) -> u16 {
    let counts = RowCounts::of(app, width);
    live_height(
        &app.editor.input,
        width,
        height,
        counts.has_status,
        fitted_preview_for(app, width, height, &counts),
        counts.hang,
        counts.queued,
        counts.toast,
        counts.band,
        counts.footer,
        counts.agent,
    )
}

/// [`preview_rows`] 被 [`preview_budget`] 钳制后的结果：流式条在 `height` 行
/// 实时区域里实际预留*并*绘制的行数。对话视图几何所依赖的唯一真值 ——
/// [`live_height`]、`live_layout`、`input_box`、[`cursor_position`] 以及流式条
/// 自身的绘制都读它，于是一个被挤压的区域裁的是预览而不是输入框。
#[must_use]
pub fn fitted_preview_rows(app: &App, width: u16, height: u16) -> u16 {
    let counts = RowCounts::of(app, width);
    fitted_preview_for(app, width, height, &counts)
}

/// 在调用者已推导好的计数上调用 [`fitted_preview_rows`]，让 `live_rows`
/// 每帧只为这八个计数付费一次。
fn fitted_preview_for(app: &App, width: u16, height: u16, counts: &RowCounts) -> u16 {
    fit_preview_rows(
        height,
        preview_rows(app, width),
        counts.non_preview(app, width),
    )
}

/// 边界层传给 [`StreamRender::preview`] 的上限：在这个终端高度下，多行（正在
/// 成形的表格）预览最多可占多少流式条行，超出后尾随最新的行 —— 恰为
/// [`preview_budget`]，渲染器因此永远不会花掉流式条预留不了的一行
/// （docs/ui/table-streaming.md）。
#[must_use]
pub fn stream_preview_max_rows(app: &App, width: u16, term_height: u16) -> usize {
    usize::from(preview_budget(app, width, term_height))
}

/// 流式条是否显示**状态行**（spinner + 计时器 + `esc to interrupt`）：有轮次
/// 进行时为真，**`!` shell 轮次除外** —— 后者压制整行状态，改在
/// `⎿ Running… (Ns)` 预览里显示经过时间（docs/input/shell-command.md）。空闲
/// → 假（无轮次）。由 [`render_live`]/[`cursor_position`]/`main.rs` 用来喂
/// `strip_rows`（并给 [`render_live`] 里的状态渲染加门）。
#[must_use]
pub fn strip_has_status(app: &App) -> bool {
    // agent 会话视图在运行时显示*被查看 agent* 的状态 —— 主轮次的 spinner
    // 属于主屏幕（docs/agents/agent-tool.md）。
    if let Some(run) = app.viewed_agent() {
        return !run.status.is_final();
    }
    app.status().is_some_and(|status| !status.shell)
}

/// **挂在状态行下**的行，位于其槽内、尾部间隔之上：后端等待网络时的断线行
/// （`docs/providers/offline.md`）、任务清单（`docs/tools/task-tools.md`），
/// 以及两者都无处可显示时的 spinner 提示（`docs/ui/tips.md`）。它们共用一个
/// 槽，因此共用这一个计数；每个调用者都把它交给 `strip_rows` /
/// [`live_height`] / `live_layout` / `input_box`，而那里过去只传清单的计数
/// —— 这个和只写一次，区域预留的行与 `strip_lines` 绘制的行便无法分歧。
///
/// 直接相加是精确的：有任务列出或连接断开时提示会隐藏（`App::tip`），等待与
/// 清单可以同时挂起（计划的明细行与网络状态各值一行），而静息时 —— 清单变成
/// 独立块 —— 没有轮次可画提示或可等待。
#[must_use]
pub fn hang_rows(app: &App, width: u16) -> u16 {
    super::tasks::task_rows(app, width)
        .saturating_add(super::tips::tip_rows(app, width))
        .saturating_add(super::offline::offline_rows(app, width))
}

/// 输入框文本所占的列数：输入框横跨整个宽度（没有左右边框），减去每一文本行
/// 前缀的提示符/缩进，再减去光标自己那一列（[`text_field_width`]）。
fn field_width(width: u16) -> u16 {
    text_field_width(width.saturating_sub(BULLET_WIDTH))
}

/// 绘制进 `cells` 列的字段的文本宽度：少一列，留给光标
/// （[`CURSOR_COLUMN`]）。textarea 允许一行填满分给它的每一列，而满行末尾的光
/// 标会落在它之后一格 —— 所以最后一格被占用，那个座位确实存在，本该落进去的
/// 词改为折到下一行（Claude Code 的规则）。另一种做法是文本紧贴终端边缘、光标
/// 掉到下面的空行，读起来像用户从未输入的换行（`docs/input/textarea.md`）。
/// 每个渲染 textarea 的字段都经由这里定尺寸 —— 输入框、ask 模态的输入项、Tab
/// 的修订字段 —— 三者因此不会分歧。
pub(super) fn text_field_width(cells: u16) -> u16 {
    cells.saturating_sub(CURSOR_COLUMN).max(1)
}

/// 当前 `input` 在此终端尺寸下底部实时区域的高度：流式条（状态和/或预览槽，
/// 以及状态行下的 `hang_rows` —— 它们的尺寸规则见 `strip_rows`）加上叠在其下
/// 的 `queued_rows` 条排队消息（流式条的 [`queued_rows`]）、输入框正上方的
/// `toast_rows` 瞬时 toast 行（[`toast_rows`]，0 或 1）、两条外框线、每个折行
/// 输入行一行 —— 于是消息折行时输入框会**长高** —— 其下的带（`band_rows`：
/// 命令调色板的 [`menu_rows`] 加快捷键带的 [`shortcuts_rows`] —— 都按 `width`
/// 定尺寸 —— 两者都关闭时为 0），以及再下面的会话上下文页脚
/// （`footer_rows`：[`footer_rows`]，被带挤开时为 0）—— 最后钳制到终端高度
/// （之后输入框在内部滚动；见 [`render_live`]）。
// 一组不可再简化的几何测量值 —— 打包成结构体只会掩盖测试直接断言的位置布局。
#[allow(clippy::too_many_arguments)]
#[must_use]
pub fn live_height(
    input: &TextArea,
    width: u16,
    term_height: u16,
    has_status: bool,
    preview_rows: u16,
    hang_rows: u16,
    queued_rows: u16,
    toast_rows: u16,
    band_rows: u16,
    footer_rows: u16,
    agent_rows: u16,
) -> u16 {
    // 用 usize 求和：`rows` 与 `queued_rows` 都没有上限（一段召回的多兆字节
    // 粘贴会折成数万行，队列也刻意不设上限），u16 求和在钳制之前早就可能溢出
    // panic。结果 ≤ term_height，所以最后一次转换是精确的。
    let rows = input.row_count(field_width(composer_width(width)));
    (usize::from(strip_rows(has_status, preview_rows, hang_rows))
        + usize::from(queued_rows)
        + usize::from(toast_rows)
        + usize::from(INPUT_CHROME_ROWS)
        + rows
        + usize::from(band_rows)
        + usize::from(footer_rows)
        + usize::from(agent_rows))
    .min(usize::from(term_height.max(1))) as u16
}

/// 对话视图实时区域所依据的全部行计数，对给定 `(app, width, height)` 只取
/// 一次，下游因此无法把不同的数字交给 [`live_height`] 与 [`live_layout`]。
/// `render_live` 构建它来布局区域；[`strip_paint_rows`] 构建同一个来得知流式
/// 条将有多高（`docs/ui/strip-flow.md`）。
pub(super) struct LiveRows {
    pub(super) has_status: bool,
    pub(super) preview: u16,
    pub(super) hang: u16,
    pub(super) queued: u16,
    pub(super) toast: u16,
    pub(super) band: u16,
    pub(super) footer: u16,
    pub(super) agent: u16,
}

/// `app` 在 `width`、`height` 行区域里的 [`LiveRows`] —— 这八个计数唯一的
/// 推导处。
pub(super) fn live_rows(app: &App, width: u16, height: u16) -> LiveRows {
    let counts = RowCounts::of(app, width);
    let preview = fitted_preview_for(app, width, height, &counts);
    LiveRows {
        has_status: counts.has_status,
        preview,
        hang: counts.hang,
        queued: counts.queued,
        toast: counts.toast,
        band: counts.band,
        footer: counts.footer,
        agent: counts.agent,
    }
}

/// 在 [`LiveRows`] 上求 [`live_height`]。
pub(super) fn live_height_for(
    input: &TextArea,
    width: u16,
    term_height: u16,
    rows: &LiveRows,
) -> u16 {
    live_height(
        input,
        width,
        term_height,
        rows.has_status,
        rows.preview,
        rows.hang,
        rows.queued,
        rows.toast,
        rows.band,
        rows.footer,
        rows.agent,
    )
}

/// 在 [`LiveRows`] 上求 [`live_layout`]。
pub(super) fn live_layout_for(area: Rect, rows: &LiveRows) -> [Rect; 5] {
    live_layout(
        area,
        rows.has_status,
        rows.preview,
        rows.hang,
        rows.queued,
        rows.toast,
        rows.band,
        rows.footer,
        rows.agent,
    )
}

/// 此终端尺寸下流式条在**对话视图**实时区域里实际得到的行数 ——
/// [`live_layout`] 分给流式条的那一片，数字正是 `render_live` 传给它的，
/// 所以流式条的流动与绘制永远无法在“流式条有多高”上分歧
/// （`docs/ui/strip-flow.md`）。
///
/// 仅限输入框路径：替换输入框的视图改用 [`view_split`] 切分区域，那里流动的
/// 是视图自己的页面。
#[must_use]
pub fn strip_paint_rows(app: &App, width: u16, term_height: u16) -> u16 {
    let rows = live_rows(app, width, term_height);
    let height = live_height_for(&app.editor.input, width, term_height, &rows);
    live_layout_for(
        Rect {
            x: 0,
            y: 0,
            width,
            height,
        },
        &rows,
    )[0]
    .height
}

/// **替换输入框的内联视图**在自身*上方*保留的行：流式条（[`strip_rows`] ——
/// 预览、状态行及其挂起行与各自的间隔）、排队消息，以及 toast 行。
///
/// `/model` 选择器、`/login` 流程、`/settings` 菜单与 ↓ 后台管理器带都替换
/// **输入框** —— 从不替换运行中的轮次（它们能在轮次中途打开，正是因为轮次在
/// 自己的线程上流式生成，`docs/providers/llm.md`）。所以正在执行的东西仍留在
/// 它们上方：运行中工具的实时单元格、spinner 状态行、排队的后续消息、toast。
/// 过去它们会占下整个区域，恰好藏掉了用户打开视图时想旁观的轮次 —— 这就是被
/// 上报的 bug，先是带（`docs/tools/background.md`），随后是各个选择器。
///
/// 饱和运算：队列没有上限，调用者反正会把总和钳制到终端高度。
pub(super) fn strip_above_rows(app: &App, width: u16) -> u16 {
    strip_rows(
        strip_has_status(app),
        preview_rows(app, width),
        hang_rows(app, width),
    )
    .saturating_add(queued_rows(app, width))
    .saturating_add(toast_rows(app))
}

/// 替换输入框视图的实时区域高度：它自己的 `body` 行，加上其上
/// [`strip_above_rows`] 条流式条，钳制到终端。四个 `*_height` 辅助函数共用
/// 它，因此由构造保持一致。
pub(super) fn view_height(app: &App, width: u16, body: u16, term_height: u16) -> u16 {
    strip_above_rows(app, width)
        .saturating_add(body)
        .min(term_height.max(1))
}

/// 把实时区域切成 `[strip, body]` —— 上方是流式条，下方是替换输入框视图
/// 自身 `body_rows` 高的帧（两者之和正是 [`view_height`] 预留的量）。主体是
/// `Length` 约束，所以终端挤压区域时视图保持完整，先丢流式条的行；绘制
/// （[`render_live_with_preview`]）与光标座位（[`cursor_position`]）共用这次
/// 切分，因此永不漂移。
pub(super) fn view_split(area: Rect, body_rows: u16) -> [Rect; 2] {
    Layout::vertical([
        Constraint::Min(0),
        Constraint::Length(body_rows.min(area.height)),
    ])
    .areas(area)
}

/// 把硬件光标放到替换输入框视图自身帧内的第 `row` 行，并钳制在实时区域内
/// （矮终端可能把视图顶部的行挤出屏幕，坍缩的主体则一行都没有）。
fn view_cursor_y(area: Rect, body: Rect, row: u16) -> u16 {
    body.y
        .saturating_add(row)
        .min(area.y + area.height.saturating_sub(1))
}

/// 底部锚定下，框架视图页面行对应的**屏幕**行：高于主体的页面从
/// `view_body_skip` 处往下绘制，所以每个页面行都上移跳过量 —— 当该行本身
/// 被滚出时钳制在主体顶部（那时它由流动保存在回滚区里，硬件光标无法停在
/// 那里 —— `docs/ui/view-flow.md`）。
fn anchored_view_row(page_rows: u16, body: Rect, row: u16) -> u16 {
    let skip = super::view_flow::view_body_skip(usize::from(page_rows), body.height);
    row.saturating_sub(u16::try_from(skip).unwrap_or(u16::MAX))
}

/// 选择器是否在列表下方显示计数 + 模型名明细行 —— 只有列出了真实模型时
/// （Ready 且至少一个匹配）。占位状态里计数与名字都是空的，那些行随之坍缩，
/// 由占位内容收尾页面。
pub(super) fn model_has_detail(picker: &ModelPicker) -> bool {
    picker.status == ModelLoad::Ready && !picker.matches().is_empty()
}

/// `/model` 选择器自身帧占用的行 —— 构建出的页面行数
/// （`model_view_lines`），高度与绘制因此由构造一致
/// （`docs/ui/view-flow.md`）。[`model_picker_height`] 在流式条下预留的就是
/// 它，[`render_live`] 交给 [`render_model_picker`] 的也是它。
pub(super) fn model_picker_rows(picker: &ModelPicker, width: u16, height: u16) -> u16 {
    u16::try_from(super::model_view::model_view_lines(picker, width, height).len())
        .unwrap_or(u16::MAX)
}

/// `/model` 选择器打开时内联实时区域的高度，未打开时为 `None`（调用者随后
/// 回退到 [`live_height`]）。选择器**替换**输入框 —— 且*只*替换输入框：流式条
/// 保留它在之上的行（`strip_above_rows`），于是轮次中途打开 `/model` 永远不会
/// 藏掉运行轮次的状态行或其实时工具单元格。钳制到终端高度。`tui::view` 的
/// `live_region_height`、[`render_live`] 与 [`cursor_position`] 共用它，三者
/// 因此一致。
#[must_use]
pub fn model_picker_height(app: &App, width: u16, term_height: u16) -> Option<u16> {
    let picker = app.overlays.model_picker.as_ref()?;
    Some(view_height(
        app,
        width,
        model_picker_rows(picker, width, term_height),
        term_height,
    ))
}

/// 工具权限提示打开时内联实时区域的高度，没有时返回 `None`（调用者回退到
/// [`live_height`]）。和 `/model` 选择器一样，它**替换**输入框 —— 连同流式条
/// 一起替换，因为轮次正阻塞在回答上。恰为 [`permission_lines`] 构建的行数，
/// 钳制到终端。见 `docs/state/permissions.md`。
#[must_use]
pub fn permission_height(app: &App, width: u16, term_height: u16) -> Option<u16> {
    app.permission()?;
    let rows = permission_lines(app, width, term_height).len() as u16;
    Some(rows.min(term_height.max(1)))
}

/// ↓ 后台管理器带打开时内联实时区域的高度，未打开时为 `None`（调用者回退到
/// [`live_height`]）。和 `/model` 选择器一样它**替换**输入框 —— 但*只*替换
/// 输入框：流式条（运行工具的实时单元格、状态行、排队消息、toast）保留它在带
/// **上方**的行，于是轮次中途打开管理器永远不会藏掉正在执行的东西（用户上报
/// 的修复，`docs/tools/background.md`）。带自身的高度是**按终端真实宽度**
/// 构建出的行数（[`background_view_lines`]）—— 详情页的 Command 字段会折行，
/// 所以计数依赖宽度 —— 总和再钳制到终端。
#[must_use]
pub fn background_view_height(app: &App, width: u16, term_height: u16) -> Option<u16> {
    app.panels.background_view.as_ref()?;
    let band = u16::try_from(background_view_lines(app, width).len()).unwrap_or(u16::MAX);
    Some(view_height(app, width, band, term_height))
}

/// `/login` 流程自身帧占用的行 —— 构建出的页面行数
/// （`key_onboarding_lines`）：提供商步骤随列表增长，密钥步骤高度固定。
/// [`key_onboarding_height`] 在流式条下预留的、以及 [`render_live`] 交给
/// [`render_key_onboarding`] 的就是它。
pub(super) fn key_onboarding_rows(onboarding: &KeyOnboarding, width: u16, height: u16) -> u16 {
    u16::try_from(super::login_view::key_onboarding_lines(onboarding, width, height).len())
        .unwrap_or(u16::MAX)
}

/// `/login` 流程打开时内联实时区域的高度，未打开时为 `None`（调用者回退到
/// [`live_height`]）。和 `/model` 选择器一样它只**替换**输入框，流式条保留
/// 它在之上的行（`strip_above_rows`）。由 `tui::view` 的
/// `live_region_height`、[`render_live`] 与 [`cursor_position`] 共用。
#[must_use]
pub fn key_onboarding_height(app: &App, width: u16, term_height: u16) -> Option<u16> {
    let onboarding = app.overlays.key_onboarding.as_ref()?;
    Some(view_height(
        app,
        width,
        key_onboarding_rows(onboarding, width, term_height),
        term_height,
    ))
}

/// 实时区域在两次绘制之间高度变化时如何重新钉住，保持**内容锚定** —— 顶部
/// 固定，像 Claude Code / codex 那样。输入框就地*向下*生长；只有它会越过底部
/// （即已经到达底部）时屏幕才向上滚动，而收缩会在其正下方腾出空行。这是
/// `term::InlineViewport::draw` 背后的纯决策。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Repin {
    /// 先把整个屏幕向上滚动这么多行（0，除非长高的输入框越过底部 —— 只有那时
    /// 对话才滚入回滚区）。
    pub scroll_up: u16,
    /// 实时区域新的顶部行（除非越过底部，否则不变）。
    pub top: u16,
    /// 新区域正下方要清空的行（收缩会腾出它们）。
    pub clear_below: u16,
}

/// 应用退出时光标应落在的终端行：实时区域正**下方**那一行，于是 shell 提示符
/// 紧接着它恢复。
///
/// 输入框已经占据屏幕最后一行时返回 `None`（下方没有空间 —— 调用者改为上滚
/// 一行并落在底部）。落在这一行而非屏幕底部，正是输入框内容锚定在靠近顶部时
/// 避免退出后留下大片空白的原因。
#[must_use]
pub fn restore_cursor_row(view_top: u16, view_height: u16, screen_height: u16) -> Option<u16> {
    let below = view_top.saturating_add(view_height);
    (below < screen_height).then_some(below)
}

/// 实时区域是否是**内联模态** —— 工具权限提示或 `AskUserQuestion` 模态，这类
/// 内联视图可以高到整个终端，关闭时需要特别处理
/// （`docs/state/permissions.md`、`docs/tools/ask.md`）。
///
/// 提示和别的区域一样经由普通的 [`repin`] 生长 —— 其上方的对话滚入终端*真实*
/// 回滚区，用户因此能在它询问时上滚阅读。让它成为模态的是坍缩：生长时的滚动
/// 是单向的，所以直接缩回输入框会把盒子搁浅在它腾出的行之上。`term.rs` 读取
/// 这个谓词来记录打开提示期间的单向移动
/// （`InlineViewport::modal_scrolled`），主循环则用清除重建来回应提示的关闭。
///
/// 它是 [`strip_has_status`] 的兄弟：对 `App` 的纯谓词，策略留在这里，I/O 留在
/// 那里。它就是 `ui` 对 [`App::modal_open`] 的称呼，按键路由与回溯守卫也读它
/// —— 一个定义，三者因此不会漂移。
#[must_use]
pub fn region_is_modal(app: &App) -> bool {
    app.modal_open()
}

/// 这次绘制是否必须**清除重建**对话，而不是就地绘制实时区域 —— 主循环重建
/// 分支背后的纯决策，[`region_is_modal`] 的兄弟
/// （`docs/state/permissions.md`）。两种情形回答同一个问题：模态提示的滚动是
/// 单向的，所以直接收缩会把区域搁浅在它无法回填的行之上。
///
/// - **提示刚刚关闭**（`modal` 为假）：当且仅当它在打开期间记录过单向移动
///   （`modal_scrolled`、`term::InlineViewport::modal_scrolled`）时重建 ——
///   这是关闭一直以来的行为；几何无关紧要，记录代表已经移动过的东西。
/// - **提示仍打开**（`modal` 为真）、上一绘制帧到达屏幕底部
///   （`painted_bottom`），**且这一帧会让区域落不到底部**：*现在*就重建。
///   即将到来帧的底边就是绘制将产生的位置 —— flush 把区域放在 `pending_rows`
///   条排队行之下，repin 从不下移顶部，所以它终止于
///   `view_top + pending_rows + new_height`（受屏幕限制，绘制通过滚屏到达）。
///   一批连续提示的高度各不相同（高的、受主体限制的提示得到回答；矮的随之
///   打开 —— 已解决的单元格提交出实时区域 —— 或者子 agent 的树顶提示让位给
///   主轮次提示），而每一次落不到底部的就座都会在打开的提示下留下一条空白带，
///   持续到它问完为止：[`repin`] 就地清空腾出的行，flush 的尾部清除则清空
///   更矮的就座之下的一切。两者都无法回填底部 —— 只有重建能把提示重新齐底
///   就座。比较对象是**已绘制**的底边，而非跟踪的高度：`set_view_height` 会在
///   两次绘制之间重新同步跟踪高度（轮末 flush 计划），而单向记录刻意不参与
///   比较 —— 跨帧收缩是纯 repin（无 flush、无滚动），从不设置它。浮在底部
///   之上的区域只在本来就空的行上收缩 —— 没有可见空隙，跳过重建也让用户自己
///   的终端回滚区不被清除。
#[must_use]
pub fn modal_needs_rebuild(
    modal: bool,
    modal_scrolled: bool,
    painted_bottom: u16,
    view_top: u16,
    pending_rows: usize,
    new_height: u16,
    screen_height: u16,
) -> bool {
    if modal {
        let planned = usize::from(view_top) + pending_rows + usize::from(new_height);
        painted_bottom >= screen_height && planned < usize::from(screen_height)
    } else {
        modal_scrolled
    }
}

/// 全屏对话滚动到 `target` 之后的滚动锚点：`Some(top)` 把窗口钉在那里，
/// `None` 表示尾部 —— `len` 行对话的最后 `window` 行，任何滚动恰好触底时都
/// 落在这里（`docs/ui/full-screen.md`）。
///
/// 窗口移动的每种方式 —— 滚动键、滚轮、点击被钉住的提示 —— 都遵循同一条
/// 规则，于是“到底后重新跟随尾部”不会因手势不同而有两种含义。
#[must_use]
pub fn scroll_anchor(target: usize, len: usize, window: usize) -> Option<usize> {
    let max_top = len.saturating_sub(window);
    let top = target.min(max_top);
    (top < max_top).then_some(top)
}

/// 决定如何把当前位于 `top`、高 `old_height` 的实时区域重新钉成
/// `new_height`（屏幕高 `screen_height` 行），并保持其顶部锚定。
#[must_use]
pub fn repin(top: u16, old_height: u16, new_height: u16, screen_height: u16) -> Repin {
    let bottom = u32::from(top) + u32::from(new_height);
    let scroll_up = bottom.saturating_sub(u32::from(screen_height)) as u16;
    let new_top = top.saturating_sub(scroll_up);
    let clear_below = top
        .saturating_add(old_height)
        .saturating_sub(new_top.saturating_add(new_height));
    Repin {
        scroll_up,
        top: new_top,
        clear_below,
    }
}

/// 把 `area` 切成实时区域五个自下而上堆叠的子区域
/// `[strip, input, band, footer, agent]`。流式条持有流式预览、间隔、状态、
/// 间隔、**其下 `queued_rows` 条排队消息行，以及最底部（输入框正上方）的
/// `toast_rows` 瞬时 toast 行**（空闲且无 toast 时高 0）；带 —— 命令调色板
/// *或* `?` 快捷键总览 —— 在输入框下方取固定的 `band_rows` 行（关闭时为 0）；
/// 会话上下文页脚占据最后 `footer_rows` 行（未设置或被带挤开时为 0）；输入框
/// 取中间剩下的全部行，因此随 `area` 增高而**长高**（见 [`live_height`]）。
/// 把带与页脚预留在输入框下方而非穿插其中，能让它们出现时输入框顶部 —— 以及
/// 光标 —— 保持原位。这是该切分唯一的表达处。
#[allow(clippy::too_many_arguments)]
pub(super) fn live_layout(
    area: Rect,
    has_status: bool,
    preview_rows: u16,
    hang_rows: u16,
    queued_rows: u16,
    toast_rows: u16,
    band_rows: u16,
    footer_rows: u16,
    agent_rows: u16,
) -> [Rect; 5] {
    // 手工切分而非交给求解器：当各方的需求超出区域时，*哪个*槽让步才是关键。
    // 先留出输入框的地板：只要有 `LIVE_MIN_HEIGHT` 行，区域就保住一个看得见、
    // 能输入的输入框，无论流式条与带要了多少（约束求解器会按约束顺序花掉行，
    // 返回 `Min(0)` == 0 —— textarea 从屏幕上消失，也就是上报 bug 的最后一环）。
    // 其余各方按优先级从剩余行里取 —— 用户刚打开并正在输入的带，然后底部固定
    // 的页脚与 agent 名册，最后是流式条，它的预览正是唯一*应该*让步的行计数
    // （`preview_budget` 通常在我们走到这里之前就花掉了它）—— 而无人认领的
    // 每一行都会长高输入框，所以放得下的区域会精确落在求解器所放的位置。
    // （带与页脚实际上从不竞争：带打开时 `footer_rows` 报 0，
    // `docs/ui/footer.md`。）
    let mut spare = area.height;
    let floor = LIVE_MIN_HEIGHT.min(spare);
    spare -= floor;
    let mut take = |ask: u16| {
        let got = ask.min(spare);
        spare -= got;
        got
    };
    let band = take(band_rows);
    let footer = take(footer_rows);
    let agent = take(agent_rows);
    // 饱和运算：`queued_rows` 没有上限，而 `take` 正是它的边界。
    let strip = take(
        strip_rows(has_status, preview_rows, hang_rows)
            .saturating_add(queued_rows)
            .saturating_add(toast_rows),
    );
    let input = floor + spare;
    let mut y = area.y;
    let mut slice = |height: u16| {
        let rect = Rect { y, height, ..area };
        y += height;
        rect
    };
    [
        slice(strip),
        slice(band),
        slice(input),
        slice(footer),
        slice(agent),
    ]
}

/// [`render_live`] 与 [`cursor_position`] 共用的几何，使绘制的文本与硬件光标
/// 永不漂移：输入文本行所在的位置、按字段宽度折行的输入、光标折行后的行/列，
/// 以及为了让**光标**在输入框满时保持可见而滚动了多远。
pub(super) struct InputBox {
    /// 由横线框住的输入框区域（预览之下）；边框画在这里。
    pub(super) frame: Rect,
    /// 容纳文本行的内部区域（输入框去掉上下两条横线）。
    pub(super) text: Rect,
    /// 每个折行输入行的显示文本（至少一行，可为空）。
    pub(super) rows: Vec<String>,
    /// 每行在输入文本中的字节范围（与 `rows` 平行）—— 用来把 Ctrl+R 搜索高亮
    /// 的字节范围映射到行列上。与 `TextArea` 的折行缓存共享：渲染路径只读它，
    /// 因此永远不需要对范围做 O(草稿) 的复制
    /// （`docs/architecture/input-latency.md` 原因 2）。
    pub(super) row_ranges: Arc<[Range<usize>]>,
    /// 光标折行后的行下标与显示列（来自 [`TextArea`]）。
    cursor_row: usize,
    cursor_col: usize,
    /// 显示的第一条折行行下标 —— 窗口跟随光标。
    pub(super) scroll: usize,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn input_box(
    area: Rect,
    input: &TextArea,
    has_status: bool,
    preview_rows: u16,
    hang_rows: u16,
    queued_rows: u16,
    toast_rows: u16,
    band_rows: u16,
    footer_rows: u16,
    agent_rows: u16,
) -> InputBox {
    let [_, _, frame, _, _] = live_layout(
        area,
        has_status,
        preview_rows,
        hang_rows,
        queued_rows,
        toast_rows,
        band_rows,
        footer_rows,
        agent_rows,
    );
    let frame = Rect {
        width: composer_width(area.width),
        ..frame
    };
    let text = frame.inner(Margin::new(0, 1)); // 内缩，避开上下两条横线
    let field = field_width(frame.width);
    let rows = input.display_rows(field);
    let row_ranges = input.wrapped_rows_shared(field);
    let (cursor_row, cursor_col) = input.cursor_row_col(field);
    let scroll = input_scroll(rows.len(), cursor_row, text.height as usize);
    InputBox {
        frame,
        text,
        rows,
        row_ranges,
        cursor_row,
        cursor_col,
        scroll,
    }
}

/// 让光标留在屏幕上的第一条可见输入行：行放得下时为 0，否则窗口下移刚好足够
/// 让 `cursor_row` 可见（codex 的 `effective_scroll`，每次绘制从光标重算而非
/// 持久化）。夹紧到最后一个窗口与末尾齐平。
fn input_scroll(total: usize, cursor_row: usize, height: usize) -> usize {
    if height == 0 || total <= height {
        return 0;
    }
    let max = total - height;
    (cursor_row + 1).saturating_sub(height).min(max)
}

/// 这一帧到底显不显示硬件光标。
///
/// 几乎总是显示 —— 输入框、各选择器和带都接受输入，codex 甚至轮次中途也把光标
/// 留在提示行。例外是权限提示的**选项列表**：它是菜单不是文本字段，光标没有
/// 可指向的东西，而终端光标是屏幕上唯一会自行移动的东西 —— 带光标拖尾动画的
/// 终端（kitty）会画出它每一次跳跃，于是打开提示、逐项选择就变成满屏飞舞的
/// 标点。Tab 的修订字段*确实*要输入，光标随它回来。
///
/// 它是 [`strip_has_status`] 在 `term.rs` 的兄弟：边界层据此跳过收帧的 `Show`
/// （帧已经以 `Hide` 打开，光标干脆不再出现）。[`cursor_position`] 无论如何
/// 仍给它就座，所以忽略隐藏指令的终端 —— 以及提示关闭时光标回归的终端 ——
/// 都从有意义的位置开始。
///
/// ask 模态遵循同一规则（`docs/tools/ask.md`）：它的选项页是菜单（无光标），
/// 而自由文本 Other 项与备注字段会带回光标。
#[must_use]
pub fn cursor_visible(app: &App) -> bool {
    if let Some(ask) = app.ask() {
        return ask.editing();
    }
    if let Some(prompt) = app.permission() {
        return prompt.amend;
    }
    if app.session_bar_focused().is_some() {
        return false;
    }
    // 无需文本输入的选择器（`/hooks`、启动回顾、`/mcp`）以及 ↓ 管理器带也是
    // 菜单 —— 同一规则（`docs/state/config-review.md`、`docs/tools/mcp.md`）。
    // `/mcp` Auth 页的 `URL >` 字段*确实*要输入，所以光标保留 —— 又是修订
    // 字段那个例外。
    if app.menus.hooks_menu.is_some()
        || app.menus.config_review.is_some()
        || app.menus.donate_picker.is_some()
        || app.menus.export_picker.is_some()
        || app.menus.context_usage.is_some()
        || app.panels.background_view.is_some()
    {
        return false;
    }
    // `/login` 的方法根页是一个带标题的问题，不是字段 —— 同一菜单规则，确认
    // 页也一样。
    if let Some(onboarding) = &app.overlays.key_onboarding
        && matches!(onboarding.step, KeyStep::Method | KeyStep::ConfirmLogout)
    {
        return false;
    }
    // 本地服务器页若在等待连接测试，或显示的是其 provider 块固定的地址，也没有
    // 可输入的字段（`docs/providers/local-models.md`）。
    if let Some(onboarding) = &app.overlays.key_onboarding
        && onboarding.step == KeyStep::Server
        && !onboarding.server_takes_typing()
    {
        return false;
    }
    // `/secrets` 列表是菜单；它的表单才接受输入（`docs/state/secrets.md`）。
    if let Some(page) = &app.secrets_page {
        return page.form.is_some();
    }
    true
}

/// 全屏覆盖层绘制之后（Ctrl+O 转录、Ctrl+D 上下文视图、`/resume` 选择器），
/// 隐藏光标应就座的位置：帧内**最后一个非空字形**之后的单元格 —— 收尾
/// `q/esc/… to quit` 提示的末尾 —— 钳制在帧内；空帧则取原点。
///
/// 覆盖层从不*显示*光标（`term.rs` 在每个覆盖帧都重申隐藏），但座位仍然要紧：
/// 带光标移动动画的终端（kitty 的拖尾之类）会朝光标所在处动画，而全屏单元格
/// 绘制过去把它留在空白的右下角 —— 这就是上报的“Ctrl+O/Ctrl+D 光标动画跳到
/// 无处”。把它放在最后一段文本之后，跳跃就落在可读内容上 —— 与
/// [`cursor_visible`] 为内联菜单记载的“隐藏但仍就座”规则相同。宽字形的影子
/// 单元格是空的，所以扫描会落在字形本身并跨过它的整个宽度。
#[must_use]
pub fn overlay_cursor_seat(buf: &Buffer) -> (u16, u16) {
    let area = buf.area;
    for y in (area.top()..area.bottom()).rev() {
        for x in (area.left()..area.right()).rev() {
            let Some(cell) = buf.cell((x, y)) else {
                continue;
            };
            let symbol = cell.symbol();
            if symbol.trim().is_empty() {
                continue;
            }
            let after = x.saturating_add(cols(symbol).max(1) as u16);
            return (after.min(area.right().saturating_sub(1)), y);
        }
    }
    (area.left(), area.top())
}

/// 构建出的页面行是否显示**文本**而非装饰：存在不是 [`VIEW_RULE`]（构成框架
/// 横线的字符）的字形。空行与横线正是就座时跳过的对象，一路走到页面的收尾
/// 提示。
fn is_text_row(line: &ratatui::text::Line<'_>) -> bool {
    line.spans
        .iter()
        .flat_map(|span| span.content.chars())
        .any(|c| !c.is_whitespace() && !VIEW_RULE.contains(c))
}

/// 构建页面第一条**文本**行的行号 —— 问题页的标题，它阶梯的每一级都把它留在
/// 顶部（`docs/ui/view-flow.md`）。完全没有文本的页面返回 `None`。
fn title_row(lines: &[ratatui::text::Line<'_>]) -> Option<u16> {
    lines
        .iter()
        .position(is_text_row)
        .and_then(|row| u16::try_from(row).ok())
}

/// 无文本输入菜单里隐藏光标的座位：高亮 `❯` 行的标记列，扫描构建出的行以
/// 寻找选中标记 span 得到 —— 视图是内容驱动的，所以行在哪里取决于内容。
/// 绘制所用的 [`view_split`] 把主体放在流式条之下，而高于区域的主体按
/// **底部锚定**绘制（[`view_body_skip`]、`docs/ui/view-flow.md`），所以标记的
/// 页面行要按同样被跳过的顶部行位移。
///
/// 没有绘制标记的页面 —— 详情视图、空的 `/mcp` 或 `/hooks` 列表、被锚点滚出
/// 屏幕的高亮 —— 按全屏覆盖层的方式就座（[`overlay_cursor_seat`]）：页面最后
/// 一段**文本**（收尾提示）之后的单元格。绝不落在其下的框架横线上：那是装饰，
/// 坐在它远端正是每次打开未配置的 `/mcp` 时终端光标动画飞向虚无的位置（上报的
/// 伪影）。远角仍是最后手段，用于矮到连提示都画不出的区域。
fn menu_marker_seat(lines: &[ratatui::text::Line<'_>], area: Rect) -> (u16, u16) {
    let corner = (
        area.x + area.width.saturating_sub(1),
        area.y + area.height.saturating_sub(1),
    );
    let body_h = u16::try_from(lines.len()).unwrap_or(u16::MAX);
    let [_, body] = view_split(area, body_h);
    let skip = super::view_flow::view_body_skip(lines.len(), body.height);
    // 底部锚定绘制 `lines[skip..]`：跳过量之上的页面行在屏幕上没有对应行。
    let painted_y = |page_row: usize| -> Option<u16> {
        let row = u16::try_from(page_row.checked_sub(skip)?).ok()?;
        (row < body.height).then(|| body.y + row)
    };
    let seat_x = |col: usize| area.x + (col.min(usize::from(area.width.saturating_sub(1))) as u16);
    let marker = lines.iter().enumerate().find_map(|(i, line)| {
        let mut before = 0usize;
        for span in &line.spans {
            if span.content.as_ref() == HOOKS_MARKER {
                return Some((i, before));
            }
            before += cols(&span.content);
        }
        None
    });
    if let Some((page_row, col)) = marker
        && let Some(y) = painted_y(page_row)
    {
        return (seat_x(col), y);
    }
    if let Some((page_row, line)) = lines
        .iter()
        .enumerate()
        .rev()
        .find(|(_, line)| is_text_row(line))
        && let Some(y) = painted_y(page_row)
    {
        let text: String = line
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect();
        return (seat_x(cols(text.trim_end())), y);
    }
    corner
}

/// 当前输入下终端硬件光标应落到的绝对 `(x, y)` —— 它的静息座位，
/// [`cursor_visible`] 决定是否真的显示它。与 [`render_live`] 共用 `input_box`，
/// 光标因此恰好落在编辑器光标所在处 —— 它折行后的行、它的列 —— 无论用户把它
/// 移到哪里，而不只是末尾。
#[must_use]
pub fn cursor_position(area: Rect, app: &App) -> (u16, u16) {
    // ask 模态把光标放在当前活动的输入字段（Other 行、备注行），否则放在高亮
    // 的 `❯` 行 —— 权限提示的规则，于是终端的动画落在正被选择的选项上，而
    // `cursor_visible` 在菜单上隐藏光标。构建器随行一起算出了座位，两者因此
    // 永不漂移（`docs/tools/ask.md`）；远角只是高度钳制把座位挤出页面时的
    // 回退。
    if app.ask().is_some() {
        if let Some((x, y)) = super::ask_view::ask_cursor(app, area.width, area.height) {
            return (area.x + x, area.y + y);
        }
        let x = area.x + area.width.saturating_sub(1);
        let y = area.y + area.height.saturating_sub(1);
        return (x, y);
    }
    // 权限提示把光标放在它正在询问的行上：**高亮的选项**，或 Tab 修订字段
    // 取代选项时的那个字段。两块都固定在区域底部之上 [`PERMISSION_TAIL_ROWS`]
    // 行处（间隔、提示、横线）—— `permission_lines` 会为受高度限制的提示在上方
    // 填充，把它们留在那儿 —— 所以光标从那个边沿求得，无需重新推导主体。两者
    // 的列相同（越过内缩与 `❯ ` 标记），于是 ↑/↓ 让光标**笔直**沿选项下行，
    // Tab 从不把它横移：终端光标是屏幕上唯一自行移动的东西，而 kitty 的拖尾
    // 动画会画出它每一次跳跃。
    if let Some(prompt) = app.permission() {
        let (row, ccol) = if prompt.amend {
            let field = super::permission_view::amend_field_width(area.width);
            let (crow, ccol) = app.editor.input.cursor_row_col(field);
            let rows = app.editor.input.row_count(field) as u16;
            (
                area.height
                    .saturating_sub(PERMISSION_TAIL_ROWS.saturating_add(rows))
                    + crow as u16,
                ccol,
            )
        } else {
            // 选项会折行（一条长的记住规则会跨行），所以块高与高亮选项的首行
            // 来自渲染器自己的逐选项高度 —— 无论标签多高，座位都落在 `❯` 行。
            let heights = super::permission_view::option_heights(
                &prompt.request,
                app.project_dir(),
                area.width,
            );
            let selected = prompt.selected.min(heights.len().saturating_sub(1));
            let total: usize = heights.iter().sum();
            let before: usize = heights[..selected].iter().sum();
            (
                area.height
                    .saturating_sub(PERMISSION_TAIL_ROWS.saturating_add(total as u16))
                    + before as u16,
                0,
            )
        };
        let y = area.y + row.min(area.height.saturating_sub(1));
        let x = area.x
            + ((cols(PERMISSION_INDENT) + cols(PERMISSION_MARKER) + ccol)
                .min(usize::from(area.width.saturating_sub(1))) as u16);
        return (x, y);
    }
    // 启动回顾，渲染顺序中的下一个：它是菜单，隐藏光标按 `/hooks` 的方式落在
    // 它高亮的 `❯` 上（`docs/state/config-review.md`）。
    if app.menus.config_review.is_some() {
        let lines = super::config_review_view::config_review_lines(app, area.width, area.height);
        return menu_marker_seat(&lines, area);
    }
    // 带搜索行的选择器把光标停在其 `❯` 搜索行末尾 —— 位于选择器自己的帧内，
    // 它被上方的流式条向下推了（[`view_split`]，与绘制所用的切分相同）。该行
    // 的行号在绘制所构建的页面里查找（`view_prompt_row`，`/login` 的规则），
    // 绝不硬编码：矮终端的紧凑页会丢掉它上方的横线（`compact_page`），而
    // `/skills` 的标题会随宽度折行。只构建一次，读取两次：页面高度与那一行。
    let search_line = if let Some(picker) = &app.overlays.model_picker {
        Some((
            super::model_view::model_view_lines(picker, area.width, area.height),
            picker.query.as_str(),
        ))
    } else if let Some(picker) = &app.menus.settings_picker {
        Some((
            super::settings_view::settings_view_lines(app, area.width, area.height),
            picker.query.as_str(),
        ))
    } else if let Some(picker) = &app.menus.spinner_picker {
        Some((
            super::spinner_view::spinner_view_lines(app, area.width, area.height),
            picker.query.as_str(),
        ))
    } else if let Some(picker) = &app.menus.theme_picker {
        Some((
            super::theme_view::theme_view_lines(app, area.width, area.height),
            picker.query.as_str(),
        ))
    } else {
        app.menus.skills_menu.as_ref().map(|menu| {
            (
                super::skills_view::skills_view_lines(app, area.width, area.height),
                menu.query.as_str(),
            )
        })
    };
    if let Some((lines, query)) = search_line {
        let rows = u16::try_from(lines.len()).unwrap_or(u16::MAX);
        let [_, body] = view_split(area, rows);
        let x = cols(MODEL_INDENT) + cols(MODEL_PROMPT) + cols(query);
        let x = area.x + (x.min(usize::from(area.width.saturating_sub(1))) as u16);
        let search = super::model_view::view_prompt_row(&lines).unwrap_or(0);
        let row = anchored_view_row(rows, body, search);
        return (x, view_cursor_y(area, body, row));
    }
    // 只读的 `/hooks` 菜单完全没有文本输入 —— 权限提示的规则：
    // [`cursor_visible`] 不在菜单上显示硬件光标（kitty 的光标动画会在随便选的
    // 座位上闪烁），而*座位*跟随高亮的 `❯` 行，于是菜单关闭时光标回归时从合理
    // 的位置开始。无标记页面（hook 详情、无 hook 的列表）按覆盖层的规则坐在
    // 收尾提示之后。
    if app.menus.hooks_menu.is_some() {
        let lines = super::hooks_view::hooks_view_lines(app, area.width);
        return menu_marker_seat(&lines, area);
    }
    // 只读的 `/donate` 页同样落在它高亮的 `❯` 上（docs/ui/donate.md）。
    if app.menus.donate_picker.is_some() {
        let lines = super::donate_view::donate_view_lines(app, area.width, area.height);
        return menu_marker_seat(&lines, area);
    }
    // ……只读的 `/export` 页也一样，它是同类（docs/ui/export.md）。
    if app.menus.export_picker.is_some() {
        let lines = super::export_view::export_view_lines(app, area.width);
        return menu_marker_seat(&lines, area);
    }
    // ……还有只读的 `/context` 页，落在它高亮的图例行上
    // （docs/architecture/context-usage.md）。
    if app.menus.context_usage.is_some() {
        let lines = super::context_usage_view::context_usage_lines(app, area.width, area.height);
        return menu_marker_seat(&lines, area);
    }
    // `/secrets` 页：其列表像 `/donate` 一样落在高亮的 `❯` 上；其表单把光标
    // 放进聚焦字段 —— 即构建器报告的座位；三个字段使“带 `❯` 的那一行”成为
    // 单看行无法回答的问题（docs/state/secrets.md）。
    if app.secrets_page.is_some() {
        let build = super::secrets_view::secrets_build(app, area.width, area.height);
        let Some((col, row)) = build.cursor else {
            return menu_marker_seat(&build.lines, area);
        };
        let rows = u16::try_from(build.lines.len()).unwrap_or(u16::MAX);
        let [_, body] = view_split(area, rows);
        let x = area.x + col.min(area.width.saturating_sub(1));
        let row = anchored_view_row(rows, body, u16::try_from(row).unwrap_or(u16::MAX));
        return (x, view_cursor_y(area, body, row));
    }
    // ↓ 后台管理器带完全没有文本输入 —— 把（每帧只显示一次的）光标停在带的
    // 远角，读起来像装饰而非输入。
    if app.panels.background_view.is_some() {
        let x = area.x + area.width.saturating_sub(1);
        let y = area.y + area.height.saturating_sub(1);
        return (x, y);
    }
    // 内联 `/login` 流程把光标停在活动 `❯` 行末尾 —— 列表的过滤词、掩码的密钥
    // 字段、服务器地址 —— 或者在问题、等待页面上，停在隐藏光标静息处；同样在
    // 自己的帧内、流式条之下，并按锚点位移。
    if let Some(onboarding) = &app.overlays.key_onboarding {
        // 只构建一次，读取两次 —— 页面高度*和*其 `❯` 落到的行。密钥步骤的
        // 字段已没有固定行（它上方的提供商描述块随终端变窄而变高），所以座位
        // 在绘制所构建的页面里查找
        // 而不是与它并列计数（`view_prompt_row`）。
        let lines = super::login_view::key_onboarding_lines(onboarding, area.width, area.height);
        let prompt = super::model_view::view_prompt_row(&lines);
        let (query_cols, row) = match onboarding.step {
            // 根页与确认页是问题而非字段：（隐藏的 —— 见 `cursor_visible`）
            // 光标停在它们的标题上，位于行之外，短终端的各级阶梯把它留在哪里
            // 就是哪里 —— 即页面的第一条文本行，因为标题是问题从不舍弃的那
            // 一行。
            KeyStep::Method | KeyStep::ConfirmLogout => {
                (0, title_row(&lines).unwrap_or(DEVICE_CURSOR_ROW))
            }
            // 每个密钥字符一个掩码字形，位于提示符之后。
            KeyStep::Key => (
                onboarding.key_input.chars().count(),
                prompt.unwrap_or(DEVICE_CURSOR_ROW),
            ),
            // 三个列表形状相同 —— 都没有标题 —— 所以它们的过滤行就是帧的第一
            // 条内容行。
            KeyStep::Provider | KeyStep::Local | KeyStep::Connections => {
                (cols(&onboarding.query), prompt.unwrap_or(DEVICE_CURSOR_ROW))
            }
            // 停在已输入内容之后：按原样输入的地址，或每个 token 字符一个
            // 掩码字形。
            KeyStep::Server => {
                let typed = onboarding.server.as_ref().map_or(0, |page| {
                    if page.asks_for_token() {
                        page.token.chars().count()
                    } else {
                        cols(&page.address)
                    }
                });
                (typed, prompt.unwrap_or(DEVICE_CURSOR_ROW))
            }
        };
        let rows = u16::try_from(lines.len()).unwrap_or(u16::MAX);
        let [_, body] = view_split(area, rows);
        let x = cols(MODEL_INDENT) + cols(MODEL_PROMPT) + query_cols;
        let x = area.x + (x.min(usize::from(area.width.saturating_sub(1))) as u16);
        let row = anchored_view_row(rows, body, row);
        return (x, view_cursor_y(area, body, row));
    }
    // 与 render_live 的输入框布局完全一致 —— 上方是流式条与排队行，下方是带
    // 与页脚 —— 于是轮次中途光标也停在提示行（codex 在任务运行时仍让输入框
    // 保持焦点：输入编辑草稿，回车把它排队）。
    let band = band_rows(app, area.width);
    let footer = footer_rows(app, band);
    // 与 `render_live_with_preview` 布局输入框时相同的适配结果，基于同一个
    // 区域矩形 —— 两者必须一致，否则光标会离开提示行。
    let preview = fitted_preview_rows(app, area.width, area.height);
    let has_status = strip_has_status(app);
    let toast = toast_rows(app);
    let hang = hang_rows(app, area.width);
    // Ctrl+R 搜索打开期间，硬件光标跟随*页脚查询词*末尾，而不是 textarea
    // 预览 —— shell 的反向搜索手感（codex 的 history_search_cursor_pos），
    // 钳制在该行内。
    let agent_rows = agent_list_rows(app);
    if let Some(search) = &app.overlays.history_search {
        let [_, _, _, footer_area, _] = live_layout(
            area,
            has_status,
            preview,
            hang,
            queued_rows(app, area.width),
            toast,
            band,
            footer,
            agent_rows,
        );
        if footer_area.height > 0 && footer_area.width > 0 {
            let x = (cols(FOOTER_INDENT) + cols(search_prompt()) + cols(&search.query))
                .min(usize::from(footer_area.width.saturating_sub(1))) as u16;
            return (footer_area.x.saturating_add(x), footer_area.y);
        }
    }
    let bx = input_box(
        area,
        &app.editor.input,
        has_status,
        preview,
        hang,
        queued_rows(app, area.width),
        toast,
        band,
        footer,
        agent_rows,
    );
    // 输入框可能坍缩到不足上下两条横线（矮终端上高耸的流式条/队列）：
    // `Rect::inner` 那时返回 `Rect::ZERO`，其原点说明不了输入框在哪。把光标停
    // 在区域最后一行，而不是瞬移到屏幕左上角、压到回滚区上。
    if bx.text.height == 0 || bx.text.width == 0 {
        let x = area.x + BULLET_WIDTH.min(area.width.saturating_sub(1));
        let y = area.y + area.height.saturating_sub(1);
        return (x, y);
    }
    let row = bx.cursor_row.saturating_sub(bx.scroll) as u16;
    let col = bx.cursor_col as u16;
    (bx.text.x + BULLET_WIDTH + col, bx.text.y + row)
}
