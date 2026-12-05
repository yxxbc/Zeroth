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

// --- the permission-mode segment (docs/state/permissions.md) ---

#[test]
fn the_footer_pins_the_permission_mode_at_the_right_edge() {
    // The mode gets its own zone flush at the row's right edge — the
    // transcript separator's right-aligned percentage, not another ` · `
    // segment — so however long the model/cwd/gauge chain grows, truncation
    // eats the left content and never the one segment with a safety meaning.
    // With permissions disabled (no mode injected) the row keeps its old
    // shape: nothing asks, so a mode would be a lie.
    let mut app = App::new();
    app.set_session_info("kimi-k3", "~/Codes/rust/project/zeroth");
    let text = plain(&footer_line(&app, 120));
    assert!(
        !text.contains("manual"),
        "no mode injected → no segment: {text}"
    );
    app.set_permission_mode(Some(zeroth_model::permission::PermissionMode::Manual));
    let line = footer_line(&app, 120);
    let text = plain(&line);
    assert!(
        text.starts_with("  ✻ kimi-k3 · …/zeroth"),
        "the left chain keeps its shape, the brand mark first: {text}"
    );
    assert!(text.ends_with("manual"), "{text}");
    assert_eq!(cols(&text), 120, "flush at the right edge: {text:?}");
    // Manual asks before everything, so it needs no signal: dim, like the
    // separators (only master is coloured — see below).
    let mode_span = line.spans.last().expect("the mode span");
    assert_eq!(mode_span.content, "manual");
    assert_eq!(mode_span.style.fg, Some(footer_color()));
    // Every mode of the Shift+Tab cycle renders its label there — auto and
    // master included (docs/state/permissions.md).
    for (mode, label) in [
        (zeroth_model::permission::PermissionMode::Edit, "edit"),
        (zeroth_model::permission::PermissionMode::Auto, "auto"),
        (zeroth_model::permission::PermissionMode::Master, "master"),
    ] {
        app.set_permission_mode(Some(mode));
        let text = plain(&footer_line(&app, 120));
        assert!(text.ends_with(label), "{text}");
        assert_eq!(cols(&text), 120);
    }
}

#[test]
fn each_permission_mode_warms_with_what_it_runs_unasked() {
    // docs/state/permissions.md: the more a mode lets the agent do without asking,
    // the warmer its label — manual (asks before everything) dim with the
    // rest of the row, edit (file changes unasked) the theme's link blue,
    // auto (the classifier approves commands) the caution amber, master
    // (asks nothing) the error red, Claude Code's bypass-permissions dress.
    use zeroth_model::permission::PermissionMode;
    let mut app = App::new();
    app.set_session_info("kimi-k3", "~/x");
    for (mode, color) in [
        (PermissionMode::Manual, footer_color()),
        (PermissionMode::Edit, palette().link),
        (PermissionMode::Auto, palette().warning),
        (PermissionMode::Master, error_color()),
    ] {
        app.set_permission_mode(Some(mode));
        let line = footer_line(&app, 80);
        let span = line.spans.last().expect("the mode span");
        assert_eq!(span.content, mode.label());
        assert_eq!(span.style.fg, Some(color), "{mode:?}");
    }
    // Every theme paints the four apart, so the mode reads at a glance.
    let modes = [
        PermissionMode::Manual,
        PermissionMode::Edit,
        PermissionMode::Auto,
        PermissionMode::Master,
    ];
    for theme in Theme::ALL {
        with_theme(theme, || {
            for (i, a) in modes.iter().enumerate() {
                for b in &modes[i + 1..] {
                    assert_ne!(
                        footer_mode_color(*a),
                        footer_mode_color(*b),
                        "{theme:?}: {a:?} and {b:?} share a colour"
                    );
                }
            }
        });
    }
}

#[test]
fn a_narrow_footer_truncates_the_left_content_never_the_mode() {
    // The reservation comes off the left chain's budget, so the cwd gets the
    // `…` cut while the right-edge mode survives whole, a gap still between
    // them.
    let mut app = App::new();
    app.set_session_info(
        "a-rather-long-model-name",
        "~/a/deeply/nested/working/directory",
    );
    app.set_permission_mode(Some(zeroth_model::permission::PermissionMode::Edit));
    let text = plain(&footer_line(&app, 40));
    assert_eq!(cols(&text), 40, "{text:?}");
    assert!(text.ends_with(" edit"), "the mode survives whole: {text}");
    assert!(text.contains('…'), "the left content gave way: {text}");
}

// --- the footer context gauge (docs/architecture/compact.md) ---

#[test]
fn the_footer_shows_the_context_gauge_when_the_window_is_known() {
    let mut app = App::new();
    app.set_session_info("some-model", "~/x");
    app.set_context_window(Some(300_000));
    app.begin_stream();
    app.apply_usage(&zeroth_model::events::TokenUsage {
        input: 18_000,
        output: 100,
        cached: 0,
        cache_write: 0,
        ..zeroth_model::events::TokenUsage::default()
    });
    let text = plain(&footer_line(&app, 120));
    assert!(text.contains("▱▱▱▱▱▱ 6%"), "{text}");
}

#[test]
fn the_footer_keeps_the_raw_cache_tally_out_of_the_compact_row() {
    // The compact status row shows the bar and the percentage only; the raw
    // `R… CH…%` tally stays in `/usage` and Ctrl+O, where the reader asked
    // for it (docs/providers/prompt-caching.md).
    let mut app = App::new();
    app.set_session_info("deepseek-v4-pro", "~/x");
    app.set_context_window(Some(1_000_000));
    app.begin_stream();
    app.apply_usage(&zeroth_model::events::TokenUsage {
        input: 1_000,
        output: 50,
        cached: 800,
        ..zeroth_model::events::TokenUsage::default()
    });
    let text = plain(&footer_line(&app, 120));
    assert!(text.contains("▱▱▱▱▱▱ 0%"), "{text}");
    assert!(!text.contains("R800"), "no raw read tally: {text}");
    assert!(!text.contains("CH"), "no raw cache share: {text}");
}

#[test]
fn the_footer_gauge_humanizes_the_used_tokens_beside_the_window() {
    // The live context is a six-cell bar plus the percentage — the raw
    // numerator and window stay in `/usage`.
    let mut app = App::new();
    app.set_session_info("deepseek-v3.2", "~/Codes/tmp");
    app.set_context_window(Some(160_000));
    app.begin_stream();
    app.apply_usage(&zeroth_model::events::TokenUsage {
        input: 1_250,
        output: 50,
        cached: 0,
        cache_write: 0,
        ..zeroth_model::events::TokenUsage::default()
    });
    let text = plain(&footer_line(&app, 120));
    assert!(text.contains("▱▱▱▱▱▱ 1%"), "{text}");
}

