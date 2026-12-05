//! 绘制边界：终端的图形能力、编码好的图片，以及把预留块变成一张图的那一趟扫描。
//!
//! 这里真正**动作**的全是 I/O——由环境与一个 ioctl 造出来的 `Picker`、从磁盘解码一个
//! 文件、往 `Buffer` 的格子里写一串转义序列——所以它由 `scripts/smoke.sh`（第 107 阶段）
//! 驱动；`Detection` 自己的判定是纯的（终端对启动查询的回答也算在内），而缓存的
//! “文件变没变”规则由一个 half-block store 直接往 `Buffer` 里画来证明，不需要终端。它服务
//! 的那半个纯函数（哪些格子被预留、预留几行几列）在旁边的 [`super::geometry`] 里。见
//! `docs/ui/images.md`。

use std::collections::HashMap;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;
use ratatui::widgets::Widget;
use ratatui_image::Resize;
use ratatui_image::picker::{Picker, ProtocolType};
use ratatui_image::sliced::{SignedPosition, SlicedImage, SlicedProtocol};

use super::geometry::{FontSize, carrier_parts};
use super::payload::{FileState, file_state};
use super::registry::{Placement, placement};

/// 图片闸门：设成假值就整个关掉内联图片。默认开。
pub const IMAGES_ENV: &str = "ZEROTH_IMAGES";

/// 不猜，直接指定图形协议：`kitty`、`iterm2`、`sixel` 或 `halfblocks`。给那些环境变量
/// 什么都没说的终端用——以及“就用半块”这种要求。`none` 干脆不建 store，于是每一处绘制
/// （含侧栏的固定图案）都停掉。
pub const IMAGE_PROTOCOL_ENV: &str = "ZEROTH_IMAGE_PROTOCOL";

/// 对不报像素尺寸的终端，直接指定格子大小 `WxH`（如 `9x18`）。只有**比例**要紧：它决定
/// 给定宽度的一张图会占几行。
pub const IMAGE_CELL_SIZE_ENV: &str = "ZEROTH_IMAGE_CELL_SIZE";

/// 终端每切一次屏幕缓冲就重传一次图片，而不是相信它会留住虚拟放置的图
/// （[`ImageStore::enter_screen`] 解释为什么通常不必）。这是给“会说 kitty 协议、但会在
/// 1049 切换时清掉虚拟放置”的终端的退路：没有它，那种终端第二次 Ctrl+O 就是空白。
/// 代价是每次打开一次上传——大图好几兆——所以默认关。
pub const IMAGE_RETRANSMIT_ENV: &str = "ZEROTH_IMAGE_RETRANSMIT";

/// [`IMAGE_RETRANSMIT_ENV`] 是否要求每次切屏都重传：除假值写法以外的任何值都算开
/// （与别的闸门相反，因为这一项默认关）。纯函数。
#[must_use]
pub fn retransmit_forced(value: Option<&str>) -> bool {
    !matches!(
        value.map(|v| v.trim().to_ascii_lowercase()).as_deref(),
        None | Some("" | "0" | "false" | "no" | "off")
    )
}

/// 给定 [`IMAGES_ENV`] 的值，内联图片是否应当**关掉**——
/// `zeroth_text::links::hyperlinks_disabled` 的孪生兄弟，同一套假值写法。
#[must_use]
pub fn images_disabled(value: Option<&str>) -> bool {
    matches!(
        value.map(|v| v.trim().to_ascii_lowercase()).as_deref(),
        Some("0" | "false" | "no" | "off")
    )
}

/// [`IMAGE_PROTOCOL_ENV`] 点到的、本构建说得出的协议。纯函数，于是写法本身被单测钉住，
/// 读环境那一步留在边界上。
#[must_use]
pub fn protocol_from_name(value: &str) -> Option<ProtocolType> {
    match value.trim().to_ascii_lowercase().as_str() {
        "kitty" => Some(ProtocolType::Kitty),
        "iterm2" | "iterm" => Some(ProtocolType::Iterm2),
        "sixel" => Some(ProtocolType::Sixel),
        "halfblocks" | "half-blocks" | "blocks" => Some(ProtocolType::Halfblocks),
        _ => None,
    }
}

/// [`IMAGE_PROTOCOL_ENV`] 是否要求**完全不要图片**——终端报了图形却画不出来时，
/// `docs/ui/full-screen.md` 指给读者的那个写法。
///
/// 与 [`protocol_from_name`] 分开，是因为 “none” 不是一种编码器：它说的是根本不建
/// store，这也正是 [`images_disabled`] 对 [`IMAGES_ENV`] 说的。两种写法都会关掉每一处
/// 绘制，含侧栏的固定图案。
#[must_use]
pub fn protocol_off(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "none" | "off" | "disabled"
    )
}

