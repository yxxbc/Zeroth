//! 只读的 `/donate` 页面（`docs/ui/donate.md`）。

use super::*;
use crate::ui::donate_view::{donate_menu_rows, donate_view_lines};
use crate::ui::theme::{
    border_color, donate_address_color, donate_caution_color, error_color, model_meta_color,
    model_selected_color,
};
use zeroth_app::app::{DONATION_ADDRESSES, SUPPORT_LINKS};

/// 带会话信息、且已打开页面（最常见形态）的 app。
fn page_app() -> App {
    let mut state = with_session();
    state.open_donate_picker();
    state
}

/// 高亮落在第 `selected` 行的页面。
fn page_with_highlight(selected: usize) -> App {
    let mut state = page_app();
    state.menus.donate_picker.as_mut().expect("open").selected = selected;
    state
}

/// 足以完整容纳整页的终端高度。
const TALL: u16 = 200;

/// 页面每行的纯文本。
fn rows_of_page(app: &App, width: u16) -> Vec<String> {
    donate_view_lines(app, width, TALL)
        .iter()
        .map(plain)
        .collect()
}

/// 是否是一整行横线。
fn horizontal_rule(row: &str) -> bool {
    let row = row.trim();
    !row.is_empty() && row.chars().all(|c| c == '─')
}

/// 原样承载 `address` 的那一行的下标。
fn find_address_row(rows: &[String], address: &str) -> usize {
    rows.iter()
        .position(|row| row.contains(address))
        .unwrap_or_else(|| panic!("{address} is on the page: {rows:?}"))
}

#[test]
fn a_closed_page_builds_nothing() {
    assert!(donate_view_lines(&with_session(), 80, TALL).is_empty());
    assert_eq!(donate_picker_height(&with_session(), 80, 200), None);
}

#[test]
fn support_links_lead_the_addresses_as_clickable_rows() {
    // 链下渠道排在前面：没有钱包的读者先找到自己的方式；每个展示出来的
    // 地址都带下划线并挂着自己的目标（`docs/ui/links.md`），点击即可打开
    // 网页或邮件。
    let lines = donate_view_lines(&page_app(), 100, TALL);
    let rows: Vec<String> = lines.iter().map(plain).collect();
    let first_address = rows
        .iter()
        .position(|row| row.contains("1. XKO"))
        .expect("the first address row");
    for link in SUPPORT_LINKS {
        let row = rows
            .iter()
            .position(|entry| entry.contains(link.shown))
            .unwrap_or_else(|| panic!("{} is on the page: {rows:?}", link.name));
        assert!(row < first_address, "{} leads the addresses", link.name);
        assert!(
            rows[row].contains(link.name),
            "{}'s row names it: {:?}",
            link.name,
            rows[row]
        );
    }
    let targets = link_urls(&lines);
    for link in SUPPORT_LINKS {
        assert!(
            targets.iter().any(|target| target == link.url),
            "{}'s row carries {} as its target: {targets:?}",
            link.name,
            link.url
        );
    }
}

#[test]
fn the_link_block_yields_before_any_address_box_does() {
    // 矮终端最先舍弃的就是这一块：Enter 复制的地址和约束它的告诫，比一个
    // 在 README 里也能找到的链接更重要。丢掉链接只损失行数，不损失任何
    // 地址框。
    let app = page_app();
    let whole = page_at(&app, 80, TALL);
    assert!(
        whole.iter().any(|row| row.contains(SUPPORT_LINKS[0].shown)),
        "the whole page carries the links: {whole:#?}"
    );
    let narrowed = page_at(&app, 80, one_row_less(&whole));
    assert!(
        !narrowed
            .iter()
            .any(|row| row.contains(SUPPORT_LINKS[0].shown)),
        "the links yielded: {narrowed:#?}"
    );
    assert_eq!(
        box_count(&narrowed),
        DONATION_ADDRESSES.len(),
        "no address box was spent on the links: {narrowed:#?}"
    );
}

