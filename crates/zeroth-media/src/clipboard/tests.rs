//! 粘贴的测试：编号、淘汰、上限写入、PNG 元数据剥离、OSC 52 框架。
//!
//! 留在单独一个文件里，是因为大半断言的是**纯规则**（编号、淘汰顺序、剥块清单），
//! 与被测代码本身的 I/O 组织无关。

use super::*;

// Linux 的拒绝文案与判定住在 `clipboard::linux` 里；`use super::*` 不会带出
// 一个私有子模块的名字，所以这里显式取用——只在 Linux 上编译，别的平台没有
// 这些符号。
#[cfg(target_os = "linux")]
use super::linux::{NO_DISPLAY_REASON, UNREACHABLE_HINT, require_display};

/// A fresh, empty paste folder.
fn store() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

/// The folder's file names, sorted.
fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn tiny_png() -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_fn(3, 2, |x, y| {
        image::Rgba([x as u8 * 40, y as u8 * 90, 7, 255])
    })
    .write_to(&mut out, image::ImageFormat::Png)
    .unwrap();
    out.into_inner()
}

// ===== a session with no display (docs/input/image-paste.md) =====

#[cfg(target_os = "linux")]
#[test]
fn a_session_with_no_display_is_refused_before_any_clipboard_is_probed() {
    let empty = std::ffi::OsStr::new("");
    for (display, wayland) in [
        (None, None),
        (Some(empty), None),
        (None, Some(empty)),
        (Some(empty), Some(empty)),
    ] {
        let reason = require_display(display, wayland).unwrap_err();
        // The cause, naming both variables: a container user has to know
        // which ones to forward.
        assert!(reason.contains("no desktop clipboard"), "{reason}");
        assert!(reason.contains("DISPLAY"), "{reason}");
        assert!(reason.contains("WAYLAND_DISPLAY"), "{reason}");
        // And what works instead, since Ctrl+V here never will.
        assert!(reason.contains("image file"), "{reason}");
        assert!(reason.contains("read its path"), "{reason}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn either_display_keeps_the_native_paste_path() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let empty = OsStr::new("");
    let x11 = OsStr::new(":0");
    let wayland = OsStr::new("wayland-0");
    // A value this process cannot read as UTF-8 is still a configured
    // display, and the backend's to accept or refuse.
    let not_utf8 = OsStr::from_bytes(b"wayland-\xff");
    for (display, wayland) in [
        (Some(x11), None),
        (None, Some(wayland)),
        (Some(x11), Some(wayland)),
        (Some(empty), Some(wayland)),
        (Some(x11), Some(empty)),
        (None, Some(not_utf8)),
    ] {
        assert_eq!(require_display(display, wayland), Ok(()));
    }
}

#[cfg(target_os = "linux")]
#[test]
fn both_paste_refusals_speak_the_apps_own_name() {
    // Wording ported from a reference tool arrives carrying that tool's
    // name (CLAUDE.md *Conventions*), so each sentence is pinned to ours.
    for sentence in [NO_DISPLAY_REASON, UNREACHABLE_HINT] {
        assert!(
            sentence.contains(zeroth_model::types::APP_NAME),
            "{sentence}"
        );
    }
}

#[test]
fn an_unreachable_clipboard_keeps_its_cause() {
    let reason = clipboard_unavailable("X11 server connection timed out");
    assert!(
        reason.starts_with("clipboard unavailable: X11 server connection timed out"),
        "{reason}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn an_unreachable_linux_clipboard_points_at_the_image_file_instead() {
    let reason = clipboard_unavailable("X11 server connection timed out");
    assert!(reason.contains("display"), "{reason}");
    assert!(reason.contains("image file"), "{reason}");
    assert!(reason.contains("read its path"), "{reason}");
}

// ===== where a paste is saved (docs/input/image-paste.md) =====

#[test]
fn paste_store_dir_is_a_session_folder_under_the_config_home() {
    assert_eq!(
        paste_store_dir(Path::new("/home/me/.zeroth"), "773c1c6cb321"),
        PathBuf::from("/home/me/.zeroth/image-cache/773c1c6cb321")
    );
}

#[test]
fn next_image_number_is_one_past_the_highest_numbered_name() {
    assert_eq!(next_image_number([]), 1, "an empty folder starts at 1");
    assert_eq!(next_image_number(["1.png", "2.jpg", "3.png"]), 4);
    // Numbers, not positions: a deleted paste leaves a gap, never a clash.
    assert_eq!(next_image_number(["1.png", "7.png"]), 8);
    // Only numbered names count — an in-flight staging file, a stray
    // note, a dotfile — so nothing else in the folder can shift them.
    assert_eq!(
        next_image_number([".zeroth-paste-Ab12.png", "notes.txt", "2.png", ".DS_Store"]),
        3
    );
}

#[test]
fn pasted_images_are_numbered_in_paste_order_within_their_folder() {
    let store = store();
    let png = tiny_png();
    let first = stream_encoded_image_into(store.path(), &mut &png[..], "png").unwrap();
    let second = stream_encoded_image_into(store.path(), &mut &png[..], "png").unwrap();
    let pixels = image::RgbaImage::from_pixel(2, 2, image::Rgba([1, 2, 3, 255]));
    let third = encode_png_into(store.path(), &image::DynamicImage::ImageRgba8(pixels)).unwrap();
    assert_eq!(first, store.path().join("1.png"));
    assert_eq!(second, store.path().join("2.png"));
    assert_eq!(
        third,
        store.path().join("3.png"),
        "every path numbers from the same folder"
    );
    assert_eq!(
        names(store.path()),
        ["1.png", "2.png", "3.png"],
        "and leaves no staging file behind"
    );
}

#[test]
fn a_paste_never_overwrites_a_picture_already_in_the_folder() {
    let store = store();
    std::fs::write(store.path().join("1.png"), b"someone else's picture").unwrap();
    let png = tiny_png();
    let path = stream_encoded_image_into(store.path(), &mut &png[..], "png").unwrap();
    assert_eq!(path, store.path().join("2.png"));
    assert_eq!(
        std::fs::read(store.path().join("1.png")).unwrap(),
        b"someone else's picture"
    );
}

#[test]
fn the_paste_folder_is_created_on_first_use() {
    // `{config_home}/image-cache/{session}` does not exist until the
    // first paste — a session that never pastes never makes it.
    let store = store();
    let dir = store.path().join("image-cache").join("773c1c6cb321");
    let png = tiny_png();
    let path = stream_encoded_image_into(&dir, &mut &png[..], "png").unwrap();
    assert_eq!(path, dir.join("1.png"));
}

// ===== bounding the store (docs/input/image-paste.md) =====

/// `(folder, bytes, age-in-days)` → the shape the sweep weighs.
fn folders(rows: &[(&str, u64, u64)]) -> Vec<(PathBuf, u64, std::time::SystemTime)> {
    let day = std::time::Duration::from_secs(86_400);
    rows.iter()
        .map(|(name, bytes, age)| {
            (
                PathBuf::from(format!("/c/image-cache/{name}")),
                *bytes,
                std::time::UNIX_EPOCH + day * 400 - day * u32::try_from(*age).unwrap(),
            )
        })
        .collect()
}

#[test]
fn a_store_inside_the_cap_evicts_nothing() {
    let entries = folders(&[("a", 40, 90), ("b", 30, 2)]);
    assert!(
        evictable_paste_dirs(&entries, 100, Path::new("/c/image-cache/b")).is_empty(),
        "an old folder is kept while there is room — a conversation stays resumable"
    );
}

#[test]
fn a_store_over_the_cap_evicts_the_oldest_until_it_fits() {
    // Oldest first, and only as far as the cap needs: the newest
    // conversations keep their pictures.
    let entries = folders(&[("old", 50, 90), ("mid", 50, 40), ("new", 50, 1)]);
    assert_eq!(
        evictable_paste_dirs(&entries, 120, Path::new("/c/image-cache/new")),
        vec![PathBuf::from("/c/image-cache/old")],
        "one eviction is enough to fit 150 into 120"
    );
    assert_eq!(
        evictable_paste_dirs(&entries, 60, Path::new("/c/image-cache/new")),
        vec![
            PathBuf::from("/c/image-cache/old"),
            PathBuf::from("/c/image-cache/mid"),
        ]
    );
}

#[test]
fn the_live_sessions_folder_is_never_evicted() {
    // Even as the oldest and over the cap: the pictures the open
    // conversation is still sending must not go.
    let entries = folders(&[("mine", 500, 900), ("other", 10, 1)]);
    assert_eq!(
        evictable_paste_dirs(&entries, 1, Path::new("/c/image-cache/mine")),
        vec![PathBuf::from("/c/image-cache/other")],
        "everything else goes first, and the live folder stays regardless"
    );
}

#[test]
fn an_empty_folder_goes_whatever_the_cap_says() {
    // A paste that failed after creating the folder leaves an empty one.
    // Deleting it loses nothing, so it never waits for the cap.
    let entries = folders(&[("empty", 0, 3), ("kept", 10, 2)]);
    assert_eq!(
        evictable_paste_dirs(&entries, 10_000, Path::new("/c/image-cache/kept")),
        vec![PathBuf::from("/c/image-cache/empty")]
    );
}

#[test]
fn a_cap_of_zero_means_no_limit() {
    // The `ZEROTH_CHECKPOINT_MAX_BYTES` convention: 0 disables the
    // bound rather than evicting everything.
    let entries = folders(&[("a", 900, 90), ("b", 900, 2)]);
    assert_eq!(
        evictable_paste_dirs(&entries, 0, Path::new("/c/image-cache/b")),
        Vec::<PathBuf>::new()
    );
}

// ===== Ctrl+V file fast path (docs/input/image-paste.md) =====

#[test]
fn accepted_image_extension_recognises_the_backend_formats() {
    for ok in ["a.png", "b.PNG", "c.jpg", "d.JPEG", "e.gif", "f.webp"] {
        assert!(
            accepted_image_extension(Path::new(ok)).is_some(),
            "{ok} should copy verbatim"
        );
    }
    assert_eq!(
        accepted_image_extension(Path::new("shot.PnG")).as_deref(),
        Some("png"),
        "the extension is lowercased for the saved name"
    );
    for bad in ["a.bmp", "b.txt", "c.tiff", "noext", "d.png.zip"] {
        assert!(
            accepted_image_extension(Path::new(bad)).is_none(),
            "{bad} must go through the decode path"
        );
    }
}

#[test]
fn a_pasted_image_file_is_copied_verbatim_not_transcoded() {
    // A real (tiny) PNG on disk: the fast path must copy its exact bytes
    // into the paste folder — never hand back the user's own path (the
    // discard cleanup deletes what we return; see docs/input/image-paste.md).
    let src_dir = tempfile::tempdir().unwrap();
    let src = src_dir.path().join("shot.png");
    image::RgbaImage::from_pixel(2, 2, image::Rgba([1, 2, 3, 255]))
        .save(&src)
        .unwrap();
    let original = std::fs::read(&src).unwrap();

    let store = store();
    let result =
        image_from_files(store.path(), std::slice::from_ref(&src)).expect("fast path taken");
    let path = result.expect("copy succeeds");
    assert_eq!(
        path,
        store.path().join("1.png"),
        "our own numbered copy, extension preserved — never the user's file"
    );
    assert_eq!(std::fs::read(&path).unwrap(), original, "bytes verbatim");
    assert!(src.exists(), "the user's file is untouched");
}

#[test]
fn a_junk_file_with_an_image_extension_is_rejected() {
    // The extension says png but the header doesn't parse: neither the
    // fast copy nor the decode path can use it, so the file list yields
    // nothing and the caller falls through to the raw-clipboard path.
    let dir = tempfile::tempdir().unwrap();
    let fake = dir.path().join("fake.png");
    std::fs::write(&fake, b"not an image at all").unwrap();
    let store = store();
    assert!(image_from_files(store.path(), &[fake]).is_none());
    assert!(names(store.path()).is_empty(), "nothing saved");
}

#[test]
fn an_unlisted_extension_still_decodes_and_reencodes_to_png() {
    // PNG bytes under an extension the fast path doesn't recognise: the
    // verbatim copy is skipped, but image::open sniffs the content and
    // the fallback transcodes it to a PNG in the folder like before.
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("shot.img");
    image::RgbaImage::from_pixel(2, 2, image::Rgba([9, 8, 7, 255]))
        .save_with_format(&src, image::ImageFormat::Png)
        .unwrap();

    let store = store();
    let result = image_from_files(store.path(), &[src]).expect("decode path taken");
    let path = result.expect("transcode succeeds");
    assert_eq!(path, store.path().join("1.png"));
    assert!(image::open(&path).is_ok(), "the copy is a valid PNG");
}

// ===== the streamed clipboard image (docs/input/image-paste.md) =====

#[test]
fn a_capped_writer_passes_everything_under_the_cap() {
    let data: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
    let mut out = CappedWriter::new(Vec::new(), 1 << 20);
    std::io::copy(&mut &data[..], &mut out).unwrap();
    assert_eq!(out.into_inner(), data, "bytes verbatim, in order");
}

#[test]
fn a_capped_writer_refuses_a_stream_past_the_cap() {
    use std::io::Read as _;
    let mut out = CappedWriter::new(Vec::new(), 1024);
    let err = std::io::copy(&mut std::io::repeat(7).take(1025), &mut out).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    // Exactly at the cap is fine: the cap bounds the file, it is not a
    // strict inequality that turns a legitimate size into an error.
    let mut out = CappedWriter::new(Vec::new(), 1024);
    std::io::copy(&mut std::io::repeat(7).take(1024), &mut out).unwrap();
    assert_eq!(out.into_inner().len(), 1024);
}

#[test]
fn an_encoded_clipboard_image_streams_verbatim_into_the_folder() {
    // The clipboard already holds a PNG, so its bytes go straight to the
    // saved file — never decoded, never re-encoded, never held whole.
    let store = store();
    let png = tiny_png();
    let path = stream_encoded_image_into_capped(store.path(), &mut &png[..], "png", 1 << 20)
        .expect("the encoded bytes are accepted");
    assert_eq!(path, store.path().join("1.png"));
    assert_eq!(std::fs::read(&path).unwrap(), png, "bytes verbatim");
}

#[test]
fn junk_bytes_on_the_image_target_are_refused_and_leave_no_file() {
    // An owner that advertises image/png but serves garbage: the header
    // check refuses it — the caller falls through to arboard — and the
    // half-written staging file goes with the refusal.
    let store = store();
    let junk = b"definitely not a png".to_vec();
    assert!(
        stream_encoded_image_into_capped(store.path(), &mut &junk[..], "png", 1 << 20).is_err()
    );
    assert!(
        names(store.path()).is_empty(),
        "a refused stream leaves nothing behind"
    );
}

#[test]
fn an_empty_image_target_is_refused_too() {
    let store = store();
    assert!(stream_encoded_image_into_capped(store.path(), &mut &b""[..], "png", 1 << 20).is_err());
    assert!(names(store.path()).is_empty());
}

#[test]
fn a_stream_past_the_byte_cap_is_a_refusal_the_caller_can_tell_apart() {
    // A runaway owner is cut off at the cap — and reported as *too large*,
    // not as "nothing here": falling through to arboard would have it
    // decode the very picture the cap exists to keep out of memory.
    use std::io::Read as _;
    let store = store();
    let mut endless = std::io::repeat(0x89).take(4096);
    let err = stream_encoded_image_into_capped(store.path(), &mut endless, "png", 1024)
        .expect_err("refused");
    assert!(err.contains("exceeds"), "{err}");
    assert!(names(store.path()).is_empty());
}

#[test]
fn the_png_fallback_round_trips_the_pixels_exactly() {
    // The decode path's encoder streams into the saved file — no
    // whole-PNG buffer — and PNG is lossless, so what comes back is
    // pixel-identical.
    let store = store();
    let original = image::RgbaImage::from_fn(5, 4, |x, y| {
        image::Rgba([x as u8 * 50, y as u8 * 60, 3, 200])
    });
    let path = encode_png_into(
        store.path(),
        &image::DynamicImage::ImageRgba8(original.clone()),
    )
    .expect("encode");
    assert_eq!(path, store.path().join("1.png"));
    let back = image::open(&path).unwrap().into_rgba8();
    assert_eq!(back.dimensions(), (5, 4));
    assert_eq!(back.into_raw(), original.into_raw());
}

// ===== the macOS conversion's metadata strip (docs/input/image-paste.md) =====

/// What every metadata chunk [`png_with`] writes carries, so a test can
/// look for it in the bytes. The zlib-wrapped chunks store it
/// uncompressed, so a search that misses it means it is gone.
const SECRET: &[u8] = b"SECRET-37.7749N-122.4194W";

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

/// `data` as a zlib stream of one stored (uncompressed) block.
fn zlib_stored(data: &[u8]) -> Vec<u8> {
    let len = u16::try_from(data.len()).unwrap();
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in data {
        a = (a + u32::from(byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    [
        &[0x78, 0x01, 0x01][..],
        &len.to_le_bytes(),
        &(!len).to_le_bytes(),
        data,
        &((b << 16) | a).to_be_bytes(),
    ]
    .concat()
}

/// One chunk of every kind the strip must drop — the ICC profile, EXIF,
/// the XMP packet, plain and compressed text, and a private chunk no
/// decoder has heard of — each carrying [`SECRET`].
fn metadata_chunks() -> Vec<([u8; 4], Vec<u8>)> {
    let xmp = [
        b"<x:xmpmeta><dc:creator>".as_slice(),
        SECRET,
        b"</dc:creator></x:xmpmeta>",
    ];
    vec![
        (
            *b"iCCP",
            [b"ICC Profile\0\0".as_slice(), &zlib_stored(SECRET)].concat(),
        ),
        (*b"eXIf", [b"MM\0*\0\0\0\x08".as_slice(), SECRET].concat()),
        (
            *b"iTXt",
            [&b"XML:com.adobe.xmp\0\0\0\0\0"[..], &xmp.concat()].concat(),
        ),
        (*b"tEXt", [b"Software\0".as_slice(), SECRET].concat()),
        (
            *b"zTXt",
            [b"Comment\0\0".as_slice(), &zlib_stored(SECRET)].concat(),
        ),
        (*b"prVt", SECRET.to_vec()),
    ]
}

/// A PNG of `pixels` — with `palette`'s `PLTE` and `tRNS` when given —
/// and, when `metadata`, every chunk of [`metadata_chunks`] between its
/// header and its image data, plus one more `tEXt` after the data. The
/// encoder is deterministic, so the same picture with and without them
/// differs by exactly those chunks: stripping one must give the other.
fn png_with(
    (width, height): (u32, u32),
    (color, depth): (png::ColorType, png::BitDepth),
    palette: Option<(&[u8], &[u8])>,
    pixels: &[u8],
    metadata: bool,
) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width, height);
    encoder.set_color(color);
    encoder.set_depth(depth);
    if let Some((plte, trns)) = palette {
        encoder.set_palette(plte);
        encoder.set_trns(trns);
    }
    let mut writer = encoder.write_header().unwrap();
    if metadata {
        for (kind, data) in metadata_chunks() {
            writer
                .write_chunk(png::chunk::ChunkType(kind), &data)
                .unwrap();
        }
    }
    writer.write_image_data(pixels).unwrap();
    if metadata {
        let comment = [b"Comment\0".as_slice(), SECRET].concat();
        writer
            .write_chunk(png::chunk::ChunkType(*b"tEXt"), &comment)
            .unwrap();
    }
    writer.finish().unwrap();
    out
}

const RGBA8: (png::ColorType, png::BitDepth) = (png::ColorType::Rgba, png::BitDepth::Eight);

/// A 4×3 picture's RGBA bytes, 8 bits a sample.
fn rgba8_pixels() -> Vec<u8> {
    (0..4 * 3 * 4).map(|i| (i * 21 % 256) as u8).collect()
}

/// [`strip_png_metadata`] over `png` in memory, its count checked.
fn strip(png: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let written = strip_png_metadata(&mut &png[..], &mut out)?;
    assert_eq!(written, out.len() as u64, "the count is what was written");
    Ok(out)
}

#[test]
fn the_strip_keeps_only_the_chunks_that_draw_the_picture() {
    let dirty = png_with((4, 3), RGBA8, None, &rgba8_pixels(), true);
    assert!(contains(&dirty, SECRET), "the fixture carries its metadata");
    let stripped = strip(&dirty).expect("a whole PNG");
    assert!(!contains(&stripped, SECRET), "no metadata survives");
    // The picture's own chunks come through verbatim — CRCs, compression
    // and all — so the strip is exactly the picture without the rest.
    assert_eq!(
        stripped,
        png_with((4, 3), RGBA8, None, &rgba8_pixels(), false)
    );
    let back = image::load_from_memory(&stripped).expect("still a PNG");
    assert_eq!(back.into_rgba8().into_raw(), rgba8_pixels());
}

#[test]
fn a_png_with_nothing_to_strip_comes_through_byte_for_byte() {
    let clean = png_with((4, 3), RGBA8, None, &rgba8_pixels(), false);
    assert_eq!(strip(&clean).unwrap(), clean);
}

#[test]
fn a_sixteen_bit_picture_keeps_its_depth() {
    // AppKit's PNG of a 16-bit TIFF may well be 16-bit itself: the strip
    // never decodes, so the samples come through as they are.
    let shape = (png::ColorType::Rgba, png::BitDepth::Sixteen);
    let pixels: Vec<u8> = (0..4 * 3 * 8).map(|i| (i * 37 % 256) as u8).collect();
    let stripped = strip(&png_with((4, 3), shape, None, &pixels, true)).unwrap();
    assert_eq!(stripped, png_with((4, 3), shape, None, &pixels, false));
    assert!(matches!(
        image::load_from_memory(&stripped).unwrap(),
        image::DynamicImage::ImageRgba16(_)
    ));
}

#[test]
fn a_palette_picture_keeps_its_palette_and_transparency() {
    // PLTE and tRNS are the picture, not a description of it: red at
    // half alpha, then opaque green.
    let shape = (png::ColorType::Indexed, png::BitDepth::Eight);
    let palette = (&[255, 0, 0, 0, 255, 0][..], &[128][..]);
    let pixels = [0, 1, 1, 0];
    let stripped = strip(&png_with((2, 2), shape, Some(palette), &pixels, true)).unwrap();
    assert_eq!(
        stripped,
        png_with((2, 2), shape, Some(palette), &pixels, false)
    );
    let back = image::load_from_memory(&stripped).unwrap().into_rgba8();
    assert_eq!(back.get_pixel(0, 0).0, [255, 0, 0, 128]);
    assert_eq!(back.get_pixel(1, 0).0, [0, 255, 0, 255]);
}

#[test]
fn bytes_after_the_end_of_the_picture_are_dropped() {
    let clean = png_with((4, 3), RGBA8, None, &rgba8_pixels(), false);
    assert_eq!(strip(&[&clean[..], SECRET].concat()).unwrap(), clean);
}

#[test]
fn the_strip_refuses_anything_but_a_whole_png() {
    let clean = png_with((4, 3), RGBA8, None, &rgba8_pixels(), false);
    let dirty = png_with((4, 3), RGBA8, None, &rgba8_pixels(), true);
    let signature = &clean[..8];
    // Signature (8) + IHDR (25): what follows starts at the image data.
    let no_header = [signature, &clean[33..]].concat();
    let too_long = [signature, &0x8000_0000_u32.to_be_bytes(), b"IHDR"].concat();
    for (what, bytes) in [
        ("nothing", &b""[..]),
        ("a GIF", &b"GIF89a\x01\x00\x01\x00"[..]),
        ("a bare signature", signature),
        ("a first chunk that is not IHDR", &no_header),
        ("a chunk longer than the format allows", &too_long),
        (
            "a picture cut inside its image data",
            &clean[..clean.len() - 20],
        ),
        ("a picture cut inside a chunk it drops", &dirty[..60]),
        ("a picture with no IEND", &clean[..clean.len() - 12]),
    ] {
        assert!(strip(bytes).is_err(), "{what} is refused");
    }
}

#[test]
fn a_converted_png_is_stored_stripped_as_the_folders_next_number() {
    // The macOS conversion's way in: AppKit's PNG, metadata and all, is
    // the source, and what takes the number is the stripped copy.
    let store = store();
    let source = tempfile::tempdir().unwrap();
    let converted = source.path().join("appkit.png");
    std::fs::write(
        &converted,
        png_with((4, 3), RGBA8, None, &rgba8_pixels(), true),
    )
    .unwrap();
    let path = store_png_without_metadata(store.path(), &converted, 1 << 20).expect("stored");
    assert_eq!(path, store.path().join("1.png"));
    assert_eq!(
        std::fs::read(&path).unwrap(),
        png_with((4, 3), RGBA8, None, &rgba8_pixels(), false)
    );
    assert_eq!(names(store.path()), ["1.png"], "no staging file is left");
}

#[test]
fn a_conversion_that_is_not_a_png_is_refused_and_leaves_nothing() {
    let store = store();
    let source = tempfile::tempdir().unwrap();
    let converted = source.path().join("appkit.png");
    std::fs::write(&converted, b"definitely not a png").unwrap();
    assert!(matches!(
        store_png_without_metadata(store.path(), &converted, 1 << 20),
        Err(StreamError::Failed(_))
    ));
    assert!(names(store.path()).is_empty());
}

#[test]
fn a_conversion_past_the_byte_cap_is_refused_as_too_large() {
    // The cap every other paste path keeps: a refusal the caller can
    // tell apart, with nothing left in the folder.
    let store = store();
    let source = tempfile::tempdir().unwrap();
    let converted = source.path().join("appkit.png");
    std::fs::write(
        &converted,
        png_with((4, 3), RGBA8, None, &rgba8_pixels(), false),
    )
    .unwrap();
    assert!(matches!(
        store_png_without_metadata(store.path(), &converted, 16),
        Err(StreamError::TooLarge(_))
    ));
    assert!(names(store.path()).is_empty());
}

#[test]
fn base64_encode_matches_the_rfc_vectors() {
    // RFC 4648 §10 — exercises the 0/1/2 trailing-pad cases and empty input.
    assert_eq!(base64_encode(b""), "");
    assert_eq!(base64_encode(b"f"), "Zg==");
    assert_eq!(base64_encode(b"fo"), "Zm8=");
    assert_eq!(base64_encode(b"foo"), "Zm9v");
    assert_eq!(base64_encode(b"foob"), "Zm9vYg==");
    assert_eq!(base64_encode(b"fooba"), "Zm9vYmE=");
    assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
}

#[test]
fn base64_encode_handles_high_bytes() {
    // Non-ASCII bytes (e.g. a UTF-8 multibyte char) encode by their raw bytes.
    assert_eq!(base64_encode(&[0xff, 0xfe, 0xfd]), "//79");
}

#[test]
fn osc52_sequence_frames_the_base64_in_the_set_clipboard_escape() {
    assert_eq!(osc52_sequence("foobar").unwrap(), "\x1b]52;c;Zm9vYmFy\x07");
}

#[test]
fn osc52_sequence_rejects_oversized_input() {
    let big = "a".repeat(OSC52_MAX_BYTES + 1);
    assert!(osc52_sequence(&big).is_err());
}

#[test]
fn osc52_sequence_allows_input_at_the_cap() {
    let at_cap = "a".repeat(OSC52_MAX_BYTES);
    assert!(osc52_sequence(&at_cap).is_ok());
}
