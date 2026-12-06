//! Ctrl+D 上下文调试面板：展示每轮真正发往后端的原始 LLM 上下文窗口。
//! 架构说明见 `docs/architecture/context.md`。

use std::collections::HashMap;

use super::assistant::expand_code_tabs;
use super::file_cell::gutter_row_spans;
use super::theme::*;
use super::transcript::{labeled_separator, overlay_header};
use super::wrap::{clamp_spans, cols, spans_cols, wrap_output, wrap_output_hanging, wrap_verbatim};
use super::*;
use zeroth_model::context::{ContextRole, ContextToolCall};
use zeroth_model::context_usage::CountMemo;
use zeroth_state::reminder::{REMINDER_CLOSE, REMINDER_OPEN};

/// Ctrl+D 页面构建好的一页内容：可能是 [`context_body`] 的原始上下文窗口，
/// 也可能是 [`classifier_body`](super::classifier_body) 的任务上下文。
/// 一页由三部分组成——逐行正文、每个条目开头所在的行号、以及底部横线左侧的摘要。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DebugBody {
    /// 整页正文，自上而下。
    pub lines: Vec<Line<'static>>,
    /// 各条目的角色标签所在行，按条目顺序记录。`←/→` 依据它跳转
    /// （`App::set_debug_headers`），窗口若从条目中间打开，也据此取回要钉住的标题。
    pub headers: Vec<usize>,
    /// 有底部横线时，其左侧的摘要，例如 `5 messages · ≈1.2k tokens`。
    pub summary: Option<String>,
}

/// 角色标签的文字。
const fn role_label(role: ContextRole) -> &'static str {
    match role {
        ContextRole::Tool => CONTEXT_ROLE_TOOL,
        ContextRole::Assistant => CONTEXT_ROLE_ASSISTANT,
        ContextRole::User => CONTEXT_ROLE_USER,
        ContextRole::System => CONTEXT_ROLE_SYSTEM,
    }
}

/// 角色标签的底色（即 `context_*_color` 系列角色色）。
fn role_color(role: ContextRole) -> Color {
    match role {
        ContextRole::System => context_system_color(),
        ContextRole::Tool => context_tool_color(),
        ContextRole::Assistant => context_assistant_color(),
        ContextRole::User => context_user_color(),
    }
}

/// 拼出一个条目的标题行：先是**角色标签**——标签文字大写，垫在角色色底上，
/// 字用强调色并加粗，是浏览大段原文时眼睛要抓的那一块；随后紧跟
/// `facts`，以暗色并排。整行在 `width` 处用 `…` 截断而不换行，
/// 因此标题永远只有一行（钉住的标题就是它的一份拷贝）。
pub(super) fn entry_header(role: ContextRole, facts: &[String], width: u16) -> Line<'static> {
    let chip = format!("{CONTEXT_CHIP_PAD}{}{CONTEXT_CHIP_PAD}", role_label(role));
    let chip_style = Style::new()
        .fg(context_chip_fg())
        .bg(role_color(role))
        .add_modifier(Modifier::BOLD);
    let mut spans = Vec::with_capacity(2);
    spans.push(Span::styled(chip, chip_style));
    if !facts.is_empty() {
        let tail = format!(
            "{CONTEXT_HEADER_GAP}{}",
            facts.join(CONTEXT_DETAIL_SEPARATOR)
        );
        spans.push(Span::styled(tail, Style::new().fg(tool_dim_color())));
    }
    clamp_spans(spans, usize::from(width))
}

/// `width` 是否宽到能在正文左侧留出 [`TOOL_RESULT_PREFIX`] 那条槽。
fn gutter_fits(width: u16) -> bool {
    usize::from(width) >= cols(TOOL_RESULT_PREFIX) + CONTEXT_BODY_MIN_COLS
}

/// 条目正文的换行宽度：放得下槽就扣掉槽的列数，终归太窄则用整行宽度。
pub(super) fn body_width(width: u16) -> u16 {
    if !gutter_fits(width) {
        return width;
    }
    width - cols(TOOL_RESULT_PREFIX) as u16
}

