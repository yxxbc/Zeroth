//! 图片落在字符网格上的位置。
//!
//! 只有两个纯问题：给定像素尺寸的图，在终端字号与 `/settings` 的 **Image width** 上限
//! 之下占**几行几列**；以及被占住的那一块里，某个格子是不是承载标记（绘制边界据此
//! 反查）。
//!
//! 格子算术刻意复现 `ratatui_image` 自己的 [`Resize::Fit`]：等比缩进预算，再把每条边
//! `ceil` 成整格。因为**预留与编码必须在格子上一致**——行在这里预留（纯 `ui` 里，按图
//! 记下的像素尺寸），协议在那边编码（边界上，按文件）。自拟一条公式会差一行，每张图下面
//! 就空出一条缝。`images::tests` 拿真实编码器把两边钉在一起。见 `docs/ui/images.md`。
//!
//! [`Resize::Fit`]: ratatui_image::Resize::Fit

use ratatui::style::Color;

/// 一个终端格的像素尺寸——`(宽, 高)`，按终端自己报的（从没报过就是
/// [`DEFAULT_FONT_SIZE`]）。
pub type FontSize = (u16, u16);

/// 终端回答不了尺寸查询时假定的格子大小——与 `ratatui_image` 自己的挑选器同样的
/// 1:2 格子。像素值是猜的，比例是对的，而行数只需要比例。
pub const DEFAULT_FONT_SIZE: FontSize = (10, 20);

pub use zeroth_model::images::{DEFAULT_IMAGE_WIDTH, IMAGE_WIDTH_CHOICES};

/// 图片右边让出的列数，免得一张图顶着终端边缘（sixel/kitty 的放置也不必再纠结最后一
/// 列算不算）。
pub const IMAGE_GUTTER_COLS: u16 = 2;

/// 单张图最多能预留多少行。这里撞上两个上限：承载标记的行字段只有 8 位，而 kitty 协议的
/// unicode 占位符也只到约 297 行。真图远在两个上限之前就被 [`image_budget`] 按宽度自己
/// 的方形框压住了。
pub const IMAGE_MAX_ROWS: u16 = 0xFF;

/// `/settings` 的 **Auto-resize images** 开着时，图片发给模型之前最长边被缩到的像素数。
/// 参考实现的 2000：稳稳落在各家 provider 的单图上限之内，看一张代码截图仍然清楚。
pub const AUTO_RESIZE_MAX_PIXELS: u32 = 2000;

/// 边长上限管不住面积：一张 2000×2000 的图仍是 400 万像素，而解码时每像素 4 字节——
/// 一次 16 MB 的常驻块。所以再加一条**总面积**上限，取与主流 provider 建议的单图规模
/// 一致的一档（约 1.5 MP），让最大解码量停在 6 MB。海报式长图因此会被按面积而不是按
/// 边长缩。
pub const AUTO_RESIZE_MAX_AREA_PIXELS: u64 = 1_500_000;

/// 一张图可以占的格子框：**Image width** 上限夹到终端实际有的宽度，以及由此得出的
/// 行数上限。
///
/// 行数上限是把宽度上限写成**方形**像素框：`max_cols` 列是 `max_cols × font.0` 像素
/// 宽，同样多的像素高就是 `⌈max_cols × font.0 / font.1⌉` 行。没有它，一张竖拍长图
/// （600×4000）会把整个宽度预算花在宽度上，然后占掉四百行来配平；有了它，高图被自己的
/// 高度卡住，缩出来是窄的。
///
/// 终端窄到根本放不下一张图时返回 `None`。
#[must_use]
pub fn image_budget(max_cols: u16, avail_cols: u16, font: FontSize) -> Option<(u16, u16)> {
    let usable = avail_cols.saturating_sub(IMAGE_GUTTER_COLS);
    if usable == 0 {
        return None;
    }
    let cols = max_cols.max(1).min(usable);
    let rows = (u32::from(cols) * u32::from(font.0.max(1)))
        .div_ceil(u32::from(font.1.max(1)))
        .clamp(1, u32::from(IMAGE_MAX_ROWS)) as u16;
    Some((cols, rows))
}

