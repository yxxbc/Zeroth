//! 内联工具权限提示的渲染（`docs/state/permissions.md`）。

use zeroth_model::input::{KeyCode, KeyEvent, KeyModifiers};

use super::super::theme::{
    PERMISSION_OPTION_MAX_ROWS, permission_agent_color, permission_detail_color,
    permission_selected_color, permission_title_color,
};
use super::*;
use zeroth_model::events::{AgentSpec, ToolCallSummary};
use zeroth_model::permission::{PermissionKind, PermissionRequest};

fn permission(kind: PermissionKind, target: &str, body: &str) -> PermissionRequest {
    PermissionRequest {
        call_id: None,
        id: "perm_0".to_string(),
        kind,
        target: target.to_string(),
        body: body.to_string(),
        detail: None,
        agent: None,
        agent_id: None,
    }
}

/// 打开着 `permission`、可以直接渲染的 state。
fn state_with(permission: PermissionRequest) -> App {
    let mut state = App::new();
    state.open_permission(permission);
    state
}

const WRITE_BODY: &str = "1 #!/usr/bin/env python3\n2 \n3 def main():\n4     print(\"hi\")";
const EDIT_BODY: &str =
    "11      print(\"welcome\")\n12 \n13 -    old = 1\n13 +    new = 2\n14      done()";

/// 每个已渲染行的纯文本。
fn painted_rows(state: &App, width: u16, height: u16) -> Vec<String> {
    permission_lines(state, width, height)
        .iter()
        .map(plain)
        .collect()
}

#[test]
fn a_file_prompt_is_framed_by_rules_around_a_dashed_body() {
    let state = state_with(permission(PermissionKind::Write, "hello.py", WRITE_BODY));
    let lines = painted_rows(&state, 60, 40);
    assert_eq!(lines.first().unwrap(), &"─".repeat(60), "a full-width rule");
    assert_eq!(lines.last().unwrap(), &"─".repeat(60), "…top and bottom");
    let dashed: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| l.starts_with('╌'))
        .map(|(i, _)| i)
        .collect();
    assert_eq!(dashed.len(), 2, "the body is framed by two dashed rules");
    assert_eq!(lines[dashed[0]], "╌".repeat(60));
    // 两者之间按顺序排列的是带编号的正文。
    let body: Vec<&String> = lines[dashed[0] + 1..dashed[1]].iter().collect();
    assert!(
        body.iter().any(|l| l.contains("#!/usr/bin/env python3")),
        "the file's first line shows: {body:?}"
    );
    assert!(
        body.iter().any(|l| l.contains("print(\"hi\")")),
        "…and its last: {body:?}"
    );
}

#[test]
fn every_prompt_hugs_its_frame() {
    // 标题紧贴开场横线，提示行紧贴收尾横线——对所有权限类型如此，Tab 的
    // 修正输入框代替选项时也一样。
    let mut described = permission(PermissionKind::Bash, "rm -rf build", "");
    described.detail = Some("Clear the build directory".to_string());
    let mut session = permission(PermissionKind::Session, "bash_1", "y⏎");
    session.detail = Some("./configure.sh".to_string());
    let mut amending = state_with(permission(PermissionKind::Write, "hello.py", WRITE_BODY));
    amending.on_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
    for (what, state) in [
        (
            "a write",
            state_with(permission(PermissionKind::Write, "hello.py", WRITE_BODY)),
        ),
        (
            "an edit",
            state_with(permission(PermissionKind::Edit, "script.py", EDIT_BODY)),
        ),
        (
            "a command",
            state_with(permission(PermissionKind::Bash, "ls", "")),
        ),
        ("a described command", state_with(described)),
        ("a session's input", state_with(session)),
        ("the amend field", amending),
    ] {
        assert_frame_hugs_content(what, &permission_lines(&state, 70, 40));
    }
}

#[test]
fn the_title_names_the_action_and_the_row_below_it_the_file() {
    let state = state_with(permission(
        PermissionKind::Write,
        "src/hello.py",
        WRITE_BODY,
    ));
    let lines = painted_rows(&state, 60, 40);
    assert_eq!(lines[1].trim(), "Create file", "straight under the rule");
    assert_eq!(lines[2].trim(), "src/hello.py", "the path, as given");
    let state = state_with(permission(PermissionKind::Edit, "script.py", EDIT_BODY));
    assert_eq!(painted_rows(&state, 60, 40)[1].trim(), "Edit file");
}

#[test]
fn the_title_is_coloured_and_a_subagent_request_says_who_asked() {
    let mut req = permission(PermissionKind::Write, "new_script.py", WRITE_BODY);
    req.agent = Some("general-purpose".to_string());
    let state = state_with(req);
    let lines = permission_lines(&state, 80, 40);
    assert_eq!(
        plain(&lines[1]).trim(),
        "Create file · from the general-purpose agent"
    );
    // 动作本身用强调色；归属说明则压暗。
    let title = lines[1]
        .spans
        .iter()
        .find(|s| s.content.contains("Create file"))
        .expect("the title span");
    assert_eq!(title.style.fg, Some(permission_title_color()));
    let attribution = lines[1]
        .spans
        .iter()
        .find(|s| s.content.contains("general-purpose"))
        .expect("the attribution span");
    assert_eq!(attribution.style.fg, Some(permission_agent_color()));
}

#[test]
fn the_question_and_three_options_sit_under_the_body() {
    let state = state_with(permission(PermissionKind::Write, "hello.py", WRITE_BODY));
    let lines = painted_rows(&state, 70, 40);
    let q = lines
        .iter()
        .position(|l| l.contains("Do you want to create hello.py?"))
        .expect("the question");
    assert_eq!(lines[q + 1], " ❯ 1. Yes");
    assert_eq!(
        lines[q + 2],
        "   2. Yes, allow all edits during this session (shift+tab)"
    );
    assert_eq!(lines[q + 3], "   3. No");
}

#[test]
fn the_selected_row_carries_the_marker_and_the_accent_colour() {
    let mut state = state_with(permission(PermissionKind::Write, "hello.py", WRITE_BODY));
    state.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    let lines = permission_lines(&state, 70, 40);
    let idx = lines
        .iter()
        .position(|l| plain(l).contains("2. Yes, allow all edits"))
        .expect("the remember row");
    assert!(plain(&lines[idx]).starts_with(" ❯ "), "the ❯ moved down");
    assert!(
        lines[idx]
            .spans
            .iter()
            .filter(|s| !s.content.trim().is_empty())
            .all(|s| s.style.fg == Some(permission_selected_color())),
        "the whole selected row lights up — marker and label alike: {:?}",
        lines[idx]
    );
    assert!(
        !plain(&lines[idx - 1]).starts_with(" ❯ "),
        "…and only that row"
    );
}

