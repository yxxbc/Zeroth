//! 为**模型**而缩图——不是为屏幕。
//!
//! `/settings` 里的 **Auto-resize images** 管的是请求，不是终端：一张 1200 万像素的
//! 手机照片或一张 retina 截图，base64 之后是好几兆，provider 不是直接拒绝就是按整份
//! 计费，而模型看着 2000 像素宽的同一张图也读不出更多东西。所以两条上传像素的路径——
//! `read` 工具的图片分支、Ctrl+V 附件——都先把字节送进这里。
//!
//! 有两件事让它不再是过去那个内存尖峰（`docs/architecture/memory.md`）：
//!
//! - 缩小本身走 [`super::fitted`]：PNG 按**行流式**做面积平均，文件自己的像素数从
//!   不整体落到堆上；其余格式走 thumbnail，不做重采样器那一趟 `f32`，超过
//!   [`super::WHOLE_DECODE_MAX_PIXELS`] 直接整张拒绝。
//! - 结果**留在磁盘上**：每张图一个 sidecar，放在会话临时根下的
//!   [`set_payload_cache_dir`]，键取文件路径、大小、mtime 与上限——因为一个附件会
//!   随后续上下文在**之后每一个回合**重发，而从前每个回合都要重新解码、重新缩小一次
//!   原图。现在新回合直接读一个小文件（[`cached_downscale`]），对原图只做一次 `stat`。
//!
//! 边界代码（解码、重编码、写盘）；它坐在其上的键与“只缩不放”的尺寸计算是纯函数、
//! 单独测过。

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

use image::{DynamicImage, ImageFormat};

use super::fitted::{decode_png_fitted, whole_decode_fits};
use super::{AUTO_RESIZE_MAX_PIXELS, auto_resizing, resize_target};

/// 缩小的照片重编码成 JPEG 时的质量：参考实现用的 80，这个尺寸下与原件肉眼无差，
/// 体积只有同一张图 PNG 的一小部分。
const JPEG_QUALITY: u8 = 80;

/// 缩图最多解码这么多**源字节**——用于那些光看像素数并不足以界定工作量的形状（层数
/// 极深的 PNG、动画）。相对“一次图片 read 最多上传约 3.75 MB”已经很宽。
const MAX_DECODE_BYTES: usize = 64 * 1024 * 1024;

/// 一个会话在磁盘上最多留多少缩图载荷，超过就丢最旧的。缓存存在的理由是让重发的附件
/// 不必解码第二次（`docs/architecture/memory.md`），不是为了让一个长会话粘贴四十张
/// 截图之后永远留着它们的每一份缩小副本。`0` 表示不设上限。
pub const PAYLOAD_CACHE_MAX_BYTES: u64 = 64 * 1024 * 1024;

/// 一张重编码到足够小的图。
pub struct Downscaled {
    /// 重编码后的字节。
    pub bytes: Vec<u8>,
    /// 它们现在是什么格式——JPEG 还是 JPEG；其余都变成 PNG，这是本构建既能读又能
    /// 写的唯一无损格式。
    pub format: ImageFormat,
    /// 新的像素尺寸。
    pub size: (u32, u32),
}

/// `bytes` 缩到每条边最多 [`AUTO_RESIZE_MAX_PIXELS`]；不需要改时返回 `None`——本来
/// 就够小、设置关着、字节解不开，或者重编码之后并不比原文更小（照片重编码成 PNG 很
/// 容易更大，而“为了省字节反而上传更多”是笔做反了的交易）。
#[must_use]
pub fn downscale_for_model(bytes: &[u8], format: ImageFormat) -> Option<Downscaled> {
    if !auto_resizing() {
        return None;
    }
    downscale_to(bytes, format, AUTO_RESIZE_MAX_PIXELS)
}

/// [`downscale_for_model`] 针对**磁盘上 `path` 那张图**，走磁盘缓存：早先回合建好的
/// 载荷直接读回，这一回合建好的写下来给下一个。`bytes` 是文件内容，调用方本来就有
/// （`read` 工具为它的说明行读过，请求构造器为回退到原件也读过）。返回 `None` 的情形
/// 与不带缓存的版本相同；缓存从不改变**发什么**，只改变它的代价。
#[must_use]
pub fn downscale_for_model_at(
    path: &Path,
    bytes: &[u8],
    format: ImageFormat,
) -> Option<Downscaled> {
    if !auto_resizing() {
        return None;
    }
    if let Some(hit) = cached_downscale(path, format) {
        return Some(hit);
    }
    let small = downscale_to(bytes, format, AUTO_RESIZE_MAX_PIXELS)?;
    if let Some(sidecar) = sidecar(path, format, AUTO_RESIZE_MAX_PIXELS) {
        remember(&sidecar, &small.bytes);
    }
    Some(small)
}

