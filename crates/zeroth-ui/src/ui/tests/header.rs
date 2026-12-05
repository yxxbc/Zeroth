//! The startup banner (`docs/ui/header.md`, `docs/ui/mascot.md`).

use super::*;
use crate::ui::theme::header_meta_color;
use crate::ui::wrap::cols;
use zeroth_media::images::{self, ImagePolicy};

/// 欢迎页的 ASCII / 图片分支共享一个进程级 policy；测试用同一把锁串行化，
/// 并在进入时显式设成“无图形”，不继承上一个测试留下的状态。
fn welcome_ascii_policy() -> std::sync::MutexGuard<'static, ()> {
    let guard = images::policy_lock();
    images::set_policy(ImagePolicy::default());
    images::set_welcome_image_path(None);
    guard
}

#[test]
fn transcript_opens_with_the_header_banner() {
    // The Ctrl+O overlay shows the same conversation the inline view
    // holds, and that conversation opens with the startup banner
    // (docs/ui/header.md): the transcript's first rows are the banner plus a
    // blank spacer, then the history walk.
    let app = transcript_fixture();
    let lines = transcript_lines(&app, 80);
    let banner = header_lines(&app, 80);
    assert!(!banner.is_empty());
    let head: Vec<String> = lines.iter().take(banner.len()).map(plain).collect();
    let want: Vec<String> = banner.iter().map(plain).collect();
    assert_eq!(head, want, "the banner tops the transcript");
    assert_eq!(
        plain(&lines[banner.len()]).trim(),
        "",
        "a spacer divides the banner from the conversation"
    );
    let texts: Vec<String> = lines
        .iter()
        .map(|l| plain(l).trim_end().to_string())
        .collect();
    assert!(texts.iter().any(|t| t == "❯ hello"), "{texts:?}");
}

#[test]
fn startup_notice_is_one_dim_indented_row() {
    // The checkpoint pre-flight's `Snapshotting …` line
    // (docs/state/checkpoint.md): scrollback chrome committed above the banner,
    // wearing the banner's indent and dim meta colour so the two read as one
    // block; a narrow width truncates rather than wrapping, because the row
    // is a status, not prose.
    let notice = "Snapshotting 326 files (7.9 MB) for checkpoints…";
    let lines = startup_notice_lines(notice, 90);
    assert_eq!(lines.len(), 1);
    assert_eq!(plain(&lines[0]), format!("  {notice}"));
    let narrow = startup_notice_lines(notice, 24);
    assert_eq!(narrow.len(), 1, "truncated, never wrapped");
    assert!(cols(&plain(&narrow[0])) <= 24, "{:?}", plain(&narrow[0]));
    assert!(plain(&narrow[0]).ends_with('…'), "{:?}", plain(&narrow[0]));
}

#[test]
fn header_title_is_bold_name_over_dim_version() {
    let lines = header_lines(&with_session(), 90);
    let name = lines
        .iter()
        .flat_map(|line| line.spans.iter())
        .find(|s| s.content.contains("Zeroth"))
        .expect("the name span");
    assert!(
        name.style.add_modifier.contains(Modifier::BOLD),
        "the name is bold"
    );
    let version = lines
        .iter()
        .flat_map(|line| line.spans.iter())
        .find(|s| s.content.contains("(v"))
        .expect("the version span");
    assert_eq!(
        version.style.fg,
        Some(crate::ui::theme::header_meta_color()),
        "the version is dim"
    );
}

#[test]
fn offline_demo_hint_sigil_is_cyan_and_configured_banner_omits_cwd_and_hints() {
    let configured = header_text(&with_session(), 90);
    assert!(configured.contains("Zeroth (v"), "{configured:?}");
    assert!(!configured.contains("~/zeroth"), "{configured:?}");
    assert!(!configured.contains("/ commands"), "{configured:?}");

    let mut demo = with_session();
    demo.set_offline_demo(true);
    let lines = header_lines(&demo, 90);
    let hint = lines
        .iter()
        .find(|line| plain(line).contains("/login"))
        .expect("the offline demo hint row")
        .spans
        .iter()
        .rfind(|s| s.content == "/login")
        .expect("the /login span");
    assert_eq!(hint.style.fg, Some(crate::ui::theme::header_accent_color()));
}

