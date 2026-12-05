//! 内联 `/settings` 菜单的渲染测试（`docs/state/settings.md`）。

use zeroth_model::input::{KeyCode, KeyEvent, KeyModifiers};

use super::*;
use crate::ui::theme::{
    GAP_ROWS, SETTINGS_HINT, SETTINGS_MENU_MAX_ROWS, STATUS_GAP_ROWS, STATUS_ROWS,
    model_selected_color, settings_value_color, settings_value_off_color,
};
use zeroth_app::settings::{SettingAvailability, SettingKey};
use zeroth_model::permission::PermissionMode;

/// 菜单的固定框架行：上框线、标题、副标题、空行、搜索行、空行（列表之上
/// 共 6 行），随后是计数、空行、说明、空行、提示、下框线（之下共 6 行）——
/// 在此钉死，构建器若增删任何装饰行，高度测试（`settings_view_lines`）会
/// 失败。按 [`WIDE`] 计数，此时测试高亮的每条说明都只占一行。
const SETTINGS_CHROME_ROWS: u16 = 12;

/// 足够宽的终端：高度测试高亮的说明都能在标签下排成一行。
const WIDE: u16 = 90;

/// 整页中 `❯` 搜索行所在的行：上框线 0、标题 1、副标题 2、空行 3、
/// 搜索行 4。
const SETTINGS_SEARCH_ROW: u16 = 4;

/// 第一个设置项所在的行：搜索行之后隔一个空行即列表。
const FIRST_ROW: u16 = SETTINGS_SEARCH_ROW + 2;

/// 菜单实际显示多少个设置行：未超过窗口容量时全部显示——超过
/// [`SETTINGS_MENU_MAX_ROWS`] 后列表改为滚动，选中项居中，而不是无限
/// 变高。
fn shown_rows() -> u16 {
    u16::try_from(SettingKey::ALL.len())
        .unwrap()
        .min(SETTINGS_MENU_MAX_ROWS)
}

/// 菜单已打开、且存在 gate 的 App（普通会话形态）。
fn settings_fixture() -> App {
    let mut subject = App::new();
    subject.set_permission_mode(Some(PermissionMode::Manual));
    subject.open_settings();
    subject
}

/// 按自然高度渲染菜单，与边界层一致——否则列表的 `Min(0)` 会撑开，把它
/// 下方的行挤下去。
fn paint(subject: &App, width: u16) -> Buffer {
    let height = settings_height(subject, width, 200).expect("the menu is open");
    let mut canvas = buffer(width, height);
    render_settings(canvas.area, &mut canvas, subject);
    canvas
}

// --- 页面的形状（docs/state/settings.md、docs/ui/view-flow.md） ---

#[test]
fn the_whole_page_is_titled_and_lists_its_rows_under_the_search_prompt() {
    // 用户给出的样板：标题下压一行说明改动效果的暗色文字，空行、搜索行、
    // 空行，五个设置行的 `→` 位于 `❯` 之下，计数与高亮行的说明挂在标签
    // 下方，再一个空行与提示。
    let subject = settings_fixture();
    let rule = "─".repeat(90);
    let counter = format!("    (1/{})", SettingKey::ALL.len());
    assert_eq!(
        sheet_at(&subject, 90, TALL),
        [
            rule.as_str(),
            "  Settings",
            "  Changes take effect at once and persist across sessions",
            "",
            "  ❯",
            "",
            "  → Hide thinking         false",
            "    Verbose output        false",
            "    Markdown Catppuccin   false",
            "    Show images           true",
            "    Image width           120",
            counter.as_str(),
            "",
            "    Hide the model's chain-of-thought instead of streaming it above the composer",
            "",
            "  Type to search · Enter/Space to change · Esc to cancel",
            rule.as_str(),
        ]
    );
}

#[test]
fn the_title_wears_the_page_title_dress_over_a_dim_subtitle() {
    let subject = settings_fixture();
    let painted = crate::ui::settings_view::settings_view_lines(&subject, 90, TALL);
    assert!(wears_the_title_dress(&painted[1]), "{:?}", painted[1]);
    assert!(
        painted[2]
            .spans
            .iter()
            .filter(|span| !span.content.trim().is_empty())
            .all(|span| span.style.fg == Some(crate::ui::theme::model_meta_color())),
        "{:?}",
        painted[2]
    );
}

