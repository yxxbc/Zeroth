//! The thinking stream's three renderers: the live block in the strip, the
//! collapsed `Thought for …` line, and its Ctrl+O expansion.
//! See `docs/ui/thinking-stream.md`.

use super::*;
use crate::ui::live::preview_lines;
use crate::ui::reasoning::{
    live_reasoning_lines, live_reasoning_lines_with_tokens, reasoning_full_lines,
    reasoning_live_full_lines,
};
use crate::ui::theme::{
    SHIMMER_SWEEP, TOOL_PULSE_PERIOD, reasoning_label_color, reasoning_shimmer_base,
};
use crate::ui::wrap::cols;
use zeroth_model::types::Reasoning;

fn thought(text: &str, secs: u64, tokens: usize) -> Reasoning {
    Reasoning {
        text: text.to_string(),
        secs,
        tokens,
        timestamp: String::new(),
    }
}

#[test]
fn the_collapsed_line_reads_thought_for_elapsed_tokens_and_the_expand_hint() {
    // The shape the feature was asked for, with the same humanizers the
    // status line and the turn summary use.
    let lines = reasoning_lines(&thought("…", 65, 1_500), 80);
    assert_eq!(lines.len(), 1, "one unwrapped line, like summary_lines");
    assert_eq!(
        plain(&lines[0]),
        "Thought for 1m 5s · 1.5k tokens (ctrl+o to expand)"
    );
}

#[test]
fn the_collapsed_line_hides_an_unknown_token_count() {
    // A backend that reported no usage and estimated nothing (an old rollout)
    // keeps the bare shape rather than claiming `· 0 tokens`.
    let lines = reasoning_lines(&thought("…", 8, 0), 80);
    assert_eq!(plain(&lines[0]), "Thought for 8s (ctrl+o to expand)");
}

#[test]
fn the_settled_line_carries_no_bullet() {
    // The `● Thinking…` header meant *something is happening*; nothing is any
    // more, so what is left is a fact about the turn — `Done for Ns`'s shape.
    let lines = reasoning_lines(&thought("…", 3, 12), 80);
    assert!(
        plain(&lines[0]).starts_with("Thought for"),
        "no bullet, no indent: {:?}",
        plain(&lines[0])
    );
}

#[test]
fn the_settled_line_is_dim_throughout() {
    // `Done for Ns`'s exact dress. A finished thought is a footnote about work
    // already done, so it settles into the transcript instead of competing
    // with the reply it sits above — the weight belongs to the live block.
    let lines = reasoning_lines(&thought("…", 3, 12), 80);
    let [span] = lines[0].spans.as_slice() else {
        panic!("one tone across the whole row, got {:?}", lines[0].spans);
    };
    assert_eq!(
        span.content,
        "Thought for 3s · 12 tokens (ctrl+o to expand)"
    );
    assert_eq!(span.style.fg, Some(reasoning_label_color()));
    assert!(!span.style.add_modifier.contains(Modifier::BOLD));
}

#[test]
fn the_transcript_expands_the_whole_chain_of_thought() {
    let reasoning = thought("first thought\n\nsecond thought", 40, 12);
    let lines = reasoning_full_lines(&reasoning, 40);
    let text: Vec<String> = lines.iter().map(plain).collect();
    assert_eq!(
        text[0], "Thought for 40s · 12 tokens",
        "the expansion drops the hint — this IS the expansion: {text:?}"
    );
    assert_eq!(
        text[1], "  ⎿  first thought",
        "the body hangs in the gutter"
    );
    assert!(
        text.iter().any(|l| l.contains("second thought")),
        "{text:?}"
    );
}

