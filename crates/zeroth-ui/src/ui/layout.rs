//! 实时区域的几何：高度、重钉位置与光标座位。
//!
//! 本模块只管策略；终端 I/O 留在 `term.rs`（见 `docs/design.md`）。被测量的对象有
//! 流式条（`docs/ui/status-indicator.md`）、输入框周围的各类带
//! （`docs/ui/shortcuts.md`、`docs/input/file-search.md`）和页脚
//! （`docs/ui/footer.md`）。

use std::sync::Arc;

use super::agent::agent_preview_rows;
use super::live::preview_tool_lines;
use super::theme::*;
use super::wrap::cols;
use super::*;

/// 行数收窄成 `u16`；超出时取最大值。
fn line_count(rows: usize) -> u16 {
    u16::try_from(rows).unwrap_or(u16::MAX)
}

/// 输入框上方流式条的总行数。它由两个槽组成，各自带一段尾部间隔：
///
/// - **状态槽**（`has_status`）：有轮次在跑且该轮次不是 `!` shell。shell 会把
///   spinner 整行藏起来，耗时改由 `⎿ Running… (Ns)` 预览展示
///   （[`strip_has_status`]、`docs/input/shell-command.md`）；
/// - **预览槽**（`preview_rows` 条内容行）：已有内容的回复预览占一行，运行中的
///   后端工具预览整个折叠单元格（折行的 `● name(args)` 头加 `⎿ Running…`），
///   因此长命令不被截断；`!` shell 只需一行耗时（[`preview_rows`]）。
///
/// 普通流式轮次因而得到“预览 + 间隔 + 状态 + 间隔”；等待期只有状态；shell 只有
/// 预览；空闲时整条归零。**挂起行**（`hang_rows`，见 [`hang_rows`]）位于状态行
/// 之下、尾部间隔之上，看着像挂在 spinner 下的输出（无活动轮次且无清单时为 0）。
/// **排队消息**（`queued_rows`）叠在最下方、输入框顶边之上，由 [`live_height`]
/// 或 [`live_layout`] 单独累加。
pub(super) const fn strip_rows(has_status: bool, preview_rows: u16, hang_rows: u16) -> u16 {
    let mut total = 0;
    if preview_rows > 0 {
        total += preview_rows + GAP_ROWS;
    }
    // 状态槽同时承载 spinner 下的清单/提示；没有状态行时装空闲任务块
    // （计数行与明细行），并保留尾部间隔以免输入框贴上来。
    let status = match (has_status, hang_rows) {
        (true, hang) => STATUS_ROWS + hang + STATUS_GAP_ROWS,
        (false, 0) => 0,
        (false, hang) => hang + STATUS_GAP_ROWS,
    };
    total + status
}

/// `app` 在 `width` 下**想要**的预览内容行数。等待期和空闲返回 0，整个预览槽
/// 连同间隔一起消失。运行中的后端工具给出完整折叠单元格，`!` shell 与流式回复
/// 各占一行。
///
/// 这是内容自己的需求，矮终端可能放不下；对话视图请用
/// [`fitted_preview_rows`]。计数必须与 `preview_lines` 的构造一致 —— 两者共用
/// 同一次遍历。
#[must_use]
pub fn preview_rows(app: &App, width: u16) -> u16 {
    // 全屏模式下对话即尾部，实时单元格被并入其中
    // （[`super::live::conversation_live_lines`]），输入框上方没有预览槽。
    // agent 会话视图例外，它保留自己的流式条
    // （`docs/agents/agent-view-streaming.md`）。
    if app.fullscreen() && app.viewed_agent().is_none() {
        return 0;
    }
    // agent 会话视图预览被查看 agent 的流：工具单元格、思考块或尚未提交的回复
    // 前沿（`docs/agents/agent-tool.md`、`docs/agents/agent-view-streaming.md`）。
    if let Some(run) = app.viewed_agent() {
        return agent_preview_rows(app, run, width);
    }
    // 活动 agent 组先预览整棵树；否则活动工具队列预览每次调用（并行批次画运行中
    // 的那个，其余 `⎿ Waiting…` 兄弟；`!` shell 只有一行耗时）。行数与绘制所用的
    // 遍历一致，都是 [`preview_tool_lines`]。
    if app.agent_group().is_some() || !app.tool_queue().is_empty() {
        return line_count(preview_tool_lines(app, width).len());
    }
    // 生成中的 `write` 预览它的流式单元格（`docs/ui/write-streaming.md`）。
    if app.tool_drafts().previews().next().is_some() {
        return line_count(super::live::drafting_lines(app, width).len());
    }
    // 打开的读取/搜索组独占此槽，思考期间也一样；否则正在展开的思考预览实时块
    // （`● Thinking…` 加尾部内容，`docs/ui/thinking-stream.md`）。
    let grouped = super::live::open_group_lines(app, width).len();
    if grouped > 0 {
        return line_count(grouped);
    }
    if let Some(text) = app.reasoning() {
        return line_count(super::reasoning::live_reasoning_lines(text, app.pulse(), width).len());
    }
    // 流式回复预览还没进入回滚区的行：普通正文取最后一行，扣留的源行会折成
    // 多行，成形中的表格取整张。它向上补齐到某个 token 之前的高度，再减去之后
    // 已提交的行数，闭合 ``` 或重排表格都不会掉行（`docs/ui/slow-stream.md`）。
    // 这个高度只有边界层的 `StreamRender` 知道，故由 `App::set_stream_preview_rows`
    // 每帧注入（类似 `set_status_times`，见 `docs/ui/table-streaming.md`）。此处
    // 不可再加下限，否则会为 `preview_lines` 不绘制的一行预留，触发其
    // `debug_assert`。首次绘制前注入值为 1，即 `None` 渲染的回退值。
    match app.streaming_text() {
        Some(text) if !text.is_empty() => app.stream_preview_rows(),
        _ => 0,
    }
}

