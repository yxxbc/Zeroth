//! 往 X11 剪贴板上放一张“像截图”的合成图片并一直供着它，用来手工驱动 Ctrl+V
//! 粘贴，或者在虚拟 X 服务器下演练（`docs/input/image-paste.md` 的 *Measuring*）：
//!
//! ```text
//! Xvfb :99 &
//! DISPLAY=:99 cargo run --release --example clipboard_owner -- 1920 1080 &
//! DISPLAY=:99 cargo run            # 然后在输入框里按 Ctrl+V
//! ```
//!
//! 图案是带逐像素噪声的渐变。这一点是有意的：纯色填充能压到几 KB，把这个示例
//! 想暴露的每一种开销都盖住；带噪声的渐变压缩率才像个真截图。投喂方式也照 GTK
//! 与 Qt 对大载荷的做法——`image/png`，按 `INCR` 分段——用的是
//! `tests/clipboard_linux.rs` 驱动读取时同一个 selection owner。

#[cfg(target_os = "linux")]
#[path = "../tests/support/x11_owner.rs"]
mod owner;

/// 一次 `INCR` 分段的字节数。
#[cfg(target_os = "linux")]
const SEGMENT: usize = 256 * 1024;

#[cfg(target_os = "linux")]
fn main() {
    let mut args = std::env::args().skip(1);
    let width: u32 = args.next().and_then(|a| a.parse().ok()).unwrap_or(1920);
    let height: u32 = args.next().and_then(|a| a.parse().ok()).unwrap_or(1080);

    let rgba = gradient_with_noise(width, height);
    let png = encode_png(&rgba, width, height);
    // 编码完就松手，别让原图陪着一整个长住的进程。
    drop(rgba);

    let bytes = png.len();
    let _owner = owner::Owner::serve(Some(std::sync::Arc::new(png)), Some(SEGMENT))
        .expect("own the clipboard (is DISPLAY set?)");
    println!("serving a {width}x{height} PNG ({bytes} bytes) on the clipboard — Ctrl+C to stop");

    // owner 在后台线程里应答，主线程只要活着就行。
    loop {
        std::thread::sleep(std::time::Duration::from_secs(3600));
    }
}

/// 一张从左到右偏红、从上到下偏绿的渐变，每一像素再加一点噪声。
///
/// 噪声来自一个便宜的确定性散列（xorshift），因此不引任何依赖，每次运行供出的
/// 都是同一张图。
#[cfg(target_os = "linux")]
fn gradient_with_noise(width: u32, height: u32) -> Vec<u8> {
    let pixels = usize::try_from(width)
        .ok()
        .zip(usize::try_from(height).ok())
        .map_or(0, |(w, h)| w.saturating_mul(h));
    let mut rgba = Vec::with_capacity(pixels.saturating_mul(4));

    let mut state: u32 = 0x9E37_79B9;
    let span_x = width.max(1);
    let span_y = height.max(1);
    for y in 0..height {
        for x in 0..width {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            let noise = u8::try_from(state & 0x1F).unwrap_or(0);
            let fx = u8::try_from(x * 255 / span_x).unwrap_or(255);
            let fy = u8::try_from(y * 255 / span_y).unwrap_or(255);
            rgba.extend_from_slice(&[
                fx.saturating_add(noise),
                fy.saturating_add(noise),
                200u8.saturating_sub(fx).saturating_add(noise),
                255,
            ]);
        }
    }
    rgba
}

/// 把 RGBA 像素编码成 PNG；压缩级别取最快，这个示例要的是体积真实、不是最小。
#[cfg(target_os = "linux")]
fn encode_png(rgba: &[u8], width: u32, height: u32) -> Vec<u8> {
    let mut png = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut png, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder.write_header().expect("a PNG header");
        writer.write_image_data(rgba).expect("the picture");
    }
    png
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("clipboard_owner drives the X11 clipboard and is Linux-only");
}
