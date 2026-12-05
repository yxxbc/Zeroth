//! 自定义内联 viewport —— 一个让 live region 能够**增长**的 I/O 边界。
//!
//! ratatui 自带的 `Viewport::Inline(h)` 在启动时就固定了 `h`（该字段是私有的，且 `Terminal::resize` 会复用它），因此它的内联 viewport 永远不能改变高度。为了得到动态的、以内容为锚的 live region，我们在 [`CrosstermBackend`] 之上维护一个很小的 viewport，复用 backend 的 cell→ANSI `draw`、`append_lines`（向上滚动屏幕，把最旧的行送入真正的 scrollback）、`clear` 和光标操作——但我们自己跟踪 viewport 矩形，这样每一帧都能把它重新固定到新的高度。
//!
//! 与 `main.rs` 一样，这是一条由 `scripts/smoke.sh` 验证的 I/O 边界，而不是由单元测试验证。*策略*几何——live region 有多高、盒子增长时如何重新固定、光标落在哪里——来自纯粹的、有测试的 `ui` 辅助函数（[`ui::live_height`]、[`ui::repin`]、[`ui::cursor_position`]、[`ui::restore_cursor_row`]）；viewport 的*簿记*（`init` 的锚定计算、`write_above` 的多屏滚动计划、`resized` 的重新钳制）属于本模块自身，和边界的其余部分一样由 smoke 测试覆盖。
//!
//! 两种操作：
//! - [`InlineViewport::insert_before`] 把已完成的行**排入队列**，等待写入 viewport 上方的 scrollback（codex 的 `pending_history_lines`）；实际写入——直接移植 ratatui 可移植的（不使用 `scrolling-regions`）insert-before 滚动计算，包括其 tmux 安全的“先绘制再清除”顺序——发生在下一帧 [`draw`]/[`reflow`] 内部（私有的 `write_above`）。
//! - [`InlineViewport::draw`] 刷新排队的行，把 viewport 重新固定到新的 `height`，保持其**顶部锚定**（它原地向下增长，只有在会溢出底部时才向上滚动屏幕，并清空收缩后腾出的行），重绘 live region，并放置硬件光标——全部在**一次同步更新**中完成，因此 scrollback 的增长和盒子的重绘作为一个原子帧落地（绝不会有已刷新的状态缺少盒子——即流式闪烁；见 `docs/ui/flicker.md`）。
//!
//! 硬件光标在**每一帧的整个主体期间都被隐藏**，只在最终提示位置重新显示（[`draw`]/[`reflow`] 各自在打开同步更新后立即排队一个 `Hide`；`paint_frame` 在定位后排队匹配的 `Show`）。codex 的规则是——光标只在它最终停下的地方*显示*，绝不在重绘滚动或移动它时保持可见。这样，当 reflow 在 resize / `/clear` 时把光标归位到顶部，或 scrollback 提交在流式过程中把它猛地拉上再拉回时，终端的 cursor-trail 动画（kitty）就不会在屏幕上拖出长痕。**不显示**光标的帧（[`ui::cursor_visible`]——权限提示的选项列表是菜单，不是文本输入框）会直接跳过那个 `Show`，因此帧开始时的 `Hide` 保持生效，只要选项还在，光标就保持隐藏（`docs/state/permissions.md`）。
//!
//! [`draw`]: InlineViewport::draw
//! [`reflow`]: InlineViewport::reflow

use std::collections::VecDeque;
use std::io::{self, Stdout, Write};
use std::os::fd::{AsFd, BorrowedFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use ratatui::backend::{Backend, ClearType, CrosstermBackend};
use ratatui::buffer::{Buffer, Cell, CellDiffOption, CellWidth};
use ratatui::crossterm::cursor::{Hide, Show};
use ratatui::crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture, Event,
    KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use ratatui::crossterm::terminal::{
    BeginSynchronizedUpdate, Clear as CrosstermClear, ClearType as CrosstermClearType,
    EndSynchronizedUpdate, EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode,
    enable_raw_mode,
};
use ratatui::crossterm::{execute, queue};
use ratatui::layout::{Position, Rect};
use ratatui::style::Color;
use ratatui::text::Line;
use ratatui::widgets::{Paragraph, Widget};
use rustix::termios::{OptionalActions, SpecialCodeIndex};

use crate::app::App;
use crate::images::{self, ImageStore};
use crate::links;
use crate::ui;

pub mod query;

/// 全屏 `draw_full_with_tail` 在几何信息之外携带的每帧额外数据：滚动到底提示条是否应显示（读者已向上滚动）。
pub struct FramePaint {
    /// 在会话最后一行绘制 `↓ Jump to latest message` 提示条——当窗口向上滚动、不再跟随尾部时为 true。
    pub jump: bool,
    /// 视口离开底部之后新到的行数，提示条把它写成 `↓ 12 new`；0 时只写「跳到最新」。
    pub unseen: u64,
}

/// 一个以内容为锚的内联 viewport，其高度可以在多次绘制之间变化（顶部保持不动；它原地向下增长）。
pub struct InlineViewport {
    backend: CrosstermBackend<Output>,
    /// 完整的终端区域，`(0, 0, width, height)`。
    screen: Rect,
    /// live region：全宽、`height` 行，以其顶行作为锚点。
    view: Rect,
    /// 上一次绘制的 live-region buffer。保留它是为了让相同几何下的后续 [`draw`] 只发送发生变化的单元格（一次单字符编辑只传输几个单元格，而不是整个区域）。任何会把它下面的屏幕内容移走的事情都会使其失效（`None`）——`insert_before`、`reflow`、overlay、resize——之后的下一次绘制会完整重绘。
    ///
    /// [`draw`]: InlineViewport::draw
    prev: Option<Buffer>,
    /// **alternate screen** 上最后绘制的帧——[`draw_overlay`] 用来比较的 diff 基线，因此 overlay 帧只写入真正发生变化的单元格（未变化的帧则什么都不写）。上面的 `prev` 是*内联* live region 的基线，不能用于此处：两者位于不同的屏幕、不同的区域，而且 overlay 的进入/退出会有意清除 `prev`。每次进入、退出和写入失败时都会丢弃它，因为这些操作都会让 alternate screen 处于此基线不再描述的状态。见 [`overlay_updates`] 和 `docs/ui/overlay-repaint.md`。
    ///
    /// [`draw_overlay`]: InlineViewport::draw_overlay
    overlay_prev: Option<Buffer>,
    /// 用于全屏 / overlay 帧的可复用后台缓冲区，使每个 tick 都避免重新分配整屏的 `Buffer`。
    overlay_scratch: Option<Buffer>,
    /// [`enter_overlay`] 的切换正在等待某一帧：下一次 [`draw_overlay`] 会在其同步更新**内部**发出 `EnterAlternateScreen` + 清除，因此切换和第一幅绘制的页面共同构成一个呈现状态。若在同步更新括号之前排队，两者之间就会出现一个可呈现的空白 alternate screen（在会渲染已解析内容的终端上，这就是 overlay 的黑闪）。
    ///
    /// [`enter_overlay`]: InlineViewport::enter_overlay
    /// [`draw_overlay`]: InlineViewport::draw_overlay
    overlay_pending_switch: bool,
    /// [`exit_overlay`] 的离开正在等待返回重绘：下一次内联 [`draw`]/[`reflow`] 会在其同步更新**内部**发出 `LeaveAlternateScreen`，因此切回和内联补绘共同构成一个呈现状态，而不是先刷新出一个过时的主屏幕。
    ///
    /// [`exit_overlay`]: InlineViewport::exit_overlay
    /// [`draw`]: InlineViewport::draw
    /// [`reflow`]: InlineViewport::reflow
    overlay_pending_leave: bool,
    /// 由 [`insert_before`] 排队、等待下一帧的行（codex 的 `pending_history_lines`）：[`draw`] 会在与 live-region 重绘相同的同步更新中把它们写到 viewport 上方，因此 scrollback 的增长和盒子原子地落地——绝不会出现缺少盒子的已刷新帧（`docs/ui/flicker.md`）。只有 [`draw`]/[`reflow`]/[`restore`] 会刷新它——[`draw_overlay`] 永远不会——因此当 Ctrl+O / Ctrl+D / `/resume` overlay 覆盖内联视图时提交的内容会**在这里等待**，overlay 返回时通过一次普通的 [`draw`] 把整个积压内容刷新到 live region 上方（不变量 4：被 overlay 覆盖的回合所产生的内容不会从终端中丢失，也不会写进 alternate screen）。[`reflow`]（resize / `/clear` / 历史回退）则会*丢弃*队列：其清除重建的尾部会从历史中重新生成所有待处理内容。
    ///
    /// [`insert_before`]: InlineViewport::insert_before
    /// [`draw`]: InlineViewport::draw
    /// [`reflow`]: InlineViewport::reflow
    /// [`restore`]: InlineViewport::restore
    /// [`draw_overlay`]: InlineViewport::draw_overlay
    pending: Vec<Line<'static>>,
    /// 当屏幕在**内联 modal 打开期间单向移动**时设置（[`ui::region_is_modal`]——工具权限提示）：它的增长（或在其下方发生的提交）把聊天内容滚入了终端的 scrollback，或者一次 [`reflow`] 重建了它下方的屏幕（提示期间 resize 的清除，或 overlay 返回时其下方打开的提示）。
    ///
    /// 提示会像任何其他区域一样增长——它上方的聊天内容滚入**真正的** scrollback，因此用户可以在它询问时向上滚动阅读（`docs/state/permissions.md`）。但滚动是单向的：收回到 composer 时无法重新填充它腾出的行，普通的收缩会让盒子搁浅在一片空白行上方。循环在提示关闭后的第一次绘制时读取此标志（[`modal_scrolled`]，由 [`take_modal_scrolled`] 消费），并以清除重建作为回应——盒子贴在底部，scrollback 从历史重建，不丢失也不重复。
    ///
    /// [`reflow`]: InlineViewport::reflow
    /// [`modal_scrolled`]: InlineViewport::modal_scrolled
    /// [`take_modal_scrolled`]: InlineViewport::take_modal_scrolled
    modal_scrolled: bool,
    /// 上一次绘制帧留下的内联光标位置 `(x, y, visible)`——拥有屏幕模式的 `full_seat` 的内联对应物。未变化的帧若位置也未变化，则**完全不发出任何内容**：没有同步更新括号，没有 `Hide`，没有光标移动。没有它，动画链的 32 ms tick 会永远重绘未变化的 live region，而带 cursor-trail 动画的终端（kitty 的 `cursor_trail`）会把重复定位表现为闪烁，即使一个单元格都没动。
    live_seat: Option<(u16, u16, bool)>,
    /// live region 正下方那一屏幕行，以最后一次**绘制**时的状态为准（[`paint_frame`] 会记录它；每次 `scroll_up` 都会带着它移动，因为已绘制的行随屏幕一起移动）——与 `view.height` 不同，它不受 [`set_view_height`] 在两次绘制之间重新同步的影响。循环读取它（[`painted_bottom`]）以区分紧贴屏幕底部固定的 modal 区域和仍悬浮在其上方的 modal 区域（`docs/state/permissions.md`），[`paint_frame`] 也读取它来精确清空上一个区域遗留在**刚绘制区域下方**的行——这是帧唯一会做的清空操作，因为现在提交会原地重绘区域，而不是先清空它（`docs/ui/slow-stream.md`）。
    ///
    /// [`paint_frame`]: InlineViewport::paint_frame
    /// [`set_view_height`]: InlineViewport::set_view_height
    /// [`painted_bottom`]: InlineViewport::painted_bottom
    painted_bottom: u16,
    /// [`init`] 是否推送了 kitty 键盘增强标志（以便终端把 Shift+Enter 与 Enter 区分开来——见 `docs/input/shift-enter.md`）。记录它，是为了让 [`restore`] 和 panic hook 只在我们确实推送过时才**弹出**栈；当设置了 `ZEROTH_DISABLE_KEYBOARD_ENHANCEMENT` 逃生开关时为 `false`。
    ///
    /// [`init`]: InlineViewport::init
    /// [`restore`]: InlineViewport::restore
    keyboard_enhanced: bool,
    /// 是否用 OSC 8 超链接转义包裹带链接标记的单元格，以便换行的 URL 能完整打开（`docs/ui/links.md`）。在 [`init`] 时从 `ZEROTH_HYPERLINKS` 读取（默认开启；与键盘增强的模式相同）。关闭时，发射器仍会剥离链接载体——驻留 id 绝不能作为真实下划线颜色被绘制——只是不写转义序列。
    ///
    /// [`init`]: InlineViewport::init
    hyperlinks: bool,
    /// 终端的图形能力以及为其编码的图片（`docs/ui/images.md`）。在 [`init`] 中构建一次——来自环境和 `TIOCGWINSZ`；如果这些都没有给出信息，则来自光标查询读取过程中终端自己的回答，绝不使用它自己的 stdin reader（不变量 1；`images::Detection` 解释了那样做的代价）。每条绘制路径都在单元格发出之前通过它给保留块打上戳记，这就是 [`visible_cells`] 规则：跳过戳记的路径只会在该视图中显示出空白行。
    ///
    /// [`init`]: InlineViewport::init
    images: ImageStore,
    /// [`init`] 的启动读取中捕获到的、并非终端回答的内容：它在等待期间键入的按键（`term::query`）。循环通过 [`take_typeahead`] 一次性取走它们，并在第一次 `select!` 之前重放——这样应用启动期间键入的任何内容都不会因为必须先进行的读取而丢失。
    ///
    /// [`init`]: InlineViewport::init
    /// [`take_typeahead`]: InlineViewport::take_typeahead
    typeahead: Vec<u8>,
    /// 一个背后没有终端的 viewport——headless 运行所用的（[`headless`](InlineViewport::headless)，`docs/cli/headless.md`）：每个会绘制的方法都会立即返回，每个提交在排队时即被丢弃，因此会话完整运行但不显示任何内容。
    headless: bool,
    /// **拥有屏幕**的模式（`docs/ui/full-screen.md`）：整个 alternate screen 归应用所有，会话每帧从 `App`/历史绘制，而不是提交到 scrollback，滚动/diff 基线是 `overlay_prev`。由 [`init_full`](InlineViewport::init_full) 进入；`OVERLAY_ACTIVE` 在整个会话期间保持为 true，以便 panic hook 和 [`restore`](InlineViewport::restore) 像 overlay 一样离开 alternate screen。
    full: bool,
    /// 上一次全屏帧的光标位置（及可见性）——它让未变化的帧保持完全静默，从而终端上对它的选择得以保留。
    full_seat: Option<(u16, u16, bool)>,
}

/// viewport 的转义序列去向：终端——或者，对于保留会话但不显示任何内容的 headless 运行，则是无处可去（`docs/cli/headless.md`）。这个 sink 是 [`InlineViewport::headless`] 提前返回之下的纵深防御：stdout 是 headless 运行的回答，任何到达那里的转义序列都会破坏脚本解析的 JSON。
enum Output {
    Terminal(Stdout),
    Nowhere,
}

impl Write for Output {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Self::Terminal(out) => out.write(buf),
            Self::Nowhere => Ok(buf.len()),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Terminal(out) => out.flush(),
            Self::Nowhere => Ok(()),
        }
    }
}

