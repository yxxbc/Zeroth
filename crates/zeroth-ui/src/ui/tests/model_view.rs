//! 内联的 `/model` 选择器（`docs/providers/llm.md`）。

use super::*;
use crate::ui::theme::{
    MODEL_ERROR_MAX_ROWS, MODEL_MENU_MAX_ROWS, error_color, model_selected_color,
};

/// 副标题能占一行时，整页里 `❯` 搜索行所在的行号：顶线(0)、标题(1)、
/// 副标题(2)、空行(3)、搜索(4)。
const MODEL_SEARCH_ROW: u16 = 4;

/// 第一个模型（或占位行）所在的行号：搜索行、一个空行，然后是列表。
const MODEL_FIRST_ROW: u16 = MODEL_SEARCH_ROW + 2;

/// 同一个桩 provider 提供的十二个模型。
fn stub_catalog() -> Vec<ModelEntry> {
    (0..12)
        .map(|i| {
            model_entry(
                &format!("stub/model-{i:02}"),
                "stub",
                &format!("Stub: Model {i}"),
            )
        })
        .collect()
}

#[test]
fn the_whole_page_is_titled_and_lists_seven_models_under_the_search_prompt() {
    // 用户给的样张：标题之下是一行暗色说明，讲清选择会改变什么；然后
    // 空行、搜索行、空行、七行内容——它们的 `→` 正对 `❯` 下方——再是计数
    // （旁边可能还有加载状态），最后是高亮模型的名字，挂在 id 之下。
    use crate::ui::model_view::model_view_lines;
    let mut picker = model_picker(stub_catalog(), 0, "stub/model-00");
    picker.pending = 1;
    let page_rows: Vec<String> = model_view_lines(&picker, 90, 200)
        .iter()
        .map(|l| plain(l).trim_end().to_string())
        .collect();
    let rule = "─".repeat(90);
    assert_eq!(
        page_rows,
        [
            rule.as_str(),
            "  Select model",
            "  Applies to this session and new ones in this directory",
            "",
            "  ❯",
            "",
            "  → stub/model-00 [stub] ✓",
            "    stub/model-01 [stub]",
            "    stub/model-02 [stub]",
            "    stub/model-03 [stub]",
            "    stub/model-04 [stub]",
            "    stub/model-05 [stub]",
            "    stub/model-06 [stub]",
            "    (1/12)   ·   loading more…",
            "",
            "    Model Name: Stub: Model 0",
            rule.as_str(),
        ]
    );
    assert_eq!(MODEL_MENU_MAX_ROWS, 7);
}

#[test]
fn a_placeholder_page_keeps_the_header_over_its_search_line() {
    use crate::ui::model_view::model_view_lines;
    let loading = ModelPicker {
        active_id: "x".into(),
        ..ModelPicker::default()
    };
    let page_rows: Vec<String> = model_view_lines(&loading, 90, 200)
        .iter()
        .map(|l| plain(l).trim_end().to_string())
        .collect();
    let rule = "─".repeat(90);
    assert_eq!(
        page_rows,
        [
            rule.as_str(),
            "  Select model",
            "  Applies to this session and new ones in this directory",
            "",
            "  ❯",
            "",
            "  Loading models…",
            rule.as_str(),
        ]
    );
}

#[test]
fn model_picker_frames_with_rules_under_its_title() {
    let picker = model_picker(three_models(), 0, "anthropic/claude-3-haiku");
    let mut buf = buffer(60, 20);
    render_model_picker(buf.area, &mut buf, &picker);
    // 顶线，标题紧贴其下——不留填充行——接着是副标题、空行和搜索行。
    assert!(row(&buf, 0, 60).starts_with('─'), "top rule");
    assert_eq!(row(&buf, 1, 60).trim_end(), "  Select model", "the title");
    assert!(
        row(&buf, MODEL_SEARCH_ROW, 60).contains('❯'),
        "the search line under the header"
    );
}

#[test]
fn the_picker_frame_hugs_its_content_in_every_state() {
    // 搜索行紧贴开场横线，最后一行内容紧贴收尾横线——真实列表是
    // `Model Name:` 行，否则是占位行——绝不能出现填充行。
    use crate::ui::model_view::model_view_lines;
    let ready = model_picker(three_models(), 0, "x");
    let mut no_match = model_picker(three_models(), 0, "x");
    no_match.query = "zzzz".into();
    let mut partial = model_picker(three_models(), 0, "x");
    partial.errors.push(ModelFetchError {
        provider: "Agent Zero API".into(),
        message: "HTTP 401".into(),
    });
    let loading = ModelPicker {
        active_id: "x".into(),
        ..ModelPicker::default()
    };
    let error = ModelPicker {
        status: ModelLoad::Error("401 bad key".into()),
        active_id: "x".into(),
        ..ModelPicker::default()
    };
    let needs_login = ModelPicker {
        status: ModelLoad::NeedsLogin,
        active_id: "x".into(),
        ..ModelPicker::default()
    };
    for (what, picker) in [
        ("a ready list", &ready),
        ("a search matching nothing", &no_match),
        ("a list with a failed provider", &partial),
        ("the loading placeholder", &loading),
        ("the error placeholder", &error),
        ("the login hint", &needs_login),
    ] {
        assert_frame_hugs_content(what, &model_view_lines(picker, 60, u16::MAX));
    }
}