#[test]
fn a_narrow_terminal_wraps_a_support_link_instead_of_cutting_it() {
    // 终端打不开链接时，读者只能照着展示出来的地址抄写：因此要换行，
    // 让每个字符都能读回来。
    let width = 40u16;
    let rows = rows_of_page(&page_app(), width);
    let link = &SUPPORT_LINKS[1];
    let start = rows
        .iter()
        .position(|row| row.contains(link.name))
        .unwrap_or_else(|| panic!("{} is on the page: {rows:?}", link.name));
    let segment: Vec<&str> = rows
        .iter()
        .skip(start)
        .take_while(|row| !row.trim().is_empty())
        .map(|row| row.trim())
        .collect();
    assert!(
        segment.join("").contains(link.shown),
        "the wrapped rows read back as the whole address: {segment:?}"
    );
}

#[test]
fn the_frame_holds_title_blurb_rows_boxes_caution_and_hint() {
    let rows = rows_of_page(&page_app(), 80);
    assert!(
        horizontal_rule(rows.first().expect("a top rule")),
        "top rule"
    );
    assert!(
        horizontal_rule(rows.last().expect("a bottom rule")),
        "bottom rule"
    );
    for expected in [
        "♥ Support Zeroth",
        "Free and open source",
        "❯ 1. XKO  X Layer",
        "Network: X Layer",
        "Send each coin only over a network listed under its address",
        "cannot be recovered",
        "↑↓ navigate  enter/c copy address  esc close",
    ] {
        assert!(
            rows.iter().any(|row| row.contains(expected)),
            "{expected:?} is on the page: {rows:?}"
        );
    }
    for entry in DONATION_ADDRESSES {
        assert!(
            rows.iter().any(|row| row.contains(entry.address)),
            "{} address verbatim: {rows:?}",
            entry.ticker
        );
    }
}

#[test]
fn each_row_names_ticker_and_coin_and_stops_there() {
    // 标签形如 `{n}. {TICKER}  {coin}`，到此为止：网络信息放在框下方的
    // 说明里，而不是行上。所以无论地址支持多少条链，这一行始终只有一眼
    // 宽。这里比较整行 trim 后的内容而非子串，因此任何追加在币名之后的
    // 从句都会让测试失败。
    let rows = rows_of_page(&page_app(), 80);
    for (i, entry) in DONATION_ADDRESSES.iter().enumerate() {
        let marker = if i == 0 { "❯ " } else { "" };
        let expected = format!("{marker}{}. {}  {}", i + 1, entry.ticker, entry.coin);
        assert!(
            rows.iter().any(|row| row.trim() == expected),
            "{}: the row reads {expected:?} and nothing more: {rows:?}",
            entry.ticker
        );
    }
}

#[test]
fn a_network_caption_under_each_box_says_where_the_address_reaches() {
    // 标签行说明地址是 *什么*；框下方的说明说明它可以发往 *哪里*。它正是
    // 告诫所问的答案，因此紧贴地址而不是塞进脚注——并且标签和数量一致：
    // 只有一条网络时写 `Network:`。
    let rows = rows_of_page(&page_app(), 100);
    for entry in DONATION_ADDRESSES {
        let row = find_address_row(&rows, entry.address);
        let label = if entry.networks.len() == 1 {
            "Network: "
        } else {
            "Networks: "
        };
        let expected = format!("{label}{}", entry.networks.join(", "));
        assert_eq!(
            rows[row + 2].trim(),
            expected,
            "{}: the caption sits directly under the box: {rows:?}",
            entry.ticker
        );
    }
}

#[test]
fn the_network_caption_lines_up_with_its_box_and_stays_dim() {
    // 它是上方框的说明，因此与框的左壁对齐，并使用币名同款的 meta 墨色
    // ——绝不能用强调色，强调色只属于选中项。
    for selected in 0..DONATION_ADDRESSES.len() {
        let app = page_with_highlight(selected);
        let lines = donate_view_lines(&app, 100, TALL);
        let rows: Vec<String> = lines.iter().map(plain).collect();
        for entry in DONATION_ADDRESSES {
            let row = find_address_row(&rows, entry.address);
            let box_indent = rows[row - 1].len() - rows[row - 1].trim_start().len();
            let caption = &rows[row + 2];
            assert_eq!(
                caption.len() - caption.trim_start().len(),
                box_indent,
                "{}: the caption aligns with the box's wall",
                entry.ticker
            );
            for span in lines[row + 2]
                .spans
                .iter()
                .filter(|s| !s.content.trim().is_empty())
            {
                assert_eq!(
                    span.style.fg,
                    Some(model_meta_color()),
                    "{}: the caption is dim, selection {selected}",
                    entry.ticker
                );
            }
        }
    }
}

