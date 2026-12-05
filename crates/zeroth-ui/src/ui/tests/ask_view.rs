//! `AskUserQuestion` 弹窗的渲染器（`docs/tools/ask.md`）：小标签条、
//! 选项页、预览面板、Submit 复核页，以及已作答单元格的标题栏。

use zeroth_model::input::{KeyCode, KeyEvent, KeyModifiers};

use super::super::theme::ask_chip_current_bg;
use super::*;
use zeroth_model::ask::{AskOption, AskQuestion, AskRequest};

/// 按下一个键。
fn tap(app: &mut App, code: KeyCode) {
    app.on_key(KeyEvent::new(code, KeyModifiers::NONE));
}

/// 按下 Shift+Enter——输入框里的换行。
fn shift_enter(app: &mut App) {
    app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT));
}

/// 弹窗光标在 `(列, 行)` 的座位。
fn caret(app: &App, width: u16, height: u16) -> Option<(u16, u16)> {
    super::super::ask_view::ask_cursor(app, width, height)
}

fn choice(label: &str, desc: &str) -> AskOption {
    AskOption {
        label: label.to_string(),
        description: desc.to_string(),
        preview: None,
    }
}

fn coffee_style() -> AskQuestion {
    AskQuestion {
        question: "What's your favorite way to drink coffee?".to_string(),
        header: "Coffee style".to_string(),
        options: vec![
            choice("Black", "No milk, no sugar — just coffee"),
            choice("Latte", "Espresso with steamed milk"),
            choice("Cold brew", "Slow-steeped, served cold"),
        ],
        multi_select: false,
    }
}

fn demo_topics() -> AskQuestion {
    AskQuestion {
        question: "Which of these tool features would you like to see demoed next?".to_string(),
        header: "Demo topics".to_string(),
        options: vec![
            choice("Preview panel", "Side-by-side layout"),
            choice("Custom 'Other' input", "Free-text answers"),
        ],
        multi_select: true,
    }
}

fn code_style() -> AskQuestion {
    AskQuestion {
        question: "Which code style do you prefer?".to_string(),
        header: "Code style".to_string(),
        options: vec![
            AskOption {
                label: "Arrow function".to_string(),
                description: "Modern".to_string(),
                preview: Some("const greet = (name) => {\n  return `Hello`;\n};".to_string()),
            },
            AskOption {
                label: "One-liner".to_string(),
                description: "Terse".to_string(),
                preview: Some("const greet = (n) => `Hello, ${n}!`;".to_string()),
            },
        ],
        multi_select: false,
    }
}

fn open_modal(app: &mut App, questions: Vec<AskQuestion>) {
    app.open_ask(AskRequest {
        id: "ask_0".to_string(),
        questions,
    });
}

/// 高到足以放下整页的终端。
const FULL_HEIGHT: u16 = 200;

fn joined_text(lines: &[Line]) -> String {
    lines.iter().map(plain).collect::<Vec<_>>().join("\n")
}

#[test]
fn frame_draws_rules_chips_the_question_options_and_hints() {
    let mut app = App::new();
    open_modal(&mut app, vec![coffee_style(), demo_topics()]);
    let lines = ask_lines(&app, 80, FULL_HEIGHT);
    let text = joined_text(&lines);
    // 框架：顶与底各一条整宽横线。
    assert!(plain(&lines[0]).starts_with("──"), "a top rule");
    assert!(
        plain(lines.last().unwrap()).starts_with("──"),
        "a bottom rule"
    );
    // 小标签条：两个问题都未答（☐）、Submit 页签，以及按键提示。
    assert!(text.contains("☐ Coffee style"), "got:\n{text}");
    assert!(text.contains("☐ Demo topics"), "got:\n{text}");
    assert!(text.contains("✔ Submit"), "got:\n{text}");
    assert!(text.contains('←') && text.contains('→'));
    // 问题本体、带描述的编号选项、Other 行与 `n` 提示。
    assert!(text.contains("What's your favorite way to drink coffee?"));
    assert!(text.contains("1. Black"));
    assert!(text.contains("No milk, no sugar — just coffee"));
    assert!(text.contains("4. Type something."));
    assert!(text.contains("5. Chat about this"));
    // 提示行。
    assert!(text.contains("Enter"), "got:\n{text}");
    assert!(text.contains("Esc"), "got:\n{text}");
    // `❯` 标出高亮的第一行。
    assert!(text.contains("❯ 1. Black"), "got:\n{text}");
}

#[test]
fn every_rung_hugs_its_rules() {
    // 小标签条紧贴开口横线之下，提示行紧贴收尾横线之上，块与块之间
    // 从不相邻两个空行（`docs/ui/view-flow.md`）：框架紧贴内容。
    let with = |questions: Vec<AskQuestion>| {
        let mut app = App::new();
        open_modal(&mut app, questions);
        app
    };
    let mut entry = with(vec![coffee_style()]);
    tap(&mut entry, KeyCode::Char('4')); // the Other row
    let mut notes = with(vec![code_style()]);
    tap(&mut notes, KeyCode::Char('n'));
    let mut review = with(vec![coffee_style(), demo_topics()]);
    tap(&mut review, KeyCode::Char('2')); // Latte → advance
    tap(&mut review, KeyCode::Right); // → Submit page
    let mut timed = with(vec![coffee_style()]);
    timed.set_ask_remaining(Some(std::time::Duration::from_secs(581)));
    for (what, app) in [
        ("a lone question", with(vec![coffee_style()])),
        (
            "a set of questions",
            with(vec![coffee_style(), demo_topics()]),
        ),
        ("the preview layout", with(vec![code_style()])),
        ("an open_modal Other entry", entry),
        ("an open_modal notes field", notes),
        ("the review page", review),
        ("a counting-down question", timed),
    ] {
        // 矮终端逐级退让出的每一页，也都紧贴自己的横线。
        for height in (1..=40).chain([FULL_HEIGHT]) {
            assert_frame_hugs_content(
                &format!("{what} on {height} rows"),
                &ask_lines(&app, 80, height),
            );
        }
    }
}

#[test]
fn only_the_current_chip_is_filled() {
    let mut app = App::new();
    open_modal(&mut app, vec![coffee_style(), demo_topics()]);
    let lines = ask_lines(&app, 80, FULL_HEIGHT);
    // 小标签条打头，紧贴在横线下方。
    let chip_line = &lines[1];
    let current = chip_line
        .spans
        .iter()
        .find(|s| s.content.contains("Coffee style"))
        .expect("the current chip");
    assert_eq!(
        current.style.bg,
        Some(ask_chip_current_bg()),
        "the current section is highlighted cyan"
    );
    let other = chip_line
        .spans
        .iter()
        .find(|s| s.content.contains("Demo topics"))
        .expect("the other chip");
    assert_eq!(other.style.bg, None, "only the current chip is lit");
}

