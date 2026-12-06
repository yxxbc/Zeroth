//! 请求怎么离开进程：**边写边发**，从不整个拿在手里。
//!
//! 带一张粘贴图片的请求是几兆 base64，而对话每个回合都要重发一遍
//! （`docs/architecture/context.md`）。把它序列化进一个缓冲——`reqwest` 自己的 `.json()`，
//! 或者一个按倍数增长的 `Vec`——每轮就留下一个图片大小的块，而 glibc 的线程 arena 不放它：
//! 每当一轮落到一个新 arena 上，进程就涨一个 body 的量，看起来就是“每条消息都涨内存”
//! （`docs/architecture/memory.md` 的 *Every turn re-sent the picture*）。即使把缓冲一次
//! 性算准，每隔几轮也仍然会在每个 arena 里留下一个 body 的量。
//!
//! 所以 body 哪儿都不存在：一个序列化线程把 JSON 写进 [`BODY_CHUNK_BYTES`] 大小的有界管道，
//! 传输层在上传的同时从另一头抽 [`BodyReader`]；`Content-Length` 由一趟不分配的计数得出。
//! 每根 wire 交出来的是一份 [`BodySource`]——它的请求作为自有数据，JSON 能写两遍（先计数、
//! 再管道），每张图都从会话那唯一一份共享编码（`images::attachment`）里**借用**字节，而不是
//! 复制进一棵树。
//!
//! 纯逻辑，单测覆盖；真正的 HTTP 在 [`super::openai`]。

use std::cell::RefCell;
use std::fs::File;
use std::io::{self, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};

use zeroth_model::types::{AttachmentStreamHook, base64_encode_into, swap_attachment_stream_hook};

use super::{LlmError, Result};

/// 一个能把自己写成 JSON 的请求——写**两遍**，因为第一个字节发出去之前就得知道总长度。
/// 要求 `'static`，好搬到序列化线程上；它写出来的内容可以借自身，于是某根 wire 的类型化
/// 请求能按引用带着一张图。
pub trait BodySource: Send + 'static {
    /// 把请求写成 JSON。
    ///
    /// # Errors
    /// 写入器出错（管道的读端没了），或者有值序列化不了。
    fn write_to(&self, out: &mut dyn Write) -> serde_json::Result<()>;
}

impl BodySource for serde_json::Value {
    fn write_to(&self, out: &mut dyn Write) -> serde_json::Result<()> {
        serde_json::to_writer(out, self)
    }
}

/// `source` 序列化之后有多少字节——一趟不分配的计数。于是流式 body 在第一个字节存在之前
/// 就有了 `Content-Length`。代价是把文本再走一遍，对这个应用最大的 body 也就几毫秒。
///
/// # Errors
/// 有值序列化不了时。
/// 序列化写盘流式附件的 48 KiB 读缓冲（3 的倍数，保证每块精确编成整组 base64）。
const FILE_STREAM_CHUNK: usize = 48 * 1024;
const STREAM_TOKEN_PREFIX: &str = "__ZEROTH_B64_";
const STREAM_TOKEN_SUFFIX: &str = "__";

static STREAM_NONCE: AtomicU64 = AtomicU64::new(1);

struct StreamEntry {
    prefix: String,
    path: PathBuf,
    bytes_len: u64,
}

struct StreamState {
    nonce: u64,
    count_only: bool,
    entries: Vec<StreamEntry>,
}

thread_local! {
    static ACTIVE_STREAM: RefCell<Option<StreamState>> = const { RefCell::new(None) };
}

fn register_stream_entry(
    mime: &str,
    path: &Path,
    bytes_len: u64,
    with_prefix: bool,
) -> Option<String> {
    ACTIVE_STREAM.with(|slot| {
        let mut guard = slot.borrow_mut();
        let state = guard.as_mut()?;
        let idx = state.entries.len();
        let prefix = if with_prefix {
            format!("data:{mime};base64,")
        } else {
            String::new()
        };
        state.entries.push(StreamEntry {
            prefix,
            path: path.to_path_buf(),
            bytes_len,
        });
        Some(format!(
            "{STREAM_TOKEN_PREFIX}{}_{idx}{STREAM_TOKEN_SUFFIX}",
            state.nonce
        ))
    })
}