/// 把单个条目追加进 `body`：先放标题行并登记到 [`DebugBody::headers`]，
/// 再把 `rows` 挂在工具单元格的 `⎿` 槽上——首行画拐角，其余与其对齐；
/// 没有正文时给一行 [`CONTEXT_EMPTY_BODY`]，最后补一个空行作间隔。
pub(super) fn push_entry(
    body: &mut DebugBody,
    role: ContextRole,
    facts: &[String],
    rows: Vec<Vec<Span<'static>>>,
    width: u16,
) {
    body.headers.push(body.lines.len());
    body.lines.push(entry_header(role, facts, width));
    let rows = if rows.is_empty() {
        vec![placeholder_row()]
    } else {
        rows
    };
    let gutter = gutter_fits(width);
    for (index, spans) in rows.into_iter().enumerate() {
        body.lines.push(if gutter {
            gutter_row_spans(index, spans)
        } else {
            Line::from(spans)
        });
    }
    body.lines.push(Line::default());
}

/// 空条目的那一行暗色占位。
fn placeholder_row() -> Vec<Span<'static>> {
    vec![Span::styled(
        CONTEXT_EMPTY_BODY,
        Style::new().fg(tool_dim_color()),
    )]
}

/// `line` 是否恰为 `<system-reminder>` 块的边界标记之一。
fn is_reminder_marker(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed == REMINDER_OPEN || trimmed == REMINDER_CLOSE
}

/// 一段文本按 `width` 切出的正文行：按**词**换行且保留原有空格
/// （[`wrap_output`]；从前按字符硬断，长消息读起来像谜题），
/// 制表符展开（否则会占零列，见 `tool_output_lines`），末尾空行丢弃
/// （模型在工具调用前的 `…\n\n` 会在正文和调用之间堆出空行，
/// 线上本就看不见，所以不丢内容），`<system-reminder>` 的边界标记调暗，
/// 让整块与它包裹的内容分开。绝不走 Markdown 渲染器——这里要看的就是
/// 未格式化的线上原文。文本为空则没有任何行。
pub(super) fn text_rows(text: &str, width: u16) -> Vec<Vec<Span<'static>>> {
    let text = text.trim_end();
    if text.is_empty() {
        return Vec::new();
    }
    let ink = Style::new().fg(context_text_color());
    let dim = Style::new().fg(tool_dim_color());
    let mut rows = Vec::new();
    for line in expand_code_tabs(text).split('\n') {
        let style = if is_reminder_marker(line) { dim } else { ink };
        rows.extend(
            wrap_output(line, width)
                .into_iter()
                .map(|row| vec![Span::styled(row, style)]),
        );
    }
    rows
}

/// 暗色的说明行：把 `text` 按词在 `width` 处换行——占位、折叠计数、
/// 提示这类句子，按字符硬断会很难读。
pub(super) fn dim_rows(text: &str, width: u16) -> Vec<Vec<Span<'static>>> {
    let dim = Style::new().fg(tool_dim_color());
    wrap_output(text, width)
        .into_iter()
        .map(|row| vec![Span::styled(row, dim)])
        .collect()
}

/// 附件的暗色行：`image: {path}`，像上面的正文一样**逐字**折行而不是按词——
/// 路径里没有值得断开的空格，长临时路径也绝不能被裁到屏幕外。
fn image_rows(path: &std::path::Path, width: u16) -> Vec<Vec<Span<'static>>> {
    let dim = Style::new().fg(tool_dim_color());
    let text = format!("{CONTEXT_IMAGE_LABEL}{}", path.display());
    wrap_verbatim(&text, width)
        .into_iter()
        .map(|row| vec![Span::styled(row, dim)])
        .collect()
}

/// 原生工具调用的行：`→ name(arguments)` 的原始线上形式。箭头与名字用工具色
/// 加粗，参数用正文色，末尾再以暗色补上调用 id（[`with_call_id`]）。
/// 参数与上面的正文一样按词换行——它们经常是命令或文件内容——并且
/// **悬挂**在 `→ name` 引导串下（[`wrap_output_hanging`]，同工具标题的规则：
/// 首词在引导串那一行放不下、但整行放得下时另起一行，引导串独占）。
/// 终端窄到连引导串都放不下时，整个调用改为逐字折行。
fn call_rows(call: &ContextToolCall, width: u16) -> Vec<Vec<Span<'static>>> {
    with_call_id(request_rows(call, width), &call.id, width)
}

