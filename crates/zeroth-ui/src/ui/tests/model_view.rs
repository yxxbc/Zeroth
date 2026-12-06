//! 内联 `/model` 选择器（`docs/providers/llm.md`）。

use super::*;
use crate::ui::model_view::{
    compact_page, first_page_that_fits, list_window, model_compact_list, model_view_lines,
    placeholder_window,
};
use crate::ui::theme::{
    MODEL_ERROR_MAX_ROWS, MODEL_MENU_MAX_ROWS, error_color, model_selected_color,
};

/// 副标题占得到一行时，搜索行（`❯`）在整页中的行号：顶线 0、标题 1、
/// 副标题 2、空行 3、搜索 4。
const MODEL_SEARCH_ROW: u16 = 4;

/// 列表首行（或占位行）的行号：搜索行之后隔一个空行。
const MODEL_FIRST_ROW: u16 = MODEL_SEARCH_ROW + 2;

/// 足以装下完整页面的终端高度。
const TALL: u16 = 200;

/// 同一个桩 provider 报出的十二个模型。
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

/// 把渲染出的行变成去掉行尾空白的纯文本。
fn texts(lines: &[Line<'_>]) -> Vec<String> {
    lines
        .iter()
        .map(|line| plain(line).trim_end().to_string())
        .collect()
}

/// 按给定尺寸构建 `/model` 页面的纯文本行。
fn page(picker: &ModelPicker, width: u16, height: u16) -> Vec<String> {
    texts(&model_view_lines(picker, width, height))
}

/// 高度充裕时的整页文本。
fn full_page(picker: &ModelPicker, width: u16) -> Vec<String> {
    page(picker, width, TALL)
}

/// 把所有行按词重新拼平，便于查找跨行折断的文案。
fn squashed(lines: &[Line<'_>]) -> String {
    let joined = lines.iter().map(plain).collect::<Vec<_>>().join(" ");
    joined.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 把页面画进指定尺寸的新缓冲区。
fn painted(picker: &ModelPicker, width: u16, height: u16) -> Buffer {
    let mut buf = buffer(width, height);
    render_model_picker(buf.area, &mut buf, picker);
    buf
}

/// 一行是否整行都是横线。
fn is_rule(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|ch| ch == '─')
}

/// 把多行文本块切成逐行列表，用来书写整页期望。
fn block_lines(block: &str) -> Vec<String> {
    block.lines().map(str::to_string).collect()
}

/// 仍在加载中的空选择器（激活 id 为 `x`）。
fn pending_picker() -> ModelPicker {
    ModelPicker {
        active_id: "x".into(),
        ..ModelPicker::default()
    }
}

/// 带某个加载状态的选择器。
fn picker_status(status: ModelLoad) -> ModelPicker {
    ModelPicker {
        status,
        active_id: "x".into(),
        ..ModelPicker::default()
    }
}

/// 只有一个模型的选择器。
fn one_model(id: &str, provider: &str, name: &str) -> ModelPicker {
    model_picker(vec![model_entry(id, provider, name)], 0, "x")
}

/// 打开选择器并装入三个模型的应用。
fn app_with_three_models() -> App {
    let mut app = App::new();
    app.open_model_picker("x");
    app.set_models(three_models());
    app
}

#[test]
fn the_whole_page_is_titled_and_lists_seven_models_under_the_search_prompt() {
    // 用户给的版式：标题下有说明这一选择影响范围的暗色行；随后空行、搜索行、
    // 空行、七行内容（它们的 `→` 正落在 `❯` 下方）、计数（可带加载状态），
    // 最后是高亮模型的名字，挂在 id 之下。
    let mut picker = model_picker(stub_catalog(), 0, "stub/model-00");
    picker.pending = 1;
    let rows = page(&picker, 90, 200);
    let rule = "─".repeat(90);
    let expected = format!(
        "{rule}\n  Select model\n  Applies to this session and new ones in this directory\n\n  ❯\n\n  → stub/model-00 [stub] ✓\n    stub/model-01 [stub]\n    stub/model-02 [stub]\n    stub/model-03 [stub]\n    stub/model-04 [stub]\n    stub/model-05 [stub]\n    stub/model-06 [stub]\n    (1/12)   ·   loading more…\n\n    Model Name: Stub: Model 0\n{rule}"
    );
    assert_eq!(rows, block_lines(&expected));
    assert_eq!(MODEL_MENU_MAX_ROWS, 7, "seven list rows");
}

#[test]
fn a_placeholder_page_keeps_the_header_over_its_search_line() {
    let rows = page(&pending_picker(), 90, 200);
    let rule = "─".repeat(90);
    let expected = format!(
        "{rule}\n  Select model\n  Applies to this session and new ones in this directory\n\
         \n  ❯\n\n  Loading models…\n{rule}"
    );
    assert_eq!(rows, block_lines(&expected));
}

#[test]
fn model_picker_frames_with_rules_under_its_title() {
    let picker = model_picker(three_models(), 0, "anthropic/claude-3-haiku");
    let buf = painted(&picker, 60, 20);
    // 顶线之下紧接标题（没有填充行），然后副标题、空行、搜索行。
    assert!(row(&buf, 0, 60).starts_with('─'), "the top rule");
    assert_eq!(row(&buf, 1, 60).trim_end(), "  Select model");
    assert!(
        row(&buf, MODEL_SEARCH_ROW, 60).contains('❯'),
        "the search line sits below the header"
    );
}

#[test]
fn the_picker_frame_hugs_its_content_in_every_state() {
    // 无论显示真实列表（以 `Model Name:` 收尾）还是占位行，搜索行都紧贴
    // 开场横线、最后内容紧贴收尾横线，中间不得出现填充行。
    let ready = model_picker(three_models(), 0, "x");
    let mut unmatched = model_picker(three_models(), 0, "x");
    unmatched.query = "zzzz".into();
    let mut partial = model_picker(three_models(), 0, "x");
    partial.errors.push(ModelFetchError {
        provider: "Agent Zero API".into(),
        message: "HTTP 401".into(),
    });
    let states = [
        ("a ready list", ready),
        ("a search matching nothing", unmatched),
        ("a list with a failed provider", partial),
        ("the loading placeholder", pending_picker()),
        (
            "the error placeholder",
            picker_status(ModelLoad::Error("401 bad key".into())),
        ),
        ("the login hint", picker_status(ModelLoad::NeedsLogin)),
    ];
    for (label, picker) in states {
        assert_frame_hugs_content(label, &model_view_lines(&picker, 60, u16::MAX));
    }
}

#[test]
fn model_picker_shows_the_search_prompt_and_query() {
    let mut picker = model_picker(three_models(), 0, "x");
    picker.query = "haiku".into();
    let buf = painted(&picker, 60, 20);
    let search = row(&buf, MODEL_SEARCH_ROW, 60);
    assert!(search.contains("❯ haiku"), "{search:?}");
    // `❯` 用青色。
    assert_eq!(buf[(2, MODEL_SEARCH_ROW)].fg, model_selected_color());
}

#[test]
fn model_picker_counter_and_name_reflect_the_selection() {
    let picker = model_picker(three_models(), 2, "x");
    // 缓冲区取选择器的自然高度：10 行外框加 3 行列表。否则 Min(0) 的列表
    // 会伸展，把计数行和名字行推下去。
    let buf = painted(&picker, 60, 13);
    let counter = row(&buf, MODEL_FIRST_ROW + 3, 60);
    assert!(counter.starts_with("    (3/3)"), "the counter: {counter:?}");
    let name = row(&buf, MODEL_FIRST_ROW + 5, 60);
    assert!(
        name.starts_with("    Model Name: MoonshotAI: Kimi K2.6"),
        "the name line: {name:?}"
    );
    // 收尾横线紧贴名字，末尾不留空行。
    assert!(row(&buf, 12, 60).starts_with('─'), "the bottom rule");
}

#[test]
fn model_list_keeps_the_selection_centered_not_pinned_to_an_edge() {
    // 30 个模型、选中第 15 个：两侧空间都很充裕。旧版贴底窗口正是在这里
    // 出错——它把高亮钉在最后一条可见行上。
    let catalog = (0..30)
        .map(|i| {
            let id = format!("openrouter/model-{i:02}");
            model_entry(&id, "openrouter", &format!("Model {i}"))
        })
        .collect();
    let picker = model_picker(catalog, 15, "x");
    let buf = painted(&picker, 60, 20);
    let list: Vec<String> = (MODEL_FIRST_ROW..MODEL_FIRST_ROW + MODEL_MENU_MAX_ROWS)
        .map(|y| row(&buf, y, 60))
        .collect();
    // 高亮位于窗口正中，并带 `→` 标记。
    let middle = &list[MODEL_MENU_MAX_ROWS as usize / 2];
    assert!(
        middle.contains("model-15") && middle.contains('→'),
        "the selection is centered: {middle:?}"
    );
    let all = list.join("\n");
    assert!(all.contains("model-12"), "rows above: {all:?}");
    assert!(
        all.contains("model-18"),
        "rows below, which the old window hid: {all:?}"
    );
}

#[test]
fn model_picker_shows_a_loading_placeholder() {
    let picker = pending_picker();
    assert_eq!(picker.status, ModelLoad::Loading);
    let buf = painted(&picker, 60, 20);
    let list = row(&buf, MODEL_FIRST_ROW, 60);
    assert!(list.contains("Loading models…"), "{list:?}");
}

#[test]
fn model_picker_placeholder_closes_the_page() {
    // 没有计数和名字可显示时，这些细节行整体塌缩：占位行直接贴住底边横线，
    // 不再悬在真实模型才有的三行留白之上。缓冲区取自然高度，Min(0) 的列表
    // 便无法撑进空隙。
    let picker = pending_picker();
    assert_eq!(picker.status, ModelLoad::Loading);
    // 四行外框加一行占位列表 = 5。
    let buf = painted(&picker, 60, 5);
    assert!(row(&buf, 0, 60).starts_with('─'), "the top rule");
    assert!(row(&buf, 3, 60).contains("Loading models…"), "the list row");
    assert!(row(&buf, 4, 60).starts_with('─'), "the bottom rule");
}

#[test]
fn model_picker_shows_an_error_placeholder_in_red() {
    let picker = picker_status(ModelLoad::Error("401 bad key".into()));
    let buf = painted(&picker, 60, 20);
    let list = row(&buf, MODEL_FIRST_ROW, 60);
    assert!(list.contains("Error: 401 bad key"), "{list:?}");
    assert_eq!(buf[(2, MODEL_FIRST_ROW)].fg, error_color());
}

#[test]
fn model_picker_shows_no_match_when_the_query_filters_everything() {
    let mut picker = model_picker(three_models(), 0, "x");
    picker.query = "zzzz".into();
    let buf = painted(&picker, 60, 20);
    assert!(row(&buf, MODEL_FIRST_ROW, 60).contains("No matching models"));
}

#[test]
fn model_picker_waits_for_every_provider_before_showing_no_match() {
    // provider 还没全部应答时，不能说查询真的没有匹配——仍在抓取的 provider
    // 里可能就有。计数归零之前，占位行保持 `Loading models…`。
    let mut picker = model_picker(three_models(), 0, "x");
    picker.query = "chatgpt".into();
    picker.pending = 1;
    let buf = painted(&picker, 60, 20);
    let waiting = row(&buf, MODEL_FIRST_ROW, 60);
    assert!(waiting.contains("Loading models…"), "{waiting:?}");
    assert!(!waiting.contains("No matching models"), "{waiting:?}");
    // 全部应答后，查询确实匹配不到任何模型。
    picker.pending = 0;
    let buf = painted(&picker, 60, 20);
    let settled = row(&buf, MODEL_FIRST_ROW, 60);
    assert!(settled.contains("No matching models"), "{settled:?}");
}

#[test]
fn cursor_sits_at_the_end_of_the_model_search_query() {
    let mut app = app_with_three_models();
    app.overlays.model_picker.as_mut().unwrap().query = "hai".into();
    let area = Rect::new(0, 0, 60, model_picker_height(&app, 60, 40).unwrap());
    let (x, y) = cursor_position(area, &app);
    // 缩进 2 + 提示符 2 + `hai` 3 = 7，落在表头下方那一行。
    assert_eq!((x, y), (7, MODEL_SEARCH_ROW));
}

#[test]
fn provider_errors_wrap_instead_of_clipping() {
    // 错误文字是用户唯一的诊断依据：窄屏下整段换行，不能悄悄裁掉结尾。
    let mut picker = model_picker(vec![], 0, "x");
    picker.status = ModelLoad::Error("legacy".into());
    picker.errors.push(ModelFetchError {
        provider: "openrouter".into(),
        message: "HTTP 429 too many requests — retry after sixty seconds".into(),
    });
    let rows = model_view_lines(&picker, 40, TALL);
    assert_no_row_exceeds(&rows, 40);
    assert!(
        squashed(&rows).contains("retry after sixty seconds"),
        "the tail of the error survives: {rows:#?}"
    );
}

/// 每一行去掉尾部空白后都不得超出 `width` 列。
fn assert_no_row_exceeds(rows: &[Line<'_>], width: usize) {
    for line in rows {
        let text = plain(line);
        assert!(
            crate::ui::wrap::cols(text.trim_end()) <= width,
            "a row leaked past {width} columns: {text:?}"
        );
    }
}

#[test]
fn the_needs_login_hint_wraps_keeping_its_actionable_tail() {
    // “No provider set up yet — run /login to add one”：结尾就是解决办法，
    // 30 列的终端靠换行把它完整留住。
    let mut picker = model_picker(vec![], 0, "x");
    picker.status = ModelLoad::NeedsLogin;
    let rows = model_view_lines(&picker, 30, TALL);
    assert!(
        squashed(&rows).contains("run /login to add one"),
        "{rows:#?}"
    );
}

#[test]
fn the_needs_login_hint_does_not_presume_an_api_key() {
    // `/login` 支持订阅、密钥、本地服务三条路；提示若只谈密钥，用本地模型的
    // 人就会去找一把根本不存在的钥匙（`docs/providers/local-models.md`）。
    let mut picker = model_picker(vec![], 0, "x");
    picker.status = ModelLoad::NeedsLogin;
    let text = squashed(&model_view_lines(&picker, 80, TALL));
    assert!(text.contains("No provider set up yet"), "{text}");
    assert!(!text.contains("API key"), "{text}");
}

#[test]
fn a_cut_model_id_ends_with_an_ellipsis() {
    // 窗口每条目一行，长 id 不能折行；但裁剪必须看得出来，免得两个被截成
    // 双胞胎的条目无从分辨。
    let picker = one_model(
        "anthropic/claude-3.5-sonnet-20241022-preview-long",
        "openrouter",
        "Sonnet",
    );
    let buf = painted(&picker, 40, 14);
    let first = (0..buf.area.height)
        .map(|y| row(&buf, y, 40))
        .find(|line| line.contains('→'))
        .expect("the model row");
    assert!(
        first.contains('…') && first.contains("[openrouter]"),
        "the id shows its cut and the tag keeps its seat: {first:?}"
    );
}

#[test]
fn the_counter_suffix_clamps_to_the_width() {
    // 红色 `{provider} unavailable` 提示过去会被缓冲区边缘硬切；现在计数行
    // 用暗色 `…` 自行收束。
    let mut picker = model_picker(three_models(), 0, "x");
    picker.errors.push(ModelFetchError {
        provider: "a-very-long-provider-name-indeed".into(),
        message: "boom".into(),
    });
    let rows = model_view_lines(&picker, 30, TALL);
    assert_no_row_exceeds(&rows, 30);
    let counter = rows
        .iter()
        .map(plain)
        .find(|line| line.contains("(1/3)"))
        .expect("the counter row");
    assert!(counter.trim_end().ends_with('…'), "{counter:?}");
}

#[test]
fn a_cut_model_name_detail_ends_with_an_ellipsis() {
    let picker = one_model(
        "m/id",
        "openrouter",
        "A Very Long Friendly Display Name For A Model",
    );
    let rows = model_view_lines(&picker, 30, TALL);
    let name = rows
        .iter()
        .map(plain)
        .find(|line| line.contains("Model Name:"))
        .expect("the name row");
    assert!(name.trim_end().ends_with('…'), "{name:?}");
}

// --- 失败的 provider 要讲清“为什么”，不只是一句“失败了”
//     （docs/providers/llm.md） ---

#[test]
fn a_failed_provider_shows_its_reason_beneath_the_list() {
    // 折叠的 `{provider} unavailable` 后缀是死路：只报名字，其余一概没有。
    // 用户据此决定重跑 /login、再等等、还是查订阅席位——这些有用原因被记录
    // 了却从未渲染。
    let mut picker = model_picker(three_models(), 0, "x");
    picker.errors.push(ModelFetchError {
        provider: "GitHub Copilot".into(),
        message: "HTTP 403: no Copilot subscription on this account".into(),
    });
    let text = page(&picker, 70, TALL).join("\n");
    assert!(text.contains("GitHub Copilot unavailable"), "{text}");
    assert!(
        text.contains("no Copilot subscription on this account"),
        "the reason is visible: {text}"
    );
}

#[test]
fn every_failed_providers_reason_is_shown() {
    let mut picker = model_picker(three_models(), 0, "x");
    for (provider, message) in [("GitHub Copilot", "boom"), ("OpenRouter", "kaboom")] {
        picker.errors.push(ModelFetchError {
            provider: provider.into(),
            message: message.into(),
        });
    }
    let text = page(&picker, 70, TALL).join("\n");
    assert!(text.contains("2 providers unavailable"), "{text}");
    assert!(text.contains("boom") && text.contains("kaboom"), "{text}");
}

#[test]
fn a_page_length_failure_reason_is_capped_not_left_to_own_the_picker() {
    // 否则，用 HTML 错误页回应被拦请求的 provider 会把列表顶出边框。
    let mut picker = model_picker(three_models(), 0, "x");
    picker.errors.push(ModelFetchError {
        provider: "GitHub Copilot".into(),
        message: "wordy ".repeat(400),
    });
    let rows = model_view_lines(&picker, 70, TALL);
    let reason_rows = rows
        .iter()
        .map(plain)
        .filter(|line| line.contains("wordy"))
        .count();
    assert!(
        reason_rows <= MODEL_ERROR_MAX_ROWS as usize,
        "the reason block is bounded, got {reason_rows} rows"
    );
    // 裁剪也得看得出来，否则半截原因读起来像话说完了。
    let last = rows
        .iter()
        .map(plain)
        .rfind(|line| line.contains("wordy"))
        .expect("a reason row");
    assert!(last.trim_end().ends_with('…'), "{last:?}");
    assert_no_row_exceeds(&rows, 70);
}

#[test]
fn a_clean_load_adds_no_reason_rows_at_all() {
    let picker = model_picker(three_models(), 0, "x");
    let before = model_view_lines(&picker, 70, TALL).len();
    let mut failed = model_picker(three_models(), 0, "x");
    failed.errors.push(ModelFetchError {
        provider: "GitHub Copilot".into(),
        message: "boom".into(),
    });
    assert!(
        model_view_lines(&failed, 70, TALL).len() > before,
        "the block exists only after a failure"
    );
}

// --- 紧凑页共用的部件（docs/ui/view-flow.md） ---

#[test]
fn the_first_page_that_fits_wins_and_the_pages_after_it_are_never_built() {
    let built = std::cell::Cell::new(0);
    let page_of = |rows: usize| {
        built.set(built.get() + 1);
        vec![Line::default(); rows]
    };
    let whole = || page_of(20);
    let compact = || page_of(11);
    let smaller = || page_of(5);
    let chosen = first_page_that_fits(15, &[&whole, &compact, &smaller]);
    assert_eq!(chosen.len(), 11, "the compact page is the first to fit");
    assert_eq!(built.get(), 2, "pages after the fitting one stay unbuilt");
    assert_eq!(first_page_that_fits(20, &[&whole, &compact]).len(), 20);
}

#[test]
fn when_no_page_fits_the_last_is_used_and_bottom_anchors() {
    let grand = || vec![Line::default(); 20];
    let short = || vec![Line::default(); 11];
    assert_eq!(first_page_that_fits(6, &[&grand, &short]).len(), 11);
}

#[test]
fn the_list_window_names_what_it_hides_on_either_side() {
    let cases = [
        (8, 0, 3, (0, 0..3, 5), "pinned to the top"),
        (8, 7, 3, (5, 5..8, 0), "pinned to the end"),
        (8, 3, 3, (2, 2..5, 3), "selection in the middle"),
        (2, 1, 3, (0, 0..2, 0), "a short list shows whole"),
    ];
    for (len, selected, max, want, label) in cases {
        assert_eq!(list_window(len, selected, max), want, "{label}");
    }
}

#[test]
fn the_compact_list_reserves_a_slot_on_either_side_of_its_window() {
    let window = vec![Line::from("a"), Line::from("b"), Line::from("c")];
    assert_eq!(
        texts(&model_compact_list(2, window.clone(), 4, 40)),
        ["  ↑ 2 more above", "a", "b", "c", "  ↓ 4 more below"]
    );
    // 该方向没有隐藏内容时，槽位仍保留为空：各选中项高度一致，而且这里
    // 本来就需要这段空隙。
    assert_eq!(
        texts(&model_compact_list(0, window, 0, 40)),
        ["", "a", "b", "c", ""]
    );
}

// --- 紧凑页的让位层级：搜索行永远保留 ---

/// 一个 `len` 行的列表，名为 `row 0`……并把 `selected` 标上 `→`——即跟随
/// 选中项移动的紧凑页窗口。
fn labelled_window(
    len: usize,
    selected: usize,
) -> impl Fn(usize) -> (usize, Vec<Line<'static>>, usize) {
    move |max| {
        let (above, range, below) = list_window(len, selected, max);
        let mark = |i: usize| if i == selected { "→ row" } else { "  row" };
        let rows = range
            .map(|i| Line::from(format!("{} {i}", mark(i))))
            .collect();
        (above, rows, below)
    }
}

/// 在 `height` 行的终端上构建紧凑页：`len` 行列表、高亮 `selected`、
/// 其下接 `tail`，返回 trim 后的纯文本行。
fn compact_at(height: u16, len: usize, selected: usize, tail: &[&str]) -> Vec<String> {
    let search = Line::from("  ❯ query");
    let tail: Vec<Line<'static>> = tail.iter().map(|t| Line::from(t.to_string())).collect();
    texts(&compact_page(
        height,
        &search,
        &labelled_window(len, selected),
        &tail,
        20,
    ))
}

#[test]
fn the_compact_page_sheds_a_row_at_a_time_and_never_its_search_line() {
    // 紧凑页若贴底，比终端高时会把搜索行连同光标挤进滚屏；再矮两行，高亮
    // 也会消失。规则改为：搜索行与高亮行必须留下，其余部件逐行让位。
    let rule = "─".repeat(20);
    let rule = rule.as_str();
    let expect = |rows: &[&str]| rows.iter().map(|r| r.to_string()).collect::<Vec<_>>();
    // 和其他页面一样紧贴横线：搜索行贴顶线，提示贴底线。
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
        compact_at(9, 11, 5, &["  hint"]),
        compact,
        "the compact page"
    );
    // 成对的溢出槽位先让：只有仍能容纳三行时，这两个槽位才值得保留。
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
        compact_at(8, 11, 5, &["  hint"]),
        unslotted,
        "the overflow pair costs two rows"
    );
    assert_eq!(compact_at(7, 11, 5, &["  hint"]), unslotted);
    // 接着让顶线——终端已经这么矮，上面不该再有任何东西。
    assert_eq!(
        compact_at(6, 11, 5, &["  hint"]),
        expect(&["  ❯ query", "  row 4", "→ row 5", "  row 6", "  hint", rule])
    );
    // 然后逐行剥掉列表，直到只剩高亮行。
    assert_eq!(
        compact_at(5, 11, 5, &["  hint"]),
        expect(&["  ❯ query", "  row 4", "→ row 5", "  hint", rule])
    );
    assert_eq!(
        compact_at(4, 11, 5, &["  hint"]),
        expect(&["  ❯ query", "→ row 5", "  hint", rule])
    );
    // 最后是底线、提示。
    assert_eq!(
        compact_at(3, 11, 5, &["  hint"]),
        expect(&["  ❯ query", "→ row 5", "  hint"])
    );
    assert_eq!(
        compact_at(2, 11, 5, &["  hint"]),
        expect(&["  ❯ query", "→ row 5"])
    );
    assert_eq!(compact_at(1, 11, 5, &["  hint"]), expect(&["  ❯ query"]));
}

#[test]
fn every_compact_page_fits_keeps_its_search_line_and_holds_one_height() {
    for len in [1_usize, 2, 3, 4, 11] {
        for height in 1_u16..=12 {
            let mut sizes = Vec::new();
            for selected in 0..len {
                let rows = compact_at(height, len, selected, &["  hint"]);
                let at = format!("len {len} height {height} at {selected}");
                assert!(rows.len() <= usize::from(height), "{at}: {rows:#?}");
                assert!(
                    rows.iter().any(|text| text == "  ❯ query"),
                    "{at}: the search line stays: {rows:#?}"
                );
                if height >= 2 {
                    let marked = format!("→ row {selected}");
                    assert!(rows.contains(&marked), "{at}: {rows:#?}");
                }
                if height >= 3 {
                    assert!(
                        rows.iter().any(|text| text == "  hint"),
                        "{at}: the hint stays: {rows:#?}"
                    );
                }
                assert!(
                    rows.windows(2)
                        .all(|pair| !(pair[0].is_empty() && pair[1].is_empty())),
                    "{at}: two blank rows stacked: {rows:#?}"
                );
                let rule = "─".repeat(20);
                assert!(
                    !(rows.first() == Some(&rule) && rows.get(1).is_some_and(String::is_empty)),
                    "{at}: a blank row hugs the top rule: {rows:#?}"
                );
                assert!(
                    !(rows.last() == Some(&rule)
                        && rows.iter().rev().nth(1).is_some_and(String::is_empty)),
                    "{at}: a blank row hugs the bottom rule: {rows:#?}"
                );
                sizes.push(rows.len());
            }
            assert!(
                sizes.windows(2).all(|pair| pair[0] == pair[1]),
                "len {len} height {height}: the height shifts with the selection: {sizes:?}"
            );
        }
    }
}

#[test]
fn a_page_with_no_tail_closes_on_its_list() {
    // `/model` 的占位页列表下方没有内容，所以页面在列表处收尾：若在此留一个
    // 空的 `↓` 槽位，它会贴住底线（`docs/ui/view-flow.md` 的
    // *The frame hugs its content*）。搜索行下方的 `↑` 槽位则是页面本该
    // 保留的空隙。
    let rule = "─".repeat(20);
    let tall = format!("{rule}\n  ❯ query\n\n→ row 0\n  row 1\n{rule}");
    assert_eq!(compact_at(20, 2, 0, &[]), block_lines(&tall));
    let short = format!("  ❯ query\n→ row 0\n  row 1\n{rule}");
    assert_eq!(compact_at(4, 2, 0, &[]), block_lines(&short));
}

#[test]
fn a_placeholder_window_is_whole_until_the_list_would_shrink() {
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

// --- 紧凑页：矮终端也要把选项留在屏上 ---

/// 已就绪的选择器：十二个模型，第一个高亮且为当前激活项。
fn ready_picker() -> ModelPicker {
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

#[test]
fn a_short_terminal_keeps_the_model_choices_on_screen() {
    // 整页——十行列表、计数行、名字行——共 17 行：在 12 行终端上贴底会把
    // 搜索行和高亮模型挤进滚屏。现在计数行与错误行让位，三个模型落在保留
    // 槽位之间；`/model` 没有自己的提示行，页面就把高亮模型的名字行放在
    // 提示的位置，与同族页面保持同一形状。
    let picker = ready_picker();
    assert_eq!(full_page(&picker, 70).len(), 17, "the whole page");
    let rows = page(&picker, 70, 12);
    assert_eq!(rows.len(), 12, "{rows:#?}");
    assert!(is_rule(&rows[0]), "{rows:#?}");
    assert_eq!(rows[1], "  Select model", "the header stays: {rows:#?}");
    assert_eq!(rows[3], "", "{rows:#?}");
    assert_eq!(rows[4], "  ❯", "the search line: {rows:#?}");
    assert_eq!(rows[5], "", "nothing above the first row: {rows:#?}");
    assert!(rows[6].starts_with("  → vendor/model-00"), "{rows:#?}");
    assert!(rows[7].starts_with("    vendor/model-01"), "{rows:#?}");
    assert!(rows[8].starts_with("    vendor/model-02"), "{rows:#?}");
    assert_eq!(rows[9], "  ↓ 9 more below", "{rows:#?}");
    assert!(
        rows[10].contains("Vendor: Model 0"),
        "the name line: {rows:#?}"
    );
    assert!(is_rule(&rows[11]), "{rows:#?}");
    assert!(
        !rows.iter().any(|text| text.contains("(1/12)")),
        "no counter: {rows:#?}"
    );
    // 再矮一行，表头让位：搜索行直接贴住横线。
    let rows = page(&picker, 70, 11);
    assert_eq!(rows.len(), 9, "{rows:#?}");
    assert_eq!(rows[1], "  ❯", "the search line: {rows:#?}");
    assert_eq!(rows[2], "", "nothing above the first row: {rows:#?}");
    assert!(rows[3].starts_with("  → vendor/model-00"), "{rows:#?}");
    assert_eq!(rows[6], "  ↓ 9 more below", "{rows:#?}");
    assert!(rows[7].contains("Vendor: Model 0"), "{rows:#?}");
    assert!(is_rule(&rows[8]), "{rows:#?}");
}

#[test]
fn the_compact_model_window_rides_the_selection_and_holds_still() {
    let mut picker = ready_picker();
    picker.selected = 6;
    let rows = page(&picker, 70, 12);
    assert_eq!(rows[5], "  ↑ 5 more above", "{rows:#?}");
    assert!(rows[7].starts_with("  → vendor/model-06"), "{rows:#?}");
    assert_eq!(rows[9], "  ↓ 4 more below", "{rows:#?}");
    for selected in 0..12 {
        picker.selected = selected;
        assert_eq!(
            page(&picker, 70, 12).len(),
            12,
            "selection {selected} changed the frame height"
        );
    }
}

#[test]
fn the_whole_model_page_returns_once_it_fits() {
    let picker = ready_picker();
    let whole = u16::try_from(full_page(&picker, 70).len()).expect("rows");
    let has_counter = |rows: &[String]| rows.iter().any(|text| text.contains("(1/12)"));
    assert!(
        has_counter(&page(&picker, 70, whole)),
        "whole at its own height"
    );
    assert!(
        !has_counter(&page(&picker, 70, whole - 1)),
        "one row short falls back to compact"
    );
}

#[test]
fn a_placeholder_page_sheds_like_the_list_page() {
    // 加载中、缺密钥、provider 全失败、无匹配：占位行代替列表，页面按同样的
    // 层级让位，并始终把搜索行——用户输入的内容——留在占位行上方。终端够高
    // 时仍是原页：占位行与搜索行隔一个空行，以横线收尾。
    let mut picker = ready_picker();
    picker.query = "zzz".into();
    let rule = "─".repeat(70);
    assert_eq!(
        full_page(&picker, 70),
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
        page(&picker, 70, 7),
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
        page(&picker, 70, 4),
        [
            rule.as_str(),
            "  ❯ zzz",
            "  No matching models",
            rule.as_str()
        ]
        .map(str::to_string)
    );
    assert_eq!(
        page(&picker, 70, 3),
        ["  ❯ zzz", "  No matching models", rule.as_str()].map(str::to_string)
    );
}

#[test]
fn the_cursor_sits_on_the_compact_model_search_line() {
    let mut app = App::new();
    app.open_model_picker("vendor/model-00");
    app.set_models(ready_picker().models);
    // 12 行时紧凑页仍保留表头，11 行时表头已经让位。
    for (rows, search, height) in [(12, MODEL_SEARCH_ROW, 12), (11, SEARCH_ROW, 9)] {
        let measured = model_picker_height(&app, 70, rows).expect("open");
        assert_eq!(measured, height, "the compact page");
        let area = Rect::new(0, 1, 70, measured);
        let (_, y) = cursor_position(area, &app);
        assert_eq!(
            y,
            1 + search,
            "{rows} rows: the caret is on the search line"
        );
        assert!(
            crate::ui::view_flow(&app, 70, rows, 1000).is_none(),
            "nothing flows"
        );
    }
}

#[test]
fn a_tiny_terminal_keeps_the_model_search_line() {
    // `/model` 没有提示行：它的尾部就是高亮模型的名字。
    let picker = ready_picker();
    assert_sheds_to_its_search_line(
        |height| page(&picker, 70, height),
        "",
        "→ vendor/model-00",
        "Vendor: Model 0",
    );
    let mut app = App::new();
    app.open_model_picker("vendor/model-00");
    app.set_models(ready_picker().models);
    for height in 1..=10 {
        let rows = page(
            app.overlays.model_picker.as_ref().expect("open"),
            70,
            height,
        );
        assert_caret_on_search_line(&app, &rows, 70, "");
    }
}

#[test]
fn a_tiny_terminal_keeps_the_model_search_line_over_a_placeholder() {
    // 加载中、出错、无匹配：尾部不存在，占位行代替列表。
    let mut picker = model_picker(three_models(), 0, "x");
    picker.query = "zzzz".into();
    for height in 1..=10_u16 {
        let rows = page(&picker, 70, height);
        assert!(rows.len() <= usize::from(height), "{height}: {rows:#?}");
        assert!(
            rows.iter().any(|text| text == "  ❯ zzzz"),
            "{height}: {rows:#?}"
        );
        if height >= 2 {
            assert!(
                rows.iter().any(|text| text.contains("No matching models")),
                "{height}: {rows:#?}"
            );
        }
    }
}

#[test]
fn a_multi_provider_list_heads_each_provider_and_drops_the_tag() {
    // #25：跨 provider 的列表按加粗的 provider 标题分组；标题之下 `[provider]`
    // 标签已属多余，列宽便让给 id。计数行与 `Model Name:` 行仍只统计模型。
    let picker = model_picker(
        vec![
            model_entry("b/y", "a0_venice", "B Y"),
            model_entry("a/x", "openrouter", "A X"),
            model_entry("c/z", "openrouter", "C Z"),
        ],
        0,
        "b/y",
    );
    let rows = page(&picker, 90, 200);
    assert_eq!(
        &rows[6..11],
        [
            "  a0_venice",
            "  → b/y ✓",
            "  openrouter",
            "    a/x",
            "    c/z",
        ],
        "one heading per provider, no [provider] tag on the rows"
    );
    assert_eq!(rows[11], "    (1/3)", "the counter counts models");
    assert_eq!(
        rows[13], "    Model Name: B Y",
        "the name line follows the highlighted model, not the row"
    );
}

#[test]
fn the_highlight_moves_over_models_not_provider_headings() {
    // `selected` 指向 `matches()`：从第一个 provider 的模型迈一步，会落到
    // 下一个 provider 的首个模型，而不是落到它的标题上。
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
    let rows = page(&picker, 90, 200);
    assert_eq!(rows[6], "  a0_venice", "the heading itself is not selected");
    assert_eq!(
        rows[9],
        "  → a/x",
        "the arrow sits on the first openrouter model: {:?}",
        &rows[6..11]
    );
}

#[test]
fn a_window_that_clips_a_heading_keeps_the_tag_on_its_models() {
    // 矮终端的分组窗口可能从组中间开始：此时标题在屏外，这些行保留
    // `[provider]` 标签，免得 provider 成了谜；下一组标题在窗口内，其下的
    // 行便去掉标签。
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
    let rows = page(&picker, 90, 12);
    assert!(
        rows.iter().any(|text| text == "  → alpha/model-02 [alpha]"),
        "the selected model kept its tag under a clipped heading: {rows:?}"
    );
    assert!(
        !rows.iter().any(|text| text == "  alpha"),
        "the alpha heading is above the window: {rows:?}"
    );
    assert!(
        rows.iter().any(|text| text == "  beta"),
        "the beta heading is in the window: {rows:?}"
    );
}
