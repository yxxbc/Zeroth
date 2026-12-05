use ratatui::buffer::{Buffer, Cell};
use ratatui::layout::{Position, Rect};
use ratatui::style::Style;

use super::{
    HEADLESS_SIZE, InlineViewport, OverlayPaint, keyboard_enhancement_disabled, overlay_paint,
    visible_cells,
};

#[test]
fn the_viewport_is_selected_by_value_and_a_typo_asks_for_nothing() {
    use super::{Viewport, viewport_value};
    // docs/ui/full-screen.md：两个具名模式名如其义，其他任何值都什么都不请求
    // ——它回落到默认值而不是报错，因此环境变量写错也不会让用户陷入困境。
    assert_eq!(viewport_value(Some("full")), Some(Viewport::Full));
    assert_eq!(viewport_value(Some(" FULL ")), Some(Viewport::Full));
    assert_eq!(viewport_value(Some("inline")), Some(Viewport::Inline));
    assert_eq!(viewport_value(Some(" INLINE ")), Some(Viewport::Inline));
    assert_eq!(viewport_value(Some("ful")), None);
    assert_eq!(viewport_value(Some("1")), None);
    assert_eq!(viewport_value(Some("yes")), None);
    assert_eq!(viewport_value(None), None);
}

#[test]
fn the_default_viewport_is_the_screen_owning_one() {
    // 产品决定（docs/ui/full-screen.md *Default decision*）：直接运行 `zeroth`
    // 独占屏幕；`--inline` 是回到内联模式的方式。
    use super::{DEFAULT_VIEWPORT, Viewport};
    assert_eq!(DEFAULT_VIEWPORT, Viewport::Full);
}

#[test]
fn a_headless_viewport_paints_nothing_and_keeps_nothing() {
    // docs/cli/headless.md：会话完整地运行于其上——每次绘制都是成功的空操作，
    // 提交在入队时即被丢弃，因此长时间运行永远不会堆积没人会看到的行。
    let mut term = InlineViewport::headless();
    assert!(term.is_headless());
    let (width, height) = HEADLESS_SIZE;
    assert_eq!(term.screen(), Rect::new(0, 0, width, height));
    term.insert_before(vec!["a committed row".into()]);
    assert!(
        term.pending.is_empty(),
        "nothing queued for a paint that never comes"
    );
    let app = crate::app::App::new();
    assert!(term.draw(5, |_, _| {}, &app).is_ok());
    assert!(term.reflow(vec!["row".into()], 5, |_, _| {}, &app,).is_ok());
    assert!(term.enter_overlay().is_ok());
    assert!(term.draw_overlay(|_, _| {}).is_ok());
    assert!(term.exit_overlay().is_ok());
    assert!(term.restore().is_ok());
    assert!(term.take_typeahead().is_empty());
}

/// 按每次整格绘制的方式，把 `line` 渲染进一个 `width` 宽的单行缓冲区，
/// 然后按发送顺序列出 [`visible_cells`] 实际会发给后端的单元，
/// 形式为 `(column, symbol)`。
fn drawn(line: &str, width: u16) -> Vec<(u16, String)> {
    let mut buf = Buffer::empty(Rect::new(0, 0, width, 1));
    buf.set_string(0, 0, line, Style::default());
    visible_cells(&buf.content, width as usize, Position::new(0, 0))
        .map(|(x, _, c)| (x, c.symbol().to_string()))
        .collect()
}

#[test]
fn visible_cells_skips_the_cells_shadowed_by_a_wide_glyph() {
    // 一个宽字符占用一个缓冲区单元，外加一个用于它在屏幕上覆盖的那一列的
    // 重置续接单元。发送这个续接单元会在字符之后一列的位置打印一个真正的
    // 空格（终端的游标已经前进了两列），使该行其余部分向右偏移——这正是
    // 含 emoji 的表格行错位并换行（“被截断”）的 bug。发送器必须跳过被
    // 遮蔽的单元，与 `Buffer::diff` 完全一致。
    assert_eq!(
        drawn("a🔥b", 6),
        vec![
            (0, "a".to_string()),
            (1, "🔥".to_string()),
            // 第 2 列是 🔥 的影子——终端自己会覆盖它。
            (3, "b".to_string()),
            (4, " ".to_string()),
            (5, " ".to_string()),
        ]
    );
}

