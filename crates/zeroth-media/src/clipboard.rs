//! 系统剪贴板：把用户粘贴的图片取进会话的粘贴目录，以及 `/copy` 往回写文本。
//!
//! 一次粘贴要问的是同一个问题的三种形状，按可靠程度排序问：
//!
//! 1. **owner 手上已经是编码好的图**——Linux 上的截图就是这样（`linux`）。直接流进
//!    目录，不解码、不重编码。
//! 2. **剪贴板上是一个图片文件**（在文件管理器里复制它）——已是可接受的格式就逐字节
//!    复制，否则转成 PNG。
//! 3. **剪贴板上是原始像素**——macOS 上截图给的就是这个——重新编码成 PNG。
//!
//! 三条都没结果时的回答必须能让人行动：文本粘贴、网页选区都不是图片，而真正的退路
//! 是把文件存到会话够得着的地方再让 Zeroth 读它的路径（[`NO_IMAGE_ON_CLIPBOARD`]）。
//!
//! 这里全是 I/O，除了几条纯规则（编号、淘汰顺序、PNG 块过滤、OSC 52 框架），它们单独
//! 测过。

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

pub use zeroth_model::types::{APP_NAME, BASE64_ALPHABET, base64_encode_into};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(test)]
mod tests;

/// 一次粘贴最多这么多字节。**上限**而不是建议：owners 能谎报大小，也可以无限地流，
/// 而一条后面跟着“读取”的路径会把这整张图解码进内存——正是这个上限要拦的开销。
pub const CLIPBOARD_IMAGE_MAX_BYTES: u64 = 256 * 1024 * 1024;

/// 流式复制时一次搬运的块大小。
const STREAM_BUF_BYTES: usize = 64 * 1024;

/// 暂存文件的名字前缀：开头的点让半成品在目录列表里不显眼，也不会被
/// [`next_image_number`] 数进去。
const STAGING_PREFIX: &str = ".zeroth-paste-";

/// 编号冲突时最多再试几次——两个粘贴工人抢同一个编号时，输的那个往上走一格。
const NUMBER_RETRIES: u32 = 64;

/// 一次粘贴的图片存在 `{config_home}/image-cache/{session}` 里——放在配置目录而不是临时
/// 目录，于是今天粘的图明天还在，模型能 `read`、`/resume` 能画
/// （`docs/input/image-paste.md`）。纯计算：目录本身在第一次粘贴时创建
/// （[`read_clipboard_image`]），从不粘贴的会话也就从不建它。
#[must_use]
pub fn paste_store_dir(config_home: &Path, session: &str) -> PathBuf {
    config_home.join("image-cache").join(session)
}

/// 一个装着 `names` 的目录里，下一次粘贴该用的编号：最大的数字名加一（`1.png`、`2.jpg`
/// → `3`），空目录是 `1`。
///
/// 只有**主干全是数字**的名字算数——被删掉的粘贴留下一段空号而不是被复用，而目录里的其他
/// 文件（正在写的暂存副本、随手放的笔记）也撮不动这个计数。纯函数。
#[must_use]
pub fn next_image_number<'a>(names: impl IntoIterator<Item = &'a str>) -> u32 {
    names
        .into_iter()
        .filter_map(|name| {
            let stem = name.split_once('.').map_or(name, |(stem, _)| stem);
            stem.parse::<u32>().ok()
        })
        .max()
        .map_or(1, |highest| highest.saturating_add(1))
}

/// `{config_home}/image-cache` 下面留多少字节的粘贴图，超过就清掉最旧那些会话的目录。
///
/// 这是**体积**上限而不是时限：rollout 会无限期保留，于是只要用户还留着那段对话它就该能
/// 续上，而按天数删图会弄坏一段明明还好的会话。所以直到存储真的变大才动手，且只动最旧的。
/// `ZEROTH_IMAGE_CACHE_MAX_BYTES` 可以覆盖它，`0` 表示不限。
pub const IMAGE_CACHE_MAX_BYTES: u64 = 512 * 1024 * 1024;

