//! `/export` 页面与导出文件名（`docs/ui/export.md`）。

use super::*;

/// 有对话内容、且 `/export` 页已打开的应用。
fn app_with_export_page() -> App {
    let mut app = App::new();
    app.record_user_message("hello");
    app.open_export_picker();
    app
}

/// 当前高亮行的下标。
fn highlighted_row(app: &App) -> usize {
    app.menus
        .export_picker
        .as_ref()
        .expect("the page is open")
        .selected
}

// ===== `/export` 命令 =====

#[test]
fn the_palette_lists_export_right_after_copy() {
    // `/export` 是 `/copy` 的兄弟——后者导出一条回复，前者导出整段对话——
    // 所以在命令面板里紧挨着列出。
    let copy = COMMANDS
        .iter()
        .position(|c| c.name == "copy")
        .expect("/copy is registered");
    let cmd = &COMMANDS[copy + 1];
    assert_eq!(cmd.name, "export");
    assert_eq!(
        cmd.description,
        "Copy or save the conversation as plain text"
    );
    assert_eq!(cmd.effect, CommandEffect::Export);
}

#[test]
fn slash_export_opens_the_page_on_a_conversation() {
    // 有内容时 `/export` 打开页面，吃掉命令词、关掉面板、高亮第一行。
    let mut app = App::new();
    app.record_user_message("hello");
    type_chars(&mut app, "/export");
    assert!(app.command_menu.is_some());
    let action = app.on_key(key(KeyCode::Enter));
    assert_eq!(action, Action::OpenExportPicker);
    assert!(app.menus.export_picker.is_some(), "the pure open happened");
    assert!(
        app.editor.input.is_empty(),
        "the /export token was consumed"
    );
    assert!(app.command_menu.is_none(), "the palette closed");
    assert_eq!(highlighted_row(&app), 0, "opens on the first row");
    assert_eq!(
        app.highlighted_export_target(),
        Some(ExportTarget::Clipboard),
        "the first row is the clipboard"
    );
}

#[test]
fn slash_export_on_an_empty_conversation_is_a_toast() {
    // 什么都没记录就没有可导出的内容：按 `/compact` 的规矩给一句软拒绝，
    // 绝不生成空文件。
    let mut app = App::new();
    type_chars(&mut app, "/export");
    assert_eq!(
        app.on_key(key(KeyCode::Enter)),
        Action::Toast(EXPORT_EMPTY_NOTICE.to_string())
    );
    assert!(app.menus.export_picker.is_none(), "no page over nothing");
    assert!(
        app.editor.input.is_empty(),
        "the /export token was consumed"
    );
    assert_eq!(EXPORT_EMPTY_NOTICE, "Nothing to export");
}

#[test]
fn slash_export_works_mid_turn() {
    // 和所有选择器一样只替换输入区——运行中的回合在自己的线程上继续流式
    // 输出，状态条仍留在页面上方；导出时带上实时尾部，与 Ctrl+O 所见一致。
    let mut app = App::new();
    app.record_user_message("hello");
    app.begin_stream();
    app.push_chunk("streaming…");
    type_chars(&mut app, "/export");
    assert_eq!(app.on_key(key(KeyCode::Enter)), Action::OpenExportPicker);
    assert!(app.menus.export_picker.is_some());
    assert!(app.is_streaming(), "the turn was not touched");
}

