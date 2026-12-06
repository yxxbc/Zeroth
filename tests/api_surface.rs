//! Compile-time inventory of what `zeroth::app` and `zeroth::ui` make public.
//!
//! The two areas used to live in single files; today each is a module tree whose
//! `mod.rs` names its re-exports explicitly (see `docs/architecture/module-layout.md`).
//! Naming them is good for auditability, but silence is dangerous: a forgotten
//! re-export only surfaces when a caller asks for the symbol, and `main.rs` uses
//! merely a slice of the surface.
//!
//! Everything the old `app.rs` and `ui.rs` exported is therefore imported below.
//! The build itself is the check — drop an export or shuffle an item into another
//! module without updating the facade and this target stops compiling. The two
//! test functions at the bottom exist so cargo has something to report.

// The `app` facade: conversation state and the `/` command model.
#[rustfmt::skip]
#[allow(unused_imports)]
use zeroth::app::{
    Action, AgentGroup, AgentGroupEntry, AgentGroupLive,
    AgentNotice, AgentStop, App, ArgField,
    ArgsScanner, AskAnswerState, AskInput, AskPrompt,
    AskRow, BackgroundNotice, BackgroundShell, BackgroundView,
    Backtrack, BgCompletion, CommandEffect, CommandMenu,
    Compaction, ContextUsagePage, EntryJump, ContextUsageRow,
    FileSearch, DonatePicker, DonationAddress, SupportLink,
    ExportPicker, ExportTarget, Held, HistoryItem,
    HistorySearch, HooksLevel, HooksMenu, InputHistory,
    InterruptedTurn, KeyOnboarding, KeyStep, LocalChoice,
    LoginMethod, Look, LookFile, Message,
    ModelFetchError, ModelLoad, ModelPicker, OfflineInfo,
    PathDisplay, PermissionPrompt, ProviderChoice, QueuedTurn,
    Reasoning, ResumeControl, ResumeFilter, ResumePicker,
    ResumeSort, RetryInfo, Role, SearchState,
    ServerPage, ServerSave, ServerTest, SessionInfo,
    SettingRow, SecretField, SecretForm, SecretsPage,
    SettingsPicker, SkillMenuRow, SkillPicker, SkillsMenu,
    SlashCommand, Spinner, SpinnerFile, SpinnerPicker,
    SpinnerRow, StatusVerb, StreamError, TaskCallRecord,
    Theme, ThemePicker, ThemeRow, ThinkingState,
    Toast, ToastKind, TokenArrow, TokenAsk,
    ToolCall, ToolDraft, ToolDrafts, ConfigReview,
    ItemChange, ReviewAnswer, ReviewChoice, ReviewItem,
    ReviewKey, ReviewKind, ReviewPage, ReviewSection,
    ToolStatus, TurnStatus, TurnSummary, View,
    Withdrawn, DebugPage, AGENT_STOPPED_OUTPUT, CHECKPOINT_RESTORED_NOTICE,
    CD_BUSY_NOTICE, CD_USAGE_NOTICE, CHECKPOINT_REWOUND_NOTICE, COMMANDS,
    CONNECTION_LOST_NOTICE, DONATION_ADDRESSES, SUPPORT_LINKS, COMPACT_BUSY_NOTICE,
    COMPACT_EMPTY_NOTICE, COMPACT_VERB, COPY_EMPTY_NOTICE, COPY_OK_NOTICE,
    ERROR_TOOL_OUTPUT, INIT_BUSY_NOTICE, INIT_PROMPT, INTERRUPT_NOTICE,
    INTERRUPT_TOOL_OUTPUT, RESUME_BUSY_NOTICE, ShownTip, SHELL_EMPTY_NOTICE,
    SHELL_VERB, STATUS_VERBS, VERB_ROTATION, ask_row_number,
    ask_rows, command_query, matching_commands, parse_theme_file,
    previewed_display, shell_query, theme_file_json,
};

// Mark table for models, providers and links (docs/brand-icons.md).
#[rustfmt::skip]
#[allow(unused_imports)]
use zeroth::brand::{Brand, Tone};

// The `/cd` handle (docs/state/change-directory.md).
#[rustfmt::skip]
#[allow(unused_imports)]
use zeroth::workdir::WorkDir;

