//! 只读 `/context` 页（`docs/architecture/context-usage.md`）的渲染测试。

use std::sync::Arc;

use super::*;
use crate::ui::context_usage_view::{allot_cells, context_usage_menu_rows};
use crate::ui::theme::{
    context_usage_color, context_usage_free_color, context_usage_full_color,
    context_usage_meter_color, context_usage_reserved_color, context_usage_warn_color,
    model_meta_color, model_selected_color,
};
use zeroth_app::app::ContextUsageRow;
use zeroth_model::context::ToolDefinition;
use zeroth_model::context_usage::Category;
use zeroth_model::events::TokenUsage;
use zeroth_model::types::count_tokens;

/// 足够容纳整页的终端尺寸。
const TALL: u16 = 200;

fn make_tool(name: &str, size: usize) -> ToolDefinition {
    ToolDefinition {
        name: name.to_string(),
        schema: "x".repeat(size),
    }
}

/// 带系统提示、七个内置工具的会话，再加一条消息与 `window`——页面已在它上面打开。
fn app_with_window(window: Option<u64>) -> App {
    let mut subject = with_session();
    subject.set_system_prompt(Some(
        "# System prompt\n\nBe terse.\n\n## Environment\n\nDate 2026-10-22".to_string(),
    ));
    subject.set_tool_definitions(Arc::from(vec![
        make_tool("bash", 6_000),
        make_tool("read", 3_000),
        make_tool("edit", 2_000),
        make_tool("write", 1_500),
        make_tool("agent", 1_200),
        make_tool("taskcreate", 900),
        make_tool("skill", 800),
    ]));
    subject.record_user_message("hello there");
    subject.set_context_window(window);
    subject.open_context_usage();
    subject
}

fn open_ui() -> App {
    app_with_window(Some(200_000))
}

/// 把高亮落在 `row` 上的页面。
fn highlight_row(subject: &mut App, row: ContextUsageRow) {
    subject.menus.context_usage.as_mut().expect("open").selected = row;
}

fn sheet_rows(subject: &App, width: u16) -> Vec<String> {
    context_usage_lines(subject, width, TALL)
        .iter()
        .map(|l| plain(l).trim_end().to_string())
        .collect()
}

fn contains_text(rendered: &[String], needle: &str) -> bool {
    rendered.iter().any(|t| t.contains(needle))
}

/// 该页中 `category` 的 token 数。
fn category_tokens(subject: &App, category: Category) -> usize {
    subject
        .menus
        .context_usage
        .as_ref()
        .expect("open")
        .breakdown
        .slice(category)
        .map_or(0, |slice| slice.tokens)
}

/// 窗口条：由色块组成的整行。
fn bar_line(subject: &App, width: u16) -> Line<'static> {
    context_usage_lines(subject, width, TALL)
        .into_iter()
        .find(|line| {
            let flat_text = plain(line);
            let flat_text = flat_text.trim();
            !flat_text.is_empty() && flat_text.chars().all(|c| matches!(c, '█' | '░' | '╱'))
        })
        .expect("the page has a window bar")
}

/// `bar` 中以 `colour` 绘制的 `glyph` 格数——某一类别的连续段。
fn cells_in(bar: &Line, tint: Color, glyph: char) -> usize {
    bar.spans
        .iter()
        .filter(|s| s.style.fg == Some(tint))
        .map(|s| s.content.chars().filter(|&c| c == glyph).count())
        .sum()
}

/// `tokens` 在一根代表 `whole`、共 `cells` 格的条上值多少格：按占比四舍五入，
/// 只要不为零就至少一格。
fn fair_share(category_tokens: usize, whole: u64, cells: usize) -> usize {
    if category_tokens == 0 {
        return 0;
    }
    ((category_tokens as f64 * cells as f64 / whole as f64).round() as usize).max(1)
}

/// 约 2k token 的对话，用来把 Messages 类别撑大。
fn bulky_message() -> String {
    "the context window fills as the conversation grows ".repeat(250)
}

/// 打开用量上报：一帧，像主循环那样在回合中途应用。
fn record_usage(subject: &mut App, usage: TokenUsage) {
    subject.begin_stream();
    subject.apply_usage(&usage);
}

// ===== 外框 =====

#[test]
fn closed_builds_nothing() {
    assert!(context_usage_lines(&with_session(), 80, TALL).is_empty());
    assert_eq!(context_usage_height(&with_session(), 80, 200), None);
}

#[test]
fn the_page_is_framed_with_its_title_subtitle_bar_legend_usage_and_hint() {
    let subject = open_ui();
    let rendered = sheet_rows(&subject, 100);
    assert!(
        rendered.first().is_some_and(|t| t.starts_with('─')),
        "top rule"
    );
    assert!(
        rendered.last().is_some_and(|t| t.starts_with('─')),
        "bottom rule"
    );
    let total = format_token_count(
        subject
            .menus
            .context_usage
            .as_ref()
            .unwrap()
            .breakdown
            .total(),
    );
    for expect in [
        "Context usage",
        &format!("dummy_model_name · ≈{total} of 200k tokens ("),
        "System prompt",
        "System tools",
        "Messages",
        "Free space",
        "Auto-compact",
        "Last request",
        "no usage reported yet",
        "↑↓ select  ctrl+d raw context  esc close",
    ] {
        assert!(
            contains_text(&rendered, expect),
            "{expect:?} is on the page: {rendered:?}"
        );
    }
    let painted = context_usage_lines(&subject, 100, TALL);
    assert!(
        wears_the_title_dress(&painted[1]),
        "the title opens the page in the pages' title dress"
    );
}