#[test]
fn the_window_shows_five_settings_and_the_counter_names_the_rest() {
    let mut subject = settings_fixture();
    let row_labels = row_labels(&subject);
    assert_eq!(SETTINGS_MENU_MAX_ROWS, 5);
    assert_eq!(
        setting_entries(&sheet_at(&subject, 90, TALL), &row_labels),
        5
    );
    // 列表深处，窗口随选中项滚动并以其为中心。
    highlight_row(&mut subject, 8); // Permission mode
    let rendered = sheet_at(&subject, 90, TALL);
    let rows: Vec<&String> = rendered
        .iter()
        .filter(|t| value_column(t, &row_labels).is_some())
        .collect();
    assert_eq!(rows.len(), 5, "{rendered:#?}");
    assert!(rows[2].starts_with("  → Permission mode"), "{rendered:#?}");
    assert!(
        rendered
            .iter()
            .any(|t| *t == format!("    (9/{})", SettingKey::ALL.len())),
        "{rendered:#?}"
    );
}

#[test]
fn the_menu_is_framed_like_the_model_picker_with_a_hint_row() {
    let subject = settings_fixture();
    let canvas = paint(&subject, 78);
    let last = canvas.area.height - 1;
    assert!(row(&canvas, 0, 78).starts_with('─'), "top rule");
    assert_eq!(
        row(&canvas, 1, 78).trim_end(),
        "  Settings",
        "the title hugs the rule"
    );
    assert!(
        row(&canvas, SETTINGS_SEARCH_ROW, 78).contains('❯'),
        "the search line under the header"
    );
    assert!(row(&canvas, last, 78).starts_with('─'), "bottom rule");
    assert!(
        row(&canvas, last - 1, 78).contains(SETTINGS_HINT),
        "the key hint sits straight over the bottom rule: {:?}",
        row(&canvas, last - 1, 78)
    );
}

#[test]
fn the_height_is_the_chrome_plus_the_listed_rows() {
    let mut subject = settings_fixture();
    assert_eq!(
        settings_height(&subject, WIDE, 200),
        Some(SETTINGS_CHROME_ROWS + shown_rows())
    );
    // 缩小搜索范围会收缩列表，区域也随之变矮。
    for c in "retry".chars() {
        subject.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
    }
    assert_eq!(
        settings_height(&subject, WIDE, 200),
        Some(SETTINGS_CHROME_ROWS + 1)
    );
    // ……并且夹到终端高度。
    assert_eq!(settings_height(&subject, WIDE, 5), Some(5));
    // 关闭时菜单根本没有高度（调用方回落到输入区的高度）。
    subject.close_settings();
    assert_eq!(settings_height(&subject, WIDE, 200), None);
}

#[test]
fn the_menu_reserves_the_running_turn_strip_above_it() {
    // `/settings` 像 `/model`、`/login` 一样可在回合中途打开，且只替换
    // 输入区：流式条（这里是一个运行中工具的活单元格压在 spinner 状态行
    // 上）仍保留在菜单外框之上——与 ↓ 管理条同一规则
    // （docs/tools/background.md、docs/state/settings.md）。
    let mut subject = settings_fixture();
    subject.begin_stream();
    subject.start_tool("Bash", "cargo test", None);
    let sample = preview_rows(&subject, WIDE);
    assert!(sample > 0, "the running tool previews mid-turn");
    let strip = sample + GAP_ROWS + STATUS_ROWS + STATUS_GAP_ROWS;
    assert_eq!(
        settings_height(&subject, WIDE, 200),
        Some(strip + SETTINGS_CHROME_ROWS + shown_rows())
    );
    // 回到空闲后菜单独处——旧的几何。
    subject.end_tool("ok", true);
    subject.finish_stream();
    subject.end_turn(1);
    assert_eq!(
        settings_height(&subject, WIDE, 200),
        Some(SETTINGS_CHROME_ROWS + shown_rows())
    );
}

#[test]
fn every_row_shows_its_label_and_value_and_the_first_is_marked() {
    let subject = settings_fixture();
    let canvas = paint(&subject, 78);
    // 列表起于搜索行及其空行之下，`→` 位于 `❯` 之下。
    let first = row(&canvas, FIRST_ROW, 78);
    assert!(first.starts_with("  → Hide thinking"), "{first:?}");
    assert!(first.contains("false"), "{first:?}");
    let second = row(&canvas, FIRST_ROW + 1, 78);
    assert!(second.starts_with("    Verbose output"), "{second:?}");
    assert!(second.contains("false"), "{second:?}");
    let third = row(&canvas, FIRST_ROW + 2, 78);
    assert!(third.starts_with("    Markdown Catppuccin"), "{third:?}");
    assert!(third.contains("false"), "{third:?}");
    let fourth = row(&canvas, FIRST_ROW + 3, 78);
    assert!(fourth.starts_with("    Show images"), "{fourth:?}");
    assert!(fourth.contains("true"), "{fourth:?}");
    // 选中行的标记采用选择器家族统一的青色强调。
    assert_eq!(canvas[(2, FIRST_ROW)].fg, model_selected_color());
}

