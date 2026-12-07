//! 实时区几何：高度、重钉与光标座位。

use super::*;

/// `/login` 密钥步骤的整页：顶线、提示、空行、输入、空行、提示语、底线
/// ——在这里钉死，构建器若增删一行，高度测试就会失败
/// （`key_onboarding_lines`）。
const LOGIN_KEY_ROWS: u16 = 7;
use crate::ui::layout::{PREVIEW_MAX_ROWS, live_layout};
use crate::ui::theme::{
    GAP_ROWS, HOOKS_DETAIL_HINT, HOOKS_HINT, INPUT_CHROME_ROWS, LIVE_MIN_HEIGHT, MENU_MAX_ROWS,
    MODEL_INDENT, STATUS_GAP_ROWS, STATUS_ROWS,
};
use crate::ui::wrap::cols;
use zeroth_model::hooks::{HooksFile, HooksOverview};
use zeroth_model::input::{KeyCode, KeyEvent, KeyModifiers};

/// 空闲状态下、没有任何附加行的实时区高度。
fn idle_height(input: &TextArea, width: u16, terminal: u16) -> u16 {
    live_height(input, width, terminal, false, 0, 0, 0, 0, 0, 0, 0)
}

/// 流式进行中、预览占 `preview` 行的高度。
fn strip_height(input: &TextArea, width: u16, terminal: u16, preview: u16) -> u16 {
    live_height(input, width, terminal, true, preview, 0, 0, 0, 0, 0, 0)
}

/// 一个重钉结果。
fn pinned(scroll_up: u16, top: u16, clear_below: u16) -> Repin {
    Repin {
        scroll_up,
        top,
        clear_below,
    }
}

/// 后台管理器页面的纯文本行。
fn background_text(state: &App, width: u16) -> Vec<String> {
    background_view_lines(state, width)
        .iter()
        .map(|line| plain(line).trim_end().to_string())
        .collect()
}

/// 空闲输入框再加一个 `band` 行的命令带区。
fn height_with_band(input: &TextArea, width: u16, terminal: u16, band: u16) -> u16 {
    live_height(input, width, terminal, false, 0, 0, 0, 0, band, 0, 0)
}

/// 空闲输入框再加一个页脚行。
fn height_with_footer(input: &TextArea, width: u16, terminal: u16) -> u16 {
    live_height(input, width, terminal, false, 0, 0, 0, 0, 0, 1, 0)
}

/// 空闲输入框再加提示条的行。
fn height_with_toast(input: &TextArea, width: u16, terminal: u16, toast: u16) -> u16 {
    live_height(input, width, terminal, false, 0, 0, 0, toast, 0, 0, 0)
}

/// 按 `main.rs::draw` 的同一批计数求实时区高度。
fn pipeline_height(app: &App, width: u16, height: u16) -> u16 {
    let band = band_rows(app, width);
    live_height(
        &app.editor.input,
        width,
        height,
        strip_has_status(app),
        preview_rows(app, width),
        0,
        queued_rows(app, width),
        0,
        band,
        footer_rows(app, band),
        0,
    )
}

/// 一条文件搜索命中。
fn matched(path: &str, score: i32) -> FileMatch {
    FileMatch {
        path: path.into(),
        score,
    }
}

/// 该行是否带着 hooks 的选中标记。
fn has_hooks_marker(line: &Line<'_>) -> bool {
    line.spans
        .iter()
        .any(|span| span.content.as_ref() == crate::ui::theme::HOOKS_MARKER)
}