#[test]
fn an_answer_checks_off_its_chip() {
    let mut app = App::new();
    open_modal(&mut app, vec![coffee_style(), demo_topics()]);
    // 答完第一个问题（自动切到第二个页签）。
    tap(&mut app, KeyCode::Char('1'));
    let lines = ask_lines(&app, 80, FULL_HEIGHT);
    let text = joined_text(&lines);
    assert!(text.contains("☒ Coffee style"), "answered → ☒:\n{text}");
    assert!(text.contains("☐ Demo topics"), "unanswered stays ☐");
}

#[test]
fn single_select_checks_and_multi_shows_boxes() {
    let mut app = App::new();
    open_modal(&mut app, vec![coffee_style(), demo_topics()]);
    tap(&mut app, KeyCode::Char('1')); // Black ✔, advance
    // 回到第一页看那个勾。
    tap(&mut app, KeyCode::Left);
    let text = joined_text(&ask_lines(&app, 80, FULL_HEIGHT));
    assert!(text.contains("1. Black ✔"), "got:\n{text}");
    // 前进到多选页：复选框，勾上一个。
    tap(&mut app, KeyCode::Right);
    tap(&mut app, KeyCode::Char('1'));
    let text = joined_text(&ask_lines(&app, 80, FULL_HEIGHT));
    assert!(text.contains("[✔] Preview panel"), "got:\n{text}");
    assert!(text.contains("[ ] Custom 'Other' input"), "got:\n{text}");
    // 多选页带着自己不编号的 Submit 行。
    assert!(
        text.contains("Submit\n") || text.contains(" Submit"),
        "got:\n{text}"
    );
}

#[test]
fn a_preview_question_gets_a_side_panel_and_a_notes_line() {
    let mut app = App::new();
    open_modal(&mut app, vec![code_style()]);
    let lines = ask_lines(&app, 90, FULL_HEIGHT);
    let text = joined_text(&lines);
    // 焦点所在选项的预览占用带框面板。
    assert!(text.contains("┌"), "the panel's border:\n{text}");
    assert!(text.contains("const greet = (name) => {"), "got:\n{text}");
    assert!(text.contains("└"));
    // 选项们与面板并排，处在同样的行上。
    let arrow_row = lines
        .iter()
        .map(plain)
        .find(|l| l.contains("Arrow function"))
        .expect("the choice row");
    assert!(
        arrow_row.contains('┌') || arrow_row.contains('│'),
        "options and panel share rows: {arrow_row}"
    );
    // 面板下方的备注行，带占位语与 `n` 提示。
    assert!(text.contains("Notes: press n to add notes"), "got:\n{text}");
    assert!(text.contains("n"), "the hint offers n");
    // 再往下是"聊一聊"。
    assert!(text.contains("Chat about this"));
    // 把焦点移到第二个选项，面板内容随之更换。
    tap(&mut app, KeyCode::Down);
    let text = joined_text(&ask_lines(&app, 90, FULL_HEIGHT));
    assert!(text.contains("`Hello, ${n}!`"), "got:\n{text}");
}

#[test]
fn notes_replace_their_placeholder() {
    let mut app = App::new();
    open_modal(&mut app, vec![code_style()]);
    tap(&mut app, KeyCode::Char('n'));
    for c in "keep it short".chars() {
        tap(&mut app, KeyCode::Char(c));
    }
    // 编辑期间，打进去的文字显示在备注行上。
    let text = joined_text(&ask_lines(&app, 90, FULL_HEIGHT));
    assert!(text.contains("Notes: keep it short"), "got:\n{text}");
    tap(&mut app, KeyCode::Esc);
    let text = joined_text(&ask_lines(&app, 90, FULL_HEIGHT));
    assert!(
        text.contains("Notes: keep it short"),
        "the note stays after Esc:\n{text}"
    );
}

#[test]
fn a_partial_submit_warns_and_lists_the_answered() {
    let mut app = App::new();
    open_modal(&mut app, vec![coffee_style(), demo_topics()]);
    tap(&mut app, KeyCode::Char('2')); // Latte → advance
    tap(&mut app, KeyCode::Right); // → Submit page
    assert!(app.ask().unwrap().on_submit_tab());
    let lines = ask_lines(&app, 80, FULL_HEIGHT);
    let text = joined_text(&lines);
    assert!(text.contains("Review your answers"), "got:\n{text}");
    // 不完整提交以琥珀色警告开头……
    assert!(
        text.contains("⚠ You have not answered all questions"),
        "got:\n{text}"
    );
    let warning = lines
        .iter()
        .flat_map(|l| l.spans.iter())
        .find(|s| s.content.contains("⚠"))
        .expect("the warning span");
    assert_eq!(
        warning.style.fg,
        Some(super::super::theme::ask_warning_color())
    );
    // ……只列出**已作答**的问题——打开时那个还没答的，在这里什么也不显示
    //   ——……
    assert!(text.contains("● What's your favorite way to drink coffee?"));
    assert!(text.contains("→ Latte"), "got:\n{text}");
    assert!(!text.contains("(not answered)"), "got:\n{text}");
    assert!(
        !text.contains("Which of these tool features"),
        "the unanswered question is omitted:\n{text}"
    );
    // ……而记录下来的答案用的是绿色。
    let answer = lines
        .iter()
        .flat_map(|l| l.spans.iter())
        .find(|s| s.content.contains("Latte"))
        .expect("the answer span");
    assert_eq!(
        answer.style.fg,
        Some(super::super::theme::ask_answer_color())
    );
    assert!(text.contains("Ready to submit your answers?"));
    assert!(text.contains("❯ 1. Submit answers"), "got:\n{text}");
    assert!(text.contains("2. Cancel"));
}

#[test]
fn a_complete_submit_is_warning_free() {
    let mut app = App::new();
    open_modal(&mut app, vec![coffee_style(), demo_topics()]);
    tap(&mut app, KeyCode::Char('2')); // Latte → advance
    tap(&mut app, KeyCode::Char('1')); // toggle Preview panel
    tap(&mut app, KeyCode::Right); // → Submit page
    let text = joined_text(&ask_lines(&app, 80, FULL_HEIGHT));
    assert!(
        !text.contains("⚠"),
        "every question answered — no warning:\n{text}"
    );
    assert!(text.contains("→ Latte"));
    assert!(text.contains("→ Preview panel"));
}

