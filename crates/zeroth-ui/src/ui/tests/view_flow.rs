//! 视图流动策略：屏幕高的带框视图里，哪些行流进 scrollback，以及边界追踪
//! 的签名（`docs/ui/view-flow.md`）。

use super::*;
use crate::ui::{hooks_view_lines, view_flow, view_flow_signature};
use zeroth_model::hooks::{HooksFile, HooksOverview};
use zeroth_model::input::{KeyCode, KeyEvent, KeyModifiers};
use zeroth_model::permission::{PermissionKind, PermissionRequest};

const UNCAPPED: usize = usize::MAX;

/// 命令会远远绕过终端宽度的 hook 详情页。
fn overflowing_hooks() -> App {
    hooks_with_command("--flag-0")
}

fn hooks_with_command(first_arg: &str) -> App {
    let command = format!("{first_arg} {}", "describe ".repeat(300));
    let json = serde_json::json!({"hooks":{"PreToolUse":[{"hooks":[{"type":"command","command":command}]}]}});
    let file = HooksFile::parse(&json.to_string()).expect("fixture parses");
    let mut app = App::new();
    app.open_hooks_menu(HooksOverview::from_file(&file), None, true);
    for _ in 0..3 {
        app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    }
    app
}

#[test]
fn nothing_flows_without_a_tall_framed_view() {
    let app = App::new();
    assert!(view_flow(&app, 80, 24, UNCAPPED).is_none(), "no view open");
    assert!(view_flow_signature(&app, 80, 24, UNCAPPED).is_none());

    // 短页面整页塞得进终端——什么也不流。
    let mut app = App::new();
    app.open_hooks_menu(HooksOverview::from_file(&HooksFile::default()), None, true);
    let lines = hooks_view_lines(&app, 80).len();
    assert!(lines < 40, "the empty list page is short: {lines}");
    assert!(view_flow(&app, 80, 40, UNCAPPED).is_none());
}

#[test]
fn tall_page_flows_its_top_rows() {
    // 底部锚定跳过的行恰好就是流走的行：页面的顶部按顺序，到绘制尾部开始
    // 处为止——scrollback 与屏幕因此读起来是一页连续的页面。
    let app = overflowing_hooks();
    let (width, height) = (60u16, 20u16);
    let lines = hooks_view_lines(&app, width);
    assert!(lines.len() > usize::from(height));
    let flow = view_flow(&app, width, height, UNCAPPED).expect("the page overflows");
    let flowed: Vec<String> = flow.lines.iter().map(plain).collect();
    let expected: Vec<String> = lines[..lines.len() - usize::from(height)]
        .iter()
        .map(plain)
        .collect();
    assert_eq!(flowed, expected);
    assert_eq!(
        Some(flow.signature),
        view_flow_signature(&app, width, height, UNCAPPED),
        "the signature helper matches the flow it stands for"
    );
}

#[test]
fn covering_modal_suppresses_flow() {
    // 资格与绘制优先级一致：打开的权限提示**代替**菜单绘制，所以它盖住
    // 菜单时，菜单的任何内容都不许流。提示本身现在也具备流动资格
    //（docs/ui/view-flow.md），但这个短 bash 提示整页塞得进终端——于是菜单
    // 建立的流动只能干净地收掉，原地不留任何东西。
    let mut app = overflowing_hooks();
    assert!(view_flow(&app, 60, 20, UNCAPPED).is_some());
    app.open_permission(PermissionRequest {
        id: "perm_0".to_string(),
        kind: PermissionKind::Bash,
        target: "echo hi".to_string(),
        call_id: None,
        body: String::new(),
        detail: None,
        agent: None,
        agent_id: None,
    });
    assert!(
        view_flow(&app, 60, 20, UNCAPPED).is_none(),
        "the fitting prompt covers the menu and flows nothing"
    );
}

#[test]
fn signature_covers_only_the_flowed_rows() {
    // 详情页上被忽略的导航键不碰签名；真正流走的命令内容一变就重新签名。
    let mut app = hooks_with_command("--flag-0");
    let (width, height) = (60u16, 20u16);
    assert!(hooks_view_lines(&app, width).len() > usize::from(height));
    let before = view_flow_signature(&app, width, height, UNCAPPED).expect("overflows");
    app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    let after = view_flow_signature(&app, width, height, UNCAPPED).expect("still overflows");
    assert_eq!(before, after, "an ignored key keeps the flowed top");

    // 不同的页面顶部——命令的第一个参数，一行已经流走的内容——就是不同的
    // 流动。
    let other = hooks_with_command("--other-0");
    let changed = view_flow_signature(&other, width, height, UNCAPPED).expect("overflows");
    assert_ne!(before, changed, "changed flowed content re-signs");

    // 终端变窄，换行方式不同——流动也不同。
    let narrower = view_flow_signature(&app, width - 10, height, UNCAPPED).expect("overflows");
    assert_ne!(after, narrower);
}