#[test]
fn the_expansion_drops_the_thoughts_blank_edges_but_keeps_its_paragraph_breaks() {
    // A model's reasoning often opens and closes on blank lines
    // (`<think>\n…\n\n</think>`). Those are not paragraph breaks: the opening
    // one pushed the `⎿` corner off the first row of thought, and the closing
    // ones stacked on the spacer the transcript puts after every item. The
    // blank line *between* two paragraphs stays.
    let reasoning = thought("\n\nfirst thought\n\nsecond thought\n\n \n", 40, 12);
    let text: Vec<String> = reasoning_full_lines(&reasoning, 40)
        .iter()
        .map(plain)
        .collect();
    assert_eq!(
        text,
        [
            "Thought for 40s · 12 tokens",
            "  ⎿  first thought",
            "",
            "     second thought",
        ]
    );
}

#[test]
fn an_open_phase_in_the_transcript_drops_its_blank_edges_too() {
    // The live expansion shares the body: a phase whose newest delta closed a
    // paragraph shows no blank row under it until the next paragraph starts.
    let text: Vec<String> = reasoning_live_full_lines("\nweighing options\n\n", 60)
        .iter()
        .map(plain)
        .collect();
    assert_eq!(text, ["● Thinking…", "  ⎿  weighing options"]);
}

#[test]
fn a_thought_closing_on_blank_lines_sits_one_blank_row_above_the_next_cell() {
    // The reported Ctrl+O screen: the thought ended on `\n\n`, and the pager
    // put three blank rows between its last line and the `● Bash(…)` under
    // it, where every other pair of cells has one.
    let mut app = App::new();
    app.begin_stream();
    app.begin_reasoning();
    app.push_thinking(
        "I need to find the current NVDA stock price, so I'll try fetching it \
         from a finance data source to verify the number before answering.\n\n",
    );
    app.finish_reasoning(0);
    app.start_tool("Bash", "curl -s -m 20 https://example.com", None);
    app.end_tool("{}", true);
    let texts: Vec<String> = transcript_lines(&app, 87)
        .iter()
        .map(|l| plain(l).trim_end().to_string())
        .collect();
    let bash = texts
        .iter()
        .position(|t| t.starts_with("● Bash("))
        .expect("the call is in the transcript");
    assert_eq!(texts[bash - 1], "", "one spacer above the call: {texts:?}");
    assert!(
        texts[bash - 2].ends_with("before answering."),
        "and the thought's last line right above it: {texts:?}"
    );
}

#[test]
fn the_transcript_label_is_the_same_dim_line_with_no_background() {
    // A thought looks like the same thing wherever you meet it: the settled
    // line wears exactly what the inline one wears, minus the expand hint.
    let lines = reasoning_full_lines(&thought("hm", 3, 12), 40);
    let [span] = lines[0].spans.as_slice() else {
        panic!("one label span, got {:?}", lines[0].spans);
    };
    assert_eq!(span.content, "Thought for 3s · 12 tokens");
    assert_eq!(span.style.fg, Some(reasoning_label_color()));
    assert!(!span.style.add_modifier.contains(Modifier::BOLD));
    assert_eq!(span.style.bg, None, "no band, no padding to the width");
}

#[test]
fn the_live_block_is_one_header_row() {
    // 运行中的思考块只占一行：正文默认不上屏（docs/ui/redesign.md §1.3.1）。
    // 屏幕同一时刻只有一处动画、一处满对比正文色，思考不该再开第二个正文区。
    let lines = live_reasoning_lines("weighing options", Duration::ZERO, 60);
    assert_eq!(lines.len(), 1, "collapsed is the header alone");
    assert_eq!(plain(&lines[0]), "● Thinking…");
}