/// 选中标记所在的页面行。
fn hooks_marker_row(lines: &[Line<'_>]) -> usize {
    lines
        .iter()
        .position(|line| has_hooks_marker(line))
        .expect("an action row carries the ❯")
}

/// 画一幅覆盖层，返回画面与其光标座位。
fn overlay_seat(
    width: u16,
    height: u16,
    draw: impl FnOnce(Rect, &mut Buffer),
) -> (Buffer, (u16, u16)) {
    let area = Rect::new(0, 0, width, height);
    let mut buf = Buffer::empty(area);
    draw(area, &mut buf);
    let seat = overlay_cursor_seat(&buf);
    (buf, seat)
}

#[test]
fn preview_rows_reports_the_injected_stream_preview_height() {
    // 只有边界的 StreamRender 知道多行预览的高度，所以由它注入行数
    // （`set_stream_preview_rows`，沿用 set_status_times 的模式），
    // `preview_rows` 据此预留——绘制注入之前按 1 行（单行预览）计，
    // 空闲时为 0。
    let mut state = App::new();
    state.begin_stream();
    state.push_chunk("| a | b |\n|---|---|\n| 1 | 2 |");
    assert_eq!(
        preview_rows(&state, 40),
        1,
        "default: the single-row preview"
    );
    state.set_stream_preview_rows(5);
    assert_eq!(
        preview_rows(&state, 40),
        5,
        "the injected height is reserved"
    );
    state.finish_stream();
    state.end_turn(1);
    assert_eq!(
        preview_rows(&state, 40),
        0,
        "idle reserves nothing, however stale the injected count"
    );
}

#[test]
fn stream_preview_max_rows_leaves_room_for_the_chrome() {
    // 边界传给 `preview` 的上限：屏幕高度减去实时区其余应占的部分——
    // 这里是预览自身的空行、状态行及其空行，以及输入框——并以
    // `PREVIEW_MAX_ROWS` 封顶：高终端也不会把整屏借给预览，否则已提交的
    // 历史与滚轮回看都没有位置。
    let mut state = App::new();
    state.begin_stream();
    state.push_chunk("hi");
    assert_eq!(
        stream_preview_max_rows(&state, 40, 24),
        usize::from(PREVIEW_MAX_ROWS),
        "a tall screen lends the preview no more than its ceiling"
    );
    // 短屏仍按其余部分付清后的余量走，不因封顶而多要行。
    let short = stream_preview_max_rows(&state, 40, 8);
    assert!(
        short < usize::from(PREVIEW_MAX_ROWS),
        "short screen: {short}"
    );
    assert_eq!(short, usize::from(preview_budget(&state, 40, 8)));
    // 终端小到连外框都放不下时，预览什么都不画，而不是预留并不存在的行。
    assert_eq!(stream_preview_max_rows(&state, 40, 4), 0);
}

#[test]
fn cursor_sits_after_the_prompt_and_input() {
    // 空闲（唯一会显示光标的时刻）：输入框占满整个区域，所以在 40x4 的
    // 区域里，文本行位于第 1 行、贴左（没有侧边框）。输入为空 → 光标紧接
    // 在 "❯ " 之后。
    let mut state = App::new();
    assert_eq!(cursor_position(Rect::new(0, 0, 40, 4), &state), (2, 1));
    state.editor.input = TextArea::from_text("hi");
    assert_eq!(cursor_position(Rect::new(0, 0, 40, 4), &state), (4, 1));
}

// --- 输入框增长：高度与重钉几何 ---

#[test]
fn live_height_is_minimal_for_short_input() {
    // 空闲、空输入或单行输入 → 上下两条横线夹一行文本的输入框（没有预览
    // 条）= LIVE_MIN_HEIGHT (3)。
    assert_eq!(LIVE_MIN_HEIGHT, 3);
    assert_eq!(
        idle_height(&TextArea::from_text(""), 40, 24),
        LIVE_MIN_HEIGHT
    );
    assert_eq!(
        idle_height(&TextArea::from_text("hi"), 40, 24),
        LIVE_MIN_HEIGHT
    );
}

#[test]
fn live_height_adds_the_streaming_strip_above_the_box() {
    // 流式进行中，实时区在空闲输入框之上再加：一行预览、一行空白、
    // 一行活动状态、其下一行空白（1 预览 + GAP_ROWS + STATUS_ROWS +
    // STATUS_GAP_ROWS = 4）。
    for input in ["", "hi", "a\nb\nc"] {
        let ta = TextArea::from_text(input);
        assert_eq!(
            strip_height(&ta, 40, 24, 1),
            idle_height(&ta, 40, 24) + 4,
            "streaming adds the preview + gap + status + gap rows for {input:?}"
        );
    }
}

#[test]
fn live_height_grows_one_row_per_wrapped_input_line() {
    // 空闲、显式三行 → 输入框有三行文本，所以实时区高 2（两条横线）+ 3
    // = 5 行。
    assert_eq!(idle_height(&TextArea::from_text("a\nb\nc"), 40, 24), 5);
}

#[test]
fn live_height_grows_when_a_long_line_soft_wraps() {
    // 没有显式换行：只要一行超出输入区宽度就会软换行，输入框照样长高。
    // 输入区宽度 = 10 - 2（提示符）- 1（光标列，docs/input/textarea.md）
    // = 7，因此 16 列占三行 → 高度 5。
    assert_eq!(
        idle_height(&TextArea::from_text("abcdefghijklmnop"), 10, 24),
        5
    );
}

#[test]
fn live_height_is_clamped_to_the_terminal_height() {
    let many = TextArea::from_text(&"a\n".repeat(50));
    assert_eq!(
        idle_height(&many, 40, 10),
        10,
        "never taller than the screen"
    );
}

#[test]
fn a_scroll_anchor_is_the_tail_exactly_at_the_bottom() {
    // 点击钉住的提示区和所有滚动键都遵循这条规则：`None` 表示贴住尾部
    // （跟随新输出），`Some(top)` 则把视口固定在某一行上。落回最后一屏时
    // 会重新开启跟随，这是有意为之。
    assert_eq!(super::scroll_anchor(0, 100, 20), Some(0));
    assert_eq!(super::scroll_anchor(79, 100, 20), Some(79));
    assert_eq!(
        super::scroll_anchor(80, 100, 20),
        None,
        "the bottom screenful is the tail, not an anchor"
    );
    assert_eq!(
        super::scroll_anchor(500, 100, 20),
        None,
        "a target past the end clamps to the tail"
    );
    assert_eq!(super::scroll_anchor(0, 5, 20), None, "nothing to scroll");
}

#[test]
fn repin_keeps_the_box_top_anchored_growing_downward() {
    // 下方还有空间：原地长高，顶部不动，不滚动，也无需清理。
    assert_eq!(repin(3, 4, 6, 24), pinned(0, 3, 0));
    // 高度未变且本就放得下时，什么也不做。
    assert_eq!(repin(10, 5, 5, 24), pinned(0, 10, 0));
}

#[test]
fn repin_clears_below_on_a_shrink_and_leaves_the_top_put() {
    // 收缩会把底边上提；让出来的两行需要擦成空白。
    assert_eq!(repin(3, 6, 4, 24), pinned(0, 3, 2));
}

#[test]
fn repin_scrolls_up_only_when_the_box_overflows_the_bottom() {
    // 已经贴底（顶部 20 + 新高度 6 = 26 > 24）：向上滚 2 行再钉住。
    assert_eq!(repin(20, 4, 6, 24), pinned(2, 18, 0));
}

#[test]
fn modal_rebuild_fires_when_a_pinned_prompt_would_seat_short_of_the_bottom() {
    // 高度不同的两个提示区接连出现：先是一个贴底绘制（第 4..40 行）、
    // 受正文高度上限约束的高提示区被回答，其解析后的单元格进入队列
    // （14 行待处理），随后一个矮提示区在原位打开——若沿用贴底，区域会
    // 落在 4+14，结束于 4+14+16 = 34（共 40）。当初把它钉到底部的滚动是
    // 单向的，于是这一帧会把打开的提示区搁在一大片空白行上方，直到它被
    // 回答（即已报告的问题）。绘制必须**立刻**清屏重建，而不能等关闭。
    assert!(modal_needs_rebuild(true, false, 40, 4, 14, 16, 40));
    // ……无论此前是否已记录过单向移动，也无论有没有待处理项（分帧顺序：
    // 单元格先提交并冲刷，下一个提示区才打开——即纯重钉式收缩）。
    assert!(modal_needs_rebuild(true, true, 40, 4, 14, 16, 40));
    assert!(modal_needs_rebuild(true, false, 40, 19, 0, 16, 40));
}

#[test]
fn modal_rebuild_waits_while_the_open_prompt_stays_seated_at_the_bottom() {
    // 同一帧 → 走普通差量绘制；变高 → 走普通重钉，其滚动本身就会把区域
    // 贴回底部。
    assert!(!modal_needs_rebuild(true, true, 40, 4, 0, 36, 40));
    assert!(!modal_needs_rebuild(true, true, 40, 4, 0, 39, 40));
    // 若一次贴底操作自带的滚动计划就能把区域重新贴底（4+14+25 ≥ 40），
    // 同样无需重建——绘制会把它送到底部。
    assert!(!modal_needs_rebuild(true, true, 40, 4, 14, 25, 40));
}

#[test]
fn modal_rebuild_skips_a_prompt_floating_above_the_bottom() {
    // 悬浮区域（对话很短，绘制的画面从未触到屏幕底部）是在本就空白的行上
    // 收缩：不会出现可见空隙，跳过重建还能保住用户终端自己的滚屏不被清除。
    assert!(!modal_needs_rebuild(true, false, 22, 2, 0, 12, 40));
    assert!(!modal_needs_rebuild(true, true, 22, 2, 0, 12, 40));
}

#[test]
fn modal_rebuild_on_close_still_follows_the_one_way_note() {
    // 没有打开的提示区：只由那条记录决定，和以前一样——单向移动之后的关闭
    // 才清屏，未曾移动的关闭则原地收缩。
    assert!(modal_needs_rebuild(false, true, 40, 4, 0, 8, 40));
    assert!(!modal_needs_rebuild(false, false, 22, 2, 0, 8, 40));
    // 关闭时几何并不重要：即便计划能触底，只要记录存在也要重建（记录代表
    // 已经发生过的移动）。
    assert!(modal_needs_rebuild(false, true, 40, 30, 0, 10, 40));
}

#[test]
fn region_is_modal_only_while_a_permission_prompt_is_open() {
    // 唯一在关闭时需要清屏重建的内联视图——它的增长会把聊天单向滚入真正的
    // 滚屏（`docs/state/permissions.md`）；其余带条和选择器都只在从未滚动
    // 过的行上收缩回去。
    let mut state = App::new();
    assert!(!region_is_modal(&state));
    state.open_permission(zeroth_model::permission::PermissionRequest {
        call_id: None,
        id: "perm_0".to_string(),
        kind: zeroth_model::permission::PermissionKind::Write,
        target: "hello.py".to_string(),
        body: "1 print(\"hi\")".to_string(),
        detail: None,
        agent: None,
        agent_id: None,
    });
    assert!(region_is_modal(&state));
}

#[test]
fn restore_cursor_row_follows_the_box_down_the_screen() {
    // 输入框位于底边上一行 → 提示落在最后一行，仍然没有空隙。
    assert_eq!(restore_cursor_row(20, 3, 24), Some(23));
}

#[test]
fn restore_cursor_row_is_none_when_the_box_occupies_the_last_row() {
    // 下方没有空间（顶部 21 + 高度 3 = 24）：改由调用方向上滚一行。
    assert_eq!(restore_cursor_row(21, 3, 24), None);
}

#[test]
fn cursor_row_sits_on_the_rendered_prompt_row() {
    // render_live 与 cursor_position 都从 input_box 推导几何，因此硬件光标
    // 恰好落在提示被绘制的那一行——两者不可能漂移。
    let area = Rect::new(0, 0, 40, LIVE_MIN_HEIGHT);
    let mut state = App::new();
    state.editor.input = TextArea::from_text("x");
    let mut buf = Buffer::empty(area);
    render_live(area, &mut buf, &state);
    let (_, cy) = cursor_position(area, &state);
    let rendered: String = (0..area.width).map(|x| buf[(x, cy)].symbol()).collect();
    assert!(
        rendered.contains('❯'),
        "cursor row carries the prompt glyph"
    );
}

#[test]
fn cursor_row_sits_on_the_prompt_row_while_a_turn_streams() {
    // 任务运行时输入区始终保持焦点——回合中输入会编辑草稿（Enter 将其
    // 入队），所以即使流式条 *和* 一条排队消息都叠在上方，光标也必须落在
    // 输入框的提示行，而不是流式条的某一行。
    let mut state = App::new();
    state.begin_stream();
    state.composer.queued.push_back(batch(&["world"]));
    state.editor.input = TextArea::from_text("x");
    let q = queued_rows(&state, 40);
    let h = live_height(&state.editor.input, 40, 24, true, 1, 0, q, 0, 0, 0, 0);
    let area = Rect::new(0, 0, 40, h);
    let mut buf = buffer(40, h);
    render_live(area, &mut buf, &state);
    let (cx, cy) = cursor_position(area, &state);
    let rendered = row(&buf, cy, 40);
    assert!(
        rendered.starts_with("❯ x"),
        "cursor row carries the box prompt, not the strip: {rendered:?}"
    );
    assert_eq!(cx, 3, "right after the typed text");
}

#[test]
fn live_height_adds_the_command_menu_band() {
    let closed = idle_height(&TextArea::from_text("hi"), 40, 24);
    let open = height_with_band(&TextArea::from_text("/"), 40, 24, MENU_MAX_ROWS);
    assert_eq!(open, closed + MENU_MAX_ROWS, "the menu band adds its rows");
}

#[test]
fn live_height_grows_with_the_queue() {
    let mut state = App::new();
    state.begin_stream();
    let without = live_height(&state.editor.input, 40, 24, true, 1, 0, 0, 0, 0, 0, 0);
    state.composer.queued.push_back(batch(&["world"]));
    let q = queued_rows(&state, 40);
    let with = live_height(&state.editor.input, 40, 24, true, 1, 0, q, 0, 0, 0, 0);
    assert_eq!(with, without + q, "the queue grows the region by its rows");
    assert_eq!(q, 2, "one short queued message and its target-turn label");
}

#[test]
fn live_height_adds_the_footer_row() {
    let ta = TextArea::from_text("hi");
    assert_eq!(
        height_with_footer(&ta, 40, 24),
        idle_height(&ta, 40, 24) + 1,
        "the footer adds its row at the very bottom"
    );
}

#[test]
fn live_height_reserves_exactly_one_row_for_the_toast() {
    let mut state = App::new();
    let without = idle_height(&state.editor.input, 60, 24);
    state.show_toast("hi", ToastKind::Info);
    let with = height_with_toast(&state.editor.input, 60, 24, toast_rows(&state));
    assert_eq!(with, without + 1, "the toast adds exactly one row");
}

#[test]
fn render_pipeline_survives_extreme_terminal_sizes() {
    // 所有换行宽度都会夹到至少 1，窄或矮的终端因此平滑降级而不是 panic；
    // 这里把同一性质锁定在整条纯函数管线上——实时区、光标、滚屏提交、
    // 尺寸变化的尾部重绘，以及 Ctrl+O 覆盖层——覆盖所有难缠的尺寸，
    // 包括宽 CJK 与 emoji。（真实尺寸变化的终端部分由冒烟测试覆盖：
    // Phase 17。）
    let widths = [0u16, 1, 2, 3, 4, 5, 8, 13, 34, 80, 120];
    let heights = [1u16, 2, 3, 4, 5, 8, 12, 24, 48];
    for (state, app) in &sweep_apps() {
        for &w in &widths {
            for &h in &heights {
                let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    // 对应 main.rs::draw
                    let lh = pipeline_height(app, w, h);
                    let area = Rect::new(0, 0, w, lh.clamp(1, h.max(1)));
                    let mut buf = Buffer::empty(area);
                    render_live(area, &mut buf, app);
                    let _ = cursor_position(area, app);
                    // 对应 main.rs::repaint_conversation
                    let _ = repaint_lines(
                        &app.conversation.history,
                        w,
                        usize::from(h),
                        &PathDisplay::VERBATIM,
                        true,
                    );
                    // 对应流式提交路径
                    if let Some(text) = app.streaming_text() {
                        let mut render = StreamRender::new();
                        let _ = render.commit(text, w);
                        let _ = render.finish(text, w);
                    }
                    // 对应 Ctrl+O 覆盖层
                    let screen = Rect::new(0, 0, w, h);
                    let mut overlay = Buffer::empty(screen);
                    render_tool_view(screen, &mut overlay, app, &transcript_lines(app, w));
                    let _ = tool_view_max_scroll(app, w, h);
                }));
                assert!(
                    run.is_ok(),
                    "render pipeline panicked: state={state} width={w} height={h}"
                );
            }
        }
    }
}

