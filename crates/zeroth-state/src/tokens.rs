//! 估算一段文本要花多少 token——不需要分词器；再用各家 provider 自己报的用量
//! 反过来修正这个估算。见 `docs/architecture/token-estimate.md`。
//!
//! **[`estimate`]** 与具体 provider 无关。本应用接入的 provider 用十几种词表分词
//! （OpenAI 的 `o200k_base`、Anthropic 的、Gemini 的 SentencePiece、Llama 的、
//! Qwen 的……），客户端一个都不带，所以任何本地计数都不可能同时对得上一种以上，
//! 估算也从不假装自己是其中某一种。它只模拟所有 BPE 分词器共有的行为：
//!
//! - 常见词连同前面的空格算一个 token，长词、生僻词拆成几个；
//! - 数字三个一组，一串缩进算一个 token，标点成簇；
//! - 一个汉字接近一个 token，随机 base64 大约 1.5 个字符一个 token。
//!
//! 一遍扫描，不要词表、不要正则、不分配。曾对 `o200k_base` 与 `cl100k_base`
//! 在代码、工具输出和十六种语言上拟合：英语、代码、工具输出落在两者几个百分点
//! 以内，两边分歧的地方取中间（偏向更新的、更密的那份）。
//!
//! 启发式估不出来的两件事——这个 provider 的分词器对同样文本多切 15%，以及它的
//! 对话框架和工具 schema 渲染成什么样——provider 每轮自己在用量报告里讲。
//! **[`Calibration`]** 从前一种里学比例，**[`ContextMeter`]** 管后一种：上下文
//! 表读 provider 对上一次请求的计数，再加上“此后变化的部分”按学到的比例折算。

use std::cmp::Ordering;

/// 权重一律以**千分之一 token** 为单位累加：词尾的四分之一 token 和零碎的分数
/// 先加起来，最后再一次性四舍五入，免得每一小段各舍一次、误差层层放大。
const UNIT: u64 = 1000;

/// 词的第一段覆盖这么多字母……
const WORD_HEAD: u64 = 6;
/// ……之后每多一个字母按四分之一 token 计：生僻词、长词会被切成几段。
const WORD_TAIL: u64 = 250;
/// 全大写的一段（`HTTP`、`MAX`）：大约六个字母一个 token。
const CAPS: u64 = 167;
/// 数字最多三个一组的长度。
const DIGITS: u64 = 3;
/// 一串标点（`();`、`::`、`-->`）：大约五个字符一个 token，最少一个。
const PUNCT: u64 = 200;
/// 词首的单字符标点（`(self`、`"name`）：它通常并进那个词的 token……
const LEAD_WORD: u64 = 500;
/// ……当它是路径、URL、标识符常用字符（[`JOINERS`]）时几乎一定并进去。
const LEAD_JOIN: u64 = 150;
/// 会把后面那个词拉到自己这边的标点：`/home`、`.rs`、`_id`、`-x`、`?q`、`&page`。
const JOINERS: &[u8] = b"/._-'@$#?&%\\<*!+=";
/// 连续两个以上空格（缩进、列对齐），或者结尾的空格：整串算一个 token。
const SPACE_RUN: u64 = 1300;
/// 数字前面那个空格自己占一个 token——没有哪个 BPE 预分词器会把空格和后面的
/// 数字并起来。
const SPACE_DIGIT: u64 = 1500;
/// 一串换行，连同夹在中间的缩进空格。
const BREAK: u64 = 750;
/// 每个带变音符号的拉丁字母，在所属词之外另计：`ü`、`é`、`ñ` 会把词切开，
/// 纯 ASCII 的词不会。
const ACCENT: u64 = 400;
/// 每个西里尔字母——词表收西里尔词几乎和收英文词一样全。
const CYRILLIC: u64 = 300;
/// 希腊、亚美尼亚、格鲁吉亚、希伯来、阿拉伯及其周边文字的每个字母。
const ALPHABET: u64 = 500;
/// 印度系文字、泰文、老挝文、藏文、缅甸文、高棉文、埃塞俄比亚文，以及表里没点名的
/// 任何文字，每个字母。
const ABUGIDA: u64 = 550;
/// 每个汉字、假名、谚文音节。
const CJK: u64 = 850;
/// 每个 emoji 或图形符号。
const EMOJI: u64 = 2200;
/// emoji 序列里的每个零宽连接符、变体选择符、肤色调制符。
const JOINER: u64 = 600;
/// 看起来随机的 base64 串的每个字符：约 1.5 个字符一个 token，而同长度的词只要
/// 四个五个。
const BLOB: u64 = 690;
/// 一段要多长才有资格被看成随机……
const BLOB_MIN_LEN: usize = 20;
/// ……以及每百个字符里它的大小写或数字必须翻转多少次。词、路径、标识符只翻
/// 寥寥几次，base64 隔一个字符就翻。
const BLOB_FLIPS: usize = 35;

/// 一个字符在某次估算里算哪一类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// 小写拉丁字母。
    Lower,
    /// 大写拉丁字母。
    Upper,
    /// 带变音符号的拉丁字母。
    Accent,
    /// 西里尔字母。
    Cyrillic,
    /// 希腊、希伯来、阿拉伯等。
    Alphabet,
    /// 印度系、泰、藏、缅等。
    Abugida,
    /// 汉字、假名、谚文。
    Cjk,
    /// 数字（含非 ASCII 数字）。
    Digit,
    /// 空格与制表符。
    Space,
    /// 换行。
    Break,
    /// 标点与符号。
    Punct,
    /// emoji 与图形符号。
    Emoji,
    /// 连接 emoji 序列的那些不可见字符。
    Joiner,
    /// 其余控制字符。
    Control,
}

impl Kind {
    /// 这个类别的字符能不能构成一个词。
    const fn joins_word(self) -> bool {
        // 词只由各种“字母”组成；这里反向列出不参与构词的类别，将来新增的字母
        // 类别默认就会并进词里。
        !matches!(
            self,
            Self::Cjk
                | Self::Digit
                | Self::Space
                | Self::Break
                | Self::Punct
                | Self::Emoji
                | Self::Joiner
                | Self::Control
        )
    }
}