#[test]
fn the_footer_gauge_shows_a_small_context_bare() {
    // A tiny fresh context still gets the same six-cell bar and a whole
    // percentage, never a raw-token fraction.
    let mut app = App::new();
    app.set_session_info("deepseek-v3.2", "~/Codes/tmp");
    app.set_context_window(Some(160_000));
    app.begin_stream();
    app.apply_usage(&zeroth_model::events::TokenUsage {
        input: 842,
        output: 42,
        cached: 0,
        cache_write: 0,
        ..zeroth_model::events::TokenUsage::default()
    });
    let text = plain(&footer_line(&app, 120));
    assert!(text.contains("▱▱▱▱▱▱ 1%"), "{text}");
}

#[test]
fn the_footer_omits_the_gauge_without_a_window() {
    let mut app = App::new();
    app.set_session_info("some-model", "~/x");
    let text = plain(&footer_line(&app, 120));
    assert!(!text.contains('%'), "{text}");
}

#[test]
fn the_footer_gauge_turns_amber_then_red_as_the_window_fills() {
    // The `/context` page's share rule, shared (docs/architecture/context-usage.md): the
    // gauge rests on the footer's dim while there is room, turns amber from
    // 75% and red from the auto-compact threshold — so the footer itself
    // says compaction is near.
    for (input, color) in [
        (10_000, footer_color()),
        (80_000, context_usage_warn_color()),
        (95_000, context_usage_full_color()),
    ] {
        let mut app = App::new();
        app.set_session_info("some-model", "~/x");
        app.set_context_window(Some(100_000));
        app.begin_stream();
        app.apply_usage(&zeroth_model::events::TokenUsage {
            input,
            output: 0,
            cached: 0,
            cache_write: 0,
            ..zeroth_model::events::TokenUsage::default()
        });
        let line = footer_line(&app, 120);
        let gauge = line
            .spans
            .iter()
            .find(|s| s.content.contains('%'))
            .expect("the gauge segment");
        assert_eq!(gauge.style.fg, Some(color), "{input} of 100k: {gauge:?}");
    }
}

#[test]
fn an_agent_session_view_gauges_that_agents_own_context() {
    // The reported bug (docs/agents/agent-context-gauge.md): inside a subagent's
    // session view the footer read `23.7k/1M` — the LEAD's context — under a
    // roster row saying the agent itself was at 64.9k. The gauge follows the
    // screen: the viewed agent's own context, against its window.
    let mut app = App::new();
    app.set_session_info("kimi-k3", "~");
    app.set_context_window(Some(1_000_000));
    app.begin_stream();
    app.apply_usage(&zeroth_model::events::TokenUsage {
        input: 23_700,
        output: 700,
        ..zeroth_model::events::TokenUsage::default()
    });
    app.start_agent_group(
        false,
        &[spec("a1", "Look up devuser GitHub profile", false)],
    );
    app.apply_agent_event(
        "a1",
        &zeroth_model::events::StreamEvent::Usage(zeroth_model::events::TokenUsage {
            input: 64_900,
            output: 900,
            ..zeroth_model::events::TokenUsage::default()
        }),
    );
    let main = plain(&footer_line(&app, 120));
    assert!(main.contains("▱▱▱▱▱▱ 2%"), "{main}");
    app.set_agent_context_window(Some(1_000_000));
    app.open_agent_view("a1");
    let view = plain(&footer_line(&app, 120));
    assert!(view.contains("▱▱▱▱▱▱ 6%"), "the agent's own: {view}");
    assert!(!view.contains("23.7k"), "never the lead's: {view}");
    // Back in the main view the lead's gauge is back.
    app.close_agent_view();
    let back = plain(&footer_line(&app, 120));
    assert!(back.contains("▱▱▱▱▱▱ 2%"), "{back}");
}

#[test]
fn an_agent_pinned_to_another_model_names_it_in_its_views_footer() {
    // A type whose definition pins `model:` runs on that model
    // (`docs/agents/subagents.md`), so its view's footer names it; an inheriting
    // type keeps the session's name.
    // The session's thinking mode goes with the session's model: the launch
    // drops it beside the model it replaces, so the footer must not claim it.
    use zeroth_model::catalog::{ReasoningEffort, ReasoningSupport, ThinkingMode};
    let mut app = App::new();
    app.set_session_info("kimi-k3", "~");
    app.set_thinking(Some((
        ReasoningSupport {
            efforts: vec![ReasoningEffort::Medium],
            can_disable: true,
            default_effort: None,
        },
        ThinkingMode::Effort(ReasoningEffort::Medium),
    )));
    app.begin_stream();
    app.start_agent_group(false, &[spec("a1", "Review the diff", false)]);
    app.set_agent_model(Some("deepseek-v3.2".to_string()));
    app.open_agent_view("a1");
    let view_line = footer_line(&app, 120);
    let pinned_span = view_line
        .spans
        .iter()
        .find(|span| span.content == "deepseek-v3.2")
        .expect("the pinned model's span");
    assert_eq!(
        pinned_span.style.fg,
        Some(footer_model_color()),
        "the pinned model wears the model colour"
    );
    let view = plain(&view_line);
    assert!(view.starts_with("  ✻ deepseek-v3.2 · ~"), "{view}");
    assert!(
        !view.contains("medium"),
        "no mode beside a pinned model: {view}"
    );
    app.set_agent_model(None);
    let inherit = plain(&footer_line(&app, 120));
    assert!(inherit.starts_with("  ✻ kimi-k3 medium · ~"), "{inherit}");
}

// --- message queue (docs/input/queue.md) ---

#[test]
fn steered_messages_show_above_the_box_until_the_turn_takes_them() {
    // Pending text keeps the user-message styling under its current-turn label.
    let mut app = App::new();
    app.steered.push_back("also check the tests".to_string());
    assert_eq!(queued_rows(&app, 40), 3, "the label, the message, the keys");
    assert!(
        plain(&queued_lines(&app, 40)[1]).contains("❯ also check the tests"),
        "the user-message style, inset"
    );
}

