use super::*;
use std::path::Path;
use std::time::{Duration, Instant};
use zeroth_tools::TOOL_OUTPUT_MAX_BYTES;
use zeroth_tools_memory::run_remember;

fn call(name: &str, args: &str) -> ToolCallRequest {
    ToolCallRequest {
        id: "c".to_string(),
        name: name.to_string(),
        arguments: args.to_string(),
    }
}

fn exec(name: &str, args: &str) -> ToolOutcome {
    RealToolExecutor::new().execute(&call(name, args), &CancelToken::new(), &mut |_| {})
}

/// TUI 所保持的一个运行中单元格：一个 `ToolScreen` 已定格的文本被追加，
/// 其活动行替换掉最后几行（`App::push_tool_screen`），它经过的每个状态
/// 都保留为一帧。
#[derive(Default)]
struct LiveCell {
    view: String,
    live_len: usize,
    frames: Vec<String>,
}

impl LiveCell {
    fn take(&mut self, progress: ToolProgress<'_>) {
        match progress {
            ToolProgress::Screen { settled, live } => {
                self.live_len = zeroth_model::tools::apply_tool_screen(
                    &mut self.view,
                    self.live_len,
                    settled,
                    live,
                );
            }
            ToolProgress::Title(_) => return,
        }
        self.frames.push(self.view.clone());
    }
}

#[test]
fn a_plain_commands_progress_bar_reaches_the_model_once() {
    // curl 的进度表、tqdm、ffmpeg：管道上用 `\r` 绘制的帧。模型读到的是
    // 终端会显示的那一行——它的最后一帧——运行中的单元格则原地重绘它
    // (docs/tools/interactive-shell.md)。
    let command = r"printf 'fetching\n'; for p in 10 40 70 100; do printf '\r%3d%%' $p; sleep 0.15; done; printf '\n'";
    let mut cell = LiveCell::default();
    let out = RealToolExecutor::new().execute(
        &call(
            "bash",
            &serde_json::json!({ "command": command }).to_string(),
        ),
        &CancelToken::new(),
        &mut |progress| cell.take(progress),
    );
    assert_eq!(out.output, "Exit code: 0\nfetching\n100%\n");
    assert!(
        cell.frames.iter().any(|frame| frame == "fetching\n 40%"),
        "the bar streamed as it moved: {:?}",
        cell.frames
    );
    assert!(
        cell.frames
            .iter()
            .all(|frame| frame.matches('%').count() <= 1),
        "one row per bar: {:?}",
        cell.frames
    );
}

#[test]
fn a_plain_commands_redraw_written_in_pieces_never_reaches_the_cell_half_drawn() {
    // 管道上的一个旋转指示器，npm 的做法：每一帧先移动列、再擦除，然后
    // 写入字形，分几次写出。恰在擦除落下时采样——也就是让更新到期的那次
    // 读取——单元格会一帧接一帧地显示空白行而不是旋转指示器；于是改为
    // 在帧与帧之间的停顿处采样（`pty::pace`）。
    //
    // 这些片段相隔一毫秒，靠忙等而非睡眠消耗：睡眠会在调度器重新调度它时
    // 结束，而在负载高的运行器上——整套测试跑在 macOS 的三个核上——
    // 它经过 pacer 稳定期的频率高到每次都把一帧劈开。被帧间的睡眠唤醒
    // 时，程序在一个时间片里画完整帧，而一毫秒仍远长于一次读取，所以
    // 片段依旧分开到达。
    let python = std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join("python3").is_file()));
    if !python {
        eprintln!("skipped: no python3");
        return;
    }
    let command = r#"python3 -c 'import os, time
os.write(1, b"installing\n")
for glyph in "abcdefghijkl":
    os.write(1, b"\x1b[1G\x1b[0K")
    apart = time.perf_counter() + 0.001
    while time.perf_counter() < apart:
        pass
    os.write(1, glyph.encode())
    time.sleep(0.06)
os.write(1, b"\n")'"#;
    let mut cell = LiveCell::default();
    let out = RealToolExecutor::new().execute(
        &call(
            "bash",
            &serde_json::json!({ "command": command }).to_string(),
        ),
        &CancelToken::new(),
        &mut |progress| cell.take(progress),
    );
    assert_eq!(out.output, "Exit code: 0\ninstalling\nl\n");
    // 除已定格的最后一帧外的每个视图：旋转指示器所在的那一行在转动。
    let turning: Vec<&String> = cell
        .frames
        .iter()
        .filter(|frame| frame.as_str() != "installing\nl\n")
        .collect();
    assert!(
        turning.len() >= 5,
        "it streamed as the spinner turned: {:?}",
        cell.frames
    );
    assert!(
        turning.iter().all(|frame| frame
            .strip_prefix("installing\n")
            .is_some_and(|glyph| glyph.chars().count() == 1)),
        "a frame reached the cell half drawn: {:?}",
        cell.frames
    );
}

#[test]
fn a_plain_commands_escapes_never_reach_the_model_but_its_tabs_do() {
    let command = r"printf '\033[1;31merror\033[0m: bad\n\tindented  \n'";
    let out = exec(
        "bash",
        &serde_json::json!({ "command": command }).to_string(),
    );
    assert_eq!(out.output, "Exit code: 0\nerror: bad\n\tindented  \n");
}