/// [`IMAGE_CELL_SIZE_ENV`] 的 `WxH` 写法。纯函数。
#[must_use]
pub fn parse_cell_size(value: &str) -> Option<FontSize> {
    let (w, h) = value.trim().split_once(['x', 'X'])?;
    let w: u16 = w.trim().parse().ok()?;
    let h: u16 = h.trim().parse().ok()?;
    (w > 0 && h > 0).then_some((w, h))
}

/// 终端多路复用器给自己的会话设的那几个环境变量——tmux 的 `TMUX`、GNU screen 的 `STY`、
/// zellij 的 `ZELLIJ`——由 [`under_multiplexer`] 连同 `TERM` 一起读，顺序如此。
pub const MULTIPLEXER_SESSION_VARS: [&str; 3] = ["TMUX", "STY", "ZELLIJ"];

/// 这个会话是不是跑在终端多路复用器里——从环境猜出来的协议在那儿最不可信，因为内层的
/// `TERM` 写的是 `tmux`/`screen`，而 `KITTY_WINDOW_ID` 可能还指着早就不在了的外层终端。
/// `sessions` 是 [`MULTIPLEXER_SESSION_VARS`] 的值：任何一个有值就算（zellij 的 `ZELLIJ`
/// 是 `0`，所以有值就是有会话，不管读起来像什么）。对边界读到的值而言是纯函数。
#[must_use]
pub fn under_multiplexer(term: Option<&str>, sessions: &[Option<&str>]) -> bool {
    sessions.iter().any(|v| v.is_some_and(|v| !v.is_empty()))
        || term.is_some_and(|t| t.starts_with("tmux") || t.starts_with("screen"))
}

/// 启动那次读取问终端图形能力时，终端说了什么——`query` 从那次读取收到的字节里把它挑
/// 出来。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GraphicsReply {
    /// kitty 图形查询的回答：`OK` 是 `Some(true)`，报错是 `Some(false)`，什么都没说是
    /// `None`——没有这个协议的终端就是这样回答的。
    pub kitty: Option<bool>,
    /// 终端自报的名字（`XTVERSION`）：`libghostty`、`WezTerm 20240203-…`、
    /// `XTerm(390)`。没自报就是 `None`。
    pub version: Option<String>,
}

/// 启动那次读取该不该问终端图形能力：只在环境把协议留在 half-block 兜底（`guessed`）、
/// 而且没有任何东西钉住它（`forced`——`ZEROTH_IMAGE_PROTOCOL`，`halfblocks` 也算）时才问，
/// 因为只有那时答案才可能改变什么。
///
/// 多路复用器下永远不问：它自己不回答，而且 tmux 会把不认识的 APC 串当成窗格标题收下；
/// 认不了转义序列的控制台（`linux`、`dumb`）也不问，它会把它直接打印出来。纯函数。
#[must_use]
pub fn graphics_query_wanted(
    guessed: ProtocolType,
    forced: bool,
    multiplexed: bool,
    term: Option<&str>,
) -> bool {
    let console = term.is_some_and(|t| t.starts_with("linux") || t == "dumb");
    guessed == ProtocolType::Halfblocks && !forced && !multiplexed && !console
}

/// 一个自报 `name` 的终端是不是不画 unicode 占位符——本 crate 唯一发的那种 kitty 放置
/// ——尽管它对支持性查询回答 `OK`：WezTerm 与 Konsole，正是 `ratatui_image` 自己那份查询
/// 黑名单上的两位。
fn draws_no_placeholders(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.contains("wezterm") || name.contains("konsole")
}

/// 启动那次读取的回答给本会话留下的协议。
///
/// kitty 的 `OK` 把 half-block 兜底升级成 kitty，别的一概不动——环境给出的答案照样有效。
/// WezTerm/Konsole 黑名单由**回答的那台**终端自己的名字决定（它报了名字时），只有它没
/// 报名字时才看环境（`blacklisted_env`：设了 `WEZTERM_EXECUTABLE` 或
/// `KONSOLE_VERSION`）——herdr 把这两个变量留在窗格里，而回答它的其实是 herdr 自己的
/// 模拟器，那个是画占位符的。纯函数。
#[must_use]
pub fn protocol_after_reply(
    guessed: ProtocolType,
    reply: &GraphicsReply,
    blacklisted_env: bool,
) -> ProtocolType {
    let trusted = match reply.version.as_deref() {
        Some(name) => !draws_no_placeholders(name),
        None => !blacklisted_env,
    };
    if guessed == ProtocolType::Halfblocks && reply.kitty == Some(true) && trusted {
        ProtocolType::Kitty
    } else {
        guessed
    }
}

