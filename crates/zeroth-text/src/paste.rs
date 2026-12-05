//! 两件和“粘贴”有关、但彼此独立的事。
//!
//! **一、连击判定**：相隔不超过 [`BURST_CHAR_INTERVAL`] 的字符连成一片，攒够
//! [`BURST_MIN_CHARS`] 个就算一次**连击**（粘贴，或者手速极快）。事件循环据此
//! 不再为每个字符索要**立即**绘制（改成一拍之后），而单独一次按键仍然立刻上屏。
//!
//! 判定必须在“要不要紧急重绘”之前跑：连击里的字符一旦走按键那条
//! `frame::URGENT_FRAME_INTERVAL` 路径，一次粘贴就会按约 500 帧/秒重绘。普通的
//! 重绘请求仍由帧调度器的限速器合并成每 `frame::MIN_FRAME_INTERVAL` 一帧；调度器
//! 保留**最早**的那个截止时间，所以连击请求不会推后任何一帧，只是不再额外索要。
//!
//! **二、大段粘贴的占位符**：真正的括号粘贴到来时，超过
//! [`LARGE_PASTE_CHAR_THRESHOLD`] 个字符的内容不直接塞进输入框，而是显示成一个
//! `[Pasted Content N chars]` 占位符，原文另存，发送时再拼回去。图片同理，
//! 用 `[Image #N]` 占位。见 `docs/input/paste.md` 与 `docs/input/image-paste.md`。
//!
//! 两者都是纯函数/纯状态机：时间由调用方注入，测试不需要真时钟。

use std::ops::Range;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// 两个字符相隔不超过这么久，仍算同一片连击。
pub const BURST_CHAR_INTERVAL: Duration = Duration::from_millis(8);

/// 连续几个快字符算一次连击。
pub const BURST_MIN_CHARS: u16 = 3;

/// 连击判定器：记着上一个字符什么时候到，以及当前连了几个。
#[derive(Debug, Default)]
pub struct PasteBurst {
    /// 上一个字符到达的时刻；第一个字符之前（以及 [`reset`](Self::reset) 之后）
    /// 是 `None`。
    previous: Option<Instant>,
    /// 当前这一串“够快”的字符有多长。
    streak: u16,
}

impl PasteBurst {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 记下一个在 `now` 敲下的普通字符，返回这一下之后是否处于连击中（调用方
    /// 据此合并重绘）。距上一个字符不超过 [`BURST_CHAR_INTERVAL`] 就接着数，否则
    /// 重新从 1 开始。
    pub fn note_char(&mut self, now: Instant) -> bool {
        let fast = self
            .previous
            .is_some_and(|before| now.saturating_duration_since(before) <= BURST_CHAR_INTERVAL);
        self.streak = if fast {
            self.streak.saturating_add(1)
        } else {
            1
        };
        self.previous = Some(now);
        self.is_burst()
    }

    /// 当前是否处于连击——连着 [`BURST_MIN_CHARS`] 个够快的字符。
    #[must_use]
    pub fn is_burst(&self) -> bool {
        self.streak >= BURST_MIN_CHARS
    }

    /// 结束当前连击。非字符事件（回车、方向键、窗口缩放）都调它，好让下一个字符
    /// 从头数起。
    pub fn reset(&mut self) {
        self.previous = None;
        self.streak = 0;
    }
}

/// 超过这么多个字符的粘贴，在输入框里换成一个占位符，而不是原样插入。
pub const LARGE_PASTE_CHAR_THRESHOLD: usize = 1000;

/// 一段 `char_count` 个字符的粘贴该用的占位符，并避开 `existing`（已有的
/// `(占位符, 原文)` 对）里已经占用的名字。
///
/// 基本形是 `[Pasted Content N chars]`；同名撞车时加 ` #2`、` #3`……（取已有最大
/// 序号 + 1），于是两次等长的粘贴不会共用一个占位符。
#[must_use]
pub fn next_paste_placeholder(char_count: usize, existing: &[(String, String)]) -> String {
    let base = format!("[Pasted Content {char_count} chars]");
    let numbered = format!("{base} #");
    let mut highest = 0usize;
    for (name, _) in existing {
        if name == &base {
            // 基本形本身也算“第 1 个”。
            highest = highest.max(1);
        } else if let Some(tail) = name.strip_prefix(&numbered)
            && let Ok(n) = tail.parse::<usize>()
        {
            highest = highest.max(n);
        }
    }
    if highest == 0 {
        base
    } else {
        format!("{base} #{}", highest + 1)
    }
}