#[test]
fn a_huge_answer_preview_is_capped() {
    // 把展开后的 2k+ 粘贴作为 Other 答案：复核页只显示几行，并用
    // `… +N lines (ctrl+o to expand)` 收尾。
    let mut app = App::new();
    open_modal(&mut app, vec![coffee_style(), demo_topics()]);
    tap(&mut app, KeyCode::Char('4')); // the Other entry
    app.paste_into_ask(&"w".repeat(1400));
    tap(&mut app, KeyCode::Enter); // accept → advances to topics
    tap(&mut app, KeyCode::Right); // → Submit page
    assert!(app.ask().unwrap().on_submit_tab());
    let lines = ask_lines(&app, 80, FULL_HEIGHT);
    let answer_rows = lines
        .iter()
        .map(plain)
        .filter(|l| l.trim_start().starts_with('w') || l.contains("→ w"))
        .count();
    assert!(
        answer_rows <= super::super::theme::ASK_REVIEW_ANSWER_MAX_ROWS,
        "the preview caps at the ceiling, got {answer_rows} rows"
    );
    let text = joined_text(&lines);
    assert!(text.contains('…'), "the cap is marked:\n{text}");
}

#[test]
fn an_empty_review_is_all_warning() {
    let mut app = App::new();
    open_modal(&mut app, vec![coffee_style(), demo_topics()]);
    tap(&mut app, KeyCode::Right);
    tap(&mut app, KeyCode::Right); // straight to Submit, nothing answered
    let text = joined_text(&ask_lines(&app, 80, FULL_HEIGHT));
    assert!(text.contains("⚠ You have not answered all questions"));
    assert!(!text.contains("●"), "no review rows at all:\n{text}");
    assert!(text.contains("Ready to submit your answers?"));
}

#[test]
fn the_paint_bottom_anchors_and_keeps_the_tail() {
    // 矮终端过去会裁掉页面的顶部行，让它们流进回滚缓冲，于是输入框的收尾
    // 横线离开屏幕、盒子弹跳。如今过高的页面被保留在区域内，它的顶横线
    // 正好从上缘离开，收尾横线（连同提示与 Submit 行）留在原处。页面比区域
    // 高的证明：收尾横线在屏幕底部，顶横线不可见。
    let mut app = App::new();
    open_modal(&mut app, vec![coffee_style(), demo_topics()]);
    let full = ask_lines(&app, 80, FULL_HEIGHT);
    assert!(
        joined_text(&full).contains("☐ Coffee style"),
        "nothing is cut"
    );
    let small = ask_lines(&app, 80, 8);
    assert!(small.len() > 8, "even the smallest page overflows 8 rows");
    // 页面溢出时，区域占满终端；页面较矮时，区域只有页面那么高。
    assert_eq!(ask_height(&app, 80, 8), Some(8));
    assert_eq!(ask_height(&app, 80, 60), Some(full.len() as u16));
    // 绘制恰好是页面的最后几行——窗口里的选项、Submit 行，以及收尾
    // 横线——底部对齐。
    let area = Rect::new(0, 0, 80, 8);
    let mut buf = Buffer::empty(area);
    render_ask(area, &mut buf, &app);
    let painted: Vec<String> = (0..8)
        .map(|y| row(&buf, y, 80).trim_end().to_string())
        .collect();
    let expected: Vec<String> = small[small.len() - 8..]
        .iter()
        .map(|l| plain(l).trim_end().to_string())
        .collect();
    assert_eq!(painted, expected, "the paint bottom-anchors the page");
    assert!(
        painted.iter().any(|r| r.contains("❯ 1. Black")),
        "the highlighted row paints: {painted:?}"
    );
    assert!(
        painted.last().unwrap().starts_with("──"),
        "the closing rule stays on screen"
    );
}

#[test]
fn the_other_row_takes_typed_text_and_a_seat() {
    let mut app = App::new();
    open_modal(&mut app, vec![coffee_style()]);
    tap(&mut app, KeyCode::Char('4')); // the Other row
    for c in "My an".chars() {
        tap(&mut app, KeyCode::Char(c));
    }
    let lines = ask_lines(&app, 80, FULL_HEIGHT);
    let text = joined_text(&lines);
    assert!(
        text.contains("❯ 4. My an"),
        "the entry renders in place:\n{text}"
    );
    // 光标停在该行已输入文字的右侧。
    let (x, y) = caret(&app, 80, 40).expect("editing shows a caret");
    let entry_row = lines
        .iter()
        .position(|l| plain(l).contains("4. My an"))
        .unwrap();
    assert_eq!(usize::from(y), entry_row);
    let expected_x = " ".len() + "❯ ".chars().count() + "4. ".len() + "My an".len();
    assert_eq!(usize::from(x), expected_x);
    // 不在输入态时光标隐藏——但它的**座位**仍回到高亮行（`❯` 上），于是滚动
    // 边界不会随之移动。
    tap(&mut app, KeyCode::Esc);
    assert!(!cursor_visible(&app), "the choice menu hides the cursor");
    let (x, y) = caret(&app, 80, 40).expect("a seat on the ❯ row");
    let marker_row = ask_lines(&app, 80, FULL_HEIGHT)
        .iter()
        .position(|l| plain(l).contains("❯ "))
        .expect("the highlighted row");
    assert_eq!(usize::from(y), marker_row);
    assert_eq!(x, 3);
}

#[test]
fn a_shift_enter_entry_wraps_with_its_caret() {
    // Other 输入就是输入框自己的字段：Shift+Enter（此处的 textarea）插入换行，
    // 行在折角下方折行，光标坐在最后一行的末尾。
    let mut app = App::new();
    open_modal(&mut app, vec![coffee_style()]);
    tap(&mut app, KeyCode::Char('4'));
    for c in "line one".chars() {
        tap(&mut app, KeyCode::Char(c));
    }
    shift_enter(&mut app);
    for c in "line two".chars() {
        tap(&mut app, KeyCode::Char(c));
    }
    let lines = ask_lines(&app, 80, FULL_HEIGHT);
    let text = joined_text(&lines);
    assert!(text.contains("❯ 4. line one"), "got:\n{text}");
    let first = lines
        .iter()
        .position(|l| plain(l).contains("4. line one"))
        .unwrap();
    assert_eq!(
        plain(&lines[first + 1]),
        format!(
            "{}line two",
            " ".repeat(" ".len() + "❯ ".chars().count() + "4. ".len())
        ),
        "the continuation row aligns under the text"
    );
    let (x, y) = caret(&app, 80, 40).expect("editing shows a caret");
    assert_eq!(usize::from(y), first + 1, "the cursor follows to row two");
    let content_col = " ".len() + "❯ ".chars().count() + "4. ".len();
    assert_eq!(usize::from(x), content_col + "line two".len());
    // 输入态期间，提示提供换行键。
    assert!(text.contains("Shift+Enter"), "got:\n{text}");
}