#[test]
fn a_command_prompt_shows_the_command_its_description_and_the_notice() {
    let mut req = permission(PermissionKind::Bash, r#"echo "" | python3 script.py"#, "");
    req.detail = Some("Execute the Python script with empty input".to_string());
    let state = state_with(req);
    let lines = painted_rows(&state, 70, 40);
    assert_eq!(lines[1].trim(), "Bash command");
    assert!(
        !lines.iter().any(|l| l.starts_with('╌')),
        "a command has no framed body: {lines:?}"
    );
    let cmd = lines
        .iter()
        .position(|l| l.contains(r#"echo "" | python3 script.py"#))
        .expect("the command");
    assert_eq!(
        lines[cmd + 1].trim(),
        "Execute the Python script with empty input"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.trim() == "This command requires approval"),
        "{lines:?}"
    );
    let q = lines
        .iter()
        .position(|l| l.contains("Do you want to proceed?"))
        .expect("the question");
    assert_eq!(
        lines[q + 2],
        "   2. Yes, and don't ask again for: python3 *",
        "the rule is the program with the any-arguments star, no (a) shortcut"
    );
}

#[test]
fn a_command_with_no_description_skips_that_row() {
    let state = state_with(permission(PermissionKind::Bash, "ls -la", ""));
    let lines = painted_rows(&state, 70, 40);
    let cmd = lines
        .iter()
        .position(|l| l.contains("ls -la"))
        .expect("the command");
    assert_eq!(lines[cmd + 1], "", "straight to the gap");
}

#[test]
fn the_hint_row_offers_ctrl_e_only_for_a_command() {
    // ……落在倒数第二行：提示行紧贴横线。
    let state = state_with(permission(PermissionKind::Write, "hello.py", WRITE_BODY));
    let lines = painted_rows(&state, 70, 40);
    assert_eq!(
        lines[lines.len() - 2].trim(),
        "Esc to cancel · Tab to amend"
    );
    let state = state_with(permission(PermissionKind::Bash, "ls", ""));
    let lines = painted_rows(&state, 70, 40);
    assert_eq!(
        lines[lines.len() - 2].trim(),
        "Esc to cancel · Tab to amend · ctrl+e to explain"
    );
}

#[test]
fn the_whole_file_shows_when_it_fits() {
    // 提示的意义就在于让人读清自己要批准什么，所以这里不像已完成的单元格
    // 那样只给一眼预览。
    let body: String = (1..=30)
        .map(|n| format!("{n:>2} line {n}\n"))
        .collect::<String>();
    let state = state_with(permission(PermissionKind::Write, "big.py", body.trim_end()));
    let lines = painted_rows(&state, 70, 60);
    assert!(lines.iter().any(|l| l.contains("line 1")), "{lines:?}");
    assert!(lines.iter().any(|l| l.contains("line 30")), "{lines:?}");
    assert!(
        !lines.iter().any(|l| l.contains("… +")),
        "no `… +N lines` tail when it all fits: {lines:?}"
    );
}

#[test]
fn the_reserved_height_equals_the_painted_rows() {
    // 区域是页面夹到终端后的结果，而构建器是 **以区域实际获得的高度为
    // 不动点**——渲染器只看得到定好尺寸的区域，所以无论页面放得下
    // （区域 = 页面）还是溢出（区域 = 终端），两边都必须生成同一页。
    // (WRITE_BODY, 12) 属于溢出情形：页面高于 12 行终端。
    for (kind, target, body, height) in [
        (PermissionKind::Write, "hello.py", WRITE_BODY, 40u16),
        (PermissionKind::Edit, "script.py", EDIT_BODY, 40),
        (PermissionKind::Bash, "ls -la", "", 40),
        (PermissionKind::Write, "hello.py", WRITE_BODY, 12),
    ] {
        let state = state_with(permission(kind, target, body));
        let painted = permission_lines(&state, 70, height).len();
        let region = painted.min(usize::from(height)) as u16;
        assert_eq!(
            permission_height(&state, 70, height),
            Some(region),
            "{target} at height {height}"
        );
        assert_eq!(
            permission_lines(&state, 70, region).len(),
            painted,
            "{target} at height {height} is stable at the region's height"
        );
    }
}

#[test]
fn amending_replaces_the_options_with_the_composer_and_swaps_the_hint() {
    let mut state = state_with(permission(PermissionKind::Write, "hello.py", WRITE_BODY));
    state.on_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
    for c in "use pathlib".chars() {
        state.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
    }
    let lines = painted_rows(&state, 70, 40);
    assert!(
        !lines.iter().any(|l| l.contains("1. Yes")),
        "the options gave way: {lines:?}"
    );
    assert!(
        lines.iter().any(|l| l == " ❯ use pathlib"),
        "the typed feedback shows on the composer row: {lines:?}"
    );
    assert_eq!(
        lines[lines.len() - 2].trim(),
        "Enter to reject with this feedback · Esc to go back"
    );
}

#[test]
fn the_prompt_replaces_the_whole_live_region() {
    let mut state = state_with(permission(PermissionKind::Write, "hello.py", WRITE_BODY));
    state.begin_stream(); // a turn is in flight — its strip must not show
    let area = Rect::new(0, 0, 60, permission_height(&state, 60, 40).unwrap());
    let mut buf = Buffer::empty(area);
    render_live(area, &mut buf, &state);
    let painted: Vec<String> = (0..area.height).map(|y| row(&buf, y, 60)).collect();
    assert_eq!(painted[0].trim_end(), "─".repeat(60));
    assert!(painted.iter().any(|l| l.contains("Create file")));
    assert!(painted.iter().any(|l| l.contains("1. Yes")), "{painted:?}");
    // 没有流式条，也没有输入框——提示本身就是整个区域。
    assert!(
        !painted.iter().any(|l| l.contains("esc to interrupt")),
        "the status line gave way: {painted:?}"
    );
}

/// `permission_lines` 放置 `❯` 选择标记的行，也就是硬件光标的座位——
/// 对每个选项而言两者必须重合。
fn marker_and_seat(state: &App, width: u16, term_height: u16) -> (u16, (u16, u16)) {
    let lines = permission_lines(state, width, term_height);
    let marker = lines
        .iter()
        .position(|l| plain(l).starts_with(" ❯ "))
        .expect("the selected option row") as u16;
    let area = Rect::new(
        0,
        0,
        width,
        permission_height(state, width, term_height).unwrap(),
    );
    (marker, cursor_position(area, state))
}

#[test]
fn the_options_show_no_cursor_at_all() {
    // 终端光标是屏幕上唯一会自行移动的东西——kitty 的光标拖尾动画会画出
    // 它的每次跳跃——而选项列表不是文本输入框，没有东西可指。于是画面
    // 干脆不显示光标，拖尾也就无处可画。
    let mut state = state_with(permission(PermissionKind::Write, "hello.py", WRITE_BODY));
    assert!(!cursor_visible(&state), "the option rows show no cursor");
    state.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    assert!(!cursor_visible(&state), "…however the highlight moves");
    // Tab 的修正输入框是文本输入框，光标随之恢复。
    state.on_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
    assert!(cursor_visible(&state), "the amend field is typed into");
    state.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(!cursor_visible(&state), "…and goes again with the options");
}

#[test]
fn the_composer_shows_its_cursor() {
    // 这里是默认情形，确保“提示隐藏光标”不会悄悄变成通用规则。
    assert!(cursor_visible(&App::new()));
}

/// 一条长到其“精确作用域”记住标签无法放进 60 列一行的命令——下面所有
/// 换行用例共用它。
const LONG_EXACT: &str = "cat /very/long/path/segment/one/two/three/four/five.txt > /tmp/some/deep/output/location/result-file.txt";

#[test]
fn a_long_remember_option_wraps_instead_of_hiding_its_tail() {
    // 仅精确作用域会把 **整条** 命令放进选项 2——过去长命令会在宽度处被
    // `…` 截断，恰好藏起正在被批准的那段文字。现在它像命令正文一样按词
    // 换行，续行与标签文字对齐。
    let mut state = state_with(permission(PermissionKind::Bash, LONG_EXACT, ""));
    state.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE)); // select it
    let lines = painted_rows(&state, 60, 44);
    let start = lines
        .iter()
        .position(|l| l.contains("2. Yes, and don't ask again for:"))
        .expect("the remember row");
    let block: Vec<&String> = lines[start..]
        .iter()
        .take_while(|l| !l.contains("3. No"))
        .collect();
    assert!(block.len() > 1, "the long label wrapped: {block:?}");
    let joined = block
        .iter()
        .map(|l| l.trim().trim_start_matches("❯ ").to_string())
        .collect::<Vec<_>>()
        .join(" ");
    for token in format!("2. Yes, and don't ask again for: {LONG_EXACT}").split_whitespace() {
        assert!(joined.contains(token), "token {token} hidden: {joined}");
    }
    assert!(
        !joined.contains('…'),
        "wrapping replaced the truncation: {joined}"
    );
    // 续行落在标签文字下方（越过标记和编号），不再带标记——只有首行
    // 携带 `❯`。
    for row in &block[1..] {
        assert!(row.starts_with("      "), "aligned continuation: {row:?}");
        assert!(!row.contains('❯'), "one marker per option: {row:?}");
    }
}