/// 下一张**图片**该用的占位符，依据输入框里已有的附件（`(占位符, 载荷)` 对；
/// 只读占位符字符串，所以对载荷类型泛型）。
///
/// 取的是**已有最大序号 + 1**，不是个数 + 1：删掉三个里的 `[Image #2]` 之后，下
/// 一张是 `[Image #4]`，而不是重复的 `[Image #3]`。因为删除与发送时的配对都按
/// **占位符字符串**匹配，重号就会有歧义——号码出现空档则无妨。
#[must_use]
pub fn next_image_placeholder<T>(existing: &[(String, T)]) -> String {
    let highest = existing
        .iter()
        .filter_map(|(name, _)| image_number(name))
        .max()
        .unwrap_or(0);
    format!("[Image #{}]", highest + 1)
}

/// `[Image #N]` 里的 `N`；形状不对时 `None`。
fn image_number(name: &str) -> Option<usize> {
    name.strip_prefix("[Image #")?
        .strip_suffix(']')?
        .parse()
        .ok()
}

/// `text` 开头那个 `[Image #N]` 占位符的字节长度（不以下面这个开头时 `None`）。
///
/// 全仓库只有这一处拼写规则：附件遍历、输入框的换行计算
/// （`textarea::wrap_rows`）、发送时的识别都调它，于是“输入框当作整体不拆”的
/// 占位符与“发送路径认得”的，永远是同一个东西。
#[must_use]
pub fn image_placeholder_len(text: &str) -> Option<usize> {
    let rest = text.strip_prefix("[Image #")?;
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    (digits > 0 && rest[digits..].starts_with(']')).then_some("[Image #".len() + digits + 1)
}

/// `text` 里每一处 `[Image #N]` 的字节范围，按出现顺序，重复的也留着。
#[must_use]
pub fn image_placeholder_ranges(text: &str) -> Vec<Range<usize>> {
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(offset) = text[at..].find("[Image #") {
        let start = at + offset;
        match image_placeholder_len(&text[start..]) {
            Some(len) => {
                found.push(start..start + len);
                at = start + len;
            }
            // 不是占位符（`[Image #x]`，或者还没敲完）：跳过前缀接着找。
            None => at = start + "[Image #".len(),
        }
    }
    found
}

/// `text` 里每一处 `[Image #N]`，**按出现顺序、重复的也留着**——不去重、不按号
/// 排序，因为编号是**按草稿**重启的：两份草稿并进一个队列批次时可能都带
/// `[Image #1]`，而一份草稿里的占位符也可能因为光标移动而排成任意顺序。
///
/// 记录时（[`distribute_images`]）按同样的出现顺序存每条消息的路径，于是
/// 撤销/回退时重新配对，可以把出现次序与记录下的路径一一对上。
#[must_use]
pub fn image_placeholder_occurrences(text: &str) -> Vec<String> {
    image_placeholder_ranges(text)
        .into_iter()
        .map(|range| text[range].to_string())
        .collect()
}

/// 把一个批次的 `(占位符, 路径)` 分给它的各段文本：每段按自己占位符出现的顺序，
/// 依次认领“同名的第一个还没被认领的”那一对。
///
/// 于是两份合并草稿各自重号的 `[Image #1]` 会各归其主，路径也落在真正带着它的
/// 那条消息上，**且按文本顺序**。没有任何文本认领的（占位符被改掉、配对却还在）
/// 一律搭第一段的车，免得附件悄悄从请求里消失。
#[must_use]
pub fn distribute_images(texts: &[String], pairs: Vec<(String, PathBuf)>) -> Vec<Vec<PathBuf>> {
    let mut unclaimed = pairs;
    let mut assigned: Vec<Vec<PathBuf>> = Vec::with_capacity(texts.len());
    for text in texts {
        let mut mine = Vec::new();
        for occurrence in image_placeholder_occurrences(text) {
            if let Some(at) = unclaimed.iter().position(|(name, _)| *name == occurrence) {
                mine.push(unclaimed.remove(at).1);
            }
        }
        assigned.push(mine);
    }
    if let Some(first) = assigned.first_mut() {
        first.extend(unclaimed.into_iter().map(|(_, path)| path));
    }
    assigned
}