#[test]
fn the_frame_hugs_its_content_at_every_width_and_height() {
    // 两条框线都在的页面紧贴它们；矮到已经舍掉一条框线时，留下的那条
    // 也绝不被空行贴住。
    let mut subject = open_ui();
    let rows = subject.context_usage_rows();
    for width in [40u16, 60, 80, 120] {
        for row in [rows[0], rows[rows.len() - 1]] {
            highlight_row(&mut subject, row);
            for height in 1..=40u16 {
                let what = format!("width {width} height {height} {row:?}");
                let sheet = context_usage_lines(&subject, width, height);
                let rendered: Vec<String> = sheet
                    .iter()
                    .map(|line| plain(line).trim_end().to_string())
                    .collect();
                let rule =
                    |flat_text: Option<&String>| flat_text.is_some_and(|t| t.starts_with('─'));
                if rule(rendered.first()) && rule(rendered.last()) {
                    assert_frame_hugs_content(&what, &sheet);
                    continue;
                }
                let blank = |flat_text: Option<&String>| flat_text.is_some_and(String::is_empty);
                assert!(
                    !(rule(rendered.first()) && blank(rendered.get(1))),
                    "{what}: a blank row hugs the top rule: {rendered:#?}"
                );
                assert!(
                    !(rule(rendered.last()) && blank(rendered.iter().rev().nth(1))),
                    "{what}: a blank row hugs the bottom rule: {rendered:#?}"
                );
            }
        }
    }
}

#[test]
fn no_page_is_wider_than_the_terminal() {
    let mut subject = open_ui();
    record_usage(
        &mut subject,
        TokenUsage {
            input: 38_100,
            output: 1_200,
            cached: 31_600,
            cache_write: 2_100,
            reasoning: 0,
        },
    );
    let rows = subject.context_usage_rows();
    for width in (2u16..12).chain((12..=130).step_by(3)) {
        for row in &rows {
            highlight_row(&mut subject, *row);
            for height in [TALL, 18, 9, 5, 2] {
                for line in context_usage_lines(&subject, width, height) {
                    assert!(
                        crate::ui::wrap::cols(&plain(&line)) <= width as usize,
                        "width {width} {row:?}: {:?} overflows",
                        plain(&line)
                    );
                }
            }
        }
    }
}

// ===== 窗口条 =====

#[test]
fn allot_cells_shares_the_cells_by_size_and_never_loses_one() {
    assert_eq!(allot_cells(&[50, 50], 10, None), [5, 5]);
    assert_eq!(allot_cells(&[30, 60, 10], 20, None), [6, 12, 2]);
    // 每个尺寸各得自己的占比（各 10 格里的 3.3，四舍五入）；剩下的那格
    // 有富余时归富余，否则归最长的一段——并列时取靠后的。
    assert_eq!(allot_cells(&[1, 1, 1], 10, Some(1)), [3, 4, 3]);
    assert_eq!(allot_cells(&[1, 1, 1], 10, None), [3, 3, 4]);
    // 只要不为零就分到一格，由最长的一段让出。
    assert_eq!(allot_cells(&[1, 999], 10, None), [1, 9]);
    assert_eq!(allot_cells(&[0, 10, 0], 5, None), [0, 5, 0]);
    // 尺寸比格子多：谁都不保证有格，四舍五入多出的部分从最长一段扣回——
    // 并列时取靠后的。
    assert_eq!(allot_cells(&[1, 1, 1], 2, None), [1, 1, 0]);
    assert_eq!(allot_cells(&[], 5, None), Vec::<usize>::new());
    assert_eq!(allot_cells(&[0, 0], 5, Some(0)), [0, 0]);
    assert_eq!(allot_cells(&[3, 7], 0, Some(1)), [0, 0]);
    for (sizes, cells) in [
        (
            vec![161u64, 11_900, 1_100, 433, 21_200, 143_600, 20_000],
            76,
        ),
        (vec![5, 5, 5, 5, 5, 5, 5, 5], 7),
        (vec![1, 1_000_000], 3),
        (vec![1, 1, 1, 1, 1, 1, 1, 1, 1, 1], 3),
    ] {
        for slack in [None, Some(0), Some(sizes.len() - 2)] {
            assert_eq!(
                allot_cells(&sizes, cells, slack).iter().sum::<usize>(),
                cells,
                "{sizes:?} into {cells}, slack {slack:?}"
            );
        }
    }
}

#[test]
fn a_run_is_its_own_share_however_many_slivers_sit_before_it() {
    // 被报告的页面：80 格条上开 1M 窗口，对话前有六条细缝。每条细缝的
    // 可见格都出自空闲空间，对话因此保住其 75.1k token 应得的六格——从前
    // 它要自己为每条细缝买单，从第一条消息起只占一格，直到把它们全长大
    // 过去。
    let window = 1_048_576u64;
    let threshold = window * 9 / 10;
    let slivers = [122u64, 3_200, 6_700, 404, 117, 102];
    let messages = 75_100;
    let used = slivers.iter().sum::<u64>() + messages;
    let mut sizes = slivers.to_vec();
    sizes.extend([messages, threshold - used, window - threshold]);
    assert_eq!(
        allot_cells(&sizes, 80, Some(7)),
        [1, 1, 1, 1, 1, 1, 6, 60, 8]
    );
}

