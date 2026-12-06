//! 输入框的编辑内核：光标能停在**任何**位置，插删都在光标处，上下移动跨过软换行
//! 的视觉行。
//!
//! 一个输入框真正要记住的只有四样东西：正文、光标字节位置、按宽度缓存的换行结果，
//! 以及上下移动时想保住的**目标列**。其余都是围绕这四样的查询与移动。
//!
//! 在这之上是本项目加的那套 readline 行为：按词移动、几个 kill 键的**落点**
//! （[`TextArea::prev_word_boundary`] 等）——落点做成查询而不是当场执行，因为
//! 组合键删除必须先撑大范围躲开粘贴占位符的半个字符（`docs/input/paste.md`）。
//! 见 `docs/input/textarea.md`。
//!
//! 换行几何全都按宽度参数化，状态里不留宽度：渲染每帧用它自己的字段宽度来问，
//! 测试直接给一个数字。缓存只在宽度变了或编辑发生之后才重算。

use std::cell::RefCell;
use std::ops::Range;
use std::sync::Arc;

use unicode_segmentation::UnicodeSegmentation;

use crate::paste::image_placeholder_len;

/// 一段文字的显示宽度（列数），用 `unicode-width` 的规则：全角字符与多数 emoji
/// 占两列。
fn display_width(text: &str) -> usize {
    unicode_width::UnicodeWidthStr::width(text)
}

/// 可编辑的输入框，带一个能停在任意位置的光标。
///
/// `Clone` 克隆的是整份草稿——正文**和**光标——Ctrl+R 历史搜索取消时就是这样恢复
/// 快照的（`docs/input/history-search.md`）。
#[derive(Debug, Default, Clone)]
pub struct TextArea {
    text: String,
    /// 光标所在的字节偏移，永远落在字素边界上。
    cursor: usize,
    /// 当前宽度下的换行结果；宽度变了或正文变了就是 `None`。
    ///
    /// 用 `RefCell` 是因为渲染方只有 `&self`：`wrapped_rows_shared` 得在只读
    /// 借用下填缓存。
    rows: RefCell<Option<Rows>>,
    /// 上下移动想保住的目标列；任何横向移动都把它清掉。
    preferred_col: Option<usize>,
    /// 选区的锚点：按下鼠标或全选时的位置。`None` 表示没有选区；与 `cursor`
    /// 相同也等于没有（空选区）。拖动时锚点不动，`cursor` 跟着走。
    anchor: Option<usize>,
    /// 每次正文变化加一，给渲染方判断“我手里的行是不是过期的”。
    revision: u64,
}

/// 一次换行计算的产物，按键是算它时的宽度。
#[derive(Debug, Clone)]
struct Rows {
    width: u16,
    spans: Arc<[Range<usize>]>,
}

impl TextArea {
    /// 空输入框。
    #[must_use]
    pub fn new() -> Self {
        Self {
            text: String::new(),
            cursor: 0,
            rows: RefCell::new(None),
            preferred_col: None,
            anchor: None,
            revision: 0,
        }
    }

    /// 以 `text` 开张，光标停在末尾。
    #[must_use]
    pub fn from_text(text: &str) -> Self {
        Self {
            text: text.to_string(),
            cursor: text.len(),
            rows: RefCell::new(None),
            preferred_col: None,
            anchor: None,
            revision: 0,
        }
    }

