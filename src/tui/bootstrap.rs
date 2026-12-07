//! Startup assembly and teardown for the terminal session.
//!
//! Each step in [`Session::bootstrap`] depends on the one before it, so the
//! sequence reads as a single narrative rather than a set of independent
//! builders. In particular: permissions are loaded first, because the backend
//! must be constructed around a gate that already knows this project's rules;
//! the banner goes into scrollback before any restored transcript; and the
//! `/resume` overlay is opened at the very end so it covers a screen whose
//! first repaint has already been requested.
//!
//! Two things are intentionally absent from the startup path. The
//! `EventStream` is not constructed until after `main` has synchronously
//! asked the terminal for the cursor location (invariant 1), and no store
//! failure is fatal: a missing config home just means nothing is persisted, a
//! checkpoint store that cannot initialize simply offers no checkpoints, and a
//! conversation that cannot be written is run without a rollout. The terminal
//! UI opens regardless.
//!
//! [`Session::shutdown`] unwinds in the opposite direction, with a hard time
//! bound. The backend is cancelled but never joined; a local `!` shell runner
//! gets a brief chance to reap its child; background shells and subagents are
//! killed; and the herdr pane is released last
//! (`docs/architecture/herdr.md`) before the session id goes back to `main`
//! for the exit hint.

use std::collections::HashMap;
use std::io;

use ratatui::crossterm::event::EventStream;
use ratatui::text::Line;

use zeroth::agents::AgentRegistry;
use zeroth::app::{App, Spinner, ToastKind};
use zeroth::background::{BackgroundRegistry, BgEvent};
use zeroth::checkpoint::{self, CheckpointRefusal, CheckpointStore};
use zeroth::frame;
use zeroth::paste::PasteBurst;
use zeroth::project_doc;
use zeroth::scratchpad;
use zeroth::stream::StreamEvent;
use zeroth::term::InlineViewport;
use zeroth::ui;

use super::history_store::InputHistoryStore;
use super::models::{HookSetup, ModelSession};
use super::permission::PermissionStore;
use super::recorder::SessionRecorder;
use super::shell::{SHELL_POLL_INTERVAL, SHELL_QUIT_KILL_WINDOW};
use super::startup::{LoadedSession, Startup, StartupSession};
use super::view::RESIZE_REFLOW_MAX_ROWS;
use super::workers::{ModelFetch, spawn_file_search_worker};
use super::{Session, StatusClocks, config, host};