/// 在 `rows` 末尾补上调用 id（暗色）。同一 id 也出现在它对应的 `TOOL` 条目上，
/// 并行批次的结果与调用便能肉眼配对：两处放得下时贴在最后一行右侧，
/// 否则单独占一行或多行。
fn with_call_id(
    mut rows: Vec<Vec<Span<'static>>>,
    id: &str,
    width: u16,
) -> Vec<Vec<Span<'static>>> {
    if id.is_empty() {
        return rows;
    }
    let dim = Style::new().fg(tool_dim_color());
    let suffix = format!("{CONTEXT_CALL_ID_GAP}{id}");
    let fits = |row: &Vec<Span<'static>>| {
        width == 0 || spans_cols(row) + cols(&suffix) <= usize::from(width)
    };
    let appended = match rows.last_mut() {
        Some(last) if fits(last) => {
            last.push(Span::styled(suffix, dim));
            true
        }
        _ => false,
    };
    if !appended {
        rows.extend(dim_rows(id, width));
    }
    rows
}

/// `→ name(arguments)` 调用本体在补 id 之前的行。
fn request_rows(call: &ContextToolCall, width: u16) -> Vec<Vec<Span<'static>>> {
    let head = format!("{CONTEXT_TOOL_CALL_PREFIX}{}", call.name);
    let name_style = Style::new()
        .fg(context_tool_color())
        .add_modifier(Modifier::BOLD);
    let arg_style = Style::new().fg(context_text_color());
    let tail = format!("({})", call.arguments);
    let lead = cols(&head);
    if width == 0 || lead < usize::from(width) {
        let first = width.saturating_sub(lead as u16);
        return wrap_output_hanging(&tail, first, width)
            .into_iter()
            .enumerate()
            .map(|(index, row)| {
                let mut spans = Vec::with_capacity(2);
                if index == 0 {
                    spans.push(Span::styled(head.clone(), name_style));
                }
                if !row.is_empty() {
                    spans.push(Span::styled(row, arg_style));
                }
                spans
            })
            .collect();
    }
    // 引导串独占了整行宽，调用只能逐字折。逐字行就是原句的下一段切片，
    // 而 head 完整落在第一行里，因此它在某行内的结束位置可以直接算出。
    let whole = format!("{head}{tail}");
    let mut start = 0;
    let mut rows = Vec::new();
    for row in wrap_verbatim(&whole, width) {
        let split = head.len().saturating_sub(start).min(row.len());
        start += row.len();
        let mut spans = Vec::new();
        if split > 0 {
            spans.push(Span::styled(row[..split].to_string(), name_style));
        }
        if split < row.len() {
            spans.push(Span::styled(row[split..].to_string(), arg_style));
        }
        rows.push(spans);
    }
    rows
}

/// 把 token 估计写成标题事实：`≈1.2k tokens`，数值出自身的估算，
/// 标注方式与 `/context` 页一致。
fn token_estimate(tokens: usize) -> String {
    format!(
        "{CONTEXT_USAGE_ESTIMATE_MARK}{} {}",
        format_token_count(tokens),
        context_token_unit(tokens)
    )
}

/// Ctrl+D 的正文——原始上下文窗口，最早的在前：先是系统提示（后端有发才画），
/// 然后是 [`zeroth_context::context_messages`] 从历史里推导出的每一条消息。
/// 这里读到的就是 `zeroth_providers::backend::build_messages` 发出去的内容
/// （附件只显示路径，不显示编码后的字节）。
///
/// 每个条目先画角色标签，其后是打开原始窗口时想查的事实——它在请求中的序号、
/// 工具结果对应的工具、规模估计、调用数与图片数——再往下是把正文挂在 `⎿` 槽上，
/// 原生工具调用画成 `→ name(arguments)`，附件路径以暗色附在下面。
/// 底部横线的摘要给出消息条数与总估计。尚无内容时显示一行暗色占位。
/// 架构说明见 `docs/architecture/context.md`。
#[must_use]
pub fn context_body(app: &App, width: u16) -> DebugBody {
    let calibration = app.context_calibration();
    let mut count = |text: &str| calibration.correct_count(zeroth_model::types::count_tokens(text));
    build_context_body(app, width, &mut count)
}