/// headless viewport 假装拥有的尺寸——会话渲染器用于无人看到的行的换行。
const HEADLESS_SIZE: (u16, u16) = (100, 50);

impl InlineViewport {
    /// 进入 raw mode，并在底部为 live region 保留 `min_height` 行，锚定到当前光标行（与 ratatui 安置内联 viewport 的方式一致）。通过 stdin 查询光标——并且，当环境没有指定图形协议时，查询终端是否支持 kitty 的协议（`term::query`）——在一次同步读取中完成；这里这样做是安全的，因为它运行在主线程上，在循环的 `EventStream` 存在之前（不变量 1）。
    pub fn init(min_height: u16) -> io::Result<Self> {
        // 预先决定是否开启键盘增强，这样 panic hook 捕获到相同的答案，并且只在我们推送过时才弹出栈。
        let keyboard_enhanced = !keyboard_enhancement_disabled(
            std::env::var(DISABLE_KEYBOARD_ENHANCEMENT_ENV)
                .ok()
                .as_deref(),
        );
        install_panic_hook(keyboard_enhanced);
        enable_raw_mode()?;
        // 从这里开始，每个可能失败的步骤都在 raw mode 开启的状态下运行，而当 init 本身失败时，调用方没有 viewport 可以 `restore()`——一个裸的 `?` 会让父 shell 滞留在 raw mode 中（具体情形：DSR 光标查询超时）。在传播错误之前，先展开终端状态（panic hook 的清理逻辑，但不含 alt screen）。
        Self::init_in_raw_mode(min_height, keyboard_enhanced).inspect_err(|_| {
            if keyboard_enhanced {
                let _ = execute!(io::stdout(), PopKeyboardEnhancementFlags);
            }
            let _ = execute!(io::stdout(), DisableBracketedPaste);
            let _ = disable_raw_mode();
            let _ = execute!(io::stdout(), Show);
            clear_pending_reprint();
        })
    }

    /// [`init`] 的 raw-mode 部分——拆分出来，以便任何步骤失败时能回滚已经设置的模式，而不是带着 raw mode 传播错误。
    ///
    /// [`init`]: InlineViewport::init
    fn init_in_raw_mode(min_height: u16, keyboard_enhanced: bool) -> io::Result<Self> {
        let mut backend = CrosstermBackend::new(Output::Terminal(io::stdout()));
        let size = backend.size()?;
        let screen = Rect::new(0, 0, size.width, size.height);

        let height = min_height.clamp(1, size.height.max(1));
        // 环境声称该终端支持什么图形能力，在光标查询*之前*决定，以便那次读取可以携带环境无法回答的问题：在环境只能退回到 half-block 的情况下，kitty 图形查询和 `XTVERSION` 会先于光标查询发出，终端按顺序返回答案（`term::query`，`docs/ui/images.md`）。`ratatui_image` 自带的 stdio 探测不可取——它会泄漏一个 reader 线程，在从不回应的终端上吞掉按键（不变量 1，`images::Detection`）。
        let detection =
            (!images::images_disabled(std::env::var(images::IMAGES_ENV).ok().as_deref()))
                .then(images::Detection::from_env);
        let replies = startup_read(
            detection
                .as_ref()
                .is_some_and(images::Detection::wants_query),
        )?;
        let cursor = replies.cursor;
        // 开启 bracketed paste，让真实粘贴作为单个 `Event::Paste` 到达（大段粘贴会折叠成 `[Pasted Content N chars]` 占位符——见 docs/input/paste.md），而不是一连串合成按键。和下面的键盘增强推送一样，这是一个没有回复的终端模式设置，因此不会增加 stdin reader（不变量 1 成立）。
        let _ = execute!(backend, EnableBracketedPaste);
        // 在光标查询*之后*（推送没有回复，因此不增加 stdin reader——不变量 1 成立）且在 EventStream 存在之前推送 kitty 键盘增强标志。`DISAMBIGUATE_ESCAPE_CODES` 能让终端把 Shift+Enter 报告为带修饰的 Enter，而不是裸的 `\r`；不支持它的终端会忽略该序列。我们有意*不*调用 crossterm 的 `supports_keyboard_enhancement()` 探测——它会在从不回应的终端上阻塞长达 2 秒。见 docs/input/shift-enter.md。
        if keyboard_enhanced {
            let _ = execute!(
                backend,
                PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
            );
        }
        // 在光标下方为 viewport 腾出空间（如果接近底部就滚动），并把 viewport 顶部锚定到光标最终所在的位置。
        let below = height.saturating_sub(1);
        backend.append_lines(below)?;
        let available = size.height.saturating_sub(cursor.y).saturating_sub(1);
        let scrolled = below.saturating_sub(available);
        let top = cursor.y.saturating_sub(scrolled);

        let view = Rect::new(0, top, size.width, height);
        // 任何仍未检测出的情况都会退化为 unicode half-block，它们是普通单元格，完全不需要协议。
        let images = detection.map_or_else(ImageStore::disabled, |detection| {
            detection.into_store(&replies.graphics)
        });
        backend.hide_cursor()?;
        Ok(Self {
            backend,
            screen,
            view,
            prev: None,
            overlay_prev: None,
            overlay_scratch: None,
            overlay_pending_switch: false,
            overlay_pending_leave: false,
            pending: Vec::new(),
            modal_scrolled: false,
            live_seat: None,
            painted_bottom: top.saturating_add(height),
            keyboard_enhanced,
            hyperlinks: !links::hyperlinks_disabled(
                std::env::var(links::HYPERLINKS_ENV).ok().as_deref(),
            ),
            images,
            typeahead: replies.typed,
            headless: false,
            full: false,
            full_seat: None,
        })
    }

    /// 进入**拥有屏幕**的模式（`docs/ui/full-screen.md`）：使用与 [`init`] 相同的 raw mode、启动查询和模式，然后切换到 alternate screen，并把整个终端作为 viewport。每一帧都由调用方合成，并像 overlay 一样进行 diff 绘制（[`draw_full`](InlineViewport::draw_full)）；会话*不会*提交到 scrollback。[`restore`](InlineViewport::restore) 和 panic hook 会离开 alternate screen（`OVERLAY_ACTIVE` 在会话期间保持设置）。
    ///
    /// [`init`]: InlineViewport::init
    pub fn init_full() -> io::Result<Self> {
        let keyboard_enhanced = !keyboard_enhancement_disabled(
            std::env::var(DISABLE_KEYBOARD_ENHANCEMENT_ENV)
                .ok()
                .as_deref(),
        );
        install_panic_hook(keyboard_enhanced);
        enable_raw_mode()?;
        Self::init_full_in_raw_mode(keyboard_enhanced).inspect_err(|_| {
            let _ = execute!(io::stdout(), DisableMouseCapture);
            if keyboard_enhanced {
                let _ = execute!(io::stdout(), PopKeyboardEnhancementFlags);
            }
            let _ = execute!(io::stdout(), DisableBracketedPaste);
            let _ = disable_raw_mode();
            let _ = execute!(io::stdout(), Show);
            clear_pending_reprint();
        })
    }

    fn init_full_in_raw_mode(keyboard_enhanced: bool) -> io::Result<Self> {
        let mut viewport = Self::init_in_raw_mode(1, keyboard_enhanced)?;
        viewport.enter_full_screen()?;
        Ok(viewport)
    }

    /// [`init_full`] 的 alternate-screen 部分：切换屏幕，把 viewport 尺寸设为整个屏幕，丢弃两个 diff 基线，并把图像存储交给新的屏幕缓冲区（kitty 每个屏幕保留一个）。
    ///
    /// [`init_full`]: InlineViewport::init_full
    fn enter_full_screen(&mut self) -> io::Result<()> {
        OVERLAY_ACTIVE.store(true, Ordering::SeqCst);
        queue!(
            self.backend,
            Hide,
            EnterAlternateScreen,
            CrosstermClear(CrosstermClearType::All),
            EnableMouseCapture
        )?;
        Backend::flush(&mut self.backend)?;
        let size = self.backend.size()?;
        self.screen = Rect::new(0, 0, size.width, size.height);
        self.view = self.screen;
        self.prev = None;
        self.overlay_prev = None;
        self.painted_bottom = self.screen.height;
        self.images.enter_screen(true);
        self.full = true;
        Ok(())
    }

    /// 此 viewport 是否拥有整个屏幕（[`init_full`](InlineViewport::init_full)）。
    #[must_use]
    pub const fn fullscreen(&self) -> bool {
        self.full
    }

    /// 在拥有屏幕的模式下绘制一个整屏帧：调用方把屏幕的每个单元格合成到 `render` 中，`height` 是底部 live region 的高度（光标位置），并且该帧会像 overlay 帧一样与上一帧进行 diff。live region 上方的会话由 [`draw_full_with_tail`](InlineViewport::draw_full_with_tail) 绘制。
    pub fn draw_full(
        &mut self,
        height: u16,
        render: impl FnOnce(Rect, &mut Buffer),
        app: &App,
    ) -> io::Result<()> {
        if self.headless || self.screen.width == 0 || self.screen.height == 0 {
            return Ok(());
        }
        let height = height.clamp(1, self.screen.height.max(1));
        // live region 从第 0 列开始，横跨整个屏幕；composer 的光标也按这个
        // 矩形定位，不再从侧栏那里让列。
        let live = Rect::new(
            0,
            self.screen.height.saturating_sub(height),
            self.screen.width,
            height,
        );
        let (x, y) = ui::cursor_position(live, app);
        let visible = ui::cursor_visible(app);
        let mut buf = self
            .overlay_scratch
            .take()
            .filter(|b| b.area == self.screen)
            .map(|mut b| {
                b.reset();
                b
            })
            .unwrap_or_else(|| Buffer::empty(self.screen));
        render(self.screen, &mut buf);
        self.images.stamp(&mut buf);
        let paint = overlay_paint(self.overlay_prev.as_ref(), &buf);
        // 没有任何变化且光标已在正确位置：不发出任何内容，从而使终端上对静止屏幕的选择得以保留（overlay 重绘规则，`docs/ui/overlay-repaint.md`）。
        if matches!(paint, OverlayPaint::Unchanged) && self.full_seat == Some((x, y, visible)) {
            self.overlay_scratch = Some(buf);
            return Ok(());
        }
        // 与内联路径和其他 harness 一样，绝不在每一帧都先隐藏再显示：可见的插入符只会被移动，隐藏的保持隐藏。隐藏是一种过渡，不是每帧的仪式（kitty 的 cursor trail 和 IME 的 preedit 都会对切换做出反应）。
        let was_visible = self.full_seat.map(|(_, _, shown)| shown);
        queue!(self.backend, BeginSynchronizedUpdate)?;
        let drawn = match paint {
            OverlayPaint::Unchanged => Ok(()),
            OverlayPaint::Diff(updates) => self.draw_cells(updates.into_iter()),
            OverlayPaint::Full => {
                let width = self.screen.width as usize;
                self.draw_cells(visible_cells(&buf.content, width, Position::new(0, 0)))
            }
        };
        let seated = self.backend.set_cursor_position(Position::new(x, y));
        let shown = if visible {
            if was_visible != Some(true) {
                queue!(self.backend, Show)
            } else {
                Ok(())
            }
        } else if was_visible != Some(false) {
            queue!(self.backend, Hide)
        } else {
            Ok(())
        };
        let ended = queue!(self.backend, EndSynchronizedUpdate);
        let painted = drawn
            .and(seated)
            .and(shown)
            .and(ended)
            .and_then(|()| Backend::flush(&mut self.backend));
        if painted.is_ok() {
            let prev = self.overlay_prev.replace(buf);
            self.overlay_scratch = prev;
            self.full_seat = Some((x, y, visible));
        } else {
            self.overlay_prev = None;
            self.overlay_scratch = Some(buf);
            self.full_seat = None;
        }
        painted
    }