/// 环境是不是指名了一个 kitty 协议的终端（kitty 本身，或 ghostty）。其余一律 `false`，
/// 留给 `ratatui_image` 自己的环境嗅探去决定（iTerm2 家族，以及多路复用器的外层终端）。
/// 纯函数。
#[must_use]
pub fn kitty_from_env(term: Option<&str>, term_program: Option<&str>, kitty_id: bool) -> bool {
    if kitty_id {
        return true;
    }
    let names = |value: Option<&str>| {
        value.is_some_and(|v| {
            let v = v.to_ascii_lowercase();
            v.contains("kitty") || v.contains("ghostty")
        })
    };
    names(term) || names(term_program)
}

/// store 在开始淘汰之前留多少编码好的图片。
///
/// 一次 kitty 放置把整张图按 base64 RGBA 存着——120 列、10×20 格子的截图就是 1200×600
/// 像素，约 2.9 MB 像素、约 3.8 MB base64——而这个进程会在用户的终端里空转一整天
/// （`docs/architecture/memory.md`），所以缓存按**字节**设界，用放置自己的几何估算，而不是
/// 数条目。超了预算就丢最久没画的那张；再回到预算之内只要重编码一次，绝不会画出错的图。
const CACHE_MAX_BYTES: usize = 24 * 1024 * 1024;

/// 编码好的一张图，以及它占的额度。
///
/// 存 [`SlicedProtocol`] 而不是普通的 `Protocol`，是因为一块可能被它落进去的那一帧**切
/// 断**：Ctrl+O 的记录打开时贴着底边，比分页器正文高的图于是从窗口**上方**开始，而普通
/// 协议只能从自己的第一行画起。切片形式接受一个带符号的位置、两头都能裁——kitty（占位符
/// 跳过）、sixel（带剥离）与 half-block 都原生支持，iTerm2 只能把图切成逐行一个协议。
struct Encoded {
    /// 文件加载失败之后是 `None`——记住这件事，坏路径就不会在每一轮的每一帧里被重读。
    protocol: Option<SlicedProtocol>,
    /// 它在预算里占多少字节。
    bytes: usize,
    /// 编码时文件的大小与 mtime（描述不出来时是 `None`）。放置按路径与格子大小去重，所以
    /// 靠这个才能把**原地重写过的**同一路径与已编码的那张分开：agent 把刚展示的猫改成黑白
    /// 再读一次，新的格子预留着同一个放置，若端出缓存条目，画的就是那只彩色猫
    /// （`docs/ui/images.md` 的 *A file rewritten in place*）。
    state: Option<FileState>,
}

/// 一帧**实际**握着的一块预留：它可见的行在哪、它的**头**行高出这些行多少、以及它有多宽。
///
/// 从承载标记收集而不是从放置取，于是图画进的正好是被预留的那些格子——绝不盖到下面分页器
/// 的分隔行与按键提示，也绝不猜行构造器裁掉了哪些行。
struct VisibleBlock {
    /// 这块第一行最左的预留列。
    x: u16,
    /// 那一行预留了几列。
    cols: u16,
    /// 这块第一行可见的行。
    first_y: u16,
    /// 它最后一行可见的行。
    last_y: u16,
    /// 这块有几行在帧**上方**——头行可见时是 `0`，也就是寻常情形。
    skipped: u16,
}

/// 一张图是**为哪块屏幕缓冲**编码的。
///
/// kitty（以及实现了它的 Ghostty）每块屏幕缓冲各有一个图片库，在一块上传输的图在另一块上
/// 不可寻址，各需自己的编码。每次绘制都自带整份载荷的那些协议没有任何东西要按屏存，于是
/// 它们共用主屏那一条、只编码一次。
type Screen = bool;

/// 主屏——以及每个不需要按屏分开的协议共用的键。备用屏（Ctrl+O / Ctrl+D / `/resume`
/// 的浮层）是它的反面。
const PRIMARY: Screen = false;