#[test]
fn a_pathological_option_label_caps_its_rows_instead_of_eating_the_screen() {
    // 换行解决了尾部被藏的问题，但不设上限的换行会有相反的毛病：一条数
    // KB 的精确命令会堆出足够多的选项行，把 `3. No` 和提示挤出终端底部
    // （区域夹到屏幕高度且自上而下绘制）。现在标签最多占
    // PERMISSION_OPTION_MAX_ROWS 行，并以熟悉的 `…` 收尾——比旧版只显示
    // 一行仍多出几行上下文。
    let huge = format!("cat {} > /tmp/out", "a/very/long/path/segment ".repeat(80));
    let mut state = state_with(permission(PermissionKind::Bash, huge.trim(), ""));
    state.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    let lines = painted_rows(&state, 60, 44);
    let start = lines
        .iter()
        .position(|l| l.contains("2. Yes, and don't ask again for:"))
        .expect("the remember row");
    let block: Vec<&String> = lines[start..]
        .iter()
        .take_while(|l| !l.contains("3. No"))
        .collect();
    assert_eq!(
        block.len(),
        PERMISSION_OPTION_MAX_ROWS,
        "the block caps: {block:?}"
    );
    assert!(
        block.last().unwrap().ends_with('…'),
        "the cap is honest about the cut: {:?}",
        block.last()
    );
    // 提示的其余部分仍留在屏幕上。
    assert!(lines.iter().any(|l| l.contains("3. No")), "{lines:?}");
    assert!(
        lines.iter().any(|l| l.contains("Esc to cancel")),
        "{lines:?}"
    );
}

#[test]
fn every_wrapped_row_of_the_selected_option_lights_up() {
    let mut state = state_with(permission(PermissionKind::Bash, LONG_EXACT, ""));
    state.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    let lines = permission_lines(&state, 60, 44);
    let start = lines
        .iter()
        .position(|l| plain(l).contains("2. Yes, and don't ask again for:"))
        .expect("the remember row");
    let block: Vec<_> = lines[start..]
        .iter()
        .take_while(|l| !plain(l).contains("3. No"))
        .collect();
    assert!(block.len() > 1, "the long label wrapped");
    for line in &block {
        assert!(
            line.spans
                .iter()
                .filter(|s| !s.content.trim().is_empty())
                .all(|s| s.style.fg == Some(permission_selected_color())),
            "every wrapped row wears the selection colour: {line:?}"
        );
    }
}

#[test]
fn the_cursor_seat_survives_wrapped_options() {
    // 选项 2 换成好几行；座位仍落在每个选项的**首行**——也就是带 `❯` 的
    // 那一行——并越过整个换行块抵达 No。
    let mut state = state_with(permission(PermissionKind::Bash, LONG_EXACT, ""));
    let mut seats = Vec::new();
    for step in 0..3 {
        if step > 0 {
            state.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        }
        let (marker, (x, y)) = marker_and_seat(&state, 60, 44);
        assert_eq!(y, marker, "the cursor sits on the highlighted ❯ row");
        assert_eq!(x, 3);
        seats.push(y);
    }
    assert!(
        seats[2] - seats[1] > 1,
        "No sits past the wrapped remember block: {seats:?}"
    );
    assert_eq!(
        seats[1] - seats[0],
        1,
        "Yes → remember is one row: {seats:?}"
    );
}

#[test]
fn the_cursor_seat_follows_the_highlighted_option() {
    // 虽然隐藏，却并非无家可归：座位仍跟随正在选择的选项，这样忽略隐藏
    // 指令的终端（以及提示关闭时光标归位）会从有意义的位置出发，而不是
    // 某个角落。移动只在竖直方向——列固定在选项文字处。
    let mut state = state_with(permission(PermissionKind::Write, "hello.py", WRITE_BODY));
    let mut seats = Vec::new();
    for step in 0..3 {
        if step > 0 {
            state.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        }
        let (marker, (x, y)) = marker_and_seat(&state, 70, 40);
        assert_eq!(y, marker, "the cursor sits on the highlighted option row");
        // 一列内缩 + 两列宽的 `❯ `——修正输入框的文字也从这里开始，所以
        // Tab 永远不会让光标横向滑动。
        assert_eq!(x, 3, "the column is the option text's first");
        seats.push(y);
    }
    assert_eq!(
        seats,
        vec![seats[0], seats[0] + 1, seats[0] + 2],
        "↓ walks the cursor down one row per option"
    );
}

#[test]
fn the_cursor_seat_follows_the_option_on_a_flowing_prompt() {
    // 比终端高的页面会贴底（`docs/ui/view-flow.md`）：尾部块——问题、选项、
    // 提示、横线——收束页面，锚点让它贴住区域底部，光标也仍能从那条边找到。
    // 标记的**页面**行通过被跳过的顶部（`view_body_skip`）映射到屏幕行。
    let body: String = (1..=200).map(|n| format!("{n} line {n}\n")).collect();
    let mut state = state_with(permission(PermissionKind::Write, "big.py", &body));
    state.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    let (width, height) = (70u16, 30u16);
    let lines = permission_lines(&state, width, height);
    let skip = lines.len() - usize::from(height);
    assert!(skip > 0, "the page flows: {} rows", lines.len());
    let marker = lines
        .iter()
        .position(|l| plain(l).starts_with(" ❯ "))
        .expect("the selected option row");
    assert!(marker >= skip, "the option block is in the painted tail");
    let area = Rect::new(
        0,
        0,
        width,
        permission_height(&state, width, height).unwrap(),
    );
    let (x, y) = cursor_position(area, &state);
    assert_eq!(
        y,
        (marker - skip) as u16,
        "the seat lands on the painted ❯ row"
    );
    assert_eq!(x, 3);
}

#[test]
fn the_cursor_sits_at_the_end_of_the_amend_field() {
    let mut state = state_with(permission(PermissionKind::Write, "hello.py", WRITE_BODY));
    state.on_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
    for c in "why".chars() {
        state.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
    }
    let height = permission_height(&state, 70, 40).unwrap();
    let area = Rect::new(0, 0, 70, height);
    let lines = permission_lines(&state, 70, 40);
    let field = lines
        .iter()
        .position(|l| plain(l).starts_with(" ❯ "))
        .expect("the amend row") as u16;
    let (x, y) = cursor_position(area, &state);
    assert_eq!(y, field, "on the amend row");
    // 按显示列而非字节计：一列内缩 + 两列 `❯ ` + 文字。
    assert_eq!(x, 3 + "why".len() as u16);
}

// --- 提示上方的上下文（docs/state/permissions.md） ---
//
// 权限提示不能藏起触发它的东西：被询问的调用（以及任何活动 agent 组）
// 仍显示在模态之上，于是提示读起来像针对屏幕上某物的提问，而不是凭空
// 冒出的一个框。

/// 一个 state：队列里有一次 `Write` 调用，并已为它打开提示。
fn waiting_write() -> App {
    let mut state = App::new();
    state.begin_stream();
    state.start_tool_batch(&[ToolCallSummary {
        call_id: None,
        name: "Write".to_string(),
        args: "tt.py".to_string(),
    }]);
    state.open_permission(permission(PermissionKind::Write, "tt.py", WRITE_BODY));
    state
}

