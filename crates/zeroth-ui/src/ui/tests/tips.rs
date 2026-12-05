//! 转轮提示行（`docs/ui/tips.md`）：文字与装扮、折行方式，以及它在状态行
//! 下方占用的条带几何。
//!
//! 这里钉的都是终端上最终出现的字符：`  ⎿  Tip:` 的位置、整行暗色、窄终端下
//! 的续行缩进，以及提示行与待办清单在条带里的先后。

use super::*;
use crate::ui::theme::tool_dim_color;
use crate::ui::wrap::cols;
use zeroth_app::tips::{TIP_DELAY, TIPS};
use zeroth_state::tasks::TaskStore;

/// 把缓冲区第 `y` 行可打印的字符拼起来，去掉行尾空白。
fn painted_row(buf: &Buffer, y: u16, width: u16) -> String {
    let mut text = String::new();
    for x in 0..width {
        text.push_str(buf[(x, y)].symbol());
    }
    text.trim_end().to_string()
}

/// 一个回合进行到一半的应用：提示游标播种在 `next`，时钟已走过 `elapsed`。
fn mid_turn(next: usize, elapsed: Duration) -> App {
    let mut app = App::new();
    app.seed_tips(next);
    app.record_user_message("go");
    app.begin_stream();
    app.set_status_times(elapsed, None);
    app
}

/// 边界面为 `app` 在 `width` 下算出的实时区高度（24 行终端）。
fn live_height_for(app: &App, width: u16) -> u16 {
    live_height(
        &app.editor.input,
        width,
        24,
        strip_has_status(app),
        0,
        hang_rows(app, width),
        0,
        0,
        0,
        0,
        0,
    )
}

/// 按实时区应有的高度开缓冲区并渲染 `app`。
fn painted(app: &App, width: u16) -> Buffer {
    let h = live_height_for(app, width);
    let mut buf = buffer(width, h);
    render_live(buf.area, &mut buf, app);
    buf
}

mod dress {
    use super::*;

    #[test]
    fn the_tip_hangs_in_the_gutter_behind_its_label() {
        let lines = tip_lines(
            "Press ? on an empty prompt to see the keyboard shortcuts",
            80,
        );
        let texts: Vec<String> = lines.iter().map(plain).collect();
        assert_eq!(
            texts,
            vec!["  ⎿  Tip: Press ? on an empty prompt to see the keyboard shortcuts".to_string()]
        );
    }

    #[test]
    fn the_tip_is_dim_throughout() {
        // 整行都暗：提示在工作旁边，从不与工作抢眼。
        for line in tip_lines(TIPS[0], 80) {
            for span in &line.spans {
                assert_eq!(span.style.fg, Some(tool_dim_color()), "{:?}", span.content);
            }
        }
    }

    #[test]
    fn a_tip_too_wide_for_the_terminal_wraps_under_the_gutter() {
        let tip = "Press ctrl+o to see the whole transcript and every tool's output";
        let width = 40;
        let texts: Vec<String> = tip_lines(tip, width).iter().map(plain).collect();
        assert!(texts.len() > 1, "{texts:?}");
        assert!(texts[0].starts_with("  ⎿  Tip: Press"), "{texts:?}");
        for text in &texts[1..] {
            assert!(
                text.starts_with("     "),
                "aligned under the text: {text:?}"
            );
            assert!(!text[5..].starts_with(' '), "no deeper indent: {text:?}");
        }
        for text in &texts {
            assert!(cols(text) <= usize::from(width), "{text:?} overflows");
        }
        let words: Vec<&str> = texts.iter().flat_map(|t| t.split_whitespace()).collect();
        assert_eq!(words.join(" "), format!("⎿ Tip: {tip}"), "nothing lost");
    }

    #[test]
    fn every_tip_fits_one_row_at_eighty_columns() {
        // 语料的纪律（docs/ui/tips.md）：在最常见的终端宽度上折行的提示，
        // 白白多占条带一行。
        for tip in TIPS {
            assert_eq!(tip_lines(tip, 80).len(), 1, "{tip:?} wraps at 80 columns");
        }
    }
}

