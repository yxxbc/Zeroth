//! `/hooks` 菜单：浏览 hooks 配置，并在详情页逐条切换 hook 的信任状态。
//! 见 `docs/tools/hooks-menu.md`。
//!
//! 布局沿用 ↓ 管理带的模式，而不是 `/settings` 的固定槽位：由
//! [`hooks_view_lines`] 逐行构造整个带框正文——事件说明可能多行，详情页的命令
//! 框会折行，所以高度由内容驱动，自然就是 `lines.len()`，
//! [`hooks_menu_height`] 与 [`render_hooks_menu`] 因此不可能对不上。

use super::model_view::model_rule;
use super::theme::*;
use super::wrap::{cols, ellipsize, wrap_output};
use super::*;

use zeroth_app::app::{HooksLevel, HooksMenu};
use zeroth_model::hooks::{EventOverview, event_description, event_has_matchers, event_summary};

/// 缩进槽之外还剩多少列，至少留 1 列（`ellipsize`/`wrap_text` 都不接受 0）。
fn inset_room(width: u16) -> usize {
    (width as usize).saturating_sub(cols(MODEL_INDENT)).max(1)
}

/// 缩进 `MODEL_INDENT`、整行 `style` 的单行；超宽时用 `…` 收尾
/// （[`ellipsize`]：截断要明说，绝不悄悄裁掉）。
fn hooks_line(text: &str, style: Style, width: u16) -> Line<'static> {
    Line::from(vec![
        Span::raw(MODEL_INDENT),
        Span::styled(ellipsize(text, inset_room(width)), style),
    ])
}

/// 缩进的暗色单行。
fn dim_line(text: &str, width: u16) -> Line<'static> {
    hooks_line(text, Style::new().fg(model_meta_color()), width)
}

/// 某一级的标题——`Hooks`、`PreToolUse - Matchers`、`Hook details`——沿用各页
/// 共用的标题装扮（[`page_title_line`](super::header::page_title_line)）。
fn title_line(text: &str, width: u16) -> Line<'static> {
    super::header::page_title_line(text, width)
}

/// 把 `text` 按词折成缩进行：说明性文字不在宽度处被裁，页面高度由内容决定，
/// 续行不额外收费（`docs/ui/view-flow.md`）。
fn wrapped(text: &str, style: Style, width: u16) -> Vec<Line<'static>> {
    let room = inset_room(width) as u16;
    let mut lines = Vec::new();
    for part in text.split('\n') {
        for row in wrap_text(part, room) {
            lines.push(Line::from(vec![
                Span::raw(MODEL_INDENT),
                Span::styled(row, style),
            ]));
        }
    }
    lines
}

/// 把 `text` 按词折成缩进的暗色行——信息横幅、事件说明的多行、详情页的收尾
/// 说明。
fn dim_wrapped(text: &str, width: u16) -> Vec<Line<'static>> {
    wrapped(text, Style::new().fg(model_meta_color()), width)
}

/// 列表某一级的一行：标签片段（样式由调用方决定），以及贴着对齐列右侧的暗色
/// 说明。
struct MenuRow {
    label: Vec<Span<'static>>,
    label_cols: usize,
    desc: String,
}

impl MenuRow {
    /// 一条单标签行。
    fn plain(label: Span<'static>, label_cols: usize, desc: String) -> Self {
        Self {
            label: vec![label],
            label_cols,
            desc,
        }
    }
}