#[test]
fn a_narrow_terminal_keeps_the_network_caption_intact() {
    // 说明是告诫所问的答案，窄窗也不能剪断它——只有一条网络时它恰好一行，
    // 连标签一起原样读回。
    let width = 40u16;
    let rows = rows_of_page(&page_app(), width);
    let entry = &DONATION_ADDRESSES[0];
    let expected = format!("Network: {}", entry.networks.join(", "));
    assert!(
        rows.iter().any(|row| row.trim() == expected),
        "{expected:?} reads back whole on {width} columns: {rows:?}"
    );
}

#[test]
fn the_title_uses_the_app_name_and_the_banner_gradient() {
    // 这里是应用自我介绍的一个地方，标题读取 APP_NAME，页面和别处提到
    // 名字的句子就不会各自漂移。
    let lines = donate_view_lines(&page_app(), 80, TALL);
    let title = lines
        .iter()
        .find(|l| plain(l).contains("Support"))
        .expect("the title row");
    assert!(
        plain(title).contains(zeroth_model::types::APP_NAME),
        "the title names the app: {:?}",
        plain(title)
    );
    // 心形打头，有自己的（红色）span；名字浸在旗帜渐变里——标题的 span
    // 之间至少出现两种不同的 RGB 墨色——并且加粗。
    let heart = title
        .spans
        .iter()
        .find(|s| s.content.contains('♥'))
        .expect("the heart");
    assert_eq!(heart.style.fg, Some(error_color()), "a red heart");
    let inks: std::collections::HashSet<(u8, u8, u8)> = title
        .spans
        .iter()
        .filter(|s| !s.content.contains('♥') && !s.content.trim().is_empty())
        .filter_map(|s| s.style.fg)
        .map(rgb_of)
        .collect();
    assert!(
        inks.len() >= 2,
        "the title is gradient-washed, not one colour: {inks:?}"
    );
    assert!(
        title
            .spans
            .iter()
            .filter(|s| s.content.contains("Support"))
            .all(|s| s.style.add_modifier.contains(Modifier::BOLD)),
        "the title is bold"
    );
}

#[test]
fn every_address_sits_inside_a_rounded_box() {
    let rows = rows_of_page(&page_app(), 80);
    for entry in DONATION_ADDRESSES {
        let i = find_address_row(&rows, entry.address);
        let top = rows[i - 1].trim();
        let mid = rows[i].trim();
        let bottom = rows[i + 1].trim();
        assert!(
            top.starts_with('╭') && top.ends_with('╮'),
            "{}: a rounded top over the address: {top:?}",
            entry.ticker
        );
        assert!(
            mid.starts_with('│') && mid.ends_with('│'),
            "{}: the address row is walled: {mid:?}",
            entry.ticker
        );
        assert!(
            bottom.starts_with('╰') && bottom.ends_with('╯'),
            "{}: a rounded bottom under the address: {bottom:?}",
            entry.ticker
        );
        assert_eq!(
            crate::ui::wrap::cols(top),
            crate::ui::wrap::cols(mid),
            "{}: the box is a rectangle",
            entry.ticker
        );
        assert_eq!(crate::ui::wrap::cols(top), crate::ui::wrap::cols(bottom));
        // 框上方一行就是该地址自己的编号标签。
        assert!(
            rows[i - 2].contains(entry.ticker),
            "{}: the label sits over the box: {:?}",
            entry.ticker,
            rows[i - 2]
        );
    }
}

