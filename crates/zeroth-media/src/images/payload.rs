//! 给**模型**缩图，而不是给屏幕。
//!
//! `/settings` 里的 **Auto-resize images** 作用于请求：一张手机原图或 retina 截图，
//! base64 后动辄数兆，provider 要么拒收，要么整份计费；而模型即使拿到 2000 像素宽
//! 的同一张图，也读不出额外信息。两条上传图片的路径——`read` 工具的图片分支和
//! Ctrl+V——都先经过这里。
//!
//! 过去这里会产生一次内存尖峰，现在靠两处改动压住了
//! （`docs/architecture/memory.md`）：
//!
//! - 缩小交给 [`super::fitted`]：PNG 一边读行一边做面积平均，不会把整张源图放上堆；
//!   其他格式用 thumbnail，绕开 `f32` 重采样缓冲，源图像素数超过
//!   [`super::WHOLE_DECODE_MAX_PIXELS`] 时直接拒绝。
//! - 缩好的结果**落到磁盘**：每张图一个 sidecar，位置在会话临时根下的
//!   [`set_payload_cache_dir`]，键由路径、大小、mtime 和上限一起算出。附件会随着
//!   后续上下文在**每一个回合**重发；以前每回合都重新解码、重新缩原图，现在新回合
//!   只读一个小文件（[`cached_downscale`]），对原图最多 `stat` 一次。
//!
//! 这个模块负责边界工作（解码、重编码、写盘）。它依赖的缓存键和“不放大”的尺寸
//! 计算都是纯函数，另有单元测试。

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

use image::{DynamicImage, ImageFormat};

use super::fitted::{decode_png_fitted, whole_decode_fits};
use super::{AUTO_RESIZE_MAX_PIXELS, auto_resizing, resize_target};

/// 缩小的照片重编码为 JPEG 时用的质量。80 与参考实现一致：在这个尺寸下肉眼看不出
/// 与原件的差别，体积却远低于同图的 PNG。
const JPEG_QUALITY: u8 = 80;

/// 单次缩图允许解码的**源字节**上限。有些图仅凭像素数看不出来工作量（层数很深的
/// PNG、动画），所以再加一道字节闸。相对“一次图片 read 约 3.75 MB”已经很宽松。
const MAX_DECODE_BYTES: usize = 64 * 1024 * 1024;

/// 一个会话在磁盘上最多保留多少缩图载荷，超出后从最旧的开始删。缓存的意义是让重发
/// 的附件不用解码第二次（`docs/architecture/memory.md`），而不是让长会话粘贴几十张
/// 截图后永远留着全部副本。值为 `0` 表示不限制。
pub const PAYLOAD_CACHE_MAX_BYTES: u64 = 64 * 1024 * 1024;

/// 一张重编码后足够小的图片。
pub struct Downscaled {
    /// 重编码得到的字节。
    pub bytes: Vec<u8>,
    /// 字节现在的格式：JPEG 仍是 JPEG，其他格式统一变成 PNG——本构建既能读又能写
    /// 的无损格式只有它。
    pub format: ImageFormat,
    /// 重编码后的像素尺寸。
    pub size: (u32, u32),
}

/// 把 `bytes` 缩到最长边不超过 [`AUTO_RESIZE_MAX_PIXELS`]；不需要处理时给 `None`。
///
/// 返回 `None` 的几种情况：本来就不大、设置关着、字节解不开，或者重编码后反而更大。
/// 最后一条很重要——照片转 PNG 经常变大，为了省字节却上传更多是一笔亏本买卖。
#[must_use]
pub fn downscale_for_model(bytes: &[u8], format: ImageFormat) -> Option<Downscaled> {
    auto_resizing().then(|| downscale_to(bytes, format, AUTO_RESIZE_MAX_PIXELS))?
}