    /// 当前正文。
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// 正文是不是空的。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// 光标所在的字节偏移。
    #[must_use]
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// 正文每次变化都会加一的版本号。
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.revision
    }

    // ===== 整段替换 =====

    /// 换掉整份草稿，光标落到末尾。
    pub fn set_text(&mut self, text: &str) {
        self.anchor = None;
        self.text.clear();
        self.text.push_str(text);
        self.cursor = self.text.len();
        self.invalidate();
    }

    /// 换掉整份草稿，并把光标放到 `cursor`（越界就夹到末尾、落在字素中间就回退到
    /// 该字素的起点）。给那些**不能**像 [`set_text`](Self::set_text) 那样把光标
    /// 甩到末尾的重写用——比如吸收开头 `!` 时正文少一个字节，光标该留在原地。
    pub fn set_text_with_cursor(&mut self, text: &str, cursor: usize) {
        self.anchor = None;
        self.text.clear();
        self.text.push_str(text);
        self.cursor = snap(&self.text, cursor);
        self.invalidate();
    }

    /// 只把光标放到 `cursor`，**不动正文**——整屏模式下鼠标点击落点用。落在字素
    /// 中间就回退到字素起点；正文没变，所以换行缓存仍然有效。
    ///
    /// 落点也取消选区：单击就是把选中的东西放掉、把光标放在这里。
    pub fn set_cursor(&mut self, cursor: usize) {
        self.cursor = snap(&self.text, cursor);
        self.preferred_col = None;
        self.anchor = None;
    }

    // ===== 选区 =====

    /// 当前选区（`anchor..cursor`，已按方向排好），空选区返回 `None`。
    #[must_use]
    pub fn selection(&self) -> Option<Range<usize>> {
        let anchor = self.anchor?;
        if anchor == self.cursor {
            return None;
        }
        Some(anchor.min(self.cursor)..anchor.max(self.cursor))
    }

    /// 全选：锚点在开头，光标在末尾——于是删除、输入都作用在整份草稿上。
    pub fn select_all(&mut self) {
        self.anchor = Some(0);
        self.cursor = self.text.len();
        self.preferred_col = None;
        self.invalidate();
    }

    /// 从当前光标处开始拉一个选区（按下鼠标时调用）；之后再
    /// [`extend_selection_to`](Self::extend_selection_to) 拖动。
    pub fn begin_selection(&mut self) {
        self.anchor = Some(self.cursor);
    }

    /// 把选区的另一端拖到 `focus`，锚点不动。没有锚点时从当前光标起算，
    /// 所以它也能当作“从光标选到这里”。
    pub fn extend_selection_to(&mut self, focus: usize) {
        self.anchor.get_or_insert(self.cursor);
        self.cursor = snap(&self.text, focus);
        self.preferred_col = None;
        self.invalidate();
    }

    /// 放掉选区，光标留在原处。
    pub fn clear_selection(&mut self) {
        if self.anchor.take().is_some() {
            self.invalidate();
        }
    }

    /// 如果有选区，删掉它并把光标放到选区开头。
    fn drop_selection(&mut self) -> bool {
        let Some(range) = self.selection() else {
            self.anchor = None;
            return false;
        };
        self.text.replace_range(range.clone(), "");
        self.cursor = range.start;
        self.anchor = None;
        self.preferred_col = None;
        self.invalidate();
        true
    }

    /// 清空草稿（斜杠命令吃掉输入之后）。
    pub fn clear(&mut self) {
        self.anchor = None;
        self.text.clear();
        self.cursor = 0;
        self.invalidate();
    }

    /// 取走草稿并复位成空——提交时用。
    pub fn take(&mut self) -> String {
        self.anchor = None;
        let text = std::mem::take(&mut self.text);
        self.cursor = 0;
        self.invalidate();
        text
    }

    /// 正文变了：换行缓存作废，记住的列也作废。
    fn invalidate(&mut self) {
        self.rows.replace(None);
        self.preferred_col = None;
        self.revision = self.revision.wrapping_add(1);
    }

    // ===== 在光标处编辑 =====

    /// 在光标处插入 `s`，光标落到它后面。有选区时先替换掉选区——于是
    /// 「全选 → 打字」就是整份重写。
    pub fn insert_str(&mut self, s: &str) {
        self.drop_selection();
        self.text.insert_str(self.cursor, s);
        self.cursor += s.len();
        self.invalidate();
    }

    /// 用 `with` 替换字节范围 `range`，光标落到插入内容之后。给“把输入的 `@token`
    /// 换成选中的文件路径”用（`docs/input/file-search.md`）——与
    /// [`insert_str`](Self::insert_str) 不同，它作用于任意一段，所以 `range` 必须
    /// 落在字符边界上（调用方直接给 `file_search::at_token` 的范围）。
    pub fn replace_range(&mut self, range: Range<usize>, with: &str) {
        self.anchor = None;
        let start = range.start;
        self.text.replace_range(range, with);
        self.cursor = start + with.len();
        self.invalidate();
    }

    /// 在光标处插入一个字符。
    pub fn insert_char(&mut self, c: char) {
        let mut buf = [0u8; 4];
        self.insert_str(c.encode_utf8(&mut buf));
    }

    /// 在光标处插入换行（Ctrl+J / Alt+Enter / Shift+Enter，会让输入框长高；
    /// `docs/input/shift-enter.md`）。
    pub fn insert_newline(&mut self) {
        self.insert_char('\n');
    }

    /// 删掉光标**前**一个字素（Backspace）。有选区时删掉选区；在开头时什么
    /// 也不做。
    pub fn delete_backward(&mut self) {
        if self.drop_selection() || self.cursor == 0 {
            return;
        }
        let before = self.before(self.cursor);
        self.text.replace_range(before..self.cursor, "");
        self.cursor = before;
        self.invalidate();
    }

    /// 删掉光标**处**的字素（Delete）。有选区时删掉选区；在末尾时什么也不做。
    pub fn delete_forward(&mut self) {
        if self.drop_selection() {
            return;
        }
        let after = self.after(self.cursor);
        if after == self.cursor {
            return;
        }
        self.text.replace_range(self.cursor..after, "");
        self.invalidate();
    }

    // ===== 横向移动 =====

    /// 左移一个字素。
    pub fn move_left(&mut self) {
        self.anchor = None;
        self.cursor = self.before(self.cursor);
        self.preferred_col = None;
    }

    /// 右移一个字素。
    pub fn move_right(&mut self) {
        self.anchor = None;
        self.cursor = self.after(self.cursor);
        self.preferred_col = None;
    }

    /// 移到当前**逻辑行**的开头（上一个 `'\n'` 之后，或者开头）。
    pub fn move_home(&mut self) {
        self.anchor = None;
        self.cursor = self.line_start(self.cursor);
        self.preferred_col = None;
    }

    /// 移到当前**逻辑行**的末尾（下一个 `'\n'` 之前，或者末尾）。
    pub fn move_end(&mut self) {
        self.anchor = None;
        self.cursor = self.line_end(self.cursor);
        self.preferred_col = None;
    }

    /// 移到上一个**词**的开头（[`prev_word_boundary`](Self::prev_word_boundary)）
    /// ——Alt+B / Ctrl+←。
    pub fn move_word_left(&mut self) {
        self.anchor = None;
        self.cursor = self.prev_word_boundary();
        self.preferred_col = None;
    }

    /// 移到下一个**词**的末尾（[`next_word_boundary`](Self::next_word_boundary)）
    /// ——Alt+F / Ctrl+→。
    pub fn move_word_right(&mut self) {
        self.anchor = None;
        self.cursor = self.next_word_boundary();
        self.preferred_col = None;
    }

    // ===== 词/行的落点查询（kill 键的目标） =====
    //
    // kill 键删的是**跨度**，而输入框必须在删之前把跨度撑大到躲开粘贴占位符
    // （`App::kill_span`，`docs/input/paste.md`），所以落点做成查询，由调用方
    // 取走范围自己删。

    /// 按词左移（或向前按词删）从光标能到的位置：上一个 readline 词的起点——词是
    /// 一串字母数字，所以 `foo/bar.txt` 是三个词。它前面的空白与标点会被跨过。
    ///
    /// 刻意用 readline 的“字母数字词”而不是 Unicode 分词：后者的“`.` 连接字母”
    /// 规则会让 `bar.txt` 成为一个停点，而终端肌肉记忆不接受。
    #[must_use]
    pub fn prev_word_boundary(&self) -> usize {
        let mut pos = self.cursor;
        while pos > 0 {
            let before = self.before(pos);
            if is_word(&self.text[before..pos]) {
                break;
            }
            pos = before;
        }
        while pos > 0 {
            let before = self.before(pos);
            if !is_word(&self.text[before..pos]) {
                break;
            }
            pos = before;
        }
        pos
    }

    /// 按词右移（或向后按词删）能到的位置：当前词或下一个词的末尾（Emacs 的
    /// `forward-word` 落点），前面只剩非词字符时到正文末尾。
    #[must_use]
    pub fn next_word_boundary(&self) -> usize {
        let mut pos = self.cursor;
        while pos < self.text.len() {
            let after = self.after(pos);
            if is_word(&self.text[pos..after]) {
                break;
            }
            pos = after;
        }
        while pos < self.text.len() {
            let after = self.after(pos);
            if !is_word(&self.text[pos..after]) {
                break;
            }
            pos = after;
        }
        pos
    }

    /// Ctrl+W 的 `unix-word-rubout` 从光标能到的位置：先退过空白（换行也算），再
    /// 退过那一整段非空白——shell 那种更粗的、按空白分界的词，于是 `bar.txt`
    /// 整个走，而 [`prev_word_boundary`](Self::prev_word_boundary) 会在点处停住。
    #[must_use]
    pub fn prev_unix_word_boundary(&self) -> usize {
        let mut pos = self.cursor;
        // 退过空白。
        while pos > 0 {
            let before = self.before(pos);
            if !self.text[before..pos].chars().all(char::is_whitespace) {
                break;
            }
            pos = before;
        }
        // 退过整段非空白。
        while pos > 0
            && !self.text[self.before(pos)..pos]
                .chars()
                .all(char::is_whitespace)
        {
            pos = self.before(pos);
        }
        pos
    }

    /// 光标所在逻辑行的开头——Ctrl+U 的删除目标。
    #[must_use]
    pub fn cursor_line_start(&self) -> usize {
        self.line_start(self.cursor)
    }

    /// Ctrl+K 的删除目标：光标所在逻辑行的末尾——但**恰好在**那个末尾时，删的是
    /// 那个 `'\n'` 本身（Emacs 的 `kill-line` 把两行并起来，而不是干等着什么都不
    /// 做）。正文末尾没有东西可删。
    #[must_use]
    pub fn cursor_kill_end(&self) -> usize {
        let end = self.line_end(self.cursor);
        if self.cursor == end && end < self.text.len() {
            end + 1 // 那一行后面的 `'\n'`
        } else {
            end
        }
    }

    // ===== 纵向移动 =====

    /// 上移一个**视觉**行（用渲染填好的换行缓存），保住目标列。缓存还没填时退回
    /// 逻辑行移动；已经在第一行则跳到开头。
    pub fn move_up(&mut self) {
        self.anchor = None;
        let Some(spans) = self.cached_rows() else {
            self.up_logical();
            return;
        };
        let row = row_at(&spans, self.cursor);
        let target = self.target_col(spans[row].start);
        if row == 0 {
            self.cursor = 0;
            self.preferred_col = None;
            return;
        }
        self.preferred_col.get_or_insert(target);
        let above = &spans[row - 1];
        let seat = self.seat_at_col(above.start, above.end, target);
        // 硬断开的词，两行的边界是**同一个字节**：夹到 `above.end` 会算出等于
        // 当前光标的落点，而目标列这时已经钉住，于是之后每一次 ↑ 都是空操作。
        // 所以真撞上时就往上一行里迈一个字素。
        self.cursor = if seat == self.cursor {
            self.before(seat)
        } else {
            seat
        };
    }

    /// 下移一个**视觉**行（见 [`move_up`](Self::move_up)）；已经在最后一行则跳到
    /// 末尾。
    pub fn move_down(&mut self) {
        self.anchor = None;
        let Some(spans) = self.cached_rows() else {
            self.down_logical();
            return;
        };
        let row = row_at(&spans, self.cursor);
        let target = self.target_col(spans[row].start);
        let Some(below) = spans.get(row + 1) else {
            self.cursor = self.text.len();
            self.preferred_col = None;
            return;
        };
        self.preferred_col.get_or_insert(target);
        self.cursor = self.seat_at_col(below.start, below.end, target);
    }

    /// 缓存冷时的上移：按逻辑行走。
    fn up_logical(&mut self) {
        let Some(newline) = self.text[..self.cursor].rfind('\n') else {
            self.cursor = 0;
            self.preferred_col = None;
            return;
        };
        let target = self.target_col(self.line_start(self.cursor));
        self.preferred_col.get_or_insert(target);
        let start = self.text[..newline].rfind('\n').map_or(0, |at| at + 1);
        self.cursor = self.seat_at_col(start, newline, target);
    }

    /// 缓存冷时的下移：按逻辑行走。
    fn down_logical(&mut self) {
        let Some(newline) = self.text[self.cursor..]
            .find('\n')
            .map(|at| at + self.cursor)
        else {
            self.cursor = self.text.len();
            self.preferred_col = None;
            return;
        };
        let target = self.target_col(self.line_start(self.cursor));
        self.preferred_col.get_or_insert(target);
        let start = newline + 1;
        let end = self.text[start..]
            .find('\n')
            .map_or(self.text.len(), |at| at + start);
        self.cursor = self.seat_at_col(start, end, target);
    }

    /// 纵向移动想落到的列：记住的目标列，否则就是光标此刻的列。
    fn target_col(&self, row_start: usize) -> usize {
        self.preferred_col
            .unwrap_or_else(|| display_width(&self.text[row_start..self.cursor]))
    }

    /// `[start, end)` 里显示列第一次超过 `target_col` 的字节位置；这一行比那短时
    /// 就是 `end`。
    fn seat_at_col(&self, start: usize, end: usize, target_col: usize) -> usize {
        let mut filled = 0;
        for (offset, grapheme) in self.text[start..end].grapheme_indices(true) {
            let width = display_width(grapheme);
            if filled + width > target_col {
                return start + offset;
            }
            filled += width;
        }
        end
    }

    fn line_start(&self, pos: usize) -> usize {
        self.text[..pos].rfind('\n').map_or(0, |at| at + 1)
    }

    fn line_end(&self, pos: usize) -> usize {
        self.text[pos..]
            .find('\n')
            .map_or(self.text.len(), |at| at + pos)
    }

    // ===== 字素步进 =====

    /// `pos` 前一个字素边界（在开头时就是 0）。
    fn before(&self, pos: usize) -> usize {
        before_grapheme(&self.text, pos)
    }

    /// `pos` 后一个字素边界（在末尾时就是 `len`）。
    fn after(&self, pos: usize) -> usize {
        after_grapheme(&self.text, pos)
    }

    // ===== 换行几何（按宽度参数化） =====

    /// `width` 下的各个视觉行范围，**与缓存共享同一份数据**：克隆一个 `Arc` 是
    /// O(1)，一帧里几个读者借同一块内存，而不是各自把整个 `Vec<Range>` 拷一遍
    /// （`docs/architecture/input-latency.md` 的第二条）。只有宽度变了或者编辑过
    /// 才重算。每个范围都是一个视觉行显示的字节切片。
    #[must_use]
    pub fn wrapped_rows_shared(&self, width: u16) -> Arc<[Range<usize>]> {
        let mut cache = self.rows.borrow_mut();
        if cache.as_ref().is_none_or(|rows| rows.width != width) {
            *cache = Some(Rows {
                width,
                spans: Arc::from(wrap_rows(&self.text, width)),
            });
        }
        cache.as_ref().expect("刚填进去的缓存").spans.clone()
    }

    /// [`wrapped_rows_shared`](Self::wrapped_rows_shared) 的 `Vec` 版本——渲染方
    /// 的 `InputBox` 存的就是这个形状，测试也照它断言。热路径请用共享版。
    #[must_use]
    pub fn wrapped_rows(&self, width: u16) -> Vec<Range<usize>> {
        self.wrapped_rows_shared(width).to_vec()
    }

    /// 读缓存而**不**重算——缓存是冷的时候（一次编辑到下一次渲染之间）为 `None`。
    /// 纵向移动靠它，所以永远不需要知道终端有多宽。
    fn cached_rows(&self) -> Option<Arc<[Range<usize>]>> {
        self.rows.borrow().as_ref().map(|rows| rows.spans.clone())
    }

    /// `width` 下每一行显示的文本（渲染用）。
    #[must_use]
    pub fn display_rows(&self, width: u16) -> Vec<String> {
        self.wrapped_rows_shared(width)
            .iter()
            .map(|span| self.text[span.clone()].to_string())
            .collect()
    }

    /// 输入框在 `width` 下占几个视觉行（至少一个）。
    #[must_use]
    pub fn row_count(&self, width: u16) -> usize {
        self.wrapped_rows_shared(width).len().max(1)
    }

    /// 光标在 `width` 下的 `(视觉行, 显示列)`。
    ///
    /// 行取“起点不晚于光标的最后一个视觉行”，所以落在换行点上的光标显示在下一行
    /// 的开头；列是到光标为止的显示宽度——被换行正好填满的那一行末尾就是 `width`
    /// 本身。调用方都会在文本宽度之外留一格给光标，所以光标总有属于自己的一格，也
    /// 就不需要在下面再垫一个空行（`ui::layout::text_field_width`、
    /// `docs/input/textarea.md`）。
    #[must_use]
    pub fn cursor_row_col(&self, width: u16) -> (usize, usize) {
        let spans = self.wrapped_rows_shared(width);
        let row = row_at(&spans, self.cursor);
        let span = &spans[row];
        let end = self.cursor.min(span.end);
        (row, display_width(&self.text[span.start..end]))
    }
}

