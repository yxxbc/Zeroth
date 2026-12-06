//! The footer row, the toast, and the queued-message rows
//! (`docs/ui/footer.md`, `docs/ui/toast.md`, `docs/input/queue.md`).

use super::*;
use crate::ui::footer::queued_builds;
use crate::ui::layout::live_layout;
use crate::ui::layout::strip_rows;
use crate::ui::palette::{palette, with_theme};
use crate::ui::theme::{
    FOOTER_INDENT, context_usage_full_color, context_usage_warn_color, error_color, footer_color,
    footer_cwd_color, footer_mode_color, footer_model_color, footer_qualifier_color,
    search_query_color, shell_mode_color, status_thinking_color, toast_color, toast_error_color,
};
use crate::ui::wrap::cols;
use std::path::Path;
use zeroth_app::app::Theme;
use zeroth_state::i18n::{Lang, with_lang};

// --- live-region layout: single source of truth ---

#[test]
fn live_layout_splits_the_area_into_the_strip_box_band_and_footer() {
    // The strip takes its rows (preview + gap while streaming, none when
    // idle); the band sits above the box; the footer keeps the very last row
    // even with a band open; the input box takes everything left — the four
    // always tile the whole area, at the minimum height and beyond, streaming
    // or not, band open or closed, footer shown or not.
    for streaming in [false, true] {
        // 0 = no preview; 1 = a single-row preview; 2 = a running backend
        // tool's multi-row cell (wrapped header + `⎿ Running…`).
        for preview_rows in [0u16, 1, 2] {
            for band_rows in [0, 3] {
                for footer_rows in [0, 1] {
                    // The smallest height still fits the tallest strip (a
                    // 2-row preview cell → 2 + gap + status + gap = 5) +
                    // the box (LIVE_MIN_HEIGHT) + band (3) + footer (1) = 12.
                    // Below that the split holds the box's floor back and the
                    // strip gives way instead — `live_layout_never_evicts_the_box`.
                    for h in [LIVE_MIN_HEIGHT + 9, 13, 24] {
                        let [strip, band, input, footer, _] = live_layout(
                            Rect::new(0, 0, 40, h),
                            streaming,
                            preview_rows,
                            0,
                            0,
                            0,
                            band_rows,
                            footer_rows,
                            0,
                        );
                        assert_eq!(
                            strip.height + input.height + band.height + footer.height,
                            h,
                            "sub-areas tile the area"
                        );
                        assert_eq!(strip.height, strip_rows(streaming, preview_rows, 0));
                        assert_eq!(band.height, band_rows);
                        assert_eq!(footer.height, footer_rows);
                        assert!(input.height >= LIVE_MIN_HEIGHT, "the box keeps its floor");
                    }
                }
            }
        }
    }
}

// --- the permission-perm segment (docs/state/permissions.md) ---

#[test]
fn the_footer_pins_the_permission_mode_at_the_right_edge() {
    // The perm gets its own zone flush at the row's right edge — the
    // transcript separator's right-aligned percentage, not another ` · `
    // segment — so however long the model/cwd/meter chain grows, truncation
    // eats the left content and never the one segment with a safety meaning.
    // With permissions disabled (no perm injected) the row keeps its old
    // shape: nothing asks, so a perm would be a lie.
    let mut ui = App::new();
    ui.set_session_info("kimi-k3", "~/Codes/rust/project/zeroth");
    let shown = plain(&footer_line(&ui, 120));
    assert!(
        !shown.contains("manual"),
        "no perm injected → no segment: {shown}"
    );
    ui.set_permission_mode(Some(zeroth_model::permission::PermissionMode::Manual));
    let rendered = footer_line(&ui, 120);
    let shown = plain(&rendered);
    assert!(
        shown.starts_with("  ✻ kimi-k3 · …/zeroth"),
        "the left chain keeps its shape, the brand mark first: {shown}"
    );
    assert!(shown.ends_with("manual"), "{shown}");
    assert_eq!(cols(&shown), 120, "flush at the right edge: {shown:?}");
    // Manual asks before everything, so it needs no signal: dim, like the
    // separators (only master is coloured — see below).
    let mode_span = rendered.spans.last().expect("the perm piece");
    assert_eq!(mode_span.content, "manual");
    assert_eq!(mode_span.style.fg, Some(footer_color()));
    // Every perm of the Shift+Tab cycle renders its label there — auto and
    // master included (docs/state/permissions.md).
    for (perm, label) in [
        (zeroth_model::permission::PermissionMode::Edit, "edit"),
        (zeroth_model::permission::PermissionMode::Auto, "auto"),
        (zeroth_model::permission::PermissionMode::Master, "master"),
    ] {
        ui.set_permission_mode(Some(perm));
        let shown = plain(&footer_line(&ui, 120));
        assert!(shown.ends_with(label), "{shown}");
        assert_eq!(cols(&shown), 120);
    }
}

#[test]
fn each_permission_mode_warms_with_what_it_runs_unasked() {
    // docs/state/permissions.md: the more a perm lets the agent do without asking,
    // the warmer its label — manual (asks before everything) dim with the
    // rest of the row, edit (file changes unasked) the skin's link blue,
    // auto (the classifier approves commands) the caution amber, master
    // (asks nothing) the error red, bypass-permissions dress.
    use zeroth_model::permission::PermissionMode;
    let mut ui = App::new();
    ui.set_session_info("kimi-k3", "~/x");
    for (perm, color) in [
        (PermissionMode::Manual, footer_color()),
        (PermissionMode::Edit, palette().link),
        (PermissionMode::Auto, palette().warning),
        (PermissionMode::Master, error_color()),
    ] {
        ui.set_permission_mode(Some(perm));
        let rendered = footer_line(&ui, 80);
        let piece = rendered.spans.last().expect("the perm piece");
        assert_eq!(piece.content, perm.label());
        assert_eq!(piece.style.fg, Some(color), "{perm:?}");
    }
    // Every skin paints the four apart, so the perm reads at a glance.
    let modes = [
        PermissionMode::Manual,
        PermissionMode::Edit,
        PermissionMode::Auto,
        PermissionMode::Master,
    ];
    for skin in Theme::ALL {
        with_theme(skin, || {
            for (i, a) in modes.iter().enumerate() {
                for b in &modes[i + 1..] {
                    assert_ne!(
                        footer_mode_color(*a),
                        footer_mode_color(*b),
                        "{skin:?}: {a:?} and {b:?} share a colour"
                    );
                }
            }
        });
    }
}

#[test]
fn a_narrow_footer_truncates_the_left_content_never_the_mode() {
    // The reservation comes off the left chain's budget, so the cwd gets the
    // `…` cut while the right-edge perm survives whole, a gap still between
    // them.
    let mut ui = App::new();
    ui.set_session_info(
        "a-rather-long-model-name",
        "~/a/deeply/nested/working/directory",
    );
    ui.set_permission_mode(Some(zeroth_model::permission::PermissionMode::Edit));
    let shown = plain(&footer_line(&ui, 40));
    assert_eq!(cols(&shown), 40, "{shown:?}");
    assert!(shown.ends_with(" edit"), "the perm survives whole: {shown}");
    assert!(shown.contains('…'), "the left content gave way: {shown}");
}

// --- the footer context meter (docs/architecture/compact.md) ---

#[test]
fn the_footer_shows_the_context_gauge_when_the_window_is_known() {
    let mut ui = App::new();
    ui.set_session_info("some-model", "~/x");
    ui.set_context_window(Some(300_000));
    ui.begin_stream();
    ui.apply_usage(&zeroth_model::events::TokenUsage {
        input: 18_000,
        output: 100,
        cached: 0,
        cache_write: 0,
        ..zeroth_model::events::TokenUsage::default()
    });
    let shown = plain(&footer_line(&ui, 120));
    assert!(shown.contains("▱▱▱▱▱▱ 6%"), "{shown}");
}

