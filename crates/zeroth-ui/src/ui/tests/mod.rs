//! [`crate::ui`] 的单元测试，按模块布局拆分。
//!
//! 这里每个文件都是 `crate::ui` 的后代，因此测试仍能像拆分前那个扁平的
//! `mod tests` 一样，摸到各渲染器的私有助手。

// 用 re-export（而非普通 import），让下面的分区模块经各自的 `use super::*`
// 就能访问整个 `crate::ui`——私有项也算。
use super::*;

use zeroth_app::app::{FileSearch, LocalChoice, ModelFetchError, ProviderChoice};
use zeroth_model::status::RetryInfo;
use zeroth_model::types::Message;

mod agent;
mod ask_view;
mod assistant;
mod background_view;
mod classifier_view;
mod config_review_view;
mod context_usage_view;
mod context_view;
mod donate_view;
mod export_view;
mod file_cell;
mod footer;
mod header;
mod hook_cell;
mod hooks_view;
mod image;
mod inline;
mod inline_diff;
mod layout;
mod live;
mod login_view;
mod menu;
mod message;
mod model_view;
mod offline;
mod palette;
mod permission_view;
mod pinned_prompt;
mod reasoning;
mod resume_view;
mod schedule;
mod scrollbar;
mod search;
mod secrets_view;
mod selection;
mod session_bar;
mod settings_view;
mod skills_view;
mod spinner_view;
mod status;
mod stream_render;
mod stream_stress;
mod table;
mod tasks;
mod theme_view;
mod tips;
mod tool;
mod tool_group;
mod transcript;
mod view_flow;
mod wrap;

/// RGB 颜色的 `(r, g, b)`——混色测试的算术。
pub(super) fn rgb_of(color: Color) -> (u8, u8, u8) {
    if let Color::Rgb(r, g, b) = color {
        return (r, g, b);
    }
    panic!("expected an RGB colour, got {color:?}");
}

/// `line` 是否穿着页面标题唯一的装扮（`docs/ui/theme.md`）：文字染上当前
/// 主题的横幅渐变——以渐变起点开笔、至少两种墨色——且整体加粗。
pub(super) fn wears_the_title_dress(line: &Line) -> bool {
    let glyphs: Vec<&Span> = line
        .spans
        .iter()
        .filter(|span| !span.content.trim().is_empty())
        .collect();
    let Some(first) = glyphs.first() else {
        return false;
    };
    let mut hues = std::collections::HashSet::new();
    for span in &glyphs {
        if let Some(fg) = span.style.fg {
            hues.insert(rgb_of(fg));
        }
    }
    first.style.fg == Some(crate::ui::theme::header_gradient_start())
        && hues.len() >= 2
        && glyphs
            .iter()
            .all(|span| span.style.add_modifier.contains(Modifier::BOLD))
}

/// [`wears_the_title_dress`] 的缓冲版：逐格读回第 `y` 行从缩进列到最后一个
/// 字形的标题。
pub(super) fn painted_title_wears_the_dress(buf: &Buffer, y: u16) -> bool {
    let mut cells: Vec<&ratatui::buffer::Cell> = Vec::new();
    for x in 2..buf.area.width {
        cells.push(&buf[(x, y)]);
    }
    let Some(stop) = cells
        .iter()
        .rposition(|cell| !cell.symbol().trim().is_empty())
    else {
        return false;
    };
    let title = &cells[..=stop];
    let mut inks = std::collections::HashSet::new();
    for cell in title {
        if !cell.symbol().trim().is_empty() {
            inks.insert(rgb_of(cell.fg));
        }
    }
    let starts_right = title
        .first()
        .is_some_and(|cell| cell.fg == crate::ui::theme::header_gradient_start());
    starts_right
        && inks.len() >= 2
        && title
            .iter()
            .filter(|cell| !cell.symbol().trim().is_empty())
            .all(|cell| cell.modifier.contains(Modifier::BOLD))
}

/// 把一行的 span 内容拼成纯文本。
pub(super) fn plain(line: &Line) -> String {
    line.spans.iter().map(|s| s.content.as_ref()).collect()
}

