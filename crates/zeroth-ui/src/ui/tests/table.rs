//! GFM 表格渲染（`docs/ui/markdown.md`、`docs/ui/table-streaming.md`）。

use super::*;
use crate::ui::table::{
    allocate_column_widths, join_wrapped_table_row, table_cell_segments, table_column_widths,
    table_content_rows, table_record_block, table_record_separator, table_row_lines,
    table_should_use_records,
};
use crate::ui::theme::{
    TABLE_MIN_COL, TABLE_RECORD_SEPARATOR_WIDTH, inline_code_color, tool_dim_color,
    tool_fail_color, tool_ok_color,
};
use crate::ui::tool::tool_full_lines;
use crate::ui::wrap::cols;

/// 把字面量行拼成表格源的行列表。
fn listed(rows: &[&str]) -> Vec<String> {
    rows.iter().map(|r| r.to_string()).collect()
}

/// 把助手消息在 `width` 列下渲染成纯文字行。
fn assistant_rows(md: &str, width: u16) -> Vec<String> {
    message_lines(Role::Assistant, md, width)
        .iter()
        .map(plain)
        .collect()
}

#[test]
fn draws_a_bordered_grid() {
    let table = listed(&["| Name | Type |", "|------|------|", "| Alpha | X |"]);
    let grid = rendered_rows(&table_content_rows(&table, 80));
    assert_eq!(
        grid,
        listed(&[
            "┌───────┬──────┐",
            "│ Name  │ Type │",
            "├───────┼──────┤",
            "│ Alpha │ X    │",
            "└───────┴──────┘",
        ])
    );
}

#[test]
fn header_cells_center_unless_told_otherwise() {
    // 的样子：表头格在列内**居中**，数据格左对齐。
    let table = listed(&[
        "| Check | Result |",
        "|-------|--------|",
        "| cargo fmt | ok |",
    ]);
    assert_eq!(
        rendered_rows(&table_content_rows(&table, 80)),
        listed(&[
            "┌───────────┬────────┐",
            "│   Check   │ Result │",
            "├───────────┼────────┤",
            "│ cargo fmt │ ok     │",
            "└───────────┴────────┘",
        ])
    );
}

#[test]
fn header_keeps_a_declared_alignment() {
    // 居中只是**默认**（`Alignment::None`）。作者在分隔行里写明对齐
    // （`:--`/`:-:`/`--:`）时以作者为准。
    let table = listed(&["| head | x |", "| :--- | ---: |", "| a longer cell | y |"]);
    let grid = rendered_rows(&table_content_rows(&table, 80));
    assert_eq!(
        grid[1], "│ head          │ x │",
        "an explicit `:---` keeps the header left: {grid:#?}"
    );
}

#[test]
fn a_short_cell_centers_against_a_wrapped_one() {
    // 让一行的字段**垂直**居中：旁边有折成多行的单元格时，
    // 单行单元格坐在中间，两者才读作同一条记录。
    let cells = vec![
        table_cell_segments("one two three", Style::default()),
        table_cell_segments("x", Style::default()),
    ];
    let rows = table_row_lines(
        &cells,
        &[5, 3],
        &[markdown::Alignment::None, markdown::Alignment::None],
    );
    assert_eq!(
        rendered_rows(&rows),
        listed(&["│ one   │     │", "│ two   │ x   │", "│ three │     │"])
    );
}

#[test]
fn the_assistant_table_centers_headers_and_short_cells() {
    // 报告里的截图，端到端复现：`Check`/`Result` 在各自列中居中，单元格里
    // 既有折行内容也有单行内容，于是每条记录都有一格折成两行、一格只有一行
    // ——两格垂直居中，与截图一致。
    let md = "| Check | Result |\n\
                |-------|--------|\n\
                | `cargo fmt --check` | ✅ clean |\n\
                | `cargo clippy --all-targets -- -D warnings` | ✅ pass (exit 0) |\n\
                | `cargo test` | ✅ all tests pass, 0 failures (23 live-API tests \
                skipped — need `OPENROUTER_API_KEY` / `A0_VENICE_API_KEY`) |";
    let grid = assistant_rows(md, 80);
    let header = grid
        .iter()
        .find(|r| r.contains("Check") && r.contains("Result"))
        .expect("a header row");
    assert!(
        header.starts_with("● │   ") || header.starts_with("  │   "),
        "the header cell is centred, not flush left: {header:?}"
    );
    for (left, right) in [
        ("--all-targets", "✅ pass (exit 0)"),
        ("cargo test", "skipped — need"),
    ] {
        assert!(
            grid.iter().any(|r| r.contains(left) && r.contains(right)),
            "{left:?} and {right:?} share the middle row: {grid:#?}"
        );
    }
}