#[test]
fn the_free_space_takes_up_the_rounding_beside_a_longer_run() {
    // 越过窗口中点后对话超过空闲空间，但细缝仍由空闲空间支付。若改由最长
    // 一段支付，对话一旦超过空闲空间就会丢掉细缝的六格——一段越长大反而越
    // 缩小的段。
    assert_eq!(
        allot_cells(&[1, 1, 1, 1, 1, 1, 500, 394, 100], 80, Some(7)),
        [1, 1, 1, 1, 1, 1, 40, 26, 8]
    );
}

#[test]
fn the_longest_run_gives_back_what_the_free_space_cannot() {
    // 离阈值只差几格时，空闲空间只剩自己的一格，细缝的格子于是从最长一段
    // 扣回，而不是从预留顶空扣——后者的斜线始终标记阈值。
    assert_eq!(
        allot_cells(&[1, 1, 890, 8, 100], 10, Some(3)),
        [1, 1, 6, 1, 1]
    );
}

#[test]
fn a_run_never_shrinks_as_its_category_grows() {
    // 对话从零长到占满 1M 窗口、始终位于六条细缝之后，条共 80 格：它的段
    // 从不丢格；空闲空间还有余格时它正好等于自身占比；顶空则纹丝不动，直到
    // 对话追上来。
    let window = 1_000_000u64;
    let threshold = window * 9 / 10;
    let slivers = [500u64, 4_000, 2_000, 600, 200, 200];
    let fixed: u64 = slivers.iter().sum();
    let mut last = 0;
    for messages in (0..=window - fixed).step_by(2_500) {
        let used = fixed + messages;
        let mut sizes = slivers.to_vec();
        sizes.extend([
            messages,
            threshold.saturating_sub(used),
            window - used.max(threshold),
        ]);
        let out = allot_cells(&sizes, 80, Some(7));
        assert_eq!(out.iter().sum::<usize>(), 80, "{messages}: {out:?}");
        assert!(out[6] >= last, "{messages}: the run shrank to {out:?}");
        if out[7] > 1 {
            let own = usize::try_from(messages).unwrap();
            assert_eq!(out[6], fair_share(own, window, 80), "{messages}: {out:?}");
        }
        if used <= threshold {
            assert_eq!(out[8], 8, "{messages}: the headroom moved: {out:?}");
        }
        last = out[6];
    }
    assert_eq!(
        last, 74,
        "a full window is all conversation but the slivers"
    );
}

#[test]
fn every_category_has_its_own_colour_in_every_theme() {
    // 条与图例只靠颜色区分类别，因此任意两类——以及画在旁边的空闲空间与
    // 顶空——在任何主题下都不能同色。`ansi` 主题曾在这里失败：它的具名颜色
    // 无法混合，两个混合类别都撞上了 secrets 的红色。
    for theme in zeroth_app::app::Theme::ALL {
        with_theme(theme, || {
            let mut colours: Vec<(&str, Color)> = Category::ALL
                .iter()
                .map(|&category| (category.label(), context_usage_color(category)))
                .collect();
            colours.push(("Free space", context_usage_free_color()));
            colours.push(("Auto-compact", context_usage_reserved_color()));
            for (i, (a, colour_a)) in colours.iter().enumerate() {
                for (b, colour_b) in &colours[i + 1..] {
                    assert_ne!(colour_a, colour_b, "{theme:?}: {a} and {b} share a colour");
                }
            }
        });
    }
}

#[test]
fn an_empty_free_space_is_no_slack() {
    // 越过阈值的对话没有空闲空间，只剩一条顶空细缝。空的空闲空间不占格——
    // 在那里画一格会谎报窗口并不存在的余量——因此顶空的那一格由最长一段
    // 让出。
    assert_eq!(allot_cells(&[95, 0, 5], 10, Some(1)), [9, 0, 1]);
    assert_eq!(allot_cells(&[90, 0, 0, 5, 5], 10, Some(1)), [8, 0, 0, 1, 1]);
}

#[test]
fn the_bar_stands_for_the_whole_window() {
    let subject = open_ui();
    let width = 100u16;
    let bar = bar_line(&subject, width);
    let cells: Vec<&Span> = bar
        .spans
        .iter()
        .filter(|s| !s.content.trim().is_empty())
        .collect();
    let count = |glyph: char| -> usize {
        cells
            .iter()
            .map(|s| s.content.chars().filter(|&c| c == glyph).count())
            .sum()
    };
    let used = count('█');
    let free = count('░');
    let reserved = count('╱');
    assert_eq!(
        used + free + reserved,
        width as usize - 4,
        "the bar spans the page less its insets"
    );
    // 最后十分之一是自动压缩保留的斜线顶空。
    assert_eq!(reserved, 10, "10% of 96 cells");
    let flat_text = plain(&bar);
    assert!(
        flat_text.trim_end().ends_with('╱'),
        "the headroom closes the bar: {flat_text:?}"
    );
    // 窗口容纳的每个类别至少有一格自己的颜色。
    for slice in &subject
        .menus
        .context_usage
        .as_ref()
        .unwrap()
        .breakdown
        .slices
    {
        assert!(
            cells.iter().any(|s| s.content.contains('█')
                && s.style.fg == Some(context_usage_color(slice.category))),
            "{:?} is on the bar",
            slice.category
        );
    }
    assert!(
        cells
            .iter()
            .filter(|s| s.content.contains('░'))
            .all(|s| s.style.fg == Some(context_usage_free_color()))
    );
    assert!(
        cells
            .iter()
            .filter(|s| s.content.contains('╱'))
            .all(|s| s.style.fg == Some(context_usage_reserved_color()))
    );
}

