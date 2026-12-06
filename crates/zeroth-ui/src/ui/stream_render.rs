//! [`StreamRender`] —— 把流式回复中已完成的行刷入回滚区的增量渲染器。
//!
//! 它缓存已完整源代码行的渲染结果，只重新渲染新到达的尾部，于是流式输出
//! 一份回复是 O(reply)，而不是 O(reply²)。见 `docs/ui/markdown.md` 与
//! `docs/ui/flicker.md`。

use super::assistant::{AssistantRenderer, empty_assistant_row, row_is_blank};
use super::theme::*;
use super::*;

/// **增量**、有状态的渲染器：在助手回复流式生成的同时把它提交到回滚区 ——
/// 这是边界层对旧的“整份回复重渲染” `stable_commit`/`final_commit` 组合的
/// 替代（旧实现每来一个 chunk 就要 O(reply)，长代码回复于是 O(reply²)，
/// 并饿死状态动画 —— 见 `docs/ui/markdown.md`）。
///
/// 它驱动一个 `AssistantRenderer`，缓存每一条**完整**源代码行的渲染行
/// （`settled`），每次调用只向前越过新到达的行 —— 于是
/// [`commit`](Self::commit)/[`preview`](Self::preview) 的代价是 O(新文本)，
/// 流完整份回复是 O(reply)。
///
/// 前缀稳定性（CLAUDE.md 不变量 2）由构造保证：已完成源代码行的行被冻结
/// （markdown 围栏 + 高亮状态从左到右传递，换行是前缀稳定的），所以提交到
/// 回滚区的行永不改变。仍在生长的尾行不会交给
/// [`commit`](Self::commit)，只供 [`preview`](Self::preview) 窥视，回复结束
/// 时由 [`finish`](Self::finish) 刷出。
///
/// 宽度变化（缩放）会使缓存失效；下一次调用从头重建（边界层还会
/// [`reset`](Self::reset) 并重新提交回复，与旧的 `committed = 0` 行为一致）。
pub struct StreamRender {
    /// 缓存构建时的换行宽度；变化会触发重建。
    pub(super) width: u16,
    /// 进入尾部半行时的渲染器状态（围栏 + 高亮）。
    core: AssistantRenderer,
    /// 目前每条完整（以换行结尾）源代码行的渲染结果。
    settled: Vec<Line<'static>>,
    /// 尾部半行起点的字节偏移（最后一条已并入 `settled` 的完整行结尾）。
    line_start: usize,
    /// 已交给回滚区的行数 —— 即 `settled ++ tail` 的下标。
    pub(super) committed: usize,
    /// 在 `line_start` 之后已扫描过、未发现 `'\n'` 的字节数 —— 这样
    /// [`sync_to`](Self::sync_to) 只重扫新到达的字节，而不是每个 chunk 都
    /// 重扫整条尾行（10 万字节以上的单行回复曾让这次重扫变成每 chunk
    /// O(line)）。
    scan_pos: usize,
    /// 上一次完整 [`commit`](Self::commit) 求值时的 `(line_start, 尾长)` ——
    /// 巨长单行摊还器背后的状态（见 [`commit`](Self::commit)）。
    amortize_mark: (usize, usize),
    /// 缓存最近一次 `commit` 算出的 `(line_start, tail_len, pending_rows, in_code_after)`，
    /// 供紧随其后的 `preview` 直接复用，避免同一文本重复解析与换行。
    last_pending: Option<(usize, usize, Vec<Line<'static>>, bool)>,
    /// 上一次 [`preview`](Self::preview) 的备忘：计算时用的 [`MemoKey`] 与
    /// 其行。流式条每个动画帧都重绘，而大多数帧没有新 chunk —— 备忘让这些
    /// 帧变成 O(1)，而不必重新渲染尾行（对巨长行来说，约 30 fps 的 O(line)
    /// 会饿死事件循环）。
    memo: Option<(MemoKey, Vec<Line<'static>>)>,
    /// 下一次 [`preview`](Self::preview) 至少应回答的行数：上次预览的高度，
    /// 减去其后被 [`commit`](Self::commit) 移入回滚区的每一行。流式条是区域
    /// 里唯一有弹性的内容，而区域是内容锚定的，所以预览若缩水超过已提交的
    /// 行数，就会把盒子抬高 —— 一个 token 之后下一条内容落地，又把它放下来。
    /// 慢模型会让这变成肉眼可见的弹跳（`docs/ui/slow-stream.md`）：围栏标记
    /// 渲染不出它前两个反引号所在的行，换行后的表格头一旦分隔行确认，就会
    /// 坍缩成更短的网格或记录。因此预览**用空行填充到这个下限** —— 下一条
    /// 内容将落到的行 —— 每个前缀都保持的不变量是
    /// `preview.len() + committed_now >= previous preview.len()`。
    min_rows: usize,
    /// 会话的文件路径策略，应用到渲染器（以及缩放时重建的每个渲染器），
    /// 于是流式回复中形似路径的 token 在提交时带上 `file://` 目标
    /// （`docs/ui/rich-links.md`）。`None` 表示逐字策略。
    file_paths: Option<zeroth_model::tools::PathDisplay>,
}

/// 备忘预览由什么钉住：`(line_start, 尾长, committed, width, max_rows)`。
/// 缓冲区在一轮内只追加，所以不变的 `(line_start, 尾长)` 钉住同一段文本；
/// `committed` 也一并参与，因为打开表格的路径恰好渲染未提交的行。
type MemoKey = (usize, usize, usize, u16, usize);

/// 尾行长度超过多少后，[`StreamRender::commit`] 会摊还它的逐 chunk 求值
/// （见该函数）—— 大到人类可读的每一行都在每个 chunk 上求值，又小到机器
/// 转储式的行无法让提交变成二次方。
const AMORTIZE_TAIL: usize = 4096;

impl Default for StreamRender {
    fn default() -> Self {
        Self::new()
    }
}

impl StreamRender {
    /// 全新的渲染器（尚不知道宽度）。第一次调用采用调用者的宽度。
    #[must_use]
    pub fn new() -> Self {
        Self {
            width: 0,
            core: AssistantRenderer::new(0, AI_BULLET, ai_color()),
            settled: Vec::new(),
            line_start: 0,
            committed: 0,
            scan_pos: 0,
            amortize_mark: (0, 0),
            last_pending: None,
            memo: None,
            min_rows: 0,
            file_paths: None,
        }
    }

    /// 注入会话的文件路径策略（`docs/ui/rich-links.md`）—— 边界层在启动时
    /// 调用一次，和 `App::set_path_display` 一样。
    pub fn set_paths(&mut self, paths: Option<zeroth_model::tools::PathDisplay>) {
        self.core.paths.clone_from(&paths);
        self.file_paths = paths;
    }

    /// 丢弃全部缓存状态 —— 每个轮次边界（轮结束、工具切分、中断、
    /// `/clear`、缩放）都会用到，让下一条回复从干净状态开始。
    pub fn reset(&mut self) {
        *self = Self::new();
    }

    /// 自上次 [`reset`](Self::reset) 以来，这条回复是否有行进入过回滚区？
    /// 仍在第一行的回复只存在于流式条的预览里；已经提交过行的回复若要撤回，
    /// 就需要重建 —— 被撤销的回复尝试正是这样要求的
    /// （`docs/providers/offline.md` *A connection lost mid-reply*）。
    #[must_use]
    pub const fn has_committed(&self) -> bool {
        self.committed > 0
    }

    /// 把自上次调用以来**已完成**（以换行结尾）的每条源代码行并入
    /// `settled`，同时推进渲染器。开销小：只处理 `line_start` 之后的行。
    /// 宽度变化时先从头重建。
    fn sync_to(&mut self, text: &str, width: u16) {
        if width != self.width {
            self.width = width;
            self.core = AssistantRenderer::new(width, AI_BULLET, ai_color());
            self.core.paths.clone_from(&self.file_paths);
            self.settled.clear();
            self.line_start = 0;
            self.committed = 0;
            self.scan_pos = 0;
            self.amortize_mark = (0, 0);
            self.last_pending = None;
            self.memo = None;
            self.min_rows = 0;
        }
        // `line_start` 之后最后一个 '\n' 终结最后一条完整行；它之前的内容
        // 现在都已冻结。`line_start` 总是落在 '\n' 之后（或 0），所以切片在
        // 字符边界上。只有 `scan_pos` 之后的字节可能含新换行 —— 它之前的字节
        // 在更早的调用中已扫描过且没有换行 —— 因此每次调用扫的是 O(新字节)，
        // 不是 O(尾行)。缓冲区在一轮内只追加（边界层的 `reset` 开启下一轮），
        // 所以这里的钳制纯粹是防备误用传入缩短文本时让渲染 panic。
        let from = self.scan_pos.max(self.line_start).min(text.len());
        if let Some(rel) = text[from..].rfind('\n') {
            let end = from + rel;
            for line in text[self.line_start..end].split('\n') {
                self.settled.extend(self.core.feed_line(line));
            }
            self.line_start = end + 1;
        }
        self.scan_pos = text.len();
    }

    /// 仍在生长的尾部半行所渲染出的行，且不扰动渲染器状态（便宜的克隆窥视
    /// —— O(一行)）。打开表格里的**空**尾行不会被喂入：那样会在克隆上关闭
    /// 表格，并在流式过程中把它的整块渲染拉进 `commit` 的稳定范围。只有非表格
    /// 行完成时，或在 `finish` 时，这一块才真正存在
    /// （docs/ui/table-streaming.md）。
    fn pending_rows(&self, text: &str) -> Vec<Line<'static>> {
        let tail_src = &text[self.line_start..];
        let mut clone = self.core.clone();
        if tail_src.is_empty() && clone.in_table() {
            return Vec::new();
        }
        clone.feed_line(tail_src)
    }

    /// 取虚拟拼接 `settled ++ tail` 中 `[committed, stable)` 的行，并推进
    /// `committed`。`committed` 永不回退。
    fn drain_to(&mut self, tail: &[Line<'static>], stable: usize) -> Vec<Line<'static>> {
        let start = self.committed.min(stable);
        let settled_n = self.settled.len();
        let out = (start..stable)
            .map(|i| {
                if i < settled_n {
                    self.settled[i].clone()
                } else {
                    tail[i - settled_n].clone()
                }
            })
            .collect();
        self.committed = stable.max(self.committed);
        out
    }

    /// 当前缓冲区 `text` 中应追加到回滚区的稳定行 —— 除仍在生长的最后一行
    /// 之外的所有已渲染行 —— 只取上次调用之后新增的。替代 `stable_commit`；
    /// O(上次调用以来追加的文本)。
    #[must_use]
    pub fn commit(&mut self, text: &str, width: u16) -> Vec<Line<'static>> {
        let out = self.stable_rows(text, width);
        // 进入回滚区的行把区域向下推，推多少流式条现在就能缩多少
        // （`min_rows`）。
        self.min_rows = self.min_rows.saturating_sub(out.len());
        out
    }

    /// [`commit`](Self::commit) 的主体：`text` 的稳定行，尚未按它们下调预览
    /// 下限。
    fn stable_rows(&mut self, text: &str, width: u16) -> Vec<Line<'static>> {
        self.sync_to(text, width);
        // 超长的单条源代码行（压缩转储 —— 永远不会来换行）会让下面每一步都
        // 变成 O(尾行)：扣留判定要扫它，`pending_rows` 每个 chunk 都要重渲染
        // 它 —— 一条 13 万字节的单行回复曾耗掉约 40 秒事件循环时间。于是做
        // 摊还：尾行一旦超过 `AMORTIZE_TAIL`，只在它比上次完整求值增长八分之一
        // 时才重新求值（或终于来了换行 —— `line_start` 移动）。几何式重新求值
        // 让总工作量保持 O(line)；两次求值之间没有新行提交，只是*推迟*了行
        // （差分测试仍然成立 —— 已提交行仍是稳定前缀），流式条预览也照旧显示
        // 前沿。`finish` 从不查这个门，所以回复总能精确完成。
        let tail_len = text.len() - self.line_start;
        if tail_len > AMORTIZE_TAIL
            && self.line_start == self.amortize_mark.0
            && tail_len < self.amortize_mark.1 + (self.amortize_mark.1 / 8).max(AMORTIZE_TAIL / 4)
        {
            return Vec::new();
        }
        self.amortize_mark = (self.line_start, tail_len);
        // 当尾行的行尚未定稿时，整条尾行都扣留：
        //  - **围栏块内**：代码行的颜色要等整行看完才定（调用里的 `(`、
        //    `//` 注释、闭合的 `*/`），而长代码行会折成多行 —— 提前提交
        //    早先的行，等前瞻字符到达时可能就要重新上色；以及
        //  - **未定稿的块前缀**（`has_unsettled_block_prefix`），无论是在顶层
        //    还是藏在该行已有的 `>` 与列表标记之后：不完整的围栏标记（`` ` ``
        //    /`` `` ``，第三个就会把这一行藏起来）、主题分隔串（`--`、`**`；
        //    甚至完整的 `---`，因为 `--- x` 会把它变回正文）、裸 `#` 串
        //    （它的标题级别因而样式未定），或者后面空无一物的列表标记
        //    （`-`、`1.`：补个空格就成了列表项 —— 一个自带缩进与间距的容器
        //    —— 补别的东西则是正文）—— 所以在窄宽度下，它折出的任何行、以及
        //    把新块隔开的空行，都还不能进回滚区；以及
        //  - **打开的表格**（`in_table`）：整块先缓冲，关闭时才整体渲染
        //    （列宽需要每一行），所以它没有任何东西可以提交 —— 这里只提交
        //    表格之前已冻结的行，流式条预览正在成形的块。尾部的**表头候选**
        //    （`is_table_header_candidate` —— 以 `|` 开头）在渲染器确认它之前
        //    同样扣留（docs/ui/table-streaming.md）；以及
        //  - 尾部含**未闭合行内标记**的行（`has_open_inline` —— 未闭合的
        //    `**`/`*`/`~~`/`` ` ``/`[`）：它的闭合符仍可能给已折出的行改样式，
        //    所以整行扣留到定稿（行内强调是行局部的，*完整*行总是终态）。
        // 除此之外就是定稿正文 —— 只扣住仍在生长的*最后*一行。`pending_rows`
        // （O(一行) 的渲染）只在这种情形下计算，绝不在会丢弃它的扣留路径里
        // 计算。
        let tail_src = &text[self.line_start..];
        if self.core.in_code()
            || self.core.in_table()
            || markdown::is_table_header_candidate(tail_src)
            || markdown::has_unsettled_block_prefix(tail_src)
            || markdown::has_open_inline(tail_src)
            // 行尾仍在成形的 URL（`…see ht`、`http://e.`）：自动链接识别会
            // 回溯式地开启 —— 接下来的字符会给整个词改成蓝色加下划线 —— 所以它
            // 折出的行不能以普通正文进入回滚区（docs/ui/links.md）。
            || zeroth_text::links::has_forming_url(tail_src)
            // 对仍可能继续生长的路径同理（`src/ap` → `src/app.rs`，
            // docs/ui/rich-links.md）。
            || zeroth_text::links::has_forming_path(tail_src)
        {
            let stable = self.settled.len();
            // 扣住尾部的一串空行 —— 围栏内也一样。正文的空行是进行中行之前
            // 的段落分隔；围栏里的空行*确实*是内容，但消息是否保留它们取决于
            // 尚未流出的内容：后面还有代码，它们就提交（不再是尾部）；而闭合
            // 围栏之后空无一物，它们就成了消息的尾部空行，批渲染会裁掉
            // （`assistant_lines`）—— 提前提交只会在回滚区留下重绘时要丢掉的
            // 空行。`finish` 会精确处理“回复到此结束”的情形（只有围栏仍开着
            // 时才保留）。
            let stable = self.drop_blank_tail(&[], stable);
            self.drain_to(&[], stable)
        } else {
            let tail_src = &text[self.line_start..];
            let mut clone = self.core.clone();
            let tail = if tail_src.is_empty() && clone.in_table() {
                Vec::new()
            } else {
                clone.feed_line(tail_src)
            };
            let in_code_after = clone.in_code();
            let total = self.settled.len() + tail.len();
            // 扣住**最后一条非空行**（以及其后的空行）：它正是流式条预览的
            // 那一行，所以在其行以换行结束时立刻提交会让它出现两次 —— 一次在
            // 回滚区，一次在预览里 —— 直到下个 chunk 到来（慢流式重复行的
            // bug）。它会在后续调用中、被更新的内容取代时提交，或在 `finish`
            // 时提交。流式进行中最后一行就是仍在生长的尾行，因此这与旧的
            // “扣住最后一行”一致。
            let stable = self.keep_preview_row(&tail, total);
            let out = self.drain_to(&tail, stable);
            if !self.core.in_table() && !clone.in_table() {
                self.last_pending = Some((self.line_start, tail_len, tail, in_code_after));
            }
            out
        }
    }

    /// 提交边界，**把最后一条非空行留给预览**：虚拟 `settled ++ tail` 中最后
    /// 一条非空行的下标（不低于 `committed`）。提交 `[committed, boundary)`
    /// 会刷出流式条所预览那一行*之上*的所有行；那一行以及其后的空行继续扣留。
    /// 这相当于 [`drop_blank_tail`] 再往回退一行，于是一条已完成的行永远不会
    /// 同时出现在回滚区与预览里。
    fn keep_preview_row(&self, tail: &[Line<'static>], total: usize) -> usize {
        let settled_n = self.settled.len();
        let mut s = total;
        while s > self.committed {
            let row = if s - 1 < settled_n {
                &self.settled[s - 1]
            } else {
                &tail[s - 1 - settled_n]
            };
            if row_is_blank(row) {
                s -= 1; // 扣留尾部空行
            } else {
                return s - 1; // 这条非空行也扣留（它要用于预览）
            }
        }
        self.committed
    }

    /// 从 `stable` 往回越过虚拟 `settled ++ tail` 序列的尾部空行（不低于
    /// `committed`），使消息尾部的空行串被**扣留**，而不是叠在下一条目的间隔
    /// 之上提交（三换行的 bug）。空行之后若还有真实内容，下次调用时它就不再
    /// 是尾部，届时自然会提交。调用方会加门以跳过代码。
    fn drop_blank_tail(&self, tail: &[Line<'static>], stable: usize) -> usize {
        let settled_n = self.settled.len();
        let mut s = stable;
        while s > self.committed {
            let row = if s - 1 < settled_n {
                &self.settled[s - 1]
            } else {
                &tail[s - 1 - settled_n]
            };
            if row_is_blank(row) {
                s -= 1;
            } else {
                break;
            }
        }
        s
    }

    /// 回复完整之后剩余的行：被扣住的最后一行，加上整条尾部半行 —— 现在按
    /// 一条最终完整行渲染。替代 `final_commit`。
    #[must_use]
    pub fn finish(&mut self, text: &str, width: u16) -> Vec<Line<'static>> {
        self.sync_to(text, width);
        let mut tail = self.core.feed_line(&text[self.line_start..]);
        // 冲刷回复结束时仍未关闭的表格（其行一直缓冲着，等一个永远不会来的
        // 关闭），与 `assistant_lines` 末尾的 `flush` 保持一致。
        tail.extend(self.core.flush());
        self.line_start = text.len();
        self.settled.extend(tail);
        if self.settled.is_empty() {
            // 整份回复渲染成零行（只有一个代码围栏）—— 提交一次项目符号的
            // 归属行，与 `assistant_lines` 保持一致。
            self.settled
                .push(empty_assistant_row(&self.core.bullet, self.core.color));
        }
        // 裁掉尾部空行（模型在工具调用前，或回复末尾的 `…\n\n`）—— 调用方
        // 会恰好补一个间隔行 —— 除非回复结束于一个仍打开的围栏内（那里的空行
        // 是内容）。上面的项目符号归属回退永远非空，所以空回复仍会提交它的
        // 项目符号。与 `assistant_lines` 对齐，保证两者一致。
        let mut total = self.settled.len();
        if !self.core.in_code() {
            while total > self.committed && row_is_blank(&self.settled[total - 1]) {
                total -= 1;
            }
        }
        self.drain_to(&[], total)
    }

    /// 本渲染器已为 `text` 交给回滚区的行 —— 虚拟拼接 `settled ++ tail` 的前
    /// `committed` 行 —— 为一次重绘而重新渲染（Ctrl+O 覆盖层返回；见
    /// [`repaint_tail`]）。先让行缓存推进到 `text`，这样从后来才完成的尾行
    /// 提交出去的行能在 `settled` 里找到；`committed` 本身不动，于是随后的
    /// [`commit`](Self::commit) 仍然只发出尚未提交的行。宽度变化之后，新宽度
    /// 下*没有*任何已提交行（缓存已重建），因此这里什么都不返回，而后续的
    /// commit 会重新发出整份回复。
    #[must_use]
    pub fn committed_rows(&mut self, text: &str, width: u16) -> Vec<Line<'static>> {
        self.sync_to(text, width);
        let mut rows: Vec<Line<'static>> =
            self.settled.iter().take(self.committed).cloned().collect();
        if self.committed > self.settled.len() {
            let tail = self.pending_rows(text);
            rows.extend(tail.into_iter().take(self.committed - self.settled.len()));
        }
        rows
    }

    /// 当前缓冲区的流式条预览：**[`commit`](Self::commit) 尚未交给回滚区的
    /// 每一渲染行** —— 与提交前沿所索引的同一虚拟 `settled ++ tail` 序列的
    /// 未提交尾部。
    ///
    /// 共用这条前沿，才让 `committed ++ preview` 在任意时刻都是完整回复 ——
    /// 流式条显示的正是回滚区仍然缺少的内容。早先预览自行挑选行时，这两半
    /// 都会出问题：`commit` 按**源代码行**扣留（围栏代码行的颜色要到行尾才
    /// 定；含未闭合 `**`/`` ` ``/`[` 的行；正在成形的表格），于是一条折成 N
    /// 行的被扣留行只预览了最后一行，其余 N-1 行在行定稿前干脆不在屏幕上
    /// （宽度 40 下，宽 `vec![…]` 字面量的 28 行）；而被扣留行渲染成**零**
    /// 行时 —— 例如闭合的 ``` —— 预览退回最后一条已冻结行，可它早已提交，
    /// 结果把代码块最后一行画了两遍。
    ///
    /// **正在成形的表格**不再需要特例，只需要冲刷：它的行缓冲在克隆上而不是
    /// `settled` 里，且一行都没提交，所以和其他内容一样属于未提交尾部 ——
    /// 网格仍然逐行流出，列宽随更宽的单元格到达而重新适配
    /// （docs/ui/table-streaming.md）。
    ///
    /// 行数绝不少于流式条一个 token 之前持有的行数减去此后已提交的行数
    /// （`min_rows`）：一条自身渲染不出行的尾行（围栏标记）、一个刚刚干净
    /// 提交的前沿（闭合围栏），或一张重新排布得更短的表格，都用空行填充，
    /// 于是流式条保住它的行，盒子在 token 之间不会向上跳
    /// （`docs/ui/slow-stream.md`）。
    ///
    /// 上限取**最新**的 `max_rows` 行，于是比流式条更高的尾部（大表格、极长
    /// 的被扣留代码行）会尾随自己的前沿。
    ///
    /// 代价是 O(上次调用以来新增的完整行 + 尾行 + 打开的表格)：未提交范围受
    /// `commit` 扣留内容的约束（一个段落分隔、一条源代码行、打开的表格，或
    /// 对超过 `AMORTIZE_TAIL` 的行是摊还求值尚未追上的行），所以每个动画帧
    /// 重绘它依然便宜。最后那种情形也正是摊还器安全的原因：它推迟的行留在这
    /// 里显示，而不是消失到下轮求值
    /// （`the_commit_amortizer_never_hides_rows_from_the_screen`）。没有新
    /// chunk 的重复调用——最常见的动画帧——由备忘直接作答。
    #[must_use]
    pub fn preview(&mut self, text: &str, width: u16, max_rows: usize) -> Vec<Line<'static>> {
        self.sync_to(text, width);
        // 流式条每个动画帧（约 30 次/秒）都重绘，多数没有新 chunk：这些帧由
        // 备忘直接作答，而不是每次重渲染尾行（巨长单行回复下每帧 O(line) 会
        // 饿死事件循环 —— 而且渲染整段未提交尾部严格比旧预览挑的那一行更贵）。
        // 缓冲区在一轮内只追加，所以不变的 `(line_start, 尾长)` 钉住同一段文本
        // 与 `settled`，而 `committed` 钉住未提交范围的起点；缩放或 `reset`
        // 会连同其余缓存一起清掉备忘。
        let key = (
            self.line_start,
            text.len() - self.line_start,
            self.committed,
            width,
            max_rows,
        );
        if let Some((memo_key, rows)) = &self.memo
            && *memo_key == key
        {
            return rows.clone();
        }
        let rows = self.render_preview(text, max_rows);
        self.memo = Some((key, rows.clone()));
        rows
    }

