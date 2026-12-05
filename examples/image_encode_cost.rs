//! 量「把图片重新编码给屏幕」各阶段的耗时：读文件、解码、编码。
//! kitty 下 Ctrl+O 每个屏幕缓冲都得重传一遍，这笔账就落在这里
//! （见 `docs/ui/images.md`）。
//! `cargo run --release --example image_encode_cost -- shot.png [cols] [rows]`。

use std::time::{Duration, Instant};

/// 待测协议，数组顺序即打印顺序。
const PROTOCOLS: [ratatui_image::picker::ProtocolType; 4] = [
    ratatui_image::picker::ProtocolType::Kitty,
    ratatui_image::picker::ProtocolType::Halfblocks,
    ratatui_image::picker::ProtocolType::Sixel,
    ratatui_image::picker::ProtocolType::Iterm2,
];

/// 跑完一段代码，连同它花的时间一起交回来。
fn timed<T>(work: impl FnOnce() -> T) -> (T, Duration) {
    let start = Instant::now();
    let value = work();
    (value, start.elapsed())
}

fn main() {
    let mut argv = std::env::args().skip(1);
    let path = argv.next().unwrap_or_else(|| "test.png".to_string());
    let cols = argv.next().and_then(|v| v.parse().ok()).unwrap_or(120u16);
    let rows = argv.next().and_then(|v| v.parse().ok()).unwrap_or(35u16);
    let size = ratatui::layout::Size::new(cols, rows);

    #[allow(deprecated)]
    let mut picker =
        ratatui_image::picker::Picker::from_fontsize(ratatui_image::FontSize::new(10, 20));

    for proto in PROTOCOLS {
        picker.set_protocol_type(proto);
        let (bytes, read) = timed(|| std::fs::read(&path).unwrap());
        let (image, decode) = timed(|| image::load_from_memory(&bytes).unwrap());
        let (sliced, encode) = timed(|| {
            ratatui_image::sliced::SlicedProtocol::new_with_resize(
                &picker,
                image,
                size,
                ratatui_image::Resize::Fit(None),
            )
            .unwrap()
        });
        println!(
            "{proto:?}: read {read:?}  decode {decode:?}  encode {encode:?}  → {:?}",
            sliced.size()
        );
    }
}
