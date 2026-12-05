//! 代码围栏的语法着色（`docs/ui/markdown.md`），用一个**紧凑、不依赖外部词法库**
//! 的扫描器（`compact.rs`）。
//!
//! 早先的构建带着 `syntect` + `two_face`：约 250 份 TextMate 语法、一个 C 写的
//! oniguruma 引擎，以及首个代码块时解码的 `SyntaxSet`——约 1 MB 内嵌数据和 4.9 MB
//! 内存尖峰（`docs/ops/litemiyu-benchmark.md`），还让交叉编译到 Windows 需要 C
//! 工具链。本模块保持同一套对外接口——[`Highlighter`]、[`highlight`]、[`Seg`]、
//! [`CodeTheme`]——底层换成一个手写扫描器，只认终端回复里真正出现的东西：关键字、
//! 类型、函数、字符串、注释、数字、标签与属性。
//!
//! **前缀稳定**：一行完成之后的片段，只是“它之前的行（携带的多行注释/字符串状态）”
//! 加“它自己的正文”的纯函数，不看这一行之后的内容。往后追加永远不给已经发出的行
//! 重新上色，滚动区因此可以边流边落。**尚未完成**的那一行由调用方整个挡在滚动区
//! 之外（`ui::AssistantRenderer::in_code`），只有完成的行才提交。
//!
//! 配色是每个 [`CodeTheme`] 一张七角色的小色板，不是解析出来的 syntect 作用域树。
//! 用哪个主题由调用方点名——`/theme` 目录里一个条目对应一个
//! （`docs/ui/theme.md`），于是回复里的代码和它周围的界面出自同一套设计。

mod compact;

use std::collections::VecDeque;

use ratatui::style::Style;

use compact::{Compact, Palette};

/// 代码行里一段同样式文本（扫描器的角色，由当前主题解析成颜色）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seg {
    /// 这一段的文本。
    pub text: String,
    /// 解析后的样式（前景色，不带修饰）。
    pub style: Style,
}

/// 代码块或文件单元格用的语法主题——`/theme` 目录里一个条目对应一个
/// （`docs/ui/theme.md`）：每个都与它配套的界面色板同一家族，于是回复里的代码和
/// 周围的界面不会打架。[`CodeTheme::ALL`] 按目录顺序列出它们。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum CodeTheme {
    /// Catppuccin Mocha——默认。
    #[default]
    CatppuccinMocha,
    /// Catppuccin Macchiato。
    CatppuccinMacchiato,
    /// Catppuccin Frappé。
    CatppuccinFrappe,
    /// Catppuccin Latte——浅色。
    CatppuccinLatte,
    /// Atom 的 One Dark。
    OneDark,
    /// Dracula。
    Dracula,
    /// Nord。
    Nord,
    /// Gruvbox（深色）。
    GruvboxDark,
    /// Solarized（深色）。
    SolarizedDark,
    /// Monokai。
    Monokai,
    /// 终端自己的 ANSI 色板：每个角色都是命名色，于是代码跟着终端配色走。
    Ansi,
}

impl CodeTheme {
    /// 全部主题，按 `/theme` 目录的顺序。
    pub const ALL: [Self; 11] = [
        Self::CatppuccinMocha,
        Self::CatppuccinMacchiato,
        Self::CatppuccinFrappe,
        Self::CatppuccinLatte,
        Self::OneDark,
        Self::Dracula,
        Self::Nord,
        Self::GruvboxDark,
        Self::SolarizedDark,
        Self::Monokai,
        Self::Ansi,
    ];

    /// 主题在目录里的名字——`/theme` 选择器与 `bat --theme` 用的就是它。
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::CatppuccinMocha => "Catppuccin Mocha",
            Self::CatppuccinMacchiato => "Catppuccin Macchiato",
            Self::CatppuccinFrappe => "Catppuccin Frappe",
            Self::CatppuccinLatte => "Catppuccin Latte",
            Self::OneDark => "One Dark",
            Self::Dracula => "Dracula",
            Self::Nord => "Nord",
            Self::GruvboxDark => "Gruvbox Dark",
            Self::SolarizedDark => "Solarized Dark",
            Self::Monokai => "Monokai",
            Self::Ansi => "ansi",
        }
    }
}