/// 把 `cursor` 夹进 `[0, len]` 并退到字素边界上。
fn snap(text: &str, cursor: usize) -> usize {
    let mut pos = cursor.min(text.len());
    while pos > 0 && !text.is_char_boundary(pos) {
        pos -= 1;
    }
    let mut grapheme = unicode_segmentation::GraphemeCursor::new(pos, text.len(), true);
    if !matches!(grapheme.is_boundary(text, 0), Ok(true)) {
        pos = before_grapheme(text, pos);
    }
    pos
}

/// 起点不晚于 `pos` 的最后一个行下标（一个都没有时是 0）。
fn row_at(spans: &[Range<usize>], pos: usize) -> usize {
    spans
        .iter()
        .rposition(|span| span.start <= pos)
        .unwrap_or(0)
}

/// 这个字素算不算 readline 的词（含字母数字）——按词移动与按词删除在词之间跳的
/// 就是它。
fn is_word(grapheme: &str) -> bool {
    grapheme.chars().any(char::is_alphanumeric)
}

/// `pos` 前一个字素边界（在开头时就是 0）；分词器给不出结果时退一个字节。
fn before_grapheme(text: &str, pos: usize) -> usize {
    if pos == 0 {
        return 0;
    }
    let mut grapheme = unicode_segmentation::GraphemeCursor::new(pos, text.len(), true);
    match grapheme.prev_boundary(text, 0) {
        Ok(Some(boundary)) => boundary,
        _ => pos.saturating_sub(1),
    }
}