/// 流式条**预览槽**在 `height` 行实时区域中最多能占的行数。整条管线只认这一份
/// 预算（`docs/ui/table-streaming.md`）。
///
/// 区域里唯一可伸缩的是预览；其余行数由帧的状态决定：状态与清单、排队消息、
/// toast、输入框边框与折行、其下的带、页脚、agent 名册。预算即付清这些、再扣掉
/// 槽的尾部间隔后的余量，不足一行则为 0。
///
/// 旧实现只扣输入框、状态和页脚，把余量全给表格，于是表格中途打开 `/` 调色板
/// 会需要终端放不下的行，把输入框挤出屏幕。
///
/// 可任意长的尾部（流式回复、成形表格）另以 `PREVIEW_MAX_ROWS` 封顶，因此实时区
/// 在长流式回合里不会吃掉整屏：屏幕顶部始终留着已提交的对话，滚轮可回看。
/// 活单元格不封顶，理由见 `cap_preview`。
///
/// `height` 是实时区域可用行数：边界层传屏幕高度，渲染内部传 `area.height`，
/// 二者构造一致。
#[must_use]
pub fn preview_budget(app: &App, width: u16, height: u16) -> u16 {
    cap_preview(app, preview_room(height, rows_outside_preview(app, width)))
}

/// 预览槽之外实时区域还欠的行：状态行、挂起行与间隔、排队消息、toast、输入框
/// 边框和折行、带、页脚、agent 名册。饱和运算，因为队列与输入框都没有上限。
fn rows_outside_preview(app: &App, width: u16) -> u16 {
    RowLedger::read(app, width).outside_preview(app, width)
}

/// 流式条**不含预览槽**时的高度：状态行、挂起行及间隔，加排队消息与 toast。
/// [`strip_above_rows`] 在此基础上加预览槽。
pub(super) fn strip_other_rows(app: &App, width: u16) -> u16 {
    strip_side_rows(
        strip_has_status(app),
        hang_rows(app, width),
        queued_rows(app, width),
        toast_rows(app),
    )
}

fn strip_side_rows(has_status: bool, hang: u16, queued: u16, toast: u16) -> u16 {
    strip_rows(has_status, 0, hang)
        .saturating_add(queued)
        .saturating_add(toast)
}

/// 一帧实时区域的八个计数，只采集一次。`live_rows` 曾经采两遍（预算一遍、
/// 字段一遍），正是 `docs/architecture/input-latency.md` 记录的第二笔开销。
struct RowLedger {
    has_status: bool,
    hang: u16,
    queued: u16,
    toast: u16,
    band: u16,
    footer: u16,
    agent: u16,
}

