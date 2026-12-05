//! The rows a picture reserves in the conversation.
//!
//! Pure, like every other line builder here: it reserves the cells and marks
//! them, and the paint boundary ([`zeroth_media::images::store::ImageStore::stamp`])
//! is what turns them into a picture. The split is what lets the *same* rows
//! reach the terminal's real scrollback, the live region and the Ctrl+O
//! transcript through the paths they already use — a scrollback commit is a
//! `Vec<Line>` and always has been.
//!
//! A block is `rows` lines of `cols` marked spaces, one blank line above it,
//! flush at the left margin — deliberately *not* indented into the tool
//! cell's `⎿` gutter, so a picture gets the full width. See `docs/ui/images.md`.

use ratatui::style::Style;
use ratatui::text::{Line, Span};

use zeroth_media::images;
use zeroth_model::tools::ToolCall;
use zeroth_model::types::HistoryItem;

/// The `read` tool's name, as the model spells it — the one tool whose output
/// can be a picture.
const READ_TOOL: &str = "read";

/// Every picture a history item shows, as `(path, pixel size)` in the order
/// they should be drawn.
///
/// One source: a `read` whose result was an image (the size comes from the
/// tool's own fact line, so it survives a `/resume`). A user message's Ctrl+V
/// attachments are **not** drawn — the user picked that picture off their own
/// screen, so a second copy under their own words tells them nothing
/// (`docs/input/image-paste.md`); the wire still carries it, and the model
/// still sees it.
#[must_use]
pub fn item_images(item: &HistoryItem) -> Vec<(String, (u32, u32))> {
    match item {
        HistoryItem::Tool(tool) => tool_image(tool).into_iter().collect(),
        _ => Vec::new(),
    }
}

/// Every file `item` would draw a picture from — an image `read`'s path —
/// whether or not its picture can be drawn now. A paste's files are not
/// listed: they are not drawn, so there is no block to reserve or recheck.
///
/// What the boundary looks for again before it lays a conversation out from
/// history ([`images::recheck_pictures`]), so it cannot ask the registry what
/// it already knows: a file found gone is exactly what that look records
/// (`docs/ui/images.md`, *A picture whose file is gone*).
#[must_use]
pub fn item_image_paths(item: &HistoryItem) -> Vec<String> {
    match item {
        HistoryItem::Tool(tool) => tool_image(tool).map(|(path, _)| path).into_iter().collect(),
        _ => Vec::new(),
    }
}

/// The picture a resolved `read` or `show_image` call shows, if its result was one.
fn tool_image(tool: &ToolCall) -> Option<(String, (u32, u32))> {
    if tool.shell
        || (!tool.name.eq_ignore_ascii_case(READ_TOOL)
            && !tool
                .name
                .eq_ignore_ascii_case(zeroth_tools::SHOW_IMAGE_DISPLAY)
            && !tool
                .name
                .eq_ignore_ascii_case(zeroth_tools::SHOW_IMAGE_TOOL))
    {
        return None;
    }
    let px = images::read_image_size(&tool.output)?;
    Some((read_path(tool), px))
}

/// The file a `read` call names: the model's verbatim `path` argument when it
/// parses, else the one-line summary the header shows (a pre-`arguments`
/// rollout, where the summary *is* the path).
fn read_path(tool: &ToolCall) -> String {
    tool.arguments
        .as_deref()
        .and_then(|args| serde_json::from_str::<serde_json::Value>(args).ok())
        .and_then(|value| {
            value
                .get("path")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(|| tool.args.clone())
}

/// The rows `item`'s pictures reserve below its cell — a blank spacer then
/// the block, per picture. Empty when the item shows none, when `/settings`
/// **Show images** is off, or when the terminal can't draw one, which is what
/// keeps every existing line count exactly as it was — and for a picture the
/// boundary found gone, which would otherwise leave a blank block nothing can
/// be drawn into.
#[must_use]
pub fn image_block_lines(item: &HistoryItem, width: u16) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    for (path, px) in item_images(item) {
        lines.extend(image_lines(&path, px, width));
    }
    lines
}

/// One picture's rows: the blank spacer that separates it from the cell above
/// and the reserved block itself.
///
/// Pure: **never print or log from here**. This runs inside the frame build
/// while the terminal is in raw full-screen mode; a stray `eprintln!` is
/// written at the cursor and corrupts the frame (the 2026-12-05 `/show_image`
/// garble). Diagnostics belong in tests, not in a line builder.
#[must_use]
pub fn image_lines(path: &str, px: (u32, u32), width: u16) -> Vec<Line<'static>> {
    let placed = images::place(path, px, width);
    let Some(place) = placed else {
        return Vec::new();
    };
    let mut lines = Vec::with_capacity(usize::from(place.rows) + 1);
    lines.push(Line::default());
    let row = " ".repeat(usize::from(place.cols));
    for index in 0..place.rows {
        lines.push(Line::from(Span::styled(
            row.clone(),
            Style::default().underline_color(images::carrier(place.id, index)),
        )));
    }
    lines
}
