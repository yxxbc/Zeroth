//! 集成测试：对着**真实的**剪贴板读 macOS 上的图片。
//!
//! 与 `tests/clipboard_linux.rs` 一样默认 `#[ignore]`：它需要一个图形会话
//! （ssh 登录或 launchd 守护进程都没有剪贴板），而且运行时会覆盖用户当前
//! 的剪贴板内容。在 Mac 上这样跑：
//!
//! ```text
//! cargo test --test clipboard_macos -- --ignored --test-threads=1
//! ```
//!
//! 之所以留着它，是因为它盯住的那个故障在无头环境里根本走不到：用 ⌃⇧⌘4
//! 截下来放进剪贴板的图是 **16 位浮点** TIFF，`image` 的 TIFF 解码器不接受
//! 这种形态，于是 arboard 自己的读取返回 `ConversionFailure`，粘贴对一张完
//! 好无损的截图报“剪贴板上没有图片”。
//!
//! 这些测试放上去的每一张图都在本地按同样的形态构造（见
//! [`screenshot_tiff`]）：arboard 在任何 Mac 上都会拒绝它，所以一次成功的
//! 粘贴只可能来自 AppKit 兜底路径。换成 8 位图，或者一张位深由显示器决定
//! 的图，arboard 自己就能读，粘贴会成功，而兜底路径一次都不会被走到。
//!
//! 够不到剪贴板的测试打一条说明后跳过——但在 CI 上（设置了 `CI`）跳过等于
//! 什么都没测却算通过，所以那里直接失败。

#![cfg(target_os = "macos")]

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;

use zeroth::clipboard::{NO_IMAGE_ON_CLIPBOARD, read_clipboard_image};

/// 一次粘贴用的临时目录，析构时删掉。
struct PasteDir(PathBuf);

impl PasteDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("zeroth-macos-clip-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }

    /// 目录里的文件名，排好序。
    fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = match std::fs::read_dir(&self.0) {
            Ok(entries) => entries
                .filter_map(|entry| Some(entry.ok()?.file_name().to_string_lossy().into_owned()))
                .collect(),
            Err(_) => Vec::new(),
        };
        names.sort();
        names
    }
}

impl Drop for PasteDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// 把“够不到剪贴板”记为跳过；在 CI 上则失败，因为那里跳过等于空测。
fn skip(why: &str) {
    assert!(
        std::env::var_os("CI").is_none(),
        "{why}: CI must reach the pasteboard, or this suite tests nothing"
    );
    eprintln!("skipped: {why}");
}

/// 用 `osascript` 跑一段脚本，`arg` 走 `argv` 传进去（绝不拼进脚本文本），
/// 返回它是否成功。
fn osascript(script: &str, arg: impl AsRef<OsStr>) -> bool {
    Command::new("/usr/bin/osascript")
        .arg("-e")
        .arg(script)
        .arg(arg)
        .output()
        .is_ok_and(|out| out.status.success())
}

/// 把 `argv` 指向的文件以 `public.tiff` 放进剪贴板，**不做任何转换**：它的
/// `NSData` 直接交给 `setData:forType:`，所以剪贴板里就是 fixture 的那些
/// 字节。
const PUT_TIFF: &str = "use framework \"AppKit\"\n\
     on run argv\n\
     set d to current application's NSData's dataWithContentsOfFile:(item 1 of argv)\n\
     if d is missing value then error \"the fixture could not be read\"\n\
     set pb to current application's NSPasteboard's generalPasteboard()\n\
     pb's clearContents()\n\
     set ok to pb's setData:d forType:(current application's NSPasteboardTypeTIFF)\n\
     if not (ok as boolean) then error \"the pasteboard refused the fixture\"\n\
     end run";

/// 让 AppKit 自己做一次粘贴所依赖的那次转换，并把结果整份写到 `argv` 指向
/// 的路径——也就是“粘贴把 AppKit 交来的东西全留下”时会存下来的内容。
const APPKIT_PNG: &str = "on run argv\n\
     set outPath to item 1 of argv\n\
     set png_data to (the clipboard as «class PNGf»)\n\
     set fp to open for access POSIX file outPath with write permission\n\
     set eof fp to 0\n\
     write png_data to fp\n\
     close access fp\n\
     end run";

