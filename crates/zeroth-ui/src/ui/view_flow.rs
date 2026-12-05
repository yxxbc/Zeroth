//! 文本化的长内联视图：底部锚定与回滚流。细节见 `docs/ui/view-flow.md`。
//!
//! 内容驱动的框架视图（`/mcp`、`/hooks`、启动回顾、↓ 后台管理器）先把整页
//! 构建成行；当页面高于区域给出的行数时，旧的实现会在**底部**被裁掉 ——
//! 提示行与收尾横线随之消失，也看不出后面还有内容。两条规则解决这个问题：
//!
//! 1. **底部锚定**（[`view_body_skip`]、[`render_framed_tail`]）：绘制时
//!    显示页面的*最后*若干行，于是交互尾部 —— 操作行、`Esc to go back`、
//!    底部横线 —— 永远留在屏幕上。
//! 2. **流动**（[`view_flow`]）：当页面超出整个终端时，被跳过的顶部行会
//!    提交到实时区域上方、即终端的**真实回滚区**，由终端自身的滚动去读取
//!    —— 页面保持完整，在区域顶端处一分为二：回滚区与屏幕。边界层记住
//!    流动状态的 [`signature`](ViewFlow::signature)，任何变化都走标准的
//!    清除重建，因此导航、缩放或关闭之后都不会残留旧的视图文本。
//!
//! 签名由什么算出来，是每个视图唯一的选择点（[`SignBasis`]）：只在按键时
//! 变化的页面签它的**行**，于是行的任何编辑都会重新流动；↓ 管理器的详情
//! 页按打开面板的 32 ms 动画节奏实时跟踪一个运行中的 shell，因此改为签
//! **它所描述的那个 shell**，流动出去的顶部会冻结在回滚区 —— 冻结文本本来
//! 就是回滚区的内容，远好过整批行落进任何缓冲区都没有（也就是上报的 bug）。

use std::hash::{DefaultHasher, Hash, Hasher};

use super::*;

/// 一个框架视图主体共 `total` 行时，为了让页面尾部放进 `height` 行的区域，
/// 绘制需要跳过多少行 —— 即底部锚定。能放下时为 0。
#[must_use]
pub fn view_body_skip(total: usize, height: u16) -> usize {
    let available = usize::from(height);
    total.saturating_sub(available)
}

/// 以底部锚定的方式绘制框架视图主体：取 `lines` 的最后 `area.height` 行
/// （能全部放下时就是全部）。四个内容驱动的框架视图共用这一绘制路径；
/// [`view_body_skip`] 是策略本身，因此光标定位（`menu_marker_seat`）可以
/// 减去同一个跳过量。
pub(super) fn render_framed_tail(area: Rect, buf: &mut Buffer, mut lines: Vec<Line<'static>>) {
    let hidden = view_body_skip(lines.len(), area.height);
    if hidden > 0 {
        lines.drain(..hidden);
    }
    Paragraph::new(lines).render(area, buf);
}

/// 打开的框架视图其流动 [`signature`](ViewFlow::signature) 由什么算出 ——
/// 流动策略中唯一的按视图选择。
///
/// 签名的意义在于让边界层分辨：屏幕上的流动仍是当前这一份，还是已经过期、
/// 需要清除重建后再流动。哪些变化算数取决于页面本身。
enum SignBasis {
    /// 签**流动行自身的文本**：行一变签名就变，重建时重新流动新的行。
    /// 适用于只在按键时变化的页面 —— 菜单导航、选择器的搜索行、已回答的
    /// 问题 —— 除一个之外全都是。
    Rows,
    /// 改为签一个命名页面的**稳定键**：这样已流动的行一旦提交就冻结在
    /// 回滚区，只有结构性移动（换页、缩放）才会重新签名。适用于自行跳动的
    /// 页面：↓ 管理器的详情页每一帧都在推进运行时并跟踪运行中 shell 的输出，
    /// 若签它的行，就等于每秒三十次清除重建整个屏幕 —— 而把它们丢进任何
    /// 缓冲区都没有，正是这里要修的 bug。冻结的一行正是终端回滚区对其余
    /// 内容所做的事，页面跨过接缝仍然读得完整。
    Frozen(u64),
}