#[test]
fn the_selection_lights_its_row_and_its_box() {
    // 调色板规则：选中行整行点亮为强调色，其下方方框的边框同样点亮；
    // 其余地址保持暗色标签和暗色边框。这里对每一种高亮都直接从 span 读取。
    for selected in 0..DONATION_ADDRESSES.len() {
        let app = page_with_highlight(selected);
        let lines = donate_view_lines(&app, 80, TALL);
        let rows: Vec<String> = lines.iter().map(plain).collect();
        for (i, entry) in DONATION_ADDRESSES.iter().enumerate() {
            let row = find_address_row(&rows, entry.address);
            let label = &lines[row - 2];
            let top = &lines[row - 1];
            let marked = plain(label).contains('❯');
            assert_eq!(
                marked,
                i == selected,
                "{}: the ❯ marks the selection",
                entry.ticker
            );
            let expected = if i == selected {
                model_selected_color()
            } else {
                border_color()
            };
            let border = top
                .spans
                .iter()
                .find(|s| s.content.contains('╭'))
                .expect("the box top");
            assert_eq!(
                border.style.fg,
                Some(expected),
                "{}: box border colour with row {selected} selected",
                entry.ticker
            );
            let ticker = label
                .spans
                .iter()
                .find(|s| s.content.as_ref() == entry.ticker)
                .expect("the ticker span");
            assert!(
                ticker.style.add_modifier.contains(Modifier::BOLD),
                "{}: the ticker is bold",
                entry.ticker
            );
            if i == selected {
                assert_eq!(ticker.style.fg, Some(model_selected_color()));
            } else {
                assert_ne!(ticker.style.fg, Some(model_selected_color()));
            }
        }
    }
}

#[test]
fn the_address_is_bright_and_bold_while_the_caution_is_amber() {
    let lines = donate_view_lines(&page_app(), 80, TALL);
    for entry in DONATION_ADDRESSES {
        let span = lines
            .iter()
            .flat_map(|l| l.spans.iter())
            .find(|s| s.content.as_ref() == entry.address)
            .expect("the address is one span");
        assert_eq!(span.style.fg, Some(donate_address_color()));
        assert!(span.style.add_modifier.contains(Modifier::BOLD));
    }
    let caution = lines
        .iter()
        .find(|l| plain(l).contains("cannot be recovered"))
        .expect("the caution row");
    let caution_text = caution
        .spans
        .iter()
        .find(|s| s.content.contains("recovered"))
        .expect("the caution text span");
    assert_eq!(caution_text.style.fg, Some(donate_caution_color()));
}

#[test]
fn a_narrow_terminal_wraps_the_address_inside_its_box() {
    // 绝不裁剪：终端窄到放不下完整地址时，它会在框内跨行，仍能完整读回。
    let width = 30u16;
    let lines = donate_view_lines(&page_app(), width, TALL);
    for line in &lines {
        assert!(
            crate::ui::wrap::cols(&plain(line)) <= width as usize,
            "{:?} overflows {width}",
            plain(line)
        );
    }
    let rows: Vec<String> = lines.iter().map(plain).collect();
    // 每个框的带墙行（位于 ╭ 与 ╰ 之间），把内部文字拼起来。
    let framings: Vec<String> = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| row.trim().starts_with('╭'))
        .map(|(i, _)| {
            rows.iter()
                .skip(i + 1)
                .take_while(|row| row.trim().starts_with('│'))
                .map(|row| row.trim().trim_matches('│').trim().to_string())
                .collect()
        })
        .collect();
    assert_eq!(
        framings.len(),
        DONATION_ADDRESSES.len(),
        "one box per address"
    );
    for entry in DONATION_ADDRESSES {
        assert!(
            framings.iter().any(|framed| framed == entry.address),
            "{}: the wrapped rows read back as the whole address: {framings:?}",
            entry.ticker
        );
    }
    let walled = rows
        .iter()
        .filter(|row| row.trim().starts_with('│'))
        .count();
    assert!(
        walled > DONATION_ADDRESSES.len(),
        "the addresses wrapped onto extra rows: {rows:?}"
    );
}

