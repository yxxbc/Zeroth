//! `/secrets` 页面（`docs/state/secrets.md`）：以占位名列出用户的密钥，以及
//! 新增或编辑密钥的表单。
//!
//! 沿用 `/donate` 页的框架——同一族系的横线、缩进、`❯` 标记与渐变横幅标题——
//! 逐行拼出，因此高度由内容决定（`docs/ui/view-flow.md`）。本页存在的意义就在
//! 这里的那条规矩：**值在构造器里就被遮蔽**，绝不在落笔时才遮掩——列表永远
//! 显示固定的八点遮罩，与值的长度无关；表单每个输入的字符一个点，上限为字段
//! 宽度；并且没有任何路径会把值写进 `Line`（流出的行会作为正文提交进真实回滚
//! 缓冲）。[`secrets_build`] 连同各行一起返回表单光标的座位，因为三个字段让
//! "`❯` 在哪一行"这个问题无法仅凭行本身作答。

use super::layout::text_field_width;
use super::model_view::{
    first_page_that_fits, list_window, model_compact_list, model_placeholder_row, model_rule,
    model_wrapped_rows,
};
use super::theme::*;
use super::wrap::{clamp_spans, cols, ellipsize};
use super::*;

use zeroth_app::app::{SecretField, SecretForm, SecretsPage};
use zeroth_model::secrets::{SecretMeta, placeholder};
use zeroth_text::textarea::TextArea;

/// 一个拼好的页面：各行，以及表单光标在其中的 `(列, 行)`——列表页为 `None`，
/// 它的光标藏在 `❯` 上。
pub(super) struct SecretsBuild {
    pub(super) lines: Vec<Line<'static>>,
    pub(super) cursor: Option<(u16, usize)>,
}

/// 页面的一块，以及——当光标落在这块里时——它的 `(列, 块内行号)`。
type Block = (Vec<Line<'static>>, Option<(u16, usize)>);

/// 标题行，用各页共用的标题装扮
/// （[`page_title_line`](super::header::page_title_line)）。
fn title_line(text: &str, width: u16) -> Line<'static> {
    super::header::page_title_line(text, width)
}

/// 列表行的固定开销：缩进、标记、两道列间隔，加上那个不变的遮罩。
fn list_fixed_cols() -> usize {
    cols(MODEL_INDENT) + cols(HOOKS_MARKER) + 2 * cols(SECRETS_COLUMN_GAP) + cols(SECRETS_LIST_MASK)
}

/// 一条密钥的行：选中时有 `❯` 标记，占位名补足到 `name_col`，随后是**固定**
/// 遮罩，剩余空间给上下文，用 `…` 截断。
fn list_row(meta: &SecretMeta, selected: bool, name_col: usize, width: u16) -> Line<'static> {
    let accent = Style::new().fg(model_selected_color());
    let dim = Style::new().fg(model_meta_color());
    // 上下文折成一行的连续空白，行宽只看得到规范后的样子。
    let context = meta
        .context
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let room = (width as usize).saturating_sub(list_fixed_cols() + name_col);
    let name = ellipsize(&placeholder(&meta.name), name_col);
    let pad = name_col.saturating_sub(cols(&name));
    let mut spans = vec![Span::raw(MODEL_INDENT)];
    let (marker, name_style) = row_marker(selected, accent);
    spans.push(Span::styled(marker, accent));
    spans.push(Span::styled(name, name_style));
    spans.push(Span::raw(" ".repeat(pad)));
    spans.push(Span::raw(SECRETS_COLUMN_GAP));
    spans.push(Span::styled(SECRETS_LIST_MASK, dim));
    if !context.is_empty() && room > 0 {
        spans.push(Span::raw(SECRETS_COLUMN_GAP));
        spans.push(Span::styled(ellipsize(&context, room), dim));
    }
    clamp_spans(spans, width as usize)
}

/// 列表行的标记与名字墨色：选中时点亮并加粗，否则留白、用默认的名字色。
fn row_marker(selected: bool, accent: Style) -> (&'static str, Style) {
    if selected {
        (HOOKS_MARKER, accent.add_modifier(Modifier::BOLD))
    } else {
        ("  ", Style::new().fg(model_id_color()))
    }
}