/// 只要 [`context_body`] 的正文行。
#[must_use]
pub fn context_lines(app: &App, width: u16) -> Vec<Line<'static>> {
    context_body(app, width).lines
}

/// [`context_body`] 的实现，`count` 负责给出每段文本的 token 数——
/// 缓存版本传入自己的记忆表（[`ContextCache`]）。
fn build_context_body(app: &App, width: u16, count: &mut dyn FnMut(&str) -> usize) -> DebugBody {
    // 浏览 agent 会话时，调试的是*被浏览 agent* 的上下文：它自己的记录用同一套
    // 映射推导，系统提示换成子代理真正收到的那份——它类型的定义，没有则用主提示，
    // 再加一段子代理说明（`App::agent_system_prompt`，来自
    // `ReplySource::agent_system_prompt`）——而且不带 AGENTS.md 段（子代理没有）。
    // 见 `docs/agents/agent-tool.md`。
    // 被浏览子代理的窗口也没有 AGENTS.md 段（其说明就在上方系统提示里），
    // 但开头会有一段自己的 `<system-reminder>`：它全新上下文所含的技能清单，
    // 排在任务之前，也就是 agent 阅读它们的顺序（`docs/agents/subagents.md`）——
    // 整段照搬，保持启动时的包裹形式；主窗口则用 `App` 持有的两段拼出
    // （`context::context_messages_full`）。子代理不能启动 agent，所以其中没有 agent 类型。
    let (messages, system_prompt) = match app.viewed_agent() {
        Some(run) => (
            zeroth_context::context_messages_behind(
                app.agent_system_reminder.as_deref(),
                &run.history,
            ),
            app.agent_system_prompt.as_ref(),
        ),
        None => (
            zeroth_context::context_messages_full(
                app.user_instructions.as_deref(),
                app.memory.as_deref(),
                app.listings.as_deref(),
                &app.conversation.history,
            ),
            app.system_prompt.as_ref(),
        ),
    };
    // 空文本不计 token，记忆表也就不必被问起。
    let mut tokens_of = |text: &str| if text.is_empty() { 0 } else { count(text) };
    let text_width = body_width(width);
    let mut body = DebugBody::default();
    let mut total = 0;
    let mut index = 0;
    // 工具结果靠 id 指向它回应的调用；调用在它前面的 assistant 条目里。
    let mut call_names: HashMap<&str, &str> = HashMap::new();
    if let Some(prompt) = system_prompt {
        index += 1;
        let tokens = tokens_of(prompt);
        total += tokens;
        let mut facts = vec![entry_position(index)];
        if tokens > 0 {
            facts.push(token_estimate(tokens));
        }
        push_entry(
            &mut body,
            ContextRole::System,
            &facts,
            text_rows(prompt, text_width),
            width,
        );
    }
    for message in &messages {
        index += 1;
        // 与底部仪表同一套单条消息算法——正文、每张图片的固定费用、
        // 每个调用的名字与参数——条目相加才等于仪表读数。
        let tokens = zeroth_app::app::message_tokens(message, &mut tokens_of);
        let mut rows = text_rows(&message.text, text_width);
        for call in &message.tool_calls {
            call_names.insert(call.id.as_str(), call.name.as_str());
            rows.extend(call_rows(call, text_width));
        }
        for path in &message.images {
            rows.extend(image_rows(path, text_width));
        }
        total += tokens;
        let facts = message_facts(message, index, tokens, &call_names);
        push_entry(&mut body, message.role, &facts, rows, width);
    }
    if index == 0 {
        body.lines = dim_rows(CONTEXT_VIEW_EMPTY, width)
            .into_iter()
            .map(Line::from)
            .collect();
        return body;
    }
    let estimate = token_estimate(total);
    body.summary = Some(format!(
        "{}{CONTEXT_DETAIL_SEPARATOR}{estimate}",
        context_messages(index)
    ));
    body
}

