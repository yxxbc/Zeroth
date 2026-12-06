//! 每个会话只编码一次附件，然后大家共用。
//!
//! 粘贴的图片，或 `read` 工具看过的图片，在之后每个请求里都以 base64 `data:` URL
//! 的形式出现，因为每一轮都会把整段对话重新发出去
//! （`docs/architecture/context.md`）。构造这个 URL 曾是一轮里最占内存的操作：
//! 一张 6 MB 的截图，先整文件读入，再编码成 8 MB 字符串，然后复制进请求的 JSON
//! 树，最后 body 在扩容时再翻倍——每轮、每个 agentic 子轮、在全新线程上都要来一遍。
//! glibc 的动态 `mmap` 阈值会把这种大小的块放进线程 arena 的堆，而 arena 堆从不
//! 收缩，于是只要某一轮落到新 arena，常驻内存就涨一张图的重量，之后再也不降
//! （`docs/architecture/memory.md`，*Every turn re-sent the picture*）。
//!
//! 所以附件只编码**一次**：从文件（或载荷缓存里缩好的 sidecar）流式写进会话保留的
//! 那一个字符串，之后每个请求都按引用共享它。[`AttachmentUrl`] 是句柄：回合复制消息
//! 时复制句柄，body writer 就地序列化。缓存以路径为键，并用 [`AttachmentStamp`]
//! 校验——文件大小、mtime 和 **Auto-resize images** 开关，凡影响线上内容的都算在内。
//! 文件被改写或开关翻转就是重建，绝不会发出旧图。缓存按字节数封顶
//! （[`ATTACHMENT_CACHE_MAX_BYTES`]，先丢最久未发送的），并在每轮开始时收缩到对话
//! 仍携带的图片（[`retain_attachments`]），于是 `/clear`、回溯或 `/compact` 丢掉
//! 一张图时，它的几兆内存也会释放。
//!
//! 缓存与 stamp 都是纯逻辑，有单元测试覆盖（`images::tests`）；填充未命中的编码器
//! 才是接触文件的边界代码。

use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
pub use zeroth_model::types::AttachmentUrl;

use image::ImageFormat;

use super::AUTO_RESIZE_MAX_PIXELS;
use super::payload::{cached_payload_file, downscale_for_model_at, payload_mime};
use super::registry::auto_resizing;
use super::resize_target;

/// 一个会话在丢弃最久未发送的附件之前，最多常驻多少字节的编码内容。这是默认上限，
/// 启动时可由 `ZEROTH_IMAGE_MEMORY_MAX_BYTES` 覆盖。一条记录是图片的 base64——约为
/// 载荷的四分之三倍——所以 2000 像素截图通常几兆；已经符合模型上限的粘贴图则约为
/// 文件重量加三分之一。超过上限的图会在下一次发送它的回合重新编码：只多一次临时
/// 开销，不会发错图。
pub const ATTACHMENT_CACHE_MAX_BYTES: usize = super::IMAGE_MEMORY_DEFAULT_BYTES;

/// 决定一个附件编码内容的全部条件，用来区分仍然有效的条目和陈旧条目：文件大小、
/// 修改时间，以及构建时 **Auto-resize images** 是否开着（开关改变的是上传内容，
/// 不是文件本身）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AttachmentStamp {
    auto_resize: bool,
    mtime_nanos: u128,
    len: u64,
}

impl AttachmentStamp {
    /// 由三个组成部分构造 stamp。
    #[must_use]
    pub const fn new(len: u64, mtime_nanos: u128, auto_resize: bool) -> Self {
        Self {
            mtime_nanos,
            len,
            auto_resize,
        }
    }

    /// `path` 此刻在现行设置下的 stamp；文件描述不出来（不存在、读不了）时给
    /// `None`。
    fn of(path: &Path) -> Option<Self> {
        let state = super::payload::file_state(path)?;
        Some(Self::new(state.0, state.1, auto_resizing()))
    }
}

struct Cached {
    url: AttachmentUrl,
    stamp: AttachmentStamp,
}

/// 一个会话持有的已编码附件，最近使用的在尾部；超限时从头部丢弃。
pub struct AttachmentCache {
    cap: usize,
    /// 按使用先后排列。条目只有寥寥几个，用 `Vec` 顺序查找比真正的 LRU 表更划算。
    slots: Vec<(PathBuf, Cached)>,
    bytes: usize,
}

impl AttachmentCache {
    /// 空缓存，最多保留 `cap` 字节的编码。
    #[must_use]
    pub fn with_cap(cap: usize) -> Self {
        Self {
            cap,
            slots: Vec::new(),
            bytes: 0,
        }
    }

    /// 若 `path` 的编码是在同样文件状态、同样设置下建的，就取回它；命中后该条目
    /// 变成最新的。
    pub fn get(&mut self, path: impl AsRef<Path>, stamp: AttachmentStamp) -> Option<AttachmentUrl> {
        let path = path.as_ref();
        let at = self.slots.iter().position(|(key, _)| key == path)?;
        if self.slots[at].1.stamp != stamp {
            return None;
        }
        let slot = self.slots.remove(at);
        let url = slot.1.url.clone();
        self.slots.push(slot);
        Some(url)
    }