/// 128 个 ASCII 字符各自的类别——常见情形因此只是一次查表。
const ASCII_KIND: [Kind; 128] = {
    let mut table = [Kind::Control; 128];
    let mut at = 0usize;
    while at < 128 {
        table[at] = match at as u8 {
            b'a'..=b'z' => Kind::Lower,
            b'A'..=b'Z' => Kind::Upper,
            b'0'..=b'9' => Kind::Digit,
            b' ' | b'\t' | 0x0B | 0x0C => Kind::Space,
            b'\n' | b'\r' => Kind::Break,
            b'!'..=b'/' | b':'..=b'@' | b'['..=b'`' | b'{'..=b'~' => Kind::Punct,
            _ => Kind::Control,
        };
        at += 1;
    }
    table
};

/// 非 ASCII 字符的类别，按它所在的码位块判定。
fn kind_of(c: char) -> Kind {
    let code = c as u32;
    match code {
        // 零宽连接符、变体选择符、肤色调制符、标签字符。
        0x200D | 0xFE00..=0xFE0F | 0x1F3FB..=0x1F3FF | 0xE0020..=0xE007F => Kind::Joiner,
        // NEL、行分隔符、段分隔符。
        0x0085 | 0x2028 | 0x2029 => Kind::Break,
        // 乘号、除号。
        0x00D7 | 0x00F7 => Kind::Punct,
        // 拉丁扩展、组合变音符、拉丁扩展附加。
        0x00C0..=0x024F | 0x0300..=0x036F | 0x1E00..=0x1EFF => Kind::Accent,
        0x0400..=0x052F => Kind::Cyrillic,
        // 希腊、亚美尼亚、希伯来、阿拉伯、叙利亚、塔纳、西非书面语、格鲁吉亚——
        // 希伯来元音点与阿拉伯元音符跟着它们的字母走。
        0x0370..=0x03FF | 0x0530..=0x08FF | 0x10A0..=0x10FF => {
            if c.is_alphabetic()
                || (0x0591..=0x05C7).contains(&code)
                || (0x064B..=0x065F).contains(&code)
            {
                Kind::Alphabet
            } else if c.is_numeric() {
                Kind::Digit
            } else {
                Kind::Punct
            }
        }
        // 印度系、僧伽罗、泰、老挝、藏、缅甸、埃塞俄比亚、高棉。
        0x0900..=0x0FFF | 0x1000..=0x109F | 0x1200..=0x139F | 0x1780..=0x17FF => {
            if c.is_numeric() {
                Kind::Digit
            } else {
                Kind::Abugida
            }
        }
        0x4E00..=0x9FFF
        | 0xF900..=0xFAFF
        | 0x3400..=0x4DBF
        | 0x20000..=0x3FFFF
        | 0x3040..=0x30FF
        | 0x3100..=0x31FF
        | 0x3200..=0x33FF
        | 0x2E80..=0x2FDF
        | 0x3000..=0x303F
        | 0xFE30..=0xFE4F
        | 0xFF00..=0xFFEF
        | 0xAC00..=0xD7FF
        | 0x1100..=0x11FF
        | 0xA960..=0xA97F => Kind::Cjk,
        0x2600..=0x27BF | 0x2B00..=0x2BFF | 0x1F000.. => Kind::Emoji,
        _ if c.is_whitespace() => Kind::Space,
        _ if c.is_alphabetic() => Kind::Abugida,
        _ if c.is_numeric() => Kind::Digit,
        _ if c.is_control() => Kind::Control,
        _ => Kind::Punct,
    }
}

/// 一个词的其中一段，在 `camelCase` 换大小写的地方切开。
#[derive(Default)]
struct Segment {
    /// 这一段里的字母数。
    letters: u64,
    /// 其中大写的个数。
    capitals: u64,
}

impl Segment {
    /// 这一段的代价。全大写且不止一个字母时按 [`CAPS`] 计（`HTTP`、`MAX`），
    /// 否则第一个 token 之后每多一个字母加四分之一 token。
    fn price(&self) -> u64 {
        match self.letters {
            0 => 0,
            letters if letters > 1 && self.capitals == letters => (letters * CAPS).max(UNIT),
            letters => UNIT + letters.saturating_sub(WORD_HEAD) * WORD_TAIL,
        }
    }
}

/// 扫描器：一次从左到右的游标。
struct Cursor<'a> {
    text: &'a str,
    at: usize,
    /// 上一次“不像随机串”的判断结束在哪里。它之前的内容不再重新测，整趟扫描
    /// 因此保持线性。
    settled_to: usize,
}