#[test]
fn columns_follow_the_delimiter_colons() {
    // 分隔行的冒号给出左、右、中对齐。
    let table = listed(&["| a | b | c |", "| :-- | --: | :-: |", "| x | yy | zzz |"]);
    assert_eq!(
        rendered_rows(&table_content_rows(&table, 80)),
        listed(&[
            "┌───┬────┬─────┐",
            "│ a │  b │  c  │",
            "├───┼────┼─────┤",
            "│ x │ yy │ zzz │",
            "└───┴────┴─────┘",
        ])
    );
}

#[test]
fn short_rows_pad_and_extra_cells_drop() {
    // 字段比表头少的数据行用空白补齐；多出来的丢弃。
    let table = listed(&["| a | b |", "|---|---|", "| x |"]);
    assert_eq!(
        rendered_rows(&table_content_rows(&table, 80)),
        listed(&[
            "┌───┬───┐",
            "│ a │ b │",
            "├───┼───┤",
            "│ x │   │",
            "└───┴───┘",
        ])
    );
}

#[test]
fn cell_markup_is_parsed_not_literal() {
    // 回归（报告过的 bug）：表格单元格里的 `` `code` `` 与 `**bold**` 要像
    // 散文一样内联解析——不能把记号原样印出来——表头格同样适用。
    let table = listed(&["| Name  | When |", "|-------|------|", "| `a.db` | **X** |"]);
    let painted = table_content_rows(&table, 80);
    assert_eq!(
        rendered_rows(&painted),
        listed(&[
            "┌──────┬──────┐",
            "│ Name │ When │",
            "├──────┼──────┤",
            "│ a.db │ X    │",
            "└──────┴──────┘",
        ])
    );
    // 代码格是青色、粗体格带 BOLD，任何格的文字里都不出现原始记号。
    let pieces: Vec<(String, Modifier, Option<Color>)> = painted
        .iter()
        .flat_map(|r| r.iter())
        .map(|s| (s.content.to_string(), s.style.add_modifier, s.style.fg))
        .collect();
    let code_cell = pieces
        .iter()
        .find(|(text, _, _)| text == "a.db")
        .expect("the code cell");
    assert_eq!(
        code_cell.2,
        Some(inline_code_color()),
        "inline code cell is cyan: {pieces:?}"
    );
    let bold_cell = pieces
        .iter()
        .find(|(text, _, _)| text == "X")
        .expect("the bold cell");
    assert!(
        bold_cell.1.contains(Modifier::BOLD),
        "bold cell carries BOLD: {pieces:?}"
    );
    let flattened: String = pieces.iter().map(|(t, _, _)| t.as_str()).collect();
    assert!(
        !flattened.contains("**") && !flattened.contains('`'),
        "no raw markers leak into the grid: {flattened:?}"
    );
}

#[test]
fn a_rule_sits_between_every_row() {
    // 的网格样子（用户的参照）：每条数据行都带框，相邻行之间也
    // 有一条 `├──┼──┤`，不只是表头下面。
    let table = listed(&["| a | b |", "|---|---|", "| 1 | 2 |", "| 3 | 4 |"]);
    assert_eq!(
        rendered_rows(&table_content_rows(&table, 80)),
        "┌───┬───┐\n│ a │ b │\n├───┼───┤\n│ 1 │ 2 │\n├───┼───┤\n│ 3 │ 4 │\n└───┴───┘"
            .lines()
            .map(str::to_string)
            .collect::<Vec<_>>()
    );
}

#[test]
fn surplus_goes_where_the_demand_is() {
    // 报告截图里的形状：第 1 列的自然宽度由最长的键（`system.type`）决定，
    // 而不是题头的 `key`。宽度按**所有**行定，该列因此有 15 格宽（11 加
    // 两侧空格），而 `value`/`stack` 从第 19 列起。
    let widths = allocate_column_widths(&[40, 104], &[13, 18], 78);
    assert_eq!(widths, vec![23, 48]);
    assert_eq!(
        widths.iter().sum::<usize>(),
        71,
        "columns fill the content width"
    );
}

