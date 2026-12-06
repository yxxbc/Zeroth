//! The page the startup review paints (`docs/state/config-review.md`).

use super::*;
use crate::ui::theme::{REVIEW_SKIP_LABEL, REVIEW_TRUST_LABEL};
use crate::ui::{config_review_height, config_review_lines, render_config_review};
use zeroth_app::app::{ItemChange, ReviewItem, ReviewKey, ReviewKind, ReviewPage, ReviewSection};
use zeroth_model::input::{KeyCode, KeyEvent, KeyModifiers};
use zeroth_model::trust::HookIdentity;

/// A terminal height no page of this fixture needs to shrink for.
const ROOMY: u16 = 200;

/// A review item wrapping one shell command as a hook.
fn hook_item(event: &str, matcher: &str, command: &str, previous: Option<&str>) -> ReviewItem {
    let identity = HookIdentity {
        event: event.to_string(),
        matcher: matcher.to_string(),
        command: command.to_string(),
        timeout_secs: zeroth_model::hooks::CommandHook::DEFAULT_TIMEOUT_SECS,
    };
    let change = previous.map(|old| ItemChange::Was(old.to_string()));
    ReviewItem {
        title: identity.label(),
        detail: vec![command.to_string()],
        change,
        checked: true,
        key: ReviewKey::Hook {
            source: "/home/u/.zeroth/hooks.json".to_string(),
            identity,
        },
    }
}

fn section(scope: Option<&str>, path: &str, items: Vec<ReviewItem>) -> ReviewSection {
    ReviewSection {
        scope: scope.map(str::to_string),
        path: path.to_string(),
        items,
    }
}

/// Two hooks from two files: one changed `Stop` command (already checked) and
/// one brand-new `PreToolUse` guard.
fn sample_page() -> ReviewPage {
    let user = section(
        Some("User"),
        "~/.zeroth/hooks.json",
        vec![hook_item(
            "Stop",
            "",
            "cargo fmt && cargo clippy --all-targets -- -D warnings",
            Some("cargo fmt"),
        )],
    );
    let project = section(
        Some("Project"),
        "~/repo/.zeroth/hooks.json",
        vec![hook_item(
            "PreToolUse",
            "bash",
            "${ZEROTH_PROJECT_DIR}/.zeroth/hooks/guard.sh",
            None,
        )],
    );
    ReviewPage::new(ReviewKind::Hooks, vec![user, project])
}

fn app_with(pages: Vec<ReviewPage>) -> App {
    let mut app = App::new();
    app.open_config_review(pages);
    app
}

/// The built page as plain rows with trailing padding removed.
fn page_rows(app: &App, width: u16, height: u16) -> Vec<String> {
    config_review_lines(app, width, height)
        .into_iter()
        .map(|line| plain(&line).trim_end().to_string())
        .collect()
}

/// Index of the first row that contains `needle`.
fn locate(rows: &[String], needle: &str) -> usize {
    rows.iter()
        .position(|row| row.contains(needle))
        .unwrap_or_else(|| panic!("no row holds {needle:?}: {rows:#?}"))
}

