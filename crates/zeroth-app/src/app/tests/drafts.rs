//! 模型仍在**生成**的调用：增量参数
//! 解码器，以及本轮的草稿记账（`docs/ui/write-streaming.md`）。

use super::*;
use zeroth_kernel::stream::ToolCallFragment;

/// 逐字符把 `text` 喂给全新的扫描器——这是流能造成的最坏
/// 切分，所以每种状态都要跨片段边界延续。
fn scan_chars(text: &str) -> ArgsScanner {
    let mut scanner = ArgsScanner::default();
    for c in text.chars() {
        scanner.feed(c.encode_utf8(&mut [0; 4]));
    }
    scanner
}

/// 字段解码后的值，以及它的字符串是否已闭合。
fn field(scanner: &ArgsScanner, key: &str) -> Option<(String, bool)> {
    scanner
        .field(key)
        .map(|field| (field.value.clone(), field.closed))
}

/// 完整对象能解出每个顶层字符串字段。
#[test]
fn a_whole_object_decodes_every_top_level_string_field() {
    let mut scanner = ArgsScanner::default();
    scanner.feed(r#"{"path":"/tmp/a.py","content":"x = 1\nprint(x)\n"}"#);
    assert_eq!(
        field(&scanner, "path"),
        Some(("/tmp/a.py".to_string(), true))
    );
    assert_eq!(
        field(&scanner, "content"),
        Some(("x = 1\nprint(x)\n".to_string(), true))
    );
    assert_eq!(field(&scanner, "missing"), None);
}

/// 仍在流式中的值保持打开，并持有已到达的内容。
#[test]
fn a_value_still_streaming_is_open_and_holds_what_arrived() {
    let mut scanner = ArgsScanner::default();
    scanner.feed(r#"{"path":"a.py","content":"line one\nline tw"#);
    assert_eq!(
        field(&scanner, "content"),
        Some(("line one\nline tw".to_string(), false))
    );
    scanner.feed(r#"o\n"}"#);
    assert_eq!(
        field(&scanner, "content"),
        Some(("line one\nline two\n".to_string(), true))
    );
}

/// 每个转义都能解码，哪怕被拆成一个字符一片。
#[test]
fn every_escape_decodes_even_split_one_character_at_a_time() {
    let scanner = scan_chars(
        r#"{"content":"q\" b\\ s\/ \b\f\n\r\t é=\u00e9 grin=\ud83d\ude00 snow=\u2603"}"#,
    );
    assert_eq!(
        field(&scanner, "content"),
        Some((
            "q\" b\\ s/ \u{8}\u{c}\n\r\t é=é grin=😀 snow=☃".to_string(),
            true
        ))
    );
}

/// 孤立的代理项解码为替换字符。
#[test]
fn a_lone_surrogate_decodes_as_the_replacement_character() {
    let scanner = scan_chars(r#"{"content":"a\ud83db\ude00c\ud83d"}"#);
    assert_eq!(
        field(&scanner, "content"),
        Some(("a\u{fffd}b\u{fffd}c\u{fffd}".to_string(), true))
    );
}

/// 空白、键序和跳过的值都不干扰字段。
#[test]
fn whitespace_key_order_and_skipped_values_do_not_disturb_the_fields() {
    let scanner = scan_chars(
        "{ \"meta\" : { \"a\": [1, \"}\\\"\", {\"b\": null}] } ,\n \"n\" : -12.5e3, \
         \"ok\": true, \"none\": null, \"content\" : \"body\" , \"path\":\"p.rs\" }",
    );
    assert_eq!(field(&scanner, "content"), Some(("body".to_string(), true)));
    assert_eq!(field(&scanner, "path"), Some(("p.rs".to_string(), true)));
    // 嵌套对象自己的键不算顶层字段。
    assert_eq!(field(&scanner, "a"), None);
    assert_eq!(field(&scanner, "b"), None);
}

/// 转义的键同样会被解码。
#[test]
fn an_escaped_key_is_decoded_too() {
    let scanner = scan_chars(r#"{"con\u0074ent":"x"}"#);
    assert_eq!(field(&scanner, "content"), Some(("x".to_string(), true)));
}

/// 两个同名字段取第一个。
#[test]
fn the_first_of_two_same_named_fields_is_the_one_read() {
    let scanner = scan_chars(r#"{"content":"first","content":"second"}"#);
    assert_eq!(
        field(&scanner, "content"),
        Some(("first".to_string(), true))
    );
}

/// 不是对象的文本不产生任何字段。
#[test]
fn text_that_is_not_an_object_yields_no_fields() {
    for text in [r#"["content","x"]"#, r#""content""#, "content", ""] {
        let scanner = scan_chars(text);
        assert_eq!(field(&scanner, "content"), None, "{text:?}");
    }
}

/// 字段囊括解码器必须处理的一切的对象——各种
/// 转义、代理对、字面非 ASCII、嵌套值与
/// 其它键下的标量（其中含嵌套的 `content`）、token 之间的
/// 空白、空值——供那些拿它对照
/// `serde_json` 对同一文本读取结果的测试使用。
const SAMPLES: &[&str] = &[
    r#"{"path":"/tmp/a.py","content":"def f():\n    return \"x\\y\"\n"}"#,
    r#"{"path":"a.py","content":"def f():\n\treturn \"é😀\"\n"}"#,
    r#"{"content":"tab\there é 😀 \/ \b\f\r","path":"b"}"#,
    r#"{"skip":{"content":"no","list":[1,{"z":"}"}]},"content":"ünïcödé ✓","n":3}"#,
    "{ \"meta\" : { \"a\": [1, \"}\\\"\", {\"b\": null}] } ,\n \"n\" : -12.5e3, \
     \"ok\": true, \"none\": null, \"content\" : \"body\" , \"path\":\"p.rs\" }",
    r#"  { "path" : "spaced name.txt" , "content" : "" }  "#,
];

/// 预览读取的那些键。
const KEYS: [&str; 2] = ["path", "content"];

/// `serde_json` 在整个 `json` 里为 `key` 读到的值——即标准答案。
fn serde_field(json: &str, key: &str) -> Option<String> {
    let whole: serde_json::Value = serde_json::from_str(json).expect("a valid sample");
    whole
        .get(key)
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
}

/// 所有两段切分都解出 serde 读到的内容。
#[test]
fn every_two_piece_split_decodes_what_serde_reads() {
    for json in SAMPLES {
        for at in (0..=json.len()).filter(|&at| json.is_char_boundary(at)) {
            let mut scanner = ArgsScanner::default();
            scanner.feed(&json[..at]);
            scanner.feed(&json[at..]);
            for key in KEYS {
                assert_eq!(
                    field(&scanner, key),
                    serde_field(json, key).map(|value| (value, true)),
                    "{json} split at {at}: {key}"
                );
            }
        }
    }
}

/// 解码后的值只会增长，不受切分方式影响。
#[test]
fn a_decoded_value_only_ever_grows_whatever_the_split() {
    // 渲染缓存依赖这一点：流的每个前缀都解码成完整值的一个
    // 前缀（docs/ui/write-streaming.md）——即 serde
    // 在其中读到的内容——按一次一个字符喂入，也就是流能造成的
    // 最坏切分。
    for json in SAMPLES {
        let mut scanner = ArgsScanner::default();
        let mut previous = [String::new(), String::new()];
        for c in json.chars() {
            scanner.feed(c.encode_utf8(&mut [0; 4]));
            for (key, previous) in KEYS.iter().zip(&mut previous) {
                let whole = serde_field(json, key).unwrap_or_default();
                let now = field(&scanner, key).map(|(v, _)| v).unwrap_or_default();
                assert!(
                    now.starts_with(previous.as_str()),
                    "{json}: {key} {previous:?} -> {now:?}"
                );
                assert!(
                    whole.starts_with(&now),
                    "{json}: {key} {now:?} is not a prefix of {whole:?}"
                );
                *previous = now;
            }
        }
    }
}

// --- 本轮的草稿 ---

/// 调用 `index` 的一个流式片段。
fn piece(index: usize, name: &str, arguments: &str) -> ToolCallFragment {
    ToolCallFragment {
        index,
        name: name.to_string(),
        arguments: arguments.to_string(),
    }
}

/// 各预览的路径，按顺序（路径尚未闭合的用 `?`）。
fn preview_paths(drafts: &ToolDrafts) -> Vec<String> {
    drafts
        .previews()
        .map(|draft| draft.path().unwrap_or("?").to_string())
        .collect()
}

/// 指名 write 的片段打开预览，其余流式内容继续解码。
#[test]
fn a_piece_naming_write_opens_a_preview_that_decodes_as_the_rest_streams() {
    let mut drafts = ToolDrafts::default();
    assert!(
        drafts.push(&piece(0, "write", "")),
        "naming the call opens its preview"
    );
    assert!(
        !drafts.push(&piece(0, "", r#"{"path":"/tmp/a.py","content":"one\ntw"#)),
        "a later piece of the same call opens nothing new"
    );
    let draft = drafts.previews().next().expect("one preview");
    assert_eq!(draft.name(), "write");
    assert_eq!(draft.path(), Some("/tmp/a.py"));
    assert_eq!(draft.content(), "one\ntw");
    assert!(!draft.finished(), "the content is still arriving");
    drafts.push(&piece(0, "", r#"o\n"}"#));
    let draft = drafts.previews().next().expect("one preview");
    assert_eq!(draft.content(), "one\ntwo\n");
    assert!(draft.finished(), "the content's closing quote finishes it");
}

/// 流式 write 只给它的单元格能显示的行上色。
#[test]
fn a_streaming_write_colours_only_the_lines_its_cell_can_show() {
    // 条带单元格只显示首行与最新行，所以草稿的窥视也只给
    // 这些行上色——一行的分段数约为其文本的 50 倍
    // （docs/architecture/memory.md）。只有视图要全部行时才为整个文件上色：
    // Ctrl+O、`/export`。
    let content: String = (1..=500).map(|i| format!("v{i} = {i}\n")).collect();
    let encoded = serde_json::to_string(&content).expect("a string encodes");
    let mut drafts = ToolDrafts::default();
    drafts.push(&piece(
        0,
        "write",
        &format!(
            r#"{{"path":"a.py","content":{}"#,
            &encoded[..encoded.len() - 1]
        ),
    ));
    let draft = drafts.previews().next().expect("a preview");
    let code = zeroth_text::highlight::CodeTheme::default();
    let peek = draft.highlighted_peek(Some("python"), code, 4, 10);
    assert_eq!(peek.line_count(), 500);
    assert_eq!(peek.retained(), 20, "the first ten and the newest ten");
    drop(peek);
    let whole = draft.highlighted_whole(Some("python"), code, 4);
    assert_eq!(whole.retained(), 500);
}

/// 其它工具的调用会被跟踪，但从不预览。
#[test]
fn a_call_to_any_other_tool_is_tracked_but_never_previewed() {
    let mut drafts = ToolDrafts::default();
    assert!(!drafts.push(&piece(0, "bash", r#"{"command":"ls"}"#)));
    assert_eq!(drafts.previews().count(), 0);
    assert!(drafts.push(&piece(1, "write", r#"{"path":"b.py""#)));
    assert_eq!(preview_paths(&drafts), ["b.py"]);
}

/// 首片之后才到达的名字同样会打开预览。
#[test]
fn a_name_that_arrives_after_the_first_piece_opens_the_preview_then() {
    let mut drafts = ToolDrafts::default();
    assert!(!drafts.push(&piece(0, "", r#"{"path":"#)));
    assert_eq!(drafts.previews().count(), 0);
    assert!(drafts.push(&piece(0, "write", r#""a.py","content":"x"#)));
    assert_eq!(preview_paths(&drafts), ["a.py"]);
    assert_eq!(
        drafts.previews().next().map(ToolDraft::content),
        Some("x"),
        "the pieces before the name were kept"
    );
}

/// opens_preview 预测 push 的结果，且不改变任何东西。
#[test]
fn opens_preview_predicts_push_and_changes_nothing() {
    let mut drafts = ToolDrafts::default();
    let opening = piece(0, "write", "{");
    let revision = drafts.revision();
    assert!(drafts.opens_preview(&opening));
    assert_eq!(drafts.revision(), revision, "a question moves nothing");
    assert_eq!(drafts.previews().count(), 0);
    assert!(drafts.push(&opening));
    let more = piece(0, "write", r#""path":"#);
    assert!(
        !drafts.opens_preview(&more),
        "the call is already previewed"
    );
    assert!(!drafts.opens_preview(&piece(1, "bash", "")));
    assert!(drafts.opens_preview(&piece(1, "write", "")));
}

/// 路径字符串闭合后才显示。
#[test]
fn the_path_shows_only_once_its_string_has_closed() {
    let mut drafts = ToolDrafts::default();
    drafts.push(&piece(0, "write", r#"{"path":"/home/us"#));
    assert_eq!(drafts.previews().next().and_then(ToolDraft::path), None);
    drafts.push(&piece(0, "", r#"er/a.py","#));
    assert_eq!(
        drafts.previews().next().and_then(ToolDraft::path),
        Some("/home/user/a.py")
    );
}

/// 并行 write 按打开顺序预览。
#[test]
fn parallel_writes_preview_in_the_order_they_opened() {
    let mut drafts = ToolDrafts::default();
    drafts.push(&piece(0, "write", r#"{"path":"a.py","content":"A"}"#));
    drafts.push(&piece(1, "write", r#"{"path":"b.py","content":"B"#));
    assert_eq!(preview_paths(&drafts), ["a.py", "b.py"]);
    let finished: Vec<bool> = drafts.previews().map(ToolDraft::finished).collect();
    assert_eq!(finished, [true, false]);
}

/// 封口结束所有草稿，下一片开启新一轮。
#[test]
fn sealing_finishes_every_draft_and_the_next_piece_opens_a_new_round() {
    let mut drafts = ToolDrafts::default();
    drafts.push(&piece(0, "write", r#"{"path":"a.py","content":"never clo"#));
    drafts.seal();
    assert!(
        drafts.previews().all(ToolDraft::finished),
        "a sealed round has nothing left to stream"
    );
    // 下一轮从 0 开始复用线上的槽位：它的首片绝不能
    // 接着上一轮的调用。
    assert!(drafts.push(&piece(0, "write", r#"{"path":"b.py""#)));
    assert_eq!(preview_paths(&drafts), ["b.py"]);
    assert_eq!(drafts.previews().next().map(ToolDraft::content), Some(""));
}

/// 宣告批次按每个排队 write 采纳预览。
#[test]
fn the_announced_batch_adopts_the_previews_one_per_queued_write() {
    let mut drafts = ToolDrafts::default();
    drafts.push(&piece(0, "write", r#"{"path":"a.py","content":"A"}"#));
    drafts.push(&piece(1, "bash", r#"{"command":"ls"}"#));
    drafts.push(&piece(2, "write", r#"{"path":"b.py","content":"B"}"#));
    drafts.adopt(["Write", "Bash", "Write"]);
    assert_eq!(drafts.previews().count(), 0, "the queue shows them now");
    let queued: Vec<Option<&str>> = drafts.queued().map(ToolDraft::path).collect();
    assert_eq!(queued, [Some("a.py"), Some("b.py")]);
    assert!(drafts.queued().all(ToolDraft::finished));
    drafts.resolve("Bash");
    assert_eq!(drafts.queued().count(), 2, "a bash call owns no draft");
    drafts.resolve("Write");
    let queued: Vec<Option<&str>> = drafts.queued().map(ToolDraft::path).collect();
    assert_eq!(queued, [Some("b.py")], "the front write took its own");
}

/// 与预览不匹配的批次一个也不采纳。
#[test]
fn a_batch_that_does_not_match_the_previews_adopts_none_of_them() {
    let mut drafts = ToolDrafts::default();
    drafts.push(&piece(0, "write", r#"{"path":"a.py","content":"A"}"#));
    drafts.adopt(["Write", "Write"]);
    assert_eq!(
        drafts.queued().count(),
        0,
        "a count that disagrees pairs nothing"
    );
    assert_eq!(drafts.previews().count(), 0);
    // ……而没有采纳任何东西的结算也是无操作。
    drafts.resolve("Write");
    assert!(drafts.is_empty());
}

/// clear 同时丢弃本轮与队列。
#[test]
fn clear_drops_the_round_and_the_queue_alike() {
    let mut drafts = ToolDrafts::default();
    drafts.push(&piece(0, "write", r#"{"path":"a.py","content":"A"}"#));
    drafts.adopt(["Write"]);
    drafts.push(&piece(0, "write", r#"{"path":"b.py""#));
    assert!(!drafts.is_empty());
    drafts.clear();
    assert!(drafts.is_empty());
    assert_eq!(drafts.previews().count(), 0);
    assert_eq!(drafts.queued().count(), 0);
}

/// 每次变化都推进修订号。
#[test]
fn every_change_moves_the_revision() {
    let mut drafts = ToolDrafts::default();
    let mut last = drafts.revision();
    let mut moved = |drafts: &ToolDrafts, what: &str| {
        assert!(drafts.revision() > last, "{what} must move the revision");
        last = drafts.revision();
    };
    drafts.push(&piece(0, "write", "{"));
    moved(&drafts, "a piece");
    drafts.push(&piece(0, "", r#""path":"a""#));
    moved(&drafts, "a later piece");
    drafts.seal();
    moved(&drafts, "a seal");
    drafts.adopt(["Write"]);
    moved(&drafts, "an adoption");
    drafts.resolve("Write");
    moved(&drafts, "a resolution");
    drafts.clear();
    moved(&drafts, "a clear");
}

// --- 应用的草稿：主会话的轮次（docs/ui/write-streaming.md） ---

/// 回合进行中的应用：用户消息已发出，回复已打开。
fn turn() -> App {
    let mut app = App::new();
    app.record_user_message("write the script");
    app.begin_stream();
    app
}

/// 槽位 0 上一次流式 `write`（路径 `path`、内容 `content`）的各片段。
fn write_pieces(path: &str, content: &str) -> Vec<ToolCallFragment> {
    let arguments = serde_json::json!({ "path": path, "content": content }).to_string();
    let (head, tail) = arguments.split_at(arguments.len() / 2);
    vec![piece(0, "write", head), piece(0, "", tail)]
}

/// 给定 `(线上名称, 参数)` 调用组成的一轮，即 `RoundCalls` 的命名。
fn round(calls: &[(&str, &str)]) -> Vec<zeroth_kernel::stream::RoundCall> {
    calls
        .iter()
        .enumerate()
        .map(|(i, (name, arguments))| zeroth_kernel::stream::RoundCall {
            id: format!("call_{i}"),
            name: (*name).to_string(),
            arguments: (*arguments).to_string(),
        })
        .collect()
}

/// 批次公告里针对一个单元格的条目。
fn summary(name: &str, args: &str) -> ToolCallSummary {
    ToolCallSummary {
        call_id: None,
        name: name.to_string(),
        args: args.to_string(),
    }
}

/// 流式片段计入计数的方式与旧字符串完全一致。
#[test]
fn a_streamed_piece_counts_into_the_tally_exactly_as_its_old_string_did() {
    let mut app = turn();
    let piece = piece(0, "write", r#"{"path":"a.py","content":"x"#);
    let before = app.status().expect("a live turn").tokens;
    app.push_tool_call_fragment(&piece);
    let status = app.status().expect("a live turn");
    assert_eq!(
        status.tokens - before,
        count_tokens(r#"write{"path":"a.py","content":"x"#)
    );
    assert_eq!(status.arrow, TokenArrow::Down);
}

/// 回合中的 write 打开预览并如实显示。
#[test]
fn a_write_mid_turn_opens_a_preview_and_says_so() {
    let mut app = turn();
    let mut opened = Vec::new();
    for piece in write_pieces("/tmp/a.py", "print(1)\n") {
        opened.push(app.push_tool_call_fragment(&piece));
    }
    assert_eq!(opened, [true, false], "only the naming piece opens it");
    let draft = app.tool_drafts().previews().next().expect("a preview");
    assert_eq!(draft.path(), Some("/tmp/a.py"));
    assert_eq!(draft.content(), "print(1)\n");
}

/// 空闲应用不折叠任何片段。
#[test]
fn an_idle_app_folds_no_piece() {
    let mut app = App::new();
    assert!(!app.push_tool_call_fragment(&piece(0, "write", "{")));
    assert!(app.tool_drafts().is_empty());
    assert!(app.status().is_none());
}

/// 轮次公告封口，随后批次采纳预览。
#[test]
fn the_round_announcement_seals_and_the_batch_adopts_the_previews() {
    let mut app = turn();
    for piece in write_pieces("a.py", "A\n") {
        app.push_tool_call_fragment(&piece);
    }
    app.push_tool_call_fragment(&piece(1, "bash", r#"{"command":"ls"}"#));
    app.open_round(round(&[("write", "{}"), ("bash", "{}")]));
    assert!(
        app.tool_drafts().previews().all(ToolDraft::finished),
        "the announcement finishes what streamed"
    );
    app.start_tool_batch(&[summary("Write", "a.py"), summary("Bash", "ls")]);
    assert_eq!(app.tool_drafts().previews().count(), 0);
    assert_eq!(
        app.tool_drafts()
            .queued()
            .map(ToolDraft::path)
            .collect::<Vec<_>>(),
        [Some("a.py")]
    );
}

/// 单独的工具启动采纳它的预览。
#[test]
fn a_lone_tool_start_adopts_its_preview() {
    let mut app = turn();
    for piece in write_pieces("a.py", "A\n") {
        app.push_tool_call_fragment(&piece);
    }
    app.start_tool("Write", "a.py", Some(r#"{"path":"a.py","content":"A\n"}"#));
    assert_eq!(app.tool_drafts().queued().count(), 1);
}

/// 排队的 write 解决时交出草稿。
#[test]
fn a_queued_write_gives_its_draft_up_as_it_resolves() {
    let mut app = turn();
    for piece in write_pieces("a.py", "A\n") {
        app.push_tool_call_fragment(&piece);
    }
    app.start_tool_batch(&[summary("Write", "a.py")]);
    app.start_tool("Write", "a.py", None);
    assert_eq!(app.tool_drafts().queued().count(), 1);
    app.answer_tool(
        "Wrote 1 line to a.py\n1 A",
        "File created successfully at: a.py",
    );
    assert!(
        app.tool_drafts().is_empty(),
        "the resolved call took its draft"
    );
}

/// agent 组或 task 调用会封口本轮。
#[test]
fn an_agent_group_or_a_task_call_seals_the_round() {
    let sealed = |app: &App| {
        let finished: Vec<bool> = app
            .tool_drafts()
            .previews()
            .map(ToolDraft::finished)
            .collect();
        finished == [true]
    };
    let mut app = turn();
    app.push_tool_call_fragment(&piece(0, "write", r#"{"path":"a.py","content":"op"#));
    assert!(!sealed(&app), "the content is still open");
    app.start_agent_group(true, &[]);
    assert!(sealed(&app), "an agent group");

    let mut app = turn();
    app.push_tool_call_fragment(&piece(0, "write", r#"{"path":"a.py","content":"op"#));
    app.record_task_call(
        "TaskList",
        "",
        "{}",
        "No tasks",
        true,
        zeroth_state::tasks::TaskStore::new(),
    );
    assert!(sealed(&app), "a task call");
}

/// 每个回合边缘都会丢弃草稿。
#[test]
fn every_turn_edge_drops_the_drafts() {
    let streaming = || {
        let mut app = turn();
        app.push_tool_call_fragment(&piece(0, "write", r#"{"path":"a.py","content":"op"#));
        assert!(!app.tool_drafts().is_empty());
        app
    };
    let mut app = streaming();
    app.begin_stream();
    assert!(app.tool_drafts().is_empty(), "a new turn");
    let mut app = streaming();
    app.finish_stream();
    assert!(app.tool_drafts().is_empty(), "a finished turn");
    let mut app = streaming();
    app.fail_stream("boom");
    assert!(app.tool_drafts().is_empty(), "a failed turn");
    let mut app = streaming();
    app.interrupt_turn(0);
    assert!(app.tool_drafts().is_empty(), "an interrupted turn");
    let mut app = streaming();
    app.block_prompt("no");
    assert!(app.tool_drafts().is_empty(), "a blocked prompt");
    let mut app = streaming();
    app.clear_conversation();
    assert!(app.tool_drafts().is_empty(), "/clear");
}

/// 预览过 write 之后再按 Esc 会中断，而不是撤销。
#[test]
fn an_esc_after_a_previewed_write_streamed_interrupts_rather_than_undoing() {
    // 撤销是给什么都没显示的回合用的（docs/input/interrupt.md）；文件
    // 正流进它的单元格，那就是“显示了东西”。
    let mut app = turn();
    for piece in write_pieces("a.py", "A\n") {
        app.push_tool_call_fragment(&piece);
    }
    assert!(matches!(
        app.interrupt_turn(0),
        Some(InterruptedTurn::Kept { .. })
    ));
    assert_eq!(roles(&app).first(), Some(&Role::User), "the message stays");

    // 不预览任何东西的调用（正在生成的 bash 命令）仍然
    // 保留撤销：什么都没显示。
    let mut app = turn();
    app.push_tool_call_fragment(&piece(0, "bash", r#"{"command":"ls"}"#));
    assert_eq!(app.interrupt_turn(0), Some(InterruptedTurn::Undone));
}

/// 新的批次公告替换上一个留下的排队内容。
#[test]
fn a_batch_announcement_replaces_what_an_earlier_one_left_queued() {
    // 批次*就是*队列（`App::start_tool_batch` 整体替换它），所以
    // 它的采纳也整体替换——上一轮残留的草稿绝不能
    // 与本轮的 `Write` 配对。
    let mut drafts = ToolDrafts::default();
    drafts.push(&piece(0, "write", r#"{"path":"old.py","content":"A"}"#));
    drafts.adopt(["Write"]);
    drafts.push(&piece(0, "write", r#"{"path":"new.py","content":"B"}"#));
    drafts.adopt(["Write"]);
    let queued: Vec<Option<&str>> = drafts.queued().map(ToolDraft::path).collect();
    assert_eq!(queued, [Some("new.py")]);
}

/// 排在活动 write 后面的独立调用不会借用草稿。
#[test]
fn a_lone_call_pushed_behind_a_live_write_borrows_no_draft() {
    // 配对按顺序进行，所以压在活动 `Write` 后面的调用——真实后端
    // 不会这样（它会公告批次）——不预览任何东西，
    // 而不是把对方的文件塞给任一单元格。
    let mut app = turn();
    for piece in write_pieces("a.py", "A\n") {
        app.push_tool_call_fragment(&piece);
    }
    app.start_tool("Write", "a.py", None);
    for piece in write_pieces("b.py", "B\n") {
        app.push_tool_call_fragment(&piece);
    }
    app.start_tool("Write", "b.py", None);
    let paths: Vec<Option<&str>> = app.tool_drafts().queued().map(ToolDraft::path).collect();
    assert!(
        paths.first().is_none_or(|first| *first == Some("a.py")),
        "the front Write keeps its own file or none: {paths:?}"
    );
    assert!(app.tool_drafts().previews().next().is_none());
}