/// 这台终端能画什么，就到环境所说的为止——检测里在 `InlineViewport::init` 那次启动读取
/// **之前**完成的那一半，好让那次读取知道它到底有没有问题要问终端。
///
/// `ratatui_image` 自带一个 `Picker::from_query_stdio` 直接问终端，这里**不能用**：它在
/// stdin 上起一个读取线程、配两秒超时，而且**从不 join** 它，于是在任何不回答的终端上，
/// 那个线程活得比这次查询更久，还把用户最初的几次按键吃掉（在 tmux 下观察到的：每个键都
/// 被吞，外加两秒启动停顿）。这就是不变量 1——只能有一个 stdin 读取者——所以先由环境决定：
///
/// - **格子大小**来自 tty 自己的 `ws_xpixel`/`ws_ypixel`（一次 ioctl，从不是一次往返），
///   没有就退到 1:2 的格子——只有**比例**要紧，因为决定图片行数的正是它；
/// - **协议**来自 `ratatui_image` 自己的环境嗅探（iTerm2 家族，以及多路复用器的外层终端）
///   加上 kitty/ghostty，后者在 `TERM`/`TERM_PROGRAM`/`KITTY_WINDOW_ID` 里自报——
///   而在多路复用器下**不算**，那里的答案正好是过期的。
///
/// 落到 half-block 兜底时，才去问终端它说不说 kitty 协议——问在那次光标查询自己的读取里，
/// 也就是循环的 `EventStream` 之前唯一那个 stdin 读取者（`query`）——环境叫不出名字的终端
/// 就是这样拿到真图片的：herdr 的窗格写着 `xterm-256color` 和 `TERM_PROGRAM=herdr`，而它的
/// 模拟器回答 `OK`。仍然没检出的一律留在 unicode 半块上，那是普通的彩色格子，在任何终端、
/// 回滚、缩放与复制里都成立。
///
/// [`IMAGE_PROTOCOL_ENV`] 与 [`IMAGE_CELL_SIZE_ENV`] 可以覆盖这两样，钉住的协议（含
/// `halfblocks`）永远不被问。`ZEROTH_IMAGE_PROTOCOL=none` 干脆不建 store——终端报了图形
/// 却其实不画时的退路。
pub struct Detection {
    picker: Picker,
    /// 启动那次读取该不该问终端（[`graphics_query_wanted`]）。
    ask: bool,
    /// 设了 `WEZTERM_EXECUTABLE` 或 `KONSOLE_VERSION`——回答的终端没报名字时黑名单的兜底
    /// （[`protocol_after_reply`]）。
    blacklisted_env: bool,
    /// [`IMAGE_RETRANSMIT_ENV`]。
    retransmit: bool,
    /// [`IMAGE_PROTOCOL_ENV`] 要求**不要**图片（[`protocol_off`]）：store 建成关闭的，
    /// 于是连固定列的图案也没有。
    off: bool,
}

impl Detection {
    /// 读环境与 tty 的格子大小。没有往返。
    #[must_use]
    pub fn from_env() -> Self {
        let env = |name: &str| std::env::var(name).ok();
        let font = env(IMAGE_CELL_SIZE_ENV)
            .as_deref()
            .and_then(parse_cell_size)
            .or_else(cell_size_from_tty)
            .unwrap_or(super::geometry::DEFAULT_FONT_SIZE);
        // `from_fontsize` 已被“问 stdin”的构造函数取代，而本 crate 叫不动那个（见上）。
        // 它也是唯一接受格子大小的构造函数，并且仍然会跑我们需要的那套基于环境的
        // tmux + iTerm2 检测。
        #[allow(deprecated)]
        let mut picker = Picker::from_fontsize(ratatui_image::FontSize::new(font.0, font.1));
        let term = env("TERM");
        let sessions = MULTIPLEXER_SESSION_VARS.map(env);
        let multiplexed =
            under_multiplexer(term.as_deref(), &sessions.each_ref().map(Option::as_deref));
        if !multiplexed
            && kitty_from_env(
                term.as_deref(),
                env("TERM_PROGRAM").as_deref(),
                env("KITTY_WINDOW_ID").is_some(),
            )
        {
            picker.set_protocol_type(ProtocolType::Kitty);
        }
        let forced = env(IMAGE_PROTOCOL_ENV)
            .as_deref()
            .and_then(protocol_from_name);
        if let Some(forced) = forced {
            picker.set_protocol_type(forced);
        }
        let off = env(IMAGE_PROTOCOL_ENV).as_deref().is_some_and(protocol_off);
        let set = |name: &str| env(name).is_some_and(|v| !v.is_empty());
        Self {
            ask: !off
                && graphics_query_wanted(
                    picker.protocol_type(),
                    forced.is_some(),
                    multiplexed,
                    term.as_deref(),
                ),
            picker,
            blacklisted_env: set("WEZTERM_EXECUTABLE") || set("KONSOLE_VERSION"),
            retransmit: retransmit_forced(env(IMAGE_RETRANSMIT_ENV).as_deref()),
            off,
        }
    }

    /// 启动那次读取该不该问终端图形能力。
    #[must_use]
    pub const fn wants_query(&self) -> bool {
        self.ask
    }

    /// 终端的回答到手之后的 store（没问过时用空的 [`GraphicsReply`]）。
    ///
    /// [`IMAGE_PROTOCOL_ENV=none`](IMAGE_PROTOCOL_ENV) 整个跳过检测：关闭的 store 不预留
    /// 行、什么也不画，也是唯一一个连固定列图案都去掉的开关。
    #[must_use]
    pub fn into_store(mut self, reply: &GraphicsReply) -> ImageStore {
        if self.off {
            return ImageStore::disabled();
        }
        let protocol =
            protocol_after_reply(self.picker.protocol_type(), reply, self.blacklisted_env);
        self.picker.set_protocol_type(protocol);
        ImageStore::from_picker(self.picker, self.retransmit)
    }
}