/// 把缓冲的第 `y` 行读回为字符串。
pub(super) fn row(buf: &Buffer, y: u16, width: u16) -> String {
    let mut out = String::new();
    for x in 0..width {
        out.push_str(buf[(x, y)].symbol());
    }
    out
}

/// 断言带框内联视图的整页——`page`，从顶部分隔线到底部分隔线——框内没有
/// 一行花在空白上：内容从开框线下面一行开始，到收框线上面一行结束。每个
/// 占据终端的、替换输入框的视图都与上方对话共享屏幕，贴住分隔线的空白行
/// 就是白白丢掉的一行对话（`docs/ui/view-flow.md` 的 *The frame hugs its
/// content*）。`what` 在失败信息里给页面命名。
#[track_caller]
pub(super) fn assert_frame_hugs_content(what: &str, page: &[Line<'_>]) {
    let body: Vec<String> = page
        .iter()
        .map(|line| plain(line).trim_end().to_owned())
        .collect();
    assert!(
        body.len() >= 3,
        "{what}: expected rule / content / rule, saw {body:?}"
    );
    let foot = body.len() - 1;
    let opening_rule = body[0].starts_with('─');
    let closing_rule = body[foot].starts_with('─');
    let opening_gap = body[1].is_empty();
    let closing_gap = body[foot - 1].is_empty();
    for (holds, complaint) in [
        (
            opening_rule,
            format!("{what} must open on its rule: {body:?}"),
        ),
        (
            closing_rule,
            format!("{what} must close on its rule: {body:?}"),
        ),
        (
            !opening_gap,
            format!("{what} leaves a blank row under its top rule: {body:?}"),
        ),
        (
            !closing_gap,
            format!("{what} leaves a blank row over its bottom rule: {body:?}"),
        ),
    ] {
        assert!(holds, "{complaint}");
    }
}

/// 无附件的排队文本批次——队列测试的常见形状。
pub(super) fn batch(texts: &[&str]) -> QueuedTurn {
    QueuedTurn::Messages {
        images: Vec::new(),
        texts: texts.iter().map(|s| (*s).to_string()).collect(),
    }
}

// --- 工具输出视图：完整对话 transcript（Ctrl+O 浮层）---

/// 驱动一个应用走完 `user → "let me check" → Read(ok) → "all done"`。
pub(super) fn transcript_fixture() -> App {
    let mut ui = App::new();
    ui.record_user_message("hello");
    ui.begin_stream();
    ui.push_chunk("let me check");
    ui.flush_streaming_segment();
    ui.start_tool("Read", "f", None);
    ui.end_tool("L1\nL2\nL3", true);
    ui.push_chunk("all done");
    ui.finish_stream();
    ui
}

// --- 时间戳：只显示用户消息的，右下角，且仅在 transcript ---

pub(super) const STAMP: &str = "03:20 AM";

/// 一条用户消息、一次工具调用、一条助手回复，都带时间戳（只有用户的可以
/// 显示）。
pub(super) fn stamped_history() -> Vec<HistoryItem> {
    let user = HistoryItem::Message(Message {
        images: Vec::new(),
        timestamp: STAMP.to_string(),
        role: Role::User,
        text: "hi".to_string(),
    });
    let call = HistoryItem::Tool(ToolCall {
        name: "Read".to_string(),
        shell: false,
        status: ToolStatus::Ok,
        output: "out".to_string(),
        args: "f".to_string(),
        timestamp: STAMP.to_string(),
        truncated: false,
        context_output: None,
        arguments: None,
        approval_note: None,
        batch: None,
        call_id: None,
        position: None,
        run: zeroth_model::events::ToolRun::default(),
    });
    let reply = HistoryItem::Message(Message {
        text: "hello".to_string(),
        timestamp: STAMP.to_string(),
        role: Role::Assistant,
        images: Vec::new(),
    });
    vec![user, call, reply]
}

// --- 实时状态行与落盘的 “Done” 摘要（docs/ui/status-indicator.md）---

/// 带给定指标的实时状态（动词固定为 “Working”）。
pub(super) fn status(
    tokens: usize,
    arrow: TokenArrow,
    elapsed: u64,
    thinking: Option<u64>,
) -> TurnStatus {
    TurnStatus {
        tokens,
        arrow,
        elapsed: Duration::from_secs(elapsed),
        thinking: thinking.map(Duration::from_secs),
        verb: "Working",
        done_verb: "Worked",
        rotates_from: None,
        shell: false,
        retry: None,
        offline: None,
        tip: None,
    }
}

// --- render_live（对着普通 Buffer）---

pub(super) fn buffer(width: u16, height: u16) -> Buffer {
    Buffer::empty(Rect::new(0, 0, width, height))
}

// --- 对话重绘（尺寸变化后）---

pub(super) fn msg(role: Role, text: &str) -> HistoryItem {
    HistoryItem::Message(Message {
        text: text.to_string(),
        images: Vec::new(),
        role,
        timestamp: String::new(),
    })
}

pub(super) fn tool(name: &str, args: &str, status: ToolStatus, output: &str) -> ToolCall {
    ToolCall {
        name: name.to_string(),
        args: args.to_string(),
        status,
        output: output.to_string(),
        shell: false,
        truncated: false,
        timestamp: String::new(),
        context_output: None,
        arguments: None,
        approval_note: None,
        batch: None,
        call_id: None,
        position: None,
        run: zeroth_model::events::ToolRun::default(),
    }
}

// --- 斜杠命令面板的渲染与几何 ---

/// 输入为 `input`、面板在 `selected` 处打开的应用。
pub(super) fn palette(input: &str, selected: usize) -> App {
    let mut app = App::new();
    app.editor.input = TextArea::from_text(input);
    app.command_menu = Some(zeroth_app::app::CommandMenu::new(selected));
    app
}

// --- /compact：标记格（docs/architecture/compact.md）---

/// 不带 token 信息的测试标记（量规出现之前的形状）。
pub(super) fn bare_compaction(summary: &str) -> zeroth_model::types::Compaction {
    zeroth_model::types::Compaction {
        summary: summary.into(),
        auto: false,
        before: 0,
        after: 0,
        secs: 0,
        timestamp: String::new(),
    }
}

// --- 输入框下方的会话上下文页脚（docs/ui/footer.md）---

/// 注入会话信息的应用，与 `main.rs` 启动时一样。
pub(super) fn with_session() -> App {
    let mut app = App::new();
    app.set_session_info("dummy_model_name", "~/zeroth");
    app
}

// --- 页脚槽位里的 Ctrl+R 搜索行（docs/input/history-search.md）---

/// 记录 `history`、并已输入 `query` 打开 Ctrl+R 搜索的应用——走真实按键
/// 路径驱动。
pub(super) fn searching(history: &[&str], query: &str) -> App {
    use zeroth_model::input::{KeyCode, KeyEvent, KeyModifiers};
    let mut app = App::new();
    for text in history {
        app.composer.input_history.record(text);
    }
    app.on_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL));
    for c in query.chars() {
        app.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
    }
    app
}