/// 三个列表级共用的带编号窗口：以选中行居中的 [`HOOKS_MENU_MAX_ROWS`] 窗口、
/// 选中行上的 `❯`、窗口首尾行上的 `↑`/`↓` 溢出标记、按最宽编号补齐的绝对
/// `{n}.` 编号，以及越过最宽可见标签后的对齐说明列。
fn list_lines(rows: &[MenuRow], selected: usize, width: u16) -> Vec<Line<'static>> {
    let Some(last) = rows.len().checked_sub(1) else {
        return Vec::new();
    };
    let selected = selected.min(last);
    let offset = centered_window(rows.len(), selected, HOOKS_MENU_MAX_ROWS);
    let end = (offset + HOOKS_MENU_MAX_ROWS).min(rows.len());
    let visible = &rows[offset..end];
    // `{n}.` 在最宽编号的列里左对齐，后随一个空格——单位数与 `10.` 并排时
    // 读作 `1.  `，与参考实现同宽。
    let num_width = format!("{}.", rows.len()).len();
    let fixed = cols(MODEL_INDENT) + cols(HOOKS_MARKER) + num_width + 1;
    // 标签列宽：最宽的可见标签，但留得下最宽说明在行尾的座位。
    let desc_width = visible.iter().map(|row| cols(&row.desc)).max().unwrap_or(0);
    let label_room = (width as usize)
        .saturating_sub(fixed + HOOKS_DESC_GAP + desc_width)
        .max(1);
    let label_col = visible
        .iter()
        .map(|row| row.label_cols)
        .max()
        .unwrap_or(0)
        .min(label_room);

    let mut lines = Vec::with_capacity(visible.len());
    for (i, row) in visible.iter().enumerate() {
        let index = offset + i;
        let (marker, marker_style) =
            row_marker(i, index, visible.len(), offset, rows.len(), selected);
        let spans = vec![
            Span::raw(MODEL_INDENT),
            Span::styled(marker.to_string(), marker_style),
            Span::styled(
                format!("{:<num_width$} ", format!("{}.", index + 1)),
                number_style(index, selected),
            ),
        ];
        let mut spans = spans;
        spans.extend(label_run(row, label_col));
        // 说明只占行上真正剩下的地方——整段原样塞进去会在缓冲区边上被静默
        // 裁掉，宽度在预留座位之前用完时连标记都没有。
        let desc_room = (width as usize)
            .saturating_sub(fixed + label_col + HOOKS_DESC_GAP)
            .max(1);
        spans.push(Span::styled(
            ellipsize(&row.desc, desc_room),
            Style::new().fg(model_meta_color()),
        ));
        lines.push(Line::from(spans));
    }
    lines
}

/// 窗口内第 `i` 行的标记与颜色：选中 `❯`，首行上溢 `↑`，末行下溢 `↓`，否则
/// 两个空格。
fn row_marker(
    i: usize,
    index: usize,
    visible_len: usize,
    offset: usize,
    total: usize,
    selected: usize,
) -> (&'static str, Style) {
    if index == selected {
        return (HOOKS_MARKER, Style::new().fg(model_selected_color()));
    }
    if i == 0 && offset > 0 {
        return (HOOKS_UP_MARKER, Style::new().fg(model_meta_color()));
    }
    if i == visible_len - 1 && offset + HOOKS_MENU_MAX_ROWS < total {
        return (HOOKS_DOWN_MARKER, Style::new().fg(model_meta_color()));
    }
    ("  ", Style::default())
}

/// 编号的颜色：选中行用高亮，其余用暗色。
fn number_style(index: usize, selected: usize) -> Style {
    if index == selected {
        Style::new().fg(model_selected_color())
    } else {
        Style::new().fg(model_meta_color())
    }
}

/// 一行的标签片段：整体按 `label_col` 省略，保证说明列始终留在行尾；标签不足
/// 一列时补空格到说明列前。
fn label_run(row: &MenuRow, label_col: usize) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    let mut used = 0;
    for span in &row.label {
        let room = label_col.saturating_sub(used);
        if room == 0 {
            break;
        }
        let text = ellipsize(&span.content, room);
        used += cols(&text);
        spans.push(Span::styled(text, span.style));
    }
    spans.push(Span::raw(
        " ".repeat(label_col.saturating_sub(used) + HOOKS_DESC_GAP),
    ));
    spans
}