impl RowLedger {
    fn read(app: &App, width: u16) -> Self {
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

    /// 预览槽之外区域欠下的行数。
    fn outside_preview(&self, app: &App, width: u16) -> u16 {
        let text = app.editor.input.row_count(input_field_cols(width));
        strip_side_rows(self.has_status, self.hang, self.queued, self.toast)
            .saturating_add(INPUT_CHROME_ROWS)
            .saturating_add(line_count(text))
            .saturating_add(self.band)
            .saturating_add(self.footer)
            .saturating_add(self.agent)
    }
}

/// 预览槽的绝对上限，与终端多高无关。
///
/// 预览是**正在成形的尾部**，不是阅读器：超过这个行数的内容，要么已经提交
/// 进 scrollback，要么用 Ctrl+O / 工具结果页看全。没有这个上限，一次长流式
/// 回合（成形的表格、大型并行批次）会把实时区撑满整屏——光标被钉在最底部，
/// 上面的已提交历史一行不剩，滚轮回看也看不到任何东西（用户报告）。
/// 终端再高也只借出 [`PREVIEW_MAX_ROWS`] 行，其余留给对话。
pub const PREVIEW_MAX_ROWS: u16 = 10;

/// 预览槽的封顶只针对**可任意长的尾部**——流式回复与成形中的表格。
///
/// 活单元格（运行中的工具调用、并行批次、思考块、agent 组）不封顶：一个单元
/// 自带表头、折角行与提示行，它的高度本来就有界；按 [`PREVIEW_MAX_ROWS`] 从
/// 头部裁掉会把 `⎿ Writing 5000 lines…` 这样的状态行一起裁掉，反而让用户看不
/// 出文件还在写（集成测试 `write_preview_memory` 钉住这一点）。
pub(super) fn cap_preview(app: &App, rows: u16) -> u16 {
    if super::live::strip_preview_is_live_cells(app) {
        rows
    } else {
        rows.min(PREVIEW_MAX_ROWS)
    }
}

/// 付清 `other` 后留给预览槽的行数（含槽自身尾部间隔）。
const fn preview_room(height: u16, other: u16) -> u16 {
    height.saturating_sub(other.saturating_add(GAP_ROWS))
}

/// 把 `want` 压进 [`preview_room`]。`render_strip_above` 用它处理 [`view_split`]
/// 留给替换式视图的流式条。
pub(super) const fn fit_preview_rows(height: u16, want: u16, other: u16) -> u16 {
    let room = preview_room(height, other);
    if want < room { want } else { room }
}

/// 输入框与预览的可用宽度。输入框占满终端，右侧不留测量空白。
#[must_use]
pub const fn composer_width(screen_width: u16) -> u16 {
    screen_width
}

/// **实时区域**绘制所用的列宽：流式条、输入框、带、页脚、名册。输入框自身更窄，
/// 见 [`composer_width`]；其余仍取满宽。
#[must_use]
pub fn live_text_width(_app: &App, screen_width: u16) -> u16 {
    screen_width
}

/// 整个实时区域的高度，八个计数只采集一次，免得边界层每帧自己重算。
#[must_use]
pub fn live_region_rows(app: &App, width: u16, height: u16) -> u16 {
    let ledger = RowLedger::read(app, width);
    live_height(
        &app.editor.input,
        width,
        height,
        ledger.has_status,
        fitted_preview_for(app, width, height, &ledger),
        ledger.hang,
        ledger.queued,
        ledger.toast,
        ledger.band,
        ledger.footer,
        ledger.agent,
    )
}

/// [`preview_rows`] 经 [`preview_budget`] 钳制后的值：流式条实际预留**并**绘制
/// 的行数。预览先于输入框让位。
#[must_use]
pub fn fitted_preview_rows(app: &App, width: u16, height: u16) -> u16 {
    let ledger = RowLedger::read(app, width);
    fitted_preview_for(app, width, height, &ledger)
}

/// 使用已采集的计数执行 [`fitted_preview_rows`]，让 `live_rows` 每帧只付一次
/// 采集成本。
fn fitted_preview_for(app: &App, width: u16, height: u16, ledger: &RowLedger) -> u16 {
    cap_preview(
        app,
        fit_preview_rows(
            height,
            preview_rows(app, width),
            ledger.outside_preview(app, width),
        ),
    )
}

/// 传给 `StreamRender::preview` 的上限：成形中的表格等长预览在当前终端下最多
/// 占多少流式条行（等于 [`preview_budget`]），渲染器花不掉预留不了的行
/// （`docs/ui/table-streaming.md`）。
#[must_use]
pub fn stream_preview_max_rows(app: &App, width: u16, term_height: u16) -> usize {
    usize::from(preview_budget(app, width, term_height))
}

/// 流式条是否显示**状态行**。`!` shell 轮次除外：它整行隐藏状态，把耗时放进
/// `⎿ Running… (Ns)` 预览（`docs/input/shell-command.md`）。
#[must_use]
pub fn strip_has_status(app: &App) -> bool {
    // agent 会话视图展示被查看 agent 的状态，主轮次的 spinner 属于主屏幕
    // （`docs/agents/agent-tool.md`）。
    if let Some(run) = app.viewed_agent() {
        return !run.status.is_final();
    }
    app.status().is_some_and(|status| !status.shell)
}

/// 状态行下方、槽内、尾部间隔之上的行：断线提示（`docs/providers/offline.md`）、
/// 任务清单（`docs/tools/task-tools.md`），以及两者都无处可放时的 spinner 提示
/// （`docs/ui/tips.md`）。调用者把它交给 `strip_rows`、[`live_height`]、
/// `live_layout` 和 `input_box`，只写一次，预留与绘制才不会矛盾。
#[must_use]
pub fn hang_rows(app: &App, width: u16) -> u16 {
    super::schedule::schedule_rows(app, width)
        .saturating_add(super::tasks::task_rows(app, width))
        .saturating_add(super::tips::tip_rows(app, width))
        .saturating_add(super::offline::offline_rows(app, width))
}

/// 输入框文本的列数：满宽扣掉每行前缀的提示符/缩进，再按 [`text_field_width`]
/// 留出光标列。
fn input_field_cols(width: u16) -> u16 {
    text_field_width(width.saturating_sub(BULLET_WIDTH))
}

/// `cells` 列字段的文本宽度：留一列给光标。满行末尾的光标会落到行后一格，若让
/// 文本顶到终端边缘，光标会掉到下一行空白，像是用户敲了换行
/// （`docs/input/textarea.md`）。输入框、ask 输入项与 Tab 修订字段共用此函数。
pub(super) fn text_field_width(cells: u16) -> u16 {
    cells.saturating_sub(CURSOR_COLUMN).max(1)
}

/// 底部实时区域的高度：流式条（预览/状态/挂起行）、排队消息、toast、输入框的
/// 两条边框与每个折行行、其下的带、页脚、agent 名册，最后钳到终端高度。
// 各几何量独立，打包成结构体反而让测试断言难读。
#[allow(clippy::too_many_arguments)]
#[must_use]
pub fn live_height(
    input: &TextArea,
    width: u16,
    screen_rows: u16,
    has_status: bool,
    preview_n: u16,
    hang_n: u16,
    queued_n: u16,
    toast_n: u16,
    band_n: u16,
    footer_n: u16,
    agent_n: u16,
) -> u16 {
    // 用 usize 累加：折行行数与队列长度都可能超过 u16，钳制前溢出会 panic。
    let text_rows = input.row_count(input_field_cols(composer_width(width)));
    let fixed = [
        strip_rows(has_status, preview_n, hang_n),
        queued_n,
        toast_n,
        INPUT_CHROME_ROWS,
        band_n,
        footer_n,
        agent_n,
    ];
    let total = fixed
        .into_iter()
        .map(usize::from)
        .fold(text_rows, usize::saturating_add);
    total.min(usize::from(screen_rows.max(1))) as u16
}

/// 对话视图实时区域的所有行计数，每个 `(app, width, height)` 只采集一次，
/// 下游无法给 [`live_height`] 和 [`live_layout`] 喂不同的数字。
#[derive(Clone, Copy)]
pub(super) struct LiveRows {
    pub(super) agent: u16,
    pub(super) footer: u16,
    pub(super) band: u16,
    pub(super) toast: u16,
    pub(super) queued: u16,
    pub(super) hang: u16,
    pub(super) preview: u16,
    pub(super) has_status: bool,
}

/// 唯一的八个计数采集处。
pub(super) fn live_rows(app: &App, width: u16, height: u16) -> LiveRows {
    let ledger = RowLedger::read(app, width);
    LiveRows {
        agent: ledger.agent,
        footer: ledger.footer,
        band: ledger.band,
        toast: ledger.toast,
        queued: ledger.queued,
        hang: ledger.hang,
        preview: fitted_preview_for(app, width, height, &ledger),
        has_status: ledger.has_status,
    }
}

/// 用 [`LiveRows`] 调 [`live_height`]。
pub(super) fn live_height_for(
    input: &TextArea,
    width: u16,
    term_height: u16,
    rows: &LiveRows,
) -> u16 {
    let LiveRows {
        has_status,
        preview,
        hang,
        queued,
        toast,
        band,
        footer,
        agent,
    } = *rows;
    live_height(
        input,
        width,
        term_height,
        has_status,
        preview,
        hang,
        queued,
        toast,
        band,
        footer,
        agent,
    )
}

/// 用 [`LiveRows`] 调 [`live_layout`]。
pub(super) fn live_layout_for(area: Rect, rows: &LiveRows) -> [Rect; 5] {
    let LiveRows {
        has_status,
        preview,
        hang,
        queued,
        toast,
        band,
        footer,
        agent,
    } = *rows;
    live_layout(
        area, has_status, preview, hang, queued, toast, band, footer, agent,
    )
}

/// 对话视图里流式条实际分到的行数 —— [`live_layout`] 的第一片，也是
/// `render_live` 传下去的那个数（`docs/ui/strip-flow.md`）。替换式视图走
/// [`view_split`]，不在此列。
#[must_use]
pub fn strip_paint_rows(app: &App, width: u16, term_height: u16) -> u16 {
    let rows = live_rows(app, width, term_height);
    // 与 `render_live` 一样先过一遍总高度计算，让两条路径共用同一份校验。
    let _painted = live_height_for(&app.editor.input, width, term_height, &rows);
    live_layout_for(
        Rect {
            x: 0,
            y: 0,
            width,
            height: term_height,
        },
        &rows,
    )[0]
    .height
}

/// **替换输入框的内联视图**在上方保留的行：流式条、排队消息与 toast。
///
/// `/model`、`/login`、`/settings`、↓ 管理器带只替换输入框，不替换运行中的轮次；
/// 执行中的内容（工具单元格、spinner、排队消息）应继续可见 —— 它们以前会吃掉
/// 整个区域，正好挡住用户想旁观的轮次（`docs/tools/background.md`）。
pub(super) fn strip_above_rows(app: &App, width: u16) -> u16 {
    strip_rows(
        strip_has_status(app),
        preview_rows(app, width),
        hang_rows(app, width),
    )
    .saturating_add(queued_rows(app, width))
    .saturating_add(toast_rows(app))
}

/// 替换式视图的实时区域高度：`body` 行加上方 [`strip_above_rows`]，再钳到终端。
pub(super) fn view_height(app: &App, width: u16, body: u16, term_height: u16) -> u16 {
    strip_above_rows(app, width)
        .saturating_add(body)
        .min(term_height.max(1))
}

/// 把区域切成 `[strip, body]`，主体按固定 `body_rows` 高。区域被挤压时先牺牲
/// 流式条，视图保持完整。绘制与光标座位共用这次切分。
pub(super) fn view_split(area: Rect, body_rows: u16) -> [Rect; 2] {
    let body = body_rows.min(area.height);
    Layout::vertical([Constraint::Min(0), Constraint::Length(body)]).areas(area)
}

/// 替换式视图自身帧第 `row` 行对应的屏幕行，钳在实时区域内。
fn view_cursor_y(area: Rect, body: Rect, row: u16) -> u16 {
    let limit = area.y + area.height.saturating_sub(1);
    body.y.saturating_add(row).min(limit)
}

/// 底部锚定绘制时，框架视图的页面行对应的屏幕行；页面高于主体时整体上移，
/// 行被滚出则钳到主体顶部（`docs/ui/view-flow.md`）。
fn anchored_view_row(page_rows: u16, body: Rect, row: u16) -> u16 {
    let skip = super::view_flow::view_body_skip(usize::from(page_rows), body.height);
    row.saturating_sub(line_count(skip))
}
/// 选择器是否在列表下显示“计数 + 模型名”明细：仅当列出了真实模型（Ready 且有
/// 匹配）。占位状态下这两行都是空的，由占位内容收尾页面。
pub(super) fn model_has_detail(picker: &ModelPicker) -> bool {
    picker.status == ModelLoad::Ready && !picker.matches().is_empty()
}

/// `/model` 选择器自身帧的行数 —— 即 `model_view_lines` 构建出的页面行数，
/// 高度与绘制由同一构造保证一致（`docs/ui/view-flow.md`）。
pub(super) fn model_picker_rows(picker: &ModelPicker, width: u16, height: u16) -> u16 {
    line_count(super::model_view::model_view_lines(picker, width, height).len())
}

/// `/model` 打开时的内联实时区域高度，未打开为 `None`。它替换输入框但不碰流式
/// 条，轮次中途打开也不会藏掉状态或工具单元格。结果钳到终端高度，
/// `tui::view`、[`render_live`] 与 [`cursor_position`] 共用。
#[must_use]
pub fn model_picker_height(app: &App, width: u16, term_height: u16) -> Option<u16> {
    let picker = app.overlays.model_picker.as_ref()?;
    let body = model_picker_rows(picker, width, term_height);
    Some(view_height(app, width, body, term_height))
}

/// 权限提示打开时的内联实时区域高度，没有则为 `None`。提示连流式条一起替换
/// （轮次正阻塞在回答上），高度等于 `permission_lines` 的行数并钳到终端
/// （`docs/state/permissions.md`）。
#[must_use]
pub fn permission_height(app: &App, width: u16, term_height: u16) -> Option<u16> {
    app.permission()?;
    let rows = permission_lines(app, width, term_height).len() as u16;
    Some(rows.min(term_height.max(1)))
}

/// ↓ 后台管理器带打开时的内联实时区域高度，未打开为 `None`。它和 `/model`
/// 一样只替换输入框，上方流式条保持可见（`docs/tools/background.md`）。带高取
/// 按终端真实宽度构建的行数，因为详情页的 Command 字段会折行。
#[must_use]
pub fn background_view_height(app: &App, width: u16, term_height: u16) -> Option<u16> {
    app.panels.background_view.as_ref()?;
    let band = line_count(background_view_lines(app, width).len());
    Some(view_height(app, width, band, term_height))
}

/// `/login` 流程自身帧的行数：提供商步骤随列表变化，密钥步骤固定。
pub(super) fn key_onboarding_rows(onboarding: &KeyOnboarding, width: u16, height: u16) -> u16 {
    line_count(super::login_view::key_onboarding_lines(onboarding, width, height).len())
}

/// `/login` 打开时的内联实时区域高度，未打开为 `None`。同样只替换输入框，
/// 流式条保留在上方。
#[must_use]
pub fn key_onboarding_height(app: &App, width: u16, term_height: u16) -> Option<u16> {
    let onboarding = app.overlays.key_onboarding.as_ref()?;
    let body = key_onboarding_rows(onboarding, width, term_height);
    Some(view_height(app, width, body, term_height))
}

/// 实时区域高度变化后的重钉方案：顶部保持锚定。输入框向下生长，只有越过屏幕
/// 底部时才滚动；收缩则在下方腾出需要清空的行。`term::InlineViewport::draw`
/// 直接消费这份决策。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Repin {
    /// 整个屏幕需要上滚的行数（通常为 0，仅长高的输入框越过底部时非零）。
    pub scroll_up: u16,
    /// 实时区域的新顶部行。
    pub top: u16,
    /// 新区域下方需要清空的行数。
    pub clear_below: u16,
}