mod strip {
    use super::*;

    #[test]
    fn render_live_hangs_the_tip_directly_under_the_status() {
        let app = mid_turn(0, TIP_DELAY + Duration::from_secs(2));
        let width = 80;
        assert_eq!(tip_rows(&app, width), 1);
        assert_eq!(hang_rows(&app, width), 1);
        let buf = painted(&app, width);
        assert!(
            painted_row(&buf, 0, width).contains("Working…"),
            "{:?}",
            painted_row(&buf, 0, width)
        );
        assert_eq!(
            painted_row(&buf, 1, width),
            format!("  ⎿  Tip: {}", TIPS[0])
        );
        assert_eq!(
            painted_row(&buf, 2, width),
            "",
            "the status slot's trailing gap"
        );
        assert!(
            painted_row(&buf, 3, width).starts_with('─'),
            "then the box's rule"
        );
        // 光标仍在输入行上，提示行已计入它上方的高度。
        assert_eq!(cursor_position(buf.area, &app).1, 4);
    }

    #[test]
    fn before_the_delay_the_strip_is_the_status_alone() {
        let app = mid_turn(0, Duration::from_secs(1));
        let width = 80;
        assert_eq!(tip_rows(&app, width), 0);
        let buf = painted(&app, width);
        assert!(painted_row(&buf, 0, width).contains("Working…"));
        assert_eq!(painted_row(&buf, 1, width), "");
        assert!(painted_row(&buf, 2, width).starts_with('─'));
    }

    #[test]
    fn the_strip_counts_the_tip_it_paints() {
        // `strip_content_rows` 是流式检查的廉价早退；它必须与
        // `strip_lines` 实际构造的内容（含提示）一致。
        let app = mid_turn(0, TIP_DELAY);
        let width = 80;
        let lines = crate::ui::live::strip_lines(&app, width, None, 0);
        let texts: Vec<String> = lines.iter().map(plain).collect();
        assert_eq!(texts.len(), 3, "{texts:?}");
        assert_eq!(texts[1], format!("  ⎿  Tip: {}", TIPS[0]));
        assert_eq!(
            crate::ui::live::strip_content_rows(&app, width, 0),
            u16::try_from(lines.len()).unwrap()
        );
    }

    #[test]
    fn the_checklist_takes_the_slot_from_the_tip() {
        let mut app = mid_turn(0, Duration::ZERO);
        let mut store = TaskStore::new();
        store
            .run_create(r#"{"subject": "Write tests", "description": "d"}"#)
            .expect("create succeeds");
        app.record_task_call(
            "TaskCreate",
            "Write tests",
            "{}",
            "Task #1 created successfully: Write tests",
            true,
            store,
        );
        app.set_status_times(TIP_DELAY * 4, None);
        let width = 80;
        assert_eq!(tip_rows(&app, width), 0);
        assert_eq!(hang_rows(&app, width), task_rows(&app, width));
        let buf = painted(&app, width);
        assert_eq!(painted_row(&buf, 1, width), "  ⎿  ◻ Write tests");
        for y in 0..buf.area.height {
            assert!(!painted_row(&buf, y, width).contains("Tip:"), "row {y}");
        }
    }

    #[test]
    fn a_picker_opened_mid_turn_keeps_the_tip_above_itself() {
        // 取代输入区的视图把整条条带留在自己上方
        // （`docs/providers/llm.md`）——提示同样挂在状态行下。
        let mut app = mid_turn(0, TIP_DELAY);
        app.open_settings();
        let width = 80;
        let h = crate::ui::settings_height(&app, width, 40).expect("the menu is open");
        let mut buf = buffer(width, h);
        render_live(buf.area, &mut buf, &app);
        assert!(painted_row(&buf, 0, width).contains("Working…"));
        assert_eq!(
            painted_row(&buf, 1, width),
            format!("  ⎿  Tip: {}", TIPS[0])
        );
    }
}
