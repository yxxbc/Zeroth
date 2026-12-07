use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use zeroth::app::App;
use zeroth::ui;

use super::{
    ConversationView, FULL_TAIL_MAX_LINES, Session, frame_history, live_region_height,
    trim_full_tail_to_cap,
};

#[test]
fn a_purge_rebuild_drops_the_surface_caches() {
    // `reflow` 会清空屏幕，所以缓存的 surface 不再被认为
    // 还在屏幕上。普通的 overlay 返回从不调用它
    //（`docs/research/tui-rendering.md`）。
    let mut view = ConversationView::default();
    let area = Rect::new(0, 0, 10, 1);
    {
        let mut scene = ui::Scene::new(area, &mut view.live_cache);
        scene.surface(ui::SurfaceId::Footer, area, 1, |_, _| {});
    }
    assert_eq!(view.live_cache.len(), 1);
    view.purge_surface_caches();
    assert!(view.live_cache.is_empty(), "the live cache is dropped");
}

#[test]
fn an_expanded_cell_never_pushes_its_own_header_off_the_top() {
    // workspace 目标 `docs/ui/conversation-tool-details-and-pin.md`
    // 承认的问题：展开的 cell 比窗口更高时，可能把窗口顶部钳到
    // **低于** cell 第一行的位置，就在打开它的那次点击之后
    // 把它自己的 header 滚走。锚点在每种情况下都保持
    // item 的第一行可见。
    let top = |item, row, len, area| Session::expanded_anchor_top(item, row, len, area);
    // 普通情况：被点击的行被精确还原。
    assert_eq!(top(100, 5, 200, 20), Some(95));
    // 靠近末尾的高 cell：follow-tail 钳制会把它的第一
    // 行放到窗口之上，所以窗口改为从该 item 开始。
    let tall = top(10, 5, 200, 20).expect("the item anchors");
    assert!(10 >= tall, "the item's first line is on screen: {tall}");
    // 点击行已位于最后一页的 item 跟随
    // tail；follow-tail 窗口仍然从该 item 处或其上方开始。
    let tail_len = 200;
    let window = 20;
    let item = 190;
    assert_eq!(top(item, 5, tail_len, window), None);
    let follow_top = tail_len - window;
    assert!(
        item >= follow_top,
        "the follow-tail window starts at the item or above: {follow_top}"
    );
    // 整个 tail 放得下：无需锚定。
    assert_eq!(top(3, 0, 10, 20), None);
    // 最前面的 item 仍位于顶部，绝不会在其下方。
    assert_eq!(top(0, 3, 100, 20), Some(0));
}

/// 一个全屏 app，带一个已打开的 thinking 阶段。
fn thinking_app() -> App {
    let mut app = App::new();
    app.set_fullscreen(true);
    app.begin_stream();
    app.begin_reasoning();
    app.push_thinking(
        "Interesting: tmux output missing version. Let me check tmux and also run a \
             quick sanity test to demonstrate. The user wants all capabilities shown: read \
             code, run a targeted test, use a subagent, web search. Let me check the \
             uncommitted docs changes too.",
    );
    app
}

/// 仅根据 `ui` 的计数算出的区域高度，取它实际绘制的宽度——
/// 即边界必须预留的量。这里单独写出，而不是从
/// [`live_region_height`] 读回，这样两者相互独立。
fn wanted_height(app: &App, painted_w: u16, term_h: u16) -> u16 {
    let band = ui::band_rows(app, painted_w);
    ui::live_height(
        &app.editor.input,
        painted_w,
        term_h,
        ui::strip_has_status(app),
        ui::fitted_preview_rows(app, painted_w, term_h),
        ui::hang_rows(app, painted_w),
        ui::queued_rows(app, painted_w),
        ui::toast_rows(app),
        band,
        ui::footer_rows(app, band),
        ui::agent_list_rows(app),
    )
}

