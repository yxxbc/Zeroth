//! 集成测试：粘贴一张截图的内存开销，必须与**产出**的大小成正比，绝不能
//! 与图片自己的像素数成正比。
//!
//! Ctrl+V 粘贴会碰像素的地方有三处——粘贴 worker 存下的副本、气泡下面画出
//! 来的图、发给模型的载荷——过去每一处都把整张截图解码一遍（每像素四字
//! 节：1080p 要 8 MB，1440p 要 15 MB）再往下缩，全是临时堆内存，而 glibc
//! 的动态 `mmap` 阈值又把这些块留住了：粘三张截图量出 103 MB 的进程。现在
//! 全程是流式的——剪贴板给的 PNG 字节经缓冲写盘，PNG 则按行做面积平均、直
//! 接落进单元格盒子（或载荷尺寸）——本测试就是守住它们继续流式处理。
//!
//! 写成集成测试而不是单元测试，是因为测量是进程级的：独占一个二进制里的
//! 单个 `#[test]`，旁边没有别的东西来污染读数。`/proc` 不可用时跳过。

use std::io::Cursor;

/// 进程常驻集（字节）；`/proc` 不可用时返回 `None`。
fn rss_bytes() -> Option<usize> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let field = status.lines().find_map(|l| l.strip_prefix("VmRSS:"))?;
    let kb: usize = field.trim().trim_end_matches(" kB").trim().parse().ok()?;
    Some(kb * 1024)
}

/// 在 `op` 执行前后各取一次读数，返回它的结果和常驻集增量（字节）。
fn rss_delta<T>(op: impl FnOnce() -> T) -> (T, usize) {
    let before = rss_bytes().expect("rss");
    let value = op();
    let after = rss_bytes().expect("rss");
    (value, after.saturating_sub(before))
}

/// 截图形状的 PNG：低几位带噪声的渐变，既不会塌成几 KB，也不会胀回原始
/// 大小。
fn screenshot_png(width: u32, height: u32) -> Vec<u8> {
    let mut seed: u32 = 0x9E37_79B9;
    let mut dither = move || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 24) as u8 & 0x0f
    };
    let image = image::RgbaImage::from_fn(width, height, |x, y| {
        let n = dither();
        let r = ((x * 255) / width) as u8 ^ n;
        let g = ((y * 255) / height) as u8 ^ n;
        let b = (((x + y) * 255) / (width + height)) as u8;
        image::Rgba([r, g, b, 255])
    });
    let mut out = Cursor::new(Vec::new());
    image
        .write_to(&mut out, image::ImageFormat::Png)
        .expect("encode");
    out.into_inner()
}

#[test]
fn shrinking_a_pasted_screenshot_never_materialises_its_pixels() {
    if rss_bytes().is_none() {
        eprintln!("no /proc — skipping the resident-memory probe");
        return;
    }

    // 用 4K 而不是 1440p：载荷无论源图多大都封顶 2000 px，所以下面的预算
    // 是个常数，而 `source_rgba` 会随图片增长。在 2560x1440 上两者交叉了，
    // “整图解码”那道天花板反而成了更紧的一条，只比真实的流式构建高两兆
    // 出头——于是测试失败与否取决于分配器的心情，而不是取决于回归。这个
    // 尺寸也正是现代显示器上一张截图的实际大小。
    let (width, height) = (4000u32, 2250u32);
    let source_rgba = width as usize * height as usize * 4;

    // 先用一张小图把每条路径都走一遍：下面的读数要看到工作量，而不是首次
    // 触页和懒初始化的静态量。
    let warm = screenshot_png(64, 36);
    let dir = tempfile::tempdir().expect("tempdir");
    let warm_path = dir.path().join("warm.png");
    std::fs::write(&warm_path, &warm).expect("write");
    drop(zeroth::images::decode_png_fitted(
        Cursor::new(&warm[..]),
        |px| zeroth::images::fit_box(px, (16, 16)),
    ));
    drop(zeroth::images::load_fitted(
        warm_path.to_str().expect("utf-8 path"),
        (16, 16),
    ));
    drop(
        zeroth::clipboard::stream_encoded_image_into(dir.path(), &mut &warm[..], "png")
            .map(std::fs::remove_file),
    );

    let png = screenshot_png(width, height);
    let path = dir.path().join("shot.png");
    std::fs::write(&path, &png).expect("write");

    // 1. 粘贴 worker 的流式路径：把剪贴板给的字节复制进粘贴目录。图片一个
    //    像素都不用解码。
    let (saved, growth) = rss_delta(|| {
        zeroth::clipboard::stream_encoded_image_into(dir.path(), &mut &png[..], "png")
            .expect("streams")
    });
    let _ = std::fs::remove_file(&saved);
    assert!(
        growth < 2 * 1024 * 1024,
        "streaming the clipboard's {}-byte PNG to disk grew the resident set by {growth} \
         bytes — the picture is being decoded or buffered whole",
        png.len()
    );

    // 2. 显示用的解码：把图缩进 1200x700 像素的单元格盒子（120 列、10x20
    //    的单元格）。预算 = 缩放后的输出 + 解码器行缓冲的宽裕余量，比源图
    //    自己的 RGBA 小一个数量级。
    let (fitted, growth) = rss_delta(|| {
        zeroth::images::load_fitted(path.to_str().expect("utf-8 path"), (1200, 700)).expect("fits")
    });
    let output = fitted.width() as usize * fitted.height() as usize * 4;
    drop(fitted);
    assert!(
        growth < output + 4 * 1024 * 1024,
        "fitting a {width}x{height} PNG into 1200x700 grew the resident set by {growth} \
         bytes against a {source_rgba}-byte source — the whole picture is being decoded"
    );

    // 3. 模型载荷：同一个文件缩到 2000 px 供请求使用。预算 = 载荷自己的像
    //    素 + 它的编码字节 + 编码器一份副本的余量，仍远低于它取代掉的源图
    //    RGBA（36 MB）。
    let (small, growth) = rss_delta(|| {
        zeroth::images::downscale_to(&png, image::ImageFormat::Png, 2000).expect("shrunk")
    });
    let payload_px = small.size.0 as usize * small.size.1 as usize * 4;
    let budget = payload_px + 2 * small.bytes.len() + 4 * 1024 * 1024;
    // 下面两道天花板只有保持这个次序才有意义。`budget` 是流式构建允许花的
    // 量，`source_rgba` 是整图解码要花的量；一旦前者的余量涨过后者，前者
    // 就永远够不着，后者便成了真正的限制，且只剩下它碰巧留出的那点余量
    // ——本测试当初就是在一个它从没打算设的 2.2 MB 余量上失败的。
    assert!(
        budget < source_rgba,
        "the payload budget ({budget} bytes) must stay under the source's own RGBA \
         ({source_rgba} bytes), or neither ceiling below means anything"
    );
    // 载荷受**两个**上限约束：边长 2000，以及 1.5 MP 的面积。4000x2250 按边长
    // 会给出 2000x1125，但那仍是 225 万像素，越过面积上限，于是按面积缩到
    // 1632x918（zeroth_media::images::geometry）。
    assert_eq!(small.size, (1632, 918));
    drop(small);
    assert!(
        growth < budget,
        "downscaling a {width}x{height} PNG to 2000 px grew the resident set by {growth} \
         bytes (budget {budget}) — the source is being decoded or resampled whole"
    );
    assert!(
        growth < source_rgba,
        "the payload build must cost less than the source's own RGBA ({source_rgba} bytes)"
    );
}
