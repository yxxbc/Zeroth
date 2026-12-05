use super::*;
use zeroth_model::input::{KeyCode, KeyEvent, KeyModifiers};

#[test]
fn workspace_bar_hit_map_matches_display_cells_and_windows_to_focus() {
    let mut app = App::new();
    app.set_fullscreen(true);
    app.start_agent_group(
        false,
        &[zeroth_model::events::AgentSpec {
            id: "a1".into(),
            description: "界面測試".into(),
            agent_type: "test".into(),
            prompt: "task".into(),
            background: false,
            call_id: None,
            arguments: None,
        }],
    );
    app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    app.on_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
    let area = Rect::new(2, 3, 7, 1);
    let mut buf = Buffer::empty(area);
    let hits = super::super::session_bar::render_session_bar(area, &mut buf, &app);
    assert_eq!(hits.tab_at(2, 3), Some(Some("a1")));
    assert_eq!(hits.tab_at(5, 3), Some(Some("a1")));
    assert_eq!(hits.tab_at(9, 3), None);
    assert_eq!(hits.tab_at(2, 2), None);
    assert_eq!(buf[(4, 3)].symbol(), "界");
}

#[test]
fn session_bar_hides_without_subagents() {
    let mut app = App::new();
    app.set_fullscreen(true);
    assert_eq!(agent_list_rows(&app), 0);
    let area = Rect::new(0, 0, 40, 1);
    let mut buf = Buffer::empty(area);
    let hits = super::super::session_bar::render_session_bar(area, &mut buf, &app);
    assert_eq!(hits.tab_at(2, 0), None);
}