#[test]
fn visible_cells_skips_the_shadow_of_every_wide_cluster_kind() {
    // CJK、一个 ZWJ 家庭序列，以及一个半角片假名浊点组合，按 ratatui 的
    // `CellWidth`（缓冲区重置续接单元时所用的度量）每个都占两列——因此
    // 每个都恰好遮蔽紧随其后的一个单元。
    for glyph in ["你", "👨\u{200D}👩\u{200D}👧\u{200D}👦", "ｶ\u{FF9E}"] {
        let out = drawn(&format!("{glyph}x"), 6);
        assert_eq!(out[0].1, glyph, "the cluster survives whole");
        assert_eq!(
            out[1],
            (2, "x".to_string()),
            "the next emitted cell sits AFTER the shadow: {glyph:?}"
        );
        assert!(
            !out.iter().any(|(x, _)| *x == 1),
            "the shadowed column is never emitted: {glyph:?}"
        );
    }
}

#[test]
fn visible_cells_emits_every_cell_of_a_narrow_row() {
    // 常见情形不受影响：全 ASCII 行的每个单元都按顺序发送，没有留给后端
    // `MoveTo` 跨过的空隙。
    assert_eq!(
        drawn("ab", 3),
        vec![
            (0, "a".to_string()),
            (1, "b".to_string()),
            (2, " ".to_string()),
        ]
    );
}

#[test]
fn back_to_back_wide_glyphs_each_skip_one_shadow() {
    // 两个相邻 emoji：第 1 列和第 3 列是影子，因此这一段绘制在 0 和 2——
    // 尾部的填充保留它自己的列。
    assert_eq!(
        drawn("✅✅x", 6),
        vec![
            (0, "✅".to_string()),
            (2, "✅".to_string()),
            (4, "x".to_string()),
            (5, " ".to_string()),
        ]
    );
}

#[test]
fn visible_cells_scrubs_then_redraws_a_vs16_shadow() {
    // 终端对带 VS16 的 emoji 呈现宽度意见不一，因此在把该字符画窄的终端上，
    // 被遮蔽的单元可能残留过时的屏幕内容。对于带 VS16 的宽字符，影子会
    // 先被发送——擦除该字符不会覆盖的部分——字符本身最后完整地绘制在
    // 它自己的列上。`Buffer::diff` 带有同样的针对性变通；其他所有宽字符簇
    // 仍保持普通的跳过（上文已断言）。
    assert_eq!(
        drawn("e⚠\u{FE0F}w", 6),
        vec![
            (0, "e".to_string()),
            (2, " ".to_string()),
            (1, "⚠\u{FE0F}".to_string()),
            (3, "w".to_string()),
            (4, " ".to_string()),
            (5, " ".to_string()),
        ],
        "the scrub space goes out before the glyph, the walk resumes after"
    );
}

#[test]
fn visible_cells_shadow_stays_in_its_row_and_the_origin_offsets() {
    // 跨过第 0 行末端的宽字符绝不能吞掉第 1 行的第一个单元，并且 blit 的
    // 区域偏移必须落在每个坐标上。
    let mut buf = Buffer::empty(Rect::new(0, 0, 4, 2));
    buf.set_string(0, 0, "ab🔥", Style::default());
    buf.set_string(0, 1, "cd", Style::default());
    let out: Vec<(u16, u16, &Cell)> = visible_cells(&buf.content, 4, Position::new(2, 5)).collect();
    let coords: Vec<(u16, u16)> = out.iter().map(|&(x, y, _)| (x, y)).collect();
    assert_eq!(
        coords,
        vec![(2, 5), (3, 5), (4, 5), (2, 6), (3, 6), (4, 6), (5, 6)],
        "row 0 drops only its shadowed column; row 1 emits in full"
    );
    assert_eq!(out[2].2.symbol(), "🔥");
    assert_eq!(
        out[3].2.symbol(),
        "c",
        "row 1 starts fresh — a shadow never crosses a row boundary"
    );
}