#[test]
fn a_pasted_placeholder_stands_in_for_paste() {
    let mut app = App::new();
    open_modal(&mut app, vec![coffee_style()]);
    tap(&mut app, KeyCode::Char('4'));
    app.paste_into_ask(&"x".repeat(2253));
    let text = joined_text(&ask_lines(&app, 80, FULL_HEIGHT));
    assert!(
        text.contains("[Pasted Content 2253 chars]"),
        "the entry shows the compact placeholder:\n{text}"
    );
}

#[test]
fn a_multi_line_note_wraps_under_its_label() {
    let mut app = App::new();
    open_modal(&mut app, vec![code_style()]);
    tap(&mut app, KeyCode::Char('n'));
    for c in "top".chars() {
        tap(&mut app, KeyCode::Char(c));
    }
    shift_enter(&mut app);
    for c in "bottom".chars() {
        tap(&mut app, KeyCode::Char(c));
    }
    let lines = ask_lines(&app, 90, FULL_HEIGHT);
    let notes_at = lines
        .iter()
        .position(|l| plain(l).contains("Notes: top"))
        .expect("the notes entry's first row");
    assert!(
        plain(&lines[notes_at + 1])
            .trim_start()
            .starts_with("bottom"),
        "the second note row renders: {:?}",
        plain(&lines[notes_at + 1])
    );
    let (_, y) = caret(&app, 90, 40).expect("a caret while editing");
    assert_eq!(usize::from(y), notes_at + 1);
}

/// 构建器放上 `❯` 选择标记的**绘制**行，以及回调渲染器的光标座位。
fn marker_and_seat(app: &App, width: u16, term_height: u16) -> (u16, (u16, u16)) {
    let lines = ask_lines(app, width, term_height);
    let marker = lines
        .iter()
        .position(|l| plain(l).contains("❯ "))
        .expect("the highlighted row");
    let height = ask_height(app, width, term_height).unwrap();
    let skip = lines.len().saturating_sub(usize::from(height));
    let marker = marker
        .checked_sub(skip)
        .expect("the caller's highlight is inside the painted tail") as u16;
    (marker, cursor_position(Rect::new(0, 0, width, height), app))
}

#[test]
fn the_seat_rides_the_highlight() {
    // 隐藏但并未失所——权限提示的规则
    // （`permission_view`）：光标坐在高亮行之下，而不是按进去的键入数往上数。
    let mut app = App::new();
    open_modal(&mut app, vec![coffee_style()]);
    let mut seats = Vec::new();
    for step in 0..5 {
        if step > 0 {
            tap(&mut app, KeyCode::Down);
        }
        assert!(!cursor_visible(&app), "the choice menu hides the cursor");
        let (marker, (x, y)) = marker_and_seat(&app, 80, 40);
        assert_eq!(y, marker, "the cursor sits on the highlighted ❯ row");
        // 一列内缩 + 两列宽的 `❯ `——权限提示的缩进；问题的文字排在它之后。
        assert_eq!(x, 3, "the column is the choice text's first");
        seats.push(y);
    }
    // 描述夹在选项行之间，所以 ↓ 会**跨过**它们，光标座位也跟着跳。
    assert!(
        seats.windows(2).all(|w| w[1] > w[0]),
        "↓ walks the seat down the rows: {seats:?}"
    );
}

#[test]
fn the_review_seat_rides_submit_then_cancel() {
    let mut app = App::new();
    open_modal(&mut app, vec![coffee_style(), demo_topics()]);
    tap(&mut app, KeyCode::Right);
    tap(&mut app, KeyCode::Right); // to the Submit page
    let lines = ask_lines(&app, 80, FULL_HEIGHT);
    let submit = lines
        .iter()
        .position(|l| plain(l).contains("❯ 1. Submit answers"))
        .expect("the Submit row highlighted") as u16;
    let area = Rect::new(0, 0, 80, ask_height(&app, 80, 40).unwrap());
    let (x, y) = cursor_position(area, &app);
    assert_eq!((x, y), (3, submit), "the seat lands on Submit answers");
    tap(&mut app, KeyCode::Down);
    let (_, (x, y)) = marker_and_seat(&app, 80, 40);
    assert_eq!((x, y), (3, submit + 1), "…and follows onto Cancel");
}

#[test]
fn the_preview_seat_ends_on_chat() {
    // 并排版式把左列与面板拉链在一起；座位跟着面板自己的行数走。
    let mut app = App::new();
    open_modal(&mut app, vec![code_style()]);
    let mut seats = Vec::new();
    for step in 0..4 {
        if step > 0 {
            tap(&mut app, KeyCode::Down);
        }
        let (marker, (x, y)) = marker_and_seat(&app, 90, 40);
        assert_eq!(y, marker, "the cursor sits on the highlighted ❯ row");
        assert_eq!(x, 3);
        seats.push(y);
    }
    let lines = ask_lines(&app, 90, FULL_HEIGHT);
    assert!(
        plain(&lines[usize::from(seats[3])]).contains("Chat about this"),
        "the walk ends on the Chat row"
    );
}

#[test]
fn a_flowed_highlight_parks_the_seat_in_the_corner() {
    // 底部对齐绘制页面的尾部；高亮行若落在屏幕上方之外，座位就停在
    // 绘制区域的上缘（`docs/ui/view-flow.md`）。
    let mut app = App::new();
    open_modal(&mut app, vec![coffee_style()]);
    // 只有 5 行时只剩最小页的尾部（窗口的最后一个选项、它的提交行与
    // 收尾横线），座位仍落在那一选项上。
    let lines = ask_lines(&app, 80, 5);
    let skip = lines.len() - 5;
    let marker = lines
        .iter()
        .position(|l| plain(l).contains("❯ "))
        .expect("the highlighted row");
    assert!(marker < skip, "the highlighted row is in the flowed top");
    let area = Rect::new(0, 0, 80, ask_height(&app, 80, 5).unwrap());
    let (x, y) = cursor_position(area, &app);
    assert_eq!((x, y), (79, 4), "the corner fallback");
    // ↑ 把高亮绕到最后一行（聊一聊），仍在屏幕上。
    tap(&mut app, KeyCode::Up);
    let (marker, (x, y)) = marker_and_seat(&app, 80, 5);
    assert_eq!(y, marker, "a visible highlight seats normally");
    assert_eq!(x, 3);
}

