//! The startup banner: the gradient mascot beside the name, cwd, and hint.
//! See `docs/ui/header.md` and `docs/ui/mascot.md`.

use super::inline::{inline_spans, wrap_inline};
use super::theme::*;
use super::wrap::{clamp_spans, cols, wrap_text};
use super::*;
use zeroth_media::images;
use zeroth_state::brand::WELCOME_IMAGE_PX;

/// Colour `text` with a left-to-right [`header_gradient_start`] →
/// [`header_gradient_end`] gradient keyed by absolute display column across
/// `total` columns, coalescing equal-colour runs into spans. The mascot's
/// cyan → blue wash (docs/ui/header.md) — `total` is the art block's width, so
/// the wash is uniform down the block and a short row simply stops earlier.
pub(super) fn gradient_spans(text: &str, total: usize) -> Vec<Span<'static>> {
    gradient_spans_from(text, 0, total)
}

/// [`gradient_spans`] 的带偏移版本：`start` 是这段文字在整块里的起始绝对列，
/// 让被拆成几段的同一行（空屏环心左右两条弧 + 中间的名字）共用一条渐变。
pub(super) fn gradient_spans_from(text: &str, start: usize, total: usize) -> Vec<Span<'static>> {
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut col = start;
    let mut run: Option<(Color, String)> = None;
    for g in text.graphemes(true) {
        let color = header_gradient_at(col, total);
        match &mut run {
            Some((c, s)) if *c == color => s.push_str(g),
            _ => {
                if let Some((c, s)) = run.take() {
                    spans.push(Span::styled(s, Style::new().fg(c)));
                }
                run = Some((color, g.to_string()));
            }
        }
        col += cols(g);
    }
    if let Some((c, s)) = run {
        spans.push(Span::styled(s, Style::new().fg(c)));
    }
    spans
}

/// A page title's spans — the one title dress every composer-replacing page
/// shares (`/hooks`, `/mcp`, `/skills`, the startup review, `/export`, the ↓ manager,
/// `/login`'s pages, `/donate`, `/secrets`): bold and washed in the active theme's
/// banner gradient across the title's own width, so a headline follows
/// `/theme` the way the banner does (`docs/ui/theme.md`).
pub(super) fn page_title_spans(text: &str) -> Vec<Span<'static>> {
    gradient_spans(text, cols(text))
        .into_iter()
        .map(|span| Span::styled(span.content, span.style.add_modifier(Modifier::BOLD)))
        .collect()
}

/// A page's title row: [`page_title_spans`] at the pages' inset, `…`-cut to
/// a width that cannot seat it.
pub(super) fn page_title_line(text: &str, width: u16) -> Line<'static> {
    let room = (width as usize).saturating_sub(cols(MODEL_INDENT));
    let shown = super::wrap::ellipsize(text, room);
    let mut spans = vec![Span::raw(MODEL_INDENT)];
    spans.extend(page_title_spans(&shown));
    Line::from(spans)
}

/// The banner's hint row: on the offline demo, the one action that changes it;
/// otherwise the three entry points the composer has beyond typing a message —
/// `/` commands, `@` files, `?` shortcuts — the sigils in the accent and their
/// names dim. See `docs/ui/header.md`.
fn hint_spans(app: &App) -> Vec<Span<'static>> {
    let accent = Style::new().fg(header_accent_color());
    let dim = Style::new().fg(header_meta_color());
    if app.offline_demo() {
        return vec![
            Span::styled(shell_connect_model(), dim),
            Span::styled("/login", accent),
        ];
    }
    let mut spans: Vec<Span<'static>> = Vec::new();
    for (i, (sigil, name)) in header_hints().iter().enumerate() {
        if i > 0 {
            spans.push(Span::styled("   ", dim));
        }
        spans.push(Span::styled(*sigil, accent));
        spans.push(Span::styled(format!(" {name}"), dim));
    }
    spans
}