/// 一个可流动的页面：它的全部内容、流动签名依据，以及**绘制尾部**分到的
/// 行数 —— 框架视图是整个终端（区域会被钳制到它，且其主体由 `view_split`
/// 钉在底部），流式条则用自己那一段切片（`docs/ui/strip-flow.md`）。
/// 尾部之上的所有内容都会流动。
struct FlowPage {
    lines: Vec<Line<'static>>,
    basis: SignBasis,
    painted: u16,
}

impl FlowPage {
    /// 框架视图的页面：按行签名，绘制进整个终端。
    fn framed(lines: Vec<Line<'static>>, term_height: u16) -> Self {
        Self {
            lines,
            basis: SignBasis::Rows,
            painted: term_height.max(1),
        }
    }
}

/// 打开的框架视图中必须流进终端真实回滚区的行，以及标识该流动状态的签名。
/// 见 [`view_flow`]。
pub struct ViewFlow {
    /// 边界层每帧与之比较，判断已提交的流动是否仍是屏幕上这一份：在宽度与
    /// 行数下流动行的文本；或者 —— 对自行跳动的页面 —— 命名它的稳定键，
    /// 这样行会冻结（`SignBasis`、`docs/ui/view-flow.md`）。
    pub signature: u64,
    /// 流动的行，按页面顺序排列，结束于绘制尾部开始的位置。
    pub lines: Vec<Line<'static>>,
}