/// 列名宽度：按**每一条**密钥算（占位名的最宽者），再扣掉固定开销——于是
/// 滚动时遮罩列岿然不动。
fn name_column(metas: &[SecretMeta], width: u16) -> usize {
    let widest = metas
        .iter()
        .map(|meta| cols(&placeholder(&meta.name)))
        .max()
        .unwrap_or(0);
    let cap = (width as usize).saturating_sub(list_fixed_cols()).max(1);
    widest.min(cap)
}

/// 末行的"新增密钥"一行：选中时点亮。
fn add_row(adding: bool, width: u16) -> Line<'static> {
    let accent = Style::new().fg(model_selected_color());
    let marker = if adding { HOOKS_MARKER } else { "  " };
    let text_style = if adding {
        accent.add_modifier(Modifier::BOLD)
    } else {
        Style::new().fg(model_meta_color())
    };
    clamp_spans(
        vec![
            Span::raw(MODEL_INDENT),
            Span::styled(marker, accent),
            Span::styled(SECRETS_ADD_ROW, text_style),
        ],
        width as usize,
    )
}

/// 列表页的底部：平时是按键提示；某次删除正在等第二个 `d` 时，红字问句取代它。
fn list_tail(page: &SecretsPage, adding: bool, width: u16) -> Vec<Line<'static>> {
    let dim = model_meta_color();
    if let Some(name) = &page.confirm_delete {
        return model_wrapped_rows(&secrets_delete_question(name), error_color(), width);
    }
    let hint = if adding {
        SECRETS_ADD_HINT
    } else {
        SECRETS_LIST_HINT
    };
    vec![model_placeholder_row(hint, dim, width)]
}

/// 列表页的几块：页头（标题与说明）、空库存时的说明（有密钥则为空）、
/// 各行（每条密钥一行，末尾再加新增行），以及尾部。
struct ListParts {
    head: Vec<Line<'static>>,
    empty: Vec<Line<'static>>,
    rows: Vec<Line<'static>>,
    tail: Vec<Line<'static>>,
}

fn list_parts(metas: &[SecretMeta], page: &SecretsPage, width: u16) -> ListParts {
    let dim = model_meta_color();
    let mut head = vec![title_line(SECRETS_TITLE, width)];
    head.extend(model_wrapped_rows(SECRETS_BLURB, dim, width));
    let empty = if metas.is_empty() {
        model_wrapped_rows(SECRETS_EMPTY, dim, width)
    } else {
        Vec::new()
    };
    let name_col = name_column(metas, width);
    let mut rows: Vec<Line<'static>> = metas
        .iter()
        .enumerate()
        .map(|(index, meta)| list_row(meta, index == page.selected, name_col, width))
        .collect();
    let adding = page.selected >= metas.len();
    rows.push(add_row(adding, width));
    ListParts {
        head,
        empty,
        rows,
        tail: list_tail(page, adding, width),
    }
}

/// 整页列表：页头（可选）、空说明、各行、尾部，交给 [`framed`]。
fn whole_list(parts: &ListParts, headed: bool, width: u16) -> Vec<Line<'static>> {
    let mut blocks: Vec<Block> = Vec::new();
    if headed {
        blocks.push((parts.head.clone(), None));
    }
    blocks.push((parts.empty.clone(), None));
    blocks.push((parts.rows.clone(), None));
    blocks.push((parts.tail.clone(), None));
    framed(blocks, width).lines
}

/// 紧凑列表：页头、夹在预留 ↑/↓ 溢出位之间的 [`COMPACT_LIST_ROWS`] 行窗口、
/// 尾部。
fn compact_list(
    parts: &ListParts,
    selected: usize,
    headed: bool,
    width: u16,
) -> Vec<Line<'static>> {
    let (above, range, below) =
        list_window(parts.rows.len(), selected, usize::from(COMPACT_LIST_ROWS));
    let window = parts.rows[range].to_vec();
    if !headed {
        // 紧贴顶横线时，预留的 `↑` 位会空得挨上它，所以去掉页头就成对去掉
        // 两个溢出位：窗口与尾部直接作为页面的块。
        return framed(vec![(window, None), (parts.tail.clone(), None)], width).lines;
    }
    let mut lines = vec![model_rule(width)];
    lines.extend(parts.head.iter().cloned());
    lines.extend(model_compact_list(above, window, below, width));
    lines.extend(parts.tail.iter().cloned());
    lines.push(model_rule(width));
    lines
}

