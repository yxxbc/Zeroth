//! 手工驱动内联图片链路（见 `docs/ui/images.md`）时用的小测试图生成器：
//! `cargo run --example make_test_image -- out.png [w] [h]`。
//!
//! 位置参数依次是输出路径、宽、高；缺省或解析失败都落回默认值。

const DEFAULT_TARGET: &str = "test.png";
const DEFAULT_WIDTH: u32 = 320;
const DEFAULT_HEIGHT: u32 = 200;

/// 取下一个位置参数；没有下一个或解析不了就返回 `fallback`。
fn take<T: std::str::FromStr>(argv: &mut impl Iterator<Item = String>, fallback: T) -> T {
    match argv.next().map(|raw| raw.parse()) {
        Some(Ok(value)) => value,
        _ => fallback,
    }
}

/// 一个像素的取色：对角线走纯白，其余位置按坐标渐变。
/// 四个象限色相各异、对角线贯穿整幅，比例或行裁剪一旦出错肉眼即可发现。
fn pixel(x: u32, y: u32, width: u32, height: u32) -> image::Rgb<u8> {
    if x * height == y * width {
        return image::Rgb([255, 255, 255]);
    }
    let channel = |pos: u32, span: u32| (pos * 255 / span.max(1)) as u8;
    let across = channel(x, width);
    image::Rgb([across, channel(y, height), 200u8.saturating_sub(across)])
}

fn main() {
    let mut argv = std::env::args().skip(1);
    let target = take(&mut argv, DEFAULT_TARGET.to_string());
    let width = take(&mut argv, DEFAULT_WIDTH);
    let height = take(&mut argv, DEFAULT_HEIGHT);

    image::RgbImage::from_fn(width, height, |x, y| pixel(x, y, width, height))
        .save(&target)
        .expect("write the test image");
    println!("wrote {target} ({width}x{height})");
}