struct StreamGuard {
    prev_hook: Option<AttachmentStreamHook>,
}

impl StreamGuard {
    fn enter(count_only: bool) -> Self {
        let nonce = STREAM_NONCE.fetch_add(1, Ordering::Relaxed);
        ACTIVE_STREAM.with(|slot| {
            *slot.borrow_mut() = Some(StreamState {
                nonce,
                count_only,
                entries: Vec::new(),
            });
        });
        let prev_hook = swap_attachment_stream_hook(Some(register_stream_entry));
        Self { prev_hook }
    }
}

impl Drop for StreamGuard {
    fn drop(&mut self) {
        swap_attachment_stream_hook(self.prev_hook);
        ACTIVE_STREAM.with(|slot| {
            *slot.borrow_mut() = None;
        });
    }
}

struct StreamingFormatter {
    inner: serde_json::ser::CompactFormatter,
}

impl serde_json::ser::Formatter for StreamingFormatter {
    fn write_string_fragment<W>(&mut self, writer: &mut W, fragment: &str) -> io::Result<()>
    where
        W: ?Sized + Write,
    {
        if let Some(rest) = fragment.strip_prefix(STREAM_TOKEN_PREFIX)
            && let Some(inner) = rest.strip_suffix(STREAM_TOKEN_SUFFIX)
            && let Some((nonce_str, idx_str)) = inner.split_once('_')
            && let Ok(nonce) = nonce_str.parse::<u64>()
            && let Ok(idx) = idx_str.parse::<usize>()
        {
            let matched = ACTIVE_STREAM.with(|slot| {
                let guard = slot.borrow();
                let state = guard.as_ref()?;
                if state.nonce != nonce {
                    return None;
                }
                let entry = state.entries.get(idx)?;
                Some((
                    state.count_only,
                    entry.prefix.clone(),
                    entry.path.clone(),
                    entry.bytes_len,
                ))
            });
            if let Some((count_only, prefix, path, bytes_len)) = matched {
                if count_only {
                    let encoded = usize::try_from(bytes_len.div_ceil(3).saturating_mul(4))
                        .unwrap_or(usize::MAX);
                    let total = prefix.len().saturating_add(encoded);
                    let zeros = [0u8; 4096];
                    let mut left = total;
                    while left > 0 {
                        let n = left.min(zeros.len());
                        writer.write_all(&zeros[..n])?;
                        left -= n;
                    }
                    return Ok(());
                }
                writer.write_all(prefix.as_bytes())?;
                let file = File::open(&path)?;
                let mut reader = BufReader::new(file);
                let mut raw = vec![0u8; FILE_STREAM_CHUNK];
                let mut encoded = String::with_capacity((FILE_STREAM_CHUNK / 3) * 4);
                loop {
                    let mut filled = 0;
                    while filled < raw.len() {
                        match reader.read(&mut raw[filled..])? {
                            0 => break,
                            n => filled += n,
                        }
                    }
                    if filled > 0 {
                        encoded.clear();
                        base64_encode_into(&raw[..filled], &mut encoded);
                        writer.write_all(encoded.as_bytes())?;
                    }
                    if filled < raw.len() {
                        break;
                    }
                }
                return Ok(());
            }
        }
        self.inner.write_string_fragment(writer, fragment)
    }
}

/// 在已激活流式附件作用域时通过 [`StreamingFormatter`] 写出 JSON（按 48 KiB
/// 磁盘分块直出 base64），否则退回普通 `serde_json::to_writer`。
pub fn write_json_streaming<T: serde::Serialize + ?Sized>(
    out: &mut dyn Write,
    value: &T,
) -> serde_json::Result<()> {
    let active = ACTIVE_STREAM.with(|slot| slot.borrow().is_some());
    if !active {
        return serde_json::to_writer(out, value);
    }
    let mut ser = serde_json::Serializer::with_formatter(
        out,
        StreamingFormatter {
            inner: serde_json::ser::CompactFormatter,
        },
    );
    value.serialize(&mut ser)
}