/// 图片缓存下的哪些会话目录该被删，好让存储装进 `cap` 字节——按该走它们的顺序，且绝不
/// 包含 `keep`（当前会话自己的那个）。
///
/// **空目录先走，无条件**：那是一次建完目录却失败了的粘贴留下的，删了不损失任何东西。
/// 除此之外按**最旧**的走，一次一个，直到总量装得下——于是边大的存储由最久没人碰的会话
/// 来付账，而来装得下的存储一分不付。`cap` 为 `0` 表示不限。
///
/// 纯函数：边界层列目录、算每个目录的大小、删这里点名的那些。
#[must_use]
pub fn evictable_paste_dirs(
    entries: &[(PathBuf, u64, std::time::SystemTime)],
    cap: u64,
    keep: &Path,
) -> Vec<PathBuf> {
    let mut candidates: Vec<&(PathBuf, u64, std::time::SystemTime)> =
        entries.iter().filter(|(dir, ..)| dir != keep).collect();
    // 最旧的在前——这就是清扫的顺序，下面先从队头挑空的。
    candidates.sort_by_key(|(_, _, modified)| *modified);
    let mut doomed: Vec<PathBuf> = candidates
        .iter()
        .filter(|(_, bytes, _)| *bytes == 0)
        .map(|(dir, ..)| dir.clone())
        .collect();
    if cap == 0 {
        return doomed;
    }
    let mut total: u64 = entries.iter().map(|(_, bytes, _)| *bytes).sum();
    for (dir, bytes, _) in candidates {
        if total <= cap {
            break;
        }
        if *bytes == 0 {
            // 已经排进去了，而且它腾不出任何空间。
            continue;
        }
        total = total.saturating_sub(*bytes);
        doomed.push(dir.clone());
    }
    doomed
}

/// 一次流式粘贴为什么没有产出文件。
#[derive(Debug)]
pub(crate) enum StreamError {
    /// 流的长度过了 [`CLIPBOARD_IMAGE_MAX_BYTES`]。**终止性**的：这次粘贴直接拒绝，而不是
    /// 交给一条会去**解码**这张图的路——那正是这个上限要挡在外面的东西。
    TooLarge(String),
    /// 其余——连不上服务器、owner 卡住、文件头读不出来。调用方可以接着试下一条路。
    Failed(String),
}

impl StreamError {
    /// 给用户看的那句话。
    fn into_message(self) -> String {
        match self {
            Self::TooLarge(message) | Self::Failed(message) => message,
        }
    }
}

/// 一个过不了 `max` 字节的写入器——一旦某次写会越界就立刻报 `InvalidData`——于是跑飞了
/// 或者撒谎的剪贴板 owner 会被掐断，而不是把磁盘写满。
///
/// 只包着内层写入器，所以拿一千字节的上限就能单测它。
pub(crate) struct CappedWriter<W: Write> {
    inner: W,
    written: u64,
    max: u64,
    exceeded: bool,
}

impl<W: Write> CappedWriter<W> {
    pub(crate) fn new(inner: W, max: u64) -> Self {
        Self {
            inner,
            written: 0,
            max,
            exceeded: false,
        }
    }

    /// 有没有一次写入是因为越界被拒的。
    pub(crate) fn exceeded(&self) -> bool {
        self.exceeded
    }

    /// 取回内层写入器——测试用它看字节是否原样通过。
    #[cfg(test)]
    pub(crate) fn into_inner(self) -> W {
        self.inner
    }
}

impl<W: Write> Write for CappedWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let room = self.max.saturating_sub(self.written);
        if buf.len() as u64 > room {
            // `InvalidData` 而不是自定义错误类型：调用方只用 `exceeded()` 判，而这两种都
            // 会被 `store_image` 翻成同一条消息。
            self.exceeded = true;
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("the image exceeds {} bytes", self.max),
            ));
        }
        let written = self.inner.write(buf)?;
        self.written += written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

// ===== 一条粘贴 =====

