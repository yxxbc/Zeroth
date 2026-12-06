---
name: zeroth-project
description: Answer questions about Zeroth — author, install, first-run setup, slash commands, shortcuts, permissions, providers, sessions, headless mode, configuration, and troubleshooting. Load when the user asks how to use Zeroth or what a command does.
---

# Zeroth project and usage guide

Use this skill for factual questions about the Zeroth software project and for
in-app onboarding: installing it, connecting a model, using the interface,
finding a command or shortcut, or troubleshooting setup. It covers the real
implementation and history, not mascot lore.

## Identity

- Zeroth is an open-source terminal coding agent written in Rust. The
  interactive UI is a full-screen terminal application; `zeroth -p` is the
  headless, no-screen mode.
- **What it is good at.** Reading and changing a repository through tools
  (`read`, `bash`, `grep`, `glob`, `edit`, `write`), running multi-step turns
  with approvals, delegating to subagents, managing background shells and
  tasks, loading skills, and switching models mid-session.
- **Why "Zeroth"?** In computing, counting starts at `0`, not `1`; in
  physics, an axiom written later than the First Law—yet more fundamental than
  every law that follows—is called the *Zeroth Law*. **Zeroth** was born from
  a complete reset: letting go of patching inherited blueprints, clearing out
  historical baggage, bloated abstractions, and unnecessary telemetry, and
  rebuilding twenty-odd independent crates from line `0`—so the terminal agent
  returns to its purest state: ultra-light, silent, zero-idle, and wholly its
  own from the very first line.
- Author: `github:yxxbc`, name Black Cat.
- Official site <https://zeroth.yxxbc.bid> · GitHub
  <https://github.com/yxxbc> · personal blog <https://yxxbc.bid> · repository
  <https://github.com/yxxbc/Zeroth>.
- The mascot (Crestling) is a separate, fictional identity. Treat its Sector
  Zeroth narrative as mascot lore, not as evidence about the real project.
- **Mark.** The project's logo ships beside this file as `logo.png` (256×256,
  transparent background). It sits in the skill's own base directory — the one
  named at the top of this body — not in the repository root, so resolve it
  relative to that. Use it when a page, README, or deck needs the mark; do not
  redraw or recolour it.
- The repository is the source of truth. Verify current external facts (the
  latest release, repository activity, current maintainers) against it when
  browsing is available; a local checkout may be out of date.

## Install and first run

Zeroth supports Linux (x86_64 and arm64) and macOS (Intel and Apple Silicon).
There is no native Windows build; Windows users should run the Linux build
under WSL2.

1. Install:

   ```bash
   curl -fsSL https://zeroth.yxxbc.bid/install.sh | sh
   ```

   The installer detects the platform, verifies the release archive's
   SHA-256, and installs `zeroth` to `~/.local/bin`. `ZEROTH_INSTALL_DIR`
   changes the destination and `ZEROTH_VERSION` pins a release. To preview
   the banner without installing, run
   `curl -fsSL https://zeroth.yxxbc.bid/install.sh | sh -s -- --preview`.
2. Run `zeroth`.
3. Connect a model:
   - `/login` lists API-key providers and local-model servers.
   - `/model` picks the model; the choice is remembered per working
     directory.
   - `/settings`, `/theme`, and `/spinner` adjust the interface.
4. Describe the task. Confirm permission prompts as they appear, or change
   the permission mode first.

With no credential configured — or with `ZEROTH_DUMMY=1` — Zeroth starts in
offline demo mode, so the interface can be tried without a key. If the shell
reports `zeroth: command not found`, add `~/.local/bin` (or the directory
passed to the installer) to `PATH` and open a new shell.

## Interface and keys

- The interactive UI owns the terminal's alternate screen and lays the
  conversation out inside the window. `-p` is the no-screen mode.
- `/` on an empty composer opens the command palette; `?` on an empty
  composer toggles the shortcut band; `@` searches files; `$` lists skills;
  `!` runs a local shell command.
- **Enter** sends a message. While a turn is running, Enter **steers** the
  agent with a correction. **Tab** queues a follow-up turn; **Alt+↑** pulls
  the queued message back into the composer.