#[test]
fn steered_messages_lead_the_follow_up_turns() {
    // They belong to the turn already running, so they are what happens next
    // — a Tab follow-up comes after, divided by the usual blank row.
    let mut app = App::new();
    app.steered.push_back("now".to_string());
    app.composer.queued.push_back(batch(&["later"]));
    let rows: Vec<String> = queued_lines(&app, 40).iter().map(plain).collect();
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
    let mut app = App::new();
    app.begin_stream();
    app.start_agent_group(false, &[spec("a1", "Fetch Manila weather", false)]);
    app.composer.queued.push_back(batch(&["a main follow-up"]));
    app.queue_agent_chat("a1", "also check Manila");
    app.open_agent_view("a1");
    let rows: Vec<String> = queued_lines(&app, 40).iter().map(plain).collect();
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert!(rows[1].contains("❯ also check Manila"), "{rows:?}");
    assert_eq!(queued_rows(&app, 40), 2);
}

#[test]
fn an_agent_session_view_shows_its_steered_rows_over_its_follow_ups() {
    // The main view's shape one level down: what the running loop reads next
    // leads, the Tab follow-ups come after, a blank row dividing each turn
    // (docs/input/queue.md).
    let mut app = App::new();
    app.begin_stream();
    app.start_agent_group(false, &[spec("a1", "Fetch Manila weather", false)]);
    app.composer.queued.push_back(batch(&["a main follow-up"]));
    app.queue_agent_chat("a1", "now");
    app.open_agent_view("a1");
    app.queue_agent_followup("later");
    let rows: Vec<String> = queued_lines(&app, 40).iter().map(plain).collect();
    assert_eq!(
        rows.len(),
        5,
        "two labels + one each + the divider: {rows:?}"
    );
    assert!(rows[1].contains("\u{276f} now"), "{rows:?}");
    assert!(rows[2].trim().is_empty(), "{rows:?}");
    assert!(rows[4].contains("\u{276f} later"), "{rows:?}");
    assert_eq!(queued_rows(&app, 40), 5);
}

#[test]
fn an_agent_session_view_with_nothing_queued_reserves_no_rows() {
    let mut app = App::new();
    app.begin_stream();
    app.start_agent_group(false, &[spec("a1", "Fetch Manila weather", false)]);
    app.composer.queued.push_back(batch(&["a main follow-up"]));
    app.steered.push_back("and a steered one".to_string());
    app.open_agent_view("a1");
    assert_eq!(queued_rows(&app, 40), 0, "the main session's stay off it");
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
    let mut app = App::new();
    app.begin_stream();
    for i in 0..20 {
        app.composer
            .queued
            .push_back(batch(&[&format!("queued message number {i}")]));
    }
    let before = queued_builds();
    let rows = queued_rows(&app, 40);
    for _ in 0..6 {
        assert_eq!(queued_rows(&app, 40), rows);
    }
    let lines = queued_lines(&app, 40);
    assert_eq!(lines.len(), usize::from(rows), "rows and lines agree");
    assert_eq!(
        queued_builds() - before,
        1,
        "one build served every caller of the frame"
    );
    // A queued message is a change; so is a resize.
    app.composer.queued.push_back(batch(&["one more"]));
    assert_eq!(
        queued_rows(&app, 40),
        rows + 2,
        "the new entry + its divider"
    );
    assert_eq!(queued_builds() - before, 2, "the change rebuilt");
    let _ = queued_lines(&app, 30);
    assert_eq!(queued_builds() - before, 3, "a new width rebuilt");
}

#[test]
fn the_memo_follows_the_agent_session_view() {
    // Same queues, a different conversation on screen: the memo must not
    // serve the main session's rows into an agent view (or the reverse).
    let mut app = App::new();
    app.begin_stream();
    app.start_agent_group(false, &[spec("a1", "Fetch Manila weather", false)]);
    app.composer.queued.push_back(batch(&["a main follow-up"]));
    app.queue_agent_chat("a1", "an agent one");
    let main_rows: Vec<String> = queued_lines(&app, 40).iter().map(plain).collect();
    app.open_agent_view("a1");
    let agent_rows: Vec<String> = queued_lines(&app, 40).iter().map(plain).collect();
    app.close_agent_view();
    let back: Vec<String> = queued_lines(&app, 40).iter().map(plain).collect();
    assert!(main_rows[1].contains("a main follow-up"), "{main_rows:?}");
    assert!(agent_rows[1].contains("an agent one"), "{agent_rows:?}");
    assert_eq!(back, main_rows, "the return serves the main rows again");
}

#[test]
fn queued_rows_is_zero_empty_and_counts_the_queue() {
    let mut app = App::new();
    assert_eq!(queued_rows(&app, 40), 0);
    app.composer.queued.push_back(batch(&["a", "b"]));
    assert_eq!(
        queued_rows(&app, 40),
        3,
        "label + one short message per row"
    );
}

#[test]
fn queued_rows_counts_the_blank_between_batches() {
    // Two single-message batches plus a label occupy four rows — a blank divides them.
    let mut app = App::new();
    app.composer.queued.push_back(batch(&["a"]));
    app.composer.queued.push_back(batch(&["b"]));
    assert_eq!(queued_rows(&app, 40), 4);
}

#[test]
fn queued_lines_separate_batches_with_a_blank_row() {
    // Tab-opened batches read as separate turns: a blank row sits between
    // each batch, grouping the follow-ups apart from the first queue.
    let mut app = App::new();
    app.composer.queued.push_back(batch(&["first"]));
    app.composer.queued.push_back(batch(&["later"]));
    let lines = queued_lines(&app, 40);
    assert_eq!(
        lines.len(),
        4,
        "label + two single-message batches + one separator"
    );
    assert!(
        plain(&lines[1]).contains("❯ first"),
        "{:?}",
        plain(&lines[1])
    );
    assert_eq!(
        plain(&lines[2]).trim(),
        "",
        "a blank separator row divides the batches"
    );
    assert!(
        plain(&lines[3]).contains("❯ later"),
        "{:?}",
        plain(&lines[3])
    );
}

#[test]
fn queued_lines_render_a_shell_entry_with_the_red_bang_prompt() {
    // A queued !command renders like the exec cell it becomes: the red `! `
    // Role::Shell header (not the ❯ user bullet), inset two columns.
    let mut app = App::new();
    app.composer
        .queued
        .push_back(QueuedTurn::Shell("ls -la".into()));
    let lines = queued_lines(&app, 40);
    let expected = message_lines(Role::Shell, "ls -la", 38); // 40 minus the indent
    assert_eq!(lines.len(), expected.len() + 1);
    assert!(
        plain(&lines[1]).contains("! ls -la"),
        "the red shell prompt, not ❯: {:?}",
        plain(&lines[1])
    );
    assert_eq!(
        lines[1].spans[0].content.as_ref(),
        "  ",
        "inset two columns, the indent outside the dark block"
    );
}

