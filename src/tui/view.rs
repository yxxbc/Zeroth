//! 绘制：内联 live region、alternate screen 上的 overlay，以及从源重建会话的重绘。
//!
//! `ui` 的两个纯决策驱动这里的一切，而本模块只是它们的边界部分：
//!
//! - **区域有多高。** [`Session::live_region_height`] 询问与下一次绘制相同的问题，这就是为什么流式结束后的提交可以在刷新*之前*重新安置 viewport（不变量 3——否则盒子会从底部升起，并在其下方留下空白行）。
//! - **屏幕何时重建。** 完整重建（`InlineViewport::reflow`）会清除终端的 scrollback，并从历史重绘整个会话——每次 resize、`/clear` 和历史回退都会触发它。普通的 overlay 返回**不会**：overlay 覆盖屏幕期间提交的一切都待在 viewport 的待处理队列中，因此一次普通绘制就会把它们刷新到 live region 上方，终端自己的 scrollback 原样保留（[`Session::overlay_return_repaint`]）。只有在 overlay 下方发生的 resize 才会强制清除（模拟器在其下方重排了主屏幕，并且排队的行是按过时宽度渲染的）。
//!
//! 重绘绝不能丢失进行中的部分回复——它存在于流式 buffer 中，而不是 `history` 中——因此重建会在 reflow 之后立即通过正常的 `insert_before` 管道重新提交它（`docs/ui/flicker.md`）。它也不能为一张再也无法绘制的图片保留行：清除会随 scrollback 一起丢弃每张已编码的图片，因此每次重建都会先重新查找图片文件（[`recheck_pictures`]）。
//!
//! 时钟注入也住在这里（[`super::conversation::Conversation::update_status_times`]）：时间是不纯的，因此纯 `App`/`ui` 只会看到已经计算好的时长。

use std::io;

use ratatui::text::Line;
use zeroth_model::input::{KeyCode, KeyEvent, KeyModifiers};

use zeroth::app::{App, DebugPage, HistoryItem, Role, View, edits_composer};
use zeroth::images;
use zeroth::links;
use zeroth::paste;
use zeroth::ui;

use super::Session;

#[derive(Default)]
pub(crate) struct FullReading {
    top: Option<usize>,
    expanded: std::collections::HashSet<usize>,
    generation: u64,
}

/// 拥有屏幕的帧的**历史**行，与其上流式覆盖的回复分开缓存。
///
/// 这种拆分正是关键。过去用一个缓存以流式文本长度为键，每来一个 chunk 就重新渲染整个会话——在 1,000 回合的会话中测得 12.8 ms，占 60 fps 帧的 77%，而且是*每个 chunk*（`docs/ui/full-screen.md` *Performance*）。这里的一切都以“可能改变已完成行**是什么**”的内容为键，而进行中的回复每帧追加在其上：于是每个 chunk 的成本是 O(reply)，而不是 O(session)。
/// 跟随尾部时 `FullTail` 中保留的最大缓存行数，使长会话的内存占用保持有界（向上滚动时旧行会按需重建）。
const FULL_TAIL_MAX_LINES: usize = 4_000;

#[derive(Default)]
pub(crate) struct FullTail {
    /// 这些行所属的会话：主会话为 `None`，否则为正在查看的 agent id。
    agent: Option<String>,
    /// 会话的身份——其 generation 和长度——这样 `/clear`、回退或 `/resume` 会触发重建，而普通追加不会（流式回复在稳定之前不在 `history` 中）。
    generation: (u64, usize),
    /// 已渲染到 `lines` 中的已提交历史切片长度（用于增量追加）。
    committed_len: usize,
    /// 是否在 `FULL_TAIL_MAX_LINES` 上限下从顶部裁掉了较旧的行。
    trimmed_head: bool,
    /// 从会话头部裁掉了多少行：`lines` 的行号加上它就是内容行号。跟随尾部时
    /// 裁到上限，一旦滚动或展开把 `full_top` 变成 `Some`，重建就会恢复未裁剪的
    /// 完整尾部，滚动状态必须按这个差值换算（`docs/ui/redesign.md` §1.10）。
    trimmed: usize,
    width: u16,
    theme: zeroth::app::Theme,
    /// banner 和已完成项。pin 和命中图读取的每项偏移量就存放在旁边的 `full_prompts` 和 `full_items` 中，并在重建时写入。
    lines: Vec<ratatui::text::Line<'static>>,
}

/// 拥有屏幕模式从 `App` 加尺寸推导出的一切——帧缓存、滚动锚点、命中图、指针状态和展开集合——都放在一个值中，因此 `Session` 不是视图的所有者（`docs/architecture/core-host-split.md` Phase 1）。
///
/// 每个字段都能从 `App` + 终端尺寸重建；没有一个是产品所需内容的唯一副本。这就是让第二个会话以后能拥有自己视图的原因，也是 `a_fresh_view_rebuilds_the_same_frame` 测试所固定的内容。
#[derive(Default)]
pub(crate) struct ConversationView {
    /// 流式回复的增量渲染器（内联模式的提交和条带的廉价预览）。
    pub(crate) render: ui::StreamRender,
    /// 相同的东西，用于打开的 agent 会话视图自己的 transcript。
    pub(crate) agent_render: ui::StreamRender,
    /// Ctrl+O overlay 增量构建的 transcript。
    pub(crate) transcript: ui::TranscriptCache,
    /// Ctrl+D overlay 构建的上下文窗口。
    pub(crate) context: ui::ContextCache,
    /// live region 的按 surface 缓存：按键之间的 composer，以及其他区域在成为 surface 之后的内容（`ui::Scene`，`docs/research/tui-rendering.md`）。
    pub(crate) live_cache: ui::SurfaceCache,
    /// 拥有屏幕的帧的已完成历史行（[`FullTail`]）。
    pub(crate) full_tail: Option<FullTail>,
    /// 滚动锚点：显示在顶部的尾部行，或 `None` 表示跟随尾部。
    pub(crate) full_top: Option<usize>,
    /// `full_top` 是否在长流式回复期间于当前回合开始时自动锚定（相对于用户手动滚动）。
    pub(crate) full_auto_anchor: bool,
    /// 我们已经自动锚定过一次的回合的 `start` 行，这样在同一回合中向下滚到底部时不会再重新锚定它。
    pub(crate) full_paused_turn: Option<usize>,
    /// 视口不在底部期间到达了多少行（F10 的 `↓ N new`）。回到底部即清零。
    pub(crate) full_unseen: u64,
    /// 上一帧的尾部长度——行数的增量就是「新到的行」。
    pub(crate) full_seen_len: usize,
    pub(crate) full_tail_dirty: bool,
    pub(crate) full_tab_hits: ui::SessionBarHits,
    pub(crate) full_tab_press: Option<Option<String>>,
    pub(crate) full_reading: std::collections::HashMap<Option<String>, FullReading>,
    /// 已绘制尾部的长度和会话窗口高度。
    pub(crate) full_len: usize,
    pub(crate) full_conv_h: usize,
    /// 本帧的流式行，追加在 [`full_tail`](Self::full_tail) 之后。
    pub(crate) full_stream_lines: Vec<ratatui::text::Line<'static>>,
    /// 与上一帧绘制时完全相同的会话行。
    pub(crate) full_window: Vec<ratatui::text::Line<'static>>,
    pub(crate) full_hover: Option<(u16, u16)>,
    pub(crate) full_press: Option<(usize, u16)>,
    /// 左键按下落在输入框里：随后的拖动拉的是输入框自己的选区，不是对话
    /// 正文的（`docs/input/textarea.md`）。
    pub(crate) composer_press: bool,
    pub(crate) full_select: Option<((usize, u16), (usize, u16))>,
    pub(crate) full_bar_drag: Option<(u16, usize)>,
    pub(crate) full_start: usize,
    pub(crate) full_expanded: std::collections::HashSet<usize>,
    pub(crate) full_items: Vec<(usize, usize, usize)>,
    pub(crate) full_anchor: Option<(usize, usize)>,
    pub(crate) full_prompts: Vec<ui::UserPrompt>,
    /// 尾部里最后一条助手消息的首行：最终答复落在历史里之后，锚点就落在它
    /// 身上（`update_turn_top_anchor`）。
    pub(crate) full_answer_start: Option<usize>,
    pub(crate) full_sticky_rows: usize,
    pub(crate) full_pin_row: Option<usize>,
    pub(crate) full_pin_hover: bool,
    pub(crate) full_pin_press: bool,
    pub(crate) full_live_reasoning_expanded: bool,
    pub(crate) full_live_reasoning_range: Option<(usize, usize)>,
}

/// F10 的计数：视口不在底部（`anchored`）时，尾部相对上一帧增长多少行就记多少；
/// 回到底部清零。`seen_len` 记的是上一帧的尾部长度，即使不在底部也每帧更新——
/// 锚定期间的行数增量才是"新到的"，累加历史长度会把一次重建算成几百条新内容。
#[must_use]
fn unseen_after(anchored: bool, unseen: u64, seen_len: usize, tail_len: usize) -> (u64, usize) {
    if anchored {
        let grew = tail_len.saturating_sub(seen_len) as u64;
        (unseen.saturating_add(grew), tail_len)
    } else {
        (0, tail_len)
    }
}

impl ConversationView {
    /// 在**清除重建**（`reflow`）之前丢弃 surface 缓存：resize、`/clear`、回退或打开 overlay 下的 reflow 都会从历史重建屏幕，因此缓存的单元格不再被认为在屏幕上。普通的 overlay 返回有意**不会**走到这里——它通过普通绘制刷新队列并复用 surface（`docs/research/tui-rendering.md`，`docs/ui/overlay-repaint.md`）。
    fn purge_surface_caches(&mut self) {
        self.live_cache.clear();
    }
}

/// 空屏字标的显示条件：主会话、还没有任何回合。
///
/// 欢迎页是固定表面，图片分支在绘制作用域之外构建；它全是静态的，
/// 不为空屏排动画帧（`docs/ui/redesign.md`）。
fn welcome_visible(app: &App) -> bool {
    app.fullscreen()
        && app.viewed_agent().is_none()
        && app.conversation.history.is_empty()
        && app.streaming_text().is_none()
        && !app.turn_active()
}