    /// 带会话 `tail` 的 [`draw_full`](InlineViewport::draw_full)：`tail` 的最后 `screen_height - live_height` 行绘制在顶部（跟随尾部），然后 `render` 在底部绘制 live region。
    pub fn draw_full_with_tail(
        &mut self,
        tail: &[Line<'static>],
        height: u16,
        scrollbar: &[crate::ui::ScrollbarCell],
        render: impl FnOnce(Rect, &mut Buffer),
        app: &App,
        frame: FramePaint,
    ) -> io::Result<()> {
        let FramePaint { jump, unseen } = frame;
        self.draw_full(
            height,
            move |area, buf| {
                let live_h = height.clamp(1, area.height.max(1)).min(area.height);
                let conv_h = area.height.saturating_sub(live_h);
                // 对话列用满屏幕宽度；滚动条贴着右缘。
                let bar_cols = crate::ui::SCROLLBAR_COLUMNS.min(area.width);
                let conv_w = area.width;
                let conv = Rect::new(area.x, area.y, conv_w.saturating_sub(bar_cols), conv_h);
                paint_full_lines(tail, conv, buf);
                if bar_cols > 0 && !scrollbar.is_empty() {
                    let bar = Rect::new(
                        area.x + conv_w.saturating_sub(bar_cols),
                        area.y,
                        bar_cols,
                        conv_h,
                    );
                    // 滚动条跟踪会话**窗口**；当固定的提示占据第一行时，窗口位于区域底部——因此滚动条从那里开始，而不是从区域顶部开始。
                    let bar_top =
                        conv_h.saturating_sub(u16::try_from(scrollbar.len()).unwrap_or(u16::MAX));
                    crate::ui::render_scrollbar(bar, buf, scrollbar, bar_top);
                }
                let live = Rect::new(area.x, area.y + conv_h, area.width, live_h);
                render(live, buf);
                // pi 的滚动到底提示条：当读者向上滚动时，会话最后一行上的一个条会说明如何返回底部。
                if jump && conv.height > 0 {
                    let hint = Rect::new(conv.x, conv.y + conv.height - 1, conv.width, 1);
                    ratatui::widgets::Paragraph::new(crate::ui::jump_hint_line(unseen))
                        .render(hint, buf);
                }
            },
            app,
        )
    }

    /// 完全没有终端的 viewport，用于 headless 运行（`docs/cli/headless.md`）：没有 raw mode，没有光标查询，没有 reader——它服务的会话完整运行，而它本应绘制的任何内容都不会被绘制。每个提交在排队时即被丢弃（[`insert_before`]），每个会写入的方法都立即返回。
    ///
    /// [`insert_before`]: InlineViewport::insert_before
    #[must_use]
    pub fn headless() -> Self {
        let (width, height) = HEADLESS_SIZE;
        let screen = Rect::new(0, 0, width, height);
        Self {
            backend: CrosstermBackend::new(Output::Nowhere),
            screen,
            view: Rect::new(0, 0, width, 1),
            prev: None,
            overlay_prev: None,
            overlay_scratch: None,
            overlay_pending_switch: false,
            overlay_pending_leave: false,
            pending: Vec::new(),
            modal_scrolled: false,
            live_seat: None,
            painted_bottom: 1,
            keyboard_enhanced: false,
            hyperlinks: false,
            images: ImageStore::disabled(),
            typeahead: Vec::new(),
            headless: true,
            full: false,
            full_seat: None,
        }
    }

    /// 此 viewport 背后是否没有终端（[`headless`](Self::headless)）。
    #[must_use]
    pub const fn is_headless(&self) -> bool {
        self.headless
    }

    /// [`init`] 的启动读取等待终端期间键入的按键，转换成循环的 `EventStream` 本会为它们读取的事件（`term::query::typed_events`）——只交付一次。读取在光标报告处停止，因此这些内容出现在流读取到的任何内容之前。
    ///
    /// [`init`]: InlineViewport::init
    pub fn take_typeahead(&mut self) -> Vec<Event> {
        query::typed_events(&std::mem::take(&mut self.typeahead))
    }

    /// 此终端在图片方面能做什么：是否能绘制图片、其单元格的像素尺寸，以及协议名称——循环在启动时推入 [`crate::images::set_policy`] 的三项事实（`set_clock` 模式）。见 `docs/ui/images.md`。
    #[must_use]
    pub fn image_capability(&self) -> (bool, Option<images::FontSize>, Option<&'static str>) {
        (
            self.images.is_available(),
            self.images.font_size(),
            self.images.protocol_name(),
        )
    }

    /// 丢弃每一张已编码的图片，以便下一次绘制从文件重新编码。循环在 `/settings` 改变图片几何时调用它；scrollback 清除（`clear_scrollback_and_screen`）会为自己执行此操作。
    pub fn invalidate_images(&mut self) {
        self.images.invalidate();
    }

    /// 完整的终端区域，`(0, 0, width, height)`——不是 live region，后者是私有的 `view` 字段。
    #[must_use]
    pub const fn screen(&self) -> Rect {
        self.screen
    }

    /// live region 的顶行——等价地说，就是它上方有多少屏幕行承载已提交的会话（该区域始终紧挨最后一行已提交内容的下方）。
    #[must_use]
    pub const fn view_top(&self) -> u16 {
        self.view.y
    }

    /// 最后一个**已绘制** live region 正下方的屏幕行（其底部，不含）——即该区域在屏幕上实际结束的位置，而不是*跟踪的* `view` 矩形；后者的高度会在两次绘制之间由 [`set_view_height`] 重新同步，以规划下一次刷新。与 [`view_top`] 和 [`pending_rows`] 一起，循环的绘制 tick 把它们喂给 [`ui::modal_needs_rebuild`]，以捕捉即将比它紧贴绘制时的屏幕底部更短的 modal 区域（`docs/state/permissions.md`）。
    ///
    /// [`set_view_height`]: InlineViewport::set_view_height
    /// [`view_top`]: InlineViewport::view_top
    /// [`pending_rows`]: InlineViewport::pending_rows
    #[must_use]
    pub const fn painted_bottom(&self) -> u16 {
        self.painted_bottom
    }

    /// 由 [`insert_before`] 排队且尚未刷新的行——下一帧刷新时会把 live region 安置在这些行的下方。
    ///
    /// [`insert_before`]: InlineViewport::insert_before
    #[must_use]
    pub const fn pending_rows(&self) -> usize {
        self.pending.len()
    }

    /// 内联 modal 打开期间屏幕是否发生单向移动（见 `modal_scrolled`）——提示的普通收回无法恢复已移动的内容，因此其关闭必须执行清除重建。循环的绘制 tick 读取它来为关闭选择路径；[`take_modal_scrolled`] 是消费式读取。
    ///
    /// [`take_modal_scrolled`]: InlineViewport::take_modal_scrolled
    pub const fn modal_scrolled(&self) -> bool {
        self.modal_scrolled
    }

    /// 取走“在 modal 下方发生移动”的标记（见 `modal_scrolled`）并清除它。由关闭时的清除重建调用，该重建会重新生成此标记所代表的一切。
    pub const fn take_modal_scrolled(&mut self) -> bool {
        std::mem::replace(&mut self.modal_scrolled, false)
    }

    /// 在新的 `height` 下重绘 live region，保持其**以内容为锚**（顶部固定——向下增长，而不是从底部向上增长），并把硬件光标放在输入的提示行上（通过 [`ui::cursor_position`] 推导，该函数会考虑流式条带、队列、band 和 footer）。即使回复正在流式传输，composer 也保留其光标——codex 风格，回合中键入仍然保持焦点；只有在 Ctrl+O alternate screen 上才隐藏光标（[`enter_overlay`]）。
    ///
    /// 由 [`insert_before`] 排队的任何行都会先写到 viewport 上方，**在同一帧内**——scrollback 的增长和盒子的重绘作为一次原子更新落地（codex 的 pending-history 模式；流式闪烁修复，`docs/ui/flicker.md`）。
    ///
    /// 盒子原地增长，直到抵达屏幕底部，此时它把聊天内容向上滚入 scrollback；收缩则清空它腾出的行。工具权限提示（[`ui::region_is_modal`]）以相同方式增长——它的滚动让会话在询问期间仍可在真正的 scrollback 中访问——但单向移动会被记录下来（`modal_scrolled`），因此提示关闭时可以执行清除重建，而不是收缩到它无法重新填充的行上方（`docs/state/permissions.md`）。
    ///
    /// [`enter_overlay`]: InlineViewport::enter_overlay
    /// [`insert_before`]: InlineViewport::insert_before
    pub fn draw(
        &mut self,
        height: u16,
        render: impl FnOnce(Rect, &mut Buffer),
        app: &App,
    ) -> io::Result<()> {
        if self.headless {
            return Ok(());
        }
        let height = height.clamp(1, self.screen.height.max(1));
        // 区域上方没有排队内容：在触碰终端之前构建帧，这样单元格和光标位置都未变化的帧就完全不发出任何内容（见 `live_seat`）。回合运行时动画链每 32 ms tick 一次；静止的 ask modal 或空闲的 composer 绝不能在每个 tick 都写入 `Hide` + 光标移动。
        if self.pending.is_empty() {
            return self.draw_still(height, render, app);
        }
        // 排队的 scrollback 提交：在同步更新（BSU/ESU，DEC mode 2026）内发出整帧——终端会缓冲标记之间的所有内容，并以一个原子步骤替换，因此无论是快速连发的按键还是 scrollback 提交，都不会显示出半绘制的帧、缺失的盒子或飞行中的光标。这就是 codex 包裹其绘制的手法。不支持 2026 的终端会忽略这些标记。`EndSynchronizedUpdate` 总是会被*排队*（在下面 `painted?` 短路之前），以便干净的帧能关闭更新；如果帧中途写入失败，ESU 可能未被刷新且光标仍处于隐藏状态，但该错误会展开循环，`restore()` 会在几微秒后刷新并显示光标，因此终端绝不会被留在那种状态。
        self.begin_frame()?;
        // 在帧的持续时间内隐藏硬件光标，早于任何滚动（`flush_pending` 的 `write_above`）或单元格 blit 移动它——帧末尾的 `paint_frame` 会把它重新安置到提示行并再次显示。codex 的规则是：光标只在最终停留位置*显示*，绝不在屏幕重绘时保持可见。在带 cursor-trail 动画的终端（kitty）上，若光标一直可见，重绘拖动它时就会在屏幕上拉出长痕（最糟的是 scrollback 提交，它会先被猛地拉上再拉回）。在普通终端上隐藏没有代价——它落在同一个同步更新中，因此光标只是在提示处重新出现，没有可见闪烁。
        queue!(self.backend, Hide)?;
        let painted = self.paint_live(height, render, app);
        let ended = queue!(self.backend, EndSynchronizedUpdate);
        self.prev = Some(painted?);
        ended?;
        Backend::flush(&mut self.backend)
    }

    /// 一个内联帧的主体，由 [`draw`] 的同步更新括起来：刷新待处理的 scrollback 行，把 viewport 重新固定到 `height`，渲染并绘制 live region。返回用于 `prev` 的已绘制 buffer。
    ///
    /// [`draw`]: InlineViewport::draw
    fn paint_live(
        &mut self,
        height: u16,
        render: impl FnOnce(Rect, &mut Buffer),
        app: &App,
    ) -> io::Result<Buffer> {
        // 待处理的刷新会在其写入的行*下方*保留 `self.view.height` 行（[`write_above_chunk`] 的滚动计划）——先把跟踪的高度同步到本帧的高度。否则，与条带收缩落在同一帧的提交——例如正在形成的表格在关闭时整块提交，把多行预览缩成一行（docs/ui/table-streaming.md）——会保留过时的更高条带，使 viewport 落得过高，并把腾出的行留成盒子下方的空白带（不变量 3；已报告的 bug——回合结束时的 `set_view_height` 重新安置只覆盖回合结束的刷新，不覆盖流式中途的收缩）。仅在有待处理行时启用：没有刷新时，高度变化必须经过下面的 `ui::repin`，其收缩才会清空原地收缩腾出的那些行。
        let flushing = !self.pending.is_empty();
        if flushing {
            self.view.height = height;
        }
        self.flush_pending()?;
        let repin = ui::repin(self.view.y, self.view.height, height, self.screen.height);
        // 工具权限提示按同一规则增长——它上方的聊天内容滚入终端的**真正** scrollback，因此用户可以在它询问时向上滚动阅读（`docs/state/permissions.md`；它取代的覆盖式几何完全没有任何 buffer 来容纳那些行，这会被理解为“终端滚动被禁用了”——在 kitty 中最糟）。但移动是单向的：收回到 composer 无法重新填充增长时滚走的内容（也无法填充打开提示下方提交所滚走的内容——批量操作中一个单元格在连续提示之间完成），因此记录它，循环会用清除重建来回应提示关闭，而不是用普通收缩把盒子搁浅在空白带上方。
        if ui::region_is_modal(app) && (flushing || repin.scroll_up > 0) {
            self.modal_scrolled = true;
        }
        self.view = Rect::new(0, repin.top, self.screen.width, height);
        let mut buf = Buffer::empty(self.view);
        render(self.view, &mut buf);
        self.images.stamp(&mut buf);
        self.paint_frame(&buf, &repin, height, app, true)?;
        Ok(buf)
    }

    /// 开启一个同步帧——并且在 overlay 返回时，在其中离开 alternate screen（见 `overlay_pending_leave`）。拆分出来是为了让每个绘制内联屏幕的帧共享同一个括号。
    fn begin_frame(&mut self) -> io::Result<()> {
        queue!(self.backend, BeginSynchronizedUpdate)?;
        if self.overlay_pending_leave {
            queue!(self.backend, LeaveAlternateScreen)?;
            self.overlay_pending_leave = false;
            OVERLAY_ACTIVE.store(false, Ordering::SeqCst);
        }
        Ok(())
    }

    /// 区域上方没有任何排队内容的一个内联帧。帧在**任何终端 I/O 之前**构建，因此未变化的 buffer 和未变化的光标位置可以直接返回，甚至不发出同步更新括号。这种静默让空闲的 ask modal 或 composer 保持静止：旧路径会在每个 32 ms 动画 tick 隐藏光标并重新安置它，带 cursor-trail 动画的终端会把它画成闪烁（全屏模式的 `full_seat` 做出同样的决定）。
    fn draw_still(
        &mut self,
        height: u16,
        render: impl FnOnce(Rect, &mut Buffer),
        app: &App,
    ) -> io::Result<()> {
        let repin = ui::repin(self.view.y, self.view.height, height, self.screen.height);
        let view = Rect::new(0, repin.top, self.screen.width, height);
        let mut buf = Buffer::empty(view);
        render(view, &mut buf);
        self.images.stamp(&mut buf);
        let (x, y) = ui::cursor_position(view, app);
        let visible = ui::cursor_visible(app);
        if repin.scroll_up == 0
            && repin.clear_below == 0
            && self
                .prev
                .as_ref()
                .is_some_and(|prev| prev.area == view && diff_buffers(prev, &buf).is_empty())
            && self.live_seat == Some((x, y, visible))
        {
            return Ok(());
        }
        self.begin_frame()?;
        if ui::region_is_modal(app) && repin.scroll_up > 0 {
            self.modal_scrolled = true;
        }
        self.view = view;
        self.paint_frame(&buf, &repin, height, app, false)?;
        let ended = queue!(self.backend, EndSynchronizedUpdate);
        self.prev = Some(buf);
        ended?;
        Backend::flush(&mut self.backend)
    }

    /// 把一个已渲染的帧 `buf` 绘制到 backend：按 `repin` 的指示滚动，把单元格**覆盖到这些行当前持有的任何内容之上**，清空上一个区域遗留在新区域下方的行，并放置光标。拆分出来是为了让 [`draw`] 能在同步更新中恰好括起这项工作。当区域静止时（无滚动、无腾出行为、与上一帧相同的矩形），只发送自 `prev` 以来**发生变化**的单元格——一次按键只传输几个单元格，而不是整个区域；否则完整重绘。
    ///
    /// 顺序是关键：盒子原地绘制，且**绝不先清空**。过去 scrollback 提交会在此重绘前清空整个区域（`ESC[J`），这会在每个提交帧中放入一个可呈现的无盒状态——在同步更新下不可见，但一个不支持 mode 2026、会渲染半解析帧的终端（一个提交帧只有几 KB，一次 pty 读取是 4 KB）会每提交一行就看到盒子消失又出现，慢速模型下这就像每秒闪烁一次。改为覆盖后，这样的终端最坏也只是看到一个部分更新的盒子（`docs/ui/slow-stream.md`）。帧*确实*会清空的是上一个已绘制区域占据的、位于本区域下方的那些行——收缩腾出的行（`repin.clear_below`），或提交把区域向下推得比条带收缩更少时留下的尾部（`painted_bottom`，随滚动一起携带）——它们都位于盒子下方，而盒子是最底部的内容，因此清空它们绝不会造成任何闪烁。
    ///
    /// [`draw`]: InlineViewport::draw
    fn paint_frame(
        &mut self,
        buf: &Buffer,
        repin: &ui::Repin,
        height: u16,
        app: &App,
        force_show: bool,
    ) -> io::Result<()> {
        // `force_show` 表示调用方为本帧隐藏了光标（scrollback 刷新或 reflow），因此下面的 Show 是必须的。否则只有当帧本身在屏幕上移动光标时——滚动、收缩或完整重绘——才隐藏光标。普通 diff 从不隐藏：光标只是被安置到新位置，这是对 IME 和 cursor trail 安全的 harness 所用的模型（每帧先隐藏再显示才会让 kitty 的 trail 和 fcitx 的 preedit 闪烁）。
        let was_visible = self.live_seat.map(|(_, _, visible)| visible);
        let full_repaint = self.prev.as_ref().is_none_or(|prev| prev.area != buf.area);
        let hidden = force_show
            || ((full_repaint || repin.scroll_up > 0 || repin.clear_below > 0)
                && was_visible != Some(false));
        if hidden && !force_show {
            queue!(self.backend, Hide)?;
        }
        self.scroll_up(repin.scroll_up)?;
        let bottom = repin.top.saturating_add(height);
        match &self.prev {
            Some(prev)
                if repin.scroll_up == 0 && repin.clear_below == 0 && prev.area == buf.area =>
            {
                let updates = diff_buffers(prev, buf);
                if !updates.is_empty() {
                    self.draw_cells(updates.into_iter())?;
                }
            }
            _ => self.blit(buf)?,
        }
        // 区域下方总是空闲的，因此取两个过时底部中的较大者，最坏也只是多清空一行空白。
        let stale_bottom = self
            .painted_bottom
            .max(bottom.saturating_add(repin.clear_below));
        if stale_bottom > bottom {
            self.clear_rows(bottom, stale_bottom - bottom)?;
        }
        // 记录本帧区域在屏幕上实际结束的位置——`painted_bottom` 提供给循环的基准数据（仅靠 `view.height` 做不到：`set_view_height` 会在两次绘制之间为刷新计划重新同步它），也是下一帧清除上方过时行的依据。
        self.painted_bottom = bottom;
        let (x, y) = ui::cursor_position(self.view, app);
        self.backend.set_cursor_position(Position::new(x, y))?;
        // 在最终提示位置重新显示光标，撤销帧开始时的 Hide（[`draw`]/[`reflow`]）——此时所有可能拖动它的滚动和 blit 都已完成——因此它只在这里出现，绝不在飞行途中。将 Show 排队（ratatui 的 `show_cursor` 会 `execute!`——在同步更新中途额外刷新一次）；整帧在一次写入中发出。
        //
        // 除非该帧完全不显示光标（[`ui::cursor_visible`]——权限提示的选项列表是菜单，不是文本输入框）：那么帧开始时的 Hide 就直接保持，只要选项还在，光标就保持隐藏。它仍在上面的位置*被安置*，因此提示关闭时的返回会从一个合理的行开始。
        let visible = ui::cursor_visible(app);
        // 只在状态转换时或本帧隐藏了光标时才 Show/Hide——绝不在每一帧都两者都做。保持可见的插入符只是移动；隐藏的插入符也只是移动。
        if visible {
            if hidden || was_visible != Some(true) {
                queue!(self.backend, Show)?;
            }
        } else if !hidden && was_visible != Some(false) {
            queue!(self.backend, Hide)?;
        }
        // 完全相同的下一帧用来比较其位置的基准（见 `live_seat`）——在这里记录，这是每个内联帧安置光标的唯一位置。
        self.live_seat = Some((x, y, visible));
        Ok(())
    }

    /// 把 `lines` 排入队列，等待写入 viewport 正上方的 scrollback。这里不发生任何终端 I/O（codex 的 `pending_history_lines`）：下一次 [`draw`] 或 [`reflow`] 会在与 live-region 重绘相同的同步更新中写入它们，因此提交和盒子作为一个原子帧落地（`docs/ui/flicker.md`）。调用方已会在每次状态变化后调度一帧；如果应用先退出，[`restore`] 会刷新任何剩余内容。
    ///
    /// [`draw`]: InlineViewport::draw
    /// [`reflow`]: InlineViewport::reflow
    /// [`restore`]: InlineViewport::restore
    pub fn insert_before(&mut self, lines: Vec<Line<'static>>) {
        if self.headless || self.full {
            return;
        }
        self.pending.extend(lines);
    }

    /// 把任何已排队的 [`insert_before`] 行写到 viewport 上方，并清空队列。在帧的同步更新内部调用（[`draw`]），或作为后备由 [`restore`] 调用。
    ///
    /// [`insert_before`]: InlineViewport::insert_before
    /// [`draw`]: InlineViewport::draw
    /// [`restore`]: InlineViewport::restore
    fn flush_pending(&mut self) -> io::Result<()> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let lines = std::mem::take(&mut self.pending);
        self.write_above(lines)
    }