/// 退出后光标应落的终端行：实时区域正下方那一行。输入框已占满最后一行的情形
/// 返回 `None`，调用者改为上滚一行。
#[must_use]
pub fn restore_cursor_row(view_top: u16, view_height: u16, screen_height: u16) -> Option<u16> {
    let below = view_top.saturating_add(view_height);
    (below < screen_height).then_some(below)
}

/// 实时区域是否为内联模态（权限提示、`AskUserQuestion`）。这类视图可能长到
/// 整个终端，关闭时需要特殊处理：生长期间的滚动是单向的，直接缩回会把盒子
/// 搁浅在腾出的行上。`term.rs` 据此记录 `modal_scrolled`，主循环据此决定清除
/// 重建（`docs/state/permissions.md`、`docs/tools/ask.md`）。
#[must_use]
pub fn region_is_modal(app: &App) -> bool {
    app.modal_open()
}

/// 这次绘制是否必须清除重建，而不是就地重绘实时区域。两种情形共同的原因仍是
/// 模态滚动的单向性。
///
/// - 提示已关闭（`modal == false`）：只要打开期间记录过单向移动就重建，与几何
///   无关。
/// - 提示仍开着（`modal == true`）：上一帧画到了屏幕底部，而本帧计划中的底边
///   `view_top + pending_rows + new_height` 落不到底部时立刻重建。连续提示高度
///   时常变化，落不到底的就座会在提示下留一条空白带，直到提问结束；`repin` 与
///   flush 的尾部清除都填不回底部，只有重建能重新齐底。
///
/// 比较的是**已绘制**的底边，因为 `set_view_height` 会在两次绘制之间改写跟踪
/// 高度；跨帧收缩是纯 repin，从不设置单向记录。
#[must_use]
pub fn modal_needs_rebuild(
    modal: bool,
    scrolled: bool,
    painted_bottom: u16,
    top: u16,
    pending: usize,
    height: u16,
    screen: u16,
) -> bool {
    if !modal {
        return scrolled;
    }
    let planned_bottom = usize::from(top) + pending + usize::from(height);
    painted_bottom >= screen && planned_bottom < usize::from(screen)
}