/// 当缓存过时时，把拥有屏幕的帧的**历史**行重建到 `view` 中——这是 [`Session::full_tail_lines`] 的自由部分，接收 app、view 和宽度，使缓存可以在没有终端（以及以后没有 `Session`）的情况下被测试。它还会存储帧在行旁边读取的 pin/命中偏移量。
fn frame_history(app: &App, view: &mut ConversationView, width: u16) {
    let theme = ui::active_theme();
    let agent_id = app.viewed_agent().map(|run| run.id.as_str());
    let viewing_agent = agent_id.is_some();
    view.full_reading
        .retain(|id, _| id.as_deref().is_none_or(|id| app.agent(id).is_some()));
    let generation = if let Some(run) = app.viewed_agent() {
        (run.history.len() as u64, run.tool_queue.len())
    } else {
        (app.history_generation(), app.conversation.history.len())
    };
    // 旧尾部裁掉了多少行：只有同一会话（agent、generation、宽度、主题都相同）
    // 的行号才可直接换算；重建可能把裁剪过的尾部恢复成完整尾部，滚动状态要跟着平移。
    let previous_trimmed = view
        .full_tail
        .as_ref()
        .filter(|tail| {
            tail.agent.as_deref() == agent_id
                && tail.generation.0 == generation.0
                && tail.width == width
                && tail.theme == theme
        })
        .map(|tail| tail.trimmed);
    // 不同的会话拥有不同的滚动锚点和展开单元格。主历史被替换时只使主索引失效。
    if let Some(previous) = view
        .full_tail
        .as_ref()
        .map(|tail| (tail.agent.clone(), tail.generation, tail.width, tail.theme))
    {
        let (previous, g, _, _) = previous;
        let switched = previous.as_deref() != agent_id;
        if switched {
            view.full_reading.insert(
                previous.clone(),
                FullReading {
                    top: view.full_top.take(),
                    expanded: std::mem::take(&mut view.full_expanded),
                    generation: g.0,
                },
            );
            if let Some(saved) = view.full_reading.remove(&app.overlays.agent_view)
                && (viewing_agent || saved.generation == generation.0)
            {
                view.full_top = saved.top;
                view.full_expanded = saved.expanded;
            }
        } else if !viewing_agent && g.0 != generation.0 {
            view.full_top = None;
            view.full_expanded.clear();
        }
        if switched || (!viewing_agent && g.0 != generation.0) {
            view.full_hover = None;
            view.full_press = None;
            view.full_select = None;
            view.full_bar_drag = None;
            view.full_items.clear();
            view.full_anchor = None;
        }
    }
    let history_cached = view.full_tail.as_ref().is_some_and(|tail| {
        tail.agent.as_deref() == agent_id
            && tail.generation == generation
            && tail.width == width
            && tail.theme == theme
            && !view.full_tail_dirty
            && !(tail.trimmed_head && view.full_top.is_some())
    });
    if history_cached {
        return;
    }
    // welcome 是固定表面：在滚动作用域之外构建，图片才能落到终端上；
    // 它只在空会话出现，一旦有回合就会被普通 banner / 历史替代。
    let welcome = if welcome_visible(app) {
        Some(ui::welcome_lines(app, width))
    } else {
        None
    };
    // 全屏滚动帧只允许用户明确要求的 `show_image` 图片：完整的 conversation
    // 变体会过滤掉 `read` 图片（它们是文本事实行），welcome / Ctrl+O 的图片
    // 照旧在各自的作用域外放置。
    // 助手回复中单独的 URL 行会变成图标 + 链接行（`docs/ui/rich-links.md`）：纯重写，无抓取，无缓存。
    let row_line = |line: &Line<'static>| -> Option<Vec<Line<'static>>> {
        let text: String = line
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect();
        let trimmed = text.trim();
        // 助手项目符号会加在消息的第一行上；其上的链接仍然是单独的链接。
        let url = trimmed.strip_prefix("● ").unwrap_or(trimmed).trim();
        // 单独的**文件路径**——仅当它以 `/`、`~`、`./` 或 `../` 开头时才无歧义（`docs/ui/links.md` *File paths*）——会变成 devicon + 路径行。裸的 `word/word` 可能是未知主机，因此它沿用 URL 行的规则。
        let looks_like_path = ["/", "~/", "./", "../"]
            .iter()
            .any(|prefix| url.starts_with(prefix));
        if looks_like_path
            && let Some(rows) = ui::file_link_line_lines(url, width, app.path_display())
        {
            return Some(rows);
        }
        ui::link_line_lines(url, width)
    };
    let card_for = |item: &HistoryItem, line: &Line<'static>| match item {
        HistoryItem::Message(message) if message.role == Role::Assistant => row_line(line),
        _ => None,
    };
    let mut committed_len = 0usize;
    if app.viewed_agent().is_none() {
        let held = app.tool_group_range().map(|range| range.start);
        let history = ui::committed_history(&app.conversation.history, app.tool_queue(), held);
        committed_len = history.len();
        if let Some(existing) = view.full_tail.as_mut()
            && existing.agent.is_none()
            && existing.width == width
            && existing.theme == theme
            && !view.full_tail_dirty
            && !(existing.trimmed_head && view.full_top.is_some())
            && existing.generation.0 == generation.0
            && existing.committed_len > 0
            && existing.committed_len < history.len()
            && matches!(
                history.get(existing.committed_len - 1),
                Some(
                    HistoryItem::Message(_)
                        | HistoryItem::Summary(_)
                        | HistoryItem::AgentGroup(_)
                        | HistoryItem::AgentNotice(_)
                        | HistoryItem::Compaction(_)
                )
            )
            && !history[existing.committed_len..]
                .iter()
                .any(|item| matches!(item, HistoryItem::Summary(_)))
        {
            let base = existing.lines.len();
            let prev_len = existing.committed_len;
            let expanded = &view.full_expanded;
            let extra = ui::conversation_lines_carded_fullscreen(
                &history[prev_len..],
                width,
                app.path_display(),
                app.settings().verbose,
                |rel_idx| expanded.contains(&(prev_len + rel_idx)),
                card_for,
                |rel_idx, start, count| {
                    let abs_idx = prev_len + rel_idx;
                    match &history[abs_idx] {
                        HistoryItem::Message(message) => match message.role {
                            Role::User => {
                                // 新的一回合：上一回合的答复不再是读者该落下的位置。
                                view.full_answer_start = None;
                                view.full_prompts.push(ui::UserPrompt {
                                    start: base + start,
                                    end: base + start + count,
                                    text: std::sync::Arc::from(message.text.as_str()),
                                });
                            }
                            Role::Assistant => view.full_answer_start = Some(base + start),
                            _ => {}
                        },
                        // 答复之后又有工具/思考在跑：过程重新占屏，读者该跟着尾部
                        // 走，而不是钉在答复首行（见 `update_turn_top_anchor`）。
                        HistoryItem::Tool(_)
                        | HistoryItem::AgentGroup(_)
                        | HistoryItem::TaskCall(_)
                        | HistoryItem::Reasoning(_)
                        | HistoryItem::HookNote(_) => view.full_answer_start = None,
                        _ => {}
                    }
                    if ui::is_expandable(&history[abs_idx]) {
                        view.full_items.push((base + start, count, abs_idx));
                    }
                },
            );
            let trimmed_before = existing.trimmed;
            existing.lines.extend(extra);
            existing.generation = generation;
            existing.committed_len = history.len();
            let dropped = if view.full_top.is_none() {
                trim_full_tail_to_cap(
                    &mut existing.lines,
                    &mut view.full_prompts,
                    &mut view.full_items,
                )
            } else {
                0
            };
            if dropped > 0 {
                existing.trimmed_head = true;
            }
            existing.trimmed = trimmed_before.saturating_add(dropped);
            let trimmed_after = existing.trimmed;
            rebase_scroll_state(view, trimmed_before, trimmed_after);
            return;
        }
    }
    let mut answer: Option<usize> = None;
    let (mut lines, mut prompts, mut items, answer) = match app.viewed_agent() {
        Some(run) => {
            // agent 的会话视图每次调用保留一个单元格：其单元格以它自己运行所产生的记录为键（`docs/agents/agent-view-streaming.md`）。
            let history = ui::committed_history(&run.history, &run.tool_queue, None).to_vec();
            recheck_pictures(&history);
            let mut prompts = Vec::new();
            let mut items = Vec::new();
            let expanded = &view.full_expanded;
            let lines = ui::conversation_lines_carded_fullscreen(
                &history,
                width,
                app.path_display(),
                true,
                |index| expanded.contains(&index),
                card_for,
                |index, start, count| {
                    match &history[index] {
                        HistoryItem::Message(message) => match message.role {
                            Role::User => {
                                answer = None;
                                prompts.push(ui::UserPrompt {
                                    start,
                                    end: start + count,
                                    text: std::sync::Arc::from(message.text.as_str()),
                                });
                            }
                            Role::Assistant => answer = Some(start),
                            _ => {}
                        },
                        // 答复之后又起了工具：那一段过程在屏，锚点让给它。
                        HistoryItem::Tool(_)
                        | HistoryItem::AgentGroup(_)
                        | HistoryItem::TaskCall(_)
                        | HistoryItem::Reasoning(_)
                        | HistoryItem::HookNote(_) => answer = None,
                        _ => {}
                    }
                    if ui::is_expandable(&history[index]) {
                        items.push((start, count, index));
                    }
                },
            );
            (lines, prompts, items, answer)
        }
        None => {
            // 保持中的 read/search 组已经作为 live 单元格渲染（`conversation_live_lines`，由 `tailed_with_stream` 追加），因此已稳定的历史必须在它之前停止。内联重建正是这样做的；在这里直接使用 `&app.conversation.history` 会把同一组绘制两次——一次作为过去式行，一次作为运行中的单元格（`docs/ui/full-screen.md` *A held group is one cell*）。
            let held = app.tool_group_range().map(|range| range.start);
            let history = ui::committed_history(&app.conversation.history, app.tool_queue(), held);
            let mut prompts = Vec::new();
            let mut items = Vec::new();
            let expanded = &view.full_expanded;
            let lines = ui::conversation_lines_carded_fullscreen(
                history,
                width,
                app.path_display(),
                app.settings().verbose,
                |index| expanded.contains(&index),
                card_for,
                |index, start, count| {
                    match &history[index] {
                        HistoryItem::Message(message) => match message.role {
                            Role::User => {
                                answer = None;
                                prompts.push(ui::UserPrompt {
                                    start,
                                    end: start + count,
                                    text: std::sync::Arc::from(message.text.as_str()),
                                });
                            }
                            Role::Assistant => answer = Some(start),
                            _ => {}
                        },
                        // 答复之后又起了工具：那一段过程在屏，锚点让给它。
                        HistoryItem::Tool(_)
                        | HistoryItem::AgentGroup(_)
                        | HistoryItem::TaskCall(_)
                        | HistoryItem::Reasoning(_)
                        | HistoryItem::HookNote(_) => answer = None,
                        _ => {}
                    }
                    if ui::is_expandable(&history[index]) {
                        items.push((start, count, index));
                    }
                },
            );
            (lines, prompts, items, answer)
        }
    };
    // banner 是 inline 模式的品牌块。全屏模式里：空会话用上面在滚动作用域外
    // 构建的 welcome；其余情况用纯文本 banner。纯文本是因为整帧会在图片下面
    // 滚动重绘，图形 mascot 会在它待过的位置留下鬼影（`ui::header_lines_plain`）。
    let banner = if let Some(welcome) = welcome {
        welcome
    } else {
        ui::header_lines_plain(app, width)
    };
    // `banner_tail` 会把 banner 和一个空白行放到会话上方；用户消息和项的偏移量紧随其后。
    let offset = banner.len() + usize::from(!banner.is_empty());
    for prompt in &mut prompts {
        prompt.start += offset;
        prompt.end += offset;
    }
    for (start, _, _) in &mut items {
        *start += offset;
    }
    let answer = answer.map(|start| start + offset);
    lines = ui::banner_tail(banner, lines);
    let trimmed = if view.full_top.is_none() {
        let n = trim_full_tail_to_cap(&mut lines, &mut prompts, &mut items);
        if n > 0 {
            lines.shrink_to_fit();
        }
        n
    } else {
        0
    };
    view.full_prompts = prompts;
    view.full_items = items;
    view.full_answer_start = answer;
    view.full_tail_dirty = false;
    rebase_scroll_state(view, previous_trimmed.unwrap_or(0), trimmed);
    view.full_tail = Some(FullTail {
        agent: app.overlays.agent_view.clone(),
        generation,
        committed_len,
        trimmed_head: trimmed > 0,
        trimmed,
        width,
        theme,
        lines,
    });
}