    /// 把 `lines` 提交到 viewport 正上方的 scrollback，并把 viewport 下推，使其正好位于这些行下方。移植自 ratatui 的可移植 `insert_before`：把行绘制到 viewport 上方的行中，仅在需要时向上滚动屏幕，并把 viewport 的行留给同一帧后续的重绘——保持过时，绝不先清空（`docs/ui/slow-stream.md`）。
    fn write_above(&mut self, mut lines: Vec<Line<'static>>) -> io::Result<()> {
        // 一次提交可能超过 u16 行（多兆字节的粘贴在发送时会展开回完整文本）：分块处理，使下面的 `as u16` 精确——普通强制转换会静默回绕，丢掉几乎整批内容（而恰好 65,536 行会通过 height == 0 的提前返回丢掉全部内容）。
        while lines.len() > usize::from(u16::MAX) {
            let tail = lines.split_off(usize::from(u16::MAX));
            self.write_above_chunk(lines)?;
            lines = tail;
        }
        self.write_above_chunk(lines)
    }

    /// [`write_above`] 的一个 ≤ `u16::MAX` 行的批次——常见情况下就是整个提交。
    fn write_above_chunk(&mut self, lines: Vec<Line<'static>>) -> io::Result<()> {
        let height = lines.len() as u16;
        if height == 0 {
            return Ok(());
        }
        // 零行屏幕（平铺窗口管理器在动画中途可能报告这种尺寸）既无处绘制，也无处滚动：下面的整屏循环会在 `to_draw = remaining.min(0)` 上永远空转。丢弃该批次——在这种尺寸下无法显示任何内容，而恢复到真实高度的 resize 会从历史清除重建整个会话。
        if self.screen.height == 0 {
            return Ok(());
        }
        let area = Rect::new(0, 0, self.screen.width, height);
        let mut buffer = Buffer::empty(area);
        Paragraph::new(lines).render(area, &mut buffer);
        // 在定位行*之前*把保留块转换成图片：提交的图片只会写入终端真正的 scrollback 一次，此后便随文本一起滚动（`docs/ui/images.md`）。
        self.images.stamp(&mut buffer);
        let mut cells = buffer.content.as_slice();

        // 使用 i32，使累加和不会使 u16 下溢/上溢。
        let mut drawn: i32 = self.view.top().into();
        let mut remaining: i32 = height.into();
        let viewport: i32 = self.view.height.into();
        let screen: i32 = self.screen.height.into();

        // 按整屏绘制，尽量少向上滚动，直到 buffer 的剩余部分加上 viewport 能够容纳——这样最后一批就是一次绘制。
        while remaining + viewport > screen {
            let to_draw = remaining.min(screen);
            let scroll = 0.max(drawn + to_draw - screen);
            self.scroll_up(scroll as u16)?;
            cells = self.draw_lines((drawn - scroll) as u16, to_draw as u16, cells)?;
            drawn += to_draw - scroll;
            remaining -= to_draw;
        }
        let scroll = 0.max(drawn + remaining + viewport - screen);
        self.scroll_up(scroll as u16)?;
        self.draw_lines((drawn - scroll) as u16, remaining as u16, cells)?;
        drawn += remaining - scroll;

        self.view.y = drawn as u16;
        // 区域现在占据的行持有过时的单元格——上一个区域的下部行，被滚动向上移动——这里故意不清空它们：同一帧紧随其后的 live-region 绘制会原地覆盖它们每一个，而 [`paint_frame`] 会清空上一个区域遗留在新区域*下方*的内容。过去放在这里的 `ESC[J` 是提交帧中遗留的唯一可呈现的无盒状态（它还需要小心处理 tmux 的一个 bug 顺序：完整清除后跟一次滚动会溢出到 scrollback——完全不进行完整清除后这个问题就不存在了）。`docs/ui/slow-stream.md`。
        //
        // [`paint_frame`]: InlineViewport::paint_frame
        self.prev = None; // 区域在屏幕上的单元格已过时，并非上次绘制的
        Ok(())
    }