    /// 未走备忘的 [`preview`](Self::preview) 主体 —— 对当前缓冲区的前沿做
    /// 一次完整渲染（调用者的 [`sync_to`](Self::sync_to) 已经跑过）。
    fn render_preview(&mut self, text: &str, max_rows: usize) -> Vec<Line<'static>> {
        // 在克隆上喂入尾行（不扰动可续接的状态），并保留这个克隆 —— 由它
        // *尾行之后*的围栏状态决定裁剪，这也正是 `finish`/`assistant_lines`
        // 在整段前缀渲染完之后看到的状态（尾随的 `` ``` `` 会打开围栏，所以
        // 它之前的空行要保留而非裁掉）。
        let tail_src = &text[self.line_start..];
        let mut clone = self.core.clone();
        let (mut tail, in_code_after) = if !self.core.in_table()
            && let Some((ls, tl, cached, in_code)) = &self.last_pending
            && *ls == self.line_start
            && *tl == tail_src.len()
        {
            (cached.clone(), *in_code)
        } else if tail_src.is_empty() && clone.in_table() {
            (Vec::new(), clone.in_code())
        } else if !self.core.in_code()
            && !self.core.in_table()
            && let Some(window_start) = preview_tail_window(tail_src, self.width, max_rows)
        {
            // 超长纯文本单行在预览里只需最后 `max_rows` 行：跳过前缀后，
            // 首行项目符号早已滚出顶部窗口，只渲染尾部安全窗口即可把 O(N) 降为 O(1)。
            clone.mark_emitted();
            let rows = clone.feed_line(&tail_src[window_start..]);
            (rows, clone.in_code())
        } else {
            let rows = clone.feed_line(tail_src);
            (rows, clone.in_code())
        };
        // 表格是打开的 —— 进入尾行之前（`self.core`），或由尾行打开/保持打开
        // （`clone`）：从克隆上冲刷缓冲的块，让成形的网格整体渲染。它一点都
        // 没提交，所以全部落在下面的未提交范围内。
        if self.core.in_table() || clone.in_table() {
            tail.extend(clone.flush());
        }
        // 虚拟 `settled ++ tail` 的未提交行。
        let skip = self.committed.min(self.settled.len());
        let mut rows: Vec<Line<'static>> = self.settled[skip..].to_vec();
        rows.extend(
            tail.into_iter()
                .skip(self.committed.saturating_sub(self.settled.len())),
        );
        // 尾部空行也是 `commit` 会扣留的段落分隔 —— 流式条没有理由显示它们。
        // 围栏内的空行是内容，在那里保留。
        if !in_code_after {
            while rows.last().is_some_and(row_is_blank) {
                rows.pop();
            }
        }
        // 目前回复渲染成零行且没有任何提交（只有一个代码围栏，或只有空白）：
        // 批量的 `assistant_lines` 仍会发出项目符号归属行，所以预览必须与它
        // 一致，否则流式条会与重绘结果分歧。
        if rows.is_empty() && self.committed == 0 && self.settled.is_empty() {
            rows.push(empty_assistant_row(&self.core.bullet, self.core.color));
        }
        // 尾随：尾部超出上限时保留最新的行（大表格的顶部滚出流式条，待关闭的
        // 块整体提交时再出现）。放在下面的填充之前，于是上限总是先花在内容上。
        if rows.len() > max_rows {
            rows.drain(..rows.len() - max_rows);
        }
        // 行数绝不少于流式条一个 token 之前持有的行数，减去此后移入回滚区的
        // 行数（`min_rows`）—— 只要有行已提交，也绝不降到零。用空行填充，
        // 填的是下一条内容将落到的行。这里曾有三种情形会缩水，每一种都把盒子
        // 抬起、一个 token 之后又放下 —— 快速流式时是一帧，慢模型节奏下则是
        // 肉眼可见的弹跳（`docs/ui/slow-stream.md`）：闭合的 ``` 让预览无所
        // 可显示，流式条于是丢掉自己的槽位*和*间隔（两行）；逐反引号流出的
        // 开启标记在其 `` `` `` 正文所渲染的行上渲染不出行（一行）；表格头
        // 先按正文换行，分隔行一旦确认就坍缩成更短的网格或记录，或首行到达时
        // 网格坍缩成记录（窄宽度下）。填充是几何而非内容：下一条内容接管这些
        // 行，`finish` 从来看不到它，而批渲染对尾部空行的裁剪，正是差分测试
        // 工具只容忍批渲染之外的多余尾部空行的原因。
        let floor = self.min_rows.min(max_rows).max(1);
        while rows.len() < floor {
            rows.push(Line::from(vec![Span::raw(INDENT.to_string())]));
        }
        self.min_rows = rows.len();
        rows
    }
}