/// 回合进行中时 live 状态多久重新布置下一次动画帧：驱动动词的 shimmer 扫动，并在无事件的暂停期间保持计时器前进。
pub(crate) const STATUS_FRAME_INTERVAL: std::time::Duration = std::time::Duration::from_millis(80);

/// How often the automation row redraws while a wakeup is armed
/// (`docs/ui/schedule.md`). The countdown is in whole seconds; waking twice a
/// second keeps the step visually on time without a per-frame cost. Only armed
/// sessions pay it — an idle session with no timer still sleeps.
pub(crate) const SCHEDULE_FRAME_INTERVAL: std::time::Duration =
    std::time::Duration::from_millis(500);

/// 清除重建（`/clear`、resize、历史回退）重新渲染到 scrollback 的行数上限。清除会丢弃终端自己的 scrollback，因此整个会话都从历史重建——这里设上限，使病态长的会话不会让一次 resize 变成无界写入。以相同方式限制其 resize reflow（每终端 1k–10k 行）；对于任何真实会话，10k 实际上就是“全部”。
pub(crate) const RESIZE_REFLOW_MAX_ROWS: usize = 10_000;

impl Session<'_> {
    /// 当前状态和屏幕尺寸下 live region 的高度——正是下一次 [`Session::draw_conversation`] 将使用的值。共享它，以便流式结束后的提交在刷新最后几行之前预留相同的空闲高度（见 `InlineViewport::set_view_height`）。
    pub(crate) fn live_region_height(&self) -> u16 {
        live_region_height(&self.conversation.app, self.screen.screen())
    }

    /// 为刚处理的按键调度重绘。落在 `PasteBurst` 中的普通键入字符会请求一个稍后一拍启动的*宽松*帧，而不是立即帧；**首先咨询突发检测器**，因此粘贴的字符绝不会走紧急路径而使 pty 饱和。随后编辑 composer 的按键会获得紧急帧——它使用自己的 2 ms 下限，并把已排队的动画帧提前，这样流式回复无法把一次按键压住整整一个 8.33 ms 拍。其他每个按键（导航、快捷键、一次运行的起始字符）都保持 120 fps 下限，以合并重绘（`docs/architecture/input-latency.md`，`zeroth::paste`）。
    pub(crate) fn schedule_for_key(&mut self, key: &KeyEvent) {
        let plain_char =
            matches!(key.code, KeyCode::Char(_)) && !key.modifiers.contains(KeyModifiers::CONTROL);
        if !plain_char {
            self.burst.reset(); // 导航/提交键会结束任何突发
        }
        if plain_char && self.burst.note_char(std::time::Instant::now()) {
            self.frame.schedule_frame_in(paste::BURST_CHAR_INTERVAL);
        } else if edits_composer(key) {
            self.frame.schedule_frame_urgent();
        } else {
            self.frame.schedule_frame();
        }
    }

    /// 当前状态下必须**流入** scrollback 的 framed-view 行——例如屏幕高的 `/hooks` 页面顶部——或者没有任何内容流入时为 `None`（`ui::view_flow`，`docs/ui/view-flow.md`）。像每次清除重建写入一样设有上限。
    pub(crate) fn current_view_flow(&self) -> Option<ui::ViewFlow> {
        let screen = self.screen.screen();
        ui::view_flow(
            &self.conversation.app,
            screen.width,
            screen.height,
            RESIZE_REFLOW_MAX_ROWS,
        )
    }

    /// 已提交到 scrollback 的 flow 是否不再匹配当前状态——页面导航了、搜索范围缩小了、菜单关闭了、modal 覆盖了它——因此本次绘制 tick 必须执行清除重建，而不是原地绘制：重建会重新建立当前 flow，或者清除它并返回 composer（`docs/ui/view-flow.md`）。当没有打开 framed view 且没有内容流入时（两侧都是 `None`）成本很低。
    pub(crate) fn view_flow_stale(&self) -> bool {
        let screen = self.screen.screen();
        ui::view_flow_signature(
            &self.conversation.app,
            screen.width,
            screen.height,
            RESIZE_REFLOW_MAX_ROWS,
        ) != self.flowed_view
    }

    /// 本次绘制 tick 是否必须清除重建会话，而不是原地绘制 live region——这是纯 `ui::modal_needs_rebuild` 背后的边界读取：刚关闭的提示所记录的单项移动，或仍打开的提示即将比它紧贴绘制时的屏幕底部更短地落脚（批量操作中高度不同的连续提示——见绘制 tick 的重建分支和 `docs/state/permissions.md`）。
    pub(crate) fn modal_rebuild_due(&self) -> bool {
        ui::modal_needs_rebuild(
            ui::region_is_modal(&self.conversation.app),
            self.screen.modal_scrolled(),
            self.screen.painted_bottom(),
            self.screen.view_top(),
            self.screen.pending_rows(),
            self.live_region_height(),
            self.screen.screen().height,
        )
    }

    /// 条带的流式预览：**scrollback 尚未持有的行**——渲染中未提交的尾部，即已稳定散文的回复最后一行、一条被扣留源行的每个换行行、整张正在成形的表格——行数绝不少于前一个 token 时的数量减去此后提交的数量，并用空白填充以让盒子保持静止，`docs/ui/slow-stream.md`（上限为 `ui::stream_preview_max_rows`，使高尾部在小屏幕上仍跟随尾部）——由 `ui::StreamRender::preview` 廉价计算；空闲时或工具运行期间为 `None`（工具自己的头部会代替预览）。
    /// 在每次会话视图绘制之前调用，使状态动画永远不必付出重新渲染整个回复的代价，并把**行数注入 `App`**（`App::set_stream_preview_rows`），这样 `ui::preview_rows`——以及随之而来的 [`Session::live_region_height`]、条带布局和光标位置——会精确预留条带所绘制的行。见 `docs/ui/markdown.md`、`docs/ui/table-streaming.md`。
    ///
    /// **是谁的回复**是视图的问题，而不是循环的问题：打开 agent 会话视图时，屏幕显示该 agent 的会话，因此前沿来自它的 buffer，经由 `agent_render`——正是 `Session::commit_agent_view_event` 提交时使用的那个渲染，这也使 `committed ++ preview` 在那里同样是回复。改为预览主 buffer（或者像以前那样完全不预览）会让子 agent 正在成形的表格在屏幕上无处可寻：被提交扣留，条带中只显示一行（`docs/agents/agent-view-streaming.md`）。
    fn stream_preview_lines(&mut self) -> Option<Vec<Line<'static>>> {
        let screen = self.screen.screen();
        let max_rows =
            ui::stream_preview_max_rows(&self.conversation.app, screen.width, screen.height);
        let preview = match self.conversation.app.viewed_agent() {
            Some(run) => run
                .streaming
                .clone()
                .filter(|text| !text.is_empty() && run.tool_queue.is_empty())
                .map(|text| {
                    self.view
                        .agent_render
                        .preview(&text, screen.width, max_rows)
                }),
            None => match self.conversation.app.streaming_text() {
                Some(text)
                    if !text.is_empty() && self.conversation.app.current_tool().is_none() =>
                {
                    Some(self.view.render.preview(text, screen.width, max_rows))
                }
                _ => None,
            },
        };
        self.conversation.app.set_stream_preview_rows(
            preview
                .as_ref()
                .map_or(1, |p| u16::try_from(p.len()).unwrap_or(u16::MAX)),
        );
        preview
    }

    /// 以当前增长后的高度渲染 live region 并放置光标。即使回复正在流式传输，composer 也保留其光标；只有 overlay 会隐藏它（`enter_overlay`）。
    ///
    /// 权限提示不需要自己的分支：其高度是 `ui::permission_height`，`render_live` 会在 composer 的位置绘制它，因此区域就像任何其他视图一样增长到提示——它上方的聊天内容滚入真正的 scrollback（`InlineViewport` 会为关闭时的清除重建记录这次单向移动；`docs/state/permissions.md`）。
    pub(crate) fn draw_conversation(&mut self) -> io::Result<()> {
        // 每帧廉价地计算一次条带预览（O(一行)；正在成形的表格只重新渲染自己的块），使状态动画永远不必重新渲染整个回复——并注入其行数，以便布局预留它。见 `docs/ui/markdown.md`、`docs/ui/table-streaming.md`。
        //
        // 拥有屏幕的模式已经把流式回复作为会话的一部分绘制（`full_tail_lines`），因此其条带不预览任何内容：空预览加零行预算，而不是 `None` 回退（后者会再次渲染最后一行）。
        let full = self.screen.is_full();
        let preview = if full {
            self.conversation.app.set_stream_preview_rows(0);
            Some(Vec::new())
        } else {
            self.stream_preview_lines()
        };
        let height = self.live_region_height();
        // 拥有屏幕的模式把会话和 live region 绘制到一帧中（`docs/ui/full-screen.md`）；内联模式保留其底部锚定区域和 scrollback 提交。
        if full {
            let tail_len = self.prepare_full_tail();
            let screen = self.screen.screen();
            let live_h = usize::from(height.min(screen.height));
            let conv_area = usize::from(screen.height).saturating_sub(live_h);
            let streaming = self
                .conversation
                .app
                .streaming_text()
                .is_some_and(|t| !t.is_empty());
            let stream_len = self.view.full_stream_lines.len();
            Self::update_turn_top_anchor(
                &mut self.view,
                tail_len,
                conv_area,
                streaming,
                stream_len,
            );
            // F10 的计数（`docs/ui/redesign.md` §1.8）：不在底部时，尾部每长一行就是
            // 一条「新到的」；回到底部就清零，与提示条同时消失。
            let (unseen, seen_len) = unseen_after(
                self.view.full_top.is_some(),
                self.view.full_unseen,
                self.view.full_seen_len,
                tail_len,
            );
            self.view.full_unseen = unseen;
            self.view.full_seen_len = seen_len;
            // 点击展开后的重建会把被切换项的第一行固定到它原先占据的屏幕行，使单元格不会在指针下方跳动（`docs/ui/full-screen.md`）。
            if let Some((line, screen_row)) = self.view.full_anchor.take() {
                self.view.full_top =
                    Self::expanded_anchor_top(line, screen_row, tail_len, conv_area);
            }
            let window_start = |content_h: usize| {
                let max_top = tail_len.saturating_sub(content_h);
                self.view.full_top.map_or(max_top, |top| top.min(max_top))
            };
            let mut content_h = conv_area;
            let mut start = window_start(content_h);
            // 当整个消息都已滚走时，窗口顶部所在的回合会被固定在一个保留行上，使问题与它的答案保持在一起（`docs/ui/conversation-tool-details-and-pin.md`）。固定条带属于会话：它跨越行宽，而不是屏幕宽——侧栏和滚动条都在它之外。
            let width = usize::from(self.full_text_width());
            let mut pin = pinned_row(
                &self.view.full_prompts,
                start,
                width,
                self.view.full_pin_hover,
            );
            if pin.is_some() && content_h > 1 {
                content_h -= 1;
                start = window_start(content_h);
                pin = pinned_row(
                    &self.view.full_prompts,
                    start,
                    width,
                    self.view.full_pin_hover,
                );
            } else if content_h <= 1 {
                pin = None;
            }
            // 滚动条：会话每一行对应一个单元格，在这里准备，使 `term` 保持为绘制器（`docs/ui/full-screen.md`）。
            let bar = ui::scrollbar_rows(
                tail_len,
                content_h,
                start,
                u16::try_from(content_h).unwrap_or(u16::MAX),
            )
            .unwrap_or_default();
            let end = (start + content_h).min(tail_len);
            let history = self
                .view
                .full_tail
                .as_ref()
                .map(|tail| tail.lines.as_slice())
                .unwrap_or(&[]);
            let mut window =
                slice_full_tail_window(history, &self.view.full_stream_lines, start, end);
            self.view.full_start = start;
            self.apply_hover(&mut window);
            self.apply_selection(&mut window);
            self.view.full_len = tail_len;
            self.view.full_conv_h = content_h;
            self.view.full_sticky_rows = usize::from(pin.is_some());
            self.view.full_pin_row = pin.as_ref().map(|pin| pin.start);
            if pin.is_none() {
                // 消失的条带会带走它的悬停状态：指针现在位于会话行上。
                self.view.full_pin_hover = false;
            }
            // 命中图是用户能看到的内容窗口——即 viewport 在固定行下方绘制的相同行（`full_window`）。
            self.view.full_window = window.clone();
            let mut painted = Vec::with_capacity(window.len() + self.view.full_sticky_rows);
            if let Some(pin) = pin {
                painted.push(pin.line);
            }
            painted.extend(window);
            let app = &self.conversation.app;
            let mut hits = ui::SessionBarHits::default();
            self.screen.draw_frame(
                &painted,
                height,
                &bar,
                |area, buf| {
                    hits = ui::render_workspace_live_cached(
                        area,
                        buf,
                        app,
                        preview.as_deref(),
                        &mut self.view.live_cache,
                    );
                },
                app,
                zeroth::term::FramePaint {
                    jump: self.view.full_top.is_some(),
                    unseen: self.view.full_unseen,
                },
            )?;
            self.view.full_tab_hits = hits;
            return Ok(());
        }
        let app = &self.conversation.app;
        // `term` 通过 `ui::cursor_position` 从最终（以内容为锚）的 viewport 放置光标，该函数精确镜像 render_live 的布局。
        self.screen.draw_region(
            height,
            |area, buf| {
                ui::render_workspace_live_cached(
                    area,
                    buf,
                    app,
                    preview.as_deref(),
                    &mut self.view.live_cache,
                );
            },
            app,
        )
    }

    /// purge rebuild 时重建 startup banner：inline 模式用带图形的 mascot
    /// （它的行只提交进终端 scrollback 一次，放置图片是安全的）；全屏模式
    /// 用纯文本徽章，因为整帧会在图片下面滚动并重绘，留下鬼影
    /// （`ui::header_lines_plain`）。
    fn banner_lines(&self, width: u16) -> Vec<Line<'static>> {
        let app = &self.conversation.app;
        if self.screen.is_full() {
            if welcome_visible(app) {
                // /clear、resize 这类 purge rebuild 也要把空屏字标重新长回来。
                ui::welcome_lines(app, width)
            } else {
                ui::header_lines_plain(app, width)
            }
        } else {
            ui::header_lines(app, width)
        }
    }

    /// 拥有屏幕的会话可以绘制到的列：屏幕减去滚动条列，用满宽度。
    fn full_text_width(&self) -> u16 {
        self.screen
            .screen()
            .width
            .saturating_sub(ui::SCROLLBAR_COLUMNS)
            .max(1)
    }

    /// 点击展开或折叠某项后会话窗口顶部的位置：该项的第一行被放回它原先占据的屏幕行（`item_start - screen_row`），然后钳制到尾部的最后一页，并——这是高单元格需要的一部分——钳制到 `item_start` 本身，因此窗口绝不会从被点击项的**下方**开始，把它自己的头部滚出顶部。`None` 表示“跟随尾部”（该项已在底部页面可见，或整个尾部都能容纳）。
    ///
    /// 这是纯函数，因此三种情况无需终端即可进行单元测试（`docs/ui/conversation-tool-details-and-pin.md`）。
    fn expanded_anchor_top(
        item_start: usize,
        screen_row: usize,
        tail_len: usize,
        conv_area: usize,
    ) -> Option<usize> {
        let max_top = tail_len.saturating_sub(conv_area);
        let top = item_start
            .saturating_sub(screen_row)
            .min(max_top)
            .min(item_start);
        (top < max_top).then_some(top)
    }

    /// 当长流式回复增长超过一个 viewport 后，把它自动锚定到**最终答复的首行**，
    /// 使读者从第一个字开始读，其余内容在下方流式传输。
    ///
    /// 锚的是答复而不是回合开头（`prompt.end`）：一个用了十个工具的回合里，
    /// 回合开头是用户提问，答复还在十张工具卡下面——把第一行留在屏顶，等于让
    /// 人先读一遍过程。位置每帧重算，正在流式时是本帧流式段的起点，答复已落地
    /// 时是它在尾部里的行（`full_answer_start`）。
    ///
    /// `full_top` 的最后一道钳位在 `window_start`：当答复短到一个屏幕放得下，
    /// `answer_start` 落在 `max_top` 之下，视图直接回到底部，不留在上方留白。
    fn update_turn_top_anchor(
        view: &mut ConversationView,
        tail_len: usize,
        conv_area: usize,
        streaming: bool,
        stream_len: usize,
    ) {
        let last_prompt = view.full_prompts.last();
        let prompt_start = last_prompt.map(|p| p.start);
        if view.full_auto_anchor && prompt_start != view.full_paused_turn {
            view.full_top = None;
            view.full_auto_anchor = false;
        }
        // 本帧读者该落在的位置：本回合的答复——正在流式时是流式段起点，
        // 已落地时是那条助手消息。没有答复（只有工具在跑）就不锚。
        let answer_start = streaming
            .then(|| tail_len.saturating_sub(stream_len))
            .or(view.full_answer_start);
        // 锚点按**内容位置**记（`docs/ui/redesign.md` §1.8）：每帧重算，而不是
        // 记住上次的行号——中间插进工具卡、旁白或折叠摘要时，行号会变，内容
        // 位置不会。
        if view.full_auto_anchor && prompt_start == view.full_paused_turn {
            // 答复之外还有事在发生时不再锚定：工具、思考、旁白都该被看到，
            // 读者要跟着尾部走。否则一个长的答复之后，模型继续调工具，视图
            // 却钉在答复首行，新内容全在视口下方——从别的标签页切回来的人
            // 只会看到停在原处的旧画面（用户报告）。
            match answer_start {
                Some(at) => view.full_top = Some(at.min(tail_len)),
                None => {
                    // 过程重新占屏：回到跟随，并清掉「本回合已暂停过」的记号，
                    // 好让同一回合里下一段长答复仍能从首字读起。用户自己滚走
                    // 造成的暂停不受影响（那条路径不经过这里）。
                    view.full_top = None;
                    view.full_auto_anchor = false;
                    view.full_paused_turn = None;
                }
            }
        }
        if view.full_top.is_none()
            && let Some(answer_start) = answer_start
            && let Some(prompt) = last_prompt
            && view.full_paused_turn != Some(prompt.start)
        {
            let reply_start = answer_start.min(tail_len);
            if tail_len.saturating_sub(conv_area) > reply_start {
                view.full_top = Some(reply_start);
                view.full_auto_anchor = true;
                view.full_paused_turn = Some(prompt.start);
            }
        }
    }

    /// 若缓存的历史行已过时则重建，并刷新进行中的流式尾部，返回总行数而不克隆历史。
    fn prepare_full_tail(&mut self) -> usize {
        let width = self.full_text_width();
        frame_history(&self.conversation.app, &mut self.view, width);
        self.update_full_stream_lines(width);
        let history_len = self
            .view
            .full_tail
            .as_ref()
            .map_or(0, |tail| tail.lines.len());
        history_len + self.view.full_stream_lines.len()
    }

    /// 仅把**进行中的回复**和任何已流入页面渲染到 `self.view.full_stream_lines`，使可见窗口可以直接从 `full_tail.lines` + `full_stream_lines` 切片，而不必每帧克隆整个会话历史。
    fn update_full_stream_lines(&mut self, width: u16) {
        let streaming = self
            .conversation
            .app
            .viewed_agent()
            .and_then(|run| run.streaming.as_deref().filter(|text| !text.is_empty()))
            .map(str::to_string);
        let streaming = match streaming {
            Some(text) => Some(text),
            None => {
                if self.conversation.app.viewed_agent().is_none() {
                    self.conversation
                        .app
                        .streaming_text()
                        .filter(|text| !text.is_empty())
                        .map(str::to_string)
                } else {
                    None
                }
            }
        };
        let mut stream = Vec::new();
        if let Some(text) = streaming {
            stream.extend(if self.conversation.app.viewed_agent().is_some() {
                self.view.agent_render.committed_rows(&text, width)
            } else {
                ui::message_lines_with_paths(
                    Role::Assistant,
                    &text,
                    width,
                    Some(self.conversation.app.path_display()),
                )
            });
        }
        let history_len = self
            .view
            .full_tail
            .as_ref()
            .map_or(0, |tail| tail.lines.len());
        if self.conversation.app.reasoning().is_none()
            || self.conversation.app.viewed_agent().is_some()
        {
            self.view.full_live_reasoning_expanded = false;
            self.view.full_live_reasoning_range = None;
        }
        let live_start = history_len + stream.len();
        let live = ui::conversation_live_lines_with_reasoning_expanded(
            &self.conversation.app,
            width,
            self.view.full_live_reasoning_expanded,
        );
        let live_reasoning_active = self.conversation.app.reasoning().is_some()
            && self.conversation.app.viewed_agent().is_none()
            && self.conversation.app.agent_group().is_none()
            && self.conversation.app.tool_queue().is_empty()
            && self
                .conversation
                .app
                .tool_drafts()
                .previews()
                .next()
                .is_none()
            && live
                .first()
                .is_some_and(|line| line.spans.iter().any(|s| s.content.contains("Thinking…")));
        self.view.full_live_reasoning_range = if live_reasoning_active && !live.is_empty() {
            Some((live_start, live.len()))
        } else {
            None
        };
        stream.extend(live);
        let flow = self.current_view_flow();
        self.flowed_view = flow.as_ref().map(|flow| flow.signature);
        if let Some(flow) = flow {
            stream.extend(flow.lines);
        }
        self.view.full_stream_lines = stream;
    }

    /// 给指针下的链接连续段加下划线：即悬停行中携带相同驻留 URL id 的链接 span。支持 OSC 8 的终端会自己进行悬停下划线；在拥有屏幕的模式中，应用绘制悬停效果，因为指针归我们所有（`docs/ui/full-screen.md`）。
    fn apply_hover(&self, lines: &mut [Line<'static>]) {
        let Some((col, row)) = self.view.full_hover else {
            return;
        };
        let Some(line) = lines.get_mut(usize::from(row)) else {
            return;
        };
        let Some(id) = carrier_at(line, col) else {
            return;
        };
        for span in &mut line.spans {
            if span.style.underline_color.and_then(links::carrier_id) == Some(id) {
                span.style = span
                    .style
                    .add_modifier(ratatui::style::Modifier::UNDERLINED);
            }
        }
    }

    /// 逐行反转拖拽选择覆盖的单元格——这是拥有屏幕模式自己的选择，因为鼠标捕获接管了终端的（`docs/ui/full-screen.md`）。
    fn apply_selection(&self, lines: &mut [Line<'static>]) {
        let Some((a, b)) = self.view.full_select else {
            return;
        };
        let (start, end) = if a <= b { (a, b) } else { (b, a) };
        for (offset, line) in lines.iter_mut().enumerate() {
            let row = self.view.full_start + offset;
            if row < start.0 || row > end.0 {
                continue;
            }
            let from = if row == start.0 { start.1 } else { 0 };
            let to = if row == end.0 {
                end.1.saturating_add(1)
            } else {
                u16::MAX
            };
            // 与复制将取走的单元格完全一致：`ui::highlight` 会在选择边缘拆分 span 并反转整个 grapheme，与 `ui::slice` 复制所用的测试相同（`docs/ui/full-screen.md` *Selection semantics*）。
            *line = ui::highlight(line, from, to);
        }
    }

    /// 选中的文本，来自选择锚点所索引的**尾部**——用换行连接，裁剪末尾空白，包含 gutter（内联视图的装饰规则稍后处理）。没有选择或选择只覆盖空白时为 `None`。
    pub(crate) fn full_selected_text(&self) -> Option<String> {
        let ((a_line, a_col), (b_line, b_col)) = self.view.full_select?;
        let (start, end) = if (a_line, a_col) <= (b_line, b_col) {
            ((a_line, a_col), (b_line, b_col))
        } else {
            ((b_line, b_col), (a_line, a_col))
        };
        // 尾部有两半：缓存的历史行，然后是本帧的流式行。选择索引整个内容，因此按顺序遍历两者——不需要复制历史就能补全它。
        let history = self.view.full_tail.as_ref()?.lines.iter();
        ui::selection::text(
            history.chain(self.view.full_stream_lines.iter()),
            start,
            end,
        )
    }

    /// 渲染全屏工具输出 overlay。先把滚动钳制到当前屏幕（使最后一行能到达底部但不会滚过它），然后把视图绘制到 alternate screen。
    pub(crate) fn draw_tool_view(&mut self) -> io::Result<()> {
        let screen = self.screen.screen();
        // agent 会话视图的 Ctrl+O 显示*正在查看的 agent* 的 transcript——一次全新的、有界的构建（docs/agents/agent-tool.md）；下面的主缓存不会被触碰，因此普通打开仍然保持热缓存。
        if let Some(lines) = ui::agent_transcript_lines(&self.conversation.app, screen.width) {
            let max = ui::tool_view_max_scroll_for(lines.len(), screen.height);
            self.conversation.app.settle_tool_scroll(max);
            let app = &self.conversation.app;
            return self
                .screen
                .draw_overlay(|area, buf| ui::render_tool_view(area, buf, app, &lines));
        }
        // 回退预览的打开/步进请求滚动到其高亮消息（docs/input/backtrack.md）：在正常钳制之前应用一次纯决策——它是消费式的，因此绝不会与用户自己的滚动相冲突。
        if self.conversation.app.take_backtrack_scroll() {
            let selection = self
                .view
                .transcript
                .selection(&self.conversation.app, screen.width);
            if let Some(scroll) = ui::backtrack_scroll_for(
                selection,
                self.conversation.app.pager.tool_scroll,
                screen.height,
            ) {
                self.conversation.app.apply_backtrack_scroll(scroll);
            }
        }
        // 在这里最多构建一次 transcript（当用户只是滚动时，缓存甚至会跳过构建）：同一批缓存行同时供钳制和渲染使用，因此一次滚动按键不再重新高亮整个历史（两次）。
        let max = ui::tool_view_max_scroll_for(
            self.view
                .transcript
                .line_count(&self.conversation.app, screen.width),
            screen.height,
        );
        self.conversation.app.settle_tool_scroll(max);
        let app = &self.conversation.app;
        let transcript = &mut self.view.transcript;
        self.screen
            .draw_overlay(|area, buf| transcript.render(area, buf, app))
    }

    /// 把全屏 `/resume` 会话选择器渲染到 alternate screen（transcript overlay 的孪生体）。见 `docs/state/resume.md`。
    pub(crate) fn draw_resume_picker(&mut self) -> io::Result<()> {
        let app = &self.conversation.app;
        self.screen
            .draw_overlay(|area, buf| ui::render_resume_picker(area, buf, app))
    }

    /// 把 Ctrl+D 上下文调试视图渲染到 alternate screen——transcript pager 的原始上下文姊妹视图：解析待处理的 ←/→ 步进，并针对当前屏幕确定滚动位置，然后绘制。页面来自循环拥有的 [`ui::ContextCache`]——回合运行期间该视图每个动画帧都会重绘，而每帧重建 O(conversation) 的推导会在大上下文上饿死滚动按键（“Ctrl+D 卡死”bug）——因此钳制、步进和渲染共享一次构建。见 `docs/architecture/context.md`。
    pub(crate) fn draw_context_view(&mut self) -> io::Result<()> {
        // Tab 的另一页是相同外壳下的不同主体，它从 backend 全新构建，而不是从缓存提供（`docs/state/permissions.md`）。
        if self.conversation.app.pager.debug_page == DebugPage::Classifier {
            return self.draw_classifier_page();
        }
        let screen = self.screen.screen();
        let body = self.view.context.body(&self.conversation.app, screen.width);
        let max = ui::tool_view_max_scroll_for(body.lines.len(), screen.height);
        // ←/→ 按键会在确定滚动之前针对已构建的页面（其宽度、其换行）生效。
        self.conversation.app.resolve_debug_jump(&body.headers, max);
        self.conversation.app.settle_debug_scroll(max);
        let app = &self.conversation.app;
        self.screen
            .draw_overlay(|area, buf| ui::render_context_view(area, buf, app, body))
    }

    /// 把 Ctrl+D 视图的**classifier 页面**（Tab）渲染到 alternate screen——相同外壳，不同主体（`docs/state/permissions.md`）。
    ///
    /// 该块每次绘制都从 **backend** 拉取，而不是缓存：它随回合运行而增长（每次工具调用追加一行），并随会话推进滚动其窗口，因此保持打开的页面必须在日志落地时显示它。构造上很廉价——上下文被限制为 `CONTEXT_MAX_REQUESTS` + `CONTEXT_MAX_ACTIONS` 条短行，这就是它不需要 `ContextCache` 姊妹缓存的原因。
    fn draw_classifier_page(&mut self) -> io::Result<()> {
        // 谁的审查日志？打开的 agent 会话视图调试的是**正在查看的 agent** 的运行，因此其 classifier 页面必须显示该 agent 自己的上下文——它的启动提示和它自己的调用，以及它自己的裁决实际审查时所针对的块。主 agent 的日志描述的是该屏幕上无人做出的决策。（另一个 Ctrl+D 页面一直这样切换——`ui::context_lines` 的第一个分支以 `viewed_agent` 为键——这个页面只是从未这样做。）注册表中已不再持有的 agent 会返回 `None`，渲染为页面的空占位符，而不是静默回退到主 agent。
        // 见 `docs/state/permissions.md` / `docs/agents/agent-tool.md`。
        let context = match self.conversation.app.overlays.agent_view.as_deref() {
            Some(id) => self.conversation.agent_registry.classifier_context(id),
            None => self.conversation.models.backend().classifier_context(),
        };
        self.conversation.app.set_classifier_context(context);
        let screen = self.screen.screen();
        let body = ui::classifier_body(&self.conversation.app, screen.width);
        let max = ui::tool_view_max_scroll_for(body.lines.len(), screen.height);
        self.conversation.app.resolve_debug_jump(&body.headers, max);
        self.conversation.app.settle_classifier_scroll(max);
        let app = &self.conversation.app;
        self.screen
            .draw_overlay(|area, buf| ui::render_context_view(area, buf, app, &body))
    }

    /// 绘制当前视图——绘制 tick 的整个主体。
    pub(crate) fn draw_active_view(&mut self) -> io::Result<()> {
        match self.conversation.app.nav.view {
            // modal（权限提示）区域需要清除重建，而不是原地绘制——两种情况，一个纯决策（`ui::modal_needs_rebuild`，`docs/state/permissions.md`）。提示刚在屏幕于其下方单向移动后**关闭**——它自身的增长把聊天滚入 scrollback（普通情况）、其下的一次提交导致滚动，或一次重建重新安置了它（提示期间 resize 的清除，或 overlay 返回时其下方打开的提示）：普通收回无法填充已移动的内容。或者提示仍然**打开**，而本帧会**收缩**位于屏幕底部的区域——批量操作中高度不同的连续提示（高的正文受限提示已回答，短的提示在已解决的单元格提交出 live region 时打开），这过去会让打开的提示搁浅在一片空白行上方，直到它被回答。改为清除重建：区域贴在底部，scrollback 从历史重建，不丢失也不重复——而在仍打开的提示下重建会重新布置该标记（`InlineViewport::reflow`），因此它最终的关闭仍会清除。（打开的 agent 会话视图会重建自己——`repaint_active_view` 路由到那里。）见 `InlineViewport::take_modal_scrolled` 和 `docs/state/permissions.md`。
            // ……或者 framed view 的 FLOW 过时了——其页面导航了、其菜单关闭了、modal 覆盖了它，或者必须流入的页面尚未提交 flow：同样的清除重建会重新建立当前 flow，或清除它并返回 composer（`docs/ui/view-flow.md`；flow 检查先运行，因此提示在已流入菜单上打开时，会在安置该提示的同一次重建中清理 flow）。
            View::Conversation if self.view_flow_stale() || self.modal_rebuild_due() => {
                let _ = self.screen.take_modal_scrolled();
                self.repaint_active_view()
            }
            View::Conversation => self.draw_conversation(),
            View::ToolOutput => self.draw_tool_view(),
            View::ResumePicker => self.draw_resume_picker(),
            View::DiffReview => self.draw_diff_review(),
            View::ContextDebug => self.draw_context_view(),
        }
    }

    /// 重建内联屏幕当前显示的任何内容——打开时为 **agent 会话视图**（agent transcript 的清除重建），否则为主会话。这是共享的 resize / 回退重绘（`docs/agents/agent-tool.md`）。
    pub(crate) fn repaint_active_view(&mut self) -> io::Result<()> {
        if self.conversation.app.overlays.agent_view.is_some() {
            self.repaint_agent_view()
        } else {
            self.repaint_conversation()
        }
    }

    /// 当 alternate screen overlay 关闭时，让内联屏幕补上进度。
    ///
    /// overlay 打开期间提交的一切——流式行、工具单元格、思考单元格、排队的用户气泡、回合摘要——都待在 viewport 的待处理队列中（`InlineViewport::insert_before` 只会排队，没有任何内容会刷新到 alternate screen），因此普通的 [`Session::draw_conversation`] 会把它刷新到 live region 上方并重绘盒子，就像 overlay 从未打开过一样：终端自己的 scrollback 保留，不丢失也不重复。已退役的历史窗口重建最多只能重新发出一个屏幕，会从终端中静默丢弃被 overlay 覆盖回合的其余内容——即 scrollback 空洞 bug。
    ///
    /// 两种情况仍需要完整清除重建：**overlay 下方发生了 resize**（模拟器重排了主屏幕，并且排队的行按过时宽度渲染——`overlay_resized`，在这里消费，因此只有这次返回会清除），以及打开的 **agent 会话视图**，它总是从自己的 transcript 重建（`docs/agents/agent-tool.md`；其清除会丢弃队列，其历史会重新生成队列中的行）。
    pub(crate) fn overlay_return_repaint(&mut self) -> io::Result<()> {
        if std::mem::take(&mut self.overlay_resized)
            || self.conversation.app.overlays.agent_view.is_some()
        {
            self.repaint_active_view()
        } else {
            self.draw_conversation()
        }
    }

    /// 从 `App` 保留的历史重建内联会话，并按当前宽度重新换行——scrollback 清除、尾部和 live region 在一个同步帧中完成（`InlineViewport::reflow`）。用于 resize 之后、`/clear` 时，以及每次历史回退（backtrack、`/resume` 加载、中断撤销）；普通的 overlay 返回则只是刷新其排队的提交（[`Session::overlay_return_repaint`]）。
    ///
    /// 清除会丢弃终端的 scrollback，因此**整个**历史都会被重绘（受 [`RESIZE_REFLOW_MAX_ROWS`] 限制）——否则较旧的回合会从被清除的 scrollback 中丢失。
    ///
    /// 流式中途的重建绝不能丢失进行中的部分回复——它存在于 `App` 的流式 buffer 中，而不是 `history` 中。清除已随其他内容一起丢弃了它的已提交行，因此渲染器重置，整个部分内容随后通过 `ui::StreamRender::commit` 重新提交——标准的 `insert_before` 管道，落在下一次绘制的同步更新中。（`reflow` 先清空了待处理队列，因此重新提交绝不会与重建前的遗留内容重复。）
    pub(crate) fn repaint_conversation(&mut self) -> io::Result<()> {
        if self.screen.is_full() {
            self.view.full_tail_dirty = true;
            return self.draw_conversation();
        }
        let screen = self.screen.screen();
        // 清除会带走已编码的图片，因此一张自绘制以来（或自会话录制以来）文件已消失的图片绝不能再次保留其行（`docs/ui/images.md`）。
        let held = self
            .conversation
            .app
            .tool_group_range()
            .map(|range| range.start);
        recheck_pictures(ui::committed_history(
            &self.conversation.app.conversation.history,
            self.conversation.app.tool_queue(),
            held,
        ));
        // 清除会丢弃每个已提交行（屏幕和 scrollback 都一样），因此不再有任何内容“已经提交”：重置，并让下面的补绘按当前宽度重新提交整个部分内容。
        self.view.render.reset();
        // 预览最先处理：它注入条带的预览行数（`set_stream_preview_rows`——正在成形的表格会预览多行），下面的 `live_region_height` 必须预留该行数（docs/ui/table-streaming.md）。
        let preview = self.stream_preview_lines();
        let height = self.live_region_height();
        let tail = ui::repaint_tail(
            // 只包含真正到达 scrollback 的内容：打开的 read/search 组已有记录但被扣留的单元格，条带正在显示它们（`docs/ui/tool-groups.md`）。
            ui::committed_history(
                &self.conversation.app.conversation.history,
                self.conversation.app.tool_queue(),
                held,
            ),
            self.conversation.app.streaming_text(),
            &mut self.view.render,
            screen.width,
            RESIZE_REFLOW_MAX_ROWS,
            self.conversation.app.path_display(),
            self.conversation.app.settings().verbose,
        );
        // 在重建后的尾部顶部重新发出头部 banner——它存在于 `history` 之外，否则会丢失（docs/ui/header.md）。
        let mut tail = ui::banner_tail(self.banner_lines(screen.width), tail);
        // 屏幕高的 framed view 会把其页面顶部流入 scrollback：这些行附着在尾部的最后，因此直接落在 live region 上方——页面跨过接缝仍可完整阅读。在这里重新计算，这是每次清除重建都会经过的唯一位置，因此打开菜单下的 resize 或回退会免费按新状态重新流入；存储的签名就是绘制 tick 比较的对象（`docs/ui/view-flow.md`）。
        let flow = self.current_view_flow();
        self.flowed_view = flow.as_ref().map(|flow| flow.signature);
        if let Some(flow) = flow {
            tail.extend(flow.lines);
        }
        self.view.purge_surface_caches();
        let app = &self.conversation.app;
        let cache = &mut self.view.live_cache;
        self.screen.reflow(
            tail,
            height,
            |area, buf| {
                ui::render_workspace_live_cached(area, buf, app, preview.as_deref(), cache);
            },
            app,
        )?;
        // 让 scrollback 补上清除所丢弃的进行中部分内容：正是实时流式传输本应提交的那些行，排队等待下一次绘制。当 flow 处于活动状态时会抑制——排队的行会在已流入页面和区域之间刷新，撕裂它（flow 下提交会暂停，`Session::commits_allowed`）；部分内容留在流式 buffer 中，第一次无 flow 的重建会完整重新提交它。
        if self.flowed_view.is_none()
            && let Some(text) = self
                .conversation
                .app
                .streaming_text()
                .filter(|text| !text.is_empty())
        {
            let lines = self.view.render.commit(text, screen.width);
            self.screen.insert_before(lines);
        }
        Ok(())
    }

    /// 把屏幕重建为 **agent 会话视图**（`docs/agents/agent-tool.md`）：清除 scrollback + 屏幕（与 `/clear` 的形状相同——主会话也以同样方式返回），然后在 agent 自己的 transcript 上方绘制 banner，并在同一同步帧中于下方绘制 live region（agent 的条带 + 带标签的 composer + footer + roster）。进行中的部分内容通过 `agent_render` 提交，使后续 chunk 无缝追加。
    pub(crate) fn repaint_agent_view(&mut self) -> io::Result<()> {
        if self.screen.is_full() {
            return self.draw_conversation();
        }
        let screen = self.screen.screen();
        self.view.agent_render.reset();
        let Some(run) = self.conversation.app.viewed_agent() else {
            return Ok(());
        };
        // 只包含 agent 已提交的单元格，这是主视图的规则（`ui::committed_history`）——并再次查找其图片，这是主重建的规则。
        let history = ui::committed_history(&run.history, &run.tool_queue, None).to_vec();
        recheck_pictures(&history);
        let streaming = run.streaming.clone().filter(|text| !text.is_empty());
        // 预览最先处理，如同 `repaint_conversation`：它注入条带的行数（`set_stream_preview_rows`），下面的 `live_region_height` 必须预留该行数——跳过它的重建会在该帧把多行前沿挤回一行（`docs/agents/agent-view-streaming.md`）。
        let preview = self.stream_preview_lines();
        let height = self.live_region_height();
        // agent 的会话视图每次调用保留一个单元格：其提交以它自己运行所产生的记录为键（docs/ui/tool-groups.md）。
        let mut tail = ui::conversation_lines(
            &history,
            screen.width,
            self.conversation.app.path_display(),
            true,
        );
        if let Some(text) = &streaming {
            tail.extend(self.view.agent_render.committed_rows(text, screen.width));
        }
        let mut tail = ui::banner_tail(self.banner_lines(screen.width), tail);
        // 从 agent 视图自己的 palette 打开的 framed view 会渲染在其上，并以相同方式流入（`docs/ui/view-flow.md`）——重建属于此视图，因此 flow 搭载此尾部。
        let flow = self.current_view_flow();
        self.flowed_view = flow.as_ref().map(|flow| flow.signature);
        if let Some(flow) = flow {
            tail.extend(flow.lines);
        }
        self.view.purge_surface_caches();
        let app = &self.conversation.app;
        let cache = &mut self.view.live_cache;
        self.screen.reflow(
            tail,
            height,
            |area, buf| {
                ui::render_workspace_live_cached(area, buf, app, preview.as_deref(), cache);
            },
            app,
        )?;
        // 让 scrollback 补上清除所丢弃的 agent 进行中部分内容——即 `repaint_conversation` 在 `agent_render` 上的补绘，因此回复中途的重建在这里留下的行与主视图相同（出于同样的原因，在 flow 下会被抑制）。
        if self.flowed_view.is_none()
            && let Some(text) = streaming.as_deref()
        {
            let lines = self.view.agent_render.commit(text, screen.width);
            self.screen.insert_before(lines);
        }
        Ok(())
    }

    /// **最后绘制**的会话窗口某单元格下的链接目标——即点击打开、悬停加下划线的内容。对于没有链接的单元格或已绘制行之外的位置，返回 `None`。
    pub(crate) fn full_link_at(&self, col: u16, row: u16) -> Option<String> {
        let line = self.view.full_window.get(usize::from(row))?;
        let id = carrier_at(line, col)?;
        links::link_url(id).map(|url| url.to_string())
    }
}

/// 本帧的固定提示条：由 [`ui::pinned_prompt`] 选择的回合，绘制为一行摘要，以及它所代表的尾部行（点击目标）。没有符合条件的提示，或符合条件但内容不值得摘要时，返回 `None`。
fn pinned_row(
    prompts: &[ui::UserPrompt],
    window_start: usize,
    width: usize,
    hovered: bool,
) -> Option<PinnedRow> {
    let prompt = ui::pinned_prompt(prompts, window_start)?;
    let width = u16::try_from(width).unwrap_or(u16::MAX);
    let line = ui::pinned_prompt_line(&prompt.text, width, hovered)?;
    Some(PinnedRow {
        start: prompt.start,
        line,
    })
}

/// 一帧的固定提示：绘制在会话区域顶部的摘要行，以及点击它时滚回的目标尾部行。
struct PinnedRow {
    start: usize,
    line: Line<'static>,
}

/// `line` 上覆盖第 `col` 列的 span 的驻留链接 id（如果有）。
fn carrier_at(line: &Line<'static>, col: u16) -> Option<u32> {
    use unicode_width::UnicodeWidthStr;
    let mut x = 0u16;
    for span in &line.spans {
        let width = u16::try_from(span.content.width()).unwrap_or(u16::MAX);
        if col < x.saturating_add(width) {
            return span.style.underline_color.and_then(links::carrier_id);
        }
        x = x.saturating_add(width);
    }
    None
}

/// 在布局之前，再次查找 `history` 显示的每张图片背后的文件——这样文件已消失的图片不会保留行（`docs/ui/images.md`，*A picture whose file is gone*）。
///
/// `read` 会在自己的事实行中写明图片尺寸，恢复的会话会保留该行，而文件可能早已不在——agent 保存在 `/tmp` 下、被重启清除的截图过去会变成一整屏空白行。粘贴则完全没有事实行，因此这里也是为加载的会话中的粘贴恢复尺寸的地方。每张图片读取一次头部（[`super::workers::image_dimensions`]）；决策由 [`images::recheck_pictures`] 做出。
pub(crate) fn recheck_pictures(history: &[HistoryItem]) {
    images::recheck_pictures(history.iter().flat_map(ui::item_image_paths), |path| {
        let resolved = images::resolve_image_path(path);
        super::workers::image_dimensions(&resolved)
    });
}

/// 当前屏幕尺寸下 `app` 的 live region 高度——正是下一次绘制将使用的值。
///
/// 这是一个自由函数（不是 [`Session`] 方法），因为提交路径调用它时 `app` 已经从 `self` 中借出。
///
/// 每个计数都在 [`ui::live_text_width`] 下取值——即区域实际**绘制**时的宽度，在拥有屏幕模式下是屏幕减去侧栏，而不是整个屏幕。按更宽的数值预留会为比绘制实际占用的更少的换行行付费，因此打开的思考阶段条带多溢出一行，其底部锚定的 flow 吃掉了 `● Thinking…` 头部（已报告的 bug，`docs/ui/full-screen.md` *The live region's width*）。
fn live_region_height(app: &App, screen: ratatui::layout::Rect) -> u16 {
    // 区域**绘制**时的宽度——拥有屏幕模式下是屏幕减去侧栏，内联模式下就是屏幕本身。下面的每个高度都是换行计数，因此都属于这个宽度（`ui::live_text_width`）。
    let width = ui::live_text_width(app, screen.width);
    // composer-replacing 页面（picker / 只读页 / modal）和 composer 一样停在
    // 104 列；它们的高度必须按这个窄宽度算，否则渲染与预留会相差一行。
    let page_width = ui::composer_width(width);
    // `AskUserQuestion` modal 会替换整个区域——最先检查，与其渲染分支一致（两个 modal 会排队，因此最多只有一个打开；docs/tools/ask.md）。
    if let Some(height) = ui::ask_height(app, page_width, screen.height) {
        return height;
    }
    // 待处理的工具权限请求会替换整个区域——包括流式条带，因为回合正等待答案而阻塞。它是 modal，因此最先检查（docs/state/permissions.md）。
    if let Some(height) = ui::permission_height(app, page_width, screen.height) {
        return height;
    }
    // 启动审查接下来替换 composer——只有 modal 的优先级高于它，这与它的渲染分支顺序一致（docs/state/config-review.md）。
    if let Some(height) = ui::config_review_height(app, page_width, screen.height) {
        return height;
    }
    // 内联 `/model` 选择器、`/login` 流程、`/settings` 菜单和 ↓ 后台管理器各自用自己的 framed 主体替换 **composer**——绝不替换流式条带，它们会在自身之上预留条带的行，因此回合中打开其中一个绝不会隐藏正在运行的回合（见 docs/providers/llm.md / docs/state/settings.md / docs/tools/background.md）；打开的那个的高度会代替 composer 的高度。
    if let Some(height) = ui::model_picker_height(app, page_width, screen.height) {
        return height;
    }
    if let Some(height) = ui::key_onboarding_height(app, page_width, screen.height) {
        return height;
    }
    // 内联 `/settings` 菜单，同上（docs/state/settings.md）。
    if let Some(height) = ui::settings_height(app, page_width, screen.height) {
        return height;
    }
    // 内联 `/spinner` 选择器，同上（docs/ui/spinner.md）。
    if let Some(height) = ui::spinner_picker_height(app, page_width, screen.height) {
        return height;
    }
    // 内联 `/theme` 选择器，同上（docs/ui/theme.md）。
    if let Some(height) = ui::theme_picker_height(app, page_width, screen.height) {
        return height;
    }
    // 内联 `/skills` 菜单，同上（docs/tools/skills.md）。
    if let Some(height) = ui::skills_menu_height(app, page_width, screen.height) {
        return height;
    }
    // 只读 `/hooks` 菜单，同上（docs/tools/hooks-menu.md）。
    if let Some(height) = ui::hooks_menu_height(app, page_width, screen.height) {
        return height;
    }
    // `/secrets` 页面，同上（docs/state/secrets.md）。
    if let Some(height) = ui::secrets_picker_height(app, page_width, screen.height) {
        return height;
    }
    // 只读 `/donate` 页面，同上（docs/ui/donate.md）。
    if let Some(height) = ui::donate_picker_height(app, page_width, screen.height) {
        return height;
    }
    // 只读 `/export` 页面，同上（docs/ui/export.md）。
    if let Some(height) = ui::export_picker_height(app, page_width, screen.height) {
        return height;
    }
    // 只读 `/context` 页面，同上（docs/architecture/context-usage.md）。
    if let Some(height) = ui::context_usage_height(app, page_width, screen.height) {
        return height;
    }
    if let Some(height) = ui::background_view_height(app, page_width, screen.height) {
        return height;
    }
    ui::live_region_rows(app, width, screen.height)
}

impl Session<'_> {
    /// Ctrl+O：`App::on_key` 已经切换了视图——同步 overlay。transcript 缓存在关闭后有意**保留**（`docs/ui/tool-view-performance.md`）：其冻结的前缀使下一次 Ctrl+O 能即时打开，而循环底部的 `transcript.warm` 会随着项提交持续向其追加。
    pub(crate) fn toggle_tool_view(&mut self) -> io::Result<()> {
        if self.conversation.app.nav.view == View::ToolOutput {
            self.screen.enter_overlay()?;
            // 现在就绘制 overlay，而不是等到下一个 tick——否则刚清除的 alt screen 会在一帧中显示为黑闪。
            self.draw_tool_view()
        } else {
            self.screen.exit_overlay()?;
            // 让内联视图补上 overlay 显示期间提交（或从队列派发）的任何内容：它们都在待处理队列中，本次绘制会把它刷新到 live region 上方，保留终端自己的 scrollback（不变量 4 / Phase 7）。overlay 下的 resize 会强制执行每次 resize 都有的清除重建，而打开的 agent 会话视图会重建自己（docs/agents/agent-tool.md）。
            self.overlay_return_repaint()
        }
    }

    /// Ctrl+D：原始上下文视图——与 Ctrl+O 相同的 overlay 流程（`docs/architecture/context.md`）。
    pub(crate) fn toggle_context_debug(&mut self) -> io::Result<()> {
        if self.conversation.app.nav.view == View::ContextDebug {
            self.screen.enter_overlay()?;
            self.draw_context_view()
        } else {
            // 随视图一起归还已渲染窗口的内存：缓存让它在显示期间的重绘保持廉价，但关闭后继续保留就会在会话剩余时间内常驻第二份完整的会话渲染副本。下一次 Ctrl+D 会重建一次。
            self.view.context.release();
            // ……以及 classifier 页面注入的块，下一次打开无论如何都会从 backend 刷新它。
            self.conversation.app.set_classifier_context(None);
            self.screen.exit_overlay()?;
            self.overlay_return_repaint()
        }
    }
}