impl<'t> Session<'t> {
    /// Assemble a session, wiring both directions of every channel, then draw
    /// the opening frame.
    ///
    /// The `startup` argument is whatever `--continue`/`--resume` asked for
    /// (`docs/cli/cli.md`); it takes effect before that frame. A `Load` puts
    /// the saved code state back, installs the saved transcript and makes the
    /// file the recorder's target; `Picker` starts directly in the `/resume`
    /// overlay. Any `[PROMPT]` rides along and is submitted as the first turn
    /// once the frame has been requested.
    pub(crate) fn bootstrap(
        term: &'t mut InlineViewport,
        startup: Startup,
        host: Option<&super::host::Host>,
    ) -> io::Result<Self> {
        let Startup {
            session: startup,
            prompt,
            permission_mode,
            print,
            fullscreen: _,
        } = startup;
        // Headless runs (`docs/cli/headless.md`) use the same session object
        // but show nothing and have nobody to answer prompts. The headless
        // loop owns prompt submission; here the flag only suppresses the
        // pieces that exist for a screen.
        let headless = print.is_some();
        let headless_verbose = print.as_ref().is_some_and(|options| options.verbose);
        let round_budget =
            print.map(|options| zeroth::llm::agent::RoundBudget::new(options.max_turns));
        // Replies travel from the backend thread to the loop over this tokio
        // sender, which lets the loop `select!`; the sender is safe to use off
        // the runtime.
        let (tx, reply_rx) = tokio::sync::mpsc::unbounded_channel::<StreamEvent>();
        // Frame requests go to a scheduler task; the scheduler's draw ticks
        // come back to the loop over its own channel.
        let (frame, frame_rx) = frame::channel();
        let (draw_tx, draw_rx) = tokio::sync::mpsc::unbounded_channel::<()>();
        tokio::spawn(frame::run_scheduler(frame_rx, draw_tx));

        let _t_early = super::timing::TimingGuard::new("startup.early");
        let mut app = App::new();
        // The viewport decides whether scroll keys belong to the conversation
        // or stay with the composer (`docs/ui/full-screen.md`).
        app.set_fullscreen(term.fullscreen());
        // Time enters the pure core only through this injection. Items are
        // stamped with local time, displayed in the Ctrl+O transcript
        // (`docs/ui/timestamps.md`).
        app.set_clock(host::local_timestamp);
        // Persistent recall (`docs/input/history-persistence.md`): the JSONL
        // history is read before the first paint, so arrow keys and Ctrl+R can
        // reach earlier sessions. Fresh submissions are appended once per loop
        // iteration via `take_unpersisted_inputs`.
        let hist_store = InputHistoryStore::new();
        // A headless prompt is not recall material, so a headless session
        // starts with no history either (`docs/cli/headless.md`).
        let _t = super::timing::TimingGuard::new("startup.history");
        if !headless {
            app.seed_input_history(hist_store.load());
        }
        drop(_t);
        // Everything stored per directory below is keyed by this path
        // (`docs/state/per-directory-state.md`): the two look choices, the
        // `/model` selection, `/settings`, and permission rules.
        let cwd = host.map_or_else(
            || std::env::current_dir().unwrap_or_default(),
            |host| host.cwd.clone(),
        );
        let project = host.map_or_else(|| cwd.display().to_string(), |host| host.project.clone());
        // The directory tools execute in, which `/cd` changes
        // (`docs/state/change-directory.md`). It starts at the launch
        // directory. Executors, the shell registry and the `!` runner read it
        // per call, so changing it does not rebuild anything; permissions,
        // checkpoints, the rollout and skills remain tied to the launch
        // directory.
        let work_dir = zeroth::workdir::WorkDir::new(cwd.clone());
        drop(_t_early);
        // The banner mascot (`docs/ui/mascot.md`): the directory's saved
        // `/mascot` choice, or — on the first launch here — the last choice
        // used anywhere, now pinned to this directory. Seeded before the
        // header is committed so the very first frame draws it; a missing or
        // broken file keeps the built-in default. Headless runs draw no banner
        // or spinner and therefore pin nothing.
        // The spinner style (`docs/ui/spinner.md`) is adopted the same way, so
        // the first turn's status line already has this directory's look.
        if !headless
            && let Some(spinner) =
                config::adopt_look::<Spinner>(config::spinner_json_path().as_deref(), &project)
        {
            app.set_spinner(spinner);
        }
        // The palette (`docs/ui/theme.md`) is next, before the banner is built:
        // the saved `/theme` choice is loaded, and activating it here makes it
        // the palette every renderer consults. Missing or corrupt means the
        // default theme.
        if let Some(theme) = config::load_theme(config::theme_json_path().as_deref()) {
            app.set_theme(theme);
        }
        zeroth::ui::activate_theme(app.theme());
        // A markdown code palette chosen in `/settings` is independent of the
        // chrome theme (*Markdown Catppuccin*), so apply it after the theme.
        zeroth::ui::set_code_theme(
            app.settings()
                .markdown_catppuccin
                .then_some(zeroth::highlight::CodeTheme::CatppuccinMocha),
        );

        let home = host
            .and_then(|host| host.home.clone())
            .or_else(zeroth_model::paths::home_dir);
        let config_home = host.map_or_else(config::config_home, |host| host.config_home.clone());

        // The session id, minted ONCE (it is nanos-derived — a second call is a
        // different id) and shared by everything that needs one: the temp tree
        // below and the lifecycle hooks' payloads, so a hook can find this
        // session's task output by the id it was handed.
        let session_id = host::session_id();
        // Internal task output and image caches remain scoped to this session.
        let session_tmp = config::session_tmp_root(&session_id);
        // How a `Read`/`Write`/`Edit` cell names its file (`docs/tools/tools.md`
        // *Path display*): relative under this cwd, `~`-relative under home,
        // absolute elsewhere — injected once, like the clock, so the pure
        // renderers never read the environment. An unreadable cwd (the
        // `unwrap_or_default` above) leaves the verbatim policy.
        app.set_path_display(zeroth::app::PathDisplay::new(cwd.clone(), home.clone()));
        // Where Ctrl+V pastes land (docs/input/image-paste.md): the config home,
        // not /tmp, so a resumed session still finds its pictures.
        let paste_dir = config::paste_store_dir(&session_id);
        // The store is durable, so it needs a bound: the oldest sessions'
        // folders go once it outgrows its cap (docs/input/image-paste.md).
        // Cleaning old pastes is a directory walk over a cache that can hold
        // thousands of images; it is not on the first-frame path. Detach it.
        let sweep_dir = paste_dir.clone();
        std::thread::spawn(move || config::sweep_image_cache(&sweep_dir));
        // Beside it, `images/` (docs/ui/images.md "Memory"): the backend re-sends
        // every attached picture on every later turn, so the shrunk copy it
        // builds is kept here and read back instead of being decoded from the
        // original each time. Creating the session tree is file I/O the first
        // frame does not need; a paste before the worker lands simply misses
        // the cache for that one turn.
        let image_tmp = session_tmp.clone();
        std::thread::spawn(move || {
            zeroth::images::set_payload_cache_dir(config::prepare_image_cache(&image_tmp));
        });

        // The background-shell registry (`docs/tools/background.md`). Shells
        // started by the model's `run_in_background`, or promoted by Ctrl+B,
        // get their own `select!` source: they survive turns, and the reply
        // channel is replaced on every interrupt or `/clear`. Live output is
        // also tee'd into per-task files under the temp tree, letting the model
        // peek at a long command while it runs.
        let (bg_tx, bg_rx) = tokio::sync::mpsc::unbounded_channel::<BgEvent>();
        let (wakeup_tx, wakeup_rx) =
            tokio::sync::mpsc::unbounded_channel::<zeroth::llm::tools::WakeupRequest>();
        // Those task files live beside the image cache in the session's temp
        // tree: `{tmp}/zeroth-{uid}/{session}/tasks/{id}.output`, built by the
        // pure `scratchpad::tasks_dir` over the root resolved above. Keep the
        // path short — the model echoes it in every background launch.
        //
        // Every shell child — the model's `bash`, background launches, and the
        // `!` runner — is detached from the controlling terminal through
        // `subprocess::tiers` (the `setsid` binary when available, otherwise
        // this executable re-run in the mode `main` installed). A `sudo`
        // password prompt therefore fails immediately rather than painting
        // over the TUI. Resolve the helper path once, here: it stays valid
        // even if a rebuild replaces the binary, the setsid tier ignores it,
        // and a failed `current_exe` merely shortens the chain.
        // User secrets (`docs/state/secrets.md`) come before anything that can
        // run a tool. One handle serves the shell registry, the executor, the
        // `!` runner and every backend build, so redaction is in force from
        // the first command. An unparsable file yields an empty store plus the
        // red toast raised below; it never degrades silently.
        let _t = super::timing::TimingGuard::new("startup.secrets");
        let (secrets, secrets_error) = match host {
            Some(host) => (host.secrets.clone(), host.secrets_error.clone()),
            None => match config::secrets_json_path()
                .map(|path| zeroth::llm::keystore::load_secrets_file(&path))
            {
                Some(Ok(store)) => (store, None),
                Some(Err(error)) => (zeroth::secrets::SecretStore::new(), Some(error)),
                None => (zeroth::secrets::SecretStore::new(), None),
            },
        };
        let secrets = zeroth::secrets::SecretRegistry::new(secrets);
        drop(_t);

        // The subagent registry (`docs/agents/agent-tool.md`): the model's
        // `agent` tool runs each child loop on its own thread, so agents are
        // another long-lived `select!` source, like background shells.
        let (agent_tx, agent_rx) = tokio::sync::mpsc::unbounded_channel();
        let _t_reg = super::timing::TimingGuard::new("startup.registries");
        let agent_registry = AgentRegistry::new(agent_tx);
        // The agent registry is built first because the background registry
        // points back at it: a shell owned by a subagent reports on that
        // agent's queue, and the agent's own call claims the exit there
        // (`docs/tools/bash-tools.md`, *One notice per exit*).
        let registry = BackgroundRegistry::new(bg_tx, scratchpad::tasks_dir(&session_tmp))
            .with_detach_helper(std::env::current_exe().ok())
            .with_secrets(secrets.clone())
            .with_routed_notes(std::sync::Arc::new(agent_registry.clone()))
            .with_work_dir(work_dir.clone());

        // The tool-permission gate (`docs/state/permissions.md`) is seeded
        // with this project's stored rules *before* the backend exists below.
        // That way every `write`/`edit`/`bash` call — from the main turn or
        // any subagent — raises an inline prompt and blocks its own thread
        // until answered.
        let _t = super::timing::TimingGuard::new("startup.permissions");
        let permissions = PermissionStore::open(&cwd, permission_mode);
        if let Some(gate) = permissions.gate() {
            // A write or edit that leaves the project still asks, even in
            // auto or edit mode (`docs/state/permissions.md`).
            gate.set_workspace(Some(cwd.clone()));
            // No one can answer in a headless run, so anything that would ask
            // is refused and the model is told (`docs/cli/headless.md`).
            if headless {
                gate.set_unattended();
            }
        }

        drop(_t);
        // The ask gate (`docs/tools/ask.md`): answers to the `AskUserQuestion`
        // modal are posted here to wake the waiting tool thread. It exists in
        // every session — asking is not a permission, so it ignores
        // ZEROTH_PERMISSIONS.
        let ask = zeroth::ask::AskGate::new();

        // The shared task list (`docs/tools/task-tools.md`): the executor
        // mutates it on the tool thread; the loop reads it, and replaces it
        // when a rewind happens.
        let task_registry = zeroth::tasks::TaskRegistry::new();
        drop(_t_reg);

        // Web-tool rules and the cooldown table (`docs/tools/web-search.md`):
        // one instance per session, so a source that said its quota was spent
        // stays asleep even across `/model`. Rules that cannot work disable
        // the pair entirely; a lone bad block costs only itself.
        let _t = super::timing::TimingGuard::new("startup.web");
        let (web_search, web_issue) = match zeroth::web::load_session_rules(config_home.as_deref())
        {
            Ok((rules, issues)) => {
                // One malformed block is reported and discarded on its own;
                // the first is enough for the toast, following the same rule
                // as `report_skill_errors` below.
                let issue = issues.first().map(ToString::to_string);
                (
                    Some(std::sync::Arc::new(zeroth::web::walk::Search::new(rules))),
                    issue,
                )
            }
            // A configuration that cannot work withdraws the whole set: the
            // tools are attached only when this is `Some`, and offering
            // nothing beats a search that fails on every call.
            Err(error) => (None, Some(error.to_string())),
        };
        drop(_t);
        // Skills found on disk (`docs/tools/skills.md`): a walk of the
        // project and user roots for `<root>/<name>/SKILL.md`, done once so
        // both the listing and the tool set are final before the backend
        // starts. A malformed `SKILL.md` is collected rather than fatal — one
        // bad skill must not remove the others — and reported in the startup
        // toast below.
        // Built-ins are synced into the personal root first so this very walk
        // sees them; otherwise a skill would only appear on the *second*
        // launch after installing the app. The sync rewrites its own files,
        // drops built-ins this binary no longer ships, never touches the
        // user's skills, and is skipped when ZEROTH_SKILLS_DIR replaces the
        // roots.
        let _t = super::timing::TimingGuard::new("startup.skills");
        let (found_skills, skill_errors) = match host {
            Some(host) => (host.skills.clone(), host.skill_errors.clone()),
            None => {
                let mut errors =
                    match zeroth::llm::skill::resolved_builtin_skills_dir(config_home.as_deref()) {
                        Some(root) => zeroth::llm::skill::sync_builtin_skills(&root),
                        None => Vec::new(),
                    };
                let (found, walk_errors) =
                    zeroth::llm::skill::load_skills(&cwd, config_home.as_deref());
                errors.extend(walk_errors);
                (found, errors)
            }
        };

        let skill_registry = zeroth::skills::SkillRegistry::new(found_skills);
        // This project's saved on/off choices from `skills.json`, applied
        // BEFORE the backend exists: a session that begins with a skill off
        // must never be offered its tool (`docs/tools/skills.md`).
        skill_registry.set_disabled(match host {
            Some(host) => host.skills_disabled.clone(),
            None => config::load_skills_file(config::skills_json_path().as_deref())
                .disabled_for(&cwd.display().to_string()),
        });

        drop(_t);
        // Subagent definitions on disk (`docs/agents/subagents.md`): seed the
        // built-in `general-purpose`/`explore` into the user root on first
        // run, so the defaults are editable files instead of a `match` in the
        // binary, then walk the project and user roots. Doing it before the
        // backend keeps a launch and its `<system-reminder>` listing in
        // agreement from turn one. Parse failures are collected and reported
        // by the startup toast.
        let _t = super::timing::TimingGuard::new("startup.agents");
        let (found_agents, agent_errors) = match host {
            Some(host) => (host.agents.clone(), host.agent_errors.clone()),
            None => {
                let mut errors =
                    match zeroth::llm::subagent::user_agents_dir(config_home.as_deref()) {
                        Some(dir) => zeroth::llm::subagent::seed_default_agents(&dir),
                        None => Vec::new(),
                    };
                let (found, walk_errors) = zeroth::llm::subagent::load_agents(
                    &cwd,
                    config_home.as_deref(),
                    home.as_deref(),
                );
                errors.extend(walk_errors);
                (found, errors)
            }
        };
        let subagents = zeroth::subagents::SubagentRegistry::new(found_agents);
        drop(_t);

        // Inputs to the startup review (`docs/state/config-review.md`): the
        // user's lifecycle hooks (`~/.zeroth/hooks.json` or
        // `ZEROTH_HOOKS_FILE`), the project's `.zeroth` layer
        // (`docs/state/project-config.md`), and trust.json. Each is read once
        // here, BEFORE the hooks setup, which executes only what the user
        // trusts. A malformed hooks.json is intentionally noisy — the startup
        // toast, not a silent "no hooks" that would make someone rely on a
        // guard that is not running.
        let (user_hooks, hooks_error) = match host {
            Some(host) => (host.hooks.clone(), host.hooks_error.clone()),
            None => {
                let hooks_path = config::user_hooks_path();
                let (file, error) = config::load_hooks(hooks_path.as_deref());
                (hooks_path.map(|path| (path, file)), error)
            }
        };
        let _t = super::timing::TimingGuard::new("startup.trust");
        let (trust, trust_error) =
            super::trust::TrustState::load(user_hooks, super::trust::load_project_layer(&cwd));
        drop(_t);

        // The update check's report channel (docs/ops/update.md), the same shape.
        let (update_tx, update_rx) = tokio::sync::mpsc::unbounded_channel::<String>();

        // The `/settings` knobs (docs/state/settings.md), per working directory
        // (docs/state/per-directory-state.md): this directory's saved entry — else
        // the file's seed — with each `ZEROTH_*` override applied on top.
        // Resolved BEFORE the backend, which is built around three of them
        // (tools, retries, temperature).
        let _t = super::timing::TimingGuard::new("startup.settings");
        let settings_path = config::settings_json_path();
        let (settings, tips_next) = match host {
            Some(host) => (host.settings, host.tips_next),
            None => {
                let mut settings = config::load_settings_file(settings_path.as_deref())
                    .settings_for(&cwd.display().to_string());
                // Likewise the Update check row's: update.json's (docs/ops/update.md).
                settings.update_check =
                    config::load_update_file(config::update_json_path().as_deref()).enabled;
                // …and the Show tips row's, with the walk's position beside it
                // (docs/ui/tips.md): tips.json's, per user. The cursor seeds `App`
                // here, so the session's first tip is the one after the last
                // shown anywhere.
                let tips_file = config::load_tips_file(config::tips_json_path().as_deref());
                settings.tips = tips_file.enabled;
                // 若未通过环境变量 ZEROTH_LANG 显式指定语言，则应用用户在 settings.json 保存的语言选择。
                if std::env::var("ZEROTH_LANG")
                    .ok()
                    .is_none_or(|v| v.trim().is_empty())
                {
                    match settings.language {
                        zeroth::settings::LanguageSetting::Auto => {}
                        zeroth::settings::LanguageSetting::En => {
                            zeroth::i18n::set_lang(zeroth::i18n::Lang::En);
                        }
                        zeroth::settings::LanguageSetting::Zh => {
                            zeroth::i18n::set_lang(zeroth::i18n::Lang::Zh);
                        }
                    }
                }
                (config::apply_setting_overrides(settings), tips_file.next)
            }
        };
        app.seed_tips(tips_next);
        drop(_t);

        // The rollout path is created lazily on the first recorded item, so
        // the payloads' `transcript_path` rides a shared cell the recorder
        // publishes into (below) and the sink reads at dispatch time. The
        // rest of the live handles ride beside it: the gate (a Shift+Tab cycle
        // reaches the very next payload), the SessionStart source queue —
        // seeded with `startup`, drained at the first turn's top
        // so nothing blocks the first paint — and the synthetic-turn mark.
        let hook_handles = zeroth::llm::hooks::HookHandles {
            gate: permissions.gate().cloned(),
            ..zeroth::llm::hooks::HookHandles::default()
        };
        if let Ok(mut sources) = hook_handles.sources.lock() {
            sources.push("startup".to_string());
        }
        let hook_conversation = hook_handles.conversation.clone();
        // Constructed even over an empty file (docs/state/config-review.md): a
        // review answer mid-session swaps its file in place, and the live
        // handles must be THESE — a second set would split the transcript
        // path and the SessionStart queue. What it runs is the trusted share
        // of the user's and the project's hooks; an empty file's sink is
        // `None`.
        let _t = super::timing::TimingGuard::new("startup.hooks");
        let hook_setup = Some(HookSetup {
            file: std::sync::Arc::new(trust.runner_hooks()),
            session_id: session_id.clone(),
            cwd: cwd.clone(),
            // `$ZEROTH_PROJECT_DIR`: the root the project layer reads
            // `.zeroth/` from, so a project hook reaching its own
            // scripts finds them from any subdirectory (docs/tools/hooks.md).
            project_dir: zeroth::trust::hooks_project_dir(
                &cwd,
                zeroth::project_doc::find_project_root(&cwd).as_deref(),
                zeroth_model::paths::home_dir().as_deref(),
            ),
            // The same tty-detach helper every other shell child gets.
            detach_helper: std::env::current_exe().ok(),
            // The **Hooks** row — on until a directory turns it off, with
            // `ZEROTH_HOOKS` already merged over it for this run.
            enabled: settings.hooks,
            handles: hook_handles,
            // What a refused call's cell names the hook's `hooks.json` from
            // — the home the app's own path display reads (docs/tools/hooks.md).
            home: home.clone(),
        });

        // The mid-turn message queue (docs/input/queue.md): what the user types
        drop(_t);
        // while a turn is running. The loop pushes onto it and every backend
        // build re-attaches the same handle, so a `/model` switch keeps the
        // queue the running turn's successor will drain.
        let steer = zeroth::steer::SteerQueue::new();

        // The reply backend and everything that selects it (docs/providers/llm.md).
        let _t = super::timing::TimingGuard::new("startup.model");
        let mut models = ModelSession::resolve(
            &cwd,
            home.as_deref(),
            &registry,
            &agent_registry,
            &steer,
            permissions.gate(),
            // AskUserQuestion only where somebody can answer it
            // (docs/cli/headless.md).
            (!headless).then_some(&ask),
            &task_registry,
            web_search.as_ref(),
            &skill_registry,
            &subagents,
            &settings,
            hook_setup,
            round_budget.as_ref(),
            host,
            Some(&work_dir),
        );

        // The `@` file-search pipeline (docs/input/file-search.md): a background worker
        drop(_t);
        // walks the cwd and ranks it per query off the UI thread. The loop sends
        // queries on a std channel and receives results on a tokio channel it can
        // `select!` on. The worker only *sends* — it is not a stdin reader
        // (invariant 1).
        let (worker_tx, worker_rx) = tokio::sync::mpsc::unbounded_channel();
        let (file_req_tx, file_req_rx) = std::sync::mpsc::channel::<String>();
        let file_worker = spawn_file_search_worker(cwd.clone(), file_req_rx, worker_tx.clone());
        let (device_tx, device_rx) = tokio::sync::mpsc::unbounded_channel();
        let (model_tx, model_rx) = tokio::sync::mpsc::unbounded_channel::<ModelFetch>();
        // The capability probe's own channel, so a concurrently-open `/model`
        // picker can't confuse the results (docs/providers/reasoning.md).
        // Spawned once the startup directive is applied (`spawn_pending_probe`
        // below): a `--resume` may replace the queued probe with its own
        // model's (docs/state/session-model.md).
        let (probe_tx, probe_rx) = tokio::sync::mpsc::unbounded_channel::<ModelFetch>();
        let (pressure_tx, pressure_rx) = tokio::sync::mpsc::unbounded_channel();

        // The /resume session recorder (docs/state/resume.md): mirrors App::history to a
        // rollout file, lazily created on the first recorded item so empty
        // sessions never touch disk. The first conversation's file takes the
        // session's startup id — the one the temp tree is named by — and the
        // recorder publishes the conversation's id and rollout path into the
        // hooks' cell whenever they change, so a payload's `session_id` is the
        // handle `--resume` takes (docs/tools/hooks.md).
        // …and it carries the session's own model selection, which the file's
        // `model` line records for a resume (docs/state/session-model.md).
        let _t = super::timing::TimingGuard::new("startup.recorder");
        let recorder = SessionRecorder::new(
            &models.model_name(),
            models.session_selection().cloned(),
            &cwd,
            session_id.clone(),
        )
        .with_conversation(hook_conversation);
        drop(_t);
        // The filesystem checkpoint store (docs/state/checkpoint.md): an isolated git
        // object store — never the user's real .git — that snapshots the whole cwd
        // per turn so a /resume or Esc-Esc backtrack can reset the code, not just
        // the transcript. Whether this host *can* snapshot at all is a `git`
        // binary being present and the cwd being a project in the first place
        // (`cwd_scope` — never a filesystem root, the home dir or an ancestor of
        // it, zeroth's own state dir, a pseudo-filesystem, or a shared
        // scratch parent like `/tmp`): the session-start snapshot below runs before the
        // first frame paints, and `git add -A` is O(bytes), so an oversized cwd
        // blocks the raw-mode terminal for seconds while duplicating itself into
        // the store. `seed_checkpoints` then puts a cost *ceiling* on whatever
        // survives the scope check. Whether it *does* snapshot is the
        // `/settings` **Checkpoints** knob, which `ZEROTH_CHECKPOINTS` seeds
        // (docs/state/settings.md) — applied right after, and flippable mid-session.
        let store_root = config::checkpoints_root();
        let state_dir = config::config_home();
        let tmp_dir = config::tmp_dir();
        let refusal = checkpoint::cwd_scope(
            &cwd,
            &checkpoint::CheckpointEnv {
                home: home.as_deref(),
                state_dir: state_dir.as_deref(),
                tmp_dir: tmp_dir.as_deref(),
            },
        )
        .err();
        let checkpoints_capable = refusal.is_none() && checkpoint::git_available();
        let mut checkpoints =
            CheckpointStore::new(store_root.as_deref(), &cwd, checkpoints_capable);
        checkpoints.set_enabled(settings.checkpoints_active());
        // Whether the *user* asked for checkpoints, kept before `settings` moves
        // into `seed_app` — a refusal is only worth a toast when it took
        // something away.
        let checkpoints_wanted = settings.checkpoints;
        // The turn-end snapshot reports back through this channel; the loop
        // records the commit when it lands (`docs/state/checkpoint.md`).
        let (checkpoint_tx, checkpoint_rx) = tokio::sync::mpsc::unbounded_channel();
        let (restore_tx, restore_rx) = tokio::sync::mpsc::unbounded_channel();

        let cwd_display = ui::display_cwd(&cwd, home.as_deref());
        // The streamed reply carries path links as it commits: give both
        // renderers the session's path policy once (`docs/ui/rich-links.md`).
        let mut render = ui::StreamRender::new();
        render.set_paths(Some(app.path_display().clone()));
        let mut agent_render = ui::StreamRender::new();
        agent_render.set_paths(Some(app.path_display().clone()));
        if !headless {
            models.set_wakeup(wakeup_tx);
        }
        let _t = super::timing::TimingGuard::new("startup.session-build");
        let mut session = Self {
            screen: super::screen::Screen::new(term),
            view: super::view::ConversationView {
                render,
                agent_render,
                ..super::view::ConversationView::default()
            },
            burst: PasteBurst::new(),
            // Invariant 1: the `EventStream` is created HERE — after
            // `InlineViewport::init` (in `main`) queried the cursor position over
            // stdin, synchronously — so it is the sole stdin reader from now on.
            // A headless run creates none: building one opens the controlling
            // terminal, which a cron job or a CI step does not have.
            events: (!headless).then(EventStream::new),
            headless_verbose,
            round_budget,
            frame,
            draw_rx,
            update_tx,
            update_rx,
            update_attempted: None,
            update_notice_pending: None,
            herdr: None,
            startup_checkpoints: None,
            secrets,
            trust,
            hist_store,
            settings_path,
            tips_saved: Some(tips_next),
            clipboard_lease: None,
            overlay_resized: false,
            flowed_view: None,
            conversation: super::conversation::Conversation {
                app,
                models,
                clocks: StatusClocks::started_now(),
                toast_deadline: None,
                ask_timer: zeroth::ask::AskTimer::new(),
                bg_clocks: HashMap::new(),
                agent_clocks: HashMap::new(),
                agent_thinking_clocks: HashMap::new(),
                agent_command_clocks: HashMap::new(),
                agent_expiry: HashMap::new(),
                tx,
                reply_rx,
                file_req_tx,
                last_file_query: None,
                worker_tx,
                worker_rx,
                diff_generation: 0,
                paste_dir,
                device_tx,
                device_rx,
                device_cancel: None,
                device_expires: None,
                title_requested: false,
                title_backfill_cancel: None,
                model_tx,
                model_rx,
                probe_tx,
                probe_rx,
                bg_rx,
                agent_rx,
                wakeup_rx,
                loop_deadline: None,
                loop_prompt: None,
                watch_deadline: None,
                pressure_deadline: None,
                pressure_started_at: std::time::Instant::now(),
                pressure_monitor: zeroth::app::pressure::PressureMonitor::default(),
                pressure_tx,
                pressure_rx,
                _file_worker: file_worker,
                registry,
                agent_registry,
                steer,
                permissions,
                ask,
                task_registry,
                skill_registry,
                subagents,
                held_prompt: None,
                // Seeded with the startup walk's failures, so the first turn's
                // rescan doesn't re-toast what the banner already said.
                reported_skill_errors: skill_errors
                    .iter()
                    .map(|error| error.path.clone())
                    .collect(),
                reported_agent_errors: agent_errors
                    .iter()
                    .map(|error| error.path.clone())
                    .collect(),
                recorder,
                checkpoints,
                checkpoint_tx,
                checkpoint_rx,
                checkpoint_pending: None,
                checkpoint_epoch: 0,
                restore_tx,
                restore_rx,
                restore_pending: None,
                restore_token: 0,
                inflight: None,
                reaping: Vec::new(),
                work_dir,
                work_dir_display: cwd_display.clone(),
                cwd,
                cwd_display,
            },
        };
        session.seed_app(settings);
        drop(_t);
        session.startup_checkpoints = Some((refusal, checkpoints_wanted));
        // After the checkpoint toast, so a session with both problems ends up
        // showing the hooks one — the actionable typo beats the size refusal.
        session.report_hooks_error(hooks_error);
        session.report_skill_errors(&skill_errors);
        // `search.toml` (or the shipped file) could not be used — say which
        // key or which file, the way the provider file does
        // (`docs/tools/web-search.md` *Configuration*).
        if let Some(issue) = web_issue {
            session.toast(issue, ToastKind::Error);
        }
        session.report_agent_errors(&agent_errors);
        session.report_trust_state(trust_error);
        session.report_secrets_error(secrets_error);
        // Last of the config reports, so it is the one left showing: a
        // provider the user wrote that did not load is the likeliest to
        // leave the session on a model it was not meant to run
        // (docs/providers/user-providers.md). A later toast can still cover it, which
        // is why `/login` and `/model` say it again whenever they open.
        let provider_issues = session.conversation.models.take_provider_issues();
        session.report_provider_issues(&provider_issues);
        let picker = session.apply_startup(startup);
        // The capability probe for whatever model the session ended up on —
        // the directory's entry, or a resumed conversation's own.
        session.conversation.spawn_pending_probe();
        // A headless run stops here (docs/cli/headless.md): no startup review
        // (nobody to ask — what waits for trust stays off, and the headless
        // loop says so), no first frame, no update check,
        // no herdr pane. SessionStart fires as the session opens, as in the
        // TUI, and the headless loop submits the prompt.
        if headless {
            session.conversation.models.fire_session_start();
            return Ok(session);
        }
        // The startup review (docs/state/config-review.md), open on the very first
        // frame when a hook or a project server is new or changed: nothing
        // it asks about runs until it is answered, and the SessionStart
        // fire below stays queued until then.
        let reviewing = session.open_startup_review();
        session.paint_first_frame(picker)?;
        // SessionStart (docs/tools/hooks.md), in the background as the session
        // opens — timing: the user can type at once, and the
        // first turn (a [PROMPT]'s below included) waits for the hooks so
        // their context lands. `startup`, or `resume` for a
        // --continue/--resume boot; a bare --resume waits for its picker,
        // whose pick is the conversation that begins (dismissed, the fresh
        // one does — `Session::close_resume_picker`).
        if !picker {
            session.conversation.models.fire_session_start();
        }
        // The day's update check (docs/ops/update.md), after the first frame
        // so it can never delay it: a known newer release is announced under
        // the banner at once, the request itself on a detached thread.
        session.start_update_check();
        // The [PROMPT] shortcut (docs/cli/cli.md): the message given on the
        // command line becomes the first turn — after the loaded transcript
        // (if any) and the banner are queued, so its bubble lands under
        // them, exactly where a fast Enter would have put it. The grammar
        // already refused the one pairing with no sound meaning (a prompt
        // behind the interactive picker).
        // While the review asks what may run, the prompt waits for its
        // answers, so the first turn starts with them.
        if let Some(prompt) = prompt {
            if reviewing {
                session.conversation.held_prompt = Some(prompt);
            } else {
                session.submit_startup_prompt(prompt);
            }
        }
        // The herdr pane this runs in, if any (docs/architecture/herdr.md): its worker
        // starts after the first frame too, and the first report claims the
        // pane for this agent at once — idle, or working when a [PROMPT]
        // just started the first turn, with a resumed session's resume
        // command already on it.
        session.herdr = super::herdr::HerdrReporter::start();
        session.sync_herdr();

        Ok(session)
    }