#[test]
fn header_falls_back_to_a_text_badge_when_very_narrow() {
    let width = 20;
    let lines = header_lines(&with_session(), width);
    let text = lines.iter().map(plain).collect::<Vec<_>>().join("\n");
    assert!(
        !text.contains('█'),
        "no room for the mascot at {width}: {text:?}"
    );
    assert!(text.contains("Zeroth"), "text badge: {text:?}");
    // A prerelease version is wider than the 20-column fallback, so the badge
    // is clamped like every other banner row rather than carrying it whole.
    // On a short stable version the whole version still fits.
    if cols(zeroth_model::APP_VERSION) + cols("Zeroth v") <= width as usize {
        assert!(
            text.contains(zeroth_model::APP_VERSION),
            "version: {text:?}"
        );
    }
    for line in &lines {
        assert!(
            cols(&plain(line)) <= width as usize,
            "fits {width}: {line:?}"
        );
    }
}

#[test]
fn welcome_hero_is_a_centered_ring_with_the_name_in_its_heart() {
    // 空屏三改：15×8 的环（名字嵌在环心）+ 一个空行 + tagline + 一行 CTA
    // （docs/ui/redesign.md §1.2）。环是壁纸「大环 + 地平线」的文字等价物。
    let _guard = welcome_ascii_policy();
    let app = with_session();
    let width = 80;
    let art_w = 15;
    let lines = welcome_lines(&app, width);
    assert_eq!(lines.len(), 11, "8 ring rows + spacer + tagline + CTA");
    let texts: Vec<String> = lines.iter().map(plain).collect();
    let pad = (width as usize - art_w) / 2;
    for (index, row) in texts.iter().take(8).enumerate() {
        // 每行都是「统一缩进 + 15 列的环行」：左边不越过块，右边不出块。
        let leading = cols(row) - cols(row.trim_start());
        assert!(
            leading >= pad,
            "ring row {index} never starts left of the block: {row:?}"
        );
        assert_eq!(
            cols(row),
            pad + art_w,
            "ring row {index} keeps the block {art_w} columns wide: {row:?}"
        );
    }
    let widest = &texts[3];
    assert_eq!(
        cols(widest) - cols(widest.trim_start()),
        pad,
        "the row whose arc touches the edge is flush at the block's left: {widest:?}"
    );
    assert!(
        texts[4].contains("Zeroth"),
        "the name sits in the ring's heart: {texts:?}"
    );
    assert!(
        !texts[..8].iter().any(|row| row.contains("v0")),
        "the version rides the CTA, never the ring: {texts:?}"
    );
    let tagline = texts
        .iter()
        .find(|row| row.contains("lives in your terminal"))
        .expect("the tagline");
    let trimmed = tagline.trim();
    let tagline_leading = cols(tagline) - cols(tagline.trim_start());
    assert_eq!(
        tagline_leading,
        (width as usize - cols(trimmed)) / 2,
        "the tagline is centered"
    );
    let cta = texts
        .iter()
        .find(|row| row.contains("/ commands"))
        .expect("the configured CTA");
    assert!(
        cta.contains(zeroth_model::APP_VERSION),
        "the version rides the CTA line: {cta:?}"
    );
}

#[test]
fn welcome_hero_falls_back_to_the_banner_when_too_narrow() {
    let _guard = welcome_ascii_policy();
    let app = with_session();
    let narrow = welcome_lines(&app, 20);
    let text = narrow.iter().map(plain).collect::<Vec<_>>().join("\n");
    assert!(!text.contains('█'), "no room for the wordmark: {text:?}");
    assert!(text.contains("Zeroth"), "the text badge remains: {text:?}");
}

#[test]
fn welcome_hero_prefers_the_v2_wallpaper_when_graphics_are_available() {
    // 图形终端优先走 `banner-v2.png`：用一张占位路径验证 carrier 行的布局，
    // 真正解码/绘制发生在绘制边界（P1b）。
    let _guard = images::policy_lock();
    images::set_policy(ImagePolicy {
        show: true,
        max_cols: 120,
        auto_resize: true,
        font: (10, 20),
        available: true,
        graphics: true,
    });
    images::set_welcome_image_path(Some("/tmp/zeroth-welcome-wallpaper.png".to_string()));
    let lines = welcome_lines(&with_session(), 100);
    let carriers = lines
        .iter()
        .filter_map(|line| {
            line.spans
                .iter()
                .find_map(|span| images::carrier_parts(span.style.underline_color?))
        })
        .count();
    assert_eq!(carriers, 13, "the wallpaper reserves its 13 fitted rows");
    let text = lines.iter().map(plain).collect::<Vec<_>>().join("\n");
    assert!(text.contains("lives in your terminal"), "{text:?}");
    assert!(text.contains("/ commands"), "{text:?}");
    images::set_welcome_image_path(None);
    images::set_policy(ImagePolicy::default());
}

