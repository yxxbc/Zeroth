//! The `/resume` session picker (`docs/state/resume.md`).

use super::*;

// --- session info (the footer under the box; see docs/ui/footer.md) ---

#[test]
fn session_info_is_unset_by_default() {
    // The unit-test default: no footer until the I/O boundary injects the
    // display strings (the set_clock pattern).
    assert!(App::new().host.session.is_none());
}

#[test]
fn set_session_info_stores_the_display_strings() {
    let mut app = App::new();
    app.set_session_info("dummy_model_name", "~/zeroth");
    let session = app.host.session.as_ref().expect("session info stored");
    assert_eq!(session.model, "dummy_model_name");
    assert_eq!(session.cwd, "~/zeroth");
}

#[test]
fn resume_at_seats_arrow_browsing_at_the_entry() {
    let mut history = history_of(&["oldest", "middle", "newest"]);
    history.resume_at(1);
    // Browsing resumes as if "middle" had just been recalled: ↑ steps to
    // the entry older than it .
    assert!(history.should_navigate("middle", "middle".len()));
    assert_eq!(history.up(), Some("oldest".to_string()));
}

#[test]
fn slash_resume_runs_to_open_the_picker_when_idle() {
    let mut app = App::new();
    type_chars(&mut app, "/resume");
    assert_eq!(app.on_key(key(KeyCode::Enter)), Action::OpenResumePicker);
    assert!(
        app.editor.input.is_empty(),
        "running a command clears the draft"
    );
}

#[test]
fn open_resume_picker_enters_the_view_and_disarms_a_primed_backtrack() {
    let mut app = App::new();
    app.composer.backtrack.primed = true;
    app.open_resume_picker(vec![summary("a.jsonl", "hello")], "/repo".into());
    assert_eq!(app.nav.view, View::ResumePicker);
    assert!(
        !app.composer.backtrack.primed,
        "any view swap disarms the gesture"
    );
    let picker = app
        .overlays
        .resume_picker
        .as_ref()
        .expect("picker state is open");
    assert_eq!(picker.selected, 0);
    assert!(picker.query.is_empty());
    // defaults: filter Cwd, sort Updated, focus on the Filter tab.
    assert_eq!(picker.filter, ResumeFilter::Cwd);
    assert_eq!(picker.sort, ResumeSort::Updated);
    assert_eq!(picker.focus, ResumeControl::Filter);
}

#[test]
fn the_cwd_filter_hides_other_directories_until_toggled_to_all() {
    // Filter: [Cwd] All — the default mode lists only sessions
    // recorded in the picker's own cwd; → on the focused Filter control
    // switches to All (and back), reseating the selection.
    let mut app = picker_app(&[("a", "here one"), ("b", "here two")]);
    {
        let picker = app.overlays.resume_picker.as_mut().unwrap();
        picker
            .sessions
            .push(zeroth_kernel::session::SessionSummary {
                path: PathBuf::from("c"),
                updated_secs: 10,
                created_secs: 10,
                cwd: "/elsewhere".into(),
                cwd_exists: true,
                preview: "other repo".into(),
                ..Default::default()
            });
    }
    let picker = app.overlays.resume_picker.as_ref().unwrap();
    assert_eq!(picker.matches().len(), 2, "Cwd default hides /elsewhere");
    app.on_key(key(KeyCode::Down)); // move off the top
    app.on_key(key(KeyCode::Right)); // toggle the focused Filter control
    let picker = app.overlays.resume_picker.as_ref().unwrap();
    assert_eq!(picker.filter, ResumeFilter::All);
    assert_eq!(picker.matches().len(), 3, "All shows every session");
    assert_eq!(picker.selected, 0, "a mode change reseats the selection");
    app.on_key(key(KeyCode::Left)); // toggle back
    assert_eq!(
        app.overlays.resume_picker.as_ref().unwrap().filter,
        ResumeFilter::Cwd
    );
}

#[test]
fn interrupt_undo_stops_at_a_resumed_sessions_trailing_user_message() {
    // A rollout can end with a user message (quit mid-turn before any
    // reply); resuming installs it as the history tail. A NEW submission
    // undone by an early Esc must pull back only its own message — not
    // merge the resumed conversation's tail into the composer and drop it
    // from history.
    let mut app = App::new();
    app.record_user_message("old");
    let items = std::mem::take(&mut app.conversation.history);
    app.load_session(items);
    app.record_user_message("new");
    app.begin_stream();
    assert_eq!(app.interrupt_turn(0), Some(InterruptedTurn::Undone));
    assert_eq!(app.editor.input.text(), "new");
    assert_eq!(roles(&app), vec![Role::User], "the resumed tail survives");
    assert_eq!(message_at(&app, 0).text, "old");
}

// --- the mouse (docs/state/resume.md) ----------------------------------------