/// 由各行文本构建两个 `width` 宽的覆盖层帧。
fn frames(a: &[&str], b: &[&str], width: u16) -> (Buffer, Buffer) {
    let build = |rows: &[&str]| {
        let mut buf = Buffer::empty(Rect::new(0, 0, width, rows.len() as u16));
        for (y, row) in rows.iter().enumerate() {
            buf.set_string(0, y as u16, row, Style::default());
        }
        buf
    };
    (build(a), build(b))
}

#[test]
fn an_unchanged_overlay_frame_writes_nothing() {
    // 关键的修复（docs/ui/overlay-repaint.md）：终端一旦重写用户鼠标选择下方
    // 的单元，就会丢弃该选择，而覆盖层过去会在回合流式传输时每秒最多 120 次
    // 重新序列化屏幕上的每个单元——因此在回合结束前，Ctrl+O / Ctrl+D 中的
    // 文本无法复制。现在，完全相同的帧必须什么都不发送到线上。
    let (prev, next) = frames(&["hello", "world"], &["hello", "world"], 5);
    assert!(matches!(
        overlay_paint(Some(&prev), &next),
        OverlayPaint::Unchanged
    ));
}

#[test]
fn an_overlay_frame_emits_only_the_cells_that_changed() {
    // 一个流式传输的 Ctrl+O 会跟踪尾部，因此它实时的尾部确实在移动——
    // 但它上方的行（读者回滚并选择的位置）必须保持不变。
    let (prev, next) = frames(&["hello", "world"], &["hello", "WORLD"], 5);
    let OverlayPaint::Diff(updates) = overlay_paint(Some(&prev), &next) else {
        panic!("a changed frame diffs");
    };
    assert_eq!(updates.len(), 5, "only the second row's cells");
    assert!(
        updates.iter().all(|(_, y, _)| *y == 1),
        "row 0 is never rewritten, so a selection on it survives"
    );
}

#[test]
fn the_first_overlay_frame_paints_in_full() {
    // `enter_overlay` 会排队一次 Clear(All) 并丢弃基线：备用屏幕上
    // 没有可供 diff 的内容。
    let (_, next) = frames(&[], &["hello"], 5);
    assert!(matches!(overlay_paint(None, &next), OverlayPaint::Full));
}

#[test]
fn a_resized_overlay_paints_in_full() {
    // 模拟器在基线底下重排了备用屏幕——而且 `Buffer::diff` 无论如何都需要
    // 匹配的区域。（`resized` 同样必须回答的同尺寸情形在这里不可见：
    // 它会自行丢弃基线，从而落到上面的 `None` 分支。）
    let prev = Buffer::empty(Rect::new(0, 0, 5, 2));
    let next = Buffer::empty(Rect::new(0, 0, 8, 2));
    assert!(matches!(
        overlay_paint(Some(&prev), &next),
        OverlayPaint::Full
    ));
}

#[test]
fn an_overlay_diff_skips_the_cells_shadowed_by_a_wide_glyph() {
    // 每次整格绘制都遵循的宽字符规则（docs/ui/table-streaming.md
    // *Wide glyphs*）：发送影子单元会在字符之后一列打印它的空格，并使该行
    // 其余部分偏移。`Buffer::diff` 自己会跳过它们——这里断言 diff 路径
    // 继承了这一行为。
    let (prev, next) = frames(&["ab"], &["\u{1f525}b"], 3);
    let OverlayPaint::Diff(updates) = overlay_paint(Some(&prev), &next) else {
        panic!("a changed frame diffs");
    };
    assert!(
        !updates.iter().any(|(x, _, _)| *x == 1),
        "the shadowed column is never emitted: {updates:?}"
    );
}

