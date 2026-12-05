//! Ctrl+D 视图的**分类器页**（Tab）：auto 模式下、每条命令与 MCP 调用之前，
//! 分类器依据评分标准读取的那份有界任务上下文。相邻页回答*模型看到什么*，
//! 这一页回答*审查者看到什么*。外框、角色小标签、`⎿` 槽上的原文都复用相邻页
//! 的构造器——只有条目不同，所以本模块只负责正文构造，
//! [`super::render_context_view`] 负责画这两页。见
//! `docs/state/permissions.md`。

use super::context_view::{DebugBody, body_width, dim_rows, push_entry, text_rows};
use super::theme::*;
use super::wrap::{cols, ellipsize};
use super::*;
use zeroth_model::classifier::ACTION_TO_REVIEW_HEADER;
use zeroth_model::context::ContextRole;
use zeroth_model::permission::PermissionMode;

/// 块上方的暗色说明：视图展示的日志是否真的被查阅。**每种**模式都会记录它
/// （边界按调用而非按裁决喂入），所以静默的视图会在用户亲自裁决的模式下被读成
/// “分类器正在裁决”。
const fn mode_note(mode: Option<PermissionMode>) -> &'static str {
    match mode {
        Some(PermissionMode::Auto) => CLASSIFIER_VIEW_NOTE_AUTO,
        Some(_) => CLASSIFIER_VIEW_NOTE_INACTIVE,
        None => CLASSIFIER_VIEW_NOTE_OFF,
    }
}

/// [`abridge_prompt`] 省略后的一行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PromptRow {
    /// 空行分隔——第一节之后的每个标题前都放一条，让各节像文件里那样分开读。
    Blank,
    /// 正文的一行：标题，或某节开头段落的某行——在预算处截断，溢出时以 `…`
    /// 收尾。
    Text(String),
    /// 本节在此处折起的非空行数，画成暗色 `… +N lines` 行。
    Elided(usize),
}

/// 是否为 markdown 标题行——任意长度的 `#` 串后跟一个空格（`#hashtag`
/// 不算）。
fn is_heading(line: &str) -> bool {
    let rest = line.trim_start_matches('#');
    rest.len() < line.len() && rest.starts_with(' ')
}

/// 一节开头段落的扫描状态：剩余预算、已保留的行、已折起的行数，以及段落是否
/// 仍处于开头。
struct Opening {
    /// 还能展示的显示列数。
    budget: usize,
    /// 已保留的正文行。
    kept: Vec<PromptRow>,
    /// 已折进计数行的行数。
    folded: usize,
    /// 空行会把段落合上；合上之后的内容一律计入折叠。
    open: bool,
}

impl Opening {
    /// 以 `budget` 列预算打开一段。
    fn new(budget: usize) -> Self {
        Self {
            budget,
            kept: Vec::new(),
            folded: 0,
            open: true,
        }
    }

    /// 段落遇到空行：开头段落到此结束，之后的内容不再展示。
    fn close(&mut self) {
        self.open = false;
    }

    /// 吸收一行非空正文：段落仍开着且有预算就保留（放得下整行，否则截断），
    /// 否则计入折叠。
    fn take(&mut self, line: &str) {
        if !self.open || self.budget == 0 {
            self.folded += 1;
            return;
        }
        let width = cols(line);
        if width <= self.budget {
            self.kept.push(PromptRow::Text(line.to_owned()));
            self.budget -= width;
        } else {
            self.kept
                .push(PromptRow::Text(ellipsize(line, self.budget)));
            self.budget = 0;
        }
    }
}

/// 把 markdown prompt 省略成它的**骨架**。分类器的系统 prompt 是 3.6 KB 的
/// 评分标准——整篇显示会有六十行，压在页面存在的理由（实时块）之上——但审查者
/// 被*告知*的内容也是它所见的一半，于是页面改为展示 prompt 的形状：每个标题
/// 完整保留（小节就是结构），每节的开头段落保留到 `peek` 显示列——放得下就整行
/// 保留，溢出的行以 `…` 截断——该节其余的行折进一条带计数的
/// [`PromptRow::Elided`]，什么都不会无声消失。空行是分隔而非内容：它们结束开
/// 头段落，既不显示也不计数。首个标题之前的文字自成一节；没有标题的 prompt 只
/// 有一节。纯函数，有单元测试。
pub(super) fn abridge_prompt(prompt: &str, peek: usize) -> Vec<PromptRow> {
    let mut out = Vec::new();
    // 当前小节的行；首个标题之前的这些行是导言。
    let mut section: Vec<&str> = Vec::new();
    for line in prompt.lines() {
        // 标题开启新的一节：先结算手上的，再把它收进来。
        if is_heading(line) && !section.is_empty() {
            flush_section(&mut out, &section, peek);
            section.clear();
        }
        section.push(line);
    }
    flush_section(&mut out, &section, peek);
    out
}