/// 与 [`downscale_for_model`] 相同，但针对**磁盘上 `path` 那张图**，并经过磁盘缓存：
/// 之前回合留下的载荷直接读回，本回合生成的则写下来给后面用。
///
/// `bytes` 是文件内容，调用方手里本来就有（`read` 工具为了说明行读过，请求构造器为了
/// 回退到原件也读过）。缓存只影响代价，不影响**发什么**；返回 `None` 的条件与不带
/// 缓存的版本完全一样。
#[must_use]
pub fn downscale_for_model_at(
    path: &Path,
    bytes: &[u8],
    format: ImageFormat,
) -> Option<Downscaled> {
    if !auto_resizing() {
        return None;
    }
    match cached_downscale(path, format) {
        Some(hit) => Some(hit),
        None => {
            let fresh = downscale_to(bytes, format, AUTO_RESIZE_MAX_PIXELS)?;
            if let Some(file) = sidecar(path, format, AUTO_RESIZE_MAX_PIXELS) {
                remember(&file, &fresh.bytes);
            }
            Some(fresh)
        }
    }
}

/// 本会话缓存里**此刻**已经建好的这张图的载荷，条件是大小时刻对得上且设置开着。
/// 不解码任何像素：读 sidecar，只从文件头取尺寸。`None` 表示“还没建，去建一份”，
/// 不是错误。
#[must_use]
pub fn cached_downscale(path: &Path, format: ImageFormat) -> Option<Downscaled> {
    if !auto_resizing() {
        return None;
    }
    let file = sidecar(path, format, AUTO_RESIZE_MAX_PIXELS)?;
    let bytes = std::fs::read(file).ok()?;
    let format = payload_format(format);
    let size = pixel_size(&bytes, format)?;
    Some(Downscaled {
        format,
        size,
        bytes,
    })
}

/// 把最大边长明确传进来的 [`downscale_for_model`]——可测的那一半，不碰策略和缓存。
#[must_use]
pub fn downscale_to(bytes: &[u8], format: ImageFormat, max: u32) -> Option<Downscaled> {
    if bytes.len() > MAX_DECODE_BYTES {
        return None;
    }
    // 先只读文件头拿尺寸，再决定要不要解码。读头只需几百字节，正是它避免“为了
    // 发现一张图大得离谱，先把它整张塞进内存”。
    let px = pixel_size(bytes, format)?;
    let (width, height) = resize_target(px, max)?;
    let resized = shrink(bytes, format, px, (width, height))?;
    let size = (resized.width(), resized.height());
    let (encoded, format) = encode(&resized, format)?;
    // 编码结果不比原来小就当作没缩：多传字节换少传字节，方向反了。
    if encoded.len() >= bytes.len() {
        return None;
    }
    Some(Downscaled {
        bytes: encoded,
        format,
        size,
    })
}

/// 从图片头里读出 `(宽, 高)`；读不出来给 `None`。
fn pixel_size(bytes: &[u8], format: ImageFormat) -> Option<(u32, u32)> {
    image::ImageReader::with_format(Cursor::new(bytes), format)
        .into_dimensions()
        .ok()
}

/// 把 `bytes` 解码并缩到 `target` 尺寸。
///
/// PNG 优先走流式适配解码器：它同时只持有一行源像素和目标图，而非整张源图。其余
/// 格式（以及流式解码器接不了的 PNG）整张解码后 `thumbnail`。`thumbnail` 是盒式
/// 滤波，截图里的细笔画还能保住（最近邻会丢掉），而且不像 `resize` 那样需要一份
/// `f32` 的源图副本。
fn shrink(
    bytes: &[u8],
    format: ImageFormat,
    px: (u32, u32),
    target: (u32, u32),
) -> Option<DynamicImage> {
    if format == ImageFormat::Png {
        match decode_png_fitted(Cursor::new(bytes), |_| target) {
            Ok(streamed) => return Some(streamed),
            // 隔行、16 位截断以外的怪图，以及流式解码器接不了的形状，
            // 都落到下面整张解码的那条路。
            Err(_) => {}
        }
    }
    if whole_decode_fits(px) {
        let whole = image::load_from_memory_with_format(bytes, format).ok()?;
        return Some(whole.thumbnail_exact(target.0, target.1));
    }
    None
}