/// 把 `tiff` 原样放上剪贴板；没有可用的图形会话时返回 `false`。
fn put_tiff(tiff: &[u8]) -> bool {
    let fixture = tempfile::NamedTempFile::new().expect("a temp file");
    std::fs::write(fixture.path(), tiff).expect("write the fixture");
    osascript(PUT_TIFF, fixture.path())
}

/// 粘贴板图片的元数据所依附的那几个 TIFF 标签。
const IMAGE_DESCRIPTION: u16 = 270;
const SOFTWARE: u16 = 305;
const ARTIST: u16 = 315;

/// TIFF 字段类型：`SHORT` 是 u16 数组，`LONG` 是 u32，`ASCII` 是 NUL 结尾
/// 的文本。
const SHORT: u16 = 3;
const LONG: u16 = 4;
const ASCII: u16 = 2;

/// 一张 8×8 的基线 TIFF，样本是 **16 位浮点** RGBA
/// （`BitsPerSample 16,16,16,16`、`SampleFormat 3`）——正是截图进剪贴板时的
/// 形态，也正是 `image` 的 TIFF 解码器会拒绝的形态——并把 `tags` 里的每一项
/// 作为 ASCII 字段带上。整个文件手工拼出，所以测试既不依赖 AppKit 去写一张
/// 这样的图，也不依赖显示器来决定它的位深。
fn screenshot_tiff(tags: &[(u16, &str)]) -> Vec<u8> {
    const WIDTH: u32 = 8;
    const HEIGHT: u32 = 8;
    // `STRIPOFFSETS`：像素数据在文件里的位置。
    const STRIP_OFFSETS: u16 = 273;

    /// 一个 `LONG` 字段。
    fn long(tag: u16, value: u32) -> (u16, u16, u32, Vec<u8>) {
        (tag, LONG, 1, value.to_le_bytes().to_vec())
    }

    /// 一个 `SHORT` 数组字段。
    fn shorts(tag: u16, values: &[u16]) -> (u16, u16, u32, Vec<u8>) {
        let bytes = values.iter().flat_map(|v| v.to_le_bytes()).collect();
        (tag, SHORT, values.len() as u32, bytes)
    }

    // 不透明的青色，按 IEEE half float 写（0.0、0.5、0.5、1.0），小端序。
    let teal: [u16; 4] = [0x0000, 0x3800, 0x3800, 0x3C00];
    let pixel_bytes: Vec<u8> = (0..WIDTH * HEIGHT)
        .flat_map(|_| teal)
        .flat_map(u16::to_le_bytes)
        .collect();

    // (tag, 类型, 个数, 值)。strip 的偏移先占位，等布局定下来再填。
    let mut fields: Vec<(u16, u16, u32, Vec<u8>)> = vec![
        long(256, WIDTH),
        long(257, HEIGHT),
        shorts(258, &[16; 4]),
        shorts(259, &[1]),
        shorts(262, &[2]),
        long(STRIP_OFFSETS, 0),
        shorts(277, &[4]),
        long(278, HEIGHT),
        long(279, pixel_bytes.len() as u32),
        shorts(284, &[1]),
        shorts(338, &[2]),
        shorts(339, &[3; 4]),
    ];
    for (tag, text) in tags {
        let mut value = text.as_bytes().to_vec();
        value.push(0);
        fields.push((*tag, ASCII, value.len() as u32, value));
    }
    fields.sort_by_key(|&(tag, ..)| tag);

    // 目录之后依次是超过四字节的值（按字对齐）和像素数据。
    let directory_end = 8 + 2 + 12 * fields.len() as u32 + 4;
    let mut tail: Vec<u8> = Vec::new();
    let mut entries: Vec<(u16, u16, u32, Vec<u8>)> = Vec::new();
    for (tag, kind, count, value) in &fields {
        let slot = if value.len() > 4 {
            let offset = directory_end + tail.len() as u32;
            tail.extend_from_slice(value);
            if tail.len() % 2 == 1 {
                tail.push(0);
            }
            offset.to_le_bytes().to_vec()
        } else {
            let mut inline = value.clone();
            inline.resize(4, 0);
            inline
        };
        entries.push((*tag, *kind, *count, slot));
    }
    let pixel_offset = directory_end + tail.len() as u32;

    // 文件头：小端字节序标记、指向首个目录的偏移、目录项数。
    let mut out = b"II*\0".to_vec();
    out.extend_from_slice(&8_u32.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    for (tag, kind, count, slot) in entries {
        out.extend_from_slice(&tag.to_le_bytes());
        out.extend_from_slice(&kind.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        if tag == STRIP_OFFSETS {
            out.extend_from_slice(&pixel_offset.to_le_bytes());
        } else {
            out.extend_from_slice(&slot);
        }
    }
    out.extend_from_slice(&0_u32.to_le_bytes());
    out.extend_from_slice(&tail);
    out.extend_from_slice(&pixel_bytes);
    out
}

/// `haystack` 里是否出现过 `needle` 这串字节。
fn contains(haystack: &[u8], needle: &str) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle.as_bytes())
}