#[test]
fn the_page_stays_within_its_width() {
    for width in [20u16, 24, 40, 60, 80, 120] {
        for selected in 0..DONATION_ADDRESSES.len() {
            for line in donate_view_lines(&page_with_highlight(selected), width, TALL) {
                assert!(
                    crate::ui::wrap::cols(&plain(&line)) <= width as usize,
                    "width {width} selection {selected}: {:?} overflows",
                    plain(&line)
                );
            }
        }
    }
}

#[test]
fn no_two_blank_rows_are_ever_stacked() {
    for width in [30u16, 80] {
        for selected in 0..DONATION_ADDRESSES.len() {
            let app = page_with_highlight(selected);
            let rows: Vec<String> = rows_of_page(&app, width)
                .iter()
                .map(|row| row.trim_end().to_string())
                .collect();
            for pair in rows.windows(2) {
                assert!(
                    !(pair[0].is_empty() && pair[1].is_empty()),
                    "width {width} selection {selected} stacked two blank rows: {rows:?}"
                );
            }
            // 同样不许空行贴住横线：标题开启边框，提示收束边框。
            assert_frame_hugs_content(
                &format!("width {width} selection {selected}"),
                &donate_view_lines(&app, width, TALL),
            );
        }
    }
}

#[test]
fn height_equals_the_line_count_clamped_to_the_terminal() {
    let app = page_app();
    let count = donate_view_lines(&app, 80, TALL).len() as u16;
    assert_eq!(donate_menu_rows(&app, 80, TALL), count);
    assert_eq!(
        donate_picker_height(&app, 80, 200),
        Some(count),
        "an idle app has no strip above the page"
    );
    assert_eq!(
        donate_picker_height(&app, 80, 10),
        Some(10),
        "clamped to a short terminal"
    );
}

#[test]
fn the_page_flows_like_the_rest_of_its_family() {
    // 终端太矮时页面贴底，被跳过的顶部流入滚屏
    // （`docs/ui/view-flow.md`）。页面必须和 /hooks 一样可流动，否则标题
    // 会被悄悄裁掉。即便最小的页面也高于 10 行终端。
    let app = page_app();
    let page = donate_view_lines(&app, 80, 10).len();
    let flow = crate::ui::view_flow(&app, 80, 10, 1000).expect("flows on a 10-row terminal");
    assert_eq!(flow.lines.len(), page - 10, "the skipped top flows");
}

#[test]
fn render_paints_the_lines_and_seats_the_cursor_on_the_marker() {
    let app = page_app();
    let height = donate_picker_height(&app, 80, 200).unwrap();
    let mut buf = buffer(80, height);
    render_donate_picker(buf.area, &mut buf, &app);
    assert!(row(&buf, 0, 80).starts_with('─'));
    let painted: Vec<String> = (0..height).map(|y| row(&buf, y, 80)).collect();
    for entry in DONATION_ADDRESSES {
        assert!(
            painted.iter().any(|r| r.contains(entry.address)),
            "{} painted: {painted:?}",
            entry.ticker
        );
    }
    // 页面没有任何文本输入——遵循 /hooks 的规则：完全不显示硬件光标，
    // 但 *座位* 仍跟着高亮的 ❯ 行移动。
    assert!(
        !cursor_visible(&app),
        "a read-only page has nothing for a cursor to point at"
    );
    let area = Rect::new(0, 0, 80, height);
    let marker_row = (0..height)
        .find(|&y| row(&buf, y, 80).trim_start().starts_with('❯'))
        .expect("the selected row wears the marker");
    assert_eq!(
        cursor_position(area, &app),
        (2, marker_row),
        "the seat is the highlighted row's marker"
    );
}

// --- 矮终端也要让高亮地址留在屏幕上 ---

/// `height` 行高的终端上的页面，按 trim 后的纯文本行返回。
fn page_at(app: &App, width: u16, height: u16) -> Vec<String> {
    donate_view_lines(app, width, height)
        .iter()
        .map(|l| plain(l).trim_end().to_string())
        .collect()
}

/// 页面上画出的地址框数量。
fn box_count(rows: &[String]) -> usize {
    rows.iter().filter(|row| row.contains('╭')).count()
}