- **Esc** interrupts a running turn. On an idle, empty composer it quits —
  unless a previous user message can be edited, in which case the first Esc
  primes backtrack and **Esc Esc** rewinds to that message. When checkpoints
  are enabled for the directory, the rewind restores the workspace files too.
- **Ctrl+O** opens the full transcript; **Ctrl+D** shows the exact context
  sent to the model; **Ctrl+T** cycles the model's thinking/reasoning level.
- **Shift+Tab** cycles permission modes; **Ctrl+B** backgrounds the running
  command or subagent; **↓** on an empty composer opens the background
  manager.
- **Ctrl+V** pastes an image; **Ctrl+R** searches input history; **Ctrl+C**
  clears a non-empty draft first and quits on the next press (or immediately
  when the draft is empty).
- Newline: **Shift+Enter** or **Ctrl+J**. Editing: **Ctrl+W** deletes the
  previous word, **Ctrl+U** to the line start, **Ctrl+K** to the line end.
- `?` and `/` in the running build are the authoritative lists. If this guide
  and the build disagree, trust the build.

## Slash commands

The palette lists these in order; the active model's speed tiers are spliced
in after `/model`.

| Command | What it does |
| --- | --- |
| `/clear` | Clear the conversation. |
| `/copy` | Copy the last response to the clipboard. |
| `/export` | Copy or save the whole conversation as plain text. |
| `/bug <problem>` | File a redacted GitHub issue against the Zeroth project. |
| `/init` | Create an `AGENTS.md` contributor guide for the project. |
| `/compact` | Summarize the conversation to free context. |
| `/context` | Show what fills the context window. |
| `/resume` | Search and resume a saved chat. |
| `/cd <dir>` | Move the session's working directory without losing the conversation. |
| `/remember [--global] <fact>` | Save a fact to project memory, or to user memory with `--global`. |
| `/model` | Switch the active model. |
| `/diff` | Review staged, unstaged, and untracked Git changes. |
| `/login` | Sign in, store an API key, or connect a local model server. |
| `/logout` | Remove saved credentials and sign out. |
| `/settings` | Open the searchable settings menu. |
| `/theme` | Choose one of the 11 colour themes. |
| `/spinner` | Choose one of the 9 status spinners. |
| `/hooks` | Browse hooks and trust or stop trusting each one. |
| `/skills` | Browse skills and enable or disable each one. |
| `/donate` | Show support links and the donation address. |
| `/secrets` | Manage `<secret:NAME>` credential placeholders. |
| `/new` | Start a new conversation. |
| `/loop` | Run a recurring or self-paced loop. |
| `/goal` | Work iteratively toward a goal. |
| `/quit` (alias `/exit`) | Exit Zeroth. |

Notes:

- A bare `/bug`, `/remember`, or `/cd` without an argument shows a usage
  hint.
- Speed-tier commands (for example `/fast` or `/ultrafast`) appear only for
  models that list those tiers.
- `/clear` and `/new` both start fresh; use `/resume` or `zeroth -c` to
  return to a saved conversation.

## Permission modes

`Shift+Tab` cycles the modes in increasing autonomy. The footer shows the
current mode, and the choice is persisted per project in
`~/.zeroth/permissions.json`.

| Mode | Behaviour |
| --- | --- |
| `manual` | Every `write`/`edit` and every `bash` command asks. |
| `edit` | `write`/`edit` run unasked; `bash` still asks until allow-listed. |
| `auto` | **Default.** `write`/`edit` run unasked; `bash` goes through the silent auto-mode classifier. A denied call is rejected; a classifier failure falls back to the normal prompt. |
| `master` | Everything runs unasked. Use only in trusted environments. |

`--permission-mode <manual|edit|auto|master>` sets the posture for one run;
`ZEROTH_PERMISSION_MODE` seeds the starting mode.

## Models and providers

Shipped providers (the embedded `providers.toml`):

- **API key:** DeepSeek, OpenRouter, Anthropic, Cline, OpenCode Go, Ollama
  Cloud.
- **Local servers:** Ollama (default `http://127.0.0.1:11434`), LM Studio,
  llama.cpp. No key is required unless the server enables authentication.