    /// The injections the pure `App` needs from the boundary before the first
    /// frame: the footer's session context and permission mode, the context-window
    /// gauge, the system prompts the Ctrl+D view shows, and the project's
    /// AGENTS.md instructions.
    fn seed_app(&mut self, settings: zeroth::settings::SessionSettings) {
        // The `/settings` knobs (docs/state/settings.md), plus what this host can
        // actually run — so an unavailable row says so from the first frame.
        *self.conversation.app.settings_mut() = settings;
        self.sync_setting_availability();
        // What the `/secrets` page may know of the secrets loaded above —
        // names and context — before the reminder below names them
        // (docs/state/secrets.md).
        self.conversation.app.set_secret_metas(self.secrets.metas());
        // …and their redacting half, before anything the user types can be
        // sent — a [PROMPT] included: a stored value the user types reaches
        // the conversation as its placeholder. It shares the store, so a
        // save or delete on the page needs nothing more (docs/state/secrets.md
        // *What the user types*).
        self.conversation
            .app
            .set_secret_redactor(self.secrets.redactor());
        // Publish the image policy before the first line is built: the row
        // reservation is pure and reads it, so a picture drawn on the very
        // first frame (a `/resume`d conversation's image read) is already the
        // right size (`docs/ui/images.md`).
        self.sync_image_policy();
        zeroth::images::set_work_dir(Some(self.conversation.work_dir.path().to_path_buf()));
        // The footer's model name + cwd, formatted here at the boundary (the
        // set_clock pattern: the pure core never reads the environment) —
        // docs/ui/footer.md — together with the system prompts and the gauge.
        self.sync_backend_info();
        let (git_branch, git_dirty) = super::host::git_status(&self.conversation.work_dir.path());
        self.conversation.app.set_git_status(git_branch, git_dirty);
        // The thinking state `config.json` recorded for this exact selection, so
        // the Ctrl+T cycle starts where it left off (docs/providers/reasoning.md).
        let thinking = self.conversation.models.take_thinking_seed();
        self.conversation.app.set_thinking_selection(thinking);
        // The speed tiers + /fast choice it recorded for that same selection,
        // so the tier rides the first request too (docs/providers/fast-mode.md).
        let speed = self.conversation.models.speed_state();
        self.conversation.app.set_speed(speed);
        // The footer's right-edge permission segment (docs/state/permissions.md):
        // seeded from the gate (which just took the session's starting mode —
        // the run's seed, else this project's saved mode, else auto), or
        // hidden entirely when permissions are disabled — nothing asks, so a mode
        // would be a lie.
        let mode = self.conversation.permissions.mode();
        self.conversation.app.set_permission_mode(mode);
        // The project's AGENTS.md instructions (project doc,
        // docs/state/project-doc.md): discovered root→cwd and injected like the system
        // prompt — the context derivation prepends them, the Ctrl+D view and the
        // token estimate carry them from the first frame. Refreshed at every turn
        // start, so this seed mostly serves the pre-first-turn Ctrl+D.
        // The **Project docs** knob can withhold them entirely
        // (docs/state/settings.md).
        let instructions = self
            .conversation
            .app
            .settings()
            .project_docs
            .then(|| project_doc::load_user_instructions_on_demand(&self.conversation.cwd))
            .flatten();
        self.conversation.app.set_user_instructions(instructions);
        // Agent memory (docs/state/agent-memory.md): the project and user
        // files, read at startup so Ctrl+D and the token estimate carry them
        // from the first frame. Refreshed at every turn start like the
        // instructions — a `/remember` rides the very next turn.
        let memory = super::config::load_memory_on_demand(&self.conversation.cwd);
        self.conversation.app.set_memory(memory);
    }