/// 编码产物的缓存：一张表、一个最近使用顺序，以及已占字节数。
///
/// 抽成独立结构，是因为“放进、碰到、丢掉、按预算淘汰”这四件事原先与屏幕切换、协议判定
/// 缠在 `ImageStore` 里；单独拿出来之后，每一条都只是几行能直接读的代码。
#[derive(Default)]
struct EncodedCache {
    entries: HashMap<(u32, Screen), Encoded>,
    /// 最近绘制顺序，队尾最新。最多几条，`Vec` 比真正的 LRU 映射便宜。
    order: Vec<(u32, Screen)>,
    bytes: usize,
}

impl EncodedCache {
    /// 取一条。
    fn get(&self, key: &(u32, Screen)) -> Option<&Encoded> {
        self.entries.get(key)
    }

    /// 把 `key` 标成最新——刚画过的下一条被淘汰得最晚。
    fn touch(&mut self, key: (u32, Screen)) {
        if let Some(at) = self.order.iter().position(|other| *other == key) {
            self.order.remove(at);
            self.order.push(key);
        }
    }

    /// 放进一条并记账。
    fn insert(&mut self, key: (u32, Screen), encoded: Encoded) {
        self.bytes = self.bytes.saturating_add(encoded.bytes);
        self.order.push(key);
        self.entries.insert(key, encoded);
    }

    /// 丢掉一条，退还它那份额度。
    fn drop_entry(&mut self, key: (u32, Screen)) {
        if let Some(entry) = self.entries.remove(&key) {
            self.bytes = self.bytes.saturating_sub(entry.bytes);
        }
        self.order.retain(|other| *other != key);
    }

    /// 丢掉一条之外的全部——`invalidate` 用。
    fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
        self.bytes = 0;
    }

    /// 一直丢最久没画的，直到回到 `budget` 以内。
    fn evict(&mut self, budget: usize) {
        while self.bytes > budget && self.order.len() > 1 {
            let Some(&victim) = self.order.first() else {
                break;
            };
            self.drop_entry(victim);
        }
    }
}

/// 终端的图形能力，以及为它编码的图片。
pub struct ImageStore {
    picker: Option<Picker>,
    cache: EncodedCache,
    /// 终端此刻显示的是哪一屏——[`enter_screen`](Self::enter_screen) 与备用屏切换保持
    /// 同步。
    screen: Screen,
    /// [`IMAGE_RETRANSMIT_ENV`]：切到某一屏就丢掉它的编码，而不是相信终端替我们留着。
    retransmit: bool,
}

impl ImageStore {
    /// 一个永远画不出来的 store：不发查询，每个预留块保持空白。图片闸门的 `off` 状态，
    /// 也是没有终端的宿主拿到的东西。
    #[must_use]
    pub fn disabled() -> Self {
        Self {
            picker: None,
            cache: EncodedCache::default(),
            screen: PRIMARY,
            retransmit: false,
        }
    }

    /// 用 `protocol`、在 `font` 格子尺寸下绘制的 store，并且**相信**终端会留住各屏的图
    /// ——[`Detection`] 决定这两样之后造出来的就是这个，单元测试也直接造它：一个
    /// half-block 的 store 能往 `Buffer` 里画真实的彩色格子，不需要任何终端，缓存的规则
    /// 就是这样被证明的。
    #[must_use]
    pub fn with_protocol(protocol: ProtocolType, font: FontSize) -> Self {
        #[allow(deprecated)]
        let mut picker = Picker::from_fontsize(ratatui_image::FontSize::new(font.0, font.1));
        picker.set_protocol_type(protocol);
        Self::from_picker(picker, false)
    }

    /// 在已经定好的 picker 之上建 store，缓存是空的。
    fn from_picker(picker: Picker, retransmit: bool) -> Self {
        Self {
            picker: Some(picker),
            cache: EncodedCache::default(),
            screen: PRIMARY,
            retransmit,
        }
    }

    /// 这个 store 到底能不能画。
    #[must_use]
    pub const fn is_available(&self) -> bool {
        self.picker.is_some()
    }

    /// 终端一个格子有多少像素；什么都没探测到时 `None`。纯的行数算术只需要它。
    #[must_use]
    pub fn font_size(&self) -> Option<FontSize> {
        let font = self.picker.as_ref()?.font_size();
        Some((font.width, font.height))
    }

