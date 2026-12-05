//! Linux 剪贴板：直接取 owner 提供的**已编码**图片，边到边写进粘贴目录。
//!
//! 截图工具把图片放在剪贴板上时本来就是编码好的——X11 下是 `image/png` 目标，
//! Wayland 下是 `image/png` 的 MIME 报价——这也是 arboard 在 Linux 上唯一会向
//! owner 要的形状。arboard 拿到之后会把它解码成 RGBA，而本模块以前接着把 RGBA
//! 重新编码成 PNG 落盘。对一张 1920×1080 的截图，这个来回是 8 MB 的解码缓冲、一个
//! 编码器的工作集，以及一个不断增长的输出向量——全部只为了还原 owner 早就发过的
//! 那串字节。实测一次 Ctrl+V 让进程峰值涨了约 24 MB，而释放掉的块又把 glibc 的动态
//! `mmap` 阈值顶到超过它们自身的大小，之后每一个同样大小的缓冲都变成了永久的堆残留
//! （`docs/architecture/memory.md`）。
//!
//! 所以 Linux 上改成直接向 owner 要编码后的字节，**边到边写进粘贴目录**：Wayland
//! 的报价本身就是一根管道（`wl-clipboard-rs`，arboard 的 Wayland 后端也建立在它
//! 之上）；X11 的 selection 则按 `INCR` 分段、每段属性分 1 MiB 读取，所以无论图片
//! 多重，读的过程中只占约一兆。先要 `image/png`，再依次要后端接受的其他格式
//! （[`TARGETS`]），每种落在自己的扩展名下。整段逻辑跑在 **arboard 构造之前**——
//! 那个构造本身就是一条 X11 连接加一个服务线程。不解码、不编码，一个粘贴从“比截图
//! 工具还慢”变成一次文件复制。
//!
//! 直读解决不了的情形——owner 没提供任何编码目标、连不上服务器、传输卡住——一律回答
//! `Ok(None)` 或 [`StreamError::Failed`]，调用方退回 arboard 自己那条路，最坏情形与
//! 从前一模一样。唯一的例外是超过 [`super::CLIPBOARD_IMAGE_MAX_BYTES`] 的流，直接拒绝
//! （[`StreamError::TooLarge`]）：把它交给一条会解码的路径，正是这个上限要拦下的开销。
//!
//! 边界 I/O 的验证在 `tests/clipboard_linux.rs`（Xvfb 下驱动真实 X 服务器，覆盖两种
//! 传输形状、第二种格式、以及没有可用内容的剪贴板）与冒烟脚本（无服务器时的失败）。

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ConnectionExt as _, CreateWindowAux, EventMask, Property, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::{COPY_DEPTH_FROM_PARENT, COPY_FROM_PARENT, CURRENT_TIME, NONE};

use super::StreamError;

/// 值得索取的编码目标，最好的在前，各自落盘用的扩展名。这份名单与“粘贴进来的
/// 文件被原样复制”时接受的那套一致（`super::accepted_image_extension`）。
const TARGETS: [(&str, &str); 4] = [
    ("image/png", "png"),
    ("image/jpeg", "jpg"),
    ("image/gif", "gif"),
    ("image/webp", "webp"),
];

/// owner 有多久可以回应一次格式转换请求——照搬 arboard 的时间预算，因为 owner 可能
/// 现场渲染那张图。
const FIRST_REPLY_TIMEOUT: Duration = Duration::from_secs(4);

/// 一段 `INCR` 之后，下一段最多能等多久。
const SEGMENT_TIMEOUT: Duration = Duration::from_secs(2);

/// 一次属性读取的切片长度，单位是协议的 32 位字：每趟 1 MiB，这就是“无论图片多重，
/// 读取时的内存都有界”的来源（arboard 一次把属性整个取走）。
const PROPERTY_SLICE_LONGS: u32 = 256 * 1024;