#[test]
fn every_run_on_the_bar_is_its_own_share_of_the_window() {
    // 对话是会长大的类别，且排在每个小类别之后：它的段只按自身 token 计，
    // 而不是每个前置细缝取走一格后按累计余量计。
    let window = 100_000;
    let mut subject = app_with_window(Some(window));
    for _ in 0..6 {
        subject.record_user_message(&bulky_message());
    }
    subject.refresh_context_usage();
    let width = 100u16;
    let cells = width as usize - 4;
    let bar = bar_line(&subject, width);
    for slice in &subject
        .menus
        .context_usage
        .as_ref()
        .unwrap()
        .breakdown
        .slices
    {
        assert_eq!(
            cells_in(&bar, context_usage_color(slice.category), '█'),
            fair_share(slice.tokens, window, cells),
            "{:?}'s {} tokens: {}",
            slice.category,
            slice.tokens,
            plain(&bar)
        );
    }
    // 斜线顶空同样按自身占比——最后十分之一——空闲空间则取其余留下的部分。
    let reserved = cells_in(&bar, context_usage_reserved_color(), '╱');
    assert_eq!(reserved, 10);
    let used: usize = subject
        .menus
        .context_usage
        .as_ref()
        .unwrap()
        .breakdown
        .slices
        .iter()
        .map(|slice| cells_in(&bar, context_usage_color(slice.category), '█'))
        .sum();
    assert_eq!(
        cells_in(&bar, context_usage_free_color(), '░'),
        cells - used - reserved
    );
}

#[test]
fn the_conversations_run_grows_as_the_conversation_does() {
    // 图例随对话增长计数，条也必须同步：每条消息一旦值一格就立刻体现在条上，
    // 顶空则停在阈值处。
    let window = 100_000;
    let mut subject = app_with_window(Some(window));
    let width = 100u16;
    let cells = width as usize - 4;
    let mut last = 0;
    for _ in 0..12 {
        subject.record_user_message(&bulky_message());
        subject.refresh_context_usage();
        let bar = bar_line(&subject, width);
        let run = cells_in(&bar, context_usage_color(Category::Messages), '█');
        let messages = category_tokens(&subject, Category::Messages);
        assert_eq!(
            run,
            fair_share(messages, window, cells),
            "{messages} tokens of conversation: {}",
            plain(&bar)
        );
        assert!(
            run > last,
            "the run grew with the conversation: {last} → {run}"
        );
        assert_eq!(cells_in(&bar, context_usage_reserved_color(), '╱'), 10);
        last = run;
    }
}

#[test]
fn a_window_past_the_threshold_fills_the_hatched_cells() {
    // 窗口几乎装不下对话：超过 90% 后，已用格侵入顶空，副标题的占比转红。
    let mut subject = app_with_window(Some(1_000));
    let total = subject
        .menus
        .context_usage
        .as_ref()
        .unwrap()
        .breakdown
        .total() as u64;
    subject.set_context_window(Some(total + total / 50));
    subject.refresh_context_usage();
    let bar = plain(&bar_line(&subject, 100));
    let reserved = bar.chars().filter(|&c| c == '╱').count();
    assert!(reserved <= 2, "the headroom is nearly used up: {bar:?}");
    assert_eq!(bar.chars().filter(|&c| c == '░').count(), 0, "{bar:?}");
    let subtitle = &context_usage_lines(&subject, 100, TALL)[2];
    let share = subtitle
        .spans
        .iter()
        .find(|s| s.content.ends_with('%'))
        .expect("the share");
    assert_eq!(share.style.fg, Some(context_usage_full_color()));
}

#[test]
fn the_share_turns_amber_then_red_as_the_window_fills() {
    let subject = open_ui();
    let total = subject
        .menus
        .context_usage
        .as_ref()
        .unwrap()
        .breakdown
        .total() as u64;
    for (window, expect) in [
        (total * 10, model_meta_color()),
        (total * 100 / 80, context_usage_warn_color()),
        (total * 100 / 95, context_usage_full_color()),
    ] {
        let mut subject = app_with_window(Some(window));
        subject.refresh_context_usage();
        let subtitle = &context_usage_lines(&subject, 100, TALL)[2];
        let share = subtitle
            .spans
            .iter()
            .find(|s| s.content.ends_with('%'))
            .expect("the share");
        assert_eq!(share.style.fg, Some(expect), "window {window}");
    }
}

// ===== 图例 =====

#[test]
fn each_legend_row_is_a_swatch_label_tokens_and_share_in_columns() {
    let subject = open_ui();
    let painted = context_usage_lines(&subject, 60, TALL);
    let rendered: Vec<String> = painted.iter().map(plain).collect();
    let rows = subject.context_usage_rows();
    let mut ends = std::collections::HashSet::new();
    for row in &rows {
        let label = match row {
            ContextUsageRow::Slice(category) => category.label(),
            ContextUsageRow::Free => "Free space",
            ContextUsageRow::AutoCompact => "Auto-compact",
        };
        let at = rendered
            .iter()
            .position(|t| t.contains(label) && t.trim_end().ends_with('%'))
            .unwrap_or_else(|| panic!("{label} has a legend row: {rendered:?}"));
        ends.insert(crate::ui::wrap::cols(rendered[at].trim_end()));
        let swatch = match row {
            ContextUsageRow::Slice(_) => "■",
            ContextUsageRow::Free => "□",
            ContextUsageRow::AutoCompact => "╱",
        };
        let tint = match row {
            ContextUsageRow::Slice(category) => context_usage_color(*category),
            ContextUsageRow::Free => context_usage_free_color(),
            ContextUsageRow::AutoCompact => context_usage_reserved_color(),
        };
        let span = painted[at]
            .spans
            .iter()
            .find(|s| s.content.trim() == swatch)
            .unwrap_or_else(|| panic!("{label} wears its swatch"));
        assert_eq!(span.style.fg, Some(tint), "{label}'s swatch colour");
    }
    assert_eq!(
        ends.len(),
        1,
        "the share column is right-aligned: {rendered:?}"
    );
}