fn click_app() -> App {
    let mut app = App::new();
    app.open_resume_picker(
        (0..3)
            .map(|i| zeroth_kernel::session::SessionSummary {
                path: std::path::PathBuf::from(format!("s{i}")),
                updated_secs: 300,
                created_secs: 7_200,
                cwd: "/repo".into(),
                cwd_exists: true,
                preview: format!("session {i}"),
                ..Default::default()
            })
            .collect(),
        "/repo".into(),
    );
    app
}

#[test]
fn a_click_highlights_a_row_and_a_second_click_resumes_it() {
    // The permission prompt's two-step rule, for the same reason: a stray
    // click on a picker must not load a session.
    let mut app = click_app();
    assert_eq!(app.click_resume_row(2), Action::None);
    assert_eq!(
        app.overlays.resume_picker.as_ref().map(|p| p.selected),
        Some(2),
        "the first click only moves the highlight"
    );
    assert_eq!(
        app.click_resume_row(2),
        Action::ResumeSession(std::path::PathBuf::from("s2")),
        "the second click resumes the highlighted row"
    );
}

#[test]
fn a_click_off_the_rows_does_nothing() {
    let mut app = click_app();
    assert_eq!(app.click_resume_row(9), Action::None);
    assert_eq!(
        app.overlays.resume_picker.as_ref().map(|p| p.selected),
        Some(0)
    );
}

#[test]
fn a_click_with_no_picker_open_is_ignored() {
    let mut app = App::new();
    assert_eq!(app.click_resume_row(0), Action::None);
}

#[test]
fn moved_project_sessions_still_appear_in_default_filter() {
    // 项目文件夹移动后，旧会话的 cwd 已变化，但只要项目指纹一致或原目录已消失且项目名一致，
    // 默认过滤器依然能把历史会话完整列举出来。
    let mut app = App::new();
    let sessions = vec![
        zeroth_kernel::session::SessionSummary {
            path: PathBuf::from("git_moved.jsonl"),
            updated_secs: 60,
            created_secs: 60,
            cwd: "/old/location/my-repo".into(),
            project_id: "git-remote:github.com/org/my-repo".into(),
            project_name: "my-repo".into(),
            cwd_exists: false,
            preview: "old git session".into(),
            ..Default::default()
        },
        zeroth_kernel::session::SessionSummary {
            path: PathBuf::from("nongit_moved.jsonl"),
            updated_secs: 120,
            created_secs: 120,
            cwd: "/old/nongit/my-repo".into(),
            project_id: "path:/old/nongit/my-repo".into(),
            project_name: "my-repo".into(),
            cwd_exists: false,
            preview: "old nongit session".into(),
            ..Default::default()
        },
        zeroth_kernel::session::SessionSummary {
            path: PathBuf::from("other_existing.jsonl"),
            updated_secs: 30,
            created_secs: 30,
            cwd: "/other/place/my-repo".into(),
            project_id: "path:/other/place/my-repo".into(),
            project_name: "my-repo".into(),
            cwd_exists: true,
            preview: "unrelated existing dir".into(),
            ..Default::default()
        },
    ];
    app.open_resume_picker_for_project(
        sessions,
        "/new/location/my-repo".into(),
        "git-remote:github.com/org/my-repo".into(),
        "my-repo".into(),
    );
    let picker = app.overlays.resume_picker.as_ref().unwrap();
    let matches = picker.matches();
    assert_eq!(matches.len(), 2);
    assert_eq!(matches[0].preview, "old git session");
    assert_eq!(matches[1].preview, "old nongit session");
}

#[test]
fn all_filter_groups_sessions_by_project_with_current_first() {
    let mut app = App::new();
    let sessions = vec![
        zeroth_kernel::session::SessionSummary {
            path: PathBuf::from("other.jsonl"),
            updated_secs: 10,
            created_secs: 10,
            cwd: "/other/app".into(),
            project_id: "git-remote:github.com/org/other".into(),
            project_name: "other".into(),
            cwd_exists: true,
            preview: "other newest".into(),
            ..Default::default()
        },
        zeroth_kernel::session::SessionSummary {
            path: PathBuf::from("curr.jsonl"),
            updated_secs: 100,
            created_secs: 100,
            cwd: "/curr/repo".into(),
            project_id: "git-remote:github.com/org/curr".into(),
            project_name: "curr".into(),
            cwd_exists: true,
            preview: "current session".into(),
            ..Default::default()
        },
    ];
    app.open_resume_picker_for_project(
        sessions,
        "/curr/repo".into(),
        "git-remote:github.com/org/curr".into(),
        "curr".into(),
    );
    app.overlays.resume_picker.as_mut().unwrap().filter = ResumeFilter::All;
    let picker = app.overlays.resume_picker.as_ref().unwrap();
    let matches = picker.matches();
    assert_eq!(matches[0].preview, "current session", "当前项目应置顶");
    assert_eq!(matches[1].preview, "other newest");
    let grouped = picker.grouped_rows();
    assert!(matches!(
        grouped.first(),
        Some(ResumeListRow::GroupHeader {
            is_current: true,
            count: 1,
            ..
        })
    ));
}
