//! 按**要显示**或**要发送**的尺寸解 PNG，而不是按它自己的尺寸。
//!
//! `image` crate 会把一张图整个解出来——`4 × 宽 × 高` 字节的 RGBA——然后才缩：把一张
//! 1920×1080 的截图画进 120 列的块里，为了得到 3 MB 的图要先占 8 MB，4K 的是 33 MB；
//! 而发一个附件，它在上下文里待多少回合就要重复多少次。这些缓冲是本进程曾经做过的最大
//! 一次分配，而 glibc 的动态 `mmap` 阈值把它们从尖峰变成了残留：一个被释放的几兆块会
//! 把阈值抬到超过它自己的大小，于是**下一个**同样大小的块改从堆里切——而堆上的释放永远
//! 回不到操作系统。三张粘贴的截图实测 103 MB 的进程（`docs/architecture/memory.md`）。
//!
//! `image` 底下的 `png` crate 可以一行一行往外给，而“只缩不放”需要的只是手里这一行和
//! 要平均进去的目标行。于是本模块让 PNG 的每一行流过面积平均的 [`Downsampler`]，最后
//! 只实例化适配后的那张图：峰值内存是**目标**尺寸加一行，与文件里有多少东西无关。
//!
//! 纯函数式的：从任何可 seek 的 [`BufRead`] 读，不碰策略，所以这里每一条规则都能对着
//! 一个朴素实现做单测（`images::tests`）。两个调用方是绘制边界（[`super::store`]，缩进
//! 一次放置预留的单元格框）与载荷缩小（[`super::payload`]，缩进模型的像素上限）。

use std::io::{BufRead, Seek};

use image::{DynamicImage, RgbaImage};

/// 一张图的像素数超过这个数，**整张解码**就直接拒绝——非 PNG 的路径，以及流式解码器
/// 不接的 PNG。解码是 `4 × 宽 × 高` 字节常驻，所以一张 12000×12000 的扫描件光是为发现
/// 它该被拒绝就要 576 MB。
pub const WHOLE_DECODE_MAX_PIXELS: u64 = 50_000_000;

/// 流式解码最多走多少个源像素。它从不持有这些像素，所以这个数约束的是**时间**而不是
/// 内存——逐行过一遍 2 亿像素的文件在主线程上要几秒，再大就不是谁会粘贴的图了。
pub const FIT_MAX_SOURCE_PIXELS: u64 = 200_000_000;

/// 一张 `px` 像素的图是否可以在 [`WHOLE_DECODE_MAX_PIXELS`] 之下**整张**解码——每像素
/// 常驻四字节。纯函数。
#[must_use]
pub fn whole_decode_fits(px: (u32, u32)) -> bool {
    u64::from(px.0) * u64::from(px.1) <= WHOLE_DECODE_MAX_PIXELS
}

/// 把 `px` 等比缩到装进 `box_px`，绝不放大。
///
/// 这是 `ratatui_image` 自己的 `Resize::Fit` 算术（也就是 `image` crate 的
/// `resize_dimensions`），复述一遍是为了：交给编码器的图已经是它将缩到的尺寸，而它的
/// 单元格占位正好是 [`super::fit_cells`] 预留的那一块——两边差一行，每张图下面就空出一条
/// 缝。与编码器的一致性由差分测试钉住。
#[must_use]
pub fn fit_box(px: (u32, u32), box_px: (u32, u32)) -> (u32, u32) {
    let (w, h) = (px.0.max(1), px.1.max(1));
    // `Fit` 先把目标夹到图本身，这正是它“只缩不放”的来源：比框小的图缩放比正好是 1。
    let (bw, bh) = (box_px.0.min(w).max(1), box_px.1.min(h).max(1));
    let ratio = (f64::from(bw) / f64::from(w)).min(f64::from(bh) / f64::from(h));
    (
        ((f64::from(w) * ratio).round() as u32).max(1),
        ((f64::from(h) * ratio).round() as u32).max(1),
    )
}

/// 一个源像素在某条轴上的份额：它落到的第一个目标下标、在那里的权重，以及落在下一个
/// 目标像素上的权重（整格落下时是 `0`）。在“只缩不放”的比例下，一个源像素最多跨两个
/// 目标像素，所以两个权重永远够用。
#[derive(Debug, Clone, Copy)]
struct Span {
    first: usize,
    w0: f32,
    w1: f32,
}

impl Span {
    /// 这个源像素落到哪几个目标像素上，以及在那里各占多少。
    fn weights(self) -> impl Iterator<Item = (usize, f32)> {
        std::iter::once((self.first, self.w0))
            .chain((self.w1 > 0.0).then_some((self.first + 1, self.w1)))
    }
}