/// 主题下的**纯文本**颜色：那个主题的默认前景色，给没上色的文本用（不认识的
/// 语言、`text`，或者没有 info string 的缩进代码块），好让它和**上色**代码块里
/// 未归类 token 的颜色一致。ANSI 主题的纯文本就是终端默认色。
#[must_use]
pub fn plain_style(code: CodeTheme) -> Style {
    Palette::of(code).plain
}

/// 一个代码围栏的**增量**高亮器：用 [`Highlighter::line`] 一行一行喂，跨行状态
/// 自己带着。`Clone` 让流式渲染器能**探一眼**还没完成的当前行，而不打乱这一行完成
/// 后要接着用的状态。见模块文档。
#[derive(Debug, Clone)]
pub struct Highlighter {
    compact: Compact,
    /// 这个块用的主题——在开栅栏时就定下，于是跨越 `/theme` 切换的块在整块重绘
    /// 之前一直是一套配色。
    code: CodeTheme,
}

impl Highlighter {
    /// `lang`（围栏的 info string）在 `code` 主题下的高亮器。不认识的语言、以及
    /// 纯文本，每行给一个 [`plain_style`] 片段。
    #[must_use]
    pub fn new(lang: Option<&str>, code: CodeTheme) -> Self {
        Self {
            compact: Compact::new(lang),
            code,
        }
    }

    /// 这个块是不是纯文本（不认识/`text` 语言，或者缩进代码块）。
    #[must_use]
    pub fn is_plain(&self) -> bool {
        self.compact.is_plain()
    }

    /// 高亮下一行源码 `line`（不带行尾换行），并推进跨行状态。
    #[must_use]
    pub fn line(&mut self, line: &str) -> Vec<Seg> {
        let palette = Palette::of(self.code);
        let mut segs: Vec<Seg> = self
            .compact
            .line(line, &palette)
            .into_iter()
            .map(|(text, style)| Seg { text, style })
            .collect();
        if segs.is_empty() {
            // 空行也得有一个片段，渲染方才有东西可画。
            segs.push(Seg {
                text: String::new(),
                style: palette.plain,
            });
        }
        segs
    }
}

/// 把 `lines`（一个代码围栏的源码）整体高亮成带样式的片段，从左到右串起跨行状态。
/// 每行拼回去都等于原文。增量 [`Highlighter`] 之上的薄批量包装。
#[must_use]
pub fn highlight(lines: &[&str], lang: Option<&str>, code: CodeTheme) -> Vec<Vec<Seg>> {
    let mut highlighter = Highlighter::new(lang, code);
    lines.iter().map(|line| highlighter.line(line)).collect()
}

/// 一份缓存认的是哪套参数：语言、主题、制表符宽度。任何一样变了就整份重来。
#[derive(Debug, Clone, PartialEq, Eq)]
struct Key {
    lang: Option<String>,
    code: CodeTheme,
    tab_width: usize,
}

/// 缓存保留的完整行：从头起的若干行、从尾起的若干行，以及“窗口”大小。
///
/// 窗口存在的原因是**探看**：一个只显示 `N` 行的流式预览只需要最早和最新的
/// `N` 行，中间那些行纯粹是为了把语法状态接力下来才被高亮过一次，高亮完就可以丢掉
/// （`docs/ui/write-streaming.md`）。没有窗口时 `tail` 永远是空的、`head` 装下所有
/// 完整行。
#[derive(Debug, Default, Clone)]
struct Kept {
    /// 从头起的完整行；有窗口时最多 `window` 行。
    head: Vec<Vec<Seg>>,
    /// 窗口之外最新的若干行，最老的在前。
    tail: VecDeque<Vec<Seg>>,
    /// 头尾各留几行；`None` 表示全留。
    window: Option<usize>,
}

impl Kept {
    /// 收下一行，按窗口决定放头、放尾还是丢掉。
    fn push(&mut self, segs: Vec<Seg>) {
        match self.window {
            Some(window) if self.head.len() >= window => {
                self.tail.push_back(segs);
                if self.tail.len() > window {
                    self.tail.pop_front();
                }
            }
            _ => self.head.push(segs),
        }
    }

    /// 现在占着多少行的片段。
    fn retained(&self) -> usize {
        self.head.len() + self.tail.len()
    }
}