#[test]
fn a_fresh_view_rebuilds_the_same_frame_rows_from_the_app_and_a_width() {
    // `docs/architecture/core-host-split.md` 的第 1 阶段：frame cache 是
    // 一个由 `App` 加宽度派生出的 view 值，所以第二个全新 view
    // 绘出的 history 行与增量构建的那个相同——
    // 而 cache 命中也是同样的行。
    use zeroth::app::{HistoryItem, Message, Role};
    let mut app = App::new();
    app.set_fullscreen(true);
    for (role, text) in [
        (Role::User, "what does the parser do here?"),
        (
            Role::Assistant,
            "It peeks one token ahead, so the tag it records is the one the \
                 parser sees later.",
        ),
    ] {
        app.conversation.history.push(HistoryItem::Message(Message {
            role,
            text: text.to_string(),
            timestamp: "10:00 AM".to_string(),
            images: Vec::new(),
        }));
    }
    let plain = |lines: &[ratatui::text::Line<'static>]| -> Vec<String> {
        lines
            .iter()
            .map(|line| line.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect()
    };
    let mut built = ConversationView::default();
    frame_history(&app, &mut built, 80);
    let first = plain(&built.full_tail.as_ref().expect("built").lines);
    // cache 命中不重建任何东西，绘制同样的行。
    frame_history(&app, &mut built, 80);
    let cached = plain(&built.full_tail.as_ref().expect("cached").lines);
    // 全新 view 从 app 和宽度重新派生它们。
    let mut fresh = ConversationView::default();
    frame_history(&app, &mut fresh, 80);
    let again = plain(&fresh.full_tail.as_ref().expect("rebuilt").lines);
    assert_eq!(first, cached, "a cache hit repaints the same rows");
    assert_eq!(
        first, again,
        "a fresh view derives the same rows from App + width"
    );
    assert!(!first.is_empty(), "the fixture paints something");
}

#[test]
fn full_tail_cap_drops_oldest_rows_and_shifts_prompts() {
    use std::sync::Arc;

    let mut lines: Vec<ratatui::text::Line<'static>> = (0..FULL_TAIL_MAX_LINES + 5)
        .map(|i| ratatui::text::Line::from(format!("line {i}")))
        .collect();
    let mut prompts = vec![
        ui::UserPrompt {
            start: 0,
            end: 2,
            text: Arc::from("dropped"),
        },
        ui::UserPrompt {
            start: 3,
            end: 7,
            text: Arc::from("straddles the cut"),
        },
        ui::UserPrompt {
            start: FULL_TAIL_MAX_LINES + 2,
            end: FULL_TAIL_MAX_LINES + 4,
            text: Arc::from("kept"),
        },
    ];
    let mut items = vec![(0, 2, 0), (3, 4, 1), (FULL_TAIL_MAX_LINES + 2, 2, 2)];

    assert_eq!(
        trim_full_tail_to_cap(&mut lines, &mut prompts, &mut items),
        5,
        "the returned drop count feeds the scroll-state rebase"
    );
    assert_eq!(lines.len(), FULL_TAIL_MAX_LINES);
    assert_eq!(prompts.len(), 2, "a prompt wholly cut away is dropped");
    assert_eq!((prompts[0].start, prompts[0].end), (0, 2));
    assert_eq!(
        (prompts[1].start, prompts[1].end),
        (FULL_TAIL_MAX_LINES - 3, FULL_TAIL_MAX_LINES - 1)
    );
    assert_eq!(items.len(), 2);
    assert_eq!(items[0], (0, 2, 1));
}

fn line_text(line: &ratatui::text::Line<'static>) -> String {
    line.spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect()
}

/// 一个超过尾部上限的全屏会话：跟随尾部时头部被裁掉，因此 `FullTail::trimmed`
/// 非零，且最后 `kept` 行按裁剪后的行号记。
fn capped_session(kept: usize) -> App {
    use zeroth::app::{HistoryItem, Message, Role};

    let mut app = App::new();
    app.set_fullscreen(true);
    let body = (0..FULL_TAIL_MAX_LINES + kept)
        .map(|i| format!("row {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    app.conversation.history.push(HistoryItem::Message(Message {
        role: Role::Assistant,
        text: body,
        timestamp: "10:00 AM".to_string(),
        images: Vec::new(),
    }));
    app
}

