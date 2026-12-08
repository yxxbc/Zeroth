//! Pure rendering helpers.
//!
//! These functions never touch the terminal directly — they either compute
//! plain data ([`wrap_text`], [`live_height`], [`repin`], [`cursor_position`]),
//! build ratatui [`Line`]s ([`message_lines`]), or render into a [`Buffer`]
//! ([`render_live`]). That keeps them unit-testable with a plain `Buffer` or
//! ratatui's `TestBackend`, with no real terminal involved.
//!
//! One module per area — see `docs/architecture/module-layout.md` for the map. Every styling
//! and geometry constant lives in `theme`, and all width math goes through
//! `cols` in `wrap`.

use std::collections::VecDeque;
use std::ops::Range;
use std::time::Duration;

use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Layout, Margin, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Widget};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use zeroth_app::app::{
    App, BackgroundShell, BackgroundView, CommandTab, HistorySearch, KeyOnboarding, KeyStep,
    ModelLoad, ModelPicker, PaletteItem, QueuedTurn, ResumeControl, ResumeFilter, ResumeListRow,
    ResumePicker, ResumeSort, SearchState, command_query,
};
use zeroth_model::catalog::ModelEntry;
use zeroth_model::status::{TokenArrow, TurnStatus, TurnSummary};
use zeroth_model::tools::{LiveTail, PathDisplay, ToolCall, ToolStatus};
use zeroth_model::types::{HistoryItem, Role, ToastKind};
use zeroth_text::file_search::FileMatch;
use zeroth_text::highlight;
use zeroth_text::markdown;
use zeroth_text::textarea::TextArea;

mod agent;
mod ask_view;
mod assistant;
mod background_view;
mod cached_lines;
mod classifier_view;
mod config_review_view;
mod context_usage_view;
mod context_view;
mod conversation;
mod diff_view;
mod donate_view;
mod export_view;
mod file_cell;
mod footer;
mod header;
mod hook_cell;
mod hooks_view;
mod image;
mod inline;
mod inline_diff;
mod layout;
mod link_line;
mod live;
mod login_view;
mod math;
mod menu;
mod mermaid;
mod message;
mod model_view;
mod offline;
mod palette;
mod permission_view;
mod reasoning;
mod resume_view;
mod scene;
mod schedule;
mod scrollbar;
mod search;
mod secrets_view;
pub mod selection;
mod session_bar;
mod settings_view;
mod skills_view;
mod spinner_view;
mod status;
mod stream_render;
mod table;
mod tasks;
mod theme;
mod theme_view;
mod tips;
mod tool;
mod tool_group;
mod transcript;
mod view_flow;
mod web_fetch;
mod wrap;