#[test]
fn the_search_cursor_clamps_inside_a_narrow_terminal() {
    let state = searching(&["git status"], "a very very long query indeed");
    let h = height_with_footer(&state.editor.input, 20, 24);
    let area = Rect::new(0, 0, 20, h);
    let (x, _) = cursor_position(area, &state);
    assert!(x < 20, "clamped inside the width");
}

#[test]
fn all_failed_picker_height_covers_each_error_row() {
    let mut state = App::new();
    state.open_model_picker("x");
    state.begin_model_load(2);
    state.add_model_error("OpenRouter", "HTTP 500");
    state.add_model_error("Agent Zero API", "HTTP 401");
    // 占位页的外框——横线、标题、副标题、空行、搜索、空行、横线（共 7
    // 行）——再加 2 行错误 = 9。
    assert_eq!(model_picker_height(&state, 74, 40), Some(9));
}

#[test]
fn model_picker_height_covers_the_chrome_plus_list() {
    let mut state = App::new();
    state.open_model_picker("a");
    state.set_models(three_models());
    // 10 行外框 + 3 行列表。
    assert_eq!(model_picker_height(&state, 74, 40), Some(13));
    // 终端比整页矮时，取能放下的那一级（`compact_page`）：8 行终端上，
    // 即去掉溢出槽位对的 7 行页面。
    assert_eq!(model_picker_height(&state, 74, 8), Some(7));
    // 占位状态（仍在加载、尚无模型）会去掉计数行和名字行：塌缩后 7 行
    // 外框 + 1 行占位 = 8。
    state.open_model_picker("a");
    assert_eq!(model_picker_height(&state, 74, 40), Some(8));
    // 选择器关闭时为 None。
    state.close_model_picker();
    assert_eq!(model_picker_height(&state, 74, 40), None);
}