#[test]
fn the_call_being_asked_about_stays_visible_above_the_prompt() {
    let state = waiting_write();
    let lines = painted_rows(&state, 70, 40);
    assert_eq!(lines[0], "● Write(tt.py)", "the cell leads the region");
    assert_eq!(lines[1], "  ⎿  Waiting…", "…over its waiting row");
    assert_eq!(lines[2], "", "…then a blank before the frame");
    assert_eq!(lines[3], "─".repeat(70), "…then the prompt's top rule");
}

#[test]
fn the_pending_call_shows_a_waiting_row_like_its_siblings() {
    // Claude Code 的观感：提示下方的调用与批处理兄弟完全一样——表头下压
    // 一行暗色 ⎿ Waiting…。它是真的在**等待**（批准接缝先于 ToolStart
    // 运行，因此什么都还没开始）。
    let state = waiting_write();
    let lines = painted_rows(&state, 70, 40);
    assert_eq!(lines[0], "● Write(tt.py)");
    assert_eq!(
        lines[1], "  ⎿  Waiting…",
        "the pending call waits like a sibling: {lines:?}"
    );
}

#[test]
fn a_batch_sibling_shows_its_waiting_row_too() {
    // 批处理里每个尚未运行的调用都以同样方式等待——被询问的那个和排在
    // 它后面的兄弟都一样（`docs/tools/parallel-tools.md`）。
    let mut state = App::new();
    state.begin_stream();
    state.start_tool_batch(&[
        ToolCallSummary {
            call_id: None,
            name: "Write".to_string(),
            args: "tt.py".to_string(),
        },
        ToolCallSummary {
            call_id: None,
            name: "Bash".to_string(),
            args: "ls".to_string(),
        },
    ]);
    state.open_permission(permission(PermissionKind::Write, "tt.py", WRITE_BODY));
    let lines = painted_rows(&state, 70, 40);
    assert_eq!(lines[0], "● Write(tt.py)");
    assert_eq!(lines[1], "  ⎿  Waiting…");
    assert_eq!(lines[2], "");
    assert_eq!(lines[3], "● Bash(ls)");
    assert_eq!(
        lines[4], "  ⎿  Waiting…",
        "the sibling still waits: {lines:?}"
    );
}

/// 一个 state：队列里有 `n` 次调用（`Write` 后跟一批 `Edit` 兄弟），并已
/// 为最前面的调用打开 `body` 提示——即模型大型并行编辑批次的形状。
fn waiting_batch_with(n: usize, body: &str) -> App {
    let mut state = App::new();
    state.begin_stream();
    let mut calls = vec![ToolCallSummary {
        call_id: None,
        name: "Write".to_string(),
        args: "nexgrad/viz.py".to_string(),
    }];
    for i in 1..n {
        calls.push(ToolCallSummary {
            call_id: None,
            name: "Edit".to_string(),
            args: format!("nexgrad/file{i}.py"),
        });
    }
    state.start_tool_batch(&calls);
    state.open_permission(permission(PermissionKind::Edit, "nexgrad/viz.py", body));
    state
}

fn waiting_batch(n: usize) -> App {
    waiting_batch_with(n, EDIT_BODY)
}

#[test]
fn a_big_batch_of_waiting_siblings_never_squeezes_out_the_body() {
    // 所报问题：约 15 条编辑的并行批次在提示上方堆了太多 `⎿ Waiting…`
    // 单元格，把正文预算压到零——提示只剩标题、问题和选项，**完全没有**
    // 内容，用户看不到自己正在批准哪条编辑。正文才是提示的重点：必须先让
    // *上下文* 让位，多余的兄弟塌缩成一行暗色摘要。
    let state = waiting_batch(15);
    let lines = painted_rows(&state, 80, 44);
    assert!(
        lines.len() <= 44,
        "the prompt fits the terminal (options never pushed off): {}",
        lines.len()
    );
    assert_eq!(lines[0], "● Write(nexgrad/viz.py)", "the asked-about call");
    assert_eq!(lines[1], "  ⎿  Waiting…", "…keeps its cell: {lines:?}");
    let dashed = lines.iter().filter(|l| l.starts_with('╌')).count();
    assert_eq!(dashed, 2, "the body keeps its dashed frame: {lines:?}");
    assert!(
        lines.iter().any(|l| l.contains("print(\"welcome\")")),
        "the edit's content shows: {lines:?}"
    );
    assert!(
        lines.iter().any(|l| l.contains("more waiting")),
        "the collapsed siblings are counted: {lines:?}"
    );
    assert!(
        lines.iter().any(|l| l.contains("make this edit")),
        "the question survives: {lines:?}"
    );
    assert!(
        lines.iter().any(|l| l.contains("1. Yes")),
        "…and the options: {lines:?}"
    );
    // 设上限后高度契约依然成立：预留高度等于实际绘制的行数，构建器在该
    // 高度上是不动点。
    let painted = permission_lines(&state, 80, 44).len();
    assert_eq!(permission_height(&state, 80, 44), Some(painted as u16));
    assert_eq!(permission_lines(&state, 80, painted as u16).len(), painted);
}

// （大批次下正文很高的情况见下方
// `an_overflowing_prompt_drops_its_context_cells`：整页流动，上下文让位
// ——docs/ui/view-flow.md。）

#[test]
fn a_small_batch_keeps_every_sibling_with_no_summary() {
    // 常规观感不受影响：放得下的批次显示每个单元格，不会出现
    // `… +N more waiting` 行。
    let state = waiting_batch(3);
    let lines = painted_rows(&state, 80, 44);
    assert!(lines.iter().any(|l| l == "● Edit(nexgrad/file1.py)"));
    assert!(lines.iter().any(|l| l == "● Edit(nexgrad/file2.py)"));
    assert!(
        !lines.iter().any(|l| l.contains("more waiting")),
        "nothing was collapsed: {lines:?}"
    );
    assert!(lines.iter().any(|l| l.contains("print(\"welcome\")")));
}

#[test]
fn a_running_call_keeps_its_running_row_under_a_subagents_prompt() {
    // 子 agent 的权限请求可能在**主**回合自己的工具真正执行时到达——那个
    // 单元格保留运行状态（静止，不脉冲），而不是被简化成光秃秃的表头。
    let mut state = App::new();
    state.begin_stream();
    state.start_tool_batch(&[ToolCallSummary {
        call_id: None,
        name: "Bash".to_string(),
        args: "sleep 5".to_string(),
    }]);
    state.start_tool("Bash", "sleep 5", None);
    let mut req = permission(PermissionKind::Bash, "ls", "");
    req.agent = Some("general-purpose".to_string());
    state.open_permission(req);
    let lines = painted_rows(&state, 70, 40);
    assert_eq!(lines[0], "● Bash(sleep 5)");
    assert_eq!(
        lines[1], "  ⎿  Running…",
        "a genuinely running call says so: {lines:?}"
    );
}