/// 列表页排成行——第一个塞得进 `height` 行的（[`first_page_that_fits`]）：
///
/// 1. **完整**页：页头、每条密钥的行与新增行、提示；
/// 2. 页头压在 [`COMPACT_LIST_ROWS`] 行窗口之上，窗口骑着选中项、夹在预留的
///    ↑/↓ 溢出位之间（[`model_compact_list`]），每个溢出位顶替整页在此处留的
///    空行；
/// 3. 有窗口却没有页头、也没有溢出位——它们会紧贴顶横线空着，而上方其实没藏
///    任何东西（`docs/ui/view-flow.md` 的 *The frame hugs its content*）：
///    窗口与提示作为页面的块，任何选中位置下高度都一样。
///
/// 列表先缩，再轮到页头消失——codex 的顺序，也是其它选择器的顺序
/// （`docs/ui/view-flow.md` 的 *A page that sheds rows before it flows*）。
/// 空库存没有可开窗的东西——新增行是唯一一行——所以它的短页就是去掉页头的
/// 整页，空说明独自交代密钥是干什么用的。提示页页都在。
fn list_lines(
    metas: &[SecretMeta],
    page: &SecretsPage,
    width: u16,
    height: u16,
) -> Vec<Line<'static>> {
    let parts = list_parts(metas, page, width);
    if metas.is_empty() {
        return first_page_that_fits(
            height,
            &[&|| whole_list(&parts, true, width), &|| {
                whole_list(&parts, false, width)
            }],
        );
    }
    let selected = page.selected.min(parts.rows.len() - 1);
    let compact_headed = || compact_list(&parts, selected, true, width);
    let compact_bare = || compact_list(&parts, selected, false, width);
    first_page_that_fits(
        height,
        &[
            &|| whole_list(&parts, true, width),
            &compact_headed,
            &compact_bare,
        ],
    )
}

/// 表单的一行：焦点字段上有 `❯` 标记与强调色标签，其余字段暗色——续行
/// （`label` 为 `None`）则补同宽的空白——随后是从 [`SECRETS_FIELD_COL`] 起的内容。
fn field_line(
    label: Option<&str>,
    focused: bool,
    content: Vec<Span<'static>>,
    width: u16,
) -> Line<'static> {
    let accent = Style::new().fg(model_selected_color());
    let mut spans = vec![Span::raw(MODEL_INDENT)];
    match label {
        Some(label) => spans.extend(field_head(label, focused, accent)),
        None => spans.push(Span::raw(" ".repeat(2 + SECRETS_LABEL_WIDTH))),
    }
    spans.extend(content);
    clamp_spans(spans, width as usize)
}

/// 一行的标记与标签：`❯` 与加粗的强调色，或两个空格与暗色。
fn field_head(label: &str, focused: bool, accent: Style) -> Vec<Span<'static>> {
    let (marker, style) = if focused {
        (HOOKS_MARKER, accent.add_modifier(Modifier::BOLD))
    } else {
        ("  ", Style::new().fg(model_meta_color()))
    };
    vec![
        Span::styled(marker, accent),
        Span::styled(
            format!("{label:<width$}", width = SECRETS_LABEL_WIDTH),
            style,
        ),
    ]
}

/// 文本字段的各行——文字按字段宽度折行（留一列给光标，`text_field_width`），
/// 为空则显示暗色的 `empty` 提示——以及光标在其中的 `(列, 行)`。
fn text_rows(
    area: &TextArea,
    empty: &str,
    style: Style,
    room: usize,
) -> (Vec<Vec<Span<'static>>>, (usize, usize)) {
    if area.is_empty() {
        let hint = Span::styled(ellipsize(empty, room), Style::new().fg(model_meta_color()));
        return (vec![vec![hint]], (0, 0));
    }
    let wrap = text_field_width(u16::try_from(room).unwrap_or(u16::MAX));
    let (row, col) = area.cursor_row_col(wrap);
    let rows = area
        .display_rows(wrap)
        .into_iter()
        .map(|text| vec![Span::styled(text, style)])
        .collect();
    (rows, (col, row))
}