#[test]
fn key_onboarding_height_covers_both_steps() {
    let mut state = login_app_provider();
    // Provider 步骤：8 行外框（含两行提示，无标题）+ 2 行 provider。
    assert_eq!(key_onboarding_height(&state, 74, 40), Some(10));
    // 夹到终端高度以内。
    assert_eq!(key_onboarding_height(&state, 74, 6), Some(6));
    // 密钥步骤：固定高度。
    state.overlays.key_onboarding.as_mut().unwrap().step = KeyStep::Key;
    assert_eq!(key_onboarding_height(&state, 74, 40), Some(LOGIN_KEY_ROWS));
    // 关闭时为 None。
    state.close_key_onboarding();
    assert_eq!(key_onboarding_height(&state, 74, 40), None);
}

#[test]
fn the_model_picker_reserves_the_running_tool_strip_above_it() {
    // 用户报告：回合中打开 `/model` 会让 spinner 状态行和运行中工具的活动
    // 单元格消失——选择器占用了 *整个* 区域，而它本应只替换输入区。现在
    // 它遵循 ↓ 管理带的规则（`docs/tools/background.md`）：流式条在选择器
    // 自身边框之上保留自己的行。
    let mut state = App::new();
    state.begin_stream();
    state.start_tool(
        "Bash",
        "for i in $(seq 1 100); do echo $i; sleep 1; done",
        None,
    );
    state.open_model_picker("a");
    state.set_models(three_models());
    let preview = preview_rows(&state, 74);
    assert!(preview > 0, "the running tool previews mid-turn");
    let strip = preview + GAP_ROWS + STATUS_ROWS + STATUS_GAP_ROWS;
    // 10 行外框 + 3 行列表，叠在流式条之上。
    assert_eq!(
        model_picker_height(&state, 74, 40),
        Some(strip + 13),
        "the picker keeps the streaming strip above its own frame"
    );
    // 排队的后续消息和提示条也搭在流式条上——与输入区路径预留的是同一
    // 批行。
    state.composer.queued.push_back(batch(&["and then this"]));
    state.show_toast("Switched model to kimi-k3", ToastKind::Info);
    let extra = queued_rows(&state, 74) + toast_rows(&state);
    assert!(extra > 0);
    assert_eq!(
        model_picker_height(&state, 74, 40),
        Some(strip + extra + 13)
    );
    // 与所有区域一样夹到终端高度以内。
    assert_eq!(model_picker_height(&state, 74, 8), Some(8));
    // 重新空闲后（回合结束、工具解析、提示与队列都消失），选择器独自
    // 存在——回到旧几何，没有多余的流式条行。
    state.composer.queued.clear();
    state.clear_toast();
    state.end_tool("done", true);
    state.finish_stream();
    state.end_turn(1);
    assert_eq!(model_picker_height(&state, 74, 40), Some(13));
}

#[test]
fn the_login_flow_reserves_the_strip_above_it() {
    // `/login` 因与 `/model` 相同的原因可在回合中打开，所以它上方同样保留
    // 流式条——这里是一行流式回复预览。
    let mut state = login_app_provider();
    state.begin_stream();
    state.push_chunk("let me look that up");
    let preview = preview_rows(&state, 74);
    assert_eq!(preview, 1, "a streaming reply previews its last row");
    let strip = preview + GAP_ROWS + STATUS_ROWS + STATUS_GAP_ROWS;
    // Provider 步骤：8 行外框 + 2 行 provider，叠在流式条之上。
    assert_eq!(key_onboarding_height(&state, 74, 40), Some(strip + 10));
    // 密钥步骤高度固定——同样叠在这条流式条之上。
    state.overlays.key_onboarding.as_mut().unwrap().step = KeyStep::Key;
    assert_eq!(
        key_onboarding_height(&state, 74, 40),
        Some(strip + LOGIN_KEY_ROWS)
    );
    // 与所有区域一样夹到终端高度以内。
    assert_eq!(key_onboarding_height(&state, 74, 6), Some(6));
    // 空闲时只剩这套流程本身。
    state.finish_stream();
    state.end_turn(1);
    assert_eq!(key_onboarding_height(&state, 74, 40), Some(LOGIN_KEY_ROWS));
}

#[test]
fn a_squeezed_region_keeps_the_picker_whole_and_drops_strip_rows() {
    // 终端装不下两者时，带区遵循：用户正在输入的那个视图保持完整高度，
    // 上方的流式条被压缩（`view_split` 里的 `Length`/`Min(0)` 拆分）——
    // 绝不能反过来，否则选择器的搜索行会被切掉在底部之外。
    let mut state = App::new();
    state.begin_stream();
    state.start_tool("Bash", "sleep 100", None);
    state.open_model_picker("a");
    state.set_models(three_models());
    let picker = 13; // 10 chrome + 3 list rows
    let search_row = 4; // rule, title, subtitle, gap, then the search line
    let term = 14; // shorter than the strip (4) + picker (13) would want…
    state
        .composer
        .queued
        .push_back(batch(&["a queued follow-up"]));
    assert!(
        model_picker_height(&state, 60, 40).unwrap() > term,
        "the unclamped region really is taller than this terminal"
    );
    let h = model_picker_height(&state, 60, term).unwrap();
    assert_eq!(h, term, "clamped to the terminal");
    let mut buf = buffer(60, h);
    render_live(buf.area, &mut buf, &state);
    let rows: Vec<String> = (0..h).map(|y| row(&buf, y, 60)).collect();
    assert!(
        rows[usize::from(h - picker)].starts_with('─'),
        "the picker's top rule sits {picker} rows up from the bottom: {rows:?}"
    );
    assert!(
        rows[usize::from(h - picker) + search_row].contains('❯'),
        "…so its search line is on screen: {rows:?}"
    );
    assert!(
        rows.last().unwrap().starts_with('─'),
        "…and its bottom rule is the region's last row: {rows:?}"
    );
}