#[test]
fn a_subagents_request_keeps_the_live_agent_tree_above_it() {
    let mut state = App::new();
    state.begin_stream();
    state.start_agent_group(
        false,
        &[
            AgentSpec {
                id: "a1".to_string(),
                description: "Agent 1 to run ls -la in /tmp".to_string(),
                agent_type: "general-purpose".to_string(),
                prompt: "p".to_string(),
                background: false,
                call_id: None,
                arguments: None,
            },
            AgentSpec {
                id: "a2".to_string(),
                description: "Agent 2 to run ls -la in /tmp".to_string(),
                agent_type: "general-purpose".to_string(),
                prompt: "p".to_string(),
                background: false,
                call_id: None,
                arguments: None,
            },
        ],
    );
    let mut req = permission(PermissionKind::Bash, "ls -la /tmp", "");
    req.agent = Some("general-purpose".to_string());
    state.open_permission(req);
    let lines = painted_rows(&state, 80, 44);
    assert!(lines[0].contains("Running 2 agents…"), "{lines:?}");
    assert!(
        lines
            .iter()
            .any(|l| l.contains("Agent 1 to run ls -la in /tmp")),
        "the tree rows show: {lines:?}"
    );
    let rule = lines
        .iter()
        .position(|l| l.starts_with('─'))
        .expect("the prompt's top rule");
    assert!(
        lines[..rule].iter().any(|l| l.contains("Agent 2")),
        "the whole tree sits above the prompt: {lines:?}"
    );
    assert!(
        lines[rule..]
            .iter()
            .any(|l| l.contains("Bash command · from the general-purpose agent")),
        "{lines:?}"
    );
}

#[test]
fn an_idle_prompt_has_no_context_rows() {
    // 屏幕上没有任何东西触发它（假对象的脚本回合、恢复的会话）：提示仍
    // 以自己的横线开场。
    let state = state_with(permission(PermissionKind::Write, "hello.py", WRITE_BODY));
    assert_eq!(painted_rows(&state, 70, 40)[0], "─".repeat(70));
}

// --- 纯提示的渲染（docs/state/permissions.md） ---
//
// 区域尺寸恰好等于提示的行数，其上方的对话是**真实的**屏幕——提示像其他
// 区域一样靠滚动长出来，所以渲染时无需重放任何内容。

#[test]
fn the_render_paints_exactly_the_prompt_rows() {
    let state = waiting_write();
    let p = permission_height(&state, 70, 40).unwrap();
    let area = Rect::new(0, 0, 70, p);
    let mut buf = Buffer::empty(area);
    render_permission(area, &mut buf, &state);
    let painted: Vec<String> = (0..p).map(|y| row(&buf, y, 70)).collect();
    assert_eq!(painted[0].trim_end(), "● Write(tt.py)");
    assert_eq!(painted.last().unwrap().trim_end(), &"─".repeat(70));
}

#[test]
fn the_context_rows_count_against_the_body_budget() {
    // 提示上方的单元格分走终端空间后，高度契约依然成立：区域是页面夹到
    // 终端的结果，构建器以该区域自身高度为不动点——包括页面（连同上下文）
    // 整体流动的矮终端。
    let state = waiting_write();
    for height in [40u16, 24, 18] {
        let painted = permission_lines(&state, 70, height).len();
        let region = painted.min(usize::from(height)) as u16;
        assert_eq!(permission_height(&state, 70, height), Some(region));
        assert_eq!(
            permission_lines(&state, 70, region).len(),
            painted,
            "stable at height {height}"
        );
        // 无论高度如何，单元格都随着页面走——丢掉它会让提示变成凭空冒出
        // 的框（`docs/state/permissions.md`）。
        let text: Vec<String> = permission_lines(&state, 70, height)
            .iter()
            .map(plain)
            .collect();
        assert_eq!(text[0], "● Write(tt.py)", "at height {height}: {text:?}");
    }
}

// --- 并行批次的提示（docs/tools/parallel-tools.md） ---

/// 一个 state：询问三调用批次里的**第二个**，三者都还在 `Waiting`——
/// 真实批次产生的形状（批准接缝先于任何 `ToolStart` 预运行）。
fn second_of_three_waiting() -> App {
    let mut state = App::new();
    state.start_tool_batch(&[
        ToolCallSummary {
            call_id: Some("c1".to_string()),
            name: "Bash".to_string(),
            args: "setup the workspace".to_string(),
        },
        ToolCallSummary {
            call_id: Some("c2".to_string()),
            name: "Bash".to_string(),
            args: "run the tests".to_string(),
        },
        ToolCallSummary {
            call_id: Some("c3".to_string()),
            name: "Bash".to_string(),
            args: "clean the build".to_string(),
        },
    ]);
    let mut permission = permission(PermissionKind::Bash, "run the tests", "");
    permission.id = "perm_1".to_string();
    permission.call_id = Some("c2".to_string());
    state.open_permission(permission);
    state
}

#[test]
fn a_parallel_prompts_context_leads_with_the_call_it_asks_about() {
    // 批次按模型顺序获批，所以队首是第一个调用——但问题问的是第二个。
    // 直接画在提示上方的必须是第二个调用的单元格（预算保护第一块），兄弟
    // 排在它后面，而不是反过来。
    let state = second_of_three_waiting();
    let text: Vec<String> = permission_lines(&state, 80, 40).iter().map(plain).collect();
    let cells: Vec<&String> = text
        .iter()
        .filter(|row| row.starts_with("● Bash("))
        .collect();
    assert_eq!(cells.len(), 3, "all three context cells show: {text:?}");
    assert!(
        cells[0].contains("run the tests"),
        "the asked-about call leads its siblings: {text:?}"
    );
    assert!(
        cells[1..]
            .iter()
            .any(|cell| cell.contains("setup the workspace"))
            && cells[1..]
                .iter()
                .any(|cell| cell.contains("clean the build")),
        "the siblings keep their slots behind it: {text:?}"
    );
}

#[test]
fn a_parallel_prompt_without_a_call_id_keeps_queue_order() {
    // 脚本生成的权限不指名任何调用：队首仍是上下文的第一块，与 id 出现
    // 之前完全一样。
    let mut state = App::new();
    state.start_tool_batch(&[ToolCallSummary {
        call_id: None,
        name: "Bash".to_string(),
        args: "first".to_string(),
    }]);
    state.open_permission(permission(PermissionKind::Bash, "first", ""));
    let text: Vec<String> = permission_lines(&state, 70, 30).iter().map(plain).collect();
    assert_eq!(text[0], "● Bash(first)", "the queue front leads: {text:?}");
}

// --- 视图流动（docs/ui/view-flow.md）：正文完整展示，页面流入滚屏，
// 而不是用 `… +N lines` 尾部设限 ---

#[test]
fn a_body_too_tall_for_the_terminal_flows_instead_of_capping() {
    // 提示的意义就是让人读清所批准内容的**全部**。比终端更高的正文不再
    // 设限：页面完整构建（尾部块位于末尾，由贴底锚点留在屏幕上），顶部则
    // 像所有带框视图一样流入真正的滚屏。
    let body: String = (1..=200)
        .map(|n| format!("{n:>3} line {n}\n"))
        .collect::<String>();
    let state = state_with(permission(PermissionKind::Write, "big.py", body.trim_end()));
    let lines = painted_rows(&state, 70, 24);
    assert!(
        lines.len() > 24,
        "the page overflows the terminal instead of capping: {}",
        lines.len()
    );
    assert!(lines.iter().any(|l| l.contains("line 1")), "{lines:?}");
    assert!(
        lines.iter().any(|l| l.contains("line 200")),
        "the whole body is present: {lines:?}"
    );
    assert!(
        !lines.iter().any(|l| l.contains("… +")),
        "no `… +N lines` tail below the ceiling: {lines:?}"
    );
    // 尾部块收束页面，锚点因此把它留在屏幕上：最后 24 行必须容纳问题、
    // 选项和提示。
    let tail: Vec<&String> = lines[lines.len() - 24..].iter().collect();
    assert!(tail.iter().any(|l| l.contains("Do you want to create")));
    assert!(tail.iter().any(|l| l.contains("3. No")));
    assert!(tail.iter().any(|l| l.contains("Esc to cancel")));
    assert!(tail.last().unwrap().starts_with('─'), "the closing rule");
}