#[test]
fn words_wrap_before_a_token_shatters() {
    // ping 汇总的适配：Host(12) IP(33) Packets(7) Loss(4) RTT(21) 必须塞进
    // 80 列（内容 72）：IP 先安置在 33（词宽下限，于是 IPv6 保持完整——
    // 67 + 4 个空格 = 71 不是巧合），余下的 5 格按各列未满足的需求分给
    // 短列，而不是浪费在 IP 上。
    assert_eq!(
        allocate_column_widths(&[12, 33, 7, 4, 21], &[12, 33, 7, 4, 11], 85),
        vec![12, 33, 7, 4, 13]
    );
}

#[test]
fn the_widest_levels_when_no_floor_fits() {
    // 连按词可折的底线都溢出预算时，必须有记号硬断：削**最宽**的列，
    // 不是按比例缩所有列，于是短单元格（`Packets` 表头、`facebook.com`）
    // 尽量久地保住自然宽度。
    let widths = allocate_column_widths(&[8, 20], &[8, 20], 20);
    assert_eq!(
        widths.iter().sum::<usize>(),
        13,
        "columns fill the content width"
    );
    assert!(
        widths[1] > widths[0],
        "the wider natural column keeps more room: {widths:?}"
    );
    assert!(
        widths.iter().all(|&c| c >= TABLE_MIN_COL),
        "floored: {widths:?}"
    );
}

#[test]
fn a_narrow_table_keeps_short_cells_whole() {
    // 端到端（报告截图）：自然网格放不下时，短单元格仍保持完整，长单元格
    // 折行而不是被截断。
    let md = "| Host | IP | Packets | Loss | RTT min/avg/max |\n\
                |------|----|---------|------|-----------------|\n\
                | google.com | 2404:6800:4017:809::200e | 10/10 | 0% | 86.8 / 89.8 / 96.4 ms |\n\
                | facebook.com | 2a03:2880:f372:1:face:b00c:0:25de | 10/10 | 0% | 15.0 / 16.4 / 17.9 ms |\n\
                | x.com | 162.159.140.229 | 10/10 | 0% | 14.4 / 15.5 / 16.2 ms |";
    let grid = assistant_rows(md, 87);
    for cell in [" facebook.com ", " Packets "] {
        assert!(
            grid.iter().any(|r| r.contains(cell)),
            "{cell:?} never breaks mid-word: {grid:#?}"
        );
    }
}

#[test]
fn cells_wrap_instead_of_truncating() {
    // 比列宽的单元格**折行**成多个绘制行（超宽记号按字素硬断），而不是用
    // `…` 截断——的适配规则。
    let cells = vec![table_cell_segments("世界世界", Style::default())]; // 8 cols
    let rows = table_row_lines(&cells, &[5], &[markdown::Alignment::None]);
    let grid = rendered_rows(&rows);
    assert!(
        rows.len() >= 2,
        "a too-wide cell wraps into >1 row: {grid:?}"
    );
    assert!(
        !grid.join("").contains('…'),
        "fields wrap, never truncate: {grid:?}"
    );
    let kept: String = grid
        .iter()
        .flat_map(|r| r.chars())
        .filter(|c| matches!(c, '世' | '界'))
        .collect();
    assert_eq!(
        kept, "世界世界",
        "no cell content lost to wrapping: {grid:?}"
    );
}

#[test]
fn a_grid_that_fits_keeps_its_natural_widths() {
    // 放得下：自然网格（2+3 内容 + 7 开销 = 12）≤ 可用宽度，按原样返回。
    assert_eq!(allocate_column_widths(&[2, 3], &[2, 3], 40), vec![2, 3]);
}

#[test]
fn a_narrow_table_grows_rows_not_ellipses() {
    // 报告里的修复（img1 → img2）：自然网格溢出时，短列保持自然宽度，
    // 空间让给内容多的列（按需求成比例），每列都不低于词宽下限。
    let table = listed(&[
        "| Name | Email |",
        "|------|-------|",
        "| John Doe | john.doe@example.com |",
    ]);
    let grid = rendered_rows(&table_content_rows(&table, 28));
    assert!(
        !grid.join("").contains('…'),
        "fields wrap, never truncate: {grid:?}"
    );
    let header_rule = grid.iter().position(|r| r.starts_with('├')).unwrap();
    let bottom_rule = grid.iter().position(|r| r.starts_with('└')).unwrap();
    let data = &grid[header_rule + 1..bottom_rule];
    assert!(data.len() >= 2, "the data row wraps across rows: {grid:?}");
    // 邮箱列的内容在折行后完整保留——在空格处折，绝不在词中硬断。
    let email: String = data
        .iter()
        .filter_map(|r| r.split('│').nth(2).map(|c| c.trim().to_string()))
        .collect();
    assert_eq!(
        email, "john.doe@example.com",
        "wrapped cell content is preserved: {grid:?}"
    );
}