/// `text` 的一小片：原样的文本，或者某个占位符。
///
/// 所有“把占位符当作一个整体来处理”的操作（[`expand_pastes`]、原子退格、删除
/// 跨度）都先切成这个序列再各做各的，于是“最长匹配、不重复展开”这条规则只有
/// 一份实现。
#[derive(Debug, Clone, Copy)]
enum Piece<'a> {
    Text(&'a str),
    /// `pastes` 里第几个。
    Paste(usize),
}

/// 把 `text` 切成片段：从左到右，在每一处取**最长**的匹配占位符（所以基本形
/// `[Pasted Content N chars]` 不会挡住只比它多出 ` #2` 的扩展形——基本形是它的
/// 前缀）。替换进来的原文不会再被扫描。
fn slice_into_pieces<'a, T>(text: &'a str, pastes: &[(String, T)]) -> Vec<Piece<'a>> {
    let mut pieces = Vec::new();
    let mut plain_from = 0;
    let mut at = 0;
    while at < text.len() {
        let hit = pastes
            .iter()
            .enumerate()
            .filter(|(_, (name, _))| text[at..].starts_with(name.as_str()))
            .max_by_key(|(_, (name, _))| name.len());
        match hit {
            Some((index, (name, _))) => {
                if plain_from < at {
                    pieces.push(Piece::Text(&text[plain_from..at]));
                }
                pieces.push(Piece::Paste(index));
                at += name.len();
                plain_from = at;
            }
            None => {
                // 没有占位符：整字符前进。
                let width = text[at..].chars().next().map_or(0, char::len_utf8);
                at += width;
            }
        }
    }
    if plain_from < text.len() {
        pieces.push(Piece::Text(&text[plain_from..]));
    }
    pieces
}