#[test]
fn the_values_line_up_in_a_column() {
    // 宽度取最宽的可见标签，整列因此像一块整体，而不是逐行跟着标签长度
    // 跳动。
    let subject = settings_fixture();
    let canvas = paint(&subject, 78);
    // 按显示列而非字节偏移——选中行的 `→` 占 3 字节。
    let value_column = |y: u16, needle: char| {
        row(&canvas, y, 78)
            .chars()
            .position(|c| c == needle)
            .expect("the row has a value")
    };
    assert_eq!(
        value_column(FIRST_ROW, 'f'),
        value_column(FIRST_ROW + 3, 't'),
        "the value column is shared"
    );
    assert_eq!(
        value_column(FIRST_ROW, 'f'),
        // 缩进 2 + 标记 2 + 最宽标签（"Markdown Catppuccin" 19 列）+
        // 间隔 3。
        2 + 2 + 19 + 3,
        "sized off the widest listed label"
    );
}

#[test]
fn an_off_value_is_dimmed_and_an_on_value_is_not() {
    // 扫一眼这一列就能看出谁真的在起作用。
    let subject = settings_fixture();
    let canvas = paint(&subject, 78);
    let line = row(&canvas, FIRST_ROW, 78);
    let at = u16::try_from(line.find("false").unwrap()).unwrap();
    assert_eq!(
        canvas[(at, FIRST_ROW)].fg,
        settings_value_off_color(),
        "false is dim"
    );
    let line = row(&canvas, FIRST_ROW + 3, 78);
    let at = u16::try_from(line.find("true").unwrap()).unwrap();
    assert_eq!(
        canvas[(at, FIRST_ROW + 3)].fg,
        settings_value_color(),
        "a live value is not"
    );
}

#[test]
fn the_counter_and_description_track_the_selection() {
    let mut subject = settings_fixture();
    subject.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    let canvas = paint(&subject, WIDE);
    let rows = shown_rows();
    let total = SettingKey::ALL.len();
    // 计数行 = 列表起点 + 实际绘制的行数，挂在标签下方；它显示的是整张
    // 列表的数量，而不是窗口内的数量。
    let counter = row(&canvas, FIRST_ROW + rows, WIDE);
    assert!(
        counter.starts_with(&format!("    (2/{total})")),
        "{counter:?}"
    );
    // 说明行 = 计数 + 空行 + 1，同样在标签下方。
    let description = row(&canvas, FIRST_ROW + rows + 2, WIDE);
    assert!(description.starts_with("    A cell per"), "{description:?}");
    assert!(
        description.contains(SettingKey::Verbose.description()),
        "{description:?}"
    );
}

#[test]
fn the_search_query_shows_after_the_prompt() {
    let mut subject = settings_fixture();
    for c in "temp".chars() {
        subject.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
    }
    let canvas = paint(&subject, 78);
    let search = row(&canvas, SETTINGS_SEARCH_ROW, 78);
    assert!(search.contains("❯ temp"), "{search:?}");
    assert_eq!(canvas[(2, SETTINGS_SEARCH_ROW)].fg, model_selected_color());
    // ……列表也收窄到唯一匹配项。
    assert!(
        row(&canvas, FIRST_ROW, 78).contains("Temperature"),
        "{:?}",
        row(&canvas, FIRST_ROW, 78)
    );
}

#[test]
fn a_search_matching_nothing_shows_a_placeholder_and_a_blank_counter() {
    let mut subject = settings_fixture();
    for c in "zzz".chars() {
        subject.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
    }
    let canvas = paint(&subject, 78);
    assert!(row(&canvas, FIRST_ROW, 78).contains("No matching settings"));
    assert!(
        row(&canvas, FIRST_ROW + 1, 78).trim().is_empty(),
        "no counter to show"
    );
    // 外框完好——提示与框线仍在原位。
    let last = canvas.area.height - 1;
    assert!(row(&canvas, last, 78).starts_with('─'));
    assert!(row(&canvas, last - 1, 78).contains(SETTINGS_HINT));
}