/// `source` 个源像素缩到 `target` 个时，每个源像素的份额——精确的有理重叠，单位是一个
/// 目标像素，于是每个目标像素的权重之和为 1，事后不需要再做归一化。
fn spans(source: u32, target: u32) -> Vec<Span> {
    let (s, t) = (u64::from(source.max(1)), u64::from(target.max(1)));
    (0..s)
        .map(|x| {
            // 源像素 `x` 覆盖 [x·t, (x+1)·t)，单位是 1/s 个目标像素；`right - 1` 让区间
            // 左闭右开，正好落在边界上的像素于是不会碰到下一个。
            let left = x * t;
            let right = (x + 1) * t;
            let first = left / s;
            if first == (right - 1) / s {
                Span {
                    first: first as usize,
                    w0: t as f32 / s as f32,
                    w1: 0.0,
                }
            } else {
                let split = (first + 1) * s;
                Span {
                    first: first as usize,
                    w0: (split - left) as f32 / s as f32,
                    w1: (right - split) as f32 / s as f32,
                }
            }
        })
        .collect()
}

/// RGBA8 行的流式面积平均缩小：从上到下喂源行，最后取出适配后的图。
///
/// 它只持有一行目标像素的累加器、一行横向缩过的源行、以及输出——从不持有源图，这正是
/// 全部要点。源尺寸下它是逐字节复制；更小的时候每个目标像素是它覆盖的源区域的均值，对
/// 一张文字的截图来说，这比编码器默认的最近邻更好。
pub struct Downsampler {
    source_width: usize,
    target: (u32, u32),
    columns: Vec<Span>,
    rows: Vec<Span>,
    /// 正在累加的那一行目标像素，`target.0 × 4` 个通道。
    acc: Vec<f32>,
    /// 当前源行横向缩过的结果——每行复用的暂存。
    shrunk: Vec<f32>,
    /// `acc` 属于第几个目标行。
    current: usize,
    /// 已经喂进来的源行数。
    fed: usize,
    out: Vec<u8>,
}

impl Downsampler {
    /// 从 `source` 像素缩到 `target` 像素——每条边都夹到源尺寸上，因为这个只会往下走。
    #[must_use]
    pub fn new(source: (u32, u32), target: (u32, u32)) -> Self {
        let source = (source.0.max(1), source.1.max(1));
        let target = (target.0.clamp(1, source.0), target.1.clamp(1, source.1));
        let width = target.0 as usize * 4;
        Self {
            source_width: source.0 as usize,
            target,
            columns: spans(source.0, target.0),
            rows: spans(source.1, target.1),
            acc: vec![0.0; width],
            shrunk: vec![0.0; width],
            current: 0,
            fed: 0,
            out: vec![0; width * target.1 as usize],
        }
    }

    /// 喂进下一行源像素，`源宽 × 4` 字节的 RGBA。超过源高度的行被忽略。
    pub fn push_row(&mut self, rgba: &[u8]) {
        let Some(&span) = self.rows.get(self.fed) else {
            return;
        };
        self.fed += 1;
        debug_assert_eq!(rgba.len(), self.source_width * 4, "一行源宽的 RGBA");
        self.shrink_row(rgba);
        // 这一行的起点晚于正在累加的目标行，说明上一行正好收在边界上。
        if span.first > self.current {
            self.flush();
        }
        self.weigh(span.first, span.w0);
        if span.w1 > 0.0 {
            // 这一行跨了边界：上半部分收掉当前目标行，下半部分开启下一行。
            self.flush();
            self.weigh(span.first + 1, span.w1);
        }
    }

    /// 把缩过的行按 `weight` 加进目标行 `row`。
    fn weigh(&mut self, row: usize, weight: f32) {
        if row != self.current {
            // 只在 `push_row` 判过边界之后才会走到这里，行号应当对得上。
            debug_assert_eq!(row, self.current);
        }
        for (a, v) in self.acc.iter_mut().zip(&self.shrunk) {
            *a += weight * v;
        }
    }

    /// 把一行源像素横向缩进 `self.shrunk`。
    fn shrink_row(&mut self, rgba: &[u8]) {
        self.shrunk.fill(0.0);
        for (span, px) in self.columns.iter().zip(rgba.as_chunks::<4>().0) {
            for (offset, weight) in span.weights() {
                let at = offset * 4;
                for (c, &v) in px.iter().enumerate() {
                    self.shrunk[at + c] += weight * f32::from(v);
                }
            }
        }
    }

    /// 把累加好的目标行取整落地，然后开始下一行。
    fn flush(&mut self) {
        let width = self.target.0 as usize * 4;
        if let Some(row) = self
            .out
            .get_mut(self.current * width..(self.current + 1) * width)
        {
            for (o, a) in row.iter_mut().zip(&self.acc) {
                *o = a.round().clamp(0.0, 255.0) as u8;
            }
        }
        self.acc.fill(0.0);
        self.current += 1;
    }

    /// 适配后的图。没有任何源行到达的目标行（文件被截断）保持透明黑。
    #[must_use]
    pub fn finish(mut self) -> RgbaImage {
        if self.fed > 0 && self.current < self.target.1 as usize {
            self.flush();
        }
        RgbaImage::from_raw(self.target.0, self.target.1, self.out)
            .unwrap_or_else(|| RgbaImage::new(self.target.0, self.target.1))
    }
}