#[test]
fn the_highlighted_row_wears_the_marker_and_the_accent() {
    let mut subject = open_ui();
    for row in subject.context_usage_rows() {
        highlight_row(&mut subject, row);
        let painted = context_usage_lines(&subject, 60, TALL);
        let marked: Vec<&Line> = painted
            .iter()
            .filter(|l| l.spans.iter().any(|s| s.content.as_ref() == "❯ "))
            .collect();
        assert_eq!(marked.len(), 1, "one ❯ on the page for {row:?}");
        let label = marked[0]
            .spans
            .iter()
            .find(|s| s.style.add_modifier.contains(Modifier::BOLD))
            .expect("the highlighted label is bold");
        assert_eq!(label.style.fg, Some(model_selected_color()));
    }
}

#[test]
fn the_page_opens_on_the_largest_category_with_its_parts_beside_the_legend() {
    let subject = open_ui();
    assert_eq!(
        subject.menus.context_usage.as_ref().unwrap().selected,
        ContextUsageRow::Slice(Category::SystemTools)
    );
    let rendered = sheet_rows(&subject, 100);
    // 详情贴在图例旁：页头与图例首行同高，最大的一块占第二行。
    let first = rendered
        .iter()
        .position(|t| t.contains("System prompt") && t.contains('%'))
        .expect("the first legend row");
    assert!(
        rendered[first].contains("System tools · 7 tools"),
        "the detail's header beside the first row: {:?}",
        rendered[first]
    );
    assert!(
        rendered[first + 1].contains("bash") && rendered[first + 1].contains('━'),
        "the largest part beside the second row: {:?}",
        rendered[first + 1]
    );
}

#[test]
fn a_narrow_terminal_stacks_the_detail_under_the_legend() {
    let subject = open_ui();
    let rendered = sheet_rows(&subject, 60);
    let header = rendered
        .iter()
        .position(|t| t.contains("System tools · 7 tools"))
        .expect("the detail's header");
    let last_row = rendered
        .iter()
        .rposition(|t| t.contains("Auto-compact") && t.contains('%'))
        .expect("the legend's last row");
    assert!(header > last_row + 1, "the detail is under the legend");
    assert!(
        rendered[header - 1].is_empty(),
        "one blank row between them"
    );
}

#[test]
fn a_long_detail_folds_its_tail_into_one_row() {
    // 七个工具、六块：显示五块，其余合并求和。
    let subject = open_ui();
    let rendered = sheet_rows(&subject, 60);
    let more = rendered
        .iter()
        .find(|t| t.contains("… 2 more"))
        .unwrap_or_else(|| panic!("the fold row: {rendered:?}"));
    let rest = count_tokens(&"x".repeat(900)) + count_tokens(&"x".repeat(800));
    assert!(
        more.contains(&format_token_count(rest)),
        "the fold carries the folded parts' sum: {more:?}"
    );
    for shown in ["bash", "read", "edit", "write", "agent"] {
        assert!(contains_text(&rendered, shown), "{shown} is shown");
    }
}

#[test]
fn the_messages_detail_says_what_the_conversation_is_made_of() {
    let mut subject = open_ui();
    highlight_row(&mut subject, ContextUsageRow::Slice(Category::Messages));
    let rendered = sheet_rows(&subject, 100);
    assert!(
        contains_text(&rendered, "Messages · 1 message"),
        "{rendered:?}"
    );
    assert!(contains_text(&rendered, "Your messages"), "{rendered:?}");
    // 空对话会明说，而不是什么都不显示。
    let mut empty = with_session();
    empty.open_context_usage();
    let rendered = sheet_rows(&empty, 100);
    assert!(
        contains_text(&rendered, "Messages · 0 messages"),
        "{rendered:?}"
    );
    assert!(contains_text(&rendered, "Nothing yet"), "{rendered:?}");
}

#[test]
fn free_space_and_the_headroom_explain_themselves() {
    let mut subject = open_ui();
    highlight_row(&mut subject, ContextUsageRow::Free);
    let rendered = sheet_rows(&subject, 100);
    assert!(
        contains_text(&rendered, "until auto-compact runs at 180k"),
        "{rendered:?}"
    );
    highlight_row(&mut subject, ContextUsageRow::AutoCompact);
    let rendered = sheet_rows(&subject, 100);
    assert!(contains_text(&rendered, "stays free"), "{rendered:?}");
    assert!(contains_text(&rendered, "/compact"), "{rendered:?}");
    // 关闭自动压缩后，空闲空间一直延伸到窗口末端。
    subject.settings_mut().auto_compact = false;
    subject.refresh_context_usage();
    highlight_row(&mut subject, ContextUsageRow::Free);
    let rendered = sheet_rows(&subject, 100);
    assert!(
        contains_text(&rendered, "until the window is full"),
        "{rendered:?}"
    );
    assert!(
        !contains_text(&rendered, "Auto-compact"),
        "no headroom row: {rendered:?}"
    );
}