impl Session<'_> {
    /// 一次合并的绘制 tick：刷新注入的时间、使 toast 过期、清扫 agent roster、绘制——然后，在回合进行中时**重新布置**下一次动画帧，这样即使没有回复事件到达（工具运行、思考暂停），动词的 shimmer 仍会扫动，计时器仍会前进。链条从 Submit 按键播种，并在回合结束后的第一次绘制时自行停止。
    pub(crate) fn on_draw_tick(&mut self) -> io::Result<()> {
        self.conversation.update_status_times();
        // 注入每个后台 shell 的运行时（边界拥有已启动的时钟——docs/tools/background.md），使管理器的详情视图持续更新。
        for (id, started) in &self.conversation.bg_clocks {
            self.conversation
                .app
                .set_background_runtime(id, started.elapsed());
        }
        // ……以及每个正在运行的 agent 的运行时，再加上 linger 清扫（docs/agents/agent-tool.md）。
        self.tick_agent_roster();
        self.expire_toast();
        // 在绘制之前：空闲计时器耗尽的问题会在这一帧关闭（docs/tools/ask.md）。
        self.tick_ask_clock();
        self.draw_active_view()?;
        // ↓ 管理器 band 会像活动回合一样重新布置帧：否则其详情视图的 Runtime 不会在没有事件时跳动——非空的 agent roster 也是如此（其已用时间计数器会跳动，而 linger 清扫需要帧来触发）。这些都不会在 alternate screen overlay 下重新布置，因为那里没有任何内容在屏幕上，而无故重绘会让用户失去文本选择（[`App::wants_animation_frames`]，`docs/ui/overlay-repaint.md`）；链条会在返回后的第一次绘制时重新播种。
        if self.conversation.app.wants_animation_frames() {
            self.frame.schedule_frame_in(STATUS_FRAME_INTERVAL);
        }
        // 武装了定时唤醒时，倒计时每秒要走一格：否则等待期间屏幕完全静止，
        // 用户看不出定时器还活着、还有多久（docs/ui/schedule.md）。
        if self.conversation.loop_deadline.is_some() {
            self.frame.schedule_frame_in(SCHEDULE_FRAME_INTERVAL);
        }
        Ok(())
    }

    /// 当临时 toast 的截止时间过去时使其过期（这样这一帧绘制时就没有它）；当它仍停留时，为最终的清除保留一个待处理帧——合并的按键帧可能消耗 [`Session::toast`] 调度的那个帧，因此在这里重新布置可保证清除会发生。
    /// 见 `docs/ui/toast.md`。
    fn expire_toast(&mut self) {
        if let Some(deadline) = self.conversation.toast_deadline {
            let now = std::time::Instant::now();
            if now >= deadline {
                self.conversation.app.clear_toast();
                self.conversation.toast_deadline = None;
            } else {
                self.frame.schedule_frame_in(deadline - now);
            }
        }
    }
}