#[test]
fn an_overflowing_prompt_keeps_its_static_context_cells() {
    // 所报回归：终端比页面矮时，`● Write(…)` / `⎿ Waiting…` 单元格整个
    // 消失——既不在屏幕上，也不在滚屏里——提示于是读作凭空冒出的框。提示
    // 阻塞期间（什么都还没开始——批准接缝先于 `ToolStart`），排队单元格
    // 只是**静态文本**，所以它可以像页面其余部分一样安全流入滚屏。它
    // **完整**展示、不塌缩：页面一旦流动，就不存在要争抢的一屏空间，
    // 用 `… +N more waiting` 摘要藏起兄弟只会白白丢失它们。
    let body: String = (1..=120).map(|n| format!("{n:>3} line {n}\n")).collect();
    let state = waiting_batch_with(15, body.trim_end());
    let lines = painted_rows(&state, 80, 44);
    assert!(lines.len() > 44, "the page flows: {}", lines.len());
    assert_eq!(lines[0], "● Write(nexgrad/viz.py)", "the asked-about call");
    assert_eq!(lines[1], "  ⎿  Waiting…", "…keeps its cell: {lines:?}");
    assert_eq!(
        lines.iter().filter(|l| l.contains("Waiting…")).count(),
        15,
        "every queued sibling rides the flow: {lines:?}"
    );
    assert!(
        !lines.iter().any(|l| l.contains("more waiting")),
        "nothing is collapsed on a flowing page: {lines:?}"
    );
    let shown = lines.iter().filter(|l| l.contains(" line ")).count();
    assert_eq!(shown, 120, "the whole body shows: {shown}");
}

#[test]
fn an_overflowing_prompt_drops_a_ticking_agent_tree() {
    // 唯一不能流动的上下文：活动的 agent 组。它的圆点随帧脉冲呼吸，
    // `{n} tool uses · {tokens} tokens` 计数随 agent 工作而增长——而流进
    // 滚屏的行会被冻结，要么在那里变旧，要么每帧都让流动被重新判定成一
    // 次清屏重建。页面放不下它时，由它让位，只让静态画面流动。
    let body: String = (1..=120).map(|n| format!("{n:>3} line {n}\n")).collect();
    let mut state = App::new();
    state.begin_stream();
    state.start_agent_group(false, &[spec("a1", "audit the tests", false)]);
    let mut req = permission(PermissionKind::Write, "nexgrad/viz.py", body.trim_end());
    req.agent = Some("general-purpose".to_string());
    state.open_permission(req);
    let lines = painted_rows(&state, 80, 44);
    assert!(lines.len() > 44, "the page flows: {}", lines.len());
    assert!(
        !lines.iter().any(|l| l.contains("audit the tests")),
        "the ticking tree gave way: {lines:?}"
    );
    assert!(
        lines[0].starts_with('─'),
        "the page opens at the frame's rule: {:?}",
        lines[0]
    );
    // ……而终端放得下整页时，它保持完整。
    let tall = painted_rows(&state, 80, 200);
    assert!(
        tall.iter().any(|l| l.contains("audit the tests")),
        "a fitting page keeps the tree: {tall:?}"
    );
}

#[test]
fn a_pathological_body_still_caps_at_the_ceiling() {
    // 不设上限并非目标：页面每个绘制 tick 都会重建，所以多兆字节的
    // write 会在 PERMISSION_BODY_MAX_ROWS 处以熟悉的尾部收束——远超人类
    // 审阅所需，同时为渲染循环设了界。
    let over = crate::ui::theme::PERMISSION_BODY_MAX_ROWS + 50;
    let body: String = (1..=over).map(|n| format!("line {n}\n")).collect();
    let state = state_with(permission(PermissionKind::Write, "big.py", body.trim_end()));
    let lines = painted_rows(&state, 70, 24);
    assert!(
        lines.iter().any(|l| l.contains("… +50 lines")),
        "the ceiling's tail counts the excess: {lines:?}"
    );
}

// --- 上下文跟随屏幕上的对话（`docs/state/permissions.md`） ---

/// 子 agent `a1` 正处于回合中，宣布了 `calls` 个并行调用，它的会话视图
/// 已打开，并已为该 agent 队首调用打开提示。
fn agent_view_pending(calls: &[(&str, &str)], permission: PermissionRequest) -> App {
    // `tui::agent::Session::on_agent_event` 会给每个经 agent 通道到达的
    // 权限盖上标记：是**哪一次**运行在发问。`agent` 上的类型只在标题里
    // 给出询问者类别，唯有 id 能唯一标识它。
    let mut permission = permission;
    permission.agent_id = Some("a1".to_string());
    let mut state = App::new();
    state.set_session_info("dummy_model_name", "~/repo");
    state.begin_stream();
    state.start_agent_group(false, &[spec("a1", "Run ls -la via subagent", false)]);
    state.apply_agent_event(
        "a1",
        &zeroth_model::events::StreamEvent::ToolBatch(
            calls
                .iter()
                .map(|(name, args)| ToolCallSummary {
                    call_id: None,
                    name: (*name).to_string(),
                    args: (*args).to_string(),
                })
                .collect(),
        ),
    );
    state.open_agent_view("a1");
    state.open_permission(permission);
    state
}

#[test]
fn an_agent_views_prompt_shows_the_agents_own_call_not_the_lead_cell() {
    // 所报问题（手动模式、一个**前台**子 agent）：身处该子 agent 的会话
    // 视图时，它的 `bash` 权限却开在主 agent 的 `● Agent(…)` /
    // `⎿ Working…` 单元格之上——那是主视图的独 agent 树，根本不在当前
    // 屏幕上——而不是该 agent 自己的 `● Bash(ls -la)` / `⎿ Waiting…`。
    // 提示的上下文应属于**正在查看**的对话，与它所替换的流式条完全一致。
    let mut req = permission(PermissionKind::Bash, "ls -la", "");
    req.agent = Some("general-purpose".to_string());
    let state = agent_view_pending(&[("Bash", "ls -la")], req);
    let lines = painted_rows(&state, 72, 40);
    assert_eq!(
        lines[0], "● Bash(ls -la)",
        "the agent's own cell: {lines:?}"
    );
    assert_eq!(lines[1], "  ⎿  Waiting…", "…over its waiting row");
    assert_eq!(lines[2], "", "…then a blank before the frame");
    assert_eq!(lines[3], "─".repeat(72), "…then the prompt's top rule");
    assert!(
        !lines.iter().any(|l| l.contains("Run ls -la via subagent")),
        "the lead's agent cell is not on this screen: {lines:?}"
    );
    assert!(
        !lines.iter().any(|l| l.contains("Working…")),
        "…nor its activity row: {lines:?}"
    );
}

#[test]
fn an_agent_views_prompt_shows_every_waiting_sibling_of_its_batch() {
    // 子 agent 的并行批次与主会话读起来一样：被询问的调用位于每个尚未
    // 运行兄弟的 `⎿ Waiting…` 之上。
    let state = agent_view_pending(
        &[("Bash", "ls -la"), ("Read", "main.rs"), ("Bash", "pwd")],
        permission(PermissionKind::Bash, "ls -la", ""),
    );
    let lines = painted_rows(&state, 72, 40);
    let rule = lines
        .iter()
        .position(|l| l.starts_with('─'))
        .expect("the prompt's top rule");
    let context = &lines[..rule];
    assert_eq!(context[0], "● Bash(ls -la)");
    assert_eq!(context[1], "  ⎿  Waiting…");
    assert_eq!(context[3], "● Read(main.rs)");
    assert_eq!(context[4], "  ⎿  Waiting…");
    assert_eq!(context[6], "● Bash(pwd)");
    assert_eq!(context[7], "  ⎿  Waiting…");
    assert_eq!(
        context.iter().filter(|l| l.contains("Waiting…")).count(),
        3,
        "every sibling waits: {context:?}"
    );
}