/// 从系统剪贴板读一张图，存进粘贴目录 `dir`（[`paste_store_dir`]，第一次用时创建）作为目录
/// 的下一个编号 `{N}.{ext}`，返回那个路径——留在磁盘上，好让后端按路径读、让模型知道路径。
///
/// **阻塞**：循环在工作线程上跑它，绝不在原地。
///
/// 任何失败都返回一句给人看的短话（循环把它提交成红色的 `Failed to paste image: {msg}`），
/// 且目录里不留任何东西。Linux 上**名字里根本没有显示服务器**的会话第一个就被拦下
/// （[`linux::require_display`]）：那是每个容器与 SSH 登录，从前它们拿到的是 arboard 的
/// X11 探测撞上的任何东西。macOS 上对应的闸门是窗口服务器
/// （[`macos::require_gui_session`]），理由一样：先问，拒绝的理由才能说清是什么坏了。
pub fn read_clipboard_image(dir: &Path) -> Result<PathBuf, String> {
    #[cfg(target_os = "linux")]
    linux::require_display(
        std::env::var_os("DISPLAY").as_deref(),
        std::env::var_os("WAYLAND_DISPLAY").as_deref(),
    )?;
    #[cfg(target_os = "macos")]
    macos::require_gui_session()?;

    // Linux 先走，而且赶在 arboard 被构造出来之前（每次构造都是一条 X11 连接加一个服务
    // 线程，最后还要拆）：owner 手上的截图本来就已经是 `image/png`——正是 arboard 会去要的
    // 那个目标——那就把字节当字节，流进目录，而不是让它们先解码成 RGBA 再编码回去。
    #[cfg(target_os = "linux")]
    match linux::stream_image_into(dir) {
        Ok(Some(path)) => return Ok(path),
        // 超上限是唯一一种不往下走的拒绝。
        Err(StreamError::TooLarge(reason)) => return Err(reason),
        Ok(None) | Err(StreamError::Failed(_)) => {}
    }

    let mut clipboard = arboard::Clipboard::new().map_err(clipboard_unavailable)?;

    // 剪贴板上是一个**图片文件**（在文件管理器里复制的）——能不解码就不解码。
    if let Ok(files) = clipboard.get().file_list()
        && let Some(result) = image_from_files(dir, &files)
    {
        return result;
    }

    // 原始像素——重建成图，编码成 PNG。
    match clipboard_raw_image(&mut clipboard) {
        Some(image) => encode_png_into(dir, &image),
        // macOS：arboard 拒绝读粘贴板默认的那种图形状（每通道 16 位的浮点 TIFF，⌃⇧⌘4
        // 截图落的正是它），所以在告诉用户“没有图”之前，先让 AppKit 把同一张图按 PNG 交
        // 出来。`Ok(None)` 才是粘贴板上真的没有。
        #[cfg(target_os = "macos")]
        None => match macos::coerce_into(dir) {
            Ok(Some(path)) => Ok(path),
            Ok(None) => Err(NO_IMAGE_ON_CLIPBOARD.to_string()),
            Err(StreamError::TooLarge(reason) | StreamError::Failed(reason)) => Err(reason),
        },
        #[cfg(not(target_os = "macos"))]
        None => Err(NO_IMAGE_ON_CLIPBOARD.to_string()),
    }
}

/// 剪贴板上确实没有图时的回答——一次文本或文件复制、一个空剪贴板。它点名**试过**什么，
/// 答案才能照着做：两种看着像图片其实不是的东西（一个文件、网页的 `public.html`）被指
/// 出来，而退路与 Linux 上没有显示的会话是同一条——把图存到磁盘上，让 Zeroth 读它的路径。
pub const NO_IMAGE_ON_CLIPBOARD: &str = "no image on the clipboard — copy a picture itself \
     (not a file, and not a web page's selection), or save it and ask Zeroth to read its \
     path";

/// 打开剪贴板失败时的消息：后端的原始原因整段保留，Linux 上再补上绕行办法。
fn clipboard_unavailable(error: impl std::fmt::Display) -> String {
    let reason = format!("clipboard unavailable: {error}");
    #[cfg(target_os = "linux")]
    let reason = reason + linux::UNREACHABLE_HINT;
    reason
}

// ===== 存进目录 =====

/// 把一份**已经编码好**的图片字节流进粘贴目录 `dir`，编号取下一个、扩展名用 `ext`，逐字节
/// 原样：不解码、不重编码，内存里任何时刻都不超过一块缓冲。
///
/// 写完要能按文件头解析出图画（`image::image_dimensions` 只读头），于是撒谎的来源在暂存
/// 文件被删掉之后被拒绝；超过 [`CLIPBOARD_IMAGE_MAX_BYTES`] 的流也一样。公开是为了内存门
/// 的测试——它没有剪贴板可以流。
///
/// # Errors
/// 流不完整、越界、或者写不进去时，返回给人看的那句话。
pub fn stream_encoded_image_into(
    dir: &Path,
    reader: &mut impl Read,
    ext: &str,
) -> Result<PathBuf, String> {
    stream_encoded_image_into_capped(dir, reader, ext, CLIPBOARD_IMAGE_MAX_BYTES)
}