/// 一次缓存更新的结果：完整行、以及还没写完的那一行的片段。
///
/// 单独一个类型，是因为这两样东西对调用方是**两种**数据：完整行可以进滚动区、
/// 可以冻结，未完成的那一行只能探看。
///
/// 内部字段刻意分成“读到哪儿”（[`Frontier`]）、“留了什么”（[`Kept`]）和“最后
/// 那半行”（[`Partial`]）三块：原来那版把它们平铺成七个字段，`update` 的每个分支
/// 都要同时照顾其中四个。
#[derive(Clone, Default)]
pub struct LineCache {
    /// 这缓存是给哪套参数算的；`None` 表示还没算过。
    key: Option<Key>,
    /// 已经吃掉的完整行之后的高亮器状态——下一行（和半行）从这里接着来。
    state: Option<Highlighter>,
    /// 保留的完整行。
    kept: Kept,
    /// 完整行一共有几行、覆盖了正文的多少字节（连同换行）。
    frontier: Frontier,
    /// 还没写完的最后一行。
    partial: Option<Partial>,
}

/// 缓存在正文里读到哪儿了。
#[derive(Debug, Default, Clone, Copy)]
struct Frontier {
    /// 完整行有几行。
    complete: usize,
    /// 这些完整行覆盖的字节数（含每行的换行）。
    consumed: usize,
}

/// 还没写完的最后一行：它的片段，以及算这些片段时正文有多长。
///
/// 记住长度是为了**只在正文真的变了**时重算——流式追加每来一个字节都会调
/// `update`，但只有当前行变长才需要重新切词。
#[derive(Debug, Clone)]
struct Partial {
    bytes: usize,
    segs: Vec<Seg>,
}

impl std::fmt::Debug for LineCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LineCache")
            .field("key", &self.key)
            .field("window", &self.kept.window)
            .field("complete", &self.frontier.complete)
            .field("retained", &self.kept.retained())
            .field("consumed", &self.frontier.consumed)
            .field("partial", &self.partial.is_some())
            .finish_non_exhaustive()
    }
}

impl LineCache {
    /// 一份只保留**最前**和**最新**各 `lines` 个完整行（再加未写完的最后一行）
    /// 的缓存——一个 `lines` 行的探看窗，从两头都看得到。
    #[must_use]
    pub fn windowed(lines: usize) -> Self {
        Self {
            kept: Kept {
                window: Some(lines),
                ..Kept::default()
            },
            ..Self::default()
        }
    }

    /// 把缓存推进到 `text`：按 `lang`、`code` 主题高亮，制表符展开成 `tab_width`
    /// 个空格。
    ///
    /// 期望 `text` **延长**缓存上次看到的正文——流式值只会变长——于是只高亮新完成
    /// 的那几行。没延长（比已经读过的行还短，或者断行位置变了）、或者语言/主题/
    /// 制表符宽度变了，就从头重建。
    pub fn update(&mut self, text: &str, lang: Option<&str>, code: CodeTheme, tab_width: usize) {
        let key = Key {
            lang: lang.map(str::to_string),
            code,
            tab_width,
        };
        if self.key.as_ref() != Some(&key) || !self.extends(text) {
            self.restart(key, lang, code);
        }
        // 重建之后 `state` 一定在；`get_or_insert` 只是让类型系统放心。
        let state = self
            .state
            .get_or_insert_with(|| Highlighter::new(lang, code));

        // 新完成的完整行，一行一行喂给高亮器。
        while let Some(at) = text[self.frontier.consumed..].find('\n') {
            let start = self.frontier.consumed;
            let line = &text[start..start + at];
            self.kept.push(state.line(&spaced(line, tab_width)));
            self.frontier.complete += 1;
            self.frontier.consumed = start + at + 1;
            self.partial = None;
        }

        // 剩下的半行：正文末尾变了才重算。
        let rest = &text[self.frontier.consumed..];
        if rest.is_empty() {
            self.partial = None;
        } else if self
            .partial
            .as_ref()
            .is_none_or(|partial| partial.bytes != text.len())
        {
            self.partial = Some(Partial {
                bytes: text.len(),
                // 半行在**状态的一份副本**上高亮：没完成的行不能推进跨行状态。
                segs: state.clone().line(&spaced(rest, tab_width)),
            });
        }
    }

    /// `text` 是否延长了缓存已经读完的正文：至少不短于它，且上次读到的那一行确实
    /// 以换行收尾。
    fn extends(&self, text: &str) -> bool {
        self.frontier.consumed <= text.len()
            && (self.frontier.consumed == 0 || text.as_bytes()[self.frontier.consumed - 1] == b'\n')
    }