/// `pos` 后一个字素边界（在末尾时就是 `text.len()`）。
fn after_grapheme(text: &str, pos: usize) -> usize {
    if pos >= text.len() {
        return text.len();
    }
    let mut grapheme = unicode_segmentation::GraphemeCursor::new(pos, text.len(), true);
    match grapheme.next_boundary(text, 0) {
        Ok(Some(boundary)) => boundary,
        _ => (pos + 1).min(text.len()),
    }
}

/// 把 `text` 贪心换行到 `width` 列，返回每个视觉行显示的**字节范围**。
///
/// 按 `'\n'` 分段（空逻辑行就是空范围），保留用户敲下的每一个字符（包括空格），
/// 在软断点吃掉那一串空格，超长的词与前后的空格串按字素硬断，于是没有一行比
/// `width` 宽（除非单个字素本身就比整个字段宽）。`width == 0` 表示不换行，只按
/// `'\n'` 切。
///
/// 永远至少返回一个范围（空草稿也是一行空行）。恰好占满 `width` 的行**不**在后面
/// 补一个空行：它末尾的光标停在列 `width`，也就是调用方在文本宽度之外留的那一格
/// ——这也正是“正好会落进最后一列的词要换到下一行”的原因。在下面垫一个空行，会被
/// 读成用户没敲过的换行（`docs/input/textarea.md`）。
fn wrap_rows(text: &str, width: u16) -> Vec<Range<usize>> {
    let mut spans = Vec::new();
    let mut line_start = 0;
    loop {
        let newline = text[line_start..].find('\n');
        let line_end = newline.map_or(text.len(), |at| at + line_start);
        Wrap::of(text, width, &mut spans).line(line_start..line_end);
        match newline {
            Some(at) => line_start += at + 1,
            None => break,
        }
    }
    spans
}

/// 一个逻辑行的换行过程：当前行从哪开始、到哪结束、已经排了多少列、这一行上是否
/// 还什么都没放，以及一个等着的词间空格。
///
/// 状态放在结构体里，是因为“放一个词”要同时改其中四项——原来那版把它们当成五个
/// `&mut` 参数一路传下去，读起来像在追信号线。
struct Wrap<'a> {
    text: &'a str,
    width: usize,
    spans: &'a mut Vec<Range<usize>>,
    /// 当前行的起点。
    start: usize,
    /// 当前行已排到的位置（显示内容的末尾）。
    end: usize,
    /// 当前行已占的列数。
    col: usize,
    /// 当前行还什么都没放。
    empty: bool,
    /// 等着的词间空格：放得下就补在这一行上，放不下就被这次换行吃掉。
    waiting: Option<Range<usize>>,
}

impl<'a> Wrap<'a> {
    fn of(text: &'a str, width: u16, spans: &'a mut Vec<Range<usize>>) -> Self {
        Self {
            text,
            width: usize::from(width),
            spans,
            start: 0,
            end: 0,
            col: 0,
            empty: true,
            waiting: None,
        }
    }

    /// 换行一个不含 `'\n'` 的逻辑行，把它的视觉行追加进 `spans`。
    fn line(mut self, seg: Range<usize>) {
        if self.width == 0 || seg.is_empty() {
            self.spans.push(seg);
            return;
        }
        self.start = seg.start;
        self.end = seg.start;

        let mut first = true;
        for unit in units(self.text, seg.clone()) {
            match unit {
                Unit::Space(span) => {
                    if self.empty && first {
                        // 首行开头的缩进：照常显示，也像词一样参与换行（空格是
                        // 一列宽的字素），免得它自己撑爆一行。
                        self.place(span);
                    } else if self.empty {
                        // 换行后落在行首的空格：被这次换行吃掉，不显示。
                        self.start = span.end;
                        self.end = span.end;
                    } else {
                        self.waiting = Some(span);
                    }
                    first = false;
                }
                word => {
                    first = false;
                    let range = word.range();
                    let word_width = display_width(&self.text[range.clone()]);
                    let gap_width = self
                        .waiting
                        .as_ref()
                        .map_or(0, |gap| display_width(&self.text[gap.clone()]));
                    if !self.empty && self.col + gap_width + word_width > self.width {
                        // 在这个词前面断：等着的空格被这次换行吃掉。
                        self.spans.push(self.start..self.end);
                        self.start = range.start;
                        self.end = range.start;
                        self.col = 0;
                        self.empty = true;
                        self.waiting = None;
                    } else if let Some(gap) = self.waiting.take() {
                        // 空格放得下，补在这个词前面。
                        self.end = gap.end;
                        self.col += gap_width;
                    }
                    self.place(range);
                }
            }
        }
        if let Some(gap) = self.waiting.take() {
            // 行尾的空格照常显示（光标跟在空格后面才看得见），也像词一样换行，
            // 好让光标列不越出字段。
            self.place(gap);
        }
        self.spans.push(self.start..self.end);
    }

    /// 把一段文字放到当前行上；比整行还宽时按字素硬断。
    fn place(&mut self, range: Range<usize>) {
        let width = display_width(&self.text[range.clone()]);
        if self.col + width <= self.width {
            self.end = range.end;
            self.col += width;
            self.empty = false;
            return;
        }
        for (offset, grapheme) in self.text[range.clone()].grapheme_indices(true) {
            let at = range.start + offset;
            let grapheme_width = display_width(grapheme);
            if !self.empty && self.col + grapheme_width > self.width {
                self.spans.push(self.start..self.end);
                self.start = at;
                self.end = at;
                self.col = 0;
                self.empty = true;
            }
            self.end = at + grapheme.len();
            self.col += grapheme_width;
            self.empty = false;
        }
    }
}