#[test]
fn scrolling_a_trimmed_tail_restores_the_head_without_jumping() {
    // 跟随尾部时尾部被裁到 `FULL_TAIL_MAX_LINES`；一旦滚动把 `full_top` 变成
    // `Some`，重建会恢复完整尾部。裁剪后的行号必须平移到未裁剪的行空间，
    // 否则轻滑一格就会跳到差出整个被裁头部的陌生位置
    // （`docs/ui/redesign.md` §1.10）。
    let app = capped_session(200);
    let mut view = ConversationView::default();
    frame_history(&app, &mut view, 80);
    let (trimmed, tail_len) = {
        let tail = view.full_tail.as_ref().expect("built");
        assert!(tail.trimmed_head, "the fixture exceeds the cap");
        assert!(tail.trimmed > 0);
        (tail.trimmed, tail.lines.len())
    };
    let top_in_tail = tail_len - 10;
    let before = line_text(&view.full_tail.as_ref().expect("built").lines[top_in_tail]);

    view.full_top = Some(top_in_tail);
    frame_history(&app, &mut view, 80);

    let tail = view.full_tail.as_ref().expect("rebuilt");
    assert!(!tail.trimmed_head, "scrolling up restores the trimmed head");
    assert_eq!(tail.trimmed, 0);
    assert_eq!(
        view.full_top,
        Some(top_in_tail + trimmed),
        "the row under the viewport top is unchanged"
    );
    assert_eq!(
        line_text(&tail.lines[view.full_top.expect("anchored")]),
        before
    );
}

#[test]
fn a_rebuild_that_trims_more_keeps_a_pending_anchor_on_its_own_row() {
    // 点击展开一张卡片会挂起 `full_anchor`（此时仍在跟随尾部）。随后提交的新行
    // 让头部裁掉更多，挂起锚点的行号必须跟着平移，点击的那一行才会留原处。
    use zeroth::app::{HistoryItem, Message, Role};

    let mut app = capped_session(200);
    let mut view = ConversationView::default();
    frame_history(&app, &mut view, 80);
    let trimmed_before = view.full_tail.as_ref().expect("built").trimmed;
    let anchor_line = view.full_tail.as_ref().expect("built").lines.len() - 100;
    let before = line_text(&view.full_tail.as_ref().expect("built").lines[anchor_line]);
    view.full_anchor = Some((anchor_line, 7));

    app.conversation.history.push(HistoryItem::Message(Message {
        role: Role::Assistant,
        text: (0..80)
            .map(|i| format!("new row {i}"))
            .collect::<Vec<_>>()
            .join("\n"),
        timestamp: "10:01 AM".to_string(),
        images: Vec::new(),
    }));
    frame_history(&app, &mut view, 80);

    let tail = view.full_tail.as_ref().expect("rebuilt");
    assert!(
        tail.trimmed > trimmed_before,
        "the fixture trims more head rows"
    );
    let (line, screen_row) = view.full_anchor.expect("the pending anchor is kept");
    assert_eq!(screen_row, 7);
    assert_eq!(line, anchor_line - (tail.trimmed - trimmed_before));
    assert_eq!(line_text(&tail.lines[line]), before);
}