/// 这张图**此刻**已经建好的载荷，如果本会话的缓存里有——大小与 mtime 都对得上，且设置
/// 开着。什么也不解码：读 sidecar，只问它的头要尺寸。返回 `None` 的意思是“去建一份”，
/// 从不是错误。
#[must_use]
pub fn cached_downscale(path: &Path, format: ImageFormat) -> Option<Downscaled> {
    if !auto_resizing() {
        return None;
    }
    let sidecar = sidecar(path, format, AUTO_RESIZE_MAX_PIXELS)?;
    let bytes = std::fs::read(&sidecar).ok()?;
    let format = payload_format(format);
    let size = image::ImageReader::with_format(Cursor::new(&bytes), format)
        .into_dimensions()
        .ok()?;
    Some(Downscaled {
        bytes,
        format,
        size,
    })
}

/// 把上限摆明了的 [`downscale_for_model`]——可测的那一半，不看策略也不看缓存。
#[must_use]
pub fn downscale_to(bytes: &[u8], format: ImageFormat, max: u32) -> Option<Downscaled> {
    if bytes.len() > MAX_DECODE_BYTES {
        return None;
    }
    // 先问文件头要尺寸再解码任何一个像素：那次读取只有几百字节，而正是它挡住“为了
    // 发现一张图荒谬而先把它整个装进内存”。
    let px = image::ImageReader::with_format(Cursor::new(bytes), format)
        .into_dimensions()
        .ok()?;
    let (width, height) = resize_target(px, max)?;
    let resized = shrink(bytes, format, px, (width, height))?;
    let size = (resized.width(), resized.height());
    let (encoded, format) = encode(&resized, format)?;
    // 重编码不更小就当没缩：多传字节去换少传字节，方向反了。
    (encoded.len() < bytes.len()).then_some(Downscaled {
        bytes: encoded,
        format,
        size,
    })
}

/// 把 `bytes` 解到 `target` 尺寸。
///
/// PNG 走流式适配解码器——它只持有目标图和一行，而不是整张图；其余格式（或者流式解码
/// 器不接的 PNG）整张解码后 thumbnail：一个盒式滤波，能保住截图里细的笔画（最近邻会
/// 丢掉它们），而且与 `resize` 不同，它不需要源图的一份 `f32` 工作副本。
fn shrink(
    bytes: &[u8],
    format: ImageFormat,
    px: (u32, u32),
    target: (u32, u32),
) -> Option<DynamicImage> {
    if format == ImageFormat::Png
        && let Ok(image) = decode_png_fitted(Cursor::new(bytes), |_| target)
    {
        return Some(image);
    }
    if !whole_decode_fits(px) {
        return None;
    }
    let image = image::load_from_memory_with_format(bytes, format).ok()?;
    Some(image.thumbnail_exact(target.0, target.1))
}

/// 这张图已经建好的载荷**文件**（文件看的是此刻的样子、设置开着），以及它被重编码成
/// 的格式——请求层于是可以直接流那几字节，既不开原图也不解码。`None` 是“没有缓存的
/// 载荷”，从不是错误。
#[must_use]
pub fn cached_payload_file(path: &Path, format: ImageFormat) -> Option<(PathBuf, ImageFormat)> {
    if !auto_resizing() {
        return None;
    }
    let sidecar = sidecar(path, format, AUTO_RESIZE_MAX_PIXELS)?;
    sidecar.is_file().then(|| (sidecar, payload_format(format)))
}

/// 缩图载荷发送时用的 MIME——重编码器写的那两种格式。
#[must_use]
pub fn payload_mime(format: ImageFormat) -> &'static str {
    match format {
        ImageFormat::Jpeg => "image/jpeg",
        _ => "image/png",
    }
}

/// 源格式 `format` 会被重编码成什么：JPEG 仍是 JPEG（照片存成 PNG 会长），其余——PNG、
/// GIF、WebP——变成 PNG，本构建有编码器的另一种格式。
fn payload_format(source: ImageFormat) -> ImageFormat {
    if source == ImageFormat::Jpeg {
        ImageFormat::Jpeg
    } else {
        ImageFormat::Png
    }
}

/// 按 [`payload_format`] 重编码 `image`。
fn encode(image: &DynamicImage, source: ImageFormat) -> Option<(Vec<u8>, ImageFormat)> {
    let format = payload_format(source);
    let mut out = Cursor::new(Vec::new());
    if format == ImageFormat::Jpeg {
        // JPEG 没有 alpha 通道，把 RGBA 交给编码器就是错误。
        image
            .to_rgb8()
            .write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(
                &mut out,
                JPEG_QUALITY,
            ))
            .ok()?;
    } else {
        image.write_to(&mut out, ImageFormat::Png).ok()?;
    }
    Some((out.into_inner(), format))
}

// ===== 磁盘缓存 =====

/// 一个文件的大小与修改时间（纪元以来的纳秒）——本模块里每个图片缓存都拿这两样做键：
/// 这里的载荷 sidecar、线上附件（[`super::attachment`]）、编码后的图（[`super::store`]）
/// 都一样。文件变了就是另一个状态，所以陈旧的副本绝不会被端出去，而读它只是一次
/// `stat`，从不是那几兆字节。
pub(super) type FileState = (u64, u128);