#[test]
fn capped_flow_keeps_newest_rows() {
    // 病态的页面不能把一次导航变成无界写入：流动保留离绘制尾部最近的
    // 行（也就是最新的——重建上限规则），砍掉最顶端。
    let app = overflowing_hooks();
    let (width, height) = (60u16, 20u16);
    let lines = hooks_view_lines(&app, width);
    let full = lines.len() - usize::from(height);
    let cap = 5usize;
    assert!(full > cap);
    let flow = view_flow(&app, width, height, cap).expect("overflows");
    assert_eq!(flow.lines.len(), cap);
    let kept: Vec<String> = flow.lines.iter().map(plain).collect();
    let expected: Vec<String> = lines[full - cap..full].iter().map(plain).collect();
    assert_eq!(kept, expected, "the rows nearest the region are kept");
}

#[test]
fn pickers_shed_where_menus_flow() {
    // 搜索行选择器同样是带框正文（docs/ui/view-flow.md），但终端矮于它们的
    // 紧凑页时会换更小的一档，直到只剩搜索行，所以它们的页面从不流。它们
    // 在优先级链上的位置仍排在浏览菜单之前：`/settings` 菜单压在 `/hooks`
    // 菜单上时，绘制的就是设置页——于是独自会流的 `/hooks` 此时什么也不流。
    let width = 78u16;
    let mut app = App::new();
    app.open_settings();
    for height in 1..=12 {
        assert!(
            view_flow(&app, width, height, UNCAPPED).is_none(),
            "{height} rows: a rung fits"
        );
    }
    let height = 3;
    let mut hooks = App::new();
    hooks.open_hooks_menu(HooksOverview::from_file(&HooksFile::default()), None, true);
    assert!(
        view_flow(&hooks, width, height, UNCAPPED).is_some(),
        "the /hooks page flows on its own"
    );
    let mut both = App::new();
    both.open_hooks_menu(HooksOverview::from_file(&HooksFile::default()), None, true);
    both.open_settings();
    assert!(
        view_flow(&both, width, height, UNCAPPED).is_none(),
        "the settings page is the painted one, and it fits"
    );
}

#[test]
fn tall_permission_prompt_flows_its_top() {
    // 权限提示现在也和其他视图一样是带框视图（docs/ui/view-flow.md）：比
    // 终端高的页面把静态顶部——开框线、标题、正文开头几行——流走，尾部
    // 块留在画面上。移动选择只重排页面末尾附近的选项行，所以流走的顶部
    // 保持签名，↑/↓ 永远不会 purge 重建。
    let body: String = (1..=200).map(|n| format!("{n:>3} line {n}\n")).collect();
    let mut app = App::new();
    app.open_permission(PermissionRequest {
        kind: PermissionKind::Write,
        target: "big.py".to_string(),
        id: "perm_flow".to_string(),
        body: body.trim_end().to_string(),
        call_id: None,
        detail: None,
        agent: None,
        agent_id: None,
    });
    let (width, height) = (70u16, 24u16);
    let flow = view_flow(&app, width, height, UNCAPPED).expect("the prompt overflows");
    let top: Vec<String> = flow.lines.iter().map(plain).collect();
    assert!(
        top[0].starts_with('─'),
        "the flow opens at the rule: {top:?}"
    );
    assert!(
        top.iter().any(|r| r.contains("Create file")),
        "the title flowed: {top:?}"
    );
    let before = view_flow_signature(&app, width, height, UNCAPPED).expect("overflows");
    app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    let after = view_flow_signature(&app, width, height, UNCAPPED).expect("still overflows");
    assert_eq!(before, after, "an ignored key keeps the flowed top");

    // 塞得下的提示保持普通弹层几何——不流。
    let mut small = App::new();
    small.open_permission(PermissionRequest {
        kind: PermissionKind::Bash,
        target: "echo hi".to_string(),
        id: "perm_small".to_string(),
        body: String::new(),
        call_id: None,
        detail: None,
        agent: None,
        agent_id: None,
    });
    assert!(view_flow(&small, width, height, UNCAPPED).is_none());
}