/// 结算一节：可选标题 + 开头段落 + 折叠计数，写进 `out`。空导言（首个标题
/// 之前什么都没有）整节跳过。
fn flush_section(out: &mut Vec<PromptRow>, lines: &[&str], peek: usize) {
    if lines.is_empty() {
        return;
    }
    let (heading, body) = if is_heading(lines[0]) {
        (Some(lines[0]), &lines[1..])
    } else {
        (None, lines)
    };
    let mut opening = Opening::new(peek);
    let mut seen_content = false;
    for line in body {
        if line.trim().is_empty() {
            if seen_content {
                opening.close();
            }
            continue;
        }
        seen_content = true;
        opening.take(line);
    }
    if heading.is_none() && opening.kept.is_empty() && opening.folded == 0 {
        return;
    }
    if !out.is_empty() {
        out.push(PromptRow::Blank);
    }
    if let Some(heading) = heading {
        out.push(PromptRow::Text(heading.to_owned()));
    }
    out.extend(opening.kept);
    if opening.folded > 0 {
        out.push(PromptRow::Elided(opening.folded));
    }
}

/// 省略后的 prompt 转成正文行：空行留白，文字按宽度换行，折叠计数画成暗色
/// 的 `… +N lines`。
fn abridged_rows(prompt: &str, width: u16) -> Vec<Vec<Span<'static>>> {
    let mut rows = Vec::new();
    for row in abridge_prompt(prompt, CLASSIFIER_PROMPT_PEEK_COLS) {
        match row {
            PromptRow::Blank => rows.push(Vec::new()),
            PromptRow::Text(text) => rows.extend(text_rows(&text, width)),
            PromptRow::Elided(count) => rows.extend(dim_rows(
                &format!("{CLASSIFIER_PROMPT_MORE_PREFIX}+{count} lines"),
                width,
            )),
        }
    }
    rows
}

/// 往 `body` 追加一段暗色散文行。
fn append_note(body: &mut DebugBody, text: &str, width: u16) {
    body.lines
        .extend(dim_rows(text, width).into_iter().map(Line::from));
}

/// 分类器页的正文：先是模式说明，然后是下一次裁决所处的请求——像相邻页展示
/// 请求那样，每条消息挂在自己的角色小标签下、正文吊在 `⎿` 槽上。先放分类器的
/// **系统 prompt**（由 `abridge_prompt` 省略：标题完整、开头段落在
/// `CLASSIFIER_PROMPT_PEEK_COLS` 处截断，其余计数成暗色 `… +N lines` 行），
/// 并在自己的小标签上说明省略过；再放渲染好的任务上下文，作为 `USER` 消息，
/// 内容与 `zeroth_model::classifier::ClassifierContext::render` 建出来的完全
/// 一致——绝不走 markdown 渲染器：`##` 标题与 `> ` 引用是块自己的结构，重点
/// 正是展示发送给分类器的未格式化文本——最后以 `## Action to review` 标题
/// 收尾，下面是一行暗色占位语，因为动作只有在请求裁决时才已知。没有注入 prompt
/// 就没有 prompt 条目（dummy 不保留分类器），没有记录到任何东西时——或后端根本
/// 不保留日志时（dummy 的离线 auto 演示用纯启发式作答）——块的位子放暗色占位
/// 语。底部横线不带摘要：省略过的 prompt，其体量不是发送出去的东西。
#[must_use]
pub fn classifier_body(app: &App, width: u16) -> DebugBody {
    let mut body = DebugBody::default();
    if width == 0 {
        return body;
    }
    append_note(&mut body, mode_note(app.permission_mode()), width);
    body.lines.push(Line::default());
    let text_width = body_width(width);

    let mut index = 0usize;
    let prompt = app
        .classifier_system_prompt()
        .map(str::trim)
        .filter(|prompt| !prompt.is_empty());
    if let Some(prompt) = prompt {
        index += 1;
        let facts = [
            format!("{CONTEXT_INDEX_MARK}{index}"),
            CLASSIFIER_PROMPT_META.to_owned(),
            CLASSIFIER_PROMPT_ABRIDGED.to_owned(),
        ];
        let rows = abridged_rows(prompt, text_width);
        push_entry(&mut body, ContextRole::System, &facts, rows, width);
    }

    let block = app
        .classifier_context()
        .map(str::trim)
        .filter(|block| !block.is_empty());
    let Some(block) = block else {
        append_note(&mut body, CLASSIFIER_VIEW_EMPTY, width);
        return body;
    };
    index += 1;
    let mut rows = text_rows(block, text_width);
    rows.push(Vec::new());
    rows.extend(text_rows(ACTION_TO_REVIEW_HEADER, text_width));
    rows.extend(dim_rows(CLASSIFIER_ACTION_PLACEHOLDER, text_width));
    let facts = [
        format!("{CONTEXT_INDEX_MARK}{index}"),
        CLASSIFIER_CONTEXT_META.to_owned(),
    ];
    push_entry(&mut body, ContextRole::User, &facts, rows, width);
    body
}

/// 只要 [`classifier_body`] 的行。
#[must_use]
pub fn classifier_lines(app: &App, width: u16) -> Vec<Line<'static>> {
    classifier_body(app, width).lines
}