#[test]
fn an_unknown_window_shares_the_total() {
    let subject = app_with_window(None);
    let rendered = sheet_rows(&subject, 100);
    assert!(contains_text(&rendered, "window unknown"), "{rendered:?}");
    assert!(!contains_text(&rendered, "Free space"), "{rendered:?}");
    assert!(!contains_text(&rendered, "Auto-compact"), "{rendered:?}");
    let bar = plain(&bar_line(&subject, 100));
    assert!(
        !bar.contains('░') && !bar.contains('╱'),
        "the bar is the total's own proportions: {bar:?}"
    );
    // 消息占比的分母是总量，而不是窗口。
    let total = subject
        .menus
        .context_usage
        .as_ref()
        .unwrap()
        .breakdown
        .total();
    let tools = category_tokens(&subject, Category::SystemTools);
    let share = format!("{:.1}%", tools as f64 * 100.0 / total as f64);
    assert!(
        rendered
            .iter()
            .any(|t| t.contains("System tools") && t.contains(&share)),
        "System tools reads {share}: {rendered:?}"
    );
}

// ===== 用量与缓存 =====

#[test]
fn the_usage_rows_report_the_providers_numbers() {
    let mut subject = open_ui();
    record_usage(
        &mut subject,
        TokenUsage {
            input: 38_100,
            output: 1_200,
            cached: 31_600,
            cache_write: 2_100,
            reasoning: 0,
        },
    );
    let painted = context_usage_lines(&subject, 100, TALL);
    let rendered: Vec<String> = painted.iter().map(plain).collect();
    for expect in [
        "Last request",
        "38.1k in · 1.2k out",
        "Cache hit",
        "83%",
        "31.6k read · 2.1k written",
        "Since launch",
        "1 request · 38.1k in · 1.2k out · 83% cached",
    ] {
        assert!(contains_text(&rendered, expect), "{expect:?}: {rendered:?}");
    }
    // 计量条：填充格用成功绿，约 83%。
    let meter = painted
        .iter()
        .find(|l| plain(l).contains("Cache hit"))
        .expect("the meter row");
    let filled: usize = meter
        .spans
        .iter()
        .filter(|s| s.style.fg == Some(context_usage_meter_color()))
        .map(|s| s.content.chars().filter(|&c| c == '█').count())
        .sum();
    let empty: usize = meter
        .spans
        .iter()
        .map(|s| s.content.chars().filter(|&c| c == '░').count())
        .sum();
    assert!(filled > 0 && empty > 0, "{:?}", plain(meter));
    let share = filled as f64 / (filled + empty) as f64;
    assert!((share - 0.83).abs() < 0.07, "{share}: {:?}", plain(meter));
}

#[test]
fn a_cache_share_short_of_whole_never_reads_as_all_or_none() {
    // 输入命中缓存的 99.6% 不是全部，0.3% 也不是没有：页面展示占比时两端
    // 都朝真实值取整。
    for (cached, shown, wrong) in [(996, ">99%", "100%"), (3, "<1%", " 0%")] {
        let mut subject = open_ui();
        record_usage(
            &mut subject,
            TokenUsage {
                input: 1_000,
                output: 10,
                cached,
                ..TokenUsage::default()
            },
        );
        let rendered = sheet_rows(&subject, 100);
        let row = |rendered: &[String], label: &str| -> String {
            rendered
                .iter()
                .find(|t| t.contains(label))
                .unwrap_or_else(|| panic!("the {label} row: {rendered:#?}"))
                .clone()
        };
        let meter = row(&rendered, "Cache hit");
        assert!(
            meter.contains(&format!("  {shown}")) && !meter.contains(wrong),
            "{meter:?}"
        );
        let ledger = row(&rendered, "Since launch");
        assert!(
            ledger.contains(&format!("{shown} cached")) && !ledger.contains(wrong),
            "{ledger:?}"
        );
        // 矮页面里，占比搭在最后一次请求自己的行上。
        let short = (1..=TALL)
            .rev()
            .map(|height| {
                context_usage_lines(&subject, 100, height)
                    .iter()
                    .map(|line| plain(line).trim_end().to_string())
                    .collect::<Vec<_>>()
            })
            .find(|sheet| {
                !contains_text(sheet, "Cache hit") && contains_text(sheet, "Last request")
            })
            .expect("a page whose last request carries its share");
        let last = row(&short, "Last request");
        assert!(
            last.contains(&format!("{shown} cached")) && !last.contains(wrong),
            "{last:?}"
        );
    }
}

#[test]
fn inside_an_agent_view_the_usage_rows_are_the_agents() {
    let mut subject = open_ui();
    subject.close_context_usage();
    subject.begin_stream();
    subject.start_agent_group(false, &single_agent_specs());
    subject.apply_agent_event(
        "a1",
        &zeroth_model::events::StreamEvent::Usage(TokenUsage {
            input: 5_000,
            output: 100,
            cached: 2_500,
            ..TokenUsage::default()
        }),
    );
    subject.open_agent_view("a1");
    subject.open_context_usage();
    let rendered = sheet_rows(&subject, 100);
    assert!(contains_text(&rendered, "This agent"), "{rendered:?}");
    assert!(contains_text(&rendered, "5k in · 100 out"), "{rendered:?}");
    assert!(!contains_text(&rendered, "Since launch"), "{rendered:?}");
}