/// 单问题、选项描述足够多、足以撑破这里任何终端高度的 ask 弹层。
fn overflowing_ask() -> App {
    let mut app = App::new();
    app.open_ask(zeroth_model::ask::AskRequest {
        questions: vec![zeroth_model::ask::AskQuestion {
            options: (0..8)
                .map(|i| zeroth_model::ask::AskOption {
                    description: "A description that explains this option".to_string(),
                    label: format!("Option number {i}"),
                    preview: None,
                })
                .collect(),
            question: "Which of these would you like to pick from this long list?".to_string(),
            header: "Long list".to_string(),
            multi_select: false,
        }],
        id: "ask_flow".to_string(),
    });
    app
}

#[test]
fn tall_ask_modal_flows_its_top() {
    // ask 弹层在这里也是权限提示的兄弟（docs/ui/view-flow.md）：比终端高的
    // 页面以前会把顶部几行——chip 条、问题、开头几个选项——丢进不存在的
    // 缓冲（用户报告的“小终端藏住文字”）。页面先让选择不需要的东西退场
    //（docs/tools/ask.md）；比最小页面还矮时，被跳过的顶部流进真正的
    // scrollback，交给终端自己的滚动去读，绘制的尾部则保留可交互行。
    let app = overflowing_ask();
    let (width, height) = (60u16, 7u16);
    let lines = crate::ui::ask_lines(&app, width, height);
    assert!(lines.len() > usize::from(height), "the page overflows");
    let flow = view_flow(&app, width, height, UNCAPPED).expect("the page overflows");
    let flowed: Vec<String> = flow.lines.iter().map(plain).collect();
    let expected: Vec<String> = lines[..lines.len() - usize::from(height)]
        .iter()
        .map(plain)
        .collect();
    assert_eq!(flowed, expected, "the skipped top is what flows");
    assert!(
        flowed[0].starts_with('─'),
        "the flow opens at the page's top rule: {flowed:?}"
    );
    assert!(
        flowed.iter().any(|r| r.contains("Which of these")),
        "the question rides the flow: {flowed:?}"
    );
    assert_eq!(
        Some(flow.signature),
        view_flow_signature(&app, width, height, UNCAPPED),
        "the signature helper matches the flow it stands for"
    );

    // 在绘制尾部内两行之间移动，流走的顶部签名不变——只动尾部的 ↑/↓ 不触发
    // purge 重建（权限提示的规则）。↑ 回卷到 Chat，再 ↑ 到 Other 行；两者
    // 都待在窗口尾部、同一个流走的顶部之下。
    let mut app = overflowing_ask();
    app.on_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
    let a = view_flow_signature(&app, width, height, UNCAPPED).expect("overflows");
    app.on_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
    let b = view_flow_signature(&app, width, height, UNCAPPED).expect("still overflows");
    assert_eq!(a, b, "a tail-only step keeps the flowed top");

    // 塞得下的弹层不流——区域自己就能整页显示。
    let mut small = App::new();
    small.open_ask(zeroth_model::ask::AskRequest {
        questions: vec![zeroth_model::ask::AskQuestion {
            options: vec![zeroth_model::ask::AskOption {
                description: String::new(),
                label: "Yes".to_string(),
                preview: None,
            }],
            question: "Coffee?".to_string(),
            header: "Coffee".to_string(),
            multi_select: false,
        }],
        id: "ask_small".to_string(),
    });
    assert!(view_flow(&small, width, 40, UNCAPPED).is_none());
}

/// 在某条 shell 的**详情**页打开的 ↓ 后台管理器——正在实时跟踪、在矮终端
/// 上顶部曾被丢进不存在的缓冲的页面（`docs/tools/background.md`）。
fn background_details_app() -> App {
    let mut app = App::new();
    app.bg_started(
        "bash_1",
        "for i in $(seq 1 100); do echo $i; sleep 1; done",
        None,
        true,
        None,
    );
    for i in 1..=20 {
        app.bg_output("bash_1", &format!("{i}\n"));
    }
    app.set_background_runtime("bash_1", std::time::Duration::from_secs(64));
    app.open_background_view();
    app.panels.background_view = Some(BackgroundView::Details {
        id: "bash_1".to_string(),
    });
    app
}