#[test]
fn a_plain_commands_long_output_keeps_both_ends_and_says_so() {
    // 只保留开头会丢掉构建的总结，而且它在行中间戛然而止，对模型
    // 一声不吭 (docs/tools/bash-tools.md)。
    let out = exec("bash", r#"{"command":"seq 1 30000"}"#);
    assert!(out.ok, "{}", &out.output[..200]);
    assert!(out.output.starts_with("Exit code: 0\n1\n2\n3\n"));
    assert!(
        out.output.contains(" lines omitted]\n"),
        "the cut is marked: {}",
        &out.output[out.output.len() / 4..out.output.len() / 4 + 200]
    );
    assert!(out.output.ends_with("\n29999\n30000\n"));
    assert!(
        !out.truncated,
        "the marker is in the text, not a trailing `…`"
    );
}

#[test]
fn bash_streams_its_output_to_the_sink() {
    // 实时输出接收器在命令运行时就接收它的输出；到 execute 返回时，
    // 它已经看到了全部输出，而带框的最终结果仍然携带同样的正文
    // (docs/ui/tool-streaming.md)。
    let mut cell = LiveCell::default();
    let out = RealToolExecutor::new().execute(
        &call("bash", r#"{"command":"printf 'a\nb\nc\n'"}"#),
        &CancelToken::new(),
        &mut |progress| cell.take(progress),
    );
    assert!(out.ok, "got {}", out.output);
    assert_eq!(
        cell.view, "a\nb\nc\n",
        "the sink tails the full output as complete lines"
    );
    assert!(
        out.output.contains("a\nb\nc"),
        "the framed final still carries the body: {}",
        out.output
    );
}

#[test]
fn bash_streams_a_trailing_line_without_a_newline() {
    // 末尾没有 '\n' 的最后一行仍会在结束时向接收器刷新一次
    // （在 ToolEnd 覆盖之前），因此接收器能看到全部内容。
    let mut cell = LiveCell::default();
    let out = RealToolExecutor::new().execute(
        &call("bash", r#"{"command":"printf 'x\ny'"}"#),
        &CancelToken::new(),
        &mut |progress| cell.take(progress),
    );
    assert!(out.ok, "got {}", out.output);
    assert_eq!(
        cell.view, "x\ny",
        "the partial trailing line is flushed too"
    );
}

#[test]
fn bash_survives_a_stale_detach_helper() {
    // 这个辅助程序只是回退层级（`subprocess::tiers`），并非唯一路径：
    // 只要存在 `setsid` 二进制，整条链就永远用不到它；即便辅助程序路径
    // 已不存在（TUI 二进制在会话中途被替换或删除），也不能让工具失败——
    // 无论哪种情况，链都会落到一个可用的层级上。真正辅助程序的行为
    // （setsid → 无控制终端，然后 exec `sh -c`）由针对已构建二进制的
    // tests/detached_exec.rs 和 smoke 覆盖。
    let out = RealToolExecutor::new()
        .with_detach_helper(Some(temp_path("no-such-helper")))
        .execute(
            &call("bash", r#"{"command":"echo hi"}"#),
            &CancelToken::new(),
            &mut |_| {},
        );
    assert!(out.ok, "the chain survives a stale helper: {}", out.output);
    assert!(out.output.contains("hi"), "got {}", out.output);
}

#[test]
fn bash_runs_a_command_and_frames_the_exit_code() {
    let out = exec("bash", r#"{"command":"echo hello"}"#);
    assert!(out.ok);
    assert!(out.output.starts_with("Exit code: 0"), "got {}", out.output);
    assert!(out.output.contains("hello"));
    // ……以及作为数据，供 rollout 使用 (docs/state/rollout-records.md)。
    assert_eq!(out.exit_code, Some(0));
}

#[test]
fn bash_reports_a_nonzero_exit_as_a_failure() {
    let out = exec("bash", r#"{"command":"exit 3"}"#);
    assert!(!out.ok);
    assert!(out.output.contains("Exit code: 3"));
    assert_eq!(out.exit_code, Some(3));
    // 普通失败：循环的默认种类就能涵盖它。
    assert_eq!(out.error_kind, None);
}

#[test]
fn bash_merges_stderr_into_the_output() {
    let out = exec("bash", r#"{"command":"echo oops 1>&2"}"#);
    assert!(out.output.contains("oops"));
}

#[test]
fn bash_times_out_a_slow_command() {
    // 这是当前 schema 的写法——下面的同类测试仍覆盖着
    // `timeout_ms` 别名。
    let out = exec("bash", r#"{"command":"sleep 5","timeout":150}"#);
    assert!(!out.ok);
    assert!(out.output.contains("timed out"), "got {}", out.output);
    // 是停止，不是退出：有原因但没有退出码。
    assert_eq!(out.error_kind, Some(crate::stream::ToolErrorKind::TimedOut));
    assert_eq!(out.exit_code, None);
}

#[test]
fn bash_does_not_hang_on_a_backgrounded_grandchild() {
    // `sleep 10 &` 让 `sh` 把 `sleep` 派生到后台并立刻以 0 退出。
    // `sleep` 继承了 stdout/stderr 管道，所以 read_capped 永远看不到
    // EOF——等待读取线程结束会阻塞约 10 秒（超时被破解）。杀掉整个进程组
    // 会回收掉这个掉队进程，于是调用迅速返回。断言它在 10 秒的掉队进程
    // 远未结束前就完成。
    let start = std::time::Instant::now();
    let out = exec("bash", r#"{"command":"sleep 10 &","timeout_ms":30000}"#);
    let elapsed = start.elapsed();
    assert!(
        elapsed < std::time::Duration::from_secs(5),
        "run_bash returned in {elapsed:?} — a backgrounded grandchild made it hang"
    );
    assert!(out.ok, "the command itself exits 0");
}

#[test]
fn bash_timeout_is_honoured_even_when_a_child_survives() {
    // 一个前台的长命令，由 `sh` 派生（而非 exec）：超时时只杀 `sh`
    // 会让持有管道的子进程变成孤儿，join 就得等它自行结束。进程组杀掉
    // 必须让超时及时生效。
    let start = std::time::Instant::now();
    let out = exec(
        "bash",
        r#"{"command":"(sleep 10 & wait)","timeout_ms":300}"#,
    );
    let elapsed = start.elapsed();
    assert!(!out.ok);
    assert!(out.output.contains("timed out"), "got {}", out.output);
    assert!(
        elapsed < std::time::Duration::from_secs(5),
        "the timeout took {elapsed:?} — a surviving child defeated it"
    );
}

#[test]
fn read_refuses_credential_store_files() {
    let dir = tempfile::tempdir().unwrap();
    for name in [
        ".env",
        zeroth_model::secrets::SECRETS_FILE_NAME,
        "mcp-auth.json",
    ] {
        let path = dir.path().join(name);
        std::fs::write(&path, "private-token-value").unwrap();
        let args = format!(r#"{{"path":"{}"}}"#, path.display());
        let out = zeroth_tools_file::run_read_with_home(&args, None, Some(dir.path()));
        assert!(!out.ok, "{name} should be refused");
        assert!(out.output.contains("credential store"), "{}", out.output);
        assert!(
            !out.output.contains("private-token-value"),
            "{}",
            out.output
        );
    }

    #[cfg(unix)]
    {
        let protected = dir.path().join("mcp-auth.json");
        let alias = dir.path().join("alias.json");
        std::os::unix::fs::symlink(&protected, &alias).unwrap();
        let args = format!(r#"{{"path":"{}"}}"#, alias.display());
        let out = zeroth_tools_file::run_read_with_home(&args, None, Some(dir.path()));
        assert!(!out.ok, "a symlink must not bypass the credential boundary");
    }
}

#[test]
fn read_returns_numbered_lines() {
    let path = temp_path("read.txt");
    std::fs::write(&path, "alpha\nbeta\n").unwrap();
    let out = exec("read", &format!(r#"{{"path":"{}"}}"#, path.display()));
    std::fs::remove_file(&path).ok();
    assert!(out.ok);
    assert!(out.output.contains("1 alpha"), "got {}", out.output);
    assert!(out.output.contains("2 beta"));
}

// ===== 图片读取 (docs/tools/tools.md) =====

#[test]
fn read_of_a_png_attaches_the_image() {
    let path = temp_path("read-image.png");
    image::RgbaImage::from_pixel(3, 2, image::Rgba([220, 20, 20, 255]))
        .save_with_format(&path, image::ImageFormat::Png)
        .unwrap();
    let out = exec("read", &format!(r#"{{"path":"{}"}}"#, path.display()));
    std::fs::remove_file(&path).ok();
    assert!(out.ok, "got {}", out.output);
    assert!(
        out.output.starts_with("Read image "),
        "the marker head leads: {}",
        out.output
    );
    assert!(out.output.contains("PNG"), "sniffed format: {}", out.output);
    assert!(out.output.contains("3x2"), "dimensions: {}", out.output);
    // 简洁，builtin 风格：一行事实，路径留给
    // `● Read({path})` 标题和随后的 `[image]` 说明。
    assert_eq!(
        out.output.lines().count(),
        1,
        "one concise line: {}",
        out.output
    );
    assert!(
        !out.output.contains(&path.display().to_string()),
        "the path never repeats in the fact line: {}",
        out.output
    );
    let url = out.image.expect("the data: URL rides beside the text");
    assert!(
        url.to_data_url().starts_with("data:image/png;base64,"),
        "got {url}"
    );
    assert!(
        !out.output.contains("base64"),
        "the URL never pollutes the text output: {}",
        out.output
    );
}

#[cfg(feature = "images")]
#[test]
fn an_image_read_tells_the_renderer_its_picture_is_there() {
    // 恢复的会话可能发现正是这个路径缺失了——比如 `/tmp` 下的一张截图
    // 被重启清掉了——agent 再次生成并读取它时，必须重新绘制，而不是
    // 继承旧的判定结果（`docs/ui/images.md`，*A picture whose file is gone*）。
    let path = temp_path("read-image-seen-again.png");
    let name = path.to_str().unwrap().to_string();
    zeroth_media::images::remember_missing(&name);
    image::RgbaImage::from_pixel(3, 2, image::Rgba([220, 20, 20, 255]))
        .save_with_format(&path, image::ImageFormat::Png)
        .unwrap();
    let out = exec("read", &format!(r#"{{"path":"{name}"}}"#));
    std::fs::remove_file(&path).ok();
    assert!(out.ok, "got {}", out.output);
    assert!(
        !zeroth_media::images::known_missing(&name),
        "the read saw the picture"
    );
    assert_eq!(zeroth_media::images::known_size(&name), Some((3, 2)));
}

#[cfg(feature = "images")]
#[test]
fn read_image_mime_follows_the_sniffed_content_not_the_extension() {
    // 扩展名误标为 .png 的 JPEG 字节：data: URL 必须写成 image/jpeg，
    // 否则 provider 会解出乱码。
    let path = temp_path("read-image-mislabeled.png");
    image::RgbImage::from_pixel(2, 2, image::Rgb([1, 2, 3]))
        .save_with_format(&path, image::ImageFormat::Jpeg)
        .unwrap();
    let out = exec("read", &format!(r#"{{"path":"{}"}}"#, path.display()));
    std::fs::remove_file(&path).ok();
    assert!(out.ok, "got {}", out.output);
    assert!(out.output.contains("JPEG"), "got {}", out.output);
    let url = out.image.expect("attached");
    assert!(
        url.to_data_url().starts_with("data:image/jpeg;base64,"),
        "got {url}"
    );
}

#[test]
fn read_of_a_misnamed_non_image_is_a_recoverable_error() {
    let path = temp_path("read-not-an-image.png");
    std::fs::write(&path, "just text pretending to be pixels").unwrap();
    let out = exec("read", &format!(r#"{{"path":"{}"}}"#, path.display()));
    std::fs::remove_file(&path).ok();
    assert!(!out.ok, "got {}", out.output);
    assert!(out.image.is_none());
    assert!(
        out.output.contains("not"),
        "the model learns the file isn't an image: {}",
        out.output
    );
}

#[test]
fn streamed_read_caps_one_enormous_line_without_holding_it() {
    let path = temp_path("read-one-huge-line.txt");
    let mut content = "x".repeat(2 * TOOL_OUTPUT_MAX_BYTES);
    content.push_str("\nshort\n");
    std::fs::write(&path, content).unwrap();
    let out = exec(
        "read",
        &format!(r#"{{"path":"{}","limit":2}}"#, path.display()),
    );
    std::fs::remove_file(&path).ok();
    assert!(out.ok, "{}", out.output);
    assert!(out.truncated, "the over-cap line reports truncation");
    assert!(
        out.output.len() <= TOOL_OUTPUT_MAX_BYTES,
        "the result is capped: {} bytes",
        out.output.len()
    );
}

#[test]
fn streamed_read_matches_format_read_for_windows_and_crlf() {
    let path = temp_path("read-window.txt");
    let content = "a\nb\nc\nd\ne";
    std::fs::write(&path, content).unwrap();
    let read = |args: &str| exec("read", &format!(r#"{{"path":"{}"{args}}}"#, path.display()));
    assert_eq!(
        read("").output,
        zeroth_tools::format_read(content, None, None)
    );
    assert_eq!(
        read(r#","offset":2,"limit":2"#).output,
        zeroth_tools::format_read(content, Some(2), Some(2))
    );
    assert_eq!(
        read(r#","offset":5"#).output,
        zeroth_tools::format_read(content, Some(5), None)
    );
    assert_eq!(
        read(r#","offset":9"#).output,
        zeroth_tools::format_read(content, Some(9), None)
    );
    let crlf = "a\r\nb\r\nc";
    std::fs::write(&path, crlf).unwrap();
    assert_eq!(
        read(r#","offset":2"#).output,
        zeroth_tools::format_read(crlf, Some(2), None)
    );
    std::fs::remove_file(&path).ok();
}

#[test]
fn read_refuses_an_image_past_the_source_cap_before_loading_it() {
    let path = temp_path("read-image-source-huge.png");
    let file = std::fs::File::create(&path).expect("create");
    file.set_len(zeroth_tools::READ_IMAGE_SOURCE_MAX_BYTES as u64 + 1)
        .expect("sparse length");
    drop(file);
    let out = exec("read", &format!(r#"{{"path":"{}"}}"#, path.display()));
    std::fs::remove_file(&path).ok();
    assert!(!out.ok, "got {}", out.output);
    assert!(out.image.is_none());
    assert!(
        out.output.contains("too large to read"),
        "the cap is named before the sniff: {}",
        out.output
    );
}

#[test]
fn an_oversized_file_that_is_not_an_image_says_exactly_that() {
    // 几兆字节的零，文件名叫 `.png`。嗅探现在先于大小检查运行——
    // 自动缩放能救回一张过大的*图片*，所以"太大"会是个错误的第一答案——
    // 而这个文件实际上根本不是图片。
    let path = temp_path("read-image-huge.png");
    std::fs::write(&path, vec![0u8; zeroth_tools::READ_IMAGE_MAX_BYTES + 1]).unwrap();
    let out = exec("read", &format!(r#"{{"path":"{}"}}"#, path.display()));
    std::fs::remove_file(&path).ok();
    assert!(!out.ok, "got {}", out.output);
    assert!(out.image.is_none());
    assert!(
        out.output.contains("not a supported image"),
        "the model learns what is actually wrong: {}",
        out.output
    );
}

#[cfg(feature = "images")]
#[test]
fn an_image_past_the_resize_cap_is_downscaled_not_refused() {
    // `/settings` 中的 **Auto-resize images**，默认开启：文件保留自己的
    // 尺寸（单元格画的就是它），而事实行先写原始尺寸，再写上传后的尺寸
    // （`docs/ui/images.md`）。
    let path = temp_path("read-image-big.png");
    image::RgbImage::from_pixel(3000, 2000, image::Rgb([10, 120, 220]))
        .save_with_format(&path, image::ImageFormat::Png)
        .unwrap();
    let out = exec("read", &format!(r#"{{"path":"{}"}}"#, path.display()));
    std::fs::remove_file(&path).ok();
    assert!(out.ok, "got {}", out.output);
    assert!(
        out.output.starts_with("Read image (PNG, 3000x2000,"),
        "the file's own facts lead: {}",
        out.output
    );
    // 两个上限同时管着：边长 2000 会给出 2000×1333，但那仍是 266 万像素，
    // 越过 1.5 MP 的面积上限，所以按面积缩到 1500×1000
    // （zeroth_media::images::geometry）。
    assert!(
        out.output.contains("sent resized to 1500x1000"),
        "and the uploaded size is named: {}",
        out.output
    );
    assert_eq!(
        zeroth_media::images::read_image_size(&out.output),
        Some((3000, 2000)),
        "the renderer still reads the size of the file it will draw"
    );
    assert!(out.image.is_some(), "the pixels still ride along");
}

#[test]
fn an_image_read_on_a_known_non_vision_model_is_a_recoverable_error() {
    // 模型的 /v1/models 记录说"不支持图片输入"：仍然附加图片会让
    // provider 整个回合失败（OpenRouter 会 404 "No endpoints found that
    // support image input"），因此这次读取解析为模型能读到并据此处理的
    // 错误。
    let path = temp_path("read-image-no-vision.png");
    image::RgbaImage::from_pixel(2, 2, image::Rgba([1, 2, 3, 255]))
        .save_with_format(&path, image::ImageFormat::Png)
        .unwrap();
    let out = RealToolExecutor::new().with_vision(Some(false)).execute(
        &call("read", &format!(r#"{{"path":"{}"}}"#, path.display())),
        &CancelToken::new(),
        &mut |_| {},
    );
    std::fs::remove_file(&path).ok();
    assert!(!out.ok, "got {}", out.output);
    assert!(out.image.is_none(), "nothing is attached");
    assert!(
        out.output.contains("does not support image input"),
        "the model learns why: {}",
        out.output
    );
    assert!(
        out.output.contains("/model"),
        "and how the user could fix it: {}",
        out.output
    );
}

#[test]
fn vision_true_or_unknown_still_attaches_and_text_reads_ignore_the_gate() {
    let path = temp_path("read-image-vision-ok.png");
    image::RgbaImage::from_pixel(2, 2, image::Rgba([9, 9, 9, 255]))
        .save_with_format(&path, image::ImageFormat::Png)
        .unwrap();
    for vision in [Some(true), None] {
        let out = RealToolExecutor::new().with_vision(vision).execute(
            &call("read", &format!(r#"{{"path":"{}"}}"#, path.display())),
            &CancelToken::new(),
            &mut |_| {},
        );
        assert!(out.ok, "vision {vision:?}: {}", out.output);
        assert!(out.image.is_some(), "vision {vision:?} attaches");
    }
    std::fs::remove_file(&path).ok();
    // 这道门控从不作用于文本读取。
    let text = temp_path("read-text-no-vision.txt");
    std::fs::write(&text, "alpha\n").unwrap();
    let out = RealToolExecutor::new().with_vision(Some(false)).execute(
        &call("read", &format!(r#"{{"path":"{}"}}"#, text.display())),
        &CancelToken::new(),
        &mut |_| {},
    );
    std::fs::remove_file(&text).ok();
    assert!(out.ok, "got {}", out.output);
    assert!(out.output.contains("1 alpha"));
}

#[test]
fn a_text_read_carries_no_image() {
    let path = temp_path("read-plain.txt");
    std::fs::write(&path, "alpha\n").unwrap();
    let out = exec("read", &format!(r#"{{"path":"{}"}}"#, path.display()));
    std::fs::remove_file(&path).ok();
    assert!(out.ok);
    assert!(out.image.is_none(), "text reads stay text-only");
}

#[test]
fn read_of_a_missing_file_is_a_recoverable_error() {
    let out = exec("read", r#"{"path":"/definitely/not/here.txt"}"#);
    assert!(!out.ok);
    assert!(out.output.contains("could not read"));
}

/// 头部所预期的显示路径——即 `describe_change` 推导出的同一种
/// cwd 相对形式，它基于测试进程的 cwd 计算，因此无论临时目录
/// 位于何处，断言都成立。
fn shown(path: &Path) -> String {
    zeroth_tools::display_path(
        &path.display().to_string(),
        &std::env::current_dir().unwrap(),
    )
}

#[test]
fn a_failed_replacement_keeps_the_original_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("important.txt");
    std::fs::write(&path, "original complete contents").unwrap();
    let failure = zeroth_tools_file::replace_atomically_with(&path, |file| {
        std::io::Write::write_all(file, b"partial replacement")?;
        Err(std::io::Error::other("injected write failure"))
    });
    assert!(failure.is_err());
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "original complete contents"
    );
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn write_creates_a_new_file_and_reports_it() {
    let path = temp_path("write-new.txt");
    std::fs::remove_file(&path).ok();
    let out = exec(
        "write",
        &format!(r#"{{"path":"{}","content":"one\ntwo\n"}}"#, path.display()),
    );
    let written = std::fs::read_to_string(&path).unwrap();
    std::fs::remove_file(&path).ok();
    assert!(out.ok);
    assert_eq!(written, "one\ntwo\n");
    // builtin 风格的头部，放在 cwd 相对的显示路径上——临时目录
    // 位于 cwd 之外，所以路径显示为 `../` 的向上爬升，而不是完整的
    // 绝对参数。
    assert_eq!(
        out.output.lines().next(),
        Some(format!("Wrote 2 lines to {}", shown(&path)).as_str()),
        "got {}",
        out.output
    );
    assert!(
        shown(&path).starts_with("../"),
        "the temp file lives outside the cwd: {}",
        shown(&path)
    );
    // 正文以带行号的行回显新文件（TUI 的预览，以及模型
    // 后续编辑的参照）。
    assert!(out.output.contains("1 one"), "got {}", out.output);
    assert!(out.output.contains("2 two"));
}

#[test]
fn write_over_existing_content_shows_a_diff() {
    let path = temp_path("write-over.txt");
    std::fs::write(&path, "keep\nold\n").unwrap();
    let out = exec(
        "write",
        &format!(r#"{{"path":"{}","content":"keep\nnew\n"}}"#, path.display()),
    );
    std::fs::remove_file(&path).ok();
    assert!(out.ok);
    assert_eq!(
        out.output.lines().next(),
        Some(format!("Updated {} (+1 -1)", shown(&path)).as_str()),
        "got {}",
        out.output
    );
    // diff 正文带有行号。
    assert!(out.output.contains("2 -old"), "got {}", out.output);
    assert!(out.output.contains("2 +new"));
}

#[test]
fn edit_replaces_and_writes_back() {
    let path = temp_path("edit.txt");
    std::fs::write(&path, "let x = 1;\nlet y = 2;\n").unwrap();
    let out = exec(
        "edit",
        &format!(
            r#"{{"path":"{}","old_string":"let x = 1;","new_string":"let x = 42;"}}"#,
            path.display()
        ),
    );
    let after = std::fs::read_to_string(&path).unwrap();
    std::fs::remove_file(&path).ok();
    assert!(out.ok);
    assert_eq!(after, "let x = 42;\nlet y = 2;\n");
    assert!(out.output.contains("1 +let x = 42;"), "got {}", out.output);
}

#[test]
fn write_hands_the_model_one_line_and_the_cell_the_numbered_body() {
    // 双文本拆分（`ToolOutcome::context`，docs/tools/tools.md）：带行号
    // 的内容是*单元格*，进入对话的只有一行——参数里本就原样带着
    // 内容。
    let path = temp_path("write-ack-new.txt");
    std::fs::remove_file(&path).ok();
    let out = exec(
        "write",
        &format!(r#"{{"path":"{}","content":"one\ntwo\n"}}"#, path.display()),
    );
    std::fs::remove_file(&path).ok();
    assert!(out.output.contains("1 one"), "the cell keeps the body");
    assert_eq!(
        out.context.as_deref(),
        Some(zeroth_tools::write_ack(&path.display().to_string(), /*created=*/ true).as_str()),
        "the model reads the ack, naming its own absolute argument"
    );
}

#[test]
fn write_over_existing_content_acknowledges_an_update() {
    let path = temp_path("write-ack-over.txt");
    std::fs::write(&path, "keep\nold\n").unwrap();
    let out = exec(
        "write",
        &format!(r#"{{"path":"{}","content":"keep\nnew\n"}}"#, path.display()),
    );
    std::fs::remove_file(&path).ok();
    assert!(out.output.contains("2 +new"), "the cell keeps the diff");
    assert_eq!(
        out.context.as_deref(),
        Some(zeroth_tools::write_ack(&path.display().to_string(), /*created=*/ false).as_str())
    );
}

#[test]
fn remember_appends_a_fact_to_the_project_file_and_refuses_a_bad_one() {
    // `remember` 工具（`docs/state/agent-memory.md`）：一条事实落到
    // 项目文件中调用所指定的小节里；而拒绝（这里是 URL）是可恢复的
    // 错误，不写入任何东西。
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();

    let out = run_remember(
        r#"{"fact":"cargo build before cargo test","section":"Commands"}"#,
        Some(&repo),
    );
    assert!(out.ok, "{out:?}");
    let path = repo.join(".zeroth/memory.md");
    let body = std::fs::read_to_string(&path).unwrap();
    assert!(body.contains("## Commands"), "{body}");
    assert!(
        body.contains("- [a] cargo build before cargo test"),
        "工具写入的条目应标为 agent 推断：{body}"
    );

    let refused = run_remember(r#"{"fact":"https://x.test/a"}"#, Some(&repo));
    assert!(!refused.ok, "a URL is refused: {refused:?}");
    let after = std::fs::read_to_string(&path).unwrap();
    assert_eq!(after, body, "a refused fact writes nothing");
}

#[test]
fn remember_refuses_outside_a_project_and_names_the_global_command() {
    let dir = tempfile::tempdir().unwrap();
    let out = run_remember(r#"{"fact":"a fact"}"#, Some(dir.path()));
    assert!(!out.ok, "{out:?}");
    assert!(
        out.output.contains("/remember --global"),
        "the error tells the model how: {out:?}"
    );
}

#[test]
fn remember_honours_the_budget_and_an_unknown_section_falls_back_to_notes() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    // 未知的小节名不会被信任而写进文件的骨架。
    let out = run_remember(
        r#"{"fact":"a fact","section":"Not A Section"}"#,
        Some(&repo),
    );
    assert!(out.ok, "{out:?}");
    let body = std::fs::read_to_string(repo.join(".zeroth/memory.md")).unwrap();
    assert!(body.contains("- [a] a fact"), "{body}");
    assert!(!body.contains("## Not A Section"), "{body}");
}

#[test]
fn a_write_that_changes_nothing_has_no_second_text() {
    // `No changes to …` 本身已是全部真相：没有正文可以留给模型，
    // 因此结果保持为普通的单文本 ToolEnd。
    let path = temp_path("write-ack-same.txt");
    std::fs::write(&path, "same\n").unwrap();
    let out = exec(
        "write",
        &format!(r#"{{"path":"{}","content":"same\n"}}"#, path.display()),
    );
    std::fs::remove_file(&path).ok();
    assert!(
        out.output.starts_with("No changes to "),
        "got {}",
        out.output
    );
    assert_eq!(out.context, None);
}

#[test]
fn a_failed_write_or_edit_carries_no_second_text() {
    // 错误的显示内容*就是*模型恢复时必须读到的，所以拆分反而会
    // 藏起原因。两个工具都会在能附加 ack 之前返回错误——这条测试
    // 钉住了它们会一直如此。
    let missing = temp_path("edit-no-file.txt");
    std::fs::remove_file(&missing).ok();
    let no_file = exec(
        "edit",
        &format!(
            r#"{{"path":"{}","old_string":"a","new_string":"b"}}"#,
            missing.display()
        ),
    );
    assert!(!no_file.ok && no_file.context.is_none(), "{no_file:?}");

    let seeded = temp_path("edit-no-match.txt");
    std::fs::write(&seeded, "abc\n").unwrap();
    let no_match = exec(
        "edit",
        &format!(
            r#"{{"path":"{}","old_string":"zzz","new_string":"y"}}"#,
            seeded.display()
        ),
    );
    std::fs::remove_file(&seeded).ok();
    assert!(!no_match.ok && no_match.context.is_none(), "{no_match:?}");

    // 无法创建父目录的 `write`（本该是目录的位置上站着一个文件）
    // 也会以同样方式失败。
    let blocker = temp_path("write-blocked.txt");
    std::fs::write(&blocker, "not a dir\n").unwrap();
    let blocked = exec(
        "write",
        &format!(
            r#"{{"path":"{}/inside.txt","content":"x"}}"#,
            blocker.display()
        ),
    );
    std::fs::remove_file(&blocker).ok();
    assert!(!blocked.ok && blocked.context.is_none(), "{blocked:?}");
}

#[test]
fn edit_hands_the_model_one_line_and_counts_a_replace_all() {
    let path = temp_path("edit-ack.txt");
    std::fs::write(&path, "a\na\n").unwrap();
    let out = exec(
        "edit",
        &format!(
            r#"{{"path":"{}","old_string":"a","new_string":"b","replace_all":true}}"#,
            path.display()
        ),
    );
    std::fs::remove_file(&path).ok();
    assert!(out.output.contains("1 +b"), "the cell keeps the diff");
    assert_eq!(
        out.context.as_deref(),
        Some(zeroth_tools::edit_ack(&path.display().to_string(), 2).as_str()),
        "the ack counts what `replace_all` really touched"
    );
}

#[test]
fn edit_reports_a_missing_match_without_writing() {
    let path = temp_path("edit-miss.txt");
    std::fs::write(&path, "abc\n").unwrap();
    let out = exec(
        "edit",
        &format!(
            r#"{{"path":"{}","old_string":"zzz","new_string":"y"}}"#,
            path.display()
        ),
    );
    let after = std::fs::read_to_string(&path).unwrap();
    std::fs::remove_file(&path).ok();
    assert!(!out.ok);
    assert_eq!(after, "abc\n", "the file is untouched on a failed edit");
    assert!(out.output.contains("not found"));
}

#[test]
fn an_unknown_tool_is_a_recoverable_error() {
    let out = exec("teleport", "{}");
    assert!(!out.ok);
    assert!(out.output.contains("unknown tool"));
}

#[test]
fn bad_arguments_are_a_recoverable_error() {
    let out = exec("bash", "not json");
    assert!(!out.ok);
    assert!(out.output.contains("invalid tool arguments"));
}

// ===== 后台 (docs/tools/background.md) =====

#[test]
fn background_launch_text_names_the_session_the_companions_take_back() {
    // 这个 id 是面向模型的：`bashwait` 靠它查看命令，`bashkill` 靠它
    // 停止命令 (docs/tools/bash-tools.md)。它出现在会话 id 和日志的
    // 基名中——共两次，绝不作为单独的标签。
    let task = crate::background::LaunchedTask {
        id: "bvyo7tkbe".to_string(),
        output_path: std::path::PathBuf::from("/tmp/zeroth-0/s1/bvyo7tkbe.output"),
    };
    for text in [
        background_launch_text(&task),
        tty_background_launch_text(&task),
    ] {
        assert!(text.contains("as session bvyo7tkbe"), "{text}");
        assert!(text.contains("bashwait"), "{text}");
        assert!(text.contains("bashkill"), "{text}");
        assert!(!text.contains("bash_session"), "{text}");
        assert_eq!(
            text.matches("bvyo7tkbe").count(),
            2,
            "the session id, and the log's basename: {text}"
        );
        assert!(
            text.contains("/tmp/zeroth-0/s1/bvyo7tkbe.output"),
            "the log is the model's progress channel: {text}"
        );
        assert!(text.lines().count() <= 2, "short: {text}");
    }
    assert!(
        tty_background_launch_text(&task).contains("bashsend"),
        "a terminal takes typing"
    );
}

#[test]
fn background_launch_text_promises_a_completion_notice() {
    // 第二行才是模型据以行动的那一行，所以它说明的是发生在*模型自己*
    // 身上的事：命令结束时，最终输出会自行送达。"You will be re-invoked"
    // 反而描述的是 harness 自身的机制——一个模型无从使用的词，而且读起来
    // 像被打断的威胁，而不是交付的承诺 (docs/tools/background.md)。
    let task = crate::background::LaunchedTask {
        id: "bash_3".to_string(),
        output_path: std::path::PathBuf::from("/tmp/tasks/bash_3.output"),
    };
    let text = background_launch_text(&task);
    assert!(
        text.contains("notified with the final output when it finishes"),
        "got {text}"
    );
    assert!(!text.contains("re-invoked"), "got {text}");
}

#[test]
fn background_handoff_text_leads_with_the_user_move_over_the_launch_facts() {
    // Ctrl+B：模型预期的是前台运行的完整输出，所以移交文本必须说明是
    // 用户移动了命令，原样带上启动事实（临时路径 + 完成承诺），并引导
    // 模型不要重跑/轮询 (docs/tools/background.md)。
    let task = crate::background::LaunchedTask {
        id: "bash_7".to_string(),
        output_path: std::path::PathBuf::from("/tmp/tasks/bash_7.output"),
    };
    let text = background_handoff_text(&task);
    assert!(
        text.starts_with("The user moved this command to the background"),
        "got {text}"
    );
    assert!(
        text.contains(&background_launch_text(&task)),
        "the launch facts ride along verbatim: {text}"
    );
    assert!(
        text.contains("Do not run the command again"),
        "the model is steered off re-running/waiting: {text}"
    );
}

fn test_registry() -> (
    crate::background::BackgroundRegistry,
    tokio::sync::mpsc::UnboundedReceiver<crate::background::BgEvent>,
) {
    static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let dir =
        std::env::temp_dir().join(format!("zeroth-exec-bg-test-{}-{seq}", std::process::id()));
    // `main()` 安装的辅助程序，因此没有 `setsid` 二进制的环境
    // （macOS）也能启动终端会话。
    let helper = crate::subprocess::test_detach_helper().map(std::path::Path::to_path_buf);
    (
        crate::background::BackgroundRegistry::new(tx, dir).with_detach_helper(helper),
        rx,
    )
}

#[test]
fn run_in_background_returns_a_backgrounded_launch_at_once() {
    let (registry, mut rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry);
    let start = std::time::Instant::now();
    let out = executor.execute(
        &call(
            "bash",
            r#"{"command":"sleep 0.2; printf done","run_in_background":true,"description":"nap"}"#,
        ),
        &CancelToken::new(),
        &mut |_| {},
    );
    assert!(
        start.elapsed() < std::time::Duration::from_millis(150),
        "the call returns before the command finishes"
    );
    assert!(out.ok);
    let task_id = out
        .background
        .clone()
        .expect("the outcome carries the task id");
    assert!(
        task_id.starts_with('b') && task_id.len() == 9,
        "a -style id: {task_id}"
    );
    assert!(
        out.output.contains(&format!("session {task_id}")) && out.output.contains(".output"),
        "the session id bash_session takes back, and the interim file: {}",
        out.output
    );
    assert!(
        !out.output.contains("user moved"),
        "a launch the model asked for must not claim a user action: {}",
        out.output
    );
    // registry 报告启动，随后报告完成。
    let mut saw_started = false;
    let mut saw_exit = false;
    for _ in 0..500 {
        match rx.try_recv() {
            Ok(crate::background::BgEvent::Started {
                id,
                from_model,
                description,
                ..
            }) => {
                assert_eq!(id, task_id);
                assert!(from_model, "an executor launch is model-launched");
                assert_eq!(description.as_deref(), Some("nap"));
                saw_started = true;
            }
            Ok(crate::background::BgEvent::Exited { code, killed, .. }) => {
                assert_eq!(code, Some(0));
                assert!(!killed);
                saw_exit = true;
                break;
            }
            Ok(crate::background::BgEvent::Output { .. })
            | Ok(crate::background::BgEvent::Screen { .. })
            | Ok(crate::background::BgEvent::Waiting { .. }) => {}
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(10)),
        }
    }
    assert!(
        saw_started && saw_exit,
        "the registry reported the lifecycle"
    );
}

#[test]
fn run_in_background_without_a_registry_is_a_recoverable_error() {
    let out = exec("bash", r#"{"command":"echo hi","run_in_background":true}"#);
    assert!(!out.ok);
    assert!(out.background.is_none());
    assert!(
        out.output.contains("not available"),
        "the model is told to run it in the foreground: {}",
        out.output
    );
}

#[test]
fn a_background_request_hands_a_running_command_off_mid_run() {
    // Ctrl+B 路径：在运行中途拉起闩锁；启动的等待接收它，并就地
    // 移交会话——结果翻转为后台，模型被告知是用户移动了它，命令
    // 自行跑完，日志保留每一行 (docs/tools/bash-tools.md)。
    let (registry, mut rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry.clone());
    let flag = registry.clone();
    let raiser = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        flag.request_background();
    });
    let mut cell = LiveCell::default();
    let out = executor.execute(
        &call(
            "bash",
            r#"{"command":"printf 'early\n'; sleep 2; printf 'late\n'","wait":30}"#,
        ),
        &CancelToken::new(),
        &mut |progress| cell.take(progress),
    );
    raiser.join().unwrap();
    assert!(out.ok, "got {}", out.output);
    let task_id = out
        .background
        .clone()
        .expect("the outcome carries the task id");
    assert!(
        task_id.starts_with('b') && task_id.len() == 9,
        "a -style id: {task_id}"
    );
    // 模型请求的是前台运行——结果必须说明是*用户*移动了它，
    // 否则模型会一直等待完整输出，一轮又一轮地轮询日志
    // (docs/tools/background.md)。
    assert!(
        out.output
            .starts_with("The user moved this command to the background"),
        "the model is told the user moved it: {}",
        out.output
    );
    let log = out
        .output
        .split_whitespace()
        .find(|word| word.ends_with(".output"))
        .expect("the log rides the handoff text")
        .to_string();
    assert!(
        out.output.contains(&format!("session {task_id}")),
        "the session id rides the handoff text: {}",
        out.output
    );
    assert!(cell.view.contains("early"), "the foreground tail ran first");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        match rx.try_recv() {
            Ok(crate::background::BgEvent::Exited { code, .. }) => {
                assert_eq!(code, Some(0));
                break;
            }
            Ok(_) => {}
            Err(_) => {
                assert!(
                    std::time::Instant::now() < deadline,
                    "the handed-over session finishes on its own"
                );
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
    }
    let logged = std::fs::read_to_string(&log).unwrap_or_default();
    assert!(
        logged.contains("early") && logged.contains("late"),
        "the log holds the whole run: {logged:?}"
    );
}

#[test]
fn a_background_request_hands_a_piped_command_off_mid_run() {
    // 同样的 Ctrl+B，但拿不到终端 (docs/tools/bash-tools.md)：
    // 轮询循环收养这个子进程——已经产生的输出会重放到
    // 后台流中。
    let (registry, mut rx) = test_registry();
    let registry = registry.without_terminals();
    let executor = RealToolExecutor::new().with_background(registry.clone());
    let flag = registry.clone();
    let raiser = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(120));
        flag.request_background();
    });
    let mut cell = LiveCell::default();
    let out = executor.execute(
        &call(
            "bash",
            r#"{"command":"printf 'early\n'; sleep 2; printf 'late\n'","wait":30}"#,
        ),
        &CancelToken::new(),
        &mut |progress| cell.take(progress),
    );
    raiser.join().unwrap();
    let task_id = out.background.clone().expect("backgrounded");
    assert!(
        out.output
            .starts_with("The user moved this command to the background")
            && out.output.contains(&format!("session {task_id}"))
            && out.output.contains(".output"),
        "{}",
        out.output
    );
    assert!(cell.view.contains("early"), "the foreground tail ran first");
    let mut replayed = String::new();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        match rx.try_recv() {
            Ok(crate::background::BgEvent::Output { chunk, .. }) => replayed.push_str(&chunk),
            Ok(crate::background::BgEvent::Exited { code, .. }) => {
                assert_eq!(code, Some(0));
                break;
            }
            Ok(_) => {}
            Err(_) => {
                assert!(
                    std::time::Instant::now() < deadline,
                    "the adopted task finishes on its own"
                );
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
    }
    assert!(
        replayed.contains("early") && replayed.contains("late"),
        "prior output replays and the tail keeps streaming: {replayed:?}"
    );
}

#[test]
fn a_piped_command_that_outlives_its_wait_goes_on_as_a_session() {
    // 这里没有终端，但有 registry 持有命令：它的 `wait` 一过，
    // 就把仍在运行的命令移交出去，绝不停止它
    // (docs/tools/bash-tools.md)。
    let (registry, _rx) = test_registry();
    let registry = registry.without_terminals();
    let executor = RealToolExecutor::new().with_background(registry.clone());
    let out = exec_with(
        &executor,
        "bash",
        r#"{"command":"echo started; sleep 2; echo done","wait":1}"#,
    );
    let id = session_of(&out.output);
    assert!(out.output.contains("started"), "{}", out.output);
    // 调用返回时它仍在运行：还没有退出状态。
    assert_eq!(out.exit_code, None);
    assert!(
        out.context_text()
            .contains(&crate::pty::report::continued_note(&id)),
        "{}",
        out.context_text()
    );
    let waited = exec_with(
        &executor,
        BASH_WAIT,
        &serde_json::json!({"session_id": id, "wait": 10}).to_string(),
    );
    assert_eq!(waited.output, "Exit code: 0\ndone");
    // 看到退出的那次调用会记录下来。
    assert_eq!(waited.exit_code, Some(0));
    registry.kill_all();
}

#[test]
fn a_stale_background_request_is_cleared_when_a_command_starts() {
    // 错失其命令的 Ctrl+B 绝不能把下一条命令转入后台。
    let (registry, _rx) = test_registry();
    registry.request_background();
    let executor = RealToolExecutor::new().with_background(registry);
    let out = executor.execute(
        &call("bash", r#"{"command":"echo hi"}"#),
        &CancelToken::new(),
        &mut |_| {},
    );
    assert!(out.ok);
    assert!(
        out.background.is_none(),
        "the stale request was dropped, the command ran in the foreground"
    );
}

#[test]
fn a_subagent_executor_launches_in_background_with_its_origin() {
    // subagent 的 run_in_background 与主回合的相同——shell 加入
    // 共享 registry——并在 Started 事件上标注启动者
    // (docs/agents/agent-tool.md)。
    let (registry, mut rx) = test_registry();
    let executor = RealToolExecutor::new()
        .with_background(registry)
        .with_background_origin(crate::background::BgOrigin {
            agent_id: "a7k2m9x4q".into(),
            agent_type: "general-purpose".into(),
        });
    let out = executor.execute(
        &call(
            "bash",
            r#"{"command":"echo bg","run_in_background":true,"description":"noop"}"#,
        ),
        &CancelToken::new(),
        &mut |_| {},
    );
    assert!(out.ok, "got {}", out.output);
    assert!(out.background.is_some(), "resolves as backgrounded");
    let mut saw_origin = false;
    for _ in 0..500 {
        match rx.try_recv() {
            Ok(crate::background::BgEvent::Started { origin, .. }) => {
                let origin = origin.expect("the launcher rides the event");
                assert_eq!(origin.agent_id, "a7k2m9x4q");
                assert_eq!(origin.agent_type, "general-purpose");
                saw_origin = true;
                break;
            }
            Ok(_) => {}
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(10)),
        }
    }
    assert!(saw_origin, "the Started event carried the origin");
}

#[test]
fn a_subagent_executor_never_consumes_the_ctrl_b_latch() {
    // Ctrl+B 属于主回合的前台命令：subagent 并发运行的 bash 既不能在
    // 启动时清掉挂起的请求，也不能在运行中途取走它
    // (docs/agents/agent-tool.md)。
    let (registry, _rx) = test_registry();
    registry.request_background();
    let executor = RealToolExecutor::new()
        .with_background(registry.clone())
        .with_background_origin(crate::background::BgOrigin {
            agent_id: "a1".into(),
            agent_type: "explore".into(),
        });
    let out = executor.execute(
        &call("bash", r#"{"command":"echo hi"}"#),
        &CancelToken::new(),
        &mut |_| {},
    );
    assert!(out.ok);
    assert!(
        out.background.is_none(),
        "the pending latch never backgrounds a subagent's command"
    );
    assert!(
        registry.take_background_request(),
        "…and the latch is still raised for the main turn's runner"
    );
}

// --- 交互式 shell：带 `tty` 的 `bash`，以及 `bash_session`
// (docs/tools/interactive-shell.md) ---

fn exec_with(executor: &RealToolExecutor, name: &str, args: &str) -> ToolOutcome {
    executor.execute(&call(name, args), &CancelToken::new(), &mut |_| {})
}

/// 运行中报告在其帧行上写出的会话 id。
fn session_of(output: &str) -> String {
    let first = output.lines().next().unwrap_or_default();
    match crate::pty::report::parse_frame(first) {
        Some(crate::pty::report::Frame::Running { session, .. }) => session.to_string(),
        other => panic!("not a running frame ({other:?}): {output}"),
    }
}

/// `window` 时段内到达的所有 registry 事件。
fn events_within(
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<crate::background::BgEvent>,
    window: std::time::Duration,
) -> Vec<crate::background::BgEvent> {
    let deadline = std::time::Instant::now() + window;
    let mut events = Vec::new();
    while std::time::Instant::now() < deadline {
        match rx.try_recv() {
            Ok(event) => events.push(event),
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(10)),
        }
    }
    events
}

#[cfg(unix)]
#[test]
fn a_command_that_finishes_in_its_call_reports_its_output_as_data() {
    // 每条命令都在终端中运行 (docs/tools/bash-tools.md)，而在调用内
    // 结束的命令读起来与管道输出完全相同——制表符和行尾空格都保留——
    // 并且永远不会被列入会话。
    let (registry, mut rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry);
    let out = exec_with(
        &executor,
        "bash",
        r#"{"command":"tty >/dev/null && echo on-a-terminal; printf 'a\tb  \n'; exit 3"}"#,
    );
    assert!(!out.ok, "exit 3 is a failure: {}", out.output);
    assert_eq!(out.output, "Exit code: 3\non-a-terminal\na\tb  \n");
    assert_eq!(out.exit_code, Some(3));
    assert!(out.background.is_none());
    assert!(
        events_within(&mut rx, std::time::Duration::from_millis(200)).is_empty(),
        "a command that finished inside its call is never listed"
    );
}

#[cfg(unix)]
#[test]
fn a_quiet_command_runs_to_its_exit_in_one_call() {
    // `sleep 3; echo done` 在安静两秒后返回 `Running`，随后在无人
    // 观看的情况下退出 (docs/tools/bash-tools.md)。
    let (registry, mut rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry);
    let out = exec_with(&executor, "bash", r#"{"command":"sleep 3; echo done"}"#);
    assert_eq!(out.output, "Exit code: 0\ndone\n");
    assert!(
        events_within(&mut rx, std::time::Duration::from_millis(200)).is_empty(),
        "nothing outlived its call"
    );
}

#[cfg(unix)]
#[test]
fn a_command_that_outlives_its_wait_keeps_running_as_a_session() {
    // 是等待，不是超时：`wait` 过后命令不会被停止
    // (docs/tools/bash-tools.md)。
    let (registry, _rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry.clone());
    let out = exec_with(
        &executor,
        "bash",
        r#"{"command":"echo started; sleep 3; echo done","wait":1}"#,
    );
    assert!(out.ok, "{}", out.output);
    let id = session_of(&out.output);
    assert_eq!(out.output, format!("Running (session {id})\nstarted"));
    assert!(
        out.context_text()
            .ends_with(&crate::pty::report::continued_note(&id)),
        "{}",
        out.context_text()
    );
    let waited = exec_with(
        &executor,
        BASH_WAIT,
        &serde_json::json!({"session_id": id, "wait": 10}).to_string(),
    );
    assert_eq!(waited.output, "Exit code: 0\ndone");
    registry.kill_all();
}

#[cfg(unix)]
#[test]
fn long_output_in_a_terminal_keeps_both_ends_and_names_its_log() {
    let (registry, _rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry);
    let out = exec_with(&executor, "bash", r#"{"command":"seq 1 30000"}"#);
    assert!(out.output.starts_with("Exit code: 0\n1\n2\n3\n"));
    assert!(
        out.output
            .contains(" lines omitted — the full output is in "),
        "the cut names the log"
    );
    assert!(out.output.ends_with("\n29999\n30000\n"));
}

#[cfg(unix)]
#[test]
fn a_trailing_ampersand_starts_the_command_in_the_background() {
    let (registry, _rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry.clone());
    let out = exec_with(&executor, "bash", r#"{"command":"sleep 30 &"}"#);
    let id = out.background.clone().expect("launched in the background");
    std::thread::sleep(Duration::from_millis(600));
    assert!(
        registry.session(&id).is_some(),
        "the sleep still runs as the session"
    );
    registry.kill_all();
}

#[cfg(unix)]
#[test]
fn bashlist_names_the_running_sessions() {
    let (registry, _rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry.clone());
    let none = exec_with(&executor, BASH_LIST, "{}");
    assert!(none.ok);
    assert_eq!(none.output, "No sessions are running.");
    let out = exec_with(&executor, "bash", r#"{"command":"sleep 30","wait":0}"#);
    let id = out.background.clone().expect("backgrounded");
    let listed = exec_with(&executor, BASH_LIST, "{}");
    assert!(
        listed.output.starts_with("1 session running:")
            && listed
                .output
                .contains(&format!("- {id}: sleep 30 — running")),
        "{}",
        listed.output
    );
    registry.kill_all();
}

#[cfg(unix)]
#[test]
fn a_prompt_returns_a_session_the_next_call_answers() {
    let (registry, mut rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry);
    let out = exec_with(
        &executor,
        "bash",
        r#"{"command":"printf 'Name? '; read n; echo \"hi $n\""}"#,
    );
    assert!(out.ok, "{}", out.output);
    let id = session_of(&out.output);
    assert_eq!(
        out.output,
        format!("Running (session {id}, waiting for input)\nName?")
    );
    let started = events_within(&mut rx, std::time::Duration::from_millis(200));
    assert!(
        started.iter().any(|e| matches!(
            e,
            crate::background::BgEvent::Started { id: started, .. } if *started == id
        )),
        "a session that outlived its call is listed: {started:?}"
    );
    let answered = exec_with(
        &executor,
        BASH_SEND,
        &serde_json::json!({"session_id": id, "input": "World\n"}).to_string(),
    );
    assert!(answered.ok, "{}", answered.output);
    assert_eq!(answered.output, "Exit code: 0\nName? World\nhi World");
    let ended = events_within(&mut rx, std::time::Duration::from_millis(300));
    assert!(
        ended
            .iter()
            .any(|e| matches!(e, crate::background::BgEvent::Exited { observed: true, .. })),
        "the model saw the exit, so no notice is owed: {ended:?}"
    );
}

#[cfg(unix)]
#[test]
fn a_secret_typed_into_a_session_is_text_whatever_its_characters() {
    // 该值是在按键记法留下的文本内部展开的，绝不在其之前展开
    // (docs/state/secrets.md)：如果先展开，这个密码里的 `\n` 会被下面
    // 滑入的 `\\n` 所触发的双重转义修复还原成换行，它的 `<Up>` 会被读成
    // 方向键，它的 `&lt;` 会被读成 HTML。程序会反转它读到的行，所以
    // 输出恰好就是输入的内容。
    let value = r"C:\new<Up>&lt;x";
    let mut store = zeroth_model::secrets::SecretStore::new();
    store
        .apply(&zeroth_model::secrets::SecretDraft {
            original: None,
            name: "PW".into(),
            value: Some(zeroth_model::secrets::SecretValue::new(value)),
            context: String::new(),
        })
        .unwrap();
    let (registry, _rx) = test_registry();
    let registry = registry.with_secrets(zeroth_model::secrets::SecretRegistry::new(store));
    let executor = RealToolExecutor::new().with_background(registry);
    let out = exec_with(
        &executor,
        "bash",
        r#"{"command":"printf 'Password: '; read -r line; printf '%s\\n' \"$line\" | rev"}"#,
    );
    let id = session_of(&out.output);
    let answered = exec_with(
        &executor,
        BASH_SEND,
        &serde_json::json!({"session_id": id, "input": "<secret:PW>\\n"}).to_string(),
    );
    let reversed: String = value.chars().rev().collect();
    assert!(answered.output.contains(&reversed), "{}", answered.output);
}

#[cfg(unix)]
#[test]
fn keys_naming_a_secret_that_is_not_stored_type_nothing() {
    // 若照字面输入，拼错的占位符就是一个错误的密码，会消耗一次
    // 记在账户头上的尝试。检查读取的是按键记法留下的文本，所以
    // 被 HTML 转义的占位符也能被抓到 (docs/state/secrets.md)。
    let mut store = zeroth_model::secrets::SecretStore::new();
    store
        .apply(&zeroth_model::secrets::SecretDraft {
            original: None,
            name: "PW".into(),
            value: Some(zeroth_model::secrets::SecretValue::new("hunter22")),
            context: String::new(),
        })
        .unwrap();
    let (registry, _rx) = test_registry();
    let registry = registry.with_secrets(zeroth_model::secrets::SecretRegistry::new(store));
    let executor = RealToolExecutor::new().with_background(registry);
    let out = exec_with(
        &executor,
        "bash",
        r#"{"command":"printf 'Password: '; read -r line; echo \"got [$line]\""}"#,
    );
    let id = session_of(&out.output);
    for input in ["<secret:PWD>\n", "&lt;secret:PWD&gt;&lt;Enter&gt;"] {
        let refused = exec_with(
            &executor,
            BASH_SEND,
            &serde_json::json!({"session_id": id, "input": input}).to_string(),
        );
        assert!(!refused.ok, "{input}: {}", refused.output);
        assert!(
            refused
                .output
                .starts_with("Not run: <secret:PWD> is not a stored secret."),
            "{input}: {}",
            refused.output
        );
    }
    // 没有任何内容到达程序：它仍在等待自己的那一行。
    let answered = exec_with(
        &executor,
        BASH_SEND,
        &serde_json::json!({"session_id": id, "input": "ok\n"}).to_string(),
    );
    assert!(answered.output.contains("got [ok]"), "{}", answered.output);
}

#[cfg(unix)]
#[test]
fn codes_a_terminal_sends_programs_are_not_typed_and_the_model_hears_why() {
    // 一个模型曾把 `\u001b[?25h`（"显示光标"）附加到按键上，
    // 程序把它当成了键入内容 (docs/tools/interactive-shell.md)。
    let (registry, _rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry);
    let out = exec_with(
        &executor,
        "bash",
        r#"{"command":"printf 'Name? '; read n; echo \"hi [$n]\""}"#,
    );
    let id = session_of(&out.output);
    let answered = exec_with(
        &executor,
        BASH_SEND,
        &serde_json::json!({
            "session_id": id,
            "input": "World\u{1b}[0m<Enter>\u{1b}[?25h",
        })
        .to_string(),
    );
    assert_eq!(answered.output, "Exit code: 0\nName? World\nhi [World]");
    let context = answered
        .context
        .expect("the model is told what was dropped");
    assert!(
        context.starts_with(&answered.output)
            && context.contains("\\e[0m")
            && context.contains("\\e[?25h"),
        "{context}"
    );
}

#[cfg(unix)]
#[test]
fn html_escaped_keys_are_pressed_and_the_model_is_told() {
    // 实机所见：用 `&lt;Esc&gt;` 表示 `<Esc>`，结果作为文本打进了 vim。
    let (registry, _rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry);
    let out = exec_with(
        &executor,
        "bash",
        r#"{"command":"printf 'Name? '; read n; echo \"hi [$n]\""}"#,
    );
    let id = session_of(&out.output);
    let answered = exec_with(
        &executor,
        BASH_SEND,
        &serde_json::json!({"session_id": id, "input": "a &amp; b&lt;Enter&gt;"}).to_string(),
    );
    assert_eq!(answered.output, "Exit code: 0\nName? a & b\nhi [a & b]");
    let context = answered.context.expect("the model is told");
    assert!(context.contains("HTML-escaped"), "{context}");
}

#[cfg(target_os = "linux")]
#[test]
fn indented_lines_reach_a_program_that_takes_pastes_as_one_paste() {
    // vim、bash、Python 3.13：处于 bracketed-paste 模式的程序收到的
    // 是将要键入的代码，方式就像人粘贴一样，所以它的自动缩进不会改动
    // 缩进 (docs/tools/interactive-shell.md)。这个程序会打开该模式并
    // 原样显示到达它的内容。仅限 Linux：粘贴会发送给进程表指明的程序，
    // 在其他平台上没有这样的程序，因此主屏上代码是按键入发送的
    // (docs/tools/interactive-shell.md *Limits*)。
    if std::process::Command::new("python3")
        .arg("--version")
        .output()
        .is_err()
    {
        return;
    }
    let script = std::env::temp_dir().join(format!("paste-probe-{}.py", std::process::id()));
    std::fs::write(
        &script,
        "import os, tty\n\
             tty.setraw(0)\n\
             os.write(1, b'\\x1b[?2004h> ')\n\
             got = b''\n\
             while not got.endswith(b'\\x1b[201~'):\n\
             \x20   got += os.read(0, 1)\n\
             os.write(1, b'\\x1b[?2004l\\r\\n' + repr(got).encode() + b'\\r\\n')\n",
    )
    .expect("writes the probe");
    let (registry, _rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry);
    let out = exec_with(
        &executor,
        "bash",
        &serde_json::json!({"command": format!("python3 {}", script.display())}).to_string(),
    );
    let id = session_of(&out.output);
    let typed = exec_with(
        &executor,
        BASH_SEND,
        &serde_json::json!({"session_id": id, "input": "def f():\n    return 1\nEND"}).to_string(),
    );
    std::fs::remove_file(&script).ok();
    assert!(
        typed
            .output
            .contains(r"b'def f():\x1b[200~\r    return 1\rEND\x1b[201~'"),
        "the first line typed, the rest one paste: {}",
        typed.output
    );
}

#[cfg(unix)]
#[test]
fn a_wait_rides_out_a_silence_until_the_command_finishes() {
    let (registry, _rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry);
    let out = exec_with(
        &executor,
        "bash",
        r#"{"command":"sleep 3; echo done","wait":1}"#,
    );
    let id = session_of(&out.output);
    assert!(out.output.ends_with("(no new output)"), "{}", out.output);
    let waited = exec_with(
        &executor,
        BASH_WAIT,
        &serde_json::json!({"session_id": id, "wait": 10}).to_string(),
    );
    assert_eq!(waited.output, "Exit code: 0\ndone");
}

#[cfg(unix)]
#[test]
fn kill_ends_a_session_and_says_so() {
    let (registry, mut rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry.clone());
    let out = exec_with(
        &executor,
        "bash",
        r#"{"command":"printf 'ready> '; sleep 60","wait":1}"#,
    );
    let id = session_of(&out.output);
    let stopped = exec_with(
        &executor,
        BASH_KILL,
        &serde_json::json!({"session_id": id}).to_string(),
    );
    assert!(stopped.ok, "a stop the model asked for is not a failure");
    assert!(
        stopped
            .output
            .starts_with(&format!("Stopped (session {id})")),
        "{}",
        stopped.output
    );
    assert!(registry.session(&id).is_none(), "the session is gone");
    let events = events_within(&mut rx, std::time::Duration::from_millis(300));
    assert!(
        events
            .iter()
            .any(|e| matches!(e, crate::background::BgEvent::Exited { observed: true, .. })),
        "{events:?}"
    );
}

#[cfg(unix)]
#[test]
fn kill_asks_the_command_to_stop_before_it_insists() {
    // 在 SIGTERM 上做清理的服务器会得到机会 (docs/tools/bash-tools.md)：
    // 被直接杀掉的 `docker compose up` 会留下仍在运行的容器。
    let (registry, _rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry.clone());
    let marker = temp_path("graceful-stop");
    let command = format!(
        "trap 'echo cleaned > {}; exit 0' TERM; trap '' INT; echo up; while :; do sleep 0.1; done",
        marker.display()
    );
    let out = exec_with(
        &executor,
        "bash",
        &serde_json::json!({"command": command, "wait": 0}).to_string(),
    );
    let id = out.background.clone().expect("backgrounded");
    std::thread::sleep(Duration::from_millis(400));
    let started = std::time::Instant::now();
    let stopped = exec_with(
        &executor,
        BASH_KILL,
        &serde_json::json!({"session_id": id}).to_string(),
    );
    assert!(
        stopped
            .output
            .starts_with(&format!("Stopped (session {id})")),
        "{}",
        stopped.output
    );
    assert!(started.elapsed() < Duration::from_secs(4));
    assert_eq!(
        std::fs::read_to_string(&marker).unwrap_or_default().trim(),
        "cleaned",
        "SIGTERM reached the command, and it cleaned up"
    );
    std::fs::remove_file(&marker).ok();
    // 两者都忽略的进程仍会被杀掉。
    let out = exec_with(
        &executor,
        "bash",
        r#"{"command":"trap '' INT TERM; while :; do sleep 0.1; done","wait":0}"#,
    );
    let id = out.background.clone().expect("backgrounded");
    std::thread::sleep(Duration::from_millis(400));
    let stopped = exec_with(
        &executor,
        BASH_KILL,
        &serde_json::json!({"session_id": id}).to_string(),
    );
    assert!(
        stopped.output.starts_with("Stopped (session"),
        "{}",
        stopped.output
    );
    assert!(registry.session(&id).is_none(), "gone");
    registry.kill_all();
}

#[cfg(unix)]
#[test]
fn input_with_kill_is_typed_first_and_the_kill_comes_after() {
    // 实机抓到：一个模型回答了最后一个提示，并在同一次调用里请求
    // 停止——而停止曾经胜出，答案从未被键入。"先输入这个，再结束它"
    // 才是这对参数的含义。
    let dir = tempfile::tempdir().unwrap();
    let out_file = dir.path().join("got.txt");
    let (registry, _rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry.clone());
    let command = format!(
        "printf 'Sure? '; read x; echo \"got-$x\" > {}; sleep 60",
        out_file.display()
    );
    let out = exec_with(
        &executor,
        "bash",
        &serde_json::json!({"command": command}).to_string(),
    );
    let id = session_of(&out.output);
    let stopped = exec_with(
        &executor,
        BASH_SESSION,
        &serde_json::json!({"session_id": id, "input": "y\n", "kill": true}).to_string(),
    );
    assert_eq!(
        std::fs::read_to_string(&out_file).unwrap_or_default(),
        "got-y\n",
        "the input reached the program before the kill"
    );
    assert!(
        stopped
            .output
            .starts_with(&format!("Stopped (session {id})")),
        "{}",
        stopped.output
    );
    assert!(registry.session(&id).is_none());
}

#[cfg(unix)]
#[test]
fn input_with_kill_reports_an_exit_the_input_caused_as_an_exit() {
    let (registry, _rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry);
    let out = exec_with(
        &executor,
        "bash",
        r#"{"command":"printf 'Sure? '; read x; echo bye"}"#,
    );
    let id = session_of(&out.output);
    let ended = exec_with(
        &executor,
        BASH_SESSION,
        &serde_json::json!({"session_id": id, "input": "y\n", "kill": true}).to_string(),
    );
    assert_eq!(ended.output, "Exit code: 0\nSure? y\nbye");
}

#[cfg(unix)]
#[test]
fn a_poll_that_sees_nothing_new_still_names_the_prompt_it_waits_at() {
    // 实机抓到：一个模型轮询一个等待中的程序十次，每次报告都只说
    // "Running"——启动时的 "waiting for input" 不见了，也没有任何东西
    // 提醒它被问的是什么。
    let (registry, _rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry.clone());
    let out = exec_with(
        &executor,
        "bash",
        r#"{"command":"printf 'Full name: '; read n"}"#,
    );
    let id = session_of(&out.output);
    let polled = exec_with(
        &executor,
        BASH_WAIT,
        &serde_json::json!({"session_id": id, "wait": 1}).to_string(),
    );
    assert_eq!(
        polled.output,
        format!(
            "Running (session {id}, waiting for input)\n\
                 (no new output — still at: Full name:)"
        )
    );
    registry.kill_all();
}

#[cfg(unix)]
#[test]
fn input_with_kill_leaves_a_program_that_asks_for_more_running() {
    // 实机抓到：一个模型带着 `kill` 发送了它以为的最后一个答案，
    // 程序却又问了一个问题，而 kill 把整个会话扔掉了。等待模型的
    // 程序还没有结束。
    let dir = tempfile::tempdir().unwrap();
    let out_file = dir.path().join("got.txt");
    let (registry, _rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry.clone());
    let command = format!(
        "printf 'A? '; read a; printf 'Sure? '; read b; echo \"$a$b\" > {}",
        out_file.display()
    );
    let out = exec_with(
        &executor,
        "bash",
        &serde_json::json!({"command": command}).to_string(),
    );
    let id = session_of(&out.output);
    let asked = exec_with(
        &executor,
        BASH_SESSION,
        &serde_json::json!({"session_id": id, "input": "1\n", "kill": true}).to_string(),
    );
    assert!(asked.ok, "{}", asked.output);
    let report = format!("Running (session {id}, waiting for input)\nA? 1\nSure?");
    assert_eq!(asked.output, report, "the cell: what happened");
    assert_eq!(
        asked.context,
        Some(format!("{report}\n{}", crate::pty::report::NOT_KILLED_NOTE)),
        "the model: why its kill was not carried out"
    );
    assert!(registry.session(&id).is_some(), "still running");
    let done = exec_with(
        &executor,
        BASH_SEND,
        &serde_json::json!({"session_id": id, "input": "y\n"}).to_string(),
    );
    assert_eq!(done.output, "Exit code: 0\nSure? y");
    assert_eq!(std::fs::read_to_string(&out_file).unwrap(), "1y\n");
}

#[cfg(unix)]
#[test]
fn typed_text_a_line_reading_prompt_has_not_received_is_pointed_out() {
    // 实机抓到：一个模型没按 Enter 就键入了答案，在屏幕上看到了它，
    // 便以为已经提交。
    let (registry, _rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry.clone());
    let out = exec_with(
        &executor,
        "bash",
        r#"{"command":"printf 'Name? '; read n; echo \"hi $n\""}"#,
    );
    let id = session_of(&out.output);
    let typed = exec_with(
        &executor,
        BASH_SEND,
        &serde_json::json!({"session_id": id, "input": "World"}).to_string(),
    );
    let report = format!("Running (session {id}, waiting for input)\nName? World");
    assert_eq!(typed.output, report);
    assert_eq!(
        typed.context,
        Some(format!(
            "{report}\n{}",
            crate::pty::report::UNSUBMITTED_NOTE
        ))
    );
    let submitted = exec_with(
        &executor,
        BASH_SEND,
        &serde_json::json!({"session_id": id, "input": "<Enter>"}).to_string(),
    );
    assert_eq!(
        submitted.output, "Exit code: 0\nhi World",
        "the prompt line, already reported as it stands, is not repeated"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn bare_cat_reports_its_terminal_read_and_accepts_text_and_eof() {
    // 较新的 coreutils 对裸 cat 使用 splice 而不是 read。它仍然会在
    // 不打印自己提示符的情况下请求输入。
    let (registry, _rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry.clone());
    let out = exec_with(&executor, "bash", r#"{"command":"cat","wait":2}"#);
    let id = session_of(&out.output);
    let typed = exec_with(
        &executor,
        BASH_SEND,
        &serde_json::json!({"session_id": id, "input": "hello\n<C-d>"}).to_string(),
    );
    registry.kill_all();
    assert!(out.output.contains("waiting for input"), "{}", out.output);
    assert_eq!(typed.output, "Exit code: 0\nhello\nhello");
}

#[cfg(target_os = "linux")]
#[test]
fn a_command_reading_with_no_prompt_is_seen_waiting() {
    // `read x` 什么都不打印：光标处没有提示——但内核说它阻塞在读取
    // 终端上（`pty::probe`），因此启动会很快报告它在等待。
    let (registry, _rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry.clone());
    let started = Instant::now();
    let out = exec_with(
        &executor,
        "bash",
        r#"{"command":"read x; echo \"got $x\""}"#,
    );
    assert!(
        out.output.starts_with("Running (session ") && out.output.contains("waiting for input"),
        "{}",
        out.output
    );
    assert!(
        started.elapsed() < crate::pty::settle::LINE_QUIET,
        "settled on the read, not the quiet fallback"
    );
    let id = session_of(&out.output);
    let typed = exec_with(
        &executor,
        BASH_SEND,
        &serde_json::json!({"session_id": id, "input": "hi\n"}).to_string(),
    );
    assert_eq!(typed.output, "Exit code: 0\nhi\ngot hi");
}

/// `gh run watch` 的替身：使用备用屏幕，每次长等待后重绘，
/// 终端保持按整行读取，不读取按键。它的等待——对管道的定时读取——
/// 阻塞在 `pselect6` 中，内核探测在那里分不清它与对终端的等待。
#[cfg(unix)]
const DISPLAY_LOOP: &str = "printf '\\033[?1049h'; while :; do \
        printf '\\033[H\\033[JRefreshing run status every 30 seconds. Press Ctrl+C to quit.\\n\\n\
        * v0.7.0 Release\\n'; read -t 30 -u 3 _ 3< <(sleep 60); done";

#[cfg(unix)]
#[test]
fn a_display_that_reads_whole_lines_is_never_said_to_wait_for_input() {
    // 报告过的案例 (docs/tools/interactive-shell.md)：`gh run watch`
    // 在后台启动并被等待——它两次重绘之间屏幕保持安静，却立刻以
    // "waiting for input" 结束了等待，模型把它杀了。那里并没有在读按键：
    // 等待应当扛过去，列表和启动文本都不应说它在等待。
    let (registry, _rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry.clone());
    let out = exec_with(
        &executor,
        "bash",
        &serde_json::json!({"command": DISPLAY_LOOP, "wait": 0}).to_string(),
    );
    let id = out.background.clone().expect("backgrounded");
    std::thread::sleep(crate::pty::settle::WAIT_PROMPT_QUIET + Duration::from_millis(300));
    let started = Instant::now();
    let waited = exec_with(
        &executor,
        BASH_WAIT,
        &serde_json::json!({"session_id": id, "wait": 2}).to_string(),
    );
    assert!(
        started.elapsed() >= Duration::from_secs(2),
        "the wait ran its course: {:?}",
        started.elapsed()
    );
    assert!(
        waited
            .output
            .starts_with(&format!("Running (session {id})\nScreen (")),
        "{}",
        waited.output
    );
    assert!(waited.output.contains("Refreshing run status"));
    let listed = exec_with(&executor, BASH_LIST, "{}");
    assert!(
        listed.output.contains(&format!("- {id}: ")) && !listed.output.contains("waiting"),
        "{}",
        listed.output
    );
    // 在前台，它是一条工作中的命令，不是一个问题。
    let launched = exec_with(
        &executor,
        "bash",
        &serde_json::json!({"command": DISPLAY_LOOP, "wait": 3}).to_string(),
    );
    let frame = launched.output.lines().next().unwrap_or_default();
    assert!(
        frame.starts_with("Running (session ") && !frame.contains("waiting"),
        "{}",
        launched.output
    );
    registry.kill_all();
}

#[cfg(target_os = "linux")]
#[test]
fn a_busy_command_behind_a_prompt_shaped_line_is_not_waiting() {
    // `Working... ` 保持打开、同时有 sleep 在跑，具有提示符的形状；
    // 内核说每个进程都在工作（`pty::probe`），所以调用会等命令结束——
    // 一次调用，而不是一个 `Running` 再加一次等待。
    let (registry, _rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry.clone());
    let out = exec_with(
        &executor,
        "bash",
        r#"{"command":"printf 'Working... '; sleep 3; echo done"}"#,
    );
    assert_eq!(out.output, "Exit code: 0\nWorking... done\n");
}

#[cfg(target_os = "linux")]
#[test]
fn an_event_loop_between_calls_behind_a_prompt_shaped_line_is_not_waiting() {
    // `Fetching... ` 保持打开，同时事件循环在等自己的套接字——这正是
    // 每个 Go、Node 和 asyncio 程序等待网络的方式：内核看到的是一次
    // 与终端无关的 epoll 等待（`pty::probe::Probe::Elsewhere`），所以
    // 调用会等命令结束，而不是半秒后就报出一个提示符。
    let python = std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join("python3").is_file()));
    if !python {
        eprintln!("skipped: no python3");
        return;
    }
    let (registry, _rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry.clone());
    let out = exec_with(
        &executor,
        "bash",
        &serde_json::json!({
            "command": "python3 -c \"import asyncio; print('Fetching... ', end='', flush=True); \
                asyncio.run(asyncio.sleep(3)); print('done')\""
        })
        .to_string(),
    );
    assert_eq!(out.output, "Exit code: 0\nFetching... done\n");
}

#[cfg(target_os = "linux")]
#[test]
fn a_build_that_compiles_in_silence_is_waited_out() {
    // `cargo build` 在编译最后一个 crate：rustc 编译且长时间不打印
    // 任何内容，超过一次启动的静默允许值（`LAUNCH_QUIET`），期间 cargo
    // 轮询 rustc 的 stdout 和 stderr。调用曾在十秒时返回 `Running`，
    // 尽管模型已经请求等待构建结束；等待工作中的子进程的父进程也在工作
    // （`pty::probe::verdict`），所以调用会一直跑到退出。
    let python = std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join("python3").is_file()));
    if !python {
        eprintln!("skipped: no python3");
        return;
    }
    let (registry, _rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry.clone());
    let command = r#"python3 -c 'import subprocess, sys
print("   Compiling zeroth", flush=True)
subprocess.run([sys.executable, "-c", "import time\nt = time.time()\nwhile time.time() - t < 12: pass"], capture_output=True)
print("    Finished", flush=True)'"#;
    let out = exec_with(
        &executor,
        "bash",
        &serde_json::json!({"command": command, "wait": 30}).to_string(),
    );
    registry.kill_all();
    assert_eq!(
        out.output,
        "Exit code: 0\n   Compiling zeroth\n    Finished\n"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_prompt_over_a_child_at_work_is_answered_at_once() {
    // 一个运行在自己启动的子进程之上的 REPL，简化版：程序提问，然后在
    // 子进程计算时于终端上 `select` 等待。把所有位于工作中的子进程之上的
    // 等待都算作工作，会让问题被压住整整一个调用的 `wait`；对终端的等待
    // 就是提示符，无论子进程在做什么（`pty::probe::verdict`）。
    let python = std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join("python3").is_file()));
    if !python {
        eprintln!("skipped: no python3");
        return;
    }
    let (registry, _rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry.clone());
    let command = r#"python3 -c 'import select, subprocess, sys
subprocess.Popen([sys.executable, "-c", "import time\nt = time.time()\nwhile time.time() - t < 20: pass"])
sys.stdout.write("Continue? ")
sys.stdout.flush()
select.select([sys.stdin], [], [])'"#;
    let started = Instant::now();
    let out = exec_with(
        &executor,
        "bash",
        &serde_json::json!({"command": command, "wait": 20}).to_string(),
    );
    let elapsed = started.elapsed();
    registry.kill_all();
    let id = session_of(&out.output);
    assert_eq!(
        out.output,
        format!("Running (session {id}, waiting for input)\nContinue?")
    );
    assert!(elapsed < Duration::from_secs(5), "{elapsed:?}");
}

#[cfg(target_os = "linux")]
#[test]
fn a_line_left_open_over_a_child_that_waits_is_no_prompt() {
    // `Building... ` 保持打开，同时程序在等一个只会睡眠的子进程：
    // 从内存读到的它的轮询落在子进程的管道上而非终端上，所以它等待的
    // 东西都无法被键入。启动的静默耗尽时调用返回 `Running`，绝不会在
    // 一行并非问题的情况下报 `waiting for input`。
    let python = std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join("python3").is_file()));
    if !python {
        eprintln!("skipped: no python3");
        return;
    }
    let (registry, _rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry.clone());
    let command = r#"printf 'Building... '; python3 -c 'import subprocess; subprocess.run(["sleep", "30"], capture_output=True)'"#;
    let out = exec_with(
        &executor,
        "bash",
        &serde_json::json!({"command": command, "wait": 25}).to_string(),
    );
    registry.kill_all();
    let id = session_of(&out.output);
    assert_eq!(out.output, format!("Running (session {id})\nBuilding..."));
}

#[cfg(target_os = "linux")]
#[test]
fn a_node_repl_await_is_waited_for_not_taken_for_a_prompt() {
    assert_node_repl_await("node");
}

#[cfg(target_os = "linux")]
#[test]
fn a_node_repl_with_runtime_options_awaits_its_answer() {
    assert_node_repl_await("node --max-old-space-size=4096 --max_semi_space_size=16 --expose-gc");
}

#[cfg(target_os = "linux")]
fn assert_node_repl_await(invocation: &str) {
    let node = std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join("node").is_file()));
    if !node {
        eprintln!("skipped: no node");
        return;
    }
    let (registry, _rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry.clone());
    let launched = exec_with(
        &executor,
        "bash",
        &serde_json::json!({
            "command": format!("NODE_REPL_HISTORY= NODE_DISABLE_COLORS=1 {invocation}"),
            "wait": 20
        })
        .to_string(),
    );
    let id = session_of(&launched.output);
    let sent = exec_with(
            &executor,
            BASH_SEND,
            &serde_json::json!({
                "session_id": id,
                "input": "await new Promise(r => { console.log('starting'); setTimeout(() => console.log('tick'), 700); setTimeout(() => r(42), 6000); })<Enter>"
            })
            .to_string(),
        );
    let waited = exec_with(
        &executor,
        BASH_WAIT,
        &serde_json::json!({"session_id": id, "wait": 20}).to_string(),
    );
    let answered = exec_with(
        &executor,
        BASH_SEND,
        &serde_json::json!({"session_id": id, "input": "6 * 9<Enter>"}).to_string(),
    );
    registry.kill_all();
    let prompt = format!("Running (session {id}, waiting for input)\n");
    assert!(launched.output.starts_with(&prompt), "{}", launched.output);
    assert!(
        sent.output
            .starts_with(&format!("Running (session {id})\n")),
        "{}",
        sent.output
    );
    assert!(
        waited.output.starts_with(&prompt) && waited.output.contains("42"),
        "{}",
        waited.output
    );
    assert!(
        answered.output.starts_with(&prompt) && answered.output.contains("54"),
        "{}",
        answered.output
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_password_prompt_put_up_between_calls_ends_the_next_wait() {
    // sudo 在密码错误之后：`Sorry, try again.` 和新的提示符出现在
    // 键入密码的那次调用返回之后。内核无法看进 sudo 内部——定时的
    // `read -s` 等待在 `pselect6` 中，同样是盲的——而在提示符出现之后
    // 开始的等待看不到自己的任何输出：只有终端的模式，即关闭回显的
    // 整行读取，才表明它在提问 (docs/tools/interactive-shell.md)。
    let (registry, _rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry.clone());
    let script = r#"bash -c 'read -p "Continue? " a; sleep 3; read -s -t 60 -p "Password: " p; echo; echo "got ${#p}"'"#;
    let out = exec_with(
        &executor,
        "bash",
        &serde_json::json!({"command": script}).to_string(),
    );
    let id = session_of(&out.output);
    // 一次在提示符之前就返回的调用：旧工具自身的短等待
    // （`bashsend` 本会把安静的时段等完，在提示符处返回——
    // 即下面的测试）。
    let typed = exec_with(
        &executor,
        BASH_SESSION,
        &serde_json::json!({"session_id": id, "input": "y\n", "timeout": 1000}).to_string(),
    );
    assert!(
        !typed.output.contains("Password"),
        "returned before the prompt: {}",
        typed.output
    );
    let io = registry.session(&id).expect("still running").io;
    let deadline = Instant::now() + std::time::Duration::from_secs(10);
    while !(registry
        .line_mode(&id)
        .is_some_and(crate::pty::spawn::LineMode::hides_input)
        && io.screen_text().unwrap_or_default().contains("Password:"))
    {
        assert!(
            Instant::now() < deadline,
            "the prompt never came up: {:?} {:?}",
            registry.line_mode(&id),
            io.screen_text()
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let started = Instant::now();
    let waited = exec_with(
        &executor,
        BASH_WAIT,
        &serde_json::json!({"session_id": id, "wait": 8}).to_string(),
    );
    assert!(
        started.elapsed() < std::time::Duration::from_secs(3),
        "{:?}: {}",
        started.elapsed(),
        waited.output
    );
    assert_eq!(
        waited.output,
        format!(
            "Running (session {id}, waiting for a password — only bashsend can type it)\nPassword:"
        )
    );
    let answered = exec_with(
        &executor,
        BASH_SEND,
        &serde_json::json!({"session_id": id, "input": "hunter2\n"}).to_string(),
    );
    assert_eq!(answered.output, "Exit code: 0\ngot 7");
}

#[cfg(target_os = "linux")]
#[test]
fn an_answer_is_waited_through_a_quiet_stretch_to_the_next_question() {
    // 程序接受答案，安静地工作，然后再次提问：内核在此期间看到它在
    // 工作，所以键入答案的调用会带着下一个问题返回，而不是一个
    // `Running` (docs/tools/bash-tools.md)。
    let (registry, _rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry.clone());
    let script = r#"read -p "Continue? " a; sleep 3; read -p "Name? " n; echo "hi $n""#;
    let out = exec_with(
        &executor,
        "bash",
        &serde_json::json!({"command": script}).to_string(),
    );
    let id = session_of(&out.output);
    let answered = exec_with(
        &executor,
        BASH_SEND,
        &serde_json::json!({"session_id": id, "input": "y<Enter>"}).to_string(),
    );
    assert_eq!(
        answered.output,
        format!("Running (session {id}, waiting for input)\nContinue? y\nName?")
    );
    let done = exec_with(
        &executor,
        BASH_SEND,
        &serde_json::json!({"session_id": id, "input": "Ada<Enter>"}).to_string(),
    );
    assert_eq!(done.output, "Exit code: 0\nName? Ada\nhi Ada");
}

#[cfg(target_os = "linux")]
#[test]
fn a_prompt_put_up_between_calls_ends_the_next_wait() {
    // 命令安静工作，然后提问——这是在启动它的那次调用返回之后，
    // 模型正在决定下一步做什么的时候。内核看不到这个定时读取
    // （`pselect6`，和 sudo 背后一样盲），而且它不是密码：问题出现后
    // 开始的等待仍会结束在它上面，因为模型还没见过它
    // (docs/tools/interactive-shell.md)。
    let (registry, _rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry.clone());
    let script =
        r#"bash -c 'echo working; sleep 3; read -t 60 -p "Proceed? [Y/n] " a; echo "got $a"'"#;
    let out = exec_with(
        &executor,
        "bash",
        &serde_json::json!({"command": script, "wait": 1}).to_string(),
    );
    let id = session_of(&out.output);
    assert!(
        !out.output.contains("Proceed"),
        "returned before the question: {}",
        out.output
    );
    let io = registry.session(&id).expect("still running").io;
    let deadline = Instant::now() + std::time::Duration::from_secs(10);
    while !io.screen_text().unwrap_or_default().contains("Proceed?") {
        assert!(Instant::now() < deadline, "the question never came up");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let started = Instant::now();
    let waited = exec_with(
        &executor,
        BASH_WAIT,
        &serde_json::json!({"session_id": id, "wait": 8}).to_string(),
    );
    assert!(
        started.elapsed() < std::time::Duration::from_secs(6),
        "{:?}: {}",
        started.elapsed(),
        waited.output
    );
    assert_eq!(
        waited.output,
        format!("Running (session {id}, waiting for input)\nProceed? [Y/n]")
    );
    let answered = exec_with(
        &executor,
        BASH_SEND,
        &serde_json::json!({"session_id": id, "input": "y\n"}).to_string(),
    );
    assert_eq!(answered.output, "Exit code: 0\nProceed? [Y/n] y\ngot y");
}

#[cfg(target_os = "linux")]
#[test]
fn a_submitted_password_is_answered_in_the_call_that_typed_it() {
    // sudo 会花几秒校验密码才作答——比一次调用对静默的等待更长。
    // 提交密码的调用会等待判定结果：要么是拒绝加一个新提示符，要么是
    // 命令本身，而不是在校验中途返回 "no new output"。
    let (registry, _rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry);
    let script = r#"bash -c 'for i in 1 2; do read -s -t 60 -p "Password: " p; echo; sleep 3; [ "$p" = hunter2 ] && { echo ok; exit 0; }; echo "Sorry, try again."; done; exit 1'"#;
    let out = exec_with(
        &executor,
        "bash",
        &serde_json::json!({"command": script}).to_string(),
    );
    let id = session_of(&out.output);
    let refused = exec_with(
        &executor,
        BASH_SEND,
        &serde_json::json!({"session_id": id, "input": "letmein\n"}).to_string(),
    );
    assert_eq!(
        refused.output,
        format!(
            "Running (session {id}, waiting for a password — only bashsend can type it)\n\
                 Sorry, try again.\nPassword:"
        )
    );
    let accepted = exec_with(
        &executor,
        BASH_SEND,
        &serde_json::json!({"session_id": id, "input": "hunter2\n"}).to_string(),
    );
    assert_eq!(accepted.output, "Exit code: 0\nok");
}

#[cfg(target_os = "linux")]
#[test]
fn a_password_submission_waits_past_a_hidden_progress_cursor() {
    // sudo 拒绝探测访问它的进程，然后以原始模式持有终端，同时 pacman
    // 在光标隐藏的情况下打印。它的第一个进度帧可能在任何重绘之前停顿：
    // 还没有动画，但也没有提示符。一个不可 dump 的进程无需 sudo、真实
    // 密码或软件包变更就能复现这种盲探测。
    let python = std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join("python3").is_file()));
    if !python {
        eprintln!("skipped: no python3");
        return;
    }
    let (registry, _rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry.clone());
    let command = r#"python3 -c 'import ctypes, getpass, os, time, tty
assert ctypes.CDLL(None).prctl(4, 0, 0, 0, 0) == 0
assert getpass.getpass("Password: ") == "fixture"
tty.setraw(0)
os.write(1, b"\x1b[?25l:: Synchronizing package databases...\r\n omarchy [----------] 0%")
time.sleep(1.2)
os.write(1, b"\r omarchy [##########] 100%\r\nComplete\r\n\x1b[?25h")'"#;
    let out = exec_with(
        &executor,
        "bash",
        &serde_json::json!({"command": command, "wait": 10}).to_string(),
    );
    let id = session_of(&out.output);
    let answered = exec_with(
        &executor,
        BASH_SEND,
        &serde_json::json!({"session_id": id, "input": "fixture\n"}).to_string(),
    );
    registry.kill_all();
    assert!(
        out.output.contains("waiting for a password"),
        "{}",
        out.output
    );
    assert!(
        answered.output.starts_with("Exit code: 0\n"),
        "the hidden progress cursor is not another prompt: {}",
        answered.output
    );
    assert!(answered.output.contains("100%"), "{}", answered.output);
    assert!(answered.output.contains("Complete"), "{}", answered.output);
}

#[cfg(target_os = "linux")]
#[test]
fn a_launch_that_asks_for_a_password_says_so() {
    let (registry, _rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry);
    let script = r#"bash -c 'read -s -t 60 -p "Password: " p; echo; echo "got ${#p}"'"#;
    let started = Instant::now();
    let out = exec_with(
        &executor,
        "bash",
        &serde_json::json!({"command": script}).to_string(),
    );
    assert!(
        started.elapsed() < crate::pty::settle::LINE_QUIET,
        "{:?}",
        started.elapsed()
    );
    let id = session_of(&out.output);
    assert_eq!(
        out.output,
        format!(
            "Running (session {id}, waiting for a password — only bashsend can type it)\nPassword:"
        )
    );
    let answered = exec_with(
        &executor,
        BASH_SEND,
        &serde_json::json!({"session_id": id, "input": "hunter2\n"}).to_string(),
    );
    assert_eq!(answered.output, "Exit code: 0\ngot 7");
}

#[cfg(target_os = "linux")]
#[test]
fn a_password_typed_without_its_enter_leaves_the_prompt_asking() {
    // 终端会一直持有这一行直到 Enter：没有任何内容到达程序，它仍在
    // 提问——但要立刻说出来，而不是等到静默回退时才说，并附上模型
    // 关于缺少 Enter 的说明。
    let (registry, _rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry);
    let script = r#"bash -c 'read -s -t 60 -p "Password: " p; echo; echo "got ${#p}"'"#;
    let out = exec_with(
        &executor,
        "bash",
        &serde_json::json!({"command": script}).to_string(),
    );
    let id = session_of(&out.output);
    let started = Instant::now();
    let typed = exec_with(
        &executor,
        BASH_SEND,
        &serde_json::json!({"session_id": id, "input": "hunter2"}).to_string(),
    );
    assert!(
        started.elapsed() < crate::pty::settle::LINE_QUIET,
        "{:?}",
        started.elapsed()
    );
    assert!(
        typed.output.starts_with(&format!(
            "Running (session {id}, waiting for a password — only bashsend can type it)\n"
        )),
        "{}",
        typed.output
    );
    assert!(
        typed
            .context
            .as_deref()
            .is_some_and(|context| context.ends_with(crate::pty::report::UNSUBMITTED_NOTE)),
        "{:?}",
        typed.context
    );
    let answered = exec_with(
        &executor,
        BASH_SEND,
        &serde_json::json!({"session_id": id, "input": "<Enter>"}).to_string(),
    );
    assert_eq!(answered.output, "Exit code: 0\ngot 7");
}

/// 一次调用按顺序发送的细化标题。
fn titles_of(executor: &RealToolExecutor, name: &str, args: &str) -> (ToolOutcome, Vec<String>) {
    let mut titles = Vec::new();
    let out = executor.execute(&call(name, args), &CancelToken::new(), &mut |progress| {
        if let ToolProgress::Title(title) = progress {
            titles.push(title.to_string());
        }
    });
    (out, titles)
}

#[cfg(unix)]
#[test]
fn a_session_calls_header_names_its_command_and_shows_the_keys_typed() {
    // 标题说明按键发往什么程序，并原样显示键入内容——在关闭回显读取的
    // 提示符处也是如此：那里的遮罩隐藏普通输入的次数与隐藏密码的次数
    // 一样多 (docs/tools/interactive-shell.md)。
    let (registry, _rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry.clone());
    let out = exec_with(
        &executor,
        "bash",
        r#"{"command":"printf 'Code: '; stty -echo; read c; stty echo; echo; echo \"got $c\""}"#,
    );
    let id = session_of(&out.output);
    let (typed, titles) = titles_of(
        &executor,
        BASH_SEND,
        &serde_json::json!({"session_id": id, "input": "1234\n"}).to_string(),
    );
    assert_eq!(titles.len(), 1, "{titles:?}");
    assert!(titles[0].starts_with("printf 'Code: '"), "{titles:?}");
    assert!(titles[0].ends_with(" ← 1234⏎"), "{titles:?}");
    assert!(typed.output.contains("got 1234"), "{}", typed.output);
}

#[cfg(unix)]
#[test]
fn ctrl_b_on_a_session_call_ends_the_wait_and_tells_the_model() {
    let (registry, _rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry.clone());
    let out = exec_with(
        &executor,
        "bash",
        r#"{"command":"printf 'working'; sleep 30","wait":1}"#,
    );
    let id = session_of(&out.output);
    let latch = registry.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        latch.request_background();
    });
    let started = std::time::Instant::now();
    let waited = exec_with(
        &executor,
        BASH_WAIT,
        &serde_json::json!({"session_id": id, "wait": 20}).to_string(),
    );
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "the wait ended at the key"
    );
    assert!(waited.ok);
    assert!(registry.session(&id).is_some(), "the session runs on");
    assert!(
        waited
            .context
            .as_deref()
            .is_some_and(|text| text.ends_with(crate::pty::report::WAIT_ENDED_NOTE)),
        "{:?}",
        waited.context
    );
    registry.kill_all();
}

#[cfg(unix)]
#[test]
fn text_a_line_editor_holds_unsubmitted_is_pointed_out_too() {
    // 实机抓到：Python 的 REPL 逐键读取（readline），所以行模式检查
    // 从未看到它未提交的行——模型轮询了三次，"waiting for the output to
    // flush"。提示符处的回显，以及紧跟其后的光标，泄露了这一点。
    let (registry, _rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry.clone());
    let editor = r#"bash -c 'stty -icanon -echo; printf ">>> "; while IFS= read -r -s -n1 c; do printf "%s" "$c"; done'"#;
    let out = exec_with(
        &executor,
        "bash",
        &serde_json::json!({"command": editor}).to_string(),
    );
    let id = session_of(&out.output);
    let typed = exec_with(
        &executor,
        BASH_SEND,
        &serde_json::json!({"session_id": id, "input": "print(1)"}).to_string(),
    );
    let report = format!("Running (session {id}, waiting for input)\n>>> print(1)");
    assert_eq!(typed.output, report);
    assert_eq!(
        typed.context,
        Some(format!(
            "{report}\n{}",
            crate::pty::report::UNSUBMITTED_NOTE
        ))
    );
    registry.kill_all();
}

#[cfg(unix)]
#[test]
fn a_program_reading_key_by_key_gets_no_submit_note() {
    let (registry, _rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry.clone());
    let out = exec_with(
        &executor,
        "bash",
        r#"{"command":"stty -icanon -echo; printf 'key> '; k=$(dd bs=1 count=1 2>/dev/null); printf \"got $k\\nkey> \"; dd bs=1 count=1 >/dev/null 2>&1; sleep 30"}"#,
    );
    let id = session_of(&out.output);
    let pressed = exec_with(
        &executor,
        BASH_SEND,
        &serde_json::json!({"session_id": id, "input": "x"}).to_string(),
    );
    assert_eq!(
        pressed.output,
        format!("Running (session {id}, waiting for input)\nkey> got x\nkey>"),
        "the key already reached it"
    );
    assert_eq!(pressed.context, None, "nothing to add for the model");
    registry.kill_all();
}

#[cfg(unix)]
#[test]
fn an_empty_input_is_said_to_have_typed_nothing() {
    // 一个模型发送 `"input": ""` 来接受 btop 的过滤条件，读到的报告
    // 和任何等待一样，便以为按键已经进去了——它接下来的按键进了
    // 过滤器，而不是发给 btop。
    let (registry, _rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry.clone());
    let out = exec_with(
        &executor,
        "bash",
        r#"{"command":"printf 'Name? '; read n; echo \"hi $n\""}"#,
    );
    let id = session_of(&out.output);
    let empty = exec_with(
        &executor,
        BASH_SEND,
        &serde_json::json!({"session_id": id, "input": ""}).to_string(),
    );
    assert!(
        empty
            .output
            .starts_with(&format!("Running (session {id}, waiting for input)")),
        "{}",
        empty.output
    );
    assert_eq!(
        empty.context,
        Some(format!(
            "{}\n{}",
            empty.output,
            crate::pty::report::EMPTY_INPUT_NOTE
        ))
    );
    let wait = exec_with(
        &executor,
        BASH_WAIT,
        &serde_json::json!({"session_id": id, "wait": 1}).to_string(),
    );
    assert_eq!(
        wait.context, None,
        "no input at all is a wait, said plainly"
    );
    registry.kill_all();
}

#[cfg(target_os = "linux")]
#[test]
fn a_program_started_and_typed_into_in_one_call_reads_its_lines() {
    // 在驱动交互式 bash 时所见：`python3` 和给它的循环在同一次调用里
    // 作为一个粘贴发给 bash——python3 启动时没有内容可读，循环则作为
    // shell 命令执行了。像人一样键入时，启动 python3 的那一行之后的
    // 各行就归它读取。
    let (registry, _rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry.clone());
    let out = exec_with(
        &executor,
        "bash",
        r#"{"command":"exec bash --norc --noprofile -i"}"#,
    );
    let id = session_of(&out.output);
    let typed = exec_with(
        &executor,
        BASH_SEND,
        &serde_json::json!({
            "session_id": id,
            "input": "python3 -q\nfor i in range(3):\n    print(i * 7)\n\n"
        })
        .to_string(),
    );
    assert!(typed.output.contains("\n14\n"), "{}", typed.output);
    assert!(!typed.output.contains("syntax error"), "{}", typed.output);
    registry.kill_all();
}

#[cfg(unix)]
#[test]
fn keys_typed_to_a_program_reading_key_by_key_arrive_one_read_each() {
    // 在驱动 top 时所见：一次写入的 `Mq` 成了单次读取，top 把它当作
    // 没有按键——它从不排序也从不退出。主屏上处于原始模式的程序会
    // 一次一个字符地收到短文本。
    let (registry, _rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry.clone());
    let out = exec_with(
        &executor,
        "bash",
        r#"{"command":"stty -icanon -echo; printf 'keys> '; while :; do k=$(dd bs=64 count=1 2>/dev/null); [ \"$k\" = q ] && exit 0; printf \"[$k]\"; done"}"#,
    );
    let id = session_of(&out.output);
    let typed = exec_with(
        &executor,
        BASH_SEND,
        &serde_json::json!({"session_id": id, "input": "Mq"}).to_string(),
    );
    assert_eq!(typed.output, "Exit code: 0\nkeys> [M]");
    registry.kill_all();
}

#[cfg(unix)]
#[test]
fn a_background_command_with_its_own_ampersand_keeps_running() {
    // `sleep 30 &` 配 `run_in_background: true`：`&` 会让任务的 shell
    // 立刻退出，任务的回收会停掉 sleep。它按模型的意图在后台运行。
    let (registry, _rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry.clone());
    let out = exec_with(
        &executor,
        "bash",
        &serde_json::json!({"command": "sleep 30 &", "run_in_background": true}).to_string(),
    );
    let id = out.background.clone().expect("launched in the background");
    std::thread::sleep(Duration::from_millis(600));
    assert!(
        registry.session(&id).is_some(),
        "the sleep still runs as the task"
    );
    registry.kill_all();
}

#[cfg(unix)]
#[test]
fn a_process_left_running_with_an_ampersand_is_named_to_the_model() {
    // `server & curl …`：命令的进程随命令一起停止，而实机上的模型
    // 会去 `top` 里找它们启动的东西。模型会在输出旁边读到它被停止了；
    // 单元格保留命令自己的话。该作业从被 fork 的那一刻起就忽略终端的
    // 挂断（在 `&` 之前 `trap '' HUP`，并被继承），所以命令退出时它仍在。
    // `nohup` 只在它已经启动后才忽略挂断，而 bash 可能先退出：内核会对
    // 半启动的作业发送挂断，在孤儿被立即回收的地方（CI runner 的
    // systemd），它在检查之前就消失了。
    let (registry, _rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry);
    let out = exec_with(
        &executor,
        "bash",
        &serde_json::json!({"command": "trap '' HUP; sleep 30 & echo started"}).to_string(),
    );
    assert!(out.ok, "{}", out.output);
    assert_eq!(out.output, "Exit code: 0\nstarted\n");
    assert_eq!(
        out.context_text(),
        format!("Exit code: 0\nstarted\n\n{}", zeroth_tools::REAPED_NOTE)
    );
    // 没有留下任何东西，也没有任何提示——包括管道。
    for command in ["echo done", "yes | head -n 1", "sleep 0.1"] {
        let out = exec_with(
            &executor,
            "bash",
            &serde_json::json!({"command": command}).to_string(),
        );
        assert_eq!(out.context, None, "{command}");
    }
}

#[cfg(unix)]
#[test]
fn a_session_id_run_together_with_more_names_the_session_it_holds() {
    // 实机抓到：qwen3-coder 的调用到达时是 `"session_id":
    // "b…\nparameter=input>\n<Up>"`——它的输入混进了 id——结果被告知
    // 会话已退出，而同一份回复里却把它列为正在运行。它相信了前半句，
    // 又重新启动了 btop。
    let (registry, _rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry.clone());
    let task = registry
        .launch("sleep 30", Some("nap".into()), true)
        .expect("launches");
    let mangled = format!("{}\nparameter=input>\n<Up>", task.id);
    let out = exec_with(
        &executor,
        BASH_WAIT,
        &serde_json::json!({"session_id": mangled, "wait": 10}).to_string(),
    );
    assert!(!out.ok);
    assert!(!out.output.contains("exited"), "{}", out.output);
    assert!(
        out.output
            .contains(&format!("Session {} (sleep 30) is still running", task.id)),
        "{}",
        out.output
    );
    assert!(
        out.output
            .contains(&format!("\"session_id\": \"{}\"", task.id)),
        "{}",
        out.output
    );
    registry.kill_all();
}

/// 一个以原始模式读取两个字节并以十六进制打印的程序，字节之间隔一个
/// 空格——`full_screen` 时显示在备用屏幕上，否则显示在普通提示符处。
/// `$k` 不加引号，好让 shell 把它拆成单词：GNU `od` 打印 ` 1b 4f`，
/// macOS 的则会补齐列宽（`           1b  4f`）。
#[cfg(unix)]
fn two_byte_reader(full_screen: bool) -> String {
    let (enter, leave) = if full_screen {
        (r"printf '\033[?1049h'; ", r"printf '\033[?1049l'; ")
    } else {
        ("", "")
    };
    format!(
        "{enter}stty raw -echo; printf 'keys> '; \
             k=$(dd bs=1 count=2 2>/dev/null | od -An -tx1); \
             stty sane; {leave}echo got: $k"
    )
}

#[cfg(unix)]
#[test]
fn a_key_name_sent_without_brackets_is_the_key_in_a_full_screen_program() {
    // htop 的搜索键是 F3：qwen3-coder 发送了 `"F3"`，结果键入了一个 `F`
    // 和一个 `3`。在行提示符处，同样这两个字符就是文本。
    let (registry, _rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry.clone());
    for (full_screen, got) in [(true, "got: 1b 4f"), (false, "got: 46 33")] {
        let out = exec_with(
            &executor,
            "bash",
            &serde_json::json!({"command": two_byte_reader(full_screen)}).to_string(),
        );
        let id = session_of(&out.output);
        let pressed = exec_with(
            &executor,
            BASH_SEND,
            &serde_json::json!({"session_id": id, "input": "F3"}).to_string(),
        );
        assert!(pressed.output.contains(got), "{}", pressed.output);
    }
    registry.kill_all();
}

/// 等待 registry 报告会话 `id` 的退出为没有任何调用看到过——
/// 即一条后台命令自行结束。
#[cfg(unix)]
fn wait_for_unread_exit(
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<crate::background::BgEvent>,
    id: &str,
) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        match rx.try_recv() {
            Ok(crate::background::BgEvent::Exited {
                id: exited,
                observed: false,
                ..
            }) if exited == id => return,
            Ok(_) => {}
            Err(_) => {
                assert!(
                    std::time::Instant::now() < deadline,
                    "session {id} never exited"
                );
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
    }
}

#[cfg(unix)]
#[test]
fn a_call_into_a_session_that_just_ended_reports_its_exit() {
    // 报告过的竞态：`bash` 在 `sudo` 密码提示符处返回，随后命令在模型
    // 正撰写用于作答的 `bashsend` 时自行结束了。说明此事的通知还没到达
    // 模型，调用却回答说该会话的最终输出"已经被报告过了"——于是模型对着
    // 虚无键入了内容，事后才读到那条通知。现在调用会自己报告退出：
    // 自模型上次查看以来命令打印的内容，放在它的退出码之下，并告诉模型
    // 没有任何内容被键入——而本会说同样内容的那条通知则不再欠发
    // (docs/tools/bash-tools.md *One notice per exit*)。
    let (registry, mut rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry.clone());
    let launched = exec_with(
        &executor,
        "bash",
        r#"{"command":"sleep 0.2; echo removed","wait":0}"#,
    );
    let id = launched.background.expect("backgrounded");
    wait_for_unread_exit(&mut rx, &id);
    let sent = exec_with(
        &executor,
        BASH_SEND,
        &serde_json::json!({"session_id": id, "input": "hunter2<Enter>"}).to_string(),
    );
    assert!(sent.ok, "it exited 0: {}", sent.output);
    assert!(sent.output.starts_with("Exit code: 0"), "{}", sent.output);
    assert!(sent.output.contains("removed"), "{}", sent.output);
    let told = sent.context.expect("the model is told about its input");
    assert!(told.starts_with(&sent.output), "{told}");
    assert!(
        told.contains(crate::pty::report::EXITED_BEFORE_INPUT_NOTE),
        "{told}"
    );
    assert_eq!(
        registry.post_exit_notice(&id, "[background] note".into(), true),
        None,
        "the call reported the exit: no note is owed"
    );
}

#[cfg(unix)]
#[test]
fn a_subagents_call_into_its_session_that_just_ended_reports_its_exit() {
    // subagent 内部的同一竞态：它的 shell 通知进了 subagent 自己的队列，
    // 无人读取，所以它的调用在那里认领退出
    // (docs/tools/bash-tools.md *One notice per exit*)。
    let (agents_tx, _agents_rx) = tokio::sync::mpsc::unbounded_channel();
    let agents = crate::agents::AgentRegistry::new(agents_tx);
    let (agent, _cancel) = agents.register(crate::agents::GENERAL_PURPOSE);
    let (registry, mut rx) = test_registry();
    let registry = registry.with_routed_notes(std::sync::Arc::new(agents.clone()));
    let executor = RealToolExecutor::new()
        .with_background(registry.clone())
        .with_background_origin(crate::background::BgOrigin {
            agent_id: agent.clone(),
            agent_type: crate::agents::GENERAL_PURPOSE.to_string(),
        });
    let launched = exec_with(&executor, "bash", r#"{"command":"echo removed","wait":0}"#);
    let id = launched.background.expect("backgrounded");
    wait_for_unread_exit(&mut rx, &id);
    let crate::agents::Route::Routed(seq) =
        agents.route_shell_note(&agent, &id, "[background] note", false, &registry)
    else {
        panic!("the launcher is running: the note is its to read");
    };
    let sent = exec_with(
        &executor,
        BASH_SEND,
        &serde_json::json!({"session_id": id, "input": "y<Enter>"}).to_string(),
    );
    assert!(sent.output.starts_with("Exit code: 0"), "{}", sent.output);
    assert!(sent.output.contains("removed"), "{}", sent.output);
    assert!(
        agents.take_pending_inputs(&agent).is_empty(),
        "the routed note is taken back"
    );
    assert!(registry.take_retracted(seq), "and its cell is not owed");
}

#[cfg(unix)]
#[test]
fn a_kill_of_a_session_that_just_ended_reports_its_exit() {
    let (registry, mut rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry.clone());
    let launched = exec_with(&executor, "bash", r#"{"command":"exit 3","wait":0}"#);
    let id = launched.background.expect("backgrounded");
    wait_for_unread_exit(&mut rx, &id);
    let killed = exec_with(
        &executor,
        BASH_KILL,
        &serde_json::json!({"session_id": id}).to_string(),
    );
    assert!(!killed.ok, "it failed by itself: {}", killed.output);
    assert!(
        killed.output.starts_with("Exit code: 3"),
        "{}",
        killed.output
    );
    assert_eq!(killed.exit_code, Some(3));
    let told = killed
        .context
        .expect("the model is told nothing was stopped");
    assert!(
        told.contains(crate::pty::report::EXITED_BEFORE_KILL_NOTE),
        "{told}"
    );
}

#[cfg(unix)]
#[test]
fn a_look_takes_back_the_sessions_waiting_note() {
    // 一个后台会话问了没人看到的问题，于是循环张贴了
    // `… is waiting for input`——而模型在读到它之前，自己调用了该会话。
    // 调用的报告已经显示了提示符；通知只会在它的回答之后才到达模型，
    // 所以通知撤下 (docs/tools/bash-tools.md *One notice per exit*)。
    let (registry, mut rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry.clone());
    let launched = exec_with(
        &executor,
        "bash",
        r#"{"command":"read -r -p 'Port in use, use another? ' answer","wait":0}"#,
    );
    let id = launched.background.expect("backgrounded");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        match rx.try_recv() {
            Ok(crate::background::BgEvent::Waiting { id: asking }) if asking == id => break,
            Ok(_) => {}
            Err(_) => {
                assert!(std::time::Instant::now() < deadline, "never told");
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        }
    }
    let seq = registry
        .post_waiting_notice(&id, "[background] waits".into(), true)
        .expect("nobody has looked yet");
    let looked = exec_with(
        &executor,
        BASH_WAIT,
        &serde_json::json!({"session_id": id, "wait": 0}).to_string(),
    );
    assert!(
        looked.output.contains("use another?"),
        "the report shows the prompt: {}",
        looked.output
    );
    assert!(registry.take_pending_notices().is_empty(), "off the board");
    assert!(registry.take_retracted(seq), "and its cell is not owed");
    assert_eq!(
        registry.post_waiting_notice(&id, "[background] waits".into(), true),
        None,
        "a told prompt the model has since looked at is not news"
    );
    registry.kill_all();
}

#[cfg(unix)]
#[test]
fn a_subagents_look_takes_back_the_waiting_note_in_its_queue() {
    // 再下一层：subagent 的会话问了问题，它的通知进了 subagent 自己的
    // 队列，而 subagent 在下一轮读取它之前就查看过了。查看已显示了提示符，
    // 所以通知——以及为它保留的单元格——都撤下，就像主 agent 的会从
    // 看板上撤下一样 (docs/tools/bash-tools.md *One notice per exit*)。
    let (agents_tx, _agents_rx) = tokio::sync::mpsc::unbounded_channel();
    let agents = crate::agents::AgentRegistry::new(agents_tx);
    let (agent, _cancel) = agents.register(crate::agents::GENERAL_PURPOSE);
    let (registry, mut rx) = test_registry();
    let registry = registry.with_routed_notes(std::sync::Arc::new(agents.clone()));
    let executor = RealToolExecutor::new()
        .with_background(registry.clone())
        .with_background_origin(crate::background::BgOrigin {
            agent_id: agent.clone(),
            agent_type: crate::agents::GENERAL_PURPOSE.to_string(),
        });
    let launched = exec_with(
        &executor,
        "bash",
        r#"{"command":"read -r -p 'Port in use, use another? ' answer","wait":0}"#,
    );
    let id = launched.background.expect("backgrounded");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        match rx.try_recv() {
            Ok(crate::background::BgEvent::Waiting { id: asking }) if asking == id => break,
            Ok(_) => {}
            Err(_) => {
                assert!(std::time::Instant::now() < deadline, "never told");
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        }
    }
    let crate::agents::Route::Routed(seq) =
        agents.route_shell_note(&agent, &id, "[background] waits", true, &registry)
    else {
        panic!("the launcher is running: the note is its to read");
    };
    let lead = RealToolExecutor::new().with_background(registry.clone());
    let _ = exec_with(
        &lead,
        BASH_WAIT,
        &serde_json::json!({"session_id": id, "wait": 0}).to_string(),
    );
    assert!(
        agents.has_pending_inputs(&agent),
        "the lead's look takes nothing from the subagent's queue"
    );
    let looked = exec_with(
        &executor,
        BASH_WAIT,
        &serde_json::json!({"session_id": id, "wait": 0}).to_string(),
    );
    assert!(looked.output.contains("use another?"), "{}", looked.output);
    assert!(
        agents.take_pending_inputs(&agent).is_empty(),
        "the stale note is out of its queue"
    );
    assert!(registry.take_retracted(seq), "and its cell is not owed");
    registry.kill_all();
}

#[cfg(unix)]
#[test]
fn a_session_whose_exit_note_was_read_is_gone() {
    // 模型已读过通知——退出已是旧闻——所以之后点名该会话的调用得到的
    // 就是普通的未知会话回答。
    let (registry, mut rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry.clone());
    let launched = exec_with(&executor, "bash", r#"{"command":"true","wait":0}"#);
    let id = launched.background.expect("backgrounded");
    wait_for_unread_exit(&mut rx, &id);
    let seq = registry
        .post_exit_notice(&id, "[background] note".into(), true)
        .expect("owed");
    assert_eq!(registry.take_pending_notices()[0].seq, seq, "read");
    let waited = exec_with(
        &executor,
        BASH_WAIT,
        &serde_json::json!({"session_id": id}).to_string(),
    );
    assert!(!waited.ok);
    assert!(
        waited.output.starts_with(&format!(
            "Session {id} is no longer running — it completed (exit code 0), and its \
                 final output was already reported."
        )),
        "{}",
        waited.output
    );
}

#[cfg(unix)]
#[test]
fn a_session_whose_exit_a_report_covered_says_so() {
    // 一次 `bashwait` 报告了 `Exit code: 0`——不欠通知——所以之后点名
    // 该会话的调用会被告知输出已被报告过，无论谁来问；而模型自己的
    // `bashkill` 升级成的停止不会被归咎于用户。
    let (registry, _rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry.clone());
    let launched = exec_with(&executor, "bash", r#"{"command":"sleep 1","wait":0}"#);
    let id = launched.background.expect("backgrounded");
    let waited = exec_with(
        &executor,
        BASH_WAIT,
        &serde_json::json!({"session_id": id, "wait": 10}).to_string(),
    );
    assert!(
        waited.output.starts_with("Exit code: 0"),
        "{}",
        waited.output
    );
    let subagent = RealToolExecutor::new()
        .with_background(registry.clone())
        .with_background_origin(crate::background::BgOrigin {
            agent_id: "a1".to_string(),
            agent_type: crate::agents::GENERAL_PURPOSE.to_string(),
        });
    let again = exec_with(
        &subagent,
        BASH_WAIT,
        &serde_json::json!({"session_id": id}).to_string(),
    );
    assert!(
        again.output.starts_with(&format!(
            "Session {id} is no longer running — it completed (exit code 0), and its \
                 final output was already reported."
        )),
        "{}",
        again.output
    );
    let stubborn = exec_with(
        &executor,
        "bash",
        r#"{"command":"trap '' INT TERM; sleep 30","wait":0}"#,
    );
    let stubborn = stubborn.background.expect("backgrounded");
    let stopped = exec_with(
        &executor,
        BASH_KILL,
        &serde_json::json!({"session_id": stubborn}).to_string(),
    );
    assert!(stopped.output.starts_with("Stopped"), "{}", stopped.output);
    let after = exec_with(
        &executor,
        BASH_SEND,
        &serde_json::json!({"session_id": stubborn, "input": "y<Enter>"}).to_string(),
    );
    assert!(
        after.output.starts_with(&format!(
            "Session {stubborn} is no longer running — it was stopped, and its final \
                 output was already reported."
        )),
        "{}",
        after.output
    );
    registry.kill_all();
}

#[cfg(unix)]
#[test]
fn a_subagents_note_the_board_took_is_the_leads_to_have_read() {
    // 它的启动在退出之前就结算了，所以通知改为进了主 agent 的看板
    // (docs/agents/agent-tool.md)：主 agent 读了它，之后主 agent 点名
    // 该会话的调用会被告知输出已被报告过。
    let (registry, mut rx) = test_registry();
    let subagent = RealToolExecutor::new()
        .with_background(registry.clone())
        .with_background_origin(crate::background::BgOrigin {
            agent_id: "a1".to_string(),
            agent_type: crate::agents::GENERAL_PURPOSE.to_string(),
        });
    let launched = exec_with(&subagent, "bash", r#"{"command":"true","wait":0}"#);
    let id = launched.background.expect("backgrounded");
    wait_for_unread_exit(&mut rx, &id);
    registry
        .post_exit_notice(&id, "[background] note".into(), true)
        .expect("owed");
    assert_eq!(registry.take_pending_notices().len(), 1, "the lead read it");
    let lead = RealToolExecutor::new().with_background(registry.clone());
    let waited = exec_with(
        &lead,
        BASH_WAIT,
        &serde_json::json!({"session_id": id}).to_string(),
    );
    assert!(
        waited.output.starts_with(&format!(
            "Session {id} is no longer running — it completed (exit code 0), and its \
                 final output was already reported."
        )),
        "{}",
        waited.output
    );
}

#[cfg(unix)]
#[test]
fn a_subagents_call_into_the_leads_ended_session_says_whose_it_is() {
    // 主 agent 的会话无声结束，一个 subagent 点名了它。它的通知归主
    // agent 读取，所以调用不认领任何东西——也绝不能回答"已报告过或
    // 从未存在"：它尚未报告给任何人，而且确实存在过
    // (docs/tools/bash-tools.md)。
    let (registry, mut rx) = test_registry();
    let lead = RealToolExecutor::new().with_background(registry.clone());
    let launched = exec_with(&lead, "bash", r#"{"command":"echo removed","wait":0}"#);
    let id = launched.background.expect("backgrounded");
    wait_for_unread_exit(&mut rx, &id);
    let subagent = RealToolExecutor::new()
        .with_background(registry.clone())
        .with_background_origin(crate::background::BgOrigin {
            agent_id: "a1".to_string(),
            agent_type: crate::agents::GENERAL_PURPOSE.to_string(),
        });
    let sent = exec_with(
        &subagent,
        BASH_SEND,
        &serde_json::json!({"session_id": id, "input": "y<Enter>"}).to_string(),
    );
    assert!(!sent.ok);
    assert!(
        sent.output.starts_with(&format!(
            "Session {id} is no longer running — it completed (exit code 0), so this call \
                 did nothing. It is not this conversation's session: its exit is reported to \
                 the main conversation."
        )),
        "{}",
        sent.output
    );
    assert!(
        registry
            .post_exit_notice(&id, "[background] note".into(), true)
            .is_some(),
        "the lead is still owed its note"
    );
}

#[cfg(unix)]
#[test]
fn the_leads_call_into_a_subagents_ended_session_says_whose_it_is() {
    let (agents_tx, _agents_rx) = tokio::sync::mpsc::unbounded_channel();
    let agents = crate::agents::AgentRegistry::new(agents_tx);
    let (agent, _cancel) = agents.register(crate::agents::GENERAL_PURPOSE);
    let (registry, mut rx) = test_registry();
    let registry = registry.with_routed_notes(std::sync::Arc::new(agents.clone()));
    let subagent = RealToolExecutor::new()
        .with_background(registry.clone())
        .with_background_origin(crate::background::BgOrigin {
            agent_id: agent.clone(),
            agent_type: crate::agents::GENERAL_PURPOSE.to_string(),
        });
    let launched = exec_with(&subagent, "bash", r#"{"command":"exit 2","wait":0}"#);
    let id = launched.background.expect("backgrounded");
    wait_for_unread_exit(&mut rx, &id);
    assert!(matches!(
        agents.route_shell_note(&agent, &id, "[background] note", false, &registry),
        crate::agents::Route::Routed(_)
    ));
    let lead = RealToolExecutor::new().with_background(registry.clone());
    let killed = exec_with(
        &lead,
        BASH_KILL,
        &serde_json::json!({"session_id": id}).to_string(),
    );
    assert!(
        killed.output.starts_with(&format!(
            "Session {id} is no longer running — it failed (exit code 2), so this call did \
                 nothing. It is not this conversation's session: its exit is reported to agent \
                 {agent}."
        )),
        "{}",
        killed.output
    );
    assert_eq!(
        agents.take_pending_inputs(&agent),
        ["[background] note"],
        "the agent still reads its own note"
    );
}

#[cfg(unix)]
#[test]
fn an_unknown_session_lists_the_running_ones() {
    let (registry, _rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry.clone());
    let none = exec_with(&executor, BASH_WAIT, r#"{"session_id":"bnope"}"#);
    assert!(!none.ok);
    assert!(none.output.contains("bnope"), "{}", none.output);
    assert!(
        none.output.contains("No sessions are running"),
        "{}",
        none.output
    );
    let task = registry
        .launch("sleep 30", Some("nap".into()), true)
        .expect("launches");
    let listed = exec_with(&executor, BASH_WAIT, r#"{"session_id":"bnope"}"#);
    assert!(
        listed.output.contains(&format!("{} (sleep 30)", task.id)),
        "{}",
        listed.output
    );
    registry.kill_all();
}

#[cfg(unix)]
#[test]
fn a_background_launch_returns_its_session_at_once() {
    // `wait: 0`：命令在自己的终端中启动，调用立刻返回并点名会话——
    // 该会话与其他会话一样接受键入 (docs/tools/bash-tools.md)。
    let (registry, _rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry.clone());
    let out = exec_with(&executor, "bash", r#"{"command":"cat","wait":0}"#);
    assert!(out.ok, "{}", out.output);
    let id = out.background.clone().expect("resolves as backgrounded");
    assert!(
        out.output.contains(&format!("session {id}")),
        "{}",
        out.output
    );
    for tool in ["bashwait", "bashsend", "bashkill", ".output"] {
        assert!(out.output.contains(tool), "{tool}: {}", out.output);
    }
    let echoed = exec_with(
        &executor,
        BASH_SEND,
        &serde_json::json!({"session_id": id, "input": "hello<Enter>"}).to_string(),
    );
    assert!(
        echoed.output.ends_with("hello\nhello"),
        "the terminal's echo, then cat's copy: {}",
        echoed.output
    );
    registry.kill_all();
}

#[cfg(unix)]
#[test]
fn a_background_pipe_command_takes_ctrl_c_but_no_typing() {
    // 在拿不到终端的地方，后台命令跑在管道上：没有可键入的对象，
    // 但 <C-c> 仍能中断它。
    let (registry, _rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry.without_terminals());
    let out = exec_with(&executor, "bash", r#"{"command":"sleep 30","wait":0}"#);
    let id = out.background.expect("backgrounded");
    let refused = exec_with(
        &executor,
        BASH_SEND,
        &serde_json::json!({"session_id": id, "input": "y<Enter>"}).to_string(),
    );
    assert!(!refused.ok);
    assert!(
        refused.output.contains("runs on a pipe"),
        "{}",
        refused.output
    );
    // 子进程需要一点时间才能领导自己的进程组（见 registry 自己的
    // 中断测试）。
    std::thread::sleep(std::time::Duration::from_millis(300));
    let interrupted = exec_with(
        &executor,
        BASH_SEND,
        &serde_json::json!({"session_id": id, "input": "<C-c>"}).to_string(),
    );
    assert!(
        interrupted.output.starts_with("Exit code:"),
        "SIGINT ended it: {}",
        interrupted.output
    );
}

#[cfg(unix)]
#[test]
fn a_background_pipe_commands_lines_read_back_as_it_wrote_them() {
    // 后台运行 `python3 -m http.server`，用 <C-c> 停止：
    // 报告的第二行曾从第一行结束的位置开始。
    let (registry, _rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry);
    let out = exec_with(
        &executor,
        "bash",
        r#"{"command":"printf 'GET / 200\\nServing HTTP\\n'; sleep 30","run_in_background":true}"#,
    );
    let id = out.background.expect("backgrounded");
    std::thread::sleep(std::time::Duration::from_millis(300));
    let stopped = exec_with(
        &executor,
        BASH_SEND,
        &serde_json::json!({"session_id": id, "input": "<C-c>"}).to_string(),
    );
    assert!(
        stopped.output.contains("\nGET / 200\nServing HTTP"),
        "{}",
        stopped.output
    );
}

#[cfg(unix)]
#[test]
fn a_cancelled_tty_launch_takes_its_session_down() {
    let (registry, _rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry.clone());
    let cancel = CancelToken::new();
    let canceller = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(200));
        canceller.cancel();
    });
    let start = std::time::Instant::now();
    let out = executor.execute(
        &call("bash", r#"{"command":"sleep 60"}"#),
        &cancel,
        &mut |_| {},
    );
    assert!(!out.ok);
    assert!(start.elapsed() < std::time::Duration::from_secs(3));
    // 终止是立即的；监控器稍后才放掉任务，此时它已经回收了进程。
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while !registry.sessions().is_empty() {
        assert!(
            std::time::Instant::now() < deadline,
            "nothing left running: {:?}",
            registry.sessions()
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

#[cfg(unix)]
#[test]
fn a_terminal_calls_cell_redraws_a_progress_bar_in_place() {
    // 运行中的单元格流式呈现报告将要说出的内容：进度条是随移动而
    // 被替换的一行，绝不会是它的每一帧
    // (docs/tools/interactive-shell.md)。
    let (registry, _rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry.clone());
    let command = r"printf 'fetching\n'; for p in 10 40 70 100; do printf '\r%3d%%' $p; sleep 0.2; done; printf '\n'";
    let mut view = String::new();
    let mut live_len = 0;
    let mut frames = Vec::new();
    let out = executor.execute(
        &call("bash", &serde_json::json!({"command": command}).to_string()),
        &CancelToken::new(),
        &mut |progress| {
            if let ToolProgress::Screen { settled, live } = progress {
                live_len =
                    zeroth_model::tools::apply_tool_screen(&mut view, live_len, settled, live);
                frames.push(view.clone());
            }
        },
    );
    assert_eq!(out.output, "Exit code: 0\nfetching\n100%\n");
    assert!(
        frames.iter().any(|frame| frame == "fetching\n 40%"),
        "the bar streamed as it moved: {frames:?}"
    );
    assert!(
        frames.iter().all(|frame| frame.matches('%').count() <= 1),
        "one row per bar, never two frames at once: {frames:?}"
    );
    registry.kill_all();
}

#[cfg(unix)]
#[test]
fn a_relayed_progress_display_is_waited_out_and_reported_once() {
    // `sudo pacman -Syy`，按其终端所见：sudo 以原始模式转发，其输出
    // 处理被关闭，pacman 则原地重绘下载条，在两次更新之间把光标停在
    // 某条进度条的开头。两者都不是提示符——等待会扛到退出——而一次查看
    // 只携带自上次以来变化的行，所以完成的进度条不会被重复。
    let (registry, _rx) = test_registry();
    let executor = RealToolExecutor::new().with_background(registry.clone());
    let script = concat!(
        r"stty raw -echo; ",
        r"printf ':: Synchronizing package databases...\r\n core\r\n extra\r\n multilib\r\n'; ",
        r"printf '\033[3F core     100%%\r\033[2E multilib 100%%\r\033[1F extra      10%%\r'; ",
        r"sleep 2.5; printf ' extra      50%%\r'; sleep 0.8; ",
        r"printf ' extra     100%%\r\033[2E'",
    );
    let launch = exec_with(
        &executor,
        "bash",
        &serde_json::json!({"command": script, "wait": 1}).to_string(),
    );
    let first = launch.output.lines().next().unwrap_or_default();
    let Some(crate::pty::report::Frame::Running { session, waiting }) =
        crate::pty::report::parse_frame(first)
    else {
        panic!("still running at the launch's return: {}", launch.output);
    };
    assert_eq!(
        waiting,
        crate::pty::report::Waiting::No,
        "a relay's raw terminal is no prompt: {}",
        launch.output
    );
    assert!(
        launch
            .output
            .ends_with(" core     100%\n extra      10%\n multilib 100%"),
        "{}",
        launch.output
    );
    let session = session.to_string();
    let waited = exec_with(
        &executor,
        BASH_WAIT,
        &serde_json::json!({"session_id": session, "wait": 10}).to_string(),
    );
    assert_eq!(
        waited.output, "Exit code: 0\n extra     100%",
        "one wait to the exit, and only the bar that moved"
    );
    registry.kill_all();
}

#[test]
fn sessions_need_the_registry_and_bash_runs_on_a_pipe_without_one() {
    // 没有 registry 就没有会话可持有（嵌入式调用、测试）：`bash` 跑在
    // 管道上直到退出，配套工具则说明没有可继续的东西
    // (docs/tools/bash-tools.md)。
    let out = exec("bash", r#"{"command":"echo hi"}"#);
    assert!(out.ok);
    assert_eq!(out.output, "Exit code: 0\nhi\n");
    for tool in [BASH_SEND, BASH_WAIT, BASH_KILL, BASH_SESSION] {
        let out = exec(tool, r#"{"session_id":"b1","input":"y<Enter>"}"#);
        assert!(!out.ok, "{tool}");
        assert!(
            out.output.contains("no sessions here"),
            "{tool}: {}",
            out.output
        );
    }
    let listed = exec(BASH_LIST, "{}");
    assert!(listed.ok);
    assert_eq!(listed.output, "No sessions are running.");
    let out = exec("bash", r#"{"command":"sleep 30","wait":0}"#);
    assert!(!out.ok);
    assert!(
        out.output.contains("give the command a wait"),
        "{}",
        out.output
    );
}

const BASH_SESSION: &str = zeroth_tools::BASH_SESSION_TOOL_NAME;
const BASH_SEND: &str = zeroth_tools::BASH_SEND_TOOL;
const BASH_WAIT: &str = zeroth_tools::BASH_WAIT_TOOL;
const BASH_KILL: &str = zeroth_tools::BASH_KILL_TOOL;
const BASH_LIST: &str = zeroth_tools::BASH_LIST_TOOL;
