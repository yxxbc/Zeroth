# Changelog

All notable changes to Zeroth are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project uses
[semantic versioning](https://semver.org/spec/v2.0.0.html): a version is
`X.Y.Z` (latest), `X.Y.Z-rc.N` (rc) or `X.Y.Z-dev.DATE.N` (dev).

## [Unreleased]

### Added

- The input box keeps a text selection: drag inside it to select, `Cmd+A` (or
  `Ctrl+Shift+A` where the terminal does not forward `Cmd`), and typing or
  `Backspace` replaces the selected run in one step.

## [0.0.0-dev] - 2026-12-06

First development build of the rebuilt Zeroth: a terminal agent that keeps the
whole conversation in context, drives real tools, and stays out of the way.

### Added

- Full-screen terminal UI: streaming replies with syntax-highlighted diffs, a
  live task checklist, an inline permission prompt, and a status strip carrying
  the model, the thinking level and the context gauge.
- Tools: `read`, `write`, `edit`, `bash`, `grep`, `glob`, web search and fetch,
  memory, tasks, and `AskUserQuestion`.
- Subagents: a typed roster, background agents, and `agentsend` / `agentswait`
  for following one up after it settles.
- Skills, lifecycle hooks, and `AGENTS.md` project instructions.
- Providers: DeepSeek, OpenRouter, Anthropic, Cline, OpenCode Go and Ollama
  Cloud over their own wire formats, plus local servers (Ollama, LM Studio,
  llama.cpp) and any OpenAI-compatible endpoint from `providers.toml`.
- Prompt caching on the wires that need explicit breakpoints, and reasoning
  replay across tool rounds on all three wire formats.
- Headless mode (`zeroth -p`) with `text`, `json` and `stream-json` output.
- Sessions: `/resume`, per-directory model selection, checkpoints, Esc-Esc
  backtrack, and `/compact` with a context-usage breakdown.
- Update checks with three channels — `latest`, `rc`, `dev` — chosen from the
  installed version's own shape.

### Changed

- Rewrote the codebase as its own project. Every crate, prompt, script and
  test now carries Zeroth's own expression; the Apache-2.0 attribution for the
  code it was originally forked from no longer applies, and `THIRD_PARTY.md`
  lists what is still redistributed.

[Unreleased]: https://github.com/yxxbc/Zeroth/compare/v0.0.0-dev...HEAD
[0.0.0-dev]: https://github.com/yxxbc/Zeroth/releases/tag/v0.0.0-dev