#[test]
fn the_main_view_still_shows_the_lead_agent_tree_above_a_subagents_prompt() {
    // 同一规则的另一半：在**主**对话里，子 agent 的权限保留主 agent 的
    // 活动单元格，因为那才是该屏幕上的内容（`docs/state/permissions.md`）
    // ——绝不会显示该 agent 自己的队列，因为屏幕上没有它。
    let mut req = permission(PermissionKind::Bash, "ls -la", "");
    req.agent = Some("general-purpose".to_string());
    let mut state = agent_view_pending(&[("Bash", "ls -la")], req);
    state.close_agent_view();
    let lines = painted_rows(&state, 72, 40);
    assert_eq!(lines[0], "● Agent(Run ls -la via subagent)", "{lines:?}");
    assert!(
        !lines[..3].iter().any(|l| l.contains("Bash(ls -la)")),
        "the agent's own queue is not on the main screen: {lines:?}"
    );
}

#[test]
fn an_agent_views_overflowing_prompt_keeps_its_static_cells() {
    // 流动稳定性检测必须读取与上下文相同的单元格。前台子 agent 总会在
    // **主**会话留下一个活动 agent 组，若只看它，就会把 agent 视图自己的
    // 静态 `⎿ Waiting…` 单元格从每个放不下的页面里剔除——提示再次读作凭空
    // 冒出的框，只是低了一层（`docs/ui/view-flow.md`）。
    let body: String = (1..=120).map(|n| format!("{n:>3} line {n}\n")).collect();
    let state = agent_view_pending(
        &[("Write", "viz.py"), ("Write", "plot.py")],
        permission(PermissionKind::Write, "viz.py", body.trim_end()),
    );
    let lines = painted_rows(&state, 80, 44);
    assert!(lines.len() > 44, "the page flows: {}", lines.len());
    assert_eq!(
        lines[0], "● Write(viz.py)",
        "the asked-about call: {lines:?}"
    );
    assert_eq!(lines[1], "  ⎿  Waiting…");
    assert_eq!(
        lines.iter().filter(|l| l.contains("Waiting…")).count(),
        2,
        "both queued cells ride the flow: {lines:?}"
    );
}

#[test]
fn an_agent_views_overflowing_prompt_drops_a_running_cell() {
    // ……并让位给唯一会跳动的东西：该 agent 自己正在运行的调用，它的流式
    // 预览会在页面冻结于滚屏时继续增长。
    let body: String = (1..=120).map(|n| format!("{n:>3} line {n}\n")).collect();
    let mut state = agent_view_pending(
        &[("Bash", "make test"), ("Write", "viz.py")],
        permission(PermissionKind::Write, "viz.py", body.trim_end()),
    );
    state.apply_agent_event(
        "a1",
        &zeroth_model::events::StreamEvent::ToolStart {
            call_id: None,
            name: "Bash".into(),
            args: "make test".into(),
            detail: None,
            arguments: None,
        },
    );
    let lines = painted_rows(&state, 80, 44);
    assert!(lines.len() > 44, "the page flows: {}", lines.len());
    assert!(
        !lines.iter().any(|l| l.contains("make test")),
        "the ticking cell gave way: {lines:?}"
    );
    assert!(lines[0].starts_with('─'), "{:?}", lines[0]);
    // ……终端放得下整页时，它保持完整。
    let tall = painted_rows(&state, 80, 220);
    assert!(
        tall.iter().any(|l| l.contains("make test")),
        "a fitting page keeps the running cell: {tall:?}"
    );
}

#[test]
fn an_agent_views_prompt_keeps_no_context_for_another_conversations_request() {
    // 用户身处 agent `a1` 的视图时，主回合——或一个**兄弟** agent——也可能
    // 弹出提示。触发它的单元格位于用户没在看的屏幕上，而“凭空出现的上下文
    // 单元格”正是上下文要避免的，所以提示以自己的横线开场（空闲形态），
    // 而不借用 `a1` 的等待批次。agent 的**类型**回答不了这个问题——两个
    // agent 可能共享 `general-purpose`——所以权限必须携带 id。
    let mut state = App::new();
    state.begin_stream();
    state.start_agent_group(false, &[spec("a1", "Run ls -la via subagent", false)]);
    state.apply_agent_event(
        "a1",
        &zeroth_model::events::StreamEvent::ToolBatch(vec![ToolCallSummary {
            call_id: None,
            name: "Bash".to_string(),
            args: "ls -la".to_string(),
        }]),
    );
    state.open_agent_view("a1");
    // 主回合自己的调用：完全没有 agent 标记。
    state.open_permission(permission(PermissionKind::Bash, "rm -rf build", ""));
    let lines = painted_rows(&state, 70, 40);
    assert_eq!(lines[0], "─".repeat(70), "no context rows: {lines:?}");
    assert!(
        !lines.iter().any(|l| l.contains("ls -la")),
        "the viewed agent's own batch is not the answer to this: {lines:?}"
    );
}

#[test]
fn an_edit_prompt_marks_the_characters_that_changed() {
    // “我到底在批准什么？”正是预览要回答的问题，所以它同样享受字符级
    // 精修（`docs/ui/inline-diff.md`）——与单元格共用
    // `numbered_body_lines`。这里超时从 30 变成 90。
    use super::super::theme::{tool_diff_add_mark_bg, tool_diff_del_mark_bg};
    let body = "11      log.info(\"start\")\n12 -    timeout_seconds = 30\n12 +    timeout_seconds = 90\n13      run()";
    let state = state_with(permission(PermissionKind::Edit, "script.py", body));
    let lines = permission_lines(&state, 60, 40);
    let marked = |bg| -> String {
        lines
            .iter()
            .flat_map(|l| l.spans.iter())
            .filter(|s| s.style.bg == Some(bg))
            .map(|s| s.content.as_ref())
            .collect()
    };
    assert_eq!(
        marked(tool_diff_del_mark_bg()),
        "3",
        "only the digit that changed"
    );
    assert_eq!(
        marked(tool_diff_add_mark_bg()),
        "9",
        "only the digit that changed"
    );
}

#[test]
fn a_full_amend_row_keeps_the_caret_inside_the_width() {
    // Tab 的修正输入框像输入区一样为光标留一列
    // （`docs/input/textarea.md`）：一行文字永远不会把它顶出边缘。
    let mut state = state_with(permission(PermissionKind::Write, "hello.py", WRITE_BODY));
    state.on_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
    for n in 1..=200 {
        state.on_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE));
        let height = permission_height(&state, 70, 40).unwrap();
        let area = Rect::new(0, 0, 70, height);
        let (x, _) = cursor_position(area, &state);
        assert!(x < 70, "{n} chars: the caret sits at column {x}");
    }
}

#[test]
fn the_target_row_reads_by_the_cells_path_rule() {
    // 提示显示文件名的方式，与它将来变成的单元格一致
    // （`docs/tools/tools.md` 的 "Path display"）：cwd 下用相对路径，home 下
    // 用 `~` 相对路径，其余用绝对路径。权限自带的 `target` 仍保留逐字路径
    // ——规则引擎和模型看到的就是它。
    let paths = PathDisplay::new(
        "/home/devuser/Codes/tests",
        Some(std::path::PathBuf::from("/home/devuser")),
    );
    let mut state = state_with(permission(
        PermissionKind::Write,
        "/home/devuser/hello.py",
        WRITE_BODY,
    ));
    state.set_path_display(paths.clone());
    let lines = painted_rows(&state, 60, 40);
    assert_eq!(lines[1].trim(), "Create file");
    assert_eq!(
        lines[2].trim(),
        "~/hello.py",
        "the target shortens: {lines:?}"
    );
    let mut state = state_with(permission(
        PermissionKind::Edit,
        "/home/devuser/Codes/tests/script.py",
        EDIT_BODY,
    ));
    state.set_path_display(paths.clone());
    assert_eq!(painted_rows(&state, 60, 40)[2].trim(), "script.py");
    let mut state = state_with(permission(PermissionKind::Write, "/tmp/x.py", WRITE_BODY));
    state.set_path_display(paths);
    assert_eq!(painted_rows(&state, 60, 40)[2].trim(), "/tmp/x.py");
}

