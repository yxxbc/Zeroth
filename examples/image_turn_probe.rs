//! 量「一轮对话」在有粘贴图片常驻上下文时给进程带来的内存开销（不属于应用
//! 本体；见 `docs/architecture/memory.md`）。
//!
//! 每次请求都要重发整段上下文，所以粘贴过一次的附件会跟着后面每一轮走：后端
//! 线程把它编码成 `data:` URL，载荷构造器把它拷进请求，请求体再整体序列化后
//! 交给传输线程——每轮好几次图片大小的分配，而且每轮都起新线程。本探针不联网
//! 地跑这条请求路径，一轮一轮地打印常驻内存：每轮都留下的残渣表现为 `RSS`
//! 一列节节高，一次性的尖峰则表现为 `RSS` 平、`peak` 高。
//!
//! 跑法：`cargo run --release --example image_turn_probe [WxH] [turns] [rounds]`
//!
//! `WxH` 是本次现造的截图尺寸 PNG（默认 1920x1200，渐变叠加逐像素噪声，压
//! 缩后体积与真截图相当）；`turns` 是带着粘贴内容那一轮之后还发几轮；
//! `rounds` 是每轮发几次请求（一轮里调工具就会多打一轮）。`--stage
//! encode|messages|payload|body` 让链路提前停下，好把开销归到某一段
//! （`payload` 造的是测试读的那棵 JSON 树而不是请求体，用来看这棵树的代价）。
//!
//! 报表只在 Linux 上有效（读 `/proc/self/status`），别处数字是 0。

use std::io::Read;
use std::path::PathBuf;

use zeroth::context::{ContextMessage, ContextRole};
use zeroth::images::attachment_data_url;
use zeroth::llm::ModelConfig;
use zeroth::llm::backend::build_messages_for;
use zeroth::llm::openai::OpenAiClient;

/// 读 `/proc/self/status` 里的一个 KiB 字段。
fn proc_kb(field: &str) -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    status
        .lines()
        .find(|line| line.starts_with(field))?
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()
}

/// KiB → MB。
fn mib(kb: u64) -> f64 {
    kb as f64 / 1024.0
}

/// 打印此刻的常驻内存与峰值。
fn report(label: &str) {
    let rss = proc_kb("VmRSS:").unwrap_or(0);
    let peak = proc_kb("VmHWM:").unwrap_or(0);
    println!(
        "{label:<20} RSS {:>6.1} MB   peak {:>6.1} MB",
        mib(rss),
        mib(peak)
    );
}

/// xorshift32 走一步，取低 5 位当噪声：逐像素都不同，PNG 就压不干净。
fn noise(state: &mut u32) -> u8 {
    *state ^= *state << 13;
    *state ^= *state >> 17;
    *state ^= *state << 5;
    (*state & 0x1F) as u8
}

/// `clipboard_owner` 端上来的那种图：渐变叠加逐像素噪声，快速压缩编码，
/// 体积与一张真截图相当。
fn screenshot_png(width: u32, height: u32) -> Vec<u8> {
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    let mut state: u32 = 0x9E37_79B9;
    for y in 0..height {
        for x in 0..width {
            let grain = noise(&mut state);
            let across = (x * 255 / width.max(1)) as u8;
            let down = (y * 255 / height.max(1)) as u8;
            rgba.extend_from_slice(&[
                across.saturating_add(grain),
                down.saturating_add(grain),
                200u8.saturating_sub(across).saturating_add(grain),
                255,
            ]);
        }
    }
    encode_png(&rgba, width, height)
}

/// 把 RGBA 像素压成 PNG。
fn encode_png(rgba: &[u8], width: u32, height: u32) -> Vec<u8> {
    let mut png = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut png, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder.write_header().expect("a PNG header");
        writer.write_image_data(rgba).expect("the picture");
    }
    png
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Stage {
    Encode,
    Messages,
    Payload,
    Body,
    Full,
}

/// 按 `reqwest` 那种小块把请求体读完，模拟传输线程的读取。
fn drain(mut body: impl Read) {
    let mut buf = [0u8; 8192];
    while let Ok(n) = body.read(&mut buf) {
        if n == 0 {
            break;
        }
    }
}

/// 一次请求，跟后端的做法一致：消息在当轮线程上拼好，这一轮的副本交给
/// client，请求体在传输线程上按小块流出去。
fn round(client: &OpenAiClient, context: &[ContextMessage], stage: Stage) {
    if stage == Stage::Encode {
        for message in context {
            for image in &message.images {
                std::hint::black_box(attachment_data_url(image));
            }
        }
        return;
    }

    let tree = build_messages_for(
        None,
        Some("You are a terminal agent."),
        "",
        context,
        attachment_data_url,
    );
    if stage == Stage::Messages {
        return;
    }

    // `stream_chat` 按值收消息：agent 循环每轮都递过去自己的一份拷贝。
    let handed = tree.to_vec();
    if stage == Stage::Payload {
        // 测试读的那棵树——现在上线走的不是它。
        std::hint::black_box(client.build_payload(&handed));
        return;
    }

    let (body, _) = client.request_stream(handed).expect("streams");
    if stage == Stage::Body {
        drain(body);
        return;
    }
    std::thread::spawn(move || drain(body))
        .join()
        .expect("transport");
}

/// 从参数里摘出 `--stage X`；没写就是跑完整条链路。
fn take_stage(args: &mut Vec<String>) -> Stage {
    let Some(at) = args.iter().position(|a| a == "--stage") else {
        return Stage::Full;
    };
    args.remove(at);
    match args.remove(at).as_str() {
        "encode" => Stage::Encode,
        "messages" => Stage::Messages,
        "payload" => Stage::Payload,
        "body" => Stage::Body,
        other => panic!("unknown stage {other}"),
    }
}

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let stage = take_stage(&mut args);

    let size = args
        .first()
        .cloned()
        .unwrap_or_else(|| "1920x1200".to_string());
    let (w, h) = size.split_once('x').expect("WxH");
    let (width, height): (u32, u32) = (w.parse().expect("width"), h.parse().expect("height"));
    let turns: usize = args.get(1).and_then(|a| a.parse().ok()).unwrap_or(6);
    let rounds: usize = args.get(2).and_then(|a| a.parse().ok()).unwrap_or(1);

    let dir = tempfile::tempdir().expect("tempdir");
    let path: PathBuf = dir.path().join("1.png");
    std::fs::write(&path, screenshot_png(width, height)).expect("write");
    let bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    println!(
        "picture {width}x{height} ({:.1} MB on disk), {turns} follow-up turns × {rounds} round(s)",
        bytes as f64 / (1024.0 * 1024.0)
    );

    let mut cfg = ModelConfig::fallback();
    cfg.model = "probe-model".to_string();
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
    report("startup");

    for turn in 0..=turns {
        let snapshot = context.clone();
        let client = client.clone();
        // 一轮跑在自己的线程上，跟后端一样。
        std::thread::spawn(move || {
            for _ in 0..rounds {
                round(&client, &snapshot, stage);
            }
        })
        .join()
        .expect("turn");
        report(&match turn {
            0 => "send image".to_string(),
            n => format!("followup {n}"),
        });
        context.push(ContextMessage::new(ContextRole::Assistant, "OK"));
        context.push(ContextMessage::new(
            ContextRole::User,
            format!("Reply with the single word OK ({}).", turn + 1),
        ));
    }
}