/// `path` 此刻的 [`FileState`]；描述不出来（没了、读不了）时 `None`。
pub(super) fn file_state(path: &Path) -> Option<FileState> {
    let meta = std::fs::metadata(path).ok()?;
    let mtime = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_nanos();
    Some((meta.len(), mtime))
}

/// 本会话把缩图载荷放在哪儿。进程内一个格子，边界层启动时写一次
/// （`{session_root}/images`，也是在那里建的）；`None`（默认，也是所有单元测试）表示
/// 每个回合现建载荷，与缓存出现之前一样。
fn cache_dir() -> &'static Mutex<Option<PathBuf>> {
    static DIR: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();
    DIR.get_or_init(|| Mutex::new(None))
}

/// 公布本会话的载荷缓存放哪儿——边界层的唯一一次写。
pub fn set_payload_cache_dir(dir: Option<PathBuf>) {
    if let Ok(mut guard) = cache_dir().lock() {
        *guard = dir;
    }
}

/// 现在设的缓存目录。
fn payload_cache_dir() -> Option<PathBuf> {
    cache_dir().lock().ok()?.clone()
}

/// `path` 在一个状态、一个上限下的 sidecar 文件名：四样东西一起做 SHA-256，取前 32 个
/// 十六进制位。所以文件变了（大小或 mtime）或者上限变了就是另一个条目，陈旧载荷绝不
/// 可能被端出去。纯函数，单独测过。
#[must_use]
pub fn payload_cache_key(path: &Path, len: u64, mtime_nanos: u128, max: u32) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(path.as_os_str().as_encoded_bytes());
    hasher.update(len.to_le_bytes());
    hasher.update(mtime_nanos.to_le_bytes());
    hasher.update(max.to_le_bytes());
    hasher
        .finalize()
        .iter()
        .take(16)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// `path` 的载荷放在哪儿——没有缓存目录、或者文件描述不出来时 `None`。
fn sidecar(path: &Path, format: ImageFormat, max: u32) -> Option<PathBuf> {
    let dir = payload_cache_dir()?;
    let (len, mtime) = file_state(path)?;
    let ext = if payload_format(format) == ImageFormat::Jpeg {
        "jpg"
    } else {
        "png"
    };
    Some(dir.join(format!(
        "{}.{ext}",
        payload_cache_key(path, len, mtime, max)
    )))
}

/// 该删哪些已缓存的载荷（最旧的先），好让 `incoming` 字节连同现有的东西装进 `cap`。
/// `cap` 为 `0` 表示不限。
///
/// 一个比整个上限还大的 `incoming` 会清空缓存然后停下——那份副本照样会写。上限约束的
/// 是**保留什么**；拒绝缓存一张大图，等于它在上下文里待多久就要重新解码多少次，那正是
/// 这个缓存要消除的代价。纯函数：边界层去 stat 目录、删这里点名的文件。
#[must_use]
pub fn cache_eviction(
    entries: &[(PathBuf, u64, SystemTime)],
    incoming: u64,
    cap: u64,
) -> Vec<PathBuf> {
    if cap == 0 {
        return Vec::new();
    }
    let mut oldest: Vec<&(PathBuf, u64, SystemTime)> = entries.iter().collect();
    oldest.sort_by_key(|(_, _, modified)| *modified);
    let mut total = entries
        .iter()
        .map(|(_, bytes, _)| *bytes)
        .sum::<u64>()
        .saturating_add(incoming);
    let mut doomed = Vec::new();
    for (path, bytes, _) in oldest {
        if total <= cap {
            break;
        }
        total = total.saturating_sub(*bytes);
        doomed.push(path.clone());
    }
    doomed
}

/// 删掉 `dir` 里最旧的 sidecar，按 [`PAYLOAD_CACHE_MAX_BYTES`] 给 `bytes` 腾地方
/// （[`cache_eviction`]）。尽力而为，只做 stat。
fn evict_for(dir: &Path, bytes: u64) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let listed: Vec<(PathBuf, u64, SystemTime)> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let meta = entry.metadata().ok()?;
            meta.is_file()
                .then_some((entry.path(), meta.len(), meta.modified().ok()?))
        })
        .collect();
    for stale in cache_eviction(&listed, bytes, PAYLOAD_CACHE_MAX_BYTES) {
        let _ = std::fs::remove_file(stale);
    }
}

/// 把 `bytes` 写到 `sidecar`——经临时文件再 rename，于是另一个线程上的回合读缓存时
/// 绝不会读到写了一半的载荷。尽力而为：写不进去只是下一回合重建一次。
fn remember(sidecar: &Path, bytes: &[u8]) {
    let Some(dir) = sidecar.parent() else {
        return;
    };
    evict_for(dir, bytes.len() as u64);
    let Ok(tmp) = tempfile::Builder::new()
        .prefix(".payload-")
        .tempfile_in(dir)
    else {
        return;
    };
    if std::fs::write(tmp.path(), bytes).is_ok() {
        let _ = tmp.persist(sidecar);
    }
}