#[test]
fn queued_lines_divide_a_text_batch_and_a_shell_entry() {
    // A text batch and a shell entry are separate turns: a blank row divides
    // them, the text keeping its ❯ bullet and the command its red `! `.
    let mut app = App::new();
    app.composer.queued.push_back(batch(&["hello"]));
    app.composer
        .queued
        .push_back(QueuedTurn::Shell("ls".into()));
    let lines = queued_lines(&app, 40);
    assert_eq!(lines.len(), 4, "label + message + blank divider + shell");
    assert!(
        plain(&lines[1]).contains("❯ hello"),
        "{:?}",
        plain(&lines[1])
    );
    assert_eq!(plain(&lines[2]).trim(), "", "a blank divider");
    assert!(plain(&lines[3]).contains("! ls"), "{:?}", plain(&lines[3]));
}

#[test]
fn queued_rows_count_wrapped_lines() {
    // A queued message wraps like a user message, so a long one is >1 row.
    let mut app = App::new();
    app.composer
        .queued
        .push_back(batch(&["one two three four five six seven eight"]));
    assert!(queued_rows(&app, 16) >= 2, "a long queued message wraps");
}

#[test]
fn queued_rows_are_uncapped_every_message_counts() {
    // No display cap (codex shows the whole backlog): ten queued messages
    // are eleven rows with their label.
    let mut app = App::new();
    app.composer.queued.push_back(QueuedTurn::Messages {
        texts: (0..10).map(|i| format!("m{i}")).collect(),
        images: Vec::new(),
    });
    assert_eq!(queued_rows(&app, 40), 11);
}

#[test]
fn queued_lines_indent_two_columns_and_keep_the_user_style() {
    // The queue is inset two columns from the strip's left edge; past the
    // indent each message is exactly a user message (❯ bullet, dark
    // background) wrapped to the remaining width — and the indent itself
    // stays *outside* the dark block.
    let mut app = App::new();
    app.composer.queued.push_back(batch(&["world"]));
    let lines = queued_lines(&app, 40);
    let expected = message_lines(Role::User, "world", 38); // 40 minus the indent
    assert_eq!(lines.len(), expected.len() + 1);
    assert_eq!(plain(&lines[1]), format!("  {}", plain(&expected[0])));
    let indent = &lines[1].spans[0];
    assert_eq!(indent.content.as_ref(), "  ");
    assert_eq!(
        indent.style.bg, None,
        "the indent sits outside the dark block"
    );
    assert!(
        lines[1].spans[1..].iter().all(|s| s.style.bg.is_some()),
        "past the indent the user-message background holds: {lines:?}"
    );
}

#[test]
fn queued_lines_list_every_message_with_the_user_bullet() {
    let mut app = App::new();
    app.composer.queued.push_back(batch(&["world", "again"]));
    let all: String = queued_lines(&app, 40)
        .iter()
        .map(plain)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(all.contains("  ❯ world"), "{all:?}");
    assert!(all.contains("  ❯ again"), "{all:?}");
}

#[test]
fn queued_lines_wrap_a_long_message_across_rows() {
    let mut app = App::new();
    app.composer
        .queued
        .push_back(batch(&["alpha beta gamma delta epsilon"]));
    let lines = queued_lines(&app, 18);
    assert!(lines.len() >= 2, "a long queued message wraps: {lines:?}");
    assert!(
        lines.iter().all(|l| plain(l).starts_with("  ")),
        "wrapped continuation rows carry the indent too: {lines:?}"
    );
}