/// 标签片段在静止或选中时的装扮。
fn label_span(text: String, selected: bool) -> Span<'static> {
    if selected {
        Span::styled(
            text,
            Style::new()
                .fg(model_selected_color())
                .add_modifier(Modifier::BOLD),
        )
    } else {
        Span::styled(text, Style::new().fg(model_id_color()))
    }
}

/// `{n} hook(s)`：匹配行下的说明，以及计数行的名词。
fn hook_noun(n: usize) -> String {
    hooks_hook_noun(n)
}

/// 第一级：`Hooks` 标题、配置计数、未信任与已禁用的提示、信息横幅，以及事件
/// 行。
fn events_lines(menu: &HooksMenu, selected: usize, width: u16) -> Vec<Line<'static>> {
    let mut lines = vec![
        model_rule(width),
        title_line(HOOKS_TITLE, width),
        dim_line(&hooks_configured(&hook_noun(menu.overview.total())), width),
        Line::default(),
    ];
    let untrusted = menu.overview.untrusted();
    if untrusted > 0 {
        lines.extend(untrusted_note(untrusted, width));
        lines.push(Line::default());
    }
    if !menu.enabled && menu.overview.total() > 0 {
        // 折行而非裁剪：提示的尾巴（“在 /settings 里启用”）才是可操作的那
        // 一半，窄终端以前会把它静默切掉。
        lines.extend(wrapped(
            HOOKS_DISABLED_NOTE,
            Style::new().fg(error_color()),
            width,
        ));
        lines.push(Line::default());
    }
    lines.extend(dim_wrapped(HOOKS_INFO, width));
    lines.push(Line::default());
    let rows = event_rows(menu, selected);
    lines.extend(list_lines(&rows, selected, width));
    lines.push(Line::default());
    lines.push(dim_line(HOOKS_HINT, width));
    lines.push(model_rule(width));
    lines
}

/// 琥珀色的未信任提示：这些 hooks 已配置却不会运行，用户读其他内容之前就该
/// 知道（`docs/state/config-review.md`）。
fn untrusted_note(untrusted: usize, width: u16) -> Vec<Line<'static>> {
    let (is, does, which) = if untrusted == 1 {
        ("is", "does", "it")
    } else {
        ("are", "do", "one")
    };
    wrapped(
        &hooks_untrusted_note(is, does, which, &hook_noun(untrusted)),
        Style::new().fg(ask_warning_color()),
        width,
    )
}

/// 第一级的事件行：事件名，后随非零的配置计数。
fn event_rows(menu: &HooksMenu, selected: usize) -> Vec<MenuRow> {
    let mut rows = Vec::new();
    for (i, event) in menu.overview.events.iter().enumerate() {
        let name = event.event.name().to_string();
        let mut label_cols = cols(&name);
        let mut label = vec![label_span(name, i == selected)];
        if let Some(count) = (event.count() > 0).then(|| format!(" ({})", event.count())) {
            label_cols += cols(&count);
            // 计数在静止时保持强调色（参考实现把它当作 “suggestion”）；选中
            // 时整段标签都是强调色。
            label.push(Span::styled(count, Style::new().fg(model_selected_color())));
        }
        rows.push(MenuRow {
            label,
            label_cols,
            desc: event_summary(event.event).to_string(),
        });
    }
    rows
}

/// 暗色空状态行——事件下什么都没配置。操作提示是指令，所以折行而不是丢掉
/// 尾巴。
fn empty_state_lines(width: u16) -> Vec<Line<'static>> {
    let mut lines = vec![dim_line(HOOKS_EMPTY, width), Line::default()];
    lines.extend(dim_wrapped(HOOKS_EMPTY_HINT, width));
    lines
}