    /// 在回复结束时、最后几次 [`insert_before`] 之前，同步跟踪的 live-region `height` 而*不*重绘。
    ///
    /// 流式条带（预览 + 间隙）绘制在盒子*上方*，因此回复流式传输时它会增大 viewport 高度。回复结束时该条带会清除，但排队行的刷新会在它们*下方*保留 `self.view.height` 行，以保持 viewport 在屏幕上——因此如果仍然计入条带，就会过度滚动，盒子会在条带清除时上升，并在其下方留下空白行。先把高度重新安置为空闲盒子的高度，能让已提交的最后一行 + 间隔原地替换条带的行，并让盒子保持不动。（刷新发生在下一次 [`draw`]，并使用*最新*跟踪的高度，因此这次重新安置覆盖本回合结束前排队的每一行。）
    ///
    /// [`insert_before`]: InlineViewport::insert_before
    /// [`draw`]: InlineViewport::draw
    pub fn set_view_height(&mut self, height: u16) {
        if self.full {
            return;
        }
        self.view.height = height.clamp(1, self.screen.height.max(1));
    }

    /// 用单个 ANSI 序列清除终端 scrollback 并清空整个可见屏幕——移植自 codex 的 `clear_scrollback_and_visible_screen_ansi`。重置滚动区域 + SGR 状态（`ESC [ r`、`ESC [ 0 m`），光标归位（`ESC [ H`），清屏（`ESC [ 2 J`，ED2），清除 scrollback（`ESC [ 3 J`，ED3），然后再次归位。作为一次写入发出，因为某些终端（Terminal.app、Warp）在清除和清除 scrollback 是分开的 backend 命令时无法可靠地丢弃 scrollback。使 `prev` 失效，以便下一次绘制完整重绘。由 [`reflow`] 在其同步更新内调用，因此清除和重建作为一个原子帧落地。
    ///
    /// [`reflow`]: InlineViewport::reflow
    fn clear_scrollback_and_screen(&mut self) -> io::Result<()> {
        write!(self.backend, "\x1b[r\x1b[0m\x1b[H\x1b[2J\x1b[3J\x1b[H")?;
        self.prev = None;
        // 空白屏幕没有已绘制区域，因此重建的绘制无需在其下方清空（重建自身的滚动会让它保持为零）。
        self.painted_bottom = 0;
        // 清除会带走图片：kitty 的放置每个编码协议只传输一次像素，因此一个在清除后仍存活的放置会放置一张终端可能已经丢弃的图片。重新编码是让重建真正正确的代价——而且重建无论如何都会为新宽度重新测量每张图片（`docs/ui/images.md`）。
        self.images.invalidate();
        Ok(())
    }

    /// 记录新的终端尺寸。返回尺寸是否真的发生了变化——任何变化都会强制重绘会话（见 [`reflow`]）：宽度变化会使每一条换行后的行过时，高度变化会把屏幕内容从跟踪的 viewport 行下方移走（模拟器会滚动或裁剪以适应新高度），因此从历史重绘是重新安置盒子的唯一方法。这里还会把跟踪的 viewport 拉回新屏幕内（codex 以相同方式重新钳制其插入区域），这样即使某次绘制发生在该重绘之前，也不会追逐屏幕外的行并把整屏过时行滚入 scrollback。
    ///
    /// [`reflow`]: InlineViewport::reflow
    pub fn resized(&mut self, width: u16, height: u16) -> bool {
        let changed = (width, height) != (self.screen.width, self.screen.height);
        self.screen = Rect::new(0, 0, width, height);
        let view_height = self.view.height.clamp(1, height.max(1));
        let view_top = self.view.y.min(height.saturating_sub(view_height));
        self.view = Rect::new(0, view_top, width, view_height);
        // 模拟器移动了已绘制的行以适应新高度；把已绘制底部的记录钳制在其中（随后的强制重绘会重新记录真实值）。
        self.painted_bottom = self.painted_bottom.min(height);
        self.prev = None; // 几何在我们下方发生了变化；下一次绘制完整重绘
        // 全屏帧的光标位置也是一个屏幕坐标。
        self.full_seat = None;
        // ……以及模拟器刚刚在我们下方重排的 alt screen。仅靠 `overlay_paint` 中的区域检查并不够：一连串 resize 可能合并成一帧（`on_resize` 请求一帧，但调度器的下限是 8ms），因此净尺寸可能回到基线记录的那个尺寸，而终端在此期间裁剪并重新增长了 alternate screen——与那个基线进行 diff 会让腾出的行保持过时，直到 overlay 关闭。无论 `changed` 与否都无条件丢弃它，代价是一次完整重绘。
        self.overlay_prev = None;
        changed
    }

    /// 在一个同步帧中，用重新按当前宽度换行的会话 `tail`（resize、`/clear`、历史回退）**以及** live region 重建整个屏幕：清除终端 scrollback 并清屏（codex 的 `clear_scrollback_and_visible_screen_ansi`——不会留下任何过时或重复的内容，模拟器自己重排的旧行副本也随之消失），把 viewport 安置在顶部，写入尾部使其填满屏幕并把溢出滚入现在为空的 scrollback，然后在最终位置绘制盒子——原子地完成，因此重建后的屏幕绝不会出现没有盒子的闪烁（`docs/ui/flicker.md`）。调用方把**完整**历史作为尾部传入，因为清除丢弃了一切。
    ///
    /// 仍由 [`insert_before`] 排队的行会被**丢弃**，而不是刷新：尾部会从历史重新生成所有待处理内容（调用方重置其 `committed` 计数），因此再刷新它们会造成重复。（普通的 overlay 返回绝不会走到这里——它通过 [`draw`] *刷新*其队列，保留终端自己的 scrollback。）
    ///
    /// [`insert_before`]: InlineViewport::insert_before
    /// [`draw`]: InlineViewport::draw
    pub fn reflow(
        &mut self,
        tail: Vec<Line<'static>>,
        height: u16,
        render: impl FnOnce(Rect, &mut Buffer),
        app: &App,
    ) -> io::Result<()> {
        if self.headless {
            return Ok(());
        }
        if self.full {
            // 拥有屏幕的重建不绘制滚动条：每次全屏重绘都经过 `draw_conversation`，它根据持有的滚动状态绘制一个（`docs/ui/full-screen.md`）。
            return self.draw_full_with_tail(
                &tail,
                height,
                &[],
                render,
                app,
                FramePaint {
                    jump: false,
                    unseen: 0,
                },
            );
        }
        let height = height.clamp(1, self.screen.height.max(1));
        // 取走，而不是清空：`clear` 会在会话剩余时间内保留 Vec 的高水位容量（一个在 overlay 下流式传输的回合可能排队数千行），而刷新路径的 `mem::take` 已经释放了它——重建以同样方式丢弃过时队列。
        drop(std::mem::take(&mut self.pending));
        // 当前打开的 modal 会因这次重建的真实写入而重新定位——记录它（`modal_scrolled`）：关闭时必须执行清除重建，否则其收回会让盒子搁浅在它腾出的行上方。在这里记录——这是每次完整重建都会经过的唯一位置——能让每个重建来源都诚实可靠：无论是 resize 清除，还是 Ctrl+O / Ctrl+D / agent-view 返回（`docs/state/permissions.md`）。
        self.modal_scrolled |= ui::region_is_modal(app);
        // overlay 返回搭载此帧的同步括号（见 [`draw`]）：切回和重建后的内联屏幕是一个呈现状态。
        self.begin_frame()?;
        // 在重建前隐藏光标（见 [`draw`]）：reflow 会在 `paint_frame` 把它重新安置到提示处之前，先把光标归位到顶部（`clear_scrollback_and_screen` 的 `ESC[H`，或 `write_above` 的滚动）。如果保持显示，这段先到顶部再到提示处的位移正是让 kitty 的 cursor-trail 在 resize / `/clear` 时从顶部向下拖出长痕的原因。`Purge` 甚至把清除作为 diff 之外的裸 `write!` 发出，因此在这里隐藏光标是让光标避开那段位移的唯一手段。
        queue!(self.backend, Hide)?;
        let painted = self.paint_reflow(tail, height, render, app);
        let ended = queue!(self.backend, EndSynchronizedUpdate);
        self.prev = Some(painted?);
        ended?;
        Backend::flush(&mut self.backend)
    }

    /// 一个 [`reflow`] 帧的主体，由其同步更新括起：清除，从 `tail` 重建屏幕，并绘制其下方的 live region。返回用于 `prev` 的已绘制 buffer。
    ///
    /// [`reflow`]: InlineViewport::reflow
    fn paint_reflow(
        &mut self,
        tail: Vec<Line<'static>>,
        height: u16,
        render: impl FnOnce(Rect, &mut Buffer),
        app: &App,
    ) -> io::Result<Buffer> {
        // 预先清除 scrollback 并清空整个屏幕（codex 的 clear_scrollback_and_visible_screen_ansi）。随后 `write_above` 把完整尾部重建到刚清空的屏幕中，把任何溢出滚入现在为空的 scrollback——不会留下重复或过时的行。
        self.clear_scrollback_and_screen()?;
        self.backend.set_cursor_position(Position::new(0, 0))?;
        self.prev = None; // 屏幕正在 `prev` 下方被重建
        self.view = Rect::new(0, 0, self.screen.width, height);
        self.write_above(tail)?;
        // `write_above` 已把 viewport 安置在尾部正下方；在同一帧中于此处绘制 live region（一次空操作的 repin——无滚动、无腾出行为；`prev` 为 `None`，因此 `paint_frame` 执行完整 blit）。
        let repin = ui::Repin {
            scroll_up: 0,
            top: self.view.y,
            clear_below: 0,
        };
        let mut buf = Buffer::empty(self.view);
        render(self.view, &mut buf);
        self.images.stamp(&mut buf);
        self.paint_frame(&buf, &repin, height, app, true)?;
        Ok(buf)
    }