#[test]
fn the_pending_cell_above_the_prompt_shortens_with_its_header() {
    // 触发提示的单元格与提示自身的目标，对文件的称呼完全一致。
    let mut state = App::new();
    state.set_path_display(PathDisplay::new(
        "/home/devuser/Codes/tests",
        Some(std::path::PathBuf::from("/home/devuser")),
    ));
    state.begin_stream();
    state.start_tool_batch(&[ToolCallSummary {
        call_id: None,
        name: "Write".to_string(),
        args: "/home/devuser/Codes/tests/tt.py".to_string(),
    }]);
    state.open_permission(permission(
        PermissionKind::Write,
        "/home/devuser/Codes/tests/tt.py",
        WRITE_BODY,
    ));
    let lines = painted_rows(&state, 70, 40);
    assert_eq!(
        lines[0], "● Write(tt.py)",
        "the context cell shortens: {lines:?}"
    );
    assert_eq!(lines[1], "  ⎿  Waiting…");
    assert!(
        lines.iter().any(|l| l.trim() == "tt.py"),
        "…and so does the target row: {lines:?}"
    );
}

// --- 会话输入（docs/tools/interactive-shell.md） ---

#[test]
fn a_session_prompt_shows_what_is_typed_and_where() {
    let mut permission = permission(PermissionKind::Session, "b7x2k9m1q", "print(2 + 2)⏎");
    permission.detail = Some("python3".to_string());
    let text = painted_rows(&state_with(permission), 60, 30);
    let body = text
        .iter()
        .position(|r| r.trim_start().starts_with("print(2 + 2)⏎"))
        .expect("the input is the body, as the cell will show it");
    assert_eq!(text[body - 2].trim_end(), " Session input");
    assert_eq!(text[body], "   print(2 + 2)⏎");
    assert_eq!(text[body + 1], "   into python3 · session b7x2k9m1q");
    assert!(
        !text.iter().any(|r| r.contains('╌')),
        "a command's shape, no framed body: {text:?}"
    );
    assert_eq!(
        text[body + 3].trim_end(),
        " Do you want to send this input?"
    );
    assert_eq!(text[body + 4].trim_end(), " ❯ 1. Yes");
    assert_eq!(
        text[body + 5].trim_end(),
        "   2. Yes, and don't ask again for this session"
    );
    assert_eq!(text[body + 6].trim_end(), "   3. No");
}

#[test]
fn a_session_prompts_description_row_is_dim() {
    let mut permission = permission(PermissionKind::Session, "b1", "y⏎");
    permission.detail = Some("./install.sh".to_string());
    let lines = permission_lines(&state_with(permission), 60, 30);
    let detail = lines
        .iter()
        .find(|line| plain(line).contains("into ./install.sh"))
        .expect("the where row");
    assert_eq!(detail.spans[1].style.fg, Some(permission_detail_color()));
    assert_eq!(
        crate::ui::permission_remember_label(
            &state_with(PermissionRequest {
                detail: None,
                ..zeroth_model::permission::PermissionRequest {
                    call_id: None,
                    id: String::new(),
                    kind: PermissionKind::Session,
                    target: "b1".to_string(),
                    body: String::new(),
                    detail: None,
                    agent: None,
                    agent_id: None,
                }
            })
            .permission()
            .unwrap()
            .request
        ),
        "this session"
    );
}

// --- 鼠标：点击选项行（docs/state/permissions.md） --------------

#[test]
fn the_recorded_option_rows_are_where_the_options_are_drawn() {
    // 这个测试的第一版缺少的检查：它拿命中测试与喂给它的同一批 span 对比，
    // 于是两边可能（也确实）一起出错。这里期望值来自**实际绘制的文字**
    // ——读作 `❯ 1. Yes` 的那一行——而不是 span 本身。
    let state = state_with(permission(
        PermissionKind::Bash,
        "rm -rf build",
        "rm -rf build",
    ));
    let lines = permission_lines(&state, 80, 24);
    let spans = permission_option_rows(&state, 80, 24);
    let plain = |row: usize| -> String {
        lines[row]
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect()
    };
    for (span, index) in &spans {
        let first = plain(span.start);
        assert!(
            first.contains(&format!("{}. ", index + 1)),
            "the span for option {index} starts on a row that does not begin it: \
             {first:?} (row {})",
            span.start
        );
        // span 之后的那一行要么是下一个选项的首行，要么是根本不属于任何
        // 选项的行——绝不是本选项的续行（若出现续行，说明 span 提前结束）。
        if let Some(next) = lines.get(span.end) {
            let text: String = next.spans.iter().map(|s| s.content.as_ref()).collect();
            let starts_option = text
                .split_whitespace()
                .nth(1)
                .is_some_and(|word| word.ends_with('.'));
            if starts_option {
                assert!(
                    text.contains(&format!("{}. ", index + 2)),
                    "the row after option {index} begins option {}, not {}: {text:?}",
                    index + 1,
                    index + 2
                );
            }
        }
    }
}

#[test]
fn a_click_lands_on_the_option_whose_rows_it_hit() {
    // 实时区绘制的是页面的**尾部**，所以指针行是相对页面底部的偏移，
    // 而不是相对顶部。弄错它就会答非所问——在权限提示上，这意味着
    // “允许”与“拒绝”的差别。
    let state = state_with(permission(
        PermissionKind::Bash,
        "rm -rf build",
        "rm -rf build",
    ));
    let width = 80;
    let height = 24;
    let lines = permission_lines(&state, width, height);
    let spans = permission_option_rows(&state, width, height);
    assert_eq!(spans.len(), 3, "a bash prompt offers three answers");

    // 像边界那样把页面尾部画进 `height` 行的区域，再遍历每个绘制行：
    // 包含该行的选项范围，必须正是命中测试给出的答案。
    let painted_from = lines.len().saturating_sub(usize::from(height));
    for row in 0..height {
        let painted_row = painted_from + usize::from(row);
        let expected = spans
            .iter()
            .find(|(span, _)| span.contains(&painted_row))
            .map(|(_, index)| *index);
        assert_eq!(
            permission_option_at(lines.len(), height, &spans, row),
            expected,
            "row {row} (page row {painted_row})"
        );
    }
}

#[test]
fn a_click_off_the_options_answers_nothing() {
    let state = state_with(permission(PermissionKind::Bash, "ls", "ls"));
    let (lines, height) = (permission_lines(&state, 80, 24), 24);
    let spans = permission_option_rows(&state, 80, 24);
    assert_eq!(permission_option_at(lines.len(), height, &spans, 0), None);
    assert_eq!(
        permission_option_at(lines.len(), 0, &spans, 0),
        None,
        "a region with no rows paints no option"
    );
    assert_eq!(
        permission_option_at(lines.len(), height, &[], 5),
        None,
        "no options, no hit"
    );
}

#[test]
fn the_amend_field_has_no_option_rows_to_click() {
    // Tab 把选项换成反馈输入框：在它换回来之前，没有任何可点击的东西。
    let mut state = state_with(permission(PermissionKind::Bash, "ls", "ls"));
    let mut key = |code| {
        state.on_key(KeyEvent::new(code, KeyModifiers::NONE));
    };
    key(KeyCode::Tab);
    assert!(state.permission().is_some_and(|prompt| prompt.amend));
    assert!(permission_option_rows(&state, 80, 24).is_empty());
}
