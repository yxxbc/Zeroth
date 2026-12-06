//! 进程级的绘制策略、预留块登记表，以及边界在磁盘上看到的结果。
//!
//! 有三样状态需要纯 `ui` 代码在建行时**读取**、而只有边界会**写入**。这和
//! `crate::links` 里 URL 登记表的做法相同，理由也一样：如果把它们一层层传进
//! `conversation_lines`、`tool_commit_lines`、`transcript_item_lines` 以及所有调用
//! 者，就会有十几个签名凭空多出一个会话级参数。
//!
//! - **策略**由 `/settings` 的几行加上终端实际具备的能力组成。它初始不可用，因此
//!   从未调用 [`set_policy`] 的宿主（所有单元测试都如此）不会预留任何行，行为与
//!   图片功能出现之前完全一样。
//! - **预留块**是 `(路径, 列, 行)` 三元组，被登记成一个小整数 id，因为每格承载标记
//!   只放得下这个 id。把尺寸也算进登记键，才让终端缩放后仍然正确：窗口变窄会产生
//!   另一个 id，边界于是按新尺寸重新编码协议，而不是把旧块硬塞在错误的位置。
//! - **观察记录**是边界在每张图路径上看到的东西：粘贴图的像素尺寸（事实行不携带
//!   它），或者根本没有图——会话显示它之后文件没了，于是不预留行。
//!
//! 另见 `docs/ui/images.md`。

use std::cell::Cell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock, RwLock};

use super::geometry::{
    DEFAULT_FONT_SIZE, DEFAULT_IMAGE_WIDTH, FontSize, IMAGE_ID_MAX, fit_cells, image_budget,
    image_cells,
};

/// 会话对图片的处理方式：`/settings` 的三行显示/上传选项，加上只有终端能提供的两项
/// 事实。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImagePolicy {
    /// **Show images**：是否在行内绘制图片。
    pub show: bool,
    /// **Image width**，单位是列；可选值见
    /// [`IMAGE_WIDTH_CHOICES`](super::geometry::IMAGE_WIDTH_CHOICES)。
    pub max_cols: u16,
    /// **Auto-resize images**：上传前先把过大的图缩小。与显示无关。
    pub auto_resize: bool,
    /// 终端一个格子的像素尺寸，由边界探测得到。
    pub font: FontSize,
    /// 这个宿主能否绘制图片——也就是是否建出了挑选器。边界上报之前是 `false`，
    /// 所以从不设置策略的单元测试看到的是没有图片时的行为。
    pub available: bool,
    /// 探测到的协议能否画真彩色终端图形。普通终端仍退回半块字符渲染。
    pub graphics: bool,
}

impl Default for ImagePolicy {
    fn default() -> Self {
        Self {
            show: true,
            max_cols: DEFAULT_IMAGE_WIDTH,
            auto_resize: true,
            font: DEFAULT_FONT_SIZE,
            available: false,
            graphics: false,
        }
    }
}

fn policy_cell() -> &'static RwLock<ImagePolicy> {
    static CELL: OnceLock<RwLock<ImagePolicy>> = OnceLock::new();
    CELL.get_or_init(|| RwLock::new(ImagePolicy::default()))
}

/// 发布本会话的图片策略——边界唯一的一次写入。
pub fn set_policy(policy: ImagePolicy) {
    if let Ok(mut slot) = policy_cell().write() {
        *slot = policy;
    }
}

/// 当前会话的图片策略。
#[must_use]
pub fn policy() -> ImagePolicy {
    policy_cell().read().map(|slot| *slot).unwrap_or_default()
}

/// 是否真会画出图片：**Show images** 打开，且终端能画。两者只在这里合并
/// （与 `SessionSettings::checkpoints_active` 是同一个写法）。
#[must_use]
pub fn showing() -> bool {
    let current = policy();
    current.show && current.available
}

/// 当前终端是否支持某种原生图形协议。
#[must_use]
pub fn graphics_available() -> bool {
    let current = policy();
    current.show && current.available && current.graphics
}

// 名片、吉祥物和欢迎页壁纸用的是同一种“会话内缓存路径”的传递方式。
fn mascot_image_cell() -> &'static RwLock<Option<String>> {
    static MASCOT: OnceLock<RwLock<Option<String>>> = OnceLock::new();
    MASCOT.get_or_init(|| RwLock::new(None))
}

fn brand_image_cell() -> &'static RwLock<Option<String>> {
    static BRAND: OnceLock<RwLock<Option<String>>> = OnceLock::new();
    BRAND.get_or_init(|| RwLock::new(None))
}