/// 把剪贴板里的编码图片流进粘贴目录 `dir`（用它下一个编号，`super::store_image`）；
/// 有显示服务器但没提供任何编码图片时返回 `Ok(None)`，调用方转走 arboard。
///
/// 用环境变量点名的合成器依次尝试：设了 `WAYLAND_DISPLAY` 就先走 Wayland（arboard
/// 自己的顺序），再在设了 `DISPLAY` 时走 X11——包含 XWayland，因为没有
/// data-control 协议的 Wayland 会话仍然会在 X11 上提供剪贴板。
pub(super) fn stream_image_into(dir: &Path) -> Result<Option<PathBuf>, StreamError> {
    if non_empty_env("WAYLAND_DISPLAY") {
        match wayland(dir) {
            Ok(found) => return Ok(found),
            // 谈不拢的合成器退回 X11——arboard 的规则：光有 WAYLAND_DISPLAY 并不
            // 证明 DataControl 协议在那里。
            Err(WaylandFailure::Unavailable) => {}
            Err(WaylandFailure::Stream(error)) => return Err(error),
        }
    }
    if !non_empty_env("DISPLAY") {
        return Ok(None);
    }
    x11(dir)
}

/// 这个会话根本没有点出显示服务器时的拒绝理由，以及替代做法。它点名两个变量，因为修法就是
/// 转发其中一个，而且它说的是**本** agent（[`zeroth_model::types::APP_NAME`]，有测试钉住）。
pub(crate) const NO_DISPLAY_REASON: &str = "no desktop clipboard in this session (neither \
     DISPLAY nor WAYLAND_DISPLAY is set). Save the image file where this session can reach it, \
     then ask Zeroth to read its path.";

/// 点了显示服务器却连不上时（转发过来已经失效的 socket、拒绝 cookie 的 X 服务器），Linux
/// 那次粘贴多补的一句。
pub(crate) const UNREACHABLE_HINT: &str = ". Check this session's display connection, or save \
     the image file where this session can reach it and ask Zeroth to read its path.";

/// 这个会话到底点没点出显示服务器。对 [`super::read_clipboard_image`] 读到的两个值而言是纯
/// 函数，于是这条规则不必碰进程环境就能测：设了但为空的变量什么也没点名，而读不成 UTF-8 的
/// 值仍然算一台显示服务器——认不认由后端定。它不连任何东西、也不猜 socket 路径：配置了的
/// 显示交给它自己的后端。
pub(crate) fn require_display(
    display: Option<&std::ffi::OsStr>,
    wayland: Option<&std::ffi::OsStr>,
) -> Result<(), String> {
    let names = |value: Option<&std::ffi::OsStr>| value.is_some_and(|v| !v.is_empty());
    if names(display) || names(wayland) {
        Ok(())
    } else {
        Err(NO_DISPLAY_REASON.to_string())
    }
}

/// 环境变量存在且非空。
fn non_empty_env(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|value| !value.is_empty())
}

/// 一次 Wayland 读取没能交付的原因：没有可问的合成器（改走 X11），或者流本身失败/
/// 被拒（要如实上报）。
enum WaylandFailure {
    /// 这个合成器不支持，换 X11 试试。
    Unavailable,
    /// 读到了但在中途失败。
    Stream(StreamError),
}

/// Wayland 那一半：报价本身是一根管道，管道复制到文件只需要一块栈上缓冲。
fn wayland(dir: &Path) -> Result<Option<PathBuf>, WaylandFailure> {
    use wl_clipboard_rs::paste::{ClipboardType, Error, MimeType, Seat, get_contents};
    for (mime, ext) in TARGETS {
        let (mut pipe, _mime) = match get_contents(
            ClipboardType::Regular,
            Seat::Unspecified,
            MimeType::Specific(mime),
        ) {
            Ok(answer) => answer,
            // owner 有别的目标，但没有这一个——问下一个。
            Err(Error::NoMimeType) => continue,
            Err(Error::ClipboardEmpty) => return Ok(None),
            // 谈不拢的合成器：交给 X11。
            Err(
                Error::SocketOpenError(_)
                | Error::WaylandConnection(_)
                | Error::MissingProtocol { .. },
            ) => {
                return Err(WaylandFailure::Unavailable);
            }
            Err(error) => {
                return Err(WaylandFailure::Stream(StreamError::Failed(format!(
                    "Wayland: {error}"
                ))));
            }
        };
        let stored = super::store_image(dir, ext, super::CLIPBOARD_IMAGE_MAX_BYTES, |out| {
            io::copy(&mut pipe, out)
                .map(Some)
                .map_err(|error| format!("could not read the clipboard: {error}"))
        })
        .map_err(WaylandFailure::Stream)?;
        if stored.is_some() {
            return Ok(stored);
        }
    }
    Ok(None)
}