/// 一行的像素布局：每像素几个样本、有没有 alpha。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Layout {
    /// 一个样本：灰度。
    Gray,
    /// 两个样本：灰度 + alpha。
    GrayAlpha,
    /// 三个样本：RGB。
    Rgb,
    /// 四个样本：RGBA。
    Rgba,
}

impl Layout {
    /// 这一行每像素几个样本。
    fn samples(self) -> usize {
        match self {
            Self::Gray => 1,
            Self::GrayAlpha => 2,
            Self::Rgb => 3,
            Self::Rgba => 4,
        }
    }

    /// 是不是自带 alpha。
    fn has_alpha(self) -> bool {
        matches!(self, Self::GrayAlpha | Self::Rgba)
    }
}

/// 把解码器换出来的颜色类型归到 [`Layout`]；不认识的布局拒绝，而不是猜。
fn layout_of(color: png::ColorType) -> Option<Layout> {
    match color {
        png::ColorType::Grayscale => Some(Layout::Gray),
        png::ColorType::GrayscaleAlpha => Some(Layout::GrayAlpha),
        png::ColorType::Rgb => Some(Layout::Rgb),
        png::ColorType::Rgba => Some(Layout::Rgba),
        // 调色板已被 `normalize_to_color8` 展开，`Indexed` 不该出现。
        png::ColorType::Indexed => None,
    }
}

/// 把一行 `layout` 布局的样本扩成 RGBA，写进 `rgba`。
///
/// 四种布局共用一条按像素走的循环：先按布局取出 `(r, g, b, a)` 的候选，再统一写四个
/// 字节。比给每种布局各写一遍内层循环少三份重复，而代价只是一次 `match`——它被
/// `#[inline]` 之后编译器会把四个分支提到循环外面。
fn widen(row: &[u8], layout: Layout, rgba: &mut [u8]) {
    let samples = layout.samples();
    let pixels = rgba.len() / 4;
    for (index, out) in rgba
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .enumerate()
        .take(pixels)
    {
        let at = index * samples;
        let Some(px) = row.get(at..at + samples) else {
            // 这一行比头里说的短：剩下的像素保持原有（透明）值。
            return;
        };
        *out = match layout {
            Layout::Gray => [px[0], px[0], px[0], 255],
            Layout::GrayAlpha => [px[0], px[0], px[0], px[1]],
            Layout::Rgb => [px[0], px[1], px[2], 255],
            Layout::Rgba => [px[0], px[1], px[2], px[3]],
        };
    }
}

/// 解 `reader` 上的 PNG，缩到 `target_for` 为它的像素尺寸挑的大小——逐行流式，源图从不
/// 被整体持有。
///
/// `target_for` 看到文件头的 `(宽, 高)` 并回答要缩到的像素尺寸；不比源小的都夹回源尺寸
/// （这里只会缩小）。没有 alpha 通道的源回来也没有 alpha，于是给模型重编码时不会凭空
/// 多出一通道 `255`。
///
/// `Err` 表示这不是一个能这样流式处理的 PNG——别的格式、损坏或截断的文件、**隔行**的图
/// （它的行是乱序到的），或者超过 [`FIT_MAX_SOURCE_PIXELS`]；调用方对这些回退到整张解码，
/// 那条路有自己的、更紧的界。
///
/// # Errors
/// 上述任何一种不适合流式处理的形状。
pub fn decode_png_fitted<R: BufRead + Seek>(
    reader: R,
    target_for: impl FnOnce((u32, u32)) -> (u32, u32),
) -> Result<DynamicImage, String> {
    let mut decoder = png::Decoder::new(reader);
    // 所有颜色类型与位深都按 8 位样本读出：调色板展开、16 位截断——于是每一行永远是
    // 每像素 1、2、3 或 4 字节。
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
    let info = reader.info();
    if info.interlaced {
        return Err("an interlaced PNG is decoded whole".to_string());
    }
    let source = (info.width, info.height);
    if u64::from(source.0) * u64::from(source.1) > FIT_MAX_SOURCE_PIXELS {
        return Err(format!(
            "{}x{} is more than {FIT_MAX_SOURCE_PIXELS} pixels — too large to stream",
            source.0, source.1
        ));
    }
    let (color, depth) = reader.output_color_type();
    if depth != png::BitDepth::Eight {
        return Err(format!("unexpected sample depth {depth:?}"));
    }
    let layout = layout_of(color).ok_or_else(|| format!("unexpected colour type {color:?}"))?;
    let target = target_for(source);
    let mut down = Downsampler::new(source, target);
    let mut rgba = vec![0u8; source.0 as usize * 4];
    let mut rows = 0u32;
    while let Some(row) = reader.next_row().map_err(|e| e.to_string())? {
        widen(row.data(), layout, &mut rgba);
        down.push_row(&rgba);
        rows += 1;
    }
    if rows < source.1 {
        // 截断的文件：到手的行比头里承诺的少。
        return Err(format!("only {rows} of {} rows arrived", source.1));
    }
    let fitted = down.finish();
    Ok(if layout.has_alpha() {
        DynamicImage::ImageRgba8(fitted)
    } else {
        DynamicImage::ImageRgb8(DynamicImage::ImageRgba8(fitted).into_rgb8())
    })
}