    /// Snapshot the pristine tree (history length 0) so a backtrack to the very
    /// first message restores it. A store that won't initialize (odd perms, disk
    /// full) simply yields no checkpoints for the session rather than killing the
    /// TUI — like recording.
    ///
    /// This snapshot runs **before the first frame paints**, so it is also the
    /// last chance to decide it shouldn't run at all. `scoped_out` carries the
    /// categorical verdict (`checkpoint::cwd_scope`, already applied to the
    /// store); on top of it a **pre-flight probe** measures what the snapshot
    /// would actually cost — enumerating with `git ls-files` instead of hashing,
    /// ~800× cheaper — and retires the store when a tree is past the budget.
    /// Either way the reason is toasted once, so the feature never goes quiet
    /// without saying why. And a snapshot that *does* run announces itself
    /// first — the `Snapshotting …` row committed above the banner — because
    /// hashing is O(bytes) and a cold store's first snapshot can hold the
    /// first frame for seconds. See `docs/state/checkpoint.md`.
    /// Run the session-start checkpoint work `bootstrap` deferred, once the
    /// first frame is on screen: the snapshot can take seconds on a large tree
    /// and the composer must be typable first (`docs/ops/performance.md`).
    pub(crate) fn flush_startup_checkpoints(&mut self) -> io::Result<()> {
        let Some((refusal, wanted)) = self.startup_checkpoints.take() else {
            return Ok(());
        };
        let _t = super::timing::TimingGuard::new("startup.checkpoints");
        self.seed_checkpoints(refusal, wanted)
    }