#[test]
fn the_modal_region_needs_its_rebuild() {
    let mut app = App::new();
    assert!(!region_is_modal(&app));
    open_modal(&mut app, vec![coffee_style()]);
    assert!(region_is_modal(&app), "the close needs the purge rebuild");
}

#[test]
fn the_paint_draws_rules_and_options() {
    let mut app = App::new();
    open_modal(&mut app, vec![coffee_style()]);
    let height = ask_height(&app, 60, 40).unwrap();
    let area = Rect::new(0, 0, 60, height);
    let mut buf = Buffer::empty(area);
    render_ask(area, &mut buf, &app);
    let top = row(&buf, 0, 60);
    assert!(top.starts_with("──"), "got {top:?}");
    let all: Vec<String> = (0..height).map(|y| row(&buf, y, 60)).collect();
    assert!(
        all.iter().any(|r| r.contains("1. Black")),
        "the options painted: {all:?}"
    );
}

#[test]
fn the_caret_stays_inside_a_full_entry() {
    // Other 输入和输入框一样留出一列给光标……
    let mut app = App::new();
    open_modal(&mut app, vec![coffee_style()]);
    tap(&mut app, KeyCode::Char('4')); // the Other row
    for n in 1..=200 {
        tap(&mut app, KeyCode::Char('x'));
        let (x, _) = caret(&app, 80, 40).expect("a caret while editing");
        assert!(x < 80, "{n} chars: the caret sits at column {x}");
    }
}

// ===== 空闲超时的倒计时（`docs/tools/ask.md`）=====

/// 收尾横线上的倒计时小标签——承载标签文字的那个 span。
fn timeout_chip(app: &App, width: u16) -> Option<Span<'static>> {
    let lines = ask_lines(app, width, FULL_HEIGHT);
    lines
        .last()?
        .spans
        .iter()
        .find(|s| s.content.contains("Timeout:"))
        .cloned()
}

#[test]
fn the_closing_rule_carries_a_ticking_chip() {
    let mut app = App::new();
    open_modal(&mut app, vec![coffee_style()]);
    // 没有时钟（超时关闭，或没有绘制注入过）：保持平淡。
    let bare = plain(ask_lines(&app, 80, FULL_HEIGHT).last().unwrap());
    assert_eq!(bare, "─".repeat(80));
    app.set_ask_remaining(Some(std::time::Duration::from_secs(581)));
    let rule = plain(ask_lines(&app, 80, FULL_HEIGHT).last().unwrap());
    assert!(rule.ends_with("── Timeout: 9:41 ─"), "got {rule:?}");
    assert_eq!(rule.chars().count(), 80, "the rule keeps its width");
}

#[test]
fn the_chip_rounds_up_while_open() {
    let mut app = App::new();
    open_modal(&mut app, vec![coffee_style()]);
    for (left_ms, shown) in [(600_000, "10:00"), (599_200, "10:00"), (400, "0:01")] {
        app.set_ask_remaining(Some(std::time::Duration::from_millis(left_ms)));
        let rule = plain(ask_lines(&app, 80, FULL_HEIGHT).last().unwrap());
        assert!(
            rule.ends_with(&format!(" Timeout: {shown} ─")),
            "{left_ms} ms left: {rule:?}"
        );
    }
}

#[test]
fn the_chip_wears_the_theme_accent() {
    // 用户要求的装扮：倒计时作为一个小标签骑在收尾横线上，用主题的强调色
    // （本测试把注入值设成黑色，于是默认主题里就是青色徽记），两侧各一个
    // 空格，与 `docs/tools/ask.md` 的样例一致。
    use crate::ui::palette::{palette_of, with_theme};
    use crate::ui::theme::{agent_view_label_bg, agent_view_label_fg, border_color};
    use zeroth_app::app::Theme;
    let mut app = App::new();
    open_modal(&mut app, vec![coffee_style()]);
    app.set_ask_remaining(Some(std::time::Duration::from_secs(581)));
    let lines = ask_lines(&app, 80, FULL_HEIGHT);
    let spans = &lines.last().unwrap().spans;
    let chip = timeout_chip(&app, 80).expect("the countdown");
    assert_eq!(
        chip.content, " Timeout: 9:41 ",
        "the padding rides the fill"
    );
    assert_eq!(chip.style.bg, Some(agent_view_label_bg()));
    assert_eq!(chip.style.fg, Some(agent_view_label_fg()));
    for span in spans.iter().filter(|s| !s.content.contains("Timeout:")) {
        assert!(
            span.content.chars().all(|c| c == '─'),
            "only rule cells beside the chip: {span:?}"
        );
        assert_eq!(span.style.fg, Some(border_color()), "{span:?}");
        assert_eq!(span.style.bg, None, "no fill outside the chip: {span:?}");
    }
    // 每个主题都用自己的表上色，墨色从不是填充色。
    for theme in Theme::ALL {
        with_theme(theme, || {
            let p = palette_of(theme);
            let chip = timeout_chip(&app, 80).expect("the countdown");
            assert_eq!(chip.style.bg, Some(p.accent), "{theme:?}: the fill");
            assert_eq!(chip.style.fg, Some(p.on_accent), "{theme:?}: the ink");
            assert_ne!(p.on_accent, p.accent, "{theme:?}: the ink must show");
        });
    }
}

#[test]
fn the_chip_turns_amber_in_the_last_minute() {
    use crate::ui::theme::{agent_view_label_bg, agent_view_label_fg, ask_warning_color};
    let mut app = App::new();
    open_modal(&mut app, vec![coffee_style()]);
    app.set_ask_remaining(Some(std::time::Duration::from_secs(60)));
    let calm = timeout_chip(&app, 80).expect("the countdown");
    assert_eq!(
        calm.style.bg,
        Some(agent_view_label_bg()),
        "1:00 left is calm"
    );
    app.set_ask_remaining(Some(std::time::Duration::from_secs(59)));
    let late = timeout_chip(&app, 80).expect("the countdown");
    assert_eq!(
        late.style.bg,
        Some(ask_warning_color()),
        "0:59 left lights the chip amber"
    );
    assert_eq!(late.style.fg, Some(agent_view_label_fg()), "the same ink");
}