/// [`stream_encoded_image_into`] 把上限写成参数——可测的那一半，于是“被拒的流什么也不留下”
/// 不必写四分之一 GB 去证明。
fn stream_encoded_image_into_capped(
    dir: &Path,
    reader: &mut impl Read,
    ext: &str,
    max: u64,
) -> Result<PathBuf, String> {
    match store_image(dir, ext, max, |out| {
        io::copy(reader, out)
            .map(Some)
            .map_err(|e| format!("could not stream the image: {e}"))
    }) {
        Ok(Some(path)) => Ok(path),
        Ok(None) => Err("the clipboard image was empty".to_string()),
        Err(error) => Err(error.into_message()),
    }
}

/// 把一段字节存成粘贴目录里的下一张图——所有写入路径（流式、逐字节复制、重编码、元数据
/// 剥离）共用的那一趟：
///
/// 1. 在 `dir` **里面**建一个隐藏暂存文件（[`staging_file`]），于是最后那步 rename 是同
///    一文件系统；
/// 2. 让 `fill` 往一个限了 `max` 字节的缓冲写入器里写；`Ok(None)` 表示“没有图可存”，直接
///    放弃；
/// 3. 冲刷、按文件头校验它真的是张图；
/// 4. 占住下一个编号并把暂存文件挪过去（[`keep_numbered`]）。
///
/// 每一条提前返回都会 drop 掉暂存文件，而它自己会删除——拒绝的清理就只有这一处。
pub(crate) fn store_image(
    dir: &Path,
    ext: &str,
    max: u64,
    fill: impl FnOnce(&mut dyn Write) -> Result<Option<u64>, String>,
) -> Result<Option<PathBuf>, StreamError> {
    let tmp = staging_file(dir, ext).map_err(StreamError::Failed)?;
    {
        let mut out = CappedWriter::new(
            io::BufWriter::with_capacity(STREAM_BUF_BYTES, tmp.as_file()),
            max,
        );
        match fill(&mut out) {
            Ok(Some(_)) => {}
            Ok(None) => return Ok(None),
            Err(reason) if out.exceeded() => return Err(StreamError::TooLarge(reason)),
            Err(reason) => return Err(StreamError::Failed(reason)),
        }
        out.flush()
            .map_err(|e| StreamError::Failed(format!("could not write the image: {e}")))?;
    }
    image::image_dimensions(tmp.path())
        .map_err(|e| StreamError::Failed(format!("the clipboard image did not parse: {e}")))?;
    keep_numbered(tmp, dir, ext)
        .map(Some)
        .map_err(StreamError::Failed)
}

/// 一张图在路上的暂存文件：藏在 `dir` **里面**（需要时连带把目录建出来），于是挪到它的
/// 编号上是同一文件系统内的一次 rename。没被收下就自己删掉，也就是每次拒绝的清理。
fn staging_file(dir: &Path, ext: &str) -> Result<tempfile::NamedTempFile, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("could not create {}: {e}", dir.display()))?;
    tempfile::Builder::new()
        .prefix(STAGING_PREFIX)
        .suffix(&format!(".{ext}"))
        .tempfile_in(dir)
        .map_err(|e| format!("could not create a file in {}: {e}", dir.display()))
}