fn welcome_image_cell() -> &'static RwLock<Option<String>> {
    static WELCOME: OnceLock<RwLock<Option<String>>> = OnceLock::new();
    WELCOME.get_or_init(|| RwLock::new(None))
}

fn work_dir_cell() -> &'static RwLock<Option<PathBuf>> {
    static WORK_DIR: OnceLock<RwLock<Option<PathBuf>>> = OnceLock::new();
    WORK_DIR.get_or_init(|| RwLock::new(None))
}

/// 发布会话当前的工作目录，让 `show_image` / `read` 里的相对图片路径和 `/cd` 一样
/// 生效，而不只认进程 cwd。
pub fn set_work_dir(dir: Option<PathBuf>) {
    if let Ok(mut slot) = work_dir_cell().write() {
        *slot = dir;
    }
}

/// 解析用于磁盘检查或加载的图片路径；如果发布过工作目录且路径是相对的，就锚定到
/// 工作目录上。
#[must_use]
pub fn resolve_image_path(path: &str) -> PathBuf {
    let relative = Path::new(path);
    if relative.is_absolute() {
        return relative.to_path_buf();
    }
    if let Ok(slot) = work_dir_cell().read()
        && let Some(dir) = slot.as_ref()
    {
        return dir.join(relative);
    }
    relative.to_path_buf()
}

/// 发布内置品牌 logo 物化到的目录（`docs/brand-icons.md`）；边界没有物化时
/// （例如没有配置目录）传 `None`，宽裕的位置就继续保留字形图标。
pub fn set_brand_image_dir(path: Option<String>) {
    if let Ok(mut slot) = brand_image_cell().write() {
        *slot = path;
    }
}

/// 当边界物化了内置 logo 时，某个品牌图块所在的文件：`<dir>/<Brand::logo()>`。
#[must_use]
pub fn brand_image_path(brand: zeroth_state::brand::Brand) -> Option<String> {
    let dir = brand_image_cell().read().ok()?.clone()?;
    let logo = brand.logo()?;
    Some(format!("{}/{logo}", dir.trim_end_matches('/')))
}

/// 发布内置吉祥物的会话内缓存路径。
pub fn set_mascot_image_path(path: Option<String>) {
    if let Ok(mut slot) = mascot_image_cell().write() {
        *slot = path;
    }
}

/// 边界物化之后，内置吉祥物的图片路径。
#[must_use]
pub fn mascot_image_path() -> Option<String> {
    mascot_image_cell().read().ok()?.clone()
}

/// 发布欢迎页壁纸的会话缓存路径。
pub fn set_welcome_image_path(path: Option<String>) {
    if let Ok(mut slot) = welcome_image_cell().write() {
        *slot = path;
    }
}

/// 欢迎页壁纸的缓存路径；只有边界物化过才有。
#[must_use]
pub fn welcome_image_path() -> Option<String> {
    welcome_image_cell().read().ok()?.clone()
}

/// 大图在上传模型之前是否先缩小。
#[must_use]
pub fn auto_resizing() -> bool {
    policy().auto_resize
}

/// 一个被预留的块：哪张图、多大、用哪个 id。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placement {
    /// 承载标记里的 id——预留格子真正携带的值。
    pub id: u32,
    /// 读取图片的文件。
    pub path: String,
    /// 块的宽度，按列算。
    pub cols: u16,
    /// 块的高度，按行算。
    pub rows: u16,
}

/// 预留块登记表：只追加，键包含所有决定编码结果的因素。`entries[id - 1]` 就是
/// `id` 对应的块。
struct Placements {
    key_to_id: HashMap<(String, u16, u16), u32>,
    entries: Vec<Placement>,
}

/// 这个进程里是否**曾经**预留过任何块。
///
/// 否则绘制边界每帧都要走遍每个格子找承载标记，而绝大多数会话根本不显示图片。
/// 第一次登记时把这个原子置上，那次遍历就退化成一次 relaxed load。
static ANY_PLACEMENTS: AtomicBool = AtomicBool::new(false);

/// 本进程是否预留过块——绘制边界的提前退出，不显示图片的会话因此从不扫帧。
#[must_use]
pub fn any_placements() -> bool {
    ANY_PLACEMENTS.load(Ordering::Relaxed)
}

// 作用域是线程本地的：帧在绘制线程上组装，同时有 worker 在建行时不能把它的图片
// 一起压掉（单元测试并行运行，否则也会互相看见对方的作用域）。
thread_local! {
    static SCROLLING_FRAME: Cell<bool> = const { Cell::new(false) };
}