/// 在 `matches` 上打开文件选择器的应用（输入是 `@query`）。
pub(super) fn file_picker(query: &str, matches: Vec<FileMatch>, selected: usize) -> App {
    let mut app = App::new();
    app.editor.input = TextArea::from_text(&format!("@{query}"));
    app.overlays.file_search = Some(FileSearch {
        query: query.to_string(),
        matches,
        selected,
        waiting: false,
        truncated: false,
    });
    app
}

// --- Esc-Esc 回退的渲染（docs/input/backtrack.md）---

/// 持有两轮已完成交换、可预览的应用。
pub(super) fn backtrack_app() -> App {
    let mut app = App::new();
    for (user, reply) in [("first", "a"), ("second", "b")] {
        app.record_user_message(user);
        app.begin_stream();
        app.push_chunk(reply);
        app.finish_stream();
        app.end_turn(1);
    }
    app
}

// ===== 内联 /model 选择器（docs/providers/llm.md）=====

pub(super) fn model_entry(id: &str, provider: &str, name: &str) -> ModelEntry {
    ModelEntry {
        provider: provider.into(),
        id: id.into(),
        display_name: name.into(),
        max_output: None,
        context: None,
        vision: None,
        reasoning: None,
        service_tiers: Vec::new(),
    }
}