/// 把写完的暂存文件挪到目录里下一个空编号 `{N}.{ext}` 上，返回那个路径。
///
/// 编号先用一次**独占创建**占住再挪：两个粘贴工人扫同一个目录会挑到同一个下一个编号，而
/// 独占创建赢不了第二次——输的那个直接要下一个。于是一次粘贴绝不会覆盖另一次，目录里已经
/// 存在的图也不会被踩掉。
fn keep_numbered(tmp: tempfile::NamedTempFile, dir: &Path, ext: &str) -> Result<PathBuf, String> {
    let names: Vec<String> = std::fs::read_dir(dir)
        .map_err(|e| format!("could not list {}: {e}", dir.display()))?
        .filter_map(|entry| Some(entry.ok()?.file_name().to_string_lossy().into_owned()))
        .collect();
    let mut number = next_image_number(names.iter().map(String::as_str));
    for _ in 0..NUMBER_RETRIES {
        let target = dir.join(format!("{number}.{ext}"));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
        {
            Ok(_reserved) => {
                return match tmp.persist(&target) {
                    Ok(_file) => Ok(target),
                    Err(error) => {
                        // `error.file` 是暂存文件，随错误一起 drop，也就一起删掉；占位的那个
                        // 空文件也要收回去。
                        let _ = std::fs::remove_file(&target);
                        Err(format!("could not save the image: {}", error.error))
                    }
                };
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => number += 1,
            Err(error) => return Err(format!("could not name the image: {error}")),
        }
    }
    Err(format!(
        "could not find a free number for the image in {}",
        dir.display()
    ))
}

/// 从剪贴板的 `files` 里存第一张可用的图进 `dir`；一个文件都不行时 `None`（调用方接着走
/// 原始字节那条路）。
///
/// 已经是后端接受的格式（[`accepted_image_extension`]）且文件头解析得出来的，**逐字节
/// 复制**——不解码、不重编码：这条快路让“复制文件再粘贴”几乎瞬间完成。其余 `image::open`
/// 读得了的（它按内容嗅探，不只看扩展名）照旧转成 PNG。两条路的结果都是目录里**我们自己的
/// 副本**，绝不是用户的路径——输入框丢弃时的清理删的就是它。
fn image_from_files(dir: &Path, files: &[PathBuf]) -> Option<Result<PathBuf, String>> {
    for path in files {
        if let Some(ext) = accepted_image_extension(path)
            && image::image_dimensions(path).is_ok()
        {
            return Some(copy_file_into(dir, path, &ext));
        }
    }
    let image = files.iter().find_map(|path| {
        // 按内容嗅探，而不只看扩展名（`image::open` 只信扩展名）——扩展名写错的图片文件
        // 照样解得出。
        image::ImageReader::open(path)
            .ok()?
            .with_guessed_format()
            .ok()?
            .decode()
            .ok()
    })?;
    Some(encode_png_into(dir, &image))
}

/// `path` 的扩展名（小写），当它指的是一种后端缝可以直接收下的格式（本 crate 编译进去的
/// 编解码器：png/jpg/jpeg/gif/webp）——`None` 表示这个文件要走解码再转码那条路。纯函数。
fn accepted_image_extension(path: &Path) -> Option<String> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp").then_some(ext)
}

/// 把 `path` 的字节逐字节复制进粘贴目录，扩展名照旧——经 [`store_image`]，所以上限、文件头
/// 校验与编号都和一次流式粘贴完全一样。
fn copy_file_into(dir: &Path, path: &Path, ext: &str) -> Result<PathBuf, String> {
    let mut source =
        std::fs::File::open(path).map_err(|e| format!("could not open the image: {e}"))?;
    match store_image(dir, ext, CLIPBOARD_IMAGE_MAX_BYTES, |out| {
        io::copy(&mut source, out)
            .map(Some)
            .map_err(|e| format!("could not copy the image: {e}"))
    }) {
        Ok(Some(stored)) => Ok(stored),
        Ok(None) => Err("the image file was empty".to_string()),
        Err(error) => Err(error.into_message()),
    }
}

/// 把 `image` 编码成 PNG 存进粘贴目录的下一个编号——原始剪贴板字节、以及不在逐字节复制名单
/// 上的文件格式都走这条转码路。
///
/// 编码器**直接写进暂存文件**、中间隔一层缓冲，而不是先写进内存里的向量再拷到磁盘：那个向量
/// 是随截图长出来的，而它释放掉的容量正是那次粘贴释放的最大一块——抬高 glibc 动态 `mmap`
/// 阈值、把之后同样大小的缓冲变成永久残留的，就是它（`docs/architecture/memory.md`）。
fn encode_png_into(dir: &Path, image: &image::DynamicImage) -> Result<PathBuf, String> {
    let tmp = staging_file(dir, "png")?;
    {
        let mut out = io::BufWriter::new(tmp.as_file());
        image
            .write_to(&mut out, image::ImageFormat::Png)
            .map_err(|e| format!("could not encode the image: {e}"))?;
        out.flush()
            .map_err(|e| format!("could not write the image: {e}"))?;
    }
    keep_numbered(tmp, dir, "png")
}