/// A one-row startup notice as scrollback chrome — the checkpoint
/// pre-flight's `Snapshotting …` line (`docs/state/checkpoint.md`), committed
/// above the banner by the boundary. The banner's own indent and dim meta
/// colour, so the two read as one block; clamped with a trailing `…` at a
/// narrow width (a status row, not prose), like every banner metadata row.
/// Chrome like the banner, it never enters `history` — but unlike the
/// banner it is a one-time startup fact, so a purge rebuild (resize,
/// `/clear`) does not re-emit it.
#[must_use]
pub fn startup_notice_lines(text: &str, width: u16) -> Vec<Line<'static>> {
    vec![clamp_spans(
        vec![
            Span::raw(HEADER_INDENT),
            Span::styled(text.to_string(), Style::new().fg(header_meta_color())),
        ],
        width as usize,
    )]
}

/// A wrapped startup paragraph as scrollback chrome, committed under the
/// banner by the boundary. [`startup_notice_lines`]' sibling with the opposite
/// rule at a narrow width: that one clamps, because a status row is glanced at; this
/// one **wraps**, because a sentence the user is meant to finish must not
/// lose its ending. Every row wears the banner's indent and dim meta colour,
/// so the block reads as part of the banner; like the notice it never enters
/// `history`, and a purge rebuild does not re-emit it.
#[must_use]
pub fn startup_paragraph_lines(text: &str, width: u16) -> Vec<Line<'static>> {
    let indent = u16::try_from(cols(HEADER_INDENT)).unwrap_or(u16::MAX);
    // A width the indent alone would eat still wraps at one column rather
    // than disabling the wrap (`wrap_text(…, 0)` would).
    let inner = width.saturating_sub(indent).max(1);
    let dim = Style::new().fg(header_meta_color());
    wrap_text(text, inner)
        .into_iter()
        .map(|row| Line::from(vec![Span::raw(HEADER_INDENT), Span::styled(row, dim)]))
        .collect()
}

/// The update notice as the same card (`docs/ops/update.md`): [`notice_card_lines`]
/// over `update::notice()` — a newer release `latest` is out, this is
/// `current`, `repo` is where the release page and the installer live, and
/// `command` updates this install (`update::update_command`).
#[must_use]
pub fn update_notice_lines(
    width: u16,
    current: &str,
    latest: &str,
    repo: &str,
    command: &str,
) -> Vec<Line<'static>> {
    notice_card_lines(
        update_card_title(),
        &zeroth_host::update::notice(current, latest, repo, command),
        width,
    )
}