/// X11 错误的统一前缀。
fn x11_error(error: impl std::fmt::Display) -> String {
    format!("X11: {error}")
}

/// X11 那一半：一条连接、一个隐藏窗口，每个候选目标一次 selection 请求——属性要么
/// 整块复制出来，要么按大图到达的 `INCR` 分段复制。
fn x11(dir: &Path) -> Result<Option<PathBuf>, StreamError> {
    let connection = X11::connect().map_err(StreamError::Failed)?;
    for (mime, ext) in TARGETS {
        let target = connection.atom(mime).map_err(StreamError::Failed)?;
        match super::store_image(dir, ext, super::CLIPBOARD_IMAGE_MAX_BYTES, |out| {
            connection.fetch(target, out)
        }) {
            Ok(Some(path)) => {
                connection.close();
                return Ok(Some(path));
            }
            // 没提供——问下一个目标。
            Ok(None) => {}
            Err(error) => {
                connection.close();
                return Err(error);
            }
        }
    }
    connection.close();
    Ok(None)
}

/// 一次 X11 传输走到哪一步。
///
/// 分成两个阶段而不是一个 `bool`：`INCR` 之前 owner 的回答只有一次，之后每一段都
/// 由属性变更通知驱动，两条路径读属性、判结束的方式都不同。
enum Transfer {
    /// 还没收到 owner 对转换请求的回答。
    Awaiting,
    /// 已经进了 `INCR`：接下来每来一段就追加一次，空段表示结束。
    Incremental { written: u64 },
}

/// 一条 X11 连接，加上 owner 回答落在其上的那个窗口。
struct X11 {
    conn: RustConnection,
    win: u32,
    clipboard: Atom,
    incr: Atom,
    property: Atom,
}

impl X11 {
    /// 连上默认显示、建好接收属性的隐藏窗口，并弄好三个原子名。
    fn connect() -> Result<Self, String> {
        let (conn, screen) = RustConnection::connect(None).map_err(x11_error)?;
        let root = conn
            .setup()
            .roots
            .get(screen)
            .ok_or_else(|| x11_error("no screen"))?
            .root;
        let win = conn.generate_id().map_err(x11_error)?;
        conn.create_window(
            COPY_DEPTH_FROM_PARENT,
            win,
            root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::COPY_FROM_PARENT,
            COPY_FROM_PARENT,
            // 分段传输靠本窗口上的属性变更通知推进；别的事件一概不要。
            &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
        )
        .map_err(x11_error)?;
        let mut x11 = Self {
            conn,
            win,
            clipboard: NONE,
            incr: NONE,
            property: NONE,
        };
        x11.clipboard = x11.atom("CLIPBOARD")?;
        x11.incr = x11.atom("INCR")?;
        x11.property = x11.atom("ZEROTH_CLIPBOARD")?;
        Ok(x11)
    }

    /// 把一个名字弄成原子。
    fn atom(&self, name: &str) -> Result<Atom, String> {
        Ok(self
            .conn
            .intern_atom(false, name.as_bytes())
            .map_err(x11_error)?
            .reply()
            .map_err(x11_error)?
            .atom)
    }

    /// 让窗口走；连接随值一起关闭。
    fn close(&self) {
        let _ = self.conn.destroy_window(self.win);
        let _ = self.conn.flush();
    }