impl Cursor<'_> {
    /// 字节 `at` 处字符的类别与 UTF-8 长度。
    fn kind_at(&self, at: usize) -> Option<(Kind, usize)> {
        let byte = *self.text.as_bytes().get(at)?;
        if byte < 0x80 {
            return Some((ASCII_KIND[usize::from(byte)], 1));
        }
        let c = self.text[at..].chars().next()?;
        Some((kind_of(c), c.len_utf8()))
    }

    /// 当前字符。
    fn peek(&self) -> Option<(Kind, usize)> {
        self.kind_at(self.at)
    }

    /// 从当前位置吃掉所有 `kind` 类的字符，返回个数。
    fn run_of(&mut self, kind: Kind) -> u64 {
        let mut count = 0;
        while let Some((next, width)) = self.peek() {
            if next != kind {
                break;
            }
            self.at += width;
            count += 1;
        }
        count
    }

    /// 从当前位置开始的一段 base64 候选：像随机串就吃下去并给出代价；不像就
    /// 记下“测到哪儿”，交给词和数字去读。
    fn blob(&mut self) -> Option<u64> {
        let bytes = self.text.as_bytes();
        let start = self.at;
        let mut end = start;
        let (mut flips, mut previous, mut seen) = (0usize, 0u8, 0u8);
        while let Some(&byte) = bytes.get(end) {
            // base64 字母表按“小写 / 大写 / 数字 / 符号”分组，组号变化算一次翻转。
            let group = match byte {
                b'+' | b'/' | b'=' | b'_' | b'-' => 0,
                b'a'..=b'z' => 1,
                b'A'..=b'Z' => 2,
                b'0'..=b'9' => 4,
                _ => break,
            };
            if group != 0 {
                if previous != 0 && group != previous {
                    flips += 1;
                }
                previous = group;
                seen |= group;
            }
            end += 1;
        }
        let len = end - start;
        let dense = flips * 100 >= len * BLOB_FLIPS;
        if len >= BLOB_MIN_LEN && seen & 0b11 == 0b11 && dense {
            self.at = end;
            return Some(len as u64 * BLOB);
        }
        self.settled_to = end.max(start + 1);
        None
    }

    /// 一个词——任何非 CJK 文字的字母——在大小写变化处切段；最少一个 token。
    fn word(&mut self) -> u64 {
        let mut cost = 0;
        let mut segment = Segment::default();
        let mut before = Kind::Space;
        while let Some((kind, width)) = self.peek() {
            match kind {
                Kind::Lower => {
                    // `HTMLParser`：最后一个大写字母带起下一段。
                    if before == Kind::Upper
                        && segment.capitals >= 2
                        && segment.capitals == segment.letters
                    {
                        cost += Segment {
                            letters: segment.letters - 1,
                            capitals: segment.capitals - 1,
                        }
                        .price();
                        segment = Segment {
                            letters: 1,
                            capitals: 1,
                        };
                    }
                    segment.letters += 1;
                }
                Kind::Upper => {
                    if before == Kind::Lower {
                        cost += segment.price();
                        segment = Segment::default();
                    }
                    segment.letters += 1;
                    segment.capitals += 1;
                }
                Kind::Accent => {
                    segment.letters += 1;
                    cost += ACCENT;
                }
                Kind::Cyrillic => cost += CYRILLIC,
                Kind::Alphabet => cost += ALPHABET,
                Kind::Abugida => cost += ABUGIDA,
                _ => break,
            }
            before = kind;
            self.at += width;
        }
        (cost + segment.price()).max(UNIT)
    }

    /// 词与词之间的空格。一个空格跟着后面那块走——数字除外，数字从不要这个
    /// 空格；更长的空格串自己算一个 token；行尾的空格归那一行的换行。
    fn gap(&mut self) -> u64 {
        let width = self.run_of(Kind::Space);
        match self.peek() {
            None => SPACE_RUN,
            Some((Kind::Break, _)) => 0,
            Some((next, _)) => {
                let indent = if width >= 2 { SPACE_RUN } else { 0 };
                let before_digits = if next == Kind::Digit { SPACE_DIGIT } else { 0 };
                indent + before_digits
            }
        }
    }

    /// 换行，连同夹在中间的缩进空格，直到这一串里的最后一个换行为止，算一块。
    /// 它后面那段缩进属于下一块。
    fn breaks(&mut self) -> u64 {
        let mut probe = self.at;
        while let Some((kind, width)) = self.kind_at(probe) {
            match kind {
                Kind::Break => {
                    probe += width;
                    self.at = probe;
                }
                Kind::Space => probe += width,
                _ => break,
            }
        }
        BREAK
    }

    /// 一串标点，连同紧跟在它后面的换行——那个换行并进这一块。单个字符若打开的
    /// 是一个词，多半并进那个词。
    fn punctuation(&mut self) -> u64 {
        let first = self.text.as_bytes()[self.at];
        let run = self.run_of(Kind::Punct);
        let opens_word =
            matches!(self.peek(), Some((kind, _)) if kind.joins_word() || kind == Kind::Cjk);
        self.run_of(Kind::Break);
        if run == 1 && opens_word {
            if JOINERS.contains(&first) {
                LEAD_JOIN
            } else {
                LEAD_WORD
            }
        } else {
            (run * PUNCT).max(UNIT)
        }
    }
}

/// `text` 大约是多少个 token（按当今任何模型的分词器而言）：与 provider 无关的
/// 估算（见本模块文档），非空文本至少算一个。一遍扫描，不分配内存。
#[must_use]
pub fn estimate(text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }
    let mut cursor = Cursor {
        text,
        at: 0,
        settled_to: 0,
    };
    let mut thousandths: u64 = 0;
    while let Some((kind, width)) = cursor.peek() {
        thousandths += match kind {
            // 只有纯 ASCII 的字母/数字才可能是 base64；已在别处测过的位置不再测。
            Kind::Lower | Kind::Upper | Kind::Digit
                if cursor.at >= cursor.settled_to && text.as_bytes()[cursor.at] < 0x80 =>
            {
                match cursor.blob() {
                    Some(cost) => cost,
                    None => continue,
                }
            }
            kind if kind.joins_word() => cursor.word(),
            Kind::Digit => cursor.run_of(Kind::Digit).div_ceil(DIGITS) * UNIT,
            Kind::Space => cursor.gap(),
            Kind::Break => cursor.breaks(),
            Kind::Punct => cursor.punctuation(),
            lone => {
                cursor.at += width;
                match lone {
                    Kind::Cjk => CJK,
                    Kind::Emoji => EMOJI,
                    Kind::Joiner => JOINER,
                    _ => UNIT,
                }
            }
        };
    }
    let rounded = (thousandths + UNIT / 2) / UNIT;
    usize::try_from(rounded).unwrap_or(usize::MAX).max(1)
}

/// 一次变化小于这么多估算 token，就不值得教 [`Calibration`]：再小的变化里，
/// 对话模板给每条消息加的框架 token 会占去可观的份额。
const SAMPLE_FLOOR: u64 = 256;

/// 单次变化能体现的 provider/估算比值（千分位）区间。落在外面的测到的不是分词
/// 器——某个工具集刚连上、系统提示词刚换掉。
const PLAUSIBLE_RATIO: std::ops::RangeInclusive<u64> = 400..=2_500;