#[test]
fn a_squeezed_pickers_strip_drops_preview_rows_not_the_status_line() {
    // 压缩的另一半：流式条如何处理剩下的行。一个很高的成形表格会索要
    // 全部行数，画在预览槽下方的状态行于是掉出了自己流式条的底部。
    // `render_strip_above` 会把预览放进 `view_split` 实际留下的行里，与
    // 输入区里 `preview_budget` 的次序一致（`docs/ui/table-streaming.md`）。
    let mut state = table_app(30);
    state.set_status_times(Duration::from_secs(9), None);
    state.open_model_picker("a");
    state.set_models(three_models());
    let (width, term) = (60u16, 20u16);
    let h = model_picker_height(&state, width, term).unwrap();
    assert_eq!(h, term, "the region really is clamped to the terminal");
    let mut buf = buffer(width, h);
    let preview: Vec<Line<'static>> = (0..30)
        .map(|i| Line::from(format!("table row {i}")))
        .collect();
    state.set_stream_preview_rows(30);
    render_live_with_preview(buf.area, &mut buf, &state, Some(&preview));
    let rows: Vec<String> = (0..h).map(|y| row(&buf, y, width)).collect();
    assert!(
        rows.iter().any(|r| r.contains("Working…")),
        "the turn's status line survives the squeeze: {rows:?}"
    );
    assert!(
        rows.iter().any(|r| r.contains("table row 29")),
        "…and the preview tail-follows into what is left: {rows:?}"
    );
}

#[test]
fn live_height_saturates_instead_of_overflowing_u16() {
    // 召回的多兆字节粘贴（数万个换行行）加上回合中排队的同样文本，过去会
    // 让 u16 行数之和溢出，并在开启溢出检查的 dev 构建里 panic。
    let input = TextArea::from_text(&"x".repeat(170_000));
    let h = live_height(&input, 10, 24, true, 0, 0, 60_000, 0, 0, 1, 0);
    assert_eq!(h, 24, "clamped to the terminal height");
}

#[test]
fn the_manager_list_shows_title_count_rows_and_hints() {
    let mut state = App::new();
    for (i, cmd) in [
        "ping -c 100 x.com",
        "ping -c 100 facebook.com",
        "ping -c 100 google.com",
    ]
    .iter()
    .enumerate()
    {
        state.bg_started(&format!("bash_{}", i + 1), cmd, None, true, None);
    }
    state.open_background_view();
    let texts = background_text(&state, 74);
    let rule = "─".repeat(74);
    let expected = format!(
        "{rule}\n  Background\n  3 active shells\n\n  ❯ ping -c 100 x.com (running)\n    ping -c 100 facebook.com (running)\n    ping -c 100 google.com (running)\n\n  ↑/↓ to select · Enter to view · x to stop · Esc to close\n{rule}"
    );
    assert_eq!(texts.join("\n"), expected);
    assert_eq!(texts.len(), 10, "ten rows in all");
    // 高度辅助函数预留的行数恰好等于实际绘制的行数。
    assert_eq!(background_view_height(&state, 74, 40), Some(10));
}

#[test]
fn the_manager_details_page_shows_fields_and_the_output_box() {
    let mut state = App::new();
    state.bg_started("bash_1", "ping -c 120 x.com", None, true, None);
    for i in 1..=12 {
        state.bg_output("bash_1", &format!("64 bytes from x.com seq={i}\n"));
    }
    state.set_background_runtime("bash_1", Duration::from_secs(3));
    state.panels.background_view = Some(BackgroundView::Details {
        id: "bash_1".to_string(),
    });
    let texts = background_text(&state, 74);
    assert_eq!(
        texts[1..6].join("\n"),
        "  Shell details\n\n  Status:   running\n  Runtime:  3s\n  Command:  ping -c 120 x.com"
    );
    assert_eq!(texts[7], "  Output:", "the output box follows a gap");
    assert!(texts[8].starts_with("  ╭") && texts[8].ends_with('╮'));
    // 输入框贴住最后几行：seq=3..=12 填满它内部的 10 行。
    assert!(
        texts[9].contains("seq=3"),
        "the newest lines are at the tail: {texts:?}"
    );
    assert!(
        texts[18].contains("seq=12") && texts[19].starts_with("  ╰"),
        "{texts:?}"
    );
    assert!(texts[19].ends_with('╯'), "the output box closes: {texts:?}");
    assert_eq!(texts[20], "  Showing 10 lines");
    assert_eq!(texts[21], "");
    assert_eq!(
        texts[22],
        "  ← to go back · Esc/Enter/Space to close · x to stop"
    );
    assert_eq!(texts[23], "─".repeat(74), "the hints close the page");
    assert_eq!(
        background_view_height(&state, 74, 40),
        Some(texts.len() as u16)
    );
}

#[test]
fn the_details_page_humanizes_the_runtime_and_wraps_the_command() {
    // 用户报告后的修复（`docs/tools/background.md`）：长驻 shell 的 Runtime
    // 显示为 `2m 3s`（绝不再裸露 `123s`），长命令在值列下方换行而不是被
    // 截掉——高度辅助函数按真实宽度统计换行后的行数。
    let mut state = App::new();
    let long_cmd = "for i in $(seq 1 100); do echo tick $i; sleep 1; done \
                    && echo all done at the end";
    state.bg_started("b1", long_cmd, None, true, None);
    state.set_background_runtime("b1", Duration::from_secs(123));
    state.panels.background_view = Some(BackgroundView::Details {
        id: "b1".to_string(),
    });
    let texts = background_text(&state, 60);
    assert!(texts.iter().any(|t| t == "  Runtime:  2m 3s"), "{texts:?}");
    let lead = texts
        .iter()
        .position(|t| t.starts_with("  Command:  for i in"))
        .expect("the command field leads its first row");
    let follow = &texts[lead + 1];
    assert!(
        follow.starts_with("            "),
        "continuations align under the value column: {follow:?}"
    );
    let joined: String = texts.join(" ");
    assert!(
        joined.contains("all done at the end"),
        "the tail of the command survives — nothing truncated: {texts:?}"
    );
    assert_eq!(
        background_view_height(&state, 60, 40),
        Some(texts.len() as u16),
        "the reserved height counts the wrapped rows"
    );
}

#[test]
fn the_details_page_names_a_subagent_launcher() {
    // 子 agent 启动的 shell 会注明来源——`From:` 字段
    // （`docs/agents/agent-tool.md`）。
    let mut state = App::new();
    state.bg_started(
        "b1",
        "sleep 60",
        None,
        true,
        Some(zeroth_model::background::BgOrigin {
            agent_id: "a1".into(),
            agent_type: "general-purpose".into(),
        }),
    );
    state.panels.background_view = Some(BackgroundView::Details {
        id: "b1".to_string(),
    });
    let texts = background_text(&state, 74);
    assert!(
        texts
            .iter()
            .any(|t| t == "  From:     general-purpose agent"),
        "the launcher names its origin: {texts:?}"
    );
}