pub use self::agent::{
    agent_group_lines, agent_hint_line, agent_list_lines, agent_list_rows, agent_notice_lines,
    agent_view_status, live_agent_group_lines,
};
pub use self::ask_view::{ask_height, ask_lines, render_ask};
pub use self::background_view::{background_view_lines, render_background_view};
pub use self::classifier_view::{classifier_body, classifier_lines};
pub use self::config_review_view::{
    config_review_height, config_review_lines, render_config_review,
};
pub use self::context_usage_view::{
    context_usage_height, context_usage_lines, render_context_usage,
};
pub use self::context_view::{
    ContextCache, DebugBody, context_body, context_lines, render_context_view,
};
pub use self::conversation::{
    UserPrompt, banner_tail, committed_history, conversation_lines, conversation_lines_carded,
    conversation_lines_carded_fullscreen, conversation_lines_expanded, conversation_lines_tracked,
    is_expandable, jump_hint_line, paint_card_backgrounds, pinned_prompt, pinned_prompt_line,
    repaint_lines, repaint_tail,
};
pub use self::diff_view::{diff_body_rows, render_diff_view};
pub use self::donate_view::{donate_picker_height, donate_view_lines, render_donate_picker};
pub use self::export_view::{
    export_picker_height, export_text, export_view_lines, render_export_picker,
};
pub use self::footer::{
    backtrack_hint_line, display_cwd, footer_height, footer_line, footer_line_leading, footer_rows,
    queued_lines, queued_rows, search_line, shell_mode_line, toast_line, toast_rows,
};
pub use self::header::{
    header_lines, header_lines_plain, notice_card_lines, startup_notice_lines,
    startup_paragraph_lines, update_notice_lines, welcome_lines,
};
pub use self::hook_cell::hook_report_lines;
pub use self::hooks_view::{hooks_menu_height, hooks_view_lines, render_hooks_menu};
pub use self::image::{image_block_lines, image_lines, item_image_paths, item_images};
pub use self::layout::{
    Repin, background_view_height, composer_width, cursor_position, cursor_visible,
    fitted_preview_rows, hang_rows, key_onboarding_height, live_height, live_region_rows,
    live_text_width, modal_needs_rebuild, model_picker_height, overlay_cursor_seat,
    permission_height, preview_budget, preview_rows, region_is_modal, repin, restore_cursor_row,
    scroll_anchor, stream_preview_max_rows, strip_has_status,
};
pub use self::link_line::{file_link_line_lines, link_line_lines};
pub use self::live::{
    composer_cursor_at, composer_image_at, conversation_live_lines,
    conversation_live_lines_with_reasoning_expanded, render_live, render_live_with_preview,
    render_workspace_live, render_workspace_live_cached,
};
pub use self::login_view::render_key_onboarding;
pub use self::menu::{
    band_rows, centered_window, command_menu_lines, file_menu_lines, file_menu_rows, menu_rows,
    menu_window, shortcuts_lines, shortcuts_rows, skill_menu_lines, skill_menu_rows,
};
pub use self::message::{compaction_lines, message_lines, message_lines_with_paths};
pub use self::model_view::render_model_picker;
pub use self::offline::{offline_lines, offline_rows};
pub use self::palette::{activate_theme, active_theme, set_code_theme, with_theme};
pub use self::permission_view::{
    permission_lines, permission_option_at, permission_option_rows, permission_remember_label,
    render_permission,
};
pub use self::reasoning::reasoning_lines;
pub use self::resume_view::{render_resume_picker, resume_row_at};
pub use self::scene::{Scene, SurfaceCache, SurfaceId};
pub use self::scrollbar::{
    COLUMNS as SCROLLBAR_COLUMNS, Cell as ScrollbarCell, render as render_scrollbar,
    rows as scrollbar_rows, thumb as scrollbar_thumb, top_after_drag as scrollbar_top_after_drag,
    top_for_row as scrollbar_top_for_row,
};
pub use self::secrets_view::{render_secrets_picker, secrets_picker_height, secrets_view_lines};
pub use self::selection::{highlight, slice};
pub use self::session_bar::SessionBarHits;
pub use self::settings_view::{render_settings, settings_height};
pub use self::skills_view::{render_skills_menu, skills_menu_height};
pub use self::spinner_view::{render_spinner_picker, spinner_picker_height};
pub use self::status::{
    background_notice_lines, format_elapsed, format_timeout, format_token_count,
    review_turn_summary_lines, status_line, status_line_with_verb, styled_status_line,
    summary_lines,
};
pub use self::stream_render::StreamRender;
pub use self::tasks::{checklist_lines, idle_task_lines, task_rows};
pub use self::theme::{COMPACTED_NOTICE, LIVE_MIN_HEIGHT};
pub use self::theme_view::{render_theme_picker, theme_picker_height};
pub use self::tips::{tip_lines, tip_rows};
pub use self::tool::{resolved_tools_commit_lines, tool_commit_lines, tool_lines};
pub use self::tool_group::tool_group_lines;
pub use self::transcript::{
    TranscriptCache, agent_transcript_lines, backtrack_scroll, backtrack_scroll_for,
    expanded_item_lines, render_tool_view, tool_view_body_rows, tool_view_max_scroll,
    tool_view_max_scroll_for, transcript_lines, transcript_selection,
};
pub use self::view_flow::{ViewFlow, view_body_skip, view_flow, view_flow_signature};
pub use self::wrap::wrap_text;

#[cfg(test)]
mod tests;
