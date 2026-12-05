//! 集成测试：一轮把先前粘贴的图片重新发出去的请求，除了请求体本身之外，
//! 不得让进程多占任何**图片量级**的内存。
//!
//! 附件会跟着之后的每一次请求走，而过去每一次都重新读文件、重新做 base64、
//! 把字符串复制进一棵 JSON 树、再序列化进一个按倍增扩张的 body——每轮五个
//! 图片量级的块，而且都在一个新线程上。glibc 的动态 `mmap` 阈值会把这种块
//! 放进线程 arena 的堆里，而那堆永远不缩，于是一轮落在新 arena 上，常驻集
//! 就抬升一份图片的重量。现在编码只建一次并共享，body 按引用序列化进一个
//! 只定容一次的缓冲——本测试就是守住这一点——并且 body 本身是经由一小块一
//! 小块的管道流出去的，不是拼出来的，所以连请求体都不是图片量级的块。
//!
//! 独占一个测试二进制，因为读数是进程级的；`/proc` 不在的地方直接跳过。

use std::io::{Cursor, Read};
use std::path::PathBuf;

use zeroth::context::{ContextMessage, ContextRole};
use zeroth::images::attachment_data_url;
use zeroth::llm::ModelConfig;
use zeroth::llm::backend::build_messages_for;
use zeroth::llm::openai::OpenAiClient;

/// 从 `/proc/self/status` 里取某个以 kB 计的字段；`/proc` 缺失时返回 `None`。
fn proc_kb(field: &str) -> Option<usize> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find_map(|l| l.strip_prefix(field))?;
    line.trim().trim_end_matches(" kB").trim().parse().ok()
}

/// 一条小 LCG：只往像素的低四位里加噪声，让 PNG 既不会缩成几 KB，也不会
/// 膨胀到原始大小。
struct Noise(u32);

impl Noise {
    fn next(&mut self) -> u8 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (self.0 >> 24) as u8 & 0x0f
    }
}

/// 一张截图形状的 PNG：带噪声的渐变，重量和真截图差不多。
fn screenshot_png(width: u32, height: u32) -> Vec<u8> {
    let mut noise = Noise(0x9E37_79B9);
    let image = image::RgbaImage::from_fn(width, height, |x, y| {
        let dither = noise.next();
        let red = ((x * 255) / width) as u8 ^ dither;
        let green = ((y * 255) / height) as u8 ^ dither;
        let blue = (((x + y) * 255) / (width + height)) as u8;
        image::Rgba([red, green, blue, 255])
    });
    let mut out = Cursor::new(Vec::new());
    image
        .write_to(&mut out, image::ImageFormat::Png)
        .expect("encode");
    out.into_inner()
}

/// 照后端真实的样子发一次请求：消息在本轮线程上构建，本轮的那份副本交给
/// 客户端，body 在传输线程上按 `reqwest` 那样的小块读取流出去。
fn one_request(client: &OpenAiClient, context: &[ContextMessage]) -> usize {
    let messages = build_messages_for(
        None,
        Some("You are a terminal agent."),
        "",
        context,
        attachment_data_url,
    );
    let copy = messages.to_vec();
    let (mut body, len) = client.request_stream(copy).expect("streams");

    std::thread::spawn(move || {
        let mut sink = [0u8; 8192];
        loop {
            match body.read(&mut sink) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
        }
    })
    .join()
    .expect("transport");

    len as usize
}

#[test]
fn later_turns_with_a_picture_in_context_cost_nothing_picture_sized() {
    if proc_kb("VmRSS:").is_none() {
        eprintln!("no /proc — skipping the resident-memory probe");
        return;
    }

    let dir = tempfile::tempdir().expect("tempdir");
    let path: PathBuf = dir.path().join("1.png");
    // 1440x900 在 1.5 MP 的上传上限之下，所以请求里带的就是这个文件本身——
    // 下面的 `body > picture` 因此成立。更大的图会先被缩到上限再编码，请求体
    // 反而可能小于原文件，那条断言就不再说明任何事
    // （zeroth_media::images::geometry）。
    std::fs::write(&path, screenshot_png(1440, 900)).expect("write");
    let picture = std::fs::metadata(&path).expect("stat").len() as usize;

    let mut cfg = ModelConfig::fallback();
    cfg.model = "gate-model".to_string();
    let client = OpenAiClient::new(cfg);

    let mut context = vec![ContextMessage {
        role: ContextRole::User,
        text: format!(
            "[Image #1: {}] Reply with the single word OK.",
            path.display()
        ),
        images: vec![path.clone()],
        tool_calls: Vec::new(),
        tool_call_id: None,
    }];

    // 第一轮付掉会话里唯一保留的那份编码。
    let body = {
        let client = client.clone();
        let snapshot = context.clone();
        std::thread::spawn(move || one_request(&client, &snapshot))
            .join()
            .expect("turn")
    };
    assert!(body > picture, "the body carries the picture: {body} bytes");
    let rss_after_first = proc_kb("VmRSS:").expect("rss");
    let peak_after_first = proc_kb("VmHWM:").expect("hwm");

    for n in 1..=6 {
        context.push(ContextMessage::new(ContextRole::Assistant, "OK"));
        context.push(ContextMessage::new(
            ContextRole::User,
            format!("Reply with the single word OK ({n})."),
        ));
        let client = client.clone();
        let snapshot = context.clone();
        std::thread::spawn(move || one_request(&client, &snapshot))
            .join()
            .expect("turn");
    }

    let rss_growth = proc_kb("VmRSS:")
        .expect("rss")
        .saturating_sub(rss_after_first)
        * 1024;
    let peak_growth = proc_kb("VmHWM:")
        .expect("hwm")
        .saturating_sub(peak_after_first)
        * 1024;
    // 共享编码之后，后续每一轮只该多出消息列表的指针级开销。
    let slack = 2 * 1024 * 1024;
    assert!(
        rss_growth < slack,
        "six follow-up turns grew the resident set by {rss_growth} bytes against a \
         {picture}-byte picture — a turn is allocating picture-sized blocks again"
    );
    assert!(
        peak_growth < slack,
        "six follow-up turns raised the peak by {peak_growth} bytes: a later turn is \
         costing more than the first"
    );
}