    /// 把 `url` 记为 `path` 在 `stamp` 状态下的编码；同一路径的旧条目会被替换。
    /// 然后从最久未用的开始丢，直到回到上限以内——但绝不丢刚插入的这条，因为下一
    /// 个请求就要发它。
    pub fn insert(&mut self, path: PathBuf, stamp: AttachmentStamp, url: AttachmentUrl) {
        self.drop_path(&path);
        self.bytes = self.bytes.saturating_add(url.resident_bytes());
        self.slots.push((path, Cached { url, stamp }));
        while self.bytes > self.cap && self.slots.len() > 1 {
            self.drop_oldest();
        }
    }

    /// 只保留 `keep` 返回真值的条目。
    pub fn retain(&mut self, keep: impl Fn(&Path) -> bool) {
        let mut dropped = 0usize;
        self.slots.retain(|(path, entry)| {
            if keep(path) {
                true
            } else {
                dropped += entry.url.resident_bytes();
                false
            }
        });
        self.bytes = self.bytes.saturating_sub(dropped);
    }

    /// 清空全部条目。
    pub fn clear(&mut self) {
        self.slots.clear();
        self.bytes = 0;
    }

    /// 当前持有的编码总字节数。
    #[must_use]
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    fn drop_path(&mut self, path: &Path) {
        if let Some(at) = self.slots.iter().position(|(key, _)| key == path) {
            let (_, entry) = self.slots.remove(at);
            self.bytes = self.bytes.saturating_sub(entry.url.resident_bytes());
        }
    }

    fn drop_oldest(&mut self) {
        let (_, entry) = self.slots.remove(0);
        self.bytes = self.bytes.saturating_sub(entry.url.resident_bytes());
    }
}

fn cache() -> &'static Mutex<AttachmentCache> {
    static CACHE: OnceLock<Mutex<AttachmentCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(AttachmentCache::with_cap(super::image_budget_now())))
}

fn with_cache<T>(body: impl FnOnce(&mut AttachmentCache) -> T) -> Option<T> {
    let mut locked = cache().lock().ok()?;
    Some(body(&mut locked))
}

/// 请求为 `path` 那张图携带的 `data:` URL：会话共用的编码，第一次发送它的回合构建，
/// 之后每回合按引用返回。文件读不出来时给 `None`，请求构造器会把它写成
/// `[image unavailable]`。
///
/// 未命中时在锁外构建（编码才是慢的部分；两个回合同时撞上同一张图，各自都建一次也
/// 无妨），然后在文件当前 stamp 下存入。
#[must_use]
pub fn attachment_data_url(path: &Path) -> Option<AttachmentUrl> {
    let Some(stamp) = AttachmentStamp::of(path) else {
        return None;
    };
    let hit = with_cache(|cache| cache.get(path, stamp)).flatten();
    if hit.is_some() {
        return hit;
    }
    let url = encode_attachment(path)?;
    let key = path.to_path_buf();
    with_cache(|cache| cache.insert(key, stamp, url.clone()));
    // 编码时用过跟图一样宽的缓冲；现在就把页还给系统，而不是等进程退出
    // （`docs/architecture/memory.md`）。每个新附件一次，绝不每回合一次——命中
    // 缓存的路径已经在上面返回了。
    let _ = zeroth_heap::trim();
    Some(url)
}

/// 把 `payload`（已是线上应带、MIME 为 `mime` 的字节）记为 `path` 的编码——这是
/// `read` 工具的接缝：它手里已有字节，而之后每个回合都会重发这张图。返回 URL 供
/// 工具自己的附件使用。
#[must_use]
pub fn remember_attachment(path: &Path, payload: &[u8], mime: &str) -> AttachmentUrl {
    let url = encode_bytes(payload, mime);
    match AttachmentStamp::of(path) {
        Some(stamp) => {
            let key = path.to_path_buf();
            with_cache(|cache| cache.insert(key, stamp, url.clone()));
        }
        // 文件读不出状态就只交回 URL：这个请求照常能发，只是下回合重建。
        None => {}
    }
    url
}

/// 释放除 `paths` 之外的编码——`paths` 是对话仍携带的图片，每轮开始时从即将发送的
/// 上下文里取得。
pub fn retain_attachments(paths: &[&Path]) {
    with_cache(|cache| cache.retain(|path| paths.contains(&path)));
}

/// 释放所有编码（`/clear` 时）。
pub fn clear_attachments() {
    with_cache(AttachmentCache::clear);
}