/// Twenty one-row lines of thought, `line 1` … `line 20`.
fn twenty_lines() -> String {
    (1..=20)
        .map(|n| format!("line {n}"))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn a_long_think_never_grows_the_collapsed_block() {
    // 折叠态的高度与推理长度无关：想二十行也还是一行。
    let lines = live_reasoning_lines(&twenty_lines(), Duration::ZERO, 60);
    assert_eq!(lines.len(), 1);
    let body: Vec<String> = lines[1..].iter().map(plain).collect();
    assert!(body.is_empty(), "no tail rows under the header: {body:?}");
}

#[test]
fn expanding_opens_the_whole_thought_under_the_header() {
    // 展开（Ctrl+O / 点击）才是看全文的入口：整段推理、段落间留空行。
    let lines =
        live_reasoning_lines_with_tokens(&twenty_lines(), 0, Duration::ZERO, 60, Some(true));
    assert_eq!(plain(&lines[0]), "● Thinking… (click to collapse)");
    let body: Vec<String> = lines[1..].iter().map(plain).collect();
    assert_eq!(body.len(), 20, "every source line: {body:?}");
    assert_eq!(body[0], "  ⎿  line 1", "the corner opens the body");
    assert_eq!(body[19], "     line 20");
}

#[test]
fn the_expanded_body_wraps_long_lines_instead_of_clipping() {
    // 展开态才需要折行：窄屏上每个词都要留在视口里。
    let lines =
        live_reasoning_lines_with_tokens("alpha beta gamma", 0, Duration::ZERO, 14, Some(true));
    let body: Vec<String> = lines[1..].iter().map(plain).collect();
    assert!(body.len() > 1, "a long line wraps: {body:?}");
    for row in &body {
        assert!(cols(row) <= 14, "no row overflows the width: {row:?}");
    }
    let joined = body.join("").replace("  ", " ");
    assert!(joined.contains("alpha"), "{body:?}");
    assert!(joined.contains("gamma"), "no text is lost: {body:?}");
}

#[test]
fn the_expanded_body_keeps_paragraph_breaks() {
    let lines =
        live_reasoning_lines_with_tokens("one\n\ntwo\n\nthree", 0, Duration::ZERO, 60, Some(true));
    let body: Vec<String> = lines[1..].iter().map(plain).collect();
    assert_eq!(
        body,
        ["  ⎿  one", "", "     two", "", "     three"],
        "blank source lines stay as paragraph breaks"
    );
}

#[test]
fn a_long_think_stands_one_row_tall_in_the_strip() {
    // 预览槽只为一行的标题留高：状态条把这一行画出来，正文不进 strip。
    let mut app = App::new();
    app.begin_stream();
    app.begin_reasoning();
    app.push_thinking(&twenty_lines());
    let width = 60;
    let pv = preview_rows(&app, width);
    assert_eq!(pv, 1, "the header alone");
    let h = live_height(&app.editor.input, width, 24, true, pv, 0, 0, 0, 0, 0, 0);
    let mut buf = buffer(width, h);
    render_live(buf.area, &mut buf, &app);
    assert!(row(&buf, 0, width).starts_with("● Thinking…"));
    assert!(
        row(&buf, 1, width).trim().is_empty(),
        "the strip's gap follows at once: {:?}",
        row(&buf, 1, width)
    );
}

#[test]
fn an_opening_phase_with_no_text_yet_is_just_the_header() {
    // ThinkingStart arrives before the first delta — the block says the model
    // is thinking rather than reserving an empty row.
    let lines = live_reasoning_lines("", Duration::ZERO, 60);
    assert_eq!(lines.len(), 1);
    assert_eq!(plain(&lines[0]), "● Thinking…");
}

#[test]
fn the_live_label_stays_calm_without_competing_shimmer() {
    // Single-focal-motion principle: the status line below already animates, so
    // `Thinking…` stays calm and legible without a competing per-char shimmer.
    let early = live_reasoning_lines("x", Duration::ZERO, 60)[0].spans[1].clone();
    let later = live_reasoning_lines("x", SHIMMER_SWEEP / 3, 60)[0].spans[1].clone();
    assert_eq!(early.content, "Thinking…");
    assert_eq!(early, later);
    assert_eq!(early.style.fg, Some(reasoning_shimmer_base()));
}

#[test]
fn the_transcript_header_never_shimmers() {
    // The overlay's cache signature is clock-free, so its header must render
    // at rest — one plain label span, not a per-char wave.
    let lines = reasoning_live_full_lines("x", 60);
    assert_eq!(lines[0].spans.len(), 2, "bullet + one plain label span");
    assert_eq!(lines[0].spans[1].content, "Thinking…");
}

#[test]
fn the_live_bullet_pulses_gently_and_the_committed_one_never_does() {
    // The pulse is live-only, like a running tool's: a scrollback commit must
    // never freeze an animated frame.
    let shown = live_reasoning_lines("x", Duration::ZERO, 60)[0].spans[0].clone();
    let hidden = live_reasoning_lines("x", TOOL_PULSE_PERIOD / 2, 60)[0].spans[0].clone();
    assert_eq!(shown.content, "● ", "the live header shows its bullet");
    assert_eq!(
        hidden.content, "  ",
        "…and blanks it at the half, of its own width (docs/ui/tool-pulse.md)"
    );
    assert_eq!(
        shown.style.fg,
        Some(crate::ui::theme::tool_running_color()),
        "the shown half wears the one resting grey"
    );
    assert_eq!(
        reasoning_lines(&thought("x", 1, 1), 60)[0].spans[0]
            .style
            .fg,
        Some(reasoning_label_color()),
        "the committed line is a fixed colour — no frame of the pulse or the \
         shimmer can be frozen into scrollback"
    );
}

#[test]
fn a_live_phase_previews_in_the_strip() {
    // The strip's preview slot shows the block, and `preview_rows` sizes
    // exactly what `preview_lines` draws (the strip's debug_assert).
    let mut app = App::new();
    app.begin_stream();
    app.begin_reasoning();
    app.push_thinking("a\nb");
    let width = 60;
    let pv = preview_rows(&app, width);
    assert_eq!(pv, 1, "the header alone — the body is Ctrl+O's");
    let h = live_height(&app.editor.input, width, 24, true, pv, 0, 0, 0, 0, 0, 0);
    let mut buf = buffer(width, h);
    render_live(buf.area, &mut buf, &app);
    assert!(row(&buf, 0, width).starts_with("● Thinking…"));
    assert!(
        row(&buf, 1, width).trim().is_empty(),
        "no thought row reaches the strip: {:?}",
        row(&buf, 1, width)
    );
}

#[test]
fn a_running_tool_still_wins_the_preview_slot() {
    // Thinking always precedes the round's calls, so this never really
    // collides — but what is executing is what the user is waiting on.
    let mut app = App::new();
    app.begin_stream();
    app.begin_reasoning();
    app.push_thinking("thought");
    app.start_tool("bash", "ls", None);
    let lines = preview_lines(&app, 60, None, preview_rows(&app, 60));
    assert!(
        plain(&lines[0]).contains("bash"),
        "the running call previews: {:?}",
        plain(&lines[0])
    );
}

#[test]
fn a_settled_thought_repaints_in_the_conversation_and_the_transcript() {
    let mut app = App::new();
    app.begin_stream();
    app.begin_reasoning();
    app.push_thinking("the plan");
    app.finish_reasoning(7);
    let inline: Vec<String> =
        conversation_lines(&app.conversation.history, 60, &PathDisplay::VERBATIM, true)
            .iter()
            .map(plain)
            .collect();
    assert!(
        inline
            .iter()
            .any(|l| l.trim_start() == "Thought for 7s · 2 tokens (ctrl+o to expand)"),
        "collapsed inline: {inline:?}"
    );
    // 思考是第 1 级：比旁白/答复深一档（docs/ui/redesign.md §1.3.1）。
    let settled = inline
        .iter()
        .find(|l| l.trim_start().starts_with("Thought for"))
        .expect("the settled line");
    assert_eq!(
        cols(settled) - cols(settled.trim_start()),
        crate::ui::theme::LEVEL_INDENT,
        "the thought block is one level in: {settled:?}"
    );
    assert!(
        !inline.iter().any(|l| l.contains("the plan")),
        "the chain-of-thought never commits to scrollback: {inline:?}"
    );
    let full: Vec<String> = transcript_lines(&app, 60).iter().map(plain).collect();
    assert!(
        full.iter().any(|l| l.contains("the plan")),
        "and expands in Ctrl+O: {full:?}"
    );
}

#[test]
fn the_live_thinking_header_survives_at_every_width() {
    // The reported bug: a thinking phase painted its `⎿` body with the
    // `● Thinking…` header gone. The live region's *height* was reserved from
    // the full screen width while the paint happened at a narrower width, so
    // the block wrapped into one more row than the reservation had paid for;
    // the strip's bottom-anchored flow then kept its newest rows and dropped
    // the head (`docs/ui/thinking-stream.md`, `docs/ui/strip-flow.md`).
    //
    // The width rule lives in `ui::live_text_width`; after the sidebar cut the
    // live region is the full screen width, and the block must still lead with
    // its header at every width.
    let mut full = App::new();
    full.set_fullscreen(true);
    full.begin_stream();
    full.begin_reasoning();
    full.push_thinking(
        "Interesting: tmux output missing version. Let me check tmux and also run a \
         quick sanity test to demonstrate. The user wants all capabilities shown: read \
         code, run a targeted test, use a subagent, web search. Let me check the \
         uncommitted docs changes too.",
    );
    full.set_status_times(Duration::from_secs(12), None);
    let term_h = 31;
    for screen_w in [80u16, 96, 120, 149, 160, 180, 200] {
        let live_w = live_text_width(&full, screen_w);
        assert_eq!(
            live_w, screen_w,
            "the live region now spans the full screen"
        );
        // The strip above the composer reserves no preview slot in the
        // screen-owning mode: the block is part of the conversation now, so
        // nothing in a fixed slot can overflow and lose its head.
        assert_eq!(
            fitted_preview_rows(&full, live_w, term_h),
            0,
            "screen_w={screen_w}: the strip still reserves a preview"
        );
        // The block is built at the conversation's wrap width, so its header
        // leads and every body row fits — the invariant the reported bug
        // broke.
        let block: Vec<String> = conversation_live_lines(&full, live_w)
            .iter()
            .map(plain)
            .collect();
        assert!(
            block.first().is_some_and(|row| row.contains("Thinking…")),
            "screen_w={screen_w} (painted at {live_w}): the block's header is \
             missing:\n{}",
            block.join("\n")
        );
        for row in &block {
            assert!(
                crate::ui::wrap::cols(row) <= usize::from(live_w),
                "screen_w={screen_w} (painted at {live_w}): {row:?} overflows"
            );
        }
    }

    // Inline also hands back the full width.
    let inline = App::new();
    assert!(!inline.fullscreen());
    for screen_w in [80u16, 96, 149, 200] {
        assert_eq!(live_text_width(&inline, screen_w), screen_w);
    }
}

#[test]
fn live_thinking_streams_bounded_by_default_shows_toks_and_expands_on_click() {
    let mut app = App::new();
    app.set_fullscreen(true);
    app.begin_stream();
    app.begin_reasoning();
    app.push_thinking(&twenty_lines());
    let toks = format!("{} toks", app.reasoning_tokens());

    let collapsed: Vec<String> = conversation_live_lines_with_reasoning_expanded(&app, 80, false)
        .iter()
        .map(plain)
        .collect();
    assert_eq!(
        collapsed.len(),
        1,
        "collapsed live thinking is the header alone: {collapsed:?}"
    );
    assert!(
        collapsed[0].contains(&toks) && collapsed[0].contains("(click to expand)"),
        "header shows live toks and click hint: {:?}",
        collapsed[0]
    );
    assert!(
        !collapsed.iter().any(|l| l.contains("line 20")),
        "no body row reaches the screen while collapsed: {collapsed:?}"
    );

    let expanded: Vec<String> = conversation_live_lines_with_reasoning_expanded(&app, 80, true)
        .iter()
        .map(plain)
        .collect();
    assert!(
        expanded.len() > collapsed.len(),
        "expanded shows full thought: {expanded:?}"
    );
    assert!(
        expanded[0].contains(&toks) && expanded[0].contains("(click to collapse)"),
        "expanded header shows live toks and collapse hint: {:?}",
        expanded[0]
    );
    assert!(expanded.iter().any(|l| l.contains("line 1")));
    assert!(expanded.iter().any(|l| l.contains("line 20")));
}