/// 当前**正在绘制**的可流动框架视图的完整页面行 —— 没有时为 `None`。
/// 资格判定与 `render_live_with_preview` 的优先级完全一致：视图只有在它是
/// 屏幕上那一个时才会流动，所以打开的模态（它*替代*下方一切进行绘制）就是
/// 流动的那一个，而边界层的签名检查会清掉被覆盖视图的行。每个内容驱动的
/// 框架视图都可流动 —— 两个模态与带窗口的选择器也不例外：它们的页面和
/// 菜单一样是行构建器（`docs/ui/view-flow.md`）。ask 模态的页面在每个
/// 状态下都是静态的（其 chip、选项与输入框只在按键时变化，会重新签名
/// 流动 —— 即选择器搜索规则）；权限提示的构建器需要 `term_height` 来做
/// 保留上下文决策（跳动的 agent 树只搭乘能放下的页面 —— 永不流动）；
/// 带搜索行的选择器构建终端能放下的第一页，其紧凑阶梯一路收缩到只剩
/// 搜索行（`model_view::compact_page`），所以在任何至少一行的终端上它们
/// 的页面都不会流动 —— 之所以仍保留资格，是为了万一某个构建器超出行数，
/// 仍然流动而不是把行丢进任何缓冲区都没有。↓ 后台管理器也可流动 —— 它
/// 和 `/spinner` 选择器是按键之间会跳动的两个页面，因此它们是两个签
/// [`SignBasis::Frozen`] 而非按行签名的页面。
///
/// 每个分支都返回页面**连同**其流动签名的依据，这样视图不可能在没说明
/// 哪些变化重要的前提下获得流动资格。
fn visible_page(app: &App, width: u16, term_height: u16) -> Option<FlowPage> {
    if app.ask().is_some() {
        // `AskUserQuestion` 模态（`docs/tools/ask.md`）：旧实现从顶部裁剪，
        // 在矮终端上会把 chip 条、问题与首批选项一起丢进任何缓冲区都没有。
        return Some(FlowPage::framed(
            super::ask_view::ask_lines(app, width, term_height),
            term_height,
        ));
    }
    if app.permission().is_some() {
        return Some(FlowPage::framed(
            super::permission_view::permission_lines(app, width, term_height),
            term_height,
        ));
    }
    if app.menus.config_review.is_some() {
        // 启动回顾在能流动之前就会逐级收缩（阶梯终止于九行的页面，
        // `docs/state/config-review.md`），且只在按键时变化 —— 所以即便真的
        // 流动，它也是按行签名。
        return Some(FlowPage::framed(
            super::config_review_view::config_review_lines(app, width, term_height),
            term_height,
        ));
    }
    if let Some(picker) = &app.overlays.model_picker {
        return Some(FlowPage::framed(
            super::model_view::model_view_lines(picker, width, term_height),
            term_height,
        ));
    }
    if let Some(onboarding) = &app.overlays.key_onboarding {
        return Some(FlowPage::framed(
            super::login_view::key_onboarding_lines(onboarding, width, term_height),
            term_height,
        ));
    }
    if app.menus.settings_picker.is_some() {
        return Some(FlowPage::framed(
            super::settings_view::settings_view_lines(app, width, term_height),
            term_height,
        ));
    }
    if app.menus.theme_picker.is_some() {
        // `/theme` 选择器的页面是静止的 —— 预览由已完成的单元格构建，页面上
        // 没有任何东西会跳动 —— 因此和 `/mascot` 选择器一样按行签名
        // （`docs/ui/theme.md`）。
        return Some(FlowPage::framed(
            super::theme_view::theme_view_lines(app, width, term_height),
            term_height,
        ));
    }
    if let Some(picker) = &app.menus.spinner_picker {
        // `/spinner` 选择器是按键之间会跳动的另一个页面 —— 每一行的 spinner
        // 和预览行都按打开的选择器所保持的 32 ms 节奏动画
        // （`App::wants_animation_frames`）—— 所以和管理器详情页一样，它签
        // **选中项与查询词**而不是行：万一页面流动，单帧永远不会触发清除
        // 重建，而移动高亮或编辑搜索的按键会重新流动它
        // （`docs/ui/spinner.md`）。
        let mut hasher = DefaultHasher::new();
        picker.selected.hash(&mut hasher);
        picker.query.hash(&mut hasher);
        return Some(FlowPage {
            lines: super::spinner_view::spinner_view_lines(app, width, term_height),
            basis: SignBasis::Frozen(hasher.finish()),
            painted: term_height.max(1),
        });
    }
    if app.menus.skills_menu.is_some() {
        return Some(FlowPage::framed(
            super::skills_view::skills_view_lines(app, width, term_height),
            term_height,
        ));
    }
    if app.menus.hooks_menu.is_some() {
        return Some(FlowPage::framed(
            super::hooks_view::hooks_view_lines(app, width),
            term_height,
        ));
    }
    if app.menus.donate_picker.is_some() {
        // `/donate` 页面是静止的 —— 页面上没有东西跳动 —— 因此和 `/hooks`
        // 菜单一样按行签名（`docs/ui/donate.md`）。
        return Some(FlowPage::framed(
            super::donate_view::donate_view_lines(app, width, term_height),
            term_height,
        ));
    }
    if app.secrets_page.is_some() {
        // `/secrets` 页面只在按键时变化，所以和 `/donate` 一样按行签名 ——
        // 其值在能够流动之前就已经在这些行里被掩码（`docs/state/secrets.md`）。
        return Some(FlowPage::framed(
            super::secrets_view::secrets_view_lines(app, width, term_height),
            term_height,
        ));
    }
    if app.menus.export_picker.is_some() {
        // `/export` 页面同样是静止的 —— 沿用其同类的规则
        // （`docs/ui/export.md`）。
        return Some(FlowPage::framed(
            super::export_view::export_view_lines(app, width),
            term_height,
        ));
    }
    if app.menus.context_usage.is_some() {
        // `/context` 页面从不跳动 —— 它随对话变化（一轮结束、服务器连接），
        // 因此和同类页面一样按行签名：改变行的重新计数只重建一次
        // （`docs/architecture/context-usage.md`）。
        return Some(FlowPage::framed(
            super::context_usage_view::context_usage_lines(app, width, term_height),
            term_height,
        ));
    }
    if let Some(view) = &app.panels.background_view {
        // ↓ 管理器面板，渲染优先级排最后。它的**详情**页是实时跟踪的：
        // 运行时在推进，输出框在填充，`Showing N lines` 标题随之更新，全都
        // 按打开面板所保持的 32 ms 节奏（`App::wants_animation_frames`）。
        // 因此签它所描述的那个 shell，流动出去的顶部会冻结 —— 以前它被
        // 跳过、丢进任何缓冲区都没有，对话直接撞进一个无头盒子
        // （`docs/tools/background.md`）。**列表**页只在按键移动 `❯`
        // 或某个 shell 退出时变化，所以保持普通规则。
        let basis = match view {
            BackgroundView::Details { id } if app.background_shell(id).is_some() => {
                let mut hasher = DefaultHasher::new();
                id.hash(&mut hasher);
                SignBasis::Frozen(hasher.finish())
            }
            // shell 已消失的详情视图渲染的是**列表**
            // （`background_view_lines` 的防御性回退），那是一个会移动的
            // 页面 —— 所以就按页面签。
            _ => SignBasis::Rows,
        };
        return Some(FlowPage {
            lines: super::background_view::background_view_lines(app, width),
            basis,
            painted: term_height.max(1),
        });
    }
    // 没有框架视图在绘制，于是编辑器在屏幕上，可能溢出的是它上方的
    // **流式条**：一个输出区域放不下的运行中工具单元格，以及它下面的状态
    // 行。这些行以前被裁进任何缓冲区都没有；现在它们流动，并像面板一样
    // 冻结（`docs/ui/strip-flow.md`）。放在最后，因为上面的每个分支都替代
    // 了编辑器 —— `view_split` 为它们挤压流式条，那里流动的是视图自己的
    // 页面。
    let painted = super::layout::strip_paint_rows(app, width, term_height);
    let preview_n = super::live::strip_content_preview_rows(app, width, term_height);
    // 先看行数 —— 这个检查每个绘制 tick 都跑，放得下的流式条不能付出整次
    // 构建的代价（`strip_content_rows`）。
    if super::live::strip_content_rows(app, width, preview_n) <= painted {
        return None;
    }
    let lines = super::live::strip_lines(app, width, None, preview_n);
    if lines.len() > usize::from(painted) {
        return Some(FlowPage {
            basis: SignBasis::Frozen(super::live::strip_flow_key(app)),
            lines,
            painted,
        });
    }
    None
}