/// 表单字段的累积器：只要行，顺带记住光标座位。
struct Fields {
    lines: Vec<Line<'static>>,
    caret: (usize, usize),
}

impl Fields {
    fn new() -> Self {
        Self {
            lines: Vec::new(),
            caret: (0, 0),
        }
    }

    /// 追加一个字段：焦点在此则记下光标位置，首个内容行冠以 `label`。
    fn push(
        &mut self,
        label: &str,
        focused: bool,
        rows: Vec<Vec<Span<'static>>>,
        seat: (usize, usize),
        width: u16,
    ) {
        if focused {
            self.caret = (seat.0, self.lines.len() + seat.1);
        }
        for (index, content) in rows.into_iter().enumerate() {
            let label = (index == 0).then_some(label);
            self.lines.push(field_line(label, focused, content, width));
        }
    }
}

/// 值的各行：**绝不**出现它的文本——每输入一个字符一个点，封顶在字段宽度
/// （留一列给光标），因此敲键看得见反应，却读不出值。
fn value_rows(form: &SecretForm, room: usize) -> (Vec<Vec<Span<'static>>>, (usize, usize)) {
    let dim = Style::new().fg(model_meta_color());
    let typed = form.value.char_count();
    if typed == 0 {
        let hint = match form.original {
            Some(_) => SECRETS_VALUE_KEEP,
            None => SECRETS_VALUE_EMPTY,
        };
        let content = vec![Span::styled(ellipsize(hint, room), dim)];
        return (vec![content], (0, 0));
    }
    let shown = typed.min(room.saturating_sub(1).max(1));
    let mask: String = std::iter::repeat_n(LOGIN_MASK_CHAR, shown).collect();
    let ink = Style::new().fg(model_id_color());
    (vec![vec![Span::styled(mask, ink)]], (shown, 0))
}

/// 表单的各块：标题（`New secret`，或 `Edit <secret:NAME>`）与说明；三个字段——
/// 名字预览其占位名、值**遮蔽**、上下文折行——光标落在焦点之一；有拒绝原因时
/// 的红字；以及按键提示。
fn form_blocks(form: &SecretForm, width: u16) -> Vec<Block> {
    let dim = model_meta_color();
    let ink = Style::new().fg(model_id_color());
    let room = (width as usize)
        .saturating_sub(usize::from(SECRETS_FIELD_COL))
        .max(1);
    let title = match &form.original {
        Some(name) => format!("{SECRETS_EDIT_TITLE}{}", placeholder(name)),
        None => SECRETS_NEW_TITLE.to_string(),
    };
    let mut head = vec![title_line(&title, width)];
    head.extend(model_wrapped_rows(SECRETS_FORM_BLURB, dim, width));

    let mut fields = Fields::new();
    let (rows, seat) = text_rows(
        &form.name,
        SECRETS_NAME_EMPTY,
        ink.add_modifier(Modifier::BOLD),
        room,
    );
    fields.push(
        SECRETS_NAME_LABEL,
        form.focus == SecretField::Name,
        rows,
        seat,
        width,
    );
    if !form.name.is_empty() {
        let preview = vec![
            Span::styled(SECRETS_USE_AS, Style::new().fg(dim)),
            Span::styled(
                placeholder(form.name.text()),
                Style::new().fg(model_selected_color()),
            ),
        ];
        fields.lines.push(field_line(None, false, preview, width));
    }

    let (rows, seat) = value_rows(form, room);
    fields.push(
        SECRETS_VALUE_LABEL,
        form.focus == SecretField::Value,
        rows,
        seat,
        width,
    );

    let (rows, seat) = text_rows(&form.context, SECRETS_CONTEXT_EMPTY, ink, room);
    fields.push(
        SECRETS_CONTEXT_LABEL,
        form.focus == SecretField::Context,
        rows,
        seat,
        width,
    );

    let caret = (
        SECRETS_FIELD_COL.saturating_add(u16::try_from(fields.caret.0).unwrap_or(u16::MAX)),
        fields.caret.1,
    );
    let mut blocks: Vec<Block> = vec![(head, None), (fields.lines, Some(caret))];
    if let Some(error) = &form.error {
        blocks.push((
            model_wrapped_rows(
                &format!("{SECRETS_ERROR_MARK}{error}"),
                error_color(),
                width,
            ),
            None,
        ));
    }
    let hint = if form.focus == SecretField::Context {
        SECRETS_FORM_HINT_SAVE
    } else {
        SECRETS_FORM_HINT_NEXT
    };
    blocks.push((vec![model_placeholder_row(hint, dim, width)], None));
    blocks
}