    /// 切换到 alternate screen，用于全屏工具输出 overlay，同时保留内联会话（主屏幕 + 其 scrollback），以便 [`exit_overlay`] 原样恢复它。调用方用 [`draw_overlay`] 绘制，并且必须调用 [`exit_overlay`] 才能返回。
    ///
    /// [`exit_overlay`]: InlineViewport::exit_overlay
    /// [`draw_overlay`]: InlineViewport::draw_overlay
    pub fn enter_overlay(&mut self) -> io::Result<()> {
        if self.headless {
            return Ok(());
        }
        if self.full {
            // 屏幕已经归我们所有：一个页面替换帧，下一次完整绘制会重绘它。无需跳转 alternate screen，也无需清除。
            self.overlay_prev = None;
            self.full_seat = None;
            return Ok(());
        }
        // 在发出切换之前先记录它：如果写入中途失败，退出路径仍会发出 LeaveAlternateScreen（当终端实际上从未切换时无害），而不是冒着让它被搁浅的风险。
        OVERLAY_ACTIVE.store(true, Ordering::SeqCst);
        // 不要在这里写入切换。调用方紧接着绘制第一个 overlay 帧（[`draw_overlay`]）；切换和 `Clear(All)` 搭载**在该帧的同步更新内部**，因此终端会从实时内联帧直接跳到已完成的 overlay，中间没有可呈现的空白 alternate screen。若在同步括号之前排队，就会在会渲染已解析内容的终端上造成 overlay 的黑闪。
        //
        // [`draw_overlay`]: InlineViewport::draw_overlay
        if std::mem::take(&mut self.overlay_pending_leave) {
            // 上一个 overlay 已关闭但尚未进行返回重绘：屏幕仍然是 alternate 那个，因此再次进入需要完整绘制，而不是又一次切换和清除。
            self.overlay_pending_switch = false;
        } else {
            self.overlay_pending_switch = true;
            // 图片不会随之而来（`docs/ui/images.md`）：kitty *每个屏幕缓冲区保留一个独立的 image store*，因此在主屏幕上传输的图片无法从 alternate 屏幕寻址，其占位符解析为空——保留的行里没有图片。跟随切换之后，第一个 overlay 帧才能向*这个*屏幕重新传输。
            self.images.enter_screen(true);
        }
        self.prev = None; // 内联视图当前不在屏幕上
        // 清除会清空 alternate screen，因此上一个 overlay 帧不再描述它：下一次 [`draw_overlay`] 必须绘制每个单元格，然后才能再次进行 diff。
        //
        // [`draw_overlay`]: InlineViewport::draw_overlay
        self.overlay_prev = None;
        Ok(())
    }

    /// 离开 alternate screen，把内联会话原样恢复。随后调用方（通过 [`reflow`]）重绘它，以补上 overlay 显示期间流式传输的任何内容。
    ///
    /// [`reflow`]: InlineViewport::reflow
    pub fn exit_overlay(&mut self) -> io::Result<()> {
        if self.headless {
            return Ok(());
        }
        if self.full {
            // 没有可返回的屏幕：下一次完整帧会覆盖该页面重绘。丢弃两个基线，使其绘制每个发生变化的单元格。
            self.overlay_prev = None;
            self.full_seat = None;
            return Ok(());
        }
        if self.overlay_pending_switch {
            // 切换从未到达任何帧，因此显示着的仍然是主屏幕：没有什么可离开的。
            self.overlay_pending_switch = false;
            self.overlay_pending_leave = false;
            OVERLAY_ACTIVE.store(false, Ordering::SeqCst);
            self.prev = None;
            self.overlay_prev = None;
            self.images.enter_screen(false);
            return Ok(());
        }
        // 在返回重绘的同步更新中离开，而不是在这里刷新切换：否则主屏幕会在补绘帧构建并写入的整段时间内呈现为过时状态（整个回合可能已在 overlay 下提交）。`draw`/`reflow` 在其同步括号内发出离开，并在写入后清除 `OVERLAY_ACTIVE`；如果会话在该帧之前结束，`restore` 仍会离开屏幕。
        self.overlay_pending_leave = true;
        self.prev = None; // 正返回到内联视图将重绘的屏幕
        // alternate screen 已消失；再次进入会清空它并重新开始。
        self.overlay_prev = None;
        // 回到主屏幕，overlay 从未触碰其 image store——因此其编码仍然有效，返回完全不需要上传（`docs/ui/images.md`）。
        self.images.enter_screen(false);
        Ok(())
    }

    /// 把一个全屏 `render` 绘制到 alternate screen（用于工具输出 overlay）。
    ///
    /// **与上一帧进行 diff**（`overlay_updates`）：只有真正发生变化的单元格到达终端，未变化的帧则完全不到达——没有单元格，也没有同步更新或光标移动转义，因此静止页面在传输线上是静默的。这种静默让用户能在**回合流式传输期间**在 Ctrl+O / Ctrl+D 视图中选择并复制文本：当鼠标选择下方的单元格被重写时，终端会丢弃选择，而这过去会在每秒最高 120 帧中的每一帧重新序列化整个屏幕（`docs/ui/overlay-repaint.md`）。
    ///
    /// 没有基线时——[`enter_overlay`] 清除后的第一帧、resize 后，或中途失败的写入之后——它会退回到绘制屏幕的每个单元格，因此空行会被清空，帧之间无需单独清除。
    ///
    /// [`enter_overlay`]: InlineViewport::enter_overlay
    pub fn draw_overlay(&mut self, render: impl FnOnce(Rect, &mut Buffer)) -> io::Result<()> {
        if self.headless {
            return Ok(());
        }
        if self.screen.width == 0 || self.screen.height == 0 {
            return Ok(());
        }
        let mut buf = Buffer::empty(self.screen);
        render(self.screen, &mut buf);
        // 在 diff 之前打戳记，使基线也描述图片，静止页面保持静默（`docs/ui/images.md`，`docs/ui/overlay-repaint.md`）。
        self.images.stamp(&mut buf);
        // 待处理的 `EnterAlternateScreen` 使这成为新屏幕上的第一帧：没有可比较的基线，并且切换 + 清除必须搭载在下面的同步更新内部（见 `overlay_pending_switch`）。
        let switching = self.overlay_pending_switch;
        let paint = if switching {
            OverlayPaint::Full
        } else {
            overlay_paint(self.overlay_prev.as_ref(), &buf)
        };
        // 没有任何移动：什么都不要发出。没有单元格，没有同步更新括号，没有光标移动——关键在于，终端的这个页面上持有选择时，完全看不到任何写入。（在这里跳过 Hide 是安全的：进入 alternate screen 时总会紧跟一个 Full 帧来断言它。）
        if !switching && matches!(paint, OverlayPaint::Unchanged) {
            return Ok(());
        }
        // 隐藏光标的策略位置：紧挨帧的最后一个字形之后——结尾的 `q/esc/… to quit` 提示（见下文）。
        let (seat_x, seat_y) = ui::overlay_cursor_seat(&buf);
        // 原子帧（见 `draw`）：overlay 一次性替换，因此滚动它绝不会撕裂。
        queue!(self.backend, BeginSynchronizedUpdate)?;
        if switching {
            // 切换及其清除是**本**帧的一部分，而不是在它之前排队的转义：否则会渲染已解析内容的终端可能会在切换和第一个单元格之间呈现空白的 alternate screen（overlay 的黑闪）。
            queue!(
                self.backend,
                Hide,
                EnterAlternateScreen,
                CrosstermClear(CrosstermClearType::All)
            )?;
        }
        // 绘制 overlay 期间保持光标隐藏——[`enter_overlay`] 已经隐藏了它，但这里再次断言，以免在缓冲区切换时重置光标可见性的终端让它保持可见，从而在全屏重绘中拖出长痕。overlay 从不重新显示它；[`exit_overlay`] 返回到内联视图，其 reflow 会把它重新安置到提示处。
        //
        // [`enter_overlay`]: InlineViewport::enter_overlay
        // [`exit_overlay`]: InlineViewport::exit_overlay
        queue!(self.backend, Hide)?;
        let drawn = match paint {
            OverlayPaint::Diff(updates) => self.draw_cells(updates.into_iter()),
            // 屏幕上没有可比较的帧：每个可见单元格都会发出，但减去宽字形阴影。
            _ => {
                let width = self.screen.width as usize;
                self.draw_cells(visible_cells(&buf.content, width, Position::new(0, 0)))
            }
        };
        // 把（隐藏的）光标安置在 overlay 最后文本的末尾——即结尾的 `q/esc/… to quit` 提示（[`ui::overlay_cursor_seat`]）——而不是把它留在单元格绘制结束的任何位置（空白的右下角）。隐藏让它不可见，但带光标移动动画的终端仍会朝位置动画，因此过去打开 Ctrl+O / Ctrl+D 会让动画拖向虚无；现在它落在提示上。内联 `paint_frame` 通过 [`ui::cursor_position`] 以相同方式安置光标。
        let seated = self
            .backend
            .set_cursor_position(Position::new(seat_x, seat_y));
        let ended = queue!(self.backend, EndSynchronizedUpdate);
        let painted = drawn
            .and(seated)
            .and(ended)
            .and_then(|()| Backend::flush(&mut self.backend));
        // 保留此帧作为下一帧的基线——但仅当它完整落地时。中途失败的写入会让 alternate screen 处于任何 buffer 都无法描述的状态，因此丢弃基线，让下一帧完整重绘，而不是与虚构内容进行 diff。失败的切换保持待处理，以便下一帧重试。
        if painted.is_ok() {
            self.overlay_pending_switch = false;
        }
        self.overlay_prev = painted.is_ok().then_some(buf);
        painted
    }

    /// 离开 raw mode，并把光标放到 live region 正下方，使 shell 提示符直接出现在它下面（而不是屏幕底部——当盒子锚定在靠近顶部时，那会留下空白间隙），同时会话在上方保持完整。如果 Ctrl+O overlay 由于某种原因仍然打开（一个从未到达 [`exit_overlay`] 的错误退出），会先离开 alternate screen——见 `OVERLAY_ACTIVE`。
    ///
    /// [`exit_overlay`]: InlineViewport::exit_overlay
    pub fn restore(&mut self) -> io::Result<()> {
        if self.headless {
            return Ok(());
        }
        if self.full {
            // 整个会话都在 alternate screen 上运行：离开它并重置模式，不进行内联光标操作——shell 自己的屏幕（和光标）会完全恢复到启动前的状态。
            if OVERLAY_ACTIVE.swap(false, Ordering::SeqCst) {
                let _ = execute!(self.backend, DisableMouseCapture, LeaveAlternateScreen);
            }
            if self.keyboard_enhanced {
                let _ = execute!(self.backend, PopKeyboardEnhancementFlags);
            }
            let _ = execute!(self.backend, DisableBracketedPaste);
            let _ = execute!(self.backend, Show);
            let _ = disable_raw_mode();
            clear_pending_reprint();
            return Backend::flush(&mut self.backend);
        }
        // 为那些在 Ctrl+O overlay 仍打开时跳出事件循环的退出提供的安全网（stdin 关闭、EventStream 错误——这些路径永远不会到达 main 的 exit_overlay 调用）：先离开 alternate screen，这样下面的一切——待处理刷新、模式重置、光标放置——都会落在主屏幕上，而不是把 shell 搁浅在 alt screen 中。主屏幕仍按 overlay 离开时的状态持有内联会话（overlay 会延迟提交且从不移动 viewport），因此 `self.view` 对下面正常的光标放置操作仍然有效。在干净路径上它是空操作，因为 exit_overlay 已清除了标志。
        if OVERLAY_ACTIVE.swap(false, Ordering::SeqCst) {
            let _ = execute!(self.backend, LeaveAlternateScreen);
        }
        // 退出可能发生在 `insert_before` 与本应刷新它的绘制 tick 之间（例如先有一条通知，然后立即 Ctrl+C）：现在就写入任何排队的行，这样已提交内容绝不会随会话丢失。退出过程中没有帧重绘该区域，因此刷新会让旧盒子的行在区域现在所在的位置发生错位和撕裂——清空它们，这正是 `write_above` 自身的清除在提交改为原地重绘之前为这条路径所做的事（`docs/ui/slow-stream.md`）。
        let flushed = !self.pending.is_empty();
        self.flush_pending()?;
        if flushed {
            self.backend
                .set_cursor_position(Position::new(0, self.view.y))?;
            self.backend.clear_region(ClearType::AfterCursor)?;
        }
        // 弹出我们在 `init` 中推送的键盘增强标志（仍在 raw mode 中），使父 shell 不会继承增强的按键报告。
        if self.keyboard_enhanced {
            let _ = execute!(self.backend, PopKeyboardEnhancementFlags);
        }
        // 关闭 bracketed paste（仍在 raw mode 中），使父 shell 不会继承它。
        let _ = execute!(self.backend, DisableBracketedPaste);
        match ui::restore_cursor_row(self.view.y, self.view.height, self.screen.height) {
            // 盒子下方有空间：落到那里并擦除其下方的任何内容（应该没有——盒子是最底部的内容），使提示符在盒子正下方的干净行上恢复。
            Some(row) => {
                self.backend.set_cursor_position(Position::new(0, row))?;
                self.backend.clear_region(ClearType::AfterCursor)?;
                self.backend.show_cursor()?;
                disable_raw_mode()?;
            }
            // 盒子占据最后一行屏幕：一个换行会把它向上滚一行，并把 shell 提示符落在底部。
            None => {
                self.backend
                    .set_cursor_position(Position::new(0, self.screen.height.saturating_sub(1)))?;
                self.backend.show_cursor()?;
                disable_raw_mode()?;
                write!(self.backend, "\r\n")?;
            }
        }
        // 模式已恢复；清除驱动程序的瞬态 PENDIN，使对 `stty -g` 做快照的调用方看到它之前完全相同的状态。
        clear_pending_reprint();
        Backend::flush(&mut self.backend)
    }