#[test]
fn an_unavailable_row_is_labelled_and_dimmed() {
    let mut subject = settings_fixture();
    subject.set_setting_availability(SettingAvailability {
        checkpoints: false,
        hooks: true,
        skills: true,
        images: true,
        update_check: true,
    });
    let at = row_labels(&subject)
        .iter()
        .position(|label| *label == "Checkpoints")
        .expect("the row");
    highlight_row(&mut subject, at);
    let checkpoints = sheet_at(&subject, 78, TALL)
        .into_iter()
        .find(|line| line.contains("Checkpoints"))
        .expect("the row is listed");
    assert!(
        checkpoints.contains("false (unavailable)"),
        "{checkpoints:?}"
    );
}

#[test]
fn a_long_list_keeps_the_selection_centered() {
    // 窗口沿用 `/model` 选择器的 `centered_window`，深处选中项两侧都有
    // 可见行，而不是被钉在边缘。本列表恰好达到上限，因此 End 会把末行
    // 带进视野。
    let mut subject = settings_fixture();
    subject.on_key(KeyEvent::new(KeyCode::End, KeyModifiers::NONE));
    let canvas = paint(&subject, 78);
    let visible: Vec<String> = (0..settings_height(&subject, 78, 200).unwrap())
        .map(|y| row(&canvas, y, 78))
        .collect();
    let last = SettingKey::ALL.last().unwrap().label();
    assert!(
        visible
            .iter()
            .any(|l| l.starts_with(&format!("  → {last}"))),
        "the last row ({last}) is visible and marked: {visible:?}"
    );
}

#[test]
fn the_cursor_sits_at_the_end_of_the_search_query() {
    let mut subject = settings_fixture();
    for c in "tools".chars() {
        subject.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
    }
    let height = settings_height(&subject, 78, 200).unwrap();
    let viewport = Rect::new(0, 3, 78, height);
    let (x, y) = cursor_position(viewport, &subject);
    assert_eq!(y, 3 + SETTINGS_SEARCH_ROW, "on the search row");
    // 缩进 2 + `❯ ` 2 + 五字符查询。
    assert_eq!(x, 2 + 2 + 5);
}

#[test]
fn a_narrow_terminal_truncates_rather_than_overflowing() {
    let subject = settings_fixture();
    let canvas = paint(&subject, 24);
    for y in 0..canvas.area.height {
        assert_eq!(
            row(&canvas, y, 24).chars().count(),
            24,
            "row {y} is exactly the width"
        );
    }
}

#[test]
fn a_squeezed_settings_menu_paints_the_page_built_for_its_height() {
    // 比紧凑页还矮的终端不再把页面贴底——那会把搜索行乃至高亮行挤进
    // 滚动区——而是换一档更矮、能整页放下的形态：区域恰好容纳按该高度
    // 构建的页面，每行都画出来，搜索行留在屏上。每档只比上一档矮一行，
    // 但溢出槽所在处一次省两行。
    let subject = settings_fixture();
    let width = 78u16;
    for height in 1..=9u16 {
        let sheet = sheet_at(&subject, width, height);
        let short_by = if height == 8 { 1 } else { 0 };
        assert_eq!(
            sheet.len(),
            usize::from(height - short_by),
            "{height}: {sheet:#?}"
        );
        let region = settings_height(&subject, width, height).expect("open");
        assert_eq!(
            usize::from(region),
            sheet.len(),
            "{height}: the region is the page"
        );
        let mut canvas = buffer(width, region);
        render_settings(canvas.area, &mut canvas, &subject);
        let painted: Vec<String> = (0..region)
            .map(|y| row(&canvas, y, width).trim_end().to_string())
            .collect();
        assert_eq!(painted, sheet, "{height}: the page, unskipped");
        assert!(painted.iter().any(|r| r == "  ❯"), "{height}: {painted:#?}");
    }
}

// --- 无匹配页收起空槽（docs/state/settings.md） ---