/// 全屏对话滚到 `target` 后的锚点：`Some(top)` 钉住窗口，`None` 表示跟随尾部
/// （最后 `window` 行）。所有滚动手势共用这条规则，到底后重新跟随尾部不会有
/// 歧义（`docs/ui/full-screen.md`）。
#[must_use]
pub fn scroll_anchor(target: usize, len: usize, window: usize) -> Option<usize> {
    let last_top = len.saturating_sub(window);
    let top = target.min(last_top);
    (top < last_top).then_some(top)
}

/// 计算把顶部位于 `top`、高 `old_height` 的实时区域改成 `new_height` 时的重钉
/// 动作（屏幕高 `screen_height`）。
#[must_use]
pub fn repin(top: u16, old_height: u16, new_height: u16, screen_height: u16) -> Repin {
    let bottom = u32::from(top) + u32::from(new_height);
    let scroll_up = bottom.saturating_sub(u32::from(screen_height)) as u16;
    let new_top = top.saturating_sub(scroll_up);
    let lower = new_top.saturating_add(new_height);
    Repin {
        scroll_up,
        top: new_top,
        clear_below: top.saturating_add(old_height).saturating_sub(lower),
    }
}

/// 把 `area` 切成 `[strip, input, band, footer, agent]` 五片。流式条持有预览、
/// 间隔、状态、间隔、排队消息和 toast；带（命令调色板或 `?` 总览）在输入框下
/// 取固定高度；页脚与 agent 名册紧贴底部；输入框吃掉剩余高度，因此会随区域
/// 长高（见 [`live_height`]）。带和页脚放在输入框下方，出现时输入框顶部和光标
/// 保持不动。
#[allow(clippy::too_many_arguments)]
pub(super) fn live_layout(
    area: Rect,
    status_on: bool,
    preview_n: u16,
    hang_n: u16,
    queued_n: u16,
    toast_n: u16,
    band_n: u16,
    footer_n: u16,
    agent_n: u16,
) -> [Rect; 5] {
    // 手工切分：需求超出区域时，让步的顺序才是关键。先给输入框留地板，只要
    // `LIVE_MIN_HEIGHT` 行就保住可见、可输入的编辑器 —— 约束求解器会按顺序
    // 分配，可能让 `Min(0)` 真的变成 0，把 textarea 挤出屏幕。
    let mut spare = area.height;
    let floor = LIVE_MIN_HEIGHT.min(spare);
    spare -= floor;
    let mut allot = |want: u16| {
        let got = want.min(spare);
        spare -= got;
        got
    };
    // 优先给用户刚打开并正在输入的带，其次是底部固定的页脚与名册，最后才是
    // 流式条 —— 预览是唯一该让步的部分。剩余行归输入框，因此放得下时结果与
    // 求解器一致。带打开时页脚报 0，二者实际不会争抢（`docs/ui/footer.md`）。
    let band = allot(band_n);
    let footer = allot(footer_n);
    let agent = allot(agent_n);
    let strip = allot(
        strip_rows(status_on, preview_n, hang_n)
            .saturating_add(queued_n)
            .saturating_add(toast_n),
    );
    let heights = [strip, band, floor + spare, footer, agent];
    let mut rects = [Rect::ZERO; 5];
    let mut next_y = area.y;
    for (slot, height) in rects.iter_mut().zip(heights) {
        *slot = Rect {
            y: next_y,
            height,
            ..area
        };
        next_y += height;
    }
    rects
}