    /// 把单元格发送到 backend，用 OSC 8 超链接转义括起带链接标记的连续段，以便换行的 URL 能完整打开（`docs/ui/links.md`）。这是**每个**写单元格路径都要经过的唯一收口点——scrollback 提交 + `reflow`（[`draw_lines`]）、live-region blit 和 diff（[`paint_frame`]），以及 alt-screen overlay（[`draw_overlay`]）——因此链接在其单元格被绘制的任何地方都保持可点击，并且 id 载体在终端可能把它显示为真实下划线颜色之前*总是*被剥离（`visible_cells` 规则：漏掉一条路径就会让该 bug 只在该视图中存活）。未标记的连续段原样通过。
    ///
    /// [`draw_lines`]: InlineViewport::draw_lines
    /// [`paint_frame`]: InlineViewport::paint_frame
    /// [`draw_overlay`]: InlineViewport::draw_overlay
    fn draw_cells<'a>(
        &mut self,
        content: impl Iterator<Item = (u16, u16, &'a Cell)>,
    ) -> io::Result<()> {
        let mut run: Vec<(u16, u16, &'a Cell)> = Vec::new();
        let mut run_id: Option<u32> = None;
        for item in content {
            let id = links::carrier_id(item.2.underline_color);
            if id != run_id {
                self.flush_cell_run(&run, run_id)?;
                run.clear();
                run_id = id;
            }
            // 携带图形协议完整转义序列的单元格（`ForcedWidth`——屏幕上占一列，传输线上有数百字节；`docs/ui/images.md`）可能把光标留在任何位置：sixel 放置会先逐行清除其区域，而 backend 只会重新定位与前一个不相邻的单元格。因此连续段会在这个 blob *之后*结束，下一个单元格开始一次新的 `draw`——它总是以光标移动开始。
            let blob = matches!(item.2.diff_option, CellDiffOption::ForcedWidth(_));
            run.push(item);
            if blob {
                self.flush_cell_run(&run, run_id)?;
                run.clear();
            }
        }
        self.flush_cell_run(&run, run_id)
    }

    /// [`draw_cells`] 的一个分组连续段：普通连续段直接发送到 backend（不复制）；带标记的连续段中的单元格会在 [`links::osc8_open`]/[`links::OSC8_CLOSE`] 对之间重新发送，并清除载体。每个终端中，超链接按打印的单元格附加，因此重新绘制链接的任意子集（diff 路径）只会重新链接那些单元格，其余单元格保留自己的链接。关闭超链接时——环境门控，或此进程从未驻留过的 id——剥离仍会发生；只是跳过转义序列。
    ///
    /// [`draw_cells`]: InlineViewport::draw_cells
    fn flush_cell_run(&mut self, run: &[(u16, u16, &Cell)], id: Option<u32>) -> io::Result<()> {
        if run.is_empty() {
            return Ok(());
        }
        let Some(id) = id else {
            return self.backend.draw(run.iter().copied());
        };
        let url = links::link_url(id).filter(|_| self.hyperlinks);
        if let Some(url) = &url {
            write!(self.backend, "{}", links::osc8_open(id, url))?;
        }
        let cleaned: Vec<Cell> = run
            .iter()
            .map(|(_, _, cell)| {
                let mut cell = (*cell).clone();
                cell.underline_color = Color::Reset;
                cell
            })
            .collect();
        self.backend.draw(
            run.iter()
                .zip(&cleaned)
                .map(|(&(x, y, _), cell)| (x, y, cell)),
        )?;
        if url.is_some() {
            write!(self.backend, "{}", links::OSC8_CLOSE)?;
        }
        Ok(())
    }

    // --- 底层辅助函数（移植自 ratatui 的内联 viewport 原语） ---

    /// 通过在底部追加行，把整个屏幕向上滚动 `n` 行，使从顶部掉出的行进入终端真正的 scrollback。所有已绘制内容都随之向上移动，包括最后一个已绘制区域的底部——`painted_bottom` 是一个屏幕行，因此在这里被携带，这是屏幕滚动的唯一位置。
    fn scroll_up(&mut self, n: u16) -> io::Result<()> {
        if n > 0 {
            self.backend
                .set_cursor_position(Position::new(0, self.screen.height.saturating_sub(1)))?;
            self.backend.append_lines(n)?;
            self.painted_bottom = self.painted_bottom.saturating_sub(n);
        }
        Ok(())
    }

    /// 从终端第 `y` 行开始清空 `n` 行——收缩的盒子在其正下方腾出的行（盒子是最底部的内容，因此它下方的行是空闲的）。
    fn clear_rows(&mut self, y: u16, n: u16) -> io::Result<()> {
        for row in y..y.saturating_add(n) {
            self.backend.set_cursor_position(Position::new(0, row))?;
            self.backend.clear_region(ClearType::CurrentLine)?;
        }
        Ok(())
    }

    /// 在终端第 `y` 行写入 `n` 行 `cells`，返回切片中未使用的尾部。单元格使用绝对终端坐标寻址。只排队——外层帧（[`draw`]/[`reflow`]/[`restore`]）负责刷新，因此提交和 live-region 重绘在一次写入中发出。
    ///
    /// [`draw`]: InlineViewport::draw
    /// [`reflow`]: InlineViewport::reflow
    /// [`restore`]: InlineViewport::restore
    fn draw_lines<'a>(&mut self, y: u16, n: u16, cells: &'a [Cell]) -> io::Result<&'a [Cell]> {
        let width = self.screen.width as usize;
        let (head, tail) = cells.split_at(width * n as usize);
        if n > 0 {
            self.draw_cells(visible_cells(head, width, Position::new(0, y)))?;
        }
        Ok(tail)
    }

    /// 一次性把 live-region `buffer`（其区域是当前 viewport）绘制到屏幕——区域很小，因此完整重绘成本低廉且无闪烁。
    fn blit(&mut self, buffer: &Buffer) -> io::Result<()> {
        let area = buffer.area;
        let width = area.width as usize;
        if width == 0 {
            return Ok(());
        }
        self.draw_cells(visible_cells(
            &buffer.content,
            width,
            Position::new(area.x, area.y),
        ))
    }
}

/// 渲染后 buffer 中真正应到达终端的单元格：每个 `width` 列行的单元格，位于其 `origin` 偏移坐标处，**减去被前面宽字形阴影遮挡的单元格**——即 `Buffer::set_stringn` 在 emoji/CJK 簇之后重置的空白延续单元格（一个字形的 `cell_width - 1` 个跟随者）。
///
/// 发出被阴影遮挡的单元格会在字形之后一列打印其 `" "`（终端的光标已经前进了字形的完整宽度），使该行其余部分每个宽字形向右偏移一列——这会让每个行尾的 `│` 错位，并把全宽表格行推到终端边缘之外，只要某个单元格包含 emoji，那里的换行就会“切断”网格（`docs/ui/table-streaming.md`）。跳过它们与 ratatui 自己的 `Buffer::diff` 一致，其 `Terminal::flush` 从不发出被阴影遮挡的单元格：backend 的位置检查随后会在间隙上发出绝对的 `MoveTo`，因此下一个字形无论终端实际把该簇画得多宽，都会落在其真实列上。宽度来自 ratatui 自己的 [`CellWidth`]——即 `set_stringn` 用来保留阴影的相同度量——因此保留和跳过绝不会不一致，并且阴影会被钳制在该行内，绝不会跨过行边界。
///
/// 一个有针对性的例外，移植自 `Buffer::diff` 的 VS16 变通方案：终端对 emoji **呈现序列**（`…\u{FE0F}`）的宽度意见不一，因此在把它画窄的终端上，被跳过的阴影可能会让过时的屏幕内容在字形旁边保持可见。对于带 VS16 的宽单元格，阴影单元格会*先*发出（擦除字形可能未覆盖的内容——backend 会绝对定位它们），然后才绘制字形本身，且字形最后绘制，以便在确实把它渲染为宽字形的终端上完整落地。
///
/// 由**所有三条**整单元格绘制路径共享——[`InlineViewport::draw_lines`]（scrollback 提交 + `reflow`）、[`InlineViewport::blit`]（live-region 重绘）和 [`InlineViewport::draw_overlay`]（alt-screen transcript、`/resume` picker 和 Ctrl+D context view）。漏掉其中任何一条，撕裂就会只在该视图中存活，因此 `smoke.sh` 的 Phase 41 现在会同时检查内联面板*和* Ctrl+O overlay。
/// 把 `lines` 的最后几行绘制到 `area`——拥有屏幕模式的跟随尾部会话窗口。这些行已经按宽度换行；`Paragraph` 原样绘制它们，并让剩余单元格保持空白。
fn paint_full_lines(lines: &[Line<'static>], area: Rect, buf: &mut Buffer) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let start = lines.len().saturating_sub(usize::from(area.height));
    if start == lines.len() {
        return;
    }
    Paragraph::new(lines[start..].to_vec()).render(area, buf);
    // 工具构建器放在其 span 上的卡片底色只覆盖文本；在这里的 buffer 上把它填充到整行（并绘制强调轨道），使工具详情读起来像卡片，而不是文字阴影。
    crate::ui::paint_card_backgrounds(&lines[start..], area, buf);
}

/// 给定 overlay 上次绘制到 alternate screen 上的帧（`prev`）和正在绘制的帧（`next`），一个 alternate-screen 帧需要写入什么。
///
/// 这是 alternate screen 对 live region diff 的答案（[`InlineViewport::paint_frame`]），它存在的理由相同，而且更迫切。过去 overlay 在**每一**帧都完整重绘，而回合在其下流式传输时，循环每秒最多调度 120 次这样的重绘（每个回复事件都会请求一次）。当鼠标选择内部的单元格被**写入**时（而不是其内容变化时），终端会丢弃进行中的选择——因此以那种频率重新发送相同的屏幕会让文本实际上无法选择：回合结束前，无法从 Ctrl+O / Ctrl+D 复制任何内容。Ctrl+D 是最明显的例子，其 `ContextSig` 忽略了流式长度，因此它重绘的页面每次都是字节完全相同的。
///
/// 因此有了 [`Unchanged`]，它在 [`InlineViewport::draw_overlay`] 触碰 backend 之前就将其短路：没有一个单元格，也没有同步更新或光标位置转义。当屏幕上没有可比较的帧时——没有记录（alternate screen 刚被 [`InlineViewport::enter_overlay`] 清除），或几何不再匹配（`Buffer::diff` 需要相同区域）——答案就是 [`Full`] 绘制。
///
/// 这是纯函数，因此该决定有单元测试，而周围的终端 I/O 仅由 smoke 覆盖。diff 来自 [`Buffer::diff`]，[`visible_cells`] 的宽字形和 VS16 处理也取自那里，因此部分重绘不会撕裂完整绘制能正确处理的表格。
/// 见 `docs/ui/overlay-repaint.md`。
///
/// [`Unchanged`]: OverlayPaint::Unchanged
/// [`Full`]: OverlayPaint::Full
fn overlay_paint<'a>(prev: Option<&Buffer>, next: &'a Buffer) -> OverlayPaint<'a> {
    match prev {
        Some(prev) if prev.area == next.area => {
            let updates = diff_buffers(prev, next);
            if updates.is_empty() {
                OverlayPaint::Unchanged
            } else {
                OverlayPaint::Diff(updates)
            }
        }
        _ => OverlayPaint::Full,
    }
}

/// [`overlay_paint`] 的裁决：overlay 帧中有多少内容会到达终端。
enum OverlayPaint<'a> {
    /// 与 alternate screen 上已有的帧相同——什么都不写，从而鼠标选择得以保留。
    Unchanged,
    /// 只有这些单元格与屏幕上的帧不同。
    Diff(Vec<(u16, u16, &'a Cell)>),
    /// 屏幕上没有可比较的帧——发出每个可见单元格（[`visible_cells`]）。
    Full,
}

/// 感知宽字形地对 `prev` -> `next` 进行 diff：
/// - 绝不发出 `next` 中宽字形的尾部阴影列（除非它携带 VS16 `\u{FE0F}`，某些终端会把它渲染为窄字形）。
/// - 每当 `prev` 中的宽字形被覆盖/擦除时，擦除它在 `prev` 中覆盖的每个尾部列，且该列在 `next` 中未被宽字形覆盖——`ratatui::Buffer::set_stringn` 会把阴影单元格重置为 `bg = Reset`，否则 `Buffer::diff` 会跳过它们，并在终端上留下过时的背景条（例如 `user_bg`）。
fn diff_buffers<'a>(prev: &Buffer, next: &'a Buffer) -> Vec<(u16, u16, &'a Cell)> {
    let area = next.area;
    let max_x = area.x + area.width;
    let mut updates = Vec::new();
    for y in area.y..area.y + area.height {
        let mut x = area.x;
        let mut prev_shadow_until = area.x;
        while x < max_x {
            let nc = &next[(x, y)];
            if matches!(nc.diff_option, CellDiffOption::Skip) {
                x += 1;
                continue;
            }
            let pc = &prev[(x, y)];
            let nw = nc.cell_width();
            let wide_next = nw > 1 && !nc.symbol().contains('\u{FE0F}');
            let step_end = if wide_next {
                (x + nw).min(max_x)
            } else {
                x + 1
            };
            let changed = nc != pc;
            if changed || x < prev_shadow_until {
                updates.push((x, y, nc));
            }
            for px in x..step_end {
                let pcell = &prev[(px, y)];
                let pw = pcell.cell_width();
                if pw > 1 && (px > x || changed) {
                    prev_shadow_until = prev_shadow_until.max((px + pw).min(max_x));
                }
            }
            x = step_end;
        }
    }
    updates
}