// The backend boundary: protocol, trait, cancellation flag and dummy demo all
// sit behind a by-name facade, like the split described in
// `docs/architecture/module-layout.md`. Every pre-split export is listed.
#[rustfmt::skip]
#[allow(unused_imports)]
use zeroth::stream::{
    AgentCallDone, AgentSpec, CancelToken, DummyAi,
    ReplySource, StallAi, StreamEvent, TokenUsage,
    RoundCall, ToolCallFragment, ToolCallSummary, ToolErrorKind,
    ToolRun, AGENT_DELAY, CHUNK_DELAY, MARKDOWN_TOUR,
    STARTUP_DELAY, THINK_CHUNK_DELAY, TOKEN_MAX_CHARS, TOOL_DELAY,
    chunks, dummy_response, image_ack, tokens,
    turn_events,
};

// the `Skill` tool’s pure model (docs/tools/skills.md).
#[rustfmt::skip]
#[allow(unused_imports)]
use zeroth::skills::{
    MentionToken, ParsedSkill, ProjectSkills, SkillError,
    SkillMatch, SkillMetadata, SkillParseError, SkillRegistry,
    SkillsFile, COMMON_ENV_VARS, DEFAULT_LISTING_BUDGET, MAX_LISTING_DESC_CHARS,
    MAX_SKILL_NAME_LEN, SKILL_BODY_MAX_BYTES, SKILL_FILE_NAME, SKILL_LOADED_DISPLAY,
    SKILL_MENTION_PREFIX, SKILL_TOOL_DISPLAY, SKILL_LISTING_HEADER, SKILL_TOOL_NAME,
    SKILL_TRUNCATION_MARKER, is_skill_tool, listing_budget, listing_message,
    mention_token, parse_skill, rank_skills, render_skill_body,
    shell_flavored_query, skill_listing, skill_section, unreported_errors,
    validate_skill_name,
};

// agent definitions’ pure model (docs/agents/subagents.md).
#[rustfmt::skip]
#[allow(unused_imports)]
use zeroth::subagents::{
    AGENTS_DIR_NAME, AGENT_FILE_EXT, AGENT_LISTING_HEADER, ALL_TOOLS,
    AgentDefinition, AgentFileError, AgentModel, AgentParseError,
    AgentTools, INHERIT_MODEL, MAX_AGENT_NAME_LEN, SubagentRegistry,
    agent_budget, agent_listing, agent_section, listing_sections,
    parse_agent, system_prompt_for, unknown_agent_message, unreported_errors as unreported_agent_errors,
    validate_agent_name, withheld_tool_message,
};

// placeholder credentials (docs/state/secrets.md).
#[rustfmt::skip]
#[allow(unused_imports)]
use zeroth::secrets::{
    MAX_SECRET_CONTEXT_CHARS, MAX_SECRET_NAME_LEN, MIN_SECRET_VALUE_CHARS, PLACEHOLDER_CLOSE,
    PLACEHOLDER_OPEN, SECRETS_FILE_NAME, SECRET_LISTING_HEADER, WRAP_MATCH_MIN_CHARS,
    RedactedMessage, Secret, SecretDraft, SecretError,
    SecretMeta, SecretRedactor, SecretRegistry, SecretStore,
    SecretValue, StreamRedactor, expand_arguments, expands_placeholders,
    format_secrets_file, masked_notice, normalize_name, normalize_name_char,
    parse_secrets_file, placeholder, secret_section, validate_draft,
    validate_name, validate_value,
};

// the leading `<system-reminder>` (docs/architecture/context.md).
#[rustfmt::skip]
#[allow(unused_imports)]
use zeroth::reminder::{
    REMINDER_CLOSE, REMINDER_OPEN, REMINDER_PREAMBLE, join_sections,
    reminder_message,
};

// the AGENTS.md instructions section (docs/state/project-doc.md).
#[rustfmt::skip]
#[allow(unused_imports)]
use zeroth::project_doc::{
    DOC_CHECKED_IN_NOTE, DOC_OVERRIDE_NOTE, INSTRUCTIONS_PREAMBLE, PROJECT_DOC_FILENAME,
    PROJECT_DOC_FILENAMES, PROJECT_DOC_MAX_BYTES, PROJECT_DOC_OVERRIDE_FILENAME, ProjectDoc,
    budget_docs, doc_budget, doc_chain, doc_heading,
    find_project_root, instructions_section, load_user_instructions, load_user_instructions_with,
};