    /// 请 owner 把 `CLIPBOARD` 转成 `target` 写进本窗口的属性，再把结果复制进 `out`。
    /// owner 拒绝这个目标（它没有这张图）时返回 `Ok(None)`。
    fn fetch(&self, target: Atom, out: &mut dyn Write) -> Result<Option<u64>, String> {
        self.request(target)?;
        let mut transfer = Transfer::Awaiting;
        let mut deadline = Instant::now() + FIRST_REPLY_TIMEOUT;

        while Instant::now() < deadline {
            let Some(event) = self.conn.poll_for_event().map_err(x11_error)? else {
                // 没有事件时松手一小会儿，别把 CPU 烧在空转上。
                std::thread::sleep(Duration::from_millis(1));
                continue;
            };
            match (&mut transfer, event) {
                (Transfer::Awaiting, Event::SelectionNotify(notify))
                    if notify.requestor == self.win && notify.selection == self.clipboard =>
                {
                    match self.accepted(target, notify.property)? {
                        // owner 没这张图。
                        None => return Ok(None),
                        // 大图：已转成分段，从下一段起按通知推进。
                        Some(None) => {
                            transfer = Transfer::Incremental { written: 0 };
                            deadline = Instant::now() + SEGMENT_TIMEOUT;
                        }
                        // 小图：一次给完。
                        Some(Some(bytes)) => {
                            out.write_all(&bytes)
                                .map_err(|error| format!("could not write the image: {error}"))?;
                            return Ok(Some(bytes.len() as u64));
                        }
                    }
                }
                (Transfer::Incremental { written }, Event::PropertyNotify(event))
                    if event.window == self.win
                        && event.atom == self.property
                        && event.state == Property::NEW_VALUE =>
                {
                    // 一段；空段就是传输结束。
                    let bytes = self.drain(target)?;
                    if bytes.is_empty() {
                        return Ok(Some(*written));
                    }
                    out.write_all(&bytes)
                        .map_err(|error| format!("could not write the image: {error}"))?;
                    *written += bytes.len() as u64;
                    deadline = Instant::now() + SEGMENT_TIMEOUT;
                }
                _ => {}
            }
        }
        Err(x11_error("the clipboard owner did not answer in time"))
    }

    /// 发出一次转换请求；属性先删干净，免得读到上一次的残留。
    fn request(&self, target: Atom) -> Result<(), String> {
        self.conn
            .delete_property(self.win, self.property)
            .map_err(x11_error)?;
        self.conn
            .convert_selection(
                self.win,
                self.clipboard,
                target,
                self.property,
                CURRENT_TIME,
            )
            .map_err(x11_error)?;
        self.conn.flush().map_err(x11_error)
    }

    /// owner 答应了：读属性的类型，决定这是整块给完还是 `INCR` 分段。
    ///
    /// `Ok(None)` 表示 owner 拒绝了这个目标（ICCCM §2.2 用 `NONE` 属性表示）；
    /// `Ok(Some(None))` 表示转成了分段；`Ok(Some(Some(bytes)))` 是整块数据。
    fn accepted(&self, target: Atom, property: Atom) -> Result<Option<Option<Vec<u8>>>, String> {
        if property == NONE || property != self.property {
            return Ok(None);
        }
        // 先只要属性的类型：长度为 0 的读取会回答类型与大小，不带数据。
        let head = self
            .conn
            .get_property(false, self.win, self.property, AtomEnum::ANY, 0, 0)
            .map_err(x11_error)?
            .reply()
            .map_err(x11_error)?;
        if head.type_ == self.incr {
            // INCR：属性里放的是大小提示，而**删掉它**才是让 owner 开始发段的信号。
            self.conn
                .get_property(true, self.win, self.property, self.incr, 0, 1)
                .map_err(x11_error)?
                .reply()
                .map_err(x11_error)?;
            self.conn.flush().map_err(x11_error)?;
            return Ok(Some(None));
        }
        if head.type_ != target {
            return Err(x11_error(
                "the clipboard owner answered with an unexpected type",
            ));
        }
        Ok(Some(Some(self.drain(target)?)))
    }

    /// 把本窗口的属性按切片读出来，读完删掉——删除发生在最后一片上，而在 `INCR` 里
    /// 那正是 owner 发下一段的信号。
    ///
    /// 每次只读一片进内存，所以无论图片多重，峰值都只有一片（[`PROPERTY_SLICE_LONGS`]）
    /// 那么大；`INCR` 的每一段用完即弃。
    fn drain(&self, type_: Atom) -> Result<Vec<u8>, String> {
        let mut offset = 0u32;
        let mut all = Vec::new();
        loop {
            let reply = self
                .conn
                .get_property(
                    true,
                    self.win,
                    self.property,
                    type_,
                    offset,
                    PROPERTY_SLICE_LONGS,
                )
                .map_err(x11_error)?
                .reply()
                .map_err(x11_error)?;
            if reply.format == 0 && reply.bytes_after > 0 {
                return Err(x11_error(
                    "the clipboard property changed type mid-transfer",
                ));
            }
            all.extend_from_slice(&reply.value);
            if reply.bytes_after == 0 {
                return Ok(all);
            }
            offset = offset
                .checked_add(PROPERTY_SLICE_LONGS)
                .ok_or_else(|| x11_error("the clipboard image is too large"))?;
        }
    }
}