#[test]
fn a_very_narrow_table_becomes_key_value_records() {
    // 极窄宽度下网格太挤、无法扫读，于是翻成纵向的键/值**记录**
    // 。
    let table = "| Name | Email | Role |\n|------|-------|------|\n\
                 | Alice Johnson | alice@example.com | Administrator |\n\
                 | Bob Smith | bob@example.com | Editor |";
    let grid: Vec<String> = message_lines(Role::Assistant, table, 24)
        .iter()
        .map(|l| plain(l).trim_end().to_string())
        .collect();
    let flattened = grid.join("\n");
    // 记录模式没有网格盒线。
    for box_glyph in ['│', '┌', '┐'] {
        assert!(
            !flattened.contains(box_glyph),
            "records mode has no {box_glyph:?} border: {grid:?}"
        );
    }
    // 每个列标签都作为字段名出现（每条记录一次）。
    for label in ["Name", "Email", "Role"] {
        assert!(
            grid.iter().any(|r| r.contains(label)),
            "label {label}: {grid:?}"
        );
    }
    // 什么都不截断；即使取值折行，内容也完整保留。
    assert!(!flattened.contains('…'), "records never truncate: {grid:?}");
    let squished: String = flattened.split_whitespace().collect();
    for needle in [
        "alice@example.com",
        "Administrator",
        "bob@example.com",
        "BobSmith",
    ] {
        assert!(
            squished.contains(needle),
            "content preserved: {needle} in {grid:?}"
        );
    }
    // 两条记录之间由 `─` 横线分隔（绘制行带着项目符号的缩进）。
    let has_rule = grid.iter().any(|r| {
        let t = r.trim();
        !t.is_empty() && t.chars().all(|c| c == '─')
    });
    assert!(has_rule, "a separator rule between records: {grid:?}");
}

#[test]
fn a_record_block_is_colon_key_value() {
    // 记录渲染成 式的 `label: value` 字段——一个冒号加一个空格，
    // 取值按剩余宽度折行，续行对齐到取值下方；不画盒线，行尾不留填充。
    let labels = vec!["Name".to_string(), "Role".to_string()];
    let block = table_record_block(&labels, "| Alice Johnson | Admin |", 40);
    let painted: Vec<String> = block
        .iter()
        .map(|r| r.iter().map(|s| s.content.to_string()).collect())
        .collect();
    assert_eq!(painted, vec!["Name: Alice Johnson", "Role: Admin"]);
}

#[test]
fn the_record_separator_caps_its_width() {
    // 记录之间的 `─` 横线封顶在 `TABLE_RECORD_SEPARATOR_WIDTH`，而不是铺满
    // 内容宽度（非常宽的内容下更清爽）。
    let width_of = |limit: usize| -> usize {
        let rule: String = table_record_separator(limit)
            .iter()
            .map(|s| s.content.to_string())
            .collect();
        cols(&rule)
    };
    assert_eq!(width_of(80), TABLE_RECORD_SEPARATOR_WIDTH);
    assert_eq!(width_of(15), 15);
}

#[test]
fn a_moderately_narrow_table_stays_a_grid() {
    // 记录模式不得误触发：中等窄的表格仍渲染成折行的网格。
    let table = "| Name | Email | Role |\n|------|-------|------|\n\
                 | Alice Johnson | alice@example.com | Administrator |\n\
                 | Bob Smith | bob@example.com | Editor |";
    let flattened: String = message_lines(Role::Assistant, table, 48)
        .iter()
        .map(plain)
        .collect();
    assert!(
        flattened.contains('│') && flattened.contains('┌'),
        "a moderately narrow table stays a grid: {flattened:?}"
    );
}