    /// 从零开始：换一套高亮器状态，但**留住窗口大小**。
    fn restart(&mut self, key: Key, lang: Option<&str>, code: CodeTheme) {
        let window = self.kept.window;
        *self = Self {
            key: Some(key),
            state: Some(Highlighter::new(lang, code)),
            kept: Kept {
                window,
                ..Kept::default()
            },
            ..Self::default()
        };
    }

    /// 第 `at` 行（从 0 数起）的片段：缓存留着的某个完整行，或者未写完的最后一行。
    /// 越界返回 `None`，被窗口放掉的完整行也是 `None`。
    #[must_use]
    pub fn line(&self, at: usize) -> Option<&[Seg]> {
        if let Some(line) = self.kept.head.get(at) {
            return Some(line);
        }
        if at < self.frontier.complete {
            // 头之后的完整行分两段：中间被放掉的，和尾部留着的。
            let held_tail = self.kept.tail.len();
            let first_tail = self.frontier.complete.saturating_sub(held_tail);
            return at
                .checked_sub(first_tail)
                .and_then(|offset| self.kept.tail.get(offset))
                .map(Vec::as_slice);
        }
        if at == self.frontier.complete {
            return self.partial();
        }
        None
    }

    /// 它两头各留几行；保留全部行时是 `None`。
    #[must_use]
    pub const fn window(&self) -> Option<usize> {
        self.kept.window
    }

    /// 它现在握着多少个完整行的片段——全部行，或者窗口的头尾。也就是它的代价，
    /// 以行计。
    #[must_use]
    pub fn retained(&self) -> usize {
        self.kept.retained()
    }

    /// 未写完的那一行的片段；正文为空、或者正好以换行结尾时是 `None`。
    #[must_use]
    pub fn partial(&self) -> Option<&[Seg]> {
        self.partial.as_ref().map(|partial| partial.segs.as_slice())
    }

    /// 正文一共几行，算法与 [`str::lines`] 一致：完整行加上未写完的那一行。
    #[must_use]
    pub fn line_count(&self) -> usize {
        self.frontier.complete + usize::from(self.partial.is_some())
    }
}