/// 这张图在磁盘上已建好的载荷**文件**，连同它被重编码成的格式（前提是文件仍是
/// 当前状态、设置开着）。请求层可以直接流这个文件，既不开原图也不解码。
/// `None` 表示“没有缓存的载荷”，不是错误。
#[must_use]
pub fn cached_payload_file(path: &Path, format: ImageFormat) -> Option<(PathBuf, ImageFormat)> {
    if !auto_resizing() {
        return None;
    }
    let file = sidecar(path, format, AUTO_RESIZE_MAX_PIXELS)?;
    if !file.is_file() {
        return None;
    }
    Some((file, payload_format(format)))
}

/// 缩图载荷上传时使用的 MIME，也就是重编码器可能产出的两种格式。
#[must_use]
pub fn payload_mime(format: ImageFormat) -> &'static str {
    if format == ImageFormat::Jpeg {
        "image/jpeg"
    } else {
        "image/png"
    }
}

/// 源格式 `format` 在重编码后会变成什么。JPEG 保持 JPEG（照片存成 PNG 会更大）；
/// 其余格式——PNG、GIF、WebP——一律转成 PNG，因为那是本构建有编码器的另一种格式。
fn payload_format(source: ImageFormat) -> ImageFormat {
    match source {
        ImageFormat::Jpeg => ImageFormat::Jpeg,
        _ => ImageFormat::Png,
    }
}

/// 按 [`payload_format`] 的决定重编码 `image`。
fn encode(image: &DynamicImage, source: ImageFormat) -> Option<(Vec<u8>, ImageFormat)> {
    let format = payload_format(source);
    let mut out = Cursor::new(Vec::new());
    match format {
        ImageFormat::Jpeg => {
            // JPEG 没有 alpha 通道，直接把 RGBA 交给编码器会报错。
            let encoder =
                image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, JPEG_QUALITY);
            image.to_rgb8().write_with_encoder(encoder).ok()?;
        }
        _ => image.write_to(&mut out, ImageFormat::Png).ok()?,
    }
    Some((out.into_inner(), format))
}

// ===== 磁盘缓存 =====

/// 文件的大小与修改时间（自纪元起的纳秒）。本模块每个图片缓存都用这两样做键：这里的
/// 载荷 sidecar、线上附件（[`super::attachment`]）、编码后的图（[`super::store`]）
/// 都一样。文件一变就是新状态，陈旧副本不会被拿出去；而取它只是一次 `stat`，从不
/// 读那几兆字节。
pub(super) type FileState = (u64, u128);

/// `path` 当前的状态；文件不存在或读不到元数据时给 `None`。
pub(super) fn file_state(path: &Path) -> Option<FileState> {
    let meta = std::fs::metadata(path).ok()?;
    let nanos = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_nanos();
    Some((meta.len(), nanos))
}

/// 本会话放缩图载荷的目录。进程内只有这一个格子，边界层启动时写入一次
/// （`{session_root}/images`，目录也由它创建）。`None` 是默认值（所有单元测试都是
/// 这样），意思是每回合现场生成，和缓存出现之前一样。
fn cache_dir() -> &'static Mutex<Option<PathBuf>> {
    static DIR: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();
    DIR.get_or_init(|| Mutex::new(None))
}

/// 设置本会话载荷缓存的位置——边界层唯一的一次写入。
pub fn set_payload_cache_dir(dir: Option<PathBuf>) {
    if let Ok(mut guard) = cache_dir().lock() {
        *guard = dir;
    }
}

/// 读出当前配置的缓存目录。
fn payload_cache_dir() -> Option<PathBuf> {
    cache_dir().lock().ok()?.clone()
}