/// 正在建的行是否落在一个会**从终端图片下面滚过去**的帧里——即接管屏幕的那种模式
/// （`docs/ui/full-screen.md`）。
///
/// 图形锚定在屏幕格子上，而不是应用的缓冲区：读者滚动时全屏帧会重写那些格子，而
/// 按像素而非普通格子放置的协议（sixel、iTerm2，以及在不透传的复用器里使用的
/// kitty 虚拟放置）会把旧图留在原处，变成幽灵块——也就是用户报告的“滚动之后的
/// 噪点”。这个标志置上时，[`place`] 与 [`place_in`] 不做预留，所有建行代码退回
/// 它本来就有的文字（`read` 的事实行会写出图片；链接卡片保留标题和描述）。
///
/// 它圈的是**帧中滚动的那些行**，不是会话设置：侧栏固定列里的吉祥物在作用域外
/// 构建，因此照常保留图形；所有行内绘制和 Ctrl+O 分页器也一样。
#[must_use]
pub fn in_scrolling_frame() -> bool {
    SCROLLING_FRAME.try_with(|flag| flag.get()).unwrap_or(false)
}

/// 改写本线程的滚动帧标志，返回旧值。
fn swap_scrolling_frame(on: bool) -> bool {
    SCROLLING_FRAME
        .try_with(|flag| flag.replace(on))
        .unwrap_or(false)
}

/// 进入作用域的守卫，记住进入前的状态，让嵌套调用者能原样恢复。
pub struct ScrollingFrame {
    previous: bool,
}

impl ScrollingFrame {
    /// 把本线程的行标记为属于滚动帧，直到守卫被丢弃。
    ///
    /// 用守卫而不是两次调用，是为了帧构建过程中一旦 panic，图片不会整个会话都
    /// 被压掉。
    pub fn new() -> Self {
        Self {
            previous: swap_scrolling_frame(true),
        }
    }
}

impl Default for ScrollingFrame {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for ScrollingFrame {
    fn drop(&mut self) {
        swap_scrolling_frame(self.previous);
    }
}

/// 把直到守卫丢弃为止建的行标记为属于滚动帧——接管屏幕的帧只调这一个函数。
pub fn scrolling_frame() -> ScrollingFrame {
    ScrollingFrame::new()
}

fn placements() -> &'static Mutex<Placements> {
    static TABLE: OnceLock<Mutex<Placements>> = OnceLock::new();
    TABLE.get_or_init(|| {
        Mutex::new(Placements {
            key_to_id: HashMap::new(),
            entries: Vec::new(),
        })
    })
}

/// 在 `avail_cols` 宽的区域里，为 `path` 的图（像素尺寸 `px`）预留一个块，返回这些
/// 格子将要携带的预留块。
///
/// 以下情况返回 `None`，调用者因此不预留行、上面的格子照旧独立存在：图片功能关着、
/// 正在为会滚动的帧建行（[`in_scrolling_frame`]）、边界发现文件已经没了
/// （[`remember_missing`]）、终端太窄，或者登记表满了。
#[must_use]
pub fn place(path: &str, px: (u32, u32), avail_cols: u16) -> Option<Placement> {
    if suppressed(path) {
        return None;
    }
    let current = policy();
    let budget = image_cells(px, current.font, current.max_cols, avail_cols)?;
    reserve(path, budget)
}

/// [`place`]，但限制在一个**盒子**里：最宽 `avail_cols` 列、最高 `max_rows` 行。
/// 链接卡片的封面用它（`docs/ui/rich-links.md`）：宽网页图只占卡片三分之一，而不是
/// 终端整宽；竖长图也不会把卡片顶出行预算。其余条件——策略、滚动帧、找不到文件的
/// 记录、登记表——都和 [`place`] 一样。
#[must_use]
pub fn place_in(path: &str, px: (u32, u32), avail_cols: u16, max_rows: u16) -> Option<Placement> {
    if max_rows == 0 || suppressed(path) {
        return None;
    }
    let current = policy();
    let (cols, rows) = image_budget(current.max_cols, avail_cols, current.font)?;
    let limit = (cols, rows.min(max_rows));
    if limit.0 == 0 || limit.1 == 0 {
        return None;
    }
    reserve(path, fit_cells(px, current.font, limit))
}

/// 渲染层面的提前退出，[`place`] 与 [`place_in`] 共用。
fn suppressed(path: &str) -> bool {
    !showing() || in_scrolling_frame() || known_missing(path)
}