#[test]
fn background_details_page_flows_its_top() {
    // 报告的 bug：比终端高的详情页底部锚定，被跳过的行——顶部分隔线、
    // `Shell details` 标题、状态/运行时长字段——进了不存在的缓冲，于是
    // 往上滚终端时，对话径直连进一个无头的框。现在它们像每个带框视图一样
    // 流进真正的 scrollback（docs/ui/view-flow.md）。
    let app = background_details_app();
    let (width, height) = (60u16, 20u16);
    let lines = crate::ui::background_view_lines(&app, width);
    assert!(lines.len() > usize::from(height), "the page overflows");
    let flow = view_flow(&app, width, height, UNCAPPED).expect("the details page overflows");
    let flowed: Vec<String> = flow.lines.iter().map(plain).collect();
    let expected: Vec<String> = lines[..lines.len() - usize::from(height)]
        .iter()
        .map(plain)
        .collect();
    assert_eq!(flowed, expected, "the skipped top is what flows");
    assert!(
        flowed[0].starts_with('─'),
        "the flow opens at the page's top rule: {flowed:?}"
    );
    assert!(
        flowed.iter().any(|r| r.contains("Shell details")),
        "the title rides the flow: {flowed:?}"
    );
    assert_eq!(
        Some(flow.signature),
        view_flow_signature(&app, width, height, UNCAPPED),
        "the signature helper matches the flow it stands for"
    );
}

#[test]
fn details_flowed_top_freezes_during_ticks() {
    // 详情页在实时跟踪：运行时长每秒推进，输出框不断长高，节奏是打开条带
    // 持续运行的 32ms 动画节拍（`App::wants_animation_frames`）。给这些行
    // 签名会每秒 purge 重建整个屏幕三十次，所以这一页改为给**它描述的
    // shell** 签名：提交到区域上方的行就此冻结，而 scrollback 本来也只会
    // 保留到这个程度。
    let mut app = background_details_app();
    let (width, height) = (60u16, 19u16);
    let flowed: Vec<String> = view_flow(&app, width, height, UNCAPPED)
        .expect("overflows")
        .lines
        .iter()
        .map(plain)
        .collect();
    assert!(
        flowed.iter().any(|r| r.contains("Runtime:")),
        "the ticking runtime row is inside the flow at this height: {flowed:?}"
    );
    let before = view_flow_signature(&app, width, height, UNCAPPED).expect("overflows");
    app.set_background_runtime("bash_1", std::time::Duration::from_secs(65));
    app.bg_output("bash_1", "21\n");
    let after = view_flow_signature(&app, width, height, UNCAPPED).expect("still overflows");
    assert_eq!(before, after, "a tick must not churn a purge rebuild");
}

#[test]
fn moving_off_details_re_signs() {
    // 冻结只针对节拍：任何真正移动页面的操作都重新签名，边界的 purge 重建
    // 会重新流动——换一条 shell、走回列表、改变尺寸。
    let (width, height) = (60u16, 20u16);
    let mut app = background_details_app();
    let details = view_flow_signature(&app, width, height, UNCAPPED).expect("overflows");

    let mut other = background_details_app();
    other.bg_started("bash_2", "ping x.com", None, true, None);
    other.panels.background_view = Some(BackgroundView::Details {
        id: "bash_2".to_string(),
    });
    assert_ne!(
        Some(details),
        view_flow_signature(&other, width, height, UNCAPPED),
        "a different shell's page is a different flow"
    );

    assert_ne!(
        Some(details),
        view_flow_signature(&app, width, height - 2, UNCAPPED),
        "a resize re-signs: two more rows flow"
    );

    app.panels.background_view = Some(BackgroundView::List { selected: 0 });
    assert_ne!(
        Some(details),
        view_flow_signature(&app, width, height, UNCAPPED),
        "walking back to the list re-signs"
    );
}