#[test]
fn the_manager_band_reserves_the_running_tool_strip_above_it() {
    // 用户报告（`docs/tools/background.md`）：前台工具运行时打开 ↓ 管理器，
    // 会吞掉该工具的活动单元格——带区替换了整个区域，连流式条一并覆盖。
    // 现在预留高度会把流式条的行（运行单元格 + 空行 + 状态 + 空行）留在
    // 带区自身各行的上方，与输入区路径预留的完全一致。
    let mut state = App::new();
    state.bg_started("bash_1", "sleep 100", None, true, None);
    state.begin_stream();
    state.start_tool(
        "Bash",
        "for i in $(seq 1 100); do echo $i; sleep 1; done",
        None,
    );
    state.open_background_view();
    let band = background_view_lines(&state, 74).len() as u16;
    let preview = preview_rows(&state, 74);
    assert!(preview > 0, "the running tool previews mid-turn");
    let strip = preview + GAP_ROWS + STATUS_ROWS + STATUS_GAP_ROWS;
    assert_eq!(
        background_view_height(&state, 74, 40),
        Some(strip + band),
        "the band keeps the streaming strip above its own lines"
    );
    // 与所有区域一样夹到终端高度以内。
    assert_eq!(background_view_height(&state, 74, 8), Some(8));
    // 重新空闲后（回合结束、工具解析），只剩带区本身——回到旧几何，没有
    // 多余的流式条行。
    state.end_tool("done", true);
    state.finish_stream();
    state.end_turn(1);
    assert_eq!(background_view_height(&state, 74, 40), Some(band));
}

// --- 终端尺寸扫描 ---

/// 混合宽度压力文本：普通文字、宽 CJK、emoji，以及一个无法折断的超长
/// token，让扫描覆盖每个换行分支。
const SWEEP_TEXT: &str = "The quick brown fox 世界你好 mixes wide CJK with \
    emoji 🎉🎊 and averyveryverylongunbreakabletokenthatmusthardbreak too.";

/// 每个实时区特性各配一个忙碌的 `App`，让扫描在一段共享的已完成历史上
/// （消息、工具调用、摘要、会话页脚）跑遍所有依赖宽度的渲染路径。
fn sweep_apps() -> Vec<(&'static str, App)> {
    let base = || {
        let mut state = App::new();
        state.set_session_info("dummy_model_name", "~/repo/some/longish/path");
        state.record_user_message("first message with CJK 世界 and emoji 🎉");
        state.record_system_message("help text\nwith a second line");
        state.begin_stream();
        state.push_chunk("text before the tool call. ");
        state.start_tool("read_file", "src/app.rs with a long argument string", None);
        state.end_tool(SWEEP_TEXT, true);
        state.push_chunk(SWEEP_TEXT);
        state.finish_stream();
        state.end_turn(3);
        state
    };
    let streaming = || {
        let mut state = base();
        state.begin_stream();
        state.push_chunk(SWEEP_TEXT);
        state.set_status_times(Duration::from_secs(7), None);
        state
    };
    let tool = {
        let mut state = base();
        state.begin_stream();
        state.push_chunk("before tool ");
        state.start_tool("write_file", SWEEP_TEXT, None);
        state.set_status_times(Duration::from_secs(7), Some(Duration::from_secs(2)));
        state
    };
    let queued = {
        let mut state = streaming();
        state
            .composer
            .queued
            .push_back(batch(&["queued one with CJK 世界"]));
        state
    };
    let menu = {
        let mut state = base();
        state.editor.input = TextArea::from_text("/");
        state.command_menu = Some(zeroth_app::app::CommandMenu::new(0));
        state
    };
    let shortcuts = {
        let mut state = base();
        state.shortcuts_open = true;
        state
    };
    let draft = {
        let mut state = base();
        state.editor.input = TextArea::from_text(&format!("{SWEEP_TEXT}\n{SWEEP_TEXT}"));
        state
    };
    let file_picker = {
        // 打开一个 `@` 选择器，其查询命中的字符深藏在一条长混合宽度路径
        // 里，窄宽度会先截掉它们，于是 `file_menu_row` 的截断与匹配 span
        // 分组也一并被扫到。带区根据查询决定哪些字符加粗，命中的字节位置
        // 是 0、1、2、23、26、42、52、57——依次为 `s`、`r`、`c`、`世`、
        // `界`、`🎉`、`a`、`l`，后五个落在窄截断之外——而输入区依旧保持
        // 扫描一贯的普通 `@src`。
        let long = "src/some/deeply/nested/世界 with spaces/🎉emoji/averylongfilename.rs";
        let mut state = base();
        state.editor.input = TextArea::from_text("@src");
        state.overlays.file_search = Some(FileSearch {
            selected: 0,
            query: "src世界🎉al".into(),
            matches: vec![matched("src/app.rs", 10), matched(long, 5)],
            waiting: false,
            truncated: false,
        });
        state
    };
    vec![
        ("menu", menu),
        ("idle", base()),
        ("file_picker", file_picker),
        ("streaming", streaming()),
        ("shortcuts", shortcuts),
        ("tool", tool),
        ("queued", queued),
        ("draft", draft),
    ]
}

/// 一个高亮靠近底部、位于矮区域里的 hooks 事件列表。
fn hooks_overflow_app() -> App {
    let mut state = App::new();
    state.open_hooks_menu(HooksOverview::from_file(&HooksFile::default()), None, true);
    let menu = state.menus.hooks_menu.as_mut().expect("open");
    menu.level = zeroth_app::app::HooksLevel::Events {
        selected: menu.overview.events.len() - 1,
    };
    state
}

#[test]
fn the_menu_cursor_seat_follows_a_bottom_anchored_body() {
    // 比区域更高的 hooks 列表会贴底（`docs/ui/view-flow.md`）：操作行——
    // 以及隐藏光标所坐的 `❯`——位于页面末尾，落在实际绘制的尾部之内。
    // 座位必须减去绘制时跳过的那些行，而不能因为标记的 *页面* 行超出区域
    // 就退回最远的角落。
    let state = hooks_overflow_app();
    let (width, height) = (60u16, 8u16);
    let lines = crate::ui::hooks_view_lines(&state, width);
    let skip = lines.len() - usize::from(height);
    assert!(skip > 0, "the review overflows the region");
    let marker_at = hooks_marker_row(&lines);
    assert!(marker_at >= skip, "the marker sits inside the painted tail");
    let area = Rect::new(0, 0, width, height);
    let (x, y) = cursor_position(area, &state);
    let expected_row = (marker_at - skip) as u16;
    assert_eq!(
        (x, y),
        (2, expected_row),
        "the seat lands on the painted ❯ row"
    );
}