fn visible_cells(
    cells: &[Cell],
    width: usize,
    origin: Position,
) -> impl Iterator<Item = (u16, u16, &Cell)> {
    let width = width.max(1);
    let at = move |i: usize| {
        (
            origin.x + (i % width) as u16,
            origin.y + (i / width) as u16,
            &cells[i],
        )
    };
    let mut i = 0usize;
    let mut queued: VecDeque<usize> = VecDeque::new(); // 发出顺序，按索引
    std::iter::from_fn(move || {
        loop {
            if let Some(j) = queued.pop_front() {
                return Some(at(j));
            }
            if i >= cells.len() {
                return None;
            }
            let cell = &cells[i];
            // 被图形协议覆盖的单元格绝不能写入：转义已经绘制了那些列，在其上写一个空格会在图片中打出一个洞（`docs/ui/images.md`）。`Buffer::diff` 自己会遵守这一点，因此只有直接发送路径需要它。
            if matches!(cell.diff_option, CellDiffOption::Skip) {
                i += 1;
                continue;
            }
            let col = i % width;
            // 使用 `Cell::cell_width`，绝不要用 `cell.symbol().cell_width()`：图像单元格的 symbol 是整个转义序列，作为文本有数百字节宽，而屏幕上恰好只有一列，只有 `Cell` 实现会遵守说明这一点的 `ForcedWidth`。
            let shadow = (cell.cell_width() as usize)
                .saturating_sub(1)
                .min(width - 1 - col);
            if shadow > 0 && cell.symbol().contains('\u{FE0F}') {
                queued.extend(i + 1..=i + shadow); // 先擦除阴影……
            }
            queued.push_back(i); // ……然后才是字形本身（或单独的单元格）
            i += 1 + shadow;
        }
    })
}

/// 终端当前是否切换到 alternate screen（Ctrl+O overlay）。这是 panic hook 捕获的 `keyboard_enhanced` 标志的运行时对应物——但 overlay 状态在 hook 安装之后会变化，因此它存放在进程级原子变量中，而不是捕获的 bool。由 [`enter_overlay`] 设置，由 [`exit_overlay`] 清除；当它仍被设置时，panic hook 和 [`restore`] 会发出 `LeaveAlternateScreen`，这样从未到达 main 的 `exit_overlay` 调用的退出路径——overlay 打开时发生 panic，或循环错误 / stdin 关闭跳出事件循环——就不会把 shell 搁浅在 alt screen 中（scrollback 在 `reset` 之前不可见）。
///
/// [`enter_overlay`]: InlineViewport::enter_overlay
/// [`exit_overlay`]: InlineViewport::exit_overlay
/// [`restore`]: InlineViewport::restore
static OVERLAY_ACTIVE: AtomicBool = AtomicBool::new(false);

/// 链接一个 hook，在默认 panic 处理器运行前离开 raw mode 并显示光标，这样 panic 就不会让终端滞留在 raw mode 中。当 Ctrl+O overlay 打开时，它会先离开 alternate screen（[`OVERLAY_ACTIVE`]），还会关闭 bracketed paste，并且——当 `keyboard_enhanced` 为真（即 [`init`] 推送了标志）时——弹出键盘增强栈，这样 panic 就不会让 shell 停留在 alt screen、增强按键报告或粘贴括号模式中。
///
/// [`init`]: InlineViewport::init
fn install_panic_hook(keyboard_enhanced: bool) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // 先离开 alternate screen：下面的重置假定主屏幕（kitty 每个屏幕缓冲区保留独立的键盘增强栈，而 `init` 推送到主屏幕的那个栈上），并且 panic 消息本身必须落在用户能读到的地方。
        if OVERLAY_ACTIVE.swap(false, Ordering::SeqCst) {
            let _ = execute!(io::stdout(), DisableMouseCapture, LeaveAlternateScreen);
        }
        if keyboard_enhanced {
            let _ = execute!(io::stdout(), PopKeyboardEnhancementFlags);
        }
        let _ = execute!(io::stdout(), DisableBracketedPaste);
        let _ = disable_raw_mode();
        let _ = execute!(io::stdout(), Show);
        clear_pending_reprint();
        previous(info);
    }));
}

/// 环境逃生开关：在 kitty 协议行为异常的终端上，把此变量设为真值以保持键盘增强**关闭**（codex 的 `CODEX_TUI_DISABLE_KEYBOARD_ENHANCEMENT`）。见 `docs/input/shift-enter.md`。
const DISABLE_KEYBOARD_ENHANCEMENT_ENV: &str = "ZEROTH_DISABLE_KEYBOARD_ENHANCEMENT";

/// 当没有任何东西请求 viewport 时，一次运行采用的 viewport（`docs/ui/full-screen.md` *Default decision*）：拥有屏幕的模式。
///
/// Inline 仍完全支持——`--inline` 或 `ZEROTH_TUI=inline`——但它不再是不带参数的 `zeroth` 所打开的模式。
pub const DEFAULT_VIEWPORT: Viewport = Viewport::Full;

/// `ZEROTH_TUI` 请求什么（如果有的话；`docs/ui/full-screen.md`）。它是一个*值*选择器，不是真值门控：`full` 和 `inline` 的含义很明确，而**其他任何值都表示不作请求**——无法识别的值会落到默认值，而不是报错，因此拼写错误绝不会把用户困在他们不想要的模式中。
#[must_use]
pub fn viewport_requested() -> Option<Viewport> {
    viewport_value(std::env::var("ZEROTH_TUI").ok().as_deref())
}

/// [`viewport_requested`] 的纯函数部分，有单元测试。
#[must_use]
pub fn viewport_value(value: Option<&str>) -> Option<Viewport> {
    match value.map(str::trim) {
        Some(value) if value.eq_ignore_ascii_case("full") => Some(Viewport::Full),
        Some(value) if value.eq_ignore_ascii_case("inline") => Some(Viewport::Inline),
        _ => None,
    }
}

/// 一次运行可以采用的两种 viewport（`docs/ui/full-screen.md`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Viewport {
    /// 会话存在于终端自己的 scrollback 中。
    Inline,
    /// 应用拥有屏幕：默认模式、`--fullscreen`、`ZEROTH_TUI=full`。
    Full,
}

/// 启动读取在放弃前等待光标报告的时间——crossterm 自己的 `position()` 拥有的预算，本次读取取代了它。
const STARTUP_REPLY_TIMEOUT: Duration = Duration::from_secs(2);

/// 终端的输入侧，以 crossterm 找到它的方式找到：如果 stdin 是 tty 则用 stdin，否则用控制终端——即循环的 `EventStream` 随后要读取的描述符。
enum TtyInput {
    Stdin(io::Stdin),
    Device(std::fs::File),
}

impl TtyInput {
    fn open() -> io::Result<Self> {
        let stdin = io::stdin();
        if rustix::termios::isatty(&stdin) {
            Ok(Self::Stdin(stdin))
        } else {
            std::fs::File::options()
                .read(true)
                .write(true)
                .open("/dev/tty")
                .map(Self::Device)
        }
    }
}

impl AsFd for TtyInput {
    fn as_fd(&self) -> BorrowedFd<'_> {
        match self {
            Self::Stdin(stdin) => stdin.as_fd(),
            Self::Device(file) => file.as_fd(),
        }
    }
}

/// 在 raw mode 结束后清除行规程的瞬态 `PENDIN`。
///
/// crossterm 会精确恢复 [`enable_raw_mode`] 保存的 termios，但在 macOS 上，规范输入恢复时驱动程序会置起 `PENDIN`（“输入待重新打印”）——即使没有任何排队内容。`stty -g` 会把它报告为模式改变，这违背了启动失败时终端保持原样的承诺（`docs/cli/headless.md`）。该位只请求重新打印待处理输入，而正在退出的进程没有什么可丢失的；清除它是尽力而为，因此无法重新打开的终端绝不会把成功的恢复变成错误。
fn clear_pending_reprint() {
    let Ok(tty) = TtyInput::open() else { return };
    let Ok(mut termios) = rustix::termios::tcgetattr(&tty) else {
        return;
    };
    if termios
        .local_modes
        .contains(rustix::termios::LocalModes::PENDIN)
    {
        termios
            .local_modes
            .remove(rustix::termios::LocalModes::PENDIN);
        // macOS 会保持 PENDIN 置位，直到输入队列被处理：普通的 `tcsetattr` 会重新置起它。FIONREAD 会处理队列而不消耗一个字节，因此先请求计数（并忽略它），然后写回清除后的标志；TCSANOW 即使在此之后也会重新置起 PENDIN，TCSADRAIN 则不会。
        let _ = rustix::io::ioctl_fionread(&tty);
        let _ = rustix::termios::tcsetattr(&tty, OptionalActions::Drain, &termios);
    }
}

/// 发送启动查询并读取终端的回答——这是循环的 `EventStream` 存在之前唯一的一次 stdin 读取（不变量 1），在 raw mode 中。`graphics` 会在光标查询之前加入 kitty 图形查询和 `XTVERSION`（`term::query`）。
///
/// 它**一次读取一个字节**，因此会停在光标报告的最后一个字节：用户在此之后键入的任何内容仍未读取，`EventStream` 会用 crossterm 的完整解析器接收它。在此之前键入的内容位于回答的 `typed` 中，供循环重放。
fn startup_read(graphics: bool) -> io::Result<query::StartupReplies> {
    let tty = TtyInput::open()?;
    // raw mode 的读取会阻塞直到有字节到达（VMIN 1，VTIME 0）。改为给每次读取十分之一秒，这样在终端没有任何响应时也能检查截止时间——这是 POSIX 自己的读取超时，它在 macOS tty 上有效，而 `poll` 不行。`Now` 会在不丢弃已排队输入的情况下应用它，而这些输入就是 type-ahead。
    let raw = rustix::termios::tcgetattr(&tty)?;
    let mut timed = raw.clone();
    timed.special_codes[SpecialCodeIndex::VMIN] = 0;
    timed.special_codes[SpecialCodeIndex::VTIME] = 1;
    rustix::termios::tcsetattr(&tty, OptionalActions::Now, &timed)?;
    let replies = read_replies(&tty, graphics);
    // 无论读取结果如何，都恢复到 raw mode 自己的读取方式。
    let restored = rustix::termios::tcsetattr(&tty, OptionalActions::Now, &raw);
    let replies = replies?;
    restored?;
    Ok(replies)
}

/// [`startup_read`] 的写入和读取循环。
fn read_replies(tty: &TtyInput, graphics: bool) -> io::Result<query::StartupReplies> {
    let mut stdout = io::stdout();
    stdout.write_all(query::startup_query(graphics).as_bytes())?;
    stdout.flush()?;
    let deadline = Instant::now() + STARTUP_REPLY_TIMEOUT;
    let mut scanner = query::ReplyScanner::new();
    let mut byte = [0u8; 1];
    while Instant::now() < deadline {
        match rustix::io::read(tty, &mut byte[..]) {
            // `0` 表示十分之一秒内什么都没有（VTIME）。
            Ok(1) if scanner.push(byte[0]) => break,
            Ok(_) | Err(rustix::io::Errno::INTR) => {}
            Err(err) => return Err(err.into()),
        }
    }
    scanner.into_replies().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::TimedOut,
            "The cursor position could not be read within a normal duration",
        )
    })
}

/// 给定 [`DISABLE_KEYBOARD_ENHANCEMENT_ENV`] 的值，是否应让键盘增强保持**关闭**。真值（`1`/`true`/`yes`，不区分大小写，忽略首尾空白）会禁用它；其他任何值——包括未设置（`None`）——都会让它保持启用。这是纯函数，因此有单元测试，而周围的终端 I/O 仅由 smoke 覆盖。
fn keyboard_enhancement_disabled(value: Option<&str>) -> bool {
    matches!(
        value.map(|v| v.trim().to_ascii_lowercase()).as_deref(),
        Some("1" | "true" | "yes")
    )
}

#[cfg(test)]
mod tests;