/// `path` 在给定文件状态和上限下的 sidecar 文件名。把四项内容一起喂给 SHA-256，
/// 取摘要前 16 字节转成 32 位十六进制。因此文件大小、mtime 或上限一变就是另一个
/// 条目，旧载荷不会被端出去。纯函数，已单独测试。
#[must_use]
pub fn payload_cache_key(path: &Path, len: u64, mtime_nanos: u128, max: u32) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    let len_bytes = len.to_le_bytes();
    let mtime_bytes = mtime_nanos.to_le_bytes();
    let max_bytes = max.to_le_bytes();
    for chunk in [
        path.as_os_str().as_encoded_bytes(),
        &len_bytes[..],
        &mtime_bytes[..],
        &max_bytes[..],
    ] {
        hasher.update(chunk);
    }
    let digest = hasher.finalize();
    let mut key = String::with_capacity(32);
    for byte in digest.iter().take(16) {
        use std::fmt::Write as _;
        let _ = write!(key, "{byte:02x}");
    }
    key
}

/// `path` 对应的载荷文件路径；没有缓存目录或文件状态取不到时给 `None`。
fn sidecar(path: &Path, format: ImageFormat, max: u32) -> Option<PathBuf> {
    let dir = payload_cache_dir()?;
    let (len, mtime) = file_state(path)?;
    let ext = match payload_format(format) {
        ImageFormat::Jpeg => "jpg",
        _ => "png",
    };
    let name = format!("{}.{ext}", payload_cache_key(path, len, mtime, max));
    Some(dir.join(name))
}

/// 为了让 `incoming` 字节加上已有内容不超过 `cap`，应该删掉哪些缓存载荷（最旧的
/// 优先）。`cap` 为 `0` 表示不设上限。
///
/// 如果 `incoming` 本身比整个上限还大，就把已有条目全清掉然后停止——那份新副本照样
/// 会写入。上限约束的是**保留什么**；拒绝缓存一张大图，等于它在上下文里待多久就要
/// 重新解码多少次，而那正是缓存要消除的开销。这是纯函数：边界层去 stat 目录并按
/// 返回的清单删文件。
#[must_use]
pub fn cache_eviction(
    entries: &[(PathBuf, u64, SystemTime)],
    incoming: u64,
    cap: u64,
) -> Vec<PathBuf> {
    let Some(limit) = (cap > 0).then_some(cap) else {
        return Vec::new();
    };
    let mut by_age: Vec<&(PathBuf, u64, SystemTime)> = entries.iter().collect();
    by_age.sort_by_key(|(_, _, modified)| *modified);

    let mut total = incoming;
    for (_, bytes, _) in entries {
        total = total.saturating_add(*bytes);
    }

    let mut victims = Vec::new();
    let mut next = 0;
    while total > limit && next < by_age.len() {
        let (path, bytes, _) = by_age[next];
        total = total.saturating_sub(*bytes);
        victims.push(path.clone());
        next += 1;
    }
    victims
}

/// 按 [`PAYLOAD_CACHE_MAX_BYTES`] 的额度，从 `dir` 里删掉最旧的 sidecar，好给
/// `bytes` 腾出空间（判断交给 [`cache_eviction`]）。尽力而为，只做 `stat`。
fn evict_for(dir: &Path, bytes: u64) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    fn aged(entry: std::fs::DirEntry) -> Option<(PathBuf, u64, SystemTime)> {
        let meta = entry.metadata().ok()?;
        if meta.is_file() {
            let when = meta.modified().ok()?;
            Some((entry.path(), meta.len(), when))
        } else {
            None
        }
    }
    let listed: Vec<_> = entries.filter_map(Result::ok).filter_map(aged).collect();
    for stale in cache_eviction(&listed, bytes, PAYLOAD_CACHE_MAX_BYTES) {
        let _ = std::fs::remove_file(stale);
    }
}

/// 把 `bytes` 写到 `sidecar`。先写临时文件再 rename，这样另一个线程上的回合读缓存
/// 时不会看到写了一半的载荷。失败也无妨：下一回合重建一次而已。
fn remember(sidecar: &Path, bytes: &[u8]) {
    let Some(dir) = sidecar.parent() else {
        return;
    };
    evict_for(dir, bytes.len() as u64);
    let mut builder = tempfile::Builder::new();
    builder.prefix(".payload-");
    let Ok(tmp) = builder.tempfile_in(dir) else {
        return;
    };
    if std::fs::write(tmp.path(), bytes).is_err() {
        return;
    }
    let _ = tmp.persist(sidecar);
}