#[test]
fn model_picker_shows_the_search_prompt_and_query() {
    let mut picker = model_picker(three_models(), 0, "x");
    picker.query = "haiku".into();
    let mut buf = buffer(60, 20);
    render_model_picker(buf.area, &mut buf, &picker);
    let search = row(&buf, MODEL_SEARCH_ROW, 60);
    assert!(search.contains("❯ haiku"), "{search:?}");
    // `❯` 提示符是青色。
    assert_eq!(buf[(2, MODEL_SEARCH_ROW)].fg, model_selected_color());
}

#[test]
fn model_picker_counter_and_name_reflect_the_selection() {
    let picker = model_picker(three_models(), 2, "x");
    // 把缓冲区设为选择器的自然高度（10 行外框 + 3 行列表），与边界
    // 处理一致——否则 Min(0) 的列表会撑开，把计数行、名字行往下推。
    let mut buf = buffer(60, 13);
    render_model_picker(buf.area, &mut buf, &picker);
    // 计数行 = 列表起点(6) + 三行 → 9，挂在 id 之下。
    let counter = row(&buf, MODEL_FIRST_ROW + 3, 60);
    assert!(counter.starts_with("    (3/3)"), "{counter:?}");
    // 模型名行 = 计数(9) + 空行(10) + 1 = 11，同样在 id 之下。
    let name = row(&buf, MODEL_FIRST_ROW + 5, 60);
    assert!(
        name.starts_with("    Model Name: MoonshotAI: Kimi K2.6"),
        "{name:?}"
    );
    // 底边横线紧贴其下——与用户样张一致，结尾不留空行。
    assert!(row(&buf, 12, 60).starts_with('─'), "bottom rule");
}

#[test]
fn model_list_keeps_the_selection_centered_not_pinned_to_an_edge() {
    // 长列表（30 个模型），选中项在深处（15），两侧都留有很大空间——
    // 旧版贴底窗口恰恰在这里出错（它把高亮钉在最后一条可见行上）。
    let models: Vec<ModelEntry> = (0..30)
        .map(|i| {
            model_entry(
                &format!("openrouter/model-{i:02}"),
                "openrouter",
                &format!("Model {i}"),
            )
        })
        .collect();
    let picker = model_picker(models, 15, "x");
    let mut buf = buffer(60, 20);
    render_model_picker(buf.area, &mut buf, &picker);
    // 列表从列表起点(6)开始铺满窗口的各行。
    let list: Vec<String> = (MODEL_FIRST_ROW..MODEL_FIRST_ROW + MODEL_MENU_MAX_ROWS)
        .map(|y| row(&buf, y, 60))
        .collect();
    // 高亮落在窗口正中（max/2），带着 `→` 标记——居中，而不是挤在底边。
    let middle = &list[MODEL_MENU_MAX_ROWS as usize / 2];
    assert!(
        middle.contains("model-15") && middle.contains('→'),
        "selection sits centered: {middle:?}"
    );
    let flattened = list.join("\n");
    // 选中项上方 *和* 下方都有模型可见——修复恢复的正是这种开阔视野。
    assert!(
        flattened.contains("model-12"),
        "rows above show: {flattened:?}"
    );
    assert!(
        flattened.contains("model-18"),
        "rows below show (the old window hid these): {flattened:?}"
    );
}

#[test]
fn model_picker_shows_a_loading_placeholder() {
    let picker = ModelPicker {
        active_id: "x".into(),
        ..ModelPicker::default()
    };
    assert_eq!(picker.status, ModelLoad::Loading);
    let mut buf = buffer(60, 20);
    render_model_picker(buf.area, &mut buf, &picker);
    let list = row(&buf, MODEL_FIRST_ROW, 60);
    assert!(list.contains("Loading models…"), "{list:?}");
}

#[test]
fn model_picker_placeholder_closes_the_page() {
    // 占位状态（加载 / 错误 / 无匹配）没有计数和模型名可显示，这些细节行
    // 会整体塌缩：占位行直接贴在底边横线上——而不是悬在真实模型才有的
    // 计数、空行、名字三行留白之上。把缓冲区设为自然高度，Min(0) 的列表
    // 就无法撑进那段空隙。
    let picker = ModelPicker {
        active_id: "x".into(),
        ..ModelPicker::default()
    };
    assert_eq!(picker.status, ModelLoad::Loading);
    // 塌缩后 4 行外框 + 1 行占位列表 = 5。
    let mut buf = buffer(60, 5);
    render_model_picker(buf.area, &mut buf, &picker);
    assert!(row(&buf, 0, 60).starts_with('─'), "top rule");
    assert!(row(&buf, 3, 60).contains("Loading models…"), "list row");
    assert!(row(&buf, 4, 60).starts_with('─'), "bottom rule");
}

#[test]
fn model_picker_shows_an_error_placeholder_in_red() {
    let picker = ModelPicker {
        status: ModelLoad::Error("401 bad key".into()),
        active_id: "x".into(),
        ..ModelPicker::default()
    };
    let mut buf = buffer(60, 20);
    render_model_picker(buf.area, &mut buf, &picker);
    let list = row(&buf, MODEL_FIRST_ROW, 60);
    assert!(list.contains("Error: 401 bad key"), "{list:?}");
    assert_eq!(buf[(2, MODEL_FIRST_ROW)].fg, error_color());
}

#[test]
fn model_picker_shows_no_match_when_the_query_filters_everything() {
    let mut picker = model_picker(three_models(), 0, "x");
    picker.query = "zzzz".into();
    let mut buf = buffer(60, 20);
    render_model_picker(buf.area, &mut buf, &picker);
    assert!(row(&buf, MODEL_FIRST_ROW, 60).contains("No matching models"));
}