/// `px` 的图在 `font` 下塞进 `budget` 要占的格子——`ratatui_image` 的 `Resize::Fit`
/// 按格算：等比缩到两条边都进得去（**从不放大**——32×32 的图标还是那几格），再把每条边
/// 向上取整成整格。
#[must_use]
pub fn fit_cells(px: (u32, u32), font: FontSize, budget: (u16, u16)) -> (u16, u16) {
    let (pw, ph) = (px.0.max(1), px.1.max(1));
    let (fw, fh) = (u32::from(font.0.max(1)), u32::from(font.1.max(1)));
    // `Fit` 先把目标夹到图本身，这正是它“只缩不放”的来源：比框小的图缩放比正好是 1。
    let target_w = u32::from(budget.0).saturating_mul(fw).min(pw);
    let target_h = u32::from(budget.1).saturating_mul(fh).min(ph);
    let ratio = (f64::from(target_w) / f64::from(pw)).min(f64::from(target_h) / f64::from(ph));
    let nw = (f64::from(pw) * ratio).round().max(1.0);
    let nh = (f64::from(ph) * ratio).round().max(1.0);
    let cols = (nw / f64::from(fw)).ceil().min(f64::from(budget.0)) as u16;
    let rows = (nh / f64::from(fh)).ceil().min(f64::from(budget.1)) as u16;
    (cols.max(1), rows.max(1))
}

/// 一次算完：`px` 的图在 `avail_cols` 宽的区域内、`max_cols` 上限之下占几行几列。
/// 放不下时 `None`。
#[must_use]
pub fn image_cells(
    px: (u32, u32),
    font: FontSize,
    max_cols: u16,
    avail_cols: u16,
) -> Option<(u16, u16)> {
    Some(fit_cells(
        px,
        font,
        image_budget(max_cols, avail_cols, font)?,
    ))
}

// ===== 每格的承载标记 =====

/// 把**图片**承载标记与 `crate::links` 的区分开的那个位。两者共用同一个 24 位
/// `underline_color` 通道——那是能穿过 `Span` → `Cell` → 每一条绘制路径的唯一一个每格
/// 字段——所以这个空间是**切开**用而不是共用：链接 id 都压在它下面
/// （`links::LINK_ID_MAX`），图片标记把它置起来。
pub const IMAGE_CARRIER_FLAG: u32 = 0x80_0000;

/// 承载标记装得下的最大图片 id（15 位，从 1 起）。
pub const IMAGE_ID_MAX: u32 = 0x7FFF;

/// 把某个格子的下划线颜色标成“放置 `id` 预留块的第 `row` 行”——[`carrier_parts`] 的
/// 逆运算。
///
/// 绘制边界解出它、在那一块上画图、然后清掉标记，所以它永远不会作为一个真的下划线颜色
/// 到达终端（`crate::links` 同一条规矩）。
#[must_use]
pub fn carrier(id: u32, row: u16) -> Color {
    let packed = IMAGE_CARRIER_FLAG | (id.min(IMAGE_ID_MAX) << 8) | u32::from(row.min(0xFF));
    Color::Rgb(
        (packed >> 16) as u8,
        (packed >> 8) as u8,
        u8::try_from(packed & 0xFF).unwrap_or(0),
    )
}

/// 把一个格子的下划线颜色解回 `(放置 id, 行)`。不是我们标的颜色一律 `None`——链接承载
/// 标记（标记位为 0）、真的颜色、以及 id 是保留值 `0` 的标记。
#[must_use]
pub fn carrier_parts(underline_color: Color) -> Option<(u32, u16)> {
    let Color::Rgb(r, g, b) = underline_color else {
        return None;
    };
    let packed = u32::from(r) << 16 | u32::from(g) << 8 | u32::from(b);
    if packed & IMAGE_CARRIER_FLAG == 0 {
        return None;
    }
    let id = (packed & !IMAGE_CARRIER_FLAG) >> 8;
    (id != 0).then_some((id, (packed & 0xFF) as u16))
}