/// 流动判定（`docs/ui/view-flow.md`）：当正在绘制的框架视图页面高于整个
/// 终端时，底部锚定所跳过的行（[`view_body_skip`] —— 页面顶部）必须提交到
/// 实时区域上方，好让终端自身的滚动读到整页。全部放得下（区域自己就能
/// 处理）或没有可流动视图在绘制时返回 `None`。`max_rows` 限制流动行数，
/// 保留最靠近绘制尾部的那一段（清除重建的写入上限，风格同
/// `RESIZE_REFLOW_MAX_ROWS`），这样病态的页面也无法让一次导航变成无界写入。
#[must_use]
pub fn view_flow(app: &App, width: u16, term_height: u16, max_rows: usize) -> Option<ViewFlow> {
    let FlowPage {
        mut lines,
        basis,
        painted,
    } = visible_page(app, width, term_height)?;
    // 绘制尾部就是页面最后 `painted` 行 —— 框架视图是整个终端，流式条是它
    // 自己那段切片。它们上方的所有内容都会流动。
    let hidden = view_body_skip(lines.len(), painted);
    if hidden == 0 {
        return None;
    }
    lines.truncate(hidden);
    if lines.len() > max_rows {
        lines.drain(..lines.len() - max_rows);
    }
    // 两种模式都先哈希宽度与流动行**数**：这正是缩放会改动的东西，而行数
    // 就是跳过量，因此终端变大或变小都会重新签名，无论页面按什么签名。
    let mut hasher = DefaultHasher::new();
    width.hash(&mut hasher);
    lines.len().hash(&mut hasher);
    match basis {
        SignBasis::Rows => {
            // 一个判别字节，冻结键就永远不会与恰好落到同一状态的行哈希
            // 相撞。
            0u8.hash(&mut hasher);
            for line in &lines {
                for span in &line.spans {
                    span.content.as_ref().hash(&mut hasher);
                }
                // 行边界，防止 span 文本跨行连在一起。
                0xffu8.hash(&mut hasher);
            }
        }
        SignBasis::Frozen(key) => {
            1u8.hash(&mut hasher);
            key.hash(&mut hasher);
        }
    }
    Some(ViewFlow {
        signature: hasher.finish(),
        lines,
    })
}

/// [`view_flow`] 将会返回的签名 —— 只取签名的便捷入口，边界层的绘制 tick
/// 每帧都比较它（构建出的行被丢弃；需要行时重建路径会自行调用
/// [`view_flow`]）。
#[must_use]
pub fn view_flow_signature(
    app: &App,
    width: u16,
    term_height: u16,
    max_rows: usize,
) -> Option<u64> {
    view_flow(app, width, term_height, max_rows).map(|flow| flow.signature)
}