#[test]
fn inside_an_agent_view_the_viewed_transcript_is_what_counts() {
    // 子代理视图打开时主历史可能是空的——导出的是屏幕上那段对话，所以页面
    // 按子代理自己的转录打开（`/copy` 的规则，`docs/ui/copy.md`）。
    let mut app = App::new();
    app.begin_stream();
    app.start_agent_group(
        false,
        &[zeroth_kernel::stream::AgentSpec {
            id: "a1".into(),
            description: "Fetch Warsaw".into(),
            agent_type: "general-purpose".into(),
            prompt: "warsaw?".into(),
            background: false,
            call_id: None,
            arguments: None,
        }],
    );
    app.open_agent_view("a1");
    assert!(
        app.conversation.history.is_empty(),
        "the lead recorded nothing yet"
    );
    assert!(
        app.export_available(),
        "the viewed agent's transcript has its prompt"
    );
    type_chars(&mut app, "/export");
    assert_eq!(app.on_key(key(KeyCode::Enter)), Action::OpenExportPicker);
    assert!(app.menus.export_picker.is_some());
}

#[test]
fn opening_abandons_the_bands_that_share_the_composer() {
    // 打开页面会收起共用输入区的各条带。
    let mut app = App::new();
    app.shortcuts_open = true;
    app.open_export_picker();
    assert!(!app.shortcuts_open);
    assert!(app.command_menu.is_none());
    assert!(app.overlays.file_search.is_none());
    assert!(app.menus.export_picker.is_some());
}

// ===== 按键语法（`/donate` 一族：只导航，不接受文本） =====

#[test]
fn up_and_down_wrap_at_the_ends() {
    // 两行之间 ↑/↓ 移动，端点回绕；第二行是“写入文件”。
    let mut app = app_with_export_page();
    assert_eq!(highlighted_row(&app), 0);
    assert_eq!(app.on_key(key(KeyCode::Down)), Action::None);
    assert_eq!(highlighted_row(&app), 1, "↓ reaches the file row");
    assert_eq!(
        app.highlighted_export_target(),
        Some(ExportTarget::File),
        "the second row is the file"
    );
    app.on_key(key(KeyCode::Down));
    assert_eq!(
        highlighted_row(&app),
        0,
        "↓ past the last wraps to the first"
    );
    app.on_key(key(KeyCode::Up));
    assert_eq!(
        highlighted_row(&app),
        1,
        "↑ from the first wraps to the last"
    );
}

#[test]
fn home_and_end_jump() {
    // Home/End 直接跳到首行/末行。
    let mut app = app_with_export_page();
    app.on_key(key(KeyCode::End));
    assert_eq!(highlighted_row(&app), 1);
    app.on_key(key(KeyCode::Home));
    assert_eq!(highlighted_row(&app), 0);
}

#[test]
fn enter_picks_the_highlighted_target_and_closes_the_page() {
    // 选择本身就是这个页面的目的，所以不像 `/donate`（那里再给一个地址
    // 只需一次按键）——选定即关闭。
    let mut app = app_with_export_page();
    assert_eq!(
        app.on_key(key(KeyCode::Enter)),
        Action::Export(ExportTarget::Clipboard)
    );
    assert!(
        app.menus.export_picker.is_none(),
        "the pick closes the page"
    );

    let mut app = app_with_export_page();
    app.on_key(key(KeyCode::Down));
    assert_eq!(
        app.on_key(key(KeyCode::Enter)),
        Action::Export(ExportTarget::File)
    );
    assert!(app.menus.export_picker.is_none());
}

#[test]
fn a_digit_jumps_to_that_row_and_picks_it() {
    // 数字直接跳到对应行并选定，越界的数字被忽略。
    let mut app = app_with_export_page();
    assert_eq!(
        app.on_key(key(KeyCode::Char('2'))),
        Action::Export(ExportTarget::File)
    );
    assert!(
        app.menus.export_picker.is_none(),
        "the digit's pick closes the page"
    );

    let mut app = app_with_export_page();
    app.on_key(key(KeyCode::Down));
    assert_eq!(
        app.on_key(key(KeyCode::Char('1'))),
        Action::Export(ExportTarget::Clipboard)
    );
    assert!(app.menus.export_picker.is_none());

    // 超出行的数字什么也不指，忽略。
    let mut app = app_with_export_page();
    assert_eq!(app.on_key(key(KeyCode::Char('3'))), Action::None);
    assert_eq!(app.on_key(key(KeyCode::Char('9'))), Action::None);
    assert!(
        app.menus.export_picker.is_some(),
        "an ignored digit keeps the page"
    );
    assert_eq!(highlighted_row(&app), 0);
}