/// 一行源码在送上高亮器之前的整理：去掉行尾的 `\r`（终端里的 CRLF），把制表符
/// 展开成 `tab_width` 个空格——扫描器不认制表符，展开之后列数也对得上。
fn spaced(line: &str, tab_width: usize) -> String {
    let line = line.strip_suffix('\r').unwrap_or(line);
    if line.contains('\t') {
        line.replace('\t', &" ".repeat(tab_width))
    } else {
        line.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::style::Color;

    /// 一行片段拼回去的文本。
    fn joined(segs: &[Seg]) -> String {
        segs.iter().map(|seg| seg.text.as_str()).collect()
    }

    /// 文本里含 `needle` 的第一段的样式。
    fn style_of(line: &str, lang: &str, needle: &str) -> Style {
        let segs = highlight(&[line], Some(lang), CodeTheme::default())
            .pop()
            .unwrap();
        for seg in &segs {
            if seg.text.contains(needle) {
                return seg.style;
            }
        }
        panic!("{needle:?} 没出现在 {line:?} 里 -> {segs:?}");
    }

    #[test]
    fn a_pathological_line_renders_plain_within_the_frame_budget() {
        // 机器转储式的超长行（压缩过的 JSON）一旦超过上限就整个跳过扫描：文本逐字节
        // 原样返回、纯色，而且快到流式预览能每帧重画它一次。
        let line: String = "{\"k\":123,\"deep\":[1,2,3]},".repeat(2500);
        assert!(line.len() > compact::MAX_LINE_BYTES);
        let start = std::time::Instant::now();
        let segs = highlight(&[&line], Some("json"), CodeTheme::default())
            .pop()
            .unwrap();
        let elapsed = start.elapsed();
        assert_eq!(joined(&segs), line, "文本原样生还");
        assert!(
            segs.iter()
                .all(|seg| seg.style == plain_style(CodeTheme::default())),
            "超长行整行纯色，绝不给一半上色"
        );
        assert!(
            elapsed < std::time::Duration::from_millis(50),
            "被限流的那条路径必须留在一帧预算以内，用了 {elapsed:?}"
        );
    }

    #[test]
    fn matches_that_never_advance_do_not_spin_the_parser() {
        // 这几行曾让解析器永不返回：语法一直匹配“不消费”的前瞻。高亮跑在 UI
        // 线程上，于是一个 Svelte 文件单元格能按 100% CPU 冻住整个界面。每个用例
        // 跑在自己的线程里，回归时是失败而不是挂住整套测试。
        const CASES: [(&str, &[&str]); 2] = [
            ("svelte", &["<p>{count /* first", "   second */}</p>"]),
            ("scala", &[":s@/"]),
        ];
        for (lang, lines) in CASES {
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let _ = tx.send(highlight(lines, Some(lang), CodeTheme::default()));
            });
            let rendered = rx
                .recv_timeout(std::time::Duration::from_secs(10))
                .unwrap_or_else(|_| panic!("解析器在 {lang} {lines:?} 上打转"));
            let text: Vec<String> = rendered.iter().map(|segs| joined(segs)).collect();
            assert_eq!(text, lines, "{lang}：每一行仍然完整渲染");
        }
    }

    #[test]
    fn segments_concatenate_back_to_the_source_line() {
        for line in [
            "def guessing_game():",
            "    print(\"🎮 Welcome!\")  # hi",
            "x = random.randint(1, 100)",
            "return f\"got {n}\"",
        ] {
            let segs = highlight(&[line], Some("python"), CodeTheme::default())
                .pop()
                .unwrap();
            assert_eq!(joined(&segs), line, "能拼回去");
        }
    }

    #[test]
    fn keywords_strings_and_functions_get_distinct_colours() {
        // 不写死主题的 RGB，只断言这些 token **上色了**，且各类之间彼此不同——
        // 那才证明这是真语法着色。
        let kw = style_of("def f():", "python", "def").fg;
        let func = style_of("def f():", "python", "f").fg;
        let string = style_of("x = \"hi\"", "python", "\"hi\"").fg;
        let number = style_of("x = 100", "python", "100").fg;
        for (name, color) in [
            ("keyword", kw),
            ("function", func),
            ("string", string),
            ("number", number),
        ] {
            assert!(color.is_some(), "{name} 应该上色");
        }
        assert_ne!(kw, string, "关键字和字符串必须不同");
        assert_ne!(kw, number, "关键字和数字必须不同");
        assert_ne!(string, func, "字符串和函数必须不同");
    }

    #[test]
    fn python_hash_is_a_comment_but_a_css_id_selector_is_not() {
        // 老扫描器的毛病：开头一个 `#` 在**每种**语言里都被当成行注释，于是 CSS 的
        // `#id { … }` 选择器被当成注释压暗。
        let py_comment = style_of("x = 1  # note", "python", "# note").fg;
        let css_selector = style_of("#message { color: blue; }", "css", "message").fg;
        assert!(py_comment.is_some(), "python 的 # 是注释");
        assert!(css_selector.is_some(), "CSS 的 #id 是选择器，要上色");
        assert_ne!(
            py_comment, css_selector,
            "CSS 的 id 选择器不能和注释一个颜色"
        );
    }

    #[test]
    fn html_tags_are_highlighted_including_embedded_css() {
        let lines = [
            "<!DOCTYPE html>",
            "<style>",
            "  #message { color: blue; }",
            "</style>",
        ];
        let out = highlight(&lines, Some("html"), CodeTheme::default());
        assert!(
            out[0]
                .iter()
                .any(|seg| seg.text.contains("html") && seg.style.fg.is_some()),
            "html 标签名上色：{:?}",
            out[0]
        );
        let colours: Vec<_> = out[2].iter().filter_map(|seg| seg.style.fg).collect();
        assert!(colours.len() > 1, "内嵌 CSS 是多色的：{:?}", out[2]);
    }

    #[test]
    fn a_multiline_string_carries_across_lines() {
        let lines = ["doc = \"\"\"", "multi", "line\"\"\"", "code = 1"];
        let out = highlight(&lines, Some("python"), CodeTheme::default());
        let string_fg = style_of("x = \"hi\"", "python", "\"hi\"").fg;
        assert!(
            out[1].iter().all(|seg| seg.style.fg == string_fg),
            "中间那一行整行是字符串色：{:?}",
            out[1]
        );
        assert_eq!(joined(&out[1]), "multi");
    }

    #[test]
    fn incremental_line_by_line_equals_batch_highlight() {
        // 增量版（每行一次 `.line()`，自己带着跨行状态）必须与批量版逐字节相同。
        for (lang, lines) in [
            (
                Some("python"),
                &["x = \"\"\"", "multi", "line\"\"\"", "y = f(1)"][..],
            ),
            (Some("rust"), &["fn main() {", "    let c = 'x';", "}"][..]),
            (Some("html"), &["<div>", "  <span>hi</span>", "</div>"][..]),
            (None, &["def f():", "    return 1"][..]),
            (Some("text"), &["plain", "output"][..]),
        ] {
            let batch = highlight(lines, lang, CodeTheme::default());
            let mut highlighter = Highlighter::new(lang, CodeTheme::default());
            let incremental: Vec<Vec<Seg>> =
                lines.iter().map(|line| highlighter.line(line)).collect();
            assert_eq!(incremental, batch, "lang={lang:?}");
        }
    }

    #[test]
    fn unknown_and_plain_languages_are_not_highlighted() {
        for lang in [Some("text"), Some("definitely-not-a-language"), None] {
            let segs = highlight(&["def f():"], lang, CodeTheme::default())
                .pop()
                .unwrap();
            assert_eq!(
                segs,
                vec![Seg {
                    text: "def f():".into(),
                    style: plain_style(CodeTheme::default())
                }],
                "lang={lang:?}"
            );
        }
    }

    #[test]
    fn a_committed_line_never_recolours_when_more_lines_arrive() {
        // 前缀稳定：一行一旦“完成”（后面还有行），它的片段就冻住了——这正是
        // `stable_commit` 依赖的性质。
        let full = "x = \"\"\"\nhello\nworld\n\"\"\"\ny = f(1)";
        let rows_of = |text: &str| -> Vec<Vec<Seg>> {
            let lines: Vec<&str> = text.split('\n').collect();
            highlight(&lines, Some("python"), CodeTheme::default())
        };
        let mut committed: Vec<Vec<Seg>> = Vec::new();
        for end in 1..=full.len() {
            if !full.is_char_boundary(end) {
                continue;
            }
            let rows = rows_of(&full[..end]);
            let stable = rows.len().saturating_sub(1); // 扣下最后一行
            for (at, row) in rows.iter().enumerate().take(stable) {
                match committed.get(at) {
                    Some(frozen) => assert_eq!(frozen, row, "代码第 {at} 行被重新上色了"),
                    None => committed.push(row.clone()),
                }
            }
        }
    }

    #[test]
    fn the_code_themes_follow_the_catalog_and_every_one_resolves() {
        // 每个 `/theme` 条目一个代码主题，都能用，且互不重名。
        let mut seen = std::collections::HashSet::new();
        for code in CodeTheme::ALL {
            assert!(seen.insert(code.name()), "{code:?}：主题名重复");
            let segs = highlight(&["def f():"], Some("python"), code)
                .pop()
                .unwrap();
            assert_eq!(joined(&segs), "def f():", "{code:?} 能拼回去");
            assert!(
                segs.iter().any(|seg| seg.style.fg.is_some()),
                "{code:?}：关键字行没上色"
            );
        }
        assert_eq!(CodeTheme::default(), CodeTheme::CatppuccinMocha);
        assert_eq!(CodeTheme::default().name(), "Catppuccin Mocha");
    }

    #[test]
    fn two_themes_colour_the_same_keyword_differently() {
        let under = |code: CodeTheme| {
            highlight(&["def f():"], Some("python"), code)
                .pop()
                .unwrap()
                .into_iter()
                .find(|seg| seg.text.contains("def"))
                .expect("关键字那一段")
                .style
                .fg
        };
        let mocha = under(CodeTheme::CatppuccinMocha);
        let dracula = under(CodeTheme::Dracula);
        assert!(mocha.is_some() && dracula.is_some());
        assert_ne!(mocha, dracula, "两个主题对关键字的颜色不同");
        assert_ne!(
            plain_style(CodeTheme::CatppuccinMocha),
            plain_style(CodeTheme::CatppuccinLatte),
            "浅色主题的纯文本是深色，深色主题的是浅色"
        );
    }

    #[test]
    fn the_ansi_theme_uses_the_terminal_palette_never_rgb() {
        // `ansi` 主题里每一段都是命名/索引色，于是代码跟着终端的配色走；纯文本就是
        // 终端默认前景色。
        for line in ["def f():", "x = \"hi\"  # note", "return 100"] {
            for seg in highlight(&[line], Some("python"), CodeTheme::Ansi)
                .pop()
                .unwrap()
            {
                assert!(
                    !matches!(seg.style.fg, Some(Color::Rgb(..))),
                    "{line:?}：ANSI 主题的片段只穿色板色，得到 {:?}",
                    seg.style.fg
                );
            }
        }
        assert_eq!(
            plain_style(CodeTheme::Ansi).fg,
            None,
            "ANSI 主题的纯文本就是终端默认色"
        );
    }

    #[test]
    fn a_highlighter_keeps_the_theme_it_opened_with() {
        let mut mocha = Highlighter::new(Some("python"), CodeTheme::CatppuccinMocha);
        let first = mocha.line("def f():");
        let again = mocha.line("def g():");
        assert_eq!(first[0].style, again[0].style, "同一主题下逐行一致");
        assert_eq!(
            first,
            highlight(&["def f():"], Some("python"), CodeTheme::CatppuccinMocha).remove(0)
        );
    }

    // ===== 增量行缓存（docs/ui/write-streaming.md） =====

    /// 从头整体高亮一遍 `text` 会得到什么：完整行，以及从这些行接着解析出来的
    /// 未完成最后一行——这就是缓存的全部契约。
    fn whole(text: &str, lang: Option<&str>) -> (Vec<Vec<Seg>>, Option<Vec<Seg>>) {
        let (done, partial) = match text.rfind('\n') {
            Some(at) => (&text[..at], &text[at + 1..]),
            None => ("", text),
        };
        let mut highlighter = Highlighter::new(lang, CodeTheme::default());
        let lines: Vec<Vec<Seg>> = if text.contains('\n') {
            done.split('\n')
                .map(|line| highlighter.line(&line.replace('\t', "    ")))
                .collect()
        } else {
            Vec::new()
        };
        let partial =
            (!partial.is_empty()).then(|| highlighter.line(&partial.replace('\t', "    ")));
        (lines, partial)
    }

    /// 缓存留着的每个完整行，按行号——被窗口放掉的是 `None`。
    fn kept(cache: &LineCache) -> Vec<Option<Vec<Seg>>> {
        let complete = cache.line_count() - usize::from(cache.partial().is_some());
        (0..complete)
            .map(|at| cache.line(at).map(<[Seg]>::to_vec))
            .collect()
    }

    /// 不设窗口的缓存里的每个完整行。
    fn complete(cache: &LineCache) -> Vec<Vec<Seg>> {
        kept(cache)
            .into_iter()
            .map(|line| line.expect("没有窗口的缓存留得住每一行"))
            .collect()
    }

    #[test]
    fn a_windowed_line_cache_keeps_only_its_first_and_newest_lines() {
        let text: String = (1..=100).map(|i| format!("x_{i} = {i}\n")).collect();
        let mut cache = LineCache::windowed(3);
        cache.update(&text, Some("python"), CodeTheme::default(), 4);
        assert_eq!(cache.line_count(), 100);
        let held: Vec<usize> = (0..100).filter(|&at| cache.line(at).is_some()).collect();
        assert_eq!(held, [0, 1, 2, 97, 98, 99]);
        assert_eq!(cache.retained(), 6, "别的都没留");
        assert_eq!(cache.line(100), None, "正文以换行结尾");
        cache.update(
            &format!("{text}y = "),
            Some("python"),
            CodeTheme::default(),
            4,
        );
        assert_eq!(
            cache.line(100).map(joined).as_deref(),
            Some("y = "),
            "未完成的行排在最新的完整行之后"
        );
        assert_eq!(cache.retained(), 6);
    }

    #[test]
    fn a_windowed_line_cache_colours_what_it_keeps_exactly_as_the_whole_text() {
        // 第一行打开的文档字符串在最后才闭合：如果窗口把语法状态和那些行一起丢掉，
        // 最新的行就会被当成代码上色。
        let mut text = String::from("def f():\n    \"\"\"Doc\n");
        for i in 0..30 {
            text.push_str(&format!("    still doc {i}\n"));
        }
        text.push_str("    \"\"\"\n\treturn 1  # done\n");
        let mut cache = LineCache::windowed(2);
        for (at, _) in text.char_indices().skip(1).chain([(text.len(), ' ')]) {
            let prefix = &text[..at];
            cache.update(prefix, Some("python"), CodeTheme::default(), 4);
            let (lines, partial) = whole(prefix, Some("python"));
            for (i, line) in lines.iter().enumerate() {
                let edge = i < 2 || i + 2 >= lines.len();
                assert_eq!(
                    cache.line(i).map(<[Seg]>::to_vec),
                    edge.then(|| line.clone()),
                    "{prefix:?} 的第 {i} 行"
                );
            }
            assert_eq!(cache.partial(), partial.as_deref(), "{prefix:?} 的半行");
        }
    }

    #[test]
    fn a_windowed_line_cache_stays_a_window_through_a_rebuild() {
        // 语言可能在内容之后才到：重建要重读整段正文，而且仍旧只留一个窗口。
        let text: String = (1..=50).map(|i| format!("v{i} = \"s\"\n")).collect();
        let mut cache = LineCache::windowed(2);
        cache.update(&text, None, CodeTheme::default(), 4);
        cache.update(&text, Some("python"), CodeTheme::default(), 4);
        assert_eq!(cache.retained(), 4);
        let (lines, _) = whole(&text, Some("python"));
        assert_eq!(cache.line(0).map(<[Seg]>::to_vec), Some(lines[0].clone()));
        assert_eq!(cache.line(49).map(<[Seg]>::to_vec), Some(lines[49].clone()));
    }

    #[test]
    fn a_line_cache_fed_a_growing_text_matches_highlighting_it_whole() {
        let text = "def f():\n    \"\"\"Doc\n    still doc\n    \"\"\"\n\treturn 1  # done\n";
        let mut cache = LineCache::default();
        for (at, _) in text.char_indices().skip(1).chain([(text.len(), ' ')]) {
            let prefix = &text[..at];
            cache.update(prefix, Some("python"), CodeTheme::default(), 4);
            let (lines, partial) = whole(prefix, Some("python"));
            assert_eq!(complete(&cache), lines, "{prefix:?} 的完整行");
            assert_eq!(cache.partial(), partial.as_deref(), "{prefix:?} 的半行");
        }
    }

    #[test]
    fn a_line_cache_highlights_each_complete_line_once() {
        let mut cache = LineCache::default();
        cache.update("a = 1\nb = 2\n", Some("python"), CodeTheme::default(), 4);
        let first = complete(&cache)[0].clone();
        // 正文变长时，已经高亮过的行一个都不重读。
        cache.update(
            "a = 1\nb = 2\nc = ",
            Some("python"),
            CodeTheme::default(),
            4,
        );
        assert_eq!(complete(&cache).len(), 2);
        assert_eq!(complete(&cache)[0], first);
        assert_eq!(joined(cache.partial().expect("有个半行")), "c = ");
    }

    #[test]
    fn a_line_cache_rebuilds_for_a_new_language_a_new_theme_or_a_shorter_text() {
        let text = "x = \"s\"\n";
        let mut cache = LineCache::default();
        cache.update(text, None, CodeTheme::default(), 4);
        assert_eq!(complete(&cache), whole(text, None).0);
        cache.update(text, Some("python"), CodeTheme::default(), 4);
        assert_eq!(complete(&cache), whole(text, Some("python")).0);
        cache.update(text, Some("python"), CodeTheme::Dracula, 4);
        let mut dracula = Highlighter::new(Some("python"), CodeTheme::Dracula);
        assert_eq!(complete(&cache), [dracula.line("x = \"s\"")]);
        cache.update("y\n", Some("python"), CodeTheme::Dracula, 4);
        assert_eq!(complete(&cache).len(), 1);
        assert_eq!(joined(&complete(&cache)[0]), "y");
    }

    #[test]
    fn a_line_cache_expands_tabs_and_drops_carriage_returns() {
        let mut cache = LineCache::default();
        cache.update("\tone\r\ntwo\r", None, CodeTheme::default(), 4);
        assert_eq!(joined(&complete(&cache)[0]), "    one");
        assert_eq!(joined(cache.partial().expect("有个半行")), "two");
        assert_eq!(cache.line_count(), 2);
    }

    #[test]
    fn a_line_cache_counts_lines_the_way_str_lines_does() {
        for text in ["", "a", "a\n", "a\nb", "a\nb\n", "\n", "\n\n", "a\r\n"] {
            let mut cache = LineCache::default();
            cache.update(text, None, CodeTheme::default(), 4);
            assert_eq!(cache.line_count(), text.lines().count(), "{text:?}");
        }
    }
}