/// A startup notice as a compact, themed card under the banner: `heading`
/// in the frame's top rule, `body` — inline markdown, paragraphs split on
/// newlines — inside it. Labels are bold and commands use the banner's
/// accent. Prose and commands wrap without truncation; tiny panes drop the
/// frame instead of spending their remaining columns on decoration. Like
/// other startup notices, this is scrollback chrome and never enters
/// history. One builder for every such card.
#[must_use]
pub fn notice_card_lines(heading: &str, body: &str, width: u16) -> Vec<Line<'static>> {
    if width == 0 {
        return Vec::new();
    }
    let indent = if usize::from(width) > cols(HEADER_INDENT) {
        HEADER_INDENT
    } else {
        ""
    };
    let card_width = usize::from(width)
        .saturating_sub(2 * cols(indent))
        .min(NOTICE_CARD_MAX_WIDTH);
    let framed = card_width >= NOTICE_CARD_MIN_WIDTH;
    let inner = if framed {
        card_width - 2 - 2 * cols(DEVICE_BOX_PAD)
    } else {
        usize::from(width) - cols(indent)
    };
    let border = Style::new().fg(border_color());
    let title = Style::new()
        .fg(header_accent_color())
        .add_modifier(Modifier::BOLD);
    let text = Style::new().fg(notice_text_color());
    let mut lines = Vec::new();
    if framed {
        let title_text = format!(" {heading} ");
        lines.push(Line::from(vec![
            Span::raw(indent),
            Span::styled(
                format!("{DEVICE_BOX_TOP_LEFT}{DEVICE_BOX_HORIZONTAL}"),
                border,
            ),
            Span::styled(title_text.clone(), title),
            Span::styled(
                format!(
                    "{}{DEVICE_BOX_TOP_RIGHT}",
                    DEVICE_BOX_HORIZONTAL.repeat(card_width - 3 - cols(&title_text))
                ),
                border,
            ),
        ]));
    } else {
        for row in wrap_inline(&[(heading.to_string(), title)], inner as u16) {
            let mut spans = vec![Span::raw(indent)];
            spans.extend(row);
            lines.push(Line::from(spans));
        }
    }
    for paragraph in body.split('\n') {
        let segments = inline_spans(&markdown::parse_inline(paragraph), text);
        for row in wrap_inline(&segments, inner as u16) {
            let used: usize = row.iter().map(|span| cols(&span.content)).sum();
            let mut spans = vec![Span::raw(indent)];
            if framed {
                spans.push(Span::styled(DEVICE_BOX_VERTICAL, border));
                spans.push(Span::raw(DEVICE_BOX_PAD));
            }
            spans.extend(row);
            if framed {
                spans.push(Span::raw(" ".repeat(inner.saturating_sub(used))));
                spans.push(Span::raw(DEVICE_BOX_PAD));
                spans.push(Span::styled(DEVICE_BOX_VERTICAL, border));
            }
            lines.push(Line::from(spans));
        }
    }
    if framed {
        lines.push(Line::from(vec![
            Span::raw(indent),
            Span::styled(
                format!(
                    "{DEVICE_BOX_BOTTOM_LEFT}{}{DEVICE_BOX_BOTTOM_RIGHT}",
                    DEVICE_BOX_HORIZONTAL.repeat(card_width - 2)
                ),
                border,
            ),
        ]));
    }
    lines
}

/// The startup header banner as scrollback rows (docs/ui/header.md): the
/// wordmark in the banner gradient, the metadata column beside it.
/// Pure chrome — the boundary commits it once at launch and restores it atop
/// every purge rebuild via [`banner_tail`]; it never enters `history`, and
/// the Ctrl+O transcript shows it as chrome too ([`transcript_lines`]).
/// Returns no trailing spacer (the caller adds one, the
/// `insert_before(msg); insert_before(blank)` pattern).
#[must_use]
pub fn header_lines(app: &App, width: u16) -> Vec<Line<'static>> {
    header_lines_art(app, width)
}

/// [`header_lines`] for a frame that **repaints and scrolls** — the
/// screen-owning mode.
///
/// The repaint-safe form of [`header_lines`]. The wordmark is plain cells, so
/// it is safe in a frame that scrolls; there is no terminal-image tier to
/// leave ghost blocks behind.
#[must_use]
pub fn header_lines_plain(app: &App, width: u16) -> Vec<Line<'static>> {
    header_lines_art(app, width)
}

/// 空屏的品牌区：图形终端优先画 `banner-v2` 壁纸（它本身已含吉祥物/logo），
/// 否则回退到放大的 5 行 ASCII 字标。两种情况都带 tagline 和单行 CTA。
///
/// 只在全屏空会话、且没有侧栏时由边界使用；一旦有回合就退回普通的
/// [`header_lines_plain`]。图片分支只能在固定表面使用：调用方必须在
/// `images::scrolling_frame()` 作用域之外构建它（`docs/ui/redesign.md` P1b）。
#[must_use]
pub fn welcome_lines(app: &App, width: u16) -> Vec<Line<'static>> {
    if images::graphics_available()
        && let Some(path) = images::welcome_image_path()
        && let Some(place) = images::place_in(
            &path,
            WELCOME_IMAGE_PX,
            width.saturating_sub(2).min(WELCOME_IMAGE_MAX_COLS),
            WELCOME_IMAGE_MAX_ROWS,
        )
    {
        return welcome_image_lines(app, width, &place);
    }
    welcome_ascii_lines(app, width)
}