    fn seed_checkpoints(
        &mut self,
        scoped_out: Option<CheckpointRefusal>,
        wanted: bool,
    ) -> io::Result<()> {
        if self.conversation.checkpoints.init().is_err() {
            return Ok(());
        }
        // Bind the probe's cost instead of feeding it straight into
        // `.refusal()`: the measurement that decides whether to snapshot also
        // says what the snapshot will hash. A scoped-out cwd still never
        // spawns git.
        let cost = if scoped_out.is_some() {
            checkpoint::SnapshotCost::default()
        } else {
            self.conversation
                .checkpoints
                .probe(&config::checkpoint_budget())
        };
        let refusal = scoped_out.or_else(|| {
            cost.refusal()
                .inspect(|_| self.conversation.checkpoints.disable())
        });
        if let Some(reason) = refusal {
            // The `/settings` **Checkpoints** row was seeded from the store's
            // capability a moment ago; a probe refusal changes that answer.
            self.sync_setting_availability();
            // Silent when the user had already turned checkpoints off — a
            // refusal is only news when it took something away.
            if wanted {
                self.toast(reason.to_string(), ToastKind::Info);
            }
            return Ok(());
        }
        // Say what the coming seconds are for *before* paying them. The
        // notice needs its own forced frame: `insert_before` only queues, and
        // the loop's first draw tick sits on the far side of the snapshot.
        // Committed ahead of `paint_first_frame`'s banner it lands above it
        // in scrollback — chrome like the banner, never in `history`, and (a
        // one-time startup fact) not re-emitted by a purge rebuild. A warm
        // store with nothing new probes as zero and stays quiet, so ordinary
        // relaunches cost no extra frame.
        if let Some(notice) = checkpoint::snapshot_notice(&cost) {
            let width = self.screen.screen().width;
            self.screen
                .insert_before(ui::startup_notice_lines(&notice, width));
            self.draw_conversation()?;
        }
        // The snapshot walks the whole tree; run it on its own thread so the
        // composer stays live. The store's serial lock makes the first turn's
        // snapshot wait for this one instead of racing it
        // (`docs/state/checkpoint.md`).
        let store = self.conversation.checkpoints.clone();
        let tx = self.conversation.checkpoint_tx.clone();
        let epoch = self.conversation.checkpoint_epoch;
        std::thread::spawn(move || {
            let began = std::time::Instant::now();
            let commit = store.snapshot("session start");
            super::timing::record("checkpoint.snapshot", began.elapsed());
            let _ = tx.send(super::turn::CheckpointDone {
                after: 0,
                epoch,
                session_start: true,
                commit,
            });
        });
        Ok(())
    }