pub fn serialized_len(source: &impl BodySource) -> Result<usize> {
    /// 只记账、不存字节的写入器。
    struct Counter(usize);
    impl Write for Counter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0 += buf.len();
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let _guard = StreamGuard::enter(true);
    let mut counter = Counter(0);
    source
        .write_to(&mut counter)
        .map_err(|e| LlmError::Http(format!("could not encode the request: {e}")))?;
    Ok(counter.0)
}

/// 流式 body 一次在途多少字节：序列化线程交出的一块，乘以管道的深度。无论 body 多重，
/// 都是几十 KB。
pub const BODY_CHUNK_BYTES: usize = 64 * 1024;

/// 管道在传输层跟上之前能装几块。
const BODY_PIPE_DEPTH: usize = 4;

/// 把 `source` **边上传边序列化**：JSON 由它自己的线程写进一个 [`BODY_CHUNK_BYTES`] 大小的
/// 有界管道，传输层抽的 [`BodyReader`] 从另一头取。整个 body 哪儿都不存在，于是一个带图的
/// 请求每轮只花几十 KB，而不是再来一张图（`docs/architecture/memory.md`）。字节数来自先跑的
/// 那趟计数（[`serialized_len`]），所以请求和缓冲形态一样是 `Content-Length` 定长的。
///
/// 读端提前被丢掉——一个 Esc 结束了传输——管道就断了，序列化线程在下一次写时自然结束。
///
/// # Errors
/// 有值序列化不了（计数那一趟先发现）。
pub fn streamed_request(source: impl BodySource) -> Result<(BodyReader, u64)> {
    let len = serialized_len(&source)?;
    let (tx, rx) = sync_channel(BODY_PIPE_DEPTH);
    std::thread::spawn(move || {
        let _guard = StreamGuard::enter(false);
        let mut writer = PipeWriter {
            tx,
            buf: Vec::with_capacity(BODY_CHUNK_BYTES),
        };
        if source.write_to(&mut writer).is_ok() {
            let _ = writer.flush();
        }
    });
    Ok((
        BodyReader {
            rx,
            current: Vec::new(),
            pos: 0,
        },
        len as u64,
    ))
}

/// 序列化那一端的管道写口：攒满一块就交出去。
struct PipeWriter {
    tx: SyncSender<Vec<u8>>,
    buf: Vec<u8>,
}

impl PipeWriter {
    /// 把攒好的这一块交出去，换一块新的空缓冲。
    fn hand_over(&mut self) -> io::Result<()> {
        let chunk = std::mem::replace(&mut self.buf, Vec::with_capacity(BODY_CHUNK_BYTES));
        self.tx
            .send(chunk)
            .map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))
    }
}

impl Write for PipeWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        // 只填到一块的边界为止，于是无论序列化器一次给多长的字符串，块都不会超过
        // `BODY_CHUNK_BYTES`。
        let room = BODY_CHUNK_BYTES - self.buf.len();
        let take = bytes.len().min(room);
        self.buf.extend_from_slice(&bytes[..take]);
        if self.buf.len() >= BODY_CHUNK_BYTES {
            self.hand_over()?;
        }
        Ok(take)
    }

    fn flush(&mut self) -> io::Result<()> {
        if self.buf.is_empty() {
            return Ok(());
        }
        self.hand_over()
    }
}

/// 传输那一端的管道读口——`reqwest::blocking::Body::sized` 用它下面那些小读自己抽。
pub struct BodyReader {
    rx: Receiver<Vec<u8>>,
    current: Vec<u8>,
    /// `current` 里读到哪儿了。
    pos: usize,
}