#[test]
fn model_picker_waits_for_every_provider_before_showing_no_match() {
    // 多 provider 列表尚未收齐时，无法断言查询确实没有匹配——仍在抓取的
    // provider 里可能就有要找的模型。计数归零之前，占位行保持
    // `Loading models…`。
    let mut picker = model_picker(three_models(), 0, "x");
    picker.query = "chatgpt".into();
    picker.pending = 1;
    let mut buf = buffer(60, 20);
    render_model_picker(buf.area, &mut buf, &picker);
    let loading = row(&buf, MODEL_FIRST_ROW, 60);
    assert!(loading.contains("Loading models…"), "{loading:?}");
    assert!(!loading.contains("No matching models"), "{loading:?}");

    // 所有 provider 都已应答：查询此刻确实什么都匹配不到。
    picker.pending = 0;
    let mut buf = buffer(60, 20);
    render_model_picker(buf.area, &mut buf, &picker);
    let settled = row(&buf, MODEL_FIRST_ROW, 60);
    assert!(settled.contains("No matching models"), "{settled:?}");
}

#[test]
fn cursor_sits_at_the_end_of_the_model_search_query() {
    let mut app = App::new();
    app.open_model_picker("x");
    app.set_models(three_models());
    app.overlays.model_picker.as_mut().unwrap().query = "hai".into();
    let area = Rect::new(0, 0, 60, model_picker_height(&app, 60, 40).unwrap());
    let (x, y) = cursor_position(area, &app);
    // 缩进(2) + 提示符("❯ " = 2) + "hai"(3) = 7，落在表头下面那一行。
    assert_eq!((x, y), (7, MODEL_SEARCH_ROW));
}

/// 把构建出的行按词重新拼起来，让跨行折断的待查文本仍能匹配。
fn flattened(rows: &[Line<'_>]) -> String {
    rows.iter()
        .map(plain)
        .collect::<Vec<_>>()
        .join(" ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn provider_errors_wrap_instead_of_clipping() {
    // 错误文字是用户能拿到的唯一诊断——窄宽度下它整体换行，而不是被悄悄
    // 裁掉尾部。
    use crate::ui::model_view::model_view_lines;
    let mut picker = model_picker(vec![], 0, "x");
    picker.status = ModelLoad::Error("legacy".into());
    picker.errors.push(ModelFetchError {
        provider: "openrouter".into(),
        message: "HTTP 429 too many requests — retry after sixty seconds".into(),
    });
    let rows = model_view_lines(&picker, 40, TALL);
    for line in &rows {
        assert!(
            crate::ui::wrap::cols(plain(line).trim_end()) <= 40,
            "no row leaks past the width: {:?}",
            plain(line)
        );
    }
    assert!(
        flattened(&rows).contains("retry after sixty seconds"),
        "the error's tail survives: {rows:#?}"
    );
}

#[test]
fn the_needs_login_hint_wraps_keeping_its_actionable_tail() {
    // “No provider set up yet — run /login to add one”：结尾就是修复办法；
    // 30 列的终端靠换行把它完整保留下来。
    use crate::ui::model_view::model_view_lines;
    let mut picker = model_picker(vec![], 0, "x");
    picker.status = ModelLoad::NeedsLogin;
    let rows = model_view_lines(&picker, 30, TALL);
    assert!(
        flattened(&rows).contains("run /login to add one"),
        "{rows:#?}"
    );
}

#[test]
fn the_needs_login_hint_does_not_presume_an_api_key() {
    // `/login` 有三条路——订阅、密钥、本地服务——提示若只提密钥，用本地
    // 模型的人就会去找一把永远不会有的钥匙
    // （`docs/providers/local-models.md`）。
    use crate::ui::model_view::model_view_lines;
    let mut picker = model_picker(vec![], 0, "x");
    picker.status = ModelLoad::NeedsLogin;
    let text = flattened(&model_view_lines(&picker, 80, TALL));
    assert!(text.contains("No provider set up yet"), "{text}");
    assert!(!text.contains("API key"), "{text}");
}

#[test]
fn a_cut_model_id_ends_with_an_ellipsis() {
    // 窗口的形态是每条目一行，所以长 id 不能换行——但裁剪必须在用户面对
    // 两个被截成孪生兄弟的条目之前就看得出来。
    let models = vec![model_entry(
        "anthropic/claude-3.5-sonnet-20241022-preview-long",
        "openrouter",
        "Sonnet",
    )];
    let picker = model_picker(models, 0, "x");
    let mut buf = buffer(40, 14);
    render_model_picker(buf.area, &mut buf, &picker);
    let first = (0..buf.area.height)
        .map(|y| row(&buf, y, 40))
        .find(|r| r.contains('→'))
        .expect("the model row");
    assert!(
        first.contains('…') && first.contains("[openrouter]"),
        "the id marks its cut and the tag keeps its seat: {first:?}"
    );
}

#[test]
fn the_counter_suffix_clamps_to_the_width() {
    // 红色的 “{provider} unavailable” 提示过去会画出缓冲区边缘被硬切；
    // 现在拼好的计数行会用暗色 `…` 自行收束。
    use crate::ui::model_view::model_view_lines;
    let mut picker = model_picker(three_models(), 0, "x");
    picker.errors.push(ModelFetchError {
        provider: "a-very-long-provider-name-indeed".into(),
        message: "boom".into(),
    });
    let rows = model_view_lines(&picker, 30, TALL);
    for line in &rows {
        assert!(
            crate::ui::wrap::cols(plain(line).trim_end()) <= 30,
            "no row leaks past the width: {:?}",
            plain(line)
        );
    }
    let counter = rows
        .iter()
        .map(plain)
        .find(|l| l.contains("(1/3)"))
        .expect("the counter row");
    assert!(counter.trim_end().ends_with('…'), "{counter:?}");
}

#[test]
fn a_cut_model_name_detail_ends_with_an_ellipsis() {
    let models = vec![model_entry(
        "m/id",
        "openrouter",
        "A Very Long Friendly Display Name For A Model",
    )];
    let picker = model_picker(models, 0, "x");
    use crate::ui::model_view::model_view_lines;
    let rows = model_view_lines(&picker, 30, TALL);
    let name = rows
        .iter()
        .map(plain)
        .find(|l| l.contains("Model Name:"))
        .expect("the name row");
    assert!(name.trim_end().ends_with('…'), "{name:?}");
}

// --- 失败的 provider 要说清“为什么”，而不只是“失败了”（docs/providers/llm.md） ---

#[test]
fn a_failed_provider_shows_its_reason_beneath_the_list() {
    // 折叠的 `{provider} unavailable` 计数后缀是条死路：它只报 provider 的
    // 名字，别的一概没有。而真正有用的原因——用户据此判断该重跑 /login、
    // 该等待，还是该检查订阅席位——被记录了下来，却从未渲染到任何地方。
    use crate::ui::model_view::model_view_lines;
    let mut picker = model_picker(three_models(), 0, "x");
    picker.errors.push(ModelFetchError {
        provider: "GitHub Copilot".into(),
        message: "HTTP 403: no Copilot subscription on this account".into(),
    });
    let text = model_view_lines(&picker, 70, TALL)
        .iter()
        .map(plain)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("GitHub Copilot unavailable"), "{text}");
    assert!(
        text.contains("no Copilot subscription on this account"),
        "the reason is on the page: {text}"
    );
}

#[test]
fn every_failed_providers_reason_is_shown() {
    use crate::ui::model_view::model_view_lines;
    let mut picker = model_picker(three_models(), 0, "x");
    for (provider, message) in [("GitHub Copilot", "boom"), ("OpenRouter", "kaboom")] {
        picker.errors.push(ModelFetchError {
            provider: provider.into(),
            message: message.into(),
        });
    }
    let text = model_view_lines(&picker, 70, TALL)
        .iter()
        .map(plain)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("2 providers unavailable"), "{text}");
    assert!(text.contains("boom") && text.contains("kaboom"), "{text}");
}