#[test]
fn a_marker_less_menu_page_seats_the_cursor_after_its_closing_hint() {
    let width = 76u16;
    let mut state = App::new();
    state.open_hooks_menu(HooksOverview::from_file(&HooksFile::default()), None, true);
    state.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)); // the first event
    let height = crate::ui::hooks_menu_height(&state, width, 60).unwrap();
    let mut buf = buffer(width, height);
    render_hooks_menu(buf.area, &mut buf, &state);
    assert!(
        (0..height).all(|y| !row(&buf, y, width).trim_start().starts_with('❯')),
        "nothing configured, nothing highlighted"
    );
    let closing = (0..height).find(|&y| row(&buf, y, width).contains(HOOKS_DETAIL_HINT));
    let hint_row = closing.expect("the hookless page closes on its Esc hint");
    let after_hint = (cols(MODEL_INDENT) + cols(HOOKS_DETAIL_HINT)) as u16;
    assert_eq!(cursor_position(buf.area, &state), (after_hint, hint_row));
}

#[test]
fn a_menu_whose_marker_scrolled_off_seats_on_the_painted_hint_before_the_corner() {
    // 贴底时，高亮的 `❯` 可能被滚进已流走的顶部，而收尾提示仍然可见：
    // 此时座位取提示行——无标记规则，两种情况共用一个回退——只有连提示都
    // 画不下的区域才保留最远角落。
    let state = hooks_overflow_app();
    let width = 60u16;
    let lines = crate::ui::hooks_view_lines(&state, width);
    let marker_at = hooks_marker_row(&lines);
    let hint_at = lines
        .iter()
        .rposition(|l| plain(l).contains(HOOKS_HINT))
        .expect("the closing hint row");
    assert!(marker_at < hint_at, "the actions sit above the hint");
    // 区域恰好容纳提示及其后内容：`❯` 在已流走的顶部，提示就是实际绘制
    // 正文的第一行。
    let height = u16::try_from(lines.len() - hint_at).unwrap();
    let area = Rect::new(0, 0, width, height);
    let after_hint = (cols(MODEL_INDENT) + cols(HOOKS_HINT)) as u16;
    assert_eq!(
        cursor_position(area, &state),
        (after_hint, 0),
        "the painted hint, not the corner"
    );
    // 屏幕上只剩底线：除了那个角落已无处可坐。
    let area = Rect::new(0, 0, width, 1);
    assert_eq!(
        cursor_position(area, &state),
        (width - 1, 0),
        "the corner is the last resort"
    );
}

// --- 覆盖层的光标座位（Ctrl+O / Ctrl+D，docs/ui/tool-view-performance.md） ---

#[test]
fn overlay_cursor_seat_sits_just_after_the_last_glyph() {
    // 覆盖层从不 *显示* 光标，但带光标移动动画的终端仍会朝它所在的位置
    // 做动画——而整屏单元格绘制过去会把它留在空白的右下角。现在座位定在
    // 画面最后一个非空白字符之后，跳转因此落在文字上。
    let mut buf = buffer(20, 4);
    buf.set_string(0, 2, " q/esc to quit", Style::default());
    buf.set_string(0, 0, "title", Style::default());
    assert_eq!(overlay_cursor_seat(&buf), (14, 2));
}

#[test]
fn overlay_cursor_seat_clamps_inside_the_frame() {
    // 顶到边缘的行，座位停在它的最后一列……
    let mut buf = buffer(6, 2);
    buf.set_string(0, 1, "abcdef", Style::default());
    assert_eq!(overlay_cursor_seat(&buf), (5, 1));
    // ……空画面则把它停在原点。
    assert_eq!(overlay_cursor_seat(&buffer(6, 2)), (0, 0));
}

#[test]
fn overlay_cursor_seat_steps_over_a_wide_glyph() {
    // 结尾的 emoji 占两列；座位落在两列之后，绝不落在影子格上。
    let mut buf = buffer(10, 1);
    buf.set_string(0, 0, "a🔥", Style::default());
    assert_eq!(overlay_cursor_seat(&buf), (3, 0), "columns, not bytes");
}

#[test]
fn the_transcript_overlay_seats_the_cursor_after_its_quit_hint() {
    // Ctrl+O 翻页器的最后文字是收尾提示 “ q/esc/ctrl+o to quit”——座位
    // 就在 "quit" 之后（用户可见的修复：光标动画跳进那段文字，而不是
    // 跳向虚无）。
    let state = App::new();
    let lines = transcript_lines(&state, 60);
    let (buf, (x, y)) = overlay_seat(60, 12, |area, buf| {
        render_tool_view(area, buf, &state, &lines);
    });
    let hint = " q/esc/ctrl+o to quit";
    let seat_line = row(&buf, y, 60);
    assert!(
        seat_line.starts_with(hint),
        "the seat row is the closing hint: {seat_line:?}"
    );
    assert_eq!(usize::from(x), hint.len(), "the seat sits right after it");
}

#[test]
fn the_context_overlay_seats_the_cursor_after_its_quit_hint() {
    // Ctrl+D 是翻页器的兄弟：同样的外框，自己的收尾提示——其中还带有 Tab
    // 翻页提示，因为 Tab 是分类器页面唯一的发现途径
    // （`docs/state/permissions.md`）。
    let state = App::new();
    let body = context_body(&state, 60);
    let (buf, (x, y)) = overlay_seat(60, 12, |area, buf| {
        render_context_view(area, buf, &state, &body);
    });
    let hint = " q/esc/ctrl+d to quit   tab for classifier context";
    assert_eq!(
        row(&buf, y, 60).trim_end(),
        hint,
        "the seat row is the closing hint"
    );
    assert_eq!(usize::from(x), hint.len(), "the seat sits right after it");
}

// --- 预览槽让位：输入区永远不会被挤掉
// （docs/ui/table-streaming.md 的 "The preview slot is budgeted"） ---

/// 一次流式回合，其前沿预览高 `rows` 行——一个成形中的表格，即所报问题
/// 需要的形状。
fn table_app(rows: u16) -> App {
    let mut state = App::new();
    state.begin_stream();
    state.push_chunk("| a | b |\n|---|---|\n| 1 | 2 |");
    state.set_stream_preview_rows(rows);
    state
}

#[test]
fn the_preview_budget_pays_the_band_before_the_preview() {
    // 所报问题：边界交给 `StreamRender::preview` 的上限按**固定**的外框
    // 预留计算，于是总把区域的全部余量花在成形表格上。之后打开调色板又
    // 索要终端并不存在的行，输入框就被挤没了。预算应是区域付清其余每一行
    // 之后剩下的部分——调色板的行因此从中扣除。
    let mut state = table_app(30);
    // 取一个低于封顶的终端，调色板的每一行才真的从预算里扣。
    let (width, height) = (51, 15);
    let bare = preview_budget(&state, width, height);
    state.editor.input = TextArea::from_text("/");
    state.command_menu = Some(zeroth_app::app::CommandMenu::new(0));
    let band = band_rows(&state, width);
    assert!(band > 0, "the palette is open");
    assert_eq!(
        preview_budget(&state, width, height),
        bare - band,
        "every band row comes off the preview's budget"
    );
    assert_eq!(
        stream_preview_max_rows(&state, width, height),
        usize::from(preview_budget(&state, width, height)),
        "the boundary's cap IS the budget — it never renders rows the strip \
         cannot reserve"
    );
}

