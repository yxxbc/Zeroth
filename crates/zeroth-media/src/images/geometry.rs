//! 一张图会在字符网格上占住哪些格子。
//!
//! 这里只回答两件纯问题。第一，给定图的像素尺寸，在终端每格多大、以及 `/settings`
//! 里 **Image width** 的上限之下，它要占几列几行。第二，某个格子的下划线颜色是不是
//! 我们放的承载标记——绘制边界靠它反查这块地方属于哪张图。
//!
//! 格子换算照着 `ratatui_image` 的 [`Resize::Fit`] 做：按同一个比例缩，缩完把宽高各自
//! 向上取整到格子。不能自创算法——预留由纯 `ui` 代码按图记下的像素尺寸算，编码则由
//! 边界代码按文件算；两边只要差一格，图下面就多出一条空行。`images::tests` 用真实
//! 编码器把两种算法对在一起。参见 `docs/ui/images.md`。
//!
//! [`Resize::Fit`]: ratatui_image::Resize::Fit

use ratatui::style::Color;

/// 终端一个格子的像素宽高。终端报过就用报的，没报过用 [`DEFAULT_FONT_SIZE`]。
pub type FontSize = (u16, u16);

/// 查不到格子尺寸时的退路：和 `ratatui_image` 的挑选器一样取宽高比 1:2。
/// 绝对值是猜的，比例却有依据——行数只关心比例。
pub const DEFAULT_FONT_SIZE: FontSize = (10, 20);

pub use zeroth_model::images::{DEFAULT_IMAGE_WIDTH, IMAGE_WIDTH_CHOICES};

/// 图片右侧空出来的列，让图不要贴死终端右边；sixel/kitty 放置时也不必操心
/// 最后一列归谁。
pub const IMAGE_GUTTER_COLS: u16 = 2;

/// 单张图预留的行数上限。两个硬限制叠在一起：承载标记的行号只留 8 位；kitty 的
/// unicode 占位符也大约到 297 行。正常的图远到不了这里，[`image_budget`] 的方形预算
/// 会先把它压住。
pub const IMAGE_MAX_ROWS: u16 = 0xFF;

/// 开着 **Auto-resize images** 时，发给模型的图最长边会缩到这个像素数。
/// 与参考实现一样取 2000：仍在各 provider 的单图限制以内，代码截图也还看得清。
pub const AUTO_RESIZE_MAX_PIXELS: u32 = 2000;

/// 只限边长挡不住面积：2000×2000 仍有 400 万像素，解码后按每像素 4 字节算是 16 MB
/// 的常驻内存。因此另设一个**总面积**上限，取主流 provider 单图建议附近的一档
/// （150 万像素），最大解码量因此停在 6 MB。长条形海报会先撞上它，而不是边长。
pub const AUTO_RESIZE_MAX_AREA_PIXELS: u64 = 1_500_000;

/// 一张图可用的格子预算：**Image width** 夹到终端实际宽度，再据此推出行数上限。
///
/// 行数上限来自把宽度折成一个**正方形**像素框——`max_cols` 列对应
/// `max_cols × font.0` 像素宽，同样像素高的行数是 `⌈... / font.1⌉`。少了这一步，
/// 一张竖长图（比如 600×4000）会吃满整个宽度预算，再为了保持比例占几百行；有了它，
/// 高图先被高度卡住，缩出来自然变窄。
///
/// 终端连一张图都容不下（扣掉右侧空隙后没有列）时给 `None`。
#[must_use]
pub fn image_budget(max_cols: u16, avail_cols: u16, font: FontSize) -> Option<(u16, u16)> {
    let usable = avail_cols.saturating_sub(IMAGE_GUTTER_COLS);
    if usable == 0 {
        return None;
    }
    let cols = max_cols.clamp(1, usable);
    let px_high = u32::from(cols) * u32::from(font.0.max(1));
    let rows = px_high.div_ceil(u32::from(font.1.max(1)));
    let rows = rows.clamp(1, u32::from(IMAGE_MAX_ROWS)) as u16;
    Some((cols, rows))
}