/// 排版器放置的一个单位。
enum Unit {
    /// 一串 ASCII 空格——软换行唯一允许吃掉的东西。
    Space(Range<usize>),
    /// 单个**宽**字素（汉字、全角形式、emoji）：自成一体，于是一句中文在字与字
    /// 之间断开，而不是整句挪到下一行、把本行剩下的列空着
    /// （`docs/input/textarea.md`）。
    Wide(Range<usize>),
    /// `[Image #N]` 占位符：永远不拆——它指代一张粘贴的图，断成 `[Image` / `#N]`
    /// 两行会被读成两个不同的词。只有比整个字段还宽时才硬断，因为那时也没有别的
    /// 办法。
    Placeholder(Range<usize>),
    /// 其余连续的一段——一个拉丁词、一段连着的标点——整体放置。
    Word(Range<usize>),
}

impl Unit {
    fn range(&self) -> Range<usize> {
        match self {
            Self::Space(range)
            | Self::Wide(range)
            | Self::Placeholder(range)
            | Self::Word(range) => range.clone(),
        }
    }
}

/// 把 `seg` 切成排版器要放置的那些单位。
///
/// 三种形状，因为终端一行的断点并不只有空格：[`Unit::Space`]、
/// [`Unit::Wide`]、[`Unit::Placeholder`]，剩下的攒成 [`Unit::Word`]。
fn units(text: &str, seg: Range<usize>) -> Vec<Unit> {
    let mut out = Vec::new();
    let mut at = seg.start;
    // 攒着的那段拉丁词从哪里开始。
    let mut word_from = seg.start;

    /// 把攒着的词冲出去。
    fn flush(out: &mut Vec<Unit>, from: usize, to: usize) {
        if from < to {
            out.push(Unit::Word(from..to));
        }
    }

    while at < seg.end {
        let rest = &text[at..seg.end];
        if rest.starts_with(' ') {
            flush(&mut out, word_from, at);
            let run = rest.bytes().take_while(|byte| *byte == b' ').count();
            out.push(Unit::Space(at..at + run));
            at += run;
            word_from = at;
            continue;
        }
        if let Some(len) = image_placeholder_len(rest) {
            flush(&mut out, word_from, at);
            out.push(Unit::Placeholder(at..at + len));
            at += len;
            word_from = at;
            continue;
        }
        let grapheme = rest.graphemes(true).next().expect("开头一定有个字素");
        if display_width(grapheme) > 1 {
            flush(&mut out, word_from, at);
            out.push(Unit::Wide(at..at + grapheme.len()));
            at += grapheme.len();
            word_from = at;
            continue;
        }
        at += grapheme.len();
    }
    flush(&mut out, word_from, seg.end);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `width` 下每一行显示的文本。
    fn rows(area: &TextArea, width: u16) -> Vec<String> {
        area.display_rows(width)
    }

    /// 正文为 `text`、光标明确停在字节 `cursor` 的输入框。
    fn at(text: &str, cursor: usize) -> TextArea {
        let mut area = TextArea::from_text(text);
        area.cursor = cursor;
        area
    }

    // ===== 在光标处编辑 =====

    #[test]
    fn insert_char_inserts_at_the_cursor_not_the_end() {
        let mut area = at("ac", 1);
        area.insert_char('b');
        assert_eq!(area.text(), "abc");
        assert_eq!(area.cursor(), 2, "光标越过插入的字符");
    }

    #[test]
    fn set_text_with_cursor_seats_the_cursor_where_asked() {
        let mut area = TextArea::from_text("old");
        area.set_text_with_cursor("hello", 2);
        assert_eq!(area.text(), "hello");
        assert_eq!(area.cursor(), 2);
    }

    #[test]
    fn set_text_with_cursor_clamps_past_the_end() {
        let mut area = TextArea::new();
        area.set_text_with_cursor("hi", 99);
        assert_eq!(area.cursor(), 2);
    }

    #[test]
    fn set_text_with_cursor_snaps_inside_a_grapheme_to_its_start() {
        // 字节 1 落在那个四字节 emoji 里面：光标必须落在字素边界上，于是退回
        // 这个字素的起点。
        let mut area = TextArea::new();
        area.set_text_with_cursor("🦀ab", 1);
        assert_eq!(area.cursor(), 0);
    }

    #[test]
    fn insert_str_advances_the_cursor() {
        let mut area = at("()", 1);
        area.insert_str("xy");
        assert_eq!(area.text(), "(xy)");
        assert_eq!(area.cursor(), 3);
    }

    #[test]
    fn replace_range_splices_and_seats_the_cursor_after() {
        let mut area = at("see @al here", 7);
        area.replace_range(4..7, "alpha.txt");
        assert_eq!(area.text(), "see alpha.txt here");
        assert_eq!(area.cursor(), 4 + "alpha.txt".len());
    }

    #[test]
    fn backspace_deletes_the_grapheme_before_the_cursor() {
        let mut area = at("abc", 2);
        area.delete_backward();
        assert_eq!(area.text(), "ac");
        assert_eq!(area.cursor(), 1);
    }

    #[test]
    fn backspace_at_the_start_is_a_no_op() {
        let mut area = at("abc", 0);
        area.delete_backward();
        assert_eq!(area.text(), "abc");
        assert_eq!(area.cursor(), 0);
    }

    #[test]
    fn delete_forward_removes_the_grapheme_at_the_cursor() {
        let mut area = at("abc", 1);
        area.delete_forward();
        assert_eq!(area.text(), "ac");
        assert_eq!(area.cursor(), 1, "向后删时光标不动");
    }

    #[test]
    fn delete_forward_at_the_end_is_a_no_op() {
        let mut area = at("abc", 3);
        area.delete_forward();
        assert_eq!(area.text(), "abc");
    }

    #[test]
    fn backspace_deletes_a_whole_grapheme_cluster() {
        // `e` 加组合尖音是一个字素：两个字节一起去。
        let mut area = TextArea::from_text("e\u{0301}");
        area.delete_backward();
        assert_eq!(area.text(), "");
    }

    #[test]
    fn take_returns_the_text_and_resets() {
        let mut area = at("hello", 5);
        assert_eq!(area.take(), "hello");
        assert!(area.is_empty());
        assert_eq!(area.cursor(), 0);
    }

    // ===== 横向移动 =====

    #[test]
    fn left_and_right_move_by_grapheme() {
        let mut area = at("abc", 1);
        area.move_right();
        assert_eq!(area.cursor(), 2);
        area.move_left();
        area.move_left();
        assert_eq!(area.cursor(), 0);
        area.move_left();
        assert_eq!(area.cursor(), 0, "在开头饱和");
    }

    #[test]
    fn right_moves_over_a_wide_grapheme_in_one_step() {
        let mut area = at("世x", 0);
        area.move_right();
        assert_eq!(area.cursor(), 3, "整个宽字素一次跨过");
    }

    #[test]
    fn home_and_end_go_to_logical_line_bounds() {
        let mut area = at("ab\ncd", 4);
        area.move_home();
        assert_eq!(area.cursor(), 3);
        area.move_end();
        assert_eq!(area.cursor(), 5);
    }

    // ===== 换行：字节范围 =====

    #[test]
    fn wrap_breaks_on_word_boundaries_and_consumes_the_space() {
        let area = TextArea::from_text("hello world");
        assert_eq!(rows(&area, 5), vec!["hello", "world"]);
        assert_eq!(
            area.wrapped_rows(5),
            vec![0..5, 6..11],
            "断点处的空格被吃掉"
        );
    }

    #[test]
    fn wrap_keeps_text_that_fits_on_one_row() {
        let area = TextArea::from_text("hello world");
        assert_eq!(rows(&area, 12), vec!["hello world"]);
    }

    #[test]
    fn wrap_hard_breaks_a_word_longer_than_the_width() {
        let area = TextArea::from_text("abcdefg");
        assert_eq!(rows(&area, 3), vec!["abc", "def", "g"]);
    }

    #[test]
    fn wrap_honours_newlines_and_blank_lines() {
        let area = TextArea::from_text("a\n\nb");
        assert_eq!(rows(&area, 10), vec!["a", "", "b"]);
        assert_eq!(area.wrapped_rows(10), vec![0..1, 2..2, 3..4]);
    }

    #[test]
    fn wrap_of_empty_text_is_one_empty_row() {
        let area = TextArea::new();
        assert_eq!(area.wrapped_rows(10), vec![0..0]);
        assert_eq!(area.row_count(10), 1);
    }

    #[test]
    fn wrap_preserves_runs_of_spaces_unlike_message_wrapping() {
        let area = TextArea::from_text("a  b");
        assert_eq!(rows(&area, 10), vec!["a  b"]);
    }

    #[test]
    fn wrap_measures_wide_chars_as_two_columns() {
        let area = TextArea::from_text("你好世界");
        assert_eq!(rows(&area, 4), vec!["你好", "世界"]);
    }

    #[test]
    fn wrap_breaks_a_cjk_sentence_between_its_characters() {
        let area = TextArea::from_text("项目的支持地址保留");
        assert_eq!(rows(&area, 8), vec!["项目的支", "持地址保", "留"]);
        let area = TextArea::from_text("这是email、爱发电");
        assert_eq!(
            rows(&area, 10),
            vec!["这是email", "、爱发电"],
            "断点前的行填满，不是放弃"
        );
    }

    #[test]
    fn wrap_never_splits_an_image_placeholder() {
        let area = TextArea::from_text("看看这个 [Image #1] 吧");
        assert_eq!(rows(&area, 13), vec!["看看这个", "[Image #1] 吧"]);
        // 比整个字段还宽时才硬断。
        let area = TextArea::from_text("[Image #12]");
        assert_eq!(rows(&area, 6), vec!["[Image", " #12]"]);
    }

    #[test]
    fn wrap_with_zero_width_only_splits_on_newlines() {
        let area = TextArea::from_text("a b\nc");
        assert_eq!(rows(&area, 0), vec!["a b", "c"]);
    }

    #[test]
    fn trailing_spaces_wrap_instead_of_overflowing_the_row() {
        let area = TextArea::from_text("hi     ");
        assert_eq!(rows(&area, 5), vec!["hi   ", "  "]);
        assert_eq!(area.wrapped_rows(5), vec![0..5, 5..7], "每个字节都覆盖到");
        assert_eq!(area.cursor_row_col(5), (1, 2), "列不越出宽度");
    }

    #[test]
    fn leading_indentation_wider_than_the_width_hard_breaks() {
        let area = TextArea::from_text("    a");
        assert_eq!(rows(&area, 2), vec!["  ", "  ", "a"]);
    }

    #[test]
    fn trailing_spaces_after_wide_chars_wrap_too() {
        let area = TextArea::from_text("世界  ");
        assert_eq!(rows(&area, 4), vec!["世界", "  "]);
        assert_eq!(area.cursor_row_col(4), (1, 2));
    }

    // ===== 光标 <-> (行, 列) =====

    #[test]
    fn cursor_row_col_maps_through_a_soft_wrap() {
        let area = at("hello world", 6);
        assert_eq!(area.cursor_row_col(5), (1, 0), "换行后那一行的开头");
        let area = at("hello world", 5);
        assert_eq!(area.cursor_row_col(5), (0, 5), "留给光标的那一格");
    }

    #[test]
    fn cursor_row_col_at_the_end_of_a_short_row() {
        let area = at("abc def", 3);
        assert_eq!(area.wrapped_rows(5), vec![0..3, 4..7]);
        assert_eq!(area.cursor_row_col(5), (0, 3));
    }

    #[test]
    fn the_end_of_a_full_line_before_a_newline_keeps_its_row() {
        let area = at("abcde\nfg", 5);
        assert_eq!(area.wrapped_rows(5), vec![0..5, 6..8]);
        assert_eq!(area.cursor_row_col(5), (0, 5));
    }

    #[test]
    fn vertical_motion_from_the_reserved_column_aims_for_that_column() {
        let mut area = at("abcde fgh ijklm", 5);
        assert_eq!(area.wrapped_rows(5), vec![0..5, 6..9, 10..15]);
        assert_eq!(area.cursor_row_col(5), (0, 5));
        area.move_down();
        assert_eq!(area.cursor_row_col(5), (1, 3), "夹到短行的末尾");
        area.move_down();
        assert_eq!(area.cursor_row_col(5), (2, 5), "目标列回来了");
        area.move_up();
        assert_eq!(area.cursor_row_col(5), (1, 3));
        area.move_up();
        assert_eq!(area.cursor_row_col(5), (0, 5));
    }

    #[test]
    fn cursor_row_col_at_the_very_end() {
        let area = at("hello world", 11);
        assert_eq!(area.cursor_row_col(5), (1, 5));
    }

    #[test]
    fn a_full_last_row_keeps_the_cursor_on_it_in_the_reserved_column() {
        let area = TextArea::from_text("abcde");
        assert_eq!(area.wrapped_rows(5), vec![0..5]);
        assert_eq!(area.row_count(5), 1, "输入框为文本长高，不为光标长高");
        assert_eq!(area.cursor_row_col(5), (0, 5));
    }

    #[test]
    fn a_trailing_space_run_ending_exactly_at_the_width_stays_one_row() {
        let area = TextArea::from_text("hi   ");
        assert_eq!(area.wrapped_rows(5), vec![0..5]);
        assert_eq!(area.cursor_row_col(5), (0, 5));
    }

    #[test]
    fn text_ending_in_a_newline_has_its_empty_last_row() {
        let area = TextArea::from_text("abcde\nab");
        assert_eq!(area.wrapped_rows(5), vec![0..5, 6..8]);
        let area = TextArea::from_text("abcde\n");
        assert_eq!(area.wrapped_rows(5), vec![0..5, 6..6], "那个空行是真的");
    }

    #[test]
    fn cursor_row_col_at_the_end_of_a_full_last_line_of_multi_line_text() {
        let area = at("ab\nabcde", 8);
        assert_eq!(area.wrapped_rows(5), vec![0..2, 3..8]);
        assert_eq!(area.cursor_row_col(5), (1, 5));
    }

    // ===== 跨视觉行的纵向移动（缓存已热） =====

    #[test]
    fn down_and_up_cross_wrapped_visual_rows() {
        let mut area = at("hello world", 2);
        let _ = area.wrapped_rows(5);
        area.move_down();
        assert_eq!(area.cursor_row_col(5), (1, 2));
        area.move_up();
        assert_eq!(area.cursor_row_col(5), (0, 2), "目标列被保住");
    }

    #[test]
    fn down_preserves_the_preferred_column_across_a_short_row() {
        let mut area = at("aaaaa\nb\nccccc", 3);
        let _ = area.wrapped_rows(5);
        area.move_down();
        assert_eq!(area.cursor_row_col(5), (1, 1));
        area.move_down();
        assert_eq!(area.cursor_row_col(5), (2, 3), "目标列 3 回来了");
    }

    #[test]
    fn up_from_the_first_row_snaps_to_the_start() {
        let mut area = at("hello world", 2);
        let _ = area.wrapped_rows(5);
        area.move_up();
        assert_eq!(area.cursor(), 0);
    }

    #[test]
    fn down_from_the_last_row_snaps_to_the_end() {
        let mut area = at("hello world", 8);
        let _ = area.wrapped_rows(5);
        area.move_down();
        assert_eq!(area.cursor(), 11);
    }

    #[test]
    fn down_from_a_full_last_row_lands_in_its_reserved_column() {
        let mut area = at("abcdefghij", 7);
        let _ = area.wrapped_rows(5);
        area.move_down();
        assert_eq!(area.cursor(), 10);
        assert_eq!(area.cursor_row_col(5), (1, 5), "留给光标的那一格");
    }

    #[test]
    fn a_horizontal_move_resets_the_preferred_column() {
        let mut area = at("aaaaa\nbb\nccccc", 3);
        let _ = area.wrapped_rows(5);
        area.move_down();
        assert_eq!(area.cursor_row_col(5), (1, 2));
        area.move_left();
        area.move_down();
        assert_eq!(area.cursor_row_col(5), (2, 1), "瞄准当前列，不是旧的 3");
    }

    // ===== 缓存冷时的纵向移动（退回逻辑行） =====

    #[test]
    fn vertical_motion_falls_back_to_logical_lines_when_cold() {
        let mut area = at("abc\nxyz", 6);
        area.move_up();
        assert_eq!(area.cursor(), 2);
        area.move_down();
        assert_eq!(area.cursor(), 6);
    }

    #[test]
    fn an_edit_invalidates_the_wrap_cache() {
        let mut area = TextArea::from_text("hello world");
        assert_eq!(area.wrapped_rows(5), vec![0..5, 6..11]);
        area.set_text("hi");
        assert_eq!(area.wrapped_rows(5), vec![0..2], "编辑之后重新换行");
    }

    // ===== 按词移动 =====

    #[test]
    fn word_left_goes_to_the_start_of_the_previous_word() {
        let mut area = at("foo bar", 7);
        area.move_word_left();
        assert_eq!(area.cursor(), 4);
        area.move_word_left();
        assert_eq!(area.cursor(), 0);
        area.move_word_left();
        assert_eq!(area.cursor(), 0, "在开头饱和");
    }

    #[test]
    fn word_left_from_inside_a_word_goes_to_its_start() {
        let mut area = at("hello", 3);
        area.move_word_left();
        assert_eq!(area.cursor(), 0);
    }

    #[test]
    fn word_left_stops_at_punctuation_separated_words() {
        let mut area = at("foo/bar.txt", 11);
        area.move_word_left();
        assert_eq!(area.cursor(), 8);
        area.move_word_left();
        assert_eq!(area.cursor(), 4);
        area.move_word_left();
        assert_eq!(area.cursor(), 0);
    }

    #[test]
    fn word_right_goes_to_the_end_of_the_next_word() {
        let mut area = at("foo bar", 0);
        area.move_word_right();
        assert_eq!(area.cursor(), 3);
        area.move_word_right();
        assert_eq!(area.cursor(), 7);
        area.move_word_right();
        assert_eq!(area.cursor(), 7, "在末尾饱和");
    }

    #[test]
    fn word_right_from_inside_a_word_goes_to_its_end() {
        let mut area = at("hello world", 2);
        area.move_word_right();
        assert_eq!(area.cursor(), 5);
    }

    #[test]
    fn word_right_with_only_punctuation_ahead_goes_to_the_end() {
        let mut area = at("foo //", 3);
        area.move_word_right();
        assert_eq!(area.cursor(), 6);
    }

    #[test]
    fn word_motion_crosses_newlines() {
        let mut area = at("ab\ncd", 5);
        area.move_word_left();
        assert_eq!(area.cursor(), 3);
        area.move_word_left();
        assert_eq!(area.cursor(), 0);
        area.move_word_right();
        assert_eq!(area.cursor(), 2);
    }

    #[test]
    fn word_motion_resets_the_preferred_column() {
        let mut area = at("aaaaa\nbb\nccccc", 3);
        let _ = area.wrapped_rows(5);
        area.move_down();
        area.move_word_left();
        area.move_down();
        assert_eq!(area.cursor_row_col(5), (2, 0), "瞄准当前列");
    }

    // ===== 词/行落点查询（kill 键的目标） =====

    #[test]
    fn prev_word_boundary_is_where_word_left_would_go() {
        let area = at("foo bar ", 8);
        assert_eq!(area.prev_word_boundary(), 4);
    }

    #[test]
    fn next_word_boundary_is_where_word_right_would_go() {
        let area = at("foo bar", 3);
        assert_eq!(area.next_word_boundary(), 7);
    }

    #[test]
    fn prev_unix_word_boundary_is_whitespace_delimited() {
        let area = at("foo bar.txt ", 12);
        assert_eq!(area.prev_unix_word_boundary(), 4);
        assert_eq!(area.prev_word_boundary(), 8, "按词删在点处停住");
    }

    #[test]
    fn prev_unix_word_boundary_crosses_a_newline_like_whitespace() {
        let area = at("ab\ncd", 3);
        assert_eq!(area.prev_unix_word_boundary(), 0);
    }

    #[test]
    fn cursor_line_start_is_the_logical_line_start() {
        assert_eq!(at("ab\ncd", 4).cursor_line_start(), 3);
        assert_eq!(at("hello", 3).cursor_line_start(), 0);
    }

    #[test]
    fn cursor_kill_end_is_the_logical_line_end() {
        assert_eq!(at("ab\ncd", 1).cursor_kill_end(), 2, "到换行为止，不越过");
    }

    #[test]
    fn cursor_kill_end_at_a_line_end_takes_the_newline() {
        assert_eq!(at("ab\ncd", 2).cursor_kill_end(), 3);
        assert_eq!(at("ab\ncd", 5).cursor_kill_end(), 5, "末尾没有可删的");
    }

    #[test]
    fn move_up_from_an_abutting_row_boundary_still_moves() {
        // 硬断开的词，两行边界是同一个字节：`abcdefghijklmno` 在宽度 5 下换成
        // [0..5, 5..10, 10..15]。光标停在边界字节上、目标列又钉在上一行的末尾时，
        // 算出的“上一行位置”等于自己，于是之后每一次 ↑ 都成了空操作。
        let mut area = at("abcdefghijklmno", 15);
        let _ = area.wrapped_rows(5);
        area.move_up();
        assert_eq!(area.cursor(), 10);
        area.move_up();
        assert_ne!(area.cursor(), 10, "↑ 必须离开边界");
        assert!(area.cursor() < 10, "而且继续往上");
    }

    #[test]
    fn set_cursor_seats_a_mouse_click_without_touching_the_text() {
        let mut area = TextArea::from_text("hello world");
        area.set_cursor(5);
        assert_eq!(area.cursor(), 5);
        area.insert_str("X");
        assert_eq!(area.text(), "helloX world");
        area.set_cursor(usize::MAX);
        assert_eq!(area.cursor(), area.text().len());
        let mut wide = TextArea::from_text("aé b");
        wide.set_cursor(2);
        assert!(wide.text().is_char_boundary(wide.cursor()));
    }

    #[test]
    fn wrapped_rows_shared_reuses_one_cache_instead_of_copying_it() {
        // `docs/architecture/input-latency.md` 的第二条：一次渲染里问四到六次，
        // 每次都会把整个 `Vec<Range>` 拷一遍。热缓存必须交出**同一块**内存；
        // 编辑之后换成另一块。
        let mut area = TextArea::from_text("a long line that wraps\nand another");
        let first = area.wrapped_rows_shared(5);
        let second = area.wrapped_rows_shared(5);
        assert!(
            Arc::ptr_eq(&first, &second),
            "热的换行缓存必须被共享，而不是重建或拷贝"
        );
        assert_eq!(&*first, area.wrapped_rows(5).as_slice());
        area.insert_str("X");
        let after = area.wrapped_rows_shared(5);
        assert!(!Arc::ptr_eq(&first, &after), "编辑必须让共享缓存失效");
    }

    #[test]
    fn the_render_helpers_read_the_shared_wrap_cache() {
        let area = TextArea::from_text("hello wrapped world");
        let shared = area.wrapped_rows_shared(6);
        assert_eq!(area.row_count(6), shared.len().max(1));
        assert_eq!(area.display_rows(6).len(), shared.len());
        let (row, col) = area.cursor_row_col(6);
        assert!(row < shared.len());
        assert!(col <= 6);
    }

    #[test]
    fn the_revision_advances_on_every_edit_and_not_on_motion() {
        let mut area = TextArea::from_text("abc");
        let start = area.revision();
        area.move_left();
        area.set_cursor(1);
        assert_eq!(area.revision(), start, "移动不产生新版本");
        area.insert_char('x');
        assert_eq!(area.revision(), start + 1);
        area.delete_backward();
        assert_eq!(area.revision(), start + 2);
    }

    /// 选区：拖动、全选，以及「输入或删除替换选区」。
    mod selection {
        use super::*;

        #[test]
        fn a_fresh_composer_has_no_selection() {
            assert_eq!(TextArea::new().selection(), None);
            assert_eq!(TextArea::from_text("hello").selection(), None);
        }

        #[test]
        fn select_all_covers_the_whole_draft_whichever_way_it_was_reached() {
            let mut area = TextArea::from_text("hello world");
            area.select_all();
            assert_eq!(area.selection(), Some(0..11));
            assert_eq!(area.cursor(), 11, "the caret sits at the end");
        }

        #[test]
        fn a_drag_anchors_where_it_started_and_follows_the_pointer() {
            let mut area = TextArea::from_text("hello world");
            area.set_cursor(6);
            area.begin_selection();
            area.extend_selection_to(11);
            assert_eq!(area.selection(), Some(6..11));
            // 往回拖给的是同一个区间，方向由两端决定，不靠调用顺序。
            area.extend_selection_to(2);
            assert_eq!(area.selection(), Some(2..6));
        }

        #[test]
        fn extending_without_a_press_selects_from_the_caret() {
            let mut area = TextArea::from_text("abcdef");
            area.set_cursor(3);
            area.extend_selection_to(5);
            assert_eq!(area.selection(), Some(3..5));
        }

        #[test]
        fn a_selection_never_splits_a_character() {
            let mut area = TextArea::from_text("汉字");
            area.select_all();
            area.extend_selection_to(1);
            // 1 落在「汉」的三字节中间：回退到该字的起点，区间仍然是 0..0。
            assert_eq!(area.selection(), None);
            assert_eq!(area.cursor(), 0);
        }

        #[test]
        fn typing_replaces_the_selection() {
            let mut area = TextArea::from_text("hello world");
            area.select_all();
            area.insert_str("bye");
            assert_eq!(area.text(), "bye");
            assert_eq!(area.cursor(), 3);
            assert_eq!(area.selection(), None);
        }

        #[test]
        fn backspace_deletes_the_whole_selection_not_one_character() {
            let mut area = TextArea::from_text("hello world");
            area.set_cursor(5);
            area.begin_selection();
            area.extend_selection_to(11);
            area.delete_backward();
            assert_eq!(area.text(), "hello");
            assert_eq!(area.cursor(), 5);
            assert_eq!(area.selection(), None);
        }

        #[test]
        fn delete_does_the_same_from_the_other_side() {
            let mut area = TextArea::from_text("hello world");
            area.set_cursor(5);
            area.begin_selection();
            area.extend_selection_to(0);
            area.delete_forward();
            assert_eq!(area.text(), " world");
            assert_eq!(area.cursor(), 0);
        }

        #[test]
        fn a_press_with_no_drag_leaves_backspace_its_one_character_meaning() {
            let mut area = TextArea::from_text("abc");
            area.begin_selection();
            assert_eq!(area.selection(), None, "an empty selection is no selection");
            area.delete_backward();
            assert_eq!(area.text(), "ab");
            assert_eq!(area.selection(), None);
        }

        #[test]
        fn moving_the_caret_drops_the_selection() {
            for step in [
                TextArea::move_left as fn(&mut TextArea),
                TextArea::move_right,
                TextArea::move_home,
                TextArea::move_end,
                TextArea::move_word_left,
                TextArea::move_word_right,
            ] {
                let mut area = TextArea::from_text("one two");
                area.select_all();
                step(&mut area);
                assert_eq!(area.selection(), None, "{step:?} kept the selection");
            }
        }

        #[test]
        fn replacing_the_whole_draft_drops_the_selection_too() {
            let mut area = TextArea::from_text("one");
            area.select_all();
            area.set_text("two");
            assert_eq!(area.selection(), None);
            area.select_all();
            area.clear();
            assert_eq!(area.selection(), None);
        }

        #[test]
        fn clearing_the_selection_keeps_the_caret_where_it_was() {
            let mut area = TextArea::from_text("hello");
            area.set_cursor(2);
            area.begin_selection();
            area.extend_selection_to(4);
            area.clear_selection();
            assert_eq!(area.selection(), None);
            assert_eq!(area.cursor(), 4);
            assert_eq!(area.text(), "hello");
        }

        #[test]
        fn the_selection_bumps_the_revision_so_the_box_repaints() {
            let mut area = TextArea::from_text("hello");
            let start = area.revision();
            area.select_all();
            assert!(area.revision() > start);
        }
    }
}