#[test]
fn records_only_when_narrow_and_cramped() {
    let header = "| Name | Email | Role |";
    let row = vec!["| Alice Johnson | alice@example.com | Administrator |".to_string()];
    // 宽终端 → 可扫读的网格，而不是记录。
    let wide = table_column_widths(header, &row, 3, 80);
    assert!(
        !table_should_use_records(header, &row, &wide),
        "wide stays a grid"
    );
    // 极窄 → 列被饿死、字段折得很高 → 记录。
    let cramped = table_column_widths(header, &row, 3, 24);
    assert!(
        table_should_use_records(header, &row, &cramped),
        "narrow flips to records"
    );
    // 判断看**每一行**，而不只是第一行：某行里有挤窄的单元格就足以翻成记录。
    let later = vec![
        "| a | b | c |".to_string(),
        "| Alice Johnson | alice@example.com | Administrator |".to_string(),
    ];
    let later_widths = table_column_widths(header, &later, 3, 24);
    assert!(
        table_should_use_records(header, &later, &later_widths),
        "a cramped later row flips to records"
    );
    // 单列表格只是一个列表——永远不进记录模式。
    let single = vec!["| a very long value that wraps a lot here |".to_string()];
    let single_widths = table_column_widths("| X |", &single, 1, 12);
    assert!(
        !table_should_use_records("| X |", &single, &single_widths),
        "single-column never records"
    );
}

#[test]
fn a_preview_caps_to_its_newest_rows() {
    // 比条带预算高的成形表格从尾部跟随：上限裁掉最旧的行（`… +N lines`），
    // 最新的行留在预览里。
    let mut full = String::from("| A | B |\n|---|---|\n");
    for i in 0..30 {
        full.push_str(&format!("| r{i} | v{i} |\n"));
    }
    let width = 40;
    let mut render = StreamRender::new();
    let _ = render.commit(&full, width);
    let capped: Vec<String> = render.preview(&full, width, 6).iter().map(plain).collect();
    assert_eq!(capped.len(), 6, "capped to the budget: {capped:?}");
    assert!(
        capped.iter().any(|r| r.contains("r29")),
        "the newest row stays visible: {capped:?}"
    );
    assert!(
        !capped.iter().any(|r| r.contains('┌')),
        "the top border scrolled out of the capped window: {capped:?}"
    );
    // 不设上限时，整个成形块都进预览。
    assert!(render.preview(&full, width, usize::MAX).len() > 30);
}

#[test]
fn an_assistant_message_renders_a_table() {
    // 回复中的表格：首行带项目符号，网格缩进在它下方；随后的散文是最后
    // 一行。
    let md = "Here:\n\n| Name | Type |\n|------|------|\n| Alpha | String |";
    let painted = assistant_rows(md, 40);
    assert_eq!(
        painted,
        "● Here:\n  \n  ┌───────┬────────┐\n  │ Name  │  Type  │\n  ├───────┼────────┤\n  │ Alpha │ String │\n  └───────┴────────┘"
            .lines()
            .map(str::to_string)
            .collect::<Vec<_>>()
    );
}

#[test]
fn columns_are_sized_from_every_row() {
    // 报告的问题：一张表头为**空**（`| | |`）的键/值表——模型对两列表格
    // 的实际输出——整列头都是空白。此前空标签会借来 `Check` 列宽，于是
    // `Result` 一列被挤出屏幕；如今标签用调制器的列标签（`Configuration`
    // 与 `Command`），两列按普通规则定宽。
    let md = "**Warsaw, Poland**\n\n\
                | | |\n\
                |---|---|\n\
                | **Time** | 03:00 (CEST, GMT+2) |\n\
                | **Temperature** | 20.2 °C |\n\
                | **Wind** | 10.1 km/h from NNE (28°) |\n\
                | **Condition** | Clear sky (WMO code 0) |\n\
                | **Day/Night** | Night |\n\n\
                Data from Open-Meteo.";
    let grid = assistant_rows(md, 80);
    for needle in ["│ Temperature │ 20.2 °C", "│ 10.1 km/h from NNE (28°)"] {
        assert!(
            grid.iter().any(|r| r.contains(needle)),
            "{needle:?} fits on one line: {grid:#?}"
        );
    }
}