#[test]
fn esc_and_ctrl_c_close_the_page_without_quitting() {
    // Esc 与 Ctrl+C 都只关页面，不退出程序。
    let mut app = app_with_export_page();
    assert_eq!(app.on_key(key(KeyCode::Esc)), Action::CloseExportPicker);
    assert!(app.menus.export_picker.is_none());

    let mut app = app_with_export_page();
    assert_eq!(app.on_key(ctrl('c')), Action::CloseExportPicker);
    assert!(
        app.menus.export_picker.is_none(),
        "Ctrl+C closes the page, never the app"
    );
}

#[test]
fn the_page_owns_every_other_key() {
    // 不接受文本输入：可打印键不会落到下面的草稿上，全局 Ctrl+O 也不会在
    // 页面之上打开浮层。
    let mut app = app_with_export_page();
    for code in [
        KeyCode::Char('x'),
        KeyCode::Char('c'),
        KeyCode::Char(' '),
        KeyCode::Backspace,
        KeyCode::Tab,
        KeyCode::Left,
        KeyCode::Right,
    ] {
        assert_eq!(app.on_key(key(code)), Action::None, "{code:?}");
        assert!(
            app.menus.export_picker.is_some(),
            "{code:?} closed the page"
        );
    }
    assert_eq!(app.on_key(ctrl('o')), Action::None);
    assert_eq!(
        app.nav.view,
        View::Conversation,
        "Ctrl+O is owned while open"
    );
    assert!(
        app.editor.input.is_empty(),
        "nothing leaked into the composer"
    );
    assert_eq!(highlighted_row(&app), 0);
}

#[test]
fn an_open_page_suppresses_the_ctrl_b_hint_clock_and_asks_no_animation() {
    // 页面上方保留的运行中单元不能再宣传 Ctrl+B——页面会吞掉它
    // （docs/tools/background.md）；而且页面是静止的，自己不会重新拉起动画
    // 链。
    let mut app = App::new();
    app.record_user_message("hello");
    app.begin_stream();
    app.start_tool("Bash", "sleep 100", None);
    app.set_command_elapsed(Some(Duration::from_secs(5)));
    assert!(app.background_hint_elapsed().is_some());
    app.open_export_picker();
    assert_eq!(
        app.background_hint_elapsed(),
        None,
        "the page swallows Ctrl+B"
    );

    let app = app_with_export_page();
    assert!(
        !app.wants_animation_frames(),
        "a still page with no turn running asks for no frames"
    );
}

// ===== 文件名 =====

#[test]
fn the_export_file_name_is_conversation_date_time_txt() {
    // `conversation-YYYY-MM-DD-HHMMSS.txt`：日期用 ISO 写法，时间挤成一段
    // 数字，各字段都补零——文件名自然按写入顺序排序。
    assert_eq!(
        export_file_name((2026, 9, 22), (9, 7, 20), 0),
        "conversation-2026-09-22-090720.txt"
    );
    assert_eq!(
        export_file_name((2026, 12, 3), (23, 59, 5), 0),
        "conversation-2026-12-03-235905.txt"
    );
}

#[test]
fn a_taken_name_gets_a_numbered_suffix() {
    // 同一秒内的两次导出不能互相覆盖：边界把 `dup` 步过磁盘上已有的名字，
    // 第二个文件如实标成第二份。
    assert_eq!(
        export_file_name((2026, 9, 22), (9, 7, 20), 1),
        "conversation-2026-09-22-090720-2.txt"
    );
    assert_eq!(
        export_file_name((2026, 9, 22), (9, 7, 20), 2),
        "conversation-2026-09-22-090720-3.txt"
    );
}