#[test]
fn a_page_length_failure_reason_is_capped_not_left_to_own_the_picker() {
    // 否则，用 HTML 页面回应被拦请求的 provider 会把列表顶出边框之外。
    use crate::ui::model_view::model_view_lines;
    let mut picker = model_picker(three_models(), 0, "x");
    picker.errors.push(ModelFetchError {
        provider: "GitHub Copilot".into(),
        message: "wordy ".repeat(400),
    });
    let rows = model_view_lines(&picker, 70, TALL);
    let reason_rows = rows
        .iter()
        .map(plain)
        .filter(|l| l.contains("wordy"))
        .count();
    assert!(
        reason_rows <= MODEL_ERROR_MAX_ROWS as usize,
        "the reason block is bounded, got {reason_rows} rows"
    );
    // ……而且裁剪要看得出来，否则被拦腰截断的原因读起来就像话本来就在
    // 那里结束了。
    let last = rows
        .iter()
        .map(plain)
        .rfind(|l| l.contains("wordy"))
        .expect("a reason row");
    assert!(last.trim_end().ends_with('…'), "{last:?}");
    for line in &rows {
        assert!(
            crate::ui::wrap::cols(plain(line).trim_end()) <= 70,
            "no row leaks past the width: {:?}",
            plain(line)
        );
    }
}

#[test]
fn a_clean_load_adds_no_reason_rows_at_all() {
    use crate::ui::model_view::model_view_lines;
    let picker = model_picker(three_models(), 0, "x");
    let before = model_view_lines(&picker, 70, TALL).len();
    let mut failed = model_picker(three_models(), 0, "x");
    failed.errors.push(ModelFetchError {
        provider: "GitHub Copilot".into(),
        message: "boom".into(),
    });
    assert!(
        model_view_lines(&failed, 70, TALL).len() > before,
        "the block only exists when something failed"
    );
}

// --- 紧凑页共用的部件（docs/ui/view-flow.md） ---

#[test]
fn the_first_page_that_fits_wins_and_the_pages_after_it_are_never_built() {
    use crate::ui::model_view::first_page_that_fits;
    let built = std::cell::Cell::new(0);
    let page = |rows: usize| {
        built.set(built.get() + 1);
        vec![Line::default(); rows]
    };
    let whole = || page(20);
    let compact = || page(11);
    let smaller = || page(5);
    let chosen = first_page_that_fits(15, &[&whole, &compact, &smaller]);
    assert_eq!(
        chosen.len(),
        11,
        "the whole page is too tall, the compact fits"
    );
    assert_eq!(
        built.get(),
        2,
        "the page after the one that fits is never built"
    );
    assert_eq!(first_page_that_fits(20, &[&whole, &compact]).len(), 20);
}

#[test]
fn when_no_page_fits_the_last_is_used_and_bottom_anchors() {
    use crate::ui::model_view::first_page_that_fits;
    let whole = || vec![Line::default(); 20];
    let compact = || vec![Line::default(); 11];
    assert_eq!(first_page_that_fits(6, &[&whole, &compact]).len(), 11);
}