#[test]
fn manager_list_signs_rows_like_any_menu() {
    // 只有详情页在走节拍。列表随按键变化，所以沿用普通规则——流走的顶部内
    // 移动选择就重新签名，重建时重新流动那个移动后的 `❯`。
    let mut app = App::new();
    for i in 0..3 {
        app.bg_started(
            &format!("bash_{i}"),
            &format!("sleep {i}"),
            None,
            true,
            None,
        );
    }
    app.open_background_view();
    let (width, height) = (60u16, 5u16);
    let flowed: Vec<String> = view_flow(&app, width, height, UNCAPPED)
        .expect("the list overflows a 5-row terminal")
        .lines
        .iter()
        .map(plain)
        .collect();
    assert!(
        flowed.iter().any(|r| r.contains("❯ sleep 0")),
        "the selected row is inside the flow at this height: {flowed:?}"
    );
    let before = view_flow_signature(&app, width, height, UNCAPPED).expect("overflows");
    app.panels.background_view = Some(BackgroundView::List { selected: 1 });
    let after = view_flow_signature(&app, width, height, UNCAPPED).expect("still overflows");
    assert_ne!(before, after, "a selection move re-signs the list's flow");

    // ……shell 已消失的 Details 视图也一样：它渲染的是列表
    //（`background_view_lines` 的防御性回退），一个会移动的页面——把它
    // 冻结在死 id 上会让名册卡在退出中途。
    app.panels.background_view = Some(BackgroundView::Details {
        id: "ghost".to_string(),
    });
    let ghost =
        view_flow_signature(&app, width, height, UNCAPPED).expect("the fallback list flows");
    app.bg_exited("bash_2", Some(0), false);
    assert_ne!(
        Some(ghost),
        view_flow_signature(&app, width, height, UNCAPPED),
        "the fallback list re-signs as its rows change"
    );
}

/// 一次正在流式输出 `bash` 调用的回合——用户在矮终端上报告丢失的条带内容
///（`docs/ui/strip-flow.md`）。
fn streaming_bash_turn() -> App {
    let mut app = App::new();
    app.begin_stream();
    app.start_tool("Bash", "ping google.com -c 100 -4", None);
    for i in 1..=20 {
        app.push_tool_output(&format!("64 bytes from 1e100.net: icmp_seq={i}\n"));
    }
    app.set_status_times(std::time::Duration::from_secs(64), None);
    app.set_command_elapsed(Some(std::time::Duration::from_secs(64)));
    app
}

#[test]
fn squeezed_strip_flows_unpainted_rows() {
    // 报告的 bug：终端缩小时，`preview_lines` 从**末尾**裁掉运行中的
    // 单元——先是 `+N lines` 页脚与 ctrl+b 提示，然后输出行，最后页头
    //——统统裁进不存在的缓冲。现在它们流进真正的 scrollback，于是单元能
    // **滚动**：顶部冻结在区域上方，最新的行留在屏幕上。
    let app = streaming_bash_turn();
    let (width, height) = (60u16, 11u16);
    let want = crate::ui::preview_rows(&app, width);
    let painted = crate::ui::fitted_preview_rows(&app, width, height);
    assert!(
        painted < want,
        "the fixture must squeeze the preview ({painted} of {want} rows)"
    );
    let flow = view_flow(&app, width, height, UNCAPPED).expect("the strip overflows");
    let flowed: Vec<String> = flow.lines.iter().map(plain).collect();
    assert_eq!(
        flowed.len(),
        usize::from(want - painted),
        "exactly the rows the paint cannot show: {flowed:?}"
    );
    assert!(
        flowed[0].contains("Bash(ping google.com -c 100 -4)"),
        "the cell's header is what freezes above the region: {flowed:?}"
    );
}

#[test]
fn strip_flow_freezes_during_streaming() {
    // 条带按回合的 32ms 动画节拍跳动——输出尾巴、耗时、呼吸圆点。给它的行
    // 签名会每秒 purge 重建屏幕三十次，所以改为给条带**属于什么**签名，
    // 流走的行因此冻结（↓ 管理器的规则，`docs/ui/view-flow.md`）。
    let mut app = streaming_bash_turn();
    let (width, height) = (60u16, 11u16);
    let before = view_flow_signature(&app, width, height, UNCAPPED).expect("overflows");
    app.push_tool_output("64 bytes from 1e100.net: icmp_seq=21\n");
    app.set_status_times(std::time::Duration::from_secs(65), None);
    let after = view_flow_signature(&app, width, height, UNCAPPED).expect("still overflows");
    assert_eq!(before, after, "a streamed line must not churn a rebuild");
}

#[test]
fn new_call_and_resize_re_sign_strip_flow() {
    let (width, height) = (60u16, 11u16);
    let app = streaming_bash_turn();
    let first = view_flow_signature(&app, width, height, UNCAPPED).expect("overflows");

    let mut next = streaming_bash_turn();
    next.end_tool("done", true);
    next.start_tool("Bash", "ping example.com -c 100 -4", None);
    for i in 1..=20 {
        next.push_tool_output(&format!("64 bytes from example: icmp_seq={i}\n"));
    }
    assert_ne!(
        Some(first),
        view_flow_signature(&next, width, height, UNCAPPED),
        "a different call is a different flow"
    );
    assert_ne!(
        Some(first),
        view_flow_signature(&app, width, height - 2, UNCAPPED),
        "a resize re-signs: two more rows flow"
    );
}