/// 一个子代理，供代理视图测试使用。
fn single_agent_specs() -> Vec<zeroth_model::events::AgentSpec> {
    vec![zeroth_model::events::AgentSpec {
        id: "a1".to_string(),
        description: "Look around".to_string(),
        agent_type: zeroth_model::tool_names::GENERAL_PURPOSE.to_string(),
        prompt: "What is here?".to_string(),
        background: false,
        call_id: None,
        arguments: None,
    }]
}

// ===== 放不下整页的终端 =====

#[test]
fn a_short_terminal_sheds_rows_and_keeps_the_title_the_highlight_and_the_hint() {
    let mut subject = open_ui();
    record_usage(
        &mut subject,
        TokenUsage {
            input: 38_100,
            output: 1_200,
            cached: 31_600,
            ..TokenUsage::default()
        },
    );
    let whole = context_usage_lines(&subject, 60, TALL).len() as u16;
    let mut last = whole;
    let mut shed = Vec::new();
    for height in (1..=whole).rev() {
        let sheet: Vec<String> = context_usage_lines(&subject, 60, height)
            .iter()
            .map(plain)
            .collect();
        assert!(
            sheet.len() as u16 <= height,
            "height {height}: every terminal gets a page that fits: {sheet:#?}"
        );
        assert!(
            sheet.len() as u16 <= last,
            "a shorter terminal never builds a taller page"
        );
        last = sheet.len() as u16;
        assert!(
            contains_text(&sheet, "Context usage") && contains_text(&sheet, "of 200k tokens ("),
            "height {height} keeps the title and the window's fill: {sheet:#?}"
        );
        if height >= 2 {
            assert!(
                sheet
                    .iter()
                    .any(|t| t.trim_start().starts_with('❯') && t.contains("System tools")),
                "height {height} keeps the highlighted row: {sheet:#?}"
            );
        }
        if height >= 3 {
            assert!(
                contains_text(&sheet, "↑↓ select"),
                "height {height} keeps the hint: {sheet:#?}"
            );
        }
        assert!(
            sheet
                .windows(2)
                .all(|pair| !(pair[0].trim().is_empty() && pair[1].trim().is_empty())),
            "height {height}: two blank rows stack: {sheet:#?}"
        );
        for (what, needle) in [
            ("the detail", "· 7 tools"),
            ("since launch", "Since launch"),
            ("the meter", "Cache hit"),
            ("the model", "dummy_model_name"),
            ("the last request", "Last request"),
            ("the whole legend", "Free space"),
            ("the hint", "↑↓ select"),
            ("the highlighted row", "System tools"),
        ] {
            if !contains_text(&sheet, needle) && !shed.contains(&what) {
                shed.push(what);
            }
        }
    }
    assert_eq!(
        shed,
        [
            "the detail",
            "since launch",
            "the meter",
            "the model",
            "the last request",
            "the whole legend",
            "the hint",
            "the highlighted row",
        ],
        "what yields first"
    );
}

#[test]
fn a_short_terminal_windows_the_legend_around_the_highlight() {
    // 预留的 `↑`/`↓` 槽之间留三行图例，位于标题行之下、提示之上——紧凑页
    // 的形态（`docs/ui/view-flow.md`）。
    let mut subject = open_ui();
    let rendered = |subject: &App| -> Vec<String> {
        context_usage_lines(subject, 60, 9)
            .iter()
            .map(|line| plain(line).trim_end().to_string())
            .collect()
    };
    let sheet = rendered(&subject);
    assert_eq!(sheet.len(), 9, "{sheet:#?}");
    assert!(
        sheet[0].starts_with('─') && sheet[8].starts_with('─'),
        "{sheet:#?}"
    );
    assert!(sheet[1].contains("Context usage"), "{sheet:#?}");
    assert_eq!(sheet[2], "", "nothing hidden above: {sheet:#?}");
    assert!(sheet[3].contains("System prompt"), "{sheet:#?}");
    assert!(
        sheet[4].trim_start().starts_with("❯ ■ System tools"),
        "{sheet:#?}"
    );
    assert!(sheet[5].contains("Messages"), "{sheet:#?}");
    assert_eq!(sheet[6].trim(), "↓ 2 more below", "{sheet:#?}");
    assert!(sheet[7].contains("↑↓ select"), "{sheet:#?}");
    let last = *subject.context_usage_rows().last().expect("rows");
    highlight_row(&mut subject, last);
    let sheet = rendered(&subject);
    assert_eq!(sheet[2].trim(), "↑ 2 more above", "{sheet:#?}");
    assert!(sheet[3].contains("Messages"), "{sheet:#?}");
    assert!(sheet[4].contains("Free space"), "{sheet:#?}");
    assert!(sheet[5].trim_start().starts_with('❯'), "{sheet:#?}");
    assert!(sheet[5].contains("Auto-compact"), "{sheet:#?}");
    assert_eq!(sheet[6], "", "nothing hidden below: {sheet:#?}");
}

#[test]
fn a_wide_short_terminal_keeps_the_detail_beside_the_window() {
    // 详情在窗口旁边时不占行，因此宽终端保留高亮类别的页头与最大一块，
    // 其余折成一行。
    let subject = open_ui();
    let sheet: Vec<String> = context_usage_lines(&subject, 100, 9)
        .iter()
        .map(|line| plain(line).trim_end().to_string())
        .collect();
    assert_eq!(sheet.len(), 9, "{sheet:#?}");
    assert!(sheet[3].contains("System tools · 7 tools"), "{sheet:#?}");
    assert!(sheet[4].contains("bash"), "{sheet:#?}");
    assert!(sheet[5].contains("… 6 more"), "{sheet:#?}");
}