impl super::conversation::Conversation {
    /// 在绘制前把 live 状态的时间写到 `App` 上：回合已运行多久（显示用整秒；shimmer 相位用亚秒）以及当前思考阶段时长（思考时为 `Some`）。时间是不纯的，因此这是边界的工作——纯 `App`/`ui` 只会看到已计算好的值。没有回合进行时为空操作。
    pub(crate) fn update_status_times(&mut self) {
        let elapsed = self
            .clocks
            .turn_start
            .map_or(std::time::Duration::ZERO, |start| start.elapsed());
        let thinking = self.clocks.thinking_start.map(|start| start.elapsed());
        self.app.set_status_times(elapsed, thinking);
        // 当前运行命令自己的已用时间（没有运行时为 None）：其单元格显示的 `(Ns)`（docs/ui/tool-streaming.md），以及被遮蔽的延迟 Ctrl+B 提示的门控（docs/tools/background.md）。
        self.app
            .set_command_elapsed(self.clocks.command_start.map(|start| start.elapsed()));
        // live region 脉动项目符号的动画相位——是相位，不是测量值：没有任何地方显示它（docs/ui/tool-pulse.md）。
        let now = self.clocks.loop_start.elapsed();
        self.app.set_pulse(now);
        // 打开的 read/search 组的 `⎿` 行在同一时钟上逐步遍历其调用，每个值保持足够长的时间以便阅读（docs/ui/tool-groups.md *The hint row*）。
        self.app.advance_group_hint(now);
        // 自动化行（`/loop` / `/goal`）的倒计时：边界每帧把"离下一次唤醒还有多久"
        // 交出去，UI 不持有时钟（docs/ui/schedule.md）。没有武装的定时器就交 None
        // ——模型可能在上一轮里刚刚取消，这里不替它保留一个假数字。
        let remaining = self
            .loop_deadline
            .map(|deadline| deadline.saturating_duration_since(tokio::time::Instant::now()));
        self.app.refresh_schedule_view(remaining);
    }
}