#[test]
fn queued_lines_list_the_whole_backlog_uncapped() {
    let mut app = App::new();
    app.composer.queued.push_back(QueuedTurn::Messages {
        texts: (0..10).map(|i| format!("m{i}")).collect(),
        images: Vec::new(),
    });
    let lines = queued_lines(&app, 40);
    assert_eq!(lines.len(), 11, "label and every queued message show");
    assert!(
        plain(&lines[10]).contains("❯ m9"),
        "{:?}",
        plain(&lines[10])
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
    // row, so the model/mode never disappear while a palette or `?` band is
    // open.
    assert_eq!(footer_rows(&with_session(), 3), 1);
}

#[test]
fn footer_line_names_the_model_in_the_accent_and_the_cwd_in_green() {
    let line = footer_line(&with_session(), 60);
    assert_eq!(plain(&line), "  ✻ dummy_model_name · ~/zeroth");
    // spans = [indent, ✻, model, separator, cwd] — the model and its
    // `✻` mark in the accent, the path in green, the separator dim, the
    // indent unstyled (docs/ui/footer.md).
    assert_eq!(line.spans[0].style.fg, None);
    assert_eq!(line.spans[1].style.fg, Some(footer_model_color()));
    assert_eq!(line.spans[2].style.fg, Some(footer_model_color()));
    assert_eq!(line.spans[3].style.fg, Some(footer_color()));
    assert_eq!(line.spans[4].style.fg, Some(footer_cwd_color()));
    // Every theme paints the two apart from each other and from the dim.
    for theme in Theme::ALL {
        with_theme(theme, || {
            assert_ne!(footer_model_color(), footer_color(), "{theme:?}");
            assert_ne!(footer_cwd_color(), footer_color(), "{theme:?}");
            assert_ne!(footer_model_color(), footer_cwd_color(), "{theme:?}");
        });
    }
}

#[test]
fn footer_line_truncates_with_an_ellipsis_when_narrow() {
    let line = footer_line(&with_session(), 20);
    let text = plain(&line);
    assert!(cols(&text) <= 20, "fits the width: {text:?}");
    assert!(text.ends_with('…'), "cut is visible: {text:?}");
    assert!(text.starts_with("  ✻ dummy_model"), "head kept: {text:?}");
}

#[test]
fn footer_line_shows_the_thinking_mode_beside_the_model() {
    // A reasoning-capable model carries its mode right after the model
    // name — `{model} {mode} · {cwd}` — so the current thinking level is
    // always visible (docs/providers/reasoning.md).
    use zeroth_model::catalog::{ReasoningEffort, ReasoningSupport, ThinkingMode};
    let mut app = with_session();
    app.set_thinking(Some((
        ReasoningSupport {
            efforts: vec![ReasoningEffort::Medium],
            can_disable: true,
            default_effort: None,
        },
        ThinkingMode::Effort(ReasoningEffort::Medium),
    )));
    let line = footer_line(&app, 60);
    assert_eq!(plain(&line), "  ✻ dummy_model_name medium · ~/zeroth");
    // The mode wears the status line's thinking colour, so the effort and
    // the `Thinking for` clause it buys read as one fact.
    let mode = line
        .spans
        .iter()
        .find(|s| s.content == " medium")
        .expect("the mode span");
    assert_eq!(mode.style.fg, Some(footer_qualifier_color()));
    assert_eq!(footer_qualifier_color(), status_thinking_color());
    assert_eq!(line.spans[1].style.fg, Some(footer_model_color()));
    // Off is a mode too — the user must see thinking is disabled.
    app.thinking.as_mut().unwrap().mode = Some(ThinkingMode::Off);
    assert_eq!(
        plain(&footer_line(&app, 60)),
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
    assert_eq!(display_cwd(Path::new("/srv/app"), None), "/srv/app");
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
    let mut app = with_session();
    app.begin_stream();
    app.push_chunk("hello");
    let h = live_height(&app.editor.input, 60, 24, true, 1, 0, 0, 0, 0, 1, 0);
    let mut buf = buffer(60, h);
    render_live(buf.area, &mut buf, &app);
    assert!(
        row(&buf, h - 1, 60).contains("dummy_model_name"),
        "the footer is ambient — present mid-turn too"
    );
}

// --- the transient toast (docs/ui/toast.md) ---

#[test]
fn toast_rows_is_zero_without_a_toast_and_one_with_it() {
    let mut app = App::new();
    assert_eq!(toast_rows(&app), 0);
    app.show_toast("Copied last message to clipboard", ToastKind::Info);
    assert_eq!(toast_rows(&app), 1);
}

#[test]
fn toast_line_colors_info_dim_and_error_red() {
    let mut app = App::new();
    app.show_toast("ok", ToastKind::Info);
    assert_eq!(toast_line(&app, 40).spans[1].style.fg, Some(toast_color()));
    app.show_toast("bad", ToastKind::Error);
    assert_eq!(
        toast_line(&app, 40).spans[1].style.fg,
        Some(toast_error_color())
    );
    assert_ne!(
        toast_line(&app, 40).spans[1].style.fg,
        Some(error_color()),
        "an error toast is quieter than the error bullet"
    );
}

#[test]
fn toast_line_truncates_with_an_ellipsis_when_narrow() {
    let mut app = App::new();
    app.show_toast(
        "a very long toast message that overflows the width",
        ToastKind::Info,
    );
    let text = plain(&toast_line(&app, 12));
    assert!(text.ends_with('…'), "truncated: {text:?}");
    assert!(cols(&text) <= 12, "fits the width: {text:?}");
}

#[test]
fn the_cursor_stays_put_when_the_footer_shows() {
    // The footer is reserved *below* the box, so injecting session info
    // must not move the cursor.
    let mut app = App::new();
    app.editor.input = TextArea::from_text("hi");
    let bare_h = live_height(&app.editor.input, 40, 24, false, 0, 0, 0, 0, 0, 0, 0);
    let bare = cursor_position(Rect::new(0, 0, 40, bare_h), &app);
    app.set_session_info("dummy_model_name", "~/zeroth");
    let footer_h = live_height(&app.editor.input, 40, 24, false, 0, 0, 0, 0, 0, 1, 0);
    let with_footer = cursor_position(Rect::new(0, 0, 40, footer_h), &app);
    assert_eq!(with_footer, bare, "cursor unchanged by the footer row");
}

#[test]
fn search_rows_take_the_footer_slot_even_without_session_info() {
    let app = searching(&[], "");
    assert_eq!(
        footer_rows(&app, 0),
        1,
        "the search line must show even when no session info is injected"
    );
}

#[test]
fn the_search_line_displaces_the_session_footer() {
    let mut app = searching(&["git status"], "git");
    app.set_session_info("dummy_model_name", "~/zeroth");
    let h = live_height(&app.editor.input, 60, 24, false, 0, 0, 0, 0, 0, 1, 0);
    let mut buf = buffer(60, h);
    render_live(buf.area, &mut buf, &app);
    let last = row(&buf, h - 1, 60);
    assert!(
        last.starts_with("  reverse-i-search: git"),
        "the query line sits in the footer slot: {last:?}"
    );
    assert!(
        !last.contains("dummy_model_name"),
        "the session footer is displaced: {last:?}"
    );
}

#[test]
fn the_search_line_shows_accept_hints_on_a_match() {
    let line = search_line(
        searching(&["git status"], "git")
            .overlays
            .history_search
            .as_ref()
            .unwrap(),
    );
    let text = plain(&line);
    assert_eq!(text, "  reverse-i-search: git  enter accept · esc cancel");
    // The query is cyan and the hint keys are cyan+bold, the rest dim
    // (codex's history_search_footer_line styling).
    let query = &line.spans[2];
    assert_eq!(query.content.as_ref(), "git");
    assert_eq!(query.style.fg, Some(search_query_color()));
    let enter = line
        .spans
        .iter()
        .find(|s| s.content.as_ref() == "enter")
        .expect("enter key span");
    assert_eq!(enter.style.fg, Some(search_query_color()));
    assert!(enter.style.add_modifier.contains(Modifier::BOLD));
}

#[test]
fn the_search_line_shows_no_match_in_red() {
    let line = search_line(
        searching(&["git status"], "zzz")
            .overlays
            .history_search
            .as_ref()
            .unwrap(),
    );
    assert_eq!(plain(&line), "  reverse-i-search: zzz  no match");
    let no_match = line.spans.last().unwrap();
    assert_eq!(no_match.style.fg, Some(error_color()));
}

#[test]
fn the_search_line_is_bare_while_idle() {
    let line = search_line(
        searching(&["git status"], "")
            .overlays
            .history_search
            .as_ref()
            .unwrap(),
    );
    assert_eq!(plain(&line), "  reverse-i-search: ");
}

#[test]
fn the_cursor_sits_at_the_end_of_the_query_in_the_search_line() {
    let app = searching(&["git status"], "git");
    let h = live_height(&app.editor.input, 60, 24, false, 0, 0, 0, 0, 0, 1, 0);
    let area = Rect::new(0, 0, 60, h);
    let (x, y) = cursor_position(area, &app);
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
    assert_eq!(footer_rows(&App::new(), 0), 0, "not in shell mode");
}

#[test]
fn the_shell_mode_line_displaces_the_session_footer() {
    let mut app = shelling("ls -la");
    app.set_session_info("dummy_model_name", "~/zeroth");
    let h = live_height(&app.editor.input, 60, 24, false, 0, 0, 0, 0, 0, 1, 0);
    let mut buf = buffer(60, h);
    render_live(buf.area, &mut buf, &app);
    let last = row(&buf, h - 1, 60);
    assert!(last.starts_with("  Shell mode"), "the hint shows: {last:?}");
    assert!(
        !last.contains("dummy_model_name"),
        "the session footer is displaced: {last:?}"
    );
}

#[test]
fn the_shell_mode_line_is_red() {
    let line = shell_mode_line();
    assert_eq!(plain(&line), "  Shell mode");
    let label = line.spans.last().unwrap();
    assert_eq!(label.content.as_ref(), "Shell mode");
    assert_eq!(label.style.fg, Some(shell_mode_color()));
}

#[test]
fn shell_mode_swaps_the_composer_prompt_for_a_red_bang() {
    // The absorbed `!` renders back as the prompt: `! pwd`, not `❯ pwd`.
    let app = shelling("pwd");
    let h = live_height(&app.editor.input, 60, 24, false, 0, 0, 0, 0, 0, 1, 0);
    let mut buf = buffer(60, h);
    render_live(buf.area, &mut buf, &app);
    assert_eq!(row(&buf, 1, 60).trim_end(), "! pwd");
    assert_eq!(
        buf[(0, 1)].fg,
        shell_mode_color(),
        "the bang prompt is red, the shell accent"
    );
}

#[test]
fn the_cursor_stays_in_the_box_in_shell_mode() {
    // Unlike the Ctrl+R search (which owns the footer cursor), shell mode
    // keeps the cursor on the composer's command line.
    let app = shelling("ls");
    let h = live_height(&app.editor.input, 60, 24, false, 0, 0, 0, 0, 0, 1, 0);
    let area = Rect::new(0, 0, 60, h);
    let (_, y) = cursor_position(area, &app);
    assert!(y < h - 1, "cursor is in the box, not on the footer row");
}

#[test]
fn footer_rows_reserves_the_slot_while_primed() {
    // Like the Ctrl+R search line, the hint shows even with no session
    // info injected — the slot exists whenever the gesture is armed.
    let mut app = App::new();
    assert_eq!(footer_rows(&app, 0), 0);
    app.composer.backtrack.primed = true;
    assert_eq!(footer_rows(&app, 0), 1);
}

#[test]
fn backtrack_hint_line_names_the_second_esc() {
    let line = backtrack_hint_line();
    assert_eq!(
        plain(&line),
        format!("{FOOTER_INDENT}esc again to edit previous message"),
    );
    // Spans: indent, the bold-cyan key, the dim label (the search-hint
    // styling).
    assert_eq!(line.spans[1].style.fg, Some(search_query_color()));
    assert!(line.spans[1].style.add_modifier.contains(Modifier::BOLD));
    assert_eq!(line.spans[2].style.fg, Some(footer_color()));
}

#[test]
fn the_footer_appends_the_running_shell_count() {
    // inline 模式没有 F7 agent 条，计数就留在这里——每个模式里恰好一处
    // （`docs/ui/redesign.md` §1.11）。
    let mut app = App::new();
    app.set_session_info("kimi-k2", "~/repo");
    assert_eq!(
        plain(&footer_line(&app, 80)).trim_end(),
        "  ✻ kimi-k2 · ~/repo"
    );
    app.bg_started("bash_1", "ping x.com", None, true, None);
    assert_eq!(
        plain(&footer_line(&app, 80)).trim_end(),
        "  ✻ kimi-k2 · ~/repo · 1 shell"
    );
    app.bg_started("bash_2", "ping y.com", None, true, None);
    assert_eq!(
        plain(&footer_line(&app, 80)).trim_end(),
        "  ✻ kimi-k2 · ~/repo · 2 shells"
    );
}

#[test]
fn the_fullscreen_footer_leaves_the_shell_count_to_the_agent_bar() {
    // 全屏：计数归 F7 agent 条，footer 只有那四段。
    let mut app = App::new();
    app.set_fullscreen(true);
    app.set_session_info("kimi-k2", "~/repo");
    app.bg_started("bash_1", "ping x.com", None, true, None);
    assert_eq!(
        plain(&footer_line(&app, 80)).trim_end(),
        "  ✻ kimi-k2 · ~/repo",
        "the fullscreen footer carries no shell count"
    );
}

#[test]
fn the_fullscreen_footer_has_nothing_to_light_up_for_a_shell() {
    // 全屏时 ↓ 聚焦的是 F7 agent 条上的计数，footer 没有这一段落
    // （`docs/ui/redesign.md` §1.11）。
    let mut app = App::new();
    app.set_fullscreen(true);
    app.set_session_info("kimi-k2", "~/repo");
    app.bg_started("bash_1", "ping x.com", None, true, None);
    use zeroth_model::input::{KeyCode, KeyEvent, KeyModifiers};
    app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    let focused = footer_line(&app, 80);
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
    let mut app = App::new();
    app.set_session_info("dummy_model_name", "~/repo");
    app.begin_stream();
    app.start_agent_group(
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
    app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    let texts: Vec<String> = agent_list_lines(&app, 100).iter().map(plain).collect();
    assert!(texts[1].starts_with("❯ ● main"), "{}", texts[1]);
    assert_eq!(
        plain(&agent_hint_line(&app)),
        "  ↑/↓ to select · Enter to view"
    );
    assert_eq!(footer_rows(&app, 0), 1, "the hint takes the footer slot");
    // ↓ moves onto the agent row; the hint gains the stop key.
    app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    let texts: Vec<String> = agent_list_lines(&app, 100).iter().map(plain).collect();
    assert!(texts[2].starts_with("❯ ◯ "), "{}", texts[2]);
    assert_eq!(plain(&agent_hint_line(&app)), "  Enter to view · x to stop");
    // Once that agent has settled (here: the user's own `x`), the same key
    // means something else — the red row is cleared, not stopped again.
    app.stop_agent("a1");
    assert_eq!(
        plain(&agent_hint_line(&app)),
        "  Enter to view · x to clear"
    );
}

// --- the `!` shell mode + its exec cell (docs/input/shell-command.md) ---

/// An app in shell mode with `command` typed (the bang absorbed into the
/// mode flag, codex-style — the textarea holds just the command).
fn shelling(command: &str) -> App {
    let mut app = App::new();
    app.shell_mode = true;
    app.editor.input = TextArea::from_text(command);
    app
}

#[test]
fn the_queued_memo_rebuilds_when_the_theme_changes() {
    // The pending rows are styled user bubbles, so the memo's fingerprint
    // carries the active theme: a `/theme` switch repaints them rather than
    // serving rows in the old palette (`docs/ui/theme.md`).
    use crate::ui::palette::{palette_of, with_theme};
    use zeroth_app::app::Theme;
    let mut app = App::new();
    app.composer
        .queued
        .push_back(batch(&["also check the tests"]));
    // The bubble's ground rides the content spans (the indent stays bare).
    let ground = |app: &App| queued_lines(app, 40)[1].spans[1].style.bg;
    assert_eq!(ground(&app), Some(palette_of(Theme::Zeroth).user_bg));
    assert_eq!(
        with_theme(Theme::Latte, || ground(&app)),
        Some(palette_of(Theme::Latte).user_bg),
        "the bubble repainted on Latte's pale ground"
    );
    assert_eq!(
        ground(&app),
        Some(palette_of(Theme::Zeroth).user_bg),
        "…and back"
    );
}

#[test]
fn footer_line_shows_the_speed_tier_beside_the_thinking_mode() {
    // A selected speed tier wears its name right after the thinking mode —
    // `{model} {mode} {tier} · {cwd}` — so fast mode is always visible
    // (docs/providers/fast-mode.md); standard shows nothing.
    use zeroth_model::catalog::{ReasoningEffort, ReasoningSupport, ThinkingMode};
    use zeroth_model::catalog::{ServiceTier, SpeedState};
    let mut app = with_session();
    app.set_thinking(Some((
        ReasoningSupport {
            efforts: vec![ReasoningEffort::Medium],
            can_disable: true,
            default_effort: None,
        },
        ThinkingMode::Effort(ReasoningEffort::Medium),
    )));
    let fast = ServiceTier::new("priority", "Fast", "1.5x speed, increased usage");
    app.set_speed(SpeedState::new(vec![fast], None));
    assert_eq!(
        plain(&footer_line(&app, 60)),
        "  ✻ dummy_model_name medium · ~/zeroth",
        "standard: no tier word"
    );
    app.speed.as_mut().unwrap().toggle("priority");
    let line = footer_line(&app, 60);
    assert_eq!(plain(&line), "  ✻ dummy_model_name medium fast · ~/zeroth");
    // Both qualifiers — what Ctrl+T and the tier's command turn — wear one
    // colour beside the model's.
    for word in [" medium", " fast"] {
        let span = line
            .spans
            .iter()
            .find(|s| s.content == word)
            .expect("a qualifier span");
        assert_eq!(span.style.fg, Some(footer_qualifier_color()), "{word:?}");
    }
    // Without a thinking mode the tier still follows the model name.
    app.set_thinking(None);
    assert_eq!(
        plain(&footer_line(&app, 60)),
        "  ✻ dummy_model_name fast · ~/zeroth"
    );
    // Whatever tier a record lists wears its own name there — the word is
    // the selection's label, so a new tier needs nothing of the footer.
    let ultrafast = ServiceTier::new("ultrafast", "Ultrafast", "The fastest available responses.");
    app.set_speed(SpeedState::new(
        vec![
            ServiceTier::new("priority", "Fast", "1.5x speed, increased usage"),
            ultrafast,
        ],
        Some("ultrafast".to_string()),
    ));
    assert_eq!(
        plain(&footer_line(&app, 60)),
        "  ✻ dummy_model_name ultrafast · ~/zeroth"
    );
}

#[test]
fn the_footer_marks_the_model_and_shows_its_suffix() {
    // The compact row names the model by its last path segment and leads it
    // with the one model mark `✻`; the wire id stays in `/model` and Ctrl+O.
    let mut app = App::new();
    app.set_session_info("deepseek/deepseek-v4.1-flash", "~/x");
    app.set_session_provider("magpie");
    let line = footer_line(&app, 120);
    let text = plain(&line);
    assert!(
        text.starts_with("  ✻ deepseek-v4.1-flash · ~/x"),
        "the suffix, not the wire id: {text}"
    );
    assert!(!text.contains("[magpie]"), "no provider bracket: {text}");
    let mark = line
        .spans
        .iter()
        .find(|span| span.content == "✻ ")
        .expect("the model mark");
    assert_eq!(mark.style.fg, Some(footer_model_color()));
    let model = line
        .spans
        .iter()
        .find(|span| span.content == "deepseek-v4.1-flash")
        .expect("the model suffix");
    assert_eq!(model.style.fg, Some(footer_model_color()));
}

#[test]
fn the_footer_uses_one_model_mark_for_every_provider() {
    // The row is terse: one `✻` model mark, not a route-dependent brand glyph.
    let mut app = App::new();
    app.set_session_info("deepseek/deepseek-v4.1-flash", "~/x");
    for provider in ["openrouter", "opencode_go", "ollama", "my_gateway"] {
        app.set_session_provider(provider);
        let text = plain(&footer_line(&app, 120));
        assert!(
            text.starts_with("  ✻ deepseek-v4.1-flash · ~/x"),
            "{provider}: {text}"
        );
    }
}

#[test]
fn an_unknown_provider_needs_no_bracket() {
    // A user-added provider and a model name no family table knows: the
    // compact row still leads with `✻`; the bracket is gone.
    let mut app = App::new();
    app.set_session_info("my-finetune-v3", "~/x");
    app.set_session_provider("my_gateway");
    let text = plain(&footer_line(&app, 120));
    assert!(text.starts_with("  ✻ my-finetune-v3 · ~/x"), "{text}");
    assert!(!text.contains('['), "no bracket: {text}");
}

#[test]
fn the_footer_falls_back_from_a_model_family_to_the_provider_mark() {
    // A checkpoint name that says nothing about its family still gets the
    // provider's mark — the local server is the fact the reader needs.
    let mut app = App::new();
    app.set_session_info("my-finetune-v3", "~/x");
    app.set_session_provider("ollama");
    let text = plain(&footer_line(&app, 120));
    assert!(text.starts_with("  ✻ my-finetune-v3 · ~/x"), "{text}");
}

#[test]
fn pending_sets_name_their_target_turns_without_changing_message_rows() {
    let mut app = App::new();
    app.steered.push_back("now".into());
    app.composer.queued.push_back(batch(&["later"]));
    app.composer.queued.push_back(batch(&["last"]));
    let rows: Vec<_> = queued_lines(&app, 40).iter().map(plain).collect();
    assert_eq!(rows[0].trim(), "Pending current turn");
    assert_eq!(rows[1].trim(), "❯ now");
    assert!(rows[2].trim().starts_with("Enter inject"), "{rows:?}");
    assert_eq!(rows[4].trim(), "Queued next turn");
    assert_eq!(rows[5].trim(), "❯ later");
    assert_eq!(rows[7].trim(), "❯ last");
    assert_eq!(queued_rows(&app, 40) as usize, rows.len());
    assert_eq!(
        rows.iter()
            .filter(|row| row.contains("Queued next turn"))
            .count(),
        1
    );
}

#[test]
fn a_running_agent_labels_its_own_pending_sets() {
    let mut app = App::new();
    app.begin_stream();
    app.start_agent_group(false, &[spec("a1", "Task", false)]);
    app.steered.push_back("main only".into());
    app.queue_agent_chat("a1", "agent now");
    app.open_agent_view("a1");
    app.queue_agent_followup("agent later");
    let text = queued_lines(&app, 40)
        .iter()
        .map(plain)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("Pending current turn"), "{text}");
    assert!(text.contains("Queued next turn"), "{text}");
    assert!(text.contains("agent now") && text.contains("agent later"));
    assert!(!text.contains("main only"));
}

#[test]
fn a_mid_turn_text_draft_explains_steering_and_queueing() {
    let mut app = App::new();
    app.set_session_info("model", "~/repo");
    app.begin_stream();
    app.editor.input.insert_str("change direction");
    assert!(plain(&footer_line(&app, 80)).contains("Enter steers · Tab queues"));
    app.editor.input.clear();
    assert!(!plain(&footer_line(&app, 80)).contains("Enter steers"));
}

#[test]
fn footer_compacts_deep_cwd_to_keep_footer_concise() {
    let mut app = App::new();
    app.set_session_info("deepseek-v4.1-flash", "~/Documents/Projects/zeroth");
    app.set_context_window(Some(1_000_000));
    app.begin_stream();
    app.apply_usage(&zeroth_model::events::TokenUsage {
        input: 12_200,
        output: 100,
        ..zeroth_model::events::TokenUsage::default()
    });
    let line = plain(&footer_line(&app, 60));
    assert!(line.contains("…/zeroth"), "{line:?}");
    assert!(line.contains("▱▱▱▱▱▱ 1%"), "{line:?}");
}

#[test]
fn footer_line_matches_compact_status_layout() {
    let mut app = App::new();
    app.set_session_info("deepseek-v4.1", "~/Documents/Projects/zeroth-remake");
    app.set_git_status(Some("main".to_string()), true);
    app.set_context_window(Some(100));
    app.begin_stream();
    app.apply_usage(&zeroth_model::events::TokenUsage {
        input: 50,
        ..zeroth_model::events::TokenUsage::default()
    });
    app.bg_started("bash_1", "sleep 1", None, true, None);
    app.bg_started("bash_2", "sleep 2", None, true, None);
    app.set_permission_mode(Some(zeroth_model::permission::PermissionMode::Auto));

    let line = plain(&footer_line(&app, 90));
    assert!(
        line.starts_with("  ✻ deepseek-v4.1 · …/zeroth-remake · ⎇ main* · ▰▰▰▱▱▱ 50%"),
        "{line:?}"
    );
    assert!(line.ends_with("auto"), "{line:?}");
}

// --- 等待行（docs/ui/redesign.md §1.13）---

/// 一个已宣告、正在跑的调用；`args` 就是等待行要显示的目标。
fn running(app: &mut App, name: &str, args: &str) {
    app.begin_stream();
    app.start_tool_batch(&[zeroth_model::events::ToolCallSummary {
        call_id: None,
        name: name.to_string(),
        args: args.to_string(),
    }]);
    app.start_tool(name, args, None);
}

/// 等待行的第一行，中文界面下。
fn steer_row(app: &App) -> String {
    let rows: Vec<String> = queued_lines(app, 80).iter().map(plain).collect();
    assert!(!rows.is_empty(), "no queued rows at all");
    rows[0].clone()
}

#[test]
fn the_steer_row_names_the_tool_the_elapsed_and_the_interrupt_cost() {
    // 只写「待发送」不够：用户要知道在跟什么抢时间、抢输了会怎样，才能决定
    // 要不要立刻打断（`docs/ui/redesign.md` §1.13）。`Write` 会写盘且不能转后台，
    // 所以代价是「留下半写产物」。
    let mut app = App::new();
    running(&mut app, "Write", "notes.md");
    app.set_command_elapsed(Some(std::time::Duration::from_secs(12)));
    app.steered.push_back("先别写了".to_string());
    let rows: Vec<String> = with_lang(Lang::Zh, || {
        queued_lines(&app, 80).iter().map(plain).collect()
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
    let mut app = App::new();
    running(&mut app, "Read", "src/main.rs");
    app.steered.push_back("换个文件".to_string());
    let row = with_lang(Lang::Zh, || steer_row(&app));
    assert!(row.contains("可随时打断"), "{row}");
    assert!(!row.contains("半写"), "{row}");
}

#[test]
fn a_backgroundable_command_is_not_advertised_as_destructive() {
    // Ctrl+B 能把命令转后台：这时立刻发送不损失任何东西，等待行不该吓人。
    let mut app = App::new();
    running(&mut app, "Bash", "cargo build");
    app.steered.push_back("别的".to_string());
    let row = with_lang(Lang::Zh, || steer_row(&app));
    assert!(row.contains("转后台继续跑"), "{row}");
    assert!(!row.contains("半写"), "{row}");
}

#[test]
fn the_steer_row_falls_back_to_the_plain_label_with_nothing_running() {
    // 说得出「在等谁」才配写等待行；没有正在跑的调用就用旧的静态标签，
    // 也不挂那一行快捷键。
    let mut app = App::new();
    app.steered.push_back("now".to_string());
    let rows: Vec<String> = with_lang(Lang::Zh, || {
        queued_lines(&app, 80).iter().map(plain).collect()
    });
    assert_eq!(rows.len(), 3, "label, the message, the keys: {rows:?}");
    assert!(rows[0].contains("等待本轮结束"), "{rows:?}");
    assert!(rows[2].contains("ctrl+enter / ctrl+g 立即发送"), "{rows:?}");
}

#[test]
fn the_footer_is_model_cwd_branch_gauge_and_mode_only() {
    // 定稿的四段 + 右缘模式（`docs/ui/redesign.md` §1.11）：没有品牌、没有
    // shell 计数、没有第二行。任何一段回来了，这条就会响。
    let mut app = App::new();
    app.set_fullscreen(true);
    app.set_session_info("deepseek-v4.1", "~/repo");
    app.set_git_status(Some("main".to_string()), true);
    app.set_context_window(Some(100));
    app.bg_started("bash_1", "sleep 1", None, true, None);
    let line = plain(&footer_line(&app, 90)).trim_end().to_string();
    for present in ["✻ deepseek-v4.1", "~/repo", "⎇ main*", "▱▱▱▱▱▱"] {
        assert!(line.contains(present), "missing {present}: {line:?}");
    }
    for gone in ["◈ Zeroth", "shell", "1 shell"] {
        assert!(!line.contains(gone), "{gone} is back: {line:?}");
    }
    assert_eq!(line.matches(" · ").count(), 3, "{line:?}");
    assert!(
        app.fullscreen(),
        "the four-segment rule is the fullscreen one"
    );
}