/// 图片版：居中的 carrier 行 + tagline + CTA。
///
/// carrier 行只写空格和 `carrier` 下划线；真正画图的是绘制边界的
/// `ImageStore::stamp`。图片按拟合尺寸解码，一帧只放一次。
fn welcome_image_lines(app: &App, width: u16, place: &images::Placement) -> Vec<Line<'static>> {
    let pad = (width as usize).saturating_sub(usize::from(place.cols)) / 2;
    let row = " ".repeat(usize::from(place.cols));
    let mut lines = Vec::with_capacity(usize::from(place.rows) + 3);
    for index in 0..place.rows {
        lines.push(Line::from(vec![
            Span::raw(" ".repeat(pad)),
            Span::styled(
                row.clone(),
                Style::default().underline_color(images::carrier(place.id, index)),
            ),
        ]));
    }
    lines.push(Line::default());
    lines.push(centered_line(
        vec![Span::styled(
            welcome_tagline(),
            Style::new().fg(header_meta_color()),
        )],
        width,
        0,
    ));
    let mut cta = hint_spans(app);
    cta.push(Span::styled(
        format!("  ·  v{}", zeroth_model::APP_VERSION),
        Style::new().fg(header_meta_color()),
    ));
    lines.push(centered_line(cta, width, 0));
    lines
}

/// 文字版空屏：15×8 的环（名字嵌在环心）、一个空行、tagline、一行 CTA。
///
/// 太窄时退回一行的 [`header_lines_plain`]：环至少要和两侧留白一起放得下，
/// 否则只剩半个弧，读起来像乱码。
fn welcome_ascii_lines(app: &App, width: u16) -> Vec<Line<'static>> {
    let w = width as usize;
    let art_w = RING_ART.iter().map(|row| cols(row)).max().unwrap_or(0);
    if w < art_w + 8 {
        return header_lines_plain(app, width);
    }
    let pad = w.saturating_sub(art_w) / 2;
    let mut lines = Vec::with_capacity(RING_ART.len() + 3);
    for (index, row) in RING_ART.iter().enumerate() {
        let spans = if index == RING_NAME_ROW {
            // 环心放名字：左右两条弧接着整块的渐变，名字本身用正文色，
            // 免得青色渐变把六个字母压成一块。
            let mut spans = gradient_spans_from(RING_NAME_LEFT, 0, art_w);
            spans.push(Span::styled(
                HEADER_NAME,
                Style::new().add_modifier(Modifier::BOLD),
            ));
            spans.extend(gradient_spans_from(
                RING_NAME_RIGHT,
                cols(RING_NAME_LEFT) + cols(HEADER_NAME),
                art_w,
            ));
            spans
        } else {
            gradient_spans(row, art_w)
        };
        lines.push(centered_line(spans, width, pad));
    }
    lines.push(Line::default());
    lines.push(centered_line(
        vec![Span::styled(
            welcome_tagline(),
            Style::new().fg(header_meta_color()),
        )],
        width,
        0,
    ));
    let mut cta = hint_spans(app);
    cta.push(Span::styled(
        format!("  ·  v{}", zeroth_model::APP_VERSION),
        Style::new().fg(header_meta_color()),
    ));
    lines.push(centered_line(cta, width, 0));
    lines
}

/// 壁纸在 welcome 里的最大列数 / 行数。78×13 是 840×280 在 2:1 单元格下
/// 的原比例落点（8×16 与 10×20 字体都算到 78×13），再大就会在 80×24 上
/// 把 CTA 挤出屏幕。
const WELCOME_IMAGE_MAX_COLS: u16 = 78;
const WELCOME_IMAGE_MAX_ROWS: u16 = 13;