/// `lines` 中任意 span 携带的所有链接目标——把 OSC 8 载体读回来
/// （`docs/ui/links.md`）。
fn link_urls(lines: &[Line<'static>]) -> Vec<String> {
    lines
        .iter()
        .flat_map(|l| l.spans.iter())
        .filter_map(|s| zeroth_text::links::style_link(&s.style).map(|u| u.to_string()))
        .collect()
}

/// 页面上是否出现标题。
fn shows_title(rows: &[String]) -> bool {
    rows.iter().any(|row| row.contains("Support"))
}

/// `entry` 标签所在的行（`1. BTC  Bitcoin`）。
fn row_of_label(rows: &[String], index: usize) -> usize {
    let entry = &DONATION_ADDRESSES[index];
    let label = format!("{}. {}  {}", index + 1, entry.ticker, entry.coin);
    rows.iter()
        .position(|row| row.contains(&label))
        .unwrap_or_else(|| panic!("{label} is listed: {rows:#?}"))
}

/// 比 `rows` 少一行的高度。
fn one_row_less(rows: &[String]) -> u16 {
    u16::try_from(rows.len()).expect("rows") - 1
}

#[test]
fn every_short_donate_page_keeps_its_frame_hugging_content() {
    // 无论某个高度构造出哪种页面——完整页、折叠页、或只剩高亮地址——
    // 都不允许空行贴住任一条横线（`docs/ui/view-flow.md` 的
    // *The frame hugs its content*）。
    for width in [40_u16, 60, 90] {
        for selected in 0..DONATION_ADDRESSES.len() {
            let app = page_with_highlight(selected);
            for height in 1..=40_u16 {
                let lines: Vec<Line<'static>> = page_at(&app, width, height)
                    .into_iter()
                    .map(Line::from)
                    .collect();
                assert_frame_hugs_content(
                    &format!("width {width} selection {selected} on {height} rows"),
                    &lines,
                );
            }
        }
    }
}

#[test]
fn a_short_terminal_sheds_the_header_before_the_address() {
    // 整页约二十行。锚定到更矮的终端时，页面保留那个地址——也就是 Enter
    // 复制的地址——连同它的标签、方框、说明和约束它的告诫；表头最先让位。
    let app = page_app();
    let whole = page_at(&app, 80, TALL);
    assert_eq!(box_count(&whole), 1, "the one address is boxed: {whole:#?}");
    let ladder = page_ladder(&app, 80);
    let collapsed = ladder
        .iter()
        .position(|page| !shows_title(page) && box_count(page) == 1)
        .unwrap_or_else(|| panic!("a headerless page: {ladder:#?}"));
    let rows = &ladder[collapsed];
    assert!(rows.len() < whole.len(), "{rows:#?}");
    row_of_label(rows, 0);
    assert!(
        rows.iter()
            .any(|row| row.contains(DONATION_ADDRESSES[0].address)),
        "{rows:#?}"
    );
    assert!(
        rows.iter().any(|row| row.contains("Network: X Layer")),
        "{rows:#?}"
    );
    assert!(
        rows.iter().any(|row| row.contains("cannot be recovered")),
        "{rows:#?}"
    );
    assert!(
        rows.iter().any(|row| row.contains("esc close")),
        "{rows:#?}"
    );
}

#[test]
fn the_address_opens_directly_under_its_label() {
    // 方框就地展开，正落在为它命名的标签行下方。
    let app = page_app();
    let rows = page_at(&app, 80, TALL);
    let label = row_of_label(&rows, 0);
    let top = rows
        .iter()
        .position(|row| row.contains('╭'))
        .expect("the box");
    assert_eq!(
        label + 1,
        top,
        "the box sits right under its label: {rows:#?}"
    );
    assert!(rows[label].trim_start().starts_with('❯'), "{rows:#?}");
    assert!(
        rows.iter()
            .any(|row| row.contains(DONATION_ADDRESSES[0].address)),
        "{rows:#?}"
    );
    assert!(
        rows.iter().any(|row| row.contains("Network: X Layer")),
        "{rows:#?}"
    );
}

#[test]
fn every_short_donate_page_fits_without_overflow_or_stacked_blanks() {
    for width in [40u16, 60, 80] {
        for selected in 0..DONATION_ADDRESSES.len() {
            let app = page_with_highlight(selected);
            let smallest = page_at(&app, width, 1).len();
            for height in [12u16, 16, 20, 24, 28] {
                let rows = page_at(&app, width, height);
                let context = format!("width {width} height {height} address {selected}");
                if usize::from(height) >= smallest {
                    assert!(rows.len() <= usize::from(height), "{context}: {rows:#?}");
                }
                for row in &rows {
                    assert!(
                        crate::ui::wrap::cols(row) <= usize::from(width),
                        "{context}: {row:?} overflows"
                    );
                }
                for pair in rows.windows(2) {
                    assert!(
                        !(pair[0].is_empty() && pair[1].is_empty()),
                        "{context} stacked two blank rows: {rows:#?}"
                    );
                }
            }
        }
    }
}

/// 构造器在 `width` 下能生成的每一种不同页面，最完整的排在最前：每次
/// 都把上一页的高度减一来构造下一页，直到页面不再缩短为止。
fn page_ladder(app: &App, width: u16) -> Vec<Vec<String>> {
    let mut pages = vec![page_at(app, width, TALL)];
    loop {
        let last = pages.last().expect("a page");
        let next = page_at(app, width, one_row_less(last));
        if next.len() >= last.len() {
            return pages;
        }
        pages.push(next);
    }
}

#[test]
fn shorter_than_the_box_only_label_address_and_caution_remain() {
    // 二十行放不下表头和简介。再矮一些，页面就收窄到那个地址，编号标签
    // 说明它排第几，告诫和提示继续保留。不设溢出槽位：若直接塞在顶线下，
    // 第一个地址处会出现空行贴线（`docs/ui/view-flow.md` 的
    // *The frame hugs its content*）。
    let app = page_app();
    let ladder = page_ladder(&app, 80);
    let rows = ladder.last().expect("the narrowest page");
    assert!(!shows_title(rows), "{rows:#?}");
    assert_eq!(box_count(rows), 1, "{rows:#?}");
    let first = row_of_label(rows, 0);
    assert_eq!(first, 1, "the label opens the page: {rows:#?}");
    assert!(rows[first].trim_start().starts_with("❯ 1."), "{rows:#?}");
    assert!(rows[first + 1].contains('╭'), "{rows:#?}");
    assert!(
        !rows.iter().any(|row| row.contains(" more ")),
        "no overflow rows: {rows:#?}"
    );
    let lines: Vec<Line<'static>> = rows.iter().map(|row| Line::from(row.clone())).collect();
    assert_frame_hugs_content("the address alone", &lines);
    assert!(
        rows.iter().any(|row| row.contains("Network: X Layer")),
        "{rows:#?}"
    );
    assert!(
        rows.iter().any(|row| row.contains("cannot be recovered")),
        "{rows:#?}"
    );
    assert!(
        rows.iter().any(|row| row.contains("esc close")),
        "{rows:#?}"
    );
    assert!(
        horizontal_rule(&rows[0]) && horizontal_rule(rows.last().expect("rows")),
        "{rows:#?}"
    );
}

#[test]
fn on_twelve_rows_the_highlighted_label_stays_on_screen() {
    // 冒烟套件里的短窗格：无论锚点跳过多少行，说明 Enter 复制哪种币的
    // 标签行都必须画出来。
    for (selected, entry) in DONATION_ADDRESSES.iter().enumerate() {
        let app = page_with_highlight(selected);
        let height = donate_picker_height(&app, 90, 12).expect("open");
        let area = Rect::new(0, 0, 90, height);
        let mut buf = buffer(90, height);
        render_donate_picker(area, &mut buf, &app);
        let label = format!("{}. {}", selected + 1, entry.ticker);
        let marker_row = (0..height)
            .find(|&y| row(&buf, y, 90).trim_start().starts_with('❯'))
            .unwrap_or_else(|| panic!("address {selected}: the label is painted"));
        assert!(row(&buf, marker_row, 90).contains(&label), "{selected}");
        assert_eq!(cursor_position(area, &app), (2, marker_row), "{selected}");
    }
}