/// 登记一个 `(路径, 列, 行)` 尺寸，已有就交回原 id。
fn reserve(path: &str, (cols, rows): (u16, u16)) -> Option<Placement> {
    let key = (path.to_owned(), cols, rows);
    let mut table = placements().lock().ok()?;
    if let Some(id) = table.key_to_id.get(&key).copied() {
        return table.entries.get(id as usize - 1).cloned();
    }
    let id = u32::try_from(table.entries.len()).ok()?.checked_add(1)?;
    if id > IMAGE_ID_MAX {
        return None;
    }
    let block = Placement {
        id,
        path: path.to_owned(),
        cols,
        rows,
    };
    table.entries.push(block.clone());
    table.key_to_id.insert(key, id);
    ANY_PLACEMENTS.store(true, Ordering::Relaxed);
    Some(block)
}

/// 某个登记 id 对应的预留块——[`place`] 的另一半，也是绘制边界遇到承载格子时查的
/// 东西。
#[must_use]
pub fn placement(id: u32) -> Option<Placement> {
    if id == 0 {
        return None;
    }
    let table = placements().lock().ok()?;
    table.entries.get(id as usize - 1).cloned()
}

// --- 边界在磁盘上看到的东西 ---

/// 边界最近一次在某张图路径上看到的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sighting {
    /// 有图，尺寸如此。
    Found((u32, u32)),
    /// 完全没有图：文件没了，或者不再是图片。
    Gone,
}

/// 边界在每张图路径上的观察结果。
///
/// `read` 工具的事实行本身写着它读到的图片尺寸（[`super::read_image_size`]），
/// 因此读过的图不需要这里提供尺寸。**Ctrl+V 粘贴**则没有那样一行——输入框只显示
/// `[Image #1]`，消息里只记路径——所以粘贴落地时边界读一次图片头，把答案留在这里
/// 给建行代码。没有尺寸的粘贴就不画。
///
/// 两种图都可能在显示它的对话还活着时失去文件：agent 存在 `/tmp` 的截图重启后
/// 就没了，而恢复会话时仍按事实行预留了它的行——一屏空白，也没东西可画进去。
/// 所以边界在每次从历史布局对话时再看一遍（[`recheck_pictures`]），什么也没找到
/// 的路径标成 [`Gone`](Sighting::Gone)：[`place`] 不为它预留行。详见
/// `docs/ui/images.md` 的 *A picture whose file is gone*。
fn sightings() -> &'static Mutex<HashMap<String, Sighting>> {
    static SEEN: OnceLock<Mutex<HashMap<String, Sighting>>> = OnceLock::new();
    SEEN.get_or_init(|| Mutex::new(HashMap::new()))
}

fn record(path: &str, what: Sighting) {
    if let Ok(mut seen) = sightings().lock() {
        seen.insert(path.to_owned(), what);
    }
}

fn sighting(path: &str) -> Option<Sighting> {
    sightings().lock().ok()?.get(path).copied()
}

/// 记下 `path` 处图片的像素尺寸——粘贴落地、`read` 在那里读到图、重查又找到了，
/// 都走这里。它会覆盖早先的 [`remember_missing`]：图片回来了。
pub fn remember_size(path: &str, px: (u32, u32)) {
    record(path, Sighting::Found(px));
}

/// 边界读到过的 `path` 图片像素尺寸，前提是之后没有发现它消失。
#[must_use]
pub fn known_size(path: &str) -> Option<(u32, u32)> {
    match sighting(path)? {
        Sighting::Found(px) => Some(px),
        Sighting::Gone => None,
    }
}

/// 记下边界找过 `path` 却没找到图片，[`place`] 在再次看到它之前不预留行。
pub fn remember_missing(path: &str) {
    record(path, Sighting::Gone);
}

/// 边界最近一次是否在 `path` 处没找到图片。从未看过的路径是 `false`——仍在进行
/// 的 `read` 的图按定义就在那里。
#[must_use]
pub fn known_missing(path: &str) -> bool {
    sighting(path) == Some(Sighting::Gone)
}

/// 对 `paths` 里的每条路径重新找一次图：`probe` 是边界读文件头的操作，找到就给
/// `Some(像素尺寸)`，没有图给 `None`。找到的尺寸会记下来（[`remember_size`]）——
/// 载入的对话里粘贴图正是这样找回尺寸的；没找到的标为 [`remember_missing`]。
///
/// 边界在每次从历史布局之前运行它：载入和每次清理重建都会连同回滚缓冲一起丢掉已
/// 编码的图片，文件没了的图永远没法画进它本来要预留的那些行。
pub fn recheck_pictures<S: AsRef<str>>(
    paths: impl IntoIterator<Item = S>,
    mut probe: impl FnMut(&str) -> Option<(u32, u32)>,
) {
    for path in paths {
        let path = path.as_ref();
        let found = probe(path);
        match found {
            Some(px) => remember_size(path, px),
            None => remember_missing(path),
        }
    }
}