#[test]
fn the_footer_keeps_the_raw_cache_tally_out_of_the_compact_row() {
    // The compact status row shows the bar and the percentage only; the raw
    // `R… CH…%` tally stays in `/usage` and Ctrl+O, where the reader asked
    // for it (docs/providers/prompt-caching.md).
    let mut ui = App::new();
    ui.set_session_info("deepseek-v4-pro", "~/x");
    ui.set_context_window(Some(1_000_000));
    ui.begin_stream();
    ui.apply_usage(&zeroth_model::events::TokenUsage {
        input: 1_000,
        output: 50,
        cached: 800,
        ..zeroth_model::events::TokenUsage::default()
    });
    let shown = plain(&footer_line(&ui, 120));
    assert!(shown.contains("▱▱▱▱▱▱ 0%"), "{shown}");
    assert!(!shown.contains("R800"), "no raw read tally: {shown}");
    assert!(!shown.contains("CH"), "no raw cache share: {shown}");
}

#[test]
fn the_footer_gauge_humanizes_the_used_tokens_beside_the_window() {
    // The live context is a six-cell bar plus the percentage — the raw
    // numerator and window stay in `/usage`.
    let mut ui = App::new();
    ui.set_session_info("deepseek-v3.2", "~/Codes/tmp");
    ui.set_context_window(Some(160_000));
    ui.begin_stream();
    ui.apply_usage(&zeroth_model::events::TokenUsage {
        input: 1_250,
        output: 50,
        cached: 0,
        cache_write: 0,
        ..zeroth_model::events::TokenUsage::default()
    });
    let shown = plain(&footer_line(&ui, 120));
    assert!(shown.contains("▱▱▱▱▱▱ 1%"), "{shown}");
}

#[test]
fn the_footer_gauge_shows_a_small_context_bare() {
    // A tiny fresh context still gets the same six-cell bar and a whole
    // percentage, never a raw-token fraction.
    let mut ui = App::new();
    ui.set_session_info("deepseek-v3.2", "~/Codes/tmp");
    ui.set_context_window(Some(160_000));
    ui.begin_stream();
    ui.apply_usage(&zeroth_model::events::TokenUsage {
        input: 842,
        output: 42,
        cached: 0,
        cache_write: 0,
        ..zeroth_model::events::TokenUsage::default()
    });
    let shown = plain(&footer_line(&ui, 120));
    assert!(shown.contains("▱▱▱▱▱▱ 1%"), "{shown}");
}

#[test]
fn the_footer_omits_the_gauge_without_a_window() {
    let mut ui = App::new();
    ui.set_session_info("some-model", "~/x");
    let shown = plain(&footer_line(&ui, 120));
    assert!(!shown.contains('%'), "{shown}");
}

#[test]
fn the_footer_gauge_turns_amber_then_red_as_the_window_fills() {
    // The `/context` page's share rule, shared (docs/architecture/context-usage.md): the
    // meter rests on the footer's dim while there is room, turns amber from
    // 75% and red from the auto-compact threshold — so the footer itself
    // says compaction is near.
    for (input, color) in [
        (10_000, footer_color()),
        (80_000, context_usage_warn_color()),
        (95_000, context_usage_full_color()),
    ] {
        let mut ui = App::new();
        ui.set_session_info("some-model", "~/x");
        ui.set_context_window(Some(100_000));
        ui.begin_stream();
        ui.apply_usage(&zeroth_model::events::TokenUsage {
            input,
            output: 0,
            cached: 0,
            cache_write: 0,
            ..zeroth_model::events::TokenUsage::default()
        });
        let rendered = footer_line(&ui, 120);
        let meter = rendered
            .spans
            .iter()
            .find(|s| s.content.contains('%'))
            .expect("the meter segment");
        assert_eq!(meter.style.fg, Some(color), "{input} of 100k: {meter:?}");
    }
}

#[test]
fn an_agent_session_view_gauges_that_agents_own_context() {
    // The reported bug (docs/agents/agent-context-meter.md): inside a subagent's
    // session view the footer read `23.7k/1M` — the LEAD's context — under a
    // roster row saying the agent itself was at 64.9k. The meter follows the
    // screen: the viewed agent's own context, against its window.
    let mut ui = App::new();
    ui.set_session_info("kimi-k3", "~");
    ui.set_context_window(Some(1_000_000));
    ui.begin_stream();
    ui.apply_usage(&zeroth_model::events::TokenUsage {
        input: 23_700,
        output: 700,
        ..zeroth_model::events::TokenUsage::default()
    });
    ui.start_agent_group(
        false,
        &[spec("a1", "Look up devuser GitHub profile", false)],
    );
    ui.apply_agent_event(
        "a1",
        &zeroth_model::events::StreamEvent::Usage(zeroth_model::events::TokenUsage {
            input: 64_900,
            output: 900,
            ..zeroth_model::events::TokenUsage::default()
        }),
    );
    let main = plain(&footer_line(&ui, 120));
    assert!(main.contains("▱▱▱▱▱▱ 2%"), "{main}");
    ui.set_agent_context_window(Some(1_000_000));
    ui.open_agent_view("a1");
    let view = plain(&footer_line(&ui, 120));
    assert!(view.contains("▱▱▱▱▱▱ 6%"), "the agent's own: {view}");
    assert!(!view.contains("23.7k"), "never the lead's: {view}");
    // Back in the main view the lead's meter is back.
    ui.close_agent_view();
    let back = plain(&footer_line(&ui, 120));
    assert!(back.contains("▱▱▱▱▱▱ 2%"), "{back}");
}

#[test]
fn an_agent_pinned_to_another_model_names_it_in_its_views_footer() {
    // A type whose definition pins `model:` runs on that model
    // (`docs/agents/subagents.md`), so its view's footer names it; an inheriting
    // type keeps the session's name.
    // The session's thinking perm goes with the session's model: the launch
    // drops it beside the model it replaces, so the footer must not claim it.
    use zeroth_model::catalog::{ReasoningEffort, ReasoningSupport, ThinkingMode};
    let mut ui = App::new();
    ui.set_session_info("kimi-k3", "~");
    ui.set_thinking(Some((
        ReasoningSupport {
            efforts: vec![ReasoningEffort::Medium],
            can_disable: true,
            default_effort: None,
        },
        ThinkingMode::Effort(ReasoningEffort::Medium),
    )));
    ui.begin_stream();
    ui.start_agent_group(false, &[spec("a1", "Review the diff", false)]);
    ui.set_agent_model(Some("deepseek-v3.2".to_string()));
    ui.open_agent_view("a1");
    let view_line = footer_line(&ui, 120);
    let pinned_span = view_line
        .spans
        .iter()
        .find(|piece| piece.content == "deepseek-v3.2")
        .expect("the pinned model's piece");
    assert_eq!(
        pinned_span.style.fg,
        Some(footer_model_color()),
        "the pinned model wears the model colour"
    );
    let view = plain(&view_line);
    assert!(view.starts_with("  ✻ deepseek-v3.2 · ~"), "{view}");
    assert!(
        !view.contains("medium"),
        "no perm beside a pinned model: {view}"
    );
    ui.set_agent_model(None);
    let inherit = plain(&footer_line(&ui, 120));
    assert!(inherit.starts_with("  ✻ kimi-k3 medium · ~"), "{inherit}");
}

// --- message queue (docs/input/queue.md) ---