#[test]
fn fitting_strip_flows_nothing() {
    // 最常见的情况不受影响：装得下整个单元的终端整块绘制，区域上方什么也
    // 不提交。
    let app = streaming_bash_turn();
    assert!(
        view_flow(&app, 60, 40, UNCAPPED).is_none(),
        "nothing flows while the strip fits"
    );
    // ……完全没有条带的空闲会话也一样。
    assert!(view_flow(&App::new(), 60, 6, UNCAPPED).is_none());
}

#[test]
fn starved_strip_also_flows_status_line() {
    // 越过预览之后，`live_layout` 会饿死条带本身——这么矮的终端连状态行
    // 也一并丢掉。它冻结在区域上方而不是消失（“状态指示器在活动窗口里
    // 看不见时就冻结它”）。
    let app = streaming_bash_turn();
    let (width, height) = (60u16, 4u16);
    let flow = view_flow(&app, width, height, UNCAPPED).expect("the strip overflows");
    let flowed: Vec<String> = flow.lines.iter().map(plain).collect();
    assert!(
        flowed.iter().any(|r| r.contains("esc to interrupt")),
        "the status line rides the flow: {flowed:?}"
    );
    assert!(
        flowed[0].contains("Bash(ping google.com -c 100 -4)"),
        "the flow still opens at the strip's own top: {flowed:?}"
    );
}

#[test]
fn reply_frontier_never_flows() {
    // 回复的预览是它**未提交**的前沿：`StreamRender` 已经把每条完成的行
    // 提交进 scrollback，所以它丢的行并没有丢——而给每个 chunk 都在生长的
    // 前沿签名，会让每个 chunk 都重新签名。只有解析前到不了任何缓冲的
    // 实时单元才流。
    let mut app = App::new();
    app.begin_stream();
    for i in 0..40 {
        app.push_chunk(&format!("word{i} "));
    }
    app.set_stream_preview_rows(8);
    assert!(
        view_flow(&app, 60, 10, UNCAPPED).is_none(),
        "the frontier is already committed row by row — nothing to freeze"
    );
}

/// 一次正在生成 30 行 `write` 的回合，内容还开着。
fn streaming_write_turn(lines: usize, closed: bool) -> App {
    let content: String = (1..=lines).map(|i| format!("row {i}\n")).collect();
    let encoded = serde_json::to_string(&content).expect("a string encodes");
    let content = if closed {
        format!("{encoded}}}")
    } else {
        encoded[..encoded.len() - 1].to_string()
    };
    let mut app = App::new();
    app.begin_stream();
    app.push_tool_call_fragment(&zeroth_model::events::ToolCallFragment {
        name: "write".to_string(),
        arguments: format!(r#"{{"path":"a.py","content":{content}"#),
        index: 0,
    });
    app
}

#[test]
fn streaming_write_is_live_cell_flowed_not_trimmed() {
    let app = streaming_write_turn(30, false);
    let (width, height) = (60u16, 8u16);
    assert_eq!(
        crate::ui::live::strip_content_preview_rows(&app, width, height),
        crate::ui::preview_rows(&app, width),
        "the content is built at its full ask"
    );
    let flow = view_flow(&app, width, height, UNCAPPED).expect("the strip overflows");
    assert!(
        plain(&flow.lines[0]).contains("Write(a.py)"),
        "the header freezes above the region: {:?}",
        flow.lines.iter().map(plain).collect::<Vec<_>>()
    );
}

#[test]
fn write_flow_holds_until_completion() {
    let (width, height) = (60u16, 8u16);
    let before = view_flow_signature(&streaming_write_turn(30, false), width, height, UNCAPPED)
        .expect("overflows");
    let after = view_flow_signature(&streaming_write_turn(31, false), width, height, UNCAPPED)
        .expect("still overflows");
    assert_eq!(before, after, "a streamed line must not churn a rebuild");
    let finished = view_flow_signature(&streaming_write_turn(31, true), width, height, UNCAPPED)
        .expect("still overflows");
    assert_ne!(
        after, finished,
        "the flip from tail to head replaces every row, so it re-signs"
    );
}