/// `px` 大小的图放进 `budget` 要占的格子。与 `ratatui_image` 的 `Resize::Fit` 同一步
/// 算术：先等比缩到宽高都在预算内（**不放大**——32×32 的图标仍是那几格），然后每个
/// 方向向上取整成整格。
#[must_use]
pub fn fit_cells(px: (u32, u32), font: FontSize, budget: (u16, u16)) -> (u16, u16) {
    let (pw, ph) = (px.0.max(1), px.1.max(1));
    let (fw, fh) = (u32::from(font.0.max(1)), u32::from(font.1.max(1)));

    // 先把预算换成像素，再和原图取小。原图比框小时这条夹取让比例正好是 1，
    // 也就是 `Fit` 只缩不放的行为。
    let avail_w = u32::from(budget.0).saturating_mul(fw).min(pw);
    let avail_h = u32::from(budget.1).saturating_mul(fh).min(ph);
    let scale = (f64::from(avail_w) / f64::from(pw)).min(f64::from(avail_h) / f64::from(ph));

    let scaled_w = (f64::from(pw) * scale).round().max(1.0);
    let scaled_h = (f64::from(ph) * scale).round().max(1.0);
    let cols = (scaled_w / f64::from(fw)).ceil().min(f64::from(budget.0)) as u16;
    let rows = (scaled_h / f64::from(fh)).ceil().min(f64::from(budget.1)) as u16;
    (cols.max(1), rows.max(1))
}

/// 把两步并成一次：`px` 大小的图在 `avail_cols` 宽的区域里、受 `max_cols` 限制时
/// 占几列几行；放不下给 `None`。
#[must_use]
pub fn image_cells(
    px: (u32, u32),
    font: FontSize,
    max_cols: u16,
    avail_cols: u16,
) -> Option<(u16, u16)> {
    let budget = image_budget(max_cols, avail_cols, font)?;
    Some(fit_cells(px, font, budget))
}

// ===== 逐格承载标记 =====

/// 用来把**图片**标记与 `crate::links` 的链接标记分开的那一位。两条路径共用同一个
/// 24 位 `underline_color`——它是唯一能穿过 `Span`、`Cell` 以及所有绘制路径的每格
/// 字段——所以空间得**划开**：链接 id 压在 0 附近（`links::LINK_ID_MAX`），图片
/// 标记则把这一位置起。
pub const IMAGE_CARRIER_FLAG: u32 = 0x80_0000;

/// 承载标记里能放下的最大图片 id：15 位，从 1 开始。
pub const IMAGE_ID_MAX: u32 = 0x7FFF;

/// 生成一个格子的下划线颜色，含义是“这张图占的块里第 `row` 行”。它与
/// [`carrier_parts`] 互为逆操作。
///
/// 绘制边界会解码它、在块上画图、随后把颜色清掉，因此这种颜色不会真的作为下划线
/// 出现在终端上（`crate::links` 也是同一条规矩）。
#[must_use]
pub fn carrier(id: u32, row: u16) -> Color {
    let packed = IMAGE_CARRIER_FLAG | (id.min(IMAGE_ID_MAX) << 8) | u32::from(row.min(0xFF));
    let [_, red, green, blue] = packed.to_be_bytes();
    Color::Rgb(red, green, blue)
}

/// 把格子的下划线颜色还原为 `(放置 id, 行)`。凡是没带标记位的颜色都返回 `None`：
/// 链接的标记（标记位是 0）、普通的颜色，以及 id 为保留值 `0` 的标记。
#[must_use]
pub fn carrier_parts(underline_color: Color) -> Option<(u32, u16)> {
    let Color::Rgb(red, green, blue) = underline_color else {
        return None;
    };
    let packed = u32::from(red) << 16 | u32::from(green) << 8 | u32::from(blue);
    if packed & IMAGE_CARRIER_FLAG == 0 {
        return None;
    }
    let id = (packed >> 8) & IMAGE_ID_MAX;
    let row = (packed & 0xFF) as u16;
    (id != 0).then_some((id, row))
}