#[test]
fn header_without_a_session_still_shows_the_wordmark_and_version() {
    let text = header_text(&App::new(), 90);
    assert!(
        text.contains("Zeroth"),
        "the wordmark still draws: {text:?}"
    );
    assert!(
        text.contains(zeroth_model::APP_VERSION),
        "version: {text:?}"
    );
    assert!(
        !text.contains("~/"),
        "no cwd row without a session: {text:?}"
    );
    assert!(!text.contains("commands"), "the hint is omitted: {text:?}");
}

#[test]
fn header_avoids_the_smoke_reserved_strings() {
    // The banner shares the screen with the smoke suite's structural
    // counters (docs/ui/header.md, smoke Phases 11/16/17): it must never carry
    // these markers, nor a full `─` rule / bare `❯` row.
    for width in [16u16, 24, 50, 90] {
        {
            let app = with_session();
            let lines = header_lines(&app, width);
            let text = lines.iter().map(plain).collect::<Vec<_>>().join("\n");
            for banned in [
                "for commands",
                "dummy_model_name",
                "Happy",
                "Done for",
                "esc to interrupt",
                "Conversation interrupted",
            ] {
                assert!(
                    !text.contains(banned),
                    "width {width} leaks {banned:?}: {text:?}"
                );
            }
            for line in &lines {
                let row = plain(line);
                let trimmed = row.trim();
                let is_rule = !trimmed.is_empty() && trimmed.chars().all(|c| c == '─');
                assert!(!is_rule, "width {width} drew a rule row: {row:?}");
                assert_ne!(trimmed, "❯", "width {width} drew a bare prompt row");
            }
        }
    }
}

// --- the banner-topped repaint tail (docs/ui/header.md) ---

#[test]
fn banner_tail_restores_the_banner_over_the_rebuilt_tail() {
    // Every purge rebuild reconstructs scrollback from nothing, so the
    // banner unconditionally tops it — banner, spacer, then the tail.
    let out = banner_tail(
        vec![Line::raw("LOGO"), Line::raw("meta")],
        vec![Line::raw("❯ hi"), Line::raw("ok")],
    );
    let texts: Vec<String> = out.iter().map(plain).collect();
    assert_eq!(texts, ["LOGO", "meta", "", "❯ hi", "ok"]);
}

#[test]
fn banner_tail_never_clips() {
    // The banner tops the fresh scrollback whatever the conversation's
    // length (the tail itself is already capped by the rebuild's budget).
    let tail: Vec<Line<'static>> = (0..100).map(|i| Line::raw(format!("r{i}"))).collect();
    let out = banner_tail(vec![Line::raw("LOGO")], tail);
    assert_eq!(out.len(), 102, "banner + spacer + every tail row");
    assert_eq!(plain(&out[0]), "LOGO");
}

// --- the startup header banner (docs/ui/header.md) ---