#[test]
fn the_content_heavy_column_gets_the_room() {
    // 报告截图（img1 → img2）：`Check` 列一个长单元格把整张网格撑宽，
    // 把 `Result` 的**内容**推出屏幕右缘；等到较窄扫描宽度下网格太挤时，
    // 又整张翻成键/值记录。两处都已修好：宽度按全部行分配（按需求成比例，
    // 短列保持自然宽），记录只有在列舍到底线以下时才出现。
    let md = "| Check | Result |\n\
                |-------|--------|\n\
                | `cargo fmt --check` | ✅ clean |\n\
                | `cargo clippy --all-targets -- -D warnings` | ✅ pass (exit 0) |\n\
                | `cargo test` | ✅ all tests pass, 0 failures (23 live-API tests \
                skipped — need `OPENROUTER_API_KEY` / `A0_VENICE_API_KEY`) |\n\
                | tmux | ✅ installed — tmux 3.6b (`/usr/bin/tmux`) |";
    let grid = assistant_rows(md, 80);
    let widths = column_span_widths(&grid);
    assert!(
        widths[1] > widths[0],
        "the content-heavy column gets the room: {widths:?} in {grid:#?}"
    );
    for needle in ["│ cargo fmt --check ", "0 failures (23 live-API"] {
        assert!(
            grid.iter().any(|r| r.contains(needle)),
            "{needle:?} keeps its row scannable: {grid:#?}"
        );
    }
}

#[test]
fn mixed_emoji_clusters_render_one_width() {
    // 每个绘制行——边框与内容一样——字符格数都相同。
    let table = listed(&[
        "| Status | Name | Note |",
        "| --- | --- | --- |",
        "| ✅ | build | emoji cell |",
        "| ⚠\u{FE0F} | lint 🔥 | mixed 👍🏽 emoji |",
        "| 👨\u{200D}👩\u{200D}👧\u{200D}👦 | family | ZWJ cluster |",
    ]);
    let painted = table_content_rows(&table, 60);
    assert!(painted.len() > 5, "a full grid renders: {painted:?}");
    let widths: Vec<usize> = painted
        .iter()
        .map(|r| r.iter().map(|s| cols(&s.content)).sum())
        .collect();
    assert!(
        widths.windows(2).all(|w| w[0] == w[1]),
        "every grid row pieces the same columns: {widths:?}"
    );
}

#[test]
fn emoji_rows_end_on_one_column() {
    // 双列宽的字符簇必须在所有地方都按两列计——宽度表、行渲染、
    // 列宽度量——否则 emoji 会让网格歪斜。
    let md = "| Check | Result |\n\
                |-------|--------|\n\
                | fmt | ✅ clean |\n\
                | test | ❌ 3 failures |\n\
                | docs | 世界 ok |";
    for width in [24u16, 40, 60, 80, 120] {
        let grid = assistant_rows(md, width);
        assert!(
            grid.iter().any(|r| r.contains('│')),
            "a grid at width {width}: {grid:#?}"
        );
        let widths: Vec<usize> = grid
            .iter()
            .filter(|r| matches!(r.trim_start().chars().next(), Some('│' | '┌' | '├' | '└')))
            .map(|r| cols(r.trim_end()))
            .collect();
        assert!(
            widths.windows(2).all(|p| p[0] == p[1]),
            "every grid row is the same width at {width}: {widths:?} in {grid:#?}"
        );
        assert!(
            widths[0] <= width as usize,
            "the grid fits the terminal at {width}: {widths:?}"
        );
    }
}

#[test]
fn hard_wrapped_rows_are_joined() {
    // 报告过的 bug：模型复述了一张源码里被硬换行的表格。碎片行不带首竖线，
    // 被读成幻影单格行，整张表于是塌掉。接合让它保持一张表：片段接回上一行
    // （带首竖线才是真正的行）；多出来的字段不是尾部；无竖线的行样式下，
    // 合法行不会以 `|` 开头。
    let md = "All three pings completed in parallel. Here's the summary:\n\n\
                | Host | IP | Packets | Loss | RTT min/avg/max |\n\
                |------|----|---------|------|-----------------|\n\
                | **google.com** | 2404:6800:4017:809::200e | 10/10 | 0% | 86.8 / 89.8 /\n\
                96.4 ms |\n\
                | **facebook.com** | 2a03:2880:f372:1:face:b00c:0:25de | 10/10 | 0% |\n\
                15.0 / 16.4 / 17.9 ms |\n\
                | **x.com** | 162.159.140.229 | 10/10 | 0% | 14.4 / 15.5 / 16.2 ms |\n\n\
                done";
    let grid = assistant_rows(md, 120);
    assert!(
        grid.iter().any(|r| r.contains("86.8 / 89.8 / 96.4 ms")),
        "google's split RTT cell is rejoined: {grid:#?}"
    );
    assert!(
        grid.iter().any(|r| r.contains("│ 15.0 / 16.4 / 17.9 ms")),
        "facebook's wrapped last cell lands in the RTT column: {grid:#?}"
    );
    assert!(
        !grid.iter().any(|r| r.trim_start().starts_with("│ 96.4 ms")),
        "no phantom row from a wrapped fragment: {grid:#?}"
    );
    assert_eq!(
        grid.iter().filter(|r| r.contains('├')).count(),
        3,
        "three data painted → header rule + two inter-row rules: {grid:#?}"
    );
}

