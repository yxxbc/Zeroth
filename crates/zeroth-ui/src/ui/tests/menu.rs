//! 输入框下方的各条带区：调色板、`@` 选择器、`?` 快捷键
//! （`docs/input/file-search.md`、`docs/ui/shortcuts.md`）。

use super::*;
use crate::ui::theme::{
    FILE_MENU_MAX_ROWS, FILE_MENU_PARTIAL_MARK, FOOTER_INDENT, MENU_DESC_COL, MENU_INDENT,
    MENU_MARKER, MENU_MAX_COMMANDS, MENU_MAX_ROWS, SHORTCUTS_MAX_GUTTER, SHORTCUTS_MIN_GUTTER,
    SHORTCUTS_MIN_ROWS, SKILL_MENU_MAX_ROWS, menu_dim_color, menu_selected_color, shortcuts,
    shortcuts_backtrack, shortcuts_interrupt, shortcuts_key_color, shortcuts_text_color,
};
use crate::ui::wrap::cols;

/// Plain text of each row, with trailing blanks removed.
fn trimmed_rows(lines: &[Line<'_>]) -> Vec<String> {
    lines
        .iter()
        .map(|line| plain(line).trim_end().to_string())
        .collect()
}

/// `true` when the row is painted with the selection colour somewhere.
fn carries_highlight(line: &Line<'_>) -> bool {
    line.spans
        .iter()
        .any(|span| span.style.fg == Some(menu_selected_color()))
}

/// The counter row must be dim from its second span onward and hang under the
/// name column.
fn assert_dim_counter(counter: &Line<'_>) {
    assert_eq!(counter.spans[0].content, MENU_INDENT, "counter indent");
    assert!(
        counter.spans[1..]
            .iter()
            .all(|span| span.style.fg == Some(menu_dim_color())),
        "the counter should stay dim: {counter:?}"
    );
}

#[test]
fn window_keeps_the_selection_on_screen() {
    let cases = [
        (8, 0, 5, 0, "first window"),
        (8, 4, 5, 0, "near its start"),
        (8, 5, 5, 1, "scrolled by one"),
        (8, 7, 5, 3, "pinned to the tail"),
        (3, 2, 5, 0, "list shorter than the window"),
    ];
    for (len, selected, max, want, what) in cases {
        assert_eq!(
            menu_window(len, selected, max),
            want,
            "{what}: len {len}, selected {selected}"
        );
    }
}

#[test]
fn centered_window_rides_the_selection() {
    // (list length, selection, window size, expected top, why)
    let cases = [
        (3, 2, 10, 0, "all rows fit"),
        (10, 9, 10, 0, "exact fit"),
        (445, 0, 10, 0, "at the top"),
        (445, 4, 10, 0, "climbing toward the middle"),
        (445, 5, 10, 0, "first middle row (max/2)"),
        (445, 20, 10, 15, "centred inside the list"),
        (445, 60, 10, 55, "still centred further down"),
        (445, 440, 10, 435, "tail clamp"),
        (445, 444, 10, 435, "last row flush with the tail"),
        (5, 3, 0, 0, "zero-height window"),
    ];
    for (len, selected, max, want, why) in cases {
        assert_eq!(
            centered_window(len, selected, max),
            want,
            "{why}: len {len}, selected {selected}, window {max}"
        );
    }
}

/// 调色板某行去掉标记后的文字——`/name    description`——若该行并不
/// 开启命令（换行描述的续行、占位行）则返回 `None`。
fn palette_command(row: &str) -> Option<&str> {
    [MENU_MARKER, MENU_INDENT]
        .iter()
        .find_map(|marker| row.strip_prefix(marker))
        .filter(|rest| rest.starts_with('/'))
}

/// *开启* 一条命令的调色板行（标记或其占位，再是 `/name`）的纯文本——
/// 换行描述的续行被排除，因此数这些行就是数实际展示的**命令**。
fn command_entries(lines: &[Line<'_>]) -> Vec<String> {
    lines
        .iter()
        .map(|l| plain(l).trim_end().to_string())
        .filter(|row| palette_command(row).is_some())
        .collect()
}

#[test]
fn menu_rows_is_zero_when_the_palette_is_closed() {
    assert_eq!(menu_rows(&App::new(), 60), 0);
}

/// 调色板的 `(n/total)` 计数行纯文本，即它在名字下方读出来的样子。
fn counter_label(selected: usize, total: usize) -> String {
    format!("{MENU_INDENT}({}/{total})", selected + 1)
}

#[test]
fn bare_slash_lists_five_commands_over_a_counter() {
    // A single `/` caps at five rows; longer match lists scroll instead of
    // growing the band. The dim `(n/total)` counter hangs below the names and
    // is shared by every picker. The registry already exceeds the window, so
    // `/quit` starts off-screen (smoke.sh Phase 1 checks the binary).
    assert_eq!(MENU_MAX_COMMANDS, 5, "the chosen cap");
    let total = palette("/", 0).commands().len();
    assert!(
        total > MENU_MAX_COMMANDS,
        "the registry outgrew the window; a bare `/` exercises scrolling"
    );

    // At 80 columns each brief description fits one row.
    let lines = command_menu_lines(&palette("/", 0), 80);
    let expected = [
        "→ /clear                   Clear the conversation",
        "  /copy                    Copy the last response to the clipboard",
        "  /export                  Copy or save the conversation as plain text",
        "  /bug                     Report a bug — files a redacted GitHub issue",
        "  /init                    Create an AGENTS.md contributor guide",
    ];
    assert_eq!(
        trimmed_rows(&lines)[..MENU_MAX_COMMANDS],
        expected,
        "five command rows"
    );
    assert_eq!(
        lines.len(),
        MENU_MAX_COMMANDS + 1,
        "the cap plus the counter"
    );

    let counter = lines.last().expect("the counter row");
    assert_eq!(plain(counter), counter_label(0, total));
    assert_dim_counter(counter);
}

#[test]
fn the_counter_follows_the_highlight_and_counts_the_matches() {
    // 计数说明高亮落在第几个匹配、共多少个——是查询的匹配数而非注册表
    // 总行数——所以收窄后的列表只数它列出的内容，没匹配到就无从计数。
    let total = palette("/", 0).commands().len();
    for selected in [0, 1, MENU_MAX_COMMANDS, total - 1] {
        let lines = command_menu_lines(&palette("/", selected), 80);
        assert_eq!(
            plain(lines.last().expect("the counter row")),
            counter_label(selected, total),
            "selection {selected}"
        );
    }
    // `/co` 列出它匹配到的命令（目前是 /copy、/compact、/context），第二个
    // 高亮。计数来自过滤器而非写死，因此将来多一条 `/co` 命令也不会弄坏
    // 关于计数的测试（smoke.sh Phase 1 为自己的计数定下了同一规则）。
    let commands = palette("/", 0).commands();
    let co = zeroth_app::app::matching_commands(&commands, "co").len();
    assert!(co > 1 && co <= MENU_MAX_COMMANDS, "{co} /co matches");
    let lines = command_menu_lines(&palette("/co", 1), 80);
    assert_eq!(command_entries(&lines).len(), co, "{lines:?}");
    assert_eq!(
        plain(lines.last().expect("a counter")),
        counter_label(1, co)
    );
    // 无匹配就不计数：占位行独自存在。
    let miss = command_menu_lines(&palette("/zzz", 0), 80);
    assert_eq!(miss.len(), 1, "{miss:?}");
}

#[test]
fn counter_is_dropped_rather_than_clipped() {
    // Half a counter ("(1/2" out of "(1/21)") lies about the size, so a band
    // too narrow for the whole label simply omits it.
    let total = palette("/", 0).commands().len();
    let label = counter_label(0, total);
    let exact = cols(&label) as u16;

    let at_exact = command_menu_lines(&palette("/", 0), exact);
    assert_eq!(plain(at_exact.last().expect("rows")), label);

    let cramped = command_menu_lines(&palette("/", 0), exact - 1);
    assert!(
        cramped.iter().all(|line| !plain(line).contains('(')),
        "no counter should survive at {exact} columns: {cramped:?}"
    );
    assert_eq!(command_entries(&cramped).len(), MENU_MAX_COMMANDS);
}

#[test]
fn palette_respects_its_command_and_row_ceilings() {
    // Five commands at most, eight rows at most — at every width and for every
    // selection. Narrow bands show fewer whole descriptions instead of taller
    // ones.
    assert_eq!(MENU_MAX_ROWS, 8, "the band's height budget");
    let commands = palette("/", 0).commands().len();
    for width in 20..=200u16 {
        for selected in 0..commands {
            let lines = command_menu_lines(&palette("/", selected), width);
            let shown = command_entries(&lines);
            assert!(
                !shown.is_empty() && shown.len() <= MENU_MAX_COMMANDS,
                "{width} cols, selection {selected}: {shown:?}"
            );
            assert!(
                lines.len() <= usize::from(MENU_MAX_ROWS),
                "{width} cols, selection {selected}: {} rows",
                lines.len()
            );
        }
    }
}

#[test]
fn last_command_scrolls_into_view() {
    // Walking to the final command scrolls it into the window: five rows stay,
    // `/clear` leaves the top, the highlight reaches the bottom, and the
    // counter reports the last ordinal.
    let total = palette("/", 0).commands().len();
    let lines = command_menu_lines(&palette("/", total - 1), 80);
    let texts = command_entries(&lines);
    assert_eq!(texts.len(), MENU_MAX_COMMANDS);
    assert!(
        !texts.iter().any(|text| text.contains("/clear")),
        "the oldest command should scroll away: {texts:?}"
    );
    let bottom = &lines[lines.len() - 2];
    let counter = lines.last().expect("the counter");
    assert!(plain(bottom).contains("/quit"), "{texts:?}");
    assert!(
        carries_highlight(bottom),
        "the highlight should ride the window down"
    );
    assert_eq!(plain(counter), counter_label(total - 1, total));
}

/// Row where the highlighted entry starts: a selected entry paints every one
/// of its rows in the selection colour, and nothing else does.
fn selected_row_index(lines: &[Line<'_>]) -> usize {
    match lines.iter().position(|line| carries_highlight(line)) {
        Some(index) => index,
        None => panic!("no row owns the selection colour: {lines:?}"),
    }
}

/// `(column, key)` pairs on a shortcuts row: key spans carry the key colour,
/// and the text that follows belongs to the key to their left.
fn keys_at(line: &Line<'_>) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    let mut column = 0;
    for span in &line.spans {
        match span.style.fg {
            Some(colour) if colour == shortcuts_key_color() => {
                found.push((column, span.content.to_string()));
            }
            Some(colour) if colour == shortcuts_text_color() => {
                if let Some((_, text)) = found.last_mut() {
                    text.push_str(&span.content);
                }
            }
            _ => {}
        }
        column += cols(&span.content);
    }
    found
}

#[test]
fn the_palette_keeps_the_highlight_centered_as_it_scrolls() {
    // 沿用 `/model`、`/resume` 列表的规则（`centered_window`）：↓ 把高亮
    // 走到条带中间行，随后列表在它下面滚动，于是上方和下方的命令都留在
    // 视野里，每一步都滚入下一条。只有列表耗尽时，高亮才滑到底边。被替换
    // 的贴边窗口会一路把高亮按在底行，后面的内容一概看不到。
    let window = MENU_MAX_COMMANDS;
    let middle = window / 2;
    let total = palette("/", 0).commands().len();
    assert!(
        total > window,
        "the registry should overflow its window: {total} commands"
    );
    for selected in 0..total {
        let lines = command_menu_lines(&palette("/", selected), 80);
        assert_eq!(
            command_entries(&lines).len(),
            window,
            "a full window at selection {selected}"
        );
        assert_eq!(
            lines.len(),
            window + 1,
            "plus its counter, at selection {selected}"
        );
        let row = if selected < middle {
            selected
        } else if selected + (window - middle - 1) >= total {
            selected - (total - window)
        } else {
            middle
        };
        assert_eq!(
            selected_row_index(&lines),
            row,
            "selection {selected}: {:?}",
            command_entries(&lines)
        );
    }
}

#[test]
fn the_wrapped_palette_keeps_a_command_on_each_side_of_the_highlight() {
    // 描述换行时，条带展示更少、更高的条目，窗口按**行**居中高亮。60 列
    // 下每个条目一到两行，因此三个条目总能放进命令可用的七行（条带八行
    // 减去计数行），只要某侧还有命令，高亮就不会贴住条带边缘。贴边窗口
    // 会从高亮向上填满条带，下方什么都不剩。
    let len = palette("/", 0).commands().len();
    for selected in 1..len - 1 {
        let lines = command_menu_lines(&palette("/", selected), 60);
        assert!(lines.len() <= MENU_MAX_ROWS as usize, "{lines:?}");
        let row = selected_row_index(&lines);
        let above = command_entries(&lines[..row]).len();
        let below = command_entries(&lines[row + 1..]).len();
        assert!(
            above >= 1 && below >= 1,
            "selection {selected}: {above} above, {below} below: {:?}",
            command_entries(&lines)
        );
    }
}

#[test]
fn menu_rows_equals_the_painted_lines_at_every_width() {
    // 预留的条带高度**就是**构建出的行数——settings/model 选择器“高度即
    // 行数”的规则（`docs/ui/view-flow.md`）——因此换行描述绝不会画出超过
    // 预留行数的内容。
    for width in [24u16, 40, 60, 80, 120] {
        let state = palette("/", 0);
        assert_eq!(
            usize::from(menu_rows(&state, width)),
            command_menu_lines(&state, width).len(),
            "menu_rows agrees with the painted lines at width {width}"
        );
    }
    assert_eq!(menu_rows(&palette("/zzz", 0), 60), 1, "placeholder row");
}

#[test]
fn the_palette_wraps_a_long_description_instead_of_clipping() {
    // 描述若超出 MENU_DESC_COL 之后的可用宽度，过去会被悄悄截断（没有
    // 省略号，也不换行——文字就那样断掉）。现在它按词换行到描述列的续行，
    // 窄宽度下也不丢内容。
    let state = palette("/copy", 0);
    let painted = command_menu_lines(&state, 40); // room for 13 desc columns
    // Every row, counter included, stays inside 40 columns.
    for line in &painted {
        assert!(cols(plain(line).trim_end()) <= 40, "{:?}", plain(line));
    }
    let (counter, lines) = painted.split_last().expect("the entry and its counter");
    assert_eq!(plain(counter), counter_label(0, 1));
    assert!(lines.len() > 1, "the description wrapped: {lines:?}");
    assert!(
        plain(&lines[0]).starts_with("→ /copy"),
        "{:?}",
        plain(&lines[0])
    );
    // Continuations begin exactly at the description column.
    for cont in &lines[1..] {
        let text = plain(cont);
        let first_word = text
            .find(|c: char| !c.is_whitespace())
            .expect("a continuation has text");
        assert_eq!(
            cols(&text[..first_word]),
            MENU_DESC_COL,
            "continuation indent: {text:?}"
        );
    }
    // Reassembling the pieces gives back the registered description verbatim.
    let registered = zeroth_app::app::COMMANDS
        .iter()
        .find(|command| command.name == "copy")
        .expect("/copy is registered");
    let head = plain(&lines[0]);
    let mut pieces = vec![
        head[head.find("Copy").expect("the description starts here")..]
            .trim_end()
            .to_string(),
    ];
    pieces.extend(lines[1..].iter().map(|line| plain(line).trim().to_string()));
    assert_eq!(pieces.join(" "), registered.description, "text was clipped");
}

#[test]
fn centered_window_rows_is_centered_window_for_uniform_heights() {
    // 所有条目等高时，可变高度窗口就等同于在预算容纳的完整条目上使用
    // `/model` 列表的 `centered_window`——若条目上限更少则用上限——偏移、
    // 顶部与尾部锚点全都一致，所以 80 列、每条命令一行的调色板，滚动行为
    // 与 `/model`、`/resume` 完全相同。（预算低于单个条目高度属于“孤立
    // 高条目”情形，由下一个测试钉住。）
    use crate::ui::menu::centered_window_rows;
    let shapes = (1..=3usize).flat_map(|height| {
        (height..=12).flat_map(move |budget| {
            (1..=13).flat_map(move |cap| (0..=24usize).map(move |len| (height, budget, cap, len)))
        })
    });
    for (height, budget, cap, len) in shapes {
        let allowed = (budget / height).min(cap);
        let heights = vec![height; len];
        for selected in 0..len.max(1) {
            let first = centered_window(len, selected, allowed);
            let expected = (first, (first + allowed).min(len));
            assert_eq!(
                centered_window_rows(&heights, selected, budget, cap),
                expected,
                "height {height}, budget {budget}, cap {cap}, len {len}, selected {selected}"
            );
        }
    }
}

#[test]
fn centered_window_rows_balances_wrapped_entries_by_rows() {
    use crate::ui::menu::centered_window_rows;
    // 八行预算里放两行高的条目：可容纳四个完整条目；位于列表中部时选中
    // 第三个——上方两个、下方一个，正是四项窗口的 `centered_window` 中间
    // 位置——只有列表耗尽时才锚顶或贴尾。
    let any = usize::MAX; // no entry cap: the row budget alone decides
    let heights = vec![2usize; 9];
    let uniform_cases = [
        (0usize, (0usize, 4usize), "top anchor"),
        (4, (2, 6), "balanced in the middle"),
        (8, (5, 9), "tail anchor"),
    ];
    for (selected, want, why) in uniform_cases {
        assert_eq!(
            centered_window_rows(&heights, selected, 8, any),
            want,
            "{why} at {selected}"
        );
    }
    // Mixed heights balance *rows*, not entries: a three-row entry above the
    // selection is offset by three single-row entries below, so a one-row
    // selection lands on the band's fifth row — where `centered_window` would
    // place it in an eight-row window.
    let mixed = [1, 1, 1, 3, 1, 1, 1, 1, 1];
    let (start, end) = centered_window_rows(&mixed, 4, 8, any);
    assert_eq!((start, end), (2, 8));
    assert_eq!(mixed[start..4].iter().sum::<usize>(), 4, "rows above");
    assert_eq!(mixed[5..end].iter().sum::<usize>(), 3, "rows below");
    // A tall entry that cannot fit on its own side never blocks the other
    // side: the eight-row entry below the selection is unreachable, so every
    // entry above it gets in.
    assert_eq!(
        centered_window_rows(&[1, 1, 1, 1, 1, 1, 8], 5, 8, any),
        (0, 6)
    );
    // Degenerate shapes: a lone entry taller than the budget still forms a
    // one-entry window (the caller clips it); an empty list or zero budget
    // yields an empty window.
    let edges = [
        (vec![12, 1], 0usize, 8usize, any, (0usize, 1usize)),
        (vec![1, 12], 1, 8, any, (1, 2)),
        (vec![], 0, 8, any, (0, 0)),
        (vec![1, 1], 0, 0, any, (0, 0)),
        (vec![1, 1], 0, 8, 0, (0, 0)),
    ];
    for (heights, selected, budget, cap, want) in edges {
        assert_eq!(
            centered_window_rows(&heights, selected, budget, cap),
            want,
            "heights {heights:?}, selected {selected}, budget {budget}, cap {cap}"
        );
    }
}

#[test]
fn centered_window_rows_stops_at_the_entry_cap() {
    use crate::ui::menu::centered_window_rows;
    // The palette has two limits — five commands and a row budget. Single-row
    // entries hit the count first (five rows, centred, spare space); two-row
    // entries hit the budget first (three whole entries in seven rows, still
    // centred on the selection).
    let singles = vec![1usize; 20];
    let single_cases = [
        (10usize, (8usize, 13usize), "entry cap"),
        (0, (0, 5), "top anchor"),
        (19, (15, 20), "tail anchor"),
    ];
    for (selected, want, why) in single_cases {
        assert_eq!(
            centered_window_rows(&singles, selected, 7, 5),
            want,
            "{why} at {selected}"
        );
    }
    let pairs = vec![2usize; 20];
    assert_eq!(
        centered_window_rows(&pairs, 10, 7, 5),
        (9, 12),
        "two-row entries stop on the row budget"
    );
    // Mixed heights stop on whichever limit arrives first: here the entry cap,
    // with one row still spare.
    let mixed = [1, 2, 1, 1, 1, 1, 2, 1];
    let (start, end) = centered_window_rows(&mixed, 3, 7, 5);
    assert_eq!(end - start, 5, "five entries: ({start}, {end})");
    assert!(
        mixed[start..end].iter().sum::<usize>() <= 7,
        "the window must fit the budget"
    );
}

/// `true` when every non-blank span on the row is painted with the selection
/// colour.
fn wholly_highlighted(line: &Line<'_>) -> bool {
    line.spans
        .iter()
        .filter(|span| !span.content.trim().is_empty())
        .all(|span| span.style.fg == Some(menu_selected_color()))
}

#[test]
fn narrow_palette_windows_whole_commands_inside_the_budget() {
    // At 40 columns the descriptions wrap, so the band fits fewer *whole*
    // commands (the rest arrive by scrolling) rather than growing past
    // MENU_MAX_ROWS — which would shove the input box and caret down on a
    // short terminal.
    let lines = command_menu_lines(&palette("/", 0), 40);
    assert!(
        lines.len() <= usize::from(MENU_MAX_ROWS),
        "band grew to {} rows",
        lines.len()
    );
    let shown = command_entries(&lines);
    assert!(shown[0].contains("/clear"), "{shown:?}");
    assert!(
        shown.len() < MENU_MAX_COMMANDS,
        "wrapped entries consume window slots: {shown:?}"
    );
    // The selected last command remains the window's bottom entry.
    let last = zeroth_app::app::COMMANDS.len() - 1;
    let scrolled = command_menu_lines(&palette("/", last), 40);
    assert!(
        scrolled.len() <= usize::from(MENU_MAX_ROWS),
        "scrolled band grew to {} rows",
        scrolled.len()
    );
    assert!(
        command_entries(&scrolled)
            .last()
            .expect("a command row")
            .contains("/quit"),
        "the selection stays visible"
    );
}

#[test]
fn the_palette_lists_the_active_models_speed_tiers_after_model() {
    // 档位行就是普通调色板条目（`docs/providers/fast-mode.md`）：模型
    // 列出几个档位就有一行，紧跟在 /model 之后；每行在描述列显示后端
    // 自己的说明，被选中时和其他行一样整行点亮。查询也能像筛其他条目
    // 一样筛到它们。
    use zeroth_model::catalog::{ServiceTier, SpeedState};
    // 选中项是第二个档位行——无论注册表把 /model 放在哪，都从它往后数
    // 两个，这样将来在 /model 前面新增内置命令也不会把选中项挪到别处。
    let model_index = zeroth_app::app::COMMANDS
        .iter()
        .position(|c| c.name == "model")
        .expect("/model is registered");
    let mut state = palette("/", model_index + 2);
    state.set_speed(SpeedState::new(
        vec![
            ServiceTier::new("priority", "Fast", "1.5x speed, increased usage"),
            ServiceTier::new("ultrafast", "Ultrafast", "The fastest available responses."),
        ],
        None,
    ));
    let lines = command_menu_lines(&state, 100);
    let entries = command_entries(&lines);
    let label = |text: &str| palette_command(text).unwrap_or_default().to_string();
    let model = entries
        .iter()
        .position(|text| label(text).starts_with("/model"))
        .expect("/model in the window");
    let fast = &entries[model + 1];
    let ultra_fast = &entries[model + 2];
    assert!(
        label(fast).starts_with("/fast") && fast.ends_with("1.5x speed, increased usage"),
        "{entries:?}"
    );
    assert!(
        label(ultra_fast).starts_with("/ultrafast")
            && ultra_fast.ends_with("The fastest available responses."),
        "{entries:?}"
    );
    // Descriptions align with built-ins (one row each), measured in display
    // columns: the `→` marker is one column but three bytes.
    let desc_column = |text: &str| {
        let at = text
            .find("1.5x")
            .or_else(|| text.find("The fastest"))
            .expect("a tier description");
        cols(&text[..at])
    };
    assert_eq!(desc_column(fast), desc_column(ultra_fast));
    assert_eq!(desc_column(fast), MENU_DESC_COL);
    // /ultrafast (the second tier row) is selected: marked, lit, and inside
    // the scrolled window.
    let ultra = lines
        .iter()
        .find(|line| plain(line).starts_with("→ /ultrafast"))
        .expect("the selected tier should be marked and visible");
    assert!(
        wholly_highlighted(ultra),
        "a selected tier row lights up entirely"
    );
    // 查询能像筛普通命令一样筛到档位行。
    state.editor.input = TextArea::from_text("/ultra");
    state.command_menu = Some(zeroth_app::app::CommandMenu::new(0));
    let narrowed = command_entries(&command_menu_lines(&state, 100));
    assert_eq!(narrowed.len(), 1, "{narrowed:?}");
    assert!(narrowed[0].starts_with("→ /ultrafast"), "{narrowed:?}");
    // ……模型不列档位时就不显示，内置命令不受影响。
    state.set_speed(None);
    state.editor.input = TextArea::from_text("/");
    assert!(
        !command_entries(&command_menu_lines(&state, 100))
            .iter()
            .any(|entry| {
                let command = palette_command(entry).unwrap_or_default();
                command.starts_with("/fast") || command.starts_with("/ultrafast")
            }),
    );
}

#[test]
fn a_degenerate_width_ellipsizes_the_command_name() {
    // 宽度不足描述列时根本没有空间放描述；只显示标记和名字，名字以 `…`
    // 收到剩余宽度内——类似 `builtin` 的弹窗形状（`/statuslin…`）——而不是
    // 在缓冲区边缘被硬切。
    let lines = command_menu_lines(&palette("/settings", 0), 7);
    let text = plain(&lines[0]);
    assert_eq!(text, "→ /set…");
    assert!(cols(text.trim_end()) <= 7, "{text:?}");
}

#[test]
fn wrapped_continuation_rows_share_the_selection_colour() {
    // 整条高亮行都点亮为青色——包括续行，这样换行的选中描述读起来仍是
    // 一个条目。（它下方的暗色计数不属于该条目。）
    let state = palette("/copy", 0);
    let lines = command_menu_lines(&state, 40);
    let (_counter, lines) = lines.split_last().expect("the entry and its counter");
    assert!(lines.len() > 1, "the description wrapped: {lines:?}");
    for line in lines {
        assert!(
            wholly_highlighted(line),
            "a wrapped entry should light up as one: {line:?}"
        );
    }
}

#[test]
fn command_menu_lines_paint_name_and_description() {
    let texts = trimmed_rows(&command_menu_lines(&palette("/", 0), 60));
    assert!(any_contains(&texts, "/clear"), "{texts:?}");
    assert!(any_contains(&texts, "Clear the conversation"), "{texts:?}");
}

/// `true` when one of `rows` contains `needle`.
fn any_contains(rows: &[String], needle: &str) -> bool {
    rows.iter().any(|row| row.contains(needle))
}

#[test]
fn every_description_starts_in_one_column() {
    // Marker (or its spacer) and name are padded to a fixed width, so the
    // description begins at the same column whatever the command length or
    // selection; continuation rows indent to that column too. The description
    // is the row's last span (the counter sits below, under the name column).
    let painted = command_menu_lines(&palette("/", 0), 60);
    let (_counter, entries) = painted.split_last().expect("entries and a counter");
    for row in entries {
        let (_description, leading) = row.spans.split_last().expect("a non-empty row");
        let width_before: usize = leading.iter().map(|span| cols(span.content.as_ref())).sum();
        assert_eq!(
            width_before,
            MENU_DESC_COL,
            "description column for {:?}",
            plain(row)
        );
    }
}

#[test]
fn command_menu_shows_a_placeholder_when_nothing_matches() {
    let texts = trimmed_rows(&command_menu_lines(&palette("/zzz", 0), 60));
    assert_eq!(texts.len(), 1, "one placeholder row");
    assert!(
        texts[0].to_lowercase().contains("no matching"),
        "unexpected placeholder: {texts:?}"
    );
}

#[test]
fn the_palette_marks_the_selection_with_an_arrow() {
    // The marker shared with the `@` and `$` pickers
    // (`docs/input/file-search.md`): the highlighted command begins with `→ `
    // and every other row holds the same width in spaces, so names share one
    // column and the selection survives a monochrome terminal or a screenshot
    // where cyan alone tells nothing.
    let lines = command_menu_lines(&palette("/", 1), 80);
    let texts: Vec<String> = lines[..MENU_MAX_COMMANDS].iter().map(plain).collect();
    assert!(texts[1].starts_with("→ /copy "), "{texts:?}");
    for (index, text) in texts.iter().enumerate() {
        if index != 1 {
            assert!(text.starts_with("  /"), "row {index} is inset: {text:?}");
        }
    }
    // The marker borrows the row's colour; the name beside it stays bold.
    let highlighted = &lines[1];
    assert_eq!(highlighted.spans[0].content, MENU_MARKER);
    assert_eq!(
        highlighted.spans[0].style.fg,
        Some(menu_selected_color()),
        "the arrow should wear the selection colour"
    );
    assert_eq!(highlighted.spans[1].content, "/copy");
    assert!(
        highlighted.spans[1]
            .style
            .add_modifier
            .contains(Modifier::BOLD),
        "the name should stay bold"
    );
    assert_eq!(lines[0].spans[0].content, MENU_INDENT);
}

#[test]
fn the_palette_moves_the_arrow_with_the_selection() {
    // 恰好一行带标记，且就是高亮行——窗口在其下滚动，箭头绝不会搁浅在
    // 别的行上。
    let len = palette("/", 0).commands().len();
    for selected in 0..len {
        let lines = command_menu_lines(&palette("/", selected), 80);
        let arrows: Vec<usize> = lines
            .iter()
            .enumerate()
            .filter(|(_, l)| plain(l).starts_with(MENU_MARKER))
            .map(|(i, _)| i)
            .collect();
        assert_eq!(arrows, [selected_row_index(&lines)], "selection {selected}");
    }
}

#[test]
fn placeholder_rows_share_the_band_text_column() {
    // Everything below the input box starts at the marker column. A placeholder
    // therefore appears where a name would sit, never in the marker's slot
    // (the same rule as `/model`'s `  No matching models`).
    let commands = command_menu_lines(&palette("/zzz", 0), 60);
    assert_eq!(
        plain(&commands[0]),
        format!("{MENU_INDENT}No matching commands"),
        "command placeholder"
    );

    let mut state = file_picker("zz", vec![], 0);
    let search = state.overlays.file_search.as_mut().expect("open");
    search.waiting = true;
    assert_eq!(
        plain(&file_menu_lines(&state, 60)[0]),
        format!("{MENU_INDENT}Searching…"),
        "searching placeholder"
    );
    state.overlays.file_search.as_mut().expect("open").waiting = false;
    assert_eq!(
        plain(&file_menu_lines(&state, 60)[0]),
        format!("{MENU_INDENT}No matching files"),
        "file placeholder"
    );

    let skills = skill_menu_lines(&skill_app("$zzz", 0), 60);
    assert_eq!(
        plain(&skills[0]),
        format!("{MENU_INDENT}No matching skills"),
        "skill placeholder"
    );
}

#[test]
fn render_live_draws_the_command_menu_above_the_box() {
    let state = palette("/", 0);
    let menu = menu_rows(&state, 60);
    let h = live_height(&state.editor.input, 60, 40, false, 0, 0, 0, 0, menu, 0, 0);
    let mut buf = buffer(60, h);
    render_live(buf.area, &mut buf, &state);
    let rows: Vec<String> = (0..h).map(|y| row(&buf, y, 60)).collect();
    let all = rows.join("\n");
    assert!(all.contains("/clear"), "menu rendered: {all:?}");
    let menu_row = rows
        .iter()
        .position(|r| r.contains("/clear"))
        .expect("the menu row");
    let prompt_row = rows
        .iter()
        .position(|r| r.contains('❯'))
        .expect("the prompt row");
    assert!(
        menu_row < prompt_row,
        "the menu sits above the box: {rows:#?}"
    );
}

#[test]
fn cursor_stays_in_the_box_when_the_palette_opens() {
    // 面板现在开在 box 上方；live region 向上长，box 底边不动，光标也不动。
    let mut state = App::new();
    state.editor.input = TextArea::from_text("/");
    let screen_h = 24;
    let closed_h = live_height(
        &TextArea::from_text("/"),
        40,
        screen_h,
        false,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
    );
    let closed_area = Rect::new(0, screen_h - closed_h, 40, closed_h);
    let closed = cursor_position(closed_area, &state);
    state.command_menu = Some(zeroth_app::app::CommandMenu::new(0));
    let menu = menu_rows(&state, 40);
    let open_h = live_height(
        &TextArea::from_text("/"),
        40,
        screen_h,
        false,
        0,
        0,
        0,
        0,
        menu,
        0,
        0,
    );
    let open_area = Rect::new(0, screen_h - open_h, 40, open_h);
    let open = cursor_position(open_area, &state);
    assert_eq!(open, closed, "cursor unchanged when the menu opens");
}

// --- `?` 快捷键条带（docs/ui/shortcuts.md） ---

/// 条带测试扫描的每个终端宽度：从窄于一列竖排，到超宽窗格。
const BAND_WIDTHS: std::ops::RangeInclusive<u16> = 20..=260;

/// esc 条目会在这些 `(turn_active, can_backtrack)` 状态间切换——也包含
/// 既有运行中回合并有可编辑内容的情形（以回合优先）。
const BAND_STATES: [(bool, bool); 4] = [(false, false), (true, false), (false, true), (true, true)];

/// 完整布局的条带，没有终端高度去裁剪它。
fn shortcut_band(turn_active: bool, can_backtrack: bool, width: u16) -> Vec<Line<'static>> {
    shortcuts_lines(turn_active, can_backtrack, width, u16::MAX)
}

/// Key spans only: `(start column, key text)` for each cell on a row.
fn key_cells(line: &Line<'_>) -> Vec<(usize, String)> {
    let mut cells = Vec::new();
    let mut column = 0;
    for span in &line.spans {
        if span.style.fg == Some(shortcuts_key_color()) {
            cells.push((column, span.content.to_string()));
        }
        column += cols(&span.content);
    }
    cells
}

/// Item `(column, text)` pairs on a band row, read back from span styles, so a
/// gutter or a `… +N more` row yields none.
fn band_items(line: &Line) -> Vec<(usize, String)> {
    keys_at(line)
}

/// The first width in [`BAND_WIDTHS`] where the band satisfies `test`.
fn minimum_width(test: impl Fn(u16) -> bool) -> u16 {
    BAND_WIDTHS
        .clone()
        .find(|&width| test(width))
        .unwrap_or_else(|| panic!("every width in {BAND_WIDTHS:?} fails"))
}

/// 只取某一行条目从左到右的文字。
fn band_labels(line: &Line) -> Vec<String> {
    band_items(line).into_iter().map(|(_, text)| text).collect()
}

/// 空闲条带中 `shortcuts()[i]` 的展示形态。
fn item_text(i: usize) -> String {
    let (key, label) = shortcuts()[i];
    format!("{key}{label}")
}

/// `width` 下条带任意一行、任意上下文状态中，相邻条目之间的最窄空隙——
/// 即槽距；某一列最宽的条目之后恰好有这么宽。
fn gutter_width(width: u16) -> usize {
    BAND_STATES
        .iter()
        .flat_map(|&(active, backtrack)| shortcut_band(active, backtrack, width))
        .flat_map(|line| {
            let cells = band_items(&line);
            cells
                .windows(2)
                .map(|neighbours| neighbours[1].0 - (neighbours[0].0 + cols(&neighbours[0].1)))
                .collect::<Vec<_>>()
        })
        .min()
        .expect("a row with two entries")
}

#[test]
fn shortcuts_rows_is_zero_closed_and_counts_the_band_open() {
    let mut state = App::new();
    assert_eq!(shortcuts_rows(&state, 80), 0);
    state.shortcuts_open = true;
    assert_eq!(
        usize::from(shortcuts_rows(&state, 80)),
        shortcuts().len().div_ceil(3),
        "three columns at 80 — six rows, where the two-column grid took more"
    );
    for width in BAND_WIDTHS {
        assert_eq!(
            usize::from(shortcuts_rows(&state, width)),
            shortcut_band(false, false, width).len(),
            "the reserved rows are the built rows at {width} columns"
        );
    }
}

#[test]
fn the_band_spends_a_wider_terminal_on_columns_not_rows() {
    // 报告指出：87 列时固定两列网格让行右侧三分之一空着，还在输入框下方
    // 花了八行。条带现在用尽可能多的列、保证每个条目完整，因此行数尽量
    // 少——(宽度, 列数, 行数)：
    let shape = |width| {
        let lines = shortcut_band(false, false, width);
        let columns = lines.iter().map(|l| band_items(l).len()).max();
        (columns.unwrap_or(0), lines.len())
    };
    let widths = [40u16, 50, 60, 80, 87, 100, 120, 140, 200, 260];
    let want_columns = [1usize, 2, 2, 3, 3, 4, 4, 5, 6, 6];
    let want_rows = [shortcuts().len(), 9, 9, 6, 6, 5, 5, 4, 3, 3];
    for (i, width) in widths.into_iter().enumerate() {
        assert_eq!(
            shape(width),
            (want_columns[i], want_rows[i]),
            "at {width} columns"
        );
    }
}

#[test]
fn the_band_never_outgrows_its_terminal_and_widening_never_costs_a_row() {
    // 一行一个条目是条带最窄的形态；从那宽度往上，任意上下文状态中都没有
    // 一行会超过终端宽度（否则绘制会在词中间截断），且更宽的终端绝不会比
    // 更窄的终端占用更多行。行数降到 SHORTCUTS_MIN_ROWS 的下限后，再宽也
    // 不再加列：六列三行已是一条带区，两行丝带则显得杂乱。
    let stack = BAND_STATES
        .iter()
        .flat_map(|&(turn_active, can_backtrack)| shortcut_band(turn_active, can_backtrack, 1))
        .map(|line| cols(&plain(&line)))
        .max()
        .expect("a stacked row");
    let mut previous = usize::MAX;
    for width in BAND_WIDTHS {
        let rows = shortcut_band(false, false, width).len();
        assert!(
            rows <= previous,
            "{width} columns need {rows} rows, more than {} columns",
            width - 1
        );
        assert!(
            rows >= SHORTCUTS_MIN_ROWS,
            "only {rows} rows at {width} columns"
        );
        previous = rows;
        if usize::from(width) < stack {
            continue;
        }
        for state in BAND_STATES {
            let (active, backtrack) = state;
            for line in shortcut_band(active, backtrack, width) {
                let painted = plain(&line);
                assert!(
                    cols(&painted) <= usize::from(width),
                    "{painted:?} overflows {width} columns"
                );
            }
        }
    }
}

#[test]
fn the_band_reads_down_each_column_in_the_bindings_order() {
    // 按列优先排列，类似 `ls`：顺着列往下读就是顺着列表读，因此
    // shortcuts() 的顺序就是每列的内容——80 列时依次是输入区的符号与历史、
    // 编辑与运行中的回合、各种视图与模式，最后是退出方式。
    let lines = shortcut_band(false, false, 80);
    let rows = lines.len();
    assert_eq!(rows, 6);
    for (r, line) in lines.iter().enumerate() {
        let want: Vec<String> = (0..3).map(|c| item_text(c * rows + r)).collect();
        assert_eq!(band_labels(line), want, "row {r}");
    }
    assert_eq!(
        band_labels(&lines[0]).join("|"),
        "/ for commands|shift+enter for newline|ctrl+o for transcript"
    );
}

#[test]
fn an_uneven_split_shortens_the_last_columns() {
    // Eighteen bindings over four columns come out 5, 5, 4, 4: the empty cells
    // collect at the lower right rather than leaving two-row stubs.
    let lines = shortcut_band(false, false, 120);
    let counts = lines
        .iter()
        .map(|line| band_items(line).len())
        .collect::<Vec<_>>();
    assert_eq!(counts, [4, 4, 4, 4, 2]);
    assert_eq!(band_labels(&lines[4]), [item_text(4), item_text(9)]);
}

#[test]
fn the_band_lists_every_binding_once_down_its_columns_at_every_width() {
    // 无论六列还是一列、完整措辞还是简写——按列从下往上、从左到右读条带，
    // 恰好把 shortcuts() 读一遍：不能因为除不尽而漏掉或重复任何绑定，也
    // 不能有条目错列。布局测试钉住特定宽度的形状；这里钉住扫描过的每个
    // 宽度下的内容。
    let keys: Vec<&str> = shortcuts().iter().map(|&(key, _)| key).collect();
    for width in BAND_WIDTHS {
        let mut cells: Vec<(usize, usize, String)> = Vec::new();
        for (row, line) in shortcut_band(false, false, width).iter().enumerate() {
            cells.extend(
                key_cells(line)
                    .into_iter()
                    .map(|(col, key)| (col, row, key)),
            );
        }
        cells.sort();
        let read: Vec<&str> = cells.iter().map(|(_, _, key)| key.as_str()).collect();
        assert_eq!(read, keys, "at {width} columns");
    }
}

#[test]
fn the_columns_hold_still_and_keep_a_gutter_in_every_state() {
    // esc 条目会随上下文换文字（回合中是 ` to interrupt`，空闲且有可编辑
    // 内容时是 `esc esc` 编辑提示），而打开条带时开始的回合不能让后面的列
    // 滑动：一列的宽度取该列所有条目可能出现的最宽文字。同一行相邻条目
    // 之间始终至少有 SHORTCUTS_MIN_GUTTER 个空列——再少就会把两个条目读成
    // 连成一行的文字。
    for width in BAND_WIDTHS {
        let starts = |turn_active, can_backtrack| -> Vec<Vec<usize>> {
            shortcut_band(turn_active, can_backtrack, width)
                .iter()
                .map(|line| band_items(line).iter().map(|(col, _)| *col).collect())
                .collect()
        };
        let idle = starts(false, false);
        for (turn_active, can_backtrack) in BAND_STATES {
            assert_eq!(
                starts(turn_active, can_backtrack),
                idle,
                "the columns moved at {width} (turn_active={turn_active}, can_backtrack={can_backtrack})"
            );
            for line in shortcut_band(turn_active, can_backtrack, width) {
                for pair in band_items(&line).windows(2) {
                    let (left, right) = (&pair[0], &pair[1]);
                    let spare = right.0 - (left.0 + cols(&left.1));
                    assert!(
                        spare >= SHORTCUTS_MIN_GUTTER,
                        "only {spare} spare columns at {width}: {:?}",
                        plain(&line)
                    );
                }
            }
        }
    }
}

/// Widest row the band paints in any state at `width`.
fn stacked_width(width: u16) -> usize {
    BAND_STATES
        .iter()
        .flat_map(|&(active, backtrack)| shortcut_band(active, backtrack, width))
        .map(|line| cols(&plain(&line)))
        .max()
        .expect("a stacked row")
}

#[test]
fn spare_width_widens_the_gutters_up_to_a_cap() {
    // 一种布局从“各列按最窄槽距所需宽度”起就能放下；多出来的列宽均分给
    // 槽距，于是条带铺满整行而不在右侧留白——但最多到
    // SHORTCUTS_MAX_GUTTER，再宽终端也不移动条带，免得把列撒得满屏都是。
    let three = minimum_width(|w| shortcut_band(false, false, w).len() == 6);
    assert_eq!(gutter_width(three), SHORTCUTS_MIN_GUTTER, "at {three}");
    assert_eq!(
        gutter_width(three + 2),
        SHORTCUTS_MIN_GUTTER + 1,
        "one more column per gutter"
    );
    assert_eq!(
        gutter_width(87),
        SHORTCUTS_MAX_GUTTER,
        "the reported terminal"
    );
    assert_eq!(gutter_width(200), SHORTCUTS_MAX_GUTTER, "capped");
    // 报告中的 87 列下，条带横贯整行。
    let widest = shortcut_band(false, false, 87)
        .iter()
        .map(|line| cols(&plain(line)))
        .max()
        .expect("a band row");
    assert!(widest >= 85, "the band stops at column {widest} of 87");
}

#[test]
fn a_narrow_terminal_drops_the_connectives_to_keep_two_columns() {
    // 完整措辞的两列需要 53 列。低于此宽，条带会堆成十八行——在 51x24
    // 窗格里会把成形回复的预览挤出流式条（`smoke.sh` Phase 99）——所以
    // 先把每个标签里的 `for`/`to` 去掉（`/ commands`、
    // `ctrl+r search history`），两列九行因此缩到 46 列。只要能放进两列，
    // 完整措辞立刻恢复。
    let full = minimum_width(|w| {
        let lines = shortcut_band(false, false, w);
        lines.len() < shortcuts().len() && plain(&lines[0]).starts_with("  / for commands")
    });
    assert_eq!(full, 53, "two columns, full wording");
    let terse = minimum_width(|w| shortcut_band(false, false, w).len() < shortcuts().len());
    assert_eq!(terse, 46, "two columns, terse wording");
    let lines = shortcut_band(false, false, 50);
    assert_eq!(lines.len(), 9, "nine rows at fifty columns");
    assert_eq!(
        band_labels(&lines[0]),
        ["/ commands", "tab queue next turn"]
    );
    assert_eq!(
        band_labels(&lines[8]),
        ["ctrl+w/u/k kill text", "ctrl+c quit"]
    );
    for (row, line) in lines.iter().enumerate() {
        for text in band_labels(line) {
            assert!(
                !text.split(' ').any(|word| word == "for" || word == "to"),
                "row {row} kept a connective: {text:?}"
            );
        }
    }
    // Context-dependent wording shortens identically.
    let busy: String = shortcut_band(true, false, 50).iter().map(plain).collect();
    assert!(busy.contains("esc interrupt"), "{busy:?}");
    let backtracking: String = shortcut_band(false, true, 50).iter().map(plain).collect();
    assert!(
        backtracking.contains("esc esc edit previous"),
        "{backtracking:?}"
    );
}

#[test]
fn every_label_opens_with_a_connective_the_terse_wording_drops() {
    // The short form is each label minus its leading ` for` / ` to`, so every
    // label — the esc row's alternate states included — must open with one of
    // them and still carry text after it.
    let alternates = [shortcuts_interrupt(), shortcuts_backtrack()];
    let labels = shortcuts()
        .iter()
        .map(|&(key, label)| (key, label))
        .chain(alternates.iter().map(|&(key, label)| (key, label)));
    for (key, label) in labels {
        let opens = label.starts_with(" for ") || label.starts_with(" to ");
        assert!(opens, "{key}{label:?} opens with no connective");
        assert!(
            !label
                .trim_start_matches(" for ")
                .trim_start_matches(" to ")
                .is_empty(),
            "{key}{label:?} has nothing after its connective"
        );
    }
}

#[test]
fn a_narrower_terminal_stacks_the_shortcuts_in_one_column() {
    // 低于简写两列所需宽度时，条带按顺序、用完整措辞一行一个条目——反正
    // 单列占的行数一样——每行仍带内缩：更高，但不会有词被截断；过去的
    // 固定第二列就曾被绘制裁剪从词中间切断。
    let texts: Vec<String> = shortcut_band(false, false, 45).iter().map(plain).collect();
    let expected: Vec<String> = (0..shortcuts().len())
        .map(|i| format!("{MENU_INDENT}{}", item_text(i)))
        .collect();
    assert_eq!(texts, expected, "one entry per row, in order");
    // 上下文切换同样适用于竖排条带。
    let busy: Vec<String> = shortcut_band(true, false, 45).iter().map(plain).collect();
    assert!(
        busy.contains(&format!("{MENU_INDENT}esc to interrupt")),
        "{busy:#?}"
    );
    // 窄到连完整措辞的一列都放不下时，简写还能再往下撑几个列宽，保住每个
    // 条目的完整。
    let full_stack = stacked_width(45);
    assert_eq!(full_stack, 27, "the inset and the widest full entry");
    let narrow = shortcut_band(false, false, 26);
    assert_eq!(narrow.len(), shortcuts().len());
    assert_eq!(plain(&narrow[0]), format!("{MENU_INDENT}/ commands"));
    for line in &narrow {
        assert!(
            cols(&plain(line)) <= 26,
            "{:?} cannot fit 26 columns",
            plain(line)
        );
    }
}

#[test]
fn the_shortcuts_band_is_inset_to_the_bands_text_column() {
    // The band occupies the footer's slot, so its grid starts where the footer
    // row does — two columns in, the same column palette and picker names
    // reach after the marker. The inset is plain white space, wearing neither
    // the key nor the label colour.
    let indent = cols(MENU_INDENT);
    assert_eq!(indent, cols(FOOTER_INDENT), "the bands share an inset");
    for width in [40, 50, 80, 120, 200] {
        for state in BAND_STATES {
            let (active, backtrack) = state;
            for line in shortcut_band(active, backtrack, width) {
                let inset = &line.spans[0];
                assert_eq!(inset.content, MENU_INDENT, "{width}: {:?}", plain(&line));
                assert_eq!(inset.style, Style::default(), "{width}: {inset:?}");
                assert!(
                    !line.spans[1].content.starts_with(' '),
                    "{width}: a key begins its own cell: {:?}",
                    line.spans[1].content
                );
            }
        }
    }
    let texts: Vec<String> = shortcut_band(false, false, 80).iter().map(plain).collect();
    assert!(
        texts[0].starts_with("  / for commands "),
        "the first cell after the inset: {texts:?}"
    );
}

#[test]
fn shortcut_keys_are_cyan_and_labels_dim() {
    // Span layout repeats [inset, key, label, (gap, key, label)…]. Keys take
    // the cyan key colour, labels the dim text colour, and gaps stay blank
    // with no style — at every width and in every column.
    for width in [26, 40, 50, 80, 120, 200] {
        for line in shortcut_band(false, false, width) {
            for (index, span) in line.spans.iter().enumerate().skip(1) {
                match (index - 1) % 3 {
                    0 => assert_eq!(
                        span.style.fg,
                        Some(shortcuts_key_color()),
                        "width {width}: {span:?}"
                    ),
                    1 => assert_eq!(
                        span.style.fg,
                        Some(shortcuts_text_color()),
                        "width {width}: {span:?}"
                    ),
                    _ => {
                        assert!(
                            span.content.trim().is_empty(),
                            "width {width}: a gap should be blank: {span:?}"
                        );
                        assert_eq!(span.style, Style::default(), "width {width}: {span:?}");
                    }
                }
            }
        }
    }
}

#[test]
fn the_band_lists_every_binding_the_composer_answers() {
    // 每个条目各出现一次，措辞如下：符号键（`@` 是文件选择器，
    // docs/input/file-search.md；`$` 是技能选择器，
    // docs/input/skill-mentions.md）、历史（docs/input/input-history.md、
    // docs/input/history-search.md）、编辑键（docs/input/shift-enter.md、
    // docs/input/image-paste.md、docs/input/textarea.md）、运行中的回合
    // （docs/input/queue.md 的 Tab 与 Alt+Up；docs/tools/background.md 的
    // Ctrl+B）、两个视图、思考与权限模式（docs/providers/reasoning.md、
    // docs/state/permissions.md），以及退出方式。
    let all: String = shortcut_band(false, false, 80)
        .iter()
        .map(plain)
        .collect::<Vec<_>>()
        .join("\n");
    // (key, connective, rest) — the band says "{key} {connective} {rest}".
    let bindings = [
        ("/", "for", "commands"),
        ("!", "for", "shell command"),
        ("@", "for", "file paths"),
        ("$", "for", "skills"),
        ("↑", "for", "input history"),
        ("ctrl+r", "to", "search history"),
        ("shift+enter", "for", "newline"),
        ("ctrl+v", "for", "image paste"),
        ("ctrl+w/u/k", "to", "kill text"),
        ("tab", "to", "queue next turn"),
        ("alt+↑", "to", "edit queue"),
        ("ctrl+b", "to", "background"),
        ("ctrl+o", "for", "transcript"),
        ("ctrl+d", "for", "llm context"),
        ("ctrl+t", "to", "cycle thinking"),
        ("shift+tab", "for", "permissions"),
        ("esc", "to", "quit"),
        ("ctrl+c", "to", "quit"),
    ];
    for (key, connector, rest) in bindings {
        let entry = format!("{key} {connector} {rest}");
        assert_eq!(
            all.matches(&entry).count(),
            1,
            "{entry:?} should appear once in: {all}"
        );
    }
    assert_eq!(shortcuts().len(), bindings.len(), "and nothing else");
}

#[test]
fn shortcuts_lines_flip_the_esc_entry_while_a_turn_runs() {
    // `builtin` 的退出条目随上下文变化：任务运行时显示 “to interrupt”。
    // 我们的 Esc 条目也照此翻转。
    let idle: String = shortcut_band(false, false, 80).iter().map(plain).collect();
    let busy: String = shortcut_band(true, false, 80).iter().map(plain).collect();
    assert!(idle.contains("esc to quit"), "{idle:?}");
    assert!(busy.contains("esc to interrupt"), "{busy:?}");
    assert!(!busy.contains("esc to quit"), "{busy:?}");
}

#[test]
fn a_band_cut_short_ends_on_a_count_of_what_it_hid() {
    // 终端太矮、放不下整条带时，绘制拿到的行数少于条带请求的行数。与其
    // 不声不响丢掉最后的条目（其中还有退出方式），不如显示放得下的行，并
    // 在最后一行暗色文字里说明其余数量。
    let whole: Vec<String> = shortcut_band(false, false, 40).iter().map(plain).collect();
    assert_eq!(whole.len(), shortcuts().len());
    let cut = shortcuts_lines(false, false, 40, 7);
    let texts: Vec<String> = cut.iter().map(plain).collect();
    assert_eq!(texts.len(), 7);
    assert_eq!(texts[..6], whole[..6]);
    assert_eq!(texts[6], format!("{MENU_INDENT}… +12 more"));
    let marker = cut[6].spans.last().expect("the marker");
    assert_eq!(marker.style.fg, Some(shortcuts_text_color()));
    // 多列条带会把它裁掉的行上的每个条目都计入数量。
    let cut = shortcuts_lines(false, false, 80, 4);
    assert_eq!(cut.len(), 4);
    assert_eq!(plain(&cut[3]), format!("{MENU_INDENT}… +9 more"));
    // 放得下整条带就显示整条带；没有空间就什么都不显示；只剩一行时只
    // 显示计数。
    assert_eq!(
        shortcuts_lines(false, false, 80, 6),
        shortcut_band(false, false, 80)
    );
    assert!(shortcuts_lines(false, false, 80, 0).is_empty());
    let one = shortcuts_lines(false, false, 80, 1);
    assert_eq!(one.len(), 1);
    assert_eq!(
        plain(&one[0]),
        format!("{MENU_INDENT}… +{} more", shortcuts().len())
    );
}

#[test]
fn render_live_cuts_the_band_to_the_rows_a_short_terminal_leaves() {
    // 40×10：条带索要全部十八行，区域被夹到十行，输入区保住三行，条带
    // 绘制剩下的七行——六个条目加上其余十二个的计数——而不是让列表底部
    // 被裁掉。
    let mut state = App::new();
    state.shortcuts_open = true;
    let ask = shortcuts_rows(&state, 40);
    assert_eq!(usize::from(ask), shortcuts().len());
    let h = live_height(&state.editor.input, 40, 10, false, 0, 0, 0, 0, ask, 0, 0);
    assert_eq!(h, 10, "the region is clamped to the terminal");
    let mut buf = buffer(40, h);
    render_live(buf.area, &mut buf, &state);
    let rows: Vec<String> = (0..h).map(|y| row(&buf, y, 40)).collect();
    let all = rows.join("\n");
    assert_eq!(
        rows[usize::from(h) - 2].trim_end(),
        "❯",
        "the composer's prompt row stays at the bottom: {rows:#?}"
    );
    assert!(all.contains("  / for commands"), "the band's head: {all:?}");
    assert!(
        all.contains("  ctrl+r to search history"),
        "the band's tail: {all:?}"
    );
    assert!(all.contains("  … +12 more"), "the band's counter: {all:?}");
}

#[test]
fn render_live_paints_the_stacked_band_on_a_narrow_terminal() {
    // 区域预留竖排条带的行数，绘制以同一宽度构建条带——于是最后一个条目
    // 正好落在最后一行。
    let mut state = App::new();
    state.shortcuts_open = true;
    let band_rows = shortcuts_rows(&state, 40);
    assert_eq!(
        usize::from(band_rows),
        shortcuts().len(),
        "stacked at 40 columns"
    );
    let h = live_height(
        &state.editor.input,
        40,
        30,
        false,
        0,
        0,
        0,
        0,
        band_rows,
        0,
        0,
    );
    let mut buf = buffer(40, h);
    render_live(buf.area, &mut buf, &state);
    let rows: Vec<String> = (0..h).map(|y| row(&buf, y, 40)).collect();
    let band_top = rows
        .iter()
        .position(|r| r.contains("for commands"))
        .expect("the band's first entry");
    let band_bottom = rows
        .iter()
        .position(|r| r.contains("ctrl+c to quit"))
        .expect("the band's last entry");
    let prompt = rows
        .iter()
        .position(|r| r.contains('❯'))
        .expect("the prompt row");
    assert_eq!(band_top, 0, "the band starts at the region's first row");
    assert!(
        band_bottom < prompt,
        "the band sits above the box: {rows:#?}"
    );
}

#[test]
fn live_height_adds_the_shortcuts_band() {
    let mut state = App::new();
    state.shortcuts_open = true;
    let closed = live_height(&state.editor.input, 40, 24, false, 0, 0, 0, 0, 0, 0, 0);
    let open = live_height(
        &state.editor.input,
        40,
        24,
        false,
        0,
        0,
        0,
        0,
        shortcuts_rows(&state, 40),
        0,
        0,
    );
    assert_eq!(open, closed + shortcuts_rows(&state, 40));
}

/// Index of the first row containing `needle`.
fn row_index(rows: &[String], needle: &str) -> usize {
    rows.iter()
        .position(|row| row.contains(needle))
        .unwrap_or_else(|| panic!("no row mentions {needle:?}: {rows:?}"))
}

/// The painted screen as one string.
fn screen_text(buf: &Buffer, height: u16, width: u16) -> String {
    (0..height)
        .map(|y| row(buf, y, width))
        .collect::<Vec<_>>()
        .join("\n")
}

/// First column of `needle` in `text`, measured in display cells.
fn column_of(text: &str, needle: &str) -> usize {
    cols(&text[..text.find(needle).expect("needle in row")])
}

#[test]
fn render_live_draws_the_shortcuts_band_above_the_box() {
    let mut state = App::new();
    state.shortcuts_open = true;
    let h = live_height(
        &state.editor.input,
        80,
        24,
        false,
        0,
        0,
        0,
        0,
        shortcuts_rows(&state, 80),
        0,
        0,
    );
    let mut buf = buffer(80, h);
    render_live(buf.area, &mut buf, &state);
    let rows: Vec<String> = (0..h).map(|y| row(&buf, y, 80)).collect();
    let all = rows.join("\n");
    assert!(all.contains("  / for commands"), "band rendered: {all:?}");
    let band_at = row_index(&rows, "for commands");
    let prompt_at = row_index(&rows, "❯");
    assert!(
        band_at < prompt_at,
        "the shortcuts band sits above the box: {rows:#?}"
    );
}

#[test]
fn cursor_stays_in_the_box_when_the_shortcuts_band_opens() {
    let mut state = App::new();
    let screen_h = 24;
    let closed_h = live_height(
        &state.editor.input,
        40,
        screen_h,
        false,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
    );
    let closed_area = Rect::new(0, screen_h - closed_h, 40, closed_h);
    let closed = cursor_position(closed_area, &state);
    state.shortcuts_open = true;
    let open_h = live_height(
        &state.editor.input,
        40,
        screen_h,
        false,
        0,
        0,
        0,
        0,
        shortcuts_rows(&state, 40),
        0,
        0,
    );
    let open_area = Rect::new(0, screen_h - open_h, 40, open_h);
    let open = cursor_position(open_area, &state);
    assert_eq!(open, closed, "cursor unchanged when the band opens");
}

#[test]
fn the_queue_and_the_shortcuts_band_show_in_their_own_slots() {
    // 队列在流式条里（输入框上方）；快捷键条带在它下方——两个独立槽位，
    // 同时可见。
    let mut state = App::new();
    state.begin_stream();
    state.shortcuts_open = true;
    state.composer.queued.push_back(batch(&["world"]));
    let q = queued_rows(&state, 80);
    let h = live_height(
        &state.editor.input,
        80,
        24,
        true,
        1,
        0,
        q,
        0,
        shortcuts_rows(&state, 80),
        0,
        0,
    );
    let mut buf = buffer(80, h);
    render_live(buf.area, &mut buf, &state);
    let rows: Vec<String> = (0..h).map(|y| row(&buf, y, 80)).collect();
    let rule_at = row_index(&rows, "─");
    let queue_at = row_index(&rows, "❯ world");
    let band_at = row_index(&rows, "for commands");
    assert!(queue_at < rule_at, "queue above the box: {rows:?}");
    assert!(band_at < rule_at, "shortcuts above the box too: {rows:?}");
}

#[test]
fn the_palette_keeps_the_footer() {
    let mut state = palette("/", 0);
    state.set_session_info("dummy_model_name", "~/zeroth");
    let band = menu_rows(&state, 60);
    let h = live_height(
        &state.editor.input,
        60,
        24,
        false,
        0,
        0,
        0,
        0,
        band,
        footer_rows(&state, band),
        0,
    );
    let mut buf = buffer(60, h);
    render_live(buf.area, &mut buf, &state);
    let all = screen_text(&buf, h, 60);
    assert!(all.contains("/clear"), "palette shown: {all:?}");
    assert!(
        all.contains("dummy_model_name"),
        "the footer keeps its row under the box: {all:?}"
    );
}

#[test]
fn file_menu_rows_counts_closed_placeholder_and_capped_matches() {
    let many: Vec<_> = (0..12).map(|i| file_match(&format!("d/f{i}.rs"))).collect();
    let cases = [
        (App::new(), 0usize, "closed"),
        (file_picker("a", vec![], 0), 1, "one placeholder row"),
        (
            file_picker("f", many, 0),
            usize::from(FILE_MENU_MAX_ROWS) + 1,
            "five files plus the counter",
        ),
    ];
    for (state, want, what) in cases {
        assert_eq!(file_menu_rows(&state, 80), want as u16, "{what}");
    }
}

#[test]
fn file_menu_rows_equals_the_painted_lines_at_every_width() {
    // 预留条带高度**就是**构建出的行数——沿用调色板的规则——因此随宽度
    // 出现或消失的计数，绝不会被画进未预留的行。
    for width in 1..=120u16 {
        let mut searching = file_picker("a", vec![], 0);
        searching.overlays.file_search.as_mut().unwrap().waiting = true;
        for state in [
            file_app(30, 17),
            file_picker("ma", vec![file_match("src/main.rs")], 0),
            file_picker("zz", vec![], 0),
            searching,
        ] {
            assert_eq!(
                usize::from(file_menu_rows(&state, width)),
                file_menu_lines(&state, width).len(),
                "width {width}"
            );
        }
    }
}

#[test]
fn file_menu_lines_placeholder_is_searching_then_no_match() {
    let mut state = file_picker("a", vec![], 0);
    state.overlays.file_search.as_mut().unwrap().waiting = true;
    assert!(plain(&file_menu_lines(&state, 40)[0]).contains("Searching"));
    state.overlays.file_search.as_mut().unwrap().waiting = false;
    assert!(plain(&file_menu_lines(&state, 40)[0]).contains("No matching files"));
    // 还没有可计数的内容，或没有匹配：占位行独自存在，下方不带计数。
    assert_eq!(file_menu_lines(&state, 40).len(), 1);
}

#[test]
fn file_menu_lines_lists_names_with_the_selection_highlighted() {
    let state = file_picker(
        "ma",
        vec![file_match("src/main.rs"), file_match("READ.md")],
        1,
    );
    let lines = file_menu_lines(&state, 40);
    assert_eq!(lines.len(), 3, "two entries and a counter: {lines:?}");
    assert_eq!(plain(&lines[2]), band_counter_label(1, 2));
    // Each row shows the basename with its parent beside it (`./` at the
    // root), never the raw path as one blob.
    let main = plain(&lines[0]);
    let readme = plain(&lines[1]);
    assert!(
        main.contains("main.rs") && main.contains("src/"),
        "{main:?}"
    );
    assert!(
        readme.contains("READ.md") && readme.contains("./"),
        "{readme:?}"
    );
    // The selected entry (index 1) gets the arrow and the selection ink; quiet
    // rows are inset by the marker's width.
    assert!(readme.starts_with("→ "), "{readme:?}");
    assert!(main.starts_with("  "), "{main:?}");
    assert!(carries_highlight(&lines[1]), "the selection is lit");
    assert!(
        !carries_highlight(&lines[0]),
        "the other row stays unlit: {:?}",
        lines[0]
    );
}

#[test]
fn file_menu_rows_split_name_parent_and_kind_into_columns() {
    // 约定的观感——名字、父目录、类型按列对齐：
    //   → public      ./       …             Dir
    //     assets      public/  …             Dir
    //     cv.pdf      public/assets/ …       File
    let state = file_picker(
        "public",
        vec![
            file_match("public/"),
            file_match("public/assets/"),
            file_match("public/assets/cv.pdf"),
        ],
        0,
    );
    let texts: Vec<String> = file_menu_lines(&state, 80).iter().map(plain).collect();
    assert_eq!(texts.len(), 4, "three entries and a counter: {texts:?}");
    assert_eq!(texts[3], band_counter_label(0, 3));
    let firsts = ["→ public", "  assets", "  cv.pdf"];
    for (row, opening) in texts.iter().zip(firsts) {
        assert!(row.starts_with(opening), "{row:?} should open {opening:?}");
    }
    // Columns align by display width: the `→` marker occupies one column but
    // three bytes, so measure in cells.
    let parent_column = |row: &str| {
        column_of(
            row,
            if row.contains("cv.pdf") {
                "public/assets/"
            } else if row.contains("assets") {
                "public/"
            } else {
                "./"
            },
        )
    };
    // The parent column follows the widest visible name plus two spaces —
    // six-cell names here, so it opens at column ten.
    for row in &texts[..3] {
        assert_eq!(parent_column(row), 10, "{texts:?}");
    }
    // The kind column is pinned to the right edge (width − 6).
    for (row, kind) in texts[..3].iter().zip(["Dir", "Dir", "File"]) {
        assert_eq!(column_of(row, kind), 74, "{texts:?}");
    }
}

#[test]
fn file_menu_pins_the_kind_column_under_a_truncated_parent() {
    // 父目录若深于目录列，会被截断，好让类型列保持在宽度 − 6 处。
    let deep = format!("{}x.rs", "a/".repeat(30));
    let state = file_picker("x", vec![file_match(&deep)], 0);
    let texts: Vec<String> = file_menu_lines(&state, 40).iter().map(plain).collect();
    let before_kind = cols(&texts[0][..texts[0].find("File").expect("kind label")]);
    assert_eq!(before_kind, 34, "{texts:?}");
    assert!(cols(&texts[0]) <= 40, "row fits the width: {texts:?}");
}

#[test]
fn file_menu_degrades_to_marker_and_name_on_narrow_widths() {
    // 窄到放不下父目录/类型列 → 只留标记和名字。
    let state = file_picker("cv", vec![file_match("public/assets/cv.pdf")], 0);
    let texts: Vec<String> = file_menu_lines(&state, 12).iter().map(plain).collect();
    assert_eq!(texts[0].trim_end(), "→ cv.pdf", "{texts:?}");
}

/// 一个 state：打开的 `@` 选择器中有 `n` 个匹配，依次为 `f0.rs` …
/// `f{n-1}.rs`，高亮在 `selected`。
fn file_app(n: usize, selected: usize) -> App {
    let matches = (0..n).map(|i| file_match(&format!("f{i}.rs"))).collect();
    file_picker("f", matches, selected)
}

#[test]
fn the_file_picker_shows_five_files_over_a_counter() {
    // 沿用 `/` 调色板和 `$` 选择器的形状：一次最多五个文件——更长则滚动
    // ——下方是名字列里的暗色 `(n/total)` 计数，说明高亮的是哪个文件、
    // 共匹配多少。
    assert_eq!(FILE_MENU_MAX_ROWS, 5, "the requested cap");
    let lines = file_menu_lines(&file_app(30, 0), 80);
    let texts: Vec<String> = lines
        .iter()
        .map(|l| plain(l).trim_end().to_string())
        .collect();
    assert_eq!(texts.len(), 6, "five files and the counter: {texts:?}");
    assert!(texts[0].starts_with("→ f0.rs "), "{texts:?}");
    assert!(texts[4].starts_with("  f4.rs "), "{texts:?}");
    assert_eq!(texts[5], band_counter_label(0, 30));
    // 它描述列表而非供人选择：暗色，位于名字列，从不使用选中色。
    let counter = lines.last().expect("the counter row");
    assert_dim_counter(counter);
}

#[test]
fn the_file_counter_follows_the_highlight_and_counts_every_match() {
    // 总数是搜索返回的全部匹配，而不是屏幕上那五行：三十个文件时无论
    // 高亮在哪都读作 `(n/30)`，且高亮文件始终在窗口内。
    for selected in [0, 4, 5, 17, 29] {
        let lines = file_menu_lines(&file_app(30, selected), 80);
        assert_eq!(
            plain(lines.last().expect("the counter row")),
            band_counter_label(selected, 30),
            "selection {selected}"
        );
        let marked = format!("{MENU_MARKER}f{selected}.rs ");
        assert!(
            lines.iter().any(|l| plain(l).starts_with(&marked)),
            "selection {selected} is in the window: {lines:?}"
        );
    }
}

#[test]
fn the_file_picker_keeps_the_highlight_centered() {
    // `/` 调色板的窗口（`centered_window`），与 `$` 选择器一致：`→` 逐步
    // 走到五行中间，列表在其下滚动，只有列表耗尽时才滑到边缘。
    let selections = [0usize, 2, 3, 14, 27, 28, 29];
    let firsts = [0usize, 0, 1, 12, 25, 25, 25];
    let marked_rows = [0usize, 2, 2, 2, 2, 3, 4];
    for i in 0..selections.len() {
        let selected = selections[i];
        let (names, row) = band_slice(&file_menu_lines(&file_app(30, selected), 80));
        let want: Vec<String> = (firsts[i]..firsts[i] + 5)
            .map(|n| format!("f{n}.rs"))
            .collect();
        assert_eq!(names, want, "the window at selection {selected}");
        assert_eq!(
            row, marked_rows[i],
            "the marked row at selection {selected}"
        );
    }
}

#[test]
fn the_file_counter_is_left_out_where_the_width_cannot_hold_it() {
    // 计数被终端边缘截断会造成误读——三十个里的第一个会显示成 `(1/3`
    // ——所以窄到放不下完整计数时，条带宁可不显示，也不显示半截。
    let state = file_app(30, 0);
    let whole = u16::try_from(cols(&band_counter_label(0, 30))).expect("narrow");
    let fits = file_menu_lines(&state, whole);
    assert_eq!(plain(fits.last().expect("rows")), band_counter_label(0, 30));
    let narrow = file_menu_lines(&state, whole - 1);
    assert!(narrow.iter().all(|l| !plain(l).contains('(')), "{narrow:?}");
    assert_eq!(narrow.len(), usize::from(FILE_MENU_MAX_ROWS));
}

#[test]
fn the_file_counter_owns_up_to_a_walk_that_stopped_at_its_cap() {
    // 遍历被上限截断时只看到了工作区的一部分，所以总数只是下界：计数会
    // 如实标明，而不谎称列表就是全部——放不下时整个计数都不显示。
    let mut state = file_app(30, 0);
    state.overlays.file_search.as_mut().expect("open").truncated = true;
    let partial = format!("{MENU_INDENT}(1/30{FILE_MENU_PARTIAL_MARK})");
    let lines = file_menu_lines(&state, 80);
    assert_eq!(plain(lines.last().expect("the counter row")), partial);
    let whole = u16::try_from(cols(&partial)).expect("narrow");
    assert_eq!(file_menu_lines(&state, whole).len(), 6, "it fits exactly");
    let narrow = file_menu_lines(&state, whole - 1);
    assert_eq!(narrow.len(), 5, "no half-counter: {narrow:?}");
}

// ===== `$` 技能选择器条带（docs/input/skill-mentions.md） =====

/// 用于条带测试的一个已发现技能。
fn skill_meta(name: &str, description: &str) -> zeroth_model::skills::SkillMetadata {
    zeroth_model::skills::SkillMetadata {
        name: name.to_string(),
        description: description.to_string(),
        dir: std::path::PathBuf::from("/skills").join(name),
        path: std::path::PathBuf::from("/skills")
            .join(name)
            .join("SKILL.md"),
    }
}

/// 一个 state：输入区内容为 `text`（光标在末尾），技能选择器在
/// `selected` 打开，背后是两个演示技能。
fn skill_app(text: &str, selected: usize) -> App {
    let mut state = App::new();
    state.set_skills(vec![
        skill_meta(
            "dataviz",
            "Generate or edit charts for websites, games, and apps",
        ),
        skill_meta("linting", "Run the linter in house style"),
    ]);
    state.editor.input = TextArea::from_text(text);
    state.overlays.skill_picker = Some(zeroth_app::app::SkillPicker {
        selected,
        query: String::new(),
    });
    state
}

/// 一个 state：提供 `n` 个技能，依次为 `skill-0` … `skill-{n-1}`，输入区
/// 内容为 `text`，选择器在 `selected` 打开。
fn skill_app_many(text: &str, n: usize, selected: usize) -> App {
    let mut state = App::new();
    state.set_skills(
        (0..n)
            .map(|i| skill_meta(&format!("skill-{i}"), "d"))
            .collect(),
    );
    state.editor.input = TextArea::from_text(text);
    state.overlays.skill_picker = Some(zeroth_app::app::SkillPicker {
        selected,
        query: String::new(),
    });
    state
}

/// 选择器条带 `(n/total)` 计数行的纯文本（即 `/` 调色板的计数，输入框
/// 下方的选择器也共用）。
fn band_counter_label(selected: usize, total: usize) -> String {
    format!("{MENU_INDENT}({}/{total})", selected + 1)
}

#[test]
fn skill_menu_rows_counts_closed_placeholder_and_capped_matches() {
    let cases = [
        (App::new(), 0u16, "closed"),
        (skill_app("$zzz", 0), 1, "placeholder"),
        (
            skill_app_many("$", 12, 0),
            SKILL_MENU_MAX_ROWS + 1,
            "capped five + counter",
        ),
    ];
    for (state, want, what) in cases {
        assert_eq!(skill_menu_rows(&state, 80), want, "{what}");
    }
}

#[test]
fn the_skill_picker_shows_five_skills_over_a_counter() {
    // 沿用 `/` 调色板的形状：一次最多五个技能——更长则滚动——下方是名字列
    // 里的暗色 `(n/total)` 计数，说明高亮的是哪个技能、共匹配多少。
    assert_eq!(SKILL_MENU_MAX_ROWS, 5, "the requested cap");
    let lines = skill_menu_lines(&skill_app_many("$", 12, 0), 80);
    let texts = trimmed_rows(&lines);
    assert_eq!(texts.len(), 6, "five rows and the counter: {texts:?}");
    assert!(texts[0].starts_with("→ skill-0 "), "{texts:?}");
    assert!(texts[4].starts_with("  skill-4 "), "{texts:?}");
    assert_eq!(texts[5], band_counter_label(0, 12));
    assert_dim_counter(lines.last().expect("the counter row"));
}

#[test]
fn the_skill_counter_follows_the_highlight_and_counts_the_matches() {
    // 计数说明高亮的是第几个匹配（它始终在窗口内）、查询一共匹配多少——
    // 是查询的匹配数，而不是会话的技能数。
    for selected in [0, 4, 5, 11] {
        let lines = skill_menu_lines(&skill_app_many("$", 12, selected), 80);
        let counter = plain(lines.last().expect("the counter"));
        assert_eq!(
            counter,
            band_counter_label(selected, 12),
            "counter at selection {selected}"
        );
        let marked = format!("{MENU_MARKER}skill-{selected} ");
        let seen = lines.iter().any(|line| plain(line).starts_with(&marked));
        assert!(seen, "selection {selected} left the window: {lines:?}");
    }
    // 收窄后的查询只数它匹配的内容，数字取自排序结果而非写死，因此将来
    // 排序器更模糊化也不会弄坏计数测试。
    let state = skill_app_many("$skill-1", 12, 1);
    let total = state.skill_matches().len();
    assert!(
        total > 1 && total <= usize::from(SKILL_MENU_MAX_ROWS),
        "{total} matches"
    );
    let lines = skill_menu_lines(&state, 80);
    assert_eq!(lines.len(), total + 1, "{lines:?}");
    assert_eq!(
        plain(lines.last().expect("the counter row")),
        band_counter_label(1, total)
    );
    // 无匹配就不计数：占位行独自存在。
    assert_eq!(skill_menu_lines(&skill_app("$zzz", 0), 80).len(), 1);
}

/// 把选择器条带的窗口读成 `(names, marked)`：从上到下每行的第一个词
/// （名字，选中行要去掉 `→` 标记），以及这些行中哪一行带标记。条带最后
/// 一行必须是 `(n/total)` 计数，它不算条目，故排除。
fn band_slice(lines: &[Line<'static>]) -> (Vec<String>, usize) {
    let (counter, rows) = lines.split_last().expect("a band with rows");
    assert!(
        plain(counter).starts_with(&format!("{MENU_INDENT}(")),
        "the band closes on its counter: {lines:?}"
    );
    let names = rows
        .iter()
        .map(|line| {
            let painted = plain(line);
            let name = match painted.strip_prefix(MENU_MARKER) {
                Some(rest) => rest,
                None => painted.as_str(),
            };
            name.split_whitespace().next().unwrap_or("").to_string()
        })
        .collect();
    let marked = rows
        .iter()
        .position(|line| carries_highlight(line))
        .expect("a marked row");
    (names, marked)
}

#[test]
fn the_skill_picker_keeps_the_highlight_centered() {
    // `/` 调色板的窗口（`centered_window`）：↓ 把 `→` 走到五行中间，随后
    // 列表在其下滚动，于是高亮上方和下方的技能都留在视野里。只有列表
    // 耗尽时才滑到边缘：开头几行锚顶，最后几行贴尾。（被替换的贴边窗口
    // 只有高亮到达底行才滚动，然后就把它按在那里，后面的内容全被藏起。）
    let selections = [0usize, 2, 3, 6, 9, 10, 11];
    let firsts = [0usize, 0, 1, 4, 7, 7, 7];
    let marked_rows = [0usize, 2, 2, 2, 2, 3, 4];
    for i in 0..selections.len() {
        let selected = selections[i];
        let (names, row) = band_slice(&skill_menu_lines(&skill_app_many("$", 12, selected), 80));
        let want: Vec<String> = (firsts[i]..firsts[i] + 5)
            .map(|n| format!("skill-{n}"))
            .collect();
        assert_eq!(names, want, "the window at selection {selected}");
        assert_eq!(
            row, marked_rows[i],
            "the marked row at selection {selected}"
        );
    }
}

#[test]
fn the_skill_counter_is_left_out_where_the_width_cannot_hold_it() {
    // 计数被终端边缘截断会造成误读——十二个里的第一个会显示成 `(1/1`
    // ——所以窄到放不下完整计数时，宁可不显示，也不显示半截。
    let state = skill_app_many("$", 12, 0);
    let whole = cols(&band_counter_label(0, 12));
    let fits = skill_menu_lines(&state, whole as u16);
    assert_eq!(plain(fits.last().expect("rows")), band_counter_label(0, 12));
    let narrow = skill_menu_lines(&state, whole as u16 - 1);
    assert!(
        !narrow.iter().any(|line| plain(line).contains('(')),
        "a partial counter must not survive: {narrow:?}"
    );
    assert_eq!(narrow.len(), usize::from(SKILL_MENU_MAX_ROWS));
}

#[test]
fn skill_menu_rows_equals_the_painted_lines_at_every_width() {
    // 预留条带高度**就是**构建出的行数——沿用调色板的规则——因此随宽度
    // 出现或消失的计数，绝不会被画进未预留的行。
    let states = [
        skill_app_many("$", 12, 3),
        skill_app("$", 1),
        skill_app("$zzz", 0),
    ];
    for width in 1..=120u16 {
        for state in &states {
            let painted = skill_menu_lines(state, width).len();
            assert_eq!(
                usize::from(skill_menu_rows(state, width)),
                painted,
                "width {width}: reserved height should equal painted rows"
            );
        }
    }
}

#[test]
fn skill_menu_hides_when_the_cursor_leaves_the_mention() {
    // 各行由实时 token 推导：即使选择器状态还在，只要光标停在 `$` 之前，
    // 就不显示条带。
    let mut state = skill_app("$da", 0);
    state.editor.input.move_home();
    assert_eq!(skill_menu_rows(&state, 60), 0);
    assert!(skill_menu_lines(&state, 60).is_empty());
}

#[test]
fn skill_menu_lines_column_name_and_description() {
    // 约定的观感——名字，随后是同一对齐列里的描述：
    //     dataviz        Generate or edit charts for websites, games, a…
    //   → linting        Run the linter in house style
    let state = skill_app("$", 1);
    let lines = skill_menu_lines(&state, 80);
    let texts = trimmed_rows(&lines);
    assert_eq!(texts.len(), 3, "two skills and a counter: {texts:?}");
    assert!(texts[0].starts_with("  dataviz"), "{texts:?}");
    assert!(texts[1].starts_with("→ linting"), "{texts:?}");
    assert_eq!(texts[2], band_counter_label(1, 2));
    // The description column opens after the widest visible name (`dataviz`,
    // seven cells): marker inset (2) + name (7) + gap (2).
    assert_eq!(column_of(&texts[0], "Generate"), 11, "{texts:?}");
    assert_eq!(column_of(&texts[1], "Run"), 11, "{texts:?}");
    assert!(
        carries_highlight(&lines[1]),
        "the selected row should be cyan"
    );
    assert!(
        !carries_highlight(&lines[0]),
        "the other row should not be: {texts:?}"
    );
}

#[test]
fn skill_menu_placeholder_names_the_miss() {
    let state = skill_app("$zzz", 0);
    let lines = skill_menu_lines(&state, 60);
    assert_eq!(lines.len(), 1);
    assert!(
        plain(&lines[0]).contains("No matching skills"),
        "{:?}",
        plain(&lines[0])
    );
}

#[test]
fn skill_menu_truncates_the_description_with_an_ellipsis() {
    // 样张里以 `…` 截断的描述：该行绝不超宽，被截断也明示出来。（宽度 42
    // → 标记 2 + 名字列 13，给描述留下 27：宽 54 的第一条被截，宽 28 的
    // 第二条完整放下。）
    let state = skill_app("$", 0);
    let texts = trimmed_rows(&skill_menu_lines(&state, 42));
    assert!(cols(&texts[0]) <= 42, "{texts:?}");
    assert!(
        texts[0].ends_with('…'),
        "the long description is cut: {texts:?}"
    );
    assert!(
        texts[1].ends_with("Run the linter in house style"),
        "the short description keeps its tail: {texts:?}"
    );
}

#[test]
fn skill_menu_bolds_the_matched_characters() {
    // "$dv" fuzzy-matches d…v in `dataviz` (bytes 0 and 4): those glyphs are
    // bold, the rest of the name is not.
    let state = skill_app("$dv", 0);
    let line = &skill_menu_lines(&state, 60)[0];
    let bolded: String = bold_segments(line).concat();
    assert_eq!(bolded, "dv", "{line:?}");
}

#[test]
fn band_rows_counts_the_skill_menu() {
    let state = skill_app("$", 0);
    assert_eq!(band_rows(&state, 80), 3, "two matches and the counter");
}

/// 选择器某行中加粗的文字，按连续段返回。
fn bold_segments(line: &Line<'_>) -> Vec<String> {
    line.spans
        .iter()
        .filter(|s| s.style.add_modifier.contains(Modifier::BOLD))
        .map(|s| s.content.to_string())
        .collect()
}

#[test]
fn file_menu_bolds_the_matched_characters() {
    // 查询 "ma" 命中 "main.rs" 的字节 0 和 1。匹配结果不保存位置：条带为
    // 实际绘制的行按查询重新推出来，于是给上万条路径排序也不会保留那些
    // 永远不会显示的位置。
    let state = file_picker("ma", vec![file_match("main.rs")], 0);
    let line = &file_menu_lines(&state, 40)[0];
    assert_eq!(bold_segments(line), ["ma"], "{line:?}");
}

#[test]
fn file_menu_bolds_matched_characters_in_both_columns() {
    // "sma" 命中父目录里的 `s`（`src/`，字节 0）以及名字里的 `ma`
    // （"src/main.rs" 的字节 4–5）：查询命中的字节偏移会被重新映射到拆开
    // 的名字列 / 父目录列上。
    let state = file_picker("sma", vec![file_match("src/main.rs")], 0);
    let bold = bold_segments(&file_menu_lines(&state, 60)[0]);
    assert!(
        bold.iter().any(|segment| segment == "ma"),
        "name-column hit bolded: {bold:?}"
    );
    assert!(
        bold.iter().any(|segment| segment == "s"),
        "parent-column hit bolded: {bold:?}"
    );
}

#[test]
fn a_row_the_query_no_longer_matches_is_drawn_plain() {
    // 从按键到搜索应答之间，条带仍显示上一次查询的匹配，而新查询可能根本
    // 匹配不到它们：这些行照原样绘制，不加粗任何内容。
    let state = file_picker("zz", vec![file_match("src/main.rs")], 0);
    let line = &file_menu_lines(&state, 60)[0];
    assert!(plain(line).contains("main.rs"), "{line:?}");
    assert!(bold_segments(line).is_empty(), "{line:?}");
}

#[test]
fn render_live_draws_the_file_picker_below_the_box() {
    let state = file_picker("ma", vec![file_match("src/main.rs")], 0);
    let band = file_menu_rows(&state, 40);
    let h = live_height(&state.editor.input, 40, 24, false, 0, 0, 0, 0, band, 0, 0);
    let mut buf = buffer(40, h);
    render_live(buf.area, &mut buf, &state);
    let all = screen_text(&buf, h, 40);
    assert!(
        all.contains("main.rs") && all.contains("src/") && all.contains("File"),
        "the file picker rendered below the box: {all:?}"
    );
}

#[test]
fn cursor_stays_in_the_box_when_the_file_picker_opens() {
    // 文件 picker 也在 box 上方；box 底边不动，光标不动。
    let mut closed = App::new();
    closed.editor.input = TextArea::from_text("@m");
    let open = file_picker("m", vec![file_match("main.rs")], 0);
    let screen_h = 24;
    let closed_h = live_height(
        &closed.editor.input,
        40,
        screen_h,
        false,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
    );
    let open_h = live_height(
        &open.editor.input,
        40,
        screen_h,
        false,
        0,
        0,
        0,
        0,
        file_menu_rows(&open, 40),
        0,
        0,
    );
    let before = cursor_position(Rect::new(0, screen_h - closed_h, 40, closed_h), &closed);
    let after = cursor_position(Rect::new(0, screen_h - open_h, 40, open_h), &open);
    assert_eq!(after, before, "cursor unchanged when the picker opens");
}

#[test]
fn shortcuts_esc_entry_is_three_way_context_sensitive() {
    // 回合运行时中断（与以前一致）；空闲且有上一条用户消息时显示 Esc-Esc
    // 编辑提示；只有无内容可编辑时才退出。
    let idle: String = shortcut_band(false, false, 80).iter().map(plain).collect();
    assert!(idle.contains("esc to quit"), "{idle:?}");
    let busy: String = shortcut_band(true, true, 80).iter().map(plain).collect();
    assert!(busy.contains("esc to interrupt"), "{busy:?}");
    let target: String = shortcut_band(false, true, 80).iter().map(plain).collect();
    assert!(target.contains("esc esc to edit previous"), "{target:?}");
    assert!(!target.contains("esc to quit"), "{target:?}");
}

// --- `@` 文件选择器（docs/input/file-search.md） ---

/// 供选择器渲染测试使用的裸文件匹配。
fn file_match(path: &str) -> FileMatch {
    FileMatch {
        path: path.to_string(),
        score: 0,
    }
}

#[test]
fn the_skill_entry_is_an_ordinary_grid_slot() {
    // `$` 技能选择器（`docs/input/skill-mentions.md`）补全输入区符号键的
    // 末尾——第一列开头自上而下是 `/ ! @ $`——作为普通 [`shortcuts()`]
    // 条目，在任何宽度都只列一次，没有特例。
    let lines = shortcut_band(false, false, 80);
    let first_cell = |line: &Line<'_>| band_labels(line)[0].clone();
    let first_four: Vec<String> = lines.iter().take(4).map(first_cell).collect();
    assert_eq!(
        first_four.join("\n"),
        "/ for commands\n! for shell command\n@ for file paths\n$ for skills"
    );
    for width in BAND_WIDTHS {
        let listed = shortcut_band(false, false, width)
            .iter()
            .flat_map(band_labels)
            .filter(|text| text.starts_with("$ "))
            .count();
        assert_eq!(listed, 1, "listed once at {width} columns");
    }
}

// --- 命令页的标签页（docs/ui/command-tabs.md） ---

fn palette_skill(name: &str, description: &str) -> zeroth_model::skills::SkillMetadata {
    zeroth_model::skills::SkillMetadata {
        name: name.to_string(),
        description: description.to_string(),
        dir: std::path::PathBuf::from("/skills").join(name),
        path: std::path::PathBuf::from("/skills")
            .join(name)
            .join(zeroth_model::skills::SKILL_FILE_NAME),
    }
}

#[test]
fn the_tab_bar_is_a_plain_underlined_row_only_when_a_second_tab_exists() {
    // 全新安装没有技能：页面保持扁平调色板的观感，第一行是命令而不是
    // 标签栏。
    let mut state = palette("/", 0);
    let bare = command_menu_lines(&state, 80);
    assert!(plain(&bare[0]).starts_with(MENU_MARKER), "{bare:?}");

    state.set_skills(vec![
        palette_skill("review", "Review the working tree"),
        palette_skill("search", "Search the codebase"),
    ]);
    let lines = command_menu_lines(&state, 80);
    assert_eq!(plain(&lines[0]).trim_end(), "Commands  Skills");
    let bar = &lines[0];
    let [commands, _gap, skills] = bar.spans.as_slice() else {
        panic!("commands, gap, skills: {:?}", bar.spans);
    };
    assert_eq!(commands.content, "Commands");
    assert!(
        commands.style.add_modifier.contains(Modifier::UNDERLINED),
        "the active tab is underlined: {commands:?}"
    );
    assert_eq!(commands.style.fg, Some(menu_selected_color()));
    assert_eq!(skills.content, "Skills");
    assert_eq!(skills.style.fg, Some(menu_dim_color()));
    assert!(
        !skills.style.add_modifier.contains(Modifier::UNDERLINED),
        "the inactive tab is not underlined: {skills:?}"
    );
}

#[test]
fn the_skills_tab_rows_wear_the_dollar_sigil_and_keep_the_command_marks() {
    let mut state = palette("/", 0);
    state.set_skills(vec![
        palette_skill("review", "Review the working tree"),
        palette_skill("search", "Search the codebase"),
    ]);
    state.command_menu.as_mut().expect("open").active = zeroth_app::app::CommandTab::Skills;
    let lines = command_menu_lines(&state, 80);
    assert_eq!(plain(&lines[0]).trim_end(), "Commands  Skills");
    assert_eq!(lines[1].spans[0].content, MENU_MARKER);
    assert!(plain(&lines[1]).starts_with("→ $review"), "{lines:?}");
    assert!(plain(&lines[2]).starts_with("  $search"), "{lines:?}");
}

#[test]
fn a_narrow_tab_bar_falls_back_to_the_active_label() {
    let mut state = palette("/", 0);
    state.set_skills(vec![palette_skill("review", "Review the working tree")]);
    let lines = command_menu_lines(&state, 8);
    assert_eq!(plain(&lines[0]), "Commands");
    assert!(
        lines[0].spans[0]
            .style
            .add_modifier
            .contains(Modifier::UNDERLINED),
        "{:?}",
        lines[0]
    );
}
