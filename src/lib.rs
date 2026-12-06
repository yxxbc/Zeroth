//! Library side of the inline conversation TUI.
//!
//! `main.rs` is only a thin entry shell; the substance lives here as functions
//! that can be unit-tested in isolation. The design notes are under
//! `docs/design.md`.
//!
//! Module map:
//!
//! - [`agents`] — state and registry for the `Agent` tool: the roster the model
//!   sees, plus launching, stopping and messaging subagents (state is pure, the
//!   registry is the boundary; `docs/agents/agent-tool.md`).
//! - [`app`] — the conversation store and the pure update rules for keys and
//!   stream events, one module per concern (`docs/architecture/module-layout.md`).
//! - [`ask`] — the `AskUserQuestion` tool: question shapes, the user's answer,
//!   the result text, and the gate the tool thread waits on while the modal is
//!   up (`docs/tools/ask.md`).
//! - [`background`] — registry for `run_in_background` shell jobs, Ctrl+B and
//!   the ↓ manager (a boundary; `docs/tools/background.md`).
//! - [`checkpoint`] — snapshots of the working tree per turn in an isolated git
//!   store, so `/resume` and Esc-Esc can restore code along with the transcript
//!   (pure mapping over a boundary store; `docs/state/checkpoint.md`).
//! - [`cli`] — parsing for `--continue`/`--resume`, the usage text and the
//!   exit-hint shape (all pure; printing and resolution are in `main.rs` —
//!   `docs/cli/cli.md`).
//! - [`clipboard`] — Ctrl+V image input and the `/copy` write (arboard + OSC
//!   52). The base64 framing is the tested core; the rest is I/O.
//! - [`context`] — builds the raw message list a real backend receives (also
//!   what Ctrl+D's context-debug view shows) from history; see
//!   `docs/architecture/context.md`.
//! - [`context_usage`] — pure core of the `/context` page: the window split
//!   into request categories (system prompt, tools, reminder sections,
//!   messages), each with its parts, plus the provider's usage frames summed
//!   (`docs/architecture/context-usage.md`).
//! - [`file_search`] — primitives for the `@` picker: token detection, fuzzy
//!   matching and ranking.
//! - [`frame`] — redraw scheduling: coalescing requests under a 120 fps cap.
//! - [`frontmatter`] — the `---` YAML header shared by a `SKILL.md` and an
//!   agent definition: block splitting, scalars, listing trim (pure;
//!   `docs/tools/skills.md` and `docs/agents/subagents.md`).
//! - [`images`] — inline terminal pictures: cell footprint, the per-cell
//!   carrier reserving rows, and the boundary store that encodes for whatever
//!   the terminal draws (`docs/ui/images.md`).
//! - [`highlight`] — syntax highlighting for fenced code: syntect + two_face
//!   (~250 TextMate grammars with the Catppuccin Mocha theme), applied line by
//!   line so a prefix never changes.
//! - [`links`] — clickable hyperlinks: bare-URL detection, the URL interner,
//!   the per-cell carrier, and OSC 8 framing so a wrapped URL opens intact
//!   (`docs/ui/links.md`).
//! - [`open`] — handing a link to the desktop: classifying a pure target
//!   (`file://` → a decoded **path**, the scheme-handler trap in
//!   `docs/ui/links.md`) and an opener chain that reports failure rather than
//!   hiding it.
//! - [`llm`] — the real OpenAI-compatible backend: provider configuration,
//!   the streaming client, `/v1/models`, and the `ReplySource` bridge (I/O
//!   boundary; pure cores have unit tests).
//! - [`headless`] — pure core of `zeroth -p`: output formats, the prompt
//!   assembled from pipe and argument, the run answer, JSON events and result
//!   object, and the exit status (the process belongs to `tui::headless`; see
//!   `docs/cli/headless.md`).
//! - [`herdr`] — herdr support: what this session reports to the multiplexer
//!   pane it runs in, derived from the app rather than tracked (failed-turn
//!   hold, socket requests, their order, the resume command — all pure), plus
//!   the worker writing over herdr's socket (`docs/architecture/herdr.md`).
//! - [`hooks`] — lifecycle hooks: the `hooks.json` format, event-to-handler
//!   selection, the JSON written to a handler's stdin and the verdict parsed
//!   from its stdout (pure; spawning lives in [`llm::hooks`] —
//!   `docs/tools/hooks.md`).
//! - [`markdown`] — pure block parser for assistant replies: prose vs fenced
//!   code, plus ATX heading detection (`docs/ui/markdown.md`).
//! - [`paste`] — paste-burst detection and helpers for large-paste and image
//!   placeholders.
//! - [`permission`] — tool permission requests: the pure prompt vocabulary
//!   (titles, options, command scopes, session rules) and the gate the backend
//!   thread waits on while the user decides (`docs/state/permissions.md`).
//! - [`project_doc`] — AGENTS.md discovery: the project doc gathered from root
//!   down to cwd under a 32 KiB cap and rendered one `Contents of {path}`
//!   block per file as the `<system-reminder>` instructions
//!   (`docs/state/project-doc.md`).
//! - [`pty`] — the model's interactive shells: `input` key notation, transcript
//!   and screen views of pseudo-terminal output, and when a waiting call
//!   returns (pure; the processes live in [`background`] —
//!   `docs/tools/interactive-shell.md`).
//! - [`read_only`] — the `bash` commands that only read: what one reads (a
//!   search, a file read, a listing — the collapsed tool cell's clauses) and
//!   whether it provably only reads, letting auto mode skip its classifier
//!   (pure; `docs/ui/tool-groups.md`).
//! - [`reminder`] — the `<system-reminder>` that leads the derived context:
//!   the wrapper and preamble over sections rendered by the project doc, the
//!   skills and the subagent types (pure; `docs/architecture/context.md`).
//! - [`scratchpad`] — internal background-output and image-cache paths, plus
//!   display-only recognition of historical scratchpad records (pure;
//!   `docs/tools/scratchpad.md`).
//! - [`session`] — the `/resume` rollout-file format: serialize and parse the
//!   JSONL session record, the picker preview, and a humanized age.
//! - [`settings`] — pure model behind the `/settings` menu: the knob
//!   inventory, each value's cycle, and the `settings.json` format used to
//!   persist them (`docs/state/settings.md`).
//! - [`skills`] — the `Skill` tool's pure model: parsing `SKILL.md`
//!   frontmatter, the budgeted listing the model picks from, the rendered body
//!   a call returns, and the registry the boundary fills
//!   (`docs/tools/skills.md`).
//! - [`stream`] — the backend seam: the `StreamEvent` reply protocol, the
//!   `ReplySource` trait the event loop depends on, and the offline `DummyAi`
//!   whose scripted turns drive the smoke suite
//!   (`docs/architecture/dummy-backend.md`).
//! - [`tasks`] — pure model of the task tools: the `taskcreate` / `taskget` /
//!   `tasklist` / `taskupdate` store, every result string, and the registry
//!   shared by the executor and the loop (`docs/tools/task-tools.md`).
//! - [`subagents`] — `agents/*.md` definitions behind the `agent` tool's
//!   `subagent_type`: frontmatter parse, tool allowlist, model/system-prompt
//!   overrides, the budgeted listing and the registry the boundary fills
//!   (pure; `docs/agents/subagents.md`).
//! - [`subprocess`] — the shared detached `sh -c` spawn (setsid binary →
//!   helper re-exec → attached): every shell runner's child is cut from the
//!   controlling terminal so a `/dev/tty` password prompt (`sudo`) fails fast
//!   instead of taking over the TUI.
//! - [`term`] — the custom inline viewport: a live region whose height changes
//!   (I/O).
//! - [`textarea`] — an editable composer that is grapheme-aware.
//! - [`tips`] — spinner tips: the catalog, when a turn's tip shows and
//!   advances, and the per-user `tips.json` holding the **Show tips** switch
//!   and walk position (pure; `docs/ui/tips.md`).
//! - [`tokens`] — token estimates without a tokenizer, corrected by the
//!   provider's usage reports: the vocabulary-free `estimate` behind
//!   `app::count_tokens`, and the `ContextMeter` the gauge reads (pure;
//!   `docs/architecture/token-estimate.md`).
//! - [`trust`] — what the user trusted to run: hooks from their own and their
//!   projects' `hooks.json` — the `trust.json` format, a hook's identity,
//!   new-or-changed classification, and the record cores the startup review
//!   writes through (pure; `docs/state/config-review.md`).
//! - [`ui`] — pure rendering helpers (word wrap, message lines, live region),
//!   one module per area with styling constants in `ui::theme`
//!   (`docs/architecture/module-layout.md`).
//! - [`update`] — the daily update check: `update.json` format, version
//!   ordering, the tag read from GitHub's redirect, and the card's text
//!   (pure; `docs/ops/update.md`).