#[test]
fn steered_messages_show_above_the_box_until_the_turn_takes_them() {
    // Pending shown keeps the user-message styling under its current-turn label.
    let mut ui = App::new();
    ui.steered.push_back("also check the tests".to_string());
    assert_eq!(queued_rows(&ui, 40), 3, "the label, the message, the keys");
    assert!(
        plain(&queued_lines(&ui, 40)[1]).contains("❯ also check the tests"),
        "the user-message style, inset"
    );
}

#[test]
fn steered_messages_lead_the_follow_up_turns() {
    // They belong to the turn already running, so they are what happens next
    // — a Tab follow-up comes after, divided by the usual blank row.
    let mut ui = App::new();
    ui.steered.push_back("now".to_string());
    ui.composer.queued.push_back(batch(&["later"]));
    let rows: Vec<String> = queued_lines(&ui, 40).iter().map(plain).collect();
    assert_eq!(
        rows.len(),
        6,
        "two labels + one each + the keys row + the divider"
    );
    assert!(rows[1].contains("❯ now"), "{rows:?}");
    assert!(rows[2].contains("ctrl+enter"), "{rows:?}");
    assert!(rows[3].trim().is_empty(), "{rows:?}");
    assert!(rows[5].contains("❯ later"), "{rows:?}");
}

#[test]
fn an_agent_session_view_shows_that_agents_own_queue() {
    // The agent view shows the agent's world (docs/agents/agent-tool.md): its own
    // pending messages, never the main session's follow-ups.
    let mut ui = App::new();
    ui.begin_stream();
    ui.start_agent_group(false, &[spec("a1", "Fetch Manila weather", false)]);
    ui.composer.queued.push_back(batch(&["a main follow-up"]));
    ui.queue_agent_chat("a1", "also check Manila");
    ui.open_agent_view("a1");
    let rows: Vec<String> = queued_lines(&ui, 40).iter().map(plain).collect();
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert!(rows[1].contains("❯ also check Manila"), "{rows:?}");
    assert_eq!(queued_rows(&ui, 40), 2);
}

#[test]
fn an_agent_session_view_shows_its_steered_rows_over_its_follow_ups() {
    // The main view's shape one level down: what the running loop reads next
    // leads, the Tab follow-ups come after, a blank row dividing each turn
    // (docs/input/queue.md).
    let mut ui = App::new();
    ui.begin_stream();
    ui.start_agent_group(false, &[spec("a1", "Fetch Manila weather", false)]);
    ui.composer.queued.push_back(batch(&["a main follow-up"]));
    ui.queue_agent_chat("a1", "now");
    ui.open_agent_view("a1");
    ui.queue_agent_followup("later");
    let rows: Vec<String> = queued_lines(&ui, 40).iter().map(plain).collect();
    assert_eq!(
        rows.len(),
        5,
        "two labels + one each + the divider: {rows:?}"
    );
    assert!(rows[1].contains("\u{276f} now"), "{rows:?}");
    assert!(rows[2].trim().is_empty(), "{rows:?}");
    assert!(rows[4].contains("\u{276f} later"), "{rows:?}");
    assert_eq!(queued_rows(&ui, 40), 5);
}

#[test]
fn an_agent_session_view_with_nothing_queued_reserves_no_rows() {
    let mut ui = App::new();
    ui.begin_stream();
    ui.start_agent_group(false, &[spec("a1", "Fetch Manila weather", false)]);
    ui.composer.queued.push_back(batch(&["a main follow-up"]));
    ui.steered.push_back("and a steered one".to_string());
    ui.open_agent_view("a1");
    assert_eq!(queued_rows(&ui, 40), 0, "the main session's stay off it");
}

#[test]
fn the_pending_rows_are_built_once_per_frame_not_once_per_caller() {
    // `queued_lines` is reached six or seven times a draw — `live_height`,
    // `preview_budget`, `cursor_position`, `render_live`'s own layout and its
    // paint — and each build word-wraps and styles the WHOLE backlog. With
    // the frame chain re-arming every 32 ms that was ~200 full re-renders a
    // second for rows that never changed: "pressing Tab with a message again
    // and again lags the TUI" (`docs/input/queue.md`). The memo makes the repeats
    // free, and a real change still rebuilds.
    let mut ui = App::new();
    ui.begin_stream();
    for i in 0..20 {
        ui.composer
            .queued
            .push_back(batch(&[&format!("queued message number {i}")]));
    }
    let before = queued_builds();
    let rows = queued_rows(&ui, 40);
    for _ in 0..6 {
        assert_eq!(queued_rows(&ui, 40), rows);
    }
    let built = queued_lines(&ui, 40);
    assert_eq!(built.len(), usize::from(rows), "rows and built agree");
    assert_eq!(
        queued_builds() - before,
        1,
        "one build served every caller of the frame"
    );
    // A queued message is a change; so is a resize.
    ui.composer.queued.push_back(batch(&["one more"]));
    assert_eq!(
        queued_rows(&ui, 40),
        rows + 2,
        "the new entry + its divider"
    );
    assert_eq!(queued_builds() - before, 2, "the change rebuilt");
    let _ = queued_lines(&ui, 30);
    assert_eq!(queued_builds() - before, 3, "a new width rebuilt");
}

#[test]
fn the_memo_follows_the_agent_session_view() {
    // Same queues, a different conversation on screen: the memo must not
    // serve the main session's rows into an agent view (or the reverse).
    let mut ui = App::new();
    ui.begin_stream();
    ui.start_agent_group(false, &[spec("a1", "Fetch Manila weather", false)]);
    ui.composer.queued.push_back(batch(&["a main follow-up"]));
    ui.queue_agent_chat("a1", "an agent one");
    let main_rows: Vec<String> = queued_lines(&ui, 40).iter().map(plain).collect();
    ui.open_agent_view("a1");
    let agent_rows: Vec<String> = queued_lines(&ui, 40).iter().map(plain).collect();
    ui.close_agent_view();
    let back: Vec<String> = queued_lines(&ui, 40).iter().map(plain).collect();
    assert!(main_rows[1].contains("a main follow-up"), "{main_rows:?}");
    assert!(agent_rows[1].contains("an agent one"), "{agent_rows:?}");
    assert_eq!(back, main_rows, "the return serves the main rows again");
}

#[test]
fn queued_rows_is_zero_empty_and_counts_the_queue() {
    let mut ui = App::new();
    assert_eq!(queued_rows(&ui, 40), 0);
    ui.composer.queued.push_back(batch(&["a", "b"]));
    assert_eq!(queued_rows(&ui, 40), 3, "label + one short message per row");
}

#[test]
fn queued_rows_counts_the_blank_between_batches() {
    // Two single-message batches plus a label occupy four rows — a blank divides them.
    let mut ui = App::new();
    ui.composer.queued.push_back(batch(&["a"]));
    ui.composer.queued.push_back(batch(&["b"]));
    assert_eq!(queued_rows(&ui, 40), 4);
}

#[test]
fn queued_lines_separate_batches_with_a_blank_row() {
    // Tab-opened batches read as separate turns: a blank row sits between
    // each batch, grouping the follow-ups apart from the first queue.
    let mut ui = App::new();
    ui.composer.queued.push_back(batch(&["first"]));
    ui.composer.queued.push_back(batch(&["later"]));
    let built = queued_lines(&ui, 40);
    assert_eq!(
        built.len(),
        4,
        "label + two single-message batches + one separator"
    );
    assert!(
        plain(&built[1]).contains("❯ first"),
        "{:?}",
        plain(&built[1])
    );
    assert_eq!(
        plain(&built[2]).trim(),
        "",
        "a blank separator row divides the batches"
    );
    assert!(
        plain(&built[3]).contains("❯ later"),
        "{:?}",
        plain(&built[3])
    );
}