#[test]
fn the_list_window_names_what_it_hides_on_either_side() {
    use crate::ui::model_view::list_window;
    assert_eq!(list_window(8, 0, 3), (0, 0..3, 5), "pinned to the top");
    assert_eq!(
        list_window(8, 3, 3),
        (2, 2..5, 3),
        "the selection in the middle"
    );
    assert_eq!(list_window(8, 7, 3), (5, 5..8, 0), "pinned to the end");
    assert_eq!(
        list_window(2, 1, 3),
        (0, 0..2, 0),
        "a short list shows whole"
    );
}

#[test]
fn the_compact_list_reserves_a_slot_on_either_side_of_its_window() {
    use crate::ui::model_view::model_compact_list;
    let window = vec![Line::from("a"), Line::from("b"), Line::from("c")];
    let page_rows = |rows: Vec<Line<'static>>| -> Vec<String> {
        rows.iter()
            .map(|l| plain(l).trim_end().to_string())
            .collect()
    };
    assert_eq!(
        page_rows(model_compact_list(2, window.clone(), 4, 40)),
        ["  ↑ 2 more above", "a", "b", "c", "  ↓ 4 more below"]
    );
    // 那个方向什么都没藏：槽位照样保留，留空——无论选中哪项高度都一致，
    // 而且这里本来就是页面想要的空隙。
    assert_eq!(
        page_rows(model_compact_list(0, window, 0, 40)),
        ["", "a", "b", "c", ""]
    );
}

// --- 紧凑页的各个层级：搜索行永远不让位 ---

/// 一个 `len` 行的列表，依次叫 `row 0`、`row 1`……并把 `selected` 标上
/// `→`——即紧凑页的窗口，像所有选择器一样跟随选中项。
fn labelled_window(
    len: usize,
    selected: usize,
) -> impl Fn(usize) -> (usize, Vec<Line<'static>>, usize) {
    move |max| {
        let (above, range, below) = crate::ui::model_view::list_window(len, selected, max);
        let rows = range
            .map(|i| {
                Line::from(if i == selected {
                    format!("→ row {i}")
                } else {
                    format!("  row {i}")
                })
            })
            .collect();
        (above, rows, below)
    }
}

/// `height` 行终端上的紧凑页：`len` 行列表、高亮 `selected`、其下是
/// `tail`，按 trim 后的纯文本行返回。
fn compact_page_at(height: u16, len: usize, selected: usize, tail: &[&str]) -> Vec<String> {
    use crate::ui::model_view::compact_page;
    let search = Line::from("  ❯ query");
    let tail: Vec<Line<'static>> = tail.iter().map(|t| Line::from(t.to_string())).collect();
    compact_page(height, &search, &labelled_window(len, selected), &tail, 20)
        .iter()
        .map(|l| plain(l).trim_end().to_string())
        .collect()
}

#[test]
fn the_compact_page_sheds_a_row_at_a_time_and_never_its_search_line() {
    // 紧凑页若贴底，比终端高时会把搜索行连同光标一起挤进滚屏；再矮两行，
    // 高亮行也会消失。这里改用另一条规则：搜索行和高亮行必须留下，其余
    // 可选项逐行让位，于是每个高度都有一个恰好放得下的页面。
    let rule = "─".repeat(20);
    let rule = rule.as_str();
    let expect = |rows: &[&str]| rows.iter().map(|r| r.to_string()).collect::<Vec<_>>();
    // 紧凑页和其他页面一样紧贴横线：搜索行紧贴顶线，提示紧贴底线。
    let compact = expect(&[
        rule,
        "  ❯ query",
        "  ↑ 4 more above",
        "  row 4",
        "→ row 5",
        "  row 6",
        "  ↓ 4 more below",
        "  hint",
        rule,
    ]);
    assert_eq!(
        compact_page_at(9, 11, 5, &["  hint"]),
        compact,
        "the compact page"
    );
    // 先让出成对的溢出槽位：只有在还能容纳三行时，这两个槽位才值得保留。
    let unslotted = expect(&[
        rule,
        "  ❯ query",
        "  row 4",
        "→ row 5",
        "  row 6",
        "  hint",
        rule,
    ]);
    assert_eq!(
        compact_page_at(8, 11, 5, &["  hint"]),
        unslotted,
        "the pair is two rows"
    );
    assert_eq!(compact_page_at(7, 11, 5, &["  hint"]), unslotted);
    // 然后是顶线——终端已经这么矮，它上面不该再有任何东西。
    assert_eq!(
        compact_page_at(6, 11, 5, &["  hint"]),
        expect(&["  ❯ query", "  row 4", "→ row 5", "  row 6", "  hint", rule])
    );
    // 接着是列表各行，一直剥到高亮那一行。
    assert_eq!(
        compact_page_at(5, 11, 5, &["  hint"]),
        expect(&["  ❯ query", "  row 4", "→ row 5", "  hint", rule])
    );
    assert_eq!(
        compact_page_at(4, 11, 5, &["  hint"]),
        expect(&["  ❯ query", "→ row 5", "  hint", rule])
    );
    // 再是底线、提示，最后只剩高亮行。
    assert_eq!(
        compact_page_at(3, 11, 5, &["  hint"]),
        expect(&["  ❯ query", "→ row 5", "  hint"])
    );
    assert_eq!(
        compact_page_at(2, 11, 5, &["  hint"]),
        expect(&["  ❯ query", "→ row 5"])
    );
    assert_eq!(
        compact_page_at(1, 11, 5, &["  hint"]),
        expect(&["  ❯ query"])
    );
}