/// 条目在请求中的序号事实。
fn entry_position(index: usize) -> String {
    format!("{CONTEXT_INDEX_MARK}{index}")
}

/// 一条消息的标题事实：序号，工具结果回应的工具与 id，规模估计，
/// 调用数，图片数——有哪个写哪个。
fn message_facts(
    message: &zeroth_model::context::ContextMessage,
    index: usize,
    tokens: usize,
    call_names: &HashMap<&str, &str>,
) -> Vec<String> {
    let mut facts = vec![entry_position(index)];
    if let Some(id) = message.tool_call_id.as_deref() {
        // 先写它回应的工具，再写调用行末尾那个 id。
        if let Some(tool) = call_names.get(id) {
            facts.push((*tool).to_string());
        }
        facts.push(id.to_string());
    }
    if tokens > 0 {
        facts.push(token_estimate(tokens));
    }
    if !message.tool_calls.is_empty() {
        facts.push(context_tool_calls(message.tool_calls.len()));
    }
    if !message.images.is_empty() {
        facts.push(context_images(message.images.len()));
    }
    facts
}

/// 缓存 Ctrl+D 窗口的构建结果，使重绘只需 O(视口)。
///
/// 上面的推导与折行是 O(对话长度)，而回合运行期间视图每帧都会重绘
/// （32 ms 的状态重排）——每帧重建曾在大上下文上把事件循环拖死
/// （窗口里塞进一段长技能正文时尤甚），滚动键也得不到响应：这就是
/// 被报告的“Ctrl+D 卡死”。它是 [`TranscriptCache`] 的小兄弟：由事件循环持有，
/// 每次绘制查询一次，只有下面的签名变化才重建——于是滚动或状态跳动都是缓存命中。
/// 不需要增量前缀：窗口只在历史边界变化（条目落地、回退、回合开始时刷新片段），
/// 不会随流式分片变化。标题里的 token 估计走跨重建保留的 [`CountMemo`]，
/// 因此一次重建只对新增条目做分词。见 `docs/architecture/context.md`。
///
/// [`TranscriptCache`]: super::TranscriptCache
#[derive(Default)]
pub struct ContextCache {
    /// 上次构建时的签名。
    sig: Option<ContextSig>,
    /// 缓存的整页内容。
    body: DebugBody,
    /// 各文本的 token 计数，按长度与哈希索引——跨重建、跨关闭保留，
    /// 因为它只是计数而不是文本。
    memo: CountMemo,
    /// 仅测试：发生过多少次重建，让测试能证明未变的对话是命中而非重建。
    #[cfg(test)]
    pub(super) builds: usize,
    /// 仅测试：有多少段文本走过估计器，让测试能证明重建只统计新增部分。
    #[cfg(test)]
    pub(super) counted: usize,
}

/// 决定缓存窗口是否失效的签名。两次 generation 递增之间历史只追加
/// （转录缓存的前提），所以 `(generation, len)` 就锁住了对话部分；
/// 前导片段用长度锁定——很便宜，而且它们只会在回合开始追加历史时
/// 连带变化（直接编辑——`/settings` 开关去掉指令、`/model` 换掉提示——
/// 都会改变长度）。打开 agent 会话视图会把整个窗口切到该 agent 的推导
/// （[`context_body`] 的第一个分支），因此被浏览的 agent 及其记录长度也要入键。
#[derive(PartialEq, Eq)]
struct ContextSig {
    generation: u64,
    history_len: usize,
    width: u16,
    agent: Option<(String, usize)>,
    prompt_len: Option<usize>,
    agent_prompt_len: Option<usize>,
    instructions_len: Option<usize>,
    listings_len: Option<usize>,
    agent_reminder_len: Option<usize>,
    /// 当前主题——角色标签的颜色随它变化（`docs/ui/theme.md`）。
    theme: zeroth_app::app::Theme,
    /// 估计值所用的校正比例——新的用量报告会改变它并重算整个窗口
    /// （`docs/architecture/token-estimate.md`）。
    calibration: u64,
}