#[test]
fn a_forming_table_under_the_palette_keeps_the_composer() {
    // 在纯几何上端到端验证：小终端上打开调色板、同时有一个很高的成形
    // 表格。修复前区域的行全给了流式条——`input.height == 0`，输入框从
    // 屏幕上消失直到回合结束——调色板也被截短。
    let mut state = table_app(30);
    let (width, height) = (51u16, 24u16);
    state.editor.input = TextArea::from_text("/");
    state.command_menu = Some(zeroth_app::app::CommandMenu::new(0));
    let band = band_rows(&state, width);
    let footer = footer_rows(&state, band);
    let preview = fitted_preview_rows(&state, width, height);
    let region = live_height(
        &state.editor.input,
        width,
        height,
        strip_has_status(&state),
        preview,
        task_rows(&state, width),
        queued_rows(&state, width),
        toast_rows(&state),
        band,
        footer,
        agent_list_rows(&state),
    );
    let [strip, band_area, input, _, _] = live_layout(
        Rect::new(0, 0, width, region),
        strip_has_status(&state),
        preview,
        task_rows(&state, width),
        queued_rows(&state, width),
        toast_rows(&state),
        band,
        footer,
        agent_list_rows(&state),
    );
    assert_eq!(
        input.height,
        INPUT_CHROME_ROWS + 1,
        "the box keeps its rules and text row"
    );
    assert_eq!(
        band_area.height, band,
        "the palette shows every row it built"
    );
    assert!(preview > 0, "the table still previews: {preview}");
    let strip_rows = preview + GAP_ROWS + STATUS_ROWS + STATUS_GAP_ROWS;
    assert_eq!(
        strip.height, strip_rows,
        "the strip took exactly the rows left over"
    );
    assert_eq!(
        preview, PREVIEW_MAX_ROWS,
        "the tall table previews up to its ceiling, not the whole screen"
    );
    let region_rows = strip.height + input.height + band_area.height + footer;
    assert_eq!(region_rows, region, "the region's rows still add up");
    assert!(
        region < height,
        "the live region stops short of the terminal: {region} of {height}"
    );
    assert!(
        height - region >= 1,
        "committed history keeps a viewport above it: {} rows",
        height - region
    );
    // 调色板本身也占行，所以这里只剩一行历史；没有带时（见
    // `the_preview_budget_pays_the_band_before_the_preview`）余量更大。
}

#[test]
fn a_tall_tool_queue_yields_to_the_composer_too() {
    // 同一类问题，只是没有表格：大型并行批次会预览每个调用的单元格
    // （`preview_tool_lines`，不设上限——只有边界的流式上限约束过预览）。
    // 在小终端上，它和成形表格一样把输入框挤出了屏幕。
    let mut state = App::new();
    state.begin_stream();
    let batch: Vec<zeroth_model::events::ToolCallSummary> = (1..=9)
        .map(|i| zeroth_model::events::ToolCallSummary {
            call_id: None,
            name: "Bash".to_string(),
            args: format!("sleep {i}"),
        })
        .collect();
    state.start_tool_batch(&batch);
    let (width, height) = (51u16, 24u16);
    let want = preview_rows(&state, width);
    assert!(
        want > height,
        "the batch really does want more rows than the terminal has: {want}"
    );
    // 活单元格不套用 `PREVIEW_MAX_ROWS`：一个调用的单元自带表头、折角与提示，
    // 按头部裁掉会连 `⎿ Writing … lines` 一起裁掉（`write_preview_memory` 钉住
    // 过）。放不下的行交给 `view_flow` 冻结进回滚区，而不是被丢掉。
    let preview = fitted_preview_rows(&state, width, height);
    assert!(
        preview > PREVIEW_MAX_ROWS,
        "a live batch is not cut to the text ceiling: {preview}"
    );
    assert!(
        preview < want,
        "but the screen still bounds it: {preview} < {want}"
    );
    // 真实管线交给区域的行数是 `live_height`；批次确实会占满小终端。
    let region = live_height(
        &state.editor.input,
        width,
        height,
        strip_has_status(&state),
        preview,
        0,
        0,
        0,
        0,
        footer_rows(&state, 0),
        0,
    );
    assert_eq!(
        region, height,
        "the batch legitimately fills a 24-row screen"
    );
    let [_, _, input, _, _] = live_layout(
        Rect::new(0, 0, width, region),
        strip_has_status(&state),
        preview,
        0,
        0,
        0,
        0,
        footer_rows(&state, 0),
        0,
    );
    assert_eq!(
        input.height,
        INPUT_CHROME_ROWS + 1,
        "the box survives a tall batch"
    );
}

#[test]
fn live_layout_never_evicts_the_box() {
    // 预算之下的兜底：无论外框索要多少，只要区域还有行，输入框就保住自己
    // 的下限（`LIVE_MIN_HEIGHT`）——过去比小终端还高的调色板会把行全占光。
    for height in LIVE_MIN_HEIGHT..24 {
        // 一个索要的行数远超这些终端容量的画面：在 3 行清单和 5 行排队之上
        // 放 40 行预览，再加上提示、8 行带区、页脚和两个 agent 的名单。
        let [strip, band, input, footer, agent] =
            live_layout(Rect::new(0, 0, 51, height), true, 40, 3, 5, 1, 8, 1, 2);
        assert_eq!(
            input.height, LIVE_MIN_HEIGHT,
            "box floor at height {height}"
        );
        let total = strip.height + input.height + band.height + footer.height + agent.height;
        assert_eq!(total, height, "rows still add up at height {height}");
    }
}

#[test]
fn live_rows_shares_one_set_of_counts_with_the_public_fit() {
    // `docs/architecture/input-latency.md` 的原因 3：`live_rows` 每帧只推导
    // 一次那八项计数。它的预览仍须等于公开的 fit，由各字段拼出的高度也须
    // 等于逐项相加的结果——共享的 `RowCounts` 因此无法偏离任一来源。
    use crate::ui::layout::{live_height_for, live_rows};

    let mut state = App::new();
    state.editor.input =
        TextArea::from_text("a draft that wraps across several rows at twenty columns");
    for (width, height) in [(20u16, 24u16), (80, 40), (8, 10)] {
        let rows = live_rows(&state, width, height);
        assert_eq!(
            rows.preview,
            fitted_preview_rows(&state, width, height),
            "the shared counts must fit the same preview at {width}x{height}"
        );
        let spelled_out = live_height(
            &state.editor.input,
            width,
            height,
            rows.has_status,
            rows.preview,
            rows.hang,
            rows.queued,
            rows.toast,
            rows.band,
            rows.footer,
            rows.agent,
        );
        assert_eq!(
            live_height_for(&state.editor.input, width, height, &rows),
            spelled_out,
            "LiveRows must be the same sum at {width}x{height}"
        );
    }
}