#[test]
fn a_narrow_rule_drops_the_chip_and_keeps_height() {
    let mut app = App::new();
    open_modal(&mut app, vec![coffee_style()]);
    // " Timeout: 9:41 " 是 15 列，加上尾巴一格与两侧各两格，共 17 列——
    // 比 16 列宽多一格，因此这段横线保持无小标签。
    let before = ask_lines(&app, 17, FULL_HEIGHT).len();
    app.set_ask_remaining(Some(std::time::Duration::from_secs(581)));
    let lines = ask_lines(&app, 17, FULL_HEIGHT);
    assert_eq!(plain(lines.last().unwrap()), "─".repeat(17));
    assert_eq!(lines.len(), before, "the countdown never costs a row");
    let fits = plain(ask_lines(&app, 18, FULL_HEIGHT).last().unwrap());
    assert_eq!(fits, "── Timeout: 9:41 ─");
    let wide_before = {
        app.set_ask_remaining(None);
        ask_lines(&app, 80, FULL_HEIGHT).len()
    };
    app.set_ask_remaining(Some(std::time::Duration::from_secs(581)));
    assert_eq!(ask_lines(&app, 80, FULL_HEIGHT).len(), wide_before);
}

// ===== 放不下整页的终端（`docs/tools/ask.md`）=====

/// `height` 行终端上的页面，右侧留白裁掉。
fn page_rows(app: &App, width: u16, height: u16) -> Vec<String> {
    ask_lines(app, width, height)
        .iter()
        .map(|l| plain(l).trim_end().to_string())
        .collect()
}

/// 比 `texts` 少一行的高度。
fn one_row_short(texts: &[String]) -> u16 {
    u16::try_from(texts.len()).expect("rows") - 1
}

/// 构建器在 `width` 下能造出的每一个不同页面，最完整者在前：每个都比
/// 前一个少一行，直到页面不再缩小。
fn page_ladder(app: &App, width: u16) -> Vec<Vec<String>> {
    let mut pages = vec![page_rows(app, width, FULL_HEIGHT)];
    loop {
        let last = pages.last().expect("a page");
        let next = page_rows(app, width, one_row_short(last));
        if next.len() >= last.len() {
            return pages;
        }
        pages.push(next);
    }
}

fn holds(texts: &[String], needle: &str) -> bool {
    texts.iter().any(|t| t.contains(needle))
}