/// 在逻辑拼接 `history ++ stream` 上切出 `[start..end]`，因此每帧只克隆可见 viewport 的行。
fn slice_full_tail_window(
    history: &[ratatui::text::Line<'static>],
    stream: &[ratatui::text::Line<'static>],
    start: usize,
    end: usize,
) -> Vec<ratatui::text::Line<'static>> {
    if start >= end {
        return Vec::new();
    }
    let h_len = history.len();
    let mut out = Vec::with_capacity(end - start);
    if start < h_len {
        let h_end = end.min(h_len);
        out.extend_from_slice(&history[start..h_end]);
    }
    if end > h_len {
        let s_start = start.saturating_sub(h_len);
        let s_end = (end - h_len).min(stream.len());
        if s_start < s_end {
            out.extend_from_slice(&stream[s_start..s_end]);
        }
    }
    out
}

/// 重建把会话头部丢弃或恢复后，把按行号记录的滚动状态换算到新的行空间：
/// 新行号 = 旧行号 + 旧裁剪数 − 新裁剪数。没有这一步，从裁剪过的尾部滚一下
/// 就会按旧坐标落到差出整个裁剪头的位置（`docs/ui/redesign.md` §1.10）。
fn rebase_scroll_state(view: &mut ConversationView, trimmed_before: usize, trimmed_after: usize) {
    if trimmed_before == trimmed_after {
        return;
    }
    let rebase = |line: usize| {
        line.saturating_add(trimmed_before)
            .saturating_sub(trimmed_after)
    };
    view.full_top = view.full_top.map(rebase);
    view.full_anchor = view
        .full_anchor
        .map(|(line, screen_row)| (rebase(line), screen_row));
    view.full_seen_len = rebase(view.full_seen_len);
    view.full_paused_turn = view.full_paused_turn.map(rebase);
    // 答复的首行若被裁掉，就不再指向任何东西——宁可不锚，也别锚到顶部。
    view.full_answer_start = view.full_answer_start.and_then(|line| {
        let absolute = line.saturating_add(trimmed_before);
        (absolute >= trimmed_after).then(|| absolute - trimmed_after)
    });
}

/// 丢弃超过 `FULL_TAIL_MAX_LINES` 的最旧行，并相应移动提示/项的行的偏移量。返回被裁剪的行数。
fn trim_full_tail_to_cap(
    lines: &mut Vec<ratatui::text::Line<'static>>,
    prompts: &mut Vec<ui::UserPrompt>,
    items: &mut Vec<(usize, usize, usize)>,
) -> usize {
    if lines.len() <= FULL_TAIL_MAX_LINES {
        return 0;
    }
    let drop_n = lines.len() - FULL_TAIL_MAX_LINES;
    lines.drain(..drop_n);
    // 在移动之前先丢弃完全位于被移除头部内的标注：否则在饱和后从第 0 行开始的提示/项，与真正从新顶部开始的那个无法区分。
    prompts.retain(|p| p.end > drop_n);
    items.retain(|(s, c, _)| s.saturating_add(*c) > drop_n);
    for p in prompts.iter_mut() {
        p.start = p.start.saturating_sub(drop_n);
        p.end = p.end.saturating_sub(drop_n);
    }
    for (start, count, _) in items.iter_mut() {
        let end = start.saturating_add(*count);
        *start = start.saturating_sub(drop_n);
        *count = end.saturating_sub(drop_n).saturating_sub(*start);
    }
    drop_n
}

#[cfg(test)]
mod tests;