/// 按扩展名给出附件的 MIME。粘贴路径只会写出被接受的格式
/// （`docs/input/image-paste.md`）；PNG 是转码目标，因此也是默认值。
#[must_use]
pub fn attachment_mime(path: &Path) -> &'static str {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    if ext.eq_ignore_ascii_case("jpg") || ext.eq_ignore_ascii_case("jpeg") {
        return "image/jpeg";
    }
    if ext.eq_ignore_ascii_case("gif") {
        return "image/gif";
    }
    if ext.eq_ignore_ascii_case("webp") {
        return "image/webp";
    }
    "image/png"
}

/// 从 MIME 得到解码格式——[`attachment_mime`] 的逆；本构建无法重编码的格式给
/// `None`。
fn attachment_format(mime: &str) -> Option<ImageFormat> {
    Some(match mime {
        "image/jpeg" => ImageFormat::Jpeg,
        "image/png" => ImageFormat::Png,
        "image/gif" => ImageFormat::Gif,
        "image/webp" => ImageFormat::WebP,
        _ => return None,
    })
}

/// 为 `path` 的图构造编码：**Auto-resize images** 要求缩小时用缩好的载荷
/// （`docs/ui/images.md`），否则直接用文件本身——两者都流式写入那唯一一份字符串，
/// 因此图片大小的分配只有被保留的编码这一份。原图只有为了缩小才整张读取，而且只读
/// 一次：之后缩好的副本作为 sidecar 留在磁盘上（[`super::payload`]）。
fn encode_attachment(path: &Path) -> Option<AttachmentUrl> {
    let mime = attachment_mime(path);
    if let Some(format) = attachment_format(mime)
        && auto_resizing()
    {
        if let Some((file, small_format)) = cached_payload_file(path, format) {
            return stream_file(&file, payload_mime(small_format));
        }
        if needs_shrink(path, AUTO_RESIZE_MAX_PIXELS) {
            let original = std::fs::read(path).ok()?;
            if let Some(small) = downscale_for_model_at(path, &original, format) {
                drop(original);
                if let Some((file, small_format)) = cached_payload_file(path, format) {
                    return stream_file(&file, payload_mime(small_format));
                }
                let bytes = &small.bytes;
                return Some(encode_bytes(bytes, payload_mime(small.format)));
            }
            // 缩小被拒——图解不开，或缩完并不更小——那就和所有其他过大的图一样，
            // 原样上传。
        }
    }
    stream_file(path, mime)
}

/// 只用文件头判断 `path` 的图是否某条边超过 `max`。头读不出来时回答 `false`：
/// 原样上传，这也正是缩小逻辑会得出的结论。
fn needs_shrink(path: &Path, max: u32) -> bool {
    let dimensions = image::ImageReader::open(path)
        .ok()
        .and_then(|reader| reader.with_guessed_format().ok())
        .and_then(|reader| reader.into_dimensions().ok());
    match dimensions {
        Some(px) => resize_target(px, max).is_some(),
        None => false,
    }
}

/// 为已经在手的字节生成 `data:` URL：先写前缀，再把 base64 追加到同一个字符串，
/// 只分配一次。
fn encode_bytes(payload: &[u8], mime: &str) -> AttachmentUrl {
    let head = prefix(mime);
    let mut url = String::with_capacity(head.len() + payload.len().div_ceil(3) * 4);
    url.push_str(&head);
    zeroth_model::types::base64_encode_into(payload, &mut url);
    AttachmentUrl::from(url)
}

/// 返回指向磁盘图片文件的轻量流式句柄：不在内存里整张读取、也不构造 `data:` URL。
/// `zeroth_providers::body` 发送请求时按 48 KiB 分块边读边编 base64。
fn stream_file(path: &Path, mime: &str) -> Option<AttachmentUrl> {
    let file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    Some(AttachmentUrl::from_file(mime, path.to_path_buf(), len))
}

fn prefix(mime: &str) -> String {
    let mut head = String::from("data:");
    head.push_str(mime);
    head.push_str(";base64,");
    head
}

/// 把 `reader` 的全部内容 base64 编码并追加到 `out`，`len_hint` 是预期字节数。
/// 缓冲区长度取三的倍数，因此除最后一块外每块都正好是完整的三字节组，结果与
/// `clipboard::base64_encode_into` 处理同一批字节完全一致。
pub fn base64_encode_reader(
    mut reader: impl Read,
    len_hint: usize,
    out: &mut String,
) -> io::Result<()> {
    const BLOCK: usize = 48 * 1024;
    let encoded_len = len_hint.div_ceil(3) * 4;
    out.reserve(encoded_len);
    let mut scratch = vec![0u8; BLOCK];
    loop {
        let filled = fill(&mut reader, &mut scratch)?;
        zeroth_model::types::base64_encode_into(&scratch[..filled], out);
        if filled != BLOCK {
            break;
        }
    }
    Ok(())
}

/// 尽量把缓冲填满，返回实际读到的字节数；`0` 只在流结束时出现。
fn fill(reader: &mut impl Read, buf: &mut [u8]) -> io::Result<usize> {
    let mut got = 0;
    while got < buf.len() {
        let n = reader.read(&mut buf[got..])?;
        if n == 0 {
            break;
        }
        got += n;
    }
    Ok(got)
}