#[test]
fn a_fragment_joins_and_a_real_row_does_not() {
    // 带竖线却不以 `|` 开头的碎片接回上一行。
    assert_eq!(
        join_wrapped_table_row("| a | b | 86.8 /", "96.4 ms |", 3).as_deref(),
        Some("| a | b | 86.8 / 96.4 ms |")
    );
    // ……以及在单元格边界处的折行（首片段以 `|` 结尾但太短）。
    assert_eq!(
        join_wrapped_table_row("| a | b |", "c |", 3).as_deref(),
        Some("| a | b | c |")
    );
    // 自己声明为一行（首竖线）的行绝不接合。
    assert_eq!(join_wrapped_table_row("| a | b | c /", "| d |", 3), None);
    // 接合后超出列数的，是真正的一行而不是尾巴。
    assert_eq!(join_wrapped_table_row("| a | b | c |", "d | e |", 3), None);
    // 无首竖线的行样式下，合法行天然不以 `|` 开头，因此那里的接合规则
    // 关掉了（`docs/ui/table-streaming.md`）。
    assert_eq!(join_wrapped_table_row("a | b", "c | d", 4), None);
}

#[test]
fn bash_output_aligns_under_the_corner() {
    // 的 bash 单元格：折角占两个空格，所以输出缩进在它下方。
    let out = "l1\nl2\nl3\nl4\nl5\nl6";
    let source = tool_lines(
        &tool("Bash", "seq 6", ToolStatus::Ok, out),
        80,
        &PathDisplay::VERBATIM,
    );
    assert_eq!(plain(&source[0]), "● Bash(seq 6)");
    assert_eq!(plain(&source[1]), "  ⎿  l1");
    assert_eq!(
        plain(source.last().unwrap()),
        "     … +3 lines (ctrl+o to expand)"
    );
}