    /// 图片会用哪个协议画——`/settings` 那一行的解释与冒烟套件都用它。
    #[must_use]
    pub fn protocol_name(&self) -> Option<&'static str> {
        Some(match self.picker.as_ref()?.protocol_type() {
            ProtocolType::Halfblocks => "halfblocks",
            ProtocolType::Sixel => "sixel",
            ProtocolType::Kitty => "kitty",
            ProtocolType::Iterm2 => "iterm2",
        })
    }

    /// 丢掉每一张编码好的图。
    ///
    /// 终端的回滚被清空时调用：kitty 的图片对**每个协议对象**只传一次，一个活得比清空更久
    /// 的协议对象会把终端可能早就丢掉的图放置在一次重绘里。重新编码是一次正确重建的代价。
    pub fn invalidate(&mut self) {
        self.cache.clear();
    }

    /// 跟着终端切到它刚换过去的屏幕缓冲。
    ///
    /// kitty（以及实现了它协议的 Ghostty）**每块屏幕缓冲各有一个图片库**——kitty 源码里的
    /// `main_grman` 与 `alt_grman`——协议规范写明“从主屏切到备用屏（1049 私有模式）时，
    /// 备用屏里的所有图片都必须清掉”。在一块屏上传的图在另一块屏上不可寻址，而指它的
    /// unicode 占位符会解析成空——而且**悄无声息**，因为查找只是返回，`q=2` 又抑制了回复。
    /// 那就是有预留行、没有图，正是 Ctrl+O 记录在缓存学会按屏分开之前的样子。
    ///
    /// 所以一次编码属于一屏，而一旦编好就**留得住**：备用屏的清理正好放过本协议用的那些
    /// 放置——kitty 自己的过滤器以 `if (ref->is_virtual_ref) return false;` 开头，而它背后
    /// 的那张图也不会被回收，因为那个虚拟引用算作一次引用。公开的协议规范从另一面说的是同一
    /// 件事：虚拟放置从不受 `a`/`c`/`p`/`q`/`x`/`y`/`z` 这几类删除的影响，而 1049 切换与
    /// `ESC [ 2 J` 用的正是它们。在 kitty 0.28（占位符随它发布）到当前版本、以及 Ghostty
    /// 1.1 起都验证过。
    ///
    /// 这值得这套机制，是因为一张图上线并不便宜：`ratatui_image` 把 kitty 图片按原始 RGBA
    /// 传，一张 120×35 格的要约 4.5 MB 的 base64。每一屏一次传完，之后每次回来看都只是重画
    /// 占位符。
    ///
    /// [`IMAGE_RETRANSMIT_ENV`] 给“会说这个协议、但不保证这一部分”的终端走保守路线——没有
    /// 它，那种终端第一次 Ctrl+O 有图、第二次是空白行。我们问不出来：协议没有这个查询，而
    /// 启动那次读取（`query`）只能带终端肯回答的问题。
    ///
    /// 其余三种协议没有按屏要存的东西——sixel、iTerm2 与 half-block 每次绘制都自带整份载荷
    /// ——于是它们共用主屏那一条、只编码一次（它们的缓存键没有屏幕分量）。
    pub fn enter_screen(&mut self, alternate: bool) {
        self.screen = alternate;
        if !self.retransmit || !self.per_screen() {
            return;
        }
        let stale: Vec<(u32, Screen)> = self
            .cache
            .entries
            .keys()
            .copied()
            .filter(|&(_, screen)| screen == alternate)
            .collect();
        for key in stale {
            self.cache.drop_entry(key);
        }
    }

    /// 这个终端的协议是不是按屏幕缓冲存图——kitty 一系，只有它。
    fn per_screen(&self) -> bool {
        self.picker
            .as_ref()
            .is_some_and(|picker| picker.protocol_type() == ProtocolType::Kitty)
    }

    /// `id` 在当下这块屏上的缓存键：只有协议需要按屏分开时才是分开的。
    fn key(&self, id: u32) -> (u32, Screen) {
        (id, self.per_screen() && self.screen)
    }

    /// 把 `buf` 里每一个预留块画出来。
    ///
    /// 每条绘制路径在格子到达终端之前都跑这一趟（`term` 的 `visible_cells` 规则：跳过的
    /// 路径只会在那个视图里显示空白行）。预留格子带着 [`super::geometry::carrier`]——放置
    /// id 加行号——每个标记事后都被清掉，于是它绝不会作为一个真的下划线颜色画出来。
    ///
    /// 图画进的正好是这一帧握着的那些预留格子，这也是**被切断**的块能成立的原因：Ctrl+O
    /// 的记录打开时贴着底边，比分页器正文高的图从窗口上方开始，它第一行可见的行带着非零的
    /// 行号。那个行号就是切片偏移（[`SignedPosition`]），于是可见的那部分被画出来，而不是
    /// 什么都没有。
    pub fn stamp(&mut self, buf: &mut Buffer) {
        // 绝大多数会话一张图都没有，而这条路径每帧、每条绘制路径都跑——所以下面那趟遍历
        // 藏在一个 relaxed 读之后。
        if !super::any_placements() {
            return;
        }
        if self.picker.is_none() {
            clear_carriers(buf);
            return;
        }
        for (id, block) in visible_blocks(buf) {
            self.draw(buf, id, &block);
        }
    }

    /// 把放置 `id` 画进 `block` 指的那些格子，第一次用到时编码。
    fn draw(&mut self, buf: &mut Buffer, id: u32, block: &VisibleBlock) {
        let Some(place) = placement(id) else {
            return;
        };
        self.encode(&place);
        let key = self.key(id);
        // 刚画过的就是最新的。
        self.cache.touch(key);
        let Some(Encoded {
            protocol: Some(protocol),
            ..
        }) = self.cache.get(&key)
        else {
            return;
        };
        let height = block.last_y.saturating_sub(block.first_y).saturating_add(1);
        if block.cols == 0 || height == 0 {
            return;
        }
        // 区域只到预留的那一段为止，于是被这一帧截短的图绝不会盖到它下面画的东西——分页器
        // 自己的分隔行与按键提示行。位置相对这个区域，为负的多少取决于这块有几行在它上面。
        let area = Rect::new(block.x, block.first_y, block.cols, height);
        let position = SignedPosition {
            x: 0,
            y: -i16::try_from(block.skipped).unwrap_or(i16::MAX),
        };
        SlicedImage::new(protocol, position).render(area, buf);
    }

    /// 给 `place` 编码——除非缓存里已经有**此刻这个文件**的编码：解码文件、装进预留的
    /// 格子，再把结果记到字节预算上。
    ///
    /// 命中只有在文件的大小与 mtime 都还是当初编码时那样时才算（[`Encoded::state`]）；被
    /// 改写的文件会丢掉条目、重新编码，于是第二次 `read` 一张 agent 刚转过的图，画的是转过
    /// 的那份。这个检查是每帧每个可见块一次 `stat`——微秒级，换来一次解码和一次上传；而且它
    /// 读的是文件状态，从不是文件内容。文件**不见了**不等于文件变了：已经编码的那张继续画，
    /// 也不会每帧重试。
    fn encode(&mut self, place: &Placement) {
        let key = self.key(place.id);
        let resolved = super::resolve_image_path(&place.path);
        let state = file_state(&resolved);
        if let Some(cached) = self.cache.get(&key) {
            if state.is_none() || cached.state == state {
                return;
            }
            self.cache.drop_entry(key);
        }
        let Some(picker) = self.picker.as_ref() else {
            return;
        };
        let size = ratatui::layout::Size::new(place.cols, place.rows);
        let font = picker.font_size();
        let box_px = (
            u32::from(place.cols) * u32::from(font.width),
            u32::from(place.rows) * u32::from(font.height),
        );
        let protocol = resolved
            .to_str()
            .and_then(|path| load_fitted(path, box_px))
            .and_then(|image| {
                SlicedProtocol::new_with_resize(picker, image, size, Resize::Fit(None)).ok()
            });
        let bytes = protocol.as_ref().map_or(0, |_| {
            // 编码器要传的像素，加上 base64 的三分之一。
            usize::from(place.cols)
                * usize::from(place.rows)
                * usize::from(font.width)
                * usize::from(font.height)
                * 4
                * 4
                / 3
        });
        let decoded = protocol.is_some();
        self.cache.insert(
            key,
            Encoded {
                protocol,
                bytes,
                state,
            },
        );
        // 上面那次解码产生了一块图片大小的临时内存（适配后的图加上编码器的缓冲），此刻已经
        // 没了；把它的页还回去，而不是留在分配器的空闲表里陪这个会话到底。一张图一次，绝不
        // 每帧。
        if decoded {
            let _ = zeroth_heap::trim();
        }
        self.cache.evict(CACHE_MAX_BYTES);
    }
}