/// 第二、三级共用的外框：标题、事件说明，然后是行（或空状态）与按键提示。
fn described_level_lines(
    title: &str,
    description: &str,
    rows: &[MenuRow],
    selected: usize,
    width: u16,
) -> Vec<Line<'static>> {
    let mut lines = vec![model_rule(width), title_line(title, width)];
    lines.extend(dim_wrapped(description, width));
    lines.push(Line::default());
    let hint = if rows.is_empty() {
        lines.extend(empty_state_lines(width));
        HOOKS_DETAIL_HINT
    } else {
        lines.extend(list_lines(rows, selected, width));
        HOOKS_HINT
    };
    lines.push(Line::default());
    lines.push(dim_line(hint, width));
    lines.push(model_rule(width));
    lines
}

/// 匹配行的名字；没有匹配器时取 `MATCHER_ALL_LABEL`。
fn matcher_label(event: &EventOverview, matcher: Option<usize>) -> &str {
    matcher
        .and_then(|i| event.matchers.get(i))
        .map_or(zeroth_model::hooks::MATCHER_ALL_LABEL, |m| m.label())
}

/// 第二级：某个事件的匹配行——`[User] {matcher}`，下挂 `{n} hook(s)`。
fn matchers_lines(event: &EventOverview, selected: usize, width: u16) -> Vec<Line<'static>> {
    let mut rows = Vec::new();
    for (i, matcher) in event.matchers.iter().enumerate() {
        let text = format!("[{HOOKS_SOURCE_INLINE}] {}", matcher.label());
        let label_cols = cols(&text);
        rows.push(MenuRow::plain(
            label_span(text, i == selected),
            label_cols,
            hook_noun(matcher.hooks.len()),
        ));
    }
    described_level_lines(
        &hooks_matchers_title(event.event.name()),
        event_description(event.event),
        &rows,
        selected,
        width,
    )
}

/// 第三级：某个匹配行（无匹配器的事件则为整个事件）下的处理器——
/// `[{type}] {command}`，下挂来源表头。
fn hook_list_lines(
    event: &EventOverview,
    matcher: Option<usize>,
    selected: usize,
    width: u16,
) -> Vec<Line<'static>> {
    let title = match matcher {
        Some(_) => format!(
            "{} - Matcher: {}",
            event.event.name(),
            matcher_label(event, matcher)
        ),
        // 无匹配器的事件直接从它那一行下来——没有匹配器可命名（参考实现就这
        // 样用光秃秃的标题）。
        None => event.event.name().to_string(),
    };
    let mut rows = Vec::new();
    for (i, hook) in event.hooks_at(matcher).iter().enumerate() {
        let text = format!("[{}] {}", hook.kind, hook.display());
        let mut label_cols = cols(&text);
        let mut label = vec![label_span(text, i == selected)];
        if hook.trust_key.is_some() && !hook.trusted {
            let badge = format!(" {HOOKS_UNTRUSTED_BADGE}");
            label_cols += cols(&badge);
            label.push(Span::styled(badge, Style::new().fg(ask_warning_color())));
        }
        rows.push(MenuRow {
            label,
            label_cols,
            desc: HOOKS_SOURCE_HEADER.to_string(),
        });
    }
    described_level_lines(
        &title,
        event_description(event.event),
        &rows,
        selected,
        width,
    )
}

/// 详情页的一行 `{label:<10}{value}` 字段——值按设计保持一行（字段块而非散文），
/// 所以放不下的值（用户的匹配正则、来源路径）用 `…` 标记截断。
fn field_line(label: &str, value: &str, value_style: Style, width: u16) -> Line<'static> {
    let room = (width as usize)
        .saturating_sub(cols(MODEL_INDENT) + HOOKS_FIELD_COL)
        .max(1);
    Line::from(vec![
        Span::raw(MODEL_INDENT),
        Span::styled(
            format!("{label:<HOOKS_FIELD_COL$}"),
            Style::new().fg(model_meta_color()),
        ),
        Span::styled(ellipsize(value, room), value_style),
    ])
}