#[test]
fn the_full_read_view_is_uncapped() {
    let body: String = (1..=30)
        .map(|i| format!("{i:>2} row {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let source = tool_full_lines(
        &tool("Read", "big.txt", ToolStatus::Ok, &body),
        80,
        &PathDisplay::VERBATIM,
    );
    assert_eq!(source.len(), 2 + 30, "header + summary + every row");
    assert!(plain(source.last().unwrap()).contains("30 row 30"));
}

#[test]
fn the_hunk_gap_is_dim() {
    let output = "Updated a.rs (+2 -0)\n1 +first()\n  ⋮\n9 +second()";
    let source = tool_full_lines(
        &tool("Edit", "a.rs", ToolStatus::Ok, output),
        80,
        &PathDisplay::VERBATIM,
    );
    let gap = source
        .iter()
        .find(|l| plain(l).trim_end().ends_with('⋮'))
        .expect("the ⋮ gap row is rendered");
    assert_eq!(gap.spans.last().unwrap().style.fg, Some(tool_dim_color()));
}

#[test]
fn a_running_backend_cell_counts() {
    // 条带的预览槽由 `preview_rows` 定尺：没有可预览的东西就只留输入区
    // 那一行，有内容则加分隔行与盒子……
    let mut app = App::new();
    app.begin_stream();
    assert_eq!(
        preview_rows(&app, 40),
        0,
        "empty pre-stream pause: no preview"
    );
    app.push_chunk("hi");
    assert_eq!(
        preview_rows(&app, 40),
        1,
        "a streaming reply previews one row"
    );
    app.start_tool("Bash", "sleep 1", None);
    // 越过提示延迟，于是 Ctrl+B 提示行也算进预览。
    app.set_command_elapsed(Some(Duration::from_secs(3)));
    assert_eq!(
        preview_rows(&app, 40),
        3,
        "a running backend tool previews header + ⎿ Running… + the Ctrl+B hint"
    );
}

#[test]
fn a_rejected_cell_shows_instructions_not_model_text() {
    // 后台化单元格的镜像情形：这里**显示**的是模型可见的启动命令，直到
    // 后端自己报告数据……
    let tool = ToolCall {
        context_output: Some(
            "The user doesn't want to proceed with this tool use. STOP what you are doing."
                .to_string(),
        ),
        ..tool(
            "Write",
            "hello.py",
            ToolStatus::Failed,
            "User rejected write to hello.py\nInstructions: just print it instead",
        )
    };
    for source in [
        tool_lines(&tool, 80, &PathDisplay::VERBATIM),
        tool_full_lines(&tool, 80, &PathDisplay::VERBATIM),
    ] {
        let texts: Vec<String> = source.iter().map(plain).collect();
        let flattened = texts.join("\n");
        assert!(texts[0].contains("Write(hello.py)"), "{texts:?}");
        assert!(
            flattened.contains("User rejected write to hello.py"),
            "the headline is the cell's first output row: {texts:?}"
        );
        assert!(
            flattened.contains("Instructions: just print it instead"),
            "the typed instructions are recorded on the cell: {texts:?}"
        );
        assert!(
            !flattened.contains("STOP what you are doing"),
            "the model-facing result never renders: {texts:?}"
        );
    }
    assert_eq!(
        tool_lines(&tool, 80, &PathDisplay::VERBATIM)[0].spans[0]
            .style
            .fg,
        Some(tool_fail_color()),
        "a refused call keeps the red bullet"
    );
}

#[test]
fn a_backgrounded_cell_shows_the_fixed_row() {
    // 存下来的输出是模型可见的启动消息——单元格（内联）与预览显示的正是
    // 它，从不显示 agent 的文本。
    let tool = tool(
        "Bash",
        "ping -c 50 google.com",
        ToolStatus::Backgrounded,
        "Command running in the background. Output is streaming to /tmp/a0/s1/bash_1.output.",
    );
    for source in [
        tool_lines(&tool, 60, &PathDisplay::VERBATIM),
        tool_full_lines(&tool, 60, &PathDisplay::VERBATIM),
    ] {
        let texts: Vec<String> = source.iter().map(plain).collect();
        assert_eq!(texts.len(), 2, "header + the fixed row: {texts:?}");
        assert!(texts[0].contains("Bash(ping -c 50 google.com)"));
        assert_eq!(
            texts[1].trim(),
            "⎿  Running in the background (↓ to manage)"
        );
        assert!(
            !texts.join("\n").contains("Command running"),
            "the model-facing md never renders: {texts:?}"
        );
    }
    assert_eq!(
        tool_lines(&tool, 60, &PathDisplay::VERBATIM)[0].spans[0]
            .style
            .fg,
        Some(tool_ok_color()),
        "a backgrounded launch gets the green bullet"
    );
}

#[test]
fn a_backgrounded_shell_cell_has_no_header() {
    let tool = ToolCall {
        shell: true,
        ..tool(
            "ping x.com",
            "",
            ToolStatus::Backgrounded,
            "[moved to background; the final output will follow when it completes]",
        )
    };
    let texts: Vec<String> = tool_lines(&tool, 60, &PathDisplay::VERBATIM)
        .iter()
        .map(plain)
        .collect();
    assert_eq!(texts.len(), 1);
    assert_eq!(
        texts[0].trim(),
        "⎿  Running in the background (↓ to manage)"
    );
}

// --- markdown 表格（`docs/ui/markdown.md`）---

/// 每条内容行的纯文字（各 span 内容拼接）。
fn rendered_rows(painted: &[Vec<Span<'static>>]) -> Vec<String> {
    painted
        .iter()
        .map(|r| r.iter().map(|s| s.content.as_ref()).collect::<String>())
        .collect()
}

/// 表格网格的渲染列宽，从 `┌──┬──┐` 顶边读出——夹在盒子里的那几格。
fn column_span_widths(painted: &[String]) -> Vec<usize> {
    // 表格在消息里时，边框可能带着项目符号（`● ┌──…`）。
    let top = painted
        .iter()
        .find_map(|r| r.find('┌').map(|i| &r[i..]))
        .expect("a grid top border");
    let inside = top.trim().trim_start_matches('┌').trim_end_matches('┐');
    inside
        .split('┬')
        .map(|seg| cols(seg).saturating_sub(2))
        .collect()
}
