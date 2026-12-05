//! 一个最小的 X11 selection owner：按截图工具的方式提供一份 `image/png` 载荷——
//! 小到放得下就一次写进属性，大到放不下就按 `INCR` 分段流给请求方。
//!
//! 只服务测试，由两处 `#[path]` 共用：`tests/clipboard_linux.rs` 用它证明 Ctrl+V
//! 的读取在两种传输形状下都逐字节收全，`clipboard_owner` 示例用它投喂一张合成
//! 截图，好让粘贴被手工驱动。没有这个 owner，就得在虚拟 X 服务器上装一个真实的
//! 剪贴板工具才能演练这条读取（`docs/input/image-paste.md` 的 *Measuring*）。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ChangeWindowAttributesAux, ConnectionExt as _, CreateWindowAux, EventMask,
    PropMode, Property, SELECTION_NOTIFY_EVENT, SelectionNotifyEvent, SelectionRequestEvent,
    WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;
use x11rb::{COPY_DEPTH_FROM_PARENT, COPY_FROM_PARENT, CURRENT_TIME, NONE};

/// 一段 `INCR` 交给请求方之后，最多等它删除属性这么久——超时即放弃整次传输。
const SEGMENT_TIMEOUT: Duration = Duration::from_secs(5);

/// 持有 `CLIPBOARD` 的 owner；丢弃它即释放 selection 并停掉服务线程。
pub struct Owner {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

/// 本 owner 用到的原子名。
struct Atoms {
    clipboard: Atom,
    targets: Atom,
    incr: Atom,
    /// 它愿意提供的那个编码目标（除非另行指定，就是 `image/png`）。
    image: Atom,
}

/// 一份要发出去的载荷：图片本身，以及分段大小（`None` 表示一次发完）。
struct Payload {
    bytes: Option<Arc<Vec<u8>>>,
    incr_chunk: Option<usize>,
}

impl Owner {
    /// 接管 `CLIPBOARD`，把 `payload` 当作 `image/png` 提供；超过 `incr_chunk`
    /// 字节就按段流，否则一次写完。`None` 表示只占住 selection、不提供任何图片。
    pub fn serve(
        payload: Option<Arc<Vec<u8>>>,
        incr_chunk: Option<usize>,
    ) -> Result<Owner, String> {
        Self::serve_as("image/png", payload, incr_chunk)
    }

    /// [`Owner::serve`] 的自选目标版本——比如手里只有 JPEG、要拒绝 `image/png`
    /// 的 owner。
    pub fn serve_as(
        mime: &str,
        payload: Option<Arc<Vec<u8>>>,
        incr_chunk: Option<usize>,
    ) -> Result<Owner, String> {
        let (conn, screen) = RustConnection::connect(None).map_err(|e| format!("X11: {e}"))?;
        let root = conn.setup().roots.get(screen).ok_or("X11: no screen")?.root;
        let win = conn.generate_id().map_err(|e| e.to_string())?;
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
            &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
        )
        .map_err(|e| e.to_string())?;

        let atoms = Atoms {
            clipboard: intern(&conn, "CLIPBOARD")?,
            targets: intern(&conn, "TARGETS")?,
            incr: intern(&conn, "INCR")?,
            image: intern(&conn, mime)?,
        };

        conn.set_selection_owner(win, atoms.clipboard, CURRENT_TIME)
            .map_err(|e| e.to_string())?;
        conn.flush().map_err(|e| e.to_string())?;
        let current = conn
            .get_selection_owner(atoms.clipboard)
            .map_err(|e| e.to_string())?
            .reply()
            .map_err(|e| e.to_string())?
            .owner;
        if current != win {
            return Err("could not take the CLIPBOARD selection".to_string());
        }