#[test]
fn queued_lines_render_a_shell_entry_with_the_red_bang_prompt() {
    // A queued !command renders like the exec cell it becomes: the red `! `
    // Role::Shell header (not the ❯ user bullet), inset two columns.
    let mut ui = App::new();
    ui.composer
        .queued
        .push_back(QueuedTurn::Shell("ls -la".into()));
    let built = queued_lines(&ui, 40);
    let expected = message_lines(Role::Shell, "ls -la", 38); // 40 minus the indent
    assert_eq!(built.len(), expected.len() + 1);
    assert!(
        plain(&built[1]).contains("! ls -la"),
        "the red shell prompt, not ❯: {:?}",
        plain(&built[1])
    );
    assert_eq!(
        built[1].spans[0].content.as_ref(),
        "  ",
        "inset two columns, the indent outside the dark block"
    );
}

#[test]
fn queued_lines_divide_a_text_batch_and_a_shell_entry() {
    // A shown batch and a shell entry are separate turns: a blank row divides
    // them, the shown keeping its ❯ bullet and the command its red `! `.
    let mut ui = App::new();
    ui.composer.queued.push_back(batch(&["hello"]));
    ui.composer.queued.push_back(QueuedTurn::Shell("ls".into()));
    let built = queued_lines(&ui, 40);
    assert_eq!(built.len(), 4, "label + message + blank divider + shell");
    assert!(
        plain(&built[1]).contains("❯ hello"),
        "{:?}",
        plain(&built[1])
    );
    assert_eq!(plain(&built[2]).trim(), "", "a blank divider");
    assert!(plain(&built[3]).contains("! ls"), "{:?}", plain(&built[3]));
}

#[test]
fn queued_rows_count_wrapped_lines() {
    // A queued message wraps like a user message, so a long one is >1 row.
    let mut ui = App::new();
    ui.composer
        .queued
        .push_back(batch(&["one two three four five six seven eight"]));
    assert!(queued_rows(&ui, 16) >= 2, "a long queued message wraps");
}

#[test]
fn queued_rows_are_uncapped_every_message_counts() {
    // No display cap : ten queued messages
    // are eleven rows with their label.
    let mut ui = App::new();
    ui.composer.queued.push_back(QueuedTurn::Messages {
        texts: (0..10).map(|i| format!("m{i}")).collect(),
        images: Vec::new(),
    });
    assert_eq!(queued_rows(&ui, 40), 11);
}

#[test]
fn queued_lines_indent_two_columns_and_keep_the_user_style() {
    // The queue is inset two columns from the strip's left edge; past the
    // indent each message is exactly a user message (❯ bullet, dark
    // background) wrapped to the remaining width — and the indent itself
    // stays *outside* the dark block.
    let mut ui = App::new();
    ui.composer.queued.push_back(batch(&["world"]));
    let built = queued_lines(&ui, 40);
    let expected = message_lines(Role::User, "world", 38); // 40 minus the indent
    assert_eq!(built.len(), expected.len() + 1);
    assert_eq!(plain(&built[1]), format!("  {}", plain(&expected[0])));
    let indent = &built[1].spans[0];
    assert_eq!(indent.content.as_ref(), "  ");
    assert_eq!(
        indent.style.bg, None,
        "the indent sits outside the dark block"
    );
    assert!(
        built[1].spans[1..].iter().all(|s| s.style.bg.is_some()),
        "past the indent the user-message background holds: {built:?}"
    );
}

#[test]
fn queued_lines_list_every_message_with_the_user_bullet() {
    let mut ui = App::new();
    ui.composer.queued.push_back(batch(&["world", "again"]));
    let all: String = queued_lines(&ui, 40)
        .iter()
        .map(plain)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(all.contains("  ❯ world"), "{all:?}");
    assert!(all.contains("  ❯ again"), "{all:?}");
}

#[test]
fn queued_lines_wrap_a_long_message_across_rows() {
    let mut ui = App::new();
    ui.composer
        .queued
        .push_back(batch(&["alpha beta gamma delta epsilon"]));
    let built = queued_lines(&ui, 18);
    assert!(built.len() >= 2, "a long queued message wraps: {built:?}");
    assert!(
        built.iter().all(|l| plain(l).starts_with("  ")),
        "wrapped continuation rows carry the indent too: {built:?}"
    );
}

#[test]
fn queued_lines_list_the_whole_backlog_uncapped() {
    let mut ui = App::new();
    ui.composer.queued.push_back(QueuedTurn::Messages {
        texts: (0..10).map(|i| format!("m{i}")).collect(),
        images: Vec::new(),
    });
    let built = queued_lines(&ui, 40);
    assert_eq!(built.len(), 11, "label and every queued message show");
    assert!(
        plain(&built[10]).contains("❯ m9"),
        "{:?}",
        plain(&built[10])
    );
}

#[test]
fn footer_rows_is_zero_without_session_info_and_one_with_it() {
    assert_eq!(footer_rows(&App::new(), 0), 0, "no session info → no row");
    assert_eq!(footer_rows(&with_session(), 0), 1);
}

#[test]
fn footer_rows_keeps_its_row_under_an_open_band() {
    // The band sits above the composer; the status bar stays on the last
    // row, so the model/perm never disappear while a palette or `?` band is
    // open.
    assert_eq!(footer_rows(&with_session(), 3), 1);
}

#[test]
fn footer_line_names_the_model_in_the_accent_and_the_cwd_in_green() {
    let rendered = footer_line(&with_session(), 60);
    assert_eq!(plain(&rendered), "  ✻ dummy_model_name · ~/zeroth");
    // spans = [indent, ✻, model, separator, cwd] — the model and its
    // `✻` mark in the accent, the path in green, the separator dim, the
    // indent unstyled (docs/ui/footer.md).
    assert_eq!(rendered.spans[0].style.fg, None);
    assert_eq!(rendered.spans[1].style.fg, Some(footer_model_color()));
    assert_eq!(rendered.spans[2].style.fg, Some(footer_model_color()));
    assert_eq!(rendered.spans[3].style.fg, Some(footer_color()));
    assert_eq!(rendered.spans[4].style.fg, Some(footer_cwd_color()));
    // Every skin paints the two apart from each other and from the dim.
    for skin in Theme::ALL {
        with_theme(skin, || {
            assert_ne!(footer_model_color(), footer_color(), "{skin:?}");
            assert_ne!(footer_cwd_color(), footer_color(), "{skin:?}");
            assert_ne!(footer_model_color(), footer_cwd_color(), "{skin:?}");
        });
    }
}

#[test]
fn footer_line_truncates_with_an_ellipsis_when_narrow() {
    let rendered = footer_line(&with_session(), 20);
    let shown = plain(&rendered);
    assert!(cols(&shown) <= 20, "fits the width: {shown:?}");
    assert!(shown.ends_with('…'), "cut is visible: {shown:?}");
    assert!(shown.starts_with("  ✻ dummy_model"), "head kept: {shown:?}");
}