/// 一个 [`Calibration`] 最多按这个区间（千分位）修正——现代分词器之间能差到的
/// 上限。
const RATIO_BOUNDS: std::ops::RangeInclusive<u64> = 500..=2_000;

/// 累计到这么多估算 token 之后，[`Calibration`] 把更老的样本折半，好跟上会话
/// 眼下承载的内容。
const WINDOW: u64 = 65_536;

/// provider 的 token 数与 [`estimate`] 的关系，从它的用量报告里学来。
///
/// 一个样本是一次上下文变化：两份报告之间，provider 数出的增量对比估算的增量。
/// 两份报告里都没变的东西（工具 schema、系统提示词、对话模板的框架）因此互相
/// 抵消，剩下的就是这个分词器在这段文本上的密度。
///
/// 比值取“样本的 provider 之和 / 估算之和”——大变化比小变化权重大；估算累计过
/// 64k token 后老样本折半，因而跟着会话当下的内容走。第一个样本之前它是一。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Calibration {
    /// 这些样本里 provider 数出的 token。
    provider: u64,
    /// 同样这些变化估算出来的 token。
    estimated: u64,
}

impl Calibration {
    /// provider 的 token 折算到每个估算 token 是多少（千分位），限制在
    /// 500–2000（现代分词器之间能差到的范围）。没学过样本时是 1000。
    #[must_use]
    pub fn ratio_permille(&self) -> u64 {
        if self.estimated == 0 {
            return 1000;
        }
        let ratio = self.provider.saturating_mul(1000) / self.estimated;
        ratio.clamp(*RATIO_BOUNDS.start(), *RATIO_BOUNDS.end())
    }

    /// 学一个样本：provider 为这次变化数出 `provider` 个 token，估算给出
    /// `estimated` 个。
    ///
    /// 估算不足 256 的样本太小、测不出东西；比值落在 0.4–2.5 之外的也不是任何
    /// 分词器能解释的。两者都直接丢弃。
    pub fn learn(&mut self, provider: u64, estimated: u64) {
        let plausible =
            PLAUSIBLE_RATIO.contains(&(provider.saturating_mul(1000) / estimated.max(1)));
        if estimated < SAMPLE_FLOOR || !plausible {
            return;
        }
        self.provider = self.provider.saturating_add(provider);
        self.estimated = self.estimated.saturating_add(estimated);
        // 折半是“忘掉旧样本”的廉价做法：比值不变，权重减半。
        while self.estimated > WINDOW {
            self.provider /= 2;
            self.estimated /= 2;
        }
    }

    /// 把 `estimate` 折算成 provider 的 token。
    #[must_use]
    pub fn correct(&self, estimate: u64) -> u64 {
        // 加 500 是四舍五入（千分位）。
        (estimate.saturating_mul(self.ratio_permille()) + 500) / 1000
    }

    /// [`correct`](Self::correct) 的 `usize` 版本。
    #[must_use]
    pub fn correct_count(&self, estimate: usize) -> usize {
        let corrected = self.correct(u64::try_from(estimate).unwrap_or(u64::MAX));
        usize::try_from(corrected).unwrap_or(usize::MAX)
    }
}

/// 一次会话上下文的大小，始终以 provider 的 token 计：它上一次用量报告为那个
/// 请求数出的值，加上此后变化部分按比例折算的估算。上下文表读它，自动压缩的触发
/// 判断依据它，压缩本身也记录它。
///
/// 报告设定**基准**——provider 的计数，配上同一份上下文的估算。此后加入对话的
/// 文本按折算后的估算加进去（[`reading_after`](Self::reading_after)）；历史变短
/// 或被替换（压缩、回退、`/clear`、续上一个会话）则把离开那部分的折算估算减掉
/// （[`reading`](Self::reading)），于是估算从来没能看见的那部分份额——工具
/// schema、provider 自己的框架——留在计数里。每份报告还拿它和上一份之差去教
/// [`Calibration`]。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ContextMeter {
    /// 读数的出发点：一个计数，以及同一份上下文的估算。首次报告或重设基准之前
    /// 是 `None`。
    base: Option<Anchor>,
    /// 上一份报告，以及当时上下文里有几张图片——下一份报告拿它来学。首次报告
    /// 之前与切换模型之后是 `None`。
    last: Option<(Anchor, usize)>,
    calibration: Calibration,
}

/// 同一份上下文的两个尺寸：数出来的（provider 数的，或从计数继承的）与估算的。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Anchor {
    counted: u64,
    estimated: u64,
}

impl ContextMeter {
    /// 一份用量报告：provider 为某个请求数出 `tokens`，同一份上下文估算为
    /// `estimate`，其中含 `images` 张图片。
    ///
    /// 它成为新基准，并拿它与上一份报告的差去教校准——除非两份之间图片数变了，
    /// 因为图片按一个固定速率估算，而 provider 并不这么做。
    pub fn measured(&mut self, tokens: u64, estimate: u64, images: usize) {
        let comparable = self.last.is_some_and(|(previous, previous_images)| {
            previous_images == images && tokens > previous.counted && estimate > previous.estimated
        });
        if let Some((previous, _)) = self.last.filter(|_| comparable) {
            self.calibration
                .learn(tokens - previous.counted, estimate - previous.estimated);
        }
        let anchor = Anchor {
            counted: tokens,
            estimated: estimate,
        };
        self.last = Some((anchor, images));
        self.base = Some(anchor);
    }

    /// 一份估算为 `estimate` 的上下文现在有多大：基准，加上此后变化按比例折算的
    /// 量——不会低于零。没有基准时就是折算后的估算本身。
    #[must_use]
    pub fn reading(&self, estimate: u64) -> u64 {
        let Some(base) = self.base else {
            return self.calibration.correct(estimate);
        };
        match estimate.cmp(&base.estimated) {
            Ordering::Greater | Ordering::Equal => {
                let growth = self.calibration.correct(estimate - base.estimated);
                base.counted.saturating_add(growth)
            }
            Ordering::Less => {
                let shrink = self.calibration.correct(base.estimated - estimate);
                base.counted.saturating_sub(shrink)
            }
        }
    }

