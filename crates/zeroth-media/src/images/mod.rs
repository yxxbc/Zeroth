//! Inline terminal images: a pasted screenshot and the `read` tool's image
//! reads drawn as real pictures in the conversation (`docs/ui/images.md`).
//!
//! Four modules over two layers — pure and boundary — split the way the crate
//! always splits them:
//!
//! - [`geometry`] — pure. How many cells a picture takes at the terminal's
//!   font size under the `/settings` **Image width** cap, and the per-cell
//!   carrier that marks the rows reserved for it.
//! - [`registry`] — the process-global render policy (`/settings` plus what
//!   the terminal turned out to support) and the placement interner, so pure
//!   `ui` line builders can reserve a block without a new argument on every
//!   signature — and what the boundary last found at each picture's path, so
//!   a picture whose file is gone reserves nothing.
//! - [`payload`] — the other boundary: downscaling a picture before it is
//!   uploaded, which is what `/settings` **Auto-resize images** controls —
//!   and keeping the result on disk for the session, since an attachment is
//!   re-sent on every later turn.
//! - [`attachment`] — the wire's copy of a picture, encoded **once** per
//!   session and shared by reference by every request that re-sends it, so a
//!   turn allocates nothing picture-sized (`docs/architecture/memory.md`).
//! - [`fitted`] — pure. A PNG decoded at the size it will be shown or sent,
//!   streaming its rows through an area-average shrink so the source picture
//!   is never held whole (`docs/architecture/memory.md`).
//! - [`store`] — the paint boundary. What this terminal can draw (from the
//!   environment and `TIOCGWINSZ`, and — where those name nothing — the
//!   terminal's own answer inside the cursor query's read, never a stdin
//!   reader of its own), the encoded pictures, and the one pass that turns a
//!   reserved block into a picture in a `Buffer`.

pub use zeroth_model::types::AttachmentUrl;

pub mod attachment;
pub mod fitted;
pub mod geometry;
pub mod payload;
pub mod registry;
pub mod store;

pub use attachment::{
    ATTACHMENT_CACHE_MAX_BYTES, AttachmentCache, AttachmentStamp, attachment_data_url,
    attachment_mime, base64_encode_reader, clear_attachments, remember_attachment,
    retain_attachments,
};
pub use fitted::{
    Downsampler, FIT_MAX_SOURCE_PIXELS, WHOLE_DECODE_MAX_PIXELS, decode_png_fitted, fit_box,
    whole_decode_fits,
};
pub use geometry::{
    AUTO_RESIZE_MAX_AREA_PIXELS, AUTO_RESIZE_MAX_PIXELS, DEFAULT_FONT_SIZE, DEFAULT_IMAGE_WIDTH,
    FontSize, IMAGE_GUTTER_COLS, IMAGE_ID_MAX, IMAGE_MAX_ROWS, IMAGE_WIDTH_CHOICES, carrier,
    carrier_parts, fit_cells, image_budget, image_cells,
};
pub use payload::{
    Downscaled, PAYLOAD_CACHE_MAX_BYTES, cache_eviction, cached_downscale, cached_payload_file,
    downscale_for_model, downscale_for_model_at, downscale_to, payload_cache_key, payload_mime,
    set_payload_cache_dir,
};
pub use registry::{
    ImagePolicy, Placement, ScrollingFrame, any_placements, auto_resizing, brand_image_path,
    graphics_available, in_scrolling_frame, known_missing, known_size, mascot_image_path, place,
    place_in, placement, policy, recheck_pictures, remember_missing, remember_size,
    resolve_image_path, scrolling_frame, set_brand_image_dir, set_mascot_image_path, set_policy,
    set_welcome_image_path, set_work_dir, showing, welcome_image_path,
};
pub use store::{
    Detection, GraphicsReply, IMAGE_CELL_SIZE_ENV, IMAGE_PROTOCOL_ENV, IMAGE_RETRANSMIT_ENV,
    IMAGES_ENV, ImageStore, MULTIPLEXER_SESSION_VARS, graphics_query_wanted, images_disabled,
    kitty_from_env, load_fitted, parse_cell_size, protocol_after_reply, protocol_from_name,
    protocol_off, retransmit_forced, under_multiplexer,
};

/// 图片相关的**常驻内存**上限，单位字节；`ZEROTH_IMAGE_MEMORY_MAX_BYTES` 覆盖
/// （与 `doc_budget` 同一形状：数字生效，`0` 表示不设限，其它值退回默认）。
///
/// 管的是两块缓存——终端里已编码的图元（`store`）与要随每次请求重发的
/// attachment 编码（`attachment`）——而不是磁盘上的 payload 缓存。两者相加
/// 才是这个整天挂在终端里的进程会为图片多付的代价，所以它们共用同一个数，
/// 而不是各自写死一个常量。
pub const IMAGE_MEMORY_DEFAULT_BYTES: usize = 8 * 1024 * 1024;