        let stop = Arc::new(AtomicBool::new(false));
        let stopping = Arc::clone(&stop);
        let payload = Payload {
            bytes: payload,
            incr_chunk,
        };
        let thread = std::thread::spawn(move || {
            while !stopping.load(Ordering::Relaxed) {
                match conn.poll_for_event() {
                    Ok(Some(Event::SelectionRequest(req))) => {
                        // 单个请求失败不该带走整个 owner：请求方可能已经退出。
                        let _ = answer(&conn, &atoms, &payload, &req);
                    }
                    Ok(Some(_)) => {}
                    // 没有事件就松手一小会儿，别把 CPU 烧在空转上。
                    Ok(None) => std::thread::sleep(Duration::from_millis(1)),
                    Err(_) => break,
                }
            }
        });
        Ok(Owner {
            stop,
            thread: Some(thread),
        })
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// 把一个名字弄成原子。
fn intern(conn: &RustConnection, name: &str) -> Result<Atom, String> {
    Ok(conn
        .intern_atom(false, name.as_bytes())
        .map_err(|e| e.to_string())?
        .reply()
        .map_err(|e| e.to_string())?
        .atom)
}

/// 回应一个请求：给目标清单、给图片（整块或分段），或者干脆拒绝。
fn answer(
    conn: &RustConnection,
    atoms: &Atoms,
    payload: &Payload,
    req: &SelectionRequestEvent,
) -> Result<(), String> {
    // 请求方没指定属性名时，数据就写在目标原子的名下——ICCCM 对老客户端的让步。
    let property = if req.property == NONE {
        req.target
    } else {
        req.property
    };
    let e = |err: x11rb::errors::ConnectionError| err.to_string();

    if req.target == atoms.targets {
        let mut offered = vec![atoms.targets];
        if payload.bytes.is_some() {
            offered.push(atoms.image);
        }
        conn.change_property32(
            PropMode::REPLACE,
            req.requestor,
            property,
            AtomEnum::ATOM,
            &offered,
        )
        .map_err(e)?;
        return notify(conn, req, property);
    }

    let requested = req.target == atoms.image;
    let Some(png) = payload.bytes.as_deref().filter(|_| requested) else {
        // 不是我们提供的东西：照 ICCCM 用 `NONE` 明确拒绝。
        return notify(conn, req, NONE);
    };

    match payload.incr_chunk {
        Some(chunk) if png.len() > chunk => {
            stream_in_segments(conn, atoms, req, property, png, chunk)
        }
        _ => {
            conn.change_property8(PropMode::REPLACE, req.requestor, property, atoms.image, png)
                .map_err(e)?;
            notify(conn, req, property)
        }
    }
}

/// `INCR` 传输：先报总长度，然后每收到一次“上段已取走”就发下一段，用一个空段
/// 收尾。
fn stream_in_segments(
    conn: &RustConnection,
    atoms: &Atoms,
    req: &SelectionRequestEvent,
    property: Atom,
    png: &[u8],
    chunk: usize,
) -> Result<(), String> {
    let e = |err: x11rb::errors::ConnectionError| err.to_string();

    // 先订上该窗口的属性变更通知，否则等不到“取走了”的回音。
    conn.change_window_attributes(
        req.requestor,
        &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE),
    )
    .map_err(e)?;
    let size = u32::try_from(png.len()).unwrap_or(u32::MAX);
    conn.change_property32(
        PropMode::REPLACE,
        req.requestor,
        property,
        atoms.incr,
        &[size],
    )
    .map_err(e)?;
    notify(conn, req, property)?;

    let mut offset = 0;
    loop {
        wait_for_delete(conn, req.requestor, property)?;
        // 走到末尾时这一段的长度是 0——它就是结束信号。
        let end = (offset + chunk).min(png.len());
        conn.change_property8(
            PropMode::REPLACE,
            req.requestor,
            property,
            atoms.image,
            &png[offset..end],
        )
        .map_err(e)?;
        conn.flush().map_err(e)?;
        if offset >= png.len() {
            break;
        }
        offset = end;
    }

    conn.change_window_attributes(
        req.requestor,
        &ChangeWindowAttributesAux::new().event_mask(EventMask::NO_EVENT),
    )
    .map_err(e)?;
    conn.flush().map_err(e)
}

/// 一直等到请求方把 `property` 删掉——那是它“这一段收到了”的回音。
fn wait_for_delete(conn: &RustConnection, window: u32, property: Atom) -> Result<(), String> {
    let deadline = Instant::now() + SEGMENT_TIMEOUT;
    while Instant::now() < deadline {
        match conn.poll_for_event().map_err(|e| e.to_string())? {
            Some(Event::PropertyNotify(ev))
                if ev.window == window && ev.atom == property && ev.state == Property::DELETE =>
            {
                return Ok(());
            }
            Some(_) => {}
            None => std::thread::sleep(Duration::from_millis(1)),
        }
    }
    Err("the requestor never took the INCR segment".to_string())
}

/// 告诉请求方转换完成；`property` 为 `NONE` 即拒绝。
fn notify(
    conn: &RustConnection,
    req: &SelectionRequestEvent,
    property: Atom,
) -> Result<(), String> {
    conn.send_event(
        false,
        req.requestor,
        EventMask::NO_EVENT,
        SelectionNotifyEvent {
            response_type: SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: req.time,
            requestor: req.requestor,
            selection: req.selection,
            target: req.target,
            property,
        },
    )
    .map_err(|e| e.to_string())?;
    conn.flush().map_err(|e| e.to_string())
}