#[test]
fn footer_line_shows_the_thinking_mode_beside_the_model() {
    // A reasoning-capable model carries its perm right after the model
    // name — `{model} {perm} · {cwd}` — so the current thinking level is
    // always visible (docs/providers/reasoning.md).
    use zeroth_model::catalog::{ReasoningEffort, ReasoningSupport, ThinkingMode};
    let mut ui = with_session();
    ui.set_thinking(Some((
        ReasoningSupport {
            efforts: vec![ReasoningEffort::Medium],
            can_disable: true,
            default_effort: None,
        },
        ThinkingMode::Effort(ReasoningEffort::Medium),
    )));
    let rendered = footer_line(&ui, 60);
    assert_eq!(plain(&rendered), "  ✻ dummy_model_name medium · ~/zeroth");
    // The perm wears the status rendered's thinking colour, so the effort and
    // the `Thinking for` clause it buys read as one fact.
    let perm = rendered
        .spans
        .iter()
        .find(|s| s.content == " medium")
        .expect("the perm piece");
    assert_eq!(perm.style.fg, Some(footer_qualifier_color()));
    assert_eq!(footer_qualifier_color(), status_thinking_color());
    assert_eq!(rendered.spans[1].style.fg, Some(footer_model_color()));
    // Off is a perm too — the user must see thinking is disabled.
    ui.thinking.as_mut().unwrap().mode = Some(ThinkingMode::Off);
    assert_eq!(
        plain(&footer_line(&ui, 60)),
        "  ✻ dummy_model_name off · ~/zeroth"
    );
}

#[test]
fn display_cwd_relativizes_home_to_a_tilde() {
    let home = Path::new("/home/user");
    assert_eq!(display_cwd(home, Some(home)), "~");
    assert_eq!(
        display_cwd(Path::new("/home/user/code/tui"), Some(home)),
        "~/code/tui"
    );
}

#[test]
fn display_cwd_outside_home_or_without_one_stays_absolute() {
    let home = Path::new("/home/user");
    assert_eq!(
        display_cwd(Path::new("/etc/nginx"), Some(home)),
        "/etc/nginx"
    );
    assert_eq!(display_cwd(Path::new("/srv/ui"), None), "/srv/ui");
    assert_eq!(
        display_cwd(Path::new("/home/username"), Some(home)),
        "/home/username",
        "component-wise, not a string prefix"
    );
}

#[test]
fn display_cwd_relates_nothing_to_a_home_that_is_not_absolute() {
    // `$HOME` set but empty arrives as `Some("")`, and an empty prefix strips
    // from every path: the footer, the startup review's headings and the
    // `/hooks` Source row all read `~//home/user/code` from it. A relative
    // home names no directory either.
    for home in ["", "home/user"] {
        assert_eq!(
            display_cwd(Path::new("/home/user/code"), Some(Path::new(home))),
            "/home/user/code",
            "HOME={home:?}"
        );
    }
}

#[test]
fn the_footer_stays_while_a_turn_streams() {
    let mut ui = with_session();
    ui.begin_stream();
    ui.push_chunk("hello");
    let h = live_height(&ui.editor.input, 60, 24, true, 1, 0, 0, 0, 0, 1, 0);
    let mut buf = buffer(60, h);
    render_live(buf.area, &mut buf, &ui);
    assert!(
        row(&buf, h - 1, 60).contains("dummy_model_name"),
        "the footer is ambient — present mid-turn too"
    );
}

// --- the transient toast (docs/ui/toast.md) ---

#[test]
fn toast_rows_is_zero_without_a_toast_and_one_with_it() {
    let mut ui = App::new();
    assert_eq!(toast_rows(&ui), 0);
    ui.show_toast("Copied last message to clipboard", ToastKind::Info);
    assert_eq!(toast_rows(&ui), 1);
}

#[test]
fn toast_line_colors_info_dim_and_error_red() {
    let mut ui = App::new();
    ui.show_toast("ok", ToastKind::Info);
    assert_eq!(toast_line(&ui, 40).spans[1].style.fg, Some(toast_color()));
    ui.show_toast("bad", ToastKind::Error);
    assert_eq!(
        toast_line(&ui, 40).spans[1].style.fg,
        Some(toast_error_color())
    );
    assert_ne!(
        toast_line(&ui, 40).spans[1].style.fg,
        Some(error_color()),
        "an error toast is quieter than the error bullet"
    );
}

#[test]
fn toast_line_truncates_with_an_ellipsis_when_narrow() {
    let mut ui = App::new();
    ui.show_toast(
        "a very long toast message that overflows the width",
        ToastKind::Info,
    );
    let shown = plain(&toast_line(&ui, 12));
    assert!(shown.ends_with('…'), "truncated: {shown:?}");
    assert!(cols(&shown) <= 12, "fits the width: {shown:?}");
}

#[test]
fn the_cursor_stays_put_when_the_footer_shows() {
    // The footer is reserved *below* the box, so injecting session info
    // must not move the cursor.
    let mut ui = App::new();
    ui.editor.input = TextArea::from_text("hi");
    let bare_h = live_height(&ui.editor.input, 40, 24, false, 0, 0, 0, 0, 0, 0, 0);
    let bare = cursor_position(Rect::new(0, 0, 40, bare_h), &ui);
    ui.set_session_info("dummy_model_name", "~/zeroth");
    let footer_h = live_height(&ui.editor.input, 40, 24, false, 0, 0, 0, 0, 0, 1, 0);
    let with_footer = cursor_position(Rect::new(0, 0, 40, footer_h), &ui);
    assert_eq!(with_footer, bare, "cursor unchanged by the footer row");
}

#[test]
fn search_rows_take_the_footer_slot_even_without_session_info() {
    let ui = searching(&[], "");
    assert_eq!(
        footer_rows(&ui, 0),
        1,
        "the search rendered must show even when no session info is injected"
    );
}

#[test]
fn the_search_line_displaces_the_session_footer() {
    let mut ui = searching(&["git status"], "git");
    ui.set_session_info("dummy_model_name", "~/zeroth");
    let h = live_height(&ui.editor.input, 60, 24, false, 0, 0, 0, 0, 0, 1, 0);
    let mut buf = buffer(60, h);
    render_live(buf.area, &mut buf, &ui);
    let last = row(&buf, h - 1, 60);
    assert!(
        last.starts_with("  reverse-i-search: git"),
        "the query rendered sits in the footer slot: {last:?}"
    );
    assert!(
        !last.contains("dummy_model_name"),
        "the session footer is displaced: {last:?}"
    );
}

#[test]
fn the_search_line_shows_accept_hints_on_a_match() {
    let rendered = search_line(
        searching(&["git status"], "git")
            .overlays
            .history_search
            .as_ref()
            .unwrap(),
    );
    let shown = plain(&rendered);
    assert_eq!(shown, "  reverse-i-search: git  enter accept · esc cancel");
    // The query is cyan and the hint keys are cyan+bold, the rest dim
    // .
    let query = &rendered.spans[2];
    assert_eq!(query.content.as_ref(), "git");
    assert_eq!(query.style.fg, Some(search_query_color()));
    let enter = rendered
        .spans
        .iter()
        .find(|s| s.content.as_ref() == "enter")
        .expect("enter key piece");
    assert_eq!(enter.style.fg, Some(search_query_color()));
    assert!(enter.style.add_modifier.contains(Modifier::BOLD));
}

#[test]
fn the_search_line_shows_no_match_in_red() {
    let rendered = search_line(
        searching(&["git status"], "zzz")
            .overlays
            .history_search
            .as_ref()
            .unwrap(),
    );
    assert_eq!(plain(&rendered), "  reverse-i-search: zzz  no match");
    let no_match = rendered.spans.last().unwrap();
    assert_eq!(no_match.style.fg, Some(error_color()));
}

#[test]
fn the_search_line_is_bare_while_idle() {
    let rendered = search_line(
        searching(&["git status"], "")
            .overlays
            .history_search
            .as_ref()
            .unwrap(),
    );
    assert_eq!(plain(&rendered), "  reverse-i-search: ");
}

#[test]
fn the_cursor_sits_at_the_end_of_the_query_in_the_search_line() {
    let ui = searching(&["git status"], "git");
    let h = live_height(&ui.editor.input, 60, 24, false, 0, 0, 0, 0, 0, 1, 0);
    let area = Rect::new(0, 0, 60, h);
    let (x, y) = cursor_position(area, &ui);
    assert_eq!(y, h - 1, "on the footer row, not in the textarea");
    let expected =
        cols(FOOTER_INDENT) + cols(zeroth_state::i18n::ui::search_prompt()) + cols("git");
    assert_eq!(x as usize, expected);
}