    /// 在基准测得的上下文之后又加入 `added` 个估算 token 时的大小。
    #[must_use]
    pub fn reading_after(&self, added: u64) -> u64 {
        let counted = self.base.map_or(0, |base| base.counted);
        counted.saturating_add(self.calibration.correct(added))
    }

    /// 历史在基准之下变动了（回退、压缩、续接会话）：把按新估算算出的读数当作
    /// 新基准，此后加入的文本就加在它上面。
    pub fn rebase(&mut self, estimate: u64) {
        self.base = Some(Anchor {
            estimated: estimate,
            counted: self.reading(estimate),
        });
    }

    /// 对话换到了另一个模型：它的分词器跟这个比值毫无关系，它的第一份报告也
    /// 不能当上一份的样本。读数继续从基准走，直到它自己报告。
    pub fn model_changed(&mut self) {
        self.calibration = Calibration::default();
        self.last = None;
    }

    /// 到目前为止 provider 的报告教出来的东西。
    #[must_use]
    pub const fn calibration(&self) -> Calibration {
        self.calibration
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_text_is_zero_tokens() {
        assert_eq!(0, estimate(""));
    }

    #[test]
    fn any_other_text_is_at_least_one_token() {
        for sample in [" ", "\n", "a", "\t\t", "😀", ".", "\u{0}"] {
            assert!(estimate(sample) >= 1, "{sample:?}");
        }
    }

    #[test]
    fn common_words_are_a_token_each() {
        let expected = [
            ("hello world", 2),
            ("The quick brown fox jumps over the lazy dog.", 10),
        ];
        for (sentence, tokens) in expected {
            assert_eq!(tokens, estimate(sentence), "{sentence}");
        }
    }

    #[test]
    fn a_space_rides_the_word_after_it() {
        let bare = estimate("world");
        assert_eq!(bare, estimate(" world"));
    }

    #[test]
    fn word_sized_pieces_add_up_to_the_whole() {
        // 流的实时计数是把每块估算加起来，而 provider 正是按 token 大小的块推
        // 流：这些块加起来必须等于整段文本的估算，而不是每块各舍一次。
        let stream = [
            "The", " quick", " brown", " fox", " jumps", " over", " the", " lazy", " dog",
        ];
        let total: usize = stream.iter().copied().map(estimate).sum();
        let joined = stream.concat();
        assert_eq!(estimate(&joined), total);
    }

    #[test]
    fn long_words_cost_more_than_short_ones() {
        let (short, long) = (estimate("nation"), estimate("internationalization"));
        assert!(long > short);
        assert!(long >= 4);
    }

    #[test]
    fn identifiers_split_where_their_case_changes() {
        for (identifier, tokens) in [("hashmap", 1), ("HashMap", 2), ("HTMLParser", 2)] {
            assert_eq!(tokens, estimate(identifier), "{identifier}");
        }
    }

    #[test]
    fn numbers_are_a_token_per_three_digits() {
        assert_eq!([3, 2], [estimate("1234567"), estimate("2026")]);
    }

    #[test]
    fn the_space_before_a_number_is_a_token_of_its_own() {
        // BPE 预分词器从不把空格和后面的数字并起来。
        let together = estimate("page3");
        assert!(estimate("page 3") > together);
    }

    #[test]
    fn indentation_and_line_breaks_cost_a_token_a_run() {
        let flat = estimate("fn main() {}");
        let indented = estimate("fn main() {\n        body();\n}\n");
        assert!(flat < indented);
        // 八个空格的缩进和四个一样贵：一串就是一块。
        assert_eq!(estimate("x\n    y"), estimate("x\n        y"));
    }

    #[test]
    fn cjk_text_is_close_to_a_token_a_character() {
        let han = "人工智能正在改变软件开发的方式";
        let (characters, tokens) = (han.chars().count(), estimate(han));
        let within_range = tokens * 10 >= characters * 7 && tokens <= characters;
        assert!(within_range, "{tokens} for {characters}");
    }

    #[test]
    fn a_random_base64_run_is_denser_than_words() {
        let blob = "aGVsbG8gd29ybGQgdGhpcyBpcyBiYXNlNjQgZGF0YQ==";
        let packed = estimate(blob);
        // 大约 1.5 个字符一个 token，而同长度的散文只要几个词。
        assert!(packed * 3 >= blob.len() * 2 - 3, "{packed}");
        let prose = estimate("an ordinary sentence of the same length.");
        assert!(prose < packed / 2);
    }

    #[test]
    fn a_path_or_identifier_is_not_mistaken_for_a_blob() {
        // 读起来像词的长串 base64 字母，仍然是词。
        let cheap = |text: &str| estimate(text) < 15;
        assert!(cheap("/home/user/Projects2024/zeroth/src"));
        assert!(cheap("unwrap_or_default_for_every_value"));
    }

    #[test]
    fn scripts_cost_what_their_tokenizers_charge() {
        // 西里尔字母比阿拉伯字母便宜，阿拉伯又比天城文便宜——各自词表里的地位。
        let cyrillic = estimate("Поэтому мы решили считать токены заранее");
        let arabic = estimate("لذلك نحتاج إلى طريقة سريعة لتقدير عدد");
        assert!(cyrillic < 20, "{cyrillic}");
        assert!(arabic > 10, "{arabic}");
        let others = [estimate("ข"), estimate("नमस्ते")];
        assert!(others[0] >= 1 && others[1] >= 2);
    }

    #[test]
    fn emoji_cost_more_than_letters() {
        assert!(estimate("🎉🎊🥳") >= 5);
        // 零宽连接起来的一家人是好几个图形连在一起。
        let (family, single) = (estimate("👨\u{200D}👩\u{200D}👧"), estimate("👨"));
        assert!(family > single);
    }

    #[test]
    fn every_kind_of_text_estimates_without_panicking() {
        // 非 ASCII 数字曾经让随机串检测原地打转：它读到零长度的一段，永远不前进。
        let hostile = [
            "٣٤٥",
            "²³¹ ½",
            "abc٣def",
            "\u{0300}\u{0301}",
            "e\u{0301}",
            "\r\n\r\n",
            "\u{FEFF}bom",
            "\u{1F3FB}",
            "Ⅻ ⅻ",
            "\u{7F}\u{1}\u{2}",
            "a\u{2028}b\u{2029}c\u{85}d",
            "ﾃｽﾄ　ＡＢＣ",
        ];
        // Every one of them must return, never panic, and never read zero /
        // a wild number: the estimate runs on whatever the model sent.
        for text in hostile {
            assert!(estimate(text) > 0, "{text:?}");
        }
    }

    #[test]
    fn the_estimate_is_deterministic() {
        let snippet = "def main():\n    print('hi')";
        let (first, second) = (estimate(snippet), estimate(snippet));
        assert_eq!(first, second);
    }

    /// 一份拟合样本。
    struct Sample {
        label: &'static str,
        text: &'static str,
        /// tiktoken `o200k_base`（GPT-4o 起）数出的 token。
        o200k: usize,
        /// tiktoken `cl100k_base`（GPT-4，以及 Llama 3 / Qwen 词表的大致形状）
        /// 数出的 token。
        cl100k: usize,
    }

    /// 拟合估算器时量下的样本（`docs/architecture/token-estimate.md`），覆盖
    /// 一个 agent 的上下文里实际会装的东西。
    const SAMPLES: &[Sample] = &[
        Sample {
            label: "english prose",
            text: "The model reads the whole conversation on every request, so the context window \
                   fills as the session goes on. When it is nearly full, the app summarizes the \
                   older turns and keeps the recent ones, which is cheaper than starting over and \
                   loses far less.",
            o200k: 50,
            cl100k: 50,
        },
        Sample {
            label: "rust code",
            text: "pub fn estimate_messages(messages: &[ChatMessage]) -> u64 {\n    messages\n        \
                   .iter()\n        .map(|message| match &message.content {\n            \
                   MessageContent::Text(text) => estimate(text) as u64,\n            \
                   MessageContent::Parts(parts) => parts.len() as u64 * 4,\n        })\n        \
                   .sum()\n}\n",
            o200k: 72,
            cl100k: 72,
        },
        Sample {
            label: "python code",
            text: "def load_settings(path: str) -> dict:\n    \"\"\"Read the settings file, falling \
                   back to the defaults.\"\"\"\n    try:\n        with open(path, encoding=\"utf-8\") \
                   as handle:\n            return {**DEFAULTS, **json.load(handle)}\n    except \
                   FileNotFoundError:\n        return dict(DEFAULTS)\n",
            o200k: 65,
            cl100k: 62,
        },
        Sample {
            label: "pretty json",
            text: "{\n  \"results\": [\n    {\n      \"id\": 17,\n      \"name\": \"item-17\",\n      \
                   \"tags\": [\"alpha\", \"prod\"],\n      \"price\": 412.5,\n      \"active\": \
                   true\n    }\n  ],\n  \"next_page\": null\n}\n",
            o200k: 61,
            cl100k: 61,
        },
        Sample {
            label: "git diff",
            text: "diff --git a/src/app/compact.rs b/src/app/compact.rs\nindex 3f1c2a7..9b0e4d2 \
                   100644\n--- a/src/app/compact.rs\n+++ b/src/app/compact.rs\n@@ -160,7 +160,7 \
                   @@ impl App {\n-        let total = self.system_prompt.as_deref().map_or(0, \
                   count_tokens)\n+        let total = self.system_prompt.as_deref().map_or(0, \
                   estimate_tokens)\n             + estimate_messages_tokens(&messages);\n",
            o200k: 114,
            cl100k: 114,
        },
        Sample {
            label: "ls output",
            text: "drwxr-xr-x  5 root root    4096 Oct 31 01:17 assets\n-rw-r--r--  1 root root   \
                   48211 Nov  5 09:42 Cargo.lock\n-rw-r--r--  1 root root    9133 Nov  5 09:42 \
                   Cargo.toml\nlrwxrwxrwx  1 root root       9 Apr  8  2024 latest -> v0.18.0\n",
            o200k: 108,
            cl100k: 108,
        },
        Sample {
            label: "log lines",
            text: "2026-11-05T09:42:17.204Z INFO  [worker-3] request 5f0c2a1e finished in 184ms \
                   status=200\n2026-11-05T09:42:18.913Z WARN  [worker-7] retrying upstream call \
                   (attempt 2/5) after 500ms\n2026-11-05T09:42:19.002Z ERROR [worker-7] upstream \
                   refused: connection reset by peer\n",
            o200k: 108,
            cl100k: 108,
        },
        Sample {
            label: "csv numbers",
            text: "id,timestamp,latency_ms,bytes,status\n1,1700000037,184,52311,200\n\
                   2,1700000074,9921,1048576,500\n3,1700000111,12,880,404\n",
            o200k: 54,
            cl100k: 53,
        },
        Sample {
            label: "base64 blob",
            text: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJ\
                   RU5ErkJgggZm9vYmFyYmF6cXV4MTIzNDU2Nzg5MEFCQ0RFRkdISUpLTE1OT1BRUlNUVVZXWFla",
            o200k: 90,
            cl100k: 99,
        },
        Sample {
            label: "hex digests",
            text: "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855  \
                   Cargo.lock\n2c26b46b68ffc68ff99b453c1d30413413422d706483bfa0f98a5e886266e7ae  \
                   src/main.rs\n",
            o200k: 80,
            cl100k: 80,
        },
        Sample {
            label: "urls and paths",
            text: "https://github.com/yxxbc/Zeroth/blob/main/docs/architecture/compact.md?plain=1#L136\n\
                   /home/user/zeroth/src/llm/backend.rs:2022:fn stream_round(\n",
            o200k: 44,
            cl100k: 44,
        },
        Sample {
            label: "markdown table",
            text: "| number | where it comes from |\n| --- | --- |\n| the gauge after a round | the \
                   provider's own `input + output` |\n| the gauge before a frame | the calibrated \
                   estimate of the request |\n",
            o200k: 44,
            cl100k: 44,
        },
        Sample {
            label: "chinese",
            text: "人工智能正在改变软件开发的方式。过去，程序员需要手动编写每一行代码，而现在，智能助手\
                   可以根据自然语言描述生成函数、修复错误，甚至解释复杂的系统架构。",
            o200k: 47,
            cl100k: 70,
        },
        Sample {
            label: "japanese",
            text: "今日は朝から雨が降っていたので、家で本を読むことにしました。最近読んでいるのは、\
                   プログラミングの歴史についての本です。",
            o200k: 40,
            cl100k: 59,
        },
        Sample {
            label: "korean",
            text: "서울의 겨울은 생각보다 훨씬 춥습니다. 처음 이곳에 왔을 때는 두꺼운 외투도 없이 \
                   가벼운 재킷 하나만 가지고 왔습니다.",
            o200k: 44,
            cl100k: 68,
        },
        Sample {
            label: "russian",
            text: "Поэтому мы решили считать токены заранее, перед каждым запросом, а затем \
                   сверять оценку с точными данными, которые возвращает провайдер.",
            o200k: 33,
            cl100k: 54,
        },
        Sample {
            label: "arabic",
            text: "لذلك نحتاج إلى طريقة سريعة لتقدير عدد الرموز قبل إرسال الطلب، ثم تصحيح هذا التقدير \
                   باستخدام الأرقام الحقيقية التي يعيدها مزود الخدمة.",
            o200k: 38,
            cl100k: 94,
        },
        Sample {
            label: "hindi",
            text: "लेकिन इनका सही उपयोग करने के लिए यह समझना ज़रूरी है कि मॉडल कैसे काम करता है और \
                   उसकी सीमाएँ क्या हैं।",
            o200k: 28,
            cl100k: 100,
        },
        Sample {
            label: "thai",
            text: "หลังจากนั้นเรานั่งเรือชมวิถีชีวิตของชาวบ้านริมคลอง \
                   ซึ่งยังคงรักษาวัฒนธรรมดั้งเดิมไว้ได้อย่างดี",
            o200k: 36,
            cl100k: 95,
        },
        Sample {
            label: "german",
            text: "Automatisierte Tests, kontinuierliche Integration und sorgfältige \
                   Code-Überprüfungen sind dabei unverzichtbar.",
            o200k: 23,
            cl100k: 32,
        },
        Sample {
            label: "emoji chat",
            text: "Party tonight 🎉🎊🥳? I'll bring 🍕🍺. 👨\u{200D}👩\u{200D}👧\u{200D}👦 family, \
                   🏳\u{FE0F}\u{200D}🌈 flag, 👍🏽 thumbs, ❤\u{FE0F} heart. ✅ done ❌ failed \
                   ⚠\u{FE0F} warning",
            o200k: 55,
            cl100k: 74,
        },
    ];

    /// 与 provider 无关的估算该落在两份参考之间的哪个位置：偏向更新、更密的
    /// 那份词表，也就是多数 provider 现在的样子
    /// （`docs/architecture/token-estimate.md`）。
    fn target(sample: &Sample) -> f64 {
        (sample.o200k as f64).powf(0.65) * (sample.cl100k as f64).powf(0.35)
    }

    #[test]
    fn every_sample_lands_within_a_quarter_of_the_reference_tokenizers() {
        for sample in SAMPLES {
            let estimated = estimate(sample.text) as f64;
            let ratio = estimated / target(sample);
            assert!(
                (0.75..=1.25).contains(&ratio),
                "{}: estimated {estimated} against o200k {} / cl100k {} ({ratio:.2})",
                sample.label,
                sample.o200k,
                sample.cl100k
            );
        }
    }

    #[test]
    fn english_code_and_tool_output_land_within_a_tenth_of_the_tokenizers() {
        // 两份词表一致的地方——英语、代码、日志、JSON、diff——估算合计也一致。
        let agreeing = &SAMPLES[..12];
        let estimated: usize = agreeing.iter().map(|sample| estimate(sample.text)).sum();
        let reference: usize = agreeing.iter().map(|sample| sample.o200k).sum();
        let ratio = estimated as f64 / reference as f64;
        assert!(
            (0.9..=1.1).contains(&ratio),
            "{estimated} against {reference} ({ratio:.3})"
        );
    }

    #[test]
    fn an_unlearned_calibration_corrects_nothing() {
        let never_taught = Calibration::default();
        assert_eq!(
            (never_taught.ratio_permille(), never_taught.correct(1234)),
            (1000, 1234)
        );
    }

    #[test]
    fn a_provider_denser_than_the_estimate_scales_estimates_up() {
        let mut learned = Calibration::default();
        learned.learn(1_200, 1_000);
        assert_eq!(
            [
                learned.ratio_permille(),
                learned.correct(1_000),
                learned.correct(10)
            ],
            [1_200, 1_200, 12]
        );
    }

    #[test]
    fn a_change_too_small_to_measure_teaches_nothing() {
        // 几百 token 上下，正是对话模板给每条消息加的框架还没淹没内容的地方
        // （`docs/architecture/token-estimate.md`）。
        let mut learned = Calibration::default();
        learned.learn(300, 100);
        assert_eq!(1000, learned.ratio_permille());
    }

    #[test]
    fn a_change_no_tokenizer_explains_teaches_nothing() {
        // 估算的十倍是工具集刚连上或者进来一张图，不是更密的分词器。
        let mut learned = Calibration::default();
        for report in [(10_000, 1_000), (100, 1_000)] {
            learned.learn(report.0, report.1);
        }
        assert_eq!(1000, learned.ratio_permille());
    }

    #[test]
    fn the_ratio_is_held_to_what_a_tokenizer_can_differ_by() {
        for (provider, estimated, expected) in [(2_400, 1_000, 2_000), (450, 1_000, 500)] {
            let mut learned = Calibration::default();
            learned.learn(provider, estimated);
            assert_eq!(expected, learned.ratio_permille(), "{provider}/{estimated}");
        }
    }

    #[test]
    fn the_ratio_follows_what_the_session_is_doing_now() {
        // 新样本压过老样本：从散文转到分词器更密语言之后，很快按新的量。
        let mut learned = Calibration::default();
        (0..20).for_each(|_| learned.learn(10_000, 10_000));
        (0..20).for_each(|_| learned.learn(15_000, 10_000));
        assert!(learned.ratio_permille() >= 1_450, "{learned:?}");
    }

    #[test]
    fn a_meter_with_no_frame_reads_the_estimate() {
        assert_eq!(500, ContextMeter::default().reading(500));
    }

    #[test]
    fn a_frame_reads_exactly_what_the_provider_counted() {
        let mut gauge = ContextMeter::default();
        gauge.measured(5_000, 4_000, 0);
        assert_eq!(5_000, gauge.reading(4_000));
    }

    #[test]
    fn what_joins_after_a_frame_is_added_at_its_estimate() {
        let mut gauge = ContextMeter::default();
        gauge.measured(5_000, 4_000, 0);
        assert_eq!(
            [gauge.reading_after(100), gauge.reading(4_100)],
            [5_100, 5_100]
        );
    }

    #[test]
    fn a_shrink_takes_its_estimate_away_and_keeps_what_the_estimate_never_saw() {
        // provider 计数里有 5k 是估算看不见的——工具 schema、模板框架——压缩或
        // 回退之后它仍然跟着下一次请求走。
        let mut gauge = ContextMeter::default();
        gauge.measured(15_000, 10_000, 0);
        assert_eq!(7_000, gauge.reading(2_000));
    }

    #[test]
    fn a_reading_never_goes_below_zero() {
        let mut gauge = ContextMeter::default();
        gauge.measured(1_000, 5_000, 0);
        assert_eq!(0, gauge.reading(100));
    }

    #[test]
    fn consecutive_frames_teach_the_meter_its_providers_ratio() {
        let mut gauge = ContextMeter::default();
        gauge.measured(5_000, 4_000, 0);
        gauge.measured(6_200, 5_000, 0);
        let after_more = gauge.reading_after(1_000);
        assert_eq!(1_200, gauge.calibration().ratio_permille());
        assert_eq!(7_400, after_more);
    }

    #[test]
    fn a_frame_carrying_a_new_picture_teaches_nothing() {
        // 图片按一个固定速率估算，而 provider 不这么做；它随那份报告一起进来的
        // 变化量测到的是图，不是文本。
        let mut gauge = ContextMeter::default();
        gauge.measured(5_000, 4_000, 0);
        gauge.measured(6_500, 5_000, 1);
        assert_eq!(1000, gauge.calibration().ratio_permille());
        assert_eq!(7_500, gauge.reading_after(1_000));
    }

    #[test]
    fn a_model_switch_forgets_the_ratio_and_learns_nothing_across_it() {
        let mut gauge = ContextMeter::default();
        gauge.measured(5_000, 4_000, 0);
        gauge.measured(6_200, 5_000, 0);
        gauge.model_changed();
        assert_eq!(1000, gauge.calibration().ratio_permille());
        assert_eq!(
            7_200,
            gauge.reading_after(1_000),
            "读数仍旧从上一个计数接着走"
        );
        // 新模型用另一套分词器数同一段对话：它的第一份报告对上一份不构成样本。
        gauge.measured(9_000, 5_500, 0);
        assert_eq!(1000, gauge.calibration().ratio_permille());
    }

    #[test]
    fn a_rebase_reads_on_from_where_the_history_moved_to() {
        let mut gauge = ContextMeter::default();
        gauge.measured(15_000, 10_000, 0);
        gauge.rebase(2_000);
        let (current, extended) = (gauge.reading(2_000), gauge.reading_after(500));
        assert_eq!(7_000, current);
        assert_eq!(7_500, extended);
    }

    #[test]
    fn learning_compares_frames_whatever_was_rebased_between_them() {
        // 两份报告之间的一次回退移动的是基准，不是“上一份计数”的记录：下一份
        // 报告仍然拿它之后的变化去学。
        let mut gauge = ContextMeter::default();
        gauge.measured(5_000, 4_000, 0);
        gauge.rebase(3_000);
        gauge.measured(5_600, 4_500, 0);
        assert_eq!(1_200, gauge.calibration().ratio_permille());
    }

    /// 一条固定线性同余序列，只用来把测试输入搅乱。
    struct Lcg(u64);

    impl Lcg {
        fn next(&mut self) -> usize {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 33) as usize
        }
    }

    #[test]
    fn arbitrary_text_never_panics_and_never_reads_zero() {
        // 字母表里混着扫描器区分的每一种类别：ASCII、空白、符号、变音符、CJK、
        // 其他文字、带连接符和调制符的 emoji、孤立组合符。
        let alphabet: Vec<char> = "abcXYZ019 \t\n\r'\"!?.,;:-_/\\()[]{}<>=+*&%$#@^~|`\
             éüßñÉ日本語中文한국어русскийΩπλعربيहिन्दीไทย😀🦀👍🏽👨\u{200d}👩✨─═│\u{301}\u{fe0f}"
            .chars()
            .collect();
        let mut rng = Lcg(0x243F_6A88_85A3_08D3);
        for _ in 0..500 {
            let len = 1 + rng.next() % 120;
            let text: String = (0..len)
                .map(|_| alphabet[rng.next() % alphabet.len()])
                .collect();
            assert!(estimate(&text) >= 1, "{text:?}");
        }
    }
}