impl ContextSig {
    fn of(app: &App, width: u16) -> Self {
        let agent = app
            .overlays
            .agent_view
            .clone()
            .map(|id| (id, app.viewed_agent().map_or(0, |run| run.history.len())));
        Self {
            generation: app.history_generation(),
            history_len: app.conversation.history.len(),
            width,
            agent,
            prompt_len: app.system_prompt.as_ref().map(String::len),
            agent_prompt_len: app.agent_system_prompt.as_ref().map(String::len),
            instructions_len: app.user_instructions.as_ref().map(String::len),
            listings_len: app.listings.as_ref().map(String::len),
            agent_reminder_len: app.agent_system_reminder.as_ref().map(String::len),
            theme: super::palette::active_theme(),
            calibration: app.context_calibration().ratio_permille(),
        }
    }
}

impl ContextCache {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 窗口当前的行数，过期则先重建——绘制时滚动钳制会把它交给
    /// [`tool_view_max_scroll_for`]。
    ///
    /// [`tool_view_max_scroll_for`]: super::tool_view_max_scroll_for
    pub fn line_count(&mut self, app: &App, width: u16) -> usize {
        self.refresh(app, width);
        self.body.lines.len()
    }

    /// 已构建的窗口，仅在签名变化时重建。
    pub fn body(&mut self, app: &App, width: u16) -> &DebugBody {
        self.refresh(app, width);
        &self.body
    }

    fn refresh(&mut self, app: &App, width: u16) {
        let sig = ContextSig::of(app, width);
        if self.sig.as_ref() == Some(&sig) {
            return;
        }
        #[cfg(test)]
        let passes = std::cell::Cell::new(0usize);
        let tokenize = |text: &str| {
            #[cfg(test)]
            passes.set(passes.get() + 1);
            zeroth_model::types::count_tokens(text)
        };
        // 用提供方的 token 计数，且不并入估计值自己的记忆表
        // （docs/architecture/token-estimate.md）。
        let calibration = app.context_calibration();
        let memo = &mut self.memo;
        self.body = build_context_body(app, width, &mut |text| {
            calibration.correct_count(memo.count(text, &tokenize))
        });
        memo.finish_pass();
        self.sig = Some(sig);
        #[cfg(test)]
        {
            self.builds += 1;
            self.counted += passes.get();
        }
    }

    /// 丢弃已渲染的窗口（连内存一起）。缓存的意义是让*视图打开期间*的重绘
    /// 保持 O(视口)——关闭后若继续保留，就相当于一次 Ctrl+D 偷看后，
    /// 整个会话都多背一份完整渲染副本；所以关闭时释放，下次打开重建一次，
    /// 而记忆表里留下的 token 计数只是每个条目几个词。
    pub fn release(&mut self) {
        self.sig = None;
        self.body = DebugBody::default();
    }

    /// 仅测试：缓存此刻持有的渲染行数——[`ContextCache::release`] 承诺把它归零。
    #[cfg(test)]
    #[must_use]
    pub(super) fn retained_rows(&self) -> usize {
        self.body.lines.len()
    }
}

/// 求窗口顶部要**钉住**的标题：窗口从 `scroll` 行开始、高 `rows`，
/// 整页共 `total` 行，各条目从 `headers` 那些行开始。若窗口落在某条目内部，
/// 而它的标题已被滚出上方，就取该条目的标题——这样深入长系统提示或工具结果时，
/// 顶行仍能说明这是谁的文本。以下情况不钉：正落在标题行上（已在顶上）、
/// 条目在钉位下已无正文行（钉子会压在间隔行上，和下一个标题叠在一起）、
/// 窗口太矮腾不出一行（[`CONTEXT_PIN_MIN_ROWS`]）。
fn pinned_header(headers: &[usize], total: usize, scroll: usize, rows: usize) -> Option<usize> {
    if rows < CONTEXT_PIN_MIN_ROWS {
        return None;
    }
    let count = headers.partition_point(|&row| row <= scroll);
    let opening = headers[..count].last().copied()?;
    // 下一个条目之前（或页面末尾）的那一行，是本条目的间隔行。
    let stop = headers.get(count).copied().unwrap_or(total);
    (opening < scroll && scroll + 2 < stop).then_some(opening)
}