#[test]
fn an_unmatched_search_collapses_to_placeholder_and_hint() {
    // 无匹配意味着没有计数也没有说明，这些槽位于是收成一个空行，而不是
    // 一整片空行（`/model` 选择器的占位规则）。整页为：框线、页头、空行、
    // 搜索、空行、占位、空行、提示、框线。
    let mut subject = App::new();
    subject.open_settings();
    subject.menus.settings_picker.as_mut().expect("open").query = "zzz".to_string();
    let rendered: Vec<String> = crate::ui::settings_view::settings_view_lines(&subject, 78, TALL)
        .iter()
        .map(|l| plain(l).trim_end().to_string())
        .collect();
    let is_frame_line = |t: &str| !t.is_empty() && t.chars().all(|c| c == '─');
    assert_eq!(
        rendered.len(),
        10,
        "the collapsed page is 10 rows: {rendered:?}"
    );
    assert!(is_frame_line(&rendered[0]), "{rendered:?}");
    assert_eq!(rendered[1], "  Settings", "{rendered:?}");
    assert_eq!(rendered[3], "", "{rendered:?}");
    assert!(rendered[4].contains('❯'), "{rendered:?}");
    assert_eq!(rendered[5], "", "{rendered:?}");
    assert!(rendered[6].contains("No matching settings"), "{rendered:?}");
    assert_eq!(
        rendered[7], "",
        "one gap under the placeholder: {rendered:?}"
    );
    assert!(rendered[8].contains("Type to search"), "{rendered:?}");
    assert!(is_frame_line(&rendered[9]), "{rendered:?}");
}

#[test]
fn every_settings_page_hugs_its_frame() {
    // 搜索行紧贴上框线，按键提示紧贴下框线——真实选中、收窄的搜索与无
    // 匹配的搜索三者一致。
    let mut subject = settings_fixture();
    for query in ["", "tool", "zzz"] {
        subject.menus.settings_picker.as_mut().expect("open").query = query.to_string();
        assert_frame_hugs_content(
            &format!("the menu searching {query:?}"),
            &crate::ui::settings_view::settings_view_lines(&subject, 78, TALL),
        );
    }
}

#[test]
fn no_settings_page_ever_stacks_two_blank_rows() {
    let mut subject = App::new();
    subject.open_settings();
    for query in ["", "tool", "zzz"] {
        subject.menus.settings_picker.as_mut().expect("open").query = query.to_string();
        let rendered: Vec<String> =
            crate::ui::settings_view::settings_view_lines(&subject, 78, TALL)
                .iter()
                .map(|l| plain(l).trim_end().to_string())
                .collect();
        for pair in rendered.windows(2) {
            assert!(
                !(pair[0].is_empty() && pair[1].is_empty()),
                "query {query:?} stacked two blank rows: {rendered:?}"
            );
        }
    }
}

#[test]
fn the_highlighted_description_wraps_instead_of_clipping() {
    // 说明是这一行存在的理由（输入即搜甚至会匹配它）——窄屏上它整段折到
    // 计数行下方；页高就是实际构建的行数，多出的行因此安全。
    let subject = settings_fixture();
    let painted = crate::ui::settings_view::settings_view_lines(&subject, 34, TALL);
    for line in &painted {
        assert!(
            crate::ui::wrap::cols(plain(line).trim_end()) <= 34,
            "no row leaks past the width: {:?}",
            plain(line)
        );
    }
    // 首行的说明完整保留（跨行按词拼接）。
    let desc = subject.setting_rows()[0].description;
    let all = painted
        .iter()
        .map(plain)
        .collect::<Vec<_>>()
        .join(" ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let tail = desc.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(all.contains(&tail), "nothing clipped: {all:?}");
}

#[test]
fn a_cut_value_ends_with_an_ellipsis() {
    // 把 "false (unavailable)" 裁成 "false" 会把不可用的开关谎报成真正的
    // false——被裁的值必须显示自己已被裁。
    use crate::ui::theme::SETTINGS_VALUE_GAP;
    use zeroth_app::app::SettingRow;
    use zeroth_app::settings::SettingKey;
    let row = SettingRow {
        key: SettingKey::Checkpoints,
        label: "Checkpoints",
        value: "false (unavailable)".into(),
        description: "d",
        available: false,
    };
    // 标记 2 + 标签 11 + 间隔后，值空间放不下尾部。
    let width = (2 + 11 + SETTINGS_VALUE_GAP + 8) as u16;
    let line = crate::ui::settings_view::settings_row(&row, false, 11, width);
    let flat_text = plain(&line);
    assert!(flat_text.trim_end().ends_with('…'), "{flat_text:?}");
}

#[test]
fn a_never_ask_timeout_is_dimmed_like_any_off_value() {
    // `never` 是 Ask 超时的关闭态（docs/tools/ask.md）：不计时。
    let mut subject = settings_fixture();
    subject.settings_mut().ask_timeout_secs = 0;
    for c in "timeout".chars() {
        subject.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
    }
    let canvas = paint(&subject, 78);
    let line = row(&canvas, FIRST_ROW, 78);
    assert!(line.contains("Ask timeout"), "{line:?}");
    let at = u16::try_from(line.find("never").expect("the value")).unwrap();
    assert_eq!(
        canvas[(at, FIRST_ROW)].fg,
        settings_value_off_color(),
        "never is dim"
    );
}

// --- 紧凑页：矮终端也要把选项留在屏上 ---

/// 足够容纳整页的终端高度。
const TALL: u16 = 200;

/// 菜单在 `height` 行终端上的页面，转成去掉尾空白的纯文本行。
fn sheet_at(subject: &App, width: u16, height: u16) -> Vec<String> {
    crate::ui::settings_view::settings_view_lines(subject, width, height)
        .iter()
        .map(|l| plain(l).trim_end().to_string())
        .collect()
}

/// 高亮过滤后列表的第 `i` 行。
fn highlight_row(subject: &mut App, i: usize) {
    subject
        .menus
        .settings_picker
        .as_mut()
        .expect("open")
        .selected = i;
}

/// 设置的标签，按列表顺序。
fn row_labels(subject: &App) -> Vec<&'static str> {
    subject.setting_rows().iter().map(|row| row.label).collect()
}