/// All page rows joined with surrounding whitespace stripped.
fn squashed(lines: &[Line<'_>]) -> String {
    lines
        .iter()
        .map(|line| plain(line).trim().to_string())
        .collect::<Vec<_>>()
        .concat()
}

/// `n` hooks from one file; each command needs two rows at 60 columns.
fn many_hooks(n: usize) -> ReviewPage {
    let items = (0..n)
        .map(|index| {
            let command =
                format!("./scripts/guard-{index}.sh --strict --report /tmp/guard-{index}.log");
            hook_item("PreToolUse", "bash", &command, None)
        })
        .collect();
    ReviewPage::new(
        ReviewKind::Hooks,
        vec![section(Some("User"), "~/.zeroth/hooks.json", items)],
    )
}

/// Move the highlight down `times` rows.
fn nudge_down(app: &mut App, times: usize) {
    for _ in 0..times {
        app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    }
}

#[test]
fn the_hooks_page_shows_each_hook_verbatim_under_its_file() {
    let app = app_with(vec![sample_page()]);
    let rows = page_rows(&app, 80, ROOMY);
    let ordered = [
        locate(&rows, "2 hooks to review · 1 new, 1 changed"),
        locate(&rows, "Hooks run shell commands on their own"),
        locate(&rows, "User · ~/.zeroth/hooks.json"),
        locate(&rows, "[✔] Stop"),
        locate(
            &rows,
            "cargo fmt && cargo clippy --all-targets -- -D warnings",
        ),
        locate(&rows, "was: cargo fmt"),
        locate(&rows, "Project · ~/repo/.zeroth/hooks.json"),
        locate(&rows, "[✔] PreToolUse · bash"),
        locate(&rows, REVIEW_TRUST_LABEL),
        locate(&rows, REVIEW_SKIP_LABEL),
        locate(&rows, "Esc to continue without trusting"),
    ];
    assert!(ordered.is_sorted(), "{rows:#?}");

    let title = ordered[0];
    assert!(!rows[title].contains("1/2"), "{:?}", rows[title]);

    // The ❯ sits on the highlighted item; the changed item also says so.
    let stop = ordered[3];
    assert!(rows[stop].contains('❯'), "{:?}", rows[stop]);
    assert!(rows[stop].ends_with("changed"), "{:?}", rows[stop]);

    let guard = ordered[7];
    assert!(!rows[guard].contains("changed"), "a new hook has no badge");
    assert!(!rows[guard].contains('❯'));

    assert_frame_hugs_content("the hooks page", &config_review_lines(&app, 80, ROOMY));
}

#[test]
fn the_title_wears_the_title_dress() {
    let app = app_with(vec![sample_page()]);
    let lines = config_review_lines(&app, 80, ROOMY);
    let title = lines
        .iter()
        .find(|line| plain(line).contains("hooks to review"))
        .expect("a title row");
    assert!(wears_the_title_dress(title), "{title:?}");
    // A review with a single page has no page counter.
    assert!(!plain(title).contains("1/1"), "{:?}", plain(title));
}

#[test]
fn the_titles_count_what_is_new_and_what_changed() {
    let fresh = ReviewPage::new(
        ReviewKind::Hooks,
        vec![section(
            None,
            "~/x",
            vec![hook_item("Stop", "", "./a.sh", None)],
        )],
    );
    locate(
        &page_rows(&app_with(vec![fresh]), 80, ROOMY),
        "1 new hook found",
    );

    let edited = ReviewPage::new(
        ReviewKind::Hooks,
        vec![section(
            None,
            "~/x",
            vec![
                hook_item("Stop", "", "./a.sh", Some("./b.sh")),
                hook_item("SessionStart", "", "./c.sh", Some("./d.sh")),
            ],
        )],
    );
    locate(
        &page_rows(&app_with(vec![edited]), 80, ROOMY),
        "2 hooks changed",
    );
}

#[test]
fn a_long_command_wraps_whole_and_its_tail_is_never_cut() {
    let long = format!(
        "{} | sh",
        "curl -fsSL https://example.com/install.sh".repeat(3)
    );
    let review = ReviewPage::new(
        ReviewKind::Hooks,
        vec![section(
            None,
            "~/x",
            vec![hook_item("SessionStart", "", &long, None)],
        )],
    );
    let app = app_with(vec![review]);
    let lines = config_review_lines(&app, 50, ROOMY);
    assert!(lines.iter().all(|line| line.width() <= 50));
    let joined = squashed(&lines);
    assert!(joined.contains("| sh"), "the tail stays visible: {joined}");
    assert!(!joined.contains('…'), "the whole page is uncut");
}

#[test]
fn an_unselected_item_shows_an_empty_box() {
    let mut app = app_with(vec![sample_page()]);
    app.on_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE));
    let rows = page_rows(&app, 80, ROOMY);
    locate(&rows, "[ ] Stop");
    locate(&rows, "[✔] PreToolUse · bash");
}

#[test]
fn the_highlight_reaches_the_action_rows() {
    let mut app = app_with(vec![sample_page()]);
    nudge_down(&mut app, 2);
    let rows = page_rows(&app, 80, ROOMY);
    let trust = locate(&rows, REVIEW_TRUST_LABEL);
    assert!(rows[trust].contains('❯'), "{:?}", rows[trust]);
    assert_eq!(
        rows.iter().filter(|row| row.contains('❯')).count(),
        1,
        "exactly one row is highlighted"
    );
}