/// 详情页的字段块：事件、可生效的匹配器、类型、来源，以及可运行 hook 的
/// `Trust:` 行。
fn detail_fields(
    menu: &HooksMenu,
    event: &EventOverview,
    matcher: Option<usize>,
    hook: &zeroth_model::hooks::HookOverview,
    value: Style,
    width: u16,
) -> Vec<Line<'static>> {
    let mut lines = vec![field_line(
        hooks_event_field(),
        event.event.name(),
        value,
        width,
    )];
    // 引擎会忽略的匹配器不摆出“它在过滤”的样子——无匹配器的事件跳过这一行
    // （参考实现的 eventSupportsMatcher）。
    if event_has_matchers(event.event) {
        lines.push(field_line(
            hooks_matcher_field(),
            matcher_label(event, matcher),
            value,
            width,
        ));
    }
    lines.push(field_line(hooks_type_field(), &hook.kind, value, width));
    let source = menu.source.as_ref().map_or_else(
        || HOOKS_SOURCE_LABEL.to_string(),
        |path| format!("{HOOKS_SOURCE_LABEL} ({path})"),
    );
    lines.push(field_line(
        hooks_source_field(),
        &source,
        Style::new().fg(model_meta_color()),
        width,
    ));
    // 对能运行的 hook 来说，这里是它相对用户的处境
    // （`docs/state/config-review.md`）——在此页按 Enter 切换。
    if hook.trust_key.is_some() {
        let (text, color) = if hook.trusted {
            (HOOKS_TRUSTED_VALUE, tool_ok_color())
        } else {
            (HOOKS_UNTRUSTED_VALUE, ask_warning_color())
        };
        lines.push(field_line(
            hooks_trust_field(),
            text,
            Style::new().fg(color),
            width,
        ));
    }
    lines
}

/// `Command:` 标签下带圆角的框：暗色边框、一列内衬，真实命令在框内按词折行
/// （`wrap_output`——空格保留，什么都不裁）。
fn command_box(content: &str, value: Style, width: u16) -> Vec<Line<'static>> {
    let box_width = (width as usize)
        .saturating_sub(2 * cols(MODEL_INDENT))
        .max(4);
    let inner = box_width - 4;
    let border = Style::new().fg(border_color());
    let horizontal = "─".repeat(box_width - 2);
    let mut lines = vec![Line::from(vec![
        Span::raw(MODEL_INDENT),
        Span::styled(format!("╭{horizontal}╮"), border),
    ])];
    for row in wrap_output(content, inner as u16) {
        let pad = inner.saturating_sub(cols(&row));
        lines.push(Line::from(vec![
            Span::raw(MODEL_INDENT),
            Span::styled("│ ".to_string(), border),
            Span::styled(row, value),
            Span::raw(" ".repeat(pad)),
            Span::styled(" │".to_string(), border),
        ]));
    }
    lines.push(Line::from(vec![
        Span::raw(MODEL_INDENT),
        Span::styled(format!("╰{horizontal}╯"), border),
    ]));
    lines
}

/// 详情页的收尾：状态消息、修改说明、回车提示与关闭横线。
fn detail_footer(hook: &zeroth_model::hooks::HookOverview, width: u16) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    if let Some(message) = &hook.status_message {
        lines.push(Line::default());
        // 用户写的文本，在已经会折行命令与收尾说明的页面上——同样折行。
        lines.extend(dim_wrapped(&hooks_status_message(message), width));
    }
    lines.push(Line::default());
    lines.extend(dim_wrapped(HOOKS_MODIFY_NOTE, width));
    let hint = match (&hook.trust_key, hook.trusted) {
        (Some(_), false) => HOOKS_TRUST_HINT,
        (Some(_), true) => HOOKS_DISTRUST_HINT,
        (None, _) => HOOKS_DETAIL_HINT,
    };
    lines.push(Line::default());
    lines.push(dim_line(hint, width));
    lines.push(model_rule(width));
    lines
}