/// [`render_live`] 与 [`cursor_position`] 共用的输入框几何：外框、文本区、折行
/// 后的行、各行的字节范围、光标位置与滚动量。绘制与光标因此不会错位。
pub(super) struct InputBox {
    /// 由横线夹住的输入框区域（预览之下）。
    pub(super) frame: Rect,
    /// 去掉上下横线后的文本区域。
    pub(super) text: Rect,
    /// 折行后的显示行，至少一行。
    pub(super) rows: Vec<String>,
    /// 与 `rows` 平行的字节范围，用于把 Ctrl+R 高亮映射到行列。直接共享
    /// `TextArea` 的折行缓存，渲染路径无需为范围复制整份草稿
    /// （`docs/architecture/input-latency.md`）。
    pub(super) row_ranges: Arc<[Range<usize>]>,
    /// 光标折行后的行下标与显示列。
    cursor_row: usize,
    cursor_col: usize,
    /// 第一条可见行，窗口跟随光标。
    pub(super) scroll: usize,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn input_box(
    area: Rect,
    input: &TextArea,
    status_on: bool,
    preview_n: u16,
    hang_n: u16,
    queued_n: u16,
    toast_n: u16,
    band_n: u16,
    footer_n: u16,
    agent_n: u16,
) -> InputBox {
    let [_, _, frame, _, _] = live_layout(
        area, status_on, preview_n, hang_n, queued_n, toast_n, band_n, footer_n, agent_n,
    );
    let frame = Rect {
        width: composer_width(area.width),
        ..frame
    };
    let text = frame.inner(Margin::new(0, 1)); // 避开上下横线
    let field = input_field_cols(frame.width);
    let rows = input.display_rows(field);
    let row_ranges = input.wrapped_rows_shared(field);
    let (cursor_row, cursor_col) = input.cursor_row_col(field);
    let scroll = follow_cursor_scroll(rows.len(), cursor_row, text.height as usize);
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

/// 光标可见所需的第一条显示行：放得下为 0，否则窗口刚好下移到光标所在行，
/// 并夹在最后一个满窗位置。
fn follow_cursor_scroll(total: usize, cursor_row: usize, height: usize) -> usize {
    if height == 0 || total <= height {
        return 0;
    }
    let last = total - height;
    (cursor_row + 1).saturating_sub(height).min(last)
}

/// 这一帧是否显示硬件光标。
///
/// 输入框、选择器、带都要输入，轮次中途光标也留在提示行。例外是权限提示的
/// 选项列表：它是菜单，光标无处可指，而 kitty 之类的终端会为光标移动画拖尾，
/// 逐项选择时满屏乱飞。Tab 修订字段要输入，光标随之恢复。
///
/// 边界层据此跳过收帧的 `Show`；[`cursor_position`] 仍会安排座位，忽略隐藏
/// 指令的终端也能从合理位置开始。ask 模态同理：选项页无光标，Other 与备注
/// 字段有光标（`docs/tools/ask.md`）。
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
    // `/hooks`、启动回顾、`/mcp` 等无文本选择器与 ↓ 管理器带都是菜单。`/mcp`
    // 的 Auth 页有 `URL >` 字段，因此光标保留（`docs/state/config-review.md`、
    // `docs/tools/mcp.md`）。
    let menu_only = app.menus.hooks_menu.is_some()
        || app.menus.config_review.is_some()
        || app.menus.donate_picker.is_some()
        || app.menus.export_picker.is_some()
        || app.menus.context_usage.is_some()
        || app.panels.background_view.is_some();
    if menu_only {
        return false;
    }
    // `/login` 的方法根页与确认页是带标题的问题，不是字段。
    if let Some(onboarding) = &app.overlays.key_onboarding
        && matches!(onboarding.step, KeyStep::Method | KeyStep::ConfirmLogout)
    {
        return false;
    }
    // 本地服务器页在等待测试或展示固定地址时没有输入字段
    // （`docs/providers/local-models.md`）。
    if let Some(onboarding) = &app.overlays.key_onboarding
        && onboarding.step == KeyStep::Server
        && !onboarding.server_takes_typing()
    {
        return false;
    }
    // `/secrets` 只有表单接受输入（`docs/state/secrets.md`）。
    if let Some(page) = &app.secrets_page {
        return page.form.is_some();
    }
    true
}

/// 全屏覆盖层画完后的隐藏光标座位：帧内最后一个非空字形之后的格子（收尾提示
/// 的末尾），钳在帧内，空帧取原点。覆盖层从不显示光标，但 kitty 会朝座位
/// 动画；留在右下角会造成“光标飞到空白处”的问题，放在最后一段文本后更自然。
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

/// 页面行是否显示文本而非装饰：含非空白且不属于框架横线 [`VIEW_RULE`] 的字形。
fn has_visible_text(line: &ratatui::text::Line<'_>) -> bool {
    line.spans
        .iter()
        .flat_map(|span| span.content.chars())
        .any(|c| !c.is_whitespace() && !VIEW_RULE.contains(c))
}

/// 第一条文本行的行号 —— 问题页的标题，阶梯的每一级都把它留在顶部
/// （`docs/ui/view-flow.md`）。无文本页面返回 `None`。
fn leading_text_row(lines: &[ratatui::text::Line<'_>]) -> Option<u16> {
    lines
        .iter()
        .position(has_visible_text)
        .and_then(|row| u16::try_from(row).ok())
}

/// 菜单类页面的光标座位：选中标记 `❯` 所在的列。页面由内容驱动，所以扫描构建
/// 好的行找标记；高于区域的主体按底部锚定绘制，页面行需减去被跳过的顶部行。
///
/// 没有标记的页面（详情、空列表、高亮被滚出屏幕）沿用覆盖层规则：最后一段
/// 文本之后。绝不坐在框架横线上 —— 装饰行是“光标飞向虚无”伪影的来源。远角
/// 只是矮到画不出提示时的兜底。
fn menu_marker_seat(lines: &[ratatui::text::Line<'_>], area: Rect) -> (u16, u16) {
    let corner = (
        area.x + area.width.saturating_sub(1),
        area.y + area.height.saturating_sub(1),
    );
    let body_h = line_count(lines.len());
    let [_, body] = view_split(area, body_h);
    let skip = super::view_flow::view_body_skip(lines.len(), body.height);
    // 只绘制 `lines[skip..]`，更上面的页面行没有屏幕位置。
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
        .find(|(_, line)| has_visible_text(line))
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

/// 当前输入下硬件光标的绝对座位。它与 [`render_live`] 共用 `input_box`，因此
/// 正好停在编辑器光标折行后的行列，而不只是末尾。
#[must_use]
pub fn cursor_position(area: Rect, app: &App) -> (u16, u16) {
    // ask 模态：活动输入字段（Other 行、备注行）优先，否则高亮 `❯` 行。构建器
    // 已算好座位，两者不会漂移；远角是高度钳制后的兜底（`docs/tools/ask.md`）。
    if app.ask().is_some() {
        if let Some((x, y)) = super::ask_view::ask_cursor(app, area.width, area.height) {
            return (area.x + x, area.y + y);
        }
        return (
            area.x + area.width.saturating_sub(1),
            area.y + area.height.saturating_sub(1),
        );
    }
    // 权限提示坐在询问行上：高亮选项，或 Tab 修订字段。两者都固定在区域底部
    // 之上 `PERMISSION_TAIL_ROWS` 行，`permission_lines` 会为受限高度在顶部
    // 填充，所以从底边即可推得。列也相同（越过内缩和 `❯ `），↑/↓ 竖直移动，
    // Tab 不会横移。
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
            // 选项可能折行，所以用渲染器自己的逐项高度求块高与高亮项起点。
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
    // 启动回顾：菜单，隐藏光标跟随高亮 `❯`（`docs/state/config-review.md`）。
    if app.menus.config_review.is_some() {
        let lines = super::config_review_view::config_review_lines(app, area.width, area.height);
        return menu_marker_seat(&lines, area);
    }
    // 带搜索行的选择器：光标停在 `❯` 搜索行末尾。行号从绘制所构建的页面里查
    // （`view_prompt_row`），不硬编码 —— 紧凑页会去掉顶部横线，标题也会随宽度
    // 折行。页面只构建一次，高度与行号各读一次。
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
        let rows = line_count(lines.len());
        let [_, body] = view_split(area, rows);
        let x = cols(MODEL_INDENT) + cols(MODEL_PROMPT) + cols(query);
        let x = area.x + (x.min(usize::from(area.width.saturating_sub(1))) as u16);
        let search = super::model_view::view_prompt_row(&lines).unwrap_or(0);
        let row = anchored_view_row(rows, body, search);
        return (x, view_cursor_y(area, body, row));
    }
    // 只读菜单（`/hooks`、`/donate`、`/export`、`/context`）同理：光标隐藏，
    // 但座位取高亮 `❯` 行；无标记页面坐在收尾提示之后。
    if app.menus.hooks_menu.is_some() {
        let lines = super::hooks_view::hooks_view_lines(app, area.width);
        return menu_marker_seat(&lines, area);
    }
    if app.menus.donate_picker.is_some() {
        let lines = super::donate_view::donate_view_lines(app, area.width, area.height);
        return menu_marker_seat(&lines, area);
    }
    if app.menus.export_picker.is_some() {
        let lines = super::export_view::export_view_lines(app, area.width);
        return menu_marker_seat(&lines, area);
    }
    if app.menus.context_usage.is_some() {
        let lines = super::context_usage_view::context_usage_lines(app, area.width, area.height);
        return menu_marker_seat(&lines, area);
    }
    // `/secrets`：列表落在高亮 `❯` 上，表单落在聚焦字段 —— 即构建器报告的
    // 座位；多字段时无法靠行推断（`docs/state/secrets.md`）。
    if app.secrets_page.is_some() {
        let build = super::secrets_view::secrets_build(app, area.width, area.height);
        let Some((col, row)) = build.cursor else {
            return menu_marker_seat(&build.lines, area);
        };
        let rows = line_count(build.lines.len());
        let [_, body] = view_split(area, rows);
        let x = area.x + col.min(area.width.saturating_sub(1));
        let row = anchored_view_row(rows, body, u16::try_from(row).unwrap_or(u16::MAX));
        return (x, view_cursor_y(area, body, row));
    }
    // ↓ 管理器带无文本输入，光标停在远角，看起来像装饰。
    if app.panels.background_view.is_some() {
        return (
            area.x + area.width.saturating_sub(1),
            area.y + area.height.saturating_sub(1),
        );
    }
    // 内联 `/login`：光标停在活动 `❯` 行末尾，或问题/等待页的标题处；同样在
    // 自己的帧内、流式条之下，并按锚点位移。页面只构建一次，高度与行号各读
    // 一次。
    if let Some(onboarding) = &app.overlays.key_onboarding {
        let lines = super::login_view::key_onboarding_lines(onboarding, area.width, area.height);
        let prompt = super::model_view::view_prompt_row(&lines);
        let (query_cols, row) = match onboarding.step {
            // 问题页的光标停在标题上（页面第一条文本行），短终端阶梯不会丢掉
            // 标题。
            KeyStep::Method | KeyStep::ConfirmLogout => {
                (0, leading_text_row(&lines).unwrap_or(DEVICE_CURSOR_ROW))
            }
            // 每个密钥字符一个掩码字形，跟在提示符后。
            KeyStep::Key => (
                onboarding.key_input.chars().count(),
                prompt.unwrap_or(DEVICE_CURSOR_ROW),
            ),
            // 三个列表页都没有标题，过滤行就是第一行内容。
            KeyStep::Provider | KeyStep::Local | KeyStep::Connections => {
                (cols(&onboarding.query), prompt.unwrap_or(DEVICE_CURSOR_ROW))
            }
            // 停在已输入内容之后：地址原样计宽，token 则按掩码字数。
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
        let rows = line_count(lines.len());
        let [_, body] = view_split(area, rows);
        let x = cols(MODEL_INDENT) + cols(MODEL_PROMPT) + query_cols;
        let x = area.x + (x.min(usize::from(area.width.saturating_sub(1))) as u16);
        let row = anchored_view_row(rows, body, row);
        return (x, view_cursor_y(area, body, row));
    }
    // 与 `render_live` 的输入框布局完全一致（上方流式条与排队行，下方带与
    // 页脚），轮次中途光标也留在提示行。
    let band = band_rows(app, area.width);
    let footer = footer_rows(app, band);
    let preview = fitted_preview_rows(app, area.width, area.height);
    let has_status = strip_has_status(app);
    let toast = toast_rows(app);
    let hang = hang_rows(app, area.width);
    let agent_rows = agent_list_rows(app);
    // Ctrl+R 搜索期间，光标跟随页脚查询词末尾（shell 反向搜索的手感）。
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
    // 输入框可能坍缩到不足两条边框，此时 `Rect::inner` 返回 `Rect::ZERO`，
    // 原点不代表输入框位置。停在区域最后一行，避免光标跳到左上角压住回滚区。
    if bx.text.height == 0 || bx.text.width == 0 {
        let x = area.x + BULLET_WIDTH.min(area.width.saturating_sub(1));
        let y = area.y + area.height.saturating_sub(1);
        return (x, y);
    }
    let row = bx.cursor_row.saturating_sub(bx.scroll) as u16;
    let col = bx.cursor_col as u16;
    (bx.text.x + BULLET_WIDTH + col, bx.text.y + row)
}