/// 剪贴板上的原始 RGBA 像素（比如 macOS 或 Windows 上的截图），重建成一张
/// [`image::DynamicImage`]。
fn clipboard_raw_image(clipboard: &mut arboard::Clipboard) -> Option<image::DynamicImage> {
    let raw = clipboard.get_image().ok()?;
    let width = u32::try_from(raw.width).ok()?;
    let height = u32::try_from(raw.height).ok()?;
    let buffer = image::RgbaImage::from_raw(width, height, raw.bytes.into_owned())?;
    Some(image::DynamicImage::ImageRgba8(buffer))
}

// ===== 剥掉 PNG 的元数据 =====

/// 每个 PNG 开头的八个字节。
#[cfg(any(target_os = "macos", test))]
const PNG_SIGNATURE: [u8; 8] = *b"\x89PNG\r\n\x1a\n";

/// PNG 里**画图**用得上的那些块：四个必需的，加上 `tRNS`——调色板或灰度图要画对就得靠它
/// 带的那份透明。解码器画图只用这些；其余的块描述这张图，而不是它本身。
#[cfg(any(target_os = "macos", test))]
const PNG_PICTURE_CHUNKS: [&[u8; 4]; 5] = [b"IHDR", b"PLTE", b"tRNS", b"IDAT", b"IEND"];

/// 把 `source` 上的 PNG 复制进 `out`，只留画图用得上的块，返回写出去的字节数。
///
/// 其余块一概读过就跳：`eXIf`（EXIF——GPS、相机、`Artist`、`Software`）、`iTXt`/`tEXt`/
/// `zTXt`（XMP 与文本）、`iCCP`（ICC 描述文件，它的描述能点出显示器），以及这段代码没听说
/// 过的任何块。用允许清单而不是禁止清单，于是将来某个编码器发明的新块是被丢掉而不是留下；
/// 而 PNG 的块不会嵌套，元数据没有别的地方可躲。`IEND` 之后的字节也一并丢掉。
///
/// 留下的块**逐字节**复制，连 CRC 一起，于是像素——连同位深与压缩——一个字节没变地到达，
/// 而图从头到尾没被解码：内存就是一两个缓冲，不管它多重（`docs/architecture/memory.md`）。
///
/// 不是一个完整 PNG 的返回 `Err`——没有签名、第一块不是 `IHDR`、长度超过格式允许的
/// 2³¹ − 1、块被截断、没有 `IEND`——`out` 拒写的也一样，于是越过上限的 [`CappedWriter`]
/// 能掐断这次复制。对读端与写端都是纯函数。
///
/// # Errors
/// 上面列出的每一种形状，或者写失败。
#[cfg(any(target_os = "macos", test))]
fn strip_png_metadata(source: &mut impl Read, out: &mut dyn Write) -> Result<u64, String> {
    let not_png = |why: &str| format!("the converted image is not a whole PNG: {why}");
    let copy_failed = |e: io::Error| format!("could not copy the image: {e}");
    let mut signature = [0; 8];
    if source.read_exact(&mut signature).is_err() || signature != PNG_SIGNATURE {
        return Err(not_png("no PNG signature"));
    }
    out.write_all(&signature).map_err(copy_failed)?;
    let mut written = PNG_SIGNATURE.len() as u64;
    let mut first = true;
    loop {
        let chunk = next_chunk(source)?;
        if first && chunk.kind != *b"IHDR" {
            return Err(not_png("its first chunk is not IHDR"));
        }
        first = false;
        if PNG_PICTURE_CHUNKS.contains(&&chunk.kind) {
            out.write_all(&chunk.header).map_err(copy_failed)?;
            written += chunk.header.len() as u64;
            written += chunk.copy_data(source, out)?;
        } else {
            chunk.copy_data(source, &mut io::sink())?;
        }
        if chunk.kind == *b"IEND" {
            return Ok(written);
        }
    }
}