/// 第四级：单个处理器的详情——字段块、`Command:` 标签与装真实命令的圆角框、
/// 可选的状态消息，以及收尾指引。
fn detail_lines(
    menu: &HooksMenu,
    event: &EventOverview,
    matcher: Option<usize>,
    hook: usize,
    width: u16,
) -> Vec<Line<'static>> {
    let Some(spec) = event.hooks_at(matcher).into_iter().nth(hook) else {
        // 防御性处理——状态机只会构造有效的下标。
        return vec![model_rule(width), model_rule(width)];
    };
    let spec = spec.clone();
    let value = Style::new().fg(ai_color());
    let mut lines = vec![
        model_rule(width),
        title_line(HOOKS_DETAIL_TITLE, width),
        Line::default(),
    ];
    lines.extend(detail_fields(menu, event, matcher, &spec, value, width));
    lines.push(Line::default());
    lines.push(dim_line(hooks_command_field(), width));
    let content = if spec.content.is_empty() {
        zeroth_model::hooks::HOOK_NO_CONTENT_LABEL.to_string()
    } else {
        spec.content.clone()
    };
    lines.extend(command_box(&content, value, width));
    lines.extend(detail_footer(&spec, width));
    lines
}

/// 菜单当前级别的完整带框正文——菜单关闭时为空。[`render_hooks_menu`] 画的
/// 与 [`hooks_menu_height`] 数的是同一份。
#[must_use]
pub fn hooks_view_lines(app: &App, width: u16) -> Vec<Line<'static>> {
    let Some(menu) = &app.menus.hooks_menu else {
        return Vec::new();
    };
    let event_at = |i: usize| menu.overview.events.get(i);
    match menu.level {
        HooksLevel::Events { selected } => events_lines(menu, selected, width),
        HooksLevel::Matchers { event, selected } => event_at(event)
            .map(|e| matchers_lines(e, selected, width))
            .unwrap_or_default(),
        HooksLevel::Hooks {
            event,
            matcher,
            selected,
        } => event_at(event)
            .map(|e| hook_list_lines(e, matcher, selected, width))
            .unwrap_or_default(),
        HooksLevel::Detail {
            event,
            matcher,
            hook,
        } => event_at(event)
            .map(|e| detail_lines(menu, e, matcher, hook, width))
            .unwrap_or_default(),
    }
}

/// `/hooks` 菜单打开时的内联实时区高度；未打开为 `None`（调用方回退到
/// `live_height`）。与 `/model` 选择器一样，菜单**取代**输入区——且只取代输入
/// 区：流式条带仍保留在它上方（`layout::strip_above_rows`），所以回合中打开
/// `/hooks` 永远不会遮住正在跑的回合。正文的行数按终端**真实宽度**算
/// （说明会折行、命令框会变高），总和再夹到终端高度——↓ 管理带的规则。由
/// `tui::view` 的 `live_region_height`、`render_live` 与 `cursor_position`
/// 共用。
#[must_use]
pub fn hooks_menu_height(app: &App, width: u16, term_height: u16) -> Option<u16> {
    app.menus.hooks_menu.as_ref()?;
    let body = hooks_view_lines(app, width).len();
    let body = match u16::try_from(body) {
        Ok(rows) => rows,
        Err(_) => u16::MAX,
    };
    Some(super::layout::view_height(app, width, body, term_height))
}

/// 把**内联**的 `/hooks` 菜单画进实时区，取代输入区——底部锚定，比区域高的
/// 详情页因此仍把提示与关闭横线留在屏上，被跳过的顶部流进回滚缓冲
/// （`docs/ui/view-flow.md`）。纯函数——`render_live` 负责落笔。见
/// `docs/tools/hooks-menu.md`。
pub fn render_hooks_menu(area: Rect, buf: &mut Buffer, app: &App) {
    super::view_flow::render_framed_tail(area, buf, hooks_view_lines(app, area.width));
}