impl Read for BodyReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.current.len() {
            // 序列化端把它的那一头丢了——写完了，或者出事了——都是 EOF。
            let Ok(next) = self.rx.recv() else {
                return Ok(0);
            };
            self.current = next;
            self.pos = 0;
        }
        let n = out.len().min(self.current.len() - self.pos);
        out[..n].copy_from_slice(&self.current[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

/// 把 `body` 里的字节全读出来——测试与探针用的那条排空。
#[must_use]
pub fn drain(mut body: BodyReader) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        match body.read(&mut buf) {
            Ok(0) | Err(_) => return out,
            Ok(n) => out.extend_from_slice(&buf[..n]),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_pipe_hands_over_bounded_chunks_and_the_declared_length() {
        // 一个跨好几块的 body：读出来的正是那份序列化，任何一次读都不跨块，而头部要用的
        // 计数对得上。
        let value = json!({"a": [1, 2, 3], "picture": "x".repeat(3 * BODY_CHUNK_BYTES + 17)});
        let expected = serde_json::to_vec(&value).unwrap();
        assert_eq!(serialized_len(&value).unwrap(), expected.len());
        let (mut body, len) = streamed_request(value).expect("能流");
        assert_eq!(len as usize, expected.len());
        let mut out = Vec::new();
        let mut buf = vec![0u8; 4 * BODY_CHUNK_BYTES];
        loop {
            match body.read(&mut buf).unwrap() {
                0 => break,
                n => {
                    assert!(n <= BODY_CHUNK_BYTES, "一次读 {n} 字节跨了块");
                    out.extend_from_slice(&buf[..n]);
                }
            }
        }
        assert_eq!(out, expected);
    }

    #[test]
    fn a_reader_dropped_early_ends_the_serializer_quietly() {
        // 一个结束传输的 Esc 丢掉它那一端的管道；序列化线程必须结束，而不是在满管道上
        // 永远等着。这里没什么可断言的，只求它能返回：卡死的写者留下的是一条停住的线程，
        // 而不是一次失败。
        let value = json!({"picture": "x".repeat(64 * BODY_CHUNK_BYTES)});
        let (body, _) = streamed_request(value).expect("能流");
        drop(body);
        std::thread::sleep(std::time::Duration::from_millis(50));
    }

    #[test]
    fn drain_reads_everything_the_pipe_carries() {
        let value = json!({"k": "v".repeat(BODY_CHUNK_BYTES * 2 + 5)});
        let (body, len) = streamed_request(value.clone()).expect("能流");
        let bytes = drain(body);
        assert_eq!(bytes, serde_json::to_vec(&value).unwrap());
        assert_eq!(len as usize, bytes.len());
    }

    #[test]
    fn a_tiny_body_is_one_short_read_not_a_block() {
        // 最小的请求不该占满一块，也不该多读一次 EOF 之外的东西。
        let (body, len) = streamed_request(json!({"model": "m"})).expect("能流");
        assert_eq!(
            len,
            serde_json::to_vec(&json!({"model": "m"})).unwrap().len() as u64
        );
        let bytes = drain(body);
        assert_eq!(bytes, serde_json::to_vec(&json!({"model": "m"})).unwrap());
        assert!(bytes.len() < BODY_CHUNK_BYTES);
    }

    #[test]
    fn a_request_that_cannot_serialize_is_refused_before_a_thread_starts() {
        // 计数那一趟先撞上它，于是没有线程被留下，也没有半个 body 上了线。
        struct Broken;
        impl BodySource for Broken {
            fn write_to(&self, out: &mut dyn Write) -> serde_json::Result<()> {
                out.write_all(b"{\"a\":").map_err(serde_json::Error::io)?;
                Err(serde_json::Error::io(io::Error::from(
                    io::ErrorKind::InvalidData,
                )))
            }
        }
        assert!(serialized_len(&Broken).is_err());
        assert!(streamed_request(Broken).is_err());
    }

    #[test]
    fn file_attachment_streams_exact_base64_in_48kib_chunks() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("shot.png");
        // 超过 48 KiB 读缓冲边界，覆盖多块拼接与非 3 整除尾块。
        let payload: Vec<u8> = (0..(48 * 1024 + 17)).map(|i| (i % 251) as u8).collect();
        std::fs::write(&path, &payload).expect("write");
        let url =
            zeroth_model::types::AttachmentUrl::from_file("image/png", path, payload.len() as u64);

        #[derive(serde::Serialize)]
        struct Req {
            url: zeroth_model::types::AttachmentUrl,
        }
        impl BodySource for Req {
            fn write_to(&self, out: &mut dyn Write) -> serde_json::Result<()> {
                write_json_streaming(out, self)
            }
        }

        let expected = serde_json::to_vec(&Req { url: url.clone() }).expect("fallback json");
        let (body, len) = streamed_request(Req { url }).expect("stream");
        let got = drain(body);
        assert_eq!(len as usize, expected.len());
        assert_eq!(got, expected);
    }
}