/// 一个 PNG 块的头部：长度（放在 8 字节的 `header` 里，连块名一起）以及块名。
#[cfg(any(target_os = "macos", test))]
struct Chunk {
    header: [u8; 8],
    kind: [u8; 4],
    /// 块数据加后面四字节 CRC。
    body: u64,
}

#[cfg(any(target_os = "macos", test))]
impl Chunk {
    /// 把块数据（连 CRC）从 `source` 搬到 `sink`，返回搬了多少；搬到的比声明的少就是块被
    /// 截断。
    fn copy_data(&self, source: &mut impl Read, sink: &mut dyn Write) -> Result<u64, String> {
        let moved = io::copy(&mut source.by_ref().take(self.body), sink)
            .map_err(|e| format!("could not copy the image: {e}"))?;
        if moved < self.body {
            return Err("the converted image is not a whole PNG: a chunk is cut short".to_string());
        }
        Ok(moved)
    }
}

/// 读下一个块的头部。文件在半途结束时——没有 `IEND`——就是错。
#[cfg(any(target_os = "macos", test))]
fn next_chunk(source: &mut impl Read) -> Result<Chunk, String> {
    let not_png = |why: &str| format!("the converted image is not a whole PNG: {why}");
    let mut header = [0; 8];
    source
        .read_exact(&mut header)
        .map_err(|_| not_png("it ends before its IEND chunk"))?;
    let [l0, l1, l2, l3, k0, k1, k2, k3] = header;
    let length = u32::from_be_bytes([l0, l1, l2, l3]);
    if length > 0x7FFF_FFFF {
        return Err(not_png("a chunk is longer than the format allows"));
    }
    Ok(Chunk {
        header,
        kind: [k0, k1, k2, k3],
        // 块数据，加它后面那四字节 CRC。
        body: u64::from(length) + 4,
    })
}

/// 把 `path` 上的 PNG 存进粘贴目录 `dir` 的下一个编号，途中剥掉元数据
/// （[`strip_png_metadata`]）——macOS 那次转换的入口。经 [`store_image`]，所以上限、文件头
/// 校验与编号都和其他每次粘贴一样，被拒的一次什么也不留下；`path` 本身由调用方删除。
#[cfg(any(target_os = "macos", test))]
fn store_png_without_metadata(dir: &Path, path: &Path, max: u64) -> Result<PathBuf, StreamError> {
    let file = std::fs::File::open(path)
        .map_err(|e| StreamError::Failed(format!("could not open the converted image: {e}")))?;
    let mut source = io::BufReader::new(file);
    store_image(dir, "png", max, |out| {
        strip_png_metadata(&mut source, out).map(Some)
    })?
    .ok_or_else(|| StreamError::Failed("the converted image held no picture".to_string()))
}

// ===== 写回剪贴板（/copy） =====

/// 一个让原生剪贴板选择保持活着的句柄。
///
/// Linux 上 arboard 从绑在 [`arboard::Clipboard`] 生命周期上的后台线程供应剪贴板，所以在
/// `set_text` 之后立刻 drop 会把刚设好的东西清掉——调用方（事件循环）把它持有到应用结束。
/// 别的平台上系统在设好之后就自己管着剪贴板，于是它是空的。见 `docs/ui/copy.md`。
pub struct ClipboardLease {
    #[cfg(target_os = "linux")]
    _clipboard: arboard::Clipboard,
}

/// 把 `text` 写进系统剪贴板给 `/copy` 用，需要时返回一个由调用方持有到应用结束的
/// [`ClipboardLease`]（Linux/arboard）。
///
/// 先试**原生**剪贴板（arboard）；失败——headless、没有显示服务器、ssh 到一台没有剪贴板的
/// 机器——就退回 **OSC 52** 转义序列，它到达控制终端（于是也到达 tmux、到达 ssh 会话的另一
/// 头），那是 arboard 够不着的地方。只有两条都失败才返回 `Err`，并点名各自的原因。
/// 见 `docs/ui/copy.md`。
///
/// # Errors
/// 两条路都失败时，`{原生原因}; OSC 52 fallback: {OSC 52 原因}`。
pub fn copy_to_clipboard(text: &str) -> Result<Option<ClipboardLease>, String> {
    match arboard_copy(text) {
        Ok(lease) => Ok(lease),
        Err(native) => match osc52_copy(text) {
            Ok(()) => Ok(None),
            Err(osc) => Err(format!("{native}; OSC 52 fallback: {osc}")),
        },
    }
}