#[test]
fn every_compact_page_fits_keeps_its_search_line_and_holds_one_height() {
    for len in [1_usize, 2, 3, 4, 11] {
        for height in 1_u16..=12 {
            let mut heights = Vec::new();
            for selected in 0..len {
                let page_rows = compact_page_at(height, len, selected, &["  hint"]);
                let context = format!("len {len} height {height} at {selected}");
                assert!(
                    page_rows.len() <= usize::from(height),
                    "{context}: {page_rows:#?}"
                );
                assert!(
                    page_rows.iter().any(|t| t == "  ❯ query"),
                    "{context}: the search line stays: {page_rows:#?}"
                );
                if height >= 2 {
                    let mark = format!("→ row {selected}");
                    assert!(page_rows.contains(&mark), "{context}: {page_rows:#?}");
                }
                if height >= 3 {
                    assert!(
                        page_rows.iter().any(|t| t == "  hint"),
                        "{context}: {page_rows:#?}"
                    );
                }
                assert!(
                    page_rows
                        .windows(2)
                        .all(|pair| !(pair[0].is_empty() && pair[1].is_empty())),
                    "{context}: two blank rows stack: {page_rows:#?}"
                );
                let rule = "─".repeat(20);
                assert!(
                    !(page_rows.first() == Some(&rule)
                        && page_rows.get(1).is_some_and(String::is_empty)),
                    "{context}: a blank row hugs the top rule: {page_rows:#?}"
                );
                assert!(
                    !(page_rows.last() == Some(&rule)
                        && page_rows.iter().rev().nth(1).is_some_and(String::is_empty)),
                    "{context}: a blank row hugs the bottom rule: {page_rows:#?}"
                );
                heights.push(page_rows.len());
            }
            assert!(
                heights.windows(2).all(|pair| pair[0] == pair[1]),
                "len {len} height {height}: one height at every selection: {heights:?}"
            );
        }
    }
}

#[test]
fn a_page_with_no_tail_closes_on_its_list() {
    // `/model` 的占位页在列表下方没有内容，页面就在列表处收尾：若在这里
    // 留一个空的 `↓` 槽位，它会贴住底线（`docs/ui/view-flow.md` 的
    // *The frame hugs its content*）。搜索行下方的 `↑` 槽位则是页面本来
    // 就要保留的空隙。
    let rule = "─".repeat(20);
    assert_eq!(
        compact_page_at(20, 2, 0, &[]),
        [
            rule.as_str(),
            "  ❯ query",
            "",
            "→ row 0",
            "  row 1",
            rule.as_str()
        ]
        .map(str::to_string)
    );
    assert_eq!(
        compact_page_at(4, 2, 0, &[]),
        ["  ❯ query", "→ row 0", "  row 1", rule.as_str()].map(str::to_string)
    );
}

#[test]
fn a_placeholder_window_is_whole_until_the_list_would_shrink() {
    use crate::ui::model_view::placeholder_window;
    let block: Vec<Line<'static>> = (0..4).map(|i| Line::from(format!("line {i}"))).collect();
    let rows = |max| {
        placeholder_window(&block, max)
            .1
            .iter()
            .map(plain)
            .collect::<Vec<_>>()
    };
    assert_eq!(placeholder_window(&block, 3).0, 0, "nothing hidden above");
    assert_eq!(placeholder_window(&block, 3).2, 0, "nothing hidden below");
    assert_eq!(rows(3), ["line 0", "line 1", "line 2", "line 3"], "whole");
    assert_eq!(rows(2), ["line 0", "line 1"], "its head");
    assert_eq!(rows(1), ["line 0"]);
}

// --- 紧凑页：矮终端也要把选项留在屏幕上 ---

/// 足以容纳整页的终端高度。
const TALL: u16 = 200;

/// 已就绪的选择器：十二个模型，第一个高亮且为当前激活项。
fn stub_picker() -> ModelPicker {
    let models = (0..12)
        .map(|i| {
            model_entry(
                &format!("vendor/model-{i:02}"),
                "openrouter",
                &format!("Vendor: Model {i}"),
            )
        })
        .collect();
    model_picker(models, 0, "vendor/model-00")
}

fn fit_page(picker: &ModelPicker, width: u16, height: u16) -> Vec<String> {
    crate::ui::model_view::model_view_lines(picker, width, height)
        .iter()
        .map(|l| plain(l).trim_end().to_string())
        .collect()
}

fn is_rule_row(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|c| c == '─')
}