    /// Say once, at startup, that the `hooks.json` could not be read — the
    /// checkpoint refusal's rule: a feature that switches itself off must
    /// never do it quietly, because "my hook stopped firing" and "I typo'd the
    /// config" otherwise read as two unrelated problems (`docs/tools/hooks.md`).
    fn report_hooks_error(&mut self, error: Option<String>) {
        if let Some(error) = error {
            self.toast(error, ToastKind::Error);
        }
    }

    /// Say that some `SKILL.md` could not be loaded — the hooks toast's rule
    /// (`docs/tools/skills.md`): a skill that silently never appears in the listing
    /// makes "the model ignores my skill" and "I typo'd the frontmatter" read
    /// as two unrelated problems. One row names the count and the first
    /// offender; the rest are the same shape.
    ///
    /// Shared with the per-turn rescan (`Session::rescan_skills`), which hands
    /// it only the files it has not already reported.
    pub(crate) fn report_skill_errors(&mut self, errors: &[zeroth::skills::SkillError]) {
        let Some(first) = errors.first() else {
            return;
        };
        let more = errors.len() - 1;
        let tail = if more > 0 {
            zeroth::i18n::tui::more_problems(more)
        } else {
            String::new()
        };
        self.toast(
            format!(
                "{}{tail}",
                zeroth::i18n::tui::skill_load_error(
                    &first.path.display().to_string(),
                    &first.message
                )
            ),
            ToastKind::Error,
        );
    }

    /// Raise the first agent-definition failure as a red toast — the
    /// `report_skill_errors` rule one feature over (`docs/agents/subagents.md`): an
    /// `agents/*.md` that silently never becomes a type makes "the model says
    /// my agent type is unknown" and "I typo'd the frontmatter" read as two
    /// unrelated problems.
    ///
    /// Shared with the per-turn rescan ([`Session::rescan_agents`]), which
    /// hands it only the failures it hasn't already raised.
    pub(crate) fn report_agent_errors(&mut self, errors: &[zeroth::subagents::AgentFileError]) {
        let Some(first) = errors.first() else {
            return;
        };
        let more = errors.len() - 1;
        let tail = if more > 0 {
            zeroth::i18n::tui::more_problems(more)
        } else {
            String::new()
        };
        self.toast(
            format!(
                "{}{tail}",
                zeroth::i18n::tui::agent_load_error(
                    &first.path.display().to_string(),
                    &first.message
                )
            ),
            ToastKind::Error,
        );
    }

