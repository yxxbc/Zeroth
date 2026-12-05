//! 流式 `write` 单元格：模型还在写文件时，文件内容就逐步长进它的单元格里
//! （`docs/ui/write-streaming.md`）。

use super::*;
use crate::ui::file_cell::draft_cell_lines;
use crate::ui::theme::FILE_PEEK_LINES;
use zeroth_model::drafts::{ToolDraft, ToolDrafts};
use zeroth_model::events::ToolCallFragment;

const WIDTH: u16 = 80;

/// 生成 `n` 行源码，从 `line 1` 到 `line n`，用换行连接且末尾不留换行——
/// 这样最后一行看起来仍“在路上”。
fn source_lines(n: usize) -> String {
    (1..=n)
        .map(|i| format!("line {i}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// 构造只含一次流式 `write` 的草稿；`content` 是当前已到达的内容，
/// 字符串流是否已经闭合由 `closed` 决定。
fn streamed_drafts(path: &str, content: &str, closed: bool) -> ToolDrafts {
    let encoded = serde_json::to_string(content).expect("a string encodes");
    let content = if closed {
        format!("{encoded}}}")
    } else {
        encoded[..encoded.len() - 1].to_string()
    };
    let path = serde_json::to_string(path).expect("a string encodes");
    let mut drafts = ToolDrafts::default();
    drafts.push(&ToolCallFragment {
        index: 0,
        name: "write".to_string(),
        arguments: format!(r#"{{"path":{path},"content":{content}"#),
    });
    drafts
}

/// 取出 `drafts` 里唯一的那条预览。
fn only_draft(drafts: &ToolDrafts) -> &ToolDraft {
    drafts.previews().next().expect("a preview")
}

/// 调用仍在生成时，流式区里该单元格的样子。
fn live_cell(draft: &ToolDraft) -> Vec<Line<'static>> {
    draft_cell_lines(
        draft,
        None,
        Some(Duration::ZERO),
        WIDTH,
        &PathDisplay::VERBATIM,
        false,
    )
}

/// 把每行压成纯文本。
fn plain_rows(lines: &[Line]) -> Vec<String> {
    lines.iter().map(plain).collect()
}

/// 已完成的 `write`——把 `content` 提交到 `path`——走普通内联单元格，
/// 使用执行器自己的报告。
fn finished_call(path: &str, content: &str) -> ToolCall {
    ToolCall {
        name: "Write".to_string(),
        args: path.to_string(),
        status: ToolStatus::Ok,
        output: zeroth_tools::write_report(path, content),
        timestamp: String::new(),
        shell: false,
        truncated: false,
        context_output: None,
        arguments: None,
        approval_note: None,
        batch: None,
        call_id: None,
        position: None,
        run: zeroth_model::events::ToolRun::default(),
    }
}

/// 带行号的正文行开头的那个编号。
fn leading_number(row: &str) -> Option<usize> {
    row.split_whitespace().next()?.parse().ok()
}

#[test]
fn a_live_write_keeps_only_its_newest_ten_rows_with_a_running_count() {
    let drafts = streamed_drafts("a.py", &source_lines(17), false);
    let rendered = plain_rows(&live_cell(only_draft(&drafts)));
    assert_eq!(rendered[0], "● Write(a.py)");
    assert_eq!(rendered[1], "  ⎿  Writing 17 lines…");
    // 窗口的末行正是仍在到达的那一行。
    let numbered: Vec<Option<usize>> = rendered[2..]
        .iter()
        .map(|row| leading_number(row))
        .collect();
    assert_eq!(
        numbered,
        (8..=17).map(Some).collect::<Vec<_>>(),
        "the window ends at the line still arriving: {rendered:#?}"
    );
    assert!(rendered[rendered.len() - 1].ends_with("line 17"));
}

#[test]
fn arriving_lines_push_the_window_down_the_file() {
    // 每种到达行数下，窗口首行的编号和总行数。
    let first_row = |n: usize| {
        let drafts = streamed_drafts("a.py", &source_lines(n), false);
        let rendered = plain_rows(&live_cell(only_draft(&drafts)));
        (leading_number(&rendered[2]), rendered.len())
    };
    assert_eq!(first_row(3), (Some(1), 5), "a short file shows whole");
    assert_eq!(first_row(10), (Some(1), 12));
    assert_eq!(first_row(11), (Some(2), 12), "the oldest row gives way");
    assert_eq!(first_row(40), (Some(31), 12));
}

#[test]
fn a_closed_stream_shows_the_same_head_as_the_committed_cell() {
    let content = format!("{}\n", source_lines(17));
    let drafts = streamed_drafts("a.py", &content, true);
    let live = live_cell(only_draft(&drafts));
    let committed = tool_lines(
        &finished_call("a.py", &content),
        WIDTH,
        &PathDisplay::VERBATIM,
    );
    // 表头两边相同，只有转角那行在提交时换词。
    assert_eq!(plain(&live[0]), plain(&committed[0]), "the same header");
    assert_eq!(plain(&live[1]), "  ⎿  Writing 17 lines…");
    assert_eq!(
        plain(&committed[1]),
        "  ⎿  Wrote 17 lines to a.py",
        "only the corner row changes when it commits"
    );
    assert_eq!(
        live[2..],
        committed[2..],
        "the body is the committed peek, row for row and style for style"
    );
    assert!(plain(&live[live.len() - 1]).contains("+7 lines (ctrl+o to expand)"));
}

#[test]
fn the_window_is_coloured_as_if_the_whole_file_were_visible() {
    // 第 1 行开启、第 9 行闭合的文档字符串，使第 6 到第 8 行属于字符串；
    // 若高亮器从窗口顶部重新开始，就会把它们误当成代码。
    let content = "\"\"\"A module whose docstring\nruns long\n\nso that\nits middle\nfalls\ninside\nthe window\n\"\"\"\n\n\nimport os\n\n\ndef f():\n    return os.sep\n";
    let drafts = streamed_drafts("m.py", content, false);
    let live = live_cell(only_draft(&drafts));
    let whole = crate::ui::tool::tool_full_lines(
        &finished_call("m.py", content),
        WIDTH,
        &PathDisplay::VERBATIM,
    );
    // 在同编号的已完成展开行里，取每一行的颜色。
    let body: Vec<&Line> = live[2..].iter().collect();
    for row in body {
        let n = leading_number(&plain(row)).expect("a numbered row");
        let counterpart = whole
            .iter()
            .find(|line| leading_number(&plain(line)) == Some(n))
            .expect("the committed expansion numbers every line");
        let color_strip = |line: &Line| -> Vec<(String, Option<Color>)> {
            line.spans
                .iter()
                .map(|span| (span.content.to_string(), span.style.fg))
                .collect()
        };
        assert_eq!(
            color_strip(row),
            color_strip(counterpart),
            "line {n} wears the colours the whole file gives it"
        );
    }
}

#[test]
fn an_arriving_long_line_keeps_its_newest_rows() {
    // 窗口取文件当下的最后 FILE_PEEK_LINES 行，所以仍在到达的长行会把
    // 刚到的文字留在底行。旧实现按行裁剪，只显示该行前三行再挂 `…`，
    // 新到的内容一点都看不到。现在不裁剪：放不下的行直接从窗口顶部滚出。
    let content = format!("short\n{}{}", "a".repeat(500), "b".repeat(500));
    let drafts = streamed_drafts("a.txt", &content, false);
    let rendered = plain_rows(&live_cell(only_draft(&drafts)));
    let body = &rendered[2..];
    assert_eq!(body.len(), FILE_PEEK_LINES, "{rendered:#?}");
    assert!(
        !body.iter().any(|row| row.contains('…')),
        "no cut marker: {rendered:#?}"
    );
    // 最后到达的 500 个 b 全部在窗口里。
    assert_eq!(
        body.iter()
            .map(|row| row.matches('b').count())
            .sum::<usize>(),
        500,
        "everything that arrived last shows: {rendered:#?}"
    );
    assert!(
        body[body.len() - 1].ends_with('b'),
        "the newest text is on the bottom row: {rendered:#?}"
    );
}

#[test]
fn wrapped_lines_still_leave_the_newest_whole_view_rows_in_the_window() {
    // 注意单位是显示行而非源码行：即使某行发生换行，窗口仍恰好是 Ctrl+O
    // 会显示的最后 FILE_PEEK_LINES 个显示行，哪怕顶行只是某个已滚出的
    // 长行的结尾。
    let content = format!("{}\nshort\n{}\nend", "p".repeat(300), "q".repeat(500));
    let drafts = streamed_drafts("a.txt", &content, false);
    let whole = draft_cell_lines(
        only_draft(&drafts),
        None,
        None,
        WIDTH,
        &PathDisplay::VERBATIM,
        true,
    );
    let tail = live_cell(only_draft(&drafts));
    assert_eq!(
        tail[2..],
        whole[whole.len() - FILE_PEEK_LINES..],
        "the newest rows, styles and all: {:#?}",
        plain_rows(&tail)
    );
}

#[test]
fn a_completed_write_with_a_long_line_matches_the_committed_head() {
    // 头部与已提交单元格遵循同一条 peek 规则：peek 起始于长行时，只显示
    // 十行剩余空间，然后在那里剪断（`docs/ui/long-lines.md` §8）。调用
    // 解析前后，单元格完全一致。
    let mut content = String::new();
    for i in 1..=12 {
        if i == 8 {
            content.push_str(&"y".repeat(400));
        } else {
            content.push_str(&format!("line {i}"));
        }
        content.push('\n');
    }
    let drafts = streamed_drafts("a.txt", &content, true);
    let live = live_cell(only_draft(&drafts));
    let committed = tool_lines(
        &finished_call("a.txt", &content),
        WIDTH,
        &PathDisplay::VERBATIM,
    );
    assert_eq!(
        live[2..],
        committed[2..],
        "row for row: {:#?}",
        plain_rows(&live)
    );
    let body = &plain_rows(&live)[2..];
    // 十行正文之上还有一行提示。
    assert_eq!(body.len(), FILE_PEEK_LINES + 1, "ten rows over the hint");
    let ys: usize = body.iter().map(|row| row.matches('y').count()).sum();
    assert_eq!(ys, 71 + 71 + 70, "line 8's three rows: {body:#?}");
    assert!(body[FILE_PEEK_LINES - 1].ends_with('…'), "{body:#?}");
}

#[test]
fn a_completed_single_huge_line_uses_the_committed_cut() {
    // 一整行比 peek 还高：头部取前十行，在第十行剪断，下面是不带计数的
    // 提示——与已提交单元格完全相同。
    let content = "x".repeat(2_000);
    let drafts = streamed_drafts("a.min.js", &content, true);
    let live = live_cell(only_draft(&drafts));
    let committed = tool_lines(
        &finished_call("a.min.js", &content),
        WIDTH,
        &PathDisplay::VERBATIM,
    );
    assert_eq!(
        live[2..],
        committed[2..],
        "row for row: {:#?}",
        plain_rows(&live)
    );
    assert_eq!(
        live.len(),
        2 + FILE_PEEK_LINES + 1,
        "{:#?}",
        plain_rows(&live)
    );
    assert_eq!(plain(&live[live.len() - 1]).trim(), "… (ctrl+o to expand)");
}

#[test]
fn with_no_content_yet_the_corner_only_says_writing() {
    let mut drafts = ToolDrafts::default();
    drafts.push(&ToolCallFragment {
        index: 0,
        name: "write".to_string(),
        arguments: r#"{"path":"a.py","#.to_string(),
    });
    let rendered = plain_rows(&live_cell(only_draft(&drafts)));
    assert_eq!(rendered, ["● Write(a.py)", "  ⎿  Writing…"]);
}

#[test]
fn the_path_appears_in_the_header_only_once_the_string_closes() {
    let mut drafts = ToolDrafts::default();
    drafts.push(&ToolCallFragment {
        index: 0,
        name: "write".to_string(),
        arguments: r#"{"path":"/tmp/half"#.to_string(),
    });
    let rendered = plain_rows(&live_cell(only_draft(&drafts)));
    assert_eq!(rendered[0], "● Write");
}

#[test]
fn the_header_formats_the_path_as_the_session_shows_paths() {
    let drafts = streamed_drafts("/home/u/proj/src/a.py", "x = 1\n", false);
    let paths = PathDisplay::new("/home/u/proj", Some("/home/u".into()));
    let rendered = plain_rows(&draft_cell_lines(
        only_draft(&drafts),
        None,
        None,
        WIDTH,
        &paths,
        false,
    ));
    assert_eq!(rendered[0], "● Write(src/a.py)");
}

#[test]
fn a_queued_write_keeps_its_header_while_waiting() {
    let content = format!("{}\n", source_lines(12));
    let mut drafts = streamed_drafts("a.py", &content, true);
    drafts.adopt(["Write"]);
    let queued = drafts.queued().next().expect("an adopted draft");
    let waiting = ToolCall {
        status: ToolStatus::Waiting,
        output: String::new(),
        ..finished_call("a.py", &content)
    };
    let rendered = draft_cell_lines(
        queued,
        Some(&waiting),
        None,
        WIDTH,
        &PathDisplay::VERBATIM,
        false,
    );
    let committed = tool_lines(
        &finished_call("a.py", &content),
        WIDTH,
        &PathDisplay::VERBATIM,
    );
    assert_eq!(plain(&rendered[1]), "  ⎿  Waiting…");
    assert_eq!(rendered[2..], committed[2..]);
}

/// 一段长文档字符串，后面再接代码：若 peek 在首行与末行之间丢失了语法
/// 状态，就会把后面的代码染成字符串颜色。
fn docstring_then_code() -> String {
    let mut text = String::from("def f():\n    \"\"\"Doc\n");
    for i in 0..60 {
        text.push_str(&format!("    still doc {i}\n"));
    }
    text.push_str("    \"\"\"\n");
    for i in 0..20 {
        text.push_str(&format!("    value_{i} = compute({i})  # step {i}\n"));
    }
    text
}

#[test]
fn the_cell_rows_match_the_ctrl_o_view_row_for_row() {
    // 流式区只给单元格显示的那几行上色（`docs/architecture/memory.md`）；
    // 它显示的行必须与给所有行上色的 Ctrl+O 视图完全一致，无论行内容还是
    // 样式。
    let body_of = |lines: &[Line<'static>]| lines[2..].to_vec();
    let content = docstring_then_code();
    let open = streamed_drafts("a.py", &content, false);
    let whole = body_of(&draft_cell_lines(
        only_draft(&open),
        None,
        None,
        WIDTH,
        &PathDisplay::VERBATIM,
        true,
    ));
    let tail = body_of(&live_cell(only_draft(&open)));
    assert_eq!(tail.len(), FILE_PEEK_LINES);
    assert_eq!(tail, whole[whole.len() - tail.len()..], "the newest rows");

    let closed = streamed_drafts("a.py", &content, true);
    let whole = body_of(&draft_cell_lines(
        only_draft(&closed),
        None,
        None,
        WIDTH,
        &PathDisplay::VERBATIM,
        true,
    ));
    let mut head = body_of(&live_cell(only_draft(&closed)));
    // 头部以提示行收尾。
    assert!(
        plain(&head.pop().expect("the hint")).contains("ctrl+o to expand"),
        "the head closes on the hint"
    );
    assert_eq!(head, whole[..head.len()], "the first rows");
}

#[test]
fn ctrl_o_streams_the_entire_file() {
    let drafts = streamed_drafts("a.py", &source_lines(17), false);
    let rendered = plain_rows(&draft_cell_lines(
        only_draft(&drafts),
        None,
        None,
        WIDTH,
        &PathDisplay::VERBATIM,
        true,
    ));
    let numbered: Vec<Option<usize>> = rendered[2..]
        .iter()
        .map(|row| leading_number(row))
        .collect();
    assert_eq!(numbered, (1..=17).map(Some).collect::<Vec<_>>());
    assert!(!rendered.iter().any(|row| row.contains("ctrl+o to expand")));
}

#[test]
fn a_huge_streaming_line_tail_keeps_within_the_frame_budget() {
    // 流式区每帧都会重建流式 write 单元格好几次，所以窗口不能为显示长行
    // 末尾就处理整行：长可打印行的尾部靠算术定位，而不是把它丢弃的那些
    // 显示行整体换行算一遍（`docs/ui/long-lines.md` §7）。整行换行时，
    // 这条约 1 MB 的行每次构建要花几十毫秒。
    let content = "{\"k\":123,\"deep\":[1,2,3]},".repeat(40_000);
    let drafts = streamed_drafts("a.json", &content, false);
    let streaming = only_draft(&drafts);
    // 高亮缓存的首次填充对应“这一行到达”，不计入帧预算。
    assert_eq!(live_cell(streaming).len(), 2 + FILE_PEEK_LINES);
    let frames = 10u32;
    let start = std::time::Instant::now();
    for _ in 0..frames {
        assert_eq!(live_cell(streaming).len(), 2 + FILE_PEEK_LINES);
    }
    let per_build = start.elapsed() / frames;
    println!("the streaming cell of a 1 MB line: {per_build:?} per build");
    assert!(
        per_build < std::time::Duration::from_millis(10),
        "one build of the streaming cell took {per_build:?} — the tail is \
         wrapping the whole line again"
    );
}

#[test]
fn a_huge_completed_line_head_keeps_within_the_frame_budget() {
    // 内容到齐后，流式区改为显示头部，并在调用等待、运行期间继续按帧
    // 重建。头部就是该行的前十行，到第十行剪断（`docs/ui/long-lines.md`
    // §8），所以构建只包装这十行就停；若为保留这十行而包装整条约 1 MB
    // 的长行，每次构建要花几十毫秒。
    let content = "{\"k\":123,\"deep\":[1,2,3]},".repeat(40_000);
    let drafts = streamed_drafts("a.json", &content, true);
    let finished = only_draft(&drafts);
    // 高亮缓存的首次填充对应“这一行到达”，不计入帧预算。
    assert_eq!(live_cell(finished).len(), 2 + FILE_PEEK_LINES + 1);
    let frames = 10u32;
    let start = std::time::Instant::now();
    for _ in 0..frames {
        assert_eq!(live_cell(finished).len(), 2 + FILE_PEEK_LINES + 1);
    }
    let per_build = start.elapsed() / frames;
    println!("the finished cell of a 1 MB line: {per_build:?} per build");
    assert!(
        per_build < std::time::Duration::from_millis(10),
        "one build of the finished cell took {per_build:?} — the head is \
         wrapping the whole line again"
    );
}