/// 把 `buf` 上每一个图片承载标记抹掉而不画任何东西——一个没有 picker 的 store 所做的事，
/// 于是预留格子就是一个普通空格，而不是一个向终端要下划线颜色的格子。
fn clear_carriers(buf: &mut Buffer) {
    let area = buf.area;
    for y in area.top()..area.bottom() {
        for x in area.left()..area.right() {
            if let Some(cell) = buf.cell_mut((x, y))
                && carrier_parts(cell.underline_color).is_some()
            {
                cell.underline_color = Color::Reset;
            }
        }
    }
}

/// `buf` 里预留的那些块，按“放置 id + 头行位置”归并，途中把每个承载标记**清掉**（它绝不能
/// 作为真的下划线颜色到达终端——`crate::links` 的规矩）。
///
/// 一块由它的 id **和**头行位置共同确定，因为同一张文件的两张同尺寸图共享一个 id；承载标记里
/// 的行号即使在头行被顶到帧之外时也仍然给得出那个位置。
fn visible_blocks(buf: &mut Buffer) -> Vec<(u32, VisibleBlock)> {
    let area = buf.area;
    // 一帧最多几块，`Vec` 线性扫描比映射便宜——而且它保持遇到的顺序，因而是确定的。
    let mut blocks: Vec<(u32, i32, VisibleBlock)> = Vec::new();
    for y in area.top()..area.bottom() {
        for x in area.left()..area.right() {
            let Some(cell) = buf.cell_mut((x, y)) else {
                continue;
            };
            let Some((id, row)) = carrier_parts(cell.underline_color) else {
                continue;
            };
            cell.underline_color = Color::Reset;
            let head = i32::from(y) - i32::from(row);
            let Some((_, _, block)) = blocks
                .iter_mut()
                .find(|(other, other_head, _)| *other == id && *other_head == head)
            else {
                // 这块在帧里的第一个格子。扫描自上而下、自左而右，所以这一行是它最上面的
                // 可见行，这一列是最左的一列。
                blocks.push((
                    id,
                    head,
                    VisibleBlock {
                        x,
                        cols: 1,
                        first_y: y,
                        last_y: y,
                        skipped: row,
                    },
                ));
                continue;
            };
            if y == block.first_y {
                block.cols = block.cols.saturating_add(1);
            }
            block.last_y = block.last_y.max(y);
        }
    }
    blocks
        .into_iter()
        .map(|(id, _, block)| (id, block))
        .collect()
}

