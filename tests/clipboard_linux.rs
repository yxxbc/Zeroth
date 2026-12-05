//! 集成测试：Linux 上 Ctrl+V 读图必须把剪贴板给的 `image/png` 字节**流**
//! 进粘贴目录，绝不先解码成 RGBA 再重新编码。那条往返每粘贴一次就要几十兆
//! 内存，只为产出剪贴板所有者早就交过来的那串字节。
//!
//! 需要 X 服务器，所以默认 `#[ignore]`；离线冒烟套件覆盖的是“没有剪贴板时
//! 失败”的那条路。在虚拟 X 下这样跑：
//!
//! ```text
//! Xvfb :99 & DISPLAY=:99 cargo test --test clipboard_linux -- --ignored
//! ```
//!
//! 所有者用的是本 crate 自带的测试支撑服务器（`support/x11_owner.rs`），它
//! 会按真实所有者能用的两种方式交出图片——整块，以及按 `INCR` 分段——于是
//! 读取的两条分支都能对着真实 X 服务器跑到。

#![cfg(target_os = "linux")]

#[path = "support/x11_owner.rs"]
mod owner;

use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use owner::Owner;

/// 一个 display 上只有一个 `CLIPBOARD` 选区，而 `cargo test` 是并行跑测试
/// 的：谁占着这个选区谁就得先拿到这把锁，否则只肯给 JPEG 的所有者会替 PNG
/// 那个测试作答。
fn own_selection() -> MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// 一张截图形状的 PNG，其字节是“解码再编码”永远复现不出来的：它用非默认的
/// 压缩级别编码，还带一个文本块，这两样都会被重新编码丢掉。所以逐字节相等
/// 就证明了这些字节是被流过去的，而不是重建出来的。
fn png_for_owner(w: u32, h: u32) -> Vec<u8> {
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    let mut seed: u32 = 0x9E37_79B9;
    for y in 0..h {
        for x in 0..w {
            // xorshift32：只要一点低位的噪声，让压缩器没法把画面压得太小。
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let noise = (seed & 0x1F) as u8;
            let fx = (x * 255 / w.max(1)) as u8;
            let fy = (y * 255 / h.max(1)) as u8;
            rgba.extend_from_slice(&[
                fx.saturating_add(noise),
                fy.saturating_add(noise),
                200u8.saturating_sub(fx).saturating_add(noise),
                255,
            ]);
        }
    }

    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, w, h);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        encoder
            .add_text_chunk("Comment".to_string(), "served verbatim".to_string())
            .expect("a text chunk");
        let mut writer = encoder.write_header().expect("a PNG header");
        writer.write_image_data(&rgba).expect("the picture");
    }
    out
}

/// 一张照片形状的 JPEG，给“手上没有 PNG”的所有者用。
fn jpeg_for_owner(w: u32, h: u32) -> Vec<u8> {
    let image = image::RgbImage::from_fn(w, h, |x, y| {
        image::Rgb([(x * 255 / w) as u8, (y * 255 / h) as u8, 90])
    });
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(image)
        .write_to(&mut out, image::ImageFormat::Jpeg)
        .expect("encode");
    out.into_inner()
}

/// 没有 `DISPLAY` 就没法探测，打一行说明后让调用方直接返回。
fn display_available() -> bool {
    if std::env::var_os("DISPLAY").is_some() {
        return true;
    }
    eprintln!("no DISPLAY — skipping the X11 clipboard probe");
    false
}

#[test]
#[ignore = "needs an X server (DISPLAY) — run under Xvfb"]
fn a_png_on_the_clipboard_streams_into_the_paste_folder_verbatim() {
    if !display_available() {
        return;
    }
    let _selection = own_selection();
    let store = tempfile::tempdir().expect("a paste folder");
    let png = Arc::new(png_for_owner(1920, 1080));

    // 先整块给一次，再按 GTK 与 Qt 交大图的方式（几百 KB 以上就分段）给一
    // 次；第二次粘贴应当落成目录里的下一个编号。
    for (label, chunk, saved_as) in [("whole", None, "1.png"), ("INCR", Some(200_000), "2.png")] {
        let owner = Owner::serve(Some(Arc::clone(&png)), chunk).expect("own the selection");
        let path = zeroth::clipboard::read_clipboard_image(store.path())
            .unwrap_or_else(|e| panic!("{label}: paste failed: {e}"));

        assert_eq!(
            path,
            store.path().join(saved_as),
            "{label}: our own copy, saved as the folder's next number"
        );
        let copied = std::fs::read(&path).expect("read the saved file");
        assert!(
            copied == *png,
            "{label}: the saved file must hold the served bytes verbatim \
             ({} bytes served, {} written)",
            png.len(),
            copied.len()
        );
        drop(owner);
    }
}

#[test]
#[ignore = "needs an X server (DISPLAY) — run under Xvfb"]
fn an_owner_with_only_a_jpeg_streams_it_under_its_own_extension() {
    if !display_available() {
        return;
    }
    let _selection = own_selection();

    // 所有者拒绝了 `image/png`，于是读取退而求其次问下一个可接受的类型，
    // 并把字节按与之相符的扩展名存下——从不转码，也从不交给 arboard（它只
    // 会要 PNG）。
    let store = tempfile::tempdir().expect("a paste folder");
    let jpeg = Arc::new(jpeg_for_owner(640, 480));
    let _owner =
        Owner::serve_as("image/jpeg", Some(Arc::clone(&jpeg)), None).expect("own the selection");

    let path = zeroth::clipboard::read_clipboard_image(store.path()).expect("a saved file");
    assert_eq!(path, store.path().join("1.jpg"), "kept as what it is");
    assert!(
        std::fs::read(&path).expect("read") == *jpeg,
        "the JPEG bytes verbatim"
    );
}

#[test]
#[ignore = "needs an X server (DISPLAY) — run under Xvfb"]
fn a_clipboard_with_no_picture_is_reported_as_before() {
    if !display_available() {
        return;
    }
    let _selection = own_selection();

    // 一个根本不提供 image/png 的所有者：直接读取什么也找不到，粘贴以红色
    // 提示一直带着的那句话失败，并且什么也不保存。
    let store = tempfile::tempdir().expect("a paste folder");
    let _owner = Owner::serve(None, None).expect("own the selection");
    let err = zeroth::clipboard::read_clipboard_image(store.path()).expect_err("nothing to paste");

    // 措辞只在一个地方定义（`NO_IMAGE_ON_CLIPBOARD`），所以用户读到的话变了
    // 这里也不会留下一份旧的；而拒绝本身仍得说清它存在的两个理由。
    assert_eq!(err, zeroth::clipboard::NO_IMAGE_ON_CLIPBOARD);
    assert!(
        err.contains("read its path"),
        "names the way around it: {err}"
    );
    assert_eq!(
        std::fs::read_dir(store.path()).expect("list").count(),
        0,
        "a failed paste leaves the folder empty"
    );
}
