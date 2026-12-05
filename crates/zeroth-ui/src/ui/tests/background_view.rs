//! ↓ 后台 shell 管理条（`docs/tools/background.md`）的渲染测试。

use super::*;
use crate::ui::theme::{tool_fail_color, tool_ok_color};

/// 起一个已注册 `bash_1`、但仍在运行的 App。
fn one_running_shell() -> App {
    let mut app = App::new();
    app.bg_started("bash_1", "ping x.com", None, true, None);
    app
}

/// 起一个 `bash_1` 已经退出的 App——管理条的空状态。
fn one_finished_shell() -> App {
    let mut app = one_running_shell();
    app.bg_exited("bash_1", Some(0), false);
    app
}

/// 把页面行去掉尾部空白，方便按下标逐行断言。
fn trimmed(lines: &[Line<'_>]) -> Vec<String> {
    lines
        .iter()
        .map(|line| plain(line).trim_end().to_string())
        .collect()
}

#[test]
fn background_notice_lines_render_the_headline_with_outcome_colours() {
    let ok = background_notice_lines(&bg_notice(Some(0), false), 80);
    assert_eq!(
        plain(&ok[0]),
        "● Background command \"Ping x.com 200 times\" completed (exit code 0)"
    );
    assert_eq!(
        ok[0].spans[0].style.fg,
        Some(tool_ok_color()),
        "green bullet"
    );
    let failed = background_notice_lines(&bg_notice(Some(2), false), 80);
    assert_eq!(
        failed[0].spans[0].style.fg,
        Some(tool_fail_color()),
        "red bullet on failure"
    );
    let stopped = background_notice_lines(&bg_notice(None, true), 80);
    assert!(plain(&stopped[0]).contains("was stopped by the user"));
    assert!(
        !plain(&ok[0]).contains("tail"),
        "the output tail is context-only, never rendered"
    );
}

#[test]
fn a_waiting_notice_wears_the_caution_amber() {
    // 停下来等输入的会话既没成功也没失败，属于“等人”状态
    // （docs/tools/bash-tools.md）。
    let notice = zeroth_model::types::BackgroundNotice {
        waiting: true,
        ..bg_notice(None, false)
    };
    let lines = background_notice_lines(&notice, 80);
    assert_eq!(
        plain(&lines[0]),
        "● Background command \"Ping x.com 200 times\" is waiting for input"
    );
    assert_eq!(
        lines[0].spans[0].style.fg,
        Some(crate::ui::theme::bg_notice_waiting_color())
    );
    assert_ne!(
        crate::ui::theme::bg_notice_waiting_color(),
        tool_fail_color()
    );
}

/// 空页面是渲染层的兜底路径，正常不会走到：活着的管理条随最后一个 shell
/// 关闭（`App::bg_exited`），而打开它的页脚指示灯也需要有 shell 才亮。
/// 只有公开的 `open_background_view` 能到这一步，所以测试也走它。
#[test]
fn the_manager_empty_state_says_no_tasks_running() {
    let mut app = one_finished_shell();
    app.open_background_view();
    let texts = trimmed(&background_view_lines(&app, 60));
    assert_eq!(texts[1], "  Background");
    assert_eq!(texts[3], "  No tasks currently running");
    assert_eq!(texts[5], "  ↑/↓ to select · Enter to view · Esc to close");
    assert!(
        !texts.iter().any(|line| line.contains("x to stop")),
        "nothing to stop in the empty state: {texts:?}"
    );
}

#[test]
fn both_pages_hug_their_frame() {
    // 标题紧贴下边框、提示紧贴上边框：列表、空状态、shell 详情三处都一样。
    let mut list = one_running_shell();
    list.open_background_view();
    let mut details = one_running_shell();
    details.bg_output("bash_1", "64 bytes from x.com\n");
    details.open_background_view();
    details.panels.background_view = Some(BackgroundView::Details {
        id: "bash_1".to_string(),
    });
    let mut empty = one_finished_shell();
    empty.open_background_view();
    let pages = [
        ("the shell list", list),
        ("a shell's details", details),
        ("the empty list", empty),
    ];
    for (what, app) in pages {
        assert_frame_hugs_content(what, &background_view_lines(&app, 60));
    }
}

#[test]
fn details_of_a_vanished_shell_fall_back_to_the_list() {
    let mut app = one_running_shell();
    // 指向未知 id 的详情页改渲染列表（bg_exited 会重定向，这里走兜底）。
    app.panels.background_view = Some(BackgroundView::Details {
        id: "ghost".to_string(),
    });
    let texts: Vec<String> = background_view_lines(&app, 60).iter().map(plain).collect();
    assert!(texts.iter().any(|line| line.contains("Background")));
    assert!(!texts.iter().any(|line| line.contains("Shell details")));
}

#[test]
fn both_page_titles_wear_the_menus_title_dress() {
    // 这个管理条和 `/hooks`、`/mcp` 一样逐级页头：每一级都用页面统一的
    // 标题装扮，回答“我在哪”。`Background` 与 `Shell details` 是它的两级。
    let mut app = one_running_shell();
    app.open_background_view();
    let list = background_view_lines(&app, 60);
    app.panels.background_view = Some(BackgroundView::Details {
        id: "bash_1".to_string(),
    });
    let details = background_view_lines(&app, 60);
    for (lines, title) in [(&list, "Background"), (&details, "Shell details")] {
        assert_eq!(plain(&lines[1]).trim(), title);
        assert!(
            wears_the_title_dress(&lines[1]),
            "{title} wears the title dress the other menus' titles do"
        );
    }
}