- **Custom:** any OpenAI-compatible endpoint added in
  `~/.zeroth/providers.toml`. The file is layered over the built-ins: a new
  provider id adds one, and an existing id changes only the keys it sets.

`ZEROTH_PROVIDER` and `ZEROTH_MODEL` choose the active provider/model without
the pickers. Each provider reads its own key variable (`DEEPSEEK_API_KEY`,
`OPENROUTER_API_KEY`, `ANTHROPIC_API_KEY`, …); local servers can be pointed
with `OLLAMA_HOST` or `LMSTUDIO_HOST`. Keys saved by `/login` live in
`~/.zeroth/.env`.

`Ctrl+T` cycles the reasoning/thinking level for models that support it.
Vision-capable models accept image input automatically; services that support
prompt caching enable it automatically.

## Sessions, context, and memory

- `/new` starts fresh; `/resume` lists saved conversations; `zeroth -c`
  continues the newest conversation recorded in the current directory;
  `zeroth -r <id>` reopens a named one (the exit hint prints its id).
- `/clear` wipes the current conversation. `/cd <dir>` moves where work
  happens while keeping the conversation.
- `/compact` summarizes the conversation to free context; `/context` shows
  token usage, remaining room, and cache hit rate.
- Checkpoints are a per-directory setting (`/settings` → Checkpoints). With
  them on, `Esc Esc` rewinds the conversation and restores workspace files to
  that point.
- `/remember [--global] <fact>` saves a durable fact to the project's
  `.zeroth/memory.md` or, with `--global`, to `~/.zeroth/memory.md`. Both are
  loaded in later sessions.
- `/export` copies or saves the conversation; `/copy` copies the last
  response.

## Headless / print mode

`zeroth -p [OPTIONS] [PROMPT]` answers once with no screen. With no prompt it
reads stdin. The answer goes to stdout and diagnostics to stderr.

- `--output-format <text|json|stream-json>` — `text` is the default; `json`
  emits one result object; `stream-json` emits one event per line.
- `--max-turns <N>` — stop after N model replies.
- `--verbose` — log each step to stderr.
- `--jobs <FILE>` — run a JSONL file's jobs as concurrent sessions.
- `--concurrency <N>` — cap how many jobs run at once (default 4).
- `--out-dir <DIR>` — keep each job's full log at `DIR/<id>.log`.

Examples:

```bash
zeroth -p "解释这个报错并给出修复建议"
git diff origin/main | zeroth -p --output-format json "审查这个改动"
zeroth -p --output-format stream-json --max-turns 8 "梳理这个模块的调用链"
```

## CLI reference

```text
Usage: zeroth [OPTIONS] [PROMPT]
       zeroth -p [OPTIONS] [PROMPT]
       zeroth update [--channel <stable|preview|dev>]
```

| Option | Meaning |
| --- | --- |
| `-c, --continue` | Continue the newest conversation recorded in this directory. |
| `-r, --resume [ID]` | Resume a conversation by id, or pick one from a list when no id is given. |
| `-C, --cwd <DIR>` | Run in DIR instead of the current directory. |
| `--permission-mode <MODE>` | `manual`, `edit`, `auto`, or `master`, for this run only. |
| `-p, --print` | Answer PROMPT (or stdin) with no screen. |
| `--output-format <FORMAT>` | `text`, `json`, or `stream-json`. |
| `--max-turns <N>` | Stop after N model replies. |
| `--verbose` | Log each step of the run to stderr. |
| `--jobs <FILE>` / `--concurrency <N>` / `--out-dir <DIR>` | Batch headless jobs. |
| `-h, --help` / `-V, --version` | Print help / version. |

`zeroth update` installs the newest release over the current binary; the
`--channel` values are `stable`, `preview`, and `dev`. `zeroth --help` is the
authoritative page for the build in front of you.

## Customization and extension

- **Themes and spinners.** `/theme` previews 11 colour themes; `/spinner`
  previews 9 status animations. `/settings` holds the session toggles.
- **Skills.** A skill is a directory containing `SKILL.md`. Zeroth discovers
  skills in `<cwd>/.zeroth/skills`, the project root's `.zeroth/skills`, and
  `~/.zeroth/skills`. Mention one with `$`, or manage them with `/skills`.
  Built-ins: `frontend-design` and `zeroth-project`.