/// 当未换行尾行超长且前缀为纯散文时，返回尾部安全切片起点，避免每次预览重排整行。
fn preview_tail_window(tail_src: &str, width: u16, max_rows: usize) -> Option<usize> {
    let want = max_rows
        .max(1)
        .saturating_mul(usize::from(width.max(40)))
        .saturating_mul(4)
        .max(AMORTIZE_TAIL);
    if want >= tail_src.len() / 2 {
        return None;
    }
    let min_cut = tail_src.len() - want;
    // 确保起点落在 UTF-8 字符边界之后、且位于某个空格之后，避免劈开单词。
    let mut idx = min_cut;
    while idx < tail_src.len() && !tail_src.is_char_boundary(idx) {
        idx += 1;
    }
    let rel_space = tail_src[idx..].find(' ')?;
    let cut = idx + rel_space + 1;
    if cut >= tail_src.len() {
        return None;
    }
    // 前缀若不含任何行内标记、转义或路径/链接敏感字符，就不会改变尾部窗口的样式或容器状态。
    let prefix = &tail_src[..cut];
    if prefix.bytes().any(|b| {
        matches!(
            b,
            b'*' | b'_' | b'~' | b'[' | b']' | b'`' | b'\\' | b'<' | b'&' | b'\r' | b'\t'
        )
    }) {
        return None;
    }
    Some(cut)
}