/// The whole banner as one plain string (rows joined by newlines).
fn header_text(app: &App, width: u16) -> String {
    header_lines(app, width)
        .iter()
        .map(plain)
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn startup_paragraph_wraps_under_the_banner_indent() {
    // Startup prose is meant to be read in full, so it wraps where the
    // status notice clamps: every row
    // wears the banner's indent and dim meta colour, no row is wider than the
    // terminal, and no word is lost at any width.
    let text =
        "Zeroth sends one anonymous ping a day so its users can be counted, never your prompts.";
    let wide = startup_paragraph_lines(text, 120);
    assert_eq!(wide.len(), 1);
    assert_eq!(plain(&wide[0]), format!("  {text}"));
    let narrow = startup_paragraph_lines(text, 40);
    assert!(narrow.len() > 1, "wrapped, never clamped: {narrow:?}");
    for line in &narrow {
        let row = plain(line);
        assert!(row.starts_with("  "), "{row:?}");
        assert!(cols(&row) <= 40, "{row:?}");
        for span in line.spans.iter().filter(|s| !s.content.trim().is_empty()) {
            assert_eq!(span.style.fg, Some(header_meta_color()), "{row:?}");
        }
    }
    let joined = narrow
        .iter()
        .map(|l| plain(l).trim().to_string())
        .collect::<Vec<_>>()
        .join(" ");
    assert_eq!(joined, text, "every word survives");
    // Even a width too narrow for the indent yields rows, never a panic or
    // an empty result (the render pipeline's extreme-size rule).
    assert!(!startup_paragraph_lines(text, 1).is_empty());
    assert!(!startup_paragraph_lines(text, 0).is_empty());
}

#[test]
fn update_card_keeps_every_character_at_all_widths() {
    use zeroth_host::update::{DEFAULT_REPO_URL, PackageManager, notice, update_command};

    let compact = |text: &str| {
        text.chars()
            .filter(|c| !c.is_whitespace() && !"╭╮╰╯─│*`".contains(*c))
            .collect::<String>()
    };
    // The card's own command, and the longest a package manager names.
    for command in [
        update_command(None),
        update_command(Some(PackageManager::Npm)),
    ] {
        let expected = compact(&format!(
            "Update available{}",
            notice("0.1.0", "0.2.0", DEFAULT_REPO_URL, &command)
        ));
        assert!(update_notice_lines(0, "0.1.0", "0.2.0", DEFAULT_REPO_URL, &command).is_empty());
        for width in 1..=160 {
            let lines = update_notice_lines(width, "0.1.0", "0.2.0", DEFAULT_REPO_URL, &command);
            let rendered: String = lines.iter().map(plain).collect();
            assert_eq!(
                compact(&rendered),
                expected,
                "lost content at width {width} for {command}"
            );
            for line in &lines {
                assert!(
                    line.width() <= usize::from(width),
                    "overflow at {width}: {line:?}"
                );
            }
        }
    }
    let wide = update_notice_lines(
        120,
        "0.1.0",
        "0.2.0",
        DEFAULT_REPO_URL,
        &update_command(None),
    );
    assert!(
        wide.iter().all(|line| line.width() <= 78),
        "bounded reading width"
    );
    assert_eq!(wide.len(), 7, "the card stays compact on a normal terminal");
    // The card is framed: the top row opens the box, the last closes it.
    assert!(plain(&wide[0]).contains('╭'), "{:?}", plain(&wide[0]));
    assert!(
        plain(&wide[wide.len() - 1]).contains('╰'),
        "{:?}",
        plain(&wide[wide.len() - 1])
    );
}

#[test]
fn update_card_uses_the_active_theme_for_title_border_and_commands() {
    use crate::ui::theme::{border_color, header_accent_color, notice_text_color};
    use zeroth_host::update::DEFAULT_REPO_URL;

    for theme in zeroth_app::app::Theme::ALL {
        with_theme(theme, || {
            let lines = update_notice_lines(
                80,
                "0.1.0",
                "0.2.0",
                DEFAULT_REPO_URL,
                &zeroth_host::update::update_command(None),
            );
            let span_for = |needle: &str| {
                lines
                    .iter()
                    .flat_map(|line| &line.spans)
                    .find(|span| span.content.contains(needle))
                    .unwrap_or_else(|| panic!("missing {needle}"))
            };
            let title = span_for("Update available");
            assert_eq!(title.style.fg, Some(header_accent_color()));
            assert!(title.style.add_modifier.contains(Modifier::BOLD));
            assert_eq!(span_for("╭").style.fg, Some(border_color()));
            assert_eq!(span_for("running").style.fg, Some(notice_text_color()));
            assert!(
                span_for("v0.2.0")
                    .style
                    .add_modifier
                    .contains(Modifier::BOLD),
                "the new version is the one thing to see"
            );
            // The wrapper splits a code span at its space, so the command's
            // second word stands for it; the title's `Update` is capitalised.
            for command in ["update", "/settings", "ZEROTH_UPDATE_CHECK=0"] {
                assert_eq!(span_for(command).style.fg, Some(header_accent_color()));
            }
        });
    }
}

#[test]
fn the_hint_points_at_login_until_a_model_is_configured() {
    let mut app = with_session();
    app.set_offline_demo(true);
    let text = header_text(&app, 90);
    assert!(text.contains("Connect a model → /login"), "{text:?}");
    assert!(
        !text.contains("@ files"),
        "no discovery row before a model: {text:?}"
    );
    app.set_offline_demo(false);
    let text = header_text(&app, 90);
    assert!(text.contains("Zeroth (v"), "{text:?}");
    assert!(!text.contains("/ commands"), "{text:?}");
    assert!(!text.contains("/login"), "{text:?}");
}