/// 设置行上值的起始列；不是设置行时返回 `None`。
fn value_column(flat_text: &str, row_labels: &[&str]) -> Option<usize> {
    let body = flat_text.get(flat_text.find(|c: char| c != ' ' && c != '→')?..)?;
    let label = row_labels.iter().find(|label| body.starts_with(**label))?;
    let after = &body[label.len()..];
    let value = after.trim_start();
    if value.is_empty() || after.len() == value.len() {
        return None;
    }
    Some(crate::ui::wrap::cols(flat_text) - crate::ui::wrap::cols(value))
}

fn setting_entries(rendered: &[String], row_labels: &[&str]) -> usize {
    rendered
        .iter()
        .filter(|t| value_column(t, row_labels).is_some())
        .count()
}

fn is_frame_line(flat_text: &str) -> bool {
    !flat_text.is_empty() && flat_text.chars().all(|c| c == '─')
}

#[test]
fn a_short_terminal_keeps_the_setting_choices_on_screen() {
    // 整页共 18 行（78 列下首条说明在标签下方折行）。若在 12 行终端上
    // 贴底，搜索行与高亮行会流进滚动区——回车将要改的那行反而看不见。
    // 于是让说明与计数先让位，搜索行与提示之间仍留三行列表。
    let subject = settings_fixture();
    let row_labels = row_labels(&subject);
    assert_eq!(sheet_at(&subject, 78, TALL).len(), 18, "the whole page");
    let rendered = sheet_at(&subject, 78, 12);
    assert!(rendered.len() <= 12, "fits: {rendered:#?}");
    assert!(
        rendered.iter().any(|t| t == "  ❯"),
        "the search line: {rendered:#?}"
    );
    assert!(
        rendered.iter().any(|t| t.starts_with("  → Hide thinking")),
        "the highlighted setting: {rendered:#?}"
    );
    assert_eq!(
        setting_entries(&rendered, &row_labels),
        3,
        "three rows: {rendered:#?}"
    );
    assert!(
        rendered
            .iter()
            .any(|t| *t == format!("  ↓ {} more below", SettingKey::ALL.len() - 3)),
        "the rest named under them: {rendered:#?}"
    );
    assert!(
        rendered.iter().any(|t| t.contains(SETTINGS_HINT)),
        "{rendered:#?}"
    );
    assert!(
        !rendered
            .iter()
            .any(|t| t.contains(&format!("(1/{})", SettingKey::ALL.len()))),
        "no counter: {rendered:#?}"
    );
    assert!(
        !rendered.iter().any(|t| t.contains("chain-of-thought")),
        "no description: {rendered:#?}"
    );
}