#[test]
fn shell_mode_takes_the_footer_slot_even_without_session_info() {
    assert_eq!(
        footer_rows(&shelling("ls"), 0),
        1,
        "the Shell mode hint shows even with no session info"
    );
    assert_eq!(footer_rows(&App::new(), 0), 0, "not in shell perm");
}

#[test]
fn the_shell_mode_line_displaces_the_session_footer() {
    let mut ui = shelling("ls -la");
    ui.set_session_info("dummy_model_name", "~/zeroth");
    let h = live_height(&ui.editor.input, 60, 24, false, 0, 0, 0, 0, 0, 1, 0);
    let mut buf = buffer(60, h);
    render_live(buf.area, &mut buf, &ui);
    let last = row(&buf, h - 1, 60);
    assert!(last.starts_with("  Shell mode"), "the hint shows: {last:?}");
    assert!(
        !last.contains("dummy_model_name"),
        "the session footer is displaced: {last:?}"
    );
}

#[test]
fn the_shell_mode_line_is_red() {
    let rendered = shell_mode_line();
    assert_eq!(plain(&rendered), "  Shell mode");
    let label = rendered.spans.last().unwrap();
    assert_eq!(label.content.as_ref(), "Shell mode");
    assert_eq!(label.style.fg, Some(shell_mode_color()));
}

#[test]
fn shell_mode_swaps_the_composer_prompt_for_a_red_bang() {
    // The absorbed `!` renders back as the prompt: `! pwd`, not `❯ pwd`.
    let ui = shelling("pwd");
    let h = live_height(&ui.editor.input, 60, 24, false, 0, 0, 0, 0, 0, 1, 0);
    let mut buf = buffer(60, h);
    render_live(buf.area, &mut buf, &ui);
    assert_eq!(row(&buf, 1, 60).trim_end(), "! pwd");
    assert_eq!(
        buf[(0, 1)].fg,
        shell_mode_color(),
        "the bang prompt is red, the shell accent"
    );
}

#[test]
fn the_cursor_stays_in_the_box_in_shell_mode() {
    // Unlike the Ctrl+R search (which owns the footer cursor), shell perm
    // keeps the cursor on the composer's command rendered.
    let ui = shelling("ls");
    let h = live_height(&ui.editor.input, 60, 24, false, 0, 0, 0, 0, 0, 1, 0);
    let area = Rect::new(0, 0, 60, h);
    let (_, y) = cursor_position(area, &ui);
    assert!(y < h - 1, "cursor is in the box, not on the footer row");
}

#[test]
fn footer_rows_reserves_the_slot_while_primed() {
    // Like the Ctrl+R search rendered, the hint shows even with no session
    // info injected — the slot exists whenever the gesture is armed.
    let mut ui = App::new();
    assert_eq!(footer_rows(&ui, 0), 0);
    ui.composer.backtrack.primed = true;
    assert_eq!(footer_rows(&ui, 0), 1);
}

#[test]
fn backtrack_hint_line_names_the_second_esc() {
    let rendered = backtrack_hint_line();
    assert_eq!(
        plain(&rendered),
        format!("{FOOTER_INDENT}esc again to edit previous message"),
    );
    // Spans: indent, the bold-cyan key, the dim label (the search-hint
    // styling).
    assert_eq!(rendered.spans[1].style.fg, Some(search_query_color()));
    assert!(
        rendered.spans[1]
            .style
            .add_modifier
            .contains(Modifier::BOLD)
    );
    assert_eq!(rendered.spans[2].style.fg, Some(footer_color()));
}

#[test]
fn the_footer_appends_the_running_shell_count() {
    // inline 模式没有 F7 agent 条，计数就留在这里——每个模式里恰好一处
    // （`docs/ui/redesign.md` §1.11）。
    let mut ui = App::new();
    ui.set_session_info("kimi-k2", "~/repo");
    assert_eq!(
        plain(&footer_line(&ui, 80)).trim_end(),
        "  ✻ kimi-k2 · ~/repo"
    );
    ui.bg_started("bash_1", "ping x.com", None, true, None);
    assert_eq!(
        plain(&footer_line(&ui, 80)).trim_end(),
        "  ✻ kimi-k2 · ~/repo · 1 shell"
    );
    ui.bg_started("bash_2", "ping y.com", None, true, None);
    assert_eq!(
        plain(&footer_line(&ui, 80)).trim_end(),
        "  ✻ kimi-k2 · ~/repo · 2 shells"
    );
}

#[test]
fn the_fullscreen_footer_leaves_the_shell_count_to_the_agent_bar() {
    // 全屏：计数归 F7 agent 条，footer 只有那四段。
    let mut ui = App::new();
    ui.set_fullscreen(true);
    ui.set_session_info("kimi-k2", "~/repo");
    ui.bg_started("bash_1", "ping x.com", None, true, None);
    assert_eq!(
        plain(&footer_line(&ui, 80)).trim_end(),
        "  ✻ kimi-k2 · ~/repo",
        "the fullscreen footer carries no shell count"
    );
}

#[test]
fn the_fullscreen_footer_has_nothing_to_light_up_for_a_shell() {
    // 全屏时 ↓ 聚焦的是 F7 agent 条上的计数，footer 没有这一段落
    // （`docs/ui/redesign.md` §1.11）。
    let mut ui = App::new();
    ui.set_fullscreen(true);
    ui.set_session_info("kimi-k2", "~/repo");
    ui.bg_started("bash_1", "ping x.com", None, true, None);
    use zeroth_model::input::{KeyCode, KeyEvent, KeyModifiers};
    ui.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    let focused = footer_line(&ui, 80);
    assert!(
        !plain(&focused).contains("shell"),
        "the footer lost the segment: {:?}",
        plain(&focused)
    );
    assert!(
        focused.spans.iter().all(|s| s.style.bg.is_none()),
        "nothing in the footer lights up for it any more"
    );
}

#[test]
fn the_roster_selection_marks_rows_and_swaps_the_footer_hint() {
    let mut ui = App::new();
    ui.set_session_info("dummy_model_name", "~/repo");
    ui.begin_stream();
    ui.start_agent_group(
        false,
        &[zeroth_model::events::AgentSpec {
            id: "a1".into(),
            description: "Fetch Warsaw".into(),
            agent_type: "general-purpose".into(),
            prompt: "warsaw?".into(),
            background: false,
            call_id: None,
            arguments: None,
        }],
    );
    // ↓ opens the selection on `● main`.
    use zeroth_model::input::{KeyCode, KeyEvent, KeyModifiers};
    ui.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    let texts: Vec<String> = agent_list_lines(&ui, 100).iter().map(plain).collect();
    assert!(texts[1].starts_with("❯ ● main"), "{}", texts[1]);
    assert_eq!(
        plain(&agent_hint_line(&ui)),
        "  ↑/↓ to select · Enter to view"
    );
    assert_eq!(footer_rows(&ui, 0), 1, "the hint takes the footer slot");
    // ↓ moves onto the agent row; the hint gains the stop key.
    ui.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    let texts: Vec<String> = agent_list_lines(&ui, 100).iter().map(plain).collect();
    assert!(texts[2].starts_with("❯ ◯ "), "{}", texts[2]);
    assert_eq!(plain(&agent_hint_line(&ui)), "  Enter to view · x to stop");
    // Once that agent has settled (here: the user's own `x`), the same key
    // means something else — the red row is cleared, not stopped again.
    ui.stop_agent("a1");
    assert_eq!(plain(&agent_hint_line(&ui)), "  Enter to view · x to clear");
}