/// 以给定模型就绪的选择器，`selected`/`active` 已设好。
pub(super) fn model_picker(models: Vec<ModelEntry>, selected: usize, active: &str) -> ModelPicker {
    ModelPicker {
        models,
        selected,
        active_id: active.into(),
        status: ModelLoad::Ready,
        query: String::new(),
        ..ModelPicker::default()
    }
}

pub(super) fn three_models() -> Vec<ModelEntry> {
    [
        ("anthropic/claude-3-haiku", "Anthropic: Claude 3 Haiku"),
        ("anthropic/claude-fable-5", "Anthropic: Claude Fable 5"),
        ("moonshotai/kimi-k2.6", "MoonshotAI: Kimi K2.6"),
    ]
    .into_iter()
    .map(|(id, name)| model_entry(id, "openrouter", name))
    .collect()
}

// --- 内联 `/login` 引导流程（docs/providers/llm.md）。---

fn login_choices() -> Vec<ProviderChoice> {
    [
        ("openrouter", "OpenRouter", "OPENROUTER_API_KEY", true),
        ("together", "Together AI", "TOGETHER_API_KEY", false),
    ]
    .into_iter()
    .map(|(id, name, env_var, configured)| ProviderChoice {
        name: name.into(),
        id: id.into(),
        env_var: env_var.into(),
        configured,
        description: String::new(),
        key_url: String::new(),
    })
    .collect()
}

/// 本地服务器行（`docs/providers/local-models.md`）：LM Studio 与 Ollama，
/// 各自把地址存进自己的变量。
pub(super) fn login_locals() -> Vec<LocalChoice> {
    vec![
        LocalChoice {
            name: "LM Studio".into(),
            id: "lmstudio".into(),
            host: "http://127.0.0.1:1234".into(),
            description: "Open models running in LM Studio on your own machine.".into(),
            install_url: "https://lmstudio.ai/download".into(),
            configured: false,
            host_env: Some("LMSTUDIO_HOST".into()),
            token_env: "LM_API_TOKEN".into(),
        },
        LocalChoice {
            name: "Ollama".into(),
            id: "ollama".into(),
            host: "http://127.0.0.1:11434".into(),
            description: "Open models running locally on your own machine.".into(),
            install_url: "https://ollama.com/download".into(),
            configured: true,
            host_env: Some("OLLAMA_HOST".into()),
            token_env: "OLLAMA_HOST_API_KEY".into(),
        },
    ]
}

/// 带搜索行的选择器，其 `❯` 搜索行在整页与紧凑页上的行号——顶部分隔线
/// (0)、搜索行 (1)：没有空白行贴着分隔线（`docs/ui/view-flow.md` 的
/// *The frame hugs its content*）。更矮终端的档位会把它上移
///（`compact_page`），所以边界是从构建出的页面里**找**它，而不是钉死。
pub(super) const SEARCH_ROW: u16 = 1;

/// 矮终端上的带搜索行选择器（`docs/ui/view-flow.md` 的 *A page that sheds
/// rows before it flows*）：从三十行缩到一行，它的页面——`page(height)`，
/// 纯行，较高的那些是整页——都放得下，保住携带 `query` 的 `❯` 搜索行、
/// 从两行前开始的高亮行与从三行前开始的 `hint`，绝不叠两条空白行，也绝不
/// 让空白行贴住它保留下来的分隔线（`docs/ui/view-flow.md` 的 *The frame
/// hugs its content*）。底边固定的紧凑页曾让搜索行在八行时流进
/// scrollback、高亮行在六行时流走。
pub(super) fn assert_sheds_to_its_search_line(
    page: impl Fn(u16) -> Vec<String>,
    query: &str,
    highlighted: &str,
    hint: &str,
) {
    let needle = format!("  ❯ {query}");
    let needle = needle.trim_end();
    let vacant = |line: &String| line.is_empty();
    let hugs = |rule: Option<&String>, neighbour: Option<&String>| {
        !rule.is_some_and(|text| text.starts_with('─')) || !neighbour.is_some_and(vacant)
    };
    for rows in 1..=30_u16 {
        let body: Vec<String> = page(rows)
            .iter()
            .map(|line| line.trim_end().to_owned())
            .collect();
        let shapes = [
            (
                body.len() <= usize::from(rows),
                "the page stays inside the terminal",
            ),
            (
                body.iter().any(|line| line == needle),
                "the search line survives",
            ),
            (
                body.windows(2).all(|pair| !pair.iter().all(vacant)),
                "two blank rows never stack",
            ),
            (
                hugs(body.first(), body.get(1)),
                "no blank hugs the top rule",
            ),
            (
                hugs(body.last(), body.iter().rev().nth(1)),
                "no blank hugs the bottom rule",
            ),
        ];
        for (holds, claim) in shapes {
            assert!(holds, "{rows} rows: {claim}: {body:#?}");
        }
        if rows >= 2 {
            assert!(
                body.iter().any(|line| line.contains(highlighted)),
                "{rows} rows: the highlighted row survives: {body:#?}"
            );
        }
        if rows >= 3 {
            assert!(
                body.iter().any(|line| line.contains(hint)),
                "{rows} rows: the hint survives: {body:#?}"
            );
        }
    }
}