#[test]
fn the_compact_settings_page_is_the_familys_short_page() {
    // 框线、页头及其空行、搜索行（其下紧接 `↑` 槽）、三行、`↓` 槽（紧接
    // 提示之上）、框线——与 /theme、/skills 紧凑页逐行一致，两条框线都不
    // 被空行贴住。
    let rendered = sheet_at(&settings_fixture(), 78, 12);
    assert_eq!(rendered.len(), 12, "{rendered:#?}");
    assert!(is_frame_line(&rendered[0]), "{rendered:#?}");
    assert_eq!(rendered[1], "  Settings", "the header stays: {rendered:#?}");
    assert_eq!(rendered[3], "", "{rendered:#?}");
    assert_eq!(rendered[4], "  ❯", "{rendered:#?}");
    assert_eq!(
        rendered[5], "",
        "nothing above the first row: {rendered:#?}"
    );
    assert!(
        rendered[6].starts_with("  → Hide thinking"),
        "{rendered:#?}"
    );
    assert!(
        rendered[7].starts_with("    Verbose output"),
        "{rendered:#?}"
    );
    assert!(
        rendered[8].starts_with("    Markdown Catppuccin"),
        "{rendered:#?}"
    );
    assert_eq!(
        rendered[9],
        format!("  ↓ {} more below", SettingKey::ALL.len() - 3),
        "{rendered:#?}"
    );
    assert_eq!(rendered[10], format!("  {SETTINGS_HINT}"), "{rendered:#?}");
    assert!(is_frame_line(&rendered[11]), "{rendered:#?}");
    // 再矮一行，页头也让位：搜索行紧贴框线。
    let rendered = sheet_at(&settings_fixture(), 78, 11);
    assert_eq!(rendered.len(), 9, "{rendered:#?}");
    assert_eq!(rendered[1], "  ❯", "{rendered:#?}");
    assert!(
        rendered[3].starts_with("  → Hide thinking"),
        "{rendered:#?}"
    );
    assert_eq!(rendered[7], format!("  {SETTINGS_HINT}"), "{rendered:#?}");
}

#[test]
fn the_compact_settings_window_keeps_the_selection_in_its_middle() {
    let mut subject = settings_fixture();
    highlight_row(&mut subject, 8); // Permission mode
    let rendered = sheet_at(&subject, 78, 12);
    assert_eq!(rendered[5], "  ↑ 7 more above", "{rendered:#?}");
    assert!(rendered[6].starts_with("    Tools"), "{rendered:#?}");
    assert!(
        rendered[7].starts_with("  → Permission mode"),
        "{rendered:#?}"
    );
    assert!(rendered[8].starts_with("    Checkpoints"), "{rendered:#?}");
    assert_eq!(
        rendered[9],
        format!("  ↓ {} more below", SettingKey::ALL.len() - 10),
        "{rendered:#?}"
    );
}

#[test]
fn the_compact_settings_page_holds_still_across_selections() {
    // ↑/↓ 走窗口时外框与值列都不移动：值列按整张列表的每一行定宽，
    // 而不是只看当前三行。
    let mut subject = settings_fixture();
    let row_labels = row_labels(&subject);
    let h0 = sheet_at(&subject, 78, 12).len();
    let col0 = sheet_at(&subject, 78, 12)
        .iter()
        .find_map(|t| value_column(t, &row_labels))
        .expect("a setting row");
    for i in 0..row_labels.len() {
        highlight_row(&mut subject, i);
        let rendered = sheet_at(&subject, 78, 12);
        assert_eq!(rendered.len(), h0, "selection {i} moved the frame");
        for flat_text in &rendered {
            if let Some(col) = value_column(flat_text, &row_labels) {
                assert_eq!(col, col0, "selection {i} moved the values: {rendered:#?}");
            }
        }
    }
}

#[test]
fn a_long_settings_description_is_cut_to_one_row_before_the_list_shrinks() {
    // 90 列下 `Ask timeout` 的说明折成两行，其整页比首个设置高一行。
    // 终端恰好矮一行时，页面保留完整列表、把说明裁成一行——页高在各选中
    // 项下一致，因此 ↑/↓ 经过它时不会来回切换紧凑页。
    let mut subject = settings_fixture();
    let row_labels = row_labels(&subject);
    let at = row_labels
        .iter()
        .position(|l| *l == "Ask timeout")
        .expect("row");
    highlight_row(&mut subject, at);
    assert_eq!(
        sheet_at(&subject, WIDE, TALL).len(),
        18,
        "wrapped to two rows"
    );
    let rendered = sheet_at(&subject, WIDE, 17);
    assert_eq!(rendered.len(), 17, "{rendered:#?}");
    assert_eq!(
        setting_entries(&rendered, &row_labels),
        5,
        "the whole window: {rendered:#?}"
    );
    let description = rendered
        .iter()
        .find(|t| t.contains("How long a question waits"))
        .expect("the description");
    assert!(
        description.ends_with('…'),
        "cut to one row: {description:?}"
    );
    // 首个设置的一行说明能完整放进该终端。
    highlight_row(&mut subject, 0);
    assert_eq!(sheet_at(&subject, WIDE, 17), sheet_at(&subject, WIDE, TALL));
}