/// 标题行的文字：页面的宽字距大写标题，再在 agent 会话视图下追加这是谁的窗口，
/// 写法与名录里的 agent 一致（`explore agent · Fetch the weather`）。
/// 页面上没有别处能说明这一点，而主 agent 与子 agent 的窗口看起来一样。
fn view_title(app: &App, title: &str) -> String {
    let squeeze = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    match app.viewed_agent() {
        Some(run) => format!(
            "{title}{CONTEXT_VIEW_AGENT_SEPARATOR}{}{CONTEXT_VIEW_AGENT_SUFFIX}\
             {CONTEXT_VIEW_AGENT_SEPARATOR}{}",
            squeeze(&run.agent_type),
            squeeze(&run.description),
        ),
        None => title.to_string(),
    }
}

/// 绘制全屏 Ctrl+D 视图——转录翻页器的那套外框，套在当前页面上，
/// 按该页自己的滚动偏移开窗（会钳制），超出末尾用 `~` 填充；
/// 窗口从条目中间打开时把该条目标题钉在顶行（`pinned_header`），
/// 页面摘要则与滚动百分比一起放进底部横线。
///
/// 两个页面都走这里：`body` 是 [`context_body`] 的原始上下文窗口
/// （经循环持有的 [`ContextCache`] 提供），或 [`classifier_body`] 的任务上下文；
/// 页面只决定标题、滚动偏移和 Tab 提示的指向。共用外框正是目的——
/// 两扇看“这一轮到底在发什么”的窗，只差一个按键。函数是纯的，
/// 由 `term.rs` 把它画到覆盖层上。见 `docs/architecture/context.md`
/// 与 `docs/state/permissions.md`。
///
/// [`classifier_body`]: super::classifier_body
pub fn render_context_view(area: Rect, buf: &mut Buffer, app: &App, body: &DebugBody) {
    let classifier = app.pager.debug_page == zeroth_model::types::DebugPage::Classifier;
    let [title_area, body_area, sep_area, hints_area] = Layout::vertical([
        Constraint::Length(TOOL_VIEW_TITLE_ROWS),
        Constraint::Min(0),
        Constraint::Length(1),
        Constraint::Length(TOOL_VIEW_FOOTER_ROWS - 1),
    ])
    .areas(area);

    let page_title = if classifier {
        CLASSIFIER_VIEW_TITLE
    } else {
        CONTEXT_VIEW_TITLE
    };
    Paragraph::new(overlay_header(&view_title(app, page_title), area.width))
        .render(title_area, buf);

    let lines = &body.lines;
    let rows = body_area.height as usize;
    let max = lines.len().saturating_sub(rows);
    let wanted = if classifier {
        app.pager.classifier_scroll
    } else {
        app.pager.debug_scroll
    };
    let scroll = wanted.min(max);
    let mut visible: Vec<Line> = lines.iter().skip(scroll).take(rows).cloned().collect();
    if let (Some(top), Some(at)) = (
        visible.first_mut(),
        pinned_header(&body.headers, lines.len(), scroll, rows),
    ) {
        *top = lines[at].clone();
    }
    visible.resize(rows, Line::from(TOOL_VIEW_FILL));
    Paragraph::new(visible).render(body_area, buf);

    let summary = body.summary.as_deref();
    let separator = labeled_separator(area.width, scroll, max, summary);
    Paragraph::new(separator).render(sep_area, buf);

    let dim = Style::new().fg(tool_dim_color());
    // 退出行兼作翻页提示：Tab 是另一页唯一的发现入口，所以要写明它通向哪一页。
    let other_page = if classifier {
        CONTEXT_VIEW_HINT_TAB_LLM
    } else {
        CONTEXT_VIEW_HINT_TAB_CLASSIFIER
    };
    let keys = Line::from(Span::styled(CONTEXT_VIEW_HINT_KEYS.to_string(), dim));
    let quit = Line::from(Span::styled(
        format!("{CONTEXT_VIEW_HINT_QUIT}{other_page}"),
        dim,
    ));
    Paragraph::new(vec![keys, quit]).render(hints_area, buf);
}