// --- the `!` shell perm + its exec cell (docs/input/shell-command.md) ---

/// An ui in shell perm with `command` typed (the bang absorbed into the
/// perm flag, — the textarea holds just the command).
fn shelling(command: &str) -> App {
    let mut ui = App::new();
    ui.shell_mode = true;
    ui.editor.input = TextArea::from_text(command);
    ui
}

#[test]
fn the_queued_memo_rebuilds_when_the_theme_changes() {
    // The pending rows are styled user bubbles, so the memo's fingerprint
    // carries the active skin: a `/skin` switch repaints them rather than
    // serving rows in the old palette (`docs/ui/skin.md`).
    use crate::ui::palette::{palette_of, with_theme};
    use zeroth_app::app::Theme;
    let mut ui = App::new();
    ui.composer
        .queued
        .push_back(batch(&["also check the tests"]));
    // The bubble's ground rides the content spans (the indent stays bare).
    let ground = |ui: &App| queued_lines(ui, 40)[1].spans[1].style.bg;
    assert_eq!(ground(&ui), Some(palette_of(Theme::Zeroth).user_bg));
    assert_eq!(
        with_theme(Theme::Latte, || ground(&ui)),
        Some(palette_of(Theme::Latte).user_bg),
        "the bubble repainted on Latte's pale ground"
    );
    assert_eq!(
        ground(&ui),
        Some(palette_of(Theme::Zeroth).user_bg),
        "…and back"
    );
}

#[test]
fn footer_line_shows_the_speed_tier_beside_the_thinking_mode() {
    // A selected speed tier wears its name right after the thinking perm —
    // `{model} {perm} {tier} · {cwd}` — so fast perm is always visible
    // (docs/providers/fast-perm.md); standard shows nothing.
    use zeroth_model::catalog::{ReasoningEffort, ReasoningSupport, ThinkingMode};
    use zeroth_model::catalog::{ServiceTier, SpeedState};
    let mut ui = with_session();
    ui.set_thinking(Some((
        ReasoningSupport {
            efforts: vec![ReasoningEffort::Medium],
            can_disable: true,
            default_effort: None,
        },
        ThinkingMode::Effort(ReasoningEffort::Medium),
    )));
    let fast = ServiceTier::new("priority", "Fast", "1.5x speed, increased usage");
    ui.set_speed(SpeedState::new(vec![fast], None));
    assert_eq!(
        plain(&footer_line(&ui, 60)),
        "  ✻ dummy_model_name medium · ~/zeroth",
        "standard: no tier word"
    );
    ui.speed.as_mut().unwrap().toggle("priority");
    let rendered = footer_line(&ui, 60);
    assert_eq!(
        plain(&rendered),
        "  ✻ dummy_model_name medium fast · ~/zeroth"
    );
    // Both qualifiers — what Ctrl+T and the tier's command turn — wear one
    // colour beside the model's.
    for word in [" medium", " fast"] {
        let piece = rendered
            .spans
            .iter()
            .find(|s| s.content == word)
            .expect("a qualifier piece");
        assert_eq!(piece.style.fg, Some(footer_qualifier_color()), "{word:?}");
    }
    // Without a thinking perm the tier still follows the model name.
    ui.set_thinking(None);
    assert_eq!(
        plain(&footer_line(&ui, 60)),
        "  ✻ dummy_model_name fast · ~/zeroth"
    );
    // Whatever tier a record lists wears its own name there — the word is
    // the selection's label, so a new tier needs nothing of the footer.
    let ultrafast = ServiceTier::new("ultrafast", "Ultrafast", "The fastest available responses.");
    ui.set_speed(SpeedState::new(
        vec![
            ServiceTier::new("priority", "Fast", "1.5x speed, increased usage"),
            ultrafast,
        ],
        Some("ultrafast".to_string()),
    ));
    assert_eq!(
        plain(&footer_line(&ui, 60)),
        "  ✻ dummy_model_name ultrafast · ~/zeroth"
    );
}

#[test]
fn the_footer_marks_the_model_and_shows_its_suffix() {
    // The compact row names the model by its last path segment and leads it
    // with the one model mark `✻`; the wire id stays in `/model` and Ctrl+O.
    let mut ui = App::new();
    ui.set_session_info("deepseek/deepseek-v4.1-flash", "~/x");
    ui.set_session_provider("magpie");
    let rendered = footer_line(&ui, 120);
    let shown = plain(&rendered);
    assert!(
        shown.starts_with("  ✻ deepseek-v4.1-flash · ~/x"),
        "the suffix, not the wire id: {shown}"
    );
    assert!(!shown.contains("[magpie]"), "no provider bracket: {shown}");
    let mark = rendered
        .spans
        .iter()
        .find(|piece| piece.content == "✻ ")
        .expect("the model mark");
    assert_eq!(mark.style.fg, Some(footer_model_color()));
    let model = rendered
        .spans
        .iter()
        .find(|piece| piece.content == "deepseek-v4.1-flash")
        .expect("the model suffix");
    assert_eq!(model.style.fg, Some(footer_model_color()));
}

#[test]
fn the_footer_uses_one_model_mark_for_every_provider() {
    // The row is terse: one `✻` model mark, not a route-dependent brand glyph.
    let mut ui = App::new();
    ui.set_session_info("deepseek/deepseek-v4.1-flash", "~/x");
    for provider in ["openrouter", "opencode_go", "ollama", "my_gateway"] {
        ui.set_session_provider(provider);
        let shown = plain(&footer_line(&ui, 120));
        assert!(
            shown.starts_with("  ✻ deepseek-v4.1-flash · ~/x"),
            "{provider}: {shown}"
        );
    }
}

#[test]
fn an_unknown_provider_needs_no_bracket() {
    // A user-added provider and a model name no family table knows: the
    // compact row still leads with `✻`; the bracket is gone.
    let mut ui = App::new();
    ui.set_session_info("my-finetune-v3", "~/x");
    ui.set_session_provider("my_gateway");
    let shown = plain(&footer_line(&ui, 120));
    assert!(shown.starts_with("  ✻ my-finetune-v3 · ~/x"), "{shown}");
    assert!(!shown.contains('['), "no bracket: {shown}");
}

#[test]
fn the_footer_falls_back_from_a_model_family_to_the_provider_mark() {
    // A checkpoint name that says nothing about its family still gets the
    // provider's mark — the local server is the fact the reader needs.
    let mut ui = App::new();
    ui.set_session_info("my-finetune-v3", "~/x");
    ui.set_session_provider("ollama");
    let shown = plain(&footer_line(&ui, 120));
    assert!(shown.starts_with("  ✻ my-finetune-v3 · ~/x"), "{shown}");
}

#[test]
fn pending_sets_name_their_target_turns_without_changing_message_rows() {
    let mut ui = App::new();
    ui.steered.push_back("now".into());
    ui.composer.queued.push_back(batch(&["later"]));
    ui.composer.queued.push_back(batch(&["last"]));
    let rows: Vec<_> = queued_lines(&ui, 40).iter().map(plain).collect();
    assert_eq!(rows[0].trim(), "Pending current turn");
    assert_eq!(rows[1].trim(), "❯ now");
    assert!(rows[2].trim().starts_with("Enter inject"), "{rows:?}");
    assert_eq!(rows[4].trim(), "Queued next turn");
    assert_eq!(rows[5].trim(), "❯ later");
    assert_eq!(rows[7].trim(), "❯ last");
    assert_eq!(queued_rows(&ui, 40) as usize, rows.len());
    assert_eq!(
        rows.iter()
            .filter(|row| row.contains("Queued next turn"))
            .count(),
        1
    );
}