/// 经 arboard 设剪贴板（原生的那条路）。
///
/// Linux 上把活着的 `Clipboard` 装进 [`ClipboardLease`] 还回去，好让 X11/Wayland 的
/// selection 活得比这次调用更久；别的平台上系统在设好之后自己留着文本，于是返回 `Ok(None)`。
#[cfg(target_os = "linux")]
fn arboard_copy(text: &str) -> Result<Option<ClipboardLease>, String> {
    let mut clipboard =
        arboard::Clipboard::new().map_err(|e| format!("clipboard unavailable: {e}"))?;
    clipboard
        .set_text(text)
        .map_err(|e| format!("could not set the clipboard: {e}"))?;
    Ok(Some(ClipboardLease {
        _clipboard: clipboard,
    }))
}

/// [`arboard_copy`] 的非 Linux 版本：系统留着文本，没有租约要还。
#[cfg(not(target_os = "linux"))]
fn arboard_copy(text: &str) -> Result<Option<ClipboardLease>, String> {
    let mut clipboard =
        arboard::Clipboard::new().map_err(|e| format!("clipboard unavailable: {e}"))?;
    clipboard
        .set_text(text)
        .map_err(|e| format!("could not set the clipboard: {e}"))?;
    Ok(None)
}

/// 把 `text` 的 OSC 52 设剪贴板转义写到控制终端上（`/dev/tty`，没有就退到 stdout）。终端
/// ——或者开了 `set-clipboard` 的 tmux——收下它并更新系统剪贴板。headless / ssh / tmux 里
/// 能用的就是这条路，那里 arboard 没有剪贴板可谈。
fn osc52_copy(text: &str) -> Result<(), String> {
    let sequence = osc52_sequence(text)?;
    // 优先 `/dev/tty`：转义于是绕过 TUI 缓冲着的 stdout（不会插进画了一半的一帧），并且
    // 在 stdout 被重定向时仍然到达终端。没有控制终端才退回 stdout。
    if let Ok(mut tty) = std::fs::OpenOptions::new().write(true).open("/dev/tty") {
        write_all_flush(&mut tty, &sequence)
            .map_err(|e| format!("could not write to /dev/tty: {e}"))
    } else {
        let mut stdout = io::stdout().lock();
        write_all_flush(&mut stdout, &sequence)
            .map_err(|e| format!("could not write to stdout: {e}"))
    }
}

/// 整段写完再冲刷（一次原子的转义）。
fn write_all_flush(w: &mut impl Write, s: &str) -> io::Result<()> {
    w.write_all(s.as_bytes())?;
    w.flush()
}

/// 一次 OSC 52 最多推这么多**原始**字节。终端给转义载荷设了界，所以超出的选区直接拒绝，
/// 而不是悄悄截断。
const OSC52_MAX_BYTES: usize = 100_000;

/// `bytes` 的标准 base64（RFC 4648——`+/` 字母表、`=` 补位、不换行）。
///
/// 手写是为了把依赖表压住：就几行、纯的、按 RFC 测试向量单测。用于 OSC 52 转义里编码剪贴板
/// 文本，以及后端把图片附件嵌成 `data:` URL（`docs/architecture/context.md`）。
#[must_use]
pub(crate) fn base64_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    base64_encode_into(bytes, &mut out);
    out
}

/// 载着 `text`（base64 之后）的 OSC 52 “设剪贴板”转义；`text` 超过 [`OSC52_MAX_BYTES`] 时
/// 报错。`c` 选的是剪贴板（而不是 primary selection）；`\x1b]52;c;{b64}\x07` 是终端与 tmux
/// （`set-clipboard`）都认的 BEL 结尾写法。纯函数。
///
/// # Errors
/// 选区太大时，一句说清多大、上限多少的话。
fn osc52_sequence(text: &str) -> Result<String, String> {
    if text.len() > OSC52_MAX_BYTES {
        return Err(format!(
            "selection too large for OSC 52 ({} bytes, max {OSC52_MAX_BYTES})",
            text.len()
        ));
    }
    Ok(format!("\x1b]52;c;{}\x07", base64_encode(text.as_bytes())))
}