#[test]
fn the_whole_settings_page_returns_once_it_fits() {
    // 在首条说明本就一行的宽度下，把它裁成一行毫无节省，所以矮一行就
    // 切换到紧凑页。
    let subject = settings_fixture();
    let whole = u16::try_from(sheet_at(&subject, WIDE, TALL).len()).expect("rows");
    let counter = format!("(1/{})", SettingKey::ALL.len());
    let has_counter = |rendered: &[String]| rendered.iter().any(|t| t.contains(&counter));
    assert!(
        has_counter(&sheet_at(&subject, WIDE, whole)),
        "whole at its own height"
    );
    assert!(
        !has_counter(&sheet_at(&subject, WIDE, whole - 1)),
        "compact a row short"
    );
}

#[test]
fn a_compact_settings_page_fits_and_never_overflows_or_stacks_blanks() {
    let mut subject = settings_fixture();
    for width in [24u16, 40, 78] {
        for query in ["", "image", "tools", "zzz"] {
            subject.menus.settings_picker.as_mut().expect("open").query = query.to_string();
            let len = subject.setting_rows().len().max(1);
            for i in 0..len {
                highlight_row(&mut subject, i);
                for height in [11u16, 12, 16] {
                    let rendered = sheet_at(&subject, width, height);
                    let context = format!("width {width} height {height} query {query:?} row {i}");
                    assert!(
                        rendered.len() <= usize::from(height),
                        "{context}: {rendered:#?}"
                    );
                    for flat_text in &rendered {
                        assert!(
                            crate::ui::wrap::cols(flat_text) <= usize::from(width),
                            "{context}: {flat_text:?} overflows"
                        );
                    }
                    for pair in rendered.windows(2) {
                        assert!(
                            !(pair[0].is_empty() && pair[1].is_empty()),
                            "{context} stacked two blank rows: {rendered:#?}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn the_cursor_sits_on_the_compact_settings_search_line() {
    let mut subject = settings_fixture();
    for c in "o".chars() {
        subject.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
    }
    // 12 行时紧凑页保留页头，搜索行在其下；11 行时页头已让位，搜索行
    // 紧贴框线。
    for (rows, search) in [(12, SETTINGS_SEARCH_ROW), (11, SEARCH_ROW)] {
        let height = settings_height(&subject, 78, rows).expect("open");
        assert_eq!(height, if rows == 12 { 12 } else { 9 }, "the compact page");
        let viewport = Rect::new(0, 1, 78, height);
        let (x, y) = cursor_position(viewport, &subject);
        assert_eq!(y, 1 + search, "{rows} rows: on the search line");
        // 缩进 2 + `❯ ` 2 + 单字符查询。
        assert_eq!(x, 2 + 2 + 1);
    }
}

#[test]
fn the_settings_menu_never_flows() {
    let subject = settings_fixture();
    for height in (1..=12).chain([TALL]) {
        assert!(
            crate::ui::view_flow(&subject, 78, height, 1000).is_none(),
            "{height} rows: a rung fits"
        );
    }
}

#[test]
fn the_settings_menu_renders_the_page_its_height_reserves() {
    let subject = settings_fixture();
    let height = settings_height(&subject, 78, 12).expect("open");
    let mut canvas = buffer(78, height);
    render_settings(canvas.area, &mut canvas, &subject);
    let rows: Vec<String> = (0..height).map(|y| row(&canvas, y, 78)).collect();
    assert!(
        is_frame_line(rows.last().expect("rows").trim()),
        "{rows:#?}"
    );
    assert!(rows.iter().any(|r| r.trim() == "❯"), "{rows:#?}");
    assert!(
        rows.iter().any(|r| r.starts_with("  → Hide thinking")),
        "{rows:#?}"
    );
    assert!(rows.iter().any(|r| r.contains(SETTINGS_HINT)), "{rows:#?}");
}

// --- 比紧凑页更矮的终端仍保留搜索行 ---

#[test]
fn a_tiny_terminal_keeps_the_settings_search_line() {
    let subject = settings_fixture();
    assert_sheds_to_its_search_line(
        |height| sheet_at(&subject, 78, height),
        "",
        "→ Hide thinking",
        "Enter/Space to change",
    );
    for height in 1..=10 {
        assert_caret_on_search_line(&subject, &sheet_at(&subject, 78, height), 78, "");
    }
}

#[test]
fn a_tiny_terminal_keeps_what_was_typed_over_no_settings_match() {
    let mut subject = settings_fixture();
    for c in "zzz".chars() {
        subject.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
    }
    assert_sheds_to_its_search_line(
        |height| sheet_at(&subject, 78, height),
        "zzz",
        "No matching settings",
        "Enter/Space to change",
    );
    for height in 1..=10 {
        assert_caret_on_search_line(&subject, &sheet_at(&subject, 78, height), 78, "zzz");
    }
}