// the shared `---` block parser.
#[rustfmt::skip]
#[allow(unused_imports)]
use zeroth::frontmatter::{
    FileError, field, scalars, split,
    truncate_chars, unreported,
};

// the task tools’ pure model (docs/tools/task-tools.md).
#[rustfmt::skip]
#[allow(unused_imports)]
use zeroth::tasks::{
    CreateArgs, GetArgs, Task, TaskRegistry,
    TaskCounts, TaskStatus, TaskStore, UpdateArgs,
    TASK_CREATE_TOOL, TASK_GET_TOOL, TASK_LIST_TOOL, TASK_TOOL_NAMES,
    TASK_UPDATE_TOOL, is_task_tool, task_display_name,
};

// rendering.
#[rustfmt::skip]
#[allow(unused_imports)]
use zeroth::ui::{
    Repin, Scene, StreamRender, SurfaceCache,
    SurfaceId, TranscriptCache, ViewFlow, COMPACTED_NOTICE,
    LIVE_MIN_HEIGHT, activate_theme, active_theme, agent_group_lines,
    agent_hint_line, agent_list_lines, agent_list_rows, agent_notice_lines,
    agent_transcript_lines, agent_view_status, background_notice_lines, background_view_height,
    background_view_lines, backtrack_hint_line, backtrack_scroll, backtrack_scroll_for,
    band_rows, banner_tail, centered_window, command_menu_lines,
    compaction_lines, classifier_body, classifier_lines, config_review_height,
    config_review_lines, context_body, context_lines, context_usage_height,
    context_usage_lines, ContextCache, DebugBody, ask_height,
    ask_lines, conversation_lines, cursor_position, display_cwd,
    donate_picker_height, donate_view_lines, export_picker_height, export_text,
    export_view_lines, file_menu_lines, file_menu_rows, footer_line,
    footer_rows, format_elapsed, format_timeout, format_token_count,
    header_lines, hook_report_lines, hooks_menu_height, hooks_view_lines,
    key_onboarding_height, live_agent_group_lines, live_height, menu_rows,
    menu_window, message_lines, modal_needs_rebuild, model_picker_height,
    permission_height, permission_lines, permission_remember_label, preview_rows,
    queued_lines, queued_rows, reasoning_lines, render_ask,
    render_background_view, render_context_usage, render_context_view, render_donate_picker,
    render_secrets_picker, secrets_picker_height, secrets_view_lines, render_export_picker,
    render_hooks_menu, render_config_review, render_key_onboarding, render_live,
    render_live_with_preview, render_model_picker, render_permission, render_resume_picker,
    render_settings, render_skills_menu, render_spinner_picker, render_theme_picker,
    render_tool_view, repaint_lines, repaint_tail, repin,
    restore_cursor_row, search_line, settings_height, shell_mode_line,
    skill_menu_lines, skill_menu_rows, skills_menu_height, spinner_picker_height,
    theme_picker_height, checklist_lines, idle_task_lines, image_block_lines,
    image_lines, item_image_paths, item_images, shortcuts_lines,
    shortcuts_rows, startup_notice_lines, startup_paragraph_lines, update_notice_lines,
    status_line, status_line_with_verb, stream_preview_max_rows, strip_has_status,
    styled_status_line, review_turn_summary_lines, summary_lines, task_rows,
    hang_rows, offline_lines, offline_rows, tip_lines,
    tip_rows, toast_line, toast_rows, tool_lines,
    tool_view_body_rows, tool_view_max_scroll, tool_view_max_scroll_for, transcript_lines,
    transcript_selection, view_body_skip, view_flow, view_flow_signature,
    with_theme, wrap_text,
};

/// Deliberately empty: resolving the imports above is the assertion; this name
/// gives cargo a result to print when they do not.
#[test]
fn every_pre_split_public_symbol_is_still_reachable() {}

#[test]
fn the_application_reexports_the_workspace_provider_policy_types() {
    let mode: zeroth::llm::reasoning::ThinkingMode =
        zeroth_providers::reasoning::ThinkingMode::Off;
    assert_eq!(
        zeroth::llm::reasoning::reasoning_effort_value(mode),
        Some("none")
    );
    let _: Option<zeroth::llm::service_tier::SpeedState> =
        zeroth_providers::service_tier::SpeedState::new(Vec::new(), None);
}