#[test]
fn overlay_diff_drops_shadow_cells_overwriting_old_narrow_chars() {
    let (prev, next) = frames(&["abc"], &["你c"], 4);
    let OverlayPaint::Diff(updates) = overlay_paint(Some(&prev), &next) else {
        panic!("a changed frame diffs");
    };
    assert!(
        !updates.iter().any(|(x, _, _)| *x == 1),
        "shadow column of wide CJK char must not be emitted: {updates:?}"
    );
}

#[test]
fn overlay_diff_clears_wide_glyph_trailing_background_on_blank_row() {
    use ratatui::widgets::{Paragraph, Widget};
    let area = Rect::new(0, 0, 6, 1);
    let mut prev = Buffer::empty(area);
    Paragraph::new(vec![ratatui::text::Line::from("语言  ").style(
        ratatui::style::Style::default().bg(ratatui::style::Color::DarkGray),
    )])
    .render(area, &mut prev);
    let next = Buffer::empty(area);
    let OverlayPaint::Diff(updates) = overlay_paint(Some(&prev), &next) else {
        panic!("a changed frame diffs");
    };
    let xs: Vec<u16> = updates.iter().map(|(x, _, _)| *x).collect();
    assert_eq!(
        xs,
        vec![0, 1, 2, 3, 4, 5],
        "clearing a wide-glyph row rendered by Paragraph must emit every column including former shadows"
    );
}

#[test]
fn overlay_diff_emits_wide_glyph_shifted_onto_former_shadow_column() {
    let (prev, next) = frames(&["语言"], &[" 你好"], 6);
    let OverlayPaint::Diff(updates) = overlay_paint(Some(&prev), &next) else {
        panic!("a changed frame diffs");
    };
    assert!(
        updates
            .iter()
            .any(|(x, _, c)| *x == 1 && c.symbol() == "你"),
        "wide char shifted into former shadow col 1 must be emitted: {updates:?}"
    );
    assert!(
        updates
            .iter()
            .any(|(x, _, c)| *x == 3 && c.symbol() == "好"),
        "wide char shifted into former shadow col 3 must be emitted: {updates:?}"
    );
}

#[test]
fn overlay_diff_scrubs_former_wide_shadow_when_wide_glyph_shifts_left() {
    let (prev, next) = frames(&[" 你好"], &["你好 "], 6);
    let OverlayPaint::Diff(updates) = overlay_paint(Some(&prev), &next) else {
        panic!("a changed frame diffs");
    };
    assert!(
        updates.iter().any(|(x, _, _)| *x == 4),
        "former trailing shadow col 4 of '好' must be scrubbed: {updates:?}"
    );
}

#[test]
fn keyboard_enhancement_is_on_by_default() {
    // 未设置（或值无法识别）时保持增强启用。
    assert!(!keyboard_enhancement_disabled(None));
    assert!(!keyboard_enhancement_disabled(Some("")));
    assert!(!keyboard_enhancement_disabled(Some("0")));
    assert!(!keyboard_enhancement_disabled(Some("false")));
    assert!(!keyboard_enhancement_disabled(Some("nope")));
}

#[test]
fn truthy_env_values_disable_keyboard_enhancement() {
    assert!(keyboard_enhancement_disabled(Some("1")));
    assert!(keyboard_enhancement_disabled(Some("true")));
    assert!(keyboard_enhancement_disabled(Some("TRUE")));
    assert!(keyboard_enhancement_disabled(Some("yes")));
    assert!(keyboard_enhancement_disabled(Some("  Yes  ")));
}