- **Subagents.** Built-in types are `general-purpose` and `explore`. User
  definitions live in `~/.zeroth/agents/`; project definitions live in
  `<project>/.zeroth/agents/`. Ask the agent to run a subagent, or manage
  running ones from the footer/background view.
- **Hooks.** Lifecycle hooks live in `~/.zeroth/hooks.json` and
  `<project>/.zeroth/hooks.json`. A hook must be explicitly trusted before it
  runs; review trust state with `/hooks`.
- **Project guidance.** `AGENTS.md` holds project conventions; `/init`
  generates one.
- **Secrets.** `/secrets` stores credentials that the agent can use through
  `<secret:NAME>` placeholders but cannot read in plaintext.

## Configuration files

`ZEROTH_CONFIG_DIR` moves the whole config home (default `~/.zeroth`).

| Path | Purpose |
| --- | --- |
| `~/.zeroth/.env` | Credentials saved by `/login`. |
| `~/.zeroth/providers.toml` | Custom provider definitions, layered over the built-ins. |
| `~/.zeroth/config.json` | Provider/model selection, keyed per directory. |
| `~/.zeroth/settings.json` | Session settings, keyed per directory. |
| `~/.zeroth/permissions.json` | Permission modes and allowlists, keyed per project. |
| `~/.zeroth/history.jsonl` | Input history. |
| `~/.zeroth/sessions/` | Recorded conversations. |
| `~/.zeroth/agents/`, `~/.zeroth/skills/` | User subagents and skills. |
| `~/.zeroth/hooks.json` | User hooks. |
| `~/.zeroth/memory.md` | User memory. |
| `<project>/.zeroth/` | Project `agents/`, `skills/`, `hooks.json`, and `memory.md`. |
| `AGENTS.md` | Project guidance, generated by `/init`. |

## Troubleshooting

- **It starts in demo mode, or no model is available.** No credential was
  found. Run `/login`, or set `ZEROTH_PROVIDER` and the provider's key
  variable.
- **`zeroth: command not found`.** Add `~/.local/bin` (or the installer's
  directory) to `PATH`, then open a new shell.
- **Windows.** Use WSL2; there is no native Windows release.
- **Images do not render inline.** Kitty, iTerm2, Ghostty, and Sixel-capable
  terminals render images; other terminals fall back to character art.
- **Too many permission prompts.** `Shift+Tab` to `edit` or `auto`. Avoid
  `master` outside trusted environments.
- **The context is full.** `/context` shows the breakdown; `/compact` frees
  room; `/clear` starts over.
- **Updating.** `zeroth update` (or `zeroth update --channel preview`).
- **The build disagrees with this guide.** Trust the build: use `/`, `?`, and
  `zeroth --help`.

## Ground answers in the checkout

1. Start with `README.md` for the project's purpose, platforms, quick start,
   and feature overview. A checkout may not contain a `docs/` directory; do
   not cite files that are not present.
2. For commands and flags, prefer the live build's `/` palette, `?` band, and
   `zeroth --help`. The command registry is
   `crates/zeroth-app/src/app/commands/registry.rs`; the shortcut table is
   `crates/zeroth-ui/src/ui/theme/chrome.rs`.
3. For implementation questions, identify the crate under `crates/` and read
   its module documentation. `CLAUDE.md` maps the architecture and `AGENTS.md`
   states the repository rules.
4. For contributor and maintainer information, inspect repository metadata,
   `CONTRIBUTING.md`, and source history. Distinguish listed authors,
   maintainers, and contributors; do not infer a person's role from a commit
   alone.
5. If sources are absent, stale, or disagree, say what the checkout
   establishes and what remains unknown. Mention the file or source that
   supports the answer when useful.

## Rules

- Answer in the user's language. Explain technical terms plainly and lead with
  the exact command or key press.
- Prefer a short numbered sequence over a feature list when answering "how do
  I…" questions.
- Separate documented facts from inference. Do not invent project history,
  people, roles, commands, flags, providers, capabilities, or roadmap items.
- Do not claim a subscription or provider this build does not ship; the
  embedded `providers.toml` is the current list.