/// 搜索行选择器 `app` 的光标——其页面在此终端上是 `page`（纯行）——绘制在
/// 页面自身高度的区域里，应落在搜索行上、`query` 之后，绝不被钳到列表的
/// 某一行。
pub(super) fn assert_caret_on_search_line(app: &App, page: &[String], width: u16, query: &str) {
    let needle = format!("  ❯ {query}");
    let line_no = page
        .iter()
        .position(|line| line.trim_end() == needle.trim_end())
        .unwrap_or_else(|| panic!("no search line in {page:#?}"));
    let rows = u16::try_from(page.len()).expect("rows");
    let col = u16::try_from(4 + crate::ui::wrap::cols(query)).expect("cols");
    let expected = (col, u16::try_from(line_no).expect("row"));
    assert_eq!(
        cursor_position(Rect::new(0, 0, width, rows), app),
        expected,
        "{rows} rows: {page:#?}"
    );
}

/// 停在根步骤（选择方式）上的 `/login` 流程。
pub(super) fn login_app() -> App {
    let mut flow = App::new();
    flow.open_key_onboarding(login_choices(), login_locals(), "~/.zeroth/.env");
    flow
}

/// ……向下一步，API 密钥 provider 列表。
pub(super) fn login_app_provider() -> App {
    let mut flow = login_app();
    flow.overlays.key_onboarding.as_mut().unwrap().step = KeyStep::Provider;
    flow
}

// --- 后台 shell（docs/tools/background.md）---

pub(super) fn bg_notice(code: Option<i32>, killed: bool) -> zeroth_model::types::BackgroundNotice {
    zeroth_model::types::BackgroundNotice {
        description: "Ping x.com 200 times".to_string(),
        id: "bash_1".to_string(),
        code,
        killed,
        output_tail: "tail".to_string(),
        waiting: false,
        origin: None,
        timestamp: String::new(),
    }
}

pub(super) fn spec(id: &str, desc: &str, background: bool) -> zeroth_model::events::AgentSpec {
    zeroth_model::events::AgentSpec {
        description: desc.into(),
        agent_type: "general-purpose".into(),
        id: id.into(),
        prompt: "task?".into(),
        background,
        arguments: None,
        call_id: None,
    }
}

/// `screen`——scrollback 加条带——是否就是批次渲染 `batch`，或 `batch` 加
/// **尾部空白行**：条带保留的补白，使它不会在两个 token 之间缩得比移进
/// scrollback 的还多，输入框也绝不往上跳（`StreamRender::preview` 的下限，
/// `docs/ui/slow-stream.md`）。这是共享前沿契约唯一允许的容差，且只允许这种
/// 形状——每个内容行都必须精确匹配，而打开的代码围栏里的尾部空白行两边都
/// 算内容。
pub(super) fn matches_up_to_padding<T: PartialEq>(
    screen: &[T],
    batch: &[T],
    blank: impl Fn(&T) -> bool,
) -> bool {
    if screen.len() < batch.len() || screen[..batch.len()] != batch[..] {
        return false;
    }
    screen[batch.len()..].iter().all(blank)
}

/// [`matches_up_to_padding`] 的单行文本版。
pub(super) fn blank_text(line: &str) -> bool {
    line.trim().is_empty()
}