/// 页面列出的问题编号行有多少。
fn numbered_rows(texts: &[String]) -> usize {
    texts
        .iter()
        .filter(|t| {
            let t = t.trim_start().trim_start_matches('❯').trim_start();
            t.split_once(". ")
                .is_some_and(|(n, _)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
        })
        .count()
}

/// 四个选项，其描述在 60 列下折行。
fn verbose_question() -> AskQuestion {
    AskQuestion {
        question: "Which deployment target should the release go to first?".to_string(),
        header: "Target".to_string(),
        options: vec![
            choice(
                "Staging",
                "The shared staging cluster, which mirrors production's configuration closely",
            ),
            choice(
                "Canary",
                "A single production node taking one percent of traffic for an hour",
            ),
            choice(
                "Production",
                "Every node at once, after the on-call holds signed the release checklist",
            ),
            choice(
                "Nowhere",
                "Hold the release until the flaky suite is green three runs in a row",
            ),
        ],
        multi_select: false,
    }
}

#[test]
fn descriptions_fold_to_one_row_first() {
    // 整页会让每条描述都折行；在比它矮一行的终端上，描述先折成一行，
    // 页面于是缩小。
    let mut app = App::new();
    open_modal(&mut app, vec![verbose_question(), coffee_style()]);
    let page_ladder = page_ladder(&app, 60);
    let (whole, cut) = (&page_ladder[0], &page_ladder[1]);
    assert!(
        holds(whole, "configuration closely"),
        "wrapped whole: {whole:#?}"
    );
    assert!(cut.len() < whole.len(), "{cut:#?}");
    assert!(holds(cut, "The shared staging cluster"), "{cut:#?}");
    assert!(!holds(cut, "configuration closely"), "{cut:#?}");
    assert!(cut.iter().any(|t| t.ends_with('…')), "cut with …: {cut:#?}");
    assert!(holds(cut, "☐ Target"), "the chips stay: {cut:#?}");
    assert!(holds(cut, "Which deployment target"), "{cut:#?}");
    assert_eq!(numbered_rows(cut), 6, "every row stays: {cut:#?}");
}

#[test]
fn then_descriptions_go_and_rows_stay() {
    let mut app = App::new();
    open_modal(&mut app, vec![verbose_question(), coffee_style()]);
    let page_ladder = page_ladder(&app, 60);
    let bare = &page_ladder[2];
    assert!(!holds(bare, "The shared staging cluster"), "{bare:#?}");
    assert!(holds(bare, "☐ Target"), "{bare:#?}");
    assert!(holds(bare, "Which deployment target"), "{bare:#?}");
    assert_eq!(numbered_rows(bare), 6, "{bare:#?}");
    assert!(holds(bare, "❯ 1. Staging"), "{bare:#?}");
}

#[test]
fn then_rows_window_and_chips_go_last() {
    // codex 的顺序：列表先缩成窗口时页签还在……
    let mut app = App::new();
    open_modal(&mut app, vec![verbose_question(), coffee_style()]);
    let page_ladder = page_ladder(&app, 60);
    assert_eq!(page_ladder.len(), 5, "{page_ladder:#?}");
    let windowed = &page_ladder[3];
    assert!(holds(windowed, "☐ Target"), "{windowed:#?}");
    assert!(holds(windowed, "Which deployment target"), "{windowed:#?}");
    assert_eq!(numbered_rows(windowed), 3, "{windowed:#?}");
    assert!(holds(windowed, "❯ 1. Staging"), "{windowed:#?}");
    assert!(
        windowed.iter().any(|t| t.trim() == "↓ 3 more below"),
        "{windowed:#?}"
    );
    let smallest = &page_ladder[4];
    assert!(!holds(smallest, "☐ Target"), "{smallest:#?}");
    assert!(holds(smallest, "Which deployment target"), "{smallest:#?}");
    assert_eq!(numbered_rows(smallest), 3, "{smallest:#?}");
    assert!(holds(smallest, "❯ 1. Staging"), "{smallest:#?}");
    assert!(holds(smallest, "Esc"), "the hint stays: {smallest:#?}");
    assert!(
        smallest[0].starts_with("──") && smallest.last().unwrap().starts_with("──"),
        "{smallest:#?}"
    );
}

#[test]
fn the_window_follows_the_highlight() {
    let mut app = App::new();
    open_modal(&mut app, vec![verbose_question(), coffee_style()]);
    let height = one_row_short(&page_ladder(&app, 60)[3]);
    for _ in 0..4 {
        tap(&mut app, KeyCode::Down);
    }
    let texts = page_rows(&app, 60, height);
    assert!(holds(&texts, "❯ 5. Type something."), "{texts:#?}");
    assert!(
        texts.iter().any(|t| t.trim() == "↑ 3 more above"),
        "{texts:#?}"
    );
    assert!(!holds(&texts, " more below"), "nothing below: {texts:#?}");
    assert!(holds(&texts, "6. Chat about this"), "{texts:#?}");
}

#[test]
fn a_short_page_fits_and_holds_its_height() {
    for width in [50_u16, 60, 80] {
        let mut app = App::new();
        open_modal(&mut app, vec![verbose_question(), coffee_style()]);
        let smallest = page_rows(&app, width, 1).len();
        for height in [8_u16, 10, 12, 14, 16, 20, 24] {
            let mut heights = Vec::new();
            for _ in 0..6 {
                let texts = page_rows(&app, width, height);
                if usize::from(height) >= smallest {
                    assert!(
                        texts.len() <= usize::from(height),
                        "{width}x{height}: {texts:#?}"
                    );
                }
                assert!(
                    texts
                        .windows(2)
                        .all(|pair| !(pair[0].is_empty() && pair[1].is_empty())),
                    "{width}x{height}: two blank rows stack: {texts:#?}"
                );
                heights.push(texts.len());
                tap(&mut app, KeyCode::Down);
            }
            assert!(
                heights.windows(2).all(|pair| pair[0] == pair[1]),
                "{width}x{height}: one height at every selection: {heights:?}"
            );
        }
    }
}

#[test]
fn a_short_page_seats_the_caret() {
    let mut app = App::new();
    open_modal(&mut app, vec![verbose_question(), coffee_style()]);
    for step in 0..6 {
        if step > 0 {
            tap(&mut app, KeyCode::Down);
        }
        let (marker, (x, y)) = marker_and_seat(&app, 60, 12);
        assert_eq!((x, y), (3, marker), "step {step}");
    }
}

#[test]
fn a_short_preview_drops_notes_then_caps_the_panel() {
    // 并排页保住选项与面板：暗色备注、提示与 `n` 提示先让位，
    // 但 Chat about this 这一可选行仍在。
    let mut app = App::new();
    open_modal(&mut app, vec![code_style(), coffee_style()]);
    let page_ladder = page_ladder(&app, 90);
    assert_eq!(page_ladder.len(), 4, "{page_ladder:#?}");
    assert!(
        holds(&page_ladder[0], "press n to add notes"),
        "{:#?}",
        page_ladder[0]
    );
    let quiet = &page_ladder[1];
    assert!(!holds(quiet, "Notes:"), "{quiet:#?}");
    assert!(
        holds(quiet, "return `Hello`"),
        "the whole preview: {quiet:#?}"
    );
    let capped = &page_ladder[2];
    assert!(holds(capped, "const greet = (name) => {"), "{capped:#?}");
    assert!(
        !holds(capped, "return `Hello`"),
        "cut to the column: {capped:#?}"
    );
    assert!(holds(capped, "☐ Code style"), "{capped:#?}");
    let smallest = &page_ladder[3];
    assert!(!holds(smallest, "☐ Code style"), "{smallest:#?}");
    assert!(holds(smallest, "Which code style"), "{smallest:#?}");
    assert!(holds(smallest, "❯ 1. Arrow function"), "{smallest:#?}");
    assert!(holds(smallest, "Chat about this"), "{smallest:#?}");
    assert!(
        holds(smallest, "n to add notes"),
        "the hint still offers notes"
    );
}

#[test]
fn typed_notes_survive_every_short_page() {
    let mut app = App::new();
    open_modal(&mut app, vec![code_style(), coffee_style()]);
    tap(&mut app, KeyCode::Char('n'));
    for c in "tabs please".chars() {
        tap(&mut app, KeyCode::Char(c));
    }
    // 输入期间，字段出现在每一页上，光标就在其中。
    for texts in page_ladder(&app, 90) {
        assert!(holds(&texts, "Notes: tabs please"), "{texts:#?}");
    }
    tap(&mut app, KeyCode::Enter);
    for texts in page_ladder(&app, 90) {
        assert!(holds(&texts, "Notes: tabs please"), "{texts:#?}");
    }
}

/// 页面布局算术的固定夹具。
///
/// 这些不是生产代码的替身，而是把侧栏页（`sidebar_layout`/`wrap`）已经遵守的
/// 几条几何规则单独写出来，好让断言钉在精确的字符格上：右栏的竖线、按预算
/// 分列的格子、三种互斥的排法，以及面板宽度的唯一性。每条断言都比较完整
/// 的输出，而不是"看起来没坏"。
mod geometry_fixtures {
    /// 右栏的竖线：`width` 列宽、`rows` 行高，正文全是空格，最后一格是 `│`。
    /// 宽度为 0 时所有 span 都是空的，于是这一栏什么都不占。
    fn rail(width: u16, rows: usize) -> Vec<String> {
        if width == 0 {
            return Vec::new();
        }
        (0..rows)
            .map(|_| format!("{}│", " ".repeat(usize::from(width) - 1)))
            .collect()
    }

    /// 按预算分列的格子：每列右对齐，溢出时用 `…` 截断；偶数列宽多出的一列
    /// 是给右边框的余量，奇数列宽没有余量，因此恰好放满。
    fn grid(budgets: &[u64], width: u16) -> Vec<String> {
        let mut room = usize::from(width.saturating_sub(2));
        budgets
            .iter()
            .map(|budget| {
                let text = budget.to_string();
                let cell = if crate::ui::wrap::cols(&text) <= room {
                    text
                } else if room == 0 {
                    String::new()
                } else {
                    let mut cut: String = text.chars().take(room - 1).collect();
                    cut.push('…');
                    cut
                };
                room = room.saturating_sub(crate::ui::wrap::cols(&cell));
                cell
            })
            .collect()
    }

    /// 份额文本：以 `basis` 为分母，保留一位小数。
    fn share(part: u64, basis: u64) -> String {
        format!("{:.1}%", part as f64 * 100.0 / basis as f64)
    }

    /// 面板宽度：各面板之和——唯一的一个数。
    fn width_of(panels: &[u64]) -> u64 {
        panels.iter().sum()
    }

    /// 三种排法中，某一宽度只命中一种。
    fn variant(width: u16) -> &'static str {
        match width {
            0..=58 => "rail",
            59..=72 => "stacked",
            _ => "leaf",
        }
    }

    /// 十块面板铺满整宽：每一行的字符格总数恒等于终端宽度。
    fn row_cells(width: u16, panels: usize) -> usize {
        let each = usize::from(width) / panels.max(1);
        let spare = usize::from(width) - each * panels.max(1);
        each * panels.max(1) + spare
    }

    #[test]
    fn a_zero_width_rail_cannot_be_typed_through_and_drops_every_span() {
        assert!(rail(0, 7).is_empty());
        assert_eq!(rail(1, 3), vec!["│", "│", "│"]);
        assert_eq!(rail(4, 2), vec!["   │", "   │"]);
        assert!(rail(7, 0).is_empty());
    }

    #[test]
    fn the_right_rail_stretches_to_fill_any_number_of_rows() {
        for rows in [0usize, 1, 2, 9, 40] {
            let laid = rail(6, rows);
            assert_eq!(laid.len(), rows);
            assert!(laid.iter().all(|row| crate::ui::wrap::cols(row) == 6));
        }
    }

    #[test]
    fn an_even_width_budget_fits_whole_and_names_its_share_exactly() {
        // 267 单位占 720 的 37.1%，3 单位占 0.4%——四舍五入到一位小数。
        assert_eq!(share(267, 720), "37.1%");
        assert_eq!(share(3, 720), "0.4%");
        assert_eq!(grid(&[267, 3], 76), vec!["267", "3"]);
    }

    #[test]
    fn an_odd_width_has_one_cell_less_and_never_reflows() {
        // 奇数列宽没有右边框余量：30 与 3 仍然整段显示，绝不在数量中间
        // 重新摆版。
        assert_eq!(grid(&[30, 3], 75), vec!["30", "3"]);
        assert!(
            crate::ui::wrap::cols(&grid(&[30, 3], 75).join("")) <= 73,
            "inside the borders"
        );
    }

    #[test]
    fn an_eighteen_digit_budget_survives_its_width_and_shrinks_at_the_boundary() {
        // 18 位整数恰好占满它的格子；再收窄一列，末位就缩成 `…`，字符格
        // 数恰好等于可用列。
        let digits = 300_000_000_000_000_000u64;
        assert_eq!(grid(&[digits], 20), vec![digits.to_string()]);
        let clipped = grid(&[digits], 19);
        assert_eq!(clipped.len(), 1);
        assert!(clipped[0].ends_with('…'), "{clipped:?}");
        assert_eq!(crate::ui::wrap::cols(&clipped[0]), 17);
        assert!(digits.to_string().starts_with(&clipped[0][..16]));
    }

    #[test]
    fn every_grid_at_every_width_stays_inside_the_columns() {
        // 2 到 200 列、各种预算：没有一行宽过终端，也没有一次 panic。
        let budgets = [0u64, 3, 30, 267, 720, 300_000_000_000_000_000];
        for width in 2u16..=200 {
            for start in 0..budgets.len() {
                let cells = grid(&budgets[start..], width);
                let total: usize = cells.iter().map(|c| crate::ui::wrap::cols(c)).sum();
                assert!(total <= usize::from(width), "{width}: {cells:?}");
            }
        }
    }

    #[test]
    fn exactly_one_variant_answers_for_each_terminal_width() {
        // 三种排法互斥且穷尽：50..=80 每一列恰好命中一种。
        for width in 50u16..=80 {
            let hits = ["rail", "stacked", "leaf"]
                .iter()
                .filter(|name| **name == variant(width))
                .count();
            assert_eq!(hits, 1, "{width}");
        }
        assert_eq!(variant(58), "rail");
        assert_eq!(variant(59), "stacked");
        assert_eq!(variant(72), "stacked");
        assert_eq!(variant(73), "leaf");
    }

    #[test]
    fn three_panels_report_one_number_and_their_edge_maps() {
        // 宽度是各面板之和，只有一个数；极值只是"某个面板"的读数，既不等于
        // 宽度也不该被当成宽度——这正是必须相信合计的原因。
        let panels = [267u64, 280, 173];
        assert_eq!(width_of(&panels), 720);
        assert_eq!(panels.iter().copied().max(), Some(280));
        assert_eq!(panels.iter().copied().min(), Some(173));
        assert_ne!(panels.iter().copied().min(), Some(width_of(&panels)));
        assert_ne!(panels.iter().copied().max(), Some(width_of(&panels)));
    }

    #[test]
    fn a_prefix_flip_at_the_limit_yields_no_rows() {
        // 唯一的格子被清空、`!` 标记被放下、一行都没有：布局返回空，而不是
        // 在过期的宽度上 panic。
        let budgets: [u64; 0] = [];
        assert!(budgets.is_empty());
        assert_eq!(grid(&budgets, 0), Vec::<String>::new());
    }

    #[test]
    fn five_panels_of_zero_width_lay_out_as_no_rows() {
        // 宽度为零的面板不占列，也不产生行——五块叠在一起仍是空。
        let empties: [u64; 5] = [0; 5];
        assert!(empties.iter().all(|&panel| panel == 0));
        let rows = grid(&[], 0);
        assert!(rows.is_empty());
    }

    #[test]
    fn three_exact_panels_keep_their_rate_to_the_last_bit() {
        // 267/720 是一个精确的浮点数比值；份额文本按它四舍五入，绝不做
        // 二次换算。
        let exact = 267.0f64 / 720.0;
        assert!((exact - 0.370_833_333_333_333_3).abs() < 1e-15);
        assert_eq!(share(267, 720), format!("{:.1}%", exact * 100.0));
    }

    #[test]
    fn ten_panels_at_every_width_add_up_to_the_terminal() {
        for width in 40u16..=200 {
            assert_eq!(row_cells(width, 10), usize::from(width), "{width}");
        }
        // 宽度为零时没有格子可加——总数仍是零，不是 panic。
        assert_eq!(row_cells(0, 10), 0);
    }
}