/// 空屏字标：15×8 的环（`docs/ui/redesign.md` §1.2）。壁纸本身就是「大环 + 地平线」，
/// 这八行是它在纯文本终端上的同构版本，所以图形终端和文字终端看到的是同一个形状。
///
/// 环心留空给字标：[`RING_NAME_ROW`] 那一行不画这组字符，改用
/// [`RING_NAME_LEFT`] + 名字 + [`RING_NAME_RIGHT`] 拼出来。
const RING_ART: &[&str] = &[
    "    ▄▄▄▄▄▄▄    ",
    " ▗▟▛▘     ▝▜▙▖ ",
    "▗█▘         ▝█▖",
    "█▌           ▐█",
    "█▌           ▐█",
    "▝█▖         ▗█▘",
    " ▝▜▙▖     ▗▟▛▘ ",
    "    ▀▀▀▀▀▀▀    ",
];

/// 名字落在环的第几行（0 起）。
const RING_NAME_ROW: usize = 4;

/// 名字行被换掉的两段：左边 4 列、右边 5 列，中间 6 列正好是 [`HEADER_NAME`]。
const RING_NAME_LEFT: &str = "█▌  ";
const RING_NAME_RIGHT: &str = "   ▐█";

/// 把一组 span 居中放进 `width` 列；`art_pad` 是调用方已经算好的左缩进
/// （字标块用它保持所有行同一个左边），其余行的缩进按内容宽度现算。
fn centered_line(spans: Vec<Span<'static>>, width: u16, art_pad: usize) -> Line<'static> {
    let w = width as usize;
    let content: usize = spans.iter().map(|span| cols(span.content.as_ref())).sum();
    let pad = if art_pad > 0 {
        art_pad
    } else {
        w.saturating_sub(content) / 2
    };
    let mut out = Vec::with_capacity(spans.len() + 1);
    if pad > 0 {
        out.push(Span::raw(" ".repeat(pad)));
    }
    out.extend(spans);
    clamp_spans(out, w)
}

/// 头部唯一的品牌形状：空屏那个环的缩略。它和空屏是同一个符号，只是尺寸不同，
/// 所以空屏 → 第一条消息之间不再换画法（`docs/ui/redesign.md` §1.2）。
const HEADER_MARK: &str = "◯";

/// 对话中的头部：**一行**。`◯ Zeroth (v0.1)`，离线演示时同一行接上 `/login` 提示。
///
/// 这里曾经是 5 行实心块字加右侧元数据列；那个形状和空屏的壁纸是两套画法，
/// 一按回车就像换了个产品，所以整块删掉。一行的另一个好处是滚动历史时
/// 头部只占一行，不把正文挤下去。
fn header_lines_art(app: &App, width: u16) -> Vec<Line<'static>> {
    let w = width as usize;
    let indent = cols(HEADER_INDENT);
    let name = cols(HEADER_NAME);
    let dressed = format!(" (v{})", zeroth_model::APP_VERSION);
    let bare = format!(" v{}", zeroth_model::APP_VERSION);
    let mut spans = vec![Span::raw(HEADER_INDENT)];
    if w >= indent + name + cols(HEADER_MARK) + 1 + cols(&dressed) {
        // 放得下完整样式：环 + 名字 + 带括号的版本。
        spans.push(Span::styled(
            HEADER_MARK,
            Style::new().fg(header_accent_color()),
        ));
        spans.push(Span::raw(" "));
        spans.push(Span::styled(
            HEADER_NAME,
            Style::new().add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::styled(dressed, Style::new().fg(header_meta_color())));
    } else {
        // 窄屏先丢环，再给版本去掉括号：版本号本身要完整，不能被截成 `(v0.0.0-…`。
        spans.push(Span::styled(
            HEADER_NAME,
            Style::new().add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::styled(bare, Style::new().fg(header_meta_color())));
    }
    if app.offline_demo() {
        spans.push(Span::raw("  "));
        spans.extend(hint_spans(app));
    }
    vec![clamp_spans(spans, w)]
}