#[test]
fn height_is_the_line_count_clamped_to_the_terminal() {
    let subject = open_ui();
    let painted = context_usage_lines(&subject, 80, TALL).len() as u16;
    assert_eq!(context_usage_menu_rows(&subject, 80, TALL), painted);
    assert_eq!(context_usage_height(&subject, 80, 200), Some(painted));
    assert_eq!(context_usage_height(&subject, 80, 6), Some(6));
}

#[test]
fn the_page_never_flows_however_short_the_terminal() {
    // 最后一档只剩标题行，因此再矮的终端也放得下一页，内容不会流进滚动区
    // （`docs/ui/view-flow.md`）。
    let subject = open_ui();
    for width in [100u16, 60] {
        for height in (1..=24).chain([TALL]) {
            assert!(
                crate::ui::view_flow(&subject, width, height, 1000).is_none(),
                "{width}x{height}"
            );
        }
    }
}

#[test]
fn on_a_short_terminal_the_hidden_cursor_seats_on_the_windowed_marker() {
    let mut subject = open_ui();
    let last = *subject.context_usage_rows().last().expect("rows");
    highlight_row(&mut subject, last);
    for height in [9u16, 6, 4] {
        let mut canvas = buffer(80, height);
        render_context_usage(canvas.area, &mut canvas, &subject);
        let marker_row = (0..height)
            .find(|&y| row(&canvas, y, 80).trim_start().starts_with('❯'))
            .expect("the highlighted row is on screen");
        assert_eq!(
            cursor_position(Rect::new(0, 0, 80, height), &subject),
            (2, marker_row),
            "{height} rows"
        );
    }
}

#[test]
fn render_paints_the_page_and_the_cursor_hides_seated_on_the_marker() {
    let subject = open_ui();
    let height = context_usage_height(&subject, 80, 200).unwrap();
    let mut canvas = buffer(80, height);
    render_context_usage(canvas.area, &mut canvas, &subject);
    assert!(row(&canvas, 0, 80).starts_with('─'));
    let painted: Vec<String> = (0..height).map(|y| row(&canvas, y, 80)).collect();
    assert!(painted.iter().any(|r| r.contains("Context usage")));
    assert!(
        !cursor_visible(&subject),
        "a read-only page has nothing for a cursor to point at"
    );
    let viewport = Rect::new(0, 0, 80, height);
    let marker_row = (0..height)
        .find(|&y| row(&canvas, y, 80).trim_start().starts_with('❯'))
        .expect("the selected row wears the marker");
    assert_eq!(cursor_position(viewport, &subject), (2, marker_row));
}

#[test]
fn a_short_page_keeps_the_fill_on_one_header_row() {
    // 越过条之后，标题与窗口占用率合为一行，而不是一起消失：窗口多满比
    // 它的图形更耐留。
    let subject = open_ui();
    let one_row = (1..=40u16)
        .map(|height| context_usage_lines(&subject, 80, height))
        .find(|sheet| {
            let rendered: Vec<String> = sheet.iter().map(plain).collect();
            contains_text(&rendered, "Context usage") && !rendered.iter().any(|t| t.contains('░'))
        })
        .expect("a page with a title and no bar");
    let title = one_row
        .iter()
        .find(|line| plain(line).contains("Context usage"))
        .expect("the title row");
    assert!(
        plain(title).contains("of 200k tokens ("),
        "the fill rides the title row: {:?}",
        plain(title)
    );
    assert!(
        !one_row
            .iter()
            .any(|line| plain(line).contains("dummy_model_name")),
        "the subtitle row is gone"
    );
}

#[test]
fn a_narrow_ledger_row_drops_its_cache_clause_whole() {
    let mut subject = open_ui();
    record_usage(
        &mut subject,
        TokenUsage {
            input: 38_100,
            output: 1_200,
            cached: 31_600,
            ..TokenUsage::default()
        },
    );
    let rendered = sheet_rows(&subject, 60);
    let ledger = rendered
        .iter()
        .find(|t| t.contains("Since launch"))
        .expect("the ledger row");
    assert!(
        ledger.ends_with("1.2k out"),
        "the clause that did not fit is left out, never cut: {ledger:?}"
    );
    let rendered = sheet_rows(&subject, 100);
    assert!(
        contains_text(&rendered, "1.2k out · 83% cached"),
        "{rendered:?}"
    );
}

#[test]
fn a_docs_path_reads_by_the_sessions_path_rule() {
    // 明细保留分区给出的路径；屏幕按所有文件工具页头的惯例显示
    // （`docs/tools/tools.md` *Path display*）：在 cwd 下用相对路径。
    let mut subject = with_session();
    subject.set_path_display(zeroth_model::tools::PathDisplay::new(
        "/repo",
        Some(std::path::PathBuf::from("/home/me")),
    ));
    subject.set_user_instructions(Some(format!(
        "{}\n\nContents of /repo/AGENTS.md (project instructions, checked into the codebase):\n\nUse TDD.",
        zeroth_fs::project_doc::INSTRUCTIONS_PREAMBLE
    )));
    subject.open_context_usage();
    highlight_row(&mut subject, ContextUsageRow::Slice(Category::ProjectDocs));
    let rendered = sheet_rows(&subject, 100);
    assert!(
        contains_text(&rendered, "Project docs · 1 file"),
        "{rendered:?}"
    );
    assert!(
        rendered.iter().any(|t| t.contains("AGENTS.md"))
            && !contains_text(&rendered, "/repo/AGENTS.md"),
        "{rendered:?}"
    );
}