#[test]
fn a_short_terminal_keeps_the_model_choices_on_screen() {
    // 整页——十行列表、计数行和名字行——共 17 行；在 12 行终端上贴底时，
    // 搜索行和高亮模型会被挤进滚屏。现在计数行和错误行让位，三个模型
    // 落在保留槽位之间；由于 `/model` 没有自己的提示行，页面把高亮模型的
    // 名字行放在提示的位置，从而保持与同族页面一致的形状。
    let picker = stub_picker();
    assert_eq!(fit_page(&picker, 70, TALL).len(), 17, "the whole page");
    let page_rows = fit_page(&picker, 70, 12);
    assert_eq!(page_rows.len(), 12, "{page_rows:#?}");
    assert!(is_rule_row(&page_rows[0]), "{page_rows:#?}");
    assert_eq!(
        page_rows[1], "  Select model",
        "the header stays: {page_rows:#?}"
    );
    assert_eq!(page_rows[3], "", "{page_rows:#?}");
    assert_eq!(page_rows[4], "  ❯", "the search line: {page_rows:#?}");
    assert_eq!(
        page_rows[5], "",
        "nothing above the first row: {page_rows:#?}"
    );
    assert!(
        page_rows[6].starts_with("  → vendor/model-00"),
        "{page_rows:#?}"
    );
    assert!(
        page_rows[7].starts_with("    vendor/model-01"),
        "{page_rows:#?}"
    );
    assert!(
        page_rows[8].starts_with("    vendor/model-02"),
        "{page_rows:#?}"
    );
    assert_eq!(page_rows[9], "  ↓ 9 more below", "{page_rows:#?}");
    assert!(
        page_rows[10].contains("Vendor: Model 0"),
        "the name line: {page_rows:#?}"
    );
    assert!(is_rule_row(&page_rows[11]), "{page_rows:#?}");
    assert!(
        !page_rows.iter().any(|t| t.contains("(1/12)")),
        "no counter: {page_rows:#?}"
    );
    // 再矮一行，表头让位：搜索行直接贴住横线。
    let page_rows = fit_page(&picker, 70, 11);
    assert_eq!(page_rows.len(), 9, "{page_rows:#?}");
    assert_eq!(page_rows[1], "  ❯", "the search line: {page_rows:#?}");
    assert_eq!(
        page_rows[2], "",
        "nothing above the first row: {page_rows:#?}"
    );
    assert!(
        page_rows[3].starts_with("  → vendor/model-00"),
        "{page_rows:#?}"
    );
    assert_eq!(page_rows[6], "  ↓ 9 more below", "{page_rows:#?}");
    assert!(page_rows[7].contains("Vendor: Model 0"), "{page_rows:#?}");
    assert!(is_rule_row(&page_rows[8]), "{page_rows:#?}");
}

#[test]
fn the_compact_model_window_rides_the_selection_and_holds_still() {
    let mut picker = stub_picker();
    picker.selected = 6;
    let page_rows = fit_page(&picker, 70, 12);
    assert_eq!(page_rows[5], "  ↑ 5 more above", "{page_rows:#?}");
    assert!(
        page_rows[7].starts_with("  → vendor/model-06"),
        "{page_rows:#?}"
    );
    assert_eq!(page_rows[9], "  ↓ 4 more below", "{page_rows:#?}");
    for i in 0..12 {
        picker.selected = i;
        assert_eq!(
            fit_page(&picker, 70, 12).len(),
            12,
            "selection {i} moved the frame"
        );
    }
}

#[test]
fn the_whole_model_page_returns_once_it_fits() {
    let picker = stub_picker();
    let whole = u16::try_from(fit_page(&picker, 70, TALL).len()).expect("rows");
    let has_counter = |page_rows: &[String]| page_rows.iter().any(|t| t.contains("(1/12)"));
    assert!(
        has_counter(&fit_page(&picker, 70, whole)),
        "whole at its own height"
    );
    assert!(
        !has_counter(&fit_page(&picker, 70, whole - 1)),
        "compact a row short"
    );
}

#[test]
fn a_placeholder_page_sheds_like_the_list_page() {
    // 加载中、缺密钥、所有 provider 都失败、什么都没匹配到：占位行代替
    // 列表，页面按同样的层级让位，并始终把搜索行——用户输入的内容——
    // 留在占位行上方。终端够高时，它还是原来的页面：占位行与搜索行隔一个
    // 空行，底部以横线收尾。
    let mut picker = stub_picker();
    picker.query = "zzz".into();
    let rule = "─".repeat(70);
    assert_eq!(
        fit_page(&picker, 70, TALL),
        [
            rule.as_str(),
            "  Select model",
            "  Applies to this session and new ones in this directory",
            "",
            "  ❯ zzz",
            "",
            "  No matching models",
            rule.as_str()
        ]
        .map(str::to_string)
    );
    assert_eq!(
        fit_page(&picker, 70, 7),
        [
            rule.as_str(),
            "  ❯ zzz",
            "",
            "  No matching models",
            rule.as_str()
        ]
        .map(str::to_string),
        "the header yields first"
    );
    assert_eq!(
        fit_page(&picker, 70, 4),
        [
            rule.as_str(),
            "  ❯ zzz",
            "  No matching models",
            rule.as_str()
        ]
        .map(str::to_string)
    );
    assert_eq!(
        fit_page(&picker, 70, 3),
        ["  ❯ zzz", "  No matching models", rule.as_str()].map(str::to_string)
    );
}

#[test]
fn the_cursor_sits_on_the_compact_model_search_line() {
    let mut app = App::new();
    app.open_model_picker("vendor/model-00");
    app.set_models(stub_picker().models);
    // 12 行时紧凑页还保留表头，11 行时表头已经让位。
    for (rows, search, page) in [(12, MODEL_SEARCH_ROW, 12), (11, SEARCH_ROW, 9)] {
        let height = model_picker_height(&app, 70, rows).expect("open");
        assert_eq!(height, page, "the compact page");
        let area = Rect::new(0, 1, 70, height);
        let (_, y) = cursor_position(area, &app);
        assert_eq!(y, 1 + search, "{rows} rows: on the search line");
        assert!(
            crate::ui::view_flow(&app, 70, rows, 1000).is_none(),
            "nothing flows"
        );
    }
}

// --- 终端比紧凑页还矮时，搜索行仍然保留 ---