#[test]
fn a_held_read_group_is_not_drawn_as_settled_history() {
    // 全屏从 history 重建，然后追加 live cell。
    // held 的 read/search 组是 live 那一半，所以已定稿的那一半必须
    // 在它之前停下——直接使用 `&app.conversation.history` 会把同一组画两次
    //（`docs/ui/full-screen.md` *A held group is one cell*）。
    use zeroth::app::ToolPlacement;
    let mut app = App::new();
    app.set_fullscreen(true);
    app.begin_stream();
    app.start_tool(
        "Read",
        "held-once-marker",
        Some(r#"{"path":"/tmp/held-once-marker"}"#),
    );
    app.end_tool("body", true);
    assert!(
        matches!(app.place_resolved_tool(), ToolPlacement::Held),
        "the read opens a group"
    );
    let mut view = ConversationView::default();
    frame_history(&app, &mut view, 80);
    let text: String = view
        .full_tail
        .as_ref()
        .expect("built")
        .lines
        .iter()
        .flat_map(|line| line.spans.iter().map(|span| span.content.as_ref()))
        .collect::<Vec<_>>()
        .join(
            "
",
        );
    assert!(
        !text.contains("held-once-marker"),
        "the held read is not settled history: {text}"
    );
}

#[test]
fn the_live_region_reserves_its_height_at_the_width_it_paints() {
    // 报告的 bug：live 区域的高度按**全屏宽度**预留，却按更窄的宽度
    // 绘制，于是 thinking block 折成的显示行比预留多一行——strip 的
    // 底部锚定流保留了最新的行、丢掉了 `● Thinking…` 开头
    // （`docs/ui/strip-flow.md`、`docs/ui/full-screen.md`）。
    //
    // 侧栏删除后，live 区域就是全屏宽度；测试仍然锁住“预留宽度 =
    // 绘制宽度”这条边界决策，防止将来再出现第二次宽度。
    let app = thinking_app();
    let term_h = 31;
    let widths = [80u16, 96, 111, 112, 120, 149, 160, 180, 200];
    for screen_w in widths {
        let screen = Rect::new(0, 0, screen_w, term_h);
        let reserved = live_region_height(&app, screen);
        let want = wanted_height(&app, screen_w, term_h);
        let mut buf = Buffer::empty(Rect::new(0, 0, screen_w, reserved));
        ui::render_workspace_live(buf.area, &mut buf, &app, Some(&[]));
        let painted: Vec<String> = (0..reserved)
            .map(|y| (0..screen_w).map(|x| buf[(x, y)].symbol()).collect())
            .collect();
        assert_eq!(
            reserved,
            want,
            "screen_w={screen_w}: the region reserved {reserved} rows but its \
             content needs {want}\n{}",
            painted.join("\n")
        );
        // block 本身已是 conversation 的一部分，按绘制宽度构建：
        // 它的 header 打头，每一行都放得下
        //（`docs/ui/full-screen.md` *Live cells ride the conversation*）。
        let block = ui::conversation_live_lines(&app, screen_w);
        let texts: Vec<String> = block
            .iter()
            .map(|line| line.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect();
        assert!(
            texts.first().is_some_and(|row| row.contains("Thinking…")),
            "screen_w={screen_w}: the block's header is missing\n{}",
            texts.join("\n")
        );
        for line in &block {
            assert!(
                line.width() <= usize::from(screen_w),
                "screen_w={screen_w}: {:?} overflows",
                line.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
            );
        }
    }
}

#[test]
fn turn_top_anchor_pins_long_streaming_reply_and_releases_on_new_turn() {
    let mut view = ConversationView::default();
    view.full_prompts.push(ui::UserPrompt {
        start: 10,
        end: 11,
        text: "hello".into(),
    });

    // 短回复能放进 viewport：继续跟随底部。
    super::Session::update_turn_top_anchor(&mut view, 25, 20, true, 14);
    assert_eq!(view.full_top, None);
    assert!(!view.full_auto_anchor);

    // 回复增长超出 viewport：固定在回复起点（11）。
    super::Session::update_turn_top_anchor(&mut view, 35, 20, true, 24);
    assert_eq!(view.full_top, Some(11));
    assert!(view.full_auto_anchor);
    assert_eq!(view.full_paused_turn, Some(10));

    // 用户手动滚到底部：本回合剩余时间里保持不固定。
    view.full_top = None;
    view.full_auto_anchor = false;
    super::Session::update_turn_top_anchor(&mut view, 40, 20, true, 29);
    assert_eq!(view.full_top, None);

    // 若处于自动锚定且新回合到来，释放锚点以跟随新回合。
    view.full_top = Some(10);
    view.full_auto_anchor = true;
    view.full_prompts.push(ui::UserPrompt {
        start: 45,
        end: 46,
        text: "next".into(),
    });
    super::Session::update_turn_top_anchor(&mut view, 50, 20, true, 4);
    assert_eq!(view.full_top, None);
    assert!(!view.full_auto_anchor);
}

#[test]
fn frame_history_excludes_streaming_text_so_tailed_with_stream_never_doubles_first_line() {
    let mut app = App::new();
    app.record_user_message("你是");
    app.begin_stream();
    app.push_chunk("我是 Zer");

    let mut view = ConversationView::default();
    frame_history(&app, &mut view, 80);
    let cached: Vec<String> = view
        .full_tail
        .as_ref()
        .unwrap()
        .lines
        .iter()
        .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
        .collect();
    assert!(
        !cached.iter().any(|row| row.contains("我是 Zer")),
        "frame_history must cache only finished history, never streaming text: {cached:?}"
    );
}

#[test]
fn slice_full_tail_window_spans_history_and_stream_without_cloning_all() {
    let history: Vec<ratatui::text::Line<'static>> = (0..5)
        .map(|i| ratatui::text::Line::from(format!("h{i}")))
        .collect();
    let stream: Vec<ratatui::text::Line<'static>> = (0..3)
        .map(|i| ratatui::text::Line::from(format!("s{i}")))
        .collect();
    let window = super::slice_full_tail_window(&history, &stream, 3, 7);
    let texts: Vec<String> = window.iter().map(|l| l.to_string()).collect();
    assert_eq!(texts, vec!["h3", "h4", "s0", "s1"]);
}

#[test]
fn unseen_rows_count_only_while_the_viewport_is_off_the_bottom() {
    // 底部：永远清零，且跟上长度。
    assert_eq!(super::unseen_after(false, 9, 100, 120), (0, 120));
    // 锚定中：只算增量。
    assert_eq!(super::unseen_after(true, 3, 100, 106), (9, 106));
    // 重建把长度缩回去（折叠）不算负数。
    assert_eq!(super::unseen_after(true, 4, 100, 80), (4, 80));
}

#[test]
fn the_auto_anchor_is_recomputed_from_the_replys_content_position() {
    // 锚点跟着内容走（`docs/ui/redesign.md` §1.8）：同一回合里尾部变长，
    // 视口仍停在本回合回复的首行，而不是记住的旧行号。
    let mut view = super::ConversationView::default();
    view.full_prompts.push(crate::ui::UserPrompt {
        start: 10,
        end: 14,
        text: std::sync::Arc::from("go"),
    });
    super::Session::update_turn_top_anchor(&mut view, 40, 20, true, 26);
    assert_eq!(
        view.full_top,
        Some(14),
        "anchored at the reply's first line"
    );
    super::Session::update_turn_top_anchor(&mut view, 60, 20, true, 46);
    assert_eq!(view.full_top, Some(14), "the anchor did not drift");
}

#[test]
fn the_auto_anchor_lands_on_the_answer_not_on_the_prompts_first_tool() {
    // 用户报告：一个用了工具的长回合结束后，视图停在回合开头（提问 + 工具卡），
    // 最终答复只在屏幕最底下露出一截。读者要读的是答复，所以自动锚定落在
    // 本帧答复的首行——工具段已经在它上面收成一行。
    let mut view = super::ConversationView::default();
    view.full_prompts.push(crate::ui::UserPrompt {
        start: 10,
        end: 11,
        text: std::sync::Arc::from("go"),
    });
    // 流式段从第 30 行开始（尾部 60 行、流占 30 行，比一个 20 行的视口长）。
    super::Session::update_turn_top_anchor(&mut view, 60, 20, true, 30);
    assert_eq!(view.full_top, Some(30), "the answer's first row, not 11");
    assert_eq!(view.full_paused_turn, Some(10), "still this turn's anchor");

    // 答复落地（流结束），再长出来两行 hist（回执、通知）：锚点仍落在答复上。
    view.full_answer_start = Some(41);
    super::Session::update_turn_top_anchor(&mut view, 62, 20, false, 0);
    assert_eq!(view.full_top, Some(41));
}

#[test]
fn the_anchor_releases_when_the_turn_moves_on_to_tools() {
    // 用户报告：从别的标签页切回来，视图停在原处、新调用的工具全在视口下方。
    // 长答复把它锚在答复首行是设计；答复之后又开始调工具时，过程要占屏，
    // 视图回到跟随尾部。
    let mut view = super::ConversationView::default();
    view.full_prompts.push(crate::ui::UserPrompt {
        start: 10,
        end: 11,
        text: std::sync::Arc::from("go"),
    });
    super::Session::update_turn_top_anchor(&mut view, 60, 20, true, 30);
    assert_eq!(view.full_top, Some(30), "anchored while the answer streams");
    assert!(view.full_auto_anchor);

    // 答复落地（full_answer_start 被后续工具清成 None），工具在跑：释放。
    view.full_answer_start = None;
    super::Session::update_turn_top_anchor(&mut view, 70, 20, false, 0);
    assert_eq!(view.full_top, None, "the view follows the tail again");
    assert!(!view.full_auto_anchor);

    // 新一段答复开始流：重新锚到它的首行。
    super::Session::update_turn_top_anchor(&mut view, 90, 20, true, 32);
    assert_eq!(view.full_top, Some(58));
    assert!(view.full_auto_anchor);
}