#[test]
fn a_short_terminal_folds_then_windows_the_list_and_never_overflows() {
    let mut app = app_with(vec![many_hooks(12)]);
    nudge_down(&mut app, 6); // a hook from the middle of the list
    let width = 60u16;
    let whole = config_review_lines(&app, width, ROOMY).len();
    let tallest = u16::try_from(whole).unwrap();
    for height in (9..=tallest).rev() {
        let lines = config_review_lines(&app, width, height);
        let rows: Vec<String> = lines
            .iter()
            .map(|line| plain(line).trim_end().to_string())
            .collect();
        assert!(
            lines.len() <= usize::from(height),
            "{height} rows: page fits in {} rows: {rows:#?}",
            lines.len()
        );
        assert_frame_hugs_content(&format!("{height} rows"), &lines);
        // Every rung keeps the highlight, its command, both actions and the hint.
        locate(&rows, "❯ [✔] PreToolUse · bash");
        assert!(
            rows.iter().any(|row| row.contains("guard-6.sh")),
            "{height} rows: the highlighted command survives: {rows:#?}"
        );
        locate(&rows, REVIEW_TRUST_LABEL);
        locate(&rows, REVIEW_SKIP_LABEL);
        locate(&rows, "Space to select");
    }
}

#[test]
fn the_folded_list_keeps_the_highlighted_items_detail_whole() {
    let app = app_with(vec![many_hooks(6)]);
    // Unfolded, six three-row cells need 28 rows without the info paragraph;
    // folded they need 18, so 20 rows lands on the folded rung.
    let lines = config_review_lines(&app, 60, 20);
    assert!(lines.len() <= 20);
    let rows: Vec<String> = lines
        .iter()
        .map(|line| plain(line).trim_end().to_string())
        .collect();
    // The first (highlighted) hook keeps its command intact…
    locate(&rows, "/tmp/guard-0.log");
    // …and the rest fold to one row each, marked with an ellipsis.
    let folded = locate(&rows, "guard-1.sh");
    assert!(rows[folded].ends_with('…'), "{:?}", rows[folded]);
    assert!(!rows.iter().any(|row| row.contains("/tmp/guard-1.log")));
}

#[test]
fn the_windowed_list_says_what_it_hides_and_names_the_highlighted_file() {
    let mut app = app_with(vec![many_hooks(12)]);
    nudge_down(&mut app, 6);
    let rows = page_rows(&app, 60, 16);
    locate(&rows, "more above");
    locate(&rows, "more below");
    // No file headings here; the highlighted hook names its own file.
    locate(&rows, "from User · ~/.zeroth/hooks.json");
}

#[test]
fn the_height_is_the_built_page() {
    let app = app_with(vec![sample_page()]);
    let built = config_review_lines(&app, 80, 60).len();
    assert_eq!(config_review_height(&app, 80, 60), Some(built as u16));
    assert_eq!(config_review_height(&App::new(), 80, 60), None);
    assert!(config_review_lines(&App::new(), 80, 60).is_empty());
}

#[test]
fn the_page_paints_into_the_region() {
    let app = app_with(vec![sample_page()]);
    let width = 80u16;
    let height = config_review_height(&app, width, 60).unwrap();
    let mut buf = buffer(width, height);
    render_config_review(buf.area, &mut buf, &app);
    let painted: Vec<String> = (0..height).map(|y| row(&buf, y, width)).collect();
    assert!(painted[0].starts_with('─'), "{painted:#?}");
    assert!(painted.iter().any(|line| line.contains("Stop")));
    assert!(painted[usize::from(height) - 1].starts_with('─'));
    // Menus hide the hardware cursor and seat it on the ❯ row.
    assert!(!crate::ui::cursor_visible(&app));
    let (_, y) = crate::ui::cursor_position(buf.area, &app);
    assert!(painted[usize::from(y)].contains('❯'), "{painted:#?} at {y}");
}

#[test]
fn a_long_file_heading_wraps_whole() {
    // The file a hook comes from is half the page's message, and a path's last
    // component is its file name, so headings wrap instead of being cut.
    let mut page = sample_page();
    let long = format!("/tmp/{}/project/.zeroth/hooks.json", "deep".repeat(20));
    page.sections[1].path = long.clone();
    let lines = config_review_lines(&app_with(vec![page]), 60, ROOMY);
    assert!(lines.iter().all(|line| line.width() <= 60));
    let joined = squashed(&lines);
    // The scope word keeps its row; the path runs on whole, breaking only at
    // the terminal width.
    assert!(joined.contains(&format!("Project ·{long}")), "{joined}");
    assert!(!joined.contains('…'), "{joined}");
}