pub use zeroth_model::types::{APP_NAME, user_agent};

pub use zeroth_app::app;
pub use zeroth_kernel::agent_memory;
pub use zeroth_kernel::agents;
pub use zeroth_kernel::ask;
pub use zeroth_kernel::background;
pub use zeroth_kernel::checkpoint;
pub mod cli;
pub use zeroth_context as context;
pub use zeroth_kernel::context_usage;
pub use zeroth_media::clipboard;

pub mod headless;
pub use zeroth_host::herdr;

pub use zeroth_media::images;
pub use zeroth_model::hooks;

pub mod llm;

pub mod open;

pub use zeroth_app::settings;
pub use zeroth_kernel::permission;
pub use zeroth_kernel::pty;
pub use zeroth_kernel::session;
pub use zeroth_kernel::skills;
pub use zeroth_model::secrets;
pub mod stream;
pub use zeroth_kernel::subagents;
pub use zeroth_kernel::subprocess;
pub mod term;

pub use zeroth_app::tips;
pub use zeroth_host::update;
pub use zeroth_model::trust;
pub use zeroth_ui::ui;
pub use zeroth_web::web;

// From `zeroth-text`: the pure text, wrapping, markdown and link primitives
// that were split into their own crate (`docs/architecture/workspace-crates.md`).
pub use zeroth_text::{file_search, fileicon, frame, highlight, links, markdown, paste, textarea};

// From `zeroth-fs`: see `docs/architecture/workspace-crates.md`.
pub use zeroth_fs::{frontmatter, fsutil, git_diff, project_doc, read_only, scratchpad, workdir};

// From `zeroth-state`: see `docs/architecture/workspace-crates.md`.
pub use zeroth_state::{brand, history, i18n, reminder, steer, tasks, tokens};