/// [`IMAGE_MEMORY_DEFAULT_BYTES`] 按环境变量解析后的结果。
#[must_use]
pub fn image_memory_budget(env_value: Option<&str>) -> usize {
    match env_value.map(str::trim) {
        Some("0") => 0,
        Some(value) => value
            .parse::<usize>()
            .ok()
            .filter(|bytes| *bytes > 0)
            .unwrap_or(IMAGE_MEMORY_DEFAULT_BYTES),
        None => IMAGE_MEMORY_DEFAULT_BYTES,
    }
}

/// 本进程的图片内存预算（读一次环境变量）。
#[must_use]
pub fn image_budget_now() -> usize {
    image_memory_budget(
        std::env::var("ZEROTH_IMAGE_MEMORY_MAX_BYTES")
            .ok()
            .as_deref(),
    )
}

/// The lock every test that moves the process-global image policy (or the
/// scrolling-frame scope) holds, so parallel tests cannot see each other's
/// state.
///
/// It lives here rather than in either test module because `ui`'s image tests
/// and this module's own both write the one policy: two locks would serialise
/// each group against itself and leave the pair racing.
pub fn policy_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The pixel size an image `read`'s own fact line reports.
///
/// The `read` tool answers an image with one line —
/// `Read image (JPEG, 700x689, 63 KB)`
/// (`zeroth_providers::tools::format_read_image`) — and that line is the *only*
/// record of the picture's shape that survives a `/resume`: the rollout keeps
/// the cell's text, not the file's header. So the renderer reads the size
/// back out of it rather than opening the file, which also keeps the row
/// reservation in pure code.
///
/// The **first** `WxH` is the one taken, which is what makes an auto-resized
/// read still reserve the right rows: the fact line leads with the file's own
/// dimensions and names the downscaled ones afterwards.
#[must_use]
pub fn read_image_size(output: &str) -> Option<(u32, u32)> {
    // The head marker is the gate, not just a hint: a text `read` renders as
    // numbered source, and a line like `12 max=3x4` would otherwise parse as
    // a 3x4 picture and reserve rows for a file that has none.
    if !zeroth_model::types::is_image_read_output(output)
        && !zeroth_model::types::is_image_shown_output(output)
    {
        return None;
    }
    let line = output.lines().next()?;
    let mut rest = line;
    while let Some(at) = rest.find(['x', 'X']) {
        let (before, after) = rest.split_at(at);
        let after = &after[1..];
        let w: String = before
            .chars()
            .rev()
            .take_while(char::is_ascii_digit)
            .collect();
        let h: String = after.chars().take_while(char::is_ascii_digit).collect();
        if !w.is_empty() && !h.is_empty() {
            let w: u32 = w.chars().rev().collect::<String>().parse().ok()?;
            let h: u32 = h.parse().ok()?;
            if w > 0 && h > 0 {
                return Some((w, h));
            }
        }
        rest = after;
    }
    None
}

/// The pixel size a picture is downscaled to before it is sent to the model,
/// or `None` when it already fits `max` on both edges.
///
/// Aspect-preserving and shrink-only, so a coordinate in the resized picture
/// maps back to the original by one scale factor.
#[must_use]
pub fn resize_target(px: (u32, u32), max: u32) -> Option<(u32, u32)> {
    resize_target_within(px, max, geometry::AUTO_RESIZE_MAX_AREA_PIXELS)
}

/// [`resize_target`] with the area bound spelled out — the testable half, so a
/// 2000-pixel edge cannot silently mean 16 MB of RGBA.
#[must_use]
pub fn resize_target_within(px: (u32, u32), max: u32, max_area: u64) -> Option<(u32, u32)> {
    let (w, h) = (px.0.max(1), px.1.max(1));
    let max = max.max(1);
    let area = u64::from(w) * u64::from(h);
    let over_edges = w > max || h > max;
    let over_area = max_area > 0 && area > max_area;
    if !over_edges && !over_area {
        return None;
    }
    // 两个上限各给出一个比例，取更小的那个；只按一个缩放会悄悄放过另一个。
    let mut ratio = if over_edges {
        (f64::from(max) / f64::from(w)).min(f64::from(max) / f64::from(h))
    } else {
        1.0
    };
    if over_area {
        ratio = ratio.min((max_area as f64 / area as f64).sqrt());
    }
    // 面积是硬上限，四舍五入可能正好把它顶破（1999² 取整成 2000² 就不再合规），
    // 所以面积受限时一律向下取整。
    let fit = |value: u32| -> u32 {
        let scaled = f64::from(value) * ratio;
        let rounded = if over_area {
            scaled.floor()
        } else {
            scaled.round()
        };
        (rounded as u32).max(1)
    };
    Some((fit(w), fit(h)))
}

#[cfg(test)]
mod tests;