/// 把 `blocks` 框起来：顶横线、以恰好一个空行相连的各块（`/login` 页的规矩，
/// 两个空行绝不叠加，也不贴任何一条横线——`docs/ui/view-flow.md`——空块跳过）、
/// 底横线；光标若落在某块中，也一并算出它在结果里的座位。
fn framed(blocks: Vec<Block>, width: u16) -> SecretsBuild {
    let mut lines = vec![model_rule(width)];
    let mut cursor = None;
    let mut placed = 0usize;
    for (block, seat) in blocks.into_iter().filter(|item| !item.0.is_empty()) {
        if placed > 0 {
            lines.push(Line::default());
        }
        if let Some((col, row)) = seat {
            cursor = Some((col, lines.len() + row));
        }
        lines.extend(block);
        placed += 1;
    }
    lines.push(model_rule(width));
    SecretsBuild { lines, cursor }
}

/// 带框的页面与表单光标——表单（[`form_blocks`]、[`framed`]`），或列表第一个
/// 塞得进 `height` 行的页面（[`list_lines`]）。`height` 是终端高度，或已为本页
/// 预留的区域高度，两者构造出同一页。页面关闭时为空。
pub(super) fn secrets_build(app: &App, width: u16, height: u16) -> SecretsBuild {
    let Some(page) = app.secrets_page.as_ref() else {
        return SecretsBuild {
            lines: Vec::new(),
            cursor: None,
        };
    };
    match &page.form {
        Some(form) => framed(form_blocks(form, width), width),
        None => SecretsBuild {
            lines: list_lines(app.secret_metas(), page, width, height),
            cursor: None,
        },
    }
}

/// 页面的各行（[`secrets_build`] 的）——[`render_secrets_picker`] 所画（底部
/// 对齐）、`secrets_menu_rows` 所数、流出所依（`docs/ui/view-flow.md`），因此
/// 预留高度与实际绘制不可能对不上。页面关闭时为空。
#[must_use]
pub fn secrets_view_lines(app: &App, width: u16, height: u16) -> Vec<Line<'static>> {
    secrets_build(app, width, height).lines
}

/// 页面自身框架占的行数——拼出页面的行数。
pub(super) fn secrets_menu_rows(app: &App, width: u16, height: u16) -> u16 {
    u16::try_from(secrets_view_lines(app, width, height).len()).unwrap_or(u16::MAX)
}

/// `/secrets` 页面打开时内联实时区的高度，关闭时为 `None`。和所有同级页面
/// 一样，它**替换**输入区——且只替换输入区：正在跑的回合条带仍在它上方保留
/// 自己的行。高度收束在终端高度内。
#[must_use]
pub fn secrets_picker_height(app: &App, width: u16, term_height: u16) -> Option<u16> {
    app.secrets_page.as_ref()?;
    Some(super::layout::view_height(
        app,
        width,
        secrets_menu_rows(app, width, term_height),
        term_height,
    ))
}

/// 把**内联**的 `/secrets` 页面画进实时区、顶替输入区——底部对齐，于是被压扁
/// 的区域仍保住字段、提示与收尾横线，被跳过的顶部流进回滚缓冲
/// （`docs/ui/view-flow.md`）。纯函数——由 `render_live` 负责落笔。
pub fn render_secrets_picker(area: Rect, buf: &mut Buffer, app: &App) {
    let lines = secrets_view_lines(app, area.width, area.height);
    super::view_flow::render_framed_tail(area, buf, lines);
}