/// 把 `path` 的图解成**不大于** `box_px` 像素的一块。
///
/// PNG——每一次粘贴，以及 `read` 遇到的大多数截图——走**流式适配**解码：它的行流过
/// [`super::fitted`] 的面积平均，只保留缩过的那张图，于是峰值是块的大小（120 列约 3 MB）
/// 而不是文件的大小（1080p 截图 8 MB，4K 33 MB），连 glibc 在每张图之后留下的那块缓冲也
/// 一并避免（`docs/architecture/memory.md`）。其余格式——以及流式解码器不接的 PNG，比如
/// 隔行的——整张解码，超过 [`super::WHOLE_DECODE_MAX_PIXELS`] 直接拒绝（那时整张解码正是
/// 这里要避免的尖峰），再 **thumbnail** 进这个框：一个盒式滤波，不需要源图的 `f32` 工作
/// 副本。两条路最后都给编码器一张已经放得下的图。
///
/// 公开是为了内存门的测试（`tests/image_paste_memory.rs`）；文件不存在、不是图、或者被拒绝
/// 时 `None`。
#[must_use]
pub fn load_fitted(path: &str, box_px: (u32, u32)) -> Option<image::DynamicImage> {
    let reader = image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?;
    if reader.format() == Some(image::ImageFormat::Png) {
        // 嗅探把游标移回了开头，所以同一个句柄可以直接拿去流式解码。
        let mut file = reader.into_inner();
        if let Ok(image) =
            super::fitted::decode_png_fitted(&mut file, |px| super::fitted::fit_box(px, box_px))
        {
            return Some(image);
        }
    }
    // 先要文件头，于是一张荒谬的图在占用第一个像素之前就被拒绝。
    let px = image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()?;
    if !super::fitted::whole_decode_fits(px) {
        return None;
    }
    let image = image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()?;
    let target = super::fitted::fit_box(px, box_px);
    Some(if target == px {
        image
    } else {
        image.thumbnail_exact(target.0, target.1)
    })
}

/// 从 tty 本身读出终端一个格子多少像素：窗口的像素尺寸除以格子的行列数。零——不报像素的
/// 终端发来的——表示“不知道”，不是零尺寸的格子。
///
/// Unix 通过 `rustix` 读 tty 的 `winsize`；Windows 在 ConPTY 那条缝落地之前没有对应的探测，
/// 所以回答“不知道”，图片退回块渲染（`docs/ui/images.md`）。
#[cfg(unix)]
fn cell_size_from_tty() -> Option<FontSize> {
    let size = rustix::termios::tcgetwinsize(std::io::stdout()).ok()?;
    let (px_w, px_h) = (size.ws_xpixel, size.ws_ypixel);
    let (cols, rows) = (size.ws_col, size.ws_row);
    (px_w > 0 && px_h > 0 && cols > 0 && rows > 0).then(|| (px_w / cols, px_h / rows))
}

/// 非 Unix 终端上暂时没有像素几何。
#[cfg(not(unix))]
fn cell_size_from_tty() -> Option<FontSize> {
    None
}