#[test]
#[ignore = "needs a real macOS pasteboard; overwrites the user's clipboard"]
fn a_screenshot_shaped_tiff_pastes_via_the_appkit_fallback() {
    if !put_tiff(&screenshot_tiff(&[])) {
        skip("no GUI session to put a picture on the pasteboard");
        return;
    }
    let store = PasteDir::new("tiff16");
    let path = read_clipboard_image(store.path())
        .unwrap_or_else(|reason| panic!("a 16-bit floating-point TIFF must paste, got: {reason}"));
    assert_eq!(path, store.path().join("1.png"));
    assert_eq!(
        image::image_dimensions(&path).expect("the stored file is a real picture"),
        (8, 8)
    );
    assert_eq!(store.names(), ["1.png"], "no staging file is left behind");
}

#[test]
#[ignore = "needs a real macOS pasteboard; overwrites the user's clipboard"]
fn a_pasted_pictures_metadata_never_reaches_the_file() {
    // AppKit 的 `«class PNGf»` 转换会连图里的标签一起复制：TIFF 的
    // ImageDescription/Artist/Software 会落进 PNG 的 `eXIf` 块，再以一份
    // `iTXt` 形式的 XMP 包重复一次。而这个文件会被 base64 进之后每一次请求，
    // 所以粘贴只许留下像素，别的全部丢掉。
    const TAGS: [(u16, &str); 3] = [
        (IMAGE_DESCRIPTION, "SECRET-DESCRIPTION-alice"),
        (ARTIST, "SECRET-ARTIST-bob"),
        (SOFTWARE, "SECRET-SOFTWARE-mac"),
    ];
    if !put_tiff(&screenshot_tiff(&TAGS)) {
        skip("no GUI session to put a picture on the pasteboard");
        return;
    }

    // 对照组：让 AppKit 自己把同一张剪贴板图片转换一遍并整份保留。它若不再
    // 带着这些标签，本测试就无法区分“粘贴剥掉了标签”和“转换本身就没带
    // 标签”，也就什么都证明不了。
    let control = tempfile::NamedTempFile::new().expect("a temp file");
    assert!(
        osascript(APPKIT_PNG, control.path()),
        "AppKit converts the planted picture"
    );
    let converted = std::fs::read(control.path()).expect("AppKit's conversion");
    assert!(
        TAGS.iter().any(|&(_, text)| contains(&converted, text)),
        "AppKit's conversion no longer carries the fixture's tags, so this test proves nothing"
    );

    let store = PasteDir::new("secrets");
    let path = read_clipboard_image(store.path())
        .unwrap_or_else(|reason| panic!("the picture must paste, got: {reason}"));
    let bytes = std::fs::read(&path).expect("the pasted file is readable");
    let leaks = TAGS.iter().map(|&(_, text)| text);
    for leak in leaks.chain(["eXIf", "iTXt", "xmpmeta"]) {
        assert!(
            !contains(&bytes, leak),
            "{leak:?} survived into {} — the paste would re-send it on every turn",
            path.display()
        );
    }
    // 像素本身还得是完整的，没被剥离过程抹平。
    assert_eq!(
        image::image_dimensions(&path).expect("a real picture"),
        (8, 8)
    );
    assert_eq!(store.names(), ["1.png"], "no staging file is left behind");
}

#[test]
#[ignore = "needs a real macOS pasteboard; overwrites the user's clipboard"]
fn a_text_clipboard_says_what_is_missing() {
    let set_text = "on run argv\nset the clipboard to (item 1 of argv)\nend run";
    if !osascript(set_text, "not a picture") {
        skip("no GUI session to reach the pasteboard");
        return;
    }
    let store = PasteDir::new("text");
    let reason = read_clipboard_image(store.path()).expect_err("a text clipboard holds no picture");
    assert_eq!(reason, NO_IMAGE_ON_CLIPBOARD);
    assert!(
        store.names().is_empty(),
        "a refused paste leaves nothing behind"
    );
}