fn full_model_page(picker: &ModelPicker, width: u16, height: u16) -> Vec<String> {
    crate::ui::model_view::model_view_lines(picker, width, height)
        .iter()
        .map(|l| plain(l).trim_end().to_string())
        .collect()
}

#[test]
fn a_tiny_terminal_keeps_the_model_search_line() {
    // `/model` 没有提示行：它的尾部就是高亮模型的名字。
    let picker = stub_picker();
    assert_sheds_to_its_search_line(
        |height| full_model_page(&picker, 70, height),
        "",
        "→ vendor/model-00",
        "Vendor: Model 0",
    );
    let mut app = App::new();
    app.open_model_picker("vendor/model-00");
    app.set_models(stub_picker().models);
    for height in 1..=10 {
        let page = full_model_page(
            app.overlays.model_picker.as_ref().expect("open"),
            70,
            height,
        );
        assert_caret_on_search_line(&app, &page, 70, "");
    }
}

#[test]
fn a_tiny_terminal_keeps_the_model_search_line_over_a_placeholder() {
    // 加载中、出错、无匹配：没有尾部，占位行代替列表。
    let mut picker = model_picker(three_models(), 0, "x");
    picker.query = "zzzz".into();
    for height in 1..=10_u16 {
        let page_rows = full_model_page(&picker, 70, height);
        assert!(
            page_rows.len() <= usize::from(height),
            "{height}: {page_rows:#?}"
        );
        assert!(
            page_rows.iter().any(|t| t == "  ❯ zzzz"),
            "{height}: {page_rows:#?}"
        );
        if height >= 2 {
            assert!(
                page_rows.iter().any(|t| t.contains("No matching models")),
                "{height}: {page_rows:#?}"
            );
        }
    }
}

#[test]
fn a_multi_provider_list_heads_each_provider_and_drops_the_tag() {
    // #25：跨 provider 的列表按加粗的 provider 标题分组，而 `[provider]`
    // 标签在标题下已属多余，于是把列宽让给 id。计数行和 `Model Name:`
    // 行仍然只统计模型。
    use crate::ui::model_view::model_view_lines;
    let picker = model_picker(
        vec![
            model_entry("b/y", "a0_venice", "B Y"),
            model_entry("a/x", "openrouter", "A X"),
            model_entry("c/z", "openrouter", "C Z"),
        ],
        0,
        "b/y",
    );
    let page_rows: Vec<String> = model_view_lines(&picker, 90, 200)
        .iter()
        .map(|l| plain(l).trim_end().to_string())
        .collect();
    assert_eq!(
        &page_rows[6..11],
        [
            "  a0_venice",
            "  → b/y ✓",
            "  openrouter",
            "    a/x",
            "    c/z",
        ],
        "one heading per provider, no [provider] tag on the rows"
    );
    assert_eq!(page_rows[11], "    (1/3)", "the counter counts models");
    assert_eq!(
        page_rows[13], "    Model Name: B Y",
        "the name line follows the highlighted model, not the row"
    );
}

#[test]
fn the_highlight_moves_over_models_not_provider_headings() {
    // `selected` 指向的是 `matches()`，所以从第一个 provider 的模型迈一步，
    // 会落到下一个 provider 的首个模型，而不是落到它的标题上。
    use crate::ui::model_view::model_view_lines;
    let mut picker = model_picker(
        vec![
            model_entry("b/y", "a0_venice", "B Y"),
            model_entry("a/x", "openrouter", "A X"),
            model_entry("c/z", "openrouter", "C Z"),
        ],
        1,
        "b/y",
    );
    picker.selected = 1;
    let page_rows: Vec<String> = model_view_lines(&picker, 90, 200)
        .iter()
        .map(|l| plain(l).trim_end().to_string())
        .collect();
    assert_eq!(
        page_rows[6], "  a0_venice",
        "the heading itself is not selected"
    );
    assert_eq!(
        page_rows[9],
        "  → a/x",
        "the arrow sits on the first openrouter model: {:?}",
        &page_rows[6..11]
    );
}

#[test]
fn a_window_that_clips_a_heading_keeps_the_tag_on_its_models() {
    // 矮终端上，分组窗口可能从组中间开始。此时标题在屏幕外，这些行就
    // 保留 `[provider]` 标签，免得让 provider 成为谜；下一组的标题在窗口
    // 里，其下的行便去掉标签。
    use crate::ui::model_view::model_view_lines;
    let picker = model_picker(
        vec![
            model_entry("alpha/model-00", "alpha", "Alpha 0"),
            model_entry("alpha/model-01", "alpha", "Alpha 1"),
            model_entry("alpha/model-02", "alpha", "Alpha 2"),
            model_entry("beta/model-00", "beta", "Beta 0"),
            model_entry("beta/model-01", "beta", "Beta 1"),
            model_entry("beta/model-02", "beta", "Beta 2"),
        ],
        2,
        "x",
    );
    let page_rows: Vec<String> = model_view_lines(&picker, 90, 12)
        .iter()
        .map(|l| plain(l).trim_end().to_string())
        .collect();
    assert!(
        page_rows.iter().any(|t| t == "  → alpha/model-02 [alpha]"),
        "the selected model kept its tag under a clipped heading: {page_rows:?}"
    );
    assert!(
        !page_rows.iter().any(|t| t == "  alpha"),
        "the alpha heading is above the window: {page_rows:?}"
    );
    assert!(
        page_rows.iter().any(|t| t == "  beta"),
        "the beta heading is in the window: {page_rows:?}"
    );
}