#[test]
fn a_running_agent_labels_its_own_pending_sets() {
    let mut ui = App::new();
    ui.begin_stream();
    ui.start_agent_group(false, &[spec("a1", "Task", false)]);
    ui.steered.push_back("main only".into());
    ui.queue_agent_chat("a1", "agent now");
    ui.open_agent_view("a1");
    ui.queue_agent_followup("agent later");
    let shown = queued_lines(&ui, 40)
        .iter()
        .map(plain)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(shown.contains("Pending current turn"), "{shown}");
    assert!(shown.contains("Queued next turn"), "{shown}");
    assert!(shown.contains("agent now") && shown.contains("agent later"));
    assert!(!shown.contains("main only"));
}

#[test]
fn a_mid_turn_text_draft_explains_steering_and_queueing() {
    let mut ui = App::new();
    ui.set_session_info("model", "~/repo");
    ui.begin_stream();
    ui.editor.input.insert_str("change direction");
    assert!(plain(&footer_line(&ui, 80)).contains("Enter steers · Tab queues"));
    ui.editor.input.clear();
    assert!(!plain(&footer_line(&ui, 80)).contains("Enter steers"));
}

#[test]
fn footer_compacts_deep_cwd_to_keep_footer_concise() {
    let mut ui = App::new();
    ui.set_session_info("deepseek-v4.1-flash", "~/Documents/Projects/zeroth");
    ui.set_context_window(Some(1_000_000));
    ui.begin_stream();
    ui.apply_usage(&zeroth_model::events::TokenUsage {
        input: 12_200,
        output: 100,
        ..zeroth_model::events::TokenUsage::default()
    });
    let rendered = plain(&footer_line(&ui, 60));
    assert!(rendered.contains("…/zeroth"), "{rendered:?}");
    assert!(rendered.contains("▱▱▱▱▱▱ 1%"), "{rendered:?}");
}

#[test]
fn footer_line_matches_compact_status_layout() {
    let mut ui = App::new();
    ui.set_session_info("deepseek-v4.1", "~/Documents/Projects/zeroth-remake");
    ui.set_git_status(Some("main".to_string()), true);
    ui.set_context_window(Some(100));
    ui.begin_stream();
    ui.apply_usage(&zeroth_model::events::TokenUsage {
        input: 50,
        ..zeroth_model::events::TokenUsage::default()
    });
    ui.bg_started("bash_1", "sleep 1", None, true, None);
    ui.bg_started("bash_2", "sleep 2", None, true, None);
    ui.set_permission_mode(Some(zeroth_model::permission::PermissionMode::Auto));

    let rendered = plain(&footer_line(&ui, 90));
    assert!(
        rendered.starts_with("  ✻ deepseek-v4.1 · …/zeroth-remake · ⎇ main* · ▰▰▰▱▱▱ 50%"),
        "{rendered:?}"
    );
    assert!(rendered.ends_with("auto"), "{rendered:?}");
}

// --- 等待行（docs/ui/redesign.md §1.13）---

/// 一个已宣告、正在跑的调用；`args` 就是等待行要显示的目标。
fn running(ui: &mut App, name: &str, args: &str) {
    ui.begin_stream();
    ui.start_tool_batch(&[zeroth_model::events::ToolCallSummary {
        call_id: None,
        name: name.to_string(),
        args: args.to_string(),
    }]);
    ui.start_tool(name, args, None);
}

/// 等待行的第一行，中文界面下。
fn steer_row(ui: &App) -> String {
    let rows: Vec<String> = queued_lines(ui, 80).iter().map(plain).collect();
    assert!(!rows.is_empty(), "no queued rows at all");
    rows[0].clone()
}

#[test]
fn the_steer_row_names_the_tool_the_elapsed_and_the_interrupt_cost() {
    // 只写「待发送」不够：用户要知道在跟什么抢时间、抢输了会怎样，才能决定
    // 要不要立刻打断（`docs/ui/redesign.md` §1.13）。`Write` 会写盘且不能转后台，
    // 所以代价是「留下半写产物」。
    let mut ui = App::new();
    running(&mut ui, "Write", "notes.md");
    ui.set_command_elapsed(Some(std::time::Duration::from_secs(12)));
    ui.steered.push_back("先别写了".to_string());
    let rows: Vec<String> = with_lang(Lang::Zh, || {
        queued_lines(&ui, 80).iter().map(plain).collect()
    });
    assert!(rows[0].contains("与 Write(notes.md) 一起送达"), "{rows:?}");
    assert!(rows[0].contains("已运行 12s"), "{rows:?}");
    assert!(rows[0].contains("打断会留下半写产物"), "{rows:?}");
    assert!(
        rows.last()
            .unwrap()
            .contains("ctrl+enter / ctrl+g 立即发送"),
        "the keys row follows the message: {rows:?}"
    );
}

#[test]
fn a_read_only_tool_says_it_is_safe_to_interrupt() {
    let mut ui = App::new();
    running(&mut ui, "Read", "src/main.rs");
    ui.steered.push_back("换个文件".to_string());
    let row = with_lang(Lang::Zh, || steer_row(&ui));
    assert!(row.contains("可随时打断"), "{row}");
    assert!(!row.contains("半写"), "{row}");
}

#[test]
fn a_backgroundable_command_is_not_advertised_as_destructive() {
    // Ctrl+B 能把命令转后台：这时立刻发送不损失任何东西，等待行不该吓人。
    let mut ui = App::new();
    running(&mut ui, "Bash", "cargo build");
    ui.steered.push_back("别的".to_string());
    let row = with_lang(Lang::Zh, || steer_row(&ui));
    assert!(row.contains("转后台继续跑"), "{row}");
    assert!(!row.contains("半写"), "{row}");
}

#[test]
fn the_steer_row_falls_back_to_the_plain_label_with_nothing_running() {
    // 说得出「在等谁」才配写等待行；没有正在跑的调用就用旧的静态标签，
    // 也不挂那一行快捷键。
    let mut ui = App::new();
    ui.steered.push_back("now".to_string());
    let rows: Vec<String> = with_lang(Lang::Zh, || {
        queued_lines(&ui, 80).iter().map(plain).collect()
    });
    assert_eq!(rows.len(), 3, "label, the message, the keys: {rows:?}");
    assert!(rows[0].contains("等待本轮结束"), "{rows:?}");
    assert!(rows[2].contains("ctrl+enter / ctrl+g 立即发送"), "{rows:?}");
}

#[test]
fn the_footer_is_model_cwd_branch_gauge_and_mode_only() {
    // 定稿的四段 + 右缘模式（`docs/ui/redesign.md` §1.11）：没有品牌、没有
    // shell 计数、没有第二行。任何一段回来了，这条就会响。
    let mut ui = App::new();
    ui.set_fullscreen(true);
    ui.set_session_info("deepseek-v4.1", "~/repo");
    ui.set_git_status(Some("main".to_string()), true);
    ui.set_context_window(Some(100));
    ui.bg_started("bash_1", "sleep 1", None, true, None);
    let rendered = plain(&footer_line(&ui, 90)).trim_end().to_string();
    for present in ["✻ deepseek-v4.1", "~/repo", "⎇ main*", "▱▱▱▱▱▱"] {
        assert!(
            rendered.contains(present),
            "missing {present}: {rendered:?}"
        );
    }
    for gone in ["◈ Zeroth", "shell", "1 shell"] {
        assert!(!rendered.contains(gone), "{gone} is back: {rendered:?}");
    }
    assert_eq!(rendered.matches(" · ").count(), 3, "{rendered:?}");
    assert!(
        ui.fullscreen(),
        "the four-segment rule is the fullscreen one"
    );
}