/// 把 `text` 里每处占位符换回原文。用户已经删掉的占位符自然匹配不上，它的内容
/// 也就随之丢掉。
#[must_use]
pub fn expand_pastes(text: &str, pastes: &[(String, String)]) -> String {
    if pastes.is_empty() {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    for piece in slice_into_pieces(text, pastes) {
        match piece {
            Piece::Text(text) => out.push_str(text),
            Piece::Paste(at) => out.push_str(&pastes[at].1),
        }
    }
    out
}

/// 同 [`expand_pastes`]，但把**真正用掉的**配对从 `pastes` 里移除，其余的留下。
///
/// `AskUserQuestion` 的输入框接受时展开，而暂存草稿的配对必须原样穿过弹窗
/// （`docs/tools/ask.md`）：直接 `expand_pastes` + `clear()` 会把它们一起丢掉；
/// 而按 `text.contains(占位符)` 清理，又会误吃掉基本形——真正命中的可能是它的
/// ` #N` 扩展形。
#[must_use]
pub fn expand_pastes_consuming(text: &str, pastes: &mut Vec<(String, String)>) -> String {
    if pastes.is_empty() {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut used = vec![false; pastes.len()];
    for piece in slice_into_pieces(text, pastes) {
        match piece {
            Piece::Text(text) => out.push_str(text),
            Piece::Paste(at) => {
                out.push_str(&pastes[at].1);
                used[at] = true;
            }
        }
    }
    let mut keep = used.iter().map(|used| !used);
    pastes.retain(|_| keep.next().unwrap_or(true));
    out
}

/// 光标“压着”的那个占位符的字节范围，供一次 **Backspace/Delete** 把整个
/// `[Pasted Content N chars]` 一起删掉；不在任何占位符上时 `None`。
///
/// `backward`（退格）时，光标在占位符末尾、或者落在它内部，删掉整个占位符；光标
/// 正好在它的**开头**则删掉前一个字符。`!backward`（Delete）反过来：开头或内部
/// 删整个，末尾删后一个字符。
#[must_use]
pub fn placeholder_to_delete<T>(
    text: &str,
    cursor: usize,
    pastes: &[(String, T)],
    backward: bool,
) -> Option<Range<usize>> {
    let mut at = 0;
    for piece in slice_into_pieces(text, pastes) {
        let width = match piece {
            Piece::Text(text) => text.len(),
            Piece::Paste(index) => {
                let width = pastes[index].0.len();
                let span = at..at + width;
                let caught = if backward {
                    span.start < cursor && cursor <= span.end
                } else {
                    span.start <= cursor && cursor < span.end
                };
                if caught {
                    return Some(span);
                }
                width
            }
        };
        at += width;
    }
    None
}

/// `text` 里**每一处**占位符的字节范围，按顺序。
///
/// kill 系列的键用它把删除范围撑大到占位符边界之外——一次 kill 必须和退格一样
/// “整块”，不能把一个占位符切成两半（`docs/input/paste.md`）。
#[must_use]
pub fn placeholder_spans<T>(text: &str, pastes: &[(String, T)]) -> Vec<Range<usize>> {
    let mut spans = Vec::new();
    let mut at = 0;
    for piece in slice_into_pieces(text, pastes) {
        let width = match piece {
            Piece::Text(text) => text.len(),
            Piece::Paste(index) => {
                let width = pastes[index].0.len();
                spans.push(at..at + width);
                width
            }
        };
        at += width;
    }
    spans
}

/// 一条带图片的消息**给模型看**的样子：每个 `[Image #N]` 按出现顺序变成
/// `[Image #N: {路径}]`——与消息记录下的路径按同一顺序配对（[`distribute_images`]
/// 就是那么存的）——于是模型知道它正在看的每张图存在磁盘哪里，可以再 `read` 一次，
/// 或者把路径交给别的工具。
///
/// 没剩下路径的占位符原样保留；没有占位符认领的路径（占位符被改掉了）仍然在末尾
/// 记一行 `[attached image: {路径}]`，因为它照样作为图片随请求发出去。见
/// `docs/input/image-paste.md`。
#[must_use]
pub fn annotate_image_placeholders(text: &str, paths: &[PathBuf]) -> String {
    let mut out = String::with_capacity(text.len() + paths.len() * 64);
    let mut written = 0;
    let mut paths = paths.iter();
    for range in image_placeholder_ranges(text) {
        out.push_str(&text[written..range.start]);
        let token = &text[range.clone()];
        match paths.next() {
            // 占位符以 `]` 结尾：把路径插在它前面。
            Some(path) => {
                out.push_str(token.trim_end_matches(']'));
                out.push_str(": ");
                out.push_str(&path.display().to_string());
                out.push(']');
            }
            None => out.push_str(token),
        }
        written = range.end;
    }
    out.push_str(&text[written..]);
    for path in paths {
        out.push_str("\n[attached image: ");
        out.push_str(&path.display().to_string());
        out.push(']');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    // ===== 连击判定 =====

    /// 按给定的间隔依次敲字符，返回每次的判定。
    fn type_with_gaps(burst: &mut PasteBurst, base: Instant, gaps: &[Duration]) -> Vec<bool> {
        let mut now = base;
        gaps.iter()
            .map(|gap| {
                now += *gap;
                burst.note_char(now)
            })
            .collect()
    }

    fn fast(gaps: &[u64]) -> Vec<Duration> {
        gaps.iter().map(|ms| Duration::from_millis(*ms)).collect()
    }

    #[test]
    fn one_character_is_never_a_burst() {
        let mut burst = PasteBurst::new();
        assert!(!burst.note_char(Instant::now()));
        assert!(!burst.is_burst());
    }

    #[test]
    fn two_fast_characters_are_not_enough() {
        let mut burst = PasteBurst::new();
        let flags = type_with_gaps(&mut burst, Instant::now(), &fast(&[0, 4]));
        assert_eq!(flags, vec![false, false]);
    }

    #[test]
    fn the_third_fast_character_makes_it_a_burst() {
        let mut burst = PasteBurst::new();
        let flags = type_with_gaps(&mut burst, Instant::now(), &fast(&[0, 4, 4]));
        assert_eq!(flags, vec![false, false, true]);
        assert!(burst.is_burst());
    }

    #[test]
    fn a_slow_character_starts_a_new_run() {
        let mut burst = PasteBurst::new();
        // 三次快敲后停顿，再快敲两次：停顿之后要重新数满三个才算。
        let flags = type_with_gaps(&mut burst, Instant::now(), &fast(&[0, 4, 4, 50, 0, 4]));
        assert_eq!(flags, vec![false, false, true, false, false, true]);
        assert!(burst.is_burst(), "停顿之后又攒满三个，重新成串");
    }

    #[test]
    fn the_boundary_interval_still_counts_as_fast() {
        // 恰好 8ms 算“快”；9ms 就不算。
        let mut burst = PasteBurst::new();
        let base = Instant::now();
        let exact = type_with_gaps(&mut burst, base, &fast(&[0, 8, 8]));
        assert_eq!(exact, vec![false, false, true]);
        let mut burst = PasteBurst::new();
        let late = type_with_gaps(&mut burst, base, &fast(&[0, 9, 9]));
        assert_eq!(late, vec![false, false, false]);
    }

    #[test]
    fn reset_ends_the_run() {
        let mut burst = PasteBurst::new();
        let base = Instant::now();
        type_with_gaps(&mut burst, base, &fast(&[0, 4, 4]));
        assert!(burst.is_burst());
        burst.reset();
        assert!(!burst.is_burst());
        // 复位之后第一个字符不该因为“距离上一次很久”而误判——它根本不看上一次。
        assert!(!burst.note_char(base + Duration::from_millis(4)));
    }

    // ===== 大段粘贴的占位符 =====

    fn text_pairs(names: &[&str]) -> Vec<(String, String)> {
        names
            .iter()
            .map(|name| ((*name).to_string(), format!("content of {name}")))
            .collect()
    }

    #[test]
    fn paste_placeholder_has_the_agreed_shape() {
        assert_eq!(
            next_paste_placeholder(1500, &[]),
            "[Pasted Content 1500 chars]"
        );
    }

    #[test]
    fn same_size_pastes_get_numbered_apart() {
        let first = next_paste_placeholder(2000, &[]);
        let one = text_pairs(&[&first]);
        assert_eq!(
            next_paste_placeholder(2000, &one),
            "[Pasted Content 2000 chars] #2"
        );
        let two = text_pairs(&[&first, "[Pasted Content 2000 chars] #2"]);
        assert_eq!(
            next_paste_placeholder(2000, &two),
            "[Pasted Content 2000 chars] #3"
        );
    }

    #[test]
    fn other_sizes_do_not_force_a_suffix() {
        let existing = text_pairs(&[
            "[Pasted Content 500 chars]",
            "[Pasted Content 900 chars] #2",
        ]);
        assert_eq!(
            next_paste_placeholder(2000, &existing),
            "[Pasted Content 2000 chars]"
        );
    }

    #[test]
    fn expanding_puts_the_real_text_back() {
        let pastes = text_pairs(&["[Pasted Content 20 chars]"]);
        assert_eq!(
            expand_pastes("say [Pasted Content 20 chars]!", &pastes),
            "say content of [Pasted Content 20 chars]!"
        );
    }

    #[test]
    fn expanding_handles_several_in_text_order() {
        let pastes = vec![
            ("[Pasted Content 10 chars]".to_string(), "AAA".to_string()),
            ("[Pasted Content 20 chars]".to_string(), "BBB".to_string()),
        ];
        assert_eq!(
            expand_pastes(
                "[Pasted Content 10 chars]-[Pasted Content 20 chars]",
                &pastes
            ),
            "AAA-BBB"
        );
    }

    #[test]
    fn a_deleted_placeholder_is_simply_not_expanded() {
        let pastes = text_pairs(&["[Pasted Content 20 chars]"]);
        assert_eq!(expand_pastes("nothing here", &pastes), "nothing here");
    }

    #[test]
    fn expanding_without_pastes_copies_the_text() {
        assert_eq!(expand_pastes("plain text", &[]), "plain text");
    }

    #[test]
    fn expanding_never_rescans_what_it_just_inserted() {
        // 原文里恰好含有另一个占位符的字样：只展开一遍。
        let pastes = vec![
            ("[Pasted Content 10 chars]".to_string(), "x".to_string()),
            ("[Pasted Content 30 chars]".to_string(), "y".to_string()),
        ];
        assert_eq!(
            expand_pastes("[Pasted Content 10 chars]", &pastes),
            "x",
            "插进去的内容不再被扫描"
        );
    }

    #[test]
    fn consuming_expansion_drops_only_what_it_used() {
        let mut pastes = vec![
            ("[Pasted Content 10 chars]".to_string(), "abc".to_string()),
            (
                "[Pasted Content 90 chars]".to_string(),
                "untouched".to_string(),
            ),
        ];
        let out = expand_pastes_consuming("say: [Pasted Content 10 chars]!", &mut pastes);
        assert_eq!(out, "say: abc!");
        assert_eq!(pastes.len(), 1, "没用到的配对留着");
        assert_eq!(pastes[0].1, "untouched");
    }

    #[test]
    fn consuming_keeps_a_base_placeholder_whose_extension_matched() {
        // ` #2` 扩展形是基本形的前缀关系：命中扩展形不该吃掉基本形。
        let mut pastes = vec![
            ("[Pasted Content 10 chars]".to_string(), "base".to_string()),
            (
                "[Pasted Content 10 chars] #2".to_string(),
                "ext".to_string(),
            ),
        ];
        let out = expand_pastes_consuming("x [Pasted Content 10 chars] #2 y", &mut pastes);
        assert_eq!(out, "x ext y");
        assert_eq!(pastes.len(), 1);
        assert_eq!(pastes[0].1, "base", "基本形还在");
    }

    // ===== 原子删除 =====

    /// 一个 20 字符的占位符。
    const PH: &str = "[Pasted Content 20 chars]";

    fn one_paste() -> Vec<(String, String)> {
        text_pairs(&[PH])
    }

    #[test]
    fn a_cursor_at_the_end_of_a_paste_takes_the_whole_thing() {
        let text = format!("ab{PH}");
        assert_eq!(
            placeholder_to_delete(&text, text.len(), &one_paste(), true),
            Some(2..text.len())
        );
    }

    #[test]
    fn a_cursor_inside_a_paste_takes_the_whole_thing() {
        let text = format!("ab{PH}");
        assert_eq!(
            placeholder_to_delete(&text, 6, &one_paste(), true),
            Some(2..text.len())
        );
    }

    #[test]
    fn a_cursor_at_the_start_is_ordinary_for_backspace() {
        let text = format!("ab{PH}");
        assert_eq!(placeholder_to_delete(&text, 2, &one_paste(), true), None);
        // 而 Delete 在开头就是要删它。
        assert_eq!(
            placeholder_to_delete(&text, 2, &one_paste(), false),
            Some(2..text.len())
        );
    }

    #[test]
    fn a_cursor_at_the_end_is_ordinary_for_delete() {
        let text = format!("{PH}ab");
        assert_eq!(
            placeholder_to_delete(&text, PH.len(), &one_paste(), false),
            None
        );
    }

    #[test]
    fn a_cursor_off_any_paste_takes_nothing() {
        let text = format!("xx {PH} tail");
        assert_eq!(placeholder_to_delete(&text, 1, &one_paste(), true), None);
    }

    #[test]
    fn the_right_paste_is_picked_out_of_a_prefix_duplicate() {
        let base = "[Pasted Content 10 chars]";
        let ext = "[Pasted Content 10 chars] #2";
        let pastes = text_pairs(&[base, ext]);
        let text = format!("{base} and {ext}");
        let end = text.len();
        assert_eq!(
            placeholder_to_delete(&text, end, &pastes, true),
            Some(end - ext.len()..end),
            "结尾那一个整个删掉，基本形不动"
        );
    }

    #[test]
    fn every_span_is_found_in_order() {
        let pastes = text_pairs(&["[Pasted Content 10 chars]", "[Pasted Content 20 chars]"]);
        let text = "a [Pasted Content 10 chars] b [Pasted Content 20 chars] c";
        let spans = placeholder_spans(text, &pastes);
        assert_eq!(spans.len(), 2);
        assert_eq!(&text[spans[0].clone()], "[Pasted Content 10 chars]");
        assert_eq!(&text[spans[1].clone()], "[Pasted Content 20 chars]");
    }

    // ===== 图片占位符 =====

    fn image_pairs(names: &[&str]) -> Vec<(String, PathBuf)> {
        names
            .iter()
            .map(|name| {
                (
                    (*name).to_string(),
                    PathBuf::from(format!("/tmp/{name}.png")),
                )
            })
            .collect()
    }

    #[test]
    fn image_placeholder_has_the_agreed_shape() {
        assert_eq!(next_image_placeholder(&image_pairs(&[])), "[Image #1]");
    }

    #[test]
    fn image_numbers_run_past_the_ones_in_hand() {
        let one = image_pairs(&["[Image #1]"]);
        assert_eq!(next_image_placeholder(&one), "[Image #2]");
        let two = image_pairs(&["[Image #1]", "[Image #2]"]);
        assert_eq!(next_image_placeholder(&two), "[Image #3]");
    }

    #[test]
    fn image_numbers_do_not_reuse_a_hole_left_by_a_deletion() {
        // 删掉 `#2` 之后下一张是 `#4`：按占位符字符串配对，重号就是歧义。
        let left = image_pairs(&["[Image #1]", "[Image #3]"]);
        assert_eq!(next_image_placeholder(&left), "[Image #4]");
    }

    #[test]
    fn the_placeholder_length_is_read_from_the_head_only() {
        assert_eq!(image_placeholder_len("[Image #12] more"), Some(11));
        assert_eq!(image_placeholder_len("[Image #1]"), Some(10));
        assert_eq!(image_placeholder_len("x [Image #1]"), None, "只认开头");
        assert_eq!(image_placeholder_len("[Image #x]"), None);
        assert_eq!(image_placeholder_len("[Image #]"), None);
        assert_eq!(image_placeholder_len("[Image #1"), None, "缺右括号");
    }

    #[test]
    fn ranges_keep_duplicates_in_text_order() {
        let text = "[Image #2] then [Image #1] and [Image #2] again";
        let ranges = image_placeholder_ranges(text);
        assert_eq!(ranges.len(), 3);
        assert_eq!(&text[ranges[0].clone()], "[Image #2]");
        assert_eq!(&text[ranges[1].clone()], "[Image #1]");
        assert_eq!(&text[ranges[2].clone()], "[Image #2]");
        assert_eq!(
            image_placeholder_occurrences(text),
            ["[Image #2]", "[Image #1]", "[Image #2]"]
        );
    }

    #[test]
    fn a_stray_prefix_is_stepped_over() {
        let text = "[Image #x] [Image #3]";
        let ranges = image_placeholder_ranges(text);
        assert_eq!(ranges.len(), 1);
        assert_eq!(&text[ranges[0].clone()], "[Image #3]");
    }

    #[test]
    fn images_are_distributed_to_the_message_that_carries_them() {
        // 两份合并草稿各带 `[Image #1]`：各归其主，按文本顺序。
        let texts = vec![
            "look [Image #1] here".to_string(),
            "and [Image #1] there".to_string(),
        ];
        let pairs = vec![
            ("[Image #1]".to_string(), PathBuf::from("/tmp/a.png")),
            ("[Image #1]".to_string(), PathBuf::from("/tmp/b.png")),
        ];
        assert_eq!(
            distribute_images(&texts, pairs),
            vec![
                vec![PathBuf::from("/tmp/a.png")],
                vec![PathBuf::from("/tmp/b.png")],
            ]
        );
    }

    #[test]
    fn an_unclaimed_path_rides_the_first_message() {
        let texts = vec!["no placeholder".to_string(), "also none".to_string()];
        let pairs = vec![("[Image #1]".to_string(), PathBuf::from("/tmp/lost.png"))];
        assert_eq!(
            distribute_images(&texts, pairs),
            vec![vec![PathBuf::from("/tmp/lost.png")], vec![]],
            "附件不能悄悄消失"
        );
    }

    #[test]
    fn annotating_pairs_each_placeholder_with_its_path_in_text_order() {
        let paths = [
            PathBuf::from("/h/.zeroth/image-cache/s/1.png"),
            PathBuf::from("/h/.zeroth/image-cache/s/2.jpg"),
        ];
        assert_eq!(
            annotate_image_placeholders("[Image #1] and [Image #2] compare", &paths),
            "[Image #1: /h/.zeroth/image-cache/s/1.png] and [Image #2: /h/.zeroth/image-cache/s/2.jpg] compare"
        );
    }

    #[test]
    fn annotating_leaves_a_text_without_images_alone() {
        assert_eq!(annotate_image_placeholders("just words", &[]), "just words");
        assert_eq!(
            annotate_image_placeholders("words and more", &[PathBuf::from("/tmp/x.png")]),
            "words and more\n[attached image: /tmp/x.png]"
        );
    }

    #[test]
    fn annotating_names_a_path_no_placeholder_claims() {
        let paths = [PathBuf::from("/tmp/a.png")];
        assert_eq!(
            annotate_image_placeholders("text", &paths),
            "text\n[attached image: /tmp/a.png]"
        );
    }

    #[test]
    fn annotating_ignores_a_bracket_that_is_not_a_placeholder() {
        assert_eq!(
            annotate_image_placeholders("[Image #x] stays", &[PathBuf::from("/tmp/a.png")]),
            "[Image #x] stays\n[attached image: /tmp/a.png]"
        );
    }

    #[test]
    fn a_placeholder_keeps_its_own_text_when_no_path_is_left() {
        assert_eq!(
            annotate_image_placeholders("[Image #1] seen", &[]),
            "[Image #1] seen"
        );
    }
}