    /// Apply the CLI's `--continue`/`--resume` directive (`docs/cli/cli.md`).
    ///
    /// A `Load` is the picker's `ResumeSession` arm run at startup — `main`
    /// already read + parsed the file (fail-fast), so this path cannot fail:
    /// restore the code state to the session's final checkpoint (backup snapshot
    /// first; an unknown commit or no recorded checkpoints leave the tree
    /// untouched — docs/state/checkpoint.md), install the transcript, and adopt the file
    /// so further turns append to it (the torn-tail repair and the file's own
    /// checkpoint chain included).
    ///
    /// Returns whether to boot into the `/resume` picker.
    fn apply_startup(&mut self, startup: Option<StartupSession>) -> bool {
        match startup {
            Some(StartupSession::Load(loaded)) => {
                let LoadedSession { path, parsed } = *loaded;
                let zeroth::session::ParsedSession {
                    meta,
                    items,
                    checkpoints: session_checkpoints,
                    model: recorded_model,
                    usage,
                    has_title,
                    torn,
                } = parsed;
                // A headless resume leaves the working tree as it is: in a
                // pipeline the tree is whatever the pipeline made it, and
                // reverting it to the conversation's last checkpoint would
                // undo that silently (docs/cli/headless.md *Resume*).
                // The code reset runs on a worker (docs/state/checkpoint.md);
                // `on_restore_done` reports it, ahead of the first paint.
                let _restoring = !self.screen.is_headless()
                    && self
                        .conversation
                        .restore_final_checkpoint(&session_checkpoints);
                let count = items.len();
                self.conversation.title_requested = has_title;
                self.conversation.app.load_session(items);
                // `paint_first_frame` commits the loaded transcript with no
                // rebuild to look for its pictures, so look now: a paste gets
                // its size back, and a picture whose file is gone — a `/tmp`
                // screenshot after a reboot — reserves no rows
                // (`docs/ui/images.md`).
                super::view::recheck_pictures(&self.conversation.app.conversation.history);
                // The checklist came back with the conversation — the shared
                // registry follows, exactly like the `/resume` picker's load
                // (docs/tools/task-tools.md).
                self.conversation.sync_task_registry();
                // The model side of the resume (docs/state/session-model.md): the
                // conversation comes back on the model its file records —
                // before the recorder adopts the file, which is told whether
                // that record is what the session now runs.
                let model = self.restore_session_model(recorded_model.as_ref());
                // Two writers on one rollout would interleave their records, so the file is
                // claimed before it is adopted; a live holder is reported, not written over
                // (docs/state/resume.md).
                let lease = match super::lease::SessionLease::claim(&path) {
                    Ok(lease) => lease,
                    Err(reason) => {
                        self.toast(reason, ToastKind::Error);
                        return false;
                    }
                };
                self.conversation.recorder.adopt(
                    path,
                    lease,
                    meta,
                    count,
                    torn,
                    session_checkpoints,
                    // Each request's usage line stays where it sat
                    // (docs/state/rollout-records.md).
                    usage,
                    self.conversation.app.history_generation(),
                    recorded_model,
                    model.honoured,
                );
                self.conversation.record_session_model(false);
                // A --continue/--resume boot is a *resume* boundary, not a
                // startup one: swap the seeded source so the SessionStart
                // hooks hear what actually happened (docs/tools/hooks.md).
                self.conversation.models.set_session_source("resume");
                // Last, so the actionable failure outranks the confirmation.
                if let Some(failure) = model.failure {
                    self.toast(failure, ToastKind::Error);
                }
                false
            }
            Some(StartupSession::Picker) => true,
            None => false,
        }
    }

    /// Commit the startup banner (and a `--continue`/`--resume` load's
    /// transcript) and schedule the first paint — then, for a bare `--resume`,
    /// open the session picker over it.
    fn paint_first_frame(&mut self, picker: bool) -> io::Result<()> {
        // The startup header banner (docs/ui/header.md): the gradient mascot +
        // version + cwd, committed to scrollback once here and re-emitted atop
        // every full repaint (resize, `/clear`) by the repaint. Pure chrome — it
        // never enters `history`, so it reaches neither the model nor the
        // `/resume` rollout. It flows in through the normal flicker-free pipeline
        // (the next draw writes it above the box in one synchronized frame).
        let _t = super::timing::TimingGuard::new("startup.header");
        let width = self.screen.screen().width;
        if !self.screen.is_full() {
            self.screen
                .insert_before(ui::header_lines(&self.conversation.app, width));
            self.screen.insert_before(vec![Line::default()]);
        }
        // A --continue/--resume load commits the loaded conversation under the
        // banner through the same pipeline (docs/cli/cli.md) — insert_before, never a
        // Purge: a fresh launch must not wipe the user's terminal scrollback (the
        // picker's mid-session purge exists to drop the *previous* conversation's
        // rows; at startup there are none). Capped like every full rebuild.
        if !self.screen.is_full() && !self.conversation.app.conversation.history.is_empty() {
            // A very long resume repaints only the tail into scrollback: the
            // whole 10,000-turn render is tens of MB of `Line`s that the
            // allocator keeps resident afterwards (`docs/ops/performance.md`).
            // The conversation in `history` is unchanged; Ctrl+O still shows
            // the whole transcript.
            const RESUME_REPAINT_MAX_ITEMS: usize = 500;
            let history = &self.conversation.app.conversation.history;
            let tail = history.len().saturating_sub(RESUME_REPAINT_MAX_ITEMS);
            let lines: Vec<Line<'static>> = ui::repaint_lines(
                &history[tail..],
                width,
                RESIZE_REFLOW_MAX_ROWS,
                self.conversation.app.path_display(),
                self.conversation.app.settings().verbose,
            );
            self.screen.insert_before(lines);
        }
        self.frame.schedule_frame(); // first paint
        drop(_t);
        // Bare --resume boots into the /resume picker (docs/cli/cli.md): the
        // `OpenResumePicker` arm run before the first event. The header lines
        // queued above stay pending under the overlay: a dismissal's return
        // flushes them (the banner appears once), while resuming a session
        // purge-rebuilds — the reflow drops the queue and re-emits the banner
        // itself (`ui::banner_tail`).
        if picker {
            self.open_resume_picker()?;
        }
        Ok(())
    }

    /// Tear the session down on the way out, returning the active session's id
    /// when the run recorded a conversation — the exit hint `main` prints after
    /// the terminal is restored (`docs/cli/cli.md`).
    pub(crate) fn shutdown(mut self) -> Option<String> {
        // The quit arms break before the loop-bottom sync — catch the last
        // change.
        self.conversation.recorder.sync(
            &self.conversation.app.conversation.history,
            self.conversation.app.history_generation(),
        );
        let inputs = self.conversation.app.take_unpersisted_inputs();
        self.hist_store.append(&inputs);
        // …and the tip walk's position, for a quit that drew a tip on its way
        // out (docs/ui/tips.md).
        self.sync_tip_cursor();
        // Stop any in-flight reply on the way out, but don't `join()` it: joining
        // would couple the terminal restore to the backend's worst case (the
        // interrupt-lag freeze, on the quit path). The process exits right after
        // `term.restore()`, reaping any detached thread — the backend's and its
        // transport thread alike.
        if let Some((cancel, handle)) = self.conversation.inflight.take() {
            cancel.cancel();
            // A `!` shell turn's child is a separate PROCESS: the runner thread
            // dies with this process before its 20ms cancel poll can run, so the
            // reparented `sh -c` child would outlive the TUI (Esc and /clear kill
            // it only because the app stays alive long enough for the poll). Give
            // the runner a bounded window to observe the cancel and kill/reap the
            // child. A backend network thread is still never joined — the wait
            // applies only to the local shell runner, and it is bounded so a
            // wedged kill can't stall the quit.
            if self
                .conversation
                .app
                .status()
                .is_some_and(|status| status.shell)
            {
                let deadline = std::time::Instant::now() + SHELL_QUIT_KILL_WINDOW;
                while !handle.is_finished() && std::time::Instant::now() < deadline {
                    std::thread::sleep(SHELL_POLL_INTERVAL / 2);
                }
            }
        }
        // Cancel a dangling /model fetch (its detached worker exits on the
        // cancel).
        self.conversation.models.cancel_model_fetch();
        // Kill every background shell on the way out — the sweep is synchronous
        // (direct process-group kills), so quitting can't orphan a `ping`
        // (docs/tools/background.md) — and cancel every subagent (their threads observe
        // the token and die with the process either way; the cancel stops their
        // in-flight requests promptly — docs/agents/agent-tool.md).
        self.conversation.registry.kill_all();
        self.conversation.agent_registry.kill_all();
        // SessionEnd (docs/tools/hooks.md): after the turn and the agents were
        // cancelled above, so none of their hooks can land after the
        // session's end — and under the sink's own 2 s budget, so a quit
        // never hangs on a hook. reason for an interactive
        // quit is `prompt_input_exit`; a headless run's end is `other`.
        self.conversation
            .models
            .end_conversation(if self.screen.is_headless() {
                "other"
            } else {
                "prompt_input_exit"
            });
        // Hand the herdr pane back (docs/architecture/herdr.md) — last, once nothing of
        // the session is left running: the release replaces any report not
        // yet written, and the wait for it is bounded, so a wedged socket
        // costs the quit a fraction of a second at most.
        if let Some(herdr) = self.herdr.as_mut() {
            herdr.release();
        }
        // The exit hint's handle (docs/cli/cli.md): the active rollout's id, only when
        // this session holds a conversation — an empty session has no file and no
        // id (deferred create), and a `/clear`ed-then-idle one no history, so
        // neither prints a hint. Read after the final sync above, which is what
        // materializes the file for a quit that raced the loop-bottom sync.
        (!self.conversation.app.conversation.history.is_empty())
            .then(|| self.conversation.recorder.session_id().map(str::to_string))
            .flatten()
    }

    /// The loop-bottom bookkeeping, run after every event: the context gauge's
    /// re-read, the auto-compact check, the abandoned-permission release, the
    /// three on-disk mirrors (the rollout, the input history, the tip walk's
    /// position), the herdr pane's state, the transcript pre-render, and the
    /// detached-thread sweep.
    pub(crate) fn after_iteration(&mut self) {
        // System-pressure sampling is a turn-time concern: arm one timer when a
        // turn is in flight, and clear it at the turn's end. Idle must not wake
        // for a sample (`docs/ops/performance.md`, *idle wakeups*).
        if self.conversation.app.turn_active() {
            if self.conversation.pressure_deadline.is_none() {
                let interval = if cfg!(target_os = "linux") {
                    std::time::Duration::from_secs(10)
                } else {
                    std::time::Duration::from_secs(30)
                };
                self.conversation.pressure_deadline = Some(tokio::time::Instant::now() + interval);
            }
        } else {
            self.conversation.pressure_deadline = None;
        }
        for warning in self.conversation.models.credential_warnings() {
            self.toast(warning, zeroth::app::ToastKind::Error);
        }
        // The context gauge (docs/architecture/token-estimate.md): whatever this iteration
        // added to the history — a message sent, a tool's output — shows on
        // the footer now, at its calibrated estimate on top of the last usage
        // report, rather than when the next request is counted. Two integer
        // compares when the history did not move (every streamed chunk), and
        // an estimate of only what joined when it did. Before the auto-compact
        // check, which reads it. The tool set first: every request carries its
        // schemas, and a set that changed (the Tools knob or a skills rescan)
        // re-reads the gauge — a pointer compare when it did not.
        self.conversation
            .app
            .set_tool_definitions(self.conversation.models.backend().tool_definitions());
        self.conversation.app.sync_context_used();
        // Auto-compact (docs/architecture/compact.md): past 90%-of-window threshold,
        // start the summarization turn on our own at this idle boundary — the loop
        // bottom sees every turn end and gauge change. `should_auto_compact`
        // pre-checks are cheap (the context derivation runs only once every gate
        // has passed), it can't fire mid-turn, and one attempt per user turn means
        // an Esc'd or failed compaction never loops. The StallAi test backend opts
        // out (it ignores the script).
        if self.conversation.inflight.is_none()
            && !self.conversation.checkpoint_pending()
            && !self.conversation.models.is_stalled_test_backend()
            && self.conversation.app.should_auto_compact()
        {
            self.start_compact_turn(/*auto=*/ true);
            self.frame.schedule_frame();
        }
        // A newer release the check found mid-turn is announced here, at the
        // first idle loop bottom, never inside a streaming reply (docs/ops/update.md).
        self.flush_pending_update_notice();
        // Release any permission request dropped without an answer (Esc,
        // `/clear`): the tool thread parked on it would otherwise wait for a
        // decision that is never coming — a cancelled turn's reaps itself, but a
        // background agent's has nothing to cancel it (docs/state/permissions.md).
        self.conversation
            .permissions
            .release_abandoned(&mut self.conversation.app);
        // …and mark the prompt now open as on screen, which is when its
        // `Notification` hook fires — never for one settled while it queued
        // behind another (docs/tools/hooks.md).
        self.conversation
            .permissions
            .mark_shown(&self.conversation.app);
        // …and any ask request dropped the same way, resolved as a decline so
        // the blocked thread wakes with the stop-and-wait result rather than
        // parking forever (docs/tools/ask.md).
        for id in self.conversation.app.take_abandoned_asks() {
            self.conversation
                .ask
                .resolve(&id, zeroth::ask::AskDecision::Declined);
        }
        // Mirror the finished history to the session file (docs/state/resume.md):
        // append what this iteration added, rewrite on a backtrack truncation,
        // nothing when unchanged — so streaming chunks (which never touch history)
        // cost no I/O.
        self.conversation.recorder.sync(
            &self.conversation.app.conversation.history,
            self.conversation.app.history_generation(),
        );
        // Tell the herdr pane what the session is doing now (docs/architecture/herdr.md) —
        // after the recorder sync, so a conversation's first message reports
        // the session id its file was just created under. A compare when
        // nothing changed; the socket write is the worker's.
        self.sync_herdr();
        // Flush any inputs recorded this iteration to the persistent history file
        // (docs/input/history-persistence.md) — the drain is empty on iterations that
        // recorded nothing, so streaming ticks cost no I/O.
        let inputs = self.conversation.app.take_unpersisted_inputs();
        self.hist_store.append(&inputs);
        // The spinner tip walk's position (docs/ui/tips.md) — likewise nothing
        // on the iterations that drew no tip.
        self.sync_tip_cursor();
        // An open `/context` page re-counts whatever this iteration changed
        // under it — a tool round landing, a server connecting
        // (docs/architecture/context-usage.md). Nothing at all while the page is closed.
        self.conversation.sync_context_usage();
        // Pre-render whatever this iteration committed into the Ctrl+O transcript
        // cache (docs/ui/tool-view-performance.md) — a few integer compares when
        // nothing did, one grammar-highlight per new item when something did, the
        // whole loaded history on the iteration a `/resume` swapped it in. Paying
        // it here, at the boundary, is what makes the Ctrl+O keypress itself
        // O(live tail): the overlay never opens cold.
        let width = self.screen.screen().width;
        self.view.transcript.warm(&self.conversation.app, width);
        // Reap detached backend threads (interrupt / `/clear` abandonments) that
        // have finished. `is_finished()` never blocks, so this can't stall the
        // loop; a thread still parked in its final network read is left until it
        // exits on its own. See `Session::abandon_inflight` / docs/input/interrupt.md.
        self.conversation
            .reaping
            .retain(|handle| !handle.is_finished());
    }

    /// Write the spinner tip walk's position back to the per-user
    /// `tips.json` when a turn's tip has moved it (`docs/ui/tips.md`), so the
    /// next session — in any directory — opens on the tip after the last one
    /// shown. An integer compare and no I/O whenever it hasn't; the write is
    /// a read-modify-write, so a switch another session flipped survives.
    fn sync_tip_cursor(&mut self) {
        let cursor = self.conversation.app.tip_cursor();
        if cursor == self.tips_saved {
            return;
        }
        if let Some(next) = cursor {
            config::update_tips_file(config::tips_json_path().as_deref(), |file| {
                file.next = next;
            });
        }
        self.tips_saved = cursor;
    }
}
